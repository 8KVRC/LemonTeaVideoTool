//! 落ちた・電源が切れたなどで一時フォルダに残った、自分の一時ファイルの片付け (書き出しの音声の PCM は数 GB になる)。
//!
//! 消すのは、書き出しと変換が作る決まった名前 `lemonteavideo-<種類>-<プロセスの番号>-<時刻>.<拡張子>` のファイルで、
//! 作ったプロセスがもう動いていないものだけ。

use std::path::Path;

const KINDS: [&str; 4] = ["audio", "chapters", "convert", "video"];
const EXTS: [&str; 7] = ["pcm", "aac", "txt", "f32", "mka", "cube", "yuv"];

/// 名前が自分の一時ファイルのものなら、作ったプロセスの番号
fn owner(name: &str) -> Option<u32> {
    let rest = name.strip_prefix("lemonteavideo-")?;
    let (stem, exts) = rest.split_once('.')?;
    let ext = exts.rsplit('.').next()?;
    let mut it = stem.split('-');
    let (kind, pid, nanos) = (it.next()?, it.next()?, it.next()?);
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    // うしろに通し番号の付くものもある
    if it.next().is_some_and(|n| !digits(n)) || it.next().is_some() || !KINDS.contains(&kind) || !EXTS.contains(&ext) || !digits(pid) || !digits(nanos) {
        return None;
    }
    pid.parse().ok()
}

/// マルチパスの記録のフォルダ (`passes::Log`) なら、作ったプロセスの番号
fn log_owner(name: &str) -> Option<u32> {
    let rest = name.strip_prefix("lemonteavideo-export-").or_else(|| name.strip_prefix("lemonteavideo-convert-"))?;
    let (pid, n) = rest.split_once("-pass")?;
    n.parse::<u64>().ok()?;
    pid.parse().ok()
}

/// `dir` に残ったものを消す。`alive` はプロセスが動いているか。消した数を返す
fn clean(dir: &Path, alive: impl Fn(u32) -> bool) -> usize {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if e.file_type().is_ok_and(|t| t.is_dir()) && e.file_name().to_str().and_then(log_owner).is_some_and(|pid| !alive(pid)) {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return 0 };
    rd.flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .filter(|e| e.file_name().to_str().and_then(owner).is_some_and(|pid| !alive(pid)))
        .filter(|e| std::fs::remove_file(e.path()).is_ok())
        .count()
}

/// 起動のとき、裏で片付ける
pub fn start() {
    std::thread::spawn(|| {
        clean(&std::env::temp_dir(), lemonteavideo_mcp::process::alive);
    });
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_own_files_of_ended_processes() {
        let dir = std::env::temp_dir().join(format!("ltv-temp-clean-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let gone = ["lemonteavideo-audio-11-99.pcm", "lemonteavideo-audio-11-99.fin.pcm", "lemonteavideo-convert-11-5.0.f32", "lemonteavideo-chapters-11-7.txt", "lemonteavideo-audio-11-99-3.pcm"];
        let keep = ["lemonteavideo-audio-22-99.pcm", "lemonteavideo-audio-11-99.mov", "lemonteavideo-audio-11.pcm", "my-audio-11-99.pcm", "lemonteavideo-share-11-9.pcm"];
        for n in gone.iter().chain(&keep) {
            std::fs::write(dir.join(n), b"x").unwrap();
        }
        assert_eq!(super::clean(&dir, |pid| pid == 22), gone.len());
        assert!(gone.iter().all(|n| !dir.join(n).exists()) && keep.iter().all(|n| dir.join(n).exists()));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
