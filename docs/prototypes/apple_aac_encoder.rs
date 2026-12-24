//! 試作: iTunes の CoreAudioToolbox.dll で AAC を作る
//! 使い方: aacat <iTunesのフォルダ> <rate> <ch> <bitrate> <mode 0..3> < f32le PCM > out.aac (ADTS)
use std::ffi::c_void;
use std::io::{Read, Write};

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

#[link(name = "kernel32")]
extern "system" {
    fn LoadLibraryExW(name: *const u16, file: *mut c_void, flags: u32) -> *mut c_void;
    fn GetProcAddress(m: *mut c_void, name: *const u8) -> *mut c_void;
    fn SetDllDirectoryW(p: *const u16) -> i32;
}

fn w(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}
const fn fcc(s: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*s)
}

struct Input {
    buf: Vec<f32>,
    ch: u32,
    eof: bool,
}

unsafe extern "C" fn input_proc(_c: ConvRef, n: *mut u32, data: *mut AudioBufferList, _d: *mut *mut PacketDesc, user: *mut c_void) -> i32 {
    let inp = &mut *(user as *mut Input);
    let want = (*n).max(1) as usize;
    if inp.eof {
        *n = 0;
        (*data).buf[0].size = 0;
        return 0;
    }
    let mut bytes = vec![0u8; want * inp.ch as usize * 4];
    let mut got = 0;
    let mut stdin = std::io::stdin().lock();
    while got < bytes.len() {
        match stdin.read(&mut bytes[got..]) {
            Ok(0) | Err(_) => break,
            Ok(k) => got += k,
        }
    }
    let frames = got / (inp.ch as usize * 4);
    if frames == 0 {
        inp.eof = true;
        *n = 0;
        (*data).buf[0].size = 0;
        return 0;
    }
    inp.buf = bytes[..frames * inp.ch as usize * 4].chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
    *n = frames as u32;
    (*data).buf[0].n_ch = inp.ch;
    (*data).buf[0].size = (frames * inp.ch as usize * 4) as u32;
    (*data).buf[0].data = inp.buf.as_mut_ptr() as *mut c_void;
    0
}

fn adts(len: usize, rate: u32, ch: u32) -> [u8; 7] {
    let rates = [96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350];
    let sf = rates.iter().position(|&r| r == rate).unwrap() as u8;
    let fl = len + 7;
    [
        0xFF,
        0xF1,
        (1 << 6) | (sf << 2) | ((ch >> 2) as u8 & 1),
        (((ch & 3) as u8) << 6) | ((fl >> 11) as u8 & 3),
        (fl >> 3) as u8,
        (((fl & 7) as u8) << 5) | 0x1F,
        0xFC,
    ]
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let dir = &a[1];
    let rate: u32 = a[2].parse().unwrap();
    let ch: u32 = a[3].parse().unwrap();
    let bitrate: u32 = a[4].parse().unwrap();
    let mode: u32 = a[5].parse().unwrap();
    unsafe {
        SetDllDirectoryW(w(dir).as_ptr());
        let path = format!("{}\\CoreAudioToolbox.dll", dir.trim_end_matches('\\'));
        let h = LoadLibraryExW(w(&path).as_ptr(), std::ptr::null_mut(), 0x8);
        assert!(!h.is_null(), "LoadLibrary 失敗");
        let sym = |n: &str| {
            let p = GetProcAddress(h, format!("{n}\0").as_ptr());
            assert!(!p.is_null(), "{n} がない");
            p
        };
        let new: FnNew = std::mem::transmute(sym("AudioConverterNew"));
        let set: FnSet = std::mem::transmute(sym("AudioConverterSetProperty"));
        let get: FnGet = std::mem::transmute(sym("AudioConverterGetProperty"));
        let getinfo: FnGetInfo = std::mem::transmute(sym("AudioConverterGetPropertyInfo"));
        let fill: FnFill = std::mem::transmute(sym("AudioConverterFillComplexBuffer"));
        let dispose: FnDispose = std::mem::transmute(sym("AudioConverterDispose"));

        let inf = Asbd {
            sample_rate: rate as f64,
            format_id: fcc(b"lpcm"),
            format_flags: 1 | 8, // float, packed
            bytes_per_packet: 4 * ch,
            frames_per_packet: 1,
            bytes_per_frame: 4 * ch,
            channels_per_frame: ch,
            bits_per_channel: 32,
            reserved: 0,
        };
        let outf = Asbd { sample_rate: rate as f64, format_id: fcc(b"aac "), frames_per_packet: 1024, channels_per_frame: ch, ..Default::default() };
        let mut conv: ConvRef = std::ptr::null_mut();
        let st = new(&inf, &outf, &mut conv);
        assert_eq!(st, 0, "AudioConverterNew: {st}");
        let q: u32 = 127;
        eprintln!("quality: {}", set(conv, fcc(b"cdqu"), 4, &q as *const _ as _));
        eprintln!("mode {mode}: {}", set(conv, fcc(b"acbf"), 4, &mode as *const _ as _));
        // 選べるビットレート
        let mut sz = 0u32;
        let mut wr = 0u8;
        if getinfo(conv, fcc(b"aebr"), &mut sz, &mut wr) == 0 {
            let mut v = vec![0f64; sz as usize / 8];
            get(conv, fcc(b"aebr"), &mut sz, v.as_mut_ptr() as _);
            let r: Vec<u32> = v.chunks(2).map(|p| p[1] as u32).collect();
            eprintln!("bitrates: {:?}", r);
        }
        eprintln!("bitrate {bitrate}: {}", set(conv, fcc(b"brat"), 4, &bitrate as *const _ as _));
        let mut prim = [0u32; 2];
        let mut sz = 8;
        get(conv, fcc(b"prim"), &mut sz, prim.as_mut_ptr() as _);
        eprintln!("priming: {:?}", prim);

        let mut inp = Input { buf: vec![], ch, eof: false };
        let mut out = vec![0u8; 32768];
        let mut stdout = std::io::stdout().lock();
        let mut total = 0u64;
        let mut pk = 0u64;
        loop {
            let mut abl = AudioBufferList { n: 1, buf: [AudioBuffer { n_ch: ch, size: out.len() as u32, data: out.as_mut_ptr() as _ }] };
            let mut np: u32 = 1;
            let mut desc = [PacketDesc::default(); 1];
            let st = fill(conv, input_proc, &mut inp as *mut _ as _, &mut np, &mut abl, desc.as_mut_ptr());
            if st != 0 {
                eprintln!("fill: {st}");
                break;
            }
            if np == 0 {
                break;
            }
            let len = desc[0].size as usize;
            stdout.write_all(&adts(len, rate, ch)).unwrap();
            stdout.write_all(&out[desc[0].start as usize..desc[0].start as usize + len]).unwrap();
            total += len as u64;
            pk += 1;
        }
        dispose(conv);
        eprintln!("packets {pk}, avg {} kbps", total * 8 * rate as u64 / 1024 / pk.max(1) / 1000);
    }
}
