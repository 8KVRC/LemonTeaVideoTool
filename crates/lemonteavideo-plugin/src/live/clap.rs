//! CLAP の実体: 処理（音のスレッド）と、状態・値（メインのスレッド）。

use super::{Bus, Dsp, Happening, News, Place, What, audio, wires::Wires};
use crate::Result;
use crate::clap::{Instance, ev_push, param_event};
use crate::clap_abi::*;
use std::ffi::c_void;
use std::sync::Arc;
use std::sync::atomic::Ordering;

pub struct Share(pub Instance);
// SAFETY: 処理の関数は音のスレッド（`Live::dsp` の鍵の中）、ほかはメインのスレッドだけが呼ぶ
unsafe impl Sync for Share {}

impl Share {
    pub fn news(&self) -> News {
        let s = &self.0.shared;
        News { touched: s.dirty.swap(false, Ordering::AcqRel), restart: s.restart.swap(false, Ordering::AcqRel), held: s.held.load(Ordering::Acquire) > 0, flush: s.flush.load(Ordering::Acquire), open: false, values: std::mem::take(&mut *s.out_values.lock().unwrap()).into_iter().collect() }
    }
}

/// どの種類のイベントも、頭は同じ
#[repr(C)]
#[derive(Clone, Copy)]
union Ev {
    header: clap_event_header,
    note: clap_event_note,
    expression: clap_event_note_expression,
    param: clap_event_param_value,
    midi: clap_event_midi,
}

fn header<T>(ty: u16, time: u32) -> clap_event_header {
    clap_event_header { size: size_of::<T>() as u32, time, space_id: CLAP_CORE_EVENT_SPACE_ID, ty, flags: 0 }
}

unsafe extern "C" fn size(l: *const clap_input_events) -> u32 {
    unsafe { &*((*l).ctx as *const Vec<Ev>) }.len() as u32
}

unsafe extern "C" fn get(l: *const clap_input_events, i: u32) -> *const clap_event_header {
    unsafe { &*((*l).ctx as *const Vec<Ev>) }.get(i as usize).map_or(std::ptr::null(), |e| e as *const Ev as *const clap_event_header)
}

pub struct ClapDsp {
    i: Arc<Share>,
    bus: Arc<Bus>,
    rate: f64,
    frames: usize,
    offline: bool,
    /// 曲が 64-bit float
    double: bool,
    ins: Wires,
    outs: Wires,
    dialects: u32,
    on: bool,
    running: bool,
    steady: i64,
    latency: u32,
    list: Vec<Ev>,
    /// 鳴らしている音符（番号, 鍵, 高さのずれ（セント））
    held: Vec<(i32, i16, f32)>,
    bend: f32,
    transport: Box<clap_event_transport>,
}

// SAFETY: イベントの並びの中の場所は、処理を呼んでいる間だけ使う
unsafe impl Send for ClapDsp {}

impl ClapDsp {
    pub fn new(i: Arc<Share>, bus: Arc<Bus>, rate: f64, frames: usize, offline: bool, double: bool) -> Result<ClapDsp> {
        if i.0.port_list(false).first().is_none_or(|p| p.0 == 0) {
            return Err(tr!("出力のないプラグインは使えません").into());
        }
        // SAFETY: 数だけの構造体
        let transport = Box::new(unsafe { std::mem::zeroed() });
        let mut d = ClapDsp { i, bus, rate, frames, offline, double, ins: Wires::default(), outs: Wires::default(), dialects: 0, on: false, running: false, steady: 0, latency: 0, list: Vec::new(), held: Vec::new(), bend: 0.0, transport };
        if !d.start() {
            return Err(tr!("プラグインを有効にできませんでした (activate)").into());
        }
        Ok(d)
    }

    fn start(&mut self) -> bool {
        let i = &self.i.0;
        let (a, b) = (i.port_list(true), i.port_list(false));
        // どのポートも 64-bit を受け付けるときだけ、64-bit で渡す（混ぜられないプラグインがあるため）
        let wide = self.double && a.iter().chain(&b).all(|p| p.1 & CLAP_AUDIO_PORT_SUPPORTS_64BITS != 0);
        let count = |v: &[(usize, u32)]| v.iter().map(|p| p.0).collect::<Vec<_>>();
        self.ins = Wires::new(&count(&a), self.frames, wide);
        self.outs = Wires::new(&count(&b), self.frames, wide);
        self.dialects = i.note_dialects();
        if let Some(set) = i.render.and_then(|r| r.set) {
            unsafe { set(i.p, if self.offline { CLAP_RENDER_OFFLINE } else { CLAP_RENDER_REALTIME }) };
        }
        self.on = i.pl().activate.is_some_and(|f| unsafe { f(i.p, self.rate, 1, self.frames as u32) });
        self.latency = i.get_latency();
        // 有効にしている間に「変わった」と知らせるものがある。もう読んだので、作り直しの求めとして扱わない
        i.shared.restart.store(false, Ordering::Release);
        self.on
    }

    fn stop(&mut self) {
        let i = &self.i.0;
        if self.running
            && let Some(f) = i.pl().stop_processing
        {
            audio(|| unsafe { f(i.p) });
        }
        if self.on
            && let Some(f) = i.pl().deactivate
        {
            unsafe { f(i.p) };
        }
        (self.running, self.on) = (false, false);
    }

    fn note(&mut self, ty: u16, time: u32, id: i32, key: i16, velocity: f64) {
        self.list.push(Ev { note: clap_event_note { header: header::<clap_event_note>(ty, time), note_id: id, port_index: 0, channel: 0, key, velocity } });
    }

    fn midi(&mut self, time: u32, data: [u8; 3]) {
        self.list.push(Ev { midi: clap_event_midi { header: header::<clap_event_midi>(CLAP_EVENT_MIDI, time), port_index: 0, data } });
    }

    fn express(&mut self, time: u32, what: i32, id: i32, key: i16, value: f64) {
        self.list.push(Ev { expression: clap_event_note_expression { header: header::<clap_event_note_expression>(CLAP_EVENT_NOTE_EXPRESSION, time), expression_id: what, note_id: id, port_index: 0, channel: 0, key, value } });
    }

    /// 音符ごとの高さのずれ（半音）
    fn tuning(&self, cents: f32) -> f64 {
        let bend = if self.by_midi() { 0.0 } else { self.bend as f64 * 2.0 };
        cents as f64 / 100.0 + bend
    }

    /// ピッチベンドなどを、MIDI のまま送れるか
    fn by_midi(&self) -> bool {
        self.dialects & CLAP_NOTE_DIALECT_MIDI != 0
    }

    fn push(&mut self, e: &Happening) {
        let t = e.at;
        let clap = self.dialects & CLAP_NOTE_DIALECT_CLAP != 0;
        let seven = |v: f32| (v.clamp(0.0, 1.0) * 127.0).round() as u8;
        match e.what {
            What::Param { id, value } => self.list.push(Ev { param: clap_event_param_value { header: header::<clap_event_param_value>(CLAP_EVENT_PARAM_VALUE, t), ..param_event(id, value) } }),
            What::On { note, key, vel, cents } => {
                self.held.push((note, key as i16, cents));
                if clap {
                    self.note(CLAP_EVENT_NOTE_ON, t, note, key as i16, vel as f64);
                    let d = self.tuning(cents);
                    if d != 0.0 {
                        self.express(t, CLAP_NOTE_EXPRESSION_TUNING, note, key as i16, d);
                    }
                } else if self.by_midi() {
                    self.midi(t, [0x90, key, seven(vel).max(1)]);
                }
            }
            What::Off { note, key } => {
                self.held.retain(|h| (h.0, h.1) != (note, key as i16));
                if clap {
                    self.note(CLAP_EVENT_NOTE_OFF, t, note, key as i16, 0.0);
                } else if self.by_midi() {
                    self.midi(t, [0x80, key, 0]);
                }
            }
            What::Bend(v) => {
                self.bend = v;
                if self.by_midi() {
                    let b = ((v.clamp(-1.0, 1.0) as f64 + 1.0) * 8192.0).round().min(16383.0) as u16;
                    self.midi(t, [0xE0, (b & 127) as u8, (b >> 7) as u8]);
                } else if clap {
                    for (id, key, cents) in self.held.clone() {
                        self.express(t, CLAP_NOTE_EXPRESSION_TUNING, id, key, self.tuning(cents));
                    }
                }
            }
            What::Pressure(v) if self.by_midi() => self.midi(t, [0xD0, seven(v), 0]),
            What::Pressure(v) if clap => {
                for (id, key, _) in self.held.clone() {
                    self.express(t, CLAP_NOTE_EXPRESSION_PRESSURE, id, key, v as f64);
                }
            }
            What::Cc { cc, value } if self.by_midi() => self.midi(t, [0xB0, cc & 127, seven(value)]),
            _ => {}
        }
    }
}

impl Dsp for ClapDsp {
    fn wires(&mut self) -> (&mut Wires, &mut Wires) {
        (&mut self.ins, &mut self.outs)
    }

    fn run(&mut self, n: usize, events: &mut dyn Iterator<Item = Happening>, at: &Place) -> bool {
        let share = self.i.clone();
        let i = &share.0;
        let Some(process) = i.pl().process.filter(|_| self.on) else { return false };
        if !self.running {
            self.running = i.pl().start_processing.is_none_or(|f| unsafe { f(i.p) });
            if !self.running {
                return false;
            }
        }
        self.list.clear();
        // 頼まれたやり取りは、この処理で済む
        i.shared.flush.store(false, Ordering::Release);
        for (id, value) in self.bus.take_edits() {
            self.push(&Happening { at: 0, what: What::Param { id, value } });
        }
        events.for_each(|e| self.push(&e));
        let beat = |b: f64| (b * CLAP_BEATTIME_FACTOR).round() as i64;
        let secs = |s: f64| (s * CLAP_SECTIME_FACTOR).round() as i64;
        let mut flags = CLAP_TRANSPORT_HAS_TEMPO | CLAP_TRANSPORT_HAS_BEATS_TIMELINE | CLAP_TRANSPORT_HAS_SECONDS_TIMELINE | CLAP_TRANSPORT_HAS_TIME_SIGNATURE;
        if at.playing {
            flags |= CLAP_TRANSPORT_IS_PLAYING;
        }
        if at.cycle.is_some() {
            flags |= CLAP_TRANSPORT_IS_LOOP_ACTIVE;
        }
        let c = at.cycle.unwrap_or_default();
        let loops = at.cycle_secs.unwrap_or_default();
        *self.transport = clap_event_transport {
            header: header::<clap_event_transport>(CLAP_EVENT_TRANSPORT, 0),
            flags,
            song_pos_beats: beat(at.beat),
            song_pos_seconds: secs(at.pos as f64 / self.rate),
            tempo: at.bpm,
            tempo_inc: 0.0,
            loop_start_beats: beat(c.0),
            loop_end_beats: beat(c.1),
            loop_start_seconds: secs(loops.0),
            loop_end_seconds: secs(loops.1),
            bar_start: beat(at.bar),
            bar_number: at.bar_no,
            tsig_num: at.meter.0,
            tsig_denom: at.meter.1,
        };
        let buffers = |w: &mut Wires| -> Vec<clap_audio_buffer> {
            (0..w.ports())
                .map(|k| {
                    let (count, p) = (w.channels(k) as u32, w.pointers(k));
                    let (a, b) = if w.wide { (std::ptr::null_mut(), p as *mut *mut f64) } else { (p as *mut *mut f32, std::ptr::null_mut()) };
                    clap_audio_buffer { data32: a, data64: b, channel_count: count, latency: 0, constant_mask: 0 }
                })
                .collect()
        };
        let (inputs, mut outputs) = (buffers(&mut self.ins), buffers(&mut self.outs));
        let list = clap_input_events { ctx: &self.list as *const Vec<Ev> as *mut c_void, size: Some(size), get: Some(get) };
        let out = clap_output_events { ctx: &*i.shared as *const _ as *mut c_void, try_push: Some(ev_push) };
        let p = clap_process {
            steady_time: self.steady,
            frames_count: n as u32,
            transport: &*self.transport as *const _ as *const c_void,
            audio_inputs: inputs.as_ptr(),
            audio_outputs: outputs.as_mut_ptr(),
            audio_inputs_count: inputs.len() as u32,
            audio_outputs_count: outputs.len() as u32,
            in_events: &list,
            out_events: &out,
        };
        let r = unsafe { process(i.p, &p) };
        self.steady += n as i64;
        r != CLAP_PROCESS_ERROR
    }

    fn pause(&mut self) {
        self.stop();
    }

    fn resume(&mut self) -> bool {
        self.held.clear();
        self.start()
    }

    fn flush(&mut self) {
        let i = &self.i.0;
        i.shared.flush.store(false, Ordering::Release);
        let e: Vec<_> = self.bus.take_edits().into_iter().map(|(id, v)| param_event(id, v)).collect();
        // 有効にしている間は、音のスレッドの仕事
        if self.on { audio(|| i.flush_values(&e)) } else { i.flush_values(&e) }
    }

    fn reset(&mut self) -> bool {
        if self.on
            && let Some(f) = self.i.0.pl().reset
        {
            unsafe { f(self.i.0.p) };
        }
        self.held.clear();
        self.on
    }

    fn latency(&self) -> u32 {
        self.latency
    }
}

impl Drop for ClapDsp {
    fn drop(&mut self) {
        self.stop();
    }
}
