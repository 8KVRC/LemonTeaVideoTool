//! 波形の取得（別スレッドで解析し、出来たものから表示する）と描画。

use eframe::egui::{self, Color32, Rect, Stroke, pos2};
use lemonteavideo_core::Project;
use lemonteavideo_media::peaks::{Peaks, peaks_of};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

type Key = (PathBuf, Option<usize>);

#[derive(Clone)]
enum State {
    /// 解析中（解析し終えた秒数）
    Pending(f64),
    Ready(Arc<Peaks>),
    /// 解析できなかった（そのときのファイルの更新日時。ファイルがなければ None）
    Failed(Option<std::time::SystemTime>),
}

/// 同時に解析するファイルの数（ディスクと CPU を占有しすぎないように）。
/// HDD では、同じドライブのファイルは読み込み口（`bulk_io::open_scan`）が順番に読む
const MAX_JOBS: usize = 4;

type Map = Arc<Mutex<HashMap<Key, State>>>;

#[derive(Default)]
pub struct Waves {
    map: Map,
    running: Arc<AtomicUsize>,
    queue: Arc<Mutex<Vec<Key>>>,
    quit: Arc<AtomicBool>,
    /// グループの波形の大きさの覚え
    group: Mutex<GroupCache>,
    /// 拡大したときに読む実サンプル（`paint_detail`）
    detail: Arc<Mutex<Detail>>,
}

/// 実サンプルの覚え: (元, サンプリングレート, 区切りの番号) → DETAIL_CHUNK 秒分のモノラルのサンプル。
/// ピークのキャッシュ (1 秒 100 区間) では足りないほど拡大したとき、見えている範囲だけを読む。メモリーだけに持ち、ファイルには残さない
#[derive(Default)]
struct Detail {
    map: HashMap<DKey, DState>,
    /// 読み終えた順（古いものから捨てる）
    order: VecDeque<DKey>,
    running: usize,
    /// グループの音声クリップの合成に使う、そのクリップだけのタイムライン: クリップ ID → (プロジェクトの版, 仮のプロジェクト)
    mixes: HashMap<String, (u64, Arc<Project>)>,
}

/// 実サンプルの元
#[derive(Clone, PartialEq, Eq, Hash)]
enum Src {
    /// 素材のファイルと音声ストリーム
    File(PathBuf, Option<usize>),
    /// グループ (マルチカメラを含む) の音声クリップを、再生・書き出しと同じミキサーで合成した音 (クリップ ID, プロジェクトの版, プロキシを使うか)
    Mix(String, u64, bool),
}

type DKey = (Src, u32, i64);

/// 仮のタイムライン (グループの音声クリップだけを 0 秒に置いたもの) の ID
const MIX_SEQ: &str = "__wave_detail";

enum DState {
    Loading,
    Ready(Arc<Vec<f32>>),
    /// 読めなかった（そのときのファイルの更新日時）
    Failed(Option<std::time::SystemTime>),
}

/// 実サンプルを読む区切りの長さ（秒）
const DETAIL_CHUNK: f64 = 1.0;
/// 実サンプルを覚えておく区切りの数（48kHz で 1 つ 192KB、全部で約 18MB）
const DETAIL_MAX: usize = 96;
/// 実サンプルを同時に読む数
const DETAIL_JOBS: usize = 2;
/// 1 秒がこの画素数以上に拡大したら、波形を実サンプルで描く（ピークの区間 (10 ミリ秒) が 5 画素以上に広がる所）
pub const DETAIL_PPS: f64 = 500.0;
/// 一度に描く区切りの数の上限（これより広いときはピークで描く）
const DETAIL_SPAN: i64 = 8;

/// グループの波形の覚え: プロジェクトの版と、(音の元, 区切りの幅) ごとに 区切りの番号 → 大きさ
#[derive(Default)]
struct GroupCache {
    /// プロジェクトの版と、ファイルの有無が変わった回数
    rev: (u64, u64),
    map: HashMap<(String, u64), HashMap<i64, f32>>,
}

impl Drop for Waves {
    fn drop(&mut self) {
        self.quit.store(true, Ordering::Relaxed);
    }
}

/// 波形に使うファイル: プロキシがあればプロキシ（同じ音声で、読み込みが軽い）。
/// 音声トラックを指定するとき（音声が複数ある素材）は、プロキシに同じ並びの音声があればプロキシ、なければ元素材
pub fn wave_source(p: &Project, media_id: &str, stream: Option<u32>) -> Option<(PathBuf, Option<usize>)> {
    let m = p.media(media_id)?;
    Some((lemonteavideo_media::proxy::audio_source(m, stream, false, |x| crate::file_check::exists(x)), stream.map(|s| s as usize)))
}

impl Waves {
    /// 波形（まだなら解析を始めて None）。解析が終わると `ctx` に再描画を頼む
    pub fn get(&self, ctx: &egui::Context, path: &Path, stream: Option<usize>) -> Option<Arc<Peaks>> {
        let key = (path.to_path_buf(), stream);
        {
            let map = self.map.lock().unwrap();
            match map.get(&key) {
                Some(State::Ready(p)) => return Some(p.clone()),
                // ファイルが戻った・書き換わったら、もう一度解析する
                Some(State::Failed(at)) if crate::file_check::modified(path).is_some_and(|m| Some(m) != *at) => {}
                Some(_) => return None,
                None => {}
            }
        }
        self.map.lock().unwrap().insert(key.clone(), State::Pending(0.0));
        // 保存済みならすぐ読む（HDD で順番を待っている解析の後ろに並ばないように、先に確かめる）。なければ解析を待つ列へ
        let (map, running, queue, quit, ctx) = (self.map.clone(), self.running.clone(), self.queue.clone(), self.quit.clone(), ctx.clone());
        std::thread::spawn(move || {
            if let Some(pk) = lemonteavideo_media::peaks::cached(&key.0, key.1) {
                map.lock().unwrap().insert(key, State::Ready(Arc::new(pk)));
                ctx.request_repaint();
                return;
            }
            queue.lock().unwrap().push(key);
            pump(&map, &running, &queue, &quit, &ctx);
        });
        None
    }

    /// 実サンプル（`DETAIL_CHUNK` 秒ずつ、`rate` のモノラル）の `chunk` 番目の区切り。まだなら読み始めて None
    /// （同時に読むのは DETAIL_JOBS まで。空いていなければ次の描画で頼み直す）。ファイルの終わりより後ろは短いか空
    fn chunk(&self, ctx: &egui::Context, src: &Src, rate: u32, chunk: i64) -> Option<Arc<Vec<f32>>> {
        let key = (src.clone(), rate, chunk);
        let mut d = self.detail.lock().unwrap();
        match d.map.get(&key) {
            Some(DState::Ready(v)) => return Some(v.clone()),
            // ファイルが戻った・書き換わったら読み直す
            Some(DState::Failed(at)) if matches!(src, Src::File(p, _) if crate::file_check::modified(p).is_some_and(|m| Some(m) != *at)) => {}
            Some(DState::Failed(_)) => return Some(Arc::new(Vec::new())),
            Some(DState::Loading) => return None,
            None => {}
        }
        if d.running >= DETAIL_JOBS {
            ctx.request_repaint_after(std::time::Duration::from_millis(30));
            return None;
        }
        // 合成の元のタイムライン（描くときに作ってある）
        let mix = match src {
            Src::Mix(id, rev, _) => match d.mixes.get(id) {
                Some((r, p)) if r == rev => Some(p.clone()),
                _ => return None,
            },
            Src::File(..) => None,
        };
        d.running += 1;
        d.map.insert(key.clone(), DState::Loading);
        drop(d);
        let (detail, ctx) = (self.detail.clone(), ctx.clone());
        std::thread::spawn(move || {
            let n = (DETAIL_CHUNK * rate as f64).round() as usize;
            let at = if let Src::File(p, _) = &key.0 { std::fs::metadata(p).and_then(|m| m.modified()).ok() } else { None };
            let r = match (&key.0, mix) {
                (Src::File(path, stream), _) => read_file(path, *stream, rate, chunk, n),
                (Src::Mix(_, _, proxy), Some(p)) => mix_chunk(p, *proxy, rate, chunk, n),
                _ => Err(()),
            };
            let mut d = detail.lock().unwrap();
            d.running -= 1;
            d.map.insert(key.clone(), match r {
                Ok(buf) => DState::Ready(Arc::new(buf)),
                Err(()) => DState::Failed(at),
            });
            d.order.push_back(key);
            while d.order.len() > DETAIL_MAX {
                if let Some(old) = d.order.pop_front() {
                    d.map.remove(&old);
                }
            }
            drop(d);
            ctx.request_repaint();
        });
        None
    }

    /// グループの音声クリップの合成に使う仮のタイムラインを用意する（プロジェクトの版 `rev` が変わったら作り直し、前の版のサンプルを捨てる）
    fn prepare_mix(&self, p: &Project, rev: u64, seq_id: &str, clip_id: &str) -> bool {
        let mut d = self.detail.lock().unwrap();
        if d.mixes.get(clip_id).is_some_and(|(r, _)| *r == rev) {
            return true;
        }
        let Some(proj) = mix_project(p, seq_id, clip_id) else {
            return false;
        };
        d.map.retain(|k, v| !matches!(&k.0, Src::Mix(id, r, _) if id == clip_id && *r != rev) || matches!(v, DState::Loading));
        d.order.retain(|k| !matches!(&k.0, Src::Mix(id, r, _) if id == clip_id && *r != rev));
        if d.mixes.len() >= 32 {
            d.mixes.clear();
        }
        d.mixes.insert(clip_id.to_string(), (rev, Arc::new(proj)));
        true
    }

    /// 解析中なら、解析し終えた秒数
    pub fn progress(&self, path: &Path, stream: Option<usize>) -> Option<f64> {
        match self.map.lock().unwrap().get(&(path.to_path_buf(), stream)) {
            Some(State::Pending(s)) => Some(*s),
            _ => None,
        }
    }

    /// 解析できなかった（音声のないファイル・読めないファイル）
    pub fn failed(&self, path: &Path, stream: Option<usize>) -> bool {
        matches!(self.map.lock().unwrap().get(&(path.to_path_buf(), stream)), Some(State::Failed(_)))
    }
}

/// 素材に音声がないと分かっている（読み込み時に調べた情報で音声ストリームが 0 個）。
/// 情報がまだない素材は false（解析してみる）
pub fn media_has_no_audio(p: &Project, media_id: &str) -> bool {
    p.media(media_id).and_then(|m| m.info.as_ref()).is_some_and(|i| i.audio.is_empty())
}

/// 空いていれば解析を始める（MAX_JOBS まで）
fn pump(map: &Map, running: &Arc<AtomicUsize>, queue: &Arc<Mutex<Vec<Key>>>, quit: &Arc<AtomicBool>, ctx: &egui::Context) {
    loop {
        // 数えてから取る（いくつかのスレッドから呼ばれても MAX_JOBS を超えないように）
        if running.fetch_add(1, Ordering::AcqRel) >= MAX_JOBS {
            running.fetch_sub(1, Ordering::AcqRel);
            return;
        }
        let Some(key) = queue.lock().unwrap().pop() else {
            running.fetch_sub(1, Ordering::AcqRel);
            return;
        };
        let (map, running, queue, quit, ctx) = (map.clone(), running.clone(), queue.clone(), quit.clone(), ctx.clone());
        std::thread::spawn(move || {
            let mut job = Some(key);
            while let Some(key) = job.take() {
                let m2 = map.clone();
                let k2 = key.clone();
                let at = std::fs::metadata(&key.0).and_then(|m| m.modified()).ok();
                let r = peaks_of(&key.0, key.1, &quit, &mut |s| {
                    m2.lock().unwrap().insert(k2.clone(), State::Pending(s));
                });
                map.lock().unwrap().insert(key, match r {
                    Ok(p) => State::Ready(Arc::new(p)),
                    Err(_) => State::Failed(at),
                });
                ctx.request_repaint();
                // 待っているものがあれば続けて
                job = queue.lock().unwrap().pop();
            }
            running.fetch_sub(1, Ordering::AcqRel);
        });
    }
}

/// 波形を描く。`source_at(x)` は画面の x 座標 → 素材の時刻（秒）、`sec_per_px` は 1px あたりの秒数。
pub fn paint(painter: &egui::Painter, r: Rect, peaks: &Peaks, source_at: impl Fn(f32) -> f64, sec_per_px: f64, gain: f32, col: Color32) {
    let mid = r.center().y;
    let half = r.height() * 0.5;
    let mut x = r.left().floor();
    while x < r.right() {
        let t = source_at(x);
        let a = (peaks.max_in(t, t + sec_per_px) * gain).min(1.0);
        if a > 0.004 {
            let h = (a * half).max(0.5);
            painter.line_segment([pos2(x + 0.5, mid - h), pos2(x + 0.5, mid + h)], Stroke::new(1.0, col));
        }
        x += 1.0;
    }
}

/// 素材のファイルの `chunk` 番目の区切りを読む（モノラル、`rate`。サンプル単位で正確な位置から）
fn read_file(path: &Path, stream: Option<usize>, rate: u32, chunk: i64, n: usize) -> Result<Vec<f32>, ()> {
    let mut buf = Vec::with_capacity(n);
    lemonteavideo_media::audio::decode_mono(path, stream, rate, chunk as f64 * DETAIL_CHUNK, Some(DETAIL_CHUNK), |s| {
        buf.extend_from_slice(s);
        buf.len() < n
    })
    .map_err(|_| ())?;
    buf.truncate(n);
    Ok(buf)
}

/// グループの音声クリップだけを 0 秒に置いた仮のプロジェクト。クリップは `seq_id` のタイムラインから写し、トラックは
/// そのクリップのものだけ (音量はそのまま、ミュートは外す。ミュートの薄い表示は描く側で)。中のグループ・マルチカメラの
/// アングルや音声の選び方は元のプロジェクトのものをそのまま使うので、再生・書き出しと同じ音になる
/// （隣のクリップとのトランジションは、隣がないので片側だけのフェードになる）
pub fn mix_project(p: &Project, seq_id: &str, clip_id: &str) -> Option<Project> {
    let seq = p.sequence(seq_id)?;
    let (ti, ci) = seq.find_clip(clip_id)?;
    let mut track = seq.tracks[ti].clone();
    let mut clip = track.clips[ci].clone();
    clip.start = lemonteavideo_core::Rational::ZERO;
    clip.muted = false;
    track.muted = false;
    track.matte = None;
    track.clips = vec![clip];
    let mut s = seq.clone();
    s.id = MIX_SEQ.to_string();
    // 「映像に合わせる」のアングルは映像トラックから決まるので、同じグループの映像のクリップも（鳴らさずに）同じだけずらして置く
    if let lemonteavideo_core::ClipSource::Sequence { timeline_id, angle_id: Some(_), audio_mode: lemonteavideo_core::MulticamAudioMode::FollowVideo } = &seq.tracks[ti].clips[ci].source
        && seq.tracks[ti].kind == lemonteavideo_core::TrackKind::Audio
    {
        let off = seq.tracks[ti].clips[ci].start;
        s.tracks.retain(|t| t.kind == lemonteavideo_core::TrackKind::Video);
        for t in &mut s.tracks {
            t.muted = true;
            t.matte = None;
            t.clips.retain(|c| matches!(&c.source, lemonteavideo_core::ClipSource::Sequence { timeline_id: x, .. } if x == timeline_id));
            for c in &mut t.clips {
                c.start = c.start - off;
            }
        }
        s.tracks.push(track);
    } else {
        s.tracks = vec![track];
    }
    s.markers.clear();
    // クリップの波形なので、タイムライン全体のエフェクト (ミックスの後に掛かる) は入れない
    s.settings.audio_plugins.clear();
    // 合成に要るものだけを写す (クリップごとに持つので、文字起こしやほかのタイムラインは入れない)
    let mut proj = Project::new(&p.name, p.settings.clone());
    let (mut todo, mut media) = (vec![s], std::collections::BTreeSet::new());
    while let Some(q) = todo.pop() {
        for c in q.tracks.iter().flat_map(|t| t.clips.iter()) {
            match &c.source {
                lemonteavideo_core::ClipSource::Sequence { timeline_id: id, .. } => {
                    if id != MIX_SEQ && !proj.sequences.iter().chain(&todo).any(|x| x.id == *id) {
                        todo.extend(p.sequence(id).cloned());
                    }
                }
                lemonteavideo_core::ClipSource::Media { media_id, .. } => {
                    media.insert(media_id.clone());
                }
                _ => {}
            }
        }
        proj.sequences.push(q);
    }
    proj.media = p.media.iter().filter(|m| media.contains(&m.id)).cloned().collect();
    Some(proj)
}

/// 仮のタイムラインの `chunk` 番目の区切りを、再生・書き出しと同じミキサーで合成する（チャンネルの平均のモノラル）
fn mix_chunk(p: Arc<Project>, proxy: bool, rate: u32, chunk: i64, n: usize) -> Result<Vec<f32>, ()> {
    let mut m = lemonteavideo_render::mixer::Mixer::<f32>::new(p, MIX_SEQ, rate, proxy);
    let ch = m.channels.max(1);
    let mut out = vec![0f32; n * ch];
    m.render(chunk * n as i64, n, &mut out).map_err(|_| ())?;
    Ok(out.chunks(ch).map(|f| f.iter().sum::<f32>() / ch as f32).collect())
}

/// 波形を実サンプルで描く（1 秒が DETAIL_PPS 画素以上に拡大したとき）。`source_at` は画面の x → 素材の時刻（秒。x に比例）、
/// `rate` は読むサンプリングレート（タイムラインのサンプリングレート）。1 画素に 1 サンプル以上入るときは画素ごとの最小〜最大の縦線、
/// それより拡大したときはサンプルを結んだ線（1 サンプルが 6 画素以上なら点も）。中央に 0 の線。
/// 見えている範囲のサンプルがまだ読めていなければ何も描かずに false（呼ぶ側がピークで描く）
pub fn paint_detail(
    painter: &egui::Painter,
    r: Rect,
    ctx: &egui::Context,
    waves: &Waves,
    path: &Path,
    stream: Option<usize>,
    rate: u32,
    source_at: impl Fn(f32) -> f64,
    sec_per_px: f64,
    gain: f32,
    col: Color32,
) -> bool {
    paint_samples(painter, r, ctx, waves, &Src::File(path.to_path_buf(), stream), rate, source_at, sec_per_px, gain, col)
}

/// グループ (マルチカメラを含む) の音声クリップ `clip_id` (タイムライン `seq_id` の) の波形を、再生・書き出しと同じミキサーで
/// 合成したサンプルで描く（`paint_detail` のグループ版）。`local_at` は画面の x → クリップの頭からの時刻（秒）。
/// 合成にはクリップの音量・キーフレーム・フェード・ラウドネスが入るので、`gain` はミュートの薄い表示だけに使う。
/// 版 `rev` が変わったら合成し直す。見えている範囲が合成できていなければ false（呼ぶ側がピークで描く）
pub fn paint_group_detail(
    painter: &egui::Painter,
    r: Rect,
    ctx: &egui::Context,
    waves: &Waves,
    p: &Project,
    rev: u64,
    seq_id: &str,
    clip_id: &str,
    use_proxy: bool,
    rate: u32,
    local_at: impl Fn(f32) -> f64,
    sec_per_px: f64,
    gain: f32,
    col: Color32,
) -> bool {
    if !waves.prepare_mix(p, rev, seq_id, clip_id) {
        return false;
    }
    paint_samples(painter, r, ctx, waves, &Src::Mix(clip_id.to_string(), rev, use_proxy), rate, local_at, sec_per_px, gain, col)
}

fn paint_samples(
    painter: &egui::Painter,
    r: Rect,
    ctx: &egui::Context,
    waves: &Waves,
    src: &Src,
    rate: u32,
    source_at: impl Fn(f32) -> f64,
    sec_per_px: f64,
    gain: f32,
    col: Color32,
) -> bool {
    if r.width() < 1.0 || rate == 0 || sec_per_px <= 0.0 {
        return false;
    }
    let sr = rate as f64;
    let per = (DETAIL_CHUNK * sr).round() as i64;
    let (ta, tb) = (source_at(r.left()), source_at(r.right()));
    let c0 = (ta.max(0.0) * sr).floor() as i64 / per;
    let c1 = ((tb.max(0.0) * sr).ceil() as i64 + 1) / per;
    if c1 - c0 > DETAIL_SPAN {
        return false;
    }
    let mut chunks = Vec::new();
    let mut ready = true;
    for c in c0..=c1 {
        match waves.chunk(ctx, src, rate, c) {
            Some(v) => chunks.push(v),
            None => ready = false,
        }
    }
    if !ready {
        return false;
    }
    let sample = |i: i64| -> Option<f32> {
        if i < 0 {
            return None;
        }
        chunks.get((i / per - c0) as usize).and_then(|v| v.get((i % per) as usize)).copied()
    };
    let mid = r.center().y;
    let half = r.height() * 0.5;
    let y_of = |v: f32| (mid - (v * gain).clamp(-1.0, 1.0) * half).clamp(r.top(), r.bottom());
    painter.line_segment([pos2(r.left(), mid), pos2(r.right(), mid)], Stroke::new(1.0, col.gamma_multiply(0.35)));
    let spp = sec_per_px * sr;
    if spp >= 1.0 {
        // 画素ごとの最小〜最大
        let mut x = r.left().floor();
        while x < r.right() {
            let i0 = (source_at(x) * sr).floor() as i64;
            let i1 = ((source_at(x + 1.0) * sr).floor() as i64).max(i0 + 1);
            let (mut lo, mut hi, mut any) = (f32::MAX, f32::MIN, false);
            for i in i0..i1 {
                if let Some(v) = sample(i) {
                    lo = lo.min(v);
                    hi = hi.max(v);
                    any = true;
                }
            }
            if any {
                // 少なくとも 1 画素の長さに
                let (y0, y1) = (y_of(hi), y_of(lo));
                let c = (y0 + y1) * 0.5;
                let (y0, y1) = (y0.min(c - 0.5), y1.max(c + 0.5));
                painter.line_segment([pos2(x + 0.5, y0), pos2(x + 0.5, y1)], Stroke::new(1.0, col));
            }
            x += 1.0;
        }
    } else {
        // サンプルを結ぶ線（素材の外は切る）
        let x_of = |i: i64| r.left() + ((i as f64 / sr - ta) / sec_per_px) as f32;
        let i0 = (ta * sr).floor() as i64 - 1;
        let i1 = (tb * sr).ceil() as i64 + 1;
        let dots = 1.0 / spp >= 6.0;
        let mut pts: Vec<egui::Pos2> = Vec::new();
        let flush = |pts: &mut Vec<egui::Pos2>| {
            if pts.len() >= 2 {
                painter.add(egui::Shape::line(std::mem::take(pts), Stroke::new(1.5, col)));
            }
            pts.clear();
        };
        for i in i0..=i1 {
            match sample(i) {
                Some(v) => {
                    let p = pos2(x_of(i), y_of(v));
                    pts.push(p);
                    if dots && p.x >= r.left() - 3.0 && p.x <= r.right() + 3.0 {
                        painter.circle_filled(p, 2.5, col);
                    }
                }
                None => flush(&mut pts),
            }
        }
        flush(&mut pts);
    }
    true
}

/// グループのクリップ（音声トラック）の、ネスト内の時刻 `nest` に鳴る音: (素材, 音声ストリーム, 素材の時刻, ゲイン)。
/// `view` はグループのシーケンスのビュー（マルチカメラはアングルの音声トラックから、普通のグループは中身すべて）。
/// `shown` は「映像に合わせる」で映像が映しているアングル（None ならクリップの持つアングル）
pub fn group_sources(src: &lemonteavideo_core::ClipSource, view: Option<&lemonteavideo_render::timeline::TimelineView>, nest: f64, shown: Option<&str>) -> Vec<(String, Option<u32>, f64, f32)> {
    use lemonteavideo_core::{ClipSource, Rational};
    let Some(v) = view else { return vec![] };
    let list = match src {
        ClipSource::Sequence { angle_id: Some(angle), audio_mode, .. } => v.angle_audio_at(shown.unwrap_or(angle), audio_mode, Rational::from_seconds_f64(nest, 1000)),
        ClipSource::Sequence { angle_id: None, .. } => v.audio_at(nest),
        _ => vec![],
    };
    list.into_iter().map(|c| (c.media_id, c.stream_index, c.media_time, c.gain as f32)).collect()
}

/// グループの音声の波形を描く（中で鳴る音の大きい方）。`nest_at(x)` は画面の x → ネスト内の時刻、
/// `rev` はプロジェクトの版（変わったら覚えた大きさを捨てる）。`follow` は音声トラックのクリップのとき、その置いてあるタイムライン
/// （「映像に合わせる」のアングルを映像トラックから決める）。
///
/// 中で鳴る音を調べるのは重いので、ネスト内の時刻を区切り（2px ぶんの秒数を 2 のべき乗に丸めた幅）ごとに
/// 大きさを覚え、スクロール・再描画では覚えたものを使う。解析中の音があった区切りは覚えない
#[allow(clippy::too_many_arguments)]
pub fn paint_group(
    painter: &egui::Painter,
    r: Rect,
    ctx: &egui::Context,
    waves: &Waves,
    p: &Project,
    rev: u64,
    clip: &lemonteavideo_core::Clip,
    follow: Option<&str>,
    nest_at: impl Fn(f32) -> f64,
    sec_per_px: f64,
    gain: f32,
    col: Color32,
) -> bool {
    let src = &clip.source;
    let follow = follow.filter(|_| matches!(src, lemonteavideo_core::ClipSource::Sequence { angle_id: Some(_), audio_mode: lemonteavideo_core::MulticamAudioMode::FollowVideo, .. }));
    let mut outer: Option<Option<lemonteavideo_render::timeline::TimelineView>> = None;
    let step = 2f64.powf((sec_per_px * 2.0).max(1e-6).log2().floor());
    let mut view: Option<Option<lemonteavideo_render::timeline::TimelineView>> = None;
    let mut gc = waves.group.lock().unwrap();
    // つながっていなかったドライブが戻ったときも（読めない音は無音として覚えるので）、覚えたものを捨てる
    let rev = (rev, crate::file_check::changes());
    if gc.rev != rev {
        gc.rev = rev;
        gc.map.clear();
    }
    // (「映像に合わせる」では、クリップごとに 1 つ覚える。見えている数より少ないと、毎コマ全部を計算し直す)
    if gc.map.len() > 4096 {
        gc.map.clear();
    }
    let buckets = gc.map.entry((if follow.is_some() { format!("{src:?}{}", clip.id) } else { format!("{src:?}") }, step.to_bits())).or_default();
    if buckets.len() > 200_000 {
        buckets.clear();
    }
    let mid = r.center().y;
    let half = r.height() * 0.5;
    let mut pending = false;
    let mut cache: HashMap<(String, Option<u32>), Option<Arc<Peaks>>> = HashMap::new();
    // 2px ごと
    let mut x = r.left().floor();
    while x < r.right() {
        let nest = nest_at(x);
        let b0 = (nest / step).floor() as i64;
        let b1 = (((nest + sec_per_px * 2.0) / step).floor() as i64).clamp(b0, b0 + 3);
        let mut a = 0f32;
        for b in b0..=b1 {
            if let Some(v) = buckets.get(&b) {
                a = a.max(*v);
                continue;
            }
            let t = b as f64 * step;
            let v = view.get_or_insert_with(|| match src {
                lemonteavideo_core::ClipSource::Sequence { timeline_id, .. } => lemonteavideo_render::timeline::TimelineView::new(p, timeline_id).ok(),
                _ => None,
            });
            let shown = match (follow, src) {
                (Some(seq), lemonteavideo_core::ClipSource::Sequence { timeline_id, .. }) => outer
                    .get_or_insert_with(|| lemonteavideo_render::timeline::TimelineView::new(p, seq).ok())
                    .as_ref()
                    .and_then(|o| o.followed_angle(clip, timeline_id, lemonteavideo_core::Rational::from_seconds_f64(t, 1000))),
                _ => None,
            };
            let mut ba = 0f32;
            let mut ready = true;
            for (m, s, mt, g) in group_sources(src, v.as_ref(), t, shown.as_deref()) {
                let pk = cache
                    .entry((m.clone(), s))
                    .or_insert_with(|| wave_source(p, &m, s).and_then(|(wp, ws)| waves.get(ctx, &wp, ws)))
                    .clone();
                match pk {
                    Some(pk) => ba = ba.max(pk.max_in(mt, mt + step) * g),
                    // 読めない音声は無音とみなす (待っても来ない)
                    None if wave_source(p, &m, s).is_none_or(|(wp, ws)| waves.failed(&wp, ws)) => {}
                    None => ready = false,
                }
            }
            if ready {
                buckets.insert(b, ba);
            } else {
                pending = true;
            }
            a = a.max(ba);
        }
        let a = (a * gain).min(1.0);
        if a > 0.004 {
            let h = (a * half).max(0.5);
            painter.line_segment([pos2(x + 1.0, mid - h), pos2(x + 1.0, mid + h)], Stroke::new(2.0, col));
        }
        x += 2.0;
    }
    pending
}

#[cfg(test)]
mod tests {
    use super::*;
    use lemonteavideo_core::command::{Command, Editor};
    use lemonteavideo_core::{ProxyOrigin, ProxyRef, SequenceSettings};

    /// マルチカメラの音声クリップを合成した波形のサンプルが、元のタイムラインでそのクリップだけを鳴らしたときの
    /// 再生・書き出しのミキサーの音と同じ (クリップを 0 秒に写した分だけずれる)。ミュートしたクリップでも音を作る
    #[test]
    fn group_mix_matches_timeline_mixer() {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../testmedia/test.ltvproj");
        let Ok((mut p, _)) = lemonteavideo_core::io::load(&path) else {
            eprintln!("testmedia/test.ltvproj がないので飛ばす");
            return;
        };
        // 音声トラックにあるマルチカメラのクリップ
        let found = p.sequences.iter().find_map(|s| {
            s.tracks.iter().filter(|t| t.kind == lemonteavideo_core::TrackKind::Audio).flat_map(|t| t.clips.iter()).find(|c| matches!(c.source, lemonteavideo_core::ClipSource::Sequence { .. })).map(|c| (s.id.clone(), c.id.clone(), c.start, c.duration))
        });
        let Some((sid, cid, start, dur)) = found else {
            eprintln!("マルチカメラの音声クリップがないので飛ばす");
            return;
        };
        let rate = 48000u32;
        let n = (DETAIL_CHUNK * rate as f64) as usize;
        // 合成の元はミュートしても音を作る
        let mut muted = p.clone();
        for t in muted.sequences.iter_mut().flat_map(|s| s.tracks.iter_mut()) {
            for c in t.clips.iter_mut().filter(|c| c.id == cid) {
                c.muted = true;
            }
        }
        let k = (dur.as_f64() / DETAIL_CHUNK).floor().min(3.0) as i64 - 1;
        assert!(k >= 0);
        let ours = mix_chunk(Arc::new(mix_project(&muted, &sid, &cid).unwrap()), false, rate, k, n).unwrap();
        assert_eq!(ours.len(), n);
        assert!(ours.iter().any(|v| v.abs() > 1e-4), "音が入っていない");
        // 元のタイムラインでそのクリップだけを残して鳴らす
        for t in p.sequences.iter_mut().filter(|s| s.id == sid).flat_map(|s| s.tracks.iter_mut()) {
            t.clips.retain(|c| c.id == cid);
        }
        let mut m = lemonteavideo_render::mixer::Mixer::<f32>::new(Arc::new(p), &sid, rate, false);
        let ch = m.channels;
        let mut out = vec![0f32; n * ch];
        let s0 = (start.as_f64() * rate as f64).round() as i64 + k * n as i64;
        m.render(s0, n, &mut out).unwrap();
        let theirs: Vec<f32> = out.chunks(ch).map(|f| f.iter().sum::<f32>() / ch as f32).collect();
        let diff = ours.iter().zip(&theirs).map(|(a, b)| (a - b).abs()).fold(0f32, f32::max);
        assert!(diff < 1e-4, "合成が違う (最大の差 {diff})");
    }

    fn make(out: &Path, n_audio: usize) -> bool {
        let ff = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../deps/ffmpeg/bin").join(lemonteavideo_media::ffmpeg_exe::EXE);
        if !ff.exists() {
            return false;
        }
        let mut cmd = std::process::Command::new(ff);
        cmd.args(["-v", "error", "-y", "-f", "lavfi", "-i", "testsrc=d=1:s=64x36:r=10"]);
        for k in 0..n_audio {
            cmd.args(["-f", "lavfi", "-i", &format!("sine=f={}:d=1", 440 + k * 100)]);
        }
        for k in 0..=n_audio {
            cmd.args(["-map", &format!("{k}")]);
        }
        cmd.args(["-c:v", "mpeg4", "-c:a", "aac"]).arg(out);
        cmd.status().is_ok_and(|s| s.success())
    }

    /// 音声のない素材: 情報で「音声なし」と分かり、解析しても「解析中」のままにならず失敗になる
    /// （同期と音声の調整で、ずっと「波形を解析中...」と出ていた）
    #[test]
    fn no_audio_media_is_not_pending() {
        let dir = std::env::temp_dir().join(format!("ltv_wave_noaudio_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (silent, with) = (dir.join("v.mov"), dir.join("a.mov"));
        if !(make(&silent, 0) && make(&with, 1)) {
            return;
        }
        let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
        let mut add = |p: &Path| {
            let info = lemonteavideo_media::probe::probe(p).unwrap();
            ed.apply(Command::AddMedia { path: p.to_string_lossy().into_owned(), info: Some(info), proxy: None, fingerprint: None }).unwrap().created[0].clone()
        };
        let (vid, aid) = (add(&silent), add(&with));
        assert!(media_has_no_audio(&ed.project, &vid));
        assert!(!media_has_no_audio(&ed.project, &aid));
        assert!(!media_has_no_audio(&ed.project, "none"));
        // 解析を始めても、終われば「解析中」ではなく失敗になる
        let (waves, ctx) = (Waves::default(), egui::Context::default());
        let (p, s) = wave_source(&ed.project, &vid, None).unwrap();
        assert!(waves.get(&ctx, &p, s).is_none());
        let t0 = std::time::Instant::now();
        while !waves.failed(&p, s) && t0.elapsed().as_secs() < 30 {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(waves.failed(&p, s));
        assert_eq!(waves.progress(&p, s), None);
        assert!(waves.get(&ctx, &p, s).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 音声トラックを指定した波形: プロキシに同じ並びの音声があればプロキシ、なければ元素材
    #[test]
    fn wave_source_uses_proxy_with_same_audio() {
        let dir = std::env::temp_dir().join(format!("ltv_wave_source_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (orig, px2, px1) = (dir.join("o.mov"), dir.join("p2.mov"), dir.join("p1.mov"));
        if !(make(&orig, 2) && make(&px2, 2) && make(&px1, 1)) {
            return;
        }
        let check = |px: &Path| {
            let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
            let info = lemonteavideo_media::probe::probe(&orig).unwrap();
            let proxy = Some(ProxyRef { path: px.to_string_lossy().into_owned(), relative_path: None, home_path: None, origin: ProxyOrigin::Auto, source_fx: None, alpha: None });
            let id = ed.apply(Command::AddMedia { path: orig.to_string_lossy().into_owned(), info: Some(info), proxy, fingerprint: None }).unwrap().created[0].clone();
            // 文字起こしも同じ: 既定はプロキシ（並びが同じとき）、元素材から読む設定なら元素材
            let tp = |s, o| crate::transcript_ui::transcribe_path(&ed.project, &id, s, o).unwrap();
            assert_eq!(tp(None, false), px.to_path_buf());
            assert_eq!(tp(Some(2), false), wave_source(&ed.project, &id, Some(2)).unwrap().0);
            assert_eq!((tp(None, true), tp(Some(2), true)), (orig.clone(), orig.clone()));
            (wave_source(&ed.project, &id, None).unwrap().0, wave_source(&ed.project, &id, Some(2)).unwrap())
        };
        assert_eq!(check(&px2), (px2.clone(), (px2.clone(), Some(2))));
        assert_eq!(check(&px1), (px1.clone(), (orig.clone(), Some(2))));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
