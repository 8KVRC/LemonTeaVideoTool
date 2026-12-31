//! 音声編集のためのプラグインの実体（`live`）: 試験用の音源とエフェクトで、音符・値・曲の位置・遅れ・状態の書き戻しと、
//! 画面と音の処理が同じ実体であることを確かめる
use lemonteavideo_core::PluginEffect;
use lemonteavideo_plugin::live::*;
use lemonteavideo_plugin::{clap, registry, vst3};
#[cfg(windows)]
use lemonteavideo_plugin_testkit::tone::pane;
use lemonteavideo_plugin_testkit::tone::{AHEAD, LOOK, SEEN, VOLUME, WRONG};
use lemonteavideo_plugin_testkit::{synth_clap, vst3_test};
use std::path::Path;
#[cfg_attr(not(windows), allow(unused_imports))] // 窓の試験だけが使うもの
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
#[cfg_attr(not(windows), allow(unused_imports))]
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
#[cfg(windows)]
use windows_sys::Win32::{Foundation::HWND, UI::WindowsAndMessaging::*};

/// 試験用のプラグインが覚えていること（曲の位置など）は 1 つなので、順番に
static ONE: Mutex<()> = Mutex::new(());

/// (CLAP の音源, VST3 の音源, VST3 のエフェクト) の ID
fn ids() -> [String; 3] {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        let (a, b) = (Path::new("C:/virtual/live.clap"), Path::new("C:/virtual/live.vst3"));
        // SAFETY: 同じ ABI の型の別の写しなので、場所をそのまま読み替える。一覧は、終わりまで生きている
        unsafe {
            clap::register_entry(a, &*(&lemonteavideo_plugin_testkit::clap_test::clap_entry as *const _ as *const lemonteavideo_plugin::clap_abi::clap_plugin_entry)).unwrap();
            vst3::register_factory(b, vst3_test::GetPluginFactory());
        }
        registry::register(clap::inspect(a).unwrap().into_iter().chain(vst3::inspect(b).unwrap()).collect());
    });
    [format!("clap:{}", synth_clap::SYNTH_ID), format!("vst3:{}", lemonteavideo_plugin::vst3_abi::cid_hex(&vst3_test::SYNTH)), format!("vst3:{}", lemonteavideo_plugin::vst3_abi::cid_hex(&vst3_test::ECHO))]
}

fn key() -> Key {
    Key { track: "t1".into(), insert: None }
}

fn ready(rack: &Rack, e: &PluginEffect) -> Unit {
    rack.want(&[(key(), e)]);
    rack.wait(&AtomicBool::new(false));
    assert_eq!(rack.failed(), vec![]);
    rack.unit(&key(), &e.id).unwrap()
}

fn until(what: &str, mut f: impl FnMut() -> bool) {
    let t = Instant::now();
    while !f() {
        assert!(t.elapsed() < Duration::from_secs(10), "{what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

const RATE: f64 = 48000.0;
const PLACE: Place = Place { pos: 96000, playing: true, bpm: 120.0, beat: 4.0, bar: 4.0, bar_no: 1, meter: (3, 4), cycle: Some((2.0, 8.0)), cycle_secs: Some((1.0, 4.0)) };

fn play<S: Sample + Default>(u: &Unit, n: usize, events: &[Happening]) -> [Vec<S>; 2] {
    let mut v = [vec![S::default(); n], vec![S::default(); n]];
    // 動かし直している間は処理しない（ふだんは、その回だけ音が出ない）
    until("処理できる", || {
        let [a, b] = &mut v;
        u.run([a, b], true, events, &PLACE)
    });
    v
}

fn on(at: u32, note: i32, key: u8, vel: f32, cents: f32) -> Happening {
    Happening { at, what: What::On { note, key, vel, cents } }
}

/// 1 サンプルごとの高さ（半音。A4 = 69）から、音の並びを作る
fn sine(n: usize, volume: f64, from: usize, to: usize, key: impl Fn(usize) -> f64) -> Vec<f64> {
    let mut p = 0.0f64;
    (0..n)
        .map(|i| {
            if !(from..to).contains(&i) {
                return 0.0;
            }
            let v = (p * std::f64::consts::TAU).sin() * volume;
            p += 440.0 * ((key(i) - 69.0) / 12.0).exp2() / RATE;
            v
        })
        .collect()
}

fn far(a: &[impl Sample], b: &[f64]) -> f64 {
    a.iter().zip(b).fold(0.0, |m, (a, b)| f64::max(m, (a.wide() - b).abs()))
}

#[test]
fn notes_and_values_land_on_their_samples() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    for id in &ids()[..2] {
        for wide in [false, true] {
            // 1 回の長さより長いものは、分けて処理する（イベントの位置は変わらない）
            let rack = Rack::new(48000, 256, wide, false, || {});
            let u = ready(&rack, &PluginEffect::new(id.clone(), "s"));
            let limit = if wide { 1e-9 } else { 1e-6 };
            let events = [on(100, 7, 69, 1.0, 0.0), Happening { at: 300, what: What::Bend(0.5) }, Happening { at: 900, what: What::Off { note: 7, key: 69 } }];
            let v = play::<f64>(&u, 1000, &events);
            let want = sine(1000, 0.5, 100, 900, |i| if i >= 300 { 70.0 } else { 69.0 });
            // MIDI のベンドは 14 ビット
            assert!(far(&v[0], &want) < if id.starts_with("clap") { 1e-3 } else { limit }, "{id} {wide} {}", far(&v[0], &want));
            assert!(v[0] == v[1]);
            let s = *SEEN.lock().unwrap();
            // 最後の回（768 サンプル目から）の頭の位置
            let want = [120.0, 4.0 + 768.0 / RATE * 2.0, 4.0, 3.0, 4.0, 1.0, 2.0, 8.0];
            assert!(s.iter().zip(want).all(|(a, b)| (a - b).abs() < 1e-9), "{id} {s:?}");
            // ずらした高さと、途中で変わる音量
            let events = [Happening { at: 0, what: What::Bend(0.0) }, on(0, 8, 60, 1.0, 25.0)];
            let v = play::<f32>(&u, 512, &events);
            assert!(far(&v[0], &sine(512, 0.5, 0, 512, |_| 60.25)) < 2e-6, "{id} {}", far(&v[0], &sine(512, 0.5, 0, 512, |_| 60.25)));
            let v = play::<f64>(&u, 256, &[Happening { at: 0, what: What::Param { id: VOLUME, value: 0.0 } }]);
            assert!(v[0].iter().all(|v| *v == 0.0));
            u.reset();
            until("余韻が消える", || play::<f64>(&u, 64, &[Happening { at: 0, what: What::Param { id: VOLUME, value: 1.0 } }])[0].iter().all(|v| *v == 0.0));
        }
    }
    assert_eq!(*WRONG.lock().unwrap(), Vec::<String>::new());
}

#[cfg(windows)]
fn child(title: &str) -> HWND {
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let (t, c) = (wide(title), wide(pane::CLASS));
    let mut h = std::ptr::null_mut();
    until("窓が出る", || {
        h = unsafe { FindWindowExW(FindWindowW(std::ptr::null(), t.as_ptr()), std::ptr::null_mut(), c.as_ptr(), std::ptr::null()) };
        !h.is_null()
    });
    h
}

/// 画面で変えたことが、そのまま音になり（同じ実体）、状態として返ってくる。前の状態に戻せる
#[cfg(windows)]
#[test]
fn the_window_and_the_sound_are_one() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    for (n, id) in ids()[..2].iter().enumerate() {
        let bells = Arc::new(AtomicU32::new(0));
        let b = bells.clone();
        let rack = Rack::new(48000, 256, true, false, move || _ = b.fetch_add(1, Ordering::Relaxed));
        rack.set_quiet(true);
        let mut e = PluginEffect::new(id.clone(), "s");
        // 用意の途中に開くよう頼んでも、できたら開く
        rack.want(&[(key(), &e)]);
        let title = format!("ltv-live-test-{n}-{}", std::process::id());
        rack.open(&key(), &title);
        let u = ready(&rack, &e);
        let h = child(&title);
        // 窓ができてから、開いたことになるまでに、わずかな間がある
        until("開いたことになる", || u.is_open());
        assert!(rack.drain().is_empty(), "開いただけでは変わらない");
        let heard = |volume: f64, octave: f64| {
            u.reset();
            until("音が変わる", || {
                let v = play::<f64>(&u, 256, &[on(0, 1, 69, 1.0, 0.0), Happening { at: 255, what: What::Off { note: 1, key: 69 } }]);
                far(&v[0], &sine(256, volume, 0, 255, |_| 69.0 + octave * 12.0)) < 1e-9
            });
        };
        heard(0.5, 0.0);
        let click = |m: u32| assert!(unsafe { PostMessageW(h, m, 0, 0) } != 0);
        let mut got = Vec::new();
        let mut back = |what: &str| -> Saved {
            until(what, || {
                got.extend(rack.drain());
                !got.is_empty()
            });
            let Change { key: k, saved: s, told } = got.remove(0);
            assert!(k == key() && told && got.is_empty() && s.state.is_some() && s.params.is_empty(), "{got:?}");
            s
        };
        // 1. つまみ。処理が止まっていても届く
        click(WM_LBUTTONDOWN);
        let first = back("つまみの変化が返る");
        assert_eq!(u.value(VOLUME), Some(0.25));
        heard(0.25, 0.0);
        // 2. 値の一覧にない状態
        click(WM_RBUTTONDOWN);
        let second = back("状態の変化が返る");
        assert!(second.state != first.state);
        heard(0.25, 1.0);
        // 書き戻したものを曲から受け取っても、入れ直さない
        (e.state, e.params) = (second.state.clone(), second.params.clone());
        rack.want(&[(key(), &e)]);
        heard(0.25, 1.0);
        // 3. 取り消し
        e.state = first.state.clone();
        rack.want(&[(key(), &e)]);
        heard(0.25, 0.0);
        // 値だけを決める（AI・こちらの画面のつまみ）と、やめたとき
        e.params = [(VOLUME.to_string(), 1.0)].into();
        rack.want(&[(key(), &e)]);
        heard(1.0, 0.0);
        e.params.clear();
        rack.want(&[(key(), &e)]);
        heard(0.25, 0.0);
        // はじめの状態に戻す
        e.state = None;
        rack.want(&[(key(), &e)]);
        heard(0.5, 0.0);
        assert!(rack.drain().is_empty() && rack.settle(Duration::from_secs(5)).is_empty());
        // 4. 大きさの変更を頼まれたら応え、画面の画像を撮れる
        click(WM_MBUTTONDOWN);
        until("大きさが変わる", || u.shot().is_some_and(|s| (s.width, s.height) == (320, 200)));
        let [r, g, b] = pane::COLOR;
        until("撮った画像に、中身が写る", || u.shot().is_some_and(|s| s.rgba.as_chunks::<4>().0.iter().enumerate().all(|(i, c)| *c == if i % 320 < 8 && i / 320 < 8 { [255; 4] } else { [r, g, b, 255] })));
        // 値の文字
        until("値の文字", || u.text(VOLUME, 0.25).as_deref() == Some("25 %"));
        // 5. 閉じる
        unsafe { PostMessageW(GetParent(h), WM_CLOSE, 0, 0) };
        until("閉じる", || !u.is_open());
        assert!(rack.drain().is_empty() && bells.load(Ordering::Relaxed) > 0);
        heard(0.5, 0.0);
        // 知らせずに変えたものは、保存の前や閉じるときに見つけて、そう分かる形で返す
        rack.open(&key(), &title);
        let h = child(&title);
        assert!(unsafe { PostMessageW(h, WM_XBUTTONDOWN, 0, 0) } != 0);
        heard(0.5, 1.0);
        assert!(rack.drain().is_empty());
        let v = rack.settle(Duration::from_secs(5));
        assert!(v.len() == 1 && !v[0].told && v[0].saved.state.is_some(), "{v:?}");
        assert!(rack.settle(Duration::from_secs(5)).is_empty());
        unsafe { PostMessageW(h, WM_XBUTTONDOWN, 0, 0) };
        unsafe { PostMessageW(GetParent(h), WM_CLOSE, 0, 0) };
        let mut v = Vec::new();
        until("閉じるときに返る", || {
            v.extend(rack.drain());
            !v.is_empty()
        });
        assert!(v.len() == 1 && !v[0].told, "{v:?}");
        until("閉じる", || !u.is_open());
        // 開いたまま片付けても、窓は残らない
        rack.open(&key(), &title);
        let h = child(&title);
        drop(u);
        rack.want(&[]);
        until("片付く", || unsafe { IsWindow(h) } == 0);
    }
    assert_eq!(*WRONG.lock().unwrap(), Vec::<String>::new());
}

/// 値で遅れが変わったら知らせる。エフェクトは、使わないバスがあっても通す
#[test]
fn latency_follows_the_settings() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let [clap, synth, echo] = ids();
    for (id, own) in [(clap, 0), (synth, 0), (echo.clone(), 32)] {
        let rack = Rack::new(48000, 512, true, false, || {});
        let mut e = PluginEffect::new(id.clone(), "s");
        let u = ready(&rack, &e);
        assert_eq!(u.latency(), own, "{id}");
        let before = rack.version();
        e.params = [(AHEAD.to_string(), 1.0)].into();
        rack.want(&[(key(), &e)]);
        // 処理が動いていなくても届く
        until("遅れが変わる", || u.latency() == own + LOOK as u32);
        assert!(rack.version() > before);
        // 状態にも入っている: 書き出し用の、別の実体でも同じ
        let off = Rack::new(48000, 4096, true, true, || {});
        assert_eq!(ready(&off, &e).latency(), own + LOOK as u32);
    }
    let rack = Rack::new(48000, 512, false, true, || {});
    let u = ready(&rack, &PluginEffect::new(echo, "e"));
    let mut v = [vec![0f32; 1000], vec![0f32; 1000]];
    (v[0][10], v[1][600]) = (0.5, -0.25);
    let [a, b] = &mut v;
    assert!(u.run([a, b], false, &[], &PLACE));
    let want = |i: usize, at: usize, x: f32| if i == at + 32 { x } else { 0.0 };
    assert!((0..1000).all(|i| v[0][i] == want(i, 10, 0.5) && v[1][i] == want(i, 600, -0.25)));
    assert_eq!(*WRONG.lock().unwrap(), Vec::<String>::new());
}

/// ないプラグインは理由が分かり、放した手がほかのスレッドで消えても、メインのスレッドで片付く
#[test]
fn missing_plugins_and_other_threads() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let rack = Rack::new(44100, 256, false, false, || {});
    rack.want(&[(key(), &PluginEffect::new("clap:none", "x"))]);
    rack.wait(&AtomicBool::new(false));
    let f = rack.failed();
    assert!(f.len() == 1 && f[0].1 == "clap:none" && !f[0].2.is_empty(), "{f:?}");
    let u = ready(&rack, &PluginEffect::new(ids()[0].clone(), "s"));
    drop(rack);
    std::thread::spawn(move || {
        play::<f32>(&u, 100, &[]);
        drop(u);
    })
    .join()
    .unwrap();
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(*WRONG.lock().unwrap(), Vec::<String>::new());
}
