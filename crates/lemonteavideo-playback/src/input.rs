//! 音声の入力（録音）。
//!
//! 機器が受け付ける形式を排他モードで調べて、そのままのビットで受け取る。「自動」は、いちばん上のビット深度と 48 kHz
//! （高いサンプリングレートでは、聞こえない高い所に、機器のノイズが入りやすいため）。
//! 排他モードで開けないときと、ほかのアプリと同時に使うときは、共有モード（Windows の設定の形式）で受け取る。
//! OS に頼る所は、このファイルの `wasapi` にまとめる（ほかの OS に対応するときは、ここを替える）。

use crate::output::DeviceInfo;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

/// 音声の形式
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Format {
    pub rate: u32,
    pub channels: u16,
    /// 有効なビット数（16・24・32）
    pub bits: u16,
    pub float: bool,
}

impl Format {
    /// 1 フレームのバイト数（隙間なく詰めたとき。24-bit は 3 バイト）
    pub fn block(self) -> usize {
        self.channels as usize * self.bits as usize / 8
    }

    pub fn depth_label(self) -> &'static str {
        match (self.bits, self.float) {
            (32, true) => "32-bit float",
            (32, _) => tr!("32-bit 整数"),
            (24, _) => tr!("24-bit 整数"),
            _ => tr!("16-bit 整数"),
        }
    }

    /// 例: 24-bit 整数 / 192 kHz / 2 ch
    pub fn label(self) -> String {
        format!("{} / {} / {} ch", self.depth_label(), crate::output::rate_label(self.rate), self.channels)
    }

    /// 上の形式ほど大きい。24-bit 以上であることを先に見て、サンプリングレート、ビット深度の順
    /// （16-bit の 192 kHz より、24-bit の 96 kHz を上と見る）
    fn rank(self) -> (bool, u32, u16, bool) {
        (self.bits >= 24, self.rate, self.bits, self.float)
    }
}

/// 機器が受け付ける形式
#[derive(Clone, Debug)]
pub struct Support {
    /// 排他モードで受け付ける形式（上のものから順）
    pub list: Vec<Format>,
    /// Windows の設定の形式（共有モードの形式）
    pub shared: Format,
    /// 排他モードで使えない理由
    pub refused: Option<String>,
}

impl Support {
    /// 機器の上限の形式
    pub fn top(&self) -> Option<Format> {
        self.list.first().copied()
    }

    /// 自動で選ぶ形式を、使いたいものから順に
    fn usual(&self) -> Vec<Format> {
        let mut v = self.list.clone();
        v.sort_by_key(|f| {
            // 48 kHz がなければ、それより高い中で低いもの、それもなければ、低い中で高いもの
            let rate = if f.rate >= USUAL { f.rate - USUAL } else { 1 << 24 | (USUAL - f.rate) };
            (f.channels != self.shared.channels, f.bits < 24, rate, std::cmp::Reverse((f.bits, f.float, f.channels)))
        });
        v
    }

    /// 自動で選ぶ形式（いちばん上のビット深度と 48 kHz）
    pub fn auto(&self) -> Option<Format> {
        self.usual().first().copied()
    }
}

/// 自動で使うサンプリングレート
const USUAL: u32 = 48000;

/// 何の形式で開くか
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Want {
    /// いちばん上のビット深度と 48 kHz（排他モード。だめなら共有モード）
    #[default]
    Auto,
    /// 機器の上限の形式（排他モード。だめなら共有モード）
    Top,
    /// Windows の設定の形式で、ほかのアプリと同時に使う（共有モード）
    Shared,
    /// 決めた形式（排他モード。だめなら共有モード）
    Exact(Format),
}

/// 実際に開いた形式
#[derive(Clone, Debug)]
pub struct Info {
    pub format: Format,
    pub exclusive: bool,
    /// 望んだとおりに開けなかった理由
    pub note: Option<String>,
}

/// 受け取った音のまとまり
pub struct Packet<'a> {
    /// `Format` のとおりに詰めたバイト列
    pub data: &'a [u8],
    /// この前で、音が抜けた
    pub gap: bool,
    /// 最初のフレームを録った時刻（高精度の時計。100 ナノ秒の単位）
    pub at: u64,
}

pub type Sink = Box<dyn FnMut(Packet) + Send + 'static>;

/// 開いている入力（捨てると止まる）
pub struct Input {
    pub info: Info,
    state: Arc<State>,
    thread: Option<std::thread::JoinHandle<()>>,
}

#[derive(Default)]
struct State {
    quit: AtomicBool,
    dead: AtomicBool,
    gaps: AtomicU64,
}

impl Input {
    /// 開いて、受け取り始める。`sink` は音声のスレッドで呼ばれる（待たせてはいけない）
    pub fn open(device: &str, want: Want, sink: Sink) -> Result<Input, String> {
        let state = Arc::new(State::default());
        let (tx, rx) = std::sync::mpsc::channel();
        let (d, s) = (device.to_string(), state.clone());
        let thread = std::thread::Builder::new().name("audio-input".into()).spawn(move || wasapi::run(&d, want, sink, &s, &tx)).map_err(|e| e.to_string())?;
        match rx.recv() {
            Ok(Ok(info)) => Ok(Input { info, state, thread: Some(thread) }),
            Ok(Err(e)) => {
                let _ = thread.join();
                Err(e)
            }
            Err(_) => Err(tr!("音声のスレッドが止まりました").into()),
        }
    }

    /// 機器が使えなくなった（外されたなど）
    pub fn lost(&self) -> bool {
        self.state.dead.load(Ordering::Relaxed)
    }

    /// 音が抜けた回数
    pub fn gaps(&self) -> u64 {
        self.state.gaps.load(Ordering::Relaxed)
    }
}

impl Drop for Input {
    fn drop(&mut self) {
        self.state.quit.store(true, Ordering::Release);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// 入力のデバイスの一覧
pub fn list_devices() -> Vec<DeviceInfo> {
    use cpal::traits::HostTrait;
    let Ok(devs) = cpal::default_host().input_devices() else { return Vec::new() };
    devs.filter_map(|d| crate::output::device_info(&d)).collect()
}

/// Windows の既定の入力デバイスの名前
pub fn default_device_name() -> Option<String> {
    use cpal::traits::HostTrait;
    match crate::output::usual("", true) {
        "" => cpal::default_host().default_input_device().and_then(|d| crate::output::device_info(&d)).map(|d| d.name),
        id => list_devices().into_iter().find(|d| d.id == id).map(|d| d.name),
    }
}

/// 機器が受け付ける形式を調べる（機器によっては 1 秒ほど掛かるので、画面のスレッドでは呼ばない）
pub fn support(device: &str) -> Result<Support, String> {
    let d = device.to_string();
    std::thread::spawn(move || wasapi::support(&d)).join().map_err(|_| tr!("音声のスレッドが止まりました").to_string())?
}

/// 排他モードで調べるサンプリングレート
const RATES: [u32; 14] = [768000, 705600, 384000, 352800, 192000, 176400, 96000, 88200, 48000, 44100, 32000, 22050, 16000, 8000];

/// 形式を、上のものから順に並べる。チャンネル数は、Windows の設定と同じものを先に
fn sort(v: &mut Vec<Format>, channels: u16) {
    v.sort_by_key(|f| std::cmp::Reverse((f.channels == channels, f.rank(), f.channels)));
    v.dedup();
}

/// 32-bit の入れ物に入った 24-bit を、3 バイトに詰める
fn pack24(src: &[u8], out: &mut Vec<u8>) {
    out.clear();
    out.reserve(src.len() / 4 * 3);
    for s in src.chunks_exact(4) {
        out.extend_from_slice(&s[1..]);
    }
}

#[cfg(all(windows, not(ltv_legacy)))]
mod wasapi {
    use super::*;
    use crate::output::exclusive::{default_mask, explain, wave_format};
    use crate::output::PcmFormat;
    use std::sync::mpsc::Sender;
    use windows::core::{HSTRING, PCWSTR};
    use windows::Win32::Foundation::{CloseHandle, E_ACCESSDENIED, HANDLE, WAIT_OBJECT_0};
    use windows::Win32::Media::Audio::*;
    use windows::Win32::Media::KernelStreaming::WAVE_FORMAT_EXTENSIBLE;
    use windows::Win32::Media::Multimedia::{KSDATAFORMAT_SUBTYPE_IEEE_FLOAT, WAVE_FORMAT_IEEE_FLOAT};
    use windows::Win32::System::Com::*;
    use windows::Win32::System::Threading::{AvSetMmThreadCharacteristicsW, CreateEventW, WaitForSingleObject};

    /// 1 回に受け取る長さ（100 ナノ秒の単位）。長いほど抜けにくい。機器が受け付けなければ、短い方へ
    const PERIODS: [i64; 3] = [400_000, 200_000, 100_000];

    /// 同じ形式の、機器での入れ方
    fn wires(f: Format) -> &'static [PcmFormat] {
        match (f.bits, f.float) {
            (32, true) => &[PcmFormat::F32],
            (32, _) => &[PcmFormat::I32],
            (24, _) => &[PcmFormat::I24In32, PcmFormat::I24],
            _ => &[PcmFormat::I16],
        }
    }

    fn why(e: &windows::core::Error) -> String {
        if e.code() == E_ACCESSDENIED { tr!("Windows の「プライバシーとセキュリティ」の「マイク」で、デスクトップアプリからのアクセスがオフになっています").into() } else { explain(e) }
    }

    unsafe fn device(id: &str) -> Result<IMMDevice, String> {
        unsafe {
            let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).map_err(|e| why(&e))?;
            let id = crate::output::usual(id, true);
            if id.is_empty() {
                en.GetDefaultAudioEndpoint(eCapture, eConsole).map_err(|_| tr!("入力デバイスがありません").to_string())
            } else {
                en.GetDevice(PCWSTR(HSTRING::from(id).as_ptr())).map_err(|e| tf!("選んだ入力デバイスが見つかりません: {}", why(&e)))
            }
        }
    }

    unsafe fn client(dev: &IMMDevice) -> Result<IAudioClient, String> {
        unsafe { dev.Activate::<IAudioClient>(CLSCTX_ALL, None).map_err(|e| why(&e)) }
    }

    /// Windows の設定の形式（共有モードの形式）と、スピーカーの組
    unsafe fn mix(c: &IAudioClient) -> Result<(Format, u32), String> {
        unsafe {
            let p = c.GetMixFormat().map_err(|e| why(&e))?;
            let w = *p;
            let (mut float, mut mask, mut bits) = (w.wFormatTag as u32 == WAVE_FORMAT_IEEE_FLOAT, default_mask(w.nChannels), w.wBitsPerSample);
            if w.wFormatTag as u32 == WAVE_FORMAT_EXTENSIBLE {
                let x = *(p as *const WAVEFORMATEXTENSIBLE);
                float = { x.SubFormat } == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT;
                mask = x.dwChannelMask;
                bits = x.Samples.wValidBitsPerSample;
            }
            CoTaskMemFree(Some(p as _));
            Ok((Format { rate: w.nSamplesPerSec, channels: w.nChannels, bits, float }, mask))
        }
    }

    pub fn support(id: &str) -> Result<Support, String> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let dev = device(id)?;
            let c = client(&dev)?;
            let (shared, mask) = mix(&c)?;
            let mut chans = vec![shared.channels];
            chans.extend([2, 1].into_iter().filter(|n| *n != shared.channels));
            let (mut list, mut refused) = (Vec::new(), None);
            'all: for ch in chans {
                for rate in RATES {
                    for (bits, float) in [(32, true), (32, false), (24, false), (16, false)] {
                        let f = Format { rate, channels: ch, bits, float };
                        for w in wires(f) {
                            let wf = wave_format(rate, ch, *w, if ch == shared.channels { mask } else { default_mask(ch) });
                            let hr = c.IsFormatSupported(AUDCLNT_SHAREMODE_EXCLUSIVE, &wf.Format, None);
                            if hr.0 == 0 {
                                list.push(f);
                                break;
                            }
                            if hr == AUDCLNT_E_EXCLUSIVE_MODE_NOT_ALLOWED || hr == AUDCLNT_E_DEVICE_IN_USE || hr == AUDCLNT_E_DEVICE_INVALIDATED {
                                refused = Some(why(&windows::core::Error::from(hr)));
                                break 'all;
                            }
                        }
                    }
                }
                // Windows の設定と同じチャンネル数で使えるなら、ほかの数は調べない
                if !list.is_empty() {
                    break;
                }
            }
            sort(&mut list, shared.channels);
            Ok(Support { list, shared, refused })
        }
    }

    struct Opened {
        client: IAudioClient,
        capture: IAudioCaptureClient,
        event: HANDLE,
        wire: PcmFormat,
        info: Info,
    }

    unsafe fn finish(client: IAudioClient, wire: PcmFormat, info: Info) -> windows::core::Result<Opened> {
        unsafe {
            let capture: IAudioCaptureClient = client.GetService()?;
            let event = CreateEventW(None, false, false, PCWSTR::null())?;
            if let Err(e) = client.SetEventHandle(event) {
                let _ = CloseHandle(event);
                return Err(e);
            }
            Ok(Opened { client, capture, event, wire, info })
        }
    }

    /// 排他モードで、この形式で開く
    unsafe fn exclusive(dev: &IMMDevice, f: Format, mask: u32) -> Result<Opened, String> {
        unsafe {
            let mut last = tr!("デバイスが受け付ける形式が見つかりません").to_string();
            for w in wires(f) {
                let wf = wave_format(f.rate, f.channels, *w, mask);
                let mut least = 0i64;
                let c = client(dev)?;
                if c.IsFormatSupported(AUDCLNT_SHAREMODE_EXCLUSIVE, &wf.Format, None).0 != 0 {
                    continue;
                }
                let _ = c.GetDevicePeriod(Some(&mut least), None);
                for p in PERIODS.into_iter().filter(|p| *p > least).chain([least]) {
                    let mut c = client(dev)?;
                    let mut r = c.Initialize(AUDCLNT_SHAREMODE_EXCLUSIVE, AUDCLNT_STREAMFLAGS_EVENTCALLBACK, p, p, &wf.Format, None);
                    if r.as_ref().is_err_and(|e| e.code() == AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED) {
                        // 機器の都合のよい長さにそろえて、作り直す
                        let n = c.GetBufferSize().unwrap_or(0) as f64;
                        let p = (10_000_000.0 * n / f.rate as f64 + 0.5) as i64;
                        c = client(dev)?;
                        r = c.Initialize(AUDCLNT_SHAREMODE_EXCLUSIVE, AUDCLNT_STREAMFLAGS_EVENTCALLBACK, p, p, &wf.Format, None);
                    }
                    match r.and_then(|_| finish(c, *w, Info { format: f, exclusive: true, note: None })) {
                        Ok(o) => return Ok(o),
                        Err(e) => {
                            last = why(&e);
                            if [AUDCLNT_E_DEVICE_IN_USE, AUDCLNT_E_EXCLUSIVE_MODE_NOT_ALLOWED, AUDCLNT_E_DEVICE_INVALIDATED, E_ACCESSDENIED].contains(&e.code()) {
                                return Err(last);
                            }
                        }
                    }
                }
            }
            Err(last)
        }
    }

    /// 共有モードで、Windows の設定の形式で開く
    unsafe fn shared(dev: &IMMDevice, note: Option<String>) -> Result<Opened, String> {
        unsafe {
            let c = client(dev)?;
            let (f, _) = mix(&c)?;
            let wire = match (f.bits, f.float) {
                (32, true) => PcmFormat::F32,
                (32, _) => PcmFormat::I32,
                (24, _) => PcmFormat::I24In32,
                _ => PcmFormat::I16,
            };
            let p = c.GetMixFormat().map_err(|e| why(&e))?;
            let r = c.Initialize(AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_EVENTCALLBACK, 5_000_000, 0, p, None);
            CoTaskMemFree(Some(p as _));
            r.and_then(|_| finish(c, wire, Info { format: f, exclusive: false, note })).map_err(|e| why(&e))
        }
    }

    unsafe fn open(id: &str, want: Want) -> Result<Opened, String> {
        unsafe {
            let dev = device(id)?;
            let list = match want {
                Want::Shared => return shared(&dev, None),
                Want::Auto | Want::Top => {
                    let s = support(id)?;
                    if let Some(e) = s.refused.as_ref().filter(|_| s.list.is_empty()) {
                        return shared(&dev, Some(e.clone()));
                    }
                    if want == Want::Top { s.list } else { s.usual() }
                }
                Want::Exact(f) => vec![f],
            };
            let (f, mask) = mix(&client(&dev)?)?;
            let mut last = tr!("デバイスが受け付ける形式が見つかりません").to_string();
            for x in list {
                match exclusive(&dev, x, if x.channels == f.channels { mask } else { default_mask(x.channels) }) {
                    Ok(o) => return Ok(o),
                    Err(e) => last = e,
                }
            }
            shared(&dev, Some(last))
        }
    }

    pub fn run(id: &str, want: Want, mut sink: Sink, state: &State, tx: &Sender<Result<Info, String>>) {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let o = match open(id, want) {
                Ok(o) => o,
                Err(e) => {
                    let _ = tx.send(Err(e));
                    return;
                }
            };
            let mut task = 0u32;
            let _ = AvSetMmThreadCharacteristicsW(windows::core::w!("Pro Audio"), &mut task);
            if let Err(e) = o.client.Start() {
                let _ = tx.send(Err(why(&e)));
                let _ = CloseHandle(o.event);
                return;
            }
            let _ = tx.send(Ok(o.info.clone()));
            let frame = o.info.format.channels as usize * o.wire.bits().0 as usize / 8;
            let (mut packed, mut quiet) = (Vec::new(), Vec::new());
            let (mut first, mut silent) = (true, 0);
            'run: while !state.quit.load(Ordering::Acquire) {
                if WaitForSingleObject(o.event, 200) != WAIT_OBJECT_0 {
                    // 機器を外すと、エラーではなく合図が来なくなることがある
                    silent += 1;
                    if o.client.GetCurrentPadding().is_err() || silent >= 10 {
                        state.dead.store(true, Ordering::Relaxed);
                        break;
                    }
                    continue;
                }
                silent = 0;
                // 溜まっている分を、全部受け取る
                for _ in 0..64 {
                    let (mut p, mut n, mut flags, mut at) = (std::ptr::null_mut(), 0u32, 0u32, 0u64);
                    if o.capture.GetBuffer(&mut p, &mut n, &mut flags, None, Some(&mut at)).is_err() {
                        state.dead.store(true, Ordering::Relaxed);
                        break 'run;
                    }
                    if n == 0 {
                        break;
                    }
                    let len = n as usize * frame;
                    let raw: &[u8] = if p.is_null() || flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 {
                        quiet.clear();
                        quiet.resize(len, 0);
                        &quiet
                    } else {
                        std::slice::from_raw_parts(p, len)
                    };
                    // 始めた直後の「続いていない」の合図は、抜けではない
                    let gap = !first && flags & AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY.0 as u32 != 0;
                    first = false;
                    if gap {
                        state.gaps.fetch_add(1, Ordering::Relaxed);
                    }
                    if o.wire == PcmFormat::I24In32 {
                        pack24(raw, &mut packed);
                        sink(Packet { data: &packed, gap, at });
                    } else {
                        sink(Packet { data: raw, gap, at });
                    }
                    let _ = o.capture.ReleaseBuffer(n);
                }
            }
            let _ = o.client.Stop();
            let _ = CloseHandle(o.event);
        }
    }
}

#[cfg(ltv_legacy)]
#[path = "input_dsound.rs"]
mod wasapi;

#[cfg(not(windows))]
mod wasapi {
    use super::*;

    pub fn support(_: &str) -> Result<Support, String> {
        Err(tr!("この OS では、まだ録音できません").into())
    }

    pub fn run(_: &str, _: Want, _: Sink, _: &State, tx: &std::sync::mpsc::Sender<Result<Info, String>>) {
        let _ = tx.send(Err(tr!("この OS では、まだ録音できません").into()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_best_format_comes_first() {
        let f = |rate, bits, channels| Format { rate, channels, bits, float: false };
        let mut v = vec![f(48000, 16, 2), f(192000, 16, 2), f(96000, 24, 2), f(44100, 24, 2), f(96000, 16, 2), f(192000, 24, 1), f(96000, 24, 2)];
        sort(&mut v, 2);
        assert_eq!(v, [f(96000, 24, 2), f(44100, 24, 2), f(192000, 16, 2), f(96000, 16, 2), f(48000, 16, 2), f(192000, 24, 1)]);
        assert_eq!(f(96000, 24, 2).block(), 6);

        // 自動: 48 kHz があれば 48 kHz。ビット深度は上のもの
        let s = |list: &[Format]| Support { list: list.to_vec(), shared: f(44100, 16, 2), refused: None };
        assert_eq!(s(&v).auto(), Some(f(96000, 24, 2)));
        assert_eq!(s(&[f(192000, 32, 2), f(96000, 32, 2), f(48000, 32, 2), f(48000, 24, 2), f(44100, 32, 2), f(48000, 16, 2)]).auto(), Some(f(48000, 32, 2)));
        assert_eq!(s(&[f(44100, 24, 2), f(32000, 24, 2)]).auto(), Some(f(44100, 24, 2)));
        assert_eq!(s(&[f(48000, 24, 1), f(44100, 16, 2)]).auto(), Some(f(44100, 16, 2)));
        assert_eq!((s(&v).top(), s(&[]).auto()), (Some(v[0]), None));
    }

    #[test]
    fn packs_24_bit_samples() {
        let mut out = vec![9];
        // 0x123456 を、32-bit の入れ物の上の 24-bit に
        pack24(&[0x00, 0x56, 0x34, 0x12, 0x00, 0xff, 0xff, 0xff], &mut out);
        assert_eq!(out, [0x56, 0x34, 0x12, 0xff, 0xff, 0xff]);
    }
}
