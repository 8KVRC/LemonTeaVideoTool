//! CLAP のホスト（音声のエフェクト）: 読み込み・調べる・処理（値・状態・遅れ）。プラグインの画面は `crate::window`
//!
//! - 値はプラグインの単位（param_info の min〜max）。変わった値だけ処理の前にイベント（PARAM_VALUE）で送る
//! - 入出力はメインのポート（最初のポート）の 32 ビット float。ステレオかモノラル
//! - スレッド: 作る・状態の出し入れ・処理を同じスレッド（ミキサーのスレッド）で行う。thread-check は「メインでもオーディオでもある」と答える

use crate::clap_abi::*;
use crate::dll::Library;
use crate::{AudioEffect, Format, Kind, ParamInfo, ParamKind, PluginInfo, Result};
use std::collections::{BTreeMap, HashMap};
use std::ffi::{CStr, CString, c_char, c_void};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// 読み込んだ CLAP の DLL
#[derive(Clone, Copy)]
#[allow(dead_code)]
struct Entry(*const clap_plugin_entry, *const clap_plugin_factory);
unsafe impl Send for Entry {}
unsafe impl Sync for Entry {}

static MODULES: Mutex<Option<HashMap<PathBuf, (Arc<Library>, Entry)>>> = Mutex::new(None);

/// 試験用: DLL を使わずに入り口を登録する（`path` は見かけの場所）
pub fn register_entry(path: &Path, entry: &'static clap_plugin_entry) -> Result<()> {
    let e = init_entry(path, entry)?;
    MODULES.lock().unwrap().get_or_insert_with(HashMap::new).insert(path.to_path_buf(), (Arc::new(Library::fake(path)), e));
    Ok(())
}

fn init_entry(path: &Path, entry: *const clap_plugin_entry) -> Result<Entry> {
    let e = unsafe { &*entry };
    if e.clap_version.major < 1 {
        return Err(tf!("CLAP の版 {}.{} には対応していません", e.clap_version.major, e.clap_version.minor));
    }
    let p = CString::new(path.to_string_lossy().into_owned()).unwrap_or_default();
    if let Some(init) = e.init
        && !unsafe { init(p.as_ptr()) }
    {
        return Err(tr!("プラグインの初期化 (init) に失敗しました").into());
    }
    let gf = e.get_factory.ok_or(tr!("get_factory がありません"))?;
    let f = unsafe { gf(CLAP_PLUGIN_FACTORY_ID.as_ptr() as *const c_char) } as *const clap_plugin_factory;
    if f.is_null() {
        return Err(tr!("プラグインの一覧 (plugin factory) がありません").into());
    }
    Ok(Entry(entry, f))
}

fn module(path: &Path) -> Result<Entry> {
    if let Some((_, e)) = MODULES.lock().unwrap().get_or_insert_with(HashMap::new).get(path) {
        return Ok(*e);
    }
    let lib = Library::load(&crate::dll::binary(path))?;
    let sym = lib.sym("clap_entry").ok_or(tr!("clap_entry がありません (CLAP プラグインではない)"))?;
    let e = init_entry(path, sym as *const clap_plugin_entry)?;
    MODULES.lock().unwrap().get_or_insert_with(HashMap::new).insert(path.to_path_buf(), (lib, e));
    Ok(e)
}

// ---------------------------------------------------------------------------
// ホストの側
// ---------------------------------------------------------------------------

/// インスタンスごとのホストの情報（`clap_host::host_data`）
#[derive(Default)]
pub(crate) struct HostShared {
    /// 音声編集の実体（`crate::live`）: スレッドの役を正しく答え、頼まれたことは「メインのスレッド」を起こして応える
    pub live: bool,
    /// 値のやり取り（params.flush）を求めた
    pub flush: AtomicBool,
    /// 画面でつかんでいるつまみの数
    pub held: AtomicI32,
    /// タイマー（番号, 間隔, 次の時刻）
    pub timers: Mutex<Vec<(clap_id, Duration, Instant)>>,
    /// プラグインが状態が変わったと知らせた（画面で値を変えたなど）
    pub dirty: AtomicBool,
    /// 画面が閉じた
    pub gui_closed: AtomicBool,
    /// メインのスレッドでの呼び出し（on_main_thread）を求めた（画面用のインスタンスだけが応える）
    pub callback: AtomicBool,
    /// 処理の出力で知らせてきた値（画面用のインスタンスだけ。`watch`）
    pub out_values: Mutex<HashMap<clap_id, f64>>,
    /// 処理の出力の値を `out_values` に集めるか
    pub watch: AtomicBool,
    /// 作り直しを求めた（遅れが変わったなど）
    pub restart: AtomicBool,
    /// 画面の大きさを変えたい
    pub resize: Mutex<Option<(u32, u32)>>,
}

unsafe extern "C" fn h_get_extension(h: *const clap_host, id: *const c_char) -> *const c_void {
    let id = unsafe { CStr::from_ptr(id) }.to_bytes_with_nul();
    if id == CLAP_EXT_LOG {
        &H_LOG as *const _ as *const c_void
    } else if id == CLAP_EXT_PARAMS {
        &H_PARAMS as *const _ as *const c_void
    } else if id == CLAP_EXT_STATE {
        &H_STATE as *const _ as *const c_void
    } else if id == CLAP_EXT_LATENCY {
        &H_LATENCY as *const _ as *const c_void
    } else if id == CLAP_EXT_THREAD_CHECK {
        &H_THREAD as *const _ as *const c_void
    } else if id == CLAP_EXT_GUI {
        &H_GUI as *const _ as *const c_void
    } else if id == CLAP_EXT_SURROUND || id == CLAP_EXT_SURROUND_COMPAT {
        &H_SURROUND as *const _ as *const c_void
    } else if shared(h).is_none_or(|s| !s.live) {
        // ここから下は、音声編集の実体だけが応える
        std::ptr::null()
    } else if id == CLAP_EXT_NOTE_PORTS {
        &H_NOTES as *const _ as *const c_void
    } else if id == CLAP_EXT_TIMER_SUPPORT {
        &H_TIMERS as *const _ as *const c_void
    } else if id == CLAP_EXT_TAIL {
        &H_TAIL as *const _ as *const c_void
    } else {
        std::ptr::null()
    }
}

fn shared<'a>(h: *const clap_host) -> Option<&'a HostShared> {
    let d = unsafe { (*h).host_data };
    (!d.is_null()).then(|| unsafe { &*(d as *const HostShared) })
}

unsafe extern "C" fn h_request_restart(h: *const clap_host) {
    if let Some(s) = shared(h) {
        s.restart.store(true, Ordering::Release);
    }
}
unsafe extern "C" fn h_noop(_h: *const clap_host) {}
unsafe extern "C" fn h_log(_h: *const clap_host, sev: i32, msg: *const c_char) {
    if sev >= 2 {
        eprintln!("[CLAP] {}", unsafe { crate::ltv_abi::cstr(msg) });
    }
}
/// 値がまとめて変わった（画面でプリセットを選んだなど）
unsafe extern "C" fn h_params_rescan(h: *const clap_host, f: u32) {
    if f & (CLAP_PARAM_RESCAN_VALUES | CLAP_PARAM_RESCAN_ALL) != 0
        && let Some(s) = shared(h)
    {
        s.dirty.store(true, Ordering::Release);
    }
}
unsafe extern "C" fn h_request_callback(h: *const clap_host) {
    if let Some(s) = shared(h) {
        s.callback.store(true, Ordering::Release);
        if s.live {
            crate::live::poke();
        }
    }
}
unsafe extern "C" fn h_request_flush(h: *const clap_host) {
    if let Some(s) = shared(h) {
        s.flush.store(true, Ordering::Release);
    }
}
unsafe extern "C" fn h_is_main(h: *const clap_host) -> bool {
    shared(h).is_none_or(|s| !s.live) || crate::live::on_main()
}
unsafe extern "C" fn h_is_audio(h: *const clap_host) -> bool {
    shared(h).is_none_or(|s| !s.live) || crate::live::on_audio()
}
unsafe extern "C" fn h_dialects(_h: *const clap_host) -> u32 {
    CLAP_NOTE_DIALECT_CLAP | CLAP_NOTE_DIALECT_MIDI
}
/// 音符のポートが変わった: 作り直して読み直す
unsafe extern "C" fn h_notes_rescan(h: *const clap_host, _f: u32) {
    unsafe { h_request_restart(h) };
}
unsafe extern "C" fn h_register_timer(h: *const clap_host, ms: u32, id: *mut clap_id) -> bool {
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);
    let Some(s) = shared(h).filter(|_| !id.is_null()) else { return false };
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let every = Duration::from_millis(ms.max(10) as u64);
    s.timers.lock().unwrap().push((n, every, Instant::now() + every));
    unsafe { *id = n };
    true
}
unsafe extern "C" fn h_unregister_timer(h: *const clap_host, id: clap_id) -> bool {
    let Some(s) = shared(h) else { return false };
    let mut t = s.timers.lock().unwrap();
    let n = t.len();
    t.retain(|x| x.0 != id);
    t.len() != n
}
unsafe extern "C" fn h_params_clear(_h: *const clap_host, _id: clap_id, _f: u32) {}
unsafe extern "C" fn h_mark_dirty(h: *const clap_host) {
    if let Some(s) = shared(h) {
        s.dirty.store(true, Ordering::Release);
    }
}
unsafe extern "C" fn h_latency_changed(h: *const clap_host) {
    if let Some(s) = shared(h) {
        s.restart.store(true, Ordering::Release);
    }
}
unsafe extern "C" fn h_true(_h: *const clap_host) -> bool {
    true
}
unsafe extern "C" fn h_request_resize(h: *const clap_host, w: u32, ht: u32) -> bool {
    if let Some(s) = shared(h) {
        *s.resize.lock().unwrap() = Some((w, ht));
    }
    true
}
unsafe extern "C" fn h_gui_closed(h: *const clap_host, _destroyed: bool) {
    if let Some(s) = shared(h) {
        s.gui_closed.store(true, Ordering::Release);
    }
}

static H_LOG: clap_host_log = clap_host_log { log: Some(h_log) };
static H_PARAMS: clap_host_params = clap_host_params { rescan: Some(h_params_rescan), clear: Some(h_params_clear), request_flush: Some(h_request_flush) };
static H_STATE: clap_host_state = clap_host_state { mark_dirty: Some(h_mark_dirty) };
static H_LATENCY: clap_host_latency = clap_host_latency { changed: Some(h_latency_changed) };
static H_THREAD: clap_host_thread_check = clap_host_thread_check { is_main_thread: Some(h_is_main), is_audio_thread: Some(h_is_audio) };
static H_NOTES: clap_host_note_ports = clap_host_note_ports { supported_dialects: Some(h_dialects), rescan: Some(h_notes_rescan) };
static H_TIMERS: clap_host_timer_support = clap_host_timer_support { register_timer: Some(h_register_timer), unregister_timer: Some(h_unregister_timer) };
static H_TAIL: clap_host_tail = clap_host_tail { changed: Some(h_noop) };
/// チャンネルの位置は作るときに読むので、変わった知らせは使わない
static H_SURROUND: clap_host_surround = clap_host_surround { changed: Some(h_noop) };
static H_GUI: clap_host_gui = clap_host_gui { resize_hints_changed: Some(h_noop), request_resize: Some(h_request_resize), request_show: Some(h_true), request_hide: Some(h_true), closed: Some(h_gui_closed) };

struct Names {
    name: CString,
    vendor: CString,
    url: CString,
    version: CString,
}
static NAMES: std::sync::LazyLock<Names> = std::sync::LazyLock::new(|| Names {
    name: CString::new(crate::app_name()).unwrap(),
    vendor: CString::new("LemonKaju").unwrap(),
    url: CString::new(lemonteavideo_core::DOWNLOAD_URL).unwrap(),
    version: CString::new(crate::app_version()).unwrap(),
});

pub(crate) fn make_host(shared: *const HostShared) -> Box<clap_host> {
    let n = &*NAMES;
    Box::new(clap_host {
        clap_version: CLAP_VERSION,
        host_data: shared as *mut c_void,
        name: n.name.as_ptr(),
        vendor: n.vendor.as_ptr(),
        url: n.url.as_ptr(),
        version: n.version.as_ptr(),
        get_extension: Some(h_get_extension),
        request_restart: Some(h_request_restart),
        request_process: Some(h_noop),
        request_callback: Some(h_request_callback),
    })
}

// ---------------------------------------------------------------------------
// プラグインのインスタンス（調べる・処理・画面で共通）
// ---------------------------------------------------------------------------

pub(crate) struct Instance {
    pub p: *const clap_plugin,
    pub shared: Box<HostShared>,
    _host: Box<clap_host>,
    pub params: Option<&'static clap_plugin_params>,
    pub state: Option<&'static clap_plugin_state>,
    pub latency: Option<&'static clap_plugin_latency>,
    pub ports: Option<&'static clap_plugin_audio_ports>,
    pub gui: Option<&'static clap_plugin_gui>,
    pub surround: Option<&'static clap_plugin_surround>,
    pub configurable: Option<&'static clap_plugin_configurable_audio_ports>,
    pub ports_config: Option<&'static clap_plugin_audio_ports_config>,
    pub notes: Option<&'static clap_plugin_note_ports>,
    pub render: Option<&'static clap_plugin_render>,
    pub timers: Option<&'static clap_plugin_timer_support>,
}

unsafe impl Send for Instance {}

impl Instance {
    pub fn new(path: &Path, id: &str) -> Result<Instance> {
        Self::make(path, id, false)
    }

    /// `live` は、音声編集の実体（作る・壊すのは、`crate::live` の「メインのスレッド」で）
    pub fn make(path: &Path, id: &str, live: bool) -> Result<Instance> {
        let e = module(path)?;
        let f = unsafe { &*e.1 };
        let shared = Box::new(HostShared { live, watch: AtomicBool::new(live), ..Default::default() });
        let host = make_host(&*shared);
        let cid = CString::new(id).unwrap_or_default();
        let create = f.create_plugin.ok_or(tr!("create_plugin がありません"))?;
        let p = unsafe { create(e.1, &*host, cid.as_ptr()) };
        if p.is_null() {
            return Err(tf!("プラグイン {id} を作れませんでした"));
        }
        let pl = unsafe { &*p };
        if let Some(init) = pl.init
            && !unsafe { init(p) }
        {
            if let Some(d) = pl.destroy {
                unsafe { d(p) };
            }
            return Err(tf!("プラグイン {id} の初期化に失敗しました"));
        }
        let ext = |name: &[u8]| -> *const c_void { pl.get_extension.map(|g| unsafe { g(p, name.as_ptr() as *const c_char) }).unwrap_or(std::ptr::null()) };
        let ext2 = |a: &[u8], b: &[u8]| -> *const c_void {
            let x = ext(a);
            if x.is_null() { ext(b) } else { x }
        };
        Ok(Instance {
            p,
            params: unsafe { (ext(CLAP_EXT_PARAMS) as *const clap_plugin_params).as_ref() },
            state: unsafe { (ext(CLAP_EXT_STATE) as *const clap_plugin_state).as_ref() },
            latency: unsafe { (ext(CLAP_EXT_LATENCY) as *const clap_plugin_latency).as_ref() },
            ports: unsafe { (ext(CLAP_EXT_AUDIO_PORTS) as *const clap_plugin_audio_ports).as_ref() },
            gui: unsafe { (ext(CLAP_EXT_GUI) as *const clap_plugin_gui).as_ref() },
            surround: unsafe { (ext2(CLAP_EXT_SURROUND, CLAP_EXT_SURROUND_COMPAT) as *const clap_plugin_surround).as_ref() },
            configurable: unsafe { (ext2(CLAP_EXT_CONFIGURABLE_AUDIO_PORTS, CLAP_EXT_CONFIGURABLE_AUDIO_PORTS_COMPAT) as *const clap_plugin_configurable_audio_ports).as_ref() },
            ports_config: unsafe { (ext(CLAP_EXT_AUDIO_PORTS_CONFIG) as *const clap_plugin_audio_ports_config).as_ref() },
            notes: unsafe { (ext(CLAP_EXT_NOTE_PORTS) as *const clap_plugin_note_ports).as_ref() },
            render: unsafe { (ext(CLAP_EXT_RENDER) as *const clap_plugin_render).as_ref() },
            timers: unsafe { (ext(CLAP_EXT_TIMER_SUPPORT) as *const clap_plugin_timer_support).as_ref() },
            shared,
            _host: host,
        })
    }

    pub fn pl(&self) -> &clap_plugin {
        unsafe { &*self.p }
    }

    /// 値の一覧
    pub fn param_infos(&self) -> Vec<(clap_id, ParamInfo)> {
        let Some(pp) = self.params else { return Vec::new() };
        let (Some(count), Some(get)) = (pp.count, pp.get_info) else { return Vec::new() };
        let n = unsafe { count(self.p) };
        let mut v = Vec::new();
        for i in 0..n {
            let mut info: clap_param_info = unsafe { std::mem::zeroed() };
            if !unsafe { get(self.p, i, &mut info) } {
                continue;
            }
            let fl = info.flags;
            let stepped = fl & CLAP_PARAM_IS_STEPPED != 0;
            let kind = if fl & CLAP_PARAM_IS_BYPASS != 0 || (stepped && info.min_value == 0.0 && info.max_value == 1.0) {
                ParamKind::Bool
            } else if stepped && fl & CLAP_PARAM_IS_ENUM != 0 {
                ParamKind::Choice
            } else if stepped {
                ParamKind::Int
            } else {
                ParamKind::Float
            };
            let mut choices = Vec::new();
            if kind == ParamKind::Choice && info.max_value - info.min_value <= 256.0 {
                let mut x = info.min_value;
                while x <= info.max_value + 1e-9 {
                    choices.push(self.value_text(info.id, x).unwrap_or_else(|| format!("{x}")));
                    x += 1.0;
                }
            }
            let module = crate::fixed_str(&info.module);
            v.push((
                info.id,
                ParamInfo {
                    key: info.id.to_string(),
                    name: crate::fixed_str(&info.name),
                    kind,
                    min: info.min_value,
                    max: info.max_value,
                    default: info.default_value,
                    choices,
                    default_text: String::new(),
                    unit: String::new(),
                    group: module,
                    hidden: fl & (CLAP_PARAM_IS_HIDDEN | CLAP_PARAM_IS_READONLY) != 0,
                    animates: fl & CLAP_PARAM_IS_AUTOMATABLE != 0,
                    normalized: false,
                    frac: 0,
                }.finite(),
            ));
        }
        v
    }

    pub fn value_text(&self, id: clap_id, v: f64) -> Option<String> {
        let f = self.params?.value_to_text?;
        let mut buf = [0 as c_char; 256];
        unsafe { f(self.p, id, v, buf.as_mut_ptr(), 256) }.then(|| crate::fixed_str(&buf))
    }

    /// 文字 → 値
    pub fn value_of(&self, id: clap_id, text: &str) -> Option<f64> {
        let f = self.params?.text_to_value?;
        let t = CString::new(text).ok()?;
        let mut v = 0.0;
        unsafe { f(self.p, id, t.as_ptr(), &mut v) }.then_some(v)
    }

    pub fn get_value(&self, id: clap_id) -> Option<f64> {
        let f = self.params?.get_value?;
        let mut v = 0.0;
        unsafe { f(self.p, id, &mut v) }.then_some(v)
    }

    /// メインの入力・出力のチャンネル数
    pub fn main_channels(&self) -> (u32, u32) {
        let Some(ap) = self.ports else { return (2, 2) };
        let (Some(count), Some(get)) = (ap.count, ap.get) else { return (2, 2) };
        let ch = |inp: bool| {
            if unsafe { count(self.p, inp) } == 0 {
                return 0;
            }
            let mut info: clap_audio_port_info = unsafe { std::mem::zeroed() };
            if unsafe { get(self.p, 0, inp, &mut info) } { info.channel_count } else { 0 }
        };
        (ch(true), ch(false))
    }

    /// 入力・出力のポートごとのチャンネル数（サイドチェインなども。ポートの拡張がなければステレオ 1 つ）
    fn port_channels(&self, is_input: bool) -> Vec<usize> {
        self.port_list(is_input).into_iter().map(|p| p.0).collect()
    }

    /// 入力・出力のポートごとの、チャンネル数と印（`CLAP_AUDIO_PORT_*`）
    pub fn port_list(&self, is_input: bool) -> Vec<(usize, u32)> {
        let Some((count, get)) = self.ports.and_then(|ap| Some((ap.count?, ap.get?))) else { return vec![(2, CLAP_AUDIO_PORT_IS_MAIN)] };
        (0..unsafe { count(self.p, is_input) })
            .map(|i| {
                let mut info: clap_audio_port_info = unsafe { std::mem::zeroed() };
                if unsafe { get(self.p, i, is_input, &mut info) } { (info.channel_count as usize, info.flags) } else { (0, 0) }
            })
            .collect()
    }

    /// 音符の入力のポートの、受け付ける方式（`CLAP_NOTE_DIALECT_*`。なければ 0）
    pub fn note_dialects(&self) -> u32 {
        let Some((count, get)) = self.notes.and_then(|n| Some((n.count?, n.get?))) else { return 0 };
        let mut info: clap_note_port_info = unsafe { std::mem::zeroed() };
        if unsafe { count(self.p, true) } > 0 && unsafe { get(self.p, 0, true, &mut info) } { info.supported_dialects } else { 0 }
    }

    /// メインのポート（0 番）の種類（"stereo"・"surround" など）
    fn main_port_type(&self, is_input: bool) -> Option<Vec<u8>> {
        let ap = self.ports?;
        let (count, get) = (ap.count?, ap.get?);
        if unsafe { count(self.p, is_input) } == 0 {
            return None;
        }
        let mut info: clap_audio_port_info = unsafe { std::mem::zeroed() };
        if !unsafe { get(self.p, 0, is_input, &mut info) } || info.port_type.is_null() {
            return None;
        }
        Some(unsafe { CStr::from_ptr(info.port_type) }.to_bytes_with_nul().to_vec())
    }

    /// 3ch 以上のミックスの並び（`map` は CLAP のチャンネルの位置）にメインのポートを合わせるよう頼む（有効にする前に呼ぶ）。
    /// configurable-audio-ports（並びを渡して頼む）を先に、なければ audio-ports-config（決まった組み合わせから同じチャンネル数のものを選ぶ）
    fn configure_surround(&self, map: &[u8]) -> bool {
        let n = map.len() as u32;
        let (i, _) = self.main_channels();
        if let Some(c) = self.configurable
            && let (Some(can), Some(apply)) = (c.can_apply_configuration, c.apply_configuration)
        {
            let req = |is_input| clap_audio_port_configuration_request {
                is_input,
                port_index: 0,
                channel_count: n,
                port_type: CLAP_PORT_SURROUND.as_ptr() as *const c_char,
                port_details: map.as_ptr() as *const c_void,
            };
            let mut reqs = Vec::new();
            if i > 0 {
                reqs.push(req(true));
            }
            reqs.push(req(false));
            if unsafe { can(self.p, reqs.as_ptr(), reqs.len() as u32) } && unsafe { apply(self.p, reqs.as_ptr(), reqs.len() as u32) } {
                return true;
            }
        }
        if let Some(pc) = self.ports_config
            && let (Some(count), Some(get), Some(select)) = (pc.count, pc.get, pc.select)
        {
            for k in 0..unsafe { count(self.p) } {
                let mut cfg: clap_audio_ports_config = unsafe { std::mem::zeroed() };
                if !unsafe { get(self.p, k, &mut cfg) } {
                    continue;
                }
                let input_ok = if i > 0 { cfg.has_main_input && cfg.main_input_channel_count == n } else { !cfg.has_main_input || cfg.main_input_channel_count == n };
                if cfg.has_main_output && cfg.main_output_channel_count == n && input_ok && unsafe { select(self.p, cfg.id) } {
                    return true;
                }
            }
        }
        false
    }

    /// メインのポートのチャンネルの位置（CLAP_SURROUND_*）。サラウンドのポートで surround 拡張があるときだけ
    fn channel_map(&self, is_input: bool, n: usize) -> Option<Vec<u8>> {
        let get = self.surround?.get_channel_map?;
        if self.main_port_type(is_input).as_deref() != Some(CLAP_PORT_SURROUND) {
            return None;
        }
        let mut m = vec![0u8; n.max(32)];
        let k = unsafe { get(self.p, is_input, 0, m.as_mut_ptr(), m.len() as u32) } as usize;
        (k == n).then(|| {
            m.truncate(n);
            m
        })
    }

    pub fn get_latency(&self) -> u32 {
        self.latency.and_then(|l| l.get).map(|g| unsafe { g(self.p) }).unwrap_or(0)
    }

    pub fn save_state(&self) -> Option<Vec<u8>> {
        let save = self.state?.save?;
        let mut buf: Vec<u8> = Vec::new();
        let s = clap_ostream { ctx: &mut buf as *mut Vec<u8> as *mut c_void, write: Some(os_write) };
        unsafe { save(self.p, &s) }.then_some(buf)
    }

    pub fn load_state(&self, data: &[u8]) -> bool {
        let Some(load) = self.state.and_then(|s| s.load) else { return false };
        let mut cur = (data, 0usize);
        let s = clap_istream { ctx: &mut cur as *mut (&[u8], usize) as *mut c_void, read: Some(is_read) };
        unsafe { load(self.p, &s) }
    }

    /// 処理していないときに値を入れる（params.flush）
    pub fn flush_values(&self, events: &[clap_event_param_value]) {
        let Some(flush) = self.params.and_then(|p| p.flush) else { return };
        let list = EventList { events };
        let inp = clap_input_events { ctx: &list as *const EventList as *mut c_void, size: Some(ev_size), get: Some(ev_get) };
        let out = clap_output_events { ctx: &*self.shared as *const HostShared as *mut c_void, try_push: Some(ev_push) };
        unsafe { flush(self.p, &inp, &out) };
    }

    /// 時刻の来たタイマーを鳴らす
    pub fn run_timers(&self) {
        let Some(f) = self.timers.and_then(|t| t.on_timer) else { return };
        let now = Instant::now();
        let due: Vec<clap_id> = self.shared.timers.lock().unwrap().iter_mut().filter(|t| t.2 <= now).map(|t| { t.2 = now + t.1; t.0 }).collect();
        for id in due {
            unsafe { f(self.p, id) };
        }
    }

    /// 求められていれば on_main_thread を呼ぶ（画面のスレッドから）
    pub fn on_main_thread(&self) {
        if self.shared.callback.swap(false, Ordering::AcqRel)
            && let Some(f) = self.pl().on_main_thread
        {
            unsafe { f(self.p) };
        }
    }

    /// 前に呼んでから、状態か `keys` の値が変わったと知らせがあったか（メーターなど、ほかの値の知らせは数えない）
    pub fn take_changed(&self, keys: &[String]) -> bool {
        self.shared.watch.store(true, Ordering::Release);
        let v = std::mem::take(&mut *self.shared.out_values.lock().unwrap());
        self.shared.dirty.swap(false, Ordering::AcqRel) | v.keys().any(|id| keys.iter().any(|k| k.parse() == Ok(*id)))
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        if let Some(d) = self.pl().destroy {
            unsafe { d(self.p) };
        }
    }
}

unsafe extern "C" fn os_write(s: *const clap_ostream, buf: *const c_void, size: u64) -> i64 {
    let v = unsafe { &mut *((*s).ctx as *mut Vec<u8>) };
    v.extend_from_slice(unsafe { std::slice::from_raw_parts(buf as *const u8, size as usize) });
    size as i64
}

unsafe extern "C" fn is_read(s: *const clap_istream, buf: *mut c_void, size: u64) -> i64 {
    let cur = unsafe { &mut *((*s).ctx as *mut (&[u8], usize)) };
    let n = (cur.0.len() - cur.1).min(size as usize);
    unsafe { std::ptr::copy_nonoverlapping(cur.0.as_ptr().add(cur.1), buf as *mut u8, n) };
    cur.1 += n;
    n as i64
}

struct EventList<'a> {
    events: &'a [clap_event_param_value],
}

unsafe extern "C" fn ev_size(l: *const clap_input_events) -> u32 {
    let l = unsafe { &*((*l).ctx as *const EventList) };
    l.events.len() as u32
}

unsafe extern "C" fn ev_get(l: *const clap_input_events, i: u32) -> *const clap_event_header {
    let l = unsafe { &*((*l).ctx as *const EventList) };
    l.events.get(i as usize).map(|e| &e.header as *const clap_event_header).unwrap_or(std::ptr::null())
}

/// プラグインからの出力のイベント。画面用のインスタンスなら、変わった値を覚える（`l.ctx` は `HostShared`）
pub(crate) unsafe extern "C" fn ev_push(l: *const clap_output_events, e: *const clap_event_header) -> bool {
    let (Some(l), Some(h)) = (unsafe { l.as_ref() }, unsafe { e.as_ref() }) else { return false };
    if let Some(s) = unsafe { (l.ctx as *const HostShared).as_ref() }
        && s.watch.load(Ordering::Acquire)
        && h.space_id == CLAP_CORE_EVENT_SPACE_ID
        && h.ty == CLAP_EVENT_PARAM_VALUE
    {
        let v = unsafe { &*(e as *const clap_event_param_value) };
        s.out_values.lock().unwrap().insert(v.param_id, v.value);
    }
    if let Some(s) = unsafe { (l.ctx as *const HostShared).as_ref() }
        && s.live
        && h.space_id == CLAP_CORE_EVENT_SPACE_ID
    {
        match h.ty {
            CLAP_EVENT_PARAM_GESTURE_BEGIN => _ = s.held.fetch_add(1, Ordering::AcqRel),
            CLAP_EVENT_PARAM_GESTURE_END => {
                s.held.fetch_sub(1, Ordering::AcqRel);
                s.dirty.store(true, Ordering::Release);
            }
            _ => {}
        }
    }
    true
}

pub(crate) fn param_event(id: clap_id, value: f64) -> clap_event_param_value {
    clap_event_param_value {
        header: clap_event_header { size: std::mem::size_of::<clap_event_param_value>() as u32, time: 0, space_id: CLAP_CORE_EVENT_SPACE_ID, ty: CLAP_EVENT_PARAM_VALUE, flags: 0 },
        param_id: id,
        cookie: std::ptr::null_mut(),
        note_id: -1,
        port_index: -1,
        channel: -1,
        key: -1,
        value,
    }
}

/// DLL の中のプラグインを調べる
pub fn inspect(path: &Path) -> Result<Vec<PluginInfo>> {
    let e = module(path)?;
    let f = unsafe { &*e.1 };
    let n = f.get_plugin_count.map(|c| unsafe { c(e.1) }).unwrap_or(0);
    let mut out = Vec::new();
    for i in 0..n {
        let Some(d) = f.get_plugin_descriptor.map(|g| unsafe { g(e.1, i) }).filter(|d| !d.is_null()) else { continue };
        let d = unsafe { &*d };
        let s = |p: *const c_char| unsafe { crate::ltv_abi::cstr(p) };
        let id = s(d.id);
        let mut features = Vec::new();
        if !d.features.is_null() {
            let mut k = 0;
            loop {
                let p = unsafe { *d.features.add(k) };
                if p.is_null() {
                    break;
                }
                features.push(s(p));
                k += 1;
            }
        }
        // ARA2 専用のものは、ふつうのエフェクトとしては動かない
        let only = features.iter().any(|f| f == "ara:required");
        let kind = if only {
            Kind::Other
        } else if features.iter().any(|f| f == "instrument") {
            Kind::Instrument
        } else if features.iter().any(|f| f == "audio-effect" || f == "analyzer") {
            Kind::AudioEffect
        } else {
            Kind::Other
        };
        let mut info = PluginInfo {
            id: format!("clap:{id}"),
            format: Format::Clap,
            kind,
            name: s(d.name),
            vendor: s(d.vendor),
            version: s(d.version),
            description: s(d.description),
            path: path.to_path_buf(),
            bundle: path.to_path_buf(),
            params: Vec::new(),
            has_gui: false,
            channels: (0, 0),
            latency: 0,
            ara: false,
            details: vec![(nt!("機能").into(), features.join(", ")), (nt!("CLAP の版").into(), format!("{}.{}.{}", d.clap_version.major, d.clap_version.minor, d.clap_version.revision))],
            file_params: Vec::new(), language: String::new(), translations: Default::default(),
        };
        match Instance::new(path, &id) {
            Ok(inst) => {
                info.params = inst.param_infos().into_iter().map(|(_, p)| p).collect();
                info.channels = inst.main_channels();
                info.ara = crate::live::ara::Factory::clap(&inst).is_some();
                info.has_gui = inst.gui.and_then(|g| g.is_api_supported).is_some_and(|f| unsafe { f(inst.p, CLAP_WINDOW_API_WIN32.as_ptr() as *const c_char, false) });
                if let Some(act) = inst.pl().activate
                    && unsafe { act(inst.p, 48000.0, 1, 4096) }
                {
                    info.latency = inst.get_latency();
                    if let Some(de) = inst.pl().deactivate {
                        unsafe { de(inst.p) };
                    }
                }
                if info.kind == Kind::Other && !only && info.channels.0 > 0 && info.channels.1 > 0 {
                    info.kind = Kind::AudioEffect;
                }
            }
            Err(e) => info.details.push((nt!("エラー").into(), e)),
        }
        out.push(info);
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// 音声のエフェクト
// ---------------------------------------------------------------------------

pub struct ClapAudio {
    inst: Instance,
    ids: HashMap<String, clap_id>,
    /// 送った値と、送る前の値（設定からなくなったら戻す）
    sent: HashMap<clap_id, (f64, Option<f64>)>,
    /// 入力・出力のポートごとのチャンネル数。処理には、プラグインの言ったとおりの数を渡す（使わない分は無音・捨てる）
    in_ports: Vec<usize>,
    out_ports: Vec<usize>,
    /// 使わない入力に渡す無音・使わない出力の受け皿（チャンネルごと）
    spare: Vec<Vec<f32>>,
    ch: (usize, usize),
    max_block: usize,
    rate: u32,
    processing: bool,
    /// 有効になっている（activate が成功した）。なっていなければ処理は呼ばず、音はそのまま通す
    active: bool,
    latency: u32,
    ins: Vec<Vec<f32>>,
    outs: Vec<Vec<f32>>,
    steady: i64,
    /// プラグインの c 本目に当たるミックスのチャンネル（入力・出力。空なら同じ番号）
    in_map: Vec<usize>,
    out_map: Vec<usize>,
}

/// ミックスの並び（`AudioLayout`。ffmpeg の並び）の各チャンネルの CLAP の位置（CLAP_SURROUND_*）。モノラル・ステレオは None
pub fn surround_map(layout: lemonteavideo_core::AudioLayout) -> Option<Vec<u8>> {
    use lemonteavideo_core::AudioLayout as A;
    const FL: u8 = CLAP_SURROUND_FL;
    const FR: u8 = CLAP_SURROUND_FR;
    const FC: u8 = CLAP_SURROUND_FC;
    const LFE: u8 = CLAP_SURROUND_LFE;
    const BL: u8 = CLAP_SURROUND_BL;
    const BR: u8 = CLAP_SURROUND_BR;
    const BC: u8 = CLAP_SURROUND_BC;
    const SL: u8 = CLAP_SURROUND_SL;
    const SR: u8 = CLAP_SURROUND_SR;
    Some(match layout {
        A::Mono | A::Stereo => return None,
        A::L2_1 => vec![FL, FR, LFE],
        A::L3_0 => vec![FL, FR, FC],
        A::Quad => vec![FL, FR, BL, BR],
        A::L5_0 => vec![FL, FR, FC, BL, BR],
        A::L5_1 => vec![FL, FR, FC, LFE, BL, BR],
        A::L6_1 => vec![FL, FR, FC, LFE, BC, SL, SR],
        A::L7_1 => vec![FL, FR, FC, LFE, BL, BR, SL, SR],
    })
}

/// プラグインのチャンネルの位置の並び → プラグインの c 本目に当たるミックスのチャンネル（ミックスと同じ位置の組でなければ None）
fn to_mix(plugin: &[u8], mix: &[u8]) -> Option<Vec<usize>> {
    let m: Vec<usize> = plugin.iter().map(|p| mix.iter().position(|x| x == p)).collect::<Option<_>>()?;
    let mut u = m.clone();
    u.sort_unstable();
    u.dedup();
    (u.len() == mix.len()).then_some(m)
}

/// 画面用のインスタンスで 1 回に回す無音の長さ
pub(crate) const IDLE_BLOCK: usize = 512;

impl ClapAudio {
    pub(crate) fn instance(&self) -> &Instance {
        &self.inst
    }

    /// 画面用: 求められた呼び出しに応え、無音を処理する（画面で変えた値を、処理のときに受け取って知らせる作りのものがある）
    pub(crate) fn idle(&mut self, values: &BTreeMap<String, f64>) {
        self.inst.on_main_thread();
        let mut buf = [0f32; IDLE_BLOCK * 2];
        self.process(&mut buf, 2, values);
    }

    /// `layout` はミックスの並び。3ch 以上なら、メインのポートをその並びにするよう頼み（configurable-audio-ports・audio-ports-config）、
    /// メインのポートが同じ数になれば全部を渡す。surround 拡張でチャンネルの位置が分かれば、ミックスの並びとの違いを並べ替える
    /// （分からなければミックスと同じ L R C LFE 後ろ 横 の順として渡す）。ほかはステレオまで
    pub fn new(path: &Path, id: &str, rate: u32, max_block: usize, layout: lemonteavideo_core::AudioLayout) -> Result<ClapAudio> {
        let inst = Instance::new(path, id)?;
        let want = layout.channels();
        let mix = surround_map(layout);
        if let Some(m) = &mix {
            inst.configure_surround(m);
        }
        let ids = inst.param_infos().into_iter().map(|(i, p)| (p.key, i)).collect();
        let (i, o) = inst.main_channels();
        if o == 0 {
            return Err(tr!("出力のないプラグインは使えません").into());
        }
        let act = inst.pl().activate.ok_or(tr!("activate がありません"))?;
        if !unsafe { act(inst.p, rate as f64, 1, max_block as u32) } {
            return Err(tr!("プラグインを有効にできませんでした (activate)").into());
        }
        let latency = inst.get_latency();
        // 有効にしている間に「遅れが変わった」と知らせるものがある。もう読んだので、作り直しの求めとして扱わない
        inst.shared.restart.store(false, Ordering::Release);
        let (in_ports, out_ports) = (inst.port_channels(true), inst.port_channels(false));
        let full = want > 2 && o as usize == want && (i as usize == want || i == 0);
        let ch = if full { (i as usize, want) } else { (i.min(2) as usize, o.min(2) as usize) };
        let (mut in_map, mut out_map) = (Vec::new(), Vec::new());
        if full && let Some(m) = &mix {
            if let Some(v) = inst.channel_map(false, want).and_then(|p| to_mix(&p, m)) {
                out_map = v;
            }
            if i > 0
                && let Some(v) = inst.channel_map(true, want).and_then(|p| to_mix(&p, m))
            {
                in_map = v;
            }
        }
        Ok(ClapAudio { inst, ids, sent: HashMap::new(), in_ports, out_ports, spare: Vec::new(), ch, max_block, rate, processing: false, active: true, latency, ins: vec![Vec::new(); ch.0.max(1)], outs: vec![vec![0.0; max_block]; ch.1], steady: 0, in_map, out_map })
    }

    /// 止めて有効にし直し、遅れを読み直す（状態を入れたあと・プラグインが作り直しを求めたとき（latency.changed・request_restart）。
    /// 状態や値で遅れが変わるプラグイン）
    fn restart(&mut self) {
        let pl = self.inst.pl();
        if self.processing
            && let Some(s) = pl.stop_processing
        {
            unsafe { s(self.inst.p) };
        }
        self.processing = false;
        if self.active
            && let Some(d) = pl.deactivate
        {
            unsafe { d(self.inst.p) };
        }
        self.active = pl.activate.is_some_and(|a| unsafe { a(self.inst.p, self.rate as f64, 1, self.max_block as u32) });
        self.latency = self.inst.get_latency();
        (self.in_ports, self.out_ports) = (self.inst.port_channels(true), self.inst.port_channels(false));
        // 印は読み直した後で消す（有効にしている間に「遅れが変わった」と知らせるものを、毎回作り直さない）
        self.inst.shared.restart.store(false, Ordering::Release);
    }

    fn changes(&mut self, values: &BTreeMap<String, f64>) -> Vec<clap_event_param_value> {
        let mut ev = Vec::new();
        for (k, v) in values {
            if let Some(&id) = self.ids.get(k)
                && self.sent.get(&id).map(|x| x.0) != Some(*v)
            {
                let base = self.sent.get(&id).map(|x| x.1).unwrap_or_else(|| self.inst.get_value(id));
                self.sent.insert(id, (*v, base));
                ev.push(param_event(id, *v));
            }
        }
        // 設定からなくなった値（元に戻すなど）は、送る前の値に戻す
        if self.sent.len() > values.len() || self.sent.keys().any(|id| !values.contains_key(&id.to_string())) {
            self.sent.retain(|id, (_, base)| {
                let keep = values.contains_key(&id.to_string());
                if !keep && let Some(b) = base {
                    ev.push(param_event(*id, *b));
                }
                keep
            });
        }
        ev
    }
}

impl Drop for ClapAudio {
    fn drop(&mut self) {
        let pl = self.inst.pl();
        if self.processing
            && let Some(s) = pl.stop_processing
        {
            unsafe { s(self.inst.p) };
        }
        if self.active
            && let Some(d) = pl.deactivate
        {
            unsafe { d(self.inst.p) };
        }
    }
}

impl AudioEffect for ClapAudio {
    fn latency(&self) -> u32 {
        self.latency
    }

    fn channels(&self) -> usize {
        // モノラルのプラグインは 2ch 目にも同じ音を書く（`interleave`）
        if self.ch.1 == 1 { 2 } else { self.ch.1 }
    }

    fn reset(&mut self) {
        if let Some(r) = self.inst.pl().reset {
            unsafe { r(self.inst.p) };
        }
    }

    fn process(&mut self, buf: &mut [f32], channels: usize, values: &BTreeMap<String, f64>) {
        let Some(process) = self.inst.pl().process else { return };
        if self.inst.shared.restart.load(Ordering::Acquire) {
            self.restart();
        }
        if !self.active {
            return;
        }
        if !self.processing {
            self.processing = self.inst.pl().start_processing.is_none_or(|s| unsafe { s(self.inst.p) });
            if !self.processing {
                return;
            }
        }
        let mut events = self.changes(values);
        let frames_all = buf.len() / channels.max(1);
        let mut done = 0;
        while done < frames_all {
            let n = (frames_all - done).min(self.max_block);
            let part = &mut buf[done * channels..(done + n) * channels];
            crate::deinterleave(part, channels, self.ch.0, n, &mut self.ins, &self.in_map);
            for o in self.outs.iter_mut() {
                o.resize(n, 0.0);
            }
            // プラグインの言ったポートとチャンネルの数だけ渡す。メインの先頭の `ch` 本のほかは、無音・受け皿
            let extra = self.in_ports.iter().chain(&self.out_ports).sum::<usize>();
            self.spare.resize_with(extra, Vec::new);
            for s in self.spare.iter_mut() {
                s.clear();
                s.resize(n, 0.0);
            }
            let mut spare = self.spare.iter_mut().map(|v| v.as_mut_ptr());
            let mut pointers = |ports: &[usize], main: &mut [Vec<f32>], used: usize| -> Vec<Vec<*mut f32>> {
                ports.iter().enumerate().map(|(p, &c)| (0..c).map(|k| if p == 0 && k < used { main[k].as_mut_ptr() } else { spare.next().unwrap() }).collect()).collect()
            };
            let mut in_ptrs = pointers(&self.in_ports, &mut self.ins, self.ch.0);
            let mut out_ptrs = pointers(&self.out_ports, &mut self.outs, self.ch.1);
            let buffers = |v: &mut [Vec<*mut f32>]| -> Vec<clap_audio_buffer> { v.iter_mut().map(|p| clap_audio_buffer { data32: p.as_mut_ptr(), data64: std::ptr::null_mut(), channel_count: p.len() as u32, latency: 0, constant_mask: 0 }).collect() };
            let inb = buffers(&mut in_ptrs);
            let mut outb = buffers(&mut out_ptrs);
            let list = EventList { events: &events };
            let inp = clap_input_events { ctx: &list as *const EventList as *mut c_void, size: Some(ev_size), get: Some(ev_get) };
            let out = clap_output_events { ctx: &*self.inst.shared as *const HostShared as *mut c_void, try_push: Some(ev_push) };
            let pr = clap_process {
                steady_time: self.steady,
                frames_count: n as u32,
                transport: std::ptr::null(),
                audio_inputs: inb.as_ptr(),
                audio_outputs: outb.as_mut_ptr(),
                audio_inputs_count: inb.len() as u32,
                audio_outputs_count: outb.len() as u32,
                in_events: &inp,
                out_events: &out,
            };
            let st = unsafe { process(self.inst.p, &pr) };
            self.steady += n as i64;
            if st != CLAP_PROCESS_ERROR {
                crate::interleave(&self.outs, self.ch.1, part, channels, n, &self.out_map);
            }
            events.clear();
            done += n;
        }
        // 値を変えて遅れが変わった（作り直しを求めた）ら、次に鳴らす前に読み直す（ミキサーは遅れの変化を見て初期化し直す）
        if self.inst.shared.restart.load(Ordering::Acquire) {
            self.restart();
        }
    }

    fn save_state(&mut self) -> Option<Vec<u8>> {
        self.inst.save_state()
    }

    fn load_state(&mut self, data: &[u8]) -> bool {
        let ok = self.inst.load_state(data);
        self.sent.clear();
        // 状態で遅れが変わることがある（先読みの長さ・線形位相など）
        self.restart();
        ok
    }

    fn values(&mut self) -> BTreeMap<String, f64> {
        self.ids.iter().filter_map(|(k, &id)| Some((k.clone(), self.inst.get_value(id)?))).collect()
    }
}
