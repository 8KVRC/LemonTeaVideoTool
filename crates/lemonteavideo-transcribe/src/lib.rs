//! 文字起こし（whisper.cpp）。
//!
//! - 素材の指定範囲だけを 16kHz モノラルで読み出して Whisper に渡す（範囲限定の文字起こし）。
//! - 長い範囲は数分ごとのチャンクに分けて処理する。チャンクの境目は発話を切らないよう、
//!   境目付近で最も静かな位置を選ぶ。
//! - 結果の時刻は素材内の時刻（`lemonteavideo_core::Transcript` にそのまま入れられる）。
//! - 話している言葉は選ぶか、チャンクごとに自動で見分ける（[`language`]）。
//!
//! GPU: 既定のビルドは CUDA（`cuda` 機能）と Vulkan（`vulkan` 機能）の両方を入れ、実行時に選ぶ（[`device`]）。
//! NVIDIA の対応世代は CUDA、ほかの GPU（AMD・Intel・対象外の NVIDIA）は Vulkan、どちらもなければ CPU。

#[macro_use]
extern crate lemonteavideo_i18n;

use lemonteavideo_media::audio_reader::AudioReader;
use std::path::{Path, PathBuf};
use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters};

pub mod device;
pub mod language;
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
    #[error("{}", tf!("文字起こしのモデルが対応していない言葉です: {0}", _0))]
    Language(String),
    #[error("{}", tr!("中止しました"))]
    Cancelled,
}

pub type Result<T> = std::result::Result<T, TranscribeError>;

#[derive(Clone, Debug)]
pub struct Options {
    /// 話している言葉（whisper の名前。[`language::LANGUAGES`] など）。`None` ならチャンクごとに自動で見分ける
    pub language: Option<String>,
    /// 自動で見分けるとき、はっきりしない所はこの言葉とみる（途中を切った素材を区間ごとに文字起こしするときの、前の区間の言葉）
    pub previous: Option<String>,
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
        Options { language: Some("ja".into()), previous: None, initial_prompt: None, chunk_secs: 300.0, beam_size: 0, vad_threshold: 0.5, cancel: None }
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
    /// 話していた言葉（whisper の短い名前）。自動で見分けたときは、いちばん長く話していたもの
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
    /// モデルの知っている言葉の数（whisper の番号がこれより小さいもの）。広東語は large-v3 の仲間だけ。0 は英語だけのモデル
    languages: usize,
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
        // 言葉のトークンの分だけ、語彙が多い（whisper.cpp の num_languages と同じ数え方）
        let languages = if ctx.is_multilingual() { (ctx.n_vocab() - 51766).max(0) as usize } else { 0 };
        Ok(Transcriber { ctx, model_name, on_gpu: use_gpu, device: choice.label(), vad_model, eot, languages })
    }

    /// 音 `x` で話している言葉。30 秒ずつ、真ん中・始め・終わりの順に見て決める（`choose_language`）。`prev` は前の所の言葉
    fn detect(&self, state: &mut whisper_rs::WhisperState, x: &[f32], prev: Option<&'static str>, cancel: &dyn Fn() -> bool) -> Result<&'static str> {
        const WINDOW: usize = 30 * SAMPLE_RATE as usize;
        let err = |e: whisper_rs::WhisperError| TranscribeError::Whisper(e.to_string());
        let threads = lemonteavideo_media::cpu::transcribe_threads();
        state.pcm_to_mel(x, threads).map_err(err)?;
        let last = x.len().saturating_sub(WINDOW);
        let places: &[usize] = if last < WINDOW { &[0] } else { &[last / 2, 0, last] };
        let i = choose_language(prev.and_then(whisper_rs::get_lang_id).map(|i| i as usize), places.len(), |k| {
            if cancel() {
                return Err(TranscribeError::Cancelled);
            }
            let (_, mut p) = state.lang_detect(places[k] * 1000 / SAMPLE_RATE as usize, threads).map_err(err)?;
            p.truncate(self.languages);
            Ok(p)
        })?;
        Ok(whisper_rs::get_lang_str(i as i32).unwrap_or("en"))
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
        let chosen = chosen(self.languages, opts.language.as_deref())?;
        let cancelled = || opts.cancel.as_ref().is_some_and(|c| c.load(std::sync::atomic::Ordering::Relaxed));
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
        // 声の所だけを文字にするか。しないとき（歌も文字にする）も、日本語のほかでは、言葉を見分けるのと、声のない所の誤認識を除くのに
        // 声の検出を使う（使えなければ、使わずに続ける）
        let only_voice = opts.vad_threshold > 0.0;
        let vad = self.vad_model.as_deref().filter(|_| only_voice || chosen != Some("ja")).map(|p| -> Result<_> {
            let p = &*whisper_path(p)?;
            let mut vp = whisper_rs::WhisperVadContextParams::new();
            vp.set_n_threads(4);
            vp.set_use_gpu(false); // 小さいモデルなので CPU で十分
            whisper_rs::WhisperVadContext::new(p, vp).map_err(|e| TranscribeError::Model(p.into(), e.to_string()))
        });
        let mut vad = if only_voice { vad.transpose()? } else { vad.and_then(Result::ok) };

        let rate = SAMPLE_RATE as f64;
        let chunk = (opts.chunk_secs.max(30.0) * rate) as usize;
        // 境目を探す範囲（チャンク末尾の何秒か）
        let search = (10.0 * rate) as usize;
        let total_samples = (total * rate).round() as usize;

        let mut pending: Vec<f32> = Vec::new(); // 前のチャンクの残り
        let mut pending_start = from; // pending[0] の素材時刻
        let mut read_total = 0usize;
        let debug = std::env::var_os("LEMONTEAVIDEO_TR_DEBUG").is_some();
        let mut segments = Vec::new();
        let mut doubtful: Vec<bool> = Vec::new(); // `segments` の行ごとに、前後に何もなければ除くか
        // チャンクごとの言葉と、文字にした長さ（秒）
        let mut spoken: Vec<(&'static str, f64)> = Vec::new();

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
            let (speech, map) = match vad.as_mut().filter(|_| only_voice) {
                Some(v) => speech_only(v, piece, opts.vad_threshold)?,
                None => (piece.to_vec(), vec![MapPiece { cat: 0, orig: 0, len: piece.len() }]),
            };

            if speech.len() as f64 / rate >= 0.3 {
                let lang = match chosen {
                    Some(l) => l,
                    None => {
                        // 音楽や無音で始まる所は、別の言葉と間違えやすいので、声の所だけで見分ける（はっきりした声が 1 秒もなければ、埋もれた声も）
                        let voice = vad.as_mut().filter(|_| !only_voice).and_then(|v| [0.5, FAINT].into_iter().find_map(|t| speech_only(v, piece, t).ok().map(|s| s.0).filter(|x| x.len() >= SAMPLE_RATE as usize)));
                        // 前の言葉として引き継ぐのは、行ができた所のものだけ（音楽だけの所で間違えたものを、あとへ伝えない）
                        let prev = spoken.iter().rev().find(|s| s.1 > 0.0).map(|s| s.0).or_else(|| language::code(opts.previous.as_deref()?));
                        self.detect(&mut state, voice.as_ref().unwrap_or(&speech), prev, &cancelled)?
                    }
                };
                if debug {
                    eprintln!("    dbg {pending_start:.2} からの言葉: {lang}");
                }
                let mut params = FullParams::new(if opts.beam_size > 1 {
                    SamplingStrategy::BeamSearch { beam_size: opts.beam_size, patience: -1.0 }
                } else {
                    SamplingStrategy::Greedy { best_of: 1 }
                });
                params.set_language(Some(lang));
                params.set_print_progress(false);
                params.set_print_realtime(false);
                params.set_print_timestamps(false);
                params.set_print_special(false);
                // 詰めた無音をまたぐ行を分けるため、語ごとの時刻も求める（`split_at_gaps`）
                params.set_token_timestamps(map.len() > 1);
                params.set_suppress_blank(true);
                params.set_suppress_nst(true);
                // 前のチャンクの文を、続きの手がかりにする。言葉が替わったときは、前の言葉に引っ張られないように使わない
                params.set_no_context(spoken.last().is_some_and(|s| s.0 != lang));
                params.set_n_threads(lemonteavideo_media::cpu::transcribe_threads() as i32);
                let hint = language::prompt(lang, lemonteavideo_i18n::lang()).filter(|_| opts.initial_prompt.is_none());
                if let Some(p) = opts.initial_prompt.as_deref().or(hint) {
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
                if cancelled() {
                    return Err(TranscribeError::Cancelled);
                }
                r.map_err(|e| TranscribeError::Whisper(e.to_string()))?;
                let n = state.full_n_segments();
                let first_new = segments.len();
                // 無音や音楽の所の決まり文句らしい行の除き方は、日本語のほかでは、そこに声が入っているかで決める: 声の所だけを渡していれば、
                // 短いだけの行は疑わない（「谢谢大家」「Yes.」など）。渡していなければ、声を調べる
                let voiced = only_voice && vad.is_some() && lang != "ja";
                let mut by_voice = vad.as_mut().filter(|_| !only_voice && lang != "ja");
                for i in 0..n {
                    let Some(seg) = state.get_segment(i) else { continue };
                    let text = seg.to_str_lossy().map(|s| s.trim().to_string()).unwrap_or_default();
                    // 無音の所では、始めに見せた文をそのまま書くことがある
                    if text.is_empty() || is_noise(&text) || hint.is_some_and(|h| text.trim_end_matches('。') == h.trim_end_matches('。')) {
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
                    let dur = (t1 - t0).max(0) as f64 / 100.0;
                    let (made_up, alone) = match by_voice.as_deref_mut() {
                        Some(v) => {
                            let at = |cs: i64| (cs.max(0) as usize * CS).min(piece.len());
                            stock_phrase(&text, dur, || has_voice(v, &piece[at(t0).min(at(t1))..at(t1)]))
                        }
                        None => (is_sparse_hallucination(&text, dur), false),
                    };
                    if made_up {
                        continue;
                    }
                    let mean = |p: &[f32]| if p.is_empty() { 0.0 } else { p.iter().sum::<f32>() / p.len() as f32 };
                    let whole = || vec![Part { t0, t1, text: text.clone(), p: mean(&tokens.iter().map(|t| t.p).collect::<Vec<_>>()) }];
                    let split = split_at_gaps(&tokens, &map, t0, t1);
                    // 長い間をまたぐ行は、声の検出が通した所なので、短い一言でも疑わない（間にはさまれた「はい。」など）
                    let crossed = split.is_some();
                    let parts = split.unwrap_or_else(whole);
                    let piece_end = pending_start + piece.len() as f64 / rate;
                    for q in parts {
                        // タイムスタンプは 10ms 単位（つなげた音声上の位置 → 元の位置へ戻す）
                        let to_orig = |cs: i64, end: bool| pending_start + map_back(&map, cs.max(0) as usize * CS, end) as f64 / rate;
                        let (s, e) = (to_orig(q.t0, false), to_orig(q.t1, true));
                        let (s, e) = at_least(s.min(piece_end), e.clamp(s.min(piece_end), piece_end), piece_end, (q.t1 - q.t0) as f64 / 100.0);
                        if debug {
                            eprintln!("    dbg {s:.2}-{e:.2} ns={no_speech:.2} conf={:.2} {}", q.p, q.text);
                        }
                        doubtful.push(if by_voice.is_some() { alone } else { !voiced && !crossed && is_short(&q.text) });
                        segments.push(Segment { start: s, end: e, text: q.text, no_speech, confidence: q.p });
                    }
                }
                // 話した長さ（音楽の所の決まり文句かもしれない行は数えない）
                spoken.push((lang, segments[first_new..].iter().zip(&doubtful[first_new..]).filter(|s| !s.1).map(|s| s.0.end - s.0.start).sum()));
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
        drop_isolated_short(&mut segments, &doubtful);
        let language = most_spoken(&spoken).or(chosen).unwrap_or_default().to_string();
        Ok(Output { language, segments })
    }
}

/// 選んだ言葉の、whisper の短い名前。None は自動で見分ける。`languages` はモデルの知っている言葉の数で、英語だけのモデル (0) では何を選んでも英語
fn chosen(languages: usize, name: Option<&str>) -> Result<Option<&'static str>> {
    if languages == 0 {
        return Ok(Some("en"));
    }
    let Some(name) = name.filter(|n| !n.is_empty() && !n.eq_ignore_ascii_case(language::AUTO)) else { return Ok(None) };
    // 知らない言葉をそのまま渡すと、whisper は黙ってでたらめな文を作る
    let code = language::code(name);
    match code.filter(|c| whisper_rs::get_lang_id(c).is_some_and(|i| (i as usize) < languages)) {
        Some(c) => Ok(Some(c)),
        None => Err(TranscribeError::Language(code.map_or_else(|| name.to_string(), language::name))),
    }
}

/// 言葉を見分ける: `look(0)`〜`look(n - 1)` の所（言葉の番号ごとの確からしさを返す）を順に見て、初めの所が前の言葉 `prev` と同じか、
/// 同じ言葉の所が 2 つあれば決める（あいさつや曲の出だしだけが、ほかの言葉のことがある。CPU では 1 か所に何秒もかかるので、要る分だけ見る）。
/// 決まらなければ全部を合わせ、それでもはっきりしなければ（声がほとんどない所など）`prev` と同じとみる
fn choose_language(prev: Option<usize>, n: usize, mut look: impl FnMut(usize) -> Result<Vec<f32>>) -> Result<usize> {
    const SURE: f32 = 0.5;
    let best = |p: &[f32]| p.iter().copied().enumerate().max_by(|a, b| a.1.total_cmp(&b.1)).unwrap_or_default();
    let mut sum: Vec<f32> = Vec::new();
    let mut seen = Vec::new();
    for k in 0..n {
        let p = look(k)?;
        let (i, sure) = best(&p);
        if sure >= SURE {
            if k == 0 && prev == Some(i) || seen.contains(&i) {
                return Ok(i);
            }
            seen.push(i);
        }
        sum.resize(p.len(), 0.0);
        sum.iter_mut().zip(p).for_each(|(s, p)| *s += p);
    }
    let (i, total) = best(&sum);
    Ok(prev.filter(|_| total < SURE * n as f32).unwrap_or(i))
}

/// いちばん長く話していた言葉（同じなら先のもの。文字にした行がなければ、初めに見分けたもの）
fn most_spoken(spoken: &[(&'static str, f64)]) -> Option<&'static str> {
    let secs = |l: &str| spoken.iter().filter(|s| s.0 == l).map(|s| s.1).sum::<f64>();
    spoken.iter().map(|s| s.0).reduce(|a, b| if secs(b) > secs(a) { b } else { a })
}

/// 音楽に埋もれた声や歌も拾うときの、声の検出のしきい値。文字にする所を選ぶとき (0.5) より低くする
/// （0.2 なら、音楽・雑音・無音だけの音を声と間違えなかった。0.1 では音楽を間違えた）
const FAINT: f32 = 0.2;

/// 音 `x` に声が入っているか（調べられなければ、入っているとみる）
fn has_voice(v: &mut whisper_rs::WhisperVadContext, x: &[f32]) -> bool {
    x.len() >= SAMPLE_RATE as usize / 10 && speech_only(v, x, FAINT).map_or(true, |s| !s.0.is_empty())
}

/// 日本語のほかの言葉で、歌も文字にするとき: 無音や音楽の所に Whisper が出した決まり文句か。(除く, 前後に何もなければ除く)
/// - 除く: 30 秒の窓いっぱいに 1 つだけ（「Untertitelung des ZDF, 2020」など）。前後に何もなければ除く: 短い一言（「Gracias.」など）
/// - 本物の声も同じ形になるので、そこに声が入っていれば（`voice`）、どちらでもない
///
/// 字の数は日本語の長さに直して数える（アルファベットなどは 3 字で 1 字ぶん。ハングルは、「감사합니다」の 5 字までを短い一言とみる）
fn stock_phrase(text: &str, dur: f64, voice: impl FnOnce() -> bool) -> (bool, bool) {
    use lemonteavideo_core::script::{is_han, is_hangul, is_kana};
    let weight = |c: char| if is_kana(c) || is_han(c) { 1.0 } else if is_hangul(c) { 0.8 } else { 1.0 / 3.0 };
    let len: f64 = text.chars().filter(|c| c.is_alphanumeric()).map(weight).sum();
    let fills = is_sparse_hallucination(text, dur) || dur >= 25.0 && len / dur < 0.8;
    let unvoiced = (fills || len < 4.5) && !voice();
    (unvoiced && fills, unvoiced)
}

/// 短い一言（「はい」など）
fn is_short(text: &str) -> bool {
    text.chars().filter(|c| c.is_alphanumeric()).count() <= 4
}

/// 前後 20 秒以上何もない短い一言（`doubtful` の行）を除く。
/// 音声区間検出を使わないとき、無音・BGM の 30 秒窓の終わりに Whisper が出す幻覚。
fn drop_isolated_short(segs: &mut Vec<Segment>, doubtful: &[bool]) {
    const ISOLATION: f64 = 20.0;
    let keep: Vec<bool> = (0..segs.len())
        .map(|i| {
            let prev_gap = if i == 0 { f64::INFINITY } else { segs[i].start - segs[i - 1].end };
            let next_gap = segs.get(i + 1).map_or(f64::INFINITY, |n| n.start - segs[i].end);
            !(doubtful[i] && prev_gap >= ISOLATION && next_gap >= ISOLATION)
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

/// 発話区間の前後に足す、声のない所
const PAD: usize = (SAMPLE_RATE / 5) as usize; // 0.2 秒

/// 発話区間を前後に少し広げ、近いものはまとめる。入出力はサンプル単位の [start, end)。
fn merge_regions(mut r: Vec<(usize, usize)>, n: usize) -> Vec<(usize, usize)> {
    let join = (SAMPLE_RATE as usize) * 2 / 3; // 0.67 秒未満の切れ目はつなぐ
    r.sort();
    let mut out: Vec<(usize, usize)> = Vec::new();
    for (s, e) in r {
        let (s, e) = (s.saturating_sub(PAD), (e + PAD).min(n));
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

/// 1 つの行に入れる、ひとまとまりの語（日本語では文節）
struct Word {
    /// トークンの範囲
    tokens: std::ops::Range<usize>,
    text: String,
    /// 字や数字のあるトークンだけの時刻（なければ全部の）。どの区間の語かは、これで決める（句読点の時刻は、無音の後ろの、次の語の頭まで延びやすい）
    said: (i64, i64),
}

impl Word {
    /// 後ろの引用符・括弧・空白を除いた文と、そのいちばん後ろの語（「p.m.」なら「m」。「.」のほかで終わるなら空）
    fn bare(&self) -> (&str, &str) {
        let s = self.text.trim_end_matches(|c: char| c.is_whitespace() || "\"”“’»」』)）".contains(c));
        let last = s.strip_suffix('.').filter(|w| !w.ends_with('.')).and_then(|w| w.rsplit(|c: char| !c.is_alphanumeric() && !"'’".contains(c)).next());
        (s, last.unwrap_or(""))
    }

    /// 文の終わりの句読点で終わるか。後ろに必ず名前などの続く略語（Dr. など）は別
    fn stops(&self) -> bool {
        const SHORT: [&str; 12] = ["Mr", "Mrs", "Ms", "Dr", "Prof", "St", "Mt", "vs", "Nr", "Sr", "Sra", "Sig"];
        let (s, last) = self.bare();
        s.ends_with(['.', '!', '?', '。', '！', '？', '…']) && !SHORT.contains(&last)
    }

    /// はっきりした文の終わりか。略語・頭文字・序数かもしれない「.」（p.m.・J.・3.）は、文の終わりとみない
    fn ends_sentence(&self) -> bool {
        let last = self.bare().1;
        // 大文字と小文字のある字だけ（韓国語の「네.」は、1 字で文）
        let initial = last.chars().count() == 1 && last != "I" && last.chars().all(|c| c.is_uppercase() || c.is_lowercase());
        let number = !last.is_empty() && last.chars().all(|c| c.is_ascii_digit());
        self.stops() && !initial && !number
    }

    /// 小文字で始まるか（文の頭ではない）
    fn starts_lower(&self) -> bool {
        self.text.chars().find(|c| c.is_alphanumeric()).is_some_and(char::is_lowercase)
    }
}

/// 無音の所で分けた後ろの行が、始まってよい所（`text` の中のバイトの位置）。語の途中では分けない: 空白の所、タイ語の知っている語の間、
/// 日本語（かなのある行）の文節の切れ目らしい所、中国語や、語の間に空白を書かないラオ語・クメール語などの字の間。
/// 句読点や、前の字に付く記号で始まる行と、開く括弧で終わる行も作らない。自動で見分けた文字起こしには、ほかの言葉の行も混ざるので、
/// 言葉の名前でなく字で決める
fn row_starts(text: &str) -> Vec<usize> {
    use lemonteavideo_core::script::{is_closing, is_han, is_kana, is_opening, joins_over_space, marks_joined};
    let hira = |c: char| ('\u{3041}'..='\u{309f}').contains(&c);
    let kata = |c: char| is_kana(c) && !hira(c);
    // 文節の切れ目らしい所: 句読点の後ろ（3.5 の途中は別）、括弧の前、字の種類の替わり目（漢字・カタカナの後ろのひらがなは、送りがなや助詞）。
    // 「お店」「ご飯」の「お」「ご」は、後ろの漢字に付く
    let phrase = |p: char, c: char, next: Option<char>| {
        let polite = |c: char| c == 'お' || c == 'ご';
        is_closing(p) && !(p.is_ascii() && c.is_ascii_alphanumeric())
            || is_opening(c)
            || p == '\u{3000}'
            || hira(p) && c.is_alphanumeric() && !hira(c) && c != 'ー' && !(polite(p) && is_han(c))
            || polite(c) && next.is_some_and(is_han)
            || is_han(p) && kata(c)
            || kata(p) && is_han(c)
    };
    let wide = |c: char| is_han(c) || matches!(c, '\u{3000}'..='\u{303f}' | '\u{ff00}'..='\u{ffef}');
    let japanese = text.chars().any(is_kana);
    let thai: Vec<usize> = lemonteavideo_i18n::thai_words(text).iter().scan(0, |at, w| Some(std::mem::replace(at, *at + w.len()))).collect();
    let mut prev = ' ';
    let ok = |&(i, c): &(usize, char)| {
        let p = std::mem::replace(&mut prev, c);
        if c == ' ' {
            let mut after = text[i..].trim_start().chars();
            // フランス語の「« oui »」は、括弧の内側に空白を書く
            return p != '«' && !after.next().is_some_and(|head| joins_over_space(head, after.next()));
        }
        // ラオ語・チベット語・ビルマ語 (続いている) と、クメール語
        let unspaced = matches!(c, '\u{e80}'..='\u{109f}' | '\u{1780}'..='\u{17ff}') && c.is_alphanumeric();
        let between = if japanese { phrase(p, c, text[i..].chars().nth(1)) } else { wide(p) || wide(c) || unspaced };
        (between || thai.contains(&i)) && !is_closing(c) && !is_opening(p) && !marks_joined(p, c)
    };
    text.char_indices().filter(ok).map(|x| x.0).collect()
}

/// ひらがな・カタカナが続く中の、字の間（`text` の中のバイトの位置）。小さい字・「ー」「ん」では始まらない
fn kana_starts(text: &str) -> Vec<usize> {
    use lemonteavideo_core::script::is_kana;
    text.char_indices().zip(text.char_indices().skip(1)).filter(|((_, p), (_, c))| is_kana(*p) && is_kana(*c) && !"ぁぃぅぇぉっゃゅょゎんァィゥェォッャュョヮンー".contains(*c)).map(|(_, (i, _))| i).collect()
}

/// 語ごとの、いくつ目の区間のものか。`gaps` は長い無音の前の区間の終わりと後の区間の始まり、`end` は行の終わり。
/// 無音の後ろの語の時刻は、0.5 秒ほど早く、前の区間の終わりに出やすい（無音の真ん中で分けると、「ありがとう。み」「んな大好きだよ。」のように、
/// 後ろの文の初めが、前の行に残る。間のある読み上げの声では、字の 1〜2 割が違う側の行になった）
fn places(words: &[Word], gaps: &[(usize, usize)], end: usize) -> Vec<usize> {
    const EARLY: usize = (SAMPLE_RATE / 2) as usize; // 0.5 秒
    let at = |t: i64| t.max(0) as usize * CS;
    // 前の区間の声が終わったあとの語は、後ろの区間のもの。ただし、行が後ろの区間の声の始まる前に終わっていれば、どの語も前のもの
    let mut v: Vec<usize> = words.iter().map(|w| gaps.iter().filter(|(a, b)| at(w.said.0 + w.said.1) / 2 + PAD >= *a && b + PAD < end).count()).collect();
    for i in 1..v.len() {
        v[i] = v[i].max(v[i - 1]);
    }
    // 長い間は、文の終わりに入ることが多い。声の終わりのすぐ前に文の終わりがあれば、その後ろの語も、後ろの区間のもの
    for (i, (a, _)) in gaps.iter().enumerate() {
        let Some(first) = v.iter().position(|p| *p > i) else { break };
        let near = |k: &usize| *k == first || v[*k] == i && at(words[*k].said.0) + PAD + EARLY >= *a;
        // 文の終わりも同じ区間のもの（1 つ前の区間のものなら、間にはさまれた一言が、そっくり後ろへ移ってしまう）。
        // 間のすぐ前が句読点で終わっていれば、そこでよい（「So...」「10.」のような短い文を、その前の文の終わりまでさかのぼって動かさない）
        let ends = |k: &usize| v[k - 1] == i && if *k == first { words[k - 1].stops() } else { words[k - 1].ends_sentence() && !words[*k].starts_lower() };
        if let Some(k) = (1..=first).rev().take_while(near).find(ends) {
            v[k..first].fill(i + 1);
        }
    }
    v
}

/// 行の一部（時刻はつなげた音声の上の 10ms 単位）
#[derive(Debug, PartialEq)]
struct Part {
    t0: i64,
    t1: i64,
    text: String,
    p: f32,
}

/// 短い行の下限（秒）
const SHORTEST: f64 = 0.1;

/// 元の時刻に戻して短くなった行（時刻が、挟んだ無音の中に落ちたときなど）を、`end` を越えずに、`SHORTEST`（元の長さ `len` がそれより短ければ、
/// `len`）以上にする。長さのない行は、字幕に出ない。元から長さのない行（同じ文のくり返しなどの誤認識）は、そのまま
fn at_least(s: f64, e: f64, end: f64, len: f64) -> (f64, f64) {
    let least = SHORTEST.min(len);
    if e - s >= least - 1e-6 {
        return (s, e);
    }
    let e = (s + least).min(end);
    (s.min(e - least).max(0.0), e)
}

/// 詰めた長い無音をまたぐ行を、語の時刻でその無音の所で分ける。またいでいなければ None（1 行のまま）。
/// - 1 つの語がいくつかのトークンに分かれているので、語ごとにまとめてから（`row_starts`）、どちらの行に入れるかを決める（`places`）
/// - 行の始まりと終わりを、その行の語のある区間に合わせる。語の時刻は大まかで、無音の向こう側にはみ出すことがあり、そのまま元の時刻に
///   戻すと、字幕が無音の間ずっと出たままになる
fn split_at_gaps(tokens: &[Token], map: &[MapPiece], t0: i64, t1: i64) -> Option<Vec<Part>> {
    // 長い無音の、前の区間の終わりと、後の区間の始まり（つなげた音声の上）
    let gaps: Vec<(usize, usize)> = map.windows(2).filter(|w| w[1].orig.saturating_sub(w[0].orig + w[0].len) > SPLIT_GAP).map(|w| (w[0].cat + w[0].len, w[1].cat)).collect();
    let (a, b) = (t0.max(0) as usize * CS, t1.max(0) as usize * CS);
    // ちょうど区間の境目で始まる・終わる行も（元の時刻に戻すと、無音の向こう側から始まる・向こう側で終わることになる）
    if !gaps.iter().any(|(_, c)| a + GAP <= *c && *c <= b) {
        return None;
    }
    let bytes = |r: std::ops::Range<usize>| tokens[r].iter().flat_map(|t| t.bytes.iter().copied()).collect::<Vec<u8>>();
    let text = String::from_utf8_lossy(&bytes(0..tokens.len())).into_owned();
    // トークンの、文の中の位置（バイト）
    let at: Vec<usize> = tokens.iter().scan(0, |at, t| Some(std::mem::replace(at, *at + t.bytes.len()))).collect();
    // 字や数字のあるトークンか。1 文字がいくつかのトークンに分かれることがあるので（中国語の「，」は 3 つ）、つないだ文のバイトで見る
    let bits: Vec<bool> = text.chars().flat_map(|c| std::iter::repeat_n(c.is_alphanumeric() || c == '\u{fffd}', c.len_utf8())).collect();
    let letters: Vec<bool> = tokens.iter().zip(&at).map(|(t, i)| bits.iter().skip(*i).take(t.bytes.len()).any(|b| *b)).collect();
    let word = |r: std::ops::Range<usize>| {
        let span = |all: bool| tokens[r.clone()].iter().zip(&letters[r.clone()]).filter(|(_, l)| all || **l).map(|(t, _)| (t.t0, t.t1)).reduce(|a, b| (a.0, a.1.max(b.1)));
        Word { said: span(false).or_else(|| span(true)).unwrap_or_default(), text: String::from_utf8_lossy(&bytes(r.clone())).into_owned(), tokens: r }
    };
    let starts = row_starts(&text);
    let ends = (1..tokens.len()).filter(|i| starts.contains(&at[*i])).chain((!tokens.is_empty()).then_some(tokens.len()));
    let mut words: Vec<Word> = ends.scan(0, |from, to| Some(word(std::mem::replace(from, to)..to))).collect();
    // ひらがななどが続くと、文節の切れ目が分からない（「そうなんですよね だからやっぱり」）。前の声に長く掛かっていて、後ろの声にも掛かるものは、
    // その中のトークンの間でも分ける。前に短く掛かるだけのものは、後ろの語の時刻が早めに出ただけのことが多い
    const LONG: usize = (SAMPLE_RATE * 6 / 10) as usize; // 0.6 秒
    let kana = kana_starts(&text);
    let cs = |t: i64| t.max(0) as usize * CS;
    for (a, b) in &gaps {
        let cut = |w: &Word| {
            let both = cs(w.said.0) + LONG + PAD <= *a && cs(w.said.1) >= b + PAD;
            (w.tokens.start + 1..w.tokens.end).find(|i| both && cs(tokens[*i].t0 + tokens[*i].t1) / 2 + PAD >= *a && kana.contains(&at[*i]))
        };
        words = words.into_iter().flat_map(|w| cut(&w).map_or_else(|| vec![word(w.tokens.clone())], |i| vec![word(w.tokens.start..i), word(i..w.tokens.end)])).collect();
    }
    // 同じ区間の語を、1 行に（壊れた字があると、バイトの位置がずれるので、文字の途中では分けない）
    let places = places(&words, &gaps, b);
    let mut rows: Vec<(usize, std::ops::Range<usize>)> = Vec::new();
    for (w, g) in words.into_iter().zip(places) {
        match rows.last_mut() {
            Some(r) if r.0 == g || std::str::from_utf8(&bytes(r.1.clone())).is_err() => r.1.end = w.tokens.end,
            _ => rows.push((g, w.tokens)),
        }
    }
    let n = rows.len();
    let parts: Vec<Part> = rows
        .into_iter()
        .enumerate()
        .map(|(i, (g, r))| {
            // その行の区間（10ms 単位）。無音の前の行は区間の終わりまで、後ろの行は区間の始まりから（語の時刻より確か）。
            // 区間の終わりぎわで始まる行も、短くても残す
            const LEAST: i64 = (SHORTEST * 100.0) as i64;
            let (from, to) = (g.checked_sub(1).map_or(0, |k| gaps[k].1 / CS) as i64, gaps.get(g).map_or(i64::MAX, |x| (x.0 / CS) as i64));
            let s = if i == 0 { t0.min(to - LEAST).max(from) } else { from };
            let e = if i + 1 == n { t1.max(s + LEAST).min(to) } else { to };
            let p = tokens[r.clone()].iter().map(|t| t.p).sum::<f32>() / r.len() as f32;
            Part { t0: s, t1: e, text: String::from_utf8_lossy(&bytes(r)).trim().to_string(), p }
        })
        .filter(|p| !p.text.is_empty() && !is_noise(&p.text))
        .collect();
    (!parts.is_empty()).then_some(parts)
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
        let secs = |p: &Part| (map_back(&map, p.t0 as usize * CS, false) as f64 / s as f64, map_back(&map, p.t1 as usize * CS, true) as f64 / s as f64);
        let p = split_at_gaps(&tokens, &map, 0, after + 195).unwrap();
        assert_eq!(p.iter().map(|x| x.text.as_str()).collect::<Vec<_>>(), ["はい", "行こう"]);
        assert_eq!(p.iter().map(secs).collect::<Vec<_>>(), [(10.0, 11.0), (30.0, 31.95)]);
        let near = [MapPiece { cat: 0, orig: 10 * s, len: s }, MapPiece { cat: s + GAP, orig: 11 * s + s / 2, len: 2 * s }];
        assert!(split_at_gaps(&tokens, &near, 0, after + 195).is_none());

        // 語の間に空白を書く言葉では、語の途中で分けない。行は、語のある区間の中に収める（無音の間、字幕を出したままにしない）
        let en = |tokens: &[Token], t1: i64| split_at_gaps(tokens, &map, 0, t1).unwrap().iter().map(|p| (p.text.clone(), secs(p))).collect::<Vec<_>>();
        // 語の長い方が無音の後ろ
        let tokens = [tok(b" talk", 0, 50), tok(b" enthusi", 50, 95), tok(b"astically", after, after + 60), tok(b",", after + 60, after + 62), tok(b" about", after + 62, after + 190)];
        assert_eq!(en(&tokens, after + 195), [("talk".to_string(), (10.0, 11.0)), ("enthusiastically, about".to_string(), (30.0, 31.95))]);
        // 語の終わりと句読点だけが無音の後ろ
        let tokens = [tok(b" Hello", 0, 20), tok(b" every", 20, 60), tok(b"one", after, after + 5), tok(b".", after + 5, after + 8), tok(b" Today", after + 10, after + 190)];
        assert_eq!(en(&tokens, after + 195), [("Hello everyone.".to_string(), (10.0, 11.0)), ("Today".to_string(), (30.0, 31.95))]);
        // 語は全部無音の前にあり、行の終わりの時刻だけが後ろにはみ出している
        assert_eq!(en(&tokens[..2], after + 20), [("Hello every".to_string(), (10.0, 11.0))]);
        // 語は全部無音の後ろにあり、行の始まりの時刻だけが前にある。中国語も同じ
        assert_eq!(en(&tokens[4..], after + 195), [("Today".to_string(), (30.0, 31.95))]);
        let zh = split_at_gaps(&[tok("谢谢".as_bytes(), 60, 90), tok("大家".as_bytes(), after, after + 60)], &map, 0, after + 100).unwrap();
        assert_eq!(zh.iter().map(|p| (p.text.as_str(), secs(p))).collect::<Vec<_>>(), [("谢谢", (10.0, 11.0)), ("大家", (30.0, 31.0))]);
        // 句読点の時刻が、次の語の頭まで延びている: 語の時刻だけで決める。前に空白を書く句読点（フランス語）も同じ
        for (word, mark) in [(" you", "."), (" you", " !")] {
            let tokens = [tok(b" Thank", 0, 65), tok(word.as_bytes(), 65, 80), tok(mark.as_bytes(), 80, 168), tok(b" Next", 168, 190), tok(b" song", 190, 260)];
            assert_eq!(en(&tokens, after + 195), [(format!("Thank you{mark}"), (10.0, 11.0)), ("Next song".to_string(), (30.0, 31.95))]);
        }
        // 無音の後ろの語の時刻は、早めに出る: 声の終わり（区間の終わりの 0.2 秒前）のあとの語と、そのすぐ前の文の終わりの後ろは、次の行へ
        let tokens = [tok(b" Thank", 0, 20), tok(b" you", 20, 35), tok(b".", 35, 55), tok(b" I", 55, 60), tok(b" love", 82, 90), tok(b" you", after + 20, after + 190)];
        assert_eq!(en(&tokens, after + 195), [("Thank you.".to_string(), (10.0, 11.0)), ("I love you".to_string(), (30.0, 31.95))]);
        assert_eq!(en(&[tok(b" Wait", 0, 40), tok(b" for", 40, 80), tok(b" me", 78, 90), tok(b" there", after + 20, after + 190)], after + 195), [("Wait for".to_string(), (10.0, 11.0)), ("me there".to_string(), (30.0, 31.95))]);
        // 文の終わりが離れていれば、動かさない
        let tokens = [tok(b" Good", 0, 10), tok(b".", 10, 20), tok(b" Unfortunately", 20, 75), tok(b" we", 90, 95), tok(b" lost", after + 20, after + 190)];
        assert_eq!(en(&tokens, after + 195).iter().map(|r| r.0.as_str()).collect::<Vec<_>>(), ["Good. Unfortunately", "we lost"]);
        // 略語・序数・頭文字の「.」は、文の終わりとみない。「I.」で終わる文もある
        for (before, moved, after_gap, want) in [
            (" is| Dr|.", " Lee", " and| welcome", ["is Dr. Lee", "and welcome"]),
            (" am| 3|.", " Mai", " in| Berlin", ["am 3. Mai", "in Berlin"]),
            (" at| 3| p|.m|.", " today", " we| start", ["at 3 p.m. today", "we start"]),
            (" So| do| I|.", " We", " made| it", ["So do I.", "We made it"]),
            (" I| don|'t|.", " But", " you| do", ["I don't.", "But you do"]),
            ("네|.", " 저도", " 그렇게| 생각", ["네.", "저도 그렇게 생각"]),
            (" «| Oui|.| »", " Je", " pense| bien", ["« Oui. »", "Je pense bien"]),
        ] {
            let n = before.split('|').count() as i64;
            let mut tokens: Vec<Token> = before.split('|').enumerate().map(|(i, t)| tok(t.as_bytes(), 40 * i as i64 / n, 40 * (i as i64 + 1) / n)).collect();
            tokens.push(tok(moved.as_bytes(), 45, 75));
            tokens.extend(after_gap.split('|').enumerate().map(|(i, t)| tok(t.as_bytes(), after + 20 + 40 * i as i64, after + 60 + 40 * i as i64)));
            assert_eq!(en(&tokens, after + 120).iter().map(|r| r.0.as_str()).collect::<Vec<_>>(), want);
        }
        // 間のすぐ前の短い文は、数字や 1 文字で終わっていても、後ろが小文字で始まっていても、そのまま間の前に
        for (before, last, after_gap, want) in [
            (" Yeah|.", " So|...", " the| thing", ["Yeah. So...", "the thing"]),
            (" How| many|?", " 10|.", " Okay", ["How many? 10.", "Okay"]),
            (" Okay|.", " Plan| B|.", " Next| one", ["Okay. Plan B.", "Next one"]),
            (" Ah| oui|.", " Bon|...", " on| y", ["Ah oui. Bon...", "on y"]),
            (" Oui|.", " «| Bon|.| »", " Je| pense", ["Oui. « Bon. »", "Je pense"]),
            (" Hello|.", " Dr|.", " Lee| is", ["Hello.", "Dr. Lee is"]),
        ] {
            let spread = |t: &str, from: i64, len: i64| t.split('|').enumerate().map(|(i, w)| tok(w.as_bytes(), from + len * i as i64 / t.split('|').count() as i64, from + len * (i as i64 + 1) / t.split('|').count() as i64)).collect::<Vec<_>>();
            let tokens: Vec<Token> = [spread(before, 0, 40), spread(last, 45, 33), spread(after_gap, after + 20, 80)].into_iter().flatten().collect();
            assert_eq!(en(&tokens, after + 120).iter().map(|r| r.0.as_str()).collect::<Vec<_>>(), want);
        }
        // ちょうど区間の境目で終わる・始まる行も、無音の間に出たままにしない
        let edge = [tok(b" Hello", 0, 90), tok(b" there", 90, 98)];
        for end in [after, after + 1] {
            assert_eq!(en(&edge, end), [("Hello there".to_string(), (10.0, 11.0))]);
        }
        let late = [tok(b" Today", after + 10, after + 60)];
        assert_eq!(split_at_gaps(&late, &map, 100, after + 60).unwrap().iter().map(secs).collect::<Vec<_>>(), [(30.0, 30.6)]);
        let rows = |tokens: &[Token]| split_at_gaps(tokens, &map, 0, after + 190).unwrap().into_iter().map(|p| p.text).collect::<Vec<_>>();
        // 日本語: 語の途中で分けない（時刻は、間のある読み上げの声を文字にしたときのもの）。句読点がなければ、文節の切れ目らしい所で
        let ja = [("ありがとう", 18, 52), ("。", 58, 64), ("み", 64, 76), ("んな", 130, 130), ("大", 150, 152), ("好き", 152, 196), ("だよ", 196, 240), ("。", 240, 259)];
        assert_eq!(rows(&ja.map(|(t, a, b)| tok(t.as_bytes(), a, b))), ["ありがとう。", "みんな大好きだよ。"]);
        // ひらがなが続いても、前の声に長く掛かっていれば、トークンの間で。「うん」のような短い一言は、後ろの文と一緒に出す
        let ja = [("そう", 0, 20), ("なんです", 20, 60), ("よね", 60, 78), ("だから", 82, 140), ("やっぱり", 150, 200), ("楽", 200, 220), ("しいです", 220, 290)];
        assert_eq!(rows(&ja.map(|(t, a, b)| tok(t.as_bytes(), a, b))), ["そうなんですよね", "だからやっぱり楽しいです"]);
        assert_eq!(rows(&[("うん", 55, 70), ("そう", 150, 170), ("ですね", 170, 210)].map(|(t, a, b)| tok(t.as_bytes(), a, b))), ["うんそうですね"]);
        let ja = [("悪", 0, 15), ("かった", 15, 40), ("けど", 40, 66), ("外", 66, 76), ("で", 130, 134), ("遊", 150, 165), ("びました", 165, 230)];
        assert_eq!(rows(&ja.map(|(t, a, b)| tok(t.as_bytes(), a, b))), ["悪かったけど", "外で遊びました"]);
        // 中国語: 句読点だけが無音の後ろに来ても、次の行の頭にしない。開く括弧は、次の行へ
        let zh = ["谢谢", "。", "《", "今天", "》"];
        let at = [(0, 90), (90, 170), (90, 100), (170, 200), (200, 210)];
        assert_eq!(rows(&zh.iter().zip(at).map(|(t, (a, b))| tok(t.as_bytes(), a, b)).collect::<Vec<_>>()), ["谢谢。", "《今天》"]);
        // whisper の「，」「！」「？」は、1 バイトずつ 3 つのトークンに分かれる
        let comma = "，".as_bytes();
        let zh = [tok("谢谢".as_bytes(), 20, 50), tok("大家".as_bytes(), 50, 80), tok(&comma[..1], 80, 103), tok(&comma[1..2], 103, 126), tok(&comma[2..], 126, 150), tok("我们".as_bytes(), 150, 190), tok("再见".as_bytes(), 190, 280)];
        assert_eq!(rows(&zh), ["谢谢大家，", "我们再见"]);
        // ラオ語・クメール語なども、語の間に空白を書かない
        assert_eq!(rows(&[tok("កខ".as_bytes(), 0, 60), tok("គឃ".as_bytes(), after + 20, after + 90)]), ["កខ", "គឃ"]);
        // タイ語: 1 字が 2 つのトークンに分かれていても、知っている語の途中では分けない（無音の所が「เลือก」の中になる時刻で）
        let th = "ไฟล์ที่เลือกอ่านไม่ได้";
        for shift in 0..12 {
            let tokens: Vec<Token> = th.as_bytes().chunks(2).enumerate().map(|(i, b)| tok(b, i as i64 * 5 + shift * 5, i as i64 * 5 + shift * 5 + 5)).collect();
            let rows = rows(&tokens);
            assert!(rows.len() == 2 && rows.concat() == th && ["ไฟล์", "ไฟล์ที่", "ไฟล์ที่เลือก", "ไฟล์ที่เลือกอ่าน"].contains(&rows[0].as_str()), "{rows:?}");
        }
        // 自動で見分けた文字起こしに混ざる、ほかの言葉の行
        assert_eq!(rows(&[tok("今天".as_bytes(), 0, 40), tok("用".as_bytes(), 40, 70), tok(b"iPh", 90, 120), tok(b"one", 120, 160), tok("拍".as_bytes(), 160, 300)]), ["今天用", "iPhone拍"]);
        // 最後の語の時刻が、挟んだ無音の中でも、行が次の声の前に終わっていれば、その語は無音の前。その区間の終わりぎわで始まる行も、短くても残す
        let (b, c) = (after, after + 130);
        let map = [map[0], MapPiece { len: s, ..map[1] }, MapPiece { cat: c as usize * CS, orig: 60 * s, len: s }];
        let p = split_at_gaps(&[tok(b" One", 0, 90), tok(b" two", b + 102, b + 108)], &map, 0, c + 2).unwrap();
        let secs = |p: &Part| (map_back(&map, p.t0 as usize * CS, false) as f64 / s as f64, map_back(&map, p.t1 as usize * CS, true) as f64 / s as f64);
        assert_eq!(split_at_gaps(&[tok(b" two", b + 102, b + 108)], &map, b + 95, c + 2).unwrap().iter().map(secs).collect::<Vec<_>>(), [(30.9, 31.0)]);
        assert_eq!(p.iter().map(|p| (p.text.as_str(), secs(p))).collect::<Vec<_>>(), [("One", (10.0, 11.0)), ("two", (30.0, 31.0))]);
    }

    /// 長い間 2 つにはさまれた一言は、その声の所に残す（前の区間の文の終わりから後ろを、そっくり移さない）
    #[test]
    fn short_words_between_silences_stay() {
        let s = SAMPLE_RATE as usize;
        let map = [MapPiece { cat: 0, orig: 10 * s, len: s }, MapPiece { cat: 130 * CS, orig: 15 * s, len: 80 * CS }, MapPiece { cat: 240 * CS, orig: 20 * s, len: 2 * s }];
        let tokens: Vec<Token> = [(" Yes", 20, 60), (".", 60, 140), (" Well", 150, 185), (",", 185, 250), (" I", 258, 270), (" think", 270, 300), (" so", 300, 340), (".", 340, 360)]
            .map(|(t, t0, t1)| Token { bytes: t.as_bytes().to_vec(), t0, t1, p: 0.5 })
            .into();
        let p = split_at_gaps(&tokens, &map, 0, 380).unwrap();
        assert_eq!(p.iter().map(|p| (p.text.as_str(), p.t0, p.t1)).collect::<Vec<_>>(), [("Yes.", 0, 100), ("Well,", 130, 210), ("I think so.", 240, 380)]);
    }

    /// 行が始まってよい所: 前の語に付く記号の前と、開く括弧の後ろでは分けない。引用符の向きは言葉で違う
    #[test]
    fn rows_start_at_words() {
        let split = |t: &str| {
            let mut from = 0;
            row_starts(t).into_iter().filter(|i| *i > 0).chain([t.len()]).map(|to| t[std::mem::replace(&mut from, to)..to].to_string()).collect::<Vec<_>>()
        };
        assert_eq!(split("Il a dit « bonjour » Ça va ? Oui."), ["Il", " a", " dit", " « bonjour »", " Ça", " va ?", " Oui."]);
        assert_eq!(split("Er sagte „Hallo“ und ging"), ["Er", " sagte", " „Hallo“", " und", " ging"]);
        assert_eq!(split("I stay ’Cause .NET"), ["I", " stay", " ’Cause", " .NET"]);
        assert_eq!(split("谢谢。“你好”，《今天》用iPhone拍"), ["谢", "谢。", "“你", "好”，", "《今", "天》", "用", "iPhone", "拍"]);
        assert_eq!(split("ไฟล์ที่ ๆ อ่าน"), ["ไฟล์", "ที่ ๆ", " อ่าน"]);
        assert_eq!(split("오늘 와주셔서"), ["오늘", " 와주셔서"]);
        // 日本語は、文節の切れ目らしい所
        assert_eq!(split("カメラは机の上にあります。ライブは7時に始まります"), ["カメラは", "机の", "上にあります。", "ライブは", "7時に", "始まります"]);
        assert_eq!(split("ສະບາຍດີ"), ["ສະ", "ບາ", "ຍ", "ດີ"]);
        assert_eq!(split("ស្តីអ្នក"), ["ស្តី", "អ្ន", "ក"]);
        assert_eq!(split("角のお店でご飯を食べて、3.5倍すごーいOKです"), ["角の", "お店で", "ご飯を", "食べて、", "3.5倍すごーい", "OKです"]);
    }

    #[test]
    fn lines_have_length() {
        assert_eq!(at_least(3.0, 3.5, 9.0, 0.5), (3.0, 3.5));
        assert_eq!(at_least(3.0, 3.0, 9.0, 0.5), (3.0, 3.1));
        let (s, e) = at_least(9.0, 9.0, 9.0, 0.5);
        assert!(e == 9.0 && (e - s - SHORTEST).abs() < 1e-9);
        assert_eq!(at_least(0.0, 0.0, 0.05, 0.5), (0.0, 0.05));
        // 元から短い行・長さのない行は、そのまま
        assert_eq!((at_least(6.0, 6.04, 9.0, 0.04), at_least(6.0, 6.0, 9.0, 0.0)), ((6.0, 6.04), (6.0, 6.0)));
    }

    /// 言葉の見分け: 前と同じなら 1 か所、2 か所が同じなら 2 か所で決め、ばらばらなら全部を合わせる
    #[test]
    fn language_is_chosen_from_few_places() {
        let run = |prev, places: &[[f32; 3]]| {
            let mut looked = 0;
            let i = choose_language(prev, places.len(), |k| {
                looked += 1;
                Ok(places[k].to_vec())
            });
            (i.unwrap(), looked)
        };
        let (a, b, unclear) = ([0.9, 0.1, 0.0], [0.05, 0.9, 0.05], [0.4, 0.3, 0.3]);
        assert_eq!(run(Some(0), &[a, b, b]), (0, 1)); // 前と同じ
        assert_eq!(run(None, &[a, a, b]), (0, 2));
        assert_eq!(run(None, &[a, b, b]), (1, 3)); // 真ん中だけが違う
        assert_eq!(run(Some(0), &[b, b, a]), (1, 2)); // 言葉が替わった
        assert_eq!(run(Some(0), &[b, [0.52, 0.48, 0.0], b]), (1, 3)); // 始めの所だけに、前の言葉が残っている
        assert_eq!(run(Some(2), &[unclear, unclear, unclear]), (2, 3)); // はっきりしなければ、前と同じ
        assert_eq!(run(None, &[unclear, unclear, unclear]), (0, 3));
        assert_eq!((run(None, &[b]), run(Some(2), &[unclear])), ((1, 1), (2, 1)));
        assert!(choose_language(None, 2, |_| Err(TranscribeError::Cancelled)).is_err());
    }

    /// 自動で見分けたときの結果の言葉は、いちばん長く話していたもの
    #[test]
    fn most_spoken_language() {
        assert_eq!(most_spoken(&[("en", 4.0), ("ja", 120.0), ("en", 30.0), ("ja", 0.0)]), Some("ja"));
        assert_eq!(most_spoken(&[("en", 40.0), ("ja", 60.0), ("en", 30.0)]), Some("en"));
        assert_eq!((most_spoken(&[("ko", 0.0), ("en", 0.0)]), most_spoken(&[])), (Some("ko"), None));
    }

    /// 無音・音楽の所に出る決まり文句（large-v3-turbo に、声のない 90 秒の音を渡して出たもの）は除き、同じ形でも声の入った所のものは残す
    #[test]
    fn stock_phrases() {
        for t in ["Untertitelung des ZDF, 2020", "Sous-titrage Société Radio-Canada", "Субтитры создавал DimaTorzok", "优优独播剧场——YoYo Television Series Exclusive", "Terima kasih telah menonton", "Hãy subscribe cho kênh Ghiền Mì Gõ Để không bỏ lỡ những video hấp dẫn"] {
            assert_eq!((stock_phrase(t, 29.98, || false), stock_phrase(t, 29.98, || true)), ((true, true), (false, false)), "{t}");
            assert!(!is_sparse_hallucination(t, 29.98), "{t}: 日本語の数え方では除けない");
        }
        for t in ["Gracias.", "Thank you.", "감사합니다.", "E aí", "ขอบคุณครับ"] {
            assert_eq!((stock_phrase(t, 2.0, || false), stock_phrase(t, 2.0, || true)), ((false, true), (false, false)), "{t}");
        }
        // ゆっくり歌う行は、声が入っていれば残す
        assert_eq!((stock_phrase("I love you", 15.0, || true), stock_phrase("I love you", 15.0, || false)), ((false, false), (true, true)));
        // ふつうの話・歌詞の行は、声を調べるまでもない
        for (t, d) in [("Hello everyone, and welcome to the show.", 17.4), ("I will always love you", 12.0), ("오늘 와주셔서 정말 감사합니다", 3.0), ("今天晚上的月亮很圆", 4.0), ("Today we are going to talk about how to edit a live concert that was recorded with four cameras.", 29.98)] {
            assert_eq!(stock_phrase(t, d, || panic!("{t}")), (false, false));
        }
    }

    /// 選んだ言葉: 99 の言葉のモデルには広東語がなく、英語だけのモデルはいつも英語。知らない名前は断る
    #[test]
    fn chosen_language() {
        for (languages, name, want) in [(100, Some("ja"), Some("ja")), (100, Some("yue"), Some("yue")), (100, Some("en-US"), Some("en")), (100, None, None), (100, Some("auto"), None), (99, Some("AUTO"), None), (99, Some(""), None), (99, Some("th"), Some("th")), (0, Some("ja"), Some("en")), (0, None, Some("en"))] {
            assert_eq!(chosen(languages, name).unwrap(), want, "{languages} {name:?}");
        }
        let why = |languages, name| chosen(languages, Some(name)).unwrap_err().to_string();
        assert_eq!((why(99, "yue").as_str(), why(100, "jp").as_str()), ("文字起こしのモデルが対応していない言葉です: 粵語", "文字起こしのモデルが対応していない言葉です: jp"));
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
        let short: Vec<bool> = v.iter().map(|s| is_short(&s.text)).collect();
        assert_eq!(short, [false, true, true, true, false]);
        drop_isolated_short(&mut v, &short);
        let t: Vec<_> = v.iter().map(|s| s.start).collect();
        assert_eq!(t, [0.0, 58.0, 61.0, 63.0]);
    }
}
