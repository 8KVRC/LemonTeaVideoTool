//! 書き出し（レンダリング）。
//!
//! 1. 音声: タイムラインの音声（マルチカメラの音声モードに従う）を、タイムラインのサンプリングレート・チャンネルの並び（`mixer::mix_layout`）で、
//!    「音声の内部処理」の型（32-bit float → f32、64-bit float → f64）の一時ファイルにミックス。
//!    ビットパーフェクトのときはミックスせず、素材のサンプルを素材と同じ形式のまま並べる（`bitperfect`）
//! 2. 映像: 各フレームの時刻でアクティブなクリップを元素材からデコード → シーケンス解像度へ縮小 →
//!    色差・ビット深度に合わせた生フレーム（`Chroma::pix_fmt_depth`）を ffmpeg の標準入力へ流す
//! 3. ffmpeg が映像（標準入力）と音声（一時ファイル）をエンコード・多重化する
//!
//! エンコーダー設定はプリセット（計画書のコマンド）か、ユーザー指定の引数をそのまま使う。
//! 音声が `-c:a aac_at`（CoreAudio AAC）のときは、音声だけ先に CoreAudio で符号化し、ffmpeg では `-c:a copy` で多重化する
//! （`apply_coreaudio_aac`。Mac 版の ffmpeg と同じ書き方）。
// GPU の部品だけが使うもの (帯に分ける計算など) が余る
#![cfg_attr(ltv_legacy, allow(dead_code))]

#[macro_use]
extern crate lemonteavideo_i18n;

mod bands;
pub mod bitperfect;
pub mod compose;
pub mod custom;
pub mod decor;
pub mod festive;
mod fruit;

/// rayon の全体のプール（合成・文字の縁取り）のスレッドの数を決める（`cpu::compose_threads`。既定は rayon のまま）。
/// プラグインが作るスレッド・子プロセスを載せ分けに合わせる関数も渡す（`lemonteavideo_plugin::threads`）。
/// 最初に合成する前に呼ぶ（プラグインを調べる前にも）。2 回目以降・すでにプールがあるときは何もしない
pub fn init_threads() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        use lemonteavideo_media::cpu;
        lemonteavideo_plugin::threads::set_hooks(lemonteavideo_plugin::threads::Hooks {
            current: cpu::work_token,
            enter: cpu::enter_token,
            count: cpu::token_threads,
            place_child_background: |c| {
                // 調べている途中でアプリが終わったら、調べる子も終わる (固まるプラグインの子が残って exe をつかみ続けないように)
                lemonteavideo_media::child::tie(c);
                cpu::place_child(c, cpu::Work::Background);
            },
        });
        let n = lemonteavideo_media::cpu::compose_threads();
        let fg = lemonteavideo_media::cpu::placement_on() && lemonteavideo_media::cpu::Topology::get().set_ids(lemonteavideo_media::cpu::Work::Foreground).is_some() && std::env::var_os("LEMONTEAVIDEO_COMPOSE_FOREGROUND").is_some();
        if n.is_some() || fg {
            let mut b = rayon::ThreadPoolBuilder::new().num_threads(n.unwrap_or(0));
            if fg {
                b = b.start_handler(|_| lemonteavideo_media::cpu::place_thread(lemonteavideo_media::cpu::Work::Foreground));
            }
            let _ = b.build_global();
        }
    });
}
mod eyes;
pub mod fonts;
pub mod fx;
pub mod finish;
#[cfg(not(ltv_legacy))]
pub mod gpu;
/// 古い Windows 向けの版 (docs/LEGACY.md): GPU で合成する部品を入れない。いつも「使えない」と答える
#[cfg(ltv_legacy)]
#[path = "gpu_none.rs"]
pub mod gpu;
pub mod hdr;
pub mod html;
pub mod limiter;
pub mod loudness;
pub mod mixer;
pub mod presets;
pub mod tile_pipes;
pub mod sphere;
#[cfg(not(ltv_legacy))]
mod wgsl;
mod vrview;
pub mod wide;
pub mod scopes;
#[cfg(all(windows, not(ltv_legacy)))]
pub mod share;
pub mod shatter;
pub mod stage;
mod strokes;
pub mod silence;
pub mod sites;
pub mod stabilize;
pub mod svg;
pub mod svg_import;
pub mod tap;
pub mod text;
mod text_row;
pub mod textfx;
pub mod textown;
pub mod textshow;
pub mod timeline;
pub mod vector;

use anyhow::{Context, Result, bail};
use lemonteavideo_core::{Project, Rational};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;
use lemonteavideo_media::master::Alpha;
use lemonteavideo_media::sample::Sample;
use timeline::TimelineView;

/// 以前の書き出しのサンプリングレート（今はタイムラインの設定 `SequenceSettings::sample_rate` に従う）
pub const AUDIO_RATE: u32 = 48000;

/// 書き出しの音声の一時ファイルの形式
#[derive(Debug, Clone)]
pub struct AudioInput {
    /// ffmpeg の生の入力の形式（`-f`。f32le / f64le / ビットパーフェクトなら素材の形式）
    pub raw: &'static str,
    pub rate: u32,
    pub channels: u32,
    /// チャンネルの並び（ffmpeg の表記。`None` ならチャンネル数から ffmpeg が決める）
    pub layout: Option<String>,
}

impl AudioInput {
}

pub struct ExportSpec {
    pub timeline_id: String,
    pub output: PathBuf,
    pub ffmpeg: PathBuf,
    /// エンコーダー引数（`-c:v ...` 以降。入力・出力ファイルは含まない）
    pub encoder_args: Vec<String>,
    /// 書き出し範囲（タイムライン秒）。None なら全体
    pub range: Option<(f64, f64)>,
    /// 出力解像度。None ならシーケンス設定
    pub size: Option<(u32, u32)>,
    /// 元素材の代わりにプロキシを使う（下書き書き出し・テスト用）
    pub use_proxy: bool,
    /// 動画の素材を何で読むか（CPU・自動 (GPU のメモリの空きで振り分け)・GPU のデコーダー）
    pub decode: lemonteavideo_media::vram::DecodeMode,
    /// 中止の要求（GUI の「中止」ボタン用）
    pub cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    /// 色差の間引き（None ならシーケンス設定）
    pub chroma: Option<lemonteavideo_core::Chroma>,
    /// ビット深度（None ならシーケンス設定）
    pub bit_depth: Option<lemonteavideo_core::BitDepth>,
    /// チャプター（「チャプターとして書き出す」マーカー）を動画に埋め込む
    pub chapters: bool,
    /// 合成に使う GPU の装置（None なら CPU で合成する）。GPU で合成できないとき・途中で失敗したときは CPU で合成する
    pub gpu: Option<gpu::Gpu>,
    /// 書き出しのフレームレート（None ならタイムラインの設定）。タイムラインより高い値はタイムラインの値にする（`out_frame_rate`）
    pub frame_rate: Option<Rational>,
    /// HDR・広い色域のタイムラインを SDR にする（legacy。古い機器は HDR を正しく映せない）
    pub sdr: bool,
    /// 透過（何も置いていない所・半透明の所）の書き出し方
    pub alpha: Alpha,
}

impl ExportSpec {
    /// アルファマットの動画の場所（出すときだけ）: `動画.mov` → `動画.alpha.mov`
    fn matte(&self) -> Option<PathBuf> {
        self.alpha.is_matte().then(|| lemonteavideo_core::io::alpha_matte_path(&self.output))
    }

    /// 中止フラグなども含めた複製（引数の差し替え用）
    fn clone_light(&self) -> ExportSpec {
        ExportSpec {
            timeline_id: self.timeline_id.clone(),
            output: self.output.clone(),
            ffmpeg: self.ffmpeg.clone(),
            encoder_args: self.encoder_args.clone(),
            range: self.range,
            size: self.size,
            use_proxy: self.use_proxy,
            decode: self.decode,
            cancel: self.cancel.clone(),
            chroma: self.chroma,
            bit_depth: self.bit_depth,
            chapters: self.chapters,
            gpu: self.gpu.clone(),
            frame_rate: self.frame_rate,
            sdr: self.sdr,
            alpha: self.alpha,
        }
    }

    fn is_cancelled(&self) -> bool {
        self.cancel.as_ref().is_some_and(|c| c.load(std::sync::atomic::Ordering::Relaxed))
    }
}

/// 書き出しの結果
#[derive(Debug, Clone, Default)]
pub struct ExportReport {
    /// 合成せずに素材をそのまま使ったフレーム数 / 合成したフレーム数
    pub fast_frames: u64,
    pub composed_frames: u64,
    /// 計測（秒）: CPU で合成したときは デコード / 描画 / トラックの合成 / 色変換、
    /// GPU で合成したときは デコードと送る / 合成の命令を作って送る（デコードを含む） / GPU の完了待ち / YUV の読み戻し
    pub prof: [f64; 4],
    /// 何で合成したか（「GPU (装置の名前)」「CPU」、GPU で合成できなかったときはその理由も）
    pub compositor: String,
    /// 最後まで GPU で合成したか
    pub gpu: bool,
    /// 指定の映像のエンコーダーが使えず、ほかのエンコーダーに差し替えたときの知らせ
    pub encoder_note: Option<String>,
    /// 実際に使った映像のエンコーダー（`-c:v` の値。差し替えたときは差し替えた先）
    pub video_encoder: String,
    /// 音声だけを書き出した（WAV (音声のみ) など。映像は合成していない）
    pub audio_only: bool,
    /// 音声を入れずに映像だけを書き出した（`-an`。書き出しの画面の「音声なし」）
    pub no_audio: bool,
    /// WAV を RF64 で書いた（4 GB を超える見込みのとき）
    pub rf64: bool,
    /// 書き出しに入らなかったもの（開けない・途中で読めなくなった音声、使えなかったプラグイン）
    pub warnings: Vec<String>,
    /// 一緒に書き出したアルファマットの動画
    pub matte: Option<PathBuf>,
    /// 素材をどちらで読んだか（「デコード (自動 ...): GPU 2 本 (...)・CPU 1 本 (...)」。CPU だけの指定・素材を読まなかったときは None）
    pub decode: Option<String>,
}

impl ExportReport {
    /// 書き出しの結果の 1 行（画面・MCP からの操作で同じ文）。`secs` はかかった秒数
    pub fn summary(&self, output: &Path, secs: f64) -> String {
        let how = if self.audio_only {
            if self.rf64 { tr!("音声のみ、RF64").to_string() } else { tr!("音声のみ").to_string() }
        } else if self.no_audio {
            tf!("音声なし、合成: {}", self.compositor)
        } else {
            tf!("合成: {}", self.compositor)
        };
        let warn = (!self.warnings.is_empty()).then(|| tf!("注意: {}", self.warnings.join(tr!("、"))));
        let matte = self.matte.as_ref().map(|m| tf!("アルファマット: {}", m.file_name().unwrap_or_default().to_string_lossy()));
        let notes: Vec<&str> = [matte.as_deref(), warn.as_deref(), self.encoder_note.as_deref(), self.decode.as_deref()].into_iter().flatten().collect();
        tf!("書き出しました: {} ({secs:.0} 秒、{how}){}", output.display(), notes.iter().map(|n| tf!("。{n}")).collect::<String>())
    }
}

#[derive(Debug, Clone, Default)]
pub struct Progress {
    /// 映像: エンコーダーが作り終えたフレーム（分からない書き方では、渡したフレーム）。マルチパスでは回ごとに数え直す
    pub frame: u64,
    pub total_frames: u64,
    pub elapsed: f64,
    pub phase: &'static str,
}

/// CPU で 1 フレームを合成するメモリがあるか（16384 を超える大きさのとき。足りなければその説明）。足りないまま作ると、本体ごと落ちる
fn cpu_compose_room(w: u32, h: u32) -> std::result::Result<(), String> {
    if w.max(h) <= 16384 {
        return Ok(());
    }
    let Some(free) = lemonteavideo_media::cpu::free_commit() else { return Ok(()) };
    // 途中の画像 2 枚（32-bit float の RGBA）と、読んだ素材・出力
    let need = w as u64 * h as u64 * (16 * 2 + 4 + 4);
    if need < free / 10 * 9 {
        return Ok(());
    }
    Err(tf!("約 {:.0} GB 必要、空き {:.0} GB", need as f64 / 1e9, free as f64 / 1e9))
}

/// CPU で合成する大きな書き出し（16384 を超えて、GPU の合成を使わないとき）で、合成が要る所があるとき、メモリが足りなければ始める前に断る。
/// 全画面の映像 1 本だけの所は合成しないので、そのまま書ける
fn check_compose_memory(project: &Project, timeline_id: &str, t0: Rational, t1: Rational, w: u32, h: u32) -> Result<()> {
    let Err(why) = cpu_compose_room(w, h) else { return Ok(()) };
    let view = TimelineView::new(project, timeline_id)?;
    let mut at: Vec<Rational> = vec![t0];
    for c in project.sequence(timeline_id).into_iter().flat_map(|s| &s.tracks).filter(|t| t.kind == lemonteavideo_core::TrackKind::Video && !t.muted).flat_map(|t| &t.clips) {
        at.extend([c.start, c.start + (c.end() - c.start) / Rational::integer(2), c.end()]);
    }
    let composed = at.into_iter().filter(|t| *t >= t0 && *t < t1).any(|t| compose::Compositor::simple(&view.frame_at_r(t)).is_none());
    if composed {
        bail!(
            tf!("{w}x{h} を CPU で合成するメモリが足りません ({why})。GPU で合成するか、書き出す大きさを 16K 以下にするか、文字・フェード・エフェクトのない所だけを書き出してください")
        );
    }
    Ok(())
}

/// ffmpeg に渡す完全な引数を作る
/// `pix_fmt`: 送る生フレームの形式（yuv420p / yuv422p10le など）
pub fn ffmpeg_args(spec: &ExportSpec, w: u32, h: u32, fps: Rational, audio_raw: &Path, audio: &AudioInput, pix_fmt: &str, chapters: Option<&Path>) -> Vec<String> {
    let mut a: Vec<String> = ["-hide_banner", "-y", "-loglevel", "error", "-f", "rawvideo", "-pix_fmt", pix_fmt].map(String::from).to_vec();
    a.extend(["-s".into(), format!("{w}x{h}"), "-framerate".into(), fps.to_string(), "-i".into(), "-".into()]);
    a.extend(["-f".to_string(), audio.raw.to_string(), "-ar".to_string(), audio.rate.to_string()]);
    match &audio.layout {
        Some(l) => a.extend(["-ch_layout".to_string(), l.clone()]),
        None => a.extend(["-ac".to_string(), audio.channels.to_string()]),
    }
    a.push("-i".to_string());
    a.push(audio_raw.to_string_lossy().into_owned());
    a.extend(["-map", "0:v", "-map", "1:a"].map(String::from));
    if let Some(c) = chapters {
        // FFMETADATA のチャプターだけを使う（タイトルなどのメタデータは付けない）
        let i = a.iter().position(|x| x == "-map").unwrap();
        a.splice(i..i, ["-f".to_string(), "ffmetadata".to_string(), "-i".to_string(), c.to_string_lossy().into_owned()]);
        a.extend(["-map_chapters", "2"].map(String::from));
    }
    a.extend(spec.encoder_args.iter().cloned());
    a.push(spec.output.to_string_lossy().into_owned());
    a
}

/// GPU のエンコーダー（NVENC・QSV・AMF）が 1 枚で扱える大きさの上限（HEVC・AV1。H.264 は 4096）
pub const GPU_ENCODE_MAX: u32 = 8192;

/// 書き出しをタイルに分けるときの格子（列, 行）。GPU のエンコーダーで、幅か高さが `GPU_ENCODE_MAX` を超えるとき。
/// タイルの幅・高さが偶数で割り切れる分け方にする（4:2:0 の色差を切れ目でずらさない）。分けられなければ None。
/// `LEMONTEAVIDEO_EXPORT_TILES=2x2` で分け方を決める（確かめ用。CPU のエンコーダー・小さい大きさでも分ける）
pub fn export_tile_grid(args: &[String], w: u32, h: u32) -> Option<(u32, u32)> {
    if let Some((c, r)) = std::env::var("LEMONTEAVIDEO_EXPORT_TILES").ok().and_then(|v| {
        let (c, r) = v.trim().split_once(['x', 'X'])?;
        Some((c.trim().parse::<u32>().ok()?, r.trim().parse::<u32>().ok()?))
    }) {
        return (c >= 1 && r >= 1 && c * r >= 2 && w % (c * 2) == 0 && h % (r * 2) == 0).then_some((c, r));
    }
    let gpu = args.windows(2).any(|a| a[0].starts_with("-c:v") && (a[1].ends_with("_nvenc") || a[1].ends_with("_qsv") || a[1].ends_with("_amf")));
    if !gpu || (w <= GPU_ENCODE_MAX && h <= GPU_ENCODE_MAX) {
        return None;
    }
    let pick = |n: u32| (n.div_ceil(GPU_ENCODE_MAX)..=n / 2).find(|k| n % (k * 2) == 0 && n / k <= GPU_ENCODE_MAX);
    Some((pick(w)?, pick(h)?))
}

/// タイル（`cols` x `rows`）の名前: 位置（2x2 なら TL / TR / BL / BR、ほかは r0c1）と、全体の中の位置（幅x高さ+X+Y）。
/// 読むときは `lemonteavideo_media::tiles` がこの名前から並びを読む
pub fn tile_title(w: u32, h: u32, cols: u32, rows: u32, c: u32, r: u32) -> String {
    let (tw, th) = (w / cols, h / rows);
    let pos = if (cols, rows) == (2, 2) { ["TL", "TR", "BL", "BR"][(r * 2 + c) as usize].to_string() } else { format!("r{r}c{c}") };
    format!("{pos} {cols}x{rows} {w}x{h} {tw}x{th}+{}+{}", c * tw, r * th)
}

/// `ffmpeg_args` の映像（`-map 0:v`）を、`cols` x `rows` のタイルに切った映像トラックにする（行の順、行の中は列の順。
/// title に `tile_title`）。エンコーダーの引数（`-c:v` など）はタイルごとに同じものが効く
pub fn tile_output_args(args: &mut Vec<String>, w: u32, h: u32, cols: u32, rows: u32) {
    let Some(i) = args.windows(2).position(|a| a[0] == "-map" && a[1] == "0:v") else { return };
    let (tw, th) = (w / cols, h / rows);
    let n = cols * rows;
    let mut fc = format!("[0:v]split={n}");
    for k in 0..n {
        fc.push_str(&format!("[s{k}]"));
    }
    let mut maps = Vec::new();
    let mut meta = Vec::new();
    for r in 0..rows {
        for c in 0..cols {
            let k = r * cols + c;
            fc.push_str(&format!(";[s{k}]crop={tw}:{th}:{}:{}[t{k}]", c * tw, r * th));
            maps.extend(["-map".to_string(), format!("[t{k}]")]);
            meta.extend([format!("-metadata:s:v:{k}"), format!("title={}", tile_title(w, h, cols, rows, c, r))]);
        }
    }
    let mut rep = vec!["-filter_complex".to_string(), fc];
    rep.extend(maps);
    args.splice(i..i + 2, rep);
    let out = args.pop().unwrap();
    args.extend(meta);
    args.push(out);
}

/// 書き出しの知らせ: 手ブレ補正の動きの解析が足りない素材（なければ None）。GUI・コマンドライン・MCP からの操作で同じ文
pub fn stabilize_note(project: &Project, seq_id: &str) -> Option<String> {
    let m = stabilize::missing(project, seq_id);
    (!m.is_empty()).then(|| tf!("手ブレ補正の動きの解析が終わっていない素材があり、解析していない所は補正なしで書き出しました: {}", m.iter().map(|(n, c)| format!("{n} ({:.0}%)", c * 100.0)).collect::<Vec<_>>().join(tr!("、"))))
}

/// 書き出しに付けるタイムコード（`start_frame` フレーム目の時刻。`HH:MM:SS:FF`、ドロップフレームなら `HH:MM:SS;FF`）。
/// ffmpeg は 1 秒 255 フレームを超えるタイムコードを扱えない (mp4 が壊れる) ので、そのレートでは None
pub fn start_timecode(settings: &lemonteavideo_core::SequenceSettings, start_frame: i64) -> Option<String> {
    (lemonteavideo_core::time::nominal_fps(settings.frame_rate) <= 255).then(|| lemonteavideo_core::time::timecode(start_frame, settings.frame_rate, settings.drop_frame()))
}

/// 書き出しのフレームレート: 指定 (`want`) があればそれ、なければタイムラインの値。タイムラインより高い値は使わない (タイムラインの値にする)
pub fn out_frame_rate(seq_fps: Rational, want: Option<Rational>) -> Rational {
    want.filter(|r| r.num() > 0 && *r < seq_fps).unwrap_or(seq_fps)
}

/// コマンドライン・MCP からの操作の書き出しのフレームレートの指定（"30"・"30000/1001"・"29.97"）を読む。
/// タイムラインより高い値は断る。タイムラインと同じなら None（タイムラインの設定のまま）
pub fn parse_out_frame_rate(text: &str, seq_fps: Rational) -> std::result::Result<Option<Rational>, String> {
    let mut r: Rational = text.parse().map_err(|e| format!("{e}"))?;
    // 小数の NTSC (29.97・59.94 など) は n/1.001 に
    if r.den() != 1 {
        if let Some(n) = [24i64, 30, 48, 60, 120, 240].into_iter().find(|n| ((*n as f64 / 1.001) - r.as_f64()).abs() < 0.006) {
            r = Rational::new(n * 1000, 1001);
        }
    }
    if r.num() <= 0 {
        return Err(tf!("フレームレートは正の数です: {text}"));
    }
    if r > seq_fps {
        return Err(tf!("タイムライン ({:.3} fps) より高いフレームレート ({:.3} fps) では書き出せません", seq_fps.as_f64(), r.as_f64()));
    }
    Ok((r != seq_fps).then_some(r))
}

/// 書き出しの間の一時ファイル（音声・チャプターなど。どの道で終わっても、捨てるときに消す）
#[derive(Default)]
struct TempFiles(Vec<PathBuf>);

impl TempFiles {
    /// 一時フォルダの新しい名前（音声は、仕上げの途中の写しの名前も覚える）
    fn path(&mut self, name: &str, ext: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("lemonteavideo-{name}-{}-{}.{ext}", std::process::id(), began_nanos()));
        self.0.push(p.with_extension("fin.pcm"));
        self.0.push(p.clone());
        p
    }
}

impl Drop for TempFiles {
    fn drop(&mut self) {
        for p in &self.0 {
            let _ = std::fs::remove_file(p);
        }
    }
}

/// 映像のエンコーダーのすぐ後ろに `-profile:v` を足す（`-c:a` より後ろに足すと、`presets::ensure_encoder` が別のエンコーダーに
/// 差し替えたときにも残って、そのエンコーダーが受け取れずに失敗する）
fn add_profile(args: &mut Vec<String>, profile: &str) {
    let at = args.iter().position(|a| a == "-c:v" || a == "-vcodec" || a == "-codec:v").map_or(args.len(), |i| (i + 2).min(args.len()));
    args.splice(at..at, ["-profile:v".to_string(), profile.to_string()]);
}

/// 中止されたら ffmpeg を止める見張り（捨てるとやめる）。保存先が固まって ffmpeg が標準入力を読まなくなると、書き込みが
/// 戻らず、中止を確かめる所まで来ないため。止めるのは渡された（自分で起動した）ffmpeg だけ
struct KillOnCancel(std::sync::Arc<std::sync::atomic::AtomicBool>);

impl KillOnCancel {
    fn watch(child: &std::process::Child, cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>) -> KillOnCancel {
        use std::sync::atomic::Ordering;
        let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        if let (Some(cancel), Some(k)) = (cancel, lemonteavideo_media::child::Killer::new(child)) {
            let done = done.clone();
            std::thread::spawn(move || {
                while !done.load(Ordering::Relaxed) {
                    if cancel.load(Ordering::Relaxed) {
                        k.kill();
                        return;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
            });
        }
        KillOnCancel(done)
    }
}

impl Drop for KillOnCancel {
    fn drop(&mut self) {
        self.0.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

/// 途中で抜けても残さないように、捨てるときに止めて待つ ffmpeg
struct Encoder(std::process::Child);

impl Drop for Encoder {
    fn drop(&mut self) {
        if !matches!(self.0.try_wait(), Ok(Some(_))) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

pub use lemonteavideo_media::folders::free_space;

fn gb(n: u64) -> String {
    format!("{:.1} GB", n as f64 / 1e9)
}

/// 音声の一時ファイル（`need` バイト）が一時フォルダのドライブに入るか。入らなければ、どこが足りないかを書いたエラー
fn check_temp_space(need: u64) -> Result<()> {
    let dir = std::env::temp_dir();
    if let Some(free) = free_space(&dir).filter(|f| *f < need) {
        bail!(tf!("音声の一時ファイルを置く場所の空きが足りません (必要 {}、空き {}): {}", gb(need), gb(free), dir.display()));
    }
    Ok(())
}

/// 書き出しを始める前に、出力先を確かめる: プロジェクトの素材・プロキシ・LUT そのものでないか（上書きで素材を失わないように）、
/// フォルダがあって書けるか（何分もミックスしたあとに失敗しないように）
fn check_output(project: &Project, output: &Path) -> Result<()> {
    // NUL・パイプなど、ファイルでない出力先
    let Some(name) = output.file_name() else { bail!(tf!("出力先のファイル名がありません: {}", output.display())) };
    if name.eq_ignore_ascii_case("NUL") || output.to_string_lossy().starts_with(r"\\.\") {
        return Ok(());
    }
    if let Ok(out) = output.canonicalize() {
        if out.is_dir() {
            bail!(tf!("出力先と同じ名前のフォルダがあります: {}", output.display()));
        }
        // ほかのソフトで開いていると、作り終えてから置き換えられない
        lemonteavideo_core::io::replaceable(&out).map_err(|e| anyhow::anyhow!(tf!("{} を置き換えられません。ほかのソフトで開いていれば閉じるか、別の名前にしてください ({e})", output.display())))?;
        let used = project.media.iter().flat_map(|m| m.proxy_files().into_iter().chain([m.path.clone()])).chain(project.lut_paths());
        for p in used {
            let p = PathBuf::from(p);
            if p.file_name().is_some() && p.canonicalize().is_ok_and(|c| c == out) {
                bail!(tf!("出力先が、このプロジェクトで使っている素材と同じファイルです。別の名前にしてください: {}", output.display()));
            }
        }
    }
    let dir = match output.parent() {
        Some(d) if !d.as_os_str().is_empty() => d.to_path_buf(),
        _ => PathBuf::from("."),
    };
    if !dir.is_dir() {
        bail!(tf!("出力先のフォルダがありません: {}", dir.display()));
    }
    let probe = dir.join(format!(".lemonteavideo-{}-{}.tmp", std::process::id(), began_nanos()));
    match std::fs::OpenOptions::new().write(true).create_new(true).open(&probe) {
        Ok(f) => {
            drop(f);
            let _ = std::fs::remove_file(&probe);
            Ok(())
        }
        Err(e) => bail!(tf!("出力先のフォルダに書き込めません: {} ({e})", dir.display())),
    }
}

/// 出力先のファイルの今の状態（大きさと更新日時）
fn file_state(p: &Path) -> Option<(u64, Option<std::time::SystemTime>)> {
    std::fs::metadata(p).ok().filter(|m| m.is_file()).map(|m| (m.len(), m.modified().ok()))
}

/// 書き出す。失敗・中止したときは、書きかけの出力ファイル（再生できない・途中までのもの）を消す。前からあったファイルに
/// まだ触っていなければ残す
pub fn export(project: &Project, spec: &ExportSpec, progress: impl FnMut(&Progress)) -> Result<ExportReport> {
    check_output(project, &spec.output)?;
    let matte = spec.matte();
    if let Some(m) = &matte {
        check_output(project, m)?;
    }
    if let Some(why) = lemonteavideo_media::master::refuse_alpha(&spec.encoder_args, spec.alpha) {
        bail!(why);
    }
    let _awake = lemonteavideo_media::awake::Awake::new();
    // 前からあるファイルに重ねるとき: 同じフォルダの別の名前で書いて、できてから置き換える (失敗・中止しても、前のものが残る)。
    // アルファマットと 2 つで 1 組なので、どちらかでもあれば、2 つとも別の名前で書く
    if spec.output.is_file() || matte.as_ref().is_some_and(|m| m.is_file()) {
        let name = spec.output.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let tmp = spec.output.with_file_name(format!("~{}-{name}", std::process::id()));
        let made = ExportSpec { output: tmp.clone(), ..spec.clone_light() };
        let r = export_set(project, &made, progress).and_then(|r| mark_vr(project, &made, r));
        return match r {
            Ok(mut r) => {
                for (from, to) in [(Some(tmp), Some(spec.output.clone())), (made.matte(), matte.clone())] {
                    let (Some(from), Some(to)) = (from, to) else { continue };
                    std::fs::rename(&from, &to).with_context(|| tf!("{} に置き換えられません。書き出したものは {} にあります", to.display(), from.display()))?;
                }
                r.matte = matte;
                Ok(r)
            }
            Err(e) => {
                for f in [Some(tmp), made.matte()].into_iter().flatten() {
                    let _ = std::fs::remove_file(&f);
                }
                Err(e)
            }
        };
    }
    let files: Vec<PathBuf> = [Some(spec.output.clone()), matte.clone()].into_iter().flatten().collect();
    let before: Vec<_> = files.iter().map(|f| file_state(f)).collect();
    let mut r = export_set(project, spec, progress).and_then(|r| mark_vr(project, spec, r));
    match &mut r {
        Ok(r) => r.matte = matte,
        Err(_) => {
            for (f, before) in files.iter().zip(before) {
                let now = file_state(f);
                if now.is_some() && now != before {
                    let _ = std::fs::remove_file(f);
                }
            }
        }
    }
    r
}

/// アルファマットも出す書き出しで、何を作るか
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Part {
    /// 本体（アルファマットも出すなら、同時に）
    All,
    /// 本体だけ
    Body,
    /// アルファマットだけ（`ExportSpec::output` に）
    Matte,
}

/// 本体と、出すならアルファマットを書き出す。2 つのエンコーダーを同時に開けなければ（GPU のメモリが足りない・同時に開ける数の上限）、1 つずつ作る
fn export_set(project: &Project, spec: &ExportSpec, mut progress: impl FnMut(&Progress)) -> Result<ExportReport> {
    let r = export_passes(project, spec, Part::All, &mut progress);
    let (Some(matte), Err(e)) = (spec.matte(), &r) else { return r };
    let why = format!("{e:#}");
    let opening = ["Error while opening encoder", "OpenEncodeSessionEx", "out of memory", "CreateInputBuffer", "CreateBitstreamBuffer", "Cannot allocate memory"];
    if spec.is_cancelled() || !opening.iter().any(|w| why.contains(w)) {
        return r;
    }
    eprintln!("本体とアルファマットを同時に作れないので、1 つずつ作ります: {why}");
    let mut named = |name: &'static str, p: &Progress| progress(&Progress { phase: if p.phase == tr!("映像") { name } else { p.phase }, ..*p });
    let mut r = export_passes(project, spec, Part::Body, |p| named(tr!("映像 (本体)"), p))?;
    let mut only = ExportSpec { output: matte, encoder_args: lemonteavideo_media::passes::strip(&spec.encoder_args), chapters: false, ..spec.clone_light() };
    presets::drop_audio(&mut only.encoder_args);
    export_passes(project, &only, Part::Matte, |p| named(tr!("映像 (アルファマット)"), p))?;
    r.warnings.push(tr!("本体とアルファマットを同時に作れなかったので、1 つずつ作りました (GPU のメモリが足りないときなど)").into());
    Ok(r)
}

/// `export_inner` を 1 回、マルチパス（`passes::wanted`）なら 2 回通す。1 回目にも合成が要る（ffmpeg に同じ絵を 2 回渡す）
fn export_passes(project: &Project, spec: &ExportSpec, part: Part, mut progress: impl FnMut(&Progress)) -> Result<ExportReport> {
    use lemonteavideo_media::passes;
    if !passes::wanted(&spec.encoder_args) {
        return export_inner(project, spec, part, None, progress);
    }
    let once = || ExportSpec { encoder_args: passes::strip(&spec.encoder_args), ..spec.clone_light() };
    if passes::fit(&spec.encoder_args) != passes::Fit::Yes {
        let mut r = export_inner(project, &once(), part, None, progress)?;
        r.warnings.push(tr!("このエンコーダーと設定はマルチパスに対応していないので、1 回で作りました").into());
        return Ok(r);
    }
    let log = passes::Log::new("lemonteavideo-export-").context(tr!("マルチパスの記録を置けません"))?;
    // 1 回目は映像を調べるだけなので、音声は作らない
    let mut first = spec.clone_light();
    presets::drop_audio(&mut first.encoder_args);
    // 2 つの回は速さが大きく違うので、足し合わせずに、回ごとに 0 から数える
    let looked = export_inner(project, &first, part, Some((0, &log)), |p| progress(&Progress { phase: tr!("映像 (マルチパス 1 回目)"), ..*p }));
    match looked {
        Err(e) if !spec.is_cancelled() => {
            let mut r = export_inner(project, &once(), part, None, progress)?;
            r.warnings.push(tf!("マルチパスの 1 回目に失敗したので、1 回で作りました ({e:#})"));
            Ok(r)
        }
        Err(e) => Err(e),
        Ok(_) => export_inner(project, spec, part, Some((1, &log)), |p| {
            if p.phase == tr!("映像") {
                progress(&Progress { phase: tr!("映像 (マルチパス 2 回目)"), ..*p });
            } else {
                progress(p);
            }
        }),
    }
}

/// タイムラインが VR の動画なら、書き終えた動画にメタデータを付ける
fn mark_vr(project: &Project, spec: &ExportSpec, mut r: ExportReport) -> Result<ExportReport> {
    let vr = project.sequence(&spec.timeline_id).map(|s| s.settings.vr).unwrap_or_default();
    if vr.is_vr() && !r.audio_only && spec.output.is_file() {
        if lemonteavideo_media::vr::can_hold(&spec.output.extension().unwrap_or_default().to_string_lossy()) {
            let never = std::sync::atomic::AtomicBool::new(false);
            let cancel = spec.cancel.as_deref().unwrap_or(&never);
            // 空きが足りないなどで付けられなくても、書き上がった動画は残す（メタデータは、あとから「変換」でも付けられる）
            // アルファマットの動画も同じ形の絵なので、同じように付ける
            let done = [Some(spec.output.clone()), spec.matte()].into_iter().flatten().try_for_each(|f| lemonteavideo_media::vr::set(&f, vr, cancel).map(drop));
            match done {
                Err(e) if !cancel.load(std::sync::atomic::Ordering::Relaxed) => r.warnings.push(tf!("VR のメタデータを付けられませんでした。動画は書き出せています ({e})")),
                x => drop(x?),
            }
        } else {
            r.warnings.push(tr!("この形式には、VR のメタデータを付けられません (再生すると、平らな絵のままになります)").into());
        }
    }
    Ok(r)
}

/// `pass`: マルチパスの何回目か（0 か 1）と、その記録の置き場
fn export_inner(project: &Project, spec: &ExportSpec, part: Part, pass: Option<(usize, &lemonteavideo_media::passes::Log)>, mut progress: impl FnMut(&Progress)) -> Result<ExportReport> {
    // 素材の映像の処理（インターレース解除など）をデコーダーに登録する（コマンドライン版から書き出すときも）
    lemonteavideo_media::source_fx::sync_project(project);
    let view = TimelineView::new(project, &spec.timeline_id)?;
    let seq = project.sequence(&spec.timeline_id).unwrap();
    // 書き出しのフレームレート (タイムラインより低くしたときは、その間隔の時刻のフレームを書き出す)
    let fps = out_frame_rate(seq.settings.frame_rate, spec.frame_rate);
    let (w, h) = spec.size.unwrap_or((seq.settings.width, seq.settings.height));
    if w % 2 != 0 || h % 2 != 0 {
        bail!(tf!("解像度は偶数である必要があります: {w}x{h}"));
    }
    // 古い形式は、その形式で書ける大きさ・コマの数・色にする。ここからの w x h・fps は合成するもの、out はできあがり
    let finish = finish::plan(&spec.encoder_args, (w, h), fps, &seq.settings, spec.sdr);
    let limited = finish.as_ref().and_then(|f| f.limited((w, h), fps));
    let (out, out_rate) = finish.as_ref().map_or(((w, h), fps), |f| (f.out, f.rate));
    let ((w, h), fps) = finish.as_ref().map_or(((w, h), fps), |f| (f.canvas, f.fps));
    let view = view.with_frame_rate(fps);
    let dur = project.sequence_duration(seq).as_f64();
    let (t0, t1) = spec.range.unwrap_or((0.0, dur));
    // 範囲はタイムラインのコマの境目で (フレームレートを下げるとき、下げた間隔に合わせると、頭に前のカットのコマが入ることがある)
    let grid = if fps < seq.settings.frame_rate { seq.settings.frame_rate } else { fps };
    let t0 = Rational::from_seconds_on_grid(t0.max(0.0), grid).snap_to_frame(grid);
    let t1 = Rational::from_seconds_on_grid(t1.min(dur), grid).snap_to_frame(grid);
    // 音声も、書くコマの数の長さに
    let t1 = if grid == fps { t1 } else { t0 + Rational::from_frames((t1 - t0).to_frames_floor(fps), fps) };
    if t1 <= t0 {
        bail!(tr!("書き出し範囲が空です"));
    }
    let start_frame = t0.to_frames_floor(fps);
    let total_frames = (t1 - t0).to_frames_floor(fps) as u64;
    let mut report = ExportReport::default();
    // 元の素材が見つからず、プロキシで代えた素材の ID
    let stand_in: std::sync::Arc<std::sync::Mutex<std::collections::BTreeSet<String>>> = Default::default();

    let began = Instant::now();
    // ---- 1. 音声 ----
    // 音声の一時ファイルは一時フォルダへ（出力先が NUL やネットワークドライブでも問題ないように）
    let rate = seq.settings.sample_rate.max(1);
    let processing = seq.settings.audio_processing;
    let mut temps = TempFiles::default();
    let audio_raw = temps.path("audio", "pcm");
    let s0 = (t0.as_f64() * rate as f64).round() as i64;
    let total_samples_i = ((t1 - t0).as_f64() * rate as f64).round() as i64;
    let mut bitperfect_sample = None;
    // 32-bit float のタイムラインは 64-bit float の PCM で書き出さない (画面にも出さない。`presets::f64_audio_ok`)
    // 音声なし (`-an`): 音声は読まない・ミックスしない（ビットパーフェクトで書き出せない箇所があっても、映像だけなら書き出せる）
    let no_audio = presets::args_no_audio(&spec.encoder_args);
    report.no_audio = no_audio;
    if !no_audio && !presets::f64_audio_ok(processing) && spec.encoder_args.windows(2).any(|w| (w[0] == "-c:a" || w[0] == "-acodec") && presets::is_f64_pcm(&w[1])) {
        bail!(tr!("音声の内部処理が 32-bit float のタイムラインは、64-bit float の PCM で書き出せません (タイムライン設定を 64-bit float にするか、32-bit float などを選んでください)"));
    }
    if !no_audio && processing != lemonteavideo_core::AudioProcessing::BitPerfect {
        // 音声のエンコーダーがチャンネルの並びに対応しているか（ミックスする前に）
        check_audio_layout(&spec.encoder_args, mixer::mix_layout(project, &spec.timeline_id))?;
    }
    // 開けない・途中で読めなくなった音声、使えなかったプラグイン（書き出しの結果に出す）
    let mut warnings: Vec<String> = Vec::new();
    let audio_in = match processing {
        // 音声の入力は短い無音で代える（`-map`・チャプターの入力の番号を音声があるときと同じにする。出力には `-an` で入らない）
        _ if no_audio => {
            std::fs::write(&audio_raw, [0u8; 8192]).with_context(|| audio_raw.display().to_string())?;
            AudioInput { raw: "f32le", rate, channels: 2, layout: None }
        }
        lemonteavideo_core::AudioProcessing::BitPerfect => {
            // 違反があればここで止める（素材のサンプルをそのまま並べられないため）
            let plan = bitperfect::plan(project, &spec.timeline_id)?;
            check_temp_space(total_samples_i.max(0) as u64 * plan.channels as u64 * plan.sample.bytes() as u64)?;
            let r = bitperfect::write_raw(project, &plan, s0, total_samples_i, &audio_raw, spec.cancel.as_deref(), &mut |p| {
                progress(&Progress { frame: (p * total_frames as f64) as u64, total_frames, elapsed: began.elapsed().as_secs_f64(), phase: tr!("音声 (ビットパーフェクト)") })
            });
            r?;
            bitperfect_sample = Some(plan.sample);
            AudioInput { raw: plan.sample.raw_format(), rate, channels: plan.channels, layout: plan.layout.clone() }
        }
        lemonteavideo_core::AudioProcessing::Float32 => mix_audio::<f32>(project, spec, rate, s0, total_samples_i, &audio_raw, total_frames, began, &mut warnings, &mut progress)?,
        lemonteavideo_core::AudioProcessing::Float64 => mix_audio::<f64>(project, spec, rate, s0, total_samples_i, &audio_raw, total_frames, began, &mut warnings, &mut progress)?,
    };

    report.warnings = warnings;

    // 音声だけの書き出し (WAV (音声のみ) など): 映像は合成しない
    if presets::args_audio_only(&spec.encoder_args) {
        return export_audio_only(spec, &audio_raw, &audio_in, bitperfect_sample, total_samples_i.max(0) as u64, total_frames, began, report, &mut progress);
    }

    // ---- 2. 映像 + 3. エンコード ----
    // 色差の間引き。4:2:2 / 4:4:4 に対応しないエンコーダーは止め、H.264 は High 4:2:2 / High 4:4:4 のプロファイルにする
    // （NVENC の 4:2:2 は RTX 50 シリーズ以降。使えなければ下で同じコーデックのほかのエンコーダーを探す）
    let asked = (spec.chroma.unwrap_or(seq.settings.chroma), spec.bit_depth.unwrap_or(seq.settings.bit_depth));
    // 古い形式は、書ける色差・ビット深度が決まっている
    let (chroma, depth) = finish::colors(&spec.encoder_args, asked);
    // ProRes は、選んだ種類で決まる（減らしたのではないので、下で知らせない）
    let asked = if lemonteavideo_media::master::fixed_colors(&spec.encoder_args).is_some() { (chroma, depth) } else { asked };
    let pix_fmt = chroma.pix_fmt_depth(depth);
    let deep = depth == lemonteavideo_core::BitDepth::Ten;
    let mut spec_args = spec.encoder_args.clone();
    // H.264 (NVENC) の 10 ビット 4:2:0 は High 10（RTX 50 シリーズ以降。使えなければ下で同じコーデックのほかのエンコーダーを探す）
    if deep && chroma == lemonteavideo_core::Chroma::Yuv420 && spec_args.iter().any(|a| a.contains("h264_nvenc")) {
        match spec_args.iter().position(|a| a == "-profile" || a == "-profile:v") {
            Some(i) if i + 1 < spec_args.len() => spec_args[i + 1] = "high10".into(),
            _ => add_profile(&mut spec_args, "high10"),
        }
    }
    if chroma != lemonteavideo_core::Chroma::Yuv420 {
        if spec_args.iter().any(|a| a.contains("av1_nvenc")) {
            bail!(tf!("AV1 (NVENC) は {} に対応していません。4:2:0 にするか、master (HEVC) で書き出してください", chroma.short()));
        }
        if spec_args.iter().any(|a| a.contains("h264_nvenc")) {
            let profile = if chroma == lemonteavideo_core::Chroma::Yuv444 { "high444p" } else { "high422" };
            match spec_args.iter().position(|a| a == "-profile" || a == "-profile:v") {
                Some(i) if i + 1 < spec_args.len() => spec_args[i + 1] = profile.into(),
                _ => add_profile(&mut spec_args, profile),
            }
        }
    }
    // 映像のエンコーダーが使えるか確かめ、使えなければ同じコーデックの使えるものに差し替える（プリセットは NVENC が前提）
    let (spec_args, mut note) = match finish::os_encoder(&spec_args, out, out_rate) {
        Some(r) => r.map_err(anyhow::Error::msg)?,
        // ProRes・FFV1 は、GPU で作れなければ CPU で
        None if lemonteavideo_media::master::needs_fit(&spec_args) => lemonteavideo_media::master::fit(&spec.ffmpeg, &spec_args, out, pix_fmt),
        None => presets::ensure_encoder(&spec.ffmpeg, &spec_args, out.0, out.1, pix_fmt),
    };
    if let Some(n) = limited {
        note = Some(note.map_or(n.clone(), |a| tf!("{a}。{n}")));
    }
    report.video_encoder = spec_args.iter().position(|a| a == "-c:v").and_then(|i| spec_args.get(i + 1)).cloned().unwrap_or_default();
    // 選んだ色差の形式を受け取れないエンコーダー（差し替えた先など）は、ffmpeg が色差を間引いてから渡すので知らせる
    if let Some(enc) = spec_args.iter().position(|a| a == "-c:v").and_then(|i| spec_args.get(i + 1)) {
        if chroma != asked.0 || !presets::keeps_chroma(&spec.ffmpeg, enc, pix_fmt) {
            let n = tf!("映像のエンコーダー {enc} は {} に対応していないので、色差を間引いて書き出しました", asked.0.short());
            note = Some(match note {
                Some(a) => tf!("{a}。{n}"),
                None => n,
            });
        }
        if depth != asked.1 || !presets::keeps_depth(&spec.ffmpeg, enc, pix_fmt) {
            let n = tf!("映像のエンコーダー {enc} は 10 bpc ({}) に対応していないので、8 bpc で書き出しました", asked.0.short());
            note = Some(match note {
                Some(a) => tf!("{a}。{n}"),
                None => n,
            });
        }
    }
    if let Some(n) = &note {
        eprintln!("{n}");
    }
    report.encoder_note = note;
    // 合成の側から渡すコマの形式: 仕上げのフィルターを掛けるときは、丸めの誤差が重ならないように 10 ビットで
    let out_fmt = pix_fmt;
    let depth = if finish.as_ref().is_some_and(|f| f.filtered()) { lemonteavideo_core::BitDepth::Ten } else { depth };
    let pix_fmt = chroma.pix_fmt_depth(depth);
    // 手ブレ補正の動きの解析が足りない素材（解析しないまま書き出すと、その所は補正なしになる）を知らせる
    if let Some(n) = stabilize_note(project, &spec.timeline_id) {
        eprintln!("{n}");
        report.encoder_note = Some(match report.encoder_note.take() {
            Some(p) => tf!("{p}。{n}"),
            None => n,
        });
    }
    let spec_owned = ExportSpec { encoder_args: spec_args, ..spec.clone_light() };
    // チャプター（範囲内のものを、範囲の先頭からの時刻で）。チャプターを入れられない形式では付けない
    let chapters_file = if spec.chapters && lemonteavideo_media::container::chapters_support(&spec.output, &spec_owned.encoder_args).is_ok() {
        let ms = lemonteavideo_core::chapters::in_range(&seq.markers, t0, t1);
        if ms.is_empty() {
            None
        } else {
            let f = temps.path("chapters", "txt");
            std::fs::write(&f, lemonteavideo_core::chapters::ffmetadata(&ms, t1 - t0).text)?;
            Some(f)
        }
    } else {
        None
    };
    // GPU の画像 1 枚の上限を超える大きさ: 帯に分けて GPU で合成する
    let banded = spec.gpu.as_ref().is_some_and(|g| gpu::GpuCompositor::needs_bands(g, w, h));
    // 透過: 合成の側から渡すコマの、YUV の後ろに透過の面を付ける
    let alpha = compose::AlphaOut::of(spec.alpha);
    if alpha.is_some() && banded {
        bail!(tf!("{w}x{h} は大きすぎて、透過を書き出せません"));
    }
    if !banded {
        check_compose_memory(project, &spec.timeline_id, t0, t1, w, h)?;
    }
    let mut spec_owned = spec_owned;
    if let Some(sample) = bitperfect_sample {
        // 音声は素材と同じ深度の PCM か FLAC に（変換しない）
        bitperfect::fix_encoder_args(&mut spec_owned.encoder_args, sample, &spec.output)?;
    } else {
        // 32 / 64-bit float から 16 ビット以下の整数にするときはディザを掛ける
        add_dither(&mut spec_owned.encoder_args);
        // 3ch 以上: CoreAudio AAC は FFmpeg の AAC に、ビットレートはチャンネル数に合わせて増やす
        if let Some(n) = adapt_audio_for_channels(&mut spec_owned.encoder_args, audio_in.channels as usize).or_else(|| adapt_audio_for_rate(&mut spec_owned.encoder_args, audio_in.rate)) {
            eprintln!("{n}");
            report.encoder_note = Some(match report.encoder_note.take() {
                Some(v) => tf!("{v}。{n}"),
                None => n,
            });
        }
        // 古い音声の形式: 書けるチャンネルの数・サンプリング周波数に
        if let Some(n) = finish::fit_audio(&mut spec_owned.encoder_args, &spec.output, audio_in.channels, audio_in.rate) {
            eprintln!("{n}");
            report.encoder_note = Some(report.encoder_note.take().map_or(n.clone(), |v| tf!("{v}。{n}")));
        }
    }
    presets::tag_hevc(&mut spec_owned.encoder_args, &spec.output);
    // 透過のある VP8 では、見えないコマ（alt-ref）を使えない（切らないと、エンコーダーが断る）
    if spec.alpha == lemonteavideo_media::master::Alpha::Inside {
        let a = &mut spec_owned.encoder_args;
        if let Some(i) = a.windows(2).position(|w| w[0] == "-c:v" && w[1] == "libvpx").filter(|_| !a.iter().any(|x| x == "-auto-alt-ref")) {
            a.splice(i + 2..i + 2, ["-auto-alt-ref", "0"].map(String::from));
        }
    }
    if let Some(f) = &finish {
        let lut = f.tone().map(|t| -> Result<PathBuf> {
            let p = temps.path("hdr", "cube");
            std::fs::write(&p, lemonteavideo_media::tone::sdr_cube(t))?;
            Ok(p)
        });
        let fmt = if spec.alpha == lemonteavideo_media::master::Alpha::Inside { lemonteavideo_media::master::with_alpha(out_fmt) } else { out_fmt.to_string() };
        f.add_args(&mut spec_owned.encoder_args, &fmt, lut.transpose()?.as_deref());
    }
    // 動画の中に透過を入れるときは、透過の面も本体の ffmpeg に渡す
    let main_fmt = if alpha.is_some() && !spec.alpha.is_matte() { lemonteavideo_media::master::with_alpha(pix_fmt) } else { pix_fmt.to_string() };
    let mut args = ffmpeg_args(&spec_owned, w, h, fps, &audio_raw, &audio_in, &main_fmt, chapters_file.as_deref());
    if let Some(note) = lemonteavideo_media::master::fill_note(spec.alpha).filter(|_| part != Part::Matte) {
        // 読み込んで組にするときに、色の持ち方が分かるように
        let out = args.pop().unwrap();
        args.extend(["-metadata".into(), format!("comment={note}"), out]);
    }
    // GPU のエンコーダーの上限 (8192) を超える大きさ: タイルに分けて、タイルごとのエンコーダーで 1 本の MKV に書く
    let tile_grid = export_tile_grid(&args, w, h);
    if let Some((cols, rows)) = tile_grid {
        if alpha.is_some() {
            bail!(tf!("{w}x{h} は GPU のエンコーダーで 1 本の映像にできない大きさ (8192 まで) なので、アルファマットを書き出せません。8K までの大きさか、CPU のエンコーダーを選んでください"));
        }
        if !spec.output.extension().is_some_and(|e| e.eq_ignore_ascii_case("mkv")) {
            bail!(tf!("{w}x{h} は GPU のエンコーダーで 1 本の映像にできない大きさ (8192 まで) なので、{cols}x{rows} のタイルに分けて書きます。出力を MKV (.mkv) にしてください"));
        }
    }
    // タイルごとの NVENC を本体の中で行い、1 本のタイル付きの HEVC につなぐ（資料 6.8）。使えなければ今までの形（ffmpeg.exe で
    // タイルごとに符号化して、タイルごとの映像トラック）
    let mut tile_enc: Option<TileEnc> = None;
    // ffmpeg.exe が入れ物に書けない大きさ（32K）: ffmpeg.exe には音声・チャプターだけの一時ファイルを先に作らせ、映像と一緒に
    // このアプリの中で MKV に書く（`LEMONTEAVIDEO_TILE_MUX=app` なら小さくてもそうする。確かめ用）
    let own_mux = tile_grid.is_some() && (!lemonteavideo_media::tile_encode::ffmpeg_can_mux(w, h) || std::env::var("LEMONTEAVIDEO_TILE_MUX").is_ok_and(|v| v.trim().eq_ignore_ascii_case("app")));
    let own_file = own_mux.then(|| lemonteavideo_media::tile_encode::FileOut { output: spec.output.clone(), aux: temps.path("audio", "mka"), no_audio: spec_owned.encoder_args.iter().any(|a| a == "-an") });
    if let Some((cols, rows)) = tile_grid {
        let n = match start_tile_encoder(spec, &spec_owned.encoder_args, w, h, cols, rows, fps, depth, chroma, &seq.settings, own_file.clone()) {
            Ok((te, mut rest)) if own_file.is_some() => {
                rest.retain(|a| a != "-an" && a != "-shortest");
                args = ffmpeg_args(&ExportSpec { encoder_args: rest, ..spec_owned.clone_light() }, w, h, fps, &audio_raw, &audio_in, pix_fmt, chapters_file.as_deref());
                let stand_in = temps.path("video", "yuv");
                std::fs::write(&stand_in, [0u8; 384])?;
                stand_in_video(&mut args, &stand_in, &own_file.as_ref().unwrap().aux);
                tile_enc = Some(te);
                tf!("{w}x{h} を {cols}x{rows} のタイルごとに NVENC で符号化して、1 本の HEVC につなぎました (このアプリ向けの中間データ。ほかのソフトでは開けないことがあります)")
            }
            Ok((te, rest)) => {
                // 映像は `-c:v copy`、映像の入力は標準入力の NUT（つないだ HEVC）
                args = ffmpeg_args(&ExportSpec { encoder_args: rest, ..spec_owned.clone_light() }, w, h, fps, &audio_raw, &audio_in, pix_fmt, chapters_file.as_deref());
                nut_video_input(&mut args);
                tile_enc = Some(te);
                tf!("{w}x{h} を {cols}x{rows} のタイルごとに NVENC で符号化して、1 本の HEVC につなぎました (このアプリ向けの中間データ。ほかのソフトでは、タイルの境目の近くが乱れて見えることがあります)")
            }
            Err(why) => {
                eprintln!("タイルごとの NVENC を本体の中で使えないので、ffmpeg でタイルごとの映像トラックに書きます: {why}");
                tf!("{w}x{h} を {cols}x{rows} のタイルに分けて、タイルごとに別の映像トラックとして書きました (このアプリでは 1 本の映像として読めます)")
            }
        };
        report.encoder_note = Some(match report.encoder_note.take() {
            Some(v) => tf!("{v}。{n}"),
            None => n,
        });
    }
    // タイムコード (書き出す範囲の先頭の時刻。ドロップフレームはタイムラインの設定)。引数で指定済みなら付けない
    let tc_settings = lemonteavideo_core::SequenceSettings { frame_rate: fps, ..seq.settings.clone() };
    if let Some(tc) = start_timecode(&tc_settings, start_frame) {
        if !args.iter().any(|a| a == "-timecode") {
            let out = args.pop().unwrap();
            args.extend(["-timecode".to_string(), tc, out]);
        }
    }
    // CoreAudio AAC: 音声を先に符号化して差し替える
    let total_samples = total_samples_i.max(0) as u64;
    let aac_file = if args.windows(2).any(|a| a[0] == "-c:a" && a[1] == "aac_at") {
        progress(&Progress { frame: 0, total_frames, elapsed: began.elapsed().as_secs_f64(), phase: tr!("音声 (CoreAudio AAC)") });
        let f = temps.path("audio", "aac");
        apply_coreaudio_aac(&mut args, &audio_raw, &audio_in, &f, &spec.output, spec.cancel.as_deref()).map_err(|e| anyhow::anyhow!("{e}"))?;
        Some(f)
    } else {
        None
    };
    // HDR (PQ) のマスタリングの情報 (ST 2086・MaxCLL / MaxFALL。タイムラインの設定 `SequenceSettings::mastering`。A87)。
    // 引数で指定済みなら付けない。下で映像の入力側へ移す。このアプリの中で MKV に書くときは、映像のストリームに付ける（`TileEncodeSpec::hdr`）
    let to_sdr = finish.as_ref().is_some_and(|f| f.to_sdr());
    if !(tile_enc.is_some() && own_file.is_some()) && !to_sdr && part != Part::Matte && seq.settings.color_space == lemonteavideo_core::ColorSpace::Bt2020Pq && !args.iter().any(|a| a == "-mastering_display") {
        let out = args.pop().unwrap();
        args.extend(seq.settings.mastering().ffmpeg_args());
        args.push(out);
    }
    // 色情報のタグ（出力ファイル名の直前に入れる）
    // 入力（生フレーム）側にも付ける。FFmpeg はフレームの色情報を優先するため、出力側だけだと一部が失われる
    let tags = |(pri, trc, mat): (&str, &str, &str)| -> Vec<String> { ["-color_primaries", pri, "-color_trc", trc, "-colorspace", mat, "-color_range", "tv"].map(String::from).to_vec() };
    // アルファマットは、HDR のタイムラインでも、白黒の普通の動画として
    let gray = ("bt709", "bt709", "bt709");
    let of_timeline = if part == Part::Matte { gray } else { seq.settings.color_space.ffmpeg_tags() };
    // 映像の入力側のオプション（HDR のマスタリングの情報 -mastering_display・最大輝度 -content_light）が引数にあれば、映像の入力の前へ移す
    let mut input_side = tags(of_timeline);
    for k in ["-mastering_display", "-content_light"] {
        if let Some(i) = args.iter().position(|a| a == k).filter(|i| i + 1 < args.len()) {
            input_side.extend(args.drain(i..i + 2));
        }
    }
    if let Some(i) = args.iter().position(|a| a == "-i") {
        for (k, v) in input_side.iter().enumerate() {
            args.insert(i + k, v.clone());
        }
    }
    let output = args.pop().unwrap();
    // MJPEG は BT.601 のフルレンジが決まり (リミテッドのまま渡すと、エンコーダーが断る)
    if finish.is_none() && args.windows(2).any(|a| a[0] == "-c:v" && a[1] == "mjpeg") && !args.iter().any(|a| a == "-vf" || a == "-filter:v") {
        args.extend(["-vf", "scale=out_range=pc:out_color_matrix=bt601", "-color_primaries", of_timeline.0, "-color_trc", of_timeline.1, "-colorspace", "smpte170m", "-color_range", "pc"].map(String::from));
    } else {
        args.extend(tags(finish.as_ref().map_or(of_timeline, |f| f.tags())));
    }
    presets::tag_vp9(&mut args);
    args.push(output);
    // タイルに分けて書くとき: タイルごとの名前付きパイプで送る（FFmpeg が開く前にパイプを作る）
    let (to_main, recycled) = std::sync::mpsc::channel::<Vec<u8>>();
    let pipes = match tile_grid {
        Some((cols, rows)) if tile_enc.is_none() => {
            let names = tile_pipes::pipe_names((cols * rows) as usize);
            if !tile_pipes::tile_pipe_args(&mut args, w, h, cols, rows, &names) {
                bail!(tr!("タイルに分けて書く引数を作れません"));
            }
            if tile_pipes::fit_vram(&mut args, w, h) {
                let n = tr!("GPU のメモリに収めるため、マルチパス・先読み・B フレームを使わずに符号化しました");
                report.encoder_note = Some(match report.encoder_note.take() {
                    Some(v) => tf!("{v}。{n}"),
                    None => n.to_string(),
                });
            }
            Some(tile_pipes::TilePipes::start(names, w, h, cols, rows, pix_fmt, to_main.clone()).context(tr!("タイルを送るパイプを作れません"))?)
        }
        _ => None,
    };
    presets::add_device_args(&spec.ffmpeg, &mut args);
    if let Some((n, log)) = pass {
        args = lemonteavideo_media::passes::split(&args, log)[n].clone();
    }
    // NVENC で 4:4:4 の 10 ビット: 任せると、ffmpeg はエンコーダーの断る並び (p410le) を選んで失敗する
    let nvenc_444 = |args: &mut Vec<String>| {
        let inputs = args.iter().rposition(|a| a == "-i").unwrap_or(0);
        if pix_fmt == "yuv444p10le" && args.windows(2).any(|a| a[0] == "-c:v" && a[1].ends_with("_nvenc")) && !args[inputs..].iter().any(|a| a == "-pix_fmt") {
            let at = args.len() - 1;
            args.splice(at..at, ["-pix_fmt", "yuv444p16le"].map(String::from));
        }
    };
    nvenc_444(&mut args);
    // ffmpeg に任せない形式 (OS に入っているエンコーダーの WMV・VC-1 と、区切って同時に作る Cinepak・Sorenson Video): ffmpeg にはコマを整える
    // ところまでを任せ、それを受け取って映像だけのファイルにし、最後に音声とまとめる
    let fed = lemonteavideo_media::own_video::Fed::new(&args).map(std::sync::Arc::new);
    let own_dir = fed.as_ref().map(|_| lemonteavideo_media::cut::WorkDir::beside(&spec.output)).transpose().map_err(|e| anyhow::anyhow!(tf!("途中のファイルを置けません: {e}")))?;
    // 進み具合は、作り終えたフレームの数を ffmpeg に聞く（遅いエンコーダーは、渡したフレームを何十枚も抱えている）
    let run = fed.as_ref().map_or_else(|| [["-progress", "pipe:1", "-nostats"].map(String::from).to_vec(), args.clone()].concat(), |f| f.read_args());
    let stdout = Stdio::piped();
    let child = no_window(Command::new(&spec.ffmpeg).envs(lemonteavideo_media::ffmpeg_exe::KVAZAAR_SAFE_ENV).args(&run).stdin(Stdio::piped()).stdout(stdout).stderr(Stdio::piped()))
        .spawn()
        .with_context(|| tf!("ffmpeg を起動できません: {}", spec.ffmpeg.display()))?;
    let mut child = Encoder(child);
    lemonteavideo_media::child::tie(&child.0);
    let _kill = KillOnCancel::watch(&child.0, spec.cancel.clone());
    // エンコード（ffmpeg）は合成（このプロセス）と別のコアに（載せ分けをするときだけ）
    lemonteavideo_media::cpu::place_child(&child.0, lemonteavideo_media::cpu::Work::Background);
    if let Some(p) = &pipes {
        tile_pipes::watch(child.0.id(), p.names().to_vec());
    }
    let made_frames = fed.is_none().then(|| child.0.stdout.take()).flatten().map(count_frames);
    // アルファマット: 本体と同じ設定で、別の ffmpeg に同時に作らせる
    let mut matte = match spec.matte().filter(|_| part == Part::All && pass.is_none_or(|p| p.0 == 1)) {
        Some(file) => {
            let mut enc = lemonteavideo_media::passes::strip(&spec_owned.encoder_args);
            presets::drop_audio(&mut enc);
            enc.retain(|a| a != "-an");
            let mut a: Vec<String> = ["-hide_banner", "-y", "-loglevel", "error", "-progress", "pipe:1", "-nostats", "-f", "rawvideo", "-pix_fmt", pix_fmt].map(String::from).to_vec();
            a.extend(["-s".into(), format!("{w}x{h}"), "-framerate".into(), fps.to_string()]);
            let gray = tags(gray);
            a.extend(gray.iter().cloned().chain(["-i", "-", "-map", "0:v"].map(String::from)).chain(enc));
            if let Some(tc) = start_timecode(&tc_settings, start_frame) {
                a.extend(["-timecode".into(), tc]);
            }
            a.extend(gray);
            a.push(file.to_string_lossy().into_owned());
            presets::add_device_args(&spec.ffmpeg, &mut a);
            nvenc_444(&mut a);
            Some(MatteOut::start(spec, &a)?)
        }
        None => None,
    };
    let matte_made = matte.as_ref().map(|m| m.made.clone());
    let made_so_far = |given: u64| {
        use std::sync::atomic::Ordering::Relaxed;
        // 2 つ作るときは、遅いほうを出す
        made_frames.as_ref().map_or(given, |n| n.load(Relaxed).min(matte_made.as_ref().map_or(u64::MAX, |m| m.load(Relaxed))).min(total_frames))
    };
    let stderr = child.0.stderr.take().unwrap();
    let killer = pipes.is_some().then(|| lemonteavideo_media::child::Killer::new(&child.0)).flatten();
    let err_thread = std::thread::spawn(move || tile_pipes::read_errors(stderr, killer));
    let own_file = own_file.filter(|_| tile_enc.is_some());
    let picture = fed.as_ref().zip(own_dir.as_ref()).map(|(f, d)| OwnPicture::start(f.clone(), spec, child.0.stdout.take().unwrap(), total_frames, d.file(f.picture_name())));
    // タイルごとの NVENC: ffmpeg の標準入力は、つなぎ合わせのスレッドが NUT を書く
    let mut stdin = child.0.stdin.take();
    if own_file.is_some() {
        // 音声・チャプターだけの一時ファイルを書き終えるのを待つ（中止は `_kill` が ffmpeg を止める）
        progress(&Progress { frame: 0, total_frames, elapsed: began.elapsed().as_secs_f64(), phase: tr!("音声の書き込み") });
        drop(stdin.take());
        let st = child.0.wait()?;
        if spec.is_cancelled() {
            bail!(tr!("中止しました"));
        }
        if !st.success() {
            bail!(tf!("音声の書き込みに失敗しました ({st}): {}", err_thread.join().unwrap_or_default().trim()));
        }
    }
    // 入口: ふつうは全体で 1 つ。帯に分けて合成するときは、タイルごとに 1 つ（合成できたタイルから渡す）
    let mut tile_input: Option<Vec<lemonteavideo_media::tile_encode::TileInput>> = None;
    let mut tile_rects: Vec<(u32, u32, u32, u32)> = vec![(0, 0, w, h)];
    let mut band_workers: Option<Vec<BandWorker>> = None;
    if let Some(te) = &mut tile_enc {
        if let Some(s) = stdin.take() {
            te.late.provide(s);
        }
        if te.bands.is_empty() {
            if let Some((cols, rows)) = tile_grid.filter(|_| banded) {
                let (tw, th) = (w / cols, h / rows);
                tile_rects = (0..cols * rows).map(|k| ((k % cols) * tw, (k / cols) * th, tw, th)).collect();
            }
            let inputs = tile_rects.iter().map(|r| te.enc.input(*r)).collect::<Result<Vec<_>, _>>();
            tile_input = Some(inputs.context(tr!("タイルごとの NVENC の入口"))?);
        } else {
            let deep = depth == lemonteavideo_core::BitDepth::Ten;
            let mut v = Vec::new();
            for (rect, g) in std::mem::take(&mut te.bands) {
                let input = te.enc.input(rect).context(tr!("タイルごとの NVENC の入口"))?;
                v.push(BandWorker::start(rect, g, deep, input));
            }
            report.encoder_note = report.encoder_note.take().map(|n| tf!("{n}。{} 台の GPU で帯に分けて読み・符号化しました", v.len()));
            band_workers = Some(v);
        }
    }
    let tile_device = tile_enc.as_ref().filter(|_| band_workers.is_none()).map(|t| t.device);
    let multi = band_workers.is_some();
    let result = (|| -> Result<()> {
        // 合成（このスレッド）と ffmpeg への書き込み（別スレッド）を並行させる。バッファは使い回す。
        // GPU で合成したフレームは、書き込みのスレッドが読み戻す（読み戻しと次のフレームの合成が重なる）
        let (to_writer, from_main) = std::sync::mpsc::sync_channel::<(u64, VideoOut)>(3);
        // 読み戻せなかったフレーム（GPU の装置が失われたなど）は、書き込みのスレッドが番号を返し、合成の側が CPU で作り直す
        let (ask_again, asked) = std::sync::mpsc::channel::<(u64, String)>();
        let (give_again, given) = std::sync::mpsc::channel::<Result<Vec<u8>>>();
        // アルファマットも出すとき: 1 フレームの中の YUV のバイト数と、マットの動画の色差 (灰色)。同時に作るなら、その ffmpeg の入口
        let split = spec.alpha.is_matte().then(|| (gpu::fmt_bytes(compose::yuv_format(chroma).with_depth(deep), w, h), compose::gray_chroma(chroma, deep, w, h)));
        let mut matte_in = matte.as_mut().and_then(|m| m.child.0.stdin.take());
        let writer = (tile_input.is_none() && !multi).then(|| std::thread::spawn(move || -> std::io::Result<()> {
            let mut stdin = stdin.unwrap();
            let frames = Frames { from_main, ask_again, given, waiting: Default::default() };
            if let Some(p) = pipes {
                drop(stdin);
                for buf in frames {
                    if !p.send(buf?) {
                        break;
                    }
                }
                return p.finish();
            }
            for buf in frames {
                let buf = buf?;
                if let Some((color, gray)) = &split {
                    let (yuv, a) = buf.split_at(*color);
                    let write_matte = |to: &mut std::process::ChildStdin| to.write_all(a).and_then(|()| to.write_all(gray));
                    match &mut matte_in {
                        // 2 つの ffmpeg へ同時に渡す
                        Some(m) => std::thread::scope(|s| {
                            let t = s.spawn(|| write_matte(m));
                            let r = stdin.write_all(yuv);
                            t.join().unwrap_or_else(|_| Err(std::io::Error::other("matte"))).and(r)
                        })?,
                        None if part == Part::Matte => write_matte(&mut stdin)?,
                        None => stdin.write_all(yuv)?,
                    }
                } else {
                    stdin.write_all(&buf)?;
                }
                let _ = to_main.send(buf);
            }
            drop(stdin);
            Ok(())
        }));
        let (pp, use_proxy) = (std::sync::Arc::new(project_paths(project)), spec.use_proxy);
        let resolver = || -> compose::Resolver {
            let (pp, stand_in) = (pp.clone(), stand_in.clone());
            Box::new(move |id: &str| {
                if !use_proxy && media_uses_proxy(&pp, id, false) {
                    stand_in.lock().unwrap_or_else(|e| e.into_inner()).insert(lemonteavideo_core::plain_key(id).to_string());
                }
                media_path(&pp, id, use_proxy)
            })
        };
        let (cs, seq_w, seq_h) = (seq.settings.color_space, seq.settings.width, seq.settings.height);
        // 色拡張（色補正を使っているときも）: 合成の途中を 32-bit float に（CPU は常に 32-bit float）
        let extended = project.color_extended(&spec.timeline_id);
        // 動画の素材を GPU と CPU のどちらで読むか（自動なら素材を開くたびに GPU のメモリの空きで決める。CPU と GPU の合成で共有）
        let hw = spec.decode.may_use_gpu();
        let policy = {
            let deep = |v: &lemonteavideo_core::VideoInfo| lemonteavideo_core::BitDepth::from_pix_fmt(&v.pix_fmt) == lemonteavideo_core::BitDepth::Ten;
            let sizes = project.media.iter().filter_map(|m| m.info.as_ref()?.video.as_ref().map(|v| (m.id.clone(), lemonteavideo_media::vram::source_bytes(v.width, v.height, &v.codec, deep(v))))).collect();
            // 帯に分ける合成では、途中の画像は帯と周りの余白の大きさ
            let part = |v: u32| if banded { v.min(gpu::BAND_SIDE * 5 / 4) } else { v };
            let reserve = lemonteavideo_media::vram::compose_reserve(part(w), part(h), spec.gpu.is_some(), extended, banded);
            lemonteavideo_media::vram::DecodePolicy::new(spec.decode, reserve, sizes)
        };
        // 素材の映像の処理とプラグインの一覧は、始めたときのもので固定する（書き出し中に画面で編集しても途中で変わらない）
        let mk_cpu = || compose::Compositor::new(w, h, seq_w, hw, resolver()).with_decode(policy.clone()).with_color(cs).with_chroma(chroma).with_depth(depth).with_alpha(alpha).with_fixed_sources(project).with_seq_box(seq_h);
        // GPU で合成する（できなければ CPU）。途中で GPU が失敗したら、そこから CPU で合成する
        let mut comp = match &spec.gpu {
            Some(g) => match if banded { gpu::GpuCompositor::new_banded(g.clone(), w, h, seq_w, hw, resolver()) } else { gpu::GpuCompositor::new(g.clone(), w, h, seq_w, hw, resolver()) }.and_then(|c| c.with_decode(policy.clone()).with_color(cs).with_chroma(chroma).with_depth(depth).with_alpha(alpha).with_fixed_sources(project).with_seq_box(seq_h).with_extended(extended)) {
                Ok(c) => {
                    report.compositor = if banded { tf!("GPU ({}、帯に分けて)", g.name) } else { format!("GPU ({})", g.name) };
                    report.gpu = true;
                    Comp::Gpu(Box::new(c))
                }
                Err(e) => {
                    report.compositor = tf!("CPU (GPU で合成できません: {e:#})");
                    check_compose_memory(project, &spec.timeline_id, t0, t1, w, h)?;
                    Comp::Cpu(Box::new(mk_cpu()))
                }
            },
            None => {
                report.compositor = "CPU".into();
                gpu::Gpu::note_integrated();
                Comp::Cpu(Box::new(mk_cpu()))
            }
        };
        let (mut fast_before, mut composed_before) = (0, 0);
        let mut last_report = Instant::now();
        let mut render_err: Option<anyhow::Error> = None;
        // タイルごとの NVENC: 合成器の CUDA と共有した画像をそのまま渡せるか（合成する GPU とエンコーダーの GPU が同じ）
        let share_to_encoder = match &comp {
            Comp::Gpu(g) => tile_device.is_some() && g.gpu().shared_sink().and_then(|s| lemonteavideo_media::gpu_share::cuda_device_for_luid(s.luid())) == tile_device,
            Comp::Cpu(_) => false,
        };
        let mut host_buf = Vec::new();
        // 帯に分けて合成できないフレーム（画面の全体を一度に読むエフェクトなど）だけを合成する CPU の合成器と、最後に使ったフレーム、
        // その数と理由
        let mut aside: Option<(Box<compose::Compositor>, u64)> = None;
        let mut aside_frames = 0u64;
        let mut aside_why = String::new();
        // 複数 GPU: 全画面の 1 本のタイルの素材（縮めない・素材の処理なし）なら、帯ごとに担当の GPU で読む（素材の ID ごとに、使えるか）
        let mut band_src: std::collections::HashMap<String, Option<std::path::PathBuf>> = std::collections::HashMap::new();
        let mut band_fast = 0u64;
        // GPU の合成をやめて CPU にする（`why` は理由。止まったときは None）。`t` はそのフレームの時刻
        macro_rules! to_cpu {
            ($why:expr, $t:expr) => {{
                let why: Option<String> = $why;
                let t: f64 = $t;
                match &why {
                    Some(e) => {
                        eprintln!("GPU での合成に失敗したので、{t:.3} 秒から CPU で合成します: {e}");
                        report.compositor = tf!("{} → {t:.3} 秒から CPU (GPU で失敗: {e})", report.compositor);
                    }
                    None => {
                        eprintln!("GPU での合成が止まったので、{t:.3} 秒から CPU で合成します");
                        report.compositor = tf!("{} → {t:.3} 秒から CPU (GPU での合成が止まりました)", report.compositor);
                    }
                }
                report.gpu = false;
                if let Comp::Gpu(g) = &comp {
                    (fast_before, composed_before) = (g.fast_frames, g.composed_frames);
                }
                // GPU の合成（と、その素材のデコーダー・GPU の資源）を先に捨ててから、CPU の合成で素材を開き直す。
                // 両方が同時にあると、内蔵 GPU では 8K のデコーダーが 2 組になり、ドライバーの中で落ちることがある
                // （UHD 630 で、切り替えた直後にメモリの不正なアクセスで終了した）
                comp = Comp::Cpu(Box::new(mk_cpu())); // 素材は最初の合成のときに開く
            }};
        }
        // 書き込みのスレッドが読み戻せなかったフレームを、CPU で作り直して渡す
        macro_rules! redo {
            ($n:expr, $why:expr) => {{
                let t = (t0 + Rational::from_frames($n as i64, fps)).as_f64();
                if matches!(comp, Comp::Gpu(_)) {
                    to_cpu!(Some($why), t);
                }
                let mut buf = Vec::new();
                let r = match &mut comp {
                    Comp::Cpu(c) => c.render_yuv(&view.frame_at(t), &mut buf),
                    Comp::Gpu(_) => unreachable!(),
                };
                let _ = give_again.send(r.map(|()| buf));
            }};
        }
        for i in 0..total_frames {
            while let Ok((n, why)) = asked.try_recv() {
                redo!(n, why);
            }
            let t = (t0 + Rational::from_frames(i as i64, fps)).as_f64();
            let frames = view.frame_at(t);
            if let Some(bands) = &band_workers {
                let simple = compose::Compositor::simple(&frames).and_then(|(id, st)| {
                    if !compose::fills(compose::seq_box(w, h, w as f64 / seq_w as f64, seq_h).1, w, h) {
                        return None;
                    }
                    let p = band_src.entry(id.to_string()).or_insert_with(|| {
                        let (_, stream) = lemonteavideo_core::split_video_key(id);
                        let path = media_path(&pp, id, use_proxy).filter(|_| stream.is_none())?;
                        let l = lemonteavideo_media::tiles::source_layout(&path)?;
                        let fx_ok = lemonteavideo_media::source_fx::lookup(&path).is_none_or(|f| !f.changes_picture());
                        ((l.width, l.height) == (w, h) && fx_ok).then_some(path)
                    });
                    p.clone().map(|p| (p, st))
                });
                if let Some((path, st)) = simple {
                    let ready = match band_all(bands, || BandCmd::Prepare(path.clone(), st)) {
                        Ok(v) => v,
                        Err(e) => {
                            render_err = Some(anyhow::anyhow!(tf!("複数 GPU の書き出し: {e:#}")));
                            break;
                        }
                    };
                    if let Err(e) = band_all(bands, || BandCmd::Commit(ready)) {
                        render_err = Some(anyhow::anyhow!(tf!("複数 GPU の書き出し: {e:#}")));
                        break;
                    }
                    if ready {
                        band_fast += 1;
                        if spec.is_cancelled() {
                            render_err = Some(anyhow::anyhow!(tr!("中止しました")));
                            break;
                        }
                        if last_report.elapsed().as_secs_f64() > 1.0 || i + 1 == total_frames {
                            last_report = Instant::now();
                            progress(&Progress { frame: made_so_far(i + 1), total_frames, elapsed: began.elapsed().as_secs_f64(), phase: tr!("映像") });
                        }
                        continue;
                    }
                }
            }
            let mut buf = if tile_input.is_some() || multi { std::mem::take(&mut host_buf) } else { recycled.try_recv().unwrap_or_default() };
            // GPU で失敗したら、その理由（止まったときは None）
            let mut failed: Option<Option<String>> = None;
            // 帯に分けて合成できないフレーム: その理由
            let mut wide: Option<String> = None;
            // エンコーダーに渡し終えたタイルの数（帯に分けた合成では、合成しながら渡す）
            let mut sent = 0usize;
            let mut r = match &mut comp {
                Comp::Cpu(c) => c.render_yuv(&frames, &mut buf).map(|()| Rendered::Host),
                Comp::Gpu(g) => match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> Result<Rendered> {
                    // 飾りのあるトランジションなどのシェーダーがまだなら、並べて作り始める（使う所で、でき上がりを待つ）
                    g.lacks_pipes(&frames, true);
                    if let Some(inputs) = tile_input.as_mut().filter(|_| share_to_encoder && banded) {
                        let r = g.render_tiles(&frames, &tile_rects, &mut buf, &mut |k, img, org| {
                            inputs[k].push_shared(img, org).map_err(|e| anyhow::anyhow!(tf!("タイルごとの NVENC: {e}")))?;
                            sent = k + 1;
                            Ok(())
                        })?;
                        if r != gpu::TilesOut::NoShare {
                            return Ok(Rendered::Host);
                        }
                    } else if share_to_encoder {
                        match g.render_shared(&frames, &mut buf)? {
                            Some(gpu::ExportFrame::Shared(img)) => return Ok(Rendered::Shared(img)),
                            Some(gpu::ExportFrame::Host) => return Ok(Rendered::Host),
                            None => {}
                        }
                    }
                    if tile_input.is_some() || multi {
                        return g.render_yuv(&frames, &mut buf).map(|()| Rendered::Host);
                    }
                    Ok(g.render_yuv_deferred(&frames, &mut buf)?.map_or(Rendered::Host, Rendered::Pending))
                })) {
                    Ok(Err(e)) if gpu::is_gpu_failure(&e) => {
                        failed = Some(Some(format!("{e:#}")));
                        Ok(Rendered::Host)
                    }
                    Ok(Err(e)) if gpu::is_too_wide(&e) => {
                        wide = Some(format!("{e:#}"));
                        Ok(Rendered::Host)
                    }
                    Ok(r) => r,
                    Err(_) => {
                        failed = Some(None);
                        Ok(Rendered::Host)
                    }
                },
            };
            if wide.is_some() || failed.is_some() {
                if let Err(e) = cpu_compose_room(w, h) {
                    let why = wide.or(failed.flatten()).unwrap_or_default();
                    render_err = Some(anyhow::anyhow!(tf!("{t:.3} 秒のフレームを GPU で合成できず ({why})、CPU で合成するメモリも足りません ({e})。書き出す大きさを 16K 以下にするか、その所のエフェクトを外してください")));
                    break;
                }
            }
            if let Some(why) = wide {
                // このフレームだけ CPU で合成する（次のフレームはまた GPU で）
                if aside_why.is_empty() {
                    eprintln!("{t:.3} 秒のフレームは CPU で合成します: {why}");
                    aside_why = why;
                }
                aside_frames += 1;
                let (c, last) = aside.get_or_insert_with(|| (Box::new(mk_cpu()), i));
                *last = i;
                buf.clear();
                r = c.render_yuv(&frames, &mut buf).map(|()| Rendered::Host);
            } else if aside.as_ref().is_some_and(|(_, last)| i - last > 60) {
                // しばらく使わなければ閉じる（途中の画像と素材のデコーダーを持ち続けない）
                aside = None;
            }
            if let Some(why) = failed {
                to_cpu!(why, t);
                buf.clear();
                r = match &mut comp {
                    Comp::Cpu(c) => c.render_yuv(&frames, &mut buf).map(|()| Rendered::Host),
                    Comp::Gpu(_) => unreachable!(),
                };
            }
            let r = match r {
                Ok(r) => r,
                Err(e) => {
                    render_err = Some(e);
                    break;
                }
            };
            if let Some(bands) = &band_workers {
                // 複数 GPU: 1 つの GPU（か CPU）で合成した全体から、帯ごとに担当の GPU の NVENC へ（システムメモリを通る。方法 B）
                drop(r);
                let arc = std::sync::Arc::new(buf);
                let pushed = band_all(bands, || BandCmd::Host(arc.clone(), (0, 0, w, h)));
                host_buf = std::sync::Arc::try_unwrap(arc).unwrap_or_default();
                if let Err(e) = pushed {
                    render_err = Some(anyhow::anyhow!(tf!("複数 GPU の書き出し: {e:#}")));
                    break;
                }
            } else if let Some(inputs) = &mut tile_input {
                // タイルごとの NVENC へ（CUDA の写しが終わってから返る）。合成しながら渡したタイルは飛ばす
                let pushed = inputs.iter_mut().skip(sent).try_for_each(|input| match &r {
                    Rendered::Shared(img) => input.push_shared(img.as_ref(), (0, 0)),
                    _ => input.push_host(&buf, (0, 0, w, h)),
                });
                drop(r);
                host_buf = buf;
                if let Err(e) = pushed {
                    render_err = Some(anyhow::anyhow!(tf!("タイルごとの NVENC: {e}")));
                    break;
                }
            } else {
                let out = match r {
                    Rendered::Pending(p) => VideoOut::Gpu(p, buf),
                    Rendered::Host => VideoOut::Bytes(buf),
                    Rendered::Shared(_) => unreachable!(),
                };
                if to_writer.send((i, out)).is_err() {
                    break; // ffmpeg が終了した（エラーは後で報告）
                }
            }
            if spec.is_cancelled() {
                render_err = Some(anyhow::anyhow!(tr!("中止しました")));
                break;
            }
            if last_report.elapsed().as_secs_f64() > 1.0 || i + 1 == total_frames {
                last_report = Instant::now();
                // 自前で書くファイルでは、ffmpeg は音声だけを先に作って終わっている: 渡した数で
                let given = || if own_file.is_some() { i + 1 } else { made_so_far(i + 1) };
                let frame = picture.as_ref().map_or_else(given, |p| p.frames());
                progress(&Progress { frame, total_frames, elapsed: began.elapsed().as_secs_f64(), phase: tr!("映像") });
            }
        }
        drop(to_writer);
        // 書き終えるまで、読み戻せなかったフレームを作り直す（書き込みのスレッドが終わると、ここを抜ける）
        if writer.is_some() {
            while let Ok((n, why)) = asked.recv() {
                redo!(n, why);
            }
        } else {
            drop(asked);
        }
        let write_result = match writer {
            Some(w) => w.join().map_err(|_| anyhow::anyhow!(tr!("書き込みスレッドが異常終了しました")))?,
            None => Ok(()),
        };
        // タイルごとの NVENC: 残りを符号化してつなぎ、書き終える（ffmpeg の標準入力はここで閉じる）
        drop(tile_input.take());
        if let Some(bands) = band_workers.take() {
            for b in bands {
                drop(b.tx);
                let _ = b.handle.join();
            }
        }
        let tile_result = tile_enc.take().map(|te| te.enc.finish());
        if let Some(e) = render_err {
            return Err(e);
        }
        write_result?;
        if let Some(r) = tile_result {
            let r = r.map_err(|e| anyhow::anyhow!(tf!("タイルごとの NVENC: {e}")))?;
            if r.frames != total_frames {
                bail!(tf!("タイルごとの NVENC: 書いたフレームの数 ({}) が足りません ({total_frames})", r.frames));
            }
        }
        match &comp {
            Comp::Cpu(c) => {
                report.fast_frames = fast_before + c.fast_frames;
                report.composed_frames = composed_before + c.composed_frames;
                report.prof = c.prof;
            }
            Comp::Gpu(g) => {
                report.fast_frames = g.fast_frames;
                report.composed_frames = g.composed_frames;
                report.prof = g.prof;
            }
        }
        report.fast_frames += band_fast;
        if aside_frames > 0 {
            report.composed_frames += aside_frames;
            report.compositor = tf!("{}。{aside_frames} フレームは CPU ({aside_why})", report.compositor);
        }
        let fx = match &comp {
            Comp::Cpu(c) => c.src.fx_failures(),
            Comp::Gpu(g) => g.src.fx_failures(),
        };
        for w in fx {
            if !report.warnings.contains(&w) {
                report.warnings.push(w);
            }
        }
        report.decode = policy.summary();
        let names: Vec<String> = stand_in.lock().unwrap_or_else(|e| e.into_inner()).iter().filter_map(|id| project.media(id)).map(|m| Path::new(&m.path).file_name().map_or_else(|| m.path.clone(), |n| n.to_string_lossy().into_owned())).collect();
        if !names.is_empty() {
            report.warnings.push(tf!("元の素材が見つからないので、プロキシの画質で書き出しました: {}", names.join(tr!("、"))));
        }
        Ok(())
    })();
    // タイルごとの NVENC の残り（途中で止めたとき）を終えて、ffmpeg の標準入力を閉じてから待つ
    drop(tile_input);
    if let Some(bands) = band_workers {
        for b in bands {
            drop(b.tx);
            let _ = b.handle.join();
        }
    }
    drop(tile_enc);
    let mut last_shown = Instant::now();
    // 受け取って作る映像: 残りを作り終えるのを待つ (合成が失敗したときは、すぐに止める)
    let made = picture.map(|p| p.finish(result.is_err(), &mut |frame| progress(&Progress { frame, total_frames, elapsed: began.elapsed().as_secs_f64(), phase: tr!("映像") })));
    // 渡し終えたあとも、エンコーダーが抱えている分を作り終えるまで、進み具合を出す
    let status = loop {
        if let Some(s) = child.0.try_wait()? {
            break s;
        }
        if result.is_ok() && made_frames.is_some() && last_shown.elapsed().as_secs_f64() > 0.5 {
            last_shown = Instant::now();
            progress(&Progress { frame: made_so_far(0), total_frames, elapsed: began.elapsed().as_secs_f64(), phase: tr!("映像") });
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    };
    let mut err = err_thread.join().unwrap_or_default();
    // アルファマットも作り終えるのを待つ（合成が失敗したときは、入口が閉じているので、すぐに終わる）
    let matte_status = match matte.take() {
        Some(m) => {
            let made = m.made.clone();
            let (s, e) = m.finish(&mut || {
                if result.is_ok() && last_shown.elapsed().as_secs_f64() > 0.5 {
                    last_shown = Instant::now();
                    progress(&Progress { frame: made.load(std::sync::atomic::Ordering::Relaxed).min(total_frames), total_frames, elapsed: began.elapsed().as_secs_f64(), phase: tr!("映像") });
                }
            })?;
            if !e.trim().is_empty() {
                err = format!("{}\n{}", err.trim(), tf!("アルファマット: {}", e.trim()));
            }
            Some(s)
        }
        None => None,
    };
    // 作る側が止まると、合成の側はパイプに書けなくなるだけなので、作る側の理由を出す
    let result = match (result, &made) {
        (Err(e), Some((_, Err(why)))) if e.downcast_ref::<std::io::Error>().is_some() => Err(anyhow::anyhow!("{why}")),
        (Ok(()), Some((_, Err(why)))) => Err(anyhow::anyhow!("{why}")),
        (r, _) => r,
    };
    if let Err(e) = result {
        if spec.is_cancelled() {
            bail!(tr!("中止しました"));
        }
        bail!(tf!("書き出しに失敗: {e:#}{}\nffmpeg: {}", tile_grid.map(|(c, r)| tile_failure_hint(&err, c * r)).unwrap_or_default(), err.trim()));
    }
    if let Some(status) = [Some(status), matte_status].into_iter().flatten().find(|s| !s.success()) {
        if spec.is_cancelled() {
            bail!(tr!("中止しました"));
        }
        bail!(tf!("ffmpeg が失敗しました ({status}): {}{}", tile_grid.map(|(c, r)| tile_failure_hint(&err, c * r)).unwrap_or_default(), err.trim()));
    }
    if made_frames.is_some() {
        progress(&Progress { frame: total_frames, total_frames, elapsed: began.elapsed().as_secs_f64(), phase: tr!("映像") });
    }
    if let (Some(f), Some((file, Ok(rate)))) = (&fed, &made) {
        progress(&Progress { frame: total_frames, total_frames, elapsed: began.elapsed().as_secs_f64(), phase: tr!("映像と音声をまとめています") });
        let never = std::sync::atomic::AtomicBool::new(false);
        let r = lemonteavideo_media::proxy::run(&spec.ffmpeg, &f.join_args(&file.to_string_lossy(), *rate), (t1 - t0).as_f64(), spec.cancel.as_deref().unwrap_or(&never), &mut |_| {});
        if spec.is_cancelled() {
            bail!(tr!("中止しました"));
        }
        r.map_err(|e| anyhow::anyhow!(tf!("映像と音声をまとめられませんでした: {e}")))?;
    }
    // CoreAudio AAC の末尾の埋め草を再生しないように（MP4 / MOV。タイムスケールは音声のサンプル数）
    if aac_file.is_some() && is_mp4_family(&spec.output) {
        lemonteavideo_media::coreaudio_aac::trim_mp4_audio(&spec.output, total_samples).context(tr!("音声の長さの調整"))?;
    }
    Ok(report)
}

/// アルファマットの動画を、本体と同時に作る ffmpeg
struct MatteOut {
    child: Encoder,
    _kill: KillOnCancel,
    err: std::thread::JoinHandle<String>,
    /// 作り終えたフレームの数
    made: std::sync::Arc<std::sync::atomic::AtomicU64>,
}

impl MatteOut {
    fn start(spec: &ExportSpec, args: &[String]) -> Result<MatteOut> {
        // 試験用: 環境変数 LEMONTEAVIDEO_MATTE_FAIL で、2 つ目のエンコーダーを開けなかったことにする
        if std::env::var_os("LEMONTEAVIDEO_MATTE_FAIL").is_some() {
            bail!("Error while opening encoder (LEMONTEAVIDEO_MATTE_FAIL)");
        }
        let child = no_window(Command::new(&spec.ffmpeg).envs(lemonteavideo_media::ffmpeg_exe::KVAZAAR_SAFE_ENV).args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()))
            .spawn()
            .with_context(|| tf!("ffmpeg を起動できません: {}", spec.ffmpeg.display()))?;
        let mut child = Encoder(child);
        lemonteavideo_media::child::tie(&child.0);
        let _kill = KillOnCancel::watch(&child.0, spec.cancel.clone());
        lemonteavideo_media::cpu::place_child(&child.0, lemonteavideo_media::cpu::Work::Background);
        let made = count_frames(child.0.stdout.take().unwrap());
        let stderr = child.0.stderr.take().unwrap();
        Ok(MatteOut { child, _kill, err: std::thread::spawn(move || tile_pipes::read_errors(stderr, None)), made })
    }

    /// 作り終えるのを待つ（その間、`tick` を呼ぶ）。終わり方と、ffmpeg のエラーの文
    fn finish(mut self, tick: &mut dyn FnMut()) -> Result<(std::process::ExitStatus, String)> {
        let status = loop {
            if let Some(s) = self.child.0.try_wait()? {
                break s;
            }
            tick();
            std::thread::sleep(std::time::Duration::from_millis(10));
        };
        Ok((status, self.err.join().unwrap_or_default()))
    }
}

/// ffmpeg の `-progress` の出力 `out` から、作り終えたフレームの数を読み続ける
fn count_frames(out: std::process::ChildStdout) -> std::sync::Arc<std::sync::atomic::AtomicU64> {
    let n = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
    let made = n.clone();
    std::thread::spawn(move || {
        for l in std::io::BufRead::lines(std::io::BufReader::new(out)).map_while(Result::ok) {
            if let Some(v) = l.strip_prefix("frame=").and_then(|v| v.trim().parse().ok()) {
                n.store(v, std::sync::atomic::Ordering::Relaxed);
            }
        }
    });
    made
}

/// 映像を、ffmpeg から受け取って作るスレッド (`own_video::Fed`)
struct OwnPicture {
    file: PathBuf,
    /// 作り終えたコマの数
    frames: std::sync::Arc<std::sync::atomic::AtomicU64>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    thread: std::thread::JoinHandle<std::result::Result<Rational, String>>,
}

impl OwnPicture {
    fn start(fed: std::sync::Arc<lemonteavideo_media::own_video::Fed>, spec: &ExportSpec, from: std::process::ChildStdout, total: u64, file: PathBuf) -> OwnPicture {
        use std::sync::atomic::Ordering::Relaxed;
        let (frames, stop) = (std::sync::Arc::<std::sync::atomic::AtomicU64>::default(), std::sync::Arc::<std::sync::atomic::AtomicBool>::default());
        let (exe, cancel, made, n, s) = (spec.ffmpeg.clone(), spec.cancel.clone(), file.clone(), frames.clone(), stop.clone());
        let thread = std::thread::spawn(move || {
            fed.encode(&exe, from, total, &made, &s, &mut |k| {
                n.store(k, Relaxed);
                if cancel.as_ref().is_some_and(|c| c.load(Relaxed)) {
                    s.store(true, Relaxed);
                }
            })
        });
        OwnPicture { file, frames, stop, thread }
    }

    fn frames(&self) -> u64 {
        self.frames.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// 作り終えるのを待つ。`failed` なら、残りを作らずに止める
    fn finish(self, failed: bool, progress: &mut dyn FnMut(u64)) -> (PathBuf, std::result::Result<Rational, String>) {
        self.stop.fetch_or(failed, std::sync::atomic::Ordering::Relaxed);
        let mut last = Instant::now();
        while !self.thread.is_finished() {
            std::thread::sleep(std::time::Duration::from_millis(20));
            if last.elapsed().as_secs_f64() > 0.5 {
                last = Instant::now();
                progress(self.frames());
            }
        }
        progress(self.frames());
        (self.file, self.thread.join().unwrap_or_else(|_| Err(tr!("映像を作るスレッドが異常終了しました").into())))
    }
}

/// タイル（`n` 枚）に分けた書き出しが、GPU のエンコーダーを開けずに失敗したとき（`err` = ffmpeg の標準エラー）の説明。
/// NVENC は同時に開ける数に上限がある（GeForce は 12。資料 6.12）。16:9 の 32K はタイル 12 枚なので、ほかのソフトが 1 つ使うだけで足りない
fn tile_failure_hint(err: &str, n: u32) -> String {
    if !err.contains("Error while opening encoder") && !err.contains("OpenEncodeSessionEx") {
        return String::new();
    }
    tf!("\nこの大きさの書き出しは GPU のエンコーダーを同時に {n} 個使います。GPU のメモリが足りないか、同時に使える数の上限に達しています。録画・配信ソフトやほかの書き出しなど、GPU を使っているソフトを終了してから、もう一度書き出してください\n")
}

/// 合成した 1 フレームの置き場所
enum Rendered {
    /// 本体のメモリ（`buf`）
    Host,
    /// GPU で作って、まだ読み戻していない
    Pending(gpu::PendingYuv),
    /// CUDA と共有した画像（タイルごとの NVENC へ）
    Shared(std::sync::Arc<dyn lemonteavideo_media::gpu_share::SharedImage>),
}

/// タイルごとの NVENC（本体の中で）
struct TileEnc {
    enc: lemonteavideo_media::tile_encode::TileEncoder,
    late: LateStdin,
    /// エンコーダーの CUDA の装置（GPU が 1 つのとき）
    device: i32,
    /// 複数 GPU: GPU ごとの担当の範囲（帯）と、その GPU
    bands: Vec<((u32, u32, u32, u32), gpu::Gpu)>,
}

/// 複数 GPU の書き出し（`LEMONTEAVIDEO_EXPORT_GPUS`）で使う GPU（CUDA の装置の番号）。"0,1" のように並べるか "all"（全部）。
/// 同じ番号を並べると、同じ GPU で帯に分ける（確かめ用）。なければ空（GPU は 1 つ）
fn export_gpus() -> Vec<i32> {
    let Ok(v) = std::env::var("LEMONTEAVIDEO_EXPORT_GPUS") else { return Vec::new() };
    if v.trim().eq_ignore_ascii_case("all") {
        return (0..lemonteavideo_media::gpu_share::cuda_device_count() as i32).collect();
    }
    v.split(|c: char| c == ',' || c.is_whitespace()).filter_map(|s| s.trim().parse().ok()).collect()
}

/// 複数 GPU の書き出しの担当の分け方: タイルの格子（`cols` x `rows`、全体 `w` x `h`）を、GPU の数の範囲（帯。タイルの境目に
/// そろえ、どれも 16384 以下）に分ける。横長の帯を先に試す。分けられなければ None
pub fn band_plan(w: u32, h: u32, cols: u32, rows: u32, devices: &[i32]) -> Option<Vec<((u32, u32, u32, u32), i32)>> {
    let n = devices.len() as u32;
    if n < 2 || cols == 0 || rows == 0 {
        return None;
    }
    let (tw, th) = (w / cols, h / rows);
    let (a, b) = (1..=n).rev().filter(|a| n % a == 0).map(|a| (a, n / a)).find(|&(a, b)| rows % a == 0 && cols % b == 0 && (cols / b) * tw <= 16384 && (rows / a) * th <= 16384)?;
    let (rw, rh) = ((cols / b) * tw, (rows / a) * th);
    Some((0..a).flat_map(|i| (0..b).map(move |j| (i, j))).map(|(i, j)| ((j * rw, i * rh, rw, rh), devices[(i * b + j) as usize])).collect())
}

/// 複数 GPU の書き出しの、帯の担当のスレッドへの指示
enum BandCmd {
    /// 素材（全画面の 1 本のタイルの素材）の時刻のフレームを、自分の GPU で自分の帯だけ読んで用意する（返事: 用意できたか）
    Prepare(std::path::PathBuf, f64),
    /// 用意したフレームを送る（true）か捨てる（false）
    Commit(bool),
    /// 本体のメモリの YUV（全体の中の範囲）から、自分の帯を送る
    Host(std::sync::Arc<Vec<u8>>, (u32, u32, u32, u32)),
}

/// 帯の担当のスレッド
struct BandWorker {
    tx: std::sync::mpsc::SyncSender<BandCmd>,
    rx: std::sync::mpsc::Receiver<std::result::Result<bool, String>>,
    handle: std::thread::JoinHandle<()>,
}

impl BandWorker {
    fn start(rect: (u32, u32, u32, u32), g: gpu::Gpu, deep: bool, mut input: lemonteavideo_media::tile_encode::TileInput) -> BandWorker {
        let (tx, cmds) = std::sync::mpsc::sync_channel::<BandCmd>(1);
        let (reply, rx) = std::sync::mpsc::sync_channel(1);
        let handle = std::thread::spawn(move || {
            use lemonteavideo_media::gpu_share::{GpuFrame, SharedImage};
            let sink = g.shared_sink();
            let mut cursors: std::collections::HashMap<std::path::PathBuf, Option<lemonteavideo_media::cursor::FrameCursor>> = std::collections::HashMap::new();
            let mut held: Option<std::sync::Arc<dyn SharedImage>> = None;
            for cmd in cmds {
                let r = match cmd {
                    BandCmd::Prepare(path, t) => (|| -> std::result::Result<bool, String> {
                        held = None;
                        let Some(sink) = &sink else { return Ok(false) };
                        let c = cursors.entry(path.clone()).or_insert_with(|| match lemonteavideo_media::video::VideoDecoder::open_gpu_region(&path, rect, deep, sink.clone()) {
                            Ok(d) => Some(lemonteavideo_media::cursor::FrameCursor::new(d)),
                            Err(e) => {
                                eprintln!("帯 {}x{}+{}+{} を GPU で読めません: {e}", rect.2, rect.3, rect.0, rect.1);
                                None
                            }
                        });
                        let Some(c) = c else { return Ok(false) };
                        let f = c.frame_at(t).map_err(|e| format!("{e}"))?;
                        held = f.and_then(|f| match &f.gpu {
                            Some(GpuFrame::Shared(i)) if (f.width, f.height) == (rect.2, rect.3) && i.deep() == deep => Some(i.clone()),
                            _ => None,
                        });
                        Ok(held.is_some())
                    })(),
                    BandCmd::Commit(go) => match (go, held.take()) {
                        (true, Some(img)) => input.push_shared(img.as_ref(), (rect.0, rect.1)).map(|()| true).map_err(|e| format!("{e}")),
                        (true, None) => Err(tr!("帯のフレームを用意していません").into()),
                        (false, _) => Ok(true),
                    },
                    BandCmd::Host(buf, area) => input.push_host(&buf, area).map(|()| true).map_err(|e| format!("{e}")),
                };
                if reply.send(r).is_err() {
                    break;
                }
            }
        });
        BandWorker { tx, rx, handle }
    }
}

/// 全部の帯の担当に同じ指示を出して、返事を集める（どれかが失敗ならその理由。全部 true なら true）
fn band_all(bands: &[BandWorker], cmd: impl Fn() -> BandCmd) -> Result<bool> {
    for b in bands {
        b.tx.send(cmd()).map_err(|_| anyhow::anyhow!(tr!("帯の担当のスレッドが終わっています")))?;
    }
    let mut all = true;
    let mut err = None;
    for b in bands {
        match b.rx.recv() {
            Ok(Ok(v)) => all &= v,
            Ok(Err(e)) => {
                err.get_or_insert(e);
            }
            Err(_) => {
                err.get_or_insert(tr!("帯の担当のスレッドが終わっています").into());
            }
        }
    }
    match err {
        Some(e) => Err(anyhow::anyhow!("{e}")),
        None => Ok(all),
    }
}

/// あとから渡す ffmpeg の標準入力（タイルごとの NVENC は ffmpeg を起動する前に始めるので）
struct LateStdin(std::sync::Arc<(std::sync::Mutex<LateState>, std::sync::Condvar)>);

enum LateState {
    Waiting,
    Ready(std::process::ChildStdin),
    Taken,
    Closed,
}

/// `LateStdin` の書く側（つなぎ合わせのスレッドが持つ。捨てると ffmpeg の標準入力が閉じる）
struct LateWriter(std::sync::Arc<(std::sync::Mutex<LateState>, std::sync::Condvar)>, Option<std::process::ChildStdin>);

impl LateStdin {
    fn new() -> (LateStdin, LateWriter) {
        let a = std::sync::Arc::new((std::sync::Mutex::new(LateState::Waiting), std::sync::Condvar::new()));
        (LateStdin(a.clone()), LateWriter(a, None))
    }

    fn provide(&self, s: std::process::ChildStdin) {
        let mut st = self.0.0.lock().unwrap();
        if matches!(*st, LateState::Waiting) {
            *st = LateState::Ready(s);
        }
        self.0.1.notify_all();
    }
}

impl Drop for LateStdin {
    fn drop(&mut self) {
        // 渡さずに終わるときは、書く側を待たせない
        let mut st = self.0.0.lock().unwrap();
        if matches!(*st, LateState::Waiting) {
            *st = LateState::Closed;
        }
        self.0.1.notify_all();
    }
}

impl LateWriter {
    fn stdin(&mut self) -> std::io::Result<&mut std::process::ChildStdin> {
        if self.1.is_none() {
            let mut st = self.0.0.lock().unwrap();
            while matches!(*st, LateState::Waiting) {
                st = self.0.1.wait(st).unwrap();
            }
            match std::mem::replace(&mut *st, LateState::Taken) {
                LateState::Ready(s) => self.1 = Some(s),
                _ => return Err(std::io::Error::new(std::io::ErrorKind::BrokenPipe, tr!("ffmpeg を起動していません"))),
            }
        }
        Ok(self.1.as_mut().unwrap())
    }
}

impl Write for LateWriter {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.stdin()?.write(b)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match &mut self.1 {
            Some(s) => s.flush(),
            None => Ok(()),
        }
    }
}

/// タイルごとの NVENC（本体の中で。`lemonteavideo_media::tile_encode`）を始める。ffmpeg に残す引数（映像は `-c:v copy`）も返す。
/// 使えなければ理由
#[allow(clippy::too_many_arguments)]
fn start_tile_encoder(
    spec: &ExportSpec,
    enc_args: &[String],
    w: u32,
    h: u32,
    cols: u32,
    rows: u32,
    fps: Rational,
    depth: lemonteavideo_core::BitDepth,
    chroma: lemonteavideo_core::Chroma,
    st: &lemonteavideo_core::SequenceSettings,
    file: Option<lemonteavideo_media::tile_encode::FileOut>,
) -> std::result::Result<(TileEnc, Vec<String>), String> {
    use lemonteavideo_media::tile_encode::{TileEncodeSpec, TileEncoder};
    if std::env::var("LEMONTEAVIDEO_TILE_ENCODE").is_ok_and(|v| v.trim().eq_ignore_ascii_case("ffmpeg")) {
        return Err("LEMONTEAVIDEO_TILE_ENCODE=ffmpeg".into());
    }
    if chroma != lemonteavideo_core::Chroma::Yuv420 {
        return Err(tf!("{} は扱えません (4:2:0 だけ)", chroma.short()));
    }
    // HDR (PQ) のマスタリングの情報はタイムラインの設定から入れる。引数で決めてあるときは、ffmpeg に任せる
    let cs = st.color_space;
    let hdr = (cs == lemonteavideo_core::ColorSpace::Bt2020Pq).then(|| st.mastering());
    if enc_args.iter().any(|a| a == "-mastering_display" || a == "-content_light") {
        return Err(tr!("HDR (PQ) のマスタリングの情報を、つないだ映像に入れられません").into());
    }
    let (opts, rest) = split_video_encoder_args(enc_args).ok_or(tr!("映像のエンコーダーが hevc_nvenc でないか、本体の中で扱えない映像の引数 (フィルターなど) があります"))?;
    // このアプリの中で MKV に書くときは、ffmpeg の映像のビットストリームのフィルターを掛けられない
    if file.is_some() && rest.iter().any(|a| a == "-vbsf" || a.starts_with("-bsf:v")) {
        return Err(tr!("映像のビットストリームのフィルター (-bsf:v) は、この大きさでは扱えません").into());
    }
    // 複数 GPU（`LEMONTEAVIDEO_EXPORT_GPUS`）: GPU ごとに帯を担当する（その GPU でタイルを読み、組み、NVENC で符号化する）
    let mut bands = Vec::new();
    let mut devices = Vec::new();
    if let Some(plan) = band_plan(w, h, cols, rows, &export_gpus()) {
        let (tw, th) = (w / cols, h / rows);
        let tile_dev = |k: u32| {
            let (x, y) = ((k % cols) * tw, (k / cols) * th);
            plan.iter().find(|((bx, by, bw, bh), _)| x >= *bx && y >= *by && x < bx + bw && y < by + bh).map(|(_, d)| *d).unwrap()
        };
        devices = (0..cols * rows).map(tile_dev).collect();
        for (rect, d) in &plan {
            let g = gpu::Gpu::for_cuda_device(*d).map_err(|e| format!("{e:#}"))?;
            bands.push((*rect, g));
        }
    }
    // 合成する GPU（CUDA と共有できるなら、その GPU の NVENC）。なければ LEMONTEAVIDEO_DECODE_DEVICE か 0 番
    let device = spec
        .gpu
        .as_ref()
        .and_then(|g| g.shared_sink())
        .and_then(|s| lemonteavideo_media::gpu_share::cuda_device_for_luid(s.luid()))
        .or_else(|| std::env::var("LEMONTEAVIDEO_DECODE_DEVICE").ok().and_then(|v| v.trim().parse().ok()))
        .unwrap_or(0);
    let (p, t, m) = cs.ffmpeg_tags();
    let te = TileEncodeSpec {
        width: w,
        height: h,
        cols,
        rows,
        deep: depth == lemonteavideo_core::BitDepth::Ten,
        fps: (fps.num() as i32, fps.den() as i32),
        options: opts,
        devices: if devices.is_empty() { vec![device; (cols * rows) as usize] } else { devices },
        color: Some((p.into(), t.into(), m.into())),
        hdr,
        file,
    };
    let (late, writer) = LateStdin::new();
    let enc = TileEncoder::start(te, Box::new(writer)).map_err(|e| format!("{e}"))?;
    Ok((TileEnc { enc, late, device, bands }, rest))
}

/// `ffmpeg_args` の映像の入力（標準入力の rawvideo）を、標準入力の NUT（符号化済みの映像）にする
fn nut_video_input(args: &mut Vec<String>) {
    let Some(i) = args.windows(2).position(|a| a[0] == "-f" && a[1] == "rawvideo") else { return };
    let Some(j) = (i..args.len().saturating_sub(1)).find(|&j| args[j] == "-i" && args[j + 1] == "-") else { return };
    args.splice(i..j + 2, ["-f", "nut", "-i", "-"].map(String::from));
}

/// `ffmpeg_args` の映像の入力を代わりの小さな映像（16x16 の 1 フレーム。`-map` やメタデータの番号をそのまま使うため）にして、
/// 出力を音声・チャプターだけに使う一時ファイル `aux` にする
fn stand_in_video(args: &mut Vec<String>, video: &Path, aux: &Path) {
    let Some(i) = args.windows(2).position(|a| a[0] == "-f" && a[1] == "rawvideo") else { return };
    let Some(j) = (i..args.len().saturating_sub(1)).find(|&j| args[j] == "-i" && args[j + 1] == "-") else { return };
    let v = video.to_string_lossy().into_owned();
    args.splice(i..j + 2, ["-f", "rawvideo", "-pix_fmt", "yuv420p", "-s", "16x16", "-framerate", "30", "-i", &v].map(String::from));
    args.pop();
    args.extend(["-f".to_string(), "matroska".to_string(), aux.to_string_lossy().into_owned()]);
}

/// タイルごとの NVENC を本体の中で行うときの、ffmpeg の引数の分け方: 映像のエンコーダー（`hevc_nvenc`）に渡す設定（名前, 値）と、
/// ffmpeg に残す引数（映像は `-c:v copy`）。映像のエンコーダーが `hevc_nvenc` でない・映像のフィルターなど本体の中で
/// 扱えないものがあれば None。ストリームの指定のない共通の設定（`-g`・`-b` など）は両方に入れる（音声にも効くことがあるため）
pub fn split_video_encoder_args(args: &[String]) -> Option<(Vec<(String, String)>, Vec<String>)> {
    use lemonteavideo_media::tile_encode::{OptionKind, option_kind};
    // 値を取らない引数
    const FLAGS: &[&str] = &["an", "vn", "sn", "dn", "shortest", "y", "n", "hide_banner", "copyts", "nostdin", "stats", "nostats", "start_at_zero"];
    // 入れ物・メタデータなど、ffmpeg に残すもの（映像の指定があっても）
    const KEEP: &[&str] = &["tag", "vtag", "bsf", "metadata", "disposition", "map", "map_metadata", "map_chapters", "timecode", "movflags", "f", "fflags", "max_muxing_queue_size", "write_tmcd", "brand"];
    // 本体の中では扱えない映像の処理
    const UNSUPPORTED: &[&str] = &[
        "vf", "filter", "filter_complex", "lavfi", "s", "r", "aspect", "vframes", "frames", "fps_mode", "vsync", "top", "field_order", "force_key_frames", "pass", "passlogfile", "enc_time_base", "rc_override",
    ];
    let (mut opts, mut rest, mut codec) = (Vec::new(), Vec::new(), None);
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        let Some(key) = a.strip_prefix('-').filter(|k| !k.is_empty()) else {
            rest.push(a.clone());
            i += 1;
            continue;
        };
        // 値を取らない引数（一覧にないものも、次が「-」で始まる数でない語なら値を取らないとみなす）
        let next_is_option = args.get(i + 1).is_some_and(|n| n.len() > 1 && n.starts_with('-') && n[1..].parse::<f64>().is_err());
        if FLAGS.contains(&key) || i + 1 >= args.len() || next_is_option {
            rest.push(a.clone());
            i += 1;
            continue;
        }
        let v = args[i + 1].clone();
        i += 2;
        let (base, sp) = key.split_once(':').unwrap_or((key, ""));
        let video = sp == "v" || sp.starts_with("v:");
        let other = !sp.is_empty() && !video;
        if (matches!(base, "c" | "codec") && video) || base == "vcodec" {
            codec = Some(v);
            rest.extend(["-c:v".to_string(), "copy".to_string()]);
            continue;
        }
        if matches!(base, "c" | "codec") && sp.is_empty() {
            return None; // 映像と音声に同じエンコーダー（分けられない）
        }
        if other || KEEP.contains(&base) {
            rest.extend([a.clone(), v]);
            continue;
        }
        if base == "pix_fmt" {
            continue; // 形式は本体で決める（NV12 / P010）
        }
        if UNSUPPORTED.contains(&base) {
            return None;
        }
        match (video, option_kind("hevc_nvenc", base)) {
            (true, _) | (false, OptionKind::Private) => opts.push((base.to_string(), v)),
            (false, OptionKind::Common) => {
                opts.push((base.to_string(), v.clone()));
                rest.extend([a.clone(), v]);
            }
            (false, OptionKind::Other) => rest.extend([a.clone(), v]),
        }
    }
    (codec.as_deref() == Some("hevc_nvenc")).then_some((opts, rest))
}

/// 書き出しの 1 フレーム（合成から ffmpeg へ書き込むスレッドへ）
enum VideoOut {
    /// 本体のメモリの YUV
    Bytes(Vec<u8>),
    /// GPU で合成して、まだ読み戻していないもの（書き込みのスレッドが 2 つめの入れ物へ読み戻す）
    Gpu(gpu::PendingYuv, Vec<u8>),
}

impl VideoOut {
    /// 読み戻せなければ、その理由
    fn into_bytes(self) -> std::result::Result<Vec<u8>, String> {
        match self {
            VideoOut::Bytes(b) => Ok(b),
            VideoOut::Gpu(p, mut b) => {
                b.clear();
                match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| p.resolve(&mut b).map(|()| b))) {
                    Ok(r) => r.map_err(|e| tf!("GPU からの読み戻しに失敗: {e:#}")),
                    Err(_) => Err(tr!("GPU からの読み戻しが止まりました").into()),
                }
            }
        }
    }
}

/// 書き込みのスレッドが受け取るフレームの列。GPU から読み戻せなかったフレームは、合成の側に CPU で作り直してもらう
struct Frames {
    from_main: std::sync::mpsc::Receiver<(u64, VideoOut)>,
    ask_again: std::sync::mpsc::Sender<(u64, String)>,
    given: std::sync::mpsc::Receiver<Result<Vec<u8>>>,
    /// 作り直しを待つ間に届いたフレーム（合成の側は、この列が空くのを待っていると頼みを見に来られない）
    waiting: std::collections::VecDeque<(u64, VideoOut)>,
}

impl Iterator for Frames {
    type Item = std::io::Result<Vec<u8>>;

    fn next(&mut self) -> Option<Self::Item> {
        use std::sync::mpsc::RecvTimeoutError::*;
        let (n, v) = self.waiting.pop_front().or_else(|| self.from_main.recv().ok())?;
        let why = match v.into_bytes() {
            Ok(b) => return Some(Ok(b)),
            Err(e) => e,
        };
        let failed = |e: String| Some(Err(std::io::Error::other(e)));
        if self.ask_again.send((n, why.clone())).is_err() {
            return failed(why);
        }
        let mut open = true;
        loop {
            match self.given.recv_timeout(std::time::Duration::from_millis(if open { 2 } else { 200 })) {
                Ok(Ok(b)) => return Some(Ok(b)),
                Ok(Err(e)) => return failed(tf!("{why}。CPU で作り直せません: {e:#}")),
                Err(Disconnected) => return failed(why),
                Err(Timeout) => match self.from_main.try_recv() {
                    Ok(x) => self.waiting.push_back(x),
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => open = false,
                    Err(_) => {}
                },
            }
        }
    }
}

#[cfg(test)]
thread_local! {
    /// テスト用: RF64 にする境目のバイト数（環境変数はテストが並んで動くと互いに効くので、スレッドごとに）
    pub(crate) static RF64_LIMIT_TEST: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

/// コマンドプロンプトの窓を出さずに起動する (Windows の CREATE_NO_WINDOW)
fn no_window(cmd: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    cmd
}

/// 音声だけを書き出す（ミックス・仕上げ済みの一時ファイル `audio_raw` を符号化する）。WAV は大きさの見込みで RF64 にする
#[allow(clippy::too_many_arguments)]
fn export_audio_only(
    spec: &ExportSpec,
    audio_raw: &Path,
    audio_in: &AudioInput,
    bitperfect_sample: Option<lemonteavideo_media::pcm_reader::PcmSample>,
    total_samples: u64,
    total_frames: u64,
    began: Instant,
    mut report: ExportReport,
    progress: &mut impl FnMut(&Progress),
) -> Result<ExportReport> {
    let mut args = spec.encoder_args.clone();
    if args.windows(2).any(|w| w[0] == "-c:a" && w[1] == "aac_at") {
        bail!(tr!("音声だけの書き出しでは CoreAudio AAC を使えません。PCM などにしてください"));
    }
    if let Some(sample) = bitperfect_sample {
        // 素材と同じ深度の PCM（か FLAC など）にする（変換しない）
        bitperfect::fix_encoder_args(&mut args, sample, &spec.output)?;
    } else {
        add_dither(&mut args);
        if let Some(n) = adapt_audio_for_channels(&mut args, audio_in.channels as usize).or_else(|| adapt_audio_for_rate(&mut args, audio_in.rate)) {
            eprintln!("{n}");
            report.encoder_note = Some(match report.encoder_note.take() {
                Some(v) => tf!("{v}。{n}"),
                None => n,
            });
        }
    }
    // WAV: 4 GB を超える見込みなら RF64（FFmpeg の wav の -rf64）。見込み以下でも auto にしておき、超えたときは書き終えたところで RF64 にする。
    // `LEMONTEAVIDEO_WAV_RF64_LIMIT` で境目のバイト数を変える（確かめ用）
    if lemonteavideo_media::container::output_format(&spec.output, &args).as_deref() == Some("wav") && !args.iter().any(|a| a == "-rf64") {
        let codec = args.windows(2).rfind(|w| matches!(w[0].as_str(), "-c:a" | "-acodec" | "-codec:a")).map(|w| w[1].clone()).unwrap_or_default();
        let bytes = presets::pcm_bytes(&codec).unwrap_or(8) * audio_in.channels as u64 * total_samples;
        let limit = std::env::var("LEMONTEAVIDEO_WAV_RF64_LIMIT").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(presets::WAV_RIFF_LIMIT);
        #[cfg(test)]
        let limit = RF64_LIMIT_TEST.with(|c| c.get()).unwrap_or(limit);
        let mode = presets::wav_rf64_mode(bytes, limit);
        report.rf64 = mode == "always";
        args.extend(["-rf64".to_string(), mode.to_string()]);
    }
    let mut a: Vec<String> = ["-hide_banner", "-y", "-loglevel", "error", "-f", audio_in.raw].map(String::from).to_vec();
    a.extend(["-ar".to_string(), audio_in.rate.to_string()]);
    match &audio_in.layout {
        Some(l) => a.extend(["-ch_layout".to_string(), l.clone()]),
        None => a.extend(["-ac".to_string(), audio_in.channels.to_string()]),
    }
    a.extend(["-i".to_string(), audio_raw.to_string_lossy().into_owned(), "-map".to_string(), "0:a".to_string()]);
    a.extend(args);
    a.push(spec.output.to_string_lossy().into_owned());
    progress(&Progress { frame: 0, total_frames, elapsed: began.elapsed().as_secs_f64(), phase: tr!("音声の書き込み") });
    let mut child = no_window(Command::new(&spec.ffmpeg).args(&a).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped()))
        .spawn()
        .with_context(|| tf!("ffmpeg を起動できません: {}", spec.ffmpeg.display()))?;
    lemonteavideo_media::child::tie(&child);
    let stderr = child.stderr.take().unwrap();
    let err_thread = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = std::io::Read::read_to_string(&mut std::io::BufReader::new(stderr), &mut s);
        s
    });
    // 中止を待ちながら終わるのを待つ（止めるのは自分で起動した ffmpeg だけ）
    let status = loop {
        if let Some(st) = child.try_wait()? {
            break st;
        }
        if spec.is_cancelled() {
            let _ = child.kill();
            let _ = child.wait();
            let _ = err_thread.join();
            bail!(tr!("中止しました"));
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
    let err = err_thread.join().unwrap_or_default();
    if !status.success() {
        bail!(tf!("ffmpeg が失敗しました ({status}): {}", err.trim()));
    }
    progress(&Progress { frame: total_frames, total_frames, elapsed: began.elapsed().as_secs_f64(), phase: tr!("音声の書き込み") });
    report.audio_only = true;
    report.compositor = tr!("なし (音声のみ)").into();
    Ok(report)
}

/// タイムラインの音声をミックスして、内部処理の型 `S`・タイムラインのチャンネルの並びの一時ファイルに書く（全体のラウドネス・ピークの仕上げも `S` で）
#[allow(clippy::too_many_arguments)]
fn mix_audio<S: Sample>(project: &Project, spec: &ExportSpec, rate: u32, s0: i64, total_samples: i64, audio_raw: &Path, total_frames: u64, began: Instant, warnings: &mut Vec<String>, progress: &mut impl FnMut(&Progress)) -> Result<AudioInput> {
    let seq = project.sequence(&spec.timeline_id).unwrap();
    // ラウドネスを揃えるクリップで、まだ測っていないものを測る（測った値はプレビューと共通）
    if !loudness::pending_in(project, &spec.timeline_id).is_empty() {
        let never = std::sync::atomic::AtomicBool::new(false);
        let cancel = spec.cancel.as_deref().unwrap_or(&never);
        loudness::measure_pending(project, &spec.timeline_id, cancel, &mut |p| progress(&Progress { frame: (p * total_frames as f64) as u64, total_frames, elapsed: began.elapsed().as_secs_f64(), phase: tr!("ラウドネス") }))?;
    }
    // 音量の仕上げ（全体のラウドネスとピーク）。するときは、ミックスしながら全体を測り、あとで掛け直す
    let master = seq.settings.loudness;
    let finishing = master.target_lufs.is_some() || master.peak_db.is_some();
    let layout = mixer::mix_layout(project, &spec.timeline_id);
    let ch = layout.channels();
    // 一時ファイルの大きさ (仕上げをするときは、掛け直した写しも)
    check_temp_space(total_samples.max(0) as u64 * (ch * S::BYTES) as u64 * if finishing { 2 } else { 1 })?;
    let no_room = |e: std::io::Error| anyhow::anyhow!(tf!("音声の一時ファイルに書けません: {} ({e})", audio_raw.display()));
    let mut meter = match master.target_lufs {
        Some(_) => Some(loudness::meter(layout, rate, ebur128::Mode::I)?),
        None => None,
    };
    {
        let mut out = BufWriter::new(std::fs::File::create(audio_raw).with_context(|| audio_raw.display().to_string())?);
        let mut mixer = mixer::Mixer::<S>::new(std::sync::Arc::new(project.clone()), &spec.timeline_id, rate, spec.use_proxy);
        let mut buf: Vec<S> = Vec::new();
        let mut bytes = Vec::new();
        let mut s = 0i64;
        let block = rate as i64;
        let (lo, hi) = (S::ZERO - S::ONE, S::ONE);
        while s < total_samples {
            let n = block.min(total_samples - s) as usize;
            buf.clear();
            buf.resize(n * ch, S::ZERO);
            mixer.render(s0 + s, n, &mut buf)?;
            if let Some(e) = mixer.read_errors().first() {
                bail!(tf!("音声の素材を最後まで読めません: {e}"));
            }
            if let Some(m) = &mut meter {
                match (S::as_f32(&buf), S::as_f64(&buf)) {
                    (Some(b), _) => m.add_frames_f32(b)?,
                    (_, Some(b)) => m.add_frames_f64(b)?,
                    _ => {}
                }
            }
            bytes.clear();
            for v in &buf {
                // 仕上げをするときは 0 dB を超えた分も残す（あとで下げる）
                let v = if finishing { *v } else { v.clamp(lo, hi) };
                v.write_le(&mut bytes);
            }
            out.write_all(&bytes).map_err(no_room)?;
            s += n as i64;
            progress(&Progress { frame: (s as f64 / total_samples as f64 * total_frames as f64) as u64, total_frames, elapsed: began.elapsed().as_secs_f64(), phase: tr!("音声") });
            if spec.is_cancelled() {
                bail!(tr!("中止しました"));
            }
        }
        out.flush().map_err(no_room)?;
        for w in mixer.failures().chain(mixer.fx_failures()) {
            eprintln!("警告: {w}");
            if !warnings.contains(w) {
                warnings.push(w.clone());
            }
        }
    }
    if finishing {
        let gain_db = match &meter {
            Some(m) => loudness::master_gain_db(m.loudness_global()?, master.target_lufs.unwrap_or(0.0)),
            None => 0.0,
        };
        let r = finish_audio::<S>(audio_raw, rate, ch, gain_db, master.peak_db, spec.cancel.as_deref(), &mut |p| {
            progress(&Progress { frame: (p * total_frames as f64) as u64, total_frames, elapsed: began.elapsed().as_secs_f64(), phase: tr!("音量の仕上げ") })
        });
        r?;
    }
    Ok(AudioInput { raw: S::RAW, rate, channels: ch as u32, layout: Some(layout.ffmpeg_name().to_string()) })
}

/// 音声の一時ファイル（`S` の生の `channels` チャンネル）に、ゲイン (dB) とピークのリミッター（先読みあり）を `S` で掛けて書き直す。
/// リミッターを掛けないときも 0 dB を超えた分は切る
#[allow(clippy::too_many_arguments)]
pub fn finish_audio<S: Sample>(raw: &Path, rate: u32, channels: usize, gain_db: f64, peak_db: Option<f64>, cancel: Option<&std::sync::atomic::AtomicBool>, progress: &mut dyn FnMut(f64)) -> Result<()> {
    use std::io::Read;
    let tmp = raw.with_extension("fin.pcm");
    let total = std::fs::metadata(raw)?.len().max(1);
    let g = S::from_f64(10f64.powf(gain_db / 20.0));
    let (lo, hi) = (S::ZERO - S::ONE, S::ONE);
    let mut lim = peak_db.map(|p| limiter::Limiter::<S>::with_channels(p, rate, limiter::LOOKAHEAD, channels));
    let r = (|| -> Result<()> {
        let mut input = std::io::BufReader::new(std::fs::File::open(raw)?);
        let mut out = BufWriter::new(std::fs::File::create(&tmp)?);
        let frame = channels.max(1) * S::BYTES;
        let mut bytes = vec![0u8; 48000 * frame];
        let (mut samples, mut done_bytes) = (Vec::<S>::new(), 0u64);
        let mut y = Vec::<S>::new();
        let write = |y: &[S], out: &mut BufWriter<std::fs::File>| -> Result<()> {
            let mut b = Vec::with_capacity(y.len() * S::BYTES);
            for v in y {
                v.clamp(lo, hi).write_le(&mut b);
            }
            out.write_all(&b)?;
            Ok(())
        };
        loop {
            // 全チャンネルの 1 組の単位で読む
            let mut n = 0;
            while n < bytes.len() {
                let k = input.read(&mut bytes[n..])?;
                if k == 0 {
                    break;
                }
                n += k;
            }
            let n = n / frame * frame;
            if n == 0 {
                break;
            }
            samples.clear();
            samples.extend(bytes[..n].chunks_exact(S::BYTES).map(|c| S::read_le(c) * g));
            y.clear();
            match &mut lim {
                Some(l) => l.process(&samples, &mut y),
                None => y.extend_from_slice(&samples),
            }
            write(&y, &mut out)?;
            done_bytes += n as u64;
            progress(done_bytes as f64 / total as f64);
            if cancel.is_some_and(|c| c.load(std::sync::atomic::Ordering::Relaxed)) {
                bail!("中止しました");
            }
        }
        if let Some(l) = &mut lim {
            y.clear();
            l.flush(&mut y);
            write(&y, &mut out)?;
        }
        out.flush()?;
        Ok(())
    })();
    if let Err(e) = r {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    std::fs::rename(&tmp, raw).or_else(|_| std::fs::copy(&tmp, raw).map(|_| ()).and_then(|_| std::fs::remove_file(&tmp)))?;
    Ok(())
}

fn is_mp4_family(p: &Path) -> bool {
    p.extension().and_then(|e| e.to_str()).is_some_and(|e| ["mp4", "mov", "m4a", "m4v"].contains(&e.to_ascii_lowercase().as_str()))
}

/// ffmpeg の引数のうち、音声（f32le / f64le の一時ファイル）を CoreAudio AAC で符号化した ADTS に差し替える（f64 は f32 にしてから渡す）。
/// `-c:a aac_at` → `-c:a copy`。`-b:a`・`-aac_at_mode`・`-aac_at_quality`・`-q:a` は CoreAudio に渡し（`coreaudio_aac::Settings`）、
/// ffmpeg の AAC 用の指定と一緒に外す。先頭の遅延は `-itsoffset` で打ち消す
pub fn apply_coreaudio_aac(args: &mut Vec<String>, audio_raw: &Path, audio: &AudioInput, aac_out: &Path, output: &Path, cancel: Option<&std::sync::atomic::AtomicBool>) -> Result<()> {
    use lemonteavideo_media::coreaudio_aac as ca;
    if !ca::available() {
        bail!(tr!("CoreAudio AAC が見つからないため書き出せません (音声の形式を FFmpeg の AAC にしてください)"));
    }
    // 音声の指定を取り出して外す
    let settings = ca::Settings::from_args(args, None).map_err(|e| anyhow::anyhow!(e))?;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-b:a" | "-aac_coder" | "-aac_at_mode" | "-aac_at_quality" | "-q:a" if i + 1 < args.len() => {
                args.drain(i..i + 2);
            }
            "-c:a" if args.get(i + 1).is_some_and(|v| v == "aac_at") => {
                args[i + 1] = "copy".into();
                i += 2;
            }
            _ => i += 1,
        }
    }
    let enc = match audio.raw {
        "f32le" => ca::encode_f32_file(audio_raw, audio.rate, audio.channels, &settings, aac_out, cancel),
        "f64le" => {
            let f32_file = audio_raw.with_extension("aac_in.f32");
            let r = f64_to_f32_file(audio_raw, &f32_file).map_err(|e| e.to_string()).and_then(|_| ca::encode_f32_file(&f32_file, audio.rate, audio.channels, &settings, aac_out, cancel));
            let _ = std::fs::remove_file(&f32_file);
            r
        }
        other => bail!(tf!("CoreAudio AAC に渡せない音声の形式です ({other})")),
    }
    .map_err(|e| anyhow::anyhow!(e))?;
    // 音声の入力（-f f32le -ar <レート> -ac 2 -i <一時ファイル>）を ADTS に差し替える
    let raw = audio_raw.to_string_lossy();
    let at = args.iter().position(|a| a == raw.as_ref()).context(tr!("音声の入力が見つかりません"))?;
    let from = args[..at].iter().rposition(|a| a == "-f").context(tr!("音声の入力が見つかりません"))?;
    let offset = format!("-{:.6}", enc.priming as f64 / audio.rate as f64);
    args.splice(from..=at, ["-itsoffset".to_string(), offset, "-f".into(), "aac".into(), "-i".into(), aac_out.to_string_lossy().into_owned()]);
    // MP4 / MOV は、あとで末尾をサンプル単位で切れるよう、ムービーのタイムスケールを音声に合わせる
    if is_mp4_family(output) {
        let out = args.pop().unwrap();
        args.extend(["-movie_timescale".to_string(), audio.rate.to_string(), out]);
    }
    Ok(())
}

/// f64le の生の音声を f32le にする（CoreAudio AAC に渡すため）
fn f64_to_f32_file(from: &Path, to: &Path) -> std::io::Result<()> {
    use std::io::Read;
    let mut input = std::io::BufReader::new(std::fs::File::open(from)?);
    let mut out = BufWriter::new(std::fs::File::create(to)?);
    let mut b = [0u8; 8];
    let mut o = Vec::with_capacity(1 << 16);
    loop {
        match input.read_exact(&mut b) {
            Ok(()) => o.extend_from_slice(&(f64::from_le_bytes(b) as f32).to_le_bytes()),
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(e) => return Err(e),
        }
        if o.len() >= 1 << 16 {
            out.write_all(&o)?;
            o.clear();
        }
    }
    out.write_all(&o)?;
    out.flush()
}

/// 書き出しの音声のエンコーダーがタイムラインのチャンネルの並びに対応しているか（ミックスする前に確かめる）
pub fn check_audio_layout(args: &[String], layout: lemonteavideo_core::AudioLayout) -> Result<()> {
    let codec = args.windows(2).find(|w| matches!(w[0].as_str(), "-c:a" | "-acodec" | "-codec:a")).map(|w| w[1].as_str()).unwrap_or("");
    match codec {
        "libopus" if layout == lemonteavideo_core::AudioLayout::L2_1 => bail!(tr!("Opus は 2.1 の並びに対応していません。タイムラインの設定のチャンネルを変えるか、別の形式で書き出してください")),
        _ => Ok(()),
    }
}

/// CoreAudio AAC の指定を、FFmpeg の AAC に替える。CoreAudio AAC でなければ false
fn to_ffmpeg_aac(args: &mut Vec<String>) -> bool {
    let Some(i) = args.windows(2).position(|w| w[0] == "-c:a" && w[1] == "aac_at") else { return false };
    args[i + 1] = "aac".to_string();
    // CoreAudio AAC だけの指定（モード・品質・VBR の品質 -q:a）は外し、「FFmpeg AAC 320kbps (twoloop)」と同じ符号化に
    // （CoreAudio AAC の引数には -aac_coder を付けていない。VBR ではビットレートもないので 320k）
    let mut j = 0;
    while j < args.len() {
        if (lemonteavideo_media::coreaudio_aac::is_aac_at_option(&args[j]) || args[j] == "-q:a") && j + 1 < args.len() {
            args.drain(j..j + 2);
        } else {
            j += 1;
        }
    }
    if !args.iter().any(|a| a == "-b:a") {
        args.extend(["-b:a".to_string(), "320k".to_string()]);
    }
    if !args.iter().any(|a| a == "-aac_coder") {
        args.extend(["-aac_coder".to_string(), "twoloop".to_string()]);
    }
    true
}

/// 48 kHz より高いタイムライン: CoreAudio AAC は対応していないので、FFmpeg の AAC で 48 kHz にする。直したときの説明を返す
pub fn adapt_audio_for_rate(args: &mut Vec<String>, rate: u32) -> Option<String> {
    if rate <= 48000 || !to_ffmpeg_aac(args) {
        return None;
    }
    if !args.iter().any(|a| a == "-ar") {
        args.extend(["-ar".to_string(), "48000".to_string()]);
    }
    Some(tf!("CoreAudio AAC は {rate} Hz に対応していないので、FFmpeg の AAC (48000 Hz) で書き出しました"))
}

/// 3ch 以上のとき、音声のエンコーダーの指定を直す: CoreAudio AAC（2ch までにしている）は FFmpeg の AAC に、
/// 非可逆の形式のビットレートはチャンネル数に合わせて増やす（2ch での指定 × チャンネル数 / 2）。直したらその知らせ
pub fn adapt_audio_for_channels(args: &mut Vec<String>, channels: usize) -> Option<String> {
    if channels <= 2 {
        return None;
    }
    let mut note = None;
    if to_ffmpeg_aac(args) {
        note = Some(tf!("音声が {channels}ch のため、CoreAudio AAC の代わりに FFmpeg の AAC で書き出しました"));
    }
    let lossy = args.windows(2).any(|w| w[0] == "-c:a" && matches!(w[1].as_str(), "aac" | "libopus"));
    if lossy {
        if let Some(i) = args.iter().position(|a| a == "-b:a") {
            if let Some(k) = args.get(i + 1).and_then(|v| v.strip_suffix('k')).and_then(|v| v.parse::<u32>().ok()) {
                args[i + 1] = format!("{}k", k * channels as u32 / 2);
            }
        }
    }
    note
}

/// 16 ビット以下の整数の PCM に書き出すときに掛けるディザ（TPDF: 三角分布のノイズを 1 LSB ほど足してから丸める）。
/// 32 / 64-bit float のミックスを 16 ビットに丸めると、小さな音や消えていく音が粗い段になってひずむのを、
/// 細かいノイズに変える。24 ビット以上・浮動小数点・非可逆の形式（符号化の前は float）には掛けない
pub const DITHER_FILTER: &str = "aresample=dither_method=triangular";

/// 音声のエンコーダーが 16 ビット以下の整数の PCM なら、`-af` にディザを足す（すでに `-af` があれば後ろにつなぐ）
pub fn add_dither(args: &mut Vec<String>) {
    let low = args.windows(2).any(|w| matches!(w[0].as_str(), "-c:a" | "-acodec" | "-codec:a") && matches!(w[1].as_str(), "pcm_s16le" | "pcm_s16be" | "pcm_u8" | "pcm_s8"));
    if !low || args.iter().any(|a| a.contains("dither_method")) {
        return;
    }
    match args.iter().position(|a| a == "-af" || a == "-filter:a") {
        Some(i) if i + 1 < args.len() => args[i + 1] = format!("{},{DITHER_FILTER}", args[i + 1]),
        _ => args.extend(["-af".to_string(), DITHER_FILTER.to_string()]),
    }
}

/// 音声のエンコーダーが整数の PCM か (ディザが意味を持つもの)
pub fn integer_pcm(args: &[String]) -> bool {
    args.windows(2).any(|w| matches!(w[0].as_str(), "-c:a" | "-acodec" | "-codec:a") && w[1].starts_with("pcm_") && !w[1].starts_with("pcm_f"))
}

/// 音声のディザを利用者の指定にする（書き出しの画面の「ディザ」）。None は自動 (`add_dither`: 16 ビット以下の整数のときだけ)、
/// Some(true) は整数の PCM なら深さによらず掛ける、Some(false) は掛けない (`dither_method=none` を入れておくと `add_dither` も足さない)。
/// 整数の PCM でないときは何もしない
pub fn set_dither(args: &mut Vec<String>, dither: Option<bool>) {
    let Some(on) = dither else { return };
    if !integer_pcm(args) || args.iter().any(|a| a.contains("dither_method")) {
        return;
    }
    let f = if on { DITHER_FILTER } else { "aresample=dither_method=none" };
    match args.iter().position(|a| a == "-af" || a == "-filter:a") {
        Some(i) if i + 1 < args.len() => args[i + 1] = format!("{},{f}", args[i + 1]),
        _ => args.extend(["-af".to_string(), f.to_string()]),
    }
}

/// 一時ファイルの名前に付ける、プロセスの中で重ならない印（時刻 + 通し番号）。
/// 時刻だけだと、同じプロセスで同時に走る書き出し（テストは並行して走る）が同じ名前になり、互いの一時ファイルを上書き・削除することがあった
fn began_nanos() -> String {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    format!("{t}-{n}")
}

/// 素材のファイル（プロキシ指定時はプロキシがあればそちら）。
/// 元素材が見つからない場合（プロキシだけを受け取った協力者の PC など）はプロキシを使う。
/// `media_id` は素材の映像トラックの鍵でもよい（`lemonteavideo_core::video_key`）。素材の映像トラック以外の
/// 映像トラックはプロキシにないので、いつも元素材
pub fn media_path(project: &Project, media_id: &str, use_proxy: bool) -> Option<PathBuf> {
    media_path_with(project, media_id, use_proxy, |p| Path::new(p).exists())
}

/// `media_path` の、ファイルがあるかの調べ方を渡すもの（画面を描くスレッドでは、つながらない共有フォルダで止まらないように、覚えた結果を使う）
pub fn media_path_with(project: &Project, media_id: &str, use_proxy: bool, exists: impl Fn(&str) -> bool) -> Option<PathBuf> {
    let media_id = lemonteavideo_core::plain_key(media_id);
    if let (id, Some(_)) = lemonteavideo_core::split_video_key(media_id) {
        return project.media(id).map(|m| PathBuf::from(&m.path));
    }
    let m = project.media(media_id)?;
    if media_uses_proxy_with(project, media_id, use_proxy, exists) {
        return m.proxy.as_ref().map(|px| PathBuf::from(&px.path));
    }
    Some(PathBuf::from(&m.path))
}

/// 音声を読むファイルとストリームの番号（`media_path` の音声版。プレビューのミキサーとラウドネスの測定）。
/// プロキシは映像 1 本と元素材の音声を順に入れ直して作る（`-map 0:a?`）ので、ストリームの番号が元素材と違う。
/// 元素材の音声ストリーム `stream` を「何番目の音声か」でプロキシの番号に直す。直せない（元素材の音声の並びか
/// プロキシの中が分からない・数が違う）ときは、元素材があれば元素材から読む
pub fn audio_path(project: &Project, media_id: &str, stream: Option<u32>, use_proxy: bool) -> Option<(PathBuf, Option<u32>)> {
    let path = media_path(project, media_id, use_proxy)?;
    let Some(s) = stream else { return Some((path, None)) };
    if !media_uses_proxy(project, media_id, use_proxy) {
        return Some((path, Some(s)));
    }
    let m = project.media(media_id)?;
    let orig: Option<Vec<u32>> = m.info.as_ref().map(|i| i.audio.iter().map(|a| a.stream_index).collect());
    if let (Some(o), Some(p)) = (orig, lemonteavideo_media::proxy::proxy_audio(&path)) {
        if o.len() == p.len() {
            if let Some(k) = o.iter().position(|x| *x == s) {
                return Some((path, Some(p[k])));
            }
        }
    }
    let orig_path = PathBuf::from(&m.path);
    if orig_path.exists() {
        return Some((orig_path, Some(s)));
    }
    Some((path, Some(s)))
}

/// `media_path` がプロキシを返すか (プレビューの「プロキシ」の印・読み込みの大きさの判定用)。
/// プロキシのファイルがあって、プロキシ指定か元素材が見つからないとき true。ただしプロキシが今の映像の処理
/// （インターレース解除など）で作ったものでなければ、元素材があるかぎり元素材を使う。透過付きの素材で、プロキシに透明の情報
/// （アルファマット）がないときも同じ（`Media::proxy_usable`）
pub fn media_uses_proxy(project: &Project, media_id: &str, use_proxy: bool) -> bool {
    media_uses_proxy_with(project, media_id, use_proxy, |p| Path::new(p).exists())
}

/// `media_uses_proxy` の、ファイルの有無の調べ方 `exists` を渡すもの（画面では覚えておいた有無を使い、遅いドライブで止まらないように）
pub fn media_uses_proxy_with(project: &Project, media_id: &str, use_proxy: bool, exists: impl Fn(&str) -> bool) -> bool {
    // 素材の ID でないもの（別の映像トラックの鍵）は見つからないので false（元素材）
    let Some(m) = project.media(lemonteavideo_core::plain_key(media_id)) else { return false };
    m.proxy.as_ref().is_some_and(|px| exists(&px.path)) && ((use_proxy && m.proxy_ready(&exists)) || !exists(&m.path))
}

/// 元素材が見つからずプロキシで代用する素材の数（書き出し時の注意表示用）
pub fn proxy_only_count(project: &Project, exists: impl Fn(&str) -> bool) -> usize {
    project.media.iter().filter(|m| !exists(&m.path) && m.proxy.as_ref().is_some_and(|px| exists(&px.path))).count()
}

/// 合成エンジンを別スレッドで持てるよう、素材の場所だけを取り出したプロジェクト
/// 書き出しの合成（GPU で失敗したら途中から CPU に切り替える）
enum Comp {
    Cpu(Box<compose::Compositor>),
    Gpu(Box<gpu::GpuCompositor>),
}

fn project_paths(p: &Project) -> Project {
    let mut q = Project::new("", p.settings.clone());
    q.media = p.media.clone();
    q
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `-profile:v` は映像のエンコーダーのすぐ後ろ（`-c:a` より後ろだと、エンコーダーの差し替えのときに残る）
    #[test]
    fn profile_goes_next_to_the_encoder() {
        let mut a: Vec<String> = "-c:v h264_nvenc -cq 20 -c:a aac".split(' ').map(String::from).collect();
        add_profile(&mut a, "high10");
        assert_eq!(a.join(" "), "-c:v h264_nvenc -profile:v high10 -cq 20 -c:a aac");
    }

    /// 標準入力を待ち続ける子を、中止で止める。中止しなければ止めない
    #[test]
    fn cancel_stops_a_stuck_encoder() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let spawn = || {
            let mut c = if cfg!(windows) { Command::new("cmd") } else { Command::new("cat") };
            if cfg!(windows) {
                c.args(["/c", "set /p x="]);
            }
            Encoder(no_window(c.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null())).spawn().unwrap())
        };
        let cancel = std::sync::Arc::new(AtomicBool::new(false));
        let mut c = spawn();
        let _k = KillOnCancel::watch(&c.0, Some(cancel.clone()));
        std::thread::sleep(std::time::Duration::from_millis(400));
        assert!(c.0.try_wait().unwrap().is_none());
        cancel.store(true, Ordering::Relaxed);
        let t0 = Instant::now();
        while c.0.try_wait().unwrap().is_none() {
            assert!(t0.elapsed().as_secs() < 5, "中止しても止まらない");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    /// 書き出しのタイルの分け方: GPU のエンコーダーで 8192 を超えるときだけ。16K は 2x2、32K (32768x16384) は 4x2
    #[test]
    fn export_tiles_grid() {
        let nv: Vec<String> = ["-c:v", "hevc_nvenc", "-preset", "p4"].map(String::from).to_vec();
        let x265: Vec<String> = ["-c:v", "libx265"].map(String::from).to_vec();
        assert_eq!(export_tile_grid(&nv, 7680, 4320), None);
        assert_eq!(export_tile_grid(&nv, 16384, 12288), Some((2, 2)));
        assert_eq!(export_tile_grid(&nv, 15360, 8640), Some((2, 2)));
        assert_eq!(export_tile_grid(&nv, 32768, 16384), Some((4, 2)));
        assert_eq!(export_tile_grid(&nv, 16384, 8192), Some((2, 1)));
        assert_eq!(export_tile_grid(&x265, 16384, 12288), None);
        assert_eq!(tile_title(16384, 12288, 2, 2, 1, 0), "TR 2x2 16384x12288 8192x6144+8192+0");
        assert_eq!(tile_title(32768, 16384, 4, 2, 3, 1), "r1c3 4x2 32768x16384 8192x8192+24576+8192");
    }

    /// 複数 GPU の帯の分け方: 横長の帯を先に、16384 を超えない、タイルの境目にそろう
    #[test]
    fn band_plans() {
        assert_eq!(band_plan(16384, 12288, 2, 2, &[0]), None);
        assert_eq!(band_plan(16384, 12288, 2, 2, &[0, 1]), Some(vec![((0, 0, 16384, 6144), 0), ((0, 6144, 16384, 6144), 1)]));
        assert_eq!(band_plan(16384, 12288, 2, 2, &[0, 1, 2, 3]).unwrap().len(), 4);
        // 32K (4x2): 2 台は左右（横に 32768 の帯は 16384 を超える）、4 台は 2x2
        assert_eq!(band_plan(32768, 16384, 4, 2, &[0, 1]), Some(vec![((0, 0, 16384, 16384), 0), ((16384, 0, 16384, 16384), 1)]));
        assert_eq!(band_plan(32768, 16384, 4, 2, &[3, 2, 1, 0]), Some(vec![((0, 0, 16384, 8192), 3), ((16384, 0, 16384, 8192), 2), ((0, 8192, 16384, 8192), 1), ((16384, 8192, 16384, 8192), 0)]));
        assert_eq!(band_plan(16384, 12288, 2, 2, &[0, 1, 2]), None);
    }

    /// タイルごとの NVENC を本体の中で行うときの引数の分け方と、映像の入力を NUT にする
    #[test]
    fn split_encoder_args_for_tiles() {
        let v = |s: &str| presets::split_args(s);
        let (o, rest) = split_video_encoder_args(&v("-c:v hevc_nvenc -preset p7 -b:v 0 -cq 14 -rc-lookahead 60 -g 60 -pix_fmt p010le -c:a pcm_s16le -b:a 320k -tag:v hvc1 -movflags +faststart")).unwrap();
        let get = |k: &str| o.iter().find(|(a, _)| a == k).map(|(_, v)| v.as_str());
        if get("preset").is_some() {
            assert_eq!((get("b"), get("cq"), get("rc-lookahead"), get("g"), get("pix_fmt")), (Some("0"), Some("14"), Some("60"), Some("60"), None));
            assert_eq!(rest, v("-c:v copy -g 60 -c:a pcm_s16le -b:a 320k -tag:v hvc1 -movflags +faststart"));
        }
        assert!(split_video_encoder_args(&v("-c:v libx265 -crf 20")).is_none());
        // 一覧にない値を取らない引数が、次の引数を食べない。負の数は値
        let (o, rest) = split_video_encoder_args(&v("-bitexact -c:v hevc_nvenc -qp -1 -c:a flac")).unwrap();
        assert_eq!(rest[..3], v("-bitexact -c:v copy")[..]);
        if o.iter().any(|(k, _)| k == "qp") {
            assert!(o.contains(&("qp".to_string(), "-1".to_string())));
        }
        assert!(split_video_encoder_args(&v("-c:v hevc_nvenc -vf scale=100:100")).is_none());
        let mut a = v("-hide_banner -y -f rawvideo -pix_fmt yuv420p -s 16x16 -framerate 30 -i - -f f32le -i a.pcm out.mkv");
        nut_video_input(&mut a);
        assert_eq!(a, v("-hide_banner -y -f nut -i - -f f32le -i a.pcm out.mkv"));
    }

    /// タイルに分けて書いたものを、このアプリで 1 枚として読むと元と同じ（無劣化の FFV1 で、同梱の FFmpeg があるとき）
    #[test]
    fn tiled_output_reads_back_whole() {
        use lemonteavideo_media::video::{OutFormat, VideoDecoder};
        let ff = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deps/ffmpeg/bin").join(lemonteavideo_media::ffmpeg_exe::EXE);
        if !ff.exists() {
            return;
        }
        let d = std::env::temp_dir().join(format!("ltv_tiled_export_{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let (whole, tiled) = (d.join("whole.mkv"), d.join("tiled.mkv"));
        let src = "testsrc2=s=320x240:r=30:d=1,format=yuv420p";
        let base = |out: &std::path::Path| -> Vec<String> {
            ["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i", src, "-f", "lavfi", "-i", "sine=d=1", "-map", "0:v", "-map", "1:a", "-c:v", "ffv1", "-c:a", "flac"]
                .map(String::from)
                .into_iter()
                .chain([out.to_string_lossy().into_owned()])
                .collect()
        };
        assert!(Command::new(&ff).args(base(&whole)).status().unwrap().success());
        let mut a = base(&tiled);
        tile_output_args(&mut a, 320, 240, 2, 2);
        assert!(Command::new(&ff).args(&a).status().unwrap().success(), "{a:?}");
        let l = lemonteavideo_media::tiles::layout(&tiled).expect("タイルとして読めない");
        assert_eq!((l.cols, l.rows, l.width, l.height), (2, 2, 320, 240));
        let mut x = VideoDecoder::open_with(&whole, 320, 240, OutFormat::Yuv420p, false).unwrap();
        let mut y = VideoDecoder::open_with(&tiled, 320, 240, OutFormat::Yuv420p, false).unwrap();
        for _ in 0..5 {
            let (fx, fy) = (x.next_frame().unwrap().unwrap(), y.next_frame().unwrap().unwrap());
            assert!(fx.data == fy.data, "{} 秒の絵が違う", fx.pts_secs);
        }
        drop((x, y));
        let _ = std::fs::remove_dir_all(&d);
    }

    /// 書き出しのタイムコード: ドロップフレームの設定に従い、1 秒 255 フレームを超えるレートでは付けない
    #[test]
    fn start_timecodes() {
        use lemonteavideo_core::SequenceSettings;
        let df = SequenceSettings { frame_rate: Rational::new(30000, 1001), ..Default::default() };
        assert_eq!(start_timecode(&df, 1800).as_deref(), Some("00:01:00;02"));
        let ndf = SequenceSettings { non_drop_frame: true, ..df.clone() };
        assert_eq!(start_timecode(&ndf, 1800).as_deref(), Some("00:01:00:00"));
        let s25 = SequenceSettings { frame_rate: Rational::integer(25), ..Default::default() };
        assert_eq!(start_timecode(&s25, 0).as_deref(), Some("00:00:00:00"));
        let s1000 = SequenceSettings { frame_rate: Rational::integer(1000), ..Default::default() };
        assert_eq!(start_timecode(&s1000, 0), None);
    }

    /// 色拡張と 10 ビット: 色補正を付けた文字のタイムラインを 10 ビットで書き出すと、10 ビットの動画になる。
    /// GPU があれば GPU（色拡張に対応していれば Rgba32Float）、なければ CPU で合成する
    #[test]
    fn export_extended_10bit() {
        use lemonteavideo_core::command::Command;
        let ff = lemonteavideo_media::builder::find_ffmpeg();
        if !ff.exists() {
            eprintln!("ffmpeg がないので飛ばす");
            return;
        }
        let st = lemonteavideo_core::SequenceSettings { width: 320, height: 180, frame_rate: Rational::integer(30), bit_depth: lemonteavideo_core::BitDepth::Ten, color_extended: true, ..Default::default() };
        let mut ed = lemonteavideo_core::Editor::new(Project::new("t", st.clone()));
        let s = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: Some(st) }).unwrap().created[0].clone();
        let v = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: lemonteavideo_core::TrackKind::Video, name: "V1".into() }).unwrap().created[0].clone();
        let text = lemonteavideo_core::ClipSource::Text { text: "色".into(), style: Default::default() };
        let c = ed.apply(Command::AddClip { timeline_id: s.clone(), track_id: v, source: text, start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::new(1, 3), link: None }).unwrap().created[0].clone();
        ed.apply(Command::SetClipColor { timeline_id: s.clone(), clip_id: c, color: Some(lemonteavideo_core::ColorCorrection { temperature: 60.0, ..Default::default() }) }).unwrap();
        let out = std::env::temp_dir().join(format!("lemonteavideo-test-ext10-{}.mkv", std::process::id()));
        for gpu in [None, gpu::Gpu::headless().ok()] {
            let spec = ExportSpec {
                timeline_id: s.clone(),
                output: out.clone(),
                ffmpeg: ff.clone(),
                encoder_args: ["-c:v", "ffv1", "-c:a", "pcm_s16le"].map(String::from).to_vec(),
                range: None,
                size: None,
                use_proxy: false,
                decode: lemonteavideo_media::vram::DecodeMode::Cpu,
                cancel: None,
                chroma: None,
                bit_depth: None,
                chapters: false,
                gpu: gpu.clone(),
                frame_rate: None,
                sdr: false,
                alpha: Default::default(),
            };
            let r = export(&ed.project, &spec, |_| {}).unwrap();
            eprintln!("合成: {} (合成したフレーム {})", r.compositor, r.composed_frames);
            assert!(r.composed_frames > 0);
            if let Some(g) = &gpu {
                assert_eq!(r.gpu, g.supports_float32(), "{}", r.compositor);
            }
            let info = lemonteavideo_media::probe::probe(&out).unwrap();
            let pf = info.video.unwrap().pix_fmt;
            assert_eq!(lemonteavideo_core::BitDepth::from_pix_fmt(&pf), lemonteavideo_core::BitDepth::Ten, "{pf}");
        }
        let _ = std::fs::remove_file(&out);
    }

    /// デコードの選び方: 8K の素材 (testmedia/cam1.mov) を自動で書き出すと、どの素材を何で読んだかが結果に出る。
    /// CPU の指定では出さない（GPU のメモリを調べられない環境では自動は CPU で読んだと出る）
    #[test]
    fn export_decode_modes_report() {
        use lemonteavideo_core::command::Command;
        use lemonteavideo_media::vram::DecodeMode;
        let ff = lemonteavideo_media::builder::find_ffmpeg();
        let clip = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testmedia/cam1.mov");
        if !ff.exists() || !clip.exists() {
            eprintln!("ffmpeg か testmedia がないので飛ばす");
            return;
        }
        let st = lemonteavideo_core::SequenceSettings { width: 320, height: 180, frame_rate: Rational::integer(30), ..Default::default() };
        let mut ed = lemonteavideo_core::Editor::new(Project::new("t", st.clone()));
        let s = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: Some(st) }).unwrap().created[0].clone();
        let v = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: lemonteavideo_core::TrackKind::Video, name: "V1".into() }).unwrap().created[0].clone();
        let info = lemonteavideo_media::probe::probe(&clip).unwrap();
        let m = ed.apply(Command::AddMedia { path: clip.to_string_lossy().into(), info: Some(info), proxy: None, fingerprint: None }).unwrap().created[0].clone();
        let src = lemonteavideo_core::ClipSource::Media { media_id: m, stream_index: None };
        ed.apply(Command::AddClip { timeline_id: s.clone(), track_id: v, source: src, start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::integer(1), link: None }).unwrap();
        let out = std::env::temp_dir().join(format!("lemonteavideo-test-decode-{}.mkv", std::process::id()));
        for mode in [DecodeMode::Cpu, DecodeMode::Auto] {
            let spec = ExportSpec {
                timeline_id: s.clone(),
                output: out.clone(),
                ffmpeg: ff.clone(),
                encoder_args: ["-c:v", "ffv1", "-c:a", "pcm_s16le"].map(String::from).to_vec(),
                range: Some((0.0, 0.2)),
                size: None,
                use_proxy: false,
                decode: mode,
                cancel: None,
                chroma: None,
                bit_depth: None,
                chapters: false,
                gpu: None,
                frame_rate: None,
                sdr: false,
                alpha: Default::default(),
            };
            let r = export(&ed.project, &spec, |_| {}).unwrap();
            eprintln!("{mode:?}: {:?}", r.decode);
            match mode {
                DecodeMode::Cpu => assert_eq!(r.decode, None),
                _ => {
                    let d = r.decode.clone().unwrap();
                    assert!(d.contains("cam1.mov") && d.contains("自動"), "{d}");
                    // GPU のメモリが分かる環境で 8K 1 本なら GPU で読める（GPU のデコーダーで開けない環境なら、その理由で CPU）
                    if lemonteavideo_media::vram::query(None).is_some_and(|i| i.free() > 8 << 30) && !d.contains("開けない") {
                        assert!(d.contains("GPU"), "{d}");
                    }
                    assert!(r.summary(&out, 1.0).contains("デコード"));
                }
            }
        }
        let _ = std::fs::remove_file(&out);
    }

    /// 分数のフレームレート (30/1.001) で途中から書き出す: レートが分数のまま・タイムコードが範囲の先頭のドロップフレーム
    #[test]
    fn export_ntsc_drop_frame_timecode() {
        use lemonteavideo_core::command::Command;
        let ff = lemonteavideo_media::builder::find_ffmpeg();
        let probe_exe = ff.with_file_name(lemonteavideo_media::ffmpeg_exe::PROBE_EXE);
        if !ff.exists() || !probe_exe.exists() {
            eprintln!("ffmpeg / ffprobe がないので飛ばす");
            return;
        }
        let fps = Rational::new(30000, 1001);
        let st = lemonteavideo_core::SequenceSettings { width: 160, height: 90, frame_rate: fps, ..Default::default() };
        let mut ed = lemonteavideo_core::Editor::new(Project::new("t", st.clone()));
        let s = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: Some(st) }).unwrap().created[0].clone();
        let v = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: lemonteavideo_core::TrackKind::Video, name: "V1".into() }).unwrap().created[0].clone();
        let text = lemonteavideo_core::ClipSource::Text { text: "t".into(), style: Default::default() };
        ed.apply(Command::AddClip { timeline_id: s.clone(), track_id: v, source: text, start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::integer(70), link: None }).unwrap();
        let out = std::env::temp_dir().join(format!("lemonteavideo-test-df-{}.mkv", std::process::id()));
        // 1800 フレーム目 (00:01:00;02) から 3 フレーム
        let t0 = Rational::from_frames(1800, fps).as_f64();
        let spec = ExportSpec {
            timeline_id: s.clone(),
            output: out.clone(),
            ffmpeg: ff.clone(),
            encoder_args: ["-c:v", "ffv1", "-c:a", "pcm_s16le"].map(String::from).to_vec(),
            range: Some((t0, Rational::from_frames(1803, fps).as_f64())),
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
        export(&ed.project, &spec, |_| {}).unwrap();
        let info = lemonteavideo_media::probe::probe(&out).unwrap();
        assert_eq!(info.video.unwrap().frame_rate, fps);
        let o = std::process::Command::new(&probe_exe).args(["-v", "error", "-show_entries", "format_tags=TIMECODE", "-of", "default=nw=1:nk=1"]).arg(&out).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&o.stdout).trim(), "00:01:00;02");
        let _ = std::fs::remove_file(&out);
    }

    /// 書き出しのフレームレートをタイムラインより低くすると、その間隔で書き出す (60 fps のタイムラインの 1 秒を 30 fps で 30 フレーム)。
    /// タイムラインより高い指定はタイムラインの値になり、コマンドライン・AI からの指定は断る
    #[test]
    fn export_lower_frame_rate() {
        use lemonteavideo_core::command::Command;
        assert_eq!(parse_out_frame_rate("30", Rational::integer(60)), Ok(Some(Rational::integer(30))));
        assert_eq!(parse_out_frame_rate("29.97", Rational::integer(60)), Ok(Some(Rational::new(30000, 1001))));
        assert_eq!(parse_out_frame_rate("60", Rational::integer(60)), Ok(None));
        assert!(parse_out_frame_rate("120", Rational::integer(60)).is_err());
        assert_eq!(out_frame_rate(Rational::integer(60), Some(Rational::integer(120))), Rational::integer(60));
        let ff = lemonteavideo_media::builder::find_ffmpeg();
        if !ff.exists() {
            eprintln!("ffmpeg がないので飛ばす");
            return;
        }
        let st = lemonteavideo_core::SequenceSettings { width: 160, height: 90, frame_rate: Rational::integer(60), ..Default::default() };
        let mut ed = lemonteavideo_core::Editor::new(Project::new("t", st.clone()));
        let s = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: Some(st) }).unwrap().created[0].clone();
        let v = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: lemonteavideo_core::TrackKind::Video, name: "V1".into() }).unwrap().created[0].clone();
        let text = lemonteavideo_core::ClipSource::Text { text: "t".into(), style: Default::default() };
        ed.apply(Command::AddClip { timeline_id: s.clone(), track_id: v, source: text, start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::integer(1), link: None }).unwrap();
        let out = std::env::temp_dir().join(format!("lemonteavideo-test-fps-{}.mkv", std::process::id()));
        let spec = ExportSpec {
            timeline_id: s.clone(),
            output: out.clone(),
            ffmpeg: ff.clone(),
            encoder_args: ["-c:v", "ffv1", "-c:a", "pcm_s16le"].map(String::from).to_vec(),
            range: None,
            size: None,
            use_proxy: false,
            decode: lemonteavideo_media::vram::DecodeMode::Cpu,
            cancel: None,
            chroma: None,
            bit_depth: None,
            chapters: false,
            gpu: None,
            frame_rate: Some(Rational::integer(30)),
            sdr: false,
            alpha: Default::default(),
        };
        let mut frames = 0;
        export(&ed.project, &spec, |p| frames = p.total_frames).unwrap();
        assert_eq!(frames, 30);
        let info = lemonteavideo_media::probe::probe(&out).unwrap();
        assert_eq!(info.video.unwrap().frame_rate, Rational::integer(30));
        let _ = std::fs::remove_file(&out);
    }

    /// マルチパス: 同じ絵を 2 回通して書き出す。1 回だけより、決めたビットレートに近い大きさになり、進み具合は 0 から終わりまで戻らず、
    /// 音声も入り、1 回目の記録は残らない。対応していないエンコーダーなら 1 回で作って知らせる
    #[test]
    fn export_in_two_passes() {
        use lemonteavideo_core::command::Command;
        let ff = lemonteavideo_media::builder::find_ffmpeg();
        if !ff.exists() {
            eprintln!("ffmpeg がないので飛ばす");
            return;
        }
        let dir = std::env::temp_dir().join(format!("lemonteavideo-test-passes-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("a.mkv");
        let made = std::process::Command::new(&ff)
            .args("-v error -y -f lavfi -i color=gray:s=320x180:r=30:d=2 -f lavfi -i mandelbrot=s=320x180:r=30:start_scale=2:end_scale=0.01 -f lavfi -i sine=440:r=48000 -filter_complex [1:v]trim=0:2[m];[0:v][m]concat=n=2:v=1[o] -map [o] -map 2:a -t 4 -c:v ffv1 -pix_fmt yuv420p -c:a pcm_s16le".split(' '))
            .arg(&src)
            .status()
            .unwrap();
        assert!(made.success());
        let st = lemonteavideo_core::SequenceSettings { width: 320, height: 180, frame_rate: Rational::integer(30), ..Default::default() };
        let mut ed = lemonteavideo_core::Editor::new(Project::new("t", st.clone()));
        let s = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: Some(st) }).unwrap().created[0].clone();
        let info = lemonteavideo_media::probe::probe(&src).unwrap();
        let m = ed.apply(Command::AddMedia { path: src.to_string_lossy().into(), info: Some(info), proxy: None, fingerprint: None }).unwrap().created[0].clone();
        for kind in [lemonteavideo_core::TrackKind::Video, lemonteavideo_core::TrackKind::Audio] {
            let t = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind, name: "T".into() }).unwrap().created[0].clone();
            let source = lemonteavideo_core::ClipSource::Media { media_id: m.clone(), stream_index: None };
            ed.apply(Command::AddClip { timeline_id: s.clone(), track_id: t, source, start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::integer(4), link: None }).unwrap();
        }
        let go = |name: &str, args: &str| {
            let out = dir.join(name);
            let spec = ExportSpec {
                timeline_id: s.clone(),
                output: out.clone(),
                ffmpeg: ff.clone(),
                encoder_args: args.split(' ').map(String::from).collect(),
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
            let mut seen: Vec<(String, f64)> = Vec::new();
            let r = export(&ed.project, &spec, |p| seen.push((p.phase.to_string(), p.frame as f64 / p.total_frames.max(1) as f64))).unwrap();
            let i = lemonteavideo_media::probe::probe(&out).unwrap();
            assert!(i.video.is_some() && !i.audio.is_empty(), "{name}: {i:?}");
            assert!((i.duration.as_f64() - 4.0).abs() < 0.1, "{name}: {}", i.duration);
            (std::fs::metadata(&out).unwrap().len(), r, seen)
        };
        let (one, r, _) = go("one.mkv", "-c:v mpeg2video -b:v 400k -c:a libopus -b:a 64k");
        assert!(r.warnings.is_empty(), "{:?}", r.warnings);
        let (two, r, seen) = go("two.mkv", "-c:v mpeg2video -b:v 400k -c:a libopus -b:a 64k -pass 2");
        assert!(r.warnings.is_empty(), "{:?}", r.warnings);
        // 映像 400 kbps + 音声 64 kbps で 4 秒 = 232 KB
        let off = |n: u64| (n as f64 / 232_000.0 - 1.0).abs();
        println!("1 回 {one} → 2 回 {two} バイト");
        assert!(off(two) < 0.1 && off(two) <= off(one), "1 回 {one} → 2 回 {two}");
        // 回ごとに、戻らずに最後まで進む。1 回目が終わってから 2 回目
        for n in ["1 回目", "2 回目"] {
            let v: Vec<f64> = seen.iter().filter(|p| p.0.contains(n)).map(|p| p.1).collect();
            assert!(v.windows(2).all(|w| w[0] <= w[1]) && v.last() == Some(&1.0), "{n}: {seen:?}");
        }
        let at = |n: &str| seen.iter().position(|p| p.0.contains(n)).unwrap();
        assert!(seen[at("2 回目")..].iter().all(|p| !p.0.contains("1 回目")) && at("1 回目") < at("2 回目"), "{seen:?}");
        let left = std::fs::read_dir(std::env::temp_dir()).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().starts_with(&format!("lemonteavideo-export-{}-pass", std::process::id()))).count();
        assert_eq!(left, 0, "1 回目の記録が残っている");
        // 対応していないもの
        let (_, r, _) = go("no.mkv", "-c:v libopenh264 -b:v 400k -c:a libopus -pass 2");
        assert!(r.warnings.iter().any(|w| w.contains("マルチパス")), "{:?}", r.warnings);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A87: PQ の書き出しにマスタリングの情報 (タイムラインの設定、決めていなければ HDR のピーク) を付け、読み込むと素材の情報になる。
    /// 素材に合わせるとタイムラインに写る
    #[test]
    fn export_pq_mastering_round_trip() {
        use lemonteavideo_core::command::Command;
        use lemonteavideo_core::{BitDepth, ColorSpace, HdrMastering, MasteringPrimaries};
        let ff = lemonteavideo_media::builder::find_ffmpeg();
        if !ff.exists() {
            eprintln!("ffmpeg がないので飛ばす");
            return;
        }
        let fixed = HdrMastering { primaries: MasteringPrimaries::Bt2020, max_nits: 4000.0, min_nits: 0.005, max_cll: 1000, max_fall: 400 };
        for (n, mastering, want) in [(0, Some(fixed), fixed), (1, None, HdrMastering::auto(600.0))] {
            let st = lemonteavideo_core::SequenceSettings { width: 64, height: 36, color_space: ColorSpace::Bt2020Pq, bit_depth: BitDepth::Ten, color_hdr_peak: 600.0, hdr_mastering: mastering, ..Default::default() };
            let mut ed = lemonteavideo_core::Editor::new(Project::new("t", st.clone()));
            let s = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: Some(st) }).unwrap().created[0].clone();
            let v = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: lemonteavideo_core::TrackKind::Video, name: "V1".into() }).unwrap().created[0].clone();
            let text = lemonteavideo_core::ClipSource::Text { text: "t".into(), style: Default::default() };
            ed.apply(Command::AddClip { timeline_id: s.clone(), track_id: v, source: text, start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::integer(1), link: None }).unwrap();
            let out = std::env::temp_dir().join(format!("lemonteavideo-test-hdr{n}-{}.mkv", std::process::id()));
            let spec = ExportSpec {
                timeline_id: s.clone(),
                output: out.clone(),
                ffmpeg: ff.clone(),
                encoder_args: ["-c:v", "ffv1", "-an"].map(String::from).to_vec(),
                range: Some((0.0, 0.1)),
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
            export(&ed.project, &spec, |_| {}).unwrap();
            let vi = lemonteavideo_media::probe::probe(&out).unwrap().video.unwrap();
            let _ = std::fs::remove_file(&out);
            let h = vi.hdr.expect("マスタリングの情報が書かれていない");
            assert_eq!((h.primaries, h.max_cll, h.max_fall), (want.primaries, want.max_cll, want.max_fall), "{h:?}");
            assert!((h.max_nits - want.max_nits).abs() < 0.01 && (h.min_nits - want.min_nits).abs() < 1e-4, "{h:?}");
            // 素材に合わせると写る
            let src = lemonteavideo_media::builder::settings_for(&vi);
            let merged = lemonteavideo_core::SequenceSettings::default().with_source(&src);
            assert_eq!(merged.hdr_mastering, Some(h));
        }
    }

    fn write_sine(p: &Path, amp: f32, secs: f64) {
        let n = (secs * AUDIO_RATE as f64) as usize;
        let mut b = Vec::with_capacity(n * 8);
        for i in 0..n {
            let v = (i as f32 / AUDIO_RATE as f32 * 1000.0 * std::f32::consts::TAU).sin() * amp;
            b.extend_from_slice(&v.to_le_bytes());
            b.extend_from_slice(&v.to_le_bytes());
        }
        std::fs::write(p, b).unwrap();
    }

    fn read(p: &Path) -> Vec<f32> {
        std::fs::read(p).unwrap().chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
    }

    fn lufs(x: &[f32]) -> f64 {
        let mut m = ebur128::EbuR128::new(2, AUDIO_RATE, ebur128::Mode::I).unwrap();
        m.add_frames_f32(x).unwrap();
        m.loudness_global().unwrap()
    }

    /// 一時ファイルの印は、同時に呼んでも重ならない（並行して走る書き出しが互いの一時ファイルを壊さない）
    #[test]
    fn temp_tags_are_unique_across_threads() {
        let hs: Vec<_> = (0..8).map(|_| std::thread::spawn(|| (0..1000).map(|_| began_nanos()).collect::<Vec<_>>())).collect();
        let all: Vec<String> = hs.into_iter().flat_map(|h| h.join().unwrap()).collect();
        let set: std::collections::HashSet<_> = all.iter().collect();
        assert_eq!(set.len(), all.len());
    }

    /// 書き出しの音量の仕上げ: 全体を目標のラウドネスに合わせ、ピークを超えない。長さは変わらない
    #[test]
    fn finish_audio_levels_and_limits() {
        let p = std::env::temp_dir().join(format!("ltv-finish-{}-{}.f32", std::process::id(), began_nanos()));
        write_sine(&p, 0.05, 4.0);
        let before = read(&p);
        let g = loudness::master_gain_db(lufs(&before), -14.0);
        finish_audio::<f32>(&p, AUDIO_RATE, 2, g, Some(-1.0), None, &mut |_| {}).unwrap();
        let after = read(&p);
        assert_eq!(after.len(), before.len());
        assert!((lufs(&after) - -14.0).abs() < 0.2, "{}", lufs(&after));
        // 目標が大きすぎてピークを超える分は抑える
        write_sine(&p, 0.05, 4.0);
        let g = loudness::master_gain_db(lufs(&before), -3.0);
        finish_audio::<f32>(&p, AUDIO_RATE, 2, g, Some(-1.0), None, &mut |_| {}).unwrap();
        let th = 10f32.powf(-1.0 / 20.0);
        assert!(read(&p).iter().all(|v| v.abs() <= th + 1e-6));
        let _ = std::fs::remove_file(&p);
    }
}
