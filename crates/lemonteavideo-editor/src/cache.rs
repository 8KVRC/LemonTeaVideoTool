//! 環境設定の「キャッシュ」: `%LOCALAPPDATA%\lemonteavideo` の下の、作り直せるキャッシュの場所・容量と削除。
//!
//! - 対象: サムネイル (`thumbs`)・ラウドネスの測定 (`loudness`)・手ブレ補正の解析 (`stabilize`)・QTGMC で読む素材の索引 (`vsindex`)・デコードの経路を試す動画
//!   (`decode_test.mp4`)。以前の内部名のフォルダ (`OLD_DIR_NAMES`) の同じものも
//! - 音声の波形 (`peaks`) は計算に時間がかかるので、選んだときだけ (以前の内部名のフォルダの `peaks` も)
//! - 対象にしないもの: 文字起こしのモデル (`models`。ダウンロードしたもの)・AI 操作のつなぎ (`gui`)・設定・
//!   プロキシ (利用者が作ったファイルで、素材のフォルダの `Proxies` にある)

use std::path::{Path, PathBuf};

/// 作り直せるキャッシュ (いつも対象)
const REGULAR: [&str; 5] = ["thumbs", "loudness", "stabilize", "vsindex", "decode_test.mp4"];
/// 音声の波形のキャッシュ (選んだときだけ)
const PEAKS: &str = "peaks";

/// 対象の場所 (ファイルかフォルダ)
#[derive(Clone, Debug, PartialEq)]
pub struct Target {
    pub path: PathBuf,
    pub peaks: bool,
}

/// `base` (`%LOCALAPPDATA%`) の下の対象。今の内部名のフォルダが先
pub fn targets(base: &Path) -> Vec<Target> {
    let mut dirs = vec![base.join("lemonteavideo")];
    dirs.extend(lemonteavideo_media::ffmpeg_exe::OLD_DIR_NAMES.iter().map(|n| base.join(n)));
    let mut v = Vec::new();
    for d in dirs {
        for n in REGULAR {
            v.push(Target { path: d.join(n), peaks: false });
        }
        v.push(Target { path: d.join(PEAKS), peaks: true });
    }
    v
}

/// 今のキャッシュの場所 (`%LOCALAPPDATA%\lemonteavideo`)
pub fn main_dir(base: &Path) -> PathBuf {
    base.join("lemonteavideo")
}

pub fn local_app_data() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
}

/// ファイルかフォルダの中の合計のバイト数 (ないものは 0)
pub fn size_of(p: &Path) -> u64 {
    let Ok(md) = std::fs::symlink_metadata(p) else { return 0 };
    if md.is_file() {
        return md.len();
    }
    if !md.is_dir() {
        return 0;
    }
    std::fs::read_dir(p).map(|rd| rd.flatten().map(|e| size_of(&e.path())).sum()).unwrap_or(0)
}

/// 容量 (通常のキャッシュ, 音声の波形)
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Sizes {
    pub regular: u64,
    pub peaks: u64,
}

impl Sizes {
    pub fn to_delete(&self, with_peaks: bool) -> u64 {
        self.regular + if with_peaks { self.peaks } else { 0 }
    }
}

pub fn sizes(base: &Path) -> Sizes {
    let mut s = Sizes::default();
    for t in targets(base) {
        let n = size_of(&t.path);
        if t.peaks {
            s.peaks += n;
        } else {
            s.regular += n;
        }
    }
    s
}

/// 中のファイルを消す (フォルダは残す)。消したバイト数と、消せなかったファイルの数
fn clear(p: &Path) -> (u64, usize) {
    let Ok(md) = std::fs::symlink_metadata(p) else { return (0, 0) };
    if md.is_file() {
        return match std::fs::remove_file(p) {
            Ok(()) => (md.len(), 0),
            Err(_) => (0, 1),
        };
    }
    if !md.is_dir() {
        return (0, 0);
    }
    let (mut freed, mut failed) = (0, 0);
    if let Ok(rd) = std::fs::read_dir(p) {
        for e in rd.flatten() {
            let ep = e.path();
            let (f, n) = clear(&ep);
            freed += f;
            failed += n;
            if ep.is_dir() {
                let _ = std::fs::remove_dir(&ep);
            }
        }
    }
    (freed, failed)
}

/// キャッシュを消す (`with_peaks` なら音声の波形も)。消したバイト数と、消せなかった (使用中など) ファイルの数
pub fn delete(base: &Path, with_peaks: bool) -> (u64, usize) {
    let (mut freed, mut failed) = (0, 0);
    for t in targets(base) {
        if t.peaks && !with_peaks {
            continue;
        }
        let (f, n) = clear(&t.path);
        freed += f;
        failed += n;
    }
    (freed, failed)
}

/// 容量の表記 (1024 で割る。KB / MB / GB)
pub fn size_label(b: u64) -> String {
    let b = b as f64;
    if b < 1024.0 * 1024.0 {
        format!("{:.0} KB", (b / 1024.0).ceil())
    } else if b < 1024.0 * 1024.0 * 1024.0 {
        format!("{:.1} MB", b / 1024.0 / 1024.0)
    } else {
        format!("{:.2} GB", b / 1024.0 / 1024.0 / 1024.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 一時フォルダに作った偽の %LOCALAPPDATA% で確かめる (本物のキャッシュには触らない)
    fn fake_base() -> PathBuf {
        let base = std::env::temp_dir().join(format!("ltv-cache-test-{}-{:?}", std::process::id(), std::thread::current().id()));
        let _ = std::fs::remove_dir_all(&base);
        let w = |p: PathBuf, n: usize| {
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, vec![0u8; n]).unwrap();
        };
        let cur = base.join("lemonteavideo");
        w(cur.join("thumbs").join("a.thumbs"), 1000);
        w(cur.join("loudness").join("k.txt"), 10);
        w(cur.join("stabilize").join("sub").join("m.motion"), 200);
        w(cur.join("decode_test.mp4"), 50);
        w(cur.join("peaks").join("p.peaks"), 3000);
        w(cur.join("models").join("ggml.bin"), 7000);
        w(cur.join("gui").join("1.json"), 5);
        w(cur.join("settings.json"), 5);
        let old = base.join(lemonteavideo_media::ffmpeg_exe::OLD_DIR_NAMES[0]);
        w(old.join("peaks").join("q.peaks"), 400);
        w(old.join("stabilize").join("n.motion"), 20);
        base
    }

    #[test]
    fn sizes_and_delete_without_peaks() {
        let base = fake_base();
        let s = sizes(&base);
        assert_eq!(s, Sizes { regular: 1000 + 10 + 200 + 50 + 20, peaks: 3400 });
        let (freed, failed) = delete(&base, false);
        assert_eq!((freed, failed), (1280, 0));
        let cur = base.join("lemonteavideo");
        // フォルダは残り、対象外のものと波形は残る
        assert!(cur.join("thumbs").is_dir() && !cur.join("thumbs").join("a.thumbs").exists());
        assert!(!cur.join("stabilize").join("sub").exists());
        assert!(!cur.join("decode_test.mp4").exists());
        assert!(cur.join("peaks").join("p.peaks").exists());
        assert!(cur.join("models").join("ggml.bin").exists() && cur.join("gui").join("1.json").exists() && cur.join("settings.json").exists());
        assert_eq!(sizes(&base), Sizes { regular: 0, peaks: 3400 });
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn delete_with_peaks() {
        let base = fake_base();
        assert_eq!(delete(&base, true), (1280 + 3400, 0));
        assert_eq!(sizes(&base), Sizes::default());
        assert!(base.join("lemonteavideo").join("models").join("ggml.bin").exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn labels() {
        assert_eq!(size_label(0), "0 KB");
        assert_eq!(size_label(1500), "2 KB");
        assert_eq!(size_label(66 * 1024 * 1024), "66.0 MB");
        assert_eq!(size_label(3 * 1024 * 1024 * 1024 / 2), "1.50 GB");
    }
}
