//! ビットパーフェクトの音声（タイムラインの「音声の内部処理」が `AudioProcessing::BitPerfect` のとき）。
//!
//! 可逆の素材のサンプルを、変換（深度・サンプリングレート・チャンネル数）も加工（音量・フェード・トランジション・
//! ラウドネス・リミッター・重ね合わせ）もせずに、そのまま並べて書き出す。許すのは:
//! - カットを横に並べること（各時刻に鳴る音は 1 つだけ）
//! - 何も鳴らないところ（デジタルの無音 = 0 で埋める）
//!
//! 素材の深度・チャンネル数（1〜8ch）・チャンネルの並びはすべて同じで、サンプリングレートはタイムラインの設定と同じでなければならない。
//! チャンネルの並び（5.1 など）は書き出したファイルにも素材と同じものを付ける（MKV の PCM だけは入れ物が並びを持たない）。
//! 違反は `check` が時刻と理由の一覧で返す（画面の警告と書き出しの前の確認で共通）。
//! 書き出しは `write_raw` が素材と同じ形式の生の PCM を作り、ffmpeg で PCM（同じ深度）か FLAC か WavPack に入れる（`crate::export`）。

use crate::timeline::TimelineView;
use anyhow::{Result, bail};
use lemonteavideo_core::{ClipSource, Project, Rational, TrackKind};
use lemonteavideo_media::pcm_reader::{MAX_CHANNELS, PcmFormat, PcmReader, PcmSample, pcm_format};
use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// 違反（タイムラインの `at` 秒から `end` 秒まで。タイムライン全体の設定なら 0 から 0）
#[derive(Debug, Clone, PartialEq)]
pub struct Problem {
    pub at: f64,
    pub end: f64,
    pub message: String,
}

/// そのまま書き出す 1 区間: タイムラインのサンプル `start` から `len` サンプル、素材のサンプル `source` から
#[derive(Debug, Clone, PartialEq)]
pub struct Segment {
    pub start: i64,
    pub len: i64,
    pub media_id: String,
    pub stream_index: Option<u32>,
    pub source: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    pub sample: PcmSample,
    pub rate: u32,
    pub channels: u32,
    /// チャンネルの並び（素材に情報がなければ `None`。そのときは ffmpeg がチャンネル数から決める）
    pub layout: Option<String>,
    pub segments: Vec<Segment>,
    /// 書き出しを止めない知らせ（掛からない音声のプラグインなど。`plugin_note`）
    pub notes: Vec<String>,
}

/// 素材の形式（ファイルの更新日時が変わるまで覚えておく。画面で毎回調べ直さないように）
fn format_of(path: &Path, stream: Option<u32>) -> std::result::Result<PcmFormat, String> {
    static CACHE: Mutex<Option<HashMap<(PathBuf, Option<u32>, Option<std::time::SystemTime>), std::result::Result<PcmFormat, String>>>> = Mutex::new(None);
    let mtime = std::fs::metadata(path).and_then(|m| m.modified()).ok();
    let key = (path.to_path_buf(), stream, mtime);
    if let Some(v) = CACHE.lock().unwrap().get_or_insert_with(HashMap::new).get(&key) {
        return v.clone();
    }
    let v = pcm_format(path, stream.map(|s| s as usize)).map_err(|e| tf!("音声を読めません: {e}"));
    CACHE.lock().unwrap().get_or_insert_with(HashMap::new).insert(key, v.clone());
    v
}

/// 切れ目の時刻から鳴り方が変わる最初のサンプル（`mixer` と同じ）
fn bound_sample(b: f64, rate: u32) -> i64 {
    (b * rate as f64 - 1e-6).ceil() as i64
}

/// 時刻の表示（分:秒.ミリ秒）
pub fn time_label(t: f64) -> String {
    let ms = (t.max(0.0) * 1000.0).round() as i64;
    format!("{}:{:02}.{:03}", ms / 60000, ms / 1000 % 60, ms % 1000)
}

impl Problem {
    pub fn label(&self) -> String {
        if self.end > self.at { format!("{} – {}  {}", time_label(self.at), time_label(self.end), self.message) } else { self.message.clone() }
    }
}

/// ラウドネスを揃える設定のあるクリップ（このタイムラインと、使っているグループの中）
fn loudness_clips(project: &Project, seq_id: &str, seen: &mut Vec<String>, out: &mut Vec<(String, String)>) {
    if seen.iter().any(|s| s == seq_id) {
        return;
    }
    seen.push(seq_id.to_string());
    let Some(seq) = project.sequence(seq_id) else { return };
    for t in &seq.tracks {
        // 無効のクリップは音を出さない
        for c in t.clips.iter().filter(|c| !c.disabled) {
            if t.kind == TrackKind::Audio && c.loudness.is_some() && !c.muted && !t.muted {
                out.push((seq.name.clone(), c.id.clone()));
            }
            if let ClipSource::Sequence { timeline_id, .. } = &c.source {
                loudness_clips(project, timeline_id, seen, out);
            }
        }
    }
}

/// 有効な音声のプラグインの数（このタイムラインのトラック・クリップと、使っているグループの中）
fn audio_plugins(project: &Project, seq_id: &str, seen: &mut Vec<String>) -> usize {
    if seen.iter().any(|s| s == seq_id) {
        return 0;
    }
    seen.push(seq_id.to_string());
    let Some(seq) = project.sequence(seq_id) else { return 0 };
    let mut n = 0;
    for t in &seq.tracks {
        n += t.audio_plugins.iter().filter(|e| e.enabled).count();
        for c in &t.clips {
            n += c.audio_plugins.iter().filter(|e| e.enabled).count();
            if let ClipSource::Sequence { timeline_id, .. } = &c.source {
                n += audio_plugins(project, timeline_id, seen);
            }
        }
    }
    n
}

/// ビットパーフェクトのタイムラインに音声のプラグイン（CLAP・VST3）・パンが付いていれば、掛からないことの知らせ。
/// ユーザーの方針: ビットパーフェクトでは音声のプラグインを無効にする（プレビューでも書き出しでも掛けない。`crate::mixer::fx_enabled`）。
/// 書き出しは止めない（素材のサンプルをそのまま書き出す）
pub fn plugin_note(project: &Project, seq_id: &str) -> Option<String> {
    if crate::mixer::fx_enabled(project, seq_id) {
        return None;
    }
    // タイムライン全体のエフェクトは、このタイムラインのものだけ (グループとして使ったときは掛からない)
    let own = project.sequence(seq_id).map_or(0, |s| s.settings.audio_plugins.iter().filter(|e| e.enabled).count());
    let n = audio_plugins(project, seq_id, &mut Vec::new()) + own;
    // パン (置く位置) も効かない (素材のチャンネルのまま)
    let pans = panned_clips(project, seq_id, &mut Vec::new());
    let what = match (n, pans) {
        (0, 0) => return None,
        (n, 0) => tf!("音声のプラグインのエフェクトが {n} 個"),
        (0, m) => tf!("パンを付けたクリップが {m} 個"),
        (n, m) => tf!("音声のプラグインのエフェクトが {n} 個、パンを付けたクリップが {m} 個"),
    };
    Some(tf!("{what}ありますが、ビットパーフェクトでは掛かりません (プレビューも書き出しも素材の音のまま)"))
}

/// パン（`Clip::pan`）を付けた音声のクリップの数（中のグループも）
fn panned_clips(project: &Project, seq_id: &str, seen: &mut Vec<String>) -> usize {
    if seen.iter().any(|s| s == seq_id) {
        return 0;
    }
    seen.push(seq_id.to_string());
    let Some(seq) = project.sequence(seq_id) else { return 0 };
    let mut n = 0;
    for t in &seq.tracks {
        for c in &t.clips {
            n += usize::from(c.pan.is_some() && t.kind == lemonteavideo_core::TrackKind::Audio);
            if let ClipSource::Sequence { timeline_id, .. } = &c.source {
                n += panned_clips(project, timeline_id, seen);
            }
        }
    }
    n
}

/// 素材 1 つがビットパーフェクトの条件（非圧縮・可逆圧縮、サンプリングレートがタイムライン (`rate`) と同じ、1〜8ch）に合うか。
/// 合えば素材の形式 (深度, チャンネル数, チャンネルの並び)、合わなければ理由。
/// ビットパーフェクトのタイムラインにクリップを置いたとき、合わない音声のクリップを無効にするのに使う（ほかの音と形式が同じかは呼ぶ側で比べる）
pub fn media_format(project: &Project, media_id: &str, stream: Option<u32>, rate: u32) -> std::result::Result<(PcmSample, u32, Option<String>), String> {
    let media = project.media(media_id).ok_or_else(|| tr!("素材がありません").to_string())?;
    let path = PathBuf::from(&media.path);
    if !path.exists() {
        return Err(tr!("元の素材が見つかりません").into());
    }
    let fmt = format_of(&path, stream)?;
    let sample = fmt.sample.as_ref().map(|s| *s).map_err(|e| tf!("{e} (使えるのは非圧縮・可逆圧縮の音声だけです)"))?;
    if fmt.rate != rate {
        return Err(tf!("サンプリングレート ({} Hz) がタイムライン ({rate} Hz) と違います", fmt.rate));
    }
    if fmt.channels == 0 || fmt.channels > MAX_CHANNELS {
        return Err(tf!("{}ch は扱えません (1〜{MAX_CHANNELS}ch まで)", fmt.channels));
    }
    Ok((sample, fmt.channels, fmt.layout.clone()))
}

/// 非圧縮・可逆圧縮で、サンプリングレートを合わせればビットパーフェクトで使える素材なら、そのサンプリングレート
pub fn lossless_rate(project: &Project, media_id: &str, stream: Option<u32>) -> Option<u32> {
    let media = project.media(media_id)?;
    let rate = format_of(&PathBuf::from(&media.path), stream).ok()?.rate;
    media_format(project, media_id, stream, rate).ok().map(|_| rate)
}

/// タイムラインのどのトラックで、いつ、どの素材が実際に鳴るか
/// (グループ・マルチカメラのクリップは、中の音が無効・ミュートで鳴らないことがあり、鳴る素材も中を見ないと分からない)
pub struct TrackSounds {
    rate: u32,
    /// (トラック, 頭・終わりのサンプル, 素材, ストリーム)
    list: Vec<(String, i64, i64, String, Option<u32>)>,
}

impl TrackSounds {
    pub fn new(project: &Project, seq_id: &str) -> TrackSounds {
        let (Some(seq), Ok(view)) = (project.sequence(seq_id), TimelineView::new(project, seq_id)) else { return TrackSounds { rate: 1, list: Vec::new() } };
        let rate = seq.settings.sample_rate.max(1);
        let end = bound_sample(project.sequence_duration(seq).as_f64(), rate);
        let mut cuts: Vec<i64> = view.boundaries().into_iter().map(|b| bound_sample(b, rate)).filter(|s| (0..end).contains(s)).chain([0, end]).collect();
        cuts.sort();
        cuts.dedup();
        let list = cuts.windows(2).flat_map(|w| view.audio_at_sample(w[0], rate).into_iter().map(|c| (c.track_id, w[0], w[1], c.media_id, c.stream_index))).collect();
        TrackSounds { rate, list }
    }

    /// トラック `track_id` で、時刻 `from`〜`to` に鳴る素材とストリーム (鳴る順。同じ素材が続くこともある)
    pub fn between<'a>(&'a self, track_id: &'a str, from: Rational, to: Rational) -> impl Iterator<Item = (&'a str, Option<u32>)> + 'a {
        let (a, b) = (bound_sample(from.as_f64(), self.rate), bound_sample(to.as_f64(), self.rate));
        self.list.iter().filter(move |(t, s, e, ..)| t == track_id && *s < b && a < *e && a < b).map(|(.., m, st)| (m.as_str(), *st))
    }
}

/// タイムラインを調べ、書き出せるなら `Plan`、違反があればその一覧（違反があっても分かる範囲の Plan は返さない）
pub fn check(project: &Project, seq_id: &str) -> std::result::Result<Plan, Vec<Problem>> {
    check_impl(project, seq_id, &mut Vec::new())
}

/// 鳴っている非圧縮・可逆圧縮の素材のサンプリングレート（出てくる順、重複なし）。タイムラインの設定と違えば変更を勧めるのに使う
pub fn source_rates(project: &Project, seq_id: &str) -> Vec<u32> {
    let mut rates = Vec::new();
    let _ = check_impl(project, seq_id, &mut rates);
    rates
}

fn check_impl(project: &Project, seq_id: &str, rates: &mut Vec<u32>) -> std::result::Result<Plan, Vec<Problem>> {
    let mut problems: Vec<Problem> = Vec::new();
    let Some(seq) = project.sequence(seq_id) else { return Err(vec![Problem { at: 0.0, end: 0.0, message: tr!("タイムラインがありません").into() }]) };
    let rate = seq.settings.sample_rate.max(1);
    let whole = |m: &str| Problem { at: 0.0, end: 0.0, message: m.to_string() };
    if seq.settings.loudness.target_lufs.is_some() {
        problems.push(whole(tr!("書き出しのラウドネスを合わせる設定はオフにしてください (音量が変わります)")));
    }
    if seq.settings.loudness.peak_db.is_some() {
        problems.push(whole(tr!("「ピークを抑える」はオフにしてください (リミッターで音が変わります)")));
    }
    let mut loud = Vec::new();
    loudness_clips(project, seq_id, &mut Vec::new(), &mut loud);
    if !loud.is_empty() {
        problems.push(whole(&tf!("ラウドネスを揃える設定のクリップが {} 個あります (音量が変わります)", loud.len())));
    }
    let view = match TimelineView::new(project, seq_id) {
        Ok(v) => v,
        Err(e) => return Err(vec![whole(&format!("{e}"))]),
    };
    let end = bound_sample(project.sequence_duration(seq).as_f64(), rate);
    let mut cuts: Vec<i64> = view.boundaries().into_iter().map(|b| bound_sample(b, rate)).filter(|s| *s < end).collect();
    cuts.push(0);
    cuts.push(end);
    cuts.sort();
    cuts.dedup();
    // 基準の形式（最初に鳴る素材）
    let mut reference: Option<(PcmSample, u32, Option<String>)> = None;
    let mut segments: Vec<Segment> = Vec::new();
    let add = |problems: &mut Vec<Problem>, a: i64, b: i64, message: String| {
        let (at, end) = (a as f64 / rate as f64, b as f64 / rate as f64);
        // 続いている同じ違反は 1 つにまとめる
        if let Some(p) = problems.iter_mut().rev().find(|p| p.message == message) {
            if (p.end - at).abs() < 1e-9 {
                p.end = end;
                return;
            }
        }
        problems.push(Problem { at, end, message });
    };
    for w in cuts.windows(2) {
        let (a, b) = (w[0], w[1]);
        if b <= a {
            continue;
        }
        let cs = view.audio_at_sample(a, rate);
        if cs.is_empty() {
            continue;
        }
        if cs.len() > 1 {
            add(&mut problems, a, b, tf!("{} 個の音が重なっています (重ねると混ぜることになります)", cs.len()));
            continue;
        }
        let c = &cs[0];
        if c.speed_changed() {
            add(&mut problems, a, b, tr!("速度を変えています (速度は 100% にしてください)").to_string());
            continue;
        }
        if c.ramping || c.gain != 1.0 {
            let what = if c.ramping { tr!("フェード・トランジション") } else { tr!("音量") };
            add(&mut problems, a, b, tf!("{what}で音が変わります (音量は 0 dB、フェードなしにしてください)"));
            continue;
        }
        let Some(media) = project.media(&c.media_id) else { continue };
        let name = Path::new(&media.path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| media.path.clone());
        let path = PathBuf::from(&media.path);
        if !path.exists() {
            add(&mut problems, a, b, tf!("{name}: 元の素材が見つかりません (プロキシの音は使えません)"));
            continue;
        }
        let fmt = match format_of(&path, c.stream_index) {
            Ok(f) => f,
            Err(e) => {
                add(&mut problems, a, b, format!("{name}: {e}"));
                continue;
            }
        };
        let sample = match &fmt.sample {
            Ok(s) => *s,
            Err(e) => {
                add(&mut problems, a, b, tf!("{name}: {e} (使えるのは非圧縮・可逆圧縮の音声だけです)"));
                continue;
            }
        };
        if !rates.contains(&fmt.rate) {
            rates.push(fmt.rate);
        }
        if fmt.rate != rate {
            add(&mut problems, a, b, tf!("{name}: サンプリングレート ({} Hz) がタイムライン ({rate} Hz) と違います", fmt.rate));
            continue;
        }
        if fmt.channels == 0 || fmt.channels > MAX_CHANNELS {
            add(&mut problems, a, b, tf!("{name}: {}ch は扱えません (1〜{MAX_CHANNELS}ch まで)", fmt.channels));
            continue;
        }
        match &reference {
            None => reference = Some((sample, fmt.channels, fmt.layout.clone())),
            Some((s, ch, _)) if *s != sample || *ch != fmt.channels => {
                add(&mut problems, a, b, tf!("{name}: {} / {}ch がほかの音 ({} / {ch}ch) と違います", sample.label(), fmt.channels, s.label()));
                continue;
            }
            Some((_, _, Some(l))) if fmt.layout.as_ref().is_some_and(|x| x != l) => {
                add(&mut problems, a, b, tf!("{name}: チャンネルの並び ({}) がほかの音 ({l}) と違います", fmt.layout.as_deref().unwrap_or("")));
                continue;
            }
            Some((_, _, None)) if fmt.layout.is_some() => reference.as_mut().unwrap().2 = fmt.layout.clone(),
            _ => {}
        }
        let source = (c.media_time * rate as f64).round() as i64;
        match segments.last_mut() {
            Some(p) if p.media_id == c.media_id && p.stream_index == c.stream_index && p.start + p.len == a && p.source + p.len == source => p.len += b - a,
            _ => segments.push(Segment { start: a, len: b - a, media_id: c.media_id.clone(), stream_index: c.stream_index, source }),
        }
    }
    if !problems.is_empty() {
        return Err(problems);
    }
    // 音がまったくないときは 16 ビット・ステレオの無音
    let (sample, channels, layout) = reference.unwrap_or((PcmSample::S16, 2, None));
    Ok(Plan { sample, rate, channels, layout, segments, notes: plugin_note(project, seq_id).into_iter().collect() })
}

/// 書き出しの前の確認: 違反があれば一覧を Err で
pub fn plan(project: &Project, seq_id: &str) -> Result<Plan> {
    match check(project, seq_id) {
        Ok(p) => Ok(p),
        Err(ps) => {
            let list: Vec<String> = ps.iter().take(20).map(|p| tf!("・{}", p.label())).collect();
            let more = if ps.len() > 20 { tf!("\n…ほか {} 件", ps.len() - 20) } else { String::new() };
            bail!(tf!("音声の内部処理がビットパーフェクトのため書き出せません ({} 件):\n{}{more}\n(タイムラインの設定で 32-bit float にすると書き出せます)", ps.len(), list.join("\n")))
        }
    }
}

/// タイムラインのサンプル `s0` から `total` サンプルを、素材と同じ形式の生の PCM（インターリーブ・リトルエンディアン）で書く
pub fn write_raw(project: &Project, plan: &Plan, s0: i64, total: i64, out_path: &Path, cancel: Option<&std::sync::atomic::AtomicBool>, progress: &mut dyn FnMut(f64)) -> Result<()> {
    let frame_bytes = plan.sample.bytes() * plan.channels as usize;
    let silence_byte = if plan.sample == PcmSample::U8 { 128u8 } else { 0 };
    let mut out = std::io::BufWriter::new(std::fs::File::create(out_path)?);
    let mut readers: HashMap<(String, Option<u32>), PcmReader> = HashMap::new();
    let end = s0 + total;
    let mut pos = s0;
    let mut bytes = Vec::new();
    let silence = |out: &mut std::io::BufWriter<std::fs::File>, n: i64| -> Result<()> {
        let chunk = vec![silence_byte; frame_bytes * 4096];
        let mut left = n as usize;
        while left > 0 {
            let k = left.min(4096);
            out.write_all(&chunk[..k * frame_bytes])?;
            left -= k;
        }
        Ok(())
    };
    for seg in &plan.segments {
        let (a, b) = (seg.start.max(s0), (seg.start + seg.len).min(end));
        if b <= a {
            continue;
        }
        if a > pos {
            silence(&mut out, a - pos)?;
        }
        let key = (seg.media_id.clone(), seg.stream_index);
        if !readers.contains_key(&key) {
            let m = project.media(&seg.media_id).ok_or_else(|| anyhow::anyhow!(tf!("素材がありません: {}", seg.media_id)))?;
            let r = PcmReader::open(Path::new(&m.path), seg.stream_index.map(|s| s as usize), plan.sample)?;
            readers.insert(key.clone(), r);
        }
        let r = readers.get_mut(&key).unwrap();
        let from = seg.source + (a - seg.start);
        if r.position() != from {
            r.seek(from)?;
        }
        let mut left = b - a;
        while left > 0 {
            let k = left.min(48000) as usize;
            bytes.clear();
            r.read(k, &mut bytes)?;
            out.write_all(&bytes)?;
            left -= k as i64;
            progress(((b - left - s0) as f64 / total.max(1) as f64).min(1.0));
            if cancel.is_some_and(|c| c.load(std::sync::atomic::Ordering::Relaxed)) {
                bail!(tr!("中止しました"));
            }
        }
        pos = b;
    }
    if end > pos {
        silence(&mut out, end - pos)?;
    }
    out.flush()?;
    Ok(())
}

/// WavPack を入れられる出力の拡張子か（Matroska と WavPack そのもの。MOV・MP4・WebM・CAF には入らない）
pub fn wavpack_ext_ok(ext: &str) -> bool {
    matches!(ext.to_ascii_lowercase().as_str(), "mkv" | "mka" | "wv")
}

/// 書き出しの音声のエンコーダーの指定を、ビットパーフェクトに合わせて直す: FLAC（16 / 24 ビットだけ）・
/// WavPack（16 / 24 / 32 ビット・32 ビット浮動小数点。MKV / MKA / WV だけ）はそのまま、それ以外は素材と同じ深度の PCM。
/// 音質・ビットレートなどの指定は外す。入れられない形式（MP4 の PCM・WebM・MKV 以外の WavPack）は Err。
/// 圧縮する形式のまま（AAC・Opus など。プリセットの既定）なら、MP4 では FLAC にする（画面の「自動」と同じ。MP4 には PCM を入れられない）
pub fn fix_encoder_args(args: &mut Vec<String>, sample: PcmSample, output: &Path) -> Result<&'static str> {
    let ext = output.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    let asked = |c: &str| args.windows(2).any(|w| w[0] == "-c:a" && w[1] == c);
    let chosen = args.windows(2).any(|w| w[0] == "-c:a" && (w[1].starts_with("pcm_") || w[1] == "flac" || w[1] == "wavpack"));
    let codec: &'static str = if (asked("flac") || !chosen && matches!(ext.as_str(), "mp4" | "m4v")) && sample.flac_ok() {
        "flac"
    } else if asked("wavpack") && sample.wavpack_ok() {
        if !wavpack_ext_ok(&ext) {
            bail!(tr!("WavPack の音声は MKV / MKA / WV にしか入れられません。出力の形式を変えるか、音声を PCM にしてください"));
        }
        "wavpack"
    } else {
        sample.pcm_codec()
    };
    let mut i = 0;
    let mut set = false;
    while i < args.len() {
        match args[i].as_str() {
            "-c:a" | "-acodec" | "-codec:a" if i + 1 < args.len() => {
                args[i + 1] = codec.to_string();
                set = true;
                i += 2;
            }
            "-b:a" | "-q:a" | "-aac_coder" | "-aac_at_mode" | "-aac_at_quality" | "-ar" | "-ac" | "-sample_fmt" | "-af" | "-filter:a" | "-compression_level" if i + 1 < args.len() => {
                args.drain(i..i + 2);
            }
            _ => i += 1,
        }
    }
    if !set {
        args.extend(["-c:a".to_string(), codec.to_string()]);
    }
    if codec == "flac" && sample == PcmSample::S24 {
        // 32 ビットに広げた 24 ビットを、24 ビットの FLAC として入れる
        args.extend(["-sample_fmt".to_string(), "s32".to_string(), "-bits_per_raw_sample".to_string(), "24".to_string()]);
    }
    if codec == "wavpack" && sample == PcmSample::S24 {
        // 同じく 24 ビットの WavPack として入れる（WavPack は平面の s32p で受ける）
        args.extend(["-sample_fmt".to_string(), "s32p".to_string(), "-bits_per_raw_sample".to_string(), "24".to_string()]);
    }
    match (ext.as_str(), codec) {
        ("mov", "flac") => bail!(tr!("MOV には FLAC の音声を入れられません。MKV か MP4 にするか、音声を PCM にしてください")),
        ("mpg" | "mpeg" | "vob", _) => bail!(tr!("MPG にはビットパーフェクトの音声 (PCM / FLAC / WavPack) を入れられません。MOV か MKV にしてください")),
        ("webm", _) => bail!(tr!("WebM にはビットパーフェクトの音声 (PCM / FLAC / WavPack) を入れられません。MOV か MKV にしてください")),
        ("mp4" | "m4v", c) if c != "flac" => bail!(tr!("MP4 には PCM の音声を入れられません。MOV か MKV にするか、音声を FLAC にしてください")),
        _ => {}
    }
    Ok(codec)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use lemonteavideo_core::command::{Command, Editor};
    use lemonteavideo_core::*;

    /// テスト用の WAV（PCM 整数、インターリーブ）。値は位置から決まる疑似乱数（全ビットを使う）
    pub(crate) fn write_wav(path: &Path, bits: u16, rate: u32, channels: u16, frames: usize, seed: u64) {
        let bps = bits as usize / 8;
        let mut data = Vec::with_capacity(frames * channels as usize * bps);
        let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        for _ in 0..frames * channels as usize {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            data.extend_from_slice(&x.to_le_bytes()[..bps]);
        }
        let mut b = Vec::new();
        b.extend_from_slice(b"RIFF");
        b.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
        b.extend_from_slice(b"WAVEfmt ");
        b.extend_from_slice(&16u32.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&channels.to_le_bytes());
        b.extend_from_slice(&rate.to_le_bytes());
        b.extend_from_slice(&(rate * channels as u32 * bps as u32).to_le_bytes());
        b.extend_from_slice(&(channels * bits / 8).to_le_bytes());
        b.extend_from_slice(&bits.to_le_bytes());
        b.extend_from_slice(b"data");
        b.extend_from_slice(&(data.len() as u32).to_le_bytes());
        b.extend_from_slice(&data);
        std::fs::write(path, b).unwrap();
    }

    fn info(bits: u32, rate: u32) -> MediaInfo {
        MediaInfo { video_tracks: Vec::new(), duration: Rational::integer(4), video: None, audio: vec![AudioInfo { stream_index: 0, codec: format!("pcm_s{bits}le"), channels: 2, sample_rate: rate, title: None }] }
    }

    struct Tl {
        ed: Editor,
        seq: String,
        track: String,
    }

    fn timeline(rate: u32) -> Tl {
        let mut st = SequenceSettings::default();
        st.sample_rate = rate;
        st.audio_processing = AudioProcessing::BitPerfect;
        let mut ed = Editor::new(Project::new("t", st.clone()));
        let seq = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: Some(st) }).unwrap().created[0].clone();
        let track = ed.apply(Command::AddTrack { timeline_id: seq.clone(), kind: TrackKind::Audio, name: "A1".into() }).unwrap().created[0].clone();
        Tl { ed, seq, track }
    }

    fn add_media(tl: &mut Tl, path: &Path, bits: u32, rate: u32) -> String {
        tl.ed.apply(Command::AddMedia { path: path.to_string_lossy().into(), info: Some(info(bits, rate)), proxy: None, fingerprint: None }).unwrap().created[0].clone()
    }

    fn add_clip(tl: &mut Tl, m: &str, start: Rational, src_in: Rational, dur: Rational) -> String {
        let src = ClipSource::Media { media_id: m.to_string(), stream_index: None };
        tl.ed.apply(Command::AddClip { timeline_id: tl.seq.clone(), track_id: tl.track.clone(), source: src, start, source_in: src_in, duration: dur, link: None }).unwrap().created[0].clone()
    }

    /// テストごとの作業フォルダ（並んで動くテストが互いに消さないよう別々に）
    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("lemonteavideo-bitperfect-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// 素材の WAV の、サンプル `from` から `n` サンプルのバイト列（ヘッダーは 44 バイト）
    fn wav_slice(path: &Path, bits: usize, ch: usize, from: usize, n: usize) -> Vec<u8> {
        let b = std::fs::read(path).unwrap();
        let fb = bits / 8 * ch;
        b[44 + from * fb..44 + (from + n) * fb].to_vec()
    }

    /// 並べた 2 つのカット（24 ビット）を書いた生の PCM が、素材のサンプルとビット単位で同じ。隙間は 0
    #[test]
    fn raw_matches_source_samples() {
        const R: u32 = 48000;
        let d = dir("raw");
        let (wa, wb) = (d.join("a24.wav"), d.join("b24.wav"));
        write_wav(&wa, 24, R, 2, R as usize * 4, 1);
        write_wav(&wb, 24, R, 2, R as usize * 4, 2);
        let mut tl = timeline(R);
        let ma = add_media(&mut tl, &wa, 24, R);
        let mb = add_media(&mut tl, &wb, 24, R);
        // A の 1 秒から 1 秒分を 0 秒に、B の 0.5 秒から 1 秒分を 1.5 秒に（1 – 1.5 秒は隙間）
        add_clip(&mut tl, &ma, Rational::ZERO, Rational::integer(1), Rational::integer(1));
        add_clip(&mut tl, &mb, Rational::new(3, 2), Rational::new(1, 2), Rational::integer(1));
        let plan = check(&tl.ed.project, &tl.seq).unwrap();
        assert_eq!(plan.sample, PcmSample::S24);
        assert_eq!(plan.channels, 2);
        let out = d.join("out.s24");
        let total = (R as i64 * 5) / 2;
        write_raw(&tl.ed.project, &plan, 0, total, &out, None, &mut |_| {}).unwrap();
        let got = std::fs::read(&out).unwrap();
        let fb = 6;
        assert_eq!(got.len(), total as usize * fb);
        let r = R as usize;
        assert_eq!(&got[..r * fb], &wav_slice(&wa, 24, 2, r, r)[..]);
        assert!(got[r * fb..r * 3 / 2 * fb].iter().all(|b| *b == 0));
        assert_eq!(&got[r * 3 / 2 * fb..r * 5 / 2 * fb], &wav_slice(&wb, 24, 2, r / 2, r)[..]);
        // 範囲の途中から書いても同じ
        let out2 = d.join("out2.s24");
        write_raw(&tl.ed.project, &plan, r as i64 / 2, r as i64, &out2, None, &mut |_| {}).unwrap();
        assert_eq!(std::fs::read(&out2).unwrap(), got[r / 2 * fb..r * 3 / 2 * fb].to_vec());
        let _ = std::fs::remove_dir_all(&d);
    }

    /// 違反: 重なり・音量・別の深度・別のレート・ピークを抑える設定
    #[test]
    fn detects_violations() {
        const R: u32 = 48000;
        let d = dir("v");
        let (w24, w16, w44) = (d.join("a24.wav"), d.join("b16.wav"), d.join("c24_44.wav"));
        write_wav(&w24, 24, R, 2, R as usize * 4, 3);
        write_wav(&w16, 16, R, 2, R as usize * 4, 4);
        write_wav(&w44, 24, 44100, 2, 44100 * 4, 5);
        let has = |tl: &Tl, k: &str| match check(&tl.ed.project, &tl.seq) {
            Ok(_) => false,
            Err(ps) => ps.iter().any(|p| p.message.contains(k)),
        };
        // 重なり（別のトラック）
        let mut tl = timeline(R);
        let m = add_media(&mut tl, &w24, 24, R);
        add_clip(&mut tl, &m, Rational::ZERO, Rational::ZERO, Rational::integer(2));
        assert!(check(&tl.ed.project, &tl.seq).is_ok());
        let t2 = tl.ed.apply(Command::AddTrack { timeline_id: tl.seq.clone(), kind: TrackKind::Audio, name: "A2".into() }).unwrap().created[0].clone();
        let src = ClipSource::Media { media_id: m.clone(), stream_index: None };
        tl.ed.apply(Command::AddClip { timeline_id: tl.seq.clone(), track_id: t2, source: src, start: Rational::integer(1), source_in: Rational::ZERO, duration: Rational::integer(2), link: None }).unwrap();
        match check(&tl.ed.project, &tl.seq) {
            Err(ps) => {
                let p = ps.iter().find(|p| p.message.contains("重なって")).unwrap();
                assert_eq!((p.at, p.end), (1.0, 2.0));
            }
            Ok(_) => panic!("重なりを見逃した"),
        }
        // 音量
        let mut tl = timeline(R);
        let m = add_media(&mut tl, &w24, 24, R);
        let c = add_clip(&mut tl, &m, Rational::ZERO, Rational::ZERO, Rational::integer(2));
        tl.ed.apply(Command::SetClipGain { timeline_id: tl.seq.clone(), clip_id: c, gain_db: -3.0 }).unwrap();
        assert!(has(&tl, "音量"));
        // 深度が違う
        let mut tl = timeline(R);
        let a = add_media(&mut tl, &w24, 24, R);
        let b = add_media(&mut tl, &w16, 16, R);
        add_clip(&mut tl, &a, Rational::ZERO, Rational::ZERO, Rational::integer(1));
        add_clip(&mut tl, &b, Rational::integer(1), Rational::ZERO, Rational::integer(1));
        assert!(has(&tl, "ほかの音"));
        // サンプリングレートがタイムラインと違う
        let mut tl = timeline(R);
        let c = add_media(&mut tl, &w44, 24, 44100);
        add_clip(&mut tl, &c, Rational::ZERO, Rational::ZERO, Rational::integer(1));
        assert!(has(&tl, "44100 Hz"));
        assert_eq!(source_rates(&tl.ed.project, &tl.seq), vec![44100]);
        // ピークを抑える
        let mut tl = timeline(R);
        let m = add_media(&mut tl, &w24, 24, R);
        add_clip(&mut tl, &m, Rational::ZERO, Rational::ZERO, Rational::integer(1));
        let mut st = tl.ed.project.sequence(&tl.seq).unwrap().settings.clone();
        st.loudness.peak_db = Some(-1.0);
        tl.ed.apply(Command::SetTimelineSettings { timeline_id: tl.seq.clone(), settings: st, adjust: None }).unwrap();
        assert!(has(&tl, "ピークを抑える"));
        let _ = std::fs::remove_dir_all(&d);
    }

    fn export_with(project: &Project, seq: &str, out: &Path, audio_codec: &str) -> anyhow::Result<()> {
        let spec = crate::ExportSpec {
            timeline_id: seq.to_string(),
            output: out.to_path_buf(),
            ffmpeg: lemonteavideo_media::builder::find_ffmpeg(),
            encoder_args: ["-c:v", "ffv1", "-c:a", audio_codec].map(String::from).to_vec(),
            range: None,
            size: None,
            use_proxy: false,
            decode: lemonteavideo_media::vram::DecodeMode::Cpu,
            cancel: None,
            chroma: None,
            bit_depth: None,
            chapters: false,
            gpu: None,
            frame_rate: None,
            sdr: false,
            alpha: Default::default(),
        };
        crate::export(project, &spec, |_| {}).map(|_| ())
    }

    /// 書き出したファイルの音声（素材と同じ形式で読む）の先頭から `n` サンプル
    fn read_out(path: &Path, sample: PcmSample, n: usize) -> Vec<u8> {
        let f = pcm_format(path, None).unwrap();
        assert_eq!(f.sample, Ok(sample), "{f:?}");
        let mut r = PcmReader::open(path, None, sample).unwrap();
        let mut v = Vec::new();
        r.read(n, &mut v).unwrap();
        v
    }

    /// 書き出し全体（ffmpeg で MKV に入れる）: PCM でも FLAC でも、音声のサンプルが素材とビット単位で同じ
    #[test]
    fn export_pcm_and_flac_match_source() {
        if !lemonteavideo_media::builder::find_ffmpeg().exists() {
            eprintln!("ffmpeg がないので飛ばす");
            return;
        }
        const R: u32 = 48000;
        let d = dir("e");
        let (wa, wb) = (d.join("a24.wav"), d.join("b24.wav"));
        write_wav(&wa, 24, R, 2, R as usize * 3, 11);
        write_wav(&wb, 24, R, 2, R as usize * 3, 12);
        let mut tl = timeline(R);
        let mut st = tl.ed.project.sequence(&tl.seq).unwrap().settings.clone();
        (st.width, st.height, st.frame_rate) = (64, 36, Rational::integer(30));
        tl.ed.apply(Command::SetTimelineSettings { timeline_id: tl.seq.clone(), settings: st, adjust: None }).unwrap();
        let ma = add_media(&mut tl, &wa, 24, R);
        let mb = add_media(&mut tl, &wb, 24, R);
        // 0 – 1 秒は A の 2 秒から、1 – 2 秒は B の 0.5 秒から（カットの切れ目がサンプルの途中にならないよう整数秒）
        add_clip(&mut tl, &ma, Rational::ZERO, Rational::integer(2), Rational::integer(1));
        add_clip(&mut tl, &mb, Rational::integer(1), Rational::new(1, 2), Rational::integer(1));
        let r = R as usize;
        let mut want = wav_slice(&wa, 24, 2, r * 2, r);
        want.extend(wav_slice(&wb, 24, 2, r / 2, r));
        for (codec, name) in [("pcm_s16le", "pcm.mkv"), ("flac", "flac.mkv")] {
            let out = d.join(name);
            export_with(&tl.ed.project, &tl.seq, &out, codec).unwrap();
            let got = read_out(&out, PcmSample::S24, r * 2);
            assert!(got == want, "{codec}: 書き出した音声が素材と違う");
        }
        // MP4 に PCM は入れられない（はっきり止める）。エンコーダーを選んでいない (プリセットの AAC のまま) なら、FLAC にする
        let e = export_with(&tl.ed.project, &tl.seq, &d.join("x.mp4"), "pcm_s24le").unwrap_err();
        assert!(format!("{e}").contains("MP4"), "{e}");
        let out = d.join("auto.mp4");
        export_with(&tl.ed.project, &tl.seq, &out, "aac").unwrap();
        assert!(read_out(&out, PcmSample::S24, r * 2) == want, "MP4 の自動の FLAC");
        // 違反があれば書き出さない
        let c = tl.ed.project.sequence(&tl.seq).unwrap().tracks.iter().flat_map(|t| t.clips.iter()).next().unwrap().id.clone();
        tl.ed.apply(Command::SetClipGain { timeline_id: tl.seq.clone(), clip_id: c, gain_db: 1.0 }).unwrap();
        let e = export_with(&tl.ed.project, &tl.seq, &d.join("y.mkv"), "flac").unwrap_err();
        assert!(format!("{e}").contains("ビットパーフェクト"), "{e}");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// 動画サイト向け (YouTube・niconico・X): ビットパーフェクトのタイムラインは、素材と同じ深度の PCM を MOV に入れる
    #[test]
    fn site_export_keeps_source_samples() {
        use crate::sites;
        let ff = lemonteavideo_media::builder::find_ffmpeg();
        if !ff.exists() {
            eprintln!("ffmpeg がないので飛ばす");
            return;
        }
        const R: u32 = 48000;
        let d = dir("site");
        let wa = d.join("a24.wav");
        write_wav(&wa, 24, R, 2, R as usize * 3, 21);
        let mut tl = timeline(R);
        let mut st = tl.ed.project.sequence(&tl.seq).unwrap().settings.clone();
        (st.width, st.height, st.frame_rate) = (320, 180, Rational::integer(30));
        tl.ed.apply(Command::SetTimelineSettings { timeline_id: tl.seq.clone(), settings: st, adjust: None }).unwrap();
        let ma = add_media(&mut tl, &wa, 24, R);
        add_clip(&mut tl, &ma, Rational::ZERO, Rational::integer(1), Rational::integer(1));
        let r = R as usize;
        let want = wav_slice(&wa, 24, 2, r, r);
        let src = sites::source(&tl.ed.project, &tl.seq).unwrap();
        assert_eq!(src.bit_perfect, Some(Ok(PcmSample::S24)));
        let yt = sites::Options { site: sites::Site::YouTube, ..Default::default() };
        let pl = sites::plan(yt.profile(), &yt, &src).unwrap();
        if sites::pick_encoder(&ff, &pl, 18).is_none() {
            eprintln!("H.265 のエンコーダーがないので飛ばす");
            return;
        }
        let nico = sites::Options { site: sites::Site::Niconico, ..Default::default() };
        for o in [yt, nico] {
            let out = d.join(format!("{}.mov", o.site.id()));
            let spec = crate::ExportSpec {
                timeline_id: tl.seq.clone(),
                output: out.clone(),
                ffmpeg: ff.clone(),
                encoder_args: Vec::new(),
                range: None,
                size: None,
                use_proxy: false,
                decode: lemonteavideo_media::vram::DecodeMode::Cpu,
                cancel: None,
                chroma: None,
                bit_depth: None,
                chapters: false,
                gpu: None,
                frame_rate: None,
                sdr: false,
                alpha: Default::default(),
            };
            let rep = sites::export(&tl.ed.project, &spec, &o, |_| {}).unwrap_or_else(|e| panic!("{:?}: {e:#}", o.site));
            assert_eq!(rep.plan.audio, sites::Audio::Pcm("pcm_s24le"));
            assert!(read_out(&out, PcmSample::S24, r) == want, "{:?}: 書き出した音声が素材と違う", o.site);
        }
        // X は 24-bit の素材もそのまま
        let x = sites::Options { site: sites::Site::X, ..Default::default() };
        assert_eq!(sites::plan(x.profile(), &x, &src).unwrap().audio, sites::Audio::Pcm("pcm_s24le"));
        // 16-bit の素材なら X にも素材のまま
        let w16 = d.join("a16.wav");
        write_wav(&w16, 16, R, 2, R as usize * 3, 22);
        let mut t16 = timeline(R);
        let mut st = t16.ed.project.sequence(&t16.seq).unwrap().settings.clone();
        (st.width, st.height, st.frame_rate) = (320, 180, Rational::integer(30));
        t16.ed.apply(Command::SetTimelineSettings { timeline_id: t16.seq.clone(), settings: st, adjust: None }).unwrap();
        let m16 = add_media(&mut t16, &w16, 16, R);
        add_clip(&mut t16, &m16, Rational::ZERO, Rational::integer(1), Rational::integer(1));
        let out = d.join("x.mov");
        let spec = crate::ExportSpec {
            timeline_id: t16.seq.clone(),
            output: out.clone(),
            ffmpeg: ff.clone(),
            encoder_args: Vec::new(),
            range: None,
            size: None,
            use_proxy: false,
            decode: lemonteavideo_media::vram::DecodeMode::Cpu,
            cancel: None,
            chroma: None,
            bit_depth: None,
            chapters: false,
            gpu: None,
            frame_rate: None,
            sdr: false,
            alpha: Default::default(),
        };
        let rep = sites::export(&t16.ed.project, &spec, &x, |_| {}).unwrap_or_else(|e| panic!("X: {e:#}"));
        assert_eq!(rep.plan.audio, sites::Audio::Pcm("pcm_s16le"));
        assert!(read_out(&out, PcmSample::S16, r) == wav_slice(&w16, 16, 2, r, r), "X: 書き出した音声が素材と違う");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// 64-bit float / 32-bit float: 音量 0 dB の 16 ビットの素材は、ミックスしても値が変わらない（x / 32768）。
    /// 書き出しはタイムラインのサンプリングレート（44100 Hz）
    #[test]
    fn float_export_keeps_values_and_rate() {
        if !lemonteavideo_media::builder::find_ffmpeg().exists() {
            eprintln!("ffmpeg がないので飛ばす");
            return;
        }
        const R: u32 = 44100;
        let d = dir("f");
        let w = d.join("a16.wav");
        write_wav(&w, 16, R, 2, R as usize * 2, 21);
        for (proc, codec, sample) in [(AudioProcessing::Float64, "pcm_f64le", PcmSample::F64), (AudioProcessing::Float32, "pcm_f32le", PcmSample::F32)] {
            let mut tl = timeline(R);
            let mut st = tl.ed.project.sequence(&tl.seq).unwrap().settings.clone();
            (st.width, st.height, st.frame_rate, st.audio_processing) = (64, 36, Rational::integer(30), proc);
            tl.ed.apply(Command::SetTimelineSettings { timeline_id: tl.seq.clone(), settings: st, adjust: None }).unwrap();
            let m = add_media(&mut tl, &w, 16, R);
            add_clip(&mut tl, &m, Rational::ZERO, Rational::ZERO, Rational::integer(1));
            let out = d.join(format!("{codec}.mkv"));
            export_with(&tl.ed.project, &tl.seq, &out, codec).unwrap();
            let f = pcm_format(&out, None).unwrap();
            assert_eq!(f.rate, R);
            let got = read_out(&out, sample, R as usize);
            let src = wav_slice(&w, 16, 2, 0, R as usize);
            let vals: Vec<f64> = match sample {
                PcmSample::F64 => got.chunks_exact(8).map(|c| f64::from_le_bytes(c.try_into().unwrap())).collect(),
                _ => got.chunks_exact(4).map(|c| f32::from_le_bytes(c.try_into().unwrap()) as f64).collect(),
            };
            for (i, (v, s)) in vals.iter().zip(src.chunks_exact(2)).enumerate() {
                let want = i16::from_le_bytes([s[0], s[1]]) as f64 / 32768.0;
                assert!(*v == want, "{proc:?}: {i} 番目 {v} != {want}");
            }
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    /// チャンネルの並びの情報を持つ WAV（WAVE_FORMAT_EXTENSIBLE。`mask` は話者の位置のビット）。値は `write_wav` と同じ作り方
    fn write_wav_ext(path: &Path, bits: u16, rate: u32, channels: u16, mask: u32, frames: usize, seed: u64) {
        let plain = path.with_extension("plain.wav");
        write_wav(&plain, bits, rate, channels, frames, seed);
        let data = std::fs::read(&plain).unwrap()[44..].to_vec();
        let _ = std::fs::remove_file(&plain);
        let mut b = Vec::new();
        b.extend_from_slice(b"RIFF");
        b.extend_from_slice(&(60 + data.len() as u32).to_le_bytes());
        b.extend_from_slice(b"WAVEfmt ");
        b.extend_from_slice(&40u32.to_le_bytes());
        b.extend_from_slice(&0xFFFEu16.to_le_bytes());
        b.extend_from_slice(&channels.to_le_bytes());
        b.extend_from_slice(&rate.to_le_bytes());
        b.extend_from_slice(&(rate * channels as u32 * bits as u32 / 8).to_le_bytes());
        b.extend_from_slice(&(channels * bits / 8).to_le_bytes());
        b.extend_from_slice(&bits.to_le_bytes());
        b.extend_from_slice(&22u16.to_le_bytes());
        b.extend_from_slice(&bits.to_le_bytes());
        b.extend_from_slice(&mask.to_le_bytes());
        // KSDATAFORMAT_SUBTYPE_PCM
        b.extend_from_slice(&[0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71]);
        b.extend_from_slice(b"data");
        b.extend_from_slice(&(data.len() as u32).to_le_bytes());
        b.extend_from_slice(&data);
        std::fs::write(path, b).unwrap();
    }

    /// `write_wav_ext` の WAV の、サンプル `from` から `n` サンプルのバイト列（ヘッダーは 68 バイト）
    fn wav_ext_slice(path: &Path, bits: usize, ch: usize, from: usize, n: usize) -> Vec<u8> {
        let b = std::fs::read(path).unwrap();
        let fb = bits / 8 * ch;
        b[68 + from * fb..68 + (from + n) * fb].to_vec()
    }

    /// 1〜8ch: モノラル・5.1(side)・7.1 を並べて書き出すと、サンプルもチャンネル数も素材と同じ。
    /// チャンネルの並びも素材と同じ（MKV の FLAC・MOV の PCM。MKV の PCM は入れ物が並びを持たない）
    #[test]
    fn multichannel_export_matches_source() {
        if !lemonteavideo_media::builder::find_ffmpeg().exists() {
            eprintln!("ffmpeg がないので飛ばす");
            return;
        }
        const R: u32 = 48000;
        let d = dir("mc");
        // (チャンネル数, 深度, 話者の位置, 並びの表記)
        let cases: [(u16, u16, u32, &str); 3] = [(1, 16, 0x4, "mono"), (6, 24, 0x60F, "5.1(side)"), (8, 16, 0x63F, "7.1")];
        for (ch, bits, mask, layout) in cases {
            let (wa, wb) = (d.join(format!("a{ch}.wav")), d.join(format!("b{ch}.wav")));
            write_wav_ext(&wa, bits, R, ch, mask, R as usize * 2, 31 + ch as u64);
            write_wav_ext(&wb, bits, R, ch, mask, R as usize * 2, 41 + ch as u64);
            let f = pcm_format(&wa, None).unwrap();
            assert_eq!((f.channels, f.layout.as_deref()), (ch as u32, Some(layout)), "{f:?}");
            let mut tl = timeline(R);
            let mut st = tl.ed.project.sequence(&tl.seq).unwrap().settings.clone();
            (st.width, st.height, st.frame_rate) = (64, 36, Rational::integer(30));
            tl.ed.apply(Command::SetTimelineSettings { timeline_id: tl.seq.clone(), settings: st, adjust: None }).unwrap();
            let ma = add_media(&mut tl, &wa, bits as u32, R);
            let mb = add_media(&mut tl, &wb, bits as u32, R);
            add_clip(&mut tl, &ma, Rational::ZERO, Rational::integer(1), Rational::integer(1));
            add_clip(&mut tl, &mb, Rational::integer(1), Rational::ZERO, Rational::integer(1));
            let plan = check(&tl.ed.project, &tl.seq).unwrap();
            assert_eq!((plan.channels, plan.layout.as_deref()), (ch as u32, Some(layout)));
            let r = R as usize;
            let mut want = wav_ext_slice(&wa, bits as usize, ch as usize, r, r);
            want.extend(wav_ext_slice(&wb, bits as usize, ch as usize, 0, r));
            let sample = if bits == 24 { PcmSample::S24 } else { PcmSample::S16 };
            for (codec, name, keeps_layout) in [("flac", format!("flac{ch}.mkv"), true), ("pcm_s16le", format!("pcm{ch}.mov"), true), ("pcm_s16le", format!("pcm{ch}.mkv"), false)] {
                let out = d.join(&name);
                export_with(&tl.ed.project, &tl.seq, &out, codec).unwrap();
                let of = pcm_format(&out, None).unwrap();
                assert_eq!(of.channels, ch as u32, "{name}");
                if keeps_layout {
                    assert_eq!(of.layout.as_deref(), Some(layout), "{name}");
                }
                let got = read_out(&out, sample, r * 2);
                assert!(got == want, "{name}: 書き出した音声が素材と違う");
            }
            // MOV に FLAC は入れられない（はっきり止める）
            let e = export_with(&tl.ed.project, &tl.seq, &d.join(format!("x{ch}.mov")), "flac").unwrap_err();
            assert!(format!("{e}").contains("MOV"), "{e}");
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    /// WAV の形式を 32 ビット浮動小数点に書き換える（`write_wav` / `write_wav_ext` の 32 ビットの値をそのまま float の
    /// ビット列として使う。NaN・無限大・非正規化数も混ざる）
    fn make_float_wav(path: &Path, ext: bool) {
        let mut b = std::fs::read(path).unwrap();
        if ext {
            // WAVE_FORMAT_EXTENSIBLE の副形式 (GUID の先頭) を KSDATAFORMAT_SUBTYPE_IEEE_FLOAT に
            b[44] = 3;
        } else {
            b[20] = 3;
        }
        std::fs::write(path, b).unwrap();
    }

    /// WavPack: 24 ビット・32-bit float（NaN などのビット列も）・6ch / 8ch を並べて MKV に書き出すと、
    /// デコードした音声が素材とビット単位で同じ。チャンネルの並びも同じ
    #[test]
    fn export_wavpack_matches_source() {
        if !lemonteavideo_media::builder::find_ffmpeg().exists() {
            eprintln!("ffmpeg がないので飛ばす");
            return;
        }
        const R: u32 = 48000;
        let d = dir("wv");
        // (チャンネル数, 深度, float か, 話者の位置 (0 は並びの情報なし), 並びの表記)
        let cases: [(u16, u16, bool, u32, Option<&str>); 4] =
            [(2, 24, false, 0, None), (2, 32, true, 0, None), (6, 24, false, 0x60F, Some("5.1(side)")), (8, 32, true, 0x63F, Some("7.1"))];
        for (ch, bits, float, mask, layout) in cases {
            let tag = format!("{ch}_{bits}{}", if float { "f" } else { "" });
            let (wa, wb) = (d.join(format!("a{tag}.wav")), d.join(format!("b{tag}.wav")));
            let head = if mask != 0 {
                write_wav_ext(&wa, bits, R, ch, mask, R as usize * 2, 61 + ch as u64);
                write_wav_ext(&wb, bits, R, ch, mask, R as usize * 2, 71 + ch as u64);
                68
            } else {
                write_wav(&wa, bits, R, ch, R as usize * 2, 61 + ch as u64);
                write_wav(&wb, bits, R, ch, R as usize * 2, 71 + ch as u64);
                44
            };
            if float {
                make_float_wav(&wa, mask != 0);
                make_float_wav(&wb, mask != 0);
            }
            let sample = match (bits, float) {
                (24, _) => PcmSample::S24,
                (32, true) => PcmSample::F32,
                _ => unreachable!(),
            };
            assert_eq!(pcm_format(&wa, None).unwrap().sample, Ok(sample), "{tag}");
            let mut tl = timeline(R);
            let mut st = tl.ed.project.sequence(&tl.seq).unwrap().settings.clone();
            (st.width, st.height, st.frame_rate) = (64, 36, Rational::integer(30));
            tl.ed.apply(Command::SetTimelineSettings { timeline_id: tl.seq.clone(), settings: st, adjust: None }).unwrap();
            let ma = add_media(&mut tl, &wa, bits as u32, R);
            let mb = add_media(&mut tl, &wb, bits as u32, R);
            add_clip(&mut tl, &ma, Rational::ZERO, Rational::integer(1), Rational::integer(1));
            add_clip(&mut tl, &mb, Rational::integer(1), Rational::ZERO, Rational::integer(1));
            let plan = check(&tl.ed.project, &tl.seq).unwrap();
            assert_eq!(plan.sample, sample);
            let r = R as usize;
            let fb = bits as usize / 8 * ch as usize;
            let (ba, bb) = (std::fs::read(&wa).unwrap(), std::fs::read(&wb).unwrap());
            let mut want = ba[head + r * fb..head + 2 * r * fb].to_vec();
            want.extend_from_slice(&bb[head..head + r * fb]);
            let out = d.join(format!("wv{tag}.mkv"));
            export_with(&tl.ed.project, &tl.seq, &out, "wavpack").unwrap();
            let of = pcm_format(&out, None).unwrap();
            assert_eq!((of.codec.as_str(), of.channels), ("wavpack", ch as u32), "{tag}");
            if let Some(l) = layout {
                assert_eq!(of.layout.as_deref(), Some(l), "{tag}");
            }
            let got = read_out(&out, sample, r * 2);
            assert!(got == want, "{tag}: WavPack で書き出した音声が素材と違う");
            // MOV には WavPack を入れられない（はっきり止める）
            let e = export_with(&tl.ed.project, &tl.seq, &d.join(format!("x{tag}.mov")), "wavpack").unwrap_err();
            assert!(format!("{e}").contains("WavPack"), "{e}");
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    /// WavPack を頼んでも、入れられない深度（8 ビット・64-bit float）は素材と同じ深度の PCM に。24 ビットは 24 ビットとして入れる
    #[test]
    fn wavpack_args_follow_sample_and_container() {
        let args = |c: &str| ["-c:v", "ffv1", "-c:a", c, "-b:a", "320k"].map(String::from).to_vec();
        let mkv = Path::new("o.mkv");
        let mut a = args("wavpack");
        assert_eq!(fix_encoder_args(&mut a, PcmSample::F32, mkv).unwrap(), "wavpack");
        assert!(!a.iter().any(|x| x == "-b:a"), "{a:?}");
        let mut a = args("wavpack");
        assert_eq!(fix_encoder_args(&mut a, PcmSample::S24, Path::new("o.wv")).unwrap(), "wavpack");
        assert!(a.windows(2).any(|w| w[0] == "-bits_per_raw_sample" && w[1] == "24"), "{a:?}");
        assert_eq!(fix_encoder_args(&mut args("wavpack"), PcmSample::F64, mkv).unwrap(), "pcm_f64le");
        assert_eq!(fix_encoder_args(&mut args("wavpack"), PcmSample::U8, mkv).unwrap(), "pcm_u8");
        for out in ["o.mov", "o.mp4"] {
            let e = fix_encoder_args(&mut args("wavpack"), PcmSample::S16, Path::new(out)).unwrap_err();
            assert!(format!("{e}").contains("WavPack"), "{out}: {e}");
        }
        assert!(wavpack_ext_ok("MKA") && !wavpack_ext_ok("webm"));
    }

    /// 9ch 以上と、チャンネルの並びの違う素材は使えない
    #[test]
    fn rejects_too_many_channels_and_other_layout() {
        const R: u32 = 48000;
        let d = dir("ch");
        let w9 = d.join("n9.wav");
        write_wav(&w9, 16, R, 9, R as usize, 51);
        let mut tl = timeline(R);
        let m = add_media(&mut tl, &w9, 16, R);
        add_clip(&mut tl, &m, Rational::ZERO, Rational::ZERO, Rational::integer(1));
        let ps = check(&tl.ed.project, &tl.seq).unwrap_err();
        assert!(ps.iter().any(|p| p.message.contains("9ch は扱えません")), "{ps:?}");
        // 5.1 (後ろ) と 5.1(side) は同じ 6ch でも並びが違う
        let (wa, wb) = (d.join("back.wav"), d.join("side.wav"));
        write_wav_ext(&wa, 16, R, 6, 0x3F, R as usize, 52);
        write_wav_ext(&wb, 16, R, 6, 0x60F, R as usize, 53);
        let mut tl = timeline(R);
        let a = add_media(&mut tl, &wa, 16, R);
        let b = add_media(&mut tl, &wb, 16, R);
        add_clip(&mut tl, &a, Rational::ZERO, Rational::ZERO, Rational::new(1, 2));
        add_clip(&mut tl, &b, Rational::new(1, 2), Rational::ZERO, Rational::new(1, 2));
        let ps = check(&tl.ed.project, &tl.seq).unwrap_err();
        assert!(ps.iter().any(|p| p.message.contains("チャンネルの並び")), "{ps:?}");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// 32-bit float から 16 ビットの PCM へはディザを掛ける: 0.3 LSB の一定の音は、丸めるだけなら全部 0 になるが、
    /// ディザで 0 と ±1 などが混ざり、平均が 0.3 LSB 近くに残る。24 ビットの PCM には掛けない（値がそのまま）
    #[test]
    fn float_to_16bit_is_dithered() {
        if !lemonteavideo_media::builder::find_ffmpeg().exists() {
            eprintln!("ffmpeg がないので飛ばす");
            return;
        }
        const R: u32 = 48000;
        let d = dir("dither");
        // 24 ビットで 77 (= 16 ビットの 0.3 LSB) が続く WAV
        let w = d.join("quiet24.wav");
        write_wav(&w, 24, R, 2, R as usize * 2, 1);
        let mut b = std::fs::read(&w).unwrap();
        for c in b[44..].chunks_exact_mut(3) {
            c.copy_from_slice(&77i32.to_le_bytes()[..3]);
        }
        std::fs::write(&w, &b).unwrap();
        let mut tl = timeline(R);
        let mut st = tl.ed.project.sequence(&tl.seq).unwrap().settings.clone();
        (st.width, st.height, st.frame_rate, st.audio_processing) = (64, 36, Rational::integer(30), AudioProcessing::Float32);
        tl.ed.apply(Command::SetTimelineSettings { timeline_id: tl.seq.clone(), settings: st, adjust: None }).unwrap();
        let m = add_media(&mut tl, &w, 24, R);
        add_clip(&mut tl, &m, Rational::ZERO, Rational::ZERO, Rational::integer(1));
        let out = d.join("s16.mkv");
        export_with(&tl.ed.project, &tl.seq, &out, "pcm_s16le").unwrap();
        let got = read_out(&out, PcmSample::S16, R as usize);
        let v: Vec<f64> = got.chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]]) as f64).collect();
        let nonzero = v.iter().filter(|x| **x != 0.0).count();
        let mean = v.iter().sum::<f64>() / v.len() as f64;
        assert!(nonzero > v.len() / 4, "ディザが掛かっていない: 0 でない値 {nonzero} / {}", v.len());
        // ARM の ffmpeg は、16-bit にするときに切り捨てるので、平均が半分 (0.5 LSB) 低くなる（-96 dB より小さい、いつも同じ値のずれ。docs/PORTING.md）
        let low = if cfg!(target_arch = "aarch64") { 0.5 } else { 0.0 };
        assert!((mean + low - 77.0 / 256.0).abs() < 0.05, "平均 {mean}");
        assert!(v.iter().all(|x| x.abs() <= 2.0), "ノイズが大きすぎる");
        // 24 ビットには掛けない
        let out24 = d.join("s24.mkv");
        export_with(&tl.ed.project, &tl.seq, &out24, "pcm_s24le").unwrap();
        let got = read_out(&out24, PcmSample::S24, R as usize);
        assert!(got.chunks_exact(3).all(|c| i32::from_le_bytes([0, c[0], c[1], c[2]]) >> 8 == 77));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn dither_args() {
        let mut a: Vec<String> = ["-c:v", "ffv1", "-c:a", "pcm_s16le"].map(String::from).to_vec();
        crate::add_dither(&mut a);
        assert_eq!(a[4..], ["-af".to_string(), crate::DITHER_FILTER.to_string()]);
        crate::add_dither(&mut a);
        assert_eq!(a.len(), 6, "2 回足さない");
        let mut a: Vec<String> = ["-c:a", "pcm_s16le", "-af", "volume=1"].map(String::from).to_vec();
        crate::add_dither(&mut a);
        assert_eq!(a[3], format!("volume=1,{}", crate::DITHER_FILTER));
        for c in ["pcm_s24le", "pcm_f32le", "aac", "flac"] {
            let mut a: Vec<String> = ["-c:a", c].map(String::from).to_vec();
            crate::add_dither(&mut a);
            assert_eq!(a.len(), 2, "{c}");
        }
    }

    /// ディザの指定: 掛ける (24 ビットでも)・掛けない (16 ビットでも自動で足さない)・自動 (何もしない)・整数の PCM でなければ何もしない
    #[test]
    fn dither_choice() {
        let args = |c: &str| -> Vec<String> { ["-c:v", "ffv1", "-c:a", c].map(String::from).to_vec() };
        let mut a = args("pcm_s24le");
        crate::set_dither(&mut a, Some(true));
        assert!(a.contains(&crate::DITHER_FILTER.to_string()));
        let mut a = args("pcm_s16le");
        crate::set_dither(&mut a, Some(false));
        crate::add_dither(&mut a);
        assert_eq!(a[4..], ["-af".to_string(), "aresample=dither_method=none".to_string()]);
        let mut a = args("pcm_s16le");
        crate::set_dither(&mut a, None);
        assert_eq!(a.len(), 4);
        for c in ["pcm_f32le", "aac", "flac"] {
            let mut a = args(c);
            crate::set_dither(&mut a, Some(true));
            assert_eq!(a.len(), 4, "{c}");
        }
        assert!(crate::integer_pcm(&args("pcm_s32le")) && !crate::integer_pcm(&args("pcm_f64le")));
    }

    /// 非可逆の素材は使えない
    #[test]
    fn lossy_source_is_rejected() {
        let m4a = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../testmedia/cam1.mov");
        if !m4a.exists() {
            eprintln!("testmedia がないので飛ばす");
            return;
        }
        let f = pcm_format(&m4a, None).unwrap();
        if lemonteavideo_media::pcm_reader::is_lossless(&f.codec) {
            return;
        }
        let mut tl = timeline(f.rate);
        let m = tl.ed.apply(Command::AddMedia { path: m4a.to_string_lossy().into(), info: None, proxy: None, fingerprint: None }).unwrap().created[0].clone();
        add_clip(&mut tl, &m, Rational::ZERO, Rational::ZERO, Rational::integer(1));
        let ps = check(&tl.ed.project, &tl.seq).unwrap_err();
        assert!(ps.iter().any(|p| p.message.contains("非可逆")), "{ps:?}");
    }

    /// WAV のチャンクを読む: (先頭の 4 文字 RIFF / RF64, data の大きさ (ファイルの残りから), fmt の深さのビット数)
    fn wav_chunks(path: &Path) -> (String, u64, u16) {
        let b = std::fs::read(path).unwrap();
        let magic = String::from_utf8_lossy(&b[..4]).into_owned();
        assert_eq!(&b[8..12], b"WAVE");
        let (mut pos, mut bits) = (12usize, 0u16);
        while pos + 8 <= b.len() {
            let id = &b[pos..pos + 4];
            let size = u32::from_le_bytes(b[pos + 4..pos + 8].try_into().unwrap()) as usize;
            if id == b"fmt " {
                bits = u16::from_le_bytes([b[pos + 22], b[pos + 23]]);
            }
            if id == b"data" {
                return (magic, (b.len() - pos - 8) as u64, bits);
            }
            pos += 8 + size + (size & 1);
        }
        panic!("data がない");
    }

    /// WAV (音声のみ): ビットパーフェクトなら素材のサンプルのまま、32-bit float のミックスなら選んだ深度で、長さ (サンプル数) がタイムラインと同じ。
    /// 境目を超える見込みなら RF64 で書き、FFmpeg でも同じサンプルが読める
    #[test]
    fn export_wav_audio_only() {
        if !lemonteavideo_media::builder::find_ffmpeg().exists() {
            eprintln!("ffmpeg がないので飛ばす");
            return;
        }
        const R: u32 = 48000;
        let d = dir("wav");
        let wa = d.join("a24.wav");
        write_wav(&wa, 24, R, 2, R as usize * 3, 31);
        let mut tl = timeline(R);
        let mut st = tl.ed.project.sequence(&tl.seq).unwrap().settings.clone();
        (st.width, st.height, st.frame_rate) = (64, 36, Rational::integer(30));
        tl.ed.apply(Command::SetTimelineSettings { timeline_id: tl.seq.clone(), settings: st, adjust: None }).unwrap();
        let m = add_media(&mut tl, &wa, 24, R);
        // 0 – 2 秒に A の 0.5 秒から
        add_clip(&mut tl, &m, Rational::ZERO, Rational::new(1, 2), Rational::integer(2));
        let r = R as usize;
        let want = wav_slice(&wa, 24, 2, r / 2, r * 2);
        let wav_args = |codec: &str| crate::presets::build(crate::presets::find("wav").unwrap(), None, Some(codec));
        let export_wav = |project: &Project, out: &Path, codec: &str| {
            let spec = crate::ExportSpec {
                timeline_id: tl.seq.clone(),
                output: out.to_path_buf(),
                ffmpeg: lemonteavideo_media::builder::find_ffmpeg(),
                encoder_args: wav_args(codec),
                range: None,
                size: None,
                use_proxy: false,
                decode: lemonteavideo_media::vram::DecodeMode::Cpu,
                cancel: None,
                chroma: None,
                bit_depth: None,
                chapters: true,
                gpu: None,
                frame_rate: None,
                sdr: false,
                alpha: Default::default(),
            };
            crate::export(project, &spec, |_| {}).unwrap()
        };
        // ビットパーフェクト: 画面の選択 (pcm_s16le) によらず素材と同じ 24 ビット
        let out = d.join("bp.wav");
        let rep = export_wav(&tl.ed.project, &out, "pcm_s16le");
        assert!(rep.audio_only && !rep.rf64 && rep.composed_frames == 0, "{rep:?}");
        assert_eq!(wav_chunks(&out), ("RIFF".to_string(), (r * 2 * 6) as u64, 24));
        assert!(read_out(&out, PcmSample::S24, r * 2) == want, "ビットパーフェクトの WAV が素材と違う");
        let info = lemonteavideo_media::probe::probe(&out).unwrap();
        assert!(info.video.is_none(), "映像がある");
        // 境目を小さくすると RF64 (中身は同じ)
        crate::RF64_LIMIT_TEST.with(|c| c.set(Some(1000)));
        let out_rf = d.join("bp_rf64.wav");
        let rep = export_wav(&tl.ed.project, &out_rf, "pcm_s16le");
        crate::RF64_LIMIT_TEST.with(|c| c.set(None));
        assert!(rep.rf64);
        assert_eq!(wav_chunks(&out_rf), ("RF64".to_string(), (r * 2 * 6) as u64, 24));
        assert!(read_out(&out_rf, PcmSample::S24, r * 2) == want, "RF64 の WAV が素材と違う");
        // 32-bit float のミックス: 16 / 24 / 32-bit float のどれでも、サンプル数はタイムラインの長さ。64-bit float は断る
        // (64-bit float は 64-bit float のタイムラインで)
        let mut st = tl.ed.project.sequence(&tl.seq).unwrap().settings.clone();
        st.audio_processing = AudioProcessing::Float32;
        tl.ed.apply(Command::SetTimelineSettings { timeline_id: tl.seq.clone(), settings: st.clone(), adjust: None }).unwrap();
        let spec = crate::ExportSpec {
            timeline_id: tl.seq.clone(),
            output: d.join("f64-refused.wav"),
            ffmpeg: lemonteavideo_media::builder::find_ffmpeg(),
            encoder_args: ["-c:a", "pcm_f64le"].map(String::from).to_vec(),
            range: None,
            size: None,
            use_proxy: false,
            decode: lemonteavideo_media::vram::DecodeMode::Cpu,
            cancel: None,
            chroma: None,
            bit_depth: None,
            chapters: false,
            gpu: None,
            frame_rate: None,
            sdr: false,
            alpha: Default::default(),
        };
        assert!(crate::export(&tl.ed.project, &spec, |_| {}).is_err());
        for (codec, bytes) in [("pcm_s16le", 2usize), ("pcm_s24le", 3), ("pcm_f32le", 4), ("pcm_f64le", 8)] {
            if codec == "pcm_f64le" {
                st.audio_processing = AudioProcessing::Float64;
                tl.ed.apply(Command::SetTimelineSettings { timeline_id: tl.seq.clone(), settings: st.clone(), adjust: None }).unwrap();
            }
            let out = d.join(format!("{codec}.wav"));
            let rep = export_wav(&tl.ed.project, &out, codec);
            assert!(rep.audio_only && !rep.rf64);
            let (magic, data, bits) = wav_chunks(&out);
            assert_eq!((magic.as_str(), data, bits as usize), ("RIFF", (r * 2 * 2 * bytes) as u64, bytes * 8), "{codec}");
            assert_eq!(pcm_format(&out, None).unwrap().rate, R);
        }
        let _ = std::fs::remove_dir_all(&d);
    }
}
