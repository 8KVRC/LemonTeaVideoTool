//! `wmv_encoder` の、古い Windows 向けの版 (docs/LEGACY.md) の中身: 同じ「WMVideo9 Encoder」を、DirectX Media Object (DMO) として使う。
//!
//! - Media Foundation は Vista から。このエンコーダーは、その前の Windows にも、Windows Media Player と一緒に DMO として入る
//!   (WMV 9 は WMP 9 から、VC-1 (WVC1) は WMP 11 の頃から)
//! - 性質は、新しいものには IPropertyStore で、WMP 9 の頃のものには IPropertyBag で渡す
//! - 順番の決まり・色・B フレームのことは `windows.rs` と同じ

use super::{Kind, Packet, Rate, Settings};
use std::ffi::c_void;
use std::mem::transmute;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU32, Ordering};
use windows_sys::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize};
use windows_sys::core::GUID;

type Hr = i32;
type This = *mut c_void;

/// 100 ナノ秒 (時刻の単位)
const UNITS: i128 = 10_000_000;
const ENCODER: GUID = GUID::from_u128(0xd23b90d0_144f_46bd_841d_59e4eb19dc59);
const MEDIA_OBJECT: GUID = GUID::from_u128(0xd8ad0f58_5494_4102_97c5_ec798e59bcf4);
const PROPERTY_STORE: GUID = GUID::from_u128(0x886d8eeb_8cf2_4446_8d02_cdba1dbdcf99);
const PROPERTY_BAG: GUID = GUID::from_u128(0x55272a00_42cb_11ce_8135_00aa004bb851);
const PRIVATE_DATA: GUID = GUID::from_u128(0x73f0be8e_57f7_4f01_aa66_9f57340cfe0e);
const UNKNOWN: GUID = GUID::from_u128(0x00000000_0000_0000_c000_000000000046);
const MEDIA_BUFFER: GUID = GUID::from_u128(0x59eff8b9_938c_4a26_82f2_95cb84cdc837);
const VIDEO: GUID = GUID::from_u128(0x73646976_0000_0010_8000_00aa00389b71);
const VIDEO_INFO: GUID = GUID::from_u128(0x05589f80_c356_11ce_bf01_00aa0055595a);

/// COM の部品の、`n` 番目の関数 (IUnknown の 3 つから数える)
unsafe fn method(this: This, n: usize) -> usize {
    // SAFETY: 部品の先頭は、関数の表へのポインター
    unsafe { *(*(this as *const *const usize)).add(n) }
}
macro_rules! call {
    ($this:expr, $n:literal, ($($t:ty),*), $($a:expr),*) => {
        transmute::<usize, unsafe extern "system" fn(This, $($t),*) -> Hr>(method($this, $n))($this, $($a),*)
    };
}
fn check(hr: Hr, what: &str) -> Result<(), String> {
    if hr >= 0 { Ok(()) } else { Err(format!("{what} ({hr:#010x})")) }
}

/// 使い終わったら返す部品
struct Com(This);
impl Com {
    fn query(&self, id: &GUID) -> Option<Com> {
        let mut p: This = null_mut();
        // SAFETY: どの部品にもある関数
        let found = unsafe { call!(self.0, 0, (*const GUID, *mut This), id, &mut p) } >= 0 && !p.is_null();
        // (then_some だと、ないときにも Com(null) を作って、返すときに落ちる)
        found.then(|| Com(p))
    }
}
impl Drop for Com {
    fn drop(&mut self) {
        // SAFETY: 1 つ持っている分だけを返す
        unsafe { transmute::<usize, unsafe extern "system" fn(This) -> u32>(method(self.0, 2))(self.0) };
    }
}

/// このスレッドで COM を使う間
struct Session(bool);
impl Session {
    fn start() -> Session {
        // SAFETY: ほかの使い方で始めてあれば断られるだけ (そのまま使える)
        Session(unsafe { CoInitializeEx(null(), COINIT_MULTITHREADED as u32) } >= 0)
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: 始めた回数だけ終える
            unsafe { CoUninitialize() };
        }
    }
}

/// 形 (`DMO_MEDIA_TYPE`)。`format` は `VIDEOINFOHEADER` と、そのうしろのデコーダーの設定
#[repr(C)]
struct MediaType {
    major: GUID,
    sub: GUID,
    fixed: i32,
    temporal: i32,
    sample: u32,
    kind: GUID,
    unknown: This,
    len: u32,
    format: *const u8,
}

fn media_type(four: u32, raw: u32, format: &[u8]) -> MediaType {
    let sub = GUID { data1: four, data2: 0, data3: 0x10, data4: [0x80, 0, 0, 0xaa, 0, 0x38, 0x9b, 0x71] };
    MediaType { major: VIDEO, sub, fixed: (raw > 0) as i32, temporal: (raw == 0) as i32, sample: raw, kind: VIDEO_INFO, unknown: null_mut(), len: format.len() as u32, format: format.as_ptr() }
}

/// `VIDEOINFOHEADER` のバイト列
fn video_info(s: &Settings, bps: u32, bits: u32, four: u32) -> Vec<u8> {
    let (w, h) = (s.width, s.height);
    let mut b: Vec<u8> = [0, 0, w, h, 0, 0, w, h, bps, 0].into_iter().flat_map(u32::to_le_bytes).collect();
    b.extend(((UNITS * s.fps.den() as i128 / s.fps.num() as i128) as i64).to_le_bytes());
    b.extend([40, w, h, 1 | bits << 16, four, w * h * bits / 8, 0, 0, 0, 0].into_iter().flat_map(u32::to_le_bytes));
    b
}

/// 数か ON / OFF の値 (`PROPVARIANT`・`VARIANT`)
#[repr(C)]
struct Variant {
    kind: u16,
    reserved: [u16; 3],
    value: i64,
    #[cfg(target_pointer_width = "64")]
    rest: i64,
}
enum Value {
    Number(i32),
    Flag(bool),
}
impl From<Value> for Variant {
    fn from(v: Value) -> Variant {
        let (kind, value) = match v {
            Value::Number(n) => (3, n as u32 as i64),
            Value::Flag(f) => (11, if f { 0xFFFF } else { 0 }),
        };
        Variant {
            kind,
            reserved: [0; 3],
            value,
            #[cfg(target_pointer_width = "64")]
            rest: 0,
        }
    }
}

/// エンコーダーの性質: 新しい名前 (wmcodecdsp.h)、昔の名前 (wmcodecstrs.h)、なくてもよいか (エンコーダーの版によって、ないもの)
struct Property(#[allow(dead_code)] GUID, u32, &'static str, bool);
const VBR_ENABLED: Property = Property(GUID::from_u128(0xe48d9459_6abe_4eb5_9211_60080c1ab984), 0x14, "_VBRENABLED", false);
const VBR_QUALITY: Property = Property(GUID::from_u128(0xf97b3f3a_9eff_4ac9_8247_35b30eb925f4), 0x15, "_VBRQUALITY", false);
const CRISP: Property = Property(GUID::from_u128(0x2985f772_3af2_4d15_8cfa_8a962ff32040), 0x0b, "_CRISP", true);
const VIDEO_WINDOW: Property = Property(GUID::from_u128(0xc1c96060_76f0_47d4_a875_5bdda90df5e9), 0x0d, "_VIDEOWINDOW", true);
const KEY_DISTANCE: Property = Property(GUID::from_u128(0x18d6f8c5_2416_4d7b_90d7_9f3f21e752b4), 0x0a, "_KEYDIST", true);
const COMPLEXITY: Property = Property(GUID::from_u128(0xd6e48f93_fd47_47a3_9262_8aefb5530332), 0x11, "_COMPLEXITYEX", true);
const B_FRAMES: Property = Property(GUID::from_u128(0x4e91bf89_665a_49da_bb94_88c550cfcd28), 0x30, "_NUMBFRAMES", true);
/// 前と同じ絵でも、コマを書く。既定では何も書かれず、終わりが止まった絵の動画が短くなる
const DUMMY_FRAMES: Property = Property(GUID::from_u128(0x61714bc6_08a1_49d1_b827_a33aada95526), 0x1b, "_PRODUCEDUMMYFRAMES", true);
const THREADS: Property = Property(GUID::from_u128(0x4e91bf89_665a_49da_bb94_88c550cfcd28), 0x3a, "_NUMTHREADS", true);

enum Properties {
    Store(Com),
    Bag(Com),
}
impl Properties {
    fn of(dmo: &Com) -> Option<Properties> {
        dmo.query(&PROPERTY_STORE).map(Properties::Store).or_else(|| dmo.query(&PROPERTY_BAG).map(Properties::Bag))
    }

    fn set(&self, p: &Property, v: Value) -> Result<(), String> {
        #[repr(C)]
        struct Key(GUID, u32);
        let v = Variant::from(v);
        // SAFETY: どちらも、呼んでいる間だけ読まれる
        let hr = unsafe {
            match self {
                Properties::Store(c) => call!(c.0, 6, (*const Key, *const Variant), &Key(p.0, p.1), &v),
                Properties::Bag(c) => {
                    let name: Vec<u16> = p.2.encode_utf16().chain([0]).collect();
                    call!(c.0, 4, (*const u16, *const Variant), name.as_ptr(), &v)
                }
            }
        };
        if p.3 { Ok(()) } else { check(hr, p.2) }
    }
}

/// エンコーダーに渡す・受け取る入れ物 (`IMediaBuffer`)。エンコーダーが持っている間は、こちらが返しても消えない
#[repr(C)]
struct Buffer {
    table: &'static Table,
    refs: AtomicU32,
    len: AtomicU32,
    max: u32,
    data: *mut u8,
}
#[repr(C)]
struct Table {
    query: unsafe extern "system" fn(*mut Buffer, *const GUID, *mut This) -> Hr,
    add: unsafe extern "system" fn(*mut Buffer) -> u32,
    release: unsafe extern "system" fn(*mut Buffer) -> u32,
    set_length: unsafe extern "system" fn(*mut Buffer, u32) -> Hr,
    max_length: unsafe extern "system" fn(*mut Buffer, *mut u32) -> Hr,
    get: unsafe extern "system" fn(*mut Buffer, *mut *mut u8, *mut u32) -> Hr,
}
static TABLE: Table = Table { query, add, release, set_length, max_length, get };

// SAFETY (下の 6 つ): エンコーダーは、返すまでの間だけ、正しい入れ物と書き込めるポインターを渡してくる
unsafe extern "system" fn query(b: *mut Buffer, id: *const GUID, out: *mut This) -> Hr {
    unsafe {
        let g = *id;
        let same = |o: GUID| (g.data1, g.data2, g.data3, g.data4) == (o.data1, o.data2, o.data3, o.data4);
        if same(UNKNOWN) || same(MEDIA_BUFFER) {
            add(b);
            *out = b.cast();
            return 0;
        }
        *out = null_mut();
        0x8000_4002u32 as Hr // E_NOINTERFACE
    }
}
unsafe extern "system" fn add(b: *mut Buffer) -> u32 {
    unsafe { (*b).refs.fetch_add(1, Ordering::Relaxed) + 1 }
}
unsafe extern "system" fn release(b: *mut Buffer) -> u32 {
    unsafe {
        let left = (*b).refs.fetch_sub(1, Ordering::AcqRel) - 1;
        if left == 0 {
            let b = Box::from_raw(b);
            drop(Vec::from_raw_parts(b.data, 0, b.max as usize));
        }
        left
    }
}
unsafe extern "system" fn set_length(b: *mut Buffer, n: u32) -> Hr {
    unsafe {
        if n > (*b).max {
            return 0x8007_0057u32 as Hr; // E_INVALIDARG
        }
        (*b).len.store(n, Ordering::Release);
    }
    0
}
unsafe extern "system" fn max_length(b: *mut Buffer, out: *mut u32) -> Hr {
    unsafe { *out = (*b).max };
    0
}
unsafe extern "system" fn get(b: *mut Buffer, data: *mut *mut u8, len: *mut u32) -> Hr {
    unsafe {
        if !data.is_null() {
            *data = (*b).data;
        }
        if !len.is_null() {
            *len = (*b).len.load(Ordering::Acquire);
        }
    }
    0
}

/// 入れ物の、こちらが持っている分
struct Held(*mut Buffer);
impl Held {
    /// `fill` を入れたもの (空なら、`max` バイトまで受け取れるもの)
    fn new(fill: &[u8], max: usize) -> Held {
        let mut v = Vec::<u8>::with_capacity(max.max(fill.len()).max(1));
        v.extend_from_slice(fill);
        let mut v = std::mem::ManuallyDrop::new(v);
        Held(Box::into_raw(Box::new(Buffer { table: &TABLE, refs: AtomicU32::new(1), len: AtomicU32::new(fill.len() as u32), max: v.capacity() as u32, data: v.as_mut_ptr() })))
    }
}
impl Drop for Held {
    fn drop(&mut self) {
        // SAFETY: 1 つ持っている分だけを返す
        unsafe { release(self.0) };
    }
}

#[repr(C)]
struct Output {
    buffer: *mut Buffer,
    status: u32,
    time: i64,
    long: i64,
}

pub struct Encoder {
    // 解放の順: エンコーダー → 入れ物 → COM
    dmo: Com,
    out: Held,
    header: Vec<u8>,
    size: usize,
    fps: (i128, i128),
    fed: i64,
    _session: Session,
}

impl Encoder {
    pub fn open(s: &Settings) -> Result<Encoder, String> {
        Encoder::open_with(s, Properties::of)
    }

    /// `of`: 性質の渡し方を選ぶもの (試験で、昔の渡し方も確かめる)
    fn open_with(s: &Settings, of: fn(&Com) -> Option<Properties>) -> Result<Encoder, String> {
        let session = Session::start();
        let size = s.width * s.height * 3 / 2;
        // SAFETY: どれも、作ったばかりのこのエンコーダーと、そのための形だけを触る
        unsafe {
            let mut p: This = null_mut();
            check(CoCreateInstance(&ENCODER, null_mut(), CLSCTX_INPROC_SERVER, &MEDIA_OBJECT, &mut p), "エンコーダーを作れません")?;
            let dmo = Com(p);
            let set = of(&dmo).ok_or("設定を渡せません")?;
            set.set(&THREADS, Value::Number(std::thread::available_parallelism().map_or(1, |n| n.get()).clamp(1, 8) as i32))?;
            set.set(&COMPLEXITY, Value::Number(1))?;
            set.set(&B_FRAMES, Value::Number(0))?;
            set.set(&DUMMY_FRAMES, Value::Flag(true))?;
            set.set(&KEY_DISTANCE, Value::Number((s.key_seconds * 1000.0) as i32))?;
            let bps = match s.rate {
                Rate::Quality(q) => {
                    set.set(&VBR_ENABLED, Value::Flag(true))?;
                    set.set(&VBR_QUALITY, Value::Number(q.clamp(1, 100) as i32))?;
                    // 画質を一定にするときは使われないが、書かないと断られる
                    1_000_000
                }
                Rate::Average { bps, buffer_ms } => {
                    set.set(&VBR_ENABLED, Value::Flag(false))?;
                    set.set(&VIDEO_WINDOW, Value::Number(buffer_ms as i32))?;
                    // ビットレートが足りないとき、コマを捨てるのではなく、絵を粗くしてコマを残す
                    set.set(&CRISP, Value::Number(0))?;
                    bps
                }
            };
            let i420 = u32::from_le_bytes(*b"I420");
            let input = video_info(s, 0, 12, i420);
            check(call!(dmo.0, 8, (u32, *const MediaType, u32), 0, &media_type(i420, size, &input), 0), "入力の形")?;
            let four = u32::from_le_bytes(match s.kind {
                Kind::Wmv9 => *b"WMV3",
                Kind::Vc1 => *b"WVC1",
            });
            let mut output = video_info(s, bps, 24, four);
            let header = private_data(&dmo, &media_type(four, 0, &output))?;
            output.extend(&header);
            check(call!(dmo.0, 9, (u32, *const MediaType, u32), 0, &media_type(four, 0, &output), 0), "出力の形")?;
            let (mut most, mut align) = (0u32, 0u32);
            check(call!(dmo.0, 13, (u32, *mut u32, *mut u32), 0, &mut most, &mut align), "出力の形")?;
            call!(dmo.0, 18, (),); // 始める準備 (しなくてもよいもの)
            let out = Held::new(&[], most.max(size) as usize);
            Ok(Encoder { dmo, out, header, size: size as usize, fps: (s.fps.num() as i128, s.fps.den() as i128), fed: 0, _session: session })
        }
    }

    pub fn header(&self) -> &[u8] {
        &self.header
    }

    pub fn push(&mut self, frame: &[u8], packets: &mut Vec<Packet>) -> Result<(), String> {
        if frame.len() != self.size {
            return Err(format!("コマの大きさが違います ({} / {})", frame.len(), self.size));
        }
        const NOT_ACCEPTING: Hr = 0x8004_0204u32 as Hr;
        // キーにしてよいコマ・時刻・長さが入っている
        const FLAGS: u32 = 1 | 2 | 4;
        let time = |n: i64| (n as i128 * UNITS * self.fps.1 / self.fps.0) as i64;
        let (at, long) = (time(self.fed), time(self.fed + 1) - time(self.fed));
        let b = Held::new(frame, 0);
        loop {
            // SAFETY: エンコーダーは、要る間だけ自分で入れ物を持つ
            match unsafe { call!(self.dmo.0, 21, (u32, *mut Buffer, u32, i64, i64), 0, b.0, FLAGS, at, long) } {
                // 先に、できたものを受け取る
                NOT_ACCEPTING => {
                    if self.take(packets)? == 0 {
                        return Err(tr!("エンコーダーが止まりました").into());
                    }
                }
                hr => break check(hr, tr!("コマを渡せません"))?,
            }
        }
        self.fed += 1;
        self.take(packets).map(|_| ())
    }

    pub fn finish(mut self, packets: &mut Vec<Packet>) -> Result<(), String> {
        // SAFETY: 終わりを知らせて、残りを全部受け取る
        unsafe { check(call!(self.dmo.0, 17, (u32), 0), tr!("終われません"))? };
        self.take(packets).map(|_| ())
    }

    /// できたものを、あるだけ受け取る。返すのは、受け取った数
    fn take(&mut self, packets: &mut Vec<Packet>) -> Result<usize, String> {
        let mut n = 0;
        loop {
            // SAFETY: 受け取る入れ物はこちらのもので、読むのはエンコーダーが書き終えたあと
            unsafe {
                set_length(self.out.0, 0);
                let mut o = Output { buffer: self.out.0, status: 0, time: 0, long: 0 };
                let hr = call!(self.dmo.0, 22, (u32, u32, *mut Output, *mut u32), 0, 1, &mut o, &mut 0);
                check(hr, tr!("できたコマを受け取れません"))?;
                let len = (*self.out.0).len.load(Ordering::Acquire) as usize;
                if hr == 1 || len == 0 {
                    return Ok(n);
                }
                let frame = ((o.time as i128 * self.fps.0 * 2 + UNITS * self.fps.1) / (UNITS * self.fps.1 * 2)) as i64;
                packets.push(Packet { frame, key: o.status & 1 != 0, data: std::slice::from_raw_parts((*self.out.0).data, len).to_vec() });
                n += 1;
            }
        }
    }
}

/// デコーダーの設定 (コンテナに書くもの)。出力の形を仮に渡して、エンコーダーに聞く
fn private_data(dmo: &Com, output: &MediaType) -> Result<Vec<u8>, String> {
    let p = dmo.query(&PRIVATE_DATA).ok_or("デコーダーの設定を聞けません")?;
    let what = "デコーダーの設定";
    // SAFETY: 長さを聞いてから、その分だけ受け取る
    unsafe {
        check(call!(p.0, 3, (*const MediaType), output), what)?;
        let mut n = 0u32;
        check(call!(p.0, 4, (*mut u8, *mut u32), null_mut(), &mut n), what)?;
        let mut v = vec![0u8; n as usize];
        check(call!(p.0, 4, (*mut u8, *mut u32), v.as_mut_ptr(), &mut n), what)?;
        v.truncate(n as usize);
        Ok(v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lemonteavideo_core::{ColorSpace, Rational};

    /// エンコーダーにないものを聞いても、落ちずに「ない」と分かる (古い版には IPropertyStore がない)
    #[test]
    fn asking_for_a_missing_part_is_safe() {
        let _session = Session::start();
        let mut p: This = null_mut();
        // SAFETY: 作ったエンコーダーを受け取るだけ
        check(unsafe { CoCreateInstance(&ENCODER, null_mut(), CLSCTX_INPROC_SERVER, &MEDIA_OBJECT, &mut p) }, "エンコーダーを作れません").unwrap();
        let dmo = Com(p);
        assert!(dmo.query(&GUID::from_u128(0x1234_5678_9abc_def0_1234_5678_9abc_def0)).is_none());
        assert!(dmo.query(&PROPERTY_STORE).is_some() && dmo.query(&PROPERTY_BAG).is_some());
    }

    /// 昔の性質の渡し方 (IPropertyBag) でも、どちらの形式も作れる
    #[test]
    fn the_old_way_to_set_properties_works() {
        let (w, h) = (320u32, 240u32);
        for (kind, rate) in [(Kind::Wmv9, Rate::Quality(90)), (Kind::Vc1, Rate::Average { bps: 500_000, buffer_ms: 2000 })] {
            let s = Settings { kind, width: w, height: h, fps: Rational::integer(30), rate, key_seconds: 0.5, color: ColorSpace::Bt601, primaries: ColorSpace::Bt601 };
            let mut e = Encoder::open_with(&s, |d| d.query(&PROPERTY_BAG).map(Properties::Bag)).unwrap();
            assert!(!e.header().is_empty());
            let mut out = Vec::new();
            for n in 0..45u32 {
                let frame: Vec<u8> = (0..w * h * 3 / 2).map(|i| ((i % w) * 3 + i / w * 2 + n * 5) as u8).collect();
                e.push(&frame, &mut out).unwrap();
            }
            e.finish(&mut out).unwrap();
            assert_eq!(out.iter().map(|p| p.frame).collect::<Vec<_>>(), (0..45).collect::<Vec<_>>(), "{kind:?}");
            assert!(out[0].key && out.iter().filter(|p| p.key).count() >= 3, "{kind:?}: キーフレームの間隔");
        }
    }
}
