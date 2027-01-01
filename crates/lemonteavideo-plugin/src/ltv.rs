//! LTV プラグイン（このアプリ独自の C ABI。`sdk/ltv_plugin.h`、説明は `docs/LTV_PLUGIN_API.md`）のホスト。
//! 映像のエフェクト（`LtvVideo`）・音声の出力（`AudioOutputStream`）・書き出しのあと（`run_post_export`）・
//! 素材の読み込み（`probe_import`・`run_import`。中間ファイルを作るのは `crate::import`）

use crate::dll::Library;
use crate::ltv_abi::*;
use crate::{Format, Image, Kind, ParamInfo, ParamKind, PluginInfo, Result, VideoCtx, VideoEffect};
use std::collections::{BTreeMap, HashMap};
use std::ffi::{CString, c_char, c_void};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

unsafe extern "C" fn host_log(_h: *const ltv_host, level: i32, msg: *const c_char) {
    let m = unsafe { cstr(msg) };
    let l = match level {
        LTV_LOG_ERROR => tr!("エラー"),
        LTV_LOG_WARNING => tr!("注意"),
        _ => tr!("情報"),
    };
    eprintln!("[LTV プラグイン {l}] {m}");
}

/// 1.2: 呼んだスレッドの載せ先（`threads::current`）と、並列に処理するときのスレッドの数
unsafe extern "C" fn host_thread_placement(_h: *const ltv_host, count: *mut u32) -> u64 {
    let t = crate::threads::current();
    if !count.is_null() {
        unsafe { *count = crate::threads::count(t).min(u32::MAX as usize) as u32 };
    }
    t
}

/// 1.2: 今のスレッドを `placement` の載せ先に載せる
unsafe extern "C" fn host_enter_thread_placement(_h: *const ltv_host, placement: u64) {
    crate::threads::enter(placement);
}

/// 1.8: 今の画面の言語
unsafe extern "C" fn host_language(_h: *const ltv_host) -> *const c_char {
    LANGUAGES[lemonteavideo_i18n::lang().base() as usize].as_ptr()
}

/// 言語の名前（並びは `lemonteavideo_i18n::Lang`。やさしい日本語は、プラグインには日本語と伝える）
const LANGUAGES: [&std::ffi::CStr; 6] = [c"ja", c"en", c"zh-Hans", c"zh-Hant", c"ko", c"th"];

struct HostBox(ltv_host);
unsafe impl Sync for HostBox {}
unsafe impl Send for HostBox {}

static HOST: std::sync::LazyLock<HostBox> = std::sync::LazyLock::new(|| {
    let name: &'static CString = Box::leak(Box::new(CString::new(crate::app_name()).unwrap()));
    let ver: &'static CString = Box::leak(Box::new(CString::new(crate::app_version()).unwrap()));
    HostBox(ltv_host { struct_size: std::mem::size_of::<ltv_host>() as u32, api_major: LTV_API_MAJOR, api_minor: LTV_API_MINOR, app_name: name.as_ptr(), app_version: ver.as_ptr(), log: Some(host_log),
        host_data: std::ptr::null_mut(),
        thread_placement: Some(host_thread_placement),
        enter_thread_placement: Some(host_enter_thread_placement),
        language: Some(host_language),
    })
});

pub fn host() -> *const ltv_host {
    &HOST.0
}

/// 読み込んだ LTV の DLL（一覧を返したもの）
#[derive(Clone, Copy)]
struct List(*const ltv_plugin_list);
unsafe impl Send for List {}
unsafe impl Sync for List {}

static MODULES: Mutex<Option<HashMap<PathBuf, (Arc<Library>, List)>>> = Mutex::new(None);

/// 試験用: DLL を使わずに、関数を直接登録する（`path` は見かけの場所）
pub fn register_entry(path: &Path, entry: ltv_plugin_entry_fn) -> Result<()> {
    let list = unsafe { entry(host()) };
    check_list(list)?;
    let lib = Arc::new(Library::fake(path));
    MODULES.lock().unwrap().get_or_insert_with(HashMap::new).insert(path.to_path_buf(), (lib, List(list)));
    Ok(())
}

fn check_list(list: *const ltv_plugin_list) -> Result<()> {
    if list.is_null() {
        return Err(tr!("プラグインが一覧を返しませんでした (このホストに対応していない)").into());
    }
    let l = unsafe { &*list };
    // 一覧・記述・値の記述は、プラグインが作ってホストが読む。struct_size が 1.0 の形 (今の項目すべて) に足りなければ読まない
    // (あとの版で末尾に項目を足したものは大きいだけなので読める)
    if (l.struct_size as usize) < ltv_plugin_list::V1_SIZE {
        return Err(tf!("プラグインの一覧の大きさ (struct_size {}) が足りません (少なくとも {})", l.struct_size, ltv_plugin_list::V1_SIZE));
    }
    if l.api_major != LTV_API_MAJOR {
        return Err(tf!("LTV の API の版が違います (プラグイン {}.{} / ホスト {LTV_API_MAJOR}.{LTV_API_MINOR})", l.api_major, l.api_minor));
    }
    Ok(())
}

fn module(path: &Path) -> Result<List> {
    if let Some((_, l)) = MODULES.lock().unwrap().get_or_insert_with(HashMap::new).get(path) {
        return Ok(*l);
    }
    let lib = Library::load(path)?;
    let sym = lib.sym("ltv_plugin_entry").ok_or(tr!("ltv_plugin_entry がありません (LTV プラグインではない)"))?;
    let entry: ltv_plugin_entry_fn = unsafe { std::mem::transmute(sym) };
    let list = unsafe { entry(host()) };
    check_list(list)?;
    MODULES.lock().unwrap().get_or_insert_with(HashMap::new).insert(path.to_path_buf(), (lib, List(list)));
    Ok(List(list))
}

fn descs(l: List) -> Vec<&'static ltv_plugin_desc> {
    let l = unsafe { &*l.0 };
    (0..l.count as usize).filter_map(|i| unsafe { (*l.plugins.add(i)).as_ref() }).filter(|d| desc_ok(d)).collect()
}

/// 一覧の、文を訳す口（1.8 から）
fn translator(l: List) -> Option<unsafe extern "C" fn(*const c_char, *const c_char) -> *const c_char> {
    let l = unsafe { &*l.0 };
    l.has_translate().then_some(l.translate).flatten()
}

/// 記述の文 `texts` の訳を、対応する言語ぶん聞く（言語 → 原文 → 訳。ないものは入れない）
fn translations<'a>(l: List, texts: impl Iterator<Item = &'a str>) -> BTreeMap<String, BTreeMap<String, String>> {
    let mut out: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    let Some(f) = translator(l) else { return out };
    for s in texts.filter(|s| !s.is_empty()) {
        let Ok(c) = CString::new(s) else { continue };
        for lang in LANGUAGES {
            let t = unsafe { cstr(f(lang.as_ptr(), c.as_ptr())) };
            if !t.is_empty() {
                out.entry(lang.to_string_lossy().into_owned()).or_default().insert(s.to_string(), t);
            }
        }
    }
    out
}

/// 記述と、その値の記述の struct_size が足りているか (足りないものは、そのプラグインを出さない)
fn desc_ok(d: &ltv_plugin_desc) -> bool {
    (d.struct_size as usize) >= std::mem::size_of::<ltv_plugin_desc>() && param_stride(d.params, d.param_count).is_some()
}

/// 値の記述の配列の間隔 (1 つ目の struct_size)。プラグインは配列のすべての項目に同じ sizeof を入れる。
/// 1.0 の形に足りなければ None。あとの版で項目を足した記述も、この間隔で進めば今の項目を読める
fn param_stride(params: *const ltv_param_desc, count: u32) -> Option<usize> {
    if params.is_null() || count == 0 {
        return Some(std::mem::size_of::<ltv_param_desc>());
    }
    let n = unsafe { (*params).struct_size } as usize;
    (n >= std::mem::size_of::<ltv_param_desc>() && n % std::mem::align_of::<ltv_param_desc>() == 0).then_some(n)
}

fn find(path: &Path, id: &str) -> Result<&'static ltv_plugin_desc> {
    let l = module(path)?;
    descs(l).into_iter().find(|d| unsafe { cstr(d.id) } == id).ok_or_else(|| tf!("プラグイン {id} が {} にありません", path.display()))
}

fn params_of(d: &ltv_plugin_desc) -> Vec<ParamInfo> {
    params_from(d.params, d.param_count)
}

fn params_from(params: *const ltv_param_desc, count: u32) -> Vec<ParamInfo> {
    let Some(stride) = param_stride(params, count).filter(|_| !params.is_null()) else { return Vec::new() };
    (0..count as usize)
        .map(|i| {
            // SAFETY: プラグインは count 個を stride (struct_size) おきに並べる
            let p = unsafe { &*(params as *const u8).add(i * stride).cast::<ltv_param_desc>() };
            let kind = match p.ty {
                LTV_PARAM_INT => ParamKind::Int,
                LTV_PARAM_BOOL => ParamKind::Bool,
                LTV_PARAM_CHOICE => ParamKind::Choice,
                LTV_PARAM_TEXT => ParamKind::Text,
                LTV_PARAM_PATH => ParamKind::Path,
                LTV_PARAM_FOLDER => ParamKind::Folder,
                _ => ParamKind::Float,
            };
            let choices = (0..p.choice_count as usize).map(|k| unsafe { cstr(*p.choices.add(k)) }).collect::<Vec<_>>();
            ParamInfo {
                key: unsafe { cstr(p.id) },
                name: unsafe { cstr(p.name) },
                kind,
                // オン / オフは 0 か 1（SDK は範囲を書かなくてよい）
                min: if matches!(kind, ParamKind::Choice | ParamKind::Bool) { 0.0 } else { p.min_value },
                max: match kind {
                    ParamKind::Choice => choices.len().saturating_sub(1) as f64,
                    ParamKind::Bool => 1.0,
                    _ => p.max_value,
                },
                default: p.default_value,
                choices,
                default_text: unsafe { cstr(p.default_text) },
                unit: unsafe { cstr(p.unit) },
                group: String::new(),
                hidden: false,
                animates: matches!(kind, ParamKind::Float | ParamKind::Int),
                normalized: false,
                frac: 0,
            }.finite()
        })
        .collect()
}

/// DLL の中のプラグインを調べる
pub fn inspect(path: &Path) -> Result<Vec<PluginInfo>> {
    let l = module(path)?;
    Ok(descs(l)
        .into_iter()
        .map(|d| {
            let kind = match d.kind {
                LTV_KIND_VIDEO_EFFECT => Kind::VideoEffect,
                LTV_KIND_AUDIO_OUTPUT => Kind::AudioOutput,
                LTV_KIND_POST_EXPORT => Kind::PostExport,
                LTV_KIND_MEDIA_IMPORT => Kind::MediaImport,
                _ => Kind::Other,
            };
            let lst = unsafe { &*l.0 };
            let mut details = vec![(nt!("LTV の API").to_string(), format!("{}.{}", lst.api_major, lst.api_minor))];
            let mut file_params = Vec::new();
            if d.kind == LTV_KIND_MEDIA_IMPORT && !d.api.is_null() {
                let api = unsafe { &*(d.api as *const ltv_media_import) };
                details.push((DETAIL_EXTENSIONS.to_string(), unsafe { cstr(api.extensions) }.to_ascii_lowercase()));
                if api.has_items() {
                    file_params = params_from(api.file_params, api.file_param_count);
                    if api.list_items.is_some() {
                        details.push((DETAIL_ITEMS.to_string(), nt!("あり").into()));
                    }
                }
            }
            let mut info = PluginInfo {
                id: format!("ltv:{}", unsafe { cstr(d.id) }),
                format: Format::Ltv,
                kind,
                name: unsafe { cstr(d.name) },
                vendor: unsafe { cstr(d.vendor) },
                version: unsafe { cstr(d.version) },
                description: unsafe { cstr(d.description) },
                path: path.to_path_buf(),
                bundle: path.to_path_buf(),
                params: params_of(d),
                has_gui: false,
                channels: (0, 0),
                latency: 0,
                ara: false,
                details,
                file_params,
                language: if lst.has_translate() { unsafe { cstr(lst.language) } } else { String::new() },
                translations: Default::default(),
            };
            info.translations = translations(l, info.texts());
            info
        })
        .collect())
}

/// 値の一覧を C の形にしたもの（文字列を持っておく）
pub struct Values {
    _ids: Vec<CString>,
    _texts: Vec<CString>,
    items: Vec<ltv_value>,
}

impl Values {
    pub fn new(params: &[ParamInfo], values: &BTreeMap<String, f64>, text: &BTreeMap<String, String>) -> Values {
        let mut ids = Vec::new();
        let mut texts = Vec::new();
        let mut items = Vec::new();
        for p in params {
            let id = CString::new(p.key.clone()).unwrap_or_default();
            let (number, t) = if p.kind.is_text() {
                let s = CString::new(text.get(&p.key).cloned().unwrap_or_else(|| p.default_text.clone())).unwrap_or_default();
                let ptr = s.as_ptr();
                texts.push(s);
                (0.0, ptr)
            } else {
                (values.get(&p.key).copied().unwrap_or(p.default), std::ptr::null())
            };
            items.push(ltv_value { id: id.as_ptr(), number, text: t });
            ids.push(id);
        }
        Values { _ids: ids, _texts: texts, items }
    }

    pub fn c(&self) -> ltv_values {
        ltv_values { items: self.items.as_ptr(), count: self.items.len() as u32 }
    }
}

// ---------------------------------------------------------------------------
// 映像のエフェクト
// ---------------------------------------------------------------------------

pub struct LtvVideo {
    api: &'static ltv_video_effect,
    inst: *mut c_void,
    params: Vec<ParamInfo>,
    float: bool,
    /// HDR の信号をそのまま受け取る（`LTV_COLOR_HDR_AWARE`。1.5 から）
    hdr_aware: bool,
    tmp: Vec<f32>,
}

unsafe impl Send for LtvVideo {}

impl LtvVideo {
    pub fn new(path: &Path, id: &str) -> Result<LtvVideo> {
        let d = find(path, id)?;
        if d.kind != LTV_KIND_VIDEO_EFFECT || d.api.is_null() {
            return Err(tf!("{id} は映像のエフェクトではありません"));
        }
        let api = unsafe { &*(d.api as *const ltv_video_effect) };
        let create = api.create.ok_or(tr!("create がありません"))?;
        let inst = unsafe { create(host()) };
        if inst.is_null() {
            return Err(tf!("{id} を作れませんでした"));
        }
        let float = api.pixel_formats & (1 << LTV_PIXEL_RGBA32F) != 0;
        let hdr_aware = api.has_color_flags() && api.color_flags & LTV_COLOR_HDR_AWARE != 0;
        Ok(LtvVideo { api, inst, params: params_of(d), float, hdr_aware, tmp: Vec::new() })
    }
}

impl Drop for LtvVideo {
    fn drop(&mut self) {
        if let Some(f) = self.api.destroy {
            unsafe { f(self.inst) };
        }
    }
}

impl VideoEffect for LtvVideo {
    fn render(&mut self, img: &mut Image, ctx: &VideoCtx) -> Result<()> {
        let render = self.api.render.ok_or(tr!("render がありません"))?;
        let vals = Values::new(&self.params, ctx.values, ctx.text);
        let cv = vals.c();
        let c = ctx.color;
        let info = ltv_video_frame_info {
            struct_size: std::mem::size_of::<ltv_video_frame_info>() as u32,
            time: ctx.time,
            frame_rate: ctx.frame_rate,
            sequence_width: ctx.sequence_size.0,
            sequence_height: ctx.sequence_size.1,
            render_scale: ctx.render_scale,
            primaries: c.primaries,
            transfer: c.transfer,
            sdr_white: c.sdr_white,
            peak_nits: c.peak_nits,
        };
        let r = if self.float {
            // 16 ビットの画像は 16 ビットの精度のまま float で渡す（A100）
            img.to_f32(&mut self.tmp);
            let mut im = ltv_image { width: img.width, height: img.height, stride: img.width * 16, format: LTV_PIXEL_RGBA32F, data: self.tmp.as_mut_ptr() as *mut c_void };
            let r = unsafe { render(self.inst, &info, &cv, &mut im) };
            img.set_f32(&self.tmp);
            r
        } else {
            let mut b = img.to_u8();
            let mut im = ltv_image { width: img.width, height: img.height, stride: img.width * 4, format: LTV_PIXEL_RGBA8, data: b.as_mut_ptr() as *mut c_void };
            let r = unsafe { render(self.inst, &info, &cv, &mut im) };
            img.set_u8(&b);
            r
        };
        if r == LTV_OK { Ok(()) } else { Err(tf!("映像のエフェクトが失敗しました (戻り値 {r})")) }
    }

    fn hdr_aware(&self) -> bool {
        self.hdr_aware
    }
}

// ---------------------------------------------------------------------------
// 音声の出力
// ---------------------------------------------------------------------------

/// 出力先
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioDevice {
    pub id: String,
    pub name: String,
    pub max_channels: u32,
    pub default_rate: u32,
}

fn output_api(path: &Path, id: &str) -> Result<(&'static ltv_audio_output, &'static ltv_plugin_desc)> {
    let d = find(path, id)?;
    if d.kind != LTV_KIND_AUDIO_OUTPUT || d.api.is_null() {
        return Err(tf!("{id} は音声の出力ではありません"));
    }
    Ok((unsafe { &*(d.api as *const ltv_audio_output) }, d))
}

/// 出力の方式の名前（プラグインが決めたもの。1.5 までのプラグイン・空ならプラグインの名前）
pub fn output_name(path: &Path, id: &str) -> Result<String> {
    let (api, d) = output_api(path, id)?;
    let end = std::mem::offset_of!(ltv_audio_output, output_name) + std::mem::size_of::<usize>();
    let own = if (api.struct_size as usize) >= end && !api.output_name.is_null() { unsafe { std::ffi::CStr::from_ptr(api.output_name) }.to_string_lossy().trim().to_string() } else { String::new() };
    let own = if own.is_empty() { unsafe { cstr(d.name) } } else { own };
    let l = module(path)?;
    let lst = unsafe { &*l.0 };
    let source = if lst.has_translate() { unsafe { cstr(lst.language) } } else { String::new() };
    let t = translations(l, std::iter::once(own.as_str()));
    Ok(crate::translated(&source, &t, &own).map(str::to_string).unwrap_or(own))
}

/// 出力のプラグインの出力先の一覧
pub fn list_devices(path: &Path, id: &str) -> Result<Vec<AudioDevice>> {
    let (api, _) = output_api(path, id)?;
    let f = api.list_devices.ok_or(tr!("list_devices がありません"))?;
    let n = unsafe { f(host(), std::ptr::null_mut(), 0) } as usize;
    let mut v: Vec<ltv_audio_device> = (0..n).map(|_| unsafe { std::mem::zeroed() }).collect();
    let got = unsafe { f(host(), v.as_mut_ptr(), n as u32) } as usize;
    Ok(v.iter().take(got.min(n)).map(|d| AudioDevice { id: crate::fixed_str(&d.id), name: crate::fixed_str(&d.name), max_channels: d.max_channels, default_rate: d.default_rate }).collect())
}

/// 音を作るコールバック（f32 のインターリーブ。長さは フレーム数 × チャンネル数）
pub type RenderFn = Box<dyn FnMut(&mut [f32]) + Send + 'static>;

struct CbCtx {
    render: Mutex<RenderFn>,
    channels: std::sync::atomic::AtomicUsize,
}

unsafe extern "C" fn render_cb(ctx: *mut c_void, buf: *mut f32, frames: u32) {
    if ctx.is_null() || buf.is_null() {
        return;
    }
    let c = unsafe { &*(ctx as *const CbCtx) };
    let s = unsafe { std::slice::from_raw_parts_mut(buf, frames as usize * c.channels.load(std::sync::atomic::Ordering::Acquire)) };
    s.fill(0.0);
    if let Ok(mut r) = c.render.lock() {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| r(s)));
    }
}

/// 開いた出力。落とすと閉じる
pub struct AudioOutputStream {
    api: &'static ltv_audio_output,
    stream: *mut c_void,
    _ctx: Box<CbCtx>,
    pub sample_rate: u32,
    pub channels: usize,
}

unsafe impl Send for AudioOutputStream {}

impl AudioOutputStream {
    /// 開いて鳴らし始める。`make` はレートとチャンネル数からコールバックを作る
    pub fn open(path: &Path, id: &str, device: &str, values: &BTreeMap<String, f64>, text: &BTreeMap<String, String>, want: (u32, u32), make: &dyn Fn(u32, usize) -> RenderFn) -> Result<AudioOutputStream> {
        let (api, d) = output_api(path, id)?;
        let open = api.open.ok_or(tr!("open がありません"))?;
        let vals = Values::new(&params_of(d), values, text);
        let cv = vals.c();
        let mut fmt = ltv_audio_format { sample_rate: want.0, channels: want.1, block_frames: 0 };
        // 実際の形式はプラグインが open で決めるので、コールバックは開いたあとに作って差し込む
        let ctx = Box::new(CbCtx { render: Mutex::new(Box::new(|b: &mut [f32]| b.fill(0.0))), channels: std::sync::atomic::AtomicUsize::new(want.1.max(1) as usize) });
        let dev = CString::new(device).unwrap_or_default();
        let mut err = [0 as c_char; 512];
        let ctx_ptr = &*ctx as *const CbCtx as *mut c_void;
        // open の中でコールバックを呼ぶプラグインもあり得るので、チャンネル数は希望の値で先に入れておく
        let stream = unsafe { open(host(), dev.as_ptr(), &cv, &mut fmt, render_cb, ctx_ptr, err.as_mut_ptr(), err.len() as u32) };
        if stream.is_null() {
            let e = crate::fixed_str(&err);
            return Err(if e.is_empty() { tr!("音声の出力を開けませんでした").into() } else { e });
        }
        let channels = fmt.channels.max(1) as usize;
        // コールバックのチャンネル数を実際の値に（まだ鳴らしていない）
        ctx.channels.store(channels, std::sync::atomic::Ordering::Release);
        *ctx.render.lock().unwrap() = make(fmt.sample_rate, channels);
        if let Some(start) = api.start {
            let r = unsafe { start(stream) };
            if r != LTV_OK {
                if let Some(close) = api.close {
                    unsafe { close(stream) };
                }
                return Err(tf!("音声の出力を始められませんでした (戻り値 {r})"));
            }
        }
        Ok(AudioOutputStream { api, stream, _ctx: ctx, sample_rate: fmt.sample_rate, channels })
    }

    /// 再生の音量を出力の側で変える（倍率 0〜1）。変えられたら true（ホストはサンプルに掛けない）。
    /// 1.6 までのプラグイン・対応しないプラグイン・失敗なら false（ホストがサンプルに掛ける）
    pub fn set_volume(&self, gain: f32) -> bool {
        let end = std::mem::offset_of!(ltv_audio_output, set_volume) + std::mem::size_of::<usize>();
        if (self.api.struct_size as usize) < end {
            return false;
        }
        match self.api.set_volume {
            Some(f) => unsafe { f(self.stream, gain.clamp(0.0, 1.0)) == LTV_OK },
            None => false,
        }
    }

    /// 出力の側の今の音量（倍率）。聞けないプラグインは None
    pub fn volume(&self) -> Option<f32> {
        let end = std::mem::offset_of!(ltv_audio_output, get_volume) + std::mem::size_of::<usize>();
        if (self.api.struct_size as usize) < end {
            return None;
        }
        let f = self.api.get_volume?;
        let mut g = f32::NAN;
        (unsafe { f(self.stream, &mut g) } == LTV_OK && g.is_finite()).then_some(g.clamp(0.0, 1.0))
    }

    /// 出力の遅れ（渡した音が耳に届くまでのフレーム数。`sample_rate` で）。1.5 までのプラグイン・答えないプラグインは 0
    pub fn latency_frames(&self) -> u32 {
        let end = std::mem::offset_of!(ltv_audio_output, latency) + std::mem::size_of::<usize>();
        if (self.api.struct_size as usize) < end {
            return 0;
        }
        match self.api.latency {
            Some(f) => unsafe { f(self.stream) },
            None => 0,
        }
    }
}

impl Drop for AudioOutputStream {
    fn drop(&mut self) {
        if let Some(close) = self.api.close {
            unsafe { close(self.stream) };
        }
    }
}

// ---------------------------------------------------------------------------
// 書き出しのあと
// ---------------------------------------------------------------------------

/// 書き出したものの情報
#[derive(Clone, Debug, Default)]
pub struct ExportInfo {
    pub output: PathBuf,
    pub ffmpeg: Option<PathBuf>,
    pub project: Option<PathBuf>,
    pub timeline_name: String,
    pub duration: f64,
    pub width: u32,
    pub height: u32,
    pub frame_rate: f64,
    pub sample_rate: u32,
    pub channels: u32,
}

/// 進み具合の受け取り
pub trait Progress: Send {
    fn report(&mut self, fraction: f64, message: &str);
    fn cancelled(&self) -> bool;
    fn add_output(&mut self, path: &Path);
}

/// プラグインに渡す `ltv_progress::ctx` の中身。どのスレッドから呼ばれてもよいように、1 つずつ順に通す
type ProgressCtx<'a> = std::sync::Mutex<&'a mut dyn Progress>;

unsafe fn progress_ctx<'a>(ctx: *mut c_void) -> std::sync::MutexGuard<'a, &'a mut dyn Progress> {
    unsafe { &*(ctx as *const ProgressCtx<'a>) }.lock().unwrap_or_else(|e| e.into_inner())
}

unsafe extern "C" fn pr_report(ctx: *mut c_void, f: f64, msg: *const c_char) {
    unsafe { progress_ctx(ctx) }.report(f, &unsafe { cstr(msg) });
}

unsafe extern "C" fn pr_cancelled(ctx: *mut c_void) -> i32 {
    unsafe { progress_ctx(ctx) }.cancelled() as i32
}

unsafe extern "C" fn pr_add(ctx: *mut c_void, path: *const c_char) {
    unsafe { progress_ctx(ctx) }.add_output(Path::new(&unsafe { cstr(path) }));
}

/// 書き出しのあとのプラグインを実行する（呼んだスレッドで、終わるまで戻らない）。止められたら Err("止めました")
pub fn run_post_export(path: &Path, id: &str, info: &ExportInfo, values: &BTreeMap<String, f64>, text: &BTreeMap<String, String>, progress: &mut dyn Progress) -> Result<()> {
    let d = find(path, id)?;
    if d.kind != LTV_KIND_POST_EXPORT || d.api.is_null() {
        return Err(tf!("{id} は書き出しのあとのプラグインではありません"));
    }
    let api = unsafe { &*(d.api as *const ltv_post_export) };
    let run = api.run.ok_or(tr!("run がありません"))?;
    let cs = |p: &Path| CString::new(p.to_string_lossy().into_owned()).unwrap_or_default();
    let out = cs(&info.output);
    let ff = info.ffmpeg.as_deref().map(cs);
    let proj = info.project.as_deref().map(cs);
    let tl = CString::new(info.timeline_name.clone()).unwrap_or_default();
    let ci = ltv_export_info {
        struct_size: std::mem::size_of::<ltv_export_info>() as u32,
        output_path: out.as_ptr(),
        ffmpeg_path: ff.as_ref().map(|s| s.as_ptr()).unwrap_or(std::ptr::null()),
        project_path: proj.as_ref().map(|s| s.as_ptr()).unwrap_or(std::ptr::null()),
        timeline_name: tl.as_ptr(),
        duration: info.duration,
        width: info.width,
        height: info.height,
        frame_rate: info.frame_rate,
        sample_rate: info.sample_rate,
        channels: info.channels,
    };
    let vals = Values::new(&params_of(d), values, text);
    let cv = vals.c();
    let pref: ProgressCtx = std::sync::Mutex::new(progress);
    let pr = ltv_progress { struct_size: std::mem::size_of::<ltv_progress>() as u32, ctx: &pref as *const ProgressCtx as *mut c_void, report: Some(pr_report), cancelled: Some(pr_cancelled), add_output: Some(pr_add) };
    let mut err = [0 as c_char; 1024];
    let r = unsafe { run(host(), &ci, &cv, &pr, err.as_mut_ptr(), err.len() as u32) };
    match r {
        LTV_OK => Ok(()),
        LTV_CANCELLED => Err(tr!("止めました").into()),
        _ => {
            let e = crate::fixed_str(&err);
            Err(if e.is_empty() { tf!("失敗しました (戻り値 {r})") } else { e })
        }
    }
}

// ---------------------------------------------------------------------------
// 素材の読み込み（1.3 から）
// ---------------------------------------------------------------------------

/// 素材の読み込みのプラグインの、読む拡張子（`PluginInfo::details` の項目の名前。値は "pss;wav" の形）
pub const DETAIL_EXTENSIONS: &str = nt!("読む拡張子");

fn import_api(path: &Path, id: &str) -> Result<(&'static ltv_media_import, &'static ltv_plugin_desc)> {
    let d = find(path, id)?;
    if d.kind != LTV_KIND_MEDIA_IMPORT || d.api.is_null() {
        return Err(tf!("{id} は素材の読み込みのプラグインではありません"));
    }
    Ok((unsafe { &*(d.api as *const ltv_media_import) }, d))
}

/// 素材の読み込みのプラグインの、曲の一覧があるか（`PluginInfo::details` の項目の名前）
pub const DETAIL_ITEMS: &str = nt!("曲の一覧");

/// プラグイン `id` がファイル `file` を読むか（`probe` の答え `LTV_PROBE_*`）。エラーは「読まない」（0）
pub fn probe_import(path: &Path, id: &str, file: &Path) -> i32 {
    let Ok((api, _)) = import_api(path, id) else { return LTV_PROBE_NO };
    let Some(probe) = api.probe else { return LTV_PROBE_NO };
    let f = CString::new(file.to_string_lossy().into_owned()).unwrap_or_default();
    let r = unsafe { probe(host(), f.as_ptr()) };
    // 1.3 のプラグインは 0 / 1 だけ。知らない値は「読まない」
    if (LTV_PROBE_NO..=LTV_PROBE_FALLBACK).contains(&r) { r } else { LTV_PROBE_NO }
}

/// 曲の一覧の 1 つ
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ImportItem {
    pub id: String,
    pub name: String,
    /// 秒（分からなければ None）
    pub duration: Option<f64>,
    pub note: String,
}

/// プラグイン `id` の、ファイル `file` の曲の一覧（値 `values` / `text` で）。一覧のないプラグイン・ファイルは空
pub fn list_import_items(path: &Path, id: &str, file: &Path, values: &BTreeMap<String, f64>, text: &BTreeMap<String, String>) -> Result<Vec<ImportItem>> {
    let (api, _) = import_api(path, id)?;
    if !api.has_items() {
        return Ok(Vec::new());
    }
    let Some(list) = api.list_items else { return Ok(Vec::new()) };
    let vals = Values::new(&params_from(api.file_params, api.file_param_count), values, text);
    let cv = vals.c();
    let f = CString::new(file.to_string_lossy().into_owned()).unwrap_or_default();
    let mut err = [0 as c_char; 1024];
    let n = unsafe { list(host(), f.as_ptr(), &cv, std::ptr::null_mut(), 0, err.as_mut_ptr(), err.len() as u32) } as usize;
    let e = crate::fixed_str(&err);
    if n == 0 {
        return if e.is_empty() { Ok(Vec::new()) } else { Err(e) };
    }
    let n = n.min(100_000);
    let mut v: Vec<ltv_import_item> = (0..n).map(|_| unsafe { std::mem::zeroed() }).collect();
    let got = unsafe { list(host(), f.as_ptr(), &cv, v.as_mut_ptr(), n as u32, err.as_mut_ptr(), err.len() as u32) } as usize;
    Ok(v.iter()
        .take(got.min(n))
        .map(|it| ImportItem { id: crate::fixed_str(&it.id), name: crate::fixed_str(&it.name), duration: (it.duration >= 0.0 && it.duration.is_finite()).then_some(it.duration), note: crate::fixed_str(&it.note) })
        .collect())
}

/// 変換の結果の受け取り（ホストの側。`crate::import::Builder`）
pub trait ImportSink {
    fn audio_begin(&mut self, sample_rate: u32, channels: u32) -> Result<()>;
    /// frames × channels 個の float（インターリーブ）
    fn audio_write(&mut self, interleaved: &[f32]) -> Result<()>;
    fn video_begin(&mut self, width: u32, height: u32, rate: (u32, u32), sar: (u32, u32)) -> Result<()>;
    /// 1 フレーム（RGBA8、隙間なしに詰めたもの。大きさは video_begin のもの）
    fn video_write(&mut self, rgba: &[u8]) -> Result<()>;
    /// FFmpeg で読めるファイルの映像・音声（`LTV_IMPORT_*`）をそのまま使う。`offset` 秒遅らせる
    fn add_file(&mut self, file: &Path, streams: u32, offset: f64) -> Result<()>;
}

/// 読み込むファイルと、一時ファイルの置き場所
pub struct ImportSource<'a> {
    pub file: &'a Path,
    pub work_dir: &'a Path,
    pub ffmpeg: Option<&'a Path>,
    /// 1.4: ファイルごとの値（数・文字）と、変換する曲の ID
    pub file_values: &'a BTreeMap<String, f64>,
    pub file_text: &'a BTreeMap<String, String>,
    pub item: Option<&'a str>,
}

struct SinkCtx<'a> {
    sink: &'a mut dyn ImportSink,
    error: Option<String>,
    /// 映像の大きさ（video_write で確かめる）
    size: Option<(u32, u32)>,
    audio_channels: u32,
    row: Vec<u8>,
}

fn sink_call(ctx: *mut c_void, f: impl FnOnce(&mut SinkCtx) -> Result<()>) -> i32 {
    if ctx.is_null() {
        return LTV_ERROR;
    }
    let c = unsafe { &mut *(ctx as *mut SinkCtx) };
    if c.error.is_some() {
        return LTV_ERROR;
    }
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(c))).unwrap_or_else(|_| Err(tr!("ホストの処理でエラーが起きました (panic)").into())) {
        Ok(()) => LTV_OK,
        Err(e) => {
            c.error = Some(e);
            LTV_ERROR
        }
    }
}

unsafe extern "C" fn sk_audio_begin(ctx: *mut c_void, rate: u32, channels: u32) -> i32 {
    sink_call(ctx, |c| {
        if rate == 0 || channels == 0 || channels > 64 {
            return Err(tf!("音声の形式が正しくありません ({rate} Hz / {channels} ch)"));
        }
        c.audio_channels = channels;
        c.sink.audio_begin(rate, channels)
    })
}

unsafe extern "C" fn sk_audio_write(ctx: *mut c_void, buf: *const f32, frames: u32) -> i32 {
    sink_call(ctx, |c| {
        if c.audio_channels == 0 {
            return Err(tr!("audio_begin の前に audio_write が呼ばれました").into());
        }
        if frames == 0 {
            return Ok(());
        }
        if buf.is_null() {
            return Err(tr!("audio_write の音が NULL です").into());
        }
        let s = unsafe { std::slice::from_raw_parts(buf, frames as usize * c.audio_channels as usize) };
        c.sink.audio_write(s)
    })
}

unsafe extern "C" fn sk_video_begin(ctx: *mut c_void, w: u32, h: u32, rn: u32, rd: u32, sn: u32, sd: u32) -> i32 {
    sink_call(ctx, |c| {
        if w == 0 || h == 0 || w > 16384 || h > 16384 || rn == 0 || rd == 0 {
            return Err(tf!("映像の形式が正しくありません ({w}x{h} / {rn}/{rd})"));
        }
        c.size = Some((w, h));
        let sar = if sn == 0 || sd == 0 { (1, 1) } else { (sn, sd) };
        c.sink.video_begin(w, h, (rn, rd), sar)
    })
}

unsafe extern "C" fn sk_video_write(ctx: *mut c_void, img: *const ltv_image) -> i32 {
    sink_call(ctx, |c| {
        let (w, h) = c.size.ok_or(tr!("video_begin の前に video_write が呼ばれました"))?;
        let im = unsafe { img.as_ref() }.ok_or(tr!("video_write の画像が NULL です"))?;
        if (im.width, im.height) != (w, h) || im.format != LTV_PIXEL_RGBA8 || im.data.is_null() || (im.stride as usize) < w as usize * 4 {
            return Err(tf!("video_write の画像が video_begin と合いません ({}x{} 形式 {})", im.width, im.height, im.format));
        }
        let row = w as usize * 4;
        if im.stride as usize == row {
            let s = unsafe { std::slice::from_raw_parts(im.data as *const u8, row * h as usize) };
            return c.sink.video_write(s);
        }
        let mut buf = std::mem::take(&mut c.row);
        buf.clear();
        for y in 0..h as usize {
            let s = unsafe { std::slice::from_raw_parts((im.data as *const u8).add(y * im.stride as usize), row) };
            buf.extend_from_slice(s);
        }
        let r = c.sink.video_write(&buf);
        c.row = buf;
        r
    })
}

unsafe extern "C" fn sk_add_file(ctx: *mut c_void, path: *const c_char, streams: u32, offset: f64) -> i32 {
    sink_call(ctx, |c| {
        let p = unsafe { cstr(path) };
        if p.is_empty() || streams & (LTV_IMPORT_VIDEO | LTV_IMPORT_AUDIO) == 0 || !offset.is_finite() {
            return Err(tf!("add_file の値が正しくありません ({p} / {streams} / {offset})"));
        }
        c.sink.add_file(Path::new(&p), streams, offset)
    })
}

/// 素材の読み込みのプラグインで変換する（呼んだスレッドで、終わるまで戻らない）。止められたら Err("止めました")
pub fn run_import(path: &Path, id: &str, src: &ImportSource, values: &BTreeMap<String, f64>, text: &BTreeMap<String, String>, sink: &mut dyn ImportSink, progress: &mut dyn Progress) -> Result<()> {
    let (api, d) = import_api(path, id)?;
    let convert = api.convert.ok_or(tr!("convert がありません"))?;
    let cs = |p: &Path| CString::new(p.to_string_lossy().into_owned()).unwrap_or_default();
    let file = cs(src.file);
    let work = cs(src.work_dir);
    let ff = src.ffmpeg.map(cs);
    let fvals = Values::new(&if api.has_items() { params_from(api.file_params, api.file_param_count) } else { Vec::new() }, src.file_values, src.file_text);
    let cfv = fvals.c();
    let item = src.item.map(|s| CString::new(s).unwrap_or_default());
    let csrc = ltv_import_source {
        struct_size: std::mem::size_of::<ltv_import_source>() as u32,
        path: file.as_ptr(),
        work_dir: work.as_ptr(),
        ffmpeg_path: ff.as_ref().map(|s| s.as_ptr()).unwrap_or(std::ptr::null()),
        file_values: &cfv,
        item_id: item.as_ref().map(|s| s.as_ptr()).unwrap_or(std::ptr::null()),
    };
    let mut ctx = SinkCtx { sink, error: None, size: None, audio_channels: 0, row: Vec::new() };
    let csink = ltv_import_sink {
        struct_size: std::mem::size_of::<ltv_import_sink>() as u32,
        ctx: &mut ctx as *mut SinkCtx as *mut c_void,
        audio_begin: Some(sk_audio_begin),
        audio_write: Some(sk_audio_write),
        video_begin: Some(sk_video_begin),
        video_write: Some(sk_video_write),
        add_file: Some(sk_add_file),
    };
    let vals = Values::new(&params_of(d), values, text);
    let cv = vals.c();
    let pref: ProgressCtx = std::sync::Mutex::new(progress);
    let pr = ltv_progress { struct_size: std::mem::size_of::<ltv_progress>() as u32, ctx: &pref as *const ProgressCtx as *mut c_void, report: Some(pr_report), cancelled: Some(pr_cancelled), add_output: Some(pr_add) };
    let mut err = [0 as c_char; 1024];
    let r = unsafe { convert(host(), &csrc, &cv, &csink, &pr, err.as_mut_ptr(), err.len() as u32) };
    if let Some(e) = ctx.error.take() {
        return Err(e);
    }
    match r {
        LTV_OK => Ok(()),
        LTV_CANCELLED => Err(tr!("止めました").into()),
        _ => {
            let e = crate::fixed_str(&err);
            Err(if e.is_empty() { tf!("変換に失敗しました (戻り値 {r})") } else { e })
        }
    }
}
