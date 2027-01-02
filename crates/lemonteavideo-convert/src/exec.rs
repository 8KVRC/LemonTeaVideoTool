//! 変換の実行。ffmpeg の引数をそのまま実行する。
//!
//! 音声に `-c:a aac_at`（CoreAudio AAC。Mac 版の ffmpeg と同じ書き方）があるときは、Windows の ffmpeg では使えないので:
//! 1. その音声を ffmpeg で PCM (f32) に取り出す（遅れて始まる分と途中の抜けは、無音で埋める） → 2. CoreAudio で AAC (ADTS) にする →
//! 3. 元の引数の、その音声の入力を ADTS に差し替えて `-c copy` でまとめる（先頭の遅延は `-itsoffset`、
//!    MP4 / MOV / M4A は末尾の余りも `elst` で切る）。
//!
//! 映像はこのアプリの中で写すことがある (`run_copy`。音声の変換などは、先に別のファイルに作る: 元から音声だけを写し、ffmpeg.exe で変換する):
//! - 32K の映像。ffmpeg.exe が `-c copy` で書けない
//! - HDD にあるファイル (`fast_job`)。大きく読み、同じ HDD なら読むのと書くのを交互にし、MP4・MOV の目次を先頭に置くための書き直しもなくなるので速い
//!
//! 映像を作り直すとき (`make`) は、映像と PCM の音声を 1 つのファイルに作ってから、その音声だけを上のやり方で AAC にする (元を 2 回読まない)。
//!
//! 3 段階にできるのは、音声を `-map 0:番号` で指定していて、音声の加工（`-af` など）や切り出し（`-ss` など）がないとき。

use crate::make::{Decode, Encoder, Make};
use crate::plan;
use lemonteavideo_core::vr::Vr;
use lemonteavideo_media::{own_video, parts};
use lemonteavideo_media::{passes, presets};
use lemonteavideo_media::remux;
use lemonteavideo_media::coreaudio_aac as ca;
use lemonteavideo_media::cut::{self, StreamKind};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

/// ffmpeg を `-progress` 付きで実行する (映像のエンコーダーが ffmpeg にないものなら、`own_video` で)
/// マルチパス（`passes`）なら 2 回通す
fn ffmpeg(exe: &Path, args: &[String], total: f64, cancel: &AtomicBool, progress: &mut dyn FnMut(f64)) -> Result<(), String> {
    if !passes::wanted(args) {
        return ffmpeg_once(exe, args, total, cancel, progress);
    }
    if passes::fit(args) == passes::Fit::Yes {
        let log = passes::Log::new(TEMP).map_err(|e| tf!("途中のファイルを置けません: {e}"))?;
        let [first, second] = passes::split(args, &log);
        let both = ffmpeg_once(exe, &first, total, cancel, &mut |p| progress(p / 2.0)).and_then(|_| ffmpeg_once(exe, &second, total, cancel, &mut |p| progress(0.5 + p / 2.0)));
        match both {
            Err(e) if !cancel.load(Ordering::Relaxed) && !out_of_space(&e) => eprintln!("マルチパスで作れなかったので、1 回で作ります: {}", e.lines().last().unwrap_or("")),
            r => return r,
        }
    }
    ffmpeg_once(exe, &passes::strip(args), total, cancel, progress)
}

fn ffmpeg_once(exe: &Path, args: &[String], total: f64, cancel: &AtomicBool, progress: &mut dyn FnMut(f64)) -> Result<(), String> {
    if let Some(r) = own_video::run(exe, args, total, cancel, progress) {
        return r;
    }
    let mut a = args.to_vec();
    // TS・PS・AVI を写すとき: 表示の時刻のないパケットを、前後から埋める (MKV には、時刻のないパケットを書けない。AVI の B フレームは、
    // そのままだと MP4・MOV でコマが前後する)
    let timeless = |p: &str| Path::new(p).extension().is_some_and(|e| ["avi", "divx"].iter().any(|x| e.eq_ignore_ascii_case(x))) || lemonteavideo_media::probe::restarts_clock(Path::new(p));
    let first = a.iter().position(|x| x == "-i").filter(|i| a.get(i + 1).is_some_and(|p| timeless(p)));
    if let Some(i) = first.filter(|_| a.iter().any(|x| x == "copy")) {
        a.splice(i..i, ["-fflags", "+genpts"].map(String::from));
    }
    // 撮影日時 (creation_time) は、はっきり書かないと写されない
    if let Some(i) = a.iter().rposition(|x| x == "-i").filter(|i| i + 2 < a.len() && !a.iter().any(|x| x == "-map_metadata")) {
        a.splice(i + 2..i + 2, ["-map_metadata", "0"].map(String::from));
    }
    a.splice(0..0, ["-progress", "pipe:1", "-nostats"].map(String::from));
    lemonteavideo_media::proxy::run(exe, &a, total.max(0.001), cancel, progress)
}

/// 作り直した結果
#[derive(Clone, Debug, PartialEq)]
pub struct Made {
    /// 使ったエンコーダー (ffmpeg の名前)
    pub encoder: String,
    /// 大きさの上限を超えたので、作り直した回数
    pub redone: u32,
}

/// 確かめたエンコーダー: (ffmpeg, 形式, 大きさ, 10 ビットか, 上限があるか) → 使えるものと、GPU の対応していない所を何段外したか
/// (`presets::working_steps`)。使えるものがなければ None
type Found = HashMap<(PathBuf, String, (u32, u32), bool, bool), Option<(Encoder, usize)>>;
static FOUND: Mutex<Option<Found>> = Mutex::new(None);

/// 覚えるときの鍵 (引数を自分で書いたものは、別に確かめる)
fn key(exe: &Path, m: &Make) -> (PathBuf, String, (u32, u32), bool, bool) {
    (exe.to_path_buf(), format!("{}{} {}", m.codec.id(), if m.qsv { "+qsv" } else { "" }, m.own.unwrap_or_default()), m.size, m.deep, m.limit().is_some())
}

/// もう確かめてあれば、使えるエンコーダー (なければ Some(None)) と、外した段の数
fn known(exe: &Path, m: &Make) -> Option<Option<(Encoder, usize)>> {
    FOUND.lock().unwrap().get_or_insert_default().get(&key(exe, m)).copied()
}

/// 使えると分かっているエンコーダー (まだ確かめていなければ、はじめに試すもの)
pub fn first(exe: &Path, m: &Make) -> Encoder {
    known(exe, m).flatten().map_or_else(|| m.likely_encoder(), |f| f.0)
}

/// エンコーダー `e` の引数。GPU の対応していない所を `down` 段外したもの (はじめの GTX 1650 の、H.265 の B フレームなど)
fn args_of(m: &Make, e: Encoder, down: usize) -> Option<Vec<String>> {
    Some(presets::stepped(m.video_args(e)?, down))
}

/// `works` で符号化できる、はじめのエンコーダーと、外した段の数
fn usable(m: &Make, works: impl Fn(Encoder, &[String]) -> bool) -> Option<(Encoder, usize)> {
    Encoder::ORDER.iter().copied().find_map(|e| Some((e, presets::working_steps(m.video_args(e)?, |a| works(e, a))?.1)))
}

/// CPU だけで作るか (時間がかかる)。まだ確かめていなければ、はじめに試すもので
pub fn by_cpu(exe: &Path, m: &Make) -> bool {
    m.codec.on_cpu() && first(exe, m) != Encoder::Qsv
}

/// この PC で `m` に使えるエンコーダーと、その引数 (実際の大きさで 2 コマ符号化して確かめる。1 度確かめたら覚える)
pub fn encoder_for(exe: &Path, m: &Make) -> Option<(Encoder, Vec<String>)> {
    let found = known(exe, m).unwrap_or_else(|| {
        let f = usable(m, |e, a| {
            let (w, h) = m.for_encoder(e).size;
            own_video::works(a, (w, h), m.rate).unwrap_or_else(|| presets::encoder_works(exe, a, w, h, m.pix_fmt()))
        });
        FOUND.lock().unwrap().get_or_insert_default().insert(key(exe, m), f);
        f
    });
    found.and_then(|(e, down)| Some((e, args_of(m, e, down)?)))
}

/// 画面に出す・確かめるときの引数 (確かめてあれば、外したもの)
fn likely_args(exe: &Path, m: &Make, e: Encoder) -> Vec<String> {
    args_of(&m.for_encoder(e), e, known(exe, m).flatten().filter(|f| f.0 == e).map_or(0, |f| f.1)).unwrap_or_default()
}

/// 画面に出すコマンド (エンコーダーをまだ確かめていなければ、はじめに試すもの)
pub fn command(exe: &Path, m: &Make) -> Vec<String> {
    let e = first(exe, m);
    let video = likely_args(exe, m, e);
    let m = m.for_encoder(e);
    m.args(&with_passes(&m, video), m.decodes(e)[0], m.work.tone.map(|_| Path::new("hdr.cube")))
}

impl Make {
    /// 2 回通して作るか（選んであって、使うエンコーダーでできるとき）
    pub fn two_passes(&self) -> bool {
        self.multipass && passes::fit(&self.video_args(self.likely_encoder()).unwrap_or_default()) == passes::Fit::Yes
    }
}

/// 映像の引数に、マルチパスの印を付ける (選んであって、できるときだけ)
fn with_passes(m: &Make, mut video: Vec<String>) -> Vec<String> {
    if m.multipass {
        passes::add(&mut video);
    }
    video
}

/// `m` で使うエンコーダーと設定で、マルチパスができるか (まだ確かめていなければ、はじめに試すエンコーダーで)
pub fn passes_fit(exe: &Path, m: &Make) -> passes::Fit {
    passes::fit(&likely_args(exe, m, first(exe, m)))
}

/// 途中のファイルを置く、一時フォルダの中の名前 (うしろにプロセスの番号が付く)
const TEMP: &str = "lemonteavideo-convert-";

/// 前に閉じたとき・落ちたときに残った、途中のファイル (見込みのために作ったもの・LUT) を消す。
/// 同時に開いている別の「変換」のものを消さないように、1 時間より前のものだけ
pub fn sweep(temp: &Path) {
    let old = |p: &Path| p.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|e| e.as_secs() > 3600);
    for e in std::fs::read_dir(temp).into_iter().flatten().flatten() {
        let (p, name) = (e.path(), e.file_name().to_string_lossy().into_owned());
        let Some(rest) = name.strip_prefix(TEMP) else { continue };
        if rest.strip_prefix("sample-").is_some_and(|n| n.starts_with(|c: char| c.is_ascii_digit()) && n.chars().all(|c| c.is_ascii_digit() || c == '-')) && old(&p) {
            let _ = std::fs::remove_dir_all(&p);
        } else if rest.ends_with(".cube") && old(&p) {
            let _ = std::fs::remove_file(&p);
        }
    }
}

/// 見込みのために短く作ってみたもの
#[derive(Clone, Debug, PartialEq)]
pub struct Sample {
    /// 元の長さ (秒)
    pub len: f64,
    /// かかった時間 (秒)
    pub took: f64,
    /// 映像のパケット: (キーフレームか, 大きさ)
    pub packets: Vec<(bool, u64)>,
    /// 映像 1 秒分を作るのにかかる時間 (区切って同時に作る形式だけ。ほかは `took` から計算する)
    pub pace: Option<f64>,
}

/// `at` 秒のあたりを `len` 秒だけ作ってみる。`decode` は、うまくいった読み方 (はじめは空) を覚えておく所。`kill` は、アプリを閉じるときに止める印
pub fn sample(exe: &Path, input: &Path, m: &Make, at: f64, len: f64, decode: &mut Option<Decode>, kill: &AtomicBool) -> Option<Sample> {
    let (enc, video) = encoder_for(exe, m)?;
    let m = &m.for_encoder(enc);
    let lut = m.work.tone.map(Lut::new).transpose().ok()?;
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let dir = std::env::temp_dir().join(format!("{TEMP}sample-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
    std::fs::create_dir_all(&dir).ok()?;
    let out = dir.join(format!("sample.{}", m.ext));
    let mut found = None;
    for d in decode.map_or_else(|| m.decodes(enc), |d| vec![d]) {
        let mut args = m.sample_args(&video, d, lut.as_ref().map(|l| l.0.as_path()), at, len);
        presets::add_device_args(exe, &mut args);
        let t = std::time::Instant::now();
        if kill.load(Ordering::Relaxed) {
            break;
        }
        let args = plan::fill(&args, input, &out);
        if m.codec.in_parts() {
            // エンコーダーの時間だけを測り、同時に作るときの速さに直す。元を読むのが追いつかなければ、その速さで
            // (8K の 1 コマが 1/90 秒ほど。小さい映像でも 1/2000 秒より速くはならない)
            if let Some((packets, per)) = own_video::try_part(exe, &args, &out, kill) {
                let read = (m.work.source.0 as f64 * m.work.source.1 as f64 / 33.2e6 / 90.0).max(1.0 / 2000.0);
                let pace = m.fps * (per / parts::speedup((m.seconds * m.fps) as u64, m.size)).max(read);
                *decode = Some(d);
                found = Some(Sample { len, took: t.elapsed().as_secs_f64(), packets, pace: Some(pace) });
                break;
            }
            continue;
        }
        if ffmpeg(exe, &args, len, kill, &mut |_| {}).is_ok() {
            let took = t.elapsed().as_secs_f64();
            *decode = Some(d);
            found = lemonteavideo_media::probe::packet_sizes(&out, 0).ok().filter(|p| !p.is_empty()).map(|packets| Sample { len, took, packets, pace: None });
            break;
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
    found
}

/// HDR から SDR にする LUT のファイル (終わったら消す)
struct Lut(PathBuf, lemonteavideo_media::still::Trc);

impl Lut {
    fn new(src: lemonteavideo_media::still::Trc) -> std::io::Result<Lut> {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let p = std::env::temp_dir().join(format!("{TEMP}{}-{}.cube", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
        let l = Lut(p, src);
        l.write()?;
        Ok(l)
    }

    fn write(&self) -> std::io::Result<()> {
        std::fs::write(&self.0, lemonteavideo_media::tone::sdr_cube(self.1))
    }

    /// 変換を始めるたびに確かめる: 1 時間を超える変換では、別に開いた「変換」が古いものとして片付けていることがある（`sweep`）
    fn ready(&self) -> std::io::Result<()> {
        if self.0.is_file() { Ok(()) } else { self.write() }
    }
}

impl Drop for Lut {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// CoreAudio AAC を使う引数を、2 段に分ける: (映像と PCM の音声を作る引数, その音声を AAC にしてまとめる引数)。使わないなら None
fn split_coreaudio(args: &[String]) -> Option<(Vec<String>, Vec<String>)> {
    let slots = audio_codec_slots(args, "aac_at");
    if slots.is_empty() {
        return None;
    }
    let (mut first, mut sound) = (Vec::new(), Vec::new());
    let mut i = 0;
    while i < args.len() {
        let (k, v) = (args[i].as_str(), args.get(i + 1));
        let codec = v.is_some_and(|v| v == "aac_at");
        if codec {
            sound.extend([k.to_string(), "aac_at".into()]);
            first.extend([k.to_string(), "pcm_f32le".into()]);
            // 途中の MOV の PCM には隙間を書けない: 抜けた所を無音で埋める
            if !args.iter().any(|a| a == "-af" || a.starts_with("-filter:a")) {
                first.extend([k.replacen("-c:a", "-filter:a", 1).replacen("-codec:a", "-filter:a", 1), plan::FILL.to_string()]);
            }
            i += 2;
        } else if k == "-b:a" || k.starts_with("-b:a:") {
            sound.extend(args[i..i + 2].iter().cloned());
            i += 2;
        } else if k == "-movflags" {
            i += 2;
        } else {
            first.push(args[i].clone());
            i += 1;
        }
    }
    let tracks = args.iter().filter(|a| *a == "-map").count();
    let mut second: Vec<String> = ["-hide_banner", "-y", "-i", plan::IN].map(String::from).to_vec();
    (0..tracks).for_each(|k| second.extend(["-map".to_string(), format!("0:{k}")]));
    second.extend(["-c", "copy"].map(String::from));
    if args.windows(2).any(|w| w[0] == "-tag:v" && w[1] == "hvc1") {
        second.extend(["-tag:0", "hvc1"].map(String::from));
    }
    second.extend(sound);
    second.extend(["-movflags", "+faststart", plan::OUT].map(String::from));
    Some((first, second))
}

/// 映像を作り直す。読み方は速い順に試し (GPU で読めない形式など)、大きさの上限を超えたら、ビットレートを下げて作り直す (2 回まで)
#[allow(clippy::too_many_arguments)]
///
/// `progress` には、作り直した回数を足した進み具合を渡す (1.3 = 2 回目の 30%。`round_of`)
pub fn make(exe: &Path, fdk: Option<&Path>, input: &Path, output: &Path, m: &Make, cancel: &AtomicBool, progress: &mut dyn FnMut(f64)) -> Result<Made, String> {
    let mut m = m.clone();
    let (mut enc, mut video) = encoder_for(exe, &m).ok_or_else(|| tf!("この PC で使える {} のエンコーダーがありません", m.codec.label()))?;
    // 引数を自分で書いたとき: 書いた相手のエンコーダーが、この大きさでは作れないなら、別のものに替えずに知らせる (引数の意味が変わる)
    if m.own.is_some() {
        for e in Encoder::ORDER.iter().copied().take_while(|e| *e != enc) {
            if let Some(t) = m.video_args(e).and_then(|v| wrong_size(exe, &v, m.size)) {
                return Err(t);
            }
        }
    }
    m = m.for_encoder(enc);
    video = with_passes(&m, video);
    let lut = m.work.tone.map(Lut::new).transpose().map_err(|e| tf!("途中のファイルを置けません: {e}"))?;
    let mut decodes = m.decodes(enc);
    for redone in 0.. {
        // 読み方を変えて始めからになっても、進み具合は戻さない
        let mut top = 0.0;
        let progress = &mut |p: f64| {
            // `max` は、数でない値 (長さ 0 の素材での 0 ÷ 0) を無視する
            top = p.max(top).min(1.0);
            progress(redone as f64 + top);
        };
        let mut last = Err(String::new());
        for (k, d) in decodes.clone().into_iter().enumerate() {
            if let Some(l) = &lut {
                l.ready().map_err(|e| tf!("途中のファイルを置けません: {e}"))?;
            }
            last = make_once(exe, fdk, input, output, &m, &video, d, lut.as_ref().map(|l| l.0.as_path()), cancel, progress);
            last = last.and_then(|_| has_picture(output));
            match &last {
                Ok(()) => {
                    // 作り直すときは、うまくいった読み方だけ
                    decodes = decodes.split_off(k);
                    break;
                }
                Err(e) if cancel.load(Ordering::Relaxed) || out_of_space(e) => break,
                Err(e) => eprintln!("{d:?} では作れないので、次の読み方で作ります: {}", e.lines().last().unwrap_or("")),
            }
        }
        if let Err(e) = last {
            let _ = std::fs::remove_file(output);
            return Err(if cancel.load(Ordering::Relaxed) { tr!("中止しました").into() } else { e });
        }
        let bytes = std::fs::metadata(output).map(|f| f.len()).unwrap_or(0);
        match m.limit() {
            Some(limit) if bytes > limit && redone < 2 => {
                eprintln!("{bytes} バイトは上限 {limit} を超えたので、ビットレートを下げて作り直します");
                m.shrink(bytes);
                // 小さくした大きさで、同じエンコーダーを使えるかも確かめ直す (大きさによっては、違う大きさで作るものがある)
                if let Some((e, v)) = encoder_for(exe, &m) {
                    if e != enc {
                        decodes = m.decodes(e);
                    }
                    (enc, video) = (e, with_passes(&m, v));
                }
                // エンコーダーが開ける大きさに (Kvazaar は 8 の倍数)
                m = m.for_encoder(enc);
            }
            Some(limit) if bytes > limit => {
                let _ = std::fs::remove_file(output);
                return Err(tf!("{} に収まりませんでした", lemonteavideo_media::sites::bytes_label(limit)));
            }
            _ => {
                progress(1.0);
                return Ok(Made { encoder: video.get(1).cloned().unwrap_or_default(), redone });
            }
        }
    }
    unreachable!("上で返す")
}

/// 作り直した映像が、1 コマでも入っているか (なければ、できたファイルは消す)。何も書かないまま、ffmpeg が成功で終わることがある (短い動画の H.266・
/// 読み始められない映像など。どちらも起きない設定にしてあるが、念のため)
pub fn has_picture(output: &Path) -> Result<(), String> {
    if lemonteavideo_media::probe::has_picture(output) {
        return Ok(());
    }
    let _ = std::fs::remove_file(output);
    Err(tr!("映像を作れませんでした (エンコーダーが何も書きませんでした)").into())
}

/// `make` の進み具合を、(作り直した回数, その回の 0〜1) に分ける
pub fn round_of(p: f64) -> (usize, f64) {
    let k = (p.ceil() as usize).saturating_sub(1);
    (k, p - k as f64)
}

/// ディスクの空きがない (読み方を変えても同じ)
fn out_of_space(e: &str) -> bool {
    // ffmpeg.exe は英語、このアプリの中で書くときは Windows の言葉の文になる (番号は同じ: 112 = ディスクの空き、39 = ディスクがいっぱい)
    ["No space left on device", "os error 112)", "os error 39)"].iter().any(|k| e.contains(k))
}

#[allow(clippy::too_many_arguments)]
fn make_once(exe: &Path, fdk: Option<&Path>, input: &Path, output: &Path, m: &Make, video: &[String], d: Decode, lut: Option<&Path>, cancel: &AtomicBool, progress: &mut dyn FnMut(f64)) -> Result<(), String> {
    let mut args = m.args(video, d, lut);
    presets::add_device_args(exe, &mut args);
    presets::tag_vp9(&mut args);
    let Some((first, second)) = split_coreaudio(&args) else {
        return run(exe, fdk, input, output, &plan::fill(&args, input, output), m.seconds, cancel, progress);
    };
    const REST: f64 = 0.97;
    let work = cut::WorkDir::beside(output).map_err(|e| tf!("途中のファイルを置けません: {e}"))?;
    let mid = work.file(&format!("video.{}", m.mid_ext()));
    ffmpeg(exe, &plan::fill(&first, input, &mid), m.seconds, cancel, &mut |p| progress(p * REST))?;
    let (args, mut on) = (plan::fill(&second, &mid, output), |p: f64| progress(REST + p * (1.0 - REST)));
    // 立体のメタデータがコンテナだけにある MOV (`make::one_stereo`) は、アプリの中で写すと、メタデータが消える
    if m.stereo && m.ext == "mov" { run_exe(exe, fdk, &mid, output, &args, m.seconds, cancel, &mut on) } else { run(exe, fdk, &mid, output, &args, m.seconds, cancel, &mut on) }
}

/// 引数の中で、`-c:a` / `-c:a:N` の値が `codec` の出力音声の番号（`-c:a` なら全部 = None）
fn audio_codec_slots(args: &[String], codec: &str) -> Vec<Option<usize>> {
    args.windows(2)
        .filter(|w| w[1] == codec)
        .filter_map(|w| match w[0].as_str() {
            "-c:a" | "-codec:a" | "-acodec" => Some(None),
            k => k.strip_prefix("-c:a:").or_else(|| k.strip_prefix("-codec:a:")).and_then(|n| n.parse().ok()).map(Some),
        })
        .collect()
}

/// できた動画に、VR の動画のメタデータを付ける (None なら、何もしない)。メタデータを付けられなくても、できた動画は残す (止めたときだけ消す)
pub fn finish_vr(output: &Path, vr: Option<Vr>, cancel: &AtomicBool) -> Result<(), String> {
    let Some(v) = vr else { return Ok(()) };
    lemonteavideo_media::vr::set(output, v, cancel).map_err(|e| {
        if cancel.load(Ordering::Relaxed) {
            let _ = std::fs::remove_file(output);
            tr!("中止しました").into()
        } else {
            tf!("動画はできましたが、VR のメタデータを付けられませんでした ({}): {e}", output.display())
        }
    })
}

/// 1 つの出力を作る。`args` は `{入力}` / `{出力}` を埋めたもの。`fdk` は libfdk_aac が入っているときの、使う ffmpeg
pub fn run(exe: &Path, fdk: Option<&Path>, input: &Path, output: &Path, args: &[String], total: f64, cancel: &AtomicBool, progress: &mut dyn FnMut(f64)) -> Result<(), String> {
    run_marked(exe, fdk, input, output, args, total, None, cancel, progress)
}

/// カスタムで選んだエンコーダー (引数 `video`。`-c:v` から) が、頼んだ大きさでは作れず、違う大きさにしてしまうなら、そのことを知らせる文
pub fn wrong_size(exe: &Path, video: &[String], (w, h): (u32, u32)) -> Option<String> {
    let ((w, h), (rw, rh)) = presets::wrong_size(exe, video, w, h)?;
    Some(tf!("この PC の {} は、{w}x{h} の動画を {rw}x{rh} にしてしまいます。大きさを変えるか、ほかのエンコーダーを選んでください", video[1]))
}

/// `run` で、VR の動画のメタデータを `vr` にするもの (None なら元のまま)。アプリの中で写すときは、写しながら付ける
#[allow(clippy::too_many_arguments)]
pub fn run_marked(exe: &Path, fdk: Option<&Path>, input: &Path, output: &Path, args: &[String], total: f64, vr: Option<Vr>, cancel: &AtomicBool, progress: &mut dyn FnMut(f64)) -> Result<(), String> {
    let big = remux::big_video(input);
    let job = match &big {
        Some(b) => copy_job(args, &[b.stream], false),
        None => fast_job(args, input, output),
    };
    if let Some(job) = job {
        let mut only = big.is_some();
        let r = run_copy(exe, fdk, input, output, &job, total, vr, cancel, progress, &mut only);
        if r.is_err() {
            let _ = std::fs::remove_file(output);
        }
        match r {
            // 思わぬ形式でつまずいたら、ffmpeg.exe でやり直す (扱えない映像・ディスクに書けない・中止のときは、やり直しても同じ)
            Err(e) if !only && !cancel.load(std::sync::atomic::Ordering::Relaxed) => eprintln!("アプリの中で写せないので、ffmpeg.exe で写します: {e}"),
            r => return r,
        }
    }
    run_exe(exe, fdk, input, output, args, total, cancel, progress)
}

/// `run` の、ffmpeg.exe (と CoreAudio AAC) で作る方
#[allow(clippy::too_many_arguments)]
fn run_exe(exe: &Path, fdk: Option<&Path>, input: &Path, output: &Path, args: &[String], total: f64, cancel: &AtomicBool, progress: &mut dyn FnMut(f64)) -> Result<(), String> {
    let exe = if audio_codec_slots(args, "libfdk_aac").is_empty() { exe } else { fdk.ok_or(tr!("使っている ffmpeg に libfdk_aac が入っていません"))? };
    let r = if audio_codec_slots(args, "aac_at").is_empty() { ffmpeg(exe, args, total, cancel, progress) } else { run_coreaudio(exe, input, output, args, total, cancel, progress) };
    if r.is_err() {
        let _ = std::fs::remove_file(output);
    }
    r
}

/// 映像をこのアプリの中で写す変換の分け方
#[derive(Debug, PartialEq)]
struct CopyJob {
    /// 出力の並び。Some は元のストリームの番号 (そのまま写す)、None は残り (`rest` の出力の順)
    order: Vec<Option<usize>>,
    /// 残り (音声の変換など) を作る ffmpeg の引数 (出力の場所は最後)。全部そのまま写すなら None
    rest: Option<Vec<String>>,
    /// 出力のストリームの印 (`-tag:番号 hvc1`)
    tags: Vec<(usize, [u8; 4])>,
    faststart: bool,
}

/// `-map 0:番号` で映像 `videos` の 1 本を選び、`-c copy` で写す引数を、映像と残りに分ける。映像を変換する・`-map` のない引数なら None。
/// `strict`: 意味の分からない引数があれば None (ffmpeg.exe にそのまま渡すほうがよい)
fn copy_job(args: &[String], videos: &[usize], strict: bool) -> Option<CopyJob> {
    let copies = args.windows(2).any(|w| w[0] == "-c" && w[1] == "copy") || args.windows(2).any(|w| (w[0] == "-c:v" || w[0] == "-vcodec") && w[1] == "copy");
    let changes = args.windows(2).any(|w| (w[0].starts_with("-c:v") || w[0] == "-vcodec") && w[1] != "copy") || args.iter().any(|a| ["-vf", "-filter:v", "-filter_complex", "-ss", "-to", "-t"].contains(&a.as_str()));
    // (引数の位置, 元のストリームの番号)
    let maps: Vec<(usize, Option<usize>)> = args.iter().enumerate().filter(|(_, a)| *a == "-map").map(|(i, _)| (i, args.get(i + 1).and_then(|v| v.strip_prefix("0:")).and_then(|v| v.parse().ok()))).collect();
    let at = maps.iter().position(|m| m.1.is_some_and(|s| videos.contains(&s)))?;
    if !copies || changes || maps.iter().filter(|m| m.1.is_some_and(|s| videos.contains(&s))).count() != 1 {
        return None;
    }
    let (mut tags, mut converts, mut unknown) = (Vec::new(), false, false);
    let mut i = 0;
    while i + 1 < args.len() {
        let (a, v) = (args[i].as_str(), args[i + 1].as_str());
        i += match a {
            "-hide_banner" | "-y" => 1,
            "-i" | "-map" => 2,
            "-c" if v == "copy" => 2,
            "-movflags" if v == "+faststart" => 2,
            _ if a.starts_with("-tag:") => {
                match (a[5..].parse(), <[u8; 4]>::try_from(v.as_bytes())) {
                    (Ok(n), Ok(t)) => tags.push((n, t)),
                    _ => unknown = true,
                }
                2
            }
            // 音声・字幕の変換
            _ if a.starts_with('-') && (a.contains(":a") || a.contains(":s") || ["-compression_level", "-cutoff", "-aac_coder"].contains(&a) || ca::is_aac_at_option(a)) => {
                converts = true;
                2
            }
            _ => {
                unknown = true;
                1
            }
        };
    }
    if strict && (unknown || maps.iter().any(|m| m.1.is_none())) {
        return None;
    }
    let faststart = args.iter().any(|a| a.contains("faststart"));
    if !converts && !unknown && maps.iter().all(|m| m.1.is_some()) {
        return Some(CopyJob { order: maps.iter().map(|m| m.1).collect(), rest: None, tags, faststart });
    }
    let order: Vec<Option<usize>> = maps.iter().enumerate().map(|(k, m)| m.1.filter(|_| k == at)).collect();
    let rest = (order.len() > 1).then(|| {
        let mut a = args.to_vec();
        a.drain(maps[at].0..maps[at].0 + 2);
        // 出力の番号で書いた映像の印は外す
        if let Some(i) = a.iter().position(|x| *x == format!("-tag:{at}")) {
            a.drain(i..i + 2);
        }
        a
    });
    tags.retain(|t| t.0 == at);
    Some(CopyJob { order, rest, tags, faststart })
}

/// HDD にあるファイルの、映像をそのまま写す変換なら、その分け方 (このアプリの中で写すほうが速い)
fn fast_job(args: &[String], input: &Path, output: &Path) -> Option<CopyJob> {
    use lemonteavideo_media::drive_queue::{on_hdd, same_hdd};
    if !(on_hdd(input) && remux::proven_output(output) && remux::proven_input(input)) {
        return None;
    }
    let videos: Vec<usize> = cut::streams(input).ok()?.iter().filter(|s| s.kind == StreamKind::Video).map(|s| s.index).collect();
    let job = copy_job(args, &videos, true)?;
    // 音声を先に別に作ると、元を 2 回読む。それでも速いのは、ffmpeg.exe だと HDD の中で読み書きが重なるとき (元と同じ HDD に書く・
    // MP4・MOV の目次のために書き直す)。SSD に書くなら ffmpeg.exe のほうが速い (470 と 290 MB/s)
    let to = output.parent().unwrap_or(output);
    (job.rest.is_none() || same_hdd(input, to) || (job.faststart && on_hdd(to))).then_some(job)
}

/// 映像はこのアプリの中で写し、残り (音声・字幕) は先に ffmpeg で作っておいて一緒にまとめる。`only`: ffmpeg.exe でやり直しても同じなら true にする
#[allow(clippy::too_many_arguments)]
fn run_copy(exe: &Path, fdk: Option<&Path>, input: &Path, output: &Path, job: &CopyJob, total: f64, vr: Option<Vr>, cancel: &AtomicBool, progress: &mut dyn FnMut(f64), only: &mut bool) -> Result<(), String> {
    let src = |p: &Path| remux::Input { path: p.to_path_buf(), ..Default::default() };
    let opts = remux::Options { faststart: job.faststart, tags: job.tags.clone(), vr, ..Default::default() };
    let mut why = |e: lemonteavideo_media::MediaError| {
        *only |= matches!(e, lemonteavideo_media::MediaError::Io(_));
        e.to_string()
    };
    let Some(rest) = &job.rest else {
        let order: Vec<(usize, usize)> = job.order.iter().flatten().map(|s| (0, *s)).collect();
        return remux::copy(&[src(input)], &order, output, opts, cancel, progress).map_err(why);
    };
    // 途中のファイルは出力の隣の専用のフォルダに置く (終わったら・失敗したら消す)
    let work = cut::WorkDir::beside(output).map_err(|e| tf!("途中のファイルを置けません: {e}"))?;
    let ext = output.extension().and_then(|e| e.to_str()).unwrap_or("mkv");
    let aux = work.file(&format!("rest.{ext}"));
    let mut a = rest.clone();
    match a.last_mut() {
        Some(last) if Path::new(last.as_str()) == output => *last = aux.to_string_lossy().into_owned(),
        _ => return Err(tr!("書き出す引数の並びが想定と違います").into()),
    }
    // MKV は負の時刻を持てない。CoreAudio AAC の頭 (捨てるサンプルの分だけ 0 より前) が 0 に寄せられて、音声だけ遅れるので、1 秒ずらして作って戻す
    let zero = if ext.eq_ignore_ascii_case("mkv") { 1 } else { 0 };
    if zero > 0 {
        a.splice(a.len() - 1..a.len() - 1, ["-output_ts_offset".to_string(), zero.to_string()]);
    }
    // 音声などだけを写す・変換する・映像と一緒にまとめる、のおよその割合
    const PICK: f64 = 0.35;
    const REST: f64 = 0.45;
    let picked = work.file(&format!("from.{}", twin(input)));
    let from = pick(input, &picked, &a, cancel, &mut |p| progress(p * PICK));
    let (from, a) = from.map_or((input, a), |b| (picked.as_path(), b));
    run(exe, fdk, from, &aux, &a, total, cancel, &mut |p| progress(PICK + p * (REST - PICK)))?;
    let made = remux::all_streams(&aux).map_err(&mut why)?;
    let mut left = made.iter();
    let order: Vec<(usize, usize)> = job.order.iter().filter_map(|v| v.map(|s| (0, s)).or_else(|| left.next().map(|s| (1, *s)))).collect();
    // 別に作ったものの時刻は、もう元の映像の頭に合わせてある
    remux::copy(&[src(input), remux::Input { zero: Some(zero as f64), ..src(&aux) }], &order, output, opts, cancel, &mut |p| progress(REST + p * (1.0 - REST))).map_err(why)
}

/// 元と同じ種類の入れ物の拡張子 (`remux::proven_output`)
fn twin(input: &Path) -> &'static str {
    match input.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).as_deref() {
        Some("mkv" | "webm" | "mka") => "mkv",
        Some("mp4" | "m4v") => "mp4",
        _ => "mov",
    }
}

/// 残り (音声・字幕) だけを、元から `to` に写し、それを読むように書き換えた引数を返す。ffmpeg.exe が元から読むと、HDD では映像を飛ばしながら細かく
/// 読むので遅い (音声が細かく挟まった 8K の録画で、2.9 GB を読むのに 35 秒。ここで写すと 15 秒)。`-map 0:番号` でない指定・写せない形式なら None
fn pick(input: &Path, to: &Path, args: &[String], cancel: &AtomicBool, progress: &mut dyn FnMut(f64)) -> Option<Vec<String>> {
    let maps: Vec<(usize, usize)> = args.iter().enumerate().filter(|(_, a)| *a == "-map").map(|(i, _)| Some((i + 1, args.get(i + 1)?.strip_prefix("0:")?.parse().ok()?))).collect::<Option<_>>()?;
    let i = args.iter().position(|a| a == "-i")? + 1;
    if Path::new(args.get(i)?) != input {
        return None;
    }
    let mut list: Vec<usize> = maps.iter().map(|m| m.1).collect();
    list.sort_unstable();
    list.dedup();
    let order: Vec<(usize, usize)> = list.iter().map(|s| (0, *s)).collect();
    remux::copy(&[remux::Input { path: input.to_path_buf(), ..Default::default() }], &order, to, Default::default(), cancel, progress).ok()?;
    let mut a = args.to_vec();
    a[i] = to.to_string_lossy().into_owned();
    for (at, s) in maps {
        a[at] = format!("0:{}", list.iter().position(|x| *x == s)?);
    }
    // 写したものの時刻は、元の映像の頭が 0。ffmpeg.exe が音声の頭に合わせ直さないようにする
    a.insert(i - 1, "-copyts".into());
    Some(a)
}

fn run_coreaudio(exe: &Path, input: &Path, output: &Path, args: &[String], total: f64, cancel: &AtomicBool, progress: &mut dyn FnMut(f64)) -> Result<(), String> {
    if !ca::available() {
        return Err(tr!("CoreAudio AAC が見つかりません (AAC のエンコーダーを変えてください)").into());
    }
    for bad in ["-af", "-filter:a", "-filter_complex", "-lavfi", "-ss", "-t", "-to", "-ar", "-ac"] {
        if args.iter().any(|a| a == bad) {
            return Err(tf!("CoreAudio AAC (aac_at) と {bad} は一緒に使えません (音声は -map 0:番号 で選び、加工はしないでください)"));
        }
    }
    if args.iter().filter(|a| *a == "-i").count() != 1 {
        return Err(tr!("CoreAudio AAC (aac_at) を使うときは、入力を 1 つにしてください").into());
    }
    let streams = cut::streams(input).map_err(|e| e.to_string())?;
    let slots = audio_codec_slots(args, "aac_at");
    let all = slots.contains(&None);
    // 出力のストリームの順番（-map 0:N）。音声だけ数えて、出力の音声の番号を付ける
    let maps: Vec<(usize, usize)> = args.windows(2).enumerate().filter(|(_, w)| w[0] == "-map").filter_map(|(i, w)| w[1].strip_prefix("0:").and_then(|n| n.parse().ok()).map(|n| (i + 1, n))).collect();
    if maps.is_empty() {
        return Err(tr!("CoreAudio AAC (aac_at) を使うときは、ストリームを -map 0:番号 で指定してください").into());
    }
    let mut targets = Vec::new(); // (引数の中の -map の値の位置, 入力のストリーム, 出力の音声の番号)
    let mut a_out = 0;
    for (pos, idx) in &maps {
        let s = streams.iter().find(|s| s.index == *idx).ok_or_else(|| tf!("ストリーム 0:{idx} がありません"))?;
        if s.kind == StreamKind::Audio {
            if all || slots.contains(&Some(a_out)) {
                targets.push((*pos, s.clone(), a_out));
            }
            a_out += 1;
        }
    }
    // TS・PS では、ffmpeg.exe がその回に使うトラックだけで始まりの時刻を決める。音声の取り出しと、まとめるのを別の回でするので、
    // どちらの回でも同じトラックを選んでおく (使わない分は、写すだけで捨てる)。選ばないと、映像と音声の始まりの差が消えてずれる
    let restarts = lemonteavideo_media::probe::restarts_clock(input);
    let unused = |list: &mut dyn Iterator<Item = usize>| -> Vec<String> {
        let maps: Vec<String> = list.filter(|_| restarts).flat_map(|i| ["-map".to_string(), format!("0:{i}")]).collect();
        if maps.is_empty() { maps } else { maps.into_iter().chain(["-c", "copy", "-f", "null", "-"].map(String::from)).collect() }
    };
    let steps = targets.len() as f64 + 1.0;
    let tmp_base = std::env::temp_dir().join(format!("lemonteavideo-convert-{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0)));
    let mut tmps: Vec<PathBuf> = Vec::new();
    let result = (|| {
        let mut encoded = Vec::new();
        for (k, (_, s, n)) in targets.iter().enumerate() {
            // 1. PCM (f32) に取り出す。CoreAudio AAC は 2 チャンネル・48kHz まで
            let ch = s.channels.clamp(1, 2);
            let rate = match s.sample_rate {
                r @ (8000 | 11025 | 12000 | 16000 | 22050 | 24000 | 32000 | 44100 | 48000) => r,
                _ => 48000,
            };
            let pcm = tmp_base.with_extension(format!("{k}.f32"));
            let aac = tmp_base.with_extension(format!("{k}.aac"));
            tmps.extend([pcm.clone(), aac.clone()]);
            // 生の PCM には時刻がないので、遅れて始まる分と途中の抜けを無音で埋める (埋めないと、その分だけ音が早く鳴る)
            const FILL: [&str; 2] = ["-af", crate::plan::FILL];
            let a: Vec<String> = ["-hide_banner", "-y"]
                .into_iter()
                .chain(args.iter().any(|a| a == "-copyts").then_some("-copyts"))
                .chain(["-i"])
                .map(String::from)
                .chain([input.to_string_lossy().into_owned(), "-map".into(), format!("0:{}", s.index)])
                .chain(FILL.map(String::from))
                .chain(["-ac".into(), ch.to_string(), "-ar".into(), rate.to_string(), "-f".into(), "f32le".into(), pcm.to_string_lossy().into_owned()])
                .chain(unused(&mut maps.iter().map(|m| m.1).filter(|i| *i != s.index)))
                .collect();
            let base = k as f64;
            ffmpeg(exe, &a, total, cancel, &mut |p| progress((base + p * 0.8) / steps))?;
            // 2. CoreAudio で AAC (ADTS) に
            let e = ca::encode_f32_file(&pcm, rate, ch, &ca::Settings::from_args(args, Some(*n))?, &aac, Some(cancel))?;
            let _ = std::fs::remove_file(&pcm);
            encoded.push((aac, e, rate));
        }
        // 3. 差し替えてまとめる
        let mut a: Vec<String> = args.to_vec();
        // 言語と題名は、元のストリームのものを (音声の分だけを書くと、ほかのストリームのものが写されなくなるので、全部)。音声の「既定」の印も
        let defaults = lemonteavideo_media::probe::defaults(input);
        let written: Vec<(usize, String)> = args.iter().enumerate().filter(|(i, _)| *i > 0 && args[i - 1] == "-map").map(|(i, v)| (i, v.clone())).collect();
        for (k, (i, v)) in written.iter().enumerate() {
            let Some(x) = v.strip_prefix("0:").and_then(|x| x.parse::<usize>().ok()) else { continue };
            let at = a.len() - 1;
            a.splice(at..at, [format!("-map_metadata:s:{k}"), format!("0:s:{x}")]);
            if targets.iter().any(|t| t.0 == *i) {
                let at = a.len() - 1;
                a.splice(at..at, [format!("-disposition:{k}"), if defaults.contains(&x) { "default" } else { "0" }.to_string()]);
            }
        }
        for (j, (pos, _, n)) in targets.iter().enumerate() {
            a[*pos] = format!("{}:0", j + 1);
            for key in [format!("-c:a:{n}"), format!("-codec:a:{n}")] {
                if let Some(i) = a.iter().position(|x| *x == key) {
                    a[i + 1] = "copy".into();
                }
            }
            if let Some(i) = a.iter().position(|x| *x == format!("-b:a:{n}")) {
                a.drain(i..i + 2);
            }
        }
        for key in ["-c:a", "-codec:a", "-acodec"] {
            if let Some(i) = a.iter().position(|x| x == key).filter(|i| a.get(i + 1).is_some_and(|v| v == "aac_at")) {
                a[i + 1] = "copy".into();
            }
        }
        // ffmpeg の AAC・aac_at 用の指定は外す（コピーには使わない）
        let mut i = 0;
        while i < a.len() {
            let per_stream = a[i].starts_with("-q:a:") || ca::is_aac_at_option(&a[i]);
            if (per_stream || ["-b:a", "-aac_coder", "-q:a", "-profile:a"].contains(&a[i].as_str())) && i + 1 < a.len() {
                a.drain(i..i + 2);
            } else {
                i += 1;
            }
        }
        let at = a.iter().position(|x| x == "-i").unwrap() + 2;
        let mut ins = Vec::new();
        for (aac, e, rate) in &encoded {
            ins.extend(["-itsoffset".to_string(), format!("-{:.6}", e.priming as f64 / *rate as f64), "-f".into(), "aac".into(), "-i".into(), aac.to_string_lossy().into_owned()]);
        }
        a.splice(at..at, ins);
        // MP4 / MOV / M4A は末尾をサンプル単位で切れるよう、ムービーのタイムスケールを音声に合わせる（全部同じ周波数のときだけ）
        let mp4 = output.extension().and_then(|e| e.to_str()).is_some_and(|e| ["mp4", "mov", "m4a", "m4v"].contains(&e.to_ascii_lowercase().as_str()));
        let same_rate = encoded.iter().all(|x| x.2 == encoded[0].2);
        let only_converted_audio = streams.iter().filter(|s| s.kind == StreamKind::Audio && maps.iter().any(|m| m.1 == s.index)).count() == encoded.len();
        let trim = mp4 && same_rate && only_converted_audio && encoded.iter().all(|x| x.1.samples == encoded[0].1.samples);
        if trim {
            let out = a.pop().unwrap();
            a.extend(["-movie_timescale".to_string(), encoded[0].2.to_string(), out]);
        }
        // (アプリの中で映像を作る形式では、`own_video` が同じことをする)
        if !own_video::uses(&a) {
            a.extend(unused(&mut targets.iter().map(|t| t.1.index)));
        }
        let base = targets.len() as f64;
        ffmpeg(exe, &a, total, cancel, &mut |p| progress((base + p) / steps))?;
        if trim {
            ca::trim_mp4_audio(output, encoded[0].1.samples).map_err(|e| tf!("音声の長さの調整: {e}"))?;
        }
        Ok(())
    })();
    for t in tmps {
        let _ = std::fs::remove_file(t);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> Vec<String> {
        s.split(' ').map(String::from).collect()
    }

    /// 映像を写す引数を、映像と残りに分ける。全部そのまま写すなら分けない。映像を変換する・意味の分からない引数は扱わない
    #[test]
    fn video_is_split_from_the_rest() {
        let hvc1 = vec![(0, *b"hvc1")];
        let a = v("-y -i in.mkv -map 0:0 -map 0:1 -c copy -tag:0 hvc1 -c:a:0 aac -movflags +faststart out.mp4");
        let rest = Some(v("-y -i in.mkv -map 0:1 -c copy -c:a:0 aac -movflags +faststart out.mp4"));
        for strict in [true, false] {
            assert_eq!(copy_job(&a, &[0], strict), Some(CopyJob { order: vec![Some(0), None], rest: rest.clone(), tags: hvc1.clone(), faststart: true }));
            assert_eq!(copy_job(&v("-i in.mkv -map 0:0 -c copy out.mkv"), &[0], strict), Some(CopyJob { order: vec![Some(0)], rest: None, tags: vec![], faststart: false }));
            assert_eq!(copy_job(&v("-hide_banner -y -i in.mkv -map 0:1 -map 0:0 -c copy -tag:1 hvc1 -movflags +faststart out.mov"), &[0], strict), Some(CopyJob { order: vec![Some(1), Some(0)], rest: None, tags: vec![(1, *b"hvc1")], faststart: true }));
            assert_eq!(copy_job(&v("-i in.mkv -map 0:1 -c copy out.mka"), &[0], strict), None);
            assert_eq!(copy_job(&v("-i in.mkv -map 0:0 -c copy -c:v hevc_nvenc out.mkv"), &[0], strict), None);
            assert_eq!(copy_job(&v("-i in.mkv -map 0:0 -ss 5 -c copy out.mkv"), &[0], strict), None);
        }
        // 意味の分からない引数: ふつうの大きさなら ffmpeg.exe に任せ、32K なら残りのほうに渡す
        let odd = v("-i in.mkv -map 0:0 -map 0:1 -c copy -metadata title=x out.mkv");
        assert_eq!(copy_job(&odd, &[0], true), None);
        assert_eq!(copy_job(&odd, &[0], false).unwrap().rest, Some(v("-i in.mkv -map 0:1 -c copy -metadata title=x out.mkv")));
        // 映像が 2 本あるもの
        assert_eq!(copy_job(&v("-i in.mkv -map 0:0 -map 0:1 -c copy out.mkv"), &[0, 1], true), None);
    }

    /// GPU の対応していない所を外したことも覚える (はじめの GTX 1650 は、H.265 の B フレームに対応していない)。2 回目からも、外した引数で
    #[test]
    fn what_a_gpu_cannot_do_is_remembered() {
        use crate::look::{Look, Picture};
        use crate::make::{Codec, Custom, Fix, Kind, Purpose, VideoMode, Want, decide};
        let v = Picture { codec: "h264".into(), width: 1920, height: 1080, fps: lemonteavideo_core::Rational::integer(30), pix_fmt: "yuv420p".into(), bands_known: true, ..Default::default() };
        let l = Look { streams: vec![cut::StreamInfo { kind: StreamKind::Video, codec: "h264".into(), ..Default::default() }], seconds: 60.0, bytes: 100_000_000, ext: "mp4".into(), video: Some(v) };
        let w = Want { purpose: Purpose::Custom, custom: Custom { video: VideoMode::Make(Codec::Hevc), ..Want::default().custom }, ..Default::default() };
        let Kind::Make(m) = decide(&l, &l.first_choice(), Fix::AUTO, &w, crate::plan::AacEncoder::Ffmpeg).kind else { panic!() };
        let plain = |a: &[String]| !a.windows(2).any(|w| w[0] == "-bf" && w[1] != "0") && !a.windows(2).any(|w| w[0].starts_with("-temporal") && w[1] != "0");
        let old = |e: Encoder, a: &[String]| e == Encoder::Nvenc && plain(a);
        assert_eq!(usable(&m, old), Some((Encoder::Nvenc, 1)));
        assert_eq!(usable(&m, |e, _| e == Encoder::Nvenc), Some((Encoder::Nvenc, 0)));
        let exe = Path::new("前の世代の NVENC のまね");
        FOUND.lock().unwrap().get_or_insert_default().insert(key(exe, &m), usable(&m, old));
        for _ in 0..2 {
            let (e, a) = encoder_for(exe, &m).unwrap();
            assert!(e == Encoder::Nvenc && plain(&a) && a[1] == "hevc_nvenc", "{a:?}");
        }
        assert!(first(exe, &m) == Encoder::Nvenc && plain(&likely_args(exe, &m, Encoder::Nvenc)) && plain(&command(exe, &m)), "{:?}", command(exe, &m));
        assert!(!plain(&m.video_args(Encoder::Nvenc).unwrap()));
    }

    /// 用途ごとに、実際に変換する: 大きさ・形式・長さ・音声・目次の場所。縦撮り・インターレース・比率・HDR の色・大きさの上限も
    #[test]
    fn makes_every_purpose() {
        use crate::look::look;
        use crate::make::{decide, Codec, Custom, Fix, Kind, Preset, Purpose, Size, VideoMode, Want};
        use crate::plan::{AacEncoder, AudioFormat, AudioMode};
        use lemonteavideo_media::sites::{Account, Options, Site};
        let ff = lemonteavideo_media::builder::find_ffmpeg();
        let dir = std::env::temp_dir().join(format!("ltv-convert-make-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = |n: &str| dir.join(n);
        let run = |args: &str, out: &str| {
            let mut a = v(&format!("-v error -y {args}"));
            a.push(p(out).to_string_lossy().into_owned());
            assert!(quiet(&ff).args(&a).status().unwrap().success(), "{out}");
        };
        let pic = |s: &str| format!("-f lavfi -i testsrc2={s}");
        let tone = "-f lavfi -i sine=r=48000:d=3";
        run(&format!("{} {tone} -c:v mpeg4 -q:v 3 -bf 2 -c:a pcm_s16le", pic("s=1280x720:r=60:d=3")), "a.mov");
        run(&format!("{} {tone} -c:v mpeg2video -q:v 3 -c:a aac", pic("s=640x360:r=30:d=3")), "flat.mp4");
        run(&format!("-display_rotation 90 -i {} -c copy", p("flat.mp4").display()), "turned.mp4");
        // 2 つのコマを 1 本おきに組んだインターレース。画素は横長 (idet が、細かい模様の testsrc2 では解除したあとも縞と言うので、別の絵)
        run("-f lavfi -i mandelbrot=s=720x480:r=60000/1001 -t 3 -vf separatefields,select='eq(mod(n\\,4)\\,0)+eq(mod(n\\,4)\\,3)',weave=first_field=top,fps=30000/1001,setfield=tff,setsar=32/27 -c:v mpeg2video -flags +ilme+ildct -b:v 9M", "old.mpg");
        // PQ の信号の値が 0x887c70 の一色 (SDR の色域に入る色)
        run("-f lavfi -i color=c=0x887c70:s=640x360:r=30:d=1,format=rgb24 -vf scale=out_color_matrix=bt2020:out_range=tv,format=yuv420p10le,setparams=color_primaries=bt2020:color_trc=smpte2084:colorspace=bt2020nc -c:v ffv1", "hdr.mkv");
        // 曲線の印だけがある HDR (行列・原色の印がない)
        run("-f lavfi -i color=c=0x887c70:s=640x360:r=30:d=1,format=rgb24 -vf scale=out_color_matrix=bt2020:out_range=tv,format=yuv420p10le,setparams=color_primaries=unknown:color_trc=smpte2084:colorspace=unknown -c:v ffv1", "hdr_half.mkv");
        // 音声が、映像より前に入っているファイル
        // (testsrc2 は、細かい模様がインターレースと間違えられる)
        run(&format!("-f lavfi -i mandelbrot=s=640x360:r=30 {tone} -map 1 -map 0 -t 3 -c:v wmv2 -b:v 2M -c:a wmav2"), "first.wmv");
        // 字幕のある動画
        std::fs::write(p("s.srt"), "1\n00:00:00,500 --> 00:00:02,000\nこんにちは\n").unwrap();
        run(&format!("-i {} -i {} -map 0 -map 1 -c copy -c:s srt", p("flat.mp4").display(), p("s.srt").display()), "subs.mkv");
        run(&format!("-i {} -i {} -map 0 -map 1 -c copy -c:s mov_text", p("flat.mp4").display(), p("s.srt").display()), "subs.mp4");
        // 5.1 (AC-3) の音声
        run(&format!("{} -f lavfi -i anoisesrc=r=48000:d=3:a=0.1,aformat=channel_layouts=mono,asplit=6[a][b][c][d][e][f];[a][b][c][d][e][f]amerge=6,aformat=channel_layouts=5.1(side) -c:v mpeg4 -q:v 5 -c:a ac3 -b:a 448k", pic("s=640x360:r=60:d=3")), "surround.mkv");
        run("-f lavfi -i nullsrc=s=640x360:r=30:d=8,geq=random(1)*255:128:128 -c:v mpeg2video -q:v 2", "noise.mp4");
        let fix = Fix::AUTO;
        let aac = if ca::available() { AacEncoder::CoreAudio } else { AacEncoder::Ffmpeg };
        let base = Want { purpose: Purpose::Any, ..Default::default() };
        let custom = |ext: &str, codec, audio| Want { purpose: Purpose::Custom, custom: Custom { container: crate::plan::VIDEO_FORMATS.iter().position(|f| f.ext == ext).unwrap(), video: VideoMode::Make(codec), audio, size: Size::Original, video_args: None, audio_args: None }, ..base };
        let site = |site, account| Want { purpose: Purpose::Site, site: Options { site, account, ..Default::default() }, ..base };
        // (名前, することと、できあがりの大きさ・形式・コマの数・音声)
        for (name, w, size, codec, frames, sound) in [
            ("a.mov", base, (1280, 720), "h264", 180, Some("aac")),
            ("a.mov", Want { any_size: Size::P720, no_audio: true, ..base }, (1280, 720), "h264", 180, None),
            ("a.mov", Want { purpose: Purpose::Web, ..base }, (1280, 720), "av1", 180, Some("opus")),
            ("a.mov", Want { any_size: Size::P240, ..base }, (426, 240), "h264", 180, Some("aac")),
            ("a.mov", Want { any_preset: Preset::Mpg, ..base }, (352, 198), "mpeg1video", 90, Some("mp2")),
            ("surround.mkv", Want { any_preset: Preset::Mpg, ..base }, (352, 198), "mpeg1video", 90, Some("mp2")),
            ("old.mpg", Want { any_preset: Preset::Mpg, ..base }, (352, 198), "mpeg1video", 90, None),
            ("a.mov", Want { any_preset: Preset::Avi, ..base }, (720, 400), "mpeg4", 90, Some("mp3")),
            ("surround.mkv", Want { any_preset: Preset::Avi, ..base }, (624, 352), "mpeg4", 90, Some("mp3")),
            ("old.mpg", Want { any_preset: Preset::Avi, ..base }, (720, 400), "mpeg4", 90, None),
            ("noise.mp4", Want { any_preset: Preset::Avi, ..base }, (624, 352), "mpeg4", 240, None),
            ("a.mov", Want { any_preset: Preset::Vp8, ..base }, (1280, 720), "vp8", 180, Some("vorbis")),
            ("surround.mkv", Want { any_preset: Preset::Vp8, any_size: Size::P240, ..base }, (426, 240), "vp8", 180, Some("vorbis")),
            ("noise.mp4", Want { any_preset: Preset::Vp8, limits: [Some(1); 4], ..base }, (0, 0), "vp8", 0, None),
            ("a.mov", Want { purpose: Purpose::Web, web_size: Size::P240, ..base }, (426, 240), "av1", 180, Some("opus")),
            ("a.mov", Want { purpose: Purpose::Web, web_preset: Preset::Vp9, ..base }, (1280, 720), "vp9", 180, Some("opus")),
            ("a.mov", Want { purpose: Purpose::Web, web_preset: Preset::Vp9, vp9_cpu: true, web_size: Size::P360, ..base }, (640, 360), "vp9", 180, Some("opus")),
            ("noise.mp4", Want { purpose: Purpose::Web, web_preset: Preset::Vp9, limits: [Some(1); 4], ..base }, (0, 0), "vp9", 0, None),
            ("a.mov", site(Site::Niconico, Account::Free), (1280, 720), "hevc", 180, Some("pcm_s16le")),
            ("turned.mp4", base, (360, 640), "h264", 90, Some("aac")),
            ("old.mpg", base, (854, 480), "h264", 180, None),
            ("a.mov", Want { any_size: Size::Original, fps: [None, Some(lemonteavideo_core::Rational::integer(30)), None, None], ..base }, (1280, 720), "h264", 90, Some("aac")),
            ("surround.mkv", base, (640, 360), "h264", 180, Some("aac")),
            ("surround.mkv", Want { purpose: Purpose::Web, ..base }, (640, 360), "av1", 180, Some("opus")),
            ("surround.mkv", Want { limits: [Some(1); 4], ..base }, (0, 0), "h264", 0, Some("aac")),
            // カスタム: コンテナとコーデックの組み合わせ・字幕
            ("a.mov", custom("mp4", Codec::Hevc, AudioMode::Keep), (1280, 720), "hevc", 180, Some("aac")),
            ("a.mov", custom("mov", Codec::H264, AudioMode::Keep), (1280, 720), "h264", 180, Some("pcm_s16le")),
            ("a.mov", custom("mp4", Codec::Av1, AudioMode::Keep), (1280, 720), "av1", 180, Some("aac")),
            ("first.wmv", custom("mp4", Codec::Hevc, AudioMode::Keep), (640, 360), "hevc", 90, Some("aac")),
            ("first.wmv", custom("mov", Codec::Hevc, AudioMode::Keep), (640, 360), "hevc", 90, Some("aac")),
            ("a.mov", custom("mkv", Codec::Av1, AudioMode::Convert(AudioFormat::Flac)), (1280, 720), "av1", 180, Some("flac")),
            ("a.mov", custom("webm", Codec::Av1, AudioMode::Convert(AudioFormat::Opus)), (1280, 720), "av1", 180, Some("opus")),
            ("subs.mkv", custom("mkv", Codec::Hevc, AudioMode::Convert(AudioFormat::Aac)), (640, 360), "hevc", 90, Some("aac")),
            ("subs.mp4", custom("mp4", Codec::Hevc, AudioMode::Convert(AudioFormat::Aac)), (640, 360), "hevc", 90, Some("aac")),
            ("subs.mp4", custom("mp4", Codec::Av1, AudioMode::Convert(AudioFormat::Aac)), (640, 360), "av1", 90, Some("aac")),
            ("hdr.mkv", base, (640, 360), "h264", 30, None),
            ("hdr_half.mkv", base, (640, 360), "h264", 30, None),
            ("noise.mp4", Want { limits: [Some(1); 4], ..base }, (0, 0), "h264", 0, None),
            ("noise.mp4", Want { purpose: Purpose::Web, limits: [Some(1); 4], ..base }, (0, 0), "av1", 0, None),
            ("noise.mp4", Want { limits: [Some(1); 4], ..custom("mp4", Codec::Hevc, AudioMode::Keep) }, (0, 0), "hevc", 0, None),
        ] {
            let l = look(&p(name)).unwrap();
            let keep: Vec<bool> = l.first_choice().into_iter().zip(&l.streams).map(|(k, s)| k || s.kind == StreamKind::Subtitle).collect();
            let d = decide(&l, &keep, fix, &w, aac);
            let Kind::Make(m) = &d.kind else { panic!("{name}: {:?} {:?}", d.kind, d.plan.refused) };
            let out = p(&format!("out_{name}_{}.{}", w.purpose.id(), m.ext));
            let mut shown = Vec::new();
            let t = std::time::Instant::now();
            let r = make(&ff, None, &p(name), &out, m, &AtomicBool::new(false), &mut |x| shown.push(x)).unwrap_or_else(|e| panic!("{name} {w:?}: {e}"));
            let i = lemonteavideo_media::probe::probe(&out).unwrap();
            let o = i.video.clone().unwrap();
            println!("{name} → {}: {}x{} {} ({}) {:.1} 秒、{} バイト", w.purpose.id(), o.width, o.height, o.codec, r.encoder, t.elapsed().as_secs_f64(), std::fs::metadata(&out).unwrap().len());
            assert_eq!(o.codec, codec, "{name}");
            // 進み具合は戻らず、作り直した回数を足したもので終わる (上限を超えるかは、使えるエンコーダーによる)
            assert!(shown.last() == Some(&(r.redone as f64 + 1.0)) && shown.windows(2).all(|s| s[1] >= s[0]), "{name}: {shown:?}");
            assert_eq!(round_of(*shown.last().unwrap()), (r.redone as usize, 1.0));
            assert_eq!(cut::streams(&out).unwrap().iter().find(|s| s.kind == StreamKind::Audio).map(|s| s.codec.clone()).as_deref(), sound, "{name}");
            if name.starts_with("subs.") {
                assert_eq!(cut::streams(&out).unwrap().iter().filter(|s| s.kind == StreamKind::Subtitle).count(), 1, "字幕");
            }
            if name == "surround.mkv" {
                // 広く再生できるようにステレオに。web の WebM は 5.1 のまま
                let ch = if m.ext == "webm" && m.codec != Codec::Vp8 { 6 } else { 2 };
                assert_eq!(cut::streams(&out).unwrap().iter().find(|s| s.kind == StreamKind::Audio).map(|s| s.channels), Some(ch), "{name} {}", m.ext);
            }
            assert_eq!(lemonteavideo_media::probe::picture_flags(&out, o.stream_index as usize).unwrap(), Default::default(), "{name}: 回す情報が残った");
            assert!(o.sample_aspect.is_none() && if matches!(m.codec, Codec::Mpeg1 | Codec::Mpeg4) { o.color_space.is_none() } else if m.codec == Codec::H264 { o.color_space == Some(lemonteavideo_core::ColorSpace::Bt709) } else { o.color_space.is_some() }, "{name}: {o:?}");
            // 色の印が全部書かれている
            let tags = quiet(&ff).args(["-hide_banner", "-i"]).arg(&out).output().unwrap().stderr;
            let tags = String::from_utf8_lossy(&tags).lines().find(|l| l.contains("Video:")).unwrap_or_default().to_string();
            assert!(!tags.contains("unknown/") && !tags.contains("/unknown"), "{name}: {tags}");
            // VP9 は、映像の中にも (入れ物だけだと、読むソフトによっては色がずれる)
            if codec == "vp9" {
                let info = quiet(&ff).args(["-hide_banner", "-i"]).arg(&out).args(["-frames:v", "1", "-vf", "showinfo", "-f", "null", "-"]).output().unwrap().stderr;
                let info = String::from_utf8_lossy(&info).lines().find(|l| l.contains("color_space:")).unwrap_or_default().to_string();
                assert!(info.contains("color_space:") && !info.contains("color_space:unknown"), "{name} ({}): 映像の中に色の情報がない: {info}", r.encoder);
            }
            if matches!(m.ext, "mp4" | "mov") {
                let b = std::fs::read(&out).unwrap();
                let at = |k: &[u8]| b.windows(4).position(|w| w == k).unwrap();
                assert!(at(b"moov") < at(b"mdat"), "{name}: 目次が先頭にない");
            }
            if size == (0, 0) {
                assert!(std::fs::metadata(&out).unwrap().len() <= 1_000_000 && i.duration.as_f64() > l.seconds - 0.1);
                continue;
            }
            assert_eq!((o.width, o.height), size, "{name}");
            // コマの数・長さは元のまま (インターレースは倍)
            let n = quiet(&ff).args(["-v", "error", "-i"]).arg(&out).args(["-map", "0:v", "-fps_mode", "passthrough", "-f", "framecrc", "-"]).output().unwrap();
            let n = String::from_utf8_lossy(&n.stdout).lines().filter(|l| l.starts_with("0,")).count() as i32;
            assert!((n - frames).abs() <= 2, "{name}: {n} コマ ({frames} のはず)");
            if name == "old.mpg" {
                let d = lemonteavideo_media::source_fx::detect(&out, 60, true).unwrap();
                assert!(l.video.as_ref().unwrap().interlaced() && !d.interlaced() && !d.idet_suggests(), "縞が残っている: {d:?}");
            }
            if name.starts_with("hdr") {
                let c = quiet(&ff).args(["-v", "error", "-i"]).arg(&out).args(["-frames:v", "1", "-vf", "scale=in_color_matrix=bt709:in_range=tv,format=rgb24", "-f", "rawvideo", "-"]).output().unwrap().stdout;
                let at = 3 * (180 * 640 + 320);
                let want = lemonteavideo_media::tone::hdr_to_sdr(lemonteavideo_media::still::Trc::Pq, [0x88, 0x7c, 0x70].map(|x| x as f64 / 255.0)).map(|x| x * 255.0);
                println!("HDR の色: {:?} (計算では {want:.0?})", &c[at..at + 3]);
                assert!((0..3).all(|k| (c[at + k] as f64 - want[k]).abs() < 4.0));
            }
        }
        // 中止: 途中のファイルを残さない
        let l = look(&p("a.mov")).unwrap();
        let Kind::Make(m) = decide(&l, &l.first_choice(), fix, &base, aac).kind else { panic!() };
        assert!(make(&ff, None, &p("a.mov"), &p("stop.mp4"), &m, &AtomicBool::new(true), &mut |_| {}).is_err() && !p("stop.mp4").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// VR の動画のメタデータ: どの用途・入れ物でも、元のメタデータが残り、選んだものが付く (画面と同じ順に、作ってからメタデータを付ける)
    #[test]
    fn keeps_and_adds_vr_marks() {
        use crate::look::look;
        use crate::make::{decide, Codec, Custom, Fix, Kind, Preset, Purpose, VideoMode, Want};
        use crate::plan::{AacEncoder, AudioFormat, AudioMode, VIDEO_FORMATS};
        use lemonteavideo_media::vr;
        let ff = lemonteavideo_media::builder::find_ffmpeg();
        let dir = std::env::temp_dir().join(format!("ltv-convert-vr-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // 録画ソフトの MKV (H.264 + PCM。メタデータなし) と、それにメタデータを付けた MOV
        let plain = dir.join("plain.mkv");
        let mut a = v(&lemonteavideo_core::testsupport::args_here("-v error -y -f lavfi -i testsrc2=s=640x320:r=30:d=2 -f lavfi -i sine=440:r=48000:d=2 -c:v libopenh264 -g 15 -pix_fmt yuv420p -c:a pcm_s16le"));
        a.push(plain.to_string_lossy().into_owned());
        assert!(quiet(&ff).args(&a).status().unwrap().success());
        let marked = dir.join("marked.mov");
        remux::copy(&[remux::Input { path: plain.clone(), ..Default::default() }], &[(0, 0), (0, 1)], &marked, remux::Options { vr: Some(Vr::HalfLeftRight), ..Default::default() }, &AtomicBool::new(false), &mut |_| {}).unwrap();
        let at = |e: &str| VIDEO_FORMATS.iter().position(|f| f.ext == e).unwrap();
        let remux = |e: &str, audio| Want { purpose: Purpose::Remux, container: at(e), audio, ..Default::default() };
        let make = |e: &str, video| Want { purpose: Purpose::Custom, keep: false, custom: Custom { container: at(e), video, audio: AudioMode::Convert(AudioFormat::Aac), ..Want::default().custom }, ..Default::default() };
        // 立体のメタデータが、映像の中にもあるもの (ffmpeg に任せて作ると、そうなる。そのままでは ffmpeg で読めない)
        let twice = dir.join("twice.mkv");
        assert!(quiet(&ff).args(["-v", "error", "-y", "-i"]).arg(&marked).args(["-c:v", "mpeg2video", "-q:v", "3", "-c:a", "copy"]).arg(&twice).status().unwrap().success());
        assert!(look(&twice).unwrap().video.unwrap().stereo_twice.is_some());
        let wants = [
            remux("mp4", AudioMode::Convert(AudioFormat::Aac)),
            remux("mov", AudioMode::Keep),
            remux("mkv", AudioMode::Keep),
            Want { purpose: Purpose::Web, ..Default::default() },
            Want { purpose: Purpose::Any, any_preset: Preset::Mp4, keep: false, ..Default::default() },
            Want { purpose: Purpose::Site, ..Default::default() },
            make("mkv", VideoMode::Make(Codec::Hevc)),
            make("mov", VideoMode::Raw("prores_ks")),
            make("mkv", VideoMode::Make(Codec::H262)),
            make("mkv", VideoMode::Raw("mpeg2video")),
        ];
        for (i, w) in wants.into_iter().enumerate() {
            for (src, now) in [(&plain, Vr::Flat), (&marked, Vr::HalfLeftRight), (&twice, Vr::HalfLeftRight)] {
                // MPEG-2 は、写せないコンテナがある
                if src == &twice && w.purpose == Purpose::Remux {
                    continue;
                }
                for vr in [None, Some(Vr::Full), Some(Vr::Flat)] {
                    let l = look(src).unwrap();
                    assert_eq!(l.video.as_ref().unwrap().vr, now);
                    let w = Want { vr, ..w };
                    let d = decide(&l, &l.first_choice(), Fix::AUTO, &w, AacEncoder::Ffmpeg);
                    let what = format!("{i} {} {vr:?} {:?}", src.extension().unwrap().to_string_lossy(), d.kind);
                    let go = AtomicBool::new(false);
                    let ext = d.plan.outputs.first().map(|o| o.ext.clone()).unwrap_or_default();
                    let out = dir.join(format!("out.{ext}"));
                    match &d.kind {
                        Kind::Ready(_) => continue,
                        Kind::Make(m) => super::make(&ff, None, src, &out, m, &go, &mut |_| {}).map(|_| ()).unwrap(),
                        Kind::Copy | Kind::Raw(..) => run_marked(&ff, None, src, &out, &plan::fill(&d.plan.outputs[0].args, src, &out), 2.0, d.vr, &go, &mut |_| {}).unwrap_or_else(|e| panic!("{what}: {e}")),
                        Kind::Refused => panic!("{what}: {:?}", d.plan.refused),
                    }
                    finish_vr(&out, d.vr, &go).unwrap();
                    let want = vr.unwrap_or(now);
                    assert_eq!(vr::of(&out, &remux::all_streams(&out).unwrap()).unwrap_or_default(), want, "{what}");
                    // 音声が残り、終わりまで読める
                    let s = cut::streams(&out).unwrap();
                    assert!(s.iter().any(|s| s.kind == StreamKind::Audio), "{what}: {s:?}");
                    let log = quiet(&ff).args(["-v", "error", "-i"]).arg(&out).args(["-f", "null", "-"]).output().unwrap().stderr;
                    assert!(log.is_empty(), "{what}: {}", String::from_utf8_lossy(&log));
                }
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// VR でない 3D の動画: 左右・上下のメタデータがどこにあっても、作り直した動画では 1 か所だけになって、ffmpeg で読める。
    /// (同梱の ffmpeg で、映像の中にも書くエンコーダーは MPEG-2 だけ。x264 の入った ffmpeg では、x264 も)
    #[test]
    fn flat_3d_keeps_one_mark() {
        use crate::look::look;
        use crate::make::{decide, Codec, Custom, Fix, Kind, Purpose, VideoMode, Want};
        use crate::plan::{AacEncoder, AudioFormat, AudioMode, VIDEO_FORMATS};
        let ff = lemonteavideo_media::builder::find_ffmpeg();
        let dir = std::env::temp_dir().join(format!("ltv-convert-3d-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let run_ff = |args: &str, name: &str| {
            let out = dir.join(name);
            let o = quiet(&ff).args(["-v", "error", "-y"]).args(args.split(' ')).arg(&out).output().unwrap();
            assert!(o.status.success(), "{name}: {}", String::from_utf8_lossy(&o.stderr));
            out
        };
        // コンテナだけ・両方・映像の中だけ
        let plain = run_ff("-f lavfi -i testsrc2=s=320x160:r=25:d=1 -f lavfi -i sine=440:r=48000:d=1 -c:v mpeg4 -q:v 3 -g 10 -c:a mp2", "plain.mkv");
        let boxed = run_ff(&format!("-i {} -c copy -metadata:s:v:0 stereo_mode=left_right", plain.display()), "box.mkv");
        let twice = run_ff(&format!("-i {} -c:v mpeg2video -q:v 3 -c:a copy", boxed.display()), "twice.mkv");
        let inside = run_ff(&format!("-bsf:0 filter_units=remove_types=178 -i {} -c:v mpeg2video -q:v 3 -c:a copy", twice.display()), "inside.mpg");
        let flags = |p: &Path| lemonteavideo_media::probe::picture_flags(p, 0).unwrap();
        assert_eq!([&boxed, &twice, &inside].map(|p| (flags(p).stereo, flags(p).stereo_twice.is_some())), [(true, false), (true, true), (true, false)]);
        let custom = |ext: &str, video| Want { purpose: Purpose::Custom, keep: false, custom: Custom { container: VIDEO_FORMATS.iter().position(|f| f.ext == ext).unwrap(), video, audio: AudioMode::Keep, ..Want::default().custom }, ..Default::default() };
        let mut wants = vec![custom("mkv", VideoMode::Make(Codec::H262)), custom("mkv", VideoMode::Raw("mpeg2video")), custom("mp4", VideoMode::Raw("mpeg2video")), custom("mpg", VideoMode::Make(Codec::H262)), Want { purpose: Purpose::Web, ..Default::default() }];
        // 映像を先に作ってから、元の音声とまとめるもの (AVI と WMV には、立体のメタデータを書く所がない)
        wants.extend([custom("avi", VideoMode::Make(Codec::Cinepak)), custom("wmv", VideoMode::Make(Codec::Wmv))]);
        if lemonteavideo_core::testsupport::encoder_here("libopenh264") == "libx264" {
            wants.extend(["mkv", "mov", "mp4"].map(|e| custom(e, VideoMode::Raw("libx264"))));
        }
        for src in [&boxed, &twice, &inside] {
            // 途中のファイルを通って、音声をあとから付けるもの (HDD に作るときは、付け方が違う。それも試すときは、TEMP を HDD に)
            for ext in ["mkv", "mov"].into_iter().filter(|_| ca::available()) {
                let mut w = custom(ext, VideoMode::Make(Codec::H264));
                w.custom.audio = AudioMode::Convert(AudioFormat::Aac);
                let l = look(src).unwrap();
                let Kind::Make(m) = decide(&l, &l.first_choice(), Fix::AUTO, &w, AacEncoder::CoreAudio).kind else { panic!("{ext}") };
                let (out, go) = (dir.join(format!("out.{ext}")), AtomicBool::new(false));
                make_once(&ff, None, src, &out, &m, &v("-c:v mpeg2video -q:v 3"), Decode::Cpu, None, &go, &mut |_| {}).unwrap();
                let f = flags(&out);
                assert_eq!((f.stereo, f.stereo_twice), (true, None), "{} → {ext}", src.display());
            }
            for w in &wants {
                for vr in [None, Some(Vr::HalfLeftRight)] {
                    let w = Want { vr, ..*w };
                    let l = look(src).unwrap();
                    let d = decide(&l, &l.first_choice(), Fix::AUTO, &w, AacEncoder::Ffmpeg);
                    let o = &d.plan.outputs[0];
                    let ext = o.ext.clone();
                    let out = dir.join(format!("out.{ext}"));
                    let what = format!("{} → {ext} {vr:?} {:?}", src.file_name().unwrap().to_string_lossy(), o.args);
                    let go = AtomicBool::new(false);
                    match &d.kind {
                        Kind::Make(m) => super::make(&ff, None, src, &out, m, &go, &mut |_| {}).map(|_| ()),
                        _ => run(&ff, None, src, &out, &plan::fill(&o.args, src, &out), 1.0, &go, &mut |_| {}),
                    }
                    .and_then(|_| finish_vr(&out, d.vr, &go))
                    .unwrap_or_else(|e| panic!("{what}: {e}"));
                    // 3D であることは残り、そのまま ffmpeg で読める
                    let f = flags(&out);
                    assert_eq!((f.stereo, f.stereo_twice), (!matches!(ext.as_str(), "avi" | "wmv"), None), "{what}");
                    let o = quiet(&ff).args(["-v", "error", "-i"]).arg(&out).args(["-map", "0:v", "-fps_mode", "passthrough", "-f", "framecrc", "-"]).output().unwrap();
                    assert!(o.stderr.is_empty(), "{what}: {}", String::from_utf8_lossy(&o.stderr));
                    assert_eq!(String::from_utf8_lossy(&o.stdout).lines().filter(|l| !l.starts_with('#')).count(), 25, "{what}");
                }
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// カスタムで、ffmpeg のエンコーダーと引数を自分で決めたもの: 選んだとおりの形式・引数で作る。大きさ・コマの数・レターボックスの直しも効く
    #[test]
    fn makes_with_any_encoder() {
        use crate::look::look;
        use crate::make::{decide, standard_video, Codec, Custom, Fix, Kind, Purpose, Size, VideoMode, Want};
        use crate::plan::{AacEncoder, AudioFormat, AudioMode, VIDEO_FORMATS};
        let ff = lemonteavideo_media::builder::find_ffmpeg();
        let dir = std::env::temp_dir().join(format!("ltv-convert-raw-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("a.mov");
        let mut a = v("-v error -y -f lavfi -i mandelbrot=s=1280x536:r=60:start_scale=2:end_scale=0.01 -f lavfi -i sine=440:r=48000 -t 2 -vf pad=1280:720:0:92 -c:v mpeg4 -q:v 3 -g 30 -pix_fmt yuv420p -c:a pcm_s16le");
        a.push(src.to_string_lossy().into_owned());
        assert!(quiet(&ff).args(&a).status().unwrap().success());
        let l = look(&src).unwrap().with_bands(&src);
        let custom = |ext: &str, video, audio| Custom { container: VIDEO_FORMATS.iter().position(|f| f.ext == ext).unwrap(), video, audio, size: Size::Original, video_args: None, audio_args: None };
        let raw = VideoMode::Raw;
        let list = [
            (Custom { video_args: Some("-profile:v 3"), ..custom("mov", raw("prores_ks"), AudioMode::Keep) }, "prores", "pcm_s16le", (1280, 536)),
            (Custom { size: Size::P480, audio_args: Some("-b:a 96k"), ..custom("mkv", raw("ffv1"), AudioMode::Raw("libopus")) }, "ffv1", "opus", (854, 358)),
            (Custom { audio_args: Some("-compression_level 5"), ..custom("mkv", raw("libsvtav1"), AudioMode::Convert(AudioFormat::Flac)) }, "av1", "flac", (1280, 536)),
            // いつもの形式の引数だけを変える
            (Custom { video_args: Some("-b:v 900k -g 30"), ..custom("mp4", VideoMode::Make(Codec::H264), AudioMode::Convert(AudioFormat::Aac)) }, "h264", "aac", (1280, 536)),
        ];
        for (i, (c, codec, sound, size)) in list.into_iter().enumerate() {
            let w = Want { purpose: Purpose::Custom, custom: c, ..Default::default() };
            let d = decide(&l, &l.first_choice(), Fix::AUTO, &w, AacEncoder::Ffmpeg);
            let o = &d.plan.outputs[0];
            let out = dir.join(format!("out{i}.{}", o.ext));
            let stop = AtomicBool::new(false);
            match &d.kind {
                Kind::Make(m) => {
                    assert!(o.args.windows(4).any(|x| x == ["-b:v", "900k", "-g", "30"]) && !o.args.contains(&"-cq".to_string()), "{:?}", o.args);
                    make(&ff, None, &src, &out, m, &stop, &mut |_| {}).unwrap();
                }
                Kind::Raw(..) => run(&ff, None, &src, &out, &plan::fill(&o.args, &src, &out), 2.0, &stop, &mut |_| {}).unwrap_or_else(|e| panic!("{codec}: {e}\n{:?}", o.args)),
                k => panic!("{k:?} {:?}", d.plan.refused),
            }
            assert!(!o.args.contains(&"hvc1".to_string()), "{:?}", o.args);
            let s = cut::streams(&out).unwrap();
            let p = lemonteavideo_media::probe::probe(&out).unwrap().video.unwrap();
            println!("{} → {} {}x{} {:?}", w.custom.video.label(), p.codec, p.width, p.height, d.notes);
            assert_eq!((p.codec.as_str(), (p.width, p.height), s.iter().find(|s| s.kind == StreamKind::Audio).map(|s| s.codec.as_str())), (codec, size, Some(sound)));
        }
        // 標準の引数: ファイルがなくても出る。GPU で作れない形式・ffmpeg の名前で選んだものも
        let args = |video| standard_video(None, &Want { custom: custom("mkv", video, AudioMode::Keep), ..Default::default() }, |m| m.likely_encoder());
        let (hevc, x264) = (args(VideoMode::Make(Codec::Hevc)).unwrap(), args(raw("libx264")).unwrap());
        assert!(hevc.0 == "hevc_nvenc" && hevc.1.contains("-qp 23") && x264.0 == "libx264" && !x264.1.is_empty(), "{hevc:?} {x264:?}");
        assert!(args(raw("prores_ks")).is_some_and(|a| a.1.is_empty()) && args(VideoMode::Keep).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 点検 (2026-12-28) で見つかったもの: コマの間隔が不ぞろいな録画は、画面に出した数のコマになる。AVI の B フレームは、写しても順番どおり。
    /// 途中の抜けた音声は、MOV の PCM にしても同じ時刻に鳴る。抜けのある録画を、マルチパスで MPG にできる
    #[test]
    fn keeps_frames_and_sound_in_place() {
        use crate::look::look;
        use crate::make::{decide, Codec, Custom, Fix, Kind, Purpose, Size, VideoMode, Want};
        use crate::plan::{AacEncoder, AudioFormat, AudioMode, VIDEO_FORMATS};
        let ff = lemonteavideo_media::builder::find_ffmpeg();
        let dir = std::env::temp_dir().join(format!("ltv-convert-place-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mk = |name: &str, args: &str| {
            let p = dir.join(name);
            let mut a = v(args);
            a.push(p.to_string_lossy().into_owned());
            assert!(quiet(&ff).args(&a).status().unwrap().success(), "{name}");
            p
        };
        // はじめの 2 秒は 1 秒に 3 コマ、あとは 60 コマで、間隔が揺れる。音声は 1〜2 秒が抜けていて、3 秒に鳴る
        let uneven = mk("uneven.mp4", "-v error -y -f lavfi -i testsrc2=s=320x180:r=60:d=4 -f lavfi -i aevalsrc=if(between(t\\,3\\,3.1)\\,sin(6283*t)\\,0):s=48000:d=4 -vf settb=1/1000,select=if(lt(t\\,2)\\,not(mod(n\\,20))\\,1),setpts=(PTS*TB+0.003*random(0))/TB -af aselect=not(between(t\\,1\\,2)) -fps_mode passthrough -c:v mpeg4 -q:v 3 -c:a flac -strict -2");
        let avi = mk("b.avi", "-v error -y -f lavfi -i testsrc2=s=320x180:r=30:d=3 -c:v mpeg4 -bf 2 -q:v 3 -g 30");
        let run_it = |src: &Path, w: Want, name: &str| {
            let l = look(src).unwrap();
            let d = decide(&l, &l.first_choice(), Fix::AUTO, &w, AacEncoder::Ffmpeg);
            let o = &d.plan.outputs[0];
            let out = dir.join(format!("{name}.{}", o.ext));
            let stop = AtomicBool::new(false);
            match &d.kind {
                Kind::Make(m) => drop(make(&ff, None, src, &out, m, &stop, &mut |_| {}).unwrap_or_else(|e| panic!("{name}: {e}"))),
                Kind::Copy | Kind::Raw(..) => run_marked(&ff, None, src, &out, &plan::fill(&o.args, src, &out), 4.0, d.vr, &stop, &mut |_| {}).unwrap_or_else(|e| panic!("{name}: {e}")),
                k => panic!("{name}: {k:?} {:?}", d.plan.refused),
            }
            out
        };
        let custom = |ext: &str, video, audio| Want {
            purpose: Purpose::Custom,
            custom: Custom { container: VIDEO_FORMATS.iter().position(|f| f.ext == ext).unwrap(), video, audio, size: Size::Original, video_args: None, audio_args: None },
            ..Default::default()
        };
        let frames = |p: &Path| {
            let o = quiet(&ff.with_file_name(lemonteavideo_media::ffmpeg_exe::PROBE_EXE)).args(["-v", "error", "-select_streams", "v:0", "-show_entries", "packet=pts_time", "-of", "csv=p=0"]).arg(p).output().unwrap();
            String::from_utf8_lossy(&o.stdout).lines().map(|l| l.trim_end_matches(',').parse().unwrap_or(f64::NAN)).collect::<Vec<f64>>()
        };
        assert!(lemonteavideo_media::probe::probe(&uneven).unwrap().video.unwrap().vfr_suspected);
        // 動く所に足りる 60 コマで、4 秒分
        let out = run_it(&uneven, Want { keep: false, ..custom("mov", VideoMode::Make(Codec::Mpeg4), AudioMode::Convert(AudioFormat::Wav)) }, "even");
        let n = frames(&out).len();
        assert!((230..=245).contains(&n), "{n} コマ");
        // 音は 3 秒に
        let pcm = quiet(&ff).args(["-v", "error", "-i"]).arg(&out).args(["-f", "f32le", "-ac", "1", "-ar", "48000", "-"]).output().unwrap().stdout;
        let first = pcm.as_chunks::<4>().0.iter().position(|b| f32::from_le_bytes(*b).abs() > 0.2).unwrap() as f64 / 48000.0;
        assert!((first - 3.0).abs() < 0.03, "音が {first} 秒に鳴る");
        // マルチパスで MPG に
        run_it(&uneven, Want { multipass: true, ..custom("mpg", VideoMode::Make(Codec::H262), AudioMode::Convert(AudioFormat::Mp2)) }, "passes");
        // AVI を写す
        for ext in ["mkv", "mov", "mp4"] {
            let f = frames(&run_it(&avi, custom(ext, VideoMode::Keep, AudioMode::Keep), &format!("copy-{ext}")));
            let mut sorted = f.clone();
            sorted.sort_by(|a, b| a.total_cmp(b));
            let steps: Vec<f64> = sorted.windows(2).map(|w| w[1] - w[0]).collect();
            assert!(f.len() == 90 && steps.iter().all(|s| (s - 1.0 / 30.0).abs() < 0.002), "{ext}: {:?}", &f[..12]);
            // 表示の順に復号しても、絵が後戻りしない (時刻の順と、コマの並べ替えが合っている)
            let d = quiet(&ff).args(["-v", "error", "-i"]).arg(dir.join(format!("copy-{ext}.{ext}"))).args(["-fps_mode", "passthrough", "-f", "framemd5", "-"]).output().unwrap();
            let src = quiet(&ff).args(["-v", "error", "-i"]).arg(&avi).args(["-fps_mode", "passthrough", "-f", "framemd5", "-"]).output().unwrap();
            let sums = |o: &[u8]| String::from_utf8_lossy(o).lines().filter(|l| !l.starts_with('#')).filter_map(|l| l.rsplit(',').next().map(|x| x.trim().to_string())).collect::<Vec<_>>();
            assert_eq!(sums(&d.stdout), sums(&src.stdout), "{ext}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// カスタムで選んだ Kvazaar でも、幅か高さが 8 の倍数でない動画を、近い大きさにして作れる
    #[test]
    fn a_picked_kvazaar_takes_any_size() {
        use crate::look::look;
        use crate::make::{decide, Custom, Fix, Kind, Purpose, VideoMode, Want};
        if !lemonteavideo_core::testsupport::codec_or_skip("libkvazaar") {
            return;
        }
        let ff = lemonteavideo_media::builder::find_ffmpeg();
        let dir = std::env::temp_dir().join(format!("ltv-convert-kvazaar-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (src, out) = (dir.join("a.mkv"), dir.join("b.mkv"));
        assert!(quiet(&ff).args(v("-v error -y -f lavfi -i testsrc2=s=854x476:r=30:d=1 -c:v mpeg4 -q:v 3")).arg(&src).status().unwrap().success());
        let l = look(&src).unwrap();
        let container = crate::plan::VIDEO_FORMATS.iter().position(|f| f.ext == "mkv").unwrap();
        let w = Want { purpose: Purpose::Custom, custom: Custom { container, video: VideoMode::Raw("libkvazaar"), ..Want::default().custom }, ..Default::default() };
        let d = decide(&l, &l.first_choice(), Fix::AUTO, &w, crate::plan::AacEncoder::Ffmpeg);
        assert_eq!(d.kind, Kind::Raw("libkvazaar", (856, 480)));
        run_marked(&ff, None, &src, &out, &plan::fill(&d.plan.outputs[0].args, &src, &out), 1.0, d.vr, &AtomicBool::new(false), &mut |_| {}).unwrap();
        let o = lemonteavideo_media::probe::probe(&out).unwrap().video.unwrap();
        assert_eq!((o.width, o.height, o.codec.as_str()), (856, 480, "hevc"));
        assert!(o.sample_aspect.is_none(), "画素の比率が残った: {:?}", o.sample_aspect);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// マルチパス: 2 回通して、1 回だけのときと違うものができる。決めたビットレートに近づき、記録は残らない。
    /// 対応しないエンコーダーと、画質を固定した設定では、選んでも何も変わらない
    #[test]
    fn makes_in_two_passes() {
        use crate::look::look;
        use crate::make::{decide, Codec, Custom, Fix, Kind, Purpose, Size, VideoMode, Want};
        use crate::plan::{AacEncoder, AudioFormat, AudioMode, VIDEO_FORMATS};
        let ff = lemonteavideo_media::builder::find_ffmpeg();
        let dir = std::env::temp_dir().join(format!("ltv-convert-passes-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("a.mov");
        // 前半は止まった絵、後半は細かく動く絵
        let mut a = v("-v error -y -f lavfi -i color=gray:s=640x360:r=30:d=3 -f lavfi -i mandelbrot=s=640x360:r=30:start_scale=2:end_scale=0.01 -f lavfi -i sine=440:r=48000 -filter_complex [1:v]trim=0:3[m];[0:v][m]concat=n=2:v=1[o] -map [o] -map 2:a -t 6 -c:v mpeg4 -q:v 2 -g 30 -pix_fmt yuv420p -c:a pcm_s16le");
        a.push(src.to_string_lossy().into_owned());
        assert!(quiet(&ff).args(&a).status().unwrap().success());
        let l = look(&src).unwrap();
        let custom = |video, args| Want {
            purpose: Purpose::Custom,
            custom: Custom { container: VIDEO_FORMATS.iter().position(|f| f.ext == "mkv").unwrap(), video, audio: AudioMode::Convert(AudioFormat::Opus), size: Size::Original, video_args: args, audio_args: None },
            ..Default::default()
        };
        for (video, args, two) in [
            (VideoMode::Make(Codec::Vp9), None, true),
            (VideoMode::Make(Codec::H262), None, true),
            (VideoMode::Raw("mpeg4"), Some("-b:v 500k"), true),
            (VideoMode::Raw("mpeg4"), Some("-q:v 5"), false),
            (VideoMode::Raw("libopenh264"), Some("-b:v 500k"), false),
        ]
        .into_iter()
        .filter(|(m, ..)| !matches!(m, VideoMode::Raw(e) if !lemonteavideo_core::testsupport::codec_or_skip(e)))
        {
            let go = |multipass: bool| {
                let w = Want { multipass, ..custom(video, args) };
                let d = decide(&l, &l.first_choice(), Fix::AUTO, &w, AacEncoder::Ffmpeg);
                let o = &d.plan.outputs[0];
                let out = dir.join(format!("out-{multipass}.{}", o.ext));
                let (stop, mut top) = (AtomicBool::new(false), 0.0f64);
                match &d.kind {
                    Kind::Make(m) => {
                        assert_eq!(command(&ff, m).iter().any(|a| a == "-pass"), multipass && two);
                        make(&ff, None, &src, &out, m, &stop, &mut |p| top = top.max(p)).unwrap();
                    }
                    Kind::Raw(..) => run_marked(&ff, None, &src, &out, &plan::fill(&o.args, &src, &out), 6.0, d.vr, &stop, &mut |p| top = top.max(p)).unwrap(),
                    k => panic!("{k:?} {:?}", d.plan.refused),
                }
                assert!((0.9..=1.0).contains(&top), "進み具合 {top}");
                assert!(cut::streams(&out).unwrap().iter().any(|s| s.kind == StreamKind::Audio), "音声が入っていない");
                std::fs::read(&out).unwrap()
            };
            let (one, both) = (go(false), go(true));
            println!("{}: {} → {} バイト", video.label(), one.len(), both.len());
            if two {
                assert_ne!(one.len(), both.len(), "{}: 2 回通していない", video.label());
            }
            if let (true, Some("-b:v 500k")) = (two, args) {
                // 映像 500 kbps + 音声で 6 秒: 1 回だけだと、はじめの止まった絵の分を取り戻せない
                let kbps = |n: usize| n as f64 * 8.0 / 6.0 / 1000.0;
                assert!((450.0..800.0).contains(&kbps(both.len())), "{} kbps", kbps(both.len()));
            }
        }
        let left = std::fs::read_dir(std::env::temp_dir()).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().starts_with(&format!("{TEMP}{}-pass", std::process::id()))).count();
        assert_eq!(left, 0, "1 回目の記録が残っている");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// レターボックスのある映像を、実際に変換する: できたものに帯が残らず、絵も余計に削られない。回して見せる映像・H.261・上限に収めるときも
    #[test]
    fn trims_letterboxed_files() {
        use crate::look::look;
        use crate::make::{decide, Codec, Custom, Fix, Kind, Preset, Purpose, VideoMode, Want};
        use crate::plan::{AacEncoder, AudioMode, VIDEO_FORMATS};
        use lemonteavideo_media::letterbox;
        let ff = lemonteavideo_media::builder::find_ffmpeg();
        let dir = std::env::temp_dir().join(format!("ltv-convert-letterbox-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = |n: &str| dir.join(n);
        let run = |args: &str, out: &str| {
            let mut a = v(&format!("-v error -y {args}"));
            a.push(p(out).to_string_lossy().into_owned());
            assert!(quiet(&ff).args(&a).status().unwrap().success(), "{out}");
        };
        // 絵の 4 つの角に、1 色ずつの印 (削りすぎ・向きの誤りが分かる)。その内側は動く絵
        let marks = |w: u32, h: u32| format!("drawbox=w=40:h=40:c=red:t=fill,drawbox=x={}:w=40:h=40:c=lime:t=fill,drawbox=y={}:w=40:h=40:c=blue:t=fill,drawbox=x={}:y={}:w=40:h=40:c=yellow:t=fill", w - 40, h - 40, w - 40, h - 40);
        let picture = |w: u32, h: u32| format!("-f lavfi -i mandelbrot=s={w}x{h}:r=30:start_scale=2:end_scale=0.01");
        let enc = "-t 4 -c:v mpeg4 -q:v 3 -g 15 -pix_fmt yuv420p";
        run(&format!("{} -vf {},pad=1280:720:0:92 {enc}", picture(1280, 536), marks(1280, 536)), "scope.mov");
        run(&format!("{} -vf {},pad=1280:720:160:0 {enc}", picture(960, 720), marks(960, 720)), "pillar.mov");
        run(&format!("{} -vf {},pad=1280:720:0:0 {enc}", picture(1280, 688), marks(1280, 688)), "taskbar.mov");
        // 縦に持って撮ったスマートフォンの映像のように、90 度回して見せるメタデータを付ける
        // (90 は反時計回り。帯が下だけにあるもので、時計回りと 180 度も)
        run(&format!("-display_rotation 90 -i {} -c copy", p("pillar.mov").display()), "turned.mov");
        run(&format!("-display_rotation -90 -i {} -c copy", p("taskbar.mov").display()), "right.mov");
        run(&format!("-display_rotation 180 -i {} -c copy", p("taskbar.mov").display()), "over.mov");
        let web = Want { purpose: Purpose::Web, ..Default::default() };
        let any = |any_preset| Want { purpose: Purpose::Any, any_preset, ..Default::default() };
        let h261 = Want { purpose: Purpose::Custom, custom: Custom { container: VIDEO_FORMATS.iter().position(|f| f.ext == "avi").unwrap(), video: VideoMode::Make(Codec::H261), audio: AudioMode::Remove, ..Want::default().custom }, ..Default::default() };
        // できあがりの大きさと、左上・右上・左下・右下の印の色
        let (red, lime, blue, yellow) = ([255, 0, 0], [0, 255, 0], [0, 0, 255], [255, 255, 0]);
        let list = [
            ("scope.mov", web, (1280, 536), [red, lime, blue, yellow]),
            ("scope.mov", any(Preset::Mp4), (1280, 536), [red, lime, blue, yellow]),
            ("scope.mov", any(Preset::Avi), (688, 288), [red, lime, blue, yellow]),
            ("pillar.mov", Want { limits: [Some(3); 4], ..web }, (960, 720), [red, lime, blue, yellow]),
            ("taskbar.mov", any(Preset::Mp4), (1272, 688), [red, lime, blue, yellow]),
            ("turned.mov", any(Preset::Mp4), (720, 960), [lime, yellow, red, blue]),
            ("right.mov", any(Preset::Mp4), (688, 1272), [blue, red, yellow, lime]),
            ("over.mov", any(Preset::Mp4), (1272, 688), [yellow, blue, lime, red]),
            ("pillar.mov", h261, (352, 288), [red, lime, blue, yellow]),
        ];
        for (i, (name, w, size, corners)) in list.into_iter().enumerate() {
            let l = look(&p(name)).unwrap().with_bands(&p(name));
            let boxed = l.video.as_ref().unwrap().letterbox.clone();
            assert!(boxed.is_some(), "{name}: 帯が見つからない");
            let d = decide(&l, &l.first_choice(), Fix::AUTO, &w, AacEncoder::Ffmpeg);
            let Kind::Make(m) = &d.kind else { panic!("{name}: {:?}", d.kind) };
            let out = p(&format!("out{i}.{}", m.ext));
            make(&ff, None, &p(name), &out, m, &AtomicBool::new(false), &mut |_| {}).unwrap_or_else(|e| panic!("{name}: {e}"));
            let o = lemonteavideo_media::probe::probe(&out).unwrap().video.unwrap();
            println!("{name} → {} {}x{} ({:?})", m.codec.label(), o.width, o.height, d.notes);
            assert_eq!((o.width, o.height), size, "{name}");
            let left = letterbox::detect(&out, None, 4.0).unwrap().map(|x| x.bars);
            // H.261 は大きさが決まっているので、上下に少しだけ残る (4:3 を 11:9 に)
            assert_eq!(left.is_some(), m.codec == Codec::H261, "{name}: 帯 {left:?}");
            let (top, w, h) = (left.map_or(0, |b| b.top) as usize, o.width as usize, o.height as usize);
            assert!(top <= 13, "{name}: {left:?}");
            let c = quiet(&ff).args(["-v", "error", "-ss", "1", "-i"]).arg(&out).args(["-frames:v", "1", "-pix_fmt", "rgb24", "-f", "rawvideo", "-"]).output().unwrap().stdout;
            // 印の、角から少し内側 (印の大きさの 3 割)
            let k = (o.width.max(o.height) as usize) * 40 / if name == "pillar.mov" || name == "turned.mov" { 960 } else { 1280 } * 3 / 10;
            for (j, (x, y)) in [(k, top + k), (w - 1 - k, top + k), (k, h - 1 - top - k), (w - 1 - k, h - 1 - top - k)].into_iter().enumerate() {
                let at = (y * w + x) * 3;
                assert!((0..3).all(|q| (c[at + q] as i32 - corners[j][q]).abs() < 90), "{name}: 角 {j} が {:?} ({:?} のはず)", &c[at..at + 3], corners[j]);
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// RGB で記録した動画の色が、変わらない (大きい映像は BT.709、小さい映像は BT.601 の印で)
    #[test]
    fn rgb_keeps_its_color() {
        use crate::look::look;
        use crate::make::{Codec, Custom, Fix, Kind, Purpose, VideoMode, Want, decide};
        use crate::plan::AacEncoder;
        let ff = lemonteavideo_media::builder::find_ffmpeg();
        let dir = std::env::temp_dir().join(format!("ltv-convert-rgb-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (name, args) in [
            ("big.mkv", "-f lavfi -i color=0xDC2832:s=1280x720:r=30:d=1 -pix_fmt bgr0 -c:v ffv1"),
            ("small.avi", "-f lavfi -i color=0xDC2832:s=640x360:r=30:d=1 -pix_fmt bgr24 -c:v rawvideo"),
        ] {
            let src = dir.join(name);
            assert!(quiet(&ff).args(v(&format!("-v error -y {args}"))).arg(&src).status().unwrap().success(), "{name}");
            let l = look(&src).unwrap();
            let raw = VideoMode::Raw(lemonteavideo_core::testsupport::encoder_here("libopenh264"));
            for (k, w) in [Want { purpose: Purpose::Any, keep: false, ..Default::default() }, Want { purpose: Purpose::Custom, custom: Custom { video: VideoMode::Make(Codec::Mpeg4), ..Want::default().custom }, ..Default::default() }, Want { purpose: Purpose::Custom, custom: Custom { video: raw, ..Want::default().custom }, ..Default::default() }].into_iter().enumerate() {
                let d = decide(&l, &[true], Fix::AUTO, &w, AacEncoder::Ffmpeg);
                let out = dir.join(format!("{name}-{k}.mp4"));
                match &d.kind {
                    Kind::Make(m) => drop(make(&ff, None, &src, &out, m, &AtomicBool::new(false), &mut |_| {}).unwrap()),
                    _ => ffmpeg(&ff, &crate::plan::fill(&d.plan.outputs[0].args, &src, &out), 1.0, &AtomicBool::new(false), &mut |_| {}).unwrap(),
                }
                // 書いた印のとおりに (印がなければ、大きさから) 読む
                let i = lemonteavideo_media::probe::probe(&out).unwrap().video.unwrap();
                let matrix = if i.color_space.unwrap_or(lemonteavideo_media::codecs::untagged(i.width, i.height)) == lemonteavideo_core::ColorSpace::Bt601 { "bt601" } else { "bt709" };
                let o = quiet(&ff).args(["-v", "error", "-i"]).arg(&out).args(["-frames:v", "1", "-vf", &format!("scale=in_color_matrix={matrix}:in_range=tv,format=rgb24"), "-f", "rawvideo", "-"]).output().unwrap().stdout;
                let c = &o[(200 * 640 + 300) * 3..][..3];
                assert!(c.iter().zip([0xDC, 0x28, 0x32]).all(|(a, b)| a.abs_diff(b) <= 5), "{name} {k}: {c:?} ({matrix}、{:?})", d.plan.outputs[0].args);
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// カスタムの、GPU で作らない形式 (H.266・VP9・H.261〜H.263・WMV・VC-1・MPEG-4・Sorenson Video・MPEG-1・Cinepak): コンテナごとに作り、
    /// 映像と音声の時刻がそろったままか・上限に収まるかを見る
    #[test]
    fn makes_every_codec() {
        use crate::look::look;
        use crate::make::{decide, Codec, Custom, Fix, Kind, Purpose, Size, VideoMode, Want};
        use crate::plan::{AacEncoder, AudioFormat, AudioMode, VIDEO_FORMATS};
        let ff = lemonteavideo_media::builder::find_ffmpeg();
        let dir = std::env::temp_dir().join(format!("ltv-convert-codecs-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = |n: &str| dir.join(n);
        let run = |args: &str, out: &str| {
            let mut a = v(&format!("-v error -y {args}"));
            a.push(p(out).to_string_lossy().into_owned());
            assert!(quiet(&ff).args(&a).status().unwrap().success(), "{out}");
        };
        // 1 秒目に、白くなるのと同時に音が鳴る。もう 1 つは、映像が 0.5 秒遅れて始まる
        run("-f lavfi -i color=c=black:s=854x480:r=60:d=2,drawbox=c=white:t=fill:enable='gte(t,1)' -f lavfi -i aevalsrc='if(gte(t,1),0.5*sin(2*PI*1000*t),0)':d=2:s=48000 -c:v mpeg4 -q:v 3 -c:a pcm_s16le", "flash.mov");
        run("-itsoffset 0.5 -f lavfi -i color=c=black:s=854x480:r=60:d=1.5,drawbox=c=white:t=fill:enable='gte(t,0.5)' -f lavfi -i aevalsrc='if(gte(t,1),0.5*sin(2*PI*1000*t),0)':d=2:s=48000 -c:v mpeg4 -q:v 3 -c:a pcm_s16le", "late.mkv");
        // 音声が 0.5 秒遅れて始まる
        run("-f lavfi -i color=c=black:s=854x480:r=60:d=2,drawbox=c=white:t=fill:enable='gte(t,1)' -itsoffset 0.5 -f lavfi -i aevalsrc='if(gte(t,0.5),0.5*sin(2*PI*1000*t),0)':d=1.5:s=48000 -c:v mpeg4 -q:v 3 -c:a pcm_s16le", "wait.mkv");
        std::fs::write(p("s.srt"), "1\n00:00:00,500 --> 00:00:01,500\nこんにちは\n").unwrap();
        run(&format!("-i {} -i {} -map 0 -map 1 -c copy -c:s srt", p("flash.mov").display(), p("s.srt").display()), "subs.mkv");
        for n in ["late", "wait"] {
            run(&format!("-i {} -c:v mpeg2video -q:v 3 -bf 0 -c:a mp2", p(&format!("{n}.mkv")).display()), &format!("{n}.ts"));
        }
        run(&format!("-i {} -map 0:v -c copy -metadata title=TitleOfThis", p("flash.mov").display()), "titled.mkv");
        run("-f lavfi -i nullsrc=s=640x360:r=30:d=4,geq=random(1)*255:128:128 -c:v mpeg2video -q:v 2", "noise.mp4");
        // `makes_every_purpose` と同じ、HDR の一色と、インターレース
        run("-f lavfi -i color=c=0x887c70:s=640x360:r=30:d=1,format=rgb24 -vf scale=out_color_matrix=bt2020:out_range=tv,format=yuv420p10le,setparams=color_primaries=bt2020:color_trc=smpte2084:colorspace=bt2020nc -c:v ffv1", "hdr.mkv");
        run("-f lavfi -i mandelbrot=s=720x480:r=60000/1001 -t 2 -vf separatefields,select='eq(mod(n\\,4)\\,0)+eq(mod(n\\,4)\\,3)',weave=first_field=top,fps=30000/1001,setfield=tff,setsar=32/27 -c:v mpeg2video -flags +ilme+ildct -b:v 9M", "old.mpg");
        let aac = if ca::available() { AacEncoder::CoreAudio } else { AacEncoder::Ffmpeg };
        let (keep, to) = (AudioMode::Keep, AudioMode::Convert);
        let mut list = vec![
            ("flash.mov", "mp4", Codec::Vvc, keep, Some("aac"), None),
            ("late.mkv", "mkv", Codec::Vvc, keep, Some("pcm_s16le"), None),
            ("flash.mov", "webm", Codec::Vp9, keep, Some("opus"), None),
            ("flash.mov", "mp4", Codec::Vp9, keep, Some("aac"), None),
            ("late.mkv", "mkv", Codec::Vp9, to(AudioFormat::Aac), Some("aac"), None),
            ("late.mkv", "webm", Codec::Vp9, to(AudioFormat::Vorbis), Some("vorbis"), None),
            ("flash.mov", "mkv", Codec::Mpeg4, to(AudioFormat::Vorbis), Some("vorbis"), None),
            ("flash.mov", "avi", Codec::H263, keep, Some("pcm_s16le"), None),
            ("late.mkv", "avi", Codec::H263, to(AudioFormat::Mp3), Some("mp3"), None),
            ("wait.mkv", "avi", Codec::H263, to(AudioFormat::Mp3), Some("mp3"), None),
            ("wait.mkv", "avi", Codec::Mpeg4, keep, Some("pcm_s16le"), None),
            ("wait.mkv", "wmv", Codec::Wmv, keep, Some("wmav2"), None),
            ("flash.mov", "mov", Codec::H263, to(AudioFormat::Aac), Some("aac"), None),
            ("flash.mov", "mpg", Codec::H262, keep, Some("mp2"), None),
            ("late.mkv", "mpg", Codec::H262, to(AudioFormat::Mp3), Some("mp3"), None),
            ("flash.mov", "mkv", Codec::H262, to(AudioFormat::Mp2), Some("mp2"), None),
            ("late.mkv", "mpg", Codec::Mpeg1, keep, Some("mp2"), None),
            ("flash.mov", "avi", Codec::Mpeg4, to(AudioFormat::Mp3), Some("mp3"), None),
            ("late.mkv", "mp4", Codec::Mpeg4, keep, Some("aac"), None),
            ("flash.mov", "avi", Codec::H261, to(AudioFormat::Mp2), Some("mp2"), None),
            ("late.mkv", "mov", Codec::H261, to(AudioFormat::Aac), Some("aac"), None),
            ("flash.mov", "mov", Codec::Sorenson, to(AudioFormat::Aac), Some("aac"), None),
            ("late.mkv", "mkv", Codec::Sorenson, keep, Some("pcm_s16le"), None),
            ("flash.mov", "avi", Codec::Cinepak, keep, Some("pcm_s16le"), None),
            ("late.mkv", "mov", Codec::Cinepak, keep, Some("pcm_s16le"), None),
            ("flash.mov", "wmv", Codec::Wmv, keep, Some("wmav2"), None),
            ("late.mkv", "wmv", Codec::Wmv, keep, Some("wmav2"), None),
            ("hdr.mkv", "mp4", Codec::Vvc, keep, None, None),
            ("hdr.mkv", "webm", Codec::Vp9, keep, None, None),
            ("hdr.mkv", "avi", Codec::H263, keep, None, None),
            ("hdr.mkv", "wmv", Codec::Wmv, keep, None, None),
            ("hdr.mkv", "mpg", Codec::H262, keep, None, None),
            ("hdr.mkv", "avi", Codec::Cinepak, keep, None, None),
            ("old.mpg", "wmv", Codec::Wmv, keep, None, None),
            ("old.mpg", "mpg", Codec::H262, keep, None, None),
            ("late.ts", "mov", Codec::Cinepak, to(AudioFormat::Aac), Some("aac"), None),
            ("late.ts", "wmv", Codec::Wmv, keep, Some("wmav2"), None),
            ("wait.ts", "mkv", Codec::Sorenson, to(AudioFormat::Aac), Some("aac"), None),
            ("titled.mkv", "wmv", Codec::Wmv, keep, None, None),
            ("titled.mkv", "mp4", Codec::Vvc, keep, None, None),
            ("noise.mp4", "mp4", Codec::Vvc, keep, None, Some(1)),
            ("noise.mp4", "webm", Codec::Vp9, keep, None, Some(1)),
            ("noise.mp4", "avi", Codec::H263, keep, None, Some(1)),
            ("noise.mp4", "mpg", Codec::H262, keep, None, Some(1)),
            ("noise.mp4", "avi", Codec::H261, keep, None, Some(1)),
            ("noise.mp4", "wmv", Codec::Wmv, keep, None, Some(1)),
        ];
        if Codec::Vc1.available() {
            list.extend([
                ("late.mkv", "wmv", Codec::Vc1, keep, Some("wmav2"), None),
                ("subs.mkv", "mkv", Codec::Vc1, to(AudioFormat::Aac), Some("aac"), None),
                ("noise.mp4", "mkv", Codec::Vc1, keep, None, Some(1)),
            ]);
        }
        let one = |(i, (name, ext, codec, audio, sound, limit)): (usize, (&str, &str, Codec, AudioMode, Option<&str>, Option<u32>))| {
            let what = format!("{name} → {ext} {}", codec.label());
            let l = look(&p(name)).unwrap();
            let all = vec![true; l.streams.len()];
            let w = Want { purpose: Purpose::Custom, keep: false, limits: [limit; 4], custom: Custom { container: VIDEO_FORMATS.iter().position(|f| f.ext == ext).unwrap(), video: VideoMode::Make(codec), audio, size: Size::Original, video_args: None, audio_args: None }, ..Default::default() };
            let d = decide(&l, &all, Fix::AUTO, &w, aac);
            let Kind::Make(m) = &d.kind else { panic!("{what}: {:?} {:?}", d.kind, d.plan.refused) };
            let out = p(&format!("{i}.{ext}"));
            let (mut shown, t) = (Vec::new(), std::time::Instant::now());
            let r = match make(&ff, None, &p(name), &out, m, &AtomicBool::new(false), &mut |x| shown.push(x)) {
                Ok(r) => r,
                // Homebrew の ffmpeg には、H.266/VVC のエンコーダーがない
                Err(_) if codec == Codec::Vvc && !lemonteavideo_core::testsupport::codec_or_skip("libvvenc") => return,
                Err(e) => panic!("{what}: {e}"),
            };
            let took = t.elapsed().as_secs_f64();
            let o = lemonteavideo_media::probe::probe(&out).unwrap().video.unwrap();
            let bytes = std::fs::metadata(&out).unwrap().len();
            println!("{what}: {}x{} {:.2} fps {} ({}、作り直し {} 回) {took:.1} 秒、{bytes} バイト", o.width, o.height, o.frame_rate.as_f64(), o.codec, r.encoder, r.redone);
            assert!(codec.is(&o.codec), "{what}: {}", o.codec);
            assert!(shown.last() == Some(&1.0) && shown.windows(2).all(|s| s[1] > s[0] - 0.02) || r.redone > 0, "{what}: {shown:?}");
            let streams = cut::streams(&out).unwrap();
            assert_eq!(streams.iter().find(|s| s.kind == StreamKind::Audio).map(|s| s.codec.as_str()), sound, "{what}");
            assert_eq!(streams.iter().any(|s| s.kind == StreamKind::Subtitle), name == "subs.mkv", "{what}: 字幕");
            if limit.is_some() {
                assert!(bytes <= 1_000_000, "{what}: {bytes}");
                return;
            }
            if name == "hdr.mkv" {
                use lemonteavideo_core::ColorSpace;
                let hdr = matches!(codec, Codec::Vvc | Codec::Vp9);
                assert_eq!(o.color_space.unwrap_or(lemonteavideo_media::codecs::untagged(o.width, o.height)), if hdr { ColorSpace::Bt2020Pq } else { ColorSpace::Bt601 }, "{what}: {o:?}");
                assert_eq!(o.pix_fmt, if hdr { "yuv420p10le" } else if codec == Codec::Cinepak { "rgb24" } else { "yuv420p" }, "{what}");
                if !hdr {
                    // 小さい映像なので BT.601 として読んで、計算した SDR の色になる
                    let c = quiet(&ff).args(["-v", "error", "-i"]).arg(&out).args(["-frames:v", "1", "-vf", "scale=in_color_matrix=bt601:in_range=tv,format=rgb24", "-f", "rawvideo", "-"]).output().unwrap().stdout;
                    let at = 3 * (180 * 640 + 320);
                    let want = lemonteavideo_media::tone::hdr_to_sdr(lemonteavideo_media::still::Trc::Pq, [0x88, 0x7c, 0x70].map(|x| x as f64 / 255.0)).map(|x| x * 255.0);
                    println!("  HDR の色: {:?} (計算では {want:.0?})", &c[at..at + 3]);
                    assert!((0..3).all(|k| (c[at + k] as f64 - want[k]).abs() < 5.0), "{what}: {:?} {want:?}", &c[at..at + 3]);
                }
                return;
            }
            if name == "titled.mkv" {
                // 映像だけでも、題名を引き継ぐ
                let log = quiet(&ff).args(["-hide_banner", "-i"]).arg(&out).output().unwrap().stderr;
                assert!(String::from_utf8_lossy(&log).contains("TitleOfThis"), "{what}: 題名がない");
                return;
            }
            if name == "old.mpg" {
                // 解除して倍のコマに。画素の縦横比も直す
                let n = lemonteavideo_media::probe::packet_sizes(&out, o.stream_index as usize).unwrap().len() as i32;
                let d = lemonteavideo_media::source_fx::detect(&out, 60, true).unwrap();
                assert!((o.width, o.height) == (854, 480) && (n - 120).abs() <= 2 && (o.frame_rate.as_f64() - 59.94).abs() < 0.1 && !d.idet_suggests(), "{what}: {o:?} {n} {d:?}");
                return;
            }
            // 大きさ (H.263・Cinepak は 4 の倍数、H.261 は決まった大きさ)・コマの数・色 (小さい映像の古い形式は BT.601)
            assert_eq!((o.width, o.height), match codec {
                Codec::H261 => (352, 288),
                Codec::H263 | Codec::Cinepak => (852, 480),
                _ => (854, 480),
            }, "{what}");
            assert!((o.frame_rate.as_f64() - if codec == Codec::H261 { 30.0 } else { 60.0 }).abs() < 0.5, "{what}: {:?}", o.frame_rate);
            assert_eq!(o.color_space.unwrap_or(lemonteavideo_media::codecs::untagged(o.width, o.height)), lemonteavideo_core::ColorSpace::Bt601, "{what}: {o:?}");
            // 白くなる時刻と、鳴る時刻
            let log = quiet(&ff).args(["-hide_banner", "-i"]).arg(&out).args(["-vf", "blackdetect=d=0.05:pix_th=0.5", "-af", "silencedetect=n=-30dB:d=0.05", "-f", "null", "-"]).output().unwrap().stderr;
            let log = String::from_utf8_lossy(&log);
            let at = |k: &str| -> f64 { log.split(k).nth(1).and_then(|r| r.trim_start().split(|c: char| !(c.is_ascii_digit() || c == '.')).next()).and_then(|n| n.parse().ok()).unwrap_or_else(|| panic!("{what}: {k} がない\n{log}")) };
            // ファイルに書かれた、1 秒のコマの数 (1/1000 秒の単位のまま AVI に書くと、1000 になる)
            let fps = log.lines().find(|l| l.contains("Video:")).and_then(|l| l.split(" fps").next()?.rsplit(", ").next()?.trim().parse::<f64>().ok());
            assert!(fps.is_some_and(|f| (f - if codec == Codec::H261 { 30.0 } else { 60.0 }).abs() < 0.2), "{what}: {fps:?} fps\n{log}");
            let (white, sound) = (at("black_end:"), at("silence_end:"));
            println!("  白 {white:.3} 秒、音 {sound:.3} 秒");
            // 音声の決まり (AAC などの、はじめの余り) で全体が後ろへずれる入れ物もあるので、見るのは互いの差。
            // VC-1 は、FFmpeg で読むと 1 コマ遅れて見える (`wmv_encoder` の説明)
            let late = if codec == Codec::Vc1 { 1.0 / 60.0 } else { 0.0 };
            assert!((white - 1.0).abs() < 0.07 && (white - late - sound).abs() < 0.015, "{what}: 白 {white} 音 {sound}");
            // AVI には時刻を書く所がないので、音声の余りを先に削って、映像も音も 1 コマもずらさない (H.261 は 30 fps)
            assert!(ext != "avi" || (white - 1.0).abs() < 0.001, "{what}: 白 {white}");
        };
        // 4 つずつ同時に (Cinepak・Sorenson Video は、それぞれの中でも同時に作る)
        let next = std::sync::atomic::AtomicUsize::new(0);
        std::thread::scope(|s| {
            for _ in 0..4 {
                s.spawn(|| while let Some(x) = list.get(next.fetch_add(1, Ordering::Relaxed)).copied().map(|x| (list.iter().position(|y| *y == x).unwrap(), x)) { one(x) });
            }
        });
        // 中止: 途中のファイルを残さない
        let l = look(&p("flash.mov")).unwrap();
        let w = Want { purpose: Purpose::Custom, custom: Custom { container: VIDEO_FORMATS.iter().position(|f| f.ext == "wmv").unwrap(), video: VideoMode::Make(Codec::Wmv), audio: keep, size: Size::Original, video_args: None, audio_args: None }, ..Default::default() };
        let Kind::Make(m) = decide(&l, &[true, true], Fix::AUTO, &w, aac).kind else { panic!() };
        let before = std::fs::read_dir(&dir).unwrap().count();
        assert!(make(&ff, None, &p("flash.mov"), &p("stop.wmv"), &m, &AtomicBool::new(true), &mut |_| {}).is_err() && std::fs::read_dir(&dir).unwrap().count() == before);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// 残った途中のファイルの掃除: 古い自分のものだけ
    #[test]
    fn sweeps_only_old_leftovers() {
        let dir = std::env::temp_dir().join(format!("ltv-convert-sweep-{}", std::process::id()));
        let names = ["lemonteavideo-convert-sample-123", "lemonteavideo-convert-sample-x", "other-sample-123"];
        for n in names {
            std::fs::create_dir_all(dir.join(n)).unwrap();
        }
        let cube = dir.join("lemonteavideo-convert-123-0.cube");
        std::fs::write(&cube, "x").unwrap();
        sweep(&dir);
        assert!(names.iter().all(|n| dir.join(n).is_dir()) && cube.exists(), "新しいものは残す");
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(7200);
        std::fs::File::options().write(true).open(&cube).unwrap().set_modified(old).unwrap();
        for n in names {
            let mut o = std::fs::OpenOptions::new();
            // Windows でフォルダの時刻を変えるには、フォルダを開く印が要る
            #[cfg(windows)]
            std::os::windows::fs::OpenOptionsExt::custom_flags(o.write(true), 0x0200_0000);
            #[cfg(not(windows))]
            o.read(true);
            o.open(dir.join(n)).unwrap().set_modified(old).unwrap();
        }
        sweep(&dir);
        assert!(!cube.exists() && !dir.join(names[0]).exists() && dir.join(names[1]).is_dir() && dir.join(names[2]).is_dir());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// この PC にあるエンコーダーの全部 (NVIDIA・Intel・CPU など) で、作り直す用途を変換する。CPU で掛けるフィルター (縮小・コマの間引き) も通る
    #[test]
    fn makes_with_every_encoder() {
        use crate::look::look;
        use crate::make::{decide, Codec, Custom, Fix, Kind, Purpose, Size, VideoMode, Want};
        use lemonteavideo_media::sites::{Options, Site};
        let ff = lemonteavideo_media::builder::find_ffmpeg();
        let dir = std::env::temp_dir().join(format!("ltv-convert-encoders-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("a.mov");
        let made = quiet(&ff).args(v("-v error -y -f lavfi -i testsrc2=s=1920x1080:r=60:d=3 -f lavfi -i sine=r=48000:d=3 -c:v mpeg4 -q:v 2 -c:a pcm_s16le")).arg(&src).status().unwrap();
        assert!(made.success());
        let l = look(&src).unwrap();
        let half = Some(lemonteavideo_core::Rational::integer(30));
        let base = Want { purpose: Purpose::Any, any_size: Size::P720, web_size: Size::P720, fps: [half; 4], ..Default::default() };
        let limited = Want { purpose: Purpose::Custom, limits: [Some(2); 4], ..base };
        // OS のエンコーダー (WMV 9) と、それがない環境のための ffmpeg の WMV 8
        let wmv = Want { purpose: Purpose::Custom, custom: Custom { container: plan::VIDEO_FORMATS.iter().position(|f| f.ext == "wmv").unwrap(), video: VideoMode::Make(Codec::Wmv), size: Size::P720, ..base.custom }, ..base };
        let mut used = Vec::new();
        for w in [base, Want { purpose: Purpose::Web, ..base }, limited, wmv, Want { purpose: Purpose::Site, site: Options { site: Site::Niconico, ..base.site }, ..base }] {
            let Kind::Make(m) = decide(&l, &l.first_choice(), Fix::AUTO, &w, crate::plan::AacEncoder::Ffmpeg).kind else { panic!("{w:?}") };
            for e in Encoder::ORDER.iter().copied() {
                // 8 の倍数でない大きさでも、Kvazaar で作れること
                let mut m = (*m).clone();
                if w == limited {
                    m.size = (854, 480);
                }
                let m = m.for_encoder(e);
                let works = |a: &[String]| own_video::works(a, m.size, m.rate).unwrap_or_else(|| presets::encoder_works(&ff, a, m.size.0, m.size.1, m.pix_fmt()));
                let Some(video) = m.video_args(e).and_then(|a| presets::working_args(a, works)) else { continue };
                let out = dir.join(format!("{}-{e:?}.{}", w.purpose.id(), m.ext));
                let d = *m.decodes(e).last().unwrap();
                let t = std::time::Instant::now();
                make_once(&ff, None, &src, &out, &m, &video, d, None, &AtomicBool::new(false), &mut |_| {}).unwrap_or_else(|x| panic!("{} {e:?}: {x}", w.purpose.id()));
                let (i, bytes) = (lemonteavideo_media::probe::probe(&out).unwrap(), std::fs::metadata(&out).unwrap().len());
                let o = i.video.unwrap();
                println!("{} {e:?} ({}): {}x{} {} {} fps、{bytes} バイト、{:.1} 秒", w.purpose.id(), video[1], o.width, o.height, o.codec, o.frame_rate.as_f64(), t.elapsed().as_secs_f64());
                assert!((o.width, o.height) == m.size && m.codec.is(&o.codec), "{}x{} {}", o.width, o.height, o.codec);
                assert!((o.frame_rate.as_f64() - 30.0).abs() < 0.01 && (i.duration.as_f64() - 3.0).abs() < 0.1, "{o:?} {:?}", i.duration);
                if w == limited {
                    assert!(bytes <= 2_000_000, "上限を超えた: {bytes}");
                }
                used.push(e);
            }
        }
        // どの PC でも、CPU だけで全部の用途ができる (同梱の ffmpeg)
        assert!(used.iter().filter(|e| matches!(e, Encoder::Cpu | Encoder::Spare)).count() >= 5, "{used:?}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// 比べる相手の ffmpeg。変換と同じく、窓を作らずに起動する (作ると、その窓が閉じるのに巻き込まれて止められることがある)
    fn quiet(ff: &Path) -> std::process::Command {
        #[cfg_attr(not(windows), allow(unused_mut))]
        let mut c = std::process::Command::new(ff);
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut c, 0x0800_0000); // CREATE_NO_WINDOW
        c
    }

    /// 計画どおりの引数で、アプリの中で写したものが ffmpeg.exe と同じ中身になる: パケットと時刻・印・題名。MP4・MOV は目次が先頭にあり、
    /// 目次の場所が足りなくても作り直す
    #[test]
    fn same_as_ffmpeg() {
        let ff = lemonteavideo_media::builder::find_ffmpeg();
        let dir = std::env::temp_dir().join(format!("ltv-convert-copy-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // 実際のファイルで比べるとき (普段は使わない)
        let real = std::env::var_os("LTV_CONVERT_FILE").map(PathBuf::from);
        const PCM: &str = "-c:v mpeg4 -g 15 -bf 2 -c:a pcm_s16le";
        let (pic, tone) = ("-f lavfi -i testsrc2=s=320x176:r=30:d=3", "-f lavfi -i sine=r=48000:d=3");
        let made = [
            ("src.mkv", format!("{pic} {tone} -map 0 -map 1 -map 1 {PCM} -metadata title=題名 -metadata:s:a:1 language=jpn")),
            // 音声が、映像より遅れて始まる
            ("late.mov", format!("{pic} -itsoffset 0.5123 {tone} {PCM}")),
            ("late.mkv", format!("{pic} -itsoffset 0.5123 {tone} {PCM}")),
            // 映像が、音声より遅れて始まる
            ("first.mov", format!("-itsoffset 0.3 {pic} {tone} {PCM}")),
            ("first.mkv", format!("-itsoffset 0.3 {pic} {tone} {PCM}")),
            // 頭に、捨てるサンプルのある音声
            ("aac.mp4", format!("{pic} {tone} -c:v mpeg4 -g 15 -bf 2 -c:a aac")),
            ("opus.mkv", format!("{pic} {tone} -c:v mpeg4 -g 15 -bf 2 -c:a libopus")),
            // カスタムで作れる、ほかの形式の映像
            ("vvc.mkv", format!("{pic} {tone} -pix_fmt yuv420p10le -c:v libvvenc -preset faster -qp 32 -vvenc-params poc0idr=1:refreshsec=1:ifp=1 -c:a aac")),
            ("vp9.webm", format!("{pic} {tone} -c:v libvpx-vp9 -deadline realtime -cpu-used 8 -c:a libopus")),
            ("h263.avi", format!("{pic} {tone} -c:v h263p -c:a pcm_s16le")),
        ];
        let list: Vec<PathBuf> = match &real {
            Some(r) => vec![r.clone()],
            None => made.iter().filter(|(name, _)| *name != "vvc.mkv" || lemonteavideo_core::testsupport::codec_or_skip("libvvenc")).map(|(name, a)| {
                let (src, mut args) = (dir.join(name), v(&format!("-v error -y {a}")));
                args.push(src.to_string_lossy().into_owned());
                assert!(quiet(&ff).args(&args).status().unwrap().success(), "{name}");
                src
            }).collect(),
        };
        let mut bad = Vec::new();
        for src in &list {
            compare_all(&ff, src, &dir, real.is_some(), &mut bad);
        }
        assert!(bad.is_empty(), "{}", bad.join("\n"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 変換しても、音の鳴る時刻が元と変わらない: 遅れて始まる音声・途中が抜けた音声・頭に捨てるサンプルのある音声で、CoreAudio AAC と
    /// ffmpeg の AAC、ffmpeg.exe だけで変換する形と映像をアプリの中で写す形
    #[test]
    fn sound_stays_in_place() {
        use crate::plan::{AacEncoder, AudioFormat, AudioMode, Target, VIDEO_FORMATS, fill, plan};
        let ff = lemonteavideo_media::builder::find_ffmpeg();
        let dir = std::env::temp_dir().join(format!("ltv-convert-sync-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (pic, tone) = ("-f lavfi -i testsrc2=s=320x176:r=30:d=3 ", "-f lavfi -i sine=r=48000:d=3 -c:v mpeg4 -g 15 -bf 2");
        let made = [
            ("even.mov", format!("{pic}{tone} -c:a pcm_s16le")),
            ("late.mov", format!("{pic}-itsoffset 0.5123 {tone} -c:a pcm_s16le")),
            ("late.mkv", format!("{pic}-itsoffset 0.5123 {tone} -c:a pcm_s16le")),
            ("late_aac.mp4", format!("{pic}-itsoffset 0.5123 {tone} -c:a aac")),
            ("late_opus.mkv", format!("{pic}-itsoffset 0.5123 {tone} -c:a libopus")),
            ("first.mov", format!("-itsoffset 0.3 {pic}{tone} -c:a pcm_s16le")),
            ("hole.mkv", format!("{pic}{tone} -af aselect=not(between(t\\,1\\,1.5)) -c:a pcm_s16le")),
            // TS・PS: ffmpeg.exe が、その回に使うトラックだけで始まりの時刻を決める形式
            ("late.ts", format!("{pic}-itsoffset 0.5123 {tone} -c:v libopenh264 -pix_fmt yuv420p -c:a mp2")),
            ("first.ts", format!("-itsoffset 0.3 {pic}{tone} -c:v libopenh264 -pix_fmt yuv420p -c:a mp2")),
            ("first.mpg", format!("-itsoffset 0.3 {pic}{tone} -c:v mpeg2video -bf 0 -c:a mp2")),
        ];
        // 5 ミリ秒ごとに、鳴っているか (ファイルのいちばん早い所から)。それと、映像の最初のコマがその何番目か (入れ物によっては、映像も音声も
        // 同じだけ後ろにずれる)
        let loud = |p: &Path| -> (Vec<bool>, i64) {
            let i = lemonteavideo_media::ffmpeg::format::input(p).unwrap();
            let video = i.streams().find(|s| s.parameters().medium() == lemonteavideo_media::ffmpeg::media::Type::Video).unwrap();
            // SAFETY: 開いた入力の項目を読むだけ
            let head = video.start_time() as f64 * f64::from(video.time_base()) - unsafe { (*i.as_ptr()).start_time } as f64 / 1e6;
            // (TS・PS では、映像も選んでおかないと、音声の始まりが 0 になる)
            let o = quiet(&ff).args(["-v", "error", "-i"]).arg(p).args(["-map", "0:a:0", "-af", "aresample=async=1:first_pts=0", "-ac", "1", "-ar", "48000", "-f", "f32le", "-", "-map", "0:v", "-c", "copy", "-f", "null", "-"]).output().unwrap();
            let v: Vec<f32> = o.stdout.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
            (v.chunks(240).map(|c| c.iter().any(|x| x.abs() > 0.02)).collect(), (head * 200.0).round() as i64)
        };
        let go = AtomicBool::new(false);
        let mut bad = Vec::new();
        for (name, a) in made {
            let (src, mut args) = (dir.join(name), v(&lemonteavideo_core::testsupport::args_here(&format!("-v error -y {a}"))));
            args.push(src.to_string_lossy().into_owned());
            assert!(quiet(&ff).args(&args).status().unwrap().success(), "{name}");
            let (want, from) = loud(&src);
            let first = want.iter().position(|l| *l).unwrap();
            // (MP2 は、頭に少し無音が付く)
            assert!((if name.starts_with("late") { 102..=108 } else { 0..=6 }).contains(&first), "{name}: {first}");
            let streams = cut::streams(&src).unwrap();
            let video: Vec<usize> = streams.iter().filter(|s| s.kind == StreamKind::Video).map(|s| s.index).collect();
            for f in VIDEO_FORMATS.iter().enumerate().filter(|f| ["mp4", "mkv"].contains(&f.1.ext)) {
                for aac in [AacEncoder::CoreAudio, AacEncoder::Ffmpeg] {
                    if aac == AacEncoder::CoreAudio && !ca::available() {
                        continue;
                    }
                    let p = plan(&streams, &[], Target::Video { format: f.0, video: true, audio: AudioMode::Convert(AudioFormat::Aac) }, aac);
                    // (MPEG-2 の映像は MP4 に入れない)
                    let Some(o) = p.outputs.first() else {
                        assert_eq!((name, f.1.ext), ("first.mpg", "mp4"));
                        continue;
                    };
                    for app in [false, true] {
                        let out = dir.join(format!("out.{}", o.ext));
                        let args = fill(&o.args, &src, &out);
                        if app {
                            let job = copy_job(&args, &video, true).unwrap();
                            run_copy(&ff, None, &src, &out, &job, 3.0, None, &go, &mut |_| {}, &mut false).unwrap();
                        } else if audio_codec_slots(&args, "aac_at").is_empty() {
                            ffmpeg(&ff, &args, 3.0, &go, &mut |_| {}).unwrap();
                        } else {
                            run_coreaudio(&ff, &src, &out, &args, 3.0, &go, &mut |_| {}).unwrap();
                        }
                        let (got, head) = loud(&out);
                        // 境目は、符号化のにじみで数個ずれる
                        let shift = head - from;
                        let wrong = want.iter().enumerate().filter(|(i, a)| got.get((*i as i64 + shift).max(0) as usize) != Some(a)).count();
                        let what = format!("{name} → {} {aac:?} アプリの中 {app}", o.ext);
                        println!("{what}: 違う所 {wrong}、長さ {} と {}、映像も {} ミリ秒ずれる", got.len(), want.len(), shift * 5);
                        if wrong > 4 || got.len().abs_diff(want.len()) > 16 {
                            bad.push(what);
                        }
                    }
                }
            }
        }
        assert!(bad.is_empty(), "{}", bad.join("\n"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 小さい映像を古い形式にするとき (色を BT.601 に直す) も、暗い所から明るい所まで、色が変わらない
    #[test]
    fn dark_colors_stay() {
        use crate::make::{Codec, Custom, Fix, Kind, Preset, Purpose, Size, VideoMode, Want, decide};
        use crate::plan::{AacEncoder, AudioMode, VIDEO_FORMATS};
        let ff = lemonteavideo_media::builder::find_ffmpeg();
        let dir = std::env::temp_dir().join(format!("ltv-convert-colors-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // 左から、BT.709 の (Y, U, V)
        let bands = [(19.0, 130.0, 130.0), (24.0, 126.0, 131.0), (60.0, 140.0, 120.0), (180.0, 100.0, 140.0)];
        let pick = |k: fn(&(f64, f64, f64)) -> f64, w: u32| format!("if(lt(X\\,{w})\\,{}\\,if(lt(X\\,{})\\,{}\\,if(lt(X\\,{})\\,{}\\,{})))", k(&bands[0]), w * 2, k(&bands[1]), w * 3, k(&bands[2]), k(&bands[3]));
        let src = dir.join("bands.mkv");
        let mut a = v(&format!(
            "-v error -y -f lavfi -i nullsrc=s=1280x720:r=30:d=0.4,format=yuv420p,geq=lum={}:cb={}:cr={},setparams=range=tv:color_primaries=bt709:color_trc=bt709:colorspace=bt709 -c:v ffv1",
            pick(|b| b.0, 320), pick(|b| b.1, 160), pick(|b| b.2, 160)
        ));
        a.push(src.to_string_lossy().into_owned());
        assert!(quiet(&ff).args(&a).status().unwrap().success());
        let rgb = |(y, u, v): (f64, f64, f64)| {
            let (y, u, v) = ((y - 16.0) / 219.0, (u - 128.0) / 224.0, (v - 128.0) / 224.0);
            let (r, b) = (y + 1.5748 * v, y + 1.8556 * u);
            [r, (y - 0.2126 * r - 0.0722 * b) / 0.7152, b].map(|x| x.clamp(0.0, 1.0) * 255.0)
        };
        let custom = |ext: &str, codec| Want { purpose: Purpose::Custom, custom: Custom { container: VIDEO_FORMATS.iter().position(|f| f.ext == ext).unwrap(), video: VideoMode::Make(codec), audio: AudioMode::Keep, size: Size::P480, video_args: None, audio_args: None }, ..Default::default() };
        let any = |p| Want { purpose: Purpose::Any, any_preset: p, ..Default::default() };
        let look = crate::look::look(&src).unwrap();
        let one = |(i, w): (usize, &Want)| {
            let d = decide(&look, &[true], Fix::AUTO, w, AacEncoder::Ffmpeg);
            let Kind::Make(m) = &d.kind else { panic!("{:?}", d.kind) };
            let (out, what) = (dir.join(format!("{i}.{}", m.ext)), format!("{} {}", m.codec.label(), m.ext));
            make(&ff, None, &src, &out, m, &AtomicBool::new(false), &mut |_| {}).unwrap_or_else(|e| panic!("{what}: {e}"));
            let o = lemonteavideo_media::probe::probe(&out).unwrap().video.unwrap();
            let (w, h) = (o.width as usize, o.height as usize);
            let matrix = if o.color_space.unwrap_or(lemonteavideo_media::codecs::untagged(o.width, o.height)) == lemonteavideo_core::ColorSpace::Bt601 { "bt601" } else { "bt709" };
            let c = quiet(&ff).args(["-v", "error", "-i"]).arg(&out).args(["-frames:v", "1", "-vf", &format!("scale=in_color_matrix={matrix}:in_range=tv:flags=bicubic{},format=rgb24", lemonteavideo_media::codecs::EXACT), "-f", "rawvideo", "-"]).output().unwrap().stdout;
            // 帯の真ん中 (H.261 は、上下に黒い帯がある)
            let off: Vec<[f64; 3]> = bands.iter().enumerate().map(|(k, b)| {
                let (mut sum, mut n, want) = ([0.0; 3], 0.0, rgb(*b));
                for y in h * 3 / 8..h * 5 / 8 {
                    for x in (w * (8 * k + 3) / 32)..(w * (8 * k + 5) / 32) {
                        (0..3).for_each(|j| sum[j] += c[(y * w + x) * 3 + j] as f64);
                        n += 1.0;
                    }
                }
                [0, 1, 2].map(|j| sum[j] / n - want[j])
            }).collect();
            let mean = off.iter().flatten().sum::<f64>() / 12.0;
            println!("{what} {w}x{h} ({matrix}): 平均のずれ {mean:+.2}、帯ごと {off:+.1?}");
            // 直す前は、平均で 1.6 ほど暗かった
            assert!(mean.abs() < 1.0 && off.iter().flatten().all(|x| x.abs() < 3.0), "{what}: {mean:+.2} {off:+.1?}");
        };
        let mut list = vec![any(Preset::Mp4), any(Preset::Avi), any(Preset::Mpg), custom("avi", Codec::H263), custom("mov", Codec::H261), custom("mov", Codec::Sorenson), custom("avi", Codec::Cinepak), custom("wmv", Codec::Wmv), custom("webm", Codec::Vp9)];
        list.extend(Codec::Vc1.available().then(|| custom("wmv", Codec::Vc1)));
        std::thread::scope(|s| list.chunks(list.len().div_ceil(4)).enumerate().for_each(|(k, c)| { let one = &one; let n = list.len().div_ceil(4); s.spawn(move || c.iter().enumerate().for_each(|(i, w)| one((k * n + i, w)))); }));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// 音声の形式を全部、チャンネルの数・並びとサンプリング周波数の違う音声から作る: 形式・長さと、1 か所だけの音が同じ場所で鳴るか。
    /// それと、大きさを決めたときに収まるか
    #[test]
    fn makes_every_sound() {
        use crate::make::{Custom, Fix, Purpose, Want, decide};
        use crate::plan::{AacEncoder, AudioFormat, AudioMode, Target, fill, plan};
        let ff = lemonteavideo_media::builder::find_ffmpeg();
        let dir = std::env::temp_dir().join(format!("ltv-convert-sound-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // (ファイル, 並び, サンプリング周波数, チャンネルの数, 鳴らすチャンネル, 形式)。DVD などの AC-3 の 5.1 は、FFmpeg では「5.1(side)」
        let sources = [
            ("mono.wav", "mono", 8000, 1, 0, "pcm_s16le"),
            ("low.wav", "stereo", 22050, 2, 1, "pcm_s16le"),
            ("high.wav", "stereo", 96000, 2, 1, "pcm_s24le"),
            ("higher.wav", "stereo", 176400, 2, 1, "pcm_s24le"),
            ("dvd.mka", "5.1(side)", 48000, 6, 4, "ac3"),
            ("around.wav", "7.1", 48000, 8, 4, "pcm_s16le"),
            ("four.wav", "4.0", 48000, 4, 3, "pcm_s16le"),
        ];
        let make = |args: &str, name: &str| {
            let mut a = v(&format!("-v error -y {args}"));
            a.push(dir.join(name).to_string_lossy().into_owned());
            assert!(quiet(&ff).args(&a).status().unwrap().success(), "{name}");
        };
        for (name, layout, rate, channels, at, codec) in sources {
            let tone: Vec<&str> = (0..channels).map(|c| if c == at { "0.5*sin(2*PI*440*t)" } else { "0" }).collect();
            make(&format!("-f lavfi -i aevalsrc={}:c={layout}:s={rate}:d=2 -c:a {codec}", tone.join("|")), name);
        }
        make("-f lavfi -i anoisesrc=d=60:r=48000:a=0.5 -ac 2 -c:a pcm_s16le", "noise.wav");
        let mut list: Vec<(usize, AudioFormat, AacEncoder)> = Vec::new();
        for k in 0..=sources.len() {
            list.extend(AudioFormat::ALL.map(|f| (k, f, AacEncoder::Ffmpeg)));
            list.extend(ca::available().then_some((k, AudioFormat::Aac, AacEncoder::CoreAudio)));
        }
        let go = AtomicBool::new(false);
        let one = |(k, f, aac): (usize, AudioFormat, AacEncoder)| {
            let name = sources.get(k).map_or("noise.wav", |s| s.0);
            let (src, what) = (dir.join(name), format!("{name} → {} {aac:?}", f.name()));
            let out = dir.join(format!("{k}{aac:?}{}", f.ext())).with_extension(f.ext());
            let look = crate::look::look(&src).unwrap();
            if k == sources.len() {
                // 1 MB に収める
                let w = Want { limits: [Some(1); 4], custom: Custom { audio: AudioMode::Convert(f), ..Want::default().custom }, purpose: Purpose::Custom, ..Default::default() };
                let d = decide(&look, &[true], Fix::AUTO, &w, aac);
                let o = d.plan.outputs.first().unwrap_or_else(|| panic!("{what}: {:?}", d.plan.refused));
                let out = out.with_extension(format!("small.{}", o.ext));
                run(&ff, None, &src, &out, &fill(&o.args, &src, &out), 60.0, &go, &mut |_| {}).unwrap_or_else(|e| panic!("{what}: {e}"));
                let bytes = std::fs::metadata(&out).unwrap().len();
                println!("{what}: {bytes} バイト {:?}", d.notes);
                assert!((400_000..=1_000_000).contains(&bytes), "{what}: {bytes}");
                return;
            }
            let (_, _, _, channels, at, _) = sources[k];
            let p = plan(&look.streams, &[], Target::Audio(f), aac);
            run(&ff, None, &src, &out, &fill(&p.outputs[0].args, &src, &out), 2.0, &go, &mut |_| {}).unwrap_or_else(|e| panic!("{what}: {e}"));
            let s = cut::streams(&out).unwrap().remove(0);
            assert!(s.codec == f.codec() || f == AudioFormat::Wav && s.codec.starts_with("pcm_s"), "{what}: {}", s.codec);
            let stereo = matches!(f, AudioFormat::Wma | AudioFormat::Mp3 | AudioFormat::Mp2);
            assert!(s.channels == if stereo { channels.min(2) } else { channels } || name == "four.wav", "{what}: {} チャンネル", s.channels);
            // 真ん中の 1 秒の、チャンネルごとの大きさ
            let o = quiet(&ff).args(["-v", "error", "-i"]).arg(&out).args(["-f", "f32le", "-"]).output().unwrap().stdout;
            let pcm: Vec<f32> = o.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
            let (n, len) = (s.channels as usize, pcm.len() as f64 / s.channels as f64 / s.sample_rate as f64);
            let middle: Vec<&[f32]> = pcm.chunks_exact(n).skip(s.sample_rate as usize / 2).take(s.sample_rate as usize).collect();
            let loud: Vec<f64> = (0..n).map(|c| (middle.iter().map(|x| x[c] as f64 * x[c] as f64).sum::<f64>() / middle.len() as f64).sqrt()).collect();
            println!("{what}: {n} チャンネル {} Hz {len:.3} 秒 {loud:.3?}", s.sample_rate);
            assert!((len - 2.0).abs() < 0.2, "{what}: {len} 秒");
            let top = (0..n).max_by(|a, b| loud[*a].total_cmp(&loud[*b])).unwrap();
            assert!(loud[top] > 0.05, "{what}: 音が消えた {loud:?}");
            if name != "four.wav" {
                assert!(top == if stereo && channels > 2 { 0 } else { at as usize } && loud.iter().enumerate().all(|(c, l)| c == top || *l < loud[top] / 10.0), "{what}: 鳴る場所 {loud:?}");
            }
        };
        let next = std::sync::atomic::AtomicUsize::new(0);
        std::thread::scope(|s| {
            for _ in 0..6 {
                s.spawn(|| while let Some(x) = list.get(next.fetch_add(1, Ordering::Relaxed)) { one(*x) });
            }
        });
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// `same_as_ffmpeg` の、素材 1 つの分。違う所を `bad` に足す
    fn compare_all(ff: &Path, src: &Path, dir: &Path, real: bool, bad: &mut Vec<String>) {
        use crate::plan::{AacEncoder, AudioMode, Target, VIDEO_FORMATS, fill, plan};
        let name = src.file_name().unwrap().to_string_lossy();
        let streams = cut::streams(src).unwrap();
        let video: Vec<usize> = streams.iter().filter(|s| s.kind == StreamKind::Video).map(|s| s.index).collect();
        type Packets = Vec<(usize, Option<i64>, Option<i64>, usize, bool)>;
        let look = |p: &Path| -> (Packets, Vec<String>) {
            let mut i = lemonteavideo_media::ffmpeg::format::input(p).unwrap();
            let mut tags: Vec<String> = i.streams().map(|s| format!("{:?} {:?} {}", s.parameters().id(), s.metadata().get("language"), s.time_base())).collect();
            tags.push(format!("{:?} {}", i.metadata().get("title"), i.duration()));
            (i.packets().map(|(s, p)| (s.index(), p.pts(), p.dts(), p.size(), p.is_key())).collect(), tags)
        };
        let go = AtomicBool::new(false);
        let mut done = 0;
        for f in VIDEO_FORMATS.iter().enumerate().filter(|f| ["mp4", "mov", "mkv"].contains(&f.1.ext)) {
            for audio in [AudioMode::Keep, AudioMode::Remove, AudioMode::Convert(crate::plan::AudioFormat::Aac), AudioMode::Convert(crate::plan::AudioFormat::Flac)] {
                // 大きなファイルでは、1 つの組だけを確かめる (例: 「MP4 Keep」)
                if std::env::var("LTV_CONVERT_ONLY").is_ok_and(|o| !format!("{} {audio:?}", f.1.ext).eq_ignore_ascii_case(&o)) {
                    continue;
                }
                let p = plan(&streams, &[], Target::Video { format: f.0, video: true, audio }, AacEncoder::Ffmpeg);
                let Some(o) = p.outputs.first() else { continue };
                done += 1;
                let (mine, theirs) = (dir.join(format!("mine.{}", o.ext)), dir.join(format!("theirs.{}", o.ext)));
                let r = quiet(ff).args(["-v", "error"]).args(fill(&o.args, src, &theirs)).output().unwrap();
                assert!(r.status.success(), "{} {audio:?}: {} {}", f.1.label, r.status, String::from_utf8_lossy(&r.stderr));
                let args = fill(&o.args, src, &mine);
                let job = copy_job(&args, &video, true).unwrap_or_else(|| panic!("{args:?}"));
                assert_eq!(job.rest.is_some(), args.iter().any(|a| a.starts_with("-c:a")));
                run_copy(ff, None, src, &mine, &job, 5.0, None, &go, &mut |_| {}, &mut false).unwrap();
                let (a, b) = (look(&mine), look(&theirs));
                println!("{name} → {} {audio:?}: パケット {} 同じ {}", f.1.label, a.0.len(), a == b);
                if a != b {
                    bad.push(format!("{name} → {} {audio:?}: {:?} と {:?} / 違う所 {:?}", f.1.label, a.1, b.1, a.0.iter().zip(&b.0).find(|(x, y)| x != y)));
                    continue;
                }
                if o.ext != "mkv" && !real {
                    let front = |b: &[u8]| {
                        let at = |k: &[u8]| b.windows(4).position(|w| w == k).unwrap();
                        at(b"moov") < at(b"mdat")
                    };
                    let (bytes, want) = (std::fs::read(&mine).unwrap(), std::fs::read(&theirs).unwrap());
                    assert!(front(&bytes), "目次が先頭にない");
                    if job.rest.is_none() {
                        // 小さなファイルは、ffmpeg.exe と 1 バイトも違わない (目次の余りを残さない)
                        assert!(bytes == want, "{} {audio:?}: 大きさ {} と {}", f.1.label, bytes.len(), want.len());
                        // 大きなファイルのように、目次の場所を先に空ける形と、それが足りなかったとき
                        let other = dir.join(format!("other.{}", o.ext));
                        let order: Vec<(usize, usize)> = job.order.iter().flatten().map(|s| (0, *s)).collect();
                        for (room, same) in [(4 << 20, false), (1 << 20, true)] {
                            let opts = remux::Options { faststart: true, room: Some(room), tags: job.tags.clone(), ..Default::default() };
                            remux::copy(&[remux::Input { path: src.to_path_buf(), ..Default::default() }], &order, &other, opts, &go, &mut |_| {}).unwrap();
                            let made = std::fs::read(&other).unwrap();
                            assert!(look(&other) == b && front(&made) && (made == want) == same, "目次の場所 {room}");
                        }
                    }
                }
            }
        }
        assert!(real || done >= 7, "{name}: {done}");
    }

    /// 速さを ffmpeg.exe だけのときと比べる (普段は流さない。リリース版で)。`LTV_CONVERT_FILE` を MP4 (音声は AAC) にして `LTV_CONVERT_DIR` に書いて消す。
    /// `LTV_CONVERT_WAYS`: app (今の変換)・exe (ffmpeg.exe だけ)・force (HDD でなくても、映像をアプリの中で写す)
    #[test]
    #[ignore]
    fn convert_speed() {
        use crate::plan::{AacEncoder, AudioFormat, AudioMode, Target, fill, plan};
        let var = |k: &str| std::env::var(k).unwrap_or_else(|_| panic!("{k} を指定する"));
        let (ff, go) = (lemonteavideo_media::builder::find_ffmpeg(), AtomicBool::new(false));
        let out = PathBuf::from(var("LTV_CONVERT_DIR")).join("ltv_speed_test.mp4");
        for (way, src) in var("LTV_CONVERT_WAYS").split(',').zip(var("LTV_CONVERT_FILE").split(';').cycle()) {
            let src = PathBuf::from(src);
            let secs = lemonteavideo_media::probe::probe(&src).unwrap().duration.as_f64();
            let p = plan(&cut::streams(&src).unwrap(), &[], Target::Video { format: 0, video: true, audio: AudioMode::Convert(AudioFormat::Aac) }, AacEncoder::Ffmpeg);
            let args = fill(&p.outputs[0].args, &src, &out);
            let t = std::time::Instant::now();
            if way == "force" {
                let video: Vec<usize> = cut::streams(&src).unwrap().iter().filter(|s| s.kind == StreamKind::Video).map(|s| s.index).collect();
                let mut last = 0.0;
                let on = &mut |p: f64| {
                    for (at, what) in [(0.35, "音声を写し終えた"), (0.45, "変換し終えた")] {
                        if last < at && p >= at {
                            println!("  {what} {:.1} 秒", t.elapsed().as_secs_f64());
                        }
                    }
                    last = p;
                };
                run_copy(&ff, None, &src, &out, &copy_job(&args, &video, true).unwrap(), secs, None, &go, on, &mut false).unwrap();
            } else if way == "app" {
                println!("アプリの中で写す: {}", fast_job(&args, &src, &out).is_some());
                run(&ff, None, &src, &out, &args, secs, &go, &mut |_| {}).unwrap();
            } else {
                ffmpeg(&ff, &args, secs, &go, &mut |_| {}).unwrap();
                std::fs::File::options().write(true).open(&out).unwrap().sync_all().unwrap();
            }
            let (s, mb) = (t.elapsed().as_secs_f64(), std::fs::metadata(&out).unwrap().len() as f64 / 1048576.0);
            println!("変換 {way} {:6.1} MB/s ({mb:.0} MB、{s:.1} 秒)", mb / s);
            std::fs::remove_file(&out).unwrap();
        }
    }

    #[test]
    fn slots_and_bitrate() {
        let a: Vec<String> = ["-c", "copy", "-c:a:1", "aac_at", "-b:a:1", "256k", "-c:a", "aac_at"].map(String::from).to_vec();
        assert_eq!(audio_codec_slots(&a, "aac_at"), vec![Some(1), None]);
        let b = |n| ca::Settings::from_args(&a, Some(n)).unwrap().bitrate;
        assert_eq!(b(1), 256_000);
        assert_eq!(b(0), 320_000);
        // モード・品質も CoreAudio に渡す（Mac 版の ffmpeg と同じ書き方）
        let v: Vec<String> = ["-c:a", "aac_at", "-q:a:1", "4", "-aac_at_quality", "1"].map(String::from).to_vec();
        let s = ca::Settings::from_args(&v, Some(1)).unwrap();
        assert_eq!((s.mode, s.vbr_q, s.quality), (ca::Mode::Vbr, 4, 1));
    }
}
