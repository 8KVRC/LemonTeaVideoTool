//! VST3 の実体: 処理（音のスレッド）と、状態・値（メインのスレッド）。

use super::{Bus, Dsp, Happening, News, Place, What, wires::Wires};
use crate::Result;
use crate::vst3::{Events, Instance, ParamChanges};
use crate::vst3_abi::*;
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::Arc;

pub struct Share(pub Instance);
// SAFETY: 処理の関数は音のスレッド（`Live::dsp` の鍵の中）、ほかはメインのスレッドだけが呼ぶ
unsafe impl Sync for Share {}

impl Share {
    pub fn news(&self) -> News {
        let mut e = self.0.edits();
        let take = std::mem::take::<bool>;
        News { touched: take(&mut e.dirty) | take(&mut e.values), restart: take(&mut e.restart) | take(&mut e.midi), held: e.held > 0, flush: !e.queue.is_empty(), open: take(&mut e.open), values: std::mem::take(&mut e.changed).into_iter().collect() }
    }
}

pub struct Vst3Dsp {
    i: Arc<Share>,
    bus: Arc<Bus>,
    rate: f64,
    frames: usize,
    mode: i32,
    double: bool,
    ins: Wires,
    outs: Wires,
    on: bool,
    running: bool,
    latency: u32,
    inc: ParamChanges,
    out: ParamChanges,
    notes: Events,
    /// プラグインが出した音符（使わない）
    spill: Events,
    midi: HashMap<i16, ParamID>,
    /// 流し始めてから処理した長さ
    done: i64,
}

impl Vst3Dsp {
    pub fn new(i: Arc<Share>, bus: Arc<Bus>, rate: f64, frames: usize, offline: bool, double: bool) -> Result<Vst3Dsp> {
        if i.0.processor.is_null() {
            return Err(tr!("音声の処理 (IAudioProcessor) がありません").into());
        }
        if i.0.main_channels().1 == 0 {
            return Err(tr!("出力のないプラグインは使えません").into());
        }
        i.0.edits().live = true;
        let mut d = Vst3Dsp { i, bus, rate, frames, mode: if offline { kOffline } else { kRealtime }, double, ins: Wires::default(), outs: Wires::default(), on: false, running: false, latency: 0, inc: ParamChanges::new(), out: ParamChanges::new(), notes: Events::new(), spill: Events::new(), midi: HashMap::new(), done: 0 };
        d.arrange();
        if !d.start() {
            return Err(tr!("プラグインを有効にできませんでした (setActive)").into());
        }
        Ok(d)
    }

    fn buses(&self, dir: i32) -> Vec<usize> {
        let c = self.i.0.component;
        let v = unsafe { vtbl::<IComponentVtbl>(c) };
        (0..unsafe { (v.getBusCount)(c, kAudio, dir) })
            .map(|k| {
                let mut b: BusInfo = unsafe { std::mem::zeroed() };
                if unsafe { (v.getBusInfo)(c, kAudio, dir, k, &mut b) } == kResultOk { b.channelCount.clamp(0, 64) as usize } else { 0 }
            })
            .collect()
    }

    /// メインの入力と出力を、ステレオにするよう頼む（ほかのバスは、今の並びのまま。断られたら、プラグインの並びに合わせる）
    fn arrange(&self) {
        let p = self.i.0.processor;
        let v = unsafe { vtbl::<IAudioProcessorVtbl>(p) };
        let now = |dir: i32| -> Vec<u64> {
            self.buses(dir)
                .iter()
                .enumerate()
                .map(|(k, n)| {
                    let mut a = 0u64;
                    let known = unsafe { (v.getBusArrangement)(p, dir, k as i32, &mut a) } == kResultOk && a != 0;
                    if k == 0 && *n > 0 { kSpeakerStereo } else if known { a } else if *n == 1 { kSpeakerMono } else { (1u64 << (*n).min(63)) - 1 }
                })
                .collect()
        };
        let (mut a, mut b) = (now(kInput), now(kOutput));
        unsafe { (v.setBusArrangements)(p, a.as_mut_ptr(), a.len() as i32, b.as_mut_ptr(), b.len() as i32) };
    }

    fn start(&mut self) -> bool {
        let (p, c) = (self.i.0.processor, self.i.0.component);
        let (pv, cv) = unsafe { (vtbl::<IAudioProcessorVtbl>(p), vtbl::<IComponentVtbl>(c)) };
        let wide = self.double && unsafe { (pv.canProcessSampleSize)(p, kSample64) } == kResultOk;
        let mut setup = ProcessSetup { processMode: self.mode, symbolicSampleSize: if wide { kSample64 } else { kSample32 }, maxSamplesPerBlock: self.frames as i32, sampleRate: self.rate };
        unsafe { (pv.setupProcessing)(p, &mut setup) };
        let (a, b) = (self.buses(kInput), self.buses(kOutput));
        // 使うのは最初のバスだけ。ほかは閉じておき、無音と受け皿を渡す
        for (dir, v) in [(kInput, &a), (kOutput, &b)] {
            for k in 0..v.len() as i32 {
                unsafe { (cv.activateBus)(c, kAudio, dir, k, (k == 0) as u8) };
            }
        }
        if unsafe { (cv.getBusCount)(c, kEvent, kInput) } > 0 {
            unsafe { (cv.activateBus)(c, kEvent, kInput, 0, 1) };
        }
        self.ins = Wires::new(&a, self.frames, wide);
        self.outs = Wires::new(&b, self.frames, wide);
        self.on = unsafe { (cv.setActive)(c, 1) } == kResultOk;
        self.latency = unsafe { (pv.getLatencySamples)(p) };
        // 有効にしている間に「変わった」と知らせるものがある。もう読んだので、作り直しの求めとして扱わない
        {
            let mut e = self.i.0.edits();
            (e.restart, e.midi) = (false, false);
        }
        self.midi = self.i.0.midi_map();
        self.on
    }

    fn stop(&mut self) {
        let (p, c) = (self.i.0.processor, self.i.0.component);
        if self.running {
            unsafe { (vtbl::<IAudioProcessorVtbl>(p).setProcessing)(p, 0) };
        }
        if self.on {
            unsafe { (vtbl::<IComponentVtbl>(c).setActive)(c, 0) };
        }
        (self.running, self.on) = (false, false);
    }

    /// 画面と曲の設定で変わった値を、処理に渡す並びに入れる
    fn collect(&mut self) {
        self.inc.clear();
        if let Some(mut e) = self.i.0.try_edits() {
            e.queue.drain(..).for_each(|(id, v)| self.inc.add_at(id, 0, v));
        }
        for (id, v) in self.bus.take_edits() {
            self.inc.add_at(id, 0, v.clamp(0.0, 1.0));
        }
    }

    /// 処理が出した値（メーターなど）を、画面へ
    fn moved(&mut self) {
        let v = self.out.last();
        self.out.clear();
        if !v.is_empty()
            && let Ok(mut m) = self.bus.moved.try_lock()
        {
            m.extend(v);
        }
        self.spill.list().clear();
    }

    fn push(&mut self, e: &Happening, beat: f64) {
        let at = e.at as i32;
        let mut note = |ty, data| self.notes.list().push(Event { busIndex: 0, sampleOffset: at, ppqPosition: beat, flags: 0, ty, data });
        let mut control = |cc: i16, v: f64| {
            if let Some(id) = self.midi.get(&cc) {
                self.inc.add_at(*id, at, v.clamp(0.0, 1.0));
            }
        };
        match e.what {
            What::On { note: id, key, vel, cents } => note(kNoteOnEvent, EventData { noteOn: NoteOnEvent { channel: 0, pitch: key as i16, tuning: cents, velocity: vel, length: 0, noteId: id } }),
            What::Off { note: id, key } => note(kNoteOffEvent, EventData { noteOff: NoteOffEvent { channel: 0, pitch: key as i16, velocity: 0.0, noteId: id, tuning: 0.0 } }),
            What::Param { id, value } => {
                self.inc.add_at(id, at, value.clamp(0.0, 1.0));
                // オートメーションで動いた値も、画面のつまみに映す
                if let Ok(mut m) = self.bus.moved.try_lock() {
                    m.insert(id, value.clamp(0.0, 1.0));
                }
            }
            What::Cc { cc, value } => control(cc as i16, value as f64),
            What::Bend(v) => control(kPitchBend, (v as f64 + 1.0) / 2.0),
            What::Pressure(v) => control(kAfterTouch, v as f64),
        }
    }

    fn call(&mut self, n: usize, context: &mut ProcessContext) -> bool {
        let p = self.i.0.processor;
        let buffers = |w: &mut Wires, input: bool| -> Vec<AudioBusBuffers> {
            (0..w.ports()).map(|k| AudioBusBuffers { numChannels: w.channels(k) as i32, silenceFlags: if input && k > 0 { (1u64 << w.channels(k).min(63)) - 1 } else { 0 }, channelBuffers32: w.pointers(k) as *mut *mut f32 }).collect()
        };
        let (mut a, mut b) = if n > 0 { (buffers(&mut self.ins, true), buffers(&mut self.outs, false)) } else { (Vec::new(), Vec::new()) };
        let ptr = |v: &mut Vec<AudioBusBuffers>| if v.is_empty() { std::ptr::null_mut() } else { v.as_mut_ptr() };
        let mut d = ProcessData {
            processMode: self.mode,
            symbolicSampleSize: if self.outs.wide { kSample64 } else { kSample32 },
            numSamples: n as i32,
            numInputs: a.len() as i32,
            numOutputs: b.len() as i32,
            inputs: ptr(&mut a),
            outputs: ptr(&mut b),
            inputParameterChanges: self.inc.ptr(),
            outputParameterChanges: self.out.ptr(),
            inputEvents: self.notes.ptr(),
            outputEvents: self.spill.ptr(),
            processContext: context as *mut ProcessContext as *mut c_void,
        };
        let ok = unsafe { (vtbl::<IAudioProcessorVtbl>(p).process)(p, &mut d) } == kResultOk;
        self.moved();
        ok
    }

    fn run_on(&mut self) -> bool {
        if self.on && !self.running {
            let p = self.i.0.processor;
            // 知らないと答えるものもあるので、結果は見ない
            unsafe { (vtbl::<IAudioProcessorVtbl>(p).setProcessing)(p, 1) };
            self.running = true;
        }
        self.on
    }
}

impl Dsp for Vst3Dsp {
    fn wires(&mut self) -> (&mut Wires, &mut Wires) {
        (&mut self.ins, &mut self.outs)
    }

    fn run(&mut self, n: usize, events: &mut dyn Iterator<Item = Happening>, at: &Place) -> bool {
        if !self.run_on() {
            return false;
        }
        self.collect();
        self.notes.list().clear();
        let per = at.bpm / 60.0 / self.rate;
        events.for_each(|e| self.push(&e, at.beat + if at.playing { e.at as f64 * per } else { 0.0 }));
        let c = at.cycle.unwrap_or_default();
        let mut context = ProcessContext {
            state: kProjectTimeMusicValid | kTempoValid | kBarPositionValid | kTimeSigValid | kContTimeValid | if at.playing { kPlaying } else { 0 } | if at.cycle.is_some() { kCycleValid | kCycleActive } else { 0 },
            sampleRate: self.rate,
            projectTimeSamples: at.pos,
            continousTimeSamples: self.done,
            projectTimeMusic: at.beat,
            barPositionMusic: at.bar,
            cycleStartMusic: c.0,
            cycleEndMusic: c.1,
            tempo: at.bpm,
            timeSigNumerator: at.meter.0 as i32,
            timeSigDenominator: at.meter.1 as i32,
            ..Default::default()
        };
        self.done += n as i64;
        self.call(n, &mut context)
    }

    fn pause(&mut self) {
        self.stop();
    }

    fn resume(&mut self) -> bool {
        self.start()
    }

    fn flush(&mut self) {
        self.collect();
        if !self.inc.last().is_empty() && self.run_on() {
            // 長さ 0 の処理は、値のやり取りだけ
            self.notes.list().clear();
            self.call(0, &mut ProcessContext { sampleRate: self.rate, tempo: 120.0, state: kTempoValid, ..Default::default() });
        }
    }

    fn reset(&mut self) -> bool {
        // 音のスレッドからできるのは、処理を止めて始め直すことだけ（残った音を消し切るのは `restart`）
        if self.running {
            let p = self.i.0.processor;
            let f = unsafe { vtbl::<IAudioProcessorVtbl>(p).setProcessing };
            unsafe {
                f(p, 0);
                f(p, 1);
            }
        }
        false
    }

    fn latency(&self) -> u32 {
        self.latency
    }
}

impl Drop for Vst3Dsp {
    fn drop(&mut self) {
        self.stop();
    }
}
