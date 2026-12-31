//! 新しい版の確かめ: 起動したときに、配布ページの最新のリリースの版とこのアプリの版を比べる。
//!
//! - 問い合わせは 6 時間に 1 回まで (前に確かめられた時刻と結果を `%LOCALAPPDATA%\lemonteavideo\update_check.json` に覚える。
//!   6 時間の間は覚えた結果を出す)。つながらない・失敗したときは数えず、何も出さない (次の起動でまた確かめる)
//! - 通信は Windows に入っている curl.exe (System32) で、裏のスレッドで。最長 8 秒。送るのは版の名前だけ (User-Agent)
//! - 環境設定の「起動時に新しい版を確かめる」(`Prefs::update_check`) がオフなら何もしない
//! - 結果は、起動時の選択画面の題の下と、編集の画面のメッセージの行の右端に出す (ポップアップは出さない)

use eframe::egui::{self, RichText};
use lemonteavideo_core::{APP_VERSION, DOWNLOAD_URL};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

/// 確かめる間隔
const INTERVAL_SECS: u64 = 6 * 3600;
const API_URL: &str = "https://api.github.com/repos/8KVRC/LemonTeaVideoTool/releases/latest";

/// 確かめた結果
#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    /// 新しい版がある (版, ページ)
    Newer(String, String),
    /// 最新
    Latest,
}

#[derive(serde::Serialize, serde::Deserialize, Default)]
struct Cache {
    /// 確かめられた時刻 (UNIX 秒)
    checked_at: u64,
    /// 最新のリリースの版 (先頭の v を外したもの) とページ
    latest: String,
    url: String,
}

fn cache_path() -> Option<PathBuf> {
    lemonteavideo_core::dirs::local().map(|d| d.join("lemonteavideo").join("update_check.json"))
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// 最新のリリースの版から結果を
fn status_of(latest: &str, url: &str) -> Status {
    if lemonteavideo_core::is_newer_app_version(latest) {
        Status::Newer(latest.to_string(), if url.is_empty() { format!("{DOWNLOAD_URL}/releases/latest") } else { url.to_string() })
    } else {
        Status::Latest
    }
}

/// リリースの JSON から (版, ページ)。tag_name の先頭の v は外す
fn parse_release(json: &str) -> Option<(String, String)> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    let tag = v.get("tag_name")?.as_str()?.trim();
    let tag = tag.strip_prefix(['v', 'V']).unwrap_or(tag).to_string();
    lemonteavideo_core::parse_app_version(&tag)?;
    let url = v.get("html_url").and_then(|u| u.as_str()).unwrap_or("").to_string();
    Some((tag, url))
}

/// 問い合わせる (つながらない・リリースがない・読めないときは None)
fn fetch() -> Option<(String, String)> {
    // Windows は、OS に入っているものだけを使う（今のフォルダや PATH の別のものを動かさない）
    let mut cmd = std::process::Command::new(if cfg!(windows) {
        std::env::var_os("SystemRoot").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Windows")).join("System32").join("curl.exe")
    } else {
        PathBuf::from("curl")
    });
    cmd.args(["-s", "-f", "-L", "-m", "8", "-H", "Accept: application/vnd.github+json", "-H"])
        .arg(format!("User-Agent: LemonTeaVideoTool/{APP_VERSION}"))
        .arg(API_URL)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let out = cmd.output().ok()?;
    if !out.status.success() {
        return None;
    }
    parse_release(&String::from_utf8_lossy(&out.stdout))
}

/// 結果を出す: 新しい版があれば入手先へのリンク (字の大きさは `size`)、最新ならその旨 (いつも小さく薄く)
pub fn show(ui: &mut egui::Ui, status: &Status, size: f32) {
    match status {
        Status::Newer(v, url) => {
            ui.hyperlink_to(RichText::new(tf!("新しい版 {v} があります")).size(size), url).on_hover_text(tf!("今の版は {}。押すと入手先のページを開きます", APP_VERSION));
        }
        Status::Latest => drop(ui.label(RichText::new(tf!("最新の版です ({})", APP_VERSION)).small().weak())),
    }
}

/// 起動時に呼ぶ。6 時間の間に確かめていれば覚えた結果を、そうでなければ裏で問い合わせた結果を、あとで `get` で返す
pub struct Checker {
    result: Arc<Mutex<Option<Status>>>,
}

impl Checker {
    /// `ctx` は、結果が届いたら描き直すため (選択画面は、マウスを動かすまで描き直さないことがある)
    pub fn start(ctx: &egui::Context) -> Checker {
        let result = Arc::new(Mutex::new(None));
        let path = cache_path();
        let cached: Option<Cache> = path.as_ref().and_then(|p| std::fs::read_to_string(p).ok()).and_then(|s| serde_json::from_str(&s).ok());
        match cached.filter(|c| now().saturating_sub(c.checked_at) < INTERVAL_SECS) {
            Some(c) => *result.lock().unwrap() = Some(status_of(&c.latest, &c.url)),
            None => {
                let (r, ctx) = (result.clone(), ctx.clone());
                let _ = std::thread::Builder::new().name("update-check".into()).spawn(move || {
                    let Some((latest, url)) = fetch() else { return };
                    if let Some(p) = &path {
                        let _ = p.parent().map(std::fs::create_dir_all);
                        let c = Cache { checked_at: now(), latest: latest.clone(), url: url.clone() };
                        if let Ok(s) = serde_json::to_string(&c) {
                            let _ = std::fs::write(p, s);
                        }
                    }
                    *r.lock().unwrap() = Some(status_of(&latest, &url));
                    ctx.request_repaint();
                });
            }
        }
        Checker { result }
    }

    /// 自己テスト: 問い合わせずに、最新のリリースの版を `latest` とみなす
    pub fn fixed(latest: &str) -> Checker {
        Checker { result: Arc::new(Mutex::new(Some(status_of(latest, "")))) }
    }

    pub fn get(&self) -> Option<Status> {
        self.result.lock().ok()?.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// リリースの JSON の版 (v 付きも) を読み、このアプリの版と比べる
    #[test]
    fn parse_and_compare() {
        let (a, b, c) = lemonteavideo_core::parse_app_version(APP_VERSION).unwrap();
        let newer = format!("v{a}.{b}.{}", c + 1);
        let json = format!(r#"{{"tag_name": "{newer}", "html_url": "https://example.invalid/r"}}"#);
        let (tag, url) = parse_release(&json).unwrap();
        assert_eq!(tag, newer[1..]);
        assert_eq!(status_of(&tag, &url), Status::Newer(tag.clone(), url));
        assert_eq!(status_of(APP_VERSION, ""), Status::Latest);
        assert_eq!(status_of("0.9.0", ""), Status::Latest);
        assert!(parse_release(r#"{"message": "Not Found"}"#).is_none());
        assert!(parse_release("読めない").is_none());
    }
}
