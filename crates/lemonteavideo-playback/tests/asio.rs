//! ASIO のドライバーで鳴らすこと。本物の代わりに、試験用の偽のドライバー（`asio/src/fake.cpp`。鳴らすはずのものを、そのままファイルに書く）を使う。
//! 偽のドライバーは、開発用のビルドの `lemonteavideo-for-asio.exe` にだけ入っている（`cargo test --workspace` なら、一緒に作られる）
#![cfg(windows)]

use lemonteavideo_media::asio::{self, Choice, Fill, Stream};
use lemonteavideo_playback::output::{self, OutputMode, OutputSettings, Preference};
use lemonteavideo_playback::speaker::{self, Sound, Speaker, now};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::*};
use std::time::{Duration, Instant};

/// 偽のドライバーを開く値と、鳴らしたもの・鳴り始めた時刻を書くファイル
fn fake(options: &str) -> (String, PathBuf, PathBuf) {
    assert!(asio::program().is_some(), "先に cargo build -p lemonteavideo-for-asio で、偽のドライバーの入ったプログラムを作ってください");
    static N: AtomicU32 = AtomicU32::new(0);
    let base = std::env::temp_dir().join(format!("lemonteavideo-playback-asio-{}-{}", std::process::id(), N.fetch_add(1, Relaxed)));
    let (file, times) = (base.with_extension("raw"), base.with_extension("txt"));
    for f in [&file, &times] {
        let _ = std::fs::remove_file(f);
    }
    (asio::device(&format!("fake:file={};times={};{options}", file.display(), times.display())), file, times)
}

fn settings(device: &str) -> OutputSettings {
    OutputSettings { mode: OutputMode::Asio, device: device.into() }
}

fn wait(what: &str, mut f: impl FnMut() -> bool) {
    let t = Instant::now();
    while !f() {
        assert!(t.elapsed().as_secs() < 8, "{what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// 鳴らし終わったファイル（閉じてから 2 秒は、開き直すのを待って、無音で動いている）
fn heard(file: &Path) -> Vec<u8> {
    let size = || std::fs::metadata(file).map_or(0, |m| m.len());
    wait("鳴らし終わる", || {
        let n = size();
        std::thread::sleep(Duration::from_millis(150));
        n > 0 && n == size()
    });
    let v = std::fs::read(file).unwrap();
    let _ = std::fs::remove_file(file);
    v
}

fn silent(_: u32, _: usize) -> Fill {
    Box::new(|b| b.fill(0.0))
}

#[test]
fn sound_arrives_where_it_is_told() {
    let (device, file, _) = fake("type=17");
    let made = Arc::new(AtomicU64::new(0));
    let m = made.clone();
    let make = move |rate: u32, channels: usize| -> Fill {
        assert_eq!((rate, channels), (44100, 2));
        let m = m.clone();
        Box::new(move |b| {
            for f in b.chunks_exact_mut(2) {
                let x = (m.fetch_add(1, Relaxed) + 1) as f32 / 8_388_608.0;
                (f[0], f[1]) = (x, -x);
            }
        })
    };
    let o = output::open(&settings(&device), &Preference { rate: Some(44100), ..Default::default() }, &make).unwrap();
    assert_eq!((o.mode, o.sample_rate, o.channels, o.latency_frames()), (OutputMode::Asio, 44100, 2, 512));
    assert_eq!(o.format, "44.1 kHz / 24-bit 整数 / 2ch");
    // 音量は、呼ぶ側が掛ける
    assert!(o.warning.is_none() && !o.lost() && !o.set_volume(0.5) && o.volume().is_none());
    std::thread::sleep(Duration::from_millis(400));
    let gaps = asio::now(asio::parse(&device).unwrap()).unwrap().gaps as usize;
    drop(o);
    // 落としたあとは、呼ばれない
    let n = made.load(Relaxed);
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(made.load(Relaxed), n);
    let raw = heard(&file);
    let v: Vec<[i32; 2]> = raw.chunks_exact(6).map(|f| [0, 3].map(|i| i32::from_le_bytes([0, f[i], f[i + 1], f[i + 2]]) >> 8)).collect();
    assert!(v[..512].iter().all(|f| *f == [0, 0]));
    let (mut good, mut quiet) = (0, 0);
    for (i, f) in v[512..].iter().enumerate().take(12_000) {
        let n = i as i32 + 1;
        match *f {
            [0, 0] => quiet += 1,
            f => {
                assert_eq!(f, [n, -n]);
                good += 1;
            }
        }
    }
    assert!(good >= 6_000 && quiet <= gaps * 256, "{good} {quiet} {gaps}");
}

#[test]
fn the_clock_goes_on_when_the_driver_dies() {
    let (device, ..) = fake("crash=30");
    let key = asio::parse(&device).unwrap();
    let made = Arc::new(AtomicU64::new(0));
    let m = made.clone();
    let make = move |_: u32, _: usize| -> Fill {
        let m = m.clone();
        Box::new(move |b| _ = m.fetch_add(b.len() as u64 / 2, Relaxed))
    };
    for i in 0..3 {
        let o = output::open(&settings(&device), &Preference::default(), &make).unwrap();
        assert_eq!(o.mode, OutputMode::Asio);
        wait("落ちたと分かる", || o.lost());
        assert!(asio::now(key).is_none());
        if i == 0 {
            // 開き直すまで、同じ速さで進む
            let (t, n) = (Instant::now(), made.load(Relaxed));
            std::thread::sleep(Duration::from_millis(500));
            let rate = (made.load(Relaxed) - n) as f64 / t.elapsed().as_secs_f64();
            assert!((rate - 48000.0).abs() < 4000.0, "{rate}");
        }
    }
    // 何度も落ちるものは、もう開かない。選び直したら、もう一度
    let e = Stream::open(key, &[], false, &silent).err().unwrap();
    assert!(e.contains("何度も止まった"), "{e}");
    asio::forgive(key);
    assert!(Stream::open(key, &[], false, &silent).is_ok());
}

#[test]
fn tells_why_it_cannot_open() {
    let (device, ..) = fake("init=0");
    let e = Stream::open(asio::parse(&device).unwrap(), &[48000], false, &silent).err().unwrap();
    assert!(e.contains("the fake refuses"), "{e}");
    // 共有モードで鳴らして、わけを言う（使っている人の機器は開かない）
    if std::env::var_os("LEMONTEAVIDEO_AUDIO_DEVICE").is_some()
        && let Some(o) = output::open(&settings(&device), &Preference::default(), &silent)
    {
        let w = o.warning.clone().unwrap();
        assert!(o.mode == OutputMode::Shared && w.contains("ASIO") && w.contains("the fake refuses"), "{w}");
        // 本物のドライバーも、試験では開かない
        assert!(Stream::open("Some Real Driver", &[], false, &silent).is_err());
    }
}

/// 録音しながら流す伴奏: 頭の音が鳴った時刻が分かる
#[test]
fn the_backing_tells_when_it_sounded() {
    assert_eq!(speaker::rate(&fake("rate=44100").0), Ok(48000));
    assert_eq!(speaker::rate(&fake("rate=44100;rates=44100").0), Ok(44100));

    // (10 ms の余裕は 2 つ分・1 つ分、ドライバーの中に 1 つ分)
    tells_the_time("", 256 * 3);
    tells_the_time("min=64;max=16384;step=64;pref=8192", 8192 * 2);
}

fn tells_the_time(options: &str, latency: usize) {
    let (device, file, times) = fake(options);
    let x: Vec<f32> = (0..96_000).map(|i| (i % 1000 + 1) as f32 / 1024.0).collect();
    let s = Speaker::start(&device, Sound { rate: 48000, data: Arc::new([x.clone(), x]) }, -4800, 1.0).unwrap();
    // 鳴らしている間は、開き直さずに答える
    assert_eq!(speaker::rate(&device), Ok(48000));
    let c = s.clock();
    wait("時刻が分かる", || c.zero().is_some());
    assert_eq!(s.latency_frames() as usize, latency);
    let zero = c.zero().unwrap();
    wait("最後まで流れる", || s.done());
    let (breaks, late) = (s.breaks(), c.late().unwrap());
    assert!(!s.lost());
    drop(s);
    let raw = heard(&file);
    // ファイルの頭が鳴った時刻は、偽のドライバーが書いている
    let began: i64 = std::fs::read_to_string(&times).unwrap().trim().parse().unwrap();
    let at = raw.chunks_exact(8).position(|f| f[..4] != [0; 4]).unwrap();
    assert_eq!(at, latency + 4800);
    let off = |t: i64| (t - began) as f64 / 1e4 - at as f64 / 48.0;
    println!("{options}: 頭の時刻のずれ {:.3} ms、終わりに見たもの {:.3} ms、途切れ {breaks}", off(zero), off(late));
    assert!(off(zero).abs() < 1.5 && (breaks > 0 || off(late).abs() < 1.5));
    assert!(now() > began);
    let _ = std::fs::remove_file(&times);
}

#[test]
fn the_panel_changes_a_running_driver() {
    let (device, ..) = fake("pref2=1024");
    let key = asio::parse(&device).unwrap();
    let o = output::open(&settings(&device), &Preference::default(), &silent).unwrap();
    assert_eq!((asio::now(key).unwrap().buffer, o.latency_frames()), (256, 512));
    asio::panel(key, || {});
    wait("作り直す", || asio::now(key).is_some_and(|n| n.buffer == 1024));
    assert_eq!((o.latency_frames(), o.lost()), (2048, false));
    // 分かったことは、画面で使う
    let f = asio::facts(key, || {}).unwrap().unwrap();
    assert_eq!((f.outputs, f.sizes), (vec!["Out 1".into(), "Out 2".into()], (64, 2048, 1024, -1)));
    // 画面のないドライバー
    let (device, ..) = fake("");
    let key = asio::parse(&device).unwrap();
    let _o = output::open(&settings(&device), &Preference::default(), &silent).unwrap();
    asio::panel(key, || {});
    wait("画面がないと分かる", || asio::panel_error(key).is_some());
}

/// 閉じてすぐに同じ形で開き直せば、ドライバーを止めずに続ける。違う形なら、止めてから開く
#[test]
fn opens_again_without_stopping() {
    let (device, _, times) = fake("");
    let key = asio::parse(&device).unwrap();
    let began = || std::fs::read_to_string(&times).unwrap().lines().count();
    let made = Arc::new(AtomicU64::new(0));
    let open = |rate: u32| {
        let m = made.clone();
        Stream::open(key, &[rate], false, &move |r, _| {
            assert_eq!(r, rate);
            let m = m.clone();
            Box::new(move |b| _ = m.fetch_add(b.len() as u64 / 2, Relaxed))
        })
        .unwrap()
    };
    let calls = |s: &Stream| {
        let n = made.load(Relaxed);
        wait("音を頼まれる", || made.load(Relaxed) > n + 1000);
        assert!(!s.lost() && asio::now(key).is_some());
    };
    let s = open(48000);
    calls(&s);
    drop(s);
    assert!(asio::now(key).is_none());
    let t = Instant::now();
    let s = open(48000);
    assert!(t.elapsed().as_millis() < 100, "{:?}", t.elapsed());
    calls(&s);
    assert_eq!(began(), 1);
    drop(s);
    let s = open(44100);
    calls(&s);
    assert_eq!(began(), 2);
    drop(s);
    // 開き直さなければ、止まる
    std::thread::sleep(Duration::from_millis(2600));
    let s = open(44100);
    calls(&s);
    assert_eq!(began(), 3);
}

/// 1 つしか開けないドライバーを: 調べている・設定画面を開いている間に鳴らす、鳴らしている間に調べる、閉じてすぐに、ほかの形・ほかのドライバーで開く
#[test]
fn never_loads_the_same_driver_twice() {
    let (device, ..) = fake(&format!("single=one-{};load=300;modal=1;pref2=512", std::process::id()));
    let key = asio::parse(&device).unwrap();
    let ask = |key: &str| {
        let t = Instant::now();
        loop {
            if let Some(f) = asio::facts(key, || {}) {
                return f;
            }
            assert!(t.elapsed().as_secs() < 8);
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    // 調べている途中で
    assert_eq!(asio::facts(key, || {}), None);
    std::thread::sleep(Duration::from_millis(150));
    let s = Stream::open(key, &[48000], false, &silent).unwrap();
    // 鳴らしている間に、一覧を更新して、もう一度調べる
    for _ in 0..2 {
        assert_eq!(ask(key).unwrap().outputs.len(), 2);
        asio::refresh();
    }
    // このアプリの、ほかの所で
    let e = Stream::open(key, &[48000], false, &silent).err().unwrap();
    assert!(e.contains("ほかの所"), "{e}");
    assert_eq!(speaker::rate(&device), Ok(48000));
    assert!(!s.lost() && asio::now(key).is_some());
    drop(s);
    // 同じ機器の、別のドライバーのつもり
    let other = format!("{key};outs=4");
    let s = Stream::open(&other, &[48000], false, &silent).unwrap();
    assert_eq!(ask(&other).unwrap().outputs.len(), 4);
    drop(s);
    assert_eq!(ask(key).unwrap().outputs.len(), 2);
    asio::refresh();
    assert_eq!(ask(key).unwrap().outputs.len(), 2);
    // 設定画面を開いたまま（閉じてから開く）
    asio::panel(key, || {});
    std::thread::sleep(Duration::from_millis(900));
    let s = Stream::open(key, &[48000], false, &silent).unwrap();
    assert!(asio::panel_error(key).is_none() && !s.lost());
}

/// ほかの方式で開く前に、閉じたばかりのドライバーを離す
#[test]
fn lets_go_before_another_mode() {
    if std::env::var_os("LEMONTEAVIDEO_AUDIO_DEVICE").is_none() {
        return;
    }
    let (device, file, _) = fake("");
    let log = file.with_extension("log");
    let device = format!("{device};log={}", log.display());
    for by_speaker in [false, true] {
        let _ = std::fs::remove_file(&log);
        drop(output::open(&settings(&device), &Preference::default(), &silent).unwrap());
        if by_speaker {
            let _ = speaker::rate("");
        } else {
            let _ = output::open(&OutputSettings::default(), &Preference::default(), &silent);
        }
        let l = std::fs::read_to_string(&log).unwrap();
        assert_eq!(l.lines().collect::<Vec<_>>(), ["init", "start", "stop", "dispose", "release"]);
    }
    let _ = std::fs::remove_file(&log);
}

/// 片付けで返ってこないドライバーでも、止まったことは、すぐに分かる
#[test]
fn knows_at_once_that_it_stopped() {
    let (device, ..) = fake("change=30;hold=1");
    let o = output::open(&settings(&device), &Preference::default(), &silent).unwrap();
    let t = Instant::now();
    wait("止まったと分かる", || o.lost());
    assert!(t.elapsed().as_secs() < 2, "{:?}", t.elapsed());
}

/// 読み込むのも、動き始めるのも遅いドライバーで、すぐに「使えなくなった」としない
#[test]
fn waits_for_a_slow_driver() {
    let (device, ..) = fake("load=2200;late=2300");
    let s = Speaker::live(&device, 48000, |_, _| Box::new(|b| b.fill(0.0))).unwrap();
    let t = Instant::now();
    while t.elapsed().as_millis() < 3000 {
        assert!(!s.lost(), "{:?}", t.elapsed());
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(s.clock().zero().is_some());
}

/// 鳴らしていないドライバーのことは、裏で開いて調べる
#[test]
fn asks_an_idle_driver() {
    let key = "fake:outs=3;pref=480;min=48;max=960;step=48";
    let (tx, rx) = std::sync::mpsc::channel();
    assert_eq!(asio::facts(key, move || tx.send(()).unwrap()), None);
    rx.recv_timeout(Duration::from_secs(8)).unwrap();
    let f = asio::facts(key, || {}).unwrap().unwrap();
    assert_eq!((f.outputs.len(), f.rates.clone()), (3, vec![44100, 48000, 96000]));
    assert_eq!(f.buffers(), [48, 96, 192, 240, 384, 480, 768, 960]);
    assert_eq!(Choice::load(key), Choice::default());
    let (tx, rx) = std::sync::mpsc::channel();
    assert_eq!(asio::facts("fake:init=0", move || tx.send(()).unwrap()), None);
    rx.recv_timeout(Duration::from_secs(8)).unwrap();
    assert!(asio::facts("fake:init=0", || {}).unwrap().is_err());
}
