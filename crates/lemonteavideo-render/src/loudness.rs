//! クリップごとにラウドネスを揃える（`Clip::loudness`。音声トラックのクリップ）。
//!
//! クリップの音（クリップの音量・フェードを掛ける前）の統合ラウドネス（EBU R128）とピークを測り、
//! 目標との差をゲインとしてクリップに掛ける（プレビューと書き出しで同じ）。ピークはクリップごとには抑えず、
//! 書き出しの最後に全体をまとめて抑える（`SequenceSettings::loudness`。プレビューは先読みなしのリミッター）。
//! 測った値は、クリップが鳴らす音の中身（素材・素材内の位置・長さ・アングルの切り替え）から作った鍵で覚える
//! （メモリと `%LOCALAPPDATA%\lemonteavideo\loudness`）。トリムなどで中身が変わったら鍵も変わり、測り直す。

use crate::timeline::{AudioSpan, TimelineView};
use anyhow::{Result, bail};
use lemonteavideo_core::{AudioLayout, LoudnessTarget, Project, TrackKind};
use lemonteavideo_media::audio_reader::AudioReader;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

const RATE: u32 = 48000;

/// 上げる量の上限 (dB)。ほとんど無音のクリップ（環境音だけなど）の雑音を大きくしすぎないように
pub const MAX_BOOST_DB: f64 = 24.0;

/// 測った値
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Measured {
    /// 統合ラウドネス (LUFS)。無音なら -inf
    pub lufs: f64,
    /// サンプルピーク (dBFS)。無音なら -inf
    pub peak_db: f64,
}

impl Measured {
    /// 目標に合わせるゲイン (dB)。上げるのは `MAX_BOOST_DB` まで。無音なら 0。
    /// ピークはここでは見ない（書き出しの最後にまとめて抑える。プレビューはリミッター）
    pub fn gain_db(&self, t: &LoudnessTarget) -> f64 {
        master_gain_db(self.lufs, t.integrated_lufs)
    }
}

/// 測った統合ラウドネス `lufs` を `target` に合わせるゲイン (dB)。上げるのは `MAX_BOOST_DB` まで。無音なら 0
pub fn master_gain_db(lufs: f64, target: f64) -> f64 {
    if !lufs.is_finite() {
        return 0.0;
    }
    (target - lufs).min(MAX_BOOST_DB)
}

/// 測るクリップ
#[derive(Debug, Clone)]
pub struct Request {
    pub key: String,
    pub timeline_id: String,
    pub clip_id: String,
    pub spans: Vec<AudioSpan>,
    /// 測るときのチャンネルの並び（タイムラインのミックスと同じ）
    pub layout: AudioLayout,
}

/// チャンネルの並び `layout` のラウドネスの測定器（BS.1770 の重み: 前と真後ろ寄りは 1、横（60〜120 度）は 1.41、LFE は数えない。
/// 5.1 などの後ろの 2 本は規格の 5.1 のサラウンド（1.41）、7.1 の後ろの 2 本（±135 度）と 6.1 の後ろの中央（180 度）は 1）
pub fn meter(layout: AudioLayout, rate: u32, mode: ebur128::Mode) -> Result<ebur128::EbuR128> {
    use ebur128::Channel;
    let mut m = ebur128::EbuR128::new(layout.channels() as u32, rate, mode)?;
    let map: Vec<Channel> = layout
        .channel_names()
        .iter()
        .map(|n| match *n {
            "L" => Channel::Left,
            "R" => Channel::Right,
            // モノラルの 1ch もここ（重み 1）
            "C" => Channel::Center,
            "LFE" => Channel::Unused,
            "Lb" if layout == AudioLayout::L7_1 => Channel::Mp135,
            "Rb" if layout == AudioLayout::L7_1 => Channel::Mm135,
            "Cb" => Channel::Mp180,
            "Ls" | "Lb" => Channel::LeftSurround,
            _ => Channel::RightSurround,
        })
        .collect();
    m.set_channel_map(&map)?;
    Ok(m)
}

/// 再生しながら測るラウドネス（タイムラインの右のラウドネスメーター）。
/// モーメンタリー (400 ms)・ショートターム (3 秒)・統合 (測り始めてから)・ラウドネスレンジ・トゥルーピークの最大。
pub struct LiveLoudness {
    m: ebur128::EbuR128,
    layout: AudioLayout,
    rate: u32,
    frames: u64,
}

impl LiveLoudness {
    pub fn new(layout: AudioLayout, rate: u32) -> Result<Self> {
        use ebur128::Mode;
        let m = meter(layout, rate, Mode::M | Mode::S | Mode::I | Mode::LRA | Mode::TRUE_PEAK)?;
        Ok(LiveLoudness { m, layout, rate, frames: 0 })
    }

    pub fn layout(&self) -> AudioLayout {
        self.layout
    }

    pub fn rate(&self) -> u32 {
        self.rate
    }

    /// インターリーブのサンプル（並びは `layout`）を足す
    pub fn push(&mut self, samples: &[f32]) {
        let ch = self.layout.channels();
        let n = samples.len() / ch * ch;
        if n > 0 && self.m.add_frames_f32(&samples[..n]).is_ok() {
            self.frames += (n / ch) as u64;
        }
    }

    /// 測った長さ（秒）
    pub fn seconds(&self) -> f64 {
        self.frames as f64 / self.rate.max(1) as f64
    }

    fn finite(v: Result<f64, ebur128::Error>) -> Option<f64> {
        v.ok().filter(|v| v.is_finite())
    }

    /// モーメンタリー (LUFS)。測れていなければ None
    pub fn momentary(&self) -> Option<f64> {
        Self::finite(self.m.loudness_momentary())
    }

    /// ショートターム (LUFS)
    pub fn short_term(&self) -> Option<f64> {
        Self::finite(self.m.loudness_shortterm())
    }

    /// 統合ラウドネス (LUFS)
    pub fn integrated(&self) -> Option<f64> {
        Self::finite(self.m.loudness_global())
    }

    /// ラウドネスレンジ (LU)
    pub fn range(&self) -> Option<f64> {
        if self.seconds() < 3.0 {
            return None;
        }
        Self::finite(self.m.loudness_range())
    }

    /// トゥルーピークの最大 (dBTP。全チャンネルの最大)
    pub fn true_peak_db(&self) -> Option<f64> {
        let mut peak = 0.0f64;
        for c in 0..self.layout.channels() as u32 {
            if let Ok(v) = self.m.true_peak(c) {
                peak = peak.max(v);
            }
        }
        (peak > 0.0).then(|| 20.0 * peak.log10())
    }
}

impl Request {
    pub fn duration(&self) -> f64 {
        self.spans.iter().map(|s| s.len).sum()
    }
}

#[derive(Default)]
struct Cache {
    measured: HashMap<String, Option<Measured>>,
}

fn cache() -> &'static Mutex<Cache> {
    static C: OnceLock<Mutex<Cache>> = OnceLock::new();
    C.get_or_init(Default::default)
}

static GENERATION: AtomicU64 = AtomicU64::new(0);

/// 測った値が増えるたびに変わる番号（ミキサーがゲインを計算し直す合図）
pub fn generation() -> u64 {
    GENERATION.load(Ordering::Acquire)
}

fn cache_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir).join("lemonteavideo").join("loudness")
}

/// 鍵の測った値（メモリ → 保存したもの）。まだなら None
pub fn measured(key: &str) -> Option<Measured> {
    let mut c = cache().lock().unwrap();
    *c.measured.entry(key.to_string()).or_insert_with(|| {
        let s = std::fs::read_to_string(cache_dir().join(format!("{key}.txt"))).ok()?;
        let mut it = s.split_whitespace().map(|x| x.parse::<f64>().ok());
        Some(Measured { lufs: it.next()??, peak_db: it.next()?? })
    })
}

/// 測った値を覚える（保存もする）
pub fn store(key: &str, m: Measured) {
    let d = cache_dir();
    let _ = std::fs::create_dir_all(&d);
    let _ = std::fs::write(d.join(format!("{key}.txt")), format!("{} {}", m.lufs, m.peak_db));
    cache().lock().unwrap().measured.insert(key.to_string(), Some(m));
    GENERATION.fetch_add(1, Ordering::AcqRel);
}

/// 64 ビットの FNV-1a（保存先の名前に使うので、Rust の版で変わらないもの）
fn fnv(s: &str) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// 音の中身から鍵を作る（ステレオ以外は並びも鍵に入れる。ステレオは以前の鍵のまま）
fn key_of(project: &Project, spans: &[AudioSpan], layout: AudioLayout) -> String {
    use std::fmt::Write;
    let mut s = String::from("v1");
    if layout != AudioLayout::Stereo {
        let _ = write!(s, "/{}", layout.ffmpeg_name());
    }
    if matches!(layout, AudioLayout::L6_1 | AudioLayout::L7_1) {
        s.push_str("w2"); // 後ろの重みを直した（前に測った値は使わない）
    }
    // -0 と 0 で鍵が変わらないように
    let n6 = |v: f64| (v * 1e6).round() / 1e6 + 0.0;
    // 続きの区間（同じ音が切れ目で分かれただけ）はまとめる。アングルの切り替えで切れ目が増えても、音が変わらなければ測り直さない
    let mut i = 0;
    while i < spans.len() {
        let sp = &spans[i];
        let mut len = sp.len;
        let mut j = i + 1;
        while j < spans.len() && continues(&spans[j - 1], &spans[j]) {
            len += spans[j].len;
            j += 1;
        }
        i = j;
        let _ = write!(s, "|{:.6}", len);
        // エフェクトの値の時刻は区間の頭のもの（`clip_audio_spans` は区間の中ほどの値を持つ。まとめても同じ鍵になるように）
        let head = sp.len / 2.0;
        for c in &sp.sources {
            // 素材は映像の処理を入れない鍵で見分ける（クロップ・インターレース解除を変えても音は同じ。測り直さない。A104）。
            // 映像の処理のない素材は前と同じ鍵になる
            let m = project.media(&c.media_id).map(crate::stabilize::source_key).unwrap_or_else(|| c.media_id.clone());
            let _ = write!(s, ";{m}#{:?}@{:.6}*{:.6}", c.stream_index, n6(c.media_time), c.gain);
            // パンで置く音は 1 本にまとめて鳴らすので、置かない音と大きさが違う（位置では変わらないので入れない）
            if c.pan.is_some() {
                s.push_str("~p");
            } else if c.direct {
                s.push_str("=d");
            }
            if c.speed != 1.0 {
                let _ = write!(s, "x{:.6}{}", c.speed, if c.change_pitch { "p" } else { "" });
            }
            // プラグインのエフェクトを通る音は、エフェクト（ID・状態・値・キーフレーム）も鍵に入れる（変えたら測り直す）
            for f in &c.fx {
                let _ = write!(s, "+{:?}@{:.6}", f.effect, n6(f.local - head * c.speed));
            }
        }
        for b in &sp.buses {
            let _ = write!(s, "&{}<{:?}*{:.6}x{:.6}", b.key, b.parent, b.gain, b.speed);
            for f in &b.fx {
                let _ = write!(s, "+{:?}@{:.6}", f.effect, n6(f.local - head * b.speed));
            }
        }
    }
    format!("{:016x}", fnv(&s))
}

/// 区間 `b` が `a` のすぐ後ろで、同じ音がそのまま続くか（切れ目で分かれただけ: 素材の時刻・エフェクトの値の時刻が進んだだけで、
/// ほかは同じ）。フェード中（ゲインが変わり続ける）の区間はまとめない
fn continues(a: &AudioSpan, b: &AudioSpan) -> bool {
    let near = |x: f64, y: f64| (x - y).abs() < 1e-6;
    // 値の時刻は区間の中ほどのものなので、中ほどどうしの差だけ進む
    let dmid = (b.start + b.len / 2.0) - (a.start + a.len / 2.0);
    let fx = |x: &[crate::timeline::PluginFx], y: &[crate::timeline::PluginFx], speed: f64| {
        x.len() == y.len() && x.iter().zip(y).all(|(p, q)| p.key == q.key && p.effect == q.effect && p.fps == q.fps && p.seq == q.seq && near(q.local, p.local + dmid * speed))
    };
    near(b.start, a.start + a.len)
        && a.sources.len() == b.sources.len()
        && a.buses.len() == b.buses.len()
        && a.sources.iter().zip(&b.sources).all(|(x, y)| {
            !x.ramping
                && !y.ramping
                && x.pan.is_some() == y.pan.is_some()
                && (&x.media_id, x.stream_index, x.gain, x.direct, x.speed, x.change_pitch, &x.track_id, &x.bus) == (&y.media_id, y.stream_index, y.gain, y.direct, y.speed, y.change_pitch, &y.track_id, &y.bus)
                && near(y.media_time, x.media_time + a.len * x.speed)
                && fx(&x.fx, &y.fx, x.speed)
        })
        && a.buses.iter().zip(&b.buses).all(|(x, y)| !x.ramping && !y.ramping && (&x.key, &x.parent, x.speed, x.gain) == (&y.key, &y.parent, y.speed, y.gain) && fx(&x.fx, &y.fx, x.speed))
}

/// ラウドネスを揃える設定のある、音声トラックのクリップ（全部のシーケンス）。(シーケンス, クリップ, 目標)
fn targets(project: &Project) -> Vec<(String, String, LoudnessTarget)> {
    let mut v = Vec::new();
    for s in &project.sequences {
        for t in s.tracks.iter().filter(|t| t.kind == TrackKind::Audio) {
            for c in &t.clips {
                if let Some(l) = c.loudness {
                    v.push((s.id.clone(), c.id.clone(), l));
                }
            }
        }
    }
    v
}

/// クリップ `clip_id`（シーケンス `seq_id` の音声トラック）の測る内容
pub fn request(project: &Project, seq_id: &str, clip_id: &str) -> Option<Request> {
    let view = TimelineView::new(project, seq_id).ok()?;
    let bounds = view.boundaries();
    let spans = view.clip_audio_spans(clip_id, &bounds)?;
    let layout = crate::mixer::mix_layout(project, seq_id);
    Some(Request { key: key_of(project, &spans, layout), timeline_id: seq_id.into(), clip_id: clip_id.into(), spans, layout })
}

/// ラウドネスを揃えるクリップ全部の (測る内容, 目標)
fn requests(project: &Project) -> Vec<(Request, LoudnessTarget)> {
    let mut out = Vec::new();
    let mut bounds: HashMap<String, Vec<f64>> = HashMap::new();
    for (sid, cid, tg) in targets(project) {
        let Ok(view) = TimelineView::new(project, &sid) else { continue };
        let b = bounds.entry(sid.clone()).or_insert_with(|| view.boundaries());
        if let Some(spans) = view.clip_audio_spans(&cid, b) {
            let layout = crate::mixer::mix_layout(project, &sid);
            out.push((Request { key: key_of(project, &spans, layout), timeline_id: sid, clip_id: cid, spans, layout }, tg));
        }
    }
    out
}

/// クリップごとのゲイン (dB)。まだ測っていないクリップは入れない（0 dB で鳴らす）
pub fn gains(project: &Project) -> HashMap<String, f64> {
    requests(project).into_iter().filter_map(|(r, tg)| measured(&r.key).map(|m| (r.clip_id, m.gain_db(&tg)))).collect()
}

/// まだ測っていないクリップ
pub fn pending(project: &Project) -> Vec<Request> {
    let mut v: Vec<Request> = requests(project).into_iter().map(|x| x.0).filter(|r| measured(&r.key).is_none()).collect();
    v.dedup_by(|a, b| a.key == b.key);
    v
}

/// `pending` のうち、タイムライン `timeline_id` と、その中で使っているグループ・マルチカメラのもの
/// （書き出しに関係のないタイムラインの、開けない素材で止まらないように）
pub fn pending_in(project: &Project, timeline_id: &str) -> Vec<Request> {
    let mut used = vec![timeline_id.to_string()];
    let mut i = 0;
    while let Some(id) = used.get(i).cloned() {
        i += 1;
        for c in project.sequence(&id).into_iter().flat_map(|s| s.tracks.iter().flat_map(|t| &t.clips)) {
            if let lemonteavideo_core::ClipSource::Sequence { timeline_id, .. } = &c.source {
                if !used.contains(timeline_id) {
                    used.push(timeline_id.clone());
                }
            }
        }
    }
    pending(project).into_iter().filter(|r| used.contains(&r.timeline_id)).collect()
}

/// クリップの状態（インスペクターの表示用）。None = 設定がない / 見つからない
pub fn status(project: &Project, seq_id: &str, clip_id: &str) -> Option<(Request, Option<Measured>)> {
    let r = request(project, seq_id, clip_id)?;
    let m = measured(&r.key);
    Some((r, m))
}

/// 測る（メモリ・保存にも入れる）。素材はプロキシがあればプロキシから読む（プレビューと同じ。値はほぼ変わらない）。
/// プラグインのエフェクトを通る音（クリップ・グループのエフェクト）は、ミキサーで鳴らすのと同じくエフェクトを通してから測る
/// （ゲインはエフェクトのあとに掛かるので、測る所とゲインを掛ける所を揃える）
pub fn measure(project: &Project, req: &Request, cancel: &AtomicBool, progress: &mut dyn FnMut(f64)) -> Result<Measured> {
    let m = measure_only(project, req, cancel, progress)?;
    store(&req.key, m);
    Ok(m)
}

/// 測るだけ（覚えない）
pub(crate) fn measure_only(project: &Project, req: &Request, cancel: &AtomicBool, progress: &mut dyn FnMut(f64)) -> Result<Measured> {
    // 裏の解析: 前面の計算（合成・プレビューのデコード）と別のコアに載せる（載せ分けをするときだけ）
    let _cpu = lemonteavideo_media::cpu::enter(lemonteavideo_media::cpu::Work::Background);
    let mut meter = meter(req.layout, RATE, ebur128::Mode::I | ebur128::Mode::SAMPLE_PEAK)?;
    if req.spans.iter().any(|s| s.has_fx()) && crate::mixer::fx_enabled(project, &req.timeline_id) {
        measure_mixed(project, req, &mut meter, cancel, progress)?;
        return finish(req.layout, &meter);
    }
    let ch = req.layout.channels();
    let lname = req.layout.ffmpeg_name();
    let mut readers: HashMap<(String, Option<u32>, bool, u64, bool, bool), crate::mixer::Reader<f32>> = HashMap::new();
    let total = req.duration().max(1e-6);
    let mut done = 0.0;
    let mut mix: Vec<f32> = Vec::new();
    let mut tmp: Vec<f32> = Vec::new();
    // HDD では同じドライブのファイルを読むほかの処理（波形の解析など）と順番に読む。順番は測り終えるまで持つ
    let mut turns = Vec::new();
    let mut keep = lemonteavideo_media::bulk_io::not_cancelled(cancel);
    for sp in &req.spans {
        let n_total = (sp.len * RATE as f64).round() as usize;
        let mut off = 0usize;
        while off < n_total {
            if cancel.load(Ordering::Relaxed) {
                bail!(tr!("中止しました"));
            }
            let n = (n_total - off).min(RATE as usize);
            mix.clear();
            mix.resize(n * ch, 0.0);
            for c in &sp.sources {
                // パンで置く音は、鳴らすのと同じく 1 本にまとめて読み、置く（2 乗の和はどこに置いても同じなので、既定の位置で測る）
                let pan = c.pan.is_some().then(|| lemonteavideo_core::Pan::default().gains(req.layout));
                let direct = c.direct && pan.is_none();
                let lname = if pan.is_some() { AudioLayout::Mono.ffmpeg_name() } else { lname };
                let key = (c.media_id.clone(), c.stream_index, direct, c.speed.to_bits(), c.change_pitch && c.speed != 1.0, pan.is_some());
                if !readers.contains_key(&key) {
                    // プロキシは音声のストリームの番号が元素材と違うので、同じ何番目の音声に直す（`crate::audio_path`）
                    let Some((path, psi)) = crate::audio_path(project, &c.media_id, c.stream_index, true) else { continue };
                    let si = c.stream_index.map(|i| i as usize);
                    let psi = psi.map(|i| i as usize);
                    let r = if c.speed == 1.0 {
                        let (r, turn) = AudioReader::open_scan_layout(&path, psi, RATE, lname, direct, &mut keep).or_else(|e| match crate::media_path(project, &c.media_id, false) {
                            Some(orig) if orig != path && !cancel.load(Ordering::Relaxed) => AudioReader::open_scan_layout(&orig, si, RATE, lname, direct, &mut keep),
                            _ => Err(e),
                        })?;
                        turns.push(turn);
                        crate::mixer::Reader::Plain(r)
                    } else {
                        // 速度を変えた音は、鳴らすのと同じフィルターを通して測る
                        let open = |p: &std::path::Path, si: Option<usize>| lemonteavideo_media::audio_speed::SpeedReader::open_layout(p, si, RATE, lname, direct, c.speed, c.change_pitch);
                        let r = open(&path, psi).or_else(|e| match crate::media_path(project, &c.media_id, false) {
                            Some(orig) if orig != path => open(&orig, si),
                            _ => Err(e),
                        })?;
                        crate::mixer::Reader::Speed(Box::new(r))
                    };
                    readers.insert(key.clone(), r);
                }
                let r = readers.get_mut(&key).unwrap();
                let t = c.media_time + off as f64 * c.speed / RATE as f64;
                if (r.position() - t).abs() > 0.5 / RATE as f64 {
                    r.seek(t)?;
                }
                tmp.clear();
                r.read(n, &mut tmp)?;
                if let Some(e) = r.read_error() {
                    bail!("{e}");
                }
                match &pan {
                    Some(g) => {
                        for (m, x) in mix.chunks_exact_mut(ch).zip(&tmp) {
                            for (m, g) in m.iter_mut().zip(g) {
                                *m += x * (g * c.gain) as f32;
                            }
                        }
                    }
                    None => {
                        for (m, x) in mix.iter_mut().zip(&tmp) {
                            *m += x * c.gain as f32;
                        }
                    }
                }
            }
            meter.add_frames_f32(&mix)?;
            off += n;
            done += n as f64 / RATE as f64;
            progress((done / total).min(1.0));
        }
    }
    finish(req.layout, &meter)
}

/// 測り終えた値
fn finish(layout: AudioLayout, meter: &ebur128::EbuR128) -> Result<Measured> {
    let lufs = meter.loudness_global()?;
    let mut peak = 0f64;
    for i in 0..layout.channels() as u32 {
        peak = peak.max(meter.sample_peak(i)?);
    }
    Ok(Measured { lufs, peak_db: if peak > 0.0 { 20.0 * peak.log10() } else { f64::NEG_INFINITY } })
}

/// プラグインのエフェクトを通る音を、ミキサーで鳴らして測る: そのクリップだけを置いた測る用のタイムライン（音量・フェード・
/// ラウドネスのゲインは外す。映像トラックはアングルの切り替えを読むために残して鳴らさない）を作り、同じ位置を鳴らす
fn measure_mixed(project: &Project, req: &Request, meter: &mut ebur128::EbuR128, cancel: &AtomicBool, progress: &mut dyn FnMut(f64)) -> Result<()> {
    use lemonteavideo_core::keyframe::Param;
    use lemonteavideo_core::{Sequence, Track};
    let Some(seq) = project.sequence(&req.timeline_id) else { bail!(tr!("タイムラインがありません")) };
    let Some(clip) = seq.tracks.iter().filter(|t| t.kind == TrackKind::Audio).flat_map(|t| t.clips.iter()).find(|c| c.id == req.clip_id) else { bail!(tr!("クリップがありません")) };
    let mut c = clip.clone();
    c.gain_db = 0.0;
    c.keyframes.remove(&Param::Volume);
    // パンの位置では大きさが変わらないので、既定の位置に置いて測る（エフェクトを通らない音と同じ）
    c.pan = c.pan.map(|_| lemonteavideo_core::Pan::default());
    c.keyframes.retain(|p, _| !p.is_pan());
    c.muted = false;
    c.disabled = false;
    c.loudness = None;
    c.audio_transition_in = None;
    c.audio_transition_out = None;
    let mut track = Track::new("loudness-measure".into(), TrackKind::Audio, String::new());
    track.clips.push(c);
    let mut tracks: Vec<Track> = seq.tracks.iter().filter(|t| t.kind == TrackKind::Video).cloned().map(|mut t| {
        t.muted = true;
        t
    }).collect();
    tracks.push(track);
    let sid = format!("{}~loudness-measure", seq.id);
    let mut p = project.clone();
    // タイムライン全体のエフェクトは測らない (クリップの音だけを測り、全体のエフェクトはミックスの後に掛かる)
    let mut settings = seq.settings.clone();
    settings.audio_plugins.clear();
    p.sequences.push(Sequence { id: sid.clone(), tracks, settings, ..seq.clone() });
    let mut mixer = crate::mixer::Mixer::<f32>::new(std::sync::Arc::new(p), &sid, RATE, true).without_loudness();
    let ch = mixer.channels;
    let s0 = (clip.start.as_f64() * RATE as f64 - 1e-6).ceil() as i64;
    let total = ((clip.end().as_f64() * RATE as f64 - 1e-6).ceil() as i64 - s0).max(0) as usize;
    let mut buf: Vec<f32> = Vec::new();
    let mut off = 0usize;
    while off < total {
        if cancel.load(Ordering::Relaxed) {
            bail!(tr!("中止しました"));
        }
        let n = (total - off).min(RATE as usize);
        buf.clear();
        buf.resize(n * ch, 0.0);
        mixer.render(s0 + off as i64, n, &mut buf)?;
        // 開けない素材・使えないプラグインのまま測った値は覚えない (直したあとも、無音・素通しの値が使われ続ける)
        if let Some(e) = mixer.problem().or_else(|| mixer.fx_failures().next()) {
            bail!("{e}");
        }
        meter.add_frames_f32(&buf)?;
        off += n;
        progress((off as f64 / total.max(1) as f64).min(1.0));
    }
    Ok(())
}

/// まだ測っていないクリップを全部測る（書き出しの前に）
pub fn measure_pending(project: &Project, timeline_id: &str, cancel: &AtomicBool, progress: &mut dyn FnMut(f64)) -> Result<()> {
    let reqs = pending_in(project, timeline_id);
    let total: f64 = reqs.iter().map(|r| r.duration()).sum::<f64>().max(1e-6);
    let mut base = 0.0;
    for r in &reqs {
        let d = r.duration();
        measure(project, r, cancel, &mut |p| progress((base + p * d) / total))?;
        base += d;
    }
    Ok(())
}

/// 再生中のメーター用のトゥルーピーク（dBTP の元の振幅）。BS.1770 のとおりオーバーサンプリングして（96 kHz 未満は 4 倍、
/// 192 kHz 未満は 2 倍、それ以上はそのまま）サンプルの間の山まで測る（ebur128 の TRUE_PEAK）。
/// 音声のコールバックで、渡した分ごとのチャンネルごとの値を返す。続いていない音（シーク）の前では `reset` を呼ぶ
pub struct TruePeakMeter {
    m: ebur128::EbuR128,
    channels: usize,
}

impl TruePeakMeter {
    pub fn new(channels: usize, rate: u32) -> Option<Self> {
        let m = ebur128::EbuR128::new(channels as u32, rate, ebur128::Mode::TRUE_PEAK).ok()?;
        Some(TruePeakMeter { m, channels })
    }

    pub fn channels(&self) -> usize {
        self.channels
    }

    pub fn reset(&mut self) {
        self.m.reset();
    }

    /// インターリーブの音を足して、その分のチャンネルごとのトゥルーピーク（振幅。1.0 = 0 dBTP）を `out` に入れる
    pub fn push(&mut self, frames: &[f32], out: &mut [f32]) {
        if frames.is_empty() || self.m.add_frames_f32(frames).is_err() {
            out.iter_mut().for_each(|v| *v = 0.0);
            return;
        }
        for (c, o) in out.iter_mut().enumerate().take(self.channels) {
            *o = self.m.prev_true_peak(c as u32).unwrap_or(0.0) as f32;
        }
    }
}

#[cfg(test)]
mod true_peak_tests {
    use super::*;

    /// サンプルの間に山がある音: 48 kHz で fs/4 の正弦波を位相 45° で取ると、サンプルは ±0.707 倍にしかならないが、
    /// トゥルーピークは元の振幅（約 0 dBTP）になる
    #[test]
    fn finds_inter_sample_peak() {
        let n = 48000;
        let frames: Vec<f32> = (0..n).flat_map(|i| {
            let v = (std::f64::consts::FRAC_PI_2 * i as f64 + std::f64::consts::FRAC_PI_4).sin() as f32;
            [v, v * 0.5]
        }).collect();
        let sample_peak = frames.iter().step_by(2).fold(0.0f32, |m, v| m.max(v.abs()));
        assert!((sample_peak - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-3);
        let mut tp = TruePeakMeter::new(2, 48000).unwrap();
        let mut out = [0.0f32; 2];
        // コールバックと同じくらいの長さ（10 ms）ずつ
        let mut max = [0.0f32; 2];
        for c in frames.chunks(960) {
            tp.push(c, &mut out);
            max[0] = max[0].max(out[0]);
            max[1] = max[1].max(out[1]);
        }
        assert!(max[0] > 0.95 && max[0] < 1.06, "{max:?}");
        assert!(max[1] > 0.47 && max[1] < 0.53, "{max:?}");
        // 無音はほぼ 0
        tp.reset();
        tp.push(&vec![0.0; 1920], &mut out);
        assert!(out.iter().all(|v| *v < 1e-6));
    }
}

#[cfg(test)]
mod live_tests {
    use super::*;

    fn sine(layout: AudioLayout, rate: u32, secs: f64, db: f64) -> Vec<f32> {
        let a = 10f64.powf(db / 20.0);
        let ch = layout.channels();
        let n = (secs * rate as f64) as usize;
        let mut v = Vec::with_capacity(n * ch);
        for i in 0..n {
            let x = (a * (2.0 * std::f64::consts::PI * 997.0 * i as f64 / rate as f64).sin()) as f32;
            v.extend(std::iter::repeat_n(x, ch));
        }
        v
    }

    #[test]
    fn stereo_sine_reads_its_level() {
        // EBU Tech 3341: 1 kHz 付近の -23 dBFS のステレオの正弦波は -23 LUFS
        let mut m = LiveLoudness::new(AudioLayout::Stereo, 48000).unwrap();
        assert!(m.integrated().is_none());
        m.push(&sine(AudioLayout::Stereo, 48000, 5.0, -23.0));
        for v in [m.momentary(), m.short_term(), m.integrated()] {
            assert!((v.unwrap() + 23.0).abs() < 0.2, "{v:?}");
        }
        assert!(m.range().unwrap() < 0.5);
        assert!((m.true_peak_db().unwrap() + 23.0).abs() < 0.3, "{:?}", m.true_peak_db());
        assert!((m.seconds() - 5.0).abs() < 1e-6);
    }

    /// BS.1770 の重み: 横は 1.41 倍（+1.5 dB）、7.1 の後ろの 2 本・6.1 の後ろの中央は 1 倍
    #[test]
    fn back_channels_have_front_weight() {
        let rate = 48000;
        let one = sine(AudioLayout::Mono, rate, 2.0, -23.0);
        let level = |layout: AudioLayout, name: &str| {
            let (n, k) = (layout.channels(), layout.channel_names().iter().position(|c| *c == name).unwrap());
            let mut b = vec![0.0f32; one.len() * n];
            one.iter().enumerate().for_each(|(i, v)| b[i * n + k] = *v);
            let mut m = LiveLoudness::new(layout, rate).unwrap();
            m.push(&b);
            m.momentary().unwrap()
        };
        let front = level(AudioLayout::L7_1, "L");
        for (l, name, want) in [(AudioLayout::L7_1, "Lb", 0.0), (AudioLayout::L7_1, "Rb", 0.0), (AudioLayout::L7_1, "Ls", 1.5), (AudioLayout::L7_1, "Rs", 1.5), (AudioLayout::L6_1, "Cb", 0.0), (AudioLayout::L5_1, "Lb", 1.5), (AudioLayout::L5_1, "Rb", 1.5)] {
            assert!((level(l, name) - front - want).abs() < 0.1, "{l:?} {name}");
        }
    }

    #[test]
    fn lfe_is_not_counted() {
        // 5.1 の LFE だけに音があっても測らない。L だけなら -23 - 3 = -26 付近
        let rate = 48000;
        let mut m = LiveLoudness::new(AudioLayout::L5_1, rate).unwrap();
        let one = sine(AudioLayout::Mono, rate, 2.0, -23.0);
        let mut lfe = vec![0.0f32; one.len() * 6];
        let mut left = lfe.clone();
        for (i, v) in one.iter().enumerate() {
            lfe[i * 6 + 3] = *v;
            left[i * 6] = *v;
        }
        m.push(&lfe);
        assert!(m.momentary().is_none_or(|v| v < -70.0), "{:?}", m.momentary());
        let mut m = LiveLoudness::new(AudioLayout::L5_1, rate).unwrap();
        m.push(&left);
        assert!((m.momentary().unwrap() + 26.0).abs() < 0.3, "{:?}", m.momentary());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gain_to_target() {
        let t = LoudnessTarget { integrated_lufs: -14.0 };
        assert_eq!(Measured { lufs: -20.0, peak_db: -10.0 }.gain_db(&t), 6.0);
        // ピークでは抑えない（書き出しの最後にまとめて抑える）
        assert_eq!(Measured { lufs: -20.0, peak_db: -3.0 }.gain_db(&t), 6.0);
        assert_eq!(Measured { lufs: -65.0, peak_db: -50.0 }.gain_db(&t), MAX_BOOST_DB);
        assert_eq!(Measured { lufs: f64::NEG_INFINITY, peak_db: f64::NEG_INFINITY }.gain_db(&t), 0.0);
    }

    /// 16 ビット・ステレオ・48kHz の正弦波の WAV
    fn sine_wav(path: &std::path::Path, amp: f64, secs: f64) {
        let n = (secs * 48000.0) as u32;
        let mut b = Vec::new();
        b.extend_from_slice(b"RIFF");
        b.extend_from_slice(&(36 + n * 4).to_le_bytes());
        b.extend_from_slice(b"WAVEfmt ");
        b.extend_from_slice(&16u32.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&2u16.to_le_bytes());
        b.extend_from_slice(&48000u32.to_le_bytes());
        b.extend_from_slice(&(48000u32 * 4).to_le_bytes());
        b.extend_from_slice(&4u16.to_le_bytes());
        b.extend_from_slice(&16u16.to_le_bytes());
        b.extend_from_slice(b"data");
        b.extend_from_slice(&(n * 4).to_le_bytes());
        for i in 0..n {
            let v = ((i as f64 / 48000.0 * 1000.0 * std::f64::consts::TAU).sin() * amp * 32767.0) as i16;
            b.extend_from_slice(&v.to_le_bytes());
            b.extend_from_slice(&v.to_le_bytes());
        }
        std::fs::write(path, b).unwrap();
    }

    /// 小さい音と大きい音のクリップを並べて揃えると、ミキサーの出力でどちらも目標のラウドネスになる。
    /// トリムすると測り直しになる
    #[test]
    fn clips_are_levelled_in_the_mix() {
        use lemonteavideo_core::command::{Command, Editor};
        use lemonteavideo_core::*;
        let dir = std::env::temp_dir().join(format!("ltv-loud-test-{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        std::fs::create_dir_all(&dir).unwrap();
        let (qa, la) = (dir.join("quiet.wav"), dir.join("loud.wav"));
        sine_wav(&qa, 0.02, 6.0);
        sine_wav(&la, 0.5, 6.0);
        let info = MediaInfo { video_tracks: Vec::new(), duration: Rational::integer(6), video: None, audio: vec![AudioInfo { stream_index: 0, codec: "pcm_s16le".into(), channels: 2, sample_rate: 48000, title: None }] };
        let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
        let mut media = Vec::new();
        for p in [&qa, &la] {
            media.push(ed.apply(Command::AddMedia { path: p.to_string_lossy().into(), info: Some(info.clone()), proxy: None, fingerprint: None }).unwrap().created[0].clone());
        }
        let seq = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: None }).unwrap().created[0].clone();
        let at = ed.apply(Command::AddTrack { timeline_id: seq.clone(), kind: TrackKind::Audio, name: "A1".into() }).unwrap().created[0].clone();
        let tg = LoudnessTarget { integrated_lufs: -20.0 };
        let mut clips = Vec::new();
        for (i, m) in media.iter().enumerate() {
            let src = ClipSource::Media { media_id: m.clone(), stream_index: None };
            ed.apply(Command::AddClip { timeline_id: seq.clone(), track_id: at.clone(), source: src, start: Rational::integer(i as i64 * 5), source_in: Rational::integer(0), duration: Rational::integer(5), link: None }).unwrap();
            let id = ed.project.sequence(&seq).unwrap().tracks[0].clips[i].id.clone();
            ed.apply(Command::SetClipLoudness { timeline_id: seq.clone(), clip_id: id.clone(), target: Some(tg) }).unwrap();
            clips.push(id);
        }
        assert_eq!(pending(&ed.project).len(), 2);
        measure_pending(&ed.project, &seq, &AtomicBool::new(false), &mut |_| {}).unwrap();
        assert!(pending(&ed.project).is_empty());
        let g = gains(&ed.project);
        assert!(g[&clips[0]] > 10.0 && g[&clips[1]] < -10.0, "{g:?}");
        // ミキサーの出力を半分ずつ測る
        let mut mixer = crate::mixer::Mixer::new(std::sync::Arc::new(ed.project.clone()), &seq, RATE, false);
        let mut buf = vec![0f32; 10 * RATE as usize * 2];
        mixer.render(0, 10 * RATE as usize, &mut buf).unwrap();
        for half in buf.chunks(5 * RATE as usize * 2) {
            let mut m = ebur128::EbuR128::new(2, RATE, ebur128::Mode::I).unwrap();
            m.add_frames_f32(half).unwrap();
            let l = m.loudness_global().unwrap();
            assert!((l - -20.0).abs() < 0.3, "{l}");
        }
        // 設定のないクリップには掛からない
        ed.apply(Command::SetClipLoudness { timeline_id: seq.clone(), clip_id: clips[1].clone(), target: None }).unwrap();
        assert!(!gains(&ed.project).contains_key(&clips[1]));
        // トリムすると中身が変わるので測り直し
        ed.project.sequences.iter_mut().find(|s| s.id == seq).unwrap().tracks[0].clips[0].duration = Rational::integer(3);
        assert_eq!(pending(&ed.project).len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
