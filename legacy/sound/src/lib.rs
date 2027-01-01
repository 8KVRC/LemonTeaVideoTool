//! DirectSound で音を鳴らす。本家の cpal と同じ呼び方で、本体 (`lemonteavideo-playback`) が使っているものだけを持つ。
//!
//! - 16-bit・48 kHz・2ch で出す (Windows のミキサーが、機器の形式に直す)。2000 のミキサーが確かに受け取れる形にしている
//! - 輪になったバッファ (200 ms) に、今鳴っている所の先の 100 ms まで書き続ける。遅れは、書いた所と鳴っている所の差で、毎回知らせる
//! - 録音と、遅れの分かる再生は、`Capture`・`Buffer` を直に使う (`lemonteavideo-playback` の `input_dsound.rs`・`speaker_dsound.rs`)
//! - dsound.dll は、あるかを調べてから使う (DirectX の入っていない PC でも、音なしで動くように)

mod com;

pub use com::{Buffer, Capture, Got};
use com::*;
use std::ffi::c_void;
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant as Now};

pub const RATE: u32 = 48_000;
const CHANNELS: u16 = 2;
/// 輪の長さと、先に書いておく長さ (ミリ秒)
const RING_MS: u32 = 200;
const AHEAD_MS: u32 = 100;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ErrorKind {
    DeviceNotAvailable,
    StreamInvalidated,
    HostUnavailable,
    Other,
}

#[derive(Clone, Debug)]
pub struct Error(ErrorKind, String);

impl Error {
    pub fn kind(&self) -> ErrorKind {
        self.0
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.1)
    }
}
impl std::error::Error for Error {}
type Result<T> = std::result::Result<T, Error>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum SampleFormat {
    F32,
    F64,
    I32,
    I24,
    I16,
}

/// 24-bit (この版では使わない。呼ぶ側の型のため)
#[derive(Clone, Copy, Debug, Default)]
pub struct I24(pub i32);

pub trait FromSample<S> {
    fn from_sample(s: S) -> Self;
}
pub trait SizedSample: Copy + Default + Send + 'static {
    fn to_i16(self) -> i16;
}
macro_rules! sample {
    ($($t:ty: $from:expr, $to:expr;)*) => { $(
        impl FromSample<f32> for $t { fn from_sample(s: f32) -> Self { let f: fn(f32) -> $t = $from; f(s) } }
        impl SizedSample for $t { fn to_i16(self) -> i16 { let f: fn($t) -> i16 = $to; f(self) } }
    )* };
}
fn short(x: f32) -> i16 {
    (x.clamp(-1.0, 1.0) * 32767.0).round() as i16
}
sample! {
    f32: |s| s, short;
    f64: |s| s as f64, |s| short(s as f32);
    i16: short, |s| s;
    i32: |s| (s.clamp(-1.0, 1.0) as f64 * 2_147_483_647.0) as i32, |s| (s >> 16) as i16;
    I24: |s| I24((s.clamp(-1.0, 1.0) * 8_388_607.0) as i32), |s| (s.0 >> 8) as i16;
}

#[derive(Clone, Debug)]
pub struct StreamConfig {
    pub channels: u16,
    pub sample_rate: u32,
}

#[derive(Clone, Debug)]
pub struct SupportedStreamConfig(StreamConfig);

impl SupportedStreamConfig {
    pub fn sample_rate(&self) -> u32 {
        self.0.sample_rate
    }
    pub fn channels(&self) -> u16 {
        self.0.channels
    }
    pub fn sample_format(&self) -> SampleFormat {
        SampleFormat::I16
    }
}
impl From<SupportedStreamConfig> for StreamConfig {
    fn from(c: SupportedStreamConfig) -> Self {
        c.0
    }
}

#[derive(Clone, Debug)]
pub struct DeviceId(String);
impl DeviceId {
    pub fn id(&self) -> &str {
        &self.0
    }
}
#[derive(Clone, Debug)]
pub struct DeviceDescription(String);
impl DeviceDescription {
    pub fn name(&self) -> &str {
        &self.0
    }
}

/// 出力の機器。`guid` が None は、既定の機器
#[derive(Clone, Debug)]
pub struct Device {
    guid: Option<[u8; 16]>,
    name: String,
}

pub struct Host(());
pub fn default_host() -> Host {
    Host(())
}

/// 音を頼んだ時刻と、それが鳴る時刻
#[derive(Clone, Copy, Debug)]
pub struct StreamInstant(Duration);
impl StreamInstant {
    pub fn saturating_duration_since(&self, o: StreamInstant) -> Duration {
        self.0.saturating_sub(o.0)
    }
}
#[derive(Clone, Copy, Debug)]
pub struct OutputStreamTimestamp {
    pub callback: StreamInstant,
    pub playback: StreamInstant,
}
#[derive(Clone, Debug)]
pub struct OutputCallbackInfo(OutputStreamTimestamp);
impl OutputCallbackInfo {
    pub fn timestamp(&self) -> OutputStreamTimestamp {
        self.0
    }
}

/// 鳴らしているもの。捨てると止まる
pub struct Stream {
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

pub mod traits {
    use super::*;

    pub trait HostTrait {
        fn output_devices(&self) -> Result<std::vec::IntoIter<Device>>;
        fn input_devices(&self) -> Result<std::vec::IntoIter<Device>>;
        fn default_output_device(&self) -> Option<Device>;
        fn default_input_device(&self) -> Option<Device>;
    }

    impl HostTrait for Host {
        fn output_devices(&self) -> Result<std::vec::IntoIter<Device>> {
            Ok(list(false).into_iter())
        }
        fn input_devices(&self) -> Result<std::vec::IntoIter<Device>> {
            Ok(list(true).into_iter())
        }
        fn default_output_device(&self) -> Option<Device> {
            // 列挙の先頭 (GUID なし) が既定。名前は、今の既定の機器のものにはならない
            let all = list(false);
            (!all.is_empty()).then(|| Device { guid: None, name: all.into_iter().next().map(|d| d.name).unwrap_or_default() })
        }
        fn default_input_device(&self) -> Option<Device> {
            let all = list(true);
            (!all.is_empty()).then(|| Device { guid: None, name: all.into_iter().next().map(|d| d.name).unwrap_or_default() })
        }
    }

    pub trait DeviceTrait {
        fn id(&self) -> Result<DeviceId>;
        fn description(&self) -> Result<DeviceDescription>;
        fn default_output_config(&self) -> Result<SupportedStreamConfig>;
        fn build_output_stream<T: SizedSample>(&self, config: StreamConfig, data: impl FnMut(&mut [T], &OutputCallbackInfo) + Send + 'static, error: impl FnMut(Error) + Send + 'static, timeout: Option<Duration>) -> Result<Stream>;
    }

    impl DeviceTrait for Device {
        fn id(&self) -> Result<DeviceId> {
            Ok(DeviceId(self.guid.map_or_else(|| "dsound".into(), |g| g.iter().map(|b| format!("{b:02x}")).collect())))
        }
        fn description(&self) -> Result<DeviceDescription> {
            Ok(DeviceDescription(self.name.clone()))
        }
        fn default_output_config(&self) -> Result<SupportedStreamConfig> {
            Ok(SupportedStreamConfig(StreamConfig { channels: CHANNELS, sample_rate: RATE }))
        }
        fn build_output_stream<T: SizedSample>(&self, config: StreamConfig, data: impl FnMut(&mut [T], &OutputCallbackInfo) + Send + 'static, error: impl FnMut(Error) + Send + 'static, _timeout: Option<Duration>) -> Result<Stream> {
            let (stop, guid) = (Arc::new(AtomicBool::new(false)), self.guid);
            let (ready, opened) = std::sync::mpsc::channel();
            let quit = stop.clone();
            // DirectSound の部品は、作ったスレッドで使い切る
            let thread = std::thread::Builder::new().name("DirectSound".into()).spawn(move || run(guid, config, data, error, &quit, ready)).map_err(|e| Error(ErrorKind::Other, e.to_string()))?;
            match opened.recv() {
                Ok(Ok(())) => Ok(Stream { stop, thread: Some(thread) }),
                Ok(Err(e)) => Err(e),
                Err(_) => Err(Error(ErrorKind::Other, "音のスレッドが始まりません".into())),
            }
        }
    }

    pub trait StreamTrait {
        /// 作ったときから鳴っている
        fn play(&self) -> Result<()>;
    }
    impl StreamTrait for Stream {
        fn play(&self) -> Result<()> {
            Ok(())
        }
    }
}

/// 機器の名前 (`id`) から、DirectSound の番号 (None は既定の機器)
pub fn guid_of(id: &str) -> Option<[u8; 16]> {
    let b: Vec<u8> = (0..id.len() / 2).filter_map(|i| u8::from_str_radix(id.get(i * 2..i * 2 + 2)?, 16).ok()).collect();
    b.try_into().ok().filter(|_| id.len() == 32)
}

/// 出力 (`input` なら録音) の機器。先頭の「プライマリ サウンド ドライバ」(既定) は入れない
fn list(input: bool) -> Vec<Device> {
    unsafe extern "system" fn each(guid: *const [u8; 16], name: *const u16, _module: *const u16, out: *mut c_void) -> i32 {
        // SAFETY: out は下の Vec。name は 0 で終わる
        unsafe {
            if !guid.is_null() {
                let n = (0..).take_while(|&i| *name.add(i) != 0).count();
                (*(out as *mut Vec<Device>)).push(Device { guid: Some(guid.read_unaligned()), name: String::from_utf16_lossy(std::slice::from_raw_parts(name, n)) });
            }
        }
        1
    }
    let mut v: Vec<Device> = Vec::new();
    if let Some(d) = dll() {
        if let Some(f) = if input { d.enumerate_capture } else { Some(d.enumerate) } {
            // SAFETY: each は v が生きている間だけ呼ばれる
            unsafe { f(each, (&raw mut v).cast()) };
        }
    }
    v
}

/// 次に書く所と、まだ鳴っていない分の長さ。書くのが遅れて追い越されていたら、書いてよい所まで進める (輪の古い音を、もう一度鳴らさない)
fn catch_up(at: u32, play: u32, write: u32, ring: u32, ahead: u32) -> (u32, u32) {
    let filled = (at + ring - play) % ring;
    if filled <= ahead { (at, filled) } else { (write, (write + ring - play) % ring) }
}

/// 音のスレッド: 輪の空いた所に書き続ける
fn run<T: SizedSample>(guid: Option<[u8; 16]>, config: StreamConfig, mut data: impl FnMut(&mut [T], &OutputCallbackInfo), mut error: impl FnMut(Error), quit: &AtomicBool, ready: std::sync::mpsc::Sender<Result<()>>) {
    let frame = config.channels as u32 * 2;
    let ring = config.sample_rate * RING_MS / 1000 * frame;
    let ahead = config.sample_rate * AHEAD_MS / 1000 * frame;
    let out = match Buffer::open(guid, config.channels, config.sample_rate, ring) {
        Ok(b) => b,
        Err(e) => {
            let _ = ready.send(Err(Error(ErrorKind::DeviceNotAvailable, e)));
            return;
        }
    };
    let _ = ready.send(Ok(()));
    raise_priority();
    let start = Now::now();
    let mut buf: Vec<T> = Vec::new();
    let (mut at, mut playing) = (0u32, false); // 次に書く所
    while !quit.load(Ordering::Acquire) {
        let (play, write) = match out.position() {
            Ok(p) => p,
            // 機器を抜いた・ほかのアプリに取られた: 取り戻せなければ終わる
            Err(_) if out.restore() => {
                playing = false;
                continue;
            }
            Err(e) => {
                error(Error(ErrorKind::DeviceNotAvailable, e));
                return;
            }
        };
        let mut filled = 0;
        if playing {
            (at, filled) = catch_up(at, play, write, ring, ahead);
        }
        let want = ahead.saturating_sub(filled) / frame * frame;
        if want >= config.sample_rate / 100 * frame {
            buf.clear();
            buf.resize((want / 2) as usize, T::default());
            let now = start.elapsed();
            let wait = Duration::from_secs_f64(filled as f64 / frame as f64 / config.sample_rate as f64);
            data(&mut buf, &OutputCallbackInfo(OutputStreamTimestamp { callback: StreamInstant(now), playback: StreamInstant(now + wait) }));
            if out.write(at, want, |i| buf[i].to_i16()).is_ok() {
                at = (at + want) % ring;
            }
            if !playing {
                playing = out.play().is_ok();
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// 今のスレッドを、音のために優先する
pub fn raise_priority() {
    use windows_sys::Win32::System::Threading::*;
    // SAFETY: 引数は今のスレッドだけ
    unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn late_writing_skips_ahead() {
        assert_eq!(catch_up(100, 80, 90, 400, 200), (100, 20));
        assert_eq!(catch_up(20, 380, 390, 400, 200), (20, 40), "輪の終わりをまたぐ");
        assert_eq!(catch_up(100, 110, 130, 400, 200), (130, 20), "追い越された");
    }

    #[test]
    fn only_real_numbers_are_devices() {
        assert_eq!(guid_of("none"), None);
        assert_eq!(guid_of(&"0a".repeat(16)), Some([10; 16]));
    }
}
