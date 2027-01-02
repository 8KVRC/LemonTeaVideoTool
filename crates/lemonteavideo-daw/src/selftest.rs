//! 自己テスト（`--autotest 絵.png`）: 見本の曲を作り、画面を順に撮って終わる。保存はしない。音は出さない。

use crate::{App, files};
use crate::view::Pane;
use eframe::egui;
use lemonteavideo_song::model::{Fx, Insert, Source, Track, TrackKind};
use lemonteavideo_song::{Chord, ChordAt, Clip, Note, Op, Section, SectionKind, TICKS};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

pub struct Test {
    out: PathBuf,
    stage: u32,
    since: Instant,
    done: Arc<AtomicBool>,
    /// 歌の代わりに作ったファイル（終わったら消す）
    vocal: Option<PathBuf>,
    /// 本物のマウスの代わりにする操作（1 コマに 1 つ）
    hand: std::collections::VecDeque<egui::Event>,
    /// ポインターを最後に動かした所
    at: egui::Pos2,
}

fn press(pos: egui::Pos2, pressed: bool) -> egui::Event {
    egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE }
}

fn save_png(path: &Path, img: &egui::ColorImage) -> std::io::Result<()> {
    let f = std::io::BufWriter::new(std::fs::File::create(path)?);
    let [w, h] = img.resolution();
    let mut enc = png::Encoder::new(f, w as u32, h as u32);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut wr = enc.write_header().map_err(std::io::Error::other)?;
    let bytes: Vec<u8> = img.pixels().iter().flat_map(|c| c.to_array()).collect();
    wr.write_image_data(&bytes).map_err(std::io::Error::other)
}

/// 順に絵を撮る（録音の画面の自己テスト）
pub struct Shots(Test);

impl Shots {
    pub fn new(out: PathBuf) -> Shots {
        Shots(Test::new(out))
    }

    /// 撮り終えた絵の数
    pub fn stage(&self) -> u32 {
        self.0.stage / 2
    }

    /// 今の画面を `wait` 秒見せてから撮り、書き終わったら次の絵へ
    pub fn shot_after(&mut self, ctx: &egui::Context, wait: f64, name: &str) {
        let t = &mut self.0;
        if t.stage % 2 == 0 {
            if t.since.elapsed().as_secs_f64() > wait {
                t.shot(ctx, name);
            }
        } else if t.done.load(Ordering::Acquire) {
            t.next();
        }
    }
}

/// まとめて直すファイルの見本を置く所
fn batch_dir() -> PathBuf {
    std::env::temp_dir().join(format!("ltv-daw-batch-{}", std::process::id())).join("ITA_corpus")
}

/// 見本の曲: 8 小節の、ピアノ・ベース・ドラム・メロディーと、リバーブのバス
fn sample(app: &mut App) {
    let d = &mut app.cx.doc;
    let bar = TICKS * 4;
    let chords = ["Fmaj7", "G7", "Em7", "Am7", "Fmaj7", "G7", "C", "C"];
    let list: Vec<ChordAt> = chords.iter().enumerate().map(|(i, c)| ChordAt { at: bar * i as i64, len: bar, chord: Chord::parse(c).unwrap() }).collect();
    let mut piano = Vec::new();
    let mut bass = Vec::new();
    let mut drums = Vec::new();
    for (i, c) in list.iter().enumerate() {
        let at = bar * i as i64;
        for (k, n) in c.chord.voicing(60, 4, None).into_iter().enumerate() {
            piano.push(Note::new(at, bar - TICKS / 4, n, 70 + k as u8 * 6));
        }
        for b in 0..4 {
            bass.push(Note::new(at + TICKS * b, TICKS - TICKS / 8, 36 + c.chord.root % 12, if b == 0 { 110 } else { 88 }));
            drums.push(Note::new(at + TICKS * b, TICKS / 4, if b % 2 == 0 { 36 } else { 38 }, 112));
            drums.push(Note::new(at + TICKS * b, TICKS / 8, 42, 90));
            drums.push(Note::new(at + TICKS * b + TICKS / 2, TICKS / 8, 42, 60));
        }
    }
    let song: [(f64, f64, u8, &str); 14] = [(0.0, 1.0, 72, "レ"), (1.0, 0.5, 74, "モ"), (1.5, 1.5, 76, "ン"), (4.0, 1.0, 74, "ティー"), (5.0, 1.0, 71, "の"), (6.0, 2.0, 67, "う"), (8.0, 0.5, 71, "た"), (8.5, 0.5, 72, "を"), (9.0, 1.0, 74, "う"), (10.0, 2.0, 76, "た"), (12.0, 1.0, 72, "お"), (13.0, 1.0, 69, "う"), (14.0, 1.5, 72, "よ"), (16.0, 6.0, 77, "ー")];
    let lead: Vec<Note> = song.iter().map(|(a, l, k, w)| Note { lyric: Some((*w).into()), ..Note::new((a * TICKS as f64) as i64, (l * TICKS as f64) as i64, *k, 96) }).collect();
    let part = |name: &str, source: Source, list: Vec<Note>| Track { name: name.into(), source, clips: vec![Arc::new(Clip::notes(0, bar * 8, list))], ..Default::default() };
    let gm = |program: u8| Source::Gm { program, bank: 0, drums: false };
    let mut ops = vec![
        Op::SetChords { chords: list, from: None, to: None },
        Op::SetSections { sections: vec![Section { at: 0, kind: SectionKind::Verse, name: String::new() }, Section { at: bar * 4, kind: SectionKind::Chorus, name: String::new() }] },
        Op::AddTrack { track: part("メロディー", Source::Synth { preset: "soft_lead".into(), values: Default::default() }, lead), index: None },
        Op::AddTrack { track: part("ピアノ", gm(0), piano), index: None },
        Op::AddTrack { track: part("ベース", gm(33), bass), index: None },
        Op::AddTrack { track: part("ドラム", Source::Gm { program: 0, bank: 0, drums: true }, drums), index: None },
        Op::AddTrack { track: Track { name: "リバーブ".into(), kind: TrackKind::Bus, ..Default::default() }, index: None },
    ];
    let made = d.apply_all(std::mem::take(&mut ops)).map(|o| o.created).unwrap_or_default();
    let id: Vec<String> = made.into_iter().filter(|i| d.song().track(i).is_some()).collect();
    let fx = |n: u32, kind: &str, v: &[(&str, f64)]| Insert { id: n, on: true, ara: false, fx: Fx::Builtin { kind: kind.into(), values: v.iter().map(|(k, v)| (k.to_string(), *v)).collect() } };
    d.apply_all(vec![
        Op::SetInserts { track: id[4].clone(), inserts: vec![fx(1, "reverb", &[("mix", 100.0)])] },
        Op::SetInserts { track: id[0].clone(), inserts: vec![fx(1, "eq", &[("cut_lo", 120.0), ("b2_db", 3.0), ("hi_db", 4.0)]), fx(2, "comp", &[])] },
        Op::SetSends { track: id[0].clone(), sends: vec![lemonteavideo_song::model::Send { to: id[4].clone(), gain_db: -10.0, pre: false, on: true }] },
        Op::SetInserts { track: "master".into(), inserts: vec![fx(1, "limiter", &[])] },
    ]);
    let c = d.song().tracks[0].clips[0].id.clone();
    d.show_clip(&c);
}

/// 試験用のプラグインを載せた曲にする（音源 2 つと、エフェクト 2 つ。1 つは、この PC にないもの）
fn plugins(app: &mut App, dll: &Path) -> bool {
    use lemonteavideo_plugin::registry;
    use lemonteavideo_sound::plug::PluginEffect;
    let dir = std::env::temp_dir().join(format!("lemonteavideo-autotest-plugins-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let mut list = Vec::new();
    for ext in ["clap", "vst3"] {
        let p = dir.join(format!("testkit.{ext}"));
        if let Err(e) = std::fs::copy(dll, &p) {
            println!("autotest: [プラグイン] {}: {e}", p.display());
            return false;
        }
        list.extend(registry::register_file(&p).unwrap_or_default());
    }
    let find = |name: &str| list.iter().find(|p| p.name == name).map(|p| PluginEffect::new(p.id.clone(), p.name.clone()));
    let (Some(a), Some(b), Some(echo), Some(gain)) = (find("Test Synth"), find("Test Synth 3"), find("Test Echo 3"), find("Test Gain")) else { return false };
    println!("autotest: [プラグイン] {} 個", list.len());
    let bar = TICKS * 4;
    let notes = |keys: &[u8]| Clip::notes(0, bar * 2, keys.iter().enumerate().map(|(i, k)| Note::new(TICKS * i as i64, TICKS, *k, 90)).collect());
    let fx = |id: u32, p: PluginEffect| Insert { id, on: true, ara: false, fx: Fx::Plugin(Arc::new(p)) };
    let part = |name: &str, p: PluginEffect, inserts: Vec<Insert>, keys: &[u8]| {
        let mut t = Track { name: name.into(), source: Source::Plugin { plugin: Arc::new(p) }, clips: vec![Arc::new(notes(keys))], ..Default::default() };
        t.channel.inserts = inserts;
        t
    };
    let mut song = lemonteavideo_song::Song::default();
    song.name = "プラグイン".into();
    app.set(crate::doc::Doc::new(song, None));
    let d = &mut app.cx.doc;
    let made = d.apply_all(vec![
        Op::AddTrack { track: part("メロディー", a, vec![fx(1, echo), fx(2, gain)], &[60, 64, 67, 72, 71, 67, 64, 62]), index: None },
        Op::AddTrack { track: part("和音", b, vec![fx(1, PluginEffect::new("vst3:0123456789ABCDEF0123456789ABCDEF", "Lost Reverb"))], &[48, 52, 55, 60]), index: None },
    ]);
    let Some(id) = made.and_then(|o| o.created.first().cloned()) else { return false };
    d.apply(Op::SetLane { track: id.clone(), param: "source:1".into(), points: vec![lemonteavideo_song::Point::new(0, 0.1), lemonteavideo_song::Point::new(bar, 0.9), lemonteavideo_song::Point::new(bar * 2, 0.3)], on: true });
    let t = d.song().tracks[0].clone();
    app.cx.view.autos.toggle(&t);
    app.cx.view.pane = Pane::Mixer;
    app.cx.view.fx = Some((id, 1));
    true
}

/// 歌のトラックに、クリップをまるごと編集するプラグイン（ARA2）を載せる。1 つのクリップは、音程を変えてあるので、プラグインを通らない
fn whole(app: &mut App, wav: &Path) -> bool {
    let list = lemonteavideo_plugin::registry::catalog().usable(lemonteavideo_plugin::Kind::AudioEffect);
    let Some(p) = list.iter().find(|p| p.ara && p.name == "Test Voice") else { return false };
    let plugin = lemonteavideo_sound::plug::PluginEffect::new(p.id.clone(), p.name.clone());
    let d = &mut app.cx.doc;
    let media = lemonteavideo_song::model::Media { path: wav.to_string_lossy().into(), secs: 6.0, rate: 48000, channels: 1, ..Default::default() };
    let Some(m) = d.apply(Op::AddMedia { media }).and_then(|o| o.created.first().cloned()) else { return false };
    let audio = |at: i64, from: f64, secs: f64| Clip::audio(at * TICKS, lemonteavideo_song::AudioClip::new(&m, from, secs));
    let mut clips = vec![audio(0, 0.0, 2.0), audio(4, 2.0, 2.5), audio(10, 4.5, 1.2)];
    if let lemonteavideo_song::Body::Audio(a) = &mut clips[2].body {
        a.pitch = 2.0;
    }
    let mut t = Track { name: "歌".into(), kind: TrackKind::Audio, clips: clips.into_iter().map(Arc::new).collect(), ..Default::default() };
    t.channel.inserts = vec![Insert { id: 1, on: true, ara: true, fx: Fx::Plugin(Arc::new(plugin)) }];
    let Some(id) = d.apply(Op::AddTrack { track: t, index: None }).and_then(|o| o.created.first().cloned()) else { return false };
    // まだ何も付けていない音声のトラック（ARA2 専用のものも、選ぶ窓に並ぶ）
    d.apply(Op::AddTrack { track: Track { name: "歌 2".into(), kind: TrackKind::Audio, ..Default::default() }, index: Some(d.song().tracks.len() - 1) });
    d.track = Some(id.clone());
    app.cx.view.pane = Pane::Mixer;
    app.cx.view.fx = Some((id, 1));
    true
}

/// 歌の代わりの音（揺れのある、少し外れた音程で）を、一時フォルダの WAV に
fn vocal() -> std::io::Result<PathBuf> {
    let list: [(f64, f64, f64); 7] = [(0.1, 0.55, 64.2), (0.6, 1.0, 66.8), (1.0, 1.9, 69.1), (2.1, 2.5, 67.3), (2.5, 2.9, 65.8), (3.0, 4.3, 64.15), (4.6, 5.6, 62.0)];
    let path = std::env::temp_dir().join(format!("lemonteavideo-autotest-{}.wav", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let mut w = lemonteavideo_media::wav_file::WavFile::create(&path, 48000, 1, 16, false)?;
    let mut phase = 0.0f64;
    let mut out = Vec::new();
    for i in 0..48000 * 6 {
        let t = i as f64 / 48000.0;
        let v = list.iter().find(|n| (n.0..n.1).contains(&t)).map_or(0.0, |n| {
            let u = t - n.0;
            let f = 440.0 * ((n.2 - 69.0 + 0.35 * (u * 2.0).min(1.0) * (u * 34.0).sin() - 1.2 * (-u * 40.0).exp()) / 12.0).exp2();
            phase += f / 48000.0;
            let env = (u * 25.0).min(1.0) * ((n.1 - t) * 12.0).min(1.0);
            (1..24).map(|h| (std::f64::consts::TAU * phase * h as f64).cos() * (0.08 + 1.0 / (1.0 + ((h as f64 * f - 800.0) / 260.0).powi(2))) / (h as f64).sqrt()).sum::<f64>() * 0.12 * env
        });
        out.extend_from_slice(&((v * 32767.0) as i16).to_le_bytes());
    }
    w.write(&out)?;
    w.finish()?;
    Ok(path)
}

/// 歌に、時刻の分かる絵を付けた動画（`LTV_TEST_FILM` があれば、その動画の写し）
fn film() -> std::io::Result<PathBuf> {
    let to = std::env::temp_dir().join(format!("lemonteavideo-autotest-{}.mp4", std::process::id()));
    if let Some(f) = std::env::var_os("LTV_TEST_FILM") {
        std::fs::copy(f, &to)?;
        return Ok(to);
    }
    let v = vocal()?;
    let exe = lemonteavideo_media::ffmpeg_exe::find();
    let mut c = std::process::Command::new(exe);
    c.args(["-v", "error", "-y", "-f", "lavfi", "-i", "testsrc2=s=1280x720:r=30", "-i"]).arg(&v).args(["-shortest", "-c:v", "mpeg4", "-q:v", "4", "-g", "90", "-c:a", "aac", "-b:a", "192k"]).arg(&to);
    let r = c.status();
    let _ = std::fs::remove_file(&v);
    if r?.success() { Ok(to) } else { Err(std::io::Error::other("動画を作れません")) }
}

impl Test {
    pub fn new(out: PathBuf) -> Test {
        Test { out, stage: 0, since: Instant::now(), done: Arc::default(), vocal: None, hand: Default::default(), at: egui::Pos2::ZERO }
    }

    /// 本物のマウスの操作は捨てて、用意したものを渡す
    pub fn input(&mut self, raw: &mut egui::RawInput) {
        use egui::Event::*;
        raw.events.retain(|e| !matches!(e, PointerMoved(_) | MouseMoved(_) | PointerButton { .. } | PointerGone | MouseWheel { .. } | Zoom(_) | Touch { .. }));
        raw.events.extend(self.hand.pop_front());
    }

    /// はじめの所で押して、順に動かす（押したまま）
    fn drag(&mut self, path: &[egui::Pos2]) {
        self.hand.extend(path.iter().map(|p| egui::Event::PointerMoved(*p)));
        self.hand.insert(1, press(path[0], true));
        self.at = path[path.len() - 1];
    }

    fn release(&mut self) {
        self.hand.push_back(press(self.at, false));
    }

    fn shot(&mut self, ctx: &egui::Context, name: &str) {
        let p = if name.is_empty() { self.out.clone() } else { self.out.with_file_name(format!("{}_{name}.png", self.out.file_stem().unwrap_or_default().to_string_lossy())) };
        self.done.store(false, Ordering::Release);
        let d = self.done.clone();
        ctx.request_screenshot(move |img| {
            let _ = save_png(&p, &img);
            d.store(true, Ordering::Release);
        });
        self.next();
    }

    /// 別の窓を撮る（その窓を描いているときに呼ぶものを返す）
    fn shot_of(&mut self, name: &str) -> Box<dyn FnOnce(&egui::Context)> {
        let p = self.out.with_file_name(format!("{}_{name}.png", self.out.file_stem().unwrap_or_default().to_string_lossy()));
        self.done.store(false, Ordering::Release);
        let d = self.done.clone();
        self.next();
        Box::new(move |ctx| {
            ctx.request_screenshot(move |img| {
                let _ = save_png(&p, &img);
                d.store(true, Ordering::Release);
            })
        })
    }

    fn next(&mut self) {
        (self.stage, self.since) = (self.stage + 1, Instant::now());
    }

    pub fn step(&mut self, ctx: &egui::Context, app: &mut App) {
        let t = self.since.elapsed().as_secs_f64();
        let ready = self.done.load(Ordering::Acquire);
        // 絵が撮れないなどで進まなくなったら、いつまでも待たない
        if t > 40.0 {
            println!("autotest: 場面 {} で進まなくなったので、終わります", self.stage);
            std::process::exit(1);
        }
        match self.stage {
            0 if t > 0.6 => self.shot(ctx, "start"),
            1 if ready => {
                if app.cx.doc.song().tracks.is_empty() {
                    sample(app);
                }
                app.cx.play(true);
                self.next();
            }
            2 if t > 2.5 => {
                let top = app.cx.levels.get("master").map(|l| l.top);
                println!("autotest: 位置 {:.2} 拍 / マスターの山 {top:?} / CPU {:.0}% / 途切れ {}", app.cx.now() / TICKS as f64, app.cx.player.load() * 100.0, app.cx.player.dropouts());
                self.shot(ctx, "play");
            }
            3 if ready => {
                app.cx.view.pane = Pane::Mixer;
                // 右の欄に、ドラムの音源のつまみを出す
                app.cx.doc.track = app.cx.doc.song().tracks.iter().find(|t| t.is_drums()).map(|t| t.id.clone());
                app.cx.view.fx = app.cx.doc.song().tracks.first().map(|t| (t.id.clone(), 1));
                self.next();
            }
            4 if t > 0.5 => self.shot(ctx, "mixer"),
            5 if ready => {
                app.cx.view.pane = Pane::Compose;
                app.cx.view.fx = None;
                // 場面の一覧も一緒に
                crate::strips::name_scene(&mut app.cx, TICKS * 24, "語り");
                app.cx.view.scenes = true;
                app.cx.doc.track = app.cx.doc.song().tracks.iter().find(|t| matches!(t.source, Source::Gm { program: 0, drums: false, .. })).map(|t| t.id.clone());
                self.next();
            }
            6 if t > 0.5 => self.shot(ctx, "compose"),
            7 if ready => {
                app.cx.view.scenes = false;
                app.karaoke.open = true;
                self.next();
            }
            8 if t > 0.7 => {
                app.karaoke.shot = Some(self.shot_of("karaoke"));
            }
            9 if ready => {
                app.karaoke.open = false;
                // 歌のクリップを足して、1 音ずつに分ける
                match vocal() {
                    Ok(p) => {
                        files::import(&mut app.cx, vec![p.clone()], None, 0);
                        self.vocal = Some(p);
                    }
                    Err(e) => println!("autotest: {e}"),
                }
                app.cx.view.pane = Pane::Roll;
                app.cx.view.fx = None;
                self.next();
            }
            10 => {
                let clip = app.cx.doc.song().tracks.iter().flat_map(|t| &t.clips).find(|c| c.as_audio().is_some()).cloned();
                let Some(c) = clip else {
                    if t > 5.0 {
                        println!("autotest: 音声のクリップがありません");
                        self.next();
                    }
                    ctx.request_repaint();
                    return;
                };
                let notes = c.as_audio().and_then(|a| a.voice.as_ref()).map_or(0, |v| v.notes.len());
                if app.cx.doc.open.as_ref() != Some(&c.id) {
                    app.cx.doc.show_clip(&c.id);
                } else if notes == 0 && app.cx.view.sing_ask.is_none() {
                    app.cx.view.sing_ask = Some(c.id.clone());
                }
                if notes > 0 && t > 1.5 || t > 8.0 {
                    println!("autotest: 歌の音 {notes}");
                    app.cx.play(false);
                    app.cx.view.roll_fit = None;
                    // 2 つを半音上げて、3 度下のハモリを作る
                    app.cx.doc.notes = [2, 3].into();
                    crate::voice::shift(&mut app.cx, 1.0);
                    if let Some((track, clip)) = app.cx.doc.opened()
                        && let Some(v) = clip.as_audio().and_then(|a| a.voice.clone())
                    {
                        let song = app.cx.doc.song().clone();
                        crate::voice::harmony(ctx, &mut app.cx, &song, &track, &clip, &v, lemonteavideo_song::sing::Part::ThirdDown);
                    }
                    self.next();
                }
            }
            11 if t > 1.0 && app.cx.view.doubt.job.is_none() || t > 20.0 => self.shot(ctx, "sing"),
            12 if ready => {
                app.cx.doc.notes.clear();
                if let Some(c) = app.cx.doc.song().tracks.iter().flat_map(|t| &t.clips).find(|c| c.as_audio().is_some()).cloned() {
                    crate::align_ui::start(ctx, &mut app.cx, &c, 4.0);
                }
                self.next();
            }
            13 if t > 1.0 && app.cx.view.align.as_ref().is_none_or(|a| a.ready()) || t > 20.0 => self.shot(ctx, "align"),
            14 if ready => {
                // テンポの検出と、トランスポーズの窓
                app.cx.view.align = None;
                app.cx.doc.end_live();
                app.cx.doc.notes.clear();
                if let Some(c) = app.cx.doc.song().tracks.iter().flat_map(|t| &t.clips).find(|c| c.as_audio().is_some()).cloned() {
                    app.cx.doc.show_clip(&c.id);
                    crate::inspect::find_tempo(ctx, &mut app.cx, &c);
                }
                app.cx.view.transpose.open = true;
                self.next();
            }
            15 if t > 1.5 => self.shot(ctx, "tempo"),
            16 if ready => {
                app.cx.view.transpose.open = false;
                app.sheet.open = true;
                self.next();
            }
            17 if t > 1.0 && app.sheet.drawn() || t > 20.0 => self.shot(ctx, "sheet"),
            18 if ready => {
                app.sheet.open = false;
                app.cx.play(false);
                app.cx.view.fx = None;
                // 同じ所を 2 回録り直したことにする
                let song = app.cx.doc.song().clone();
                if let Some((t, m)) = song.tracks.iter().find_map(|t| Some((t.id.clone(), t.clips.iter().find_map(|c| c.as_audio())?.media.clone()))) {
                    for at in [TICKS * 2, TICKS * 3] {
                        let r = lemonteavideo_song::takes::Recorded { media: m.clone(), track: t.clone(), at, from: 0.0, secs: 3.0, cycle: None, speed: 1.0 };
                        match lemonteavideo_song::takes::put(app.cx.doc.song(), &r) {
                            Ok(ops) => drop(app.cx.doc.apply_all(ops)),
                            Err(e) => println!("autotest: {e}"),
                        }
                    }
                    let c = app.cx.doc.song().track(&t).and_then(|t| t.clips.iter().find(|c| c.as_audio().is_some_and(|a| a.takes.len() > 1))).map(|c| c.id.clone());
                    println!("autotest: テイク {:?}", c.as_ref().and_then(|c| app.cx.doc.song().clip(c)).and_then(|c| c.as_audio()).map(|a| a.takes.len()));
                    if let Some(c) = c {
                        app.cx.doc.show_clip(&c);
                    }
                }
                app.rec.show_window(ctx, &app.cx);
                self.next();
            }
            19 if t > 0.6 => self.shot(ctx, "record"),
            20 if ready => {
                app.rec.open = false;
                crate::song_rec::SongRec::sample(&mut app.cx);
                self.next();
            }
            21 if t > 0.6 => self.shot(ctx, "takes"),
            22 if ready => {
                if let Some(l) = &mut app.cx.view.rec.live {
                    l.count = Some(3);
                }
                self.next();
            }
            23 if t > 0.4 => self.shot(ctx, "count"),
            24 if ready => {
                // ドラムのマス目
                app.cx.view.rec.live = None;
                app.cx.view.pane = Pane::Roll;
                app.cx.view.tool = crate::view::Tool::Draw;
                let clip = app.cx.doc.song().tracks.iter().find(|t| t.is_drums()).and_then(|t| t.clips.first()).cloned();
                if let Some(c) = clip {
                    app.cx.doc.show_clip(&c.id);
                    app.cx.doc.notes.clear();
                }
                self.next();
            }
            25 if t > 0.6 => self.shot(ctx, "drums"),
            26 if ready => {
                // オートメーションの段: 音量・左右・エフェクトのつまみ
                let song = app.cx.doc.song().clone();
                if let Some(t) = song.tracks.first() {
                    use lemonteavideo_song::Point;
                    use lemonteavideo_song::model::Shape;
                    let bar = TICKS * 4;
                    let mut ops = vec![
                        Op::SetLane { track: t.id.clone(), param: "gain".into(), points: vec![Point::new(0, -20.0), Point { shape: Shape::Curve(0.6), ..Point::new(bar * 2, 0.0) }, Point { shape: Shape::Hold, ..Point::new(bar * 4, -9.0) }, Point::new(bar * 5, 0.0), Point::new(bar * 8, lemonteavideo_song::edit::MIN_DB)], on: true },
                        Op::SetLane { track: t.id.clone(), param: "pan".into(), points: vec![Point::new(0, 0.0), Point::new(bar * 3, -60.0), Point::new(bar * 6, 60.0)], on: true },
                    ];
                    if let Some(i) = t.channel.inserts.iter().find(|i| matches!(&i.fx, Fx::Builtin { kind, .. } if kind == "eq")) {
                        ops.push(Op::SetLane { track: t.id.clone(), param: format!("fx:{}:cut_hi", i.id), points: vec![Point::new(0, 800.0), Point::new(bar * 4, 20000.0)], on: true });
                    }
                    // 下の欄には、なぞって描いた MIDI CC の曲線
                    if let Some(c) = t.clips.first() {
                        let wave = |i: i64| (70.0 + 50.0 * (i as f64 / 7.0).sin() * (i as f64 / 32.0).min(1.0)).round();
                        ops.push(Op::SetControl { clip: c.id.clone(), control: "cc11".into(), points: (0..=32).map(|i| Point::new(TICKS * i / 2 + TICKS, wave(i))).collect() });
                    }
                    app.cx.doc.apply_all(ops);
                    let t = app.cx.doc.song().tracks[0].clone();
                    app.cx.view.autos.toggle(&t);
                    app.cx.view.autos.h = 72.0;
                    if let Some(c) = t.clips.first() {
                        app.cx.doc.show_clip(&c.id);
                    }
                }
                app.cx.view.hand = crate::view::Hand::Draw;
                app.cx.view.lane = "cc11".into();
                app.cx.view.pane = Pane::Roll;
                self.next();
            }
            27 if t > 0.6 => self.shot(ctx, "autos"),
            28 if ready => {
                app.cx.view.hand = crate::view::Hand::Select;
                app.cx.view.lane = "vel".into();
                // ジャケットの代わりに、アプリのアイコン
                let (icon, to) = (lemonteavideo_ui::app_icon(), std::env::temp_dir().join(format!("ltv-daw-cover-{}.png", std::process::id())));
                let _ = crate::plugs::save_shot(&lemonteavideo_plugin::live::Shot { width: icon.width, height: icon.height, rgba: icon.rgba.clone() }, &to);
                let tags = [("artist", "LemonTea"), ("album", "はじめてのアルバム"), ("track", "3/10")].map(|(k, v)| (k.to_string(), Some(v.to_string()))).into();
                app.cx.doc.apply(Op::SetTags { tags, cover: Some(Some(to.to_string_lossy().into())) });
                app.export.open(&app.cx);
                self.next();
            }
            29 if t > 1.5 => {
                self.shot(ctx, "");
                if let Some(c) = &app.cx.doc.song().cover {
                    let _ = std::fs::remove_file(&c.path);
                }
            }
            30 if ready => {
                if let Some(p) = self.vocal.take() {
                    let _ = std::fs::remove_file(p);
                }
                app.export.close();
                // 1 文ずつ録ったファイルを、まとめて直す
                let dir = batch_dir();
                let _ = std::fs::create_dir_all(&dir);
                for i in 0..7u32 {
                    let secs = [1.2, 2.6, 0.9, 1.8, 3.1, 1.4, 2.0][i as usize];
                    let x = (0..((secs + 1.3) * 48000.0) as u32).map(|n| { let t = n as f64 / 48000.0; let on = (0.7..0.7 + secs).contains(&t); (t * 180.0 * std::f64::consts::TAU).sin() * if on { 0.08 * (i % 3 + 1) as f64 * (1.0 + (t * 11.0).sin()) } else { 0.0002 } });
                    if let Ok(mut w) = lemonteavideo_media::wav_file::WavFile::create(&dir.join(format!("EMOTION100_{:03}.wav", i + 1)), 48000, 1, 16, false) {
                        let _ = w.write(&x.flat_map(|v| ((v * 32767.0) as i16).to_le_bytes()).collect::<Vec<u8>>());
                        let _ = w.finish_with(&[]);
                    }
                }
                // 本物のフォルダを渡して、たくさんのファイルでの速さを見ることもできる
                app.batch.try_with(ctx, app.cx.doc.id, &std::env::var_os("LTV_TEST_BATCH").map_or(dir, PathBuf::from));
                (self.stage, self.since) = (60, Instant::now());
            }
            60 if t > 0.8 && app.batch.track().is_some() => {
                println!("autotest: まとめて直す {:.2} 秒以内、クリップ {} 個", t, app.cx.doc.song().tracks.last().map_or(0, |t| t.clips.len()));
                self.shot(ctx, "batch")
            }
            61 if ready => {
                app.batch.open = false;
                if let Some(id) = app.batch.track() {
                    app.export.open_clips(&app.cx, id);
                }
                self.next();
            }
            62 if t > 0.8 => self.shot(ctx, "clips"),
            63 if ready => {
                app.export.close();
                // 声の大きさをばらばらにしてから、そろえる
                let list: Vec<String> = app.batch.track().and_then(|id| app.cx.doc.song().track(&id).map(|t| t.clips.iter().map(|c| c.id.clone()).collect())).unwrap_or_default();
                let clips = list.iter().enumerate().map(|(i, id)| lemonteavideo_song::edit::ClipChange { id: id.clone(), gain_db: Some(i as f64 * 1.5 - 14.0), ..Default::default() }).collect();
                app.cx.doc.apply(Op::SetClips { clips });
                app.cx.doc.clips = list.into_iter().collect();
                app.cx.view.fit = true;
                crate::level_ui::start(ctx, &mut app.cx);
                self.stage = 70;
                self.since = Instant::now();
            }
            70 if t > 0.8 && app.cx.view.level.as_ref().is_none_or(|l| l.ready()) || t > 20.0 => self.shot(ctx, "level"),
            71 if ready => {
                app.cx.view.level = None;
                app.cx.doc.end_live();
                app.cx.doc.clips.clear();
                // 音声のトラックを足して、マイクを選ぶ
                app.cx.view.hand = crate::view::Hand::Cut;
                if let Some(id) = app.cx.doc.add_track(Track { name: "歌".into(), kind: TrackKind::Audio, ..Default::default() }) {
                    app.cx.view.reveal = Some(id.clone());
                    app.cx.view.rec.pick = Some((id, egui::Rect::ZERO));
                }
                self.next();
            }
            72 if t > 0.6 => self.shot(ctx, "mic"),
            73 if ready => {
                app.cx.view.rec.pick = None;
                app.cx.view.hand = crate::view::Hand::Select;
                // クリップの上のつまみで、音量を下げている所
                let id = app.batch.track().and_then(|id| app.cx.doc.song().track(&id).and_then(|t| t.clips.get(1).map(|c| c.id.clone())));
                if let Some((_, knob)) = id.and_then(|id| crate::arrange::spot(&mut app.cx, app.body, &id)) {
                    self.drag(&[knob, knob, knob + egui::vec2(0.0, 9.0), knob + egui::vec2(0.0, 18.0)]);
                }
                self.next();
            }
            74 if t > 0.5 => self.shot(ctx, "gain"),
            75 if ready => {
                self.release();
                self.next();
            }
            76 if t > 0.3 => {
                // なぞった所を切り取っている所
                app.cx.view.hand = crate::view::Hand::Cut;
                let id = app.batch.track().and_then(|id| app.cx.doc.song().track(&id).and_then(|t| t.clips.get(4).map(|c| c.id.clone())));
                if let Some((r, _)) = id.and_then(|id| crate::arrange::spot(&mut app.cx, app.body, &id)) {
                    let at = |k: f32| egui::pos2(r.left() + r.width() * k, r.center().y + 8.0);
                    self.drag(&[at(0.3), at(0.3), at(0.5), at(0.7)]);
                }
                self.next();
            }
            77 if t > 0.5 => self.shot(ctx, "cut"),
            78 if ready => {
                self.release();
                self.next();
            }
            79 if t > 0.3 => {
                app.cx.view.hand = crate::view::Hand::Select;
                let _ = std::fs::remove_dir_all(batch_dir().parent().unwrap_or(&batch_dir()));
                // 出力のプラグイン（LTV）が渡されていれば、それを選んだところを
                if let Some(f) = std::env::var_os("LTV_TEST_OUTPUT")
                    && let Ok(l) = lemonteavideo_plugin::scan::inspect(Path::new(&f))
                {
                    use lemonteavideo_media::ffmpeg_exe::write_setting;
                    use lemonteavideo_playback::output::{OutputMode, OutputSettings};
                    if let Some(p) = l.first() {
                        write_setting(OutputMode::KEY, OutputMode::Plugin.as_str().into());
                        write_setting(OutputSettings::DEVICE_KEY, lemonteavideo_ui::outputs::first(p).into());
                    }
                    lemonteavideo_plugin::registry::register(l);
                }
                // ASIO の、試験用の偽のドライバー（`asio/src/fake.cpp`）が渡されていれば、それを
                if let Some((key, _)) = lemonteavideo_media::asio::drivers().iter().find(|d| d.0.starts_with("fake:")) {
                    use lemonteavideo_media::ffmpeg_exe::write_setting;
                    use lemonteavideo_playback::output::{OutputMode, OutputSettings};
                    write_setting(OutputMode::KEY, OutputMode::Asio.as_str().into());
                    write_setting(OutputSettings::DEVICE_KEY, lemonteavideo_media::asio::device(key).into());
                }
                // 映像の付いた歌を作って、スライサーで切り分ける
                match film() {
                    Ok(p) => {
                        crate::slicer_ui::add_files(&mut app.cx, &[p.clone()], None);
                        app.cx.view.slicer.auto_now = true;
                        self.vocal = Some(p);
                    }
                    Err(e) => println!("autotest: {e}"),
                }
                self.stage = 90;
                self.since = Instant::now();
            }
            // 音の始まりがない動画なら、同じ長さに分ける
            90 if t > 8.0 && app.cx.doc.selected().and_then(|t| t.slicer()).is_none_or(|p| p.slices.is_empty()) => {
                println!("autotest: スライス 0 (音の始まりがないので、同じ長さに分けます)");
                crate::slicer_ui::try_even(&mut app.cx, 12);
                (self.stage, self.since) = (98, Instant::now());
            }
            90 | 98 if t > 2.0 && app.cx.doc.selected().and_then(|t| t.slicer()).is_some_and(|p| !p.slices.is_empty()) || t > 20.0 => {
                self.stage = 90;
                println!("autotest: スライス {}", app.cx.doc.selected().and_then(|t| t.slicer()).map_or(0, |p| p.slices.len()));
                app.cx.view.slicer.snap = Some(self.shot_of("slicer"));
            }
            91 if ready => {
                app.cx.seek(0.0);
                if let Some(id) = app.cx.doc.track.clone() {
                    crate::slicer_ui::try_notes(&mut app.cx, &id, 2);
                    // メロディーのトラックに、音階を
                    if let Some(m) = app.cx.doc.track.clone().filter(|m| *m != id) {
                        let list = [60, 62, 64, 65, 67, 65, 64, 62].iter().enumerate().map(|(i, k)| Note::new(TICKS * i as i64 + TICKS / 2, TICKS / 2, *k, 100)).collect();
                        app.cx.doc.apply(Op::AddClips { track: m, clips: vec![Clip::notes(0, TICKS * 8, list)] });
                    }
                    app.cx.doc.track = Some(id);
                }
                app.cx.view.film = true;
                self.next();
            }
            92 if t > 2.0 => {
                app.cx.view.slicer.snap = Some(self.shot_of("slicer_melody"));
            }
            93 if ready => {
                app.cx.doc.apply(Op::SetScreen { screen: lemonteavideo_song::slicer::Screen::Split });
                app.cx.seek(TICKS as f64 * 3.2);
                self.next();
            }
            94 if t > 1.5 => {
                app.film.snap = Some(self.shot_of("film"));
            }
            95 if ready => {
                app.cx.play(true);
                self.next();
            }
            96 if t > 2.0 => {
                println!("autotest: スライサーの再生 途切れ {} / 山 {:?}", app.cx.player.dropouts(), app.cx.levels.get("master").map(|l| l.top));
                app.cx.play(false);
                self.shot(ctx, "slices");
            }
            // 偽の MIDI キーボードでスライスを弾いて、映像の窓を（曲の音符のない所で。配るビルドには、偽のものは入っていない）
            #[cfg(debug_assertions)]
            97 if ready => {
                lemonteavideo_media::midi::plug("USB MIDI Keyboard");
                app.midi.open();
                app.cx.doc.track = app.cx.doc.song().tracks.iter().find(|t| t.slicer().is_some_and(|p| p.slices.len() > 3)).map(|t| t.id.clone());
                app.cx.doc.apply(Op::SetScreen { screen: lemonteavideo_song::slicer::Screen::Newest });
                app.cx.seek(TICKS as f64 * 60.0);
                (self.stage, self.since) = (120, Instant::now());
            }
            #[cfg(debug_assertions)]
            120 if t > 1.5 && app.midi.ready() => {
                let key = app.cx.doc.selected().and_then(|t| t.slicer()).and_then(|p| p.slices.get(2)).map_or(38, |s| s.keys[0]);
                println!("autotest: スライスを弾く (鍵 {key}) {}", lemonteavideo_media::midi::send("USB MIDI Keyboard", [0x90, key, 100]));
                self.next();
            }
            #[cfg(debug_assertions)]
            121 if t > 0.25 => {
                app.film.snap = Some(self.shot_of("film_live"));
            }
            #[cfg(debug_assertions)]
            122 if ready => {
                app.cx.view.slicer.snap = Some(self.shot_of("slicer_live"));
            }
            #[cfg(not(debug_assertions))]
            97 if ready => (self.stage, self.since) = (123, Instant::now()),
            123 if ready => {
                app.cx.view.film = false;
                app.cx.view.slicer = Default::default();
                if let Some(p) = self.vocal.take() {
                    let _ = std::fs::remove_file(p);
                }
                (self.stage, self.since) = (100, Instant::now());
            }
            // 偽の MIDI キーボードをつないで、弾いて録る（配るビルドには、偽のものは入っていない）
            #[cfg(debug_assertions)]
            100 => {
                lemonteavideo_media::midi::plug("USB MIDI Keyboard");
                app.midi.open();
                app.cx.doc.track = app.cx.doc.song().tracks.iter().find(|t| matches!(t.source, lemonteavideo_song::model::Source::Synth { .. })).map(|t| t.id.clone());
                app.cx.seek(TICKS as f64 * 32.0);
                // （録る先のトラックの見出しと、録っている所が見えるように）
                app.cx.view.top = 0.0;
                app.rec.lead.bars = 0;
                self.next();
            }
            #[cfg(debug_assertions)]
            101 if t > 0.3 && app.midi.ready() => {
                app.record(ctx);
                self.next();
            }
            // 1 音ずつ押して離し、最後の和音は押したまま
            #[cfg(debug_assertions)]
            102 | 104 | 106 | 108 | 110 if t > 0.25 => {
                let i = (self.stage - 102) / 2;
                let key = [60, 64, 67, 72, 60][i as usize];
                let keys = if i == 4 { vec![key, 64, 67] } else { vec![key] };
                keys.iter().for_each(|k| _ = lemonteavideo_media::midi::send("USB MIDI Keyboard", [0x90, *k, 60 + i as u8 * 12]));
                self.next();
            }
            #[cfg(debug_assertions)]
            103 | 105 | 107 | 109 if t > 0.2 => {
                let key = [60, 64, 67, 72][(self.stage as usize - 103) / 2];
                lemonteavideo_media::midi::send("USB MIDI Keyboard", [0x80, key, 0]);
                self.next();
            }
            #[cfg(debug_assertions)]
            111 if t > 0.4 => self.shot(ctx, "midi"),
            #[cfg(debug_assertions)]
            112 if ready => {
                app.record(ctx);
                println!("autotest: 弾いて録った音符 {} / {}", app.cx.doc.notes.len(), app.cx.message.as_ref().map_or("", |m| m.0.as_str()));
                self.next();
            }
            #[cfg(debug_assertions)]
            113 if t > 0.4 => self.shot(ctx, "midi_done"),
            #[cfg(not(debug_assertions))]
            100 => (self.stage, self.since) = (114, Instant::now()),
            114 if ready || cfg!(not(debug_assertions)) => {
                app.prefs.open = true;
                self.stage = 34;
                self.since = Instant::now();
            }
            34 if t > 0.6 => self.shot(ctx, "prefs"),
            35 if ready => {
                app.prefs.open = false;
                // 試験用のプラグインの DLL（`lemonteavideo_plugin_testkit.dll`）が渡されていれば、続けてプラグインの画面を
                self.stage = if std::env::var_os("LTV_TEST_PLUGINS").is_some_and(|dll| plugins(app, Path::new(&dll))) { 40 } else { 31 };
                self.since = Instant::now();
            }
            31 => {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                self.next();
            }
            40 if t > 1.0 && app.cx.player.bank().rack().is_some_and(|r| r.loading() == 0) => {
                self.stage += 1;
                self.since = Instant::now();
            }
            // ミキサーの列と、右の欄（値の一覧）、オートメーションの段
            41 if t > 0.6 => self.shot(ctx, "plug"),
            42 if ready => {
                app.cx.doc.track = app.cx.doc.song().tracks.first().map(|t| t.id.clone());
                app.cx.view.fx = None;
                app.cx.view.plugs.pick = Some(crate::plugs::Pick::Fx("master".into()));
                self.next();
            }
            43 if t > 0.6 => self.shot(ctx, "plug_pick"),
            44 if ready => {
                app.cx.view.plugs.pick = Some(crate::plugs::Pick::Source(None));
                self.next();
            }
            45 if t > 0.6 => self.shot(ctx, "plug_source"),
            46 if ready => {
                app.cx.view.plugs.pick = None;
                // プラグインの画面は、見えない所に開いて、同じ実体で値が変わるのを確かめる
                if let Some(r) = app.cx.player.bank().rack() {
                    r.set_quiet(true);
                }
                let id = app.cx.doc.song().tracks[0].id.clone();
                crate::plugs::open(&mut app.cx, &lemonteavideo_sound::plug::key(&id, None));
                self.next();
            }
            47 if t > 1.0 => {
                let k = lemonteavideo_sound::plug::key(&app.cx.doc.song().tracks[0].id, None);
                let open = matches!(crate::plugs::phase(&app.cx, &k), Some(lemonteavideo_sound::plug::Phase::Ready(u)) if u.is_open());
                println!("autotest: [プラグイン] 画面が開いている: {open}");
                app.cx.view.pane = Pane::Roll;
                self.next();
            }
            48 if t > 0.6 => self.shot(ctx, "plug_open"),
            49 if ready => {
                app.lags = true;
                self.next();
            }
            50 if t > 0.6 => self.shot(ctx, "plug_lags"),
            51 if ready => {
                app.lags = false;
                // クリップをまるごと編集するプラグイン
                self.vocal = vocal().ok();
                self.stage = if self.vocal.as_ref().is_some_and(|p| whole(app, p)) { 52 } else { 57 };
                self.since = Instant::now();
            }
            52 if t > 1.5 && app.cx.player.bank().rack().is_some_and(|r| r.loading() == 0 && r.studying().is_none()) => {
                println!("autotest: [ARA2] 曲に入った調べた結果: {}", app.cx.doc.song().ara.len());
                self.shot(ctx, "plug_ara");
            }
            53 if ready => {
                let song = app.cx.doc.song().clone();
                let clip = song.tracks.last().and_then(|t| t.clips.first()).map(|c| c.id.clone()).unwrap_or_default();
                println!("autotest: [ARA2] 開いた: {}", crate::ara_ui::open_clip(&mut app.cx, &song, &clip));
                app.cx.view.fx = None;
                app.cx.view.pane = Pane::Roll;
                self.next();
            }
            54 if t > 1.0 => self.shot(ctx, "plug_ara_clip"),
            55 if ready => {
                app.cx.view.plugs.pick = app.cx.doc.song().tracks.iter().find(|t| t.name == "歌 2").map(|t| crate::plugs::Pick::Fx(t.id.clone()));
                app.plugs.only_ara();
                self.next();
            }
            56 if t > 0.6 => self.shot(ctx, "plug_ara_pick"),
            57 if ready => {
                if let Some(p) = self.vocal.take() {
                    let _ = std::fs::remove_file(p);
                }
                self.stage = 31;
            }
            _ => {}
        }
        ctx.request_repaint();
    }
}

/// 本当に録る確かめ（`--autotest-record`）: 3 小節目から 2 回と、5〜6 小節目をくり返しながら録って、曲を保存して閉じる
pub struct RecProbe {
    out: PathBuf,
    stage: u32,
    since: Instant,
}

impl RecProbe {
    pub fn new(out: PathBuf) -> RecProbe {
        RecProbe { out, stage: 0, since: Instant::now() }
    }

    pub fn step(&mut self, ctx: &egui::Context, app: &mut App) {
        let t = self.since.elapsed().as_secs_f64();
        let bar = TICKS * 4;
        // 録り始めてからの長さ
        let long = app.cx.view.rec.live.as_ref().filter(|l| !l.wave.is_empty()).map_or(0.0, |l| (l.wave[l.wave.len() - 1].0 - l.from as f64) / TICKS as f64 / 2.0 + l.pass as f64 * 4.0);
        let next = match self.stage {
            // 1 回目・2 回目・くり返し
            0 | 2 | 4 => {
                let go = t > 1.5 && !app.rec.busy() && app.cx.player.bank().pending() == 0;
                if go {
                    if self.stage == 4 {
                        (app.cx.view.cycle, app.cx.view.cycle_on) = (Some((bar * 4, bar * 6)), true);
                    } else {
                        app.cx.seek((bar * 2) as f64);
                    }
                    app.cx.tick();
                    app.rec.start(ctx, &mut app.cx);
                }
                go
            }
            1 | 3 | 5 => {
                let go = long > [4.0, 0.0, 3.0, 0.0, 10.0][self.stage as usize - 1];
                if go {
                    app.rec.stop(ctx, &mut app.cx);
                }
                go || t > 40.0
            }
            6 => {
                let go = !app.rec.busy() && t > 0.5;
                if go {
                    println!("autotest: {:?}", app.cx.message.as_ref().map(|m| &m.0));
                    match lemonteavideo_song::io::save(app.cx.doc.song(), &self.out) {
                        Ok(_) => println!("autotest: 保存しました"),
                        Err(e) => println!("autotest: {e}"),
                    }
                    let path = app.cx.doc.path.clone();
                    app.set(crate::doc::Doc::new(Default::default(), path));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                go
            }
            _ => false,
        };
        if next {
            println!("autotest: 段階 {} ({t:.1} 秒) {:?}", self.stage, app.cx.message.as_ref().map(|m| &m.0));
            (self.stage, self.since) = (self.stage + 1, Instant::now());
        }
        ctx.request_repaint();
    }
}

/// 画面の重さを測る（`--autotest-bench`）
pub struct Bench {
    stage: usize,
    since: Instant,
    begun: Instant,
    /// 1 コマごとの、CPU の時間（ミリ秒）
    list: Vec<f32>,
}

const BENCH: [&str; 9] = ["止まっている", "再生", "縦に送りながら再生", "ミキサー", "拡大", "全体", "トラックを選び続ける", "音量を動かし続ける", "クリップを動かし続ける"];

impl Bench {
    pub fn new() -> Bench {
        Bench { stage: usize::MAX, since: Instant::now(), begun: Instant::now(), list: Vec::new() }
    }

    pub fn step(&mut self, ctx: &egui::Context, app: &mut App, cpu: f32) {
        ctx.request_repaint();
        if self.stage == usize::MAX {
            // 音がそろうまで
            if self.since.elapsed().as_secs_f64() < 1.0 || app.cx.player.bank().pending() > 0 {
                return;
            }
            println!("bench: 音がそろうまで {:.1} 秒", self.begun.elapsed().as_secs_f64());
            match app.cx.player.output() {
                Some(o) => println!("bench: 音の出力 {} / {}{}", o.device_name, o.format, o.warning.as_deref().map(|w| format!(" ({w})")).unwrap_or_default()),
                None => println!("bench: 音の出る機器がありません"),
            }
            (self.stage, self.since) = (0, Instant::now());
            return;
        }
        self.list.push(cpu * 1000.0);
        let t = self.since.elapsed().as_secs_f64();
        let song = app.cx.doc.song().clone();
        let id = |k: usize| song.tracks.get(k % song.tracks.len().max(1)).map(|t| t.id.clone());
        let n = self.list.len();
        match self.stage {
            2 => app.cx.view.top = (t * 1500.0).rem_euclid(6000.0) as f32,
            4 => app.cx.view.span.px = 60.0 + t * 100.0,
            6 => app.cx.doc.track = id(n),
            7 => {
                if let Some(id) = id(50) {
                    app.cx.doc.live("bench", vec![Op::SetChannel { track: id, change: lemonteavideo_song::edit::ChannelChange { gain_db: Some(-((n % 60) as f64) / 10.0), ..Default::default() } }]);
                }
            }
            8 => {
                if let Some(c) = song.tracks.get(50).and_then(|t| t.clips.first()) {
                    app.cx.doc.live("bench-clip", vec![Op::SetClips { clips: vec![lemonteavideo_song::edit::ClipChange { id: c.id.clone(), at: Some((n % 60) as i64 * 100), ..Default::default() }] }]);
                }
            }
            _ => {}
        }
        if t < 2.5 {
            return;
        }
        app.cx.doc.end_live();
        let mut v = std::mem::take(&mut self.list);
        v.sort_by(f32::total_cmp);
        println!("bench: {}: {:.0} コマ/秒・CPU 平均 {:.2} 真ん中 {:.2} 99% {:.2} 最大 {:.2} ms・エンジン {:.0}%・途切れ {}・溜める長さ {:.1} ms", BENCH[self.stage], v.len() as f64 / t, v.iter().sum::<f32>() / v.len() as f32, v[v.len() / 2], v[v.len() * 99 / 100], v[v.len() - 1], app.cx.player.load() * 100.0, app.cx.player.dropouts(), app.cx.player.ahead_ms());
        self.stage += 1;
        self.since = Instant::now();
        match self.stage {
            1 => app.cx.play(true),
            3 => app.cx.view.pane = Pane::Mixer,
            5 => app.cx.view.fit = true,
            k if k >= BENCH.len() => {
                let path = app.cx.doc.path.clone();
                app.set(crate::doc::Doc::new(Default::default(), path));
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                self.stage = BENCH.len() - 1;
            }
            _ => {}
        }
    }
}
