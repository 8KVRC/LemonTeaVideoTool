//! 音声のクリップのパン（定位）: 振り分けのゲイン・コマンド・キーフレーム・保存形式

use lemonteavideo_core::keyframe::Param;
use lemonteavideo_core::*;

fn k(t: i64, v: f64) -> Keyframe {
    Keyframe::new(Rational::integer(t), v)
}

/// チャンネルの名前からゲインを引く
fn g(layout: AudioLayout, pan: Pan, name: &str) -> f64 {
    let i = layout.channel_names().iter().position(|n| *n == name).unwrap();
    pan.gains(layout)[i]
}

/// 振り分け: 2 乗の和が 1 (等パワー)・LFE には送らない・近い 2 つのスピーカー・中心は全部に広げる・C を使わない
#[test]
fn gains() {
    let h = std::f64::consts::FRAC_1_SQRT_2;
    let near = |a: f64, b: f64| (a - b).abs() < 1e-9;
    for layout in AudioLayout::ALL {
        for (x, y) in [(0.0, 100.0), (-100.0, 100.0), (37.0, -12.0), (0.0, 0.0), (100.0, -100.0), (-60.0, 0.0)] {
            for center in [true, false] {
                let v = Pan { x, y, center }.gains(layout);
                assert_eq!(v.len(), layout.channels());
                assert!(near(v.iter().map(|a| a * a).sum::<f64>(), 1.0), "{layout:?} {x} {y}");
                assert!(v.iter().all(|a| *a >= 0.0));
                for (n, a) in layout.channel_names().iter().zip(&v) {
                    if *n == "LFE" || (*n == "C" && !center && layout != AudioLayout::Mono) {
                        assert_eq!(*a, 0.0, "{layout:?} {n}");
                    }
                }
            }
        }
    }
    let p = |x: f64, y: f64| Pan { x, y, center: true };
    // ステレオ: 左右だけ。前後は使わない
    assert!(near(g(AudioLayout::Stereo, p(0.0, 100.0), "L"), h));
    assert!(near(g(AudioLayout::Stereo, p(0.0, -100.0), "L"), h));
    assert!(near(g(AudioLayout::Stereo, p(-100.0, 0.0), "L"), 1.0));
    assert!(near(g(AudioLayout::Stereo, p(100.0, 0.0), "R"), 1.0));
    // 3.0: 前の中央は C、C を使わなければ L・R
    assert!(near(g(AudioLayout::L3_0, p(0.0, 100.0), "C"), 1.0));
    assert!(near(g(AudioLayout::L3_0, Pan { center: false, ..p(0.0, 100.0) }, "L"), h));
    // 5.1: 前の中央は C、左の前の角は L と Lb の間で L に近い、真後ろは Lb・Rb、真横は L と Lb の間
    let l = AudioLayout::L5_1;
    assert!(near(g(l, Pan::default(), "C"), 1.0));
    let corner = p(-100.0, 100.0);
    assert!(g(l, corner, "L") > g(l, corner, "Lb") && g(l, corner, "Lb") > 0.0 && g(l, corner, "C") == 0.0 && g(l, corner, "R") == 0.0);
    assert!(near(g(l, p(0.0, -100.0), "Lb"), h) && near(g(l, p(0.0, -100.0), "Rb"), h));
    let side = p(-100.0, 0.0);
    assert!(g(l, side, "Lb") > g(l, side, "L") && g(l, side, "L") > 0.0);
    // 中心は全部 (LFE を除く) に等しく
    let e = 1.0 / 5f64.sqrt();
    for n in ["L", "R", "C", "Lb", "Rb"] {
        assert!(near(g(l, p(0.0, 0.0), n), e), "{n}");
    }
    // 7.1: 真横は横のスピーカー (Ls) だけ
    assert!(near(g(AudioLayout::L7_1, p(-100.0, 0.0), "Ls"), 1.0));
    // モノラル: 効かない
    assert_eq!(p(-100.0, 0.0).gains(AudioLayout::Mono), vec![1.0]);
    // 図の出し分け
    assert!(!AudioLayout::Stereo.is_surround() && !AudioLayout::L3_0.is_surround());
    assert!(AudioLayout::Quad.is_surround() && AudioLayout::L5_1.is_surround() && AudioLayout::L7_1.is_surround());
    assert!(AudioLayout::L5_1.has_center() && !AudioLayout::Quad.has_center() && !AudioLayout::Mono.has_center());
}

struct T {
    ed: Editor,
    s: String,
    a: String,
    v: String,
}

/// 音声トラックの素材のクリップ (10 秒から 10 秒、素材の 5 秒から) と、映像トラックの文字のクリップ
fn setup() -> T {
    let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
    let s = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: None }).unwrap().created[0].clone();
    let at = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Audio, name: "A1".into() }).unwrap().created[0].clone();
    let vt = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Video, name: "V1".into() }).unwrap().created[0].clone();
    let info = MediaInfo { video_tracks: Vec::new(), duration: Rational::integer(60), video: None, audio: vec![AudioInfo { stream_index: 0, codec: "pcm_s16le".into(), channels: 1, sample_rate: 48000, title: None }] };
    let m = ed.apply(Command::AddMedia { path: "m.wav".into(), info: Some(info), proxy: None, fingerprint: None }).unwrap().created[0].clone();
    let a = ed.apply(Command::AddClip { timeline_id: s.clone(), track_id: at, source: ClipSource::Media { media_id: m, stream_index: None }, start: Rational::integer(10), source_in: Rational::integer(5), duration: Rational::integer(10), link: None }).unwrap().created[0].clone();
    let text = ClipSource::Text { text: "a".into(), style: TextStyle::default() };
    let v = ed.apply(Command::AddClip { timeline_id: s.clone(), track_id: vt, source: text, start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::integer(10), link: None }).unwrap().created[0].clone();
    T { ed, s, a, v }
}

fn clip(t: &T, id: &str) -> Clip {
    let s = t.ed.project.sequence(&t.s).unwrap();
    let (ti, ci) = s.find_clip(id).unwrap();
    s.tracks[ti].clips[ci].clone()
}

fn set_pan(t: &mut T, id: &str, pan: Option<Pan>) -> Result<(), String> {
    t.ed.apply(Command::SetClipPan { timeline_id: t.s.clone(), clip_ids: vec![id.into()], pan }).map(|_| ()).map_err(|e| e.to_string())
}

fn keys(t: &mut T, p: Param, keyframes: Vec<Keyframe>) -> Result<(), String> {
    let (timeline_id, clip_id) = (t.s.clone(), t.a.clone());
    t.ed.apply(Command::SetClipKeyframes { timeline_id, clip_id, param: p, keyframes }).map(|_| ()).map_err(|e| e.to_string())
}

/// 付ける・外す・範囲・音声トラックの素材のクリップだけ・保存の形
#[test]
fn set_clip_pan() {
    let mut t = setup();
    let a = t.a.clone();
    assert_eq!(clip(&t, &a).pan, None);
    assert!(set_pan(&mut t, &a, Some(Pan { x: 101.0, ..Default::default() })).unwrap_err().contains("-100〜100"));
    let v = t.v.clone();
    assert!(set_pan(&mut t, &v, Some(Pan::default())).unwrap_err().contains("音声トラックの素材のクリップ"));
    set_pan(&mut t, &a, Some(Pan { x: -40.0, y: 20.0, center: false })).unwrap();
    assert_eq!(clip(&t, &a).pan, Some(Pan { x: -40.0, y: 20.0, center: false }));
    // 保存の形: C を使う (既定) なら center は書かない。パンがなければ pan を書かない
    let json = serde_json::to_value(clip(&t, &a)).unwrap();
    assert_eq!(json["pan"], serde_json::json!({ "x": -40.0, "y": 20.0, "center": false }));
    let back: Clip = serde_json::from_value(json).unwrap();
    assert_eq!(back.pan, clip(&t, &a).pan);
    set_pan(&mut t, &a, Some(Pan::default())).unwrap();
    assert_eq!(serde_json::to_value(clip(&t, &a)).unwrap()["pan"], serde_json::json!({ "x": 0.0, "y": 100.0 }));
    let read: Pan = serde_json::from_value(serde_json::json!({ "x": 30.0 })).unwrap();
    assert_eq!(read, Pan { x: 30.0, y: 100.0, center: true });
    set_pan(&mut t, &a, None).unwrap();
    assert!(serde_json::to_value(clip(&t, &a)).unwrap().get("pan").is_none());
    // 元に戻す
    t.ed.undo();
    assert_eq!(clip(&t, &a).pan, Some(Pan::default()));
}

/// キーフレーム: 編集拡張のときだけ・打つとパンが付く・時刻の値・値の書き込み・外すとキーフレームも外れる
#[test]
fn pan_keyframes() {
    let mut t = setup();
    let a = t.a.clone();
    assert!(keys(&mut t, Param::PanX, vec![k(5, -100.0), k(15, 100.0)]).unwrap_err().contains("編集拡張"));
    let on = SequenceSettings { edit_extended: true, ..t.ed.project.sequence(&t.s).unwrap().settings.clone() };
    t.ed.apply(Command::SetTimelineSettings { timeline_id: t.s.clone(), settings: on, adjust: None }).unwrap();
    // 映像のクリップには打てない
    let (s, v) = (t.s.clone(), t.v.clone());
    assert!(t.ed.apply(Command::SetClipKeyframes { timeline_id: s, clip_id: v, param: Param::PanY, keyframes: vec![k(0, 0.0)] }).is_err());
    assert!(keys(&mut t, Param::PanX, vec![k(5, -101.0)]).is_err());
    keys(&mut t, Param::PanX, vec![k(5, -100.0), k(15, 100.0)]).unwrap();
    let c = clip(&t, &a);
    assert_eq!(c.pan, Some(Pan::default()), "キーフレームを打つとパンが付く");
    assert!(c.pan_ramps());
    assert_eq!(c.pan_at(10.0).unwrap().x, 0.0);
    assert_eq!(c.pan_at(5.0).unwrap().x, -100.0);
    assert_eq!(c.pan_at(10.0).unwrap().y, 100.0);
    assert!(t.ed.project.keyframe_users(&t.s).contains(&a), "編集拡張をオフにできてしまう");
    // 値の書き込み: キーフレームのある左右はキーフレーム、ない前後は固定の値
    let (s, id) = (t.s.clone(), a.clone());
    t.ed.apply(Command::SetClipValues { timeline_id: s, clip_id: id, at: Rational::integer(15), values: vec![(Param::PanX, 50.0), (Param::PanY, -30.0)] }).unwrap();
    let c = clip(&t, &a);
    assert_eq!(c.keyframes[&Param::PanX].len(), 3);
    assert_eq!(c.pan.unwrap().y, -30.0);
    assert!(!c.is_animated(Param::PanY));
    // 名前・表示
    assert_eq!(Param::from_key("pan_x"), Some(Param::PanX));
    assert_eq!(Param::from_key("pan_y"), Some(Param::PanY));
    assert_eq!(Param::PanX.format(-30.0), "左 30");
    assert_eq!(Param::PanX.format(0.0), "中央");
    assert_eq!(Param::PanY.format(-100.0), "後ろ 100");
    // 外すとキーフレームも外れる
    set_pan(&mut t, &a, None).unwrap();
    let c = clip(&t, &a);
    assert_eq!(c.pan, None);
    assert!(c.keyframes.keys().all(|p| !p.is_pan()));
}
