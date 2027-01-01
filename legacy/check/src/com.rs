//! DirectDraw・Direct3D 9・DirectSound・Windows Media のエンコーダー。どれも、DLL があるかを調べてから使う
use crate::parts::{find, text};
use std::ffi::c_void;
use std::mem::transmute;
use std::ptr::{null, null_mut};

type Hr = i32;
type This = *mut c_void;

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
fn ansi(b: &[u8]) -> String {
    String::from_utf8_lossy(&b[..b.iter().position(|c| *c == 0).unwrap_or(b.len())]).into_owned()
}
fn four(c: &[u8; 4]) -> u32 {
    u32::from_le_bytes(*c)
}
fn result(hr: Hr) -> String {
    if hr >= 0 { "できる".into() } else { format!("できない ({hr:#010x})") }
}

/// 装置の名前の構造体 (DirectDraw と Direct3D 9 で、DeviceName のあるなしだけが違う)
fn identity(b: &[u8], after: usize) -> String {
    let u = |i: usize| u32::from_le_bytes(b[after + i..after + i + 4].try_into().unwrap());
    format!("{} ({}) {}.{}.{}.{} VEN_{:04X} DEV_{:04X}", ansi(&b[512..1024]), ansi(&b[..512]), u(4) >> 16, u(4) & 0xffff, u(0) >> 16, u(0) & 0xffff, u(8), u(12))
}

const IID_DIRECTDRAW7: [u32; 4] = [0x15e65ec0, 0x11d23b9c, 0x60002fb9, 0x5bea9797];

fn open(o: &mut Vec<String>) -> Option<This> {
    let Some(f) = find(c"ddraw.dll", c"DirectDrawCreateEx") else {
        o.push("DirectDraw 7 がありません".into());
        return None;
    };
    let mut d: This = null_mut();
    // SAFETY: 型は ddraw.h の宣言と同じ
    let hr = unsafe { transmute::<usize, unsafe extern "system" fn(*const c_void, *mut This, *const [u32; 4], This) -> Hr>(f)(null(), &mut d, &IID_DIRECTDRAW7, null_mut()) };
    if hr < 0 || d.is_null() {
        o.push(format!("DirectDraw を始められません ({hr:#010x})"));
        return None;
    }
    // SAFETY: d は IDirectDraw7。8 は DDSCL_NORMAL
    unsafe { call!(d, 20, (This, u32), null_mut(), 8) };
    Some(d)
}

#[repr(C)]
struct SurfaceDesc {
    head: [u32; 9],
    surface: This,
    keys: [u32; 8],
    format: [u32; 8],
    caps: [u32; 4],
    stage: u32,
}

pub fn ddraw(o: &mut Vec<String>) {
    let Some(d) = open(o) else { return };
    // SAFETY: 表の番号・構造体の大きさは ddraw.h のもの
    unsafe {
        let mut id = vec![0u64; 134];
        if call!(d, 27, (*mut u64, u32), id.as_mut_ptr(), 0) >= 0 {
            o.push(identity(std::slice::from_raw_parts(id.as_ptr().cast(), 1072), 1024));
        }
        let mut c = [0u32; 95];
        c[0] = 380;
        let hr = call!(d, 11, (*mut u32, *mut u32), c.as_mut_ptr(), null_mut());
        if hr < 0 {
            o.push(format!("装置の能力が分かりません ({hr:#010x})"));
        }
        let on = |bit: u32| if c[1] & bit != 0 { "○" } else { "×" };
        o.push(format!("Blt {}・Blt の拡大縮小 {}・Blt の色の変換 (YUV) {}・ハードウェアなし {}", on(0x40), on(0x200), on(0x100), on(0x200_0000)));
        o.push(format!("オーバーレイ {}・拡大縮小 {}・YUV {}・同時に出せる数 {} (今 {})・倍率 {}〜{} (1000 が等倍)", on(0x800), on(0x4000), on(0x2000), c[17], c[18], c[34], c[35]));
        o.push(format!("そろえ: 元の位置 {}・元の幅 {}・先の位置 {}・先の幅 {} / CKeyCaps {:#x}・FXCaps {:#x}", c[20], c[21], c[22], c[23], c[3], c[4]));
        let mut n = 0u32;
        call!(d, 13, (*mut u32, *mut u32), &mut n, null_mut());
        let mut codes = vec![0u32; n.min(256) as usize];
        n = codes.len() as u32;
        call!(d, 13, (*mut u32, *mut u32), &mut n, codes.as_mut_ptr());
        o.push(format!("FourCC: {}", codes.iter().map(|c| ansi(&c.to_le_bytes())).collect::<Vec<_>>().join(" ")));
        let (mut total, mut free) = (0u32, 0u32);
        call!(d, 23, (*const [u32; 4], *mut u32, *mut u32), &[0x4000 | 0x1000_0000, 0, 0, 0], &mut total, &mut free);
        o.push(format!("映像のメモリ: {} MB (空き {} MB)", total >> 20, free >> 20));
        // オーバーレイの面を、実際に作れるか (画面には出さない)
        for code in [b"YUY2", b"UYVY", b"YV12", b"NV12"] {
            let mut made: Vec<This> = Vec::new();
            let mut hr = 0;
            while made.len() < 4 {
                let s = SurfaceDesc { head: [size_of::<SurfaceDesc>() as u32, 0x1007, 480, 640, 0, 0, 0, 0, 0], surface: null_mut(), keys: [0; 8], format: [32, 4, four(code), 0, 0, 0, 0, 0], caps: [0x80 | 0x4000, 0, 0, 0], stage: 0 };
                let mut p: This = null_mut();
                hr = call!(d, 6, (*const SurfaceDesc, *mut This, This), &s, &mut p, null_mut());
                if hr < 0 || p.is_null() {
                    break;
                }
                made.push(p);
            }
            o.push(format!("オーバーレイの面 640x480 {}: {}", ansi(code), if made.is_empty() { result(hr.min(-1)) } else { format!("{} 枚作れた{}", made.len(), if made.len() == 4 { " (4 枚まで試した)" } else { "" }) }));
            for p in made {
                call!(p, 2, (),);
            }
        }
        call!(d, 2, (),);
    }
}

/// GPU の動画の再生支援 (DXVA 1)。DirectDraw の部品が、使える形式の番号 (GUID) を教える
pub fn dxva1(o: &mut Vec<String>) {
    let Some(d) = open(o) else { return };
    const IID: [u32; 4] = [0xaca12120, 0x11d13356, 0xc000cf8f, 0x4e9bc24f];
    const KNOWN: &[(u32, &str)] = &[
        (0x1b81be0a, "MPEG-2 (動き補償)"), (0x1b81be0b, "MPEG-2 (動き補償・別)"), (0x1b81be0c, "MPEG-2 (IDCT)"), (0x1b81be0d, "MPEG-2 (全部)"), (0x1b81be64, "H.264 (動き補償)"), (0x1b81be66, "H.264 (IDCT)"), (0x1b81be68, "H.264 (全部)"), (0x1b81be69, "H.264 (全部・粒子)"),
        (0x1b81be80, "WMV 8"), (0x1b81be90, "WMV 9"), (0x1b81bea0, "VC-1"), (0x1b81bea3, "VC-1 (全部)"),
    ];
    // SAFETY: 番号は数を聞いてから、その数だけ受け取る
    unsafe {
        let mut a: This = null_mut();
        let hr = call!(d, 0, (*const [u32; 4], *mut This), &IID, &mut a);
        if hr < 0 || a.is_null() {
            o.push(format!("DirectDraw に、再生支援の部品がありません ({hr:#010x})"));
        } else {
            let mut n = 0u32;
            let hr = call!(a, 7, (*mut u32, *mut [u32; 4]), &mut n, null_mut());
            let mut v = vec![[0u32; 4]; n.min(128) as usize];
            n = v.len() as u32;
            if hr >= 0 && n > 0 {
                call!(a, 7, (*mut u32, *mut [u32; 4]), &mut n, v.as_mut_ptr());
            }
            o.push(format!("形式 {} 個 ({hr:#010x})", v.len()));
            o.extend(v.iter().map(|g| format!("  {:08x}-{:04x}-{:04x} {}", g[0], g[1] & 0xffff, g[1] >> 16, KNOWN.iter().find(|k| k.0 == g[0]).map_or("", |k| k.1))));
            call!(a, 2, (),);
        }
        call!(d, 2, (),);
    }
}

pub fn d3d9(o: &mut Vec<String>) {
    let Some(f) = find(c"d3d9.dll", c"Direct3DCreate9") else {
        o.push("Direct3D 9 がありません (DirectX 9.0c を入れると入ります)".into());
        return;
    };
    // SAFETY: 表の番号・構造体の大きさは d3d9.h のもの
    unsafe {
        let d = transmute::<usize, unsafe extern "system" fn(u32) -> This>(f)(32);
        if d.is_null() {
            o.push("Direct3D 9 を始められません".into());
            return;
        }
        let mut id = vec![0u64; 140];
        if call!(d, 5, (u32, u32, *mut u64), 0, 0, id.as_mut_ptr()) >= 0 {
            o.push(identity(std::slice::from_raw_parts(id.as_ptr().cast(), 1120), 1056));
        }
        const HAL: u32 = 1;
        const X8R8G8B8: u32 = 22;
        let mut c = [0u32; 80];
        let hr = call!(d, 14, (u32, u32, *mut u32), 0, HAL, c.as_mut_ptr());
        if hr < 0 {
            o.push(format!("GPU で描けません ({hr:#010x})"));
        } else {
            let shader = |v: u32| format!("{}.{}", v >> 8 & 0xff, v & 0xff);
            o.push(format!("頂点シェーダー {}・ピクセル シェーダー {}・テクスチャの上限 {}x{}・2 の累乗だけ {}", shader(c[49]), shader(c[51]), c[22], c[23], if c[15] & 2 != 0 && c[15] & 0x100 == 0 { "はい" } else { "いいえ" }));
            for (name, fmt) in [("YUY2", four(b"YUY2")), ("UYVY", four(b"UYVY")), ("YV12", four(b"YV12")), ("NV12", four(b"NV12"))] {
                let s = call!(d, 10, (u32, u32, u32, u32, u32, u32), 0, HAL, X8R8G8B8, 0, 1, fmt);
                let t = call!(d, 13, (u32, u32, u32, u32), 0, HAL, fmt, X8R8G8B8);
                o.push(format!("{name}: 面 {}・画面の色への変換 {}", result(s), result(t)));
            }
            let t = |fmt: u32| result(call!(d, 10, (u32, u32, u32, u32, u32, u32), 0, HAL, X8R8G8B8, 0, 3, fmt));
            o.push(format!("テクスチャ: 明るさだけ (L8) {}・32-bit float {}", t(50), t(116)));
        }
        call!(d, 2, (),);
    }
}

pub fn dsound(o: &mut Vec<String>) {
    type Each = unsafe extern "system" fn(*const [u8; 16], *const u16, *const u16, *mut c_void) -> i32;
    unsafe extern "system" fn each(g: *const [u8; 16], name: *const u16, _: *const u16, out: *mut c_void) -> i32 {
        // SAFETY: out は下の Vec、name は 0 で終わる
        unsafe {
            let n = (0..256).take_while(|&i| *name.add(i) != 0).count();
            (*(out as *mut Vec<(Option<[u8; 16]>, String)>)).push(((!g.is_null()).then(|| g.read_unaligned()), text(std::slice::from_raw_parts(name, n))));
        }
        1
    }
    let eight = find(c"dsound.dll", c"DirectSoundCreate8");
    o.push(format!("DirectSound 8: {}", if eight.is_some() { "ある" } else { "ない (DirectX 7 のもの)" }));
    let (Some(list), Some(create)) = (find(c"dsound.dll", c"DirectSoundEnumerateW"), eight.or_else(|| find(c"dsound.dll", c"DirectSoundCreate"))) else {
        o.push("DirectSound がありません".into());
        return;
    };
    let mut v: Vec<(Option<[u8; 16]>, String)> = Vec::new();
    // SAFETY: 型は dsound.h の宣言と同じ
    unsafe {
        transmute::<usize, unsafe extern "system" fn(Each, *mut c_void) -> Hr>(list)(each, (&raw mut v).cast());
        o.push(format!("機器: {}", v.iter().skip(1).map(|d| d.1.clone()).collect::<Vec<_>>().join("・")));
        // 試験のとき: 名前にこの言葉のある機器だけを開く
        let want = std::env::var("LEMONTEAVIDEO_AUDIO_DEVICE").ok();
        let Some(dev) = v.iter().find(|d| want.as_ref().is_none_or(|w| d.1.contains(w.as_str()))) else {
            o.push("開く機器がありません".into());
            return;
        };
        let mut d: This = null_mut();
        let hr = transmute::<usize, unsafe extern "system" fn(*const [u8; 16], *mut This, This) -> Hr>(create)(dev.0.as_ref().map_or(null(), |g| g), &mut d, null_mut());
        if hr < 0 {
            o.push(format!("「{}」を開けません ({hr:#010x})", dev.1));
            return;
        }
        let mut c = [0u32; 24];
        c[0] = 96;
        call!(d, 4, (*mut u32), c.as_mut_ptr());
        o.push(format!("「{}」: レート {}〜{} Hz・16 ビット {}・ステレオ {}・Windows の代わりのドライバー {}", dev.1, c[2], c[3], if c[1] & 8 != 0 { "○" } else { "×" }, if c[1] & 2 != 0 { "○" } else { "×" }, if c[1] & 0x20 != 0 { "はい (遅れが大きい)" } else { "いいえ" }));
        call!(d, 2, (),);
    }
}

/// 書き出しに使う、Windows Media のエンコーダー (media の wmv_encoder/dmo.rs と同じもの)
pub fn wmv(o: &mut Vec<String>) {
    const ENCODER: [u32; 4] = [0xd23b90d0, 0x46bd144f, 0xe4591d84, 0x59dc19eb];
    const MEDIA_OBJECT: [u32; 4] = [0xd8ad0f58, 0x41025494, 0x79ecc597, 0xf4bc598e];
    const PROPERTY_STORE: [u32; 4] = [0x886d8eeb, 0x44468cf2, 0xbacd028d, 0x99cfbd1d];
    const PROPERTY_BAG: [u32; 4] = [0x55272a00, 0x11ce42cb, 0xaa003581, 0x51b84b00];
    let (Some(init), Some(make)) = (find(c"ole32.dll", c"CoInitializeEx"), find(c"ole32.dll", c"CoCreateInstance")) else { return };
    let mut p: This = null_mut();
    // SAFETY: 型は objbase.h の宣言と同じ。1 は CLSCTX_INPROC_SERVER
    let hr = unsafe {
        transmute::<usize, unsafe extern "system" fn(This, u32) -> Hr>(init)(null_mut(), 0);
        transmute::<usize, unsafe extern "system" fn(*const [u32; 4], This, u32, *const [u32; 4], *mut This) -> Hr>(make)(&ENCODER, null_mut(), 1, &MEDIA_OBJECT, &mut p)
    };
    if hr < 0 || p.is_null() {
        o.push(format!("ありません ({hr:#010x})。Windows Media Player 9 以降と一緒に入ります"));
        return;
    }
    let has = |id: &[u32; 4]| {
        let mut q: This = null_mut();
        // SAFETY: どの部品にもある関数。受け取れたら返す
        unsafe {
            if call!(p, 0, (*const [u32; 4], *mut This), id, &mut q) < 0 || q.is_null() {
                return "×";
            }
            call!(q, 2, (),);
        }
        "○"
    };
    o.push(format!("あります。設定の渡し方: IPropertyStore {}・IPropertyBag {}", has(&PROPERTY_STORE), has(&PROPERTY_BAG)));
}
