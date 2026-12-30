//! マルチカメラのアングルに、中のクリップ (アングルのトラックのクリップ・「マルチカメラとして使う」グループの中のクリップ) の
//! 色補正・エフェクト・変形・合成モード・キーフレームが効く (docs/INTEGRATION_AUDIT.md の A28 の後半と A89)。
//! 補正のないアングルは、これまでどおり素材をそのまま映す (合成が 1 段で済む速い経路)

use lemonteavideo_core::command::{Command, Editor, NewAngle, TransitionEdge};
use lemonteavideo_core::effects::{EffectKind, VideoEffect};
use lemonteavideo_core::keyframe::Param;
use lemonteavideo_core::*;
use lemonteavideo_render::timeline::{Layer, LayerContent, TimelineView};

fn info(w: u32, h: u32) -> MediaInfo {
    MediaInfo {
        video_tracks: Vec::new(),
        duration: Rational::integer(100),
        video: Some(VideoInfo {
            stream_index: 0,
            audio_streams: Vec::new(),
            codec: "hevc".into(),
            width: w,
            height: h,
            frame_rate: Rational::integer(30),
            pix_fmt: "yuv420p".into(),
            vfr_suspected: false,
            alpha: None,
            still: false,
            color_space: None,
            scan: None,
            sample_aspect: None, hdr: None,
            vr: Default::default(), turn: Default::default(), fill: None,
        }),
        audio: vec![AudioInfo { stream_index: 1, codec: "aac".into(), channels: 2, sample_rate: 48000, title: None }],
    }
}

fn settings() -> SequenceSettings {
    SequenceSettings { width: 640, height: 360, frame_rate: Rational::integer(30), edit_extended: true, color_extended: true, ..Default::default() }
}

struct Mc {
    ed: Editor,
    mc: String,
    tl: String,
    vt: String,
    angles: Vec<String>,
}

/// 2 アングル (素材 a は `size_a`、b は 640x360) のマルチカメラと、それを置いたタイムライン (アングル 1 だけ)
fn multicam(size_a: (u32, u32)) -> Mc {
    let mut ed = Editor::new(Project::new("t", settings()));
    let add = |ed: &mut Editor, p: &str, i: MediaInfo| ed.apply(Command::AddMedia { path: p.into(), info: Some(i), proxy: None, fingerprint: None }).unwrap().created[0].clone();
    let m1 = add(&mut ed, "a", info(size_a.0, size_a.1));
    let m2 = add(&mut ed, "b", info(640, 360));
    let na = |m: &String| NewAngle { media_id: m.clone(), name: None, offset: Rational::ZERO, vr: None };
    let mc = ed.apply(Command::CreateMulticam { name: "mc".into(), angles: vec![na(&m1), na(&m2)], settings: Some(settings()) }).unwrap().created[0].clone();
    let o = ed.apply(Command::CreateMulticamTimeline { name: "e".into(), multicam_id: mc.clone(), audio_mode: MulticamAudioMode::FollowVideo }).unwrap();
    let (tl, vt) = (o.created[0].clone(), o.created[1].clone());
    let angles = ed.project.sequence(&mc).unwrap().angles().iter().map(|a| a.id.clone()).collect();
    Mc { ed, mc, tl, vt, angles }
}

impl Mc {
    /// アングル i のトラックの最初のクリップ
    fn inner_clip(&self, i: usize) -> String {
        self.ed.project.sequence(&self.mc).unwrap().track(&self.angles[i]).unwrap().clips[0].id.clone()
    }
    fn layers(&self, t: f64) -> Vec<Layer> {
        TimelineView::new(&self.ed.project, &self.tl).unwrap().frame_at(t).into_iter().flat_map(|f| f.layers).collect()
    }
    fn apply(&mut self, c: Command) {
        self.ed.apply(c).unwrap();
    }
}

/// 中 (ネスト) の、ただ 1 つのレイヤー
fn inner(l: &Layer) -> (&Layer, u32, u32) {
    match &l.content {
        LayerContent::Nested { frames, width, height } => {
            let ls: Vec<&Layer> = frames.iter().flat_map(|f| f.layers.iter()).collect();
            assert_eq!(ls.len(), 1, "{ls:?}");
            (ls[0], *width, *height)
        }
        c => panic!("補正のあるアングルはグループと同じく中を合成する: {c:?}"),
    }
}

/// 中のクリップの色補正・変形・エフェクト・合成モードが、アングルの映像に効く。外のクリップの色補正はその上に重なる (中 → 外)。
/// 補正のないアングルは素材のまま
#[test]
fn inner_clip_corrections_reach_angle() {
    let mut m = multicam((640, 360));
    // 補正のないアングル: これまでどおり素材 1 枚
    assert!(matches!(m.layers(5.0)[0].content, LayerContent::Media { .. }));
    let (mc, c1) = (m.mc.clone(), m.inner_clip(0));
    let cc = ColorCorrection { exposure: 1.0, ..Default::default() };
    m.apply(Command::SetClipColor { timeline_id: mc.clone(), clip_id: c1.clone(), color: Some(cc) });
    m.apply(Command::SetClipTransform { timeline_id: mc.clone(), clip_id: c1.clone(), transform: Some(Transform { x: 50.0, y: -20.0, scale: 0.8, rotation_deg: 10.0, opacity: 0.9, aspect_x: 1.0, aspect_y: 1.0 }) });
    m.apply(Command::SetClipEffects { timeline_id: mc.clone(), clip_id: c1.clone(), effects: vec![VideoEffect::new(EffectKind::Invert, 1)] });
    m.apply(Command::SetClipBlend { timeline_id: mc.clone(), clip_id: c1.clone(), blend: effects::BlendMode::Screen });
    // 外のクリップの補正
    let outer = m.ed.project.sequence(&m.tl).unwrap().track(&m.vt).unwrap().clips[0].id.clone();
    let tl = m.tl.clone();
    m.apply(Command::SetClipColor { timeline_id: tl.clone(), clip_id: outer.clone(), color: Some(ColorCorrection { saturation: -50.0, ..Default::default() }) });
    let ls = m.layers(5.0);
    let (l, w, h) = inner(&ls[0]);
    assert_eq!((w, h), (640, 360));
    assert!((l.color.as_ref().unwrap().exposure - 1.0).abs() < 1e-9);
    let tf = l.transform.as_ref().unwrap();
    assert_eq!((tf.x, tf.y, tf.scale, tf.rotation_deg, tf.opacity), (50.0, -20.0, 0.8, 10.0, 0.9));
    assert_eq!(l.fx.len(), 1);
    assert_eq!(l.blend, effects::BlendMode::Screen);
    assert!(matches!(l.content, LayerContent::Media { time, .. } if (time - 5.0).abs() < 1e-9));
    // 外のクリップの色補正は外のレイヤーに (中の補正のあとに掛かる)
    assert!((ls[0].color.as_ref().unwrap().saturation + 50.0).abs() < 1e-9);
    assert_eq!(ls[0].clip_id, outer);
    // 補正のないアングル 2 に切り替えると素材のまま
    let a2 = m.angles[1].clone();
    m.apply(Command::SetClipAngle { timeline_id: tl, clip_id: outer, angle_id: a2 });
    assert!(matches!(m.layers(5.0)[0].content, LayerContent::Media { .. }));
}

/// キーフレームは中 (マルチカメラ) の時刻で読む。外のクリップの速度を変えても、中の同じ時刻の値になる
#[test]
fn inner_keyframes_use_nest_time_and_outer_speed() {
    let mut m = multicam((640, 360));
    let (mc, c1) = (m.mc.clone(), m.inner_clip(0));
    let keys = vec![Keyframe::new(Rational::ZERO, 0.0), Keyframe::new(Rational::integer(100), 100.0)];
    m.apply(Command::SetClipKeyframes { timeline_id: mc.clone(), clip_id: c1.clone(), param: Param::X, keyframes: keys });
    let keys = vec![Keyframe::new(Rational::ZERO, 0.0), Keyframe::new(Rational::integer(100), 2.0)];
    m.apply(Command::SetClipKeyframes { timeline_id: mc, clip_id: c1, param: Param::Exposure, keyframes: keys });
    let x_at = |m: &Mc, t: f64| {
        let ls = m.layers(t);
        let (l, ..) = inner(&ls[0]);
        (l.transform.as_ref().unwrap().x, l.color.as_ref().unwrap().exposure)
    };
    let (x, e) = x_at(&m, 10.0);
    assert!((x - 10.0).abs() < 1e-6 && (e - 0.2).abs() < 1e-6, "{x} {e}");
    // 外のクリップを 2 倍速に: タイムラインの 10 秒 = 中の 20 秒
    let outer = m.ed.project.sequence(&m.tl).unwrap().track(&m.vt).unwrap().clips[0].id.clone();
    let tl = m.tl.clone();
    m.apply(Command::SetClipSpeed { timeline_id: tl, clip_ids: vec![outer], speed: Rational::integer(2), change_pitch: false, ripple: false, keep_duration: false, linked: true });
    let (x, e) = x_at(&m, 10.0);
    assert!((x - 20.0).abs() < 1e-6 && (e - 0.4).abs() < 1e-6, "{x} {e}");
}

/// アングルの切り替えのクロスディゾルブ: 補正のあるアングル (グループとして合成) と補正のないアングル (素材) が重みで重なる。
/// 外のクリップの範囲の外 (トランジションで延ばした所) も、中のクリップの補正のまま
#[test]
fn angle_switch_dissolve_keeps_corrections() {
    let mut m = multicam((640, 360));
    let (mc, c1, tl, vt) = (m.mc.clone(), m.inner_clip(0), m.tl.clone(), m.vt.clone());
    m.apply(Command::SetClipColor { timeline_id: mc, clip_id: c1, color: Some(ColorCorrection { exposure: 1.0, ..Default::default() }) });
    let a2 = m.angles[1].clone();
    m.apply(Command::SwitchAngleAt { timeline_id: tl.clone(), track_id: vt.clone(), at: Rational::integer(20), angle_id: a2 });
    let second = m.ed.project.sequence(&tl).unwrap().track(&vt).unwrap().clips[1].id.clone();
    m.apply(Command::SetClipTransition { timeline_id: tl, clip_id: second, edge: TransitionEdge::In, audio: false, transition: Some(Transition { kind: TransitionKind::CrossDissolve, duration: Rational::integer(2) }) });
    // 20.5 秒: 前 (アングル 1、補正あり、範囲の外へ延ばした所) 0.25 / 後 (アングル 2、素材) 0.75
    let ls = m.layers(20.5);
    assert_eq!(ls.len(), 2, "{ls:?}");
    assert!((ls[0].weight - 0.25).abs() < 1e-3 && (ls[1].weight - 0.75).abs() < 1e-3);
    // 色補正だけなので、中を合成せずに補正を付けた素材 1 枚
    assert!(ls[0].color.is_some());
    assert!(matches!(ls[0].content, LayerContent::Media { time, .. } if (time - 20.5).abs() < 1e-6), "{:?}", ls[0].content);
    assert!(matches!(ls[1].content, LayerContent::Media { time, .. } if (time - 20.5).abs() < 1e-6));
}

/// 中はマルチカメラの解像度の画面で合成する (マルチカメラを開いて見た絵と同じ。外のクリップの拡大の基準はグループと同じ)。
/// 補正のない素材でも、マルチカメラの画面からはみ出すものは中で切れるので中を合成する。はみ出さない素材は素材のまま
/// (拡大 100% はどの段でも素材の 1 画素 = 画面の 1 画素なので、大きさ・位置は同じ)
#[test]
fn angle_is_composed_at_multicam_resolution() {
    // 1280x720 の素材を 640x360 のマルチカメラに: 中では 100% (画面の 2 倍) で切れる
    let m = multicam((1280, 720));
    let ls = m.layers(5.0);
    let (l, w, h) = inner(&ls[0]);
    assert_eq!((w, h), (640, 360));
    assert_eq!(l.transform.as_ref().map(|t| t.scale), Some(2.0));
    assert_eq!(ls[0].transform, None, "マルチカメラとタイムラインは同じ解像度なので外は 100% = 画面いっぱい");
    // 320x180 (はみ出さない): 素材のまま、拡大 100% は画面の半分 (前と同じ)
    let m = multicam((320, 180));
    let l = m.layers(5.0)[0].clone();
    assert!(matches!(l.content, LayerContent::Media { native, .. } if native == 0.5), "{:?}", l.content);
    assert_eq!(l.transform.map(|t| t.scale), Some(0.5));
}

/// 色補正・クロマキーだけのアングルは、外のクリップに補正・変形がなく解像度が同じなら 1 枚に畳む (直接置いたクリップと同じレイヤー)。
/// 外のクリップに変形があるとき・中にエフェクトがあるときは畳まずに中を合成する (エフェクトの画素の大きさ・色補正のウィンドウの位置が
/// 中の画面のものになるように)
#[test]
fn fold_only_when_pixel_identical() {
    let mut m = multicam((640, 360));
    let (mc, c1, tl, vt) = (m.mc.clone(), m.inner_clip(0), m.tl.clone(), m.vt.clone());
    let outer = m.ed.project.sequence(&tl).unwrap().track(&vt).unwrap().clips[0].id.clone();
    let color = ColorCorrection { exposure: 1.0, ..Default::default() };
    m.apply(Command::SetClipColor { timeline_id: mc.clone(), clip_id: c1.clone(), color: Some(color.clone()) });
    let folded = m.layers(5.0)[0].clone();
    assert!(matches!(folded.content, LayerContent::Media { .. }));
    // 同じ補正のクリップをタイムラインに直接置いたときと同じレイヤー
    let media = m.ed.project.media.iter().find(|x| x.path == "a").unwrap().id.clone();
    let c = m.ed.apply(Command::AddClip { timeline_id: tl.clone(), track_id: vt.clone(), source: ClipSource::Media { media_id: media, stream_index: None }, start: Rational::integer(200), source_in: Rational::integer(5), duration: Rational::integer(1), link: None }).unwrap().created[0].clone();
    m.apply(Command::SetClipColor { timeline_id: tl.clone(), clip_id: c, color: Some(color) });
    let direct = m.layers(200.0)[0].clone();
    // 粒子の模様の番号は、タイムラインのフレームの番号 (30 コマ/秒の 5 秒と 200 秒)。ほかは同じ
    let mut direct = direct;
    assert_eq!((folded.grade_ctx.frame, direct.grade_ctx.frame), (150, 6000));
    direct.grade_ctx.frame = folded.grade_ctx.frame;
    assert_eq!(Layer { clip_id: String::new(), ..folded }, Layer { clip_id: String::new(), ..direct });
    // 外のクリップを縮める (ピクチャーインピクチャー): 畳まない
    m.apply(Command::SetClipTransform { timeline_id: tl.clone(), clip_id: outer.clone(), transform: Some(Transform { x: 100.0, y: 0.0, scale: 0.5, rotation_deg: 0.0, opacity: 1.0, aspect_x: 1.0, aspect_y: 1.0 }) });
    let ls = m.layers(5.0);
    let (l, ..) = inner(&ls[0]);
    assert!(l.color.is_some());
    assert_eq!(ls[0].transform.as_ref().map(|t| t.scale), Some(0.5));
    // 外の変形を戻し、中にモザイク (画素の大きさのあるエフェクト): 畳まない
    m.apply(Command::SetClipTransform { timeline_id: tl, clip_id: outer, transform: None });
    m.apply(Command::SetClipEffects { timeline_id: mc, clip_id: c1, effects: vec![VideoEffect::new(EffectKind::Mosaic, 1)] });
    let ls = m.layers(5.0);
    let (l, ..) = inner(&ls[0]);
    assert_eq!(l.fx.len(), 1);
}

/// 外のクリップの外部プラグインは中の素材に掛ける。実体の鍵は素材をそのまま映すときと同じ (中の補正が途中で付いても作り直さない)
#[test]
fn outer_plugins_keep_their_key() {
    let mut m = multicam((640, 360));
    let (mc, c1, tl, vt) = (m.mc.clone(), m.inner_clip(0), m.tl.clone(), m.vt.clone());
    // 画面・コマンドではマルチカメラのクリップに映像のプラグインを付けられないので、データを直接 (前の版のファイルなど)
    let seq = m.ed.project.sequences.iter_mut().find(|s| s.id == tl).unwrap();
    let outer = &mut seq.tracks.iter_mut().find(|t| t.id == vt).unwrap().clips[0];
    outer.video_plugins.push(plugin::PluginEffect::new("ofx:test.blur", "blur"));
    let key = format!("{}#v0", outer.id);
    let keys = |l: &Layer| l.plugins.iter().map(|p| p.key.clone()).collect::<Vec<_>>();
    // 素材のまま
    assert_eq!(keys(&m.layers(5.0)[0]), vec![key.clone()]);
    // 色補正だけ (畳む)
    m.apply(Command::SetClipColor { timeline_id: mc.clone(), clip_id: c1.clone(), color: Some(ColorCorrection { exposure: 1.0, ..Default::default() }) });
    let l = m.layers(5.0)[0].clone();
    assert!(matches!(l.content, LayerContent::Media { .. }));
    assert_eq!(keys(&l), vec![key.clone()]);
    // 中に変形 (中を合成): 中の素材に掛ける
    m.apply(Command::SetClipTransform { timeline_id: mc, clip_id: c1, transform: Some(Transform { x: 10.0, y: 0.0, scale: 1.0, rotation_deg: 0.0, opacity: 1.0, aspect_x: 1.0, aspect_y: 1.0 }) });
    let ls = m.layers(5.0);
    assert!(ls[0].plugins.is_empty());
    let (l, ..) = inner(&ls[0]);
    assert_eq!(keys(l), vec![key]);
}

/// アングルのトラックの中の文字・クロスディゾルブ・プッシュ (中を合成して映す)
#[test]
fn inner_text_and_transitions_show() {
    let mut m = multicam((640, 360));
    let (mc, a1) = (m.mc.clone(), m.angles[0].clone());
    let c1 = m.inner_clip(0);
    // 10 秒で分けて、後ろに 2 秒のクロスディゾルブ
    let right = m.ed.apply(Command::SplitClip { timeline_id: mc.clone(), clip_id: c1, at: Rational::integer(10) }).unwrap().created[0].clone();
    m.apply(Command::SetClipTransition { timeline_id: mc.clone(), clip_id: right.clone(), edge: TransitionEdge::In, audio: false, transition: Some(Transition { kind: TransitionKind::CrossDissolve, duration: Rational::integer(2) }) });
    let ls = m.layers(10.0);
    let LayerContent::Nested { frames, .. } = &ls[0].content else { panic!("{:?}", ls[0].content) };
    let ws: Vec<f32> = frames[0].layers.iter().map(|l| l.weight).collect();
    assert_eq!(ws.len(), 2);
    assert!((ws[0] - 0.5).abs() < 1e-3 && (ws[1] - 0.5).abs() < 1e-3, "{ws:?}");
    // プッシュ: ずれがあるので素材のままにはしない
    m.apply(Command::SetClipTransition { timeline_id: mc.clone(), clip_id: right, edge: TransitionEdge::In, audio: false, transition: Some(Transition { kind: TransitionKind::PushLeft, duration: Rational::integer(2) }) });
    let ls = m.layers(10.5);
    let LayerContent::Nested { frames, .. } = &ls[0].content else { panic!("プッシュのずれが消える: {:?}", ls[0].content) };
    assert!(frames[0].layers.iter().any(|l| l.push != 0.0));
    // 文字のクリップ (アングルのトラックの 50〜55 秒を文字に置き換える)
    let c = m.ed.project.sequence(&mc).unwrap().track(&a1).unwrap().clips.last().unwrap().id.clone();
    let tail = m.ed.apply(Command::SplitClip { timeline_id: mc.clone(), clip_id: c, at: Rational::integer(50) }).unwrap().created[0].clone();
    m.apply(Command::DeleteClip { timeline_id: mc.clone(), clip_id: tail });
    let text = ClipSource::Text { text: "angle".into(), style: TextStyle::default() };
    m.apply(Command::AddClip { timeline_id: mc, track_id: a1, source: text, start: Rational::integer(50), source_in: Rational::ZERO, duration: Rational::integer(5), link: None });
    let ls = m.layers(52.0);
    let (l, ..) = inner(&ls[0]);
    assert!(matches!(l.content, LayerContent::Text { .. }));
}

/// 外のクリップの範囲の外 (切れ目のトランジションで延ばした所) でアングルのクリップがないときは、いちばん近い端のフレームで止め、
/// 中のクリップの補正もその時刻の値
#[test]
fn overhang_holds_edge_frame_with_corrections() {
    let mut m = multicam((640, 360));
    let (mc, c1, tl, vt) = (m.mc.clone(), m.inner_clip(0), m.tl.clone(), m.vt.clone());
    // アングル 1 のクリップを 20 秒で終わらせる
    let tail = m.ed.apply(Command::SplitClip { timeline_id: mc.clone(), clip_id: c1.clone(), at: Rational::integer(20) }).unwrap().created[0].clone();
    m.apply(Command::DeleteClip { timeline_id: mc.clone(), clip_id: tail });
    let keys = vec![Keyframe::new(Rational::ZERO, 0.0), Keyframe::new(Rational::integer(100), 100.0)];
    m.apply(Command::SetClipKeyframes { timeline_id: mc, clip_id: c1, param: keyframe::Param::X, keyframes: keys });
    let a2 = m.angles[1].clone();
    m.apply(Command::SwitchAngleAt { timeline_id: tl.clone(), track_id: vt.clone(), at: Rational::integer(20), angle_id: a2 });
    let second = m.ed.project.sequence(&tl).unwrap().track(&vt).unwrap().clips[1].id.clone();
    m.apply(Command::SetClipTransition { timeline_id: tl, clip_id: second, edge: TransitionEdge::In, audio: false, transition: Some(Transition { kind: TransitionKind::CrossDissolve, duration: Rational::integer(2) }) });
    let ls = m.layers(20.5);
    assert_eq!(ls.len(), 2, "{ls:?}");
    let (l, ..) = inner(&ls[0]);
    // 最後のフレーム (20 秒 - 1/30 秒) で止める
    let last = 20.0 - 1.0 / 30.0;
    assert!(matches!(l.content, LayerContent::Media { time, .. } if (time - last).abs() < 1e-6), "{:?}", l.content);
    assert!((l.transform.as_ref().unwrap().x - last).abs() < 1e-6);
}

/// 映像が何本もあるファイルの 2 本目 (大きさが違う) をアングルに: 2 本目の映像トラックの大きさで、はみ出すかを決める
#[test]
fn other_video_stream_angle_uses_its_size() {
    let mut ed = Editor::new(Project::new("t", settings()));
    let mut two = info(640, 360);
    let v = two.video.clone().unwrap();
    two.video_tracks = vec![v.clone(), VideoInfo { stream_index: 2, width: 1280, height: 720, ..v }];
    let m = ed.apply(Command::AddMedia { path: "ts".into(), info: Some(two), proxy: None, fingerprint: None }).unwrap().created[0].clone();
    let na = NewAngle { media_id: m.clone(), name: None, offset: Rational::ZERO, vr: None };
    let mc = ed.apply(Command::CreateMulticam { name: "mc".into(), angles: vec![na], settings: Some(settings()) }).unwrap().created[0].clone();
    let o = ed.apply(Command::CreateMulticamTimeline { name: "e".into(), multicam_id: mc.clone(), audio_mode: MulticamAudioMode::FollowVideo }).unwrap();
    let tl = o.created[0].clone();
    let angle = ed.project.sequence(&mc).unwrap().angles()[0].id.clone();
    // アングルのクリップを 2 本目の映像トラックに
    let seq = ed.project.sequences.iter_mut().find(|s| s.id == mc).unwrap();
    let c = &mut seq.tracks.iter_mut().find(|t| t.id == angle).unwrap().clips[0];
    c.source = ClipSource::Media { media_id: m.clone(), stream_index: Some(2) };
    let f = TimelineView::new(&ed.project, &tl).unwrap().frame_at(5.0);
    let (l, ..) = inner(&f[0].layers[0]);
    assert!(matches!(&l.content, LayerContent::Media { media_id, .. } if split_video_key(media_id) == (m.as_str(), Some(2))), "{:?}", l.content);
    assert_eq!(l.transform.as_ref().map(|t| t.scale), Some(2.0));
}

/// マルチカメラの解像度を変えて配置を合わせると、外のマルチカメラのクリップの拡大もグループと同じく直し、見た目の大きさが変わらない
#[test]
fn resizing_multicam_keeps_outer_size() {
    let mut m = multicam((640, 360));
    let (mc, tl, vt) = (m.mc.clone(), m.tl.clone(), m.vt.clone());
    let mut st = m.ed.project.sequence(&mc).unwrap().settings.clone();
    (st.width, st.height) = (1280, 720);
    m.apply(Command::SetTimelineSettings { timeline_id: mc, settings: st, adjust: Some(command::LayoutAdjust::Fit) });
    let ls = m.layers(5.0);
    let (l, w, h) = inner(&ls[0]);
    // 中の素材は拡大 2 倍 (= 1280x720 の画面に収めた大きさ)、外は 1280x720 の画面を拡大 0.5 (x 100% の 2 倍 = 画面に収めた大きさ)。
    // どちらも画面いっぱいで、解像度を変える前と同じ見た目
    assert_eq!((w, h), (1280, 720));
    assert_eq!(l.transform.as_ref().map(|t| t.scale), Some(1.0));
    let tf = ls[0].transform.clone().unwrap();
    assert!((tf.scale - 1.0).abs() < 1e-9, "{tf:?}");
    let outer = m.ed.project.sequence(&tl).unwrap().track(&vt).unwrap().clips[0].transform.clone().unwrap();
    assert!((outer.scale - 0.5).abs() < 1e-9, "{outer:?}");
}

/// 書き出しの前の「手ブレ補正の解析がまだ」の一覧に、外のクリップが選んでいるアングルの中のクリップも入る
#[test]
fn missing_stabilize_includes_angle_clips() {
    let mut m = multicam((640, 360));
    let (mc, c1, tl) = (m.mc.clone(), m.inner_clip(0), m.tl.clone());
    assert!(lemonteavideo_render::stabilize::missing(&m.ed.project, &tl).is_empty());
    m.apply(Command::SetClipStabilize { timeline_id: mc, clip_id: c1, stabilize: Some(Stabilize::default()) });
    let miss = lemonteavideo_render::stabilize::missing(&m.ed.project, &tl);
    assert_eq!(miss.len(), 1, "{miss:?}");
}

/// A89: 普通のグループを「マルチカメラとして使う」と、中のクリップの変形のキーフレーム・色補正が効く (音量と同じく)
#[test]
fn group_used_as_multicam_keeps_inner_keyframes() {
    let mut ed = Editor::new(Project::new("t", settings()));
    let media = ed.apply(Command::AddMedia { path: "a".into(), info: Some(info(640, 360)), proxy: None, fingerprint: None }).unwrap().created[0].clone();
    let tl = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: Some(settings()) }).unwrap().created[0].clone();
    let vt = ed.apply(Command::AddTrack { timeline_id: tl.clone(), kind: TrackKind::Video, name: "V1".into() }).unwrap().created[0].clone();
    let src = ClipSource::Media { media_id: media, stream_index: None };
    let c = ed.apply(Command::AddClip { timeline_id: tl.clone(), track_id: vt.clone(), source: src, start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::integer(10), link: None }).unwrap().created[0].clone();
    let o = ed.apply(Command::GroupClips { timeline_id: tl.clone(), clip_ids: vec![c.clone()], name: "g".into() }).unwrap();
    let (group, gclip) = (o.created[0].clone(), o.created[1].clone());
    let inner_id = ed.project.sequence(&group).unwrap().tracks.iter().find(|t| t.kind == TrackKind::Video).unwrap().clips[0].id.clone();
    let keys = vec![Keyframe::new(Rational::ZERO, 0.0), Keyframe::new(Rational::integer(10), 100.0)];
    ed.apply(Command::SetClipKeyframes { timeline_id: group.clone(), clip_id: inner_id.clone(), param: Param::X, keyframes: keys }).unwrap();
    ed.apply(Command::SetClipColor { timeline_id: group, clip_id: inner_id, color: Some(ColorCorrection { exposure: -1.0, ..Default::default() }) }).unwrap();
    ed.apply(Command::SetClipMulticam { timeline_id: tl.clone(), clip_id: gclip, multicam: true }).unwrap();
    let f = TimelineView::new(&ed.project, &tl).unwrap().frame_at(5.0);
    let (l, ..) = inner(&f[0].layers[0]);
    assert!((l.transform.as_ref().unwrap().x - 50.0).abs() < 1e-6);
    assert!((l.color.as_ref().unwrap().exposure + 1.0).abs() < 1e-9);
}

/// 差の統計: (最大, 平均)
fn diff(a: &[u8], b: &[u8]) -> (u8, f64) {
    assert_eq!(a.len(), b.len());
    let max = a.iter().zip(b).map(|(x, y)| x.abs_diff(*y)).max().unwrap_or(0);
    (max, a.iter().zip(b).map(|(x, y)| x.abs_diff(*y) as f64).sum::<f64>() / a.len() as f64)
}

/// 合成した絵 (CPU と GPU): 中のクリップの色補正・変形・エフェクトがアングルの絵に出て、同じ補正の素材のクリップを
/// タイムラインに直接置いた絵と同じになる。GPU の合成も CPU と同じ絵 (GPU がない・テストの素材がない環境では飛ばす)
#[test]
fn corrected_angle_renders_like_direct_clip_cpu_and_gpu() {
    use lemonteavideo_render::compose::Compositor;
    use lemonteavideo_render::gpu::{Gpu, GpuCompositor};
    let Some(p) = lemonteavideo_core::testsupport::testmedia("Proxies/cam1_Proxy.mov") else { return };
    let resolve = move |_: &str| Some(p.clone());
    let (w, h) = (640, 360);
    let t = 2.0;
    let mut m = multicam((640, 360));
    let render = |ed: &Editor, seq: &str| {
        let frames = TimelineView::new(&ed.project, seq).unwrap().frame_at(t);
        let mut cpu = Compositor::new(w, h, 640, false, Box::new(resolve.clone()));
        let mut a = Vec::new();
        cpu.render_rgba(&frames, &mut a).unwrap();
        (frames, a)
    };
    let (_, plain) = render(&m.ed, &m.tl);
    // 中のクリップの補正
    let (mc, c1) = (m.mc.clone(), m.inner_clip(0));
    let color = ColorCorrection { exposure: 0.7, saturation: -40.0, ..Default::default() };
    let tf = Transform { x: 40.0, y: -15.0, scale: 0.8, rotation_deg: 5.0, opacity: 1.0, aspect_x: 1.0, aspect_y: 1.0 };
    let fx = vec![VideoEffect::new(EffectKind::Mosaic, 1)];
    m.apply(Command::SetClipColor { timeline_id: mc.clone(), clip_id: c1.clone(), color: Some(color.clone()) });
    m.apply(Command::SetClipTransform { timeline_id: mc.clone(), clip_id: c1.clone(), transform: Some(tf.clone()) });
    m.apply(Command::SetClipEffects { timeline_id: mc, clip_id: c1, effects: fx.clone() });
    let (frames, corrected) = render(&m.ed, &m.tl);
    assert!(diff(&plain, &corrected).1 > 5.0, "補正が絵に出ていない");
    // 同じ素材・同じ補正のクリップをタイムラインに直接置いた絵
    let media = m.ed.project.media.iter().find(|x| x.path == "a").unwrap().id.clone();
    let direct = m.ed.apply(Command::CreateTimeline { name: "d".into(), settings: Some(settings()) }).unwrap().created[0].clone();
    let vt = m.ed.apply(Command::AddTrack { timeline_id: direct.clone(), kind: TrackKind::Video, name: "V1".into() }).unwrap().created[0].clone();
    let c = m.ed.apply(Command::AddClip { timeline_id: direct.clone(), track_id: vt, source: ClipSource::Media { media_id: media, stream_index: None }, start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::integer(10), link: None }).unwrap().created[0].clone();
    m.apply(Command::SetClipColor { timeline_id: direct.clone(), clip_id: c.clone(), color: Some(color) });
    m.apply(Command::SetClipTransform { timeline_id: direct.clone(), clip_id: c.clone(), transform: Some(tf) });
    m.apply(Command::SetClipEffects { timeline_id: direct.clone(), clip_id: c, effects: fx });
    let (direct_frames, reference) = render(&m.ed, &direct);
    let (max, mean) = diff(&corrected, &reference);
    eprintln!("アングル (CPU) と直接置いたクリップ: max {max} mean {mean:.4}");
    assert!(mean < 0.5, "max {max} mean {mean}");
    // GPU
    let g = match Gpu::headless() {
        Ok(g) => g,
        Err(e) => {
            eprintln!("GPU がないので飛ばす: {e:#}");
            return;
        }
    };
    for ext in if g.supports_float32() { vec![false, true] } else { vec![false] } {
        let mut gc = GpuCompositor::new(g.clone(), w, h, 640, false, Box::new(resolve.clone())).unwrap().with_extended(ext).unwrap();
        let (mut b, mut d) = (Vec::new(), Vec::new());
        gc.render_rgba(&frames, &mut b).unwrap();
        gc.render_rgba(&direct_frames, &mut d).unwrap();
        // GPU でも、直接置いたクリップと同じ絵
        let (max, mean) = diff(&b, &d);
        eprintln!("アングル (GPU、色拡張 {ext}) と直接置いたクリップ: max {max} mean {mean:.4}");
        assert!(mean < 0.5, "色拡張 {ext}: max {max} mean {mean}");
        // CPU との差は動画の色差の補間の違いだけ (`gpu::tests::matches_cpu_video_420` と同じ許容)
        let (max, mean) = diff(&corrected, &b);
        eprintln!("アングル CPU と GPU (色拡張 {ext}): max {max} mean {mean:.4}");
        assert!(mean < 2.0, "色拡張 {ext}: max {max} mean {mean}");
        assert!(diff(&plain, &b).1 > 5.0);
    }
}

/// 合成した絵: マルチカメラの画面からはみ出す素材 (中で切れる) に中の変形・色補正を付けたアングルを、同じ解像度のタイムラインで
/// 映すと、マルチカメラを開いて見た絵と同じ (CPU。GPU があれば GPU でも)
#[test]
fn angle_matches_multicam_view_cpu_and_gpu() {
    use lemonteavideo_render::compose::Compositor;
    use lemonteavideo_render::gpu::{Gpu, GpuCompositor};
    let Some(p) = lemonteavideo_core::testsupport::testmedia("Proxies/cam1_Proxy.mov") else { return };
    let resolve = move |_: &str| Some(p.clone());
    let (w, h) = (640, 360);
    // 1280x720 の素材 (100% で画面の 2 倍) を少し縮めて回し、色補正
    let mut m = multicam((1280, 720));
    let (mc, c1) = (m.mc.clone(), m.inner_clip(0));
    m.apply(Command::SetClipTransform { timeline_id: mc.clone(), clip_id: c1.clone(), transform: Some(Transform { x: 30.0, y: 10.0, scale: 0.7, rotation_deg: 8.0, opacity: 1.0, aspect_x: 1.0, aspect_y: 1.0 }) });
    m.apply(Command::SetClipColor { timeline_id: mc.clone(), clip_id: c1, color: Some(ColorCorrection { exposure: 0.5, saturation: -30.0, ..Default::default() }) });
    let outer = TimelineView::new(&m.ed.project, &m.tl).unwrap().frame_at(2.0);
    // マルチカメラを開いて見た絵 (アングル 1 だけ)
    let view: Vec<_> = TimelineView::new(&m.ed.project, &mc).unwrap().frame_at(2.0).into_iter().filter(|f| f.track_id == m.angles[0]).collect();
    let mut cpu = Compositor::new(w, h, 640, false, Box::new(resolve.clone()));
    let (mut a, mut b) = (Vec::new(), Vec::new());
    cpu.render_rgba(&outer, &mut a).unwrap();
    cpu.render_rgba(&view, &mut b).unwrap();
    let (max, mean) = diff(&a, &b);
    eprintln!("外のタイムラインとマルチカメラの絵 (CPU): max {max} mean {mean:.4}");
    assert!(mean < 0.5, "max {max} mean {mean}");
    let Ok(g) = Gpu::headless() else { return };
    let mut gc = GpuCompositor::new(g, w, h, 640, false, Box::new(resolve)).unwrap();
    let (mut c, mut d) = (Vec::new(), Vec::new());
    gc.render_rgba(&outer, &mut c).unwrap();
    gc.render_rgba(&view, &mut d).unwrap();
    let (max, mean) = diff(&c, &d);
    eprintln!("外のタイムラインとマルチカメラの絵 (GPU): max {max} mean {mean:.4}");
    assert!(mean < 0.5, "max {max} mean {mean}");
}
