//! ファイルの有無と更新日時を覚えておく（画面を描くたびに OS に問い合わせない）。
//!
//! - 確かめるのは、ドライブ（共有フォルダは「\\サーバー\共有」）ごとの別スレッド。つながらない共有フォルダがあっても、画面と
//!   ほかのドライブのファイルを待たせない
//! - 初めて聞かれたファイルは少しだけ（`FIRST_WAIT`）待つ。それまでに分からなければ「ある」とみなして進み、分かったところで
//!   画面に描き直しを頼む。待っても分からなかったドライブは、応答するまで待たない
//! - 覚えたものは数秒ごとと、`invalidate` のあとに聞かれたときに確かめ直す。その間は前の答えを返す
//! - しばらく聞かれなくなったファイルは忘れる

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

/// 確かめ直す間隔
const RECHECK: Duration = Duration::from_secs(3);
/// 続けて `invalidate` されても（ドラッグ中など）、確かめ直すのはこの間隔まで
const RECHECK_MIN: Duration = Duration::from_millis(500);
/// これだけ聞かれなければ忘れる
const FORGET: Duration = Duration::from_secs(60);
/// 初めて聞かれたファイルを待つ長さ（試験では、込み合っていても答えが決まるまで待つ）
const FIRST_WAIT: Duration = if cfg!(test) { Duration::from_secs(20) } else { Duration::from_millis(100) };

#[derive(Clone, Copy, PartialEq)]
struct Stat {
    exists: bool,
    modified: Option<SystemTime>,
}

/// まだ分からないとき: ある（見つからないと決めつけて「見つかりません」と出さない）
const UNKNOWN: Stat = Stat { exists: true, modified: None };

struct Entry {
    stat: Stat,
    /// 確かめたことがある
    known: bool,
    /// 次に聞かれたら確かめ直す
    stale: bool,
    /// 確かめるように頼んである
    pending: bool,
    /// 確かめた時刻
    checked: Instant,
    used: Instant,
}

/// ドライブごとの確かめるスレッド
struct Worker {
    jobs: Sender<PathBuf>,
    /// 応答が遅い（応答するまで、初めてのファイルも待たない）
    slow: bool,
}

#[derive(Default)]
struct Cache {
    map: HashMap<PathBuf, Entry>,
    workers: HashMap<String, Worker>,
    waker: Option<Box<dyn Fn() + Send + Sync>>,
    started: bool,
}

fn cache() -> &'static (Mutex<Cache>, Condvar) {
    static C: OnceLock<(Mutex<Cache>, Condvar)> = OnceLock::new();
    C.get_or_init(Default::default)
}

fn lock() -> std::sync::MutexGuard<'static, Cache> {
    cache().0.lock().unwrap_or_else(|e| e.into_inner())
}

fn stat(p: &Path) -> Stat {
    match std::fs::metadata(p) {
        Ok(m) => Stat { exists: true, modified: m.modified().ok() },
        Err(_) => Stat { exists: false, modified: None },
    }
}

/// ファイルのあるドライブ（か共有フォルダ）の名前。相対のパスは空。Linux・macOS は、外のドライブや共有フォルダをつなぐ、決まりの場所
/// （`/mnt/名前`・`/Volumes/名前`・`/media/人/名前`・`/run/media/人/名前`）ごと。ほかは空
fn root_of(p: &Path) -> String {
    if let Some(Component::Prefix(x)) = p.components().next() {
        return x.as_os_str().to_string_lossy().to_lowercase();
    }
    let parts: Vec<&str> = p.components().filter_map(|c| c.as_os_str().to_str()).collect();
    let deep = match parts[..] {
        ["/", "mnt" | "Volumes", _, ..] => 3,
        ["/", "media", _, _, ..] => 4,
        ["/", "run", "media", _, _, ..] => 5,
        _ => return String::new(),
    };
    parts[1..deep].join("/")
}

impl Cache {
    /// `p` を確かめるように頼む（もう頼んであれば何もしない）
    fn request(&mut self, p: &Path) {
        let Some(e) = self.map.get_mut(p) else { return };
        if e.pending {
            return;
        }
        e.pending = true;
        let w = self.workers.entry(root_of(p)).or_insert_with_key(|root| {
            let (tx, rx) = channel();
            let root = root.clone();
            std::thread::Builder::new().name("file check".into()).spawn(move || work(root, rx)).ok();
            Worker { jobs: tx, slow: false }
        });
        if w.jobs.send(p.to_path_buf()).is_err() {
            e.pending = false;
        }
    }
}

/// ドライブ `root` のファイルを順に確かめる
fn work(root: String, jobs: Receiver<PathBuf>) {
    for p in jobs {
        let began = Instant::now();
        // 鍵を持たずに（遅いドライブで画面を待たせない）
        let s = stat(&p);
        let took = began.elapsed();
        let mut c = lock();
        if let Some(w) = c.workers.get_mut(&root) {
            w.slow = took >= FIRST_WAIT;
        }
        let mut changed = false;
        if let Some(e) = c.map.get_mut(&p) {
            changed = e.stat != s;
            *e = Entry { stat: s, known: true, stale: false, pending: false, checked: Instant::now(), used: e.used };
        }
        cache().1.notify_all();
        if changed {
            CHANGES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            if let Some(w) = &c.waker {
                w();
            }
        }
    }
}

fn lookup(p: &Path) -> Stat {
    let mut c = lock();
    if !c.started {
        c.started = true;
        std::thread::Builder::new().name("file recheck".into()).spawn(recheck_loop).ok();
    }
    if let Some(e) = c.map.get_mut(p) {
        e.used = Instant::now();
        let (stat, stale) = (e.stat, e.stale && e.checked.elapsed() >= RECHECK_MIN);
        if stale {
            c.request(p);
        }
        return stat;
    }
    c.map.insert(p.to_path_buf(), Entry { stat: UNKNOWN, known: false, stale: false, pending: false, checked: Instant::now(), used: Instant::now() });
    c.request(p);
    let root = root_of(p);
    if c.workers.get(&root).is_some_and(|w| w.slow) {
        return UNKNOWN;
    }
    let (mut c, timeout) = cache().1.wait_timeout_while(c, FIRST_WAIT, |c| c.map.get(p).is_some_and(|e| !e.known)).unwrap_or_else(|e| e.into_inner());
    if timeout.timed_out() {
        if let Some(w) = c.workers.get_mut(&root) {
            w.slow = true;
        }
    }
    c.map.get(p).map_or(UNKNOWN, |e| e.stat)
}

/// ファイル（フォルダ）があるか。まだ分からなければ「ある」（分かったら描き直しを頼む）
pub fn exists(p: impl AsRef<Path>) -> bool {
    lookup(p.as_ref()).exists
}

/// ファイルがあると分かっているか。まだ分からなければ false（`exists` は true）
pub fn found(p: impl AsRef<Path>) -> bool {
    let p = p.as_ref();
    lookup(p).exists && lock().map.get(p).is_some_and(|e| e.known)
}

/// 更新日時（ファイルがなければ・まだ分からなければ None）
pub fn modified(p: impl AsRef<Path>) -> Option<SystemTime> {
    lookup(p.as_ref()).modified
}

/// 確かめ直して変わったものがあった回数（増えたら、ファイルの有無から決めて覚えたものを決め直す）
static CHANGES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub fn changes() -> u64 {
    CHANGES.load(std::sync::atomic::Ordering::Relaxed)
}

/// 覚えたものを古いことにする（次に聞かれたときに裏で確かめ直す。それまでは前の答えを返す）。
/// プロジェクトを変えたとき（素材・プロキシの登録が変わりうる）に呼ぶ
pub fn invalidate() {
    for e in lock().map.values_mut() {
        e.stale = true;
    }
}

/// 確かめ直して変わっていたときに呼ぶもの（画面の描き直し）
pub fn set_waker(w: impl Fn() + Send + Sync + 'static) {
    lock().waker = Some(Box::new(w));
}

fn recheck_loop() {
    loop {
        std::thread::sleep(RECHECK);
        let mut c = lock();
        // 頼んである途中のものは、答えが来るまで残す
        c.map.retain(|_, e| e.pending || e.used.elapsed() < FORGET);
        let paths: Vec<PathBuf> = c.map.keys().cloned().collect();
        for p in paths {
            c.request(&p);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 覚えている間と、古いことにした直後は前の答え。裏で確かめ直したら今の答え
    #[test]
    fn remembers_and_rechecks() {
        let dir = std::env::temp_dir().join(format!("ltv-file-check-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("a.txt");
        assert!(!exists(&f));
        std::fs::write(&f, "x").unwrap();
        invalidate();
        let began = Instant::now();
        while !exists(&f) {
            assert!(began.elapsed() < Duration::from_secs(30), "確かめ直していない");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(modified(&f).is_some());
        std::fs::remove_file(&f).unwrap();
        let _ = std::fs::remove_dir(&dir);
    }

    /// ドライブ・共有フォルダごとに分ける
    #[test]
    fn roots() {
        let of = |p: &str| root_of(Path::new(p));
        if cfg!(windows) {
            assert_eq!((of(r"C:\a\b.mp4"), of(r"\\NAS\share\b.mp4")), ("c:".into(), r"\\nas\share".into()));
        } else {
            assert_eq!((of("/home/a/b.mp4"), of("/mnt/nas/a/b.mp4"), of("/media/a/usb/b.mp4")), ("".into(), "mnt/nas".into(), "media/a/usb".into()));
            assert_eq!((of("/run/media/a/usb/b.mp4"), of("/Volumes/USB/b.mp4")), ("run/media/a/usb".into(), "Volumes/USB".into()));
        }
        assert_eq!(of("b.mp4"), "");
    }
}
