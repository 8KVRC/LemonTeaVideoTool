//! 「キー付きイベント」(`NtCreateKeyedEvent` など。XP から) の代わり。
//!
//! egui のロック (`parking_lot_core`) は、待つときに `WaitOnAddress` (Windows 8 から) かキー付きイベントを実行時に探し、どちらもないと panic する。
//! Windows 2000 には両方ないので、画面のスレッドと裏のスレッドがロックを取り合った所で、アプリが落ちる。
//! ここで同じ決まりのものを作り、`GetProcAddress` で探されたときに渡す。
//!
//! 決まり: 「待つ」と「起こす」は、同じ番地 (キー) のものどうしが 1 対 1 で出会う。本物は、先に来たほうが、相手が来るまで待つ。
//! ここでは、時間を決めない「起こす」だけは待たず、札を残して先へ進む (あとから来た「待つ」が、札を取ってすぐに進む)。
//! 本物のとおりだと、`parking_lot` の条件変数が、ごくまれに止まる: 待ちに入る途中で知らせが来ると、ロックを外す所で、まだ待っていない自分を起こそうとするため。
//! 同じ理由で、XP・Vista・7 でも、本物ではなくこちらを渡す。音の出口から、作る側を起こすときに、相手が待ちに入るまで止まることもなくなる。

use super::P;
use core::cell::UnsafeCell;
use core::ptr::{null, null_mut};
use core::sync::atomic::{AtomicU32, Ordering};

#[link(name = "kernel32")]
unsafe extern "system" {
    fn InitializeCriticalSection(cs: P);
    fn EnterCriticalSection(cs: P);
    fn LeaveCriticalSection(cs: P);
    fn CreateEventW(attr: P, manual: i32, set: i32, name: *const u16) -> P;
    fn SetEvent(h: P) -> i32;
    fn CloseHandle(h: P) -> i32;
    fn WaitForSingleObject(h: P, ms: u32) -> u32;
    fn Sleep(ms: u32);
    fn GetSystemTimeAsFileTime(t: *mut i64);
    fn GetProcessHeap() -> P;
    fn HeapAlloc(heap: P, flags: u32, size: usize) -> P;
    fn HeapFree(heap: P, flags: u32, p: P) -> i32;
}

type Status = i32;
const SUCCESS: Status = 0;
const TIMEOUT: Status = 0x102;
const INFINITE: u32 = u32::MAX;

/// 相手を待っている 1 人 (待っているスレッドのスタックにある。一覧につながっている間は、`LOCK` を持って触る) か、起こすほうの残した札
struct Node {
    key: usize,
    /// 起こすほうか
    release: bool,
    /// 札 (ヒープにある。取った人が返す)
    note: bool,
    event: P,
    met: bool,
    next: *mut Node,
}

/// `CRITICAL_SECTION` (32 ビットで 24 バイト、64 ビットで 40 バイト) と、待っている人の一覧
struct Shared {
    section: UnsafeCell<[usize; 8]>,
    first: UnsafeCell<*mut Node>,
}
// SAFETY: `first` は、`section` に入っている間だけ触る
unsafe impl Sync for Shared {}
static SHARED: Shared = Shared { section: UnsafeCell::new([0; 8]), first: UnsafeCell::new(null_mut()) };
/// 0: まだ、1: 準備中、2: 使える
static READY: AtomicU32 = AtomicU32::new(0);

/// 一覧を触る間
struct Lock;
impl Lock {
    fn take() -> Lock {
        // SAFETY: section は、1 度だけ準備してから使う
        unsafe {
            if READY.load(Ordering::Acquire) != 2 {
                if READY.compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire).is_ok() {
                    InitializeCriticalSection(SHARED.section.get().cast());
                    READY.store(2, Ordering::Release);
                }
                while READY.load(Ordering::Acquire) != 2 {
                    Sleep(1);
                }
            }
            EnterCriticalSection(SHARED.section.get().cast());
        }
        Lock
    }

    /// 同じキーで、反対のほうの人がいれば、一覧から外して起こす
    fn meet(&self, key: usize, release: bool) -> bool {
        // SAFETY: 一覧の人は、`LOCK` を持たないと抜けられないので、ここでは生きている
        unsafe {
            let mut at = SHARED.first.get();
            while !(*at).is_null() {
                let n = *at;
                if (*n).key == key && (*n).release != release {
                    *at = (*n).next;
                    if (*n).note {
                        HeapFree(GetProcessHeap(), 0, n.cast());
                    } else {
                        (*n).met = true;
                        SetEvent((*n).event);
                    }
                    return true;
                }
                at = &raw mut (*n).next;
            }
        }
        false
    }

    /// 一覧の終わりにつなぐ (先に来た順に起こす)
    fn join(&self, n: *mut Node) {
        // SAFETY: 同上
        unsafe {
            let mut at = SHARED.first.get();
            while !(*at).is_null() {
                at = &raw mut (**at).next;
            }
            *at = n;
        }
    }

    /// 起こしたことを札にして残す。メモリが足りなければ false (相手が来るまで待つ)
    fn note(&self, key: usize) -> bool {
        // SAFETY: 確保した分だけに書く。一覧は、`LOCK` を持って触る
        unsafe {
            let n = HeapAlloc(GetProcessHeap(), 0, size_of::<Node>()).cast::<Node>();
            if !n.is_null() {
                n.write(Node { key, release: true, note: true, event: null_mut(), met: false, next: *SHARED.first.get() });
                *SHARED.first.get() = n;
            }
            !n.is_null()
        }
    }

    fn leave(&self, n: *mut Node) {
        // SAFETY: 同上
        unsafe {
            let mut at = SHARED.first.get();
            while !(*at).is_null() && *at != n {
                at = &raw mut (**at).next;
            }
            if *at == n {
                *at = (*n).next;
            }
        }
    }
}
impl Drop for Lock {
    fn drop(&mut self) {
        // SAFETY: 入っている分を出るだけ
        unsafe { LeaveCriticalSection(SHARED.section.get().cast()) };
    }
}

/// 待つ長さ (ミリ秒)。100 ナノ秒の単位で、負ならこれからの長さ、0 以上ならその時刻まで。null なら、いつまでも
unsafe fn milliseconds(timeout: *const i64) -> u32 {
    if timeout.is_null() {
        return INFINITE;
    }
    // SAFETY: 呼ぶ側の渡した値。時刻を受け取る先は、ここの変数
    let left = unsafe {
        let t = timeout.read_unaligned();
        let mut now = 0i64;
        if t >= 0 {
            GetSystemTimeAsFileTime(&mut now);
            t.saturating_sub(now).max(0)
        } else {
            t.saturating_neg()
        }
    };
    // (早く起きないように、切り上げる)
    (left / 10_000 + (left % 10_000 != 0) as i64).min(INFINITE as i64 - 1) as u32
}

/// 使われた回数 (試験が、この道を通ったかを見る)
#[cfg(test)]
pub static USED: AtomicU32 = AtomicU32::new(0);

unsafe fn wait(key: P, release: bool, timeout: *const i64) -> Status {
    #[cfg(test)]
    USED.fetch_add(1, Ordering::Relaxed);
    let key = key as usize;
    {
        let lock = Lock::take();
        if lock.meet(key, release) || release && timeout.is_null() && lock.note(key) {
            return SUCCESS;
        }
    }
    // SAFETY: n は、一覧から外れるまで、この関数の中にある。抜ける前に必ず `LOCK` を取るので、起こす側が触り終えてから消える
    unsafe {
        let mut n = Node { key, release, note: false, event: CreateEventW(null_mut(), 0, 0, null()), met: false, next: null_mut() };
        let p = &raw mut n;
        {
            let lock = Lock::take();
            if lock.meet(key, release) {
                CloseHandle((*p).event);
                return SUCCESS;
            }
            lock.join(p);
        }
        let mut left = milliseconds(timeout);
        loop {
            // (イベントを作れないほど足りないときは、少しずつ見に行く)
            let none = (*p).event.is_null();
            let slice = if none { left.min(1) } else { left };
            if none { Sleep(slice) } else { WaitForSingleObject((*p).event, slice); }
            let lock = Lock::take();
            if (*p).met || left != INFINITE && slice == left {
                let met = (*p).met;
                if !met {
                    lock.leave(p);
                }
                drop(lock);
                if !none {
                    CloseHandle((*p).event);
                }
                return if met { SUCCESS } else { TIMEOUT };
            }
            if left != INFINITE {
                left -= slice;
            }
        }
    }
}

/// 使う側が閉じられるように、本物のイベントを渡しておく (待ち合わせには使わない)
pub unsafe extern "system" fn create(out: *mut P, _access: u32, _attr: P, _flags: u32) -> Status {
    // SAFETY: out は書き込める
    unsafe { out.write(CreateEventW(null_mut(), 1, 0, null())) };
    SUCCESS
}
pub unsafe extern "system" fn wait_for(_event: P, key: P, _alertable: u8, timeout: *const i64) -> Status {
    // SAFETY: 引数は NtWaitForKeyedEvent の決まりのとおり
    unsafe { wait(key, false, timeout) }
}
pub unsafe extern "system" fn release(_event: P, key: P, _alertable: u8, timeout: *const i64) -> Status {
    // SAFETY: 引数は NtReleaseKeyedEvent の決まりのとおり
    unsafe { wait(key, true, timeout) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::time::{Duration, Instant};

    /// 同じキーの「待つ」と「起こす」が、1 対 1 で出会う。どちらが先でも、いくつのスレッドでも
    #[test]
    fn waiters_and_wakers_meet_one_to_one() {
        static KEYS: [usize; 3] = [0; 3];
        static DONE: [AtomicUsize; 2] = [AtomicUsize::new(0), AtomicUsize::new(0)];
        std::thread::scope(|s| {
            for t in 0..12usize {
                s.spawn(move || {
                    // (スレッドごとに、キーは 1 つ。順に替えると、全員が違うキーで待ち合うことがある)
                    let key = &raw const KEYS[t / 2 % 3] as P;
                    for _ in 0..3000 {
                        let r = unsafe { if t % 2 == 0 { wait_for(null_mut(), key, 0, null()) } else { release(null_mut(), key, 0, null()) } };
                        assert_eq!(r, SUCCESS);
                        DONE[t % 2].fetch_add(1, Ordering::Relaxed);
                    }
                });
            }
        });
        assert_eq!(DONE.each_ref().map(|d| d.load(Ordering::Relaxed)), [18_000; 2]);
    }

    /// 待っていない自分を起こしても止まらず、そのあとの「待つ」が 1 回だけ、すぐに進む (`parking_lot` の条件変数が、まれにこうする)
    #[test]
    fn a_thread_can_wake_itself_first() {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let slot = 0usize;
            let key = &raw const slot as P;
            let r = unsafe { [release(null_mut(), key, 0, null()), wait_for(null_mut(), key, 0, null()), wait_for(null_mut(), key, 0, &-10_000)] };
            tx.send(r).unwrap();
        });
        assert_eq!(rx.recv_timeout(Duration::from_secs(20)).expect("止まっている"), [SUCCESS, SUCCESS, TIMEOUT]);
    }

    /// 時間切れになったら、あとから起こされた分を横取りしない
    #[test]
    fn a_timeout_leaves_the_line() {
        let key = Box::into_raw(Box::new(0usize)) as P;
        let t = Instant::now();
        assert_eq!(unsafe { wait_for(null_mut(), key, 0, &-200_000) }, TIMEOUT);
        assert!(t.elapsed() >= Duration::from_millis(15), "{:?}", t.elapsed());
        assert_eq!(unsafe { release(null_mut(), key, 0, &-1) }, TIMEOUT, "待っている人はいない");
        let other = key as usize;
        let h = std::thread::spawn(move || unsafe { wait_for(null_mut(), other as P, 0, &-50_000_000) });
        assert_eq!(unsafe { release(null_mut(), key, 0, null()) }, SUCCESS);
        assert_eq!(h.join().unwrap(), SUCCESS);
        drop(unsafe { Box::from_raw(key.cast::<usize>()) });
    }
}
