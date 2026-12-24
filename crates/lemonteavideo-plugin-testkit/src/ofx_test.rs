//! 試験用の OpenFX プラグイン「試験用の反転」: out = mix(src, 1 - src, amount) × tint（RGB。アルファはそのまま）

use crate::ofx_abi::*;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::sync::atomic::{AtomicPtr, Ordering};

pub const ID: &str = "jp.lemonkaju.test.invert";

static HOST: AtomicPtr<OfxHost> = AtomicPtr::new(std::ptr::null_mut());

/// 描いたときにホストから受け取った (RenderScale, プロジェクトの幅, 画像の幅)（試験で倍率の伝わり方を確かめる）
pub static RENDERS: std::sync::Mutex<Vec<(f64, f64, i32)>> = std::sync::Mutex::new(Vec::new());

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
        (s.prop.propSetString)(p, c(kOfxPropLabel), 0, c"Test Invert".as_ptr());
        (s.prop.propSetString)(p, c(kOfxImageEffectPluginPropGrouping), 0, c"LemonKaju".as_ptr());
        (s.prop.propSetString)(p, c(kOfxImageEffectPropSupportedContexts), 0, c(kOfxImageEffectContextFilter));
        (s.prop.propSetString)(p, c(kOfxImageEffectPropSupportedPixelDepths), 0, c(kOfxBitDepthByte));
        (s.prop.propSetString)(p, c(kOfxImageEffectPropSupportedPixelDepths), 1, c(kOfxBitDepthFloat));
        (s.prop.propSetInt)(p, c(kOfxImageEffectPropSupportsTiles), 0, 0);
    }
    kOfxStatOK
}

unsafe fn describe_in_context(s: &Suites, h: OfxImageEffectHandle) -> OfxStatus {
    let mut cp: OfxPropertySetHandle = std::ptr::null_mut();
    unsafe {
        (s.ie.clipDefine)(h, c(kOfxImageEffectSimpleSourceClipName), &mut cp);
        (s.prop.propSetString)(cp, c(kOfxImageEffectPropSupportedComponents), 0, c(kOfxImageComponentRGBA));
        (s.ie.clipDefine)(h, c(kOfxImageEffectOutputClipName), &mut cp);
        (s.prop.propSetString)(cp, c(kOfxImageEffectPropSupportedComponents), 0, c(kOfxImageComponentRGBA));
        let mut ps: OfxParamSetHandle = std::ptr::null_mut();
        (s.ie.getParamSet)(h, &mut ps);
        let mut pp: OfxPropertySetHandle = std::ptr::null_mut();
        (s.par.paramDefine)(ps, c(kOfxParamTypeDouble), c"amount".as_ptr(), &mut pp);
        (s.prop.propSetString)(pp, c(kOfxPropLabel), 0, c"Amount".as_ptr());
        (s.prop.propSetDouble)(pp, c(kOfxParamPropDefault), 0, 1.0);
        (s.prop.propSetDouble)(pp, c(kOfxParamPropMin), 0, 0.0);
        (s.prop.propSetDouble)(pp, c(kOfxParamPropMax), 0, 1.0);
        (s.prop.propSetDouble)(pp, c(kOfxParamPropDisplayMin), 0, 0.0);
        (s.prop.propSetDouble)(pp, c(kOfxParamPropDisplayMax), 0, 1.0);
        (s.par.paramDefine)(ps, c(kOfxParamTypeRGB), c"tint".as_ptr(), &mut pp);
        (s.prop.propSetString)(pp, c(kOfxPropLabel), 0, c"Tint".as_ptr());
        let d = [1.0f64, 1.0, 1.0];
        (s.prop.propSetDoubleN)(pp, c(kOfxParamPropDefault), 3, d.as_ptr());
        (s.par.paramDefine)(ps, c(kOfxParamTypeBoolean), c"enabled".as_ptr(), &mut pp);
        (s.prop.propSetString)(pp, c(kOfxPropLabel), 0, c"Enabled".as_ptr());
        (s.prop.propSetInt)(pp, c(kOfxParamPropDefault), 0, 1);
    }
    kOfxStatOK
}

unsafe fn get_image(s: &Suites, clip: OfxImageClipHandle, t: f64) -> Option<(OfxPropertySetHandle, *mut u8, [c_int; 4], c_int, bool)> {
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
        let mut depth: *mut c_char = std::ptr::null_mut();
        (s.prop.propGetString)(img, c(kOfxImageEffectPropPixelDepth), 0, &mut depth);
        Some((img, data as *mut u8, b, rb, eq(depth, kOfxBitDepthFloat)))
    }
}

unsafe fn render(s: &Suites, h: OfxImageEffectHandle, args: OfxPropertySetHandle) -> OfxStatus {
    unsafe {
        let mut t = 0.0;
        (s.prop.propGetDouble)(args, c(kOfxPropTime), 0, &mut t);
        let mut ps: OfxParamSetHandle = std::ptr::null_mut();
        (s.ie.getParamSet)(h, &mut ps);
        let mut pa: OfxParamHandle = std::ptr::null_mut();
        let mut pt: OfxParamHandle = std::ptr::null_mut();
        let mut pe: OfxParamHandle = std::ptr::null_mut();
        (s.par.paramGetHandle)(ps, c"amount".as_ptr(), &mut pa, std::ptr::null_mut());
        (s.par.paramGetHandle)(ps, c"tint".as_ptr(), &mut pt, std::ptr::null_mut());
        (s.par.paramGetHandle)(ps, c"enabled".as_ptr(), &mut pe, std::ptr::null_mut());
        // 可変長引数で読む（ホストの読み方を確かめる）
        let mut amount = 0.0f64;
        (s.par.paramGetValueAtTime)(pa, t, &mut amount as *mut f64);
        let (mut r, mut g, mut b) = (0.0f64, 0.0f64, 0.0f64);
        (s.par.paramGetValueAtTime)(pt, t, &mut r as *mut f64, &mut g as *mut f64, &mut b as *mut f64);
        let mut en: c_int = 0;
        (s.par.paramGetValue)(pe, &mut en as *mut c_int);
        if en == 0 {
            amount = 0.0;
        }
        let tint = [r as f32, g as f32, b as f32];
        let (mut src_c, mut dst_c): (OfxImageClipHandle, OfxImageClipHandle) = (std::ptr::null_mut(), std::ptr::null_mut());
        (s.ie.clipGetHandle)(h, c(kOfxImageEffectSimpleSourceClipName), &mut src_c, std::ptr::null_mut());
        (s.ie.clipGetHandle)(h, c(kOfxImageEffectOutputClipName), &mut dst_c, std::ptr::null_mut());
        let Some((si, sd, sb, srb, float)) = get_image(s, src_c, t) else { return kOfxStatFailed };
        let Some((di, dd, db, drb, _)) = get_image(s, dst_c, t) else {
            (s.ie.clipReleaseImage)(si);
            return kOfxStatFailed;
        };
        {
            let mut rs = [1.0f64; 2];
            (s.prop.propGetDouble)(args, c(kOfxImageEffectPropRenderScale), 0, &mut rs[0]);
            let mut props: OfxPropertySetHandle = std::ptr::null_mut();
            (s.ie.getPropertySet)(h, &mut props);
            let mut pw = 0.0f64;
            (s.prop.propGetDouble)(props, c(kOfxImageEffectPropProjectSize), 0, &mut pw);
            if let Ok(mut v) = RENDERS.lock() {
                if v.len() > 4096 {
                    v.clear();
                }
                v.push((rs[0], pw, sb[2] - sb[0]));
            }
        }
        let w = (db[2] - db[0]).min(sb[2] - sb[0]) as usize;
        let hh = (db[3] - db[1]).min(sb[3] - sb[1]) as usize;
        let a = amount as f32;
        for y in 0..hh {
            let srow = sd.offset(y as isize * srb as isize);
            let drow = dd.offset(y as isize * drb as isize);
            for x in 0..w {
                if float {
                    let sp = srow.add(x * 16) as *const f32;
                    let dp = drow.add(x * 16) as *mut f32;
                    for k in 0..3 {
                        let v = *sp.add(k);
                        *dp.add(k) = (v + (1.0 - 2.0 * v) * a) * tint[k];
                    }
                    *dp.add(3) = *sp.add(3);
                } else {
                    let sp = srow.add(x * 4);
                    let dp = drow.add(x * 4);
                    for k in 0..3 {
                        let v = *sp.add(k) as f32 / 255.0;
                        *dp.add(k) = (((v + (1.0 - 2.0 * v) * a) * tint[k]).clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                    }
                    *dp.add(3) = *sp.add(3);
                }
            }
        }
        (s.ie.clipReleaseImage)(si);
        (s.ie.clipReleaseImage)(di);
    }
    kOfxStatOK
}

unsafe extern "C" fn main_entry(action: *const c_char, handle: *const c_void, in_args: OfxPropertySetHandle, _out: OfxPropertySetHandle) -> OfxStatus {
    let Some(s) = suites() else { return kOfxStatErrMissingHostFeature };
    let h = handle as OfxImageEffectHandle;
    unsafe {
        if eq(action, kOfxActionDescribe) {
            describe(&s, h)
        } else if eq(action, kOfxImageEffectActionDescribeInContext) {
            describe_in_context(&s, h)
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
    pluginIdentifier: c"jp.lemonkaju.test.invert".as_ptr(),
    pluginVersionMajor: 1,
    pluginVersionMinor: 0,
    setHost: Some(set_host),
    mainEntry: Some(main_entry),
});

#[unsafe(no_mangle)]
pub extern "C" fn OfxGetNumberOfPlugins() -> c_int {
    1
}

#[unsafe(no_mangle)]
pub extern "C" fn OfxGetPlugin(n: c_int) -> *mut OfxPlugin {
    if n == 0 { &PLUGIN.0 as *const OfxPlugin as *mut OfxPlugin } else { std::ptr::null_mut() }
}

/// 試験から登録するための関数の型（`unsafe extern "C"`）
pub unsafe extern "C" fn count() -> c_int {
    OfxGetNumberOfPlugins()
}
pub unsafe extern "C" fn get(n: c_int) -> *mut OfxPlugin {
    OfxGetPlugin(n)
}
