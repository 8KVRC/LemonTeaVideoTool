//! ARA2 のホスト（`live::ara`）: 試験用のプラグイン（VST3 と CLAP）で、クリップの音声と曲の情報を渡し、クリップごとの編集を受け取って、
//! 取り消し・分ける・書き出し（別の置き場）でも同じ音になることを確かめる

// 窓の試験だけが使うものもある
#![cfg_attr(not(windows), allow(unused_imports, dead_code))]

use lemonteavideo_core::{AraData, AraEdit, PluginEffect};
use lemonteavideo_plugin::live::ara::*;
use lemonteavideo_plugin::live::{Key, Place, Rack, Unit};
use lemonteavideo_plugin::{clap, registry, vst3};
use lemonteavideo_plugin_testkit::ara_test::{self, LAG, PREVIEW, SELECTED, STUDIED};
use lemonteavideo_plugin_testkit::tone::WRONG;
use lemonteavideo_plugin_testkit::vst3_test;
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

static ONE: Mutex<()> = Mutex::new(());

/// (VST3, CLAP) の ID
fn ids() -> [String; 2] {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        let (a, b) = (Path::new("C:/virtual/ara.clap"), Path::new("C:/virtual/ara.vst3"));
        // SAFETY: 同じ ABI の型の別の写しなので、場所をそのまま読み替える。一覧は、終わりまで生きている
        unsafe {
            clap::register_entry(a, &*(&lemonteavideo_plugin_testkit::clap_test::clap_entry as *const _ as *const lemonteavideo_plugin::clap_abi::clap_plugin_entry)).unwrap();
            vst3::register_factory(b, vst3_test::GetPluginFactory());
        }
        let list: Vec<_> = clap::inspect(a).unwrap().into_iter().chain(vst3::inspect(b).unwrap()).collect();
        // 調べた時点で、ARA2 のものが分かる
        assert_eq!(list.iter().filter(|p| p.ara).map(|p| p.name.as_str()).collect::<Vec<_>>(), ["Test Voice", "Test Voice 3"]);
        registry::register(list);
    });
    [format!("vst3:{}", lemonteavideo_plugin::vst3_abi::cid_hex(&ara_test::VOICE)), format!("clap:{}", ara_test::VOICE_ID)]
}

fn until(what: &str, mut f: impl FnMut() -> bool) {
    let t = Instant::now();
    while !f() {
        assert!(t.elapsed() < Duration::from_secs(10), "{what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

struct Sound(Vec<Vec<f64>>, &'static str);

impl Sound {
    fn get(&self, ch: usize, at: i64) -> f64 {
        if at < 0 { 0.0 } else { self.0[ch].get(at as usize).copied().unwrap_or(0.0) }
    }
}
impl Audio for Sound {
    fn read32(&self, ch: usize, at: i64, out: &mut [f32]) -> bool {
        out.iter_mut().enumerate().for_each(|(i, o)| *o = self.get(ch, at + i as i64) as f32);
        true
    }
    fn read64(&self, ch: usize, at: i64, out: &mut [f64]) -> bool {
        out.iter_mut().enumerate().for_each(|(i, o)| *o = self.get(ch, at + i as i64));
        true
    }
    fn stamp(&self) -> String {
        self.1.into()
    }
}

const RATE: f64 = 48000.0;

/// `ch` チャンネル・3 秒の、でたらめな音
fn noise(ch: usize, seed: u32, stamp: &'static str) -> Sound {
    let mut s = seed;
    let mut next = || {
        s = s.wrapping_mul(1664525).wrapping_add(1013904223);
        (s >> 8) as f64 / (1 << 24) as f64 - 0.5
    };
    Sound((0..ch).map(|_| (0..144_000).map(|_| next()).collect()).collect(), stamp)
}

fn source(id: &str, a: Sound) -> Arc<Source> {
    Arc::new(Source { id: id.into(), name: format!("素材 {id}"), rate: RATE, channels: a.0.len(), len: a.0[0].len() as i64, wide: true, audio: Arc::new(a) })
}

fn key(t: &str) -> Key {
    Key { track: t.into(), insert: Some(1) }
}

fn clip(id: &str, source: &str, lane: Option<u32>, from: f64, at: f64, len: f64) -> Clip {
    Clip { id: id.into(), track: key("t1"), source: source.into(), lane, name: format!("名前 {id}"), color: [0.1, 0.2, 0.3], from, secs: len, at, len, follow: false, edit: None }
}

fn score(clips: Vec<Clip>, sources: Vec<Arc<Source>>) -> Score {
    let music = Music { tempo: vec![(0.0, 0.0), (1.0, 2.0), (2.0, 3.0)], bars: vec![(4, 4, 0.0), (3, 4, 8.0)], keys: vec![(-1, [255, 0, 255, 0, 255, 255, 0, 255, 0, 255, 0, 255], "F major".into(), 0.0)], chords: vec![(-1, -1, [1, 0, 0, 0, 3, 0, 0, 5, 0, 0, 0, 0], "F".into(), 0.0), (0, 0, [0; 12], String::new(), 4.0)], tuning: 442.0 };
    Score { name: "曲".into(), music: Arc::new(music), seqs: vec![Seq { key: key("t1"), name: "歌".into(), order: 0, color: [0.5; 3] }], sources, clips, data: vec![] }
}

fn want(r: &Rack, id: &str, s: &Score) {
    r.want_with(&[(key("t1"), &PluginEffect::new(id, "v"))], HashMap::from([(id.to_string(), s.clone())]));
}

/// 段ごとの音（遅れを取り除いたもの）
fn play(units: &[Unit], from: i64, n: usize) -> Vec<[Vec<f64>; 2]> {
    let at = |pos: i64, playing| Place { pos, playing, bpm: 120.0, beat: 0.0, bar: 0.0, bar_no: 0, meter: (4, 4), cycle: None, cycle_secs: None };
    units
        .iter()
        .map(|u| {
            let mut v = [vec![0.0f64; n + LAG], vec![0.0f64; n + LAG]];
            for a in (0..n + LAG).step_by(256) {
                let b = (a + 256).min(n + LAG);
                let [l, r] = &mut v;
                until("処理できる", || u.run([&mut l[a..b], &mut r[a..b]], true, &[], &at(from + a as i64, true)));
            }
            v.map(|c| c[LAG..].to_vec())
        })
        .collect()
}

fn far(a: &[f64], b: impl Fn(usize) -> f64) -> f64 {
    a.iter().enumerate().fold(0.0, |m, (i, v)| f64::max(m, (v - b(i)).abs()))
}

/// 用意ができて、`n` 個のクリップが鳴らせるようになるまで
fn ready(r: &Rack, id: &str, n: usize) -> (Vec<Unit>, Arc<HashMap<String, u32>>) {
    r.wait(&AtomicBool::new(false));
    assert_eq!(r.failed(), vec![]);
    let mut v = None;
    until("クリップが入る", || {
        v = r.ara(&key("t1"), id).filter(|v| v.1.len() == n);
        v.is_some()
    });
    v.unwrap()
}

#[test]
fn clips_are_edited_saved_and_undone() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    for id in ids() {
        let first = STUDIED.load(Ordering::Relaxed);
        let rack = Rack::new(48000, 256, true, false, || {});
        let (a, b) = (noise(1, 5, "a"), noise(2, 6, "b"));
        let (x, y) = (a.0.clone(), b.0.clone());
        let sources = vec![source("m1", a), source("m2:1", b)];
        // c1 と c2 は重なる（別の段）。c3 は鳴らさない
        let s = score(vec![clip("c1", "m1", Some(0), 0.5, 0.0, 1.0), clip("c2", "m2:1", Some(1), 0.0, 0.75, 1.0), clip("c3", "m1", None, 0.0, 0.0, 1.0)], sources.clone());
        want(&rack, &id, &s);
        let (units, placed) = ready(&rack, &id, 2);
        assert_eq!((units.len(), placed["c1"], placed["c2"]), (2, 0, 1), "{id}");
        assert_eq!(*ara_test::MUSIC.lock().unwrap(), "t0.000=0.000 t1.000=2.000 t2.000=3.000 b4/4@0.000 b3/4@8.000 k-1:7:F major@0.000 c-1/-1:[1, 0, 0, 0, 3, 0, 0, 5, 0, 0, 0, 0]:F@0.000 c0/0:[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]:@4.000 a442.0");
        // 素材を読み終わると、段ごとに、クリップの所だけが鳴る
        let of = |v: &[f64], i: i64| if i < 0 { 0.0 } else { v.get(i as usize).copied().unwrap_or(0.0) };
        let one = |i: usize, g: f64| if i < 48000 { of(&x[0], i as i64 + 24000) * g } else { 0.0 };
        let two = |i: usize, c: usize| if (36000..84000).contains(&i) { of(&y[c], i as i64 - 36000) } else { 0.0 };
        until("鳴る", || far(&play(&units, 0, 90_000)[0][0], |i| one(i, 1.0)) < 1e-12 && far(&play(&units, 0, 90_000)[1][1], |i| two(i, 1)) < 1e-12);
        let v = play(&units, 1000, 512);
        assert!(far(&v[0][1], |i| one(i + 1000, 1.0)) < 1e-12);

        // 調べ終わっただけの知らせは、静かに届く。クリップの編集は、まだない
        let mut news: Vec<AraNews> = Vec::new();
        until("調べた結果が届く", || {
            news.extend(rack.drain_ara());
            news.iter().flat_map(|n| &n.data).filter(|d| !d.source.is_empty()).count() == 2
        });
        assert!(news.iter().all(|n| n.quiet && n.clips.is_empty()), "{news:?}");
        assert_eq!(STUDIED.load(Ordering::Relaxed) - first, 2);
        let mut s = s;
        let mut data: HashMap<String, Arc<AraData>> = HashMap::new();
        let mut keep = |s: &mut Score, news: &[AraNews]| {
            for n in news {
                data.extend(n.data.iter().map(|d| (d.source.clone(), d.clone())));
                for (id, e) in &n.clips {
                    s.clips.iter_mut().find(|c| c.id == *id).unwrap().edit = Some(e.clone());
                }
            }
            s.data = data.values().cloned().collect();
        };
        keep(&mut s, &news);
        want(&rack, &id, &s);

        // 画面で編集すると、落ち着いてから、編集として届く
        let change = |g: f64| {
            assert!(ara_test::edit("c1", g));
            let mut n = Vec::new();
            until("編集が届く", || {
                n.extend(rack.drain_ara());
                n.iter().any(|n: &AraNews| !n.clips.is_empty())
            });
            n
        };
        let n = change(0.5);
        assert!(!n[0].quiet && n[0].clips.len() == 1 && n[0].clips[0].0 == "c1" && n[0].clips[0].1.source == "m1");
        assert!(far(&play(&units, 0, 4000)[0][0], |i| one(i, 0.5)) < 1e-12);
        let before = s.clone();
        keep(&mut s, &n);
        want(&rack, &id, &s);
        let half = s.clone();
        let n = change(2.0);
        keep(&mut s, &n);
        want(&rack, &id, &s);
        // 取り消し: 前の編集に戻す・はじめの状態に戻す・やり直す
        let gain = |g: f64| until("編集が入る", || ara_test::gains("c1") == [g] && far(&play(&units, 0, 4000)[0][0], |i| one(i, g)) < 1e-12);
        want(&rack, &id, &half);
        gain(0.5);
        want(&rack, &id, &before);
        gain(1.0);
        want(&rack, &id, &s);
        gain(2.0);
        std::thread::sleep(Duration::from_millis(600));
        assert!(rack.drain_ara().iter().all(|n| n.clips.is_empty()), "入れ直しただけの変化が、編集として届いた");

        // 分ける・ずらす・速さを変える: 写したクリップは、同じ編集を引き継ぎ、あとは別々
        let mut t = s.clone();
        let c = t.clips[0].clone();
        (t.clips[0].secs, t.clips[0].len) = (0.5, 0.5);
        t.clips.push(Clip { id: "c9".into(), from: 1.0, secs: 0.5, at: 2.0, len: 0.25, ..c });
        assert_eq!(rack.stretches(&id), Some(true));
        want(&rack, &id, &t);
        until("分けたクリップが入る", || ara_test::gains("c9") == [2.0]);
        let (units, _) = ready(&rack, &id, 3);
        assert!(far(&play(&units, 0, 40_000)[0][0], |i| if i < 24000 { one(i, 2.0) } else { 0.0 }) < 1e-12);
        // 倍の速さ（サンプルを 1 つおきに）
        assert!(far(&play(&units, 96_000, 20_000)[0][0], |i| if i < 12000 { of(&x[0], 48000 + i as i64 * 2) * 2.0 } else { 0.0 }) < 1e-12);
        assert!(ara_test::edit("c9", 3.0));
        until("片方だけ変わる", || ara_test::gains("c9") == [3.0] && ara_test::gains("c1") == [2.0]);
        // 保存の前には、落ち着くのを待たずに受け取る
        rack.settle(Duration::from_secs(5));
        let n = rack.drain_ara();
        assert!(n.iter().flat_map(|n| &n.clips).any(|c| c.0 == "c9"));
        keep(&mut t, &n);
        want(&rack, &id, &t);

        // 音符を読む（音量 3 倍 = 19 半音）
        let v = rack.notes("c9").unwrap();
        assert!(v.len() == 1 && (v[0].at - 2.1).abs() < 1e-9 && v[0].pitch.is_some_and(|p| p.0 == 79 && (p.1 - 25.0).abs() < 0.1), "{v:?}");

        // 書き出し（別の置き場）では、保存した中身から、調べ直さずに同じ音
        let count = STUDIED.load(Ordering::Relaxed);
        let off = Rack::new(48000, 4096, true, true, || {});
        want(&off, &id, &t);
        let (w, _) = ready(&off, &id, 3);
        assert!(play(&w, 0, 100_000) == play(&units, 0, 100_000));
        assert_eq!(STUDIED.load(Ordering::Relaxed), count);
        drop((w, off));

        // ファイルが書き換えられたら、調べ直して、新しい音で鳴る。編集は残る
        let z = noise(1, 77, "z");
        let new = z.0.clone();
        t.sources[0] = source("m1", z);
        want(&rack, &id, &t);
        until("新しい音", || far(&play(&units, 0, 20_000)[0][0], |i| of(&new[0], i as i64 + 24000) * 2.0) < 1e-12);
        assert_eq!(STUDIED.load(Ordering::Relaxed), count + 1);

        // トラックごと消す
        rack.want(&[]);
        drop(units);
        until("片付く", || ara_test::gains("c1").is_empty() && ara_test::levels().is_empty());
        assert_eq!(*WRONG.lock().unwrap(), Vec::<String>::new());
    }
}

/// プラグインの窓を開くので、Windows だけ
#[cfg(windows)]
#[test]
fn the_window_asks_and_follows_the_selection() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let id = ids()[1].clone();
    let rack = Rack::new(48000, 256, false, false, || {});
    rack.set_quiet(true);
    let s = score(vec![clip("c1", "m1", Some(0), 0.0, 0.0, 1.0), clip("c2", "m1", Some(0), 1.0, 1.5, 1.0)], vec![source("m1", noise(1, 5, "a"))]);
    want(&rack, &id, &s);
    let (units, _) = ready(&rack, &id, 2);
    // 開くと、選んでいるものが伝わる（何も選んでいなければ、トラック）
    rack.open(&key("t1"), "ARA2 の試験");
    let shows = |v: &[&str]| until("選択が伝わる", || *SELECTED.lock().unwrap() == v);
    shows(&["トラック:歌"]);
    rack.select(Selection { clips: vec!["c2".into(), "c1".into()], range: Some((0.5, 2.0)) });
    shows(&["名前 c2", "名前 c1", "0.50+1.50"]);
    // ほかのトラックのクリップを選んでも、そのまま
    rack.select(Selection { clips: vec!["c5".into()], range: None });
    std::thread::sleep(Duration::from_millis(100));
    shows(&["名前 c2", "名前 c1", "0.50+1.50"]);
    // 画面のボタン（ほかのスレッドから）
    std::thread::spawn(|| ara_test::press(true, 1.25)).join().unwrap();
    assert_eq!(rack.asks(), [Ask::Seek(1.25), Ask::Play, Ask::Cycle(1.0, 3.5), Ask::CycleOn(true)]);
    // 止まっている間も、試しの音が出る
    PREVIEW.store(true, Ordering::Relaxed);
    let mut v = [[0f32; 64]; 2];
    let [l, r] = &mut v;
    let stopped = Place { pos: 0, playing: false, bpm: 120.0, beat: 0.0, bar: 0.0, bar_no: 0, meter: (4, 4), cycle: None, cycle_secs: None };
    until("処理できる", || units[0].run([l, r], true, &[], &stopped));
    PREVIEW.store(false, Ordering::Relaxed);
    assert!(v.iter().flatten().all(|v| *v == 0.125));
    rack.close(&key("t1"));
    until("閉じる", || !units[0].is_open());

    // ARA2 でないプラグインと、読めない編集
    let other = format!("vst3:{}", lemonteavideo_plugin::vst3_abi::cid_hex(&vst3_test::ECHO));
    want(&rack, &other, &s);
    rack.wait(&AtomicBool::new(false));
    assert!(rack.failed().iter().any(|f| f.2.contains("ARA2")), "{:?}", rack.failed());
    let mut t = s.clone();
    t.clips[0].edit = Some(Arc::new(AraEdit { archive: "ほかの形式".into(), source: "m1".into(), name: "c1".into(), data: "x".into(), ..Default::default() }));
    drop(units);
    want(&rack, &id, &t);
    ready(&rack, &id, 2);
    until("知らせる", || rack.errors().iter().any(|e| e.contains("名前 c1")));
    drop(rack);
    until("片付く", || ara_test::levels().is_empty());
    assert_eq!(*WRONG.lock().unwrap(), Vec::<String>::new());
}
