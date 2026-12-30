//! ARA2 のプラグインを、音声編集のエンジンで使う: クリップをまるごと渡して、音量・フェード・重なりが、そのまま鳴らすのと同じになること、
//! 編集が曲に入り、書き出しでも同じ音になることを確かめる
#![cfg(windows)]

use lemonteavideo_core::PluginEffect;
use lemonteavideo_plugin::{registry, vst3};
use lemonteavideo_plugin_testkit::ara_test::{self, LAG, PREVIEW, STUDIED};
use lemonteavideo_plugin_testkit::tone::WRONG;
use lemonteavideo_plugin_testkit::vst3_test;
use lemonteavideo_song::edit::{AraChange, ClipChange};
use lemonteavideo_song::model::{Channel, Fx, Insert, Media, Processing, Track, TrackKind};
use lemonteavideo_song::{AudioClip, Clip, Editor, Op, Song, TICKS};
use lemonteavideo_sound::bank::Bank;
use lemonteavideo_sound::engine::{Engine, Out};
use lemonteavideo_sound::render::{Span, Target, collect};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

static ONE: Mutex<()> = Mutex::new(());

fn plugin() -> PluginEffect {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        let b = Path::new("C:/virtual/ara-engine.vst3");
        // SAFETY: 一覧は、終わりまで生きている
        unsafe { vst3::register_factory(b, vst3_test::GetPluginFactory()) };
        registry::register(vst3::inspect(b).unwrap());
    });
    PluginEffect::new(format!("vst3:{}", lemonteavideo_plugin::vst3_abi::cid_hex(&ara_test::VOICE)), "Test Voice 3")
}

/// 32-bit float の WAV
fn wav(path: &Path, rate: u32, x: &[Vec<f32>]) {
    let ch = x.len();
    let data: Vec<u8> = (0..x[0].len()).flat_map(|i| x.iter().flat_map(move |c| c[i].to_le_bytes())).collect();
    let mut b = b"RIFF".to_vec();
    b.extend((36 + data.len() as u32).to_le_bytes());
    b.extend(b"WAVEfmt \x10\0\0\0\x03\0");
    b.extend((ch as u16).to_le_bytes());
    b.extend(rate.to_le_bytes());
    b.extend((rate * ch as u32 * 4).to_le_bytes());
    b.extend((ch as u16 * 4).to_le_bytes());
    b.extend(32u16.to_le_bytes());
    b.extend(b"data");
    b.extend((data.len() as u32).to_le_bytes());
    b.extend(data);
    std::fs::write(path, b).unwrap();
}

fn noise(n: usize, seed: u32) -> Vec<f32> {
    let mut s = seed;
    (0..n).map(|_| { s = s.wrapping_mul(1664525).wrapping_add(1013904223); (s >> 8) as f32 / (1 << 24) as f32 - 0.5 }).collect()
}

struct Room(PathBuf);
impl Room {
    fn new(name: &str) -> Room {
        let d = std::env::temp_dir().join(format!("ltv-ara-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        Room(d)
    }
}
impl Drop for Room {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// 素材 m1（モノラル）・m2（ステレオ）
fn song(d: &Room, p: Processing, rate: u32) -> Editor {
    let mut s = Song::default();
    s.settings.audio_processing = p;
    let mut e = Editor::new(s);
    for (i, ch) in [1, 2].into_iter().enumerate() {
        let f = d.0.join(format!("{i}-{rate}.wav"));
        if !f.exists() {
            wav(&f, rate, &(0..ch).map(|c| if rate == 48000 { noise(rate as usize * 5, i as u32 * 7 + c + 3) } else { (0..rate * 5).map(|k| (k as f64 * 440.0 * (c + 1) as f64 / rate as f64 * std::f64::consts::TAU).sin() as f32 * 0.5).collect() }).collect::<Vec<_>>());
        }
        e.apply(Op::AddMedia { media: Media { path: f.to_string_lossy().into(), secs: 5.0, rate, channels: ch, ..Default::default() } }).unwrap();
    }
    e
}

/// 重なり・フェード・音量・鳴らさないクリップのあるトラック
fn track(e: &Editor, ara: bool, invert: bool) -> Track {
    let m: Vec<String> = e.song().media.iter().map(|m| m.id.clone()).collect();
    let mut clips = vec![
        Clip::audio(TICKS / 3, AudioClip { gain_db: -3.0, fade_in: 0.1, ..AudioClip::new(&m[0], 0.51, 1.3) }),
        // 前のものと重なる（互いにフェードする）
        Clip::audio(TICKS * 2 + 777, AudioClip { fade_out: 0.2, ..AudioClip::new(&m[1], 1.234, 1.0) }),
        Clip::audio(TICKS * 5, AudioClip { gain_db: 2.0, ..AudioClip::new(&m[0], 0.0, 0.5) }),
        // すき間なく続く
        Clip::audio(TICKS * 6, AudioClip::new(&m[0], 0.5, 0.5)),
        Clip::audio(TICKS * 5, AudioClip::new(&m[1], 0.0, 1.0)),
    ];
    clips[4].mute = true;
    let inserts = if ara { vec![Insert { id: 1, on: true, ara: true, fx: Fx::Plugin(Arc::new(plugin())) }] } else { vec![] };
    Track { kind: TrackKind::Audio, clips: clips.into_iter().map(Arc::new).collect(), channel: Channel { inserts, invert, ..Default::default() }, ..Default::default() }
}

fn render(e: &Editor) -> Result<[Vec<f64>; 2], String> {
    let s = &e.song().settings;
    let bank = Bank::new(s.sample_rate, s.audio_processing, None);
    collect(e.song(), &bank, Span::of(e.song(), Some((0, TICKS * 8))), &[Target::Master], &AtomicBool::new(false)).map(|mut v| v.remove(0))
}

fn top(v: &[f64]) -> f64 {
    v.iter().fold(0.0, |m, v| m.max(v.abs()))
}

#[test]
fn clips_through_a_plugin_sound_the_same() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let d = Room::new("same");
    for p in Processing::ALL {
        let mut e = song(&d, p, 48000);
        let (a, b) = (track(&e, false, true), track(&e, true, false));
        e.apply(Op::AddTrack { track: b, index: None }).unwrap();
        let one = render(&e).unwrap();
        assert!(top(&one[0]) > 0.4);
        e.apply(Op::AddTrack { track: a, index: None }).unwrap();
        let v = render(&e).unwrap();
        // 遅れ（48 サンプル）も、段の違う重なりも、そろう
        let limit = if p == Processing::Float64 { 1e-12 } else { 1e-6 };
        assert!(top(&v[0]) < limit && top(&v[1]) < limit, "{p:?} {:e} {:e}", top(&v[0]), top(&v[1]));

        // 曲に入っている編集（音量 0.5）は、書き出しに入る
        let id = e.song().tracks[0].clips[0].id.clone();
        let source = e.song().media[0].id.clone();
        let edit = |bytes: &str, name: &str| lemonteavideo_core::AraEdit { archive: "jp.lemonkaju.test.voice.1".into(), source: source.clone(), name: name.into(), data: pack(bytes), ..Default::default() };
        let data = lemonteavideo_core::AraData { archive: "jp.lemonkaju.test.voice.1".into(), source: source.clone(), name: "old".into(), stamp: "違う".into(), data: pack("source old 1\n"), ..Default::default() };
        e.apply(Op::SetAra { clips: vec![AraChange { clip: id.clone(), edit: Some(Arc::new(edit("clip c77 0.5\n", "c77"))) }], data: vec![Arc::new(data)] }).unwrap();
        let v = render(&e).unwrap();
        // 1 つ目のクリップ（8000 サンプルから）の、重なる前の所だけが半分になる
        assert!((8000..40_000).all(|i| (v[0][i] + one[0][i] * 0.5).abs() < limit) && top(&v[0][120_000..]) < limit);
        // 音程を変えたクリップは、プラグインを通らずに、そのまま鳴る
        e.apply(Op::SetClips { clips: e.song().tracks.iter().map(|t| ClipChange { id: t.clips[0].id.clone(), pitch: Some(2.0), ..Default::default() }).collect() }).unwrap();
        let v = render(&e).unwrap();
        assert!(top(&v[0]) < limit, "{:e}", top(&v[0]));
        // 読めない編集があれば、書き出さない
        e.apply(Op::SetAra { clips: vec![AraChange { clip: e.song().tracks[0].clips[1].id.clone(), edit: Some(Arc::new(lemonteavideo_core::AraEdit { source: e.song().media[1].id.clone(), ..edit("だめ", "x") })) }], data: vec![Arc::new(lemonteavideo_core::AraData { archive: "jp.lemonkaju.test.voice.1".into(), source: e.song().media[1].id.clone(), name: "b".into(), data: pack("source b 1\n"), ..Default::default() })] }).unwrap();
        assert!(render(&e).is_err());
        e.undo();
        // ARA2 専用なので、ふつうのエフェクトとしては使えない（理由を付けて断る）
        let info = registry::find(&plugin().id).unwrap();
        assert!(info.ara_only() && registry::catalog().effects(true).iter().any(|p| p.id == info.id) && !registry::catalog().effects(false).iter().any(|p| p.id == info.id));
        let mut inserts = e.song().tracks[0].channel.inserts.clone();
        inserts[0].ara = false;
        e.apply(Op::SetInserts { track: e.song().tracks[0].id.clone(), inserts }).unwrap();
        assert!(render(&e).unwrap_err().contains("ARA2"));
        e.undo();
        // 切ってあれば、そのまま鳴らす
        let mut inserts = e.song().tracks[0].channel.inserts.clone();
        inserts[0].on = false;
        e.apply(Op::SetInserts { track: e.song().tracks[0].id.clone(), inserts }).unwrap();
        assert!(top(&render(&e).unwrap()[0]) < limit);
    }
    assert_eq!(*WRONG.lock().unwrap(), Vec::<String>::new());
}

/// 曲に保存する形にする（zlib → base64）
fn pack(s: &str) -> String {
    // 縮めない塊が 1 つの zlib
    let b = s.as_bytes();
    let mut z = vec![0x78, 0x01, 1];
    z.extend((b.len() as u16).to_le_bytes());
    z.extend((!(b.len() as u16)).to_le_bytes());
    z.extend(b);
    let (mut x, mut y) = (1u32, 0u32);
    b.iter().for_each(|v| { x = (x + *v as u32) % 65521; y = (y + x) % 65521 });
    z.extend((y << 16 | x).to_be_bytes());
    lemonteavideo_plugin::b64::encode(&z)
}

/// 素材は、ファイルのサンプリングレートのまま渡す。速さを変えたクリップ・曲のテンポに合わせるクリップも渡せる
#[test]
fn other_rates_and_speeds_reach_the_plugin() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let d = Room::new("rates");
    let mut e = song(&d, Processing::Float64, 96000);
    let (a, b) = (track(&e, false, true), track(&e, true, false));
    e.apply_all(vec![Op::AddTrack { track: a, index: None }, Op::AddTrack { track: b, index: None }]).unwrap();
    let v = render(&e).unwrap();
    // 正弦波なので、2 つに 1 つを拾うだけのプラグインでも、ほぼ同じになる（ファイルの頭だけは、変換の仕方で少し違う）
    assert!(top(&v[0]) < 1e-2 && top(&v[1]) < 1e-2, "{:e} {:e}", top(&v[0]), top(&v[1]));
    // 倍の速さ: 高さも倍（試験用のプラグインは、テープのように読む）
    let t = &e.song().tracks[1];
    let ids: Vec<String> = t.clips.iter().map(|c| c.id.clone()).collect();
    e.apply_all(vec![
        Op::RemoveTracks { ids: vec![e.song().tracks[0].id.clone()] },
        Op::RemoveClips { ids: ids[1..].to_vec() },
        Op::SetClips { clips: vec![ClipChange { id: ids[0].clone(), at: Some(0), from: Some(0.0), secs: Some(2.0), speed: Some(2.0), gain_db: Some(0.0), fade_in: Some(0.0), ..Default::default() }] },
    ])
    .unwrap();
    let far = |v: &[f64], hz: f64| (0..47_000).fold(0.0, |m, i| f64::max(m, (v[i] - (i as f64 * hz / 48000.0 * std::f64::consts::TAU).sin() * 0.5).abs()));
    let v = render(&e).unwrap();
    assert!(far(&v[0], 880.0) < 2e-3 && top(&v[0][48_010..]) == 0.0, "{:e}", far(&v[0], 880.0));
    // 素材が 120 BPM で、曲も 120 BPM なら、そのまま
    e.apply(Op::SetClips { clips: vec![ClipChange { id: ids[0].clone(), bpm: Some(Some(120.0)), ..Default::default() }] }).unwrap();
    assert!(far(&render(&e).unwrap()[0], 440.0) < 2e-3);
    assert_eq!(*WRONG.lock().unwrap(), Vec::<String>::new());
}

/// 聞きながら: 用意ができるまでは、そのまま鳴り、できたらプラグインが鳴らす。画面で変えた編集が、そのまま聞こえて、曲に書き戻せる
#[test]
fn edits_are_heard_and_written_back() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let d = Room::new("live");
    let mut e = song(&d, Processing::Float64, 48000);
    let t = track(&e, true, false);
    e.apply(Op::AddTrack { track: t, index: None }).unwrap();
    let first = e.song().tracks[0].clips[0].id.clone();
    let bank = Bank::new(48000, Processing::Float64, None);
    let mut x = Engine::new(48000.0, Processing::Float64);
    let mut play = |song: &Arc<Song>, at: i64, n: usize| {
        bank.sync(song);
        x.set_song(song, &bank.view(song));
        x.play(true);
        x.seek(at);
        let mut v = vec![vec![0f64; n + LAG]; 4];
        let [a, b, c, d] = &mut v[..] else { unreachable!() };
        x.process(Out { master: [a, b], cue: [c, d] });
        (v[0][x.latency() as usize..][..n].to_vec(), x.latency())
    };
    let until = |what: &str, f: &mut dyn FnMut() -> bool| {
        let t = Instant::now();
        while !f() {
            assert!(t.elapsed() < Duration::from_secs(10), "{what}");
            std::thread::sleep(Duration::from_millis(3));
        }
    };
    let plain = render(&{ let mut e = song(&d, Processing::Float64, 48000); let t = track(&e, false, false); e.apply(Op::AddTrack { track: t, index: None }).unwrap(); e }).unwrap();
    let same = |v: &[f64], at: usize, g: f64| v.iter().zip(&plain[0][at..]).all(|(a, b)| (a - b * g).abs() < 1e-12);
    until("そのまま鳴る", &mut || same(&play(e.song(), 10_000, 4096).0, 10_000, 1.0));
    until("プラグインが鳴らす", &mut || { let v = play(e.song(), 10_000, 4096); v.1 == LAG as u32 && same(&v.0, 10_000, 1.0) });
    until("どの段も鳴らす", &mut || same(&play(e.song(), 60_000, 20_000).0, 60_000, 1.0) && same(&play(e.song(), 10_000, 4096).0, 10_000, 1.0));
    // 編集する
    let rack = bank.rack().unwrap();
    let mut news = Vec::new();
    until("調べ終わる", &mut || { news.extend(rack.drain_ara()); news.iter().any(|n| !n.data.is_empty()) });
    assert!(news.iter().all(|n| n.quiet));
    e.amend(vec![Op::SetAra { clips: vec![], data: news.iter().flat_map(|n| n.data.clone()).collect() }]).unwrap();
    assert!(e.can_undo().is_some() && !e.song().ara.is_empty());
    assert!(ara_test::edit(&first, 0.25));
    assert!(same(&play(e.song(), 10_000, 4096).0, 10_000, 0.25));
    let mut n = Vec::new();
    until("編集が届く", &mut || { n.extend(rack.drain_ara()); n.iter().any(|n| !n.clips.is_empty()) });
    e.apply(Op::SetAra { clips: n.iter().flat_map(|n| &n.clips).map(|c| AraChange { clip: c.0.clone(), edit: Some(c.1.clone()) }).collect(), data: vec![] }).unwrap();
    // 保存して読んでも、同じ音で書き出せる。調べ直さない
    let f = d.0.join("曲.ltvsong");
    lemonteavideo_song::io::save(e.song(), &f).unwrap();
    let back = Editor::new(lemonteavideo_song::io::load(&f).unwrap());
    assert_eq!(back.song().tracks[0].clips[0], e.song().tracks[0].clips[0]);
    let count = STUDIED.load(Ordering::Relaxed);
    assert!(same(&render(&back).unwrap()[0][10_000..40_000], 10_000, 0.25));
    assert_eq!(STUDIED.load(Ordering::Relaxed), count);
    // 取り消すと、元の音
    e.undo();
    until("戻る", &mut || same(&play(e.song(), 10_000, 4096).0, 10_000, 1.0));
    e.redo();
    until("やり直す", &mut || same(&play(e.song(), 10_000, 4096).0, 10_000, 0.25));
    // 分けると、両方が同じ編集を持つ
    e.apply(Op::SplitClips { ids: vec![first.clone()], at: TICKS }).unwrap();
    until("分ける", &mut || same(&play(e.song(), 10_000, 50_000).0[..35_000], 10_000, 0.25));
    // 同じファイルを使う別の曲（素材とクリップの番号が違う）でも、同じ置き場から、編集した音になる
    let edit = back.song().tracks[0].clips[0].as_audio().unwrap().ara.clone().unwrap();
    let mut o = Song { next_id: 500, ..Song::default() };
    o.settings.audio_processing = Processing::Float64;
    let mut o = Editor::new(o);
    for m in &back.song().media {
        o.apply(Op::AddMedia { media: Media { id: String::new(), ..(**m).clone() } }).unwrap();
    }
    let t = track(&o, true, false);
    o.apply(Op::AddTrack { track: t, index: None }).unwrap();
    let (c, m) = (o.song().tracks[0].clips[0].id.clone(), o.song().media[0].id.clone());
    assert!(c != first && m != back.song().media[0].id);
    let data = back.song().ara.iter().filter(|d| d.source == edit.source).map(|d| Arc::new(lemonteavideo_core::AraData { source: m.clone(), ..(**d).clone() })).collect();
    o.apply(Op::SetAra { clips: vec![AraChange { clip: c, edit: Some(Arc::new(lemonteavideo_core::AraEdit { source: m, ..(*edit).clone() })) }], data }).unwrap();
    for e in [&back, &o, &back] {
        let v = collect(e.song(), &bank, Span::of(e.song(), Some((0, TICKS * 8))), &[Target::Master], &AtomicBool::new(false)).unwrap().remove(0);
        assert!(same(&v[0][10_000..40_000], 10_000, 0.25));
    }
    // 調べた結果が、取り消しで曲から消えたら、もう一度渡してくる（受け取らなくても、くり返さない）
    let mut bare = (**e.song()).clone();
    bare.ara.clear();
    let bare = Arc::new(bare);
    let calm = AtomicBool::new(false);
    play(e.song(), 0, 64);
    rack.calm(&calm);
    rack.drain_ara();
    play(&bare, 0, 64);
    rack.calm(&calm);
    let n = rack.drain_ara();
    assert!(n.len() == 1 && n[0].quiet && n[0].clips.is_empty() && n[0].data.iter().any(|d| !d.source.is_empty()), "{n:?}");
    play(&bare, 0, 64);
    rack.calm(&calm);
    assert!(rack.drain_ara().is_empty());
    play(e.song(), 0, 64);
    // 止まっている間の、試しの音
    PREVIEW.store(true, Ordering::Relaxed);
    let mut v = [[0f64; 256]; 4];
    x.play(false);
    until("試しの音", &mut || {
        let [a, b, c, d] = &mut v;
        x.process(Out { master: [a, b], cue: [c, d] });
        a[100] == 0.125
    });
    PREVIEW.store(false, Ordering::Relaxed);
    drop(x);
    drop(bank);
    until("片付く", &mut || ara_test::levels().is_empty());
    assert_eq!(*WRONG.lock().unwrap(), Vec::<String>::new());
}
