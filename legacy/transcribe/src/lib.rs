//! 自動文字起こし (`crates/lemonteavideo-transcribe`) の、何もしない代わり。いつも「この版では使えない」と答える。
//! 型と関数の形は本体と同じにしてあるので、コマンドライン版と動画編集のソースは、そのまま組める。

use std::path::{Path, PathBuf};
use std::sync::{Arc, atomic::AtomicBool};

const NOT_HERE: &str = "この版では、自動文字起こしを使えません";

#[derive(Debug, thiserror::Error)]
#[error("{NOT_HERE}")]
pub struct TranscribeError;

pub type Result<T> = std::result::Result<T, TranscribeError>;

#[derive(Clone, Debug)]
pub struct Options {
    pub language: Option<String>,
    pub previous: Option<String>,
    pub initial_prompt: Option<String>,
    pub chunk_secs: f64,
    pub beam_size: i32,
    pub vad_threshold: f32,
    pub cancel: Option<Arc<AtomicBool>>,
}

impl Default for Options {
    fn default() -> Self {
        Options { language: Some("ja".into()), previous: None, initial_prompt: None, chunk_secs: 300.0, beam_size: 0, vad_threshold: 0.5, cancel: None }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Segment {
    pub start: f64,
    pub end: f64,
    pub text: String,
    pub no_speech: f32,
    pub confidence: f32,
}

#[derive(Clone, Debug)]
pub struct Output {
    pub language: String,
    pub segments: Vec<Segment>,
}

pub trait Progress {
    fn update(&mut self, done: f64, total: f64, new_segments: &[Segment]) -> bool;
}

impl<F: FnMut(f64, f64, &[Segment]) -> bool> Progress for F {
    fn update(&mut self, done: f64, total: f64, new_segments: &[Segment]) -> bool {
        self(done, total, new_segments)
    }
}

pub struct Transcriber {
    pub model_name: String,
    pub device: String,
    pub vad_model: Option<PathBuf>,
}

impl Transcriber {
    pub fn load(_model: &Path, _use_gpu: bool) -> Result<Self> {
        Err(TranscribeError)
    }

    pub fn transcribe_file(&self, _path: &Path, _stream: Option<usize>, _from: f64, _to: f64, _opts: &Options, _progress: &mut dyn Progress) -> Result<Output> {
        Err(TranscribeError)
    }
}

pub fn gpu_supported() -> std::result::Result<(), String> {
    Err(NOT_HERE.into())
}

pub fn cpu_supported() -> std::result::Result<(), String> {
    Err(NOT_HERE.into())
}

pub fn find_default_model() -> Option<PathBuf> {
    None
}

pub mod language {
    pub const AUTO: &str = "auto";
    pub const LANGUAGES: [(&str, &str); 0] = [];

    pub fn name(code: &str) -> String {
        code.into()
    }

    pub fn of_screen<L>(_screen: L) -> &'static str {
        "ja"
    }
}

pub mod models {
    use super::{NOT_HERE, PathBuf};

    #[derive(Clone, Copy, Debug)]
    pub struct ModelSpec {
        pub label: &'static str,
        pub file_name: &'static str,
        pub size: u64,
    }

    pub const SILERO_VAD: ModelSpec = ModelSpec { label: "", file_name: "", size: 0 };
    pub const REQUIRED: [ModelSpec; 0] = [];

    #[derive(Debug, thiserror::Error)]
    #[error("{NOT_HERE}")]
    pub struct DownloadError;

    pub type DownloadProgress<'a> = dyn FnMut(u64, u64) -> bool + 'a;

    pub fn download_dir() -> PathBuf {
        PathBuf::new()
    }

    pub fn locate(_spec: &ModelSpec) -> Option<PathBuf> {
        None
    }

    pub fn missing_for_use() -> u64 {
        0
    }

    pub fn missing_bytes() -> u64 {
        0
    }

    pub fn download_missing(_progress: &mut DownloadProgress) -> Result<(), DownloadError> {
        Err(DownloadError)
    }
}
