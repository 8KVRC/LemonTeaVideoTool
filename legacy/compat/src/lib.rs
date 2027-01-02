//! 互換レイヤー: Windows 2000・XP にない関数の代わり。
//!
//! 古い Windows は、exe のインポートテーブルに「ない関数」が 1 つでもあると、始めもしない。ここで `__imp_関数` (リンカーが DLL の関数を指すときの
//! 名前) を自分で定義しておくと、リンカーは DLL の方を取りに行かず、インポートテーブルにも載らない。C ランタイム・依存のクレート・本体のどこから
//! 呼ばれたものにも効くので、本体のソースを直さなくてよい。
//!
//! - 代わりの関数は、**本物があればそれを呼ぶ** (XP や 11 で動かしたときは、今までと同じ動きになる)。なければ、古い関数で同じことをするか、
//!   失敗を返す。失敗を返すときは、呼ぶ側が「できなかったとき」の動きを持っているかを確かめる
//! - 足りないものは `scripts/legacy/check_imports.py` が教えてくれる。下の表に 1 行足す (大きさは、引数のバイト数の合計。32 ビットの名前に付く)
//! - rust9x で組むときだけ中身がある。ふつうの Rust (Windows 11 で測るとき) では空
#![cfg(target_family = "rust9x")]
#![allow(non_snake_case, clippy::missing_safety_doc)]

use core::ffi::{CStr, c_void};
use core::sync::atomic::{AtomicUsize, Ordering};

type P = *mut c_void;

mod keyed;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn TlsAlloc() -> u32;
    fn TlsFree(i: u32) -> i32;
    fn TlsGetValue(i: u32) -> P;
    fn TlsSetValue(i: u32, v: P) -> i32;
    fn InitializeCriticalSectionAndSpinCount(cs: P, spin: u32) -> i32;
    fn LoadLibraryA(n: *const u8) -> P;
    fn LoadLibraryW(n: *const u16) -> P;
    fn GetModuleHandleW(n: *const u16) -> P;
    fn GetModuleFileNameW(m: P, b: *mut u16, n: u32) -> u32;
    fn VirtualQuery(a: *const c_void, b: P, n: usize) -> usize;
    fn SetLastError(e: u32);
    fn GetLastError() -> u32;
    fn GetSystemDirectoryW(b: *mut u16, n: u32) -> u32;
    fn CreateWaitableTimerW(attr: P, manual: i32, name: *const u16) -> P;
    fn GetEnvironmentVariableA(n: *const u8, b: *mut u8, len: u32) -> u32;
}
// `GetProcAddress` は下で差し替えるので、中の関数を直に使う (NT 4.0 からある)
#[link(name = "ntdll")]
unsafe extern "system" {
    fn LdrGetProcedureAddress(m: P, name: *const AnsiString, ordinal: u32, out: *mut P) -> i32;
}
#[repr(C)]
struct AnsiString {
    len: u16,
    max: u16,
    text: *const u8,
}
#[link(name = "user32")]
unsafe extern "system" {
    fn AdjustWindowRectEx(r: P, style: u32, menu: i32, ex: u32) -> i32;
}
#[link(name = "shell32")]
unsafe extern "system" {
    fn SHGetFolderPathW(w: P, csidl: i32, token: P, flags: u32, out: *mut u16) -> i32;
}
/// `windows-sys` は、これを Windows 8 からの combase.dll から取る。2000 からある ole32.dll のものを使う
unsafe fn co_alloc(n: usize) -> P {
    static SLOT: AtomicUsize = AtomicUsize::new(0);
    match real(&SLOT, c"ole32.dll", c"CoTaskMemAlloc") {
        0 => core::ptr::null_mut(),
        // SAFETY: 型は Windows の宣言と同じ
        p => unsafe { core::mem::transmute::<usize, unsafe extern "system" fn(usize) -> P>(p)(n) },
    }
}
#[link(name = "advapi32")]
unsafe extern "system" {
    fn RegOpenKeyExW(key: P, sub: *const u16, opt: u32, sam: u32, out: *mut P) -> i32;
    fn RegQueryValueExW(key: P, name: *const u16, res: *mut u32, kind: *mut u32, data: *mut u8, len: *mut u32) -> i32;
    fn RegCloseKey(key: P) -> i32;
}

const ERROR_ACCESS_DENIED: u32 = 5;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_CALL_NOT_IMPLEMENTED: u32 = 120;
const CR_CALL_NOT_IMPLEMENTED: u32 = 0x34;

/// DLL の関数を探す。`name` が 65,536 より小さければ、番号
unsafe fn find(m: P, name: *const u8) -> P {
    let mut out: P = core::ptr::null_mut();
    // SAFETY: 名前は 0 で終わる。m が null なら、この exe
    let ok = unsafe {
        let m = if m.is_null() { GetModuleHandleW(core::ptr::null()) } else { m };
        if (name as usize) < 0x1_0000 {
            LdrGetProcedureAddress(m, core::ptr::null(), name as usize as u32, &mut out)
        } else {
            let n = CStr::from_ptr(name.cast()).count_bytes().min(0xFFFE) as u16;
            LdrGetProcedureAddress(m, &AnsiString { len: n, max: n + 1, text: name }, 0, &mut out)
        }
    };
    if ok >= 0 { out } else { core::ptr::null_mut() }
}

/// 本物の関数。なければ 0 (一度調べたら覚える)
fn real(slot: &AtomicUsize, dll: &CStr, name: &CStr) -> usize {
    match slot.load(Ordering::Relaxed) {
        0 => {
            // SAFETY: どちらも 0 で終わる文字列。DLL は読んだままにする (OS のものだけ)
            let p = unsafe {
                let m = LoadLibraryA(dll.as_ptr().cast());
                if m.is_null() { 0 } else { find(m, name.as_ptr().cast()) as usize }
            };
            slot.store(if p == 0 { 1 } else { p }, Ordering::Relaxed);
            p
        }
        1 => 0,
        p => p,
    }
}

/// 代わりの関数の表。`DLL 関数 / 引数の大きさ (引数) -> 戻り値 { 本物がないときの動き }`
macro_rules! instead {
    ($($dll:literal $name:ident / $size:literal ($($a:ident: $t:ty),*) -> $r:ty $none:block)*) => { $(
        const _: () = {
            unsafe extern "system" fn f($($a: $t),*) -> $r {
                static SLOT: AtomicUsize = AtomicUsize::new(0);
                match real(&SLOT, $dll, unsafe { CStr::from_bytes_with_nul_unchecked(concat!(stringify!($name), "\0").as_bytes()) }) {
                    0 => $none,
                    // SAFETY: 同じ名前の本物の関数で、型は Windows の宣言と同じ
                    p => unsafe { core::mem::transmute::<usize, unsafe extern "system" fn($($t),*) -> $r>(p)($($a),*) },
                }
            }
            #[used]
            #[cfg_attr(target_arch = "x86", unsafe(export_name = concat!("_imp__", stringify!($name), "@", $size)))]
            #[cfg_attr(not(target_arch = "x86"), unsafe(export_name = concat!("__imp_", stringify!($name))))]
            static IMP: unsafe extern "system" fn($($t),*) -> $r = f;
        };
    )* };
}

/// その関数はない、という失敗
fn missing<T: Default>() -> T {
    // SAFETY: 値を渡すだけ
    unsafe { SetLastError(ERROR_CALL_NOT_IMPLEMENTED) };
    T::default()
}

/// 前からある関数でも、新しい指定を渡すと、2000・XP は断る。本物を呼んで、断られたときだけ、前からある指定でやり直す。
/// `関数 / 引数の大きさ = 自分の関数: 型;`
macro_rules! through {
    ($($name:ident / $size:literal = $f:path: $t:ty;)*) => { $(
        const _: () = {
            #[used]
            #[cfg_attr(target_arch = "x86", unsafe(export_name = concat!("_imp__", stringify!($name), "@", $size)))]
            #[cfg_attr(not(target_arch = "x86"), unsafe(export_name = concat!("__imp_", stringify!($name))))]
            static IMP: $t = $f;
        };
    )* };
}

type LoadLibraryEx = unsafe extern "system" fn(*const u16, P, u32) -> P;
type OpenProcess = unsafe extern "system" fn(u32, i32, u32) -> P;
type GetProc = unsafe extern "system" fn(P, *const u8) -> P;

through! {
    GetProcAddress / 8 = get_proc: GetProc;
    LoadLibraryExW / 12 = load_library: LoadLibraryEx;
    OpenProcess / 12 = open_process: OpenProcess;
}

/// 待ち方の試験用の切り替え: 環境変数 `LEMONTEAVIDEO_WAIT` が `xp` か `2000` なら、Windows 8 からの関数を、ないことにする
/// (XP からのキー付きイベントは、いつも自分のものを渡すので、2 つに違いはない)
fn pretend() -> u32 {
    static MODE: AtomicUsize = AtomicUsize::new(0);
    match MODE.load(Ordering::Relaxed) {
        0 => {
            let mut b = [0u8; 8];
            // SAFETY: 書き込む先は、渡した大きさまで
            let n = unsafe { GetEnvironmentVariableA(c"LEMONTEAVIDEO_WAIT".as_ptr().cast(), b.as_mut_ptr(), 8) } as usize;
            let m = match b.get(..n) {
                Some(b"xp" | b"2000") => 2,
                _ => 1,
            };
            MODE.store(m, Ordering::Relaxed);
            m as u32
        }
        m => m as u32,
    }
}

/// 実行時に探される「待ち方」の関数。egui のロックは、どれもないと落ちるので、自分のものを渡す (`keyed`)
unsafe extern "system" fn get_proc(m: P, name: *const u8) -> P {
    const ERROR_PROC_NOT_FOUND: u32 = 127;
    const KEYED: [&CStr; 3] = [c"NtCreateKeyedEvent", c"NtWaitForKeyedEvent", c"NtReleaseKeyedEvent"];
    // SAFETY: 引数は GetProcAddress の決まりのとおり
    unsafe {
        let named = if (name as usize) < 0x1_0000 { c"" } else { CStr::from_ptr(name.cast()) };
        let p = if let Some(i) = KEYED.iter().position(|k| *k == named) {
            // XP からは本物もあるが、使わない: 「起こす」が、相手が待ちに入るまで戻らず、まれに止まる (`keyed` の頭の説明)
            [keyed::create as *const () as P, keyed::wait_for as *const () as P, keyed::release as *const () as P][i]
        } else if matches!(named.to_bytes(), b"WaitOnAddress" | b"WakeByAddressSingle" | b"WakeByAddressAll") && pretend() > 1 {
            core::ptr::null_mut()
        } else {
            find(m, name)
        };
        if p.is_null() {
            SetLastError(ERROR_PROC_NOT_FOUND);
        }
        p
    }
}

/// DLL を探す場所の指定 (`LOAD_LIBRARY_SEARCH_...`) は、Windows 8 と、更新を入れた Vista・7 から
unsafe extern "system" fn load_library(name: *const u16, file: P, flags: u32) -> P {
    static SLOT: AtomicUsize = AtomicUsize::new(0);
    // SAFETY: 型は Windows の宣言と同じ。引数は、呼ぶ側が渡したまま
    unsafe {
        let f = core::mem::transmute::<usize, LoadLibraryEx>(real(&SLOT, c"kernel32.dll", c"LoadLibraryExW"));
        let h = f(name, file, flags);
        if h.is_null() && flags & 0x1F00 != 0 && GetLastError() == ERROR_INVALID_PARAMETER { load_as_before(f, name, flags) } else { h }
    }
}

/// 場所の付いた名前は、その DLL のフォルダから。名前だけなら、System32 に限る指定のときだけ、そこから読む
unsafe fn load_as_before(f: LoadLibraryEx, name: *const u16, flags: u32) -> P {
    const WITH_ITS_FOLDER: u32 = 8; // LOAD_WITH_ALTERED_SEARCH_PATH
    const ONLY_SYSTEM32: u32 = 0x800;
    // SAFETY: name は 0 で終わる
    unsafe {
        let n = (0..).take_while(|&i| *name.add(i) != 0).count();
        let text = core::slice::from_raw_parts(name, n + 1);
        if text.iter().any(|c| *c == b'\\' as u16 || *c == b'/' as u16) {
            return f(name, core::ptr::null_mut(), WITH_ITS_FOLDER);
        }
        let mut path = [0u16; 520];
        let d = GetSystemDirectoryW(path.as_mut_ptr(), 260) as usize;
        if flags & ONLY_SYSTEM32 == 0 || d == 0 || d > 260 || d + 1 + text.len() > path.len() {
            SetLastError(ERROR_INVALID_PARAMETER);
            return core::ptr::null_mut();
        }
        path[d] = b'\\' as u16;
        path[d + 1..d + 1 + text.len()].copy_from_slice(text);
        f(path.as_ptr(), core::ptr::null_mut(), WITH_ITS_FOLDER)
    }
}

/// `PROCESS_QUERY_LIMITED_INFORMATION` は Vista から。2000・XP では「アクセスできない」になる
unsafe extern "system" fn open_process(access: u32, inherit: i32, pid: u32) -> P {
    const LIMITED: u32 = 0x1000;
    const QUERY: u32 = 0x400;
    static SLOT: AtomicUsize = AtomicUsize::new(0);
    // SAFETY: 型は Windows の宣言と同じ
    unsafe {
        let f = core::mem::transmute::<usize, OpenProcess>(real(&SLOT, c"kernel32.dll", c"OpenProcess"));
        let h = f(access, inherit, pid);
        if h.is_null() && access & LIMITED != 0 && GetLastError() == ERROR_ACCESS_DENIED { f(access & !LIMITED | QUERY, inherit, pid) } else { h }
    }
}

instead! {
    // ---- C ランタイム (UCRT・vcruntime) が呼ぶもの ----
    // ファイバーごとの値は、スレッドごとの値で代わりにする (終わるときの後始末は呼ばれない。ランタイムの分が、スレッド 1 つにつき少し残る)
    c"kernel32.dll" FlsAlloc / 4 (_end: P) -> u32 { unsafe { TlsAlloc() } }
    c"kernel32.dll" FlsFree / 4 (i: u32) -> i32 { unsafe { TlsFree(i) } }
    c"kernel32.dll" FlsGetValue / 4 (i: u32) -> P { unsafe { TlsGetValue(i) } }
    c"kernel32.dll" FlsSetValue / 8 (i: u32, v: P) -> i32 { unsafe { TlsSetValue(i, v) } }
    c"kernel32.dll" InitializeCriticalSectionEx / 12 (cs: P, spin: u32, _flags: u32) -> i32 { unsafe { InitializeCriticalSectionAndSpinCount(cs, spin) } }
    c"kernel32.dll" EncodePointer / 4 (p: P) -> P { p }
    c"kernel32.dll" DecodePointer / 4 (p: P) -> P { p }
    c"kernel32.dll" InitializeSListHead / 4 (h: P) -> () { unsafe { h.cast::<u64>().write(0) } }
    c"kernel32.dll" GetModuleHandleExW / 12 (flags: u32, name: *const u16, out: *mut P) -> i32 { unsafe { module_of(flags, name, out) } }

    // ---- 本体が呼ぶもの ----
    c"kernel32.dll" AttachConsole / 4 (_process: u32) -> i32 { missing() }
    c"kernel32.dll" SetDllDirectoryW / 4 (_dir: *const u16) -> i32 { missing() }
    c"kernel32.dll" RtlCaptureStackBackTrace / 16 (_skip: u32, _n: u32, _out: *mut P, _hash: *mut u32) -> u16 { 0 }
    c"kernel32.dll" QueryFullProcessImageNameW / 16 (_p: P, _flags: u32, _out: *mut u16, _len: *mut u32) -> i32 { missing() }
    c"kernel32.dll" SetProcessInformation / 16 (_p: P, _class: i32, _info: P, _len: u32) -> i32 { missing() }
    c"kernel32.dll" SetThreadErrorMode / 8 (_mode: u32, old: *mut u32) -> i32 { if !old.is_null() { unsafe { old.write(0) } } 1 }
    c"kernel32.dll" CreateWaitableTimerExW / 16 (attr: P, name: *const u16, flags: u32, _access: u32) -> P { if flags & 2 != 0 { missing::<usize>() as P } else { unsafe { CreateWaitableTimerW(attr, (flags & 1) as i32, name) } } }
    // CPU の構成: 「分からない」と答える。本体は、分からなければスレッドの載せ分けをしない
    c"kernel32.dll" GetLogicalProcessorInformationEx / 12 (_kind: i32, _buf: P, _len: *mut u32) -> i32 { missing() }
    c"kernel32.dll" GetSystemCpuSetInformation / 20 (_buf: P, _n: u32, _len: *mut u32, _p: P, _flags: u32) -> i32 { missing() }
    c"kernel32.dll" GetThreadSelectedCpuSets / 16 (_t: P, _ids: *mut u32, _n: u32, _need: *mut u32) -> i32 { missing() }
    c"kernel32.dll" SetThreadSelectedCpuSets / 12 (_t: P, _ids: *const u32, _n: u32) -> i32 { missing() }
    c"kernel32.dll" SetProcessDefaultCpuSets / 12 (_p: P, _ids: *const u32, _n: u32) -> i32 { missing() }
    c"shell32.dll" SHGetKnownFolderPath / 16 (id: *const [u8; 16], _flags: u32, token: P, out: *mut *mut u16) -> i32 { unsafe { known_folder(id, token, out) } }
    c"advapi32.dll" RegGetValueW / 28 (key: P, sub: *const u16, name: *const u16, flags: u32, kind: *mut u32, data: P, len: *mut u32) -> i32 { unsafe { reg_get(key, sub, name, flags, kind, data, len) } }
    // MIDI の機器を外した知らせ (Windows 8 から)。「この呼び方はない」と答える (本体は、知らせなしで続ける)
    c"cfgmgr32.dll" CM_Register_Notification / 16 (_filter: P, _context: P, _callback: P, _out: *mut P) -> u32 { CR_CALL_NOT_IMPLEMENTED }
    // COM: `windows-sys` が combase.dll から取るもの。本物は ole32.dll にもある
    c"ole32.dll" CoTaskMemAlloc / 4 (_n: usize) -> P { core::ptr::null_mut() }
    c"ole32.dll" CoTaskMemRealloc / 8 (_p: P, _n: usize) -> P { core::ptr::null_mut() }
    c"ole32.dll" CoTaskMemFree / 4 (_p: P) -> () {}
    c"ole32.dll" CoInitializeEx / 8 (_r: P, _how: u32) -> i32 { E_NOTIMPL }
    c"ole32.dll" CoUninitialize / 0 () -> () {}
    c"ole32.dll" CoCreateInstance / 20 (_c: P, _o: P, _ctx: u32, _i: P, _out: *mut P) -> i32 { E_NOTIMPL }
    // 窓ごとの拡大率: 2000・XP の画面はいつも 96 dpi
    c"user32.dll" GetDpiForWindow / 4 (_w: P) -> u32 { 96 }
    c"user32.dll" AdjustWindowRectExForDpi / 20 (r: P, style: u32, menu: i32, ex: u32, _dpi: u32) -> i32 { unsafe { AdjustWindowRectEx(r, style, menu, ex) } }
    c"user32.dll" GetDpiForSystem / 0 () -> u32 { 96 }
    c"user32.dll" SetThreadDpiAwarenessContext / 4 (_c: P) -> P { core::ptr::null_mut() }
    c"user32.dll" PrintWindow / 12 (_w: P, _dc: P, _flags: u32) -> i32 { missing() }
    c"dwmapi.dll" DwmSetWindowAttribute / 16 (_w: P, _a: u32, _v: P, _n: u32) -> i32 { E_NOTIMPL }
    c"user32.dll" SetWindowFeedbackSetting / 20 (_w: P, _f: i32, _flags: u32, _n: u32, _c: P) -> i32 { missing() }
    c"avrt.dll" AvSetMmThreadCharacteristicsW / 8 (_task: *const u16, _index: *mut u32) -> P { missing::<usize>() as P }
}

const E_NOTIMPL: i32 = 0x8000_4001u32 as i32;

/// GetModuleHandleExW: 番地から (flags の 4)・名前から、モジュールを探す。数を増やさない指定 (2) がなければ、読み込みの数を 1 つ増やす
unsafe fn module_of(flags: u32, name: *const u16, out: *mut P) -> i32 {
    // SAFETY: 引数は GetModuleHandleExW の決まりのとおり。info は MEMORY_BASIC_INFORMATION (32 ビットで 28、64 ビットで 48 バイト) より大きい
    unsafe {
        let m = if flags & 4 != 0 {
            let mut info = [0usize; 8];
            let size = if cfg!(target_pointer_width = "32") { 28 } else { 48 };
            if VirtualQuery(name.cast(), info.as_mut_ptr().cast(), size) == 0 { core::ptr::null_mut() } else { info[1] as P }
        } else {
            GetModuleHandleW(name)
        };
        if !m.is_null() && flags & 2 == 0 {
            let mut path = [0u16; 1024];
            let n = GetModuleFileNameW(m, path.as_mut_ptr(), 1023);
            if n != 0 {
                LoadLibraryW(path.as_ptr());
            }
        }
        out.write(m);
        !m.is_null() as i32
    }
}

/// 「ビデオ」などの GUID を、2000 からある番号 (CSIDL) にして調べる
unsafe fn known_folder(id: *const [u8; 16], token: P, out: *mut *mut u16) -> i32 {
    const fn guid(a: u32, b: u16, c: u16, d: [u8; 8]) -> [u8; 16] {
        let (a, b, c) = (a.to_le_bytes(), b.to_le_bytes(), c.to_le_bytes());
        [a[0], a[1], a[2], a[3], b[0], b[1], c[0], c[1], d[0], d[1], d[2], d[3], d[4], d[5], d[6], d[7]]
    }
    const TABLE: [([u8; 16], i32); 5] = [
        (guid(0x1898_9B1D, 0x99B5, 0x455B, [0x84, 0x1C, 0xAB, 0x7C, 0x74, 0xE4, 0xDD, 0xFC]), 0x0E), // ビデオ (マイ ビデオ)
        (guid(0x4BD8_D571, 0x6D19, 0x48D3, [0xBE, 0x97, 0x42, 0x22, 0x20, 0x08, 0x0E, 0x43]), 0x0D), // ミュージック
        (guid(0xFDD3_9AD0, 0x238F, 0x46AF, [0xAD, 0xB4, 0x6C, 0x85, 0x48, 0x03, 0x69, 0xC7]), 0x05), // ドキュメント
        (guid(0x3EB6_85DB, 0x65F9, 0x4CF6, [0xA0, 0x3A, 0xE3, 0xEF, 0x65, 0x72, 0x9F, 0x3D]), 0x1A), // アプリの設定
        (guid(0xF1B3_2785, 0x6FBA, 0x4FCF, [0x9D, 0x55, 0x7B, 0x8E, 0x7F, 0x15, 0x70, 0x91]), 0x1C), // アプリのデータ
    ];
    // SAFETY: id は GUID、out は書き込める。b は MAX_PATH 文字
    unsafe {
        out.write(core::ptr::null_mut());
        let Some((_, csidl)) = TABLE.iter().find(|(g, _)| *g == id.read_unaligned()) else { return 0x8007_0002u32 as i32 };
        let mut b = [0u16; 260];
        let hr = SHGetFolderPathW(core::ptr::null_mut(), *csidl, token, 0, b.as_mut_ptr());
        if hr != 0 {
            return if hr < 0 { hr } else { 0x8007_0002u32 as i32 };
        }
        let n = b.iter().position(|&c| c == 0).unwrap_or(259) + 1;
        let p = co_alloc(n * 2).cast::<u16>();
        if p.is_null() {
            return 0x8007_000Eu32 as i32;
        }
        p.copy_from_nonoverlapping(b.as_ptr(), n);
        out.write(p);
        0
    }
}

/// RegGetValueW: 開いて、読んで、閉じる (型の絞り込みは、合わなければ失敗にする)
unsafe fn reg_get(key: P, sub: *const u16, name: *const u16, flags: u32, kind: *mut u32, data: P, len: *mut u32) -> i32 {
    // SAFETY: 引数は RegGetValueW の決まりのとおり
    unsafe {
        let mut k = key;
        if !sub.is_null() {
            let e = RegOpenKeyExW(key, sub, 0, 0x2_0019, &mut k); // KEY_READ
            if e != 0 {
                return e;
            }
        }
        let mut t = 0u32;
        let e = RegQueryValueExW(k, name, core::ptr::null_mut(), &mut t, data.cast(), len);
        if !sub.is_null() {
            RegCloseKey(k);
        }
        if !kind.is_null() {
            kind.write(t);
        }
        let want = flags & 0xFFFF;
        if e == 0 && want != 0 && want != 0xFFFF && want & (1 << t) == 0 { 1630 } else { e } // ERROR_UNSUPPORTED_TYPE
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 差し替えた `GetProcAddress` は、ふつうの名前・番号・ないもので、今までと同じ答えを返す
    #[test]
    fn functions_are_found_as_before() {
        unsafe {
            let k = GetModuleHandleW(wide("kernel32.dll").as_ptr());
            let tick = core::mem::transmute::<P, unsafe extern "system" fn() -> u32>(get_proc(k, c"GetTickCount".as_ptr().cast()));
            assert!(tick() > 0 && get_proc(k, c"LtvNoSuchFunction".as_ptr().cast()).is_null() && GetLastError() == 127);
            let w = LoadLibraryA(c"ws2_32.dll".as_ptr().cast());
            assert_eq!(get_proc(w, 115 as *const u8), get_proc(w, c"WSAStartup".as_ptr().cast()), "番号でも探せる");
            // XP からの Windows には本物もあるが、どの Windows でも自分のものを渡す
            let n = GetModuleHandleW(wide("ntdll.dll").as_ptr());
            assert_eq!(get_proc(n, c"NtCreateKeyedEvent".as_ptr().cast()), keyed::create as *const () as P);
            assert_eq!(get_proc(n, c"NtReleaseKeyedEvent".as_ptr().cast()), keyed::release as *const () as P);
        }
    }

    /// egui が使うロックが、2000・XP の待ち方でも動く (待ち方は、プロセスごとに初めの 1 回で決まるので、自分をもう 1 度動かす)
    #[test]
    fn locks_wait_as_on_old_windows() {
        // まれに止まるものも見つけられるように、何度も。止まったら、待ち続けずに落とす
        for mode in ["xp", ""].iter().cycle().take(60) {
            let mut c = std::process::Command::new(std::env::current_exe().unwrap());
            c.args(["--ignored", "--exact", "tests::contended_locks", "--nocapture"]).env("LEMONTEAVIDEO_WAIT", mode);
            let mut c = c.stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn().unwrap();
            let t = std::time::Instant::now();
            while c.try_wait().unwrap().is_none() {
                if t.elapsed().as_secs() >= 20 {
                    c.kill().unwrap();
                    panic!("{mode}: 止まった");
                }
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            let out = c.wait_with_output().unwrap();
            let text = String::from_utf8_lossy(&out.stdout);
            assert!(out.status.success() && text.contains("1 passed"), "{mode}: {text}{}", String::from_utf8_lossy(&out.stderr));
        }
    }

    #[test]
    #[ignore = "locks_wait_as_on_old_windows が、環境変数を付けて動かす"]
    fn contended_locks() {
        use parking_lot::{Condvar, Mutex, RwLock};
        use std::time::{Duration, Instant};
        let (sum, pair, turn) = (Mutex::new(0u32), RwLock::new([0u32; 2]), Condvar::new());
        std::thread::scope(|s| {
            for t in 0..8 {
                let (sum, pair, turn) = (&sum, &pair, &turn);
                s.spawn(move || {
                    for i in 0..400 {
                        let mut g = sum.lock();
                        *g += 1;
                        // 持ったまま休むと、ほかのスレッドは眠って待つことになる
                        if i % 50 == t {
                            std::thread::sleep(Duration::from_millis(1));
                        }
                        drop(g);
                        turn.notify_one();
                        if t % 2 == 0 {
                            let mut p = pair.write();
                            p[0] += 1;
                            std::thread::yield_now();
                            p[1] += 1;
                        } else {
                            let p = pair.read();
                            assert_eq!(p[0], p[1]);
                        }
                    }
                });
            }
            // 起こされるか、時間切れになるまで待つ
            let mut g = sum.lock();
            while *g < 8 * 400 {
                turn.wait_for(&mut g, Duration::from_millis(5));
            }
        });
        assert_eq!((*sum.lock(), *pair.read()), (3200, [1600; 2]));
        // 誰も起こさなければ、決めた時間で戻る
        let t = Instant::now();
        // (時計の刻みが 15.6 ms の PC では、1 刻み早く戻ることがある)
        assert!(turn.wait_for(&mut sum.lock(), Duration::from_millis(30)).timed_out() && t.elapsed() >= Duration::from_millis(14), "{:?}", t.elapsed());
        let own = keyed::USED.load(Ordering::Relaxed);
        // SAFETY: 名前は 0 で終わる。DLL がなければ、関数もないと返る
        let new = unsafe { !get_proc(GetModuleHandleW(wide("kernelbase.dll").as_ptr()), c"WaitOnAddress".as_ptr().cast()).is_null() };
        assert_eq!(own > 0, !new, "自分で作ったものを通るのは、Windows 8 からの関数がないときだけ ({own} 回)");
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain([0]).collect()
    }

    /// 2000・XP で通る道を、今の Windows でも通してみる
    #[test]
    fn libraries_load_without_the_new_flags() {
        unsafe {
            let f = core::mem::transmute::<usize, LoadLibraryEx>(find(GetModuleHandleW(wide("kernel32.dll").as_ptr()), c"LoadLibraryExW".as_ptr().cast()) as usize);
            assert!(!load_as_before(f, wide("version.dll").as_ptr(), 0x800).is_null());
            assert!(load_as_before(f, wide("version.dll").as_ptr(), 0x200).is_null(), "System32 に限る指定がなければ、名前だけでは読まない");
            assert!(load_as_before(f, wide("ltv_no_such.dll").as_ptr(), 0x800).is_null());
            let full = format!("{}\\system32\\version.dll", std::env::var("SystemRoot").unwrap());
            assert!(!load_as_before(f, wide(&full).as_ptr(), 0x100).is_null());
            // ふだんの道
            assert!(!load_library(wide("version.dll").as_ptr(), core::ptr::null_mut(), 0x800).is_null());
            assert!(!open_process(0x1000, 0, std::process::id()).is_null());
        }
    }
}
