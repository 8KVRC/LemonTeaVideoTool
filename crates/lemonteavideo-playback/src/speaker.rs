//! 録音しながら流す伴奏の出力。共有モードで流して、伴奏の何秒目がいつ鳴ったかを、入力（`input::Packet::at`）と同じ時計で答える。
//! 伴奏は、読み込んである音（`Speaker::start`）でも、その場で作る音（`Speaker::live`。音声編集の再生）でもよい。
//!
//! 入力と出力は、別々に溜めながら動くので、「始めた時刻」を比べるだけでは数十ミリ秒ずれる。出力の機器には「今鳴っているのは何フレーム目か」を
//! 時刻と一緒に聞けて、入力の音には「このフレームを受け取った時刻」が付いてくる。2 つを突き合わせれば、伴奏の頭が録音の何フレーム目かが決まる。
//! 出力のプラグイン（LTV）と ASIO のドライバーには、時刻を聞けない。代わりに、音を頼まれた時刻と、向こうの言う遅れから求める（`open_told`）。
//! OS に頼る所は、このファイルの `wasapi` にまとめる。

use crate::output::{self, Callback, DeviceInfo};
use lemonteavideo_media::asio;
use lemonteavideo_plugin::ltv::AudioOutputStream;
use std::sync::{Arc, Mutex};
use std::sync::atomic::Ordering::{Acquire, Relaxed, Release};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64};

/// 鳴らす音（`rate` は、機器の共有モードのもの。左右）
#[derive(Clone)]
pub struct Sound {
    pub rate: u32,
    pub data: Arc<[Vec<f32>; 2]>,
}

impl Sound {
    pub fn len(&self) -> i64 {
        self.data[0].len() as i64
    }

    pub fn is_empty(&self) -> bool {
        self.data[0].is_empty()
    }
}

/// 流すもの
enum Source {
    /// 読み込んである音と、流し始めるフレーム、音を出し始めるフレーム（それより前は、時計だけを進めて無音にする）
    Sound(Sound, i64, i64),
    /// その場で作る音。サンプリングレートとチャンネル数を受け取って、作る関数を返す
    Live(Box<dyn FnOnce(u32, usize) -> Callback + Send>),
}

struct State {
    quit: AtomicBool,
    dead: AtomicBool,
    done: AtomicBool,
    volume: AtomicU32,
    /// 音の 0 フレーム目が鳴った（鳴る）時刻（100 ナノ秒）。はじめの 0.3 秒ほどを平均したもの。分かるまで `i64::MIN`
    zero: AtomicI64,
    /// 同じものの、いちばん新しい値（機器の時計のずれが分かる）
    late: AtomicI64,
    /// 途切れて、伴奏が遅れた回数と、遅れの合計（100 ナノ秒）
    breaks: AtomicU64,
    jumped: AtomicI64,
    /// 渡した音が聞こえるまで（100 ナノ秒）。`zero`・`late` に入っていない分（出力のプラグイン・ASIO のドライバーの、自分で言う遅れ）
    wait: AtomicI64,
    /// 最後に音を頼まれた時刻（出力のプラグイン・ASIO のドライバー）
    beat: AtomicI64,
}

impl State {
    fn new(volume: f32) -> State {
        State { quit: false.into(), dead: false.into(), done: false.into(), volume: volume.to_bits().into(), zero: i64::MIN.into(), late: i64::MIN.into(), breaks: 0.into(), jumped: 0.into(), wait: 0.into(), beat: 0.into() }
    }
}

/// 伴奏の時計（録音を書くスレッドに渡す）
#[derive(Clone)]
pub struct Clock(Arc<State>);

impl Clock {
    /// 音の 0 フレーム目が鳴った時刻（流し始めて 0.3 秒ほどで分かる）
    pub fn zero(&self) -> Option<i64> {
        Some(self.0.zero.load(Acquire)).filter(|z| *z != i64::MIN).map(|z| z + self.0.wait.load(Relaxed))
    }

    /// 今の見方での `zero`（途切れて遅れた分も入っている。今鳴っている所を知るのに使う）
    pub fn late(&self) -> Option<i64> {
        Some(self.0.late.load(Acquire)).filter(|z| *z != i64::MIN).map(|z| z + self.0.wait.load(Relaxed))
    }

    /// `late` から、途切れて遅れた分を除いたもの。`zero` との差は、機器の時計と PC の時計のずれ
    pub fn steady(&self) -> Option<i64> {
        self.late().map(|z| z - self.0.jumped.load(Acquire))
    }

    /// 決まった時刻のもの（試験用）
    pub fn fixed(zero: i64, late: i64) -> Clock {
        Clock(Arc::new(State { zero: zero.into(), late: late.into(), ..State::new(1.0) }))
    }
}

/// 流している間の出力
pub struct Speaker {
    pub rate: u32,
    state: Arc<State>,
    thread: Option<std::thread::JoinHandle<()>>,
    /// 出力のプラグイン・ASIO のドライバーで流しているとき
    stream: Option<Told>,
}

/// 鳴った時刻は聞けないが、遅れを自分で言う出力
enum Told {
    Plugin(AudioOutputStream),
    Asio(asio::Stream),
}

impl Told {
    fn open(device: &str, rate: u32, make: &dyn Fn(u32, usize) -> Callback) -> Result<Told, String> {
        match asio::parse(device) {
            Some(key) => asio::Stream::open(key, &[rate], true, make).map(Told::Asio),
            None => output::plugin_stream(device, rate, make).map(Told::Plugin),
        }
    }

    fn rate(&self) -> u32 {
        match self {
            Told::Plugin(s) => s.sample_rate,
            Told::Asio(s) => s.opened.rate,
        }
    }

    fn latency(&self) -> u32 {
        match self {
            Told::Plugin(s) => s.latency_frames(),
            Told::Asio(s) => s.latency(),
        }
    }

    /// 使えなくなった。`quiet` は、最後に音を頼まれてからの長さ（100 ナノ秒）
    fn lost(&self, quiet: i64) -> bool {
        match self {
            Told::Plugin(_) => quiet > 20_000_000,
            // 頼まれなくなったら、向こうが、作り直してみてから知らせる
            Told::Asio(s) => s.lost(),
        }
    }
}

/// 流せる機器: WASAPI のものと、出力のプラグイン（LTV）のもの、ASIO のドライバー
pub fn devices() -> Vec<DeviceInfo> {
    let mut v = output::list_devices();
    for (p, name) in output::plugin_output_methods() {
        let list = lemonteavideo_plugin::ltv::list_devices(&p.path, p.id.trim_start_matches("ltv:")).unwrap_or_default();
        v.extend(list.into_iter().map(|d| DeviceInfo { id: output::plugin_device(&p.id, &d.id), name: format!("{name} / {}", d.name) }));
    }
    v.extend(asio::drivers().into_iter().map(|(key, name)| DeviceInfo { id: asio::device(&key), name: format!("ASIO® / {name}") }));
    v
}

/// 遅れを自分で言う出力（`Told`）で流すものか
fn tells(device: &str) -> bool {
    asio::parse(device).is_some() || output::parse_plugin_device(device).is_some()
}

/// 出力の機器（空なら Windows の既定）の、共有モードのサンプリングレート。プラグインと ASIO のドライバーは、少しだけ開いて調べる
/// （ASIO のドライバーは、開くのに時間がかかることがあるので、前に開いたときのものでよい。違っていれば、流すときに分かる）
pub fn rate(device: &str) -> Result<u32, String> {
    if tells(device) {
        if let Some(rate) = asio::parse(device).and_then(asio::known_rate) {
            return Ok(rate);
        }
        return Told::open(device, 48000, &|_, _| Box::new(|b: &mut [f32]| b.fill(0.0))).map(|s| s.rate());
    }
    asio::release(None);
    let id = device.to_string();
    // COM の初期化を、呼んだスレッドに残さない
    std::thread::spawn(move || wasapi::rate(&id)).join().unwrap_or_else(|_| Err(tr!("音声のスレッドが止まりました").into()))
}

/// 今の時刻（`zero`・`input::Packet::at` と同じ、100 ナノ秒の単位）
pub fn now() -> i64 {
    wasapi::now()
}

impl Speaker {
    /// `from` フレーム目から流し始める（負なら、その分だけ無音にしてから頭へ）
    pub fn start(device: &str, sound: Sound, from: i64, volume: f32) -> Result<Speaker, String> {
        Speaker::start_after(device, sound, from, from, volume)
    }

    /// `from` フレーム目から時計を進めて、`sounds` フレーム目から音を出す（始まるまでの秒数を数えてから、伴奏の途中を流すとき）
    pub fn start_after(device: &str, sound: Sound, from: i64, sounds: i64, volume: f32) -> Result<Speaker, String> {
        let rate = sound.rate;
        Speaker::open(device, Source::Sound(sound, from, sounds), rate, volume)
    }

    /// その場で作る音を流す。`make` は、機器のサンプリングレートとチャンネル数を受け取って、音を入れる関数を返す（そのスレッドで呼ぶ）。
    /// `Clock::zero` は、最初に頼んだ音の頭が鳴った時刻。`rate` は望むサンプリングレート（選べるのは、出力のプラグインだけ）
    pub fn live(device: &str, rate: u32, make: impl FnOnce(u32, usize) -> Callback + Send + 'static) -> Result<Speaker, String> {
        Speaker::open(device, Source::Live(Box::new(make)), rate, 1.0)
    }

    fn open(device: &str, source: Source, rate: u32, volume: f32) -> Result<Speaker, String> {
        let state = Arc::new(State::new(volume));
        if tells(device) {
            return open_told(device, source, rate, state);
        }
        // 閉じたばかりの ASIO のドライバーが、同じ機器を占有していることがある
        asio::release(None);
        let (tx, rx) = std::sync::mpsc::channel();
        let (id, s) = (device.to_string(), state.clone());
        let thread = std::thread::Builder::new().name("backing".into()).spawn(move || wasapi::run(&id, source, &s, &tx)).map_err(|e| e.to_string())?;
        match rx.recv() {
            Ok(Ok(rate)) => Ok(Speaker { rate, state, thread: Some(thread), stream: None }),
            Ok(Err(e)) => Err(e),
            Err(_) => Err(tr!("音声のスレッドが止まりました").into()),
        }
    }

    pub fn clock(&self) -> Clock {
        Clock(self.state.clone())
    }

    /// 渡した音が聞こえるまで（フレーム）。出力のプラグイン・ASIO のドライバーの、自分で言う遅れ
    pub fn latency_frames(&self) -> u32 {
        self.stream.as_ref().map_or(0, Told::latency)
    }

    /// 今鳴っている所（秒。流し始めは負のこともある）
    pub fn secs(&self) -> Option<f64> {
        self.clock().late().map(|z| (now() - z) as f64 / 1e7)
    }

    pub fn set_volume(&self, v: f32) {
        self.state.volume.store(v.to_bits(), Relaxed);
    }

    /// 最後まで流れた
    pub fn done(&self) -> bool {
        self.state.done.load(Relaxed)
    }

    /// 機器が使えなくなった
    pub fn lost(&self) -> bool {
        self.state.dead.load(Relaxed) || self.stream.as_ref().is_some_and(|s| s.lost(now() - self.state.beat.load(Relaxed)))
    }

    pub fn breaks(&self) -> u64 {
        self.state.breaks.load(Relaxed)
    }
}

impl Drop for Speaker {
    fn drop(&mut self) {
        self.state.quit.store(true, Release);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// 出力のプラグイン・ASIO のドライバーで流す。機器の時計は聞けないので、「音を頼まれた時刻 + 向こうの言う遅れ」から、鳴った時刻を求める
fn open_told(device: &str, source: Source, rate: u32, state: Arc<State>) -> Result<Speaker, String> {
    let once = Mutex::new(Some(source));
    let bad: Arc<Mutex<Option<String>>> = Arc::default();
    let (s, b) = (state.clone(), bad.clone());
    let make = move |rate: u32, channels: usize| -> Callback {
        let Some(source) = once.lock().unwrap().take() else { return Box::new(|b| b.fill(0.0)) };
        let (from, len) = if let Source::Sound(s, f, _) = &source { (*f, s.len() as f64) } else { (0, f64::INFINITY) };
        let mut give = giver(source, rate, channels, s.clone()).unwrap_or_else(|e| {
            *b.lock().unwrap() = Some(e);
            Box::new(|b: &mut [f32]| b.fill(0.0))
        });
        let (state, mut zero, mut n) = (s.clone(), Zero::default(), from);
        // 頼まれるのは、遅れることはあっても、早すぎることはない。この 0.5 秒でいちばん早いものが、本当の時刻に近い
        // （0.5 ms ほどしか揺れない機器もあれば、頼む間隔が 1〜20 ms とまちまちの機器もある）
        let mut last: std::collections::VecDeque<(i64, i64)> = Default::default();
        Box::new(move |buf: &mut [f32]| {
            let at = now();
            give(buf);
            last.push_back((at, at - (n as f64 / rate as f64 * 1e7).round() as i64));
            while last.len() > 8 && last[0].0 < at - 5_000_000 {
                last.pop_front();
            }
            n += (buf.len() / channels.max(1)) as i64;
            if let Some(z) = last.iter().map(|x| x.1).min() {
                tell(&state, &mut zero, z);
            }
            if n as f64 - state.wait.load(Relaxed) as f64 / 1e7 * rate as f64 >= len {
                state.done.store(true, Relaxed);
            }
            state.beat.store(at, Relaxed);
        })
    };
    let stream = Told::open(device, rate, &make)?;
    // （開くのに何秒もかかるものもあるので、開いたあとから数える）
    state.beat.store(now(), Relaxed);
    if let Some(e) = bad.lock().unwrap().take() {
        return Err(e);
    }
    let rate = stream.rate();
    state.wait.store((stream.latency() as f64 / rate.max(1) as f64 * 1e7).round() as i64, Relaxed);
    Ok(Speaker { rate, state, thread: None, stream: Some(stream) })
}

/// 機器の入れ物に、次の音を入れる関数
fn giver(source: Source, rate: u32, channels: usize, state: Arc<State>) -> Result<Callback, String> {
    Ok(match source {
        Source::Sound(s, ..) if s.rate != rate => return Err(tr!("出力先のサンプリングレートが変わりました。もう一度試してください").into()),
        Source::Sound(s, from, sounds) => {
            // 途中から出すときは、いきなり大きな音にしない（頭からなら、そのまま）
            let (mut next, glide) = (from, 200.0 / rate as f32);
            let mut vol = if sounds > 0 { 0.0 } else { f32::from_bits(state.volume.load(Relaxed)) };
            Box::new(move |buf: &mut [f32]| {
                let to = f32::from_bits(state.volume.load(Relaxed));
                for f in buf.chunks_exact_mut(channels) {
                    if next >= sounds || sounds <= 0 {
                        vol += (to - vol) * glide;
                    }
                    let at = |c: usize| if next >= sounds.max(0) { s.data[c].get(next as usize).copied().unwrap_or(0.0) * vol } else { 0.0 };
                    let (l, r) = (at(0), at(1));
                    f.fill(0.0);
                    if channels == 1 {
                        f[0] = (l + r) * 0.5;
                    } else {
                        (f[0], f[1]) = (l, r);
                    }
                    next += 1;
                }
            })
        }
        Source::Live(make) => make(rate, channels),
    })
}

/// 0 フレーム目の時刻の、新しい見積もり `z` を入れて、時計に出す
fn tell(state: &State, zero: &mut Zero, z: i64) {
    if zero.add(z) {
        state.breaks.fetch_add(1, Relaxed);
    }
    if let Some(s) = zero.settled {
        if state.zero.load(Relaxed) == i64::MIN {
            state.zero.store(s, Release);
        }
        state.jumped.store(zero.jumped, Release);
        state.late.store(zero.now().unwrap_or(s), Release);
    }
}

/// 「0 フレーム目の時刻」の見積もりを、はじめのうちに落ち着かせる。途切れて大きく動いたら true
#[derive(Default)]
struct Zero {
    first: Vec<i64>,
    settled: Option<i64>,
    last: i64,
    /// 途切れて動いた分の合計
    jumped: i64,
    /// いちばん新しい方のいくつか
    recent: std::collections::VecDeque<i64>,
}

impl Zero {
    const ENOUGH: usize = 24;

    fn add(&mut self, z: i64) -> bool {
        if self.settled.is_none() {
            self.first.push(z);
            if self.first.len() >= Self::ENOUGH {
                let mut v = self.first.clone();
                v.sort_unstable();
                self.settled = Some(v[v.len() / 2]);
            }
            self.last = z;
            return false;
        }
        let jump = (z - self.last).abs() > 40_000;
        if jump {
            self.jumped += z - self.now().unwrap_or(self.last);
        }
        self.last = z;
        if jump {
            self.recent.clear();
        }
        self.recent.push_back(z);
        if self.recent.len() > Self::ENOUGH * 2 {
            self.recent.pop_front();
        }
        jump
    }

    /// 新しい方の真ん中（1 回ごとの値は、1 ms ほど揺れる）
    fn now(&self) -> Option<i64> {
        let mut v: Vec<i64> = self.recent.iter().copied().collect();
        v.sort_unstable();
        v.get(v.len() / 2).copied()
    }
}

#[cfg(windows)]
mod wasapi {
    use super::*;
    use crate::output::exclusive::explain;
    use std::sync::mpsc::Sender;
    use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
    use windows::Win32::Media::Audio::*;
    use windows::Win32::Media::KernelStreaming::WAVE_FORMAT_EXTENSIBLE;
    use windows::Win32::Media::Multimedia::{KSDATAFORMAT_SUBTYPE_IEEE_FLOAT, WAVE_FORMAT_IEEE_FLOAT};
    use windows::Win32::System::Com::*;
    use windows::Win32::System::Threading::{AvSetMmThreadCharacteristicsW, CreateEventW, WaitForSingleObject};
    use windows::core::{HSTRING, PCWSTR};

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn QueryPerformanceCounter(v: *mut i64) -> i32;
        fn QueryPerformanceFrequency(v: *mut i64) -> i32;
    }

    pub fn now() -> i64 {
        let (mut c, mut f) = (0i64, 0i64);
        // SAFETY: 書き込む先は、どちらも自分の変数
        unsafe {
            QueryPerformanceCounter(&mut c);
            QueryPerformanceFrequency(&mut f);
        }
        let f = f.max(1);
        c / f * 10_000_000 + c % f * 10_000_000 / f
    }

    /// 開いた機器: 形式（レート・チャンネル数）と、そのまま渡す形式の構造体
    struct Mix {
        client: IAudioClient,
        format: *mut WAVEFORMATEX,
        rate: u32,
        channels: usize,
    }

    impl Drop for Mix {
        fn drop(&mut self) {
            unsafe { CoTaskMemFree(Some(self.format as _)) }
        }
    }

    unsafe fn open(id: &str) -> Result<Mix, String> {
        unsafe {
            let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).map_err(|e| explain(&e))?;
            let id = crate::output::usual(id, false);
            let dev = if id.is_empty() { en.GetDefaultAudioEndpoint(eRender, eConsole).map_err(|_| tr!("音を出す機器がありません").to_string())? } else { en.GetDevice(PCWSTR(HSTRING::from(id).as_ptr())).map_err(|e| tf!("選んだ出力先が見つかりません: {}", explain(&e)))? };
            let client = dev.Activate::<IAudioClient>(CLSCTX_ALL, None).map_err(|e| explain(&e))?;
            let format = client.GetMixFormat().map_err(|e| explain(&e))?;
            let w = *format;
            let m = Mix { client, format, rate: w.nSamplesPerSec, channels: w.nChannels as usize };
            let float = w.wFormatTag as u32 == WAVE_FORMAT_IEEE_FLOAT || w.wFormatTag as u32 == WAVE_FORMAT_EXTENSIBLE && { (*(format as *const WAVEFORMATEXTENSIBLE)).SubFormat } == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT;
            if !float || w.wBitsPerSample != 32 {
                return Err(tr!("この出力の形式には対応していません").into());
            }
            Ok(m)
        }
    }

    pub fn rate(id: &str) -> Result<u32, String> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            open(id).map(|m| m.rate)
        }
    }

    pub fn run(id: &str, source: Source, state: &Arc<State>, tx: &Sender<Result<u32, String>>) {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let mut told = Some(tx);
            if let Err(e) = play(id, source, state, &mut told) {
                match told {
                    Some(tx) => _ = tx.send(Err(e)),
                    None => state.dead.store(true, Relaxed),
                }
            }
        }
    }

    unsafe fn play(id: &str, source: Source, state: &Arc<State>, told: &mut Option<&Sender<Result<u32, String>>>) -> Result<(), String> {
        unsafe {
            let why = |e: windows::core::Error| explain(&e);
            let m = open(id)?;
            let (channels, from, len) = (m.channels, if let Source::Sound(_, f, _) = &source { *f } else { 0 }, if let Source::Sound(s, ..) = &source { s.len() as f64 } else { f64::INFINITY });
            let mut give = giver(source, m.rate, channels, state.clone())?;
            // 溜める長さは 60 ms（途切れにくく。遅れは、時計で差し引くので、長くてもよい）
            m.client.Initialize(AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_EVENTCALLBACK, 600_000, 0, m.format, None).map_err(why)?;
            let size = m.client.GetBufferSize().map_err(why)?;
            let render: IAudioRenderClient = m.client.GetService().map_err(why)?;
            let clock: IAudioClock = m.client.GetService().map_err(why)?;
            let unit = clock.GetFrequency().map_err(why)?.max(1) as f64;
            let event = CreateEventW(None, false, false, PCWSTR::null()).map_err(why)?;
            struct Close(windows::Win32::Foundation::HANDLE);
            impl Drop for Close {
                fn drop(&mut self) {
                    unsafe { _ = CloseHandle(self.0) }
                }
            }
            let _close = Close(event);
            m.client.SetEventHandle(event).map_err(why)?;
            let mut fill = |frames: u32| -> windows::core::Result<()> {
                if frames == 0 {
                    return Ok(());
                }
                let p = render.GetBuffer(frames)? as *mut f32;
                give(std::slice::from_raw_parts_mut(p, frames as usize * channels));
                render.ReleaseBuffer(frames, 0)
            };
            fill(size).map_err(why)?;
            let mut task = 0u32;
            let _ = AvSetMmThreadCharacteristicsW(windows::core::w!("Pro Audio"), &mut task);
            m.client.Start().map_err(why)?;
            if let Some(tx) = told.take() {
                let _ = tx.send(Ok(m.rate));
            }
            let mut zero = Zero::default();
            let mut silent = 0;
            while !state.quit.load(Acquire) {
                if WaitForSingleObject(event, 200) != WAIT_OBJECT_0 {
                    silent += 1;
                    if silent >= 10 {
                        state.dead.store(true, Relaxed);
                        break;
                    }
                }
                let Ok(wait) = m.client.GetCurrentPadding() else {
                    state.dead.store(true, Relaxed);
                    break;
                };
                if fill(size - wait).is_err() {
                    state.dead.store(true, Relaxed);
                    break;
                }
                let (mut pos, mut at) = (0u64, 0u64);
                if clock.GetPosition(&mut pos, Some(&mut at)).is_ok() && pos > 0 && at > 0 {
                    silent = 0;
                    let frame = pos as f64 / unit * m.rate as f64 + from as f64;
                    let z = at as i64 - (frame / m.rate as f64 * 1e7).round() as i64;
                    tell(state, &mut zero, z);
                    if frame >= len {
                        state.done.store(true, Relaxed);
                    }
                }
            }
            let _ = m.client.Stop();
            Ok(())
        }
    }
}

#[cfg(not(windows))]
mod wasapi {
    use super::*;

    pub fn now() -> i64 {
        static START: std::sync::LazyLock<std::time::Instant> = std::sync::LazyLock::new(std::time::Instant::now);
        START.elapsed().as_nanos() as i64 / 100
    }

    pub fn rate(_: &str) -> Result<u32, String> {
        Err(tr!("この OS では、まだ使えません").into())
    }

    pub fn run(_: &str, _: Source, _: &State, tx: &std::sync::mpsc::Sender<Result<u32, String>>) {
        let _ = tx.send(Err(tr!("この OS では、まだ使えません").into()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_start_time_settles_and_breaks_are_noticed() {
        let mut z = Zero::default();
        // はじめに変な値が混ざっても、真ん中の値で決める
        for i in 0..Zero::ENOUGH as i64 {
            assert!(!z.add(if i < 3 { 9_000_000 } else { 1_000_000 + i * 10 }));
        }
        assert!((1_000_000..1_000_300).contains(&z.settled.unwrap()));
        // 時計のずれのような、ゆっくりした動きは、途切れではない
        assert!(!z.add(1_000_500) && !z.add(1_003_000));
        assert!(z.add(1_203_000));
        assert!(!z.add(1_203_000));
        // 途切れた分を除くと、時計のずれだけが残る
        assert!((z.now().unwrap() - z.jumped - z.settled.unwrap()).abs() < 5_000, "{} {}", z.now().unwrap(), z.jumped);
    }

    /// 始まるまでの秒数を数えている間は、伴奏の途中からでも鳴らない。鳴り始めは、いきなり大きくならない。頭からなら、そのままの音
    #[test]
    fn it_stays_silent_until_it_is_time() {
        let sound = Sound { rate: 48000, data: Arc::new([vec![0.5; 9600], vec![0.25; 9600]]) };
        let run = |from: i64, sounds: i64, n: usize| {
            let mut b = vec![9.0f32; n * 2];
            giver(Source::Sound(sound.clone(), from, sounds), 48000, 2, Arc::new(State::new(0.5))).unwrap()(&mut b);
            b
        };
        let v = run(1000, 3000, 6000);
        assert!(v[..4000].iter().all(|x| *x == 0.0));
        assert!(v[4000] < 0.01 && v[4100] > v[4050] && (v[11998] - 0.25).abs() < 1e-3 && (v[11999] - 0.125).abs() < 1e-3, "{} {} {}", v[4000], v[4100], v[11998]);
        // 数えずに途中から・頭の前から
        assert!(run(3000, 3000, 6000)[0] < 0.01);
        let v = run(-100, -20, 200);
        assert!(v[..200].iter().all(|x| *x == 0.0) && v[200] == 0.25 && v[201] == 0.125);
    }

    /// 仮想オーディオデバイス（CABLE Input → CABLE Output）で、伴奏の頭が録音の何フレーム目かを当てて、本当の位置と比べる（`--ignored` のときだけ）
    #[test]
    #[ignore]
    fn the_position_is_right_through_a_virtual_cable() {
        use crate::input::{Input, Want, list_devices};
        use crate::output;
        use std::sync::Mutex;
        let find = |v: Vec<output::DeviceInfo>, n: &str| v.into_iter().find(|d| d.name.starts_with(n)).map(|d| d.id);
        let (Some(to), Some(from)) = (find(output::list_devices(), "CABLE Input"), find(list_devices(), "CABLE Output")) else { return println!("仮想オーディオデバイスがない") };
        for want in [Want::Shared, Want::Auto] {
            for _ in 0..3 {
                let r = rate(&to).unwrap();
                // 0.5 秒ごとの、短い雑音
                let mut s = 1u32;
                let x: Vec<f32> = (0..r as usize * 3).map(|i| { s = s.wrapping_mul(1664525).wrapping_add(1013904223); if i % (r as usize / 2) < 480 { (s >> 8) as f32 / (1 << 24) as f32 - 0.5 } else { 0.0 } }).collect();
                let got: Arc<Mutex<(Vec<f32>, Vec<(i64, usize)>)>> = Arc::default();
                let g = got.clone();
                let slot: Arc<Mutex<Option<crate::input::Format>>> = Arc::default();
                let f2 = slot.clone();
                let i = Input::open(&from, want, Box::new(move |p| {
                    let Some(f) = *f2.lock().unwrap() else { return };
                    let mut g = g.lock().unwrap();
                    let n = g.0.len();
                    g.1.push((p.at as i64, n));
                    let w = f.bits as usize / 8;
                    g.0.extend(p.data.chunks_exact(f.block()).map(|b| if f.float { f32::from_le_bytes([b[0], b[1], b[2], b[3]]) } else { let mut v = [0u8; 4]; v[4 - w..].copy_from_slice(&b[..w]); i32::from_le_bytes(v) as f32 / 2147483648.0 }));
                })).unwrap();
                *slot.lock().unwrap() = Some(i.info.format);
                std::thread::sleep(std::time::Duration::from_millis(250));
                let sp = Speaker::start(&to, Sound { rate: r, data: Arc::new([x.clone(), x.clone()]) }, -(r as i64) / 5, 0.5).unwrap();
                std::thread::sleep(std::time::Duration::from_millis(2600));
                let (zero, late) = (sp.clock().zero().unwrap(), sp.clock().late().unwrap());
                drop(sp);
                let fmt = i.info.format;
                drop(i);
                let g = got.lock().unwrap();
                // 録音の 0 フレーム目の時刻
                let mut z: Vec<i64> = g.1.iter().map(|(at, n)| at - (*n as f64 / fmt.rate as f64 * 1e7) as i64).collect();
                z.sort_unstable();
                let start = z[z.len() / 2];
                let guess = (zero - start) as f64 / 1e7 * fmt.rate as f64;
                // 本当の位置: 雑音の出だし
                let hit = g.0.iter().position(|v| v.abs() > 0.01).unwrap() as f64;
                println!("{want:?} {}: 予想 {guess:.0} 本当 {hit:.0} → 差 {:+.2} ms / 出力の時計の動き {:+.2} ms / 入力の時刻のばらつき {:.2} ms", fmt.label(), (hit - guess) / fmt.rate as f64 * 1000.0, (late - zero) as f64 / 1e4, (z[z.len() * 9 / 10] - z[z.len() / 10]) as f64 / 1e4);
            }
        }
    }
}
