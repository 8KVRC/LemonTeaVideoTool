//! 試験用の CLAP プラグイン

use crate::clap_abi::*;
use std::ffi::{CStr, c_char, c_void};

pub const GAIN_ID: &str = "jp.lemonkaju.test.gain";
pub const DELAY_ID: &str = "jp.lemonkaju.test.delay";
/// 6ch (5.1) のポートを持つゲイン（多チャンネルの試験）。configurable-audio-ports で頼まれたチャンネル数のサラウンドになり、
/// 並びは頼まれたものの逆にする（自分の並びを持つプラグイン）。surround 拡張で並びを答え、チャンネルの位置ごとに
/// ゲインに (1 + 位置 / 100) を掛ける（ホストの並べ替えを確かめる）
pub const GAIN6_ID: &str = "jp.lemonkaju.test.gain6";
/// 既定はステレオで、audio-ports-config で 5.1 (6ch)・7.1 (8ch) を選べるゲイン（surround 拡張はない）
pub const GAINCFG_ID: &str = "jp.lemonkaju.test.gaincfg";
/// 画面で変えた値を、処理のときに受け取って出力のイベントだけで知らせるゲイン（mark_dirty は呼ばない）。画面の操作は `gui_turn`
pub const GUIGAIN_ID: &str = "jp.lemonkaju.test.guigain";
/// サイドチェインの入力 (2ch) と、メインの出力 6ch・もう 1 つの出力 1ch を持つもの。渡されたポートの数・チャンネルの数を確かめて、
/// 全部のチャンネルを読み書きする（合わなければ失敗を返す）。有効にするたびに「遅れが変わった」と知らせ、その回数を値 1 で返す
pub const PORTS_ID: &str = "jp.lemonkaju.test.ports";
pub const DELAY: usize = 64;

static GUI_TURN: std::sync::Mutex<Option<f64>> = std::sync::Mutex::new(None);

/// Test Gui Gain の画面でつまみを回した（次の処理で Gain がこの値になる）
pub fn gui_turn(db: f64) {
    *GUI_TURN.lock().unwrap() = Some(db);
}

struct Feats([*const c_char; 3]);
unsafe impl Sync for Feats {}

static FEATURES: Feats = Feats([c"audio-effect".as_ptr(), c"stereo".as_ptr(), std::ptr::null()]);

static GAIN_DESC: clap_plugin_descriptor = clap_plugin_descriptor {
    clap_version: CLAP_VERSION,
    id: c"jp.lemonkaju.test.gain".as_ptr(),
    name: c"Test Gain".as_ptr(),
    vendor: c"LemonKaju".as_ptr(),
    url: c"".as_ptr(),
    manual_url: c"".as_ptr(),
    support_url: c"".as_ptr(),
    version: c"1.0.0".as_ptr(),
    description: c"gain for host tests".as_ptr(),
    features: &FEATURES.0 as *const [*const c_char; 3] as *const *const c_char,
};

static DELAY_DESC: clap_plugin_descriptor = clap_plugin_descriptor {
    clap_version: CLAP_VERSION,
    id: c"jp.lemonkaju.test.delay".as_ptr(),
    name: c"Test Delay".as_ptr(),
    vendor: c"LemonKaju".as_ptr(),
    url: c"".as_ptr(),
    manual_url: c"".as_ptr(),
    support_url: c"".as_ptr(),
    version: c"1.0.0".as_ptr(),
    description: c"64 sample delay with latency report".as_ptr(),
    features: &FEATURES.0 as *const [*const c_char; 3] as *const *const c_char,
};

static GAIN6_DESC: clap_plugin_descriptor = clap_plugin_descriptor {
    clap_version: CLAP_VERSION,
    id: c"jp.lemonkaju.test.gain6".as_ptr(),
    name: c"Test Gain 5.1".as_ptr(),
    vendor: c"LemonKaju".as_ptr(),
    url: c"".as_ptr(),
    manual_url: c"".as_ptr(),
    support_url: c"".as_ptr(),
    version: c"1.0.0".as_ptr(),
    description: c"6 channel gain for host tests".as_ptr(),
    features: &FEATURES.0 as *const [*const c_char; 3] as *const *const c_char,
};

static GAINCFG_DESC: clap_plugin_descriptor = clap_plugin_descriptor {
    clap_version: CLAP_VERSION,
    id: c"jp.lemonkaju.test.gaincfg".as_ptr(),
    name: c"Test Gain Configs".as_ptr(),
    vendor: c"LemonKaju".as_ptr(),
    url: c"".as_ptr(),
    manual_url: c"".as_ptr(),
    support_url: c"".as_ptr(),
    version: c"1.0.0".as_ptr(),
    description: c"gain with port configs for host tests".as_ptr(),
    features: &FEATURES.0 as *const [*const c_char; 3] as *const *const c_char,
};

static GUIGAIN_DESC: clap_plugin_descriptor = clap_plugin_descriptor {
    clap_version: CLAP_VERSION,
    id: c"jp.lemonkaju.test.guigain".as_ptr(),
    name: c"Test Gui Gain".as_ptr(),
    vendor: c"LemonKaju".as_ptr(),
    url: c"".as_ptr(),
    manual_url: c"".as_ptr(),
    support_url: c"".as_ptr(),
    version: c"1.0.0".as_ptr(),
    description: c"gain changed from its gui".as_ptr(),
    features: &FEATURES.0 as *const [*const c_char; 3] as *const *const c_char,
};

static PORTS_DESC: clap_plugin_descriptor = clap_plugin_descriptor {
    clap_version: CLAP_VERSION,
    id: c"jp.lemonkaju.test.ports".as_ptr(),
    name: c"Test Ports".as_ptr(),
    vendor: c"LemonKaju".as_ptr(),
    url: c"".as_ptr(),
    manual_url: c"".as_ptr(),
    support_url: c"".as_ptr(),
    version: c"1.0.0".as_ptr(),
    description: c"sidechain and multi channel ports for host tests".as_ptr(),
    features: &FEATURES.0 as *const [*const c_char; 3] as *const *const c_char,
};

/// Test Ports のポート（入力・出力）のチャンネル数
const PORT_LAYOUT: [&[u32]; 2] = [&[2, 2], &[6, 1]];

struct Plugin {
    clap: clap_plugin,
    /// Test Ports か
    many: bool,
    /// 有効にした回数（Test Ports）
    activations: u32,
    /// チャンネルの位置（Test Gain 5.1 だけ。空なら位置ごとの倍率なし）
    map: Vec<u8>,
    /// audio-ports-config を持つ（Test Gain Configs）
    configs: bool,
    delay: bool,
    /// メインのポートのチャンネル数（Test Gain 5.1 は 6）
    ports: u32,
    /// 遅らせる長さ（Test Delay の値 2「Delay」。状態にも入る。変えると遅れも変わり、ホストに作り直しを求める）
    delay_len: usize,
    gain_db: f64,
    invert: f64,
    hist: Vec<Vec<f32>>,
    host: *const clap_host,
}

fn me<'a>(p: *const clap_plugin) -> &'a mut Plugin {
    unsafe { &mut *((*p).plugin_data as *mut Plugin) }
}

unsafe extern "C" fn p_init(_p: *const clap_plugin) -> bool {
    true
}
unsafe extern "C" fn p_destroy(p: *const clap_plugin) {
    drop(unsafe { Box::from_raw((*p).plugin_data as *mut Plugin) });
}
unsafe extern "C" fn p_activate(p: *const clap_plugin, _sr: f64, _min: u32, _max: u32) -> bool {
    let m = me(p);
    m.hist = vec![vec![0.0; m.delay_len]; 2];
    if m.many {
        m.activations += 1;
        if let Some(ge) = unsafe { (*m.host).get_extension } {
            let l = unsafe { ge(m.host, CLAP_EXT_LATENCY.as_ptr() as *const c_char) } as *const clap_host_latency;
            if let Some(f) = unsafe { l.as_ref() }.and_then(|l| l.changed) {
                unsafe { f(m.host) };
            }
        }
    }
    true
}

/// 遅らせる長さを変える（中の音は捨てる）。変わったらホストに作り直しを求める（遅れが変わったので）
fn set_delay_len(m: &mut Plugin, v: f64) {
    let n = v.round().clamp(0.0, 4096.0) as usize;
    if !m.delay || n == m.delay_len {
        return;
    }
    m.delay_len = n;
    m.hist = vec![vec![0.0; n]; 2];
    if !m.host.is_null()
        && let Some(f) = unsafe { (*m.host).request_restart }
    {
        unsafe { f(m.host) };
    }
}
unsafe extern "C" fn p_deactivate(_p: *const clap_plugin) {}
unsafe extern "C" fn p_start(_p: *const clap_plugin) -> bool {
    true
}
unsafe extern "C" fn p_stop(_p: *const clap_plugin) {}
unsafe extern "C" fn p_reset(p: *const clap_plugin) {
    for h in me(p).hist.iter_mut() {
        h.fill(0.0);
    }
}

fn apply_events(m: &mut Plugin, ev: *const clap_input_events) {
    if ev.is_null() {
        return;
    }
    let e = unsafe { &*ev };
    let n = e.size.map(|f| unsafe { f(ev) }).unwrap_or(0);
    for i in 0..n {
        let h = unsafe { e.get.unwrap()(ev, i) };
        if h.is_null() {
            continue;
        }
        let hd = unsafe { &*h };
        if hd.space_id == CLAP_CORE_EVENT_SPACE_ID && hd.ty == CLAP_EVENT_PARAM_VALUE {
            let pv = unsafe { &*(h as *const clap_event_param_value) };
            match pv.param_id {
                0 => m.gain_db = pv.value,
                1 => m.invert = pv.value,
                2 => set_delay_len(m, pv.value),
                _ => {}
            }
            // 状態が変わったことをホストに知らせる
            if !m.host.is_null()
                && let Some(ge) = unsafe { (*m.host).get_extension }
            {
                let st = unsafe { ge(m.host, CLAP_EXT_STATE.as_ptr() as *const c_char) } as *const clap_host_state;
                if let Some(f) = unsafe { st.as_ref() }.and_then(|s| s.mark_dirty) {
                    unsafe { f(m.host) };
                }
            }
        }
    }
}

unsafe extern "C" fn p_process(p: *const clap_plugin, pr: *const clap_process) -> i32 {
    let m = me(p);
    let pr = unsafe { &*pr };
    apply_events(m, pr.in_events);
    if unsafe { CStr::from_ptr((*m.clap.desc).id) }.to_bytes() == GUIGAIN_ID.as_bytes()
        && let Some(v) = GUI_TURN.lock().unwrap().take()
    {
        m.gain_db = v;
        let e = clap_event_param_value {
            header: clap_event_header { size: std::mem::size_of::<clap_event_param_value>() as u32, time: 0, space_id: CLAP_CORE_EVENT_SPACE_ID, ty: CLAP_EVENT_PARAM_VALUE, flags: 0 },
            param_id: 0,
            cookie: std::ptr::null_mut(),
            note_id: -1,
            port_index: -1,
            channel: -1,
            key: -1,
            value: v,
        };
        unsafe { (*pr.out_events).try_push.unwrap()(pr.out_events, &e.header) };
    }
    let n = pr.frames_count as usize;
    if m.many {
        if (pr.audio_inputs_count, pr.audio_outputs_count) != (2, 2) {
            return CLAP_PROCESS_ERROR;
        }
        let (ins, outs) = unsafe { (std::slice::from_raw_parts(pr.audio_inputs, 2), std::slice::from_raw_parts_mut(pr.audio_outputs, 2)) };
        if ins.iter().map(|b| b.channel_count).ne(PORT_LAYOUT[0].iter().copied()) || outs.iter().map(|b| b.channel_count).ne(PORT_LAYOUT[1].iter().copied()) {
            return CLAP_PROCESS_ERROR;
        }
        let g = 10f32.powf(m.gain_db as f32 / 20.0);
        let read = |b: &clap_audio_buffer, c: usize, k: usize| unsafe { *(*b.data32.add(c)).add(k) };
        for b in outs.iter() {
            for c in 0..b.channel_count as usize {
                for k in 0..n {
                    let v = read(&ins[0], c % 2, k) * g + read(&ins[1], c % 2, k);
                    unsafe { *(*b.data32.add(c)).add(k) = v };
                }
            }
        }
        return CLAP_PROCESS_CONTINUE;
    }
    let inb = unsafe { &*pr.audio_inputs };
    let outb = unsafe { &mut *pr.audio_outputs };
    let g = (10f64.powf(m.gain_db / 20.0) * if m.invert >= 0.5 { -1.0 } else { 1.0 }) as f32;
    let g0 = g;
    for c in 0..outb.channel_count.min(inb.channel_count) as usize {
        let g = g0 * m.map.get(c).map(|&p| 1.0 + p as f32 / 100.0).unwrap_or(1.0);
        let i = unsafe { std::slice::from_raw_parts(*inb.data32.add(c), n) };
        let o = unsafe { std::slice::from_raw_parts_mut(*outb.data32.add(c), n) };
        if m.delay {
            let h = &mut m.hist[c];
            for k in 0..n {
                h.push(i[k]);
                o[k] = h.remove(0) * g;
            }
        } else {
            for k in 0..n {
                o[k] = i[k] * g;
            }
        }
    }
    CLAP_PROCESS_CONTINUE
}

// --- 拡張 ---

unsafe extern "C" fn par_count(p: *const clap_plugin) -> u32 {
    if me(p).delay { 3 } else { 2 }
}
unsafe extern "C" fn par_info(p: *const clap_plugin, i: u32, info: *mut clap_param_info) -> bool {
    let info = unsafe { &mut *info };
    let (name, min, max, def, flags) = match i {
        0 => ("Gain", -60.0, 24.0, 0.0, CLAP_PARAM_IS_AUTOMATABLE),
        1 => ("Invert", 0.0, 1.0, 0.0, CLAP_PARAM_IS_STEPPED | CLAP_PARAM_IS_AUTOMATABLE),
        2 if me(p).delay => ("Delay", 0.0, 4096.0, DELAY as f64, CLAP_PARAM_IS_STEPPED | CLAP_PARAM_IS_AUTOMATABLE),
        _ => return false,
    };
    info.id = i;
    info.flags = flags;
    info.cookie = std::ptr::null_mut();
    info.name = [0; CLAP_NAME_SIZE];
    for (k, b) in name.bytes().enumerate() {
        info.name[k] = b as c_char;
    }
    info.module = [0; CLAP_PATH_SIZE];
    info.min_value = min;
    info.max_value = max;
    info.default_value = def;
    true
}
unsafe extern "C" fn par_value(p: *const clap_plugin, id: clap_id, out: *mut f64) -> bool {
    let m = me(p);
    unsafe {
        *out = match id {
            0 => m.gain_db,
            1 if m.many => m.activations as f64,
            1 => m.invert,
            2 if m.delay => m.delay_len as f64,
            _ => return false,
        }
    };
    true
}
unsafe extern "C" fn par_to_text(_p: *const clap_plugin, id: clap_id, v: f64, out: *mut c_char, cap: u32) -> bool {
    let s = if id == 0 { format!("{v:.1} dB") } else if id == 2 { format!("{v:.0} samples") } else if v >= 0.5 { "On".into() } else { "Off".into() };
    let b = s.as_bytes();
    let n = b.len().min(cap as usize - 1);
    unsafe {
        std::ptr::copy_nonoverlapping(b.as_ptr() as *const c_char, out, n);
        *out.add(n) = 0;
    }
    true
}
unsafe extern "C" fn par_from_text(_p: *const clap_plugin, _id: clap_id, t: *const c_char, out: *mut f64) -> bool {
    let s = unsafe { CStr::from_ptr(t) }.to_string_lossy();
    match s.trim().trim_end_matches("dB").trim().parse::<f64>() {
        Ok(v) => {
            unsafe { *out = v };
            true
        }
        Err(_) => false,
    }
}
unsafe extern "C" fn par_flush(p: *const clap_plugin, i: *const clap_input_events, _o: *const clap_output_events) {
    apply_events(me(p), i);
}
static PARAMS: clap_plugin_params = clap_plugin_params { count: Some(par_count), get_info: Some(par_info), get_value: Some(par_value), value_to_text: Some(par_to_text), text_to_value: Some(par_from_text), flush: Some(par_flush) };

unsafe extern "C" fn st_save(p: *const clap_plugin, s: *const clap_ostream) -> bool {
    let m = me(p);
    let mut d = b"LTVT".to_vec();
    d.extend_from_slice(&m.gain_db.to_le_bytes());
    d.extend_from_slice(&m.invert.to_le_bytes());
    if m.delay {
        d.extend_from_slice(&(m.delay_len as f64).to_le_bytes());
    }
    let s = unsafe { &*s };
    unsafe { s.write.unwrap()(s, d.as_ptr() as *const c_void, d.len() as u64) == d.len() as i64 }
}
unsafe extern "C" fn st_load(p: *const clap_plugin, s: *const clap_istream) -> bool {
    let s = unsafe { &*s };
    let mut d = [0u8; 28];
    let mut got = 0usize;
    while got < d.len() {
        let r = unsafe { s.read.unwrap()(s, d.as_mut_ptr().add(got) as *mut c_void, (d.len() - got) as u64) };
        if r <= 0 {
            break;
        }
        got += r as usize;
    }
    if got < 20 || &d[..4] != b"LTVT" {
        return false;
    }
    let m = me(p);
    m.gain_db = f64::from_le_bytes(d[4..12].try_into().unwrap());
    m.invert = f64::from_le_bytes(d[12..20].try_into().unwrap());
    if got == 28 {
        set_delay_len(m, f64::from_le_bytes(d[20..28].try_into().unwrap()));
    }
    true
}
static STATE: clap_plugin_state = clap_plugin_state { save: Some(st_save), load: Some(st_load) };

unsafe extern "C" fn lat_get(p: *const clap_plugin) -> u32 {
    if me(p).delay { me(p).delay_len as u32 } else { 0 }
}
static LATENCY: clap_plugin_latency = clap_plugin_latency { get: Some(lat_get) };

unsafe extern "C" fn ap_count(p: *const clap_plugin, _is_input: bool) -> u32 {
    if me(p).many { 2 } else { 1 }
}
unsafe extern "C" fn ap_get(p: *const clap_plugin, i: u32, is_input: bool, info: *mut clap_audio_port_info) -> bool {
    if i >= unsafe { ap_count(p, is_input) } {
        return false;
    }
    let info = unsafe { &mut *info };
    info.id = i;
    info.name = [0; CLAP_NAME_SIZE];
    info.flags = if i == 0 { CLAP_AUDIO_PORT_IS_MAIN } else { 0 };
    let ports = if me(p).many { PORT_LAYOUT[!is_input as usize][i as usize] } else { me(p).ports };
    info.channel_count = ports;
    info.port_type = if ports == 2 { c"stereo".as_ptr() } else { c"surround".as_ptr() };
    info.in_place_pair = CLAP_INVALID_ID;
    true
}
static PORTS: clap_plugin_audio_ports = clap_plugin_audio_ports { count: Some(ap_count), get: Some(ap_get) };

unsafe extern "C" fn sur_mask(_p: *const clap_plugin, _mask: u64) -> bool {
    true
}
unsafe extern "C" fn sur_map(p: *const clap_plugin, _is_input: bool, port: u32, out: *mut u8, cap: u32) -> u32 {
    let m = &me(p).map;
    if port != 0 || (cap as usize) < m.len() {
        return 0;
    }
    unsafe { std::ptr::copy_nonoverlapping(m.as_ptr(), out, m.len()) };
    m.len() as u32
}
static SURROUND: clap_plugin_surround = clap_plugin_surround { is_channel_mask_supported: Some(sur_mask), get_channel_map: Some(sur_map) };

fn requests<'a>(r: *const clap_audio_port_configuration_request, n: u32) -> &'a [clap_audio_port_configuration_request] {
    if r.is_null() { &[] } else { unsafe { std::slice::from_raw_parts(r, n as usize) } }
}
unsafe extern "C" fn cap_can(_p: *const clap_plugin, r: *const clap_audio_port_configuration_request, n: u32) -> bool {
    let r = requests(r, n);
    !r.is_empty()
        && r.iter().all(|q| {
            q.port_index == 0 && (3..=8).contains(&q.channel_count) && !q.port_details.is_null() && !q.port_type.is_null() && unsafe { CStr::from_ptr(q.port_type) }.to_bytes() == b"surround"
        })
        && r.iter().all(|q| q.channel_count == r[0].channel_count)
}
unsafe extern "C" fn cap_apply(p: *const clap_plugin, r: *const clap_audio_port_configuration_request, n: u32) -> bool {
    if !unsafe { cap_can(p, r, n) } {
        return false;
    }
    let q = &requests(r, n)[0];
    let m = me(p);
    m.ports = q.channel_count;
    let mut map = unsafe { std::slice::from_raw_parts(q.port_details as *const u8, q.channel_count as usize) }.to_vec();
    map.reverse();
    m.map = map;
    true
}
static CONFIGURABLE: clap_plugin_configurable_audio_ports = clap_plugin_configurable_audio_ports { can_apply_configuration: Some(cap_can), apply_configuration: Some(cap_apply) };

const CONFIGS: [(u32, &std::ffi::CStr); 3] = [(2, c"stereo"), (6, c"surround"), (8, c"surround")];
unsafe extern "C" fn cfg_count(_p: *const clap_plugin) -> u32 {
    CONFIGS.len() as u32
}
unsafe extern "C" fn cfg_get(_p: *const clap_plugin, i: u32, out: *mut clap_audio_ports_config) -> bool {
    let Some(&(ch, ty)) = CONFIGS.get(i as usize) else { return false };
    let o = unsafe { &mut *out };
    o.id = i;
    o.name = [0; CLAP_NAME_SIZE];
    o.input_port_count = 1;
    o.output_port_count = 1;
    o.has_main_input = true;
    o.main_input_channel_count = ch;
    o.main_input_port_type = ty.as_ptr();
    o.has_main_output = true;
    o.main_output_channel_count = ch;
    o.main_output_port_type = ty.as_ptr();
    true
}
unsafe extern "C" fn cfg_select(p: *const clap_plugin, id: clap_id) -> bool {
    let Some(&(ch, _)) = CONFIGS.get(id as usize) else { return false };
    me(p).ports = ch;
    true
}
static PORTS_CONFIG: clap_plugin_audio_ports_config = clap_plugin_audio_ports_config { count: Some(cfg_count), get: Some(cfg_get), select: Some(cfg_select) };

unsafe extern "C" fn p_ext(p: *const clap_plugin, id: *const c_char) -> *const c_void {
    let id = unsafe { CStr::from_ptr(id) }.to_bytes_with_nul();
    if id == CLAP_EXT_PARAMS {
        &PARAMS as *const _ as *const c_void
    } else if id == CLAP_EXT_STATE {
        &STATE as *const _ as *const c_void
    } else if id == CLAP_EXT_LATENCY {
        &LATENCY as *const _ as *const c_void
    } else if id == CLAP_EXT_AUDIO_PORTS {
        &PORTS as *const _ as *const c_void
    } else if id == CLAP_EXT_SURROUND && !me(p).map.is_empty() {
        &SURROUND as *const _ as *const c_void
    } else if id == CLAP_EXT_CONFIGURABLE_AUDIO_PORTS && !me(p).map.is_empty() {
        &CONFIGURABLE as *const _ as *const c_void
    } else if id == CLAP_EXT_AUDIO_PORTS_CONFIG && me(p).configs {
        &PORTS_CONFIG as *const _ as *const c_void
    } else {
        std::ptr::null()
    }
}
unsafe extern "C" fn p_main(_p: *const clap_plugin) {}

// --- 一覧 ---

unsafe extern "C" fn f_count(_f: *const clap_plugin_factory) -> u32 {
    8
}
unsafe extern "C" fn f_desc(_f: *const clap_plugin_factory, i: u32) -> *const clap_plugin_descriptor {
    match i {
        0 => &GAIN_DESC,
        1 => &DELAY_DESC,
        2 => &GAIN6_DESC,
        3 => &GAINCFG_DESC,
        4 => &GUIGAIN_DESC,
        5 => &PORTS_DESC,
        6 => &crate::synth_clap::DESC,
        7 => &crate::ara_test::DESC,
        _ => std::ptr::null(),
    }
}
unsafe extern "C" fn f_create(_f: *const clap_plugin_factory, host: *const clap_host, id: *const c_char) -> *const clap_plugin {
    let id = unsafe { CStr::from_ptr(id) }.to_string_lossy();
    if id == crate::synth_clap::SYNTH_ID {
        return crate::synth_clap::create(host);
    }
    if id == crate::ara_test::VOICE_ID {
        return crate::ara_test::create(host);
    }
    let (desc, delay, ports) = if id == GAIN_ID {
        (&GAIN_DESC as *const clap_plugin_descriptor, false, 2)
    } else if id == DELAY_ID {
        (&DELAY_DESC as *const clap_plugin_descriptor, true, 2)
    } else if id == GAIN6_ID {
        (&GAIN6_DESC as *const clap_plugin_descriptor, false, 6)
    } else if id == GAINCFG_ID {
        (&GAINCFG_DESC as *const clap_plugin_descriptor, false, 2)
    } else if id == GUIGAIN_ID {
        (&GUIGAIN_DESC as *const clap_plugin_descriptor, false, 2)
    } else if id == PORTS_ID {
        (&PORTS_DESC as *const clap_plugin_descriptor, false, 2)
    } else {
        return std::ptr::null();
    };
    let b = Box::into_raw(Box::new(Plugin {
        clap: clap_plugin {
            desc,
            plugin_data: std::ptr::null_mut(),
            init: Some(p_init),
            destroy: Some(p_destroy),
            activate: Some(p_activate),
            deactivate: Some(p_deactivate),
            start_processing: Some(p_start),
            stop_processing: Some(p_stop),
            reset: Some(p_reset),
            process: Some(p_process),
            get_extension: Some(p_ext),
            on_main_thread: Some(p_main),
        },
        many: id == PORTS_ID,
        activations: 0,
        map: if id == GAIN6_ID { vec![0, 1, 2, 3, 4, 5] } else { Vec::new() },
        configs: id == GAINCFG_ID,
        delay,
        ports,
        delay_len: DELAY,
        gain_db: 0.0,
        invert: 0.0,
        hist: Vec::new(),
        host,
    }));
    unsafe {
        (*b).clap.plugin_data = b as *mut c_void;
        &(*b).clap
    }
}
static FACTORY: clap_plugin_factory = clap_plugin_factory { get_plugin_count: Some(f_count), get_plugin_descriptor: Some(f_desc), create_plugin: Some(f_create) };

unsafe extern "C" fn e_init(path: *const c_char) -> bool {
    // 調べるのを別のプロセスにする仕組みの試験: 名前に crash / hang を含む写しは、落ちる・固まる
    let p = if path.is_null() { String::new() } else { unsafe { CStr::from_ptr(path) }.to_string_lossy().to_lowercase() };
    let name = p.rsplit(['/', '\\']).next().unwrap_or("").to_string();
    if name.contains("crash") {
        // アクセス違反（ふつうのプラグインの落ち方）
        unsafe { (16usize as *mut u8).write_volatile(1) };
    }
    if name.contains("hang") {
        loop {
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
    }
    true
}
unsafe extern "C" fn e_deinit() {}
unsafe extern "C" fn e_factory(id: *const c_char) -> *const c_void {
    if unsafe { CStr::from_ptr(id) }.to_bytes_with_nul() == CLAP_PLUGIN_FACTORY_ID { &FACTORY as *const _ as *const c_void } else { std::ptr::null() }
}

#[unsafe(no_mangle)]
pub static clap_entry: clap_plugin_entry = clap_plugin_entry { clap_version: CLAP_VERSION, init: Some(e_init), deinit: Some(e_deinit), get_factory: Some(e_factory) };
