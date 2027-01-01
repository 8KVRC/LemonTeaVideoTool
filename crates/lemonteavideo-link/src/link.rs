//! 動画編集・音声編集の画面と MCP サーバーをつなぐ。
//!
//! 画面は 127.0.0.1 の空いたポートで待ち受け、接続先 (ポート) と合言葉を
//! `%LOCALAPPDATA%\lemonteavideo\gui\<プロセス ID>.json` (音声編集は `gui-song`) に書く。このファイルは利用者のフォルダにあるので、
//! 同じ利用者のプログラムだけが合言葉を知ってつなげる（ほかの PC からはつなげない）。
//!
//! やりとりは 1 行 1 つの JSON:
//!   → {"token": "..."}                       ← {"ok": {"pid": 123}}
//!   → {"tool": "名前", "args": {...}}         ← {"ok": 値} または {"error": "説明"}
//! 要求は画面の更新の合間に 1 つずつ処理する（利用者がドラッグ中なら離すまで待つ）。

use crate::process;
use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

/// どの画面か
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Video,
    Song,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Kind::Video => "動画編集",
            Kind::Song => "音声編集",
        }
    }

    /// 接続先のファイルを置くフォルダの名前。前の版の MCP サーバーが音声編集の画面につながないように、分ける
    fn folder(self) -> &'static str {
        match self {
            Kind::Video => "gui",
            Kind::Song => "gui-song",
        }
    }
}

/// 画面が要求に答えるまでの待ち時間の上限（利用者のドラッグ中は待たせる）
pub const REPLY_TIMEOUT: Duration = Duration::from_secs(180);

/// 接続先のファイルを置くフォルダ
pub fn dir(kind: Kind) -> Option<PathBuf> {
    lemonteavideo_core::dirs::local().map(|d| d.join("lemonteavideo").join(kind.folder()))
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

fn new_token() -> String {
    use std::hash::{BuildHasher, Hasher};
    let mut s = String::new();
    for i in 0..4u32 {
        // RandomState の鍵は OS の乱数から作られる
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u64(now_ms());
        h.write_u32(std::process::id());
        h.write_u32(i);
        s += &format!("{:016x}", h.finish());
    }
    s
}

// ---------------------------------------------------------------------------
// 画面の側
// ---------------------------------------------------------------------------

/// 画面が処理する要求
pub struct Request {
    pub tool: String,
    pub args: Value,
    reply: mpsc::Sender<std::result::Result<Value, String>>,
    state: Arc<AtomicU8>,
}

/// 要求の状態: 画面が取り出すのを待っている・画面が取り出した・待ちきれずにやめた
const WAITING: u8 = 0;
const TAKEN: u8 = 1;
const CANCELLED: u8 = 2;

impl Request {
    pub fn reply(self, r: std::result::Result<Value, String>) {
        let _ = self.reply.send(r);
    }
}

/// 待ち受け（画面が 1 つ持つ）
pub struct Host {
    kind: Kind,
    rx: mpsc::Receiver<Request>,
    port: u16,
    token: String,
    enabled: Arc<AtomicBool>,
    /// 要求が来たときに見る、許可の設定
    allowed: Option<fn() -> bool>,
    clients: Arc<AtomicUsize>,
    file: Option<PathBuf>,
    /// ファイルに書いた内容（タイトル, パス）
    written: Option<(String, String)>,
    active_at: u64,
}

impl Host {
    /// 待ち受けを始める。`wake` は要求が届いたときに呼ぶ（画面の再描画を促す）
    pub fn start(kind: Kind, wake: impl Fn() + Send + Sync + 'static) -> std::io::Result<Host> {
        Self::start_with(kind, wake, REPLY_TIMEOUT)
    }

    fn start_with(kind: Kind, wake: impl Fn() + Send + Sync + 'static, timeout: Duration) -> std::io::Result<Host> {
        let listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))?;
        let port = listener.local_addr()?.port();
        let token = new_token();
        let enabled = Arc::new(AtomicBool::new(false));
        let clients = Arc::new(AtomicUsize::new(0));
        let (tx, rx) = mpsc::channel::<Request>();
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(wake);
        {
            let (token, enabled, clients) = (token.clone(), enabled.clone(), clients.clone());
            std::thread::Builder::new().name("ai-link".into()).spawn(move || {
                for stream in listener.incoming() {
                    let Ok(stream) = stream else { continue };
                    let (tx, token, enabled, clients, wake) = (tx.clone(), token.clone(), enabled.clone(), clients.clone(), wake.clone());
                    let _ = std::thread::Builder::new().name("ai-link-conn".into()).spawn(move || {
                        clients.fetch_add(1, Ordering::SeqCst);
                        wake();
                        let _ = serve(kind, stream, &token, &enabled, &tx, &*wake, timeout);
                        clients.fetch_sub(1, Ordering::SeqCst);
                        wake();
                    });
                }
            })?;
        }
        Ok(Host { kind, rx, port, token, enabled, allowed: None, clients, file: None, written: None, active_at: now_ms() })
    }

    pub fn enabled(&self) -> bool {
        self.enabled.load(Ordering::SeqCst)
    }

    /// 受け付ける・受け付けないを切り替える（受け付けない間は接続先のファイルを消す）
    pub fn set_enabled(&mut self, on: bool) {
        self.enabled.store(on, Ordering::SeqCst);
        if !on {
            self.remove_file();
        }
    }

    /// 要求が来るたびに、許可の設定 `f` も見る（ほかのアプリの画面で、受け付けないことにしたときも、すぐに効くように）
    pub fn ask_first(&mut self, f: fn() -> bool) {
        self.allowed = Some(f);
    }

    /// つながっている MCP サーバーの数
    pub fn clients(&self) -> usize {
        self.clients.load(Ordering::SeqCst)
    }

    /// 次の要求（なければ None）
    /// 時間切れになった要求は捨てる（AI には実行していないと答えてある。あとから実行すると、やり直した分と 2 回掛かる）。
    /// 受け付けない設定に変わったあとのものは断る
    pub fn try_recv(&mut self) -> Option<Request> {
        loop {
            let r = self.rx.try_recv().ok()?;
            if r.state.compare_exchange(WAITING, TAKEN, Ordering::SeqCst, Ordering::SeqCst).is_err() {
                continue;
            }
            if self.enabled() && self.allowed.is_some_and(|f| !f()) {
                self.set_enabled(false);
            }
            if self.enabled() {
                return Some(r);
            }
            r.reply(Err(format!("{}の画面で MCP からの操作を受け付けない設定に変わりました", self.kind.label())));
        }
    }

    /// 接続先のファイルを最新にする（開いているプロジェクトが変わったとき・ウィンドウが前面に来たとき）
    pub fn update(&mut self, title: &str, path: Option<&Path>, activated: bool) {
        if !self.enabled() {
            return;
        }
        let p = path.map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        let cur = (title.to_string(), p);
        if activated {
            self.active_at = now_ms();
        } else if self.written.as_ref() == Some(&cur) && self.file.as_ref().is_some_and(|f| f.exists()) {
            return;
        }
        let Some(d) = dir(self.kind) else { return };
        let _ = std::fs::create_dir_all(&d);
        let f = d.join(format!("{}.json", std::process::id()));
        let mut v = json!({"pid": std::process::id(), "port": self.port, "token": self.token, "title": cur.0, "path": cur.1, "active_at": self.active_at});
        if cfg!(target_os = "linux") {
            v["mark"] = json!(process::mark(std::process::id()));
        }
        let tmp = f.with_extension("json.tmp");
        if std::fs::write(&tmp, serde_json::to_string_pretty(&v).unwrap()).is_ok() && std::fs::rename(&tmp, &f).is_ok() {
            self.file = Some(f);
            self.written = Some(cur);
        }
    }

    fn remove_file(&mut self) {
        if let Some(f) = self.file.take() {
            let _ = std::fs::remove_file(f);
        }
        self.written = None;
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        self.remove_file();
    }
}

fn serve(kind: Kind, stream: TcpStream, token: &str, enabled: &AtomicBool, tx: &mpsc::Sender<Request>, wake: &dyn Fn(), timeout: Duration) -> std::io::Result<()> {
    let who = kind.label();
    let mut w = stream.try_clone()?;
    let mut r = BufReader::new(stream);
    let mut send = |v: Value| -> std::io::Result<()> {
        writeln!(w, "{v}")?;
        w.flush()
    };
    let mut line = String::new();
    // 最初は合言葉
    if r.read_line(&mut line)? == 0 {
        return Ok(());
    }
    let hello: Value = serde_json::from_str(&line).unwrap_or(Value::Null);
    if hello.get("token").and_then(Value::as_str) != Some(token) || !enabled.load(Ordering::SeqCst) {
        return send(json!({"error": format!("合言葉が違うか、{who}の画面で MCP からの操作を受け付けない設定になっています")}));
    }
    send(json!({"ok": {"pid": std::process::id()}}))?;
    loop {
        line.clear();
        if r.read_line(&mut line)? == 0 {
            return Ok(());
        }
        let msg: Value = match serde_json::from_str(&line) {
            Ok(v) => v,
            Err(e) => {
                send(json!({"error": format!("JSON を解析できません: {e}")}))?;
                continue;
            }
        };
        if !enabled.load(Ordering::SeqCst) {
            send(json!({"error": format!("{who}の画面で MCP からの操作を受け付けない設定に変わりました")}))?;
            return Ok(());
        }
        let tool = msg.get("tool").and_then(Value::as_str).unwrap_or("").to_string();
        let args = msg.get("args").cloned().unwrap_or(json!({}));
        let (rtx, rrx) = mpsc::channel();
        let state = Arc::new(AtomicU8::new(WAITING));
        if tx.send(Request { tool, args, reply: rtx, state: state.clone() }).is_err() {
            return send(json!({"error": format!("{who}の画面が終了しています")}));
        }
        wake();
        let mut got = rrx.recv_timeout(timeout);
        if matches!(got, Err(mpsc::RecvTimeoutError::Timeout)) {
            if state.compare_exchange(WAITING, CANCELLED, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
                send(json!({"error": format!("{who}の画面が応答しないため、この操作は実行していません (操作中のダイアログなどを閉じてから、もう一度試してください)")}))?;
                continue;
            }
            // もう実行し始めている: 終わるまで待って、本当の結果を返す
            got = rrx.recv().map_err(|_| mpsc::RecvTimeoutError::Disconnected);
        }
        let v = match got {
            Ok(Ok(v)) => json!({"ok": v}),
            Ok(Err(e)) => json!({"error": e}),
            Err(_) => json!({"error": format!("{who}の画面が答えずに終わりました")}),
        };
        send(v)?;
    }
}

// ---------------------------------------------------------------------------
// MCP サーバーの側
// ---------------------------------------------------------------------------

/// 起動中の画面（前面に来たのが新しい順）
pub fn running(kind: Kind) -> Vec<Value> {
    dir(kind).map(|d| running_in(&d)).unwrap_or_default()
}

/// フォルダ `d` の接続先のファイルのうち、まだ動いている画面のもの。強制終了などで残ったファイルは消す
fn running_in(d: &Path) -> Vec<Value> {
    let mut v: Vec<Value> = Vec::new();
    for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
        let f = e.path();
        if !f.extension().is_some_and(|x| x == "json") {
            continue;
        }
        let Some(info) = std::fs::read_to_string(&f).ok().and_then(|s| serde_json::from_str::<Value>(&s).ok()) else { continue };
        let Some(pid) = info.get("pid").and_then(Value::as_u64).and_then(|p| u32::try_from(p).ok()) else { continue };
        if !ended(pid, &info) {
            v.push(info);
        } else if f.file_stem().is_some_and(|s| s.to_string_lossy() == pid.to_string()) {
            let _ = std::fs::remove_file(&f);
        }
    }
    v.sort_by_key(|i| std::cmp::Reverse(i.get("active_at").and_then(Value::as_u64).unwrap_or(0)));
    v
}

/// 接続先のファイルを書いた画面 `pid` が終わっているか。
/// OS は番号を使い回すので、ファイルの時刻 `active_at` よりあとに始まったプロセスは別のもの (時計の合わせ直しの分は見逃す)。
/// Linux の始まった時刻は、時計を合わせ直すと大きく変わるので、書いたときの `process::mark` と比べる
fn ended(pid: u32, info: &Value) -> bool {
    const SLACK_MS: u64 = 60_000;
    let num = |k: &str| info.get(k).and_then(Value::as_u64);
    let reused = || match (num("mark"), num("active_at")) {
        (Some(m), _) => process::mark(pid).is_some_and(|now| now != m),
        (None, Some(at)) => process::started(pid).is_some_and(|s| process::filetime_to_ms(s) > at.saturating_add(SLACK_MS)),
        _ => false,
    };
    process::gone(pid) || reused()
}

pub struct Client {
    kind: Kind,
    r: BufReader<TcpStream>,
    w: TcpStream,
    /// 接続先の情報（pid・title・path）
    pub info: Value,
}

impl Client {
    /// 起動中の画面につなぐ。pid を省くと、最後に前面に来たもの
    pub fn connect(kind: Kind, pid: Option<u64>) -> Result<Client> {
        let who = kind.label();
        let list = running(kind);
        let mut errors = Vec::new();
        for info in list.iter().filter(|i| pid.is_none_or(|p| i.get("pid").and_then(Value::as_u64) == Some(p))) {
            match Self::connect_to(kind, info) {
                Ok(c) => return Ok(c),
                Err(e) => {
                    // つながらない (終了した画面の残り) ファイルは消す
                    if let (Some(d), Some(p)) = (dir(kind), info.get("pid").and_then(Value::as_u64)) {
                        if e.downcast_ref::<std::io::Error>().is_some() {
                            let _ = std::fs::remove_file(d.join(format!("{p}.json")));
                            continue;
                        }
                    }
                    errors.push(format!("{e:#}"));
                }
            }
        }
        match (pid, errors.is_empty()) {
            (Some(p), true) => bail!("プロセス ID {p} の{who}の画面が見つかりません"),
            (None, true) => bail!("起動中の{who}の画面が見つかりません ({who}を起動して、環境設定の「MCP からの操作を受け付ける」をオンにしてください)"),
            _ => bail!("{who}の画面につなげません: {}", errors.join(" / ")),
        }
    }

    fn connect_to(kind: Kind, info: &Value) -> Result<Client> {
        let port = info.get("port").and_then(Value::as_u64).context("port がありません")? as u16;
        let token = info.get("token").and_then(Value::as_str).context("token がありません")?;
        let s = TcpStream::connect_timeout(&SocketAddr::from((Ipv4Addr::LOCALHOST, port)), Duration::from_secs(2))?;
        s.set_read_timeout(Some(REPLY_TIMEOUT + Duration::from_secs(10)))?;
        let mut c = Client { kind, r: BufReader::new(s.try_clone()?), w: s, info: info.clone() };
        c.send(&json!({"token": token}))?;
        c.recv().map_err(|e| anyhow!("{e}"))?;
        // 画面は、始めた仕事（長い曲の書き出しなど）を、終わるまで待って答える。先に諦めると、同じ仕事を 2 回させてしまう。
        // 画面が終わったときは接続が切れるので、待ち続けることはない
        c.w.set_read_timeout(None)?;
        c.r.get_ref().set_read_timeout(None)?;
        Ok(c)
    }

    fn send(&mut self, v: &Value) -> Result<()> {
        writeln!(self.w, "{v}")?;
        self.w.flush()?;
        Ok(())
    }

    fn recv(&mut self) -> Result<Value> {
        let mut line = String::new();
        if self.r.read_line(&mut line)? == 0 {
            bail!("{}の画面との接続が切れました", self.kind.label());
        }
        let v: Value = serde_json::from_str(&line)?;
        if let Some(e) = v.get("error") {
            bail!("{}", e.as_str().unwrap_or(&e.to_string()));
        }
        Ok(v.get("ok").cloned().unwrap_or(Value::Null))
    }

    /// 画面でツールを実行する
    pub fn call(&mut self, tool: &str, args: &Value) -> Result<Value> {
        self.send(&json!({"tool": tool, "args": args}))?;
        self.recv()
    }

    pub fn pid(&self) -> u64 {
        self.info.get("pid").and_then(Value::as_u64).unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 合言葉が合えば要求が画面側に届き、答えが返る。違えば断る
    #[test]
    fn host_and_client_talk() {
        let mut host = Host::start(Kind::Video, || {}).unwrap();
        host.set_enabled(true);
        let info = json!({"pid": 0, "port": host.port, "token": host.token});
        let mut c = Client::connect_to(Kind::Video, &info).unwrap();
        let th = std::thread::spawn(move || c.call("ping", &json!({"x": 1})));
        let req = loop {
            if let Some(r) = host.try_recv() {
                break r;
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(req.tool, "ping");
        assert_eq!(req.args["x"], 1);
        assert_eq!(host.clients(), 1);
        req.reply(Ok(json!("pong")));
        assert_eq!(th.join().unwrap().unwrap(), json!("pong"));

        let bad = json!({"pid": 0, "port": host.port, "token": "違う"});
        assert!(Client::connect_to(Kind::Video, &bad).is_err());
        host.set_enabled(false);
        assert!(Client::connect_to(Kind::Video, &info).is_err());
    }

    /// 終わった画面の残りのファイルは、一覧に出さずに消す。動いているもの・読めないものには触らない
    #[test]
    fn ended_editors_are_not_listed() {
        let d = std::env::temp_dir().join(format!("ltv-link-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let put = |name: &str, pid: u32, at: u64| std::fs::write(d.join(name), json!({"pid": pid, "port": 1, "token": "", "title": name, "active_at": at}).to_string()).unwrap();
        let (me, now) = (std::process::id(), now_ms());
        let mut child = if cfg!(windows) { std::process::Command::new("cmd").args(["/c", "exit"]).spawn() } else { std::process::Command::new("true").spawn() }.unwrap();
        child.wait().unwrap();
        let done = child.id();
        put(&format!("{me}.json"), me, now);
        // 動いているが、普通の権限では調べられないもの（Windows の System、Linux・macOS の最初のプロセス）
        let system = if cfg!(windows) { 4 } else { 1 };
        put(&format!("{system}.json"), system, now - 1);
        put(&format!("{done}.json"), done, now);
        put("4294967280.json", 4_294_967_280, now); // ない番号
        put("other.json", 4_294_967_280, now); // 名前が番号と違うものは、出さないが消さない
        std::fs::write(d.join("broken.json"), "{").unwrap();
        let names = || {
            let mut v: Vec<String> = std::fs::read_dir(&d).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
            v.sort();
            v
        };
        let pids: Vec<u64> = running_in(&d).iter().map(|i| i["pid"].as_u64().unwrap()).collect();
        assert_eq!(pids, [me as u64, system as u64]);
        let mut left = vec![format!("{me}.json"), format!("{system}.json"), "broken.json".into(), "other.json".into()];
        left.sort();
        assert_eq!(names(), left);
        // 同じ番号でも、ファイルを書いたあとに始まったプロセスは別のもの
        put(&format!("{me}.json"), me, 1000);
        assert_eq!(running_in(&d).len(), 1);
        assert!(!d.join(format!("{me}.json")).exists());
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// 時間切れになった要求は、あとから画面に届かない (やり直した分と 2 回実行しない)。取り出したあとなら、長くかかっても結果を返す
    #[test]
    fn timed_out_requests_do_not_run_later() {
        let mut host = Host::start_with(Kind::Video, || {}, Duration::from_millis(100)).unwrap();
        host.set_enabled(true);
        let info = json!({"pid": 0, "port": host.port, "token": host.token});
        let mut c = Client::connect_to(Kind::Video, &info).unwrap();
        assert!(c.call("edit", &json!({"n": 1})).unwrap_err().to_string().contains("実行していません"));
        assert!(host.try_recv().is_none(), "時間切れの要求が残っています");
        let th = std::thread::spawn(move || (c.call("edit", &json!({"n": 2})), c));
        let req = loop {
            if let Some(r) = host.try_recv() {
                break r;
            }
            std::thread::sleep(Duration::from_millis(2));
        };
        assert_eq!(req.args["n"], 2);
        std::thread::sleep(Duration::from_millis(250));
        req.reply(Ok(json!("done")));
        let (r, mut c) = th.join().unwrap();
        assert_eq!(r.unwrap(), json!("done"));
        // 受け付けない設定に変えたあとは、届いていたものも実行しない
        let th = std::thread::spawn(move || c.call("edit", &json!({"n": 3})));
        std::thread::sleep(Duration::from_millis(30));
        host.set_enabled(false);
        assert!(host.try_recv().is_none());
        assert!(th.join().unwrap().is_err());
    }
}
