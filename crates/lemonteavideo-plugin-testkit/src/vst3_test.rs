//! 試験用の VST3 プラグイン: 音源「Test Synth 3」（メインの出力のほかに、モノラルの出力。値・状態・先読み・画面）と、
//! エフェクト「Test Echo 3」（32 サンプル遅らせて音量を掛ける。サイドチェインの入力つき）。
//! 処理と画面（controller）は別のクラスで、値にない状態は、ホストの作るメッセージでやり取りする
#![allow(non_upper_case_globals, non_snake_case)]

use crate::tone::*;
use crate::vst3_abi::*;
use std::ffi::{CStr, c_char, c_void};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};

pub const SYNTH: TUID = *b"LemonTestSynth3\0";
pub const ECHO: TUID = *b"LemonTestEcho3\0\0";
const CONTROL: TUID = *b"LemonTestCtrl3\0\0";
const ECHO_LATENCY: usize = 32;

/// 口（仮想関数表の場所）を並べた物。`this` から、本体の頭を求める
macro_rules! part {
    ($this:expr, $T:ty, $field:ident) => {
        unsafe { &mut *(($this as *mut u8).sub(std::mem::offset_of!($T, $field)) as *mut $T) }
    };
}

fn put(to: *mut *mut c_void, p: *mut c_void) -> tresult {
    unsafe {
        *to = p;
        if p.is_null() {
            return kNoInterface;
        }
        (vtbl::<FUnknownVtbl>(p).addRef)(p);
    }
    kResultOk
}

fn text(s: &str, to: &mut [u16]) {
    s.encode_utf16().take(to.len() - 1).enumerate().for_each(|(i, c)| to[i] = c);
}

// ---------------------------------------------------------------------------
// 処理の側（IComponent・IAudioProcessor・IConnectionPoint）
// ---------------------------------------------------------------------------

#[repr(C)]
struct Part {
    component: *const IComponentVtbl,
    processor: *const IAudioProcessorVtbl,
    link: *const IConnectionPointVtbl,
    refs: AtomicU32,
    fx: bool,
    setup: (i32, usize),
    active: bool,
    tone: Tone,
    volume: Mutex<f64>,
    octave: Mutex<i64>,
    ahead: bool,
    /// 開いている、使わないバス
    extra: bool,
}

fn part_qi(p: &mut Part, iid: *const TUID, obj: *mut *mut c_void) -> tresult {
    let i = unsafe { *iid };
    let at = if i == IID_FUnknown || i == IID_IPluginBase || i == IID_IComponent {
        &p.component as *const _ as *mut c_void
    } else if i == IID_IAudioProcessor {
        &p.processor as *const _ as *mut c_void
    } else if i == IID_IConnectionPoint {
        &p.link as *const _ as *mut c_void
    } else {
        std::ptr::null_mut()
    };
    put(obj, at)
}
fn part_release(p: &mut Part) -> u32 {
    let n = p.refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if n == 0 {
        drop(unsafe { Box::from_raw(p as *mut Part) });
    }
    n
}
macro_rules! unknown {
    ($qi:ident, $add:ident, $rel:ident, $T:ty, $field:ident, $all:ident, $end:ident) => {
        unsafe extern "system" fn $qi(this: *mut c_void, iid: *const TUID, obj: *mut *mut c_void) -> tresult {
            $all(part!(this, $T, $field), iid, obj)
        }
        unsafe extern "system" fn $add(this: *mut c_void) -> u32 {
            part!(this, $T, $field).refs.fetch_add(1, Ordering::AcqRel) + 1
        }
        unsafe extern "system" fn $rel(this: *mut c_void) -> u32 {
            $end(part!(this, $T, $field))
        }
    };
}
unknown!(pc_qi, pc_add, pc_rel, Part, component, part_qi, part_release);
unknown!(pp_qi, pp_add, pp_rel, Part, processor, part_qi, part_release);
unknown!(pl_qi, pl_add, pl_rel, Part, link, part_qi, part_release);

unsafe extern "system" fn ok1(_: *mut c_void) -> tresult {
    kResultOk
}
unsafe extern "system" fn ok2(_: *mut c_void, _: *mut c_void) -> tresult {
    kResultOk
}
unsafe extern "system" fn c_controller(_: *mut c_void, cid: *mut TUID) -> tresult {
    unsafe { *cid = CONTROL };
    kResultOk
}
unsafe extern "system" fn c_mode(_: *mut c_void, _: i32) -> tresult {
    kNotImplemented
}
/// バスごとのチャンネル数
fn buses(fx: bool, ty: i32, dir: i32) -> &'static [i32] {
    match (fx, ty, dir) {
        (true, kAudio, kInput) => &[2, 2],
        (true, kAudio, _) => &[2],
        (false, kAudio, kOutput) => &[2, 1],
        (false, kEvent, kInput) => &[1],
        _ => &[],
    }
}
unsafe extern "system" fn c_count(this: *mut c_void, ty: i32, dir: i32) -> i32 {
    buses(part!(this, Part, component).fx, ty, dir).len() as i32
}
unsafe extern "system" fn c_bus(this: *mut c_void, ty: i32, dir: i32, i: i32, b: *mut BusInfo) -> tresult {
    let Some(n) = buses(part!(this, Part, component).fx, ty, dir).get(i as usize) else { return kInvalidArgument };
    let mut o = BusInfo { mediaType: ty, direction: dir, channelCount: *n, name: [0; 128], busType: (i > 0) as i32, flags: kDefaultActive };
    text(if i == 0 { "Main" } else { "Extra" }, &mut o.name);
    unsafe { *b = o };
    kResultOk
}
unsafe extern "system" fn c_routing(_: *mut c_void, _: *mut c_void, _: *mut c_void) -> tresult {
    kNotImplemented
}
unsafe extern "system" fn c_activate_bus(this: *mut c_void, _: i32, _: i32, i: i32, on: TBool) -> tresult {
    let p = part!(this, Part, component);
    if p.active {
        wrong("VST3: 有効な間に activateBus");
    }
    if i > 0 {
        p.extra |= on != 0;
    }
    kResultOk
}
unsafe extern "system" fn c_active(this: *mut c_void, on: TBool) -> tresult {
    let p = part!(this, Part, component);
    p.active = on != 0;
    p.tone.ahead = p.ahead;
    p.tone.extra = if p.fx { ECHO_LATENCY } else { 0 };
    p.tone.clear();
    if p.extra {
        wrong("VST3: 使わないバスを開いている");
    }
    kResultOk
}
unsafe extern "system" fn c_set_state(this: *mut c_void, s: *mut c_void) -> tresult {
    let Some(v) = read(s) else { return kResultFalse };
    let p = part!(this, Part, component);
    *p.volume.lock().unwrap() = v[0];
    p.ahead = v[1] >= 0.5;
    *p.octave.lock().unwrap() = v[2] as i64;
    kResultOk
}
unsafe extern "system" fn c_get_state(this: *mut c_void, s: *mut c_void) -> tresult {
    let p = part!(this, Part, component);
    let v = [*p.volume.lock().unwrap(), p.ahead as u8 as f64, *p.octave.lock().unwrap() as f64];
    write(s, &v)
}
fn read(s: *mut c_void) -> Option<[f64; 3]> {
    let mut b = [0u8; 24];
    let mut n = 0;
    unsafe { (vtbl::<IBStreamVtbl>(s).read)(s, b.as_mut_ptr() as *mut c_void, 24, &mut n) };
    (n == 24).then(|| std::array::from_fn(|i| f64::from_le_bytes(b[i * 8..i * 8 + 8].try_into().unwrap())))
}
fn write(s: *mut c_void, v: &[f64]) -> tresult {
    let mut b: Vec<u8> = v.iter().flat_map(|v| v.to_le_bytes()).collect();
    unsafe { (vtbl::<IBStreamVtbl>(s).write)(s, b.as_mut_ptr() as *mut c_void, b.len() as i32, std::ptr::null_mut()) }
}
static COMPONENT: IComponentVtbl = IComponentVtbl {
    base: IPluginBaseVtbl { base: FUnknownVtbl { queryInterface: pc_qi, addRef: pc_add, release: pc_rel }, initialize: ok2, terminate: ok1 },
    getControllerClassId: c_controller,
    setIoMode: c_mode,
    getBusCount: c_count,
    getBusInfo: c_bus,
    getRoutingInfo: c_routing,
    activateBus: c_activate_bus,
    setActive: c_active,
    setState: c_set_state,
    getState: c_get_state,
};

unsafe extern "system" fn p_arrange(this: *mut c_void, i: *mut u64, ni: i32, o: *mut u64, no: i32) -> tresult {
    let fx = part!(this, Part, processor).fx;
    let same = |p: *mut u64, n: i32, want: &[i32]| n as usize == want.len() && want.iter().enumerate().all(|(k, c)| unsafe { *p.add(k) } == if *c == 1 { kSpeakerMono } else { kSpeakerStereo });
    if same(i, ni, buses(fx, kAudio, kInput)) && same(o, no, buses(fx, kAudio, kOutput)) { kResultOk } else { kResultFalse }
}
unsafe extern "system" fn p_arrangement(this: *mut c_void, dir: i32, i: i32, a: *mut u64) -> tresult {
    let Some(c) = buses(part!(this, Part, processor).fx, kAudio, dir).get(i as usize) else { return kInvalidArgument };
    unsafe { *a = if *c == 1 { kSpeakerMono } else { kSpeakerStereo } };
    kResultOk
}
unsafe extern "system" fn p_size(_: *mut c_void, size: i32) -> tresult {
    if size == kSample32 || size == kSample64 { kResultOk } else { kResultFalse }
}
unsafe extern "system" fn p_latency(this: *mut c_void) -> u32 {
    let p = part!(this, Part, processor);
    (if p.fx { ECHO_LATENCY } else { 0 } + if p.ahead { LOOK } else { 0 }) as u32
}
unsafe extern "system" fn p_setup(this: *mut c_void, s: *mut ProcessSetup) -> tresult {
    let (p, s) = (part!(this, Part, processor), unsafe { &*s });
    if p.active {
        wrong("VST3: 有効な間に setupProcessing");
    }
    p.setup = (s.symbolicSampleSize, s.maxSamplesPerBlock as usize);
    p.tone.rate = s.sampleRate;
    kResultOk
}
unsafe extern "system" fn p_processing(this: *mut c_void, _: TBool) -> tresult {
    if !part!(this, Part, processor).active {
        wrong("VST3: 有効にする前に setProcessing");
    }
    kResultOk
}
unsafe extern "system" fn p_tail(_: *mut c_void) -> u32 {
    0
}
unsafe extern "system" fn p_process(this: *mut c_void, d: *mut ProcessData) -> tresult {
    let (p, d) = (part!(this, Part, processor), unsafe { &mut *d });
    let n = d.numSamples as usize;
    if !p.active || d.symbolicSampleSize != p.setup.0 || n > p.setup.1 {
        wrong("VST3: 準備と違う process");
        return kResultFalse;
    }
    // 値の変化: 音源のピッチベンドだけは、書いてある位置で
    let mut bends: Vec<(i32, f64)> = Vec::new();
    if !d.inputParameterChanges.is_null() {
        let c = d.inputParameterChanges;
        let cv = unsafe { vtbl::<IParameterChangesVtbl>(c) };
        for i in 0..unsafe { (cv.getParameterCount)(c) } {
            let q = unsafe { (cv.getParameterData)(c, i) };
            let qv = unsafe { vtbl::<IParamValueQueueVtbl>(q) };
            let (id, count) = unsafe { ((qv.getParameterId)(q), (qv.getPointCount)(q)) };
            for k in 0..count {
                let (mut at, mut v) = (0, 0.0);
                unsafe { (qv.getPoint)(q, k, &mut at, &mut v) };
                match id {
                    VOLUME => *p.volume.lock().unwrap() = v,
                    BEND => bends.push((at, (v * 2.0 - 1.0) * 2.0)),
                    AHEAD if (v >= 0.5) != p.ahead => {
                        p.ahead = v >= 0.5;
                        // 遅れが変わったことを、出力の値で画面の側に知らせる
                        let o = d.outputParameterChanges;
                        if o.is_null() {
                            wrong("VST3: outputParameterChanges がない");
                        } else {
                            let mut x = 0;
                            let q = unsafe { (vtbl::<IParameterChangesVtbl>(o).addParameterData)(o, &LATE, &mut x) };
                            unsafe { (vtbl::<IParamValueQueueVtbl>(q).addPoint)(q, 0, p.ahead as u8 as f64, &mut x) };
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    if n == 0 {
        return kResultOk;
    }
    let (ins, outs) = (buses(p.fx, kAudio, kInput), buses(p.fx, kAudio, kOutput));
    let bus = |v: *mut AudioBusBuffers, count: i32, want: &[i32]| count as usize == want.len() && want.iter().enumerate().all(|(k, c)| unsafe { (*v.add(k)).numChannels } == *c && !unsafe { (*v.add(k)).channelBuffers32 }.is_null());
    if !bus(d.inputs, d.numInputs, ins) || !bus(d.outputs, d.numOutputs, outs) {
        wrong("VST3: バスの数が違う");
        return kResultFalse;
    }
    if let Some(c) = unsafe { (d.processContext as *const ProcessContext).as_ref() } {
        *SEEN.lock().unwrap() = [c.tempo, c.projectTimeMusic, c.barPositionMusic, c.timeSigNumerator as f64, c.timeSigDenominator as f64, (c.state & kPlaying != 0) as u8 as f64, c.cycleStartMusic, c.cycleEndMusic];
    }
    let mut events: Vec<Event> = Vec::new();
    if !d.inputEvents.is_null() {
        let e = d.inputEvents;
        let ev = unsafe { vtbl::<IEventListVtbl>(e) };
        for i in 0..unsafe { (ev.getEventCount)(e) } {
            let mut x: Event = unsafe { std::mem::zeroed() };
            unsafe { (ev.getEvent)(e, i, &mut x) };
            events.push(x);
        }
    }
    let wide = d.symbolicSampleSize == kSample64;
    let at = |b: *mut AudioBusBuffers, k: usize, c: usize, i: usize| -> *mut c_void {
        unsafe {
            let ch = (*b.add(k)).channelBuffers32;
            if wide { (*(ch as *mut *mut f64).add(c)).add(i) as *mut c_void } else { (*ch.add(c)).add(i) as *mut c_void }
        }
    };
    let get = |q: *mut c_void| unsafe { if wide { *(q as *mut f64) } else { *(q as *mut f32) as f64 } };
    let set = |q: *mut c_void, v: f64| unsafe { if wide { *(q as *mut f64) = v } else { *(q as *mut f32) = v as f32 } };
    p.tone.octave = *p.octave.lock().unwrap();
    p.tone.volume = *p.volume.lock().unwrap();
    let (mut k, mut b) = (0, 0);
    let mut top = 0f64;
    for i in 0..n {
        while k < events.len() && events[k].sampleOffset as usize <= i {
            let e = &events[k];
            unsafe {
                match e.ty {
                    kNoteOnEvent => p.tone.on(e.data.noteOn.noteId, e.data.noteOn.pitch, e.data.noteOn.velocity as f64, e.data.noteOn.tuning as f64),
                    kNoteOffEvent => p.tone.off(e.data.noteOff.noteId, e.data.noteOff.pitch),
                    _ => {}
                }
            }
            k += 1;
        }
        while b < bends.len() && bends[b].0 as usize <= i {
            p.tone.bend = bends[b].1;
            b += 1;
        }
        let v = if p.fx {
            let x = [get(at(d.inputs, 0, 0, i)), get(at(d.inputs, 0, 1, i))];
            // サイドチェインの音も混ざる（ふだんは無音）
            let side = get(at(d.inputs, 1, 0, i));
            p.tone.pass(x.map(|v| (v + side) * p.tone.volume * 2.0))
        } else {
            [p.tone.next(); 2]
        };
        top = top.max(v[0].abs());
        (0..2).for_each(|c| set(at(d.outputs, 0, c, i), v[c]));
        if outs.len() > 1 {
            set(at(d.outputs, 1, 0, i), 0.0);
        }
    }
    let o = d.outputParameterChanges;
    if !o.is_null() {
        let mut x = 0;
        let q = unsafe { (vtbl::<IParameterChangesVtbl>(o).addParameterData)(o, &METER, &mut x) };
        unsafe { (vtbl::<IParamValueQueueVtbl>(q).addPoint)(q, 0, top.min(1.0), &mut x) };
    }
    kResultOk
}
static PROCESSOR: IAudioProcessorVtbl = IAudioProcessorVtbl {
    base: FUnknownVtbl { queryInterface: pp_qi, addRef: pp_add, release: pp_rel },
    setBusArrangements: p_arrange,
    getBusArrangement: p_arrangement,
    canProcessSampleSize: p_size,
    getLatencySamples: p_latency,
    setupProcessing: p_setup,
    setProcessing: p_processing,
    process: p_process,
    getTailSamples: p_tail,
};
unsafe extern "system" fn l_notify(this: *mut c_void, msg: *mut c_void) -> tresult {
    let v = unsafe { vtbl::<IMessageVtbl>(msg) };
    if unsafe { CStr::from_ptr((v.getMessageID)(msg)) } != c"octave" {
        return kResultFalse;
    }
    let mut n = 0;
    unsafe {
        let a = (v.getAttributes)(msg);
        (vtbl::<IAttributeListVtbl>(a).getInt)(a, c"n".as_ptr(), &mut n);
    }
    *part!(this, Part, link).octave.lock().unwrap() += n;
    kResultOk
}
static PART_LINK: IConnectionPointVtbl = IConnectionPointVtbl { base: FUnknownVtbl { queryInterface: pl_qi, addRef: pl_add, release: pl_rel }, connect: ok2, disconnect: ok2, notify: l_notify };

// ---------------------------------------------------------------------------
// 画面の側（IEditController・IMidiMapping・IConnectionPoint）
// ---------------------------------------------------------------------------

#[repr(C)]
struct Control {
    control: *const IEditControllerVtbl,
    midi: *const IMidiMappingVtbl,
    link: *const IConnectionPointVtbl,
    refs: AtomicU32,
    host: *mut c_void,
    handler: *mut c_void,
    peer: *mut c_void,
    values: [f64; 6],
}

fn control_qi(p: &mut Control, iid: *const TUID, obj: *mut *mut c_void) -> tresult {
    let i = unsafe { *iid };
    let at = if i == IID_FUnknown || i == IID_IPluginBase || i == IID_IEditController {
        &p.control as *const _ as *mut c_void
    } else if i == IID_IMidiMapping {
        &p.midi as *const _ as *mut c_void
    } else if i == IID_IConnectionPoint {
        &p.link as *const _ as *mut c_void
    } else {
        std::ptr::null_mut()
    };
    put(obj, at)
}
fn control_release(p: &mut Control) -> u32 {
    let n = p.refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if n == 0 {
        drop(unsafe { Box::from_raw(p as *mut Control) });
    }
    n
}
unknown!(ec_qi, ec_add, ec_rel, Control, control, control_qi, control_release);
unknown!(em_qi, em_add, em_rel, Control, midi, control_qi, control_release);
unknown!(el_qi, el_add, el_rel, Control, link, control_qi, control_release);

unsafe extern "system" fn e_init(this: *mut c_void, host: *mut c_void) -> tresult {
    part!(this, Control, control).host = host;
    kResultOk
}
unsafe extern "system" fn e_component_state(this: *mut c_void, s: *mut c_void) -> tresult {
    if let Some(v) = read(s) {
        let p = part!(this, Control, control);
        (p.values[VOLUME as usize], p.values[AHEAD as usize]) = (v[0], v[1]);
    }
    kResultOk
}
unsafe extern "system" fn e_state(_: *mut c_void, _: *mut c_void) -> tresult {
    kResultOk
}
const LIST: [(u32, &str, i32, f64, i32); 5] = [(VOLUME, "Volume", 0, 0.5, kCanAutomate), (AHEAD, "Look Ahead", 1, 0.0, kCanAutomate), (METER, "Meter", 0, 0.0, kIsReadOnly), (BEND, "Pitch Bend", 0, 0.5, kIsHidden), (LATE, "Late", 0, 0.0, kIsHidden | kIsReadOnly)];
unsafe extern "system" fn e_count(_: *mut c_void) -> i32 {
    LIST.len() as i32
}
unsafe extern "system" fn e_info(_: *mut c_void, i: i32, info: *mut ParameterInfo) -> tresult {
    let Some((id, name, steps, default, flags)) = LIST.get(i as usize).copied() else { return kInvalidArgument };
    let mut o = ParameterInfo { id, title: [0; 128], shortTitle: [0; 128], units: [0; 128], stepCount: steps, defaultNormalizedValue: default, unitId: 0, flags };
    text(name, &mut o.title);
    unsafe { *info = o };
    kResultOk
}
unsafe extern "system" fn e_text(_: *mut c_void, id: ParamID, v: f64, s: *mut u16) -> tresult {
    let t = if id == AHEAD { if v >= 0.5 { "On" } else { "Off" }.to_string() } else { format!("{:.0} %", v * 100.0) };
    text(&t, unsafe { std::slice::from_raw_parts_mut(s, 128) });
    unsafe { *s.add(t.len()) = 0 };
    kResultOk
}
unsafe extern "system" fn e_parse(_: *mut c_void, id: ParamID, s: *const u16, v: *mut f64) -> tresult {
    let t = utf16(unsafe { std::slice::from_raw_parts(s, 128) });
    match t.trim_end_matches(['%', ' ']).parse::<f64>() {
        Ok(x) if id == VOLUME => {
            unsafe { *v = x / 100.0 };
            kResultOk
        }
        _ => kResultFalse,
    }
}
unsafe extern "system" fn e_same(_: *mut c_void, _: ParamID, v: f64) -> f64 {
    v
}
unsafe extern "system" fn e_get(this: *mut c_void, id: ParamID) -> f64 {
    part!(this, Control, control).values.get(id as usize).copied().unwrap_or(0.0)
}
unsafe extern "system" fn e_set(this: *mut c_void, id: ParamID, v: f64) -> tresult {
    let p = part!(this, Control, control);
    if let Some(x) = p.values.get_mut(id as usize) {
        *x = v;
    }
    if id == LATE && !p.handler.is_null() {
        // 遅れが変わった（kLatencyChanged）
        unsafe { (vtbl::<IComponentHandlerVtbl>(p.handler).restartComponent)(p.handler, 1 << 3) };
    }
    kResultOk
}
unsafe extern "system" fn e_handler(this: *mut c_void, h: *mut c_void) -> tresult {
    part!(this, Control, control).handler = h;
    kResultOk
}
unsafe extern "system" fn e_view(this: *mut c_void, _: *const c_char) -> *mut c_void {
    let p = part!(this, Control, control);
    Box::into_raw(Box::new(View { view: &VIEW, scale: &SCALE, refs: AtomicU32::new(1), owner: p, frame: std::ptr::null_mut(), pane: 0, size: (240, 120) })) as *mut c_void
}
static EDIT: IEditControllerVtbl = IEditControllerVtbl {
    base: IPluginBaseVtbl { base: FUnknownVtbl { queryInterface: ec_qi, addRef: ec_add, release: ec_rel }, initialize: e_init, terminate: ok1 },
    setComponentState: e_component_state,
    setState: e_state,
    getState: e_state,
    getParameterCount: e_count,
    getParameterInfo: e_info,
    getParamStringByValue: e_text,
    getParamValueByString: e_parse,
    normalizedParamToPlain: e_same,
    plainParamToNormalized: e_same,
    getParamNormalized: e_get,
    setParamNormalized: e_set,
    setComponentHandler: e_handler,
    createView: e_view,
};
unsafe extern "system" fn m_get(_: *mut c_void, bus: i32, ch: i16, cc: i16, id: *mut ParamID) -> tresult {
    if (bus, ch, cc) == (0, 0, kPitchBend) {
        unsafe { *id = BEND };
        return kResultOk;
    }
    kResultFalse
}
static MIDI: IMidiMappingVtbl = IMidiMappingVtbl { base: FUnknownVtbl { queryInterface: em_qi, addRef: em_add, release: em_rel }, getMidiControllerAssignment: m_get };
unsafe extern "system" fn k_connect(this: *mut c_void, other: *mut c_void) -> tresult {
    part!(this, Control, link).peer = other;
    kResultOk
}
unsafe extern "system" fn k_disconnect(this: *mut c_void, _: *mut c_void) -> tresult {
    part!(this, Control, link).peer = std::ptr::null_mut();
    kResultOk
}
static CONTROL_LINK: IConnectionPointVtbl = IConnectionPointVtbl { base: FUnknownVtbl { queryInterface: el_qi, addRef: el_add, release: el_rel }, connect: k_connect, disconnect: k_disconnect, notify: ok2 };

/// 画面の操作
#[cfg(windows)]
fn click(v: &mut View, which: u32) {
    let c = unsafe { &mut *v.owner };
    let h = c.handler;
    unsafe {
        let hv = vtbl::<IComponentHandlerVtbl>(h);
        match which {
            1 => {
                (hv.beginEdit)(h, VOLUME);
                c.values[VOLUME as usize] = 0.25;
                (hv.performEdit)(h, VOLUME, 0.25);
                (hv.endEdit)(h, VOLUME);
            }
            2 | 4 => {
                // 値にない状態は、メッセージで処理の側へ。変わったことは IComponentHandler2 で（4 は、知らせない）
                let mut m = std::ptr::null_mut();
                (vtbl::<IHostApplicationVtbl>(c.host).createInstance)(c.host, &IID_IMessage, &IID_IMessage, &mut m);
                let mv = vtbl::<IMessageVtbl>(m);
                (mv.setMessageID)(m, c"octave".as_ptr());
                let a = (mv.getAttributes)(m);
                (vtbl::<IAttributeListVtbl>(a).setInt)(a, c"n".as_ptr(), 1);
                (vtbl::<IConnectionPointVtbl>(c.peer).notify)(c.peer, m);
                (mv.base.release)(m);
                if which == 4 {
                    return;
                }
                let mut h2 = std::ptr::null_mut();
                if (hv.base.queryInterface)(h, &IID_IComponentHandler2, &mut h2) == kResultOk {
                    (vtbl::<IComponentHandler2Vtbl>(h2).setDirty)(h2, 1);
                    (vtbl::<FUnknownVtbl>(h2).release)(h2);
                } else {
                    wrong("VST3: IComponentHandler2 がない");
                }
            }
            _ => {
                let mut r = ViewRect { left: 0, top: 0, right: 320, bottom: 200 };
                (vtbl::<IPlugFrameVtbl>(v.frame).resizeView)(v.frame, v as *mut View as *mut c_void, &mut r);
            }
        }
    }
}

#[repr(C)]
struct View {
    view: *const IPlugViewVtbl,
    scale: *const IPlugViewContentScaleSupportVtbl,
    refs: AtomicU32,
    owner: *mut Control,
    frame: *mut c_void,
    pane: usize,
    size: (i32, i32),
}

fn view_qi(p: &mut View, iid: *const TUID, obj: *mut *mut c_void) -> tresult {
    let i = unsafe { *iid };
    let at = if i == IID_FUnknown || i == IID_IPlugView {
        &p.view as *const _ as *mut c_void
    } else if i == IID_IPlugViewContentScaleSupport {
        &p.scale as *const _ as *mut c_void
    } else {
        std::ptr::null_mut()
    };
    put(obj, at)
}
fn view_release(p: &mut View) -> u32 {
    let n = p.refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if n == 0 {
        if p.pane != 0 {
            wrong("VST3: removed の前に画面を放した");
        }
        drop(unsafe { Box::from_raw(p as *mut View) });
    }
    n
}
unknown!(v_qi, v_add, v_rel, View, view, view_qi, view_release);
unknown!(s_qi, s_add, s_rel, View, scale, view_qi, view_release);

unsafe extern "system" fn v_type(_: *mut c_void, t: *const c_char) -> tresult {
    if unsafe { CStr::from_ptr(t) }.to_bytes_with_nul() == kPlatformTypeHWND { kResultOk } else { kResultFalse }
}
unsafe extern "system" fn v_attached(this: *mut c_void, parent: *mut c_void, _: *const c_char) -> tresult {
    let p = part!(this, View, view);
    if p.frame.is_null() {
        wrong("VST3: setFrame の前に attached");
    }
    #[cfg(windows)]
    {
        let me = this as usize;
        p.pane = pane::create(parent as usize, p.size.0, p.size.1, Box::new(move |w| click(unsafe { &mut *(me as *mut View) }, w)));
    }
    let _ = parent;
    kResultOk
}
unsafe extern "system" fn v_removed(this: *mut c_void) -> tresult {
    let h = std::mem::take(&mut part!(this, View, view).pane);
    #[cfg(windows)]
    pane::destroy(h);
    let _ = h;
    kResultOk
}
unsafe extern "system" fn v_wheel(_: *mut c_void, _: f32) -> tresult {
    kResultFalse
}
unsafe extern "system" fn v_key(_: *mut c_void, _: u16, _: i16, _: i16) -> tresult {
    kResultFalse
}
unsafe extern "system" fn v_size(this: *mut c_void, r: *mut ViewRect) -> tresult {
    let s = part!(this, View, view).size;
    unsafe { *r = ViewRect { left: 0, top: 0, right: s.0, bottom: s.1 } };
    kResultOk
}
unsafe extern "system" fn v_on_size(this: *mut c_void, r: *mut ViewRect) -> tresult {
    let (p, r) = (part!(this, View, view), unsafe { &*r });
    p.size = (r.right - r.left, r.bottom - r.top);
    #[cfg(windows)]
    if p.pane != 0 {
        pane::size(p.pane, p.size.0, p.size.1);
    }
    kResultOk
}
unsafe extern "system" fn v_focus(_: *mut c_void, _: TBool) -> tresult {
    kResultOk
}
unsafe extern "system" fn v_frame(this: *mut c_void, f: *mut c_void) -> tresult {
    part!(this, View, view).frame = f;
    kResultOk
}
unsafe extern "system" fn v_limit(_: *mut c_void, _: *mut ViewRect) -> tresult {
    kResultOk
}
static VIEW: IPlugViewVtbl = IPlugViewVtbl { base: FUnknownVtbl { queryInterface: v_qi, addRef: v_add, release: v_rel }, isPlatformTypeSupported: v_type, attached: v_attached, removed: v_removed, onWheel: v_wheel, onKeyDown: v_key, onKeyUp: v_key, getSize: v_size, onSize: v_on_size, onFocus: v_focus, setFrame: v_frame, canResize: ok1, checkSizeConstraint: v_limit };
unsafe extern "system" fn s_set(_: *mut c_void, _: f32) -> tresult {
    kResultOk
}
static SCALE: IPlugViewContentScaleSupportVtbl = IPlugViewContentScaleSupportVtbl { base: FUnknownVtbl { queryInterface: s_qi, addRef: s_add, release: s_rel }, setContentScaleFactor: s_set };

// ---------------------------------------------------------------------------
// 一覧（IPluginFactory2）
// ---------------------------------------------------------------------------

unsafe extern "system" fn f_qi(this: *mut c_void, iid: *const TUID, obj: *mut *mut c_void) -> tresult {
    let i = unsafe { *iid };
    if i == IID_FUnknown || i == IID_IPluginFactory || i == IID_IPluginFactory2 {
        unsafe { *obj = this };
        return kResultOk;
    }
    unsafe { *obj = std::ptr::null_mut() };
    kNoInterface
}
unsafe extern "system" fn f_ref(_: *mut c_void) -> u32 {
    1
}
fn chars(s: &str, to: &mut [c_char]) {
    s.bytes().take(to.len() - 1).enumerate().for_each(|(i, b)| to[i] = b as c_char);
}
unsafe extern "system" fn f_info(_: *mut c_void, i: *mut PFactoryInfo) -> tresult {
    let mut o: PFactoryInfo = unsafe { std::mem::zeroed() };
    chars("LemonKaju", &mut o.vendor);
    unsafe { *i = o };
    kResultOk
}
const CLASSES: [(TUID, &str, &str, &str); 4] = [(SYNTH, "Audio Module Class", "Test Synth 3", "Instrument|Synth"), (ECHO, "Audio Module Class", "Test Echo 3", "Fx|Delay"), (crate::ara_test::VOICE, "Audio Module Class", "Test Voice 3", "Fx|OnlyARA"), (CONTROL, "Component Controller Class", "Test Controller", "")];
unsafe extern "system" fn f_count(_: *mut c_void) -> i32 {
    CLASSES.len() as i32
}
unsafe extern "system" fn f_class(_: *mut c_void, i: i32, info: *mut PClassInfo) -> tresult {
    let Some(c) = CLASSES.get(i as usize) else { return kInvalidArgument };
    let mut o: PClassInfo = unsafe { std::mem::zeroed() };
    (o.cid, o.cardinality) = (c.0, i32::MAX);
    chars(c.1, &mut o.category);
    chars(c.2, &mut o.name);
    unsafe { *info = o };
    kResultOk
}
unsafe extern "system" fn f_class2(_: *mut c_void, i: i32, info: *mut PClassInfo2) -> tresult {
    let Some(c) = CLASSES.get(i as usize) else { return kInvalidArgument };
    let mut o: PClassInfo2 = unsafe { std::mem::zeroed() };
    (o.cid, o.cardinality) = (c.0, i32::MAX);
    chars(c.1, &mut o.category);
    chars(c.2, &mut o.name);
    chars(c.3, &mut o.subCategories);
    chars("1.0.0", &mut o.version);
    unsafe { *info = o };
    kResultOk
}
unsafe extern "system" fn f_create(_: *mut c_void, cid: *const c_char, iid: *const c_char, obj: *mut *mut c_void) -> tresult {
    let (c, iid) = unsafe { (*(cid as *const TUID), iid as *const TUID) };
    if c == CONTROL {
        let mut values = [0.0; 6];
        LIST.iter().for_each(|l| values[l.0 as usize] = l.3);
        let p = Box::into_raw(Box::new(Control { control: &EDIT, midi: &MIDI, link: &CONTROL_LINK, refs: AtomicU32::new(0), host: std::ptr::null_mut(), handler: std::ptr::null_mut(), peer: std::ptr::null_mut(), values }));
        return control_qi(unsafe { &mut *p }, iid, obj);
    }
    if c == crate::ara_test::VOICE {
        return crate::ara_test::create3(iid, obj);
    }
    if c != SYNTH && c != ECHO {
        return kResultFalse;
    }
    let p = Box::into_raw(Box::new(Part { component: &COMPONENT, processor: &PROCESSOR, link: &PART_LINK, refs: AtomicU32::new(0), fx: c == ECHO, setup: (0, 0), active: false, tone: Tone::default(), volume: Mutex::new(0.5), octave: Mutex::new(0), ahead: false, extra: false }));
    part_qi(unsafe { &mut *p }, iid, obj)
}
static FACTORY: IPluginFactory2Vtbl = IPluginFactory2Vtbl { base: IPluginFactoryVtbl { base: FUnknownVtbl { queryInterface: f_qi, addRef: f_ref, release: f_ref }, getFactoryInfo: f_info, countClasses: f_count, getClassInfo: f_class, createInstance: f_create }, getClassInfo2: f_class2 };

#[allow(dead_code)]
struct Root(&'static IPluginFactory2Vtbl);
static ROOT: Root = Root(&FACTORY);

/// `GetPluginFactory`
#[unsafe(no_mangle)]
pub extern "system" fn GetPluginFactory() -> *mut c_void {
    &ROOT as *const Root as *mut c_void
}
