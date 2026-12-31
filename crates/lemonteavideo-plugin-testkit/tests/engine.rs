//! 音声編集のエンジンで、外部のプラグイン（試験用の音源とエフェクト）を使う: 遅れの補正・オートメーション・聞きながらの設定の変更・書き出し

// 窓の試験だけが使うものもある
#![cfg_attr(not(windows), allow(unused_imports, dead_code))]

use lemonteavideo_core::PluginEffect;
use lemonteavideo_plugin::{clap, registry, vst3};
use lemonteavideo_plugin_testkit::tone::{AHEAD, VOLUME, WRONG};
use lemonteavideo_plugin_testkit::{synth_clap, vst3_test};
use lemonteavideo_song::edit::ChannelChange;
use lemonteavideo_song::model::{Fx, Insert, Processing, Shape, Source, Track};
use lemonteavideo_song::{Clip, Editor, Note, Op, Point, Song, TICKS, Tick};
use lemonteavideo_sound::bank::Bank;
use lemonteavideo_sound::engine::{Engine, Out};
use lemonteavideo_sound::plug;
use lemonteavideo_sound::render::{Span, Target, collect};
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

/// (CLAP の音源, VST3 の音源, VST3 のエフェクト)
fn plugins() -> [PluginEffect; 3] {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        let (a, b) = (Path::new("C:/virtual/engine.clap"), Path::new("C:/virtual/engine.vst3"));
        // SAFETY: 同じ ABI の型の別の写しなので、場所をそのまま読み替える。一覧は、終わりまで生きている
        unsafe {
            clap::register_entry(a, &*(&lemonteavideo_plugin_testkit::clap_test::clap_entry as *const _ as *const lemonteavideo_plugin::clap_abi::clap_plugin_entry)).unwrap();
            vst3::register_factory(b, vst3_test::GetPluginFactory());
        }
        registry::register(clap::inspect(a).unwrap().into_iter().chain(vst3::inspect(b).unwrap()).collect());
    });
    let hex = lemonteavideo_plugin::vst3_abi::cid_hex;
    [PluginEffect::new(format!("clap:{}", synth_clap::SYNTH_ID), "Test Synth"), PluginEffect::new(format!("vst3:{}", hex(&vst3_test::SYNTH)), "Test Synth 3"), PluginEffect::new(format!("vst3:{}", hex(&vst3_test::ECHO)), "Test Echo 3")]
}

fn notes(plugin: &PluginEffect, inserts: Vec<Insert>) -> Track {
    let list = [(0, 60, 100), (TICKS / 2, 64, 90), (TICKS * 5 / 4, 67, 127)].map(|(at, key, vel): (Tick, u8, u8)| Note::new(at, TICKS / 2, key, vel)).to_vec();
    let mut t = Track { source: Source::Plugin { plugin: Arc::new(plugin.clone()) }, clips: vec![Arc::new(Clip::notes(TICKS, TICKS * 4, list))], ..Default::default() };
    t.channel.inserts = inserts;
    t
}

fn insert(p: &PluginEffect) -> Insert {
    Insert { id: 1, on: true, ara: false, fx: Fx::Plugin(Arc::new(p.clone())) }
}

fn song(p: Processing, tracks: Vec<Track>) -> Editor {
    let mut s = Song::default();
    s.settings.audio_processing = p;
    let mut e = Editor::new(s);
    e.apply_all(tracks.into_iter().map(|track| Op::AddTrack { track, index: None }).collect()).unwrap();
    e
}

fn top(v: &[f64]) -> f64 {
    v.iter().fold(0.0, |m, v| m.max(v.abs()))
}

fn render(e: &Editor) -> Result<[Vec<f64>; 2], String> {
    let s = &e.song().settings;
    let bank = Bank::new(s.sample_rate, s.audio_processing, None);
    collect(e.song(), &bank, Span::of(e.song(), Some((0, TICKS * 6))), &[Target::Master], &AtomicBool::new(false)).map(|mut v| v.remove(0))
}

/// CLAP と VST3 の同じ音は、遅れのあるエフェクトを通しても、1 サンプルもずれずに打ち消し合う
#[test]
fn both_formats_line_up_through_a_late_effect() {
    let [a, b, echo] = plugins();
    for p in Processing::ALL {
        let mut late = b.clone();
        late.params.insert(AHEAD.to_string(), 1.0);
        let mut e = song(p, vec![notes(&a, vec![]), notes(&late, vec![insert(&echo)])]);
        let one = render(&song(p, vec![notes(&a, vec![])])).unwrap();
        // 120 BPM: 1 拍 = 24000 サンプル。鳴り始めは、ぴったり 1 拍目の終わりから（正弦波なので、最初の値は 0）
        assert!(one[0][..=24000].iter().all(|v| *v == 0.0) && one[0][24001].abs() > 1e-3);
        assert!((0.3..0.6).contains(&top(&one[0])), "{}", top(&one[0]));
        let id = e.song().tracks[1].id.clone();
        e.apply(Op::SetChannel { track: id, change: ChannelChange { invert: Some(true), ..Default::default() } }).unwrap();
        let v = render(&e).unwrap();
        let limit = if p == Processing::Float64 { 1e-9 } else { 1e-6 };
        assert!(top(&v[0]) < limit && top(&v[1]) < limit, "{p:?} {:e}", top(&v[0]));
    }
    assert_eq!(*WRONG.lock().unwrap(), Vec::<String>::new());
}

/// 値のオートメーション（音源とエフェクト）。やめると、動かす前の値に戻る
#[test]
fn lanes_move_the_knobs_of_plugins() {
    let [a, _, echo] = plugins();
    let mut e = song(Processing::Float64, vec![notes(&a, vec![insert(&echo)])]);
    let plain = render(&e).unwrap();
    let id = e.song().tracks[0].id.clone();
    let hold = |at, value| Point { shape: Shape::Hold, ..Point::new(at, value) };
    // エフェクトの音量は、はじめ半分（= 1 倍）。2 拍目からその半分に
    let lane = |param: String, points| Op::SetLane { track: id.clone(), param, points, on: true };
    e.apply(lane(format!("fx:1:{VOLUME}"), vec![hold(0, 0.5), hold(TICKS * 2, 0.25)])).unwrap();
    let v = render(&e).unwrap();
    let same = |x: &[f64], y: &[f64], by: f64| x.iter().zip(y).all(|(x, y)| (x - y * by).abs() < 1e-9);
    // 動かす値は 64 サンプルごと
    assert!(same(&v[0][..47900], &plain[0][..47900], 1.0) && same(&v[0][48100..], &plain[0][48100..], 0.5));
    // 音源の値も
    e.apply(lane(format!("source:{VOLUME}"), vec![hold(0, 1.0)])).unwrap();
    let w = render(&e).unwrap();
    assert!(same(&w[0], &v[0], 2.0));

    // 聞いているとき: 用意ができるまでは鳴らず、できたら鳴る。設定を変えても、鳴っている音は切れない
    let mut e = song(Processing::Float64, vec![notes(&a, vec![])]);
    let id = e.song().tracks[0].id.clone();
    let long = Clip::notes(0, TICKS * 400, vec![Note::new(0, TICKS * 400, 69, 127)]);
    let old = e.song().tracks[0].clips[0].id.clone();
    e.apply_all(vec![Op::RemoveClips { ids: vec![old] }, Op::AddClips { track: id.clone(), clips: vec![long] }]).unwrap();
    let bank = Bank::new(48000, Processing::Float64, None);
    let mut x = Engine::new(48000.0, Processing::Float64);
    let mut seen = 0;
    let mut play = |song: &Arc<Song>, new: bool| {
        if new || bank.version() != seen {
            seen = bank.version();
            x.set_song(song, &bank.view(song));
        }
        x.play(true);
        let mut v = [[0f64; 256]; 4];
        let [a, b, c, d] = &mut v;
        x.process(Out { master: [a, b], cue: [c, d] });
        top(&v[0])
    };
    assert_eq!(play(e.song(), true), 0.0);
    bank.sync(e.song());
    let until = |what: &str, f: &mut dyn FnMut() -> bool| {
        let t = Instant::now();
        while !f() {
            assert!(t.elapsed() < Duration::from_secs(10), "{what}");
            std::thread::sleep(Duration::from_millis(1));
        }
    };
    until("鳴る", &mut || (play(e.song(), false) - 0.5).abs() < 0.01);
    let mut louder = a.clone();
    louder.params.insert(VOLUME.to_string(), 0.75);
    e.apply(Op::SetTrack { id: id.clone(), name: None, color: None, source: Some(Source::Plugin { plugin: Arc::new(louder) }), fixed: None, index: None }).unwrap();
    bank.sync(e.song());
    let mut low = f64::MAX;
    let mut fresh = true;
    until("音量が変わる", &mut || {
        let v = play(e.song(), std::mem::take(&mut fresh));
        low = low.min(v);
        (v - 0.75).abs() < 0.01
    });
    assert!(low > 0.45, "切れた: {low}");
    // オートメーションの間だけ、その値
    e.apply(Op::SetLane { track: id.clone(), param: format!("source:{VOLUME}"), points: vec![hold(0, 0.1)], on: true }).unwrap();
    assert!((play(e.song(), true) - 0.1).abs() < 0.01);
    e.apply(Op::SetLane { track: id.clone(), param: format!("source:{VOLUME}"), points: vec![], on: true }).unwrap();
    play(e.song(), true);
    assert!((play(e.song(), false) - 0.75).abs() < 0.01);
    // 遅れが変わったら、エンジンが読み直す
    assert_eq!(x.latency(), 0);
    let mut late = a.clone();
    late.params.extend([(VOLUME.to_string(), 0.75), (AHEAD.to_string(), 1.0)]);
    e.apply(Op::SetTrack { id, name: None, color: None, source: Some(Source::Plugin { plugin: Arc::new(late) }), fixed: None, index: None }).unwrap();
    bank.sync(e.song());
    until("遅れが変わる", &mut || {
        x.set_song(e.song(), &bank.view(e.song()));
        x.latency() == 64
    });
    assert_eq!(*WRONG.lock().unwrap(), Vec::<String>::new());
}

/// AI (MCP) から: 探す・足す・値を読む・文字で値を決める
#[test]
fn an_ai_can_use_plugins() {
    use lemonteavideo_sound::ai::{self, Work};
    use serde_json::{Value, json};
    let list = plugins();
    let mut e = song(Processing::Float32, vec![]);
    let bank = Bank::new(48000, Processing::Float32, None);
    let call = |e: &mut Editor, tool: &str, a: Value| match ai::call(e, &bank, None, tool, &a) {
        Work::Now(r) => r,
        Work::Later(f) => f(&AtomicBool::new(false)).and_then(|r| ai::finish(e, r)),
    };
    let r = call(&mut e, "find_song_plugins", json!({"query": "lemonkaju synth", "kind": "instrument"})).unwrap();
    assert!(r.contains(&list[0].id) && r.contains(&list[1].id) && !r.contains(&list[2].id), "{r}");
    assert!(call(&mut e, "find_song_plugins", json!({"query": "no such thing"})).unwrap().contains("ありません"));
    for (i, p) in list[..2].iter().enumerate() {
        call(&mut e, "add_song_plugin", json!({"plugin_id": p.id})).unwrap();
        let id = e.song().tracks[i].id.clone();
        let r = call(&mut e, "add_song_plugin", json!({"plugin_id": list[2].id, "track_id": id})).unwrap();
        assert!(r.contains("#1"), "{r}");
        let r = call(&mut e, "get_song_plugin", json!({"track_id": id})).unwrap();
        assert!(r.contains("1 Volume: 0.5 = 50 % [0 = 0 %〜1 = 100 %]") && !r.contains("Meter"), "{r}");
        assert!(call(&mut e, "get_song_plugin", json!({"track_id": id, "insert_id": 1, "query": "look"})).unwrap().contains("Look Ahead"));
        let r = call(&mut e, "set_song_plugin", json!({"track_id": id, "values": {"volume": "80 %", "look": true}})).unwrap();
        assert!(r.contains("Volume: 0.8 = 80 %") && r.contains("Look Ahead: 1 = On"), "{r}");
        call(&mut e, "set_song_plugin", json!({"track_id": id, "insert_id": 1, "values": {"1": 7}})).unwrap();
        let of = |k: Option<u32>| plug::all(e.song()).into_iter().find(|x| x.0 == plug::key(&id, k)).unwrap().1.params.clone();
        assert_eq!((of(None), of(Some(1))), ([("1".to_string(), 0.8), ("2".to_string(), 1.0)].into(), [("1".to_string(), 1.0)].into()));
        for bad in [json!({"track_id": id, "values": {"nothing": 1}}), json!({"track_id": id, "values": {"volume": "loud"}}), json!({"track_id": id, "insert_id": 9, "values": {"1": 1}}), json!({"track_id": id, "values": {}})] {
            assert!(call(&mut e, "set_song_plugin", bad.clone()).is_err(), "{bad}");
        }
    }
    let s = call(&mut e, "song_summary", json!({})).unwrap();
    assert!(s.contains("プラグイン「Test Echo 3」") && s.len() < 2000, "{s}");
    assert_eq!(*WRONG.lock().unwrap(), Vec::<String>::new());
}

/// ないプラグインのある曲は、理由を付けて断る（切ってあれば、なくてもよい）。設定は、元の所に書き戻せる
#[test]
fn a_missing_plugin_stops_the_export() {
    let [a, _, _] = plugins();
    let gone = PluginEffect::new("vst3:00000000000000000000000000000000", "なくしたもの");
    let mut e = song(Processing::Float32, vec![notes(&a, vec![insert(&gone)])]);
    let why = render(&e).unwrap_err();
    assert!(why.contains("なくしたもの"), "{why}");
    let id = e.song().tracks[0].id.clone();
    let list = plug::all(e.song());
    assert_eq!(list.iter().map(|l| l.0.clone()).collect::<Vec<_>>(), [plug::key(&id, None), plug::key(&id, Some(1))]);
    let s = plug::Saved { state: Some("AAAA".into()), params: Default::default() };
    for k in [plug::key(&id, None), plug::key(&id, Some(1))] {
        let op = plug::replace(e.song(), &k, &s).unwrap();
        e.apply(op).unwrap();
        let now = plug::all(e.song()).into_iter().find(|l| l.0 == k).unwrap().1.clone();
        assert!(now.state == s.state && !now.name.is_empty());
    }
    // 保存してある設定をプラグインが読めないときも、違う音を黙って作らない
    let mut off = insert(&gone);
    off.on = false;
    let mut bad = Editor::new((**e.song()).clone());
    bad.apply(Op::SetInserts { track: id.clone(), inserts: vec![off] }).unwrap();
    assert!(render(&bad).unwrap_err().contains("Test Synth"));
    let op = plug::replace(e.song(), &plug::key(&id, None), &plug::Saved { state: None, params: Default::default() }).unwrap();
    e.apply(op).unwrap();
    assert!(plug::replace(e.song(), &plug::key(&id, Some(9)), &s).is_none());
    let mut off = insert(&gone);
    off.on = false;
    e.apply(Op::SetInserts { track: id, inserts: vec![off] }).unwrap();
    assert!(top(&render(&e).unwrap()[0]) > 0.1);
}

/// オートメーションで動いている途中の値は、曲に入らない（動かしていないときの値を付けて書き戻す）。設定を入れ直しても、動いている値のまま鳴り、
/// オートメーションをやめると、動かしていないときの値に戻る（プラグインの窓を開くので、Windows だけ）
#[cfg(windows)]
#[test]
fn moving_knobs_stay_out_of_the_song() {
    let [a, b, _] = plugins();
    for p in [a, b] {
        let mut set = p.clone();
        set.params.insert(VOLUME.to_string(), 0.75);
        let mut e = song(Processing::Float64, vec![notes(&set, vec![])]);
        let id = e.song().tracks[0].id.clone();
        let old = e.song().tracks[0].clips[0].id.clone();
        let long = Clip::notes(0, TICKS * 400, vec![Note::new(0, TICKS * 400, 69, 127)]);
        e.apply_all(vec![Op::RemoveClips { ids: vec![old] }, Op::AddClips { track: id.clone(), clips: vec![long] }]).unwrap();
        let lane = |points| Op::SetLane { track: id.clone(), param: format!("source:{VOLUME}"), points, on: true };
        e.apply(lane(vec![Point { shape: Shape::Hold, ..Point::new(0, 0.1) }])).unwrap();
        let bank = Bank::new(48000, Processing::Float64, None);
        let mut x = Engine::new(48000.0, Processing::Float64);
        bank.sync(e.song());
        let (rack, k, stop) = (bank.rack().unwrap(), plug::key(&id, None), AtomicBool::new(false));
        rack.set_quiet(true);
        let mut play = |song: &Arc<Song>| {
            bank.sync(song);
            x.set_song(song, &bank.view(song));
            x.play(true);
            // 状態を入れ直すと、鳴っている音は止まるので、頭から
            x.seek(0);
            let mut v = [[0f64; 256]; 4];
            let [a, b, c, d] = &mut v;
            x.process(Out { master: [a, b], cue: [c, d] });
            top(&v[0])
        };
        let until = |what: &str, f: &mut dyn FnMut() -> bool| {
            let t = Instant::now();
            while !f() {
                assert!(t.elapsed() < Duration::from_secs(10), "{what}");
                std::thread::sleep(Duration::from_millis(1));
            }
        };
        let near = |a: f64, b: f64| (a - b).abs() < 0.01;
        until("動いている値", &mut || near(play(e.song()), 0.1));
        // 画面を開いてから保存する: 状態には 0.1 が入っているが、もとの 0.75 も一緒に返る
        rack.open(&k, &format!("ltv-engine-{}", p.id.len()));
        until("開く", &mut || rack.unit(&k, &p.id).is_some_and(|u| u.is_open()));
        assert!(near(play(e.song()), 0.1));
        let got = rack.settle(Duration::from_secs(5));
        assert!(got.len() == 1 && got[0].saved.state.is_some() && got[0].saved.params == [(VOLUME.to_string(), 0.75)].into(), "{got:?}");
        assert_eq!(rack.unit(&k, &p.id).unwrap().value(VOLUME), Some(0.75));
        e.apply(plug::replace(e.song(), &k, &got[0].saved).unwrap()).unwrap();
        assert!(near(play(e.song()), 0.1));
        // 取り消し: 設定を入れ直しても、動いている値のまま
        for back in [true, false] {
            if back { e.undo() } else { e.redo() };
            play(e.song());
            rack.calm(&stop);
            until("動いている値のまま", &mut || near(play(e.song()), 0.1));
        }
        // やめると、もとの値。書き出しでも同じ
        e.apply(lane(vec![])).unwrap();
        play(e.song());
        until("もとの値", &mut || near(play(e.song()), 0.75));
        let v = render(&e).unwrap();
        assert!(near(top(&v[0][1000..]), 0.75), "{}", top(&v[0][1000..]));
        rack.close(&k);
    }
    assert_eq!(*WRONG.lock().unwrap(), Vec::<String>::new());
}
