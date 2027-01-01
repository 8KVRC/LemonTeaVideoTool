//! クラッシュレポート: 落ちたとき (と、プログラムの不具合でパニックしたとき) に、バグ報告に添える文字のファイルを書く。
//!
//! - パニック (Rust の不具合): `std::panic::set_hook`。場所・メッセージ・スレッド・呼び出しの流れ (バックトレース)
//! - 落ちた (FFmpeg・GPU のドライバー・プラグインなど、Rust の外で起きた例外): Windows は `SetUnhandledExceptionFilter`。
//!   例外の種類・起きた番地とその DLL・呼び出しの流れ (DLL と、その中の位置)。Linux と macOS はシグナル (`unix`)
//!
//! どちらにも、動いている所 (OS の版・組み立てた対象・CPU・メモリ。`platform`) を書く。
//!
//! 置き場所は `%LOCALAPPDATA%\lemonteavideo\crash\crash-<日時>-<exe>-<プロセス ID>.txt`
//! (試験では環境変数 `LEMONTEAVIDEO_CRASH_DIR`)。動画編集は次に起動したとき、新しいレポートがあれば知らせる (`unseen`)。
//! 中にはプロジェクトや素材のパス (ユーザー名を含む) が入ることがあるので、渡す前に見てもらう。
//! 試験用: 環境変数 `LEMONTEAVIDEO_CRASH_TEST` = `panic` / `access` / `abort` / `sent` (Windows のほかだけ) で、`install` の直後にわざと落とす

use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

/// 起動時に決めた情報 (機能の名前・OS・CPU)。落ちたあとは、読めるものが減るので先に読んでおく
struct Info {
    app: String,
    os: String,
    cpu: String,
}

static INFO: OnceLock<Info> = OnceLock::new();
/// 状況 (画面の描画の GPU・開いているプロジェクトなど)。落ちたときに書く
static CONTEXT: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());
/// レポートを書いているスレッド (`this_thread`)。0 はまだ、`DONE` は書き終わった (パニックのほかは、1 つのプロセスで 1 つだけ書く)
static WRITER: AtomicUsize = AtomicUsize::new(0);
const DONE: usize = usize::MAX;
/// 書き終わるのを待つ・書いている途中で固まったら終わらせる、までの秒
const LIMIT: u32 = 10;

/// レポートの置き場所
pub fn dir() -> Option<PathBuf> {
    if let Some(d) = std::env::var_os("LEMONTEAVIDEO_CRASH_DIR") {
        return Some(PathBuf::from(d));
    }
    lemonteavideo_core::dirs::local().map(|d| d.join("lemonteavideo").join("crash"))
}

/// パニックと例外の記録を始める。`app` は機能の名前 (「動画編集」など)。各 exe の main の最初に呼ぶ
pub fn install(app: &str) {
    let _ = INFO.set(Info { app: app.to_string(), os: crate::platform::os(), cpu: crate::platform::cpu() });
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |p| {
        let msg = p.payload().downcast_ref::<&str>().map(|s| s.to_string()).or_else(|| p.payload().downcast_ref::<String>().cloned()).unwrap_or_else(|| "(文字でないパニック)".into());
        let at = p.location().map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column())).unwrap_or_default();
        let bt = std::backtrace::Backtrace::force_capture();
        let body = format!("場所: {at}\nメッセージ: {msg}\n\n呼び出しの流れ (Rust):\n{bt}\n");
        // パニックは立て直して続けることがある（GPU の合成・プラグインなど）。そのあと本当に落ちたときの記録を残せるように、
        // 1 つの枠を使い切らない。何度も起きるときは最初のいくつかだけ書く
        static PANICS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        if PANICS.fetch_add(1, std::sync::atomic::Ordering::SeqCst) < 3 {
            if let Some(path) = report("パニック (プログラムの不具合。このあと立て直して動き続けたことがあります)", || body, 0) {
                eprintln!("クラッシュレポートを書きました: {}", path.display());
            }
        }
        prev(p);
    }));
    #[cfg(windows)]
    // SAFETY: 例外のフィルターを登録するだけ
    unsafe {
        win::SetUnhandledExceptionFilter(Some(win::filter));
        // C / C++ の部品（文字起こしなど）が自分で止まる abort() は、例外のフィルターでは分からない
        signal(SIGABRT, on_abort);
    }
    #[cfg(unix)]
    unix::install();
    match std::env::var("LEMONTEAVIDEO_CRASH_TEST").as_deref() {
        Ok("panic") => panic!("試験用のパニック (LEMONTEAVIDEO_CRASH_TEST)"),
        // SAFETY: 試験用にわざと番地 0 を読んで落とす
        Ok("access") => unsafe {
            let p: *const u32 = std::ptr::null();
            let v = std::ptr::read_volatile(p);
            eprintln!("{v}");
        },
        // SAFETY: 試験用にわざと止める
        Ok("abort") => unsafe { abort() },
        // 外から送られた (kill)
        #[cfg(unix)]
        // SAFETY: 試験用に、自分へシグナルを送る
        Ok("sent") => unsafe {
            libc::kill(libc::getpid(), libc::SIGSEGV);
            std::thread::sleep(std::time::Duration::from_secs(30));
        },
        _ => {}
    }
}

#[cfg(windows)]
const SIGABRT: i32 = 22;

unsafe extern "C" {
    #[cfg(windows)]
    fn signal(sig: i32, f: extern "C" fn(i32)) -> usize;
    fn abort() -> !;
}

/// abort() が呼ばれた: 記録を書いて戻る (戻ると、そのままプロセスが終わる)
#[cfg(windows)]
extern "C" fn on_abort(_: i32) {
    if let Some(path) = write_report("異常終了 (部品が自分で止まりました: abort)", "") {
        eprintln!("クラッシュレポートを書きました: {}", path.display());
    }
}

/// 状況を覚えておく (同じ `key` は置き換え)。落ちたときのレポートに書く
pub fn set_context(key: &str, value: impl Into<String>) {
    if let Ok(mut c) = CONTEXT.lock() {
        let value = value.into();
        match c.iter_mut().find(|(k, _)| k == key) {
            Some(e) => e.1 = value,
            None => c.push((key.to_string(), value)),
        }
    }
}

/// レポートを書く。書いたファイル (書けなければ None)。1 つのプロセスで 1 つだけ
pub fn write_report(kind: &str, body: &str) -> Option<PathBuf> {
    report(kind, || body.to_string(), DONE)
}

/// 書く番を取ってから、本文を作って書く (本文を作る間にまた落ちたとき、自分が書いている途中だと分かるように)。`after`: 書いたあとの `WRITER`
fn report(kind: &str, body: impl FnOnce() -> String, after: usize) -> Option<PathBuf> {
    let take = || WRITER.compare_exchange(0, this_thread(), Ordering::SeqCst, Ordering::SeqCst).is_ok();
    if !take() {
        // 別のスレッドが書いている途中なら、書き終わるまで待つ。先に戻ると、プロセスが終わって何も残らない。
        // 書いていたのがパニックの記録なら、そのあとで書ける
        for _ in 0..LIMIT * 20 {
            let w = WRITER.load(Ordering::SeqCst);
            if w == 0 || w == DONE || w == this_thread() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        if !take() {
            return None;
        }
    }
    let path = write_now(kind, &body());
    WRITER.store(after, Ordering::SeqCst);
    path
}

/// 今のスレッドの番号 (0 と `DONE` にはならない)
fn this_thread() -> usize {
    #[cfg(windows)]
    // SAFETY: 値を返すだけ
    return unsafe { win::GetCurrentThreadId() } as usize;
    #[cfg(unix)]
    // SAFETY: 値を返すだけ
    return unsafe { libc::pthread_self() } as usize;
}

fn write_now(kind: &str, body: &str) -> Option<PathBuf> {
    let dir = dir()?;
    std::fs::create_dir_all(&dir).ok()?;
    let exe = std::env::current_exe().ok();
    let exe_name = exe.as_ref().and_then(|e| e.file_stem()).map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "app".into());
    let (stamp, when) = now();
    let pid = std::process::id();
    // 同じ秒に 2 つ目 (立て直したパニックのすぐあとに落ちた) なら、番号を付けて別のファイルに
    let path = (1..10).map(|k| dir.join(format!("crash-{stamp}-{exe_name}-{pid}{}.txt", if k == 1 { String::new() } else { format!("-{k}") }))).find(|p| !p.exists())?;
    let mut t = String::new();
    let _ = writeln!(t, "LemonTea Video Tool クラッシュレポート");
    let _ = writeln!(t, "{}", lemonteavideo_i18n::flat(tr!("バグを報告するときは、このファイルを添えてください (プロジェクトや素材のパスが入っていることがあるので、渡す前に中を見てください)")));
    let _ = writeln!(t, "報告先: {}", lemonteavideo_core::ISSUES_URL);
    let _ = writeln!(t);
    let _ = writeln!(t, "種類: {kind}");
    let _ = writeln!(t, "日時: {when}");
    let info = INFO.get();
    let _ = writeln!(t, "機能: {}", info.map(|i| i.app.as_str()).unwrap_or(""));
    let _ = writeln!(t, "版: {}", env!("CARGO_PKG_VERSION"));
    let _ = writeln!(t, "OS: {}", info.map(|i| i.os.as_str()).unwrap_or(""));
    let _ = writeln!(t, "組み立てた対象: {}", crate::platform::build());
    let _ = writeln!(t, "CPU: {}", info.map(|i| i.cpu.as_str()).unwrap_or(""));
    let _ = writeln!(t, "メモリ: {}", crate::platform::memory());
    let _ = writeln!(t, "exe: {}", exe.as_ref().map(|e| e.display().to_string()).unwrap_or_default());
    let _ = writeln!(t, "プロセス ID: {pid}");
    let th = std::thread::current();
    let _ = writeln!(t, "スレッド: {}", th.name().unwrap_or("(名前なし)"));
    let args: Vec<String> = std::env::args().skip(1).collect();
    let _ = writeln!(t, "引数: {}", if args.is_empty() { "(なし)".to_string() } else { args.join(" ") });
    // 落ちたスレッドが持ったまま止まっているかもしれないので、待たずに読む
    if let Ok(c) = CONTEXT.try_lock() {
        for (k, v) in c.iter() {
            let _ = writeln!(t, "{k}: {v}");
        }
    }
    let _ = writeln!(t);
    t += body;
    #[cfg(windows)]
    {
        let _ = writeln!(t, "\n呼び出しの流れ (DLL と、その中の位置):");
        for f in win::frames() {
            let _ = writeln!(t, "  {f}");
        }
    }
    #[cfg(not(windows))]
    {
        let _ = writeln!(t, "\n呼び出しの流れ:\n{}", std::backtrace::Backtrace::force_capture());
    }
    std::fs::write(&path, t).ok()?;
    Some(path)
}

/// まだ知らせていないレポート (新しい順)。`mark_seen` より後に書いたもの
pub fn unseen() -> Vec<PathBuf> {
    let Some(dir) = dir() else { return Vec::new() };
    let seen = std::fs::metadata(dir.join("seen")).and_then(|m| m.modified()).ok();
    let mut v: Vec<(std::time::SystemTime, PathBuf)> = std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("crash-"))
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .filter(|(t, _)| seen.is_none_or(|s| *t > s))
        .collect();
    v.sort_by(|a, b| b.0.cmp(&a.0));
    v.into_iter().map(|x| x.1).collect()
}

/// 今あるレポートを知らせたことにする
pub fn mark_seen() {
    if let Some(dir) = dir() {
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::write(dir.join("seen"), b"");
    }
}

/// (ファイル名に使う日時 20261218-153012, 読む日時 2026-12-18 15:30:12)
fn now() -> (String, String) {
    let t = crate::clock::now();
    (t.compact(), t.to_string())
}

/// Linux と macOS: 落ちるときに OS から届くシグナルを受け取り、落ちたスレッドの中でレポートを書く。
/// スタックの使い過ぎだけは書けない (受け口が動く場所も残っていない。Rust の標準ライブラリーの知らせも出なくなる)
#[cfg(unix)]
mod unix {
    use std::ffi::c_void;
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicI32, Ordering};

    /// 記録する落ち方
    const SIGNALS: [(i32, &str); 6] = [
        (libc::SIGSEGV, "使えないメモリを読み書きした (SIGSEGV)"),
        (libc::SIGBUS, "使えないメモリを読み書きした (SIGBUS)"),
        (libc::SIGILL, "この CPU で使えない命令か、部品が自分で止まった (SIGILL)"),
        (libc::SIGFPE, "計算の誤り (SIGFPE)"),
        (libc::SIGABRT, "部品が自分で止まった (SIGABRT)"),
        // Arm の CPU では、部品が自分で止まるときにこれになる
        (libc::SIGTRAP, "部品が自分で止まった (SIGTRAP)"),
    ];
    /// 前からあった受け口 (Rust の標準ライブラリーのもの)
    static OLD: OnceLock<[libc::sigaction; 6]> = OnceLock::new();
    /// 受け取ったシグナル
    static SIGNAL: AtomicI32 = AtomicI32::new(libc::SIGABRT);

    pub fn install() {
        // SAFETY: 決まった形の受け口を登録し、前のものを覚えておくだけ
        unsafe {
            let mut own: libc::sigaction = std::mem::zeroed();
            own.sa_sigaction = on_signal as extern "C" fn(i32, *mut libc::siginfo_t, *mut c_void) as usize;
            // SA_NODEFER: 記録の途中で同じ落ち方をしたときも、ここへ来る
            own.sa_flags = libc::SA_SIGINFO | libc::SA_NODEFER;
            libc::sigemptyset(&mut own.sa_mask);
            let old = SIGNALS.map(|(s, _)| {
                let mut old: libc::sigaction = std::mem::zeroed();
                libc::sigaction(s, &own, &mut old);
                old
            });
            let _ = OLD.set(old);
        }
    }

    extern "C" fn on_signal(sig: i32, info: *mut libc::siginfo_t, _: *mut c_void) {
        // 記録の途中でまた落ちた: そこで終わる
        if super::WRITER.load(Ordering::SeqCst) == super::this_thread() {
            finish(sig);
        }
        SIGNAL.store(sig, Ordering::SeqCst);
        // SAFETY: OS が渡す有効な構造体を読む。ほかは、受け口の中で使ってよい関数
        let (at, code) = unsafe {
            // メモリを取る途中で落ちていると、記録を書く所で止まったままになるので、時間を決めて終わらせる
            libc::signal(libc::SIGALRM, on_alarm as extern "C" fn(i32) as usize);
            unblock(libc::SIGALRM);
            libc::alarm(super::LIMIT);
            ((*info).si_addr() as usize, (*info).si_code)
        };
        // 命令が起こしたものか。0 以下は、ほかから送られたもの (kill など)
        let own = code > 0 && sig != libc::SIGABRT && sig != libc::SIGTRAP;
        let k = SIGNALS.iter().position(|s| s.0 == sig);
        let body = || {
            let mut body = format!("シグナル: {}\n", k.map_or("", |k| SIGNALS[k].1));
            if own {
                // Linux の SI_KERNEL (0x80): 番地の形が正しくないときなど。番地は教えてもらえない
                body += &if code == 0x80 { "番地: 分からない\n".to_string() } else { format!("番地: {at:#x}\n") };
            }
            body
        };
        if let Some(path) = super::report("落ちた (OS のシグナル)", body, super::DONE) {
            eprintln!("クラッシュレポートを書きました: {}", path.display());
        }
        // 前の受け口へ戻して戻ると、同じ所でもう一度起きて、OS が終わらせる (コアダンプには、本当に落ちた所が残る)
        // SAFETY: 前の受け口は、OS が書いたもの
        match k.and_then(|k| OLD.get().map(|o| &o[k])) {
            Some(old) if own => unsafe {
                libc::sigaction(sig, old, std::ptr::null_mut());
                // macOS では、ほかから送られたものと見分けられないことがある。戻ってもそのまま動き続けたら、1 秒で終わらせる
                libc::alarm(1);
            },
            _ => finish(sig),
        }
    }

    /// 記録を書く所で止まったままになったか、戻っても終わらなかった
    extern "C" fn on_alarm(_: i32) {
        finish(SIGNAL.load(Ordering::SeqCst));
    }

    unsafe fn unblock(sig: i32) {
        // SAFETY: 自分の変数に書いて渡すだけ
        unsafe {
            let mut set: libc::sigset_t = std::mem::zeroed();
            libc::sigemptyset(&mut set);
            libc::sigaddset(&mut set, sig);
            libc::pthread_sigmask(libc::SIG_UNBLOCK, &set, std::ptr::null_mut());
        }
    }

    /// OS の決まりどおりに終わらせる
    fn finish(sig: i32) -> ! {
        // SAFETY: 受け口の中で使ってよい関数だけ
        unsafe {
            libc::signal(sig, libc::SIG_DFL);
            unblock(sig);
            libc::raise(sig);
            libc::_exit(128 + sig)
        }
    }
}

#[cfg(windows)]
mod win {
    use std::ffi::c_void;

    #[repr(C)]
    pub struct ExceptionRecord {
        code: u32,
        flags: u32,
        next: *mut ExceptionRecord,
        address: *mut c_void,
        nparams: u32,
        info: [usize; 15],
    }

    #[repr(C)]
    pub struct ExceptionPointers {
        record: *const ExceptionRecord,
        context: *const c_void,
    }

    type Filter = unsafe extern "system" fn(*const ExceptionPointers) -> i32;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        pub fn SetUnhandledExceptionFilter(f: Option<Filter>) -> Option<Filter>;
        fn RtlCaptureStackBackTrace(skip: u32, n: u32, frames: *mut *mut c_void, hash: *mut u32) -> u16;
        fn GetModuleHandleExW(flags: u32, addr: *const u16, module: *mut *mut c_void) -> i32;
        fn GetModuleFileNameW(module: *mut c_void, buf: *mut u16, n: u32) -> u32;
        pub fn GetCurrentThreadId() -> u32;
    }

    /// 例外の種類の説明
    fn code_name(code: u32) -> &'static str {
        match code {
            0xC000_0005 => "アクセス違反 (使えないメモリを読み書きした)",
            0xC000_00FD => "スタックの使い過ぎ",
            0xC000_001D => "この CPU で使えない命令",
            0xC000_0094 => "整数の 0 での割り算",
            0xC000_0409 => "バッファーの書き過ぎ (安全のため止めた)",
            0xC000_0374 => "ヒープの破損",
            0x8000_0003 => "ブレークポイント",
            0xE06D_7363 => "C++ の例外 (受け取り先なし)",
            _ => "そのほかの例外",
        }
    }

    /// 番地を「DLL の名前+位置」に
    fn locate(addr: usize) -> String {
        const FROM_ADDRESS: u32 = 4;
        const UNCHANGED_REFCOUNT: u32 = 2;
        let mut m: *mut c_void = std::ptr::null_mut();
        // SAFETY: 番地から DLL を探すだけ (参照の数は変えない)
        let ok = unsafe { GetModuleHandleExW(FROM_ADDRESS | UNCHANGED_REFCOUNT, addr as *const u16, &mut m) } != 0;
        if !ok || m.is_null() {
            return format!("{addr:#018x}");
        }
        let mut buf = [0u16; 520];
        // SAFETY: buf の大きさを渡す
        let n = unsafe { GetModuleFileNameW(m, buf.as_mut_ptr(), buf.len() as u32) } as usize;
        let path = String::from_utf16_lossy(&buf[..n.min(buf.len())]);
        let name = path.rsplit(['\\', '/']).next().unwrap_or(&path).to_string();
        format!("{name}+{:#x}", addr - m as usize)
    }

    /// 今の呼び出しの流れ (このモジュールの中の分は飛ばす)
    pub fn frames() -> Vec<String> {
        let mut f = [std::ptr::null_mut::<c_void>(); 62];
        // SAFETY: f の大きさを渡す
        let n = unsafe { RtlCaptureStackBackTrace(1, f.len() as u32, f.as_mut_ptr(), std::ptr::null_mut()) } as usize;
        f[..n].iter().map(|a| locate(*a as usize)).collect()
    }

    /// 受け取り先のない例外 (落ちる直前)。レポートを書いて、Windows の既定の扱い (終了) に任せる
    pub unsafe extern "system" fn filter(p: *const ExceptionPointers) -> i32 {
        const CONTINUE_SEARCH: i32 = 0;
        // SAFETY: Windows が渡す有効な構造体
        let rec = unsafe { p.as_ref().and_then(|p| p.record.as_ref()) };
        let body = || {
            let mut body = String::new();
            if let Some(r) = rec {
                body += &format!("例外: {:#010x} {}\n", r.code, code_name(r.code));
                body += &format!("起きた所: {}\n", locate(r.address as usize));
                if r.code == 0xC000_0005 && r.nparams >= 2 {
                    let what = match r.info[0] {
                        0 => "読もうとした",
                        1 => "書こうとした",
                        8 => "実行しようとした",
                        _ => "使おうとした",
                    };
                    body += &format!("番地 {:#x} を{what}\n", r.info[1]);
                }
            }
            body
        };
        if let Some(path) = super::report("落ちた (受け取り先のない例外)", body, super::DONE) {
            eprintln!("クラッシュレポートを書きました: {}", path.display());
        }
        CONTINUE_SEARCH
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// レポートに版・種類・状況・本文・呼び出しの流れが入る。知らせていないレポートの一覧と、知らせたことにする印
    #[test]
    fn report_has_info_and_unseen_list() {
        let d = std::env::temp_dir().join(format!("ltv_crash_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        // SAFETY: このテストの中だけで使う環境変数 (ほかのテストは読まない)
        unsafe { std::env::set_var("LEMONTEAVIDEO_CRASH_DIR", &d) };
        set_context("プロジェクト", "C:\\test\\a.ltvproj");
        let p = write_report("試験", "本文の行\n").expect("書ける");
        let s = std::fs::read_to_string(&p).unwrap();
        for want in ["種類: 試験", "報告先: https://github.com/8KVRC/LemonTeaVideoTool/issues", &format!("版: {}", env!("CARGO_PKG_VERSION")), "プロジェクト: C:\\test\\a.ltvproj", "本文の行", "呼び出しの流れ", "OS: ", &format!("組み立てた対象: {}", std::env::consts::ARCH), "CPU: ", "メモリ: "] {
            assert!(s.contains(want), "{want} がない: {s}");
        }
        assert_eq!(unseen(), vec![p.clone()]);
        std::thread::sleep(std::time::Duration::from_millis(20));
        mark_seen();
        assert!(unseen().is_empty());
        // 1 つのプロセスで 1 つだけ
        assert!(write_report("2 つ目", "").is_none());
        let _ = std::fs::remove_dir_all(&d);
    }
}
