//! この PC の時計の、今の日時（現地の時刻）と、世界標準時との差。それと、音の位置を突き合わせるための、細かい時刻（`ticks`）。

/// 現地の日時
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Local {
    pub year: u16,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
}

impl Local {
    /// ファイルの名前に使う形（20261218-153012）
    pub fn compact(&self) -> String {
        format!("{:04}{:02}{:02}-{:02}{:02}{:02}", self.year, self.month, self.day, self.hour, self.minute, self.second)
    }
}

/// 2026-12-18 15:30:12
impl std::fmt::Display for Local {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:04}-{:02}-{:02} {:02}:{:02}:{:02}", self.year, self.month, self.day, self.hour, self.minute, self.second)
    }
}

/// 今の時刻（100 ナノ秒の単位。始まりは決まっていない）。鳴っている音・録っている音・弾いた鍵の時刻を、どれもこれで答える。
/// Windows では、WASAPI の答える時刻と同じもの
#[cfg(windows)]
pub fn ticks() -> i64 {
    use windows_sys::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
    let (mut c, mut f) = (0i64, 0i64);
    // SAFETY: 書き込む先は、どちらも自分の変数
    unsafe {
        QueryPerformanceCounter(&mut c);
        QueryPerformanceFrequency(&mut f);
    }
    let f = f.max(1);
    c / f * 10_000_000 + c % f * 10_000_000 / f
}

#[cfg(not(windows))]
pub fn ticks() -> i64 {
    static START: std::sync::LazyLock<std::time::Instant> = std::sync::LazyLock::new(std::time::Instant::now);
    START.elapsed().as_nanos() as i64 / 100
}

/// 持っている間、短い待ち（`recv_timeout` など）が、頼んだとおりの長さで終わるようにする。Windows では、頼まないと 15.6 ミリ秒の刻みでしか
/// 起きられない PC がある（音を少しだけ先に作っているときに、間に合わなくなる）
pub struct Fine(());

impl Fine {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Fine {
        #[cfg(windows)]
        {
            use windows_sys::Win32::System::Threading::*;
            static ONCE: std::sync::Once = std::sync::Once::new();
            // Windows 11 は、窓が全部隠れている間、この頼みを聞かないことがある（音は鳴らし続けているのに）。いつでも聞いてもらう
            ONCE.call_once(|| {
                let s = PROCESS_POWER_THROTTLING_STATE { Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION, ControlMask: PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION, StateMask: 0 };
                // SAFETY: s は、呼んでいる間生きていて、大きさも合っている
                unsafe { SetProcessInformation(GetCurrentProcess(), ProcessPowerThrottling, (&s as *const PROCESS_POWER_THROTTLING_STATE).cast(), size_of_val(&s) as u32) };
            });
            // SAFETY: 落とすときに、同じ値で戻す
            unsafe { windows_sys::Win32::Media::timeBeginPeriod(1) };
        }
        Fine(())
    }
}

impl Drop for Fine {
    fn drop(&mut self) {
        #[cfg(windows)]
        // SAFETY: `new` と対
        unsafe {
            windows_sys::Win32::Media::timeEndPeriod(1);
        }
    }
}

/// 今の日時
#[cfg(windows)]
pub fn now() -> Local {
    // SAFETY: t は書き込める SYSTEMTIME
    let t = unsafe {
        let mut t: windows_sys::Win32::Foundation::SYSTEMTIME = std::mem::zeroed();
        windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut t);
        t
    };
    Local { year: t.wYear, month: t.wMonth as u8, day: t.wDay as u8, hour: t.wHour as u8, minute: t.wMinute as u8, second: t.wSecond as u8 }
}

/// 現地の時刻 - 世界標準時（秒。夏時間も入れて、今の差）
#[cfg(windows)]
pub fn utc_offset() -> f64 {
    use windows_sys::Win32::System::Time::{GetTimeZoneInformation, TIME_ZONE_INFORMATION};
    // SAFETY: tz は書き込める TIME_ZONE_INFORMATION
    let (tz, r) = unsafe {
        let mut tz: TIME_ZONE_INFORMATION = std::mem::zeroed();
        let r = GetTimeZoneInformation(&mut tz);
        (tz, r)
    };
    // 2 = TIME_ZONE_ID_DAYLIGHT（夏時間中）。世界標準時 = 現地の時刻 + Bias（分）
    let bias = tz.Bias + if r == 2 { tz.DaylightBias } else { tz.StandardBias };
    -(bias as f64) * 60.0
}

#[cfg(unix)]
fn tm() -> libc::tm {
    // SAFETY: t は読める time_t、tm は書き込める tm
    unsafe {
        let t = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&t, &mut tm);
        tm
    }
}

#[cfg(unix)]
pub fn now() -> Local {
    let t = tm();
    Local { year: (t.tm_year + 1900) as u16, month: (t.tm_mon + 1) as u8, day: t.tm_mday as u8, hour: t.tm_hour as u8, minute: t.tm_min as u8, second: t.tm_sec as u8 }
}

#[cfg(unix)]
pub fn utc_offset() -> f64 {
    tm().tm_gmtoff as f64
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 1970-01-01 からの日数（グレゴリオ暦）
    fn days(y: i64, m: i64, d: i64) -> i64 {
        let y = if m <= 2 { y - 1 } else { y };
        let (era, yoe) = (y.div_euclid(400), y.rem_euclid(400));
        let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
        era * 146097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719468
    }

    #[test]
    fn the_local_time_agrees_with_the_system_clock() {
        let t = now();
        let local = days(t.year as i64, t.month as i64, t.day as i64) * 86400 + t.hour as i64 * 3600 + t.minute as i64 * 60 + t.second as i64;
        let utc = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
        assert!((local - utc - utc_offset() as i64).abs() <= 2, "{t} と、世界標準時 {utc} + {}", utc_offset());
        assert!(utc_offset().abs() <= 15.0 * 3600.0);
    }

    #[test]
    fn the_forms_are_fixed() {
        let t = Local { year: 2026, month: 2, day: 3, hour: 4, minute: 5, second: 6 };
        assert_eq!((t.compact().as_str(), t.to_string().as_str()), ("20260203-040506", "2026-02-03 04:05:06"));
    }
}
