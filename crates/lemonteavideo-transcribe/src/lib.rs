//! 文字起こし（whisper.cpp）。
//!
//! - 素材の指定範囲だけを 16kHz モノラルで読み出して Whisper に渡す（範囲限定の文字起こし）。
//! - 長い範囲は数分ごとのチャンクに分けて処理する。チャンクの境目は発話を切らないよう、
//!   境目付近で最も静かな位置を選ぶ。
//! - 結果の時刻は素材内の時刻（`lemonteavideo_core::Transcript` にそのまま入れられる）。
//!
//! GPU: 既定のビルドは CUDA（`cuda` 機能）と Vulkan（`vulkan` 機能）の両方を入れ、実行時に選ぶ（[`device`]）。
//! NVIDIA の対応世代は CUDA、ほかの GPU（AMD・Intel・対象外の NVIDIA）は Vulkan、どちらもなければ CPU。

#[macro_use]
extern crate lemonteavideo_i18n;

use lemonteavideo_media::audio_reader::AudioReader;
use std::path::{Path, PathBuf};
use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters};

pub mod device;
pub mod models;

pub const SAMPLE_RATE: u32 = 16_000;

#[derive(Debug, thiserror::Error)]
pub enum TranscribeError {
    #[error("{}", tf!("モデルを読み込めません ({0}): {1}", _0, _1))]
    Model(String, String),
    #[error("{}", tf!("音声の読み込みに失敗: {0}", _0))]
    Media(#[from] lemonteavideo_media::MediaError),
    #[error("{}", tf!("Whisper の処理に失敗: {0}", _0))]
    Whisper(String),
    #[error("{0}")]
    Cpu(String),
    #[error("{}", tr!("中止しました"))]
    Cancelled,
}

pub type Result<T> = std::result::Result<T, TranscribeError>;

#[derive(Clone, Debug)]
pub struct Options {
    /// `None` なら自動判定
    pub language: Option<String>,
    /// 固有名詞などの認識を助ける文（例: 出演者名やワールド名）
    pub initial_prompt: Option<String>,
    /// 1 チャンクの長さ（秒）
    pub chunk_secs: f64,
    /// ビームサーチ幅（0 なら貪欲法。大きいほど精度が上がり遅くなる）
    pub beam_size: i32,
    /// 音声区間検出のしきい値（0〜1。低いほど歌や小声も拾う。0 なら検出を使わず全区間を渡す）
    pub vad_threshold: f32,
    /// true になったら、チャンクの途中でも止める（`TranscribeError::Cancelled`）
    pub cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
}

impl Default for Options {
    fn default() -> Self {
        Options { language: Some("ja".into()), initial_prompt: None, chunk_secs: 300.0, beam_size: 0, vad_threshold: 0.5, cancel: None }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Segment {
    /// 素材内の時刻（秒）
    pub start: f64,
    pub end: f64,
    pub text: String,
    /// 「発話なし」の確率（Whisper の推定）
    pub no_speech: f32,
    /// トークン確率の平均（信頼度の目安）
    pub confidence: f32,
}

#[derive(Clone, Debug)]
pub struct Output {
    pub language: String,
    pub segments: Vec<Segment>,
}

/// 進捗通知。`done` は処理済みの秒数（範囲の先頭から）、`total` は範囲の長さ。
/// `false` を返すと中止する。新しく確定した行も渡す（逐次表示用）。
pub trait Progress {
    fn update(&mut self, done: f64, total: f64, new_segments: &[Segment]) -> bool;
}

impl<F: FnMut(f64, f64, &[Segment]) -> bool> Progress for F {
    fn update(&mut self, done: f64, total: f64, new_segments: &[Segment]) -> bool {
        self(done, total, new_segments)
    }
}

/// whisper.cpp の CUDA カーネルを入れてある GPU の世代か（計算能力 `major.minor`）。
/// `.cargo/config.toml` の `CMAKE_CUDA_ARCHITECTURES`（"75-real;86-real;89-real;120"）と合わせる:
/// 7.5（Turing）、8.6〜8.9（Ampere の RTX 30 系・Ada。8.6 の機械語は同じ 8 系の 8.6 以上で動く）、12.x 以上（Blackwell。120 の PTX）。
/// 6.x 以前（GTX 10 系など）・8.0（A100）・9.0（H100）・10.x は入っていない
pub fn arch_supported(major: i32, minor: i32) -> bool {
    match major {
        7 => minor >= 5,
        8 => minor >= 6,
        12.. => true,
        _ => false,
    }
}

#[cfg(feature = "cuda")]
mod cuda {
    // CUDA のランタイム（whisper-rs-sys が cudart をリンクしている）
    unsafe extern "C" {
        fn cudaGetDeviceCount(count: *mut i32) -> i32;
        fn cudaDeviceGetAttribute(value: *mut i32, attr: i32, device: i32) -> i32;
    }
    const COMPUTE_CAPABILITY_MAJOR: i32 = 75;
    const COMPUTE_CAPABILITY_MINOR: i32 = 76;

    /// CUDA の 0 番の GPU の計算能力（GPU がない・ドライバーが古いなどで分からなければ None）
    pub fn capability() -> Option<(i32, i32)> {
        let (mut n, mut major, mut minor) = (0i32, 0i32, 0i32);
        // SAFETY: 出力の値を書くだけの CUDA ランタイムの関数。0 = cudaSuccess
        unsafe {
            if cudaGetDeviceCount(&mut n) != 0 || n < 1 {
                return None;
            }
            if cudaDeviceGetAttribute(&mut major, COMPUTE_CAPABILITY_MAJOR, 0) != 0 || cudaDeviceGetAttribute(&mut minor, COMPUTE_CAPABILITY_MINOR, 0) != 0 {
                return None;
            }
        }
        Some((major, minor))
    }
}

/// 文字起こしを GPU（CUDA の 0 番の GPU）でできるか。できなければ理由。
/// 入れていない世代の GPU で GPU を使うと、whisper.cpp が CUDA の処理で止まってアプリごと強制終了する（RTX 4070 Ti Super で起きた）ので、
/// 先に確かめて CPU で文字起こしする
pub fn gpu_supported() -> std::result::Result<(), String> {
    #[cfg(feature = "cuda")]
    {
        match cuda::capability() {
            None => Err(tr!("CUDA の GPU が見つかりません (GPU がない・ドライバーが古いなど)").into()),
            Some((ma, mi)) if !arch_supported(ma, mi) => Err(tf!("この GPU (計算能力 {ma}.{mi}) 向けの文字起こしの処理が入っていません")),
            Some(_) => Ok(()),
        }
    }
    #[cfg(not(feature = "cuda"))]
    {
        Ok(())
    }
}

/// この CPU で文字起こしの部品 (whisper.cpp。AVX2 の命令で作ってある。.cargo/config.toml の GGML_NATIVE) を動かせるか。
/// 確かめずに動かすと、AVX2 のない CPU ではアプリごと落ちる（GPU で文字起こしするときも、準備は CPU で動く）
pub fn cpu_supported() -> std::result::Result<(), String> {
    #[cfg(target_arch = "x86_64")]
    {
        let have = [
            ("AVX2", std::arch::is_x86_feature_detected!("avx2")),
            ("FMA", std::arch::is_x86_feature_detected!("fma")),
            ("F16C", std::arch::is_x86_feature_detected!("f16c")),
            ("BMI2", std::arch::is_x86_feature_detected!("bmi2")),
        ];
        let missing: Vec<&str> = have.iter().filter(|h| !h.1).map(|h| h.0).collect();
        if !missing.is_empty() {
            return Err(tf!("この PC の CPU では文字起こしを使えません (必要な命令 {} がありません)", missing.join(tr!("・"))));
        }
    }
    Ok(())
}

pub struct Transcriber {
    ctx: WhisperContext,
    pub model_name: String,
    /// GPU で文字起こしするか（`load` で GPU を頼んでも、使えない GPU なら false）
    pub on_gpu: bool,
    /// 使う装置（"CUDA: NVIDIA GeForce RTX 5090"・"Vulkan: Intel(R) UHD Graphics 770"・"CPU"）
    pub device: String,
    /// 音声区間検出（Silero VAD）のモデル。見つからなければ検出なしで全区間を文字起こしする。
    pub vad_model: Option<PathBuf>,
    /// これ以上のトークン ID は特殊トークン（タイムスタンプなど）
    eot: i32,
}

/// 既定のモデル。環境変数 `LEMONTEAVIDEO_WHISPER_MODEL` → ダウンロード済みの large-v3-turbo →
/// 各フォルダ（`models::search_dirs`）に手動で置かれた他のモデル、の順に探す。
pub fn find_default_model() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("LEMONTEAVIDEO_WHISPER_MODEL").map(PathBuf::from).filter(|p| p.is_file()) {
        return Some(p);
    }
    if let Some(p) = models::locate(&models::WHISPER_TURBO) {
        return Some(p);
    }
    let names = ["ggml-large-v3-turbo-q5_0.bin", "ggml-large-v3.bin", "ggml-medium.bin", "ggml-small.bin"];
    models::search_dirs().into_iter().flat_map(|d| names.map(|n| d.join(n))).find(|p| p.is_file())
}

/// whisper.cpp が計算の合間に呼ぶ。true を返すと計算をやめる
unsafe extern "C" fn abort_if_set(p: *mut std::ffi::c_void) -> bool {
    // SAFETY: `transcribe_file` が渡した AtomicBool
    unsafe { (*(p as *const std::sync::atomic::AtomicBool)).load(std::sync::atomic::Ordering::Relaxed) }
}

/// whisper.cpp に渡せるパス。Windows の whisper.cpp は 2 つ組みの UTF-16 になる文字（𠮷・絵文字など）のパスで C++ の例外を投げて
/// アプリごと止まるので、そのときは 8.3 形式の名前にし、それもなければエラーにする（ほかの OS では、UTF-8 のまま渡せる）
fn whisper_path(p: &Path) -> Result<String> {
    let ok = |s: &str| cfg!(not(windows)) || s.chars().all(|c| (c as u32) < 0x1_0000);
    let err = || TranscribeError::Model(p.display().to_string(), tr!("モデルの場所に、文字起こしで使えない文字 (絵文字など) があります。環境変数 LEMONTEAVIDEO_MODELS で別のフォルダを指定してください").into());
    let s = p.to_str().ok_or_else(err)?;
    if ok(s) {
        return Ok(s.to_string());
    }
    short_path(p).filter(|s| ok(s)).ok_or_else(err)
}

/// 8.3 形式のパス（ドライブで作らない設定なら元のまま）
fn short_path(p: &Path) -> Option<String> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetShortPathNameW(long: *const u16, short: *mut u16, len: u32) -> u32;
        }
        let w: Vec<u16> = p.as_os_str().encode_wide().chain([0]).collect();
        let mut buf = vec![0u16; 1024];
        // SAFETY: w は 0 で終わる文字列、buf は len 文字ぶん書ける
        let n = unsafe { GetShortPathNameW(w.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) } as usize;
        (n > 0 && n < buf.len()).then(|| String::from_utf16(&buf[..n]).ok()).flatten()
    }
    #[cfg(not(windows))]
    {
        let _ = p;
        None
    }
}

impl Transcriber {
    /// `use_gpu` なら GPU を選ぶ（[`device::choose`]: CUDA → Vulkan）。使える GPU がなければ CPU で文字起こしする（`on_gpu` が false になる）
    pub fn load(model: &Path, use_gpu: bool) -> Result<Self> {
        cpu_supported().map_err(TranscribeError::Cpu)?;
        whisper_rs::install_logging_hooks(); // whisper.cpp の大量のログを抑える（log クレート経由に）
        let choice = if use_gpu {
            device::choose(&device::gpu_devices(), gpu_supported(), device::Force::from_env())
        } else {
            device::Choice::Cpu(tr!("CPU を指定").into())
        };
        let gpu_device = match &choice {
            device::Choice::Gpu { gpu_device, .. } => Some(*gpu_device),
            device::Choice::Cpu(why) => {
                if use_gpu {
                    eprintln!("文字起こしは CPU で行います: {why}");
                }
                None
            }
        };
        let use_gpu = gpu_device.is_some();
        let mut cp = WhisperContextParameters::default();
        cp.use_gpu(use_gpu);
        cp.gpu_device(gpu_device.unwrap_or(0) as i32);
        cp.flash_attn(use_gpu);
        if use_gpu {
            lemonteavideo_media::gpu_share::prepare_cuda();
        }
        let ctx = WhisperContext::new_with_params(whisper_path(model)?, cp)
            .map_err(|e| TranscribeError::Model(model.display().to_string(), e.to_string()))?;
        let model_name = model
            .file_stem()
            .map(|s| s.to_string_lossy().trim_start_matches("ggml-").to_string())
            .unwrap_or_default();
        let vad_model = models::locate(&models::SILERO_VAD);
        let eot = ctx.token_eot();
        Ok(Transcriber { ctx, model_name, on_gpu: use_gpu, device: choice.label(), vad_model, eot })
    }

    /// `path` の音声ストリーム `stream_index`（`None` なら既定の音声）の [from, to) 秒を文字起こしする。
    pub fn transcribe_file(
        &self,
        path: &Path,
        stream_index: Option<usize>,
        from: f64,
        to: f64,
        opts: &Options,
        progress: &mut dyn Progress,
    ) -> Result<Output> {
        let total = (to - from).max(0.0);
        // HDD では同じドライブのファイルを読むほかの処理と順番に読む（待つ間も中止できるように）
        let mut stopped = false;
        let opened = AudioReader::open_scan(path, stream_index, SAMPLE_RATE, 1, &mut || {
            stopped = !progress.update(0.0, total, &[]);
            !stopped
        });
        if stopped {
            return Err(TranscribeError::Cancelled);
        }
        let (mut reader, _turn) = opened?;
        reader.seek(from)?;
        let mut state = self.ctx.create_state().map_err(|e| TranscribeError::Whisper(e.to_string()))?;
        let mut vad = match self.vad_model.as_deref().filter(|_| opts.vad_threshold > 0.0) {
            Some(p) => {
                let p = &*whisper_path(p)?;
                let mut vp = whisper_rs::WhisperVadContextParams::new();
                vp.set_n_threads(4);
                vp.set_use_gpu(false); // 小さいモデルなので CPU で十分
                Some(whisper_rs::WhisperVadContext::new(p, vp).map_err(|e| TranscribeError::Model(p.into(), e.to_string()))?)
            }
            None => None,
        };

        let rate = SAMPLE_RATE as f64;
        let chunk = (opts.chunk_secs.max(30.0) * rate) as usize;
        // 境目を探す範囲（チャンク末尾の何秒か）
        let search = (10.0 * rate) as usize;
        let total_samples = (total * rate).round() as usize;

        let mut pending: Vec<f32> = Vec::new(); // 前のチャンクの残り
        let mut pending_start = from; // pending[0] の素材時刻
        let mut read_total = 0usize;
        let mut segments = Vec::new();
        let mut language = opts.language.clone().unwrap_or_default();

        while read_total < total_samples || !pending.is_empty() {
            // チャンク分になるまで読み足す
            let want = chunk.saturating_sub(pending.len()).min(total_samples - read_total);
            if want > 0 {
                reader.read(want, &mut pending)?;
                read_total += want;
            }
            let last = read_total >= total_samples;
            // 処理する長さ: 最後なら全部、そうでなければ末尾付近の静かな位置まで
            let cut = if last { pending.len() } else { quiet_point(&pending, pending.len().saturating_sub(search), pending.len()) };
            let piece = &pending[..cut];

            // 音声区間検出で発話部分だけをつなげる（無音・BGM のみの区間で起きる幻覚を防ぎ、速くなる）
            let (speech, map) = match vad.as_mut() {
                Some(v) => speech_only(v, piece, opts.vad_threshold)?,
                None => (piece.to_vec(), vec![MapPiece { cat: 0, orig: 0, len: piece.len() }]),
            };

            if speech.len() as f64 / rate >= 0.3 {
                let mut params = FullParams::new(if opts.beam_size > 1 {
                    SamplingStrategy::BeamSearch { beam_size: opts.beam_size, patience: -1.0 }
                } else {
                    SamplingStrategy::Greedy { best_of: 1 }
                });
                params.set_language(Some(opts.language.as_deref().unwrap_or("auto")));
                params.set_print_progress(false);
                params.set_print_realtime(false);
                params.set_print_timestamps(false);
                params.set_print_special(false);
                // 詰めた無音をまたぐ行を分けるため、語ごとの時刻も求める（`split_at_gaps`）
                params.set_token_timestamps(map.len() > 1);
                params.set_suppress_blank(true);
                params.set_suppress_nst(true);
                params.set_no_context(false);
                params.set_n_threads(lemonteavideo_media::cpu::transcribe_threads() as i32);
                if let Some(p) = &opts.initial_prompt {
                    params.set_initial_prompt(p);
                }
                if let Some(c) = &opts.cancel {
                    // SAFETY: 渡す場所は `opts` が持つ AtomicBool で、`full` が返るまで生きている。呼ばれる関数は読むだけ
                    unsafe {
                        params.set_abort_callback(Some(abort_if_set));
                        params.set_abort_callback_user_data(std::sync::Arc::as_ptr(c) as *mut std::ffi::c_void);
                    }
                }
                let r = state.full(params, &speech);
                if opts.cancel.as_ref().is_some_and(|c| c.load(std::sync::atomic::Ordering::Relaxed)) {
                    return Err(TranscribeError::Cancelled);
                }
                r.map_err(|e| TranscribeError::Whisper(e.to_string()))?;
                if language.is_empty() {
                    language = whisper_rs::get_lang_str(state.full_lang_id_from_state()).unwrap_or("").to_string();
                }
                let n = state.full_n_segments();
                let first_new = segments.len();
                for i in 0..n {
                    let Some(seg) = state.get_segment(i) else { continue };
                    let text = seg.to_str_lossy().map(|s| s.trim().to_string()).unwrap_or_default();
                    if text.is_empty() || is_noise(&text) {
                        continue;
                    }
                    let nt = seg.n_tokens();
                    let tokens: Vec<Token> = (0..nt)
                        .filter_map(|k| seg.get_token(k))
                        .filter(|t| t.token_id() < self.eot)
                        .map(|t| {
                            let d = t.token_data();
                            Token { bytes: t.to_bytes().map(|b| b.to_vec()).unwrap_or_default(), t0: d.t0, t1: d.t1, p: t.token_probability() }
                        })
                        .collect();
                    let no_speech = seg.no_speech_probability();
                    let (t0, t1) = (seg.start_timestamp(), seg.end_timestamp());
                    // 長い区間に短い文だけの行（幻覚）かは、つなげた音声の上の長さで見る（元の位置に戻すと、詰めた無音の分だけ
                    // 長くなり、離れた短い発言をまとめた行を捨てていた）
                    if is_sparse_hallucination(&text, (t1 - t0).max(0) as f64 / 100.0) {
                        continue;
                    }
                    let mean = |p: &[f32]| if p.is_empty() { 0.0 } else { p.iter().sum::<f32>() / p.len() as f32 };
                    let whole = || vec![Part { t0, t1, text: text.clone(), p: mean(&tokens.iter().map(|t| t.p).collect::<Vec<_>>()) }];
                    let parts = split_at_gaps(&tokens, &map, t0, t1).unwrap_or_else(whole);
                    let piece_end = pending_start + piece.len() as f64 / rate;
                    for q in parts {
                        // タイムスタンプは 10ms 単位（つなげた音声上の位置 → 元の位置へ戻す）
                        let to_orig = |cs: i64, end: bool| pending_start + map_back(&map, cs.max(0) as usize * CS, end) as f64 / rate;
                        let (s, e) = (to_orig(q.t0, false), to_orig(q.t1, true));
                        let (s, e) = (s.min(piece_end), e.clamp(s.min(piece_end), piece_end));
                        if std::env::var_os("LEMONTEAVIDEO_TR_DEBUG").is_some() {
                            eprintln!("    dbg {s:.2}-{e:.2} ns={no_speech:.2} conf={:.2} {}", q.p, q.text);
                        }
                        segments.push(Segment { start: s, end: e, text: q.text, no_speech, confidence: q.p });
                    }
                }
                let done = (pending_start - from) + piece.len() as f64 / rate;
                if !progress.update(done.min(total), total, &segments[first_new..]) {
                    return Err(TranscribeError::Cancelled);
                }
            } else {
                let done = (pending_start - from) + piece.len() as f64 / rate;
                if !progress.update(done.min(total), total, &[]) {
                    return Err(TranscribeError::Cancelled);
                }
            }            pending_start += cut as f64 / rate;
            pending.drain(..cut);
            if last {
                break;
            }
        }
        drop_isolated_short(&mut segments);
        Ok(Output { language, segments })
    }
}

/// 前後 20 秒以上何もない短い一言（「はい」など）を除く。
/// 音声区間検出を使わないとき、無音・BGM の 30 秒窓の終わりに Whisper が出す幻覚。
fn drop_isolated_short(segs: &mut Vec<Segment>) {
    const ISOLATION: f64 = 20.0;
    let keep: Vec<bool> = (0..segs.len())
        .map(|i| {
            let chars = segs[i].text.chars().filter(|c| c.is_alphanumeric()).count();
            let prev_gap = if i == 0 { f64::INFINITY } else { segs[i].start - segs[i - 1].end };
            let next_gap = segs.get(i + 1).map_or(f64::INFINITY, |n| n.start - segs[i].end);
            !(chars <= 4 && prev_gap >= ISOLATION && next_gap >= ISOLATION)
        })
        .collect();
    let mut k = keep.into_iter();
    segs.retain(|_| k.next().unwrap());
}

/// つなげた音声（cat）と元の音声（orig）の対応。サンプル単位。
#[derive(Clone, Copy, Debug, PartialEq)]
struct MapPiece {
    cat: usize,
    orig: usize,
    len: usize,
}

/// 区間の間に挟む無音（Whisper が文の切れ目として扱えるように）
const GAP: usize = (SAMPLE_RATE / 10 * 3) as usize; // 0.3 秒

/// 発話区間を前後に少し広げ、近いものはまとめる。入出力はサンプル単位の [start, end)。
fn merge_regions(mut r: Vec<(usize, usize)>, n: usize) -> Vec<(usize, usize)> {
    let pad = (SAMPLE_RATE / 5) as usize; // 0.2 秒
    let join = (SAMPLE_RATE as usize) * 2 / 3; // 0.67 秒未満の切れ目はつなぐ
    r.sort();
    let mut out: Vec<(usize, usize)> = Vec::new();
    for (s, e) in r {
        let (s, e) = (s.saturating_sub(pad), (e + pad).min(n));
        if s >= e {
            continue;
        }
        match out.last_mut() {
            Some(l) if s <= l.1 + join => l.1 = l.1.max(e),
            _ => out.push((s, e)),
        }
    }
    out
}

fn speech_only(v: &mut whisper_rs::WhisperVadContext, x: &[f32], threshold: f32) -> Result<(Vec<f32>, Vec<MapPiece>)> {
    let mut vp = whisper_rs::WhisperVadParams::new();
    vp.set_threshold(threshold);
    vp.set_min_silence_duration(300);
    vp.set_speech_pad(0);
    let segs = v.segments_from_samples(vp, x).map_err(|e| TranscribeError::Whisper(tf!("音声区間検出: {e}")))?;
    let cs = SAMPLE_RATE as f32 / 100.0;
    let regions: Vec<(usize, usize)> = segs.map(|s| ((s.start * cs).max(0.0) as usize, ((s.end * cs) as usize).min(x.len()))).collect();
    let regions = merge_regions(regions, x.len());
    let mut out = Vec::new();
    let mut map = Vec::new();
    for (s, e) in regions {
        if !out.is_empty() {
            out.resize(out.len() + GAP, 0.0);
        }
        map.push(MapPiece { cat: out.len(), orig: s, len: e - s });
        out.extend_from_slice(&x[s..e]);
    }
    Ok((out, map))
}

/// 10ms（タイムスタンプの単位）のサンプル数
const CS: usize = SAMPLE_RATE as usize / 100;
/// 詰めた無音がこれより長ければ、またいだ行を分ける（サンプル）
const SPLIT_GAP: usize = SAMPLE_RATE as usize;

/// 語（トークン）: 文字のバイト（1 文字が 2 つに分かれていることがある）と、つなげた音声の上の時刻（10ms 単位）・確からしさ
struct Token {
    bytes: Vec<u8>,
    t0: i64,
    t1: i64,
    p: f32,
}

/// 行の一部（時刻はつなげた音声の上の 10ms 単位）
#[derive(Debug, PartialEq)]
struct Part {
    t0: i64,
    t1: i64,
    text: String,
    p: f32,
}

/// 詰めた長い無音をまたぐ行を、語の時刻でその無音の所で分ける。またいでいない・分けられないときは None（1 行のまま）
fn split_at_gaps(tokens: &[Token], map: &[MapPiece], t0: i64, t1: i64) -> Option<Vec<Part>> {
    // 長い無音のすぐ後の区間の始まり（つなげた音声の上）
    let cuts: Vec<usize> = map.windows(2).filter(|w| w[1].orig.saturating_sub(w[0].orig + w[0].len) > SPLIT_GAP).map(|w| w[1].cat).collect();
    let (a, b) = (t0.max(0) as usize * CS, t1.max(0) as usize * CS);
    if !cuts.iter().any(|c| a + GAP < *c && *c + CS < b) {
        return None;
    }
    // 語の真ん中の時刻が、いくつ目の区間か（挟んだ無音は半分で分ける）
    let group = |t: &Token| cuts.iter().filter(|c| (t.t0 + t.t1).max(0) as usize * CS / 2 + GAP / 2 >= **c).count();
    let mut out: Vec<(usize, Vec<u8>, i64, i64, Vec<f32>)> = Vec::new();
    for t in tokens {
        let g = group(t);
        match out.last_mut() {
            // 文字の途中では分けない
            Some(l) if l.0 >= g || std::str::from_utf8(&l.1).is_err() => {
                l.1.extend_from_slice(&t.bytes);
                l.3 = l.3.max(t.t1);
                l.4.push(t.p);
            }
            _ => out.push((g, t.bytes.clone(), t.t0, t.t1, vec![t.p])),
        }
    }
    let n = out.len();
    let parts: Vec<Part> = out
        .into_iter()
        .enumerate()
        .map(|(i, (_, b, s, e, p))| Part { t0: if i == 0 { t0 } else { s }, t1: if i + 1 == n { t1 } else { e }, text: String::from_utf8_lossy(&b).trim().to_string(), p: p.iter().sum::<f32>() / p.len() as f32 })
        .filter(|p| !p.text.is_empty() && !is_noise(&p.text))
        .collect();
    (parts.len() > 1).then_some(parts)
}

/// つなげた音声上の位置 → 元の位置。区間の間（挟んだ無音）にある場合、`is_end` なら直前の区間の終わり、
/// そうでなければ次の区間の始まりに寄せる。
fn map_back(map: &[MapPiece], x: usize, is_end: bool) -> usize {
    let Some(i) = map.iter().rposition(|m| m.cat <= x) else { return map.first().map_or(x, |m| m.orig) };
    let m = map[i];
    if x <= m.cat + m.len {
        return m.orig + (x - m.cat);
    }
    // 無音の部分
    if is_end || i + 1 >= map.len() { m.orig + m.len } else { map[i + 1].orig }
}

/// [lo, hi) のうち、100ms 窓の音量が最も小さい位置（窓の中央）を返す。
fn quiet_point(x: &[f32], lo: usize, hi: usize) -> usize {
    let win = (SAMPLE_RATE / 10) as usize;
    if hi <= lo + win {
        return hi;
    }
    let mut best = (f32::MAX, hi);
    let mut i = lo;
    while i + win <= hi {
        let e: f32 = x[i..i + win].iter().map(|v| v * v).sum();
        if e < best.0 {
            best = (e, i + win / 2);
        }
        i += win / 2;
    }
    best.1
}

/// 長い区間に短い文が 1 つだけ、という行は無音・BGM 区間での幻覚（「はい」「ご視聴ありがとうございました」など）。
/// 実際の発話は 1 秒に 2 文字以上になる。
fn is_sparse_hallucination(text: &str, dur: f64) -> bool {
    let chars = text.chars().filter(|c| c.is_alphanumeric()).count() as f64;
    dur >= 10.0 && chars / dur < 0.7
}

/// 無音部分で Whisper が出しがちな定型句・記号だけの行。
fn is_noise(t: &str) -> bool {
    let t = t.trim_matches(|c: char| c.is_whitespace() || "。、.,!?！？…".contains(c));
    if t.is_empty() {
        return true;
    }
    // 括弧で囲まれた効果音表記（[音楽] (拍手) など）は残す。記号だけの行は捨てる。
    t.chars().all(|c| !c.is_alphanumeric())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 詰めた長い無音をまたぐ行は、その無音の所で分ける（文字の途中では分けない）。短い無音だけなら分けない
    #[test]
    fn lines_split_at_removed_silence() {
        let s = SAMPLE_RATE as usize;
        // 元の 10〜11 秒と 30〜32 秒の声を、0.3 秒の無音を挟んでつなげたもの
        let map = [MapPiece { cat: 0, orig: 10 * s, len: s }, MapPiece { cat: s + GAP, orig: 30 * s, len: 2 * s }];
        let after = ((s + GAP) / CS) as i64;
        let tok = |b: &[u8], t0: i64, t1: i64| Token { bytes: b.to_vec(), t0, t1, p: 0.5 };
        let iku = "行".as_bytes();
        let tokens = [tok("はい".as_bytes(), 0, 90), tok(&iku[..2], after, after + 20), tok(&iku[2..], after + 20, after + 40), tok("こう".as_bytes(), after + 40, after + 190)];
        let p = split_at_gaps(&tokens, &map, 0, after + 195).unwrap();
        assert_eq!(p.iter().map(|x| x.text.as_str()).collect::<Vec<_>>(), ["はい", "行こう"]);
        assert_eq!((map_back(&map, p[0].t1 as usize * CS, true), map_back(&map, p[1].t0 as usize * CS, false)), (10 * s + 90 * CS, 30 * s));
        let near = [MapPiece { cat: 0, orig: 10 * s, len: s }, MapPiece { cat: s + GAP, orig: 11 * s + s / 2, len: 2 * s }];
        assert!(split_at_gaps(&tokens, &near, 0, after + 195).is_none());
    }

    /// 入れてある世代 (75・86・89・120) と、その機械語・PTX で動く世代だけ
    #[test]
    fn supported_archs() {
        for (ma, mi) in [(7, 5), (8, 6), (8, 7), (8, 9), (12, 0), (12, 1)] {
            assert!(arch_supported(ma, mi), "{ma}.{mi}");
        }
        for (ma, mi) in [(6, 1), (7, 0), (8, 0), (9, 0), (10, 0)] {
            assert!(!arch_supported(ma, mi), "{ma}.{mi}");
        }
    }

    /// この PC の GPU (RTX 5090 = 12.0) は GPU で文字起こしできる
    #[test]
    #[cfg(feature = "cuda")]
    fn this_gpu_is_supported() {
        match cuda::capability() {
            Some((ma, mi)) => assert_eq!(gpu_supported().is_ok(), arch_supported(ma, mi)),
            None => assert!(gpu_supported().is_err()),
        }
    }

    #[test]
    fn quiet_point_finds_silence() {
        let mut x = vec![0.5f32; 16000 * 10];
        for v in &mut x[16000 * 7..16000 * 7 + 3200] {
            *v = 0.0;
        }
        let q = quiet_point(&x, 16000 * 5, x.len());
        assert!((16000 * 7..16000 * 7 + 3200).contains(&q), "{q}");
    }

    #[test]
    fn regions_merge_and_map() {
        let sr = SAMPLE_RATE as usize;
        // 1〜2 秒と 2.3〜3 秒は 0.3 秒の切れ目 → まとまる。10〜11 秒は別。
        let r = merge_regions(vec![(sr, 2 * sr), (sr * 23 / 10, 3 * sr), (10 * sr, 11 * sr)], 20 * sr);
        assert_eq!(r, vec![(sr * 8 / 10, sr * 32 / 10), (sr * 98 / 10, sr * 112 / 10)]);
        let map = vec![MapPiece { cat: 0, orig: r[0].0, len: r[0].1 - r[0].0 }, MapPiece { cat: r[0].1 - r[0].0 + GAP, orig: r[1].0, len: r[1].1 - r[1].0 }];
        assert_eq!(map_back(&map, 0, false), sr * 8 / 10);
        // 2 つ目の区間の先頭
        assert_eq!(map_back(&map, map[1].cat, false), r[1].0);
        // 挟んだ無音の中: 始まりなら次の区間へ、終わりなら前の区間の終わりへ
        assert_eq!(map_back(&map, map[1].cat - 10, false), r[1].0);
        assert_eq!(map_back(&map, map[1].cat - 10, true), r[0].1);
    }

    #[test]
    fn noise_filter() {
        assert!(is_noise("…"));
        assert!(is_noise(" 。 "));
        assert!(!is_noise("こんにちは"));
        assert!(!is_noise("[音楽]"));
        assert!(is_sparse_hallucination("はい", 30.0));
        assert!(is_sparse_hallucination("ご視聴ありがとうございました", 29.98));
        assert!(!is_sparse_hallucination("はい", 0.8));
        assert!(!is_sparse_hallucination("初めて二人で話した放課後のことを覚えている", 15.8));
        let mk = |s: f64, e: f64, t: &str| Segment { start: s, end: e, text: t.into(), no_speech: 0.0, confidence: 1.0 };
        let mut v = vec![mk(0.0, 5.0, "こんにちは皆さん"), mk(28.0, 30.0, "はい"), mk(58.0, 60.0, "はい"), mk(61.0, 62.0, "はい"), mk(63.0, 70.0, "歌が始まります")];
        drop_isolated_short(&mut v);
        let t: Vec<_> = v.iter().map(|s| s.start).collect();
        assert_eq!(t, [0.0, 58.0, 61.0, 63.0]);
    }
}
