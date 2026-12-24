//! 映像のエフェクトの見本「反転と明るさ」

use crate::ltv_abi::*;
use std::ffi::c_void;

static PARAMS: [ltv_param_desc; 2] = [
    ltv_param_desc { struct_size: std::mem::size_of::<ltv_param_desc>() as u32, id: c"invert".as_ptr(), name: c"反転".as_ptr(), ty: LTV_PARAM_BOOL, min_value: 0.0, max_value: 1.0, default_value: 1.0, choices: std::ptr::null(), choice_count: 0, default_text: std::ptr::null(), unit: std::ptr::null() },
    ltv_param_desc { struct_size: std::mem::size_of::<ltv_param_desc>() as u32, id: c"brightness".as_ptr(), name: c"明るさ".as_ptr(), ty: LTV_PARAM_FLOAT, min_value: -1.0, max_value: 1.0, default_value: 0.0, choices: std::ptr::null(), choice_count: 0, default_text: std::ptr::null(), unit: std::ptr::null() },
];

/// インスタンス（この見本は状態を持たない。数フレームをまたぐ処理はここに持つ）
struct Inst {
    frames: u64,
}

unsafe extern "C" fn create(_host: *const ltv_host) -> *mut c_void {
    Box::into_raw(Box::new(Inst { frames: 0 })) as *mut c_void
}

unsafe extern "C" fn destroy(i: *mut c_void) {
    if !i.is_null() {
        drop(unsafe { Box::from_raw(i as *mut Inst) });
    }
}

unsafe extern "C" fn render(i: *mut c_void, _info: *const ltv_video_frame_info, params: *const ltv_values, image: *mut ltv_image) -> i32 {
    let (Some(inst), Some(img)) = (unsafe { (i as *mut Inst).as_mut() }, unsafe { image.as_mut() }) else { return LTV_ERROR };
    inst.frames += 1;
    let invert = crate::number(params, "invert", 1.0) >= 0.5;
    let bright = crate::number(params, "brightness", 0.0) as f32;
    for y in 0..img.height as usize {
        let row = unsafe { (img.data as *mut u8).add(y * img.stride as usize) };
        for x in 0..img.width as usize {
            match img.format {
                LTV_PIXEL_RGBA8 => {
                    let p = unsafe { std::slice::from_raw_parts_mut(row.add(x * 4), 4) };
                    for c in p.iter_mut().take(3) {
                        let mut v = *c as f32 / 255.0;
                        if invert {
                            v = 1.0 - v;
                        }
                        *c = ((v + bright).clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                    }
                }
                LTV_PIXEL_RGBA32F => {
                    let p = unsafe { std::slice::from_raw_parts_mut((row as *mut f32).add(x * 4), 4) };
                    for c in p.iter_mut().take(3) {
                        let v = if invert { 1.0 - *c } else { *c };
                        *c = (v + bright).clamp(0.0, 1.0);
                    }
                }
                _ => return LTV_ERROR,
            }
        }
    }
    LTV_OK
}

struct Api(ltv_video_effect);
unsafe impl Sync for Api {}
static API: Api = Api(ltv_video_effect { struct_size: std::mem::size_of::<ltv_video_effect>() as u32, pixel_formats: (1 << LTV_PIXEL_RGBA8) | (1 << LTV_PIXEL_RGBA32F), create: Some(create), destroy: Some(destroy), render: Some(render), color_flags: 0 });

pub static DESC: ltv_plugin_desc = ltv_plugin_desc {
    struct_size: std::mem::size_of::<ltv_plugin_desc>() as u32,
    kind: LTV_KIND_VIDEO_EFFECT,
    id: c"jp.lemonkaju.sample.invert".as_ptr(),
    name: c"反転と明るさ (見本)".as_ptr(),
    vendor: c"LemonKaju".as_ptr(),
    version: c"1.0.0".as_ptr(),
    description: c"色を反転し、明るさを足す。LTV の映像のエフェクトの見本".as_ptr(),
    params: &PARAMS as *const [ltv_param_desc; 2] as *const ltv_param_desc,
    param_count: 2,
    api: &API.0 as *const ltv_video_effect as *const c_void,
};
