//! 文字起こしモデルの管理: 保存場所、初回使用時のダウンロード、ハッシュによる検証。
//!
//! モデルはアプリに同梱せず、初めて文字起こしをするときにダウンロードする（約 1.6GB）。
//! 保存先は `%LOCALAPPDATA%\lemonteavideo\models`（環境変数 `LEMONTEAVIDEO_MODEL_DIR` で変更可）。
//! ダウンロードしたファイルは SHA-256 で検証し、一致しなければ使わない。

use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModelSpec {
    /// 画面表示用の名前
    pub label: &'static str,
    pub file_name: &'static str,
    pub url: &'static str,
    pub size: u64,
    pub sha256: &'static str,
}

/// Whisper 本体（large-v3-turbo: 日本語の精度と速度のバランスが良い）
pub const WHISPER_TURBO: ModelSpec = ModelSpec {
    label: "Whisper large-v3-turbo",
    file_name: "ggml-large-v3-turbo.bin",
    url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-large-v3-turbo.bin",
    size: 1_624_555_275,
    sha256: "1fc70f774d38eb169993ac391eea357ef47c88757ef72ee5943879b7e8e2bc69",
};

/// 音声区間検出（Silero VAD v5.1.2）
pub const SILERO_VAD: ModelSpec = ModelSpec {
    label: nt!("音声区間検出 (Silero VAD)"),
    file_name: "ggml-silero-v5.1.2.bin",
    url: "https://huggingface.co/ggml-org/whisper-vad/resolve/main/ggml-silero-v5.1.2.bin",
    size: 885_098,
    sha256: "29940d98d42b91fbd05ce489f3ecf7c72f0a42f027e4875919a28fb4c04ea2cf",
};

/// 文字起こしに必要なモデル一式
pub const REQUIRED: [ModelSpec; 2] = [WHISPER_TURBO, SILERO_VAD];

#[derive(Debug, thiserror::Error)]
pub enum DownloadError {
    #[error("{}", tf!("ダウンロードに失敗しました: {0}", _0))]
    Http(String),
    #[error("{}", tf!("ファイルの書き込みに失敗しました: {0}", _0))]
    Io(#[from] std::io::Error),
    #[error("{}", tf!("ダウンロードしたファイルが壊れています ({0})。もう一度お試しください", _0))]
    Verify(String),
    #[error("{}", tr!("中止しました"))]
    Cancelled,
}

/// ダウンロード先のフォルダ
pub fn download_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("LEMONTEAVIDEO_MODEL_DIR") {
        return PathBuf::from(d);
    }
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    base.join("lemonteavideo").join("models")
}

/// モデルを探すフォルダ（優先順）: ダウンロード先、exe の隣の `models/`、開発時の `deps/models/`
pub fn search_dirs() -> Vec<PathBuf> {
    let mut dirs = vec![download_dir()];
    // 以前の内部名のフォルダにダウンロードしたもの（もう一度ダウンロードしなくて済むように）
    dirs.extend(lemonteavideo_media::ffmpeg_exe::old_local_dirs("models"));
    if let Ok(exe) = std::env::current_exe() {
        for anc in exe.ancestors().skip(1).take(4) {
            dirs.push(anc.join("models"));
            dirs.push(anc.join("deps").join("models"));
        }
    }
    dirs
}

/// モデルの場所（見つからなければ None）。サイズが合わないもの（ダウンロード途中など）は無視する。
pub fn locate(spec: &ModelSpec) -> Option<PathBuf> {
    search_dirs().into_iter().map(|d| d.join(spec.file_name)).find(|p| p.metadata().is_ok_and(|m| m.len() == spec.size))
}

/// まだ手元にないモデル
pub fn missing() -> Vec<ModelSpec> {
    REQUIRED.iter().filter(|s| locate(s).is_none()).copied().collect()
}

/// 文字起こしを始めるのに足りないモデルの合計サイズ（バイト）。自分で置いたほかの Whisper のモデルが使えるなら、既定のモデルは数えない
pub fn missing_for_use() -> u64 {
    let other = crate::find_default_model().is_some();
    missing().iter().filter(|s| !(other && s.file_name == WHISPER_TURBO.file_name)).map(|s| s.size).sum()
}

/// 未取得のモデルの合計サイズ（バイト）
pub fn missing_bytes() -> u64 {
    missing().iter().map(|s| s.size).sum()
}

/// 進捗通知: (受信済みバイト, 全体バイト)。false を返すと中止。
pub type DownloadProgress<'a> = dyn FnMut(u64, u64) -> bool + 'a;

/// これだけの間データが届かなければ、通信が止まったとみなす
const STALL: std::time::Duration = std::time::Duration::from_secs(30);

/// `url` を別のスレッドで読み、届いた順に渡す（終わりは空）。通信が固まると読み込みは戻ってこないので、待つ側を止めないため。
/// 待つのをやめると（受け取る側を捨てると）、次に届いたときにスレッドも終わる
fn fetch(url: &'static str, limit: u64) -> std::sync::mpsc::Receiver<Result<Vec<u8>, String>> {
    let (tx, rx) = std::sync::mpsc::sync_channel(8);
    std::thread::spawn(move || {
        let r = (|| -> Result<(), String> {
            let agent: ureq::Agent = ureq::Agent::config_builder().timeout_connect(Some(STALL)).build().into();
            let mut resp = agent.get(url).call().map_err(|e| e.to_string())?;
            let mut reader = resp.body_mut().with_config().limit(limit).reader();
            loop {
                let mut buf = vec![0u8; 1 << 18];
                let n = reader.read(&mut buf).map_err(|e| e.to_string())?;
                buf.truncate(n);
                if tx.send(Ok(buf)).is_err() || n == 0 {
                    return Ok(());
                }
            }
        })();
        if let Err(e) = r {
            let _ = tx.send(Err(e));
        }
    });
    rx
}

/// `spec` をダウンロード先へ取得する。既にあれば何もしない。
/// 途中のファイルは `.part` に書き、検証が通ってから本来の名前にする。
pub fn download(spec: &ModelSpec, progress: &mut DownloadProgress) -> Result<PathBuf, DownloadError> {
    if let Some(p) = locate(spec) {
        return Ok(p);
    }
    let dir = download_dir();
    std::fs::create_dir_all(&dir)?;
    let dst = dir.join(spec.file_name);
    let part = dir.join(format!("{}.part", spec.file_name));

    let rx = fetch(spec.url, spec.size + 1);
    let mut file = std::io::BufWriter::with_capacity(1 << 20, std::fs::File::create(&part)?);
    let mut hasher = Sha256::new();
    let mut got = 0u64;
    let result = (|| {
        let mut last = std::time::Instant::now();
        loop {
            use std::sync::mpsc::RecvTimeoutError;
            match rx.recv_timeout(std::time::Duration::from_millis(200)) {
                Ok(Ok(b)) if b.is_empty() => break,
                Ok(Ok(b)) => {
                    last = std::time::Instant::now();
                    file.write_all(&b)?;
                    hasher.update(&b);
                    got += b.len() as u64;
                }
                Ok(Err(e)) => return Err(DownloadError::Http(e)),
                // 来ない間も中止できるように、下で知らせる
                Err(RecvTimeoutError::Timeout) if last.elapsed() < STALL => {}
                Err(RecvTimeoutError::Timeout) => return Err(DownloadError::Http(tf!("{} 秒のあいだデータが届きません", STALL.as_secs()))),
                Err(RecvTimeoutError::Disconnected) => return Err(DownloadError::Http(tr!("接続が切れました").into())),
            }
            if !progress(got, spec.size) {
                return Err(DownloadError::Cancelled);
            }
        }
        file.flush()?;
        Ok(())
    })();
    drop(file);
    if let Err(e) = result {
        let _ = std::fs::remove_file(&part);
        return Err(e);
    }
    let hash = hex(&hasher.finalize());
    if got != spec.size || hash != spec.sha256 {
        let _ = std::fs::remove_file(&part);
        return Err(DownloadError::Verify(tf!("サイズ {got} / {}、ハッシュ不一致", spec.size)));
    }
    std::fs::rename(&part, &dst)?;
    Ok(dst)
}

/// 足りないモデルをすべてダウンロードする。進捗は全体のバイト数で通知する。
pub fn download_missing(progress: &mut DownloadProgress) -> Result<(), DownloadError> {
    let todo = missing();
    let total: u64 = todo.iter().map(|s| s.size).sum();
    let mut before = 0u64;
    for spec in todo {
        download(&spec, &mut |got, _| progress(before + got, total))?;
        before += spec.size;
    }
    Ok(())
}

/// ファイルのハッシュを検証する（手動で置いたモデルの確認用）
pub fn verify_file(path: &Path, spec: &ModelSpec) -> std::io::Result<bool> {
    let mut f = std::fs::File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(hex(&h.finalize()) == spec.sha256)
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verify_detects_mismatch() {
        let dir = std::env::temp_dir().join("lemonteavideo-model-test");
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("x.bin");
        std::fs::write(&p, b"abc").unwrap();
        let ok = ModelSpec {
            label: "t",
            file_name: "x.bin",
            url: "",
            size: 3,
            sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        };
        assert!(verify_file(&p, &ok).unwrap());
        assert!(!verify_file(&p, &ModelSpec { sha256: "00", ..ok }).unwrap());
    }
}
