//! macOS: CoreMIDI。
//!
//! 使うのは少しだけなので、C の関数を直接呼ぶ。機器の一覧は、クライアントを初めて作ったスレッドの CFRunLoop で、抜き差しの知らせを受け取ったときに新しくなる。
//! それで、クライアントを作って知らせを待ち続けるスレッドを、1 つだけ持つ（`client`）。

use super::{Sink, number, split};
use crate::clock::ticks as now;
use std::ffi::{CStr, c_char, c_void};
use std::sync::{Mutex, OnceLock, PoisonError};

type Ref = u32;
type Status = i32;
type CfString = *const c_void;

#[repr(C, packed(4))]
struct Packet {
    time: u64,
    length: u16,
    data: [u8; 256],
}

#[repr(C, packed(4))]
struct PacketList {
    count: u32,
    first: Packet,
}

type Read = extern "C" fn(list: *const PacketList, port: *mut c_void, source: *mut c_void);

#[link(name = "CoreMIDI", kind = "framework")]
unsafe extern "C" {
    static kMIDIPropertyDisplayName: CfString;
    fn MIDIClientCreate(name: CfString, notify: *const c_void, me: *mut c_void, out: *mut Ref) -> Status;
    fn MIDIInputPortCreate(client: Ref, name: CfString, read: Read, me: *mut c_void, out: *mut Ref) -> Status;
    fn MIDIPortConnectSource(port: Ref, source: Ref, me: *mut c_void) -> Status;
    fn MIDIPortDisconnectSource(port: Ref, source: Ref) -> Status;
    fn MIDIPortDispose(port: Ref) -> Status;
    fn MIDIGetNumberOfSources() -> usize;
    fn MIDIGetSource(at: usize) -> Ref;
    fn MIDIObjectGetStringProperty(object: Ref, what: CfString, out: *mut CfString) -> Status;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFRunLoopDefaultMode: CfString;
    fn CFStringCreateWithCString(alloc: *const c_void, text: *const c_char, encoding: u32) -> CfString;
    fn CFStringGetCString(s: CfString, out: *mut c_char, size: isize, encoding: u32) -> u8;
    fn CFRelease(o: *const c_void);
    fn CFRunLoopRunInMode(mode: CfString, secs: f64, once: u8) -> i32;
}

const UTF8: u32 = 0x0800_0100;
/// kCFRunLoopRunFinished
const FINISHED: i32 = 1;

fn client() -> Option<Ref> {
    static ONE: OnceLock<Option<Ref>> = OnceLock::new();
    *ONE.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel();
        let run = move || {
            let mut c = 0;
            // SAFETY: 名前は、呼んでいる間生きている
            let r = unsafe { named(c"LemonTea Video Tool", |n| MIDIClientCreate(n, std::ptr::null(), std::ptr::null_mut(), &mut c)) };
            let _ = tx.send((r == 0).then_some(c));
            while r == 0 {
                // SAFETY: このスレッドの CFRunLoop を回すだけ
                let why = unsafe { CFRunLoopRunInMode(kCFRunLoopDefaultMode, 3600.0, 0) };
                // 待つもののないときは、すぐに返る
                if why == FINISHED {
                    std::thread::sleep(std::time::Duration::from_secs(1));
                }
            }
        };
        std::thread::Builder::new().name("midi-client".into()).spawn(run).ok()?;
        // （はじめは、OS の MIDI のサーバーが起きるまで、少しかかる）
        rx.recv_timeout(std::time::Duration::from_secs(20)).ok().flatten()
    })
}

fn named<T>(name: &CStr, f: impl FnOnce(CfString) -> T) -> T {
    // SAFETY: 作ったものは、使い終わってから放す
    unsafe {
        let n = CFStringCreateWithCString(std::ptr::null(), name.as_ptr(), UTF8);
        let r = f(n);
        CFRelease(n);
        r
    }
}

fn sources() -> Vec<(Ref, String)> {
    if client().is_none() {
        return Vec::new();
    }
    // SAFETY: 番号は数の中。文字は放す
    unsafe {
        (0..MIDIGetNumberOfSources())
            .map(|i| {
                let s = MIDIGetSource(i);
                let (mut n, mut b) = (std::ptr::null(), [0 as c_char; 512]);
                if MIDIObjectGetStringProperty(s, kMIDIPropertyDisplayName, &mut n) == 0 && !n.is_null() {
                    CFStringGetCString(n, b.as_mut_ptr(), b.len() as isize, UTF8);
                    CFRelease(n);
                }
                (s, CStr::from_ptr(b.as_ptr()).to_string_lossy().trim().to_string())
            })
            .collect()
    }
}

pub fn list() -> Vec<String> {
    number(sources().into_iter().map(|s| s.1).collect())
}

/// 届け先。口を片付けたときに、`read` が動いている途中のことがあるので、入れ物（数十バイト）は放さずに、中身だけを空にする
type Slot = Mutex<Option<Sink>>;

pub struct Port {
    port: Ref,
    source: Ref,
    to: &'static Slot,
}

extern "C" fn read(list: *const PacketList, to: *mut c_void, _: *mut c_void) {
    let at = now();
    // SAFETY: list は、呼ばれている間だけ生きている。to の入れ物は、放さない
    unsafe {
        let to = (*(to as *const Slot)).lock().unwrap_or_else(PoisonError::into_inner);
        let Some(to) = &*to else { return };
        let mut p = &raw const (*list).first;
        for _ in 0..(&raw const (*list).count).read_unaligned() {
            let n = (&raw const (*p).length).read_unaligned() as usize;
            let data = (&raw const (*p).data).cast::<u8>();
            split(std::slice::from_raw_parts(data, n), |b| to(at, b));
            // 次のものは、4 バイトの境から（Apple シリコンの決まり。Intel では詰めてある）
            let end = data.add(n) as usize;
            p = if cfg!(target_arch = "aarch64") { (end + 3) & !3 } else { end } as *const Packet;
        }
    }
}

impl Port {
    pub fn open(id: &str, to: Sink) -> Result<Port, String> {
        let all = sources();
        let at = number(all.iter().map(|s| s.1.clone()).collect()).iter().position(|n| n == id).ok_or(tr!("つながっていません"))?;
        let mut p = Port { port: 0, source: all[at].0, to: Box::leak(Box::new(Mutex::new(Some(to)))) };
        let fail = |r: Status| tf!("開けませんでした (番号 {r})");
        // SAFETY: `to` の入れ物は、放さない
        unsafe {
            let me = p.to as *const Slot as *mut c_void;
            let r = named(c"in", |n| MIDIInputPortCreate(client().unwrap_or(0), n, read, me, &mut p.port));
            if r != 0 {
                p.port = 0;
                return Err(fail(r));
            }
            match MIDIPortConnectSource(p.port, p.source, std::ptr::null_mut()) {
                0 => Ok(p),
                r => Err(fail(r)),
            }
        }
    }

    pub fn alive(&self) -> bool {
        // SAFETY: 番号は数の中
        unsafe { (0..MIDIGetNumberOfSources()).any(|i| MIDIGetSource(i) == self.source) }
    }
}

impl Drop for Port {
    fn drop(&mut self) {
        if self.port != 0 {
            // SAFETY: 自分で作った口
            unsafe {
                MIDIPortDisconnectSource(self.port, self.source);
                MIDIPortDispose(self.port);
            }
        }
        *self.to.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }
}

/// 試験用の、仮の鍵盤
#[cfg(test)]
pub mod keys {
    use super::*;

    #[link(name = "CoreMIDI", kind = "framework")]
    unsafe extern "C" {
        fn MIDISourceCreate(client: Ref, name: CfString, out: *mut Ref) -> Status;
        fn MIDIEndpointDispose(endpoint: Ref) -> Status;
        fn MIDIReceived(source: Ref, list: *const PacketList) -> Status;
        fn MIDIPacketListInit(list: *mut PacketList) -> *mut Packet;
        fn MIDIPacketListAdd(list: *mut PacketList, size: usize, at: *mut Packet, time: u64, n: usize, data: *const u8) -> *mut Packet;
    }

    pub struct Keys(Ref);

    impl Keys {
        /// MIDI のサーバーがなければ None
        pub fn new(name: &str) -> Option<Keys> {
            let (client, name, mut s) = (client()?, std::ffi::CString::new(name).ok()?, 0);
            // SAFETY: 名前は、呼んでいる間生きている
            let r = unsafe { named(&name, |n| MIDISourceCreate(client, n, &mut s)) };
            (r == 0).then_some(Keys(s))
        }

        /// まとめて 1 回で送る（時刻を変えて、別々のパケットに分ける。どれも昔の時刻なので、すぐに届く）
        pub fn send(&self, all: &[[u8; 3]]) {
            // SAFETY: 書き込む先は、渡した大きさまで
            unsafe {
                let mut list = std::mem::zeroed::<[PacketList; 8]>();
                let to = list.as_mut_ptr();
                let mut p = MIDIPacketListInit(to);
                for (i, m) in all.iter().enumerate() {
                    let n = if matches!(m[0] & 0xf0, 0xc0 | 0xd0) { 2 } else { 3 };
                    p = MIDIPacketListAdd(to, size_of_val(&list), p, i as u64 + 1, n, m.as_ptr());
                    assert!(!p.is_null());
                }
                assert_eq!(MIDIReceived(self.0, to), 0);
            }
        }
    }

    impl Drop for Keys {
        fn drop(&mut self) {
            // SAFETY: 自分で作ったもの
            unsafe { MIDIEndpointDispose(self.0) };
        }
    }
}
