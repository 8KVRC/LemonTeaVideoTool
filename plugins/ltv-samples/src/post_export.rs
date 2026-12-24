//! 書き出しのあとの見本「小さい版を作る」: ホストの ffmpeg.exe で、縦の大きさを変えた版（H.264 か、使えなければ MPEG-4）を作る。
//! 動画サイトが求める複数の解像度・形式を作ってから送る、といったプラグインの形の見本（この見本は送らない）

use crate::ltv_abi::*;
use crate::ltv_lang::{tf, tr};
use std::ffi::{c_char, c_void};
use std::io::{BufRead, BufReader};

struct Choices([*const c_char; 3]);
unsafe impl Sync for Choices {}
static HEIGHTS: Choices = Choices([c"720".as_ptr(), c"480".as_ptr(), c"360".as_ptr()]);
const HEIGHT_VALUES: [u32; 3] = [720, 480, 360];

static PARAMS: [ltv_param_desc; 2] = [
    ltv_param_desc {
        struct_size: std::mem::size_of::<ltv_param_desc>() as u32,
        id: c"height".as_ptr(),
        name: c"縦の大きさ".as_ptr(),
        ty: LTV_PARAM_CHOICE,
        min_value: 0.0,
        max_value: 2.0,
        default_value: 0.0,
        choices: &HEIGHTS.0 as *const [*const c_char; 3] as *const *const c_char,
        choice_count: 3,
        default_text: std::ptr::null(),
        unit: std::ptr::null(),
    },
    ltv_param_desc {
        struct_size: std::mem::size_of::<ltv_param_desc>() as u32,
        id: c"suffix".as_ptr(),
        name: c"ファイル名の後ろに付ける文字".as_ptr(),
        ty: LTV_PARAM_TEXT,
        min_value: 0.0,
        max_value: 0.0,
        default_value: 0.0,
        choices: std::ptr::null(),
        choice_count: 0,
        default_text: c"_small".as_ptr(),
        unit: std::ptr::null(),
    },
];

unsafe extern "C" fn run(host: *const ltv_host, info: *const ltv_export_info, params: *const ltv_values, progress: *const ltv_progress, error: *mut c_char, error_size: u32) -> i32 {
    let fail = |m: &str| {
        unsafe { write_cstr(error, error_size as usize, m) };
        LTV_ERROR
    };
    let (Some(info), Some(pr)) = (unsafe { info.as_ref() }, unsafe { progress.as_ref() }) else { return LTV_ERROR };
    let report = |f: f64, m: &str| {
        if let Some(r) = pr.report {
            let c = std::ffi::CString::new(m).unwrap_or_default();
            unsafe { r(pr.ctx, f, c.as_ptr()) };
        }
    };
    let cancelled = || pr.cancelled.is_some_and(|c| unsafe { c(pr.ctx) } != 0);
    let ffmpeg = unsafe { cstr(info.ffmpeg_path) };
    if ffmpeg.is_empty() {
        return fail(tr("ffmpeg.exe がありません"));
    }
    let input = std::path::PathBuf::from(unsafe { cstr(info.output_path) });
    let idx = (crate::number(params, "height", 0.0).round().max(0.0) as usize).min(2);
    let height = HEIGHT_VALUES[idx];
    let suffix = {
        let s = crate::text(params, "suffix");
        if s.is_empty() { "_small".to_string() } else { s }
    };
    let stem = input.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let out = input.with_file_name(format!("{stem}{suffix}_{height}.mp4"));
    report(0.0, &tf!("{height} の版を作っています", height = height));
    crate::log(host, LTV_LOG_INFO, &format!("{} → {}", input.display(), out.display()));
    let mut cmd = std::process::Command::new(&ffmpeg);
    cmd.args(["-hide_banner", "-nostdin", "-y", "-loglevel", "error", "-progress", "pipe:1", "-i"])
        .arg(&input)
        .args(["-vf", &format!("scale=-2:{height}"), "-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac", "-b:a", "160k"])
        .arg(&out)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let attempt = |cmd: &mut std::process::Command| -> Result<bool, String> {
        let mut child = cmd.spawn().map_err(|e| tf!("ffmpeg を起動できません: {e}", e = e))?;
        let stdout = child.stdout.take().unwrap();
        let mut stderr = child.stderr.take().unwrap();
        let err_thread = std::thread::spawn(move || {
            let mut s = String::new();
            use std::io::Read;
            let _ = stderr.read_to_string(&mut s);
            s
        });
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if cancelled() {
                // 自分で起動した ffmpeg だけを止める
                let _ = child.kill();
                let _ = child.wait();
                return Ok(false);
            }
            if let Some(us) = line.strip_prefix("out_time_us=").and_then(|v| v.trim().parse::<f64>().ok())
                && info.duration > 0.0
            {
                report((us / 1e6 / info.duration).clamp(0.0, 1.0), &tf!("{height} の版を作っています", height = height));
            }
        }
        let st = child.wait().map_err(|e| e.to_string())?;
        let msg = err_thread.join().unwrap_or_default();
        if st.success() { Ok(true) } else { Err(msg.lines().last().unwrap_or(tr("ffmpeg が失敗しました")).to_string()) }
    };
    let mut r = attempt(&mut cmd);
    if r.is_err() {
        // H.264 のエンコーダーがない ffmpeg（LGPL 版など）は MPEG-4 Part 2 で作り直す
        let mut c2 = std::process::Command::new(&ffmpeg);
        c2.args(["-hide_banner", "-nostdin", "-y", "-loglevel", "error", "-progress", "pipe:1", "-i"])
            .arg(&input)
            .args(["-vf", &format!("scale=-2:{height}"), "-c:v", "mpeg4", "-q:v", "4", "-c:a", "aac", "-b:a", "160k"])
            .arg(&out)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            c2.creation_flags(0x0800_0000);
        }
        r = attempt(&mut c2);
    }
    match r {
        Ok(true) => {
            if let Some(a) = pr.add_output {
                let c = std::ffi::CString::new(out.to_string_lossy().into_owned()).unwrap_or_default();
                unsafe { a(pr.ctx, c.as_ptr()) };
            }
            report(1.0, tr("できました"));
            LTV_OK
        }
        Ok(false) => {
            let _ = std::fs::remove_file(&out);
            LTV_CANCELLED
        }
        Err(e) => fail(&e),
    }
}

struct Api(ltv_post_export);
unsafe impl Sync for Api {}
static API: Api = Api(ltv_post_export { struct_size: std::mem::size_of::<ltv_post_export>() as u32, run: Some(run) });

pub static DESC: ltv_plugin_desc = ltv_plugin_desc {
    struct_size: std::mem::size_of::<ltv_plugin_desc>() as u32,
    kind: LTV_KIND_POST_EXPORT,
    id: c"jp.lemonkaju.sample.variants".as_ptr(),
    name: c"小さい版を作る (見本)".as_ptr(),
    vendor: c"LemonKaju".as_ptr(),
    version: c"1.0.0".as_ptr(),
    description: c"書き出した動画から、縦の大きさを変えた版を作る。LTV の書き出しのあとの見本".as_ptr(),
    params: &PARAMS as *const [ltv_param_desc; 2] as *const ltv_param_desc,
    param_count: 2,
    api: &API.0 as *const ltv_post_export as *const c_void,
};

#[allow(dead_code)]
fn _unused(_: *mut c_void) {}
