//! Linux: ALSA のシーケンサー（PipeWire でも、MIDI の機器はここに出る）。
//!
//! 機器ごとに、小さなクライアントを 1 つ作って、相手の口につなぐ。届くのを待つスレッドも、機器ごとに 1 つ。

use super::{Sink, number};
use crate::clock::ticks as now;
use alsa::Direction;
use alsa::seq::{Addr, ClientIter, EvCtrl, EvNote, EventType, PortCap, PortIter, PortSubscribe, PortSubscribeIter, PortType, QuerySubsType, Seq};
use std::cell::OnceCell;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::thread::JoinHandle;

const NAME: &std::ffi::CStr = c"LemonTea Video Tool";

thread_local! {
    /// 一覧を見るためのクライアント（見回りのスレッドのもの。毎回作ると、作って消した知らせが、ほかのアプリに毎秒届く）
    static LOOK: OnceCell<Seq> = const { OnceCell::new() };
}

/// 読める口と、名前。シーケンサーがなければ空
fn ports() -> Vec<(Addr, String)> {
    LOOK.with(|l| {
        if l.get().is_none() {
            let Ok(seq) = Seq::open(None, Some(Direction::Capture), true) else { return Vec::new() };
            let _ = seq.set_client_name(NAME);
            let _ = l.set(seq);
        }
        l.get().map(found).unwrap_or_default()
    })
}

fn found(seq: &Seq) -> Vec<(Addr, String)> {
    let mut v = Vec::new();
    for c in ClientIter::new(seq) {
        let client = c.get_name().unwrap_or_default().to_string();
        // 0 は ALSA の時計など。「Midi Through」は、アプリどうしをつなぐための口。自分のもの
        if c.get_client() == 0 || client == "Midi Through" || client.as_bytes() == NAME.to_bytes() {
            continue;
        }
        for p in PortIter::new(seq, c.get_client()) {
            if !p.get_capability().contains(PortCap::READ | PortCap::SUBS_READ) || p.get_capability().contains(PortCap::NO_EXPORT) {
                continue;
            }
            // 口の名前に、機器の名前が入っていないものがある
            let port = p.get_name().unwrap_or_default().to_string();
            v.push((p.addr(), if port.starts_with(&client) { port } else { format!("{client}: {port}") }));
        }
    }
    v
}

pub fn list() -> Vec<String> {
    number(ports().into_iter().map(|p| p.1).collect())
}

pub struct Port {
    quit: Arc<AtomicBool>,
    /// 相手の口と、まだつながっているか（抜くと、カーネルがつなぎを消す）
    alive: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Port {
    pub fn open(id: &str, to: Sink) -> Result<Port, String> {
        let why = |e: alsa::Error| tf!("開けませんでした (番号 {})", e.errno());
        let ports = ports();
        let at = number(ports.iter().map(|p| p.1.clone()).collect()).iter().position(|n| n == id).ok_or(tr!("つながっていません"))?;
        let seq = Seq::open(None, Some(Direction::Capture), true).map_err(why)?;
        seq.set_client_name(NAME).map_err(why)?;
        let port = seq.create_simple_port(c"in", PortCap::WRITE | PortCap::NO_EXPORT, PortType::MIDI_GENERIC | PortType::APPLICATION).map_err(why)?;
        let s = PortSubscribe::empty().map_err(why)?;
        s.set_sender(ports[at].0);
        let me = Addr { client: seq.client_id().map_err(why)?, port };
        s.set_dest(me);
        seq.subscribe_port(&s).map_err(why)?;
        let (quit, alive) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(true)));
        let (q, a) = (quit.clone(), alive.clone());
        let thread = std::thread::Builder::new().name("midi".into()).spawn(move || run(&seq, me, &q, &a, &to)).map_err(|e| e.to_string())?;
        Ok(Port { quit, alive, thread: Some(thread) })
    }

    pub fn alive(&self) -> bool {
        self.alive.load(Relaxed)
    }
}

fn run(seq: &Seq, me: Addr, quit: &AtomicBool, alive: &AtomicBool, to: &Sink) {
    let mut seen = std::time::Instant::now();
    while !quit.load(Relaxed) {
        // （シグナルで途切れることもあるので、だめでも続ける）
        if alsa::poll::poll_all(&[&(seq, Some(Direction::Capture))], 200).is_err() {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        if seen.elapsed().as_millis() > 500 {
            seen = std::time::Instant::now();
            alive.store(PortSubscribeIter::new(seq, me, QuerySubsType::WRITE).next().is_some(), Relaxed);
        }
        let mut from = seq.input();
        while let Ok(e) = from.event_input() {
            let at = now();
            let note = |kind: u8| e.get_data::<EvNote>().map(|n| [kind | n.channel & 15, n.note, n.velocity]);
            let ctrl = |f: fn(EvCtrl) -> [u8; 3]| e.get_data::<EvCtrl>().map(f);
            let bytes = match e.get_type() {
                EventType::Noteon => note(0x90),
                EventType::Noteoff => note(0x80),
                EventType::Controller => ctrl(|c| [0xb0 | c.channel & 15, c.param as u8, c.value as u8]),
                EventType::Pgmchange => ctrl(|c| [0xc0 | c.channel & 15, c.value as u8, 0]),
                EventType::Chanpress => ctrl(|c| [0xd0 | c.channel & 15, c.value as u8, 0]),
                EventType::Pitchbend => ctrl(|c| {
                    let v = (c.value + 8192).clamp(0, 16383);
                    [0xe0 | c.channel & 15, (v & 127) as u8, (v >> 7) as u8]
                }),
                _ => None,
            };
            if let Some(b) = bytes {
                to(at, b);
            }
        }
    }
}

impl Drop for Port {
    fn drop(&mut self) {
        self.quit.store(true, Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// 試験用の、仮の鍵盤
#[cfg(test)]
pub mod keys {
    use super::*;
    use alsa::seq::Event;

    pub struct Keys(Seq, i32);

    impl Keys {
        /// シーケンサーがなければ None
        pub fn new(name: &str) -> Option<Keys> {
            let seq = Seq::open(None, Some(Direction::Playback), true).ok()?;
            seq.set_client_name(&std::ffi::CString::new(name).ok()?).ok()?;
            let port = seq.create_simple_port(c"out", PortCap::READ | PortCap::SUBS_READ, PortType::MIDI_GENERIC | PortType::APPLICATION).ok()?;
            Some(Keys(seq, port))
        }

        pub fn send(&self, all: &[[u8; 3]]) {
            for [a, b, c] in all {
                let (channel, x, y) = (a & 15, *b as i32, *c as i32);
                let note = EvNote { channel, note: *b, velocity: *c, ..Default::default() };
                let ctrl = |param: i32, value: i32| EvCtrl { channel, param: param as u32, value };
                let mut e = match a & 0xf0 {
                    0x80 => Event::new(EventType::Noteoff, &note),
                    0x90 => Event::new(EventType::Noteon, &note),
                    0xb0 => Event::new(EventType::Controller, &ctrl(x, y)),
                    0xc0 => Event::new(EventType::Pgmchange, &ctrl(0, x)),
                    0xd0 => Event::new(EventType::Chanpress, &ctrl(0, x)),
                    _ => Event::new(EventType::Pitchbend, &ctrl(0, (y << 7 | x) - 8192)),
                };
                e.set_source(self.1);
                e.set_subs();
                e.set_direct();
                self.0.event_output_direct(&mut e).unwrap();
            }
        }
    }
}
