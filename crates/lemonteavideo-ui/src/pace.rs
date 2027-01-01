//! 画面の遅れを減らす (Windows で、DirectX 12 で描くときだけ)。
//!
//! eframe は 1 枚ごとに「入力を読む → 画面の部品を作る → 画面の空きを待つ → 描いて渡す」の順に進む。待っている間に動いたマウスの
//! 位置は入らないので、動かし続けると、見えるものがいつも更新 1 回分 (60 Hz で 17 ms) 古い。
//!
//! ここでは、待つのを先にする。描き直しの知らせ (`WM_PAINT`) を winit より先に受け取り、画面が前の 1 枚を受け取って、次の更新に
//! 間に合うぎりぎりの時刻になるまで待つ。そのあと、待つ間にたまった入力を先に処理させてから描かせる。
//!
//! 画面の空き (スワップチェーンの、待つためのオブジェクト) は、1 枚につき 1 回だけ待つ決まりなので、wgpu には待たせない
//! (`DontWait`)。ここを通らずに描くとき (窓の大きさを変えている間など) は、描くところで待つ (`FramePacer::wait`)。
//!
//! 先に待つのは、メインの窓だけ。別窓 (`show_viewport_immediate`) はメインの窓の中で描かれ、その知らせはメインの窓の描き直しを
//! 頼むだけなので、そこで待つと 2 重に待つことになり、更新を落とす。
//!
//! 次のときは、今までと同じ順で描く:
//! - 映像の再生中 (`playing`)。途中で順を変えると、1〜2 フレーム飛んで見える
//! - しばらく操作がないとき
//! - 待ってからでは次の更新に間に合わないとき (`Pace`)
//!
//! 確認用: 環境変数 `LEMONTEAVIDEO_PACE=0` で、全部を今までと同じにする

use eframe::egui_wgpu::winit::{FRAME_PACER, FramePacer};
use eframe::egui_wgpu::{WgpuSetup, wgpu};
use std::cell::RefCell;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{CompareObjectHandles, DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE, WAIT_OBJECT_0};
use windows_sys::Win32::Graphics::Dwm::{DWM_TIMING_INFO, DwmGetCompositionTimingInfo};
use windows_sys::Win32::Graphics::Gdi::{DEVMODEW, ENUM_CURRENT_SETTINGS, EnumDisplaySettingsW, GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFOEXW, MonitorFromWindow, RDW_INTERNALPAINT, RedrawWindow};
use windows_sys::Win32::System::Performance::QueryPerformanceFrequency;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, WaitForSingleObject};
use windows_sys::Win32::UI::WindowsAndMessaging::{MSG, WM_KEYFIRST, WM_KEYLAST, WM_MOUSEFIRST, WM_MOUSELAST, WM_PAINT, WM_POINTERHWHEEL, WM_POINTERUPDATE, WM_TOUCH};

/// 最後の操作からこの間は、待つのを先にする
const BUSY: Duration = Duration::from_millis(500);
/// 描く前に画面の空きを待つ時間の上限 (ミリ秒)。過ぎたら、今までと同じに描くところで待つ
const HOLD: u32 = 100;
/// 描くところで画面の空きを待つ時間の上限 (ミリ秒)。wgpu と同じ
const TIMEOUT: u32 = 1000;
/// 時計のぶれ。これより短い待ちはしない
const TICK: Duration = Duration::from_micros(300);
/// 画面が更新された時刻を見てから、更新の回数でこれより経つと、画面とずれているかもしれないので使わない
const STALE: u32 = 8;

/// eframe で窓を開くアプリの設定に組み込む
pub fn install(options: &mut eframe::NativeOptions) {
    if std::env::var("LEMONTEAVIDEO_PACE").is_ok_and(|v| v.trim() == "0") {
        return;
    }
    let WgpuSetup::CreateNew(c) = &mut options.wgpu_options.wgpu_setup else { return };
    c.instance_descriptor.backend_options.dx12.latency_waitable_object = wgpu::Dx12UseFrameLatencyWaitableObject::DontWait;
    let _ = FRAME_PACER.set(&Pacer);
    options.event_loop_builder = Some(Box::new(|b| {
        use winit::platform::windows::EventLoopBuilderExtWindows;
        // SAFETY: winit は、取り出したばかりの `MSG` を指すポインターを渡す
        b.with_msg_hook(|m| message(unsafe { &*(m as *const MSG) }));
    }));
}

/// `crate::playing`
pub fn playing(on: bool) {
    STATE.with_borrow_mut(|s| s.playing = on);
}

/// 空くのを待つ。時間 (ミリ秒) までに空いたら `true`
fn wait(waitable: HANDLE, ms: u32) -> bool {
    // SAFETY: 呼ぶ側が持っている、有効なハンドル
    unsafe { WaitForSingleObject(waitable, ms) == WAIT_OBJECT_0 }
}

/// メインの窓
struct Slot {
    hwnd: isize,
    /// 画面が次の 1 枚を受け取れるようになると知らせるもの
    waitable: OwnedHandle,
    /// 次の 1 枚の分は、もう待った
    taken: bool,
    /// 待ち終わって、たまった入力の処理もさせた。次の知らせで描く
    go: bool,
    pace: Pace,
    period: Duration,
    /// 更新の間隔を調べた時刻
    looked: Option<Instant>,
}

impl Slot {
    fn new(hwnd: isize, waitable: HANDLE) -> Option<Slot> {
        let mut own = std::ptr::null_mut();
        // SAFETY: 呼ばれている間は有効なハンドルを、自分のプロセスの中で写す
        let waitable = unsafe {
            if DuplicateHandle(GetCurrentProcess(), waitable, GetCurrentProcess(), &mut own, 0, 0, DUPLICATE_SAME_ACCESS) == 0 {
                return None;
            }
            OwnedHandle::from_raw_handle(own)
        };
        Some(Slot { hwnd, waitable, taken: false, go: false, pace: Pace::default(), period: Duration::from_micros(16_667), looked: None })
    }

    /// 同じ窓の、同じスワップチェーンか (設定に失敗すると、作り直されることがある)
    fn is(&self, hwnd: isize, waitable: HANDLE) -> bool {
        // SAFETY: どちらも有効なハンドル
        self.hwnd == hwnd && unsafe { CompareObjectHandles(self.waitable.as_raw_handle(), waitable) } != 0
    }

    /// 描く前に待つ。待ったら `true`
    fn hold(&mut self) -> bool {
        if self.looked.is_none_or(|t| t.elapsed() > Duration::from_secs(2)) {
            self.period = refresh_period(self.hwnd);
            self.looked = Some(Instant::now());
        }
        let mut held = false;
        let free = self.pace.can_hold(self.period) && (self.taken || wait(self.waitable.as_raw_handle(), 0) || {
            held = wait(self.waitable.as_raw_handle(), HOLD);
            held
        });
        if !free {
            self.pace.aim = None;
            return false;
        }
        self.taken = true;
        if held {
            self.pace.refreshed(Instant::now(), self.period);
        }
        let now = Instant::now();
        if let Some(at) = self.pace.start(now, self.period) {
            std::thread::sleep(at - now);
            held = true;
        }
        held
    }
}

#[derive(Default)]
struct State {
    main: Option<Slot>,
    /// 最後に操作した時刻
    touched: Option<Instant>,
    playing: bool,
}

thread_local! {
    // 知らせの受け取りも描くのも、窓を作ったスレッドだけでする
    static STATE: RefCell<State> = RefCell::default();
}

/// winit が処理する前の知らせ。`true` を返すと、winit は処理しない
fn message(m: &MSG) -> bool {
    match m.message {
        WM_PAINT => STATE.with_borrow_mut(|s| {
            let busy = !s.playing && s.touched.is_some_and(|t| t.elapsed() < BUSY);
            let Some(w) = s.main.as_mut().filter(|w| w.hwnd == m.hwnd as isize) else { return false };
            if std::mem::take(&mut w.go) {
                w.pace.begin(Instant::now());
            } else if !busy {
                w.pace.idle(w.period);
            } else if w.hold() {
                w.go = true;
                // この知らせは捨てて、もう一度出す。描き直しの知らせは入力より後に来るので、たまった入力が先に処理される
                // SAFETY: 知らせが来た窓
                unsafe { RedrawWindow(m.hwnd, std::ptr::null(), std::ptr::null_mut(), RDW_INTERNALPAINT) };
                return true;
            } else {
                w.pace.begin(Instant::now());
            }
            false
        }),
        WM_KEYFIRST..=WM_KEYLAST | WM_MOUSEFIRST..=WM_MOUSELAST | WM_TOUCH | WM_POINTERUPDATE..=WM_POINTERHWHEEL => {
            STATE.with_borrow_mut(|s| s.touched = Some(Instant::now()));
            false
        }
        _ => false,
    }
}

struct Pacer;

impl FramePacer for Pacer {
    fn wait(&self, hwnd: isize, root: bool, waitable: HANDLE) {
        STATE.with_borrow_mut(|s| {
            if root && !s.main.as_ref().is_some_and(|w| w.is(hwnd, waitable)) {
                s.main = Slot::new(hwnd, waitable);
            }
            if root && s.main.as_ref().is_some_and(|w| w.taken) {
                return;
            }
            let t = Instant::now();
            wait(waitable, TIMEOUT);
            if let Some(w) = &mut s.main {
                w.taken |= root;
                // ここで待った時間は、1 枚を作る時間に入れない (別窓の分も)
                w.pace.waited += t.elapsed();
            }
        });
    }

    fn presented(&self, _: isize, root: bool) {
        STATE.with_borrow_mut(|s| {
            if let Some(w) = s.main.as_mut().filter(|_| root) {
                w.taken = false;
                w.go = false;
                w.pace.handed(Instant::now());
            }
        });
    }
}

/// 窓のあるモニターの更新の間隔
fn refresh_period(hwnd: isize) -> Duration {
    // SAFETY: どれも、大きさを書いた自分の構造体に書き込ませるだけ
    let (hz, exact) = unsafe {
        let mut i: MONITORINFOEXW = std::mem::zeroed();
        i.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        let mut d: DEVMODEW = std::mem::zeroed();
        d.dmSize = size_of::<DEVMODEW>() as u16;
        let ok = GetMonitorInfoW(MonitorFromWindow(hwnd as _, MONITOR_DEFAULTTONEAREST), (&raw mut i).cast()) != 0 && EnumDisplaySettingsW(i.szDevice.as_ptr(), ENUM_CURRENT_SETTINGS, &mut d) != 0;
        let mut t: DWM_TIMING_INFO = std::mem::zeroed();
        t.cbSize = size_of::<DWM_TIMING_INFO>() as u32;
        let mut f = 0;
        let timed = DwmGetCompositionTimingInfo(std::ptr::null_mut(), &mut t) == 0 && QueryPerformanceFrequency(&mut f) != 0;
        (if ok { d.dmDisplayFrequency } else { 0 }, if timed { t.qpcRefreshPeriod as f64 / f as f64 } else { 0.0 })
    };
    period_from(hz, exact)
}

/// `hz` は整数に丸めた値 (59.94 が 59 や 60。分からないときは 0 や 1)。`exact` は画面の合成の間隔 (秒) で、正確だが、
/// 別のモニターのものかもしれない。丸めただけの違いなら、正確なほうを使う
fn period_from(hz: u32, exact: f64) -> Duration {
    let rate = 1.0 / exact;
    Duration::from_secs_f64(match hz {
        0..20 if (20.0..1000.0).contains(&rate) => exact,
        0..20 => 1.0 / 60.0,
        _ if (rate - hz as f64).abs() < 1.0 => exact,
        _ => 1.0 / hz as f64,
    })
}

/// 1 枚を作る時間を、覚えておく枚数
const KEEP: usize = 32;
/// 1 枚を作る時間に足す余裕 (GPU の仕事など、ここからは分からない分)。間に合わなければ次の段へ移る。
/// このあとの段は「画面が空いたらすぐ描き始める」と「今までの順」
const SPARE: [Duration; 2] = [Duration::from_millis(5), Duration::from_millis(10)];
const AT_ONCE: usize = SPARE.len();
const OLD_ORDER: usize = AT_ONCE + 1;
/// 前の段を試すまでの枚数 (60 Hz で 5 秒)。試して間に合わなければ 2 倍ずつ延ばす
const PATIENCE: [u32; 2] = [300, 4800];

/// 1 枚を作るのが重くなったあと、今までの順のままにする枚数 (60 Hz で 2 秒)。境目の重さで、順が何度も入れ替わらないように
const CALM: u32 = 120;

/// いつ描き始めるかの決め方
struct Pace {
    /// 描き始めた時刻
    began: Option<Instant>,
    /// 描き始めてから、画面の空きを待っていた時間
    waited: Duration,
    /// 最近の、1 枚を作るのにかかった時間 (`next` がいちばん古い)
    works: Vec<Duration>,
    next: usize,
    /// 画面が更新された時刻 (空きを待っていて分かったもの)
    refresh: Option<Instant>,
    /// 今の 1 枚を出すつもりの更新
    aim: Option<Instant>,
    /// 余裕の段
    level: usize,
    /// 最近の 16 枚が間に合わなかったか (1 枚に 1 ビット)
    late: u16,
    /// この段で間に合った枚数
    good: u32,
    patience: u32,
    /// 前の段を試しているところ
    trying: bool,
    /// 重くなってから、今までの順のままにする残りの枚数
    calm: u32,
}

impl Default for Pace {
    fn default() -> Pace {
        Pace { began: None, waited: Duration::ZERO, works: Vec::new(), next: 0, refresh: None, aim: None, level: 0, late: 0, good: 0, patience: PATIENCE[0], trying: false, calm: 0 }
    }
}

impl Pace {
    /// 操作していないとき・再生中の 1 枚。作る時間は数えない。重かったのも忘れて、次に操作を始めたときに計り直す
    fn idle(&mut self, period: Duration) {
        if self.calm > 0 || self.heavy(period) {
            self.works.clear();
            self.next = 0;
        }
        (self.began, self.aim, self.calm) = (None, None, 0);
    }

    fn begin(&mut self, now: Instant) {
        self.began = Some(now);
        self.waited = Duration::ZERO;
    }

    /// 1 枚を画面に渡した
    fn handed(&mut self, now: Instant) {
        let Some(t) = self.began.take() else { return };
        let d = (now - t).saturating_sub(self.waited);
        if self.works.len() < KEEP {
            self.works.push(d);
        } else {
            self.works[self.next] = d;
        }
        self.next = (self.next + 1) % KEEP;
    }

    /// 1 枚を作るのにかかる時間。最近の中で、2 番目に長かったもの (いちばん長いのは、たまたまのことがある)
    fn work(&self) -> Option<Duration> {
        let mut v = self.works.clone();
        v.sort();
        (v.len() >= 8).then(|| v[v.len() - 2])
    }

    /// 待ってから作ると、次の更新に間に合わないくらい重いか
    fn heavy(&self, period: Duration) -> bool {
        self.work().is_some_and(|w| w >= period * 6 / 10)
    }

    /// 描く前に待ってよいか
    fn can_hold(&mut self, period: Duration) -> bool {
        self.calm = if self.heavy(period) { CALM } else { self.calm.saturating_sub(1) };
        if self.calm > 0 || self.work().is_none() {
            return false;
        }
        if self.level == OLD_ORDER {
            self.in_time();
        }
        self.level < OLD_ORDER
    }

    /// 空きを待っていて、画面が更新されて前の 1 枚を受け取ったのが分かった。
    /// PC が忙しいと、起きるのが何ミリ秒か遅れることがある。それを更新の時刻と思うと次は間に合わないので、前に見た時刻から
    /// 数えた予定より遅いときは、少ししか動かさない (予定より早いのは、本当に早い)
    fn refreshed(&mut self, now: Instant, period: Duration) {
        self.refresh = Some(match self.refresh {
            Some(r) if now - r < period * STALE => {
                let n = ((now - r + period / 2).as_nanos() / period.as_nanos()) as u32;
                now.min(r + period * n + TICK)
            }
            _ => now,
        });
        let Some(aim) = self.aim.take() else { return };
        self.late <<= 1;
        if now < aim + period / 2 {
            self.in_time();
            return;
        }
        // 1 枚だけなら、たまたまのことがある
        self.late |= 1;
        if self.late.count_ones() >= 2 {
            if std::mem::take(&mut self.trying) {
                self.patience = (self.patience * 2).min(PATIENCE[1]);
            }
            self.turn(self.level + 1);
        }
    }

    /// 1 枚が間に合った。続けば、前の段 (もっと遅く描き始める) を試す
    fn in_time(&mut self) {
        self.good += 1;
        if self.good < self.patience {
            return;
        }
        if self.level > 0 {
            self.trying = true;
            self.turn(self.level - 1);
        } else {
            self.patience = PATIENCE[0];
        }
    }

    fn turn(&mut self, level: usize) {
        (self.level, self.late, self.good) = (level.min(OLD_ORDER), 0, 0);
    }

    /// 描き始める時刻。今すぐなら `None`
    fn start(&mut self, now: Instant, period: Duration) -> Option<Instant> {
        self.aim = None;
        let refresh = self.refresh?;
        let n = ((now - refresh).as_nanos() / period.as_nanos()) as u32 + 1;
        if n > STALE {
            return None;
        }
        let next = refresh + period * n;
        let left = next - now;
        let need = SPARE.get(self.level).map_or(period, |s| *s + self.work().unwrap_or(period));
        // 途中から描き始めて間に合わないのは、余裕が足りないためではない
        if left >= need || now - refresh < TICK * 5 {
            self.aim = Some(next);
        }
        (left > need + TICK).then(|| next - need)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const P: Duration = Duration::from_micros(16_667);

    fn ms(v: f64) -> Duration {
        Duration::from_secs_f64(v / 1000.0)
    }

    /// 動かし続けたときを進める。`cost` は 1 枚ごとの、作る時間・GPU の時間・画面の更新に気づくのが遅れる時間 (ミリ秒)。
    /// 入力を読んでから見えるまで (ミリ秒) と、間に合わなかった枚数を返す
    fn run(p: &mut Pace, frames: usize, cost: impl Fn(usize) -> (f64, f64, f64)) -> (Vec<f64>, usize) {
        let zero = Instant::now();
        // `shown` は、前の 1 枚を画面が受け取る時刻
        let (mut now, mut shown, mut late) = (zero, zero, 0);
        let mut ages = Vec::new();
        for i in 0..frames {
            let (work, gpu, drowsy) = cost(i);
            let mut free = now >= shown;
            if p.can_hold(P) {
                if !free {
                    now = shown + ms(drowsy);
                    p.refreshed(now, P);
                    free = true;
                }
                if let Some(at) = p.start(now, P) {
                    now = at;
                }
            }
            p.begin(now);
            let read = now;
            now += ms(work);
            if !free && now < shown {
                p.waited += shown - now;
                now = shown;
            }
            p.handed(now);
            // GPU が描き終わってから、次の更新で画面に出る
            let n = ((now + ms(gpu) - zero).as_nanos() / P.as_nanos()) as u32 + 1;
            let at = zero + P * n;
            late += (at > shown + P * 3 / 2) as usize;
            shown = at;
            ages.push((shown - read).as_secs_f64() * 1000.0);
        }
        (ages, late)
    }

    #[test]
    fn input_is_read_just_before_the_refresh() {
        let mut p = Pace::default();
        let (ages, late) = run(&mut p, 600, |_| (2.0, 1.0, 0.0));
        // はじめの数枚は、今までの順 (更新 2 回分)
        assert!(ages[3] > 30.0, "{:?}", &ages[..12]);
        // そのあとは、作る時間 + 余裕だけ前に読む
        assert!(ages[20..].iter().all(|a| (6.9..7.1).contains(a)), "{:?}", &ages[20..60]);
        assert!(late <= 1 && p.level == 0, "{late}");
    }

    #[test]
    fn slow_frames_keep_the_old_order() {
        // 待ってから作ると間に合わない重さ。1 枚も落とさない
        let mut p = Pace::default();
        let (ages, late) = run(&mut p, 300, |_| (12.0, 1.0, 0.0));
        assert!(late <= 1, "{late}");
        assert!(ages[20..].iter().all(|a| *a > 17.0));
    }

    #[test]
    fn a_slow_gpu_makes_it_start_earlier() {
        // GPU に 7 ms: 余裕を 1 段増やす。あとは、たまに前の段を試すときだけ間に合わない
        let mut p = Pace::default();
        let (ages, late) = run(&mut p, 3000, |_| (2.0, 7.0, 0.0));
        assert!(ages[40..300].iter().all(|a| (11.9..12.1).contains(a)), "{:?}", &ages[40..80]);
        assert!((2..=8).contains(&late), "{late}");
        // GPU だけで更新 1 回分に近い: 今までの順に戻す (それでも、どの順でも 2 回に 1 枚)
        let mut p = Pace::default();
        run(&mut p, 200, |_| (2.0, 16.0, 0.0));
        assert_eq!(p.level, OLD_ORDER);
    }

    #[test]
    fn now_and_then_heavy_frames() {
        // 3 枚に 1 枚が重い (プレビューの画像が新しいとき): 重いほうに合わせる
        let mut p = Pace::default();
        let (_, late) = run(&mut p, 600, |i| (if i % 3 == 0 { 7.0 } else { 2.0 }, 1.0, 0.0));
        assert!(late <= 2, "{late}");
        // ほかの仕事で GPU が一度つかえた: 1 段増やして、5 秒で戻る
        let mut p = Pace::default();
        let busy = |i: usize| (2.0, if (100..103).contains(&i) { 20.0 } else { 1.0 }, 0.0);
        run(&mut p, 110, busy);
        assert_eq!(p.level, 1);
        let (_, late) = run(&mut p, 400, |_| (2.0, 1.0, 0.0));
        assert!(p.level == 0 && late <= 1, "{} {late}", p.level);
    }

    #[test]
    fn a_busy_cpu_does_not_move_the_refresh() {
        // 5 枚に 1 枚、更新に気づくのが 5 ms 遅れる。遅れて気づいた分、次を遅く描き始めて落とすことはない
        let mut p = Pace::default();
        let (_, late) = run(&mut p, 900, |i| (2.0, 1.0, if i % 5 == 0 { 5.0 } else { 0.2 }));
        assert!(late <= 1 && p.level == 0, "{late} {}", p.level);
        // 更新の間隔を短く見積もっていても (59.94 Hz を 60 Hz と思う)、ずれていかない
        let t = Instant::now();
        let mut p = Pace::default();
        let real = Duration::from_secs_f64(1.0 / 59.0);
        (0..600).for_each(|i| p.refreshed(t + real * i, P));
        assert!(t + real * 599 - p.refresh.unwrap() < ms(0.3));
        // 画面を替えたときなど、更新の時刻が本当に変わったら、ついていく
        (0..40).for_each(|i| p.refreshed(t + real * 599 + ms(6.0) + P * i, P));
        assert!(t + real * 599 + ms(6.0) + P * 39 - p.refresh.unwrap() < ms(0.3));
    }

    #[test]
    fn old_refresh_times_are_not_used() {
        let t = Instant::now();
        let mut p = Pace { works: vec![ms(2.0); KEEP], refresh: Some(t), ..Default::default() };
        // 更新の 3 ms 後に始まるなら、次の更新の 7 ms 前まで待つ
        let at = p.start(t + ms(3.0), P).unwrap();
        assert!(((at - t).as_secs_f64() * 1000.0 - 9.667).abs() < 0.01);
        // 次の更新まで時間がなければ、すぐ描く。間に合わなくても、余裕は変えない
        assert!(p.start(t + ms(13.0), P).is_none() && p.aim.is_none());
        // 何回も前の更新しか知らない
        assert!(p.start(t + ms(200.0), P).is_none() && p.aim.is_none());
    }

    /// 本物の窓の知らせで: 待つ間に来た入力を先に処理させてから、1 回だけ描かせる。画面の代わりに、自分でセマフォを空ける
    #[test]
    fn input_that_came_while_waiting_goes_first() {
        use std::ptr::{null, null_mut};
        use windows_sys::Win32::Graphics::Gdi::ValidateRect;
        use windows_sys::Win32::System::Threading::{CreateSemaphoreW, ReleaseSemaphore};
        use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, PM_REMOVE, PeekMessageW, PostMessageW, WM_MOUSEMOVE, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP, WS_VISIBLE};
        // SAFETY: 自分で作った窓とセマフォだけを使う。窓は、画面の外にある小さいもの
        unsafe {
            let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
            let hwnd = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, class.as_ptr(), null(), WS_POPUP | WS_VISIBLE, -20000, -20000, 8, 8, null_mut(), null_mut(), null_mut(), null());
            if hwnd.is_null() {
                eprintln!("窓を作れない所なので飛ばす");
                return;
            }
            let h = hwnd as isize;
            let gate = |n| OwnedHandle::from_raw_handle(CreateSemaphoreW(null(), n, 9, null()));
            let screen = gate(1);
            // 描き直しを頼み、winit と同じように知らせを回す。描くまでに処理した入力を返す
            let paint = |screen: &OwnedHandle| {
                RedrawWindow(hwnd, null(), null_mut(), RDW_INTERNALPAINT);
                let (mut seen, t) = (Vec::new(), Instant::now());
                while t.elapsed() < Duration::from_secs(3) {
                    let mut m: MSG = std::mem::zeroed();
                    if PeekMessageW(&mut m, hwnd, 0, 0, PM_REMOVE) == 0 {
                        std::thread::sleep(ms(1.0));
                        continue;
                    }
                    match m.message {
                        _ if message(&m) => {}
                        WM_MOUSEMOVE => seen.push(m.lParam),
                        WM_PAINT => {
                            ValidateRect(hwnd, null());
                            Pacer.wait(h, true, screen.as_raw_handle());
                            Pacer.presented(h, true);
                            return seen;
                        }
                        _ => {}
                    }
                }
                panic!("描かれない: {seen:?}");
            };
            let moved = |x| _ = PostMessageW(h as _, WM_MOUSEMOVE, 0, x);
            // `wait` ミリ秒あとにマウスが動き、そのすぐあとに画面が空く
            let later = |screen: &OwnedHandle, x, wait| {
                let screen = screen.as_raw_handle() as isize;
                std::thread::spawn(move || {
                    std::thread::sleep(ms(wait));
                    PostMessageW(h as _, WM_MOUSEMOVE, 0, x);
                    ReleaseSemaphore(screen as _, 1, null_mut());
                })
            };
            paint(&screen);
            // モニターの本物の更新の間隔は使わない (とても速いモニターだと、先に待たない)
            STATE.with_borrow_mut(|s| {
                let w = s.main.as_mut().unwrap();
                (w.pace.works, w.period, w.looked) = (vec![ms(2.0); KEEP], P, Some(Instant::now()));
            });

            // 操作中: 待つ間に来た 2 も入る (PC がとても混んでいると、先に待つのをやめることがあるので、何回か試す)
            let ok = (0..5).any(|_| {
                moved(1);
                let t = later(&screen, 2, 20.0);
                let seen = paint(&screen);
                t.join().unwrap();
                seen.ends_with(&[1, 2])
            });
            assert!(ok);

            // 再生中: 待たずに描き始めて、描くところで待つ
            playing(true);
            moved(3);
            let t = later(&screen, 4, 200.0);
            assert_eq!(paint(&screen).last(), Some(&3));
            t.join().unwrap();
            playing(false);

            // 画面が空く前に別窓の知らせが来ても、待たない
            let other = MSG { hwnd: std::ptr::without_provenance_mut(1), message: WM_PAINT, ..std::mem::zeroed() };
            let t = Instant::now();
            assert!(!message(&other) && t.elapsed() < ms(50.0));

            // スワップチェーンが作り直されたら、新しいほうで待つ
            let new = gate(1);
            let t = Instant::now();
            Pacer.wait(h, true, new.as_raw_handle());
            assert!(t.elapsed() < ms(500.0));
            STATE.with_borrow(|s| {
                let w = s.main.as_ref().unwrap();
                assert!(w.is(h, new.as_raw_handle()) && !w.is(h, screen.as_raw_handle()) && w.taken);
            });
            DestroyWindow(hwnd);
        }
    }

    #[test]
    fn heavy_now_and_then_does_not_flip_the_order() {
        // 25 枚に 1 枚くらい重い: 最近の 32 枚に 2 枚入ったり入らなかったりする。順は入れ替わり続けない
        let mut p = Pace::default();
        let heavy = |i: usize| i * 7919 % 100 < 4;
        let (mut flips, mut last) = (0, false);
        for i in 0..3000 {
            p.works = (0..KEEP).map(|k| ms(if heavy(i + k) { 11.0 } else { 5.0 })).collect();
            let now = p.can_hold(P);
            flips += (now != last) as usize;
            last = now;
        }
        assert!(flips <= 2, "{flips}");

        // 重いまま操作をやめたら、次の操作では計り直す。軽かったら、覚えている時間をそのまま使う
        p.works = vec![ms(12.0); KEEP];
        p.idle(P);
        (0..8).for_each(|_| {
            assert!(!p.can_hold(P));
            let t = Instant::now();
            p.begin(t);
            p.handed(t + ms(3.0));
        });
        assert!(p.can_hold(P));
        p.idle(P);
        assert!(p.can_hold(P));
    }

    #[test]
    fn refresh_rates() {
        let hz = |hz, exact: f64| 1.0 / period_from(hz, exact).as_secs_f64();
        // 59.94 Hz などは、画面の合成の正確な値を使う
        for (shown, real) in [(59, 59.94), (60, 59.94), (29, 29.97), (23, 23.976), (239, 239.76)] {
            assert!((hz(shown, 1.0 / real) - real).abs() < 1e-3, "{shown}");
        }
        // 合成が別のモニター (60 Hz) に合わせているとき
        assert!((hz(144, 1.0 / 60.0) - 144.0).abs() < 1e-3);
        // モニターのほうが分からないとき、どちらも分からないとき
        assert!((hz(0, 1.0 / 120.0) - 120.0).abs() < 1e-3 && (hz(1, 0.0) - 60.0).abs() < 1e-3);
    }
}
