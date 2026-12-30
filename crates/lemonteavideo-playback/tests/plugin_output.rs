//! 出力のプラグイン（LTV）でも、流した音がいつ鳴ったかが分かること。偽物の機器（10 ms ごとに、少し遅れながら音を頼む）で確かめる
#![cfg(windows)]

use lemonteavideo_playback::output::{parse_plugin_device, plugin_device};
use lemonteavideo_playback::speaker::{self, Sound, Speaker, now};
use lemonteavideo_plugin::ltv_abi::*;
use lemonteavideo_plugin::{ltv, registry, scan};
use std::ffi::{c_char, c_void};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering::*};
use std::sync::{Arc, Mutex};

const RATE: u32 = 48000;
const BLOCK: usize = 480;
/// 偽物の機器の言う遅れ
const LATE: u32 = 960;

/// 最初に音を頼むはずだった時刻・頼んだ回数・もらった音（左）・途中で止まる長さ（100 ナノ秒）
static BEGAN: AtomicI64 = AtomicI64::new(0);
static CALLS: AtomicUsize = AtomicUsize::new(0);
static HEARD: Mutex<Vec<f32>> = Mutex::new(Vec::new());
static STALL: AtomicI64 = AtomicI64::new(0);
static BUSY: AtomicBool = AtomicBool::new(false);

struct Fake {
    render: ltv_audio_render_fn,
    ctx: usize,
    quit: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

unsafe extern "C" fn list(_: *const ltv_host, out: *mut ltv_audio_device, cap: u32) -> u32 {
    if cap > 0 {
        let mut d: ltv_audio_device = unsafe { std::mem::zeroed() };
        for (to, s) in [(&mut d.id, "one"), (&mut d.name, "Fake device")] {
            to.iter_mut().zip(s.bytes()).for_each(|(a, b)| *a = b as c_char);
        }
        (d.max_channels, d.default_rate) = (2, RATE);
        unsafe { *out = d };
    }
    1
}
#[allow(clippy::too_many_arguments)]
unsafe extern "C" fn open(_: *const ltv_host, _: *const c_char, _: *const ltv_values, f: *mut ltv_audio_format, render: ltv_audio_render_fn, ctx: *mut c_void, _: *mut c_char, _: u32) -> *mut c_void {
    if BUSY.swap(true, AcqRel) {
        return std::ptr::null_mut();
    }
    unsafe { *f = ltv_audio_format { sample_rate: RATE, channels: 2, block_frames: BLOCK as u32 } };
    Box::into_raw(Box::new(Fake { render, ctx: ctx as usize, quit: Arc::default(), thread: None })) as *mut c_void
}
unsafe extern "C" fn start(s: *mut c_void) -> i32 {
    let f = unsafe { &mut *(s as *mut Fake) };
    let (render, ctx, quit) = (f.render, f.ctx, f.quit.clone());
    HEARD.lock().unwrap().clear();
    CALLS.store(0, Release);
    f.thread = Some(std::thread::spawn(move || {
        let mut t0 = now() + 100_000;
        BEGAN.store(t0, Release);
        let (mut buf, mut luck) = (vec![0f32; BLOCK * 2], 7u32);
        for k in 0.. {
            if quit.load(Acquire) {
                break;
            }
            t0 += STALL.swap(0, AcqRel);
            luck = luck.wrapping_mul(1664525).wrapping_add(1013904223);
            // 0〜1.5 ms 遅れて頼む
            let at = t0 + k * 100_000 + (luck >> 16) as i64 % 15_000;
            while now() < at {
                if at - now() > 30_000 { std::thread::sleep(std::time::Duration::from_millis(1)) } else { std::hint::spin_loop() }
            }
            unsafe { render(ctx as *mut c_void, buf.as_mut_ptr(), BLOCK as u32) };
            HEARD.lock().unwrap().extend(buf.chunks_exact(2).map(|c| c[0]));
            CALLS.fetch_add(1, AcqRel);
        }
    }));
    LTV_OK
}
unsafe extern "C" fn close(s: *mut c_void) {
    let mut f = unsafe { Box::from_raw(s as *mut Fake) };
    f.quit.store(true, Release);
    if let Some(t) = f.thread.take() {
        t.join().unwrap();
    }
    BUSY.store(false, Release);
}
unsafe extern "C" fn latency(_: *mut c_void) -> u32 {
    LATE
}

static API: ltv_audio_output = ltv_audio_output { struct_size: size_of::<ltv_audio_output>() as u32, list_devices: Some(list), open: Some(open), start: Some(start), close: Some(close), latency: Some(latency), output_name: c"FAKE".as_ptr(), set_volume: None, get_volume: None };
static DESC: ltv_plugin_desc = ltv_plugin_desc { struct_size: size_of::<ltv_plugin_desc>() as u32, kind: LTV_KIND_AUDIO_OUTPUT, id: c"jp.test.fake_output".as_ptr(), name: c"Fake output".as_ptr(), vendor: c"test".as_ptr(), version: c"1".as_ptr(), description: c"".as_ptr(), params: std::ptr::null(), param_count: 0, api: &API as *const _ as *const c_void };
struct One([*const ltv_plugin_desc; 1]);
unsafe impl Sync for One {}
static ALL: One = One([&DESC]);
static LIST: ltv_plugin_list = ltv_plugin_list { struct_size: size_of::<ltv_plugin_list>() as u32, api_major: LTV_API_MAJOR, api_minor: LTV_API_MINOR, plugins: ALL.0.as_ptr(), count: 1, language: std::ptr::null(), translate: None };
unsafe extern "C" fn entry(_: *const ltv_host) -> *const ltv_plugin_list {
    &LIST
}

fn ms(v: i64) -> f64 {
    v as f64 / 1e4
}

fn wait(what: &str, mut f: impl FnMut() -> bool) {
    let t = now();
    while !f() {
        assert!(now() - t < 50_000_000, "{what}");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

#[test]
fn a_plugin_output_tells_when_it_sounded() {
    let path = Path::new("C:/virtual/fake_output.ltvplugin");
    ltv::register_entry(path, entry).unwrap();
    registry::register(ltv::inspect(path).unwrap());
    let d = speaker::devices().into_iter().find(|d| d.id.contains("fake_output")).expect("一覧に出る");
    assert_eq!((d.id.clone(), d.name.as_str()), (plugin_device("ltv:jp.test.fake_output", "one"), "FAKE / Fake device"));
    assert!(parse_plugin_device(&d.id).is_some());
    assert_eq!(speaker::rate(&d.id), Ok(RATE));

    // 読み込んである音: 0.1 秒の無音のあとに頭が来て、頭の鳴った時刻が分かる
    let x: Vec<f32> = (0..RATE as usize * 2).map(|i| (i % 1000) as f32 / 1000.0 + 0.001).collect();
    let s = Speaker::start(&d.id, Sound { rate: RATE, data: Arc::new([x.clone(), x.clone()]) }, -4800, 1.0).unwrap();
    // 開いている間は、もう 1 つは開けない（一度に 1 つしか開けない機器がある）
    assert!(speaker::rate(&d.id).is_err() && !s.lost() && !s.done());
    let c = s.clock();
    wait("時刻が分かる", || c.zero().is_some());
    let want = BEGAN.load(Acquire) + (LATE as i64 + 4800) * 10_000_000 / RATE as i64;
    let off = ms(c.zero().unwrap() - want);
    println!("頭の時刻のずれ {off:.3} ms");
    assert!(off.abs() < 1.5);
    let h = HEARD.lock().unwrap().clone();
    assert!(h[..4800].iter().all(|v| *v == 0.0) && h[4800..9600] == x[..4800]);
    wait("最後まで流れる", || s.done());
    assert!(CALLS.load(Acquire) >= 212 && s.breaks() == 0, "{} {}", CALLS.load(Acquire), s.breaks());
    drop(s);

    // その場で作る音: 途中で 60 ms 止まると、途切れたと分かり、そのあとの時刻も合う
    let s = Speaker::live(&d.id, RATE, |rate, channels| {
        assert_eq!((rate, channels), (RATE, 2));
        Box::new(|b: &mut [f32]| b.fill(0.25))
    })
    .unwrap();
    let c = s.clock();
    wait("時刻が分かる", || c.late().is_some() && CALLS.load(Acquire) > 60);
    let t0 = BEGAN.load(Acquire) + LATE as i64 * 10_000_000 / RATE as i64;
    assert!(ms(c.late().unwrap() - t0).abs() < 1.5 && s.breaks() == 0);
    STALL.store(600_000, Release);
    wait("途切れたと分かる", || s.breaks() == 1);
    std::thread::sleep(std::time::Duration::from_millis(700));
    let (late, steady) = (ms(c.late().unwrap() - t0), ms(c.steady().unwrap() - t0));
    println!("止まったあと: {late:.3} ms 遅れ、途切れた分を除くと {steady:.3} ms");
    assert!((late - 60.0).abs() < 1.5 && steady.abs() < 1.5 && s.breaks() == 1);
    assert!(HEARD.lock().unwrap().iter().all(|v| *v == 0.25));
}

/// 本物の機器で、無音を 4 秒流して、時刻の揺れを見る: `LTV_TEST_OUTPUT=<.ltvplugin の場所>|<出力先の名前の一部>`
#[test]
#[ignore]
fn a_real_plugin_keeps_time() {
    let Ok(v) = std::env::var("LTV_TEST_OUTPUT") else { return };
    let (path, part) = v.split_once('|').unwrap();
    registry::register(scan::inspect(Path::new(path)).unwrap());
    for d in speaker::devices().into_iter().filter(|d| d.id.starts_with("ltv:")) {
        if !d.name.contains(part) {
            println!("飛ばす: {}", d.name);
            continue;
        }
        let s = match Speaker::live(&d.id, RATE, |r, c| { println!("  {r} Hz / {c} ch"); Box::new(|b: &mut [f32]| b.fill(0.0)) }) {
            Ok(s) => s,
            Err(e) => { println!("{}: {e}", d.name); continue }
        };
        let c = s.clock();
        let mut v = Vec::new();
        for _ in 0..40 {
            std::thread::sleep(std::time::Duration::from_millis(100));
            v.extend(c.late());
        }
        let (lo, hi) = (v.iter().min().copied().unwrap_or(0), v.iter().max().copied().unwrap_or(0));
        println!("{}: {} Hz、時刻の揺れ {:.3} ms、途切れ {}", d.name, s.rate, ms(hi - lo), s.breaks());
        assert!(!s.lost() && v.len() > 30);
    }
}
