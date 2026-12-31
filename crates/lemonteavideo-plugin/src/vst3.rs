//! VST3 のホスト（音声のエフェクト）: 読み込み・調べる・処理（値・状態・遅れ）。プラグインの画面は `crate::window`
//!
//! - 値は正規化した値（0〜1）。変わった値だけ、処理の入力の値の変化（IParameterChanges）と controller の両方に送る
//! - 状態は component の状態と controller の状態をつなげて保存する（`[component の長さ u32 LE][component][controller]`）
//! - component と controller が別のクラスなら、controller を作って IConnectionPoint でつなぐ（メッセージはホストが作る: IMessage・IAttributeList）
//! - 入出力はメインのバスの 32 ビット float。ステレオかモノラル

use crate::dll::Library;
use crate::vst3_abi::*;
use crate::{AudioEffect, Format, Kind, ParamInfo, ParamKind, PluginInfo, Result};
use std::collections::{BTreeMap, HashMap};
use std::ffi::{CString, c_char, c_void};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy)]
struct Factory(*mut c_void);
unsafe impl Send for Factory {}
unsafe impl Sync for Factory {}

static MODULES: Mutex<Option<HashMap<PathBuf, (Arc<Library>, Factory)>>> = Mutex::new(None);

/// `.vst3` の場所から読み込む DLL の場所（フォルダの形なら、中の、この OS のもの）
pub fn dll_path(p: &Path) -> PathBuf {
    crate::dll::binary(p)
}

/// 読み込んだあとの、最初の 1 回の初期化（OS ごとに、呼ぶ関数が決まっている）
#[cfg(windows)]
fn enter(lib: &Library, _path: &Path) -> bool {
    let Some(init) = lib.sym("InitDll") else { return true };
    let f: unsafe extern "system" fn() -> bool = unsafe { std::mem::transmute(init) };
    unsafe { f() }
}

/// Linux は、読み込んだときの番号を渡す
#[cfg(target_os = "linux")]
fn enter(lib: &Library, _path: &Path) -> bool {
    let Some(init) = lib.sym("ModuleEntry") else { return true };
    let f: unsafe extern "C" fn(*mut c_void) -> bool = unsafe { std::mem::transmute(init) };
    unsafe { f(lib.handle()) }
}

/// macOS は、バンドル（`名前.vst3` のフォルダ）を CFBundle にして渡す。渡したものは、ずっと持っておく
#[cfg(target_os = "macos")]
fn enter(lib: &Library, path: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFURLCreateFromFileSystemRepresentation(allocator: *const c_void, path: *const u8, len: isize, is_dir: u8) -> *const c_void;
        fn CFBundleCreate(allocator: *const c_void, url: *const c_void) -> *mut c_void;
        fn CFRelease(p: *const c_void);
    }
    let Some(init) = lib.sym("bundleEntry") else { return true };
    // `path` は `名前.vst3/Contents/MacOS/名前`
    let Some(dir) = path.ancestors().nth(3).filter(|d| d.extension().is_some()) else { return false };
    let b = dir.as_os_str().as_bytes();
    // SAFETY: b は渡した長さまで読める。作った URL は、使い終わったら返す
    unsafe {
        let url = CFURLCreateFromFileSystemRepresentation(std::ptr::null(), b.as_ptr(), b.len() as isize, 1);
        if url.is_null() {
            return false;
        }
        let bundle = CFBundleCreate(std::ptr::null(), url);
        CFRelease(url);
        let f: unsafe extern "C" fn(*mut c_void) -> bool = std::mem::transmute(init);
        !bundle.is_null() && f(bundle)
    }
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn enter(_lib: &Library, _path: &Path) -> bool {
    true
}

/// 試験用: DLL を使わずに、プラグインの一覧（`GetPluginFactory` の返すもの）を登録する（`path` は見かけの場所）
///
/// # Safety
/// `factory` は、終わりまで生きている IPluginFactory
pub unsafe fn register_factory(path: &Path, factory: *mut c_void) {
    MODULES.lock().unwrap().get_or_insert_with(HashMap::new).insert(path.to_path_buf(), (Arc::new(Library::fake(path)), Factory(factory)));
}

fn module(path: &Path) -> Result<Factory> {
    let path = dll_path(path);
    if let Some((_, f)) = MODULES.lock().unwrap().get_or_insert_with(HashMap::new).get(&path) {
        return Ok(*f);
    }
    let lib = Library::load(&path)?;
    if !enter(&lib, &path) {
        return Err(tr!("プラグインの初期化 (InitDll) に失敗しました").into());
    }
    let sym = lib.sym("GetPluginFactory").ok_or(tr!("GetPluginFactory がありません (VST3 プラグインではない)"))?;
    let get: unsafe extern "system" fn() -> *mut c_void = unsafe { std::mem::transmute(sym) };
    let f = unsafe { get() };
    if f.is_null() {
        return Err(tr!("プラグインの一覧 (factory) を取れませんでした").into());
    }
    // ホストの情報を渡せる版なら渡す
    let mut f3: *mut c_void = std::ptr::null_mut();
    if unsafe { (vtbl::<FUnknownVtbl>(f).queryInterface)(f, &IID_IPluginFactory3, &mut f3) } == kResultOk && !f3.is_null() {
        unsafe {
            (vtbl::<IPluginFactory3Vtbl>(f3).setHostContext)(f3, host_app());
            (vtbl::<FUnknownVtbl>(f3).release)(f3);
        }
    }
    MODULES.lock().unwrap().get_or_insert_with(HashMap::new).insert(path, (lib, Factory(f)));
    Ok(Factory(f))
}

// ---------------------------------------------------------------------------
// ホストの側の COM の形のオブジェクト
// ---------------------------------------------------------------------------

/// ホストが作るオブジェクトの共通の頭（仮想関数表と参照の数）
#[repr(C)]
pub(crate) struct Obj<V: 'static, T> {
    vtbl: &'static V,
    refs: AtomicU32,
    /// 参照が 0 になったら解放する（プラグインに渡して持ってもらうもの）
    owned_by_plugin: bool,
    data: T,
}

impl<V: 'static, T> Obj<V, T> {
    fn boxed(vtbl: &'static V, data: T, owned_by_plugin: bool) -> *mut Obj<V, T> {
        Box::into_raw(Box::new(Obj { vtbl, refs: AtomicU32::new(1), owned_by_plugin, data }))
    }
}

unsafe fn add_ref<V: 'static, T>(this: *mut c_void) -> u32 {
    let o = unsafe { &*(this as *mut Obj<V, T>) };
    o.refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe fn release<V: 'static, T>(this: *mut c_void) -> u32 {
    let o = unsafe { &*(this as *mut Obj<V, T>) };
    let n = o.refs.fetch_sub(1, Ordering::AcqRel).saturating_sub(1);
    if n == 0 && o.owned_by_plugin {
        drop(unsafe { Box::from_raw(this as *mut Obj<V, T>) });
    }
    n
}

unsafe fn qi(this: *mut c_void, iid: *const TUID, obj: *mut *mut c_void, mine: &[&TUID], add: unsafe fn(*mut c_void) -> u32) -> tresult {
    let want = unsafe { &*iid };
    if *want == IID_FUnknown || mine.iter().any(|m| *m == want) {
        unsafe {
            *obj = this;
            add(this);
        }
        kResultOk
    } else {
        unsafe { *obj = std::ptr::null_mut() };
        kNoInterface
    }
}

// --- IHostApplication ---

type HostApp = Obj<IHostApplicationVtbl, ()>;

unsafe extern "system" fn ha_qi(this: *mut c_void, iid: *const TUID, obj: *mut *mut c_void) -> tresult {
    unsafe { qi(this, iid, obj, &[&IID_IHostApplication], add_ref::<IHostApplicationVtbl, ()>) }
}
unsafe extern "system" fn ha_add(_this: *mut c_void) -> u32 {
    1
}
unsafe extern "system" fn ha_release(_this: *mut c_void) -> u32 {
    1
}
unsafe extern "system" fn ha_name(_this: *mut c_void, name: *mut u16) -> tresult {
    let s: Vec<u16> = crate::app_name().encode_utf16().take(127).chain(Some(0)).collect();
    unsafe { std::ptr::copy_nonoverlapping(s.as_ptr(), name, s.len()) };
    kResultOk
}
unsafe extern "system" fn ha_create(_this: *mut c_void, cid: *const TUID, iid: *const TUID, obj: *mut *mut c_void) -> tresult {
    let (c, i) = unsafe { (&*cid, &*iid) };
    if *c == IID_IMessage && *i == IID_IMessage {
        unsafe { *obj = new_message() };
        kResultOk
    } else if *c == IID_IAttributeList && *i == IID_IAttributeList {
        unsafe { *obj = new_attrs() };
        kResultOk
    } else {
        unsafe { *obj = std::ptr::null_mut() };
        kNoInterface
    }
}

static HA_VTBL: IHostApplicationVtbl = IHostApplicationVtbl { base: FUnknownVtbl { queryInterface: ha_qi, addRef: ha_add, release: ha_release }, getName: ha_name, createInstance: ha_create };

struct HostAppPtr(*mut HostApp);
unsafe impl Send for HostAppPtr {}
unsafe impl Sync for HostAppPtr {}
static HOST_APP: std::sync::LazyLock<HostAppPtr> = std::sync::LazyLock::new(|| HostAppPtr(Obj::boxed(&HA_VTBL, (), false)));

fn host_app() -> *mut c_void {
    HOST_APP.0 as *mut c_void
}

// --- IAttributeList / IMessage ---

#[derive(Default)]
struct Attrs {
    ints: HashMap<String, i64>,
    floats: HashMap<String, f64>,
    strings: HashMap<String, Vec<u16>>,
    bins: HashMap<String, Vec<u8>>,
}
type AttrObj = Obj<IAttributeListVtbl, Mutex<Attrs>>;

fn key(id: *const c_char) -> String {
    unsafe { crate::ltv_abi::cstr(id) }
}
fn attrs<'a>(this: *mut c_void) -> std::sync::MutexGuard<'a, Attrs> {
    unsafe { &*(this as *mut AttrObj) }.data.lock().unwrap()
}
unsafe extern "system" fn al_qi(this: *mut c_void, iid: *const TUID, obj: *mut *mut c_void) -> tresult {
    unsafe { qi(this, iid, obj, &[&IID_IAttributeList], add_ref::<IAttributeListVtbl, Mutex<Attrs>>) }
}
unsafe extern "system" fn al_add(this: *mut c_void) -> u32 {
    unsafe { add_ref::<IAttributeListVtbl, Mutex<Attrs>>(this) }
}
unsafe extern "system" fn al_release(this: *mut c_void) -> u32 {
    unsafe { release::<IAttributeListVtbl, Mutex<Attrs>>(this) }
}
unsafe extern "system" fn al_set_int(this: *mut c_void, id: *const c_char, v: i64) -> tresult {
    attrs(this).ints.insert(key(id), v);
    kResultOk
}
unsafe extern "system" fn al_get_int(this: *mut c_void, id: *const c_char, v: *mut i64) -> tresult {
    match attrs(this).ints.get(&key(id)) {
        Some(x) => {
            unsafe { *v = *x };
            kResultOk
        }
        None => kResultFalse,
    }
}
unsafe extern "system" fn al_set_float(this: *mut c_void, id: *const c_char, v: f64) -> tresult {
    attrs(this).floats.insert(key(id), v);
    kResultOk
}
unsafe extern "system" fn al_get_float(this: *mut c_void, id: *const c_char, v: *mut f64) -> tresult {
    match attrs(this).floats.get(&key(id)) {
        Some(x) => {
            unsafe { *v = *x };
            kResultOk
        }
        None => kResultFalse,
    }
}
unsafe extern "system" fn al_set_string(this: *mut c_void, id: *const c_char, s: *const u16) -> tresult {
    let mut v = Vec::new();
    let mut i = 0;
    while unsafe { *s.add(i) } != 0 {
        v.push(unsafe { *s.add(i) });
        i += 1;
    }
    attrs(this).strings.insert(key(id), v);
    kResultOk
}
unsafe extern "system" fn al_get_string(this: *mut c_void, id: *const c_char, s: *mut u16, size: u32) -> tresult {
    let a = attrs(this);
    let Some(v) = a.strings.get(&key(id)) else { return kResultFalse };
    let cap = (size as usize / 2).saturating_sub(1);
    let n = v.len().min(cap);
    unsafe {
        std::ptr::copy_nonoverlapping(v.as_ptr(), s, n);
        *s.add(n) = 0;
    }
    kResultOk
}
unsafe extern "system" fn al_set_bin(this: *mut c_void, id: *const c_char, d: *const c_void, size: u32) -> tresult {
    let v = unsafe { std::slice::from_raw_parts(d as *const u8, size as usize) }.to_vec();
    attrs(this).bins.insert(key(id), v);
    kResultOk
}
unsafe extern "system" fn al_get_bin(this: *mut c_void, id: *const c_char, d: *mut *const c_void, size: *mut u32) -> tresult {
    let a = attrs(this);
    let Some(v) = a.bins.get(&key(id)) else { return kResultFalse };
    // 中身はオブジェクトが生きているあいだ有効（HashMap の Vec の中身は動かない）
    unsafe {
        *d = v.as_ptr() as *const c_void;
        *size = v.len() as u32;
    }
    kResultOk
}
static AL_VTBL: IAttributeListVtbl = IAttributeListVtbl {
    base: FUnknownVtbl { queryInterface: al_qi, addRef: al_add, release: al_release },
    setInt: al_set_int,
    getInt: al_get_int,
    setFloat: al_set_float,
    getFloat: al_get_float,
    setString: al_set_string,
    getString: al_get_string,
    setBinary: al_set_bin,
    getBinary: al_get_bin,
};

fn new_attrs() -> *mut c_void {
    Obj::boxed(&AL_VTBL, Mutex::new(Attrs::default()), true) as *mut c_void
}

struct Msg {
    id: Mutex<CString>,
    attrs: *mut c_void,
}
type MsgObj = Obj<IMessageVtbl, Msg>;

unsafe extern "system" fn m_qi(this: *mut c_void, iid: *const TUID, obj: *mut *mut c_void) -> tresult {
    unsafe { qi(this, iid, obj, &[&IID_IMessage], add_ref::<IMessageVtbl, Msg>) }
}
unsafe extern "system" fn m_add(this: *mut c_void) -> u32 {
    unsafe { add_ref::<IMessageVtbl, Msg>(this) }
}
unsafe extern "system" fn m_release(this: *mut c_void) -> u32 {
    let o = unsafe { &*(this as *mut MsgObj) };
    let a = o.data.attrs;
    let n = unsafe { release::<IMessageVtbl, Msg>(this) };
    if n == 0 {
        unsafe { al_release(a) };
    }
    n
}
unsafe extern "system" fn m_get_id(this: *mut c_void) -> *const c_char {
    let o = unsafe { &*(this as *mut MsgObj) };
    o.data.id.lock().unwrap().as_ptr()
}
unsafe extern "system" fn m_set_id(this: *mut c_void, id: *const c_char) {
    let o = unsafe { &*(this as *mut MsgObj) };
    *o.data.id.lock().unwrap() = CString::new(key(id)).unwrap_or_default();
}
unsafe extern "system" fn m_attrs(this: *mut c_void) -> *mut c_void {
    unsafe { &*(this as *mut MsgObj) }.data.attrs
}
static M_VTBL: IMessageVtbl = IMessageVtbl { base: FUnknownVtbl { queryInterface: m_qi, addRef: m_add, release: m_release }, getMessageID: m_get_id, setMessageID: m_set_id, getAttributes: m_attrs };

fn new_message() -> *mut c_void {
    Obj::boxed(&M_VTBL, Msg { id: Mutex::new(CString::default()), attrs: new_attrs() }, true) as *mut c_void
}

// --- IBStream ---

struct StreamData {
    data: Vec<u8>,
    pos: usize,
}
type StreamObj = Obj<IBStreamVtbl, StreamData>;

fn sd<'a>(this: *mut c_void) -> &'a mut StreamData {
    unsafe { &mut (*(this as *mut StreamObj)).data }
}
unsafe extern "system" fn s_qi(this: *mut c_void, iid: *const TUID, obj: *mut *mut c_void) -> tresult {
    unsafe { qi(this, iid, obj, &[&IID_IBStream], add_ref::<IBStreamVtbl, StreamData>) }
}
unsafe extern "system" fn s_add(this: *mut c_void) -> u32 {
    unsafe { add_ref::<IBStreamVtbl, StreamData>(this) }
}
unsafe extern "system" fn s_release(this: *mut c_void) -> u32 {
    unsafe { release::<IBStreamVtbl, StreamData>(this) }
}
unsafe extern "system" fn s_read(this: *mut c_void, buf: *mut c_void, n: i32, read: *mut i32) -> tresult {
    let s = sd(this);
    let k = (s.data.len() - s.pos.min(s.data.len())).min(n.max(0) as usize);
    unsafe { std::ptr::copy_nonoverlapping(s.data.as_ptr().add(s.pos), buf as *mut u8, k) };
    s.pos += k;
    if !read.is_null() {
        unsafe { *read = k as i32 };
    }
    kResultOk
}
unsafe extern "system" fn s_write(this: *mut c_void, buf: *mut c_void, n: i32, written: *mut i32) -> tresult {
    let s = sd(this);
    let n = n.max(0) as usize;
    let src = unsafe { std::slice::from_raw_parts(buf as *const u8, n) };
    if s.pos + n > s.data.len() {
        s.data.resize(s.pos + n, 0);
    }
    s.data[s.pos..s.pos + n].copy_from_slice(src);
    s.pos += n;
    if !written.is_null() {
        unsafe { *written = n as i32 };
    }
    kResultOk
}
unsafe extern "system" fn s_seek(this: *mut c_void, pos: i64, mode: i32, result: *mut i64) -> tresult {
    let s = sd(this);
    let base = match mode {
        1 => s.pos as i64,
        2 => s.data.len() as i64,
        _ => 0,
    };
    s.pos = (base + pos).clamp(0, s.data.len() as i64) as usize;
    if !result.is_null() {
        unsafe { *result = s.pos as i64 };
    }
    kResultOk
}
unsafe extern "system" fn s_tell(this: *mut c_void, pos: *mut i64) -> tresult {
    if !pos.is_null() {
        unsafe { *pos = sd(this).pos as i64 };
    }
    kResultOk
}
static S_VTBL: IBStreamVtbl = IBStreamVtbl { base: FUnknownVtbl { queryInterface: s_qi, addRef: s_add, release: s_release }, read: s_read, write: s_write, seek: s_seek, tell: s_tell };

/// ホストが持つストリーム（落とすと解放）
pub(crate) struct Stream(*mut StreamObj);
impl Stream {
    pub fn new(data: Vec<u8>) -> Stream {
        Stream(Obj::boxed(&S_VTBL, StreamData { data, pos: 0 }, false))
    }
    pub fn ptr(&self) -> *mut c_void {
        self.0 as *mut c_void
    }
    pub fn rewind(&self) {
        sd(self.ptr()).pos = 0;
    }
    pub fn into_data(self) -> Vec<u8> {
        let d = std::mem::take(&mut sd(self.ptr()).data);
        d
    }
}
impl Drop for Stream {
    fn drop(&mut self) {
        drop(unsafe { Box::from_raw(self.0) });
    }
}

// --- IComponentHandler（画面で値を変えたときに知らせてもらう） ---

#[derive(Default)]
pub(crate) struct Edits {
    /// 変わった値（正規化）
    pub changed: HashMap<ParamID, f64>,
    /// 値がまとめて変わった（画面でプリセットを選んだなど。kParamValuesChanged）
    pub values: bool,
    pub restart: bool,
    /// 音声編集の実体（`crate::live`）: 変えた値を、順番のまま処理にも渡す
    pub live: bool,
    pub queue: Vec<(ParamID, f64)>,
    /// 値のほかの状態が変わった（setDirty）
    pub dirty: bool,
    /// 画面でつかんでいるつまみの数
    pub held: i32,
    /// コントロールチェンジの割り当てが変わった
    pub midi: bool,
    /// 画面を開くよう求めた
    pub open: bool,
}

/// プラグインから知らせを受ける物。`second` は、同じ知らせを受ける別の口（IComponentHandler2）
pub(crate) struct Handler {
    pub edits: Mutex<Edits>,
    second: *mut Handler2Obj,
}
pub(crate) type HandlerObj = Obj<IComponentHandlerVtbl, Handler>;
type Handler2Obj = Obj<IComponentHandler2Vtbl, *mut HandlerObj>;

fn edits<'a>(this: *mut c_void) -> std::sync::MutexGuard<'a, Edits> {
    unsafe { &*(this as *mut HandlerObj) }.data.edits.lock().unwrap()
}

unsafe extern "system" fn ch_qi(this: *mut c_void, iid: *const TUID, obj: *mut *mut c_void) -> tresult {
    if unsafe { *iid } == IID_IComponentHandler2 {
        let second = unsafe { &*(this as *mut HandlerObj) }.data.second as *mut c_void;
        unsafe {
            add_ref::<IComponentHandler2Vtbl, *mut HandlerObj>(second);
            *obj = second;
        }
        return kResultOk;
    }
    unsafe { qi(this, iid, obj, &[&IID_IComponentHandler], add_ref::<IComponentHandlerVtbl, Handler>) }
}
unsafe extern "system" fn ch_add(this: *mut c_void) -> u32 {
    unsafe { add_ref::<IComponentHandlerVtbl, Handler>(this) }
}
unsafe extern "system" fn ch_release(this: *mut c_void) -> u32 {
    unsafe { release::<IComponentHandlerVtbl, Handler>(this) }
}
unsafe extern "system" fn ch_begin(this: *mut c_void, _id: ParamID) -> tresult {
    edits(this).held += 1;
    kResultOk
}
unsafe extern "system" fn ch_end(this: *mut c_void, _id: ParamID) -> tresult {
    edits(this).held -= 1;
    kResultOk
}
unsafe extern "system" fn ch_perform(this: *mut c_void, id: ParamID, v: f64) -> tresult {
    let mut e = edits(this);
    e.changed.insert(id, v);
    if e.live {
        e.queue.push((id, v));
    }
    kResultOk
}
unsafe extern "system" fn ch_restart(this: *mut c_void, flags: i32) -> tresult {
    // 動かし直しが要るもの（kReloadComponent・kIoChanged・kLatencyChanged）だけ。値の名前の変化などでは止めない
    const NEEDS_RESTART: i32 = 1 | (1 << 1) | (1 << 3);
    let mut e = edits(this);
    e.values |= flags & (1 << 2) != 0;
    e.restart |= flags & NEEDS_RESTART != 0;
    e.midi |= flags & (1 << 5) != 0;
    kResultOk
}
unsafe extern "system" fn h2_qi(this: *mut c_void, iid: *const TUID, obj: *mut *mut c_void) -> tresult {
    unsafe { ch_qi((*(this as *mut Handler2Obj)).data as *mut c_void, iid, obj) }
}
unsafe extern "system" fn h2_add(this: *mut c_void) -> u32 {
    unsafe { add_ref::<IComponentHandler2Vtbl, *mut HandlerObj>(this) }
}
unsafe extern "system" fn h2_release(this: *mut c_void) -> u32 {
    unsafe { release::<IComponentHandler2Vtbl, *mut HandlerObj>(this) }
}
/// 本体の口
fn first(this: *mut c_void) -> *mut c_void {
    unsafe { &*(this as *mut Handler2Obj) }.data as *mut c_void
}
unsafe extern "system" fn h2_dirty(this: *mut c_void, on: TBool) -> tresult {
    edits(first(this)).dirty |= on != 0;
    kResultOk
}
unsafe extern "system" fn h2_open(this: *mut c_void, _name: *const c_char) -> tresult {
    edits(first(this)).open = true;
    kResultOk
}
unsafe extern "system" fn h2_start(this: *mut c_void) -> tresult {
    unsafe { ch_begin(first(this), 0) }
}
unsafe extern "system" fn h2_finish(this: *mut c_void) -> tresult {
    unsafe { ch_end(first(this), 0) }
}
static H2_VTBL: IComponentHandler2Vtbl = IComponentHandler2Vtbl { base: FUnknownVtbl { queryInterface: h2_qi, addRef: h2_add, release: h2_release }, setDirty: h2_dirty, requestOpenEditor: h2_open, startGroupEdit: h2_start, finishGroupEdit: h2_finish };
static CH_VTBL: IComponentHandlerVtbl = IComponentHandlerVtbl { base: FUnknownVtbl { queryInterface: ch_qi, addRef: ch_add, release: ch_release }, beginEdit: ch_begin, performEdit: ch_perform, endEdit: ch_end, restartComponent: ch_restart };

// --- IPlugFrame（プラグインの画面が大きさの変更を頼む） ---

/// 頼まれた画面の大きさ（幅, 高さ）を、窓 `hwnd` に反映する
pub(crate) type FrameObj = Obj<IPlugFrameVtbl, usize>;

unsafe extern "system" fn fr_qi(this: *mut c_void, iid: *const TUID, obj: *mut *mut c_void) -> tresult {
    unsafe { qi(this, iid, obj, &[&IID_IPlugFrame], add_ref::<IPlugFrameVtbl, usize>) }
}
unsafe extern "system" fn fr_add(this: *mut c_void) -> u32 {
    unsafe { add_ref::<IPlugFrameVtbl, usize>(this) }
}
unsafe extern "system" fn fr_release(this: *mut c_void) -> u32 {
    unsafe { release::<IPlugFrameVtbl, usize>(this) }
}
unsafe extern "system" fn fr_resize(this: *mut c_void, view: *mut c_void, r: *mut ViewRect) -> tresult {
    if view.is_null() || r.is_null() {
        return kResultFalse;
    }
    let hwnd = unsafe { &*(this as *mut FrameObj) }.data;
    let q = unsafe { &mut *r };
    crate::window::resize_client(hwnd, q.right - q.left, q.bottom - q.top);
    unsafe { (vtbl::<IPlugViewVtbl>(view).onSize)(view, r) }
}
static FR_VTBL: IPlugFrameVtbl = IPlugFrameVtbl { base: FUnknownVtbl { queryInterface: fr_qi, addRef: fr_add, release: fr_release }, resizeView: fr_resize };

/// 窓 `hwnd` の IPlugFrame（使い終わったら release。プラグインが持っていれば、放したときに解放する）
pub(crate) fn plug_frame(hwnd: usize) -> *mut FrameObj {
    FrameObj::boxed(&FR_VTBL, hwnd, true)
}

// --- IParameterChanges / IParamValueQueue（処理の入力の値の変化） ---

struct Queue {
    id: ParamID,
    points: Vec<(i32, f64)>,
}
type QueueObj = Obj<IParamValueQueueVtbl, Queue>;

unsafe extern "system" fn q_qi(this: *mut c_void, iid: *const TUID, obj: *mut *mut c_void) -> tresult {
    unsafe { qi(this, iid, obj, &[&IID_IParamValueQueue], add_ref::<IParamValueQueueVtbl, Queue>) }
}
unsafe extern "system" fn q_add(this: *mut c_void) -> u32 {
    unsafe { add_ref::<IParamValueQueueVtbl, Queue>(this) }
}
unsafe extern "system" fn q_release(this: *mut c_void) -> u32 {
    unsafe { release::<IParamValueQueueVtbl, Queue>(this) }
}
fn qd<'a>(this: *mut c_void) -> &'a mut Queue {
    unsafe { &mut (*(this as *mut QueueObj)).data }
}
unsafe extern "system" fn q_id(this: *mut c_void) -> ParamID {
    qd(this).id
}
unsafe extern "system" fn q_count(this: *mut c_void) -> i32 {
    qd(this).points.len() as i32
}
unsafe extern "system" fn q_get(this: *mut c_void, i: i32, off: *mut i32, v: *mut f64) -> tresult {
    match qd(this).points.get(i as usize) {
        Some(&(o, x)) => {
            unsafe {
                *off = o;
                *v = x;
            }
            kResultOk
        }
        None => kInvalidArgument,
    }
}
unsafe extern "system" fn q_addp(this: *mut c_void, off: i32, v: f64, index: *mut i32) -> tresult {
    let q = qd(this);
    q.points.push((off, v));
    if !index.is_null() {
        unsafe { *index = q.points.len() as i32 - 1 };
    }
    kResultOk
}
static Q_VTBL: IParamValueQueueVtbl = IParamValueQueueVtbl { base: FUnknownVtbl { queryInterface: q_qi, addRef: q_add, release: q_release }, getParameterId: q_id, getPointCount: q_count, getPoint: q_get, addPoint: q_addp };

struct Changes {
    queues: Vec<*mut QueueObj>,
    used: usize,
}
type ChangesObj = Obj<IParameterChangesVtbl, Changes>;

fn cd<'a>(this: *mut c_void) -> &'a mut Changes {
    unsafe { &mut (*(this as *mut ChangesObj)).data }
}
unsafe extern "system" fn pc_qi(this: *mut c_void, iid: *const TUID, obj: *mut *mut c_void) -> tresult {
    unsafe { qi(this, iid, obj, &[&IID_IParameterChanges], add_ref::<IParameterChangesVtbl, Changes>) }
}
unsafe extern "system" fn pc_add(this: *mut c_void) -> u32 {
    unsafe { add_ref::<IParameterChangesVtbl, Changes>(this) }
}
unsafe extern "system" fn pc_release(this: *mut c_void) -> u32 {
    unsafe { release::<IParameterChangesVtbl, Changes>(this) }
}
unsafe extern "system" fn pc_count(this: *mut c_void) -> i32 {
    cd(this).used as i32
}
unsafe extern "system" fn pc_get(this: *mut c_void, i: i32) -> *mut c_void {
    let c = cd(this);
    if (i as usize) < c.used { c.queues[i as usize] as *mut c_void } else { std::ptr::null_mut() }
}
unsafe extern "system" fn pc_addq(this: *mut c_void, id: *const ParamID, index: *mut i32) -> *mut c_void {
    let c = cd(this);
    let id = unsafe { *id };
    let q = changes_queue(c, id);
    if !index.is_null() {
        unsafe { *index = c.queues.iter().position(|&x| x == q).unwrap_or(0) as i32 };
    }
    q as *mut c_void
}
fn changes_queue(c: &mut Changes, id: ParamID) -> *mut QueueObj {
    if let Some(&q) = c.queues[..c.used].iter().find(|&&q| unsafe { (*q).data.id } == id) {
        return q;
    }
    if c.used == c.queues.len() {
        c.queues.push(Obj::boxed(&Q_VTBL, Queue { id, points: Vec::new() }, false));
    }
    let q = c.queues[c.used];
    unsafe {
        (*q).data.id = id;
        (*q).data.points.clear();
    }
    c.used += 1;
    q
}
static PC_VTBL: IParameterChangesVtbl = IParameterChangesVtbl { base: FUnknownVtbl { queryInterface: pc_qi, addRef: pc_add, release: pc_release }, getParameterCount: pc_count, getParameterData: pc_get, addParameterData: pc_addq };

pub(crate) struct ParamChanges(*mut ChangesObj);
unsafe impl Send for ParamChanges {}
impl ParamChanges {
    pub fn ptr(&self) -> *mut c_void {
        self.0 as *mut c_void
    }
    /// 時刻 `at`（サンプル）の値を足す（時刻の順に呼ぶ）
    pub fn add_at(&mut self, id: ParamID, at: i32, v: f64) {
        let q = changes_queue(cd(self.0 as *mut c_void), id);
        let p = unsafe { &mut (*q).data.points };
        match p.last_mut() {
            Some(l) if l.0 == at => l.1 = v,
            _ => p.push((at, v)),
        }
    }
    /// 値ごとの、最後のもの
    pub fn last(&self) -> Vec<(ParamID, f64)> {
        let c = cd(self.0 as *mut c_void);
        c.queues[..c.used].iter().filter_map(|&q| unsafe { Some(((*q).data.id, (*q).data.points.last()?.1)) }).collect()
    }
    pub fn new() -> Self {
        ParamChanges(Obj::boxed(&PC_VTBL, Changes { queues: Vec::new(), used: 0 }, false))
    }
    pub fn clear(&mut self) {
        cd(self.0 as *mut c_void).used = 0;
    }
    fn add(&mut self, id: ParamID, v: f64) {
        let q = changes_queue(cd(self.0 as *mut c_void), id);
        unsafe { (*q).data.points.push((0, v)) };
    }
}
// --- IEventList（音符） ---

type EventsObj = Obj<IEventListVtbl, Vec<Event>>;

unsafe extern "system" fn el_qi(this: *mut c_void, iid: *const TUID, obj: *mut *mut c_void) -> tresult {
    unsafe { qi(this, iid, obj, &[&IID_IEventList], add_ref::<IEventListVtbl, Vec<Event>>) }
}
unsafe extern "system" fn el_add(this: *mut c_void) -> u32 {
    unsafe { add_ref::<IEventListVtbl, Vec<Event>>(this) }
}
unsafe extern "system" fn el_release(this: *mut c_void) -> u32 {
    unsafe { release::<IEventListVtbl, Vec<Event>>(this) }
}
fn ed<'a>(this: *mut c_void) -> &'a mut Vec<Event> {
    unsafe { &mut (*(this as *mut EventsObj)).data }
}
unsafe extern "system" fn el_count(this: *mut c_void) -> i32 {
    ed(this).len() as i32
}
unsafe extern "system" fn el_get(this: *mut c_void, i: i32, e: *mut Event) -> tresult {
    match ed(this).get(i as usize) {
        Some(x) => {
            unsafe { *e = *x };
            kResultOk
        }
        None => kInvalidArgument,
    }
}
unsafe extern "system" fn el_push(this: *mut c_void, e: *mut Event) -> tresult {
    let l = ed(this);
    if l.len() < 4096 {
        l.push(unsafe { *e });
    }
    kResultOk
}
static EL_VTBL: IEventListVtbl = IEventListVtbl { base: FUnknownVtbl { queryInterface: el_qi, addRef: el_add, release: el_release }, getEventCount: el_count, getEvent: el_get, addEvent: el_push };

/// 処理に渡す音符の並び
pub(crate) struct Events(*mut EventsObj);
unsafe impl Send for Events {}
impl Events {
    pub fn new() -> Events {
        Events(Obj::boxed(&EL_VTBL, Vec::new(), false))
    }
    pub fn ptr(&self) -> *mut c_void {
        self.0 as *mut c_void
    }
    pub fn list(&mut self) -> &mut Vec<Event> {
        ed(self.0 as *mut c_void)
    }
}
impl Drop for Events {
    fn drop(&mut self) {
        drop(unsafe { Box::from_raw(self.0) });
    }
}

impl Drop for ParamChanges {
    fn drop(&mut self) {
        let b = unsafe { Box::from_raw(self.0) };
        for q in &b.data.queues {
            drop(unsafe { Box::from_raw(*q) });
        }
    }
}

// ---------------------------------------------------------------------------
// プラグインのインスタンス
// ---------------------------------------------------------------------------

pub(crate) unsafe fn query(obj: *mut c_void, iid: &TUID) -> Option<*mut c_void> {
    if obj.is_null() {
        return None;
    }
    let mut out = std::ptr::null_mut();
    (unsafe { (vtbl::<FUnknownVtbl>(obj).queryInterface)(obj, iid, &mut out) } == kResultOk && !out.is_null()).then_some(out)
}

pub(crate) unsafe fn rel(obj: *mut c_void) {
    if !obj.is_null() {
        unsafe { (vtbl::<FUnknownVtbl>(obj).release)(obj) };
    }
}

pub(crate) struct Instance {
    pub component: *mut c_void,
    pub processor: *mut c_void,
    pub controller: *mut c_void,
    /// controller を別に作った（terminate と release を別に呼ぶ）
    separate: bool,
    cps: Option<(*mut c_void, *mut c_void)>,
    pub handler: *mut HandlerObj,
}

unsafe impl Send for Instance {}

impl Instance {
    pub fn new(path: &Path, cid: &TUID) -> Result<Instance> {
        Self::with(path, cid, &mut |_| Ok(()))
    }

    /// `first` は、初期化のすぐあとの component に、ほかの何よりも先にすること（ARA2 の文書につなぐなど）
    pub fn with(path: &Path, cid: &TUID, first: &mut dyn FnMut(*mut c_void) -> Result<()>) -> Result<Instance> {
        let f = module(path)?.0;
        let fv = unsafe { vtbl::<IPluginFactoryVtbl>(f) };
        let mut comp = std::ptr::null_mut();
        let r = unsafe { (fv.createInstance)(f, cid.as_ptr() as *const c_char, IID_IComponent.as_ptr() as *const c_char, &mut comp) };
        if r != kResultOk || comp.is_null() {
            return Err(tf!("プラグインを作れませんでした (createInstance {r:#x})"));
        }
        if unsafe { (vtbl::<IComponentVtbl>(comp).base.initialize)(comp, host_app()) } != kResultOk {
            unsafe { rel(comp) };
            return Err(tr!("プラグインの初期化 (initialize) に失敗しました").into());
        }
        if let Err(e) = first(comp) {
            unsafe {
                (vtbl::<IComponentVtbl>(comp).base.terminate)(comp);
                rel(comp);
            }
            return Err(e);
        }
        let processor = unsafe { query(comp, &IID_IAudioProcessor) }.unwrap_or(std::ptr::null_mut());
        // controller: 同じオブジェクトか、別のクラス
        let mut separate = false;
        let mut controller = unsafe { query(comp, &IID_IEditController) }.unwrap_or(std::ptr::null_mut());
        if controller.is_null() {
            let mut ccid: TUID = [0; 16];
            if unsafe { (vtbl::<IComponentVtbl>(comp).getControllerClassId)(comp, &mut ccid) } == kResultOk && ccid != [0; 16] {
                let mut c = std::ptr::null_mut();
                if unsafe { (fv.createInstance)(f, ccid.as_ptr() as *const c_char, IID_IEditController.as_ptr() as *const c_char, &mut c) } == kResultOk && !c.is_null() {
                    if unsafe { (vtbl::<IEditControllerVtbl>(c).base.initialize)(c, host_app()) } == kResultOk {
                        controller = c;
                        separate = true;
                    } else {
                        unsafe { rel(c) };
                    }
                }
            }
        }
        let second = Obj::boxed(&H2_VTBL, std::ptr::null_mut(), false);
        let handler = Obj::boxed(&CH_VTBL, Handler { edits: Mutex::default(), second }, false);
        unsafe { (*second).data = handler };
        let mut inst = Instance { component: comp, processor, controller, separate, cps: None, handler };
        if !inst.controller.is_null() {
            unsafe { (vtbl::<IEditControllerVtbl>(inst.controller).setComponentHandler)(inst.controller, handler as *mut c_void) };
            if separate {
                // component と controller をつなぐ
                if let (Some(a), Some(b)) = unsafe { (query(comp, &IID_IConnectionPoint), query(inst.controller, &IID_IConnectionPoint)) } {
                    unsafe {
                        (vtbl::<IConnectionPointVtbl>(a).connect)(a, b);
                        (vtbl::<IConnectionPointVtbl>(b).connect)(b, a);
                    }
                    inst.cps = Some((a, b));
                }
                // component の状態を controller に伝える
                let s = Stream::new(Vec::new());
                if unsafe { (vtbl::<IComponentVtbl>(comp).getState)(comp, s.ptr()) } == kResultOk {
                    s.rewind();
                    unsafe { (vtbl::<IEditControllerVtbl>(inst.controller).setComponentState)(inst.controller, s.ptr()) };
                }
            }
        }
        Ok(inst)
    }

    pub fn param_infos(&self) -> Vec<(ParamID, ParamInfo)> {
        if self.controller.is_null() {
            return Vec::new();
        }
        let cv = unsafe { vtbl::<IEditControllerVtbl>(self.controller) };
        let n = unsafe { (cv.getParameterCount)(self.controller) };
        let mut out = Vec::new();
        for i in 0..n {
            let mut pi: ParameterInfo = unsafe { std::mem::zeroed() };
            if unsafe { (cv.getParameterInfo)(self.controller, i, &mut pi) } != kResultOk {
                continue;
            }
            let steps = pi.stepCount;
            let kind = if pi.flags & kIsBypass != 0 || steps == 1 {
                ParamKind::Bool
            } else if steps > 1 && steps <= 128 {
                ParamKind::Choice
            } else {
                ParamKind::Float
            };
            let choices = if kind == ParamKind::Choice { (0..=steps).map(|k| self.value_text(pi.id, k as f64 / steps as f64).unwrap_or_else(|| k.to_string())).collect() } else { Vec::new() };
            out.push((
                pi.id,
                ParamInfo {
                    key: pi.id.to_string(),
                    name: utf16(&pi.title),
                    kind,
                    min: 0.0,
                    max: 1.0,
                    default: pi.defaultNormalizedValue,
                    choices,
                    default_text: String::new(),
                    unit: utf16(&pi.units),
                    group: String::new(),
                    // JUCE で作ったプラグインは MIDI の CC を値として 2000 個ほど出す（自動化用。画面には出さない）
                    hidden: pi.flags & (kIsHidden | kIsReadOnly | kIsProgramChange) != 0 || { let t = utf16(&pi.title); t == "MIDI" || t.starts_with("MIDI CC ") },
                    animates: pi.flags & kCanAutomate != 0,
                    normalized: true,
                    frac: 0,
                },
            ));
        }
        out
    }

    pub fn value_text(&self, id: ParamID, v: f64) -> Option<String> {
        if self.controller.is_null() {
            return None;
        }
        let mut s: String128 = [0; 128];
        (unsafe { (vtbl::<IEditControllerVtbl>(self.controller).getParamStringByValue)(self.controller, id, v, s.as_mut_ptr()) } == kResultOk).then(|| utf16(&s))
    }

    /// 文字 → 値（正規化）
    pub fn value_of(&self, id: ParamID, text: &str) -> Option<f64> {
        if self.controller.is_null() {
            return None;
        }
        // 128 文字の入れ物を前提に読むプラグインがある
        let mut t: String128 = [0; 128];
        text.encode_utf16().take(127).enumerate().for_each(|(i, c)| t[i] = c);
        let mut v = 0.0;
        (unsafe { (vtbl::<IEditControllerVtbl>(self.controller).getParamValueByString)(self.controller, id, t.as_ptr(), &mut v) } == kResultOk).then_some(v)
    }

    pub fn get_value(&self, id: ParamID) -> Option<f64> {
        (!self.controller.is_null()).then(|| unsafe { (vtbl::<IEditControllerVtbl>(self.controller).getParamNormalized)(self.controller, id) })
    }

    pub fn set_controller_value(&self, id: ParamID, v: f64) {
        if !self.controller.is_null() {
            unsafe { (vtbl::<IEditControllerVtbl>(self.controller).setParamNormalized)(self.controller, id, v) };
        }
    }

    /// メインのバスの入力・出力のチャンネル数
    pub fn main_channels(&self) -> (u32, u32) {
        let cv = unsafe { vtbl::<IComponentVtbl>(self.component) };
        let ch = |dir: i32| {
            if unsafe { (cv.getBusCount)(self.component, kAudio, dir) } <= 0 {
                return 0;
            }
            let mut b: BusInfo = unsafe { std::mem::zeroed() };
            if unsafe { (cv.getBusInfo)(self.component, kAudio, dir, 0, &mut b) } == kResultOk { b.channelCount.max(0) as u32 } else { 0 }
        };
        (ch(kInput), ch(kOutput))
    }

    pub fn save_state(&self) -> Option<Vec<u8>> {
        let a = Stream::new(Vec::new());
        if unsafe { (vtbl::<IComponentVtbl>(self.component).getState)(self.component, a.ptr()) } != kResultOk {
            return None;
        }
        let b = Stream::new(Vec::new());
        if !self.controller.is_null() && self.separate {
            unsafe { (vtbl::<IEditControllerVtbl>(self.controller).getState)(self.controller, b.ptr()) };
        }
        let (a, b) = (a.into_data(), b.into_data());
        let mut out = (a.len() as u32).to_le_bytes().to_vec();
        out.extend_from_slice(&a);
        out.extend_from_slice(&b);
        Some(out)
    }

    pub fn load_state(&self, data: &[u8]) -> bool {
        if data.len() < 4 {
            return false;
        }
        let n = u32::from_le_bytes([data[0], data[1], data[2], data[3]]) as usize;
        let Some(comp) = data.get(4..4 + n) else { return false };
        let ctrl = &data[4 + n..];
        let s = Stream::new(comp.to_vec());
        let ok = unsafe { (vtbl::<IComponentVtbl>(self.component).setState)(self.component, s.ptr()) } == kResultOk;
        if !self.controller.is_null() {
            s.rewind();
            unsafe { (vtbl::<IEditControllerVtbl>(self.controller).setComponentState)(self.controller, s.ptr()) };
            if self.separate && !ctrl.is_empty() {
                let c = Stream::new(ctrl.to_vec());
                unsafe { (vtbl::<IEditControllerVtbl>(self.controller).setState)(self.controller, c.ptr()) };
            }
        }
        ok
    }

    /// 画面で変えた値（正規化）と、値がまとめて変わったと知らせがあったかを取り出す
    pub fn take_edits(&self) -> (HashMap<ParamID, f64>, bool) {
        let mut d = self.edits();
        (std::mem::take(&mut d.changed), std::mem::take(&mut d.values))
    }

    /// プラグインからの知らせ
    pub fn edits(&self) -> std::sync::MutexGuard<'_, Edits> {
        unsafe { &*self.handler }.data.edits.lock().unwrap()
    }

    /// `edits` で、ほかのスレッドが使っていれば待たない（音のスレッドから）
    pub fn try_edits(&self) -> Option<std::sync::MutexGuard<'_, Edits>> {
        unsafe { &*self.handler }.data.edits.try_lock().ok()
    }

    /// コントロールチェンジ（と、プレッシャー・ピッチベンド）に当たる値の番号
    pub fn midi_map(&self) -> HashMap<i16, ParamID> {
        let Some(m) = (unsafe { query(self.controller, &IID_IMidiMapping) }) else { return HashMap::new() };
        let get = unsafe { vtbl::<IMidiMappingVtbl>(m).getMidiControllerAssignment };
        let out = (0..=kPitchBend)
            .filter_map(|c| {
                let mut id = 0;
                (unsafe { get(m, 0, 0, c, &mut id) } == kResultOk).then_some((c, id))
            })
            .collect();
        unsafe { rel(m) };
        out
    }

    /// 試験用: 画面が値を変えたときの知らせを送る
    #[cfg(test)]
    pub fn perform_edit(&self, id: ParamID, v: f64) {
        unsafe { ch_perform(self.handler as *mut c_void, id, v) };
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        unsafe {
            if let Some((a, b)) = self.cps {
                (vtbl::<IConnectionPointVtbl>(a).disconnect)(a, b);
                (vtbl::<IConnectionPointVtbl>(b).disconnect)(b, a);
                rel(a);
                rel(b);
            }
            if !self.controller.is_null() {
                (vtbl::<IEditControllerVtbl>(self.controller).setComponentHandler)(self.controller, std::ptr::null_mut());
                if self.separate {
                    (vtbl::<IEditControllerVtbl>(self.controller).base.terminate)(self.controller);
                }
                rel(self.controller);
            }
            rel(self.processor);
            (vtbl::<IComponentVtbl>(self.component).base.terminate)(self.component);
            rel(self.component);
            drop(Box::from_raw((*self.handler).data.second));
            drop(Box::from_raw(self.handler));
        }
    }
}

/// DLL（`.vst3`）の中のプラグインを調べる
pub fn inspect(path: &Path) -> Result<Vec<PluginInfo>> {
    let f = module(path)?.0;
    let fv = unsafe { vtbl::<IPluginFactoryVtbl>(f) };
    let f2 = unsafe { query(f, &IID_IPluginFactory2) };
    let mut fi: PFactoryInfo = unsafe { std::mem::zeroed() };
    unsafe { (fv.getFactoryInfo)(f, &mut fi) };
    let factory_vendor = crate::fixed_str(&fi.vendor);
    let n = unsafe { (fv.countClasses)(f) };
    let mut out = Vec::new();
    for i in 0..n {
        let mut ci: PClassInfo = unsafe { std::mem::zeroed() };
        if unsafe { (fv.getClassInfo)(f, i, &mut ci) } != kResultOk {
            continue;
        }
        if crate::fixed_str(&ci.category) != kVstAudioEffectClass {
            continue;
        }
        let (mut vendor, mut version, mut sub) = (factory_vendor.clone(), String::new(), String::new());
        if let Some(f2) = f2 {
            let mut c2: PClassInfo2 = unsafe { std::mem::zeroed() };
            if unsafe { (vtbl::<IPluginFactory2Vtbl>(f2).getClassInfo2)(f2, i, &mut c2) } == kResultOk {
                let v = crate::fixed_str(&c2.vendor);
                if !v.is_empty() {
                    vendor = v;
                }
                version = crate::fixed_str(&c2.version);
                sub = crate::fixed_str(&c2.subCategories);
            }
        }
        // ARA2 専用（kOnlyARA）のものは、ふつうのエフェクトとしては動かない
        let kind = if sub.split('|').any(|s| s == "OnlyARA") {
            Kind::Other
        } else if sub.split('|').any(|s| s == "Instrument") {
            Kind::Instrument
        } else if sub.split('|').any(|s| s == "Fx") || sub.is_empty() {
            Kind::AudioEffect
        } else {
            Kind::Other
        };
        let mut info = PluginInfo {
            id: format!("vst3:{}", cid_hex(&ci.cid)),
            format: Format::Vst3,
            kind,
            name: crate::fixed_str(&ci.name),
            vendor,
            version,
            description: String::new(),
            path: dll_path(path),
            bundle: path.to_path_buf(),
            params: Vec::new(),
            has_gui: false,
            channels: (0, 0),
            latency: 0,
            ara: false,
            details: vec![(nt!("分類").into(), sub.clone()), (nt!("クラス ID").into(), cid_hex(&ci.cid))],
            file_params: Vec::new(), language: String::new(), translations: Default::default(),
        };
        match Instance::new(path, &ci.cid) {
            Ok(inst) => {
                info.params = inst.param_infos().into_iter().map(|(_, p)| p).collect();
                info.channels = inst.main_channels();
                info.ara = crate::live::ara::Factory::vst3(inst.component).is_some();
                if !inst.controller.is_null() {
                    let v = unsafe { (vtbl::<IEditControllerVtbl>(inst.controller).createView)(inst.controller, c"editor".as_ptr()) };
                    if !v.is_null() {
                        info.has_gui = unsafe { (vtbl::<IPlugViewVtbl>(v).isPlatformTypeSupported)(v, kPlatformTypeHWND.as_ptr() as *const c_char) } == kResultOk;
                        unsafe { rel(v) };
                    }
                }
                if !inst.processor.is_null() {
                    info.latency = unsafe { (vtbl::<IAudioProcessorVtbl>(inst.processor).getLatencySamples)(inst.processor) };
                }
                if info.kind == Kind::AudioEffect && (info.channels.0 == 0 || info.channels.1 == 0) {
                    info.kind = Kind::Other;
                }
            }
            Err(e) => info.details.push((nt!("エラー").into(), e)),
        }
        out.push(info);
    }
    if let Some(f2) = f2 {
        unsafe { rel(f2) };
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// 音声のエフェクト
// ---------------------------------------------------------------------------

pub struct Vst3Audio {
    inst: Instance,
    ids: HashMap<String, ParamID>,
    /// 送った値と、送る前の値（設定からなくなったら戻す）
    sent: HashMap<ParamID, (f64, Option<f64>)>,
    ch: (usize, usize),
    max_block: usize,
    processing: bool,
    latency: u32,
    ins: Vec<Vec<f32>>,
    outs: Vec<Vec<f32>>,
    changes: ParamChanges,
    /// プラグインの c 本目のチャンネル ↔ ミックスのチャンネル（空なら同じ番号）
    map: Vec<usize>,
    /// プラグインのバスの本当のチャンネルの数（`ch` より多ければ、残りは無音・受け皿）
    bus: (usize, usize),
    spare: Vec<Vec<f32>>,
    /// 処理のしかた（書き出しは kOffline）。setupProcessing と process で同じ値を渡す決まり
    mode: i32,
}

/// ミックスのチャンネルの並び（`AudioLayout`）に当たる VST3 のスピーカーの並びと、VST3 の c 本目に当たるミックスのチャンネル。
/// モノラル・ステレオは None（今までの並び）
pub fn speaker_arrangement(layout: lemonteavideo_core::AudioLayout) -> Option<(u64, Vec<usize>)> {
    use lemonteavideo_core::AudioLayout as A;
    const L: u64 = 1;
    const R: u64 = 1 << 1;
    const C: u64 = 1 << 2;
    const LFE: u64 = 1 << 3;
    const LS: u64 = 1 << 4;
    const RS: u64 = 1 << 5;
    const CS: u64 = 1 << 8;
    const SL: u64 = 1 << 9;
    const SR: u64 = 1 << 10;
    // VST3 の並びはビットの順。ミックスは ffmpeg の並び（後ろ = VST3 の Ls / Rs、横 = Sl / Sr。6.1 の後ろの中央 = Cs）
    Some(match layout {
        A::Mono | A::Stereo => return None,
        A::L2_1 => (L | R | LFE, vec![0, 1, 2]),
        A::L3_0 => (L | R | C, vec![0, 1, 2]),
        A::Quad => (L | R | LS | RS, vec![0, 1, 2, 3]),
        A::L5_0 => (L | R | C | LS | RS, vec![0, 1, 2, 3, 4]),
        A::L5_1 => (L | R | C | LFE | LS | RS, vec![0, 1, 2, 3, 4, 5]),
        // ミックス: L R C LFE Cb Ls Rs → VST3: L R C Lfe Ls Rs Cs
        A::L6_1 => (L | R | C | LFE | LS | RS | CS, vec![0, 1, 2, 3, 5, 6, 4]),
        A::L7_1 => (L | R | C | LFE | LS | RS | SL | SR, vec![0, 1, 2, 3, 4, 5, 6, 7]),
    })
}

impl Vst3Audio {
    /// `layout` はミックスのチャンネルの並び。3ch 以上なら、その並びを頼み（setBusArrangements）、受け付けたら全部のチャンネルを渡す。
    /// 断られたらステレオまで
    pub fn new(path: &Path, cid_hex_s: &str, rate: u32, max_block: usize, offline: bool, layout: lemonteavideo_core::AudioLayout) -> Result<Vst3Audio> {
        let cid = cid_from_hex(cid_hex_s).ok_or(tr!("VST3 のクラス ID が読めません"))?;
        let inst = Instance::new(path, &cid)?;
        if inst.processor.is_null() {
            return Err(tr!("音声の処理 (IAudioProcessor) がありません").into());
        }
        let ids = inst.param_infos().into_iter().map(|(i, p)| (p.key, i)).collect();
        let (i, o) = inst.main_channels();
        if o == 0 {
            return Err(tr!("出力のないプラグインは使えません").into());
        }
        let mut ch = (i.min(2) as usize, o.min(2) as usize);
        let pv = unsafe { vtbl::<IAudioProcessorVtbl>(inst.processor) };
        let cv = unsafe { vtbl::<IComponentVtbl>(inst.component) };
        let mode = if offline { kOffline } else { kRealtime };
        let mut map = Vec::new();
        // 3ch 以上のミックス: その並びを頼む（入力のないプラグインは出力だけ）
        if let Some((sp, m)) = speaker_arrangement(layout) {
            let mut ia = [sp];
            let mut oa = [sp];
            if unsafe { (pv.setBusArrangements)(inst.processor, ia.as_mut_ptr(), (i > 0) as i32, oa.as_mut_ptr(), 1) } == kResultOk {
                ch = (if i > 0 { m.len() } else { 0 }, m.len());
                map = m;
            }
        }
        let arr = |n: usize| if n == 1 { kSpeakerMono } else { kSpeakerStereo };
        // プラグインのバスの本当のチャンネルの数（使うのは先頭の `ch` 本）
        let mut bus = ch;
        unsafe {
            if map.is_empty() {
                let mut ia = [arr(ch.0)];
                let mut oa = [arr(ch.1)];
                let r = (pv.setBusArrangements)(inst.processor, ia.as_mut_ptr(), (ch.0 > 0) as i32, oa.as_mut_ptr(), 1);
                // 断られたら、プラグインの今の並びを読む（言ったより少ない本数のバッファーを渡すと、プラグインが外を読み書きする）
                if r != kResultOk {
                    let (di, d_o) = inst.main_channels();
                    let now = |dir: i32, other: u32| {
                        let mut a = 0u64;
                        if (pv.getBusArrangement)(inst.processor, dir, 0, &mut a) == kResultOk && a != 0 { a.count_ones() } else { other }
                    };
                    bus = (if di > 0 { now(kInput, di) as usize } else { 0 }, now(kOutput, d_o) as usize);
                    ch = (bus.0.min(2), bus.1.min(2));
                    if bus.1 == 0 {
                        return Err(tr!("出力のないプラグインは使えません").into());
                    }
                } else {
                    bus = ch;
                }
            }
            let mut setup = ProcessSetup { processMode: mode, symbolicSampleSize: kSample32, maxSamplesPerBlock: max_block as i32, sampleRate: rate as f64 };
            if (pv.setupProcessing)(inst.processor, &mut setup) != kResultOk {
                return Err(tr!("処理の準備 (setupProcessing) に失敗しました").into());
            }
            if bus.0 > 0 {
                (cv.activateBus)(inst.component, kAudio, kInput, 0, 1);
            }
            (cv.activateBus)(inst.component, kAudio, kOutput, 0, 1);
            if (cv.setActive)(inst.component, 1) != kResultOk {
                return Err(tr!("プラグインを有効にできませんでした (setActive)").into());
            }
        }
        let latency = unsafe { (pv.getLatencySamples)(inst.processor) };
        Ok(Vst3Audio { inst, ids, sent: HashMap::new(), ch, bus, mode, spare: Vec::new(), max_block, processing: false, latency, ins: vec![Vec::new(); ch.0.max(1)], outs: vec![vec![0.0; max_block]; ch.1], changes: ParamChanges::new(), map })
    }
}

impl Drop for Vst3Audio {
    fn drop(&mut self) {
        unsafe {
            if self.processing {
                (vtbl::<IAudioProcessorVtbl>(self.inst.processor).setProcessing)(self.inst.processor, 0);
            }
            (vtbl::<IComponentVtbl>(self.inst.component).setActive)(self.inst.component, 0);
        }
    }
}

impl AudioEffect for Vst3Audio {
    fn latency(&self) -> u32 {
        self.latency
    }

    fn channels(&self) -> usize {
        if self.ch.1 == 1 { 2 } else { self.ch.1 }
    }

    fn reset(&mut self) {
        // 中に残った音を捨てる: いったん止めて動かし直す（遅れも読み直す）
        self.restart();
    }

    fn process(&mut self, buf: &mut [f32], channels: usize, values: &BTreeMap<String, f64>) {
        self.process_inner(buf, channels, values);
        // 値を変えて遅れが変わった（restartComponent）ら読み直す（ミキサーは遅れの変化を見て初期化し直す）
        if std::mem::take(&mut self.inst.edits().restart) {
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

impl Vst3Audio {
    /// いったん止めて動かし直し、遅れを読み直す（中に残った音を捨てる・状態を入れたあと・restartComponent のあと）
    fn restart(&mut self) {
        unsafe {
            let cv = vtbl::<IComponentVtbl>(self.inst.component);
            if self.processing {
                (vtbl::<IAudioProcessorVtbl>(self.inst.processor).setProcessing)(self.inst.processor, 0);
                self.processing = false;
            }
            (cv.setActive)(self.inst.component, 0);
            (cv.setActive)(self.inst.component, 1);
            self.latency = (vtbl::<IAudioProcessorVtbl>(self.inst.processor).getLatencySamples)(self.inst.processor);
        }
    }

    fn process_inner(&mut self, buf: &mut [f32], channels: usize, values: &BTreeMap<String, f64>) {
        let pv = unsafe { vtbl::<IAudioProcessorVtbl>(self.inst.processor) };
        if !self.processing {
            unsafe { (pv.setProcessing)(self.inst.processor, 1) };
            self.processing = true;
        }
        self.changes.clear();
        for (k, v) in values {
            if let Some(&id) = self.ids.get(k)
                && self.sent.get(&id).map(|x| x.0) != Some(v.clamp(0.0, 1.0))
            {
                let v = v.clamp(0.0, 1.0);
                let base = self.sent.get(&id).map(|x| x.1).unwrap_or_else(|| self.inst.get_value(id));
                self.sent.insert(id, (v, base));
                self.changes.add(id, v);
                self.inst.set_controller_value(id, v);
            }
        }
        // 設定からなくなった値（元に戻すなど）は、送る前の値に戻す
        let gone: Vec<(ParamID, Option<f64>)> = self.sent.iter().filter(|(id, _)| !values.contains_key(&id.to_string())).map(|(id, x)| (*id, x.1)).collect();
        for (id, base) in gone {
            self.sent.remove(&id);
            if let Some(b) = base {
                self.changes.add(id, b);
                self.inst.set_controller_value(id, b);
            }
        }
        let frames_all = buf.len() / channels.max(1);
        let mut done = 0;
        while done < frames_all {
            let n = (frames_all - done).min(self.max_block);
            let part = &mut buf[done * channels..(done + n) * channels];
            crate::deinterleave(part, channels, self.ch.0, n, &mut self.ins, &self.map);
            for o in self.outs.iter_mut() {
                o.resize(n, 0.0);
            }
            // 使わないチャンネル（プラグインの並びの方が多いとき）には、無音と受け皿を渡す
            self.spare.resize_with((self.bus.0 - self.ch.0) + (self.bus.1 - self.ch.1), Vec::new);
            for s in self.spare.iter_mut() {
                s.clear();
                s.resize(n, 0.0);
            }
            let (si, so) = self.spare.split_at_mut(self.bus.0 - self.ch.0);
            let mut in_ptrs: Vec<*mut f32> = self.ins.iter_mut().take(self.ch.0).chain(si).map(|v| v.as_mut_ptr()).collect();
            let mut out_ptrs: Vec<*mut f32> = self.outs.iter_mut().chain(so).map(|v| v.as_mut_ptr()).collect();
            let mut inb = AudioBusBuffers { numChannels: self.bus.0 as i32, silenceFlags: 0, channelBuffers32: in_ptrs.as_mut_ptr() };
            let mut outb = AudioBusBuffers { numChannels: self.bus.1 as i32, silenceFlags: 0, channelBuffers32: out_ptrs.as_mut_ptr() };
            let mut data = ProcessData {
                processMode: self.mode,
                symbolicSampleSize: kSample32,
                numSamples: n as i32,
                numInputs: (self.bus.0 > 0) as i32,
                numOutputs: 1,
                inputs: &mut inb,
                outputs: &mut outb,
                inputParameterChanges: self.changes.0 as *mut c_void,
                outputParameterChanges: std::ptr::null_mut(),
                inputEvents: std::ptr::null_mut(),
                outputEvents: std::ptr::null_mut(),
                processContext: std::ptr::null_mut(),
            };
            let r = unsafe { (pv.process)(self.inst.processor, &mut data) };
            if r == kResultOk {
                crate::interleave(&self.outs, self.ch.1, part, channels, n, &self.map);
            }
            self.changes.clear();
            done += n;
        }
    }
}

/// 画面の窓（`crate::window`）から使う: インスタンスを作る
pub(crate) fn instance(path: &Path, cid_hex_s: &str) -> Result<Instance> {
    instance_with(path, cid_hex_s, &mut |_| Ok(()))
}

pub(crate) fn instance_with(path: &Path, cid_hex_s: &str, first: &mut dyn FnMut(*mut c_void) -> Result<()>) -> Result<Instance> {
    let cid = cid_from_hex(cid_hex_s).ok_or(tr!("VST3 のクラス ID が読めません"))?;
    Instance::with(path, &cid, first)
}
