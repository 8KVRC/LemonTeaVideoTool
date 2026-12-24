//! 音声の出力の見本「WAV ファイルに書く」。
//!
//! 本物の出力（音声の機器へ出すもの）と同じ形: 開いたらプラグインのスレッドを作り、そのスレッドから一定の間隔で
//! ホストのコールバック（`render`）を呼んで音をもらい、出力先に渡す。この見本は出力先が WAV ファイルで、
//! 実時間の速さに合わせるために待つ（本物の機器なら機器の割り込み・イベントで呼ぶ）

use crate::ltv_abi::*;
use crate::ltv_lang::{tf, tr};
use std::ffi::{c_char, c_void};
use std::io::{Seek, SeekFrom, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

static PARAMS: [ltv_param_desc; 1] = [ltv_param_desc {
    struct_size: std::mem::size_of::<ltv_param_desc>() as u32,
    id: c"path".as_ptr(),
    name: c"書き出す WAV ファイル (空なら一時フォルダの ltv_output.wav)".as_ptr(),
    ty: LTV_PARAM_PATH,
    min_value: 0.0,
    max_value: 0.0,
    default_value: 0.0,
    choices: std::ptr::null(),
    choice_count: 0,
    default_text: c"".as_ptr(),
    unit: std::ptr::null(),
}];

unsafe extern "C" fn list_devices(_host: *const ltv_host, out: *mut ltv_audio_device, cap: u32) -> u32 {
    if cap >= 1 && !out.is_null() {
        let d = unsafe { &mut *out };
        unsafe {
            write_cstr(d.id.as_mut_ptr(), 256, "wav");
            write_cstr(d.name.as_mut_ptr(), 256, tr("WAV ファイル (32-bit float)"));
        }
        d.max_channels = 8;
        d.default_rate = 48000;
    }
    1
}

struct Stream {
    path: std::path::PathBuf,
    format: ltv_audio_format,
    render: ltv_audio_render_fn,
    ctx: usize,
    quit: Arc<AtomicBool>,
    /// 再生の音量（f32 のビット。`set_volume` で変わる。ホストはサンプルに掛けずに渡してくるので、ここで掛ける）
    gain: Arc<AtomicU32>,
    thread: Option<std::thread::JoinHandle<()>>,
}

/// WAV の頭（44 バイト + float の拡張は付けない簡単な形。fmt のタグ 3 = IEEE float）
fn header(rate: u32, ch: u16, data_bytes: u32) -> Vec<u8> {
    let mut h = Vec::with_capacity(44);
    h.extend_from_slice(b"RIFF");
    h.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    h.extend_from_slice(b"WAVEfmt ");
    h.extend_from_slice(&16u32.to_le_bytes());
    h.extend_from_slice(&3u16.to_le_bytes());
    h.extend_from_slice(&ch.to_le_bytes());
    h.extend_from_slice(&rate.to_le_bytes());
    h.extend_from_slice(&(rate * ch as u32 * 4).to_le_bytes());
    h.extend_from_slice(&(ch * 4).to_le_bytes());
    h.extend_from_slice(&32u16.to_le_bytes());
    h.extend_from_slice(b"data");
    h.extend_from_slice(&data_bytes.to_le_bytes());
    h
}

unsafe extern "C" fn open(host: *const ltv_host, _device: *const c_char, params: *const ltv_values, format: *mut ltv_audio_format, render: ltv_audio_render_fn, ctx: *mut c_void, error: *mut c_char, error_size: u32) -> *mut c_void {
    let f = unsafe { &mut *format };
    if f.sample_rate == 0 {
        f.sample_rate = 48000;
    }
    f.channels = f.channels.clamp(1, 8);
    // 10 ms ごとに呼ぶ
    f.block_frames = (f.sample_rate / 100).max(1);
    let p = crate::text(params, "path");
    let path = if p.trim().is_empty() { std::env::temp_dir().join("ltv_output.wav") } else { std::path::PathBuf::from(p) };
    if let Err(e) = std::fs::write(&path, header(f.sample_rate, f.channels as u16, 0)) {
        unsafe { write_cstr(error, error_size as usize, &tf!("{path} に書けません: {e}", path = path.display(), e = e)) };
        return std::ptr::null_mut();
    }
    crate::log(host, LTV_LOG_INFO, &tf!("WAV の出力を開きました: {path} ({rate} Hz / {ch}ch)", path = path.display(), rate = f.sample_rate, ch = f.channels));
    Box::into_raw(Box::new(Stream { path, format: *f, render, ctx: ctx as usize, quit: Arc::new(AtomicBool::new(false)), gain: Arc::new(AtomicU32::new(1.0f32.to_bits())), thread: None })) as *mut c_void
}

unsafe extern "C" fn start(s: *mut c_void) -> i32 {
    let Some(st) = (unsafe { (s as *mut Stream).as_mut() }) else { return LTV_ERROR };
    let (path, fmt, render, ctx, quit, gain) = (st.path.clone(), st.format, st.render, st.ctx, st.quit.clone(), st.gain.clone());
    st.thread = Some(std::thread::spawn(move || {
        let Ok(mut file) = std::fs::OpenOptions::new().write(true).open(&path) else { return };
        let _ = file.seek(SeekFrom::End(0));
        let n = fmt.block_frames as usize;
        let ch = fmt.channels as usize;
        let mut buf = vec![0f32; n * ch];
        let mut bytes: u64 = 0;
        let t0 = std::time::Instant::now();
        let mut frames: u64 = 0;
        while !quit.load(Ordering::Acquire) {
            // ホストに音をもらう
            unsafe { render(ctx as *mut c_void, buf.as_mut_ptr(), n as u32) };
            // 再生の音量（本物の機器なら、機器・OS の音量の設定に渡す）
            let g = f32::from_bits(gain.load(Ordering::Relaxed));
            if g != 1.0 {
                buf.iter_mut().for_each(|x| *x *= g);
            }
            let raw: Vec<u8> = buf.iter().flat_map(|x| x.to_le_bytes()).collect();
            if file.write_all(&raw).is_err() {
                break;
            }
            bytes += raw.len() as u64;
            frames += n as u64;
            // 実時間の速さに合わせる
            let due = std::time::Duration::from_secs_f64(frames as f64 / fmt.sample_rate as f64);
            if let Some(wait) = due.checked_sub(t0.elapsed()) {
                std::thread::sleep(wait);
            }
        }
        // 頭の長さを書き直す
        let _ = file.seek(SeekFrom::Start(0));
        let _ = file.write_all(&header(fmt.sample_rate, ch as u16, bytes.min(u32::MAX as u64 - 64) as u32));
    }));
    LTV_OK
}

unsafe extern "C" fn close(s: *mut c_void) {
    if s.is_null() {
        return;
    }
    let mut st = unsafe { Box::from_raw(s as *mut Stream) };
    st.quit.store(true, Ordering::Release);
    if let Some(t) = st.thread.take() {
        let _ = t.join();
    }
}

/// 1.7 から: 再生の音量を出力の側で持つ（ホストはサンプルに掛けなくなる）。機器・OS の音量で変えられる出力の形
unsafe extern "C" fn set_volume(s: *mut c_void, gain: f32) -> i32 {
    let Some(st) = (unsafe { (s as *const Stream).as_ref() }) else { return LTV_ERROR };
    st.gain.store(gain.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
    LTV_OK
}

unsafe extern "C" fn get_volume(s: *mut c_void, gain: *mut f32) -> i32 {
    let Some(st) = (unsafe { (s as *const Stream).as_ref() }) else { return LTV_ERROR };
    if gain.is_null() {
        return LTV_ERROR;
    }
    unsafe { *gain = f32::from_bits(st.gain.load(Ordering::Relaxed)) };
    LTV_OK
}

struct Api(ltv_audio_output);
unsafe impl Sync for Api {}
static API: Api = Api(ltv_audio_output {
    struct_size: std::mem::size_of::<ltv_audio_output>() as u32,
    list_devices: Some(list_devices),
    open: Some(open),
    start: Some(start),
    close: Some(close),
    latency: None,
    output_name: c"WAV ファイル (見本)".as_ptr(),
    set_volume: Some(set_volume),
    get_volume: Some(get_volume),
});

pub static DESC: ltv_plugin_desc = ltv_plugin_desc {
    struct_size: std::mem::size_of::<ltv_plugin_desc>() as u32,
    kind: LTV_KIND_AUDIO_OUTPUT,
    id: c"jp.lemonkaju.sample.wav_output".as_ptr(),
    name: c"WAV ファイルに書く (見本)".as_ptr(),
    vendor: c"LemonKaju".as_ptr(),
    version: c"1.0.0".as_ptr(),
    description: c"再生する音を WAV ファイルに書く。LTV の音声の出力の見本 (ほかの出力を作るときの形)".as_ptr(),
    params: &PARAMS as *const [ltv_param_desc; 1] as *const ltv_param_desc,
    param_count: 1,
    api: &API.0 as *const ltv_audio_output as *const c_void,
};
