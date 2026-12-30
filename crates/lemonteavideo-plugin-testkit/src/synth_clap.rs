//! 試験用の CLAP の音源（音声編集のホストの確かめ。画面・状態・先読み・64-bit float つき）

use crate::clap_abi::*;
use crate::tone::*;
use std::ffi::{CStr, c_char, c_void};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

pub const SYNTH_ID: &str = "jp.lemonkaju.test.synth";

struct Feats([*const c_char; 3]);
unsafe impl Sync for Feats {}
static FEATURES: Feats = Feats([c"instrument".as_ptr(), c"synthesizer".as_ptr(), std::ptr::null()]);

pub static DESC: clap_plugin_descriptor = clap_plugin_descriptor {
    clap_version: CLAP_VERSION,
    id: c"jp.lemonkaju.test.synth".as_ptr(),
    name: c"Test Synth".as_ptr(),
    vendor: c"LemonKaju".as_ptr(),
    url: c"".as_ptr(),
    manual_url: c"".as_ptr(),
    support_url: c"".as_ptr(),
    version: c"1.0.0".as_ptr(),
    description: c"sine synth for host tests".as_ptr(),
    features: &FEATURES.0 as *const [*const c_char; 3] as *const *const c_char,
};

/// 画面と処理の間
#[derive(Default)]
struct Shared {
    volume: f64,
    ahead: f64,
    octave: i64,
    /// 処理のときに出すイベント（種類, 値）
    out: Vec<(u16, f64)>,
}

struct Synth {
    clap: clap_plugin,
    host: *const clap_host,
    shared: Mutex<Shared>,
    tone: Tone,
    meter: AtomicU64,
    pane: usize,
}

fn me<'a>(p: *const clap_plugin) -> &'a mut Synth {
    unsafe { &mut *((*p).plugin_data as *mut Synth) }
}

fn ext<'a, T>(h: *const clap_host, id: &[u8]) -> Option<&'a T> {
    unsafe { ((*h).get_extension?(h, id.as_ptr() as *const c_char) as *const T).as_ref() }
}

/// 呼んだスレッドの役を確かめる
fn check(p: *const clap_plugin, main: bool, what: &str) {
    let h = me(p).host;
    let Some(t) = ext::<clap_host_thread_check>(h, CLAP_EXT_THREAD_CHECK) else { return };
    let ok = unsafe { if main { t.is_main_thread.unwrap()(h) } else { t.is_audio_thread.unwrap()(h) } };
    if !ok {
        wrong(&format!("CLAP: {what} のスレッドが違う"));
    }
}

unsafe extern "C" fn init(p: *const clap_plugin) -> bool {
    check(p, true, "init");
    true
}
unsafe extern "C" fn destroy(p: *const clap_plugin) {
    check(p, true, "destroy");
    drop(unsafe { Box::from_raw((*p).plugin_data as *mut Synth) });
}
unsafe extern "C" fn activate(p: *const clap_plugin, rate: f64, _: u32, _: u32) -> bool {
    check(p, true, "activate");
    let m = me(p);
    m.tone.rate = rate;
    m.tone.ahead = m.shared.lock().unwrap().ahead >= 0.5;
    m.tone.clear();
    true
}
unsafe extern "C" fn deactivate(p: *const clap_plugin) {
    check(p, true, "deactivate");
}
unsafe extern "C" fn start(p: *const clap_plugin) -> bool {
    check(p, false, "start_processing");
    true
}
unsafe extern "C" fn stop(p: *const clap_plugin) {
    check(p, false, "stop_processing");
}
unsafe extern "C" fn reset(p: *const clap_plugin) {
    check(p, false, "reset");
    me(p).tone.clear();
}
unsafe extern "C" fn main(p: *const clap_plugin) {
    check(p, true, "on_main_thread");
}

fn event<T>(ty: u16, time: u32) -> clap_event_header {
    clap_event_header { size: size_of::<T>() as u32, time, space_id: CLAP_CORE_EVENT_SPACE_ID, ty, flags: 0 }
}

/// 画面で変えた値を知らせる
fn send(m: &mut Synth, out: *const clap_output_events) {
    let Some(push) = (unsafe { out.as_ref() }).and_then(|o| o.try_push) else { return };
    for (ty, v) in std::mem::take(&mut m.shared.lock().unwrap().out) {
        if ty == CLAP_EVENT_PARAM_VALUE {
            let e = clap_event_param_value { header: event::<clap_event_param_value>(ty, 0), param_id: VOLUME, cookie: std::ptr::null_mut(), note_id: -1, port_index: -1, channel: -1, key: -1, value: v };
            unsafe { push(out, &e.header) };
        } else {
            let e = clap_event_param_gesture { header: event::<clap_event_param_gesture>(ty, 0), param_id: VOLUME };
            unsafe { push(out, &e.header) };
        }
    }
}

/// 受け取ったイベントを 1 つ
fn receive(m: &mut Synth, h: *const clap_event_header) {
    unsafe {
        match (*h).ty {
            CLAP_EVENT_NOTE_ON => {
                let e = &*(h as *const clap_event_note);
                m.tone.on(e.note_id, e.key, e.velocity, 0.0);
            }
            CLAP_EVENT_NOTE_OFF => {
                let e = &*(h as *const clap_event_note);
                m.tone.off(e.note_id, e.key);
            }
            CLAP_EVENT_NOTE_EXPRESSION => {
                let e = &*(h as *const clap_event_note_expression);
                if e.expression_id == CLAP_NOTE_EXPRESSION_TUNING {
                    m.tone.tune(e.note_id, e.value * 100.0);
                }
            }
            CLAP_EVENT_MIDI => {
                let d = (*(h as *const clap_event_midi)).data;
                if d[0] & 0xF0 == 0xE0 {
                    m.tone.bend = ((d[1] as f64 + d[2] as f64 * 128.0) / 8192.0 - 1.0) * 2.0;
                }
            }
            CLAP_EVENT_PARAM_VALUE => {
                let e = &*(h as *const clap_event_param_value);
                let mut s = m.shared.lock().unwrap();
                match e.param_id {
                    VOLUME => s.volume = e.value,
                    AHEAD if s.ahead != e.value => {
                        s.ahead = e.value;
                        // 遅れは、有効にし直したときに変わる
                        ((*m.host).request_restart.unwrap())(m.host);
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
}

unsafe extern "C" fn process(p: *const clap_plugin, pr: *const clap_process) -> i32 {
    check(p, false, "process");
    let (m, pr) = (me(p), unsafe { &*pr });
    let n = pr.frames_count as usize;
    let out = unsafe { &*pr.audio_outputs };
    if pr.audio_inputs_count != 0 || pr.audio_outputs_count != 1 || out.channel_count != 2 {
        wrong("CLAP: ポートの数が違う");
        return CLAP_PROCESS_ERROR;
    }
    if let Some(t) = unsafe { (pr.transport as *const clap_event_transport).as_ref() } {
        let b = |v: i64| v as f64 / CLAP_BEATTIME_FACTOR;
        *SEEN.lock().unwrap() = [t.tempo, b(t.song_pos_beats), b(t.bar_start), t.tsig_num as f64, t.tsig_denom as f64, (t.flags & CLAP_TRANSPORT_IS_PLAYING != 0) as u8 as f64, b(t.loop_start_beats), b(t.loop_end_beats)];
    }
    let list = unsafe { &*pr.in_events };
    let count = unsafe { list.size.unwrap()(list) };
    let mut k = 0;
    let mut top = 0f64;
    let mut last = 0;
    for i in 0..n {
        while k < count {
            let h = unsafe { list.get.unwrap()(list, k) };
            let t = unsafe { (*h).time };
            if t < last || t as usize >= n {
                wrong("CLAP: イベントの時刻の順が違う");
            }
            if t as usize > i {
                break;
            }
            last = t;
            receive(m, h);
            k += 1;
        }
        m.tone.volume = m.shared.lock().unwrap().volume;
        m.tone.octave = m.shared.lock().unwrap().octave;
        let v = m.tone.next();
        top = top.max(v.abs());
        for c in 0..2 {
            unsafe {
                if out.data64.is_null() {
                    *(*out.data32.add(c)).add(i) = v as f32;
                } else {
                    *(*out.data64.add(c)).add(i) = v;
                }
            }
        }
    }
    m.meter.store(top.to_bits(), Ordering::Relaxed);
    send(m, pr.out_events);
    CLAP_PROCESS_CONTINUE
}

// --- 値 ---

unsafe extern "C" fn param_count(_: *const clap_plugin) -> u32 {
    3
}
unsafe extern "C" fn param_info(_: *const clap_plugin, i: u32, info: *mut clap_param_info) -> bool {
    let (id, name, flags, max, default) = match i {
        0 => (VOLUME, "Volume", CLAP_PARAM_IS_AUTOMATABLE, 1.0, 0.5),
        1 => (AHEAD, "Look Ahead", CLAP_PARAM_IS_AUTOMATABLE | CLAP_PARAM_IS_STEPPED, 1.0, 0.0),
        2 => (METER, "Meter", CLAP_PARAM_IS_READONLY, 1.0, 0.0),
        _ => return false,
    };
    let o = unsafe { &mut *info };
    *o = unsafe { std::mem::zeroed() };
    (o.id, o.flags, o.max_value, o.default_value) = (id, flags, max, default);
    name.bytes().enumerate().for_each(|(i, b)| o.name[i] = b as c_char);
    true
}
unsafe extern "C" fn param_get(p: *const clap_plugin, id: clap_id, out: *mut f64) -> bool {
    let m = me(p);
    let s = m.shared.lock().unwrap();
    let v = match id {
        VOLUME => s.volume,
        AHEAD => s.ahead,
        METER => f64::from_bits(m.meter.load(Ordering::Relaxed)),
        _ => return false,
    };
    unsafe { *out = v };
    true
}
unsafe extern "C" fn param_text(_: *const clap_plugin, id: clap_id, v: f64, out: *mut c_char, cap: u32) -> bool {
    let s = if id == AHEAD { if v >= 0.5 { "On" } else { "Off" }.to_string() } else { format!("{:.0} %", v * 100.0) };
    let n = s.len().min(cap as usize - 1);
    unsafe {
        std::ptr::copy_nonoverlapping(s.as_ptr() as *const c_char, out, n);
        *out.add(n) = 0;
    }
    true
}
unsafe extern "C" fn param_parse(_: *const clap_plugin, id: clap_id, text: *const c_char, out: *mut f64) -> bool {
    let t = unsafe { CStr::from_ptr(text) }.to_string_lossy();
    match t.trim_end_matches(['%', ' ']).parse::<f64>() {
        Ok(x) if id == VOLUME => {
            unsafe { *out = x / 100.0 };
            true
        }
        _ => false,
    }
}
unsafe extern "C" fn param_flush(p: *const clap_plugin, i: *const clap_input_events, o: *const clap_output_events) {
    let m = me(p);
    let list = unsafe { &*i };
    for k in 0..unsafe { list.size.unwrap()(list) } {
        receive(m, unsafe { list.get.unwrap()(list, k) });
    }
    send(m, o);
}
static PARAMS: clap_plugin_params = clap_plugin_params { count: Some(param_count), get_info: Some(param_info), get_value: Some(param_get), value_to_text: Some(param_text), text_to_value: Some(param_parse), flush: Some(param_flush) };

// --- 状態 ---

unsafe extern "C" fn save(p: *const clap_plugin, s: *const clap_ostream) -> bool {
    check(p, true, "state.save");
    let m = me(p).shared.lock().unwrap();
    let v: Vec<u8> = [m.volume, m.ahead, m.octave as f64].iter().flat_map(|v| v.to_le_bytes()).collect();
    unsafe { (*s).write.unwrap()(s, v.as_ptr() as *const c_void, v.len() as u64) == v.len() as i64 }
}
unsafe extern "C" fn load(p: *const clap_plugin, s: *const clap_istream) -> bool {
    check(p, true, "state.load");
    let mut b = [0u8; 24];
    if unsafe { (*s).read.unwrap()(s, b.as_mut_ptr() as *mut c_void, 24) } != 24 {
        return false;
    }
    let v: Vec<f64> = b.as_chunks::<8>().0.iter().map(|c| f64::from_le_bytes(*c)).collect();
    let mut m = me(p).shared.lock().unwrap();
    (m.volume, m.ahead, m.octave) = (v[0], v[1], v[2] as i64);
    true
}
static STATE: clap_plugin_state = clap_plugin_state { save: Some(save), load: Some(load) };

unsafe extern "C" fn latency(p: *const clap_plugin) -> u32 {
    if me(p).tone.ahead { LOOK as u32 } else { 0 }
}
static LATENCY: clap_plugin_latency = clap_plugin_latency { get: Some(latency) };

// --- ポート ---

unsafe extern "C" fn port_count(_: *const clap_plugin, input: bool) -> u32 {
    !input as u32
}
unsafe extern "C" fn port_get(_: *const clap_plugin, _: u32, input: bool, info: *mut clap_audio_port_info) -> bool {
    if input {
        return false;
    }
    let o = unsafe { &mut *info };
    *o = unsafe { std::mem::zeroed() };
    (o.flags, o.channel_count, o.port_type, o.in_place_pair) = (CLAP_AUDIO_PORT_IS_MAIN | CLAP_AUDIO_PORT_SUPPORTS_64BITS, 2, c"stereo".as_ptr(), CLAP_INVALID_ID);
    true
}
static PORTS: clap_plugin_audio_ports = clap_plugin_audio_ports { count: Some(port_count), get: Some(port_get) };

unsafe extern "C" fn note_count(_: *const clap_plugin, input: bool) -> u32 {
    input as u32
}
unsafe extern "C" fn note_get(_: *const clap_plugin, _: u32, input: bool, info: *mut clap_note_port_info) -> bool {
    let o = unsafe { &mut *info };
    *o = unsafe { std::mem::zeroed() };
    (o.supported_dialects, o.preferred_dialect) = (CLAP_NOTE_DIALECT_CLAP | CLAP_NOTE_DIALECT_MIDI, CLAP_NOTE_DIALECT_CLAP);
    input
}
static NOTES: clap_plugin_note_ports = clap_plugin_note_ports { count: Some(note_count), get: Some(note_get) };

// --- 画面 ---

unsafe extern "C" fn gui_api(_: *const clap_plugin, api: *const c_char, floating: bool) -> bool {
    !floating && unsafe { CStr::from_ptr(api) }.to_bytes_with_nul() == CLAP_WINDOW_API_WIN32
}
unsafe extern "C" fn gui_create(p: *const clap_plugin, _: *const c_char, _: bool) -> bool {
    check(p, true, "gui.create");
    true
}
unsafe extern "C" fn gui_destroy(p: *const clap_plugin) {
    check(p, true, "gui.destroy");
    let h = std::mem::take(&mut me(p).pane);
    #[cfg(windows)]
    if h != 0 {
        pane::destroy(h);
    }
    let _ = h;
}
unsafe extern "C" fn gui_size(_: *const clap_plugin, w: *mut u32, h: *mut u32) -> bool {
    unsafe { (*w, *h) = (240, 120) };
    true
}
unsafe extern "C" fn gui_yes(_: *const clap_plugin) -> bool {
    true
}
unsafe extern "C" fn gui_set_size(p: *const clap_plugin, w: u32, h: u32) -> bool {
    #[cfg(windows)]
    pane::size(me(p).pane, w as i32, h as i32);
    let _ = (p, w, h);
    true
}
unsafe extern "C" fn gui_scale(_: *const clap_plugin, _: f64) -> bool {
    true
}
unsafe extern "C" fn gui_parent(p: *const clap_plugin, win: *const clap_window) -> bool {
    check(p, true, "gui.set_parent");
    #[cfg(windows)]
    {
        let q = p as usize;
        me(p).pane = pane::create(unsafe { (*win).ptr } as usize, 240, 120, Box::new(move |which| click(q as *const clap_plugin, which)));
    }
    let _ = win;
    true
}

/// 画面の操作
fn click(p: *const clap_plugin, which: u32) {
    let m = me(p);
    let h = m.host;
    match which {
        1 => {
            {
                let mut s = m.shared.lock().unwrap();
                s.volume = 0.25;
                s.out.extend([(CLAP_EVENT_PARAM_GESTURE_BEGIN, 0.0), (CLAP_EVENT_PARAM_VALUE, 0.25), (CLAP_EVENT_PARAM_GESTURE_END, 0.0)]);
            }
            if let Some(f) = ext::<clap_host_params>(h, CLAP_EXT_PARAMS).and_then(|e| e.request_flush) {
                unsafe { f(h) };
            }
        }
        // ホストに知らせずに、状態を変える
        4 => m.shared.lock().unwrap().octave += 1,
        2 => {
            m.shared.lock().unwrap().octave += 1;
            if let Some(f) = ext::<clap_host_state>(h, CLAP_EXT_STATE).and_then(|e| e.mark_dirty) {
                unsafe { f(h) };
            }
        }
        _ => {
            // 受け付けられたら、自分の中身は自分で直す決まり
            if ext::<clap_host_gui>(h, CLAP_EXT_GUI).and_then(|e| e.request_resize).is_some_and(|f| unsafe { f(h, 320, 200) }) {
                #[cfg(windows)]
                pane::size(m.pane, 320, 200);
            }
        }
    }
}
static GUI: clap_plugin_gui = clap_plugin_gui {
    is_api_supported: Some(gui_api),
    get_preferred_api: None,
    create: Some(gui_create),
    destroy: Some(gui_destroy),
    set_scale: Some(gui_scale),
    get_size: Some(gui_size),
    can_resize: Some(gui_yes),
    get_resize_hints: None,
    adjust_size: None,
    set_size: Some(gui_set_size),
    set_parent: Some(gui_parent),
    set_transient: None,
    suggest_title: None,
    show: Some(gui_yes),
    hide: Some(gui_yes),
};

unsafe extern "C" fn extension(_: *const clap_plugin, id: *const c_char) -> *const c_void {
    let id = unsafe { CStr::from_ptr(id) }.to_bytes_with_nul();
    let list: [(&[u8], *const c_void); 7] = [
        (CLAP_EXT_PARAMS, &PARAMS as *const _ as _),
        (CLAP_EXT_STATE, &STATE as *const _ as _),
        (CLAP_EXT_LATENCY, &LATENCY as *const _ as _),
        (CLAP_EXT_AUDIO_PORTS, &PORTS as *const _ as _),
        (CLAP_EXT_NOTE_PORTS, &NOTES as *const _ as _),
        (CLAP_EXT_GUI, &GUI as *const _ as _),
        (b"\0", std::ptr::null()),
    ];
    list.iter().find(|e| e.0 == id).map_or(std::ptr::null(), |e| e.1)
}

pub fn create(host: *const clap_host) -> *const clap_plugin {
    let clap = clap_plugin {
        desc: &DESC,
        plugin_data: std::ptr::null_mut(),
        init: Some(init),
        destroy: Some(destroy),
        activate: Some(activate),
        deactivate: Some(deactivate),
        start_processing: Some(start),
        stop_processing: Some(stop),
        reset: Some(reset),
        process: Some(process),
        get_extension: Some(extension),
        on_main_thread: Some(main),
    };
    let b = Box::into_raw(Box::new(Synth { clap, host, shared: Mutex::new(Shared { volume: 0.5, ..Default::default() }), tone: Tone::default(), meter: AtomicU64::new(0), pane: 0 }));
    unsafe {
        (*b).clap.plugin_data = b as *mut c_void;
        &(*b).clap
    }
}
