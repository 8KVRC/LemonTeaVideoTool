//! CLAP（1.2）の C ABI の型。CLAP のヘッダー（MIT、free-audio/clap）の定義に従って書いた。std だけに依存する
//! （試験用のプラグイン `lemonteavideo-plugin-testkit` も `#[path]` で使う）。CLAP_ABI は Windows で __cdecl = "C"
#![allow(non_camel_case_types, dead_code)]

use std::ffi::{c_char, c_void};

pub type clap_id = u32;
pub const CLAP_INVALID_ID: u32 = u32::MAX;
pub const CLAP_NAME_SIZE: usize = 256;
pub const CLAP_PATH_SIZE: usize = 1024;

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct clap_version {
    pub major: u32,
    pub minor: u32,
    pub revision: u32,
}
pub const CLAP_VERSION: clap_version = clap_version { major: 1, minor: 2, revision: 0 };

#[repr(C)]
pub struct clap_plugin_entry {
    pub clap_version: clap_version,
    pub init: Option<unsafe extern "C" fn(plugin_path: *const c_char) -> bool>,
    pub deinit: Option<unsafe extern "C" fn()>,
    pub get_factory: Option<unsafe extern "C" fn(factory_id: *const c_char) -> *const c_void>,
}

pub const CLAP_PLUGIN_FACTORY_ID: &[u8] = b"clap.plugin-factory\0";

#[repr(C)]
pub struct clap_plugin_factory {
    pub get_plugin_count: Option<unsafe extern "C" fn(f: *const clap_plugin_factory) -> u32>,
    pub get_plugin_descriptor: Option<unsafe extern "C" fn(f: *const clap_plugin_factory, index: u32) -> *const clap_plugin_descriptor>,
    pub create_plugin: Option<unsafe extern "C" fn(f: *const clap_plugin_factory, host: *const clap_host, plugin_id: *const c_char) -> *const clap_plugin>,
}

#[repr(C)]
pub struct clap_plugin_descriptor {
    pub clap_version: clap_version,
    pub id: *const c_char,
    pub name: *const c_char,
    pub vendor: *const c_char,
    pub url: *const c_char,
    pub manual_url: *const c_char,
    pub support_url: *const c_char,
    pub version: *const c_char,
    pub description: *const c_char,
    pub features: *const *const c_char,
}

#[repr(C)]
pub struct clap_host {
    pub clap_version: clap_version,
    pub host_data: *mut c_void,
    pub name: *const c_char,
    pub vendor: *const c_char,
    pub url: *const c_char,
    pub version: *const c_char,
    pub get_extension: Option<unsafe extern "C" fn(host: *const clap_host, id: *const c_char) -> *const c_void>,
    pub request_restart: Option<unsafe extern "C" fn(host: *const clap_host)>,
    pub request_process: Option<unsafe extern "C" fn(host: *const clap_host)>,
    pub request_callback: Option<unsafe extern "C" fn(host: *const clap_host)>,
}

#[repr(C)]
pub struct clap_plugin {
    pub desc: *const clap_plugin_descriptor,
    pub plugin_data: *mut c_void,
    pub init: Option<unsafe extern "C" fn(p: *const clap_plugin) -> bool>,
    pub destroy: Option<unsafe extern "C" fn(p: *const clap_plugin)>,
    pub activate: Option<unsafe extern "C" fn(p: *const clap_plugin, sample_rate: f64, min_frames: u32, max_frames: u32) -> bool>,
    pub deactivate: Option<unsafe extern "C" fn(p: *const clap_plugin)>,
    pub start_processing: Option<unsafe extern "C" fn(p: *const clap_plugin) -> bool>,
    pub stop_processing: Option<unsafe extern "C" fn(p: *const clap_plugin)>,
    pub reset: Option<unsafe extern "C" fn(p: *const clap_plugin)>,
    pub process: Option<unsafe extern "C" fn(p: *const clap_plugin, process: *const clap_process) -> i32>,
    pub get_extension: Option<unsafe extern "C" fn(p: *const clap_plugin, id: *const c_char) -> *const c_void>,
    pub on_main_thread: Option<unsafe extern "C" fn(p: *const clap_plugin)>,
}

pub const CLAP_PROCESS_ERROR: i32 = 0;
pub const CLAP_PROCESS_CONTINUE: i32 = 1;
pub const CLAP_PROCESS_SLEEP: i32 = 4;

#[repr(C)]
pub struct clap_process {
    pub steady_time: i64,
    pub frames_count: u32,
    pub transport: *const c_void,
    pub audio_inputs: *const clap_audio_buffer,
    pub audio_outputs: *mut clap_audio_buffer,
    pub audio_inputs_count: u32,
    pub audio_outputs_count: u32,
    pub in_events: *const clap_input_events,
    pub out_events: *const clap_output_events,
}

#[repr(C)]
pub struct clap_audio_buffer {
    pub data32: *mut *mut f32,
    pub data64: *mut *mut f64,
    pub channel_count: u32,
    pub latency: u32,
    pub constant_mask: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct clap_event_header {
    pub size: u32,
    pub time: u32,
    pub space_id: u16,
    pub ty: u16,
    pub flags: u32,
}

pub const CLAP_CORE_EVENT_SPACE_ID: u16 = 0;
pub const CLAP_EVENT_NOTE_ON: u16 = 0;
pub const CLAP_EVENT_NOTE_OFF: u16 = 1;
pub const CLAP_EVENT_NOTE_CHOKE: u16 = 2;
pub const CLAP_EVENT_NOTE_END: u16 = 3;
pub const CLAP_EVENT_NOTE_EXPRESSION: u16 = 4;
pub const CLAP_EVENT_PARAM_VALUE: u16 = 5;
pub const CLAP_EVENT_PARAM_GESTURE_BEGIN: u16 = 7;
pub const CLAP_EVENT_PARAM_GESTURE_END: u16 = 8;
pub const CLAP_EVENT_TRANSPORT: u16 = 9;
pub const CLAP_EVENT_MIDI: u16 = 10;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct clap_event_note {
    pub header: clap_event_header,
    pub note_id: i32,
    pub port_index: i16,
    pub channel: i16,
    pub key: i16,
    /// 0〜1
    pub velocity: f64,
}

pub const CLAP_NOTE_EXPRESSION_TUNING: i32 = 2;
pub const CLAP_NOTE_EXPRESSION_PRESSURE: i32 = 6;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct clap_event_note_expression {
    pub header: clap_event_header,
    pub expression_id: i32,
    pub note_id: i32,
    pub port_index: i16,
    pub channel: i16,
    pub key: i16,
    /// TUNING は半音（-120〜120）、PRESSURE は 0〜1
    pub value: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct clap_event_midi {
    pub header: clap_event_header,
    pub port_index: u16,
    pub data: [u8; 3],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct clap_event_param_gesture {
    pub header: clap_event_header,
    pub param_id: clap_id,
}

/// 拍・秒の固定小数点（1 = 2^31）
pub const CLAP_BEATTIME_FACTOR: f64 = 2147483648.0;
pub const CLAP_SECTIME_FACTOR: f64 = 2147483648.0;

pub const CLAP_TRANSPORT_HAS_TEMPO: u32 = 1 << 0;
pub const CLAP_TRANSPORT_HAS_BEATS_TIMELINE: u32 = 1 << 1;
pub const CLAP_TRANSPORT_HAS_SECONDS_TIMELINE: u32 = 1 << 2;
pub const CLAP_TRANSPORT_HAS_TIME_SIGNATURE: u32 = 1 << 3;
pub const CLAP_TRANSPORT_IS_PLAYING: u32 = 1 << 4;
pub const CLAP_TRANSPORT_IS_LOOP_ACTIVE: u32 = 1 << 6;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct clap_event_transport {
    pub header: clap_event_header,
    pub flags: u32,
    pub song_pos_beats: i64,
    pub song_pos_seconds: i64,
    pub tempo: f64,
    pub tempo_inc: f64,
    pub loop_start_beats: i64,
    pub loop_end_beats: i64,
    pub loop_start_seconds: i64,
    pub loop_end_seconds: i64,
    pub bar_start: i64,
    pub bar_number: i32,
    pub tsig_num: u16,
    pub tsig_denom: u16,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct clap_event_param_value {
    pub header: clap_event_header,
    pub param_id: clap_id,
    pub cookie: *mut c_void,
    pub note_id: i32,
    pub port_index: i16,
    pub channel: i16,
    pub key: i16,
    pub value: f64,
}

#[repr(C)]
pub struct clap_input_events {
    pub ctx: *mut c_void,
    pub size: Option<unsafe extern "C" fn(list: *const clap_input_events) -> u32>,
    pub get: Option<unsafe extern "C" fn(list: *const clap_input_events, index: u32) -> *const clap_event_header>,
}

#[repr(C)]
pub struct clap_output_events {
    pub ctx: *mut c_void,
    pub try_push: Option<unsafe extern "C" fn(list: *const clap_output_events, event: *const clap_event_header) -> bool>,
}

#[repr(C)]
pub struct clap_istream {
    pub ctx: *mut c_void,
    pub read: Option<unsafe extern "C" fn(s: *const clap_istream, buffer: *mut c_void, size: u64) -> i64>,
}

#[repr(C)]
pub struct clap_ostream {
    pub ctx: *mut c_void,
    pub write: Option<unsafe extern "C" fn(s: *const clap_ostream, buffer: *const c_void, size: u64) -> i64>,
}

pub const CLAP_EXT_PARAMS: &[u8] = b"clap.params\0";
pub const CLAP_EXT_STATE: &[u8] = b"clap.state\0";
pub const CLAP_EXT_LATENCY: &[u8] = b"clap.latency\0";
pub const CLAP_EXT_AUDIO_PORTS: &[u8] = b"clap.audio-ports\0";
pub const CLAP_EXT_GUI: &[u8] = b"clap.gui\0";
pub const CLAP_EXT_LOG: &[u8] = b"clap.log\0";
pub const CLAP_EXT_THREAD_CHECK: &[u8] = b"clap.thread-check\0";
pub const CLAP_EXT_NOTE_PORTS: &[u8] = b"clap.note-ports\0";
pub const CLAP_EXT_RENDER: &[u8] = b"clap.render\0";
pub const CLAP_EXT_TAIL: &[u8] = b"clap.tail\0";
pub const CLAP_EXT_TIMER_SUPPORT: &[u8] = b"clap.timer-support\0";
pub const CLAP_EXT_SURROUND: &[u8] = b"clap.surround/4\0";
pub const CLAP_EXT_SURROUND_COMPAT: &[u8] = b"clap.surround.draft/4\0";
pub const CLAP_EXT_CONFIGURABLE_AUDIO_PORTS: &[u8] = b"clap.configurable-audio-ports/1\0";
pub const CLAP_EXT_CONFIGURABLE_AUDIO_PORTS_COMPAT: &[u8] = b"clap.configurable-audio-ports.draft1\0";
pub const CLAP_EXT_AUDIO_PORTS_CONFIG: &[u8] = b"clap.audio-ports-config\0";
pub const CLAP_PORT_SURROUND: &[u8] = b"surround\0";
pub const CLAP_WINDOW_API_WIN32: &[u8] = b"win32\0";

pub const CLAP_PARAM_IS_STEPPED: u32 = 1 << 0;
pub const CLAP_PARAM_IS_HIDDEN: u32 = 1 << 2;
pub const CLAP_PARAM_IS_READONLY: u32 = 1 << 3;
#[allow(dead_code)]
pub const CLAP_PARAM_RESCAN_VALUES: u32 = 1 << 0;
#[allow(dead_code)]
pub const CLAP_PARAM_RESCAN_ALL: u32 = 1 << 3;
pub const CLAP_PARAM_IS_BYPASS: u32 = 1 << 4;
pub const CLAP_PARAM_IS_AUTOMATABLE: u32 = 1 << 5;
pub const CLAP_PARAM_IS_ENUM: u32 = 1 << 16;

#[repr(C)]
pub struct clap_param_info {
    pub id: clap_id,
    pub flags: u32,
    pub cookie: *mut c_void,
    pub name: [c_char; CLAP_NAME_SIZE],
    pub module: [c_char; CLAP_PATH_SIZE],
    pub min_value: f64,
    pub max_value: f64,
    pub default_value: f64,
}

#[repr(C)]
pub struct clap_plugin_params {
    pub count: Option<unsafe extern "C" fn(p: *const clap_plugin) -> u32>,
    pub get_info: Option<unsafe extern "C" fn(p: *const clap_plugin, index: u32, info: *mut clap_param_info) -> bool>,
    pub get_value: Option<unsafe extern "C" fn(p: *const clap_plugin, id: clap_id, out: *mut f64) -> bool>,
    pub value_to_text: Option<unsafe extern "C" fn(p: *const clap_plugin, id: clap_id, value: f64, out: *mut c_char, cap: u32) -> bool>,
    pub text_to_value: Option<unsafe extern "C" fn(p: *const clap_plugin, id: clap_id, text: *const c_char, out: *mut f64) -> bool>,
    pub flush: Option<unsafe extern "C" fn(p: *const clap_plugin, input: *const clap_input_events, output: *const clap_output_events)>,
}

#[repr(C)]
pub struct clap_host_params {
    pub rescan: Option<unsafe extern "C" fn(host: *const clap_host, flags: u32)>,
    pub clear: Option<unsafe extern "C" fn(host: *const clap_host, id: clap_id, flags: u32)>,
    pub request_flush: Option<unsafe extern "C" fn(host: *const clap_host)>,
}

#[repr(C)]
pub struct clap_plugin_state {
    pub save: Option<unsafe extern "C" fn(p: *const clap_plugin, stream: *const clap_ostream) -> bool>,
    pub load: Option<unsafe extern "C" fn(p: *const clap_plugin, stream: *const clap_istream) -> bool>,
}

#[repr(C)]
pub struct clap_host_state {
    pub mark_dirty: Option<unsafe extern "C" fn(host: *const clap_host)>,
}

#[repr(C)]
pub struct clap_plugin_latency {
    pub get: Option<unsafe extern "C" fn(p: *const clap_plugin) -> u32>,
}

#[repr(C)]
pub struct clap_host_latency {
    pub changed: Option<unsafe extern "C" fn(host: *const clap_host)>,
}

pub const CLAP_AUDIO_PORT_IS_MAIN: u32 = 1 << 0;
pub const CLAP_AUDIO_PORT_SUPPORTS_64BITS: u32 = 1 << 1;
pub const CLAP_AUDIO_PORT_REQUIRES_COMMON_SAMPLE_SIZE: u32 = 1 << 3;

pub const CLAP_NOTE_DIALECT_CLAP: u32 = 1 << 0;
pub const CLAP_NOTE_DIALECT_MIDI: u32 = 1 << 1;

#[repr(C)]
pub struct clap_note_port_info {
    pub id: clap_id,
    pub supported_dialects: u32,
    pub preferred_dialect: u32,
    pub name: [c_char; CLAP_NAME_SIZE],
}

#[repr(C)]
pub struct clap_plugin_note_ports {
    pub count: Option<unsafe extern "C" fn(p: *const clap_plugin, is_input: bool) -> u32>,
    pub get: Option<unsafe extern "C" fn(p: *const clap_plugin, index: u32, is_input: bool, info: *mut clap_note_port_info) -> bool>,
}

#[repr(C)]
pub struct clap_host_note_ports {
    pub supported_dialects: Option<unsafe extern "C" fn(host: *const clap_host) -> u32>,
    pub rescan: Option<unsafe extern "C" fn(host: *const clap_host, flags: u32)>,
}

pub const CLAP_RENDER_REALTIME: i32 = 0;
pub const CLAP_RENDER_OFFLINE: i32 = 1;

#[repr(C)]
pub struct clap_plugin_render {
    pub has_hard_realtime_requirement: Option<unsafe extern "C" fn(p: *const clap_plugin) -> bool>,
    pub set: Option<unsafe extern "C" fn(p: *const clap_plugin, mode: i32) -> bool>,
}

#[repr(C)]
pub struct clap_host_tail {
    pub changed: Option<unsafe extern "C" fn(host: *const clap_host)>,
}

#[repr(C)]
pub struct clap_plugin_timer_support {
    pub on_timer: Option<unsafe extern "C" fn(p: *const clap_plugin, timer_id: clap_id)>,
}

#[repr(C)]
pub struct clap_host_timer_support {
    pub register_timer: Option<unsafe extern "C" fn(host: *const clap_host, period_ms: u32, timer_id: *mut clap_id) -> bool>,
    pub unregister_timer: Option<unsafe extern "C" fn(host: *const clap_host, timer_id: clap_id) -> bool>,
}

#[repr(C)]
pub struct clap_audio_port_info {
    pub id: clap_id,
    pub name: [c_char; CLAP_NAME_SIZE],
    pub flags: u32,
    pub channel_count: u32,
    pub port_type: *const c_char,
    pub in_place_pair: clap_id,
}

/// サラウンドのチャンネルの位置（`clap_plugin_surround::get_channel_map` の値。マスクのビットの番号）
pub const CLAP_SURROUND_FL: u8 = 0;
pub const CLAP_SURROUND_FR: u8 = 1;
pub const CLAP_SURROUND_FC: u8 = 2;
pub const CLAP_SURROUND_LFE: u8 = 3;
pub const CLAP_SURROUND_BL: u8 = 4;
pub const CLAP_SURROUND_BR: u8 = 5;
pub const CLAP_SURROUND_BC: u8 = 8;
pub const CLAP_SURROUND_SL: u8 = 9;
pub const CLAP_SURROUND_SR: u8 = 10;

#[repr(C)]
pub struct clap_plugin_surround {
    pub is_channel_mask_supported: Option<unsafe extern "C" fn(p: *const clap_plugin, channel_mask: u64) -> bool>,
    pub get_channel_map: Option<unsafe extern "C" fn(p: *const clap_plugin, is_input: bool, port_index: u32, channel_map: *mut u8, channel_map_capacity: u32) -> u32>,
}

#[repr(C)]
pub struct clap_host_surround {
    pub changed: Option<unsafe extern "C" fn(h: *const clap_host)>,
}

#[repr(C)]
pub struct clap_audio_port_configuration_request {
    pub is_input: bool,
    pub port_index: u32,
    pub channel_count: u32,
    pub port_type: *const c_char,
    /// サラウンドなら `*const u8` のチャンネルの位置の並び
    pub port_details: *const c_void,
}

#[repr(C)]
pub struct clap_plugin_configurable_audio_ports {
    pub can_apply_configuration: Option<unsafe extern "C" fn(p: *const clap_plugin, requests: *const clap_audio_port_configuration_request, request_count: u32) -> bool>,
    pub apply_configuration: Option<unsafe extern "C" fn(p: *const clap_plugin, requests: *const clap_audio_port_configuration_request, request_count: u32) -> bool>,
}

#[repr(C)]
pub struct clap_audio_ports_config {
    pub id: clap_id,
    pub name: [c_char; CLAP_NAME_SIZE],
    pub input_port_count: u32,
    pub output_port_count: u32,
    pub has_main_input: bool,
    pub main_input_channel_count: u32,
    pub main_input_port_type: *const c_char,
    pub has_main_output: bool,
    pub main_output_channel_count: u32,
    pub main_output_port_type: *const c_char,
}

#[repr(C)]
pub struct clap_plugin_audio_ports_config {
    pub count: Option<unsafe extern "C" fn(p: *const clap_plugin) -> u32>,
    pub get: Option<unsafe extern "C" fn(p: *const clap_plugin, index: u32, config: *mut clap_audio_ports_config) -> bool>,
    pub select: Option<unsafe extern "C" fn(p: *const clap_plugin, config_id: clap_id) -> bool>,
}

#[repr(C)]
pub struct clap_plugin_audio_ports {
    pub count: Option<unsafe extern "C" fn(p: *const clap_plugin, is_input: bool) -> u32>,
    pub get: Option<unsafe extern "C" fn(p: *const clap_plugin, index: u32, is_input: bool, info: *mut clap_audio_port_info) -> bool>,
}

#[repr(C)]
pub struct clap_window {
    pub api: *const c_char,
    /// 共用体（win32 の HWND を入れる）
    pub ptr: *mut c_void,
}

#[repr(C)]
pub struct clap_plugin_gui {
    pub is_api_supported: Option<unsafe extern "C" fn(p: *const clap_plugin, api: *const c_char, is_floating: bool) -> bool>,
    pub get_preferred_api: Option<unsafe extern "C" fn(p: *const clap_plugin, api: *mut *const c_char, is_floating: *mut bool) -> bool>,
    pub create: Option<unsafe extern "C" fn(p: *const clap_plugin, api: *const c_char, is_floating: bool) -> bool>,
    pub destroy: Option<unsafe extern "C" fn(p: *const clap_plugin)>,
    pub set_scale: Option<unsafe extern "C" fn(p: *const clap_plugin, scale: f64) -> bool>,
    pub get_size: Option<unsafe extern "C" fn(p: *const clap_plugin, w: *mut u32, h: *mut u32) -> bool>,
    pub can_resize: Option<unsafe extern "C" fn(p: *const clap_plugin) -> bool>,
    pub get_resize_hints: Option<unsafe extern "C" fn(p: *const clap_plugin, hints: *mut c_void) -> bool>,
    pub adjust_size: Option<unsafe extern "C" fn(p: *const clap_plugin, w: *mut u32, h: *mut u32) -> bool>,
    pub set_size: Option<unsafe extern "C" fn(p: *const clap_plugin, w: u32, h: u32) -> bool>,
    pub set_parent: Option<unsafe extern "C" fn(p: *const clap_plugin, window: *const clap_window) -> bool>,
    pub set_transient: Option<unsafe extern "C" fn(p: *const clap_plugin, window: *const clap_window) -> bool>,
    pub suggest_title: Option<unsafe extern "C" fn(p: *const clap_plugin, title: *const c_char)>,
    pub show: Option<unsafe extern "C" fn(p: *const clap_plugin) -> bool>,
    pub hide: Option<unsafe extern "C" fn(p: *const clap_plugin) -> bool>,
}

#[repr(C)]
pub struct clap_host_gui {
    pub resize_hints_changed: Option<unsafe extern "C" fn(host: *const clap_host)>,
    pub request_resize: Option<unsafe extern "C" fn(host: *const clap_host, w: u32, h: u32) -> bool>,
    pub request_show: Option<unsafe extern "C" fn(host: *const clap_host) -> bool>,
    pub request_hide: Option<unsafe extern "C" fn(host: *const clap_host) -> bool>,
    pub closed: Option<unsafe extern "C" fn(host: *const clap_host, was_destroyed: bool)>,
}

#[repr(C)]
pub struct clap_host_log {
    pub log: Option<unsafe extern "C" fn(host: *const clap_host, severity: i32, msg: *const c_char)>,
}

#[repr(C)]
pub struct clap_host_thread_check {
    pub is_main_thread: Option<unsafe extern "C" fn(host: *const clap_host) -> bool>,
    pub is_audio_thread: Option<unsafe extern "C" fn(host: *const clap_host) -> bool>,
}

unsafe impl Sync for clap_plugin_entry {}
unsafe impl Sync for clap_plugin_factory {}
unsafe impl Sync for clap_plugin_descriptor {}
unsafe impl Sync for clap_plugin_params {}
unsafe impl Sync for clap_plugin_state {}
unsafe impl Sync for clap_plugin_latency {}
unsafe impl Sync for clap_plugin_audio_ports {}
unsafe impl Sync for clap_plugin_note_ports {}
unsafe impl Sync for clap_plugin_gui {}
unsafe impl Sync for clap_host_params {}
unsafe impl Sync for clap_host_state {}
unsafe impl Sync for clap_host_latency {}
unsafe impl Sync for clap_host_gui {}
unsafe impl Sync for clap_host_log {}
unsafe impl Sync for clap_host_thread_check {}
