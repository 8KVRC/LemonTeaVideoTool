//! 形式ごとのホストの試験。
//! - CLAP・OpenFX: 試験用のプラグイン（`lemonteavideo-plugin-testkit`）を関数で直接登録したものと、DLL を読み込んだもの
//! - LTV: 見本（`plugins/ltv-samples`）。映像のエフェクト・音声の出力（WAV）・書き出しのあと（同梱の ffmpeg.exe）
//! - VST3: この PC のプラグイン（Kilohearts の kHs Gain があれば）
//! - 調べるのを別のプロセスにする仕組み: 落ちる・固まるプラグインでもこのプロセスが続く

use lemonteavideo_core::PluginEffect;
use lemonteavideo_plugin::*;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join("lemonteavideo_plugin_tests").join(name);
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn vals(v: &[(&str, f64)]) -> BTreeMap<String, f64> {
    v.iter().map(|(k, x)| (k.to_string(), *x)).collect()
}

/// 試験用のプラグインの DLL（cargo が作ったもののうち一番新しいもの）
fn testkit_dll() -> Option<PathBuf> {
    let target = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/debug");
    let mut c: Vec<PathBuf> = vec![target.join("lemonteavideo_plugin_testkit.dll"), target.join("deps").join("lemonteavideo_plugin_testkit.dll")];
    if let Ok(rd) = std::fs::read_dir(target.join("build").join("lemonteavideo-plugin-testkit")) {
        c.extend(rd.flatten().map(|e| e.path().join("out").join("lemonteavideo_plugin_testkit.dll")));
    }
    c.into_iter().filter(|p| p.is_file()).max_by_key(|p| std::fs::metadata(p).and_then(|m| m.modified()).ok())
}

fn copy_as(src: &Path, dir: &Path, name: &str) -> PathBuf {
    let p = dir.join(name);
    std::fs::copy(src, &p).unwrap();
    p
}

// 試験用のプラグインは同じ ABI の型の別の写しを使っているので、場所をそのまま読み替える
fn clap_entry() -> &'static clap_abi::clap_plugin_entry {
    unsafe { &*(&lemonteavideo_plugin_testkit::clap_test::clap_entry as *const _ as *const clap_abi::clap_plugin_entry) }
}

fn ofx_register(path: &Path) -> Result<()> {
    unsafe {
        ofx::register_entry(
            path,
            std::mem::transmute::<unsafe extern "C" fn() -> std::ffi::c_int, unsafe extern "C" fn() -> std::ffi::c_int>(lemonteavideo_plugin_testkit::ofx_test::count),
            std::mem::transmute::<unsafe extern "C" fn(std::ffi::c_int) -> *mut lemonteavideo_plugin_testkit::ofx_abi::OfxPlugin, unsafe extern "C" fn(std::ffi::c_int) -> *mut ofx_abi::OfxPlugin>(lemonteavideo_plugin_testkit::ofx_test::get),
        )
    }
}

fn ltv_register(path: &Path) -> Result<()> {
    unsafe { ltv::register_entry(path, std::mem::transmute::<unsafe extern "C" fn(*const ltv_samples::ltv_abi::ltv_host) -> *const ltv_samples::ltv_abi::ltv_plugin_list, ltv_abi::ltv_plugin_entry_fn>(ltv_samples::ltv_plugin_entry)) }
}

fn stereo(n: usize, v: f32) -> Vec<f32> {
    vec![v; n * 2]
}

/// 一覧に登録する試験はどれもこのパスを使う（同時に走る試験が、同じ番号のプラグインを別のパスで登録し直すと、
/// 作る途中のものが「信頼していない」になる）
const REGISTERED_CLAP: &str = "C:/virtual/registered.clap";

#[test]
fn clap_gain_values_state_and_latency() {
    let path = Path::new("C:/virtual/test.clap");
    clap::register_entry(path, clap_entry()).unwrap();
    let infos = clap::inspect(path).unwrap();
    assert_eq!(infos.len(), 8);
    let g = infos.iter().find(|p| p.id == "clap:jp.lemonkaju.test.gain").unwrap();
    assert_eq!(g.kind, Kind::AudioEffect);
    assert_eq!(g.channels, (2, 2));
    assert_eq!(g.params.len(), 2);
    assert_eq!(g.params[0].name, "Gain");
    assert_eq!(g.params[1].kind, ParamKind::Bool);
    let d = infos.iter().find(|p| p.id == "clap:jp.lemonkaju.test.delay").unwrap();
    assert_eq!(d.latency, 64);

    // 値: -6.0206 dB で半分
    let mut fx = clap::ClapAudio::new(path, "jp.lemonkaju.test.gain", 48000, 512, lemonteavideo_core::AudioLayout::Stereo).unwrap();
    let mut buf = stereo(1000, 0.8);
    fx.process(&mut buf, 2, &vals(&[("0", -6.0206)]));
    assert!(buf.iter().all(|x| (x - 0.4).abs() < 1e-3), "{:?}", &buf[..4]);
    // 状態を取り出して別のインスタンスに入れると同じ値
    let st = fx.save_state().unwrap();
    let mut fx2 = clap::ClapAudio::new(path, "jp.lemonkaju.test.gain", 48000, 512, lemonteavideo_core::AudioLayout::Stereo).unwrap();
    assert!(fx2.load_state(&st));
    assert!((fx2.values()["0"] + 6.0206).abs() < 1e-9);
    let mut b2 = stereo(10, 1.0);
    fx2.process(&mut b2, 2, &BTreeMap::new());
    assert!((b2[0] - 0.5).abs() < 1e-3);
    // モノラルのミックスでも処理できる
    let mut mono = vec![1.0f32; 100];
    fx2.process(&mut mono, 1, &BTreeMap::new());
    assert!((mono[0] - 0.5).abs() < 1e-3);

    // 遅れ: 64 サンプル遅れて出る
    let mut dl = clap::ClapAudio::new(path, "jp.lemonkaju.test.delay", 48000, 512, lemonteavideo_core::AudioLayout::Stereo).unwrap();
    assert_eq!(dl.latency(), 64);
    let mut imp = vec![0f32; 400];
    imp[0] = 1.0;
    imp[1] = 1.0;
    dl.process(&mut imp, 2, &BTreeMap::new());
    assert_eq!(imp[64 * 2], 1.0);
    assert_eq!(imp[0], 0.0);
}

/// サイドチェインや 6ch の出力を持つ CLAP には、言ったとおりのポートとチャンネルを渡す（ステレオのタイムラインでも）。
/// 有効にするたびに「遅れが変わった」と知らせるものを、処理のたびに作り直さない。設定からなくなった値は元に戻る
#[test]
fn clap_ports_latency_and_removed_values() {
    let path = Path::new("C:/virtual/ports.clap");
    clap::register_entry(path, clap_entry()).unwrap();
    let mut fx = clap::ClapAudio::new(path, "jp.lemonkaju.test.ports", 48000, 256, lemonteavideo_core::AudioLayout::Stereo).unwrap();
    let run = |fx: &mut clap::ClapAudio, v: &[(&str, f64)]| {
        let mut b = stereo(600, 0.25);
        fx.process(&mut b, 2, &vals(v));
        b[1199]
    };
    assert!((run(&mut fx, &[("0", 6.0)]) - 0.25 * 1.995).abs() < 1e-3);
    assert_eq!(run(&mut fx, &[]), 0.25);
    for _ in 0..3 {
        run(&mut fx, &[("0", 0.0)]);
    }
    assert_eq!(fx.values()["1"], 1.0);
    // 5.1 のタイムライン: 入力が 2ch なので、ステレオまでとして掛ける
    let mut fx = clap::ClapAudio::new(path, "jp.lemonkaju.test.ports", 48000, 256, lemonteavideo_core::AudioLayout::L5_1).unwrap();
    let mut b = vec![0.25; 6 * 300];
    fx.process(&mut b, 6, &vals(&[("0", 6.0)]));
    assert!((b[0] - 0.25 * 1.995).abs() < 1e-3 && b[2] == 0.25);
}

/// 画面で変えた値を処理のときにだけ知らせる CLAP: 窓を閉じなくても書き戻しに出る。開いただけなら何も出ない
#[test]
fn clap_gui_change_is_written_back() {
    let path = Path::new("C:/virtual/gui.clap");
    clap::register_entry(path, clap_entry()).unwrap();
    let info = clap::inspect(path).unwrap().into_iter().find(|p| p.id == "clap:jp.lemonkaju.test.guigain").unwrap();
    let mut e = PluginEffect::new(info.id.clone(), "g");
    e.params.insert("0".into(), -3.0);
    let mut s = window::Session::open(&info, &e).unwrap();
    assert_eq!(s.tick(), None);
    lemonteavideo_plugin_testkit::clap_test::gui_turn(-12.0);
    let ed = s.tick().expect("変わった知らせがない");
    let n = ed.apply_to(&e);
    assert_eq!(n.params["0"], -12.0);
    assert!(n.state.is_some());
    assert_eq!(s.tick(), None);
    assert_eq!(s.finish(), None);
    // 書き戻した設定で開き直すと同じ値
    let mut fx = clap::ClapAudio::new(path, "jp.lemonkaju.test.guigain", 48000, 512, lemonteavideo_core::AudioLayout::Stereo).unwrap();
    let raw = b64::decode(n.state.as_deref().unwrap()).unwrap();
    assert!(fx.load_state(&raw));
    assert_eq!(fx.values()["0"], -12.0);
}

/// 3ch 以上のミックス: 対応するプラグイン (6ch のポート) には全部のチャンネルを渡し、ステレオのプラグインは
/// 「前の L/R だけ」(既定) か「2ch ずつ全部」(同じ設定の実体を組の数だけ)
#[test]
fn clap_surround_native_front_and_pairs() {
    use lemonteavideo_core::{AudioLayout, PluginChannels};
    let path = Path::new(REGISTERED_CLAP);
    clap::register_entry(path, clap_entry()).unwrap();
    registry::register(clap::inspect(path).unwrap());
    let run = |id: &str, mode: PluginChannels, layout: AudioLayout| {
        let mut e = PluginEffect::new(format!("clap:{id}"), id);
        e.channel_mode = mode;
        e.params.insert("0".into(), -6.0206);
        let mut fx = registry::create_audio(&e, 48000, 1024, false, layout).unwrap();
        let n = layout.channels();
        // チャンネルごとに違う値（並べ替えの間違いが分かるように）
        let mut buf: Vec<f32> = (0..n * 300).map(|i| 0.8 - (i % n) as f32 * 0.05).collect();
        let v = e.params.clone();
        fx.process(&mut buf, n, &v);
        (fx.channels(), buf[..n].to_vec())
    };
    let half = |id: &str, mode: PluginChannels| {
        let (n, b) = run(id, mode, AudioLayout::L5_1);
        // 入力の違いを戻して比べる
        (n, b.iter().enumerate().map(|(k, v)| v * 0.8 / (0.8 - k as f32 * 0.05)).collect::<Vec<f32>>())
    };
    let near = |a: &[f32], b: &[f32]| a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-3);
    // 位置ごとの倍率 (1 + 位置 / 100) を掛けたゲイン 0.5
    let by_pos = |pos: &[u8]| pos.iter().map(|&p| 0.4 * (1.0 + p as f32 / 100.0)).collect::<Vec<f32>>();
    // 5.1 のポートのプラグイン: 全部。プラグインは逆の並びにするので、surround の並びを読んで並べ替える
    let (n, b) = half("jp.lemonkaju.test.gain6", PluginChannels::Front);
    assert_eq!(n, 6);
    assert!(near(&b, &by_pos(&[0, 1, 2, 3, 4, 5])), "{b:?}");
    // 6.1: configurable-audio-ports で 7ch にし、後ろの中央 (8)・横 (9・10) も位置どおり
    let (n, b) = run("jp.lemonkaju.test.gain6", PluginChannels::Front, AudioLayout::L6_1);
    assert_eq!(n, 7);
    let want: Vec<f32> = [0u8, 1, 2, 3, 8, 9, 10].iter().enumerate().map(|(k, &p)| 0.5 * (1.0 + p as f32 / 100.0) * (0.8 - k as f32 * 0.05)).collect();
    assert!(near(&b, &want), "{b:?} {want:?}");
    // audio-ports-config: ステレオが既定のプラグインも、7.1 の組み合わせを選んで 8ch 全部
    let (n, b) = run("jp.lemonkaju.test.gaincfg", PluginChannels::Front, AudioLayout::L7_1);
    assert_eq!(n, 8);
    let want: Vec<f32> = (0..8).map(|k| 0.5 * (0.8 - k as f32 * 0.05)).collect();
    assert!(near(&b, &want), "{b:?}");
    // 合う組み合わせがない 2.1 (3ch) はステレオのまま
    let (n, _) = run("jp.lemonkaju.test.gaincfg", PluginChannels::Front, AudioLayout::L2_1);
    assert_eq!(n, 2);
    // ステレオのプラグイン: 前の L/R だけ (ほかはそのまま。遅れはミキサーが合わせる)
    let (n, b) = half("jp.lemonkaju.test.gain", PluginChannels::Front);
    assert_eq!(n, 2);
    assert!(near(&b, &[0.4, 0.4, 0.8, 0.8, 0.8, 0.8]), "{b:?}");
    // 2ch ずつ全部
    let (n, b) = half("jp.lemonkaju.test.gain", PluginChannels::Pairs);
    assert_eq!(n, 6);
    assert!(near(&b, &[0.4; 6]), "{b:?}");
    // 余った 1ch (5.0 の 5ch 目) もモノラルで掛かる
    let mut e = PluginEffect::new("clap:jp.lemonkaju.test.gain", "g");
    e.channel_mode = PluginChannels::Pairs;
    e.params.insert("0".into(), -6.0206);
    let mut fx = registry::create_audio(&e, 48000, 1024, false, AudioLayout::L5_0).unwrap();
    let mut buf = vec![0.8f32; 5 * 100];
    fx.process(&mut buf, 5, &e.params.clone());
    assert!(near(&buf[..5], &[0.4; 5]), "{:?}", &buf[..5]);
}

#[test]
fn ofx_invert_params_and_render() {
    let path = Path::new("C:/virtual/test.ofx");
    ofx_register(path).unwrap();
    let infos = ofx::inspect(path).unwrap();
    assert_eq!(infos.len(), 1);
    let i = &infos[0];
    assert_eq!(i.id, "ofx:jp.lemonkaju.test.invert");
    assert_eq!(i.name, "Test Invert");
    assert_eq!(i.kind, Kind::VideoEffect);
    let keys: Vec<&str> = i.params.iter().map(|p| p.key.as_str()).collect();
    assert_eq!(keys, ["amount", "tint.r", "tint.g", "tint.b", "enabled"]);
    assert_eq!(i.params[0].default, 1.0);
    assert_eq!(i.params[1].group, "Tint");

    let mut fx = ofx::OfxVideo::new(path, "jp.lemonkaju.test.invert").unwrap();
    // 4x2 の画像。左上だけ赤
    let mut px = vec![0, 0, 0, 255].repeat(8);
    px[0] = 255;
    let mut img = Image::rgba8(4, 2, px);
    let text = BTreeMap::new();
    let v = vals(&[("amount", 1.0), ("tint.r", 1.0), ("tint.g", 1.0), ("tint.b", 1.0)]);
    let ctx = VideoCtx { time: 0.5, frame_rate: 30.0, sequence_size: (4, 2), render_scale: 1.0, values: &v, text: &text, color: Default::default() };
    fx.render(&mut img, &ctx).unwrap();
    // 反転: 左上は (0, 255, 255)、ほかは白。上下の向きも保つ
    assert_eq!(&img.to_u8()[0..4], &[0, 255, 255, 255]);
    assert_eq!(&img.to_u8()[4..8], &[255, 255, 255, 255]);
    assert_eq!(&img.to_u8()[16..20], &[255, 255, 255, 255]);
    // 色の値（tint.g = 0）と量（0.5）
    let v = vals(&[("amount", 0.5), ("tint.g", 0.0)]);
    let ctx = VideoCtx { time: 0.0, frame_rate: 30.0, sequence_size: (4, 2), render_scale: 1.0, values: &v, text: &text, color: Default::default() };
    let mut img = Image::rgba8(4, 2, vec![200, 200, 200, 255].repeat(8));
    fx.render(&mut img, &ctx).unwrap();
    assert_eq!(img.to_u8()[1], 0);
    assert!((img.to_u8()[0] as i32 - 128).abs() <= 1, "{}", img.to_u8()[0]);
}

fn pq(nits: f64) -> f64 {
    let (m1, m2) = (2610.0 / 16384.0, 2523.0 / 4096.0 * 128.0);
    let (c1, c2, c3) = (3424.0 / 4096.0, 2413.0 / 4096.0 * 32.0, 2392.0 / 4096.0 * 32.0);
    let p = (nits / 10000.0f64).powf(m1);
    ((c1 + c2 * p) / (1.0 + c3 * p)).powf(m2)
}

/// 色の管理（OpenFX 1.5）: 宣言したプラグインには頼まれた色空間に直して渡し、出力の色空間からタイムラインに戻す
#[test]
fn ofx_colour_management() {
    use lemonteavideo_plugin_testkit::ofx_cm_test as t;
    let path = Path::new("C:/virtual/cm.ofx");
    unsafe {
        ofx::register_entry(
            path,
            std::mem::transmute::<unsafe extern "C" fn() -> std::ffi::c_int, unsafe extern "C" fn() -> std::ffi::c_int>(t::count),
            std::mem::transmute::<unsafe extern "C" fn(std::ffi::c_int) -> *mut lemonteavideo_plugin_testkit::ofx_abi::OfxPlugin, unsafe extern "C" fn(std::ffi::c_int) -> *mut ofx_abi::OfxPlugin>(t::get),
        )
        .unwrap();
    }
    let info = &ofx::inspect(path).unwrap()[0];
    assert!(info.details.iter().any(|(k, v)| k == "色の管理" && v == "Core"), "{:?}", info.details);
    let hdr = ColorInfo { primaries: ltv_abi::LTV_PRIMARIES_BT2020, transfer: ltv_abi::LTV_TRANSFER_PQ, sdr_white: pq(203.0) as f32, peak_nits: 1000.0 };
    let text = BTreeMap::new();
    let run = |pref: Vec<&'static str>, out: &'static str, gain: f64, sig: f64| -> (f64, String) {
        *t::PREFERRED.lock().unwrap() = pref;
        *t::OUTPUT.lock().unwrap() = out;
        let mut fx = ofx::OfxVideo::new(path, t::ID).unwrap();
        assert!(fx.hdr_aware());
        let q = (sig * 65535.0).round() as u16;
        let mut img = Image::rgba16(2, 1, vec![q, q, q, 65535, 0, 0, 0, 65535]);
        let v = vals(&[("gain", gain)]);
        fx.render(&mut img, &VideoCtx { time: 0.0, frame_rate: 30.0, sequence_size: (2, 1), render_scale: 1.0, values: &v, text: &text, color: hdr }).unwrap();
        let mut f = Vec::new();
        img.to_f32(&mut f);
        (f[1] as f64, t::SEEN.lock().unwrap().last().cloned().unwrap_or_default())
    };
    // 直線の BT.2020 を頼む（知らない名前は飛ばす）: 1000 nits の半分は 500 nits。SDR の白で切れない
    let (o, seen) = run(vec!["ACEScct", "lin_rec2020"], "", 0.5, pq(1000.0));
    assert_eq!(seen, "lin_rec2020");
    assert!((o - pq(500.0)).abs() < 2e-4, "{o} {}", pq(500.0));
    // 頼まなければタイムラインの PQ のまま
    let (o, seen) = run(vec![], "", 0.5, pq(1000.0));
    assert_eq!(seen, "rec2100_pq_display");
    assert!((o - pq(1000.0) * 0.5).abs() < 2e-4);
    // 出力は直線の BT.2020 と答えたら、そこから PQ に戻す
    let (o, _) = run(vec!["rec2100_pq_display"], "lin_rec2020", 1.0, pq(1000.0));
    assert!((o - pq(pq(1000.0) * 203.0)).abs() < 2e-4, "{o}");
}

#[test]
fn ltv_samples_all_extension_points() {
    let path = Path::new("C:/virtual/samples.ltvplugin");
    ltv_register(path).unwrap();
    let infos = ltv::inspect(path).unwrap();
    let kinds: Vec<Kind> = infos.iter().map(|p| p.kind).collect();
    assert_eq!(kinds, [Kind::VideoEffect, Kind::AudioOutput, Kind::PostExport]);
    assert_eq!(infos[0].params[0].kind, ParamKind::Bool);
    assert_eq!(infos[2].params[0].choices, ["720", "480", "360"]);

    // 映像のエフェクト
    let mut fx = ltv::LtvVideo::new(path, "jp.lemonkaju.sample.invert").unwrap();
    let mut img = Image::rgba8(2, 1, vec![10, 20, 30, 255, 250, 250, 250, 128]);
    let text = BTreeMap::new();
    let v = vals(&[("invert", 1.0), ("brightness", 0.0)]);
    fx.render(&mut img, &VideoCtx { time: 0.0, frame_rate: 30.0, sequence_size: (2, 1), render_scale: 1.0, values: &v, text: &text, color: Default::default() }).unwrap();
    assert_eq!(img.to_u8(), [245, 235, 225, 255, 5, 5, 5, 128]);
    // 16 ビットの画像は 16 ビットの精度のまま float で渡る (8 ビットに落ちない。A100)。HDR を理解しないプラグイン (A85)
    let mut img = Image::rgba16(2, 1, vec![1000, 30001, 65535, 65535, 12345, 0, 40000, 32768]);
    fx.render(&mut img, &VideoCtx { time: 0.0, frame_rate: 30.0, sequence_size: (2, 1), render_scale: 1.0, values: &v, text: &text, color: Default::default() }).unwrap();
    let lemonteavideo_plugin::Pixels::Rgba16(d) = &img.pixels else { panic!("16 ビットのまま返る") };
    let want = [64535u16, 35534, 0, 65535, 53190, 65535, 25535, 32768];
    assert!(d.iter().zip(want).all(|(a, b)| a.abs_diff(b) <= 1), "{d:?}");
    assert!(!fx.hdr_aware());

    // 音声の出力: WAV に書く
    let dir = tmp("ltv_wav");
    let wav = dir.join("out.wav");
    let devs = ltv::list_devices(path, "jp.lemonkaju.sample.wav_output").unwrap();
    assert_eq!(devs.len(), 1);
    assert_eq!(devs[0].id, "wav");
    let mut texts = BTreeMap::new();
    texts.insert("path".to_string(), wav.to_string_lossy().into_owned());
    let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let c2 = calls.clone();
    let s = ltv::AudioOutputStream::open(path, "jp.lemonkaju.sample.wav_output", "wav", &BTreeMap::new(), &texts, (48000, 2), &move |rate, ch| {
        assert_eq!((rate, ch), (48000, 2));
        let c3 = c2.clone();
        Box::new(move |b: &mut [f32]| {
            c3.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            b.fill(0.25);
        })
    })
    .unwrap();
    // 1.7: 再生の音量を出力の側で持つ (見本は WAV に書くときに掛ける。頭の音が等倍で書かれてから変える)
    std::thread::sleep(std::time::Duration::from_millis(60));
    assert_eq!(s.volume(), Some(1.0));
    assert!(s.set_volume(0.5));
    assert_eq!(s.volume(), Some(0.5));
    std::thread::sleep(std::time::Duration::from_millis(300));
    drop(s);
    assert!(calls.load(std::sync::atomic::Ordering::Relaxed) >= 10);
    let data = std::fs::read(&wav).unwrap();
    assert_eq!(&data[0..4], b"RIFF");
    let n = u32::from_le_bytes(data[40..44].try_into().unwrap()) as usize;
    assert!(n >= 48000 * 2 * 4 / 10, "{n}");
    assert_eq!(data.len(), 44 + n);
    assert_eq!(f32::from_le_bytes(data[44..48].try_into().unwrap()), 0.25);
    // 終わりの方は音量 (0.5) を掛けてある
    assert_eq!(f32::from_le_bytes(data[data.len() - 4..].try_into().unwrap()), 0.125);

    // 書き出しのあと: 同梱の ffmpeg.exe で小さい版を作る
    let Some(ffmpeg) = lemonteavideo_core::testsupport::ffmpeg_exe() else { return };
    let dir = tmp("ltv_post");
    let src = dir.join("movie.mp4");
    let st = std::process::Command::new(&ffmpeg)
        .args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i", "testsrc=size=1280x720:rate=30", "-f", "lavfi", "-i", "sine=frequency=440", "-t", "2", "-c:v", "mpeg4", "-c:a", "aac", "-shortest"])
        .arg(&src)
        .status()
        .unwrap();
    assert!(st.success());
    struct P {
        last: f64,
        reports: usize,
        outputs: Vec<PathBuf>,
    }
    impl ltv::Progress for P {
        fn report(&mut self, f: f64, _m: &str) {
            self.last = f;
            self.reports += 1;
        }
        fn cancelled(&self) -> bool {
            false
        }
        fn add_output(&mut self, p: &Path) {
            self.outputs.push(p.to_path_buf());
        }
    }
    let mut p = P { last: -1.0, reports: 0, outputs: vec![] };
    let info = ltv::ExportInfo { output: src.clone(), ffmpeg: Some(ffmpeg.clone()), duration: 2.0, width: 1280, height: 720, frame_rate: 30.0, ..Default::default() };
    let mut t = BTreeMap::new();
    t.insert("suffix".to_string(), "_v".to_string());
    ltv::run_post_export(path, "jp.lemonkaju.sample.variants", &info, &vals(&[("height", 2.0)]), &t, &mut p).unwrap();
    assert_eq!(p.last, 1.0);
    assert!(p.reports >= 2);
    assert_eq!(p.outputs, [dir.join("movie_v_360.mp4")]);
    // 縦が 360 になっている
    let probe = std::process::Command::new(ffmpeg.with_file_name(if cfg!(windows) { "ffprobe.exe" } else { "ffprobe" })).args(["-v", "error", "-select_streams", "v:0", "-show_entries", "stream=height", "-of", "csv=p=0"]).arg(&p.outputs[0]).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&probe.stdout).trim(), "360");
    // 止める合図
    struct Stop;
    impl ltv::Progress for Stop {
        fn report(&mut self, _f: f64, _m: &str) {}
        fn cancelled(&self) -> bool {
            true
        }
        fn add_output(&mut self, _p: &Path) {
            panic!("止めたのにファイルを報告した");
        }
    }
    let r = ltv::run_post_export(path, "jp.lemonkaju.sample.variants", &info, &BTreeMap::new(), &BTreeMap::new(), &mut Stop);
    assert_eq!(r, Err("止めました".to_string()));
}

#[test]
fn registry_creates_effects_and_passes_missing() {
    let path = Path::new(REGISTERED_CLAP);
    clap::register_entry(path, clap_entry()).unwrap();
    registry::register(clap::inspect(path).unwrap());
    let mut e = PluginEffect::new("clap:jp.lemonkaju.test.gain", "Test Gain");
    e.params.insert("0".into(), 6.0);
    // 状態を保存してから作り直す
    let mut fx = registry::create_audio(&e, 48000, 1024, false, lemonteavideo_core::AudioLayout::Stereo).unwrap();
    let mut b = stereo(4, 0.1);
    fx.process(&mut b, 2, &e.values_at(0.0));
    assert!((b[0] - 0.1 * 1.995).abs() < 1e-3);
    e.state = Some(b64::encode(&fx.save_state().unwrap()));
    e.params.clear();
    let mut fx = registry::create_audio(&e, 48000, 1024, true, lemonteavideo_core::AudioLayout::Stereo).unwrap();
    let mut b = stereo(4, 0.1);
    fx.process(&mut b, 2, &BTreeMap::new());
    assert!((b[0] - 0.1 * 1.995).abs() < 1e-3, "状態から戻らない {}", b[0]);
    // この PC にないプラグイン
    let missing = PluginEffect::new("clap:jp.example.none", "ないもの");
    assert!(registry::create_audio(&missing, 48000, 1024, false, lemonteavideo_core::AudioLayout::Stereo).is_err());
    assert_eq!(registry::missing_label(&missing), "ないもの (この PC にないプラグイン)");
    // 種類が違う
    assert!(registry::create_video(&e).is_err());
}

#[test]
fn real_dlls_and_out_of_process_scan() {
    let Some(dll) = testkit_dll() else {
        eprintln!("試験用のプラグインの DLL がないので飛ばす");
        return;
    };
    let t_all = std::time::Instant::now();
    let dir = tmp("scan");
    let clap = copy_as(&dll, &dir, "testkit.clap");
    let ofxf = copy_as(&dll, &dir, "testkit.ofx");
    let crash = copy_as(&dll, &dir, "crash.clap");
    let hang = copy_as(&dll, &dir, "hang.clap");
    // DLL を読み込む経路（このプロセス）
    assert_eq!(scan::inspect(&clap).unwrap().len(), 8);
    assert_eq!(scan::inspect(&ofxf).unwrap()[0].params.len(), 5);
    eprintln!("このプロセスで読んだ: {:?}", t_all.elapsed());
    // 探す
    let files = scan::find_files(std::slice::from_ref(&dir));
    assert_eq!(files.len(), 4, "{files:?}");
    // 別のプロセスで調べる
    let exe = Path::new(env!("CARGO_BIN_EXE_lemonteavideo-plugin-scan"));
    let e = scan::inspect_out_of_process(exe, &clap, scan::TIMEOUT);
    assert!(e.error.is_none(), "{:?}", e.error);
    assert_eq!(e.plugins.len(), 8);
    assert!(e.size > 0 && e.modified > 0);
    eprintln!("別のプロセスで調べた: {:?}", t_all.elapsed());
    // 落ちる・固まるプラグインでも、このプロセスは続き、エラーの印が付く
    let t0 = std::time::Instant::now();
    let e = scan::inspect_out_of_process(exe, &crash, scan::TIMEOUT);
    eprintln!("落ちるプラグイン: {:?} ({:.1} 秒)", e.error, t0.elapsed().as_secs_f64());
    assert!(e.error.as_deref().is_some_and(|m| m.contains("終了")), "{:?}", e.error);
    let t0 = std::time::Instant::now();
    let e = scan::inspect_out_of_process(exe, &hang, std::time::Duration::from_secs(2));
    assert!(e.error.as_deref().is_some_and(|m| m.contains("応答がありません")), "{:?}", e.error);
    assert!(t0.elapsed() < std::time::Duration::from_secs(10));
    eprintln!("固まる: {:?}", t_all.elapsed());
    // 調べ直し: 変わっていないファイルは前の結果を使う
    let prev = scan::Cache { files: vec![scan::inspect_out_of_process(exe, &ofxf, scan::TIMEOUT)], version: scan::VERSION };
    let mut calls = 0;
    let c = scan::rescan(exe, std::slice::from_ref(&dir), &prev, false, std::time::Duration::from_secs(2), &mut |_, _, _| calls += 1, &std::sync::atomic::AtomicBool::new(false));
    assert!(c.files.iter().any(|f| f.path == ofxf && f.plugins.len() == 1));
    assert!(c.files.iter().filter(|f| f.error.is_some()).count() >= 2);
    assert!(calls >= 4);
    // 途中で止めても、まだ調べていないファイルは前の結果のまま
    let c2 = scan::rescan(exe, std::slice::from_ref(&dir), &c, true, std::time::Duration::from_secs(2), &mut |_, _, _| {}, &std::sync::atomic::AtomicBool::new(true));
    assert_eq!(c2.files, c.files);
}

/// この PC の VST3（Kilohearts の kHs Gain）で、調べる・値・状態・処理
#[test]
fn real_vst3_khs_gain() {
    let p = Path::new(r"C:\Program Files\Common Files\VST3\Kilohearts\kHs Gain.vst3");
    if !p.exists() {
        lemonteavideo_core::testsupport::skip_optional("VST3 の kHs Gain");
        return;
    }
    let infos = vst3::inspect(p).unwrap();
    eprintln!("{:#?}", infos.iter().map(|i| (&i.id, &i.name, &i.vendor, i.channels, i.params.len(), i.has_gui, i.latency)).collect::<Vec<_>>());
    let i = infos.iter().find(|i| i.kind == Kind::AudioEffect).expect("音声のエフェクトがない");
    let shown: Vec<&str> = i.params.iter().filter(|p| !p.hidden).map(|p| p.name.as_str()).collect();
    eprintln!("見せる値 {} 個: {:?} / 最後: {:?}", shown.len(), &shown[..shown.len().min(8)], i.params.last().map(|p| &p.name));
    assert!(shown.len() < 100, "隠すべき値が出ている");
    let gain = i.params.iter().find(|p| p.name.to_lowercase().contains("gain")).expect("ゲインの値がない");
    let cid = i.id.trim_start_matches("vst3:");
    let mut fx = vst3::Vst3Audio::new(p, cid, 48000, 1024, false, lemonteavideo_core::AudioLayout::Stereo).unwrap();
    let mut b = stereo(2048, 0.5);
    fx.process(&mut b, 2, &BTreeMap::new());
    let before = b[2047 * 2];
    // ゲインを一番下にすると小さくなる
    let mut b = stereo(2048, 0.5);
    fx.process(&mut b, 2, &vals(&[(&gain.key, 0.0)]));
    let mut b = stereo(2048, 0.5);
    fx.process(&mut b, 2, &vals(&[(&gain.key, 0.0)]));
    let after = b[2047 * 2];
    // 設定からなくなった値（元に戻すなど）は、送る前の値に戻る
    for _ in 0..4 {
        b = stereo(2048, 0.5);
        fx.process(&mut b, 2, &BTreeMap::new());
    }
    assert!((b[2047 * 2] - before).abs() < 1e-3, "{before} → {}", b[2047 * 2]);
    for _ in 0..4 {
        fx.process(&mut stereo(2048, 0.5), 2, &vals(&[(&gain.key, 0.0)]));
    }
    eprintln!("kHs Gain: 既定 {before} → ゲイン 0 で {after}");
    assert!(after.abs() < before.abs() * 0.5, "{before} → {after}");
    // 状態を取り出して入れ直すと値が戻る
    let st = fx.save_state().unwrap();
    let mut fx2 = vst3::Vst3Audio::new(p, cid, 48000, 1024, true, lemonteavideo_core::AudioLayout::Stereo).unwrap();
    assert!(fx2.load_state(&st));
    let v = fx2.values();
    assert!(v[&gain.key].abs() < 1e-6, "{}", v[&gain.key]);
    let mut b = stereo(2048, 0.5);
    fx2.process(&mut b, 2, &BTreeMap::new());
    assert!((b[2047 * 2] - after).abs() < 1e-4, "{} / {}", b[2047 * 2], after);
}
