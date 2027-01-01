//! DirectSound の COM の形 (要る関数だけ)。dsound.dll は、使うときに読み込む
use std::ffi::c_void;
use std::sync::OnceLock;
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryA};
use windows_sys::Win32::UI::WindowsAndMessaging::GetDesktopWindow;

type Hr = i32;
type This = *mut c_void;
pub type Each = unsafe extern "system" fn(*const [u8; 16], *const u16, *const u16, *mut c_void) -> i32;

type Create = unsafe extern "system" fn(*const [u8; 16], *mut This, *mut c_void) -> Hr;
type Enumerate = unsafe extern "system" fn(Each, *mut c_void) -> Hr;

pub struct Dll {
    create: Create,
    pub enumerate: Enumerate,
    /// 録音 (ないのは、DirectX 5 より前だけ)
    capture: Option<Create>,
    pub enumerate_capture: Option<Enumerate>,
}

pub fn dll() -> Option<&'static Dll> {
    static D: OnceLock<Option<Dll>> = OnceLock::new();
    // SAFETY: 関数の型は dsound.h の宣言と同じ
    D.get_or_init(|| unsafe {
        let m = LoadLibraryA(c"dsound.dll".as_ptr().cast());
        if m.is_null() {
            return None;
        }
        // 8 は DirectX 8 から。入れたままの 2000 (DirectX 7) では、前のものを使う (ここで呼ぶ関数は、番号も働きも同じ)
        let create = GetProcAddress(m, c"DirectSoundCreate8".as_ptr().cast()).or_else(|| GetProcAddress(m, c"DirectSoundCreate".as_ptr().cast()))?;
        let capture = GetProcAddress(m, c"DirectSoundCaptureCreate8".as_ptr().cast()).or_else(|| GetProcAddress(m, c"DirectSoundCaptureCreate".as_ptr().cast()));
        Some(Dll {
            create: std::mem::transmute(create),
            enumerate: std::mem::transmute(GetProcAddress(m, c"DirectSoundEnumerateW".as_ptr().cast())?),
            capture: capture.map(|f| std::mem::transmute(f)),
            enumerate_capture: GetProcAddress(m, c"DirectSoundCaptureEnumerateW".as_ptr().cast()).map(|f| std::mem::transmute(f)),
        })
    })
    .as_ref()
}

#[repr(C)]
struct WaveFormat {
    tag: u16,
    channels: u16,
    rate: u32,
    bytes_per_sec: u32,
    align: u16,
    bits: u16,
    extra: u16,
}
#[repr(C)]
struct BufferDesc {
    size: u32,
    flags: u32,
    bytes: u32,
    reserved: u32,
    format: *const WaveFormat,
    algorithm: [u8; 16],
}

/// 関数の表の `n` 番目 (IUnknown の 3 つから数える)
unsafe fn method(this: This, n: usize) -> usize {
    // SAFETY: COM の部品の先頭は、関数の表へのポインター
    unsafe { *(*(this as *const *const usize)).add(n) }
}
macro_rules! call {
    ($this:expr, $n:literal, ($($t:ty),*), $($a:expr),*) => {
        std::mem::transmute::<usize, unsafe extern "system" fn(This, $($t),*) -> Hr>(method($this, $n))($this, $($a),*)
    };
}

pub struct Buffer {
    device: This,
    buffer: This,
}

fn check(hr: Hr, what: &str) -> Result<(), String> {
    if hr >= 0 { Ok(()) } else { Err(format!("DirectSound: {what} ({hr:#010x})")) }
}

impl Buffer {
    pub fn open(guid: Option<[u8; 16]>, channels: u16, rate: u32, bytes: u32) -> Result<Buffer, String> {
        let d = dll().ok_or("DirectSound がありません")?;
        // SAFETY: 表の番号は dsound.h の並び。作れたものは Drop で返す
        unsafe {
            let mut b = Buffer { device: std::ptr::null_mut(), buffer: std::ptr::null_mut() };
            check((d.create)(guid.as_ref().map_or(std::ptr::null(), |g| g), &mut b.device, std::ptr::null_mut()), "開けません")?;
            const PRIORITY: u32 = 2;
            check(call!(b.device, 6, (*mut c_void, u32), GetDesktopWindow(), PRIORITY), "使い方を決められません")?;
            let align = channels * 2;
            let format = WaveFormat { tag: 1, channels, rate, bytes_per_sec: rate * align as u32, align, bits: 16, extra: 0 };
            // 正確な位置・ほかの窓が前でも鳴らす・ソフトウェアのバッファ
            let desc = BufferDesc { size: size_of::<BufferDesc>() as u32, flags: 0x10000 | 0x8000 | 0x8, bytes, reserved: 0, format: &format, algorithm: [0; 16] };
            check(call!(b.device, 3, (*const BufferDesc, *mut This, *mut c_void), &desc, &mut b.buffer, std::ptr::null_mut()), "バッファを作れません")?;
            b.write(0, bytes, |_| 0)?;
            Ok(b)
        }
    }

    /// 今鳴っている所と、そこから先なら書いてよい所 (バイト)
    pub fn position(&self) -> Result<(u32, u32), String> {
        let (mut play, mut write) = (0u32, 0u32);
        // SAFETY: どちらも書き込める
        unsafe {
            let mut st = 0u32;
            check(call!(self.buffer, 9, (*mut u32), &mut st), "様子が分かりません")?;
            if st & 2 != 0 {
                return Err("DirectSound: 機器を失いました".into());
            }
            check(call!(self.buffer, 4, (*mut u32, *mut u32), &mut play, &mut write), "位置が分かりません")?;
        }
        Ok((play, write))
    }

    /// `at` から `bytes` だけ書く (輪の終わりで頭に戻る)。`f` は、書く分の先頭からの番号の値
    pub fn write(&self, at: u32, bytes: u32, f: impl Fn(usize) -> i16) -> Result<(), String> {
        let (mut a, mut an, mut b, mut bn) = (std::ptr::null_mut::<c_void>(), 0u32, std::ptr::null_mut::<c_void>(), 0u32);
        // SAFETY: Lock が返した 2 つの範囲だけに書いて、Unlock で返す
        unsafe {
            check(call!(self.buffer, 11, (u32, u32, *mut *mut c_void, *mut u32, *mut *mut c_void, *mut u32, u32), at, bytes, &mut a, &mut an, &mut b, &mut bn, 0), "書けません")?;
            let n = an as usize / 2;
            for i in 0..n {
                a.cast::<i16>().add(i).write(f(i));
            }
            for i in 0..if b.is_null() { 0 } else { bn as usize / 2 } {
                b.cast::<i16>().add(i).write(f(n + i));
            }
            call!(self.buffer, 19, (*mut c_void, u32, *mut c_void, u32), a, an, b, bn);
        }
        Ok(())
    }

    pub fn play(&self) -> Result<(), String> {
        const LOOPING: u32 = 1;
        // SAFETY: 引数は値だけ
        unsafe { check(call!(self.buffer, 12, (u32, u32, u32), 0, 0, LOOPING), "鳴らせません") }
    }

    /// 失った機器を取り戻す
    pub fn restore(&self) -> bool {
        std::thread::sleep(std::time::Duration::from_millis(50));
        // SAFETY: 引数のない呼び出し
        unsafe { std::mem::transmute::<usize, unsafe extern "system" fn(This) -> Hr>(method(self.buffer, 20))(self.buffer) >= 0 }
    }
}

/// `WAVEFORMATEXTENSIBLE` (24-bit・float・3ch 以上のとき) のバイト列。16-bit の 2ch までは、昔からの形
fn format_bytes(rate: u32, channels: u16, bits: u16, float: bool) -> Vec<u8> {
    let align = channels * bits / 8;
    let plain = bits == 16 && channels <= 2;
    let mut b = Vec::with_capacity(40);
    b.extend((if plain { 1u16 } else { 0xFFFE }).to_le_bytes());
    b.extend(channels.to_le_bytes());
    b.extend(rate.to_le_bytes());
    b.extend((rate * align as u32).to_le_bytes());
    b.extend(align.to_le_bytes());
    b.extend(bits.to_le_bytes());
    b.extend((if plain { 0u16 } else { 22 }).to_le_bytes());
    if !plain {
        b.extend(bits.to_le_bytes());
        b.extend((if channels == 1 { 4u32 } else { (1 << channels) - 1 }).to_le_bytes());
        // KSDATAFORMAT_SUBTYPE_PCM・IEEE_FLOAT
        b.extend((if float { 3u32 } else { 1 }).to_le_bytes());
        b.extend([0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71]);
    }
    b
}

#[repr(C)]
struct CaptureDesc {
    size: u32,
    flags: u32,
    bytes: u32,
    reserved: u32,
    format: *const u8,
}

/// 録音の輪。1 秒分をためる
pub struct Capture {
    device: This,
    buffer: This,
    ring: u32,
    /// 1 フレームのバイト数と、1 秒のフレーム数
    block: u32,
    rate: u32,
    /// 次に読む所と、前に読んだ時刻
    at: u32,
    last: std::time::Instant,
}

/// 読み取った分
pub struct Got<'a> {
    pub data: &'a [u8],
    /// この前で、音が抜けた (読むのが 1 秒以上遅れて、輪が一回りした)
    pub gap: bool,
    /// 最初のフレームが、今から何秒前の音か
    pub ago: f64,
}

impl Capture {
    pub fn open(guid: Option<[u8; 16]>, rate: u32, channels: u16, bits: u16, float: bool) -> Result<Capture, String> {
        let create = dll().and_then(|d| d.capture).ok_or("DirectSound の録音がありません")?;
        let block = channels as u32 * bits as u32 / 8;
        let format = format_bytes(rate, channels, bits, float);
        let mut c = Capture { device: std::ptr::null_mut(), buffer: std::ptr::null_mut(), ring: rate * block, block, rate, at: 0, last: std::time::Instant::now() };
        // SAFETY: 表の番号は dsound.h の並び。作れたものは Drop で返す
        unsafe {
            check(create(guid.as_ref().map_or(std::ptr::null(), |g| g), &mut c.device, std::ptr::null_mut()), "録音の機器を開けません")?;
            // 機器がその形式で録れなければ、Windows に直してもらう (DSCBCAPS_WAVEMAPPED)
            let mut hr = 0;
            for flags in [0, 0x8000_0000] {
                let desc = CaptureDesc { size: size_of::<CaptureDesc>() as u32, flags, bytes: c.ring, reserved: 0, format: format.as_ptr() };
                hr = call!(c.device, 3, (*const CaptureDesc, *mut This, *mut c_void), &desc, &mut c.buffer, std::ptr::null_mut());
                if hr >= 0 {
                    break;
                }
            }
            check(hr, "この形式では録音できません")?;
        }
        Ok(c)
    }

    pub fn start(&mut self) -> Result<(), String> {
        const LOOPING: u32 = 1;
        self.last = std::time::Instant::now();
        // SAFETY: 引数は値だけ
        unsafe { check(call!(self.buffer, 9, (u32), LOOPING), "録音を始められません") }
    }

    /// たまっている分を渡す (輪の終わりをまたぐときは 2 回)
    pub fn read(&mut self, f: &mut dyn FnMut(Got)) -> Result<(), String> {
        let (mut now, mut safe) = (0u32, 0u32);
        // SAFETY: Lock が返した 2 つの範囲だけを読んで、Unlock で返す
        unsafe {
            check(call!(self.buffer, 4, (*mut u32, *mut u32), &mut now, &mut safe), "録音の位置が分かりません")?;
            let late = self.last.elapsed().as_secs_f64() > 0.95;
            self.last = std::time::Instant::now();
            let n = (safe + self.ring - self.at) % self.ring / self.block * self.block;
            if n == 0 {
                return Ok(());
            }
            // 録っている所から、読む頭までの長さ
            let mut behind = (now + self.ring - self.at) % self.ring;
            let (mut a, mut an, mut b, mut bn) = (std::ptr::null_mut::<c_void>(), 0u32, std::ptr::null_mut::<c_void>(), 0u32);
            check(call!(self.buffer, 8, (u32, u32, *mut *mut c_void, *mut u32, *mut *mut c_void, *mut u32, u32), self.at, n, &mut a, &mut an, &mut b, &mut bn, 0), "録音を読めません")?;
            for (i, (p, len)) in [(a, an), (b, bn)].into_iter().enumerate() {
                if !p.is_null() && len > 0 {
                    f(Got { data: std::slice::from_raw_parts(p.cast::<u8>(), len as usize), gap: late && i == 0, ago: behind as f64 / (self.block * self.rate) as f64 });
                    behind = behind.saturating_sub(len);
                }
            }
            call!(self.buffer, 11, (*mut c_void, u32, *mut c_void, u32), a, an, b, bn);
            self.at = (self.at + n) % self.ring;
        }
        Ok(())
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        // SAFETY: 作れたものだけを、止めてから返す (Stop は 10、Release は 2)
        unsafe {
            for p in [self.buffer, self.device] {
                if !p.is_null() {
                    let f = |n: usize| std::mem::transmute::<usize, unsafe extern "system" fn(This) -> u32>(method(p, n))(p);
                    if p == self.buffer {
                        f(10);
                    }
                    f(2);
                }
            }
        }
    }
}

impl Drop for Buffer {
    fn drop(&mut self) {
        // SAFETY: 作れたものだけを、止めてから返す (Stop は 18、Release は 2)
        unsafe {
            for p in [self.buffer, self.device] {
                if !p.is_null() {
                    let f = |n: usize| std::mem::transmute::<usize, unsafe extern "system" fn(This) -> u32>(method(p, n))(p);
                    if p == self.buffer {
                        f(18);
                    }
                    f(2);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_are_written_as_windows_expects() {
        let b = format_bytes(48000, 2, 16, false);
        assert_eq!((b.len(), &b[..4], b[12], b[14]), (18, &[1, 0, 2, 0][..], 4, 16));
        let b = format_bytes(96000, 2, 24, false);
        assert_eq!((b.len(), &b[..2], b[12], &b[16..26]), (40, &[0xFE, 0xFF][..], 6, &[22, 0, 24, 0, 3, 0, 0, 0, 1, 0][..]));
    }
}
