//! OpenFX のホスト（映像のエフェクト）。
//!
//! - コンテキストは filter（Source → Output）を優先し、なければ general（Source だけつなぐ）
//! - 画素は RGBA の 8 ビットか 32 ビット float（プラグインが対応する方。float を優先）。タイルは使わない（画像全体を 1 回で）。
//!   画像は OpenFX の決まり（左下が原点）どおり下の行から並べて渡す
//! - スイート: Property / ImageEffect / Parameter / Memory / MultiThread / Message。ほかは NULL を返す
//! - 値の読み書き（paramGetValue など）は C の可変長引数。Windows では、Windows x64 の呼び出し規約
//!   （可変長引数も先頭 4 つはレジスタ、浮動小数点は整数のレジスタにも入る、5 つ目からはスタックの 8 バイトずつ）で
//!   同じ場所を読む固定の引数の関数を作り、可変長引数の関数の型にして渡す（`param_get` など。x86_64 の Windows だけ）。
//!   ほかの OS では、Rust の可変長引数の関数で受け取る（`va`）
//! - キーフレームはホストで評価して、フレームごとに値を入れ直す（プラグインには「アニメーションしない値」として見せる）
//! - 色の管理（OpenFX 1.5）: ホストは Core の方式まで対応する。対応を宣言したプラグイン（Basic 以上）には、
//!   GetClipPreferences で頼まれた色空間（`crate::colour` で変換できる最初のもの。なければタイムラインに近いもの）に直して渡し、
//!   GetOutputColourspace で聞いた出力の色空間からタイムラインの信号に戻す。HDR・BT.2020 のタイムラインでも切らずに渡せる。
//!   宣言しないプラグインには、今までどおり合成が SDR の BT.709 に直して渡す

use crate::dll::Library;
use crate::colour::{self, Space, Style, Xform};
use crate::ofx_abi::*;
use crate::{ColorInfo, Format, Image, Kind, ParamInfo, ParamKind, PluginInfo, Result, VideoCtx, VideoEffect};
use std::cell::Cell;
use std::collections::{BTreeMap, HashMap};
use std::ffi::{CStr, CString, c_char, c_int, c_uint, c_void};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};

// ---------------------------------------------------------------------------
// プロパティの集まり
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
enum PropVal {
    Ptr(Vec<usize>),
    Str(Vec<CString>),
    Dbl(Vec<f64>),
    Int(Vec<i32>),
}

#[derive(Clone, Debug, Default)]
pub(crate) struct PropSet {
    map: HashMap<String, PropVal>,
}

impl PropSet {
    fn handle(&mut self) -> OfxPropertySetHandle {
        self as *mut PropSet as OfxPropertySetHandle
    }
    fn set_str(&mut self, k: &str, v: &[&str]) {
        self.map.insert(k.trim_end_matches('\0').to_string(), PropVal::Str(v.iter().map(|s| CString::new(s.trim_end_matches('\0')).unwrap_or_default()).collect()));
    }
    fn set_int(&mut self, k: &str, v: &[i32]) {
        self.map.insert(k.trim_end_matches('\0').to_string(), PropVal::Int(v.to_vec()));
    }
    fn set_dbl(&mut self, k: &str, v: &[f64]) {
        self.map.insert(k.trim_end_matches('\0').to_string(), PropVal::Dbl(v.to_vec()));
    }
    fn set_ptr(&mut self, k: &str, v: usize) {
        self.map.insert(k.trim_end_matches('\0').to_string(), PropVal::Ptr(vec![v]));
    }
    fn get_str(&self, k: &str, i: usize) -> Option<String> {
        match self.map.get(k.trim_end_matches('\0'))? {
            PropVal::Str(v) => v.get(i).map(|s| s.to_string_lossy().into_owned()),
            _ => None,
        }
    }
    fn strs(&self, k: &str) -> Vec<String> {
        match self.map.get(k.trim_end_matches('\0')) {
            Some(PropVal::Str(v)) => v.iter().map(|s| s.to_string_lossy().into_owned()).collect(),
            _ => Vec::new(),
        }
    }
    fn get_int(&self, k: &str, i: usize) -> Option<i32> {
        match self.map.get(k.trim_end_matches('\0'))? {
            PropVal::Int(v) => v.get(i).copied(),
            PropVal::Dbl(v) => v.get(i).map(|x| *x as i32),
            _ => None,
        }
    }
    fn get_dbl(&self, k: &str, i: usize) -> Option<f64> {
        match self.map.get(k.trim_end_matches('\0'))? {
            PropVal::Dbl(v) => v.get(i).copied(),
            PropVal::Int(v) => v.get(i).map(|x| *x as f64),
            _ => None,
        }
    }
    fn nums(&self, k: &str) -> Vec<f64> {
        match self.map.get(k.trim_end_matches('\0')) {
            Some(PropVal::Dbl(v)) => v.clone(),
            Some(PropVal::Int(v)) => v.iter().map(|x| *x as f64).collect(),
            _ => Vec::new(),
        }
    }
}

fn ps<'a>(h: OfxPropertySetHandle) -> Option<&'a mut PropSet> {
    unsafe { (h as *mut PropSet).as_mut() }
}
fn name(p: *const c_char) -> String {
    if p.is_null() { String::new() } else { unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned() }
}

unsafe extern "C" fn prop_set_pointer(h: OfxPropertySetHandle, p: *const c_char, i: c_int, v: *mut c_void) -> OfxStatus {
    let Some(s) = ps(h) else { return kOfxStatErrBadHandle };
    let e = s.map.entry(name(p)).or_insert(PropVal::Ptr(vec![]));
    if !matches!(e, PropVal::Ptr(_)) {
        *e = PropVal::Ptr(vec![]);
    }
    if let PropVal::Ptr(vec) = e {
        let i = i.max(0) as usize;
        if vec.len() <= i {
            vec.resize(i + 1, 0);
        }
        vec[i] = v as usize;
    }
    kOfxStatOK
}
unsafe extern "C" fn prop_set_string(h: OfxPropertySetHandle, p: *const c_char, i: c_int, v: *const c_char) -> OfxStatus {
    let Some(s) = ps(h) else { return kOfxStatErrBadHandle };
    let e = s.map.entry(name(p)).or_insert(PropVal::Str(vec![]));
    if !matches!(e, PropVal::Str(_)) {
        *e = PropVal::Str(vec![]);
    }
    if let PropVal::Str(vec) = e {
        let i = i.max(0) as usize;
        if vec.len() <= i {
            vec.resize(i + 1, CString::default());
        }
        vec[i] = if v.is_null() { CString::default() } else { unsafe { CStr::from_ptr(v) }.to_owned() };
    }
    kOfxStatOK
}
unsafe extern "C" fn prop_set_double(h: OfxPropertySetHandle, p: *const c_char, i: c_int, v: f64) -> OfxStatus {
    let Some(s) = ps(h) else { return kOfxStatErrBadHandle };
    let e = s.map.entry(name(p)).or_insert(PropVal::Dbl(vec![]));
    if let PropVal::Int(iv) = e {
        *e = PropVal::Dbl(iv.iter().map(|x| *x as f64).collect());
    }
    if !matches!(e, PropVal::Dbl(_)) {
        *e = PropVal::Dbl(vec![]);
    }
    if let PropVal::Dbl(vec) = e {
        let i = i.max(0) as usize;
        if vec.len() <= i {
            vec.resize(i + 1, 0.0);
        }
        vec[i] = v;
    }
    kOfxStatOK
}
unsafe extern "C" fn prop_set_int(h: OfxPropertySetHandle, p: *const c_char, i: c_int, v: c_int) -> OfxStatus {
    let Some(s) = ps(h) else { return kOfxStatErrBadHandle };
    let e = s.map.entry(name(p)).or_insert(PropVal::Int(vec![]));
    match e {
        PropVal::Dbl(vec) => {
            let i = i.max(0) as usize;
            if vec.len() <= i {
                vec.resize(i + 1, 0.0);
            }
            vec[i] = v as f64;
            return kOfxStatOK;
        }
        PropVal::Int(_) => {}
        _ => *e = PropVal::Int(vec![]),
    }
    if let PropVal::Int(vec) = e {
        let i = i.max(0) as usize;
        if vec.len() <= i {
            vec.resize(i + 1, 0);
        }
        vec[i] = v;
    }
    kOfxStatOK
}
unsafe extern "C" fn prop_set_pointer_n(h: OfxPropertySetHandle, p: *const c_char, n: c_int, v: *const *mut c_void) -> OfxStatus {
    for i in 0..n.max(0) {
        unsafe { prop_set_pointer(h, p, i, *v.add(i as usize)) };
    }
    kOfxStatOK
}
unsafe extern "C" fn prop_set_string_n(h: OfxPropertySetHandle, p: *const c_char, n: c_int, v: *const *const c_char) -> OfxStatus {
    if let Some(s) = ps(h) {
        s.map.insert(name(p), PropVal::Str(vec![]));
    }
    for i in 0..n.max(0) {
        unsafe { prop_set_string(h, p, i, *v.add(i as usize)) };
    }
    kOfxStatOK
}
unsafe extern "C" fn prop_set_double_n(h: OfxPropertySetHandle, p: *const c_char, n: c_int, v: *const f64) -> OfxStatus {
    for i in 0..n.max(0) {
        unsafe { prop_set_double(h, p, i, *v.add(i as usize)) };
    }
    kOfxStatOK
}
unsafe extern "C" fn prop_set_int_n(h: OfxPropertySetHandle, p: *const c_char, n: c_int, v: *const c_int) -> OfxStatus {
    for i in 0..n.max(0) {
        unsafe { prop_set_int(h, p, i, *v.add(i as usize)) };
    }
    kOfxStatOK
}
unsafe extern "C" fn prop_get_pointer(h: OfxPropertySetHandle, p: *const c_char, i: c_int, v: *mut *mut c_void) -> OfxStatus {
    let Some(s) = ps(h) else { return kOfxStatErrBadHandle };
    match s.map.get(&name(p)) {
        Some(PropVal::Ptr(vec)) => match vec.get(i.max(0) as usize) {
            Some(x) => {
                unsafe { *v = *x as *mut c_void };
                kOfxStatOK
            }
            None => kOfxStatErrBadIndex,
        },
        Some(_) => kOfxStatErrValue,
        None => kOfxStatErrUnknown,
    }
}
unsafe extern "C" fn prop_get_string(h: OfxPropertySetHandle, p: *const c_char, i: c_int, v: *mut *mut c_char) -> OfxStatus {
    let Some(s) = ps(h) else { return kOfxStatErrBadHandle };
    match s.map.get(&name(p)) {
        Some(PropVal::Str(vec)) => match vec.get(i.max(0) as usize) {
            Some(x) => {
                unsafe { *v = x.as_ptr() as *mut c_char };
                kOfxStatOK
            }
            None => kOfxStatErrBadIndex,
        },
        Some(_) => kOfxStatErrValue,
        None => kOfxStatErrUnknown,
    }
}
unsafe extern "C" fn prop_get_double(h: OfxPropertySetHandle, p: *const c_char, i: c_int, v: *mut f64) -> OfxStatus {
    let Some(s) = ps(h) else { return kOfxStatErrBadHandle };
    let k = name(p);
    if !s.map.contains_key(&k) {
        return kOfxStatErrUnknown;
    }
    match s.get_dbl(&k, i.max(0) as usize) {
        Some(x) => {
            unsafe { *v = x };
            kOfxStatOK
        }
        None => kOfxStatErrBadIndex,
    }
}
unsafe extern "C" fn prop_get_int(h: OfxPropertySetHandle, p: *const c_char, i: c_int, v: *mut c_int) -> OfxStatus {
    let Some(s) = ps(h) else { return kOfxStatErrBadHandle };
    let k = name(p);
    if !s.map.contains_key(&k) {
        return kOfxStatErrUnknown;
    }
    match s.get_int(&k, i.max(0) as usize) {
        Some(x) => {
            unsafe { *v = x };
            kOfxStatOK
        }
        None => kOfxStatErrBadIndex,
    }
}
unsafe extern "C" fn prop_get_pointer_n(h: OfxPropertySetHandle, p: *const c_char, n: c_int, v: *mut *mut c_void) -> OfxStatus {
    for i in 0..n.max(0) {
        let r = unsafe { prop_get_pointer(h, p, i, v.add(i as usize)) };
        if r != kOfxStatOK {
            return r;
        }
    }
    kOfxStatOK
}
unsafe extern "C" fn prop_get_string_n(h: OfxPropertySetHandle, p: *const c_char, n: c_int, v: *mut *mut c_char) -> OfxStatus {
    for i in 0..n.max(0) {
        let r = unsafe { prop_get_string(h, p, i, v.add(i as usize)) };
        if r != kOfxStatOK {
            return r;
        }
    }
    kOfxStatOK
}
unsafe extern "C" fn prop_get_double_n(h: OfxPropertySetHandle, p: *const c_char, n: c_int, v: *mut f64) -> OfxStatus {
    for i in 0..n.max(0) {
        let r = unsafe { prop_get_double(h, p, i, v.add(i as usize)) };
        if r != kOfxStatOK {
            return r;
        }
    }
    kOfxStatOK
}
unsafe extern "C" fn prop_get_int_n(h: OfxPropertySetHandle, p: *const c_char, n: c_int, v: *mut c_int) -> OfxStatus {
    for i in 0..n.max(0) {
        let r = unsafe { prop_get_int(h, p, i, v.add(i as usize)) };
        if r != kOfxStatOK {
            return r;
        }
    }
    kOfxStatOK
}
unsafe extern "C" fn prop_reset(_h: OfxPropertySetHandle, _p: *const c_char) -> OfxStatus {
    kOfxStatOK
}
unsafe extern "C" fn prop_get_dimension(h: OfxPropertySetHandle, p: *const c_char, n: *mut c_int) -> OfxStatus {
    let Some(s) = ps(h) else { return kOfxStatErrBadHandle };
    let d = match s.map.get(&name(p)) {
        Some(PropVal::Ptr(v)) => v.len(),
        Some(PropVal::Str(v)) => v.len(),
        Some(PropVal::Dbl(v)) => v.len(),
        Some(PropVal::Int(v)) => v.len(),
        None => return kOfxStatErrUnknown,
    };
    unsafe { *n = d as c_int };
    kOfxStatOK
}

static PROP_SUITE: OfxPropertySuiteV1 = OfxPropertySuiteV1 {
    propSetPointer: prop_set_pointer,
    propSetString: prop_set_string,
    propSetDouble: prop_set_double,
    propSetInt: prop_set_int,
    propSetPointerN: prop_set_pointer_n,
    propSetStringN: prop_set_string_n,
    propSetDoubleN: prop_set_double_n,
    propSetIntN: prop_set_int_n,
    propGetPointer: prop_get_pointer,
    propGetString: prop_get_string,
    propGetDouble: prop_get_double,
    propGetInt: prop_get_int,
    propGetPointerN: prop_get_pointer_n,
    propGetStringN: prop_get_string_n,
    propGetDoubleN: prop_get_double_n,
    propGetIntN: prop_get_int_n,
    propReset: prop_reset,
    propGetDimension: prop_get_dimension,
};

// ---------------------------------------------------------------------------
// エフェクト・値・クリップ
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub(crate) struct Param {
    name: String,
    ty: String,
    props: PropSet,
    /// 今の値（数値の成分。文字の値は `text`）
    value: Vec<f64>,
    text: CString,
}

impl Param {
    fn dims(&self) -> usize {
        match self.ty.as_str() {
            "OfxParamTypeRGBA" => 4,
            "OfxParamTypeRGB" | "OfxParamTypeDouble3D" | "OfxParamTypeInteger3D" => 3,
            "OfxParamTypeDouble2D" | "OfxParamTypeInteger2D" => 2,
            "OfxParamTypeString" | "OfxParamTypeGroup" | "OfxParamTypePage" | "OfxParamTypePushButton" | "OfxParamTypeCustom" | "OfxParamTypeBytes" | "OfxParamTypeStrChoice" => 0,
            _ => 1,
        }
    }
    fn is_int(&self) -> bool {
        matches!(self.ty.as_str(), "OfxParamTypeInteger" | "OfxParamTypeBoolean" | "OfxParamTypeChoice" | "OfxParamTypeInteger2D" | "OfxParamTypeInteger3D")
    }
    /// 成分の鍵の頭（1 成分なら名前そのまま）
    fn keys(&self) -> Vec<String> {
        let suf: &[&str] = match self.ty.as_str() {
            "OfxParamTypeRGBA" => &["r", "g", "b", "a"],
            "OfxParamTypeRGB" => &["r", "g", "b"],
            "OfxParamTypeDouble2D" | "OfxParamTypeInteger2D" => &["x", "y"],
            "OfxParamTypeDouble3D" | "OfxParamTypeInteger3D" => &["x", "y", "z"],
            _ => &[],
        };
        if suf.is_empty() { vec![self.name.clone()] } else { suf.iter().map(|s| format!("{}.{s}", self.name)).collect() }
    }
    /// 成分 `i` の既定の値が、プロジェクトの大きさに対する割合で書かれているか（1 = 幅・2 = 高さ。0 は値そのまま）
    fn frac(&self, i: usize) -> u8 {
        if self.props.get_str(kOfxParamPropDefaultCoordinateSystem, 0).as_deref() != Some(kOfxParamCoordinatesNormalised.trim_end_matches('\0')) {
            return 0;
        }
        match self.ty.as_str() {
            "OfxParamTypeDouble" => match self.double_type().as_str() {
                "X" | "XAbsolute" => 1,
                "Y" | "YAbsolute" => 2,
                _ => 0,
            },
            "OfxParamTypeDouble2D" | "OfxParamTypeInteger2D" | "OfxParamTypeDouble3D" | "OfxParamTypeInteger3D" => [1, 2, 0][i.min(2)],
            _ => 0,
        }
    }
    /// 値の意味（"XYAbsolute"・"Angle" など。`OfxParamDoubleType` を除いたもの）
    fn double_type(&self) -> String {
        self.props.get_str(kOfxParamPropDoubleType, 0).unwrap_or_default().trim_start_matches("OfxParamDoubleType").to_string()
    }
    fn reset_to_default(&mut self) {
        let d = self.dims();
        let mut v = self.props.nums(kOfxParamPropDefault);
        v.resize(d, 0.0);
        self.value = v;
        if self.ty == "OfxParamTypeString" {
            self.text = CString::new(self.props.get_str(kOfxParamPropDefault, 0).unwrap_or_default()).unwrap_or_default();
        }
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct ParamSet {
    params: Vec<Box<Param>>,
    props: PropSet,
}

/// インスタンスの値を、プロジェクトの値に合わせるための控え
#[derive(Debug)]
struct Applied {
    /// 割合の既定の値を直したときの大きさ
    size: (f64, f64),
    /// プロジェクトの値を入れる前の値（値がなくなったら戻す）
    values: HashMap<String, f64>,
    text: HashMap<String, CString>,
}

impl Default for Applied {
    fn default() -> Self {
        Applied { size: (1.0, 1.0), values: HashMap::new(), text: HashMap::new() }
    }
}

impl ParamSet {
    /// 割合で書かれた既定の値（触っていないもの）を、大きさ `size` での値にする
    fn resize(&mut self, base: &mut Applied, size: (f64, f64)) {
        let old = std::mem::replace(&mut base.size, size);
        if old == size {
            return;
        }
        for p in self.params.iter_mut() {
            for (i, k) in p.keys().into_iter().enumerate() {
                let f = p.frac(i);
                if f == 0 || i >= p.value.len() {
                    continue;
                }
                let d = p.props.get_dbl(kOfxParamPropDefault, i).unwrap_or(0.0);
                let v = base.values.get_mut(&k).unwrap_or(&mut p.value[i]);
                if *v == d * crate::axis_len(f, old) {
                    *v = d * crate::axis_len(f, size);
                }
            }
        }
    }

    /// プロジェクトの値を入れる。前に入れてなくなった値（元に戻すなど）は、入れる前の値に戻す
    fn apply(&mut self, base: &mut Applied, values: &BTreeMap<String, f64>, text: &BTreeMap<String, String>) {
        for p in self.params.iter_mut() {
            if p.ty == "OfxParamTypeString" {
                if let Some(t) = text.get(&p.name) {
                    let new = CString::new(t.as_str()).unwrap_or_default();
                    let old = std::mem::replace(&mut p.text, new);
                    base.text.entry(p.name.clone()).or_insert(old);
                } else if let Some(t) = base.text.remove(&p.name) {
                    p.text = t;
                }
                continue;
            }
            for (i, k) in p.keys().into_iter().enumerate().take(p.value.len()) {
                if let Some(v) = values.get(&k) {
                    let old = std::mem::replace(&mut p.value[i], *v);
                    base.values.entry(k).or_insert(old);
                } else if let Some(v) = base.values.remove(&k) {
                    p.value[i] = v;
                }
            }
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct Clip {
    name: String,
    props: PropSet,
    /// 今のフレームの画像（下の行から。形式は `depth`）
    data: Vec<u8>,
    w: u32,
    h: u32,
    float: bool,
    /// 画像の、元の解像度に対する倍率（RenderScale。0 は 1 として扱う）
    scale: f64,
}

impl Clip {
    fn scale(&self) -> f64 {
        if self.scale > 0.0 { self.scale } else { 1.0 }
    }
}

#[derive(Debug, Default)]
pub(crate) struct Effect {
    props: PropSet,
    params: ParamSet,
    clips: Vec<Box<Clip>>,
}

fn eff<'a>(h: OfxImageEffectHandle) -> Option<&'a mut Effect> {
    unsafe { (h as *mut Effect).as_mut() }
}

unsafe extern "C" fn ie_get_props(h: OfxImageEffectHandle, out: *mut OfxPropertySetHandle) -> OfxStatus {
    let Some(e) = eff(h) else { return kOfxStatErrBadHandle };
    unsafe { *out = e.props.handle() };
    kOfxStatOK
}
unsafe extern "C" fn ie_get_params(h: OfxImageEffectHandle, out: *mut OfxParamSetHandle) -> OfxStatus {
    let Some(e) = eff(h) else { return kOfxStatErrBadHandle };
    unsafe { *out = &mut e.params as *mut ParamSet as OfxParamSetHandle };
    kOfxStatOK
}
unsafe extern "C" fn ie_clip_define(h: OfxImageEffectHandle, n: *const c_char, out: *mut OfxPropertySetHandle) -> OfxStatus {
    let Some(e) = eff(h) else { return kOfxStatErrBadHandle };
    let nm = name(n);
    if !e.clips.iter().any(|c| c.name == nm) {
        let mut c = Box::new(Clip { name: nm.clone(), ..Default::default() });
        c.props.set_str(kOfxPropType, &[kOfxTypeClip]);
        c.props.set_str(kOfxPropName, &[&nm]);
        c.props.set_str(kOfxImageEffectPropSupportedComponents, &[kOfxImageComponentRGBA]);
        c.props.set_int(kOfxImageClipPropOptional, &[0]);
        e.clips.push(c);
    }
    let c = e.clips.iter_mut().find(|c| c.name == nm).unwrap();
    if !out.is_null() {
        unsafe { *out = c.props.handle() };
    }
    kOfxStatOK
}
unsafe extern "C" fn ie_clip_get_handle(h: OfxImageEffectHandle, n: *const c_char, clip: *mut OfxImageClipHandle, props: *mut OfxPropertySetHandle) -> OfxStatus {
    let Some(e) = eff(h) else { return kOfxStatErrBadHandle };
    let nm = name(n);
    let Some(c) = e.clips.iter_mut().find(|c| c.name == nm) else { return kOfxStatErrBadIndex };
    unsafe {
        if !clip.is_null() {
            *clip = &mut **c as *mut Clip as OfxImageClipHandle;
        }
        if !props.is_null() {
            *props = c.props.handle();
        }
    }
    kOfxStatOK
}
unsafe extern "C" fn ie_clip_get_props(c: OfxImageClipHandle, out: *mut OfxPropertySetHandle) -> OfxStatus {
    let Some(c) = (unsafe { (c as *mut Clip).as_mut() }) else { return kOfxStatErrBadHandle };
    unsafe { *out = c.props.handle() };
    kOfxStatOK
}
unsafe extern "C" fn ie_clip_get_image(c: OfxImageClipHandle, t: OfxTime, _region: *const OfxRectD, out: *mut OfxPropertySetHandle) -> OfxStatus {
    let Some(c) = (unsafe { (c as *mut Clip).as_mut() }) else { return kOfxStatErrBadHandle };
    if c.data.is_empty() {
        return kOfxStatFailed;
    }
    let mut im = Box::new(PropSet::default());
    im.set_str(kOfxPropType, &[kOfxTypeImage]);
    im.set_str(kOfxImageEffectPropPixelDepth, &[if c.float { kOfxBitDepthFloat } else { kOfxBitDepthByte }]);
    im.set_str(kOfxImageEffectPropComponents, &[kOfxImageComponentRGBA]);
    im.set_str(kOfxImageEffectPropPreMultiplication, &[kOfxImageUnPreMultiplied]);
    im.set_dbl(kOfxImageEffectPropRenderScale, &[c.scale(), c.scale()]);
    im.set_dbl(kOfxImagePropPixelAspectRatio, &[1.0]);
    im.set_ptr(kOfxImagePropData, c.data.as_mut_ptr() as usize);
    let (w, h) = (c.w as i32, c.h as i32);
    im.set_int(kOfxImagePropBounds, &[0, 0, w, h]);
    im.set_int(kOfxImagePropRegionOfDefinition, &[0, 0, w, h]);
    im.set_int(kOfxImagePropRowBytes, &[w * if c.float { 16 } else { 4 }]);
    im.set_str(kOfxImagePropField, &[kOfxImageFieldNone]);
    im.set_str(kOfxImagePropUniqueIdentifier, &[&format!("{}:{t}", c.name)]);
    if let Some(cs) = c.props.get_str(kOfxImageClipPropColourspace, 0) {
        im.set_str(kOfxImageClipPropColourspace, &[&cs]);
    }
    unsafe { *out = Box::into_raw(im) as OfxPropertySetHandle };
    kOfxStatOK
}
unsafe extern "C" fn ie_clip_release_image(h: OfxPropertySetHandle) -> OfxStatus {
    if !h.is_null() {
        drop(unsafe { Box::from_raw(h as *mut PropSet) });
    }
    kOfxStatOK
}
unsafe extern "C" fn ie_clip_rod(c: OfxImageClipHandle, _t: OfxTime, out: *mut OfxRectD) -> OfxStatus {
    let Some(c) = (unsafe { (c as *mut Clip).as_ref() }) else { return kOfxStatErrBadHandle };
    // 正規の座標（元の解像度の画素）で
    unsafe { *out = OfxRectD { x1: 0.0, y1: 0.0, x2: c.w as f64 / c.scale(), y2: c.h as f64 / c.scale() } };
    kOfxStatOK
}
unsafe extern "C" fn ie_abort(_h: OfxImageEffectHandle) -> c_int {
    0
}
unsafe extern "C" fn ie_mem_alloc(_h: OfxImageEffectHandle, n: usize, out: *mut OfxImageMemoryHandle) -> OfxStatus {
    let b: Box<Vec<u8>> = Box::new(vec![0u8; n]);
    unsafe { *out = Box::into_raw(b) as OfxImageMemoryHandle };
    kOfxStatOK
}
unsafe extern "C" fn ie_mem_free(h: OfxImageMemoryHandle) -> OfxStatus {
    if !h.is_null() {
        drop(unsafe { Box::from_raw(h as *mut Vec<u8>) });
    }
    kOfxStatOK
}
unsafe extern "C" fn ie_mem_lock(h: OfxImageMemoryHandle, out: *mut *mut c_void) -> OfxStatus {
    let Some(v) = (unsafe { (h as *mut Vec<u8>).as_mut() }) else { return kOfxStatErrBadHandle };
    unsafe { *out = v.as_mut_ptr() as *mut c_void };
    kOfxStatOK
}
unsafe extern "C" fn ie_mem_unlock(_h: OfxImageMemoryHandle) -> OfxStatus {
    kOfxStatOK
}

static IE_SUITE: OfxImageEffectSuiteV1 = OfxImageEffectSuiteV1 {
    getPropertySet: ie_get_props,
    getParamSet: ie_get_params,
    clipDefine: ie_clip_define,
    clipGetHandle: ie_clip_get_handle,
    clipGetPropertySet: ie_clip_get_props,
    clipGetImage: ie_clip_get_image,
    clipReleaseImage: ie_clip_release_image,
    clipGetRegionOfDefinition: ie_clip_rod,
    abort: ie_abort,
    imageMemoryAlloc: ie_mem_alloc,
    imageMemoryFree: ie_mem_free,
    imageMemoryLock: ie_mem_lock,
    imageMemoryUnlock: ie_mem_unlock,
};

// --- 値のスイート ---

fn pset<'a>(h: OfxParamSetHandle) -> Option<&'a mut ParamSet> {
    unsafe { (h as *mut ParamSet).as_mut() }
}
fn param<'a>(h: OfxParamHandle) -> Option<&'a mut Param> {
    unsafe { (h as *mut Param).as_mut() }
}

unsafe extern "C" fn p_define(h: OfxParamSetHandle, ty: *const c_char, n: *const c_char, out: *mut OfxPropertySetHandle) -> OfxStatus {
    let Some(s) = pset(h) else { return kOfxStatErrBadHandle };
    let (ty, nm) = (name(ty), name(n));
    if s.params.iter().any(|p| p.name == nm) {
        return kOfxStatErrExists;
    }
    let mut p = Box::new(Param { name: nm.clone(), ty: ty.clone(), props: PropSet::default(), value: Vec::new(), text: CString::default() });
    p.props.set_str(kOfxPropType, &[kOfxTypeParameter]);
    p.props.set_str(kOfxParamPropType, &[&ty]);
    p.props.set_str(kOfxPropName, &[&nm]);
    p.props.set_str(kOfxPropLabel, &[&nm]);
    p.props.set_str(kOfxParamPropScriptName, &[&nm]);
    p.props.set_int(kOfxParamPropAnimates, &[1]);
    p.props.set_int(kOfxParamPropSecret, &[0]);
    p.props.set_int(kOfxParamPropEnabled, &[1]);
    p.props.set_int(kOfxParamPropIsAnimating, &[0]);
    p.props.set_int(kOfxParamPropEvaluateOnChange, &[1]);
    p.props.set_str(kOfxParamPropParent, &[""]);
    let d = p.dims();
    if d > 0 {
        if p.is_int() {
            p.props.set_int(kOfxParamPropDefault, &vec![0; d]);
        } else {
            p.props.set_dbl(kOfxParamPropDefault, &vec![0.0; d]);
        }
    } else if ty == "OfxParamTypeString" {
        p.props.set_str(kOfxParamPropDefault, &[""]);
    }
    // 後から足していく一覧は 0 個で作っておく。公式の C++ の部品 (Support ライブラリ) は足す前に今の個数を聞くので、
    // 「知らない項目」と返すとプラグインの読み込みが失敗する
    match ty.as_str() {
        "OfxParamTypeChoice" => p.props.set_str(kOfxParamPropChoiceOption, &[]),
        "OfxParamTypeStrChoice" => {
            p.props.set_str(kOfxParamPropChoiceOption, &[]);
            p.props.set_str(kOfxParamPropChoiceEnum, &[]);
        }
        "OfxParamTypePage" => p.props.set_str(kOfxParamPropPageChild, &[]),
        _ => {}
    }
    if !out.is_null() {
        unsafe { *out = p.props.handle() };
    }
    s.params.push(p);
    kOfxStatOK
}
unsafe extern "C" fn p_get_handle(h: OfxParamSetHandle, n: *const c_char, out: *mut OfxParamHandle, props: *mut OfxPropertySetHandle) -> OfxStatus {
    let Some(s) = pset(h) else { return kOfxStatErrBadHandle };
    let nm = name(n);
    let Some(p) = s.params.iter_mut().find(|p| p.name == nm) else { return kOfxStatErrUnknown };
    unsafe {
        if !out.is_null() {
            *out = &mut **p as *mut Param as OfxParamHandle;
        }
        if !props.is_null() {
            *props = p.props.handle();
        }
    }
    kOfxStatOK
}
unsafe extern "C" fn p_set_props(h: OfxParamSetHandle, out: *mut OfxPropertySetHandle) -> OfxStatus {
    let Some(s) = pset(h) else { return kOfxStatErrBadHandle };
    unsafe { *out = s.props.handle() };
    kOfxStatOK
}
unsafe extern "C" fn p_props(h: OfxParamHandle, out: *mut OfxPropertySetHandle) -> OfxStatus {
    let Some(p) = param(h) else { return kOfxStatErrBadHandle };
    unsafe { *out = p.props.handle() };
    kOfxStatOK
}

/// 値を読む（可変長引数のポインターに書く）
unsafe fn write_value(p: &Param, a: [usize; 4]) -> OfxStatus {
    if p.ty == "OfxParamTypeString" {
        if a[0] != 0 {
            unsafe { *(a[0] as *mut *const c_char) = p.text.as_ptr() };
        }
        return kOfxStatOK;
    }
    let d = p.dims();
    if d == 0 {
        return kOfxStatErrUnsupported;
    }
    for (i, &ptr) in a.iter().enumerate().take(d) {
        if ptr == 0 {
            continue;
        }
        let v = p.value.get(i).copied().unwrap_or(0.0);
        unsafe {
            if p.is_int() {
                *(ptr as *mut c_int) = v.round() as c_int;
            } else {
                *(ptr as *mut f64) = v;
            }
        }
    }
    kOfxStatOK
}

/// 値を書く（可変長引数の値。浮動小数点も整数のレジスタ・スタックの 8 バイトに入っている）
fn read_value(p: &mut Param, a: [u64; 4]) -> OfxStatus {
    if p.ty == "OfxParamTypeString" {
        if a[0] != 0 {
            p.text = unsafe { CStr::from_ptr(a[0] as *const c_char) }.to_owned();
        }
        return kOfxStatOK;
    }
    let d = p.dims();
    let is_int = p.is_int();
    p.value.resize(d, 0.0);
    for (i, &bits) in a.iter().enumerate().take(d) {
        p.value[i] = if is_int { bits as u32 as i32 as f64 } else { f64::from_bits(bits) };
    }
    kOfxStatOK
}

unsafe extern "C" fn param_get(h: OfxParamHandle, a: usize, b: usize, c: usize, d: usize) -> OfxStatus {
    let Some(p) = param(h) else { return kOfxStatErrBadHandle };
    unsafe { write_value(p, [a, b, c, d]) }
}
unsafe extern "C" fn param_get_at(h: OfxParamHandle, _t: f64, a: usize, b: usize, c: usize, d: usize) -> OfxStatus {
    let Some(p) = param(h) else { return kOfxStatErrBadHandle };
    unsafe { write_value(p, [a, b, c, d]) }
}
unsafe extern "C" fn param_deriv(h: OfxParamHandle, _t: f64, a: usize, b: usize, c: usize, d: usize) -> OfxStatus {
    let Some(p) = param(h) else { return kOfxStatErrBadHandle };
    for (i, &ptr) in [a, b, c, d].iter().enumerate().take(p.dims()) {
        if ptr != 0 {
            let _ = i;
            unsafe { *(ptr as *mut f64) = 0.0 };
        }
    }
    kOfxStatOK
}
unsafe extern "C" fn param_integral(h: OfxParamHandle, t1: f64, t2: f64, a: usize, b: usize, c: usize, d: usize) -> OfxStatus {
    let Some(p) = param(h) else { return kOfxStatErrBadHandle };
    for (i, &ptr) in [a, b, c, d].iter().enumerate().take(p.dims()) {
        if ptr != 0 {
            unsafe { *(ptr as *mut f64) = p.value.get(i).copied().unwrap_or(0.0) * (t2 - t1) };
        }
    }
    kOfxStatOK
}
unsafe extern "C" fn param_set(h: OfxParamHandle, a: u64, b: u64, c: u64, d: u64) -> OfxStatus {
    let Some(p) = param(h) else { return kOfxStatErrBadHandle };
    read_value(p, [a, b, c, d])
}
unsafe extern "C" fn param_set_at(h: OfxParamHandle, _t: f64, a: u64, b: u64, c: u64, d: u64) -> OfxStatus {
    let Some(p) = param(h) else { return kOfxStatErrBadHandle };
    read_value(p, [a, b, c, d])
}
unsafe extern "C" fn p_num_keys(_h: OfxParamHandle, n: *mut c_uint) -> OfxStatus {
    unsafe { *n = 0 };
    kOfxStatOK
}
unsafe extern "C" fn p_key_time(_h: OfxParamHandle, _k: c_uint, _t: *mut OfxTime) -> OfxStatus {
    kOfxStatErrBadIndex
}
unsafe extern "C" fn p_key_index(_h: OfxParamHandle, _t: OfxTime, _d: c_int, _i: *mut c_int) -> OfxStatus {
    kOfxStatFailed
}
unsafe extern "C" fn p_delete_key(_h: OfxParamHandle, _t: OfxTime) -> OfxStatus {
    kOfxStatOK
}
unsafe extern "C" fn p_delete_all(_h: OfxParamHandle) -> OfxStatus {
    kOfxStatOK
}
unsafe extern "C" fn p_copy(_a: OfxParamHandle, _b: OfxParamHandle, _t: OfxTime, _r: *const c_void) -> OfxStatus {
    kOfxStatErrUnsupported
}
unsafe extern "C" fn p_edit_begin(_h: OfxParamSetHandle, _n: *const c_char) -> OfxStatus {
    kOfxStatOK
}
unsafe extern "C" fn p_edit_end(_h: OfxParamSetHandle) -> OfxStatus {
    kOfxStatOK
}

/// 可変長引数で受け取る形（Windows のほか）。取り出す数と型は、値の種類で決まる
#[cfg(not(all(windows, target_arch = "x86_64")))]
mod va {
    use super::*;
    use std::ffi::VaList;

    /// 可変長引数で渡ってくる数（文字は 1 つ、数の値は次元の数）
    fn count(p: &Param) -> usize {
        if p.ty == "OfxParamTypeString" { 1 } else { p.dims().min(4) }
    }

    /// 書き込み先のポインターを、決まった数だけ取り出す
    ///
    /// # Safety
    /// `a` は、OpenFX の決まりどおりに、値の数だけのポインターを渡されたもの
    unsafe fn pointers(p: &Param, a: &mut VaList<'_>) -> [usize; 4] {
        let n = count(p);
        std::array::from_fn(|i| if i < n { unsafe { a.next_arg::<*mut c_void>() as usize } } else { 0 })
    }

    /// 値を、決まった数だけ取り出す（`read_value` の受け取る、8 バイトの形で）
    ///
    /// # Safety
    /// `a` は、OpenFX の決まりどおりに、値の種類の型で、値の数だけ渡されたもの
    unsafe fn values(p: &Param, a: &mut VaList<'_>) -> [u64; 4] {
        let n = count(p);
        std::array::from_fn(|i| {
            if i >= n {
                0
            } else if p.ty == "OfxParamTypeString" {
                unsafe { a.next_arg::<*const c_char>() as u64 }
            } else if p.is_int() {
                unsafe { a.next_arg::<c_int>() as u32 as u64 }
            } else {
                unsafe { a.next_arg::<f64>() }.to_bits()
            }
        })
    }

    unsafe extern "C" fn get(h: OfxParamHandle, mut a: ...) -> OfxStatus {
        let Some(p) = param(h) else { return kOfxStatErrBadHandle };
        unsafe {
            let [x, y, z, w] = pointers(p, &mut a);
            param_get(h, x, y, z, w)
        }
    }
    unsafe extern "C" fn get_at(h: OfxParamHandle, t: OfxTime, mut a: ...) -> OfxStatus {
        let Some(p) = param(h) else { return kOfxStatErrBadHandle };
        unsafe {
            let [x, y, z, w] = pointers(p, &mut a);
            param_get_at(h, t, x, y, z, w)
        }
    }
    unsafe extern "C" fn deriv(h: OfxParamHandle, t: OfxTime, mut a: ...) -> OfxStatus {
        let Some(p) = param(h) else { return kOfxStatErrBadHandle };
        unsafe {
            let [x, y, z, w] = pointers(p, &mut a);
            param_deriv(h, t, x, y, z, w)
        }
    }
    unsafe extern "C" fn integral(h: OfxParamHandle, t1: OfxTime, t2: OfxTime, mut a: ...) -> OfxStatus {
        let Some(p) = param(h) else { return kOfxStatErrBadHandle };
        unsafe {
            let [x, y, z, w] = pointers(p, &mut a);
            param_integral(h, t1, t2, x, y, z, w)
        }
    }
    unsafe extern "C" fn set(h: OfxParamHandle, mut a: ...) -> OfxStatus {
        let Some(p) = param(h) else { return kOfxStatErrBadHandle };
        unsafe {
            let [x, y, z, w] = values(p, &mut a);
            param_set(h, x, y, z, w)
        }
    }
    unsafe extern "C" fn set_at(h: OfxParamHandle, t: OfxTime, mut a: ...) -> OfxStatus {
        let Some(p) = param(h) else { return kOfxStatErrBadHandle };
        unsafe {
            let [x, y, z, w] = values(p, &mut a);
            param_set_at(h, t, x, y, z, w)
        }
    }

    pub static PARAM_SUITE: std::sync::LazyLock<OfxParameterSuiteV1> = std::sync::LazyLock::new(|| OfxParameterSuiteV1 {
        paramDefine: p_define,
        paramGetHandle: p_get_handle,
        paramSetGetPropertySet: p_set_props,
        paramGetPropertySet: p_props,
        paramGetValue: get,
        paramGetValueAtTime: get_at,
        paramGetDerivative: deriv,
        paramGetIntegral: integral,
        paramSetValue: set,
        paramSetValueAtTime: set_at,
        paramGetNumKeys: p_num_keys,
        paramGetKeyTime: p_key_time,
        paramGetKeyIndex: p_key_index,
        paramDeleteKey: p_delete_key,
        paramDeleteAllKeys: p_delete_all,
        paramCopy: p_copy,
        paramEditBegin: p_edit_begin,
        paramEditEnd: p_edit_end,
    });
}

#[cfg(not(all(windows, target_arch = "x86_64")))]
use va::PARAM_SUITE;

#[cfg(all(windows, target_arch = "x86_64"))]
static PARAM_SUITE: std::sync::LazyLock<OfxParameterSuiteV1> = std::sync::LazyLock::new(|| unsafe {
    // 可変長引数の関数の型にする（モジュールの説明のとおり、Windows x64 の呼び出し規約で同じ場所を読む）
    OfxParameterSuiteV1 {
        paramDefine: p_define,
        paramGetHandle: p_get_handle,
        paramSetGetPropertySet: p_set_props,
        paramGetPropertySet: p_props,
        paramGetValue: std::mem::transmute::<unsafe extern "C" fn(OfxParamHandle, usize, usize, usize, usize) -> OfxStatus, unsafe extern "C" fn(OfxParamHandle, ...) -> OfxStatus>(param_get),
        paramGetValueAtTime: std::mem::transmute::<unsafe extern "C" fn(OfxParamHandle, f64, usize, usize, usize, usize) -> OfxStatus, unsafe extern "C" fn(OfxParamHandle, OfxTime, ...) -> OfxStatus>(param_get_at),
        paramGetDerivative: std::mem::transmute::<unsafe extern "C" fn(OfxParamHandle, f64, usize, usize, usize, usize) -> OfxStatus, unsafe extern "C" fn(OfxParamHandle, OfxTime, ...) -> OfxStatus>(param_deriv),
        paramGetIntegral: std::mem::transmute::<unsafe extern "C" fn(OfxParamHandle, f64, f64, usize, usize, usize, usize) -> OfxStatus, unsafe extern "C" fn(OfxParamHandle, OfxTime, OfxTime, ...) -> OfxStatus>(param_integral),
        paramSetValue: std::mem::transmute::<unsafe extern "C" fn(OfxParamHandle, u64, u64, u64, u64) -> OfxStatus, unsafe extern "C" fn(OfxParamHandle, ...) -> OfxStatus>(param_set),
        paramSetValueAtTime: std::mem::transmute::<unsafe extern "C" fn(OfxParamHandle, f64, u64, u64, u64, u64) -> OfxStatus, unsafe extern "C" fn(OfxParamHandle, OfxTime, ...) -> OfxStatus>(param_set_at),
        paramGetNumKeys: p_num_keys,
        paramGetKeyTime: p_key_time,
        paramGetKeyIndex: p_key_index,
        paramDeleteKey: p_delete_key,
        paramDeleteAllKeys: p_delete_all,
        paramCopy: p_copy,
        paramEditBegin: p_edit_begin,
        paramEditEnd: p_edit_end,
    }
});

// --- メモリ・マルチスレッド・メッセージ ---

unsafe extern "C" fn mem_alloc(_h: *mut c_void, n: usize, out: *mut *mut c_void) -> OfxStatus {
    // 先頭 16 バイトに大きさを置く
    let layout = std::alloc::Layout::from_size_align(n + 16, 16).unwrap();
    let p = unsafe { std::alloc::alloc(layout) };
    if p.is_null() {
        return kOfxStatErrMemory;
    }
    unsafe {
        *(p as *mut usize) = n;
        *out = p.add(16) as *mut c_void;
    }
    kOfxStatOK
}
unsafe extern "C" fn mem_free(d: *mut c_void) -> OfxStatus {
    if d.is_null() {
        return kOfxStatOK;
    }
    unsafe {
        let p = (d as *mut u8).sub(16);
        let n = *(p as *mut usize);
        std::alloc::dealloc(p, std::alloc::Layout::from_size_align(n + 16, 16).unwrap());
    }
    kOfxStatOK
}
static MEM_SUITE: OfxMemorySuiteV1 = OfxMemorySuiteV1 { memoryAlloc: mem_alloc, memoryFree: mem_free };

thread_local! {
    static THREAD_INDEX: Cell<Option<u32>> = const { Cell::new(None) };
}

struct SendPtr(*mut c_void);
unsafe impl Send for SendPtr {}
unsafe impl Sync for SendPtr {}

unsafe extern "C" fn mt_run(f: OfxThreadFunctionV1, n: c_uint, arg: *mut c_void) -> OfxStatus {
    let n = n.max(1);
    let a = SendPtr(arg);
    let a = &a;
    // 作るスレッドは、呼んだスレッド（合成）と同じ CPU の集合に載せる（載せ分けをするときだけ。`threads`）
    let token = crate::threads::current();
    std::thread::scope(|s| {
        for i in 0..n {
            s.spawn(move || {
                crate::threads::enter(token);
                THREAD_INDEX.with(|t| t.set(Some(i)));
                let a = a;
                unsafe { f(i, n, a.0) };
            });
        }
    });
    kOfxStatOK
}
unsafe extern "C" fn mt_cpus(n: *mut c_uint) -> OfxStatus {
    // 呼んだスレッドの載せ先の論理プロセッサの数（載せ分けをしないときは全部）
    unsafe { *n = crate::threads::count(crate::threads::current()).min(64) as c_uint };
    kOfxStatOK
}
unsafe extern "C" fn mt_index(i: *mut c_uint) -> OfxStatus {
    unsafe { *i = THREAD_INDEX.with(|t| t.get()).unwrap_or(0) };
    kOfxStatOK
}
unsafe extern "C" fn mt_spawned() -> c_int {
    THREAD_INDEX.with(|t| t.get().is_some()) as c_int
}

/// 同じスレッドなら何度でも取れる錠
struct RMutex {
    m: Mutex<(Option<std::thread::ThreadId>, i32)>,
    cv: Condvar,
}
unsafe extern "C" fn mx_create(out: *mut OfxMutexHandle, count: c_int) -> OfxStatus {
    let owner = (count > 0).then(|| std::thread::current().id());
    let b = Box::new(RMutex { m: Mutex::new((owner, count.max(0))), cv: Condvar::new() });
    unsafe { *out = Box::into_raw(b) as OfxMutexHandle };
    kOfxStatOK
}
unsafe extern "C" fn mx_destroy(h: OfxMutexHandle) -> OfxStatus {
    if !h.is_null() {
        drop(unsafe { Box::from_raw(h as *mut RMutex) });
    }
    kOfxStatOK
}
unsafe extern "C" fn mx_lock(h: OfxMutexHandle) -> OfxStatus {
    let m = unsafe { &*(h as *mut RMutex) };
    let me = std::thread::current().id();
    let mut g = m.m.lock().unwrap();
    while g.1 > 0 && g.0 != Some(me) {
        g = m.cv.wait(g).unwrap();
    }
    g.0 = Some(me);
    g.1 += 1;
    kOfxStatOK
}
unsafe extern "C" fn mx_unlock(h: OfxMutexHandle) -> OfxStatus {
    let m = unsafe { &*(h as *mut RMutex) };
    let mut g = m.m.lock().unwrap();
    g.1 = (g.1 - 1).max(0);
    if g.1 == 0 {
        g.0 = None;
        m.cv.notify_one();
    }
    kOfxStatOK
}
unsafe extern "C" fn mx_try(h: OfxMutexHandle) -> OfxStatus {
    let m = unsafe { &*(h as *mut RMutex) };
    let me = std::thread::current().id();
    let mut g = m.m.lock().unwrap();
    if g.1 > 0 && g.0 != Some(me) {
        return kOfxStatFailed;
    }
    g.0 = Some(me);
    g.1 += 1;
    kOfxStatOK
}
static MT_SUITE: OfxMultiThreadSuiteV1 = OfxMultiThreadSuiteV1 {
    multiThread: mt_run,
    multiThreadNumCPUs: mt_cpus,
    multiThreadIndex: mt_index,
    multiThreadIsSpawnedThread: mt_spawned,
    mutexCreate: mx_create,
    mutexDestroy: mx_destroy,
    mutexLock: mx_lock,
    mutexUnLock: mx_unlock,
    mutexTryLock: mx_try,
};

unsafe extern "C" fn msg(_h: *mut c_void, ty: *const c_char, _id: *const c_char, fmt: *const c_char) -> OfxStatus {
    eprintln!("[OpenFX {}] {}", name(ty), name(fmt));
    kOfxStatOK
}
unsafe extern "C" fn msg_clear(_h: *mut c_void) -> OfxStatus {
    kOfxStatOK
}
static MSG_SUITE: std::sync::LazyLock<OfxMessageSuiteV2> = std::sync::LazyLock::new(|| unsafe {
    type Fixed = unsafe extern "C" fn(*mut c_void, *const c_char, *const c_char, *const c_char) -> OfxStatus;
    type Var = unsafe extern "C" fn(*mut c_void, *const c_char, *const c_char, *const c_char, ...) -> OfxStatus;
    OfxMessageSuiteV2 { message: std::mem::transmute::<Fixed, Var>(msg), setPersistentMessage: std::mem::transmute::<Fixed, Var>(msg), clearPersistentMessage: msg_clear }
});

// --- ホスト ---

struct HostBox {
    props: Box<PropSet>,
    host: OfxHost,
}
unsafe impl Send for HostBox {}
unsafe impl Sync for HostBox {}

unsafe extern "C" fn fetch_suite(_h: OfxPropertySetHandle, n: *const c_char, v: c_int) -> *const c_void {
    let n = name(n);
    let t = |s: &str| s.trim_end_matches('\0') == n;
    if t(kOfxPropertySuite) && v == 1 {
        &PROP_SUITE as *const _ as *const c_void
    } else if t(kOfxImageEffectSuite) && v == 1 {
        &IE_SUITE as *const _ as *const c_void
    } else if t(kOfxParameterSuite) && v == 1 {
        &*PARAM_SUITE as *const _ as *const c_void
    } else if t(kOfxMemorySuite) && v == 1 {
        &MEM_SUITE as *const _ as *const c_void
    } else if t(kOfxMultiThreadSuite) && v == 1 {
        &MT_SUITE as *const _ as *const c_void
    } else if t(kOfxMessageSuite) && (v == 1 || v == 2) {
        &*MSG_SUITE as *const _ as *const c_void
    } else {
        std::ptr::null()
    }
}

static HOST: std::sync::LazyLock<Mutex<HostBox>> = std::sync::LazyLock::new(|| {
    let mut p = Box::new(PropSet::default());
    p.set_str(kOfxPropType, &[kOfxTypeImageEffectHost]);
    p.set_str(kOfxPropName, &["jp.lemonkaju.lemonteavideo"]);
    p.set_str(kOfxPropLabel, &[crate::app_name()]);
    p.set_int(kOfxPropAPIVersion, &[1, 4]);
    // ホストの版 (ワークスペースの version。プラグインが版で動きを変えることがあるので、本当の版を渡す)
    let (major, minor, patch) = lemonteavideo_core::parse_app_version(crate::app_version()).unwrap_or((0, 0, 0));
    p.set_int(kOfxPropVersion, &[major as i32, minor as i32, patch as i32]);
    p.set_str(kOfxPropVersionLabel, &[crate::app_version()]);
    p.set_int(kOfxImageEffectHostPropIsBackground, &[0]);
    p.set_int(kOfxImageEffectPropSupportsOverlays, &[0]);
    p.set_int(kOfxImageEffectPropSupportsMultiResolution, &[0]);
    p.set_int(kOfxImageEffectPropSupportsTiles, &[0]);
    p.set_int(kOfxImageEffectPropTemporalClipAccess, &[0]);
    p.set_str(kOfxImageEffectPropSupportedComponents, &[kOfxImageComponentRGBA]);
    p.set_str(kOfxImageEffectPropSupportedContexts, &[kOfxImageEffectContextFilter, kOfxImageEffectContextGeneral]);
    p.set_str(kOfxImageEffectPropSupportedPixelDepths, &[kOfxBitDepthByte, kOfxBitDepthFloat]);
    p.set_int(kOfxImageEffectPropSupportsMultipleClipDepths, &[0]);
    p.set_int(kOfxImageEffectPropSupportsMultipleClipPARs, &[0]);
    p.set_int("OfxImageEffectPropSetableFrameRate", &[0]);
    p.set_int("OfxImageEffectPropSetableFielding", &[0]);
    p.set_int(kOfxParamHostPropSupportsCustomInteract, &[0]);
    p.set_int(kOfxParamHostPropSupportsStringAnimation, &[0]);
    p.set_int(kOfxParamHostPropSupportsChoiceAnimation, &[0]);
    p.set_int(kOfxParamHostPropSupportsBooleanAnimation, &[0]);
    p.set_int(kOfxParamHostPropSupportsCustomAnimation, &[0]);
    p.set_int(kOfxParamHostPropMaxParameters, &[-1]);
    p.set_int(kOfxParamHostPropMaxPages, &[0]);
    p.set_int(kOfxParamHostPropPageRowColumnCount, &[0, 0]);
    p.set_str(kOfxImageEffectHostPropNativeOrigin, &[kOfxHostNativeOriginBottomLeft]);
    p.set_int(kOfxImageEffectPropRenderQualityDraft, &[0]);
    p.set_int(kOfxImageEffectInstancePropSequentialRender, &[0]);
    // 色の管理: Core の方式まで（決まった色空間の一覧の中で、変換できるもの）
    p.set_str(kOfxImageEffectPropColourManagementStyle, &[kOfxImageEffectColourManagementCore]);
    p.set_str(kOfxImageEffectPropColourManagementAvailableConfigs, &[kOfxConfigIdentifier]);
    // GPU での描画は使わない
    p.set_str("OfxImageEffectPropOpenGLRenderSupported", &["false"]);
    p.set_str("OfxImageEffectPropCudaRenderSupported", &["false"]);
    p.set_str("OfxImageEffectPropMetalRenderSupported", &["false"]);
    p.set_str("OfxImageEffectPropOpenCLRenderSupported", &["false"]);
    let h = p.handle();
    Mutex::new(HostBox { props: p, host: OfxHost { host: h, fetchSuite: Some(fetch_suite) } })
});

fn host_ptr() -> *mut OfxHost {
    let mut g = HOST.lock().unwrap();
    let _ = &g.props;
    &mut g.host as *mut OfxHost
}

// ---------------------------------------------------------------------------
// プラグインの読み込みと記述
// ---------------------------------------------------------------------------

struct Loaded {
    plugin: *const OfxPlugin,
    /// 種類ごとの記述（describe）とコンテキストの記述（describeInContext）
    desc: Box<Effect>,
    ctx_desc: Box<Effect>,
    context: String,
    float: bool,
    /// 色の管理の方式（プラグインが宣言したものとホストの Core の低い方。宣言しなければ None）
    cm: Option<Style>,
    /// 同時に 1 つしか描けない（スレッドの安全が Unsafe・実体は 1 つだけと宣言した）プラグインの、描く順番
    serial: Option<Arc<Mutex<()>>>,
}
unsafe impl Send for Loaded {}

/// プラグインが宣言した色の管理の方式と、ホストの方式（Core）の低い方。決まった色空間の一覧を使わないプラグインは None
fn negotiate_style(desc: &PropSet) -> Option<Style> {
    let configs = desc.strs(kOfxImageEffectPropColourManagementAvailableConfigs);
    if !configs.is_empty() && !configs.iter().any(|c| c == kOfxConfigIdentifier.trim_end_matches('\0')) {
        return None;
    }
    let st = desc.get_str(kOfxImageEffectPropColourManagementStyle, 0)?;
    let is = |k: &str| st == k.trim_end_matches('\0');
    if is(kOfxImageEffectColourManagementBasic) {
        Some(Style::Basic)
    } else if is(kOfxImageEffectColourManagementCore) || is(kOfxImageEffectColourManagementFull) || is(kOfxImageEffectColourManagementOCIO) {
        Some(Style::Core)
    } else {
        None
    }
}

#[derive(Clone, Copy)]
struct PluginPtr(*const OfxPlugin);
unsafe impl Send for PluginPtr {}

static MODULES: Mutex<Option<HashMap<PathBuf, (Arc<Library>, Vec<(String, PluginPtr)>)>>> = Mutex::new(None);
static LOADED: Mutex<Option<HashMap<(PathBuf, String), Arc<Mutex<Loaded>>>>> = Mutex::new(None);

struct PluginsPtr(Vec<(String, *const OfxPlugin)>);
unsafe impl Send for PluginsPtr {}

/// 試験用: DLL を使わずに、`OfxGetNumberOfPlugins` / `OfxGetPlugin` を直接登録する
pub fn register_entry(path: &Path, count: unsafe extern "C" fn() -> c_int, get: unsafe extern "C" fn(c_int) -> *mut OfxPlugin) -> Result<()> {
    let list = list_plugins(count, get);
    MODULES.lock().unwrap().get_or_insert_with(HashMap::new).insert(path.to_path_buf(), (Arc::new(Library::fake(path)), list.into_iter().map(|(i, p)| (i, PluginPtr(p))).collect()));
    Ok(())
}

fn list_plugins(count: unsafe extern "C" fn() -> c_int, get: unsafe extern "C" fn(c_int) -> *mut OfxPlugin) -> Vec<(String, *const OfxPlugin)> {
    let n = unsafe { count() };
    (0..n)
        .filter_map(|i| {
            let p = unsafe { get(i) };
            if p.is_null() {
                return None;
            }
            let pl = unsafe { &*p };
            if name(pl.pluginApi) != kOfxImageEffectPluginApi.trim_end_matches('\0') {
                return None;
            }
            Some((name(pl.pluginIdentifier), p as *const OfxPlugin))
        })
        .collect()
}

fn module(path: &Path) -> Result<Vec<(String, *const OfxPlugin)>> {
    if let Some((_, v)) = MODULES.lock().unwrap().get_or_insert_with(HashMap::new).get(path) {
        return Ok(v.iter().map(|(i, p)| (i.clone(), p.0)).collect());
    }
    let lib = Library::load(path)?;
    if let Some(set) = lib.sym("OfxSetHost") {
        let f: unsafe extern "C" fn(*const OfxHost) -> OfxStatus = unsafe { std::mem::transmute(set) };
        unsafe { f(host_ptr()) };
    }
    let count = lib.sym("OfxGetNumberOfPlugins").ok_or(tr!("OfxGetNumberOfPlugins がありません (OpenFX プラグインではない)"))?;
    let get = lib.sym("OfxGetPlugin").ok_or(tr!("OfxGetPlugin がありません"))?;
    let list = list_plugins(unsafe { std::mem::transmute::<*const c_void, unsafe extern "C" fn() -> c_int>(count) }, unsafe { std::mem::transmute::<*const c_void, unsafe extern "C" fn(c_int) -> *mut OfxPlugin>(get) });
    let v = PluginsPtr(list);
    MODULES.lock().unwrap().get_or_insert_with(HashMap::new).insert(path.to_path_buf(), (lib, v.0.iter().map(|(i, p)| (i.clone(), PluginPtr(*p))).collect()));
    Ok(v.0)
}

fn call(p: *const OfxPlugin, action: &str, handle: *const c_void, inp: OfxPropertySetHandle, out: OfxPropertySetHandle) -> OfxStatus {
    let Some(main) = (unsafe { &*p }).mainEntry else { return kOfxStatErrFatal };
    let a = CString::new(action.trim_end_matches('\0')).unwrap();
    unsafe { main(a.as_ptr(), handle, inp, out) }
}

fn ok(s: OfxStatus) -> bool {
    s == kOfxStatOK || s == kOfxStatReplyDefault
}

fn load(path: &Path, id: &str) -> Result<Arc<Mutex<Loaded>>> {
    let key = (path.to_path_buf(), id.to_string());
    if let Some(l) = LOADED.lock().unwrap().get_or_insert_with(HashMap::new).get(&key) {
        return Ok(l.clone());
    }
    let list = module(path)?;
    let p = list.iter().find(|(i, _)| i == id).map(|x| x.1).ok_or_else(|| tf!("プラグイン {id} が {} にありません", path.display()))?;
    if let Some(sh) = unsafe { &*p }.setHost {
        unsafe { sh(host_ptr()) };
    }
    let s = call(p, kOfxActionLoad, std::ptr::null(), std::ptr::null_mut(), std::ptr::null_mut());
    if !ok(s) {
        return Err(tf!("プラグインの読み込み (Load) に失敗しました ({s})"));
    }
    let mut desc = Box::new(Effect::default());
    desc.props.set_str(kOfxPropType, &[kOfxTypeImageEffect]);
    desc.props.set_str(kOfxImageEffectPropSupportedContexts, &[]);
    desc.props.set_str(kOfxImageEffectPropSupportedPixelDepths, &[]);
    desc.props.set_str(kOfxImageEffectPropClipPreferencesSlaveParam, &[]);
    desc.props.set_str(kOfxPluginPropFilePath, &[&bundle_of(path).to_string_lossy()]);
    let s = call(p, kOfxActionDescribe, &mut *desc as *mut Effect as *const c_void, std::ptr::null_mut(), std::ptr::null_mut());
    if !ok(s) {
        return Err(tf!("プラグインの説明 (Describe) に失敗しました ({s})"));
    }
    let ctxs = desc.props.strs(kOfxImageEffectPropSupportedContexts);
    let context = if ctxs.iter().any(|c| c == kOfxImageEffectContextFilter.trim_end_matches('\0')) {
        kOfxImageEffectContextFilter
    } else if ctxs.iter().any(|c| c == kOfxImageEffectContextGeneral.trim_end_matches('\0')) {
        kOfxImageEffectContextGeneral
    } else {
        return Err(tf!("対応するコンテキスト (filter / general) がありません: {}", ctxs.join(", ")));
    };
    let mut ctx_desc = Box::new(Effect::default());
    ctx_desc.props = desc.props.clone();
    ctx_desc.props.set_str(kOfxImageEffectPropContext, &[context]);
    let mut inargs = PropSet::default();
    inargs.set_str(kOfxImageEffectPropContext, &[context]);
    let s = call(p, kOfxImageEffectActionDescribeInContext, &mut *ctx_desc as *mut Effect as *const c_void, inargs.handle(), std::ptr::null_mut());
    if !ok(s) {
        return Err(tf!("プラグインの説明 (DescribeInContext) に失敗しました ({s})"));
    }
    let depths = desc.props.strs(kOfxImageEffectPropSupportedPixelDepths);
    let float = depths.iter().any(|d| d == kOfxBitDepthFloat.trim_end_matches('\0'));
    if !float && !depths.is_empty() && !depths.iter().any(|d| d == kOfxBitDepthByte.trim_end_matches('\0')) {
        return Err(tf!("対応する画素の形式 (8 ビット / float) がありません: {}", depths.join(", ")));
    }
    let cm = negotiate_style(&ctx_desc.props).or_else(|| negotiate_style(&desc.props));
    let one = [&desc.props, &ctx_desc.props].iter().any(|d| d.get_str(kOfxImageEffectPluginRenderThreadSafety, 0).is_some_and(|v| v == kOfxImageEffectRenderUnsafe.trim_end_matches('\0')) || d.get_int(kOfxImageEffectPluginPropSingleInstance, 0).is_some_and(|v| v != 0));
    let serial = one.then(|| Arc::new(Mutex::new(())));
    let l = Arc::new(Mutex::new(Loaded { plugin: p, desc, ctx_desc, context: context.trim_end_matches('\0').to_string(), float, cm, serial }));
    LOADED.lock().unwrap().get_or_insert_with(HashMap::new).insert(key, l.clone());
    Ok(l)
}

/// 値の説明（インスペクターに出すもの）
fn param_infos(e: &Effect) -> Vec<ParamInfo> {
    let mut out = Vec::new();
    for p in &e.params.params {
        let label = p.props.get_str(kOfxPropLabel, 0).filter(|s| !s.is_empty()).unwrap_or_else(|| p.name.clone());
        let secret = p.props.get_int(kOfxParamPropSecret, 0).unwrap_or(0) != 0;
        let animates = p.props.get_int(kOfxParamPropAnimates, 0).unwrap_or(1) != 0;
        let d = p.dims();
        let defaults = {
            let mut v = p.props.nums(kOfxParamPropDefault);
            v.resize(d.max(1), 0.0);
            v
        };
        let range = |i: usize| -> (f64, f64) {
            // 範囲がなければ無制限（規格の既定）。スライダーで選べる広さにする（位置の値は画素の単位なので広く。既定の値は必ず含める）
            let t = p.double_type();
            let wide = if p.frac(i) != 0 || t.starts_with('X') || t.starts_with('Y') { 10000.0 } else { 1000.0 };
            let d = if p.frac(i) != 0 { 0.0 } else { defaults[i.min(defaults.len() - 1)] };
            let lo = p.props.get_dbl(kOfxParamPropDisplayMin, i).or(p.props.get_dbl(kOfxParamPropMin, i)).filter(|v| v.is_finite() && *v > -1e7).unwrap_or(d.min(-wide));
            let hi = p.props.get_dbl(kOfxParamPropDisplayMax, i).or(p.props.get_dbl(kOfxParamPropMax, i)).filter(|v| v.is_finite() && *v < 1e7).unwrap_or(d.max(wide));
            (lo, hi.max(lo))
        };
        let base = |key: String, name: String, kind: ParamKind, i: usize| {
            let (min, max) = if matches!(p.ty.as_str(), "OfxParamTypeRGB" | "OfxParamTypeRGBA") { (0.0, 1.0) } else { range(i) };
            ParamInfo { key, name, kind, min, max, default: defaults[i.min(defaults.len() - 1)], choices: Vec::new(), default_text: String::new(), unit: String::new(), group: String::new(), hidden: secret, animates, normalized: false, frac: p.frac(i) }
        };
        match p.ty.as_str() {
            "OfxParamTypeDouble" => out.push(base(p.name.clone(), label, ParamKind::Float, 0)),
            "OfxParamTypeInteger" => out.push(base(p.name.clone(), label, ParamKind::Int, 0)),
            "OfxParamTypeBoolean" => {
                let mut b = base(p.name.clone(), label, ParamKind::Bool, 0);
                (b.min, b.max) = (0.0, 1.0);
                b.animates = false;
                out.push(b);
            }
            "OfxParamTypeChoice" => {
                let mut b = base(p.name.clone(), label, ParamKind::Choice, 0);
                b.choices = p.props.strs(kOfxParamPropChoiceOption);
                (b.min, b.max) = (0.0, b.choices.len().saturating_sub(1) as f64);
                b.animates = false;
                out.push(b);
            }
            "OfxParamTypeRGB" | "OfxParamTypeRGBA" | "OfxParamTypeDouble2D" | "OfxParamTypeInteger2D" | "OfxParamTypeDouble3D" | "OfxParamTypeInteger3D" => {
                let kind = if p.is_int() { ParamKind::Int } else { ParamKind::Float };
                let comp = ["R", "G", "B", "A"];
                let xyz = ["X", "Y", "Z"];
                for (i, k) in p.keys().into_iter().enumerate() {
                    let sub = if p.ty.starts_with("OfxParamTypeRGB") { comp[i] } else { xyz[i] };
                    let mut b = base(k, format!("{label} {sub}"), kind, i);
                    b.group = label.clone();
                    out.push(b);
                }
            }
            "OfxParamTypeString" => {
                let mode = p.props.get_str(kOfxParamPropStringMode, 0).unwrap_or_default();
                if mode == kOfxParamStringIsLabel.trim_end_matches('\0') {
                    continue;
                }
                let kind = if mode == kOfxParamStringIsFilePath.trim_end_matches('\0') {
                    ParamKind::Path
                } else if mode == kOfxParamStringIsDirectoryPath.trim_end_matches('\0') {
                    ParamKind::Folder
                } else {
                    ParamKind::Text
                };
                let mut b = base(p.name.clone(), label, kind, 0);
                b.default_text = p.props.get_str(kOfxParamPropDefault, 0).unwrap_or_default();
                b.animates = false;
                out.push(b);
            }
            _ => {}
        }
    }
    out
}

/// DLL（`.ofx`）の中のプラグインを調べる
pub fn inspect(path: &Path) -> Result<Vec<PluginInfo>> {
    let list = module(path)?;
    let mut out = Vec::new();
    for (id, p) in list {
        let pl = unsafe { &*p };
        let mut info = PluginInfo {
            id: format!("ofx:{id}"),
            format: Format::Ofx,
            kind: Kind::VideoEffect,
            name: id.clone(),
            vendor: String::new(),
            version: format!("{}.{}", pl.pluginVersionMajor, pl.pluginVersionMinor),
            description: String::new(),
            path: path.to_path_buf(),
            bundle: bundle_of(path),
            params: Vec::new(),
            has_gui: false,
            channels: (0, 0),
            latency: 0,
            ara: false,
            details: vec![(nt!("API の版").into(), pl.apiVersion.to_string())],
            file_params: Vec::new(), language: String::new(), translations: Default::default(),
        };
        match load(path, &id) {
            Ok(l) => {
                let l = l.lock().unwrap();
                info.name = l.desc.props.get_str(kOfxPropLabel, 0).filter(|s| !s.is_empty()).unwrap_or(id.clone());
                info.description = l.desc.props.get_str(kOfxPropPluginDescription, 0).unwrap_or_default();
                info.vendor = l.desc.props.get_str(kOfxImageEffectPluginPropGrouping, 0).unwrap_or_default();
                info.params = param_infos(&l.ctx_desc);
                info.details.push((nt!("コンテキスト").into(), l.context.trim_start_matches("OfxImageEffectContext").to_string()));
                info.details.push((nt!("画素").into(), if l.float { "32-bit float".into() } else { "8-bit".into() }));
                info.details.push((nt!("色の管理").into(), l.cm.map(|c| c.label().to_string()).unwrap_or_else(|| nt!("なし (SDR の BT.709 で渡す)").into())));
            }
            Err(e) => {
                info.kind = Kind::Other;
                info.details.push((nt!("エラー").into(), e));
            }
        }
        out.push(info);
    }
    Ok(out)
}

/// `*.ofx.bundle` の中のファイルなら bundle のフォルダ
fn bundle_of(p: &Path) -> PathBuf {
    p.ancestors().find(|a| a.extension().is_some_and(|e| e.eq_ignore_ascii_case("bundle"))).map(|a| a.to_path_buf()).unwrap_or_else(|| p.to_path_buf())
}

// ---------------------------------------------------------------------------
// インスタンス（映像のエフェクト）
// ---------------------------------------------------------------------------

pub struct OfxVideo {
    loaded: Arc<Mutex<Loaded>>,
    inst: Box<Effect>,
    applied: Applied,
    float: bool,
    created: bool,
    cm: Option<Style>,
    /// 色の管理: 決めたときのタイムラインの色と、渡す色空間・受け取る色空間への変換
    colour: Option<(ColorInfo, Xform, Xform)>,
    serial: Option<Arc<Mutex<()>>>,
    /// 描く列（BeginSequenceRender）を始めたときの倍率。始めていなければ None
    sequence: Option<f64>,
}

unsafe impl Send for OfxVideo {}

impl OfxVideo {
    pub fn new(path: &Path, id: &str) -> Result<OfxVideo> {
        let loaded = load(path, id)?;
        let l = loaded.lock().unwrap();
        let float = l.float;
        let cm = l.cm;
        let mut inst = Box::new(Effect::default());
        inst.props = l.ctx_desc.props.clone();
        inst.props.set_str(kOfxPropType, &[kOfxTypeImageEffectInstance]);
        inst.props.set_str(kOfxImageEffectPropContext, &[&l.context]);
        inst.props.set_int(kOfxPropIsInteractive, &[0]);
        inst.props.set_ptr(kOfxPropInstanceData, 0);
        // 本当の大きさは描くときに入れる（作るときに大きさや位置の既定の値を読むプラグインがある）
        let size = (1920.0, 1080.0);
        inst.props.set_dbl(kOfxImageEffectPropProjectSize, &[size.0, size.1]);
        inst.props.set_dbl(kOfxImageEffectPropProjectExtent, &[size.0, size.1]);
        inst.props.set_dbl(kOfxImageEffectPropProjectOffset, &[0.0, 0.0]);
        inst.props.set_dbl(kOfxImageEffectPropProjectPixelAspectRatio, &[1.0]);
        inst.props.set_dbl(kOfxImageEffectInstancePropEffectDuration, &[1e6]);
        inst.props.set_int(kOfxImageEffectInstancePropSequentialRender, &[0]);
        inst.props.set_dbl(kOfxImageEffectPropFrameRate, &[30.0]);
        if let Some(c) = cm {
            let st = match c {
                Style::Basic => kOfxImageEffectColourManagementBasic,
                Style::Core => kOfxImageEffectColourManagementCore,
            };
            inst.props.set_str(kOfxImageEffectPropColourManagementStyle, &[st]);
            inst.props.set_str(kOfxImageEffectPropColourManagementConfig, &[kOfxConfigIdentifier]);
        }
        inst.params.props = l.ctx_desc.params.props.clone();
        for p in &l.ctx_desc.params.params {
            let mut q = p.clone();
            q.props.set_str(kOfxPropType, &[kOfxTypeParameterInstance]);
            q.reset_to_default();
            inst.params.params.push(q);
        }
        let mut applied = Applied::default();
        inst.params.resize(&mut applied, size);
        let depth = if float { kOfxBitDepthFloat } else { kOfxBitDepthByte };
        for c in &l.ctx_desc.clips {
            let mut k = Box::new(Clip { name: c.name.clone(), props: c.props.clone(), float, ..Default::default() });
            let connected = c.name == "Source" || c.name == "Output";
            k.props.set_int(kOfxImageClipPropConnected, &[connected as i32]);
            for key in [kOfxImageEffectPropPixelDepth, kOfxImageClipPropUnmappedPixelDepth] {
                k.props.set_str(key, &[depth]);
            }
            for key in [kOfxImageEffectPropComponents, kOfxImageClipPropUnmappedComponents] {
                k.props.set_str(key, &[kOfxImageComponentRGBA]);
            }
            k.props.set_str(kOfxImageEffectPropPreMultiplication, &[kOfxImageUnPreMultiplied]);
            k.props.set_dbl(kOfxImagePropPixelAspectRatio, &[1.0]);
            k.props.set_dbl(kOfxImageEffectPropFrameRate, &[30.0]);
            k.props.set_dbl(kOfxImageEffectPropUnmappedFrameRate, &[30.0]);
            k.props.set_dbl(kOfxImageEffectPropFrameRange, &[0.0, 1e6]);
            k.props.set_dbl(kOfxImageEffectPropUnmappedFrameRange, &[0.0, 1e6]);
            k.props.set_str(kOfxImageClipPropFieldOrder, &[kOfxImageFieldNone]);
            k.props.set_int(kOfxImageClipPropContinuousSamples, &[0]);
            k.props.set_int(kOfxImageEffectFrameVarying, &[1]);
            inst.clips.push(k);
        }
        let p = l.plugin;
        let serial = l.serial.clone();
        drop(l);
        let turn = serial.as_ref().map(|m| m.lock().unwrap_or_else(|e| e.into_inner()));
        let s = call(p, kOfxActionCreateInstance, &mut *inst as *mut Effect as *const c_void, std::ptr::null_mut(), std::ptr::null_mut());
        if !ok(s) {
            return Err(tf!("エフェクトを作れませんでした (CreateInstance {s})"));
        }
        drop(turn);
        Ok(OfxVideo { loaded, inst, applied, float, created: true, cm, colour: None, serial, sequence: None })
    }

    /// 描く列の始め・終わりを知らせる（`Render` は必ずこの間に呼ぶ決まり）。対応していないプラグインの答えは気にしない
    fn sequence(&mut self, p: *const OfxPlugin, begin: Option<f64>) {
        let Some(scale) = begin.or(self.sequence) else { return };
        let mut a = PropSet::default();
        a.set_dbl(kOfxImageEffectPropFrameRange, &[0.0, 1e6]);
        a.set_dbl(kOfxImageEffectPropFrameStep, &[1.0]);
        a.set_int(kOfxPropIsInteractive, &[0]);
        a.set_dbl(kOfxImageEffectPropRenderScale, &[scale, scale]);
        a.set_int(kOfxImageEffectPropSequentialRenderStatus, &[0]);
        a.set_int(kOfxImageEffectPropInteractiveRenderStatus, &[0]);
        let action = if begin.is_some() { kOfxImageEffectActionBeginSequenceRender } else { kOfxImageEffectActionEndSequenceRender };
        call(p, action, &mut *self.inst as *mut Effect as *const c_void, a.handle(), std::ptr::null_mut());
        self.sequence = begin;
    }

    /// 色の管理: タイムラインの色が変わったら、渡す色空間（GetClipPreferences）と出力の色空間（GetOutputColourspace）を聞き直す
    fn colour_for(&mut self, tl: &ColorInfo) -> Option<(Xform, Xform)> {
        let style = self.cm?;
        if let Some((c, a, b)) = &self.colour
            && c == tl
        {
            return Some((a.clone(), b.clone()));
        }
        let p = self.loaded.lock().unwrap().plugin;
        let me = &mut *self.inst as *mut Effect as *const c_void;
        let depth = if self.float { kOfxBitDepthFloat } else { kOfxBitDepthByte };
        // 頼まれた色空間（GetClipPreferences の出力。クリップの名前を後ろに付けた鍵）
        let mut out = PropSet::default();
        for c in &self.inst.clips {
            out.set_str(&format!("OfxImageClipPropComponents_{}", c.name), &[kOfxImageComponentRGBA]);
            out.set_str(&format!("OfxImageClipPropDepth_{}", c.name), &[depth]);
            out.set_dbl(&format!("OfxImageClipPropPAR_{}", c.name), &[1.0]);
            if c.name != "Output" {
                out.set_str(&format!("OfxImageClipPropPreferredColourspaces_{}", c.name), &[]);
            }
        }
        out.set_dbl(kOfxImageEffectPropFrameRate, &[self.inst.props.get_dbl(kOfxImageEffectPropFrameRate, 0).unwrap_or(30.0)]);
        out.set_str(kOfxImageClipPropFieldOrder, &[kOfxImageFieldNone]);
        out.set_str(kOfxImageEffectPropPreMultiplication, &[kOfxImageUnPreMultiplied]);
        out.set_int(kOfxImageClipPropContinuousSamples, &[0]);
        out.set_int(kOfxImageEffectFrameVarying, &[1]);
        call(p, kOfxImageEffectActionGetClipPreferences, me, std::ptr::null_mut(), out.handle());
        let mut preferred = out.strs("OfxImageClipPropPreferredColourspaces_Source");
        if let Some(src) = self.inst.clips.iter().find(|c| c.name == "Source")
            && preferred.iter().all(|s| s.is_empty())
        {
            preferred = src.props.strs(kOfxImageClipPropPreferredColourspaces);
        }
        preferred.retain(|s| !s.is_empty());
        let (src_name, src_space) = colour::choose(&preferred, tl, style);
        for c in self.inst.clips.iter_mut().filter(|c| c.name != "Output") {
            c.props.set_str(kOfxImageClipPropColourspace, &[&src_name]);
        }
        // 出力の色空間（既定は入力と同じ）
        let native = colour::native_name(tl, style);
        let mut inp = PropSet::default();
        inp.set_str(kOfxImageClipPropPreferredColourspaces, &[native, &src_name]);
        let mut o = PropSet::default();
        let s = call(p, kOfxImageEffectActionGetOutputColourspace, me, inp.handle(), o.handle());
        let (out_name, out_space): (String, Space) = match o.get_str(kOfxImageClipPropColourspace, 0) {
            Some(n) if s == kOfxStatOK => match n.strip_prefix("OfxColourspace_") {
                Some(_) => (src_name.clone(), src_space),
                None => match colour::space_of(&n, tl) {
                    Some(sp) => (n, sp),
                    None => (src_name.clone(), src_space),
                },
            },
            _ => (src_name.clone(), src_space),
        };
        if let Some(c) = self.inst.clips.iter_mut().find(|c| c.name == "Output") {
            c.props.set_str(kOfxImageClipPropColourspace, &[&out_name]);
        }
        let n = colour::native(tl);
        let a = Xform::new(n, src_space);
        let b = Xform::new(out_space, n);
        self.colour = Some((*tl, a.clone(), b.clone()));
        Some((a, b))
    }

}

impl Drop for OfxVideo {
    fn drop(&mut self) {
        if self.created {
            let p = self.loaded.lock().unwrap().plugin;
            let serial = self.serial.clone();
            let _turn = serial.as_ref().map(|m| m.lock().unwrap_or_else(|e| e.into_inner()));
            self.sequence(p, None);
            call(p, kOfxActionDestroyInstance, &mut *self.inst as *mut Effect as *const c_void, std::ptr::null_mut(), std::ptr::null_mut());
        }
    }
}

impl VideoEffect for OfxVideo {
    fn render(&mut self, img: &mut Image, ctx: &VideoCtx) -> Result<()> {
        let (w, h) = (img.width, img.height);
        let rate = if ctx.frame_rate > 0.0 { ctx.frame_rate } else { 30.0 };
        let time = (ctx.time * rate).round();
        // 画像は素材を `render_scale` 倍にしたもの（プレビューは縮めて渡す）。正規の座標（プロジェクトの大きさ）は素材の元の解像度にし、
        // RenderScale で倍率を伝える（画素の単位の値を倍率に合わせて換算するプラグインは、プレビューと書き出しで同じ見た目になる）
        let scale = if ctx.render_scale > 0.0 { ctx.render_scale } else { 1.0 };
        let (pw, ph) = ((w as f64 / scale).round(), (h as f64 / scale).round());
        self.inst.params.resize(&mut self.applied, (pw, ph));
        self.inst.params.apply(&mut self.applied, ctx.values, ctx.text);
        self.inst.props.set_dbl(kOfxImageEffectPropProjectSize, &[pw, ph]);
        self.inst.props.set_dbl(kOfxImageEffectPropProjectExtent, &[pw, ph]);
        self.inst.props.set_dbl(kOfxImageEffectPropProjectOffset, &[0.0, 0.0]);
        self.inst.props.set_dbl(kOfxImageEffectPropFrameRate, &[rate]);
        for c in self.inst.clips.iter_mut() {
            c.props.set_dbl(kOfxImageEffectPropFrameRate, &[rate]);
            c.props.set_dbl(kOfxImageEffectPropUnmappedFrameRate, &[rate]);
        }
        let serial = self.serial.clone();
        let _turn = serial.as_ref().map(|m| m.lock().unwrap_or_else(|e| e.into_inner()));
        let bpp = if self.float { 16 } else { 4 };
        let row = w as usize * 4;
        // 色の管理: タイムラインの信号 → プラグインが頼んだ色空間（変換しないときは None）
        let xf = self.colour_for(&ctx.color).filter(|(a, b)| !a.is_identity() || !b.is_identity());
        // float のプラグインには画像の深さの精度のまま（16 ビットの画像は 16 ビットの精度で）渡す（A100）
        let mut fsrc = Vec::new();
        let mut bsrc = Vec::new();
        if self.float || xf.is_some() {
            img.to_f32(&mut fsrc);
            if let Some((a, _)) = &xf {
                a.apply(&mut fsrc);
            }
        }
        if !self.float {
            bsrc = if xf.is_some() { fsrc.iter().map(|v| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8).collect() } else { img.to_u8() };
        }
        for c in self.inst.clips.iter_mut() {
            c.w = w;
            c.h = h;
            c.float = self.float;
            c.scale = scale;
            c.data.clear();
            c.data.resize(w as usize * h as usize * bpp, 0);
            if c.name == "Source" {
                // 下の行から並べる
                for y in 0..h as usize {
                    if self.float {
                        let src = &fsrc[(h as usize - 1 - y) * row..][..row];
                        let dst = &mut c.data[y * w as usize * 16..][..w as usize * 16];
                        for (i, v) in src.iter().enumerate() {
                            dst[i * 4..i * 4 + 4].copy_from_slice(&v.to_ne_bytes());
                        }
                    } else {
                        c.data[y * row..][..row].copy_from_slice(&bsrc[(h as usize - 1 - y) * row..][..row]);
                    }
                }
            }
        }
        let p = self.loaded.lock().unwrap().plugin;
        if self.sequence != Some(scale) {
            self.sequence(p, None);
            self.sequence(p, Some(scale));
        }
        let mut a = PropSet::default();
        a.set_dbl(kOfxPropTime, &[time]);
        a.set_str(kOfxImageEffectPropFieldToRender, &[kOfxImageFieldNone]);
        a.set_int(kOfxImageEffectPropRenderWindow, &[0, 0, w as i32, h as i32]);
        a.set_dbl(kOfxImageEffectPropRenderScale, &[scale, scale]);
        a.set_int(kOfxImageEffectPropSequentialRenderStatus, &[0]);
        a.set_int(kOfxImageEffectPropInteractiveRenderStatus, &[0]);
        a.set_int(kOfxImageEffectPropRenderQualityDraft, &[0]);
        let s = call(p, kOfxImageEffectActionRender, &mut *self.inst as *mut Effect as *const c_void, a.handle(), std::ptr::null_mut());
        if !ok(s) {
            return Err(tf!("エフェクトの描画に失敗しました (Render {s})"));
        }
        let Some(out) = self.inst.clips.iter().find(|c| c.name == "Output") else { return Err(tr!("出力のクリップがありません").into()) };
        for y in 0..h as usize {
            if self.float {
                let dst = &mut fsrc[(h as usize - 1 - y) * row..][..row];
                let src = &out.data[y * w as usize * 16..][..w as usize * 16];
                for (i, d) in dst.iter_mut().enumerate() {
                    *d = f32::from_ne_bytes(src[i * 4..i * 4 + 4].try_into().unwrap());
                }
            } else {
                bsrc[(h as usize - 1 - y) * row..][..row].copy_from_slice(&out.data[y * row..][..row]);
            }
        }
        if let Some((_, b)) = &xf {
            if !self.float {
                fsrc = bsrc.iter().map(|&v| v as f32 / 255.0).collect();
            }
            b.apply(&mut fsrc);
            img.set_f32(&fsrc);
        } else if self.float {
            img.set_f32(&fsrc);
        } else {
            img.set_u8(&bsrc);
        }
        Ok(())
    }

    fn hdr_aware(&self) -> bool {
        self.cm.is_some()
    }
}

#[cfg(test)]
mod list_tests {
    use super::*;

    /// 割合で書かれた位置の既定の値は素材の大きさに直し、範囲のない値は広く選べる。値がなくなったら（元に戻す）入れる前の値に戻る
    #[test]
    fn normalised_defaults_ranges_and_undo() {
        let mut e = Effect::default();
        let set = &mut e.params as *mut ParamSet as OfxParamSetHandle;
        let c = |s: &str| CString::new(s.trim_end_matches('\0')).unwrap();
        for (ty, n) in [("OfxParamTypeDouble2D", "center"), ("OfxParamTypeDouble", "radius"), ("OfxParamTypeString", "label")] {
            assert_eq!(unsafe { p_define(set, c(ty).as_ptr(), c(n).as_ptr(), std::ptr::null_mut()) }, kOfxStatOK);
        }
        let p = &mut e.params.params;
        p[0].props.set_str(kOfxParamPropDefaultCoordinateSystem, &[kOfxParamCoordinatesNormalised]);
        p[0].props.set_dbl(kOfxParamPropDefault, &[0.5, 0.25]);
        p[1].props.set_dbl(kOfxParamPropDefault, &[2500.0]);
        p.iter_mut().for_each(|p| p.reset_to_default());
        let info = param_infos(&e);
        assert_eq!((info[1].frac, info[1].clone().sized((1920.0, 1080.0)).default), (2, 270.0));
        assert!(info[0].min <= -3840.0 && info[0].max >= 3840.0);
        assert_eq!((info[2].min, info[2].max, info[2].frac), (-1000.0, 2500.0, 0));

        let mut b = Applied::default();
        let none = (BTreeMap::new(), BTreeMap::new());
        e.params.resize(&mut b, (1920.0, 1080.0));
        e.params.apply(&mut b, &none.0, &none.1);
        assert_eq!(e.params.params[0].value, [960.0, 270.0]);
        // x だけ変えて、途中で素材の大きさが変わり、元に戻す
        e.params.apply(&mut b, &[("center.x".to_string(), 10.0), ("radius".to_string(), 3.0)].into(), &[("label".to_string(), "a".to_string())].into());
        e.params.resize(&mut b, (3840.0, 2160.0));
        assert_eq!(e.params.params[0].value, [10.0, 540.0]);
        assert_eq!(e.params.params[2].text.to_str(), Ok("a"));
        e.params.apply(&mut b, &none.0, &none.1);
        assert_eq!(e.params.params[0].value, [1920.0, 540.0]);
        assert_eq!(e.params.params[1].value, [2500.0]);
        assert_eq!(e.params.params[2].text.to_str(), Ok(""));
    }

    /// 公式の C++ の部品 (Support ライブラリ) と同じ順で、選択肢・ページの中身を「今の個数」を聞いてから足す
    #[test]
    fn support_library_can_append_to_lists() {
        let mut e = Effect::default();
        let set = &mut e.params as *mut ParamSet as OfxParamSetHandle;
        let c = |s: &str| CString::new(s.trim_end_matches('\0')).unwrap();
        for (ty, key) in [("OfxParamTypeChoice", kOfxParamPropChoiceOption), ("OfxParamTypeStrChoice", kOfxParamPropChoiceEnum), ("OfxParamTypePage", kOfxParamPropPageChild)] {
            let mut h: OfxPropertySetHandle = std::ptr::null_mut();
            let (cty, cname, ckey) = (c(ty), c(ty), c(key));
            unsafe {
                assert_eq!(p_define(set, cty.as_ptr(), cname.as_ptr(), &mut h), kOfxStatOK);
                for (i, v) in ["a", "b"].iter().enumerate() {
                    let mut n = -1;
                    assert_eq!(prop_get_dimension(h, ckey.as_ptr(), &mut n), kOfxStatOK, "{key}");
                    assert_eq!(n, i as c_int);
                    let cv = c(v);
                    assert_eq!(prop_set_string(h, ckey.as_ptr(), n, cv.as_ptr()), kOfxStatOK);
                }
            }
            assert_eq!(e.params.params.last().unwrap().props.strs(key), ["a", "b"]);
        }
    }
}
