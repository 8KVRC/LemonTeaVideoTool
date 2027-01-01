//! OS の DLL が持っている関数の名前の一覧 (エクスポート テーブル) を、ファイルから読む
use std::fmt::Write;
use std::path::{Path, PathBuf};

/// 本体と FFmpeg・C ランタイムが使うかもしれない DLL
const DLLS: &[&str] = &[
    "kernel32", "ntdll", "user32", "gdi32", "advapi32", "shell32", "shlwapi", "ole32", "oleaut32", "comctl32", "comdlg32", "ws2_32", "winmm", "version", "msvcrt", "rpcrt4", "imm32", "setupapi",
    "iphlpapi", "psapi", "userenv", "crypt32", "secur32", "powrprof", "msimg32", "uxtheme", "gdiplus", "winspool.drv", "ddraw", "d3d9", "dsound", "quartz", "avifil32", "msacm32", "msvfw32", "opengl32", "netapi32",
    "wininet", "urlmon", "mpr", "dbghelp", "wtsapi32", "wintrust", "cfgmgr32", "hid",
];

fn u16_at(b: &[u8], i: usize) -> Option<usize> {
    Some(u16::from_le_bytes(b.get(i..i + 2)?.try_into().ok()?) as usize)
}
fn u32_at(b: &[u8], i: usize) -> Option<usize> {
    Some(u32::from_le_bytes(b.get(i..i + 4)?.try_into().ok()?) as usize)
}

/// ファイルの中の、関数の名前
fn names(b: &[u8]) -> Option<Vec<String>> {
    let pe = u32_at(b, 0x3c)?;
    let (sections, optional) = (u16_at(b, pe + 6)?, u16_at(b, pe + 20)?);
    let wide = u16_at(b, pe + 24)? == 0x20b;
    let table = u32_at(b, pe + 24 + if wide { 112 } else { 96 })?;
    let at = |rva: usize| -> Option<usize> {
        (0..sections).find_map(|i| {
            let s = pe + 24 + optional + 40 * i;
            let (size, va, raw_size, raw) = (u32_at(b, s + 8)?, u32_at(b, s + 12)?, u32_at(b, s + 16)?, u32_at(b, s + 20)?);
            (va..va + size.max(raw_size)).contains(&rva).then(|| rva - va + raw)
        })
    };
    let t = at(table)?;
    let (n, list) = (u32_at(b, t + 24)?, at(u32_at(b, t + 32)?)?);
    (0..n)
        .map(|i| {
            let s = at(u32_at(b, list + 4 * i)?)?;
            let e = b[s..].iter().position(|c| *c == 0)?;
            Some(String::from_utf8_lossy(&b[s..s + e]).into_owned())
        })
        .collect()
}

pub fn system_dir() -> PathBuf {
    std::env::var_os("SystemRoot").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("C:\\WINDOWS")).join("system32")
}

pub fn file_name(dll: &str) -> String {
    if Path::new(dll).extension().is_some() { dll.into() } else { format!("{dll}.dll") }
}

pub fn all() -> String {
    let mut t = String::from("# OS の DLL が持っている関数の名前 (scripts/legacy/check_imports.py --exports 用)\n");
    for d in DLLS {
        let file = file_name(d);
        let Some(v) = std::fs::read(system_dir().join(&file)).ok().and_then(|b| names(&b)) else { continue };
        let _ = writeln!(t, "[{file} {}]", crate::parts::version(&file).unwrap_or_default());
        let _ = writeln!(t, "{}", v.join("\n"));
    }
    t
}
