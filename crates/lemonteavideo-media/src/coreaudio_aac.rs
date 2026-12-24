//! CoreAudio AAC: 利用者の PC にある `CoreAudioToolbox.dll`（音楽管理ソフトのデスクトップ版が入れるもの）を直接呼んで AAC を作る。
//!
//! ffmpeg の `aac_at` は Mac 専用なので、Windows ではここで符号化して ADTS にし、ffmpeg では `-c:a copy` で多重化する。
//! DLL は配布できないので、見つかったときだけ使う（`available`）。
//!
//! - 先頭の遅延（priming、2112 サンプル）: 多重化のときに `-itsoffset -2112/rate` を付けると先頭がずれない
//! - 末尾の余り（最後のパケットの埋め草、最大 1023 サンプル）: MP4 / MOV では `-movie_timescale <rate>` で多重化し、
//!   音声トラックの `elst` の長さを元のサンプル数に書き換えると、ぴったりになる（`trim_mp4_audio`）
//!
//! 調べたこと・試作は `docs/prototypes/apple_aac_encoder.rs` と `.claude/agents/convert.md`。

use std::ffi::c_void;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

/// 先頭の遅延（サンプル）。DLL が返す値（`prim`）が取れなければこれ
pub const DEFAULT_PRIMING: u32 = 2112;

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct Asbd {
    sample_rate: f64,
    format_id: u32,
    format_flags: u32,
    bytes_per_packet: u32,
    frames_per_packet: u32,
    bytes_per_frame: u32,
    channels_per_frame: u32,
    bits_per_channel: u32,
    reserved: u32,
}
#[repr(C)]
struct AudioBuffer {
    n_ch: u32,
    size: u32,
    data: *mut c_void,
}
#[repr(C)]
struct AudioBufferList {
    n: u32,
    buf: [AudioBuffer; 1],
}
#[repr(C)]
#[derive(Default, Clone, Copy)]
struct PacketDesc {
    start: i64,
    var_frames: u32,
    size: u32,
}

type ConvRef = *mut c_void;
type InputProc = unsafe extern "C" fn(ConvRef, *mut u32, *mut AudioBufferList, *mut *mut PacketDesc, *mut c_void) -> i32;
type FnNew = unsafe extern "C" fn(*const Asbd, *const Asbd, *mut ConvRef) -> i32;
type FnSet = unsafe extern "C" fn(ConvRef, u32, u32, *const c_void) -> i32;
type FnGet = unsafe extern "C" fn(ConvRef, u32, *mut u32, *mut c_void) -> i32;
type FnGetInfo = unsafe extern "C" fn(ConvRef, u32, *mut u32, *mut u8) -> i32;
type FnFill = unsafe extern "C" fn(ConvRef, InputProc, *mut c_void, *mut u32, *mut AudioBufferList, *mut PacketDesc) -> i32;
type FnDispose = unsafe extern "C" fn(ConvRef) -> i32;

#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn LoadLibraryExW(name: *const u16, file: *mut c_void, flags: u32) -> *mut c_void;
    fn GetProcAddress(m: *mut c_void, name: *const u8) -> *mut c_void;
    #[cfg(test)]
    fn FreeLibrary(m: *mut c_void) -> i32;
}
#[cfg(windows)]
#[link(name = "advapi32")]
unsafe extern "system" {
    fn RegGetValueW(hkey: isize, sub: *const u16, value: *const u16, flags: u32, ty: *mut u32, data: *mut c_void, size: *mut u32) -> i32;
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}
const fn fcc(s: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*s)
}

struct Api {
    new: FnNew,
    set: FnSet,
    get: FnGet,
    get_info: FnGetInfo,
    fill: FnFill,
    dispose: FnDispose,
}
// 関数ポインタだけなのでスレッドをまたいで使ってよい
unsafe impl Send for Api {}
unsafe impl Sync for Api {}

/// レジストリから `InstallDir` を読む（HKEY_LOCAL_MACHINE）
#[cfg(windows)]
fn reg_install_dir(sub: &str) -> Option<PathBuf> {
    const HKLM: isize = 0x8000_0002u32 as i32 as isize;
    const RRF_RT_REG_SZ: u32 = 0x2;
    let (sub, val) = (wide(sub), wide("InstallDir"));
    let mut buf = vec![0u16; 1024];
    let mut size = (buf.len() * 2) as u32;
    let r = unsafe { RegGetValueW(HKLM, sub.as_ptr(), val.as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), buf.as_mut_ptr() as _, &mut size) };
    if r != 0 {
        return None;
    }
    let n = (size as usize / 2).saturating_sub(1);
    Some(PathBuf::from(String::from_utf16_lossy(&buf[..n])))
}

/// `CoreAudioToolbox.dll` を探すフォルダと、中の DLL の署名を確かめるか
///
/// 1. レジストリの `InstallDir` (新しい構成は音楽管理ソフトのフォルダに直接、古い構成は共通のサポートのフォルダ)
/// 2. 決まった場所 (Program Files の下。レジストリが壊れているとき用)
/// 3. exe の隣の `QTfiles64` (入れずに DLL だけを置く形)
///
/// 1 と 2 は管理者しか書き込めない場所なので、そのまま読む。3 は利用者が書き込める場所なので、
/// フォルダの DLL がすべて提供元 (Apple Inc.) か Microsoft の正しい署名のときだけ読む (悪意のある DLL を読まないため)
#[cfg(windows)]
fn candidates() -> Vec<(PathBuf, bool)> {
    let mut v: Vec<(PathBuf, bool)> = ["SOFTWARE\\Apple Computer, Inc.\\iTunes", "SOFTWARE\\Apple Inc.\\Apple Application Support"]
        .iter()
        .filter_map(|k| reg_install_dir(k))
        .map(|d| (d, false))
        .collect();
    for var in ["ProgramW6432", "ProgramFiles"] {
        if let Some(pf) = std::env::var_os(var) {
            let pf = PathBuf::from(pf);
            v.push((pf.join("iTunes"), false));
            v.push((pf.join("Common Files\\Apple\\Apple Application Support"), false));
        }
    }
    if let Some(dir) = std::env::current_exe().ok().and_then(|e| e.parent().map(|d| d.join("QTfiles64"))) {
        v.push((dir, true));
    }
    v
}

/// `CoreAudioToolbox.dll` の場所 (見つからないか、署名を確かめられなければ None)
#[cfg(windows)]
pub fn dll_path() -> Option<PathBuf> {
    find_dll(candidates())
}

#[cfg(windows)]
fn find_dll(cands: Vec<(PathBuf, bool)>) -> Option<PathBuf> {
    cands.into_iter().find_map(|(dir, check)| {
        let p = dir.join("CoreAudioToolbox.dll");
        if !p.is_file() {
            return None;
        }
        if check && !folder_is_signed(&dir) {
            eprintln!("CoreAudio: {} の DLL に提供元の正しい署名がないため使いません", dir.display());
            return None;
        }
        Some(p)
    })
}

/// フォルダの DLL がすべて、提供元か Microsoft の正しい署名か (同梱の実行時ライブラリは「Microsoft Windows」などの名前で署名されている)
#[cfg(windows)]
fn folder_is_signed(dir: &std::path::Path) -> bool {
    let Ok(rd) = std::fs::read_dir(dir) else { return false };
    let dlls: Vec<PathBuf> = rd
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("dll")))
        .collect();
    !dlls.is_empty() && dlls.iter().all(|p| signer(p).is_some_and(|s| s == "Apple Inc." || s == "Microsoft Corporation" || s.starts_with("Microsoft Windows")))
}

/// ファイルの署名を確かめて、正しければ署名した者の名前を返す (失効の確認はネットにつながない)
#[cfg(windows)]
pub fn signer(path: &std::path::Path) -> Option<String> {
    use windows_sys::Win32::Security::Cryptography::{CERT_NAME_SIMPLE_DISPLAY_TYPE, CertGetNameStringW};
    use windows_sys::Win32::Security::WinTrust::*;
    let wpath = wide(&path.to_string_lossy());
    let mut file = WINTRUST_FILE_INFO { cbStruct: size_of::<WINTRUST_FILE_INFO>() as u32, pcwszFilePath: wpath.as_ptr(), ..Default::default() };
    let mut data = WINTRUST_DATA {
        cbStruct: size_of::<WINTRUST_DATA>() as u32,
        dwUIChoice: WTD_UI_NONE,
        fdwRevocationChecks: WTD_REVOKE_NONE,
        dwUnionChoice: WTD_CHOICE_FILE,
        Anonymous: WINTRUST_DATA_0 { pFile: &mut file },
        dwStateAction: WTD_STATEACTION_VERIFY,
        dwProvFlags: WTD_CACHE_ONLY_URL_RETRIEVAL | WTD_REVOCATION_CHECK_NONE,
        ..Default::default()
    };
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    unsafe {
        let ok = WinVerifyTrust(std::ptr::null_mut(), &mut action, &mut data as *mut _ as *mut c_void) == 0;
        let mut name = None;
        if ok {
            let prov = WTHelperProvDataFromStateData(data.hWVTStateData);
            let sgnr = if prov.is_null() { std::ptr::null_mut() } else { WTHelperGetProvSignerFromChain(prov, 0, 0, 0) };
            if !sgnr.is_null() && (*sgnr).csCertChain > 0 {
                let cert = (*(*sgnr).pasCertChain).pCert;
                let mut buf = [0u16; 256];
                let n = CertGetNameStringW(cert, CERT_NAME_SIMPLE_DISPLAY_TYPE, 0, std::ptr::null(), buf.as_mut_ptr(), buf.len() as u32);
                if n > 1 {
                    name = Some(String::from_utf16_lossy(&buf[..n as usize - 1]));
                }
            }
        }
        data.dwStateAction = WTD_STATEACTION_CLOSE;
        WinVerifyTrust(std::ptr::null_mut(), &mut action, &mut data as *mut _ as *mut c_void);
        name
    }
}
#[cfg(not(windows))]
pub fn dll_path() -> Option<PathBuf> {
    None
}

#[cfg(windows)]
fn load() -> Option<Api> {
    let path = dll_path()?;
    unsafe {
        // 依存する DLL は、その DLL のフォルダとシステムのフォルダからだけ読む
        // (LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32。今のフォルダや PATH に置かれた DLL を読まない)
        let h = LoadLibraryExW(wide(&path.to_string_lossy()).as_ptr(), std::ptr::null_mut(), 0x100 | 0x800);
        if h.is_null() {
            return None;
        }
        let sym = |n: &str| {
            let p = GetProcAddress(h, format!("{n}\0").as_ptr());
            (!p.is_null()).then_some(p)
        };
        Some(Api {
            new: std::mem::transmute::<*mut c_void, FnNew>(sym("AudioConverterNew")?),
            set: std::mem::transmute::<*mut c_void, FnSet>(sym("AudioConverterSetProperty")?),
            get: std::mem::transmute::<*mut c_void, FnGet>(sym("AudioConverterGetProperty")?),
            get_info: std::mem::transmute::<*mut c_void, FnGetInfo>(sym("AudioConverterGetPropertyInfo")?),
            fill: std::mem::transmute::<*mut c_void, FnFill>(sym("AudioConverterFillComplexBuffer")?),
            dispose: std::mem::transmute::<*mut c_void, FnDispose>(sym("AudioConverterDispose")?),
        })
    }
}
#[cfg(not(windows))]
fn load() -> Option<Api> {
    None
}

fn api() -> Option<&'static Api> {
    static API: OnceLock<Option<Api>> = OnceLock::new();
    API.get_or_init(load).as_ref()
}

/// この PC で CoreAudio AAC が使えるか（DLL が見つかって読み込めたか）
pub fn available() -> bool {
    api().is_some()
}

/// 入力（f32le のインターリーブ）を少しずつ渡す
struct Input<'a> {
    reader: &'a mut dyn Read,
    ch: u32,
    buf: Vec<f32>,
    bytes: Vec<u8>,
    eof: bool,
    frames_in: u64,
    cancel: Option<&'a AtomicBool>,
    /// 入力の読み取りの失敗・パニック。あれば符号化を失敗にする（途中までの音を「成功」にしない）
    error: Option<String>,
}

/// `input_proc` が失敗を知らせるときに返す値（0 以外なら何でもよい。CoreAudio がそのまま `fill` の戻り値にする）
const INPUT_FAILED: i32 = 0x7265_7272; // 'rerr'

/// CoreAudio から呼ばれる。中でパニックしても C の境界を越えない（越えるとプロセスごと落ちる）ように `catch_unwind` で止め、
/// 失敗として返す
unsafe extern "C" fn input_proc(_c: ConvRef, n: *mut u32, data: *mut AudioBufferList, _d: *mut *mut PacketDesc, user: *mut c_void) -> i32 {
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe { input_step(n, data, user) }));
    match r {
        Ok(st) => st,
        Err(e) => {
            let msg = e.downcast_ref::<&str>().map(|s| s.to_string()).or_else(|| e.downcast_ref::<String>().cloned()).unwrap_or_default();
            unsafe {
                (*(user as *mut Input)).error = Some(tf!("入力の読み取り中に内部エラー (panic): {msg}"));
                *n = 0;
            }
            INPUT_FAILED
        }
    }
}

unsafe fn input_step(n: *mut u32, data: *mut AudioBufferList, user: *mut c_void) -> i32 {
    unsafe {
        let inp = &mut *(user as *mut Input);
        let want = (*n).clamp(1, 8192) as usize;
        let cancelled = inp.cancel.is_some_and(|c| c.load(Ordering::Relaxed));
        if inp.eof || cancelled {
            inp.eof = true;
            *n = 0;
            (*data).buf[0].size = 0;
            return 0;
        }
        let fb = inp.ch as usize * 4;
        inp.bytes.resize(want * fb, 0);
        let mut got = 0;
        while got < inp.bytes.len() {
            match inp.reader.read(&mut inp.bytes[got..]) {
                Ok(0) => break,
                Ok(k) => got += k,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                // 読めなかったのを入力の終わりと見なすと、音声が短いまま成功になる
                Err(e) => {
                    inp.error = Some(tf!("入力を読めません: {e}"));
                    *n = 0;
                    (*data).buf[0].size = 0;
                    return INPUT_FAILED;
                }
            }
        }
        let frames = got / fb;
        if frames == 0 {
            inp.eof = true;
            *n = 0;
            (*data).buf[0].size = 0;
            return 0;
        }
        inp.buf.clear();
        inp.buf.extend(inp.bytes[..frames * fb].chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])));
        inp.frames_in += frames as u64;
        *n = frames as u32;
        (*data).buf[0].n_ch = inp.ch;
        (*data).buf[0].size = (frames * fb) as u32;
        (*data).buf[0].data = inp.buf.as_mut_ptr() as *mut c_void;
        0
    }
}

fn adts(len: usize, rate: u32, ch: u32) -> Option<[u8; 7]> {
    let rates = [96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350];
    let sf = rates.iter().position(|&r| r == rate)? as u8;
    let fl = len + 7;
    Some([0xFF, 0xF1, (1 << 6) | (sf << 2) | ((ch >> 2) as u8 & 1), (((ch & 3) as u8) << 6) | ((fl >> 11) as u8 & 3), (fl >> 3) as u8, (((fl & 7) as u8) << 5) | 0x1F, 0xFC])
}

/// ビットレートの決め方（CoreAudio の `kAudioCodecBitRateControlMode_*` と同じ番号。引数は Mac 版の ffmpeg の `-aac_at_mode` と同じ名前）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    /// 固定ビットレート
    #[default]
    Cbr,
    /// 平均ビットレート
    Abr,
    /// 制約付き可変ビットレート（ビットレートを上限の目安にした VBR）
    Cvbr,
    /// 可変ビットレート（ビットレートの代わりに品質の値で決める）
    Vbr,
}

impl Mode {
    pub const ALL: [Mode; 4] = [Mode::Cbr, Mode::Abr, Mode::Cvbr, Mode::Vbr];
    /// `-aac_at_mode` の値
    pub fn arg(self) -> &'static str {
        match self {
            Mode::Cbr => "cbr",
            Mode::Abr => "abr",
            Mode::Cvbr => "cvbr",
            Mode::Vbr => "vbr",
        }
    }
    /// 画面の表示名
    pub fn label(self) -> &'static str {
        match self {
            Mode::Cbr => tr!("固定ビットレート (CBR)"),
            Mode::Abr => tr!("平均ビットレート (ABR)"),
            Mode::Cvbr => tr!("制約付き可変ビットレート (制約付き VBR)"),
            Mode::Vbr => tr!("可変ビットレート (VBR)"),
        }
    }
    /// ビットレートで大きさを決めるか（VBR は品質の値で決める）
    pub fn uses_bitrate(self) -> bool {
        self != Mode::Vbr
    }
    fn value(self) -> u32 {
        match self {
            Mode::Cbr => 0,
            Mode::Abr => 1,
            Mode::Cvbr => 2,
            Mode::Vbr => 3,
        }
    }
    /// 名前（cbr / abr / cvbr / vbr）か番号（0〜3）。auto・-1 は None（-q:a があれば VBR、なければ CBR）
    fn parse(v: &str) -> Result<Option<Mode>, String> {
        Ok(Some(match v.to_ascii_lowercase().as_str() {
            "cbr" | "0" => Mode::Cbr,
            "abr" | "1" => Mode::Abr,
            "cvbr" | "2" => Mode::Cvbr,
            "vbr" | "3" => Mode::Vbr,
            "auto" | "-1" => return Ok(None),
            _ => return Err(tf!("-aac_at_mode の値が読めません: {v} (cbr / abr / cvbr / vbr)")),
        }))
    }
}

/// 符号化の品質（`-aac_at_quality`）の段階: 0 が最高
pub const QUALITY_LABELS: [&str; 3] = [nt!("最高 (遅い)"), nt!("高"), nt!("中 (速い)")];
/// VBR の品質（`-q:a`）の上限: 0 が最高、これが最低
pub const VBR_Q_MAX: u32 = 14;

/// CoreAudio AAC の符号化の設定。既定は前からの動き（固定ビットレート 320 kbps・符号化の品質は最高）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Settings {
    pub mode: Mode,
    /// bps（VBR では使わない）
    pub bitrate: u32,
    /// 符号化の品質 0〜2（0 が最高）。`-aac_at_quality`
    pub quality: u32,
    /// VBR の品質 0〜14（0 が最高）。`-q:a`
    pub vbr_q: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { mode: Mode::Cbr, bitrate: 320_000, quality: 0, vbr_q: 0 }
    }
}

impl Settings {
    /// ffmpeg の引数から読む: `-b:a`・`-aac_at_mode`・`-aac_at_quality`・`-q:a`（Mac 版の ffmpeg と同じ書き方）。
    /// `stream` を渡すと、その出力の音声の番号の指定（`-b:a:1` など）を先に見る。
    /// モードを書かずに `-q:a` があれば VBR
    pub fn from_args(args: &[String], stream: Option<usize>) -> Result<Settings, String> {
        let find = |key: &str| {
            let per = stream.map(|n| format!("{key}:{n}"));
            per.and_then(|k| args.windows(2).rfind(|w| w[0] == k)).or_else(|| args.windows(2).rfind(|w| w[0] == key)).map(|w| w[1].as_str())
        };
        let mut s = Settings::default();
        if let Some(v) = find("-b:a") {
            s.bitrate = parse_bitrate(v).ok_or_else(|| tf!("ビットレートが読めません: {v}"))?;
        }
        if let Some(v) = find("-aac_at_quality") {
            s.quality = v.parse::<u32>().ok().filter(|q| *q <= 2).ok_or_else(|| tf!("-aac_at_quality の値が読めません: {v} (0〜2)"))?;
        }
        let q = match find("-q:a") {
            Some(v) => Some(v.parse::<f64>().ok().filter(|q| *q >= 0.0).ok_or_else(|| tf!("-q:a の値が読めません: {v} (0〜{VBR_Q_MAX})"))?.round().min(VBR_Q_MAX as f64) as u32),
            None => None,
        };
        s.vbr_q = q.unwrap_or(0);
        s.mode = match find("-aac_at_mode") {
            Some(v) => Mode::parse(v)?,
            None => None,
        }
        .unwrap_or(if q.is_some() { Mode::Vbr } else { Mode::Cbr });
        Ok(s)
    }

    /// ffmpeg の引数（`-c:a aac_at` の後ろに付ける分）。既定の値は書かない（既定なら `-b:a 320k` だけ）
    pub fn to_args(&self) -> Vec<String> {
        let mut a = Vec::new();
        if self.mode != Mode::Cbr {
            a.extend(["-aac_at_mode".to_string(), self.mode.arg().to_string()]);
        }
        if self.mode.uses_bitrate() {
            a.extend(["-b:a".to_string(), format!("{}k", self.bitrate / 1000)]);
        } else {
            a.extend(["-q:a".to_string(), self.vbr_q.to_string()]);
        }
        if self.quality != 0 {
            a.extend(["-aac_at_quality".to_string(), self.quality.to_string()]);
        }
        a
    }

    /// CoreAudio の符号化の品質（kAudioConverterQuality_Max / High / Medium）
    fn codec_quality(&self) -> u32 {
        [0x7F, 0x60, 0x40][self.quality.min(2) as usize]
    }

    /// CoreAudio の VBR の品質（0〜127）。-q:a 0 → 127、1 つごとに 9 ずつ下げる
    fn vbr_quality(&self) -> u32 {
        127 - self.vbr_q.min(VBR_Q_MAX) * 9
    }
}

/// CoreAudio AAC 用の指定（`-aac_at_mode`・`-aac_at_quality`）か。ffmpeg（Windows 版には aac_at がない）に渡すと失敗する
pub fn is_aac_at_option(a: &str) -> bool {
    a == "-aac_at_mode" || a == "-aac_at_quality" || a.starts_with("-aac_at_mode:") || a.starts_with("-aac_at_quality:")
}

/// `320k`・`1.5M`・`320000` を bps に
pub fn parse_bitrate(v: &str) -> Option<u32> {
    let (num, k) = match v.chars().last()? {
        'k' | 'K' => (&v[..v.len() - 1], 1000.0),
        'm' | 'M' => (&v[..v.len() - 1], 1_000_000.0),
        _ => (v, 1.0),
    };
    num.parse::<f64>().ok().filter(|n| *n > 0.0).map(|n| (n * k).round() as u32)
}

/// 符号化の結果
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Encoded {
    /// 元の長さ（サンプル数 / チャンネル）
    pub samples: u64,
    /// 指定したビットレート（bps。指定が使えないときは、使えるうちの近い値。VBR では 0）
    pub bitrate: u32,
    /// できた AAC の平均のビットレート（bps。ADTS のヘッダーを除く）
    pub avg_bitrate: u32,
    /// 先頭の遅延（サンプル）
    pub priming: u32,
    pub packets: u64,
}

/// f32le（インターリーブ）の PCM ファイルを AAC (LC) の ADTS にする。
/// ビットレート（bps）は 64000〜320000 程度。範囲外は使えるうちの近い値にする
pub fn encode_f32_file(input: &Path, rate: u32, ch: u32, settings: &Settings, output: &Path, cancel: Option<&AtomicBool>) -> Result<Encoded, String> {
    let api = api().ok_or(tr!("CoreAudio AAC が見つかりません"))?;
    let hdr_ok = adts(0, rate, ch).is_some();
    if !hdr_ok || !(1..=2).contains(&ch) {
        return Err(tf!("CoreAudio AAC は {rate} Hz・{ch} チャンネルに対応していません"));
    }
    let file = std::fs::File::open(input).map_err(|e| format!("{}: {e}", input.display()))?;
    // 入力のサンプル数（最後まで読めたかを確かめる）
    let expected = file.metadata().map_err(|e| format!("{}: {e}", input.display()))?.len() / (4 * ch as u64);
    let mut reader = std::io::BufReader::new(file);
    encode_reader(&mut reader, expected, rate, ch, settings, output, cancel, api)
}

/// `encode_f32_file` の中身。`expected` は入力のサンプル数（符号化に渡したサンプル数がこれと違えば失敗にする）
#[allow(clippy::too_many_arguments)]
fn encode_reader(reader: &mut dyn Read, expected: u64, rate: u32, ch: u32, settings: &Settings, output: &Path, cancel: Option<&AtomicBool>, api: &Api) -> Result<Encoded, String> {
    let mut out = std::io::BufWriter::new(std::fs::File::create(output).map_err(|e| format!("{}: {e}", output.display()))?);
    unsafe {
        let inf = Asbd {
            sample_rate: rate as f64,
            format_id: fcc(b"lpcm"),
            format_flags: 1 | 8, // 浮動小数点・詰めて並ぶ
            bytes_per_packet: 4 * ch,
            frames_per_packet: 1,
            bytes_per_frame: 4 * ch,
            channels_per_frame: ch,
            bits_per_channel: 32,
            reserved: 0,
        };
        let outf = Asbd { sample_rate: rate as f64, format_id: fcc(b"aac "), frames_per_packet: 1024, channels_per_frame: ch, ..Default::default() };
        let mut conv: ConvRef = std::ptr::null_mut();
        let st = (api.new)(&inf, &outf, &mut conv);
        if st != 0 || conv.is_null() {
            return Err(tf!("CoreAudio AAC を準備できません ({st})"));
        }
        struct Guard(ConvRef, FnDispose);
        impl Drop for Guard {
            fn drop(&mut self) {
                unsafe {
                    (self.1)(self.0);
                }
            }
        }
        let _g = Guard(conv, api.dispose);
        // 符号化の品質（丁寧さ）: kAudioConverterCodecQuality
        let q = settings.codec_quality();
        (api.set)(conv, fcc(b"cdqu"), 4, &q as *const _ as _);
        // ビットレートの決め方: kAudioCodecPropertyBitRateControlMode
        let mode = settings.mode.value();
        let st = (api.set)(conv, fcc(b"acbf"), 4, &mode as *const _ as _);
        if st != 0 {
            return Err(tf!("CoreAudio AAC: {} は使えません ({st})", settings.mode.label()));
        }
        let mut bitrate = 0;
        if settings.mode.uses_bitrate() {
            // 選べるビットレートのうち、指定以下で一番高いもの（モノラルなどで上限が低いとき）
            bitrate = settings.bitrate;
            let mut sz = 0u32;
            let mut writable = 0u8;
            let mut list = Vec::new();
            if (api.get_info)(conv, fcc(b"aebr"), &mut sz, &mut writable) == 0 && sz >= 16 {
                list = vec![0f64; sz as usize / 8];
            }
            if !list.is_empty() && (api.get)(conv, fcc(b"aebr"), &mut sz, list.as_mut_ptr() as _) == 0 {
                let avail: Vec<u32> = list[..sz as usize / 8].chunks(2).map(|p| p.get(1).copied().unwrap_or(p[0]) as u32).filter(|&b| b > 0).collect();
                if let Some(b) = avail.iter().copied().filter(|&b| b <= bitrate).max().or_else(|| avail.iter().copied().min()) {
                    bitrate = b;
                }
            }
            let st = (api.set)(conv, fcc(b"brat"), 4, &bitrate as *const _ as _);
            if st != 0 {
                return Err(tf!("CoreAudio AAC: ビットレート {} kbps は使えません ({st})", bitrate / 1000));
            }
        } else {
            // VBR の品質: kAudioCodecPropertySoundQualityForVBR
            let vq = settings.vbr_quality();
            let st = (api.set)(conv, fcc(b"vbrq"), 4, &vq as *const _ as _);
            if st != 0 {
                return Err(tf!("CoreAudio AAC: VBR の品質 {} は使えません ({st})", settings.vbr_q));
            }
        }
        let mut prim = [0u32; 2];
        let mut sz = 8u32;
        let priming = if (api.get)(conv, fcc(b"prim"), &mut sz, prim.as_mut_ptr() as _) == 0 && prim[0] > 0 { prim[0] } else { DEFAULT_PRIMING };

        let mut inp = Input { reader, ch, buf: Vec::new(), bytes: Vec::new(), eof: false, frames_in: 0, cancel, error: None };
        let mut buf = vec![0u8; 32768];
        let mut packets = 0u64;
        let mut bytes = 0u64;
        loop {
            let mut abl = AudioBufferList { n: 1, buf: [AudioBuffer { n_ch: ch, size: buf.len() as u32, data: buf.as_mut_ptr() as _ }] };
            let mut np: u32 = 1;
            let mut desc = [PacketDesc::default(); 1];
            let st = (api.fill)(conv, input_proc, &mut inp as *mut Input as _, &mut np, &mut abl, desc.as_mut_ptr());
            if let Some(e) = inp.error.take() {
                return Err(tf!("CoreAudio AAC の符号化に失敗しました: {e}"));
            }
            if st != 0 {
                return Err(tf!("CoreAudio AAC の符号化に失敗しました ({st})"));
            }
            if np == 0 {
                break;
            }
            let (start, len) = (desc[0].start as usize, desc[0].size as usize);
            let w = out.write_all(&adts(len, rate, ch).unwrap()).and_then(|_| out.write_all(&buf[start..start + len]));
            w.map_err(|e| format!("{}: {e}", output.display()))?;
            packets += 1;
            bytes += len as u64;
        }
        if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
            return Err(tr!("中止しました").into());
        }
        if inp.frames_in != expected {
            return Err(tf!("CoreAudio AAC: 音声を最後まで読めませんでした ({} / {expected} サンプル)", inp.frames_in));
        }
        out.flush().map_err(|e| e.to_string())?;
        let avg_bitrate = if packets == 0 { 0 } else { (bytes as f64 * 8.0 * rate as f64 / (packets as f64 * 1024.0)).round() as u32 };
        Ok(Encoded { samples: inp.frames_in, bitrate, avg_bitrate, priming, packets })
    }
}

/// MP4 / MOV の音声トラック（`hdlr` が `soun`）の `elst` の長さを `duration`（ムービーのタイムスケール単位）に書き換える。
/// 末尾の埋め草を再生しないようにする。書き換えたトラックの数を返す
pub fn trim_mp4_audio(path: &Path, duration: u64) -> std::io::Result<usize> {
    let mut f = std::fs::OpenOptions::new().read(true).write(true).open(path)?;
    let len = f.metadata()?.len();
    // 一番上の箱をたどって moov を探す
    let mut pos = 0u64;
    let (moov_at, moov_len) = loop {
        if pos + 8 > len {
            return Ok(0);
        }
        f.seek(SeekFrom::Start(pos))?;
        let mut h = [0u8; 16];
        f.read_exact(&mut h[..8])?;
        let mut size = u32::from_be_bytes(h[..4].try_into().unwrap()) as u64;
        let mut head = 8;
        if size == 1 {
            f.read_exact(&mut h[8..16])?;
            size = u64::from_be_bytes(h[8..16].try_into().unwrap());
            head = 16;
        } else if size == 0 {
            size = len - pos;
        }
        if &h[4..8] == b"moov" {
            break (pos + head, size - head);
        }
        if size < 8 {
            return Ok(0);
        }
        pos += size;
    };
    let mut moov = vec![0u8; moov_len as usize];
    f.seek(SeekFrom::Start(moov_at))?;
    f.read_exact(&mut moov)?;
    // 子の箱の一覧: (種類, 中身の始まり, 中身の終わり)
    fn children(b: &[u8], from: usize, to: usize) -> Vec<([u8; 4], usize, usize)> {
        let mut v = Vec::new();
        let mut p = from;
        while p + 8 <= to {
            let size = u32::from_be_bytes(b[p..p + 4].try_into().unwrap()) as usize;
            let (size, head) = if size == 1 && p + 16 <= to { (u64::from_be_bytes(b[p + 8..p + 16].try_into().unwrap()) as usize, 16) } else { (size, 8) };
            if size < head || p + size > to {
                break;
            }
            v.push((b[p + 4..p + 8].try_into().unwrap(), p + head, p + size));
            p += size;
        }
        v
    }
    let mut patched = 0;
    for (ty, s, e) in children(&moov, 0, moov.len()) {
        if &ty != b"trak" {
            continue;
        }
        let kids = children(&moov, s, e);
        let is_audio = kids.iter().filter(|k| &k.0 == b"mdia").flat_map(|k| children(&moov, k.1, k.2)).any(|k| &k.0 == b"hdlr" && moov.get(k.1 + 8..k.1 + 12) == Some(b"soun"));
        if !is_audio {
            continue;
        }
        for (_, es, ee) in kids.iter().filter(|k| &k.0 == b"edts").flat_map(|k| children(&moov, k.1, k.2)).filter(|k| &k.0 == b"elst") {
            // elst: version(1) flags(3) count(4) [segment_duration, media_time, rate]...
            let version = moov[es];
            let count = u32::from_be_bytes(moov[es + 4..es + 8].try_into().unwrap()) as usize;
            let entry = if version == 1 { 20 } else { 12 };
            // 再生する区間（media_time が -1 でないもの）の最後を書き換える
            let mut target = None;
            for i in 0..count {
                let p = es + 8 + i * entry;
                if p + entry > ee {
                    break;
                }
                let mt = if version == 1 { i64::from_be_bytes(moov[p + 8..p + 16].try_into().unwrap()) } else { i32::from_be_bytes(moov[p + 4..p + 8].try_into().unwrap()) as i64 };
                if mt >= 0 {
                    target = Some(p);
                }
            }
            if let Some(p) = target {
                let (at, bytes): (usize, Vec<u8>) = if version == 1 { (p, duration.to_be_bytes().to_vec()) } else { (p, (duration.min(u32::MAX as u64) as u32).to_be_bytes().to_vec()) };
                f.seek(SeekFrom::Start(moov_at + at as u64))?;
                f.write_all(&bytes)?;
                patched += 1;
            }
        }
    }
    Ok(patched)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(v: &str) -> Vec<String> {
        v.split_whitespace().map(String::from).collect()
    }

    /// 署名のない DLL を置いたフォルダは使わない。この PC に入っていれば、提供元の DLL の署名が読めて、読み込める
    #[cfg(windows)]
    #[test]
    fn unsigned_folder_is_rejected_and_installed_dll_loads() {
        let dir = std::env::temp_dir().join(format!("ltv_qtfiles_test_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("CoreAudioToolbox.dll"), b"MZ not a real dll").unwrap();
        assert!(signer(&dir.join("CoreAudioToolbox.dll")).is_none());
        assert!(!folder_is_signed(&dir));
        assert_eq!(find_dll(vec![(dir.clone(), true)]), None);
        std::fs::remove_dir_all(&dir).ok();
        let Some(p) = dll_path() else { return };
        assert_eq!(signer(&p).as_deref(), Some("Apple Inc."), "{}", p.display());
        assert!(available(), "{} を読み込めない", p.display());

        // QTfiles64 の形: 入っている DLL のうち提供元と Microsoft の署名のものだけを写したフォルダは使え、読み込める
        let qt = std::env::temp_dir().join(format!("ltv_qtfiles_ok_{}", std::process::id()));
        std::fs::create_dir_all(&qt).unwrap();
        for e in std::fs::read_dir(p.parent().unwrap()).unwrap().flatten() {
            let f = e.path();
            let ok = f.extension().is_some_and(|x| x.eq_ignore_ascii_case("dll"))
                && signer(&f).is_some_and(|s| s == "Apple Inc." || s.starts_with("Microsoft"));
            if ok {
                std::fs::copy(&f, qt.join(f.file_name().unwrap())).unwrap();
            }
        }
        let found = find_dll(vec![(qt.clone(), true)]);
        assert_eq!(found, Some(qt.join("CoreAudioToolbox.dll")));
        let h = unsafe { LoadLibraryExW(wide(&found.unwrap().to_string_lossy()).as_ptr(), std::ptr::null_mut(), 0x100 | 0x800) };
        assert!(!h.is_null(), "写した DLL を読み込めない");
        unsafe { FreeLibrary(h) };
        // 署名のない DLL が 1 つでも混ざっていたら使わない
        std::fs::write(qt.join("evil.dll"), b"MZ").unwrap();
        assert_eq!(find_dll(vec![(qt.clone(), true)]), None);
        std::fs::remove_dir_all(&qt).unwrap();
    }

    #[test]
    fn settings_from_and_to_args() {
        // 既定（前からの動き）は -b:a 320k だけ
        let d = Settings::default();
        assert_eq!(d.to_args(), args("-b:a 320k"));
        assert_eq!(Settings::from_args(&args("-c:a aac_at -b:a 320k"), None).unwrap(), d);
        assert_eq!(Settings::from_args(&args("-c:a aac_at"), None).unwrap(), d);
        // モードの名前と番号
        let s = Settings::from_args(&args("-c:a aac_at -aac_at_mode cvbr -b:a 256k -aac_at_quality 2"), None).unwrap();
        assert_eq!(s, Settings { mode: Mode::Cvbr, bitrate: 256_000, quality: 2, vbr_q: 0 });
        assert_eq!(Settings::from_args(&s.to_args(), None).unwrap(), s);
        assert_eq!(Settings::from_args(&args("-aac_at_mode 1"), None).unwrap().mode, Mode::Abr);
        // -q:a だけなら VBR（Mac 版の ffmpeg と同じ）。VBR はビットレートを書かない
        let v = Settings::from_args(&args("-c:a aac_at -q:a 3"), None).unwrap();
        assert_eq!((v.mode, v.vbr_q), (Mode::Vbr, 3));
        assert_eq!(v.to_args(), args("-aac_at_mode vbr -q:a 3"));
        assert_eq!(Settings::from_args(&args("-aac_at_mode cbr -q:a 3"), None).unwrap().mode, Mode::Cbr);
        assert_eq!(Settings::from_args(&args("-q:a 99"), None).unwrap().vbr_q, VBR_Q_MAX);
        // 出力の音声ごとの指定を先に見る
        let a = args("-b:a 320k -b:a:1 128k");
        assert_eq!(Settings::from_args(&a, Some(1)).unwrap().bitrate, 128_000);
        assert_eq!(Settings::from_args(&a, Some(0)).unwrap().bitrate, 320_000);
        // 読めない値ははっきり止める
        assert!(Settings::from_args(&args("-aac_at_mode fast"), None).is_err());
        assert!(Settings::from_args(&args("-aac_at_quality 5"), None).is_err());
        assert!(Settings::from_args(&args("-b:a abc"), None).is_err());
    }

    #[test]
    fn quality_values() {
        let q = |quality, vbr_q| Settings { quality, vbr_q, ..Settings::default() };
        assert_eq!(q(0, 0).codec_quality(), 127);
        assert_eq!(q(2, 0).codec_quality(), 0x40);
        assert_eq!(q(0, 0).vbr_quality(), 127);
        assert_eq!(q(0, VBR_Q_MAX).vbr_quality(), 1);
        assert!(is_aac_at_option("-aac_at_mode") && is_aac_at_option("-aac_at_quality") && !is_aac_at_option("-q:a"));
        assert_eq!(parse_bitrate("320k"), Some(320_000));
        assert_eq!(parse_bitrate("1.5M"), Some(1_500_000));
    }

    /// モードごとに実際に符号化する（CoreAudio AAC がある PC だけ。ない PC では何もしない）
    #[test]
    fn encode_each_mode() {
        if !available() {
            eprintln!("CoreAudio AAC がないので飛ばします");
            return;
        }
        let dir = std::env::temp_dir().join(format!("lemonteavideo-ca-modes-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // 3 秒のステレオ（2 つの音と少しの雑音）
        let rate = 48000u32;
        let pcm = dir.join("in.f32");
        let mut b = Vec::new();
        let mut x = 1u32;
        for i in 0..rate * 3 {
            let t = i as f32 / rate as f32;
            x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let n = (x >> 8) as f32 / (1u32 << 24) as f32 - 0.5;
            let l = 0.3 * (t * 440.0 * std::f32::consts::TAU).sin() + 0.05 * n;
            let r = 0.3 * (t * 660.0 * std::f32::consts::TAU).sin() + 0.05 * n;
            b.extend(l.to_le_bytes());
            b.extend(r.to_le_bytes());
        }
        std::fs::write(&pcm, b).unwrap();
        let mut sizes = Vec::new();
        for (k, s) in [
            Settings::default(),
            Settings { mode: Mode::Abr, ..Settings::default() },
            Settings { mode: Mode::Cvbr, bitrate: 128_000, ..Settings::default() },
            Settings { mode: Mode::Vbr, vbr_q: 0, ..Settings::default() },
            Settings { mode: Mode::Vbr, vbr_q: VBR_Q_MAX, ..Settings::default() },
            Settings { quality: 2, ..Settings::default() },
        ]
        .iter()
        .enumerate()
        {
            let out = dir.join(format!("{k}.aac"));
            let e = encode_f32_file(&pcm, rate, 2, s, &out, None).unwrap_or_else(|e| panic!("{s:?}: {e}"));
            assert_eq!(e.samples, rate as u64 * 3);
            assert!(e.avg_bitrate > 0, "{s:?}");
            assert_eq!(e.bitrate == 0, s.mode == Mode::Vbr, "{s:?}");
            sizes.push((std::fs::read(&out).unwrap(), e.avg_bitrate));
        }
        let _ = std::fs::remove_dir_all(&dir);
        // 設定ごとに出力が違う
        for i in 0..sizes.len() {
            for j in i + 1..sizes.len() {
                assert_ne!(sizes[i].0, sizes[j].0, "{i} と {j} が同じ");
            }
        }
        // 制約付き VBR 128k は CBR 320k より小さい。VBR は品質を下げると小さい
        assert!(sizes[2].1 < sizes[0].1, "{:?}", sizes.iter().map(|s| s.1).collect::<Vec<_>>());
        assert!(sizes[4].1 < sizes[3].1, "{:?}", sizes.iter().map(|s| s.1).collect::<Vec<_>>());
    }

    /// 途中で読めなくなる入力（`fail_after` バイトのあとエラー。`panic` ならパニック）
    struct Broken {
        left: usize,
        panic: bool,
    }
    impl Read for Broken {
        fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
            if self.left == 0 {
                if self.panic {
                    panic!("試験用のパニック");
                }
                return Err(std::io::Error::other("試験用の読み取りエラー"));
            }
            let k = b.len().min(self.left);
            b[..k].fill(0);
            self.left -= k;
            Ok(k)
        }
    }

    fn call_input(r: &mut dyn Read) -> (i32, u32, Option<String>, u64) {
        let mut inp = Input { reader: r, ch: 2, buf: Vec::new(), bytes: Vec::new(), eof: false, frames_in: 0, cancel: None, error: None };
        let mut abl = AudioBufferList { n: 1, buf: [AudioBuffer { n_ch: 2, size: 0, data: std::ptr::null_mut() }] };
        let mut last = (0, 0);
        // 1 回目は読める、2 回目で失敗する
        for _ in 0..2 {
            let mut n: u32 = 1024;
            let st = unsafe { input_proc(std::ptr::null_mut(), &mut n, &mut abl, std::ptr::null_mut(), &mut inp as *mut Input as *mut c_void) };
            last = (st, n);
            if st != 0 {
                break;
            }
        }
        (last.0, last.1, inp.error.take(), inp.frames_in)
    }

    #[test]
    fn read_error_is_not_end_of_input() {
        // 前は読み取りのエラーを入力の終わりとして扱い、音声が短いまま成功になっていた
        let (st, n, err, frames) = call_input(&mut Broken { left: 1024 * 8, panic: false });
        assert_eq!(frames, 1024);
        assert_eq!((st, n), (INPUT_FAILED, 0));
        assert!(err.is_some_and(|e| e.contains("試験用の読み取りエラー")));
    }

    #[test]
    fn panic_in_input_does_not_cross_into_c() {
        // input_proc の中のパニックは C の境界を越えず (越えるとプロセスごと落ちる)、失敗として返る
        let (st, n, err, _) = call_input(&mut Broken { left: 1024 * 8, panic: true });
        assert_eq!((st, n), (INPUT_FAILED, 0));
        assert!(err.is_some_and(|e| e.contains("panic") && e.contains("試験用のパニック")));
    }

    #[test]
    fn encode_fails_when_input_breaks_midway() {
        // CoreAudio AAC がある PC だけ: 途中で読めなくなったら、短い AAC を成功にせず失敗にする
        let Some(api) = api() else { return };
        let dir = std::env::temp_dir().join(format!("ltv_ca_broken_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let out = dir.join("out.aac");
        let frames = 48_000u64;
        let r = encode_reader(&mut Broken { left: 48_000 * 8 / 2, panic: false }, frames, 48_000, 2, &Settings::default(), &out, None, api);
        assert!(r.as_ref().is_err_and(|e| e.contains("試験用の読み取りエラー")), "{r:?}");
        // 読み取りが終わりを返しても、サンプル数が足りなければ失敗
        let mut short = std::io::Cursor::new(vec![0u8; 48_000 * 8 / 2]);
        let r = encode_reader(&mut short, frames, 48_000, 2, &Settings::default(), &out, None, api);
        assert!(r.as_ref().is_err_and(|e| e.contains("最後まで読めませんでした")), "{r:?}");
        // 足りていれば成功
        let mut full = std::io::Cursor::new(vec![0u8; 48_000 * 8]);
        let e = encode_reader(&mut full, frames, 48_000, 2, &Settings::default(), &out, None, api).unwrap();
        assert_eq!(e.samples, frames);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
