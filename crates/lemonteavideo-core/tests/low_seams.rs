//! 全体のかみ合わせの調査 (docs/INTEGRATION_AUDIT.md) の「低」の、core の食い違いの試験。番号 (A76 など) は調査の番号

use lemonteavideo_core::command::{Command, Editor, FreezePlacement, PastedClip};
use lemonteavideo_core::keyframe::Param;
use lemonteavideo_core::*;

fn r(n: i64) -> Rational {
    Rational::integer(n)
}

struct T {
    ed: Editor,
    m: String,
}

fn info() -> MediaInfo {
    MediaInfo {
        video_tracks: Vec::new(),
        duration: r(100),
        video: Some(VideoInfo { stream_index: 0, audio_streams: Vec::new(), codec: "hevc".into(), width: 640, height: 360, frame_rate: r(30), pix_fmt: "yuv420p".into(), vfr_suspected: false, alpha: None, still: false, color_space: None, scan: None, sample_aspect: None, hdr: None, vr: Default::default(), turn: Default::default(), fill: None }),
        audio: vec![AudioInfo { stream_index: 1, codec: "aac".into(), channels: 2, sample_rate: 48000, title: None }],
    }
}

fn setup() -> T {
    let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
    let m = ed.apply(Command::AddMedia { path: "x.mov".into(), info: Some(info()), proxy: None, fingerprint: None }).unwrap().created[0].clone();
    T { ed, m }
}

impl T {
    /// タイムラインと、映像・音声のトラック
    fn timeline(&mut self, ext: bool) -> (String, String, String) {
        let st = SequenceSettings { width: 640, height: 360, frame_rate: r(30), edit_extended: ext, color_extended: ext, ..Default::default() };
        let s = self.ed.apply(Command::CreateTimeline { name: "tl".into(), settings: Some(st) }).unwrap().created[0].clone();
        let v = self.ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Video, name: "V1".into() }).unwrap().created[0].clone();
        let a = self.ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Audio, name: "A1".into() }).unwrap().created[0].clone();
        (s, v, a)
    }
    fn clip(&mut self, s: &str, track: &str, start: i64, dur: i64) -> String {
        let src = ClipSource::Media { media_id: self.m.clone(), stream_index: None };
        self.ed.apply(Command::AddClip { timeline_id: s.into(), track_id: track.into(), source: src, start: r(start), source_in: r(start), duration: r(dur), link: None }).unwrap().created[0].clone()
    }
    fn get(&self, s: &str, id: &str) -> Clip {
        let s = self.ed.project.sequence(s).unwrap();
        let (ti, ci) = s.find_clip(id).unwrap();
        s.tracks[ti].clips[ci].clone()
    }
    fn settings(&self, s: &str) -> SequenceSettings {
        self.ed.project.sequence(s).unwrap().settings.clone()
    }
}

/// A76: 複数のコマンドを 1 回の Undo にまとめ、同じ鍵が続けばドラッグ中も 1 つにする。失敗したら何も変えない
#[test]
fn a76_batch_merged_is_one_undo() {
    let mut t = setup();
    let (s, v, _) = t.timeline(true);
    let c = t.clip(&s, &v, 0, 10);
    let before = t.get(&s, &c);
    let shape = |sat: f64| Command::SetClipColor { timeline_id: s.clone(), clip_id: c.clone(), color: Some(ColorCorrection { saturation: sat, ..Default::default() }) };
    let value = |x: f64| Command::SetClipValues { timeline_id: s.clone(), clip_id: c.clone(), at: r(0), values: vec![(Param::Exposure, x)] };
    t.ed.apply_batch_merged(vec![shape(10.0), value(0.5)], "grade:c").unwrap();
    // ドラッグの続き (同じ鍵) は同じ Undo
    t.ed.apply_batch_merged(vec![shape(20.0), value(1.0)], "grade:c").unwrap();
    let after = t.get(&s, &c);
    assert_eq!(after.color.as_ref().unwrap().saturation, 20.0);
    assert_eq!(after.color.as_ref().unwrap().exposure, 1.0);
    // 1 回の Undo で形も値も戻る
    assert!(t.ed.undo());
    assert_eq!(t.get(&s, &c).color, before.color);
    // 後ろが失敗したら前も入れない
    let bad = Command::SetClipValues { timeline_id: s.clone(), clip_id: "ない".into(), at: r(0), values: vec![(Param::Exposure, 1.0)] };
    assert!(t.ed.apply_batch_merged(vec![shape(30.0), bad], "grade:c").is_err());
    assert_eq!(t.get(&s, &c).color, before.color);
}

/// A77・A88: 色拡張・編集拡張がオフのタイムラインに、色補正・キーフレームのあるクリップを貼ると、その拡張をオンにする
/// (オフのままだと、効くのに見えず・変えられない)。どちらもないクリップなら変えない
#[test]
fn a77_a88_paste_turns_extensions_on() {
    let mut t = setup();
    let (sa, va, _) = t.timeline(true);
    let (sb, _, _) = t.timeline(false);
    let c = t.clip(&sa, &va, 0, 10);
    let plain = t.get(&sa, &c);
    let paste = |clip: Clip| Command::PasteClips { timeline_id: sb.clone(), at: r(0), clips: vec![PastedClip { kind: TrackKind::Video, track: 0, clip, color_group: None }] };
    t.ed.apply(paste(plain)).unwrap();
    assert!(!t.settings(&sb).edit_extended && !t.settings(&sb).color_extended, "何もないクリップでは変えない");

    t.ed.apply(Command::SetClipKeyframes { timeline_id: sa.clone(), clip_id: c.clone(), param: Param::Opacity, keyframes: vec![Keyframe::new(r(0), 0.0), Keyframe::new(r(5), 1.0)] }).unwrap();
    t.ed.apply(paste(t.get(&sa, &c))).unwrap();
    assert!(t.settings(&sb).edit_extended, "キーフレームのあるクリップを貼ったら編集拡張をオン");
    assert!(!t.settings(&sb).color_extended);
    // 元に戻すと設定も戻る (1 つの操作)
    t.ed.undo();
    assert!(!t.settings(&sb).edit_extended);

    t.ed.apply(Command::SetClipColor { timeline_id: sa.clone(), clip_id: c.clone(), color: Some(ColorCorrection { saturation: 20.0, ..Default::default() }) }).unwrap();
    t.ed.apply(paste(t.get(&sa, &c))).unwrap();
    assert!(t.settings(&sb).color_extended && t.settings(&sb).edit_extended);
    // オンになったので、貼ったものを画面と同じコマンドで変えられる
    let pasted = t.ed.project.sequence(&sb).unwrap().tracks.iter().flat_map(|tr| tr.clips.iter()).find(|x| x.color.is_some()).unwrap().id.clone();
    t.ed.apply(Command::SetClipColor { timeline_id: sb.clone(), clip_id: pasted.clone(), color: None }).unwrap();
    t.ed.apply(Command::SetClipKeyframes { timeline_id: sb.clone(), clip_id: pasted, param: Param::Opacity, keyframes: vec![] }).unwrap();
}

/// A78: 静止画を間に入れると、トラックのエフェクトのキーフレーム (タイムラインの時刻) も後ろへずらす (マーカーと同じ)
#[test]
fn a78_insert_freeze_shifts_track_plugin_keyframes() {
    let mut t = setup();
    let (s, v, a) = t.timeline(true);
    let c = t.clip(&s, &v, 0, 20);
    let mut fx = PluginEffect::new("clap:test", "EQ");
    fx.keyframes.insert("0".into(), vec![Keyframe::new(r(3), 0.0), Keyframe::new(r(10), 1.0)]);
    t.ed.apply(Command::SetTrackPlugins { timeline_id: s.clone(), track_id: a.clone(), effects: vec![fx] }).unwrap();
    t.ed.apply(Command::InsertFreezeFrame { timeline_id: s.clone(), clip_id: c, at: r(5), duration: r(2), placement: FreezePlacement::Insert }).unwrap();
    let tr = t.ed.project.sequence(&s).unwrap().track(&a).unwrap().clone();
    let times: Vec<Rational> = tr.audio_plugins[0].keyframes["0"].iter().map(|k| k.time).collect();
    assert_eq!(times, vec![r(3), r(12)], "挿入した位置より前はそのまま、後ろは 2 秒ずれる");
}

/// A66: 画面の値の範囲とコマンドの範囲は同じ定数 (端の値を受け付け、外は断る)
#[test]
fn a66_loudness_ranges_match_command() {
    let mut t = setup();
    let (s, _, _) = t.timeline(false);
    let set = |t: &mut T, target: f64, peak: f64| {
        let mut st = t.settings(&s);
        st.loudness.target_lufs = Some(target);
        st.loudness.peak_db = Some(peak);
        t.ed.apply(Command::SetTimelineSettings { timeline_id: s.clone(), settings: st, adjust: None })
    };
    assert!(set(&mut t, *TARGET_LUFS_RANGE.start(), *PEAK_DB_RANGE.start()).is_ok());
    assert!(set(&mut t, *TARGET_LUFS_RANGE.end(), *PEAK_DB_RANGE.end()).is_ok());
    assert!(set(&mut t, TARGET_LUFS_RANGE.start() - 1.0, -1.0).is_err());
    assert!(set(&mut t, -14.0, PEAK_DB_RANGE.start() - 1.0).is_err());
}

/// A95: トラックの知らない項目 (新しい版で足したもの) も消さずに書き戻す
#[test]
fn a95_track_keeps_unknown_fields() {
    let mut t = setup();
    let (s, v, _) = t.timeline(false);
    let mut j = serde_json::to_value(&t.ed.project).unwrap();
    let tr = j["timelines"].as_array_mut().unwrap().iter_mut().find(|x| x["id"] == s.as_str()).unwrap()["tracks"].as_array_mut().unwrap().iter_mut().find(|x| x["id"] == v.as_str()).unwrap();
    tr["future_field"] = serde_json::json!({"a": 1});
    let p: Project = serde_json::from_value(j).unwrap();
    let back = serde_json::to_value(&p).unwrap();
    let tr = back["timelines"].as_array().unwrap().iter().find(|x| x["id"] == s.as_str()).unwrap()["tracks"].as_array().unwrap().iter().find(|x| x["id"] == v.as_str()).unwrap().clone();
    assert_eq!(tr["future_field"], serde_json::json!({"a": 1}));
}

/// A95: 知らないエフェクトの種類・キーフレームの名前・合成モード・トランジション・トラックの種類・設定の値があっても開け、
/// 保存すると元の場所に戻る (編集したところは編集のまま)
#[test]
fn a95_unknown_values_open_and_survive() {
    use serde_json::json;
    let mut t = setup();
    let (s, v, _) = t.timeline(true);
    let c = t.clip(&s, &v, 0, 10);
    let c2 = t.clip(&s, &v, 10, 10);
    t.ed.apply(Command::SetClipEffects { timeline_id: s.clone(), clip_id: c.clone(), effects: vec![lemonteavideo_core::effects::VideoEffect::new(lemonteavideo_core::effects::EffectKind::Invert, 1), lemonteavideo_core::effects::VideoEffect::new(lemonteavideo_core::effects::EffectKind::Noise, 2)] }).unwrap();
    let mut j = serde_json::to_value(&t.ed.project).unwrap();
    let find = |j: &mut serde_json::Value, id: &str| -> *mut serde_json::Value {
        let tl = j["timelines"].as_array_mut().unwrap().iter_mut().find(|x| x["id"] == s.as_str()).unwrap();
        for tr in tl["tracks"].as_array_mut().unwrap() {
            for cl in tr["clips"].as_array_mut().unwrap() {
                if cl["id"] == id {
                    return cl as *mut _;
                }
            }
        }
        panic!()
    };
    let cl = unsafe { &mut *find(&mut j, &c) };
    // 2 つのエフェクトの間に知らない種類、知らないキーフレームの名前、知らない合成モード
    cl["effects"].as_array_mut().unwrap().insert(1, json!({"id": 9, "kind": "future_effect", "values": {"a": 1.0}}));
    cl["keyframes"] = json!({"future_param": [{"t": "0", "v": 1.0}], "opacity": [{"time": "0", "value": 0.5}]});
    cl["blend"] = json!("future_blend");
    let cl2 = unsafe { &mut *find(&mut j, &c2) };
    cl2["transition_in"] = json!({"kind": "future_wipe", "duration": "1"});
    // 知らない種類のトラック、知らない設定の値
    let tl = j["timelines"].as_array_mut().unwrap().iter_mut().find(|x| x["id"] == s.as_str()).unwrap();
    tl["tracks"].as_array_mut().unwrap().push(json!({"id": "tf", "kind": "future_track", "clips": []}));
    tl["settings"]["audio_layout"] = json!("22.2");
    tl["settings"]["future_setting"] = json!(3);
    let text = serde_json::to_string(&j).unwrap();
    let (mut p, r) = lemonteavideo_core::io::load_from_str(&text).expect("知らない値があっても開ける");
    assert!(r.kept_unknown.iter().any(|n| n.contains("future_effect")), "{:?}", r.kept_unknown);
    assert!(r.kept_unknown.iter().any(|n| n.contains("future_param")), "{:?}", r.kept_unknown);
    assert!(r.kept_unknown.len() >= 6, "{:?}", r.kept_unknown);
    let sq = p.sequence(&s).unwrap();
    let (ti, ci) = sq.find_clip(&c).unwrap();
    let clip = &sq.tracks[ti].clips[ci];
    assert_eq!(clip.effects.len(), 2, "知っているエフェクトは使える");
    assert_eq!(lemonteavideo_core::unknown::stashed_effects(&clip.extra), 1);
    assert_eq!(clip.keyframes.len(), 1, "知っている名前のキーフレームは使える");
    assert_eq!(sq.tracks.len(), 2);
    // 2 本目のクリップの合成モードをこの版で変える → 保存してもこの版の値のまま
    let sq = p.sequences.iter_mut().find(|x| x.id == s).unwrap();
    let (ti, ci) = sq.find_clip(&c2).unwrap();
    sq.tracks[ti].clips[ci].blend = lemonteavideo_core::effects::BlendMode::from_key("multiply").unwrap();
    let back: serde_json::Value = serde_json::from_str(&lemonteavideo_core::io::to_string(&p)).unwrap();
    let tl = back["timelines"].as_array().unwrap().iter().find(|x| x["id"] == s.as_str()).unwrap();
    let cl = tl["tracks"].as_array().unwrap().iter().flat_map(|t| t["clips"].as_array().unwrap()).find(|x| x["id"] == c.as_str()).unwrap();
    let kinds: Vec<&str> = cl["effects"].as_array().unwrap().iter().map(|e| e["kind"].as_str().unwrap()).collect();
    assert_eq!(kinds, ["invert", "future_effect", "noise"], "元の位置に戻る");
    assert_eq!(cl["keyframes"]["future_param"], json!([{"t": "0", "v": 1.0}]));
    assert!(cl["keyframes"].get("opacity").is_some());
    assert_eq!(cl["blend"], json!("future_blend"));
    assert!(cl.get("_unknown").is_none(), "退避の印は書かない");
    let cl2 = tl["tracks"].as_array().unwrap().iter().flat_map(|t| t["clips"].as_array().unwrap()).find(|x| x["id"] == c2.as_str()).unwrap();
    assert_eq!(cl2["transition_in"]["kind"], json!("future_wipe"));
    assert_eq!(cl2["blend"], json!("multiply"), "この版で変えた値はそのまま");
    assert!(tl["tracks"].as_array().unwrap().iter().any(|t| t["kind"] == "future_track"));
    assert_eq!(tl["settings"]["audio_layout"], json!("22.2"));
    assert_eq!(tl["settings"]["future_setting"], json!(3));
    // もう一度読んでも同じ (退避と書き戻しを繰り返しても増えない)
    let (p2, r2) = lemonteavideo_core::io::load_from_str(&serde_json::to_string(&back).unwrap()).unwrap();
    assert_eq!(r2.kept_unknown, r.kept_unknown);
    assert_eq!(serde_json::from_str::<serde_json::Value>(&lemonteavideo_core::io::to_string(&p2)).unwrap()["timelines"], back["timelines"]);
}

/// A87: マスタリングの情報の ffmpeg の引数 (自動は Display P3・HDR のピーク・最小 0.0001、MaxCLL / MaxFALL は不明なら付けない)
#[test]
fn a87_mastering_args() {
    let st = SequenceSettings { color_hdr_peak: 1000.0, ..Default::default() };
    assert_eq!(st.mastering(), HdrMastering::auto(1000.0));
    assert_eq!(st.mastering().ffmpeg_args(), ["-mastering_display", "G(13250,34500)B(7500,3000)R(34000,16000)WP(15635,16450)L(10000000,1)"]);
    let m = HdrMastering { primaries: MasteringPrimaries::Bt2020, max_nits: 4000.0, min_nits: 0.005, max_cll: 1000, max_fall: 400 };
    assert_eq!(m.ffmpeg_args(), ["-mastering_display", "G(8500,39850)B(6550,2300)R(35400,14600)WP(15635,16450)L(40000000,50)", "-content_light", "1000,400"]);
    // 保存して読める・決めた値は素材に合わせると素材のもの
    let st = SequenceSettings { hdr_mastering: Some(m), ..Default::default() };
    let back: SequenceSettings = serde_json::from_value(serde_json::to_value(&st).unwrap()).unwrap();
    assert_eq!(back.hdr_mastering, Some(m));
    assert_eq!(SequenceSettings::default().with_source(&st).hdr_mastering, Some(m));
    assert_eq!(st.with_source(&SequenceSettings::default()).hdr_mastering, None, "情報のない素材に合わせると自動に戻る");
}

/// A87: HDR (PQ / HLG) の判定と、HDR10 と名乗らないこと (マスタリングの情報を付けないため)
#[test]
fn a87_hdr_label() {
    assert!(ColorSpace::Bt2020Pq.is_hdr() && ColorSpace::Bt2020Hlg.is_hdr());
    assert!(!ColorSpace::Bt2020.is_hdr() && !ColorSpace::Bt709.is_hdr());
    assert!(!ColorSpace::Bt2020Pq.label().contains("HDR10"));
}

/// 点検 225: 作るときの設定・貼り付けの速度・置く位置も、変えるときと同じ検査をする
#[test]
fn low225_settings_speed_and_start_are_checked() {
    let mut t = setup();
    let bad = SequenceSettings { frame_rate: r(0), ..Default::default() };
    assert!(t.ed.apply(Command::CreateTimeline { name: "x".into(), settings: Some(bad) }).is_err());
    let odd = SequenceSettings { width: 641, ..Default::default() };
    assert!(t.ed.apply(Command::CreateTimeline { name: "x".into(), settings: Some(odd) }).is_err());
    let (s, v, _) = t.timeline(true);
    let src = ClipSource::Media { media_id: t.m.clone(), stream_index: None };
    assert!(t.ed.apply(Command::AddClip { timeline_id: s, track_id: v, source: src, start: r(-1), source_in: r(0), duration: r(2), link: None }).is_err());
}

/// 点検 239: まとめない隣との切れ目のトランジションは、グループの中に残さない（中でフェードになるため）
#[test]
fn low239_group_drops_transitions_at_outer_cuts() {
    let mut t = setup();
    let (s, v, _) = t.timeline(true);
    let a = t.clip(&s, &v, 0, 5);
    let b = t.clip(&s, &v, 5, 5);
    let c = t.clip(&s, &v, 10, 5);
    let tr = Transition { kind: TransitionKind::CrossDissolve, duration: r(1) };
    let mut p = t.ed.project.clone();
    let tl = p.sequences.iter_mut().find(|x| x.id == s).unwrap();
    for x in tl.tracks.iter_mut().flat_map(|x| x.clips.iter_mut()).filter(|x| x.id != a) {
        x.transition_in = Some(tr);
    }
    t.ed = Editor::new(p);
    let o = t.ed.apply(Command::GroupClips { timeline_id: s, clip_ids: vec![b, c], name: "g".into() }).unwrap();
    let g = t.ed.project.sequence(&o.created[0]).unwrap();
    let clips = &g.tracks.iter().find(|x| x.clips.len() == 2).unwrap().clips;
    assert_eq!((clips[0].transition_in, clips[1].transition_in), (None, Some(tr)));
}

/// 点検 277: BOM 付きの UTF-8 で保存し直したファイルも読む
#[test]
fn low277_reads_bom() {
    let text = serde_json::to_string(&Project::new("t", SequenceSettings::default())).unwrap();
    assert!(io::load_from_str(&format!("\u{feff}{text}")).is_ok());
}

/// 点検 381: 同じ値のキーフレームでも、ベジェのハンドルでふくらんでいれば「変わる」
#[test]
fn low381_bulging_bezier_ramps() {
    let mut t = setup();
    let (s, _, a) = t.timeline(true);
    let c = t.clip(&s, &a, 0, 5);
    let mut c = t.get(&s, &c);
    c.keyframes.insert(Param::Volume, vec![Keyframe::new(r(0), -6.0), Keyframe::new(r(4), -6.0)]);
    assert!(!c.gain_ramps());
    let k = &mut c.keyframes.get_mut(&Param::Volume).unwrap()[0];
    (k.interp, k.handles) = (Interp::Bezier, Some([0.3, 5.0, 0.7, 5.0]));
    assert!(c.gain_ramps());
}

/// 点検 368: 書き方だけが違う印は、同じ処理とみなす
#[test]
fn low368_signature_ignores_spelling() {
    use lemonteavideo_core::source::SourceFx;
    let fx = SourceFx { pixel_aspect: Some(Rational::new(4, 3)), ..Default::default() };
    let a = fx.signature().unwrap();
    let spaced = a.replace(':', ": ").replace('}', ", \"one_video_track\": false}");
    assert_ne!(a, spaced);
    assert!(SourceFx::same_signature(Some(&a), Some(&spaced)));
    assert!(!SourceFx::same_signature(Some(&a), None));
    assert!(!SourceFx::same_signature(Some(&a), Some("{}")));
}

/// マルチカメラの中の音声トラックを全部消して保存しても、開き直したときに音声が戻らない（1.0.0 より前の形式と間違えない）
#[test]
fn removed_multicam_audio_stays_removed() {
    let mut e = Editor::new(Project::new("p", SequenceSettings::default()));
    let info = |i: u32| MediaInfo {
        video_tracks: Vec::new(),
        duration: Rational::integer(10),
        video: Some(VideoInfo { stream_index: 0, audio_streams: Vec::new(), codec: "h264".into(), width: 1920, height: 1080, frame_rate: Rational::integer(30), pix_fmt: "yuv420p".into(), vfr_suspected: false, alpha: None, still: false, color_space: None, scan: None, sample_aspect: None, hdr: None, vr: Default::default(), turn: Default::default(), fill: None }),
        audio: vec![AudioInfo { stream_index: i, codec: "aac".into(), channels: 2, sample_rate: 48000, title: None }],
    };
    let ids: Vec<String> = ["a.mov", "b.mov"].iter().map(|p| e.apply(Command::AddMedia { path: p.to_string(), info: Some(info(1)), proxy: None, fingerprint: None }).unwrap().created[0].clone()).collect();
    let angles = ids.iter().map(|id| lemonteavideo_core::command::NewAngle { media_id: id.clone(), name: None, offset: Rational::ZERO, vr: None }).collect();
    let mc = e.apply(Command::CreateMulticam { name: "mc".into(), angles, settings: None }).unwrap().created[0].clone();
    let audio: Vec<String> = e.project.sequence(&mc).unwrap().tracks.iter().filter(|t| t.kind == TrackKind::Audio).map(|t| t.id.clone()).collect();
    assert_eq!(audio.len(), 2);
    for t in audio {
        e.apply(Command::RemoveTrack { timeline_id: mc.clone(), track_id: t }).unwrap();
    }
    let (p, _) = io::load_from_str(&io::to_string(&e.project)).unwrap();
    assert!(p.sequence(&mc).unwrap().tracks.iter().all(|t| t.kind == TrackKind::Video));
    assert_eq!(p.sequences.len(), e.project.sequences.len());
}
