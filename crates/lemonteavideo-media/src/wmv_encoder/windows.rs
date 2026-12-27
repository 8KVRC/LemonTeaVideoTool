//! `wmv_encoder` の、Windows の中身: Media Foundation の「WMVideo9 Encoder MFT」。
//!
//! - Media Foundation の関数は `mfplat.dll` から実行のときに読む。Windows の N エディションには入っていないので、
//!   リンクするとアプリそのものが起動しなくなる
//! - 順番に決まりがある: 性質 (VBR か、など) → 入力の形 → 出力の形 (デコーダーの設定 = private data を先に聞いて入れる)
//! - 色 (`MF_MT_YUV_MATRIX` など) は伝えない。BT.709 と書くと、エンコーダーが中で BT.601 に変えてしまう (画素の値が変わる)
//! - B フレームは使わない。WMV (ASF) に書く時刻は 1 つだけで、順番が入れ替わるコマがあると、読むソフトによって 1 コマずれる。
//!   ただし VC-1 は、使わなくても、FFmpeg で読むと 1 コマ遅れて見える (B フレームがあるものとして時刻を直すため。どの VC-1 のファイルでも同じ)。
//!   Windows のデコーダーでは、書いたとおりの時刻になる (確かめた)

use super::{Kind, Packet, Rate, Settings};
use std::ffi::c_void;
use std::mem::ManuallyDrop;
use std::sync::OnceLock;
use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::Media::DxMediaObjects::DMO_MEDIA_TYPE;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize};
use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
use windows::core::{GUID, HRESULT, Interface};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};

/// 100 ナノ秒 (Media Foundation の時刻の単位)
const UNITS: i128 = 10_000_000;

/// `mfplat.dll` の関数
struct Api {
    startup: unsafe extern "system" fn(u32, u32) -> HRESULT,
    shutdown: unsafe extern "system" fn() -> HRESULT,
    media_type: unsafe extern "system" fn(*mut *mut c_void) -> HRESULT,
    sample: unsafe extern "system" fn(*mut *mut c_void) -> HRESULT,
    buffer: unsafe extern "system" fn(u32, *mut *mut c_void) -> HRESULT,
    init_am: unsafe extern "system" fn(*mut c_void, GUID, *mut AM_MEDIA_TYPE) -> HRESULT,
}

fn api() -> Result<&'static Api, String> {
    static API: OnceLock<Option<Api>> = OnceLock::new();
    API.get_or_init(|| {
        let name: Vec<u16> = "mfplat.dll\0".encode_utf16().collect();
        // SAFETY: 名前は 0 で終わる。Windows のフォルダからだけ読み、アプリが終わるまで外さない。関数の型は、Windows の説明書のとおり
        unsafe {
            let m = LoadLibraryExW(name.as_ptr(), std::ptr::null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32);
            if m.is_null() {
                return None;
            }
            let f = |n: &std::ffi::CStr| GetProcAddress(m, n.as_ptr() as *const u8);
            Some(Api {
                startup: std::mem::transmute::<_, unsafe extern "system" fn(u32, u32) -> HRESULT>(f(c"MFStartup")?),
                shutdown: std::mem::transmute::<_, unsafe extern "system" fn() -> HRESULT>(f(c"MFShutdown")?),
                media_type: std::mem::transmute::<_, unsafe extern "system" fn(*mut *mut c_void) -> HRESULT>(f(c"MFCreateMediaType")?),
                sample: std::mem::transmute::<_, unsafe extern "system" fn(*mut *mut c_void) -> HRESULT>(f(c"MFCreateSample")?),
                buffer: std::mem::transmute::<_, unsafe extern "system" fn(u32, *mut *mut c_void) -> HRESULT>(f(c"MFCreateMemoryBuffer")?),
                init_am: std::mem::transmute::<_, unsafe extern "system" fn(*mut c_void, GUID, *mut AM_MEDIA_TYPE) -> HRESULT>(f(c"MFInitAMMediaTypeFromMFMediaType")?),
            })
        }
    })
    .as_ref()
    .ok_or_else(|| "mfplat.dll がありません".into())
}

impl Api {
    fn new<T: Interface>(&self, f: unsafe extern "system" fn(*mut *mut c_void) -> HRESULT) -> windows::core::Result<T> {
        let mut p = std::ptr::null_mut();
        // SAFETY: 成功したときだけ、作られたものを 1 回だけ受け取る
        unsafe {
            f(&mut p).ok()?;
            Ok(T::from_raw(p))
        }
    }

    /// `len` バイトの入れ物が 1 つあるサンプル
    fn sample_of(&self, len: u32) -> windows::core::Result<(IMFSample, IMFMediaBuffer)> {
        let s: IMFSample = self.new(self.sample)?;
        let mut p = std::ptr::null_mut();
        // SAFETY: 上と同じ
        unsafe {
            (self.buffer)(len, &mut p).ok()?;
            let b = IMFMediaBuffer::from_raw(p);
            s.AddBuffer(&b)?;
            Ok((s, b))
        }
    }
}

/// COM と Media Foundation を使っている間
struct Session(&'static Api, bool);

impl Session {
    fn start() -> Result<Session, String> {
        let api = api()?;
        // SAFETY: このスレッドで始めて、`Drop` で終える (別の形で始まっているスレッドなら、そのまま使う)
        unsafe {
            let com = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
            if let Err(e) = (api.startup)(MF_VERSION, MFSTARTUP_NOSOCKET).ok() {
                if com {
                    CoUninitialize();
                }
                return Err(e.message());
            }
            Ok(Session(api, com))
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // SAFETY: `start` で始めた分を終える
        unsafe {
            let _ = (self.0.shutdown)();
            if self.1 {
                CoUninitialize();
            }
        }
    }
}

const fn key(guid: u128, pid: u32) -> PROPERTYKEY {
    PROPERTYKEY { fmtid: GUID::from_u128(guid), pid }
}

// エンコーダーの性質 (Windows SDK の wmcodecdsp.h)
const VBR_ENABLED: PROPERTYKEY = key(0xe48d9459_6abe_4eb5_9211_60080c1ab984, 0x14);
const VBR_QUALITY: PROPERTYKEY = key(0xf97b3f3a_9eff_4ac9_8247_35b30eb925f4, 0x15);
/// なめらかさ (0) と細かさ (100) のどちらを優先するか (MFPKEY_CRISP)
const CRISP: PROPERTYKEY = key(0x2985f772_3af2_4d15_8cfa_8a962ff32040, 0x0b);
const VIDEO_WINDOW: PROPERTYKEY = key(0xc1c96060_76f0_47d4_a875_5bdda90df5e9, 0x0d);
const KEY_DISTANCE: PROPERTYKEY = key(0x18d6f8c5_2416_4d7b_90d7_9f3f21e752b4, 0x0a);
const COMPLEXITY: PROPERTYKEY = key(0xd6e48f93_fd47_47a3_9262_8aefb5530332, 0x11);
const B_FRAMES: PROPERTYKEY = key(0x4e91bf89_665a_49da_bb94_88c550cfcd28, 0x30);
const THREADS: PROPERTYKEY = key(0x4e91bf89_665a_49da_bb94_88c550cfcd28, 0x3a);

pub struct Encoder {
    // 解放の順: エンコーダー → Media Foundation
    mft: IMFTransform,
    header: Vec<u8>,
    size: usize,
    fps: (i128, i128),
    fed: i64,
    out: (IMFSample, IMFMediaBuffer),
    session: Session,
}

fn text(what: &str) -> impl Fn(windows::core::Error) -> String + '_ {
    move |e| format!("{what}: {} ({:#x})", e.message(), e.code().0)
}

impl Encoder {
    pub fn open(s: &Settings) -> Result<Encoder, String> {
        let session = Session::start()?;
        let api = session.0;
        let (fw, fh) = (s.width as u64, s.height as u64);
        // SAFETY: どれも、作ったばかりのこのエンコーダーと、そのための形だけを触る
        unsafe {
            let mft: IMFTransform = CoCreateInstance(&CWMV9EncMediaObject, None, CLSCTX_INPROC_SERVER).map_err(text("エンコーダーを作れません"))?;
            let p: IPropertyStore = mft.cast().map_err(text("設定を渡せません"))?;
            let set = |k: &PROPERTYKEY, v: PROPVARIANT, what: &str| p.SetValue(k, &v).map_err(text(what));
            set(&THREADS, (std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(1, MAX_THREADS) as i32).into(), "スレッドの数")?;
            set(&COMPLEXITY, COMPLEXITY_LEVEL.into(), "細かさ")?;
            set(&B_FRAMES, 0i32.into(), "B フレーム")?;
            set(&KEY_DISTANCE, ((s.key_seconds * 1000.0) as i32).into(), "キーフレームの間隔")?;
            let bps = match s.rate {
                Rate::Quality(q) => {
                    set(&VBR_ENABLED, true.into(), "VBR")?;
                    set(&VBR_QUALITY, (q.clamp(1, 100) as i32).into(), "画質")?;
                    // 画質を一定にするときは使われないが、書かないと断られる
                    1_000_000
                }
                Rate::Average { bps, buffer_ms } => {
                    set(&VBR_ENABLED, false.into(), "VBR")?;
                    set(&VIDEO_WINDOW, (buffer_ms as i32).into(), "ならす長さ")?;
                    // ビットレートが足りないとき、絵を細かく保つためにコマを捨てるのではなく、絵を粗くしてコマを残す
                    set(&CRISP, 0i32.into(), "なめらかさ")?;
                    bps
                }
            };
            let base = |sub: &GUID| -> windows::core::Result<IMFMediaType> {
                let t: IMFMediaType = api.new(api.media_type)?;
                t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
                t.SetGUID(&MF_MT_SUBTYPE, sub)?;
                t.SetUINT64(&MF_MT_FRAME_SIZE, fw << 32 | fh)?;
                t.SetUINT64(&MF_MT_FRAME_RATE, (s.fps.num() as u64) << 32 | s.fps.den() as u64)?;
                t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, 1 << 32 | 1)?;
                t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
                Ok(t)
            };
            let input = base(&MFVideoFormat_I420).map_err(text("入力の形"))?;
            mft.SetInputType(0, &input, 0).map_err(text("入力の形"))?;
            let output = base(&match s.kind {
                Kind::Wmv9 => MFVideoFormat_WMV3,
                Kind::Vc1 => MFVideoFormat_WVC1,
            })
            .map_err(text("出力の形"))?;
            output.SetUINT32(&MF_MT_AVG_BITRATE, bps).map_err(text("ビットレート"))?;
            let header = private_data(api, &mft, &output).map_err(text("デコーダーの設定"))?;
            output.SetBlob(&MF_MT_USER_DATA, &header).map_err(text("デコーダーの設定"))?;
            mft.SetOutputType(0, &output, 0).map_err(text("出力の形"))?;
            let info = mft.GetOutputStreamInfo(0).map_err(text("出力の形"))?;
            let size = s.width as usize * s.height as usize * 3 / 2;
            let out = api.sample_of(info.cbSize.max(size as u32)).map_err(text("メモリ"))?;
            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0).map_err(text(tr!("始められません")))?;
            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0).map_err(text(tr!("始められません")))?;
            Ok(Encoder { mft, header, size, fps: (s.fps.num() as i128, s.fps.den() as i128), fed: 0, out, session })
        }
    }

    pub fn header(&self) -> &[u8] {
        &self.header
    }

    pub fn push(&mut self, frame: &[u8], packets: &mut Vec<Packet>) -> Result<(), String> {
        if frame.len() != self.size {
            return Err(format!("コマの大きさが違います ({} / {})", frame.len(), self.size));
        }
        let time = |n: i64| (n as i128 * UNITS * self.fps.1 / self.fps.0) as i64;
        let fail = text(tr!("コマを渡せません"));
        // SAFETY: 入れ物の中に、その大きさの分だけ写す
        unsafe {
            let (s, b) = self.session.0.sample_of(self.size as u32).map_err(&fail)?;
            let mut p = std::ptr::null_mut();
            b.Lock(&mut p, None, None).map_err(&fail)?;
            std::ptr::copy_nonoverlapping(frame.as_ptr(), p, self.size);
            b.Unlock().and_then(|_| b.SetCurrentLength(self.size as u32)).map_err(&fail)?;
            s.SetSampleTime(time(self.fed)).and_then(|_| s.SetSampleDuration(time(self.fed + 1) - time(self.fed))).map_err(&fail)?;
            loop {
                match self.mft.ProcessInput(0, &s, 0) {
                    Ok(()) => break,
                    // 先に、できたものを受け取る
                    Err(e) if e.code() == MF_E_NOTACCEPTING => {
                        if self.take(packets)? == 0 {
                            return Err(tr!("エンコーダーが止まりました").into());
                        }
                    }
                    Err(e) => return Err(fail(e)),
                }
            }
        }
        self.fed += 1;
        self.take(packets).map(|_| ())
    }

    pub fn finish(mut self, packets: &mut Vec<Packet>) -> Result<(), String> {
        // SAFETY: 終わりを知らせて、残りを全部受け取る
        unsafe {
            self.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0).map_err(text(tr!("終われません")))?;
            self.mft.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0).map_err(text(tr!("終われません")))?;
        }
        self.take(packets).map(|_| ())
    }

    /// できたものを、あるだけ受け取る。返すのは、受け取った数
    fn take(&mut self, packets: &mut Vec<Packet>) -> Result<usize, String> {
        let fail = text(tr!("できたコマを受け取れません"));
        let mut n = 0;
        loop {
            // SAFETY: 受け取る入れ物はこちらで用意し、渡したサンプルの参照は、終わったらこちらで解放する
            unsafe {
                self.out.1.SetCurrentLength(0).map_err(&fail)?;
                self.out.0.DeleteAllItems().map_err(&fail)?;
                let mut o = [MFT_OUTPUT_DATA_BUFFER { dwStreamID: 0, pSample: ManuallyDrop::new(Some(self.out.0.clone())), dwStatus: 0, pEvents: ManuallyDrop::new(None) }];
                let r = self.mft.ProcessOutput(0, &mut o, &mut 0);
                ManuallyDrop::drop(&mut o[0].pSample);
                ManuallyDrop::drop(&mut o[0].pEvents);
                match r {
                    Ok(()) => {}
                    Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(n),
                    Err(e) => return Err(fail(e)),
                }
                let len = self.out.1.GetCurrentLength().map_err(&fail)? as usize;
                let time = self.out.0.GetSampleTime().map_err(&fail)? as i128;
                let frame = ((time * self.fps.0 * 2 + UNITS * self.fps.1) / (UNITS * self.fps.1 * 2)) as i64;
                let key = self.out.0.GetUINT32(&MFSampleExtension_CleanPoint).unwrap_or(0) != 0;
                let mut p = std::ptr::null_mut();
                self.out.1.Lock(&mut p, None, None).map_err(&fail)?;
                let data = std::slice::from_raw_parts(p, len).to_vec();
                self.out.1.Unlock().map_err(&fail)?;
                n += 1;
                packets.push(Packet { frame, key, data });
            }
        }
    }
}

/// デコーダーの設定 (コンテナに書くもの)。出力の形を仮に渡して、エンコーダーに聞く
///
/// # Safety
/// `mft` は WMV 9 のエンコーダー
unsafe fn private_data(api: &Api, mft: &IMFTransform, output: &IMFMediaType) -> windows::core::Result<Vec<u8>> {
    unsafe {
        let mut am = AM_MEDIA_TYPE::default();
        (api.init_am)(output.as_raw(), FORMAT_VideoInfo, &mut am).ok()?;
        // 2 つは同じ形 (名前だけが違う)
        let r = (|| {
            let p: IWMCodecPrivateData = mft.cast()?;
            p.SetPartialOutputType(&mut am as *mut AM_MEDIA_TYPE as *mut DMO_MEDIA_TYPE)?;
            let mut n = 0u32;
            p.GetPrivateData(std::ptr::null_mut(), &mut n)?;
            let mut v = vec![0u8; n as usize];
            p.GetPrivateData(v.as_mut_ptr(), &mut n)?;
            v.truncate(n as usize);
            Ok(v)
        })();
        CoTaskMemFree(Some(am.pbFormat as *const c_void));
        r
    }
}

/// エンコーダーが受け付ける、いちばん多いスレッドの数 (16 では断られる)
const MAX_THREADS: usize = 8;
/// 動きなどをどれだけ細かく調べるか (0〜4)。2 にすると、同じ大きさで PSNR が 0.5 上がるが VMAF は変わらず、時間は 2 倍かかる
const COMPLEXITY_LEVEL: i32 = 1;
