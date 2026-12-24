//! 試験用の OpenFX プラグイン「試験用の色の管理」: 色の管理（OpenFX 1.5）の Core の方式を宣言し、Source に色空間の一覧
//! （`PREFERRED`）を頼む。描くときは受け取った色空間の名前を `SEEN` に書き、RGB に gain を掛ける（float だけ）。
//! 出力の色空間は `OUTPUT` が空なら既定（入力と同じ）、そうでなければその名前を答える

use crate::ofx_abi::*;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::sync::Mutex;
use std::sync::atomic::{AtomicPtr, Ordering};

pub const ID: &str = "jp.lemonkaju.test.cmgain";

static HOST: AtomicPtr<OfxHost> = AtomicPtr::new(std::ptr::null_mut());

/// Source に頼む色空間（順に）
pub static PREFERRED: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());
/// 出力の色空間（空なら既定）
pub static OUTPUT: Mutex<&'static str> = Mutex::new("");
/// 描いたときに Source のクリップにあった色空間の名前
pub static SEEN: Mutex<Vec<String>> = Mutex::new(Vec::new());

struct Suites {
    prop: &'static OfxPropertySuiteV1,
    ie: &'static OfxImageEffectSuiteV1,
    par: &'static OfxParameterSuiteV1,
}

fn suites() -> Option<Suites> {
    let h = unsafe { HOST.load(Ordering::Acquire).as_ref()? };
    let f = h.fetchSuite?;
    unsafe {
        Some(Suites {
            prop: (f(h.host, c(kOfxPropertySuite), 1) as *const OfxPropertySuiteV1).as_ref()?,
            ie: (f(h.host, c(kOfxImageEffectSuite), 1) as *const OfxImageEffectSuiteV1).as_ref()?,
            par: (f(h.host, c(kOfxParameterSuite), 1) as *const OfxParameterSuiteV1).as_ref()?,
        })
    }
}

unsafe extern "C" fn set_host(h: *mut OfxHost) {
    HOST.store(h, Ordering::Release);
}

fn eq(a: *const c_char, b: &str) -> bool {
    unsafe { CStr::from_ptr(a) }.to_bytes() == b.trim_end_matches('\0').as_bytes()
}

unsafe fn describe(s: &Suites, h: OfxImageEffectHandle) -> OfxStatus {
    let mut p: OfxPropertySetHandle = std::ptr::null_mut();
    unsafe {
        (s.ie.getPropertySet)(h, &mut p);
        (s.prop.propSetString)(p, c(kOfxPropLabel), 0, c"Test Colour Gain".as_ptr());
        (s.prop.propSetString)(p, c(kOfxImageEffectPropSupportedContexts), 0, c(kOfxImageEffectContextFilter));
        (s.prop.propSetString)(p, c(kOfxImageEffectPropSupportedPixelDepths), 0, c(kOfxBitDepthFloat));
        (s.prop.propSetString)(p, c(kOfxImageEffectPropColourManagementStyle), 0, c(kOfxImageEffectColourManagementCore));
        (s.prop.propSetString)(p, c(kOfxImageEffectPropColourManagementAvailableConfigs), 0, c(kOfxConfigIdentifier));
    }
    kOfxStatOK
}

unsafe fn describe_in_context(s: &Suites, h: OfxImageEffectHandle) -> OfxStatus {
    let mut cp: OfxPropertySetHandle = std::ptr::null_mut();
    unsafe {
        (s.ie.clipDefine)(h, c(kOfxImageEffectSimpleSourceClipName), &mut cp);
        (s.ie.clipDefine)(h, c(kOfxImageEffectOutputClipName), &mut cp);
        let mut ps: OfxParamSetHandle = std::ptr::null_mut();
        (s.ie.getParamSet)(h, &mut ps);
        let mut pp: OfxPropertySetHandle = std::ptr::null_mut();
        (s.par.paramDefine)(ps, c(kOfxParamTypeDouble), c"gain".as_ptr(), &mut pp);
        (s.prop.propSetDouble)(pp, c(kOfxParamPropDefault), 0, 0.5);
    }
    kOfxStatOK
}

unsafe fn clip_prefs(s: &Suites, out: OfxPropertySetHandle) -> OfxStatus {
    let list = PREFERRED.lock().unwrap().clone();
    for (i, n) in list.iter().enumerate() {
        let n = CString::new(*n).unwrap();
        unsafe { (s.prop.propSetString)(out, c"OfxImageClipPropPreferredColourspaces_Source".as_ptr(), i as c_int, n.as_ptr()) };
    }
    kOfxStatOK
}

unsafe fn output_colourspace(s: &Suites, out: OfxPropertySetHandle) -> OfxStatus {
    let o = *OUTPUT.lock().unwrap();
    if o.is_empty() {
        return kOfxStatReplyDefault;
    }
    let n = CString::new(o).unwrap();
    unsafe { (s.prop.propSetString)(out, c(kOfxImageClipPropColourspace), 0, n.as_ptr()) };
    kOfxStatOK
}

unsafe fn image(s: &Suites, clip: OfxImageClipHandle, t: f64) -> Option<(OfxPropertySetHandle, *mut u8, [c_int; 4], c_int)> {
    let mut img: OfxPropertySetHandle = std::ptr::null_mut();
    unsafe {
        if (s.ie.clipGetImage)(clip, t, std::ptr::null(), &mut img) != kOfxStatOK {
            return None;
        }
        let mut data: *mut c_void = std::ptr::null_mut();
        (s.prop.propGetPointer)(img, c(kOfxImagePropData), 0, &mut data);
        let mut b = [0 as c_int; 4];
        (s.prop.propGetIntN)(img, c(kOfxImagePropBounds), 4, b.as_mut_ptr());
        let mut rb: c_int = 0;
        (s.prop.propGetInt)(img, c(kOfxImagePropRowBytes), 0, &mut rb);
        Some((img, data as *mut u8, b, rb))
    }
}

unsafe fn render(s: &Suites, h: OfxImageEffectHandle, args: OfxPropertySetHandle) -> OfxStatus {
    unsafe {
        let mut t = 0.0;
        (s.prop.propGetDouble)(args, c(kOfxPropTime), 0, &mut t);
        let mut ps: OfxParamSetHandle = std::ptr::null_mut();
        (s.ie.getParamSet)(h, &mut ps);
        let mut pg: OfxParamHandle = std::ptr::null_mut();
        (s.par.paramGetHandle)(ps, c"gain".as_ptr(), &mut pg, std::ptr::null_mut());
        let mut gain = 0.0f64;
        (s.par.paramGetValueAtTime)(pg, t, &mut gain as *mut f64);
        let (mut src_c, mut dst_c): (OfxImageClipHandle, OfxImageClipHandle) = (std::ptr::null_mut(), std::ptr::null_mut());
        let mut src_p: OfxPropertySetHandle = std::ptr::null_mut();
        (s.ie.clipGetHandle)(h, c(kOfxImageEffectSimpleSourceClipName), &mut src_c, &mut src_p);
        (s.ie.clipGetHandle)(h, c(kOfxImageEffectOutputClipName), &mut dst_c, std::ptr::null_mut());
        let mut cs: *mut c_char = std::ptr::null_mut();
        let seen = if (s.prop.propGetString)(src_p, c(kOfxImageClipPropColourspace), 0, &mut cs) == kOfxStatOK && !cs.is_null() {
            CStr::from_ptr(cs).to_string_lossy().into_owned()
        } else {
            String::new()
        };
        SEEN.lock().unwrap().push(seen);
        let Some((si, sd, sb, srb)) = image(s, src_c, t) else { return kOfxStatFailed };
        let Some((di, dd, db, drb)) = image(s, dst_c, t) else {
            (s.ie.clipReleaseImage)(si);
            return kOfxStatFailed;
        };
        let w = (db[2] - db[0]).min(sb[2] - sb[0]) as usize;
        let hh = (db[3] - db[1]).min(sb[3] - sb[1]) as usize;
        for y in 0..hh {
            let sp = sd.offset(y as isize * srb as isize) as *const f32;
            let dp = dd.offset(y as isize * drb as isize) as *mut f32;
            for i in 0..w * 4 {
                *dp.add(i) = if i % 4 == 3 { *sp.add(i) } else { *sp.add(i) * gain as f32 };
            }
        }
        (s.ie.clipReleaseImage)(si);
        (s.ie.clipReleaseImage)(di);
    }
    kOfxStatOK
}

unsafe extern "C" fn main_entry(action: *const c_char, handle: *const c_void, in_args: OfxPropertySetHandle, out: OfxPropertySetHandle) -> OfxStatus {
    let Some(s) = suites() else { return kOfxStatErrMissingHostFeature };
    let h = handle as OfxImageEffectHandle;
    unsafe {
        if eq(action, kOfxActionDescribe) {
            describe(&s, h)
        } else if eq(action, kOfxImageEffectActionDescribeInContext) {
            describe_in_context(&s, h)
        } else if eq(action, kOfxImageEffectActionGetClipPreferences) {
            clip_prefs(&s, out)
        } else if eq(action, kOfxImageEffectActionGetOutputColourspace) {
            output_colourspace(&s, out)
        } else if eq(action, kOfxImageEffectActionRender) {
            render(&s, h, in_args)
        } else if eq(action, kOfxActionLoad) || eq(action, kOfxActionUnload) || eq(action, kOfxActionCreateInstance) || eq(action, kOfxActionDestroyInstance) {
            kOfxStatOK
        } else {
            kOfxStatReplyDefault
        }
    }
}

struct P(OfxPlugin);
unsafe impl Sync for P {}

static PLUGIN: P = P(OfxPlugin {
    pluginApi: c"OfxImageEffectPluginAPI".as_ptr(),
    apiVersion: 1,
    pluginIdentifier: c"jp.lemonkaju.test.cmgain".as_ptr(),
    pluginVersionMajor: 1,
    pluginVersionMinor: 0,
    setHost: Some(set_host),
    mainEntry: Some(main_entry),
});

/// 試験から登録するための関数（DLL には出さない）
pub unsafe extern "C" fn count() -> c_int {
    1
}
pub unsafe extern "C" fn get(n: c_int) -> *mut OfxPlugin {
    if n == 0 { &PLUGIN.0 as *const OfxPlugin as *mut OfxPlugin } else { std::ptr::null_mut() }
}
