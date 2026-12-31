//! 試験の共通の道具: 試験の素材 (`testmedia/`)・FFmpeg (`deps/ffmpeg`) がないときに試験を飛ばす。
//!
//! - 飛ばしたことは標準エラーに出し、環境変数 `LTV_TEST_SKIP_LOG` にファイルのパスがあれば 1 行ずつ足す
//!   (CI が数える。形式は `<資源>\t<試験の説明>`)
//! - 環境変数 `LTV_TEST_REQUIRE` に資源の名前 (`ffmpeg`・`testmedia`。カンマ区切り。`all` はすべて) があれば、
//!   その資源がないときは飛ばさずに失敗させる (素材を揃えた CI・開発の PC で、知らずに飛ばされないように)
//!
//! - その PC にあれば使うもの (GPL 版の FFmpeg・NVENC・市販のプラグインなど。CI でも用意しない) がないときは
//!   `skip_optional`: 飛ばしたことは同じように残すが、`LTV_TEST_REQUIRE` でも失敗にしない
//!
//! 試験のためのもので、アプリの動きには使わない。

use std::io::Write;
use std::path::PathBuf;

/// 試験が使う外の資源
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resource {
    /// `deps/ffmpeg` (FFmpeg の共有ビルド。`scripts/fetch_ffmpeg.ps1`)
    Ffmpeg,
    /// `testmedia/` (試験の素材。`scripts/gen_testmedia.ps1`)
    Testmedia,
}

impl Resource {
    pub fn name(self) -> &'static str {
        match self {
            Resource::Ffmpeg => "ffmpeg",
            Resource::Testmedia => "testmedia",
        }
    }
}

/// リポジトリの一番上のフォルダ (このクレートの 2 つ上)。試験のプログラムだけをほかの PC へ持っていくときは、
/// 環境変数 `LTV_TEST_ROOT` に、`testmedia` と `deps/ffmpeg/bin` のあるフォルダを入れる
pub fn repo_root() -> PathBuf {
    match std::env::var_os("LTV_TEST_ROOT") {
        Some(p) => PathBuf::from(p),
        None => PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../.."),
    }
}

/// 環境変数 `LTV_TEST_REQUIRE` でその資源が要ると決められているか
pub fn required(r: Resource) -> bool {
    required_in(std::env::var("LTV_TEST_REQUIRE").ok().as_deref(), r)
}

fn required_in(spec: Option<&str>, r: Resource) -> bool {
    spec.is_some_and(|s| s.split([',', ' ']).map(str::trim).any(|w| w.eq_ignore_ascii_case(r.name()) || w.eq_ignore_ascii_case("all")))
}

/// 資源がないので試験 (`what`) を飛ばす。要ると決められていれば panic する (試験の失敗)
#[track_caller]
pub fn skip(r: Resource, what: &str) {
    if required(r) {
        panic!("{} がない (LTV_TEST_REQUIRE で要ると決められている): {what}", r.name());
    }
    let caller = std::panic::Location::caller();
    eprintln!("試験を飛ばす ({} がない): {what} [{}:{}]", r.name(), caller.file(), caller.line());
    if let Some(log) = std::env::var_os("LTV_TEST_SKIP_LOG") {
        // 並べて走る試験が同じファイルに足すので、1 行を 1 回の write で書く
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(log) {
            let _ = f.write_all(format!("{}\t{what} [{}:{}]\n", r.name(), caller.file(), caller.line()).as_bytes());
        }
    }
}

/// その PC にあれば使うもの (`what`) がないので試験を飛ばす。残し方は `skip` と同じ (資源の名前は `optional`)。
/// `LTV_TEST_REQUIRE` でも失敗にしない (GPL 版の FFmpeg・NVENC・市販のプラグインなどは、揃えた CI にもないため)
#[track_caller]
pub fn skip_optional(what: &str) {
    let caller = std::panic::Location::caller();
    eprintln!("試験を飛ばす ({what} がない) [{}:{}]", caller.file(), caller.line());
    if let Some(log) = std::env::var_os("LTV_TEST_SKIP_LOG") {
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(log) {
            let _ = f.write_all(format!("optional\t{what} [{}:{}]\n", caller.file(), caller.line()).as_bytes());
        }
    }
}

/// `testmedia/<name>` があればそのパス。なければ飛ばしたことを残して `None`
#[track_caller]
pub fn testmedia(name: &str) -> Option<PathBuf> {
    let p = repo_root().join("testmedia").join(name);
    if p.exists() {
        Some(p)
    } else {
        skip(Resource::Testmedia, &format!("testmedia/{name}"));
        None
    }
}

/// `deps/ffmpeg/bin/ffmpeg.exe` (Windows 以外は `ffmpeg`) があればそのパス。なければ飛ばしたことを残して `None`
#[track_caller]
pub fn ffmpeg_exe() -> Option<PathBuf> {
    let exe = if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" };
    let p = repo_root().join("deps/ffmpeg/bin").join(exe);
    if p.exists() {
        Some(p)
    } else {
        skip(Resource::Ffmpeg, "deps/ffmpeg/bin/ffmpeg");
        None
    }
}

/// 試験で使う ffmpeg (`LEMONTEAVIDEO_FFMPEG` か `deps/ffmpeg` のもの) に、エンコーダーかデコーダー `name` が入っているか。
/// 同梱のものなら、いつも「ある」: 替えたときになくなったら、試験が落ちて気づけるように (macOS の `deps/ffmpeg` は、Homebrew のもの)
pub fn has_codec(name: &str) -> bool {
    static LIST: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    let list = LIST.get_or_init(|| {
        let ours = repo_root().join("deps/ffmpeg/bin").join(if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" });
        let exe = std::env::var_os("LEMONTEAVIDEO_FFMPEG").map_or(ours.clone(), PathBuf::from);
        let same = |a: &PathBuf, b: &PathBuf| a.canonicalize().ok().is_some_and(|a| b.canonicalize().is_ok_and(|b| a == b));
        if cfg!(not(target_os = "macos")) && same(&exe, &ours) {
            return None;
        }
        let ask = |what: &str| std::process::Command::new(&exe).args(["-hide_banner", what]).stdin(std::process::Stdio::null()).output().map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
        Some(ask("-encoders") + &ask("-decoders"))
    });
    list.as_ref().is_none_or(|l| l.split_whitespace().any(|w| w == name))
}

/// `has_codec` で、なければ飛ばしたことを残すもの
#[track_caller]
pub fn codec_or_skip(name: &str) -> bool {
    let has = has_codec(name);
    if !has {
        skip_optional(name);
    }
    has
}

/// 試験の素材を作るエンコーダー: この ffmpeg に `name` がなければ、同じ形式の別のもの。同梱のもの (LGPL) には OpenH264 と Kvazaar があり、
/// macOS の開発で使う Homebrew のもの (GPL) には、代わりに x264 と x265 がある
pub fn encoder_here(name: &'static str) -> &'static str {
    match name {
        "libopenh264" if !has_codec(name) => "libx264",
        "libkvazaar" if !has_codec(name) => "libx265",
        n => n,
    }
}

/// ffmpeg の引数の中の OpenH264 と Kvazaar を、`encoder_here` のものに
pub fn args_here(args: &str) -> String {
    ["libopenh264", "libkvazaar"].iter().fold(args.to_string(), |a, n| a.replace(n, encoder_here(n)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn require_spec() {
        assert!(!required_in(None, Resource::Ffmpeg));
        assert!(!required_in(Some(""), Resource::Ffmpeg));
        assert!(required_in(Some("ffmpeg,testmedia"), Resource::Ffmpeg));
        assert!(required_in(Some("ffmpeg, testmedia"), Resource::Testmedia));
        assert!(!required_in(Some("ffmpeg"), Resource::Testmedia));
        assert!(required_in(Some("ALL"), Resource::Testmedia));
    }
}
