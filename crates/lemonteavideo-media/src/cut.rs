//! 高速編集（無劣化カット）。
//!
//! `-c copy` はキーフレーム単位でしか切れないため、開始位置は「指定位置以前の最も近いキーフレーム」に
//! 丸められる。UI ではこの実際の開始位置をユーザーに見せる。
//! キーフレーム位置はコンテナのインデックス（MOV の stss / MKV の Cues など）から読むので、
//! 100GB の素材でもファイル全体を読む必要はない。

use crate::{MediaError, Result, init};
use ffmpeg_next as ff;
use std::path::{Path, PathBuf};

/// 映像ストリームのキーフレーム時刻（秒、昇順）。インデックスがない形式では空。
pub fn keyframes(path: &Path) -> Result<Vec<f64>> {
    init();
    let mut ictx = ff::format::input(path)?;
    // MKV・WebM の索引 (Cues) はファイルの後ろにあり、最初にシークするまで読まれない (読むまでは先頭のキーフレームしか分からない)
    let _ = ictx.seek(0, ..);
    let whole = ictx.duration();
    // MOV・MP4 は開いたときに全部のフレームの索引を読むので、いつも最後まである
    let complete = ictx.format().name().split(',').any(|n| n == "mov");
    let st = ictx.streams().best(ff::media::Type::Video).ok_or_else(|| MediaError::Other(tr!("映像ストリームがありません").into()))?;
    let tb = st.time_base();
    let tbf = tb.numerator() as f64 / tb.denominator() as f64;
    let origin = crate::container_origin(&ictx);
    let mut out = Vec::new();
    let mut first_ts: Option<i64> = None;
    unsafe {
        let s = st.as_ptr() as *mut ff::ffi::AVStream;
        let n = ff::ffi::avformat_index_get_entries_count(s);
        for i in 0..n {
            let e = ff::ffi::avformat_index_get_entry(s, i);
            if e.is_null() {
                continue;
            }
            first_ts.get_or_insert((*e).timestamp);
            // AVINDEX_KEYFRAME = 0x0001
            if (*e).flags() & 1 != 0 {
                out.push((*e).timestamp as f64 * tbf - origin);
            }
        }
    }
    // MOV などのインデックスはデコード時刻（DTS）。B フレームがあると表示時刻（PTS）より
    // 数フレーム早いので、ストリーム開始（PTS）との差で補正する。
    if let Some(ft) = first_ts {
        let st_start = st.start_time();
        if st_start != ff::ffi::AV_NOPTS_VALUE && ft < st_start {
            let shift = (st_start - ft) as f64 * tbf;
            out.iter_mut().for_each(|k| *k += shift);
        }
    }
    out.sort_by(|a, b| a.total_cmp(b));
    out.dedup();
    if !complete && whole > 0 && !covers(&out, whole as f64 / ff::ffi::AV_TIME_BASE as f64) {
        out.clear();
    }
    Ok(out)
}

/// キーフレームの一覧が動画の終わりまであるか。索引のない形式 (TS・途中で切れた録画など) では、開くときに読んだ頭の分しかない。
/// 頭の分だけの一覧を使うと、どこを開始点にしても頭のほうのキーフレームから切り出してしまうので、「分からない」とする
fn covers(kfs: &[f64], whole: f64) -> bool {
    let Some(last) = kfs.last() else { return false };
    let widest = kfs.windows(2).map(|w| w[1] - w[0]).fold(0.0, f64::max);
    whole - last <= (widest * 3.0).max(15.0)
}

/// `t` 以前で最も近いキーフレーム（なければ 0）
pub fn keyframe_at_or_before(kfs: &[f64], t: f64) -> f64 {
    let i = kfs.partition_point(|&k| k <= t + 1e-6);
    if i == 0 { 0.0 } else { kfs[i - 1] }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Segment {
    pub start: f64,
    pub end: f64,
}

/// ffmpeg の `-ss` に足す秒数。B フレームのある動画では、ffmpeg は表示時刻で探せない形式のときに 3/23 秒手前を探す。
/// MKV・WebM の索引は表示時刻なので、キーフレームちょうどを指定しても 1 つ前のキーフレームから切り出される。その分を先に足しておく
/// （MOV・MP4 は手前を探さない。TS は手前を探すことで正しいキーフレームに着く）
pub(crate) const MKV_SEEK_LEAD: f64 = 0.130435;

fn seek_lead(path: &Path) -> f64 {
    init();
    let Ok(ictx) = ff::format::input(path) else { return 0.0 };
    if !ictx.format().name().split(',').any(|n| n == "matroska" || n == "webm") {
        return 0.0;
    }
    let delayed = ictx.streams().any(|s| unsafe { (*s.parameters().as_ptr()).video_delay } > 0);
    if delayed { MKV_SEEK_LEAD } else { 0.0 }
}

/// 入力の範囲と場所の引数（`start` はキーフレームの時刻）。`-ss` をずらした分は `-itsoffset` で戻し、ほかの入力との時刻の関係を保つ
fn input_args(path: &Path, start: f64, end: f64) -> Vec<String> {
    let start = start.max(0.0);
    let lead = if start > 0.0 { seek_lead(path) } else { 0.0 };
    let mut a = Vec::new();
    if lead > 0.0 {
        a.extend(["-itsoffset".into(), format!("{lead:.6}")]);
    }
    a.extend(["-ss".into(), format!("{:.6}", start + lead), "-to".into(), format!("{:.6}", end + lead), "-i".into(), path.to_string_lossy().into_owned()]);
    a
}

/// ストリームの種類
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum StreamKind {
    Video,
    Audio,
    Subtitle,
    Data,
    /// カバー画像など
    #[default]
    Other,
}

impl StreamKind {
    pub fn label(self) -> &'static str {
        match self {
            StreamKind::Video => tr!("映像"),
            StreamKind::Audio => tr!("音声"),
            StreamKind::Subtitle => tr!("字幕"),
            StreamKind::Data => tr!("データ"),
            StreamKind::Other => tr!("その他"),
        }
    }
}

/// ファイルの中のストリーム（トラック）1 つ
#[derive(Debug, Clone, PartialEq, Default)]
pub struct StreamInfo {
    /// ファイルの中の番号（`-map 入力:番号` に使う）
    pub index: usize,
    pub kind: StreamKind,
    pub codec: String,
    /// 解像度・チャンネル数・言語・名前など
    pub detail: String,
    /// 音声のチャンネル数とサンプリング周波数（音声以外は 0）
    pub channels: u32,
    pub sample_rate: u32,
    /// 音声の 1 サンプルのビット数（FLAC・PCM など。分からない・非可逆なら 0）
    pub bits: u32,
    /// 映像の解像度（映像以外は 0）
    pub width: u32,
    pub height: u32,
    /// 映像の色形式（yuv420p・yuv422p10le など。映像以外・分からなければ空）
    pub pix_fmt: String,
    /// 映像のフレームレート（1 秒あたり。分からなければ 0）
    pub fps: f64,
    /// コーデックのプロファイル（Main・High など。分からなければ空）
    pub profile: String,
}

/// ファイルの中のストリームの一覧。タイムコードと章のトラックは除く (切り出し・変換では写さずに、入れ物の書き手が作り直す。`remux::remade`)
pub fn streams(path: &Path) -> Result<Vec<StreamInfo>> {
    init();
    let ictx = ff::format::input(path)?;
    let big = crate::remux::big_of(&ictx);
    let mut out = Vec::new();
    for st in ictx.streams().filter(|s| !crate::remux::remade(s)) {
        let par = st.parameters();
        let attached = st.disposition().contains(ff::format::stream::Disposition::ATTACHED_PIC);
        let kind = match par.medium() {
            ff::media::Type::Video if attached => StreamKind::Other,
            ff::media::Type::Video => StreamKind::Video,
            ff::media::Type::Audio => StreamKind::Audio,
            ff::media::Type::Subtitle => StreamKind::Subtitle,
            ff::media::Type::Data => StreamKind::Data,
            _ => StreamKind::Other,
        };
        let mut detail = Vec::new();
        let (mut channels, mut sample_rate, mut bits) = (0u32, 0u32, 0u32);
        let (mut width, mut height, mut pix_fmt, mut fps, mut profile) = (0u32, 0u32, String::new(), 0.0f64, String::new());
        unsafe {
            let p = par.as_ptr();
            let pr = ff::ffi::avcodec_profile_name((*p).codec_id, (*p).profile);
            if !pr.is_null() {
                profile = std::ffi::CStr::from_ptr(pr).to_string_lossy().into_owned();
            }
            match kind {
                StreamKind::Video => {
                    width = (*p).width.max(0) as u32;
                    height = (*p).height.max(0) as u32;
                    if (*p).format >= 0 {
                        let name = ff::ffi::av_get_pix_fmt_name(std::mem::transmute::<i32, ff::ffi::AVPixelFormat>((*p).format));
                        if !name.is_null() {
                            pix_fmt = std::ffi::CStr::from_ptr(name).to_string_lossy().into_owned();
                        }
                    }
                    let r = st.avg_frame_rate();
                    let r = if r.numerator() > 0 && r.denominator() > 0 { r } else { st.rate() };
                    if r.numerator() > 0 && r.denominator() > 0 {
                        fps = r.numerator() as f64 / r.denominator() as f64;
                    }
                    // FFmpeg が読めない大きさ (32K) は 0x0 になるので、SPS から
                    if let Some(b) = big.filter(|b| b.stream == st.index()) {
                        (width, height) = (b.width, b.height);
                    }
                    detail.push(format!("{width}x{height}"));
                }
                StreamKind::Audio => {
                    let ch = (*p).ch_layout.nb_channels;
                    channels = ch.max(0) as u32;
                    sample_rate = (*p).sample_rate.max(0) as u32;
                    bits = if (*p).bits_per_raw_sample > 0 { (*p).bits_per_raw_sample } else { (*p).bits_per_coded_sample }.max(0) as u32;
                    detail.push(match ch {
                        1 => tr!("モノラル").to_string(),
                        2 => tr!("ステレオ").to_string(),
                        n => format!("{n} ch"),
                    });
                    detail.push(format!("{} Hz", (*p).sample_rate));
                }
                _ => {}
            }
        }
        if attached {
            detail.push(tr!("カバー画像").into());
        }
        let md = st.metadata();
        if let Some(l) = md.get("language").filter(|l| *l != "und") {
            detail.push(l.to_string());
        }
        if let Some(t) = md.get("title").or_else(|| md.get("handler_name")).filter(|t| !t.trim().is_empty()) {
            detail.push(t.trim().to_string());
        }
        out.push(StreamInfo { index: st.index(), kind, codec: par.id().name().to_string(), detail: detail.join(tr!(" ・ ")), channels, sample_rate, bits, width, height, pix_fmt, fps, profile });
    }
    Ok(out)
}

/// 複数の入力から同じ時間を切り出して 1 つのファイルにするときの、入力 1 つ分
#[derive(Debug, Clone, PartialEq)]
pub struct CutInput {
    pub path: PathBuf,
    pub start: f64,
    pub end: f64,
    /// 残すストリームの番号
    pub maps: Vec<usize>,
}

/// 前後に無劣化で結合するときの、基準のファイルとの違い
#[derive(Debug, Clone, Default, PartialEq)]
pub struct JoinCheck {
    /// 結合すると壊れる違い（コーデック・解像度・色形式・プロファイル・音声の形式・トラックの並び）
    pub errors: Vec<String>,
    /// 結合はできるが、再生で不具合が出ることがある違い（フレームレート）
    pub warnings: Vec<String>,
}

/// 前後に無劣化で結合するとき、`other` のストリームを基準のファイル `base` と比べる。
/// 無劣化の結合はつないだ中身をそのまま並べるので、形式が違うと再生できない動画になる
pub fn join_check(base: &[StreamInfo], other: &[StreamInfo]) -> JoinCheck {
    let mut c = JoinCheck::default();
    fn summary(v: &[StreamInfo]) -> String {
        let mut parts: Vec<String> = Vec::new();
        for k in [StreamKind::Video, StreamKind::Audio, StreamKind::Subtitle, StreamKind::Data, StreamKind::Other] {
            let n = v.iter().filter(|s| s.kind == k).count();
            if n > 0 {
                parts.push(format!("{} {n}", k.label()));
            }
        }
        if parts.is_empty() { tr!("なし").into() } else { parts.join(tr!("・")) }
    }
    let kinds = |v: &[StreamInfo]| v.iter().map(|s| s.kind).collect::<Vec<_>>();
    if kinds(base) != kinds(other) {
        c.errors.push(tf!("トラックの数や並びが違います ({} と {})", summary(base), summary(other)));
        return c;
    }
    let mut count = std::collections::HashMap::new();
    for (a, b) in base.iter().zip(other) {
        let n = {
            let e = count.entry(a.kind).or_insert(0);
            *e += 1;
            *e
        };
        let name = format!("{} {n}", a.kind.label());
        if !matches!(a.kind, StreamKind::Video | StreamKind::Audio | StreamKind::Subtitle) {
            continue;
        }
        if a.codec != b.codec {
            c.errors.push(tf!("{name} のコーデックが違います ({} と {})", a.codec, b.codec));
            continue;
        }
        if !a.profile.is_empty() && !b.profile.is_empty() && a.profile != b.profile {
            c.errors.push(tf!("{name} のプロファイルが違います ({} と {})", a.profile, b.profile));
        }
        match a.kind {
            StreamKind::Video => {
                if (a.width, a.height) != (b.width, b.height) {
                    c.errors.push(tf!("{name} の解像度が違います ({}x{} と {}x{})", a.width, a.height, b.width, b.height));
                }
                if !a.pix_fmt.is_empty() && !b.pix_fmt.is_empty() && a.pix_fmt != b.pix_fmt {
                    c.errors.push(tf!("{name} の色形式が違います ({} と {})", a.pix_fmt, b.pix_fmt));
                }
                if a.fps > 0.0 && b.fps > 0.0 && (a.fps - b.fps).abs() > 0.01 {
                    c.warnings.push(tf!("{name} のフレームレートが違います ({} と {})", fmt_fps(a.fps), fmt_fps(b.fps)));
                }
            }
            StreamKind::Audio => {
                if a.sample_rate != b.sample_rate {
                    c.errors.push(tf!("{name} のサンプリング周波数が違います ({} Hz と {} Hz)", a.sample_rate, b.sample_rate));
                }
                if a.channels != b.channels {
                    c.errors.push(tf!("{name} のチャンネル数が違います ({} と {})", a.channels, b.channels));
                }
                if a.bits > 0 && b.bits > 0 && a.bits != b.bits {
                    c.errors.push(tf!("{name} のビット数が違います ({} ビットと {} ビット)", a.bits, b.bits));
                }
            }
            _ => {}
        }
    }
    c
}

fn fmt_fps(f: f64) -> String {
    let s = format!("{f:.3}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    format!("{s} fps")
}

/// 複数の入力（それぞれの時間）から、選んだストリームだけを無劣化で 1 つのファイルに切り出す ffmpeg 引数
pub fn multi_segment_args(inputs: &[CutInput], output: &Path) -> Vec<String> {
    let mut a: Vec<String> = ["-hide_banner", "-y", "-loglevel", "error"].iter().map(|s| s.to_string()).collect();
    for i in inputs {
        a.extend(input_args(&i.path, i.start, i.end));
    }
    for (n, i) in inputs.iter().enumerate() {
        for m in &i.maps {
            a.extend(["-map".into(), format!("{n}:{m}")]);
        }
    }
    a.extend(["-c", "copy", "-avoid_negative_ts", "make_zero", "-map_metadata", "0"].iter().map(|s| s.to_string()));
    a.push(output.to_string_lossy().into_owned());
    a
}

/// `multi_segment_args` を ffmpeg.exe に渡せない入力か (残すストリームに、大きすぎて FFmpeg が読めない映像がある)。
/// そのときは `copy_segment`・`join_files` を使う
pub fn needs_in_app(inputs: &[CutInput]) -> bool {
    inputs.iter().any(|i| crate::remux::big_video(&i.path).is_some_and(|b| i.maps.contains(&b.stream)))
}

/// 元から 1 回で書けないとき (`joins_at_once`)、`multi_segment_args` の代わりに、このアプリの中で切り出すか: ffmpeg.exe には渡せないときと、HDD にあるファイルのとき (大きく読み、同じ HDD なら
/// 読むのと書くのを交互にするので速い。できるファイルは同じ)
pub fn in_app(inputs: &[CutInput], output: &Path) -> bool {
    use crate::remux::{proven_input, proven_output};
    needs_in_app(inputs) || (proven_output(output) && inputs.iter().any(|i| crate::drive_queue::on_hdd(&i.path)) && inputs.iter().all(|i| proven_input(&i.path)))
}

/// `concat_args` の代わりに、このアプリの中でつなぐか (`join_files`)。MOV・MP4 の PCM は、ffmpeg.exe ではつなぎ目のたびに音声が前へずれていくので、
/// できる形式ならいつも
pub fn join_in_app(parts: &[PathBuf], output: &Path) -> bool {
    use crate::remux::{proven_input, proven_output};
    needs_join_in_app(parts) || proven_output(output) && parts.first().is_some_and(|p| proven_input(p))
}

/// `concat_args` と同じ結合を、このアプリの中で行う (MOV・MP4 の PCM の隙間は、無音で埋める)
pub fn join_files(parts: &[PathBuf], output: &Path, cancel: &std::sync::atomic::AtomicBool, progress: &mut dyn FnMut(f64)) -> Result<()> {
    crate::remux::concat(parts, output, crate::remux::Options { fill: true, ..Default::default() }, cancel, progress)
}

/// ffmpeg.exe ではつなげないか (`needs_in_app` と同じ理由)
pub fn needs_join_in_app(parts: &[PathBuf]) -> bool {
    parts.first().is_some_and(|p| crate::remux::big_video(p).is_some())
}

/// `multi_segment_args` と同じ切り出しを、このアプリの中で行う
pub fn copy_segment(inputs: &[CutInput], output: &Path, cancel: &std::sync::atomic::AtomicBool, progress: &mut dyn FnMut(f64)) -> Result<()> {
    let list: Vec<crate::remux::Input> = inputs.iter().map(|i| crate::remux::Input { path: i.path.clone(), start: i.start, end: Some(i.end), zero: None }).collect();
    let order: Vec<(usize, usize)> = inputs.iter().enumerate().flat_map(|(n, i)| i.maps.iter().map(move |m| (n, *m))).collect();
    crate::remux::copy(&list, &order, output, crate::remux::Options { make_zero: true, ..Default::default() }, cancel, progress)
}

/// 区間ごとの入力 `pieces` (1 つだけでもよい) を、元から 1 回で `output` に書けるか (`remux::joinable`)
pub fn joins_at_once(pieces: &[&[CutInput]], output: &Path) -> bool {
    crate::remux::proven_output(output) && crate::remux::joinable(&parts_of(pieces))
}

/// 区間ごとの入力 `pieces` を、順につないで `output` に書く (`remux::join`)。範囲の端のコマが抜けず、つなぐときも、区間ごとのファイルを作ってから
/// つなぐ (`join_files`) より読み書きが半分で済む。できない形式だけ、`copy_segment`・ffmpeg.exe で切り出す
pub fn join_at_once(pieces: &[&[CutInput]], output: &Path, cancel: &std::sync::atomic::AtomicBool, progress: &mut dyn FnMut(f64)) -> Result<()> {
    crate::remux::join(&parts_of(pieces), output, Default::default(), cancel, progress)
}

fn parts_of(pieces: &[&[CutInput]]) -> Vec<crate::remux::Part> {
    let part = |inputs: &&[CutInput]| crate::remux::Part {
        inputs: inputs.iter().map(|i| crate::remux::Input { path: i.path.clone(), start: i.start, end: Some(i.end), zero: None }).collect(),
        order: inputs.iter().enumerate().flat_map(|(n, i)| i.maps.iter().map(move |m| (n, *m))).collect(),
    };
    pieces.iter().map(part).collect()
}

/// 区間ファイルを結合する concat リスト（ffconcat 形式）の内容
pub fn concat_list(parts: &[PathBuf]) -> String {
    let mut s = String::from("ffconcat version 1.0\n");
    for p in parts {
        // リスト内の相対パスはリストファイルの場所から解決されるため、絶対パスで書く
        let p = std::path::absolute(p).unwrap_or_else(|_| p.clone());
        // シングルクォートのエスケープ: ' → '\''
        let esc = p.to_string_lossy().replace('\'', "'\\''");
        s.push_str(&format!("file '{esc}'\n"));
    }
    s
}

pub fn concat_args(list_file: &Path, output: &Path) -> Vec<String> {
    [
        "-hide_banner", "-y", "-loglevel", "error", "-f", "concat", "-safe", "0", "-i",
    ]
    .iter()
    .map(|s| s.to_string())
    .chain([list_file.to_string_lossy().into_owned()])
    // タイムコードのトラック (切り出したファイルに自動で付くことがある) は、つなげないので除く
    .chain(["-map", "0", "-map", "-0:d", "-ignore_unknown", "-c", "copy"].iter().map(|s| s.to_string()))
    .chain([output.to_string_lossy().into_owned()])
    .collect()
}

/// 書き出しのコンテナ（拡張子）。無劣化 (`-c copy`) なので、入れられるストリームだけで選べる
pub const CONTAINERS: &[(&str, &str)] = &[
    ("mov", nt!("映像・音声 (多くの形式を入れられる)")),
    ("mp4", nt!("映像・音声 (再生できる環境が多い)")),
    ("mkv", nt!("映像・音声・字幕 (ほぼすべての形式を入れられる)")),
    ("wav", nt!("音声 1 つだけ (PCM)")),
    ("aiff", nt!("音声 1 つだけ (PCM ビッグエンディアン)")),
    ("flac", nt!("音声 1 つだけ (FLAC)")),
    ("m4a", nt!("音声だけ (AAC・ALAC)")),
    ("mp3", nt!("音声 1 つだけ (MP3)")),
    ("aac", nt!("音声 1 つだけ (AAC)")),
    ("opus", nt!("音声 1 つだけ (Opus)")),
    ("ogg", nt!("音声だけ (Vorbis・Opus・FLAC)")),
];

/// 残すストリーム（種類とコーデック名）を、コンテナ `ext` にそのまま入れられるか。入れられないときは理由
pub fn container_check(ext: &str, streams: &[(StreamKind, &str)]) -> std::result::Result<(), String> {
    use StreamKind::*;
    let ext = ext.to_ascii_lowercase();
    if streams.is_empty() {
        return Err(tr!("書き出すトラックがありません").into());
    }
    let pcm = |c: &str| c.starts_with("pcm_");
    let pcm_le = |c: &str| matches!(c, "pcm_u8" | "pcm_s16le" | "pcm_s24le" | "pcm_s32le" | "pcm_f32le" | "pcm_f64le" | "pcm_alaw" | "pcm_mulaw");
    let pcm_be = |c: &str| matches!(c, "pcm_s8" | "pcm_s16be" | "pcm_s24be" | "pcm_s32be" | "pcm_f32be" | "pcm_f64be" | "pcm_alaw" | "pcm_mulaw");
    // 音声だけのコンテナ: (入れられる音声, 音声は 1 つだけか)
    let audio_only: Option<(&dyn Fn(&str) -> bool, bool, &str)> = match ext.as_str() {
        "wav" => Some((&pcm_le, true, tr!("PCM (リトルエンディアン)"))),
        "aiff" | "aif" => Some((&pcm_be, true, tr!("PCM (ビッグエンディアン)"))),
        "flac" => Some((&|c| c == "flac", true, "FLAC")),
        "m4a" => Some((&|c| matches!(c, "aac" | "alac"), false, tr!("AAC・ALAC"))),
        "mp3" => Some((&|c| c == "mp3", true, "MP3")),
        "aac" => Some((&|c| c == "aac", true, "AAC")),
        "opus" => Some((&|c| c == "opus", true, "Opus")),
        "ogg" => Some((&|c| matches!(c, "vorbis" | "opus" | "flac"), false, tr!("Vorbis・Opus・FLAC"))),
        _ => None,
    };
    if let Some((ok, single, names)) = audio_only {
        if streams.iter().any(|(k, _)| *k != Audio) {
            return Err(tf!(".{ext} には音声しか入れられません (映像などのチェックを外してください)"));
        }
        if single && streams.len() > 1 {
            return Err(tf!(".{ext} には音声を 1 つしか入れられません (今は {} 個)", streams.len()));
        }
        if let Some((_, c)) = streams.iter().find(|(_, c)| !ok(c)) {
            return Err(tf!(".{ext} に入れられる音声は {names} だけです ({c} は入れられません)"));
        }
        return Ok(());
    }
    for (k, c) in streams {
        let c = *c;
        let ok = match (ext.as_str(), k) {
            ("mov", Video | Other) => !matches!(c, "vp8" | "vp9" | "theora"),
            ("mov", Audio) => pcm(c) || matches!(c, "aac" | "mp3" | "alac" | "ac3" | "eac3" | "adpcm_ima_qt" | "mp2"),
            ("mov" | "mp4", Subtitle) => c == "mov_text",
            ("mov" | "mp4", Data) => true,
            ("mp4", Video | Other) => matches!(c, "h264" | "hevc" | "av1" | "vp9" | "mpeg4" | "mpeg2video" | "mpeg1video" | "mjpeg" | "png" | "vvc"),
            ("mp4", Audio) => matches!(c, "aac" | "mp3" | "alac" | "ac3" | "eac3" | "opus" | "flac" | "mp2" | "dts" | "truehd"),
            ("mkv", Video | Audio | Other) => true,
            ("mkv", Subtitle) => matches!(c, "subrip" | "ass" | "ssa" | "webvtt" | "dvd_subtitle" | "hdmv_pgs_subtitle" | "dvb_subtitle" | "text"),
            ("mkv", Data) => false,
            // 一覧にないコンテナ（元のファイルと同じ拡張子など）は確かめない
            _ => true,
        };
        if !ok {
            let what = match k {
                Data => tr!("データのトラック").to_string(),
                _ => format!("{} ({c}) ", k.label()),
            };
            return Err(tf!(".{ext} には{what}を入れられません (チェックを外すか、別の形式を選んでください)"));
        }
    }
    Ok(())
}

/// 区間ファイル名: `<出力名>_part001.<拡張子>`
pub fn part_path(output: &Path, i: usize) -> PathBuf {
    let stem = output.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let ext = output.extension().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "mov".into());
    output.with_file_name(format!("{stem}_part{:03}.{ext}", i + 1))
}

/// 結合するときの途中のファイルを置く、出力の隣の専用のフォルダ。落とすと中身ごと消す。
/// 必ず新しく作る (同じ名前のフォルダがあれば別の名前にする) ので、前に書き出した `_part001` などの利用者のファイルを
/// 上書きしたり消したりしない
pub struct WorkDir(PathBuf);

impl WorkDir {
    pub fn beside(output: &Path) -> std::io::Result<WorkDir> {
        let stem = output.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        for n in 0..1000 {
            let d = output.with_file_name(format!("{stem}_work_{}_{n}", std::process::id()));
            match std::fs::create_dir(&d) {
                Ok(()) => return Ok(WorkDir(d)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        Err(std::io::Error::other(tr!("途中のファイルを置くフォルダを作れません")))
    }

    pub fn file(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for WorkDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// 同じファイルを指すか (大文字小文字・`.` や短い名前の違いも見る。どちらかがなければ文字で比べる)
pub fn same_file(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase(),
    }
}

/// "10-20" / "1:02:03.5-1:05:00" 形式の範囲をパース
pub fn parse_range(s: &str) -> Option<Segment> {
    let (a, b) = s.split_once('-')?;
    let (a, b) = (parse_time(a)?, parse_time(b)?);
    (b > a).then_some(Segment { start: a, end: b })
}

/// "90" / "1:30" / "1:02:03.5" を秒に
pub fn parse_time(s: &str) -> Option<f64> {
    let mut total = 0.0;
    for part in s.trim().split(':') {
        total = total * 60.0 + part.parse::<f64>().ok()?;
    }
    Some(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(w: u32, h: u32, pix: &str, fps: f64) -> StreamInfo {
        StreamInfo { kind: StreamKind::Video, codec: "hevc".into(), width: w, height: h, pix_fmt: pix.into(), fps, profile: "Main".into(), ..Default::default() }
    }
    fn a(rate: u32, ch: u32) -> StreamInfo {
        StreamInfo { index: 1, kind: StreamKind::Audio, codec: "aac".into(), sample_rate: rate, channels: ch, profile: "LC".into(), ..Default::default() }
    }

    /// MKV は最初から最後までのキーフレームが分かる (前は先頭の分だけで、どこから切っても頭から書き出していた)。TS は「分からない」
    #[test]
    fn mkv_keyframes_reach_the_end() {
        let ff = crate::builder::find_ffmpeg();
        let dir = std::env::temp_dir().join(format!("ltv_mkvkf_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let make = |name: &str, bf: &str| -> Option<PathBuf> {
            let p = dir.join(name);
            let ok = std::process::Command::new(&ff).args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i", "testsrc2=s=160x120:r=30:d=60", "-c:v", "mpeg4", "-g", "60", "-bf", bf]).arg(&p).status().ok()?.success();
            ok.then_some(p)
        };
        if let (Some(mkv), Some(mp4), Some(ts)) = (make("a.mkv", "0"), make("a.mp4", "0"), make("a.ts", "0")) {
            let k = keyframes(&mkv).unwrap();
            assert_eq!(k.len(), 30, "{k:?}");
            assert!((keyframe_at_or_before(&k, 31.0) - 30.0).abs() < 0.002);
            assert_eq!(keyframes(&mp4).unwrap().len(), 30);
            assert!(keyframes(&ts).unwrap().is_empty());
            // 切り出しは指定したキーフレームから始まる (B フレームのある MKV は、補正しないと 1 つ前の 28 秒から始まる)
            let bf = make("b.mkv", "2").unwrap();
            for src in [&mkv, &bf, &mp4] {
                let k = keyframe_at_or_before(&keyframes(src).unwrap(), 30.5);
                assert!((k - 30.0).abs() < 0.05, "{k}");
                let out = dir.join("cut.mp4");
                assert!(std::process::Command::new(&ff).args(multi_segment_args(&[CutInput { path: src.clone(), start: k, end: k + 1.9, maps: vec![0] }], &out)).status().unwrap().success());
                assert_eq!(keyframes(&out).unwrap().len(), 1, "{src:?}");
            }
        } else {
            eprintln!("ffmpeg で素材を作れないので飛ばします");
        }
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(covers(&[0.0, 2.0, 4.0], 6.0) && covers(&[0.0], 10.0) && !covers(&[0.0, 2.0], 600.0) && !covers(&[], 1.0));
        assert!(covers(&[0.0, 100.0, 110.0], 300.0));
    }

    #[test]
    fn work_dir_never_touches_existing_files() {
        let dir = std::env::temp_dir().join(format!("ltv_workdir_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let out = dir.join("trip_cut.mov");
        let mine = part_path(&out, 0);
        std::fs::write(&mine, b"mine").unwrap();
        let (a, b) = (WorkDir::beside(&out).unwrap(), WorkDir::beside(&out).unwrap());
        assert_ne!(a.file("x"), b.file("x"));
        std::fs::write(a.file("part001.mov"), b"tmp").unwrap();
        let gone = a.file("part001.mov");
        drop((a, b));
        assert!(!gone.exists());
        assert_eq!(std::fs::read(&mine).unwrap(), b"mine");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        assert!(same_file(&mine, &dir.join("TRIP_CUT_part001.MOV")) == cfg!(windows));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn join_check_finds_breaking_differences() {
        let base = vec![v(3840, 2160, "yuv420p", 60.0), a(48000, 2)];
        assert_eq!(join_check(&base, &base), JoinCheck::default());
        // 解像度・色形式・音声の周波数は止める
        let c = join_check(&base, &[v(1920, 1080, "yuv420p10le", 60.0), a(44100, 2)]);
        assert_eq!(c.errors.len(), 3, "{c:?}");
        assert!(c.errors[0].contains("映像 1 の解像度") && c.errors[0].contains("3840x2160 と 1920x1080"));
        assert!(c.errors[2].contains("音声 1 のサンプリング周波数"));
        // コーデックが違えば、そのストリームの細かい違いは出さない
        let mut h264 = v(1920, 1080, "yuv420p", 60.0);
        h264.codec = "h264".into();
        let c = join_check(&base, &[h264, a(48000, 2)]);
        assert_eq!(c.errors, vec!["映像 1 のコーデックが違います (hevc と h264)".to_string()]);
        // トラックの並び
        let c = join_check(&base, &[v(3840, 2160, "yuv420p", 60.0), a(48000, 2), a(48000, 2)]);
        assert_eq!(c.errors, vec!["トラックの数や並びが違います (映像 1・音声 1 と 映像 1・音声 2)".to_string()]);
        // フレームレートは警告だけ
        let c = join_check(&base, &[v(3840, 2160, "yuv420p", 59.94), a(48000, 2)]);
        assert!(c.errors.is_empty());
        assert_eq!(c.warnings, vec!["映像 1 のフレームレートが違います (60 fps と 59.94 fps)".to_string()]);
    }

    #[test]
    fn streams_reads_video_format() {
        let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testmedia/cam1.mov");
        if !p.exists() {
            return;
        }
        let s = streams(&p).unwrap();
        let v = s.iter().find(|s| s.kind == StreamKind::Video).unwrap();
        assert!(v.width > 0 && v.height > 0 && !v.pix_fmt.is_empty() && v.fps > 0.0, "{v:?}");
        assert!(join_check(&s, &s).errors.is_empty());
    }

    #[test]
    fn ranges() {
        assert_eq!(parse_range("10-20.5"), Some(Segment { start: 10.0, end: 20.5 }));
        assert_eq!(parse_time("1:02:03.5"), Some(3723.5));
        assert!(parse_range("20-10").is_none());
    }

    #[test]
    fn kf_snap() {
        let k = [0.0, 0.5, 1.0, 1.5];
        assert_eq!(keyframe_at_or_before(&k, 1.2), 1.0);
        assert_eq!(keyframe_at_or_before(&k, 1.0), 1.0);
        assert_eq!(keyframe_at_or_before(&k, -1.0), 0.0);
    }

    #[test]
    fn concat_escape() {
        let l = concat_list(&[PathBuf::from("C:/a/it's.mov")]);
        assert!(l.contains("it'\\''s.mov'"), "{l}");
    }

    #[test]
    fn multi_args() {
        let a = multi_segment_args(
            &[
                CutInput { path: "a.mov".into(), start: 1.0, end: 2.0, maps: vec![0, 1] },
                CutInput { path: "b.wav".into(), start: 11.0, end: 12.0, maps: vec![0] },
            ],
            Path::new("o.mov"),
        );
        let s = a.join(" ");
        assert!(s.contains("-ss 1.000000 -to 2.000000 -i a.mov -ss 11.000000 -to 12.000000 -i b.wav -map 0:0 -map 0:1 -map 1:0 -c copy"), "{s}");
    }

    #[test]
    fn containers() {
        use StreamKind::*;
        // PCM の音声 1 つだけなら wav にできる
        assert!(container_check("wav", &[(Audio, "pcm_s16le")]).is_ok());
        assert!(container_check("wav", &[(Video, "h264"), (Audio, "pcm_s16le")]).is_err());
        assert!(container_check("wav", &[(Audio, "pcm_s16le"), (Audio, "pcm_s16le")]).is_err());
        assert!(container_check("wav", &[(Audio, "aac")]).is_err());
        assert!(container_check("aiff", &[(Audio, "pcm_s24be")]).is_ok());
        assert!(container_check("m4a", &[(Audio, "aac"), (Audio, "aac")]).is_ok());
        // mp4 に PCM は入れない、mov はよい
        assert!(container_check("mp4", &[(Video, "h264"), (Audio, "pcm_s16le")]).is_err());
        assert!(container_check("mov", &[(Video, "hevc"), (Audio, "pcm_s24le"), (Data, "none")]).is_ok());
        // mkv にはデータのトラック (タイムコード) を入れられない
        assert!(container_check("mkv", &[(Video, "h264"), (Data, "none")]).is_err());
        assert!(container_check("mkv", &[(Video, "vp9"), (Audio, "opus"), (Subtitle, "subrip")]).is_ok());
        assert!(container_check("MXF", &[(Video, "h264")]).is_ok());
        assert!(container_check("mov", &[]).is_err());
    }

    #[test]
    fn part_names() {
        assert_eq!(part_path(Path::new("D:/x/out.mov"), 0), PathBuf::from("D:/x/out_part001.mov"));
    }
}
