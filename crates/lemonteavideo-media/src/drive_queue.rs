//! 素材を最後まで読む処理（波形・音声での同期・ラウドネスの測定・文字起こし）の、ドライブごとの順番待ち。
//!
//! HDD は複数のファイルを同時に読むとヘッドが行き来して、1 つずつ順に読むより何倍も遅くなる
//! （8K の元素材 4 本の音声を同時に読むと、順に読むより 3〜5 倍遅かった）。
//! そこで、同じドライブ（物理ディスク）のファイルは順番に読む。SSD（シークの遅れがないドライブ）は今までどおり同時に読む。
//! 読み方は `bulk_io::open_scan` が決める:
//! - 8K の元素材のように、読むもの（音声）がファイルのごく一部なら、ファイルごとに 1 つずつ（[`wait_turn`]。読み終えるまで持つ）
//! - プロキシや音声ファイルのように、ほぼ全部を読むなら、デコードは同時に進め、ディスクからは大きな塊ごとに順番に読む
//!   （[`wait_turn_for`]。デコードが律速なので、ファイルごとに 1 つずつにすると遅くなった）
//!
//! 再生・サムネイル・書き出しなど、すぐ要る / 同時に読むしかない処理と、プロキシの作成・手ブレ補正の解析
//! （デコードが律速で長く続くので、ドライブを独占するとほかの解析が長く待たされる）は順番待ちに入れない。

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// 読み方の設定（環境設定。全機能共通の設定ファイルの "read_mode"）
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ReadMode {
    /// HDD（とドライブの種類が分からないもの）は順番に、SSD は同時に
    #[default]
    Auto,
    /// ドライブの種類によらず、同じドライブのファイルは順番に
    OneAtATime,
    /// 常に同時に（以前の動き）
    Parallel,
}

impl ReadMode {
    pub const ALL: [ReadMode; 3] = [ReadMode::Auto, ReadMode::OneAtATime, ReadMode::Parallel];

    /// 設定ファイルに保存する名前
    pub fn as_str(self) -> &'static str {
        match self {
            ReadMode::Auto => "auto",
            ReadMode::OneAtATime => "one_at_a_time",
            ReadMode::Parallel => "parallel",
        }
    }

    pub fn from_str(s: &str) -> ReadMode {
        ReadMode::ALL
            .into_iter()
            .find(|m| m.as_str() == s)
            .unwrap_or_default()
    }

    /// 画面の表示
    pub fn label(self) -> &'static str {
        match self {
            ReadMode::Auto => tr!("自動 (HDD は順番に、SSD は同時に)"),
            ReadMode::OneAtATime => tr!("同じドライブのファイルは常に順番に"),
            ReadMode::Parallel => tr!("常に同時に"),
        }
    }
}

/// 今の設定（UNSET ならまだ設定ファイルを読んでいない）
static MODE: AtomicU8 = AtomicU8::new(UNSET);
const UNSET: u8 = u8::MAX;

/// 設定を変える（環境設定を変えたとき。保存は呼ぶ側で）
pub fn set_mode(m: ReadMode) {
    MODE.store(m as u8, Ordering::Relaxed);
}

/// 今の設定。最初に呼ばれたときに設定ファイル（全機能共通）の "read_mode" を読む
pub fn mode() -> ReadMode {
    let v = MODE.load(Ordering::Relaxed);
    if v != UNSET {
        return ReadMode::ALL[v as usize % 3];
    }
    let m = saved_mode();
    let _ = MODE.compare_exchange(UNSET, m as u8, Ordering::Relaxed, Ordering::Relaxed);
    ReadMode::ALL[MODE.load(Ordering::Relaxed) as usize % 3]
}

/// 設定ファイルに保存してある設定（なければ自動）
pub fn saved_mode() -> ReadMode {
    (|| {
        let s = std::fs::read_to_string(crate::ffmpeg_exe::settings_file()?).ok()?;
        let v: serde_json::Value = serde_json::from_str(&s).ok()?;
        Some(ReadMode::from_str(v.get("read_mode")?.as_str()?))
    })()
    .unwrap_or_default()
}

/// ファイルを読む処理の並び。`Serial(ドライブ)` は同じドライブの中で 1 つずつ、`Parallel` は待たずに読める
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Lane {
    Serial(String),
    Parallel,
}

/// ドライブ: 見分ける名前と、シークの遅れがあるか（HDD なら Some(true)、分からなければ None）
#[derive(Clone, Debug)]
struct Drive {
    key: String,
    seek_penalty: Option<bool>,
    /// ネットワークのドライブ
    remote: bool,
}

/// `path` を読む処理の並び（今の設定で）
pub fn lane(path: &Path) -> Lane {
    let m = mode();
    if m == ReadMode::Parallel {
        return Lane::Parallel;
    }
    let d = drive_of(path);
    // 自動: 種類が分からないドライブ（ネットワークなど）も、順に読む方が安全なので 1 つずつ
    if m == ReadMode::Auto && d.seek_penalty == Some(false) {
        Lane::Parallel
    } else {
        Lane::Serial(d.key)
    }
}

/// `path` のドライブが HDD か（分からなければ None）。画面の表示用
pub fn is_hdd(path: &Path) -> Option<bool> {
    drive_of(path).seek_penalty
}

/// `path` が、手元の HDD にあるか。種類の分からない USB などのドライブは HDD とみなし、ネットワークのドライブは含めない
/// (大きなファイルの写し方を決めるため。回線のほうが遅いことが多いので、HDD 向けの写し方は合わない)
pub fn on_hdd(path: &Path) -> bool {
    let d = drive_of(path);
    d.seek_penalty != Some(false) && !d.remote
}

/// 2 つの場所が同じ HDD にあって、一方を読みながらもう一方に書くとヘッドが行き来するか。「読み方」の設定にはよらない
pub fn same_hdd(a: &Path, b: &Path) -> bool {
    on_hdd(a) && drive_of(a).key == drive_of(b).key
}

fn drive_of(path: &Path) -> Drive {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, Drive>>> = OnceLock::new();
    // 名前だけのファイル (「out.mov」) の親のフォルダは空になる。今いるフォルダのこと
    let path = if path.as_os_str().is_empty() { Path::new(".") } else { path };
    let root = sys::volume_root(path).unwrap_or_else(|| fallback_root(path));
    let cache = CACHE.get_or_init(Default::default);
    if let Some(d) = cache.lock().unwrap().get(&root) {
        return d.clone();
    }
    let d = sys::query(&root).unwrap_or_else(|| Drive {
        key: root.to_string_lossy().to_lowercase(),
        seek_penalty: None,
        remote: true,
    });
    cache.lock().unwrap().insert(root, d.clone());
    d
}

/// ボリュームが分からないとき: パスの先頭（ドライブ名か共有名）
fn fallback_root(path: &Path) -> PathBuf {
    path.components()
        .next()
        .map(|c| PathBuf::from(c.as_os_str()))
        .unwrap_or_default()
}

// ---- 順番待ち ----

#[derive(Default)]
struct Slot {
    busy: bool,
    queue: VecDeque<u64>,
}

#[derive(Default)]
struct Queues {
    next_id: u64,
    slots: HashMap<String, Slot>,
}

fn queues() -> &'static (Mutex<Queues>, Condvar) {
    static Q: OnceLock<(Mutex<Queues>, Condvar)> = OnceLock::new();
    Q.get_or_init(Default::default)
}

thread_local! {
    /// このスレッドが持っているドライブ（同じスレッドで重ねて待つと止まってしまうので、持っていればそのまま通す）
    static HELD: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// 読む順番。持っている間はそのドライブを使う。捨てると次の処理へ
#[must_use = "Turn を持っている間だけ順番が続く"]
pub struct Turn {
    key: Option<String>,
    /// 取ったスレッドで捨てる（スレッドごとの HELD と合わせるため、ほかのスレッドへ渡せない）
    _not_send: std::marker::PhantomData<*const ()>,
}

impl Turn {
    fn new(key: Option<String>) -> Turn {
        Turn { key, _not_send: std::marker::PhantomData }
    }

    /// 順番を持たない（待たずに読む）
    pub fn none() -> Turn {
        Turn::new(None)
    }

    /// 待たずに通った（同時に読めるドライブ・このスレッドが既に持っている・待ちきれなかった）
    pub fn is_free(&self) -> bool {
        self.key.is_none()
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        let Some(k) = &self.key else { return };
        let (m, cv) = queues();
        if let Some(s) = m.lock().unwrap().slots.get_mut(k) {
            s.busy = false;
        }
        HELD.with(|h| h.borrow_mut().retain(|x| x != k));
        cv.notify_all();
    }
}

/// `path` を読む順番を待つ（来た順）。`keep_waiting` は待っている間ときどき呼ぶ。false を返すとやめて None
pub fn wait_turn(path: &Path, keep_waiting: &mut dyn FnMut() -> bool) -> Option<Turn> {
    match lane(path) {
        Lane::Serial(k) => wait_serial(k, keep_waiting),
        Lane::Parallel => Some(Turn::new(None)),
    }
}

fn wait_serial(k: String, keep_waiting: &mut dyn FnMut() -> bool) -> Option<Turn> {
    if HELD.with(|h| h.borrow().contains(&k)) {
        return Some(Turn::new(None));
    }
    // 別のドライブの順番を持ったまま待つときは、待つ時間を限る。逆の順に持つスレッドがあると、互いに待って止まるため。
    // 待ちきれなければ順番なしで読む（遅くなることはあっても止まらない）
    let deadline = HELD.with(|h| !h.borrow().is_empty()).then(|| Instant::now() + HOLDING_WAIT);
    if wait_key(&k, deadline, keep_waiting) {
        HELD.with(|h| h.borrow_mut().push(k.clone()));
        return Some(Turn::new(Some(k)));
    }
    (deadline.is_some() && keep_waiting()).then(|| Turn::new(None))
}

/// 別のドライブの順番を持ったまま、次のドライブの順番を待つ長さ
const HOLDING_WAIT: Duration = Duration::from_secs(3);

/// 少しだけ読むとき用: 順番を最大 `max` だけ待つ。待ちきれなければ順番なしで通す（`Turn::is_free`）
pub fn wait_turn_for(path: &Path, max: Duration) -> Turn {
    match lane(path) {
        Lane::Serial(k) => wait_serial_for(k, max),
        Lane::Parallel => Turn::new(None),
    }
}

fn wait_serial_for(k: String, max: Duration) -> Turn {
    if HELD.with(|h| h.borrow().contains(&k)) {
        return Turn::new(None);
    }
    if wait_key(&k, Some(Instant::now() + max), &mut || true) {
        HELD.with(|h| h.borrow_mut().push(k.clone()));
        Turn::new(Some(k))
    } else {
        Turn::new(None)
    }
}

/// `key` のドライブが空くまで待って取る（来た順）。やめた・時間切れなら false
fn wait_key(key: &str, deadline: Option<Instant>, keep_waiting: &mut dyn FnMut() -> bool) -> bool {
    let (m, cv) = queues();
    let id = {
        let mut q = m.lock().unwrap();
        let id = q.next_id;
        q.next_id += 1;
        q.slots.entry(key.to_string()).or_default().queue.push_back(id);
        id
    };
    loop {
        {
            let mut q = m.lock().unwrap();
            let s = q.slots.get_mut(key).unwrap();
            if !s.busy && s.queue.front() == Some(&id) {
                s.queue.pop_front();
                s.busy = true;
                return true;
            }
            // 中止に気づけるよう、ときどき起きる
            let wait = deadline.map_or(Duration::from_millis(100), |d| d.saturating_duration_since(Instant::now()).min(Duration::from_millis(100)));
            let mut q = cv.wait_timeout(q, wait).unwrap().0;
            let s = q.slots.get_mut(key).unwrap();
            if !s.busy && s.queue.front() == Some(&id) {
                s.queue.pop_front();
                s.busy = true;
                return true;
            }
        }
        // 錠を外してから呼ぶ（呼んだ先で別の錠を取ってもよいように）
        let timed_out = deadline.is_some_and(|d| Instant::now() >= d);
        if timed_out || !keep_waiting() {
            m.lock().unwrap().slots.get_mut(key).unwrap().queue.retain(|&x| x != id);
            cv.notify_all();
            return false;
        }
    }
}

/// `path` のドライブで、順番を待っている処理か使っている処理があるか
pub fn busy(path: &Path) -> bool {
    match lane(path) {
        Lane::Serial(k) => busy_key(&k),
        Lane::Parallel => false,
    }
}

fn busy_key(k: &str) -> bool {
    let (m, _) = queues();
    m.lock().unwrap().slots.get(k).is_some_and(|s| s.busy || !s.queue.is_empty())
}

// ---- ドライブの種類の判定（Windows） ----

#[cfg(windows)]
mod sys {
    use super::Drive;
    use std::ffi::c_void;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::path::{Path, PathBuf};

    type Handle = *mut c_void;
    const INVALID_HANDLE_VALUE: Handle = -1isize as Handle;
    const FILE_SHARE_READ: u32 = 1;
    const FILE_SHARE_WRITE: u32 = 2;
    const OPEN_EXISTING: u32 = 3;
    const IOCTL_STORAGE_QUERY_PROPERTY: u32 = 0x002D_1400;
    const IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS: u32 = 0x0056_0000;
    const STORAGE_DEVICE_SEEK_PENALTY_PROPERTY: u32 = 7;

    #[repr(C)]
    struct StoragePropertyQuery {
        property_id: u32,
        query_type: u32,
        additional: [u8; 4],
    }

    #[repr(C)]
    #[derive(Default)]
    struct SeekPenaltyDescriptor {
        version: u32,
        size: u32,
        incurs_seek_penalty: u8,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetVolumePathNameW(file: *const u16, out: *mut u16, len: u32) -> i32;
        fn GetVolumeNameForVolumeMountPointW(mount: *const u16, out: *mut u16, len: u32) -> i32;
        fn CreateFileW(
            name: *const u16,
            access: u32,
            share: u32,
            sa: *mut c_void,
            disp: u32,
            flags: u32,
            tmpl: Handle,
        ) -> Handle;
        fn DeviceIoControl(
            h: Handle,
            code: u32,
            inb: *const c_void,
            inlen: u32,
            outb: *mut c_void,
            outlen: u32,
            ret: *mut u32,
            ov: *mut c_void,
        ) -> i32;
        fn CloseHandle(h: Handle) -> i32;
    }

    fn wide(s: &std::ffi::OsStr) -> Vec<u16> {
        s.encode_wide().chain(std::iter::once(0)).collect()
    }

    fn from_wide(b: &[u16]) -> PathBuf {
        let n = b.iter().position(|&c| c == 0).unwrap_or(b.len());
        PathBuf::from(std::ffi::OsString::from_wide(&b[..n]))
    }

    /// ファイルのあるボリュームの根（"M:\" やマウントポイント）
    pub fn volume_root(path: &Path) -> Option<PathBuf> {
        let abs = std::path::absolute(path).ok()?;
        let w = wide(abs.as_os_str());
        let mut out = vec![0u16; 1024];
        // SAFETY: どちらも NUL 終端のバッファで、長さは out の長さ
        (unsafe { GetVolumePathNameW(w.as_ptr(), out.as_mut_ptr(), out.len() as u32) } != 0)
            .then(|| from_wide(&out))
    }

    /// ボリュームの物理ディスクの番号とシークの遅れ
    pub fn query(root: &Path) -> Option<Drive> {
        // ボリュームの GUID 名（"\\?\Volume{...}\"）。末尾の "\" を外すとボリュームそのものを開ける
        let mut vol = vec![0u16; 64];
        let rw = wide(root.as_os_str());
        // SAFETY: 入力は NUL 終端、出力は vol の長さ
        let ok = unsafe {
            GetVolumeNameForVolumeMountPointW(rw.as_ptr(), vol.as_mut_ptr(), vol.len() as u32)
        } != 0;
        if !ok {
            return None; // ネットワークなど
        }
        let mut name = from_wide(&vol).into_os_string().into_string().ok()?;
        if name.ends_with('\\') {
            name.pop();
        }
        let nw = wide(std::ffi::OsStr::new(&name));
        // アクセス権なし（0）で開けば、管理者でなくても問い合わせられる
        // SAFETY: 名前は NUL 終端。返った値は INVALID_HANDLE_VALUE か有効なハンドル
        let h = unsafe {
            CreateFileW(
                nw.as_ptr(),
                0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                std::ptr::null_mut(),
                OPEN_EXISTING,
                0,
                std::ptr::null_mut(),
            )
        };
        if h == INVALID_HANDLE_VALUE || h.is_null() {
            return Some(Drive {
                key: name.to_lowercase(),
                seek_penalty: None,
                remote: false,
            });
        }
        let mut ret = 0u32;
        // 物理ディスクの番号（同じディスクの別のボリュームを同じ順番待ちにするため）
        let mut ext = [0u64; 1 + 3 * 8];
        // SAFETY: 出力は ext の大きさ（8 バイト境界）。h は有効
        let disks: Vec<u32> = if unsafe {
            DeviceIoControl(
                h,
                IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS,
                std::ptr::null(),
                0,
                ext.as_mut_ptr().cast(),
                size_of_val(&ext) as u32,
                &mut ret,
                std::ptr::null_mut(),
            )
        } != 0
        {
            // VOLUME_DISK_EXTENTS: u32 の個数（8 バイトに揃える）、続いて { u32 ディスク番号（+ 4 バイト）, i64 開始, i64 長さ }
            let n = (ext[0] as u32).min(8) as usize;
            (0..n).map(|i| ext[1 + 3 * i] as u32).collect()
        } else {
            Vec::new()
        };
        let q = StoragePropertyQuery {
            property_id: STORAGE_DEVICE_SEEK_PENALTY_PROPERTY,
            query_type: 0,
            additional: [0; 4],
        };
        let mut d = SeekPenaltyDescriptor::default();
        // SAFETY: 入出力とも構造体の大きさを渡す
        let ok = unsafe {
            DeviceIoControl(
                h,
                IOCTL_STORAGE_QUERY_PROPERTY,
                (&q as *const StoragePropertyQuery).cast(),
                size_of::<StoragePropertyQuery>() as u32,
                (&mut d as *mut SeekPenaltyDescriptor).cast(),
                size_of::<SeekPenaltyDescriptor>() as u32,
                &mut ret,
                std::ptr::null_mut(),
            )
        } != 0;
        let seek_penalty = (ok && ret >= 9).then_some(d.incurs_seek_penalty != 0);
        // SAFETY: 開いたハンドルを閉じる
        unsafe { CloseHandle(h) };
        let key = if disks.is_empty() {
            name.to_lowercase()
        } else {
            format!(
                "disk{}",
                disks
                    .iter()
                    .map(|d| d.to_string())
                    .collect::<Vec<_>>()
                    .join("+")
            )
        };
        Some(Drive { key, seek_penalty, remote: false })
    }
}

#[cfg(not(windows))]
mod sys {
    use super::Drive;
    use std::path::{Path, PathBuf};
    pub fn volume_root(_: &Path) -> Option<PathBuf> {
        None
    }
    pub fn query(_: &Path) -> Option<Drive> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::AtomicUsize;

    /// 同じ HDD かは、物理ディスクと種類で決める（この PC の実際のドライブで: SSD とネットワークの場所は同時に進める）
    #[cfg(windows)]
    #[test]
    fn same_hdd_needs_one_disk_with_a_head() {
        let tmp = std::env::temp_dir();
        assert_eq!(same_hdd(&tmp, &tmp.join("ないフォルダ").join("a.zip")), is_hdd(&tmp) != Some(false));
        for d in ('C'..='Z').map(|c| PathBuf::from(format!("{c}:\\"))).filter(|d| d.is_dir() && !drive_of(d).remote) {
            println!("{}: HDD {:?} ({})、中で写すとき交互 {}、一時フォルダへは {}", d.display(), is_hdd(&d), drive_of(&d).key, same_hdd(&d, &d.join("a")), same_hdd(&d, &tmp));
            assert_eq!(same_hdd(&d, &d.join("a")), is_hdd(&d) != Some(false));
        }
        // 名前だけのファイルの親は、今いるフォルダ
        let here = std::env::current_dir().unwrap();
        assert_eq!((on_hdd(Path::new("")), same_hdd(Path::new("a.mov"), Path::new("a.mov").parent().unwrap())), (on_hdd(&here), on_hdd(&here)));
        assert_eq!(drive_of(Path::new("")).key, drive_of(&here).key);
        let share = Path::new(r"\\localhost\ない共有\a.mov");
        assert!(!same_hdd(share, share) && !same_hdd(share, &tmp));
    }

    #[test]
    fn one_at_a_time_on_same_drive() {
        // 専用の鍵で確かめる（実際のドライブの鍵だと、同時に走るほかの試験の読み込みが混ざる）
        let key = |k: &str| format!("test-one-at-a-time-{k}");
        let inside = Arc::new(AtomicUsize::new(0));
        let max = Arc::new(AtomicUsize::new(0));
        let hs: Vec<_> = (0..4)
            .map(|_| {
                let (p, inside, max) = (key("a"), inside.clone(), max.clone());
                std::thread::spawn(move || {
                    let t = wait_serial(p.clone(), &mut || true).unwrap();
                    assert!(!t.is_free());
                    // 同じスレッドで重ねて待っても止まらない
                    assert!(wait_serial(p.clone(), &mut || true).unwrap().is_free());
                    assert!(wait_serial_for(p.clone(), Duration::from_secs(5)).is_free());
                    let n = inside.fetch_add(1, Ordering::SeqCst) + 1;
                    max.fetch_max(n, Ordering::SeqCst);
                    std::thread::sleep(Duration::from_millis(30));
                    inside.fetch_sub(1, Ordering::SeqCst);
                })
            })
            .collect();
        for h in hs {
            h.join().unwrap();
        }
        assert_eq!(max.load(Ordering::SeqCst), 1);
        // 使っている間は、ほかのスレッドは待ちきれずに通るか、やめられる
        let p = key("b");
        let t = wait_serial(p.clone(), &mut || true).unwrap();
        let p2 = p.clone();
        let other = std::thread::spawn(move || (wait_serial_for(p2.clone(), Duration::from_millis(150)).is_free(), wait_serial(p2.clone(), &mut || false).is_none()));
        assert_eq!(other.join().unwrap(), (true, true));
        assert!(busy_key(&p));
        drop(t);
        assert!(!busy_key(&p));
        // 空けば待っていた処理が取れる
        let t = wait_serial(p.clone(), &mut || true).unwrap();
        let p2 = p.clone();
        let other = std::thread::spawn(move || !wait_serial_for(p2.clone(), Duration::from_secs(5)).is_free());
        std::thread::sleep(Duration::from_millis(50));
        drop(t);
        assert!(other.join().unwrap());
    }
    /// 2 つのスレッドが逆の順に 2 つのドライブを待っても、止まったままにならない
    #[test]
    fn opposite_order_does_not_deadlock() {
        let gate = Arc::new(std::sync::Barrier::new(2));
        let hs: Vec<_> = [("test-dead-a", "test-dead-b"), ("test-dead-b", "test-dead-a")]
            .into_iter()
            .map(|(a, b)| {
                let gate = gate.clone();
                std::thread::spawn(move || {
                    let _first = wait_serial(a.into(), &mut || true).unwrap();
                    gate.wait();
                    let t0 = Instant::now();
                    assert!(wait_serial(b.into(), &mut || true).is_some());
                    t0.elapsed()
                })
            })
            .collect();
        for h in hs {
            assert!(h.join().unwrap() < HOLDING_WAIT + Duration::from_secs(3));
        }
    }
}
