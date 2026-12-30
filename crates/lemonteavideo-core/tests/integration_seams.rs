//! 全体のかみ合わせの調査 (docs/INTEGRATION_AUDIT.md) で見つかった、core の食い違いの試験。番号 (A5 など) は調査の番号

use lemonteavideo_core::command::{LayoutAdjust, PastedClip, TransitionEdge};
use lemonteavideo_core::keyframe::{Param, eval};
use lemonteavideo_core::*;

fn r(n: i64) -> Rational {
    Rational::integer(n)
}

fn video(w: u32, h: u32) -> VideoInfo {
    VideoInfo {
        stream_index: 0,
        audio_streams: Vec::new(),
        codec: "hevc".into(),
        width: w,
        height: h,
        frame_rate: Rational::new(30000, 1001),
        pix_fmt: "yuv422p10le".into(),
        vfr_suspected: false,
        alpha: None,
        still: false,
        color_space: Some(ColorSpace::Bt2020Hlg),
        scan: None,
        sample_aspect: None, hdr: None,
        vr: Default::default(), turn: Default::default(), fill: None,
    }
}

fn info() -> MediaInfo {
    MediaInfo { video_tracks: Vec::new(), duration: r(100), video: Some(video(1920, 1080)), audio: vec![AudioInfo { stream_index: 1, codec: "aac".into(), channels: 2, sample_rate: 48000, title: None }] }
}

struct T {
    ed: Editor,
    s: String,
    v: String,
    m: String,
}

/// 1080 のタイムラインに映像トラック 1 本と素材 1 つ
fn setup(edit_extended: bool) -> T {
    let st = SequenceSettings { width: 1920, height: 1080, frame_rate: r(30), edit_extended, color_extended: true, ..Default::default() };
    let mut ed = Editor::new(Project::new("t", st.clone()));
    let m = ed.apply(Command::AddMedia { path: "a.mov".into(), info: Some(info()), proxy: None, fingerprint: None }).unwrap().created[0].clone();
    let s = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: Some(st) }).unwrap().created[0].clone();
    let v = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Video, name: "V1".into() }).unwrap().created[0].clone();
    T { ed, s, v, m }
}

impl T {
    fn clip(&mut self, start: i64, dur: i64) -> String {
        let src = ClipSource::Media { media_id: self.m.clone(), stream_index: None };
        self.ed.apply(Command::AddClip { timeline_id: self.s.clone(), track_id: self.v.clone(), source: src, start: r(start), source_in: r(start), duration: r(dur), link: None }).unwrap().created[0].clone()
    }
    fn seq(&self) -> &Sequence {
        self.ed.project.sequence(&self.s).unwrap()
    }
    fn get(&self, id: &str) -> Clip {
        let s = self.seq();
        let (ti, ci) = s.find_clip(id).unwrap();
        s.tracks[ti].clips[ci].clone()
    }
    fn settings(&self) -> SequenceSettings {
        self.seq().settings.clone()
    }
}

fn group(id: &str, name: &str, sat: f64) -> color::ColorGroup {
    color::ColorGroup { id: id.into(), name: name.into(), pre: Default::default(), post: ColorCorrection { saturation: sat, ..Default::default() } }
}

/// グループのグレード・色の管理・音声の処理を全部既定でない値にした設定
fn customized(mut st: SequenceSettings) -> SequenceSettings {
    st.color_working = color::WorkingSpace::AcesCct;
    st.color_output = color::OutputTransform::Clip;
    st.color_hdr_peak = 2000.0;
    st.color_groups = vec![group("g1", "屋外", -20.0)];
    st.audio_processing = AudioProcessing::Float64;
    st.audio_layout = AudioLayout::L5_1;
    st.non_drop_frame = true;
    st.loudness.target_lufs = Some(-16.0);
    st.edit_extended = true;
    st
}

/// A5 / A8 / A24: 「素材に合わせる」は素材から決まる項目 (解像度・フレームレート・色空間・色差・深度) だけを変え、
/// 色の管理・グループのグレード・音声の処理とチャンネル・タイムコード・ラウドネスは今のまま
#[test]
fn a5_match_source_keeps_other_settings() {
    let ntsc = Rational::new(30000, 1001);
    let cur = customized(SequenceSettings { frame_rate: ntsc, ..Default::default() });
    let src = SequenceSettings { width: 1280, height: 720, frame_rate: ntsc, color_space: ColorSpace::Bt2020Hlg, chroma: Chroma::Yuv422, bit_depth: BitDepth::Ten, ..Default::default() };
    let s = cur.with_source(&src);
    assert_eq!((s.width, s.height, s.frame_rate, s.color_space, s.chroma, s.bit_depth), (1280, 720, ntsc, ColorSpace::Bt2020Hlg, Chroma::Yuv422, BitDepth::Ten));
    let back = SequenceSettings { width: cur.width, height: cur.height, frame_rate: cur.frame_rate, color_space: cur.color_space, chroma: cur.chroma, bit_depth: cur.bit_depth, ..s };
    assert_eq!(back, cur, "素材から決まらない項目は変わらない (同じフレームレートならノンドロップも)");
    // フレームレートが変わるときは、タイムコードは既定 (タイムライン設定の画面と同じ)
    let s = cur.with_source(&SequenceSettings { frame_rate: Rational::integer(25), ..src });
    assert!(!s.non_drop_frame);
    assert_eq!(s.color_groups, cur.color_groups);
}

/// A6: PatchTimelineSettings は書いた項目だけを変える (MCP からの操作で、書かなかった値が既定に戻らない)
#[test]
fn a6_patch_changes_only_named_settings() {
    let mut t = setup(true);
    let st = customized(t.settings());
    t.ed.apply(Command::SetTimelineSettings { timeline_id: t.s.clone(), settings: st.clone(), adjust: None }).unwrap();
    let json = format!(r#"{{"op":"patch_timeline_settings","timeline_id":"{}","settings":{{"width":3840,"height":2160,"frame_rate":"60/1"}}}}"#, t.s);
    let cmd: Command = serde_json::from_str(&json).unwrap_or_else(|e| panic!("{e}: {json}"));
    t.ed.apply(cmd).unwrap();
    let now = t.settings();
    assert_eq!((now.width, now.height, now.frame_rate), (3840, 2160, r(60)));
    assert_eq!(SequenceSettings { width: st.width, height: st.height, frame_rate: st.frame_rate, ..now }, st);
    // 確かめることは SetTimelineSettings と同じ
    let bad = SequenceSettingsPatch { width: Some(1919), ..Default::default() };
    assert!(t.ed.apply(Command::PatchTimelineSettings { timeline_id: t.s.clone(), settings: bad, adjust: None }).is_err());
}

/// A6: クリップが使っているグループのグレードを消す設定の変更は断る (グループの補正が黙って外れない)
#[test]
fn a6_reject_removing_used_color_group() {
    let mut t = setup(true);
    let c = t.clip(0, 4);
    let st = SequenceSettings { color_groups: vec![group("g1", "屋外", -20.0), group("g2", "室内", 10.0)], ..t.settings() };
    t.ed.apply(Command::SetTimelineSettings { timeline_id: t.s.clone(), settings: st.clone(), adjust: None }).unwrap();
    t.ed.apply(Command::SetClipColor { timeline_id: t.s.clone(), clip_id: c, color: Some(ColorCorrection { group: "g1".into(), ..Default::default() }) }).unwrap();
    // 全体を置き換えて g1 を落とす (色の管理を書き忘れた AI の操作など) → 断る
    let e = t.ed.apply(Command::SetTimelineSettings { timeline_id: t.s.clone(), settings: SequenceSettings { color_groups: vec![], ..st.clone() }, adjust: None }).unwrap_err();
    assert!(e.to_string().contains("屋外"), "{e}");
    assert!(t.ed.apply(Command::PatchTimelineSettings { timeline_id: t.s.clone(), settings: SequenceSettingsPatch { color_groups: Some(vec![group("g2", "室内", 10.0)]), ..Default::default() }, adjust: None }).is_err());
    // 使っていない g2 は消せる
    t.ed.apply(Command::PatchTimelineSettings { timeline_id: t.s.clone(), settings: SequenceSettingsPatch { color_groups: Some(vec![group("g1", "屋外", -30.0)]), ..Default::default() }, adjust: None }).unwrap();
}

/// A3: タイムライン設定の画面は、開いたときの写しとの差 (変えた項目) だけを今の設定に重ねる。
/// 開いているあいだにカラーのパネルで作ったグループ・作業の色空間は消えない
#[test]
fn a3_settings_window_applies_only_changed_fields() {
    let mut t = setup(true);
    let opened = t.settings();
    // 画面ではフレームレートだけ変える
    let mut edited = opened.clone();
    edited.frame_rate = r(24);
    // そのあいだにカラーのパネルで変える
    let st = SequenceSettings { color_working: color::WorkingSpace::AcesCct, color_groups: vec![group("g1", "屋外", -20.0)], ..t.settings() };
    t.ed.apply(Command::SetTimelineSettings { timeline_id: t.s.clone(), settings: st, adjust: None }).unwrap();
    let patch = SequenceSettingsPatch::diff(&opened, &edited);
    assert_eq!(patch, SequenceSettingsPatch { frame_rate: Some(r(24)), ..Default::default() });
    t.ed.apply(Command::PatchTimelineSettings { timeline_id: t.s.clone(), settings: patch, adjust: None }).unwrap();
    let now = t.settings();
    assert_eq!(now.frame_rate, r(24));
    assert_eq!(now.color_working, color::WorkingSpace::AcesCct);
    assert_eq!(now.color_groups.len(), 1);
    assert!(SequenceSettingsPatch::diff(&now, &now).is_empty());
}

/// A21 / A25 / A34 / A51 / A54: 外部プラグインの値のキーフレームも「キーフレームを使っている」に数え、編集拡張をオフにできない。
/// オフのタイムラインでは、新しいプラグインのキーフレームは付けられない
#[test]
fn a21_plugin_keyframes_block_turning_off_edit_extended() {
    let mut t = setup(true);
    let c = t.clip(0, 4);
    let mut e = PluginEffect::new("ofx:x.blur", "ぼかし");
    e.params.insert("radius".into(), 2.0);
    e.toggle_keyframes("radius", r(0), 0.0);
    t.ed.apply(Command::SetClipPlugins { timeline_id: t.s.clone(), clip_id: c.clone(), audio: false, effects: vec![e.clone()] }).unwrap();
    assert_eq!(t.ed.project.keyframe_users(&t.s), vec![c.clone()]);
    let off = SequenceSettings { edit_extended: false, ..t.settings() };
    assert!(t.ed.apply(Command::SetTimelineSettings { timeline_id: t.s.clone(), settings: off.clone(), adjust: None }).is_err());
    // トラックの音声のエフェクトのキーフレームも
    let a = t.ed.apply(Command::AddTrack { timeline_id: t.s.clone(), kind: TrackKind::Audio, name: "A1".into() }).unwrap().created[0].clone();
    let mut ae = PluginEffect::new("clap:x.eq", "EQ");
    ae.params.insert("0".into(), 1.0);
    ae.toggle_keyframes("0", r(0), 0.0);
    t.ed.apply(Command::SetTrackPlugins { timeline_id: t.s.clone(), track_id: a.clone(), effects: vec![ae.clone()] }).unwrap();
    t.ed.apply(Command::SetClipPlugins { timeline_id: t.s.clone(), clip_id: c.clone(), audio: false, effects: vec![] }).unwrap();
    assert_eq!(t.ed.project.keyframe_users(&t.s), vec![a.clone()]);
    assert!(t.ed.apply(Command::SetTimelineSettings { timeline_id: t.s.clone(), settings: off.clone(), adjust: None }).is_err());
    t.ed.apply(Command::SetTrackPlugins { timeline_id: t.s.clone(), track_id: a.clone(), effects: vec![] }).unwrap();
    t.ed.apply(Command::SetTimelineSettings { timeline_id: t.s.clone(), settings: off, adjust: None }).unwrap();
    // オフのあいだは、キーフレームのあるプラグインの設定を付けられない (キーフレームのない設定はよい)
    assert!(t.ed.apply(Command::SetClipPlugins { timeline_id: t.s.clone(), clip_id: c.clone(), audio: false, effects: vec![e.clone()] }).is_err());
    assert!(t.ed.apply(Command::SetTrackPlugins { timeline_id: t.s.clone(), track_id: a, effects: vec![ae] }).is_err());
    let plain = PluginEffect { keyframes: Default::default(), ..e };
    t.ed.apply(Command::SetClipPlugins { timeline_id: t.s.clone(), clip_id: c, audio: false, effects: vec![plain] }).unwrap();
}

/// 色を変える映像のエフェクト (`EffectKind::changes_color`) と映像の外部プラグインは、色拡張がオンのときだけ付けられる。
/// 歌詞向けの文字のエフェクト (色送り・グラデーション・2 重の縁取り) は文字だけを塗り、下の映像を読まないので、色拡張がオフでも付けられ、
/// 色拡張の理由にならない。文字のクリップだけで、1 つのクリップに同じ種類は 1 つ
#[test]
fn lyric_text_effects_work_without_color_extended() {
    use lemonteavideo_core::effects::{EffectKind, VideoEffect};
    let mut t = setup(false);
    let off = SequenceSettings { color_extended: false, ..t.settings() };
    t.ed.apply(Command::SetTimelineSettings { timeline_id: t.s.clone(), settings: off, adjust: None }).unwrap();
    let src = ClipSource::Text { text: "歌詞".into(), style: TextStyle::default() };
    let tc = t.ed.apply(Command::AddClip { timeline_id: t.s.clone(), track_id: t.v.clone(), source: src, start: r(0), source_in: r(0), duration: r(4), link: None }).unwrap().created[0].clone();
    let kinds = [EffectKind::TextKaraoke, EffectKind::TextGradient, EffectKind::TextBorder, EffectKind::TextAnimate];
    for k in kinds {
        assert!(k.is_text() && !k.changes_color(), "{k:?}");
    }
    let list: Vec<VideoEffect> = kinds.iter().enumerate().map(|(i, k)| VideoEffect::new(*k, i as u32 + 1)).collect();
    t.ed.apply(Command::SetClipEffects { timeline_id: t.s.clone(), clip_id: tc.clone(), effects: list }).unwrap();
    assert!(!t.ed.project.color_extended(&t.s) && t.ed.project.color_users(&t.s).is_empty());
    assert_eq!(t.get(&tc).effects.len(), 4);
    // 映像のクリップには付けられない
    let c = t.clip(5, 2);
    let e = t.ed.apply(Command::SetClipEffects { timeline_id: t.s.clone(), clip_id: c, effects: vec![VideoEffect::new(EffectKind::TextKaraoke, 1)] }).unwrap_err();
    assert!(e.to_string().contains("文字のクリップ"), "{e}");
    // 下の映像を読む文字 (抜き文字など) は下の色を読むので、色拡張がオンのときだけ
    assert!(EffectKind::TextBackdrop.is_text() && EffectKind::TextBackdrop.changes_color());
    let mut with = t.get(&tc).effects.clone();
    with.push(VideoEffect::new(EffectKind::TextBackdrop, 9));
    let e = t.ed.apply(Command::SetClipEffects { timeline_id: t.s.clone(), clip_id: tc.clone(), effects: with.clone() }).unwrap_err();
    assert!(e.to_string().contains("色拡張"), "{e}");
    let on = SequenceSettings { color_extended: true, ..t.settings() };
    t.ed.apply(Command::SetTimelineSettings { timeline_id: t.s.clone(), settings: on, adjust: None }).unwrap();
    t.ed.apply(Command::SetClipEffects { timeline_id: t.s.clone(), clip_id: tc.clone(), effects: with }).unwrap();
    assert_eq!(t.ed.project.color_users(&t.s), vec![tc.clone()]);
    // 式の番号と値
    let b = lemonteavideo_core::effects::backdrop(&t.get(&tc).effects).unwrap();
    assert_eq!((b.code, b.on_dark, b.on_bright), (lemonteavideo_core::effects::BACKDROP_KNOCKOUT, [255; 4], [0, 0, 0, 255]));
}

/// 使っているあいだは色拡張をオフにできない。質感・形を変えるもの (ノイズ・走査線・ブラーなど) はオフでも付けられる。
/// オフのタイムラインにすでに付いているもの (古いプロジェクト) はそのまま効き (32-bit float)、外せる
#[test]
fn color_effects_and_video_plugins_need_color_extended() {
    use lemonteavideo_core::effects::{EffectKind, VideoEffect};
    let mut t = setup(false);
    let c = t.clip(0, 4);
    let fx = |list: &[(EffectKind, u32)]| list.iter().map(|(k, id)| VideoEffect::new(*k, *id)).collect::<Vec<_>>();
    let set_fx = |t: &mut T, list: Vec<VideoEffect>| t.ed.apply(Command::SetClipEffects { timeline_id: t.s.clone(), clip_id: c.clone(), effects: list });
    let set_plug = |t: &mut T, list: Vec<PluginEffect>| t.ed.apply(Command::SetClipPlugins { timeline_id: t.s.clone(), clip_id: c.clone(), audio: false, effects: list });
    let plug = PluginEffect::new("ofx:x.blur", "ぼかし");
    // 色拡張がオン: どれも付けられ、使っているあいだはオフにできない
    set_fx(&mut t, fx(&[(EffectKind::GradientMap, 1), (EffectKind::Noise, 2)])).unwrap();
    assert_eq!(t.ed.project.color_users(&t.s), vec![c.clone()]);
    let off = SequenceSettings { color_extended: false, ..t.settings() };
    assert!(t.ed.apply(Command::SetTimelineSettings { timeline_id: t.s.clone(), settings: off.clone(), adjust: None }).is_err());
    set_fx(&mut t, fx(&[(EffectKind::Noise, 2)])).unwrap();
    assert!(t.ed.project.color_users(&t.s).is_empty(), "ノイズは色拡張の理由にならない");
    set_plug(&mut t, vec![plug.clone()]).unwrap();
    assert_eq!(t.ed.project.color_users(&t.s), vec![c.clone()], "映像の外部プラグイン");
    assert!(t.ed.apply(Command::SetTimelineSettings { timeline_id: t.s.clone(), settings: off.clone(), adjust: None }).is_err());
    set_plug(&mut t, vec![]).unwrap();
    t.ed.apply(Command::SetTimelineSettings { timeline_id: t.s.clone(), settings: off, adjust: None }).unwrap();
    // 色拡張がオフ: 色を変えるもの・映像のプラグインは断る。質感・形を変えるものは付けられる
    for k in [EffectKind::Invert, EffectKind::Threshold, EffectKind::Posterize, EffectKind::GradientMap, EffectKind::Fill, EffectKind::Glow, EffectKind::LightRays, EffectKind::Edges, EffectKind::RgbSplit] {
        let e = set_fx(&mut t, fx(&[(EffectKind::Noise, 2), (k, 3)])).unwrap_err();
        assert!(e.to_string().contains("色拡張"), "{k:?}: {e}");
    }
    set_fx(&mut t, fx(&[(EffectKind::Noise, 2), (EffectKind::BlockNoise, 3), (EffectKind::Scanlines, 4), (EffectKind::Sharpen, 5), (EffectKind::Blur, 6), (EffectKind::Mosaic, 7), (EffectKind::Mask, 8)])).unwrap();
    assert!(t.ed.project.color_users(&t.s).is_empty());
    let e = set_plug(&mut t, vec![plug.clone()]).unwrap_err();
    assert!(e.to_string().contains("色拡張"), "{e}");
    // オフのタイムラインにすでに付いている (ファイルを書き換えたときなど): そのまま効き、ほかのエフェクトは変えられる。新しくは付けられない
    let mut p = t.ed.project.clone();
    let seq = p.sequence_mut(&t.s).unwrap();
    let (ti, ci) = seq.find_clip(&c).unwrap();
    seq.tracks[ti].clips[ci].effects = fx(&[(EffectKind::Invert, 1)]);
    seq.tracks[ti].clips[ci].video_plugins = vec![plug.clone()];
    t.ed = Editor::new(p);
    assert!(t.ed.project.color_extended(&t.s), "そのまま効かせる (32-bit float で処理)");
    set_fx(&mut t, fx(&[(EffectKind::Invert, 1), (EffectKind::Blur, 2)])).unwrap();
    assert!(set_fx(&mut t, fx(&[(EffectKind::Invert, 1), (EffectKind::Glow, 2)])).is_err());
    let mut changed = plug.clone();
    changed.params.insert("radius".into(), 3.0);
    set_plug(&mut t, vec![changed]).unwrap();
    assert!(set_plug(&mut t, vec![plug.clone(), PluginEffect::new("ltv:x.tint", "色")]).is_err());
    // 外せば色拡張はいらない
    set_fx(&mut t, fx(&[(EffectKind::Blur, 2)])).unwrap();
    set_plug(&mut t, vec![]).unwrap();
    assert!(!t.ed.project.color_extended(&t.s));
}

/// A22 / A49 / A80: グループのグレードの id はプロジェクト全体で一意。タイムラインをまたいで貼り付けると、
/// 元のグループを貼り付け先に足して付け替える (同じ id の別のグループに入ったり、黙って外れたりしない)
#[test]
fn a22_paste_carries_color_group() {
    let mut t = setup(true);
    let c = t.clip(0, 4);
    let outdoor = group("g1", "屋外", -20.0);
    t.ed.apply(Command::SetTimelineSettings { timeline_id: t.s.clone(), settings: SequenceSettings { color_groups: vec![outdoor.clone()], ..t.settings() }, adjust: None }).unwrap();
    t.ed.apply(Command::SetClipColor { timeline_id: t.s.clone(), clip_id: c.clone(), color: Some(ColorCorrection { exposure: 0.3, group: "g1".into(), ..Default::default() }) }).unwrap();
    // 別のタイムライン B にも、前の形式で同じ id の別のグループ「室内」がある
    let b = t.ed.apply(Command::CreateTimeline { name: "B".into(), settings: Some(SequenceSettings { color_groups: vec![group("g1", "室内", 30.0)], ..t.settings() }) }).unwrap().created[0].clone();
    // 新しい id は、どのタイムラインでも使っていないもの
    assert_eq!(t.ed.project.new_color_group_id(), "g2");
    let pasted = PastedClip { kind: TrackKind::Video, track: 0, clip: t.get(&c), color_group: Some(outdoor.clone()) };
    let id = t.ed.apply(Command::PasteClips { timeline_id: b.clone(), at: r(0), clips: vec![pasted.clone()] }).unwrap().created[0].clone();
    let sb = t.ed.project.sequence(&b).unwrap();
    let (ti, ci) = sb.find_clip(&id).unwrap();
    let gid = sb.tracks[ti].clips[ci].color.as_ref().unwrap().group.clone();
    assert_ne!(gid, "g1", "同じ id の別のグループ (室内) に入らない");
    let g = sb.settings.color_groups.iter().find(|g| g.id == gid).unwrap();
    assert_eq!((g.name.as_str(), &g.post), ("屋外", &outdoor.post));
    // もう一度貼り付けても、同じ中身のグループを使い回す
    t.ed.apply(Command::PasteClips { timeline_id: b.clone(), at: r(10), clips: vec![pasted] }).unwrap();
    assert_eq!(t.ed.project.sequence(&b).unwrap().settings.color_groups.len(), 2);
    // グループの中身が分からない (MCP からの操作) で、貼り付け先にない id なら外す
    let c2 = t.ed.apply(Command::CreateTimeline { name: "C".into(), settings: None }).unwrap().created[0].clone();
    let bare = PastedClip { kind: TrackKind::Video, track: 0, clip: t.get(&c), color_group: None };
    let id = t.ed.apply(Command::PasteClips { timeline_id: c2.clone(), at: r(0), clips: vec![bare] }).unwrap().created[0].clone();
    let sc = t.ed.project.sequence(&c2).unwrap();
    let (ti, ci) = sc.find_clip(&id).unwrap();
    assert_eq!(sc.tracks[ti].clips[ci].color.as_ref().unwrap().group, "");
}

/// A33: 分割してからつなぎ直すと、つなぎ目より後ろのキーフレームの動きも元どおり (右側の列を捨てない)
#[test]
fn a33_join_keeps_right_keyframes() {
    let mut t = setup(true);
    let c = t.clip(0, 10);
    // 位置 X: 0 秒 0 → 8 秒 800 (素材の時刻)
    t.ed.apply(Command::SetClipKeyframes { timeline_id: t.s.clone(), clip_id: c.clone(), param: Param::X, keyframes: vec![Keyframe::new(r(0), 0.0), Keyframe::new(r(8), 800.0)] }).unwrap();
    let before = t.get(&c);
    t.ed.apply(Command::SplitClip { timeline_id: t.s.clone(), clip_id: c.clone(), at: r(3) }).unwrap();
    let right = t.seq().tracks[0].clips[1].id.clone();
    t.ed.apply(Command::JoinClips { timeline_id: t.s.clone(), clip_id: right }).unwrap();
    let after = t.get(&c);
    assert_eq!(after.duration, r(10));
    for x in [0.0, 2.0, 3.0, 5.0, 7.5, 8.0, 9.5] {
        let (a, b) = (eval(&before.keyframes[&Param::X], x).unwrap(), eval(&after.keyframes[&Param::X], x).unwrap());
        assert!((a - b).abs() < 1e-6, "{x} 秒: {a} {b}");
    }
}

/// A36 / A50 / A75: 解像度を変えて配置を合わせると、映像のエフェクトの画素の値 (マスクの位置・大きさ、ぼかしの半径) と
/// そのキーフレームも同じ倍率で直す。元の解像度に戻すと元の値に戻る
#[test]
fn a36_layout_adjust_scales_effect_pixels() {
    let mut t = setup(true);
    let c = t.clip(0, 4);
    let mut mask = VideoEffect::new(EffectKind::Mask, 1);
    mask.set("x", 300.0);
    mask.set("width", 600.0);
    mask.set("feather", 40.0);
    let mut blur = VideoEffect::new(EffectKind::Blur, 2);
    blur.set("radius", 18.0);
    t.ed.apply(Command::SetClipEffects { timeline_id: t.s.clone(), clip_id: c.clone(), effects: vec![mask, blur] }).unwrap();
    let px = Param::from_key("fx1.x").unwrap();
    t.ed.apply(Command::SetClipKeyframes { timeline_id: t.s.clone(), clip_id: c.clone(), param: px, keyframes: vec![Keyframe::new(r(0), 300.0), Keyframe::new(r(2), -100.0)] }).unwrap();
    let base = t.settings();
    let set = |t: &mut T, w: u32, h: u32| {
        let st = SequenceSettings { width: w, height: h, ..base.clone() };
        t.ed.apply(Command::SetTimelineSettings { timeline_id: t.s.clone(), settings: st, adjust: Some(LayoutAdjust::Fill) }).unwrap();
    };
    set(&mut t, 3840, 2160);
    let k = t.get(&c);
    assert_eq!(k.effects[0].get("width"), 1200.0);
    assert_eq!(k.effects[0].get("feather"), 80.0);
    assert_eq!(k.effects[1].get("radius"), 36.0);
    assert_eq!(k.keyframes[&px].iter().map(|k| k.value).collect::<Vec<_>>(), vec![600.0, -200.0]);
    // 割合でない値 (形) は変えない
    assert_eq!(k.effects[0].get("shape"), VideoEffect::new(EffectKind::Mask, 1).get("shape"));
    // あいだに手で変えた値は、その値を元に合わせる
    let mut fx = k.effects.clone();
    fx[1].set("radius", 50.0);
    t.ed.apply(Command::SetClipEffects { timeline_id: t.s.clone(), clip_id: c.clone(), effects: fx }).unwrap();
    set(&mut t, 1280, 720);
    let k = t.get(&c);
    assert!((k.effects[0].get("width") - 400.0).abs() < 1e-9);
    assert!((k.effects[1].get("radius") - 50.0 / 3.0).abs() < 1e-3, "{}", k.effects[1].get("radius"));
    set(&mut t, 1920, 1080);
    let k = t.get(&c);
    assert_eq!((k.effects[0].get("x"), k.effects[0].get("width"), k.effects[0].get("feather")), (300.0, 600.0, 40.0), "元の値に戻る");
    assert!((k.effects[1].get("radius") - 25.0).abs() < 1e-3);
}

/// A26: インスペクターの「すべて元に戻す」は、インスペクターで見せている値 (基本補正・色相環・カーブ・LUT) だけを戻し、
/// カラーのパネルのノード・キー・素材の色空間・グループは残す
#[test]
fn a26_reset_primary_keeps_color_panel_grade() {
    let node = ColorCorrection { saturation: 20.0, ..Default::default() };
    let cc = ColorCorrection {
        exposure: 1.0,
        contrast: 10.0,
        nodes: vec![node.clone()],
        qualifier: Some(Default::default()),
        input: color::InputSpace::P3D65,
        group: "g1".into(),
        ..Default::default()
    };
    let r = cc.reset_primary();
    assert!(r.primary_is_identity());
    assert_eq!(r.nodes, vec![node]);
    assert!(r.qualifier.is_some());
    assert_eq!(r.input, color::InputSpace::P3D65);
    assert_eq!(r.group, "g1");
    assert!(!cc.primary_is_identity());
}

/// 映像トラックが 2 本 (stream 0 と 2) と、それぞれの番組の音声 (1 と 3) があるファイル
fn two_program_info() -> MediaInfo {
    let mut v0 = video(1920, 1080);
    v0.audio_streams = vec![1];
    let v2 = VideoInfo { stream_index: 2, audio_streams: vec![3], ..video(1440, 1080) };
    let a = |i| AudioInfo { stream_index: i, codec: "aac".into(), channels: 2, sample_rate: 48000, title: None };
    MediaInfo { video_tracks: vec![v0.clone(), v2], duration: r(100), video: Some(v0), audio: vec![a(1), a(3)] }
}

/// A29: グループ作成は、タイムラインに置くときと同じ映像トラック・音声の並び (映像が何本もあれば映像ごと、
/// 「1 本を選ぶ」にした素材は映像も音声も 1 本)
#[test]
fn a29_create_group_follows_placed_streams() {
    let mut t = setup(false);
    let m = t.ed.apply(Command::AddMedia { path: "two.ts".into(), info: Some(two_program_info()), proxy: None, fingerprint: None }).unwrap().created[0].clone();
    let shape = |ed: &Editor, g: &str| {
        let s = ed.project.sequence(g).unwrap();
        let streams = |k: TrackKind| s.tracks.iter().filter(|t| t.kind == k && !t.clips.is_empty()).map(|t| match &t.clips[0].source {
            ClipSource::Media { stream_index, .. } => *stream_index,
            _ => panic!(),
        }).collect::<Vec<_>>();
        (streams(TrackKind::Video), streams(TrackKind::Audio))
    };
    let g = t.ed.apply(Command::CreateGroup { name: "g".into(), media_ids: vec![m.clone()], settings: None }).unwrap().created[0].clone();
    assert_eq!(shape(&t.ed, &g), (vec![Some(0), Some(2)], vec![Some(1), Some(3)]));
    // 映像を 1 本にする
    let fx = SourceFx { one_video_track: true, ..Default::default() };
    t.ed.apply(Command::SetMediaFx { media_id: m.clone(), fx, video: None }).unwrap();
    let g = t.ed.apply(Command::CreateGroup { name: "g2".into(), media_ids: vec![m.clone()], settings: None }).unwrap().created[0].clone();
    assert_eq!(shape(&t.ed, &g), (vec![None], vec![Some(1)]));
}

/// グループ作成: 本体と一緒に選んだアルファマット (`<名前>.alpha.<拡張子>`) は並べずに、本体と同じ時刻のトラックマット (明るさ) にする。
/// マットのない素材は切り抜かれないように別のトラックに置く。選ぶ順は問わない
#[test]
fn create_group_sets_alpha_matte() {
    let mut ed = Editor::new(Project::new("p", SequenceSettings { frame_rate: r(30), ..Default::default() }));
    let mut add = |path: &str, secs: i64, sound: bool| {
        let audio = if sound { vec![AudioInfo { stream_index: 1, codec: "aac".into(), channels: 2, sample_rate: 48000, title: None }] } else { vec![] };
        let info = MediaInfo { video_tracks: vec![], duration: r(secs), video: Some(video(1920, 1080)), audio };
        ed.apply(Command::AddMedia { path: path.into(), info: Some(info), proxy: None, fingerprint: None }).unwrap().created[0].clone()
    };
    let rec = add("C:/v/rec.mp4", 10, true);
    let rec_a = add("C:/v/rec.alpha.mov", 9, false);
    let other = add("C:/v/other.mp4", 4, true);
    let far = add("C:/w/other.alpha.mp4", 4, false);
    let mut group = |ids: &[&String]| {
        let id = ed.apply(Command::CreateGroup { name: "g".into(), media_ids: ids.iter().map(|s| s.to_string()).collect(), settings: None }).unwrap().created[0].clone();
        ed.project.sequence(&id).unwrap().clone()
    };
    let clips = |t: &Track| t.clips.iter().map(|c| match &c.source {
        ClipSource::Media { media_id, .. } => (media_id.clone(), c.start, c.duration),
        _ => panic!(),
    }).collect::<Vec<_>>();
    let videos = |s: &Sequence| s.tracks.iter().filter(|t| t.kind == TrackKind::Video).cloned().collect::<Vec<_>>();
    for ids in [[&rec, &rec_a], [&rec_a, &rec]] {
        let g = group(&ids);
        let v = videos(&g);
        assert_eq!(v.iter().map(&clips).collect::<Vec<_>>(), vec![vec![(rec.clone(), r(0), r(10))], vec![(rec_a.clone(), r(0), r(9))]]);
        assert_eq!(v[0].matte, Some(TrackMatte { track_id: v[1].id.clone(), mode: MatteMode::LumaOnBlack }));
        assert!(v[1].matte.is_none());
        // 本体・音声・マットは一緒に動くようにリンクする
        let links: Vec<_> = g.tracks.iter().flat_map(|t| &t.clips).map(|c| c.link.clone()).collect();
        assert!(links.len() == 3 && links[0].is_some() && links.iter().all(|l| *l == links[0]), "{links:?}");
    }
    // マットのない素材と混ぜる (別のフォルダの同じ名前のマットは、ただの素材)
    let g = group(&[&other, &rec, &rec_a, &far]);
    let v = videos(&g);
    assert_eq!(v.iter().map(&clips).collect::<Vec<_>>(), vec![vec![(other.clone(), r(0), r(4)), (far.clone(), r(14), r(4))], vec![(rec.clone(), r(4), r(10))], vec![(rec_a.clone(), r(4), r(9))]]);
    assert_eq!(v.iter().map(|t| t.matte.as_ref().map(|m| m.track_id.clone())).collect::<Vec<_>>(), vec![None, Some(v[2].id.clone()), None]);
    // 組がなければ、これまでどおり 1 本のトラックに並べる
    let g = group(&[&rec, &other]);
    assert!(videos(&g).len() == 1 && videos(&g)[0].matte.is_none());
    // マットだけなら普通の素材
    let g = group(&[&rec_a, &other]);
    assert_eq!(clips(&videos(&g)[0]).len(), 2);
}

/// マットだけ最後の数フレームが短い (長い) 録画: グループを作るときも、まとめるときも、マットは本体と同じ長さにする
#[test]
fn alpha_matte_covers_the_last_frame() {
    // 5 フレームまでの不足は延ばす。それより短いものはそのまま
    for (frames, want) in [(299, 300), (295, 300), (294, 294), (301, 300)] {
        let mut ed = Editor::new(Project::new("p", SequenceSettings { frame_rate: r(30), ..Default::default() }));
        let mut add = |path: &str, frames: i64| {
            let info = MediaInfo { video_tracks: vec![], duration: Rational::new(frames, 30), video: Some(video(1920, 1080)), audio: vec![] };
            ed.apply(Command::AddMedia { path: path.into(), info: Some(info), proxy: None, fingerprint: None }).unwrap().created[0].clone()
        };
        let (rec, rec_a) = (add("C:/v/rec.mp4", 300), add("C:/v/rec.alpha.mp4", frames));
        let lens = |ed: &Editor, g: &str| ed.project.sequence(g).unwrap().tracks.iter().filter(|t| t.kind == TrackKind::Video).map(|t| t.clips.iter().map(|c| (c.start, c.duration)).collect::<Vec<_>>()).collect::<Vec<_>>();
        let g = ed.apply(Command::CreateGroup { name: "g".into(), media_ids: vec![rec.clone(), rec_a.clone()], settings: None }).unwrap().created[0].clone();
        assert_eq!(lens(&ed, &g), vec![vec![(r(0), r(10))], vec![(r(0), Rational::new(want, 30))]], "作る {frames}");
        if frames > 300 {
            continue; // まとめるときは、置いてあるクリップを短くはしない
        }
        let s = ed.apply(Command::CreateTimeline { name: "t".into(), settings: None }).unwrap().created[0].clone();
        let ids: Vec<String> = [(&rec, 300), (&rec_a, frames)]
            .into_iter()
            .map(|(m, n)| {
                let t = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Video, name: String::new() }).unwrap().created[0].clone();
                let source = ClipSource::Media { media_id: m.clone(), stream_index: None };
                ed.apply(Command::AddClip { timeline_id: s.clone(), track_id: t, source, start: r(5), source_in: r(0), duration: Rational::new(n, 30), link: None }).unwrap().created[0].clone()
            })
            .collect();
        let g = ed.apply(Command::GroupClips { timeline_id: s, clip_ids: ids, name: "g".into() }).unwrap().created[0].clone();
        assert_eq!(lens(&ed, &g), vec![vec![(r(0), r(10))], vec![(r(0), Rational::new(want, 30))]], "まとめる {frames}");
    }
}

/// タイムラインに重ねた本体とアルファマットを「グループにまとめる」と、グループの中でトラックマットになる
#[test]
fn group_clips_sets_alpha_matte() {
    let mut ed = Editor::new(Project::new("p", SequenceSettings { frame_rate: r(30), ..Default::default() }));
    let mut add = |path: &str| {
        let info = MediaInfo { video_tracks: vec![], duration: r(10), video: Some(video(1920, 1080)), audio: vec![] };
        ed.apply(Command::AddMedia { path: path.into(), info: Some(info), proxy: None, fingerprint: None }).unwrap().created[0].clone()
    };
    let (rec, rec_a, bg) = (add("C:/v/rec.mp4"), add("C:/v/rec.alpha.mp4"), add("C:/v/bg.mp4"));
    let s = ed.apply(Command::CreateTimeline { name: "t".into(), settings: None }).unwrap().created[0].clone();
    let mut put = |m: &String, at: i64| {
        let t = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Video, name: String::new() }).unwrap().created[0].clone();
        ed.apply(Command::AddClip { timeline_id: s.clone(), track_id: t, source: ClipSource::Media { media_id: m.clone(), stream_index: None }, start: r(at), source_in: r(0), duration: r(10), link: None }).unwrap().created[0].clone()
    };
    let ids = vec![put(&bg, 5), put(&rec, 5), put(&rec_a, 5)];
    let mut group = |ids: Vec<String>| {
        let g = ed.apply(Command::GroupClips { timeline_id: s.clone(), clip_ids: ids, name: "g".into() }).unwrap().created[0].clone();
        let t = ed.project.sequence(&g).unwrap().tracks.clone();
        ed.undo();
        t
    };
    let t = group(ids.clone());
    assert_eq!(t[1].matte, Some(TrackMatte { track_id: t[2].id.clone(), mode: MatteMode::LumaOnBlack }));
    assert!(t[0].matte.is_none() && t[2].matte.is_none());
    // 本体がなければ設定しない
    assert!(group(vec![ids[0].clone(), ids[2].clone()]).iter().all(|t| t.matte.is_none()));
}

/// A29: 映像を「1 本を選ぶ」にしても、マルチカメラの中のアングルの音声トラックは空にしない
#[test]
fn a29_one_video_track_keeps_multicam_audio() {
    let mut t = setup(false);
    let m = t.ed.apply(Command::AddMedia { path: "two.ts".into(), info: Some(two_program_info()), proxy: None, fingerprint: None }).unwrap().created[0].clone();
    let mc = t.ed.apply(Command::CreateMulticam { name: "mc".into(), angles: vec![command::NewAngle { media_id: m.clone(), name: None, offset: r(0), vr: None }], settings: None }).unwrap().created[0].clone();
    let audio = |ed: &Editor| ed.project.sequence(&mc).unwrap().tracks.iter().filter(|t| t.kind == TrackKind::Audio).map(|t| t.clips.len()).collect::<Vec<_>>();
    let before = audio(&t.ed);
    assert_eq!(before, vec![1, 1]);
    t.ed.apply(Command::SetMediaFx { media_id: m.clone(), fx: SourceFx { one_video_track: true, ..Default::default() }, video: None }).unwrap();
    assert_eq!(audio(&t.ed), before);
    // 1 本にしたあとで作るマルチカメラは、音声も 1 本
    let mc2 = t.ed.apply(Command::CreateMulticam { name: "mc2".into(), angles: vec![command::NewAngle { media_id: m, name: None, offset: r(0), vr: None }], settings: None }).unwrap().created[0].clone();
    assert_eq!(t.ed.project.sequence(&mc2).unwrap().tracks.iter().filter(|t| t.kind == TrackKind::Audio).count(), 1);
}

/// A62: 分割・トリム・速度の変更で短くなったクリップのトランジションは、クリップの長さ (切れ目では前後の短い方) に詰める
#[test]
fn a62_transitions_fit_after_split_trim_speed() {
    let mut t = setup(false);
    let _p = t.clip(0, 10);
    let c = t.clip(10, 10);
    let cross = |d: i64| Some(Transition { kind: TransitionKind::CrossDissolve, duration: r(d) });
    t.ed.apply(Command::SetClipTransition { timeline_id: t.s.clone(), clip_id: c.clone(), edge: TransitionEdge::In, audio: false, transition: cross(2) }).unwrap();
    t.ed.apply(Command::SetClipTransition { timeline_id: t.s.clone(), clip_id: c.clone(), edge: TransitionEdge::Out, audio: false, transition: cross(3) }).unwrap();
    // 10.5 秒で分割: 左 [10, 10.5] の頭のトランジションは 0.5 秒に
    t.ed.apply(Command::SplitClip { timeline_id: t.s.clone(), clip_id: c.clone(), at: Rational::new(21, 2) }).unwrap();
    assert_eq!(t.get(&c).transition_in.unwrap().duration, Rational::new(1, 2));
    // 右側の末尾のフェードアウト (3 秒) は、右側を 1 秒にトリムすると 1 秒に
    let right = t.seq().tracks[0].clips[2].id.clone();
    t.ed.apply(Command::TrimClip { timeline_id: t.s.clone(), clip_id: right.clone(), start: None, source_in: None, duration: Some(r(1)) }).unwrap();
    assert_eq!(t.get(&right).transition_out.unwrap().duration, r(1));
    // 速度を 4 倍にして長さが 1/4 になったら、それに合わせる
    t.ed.apply(Command::SetClipSpeed { timeline_id: t.s.clone(), clip_ids: vec![right.clone()], speed: r(4), change_pitch: false, ripple: false, keep_duration: false, linked: true }).unwrap();
    let k = t.get(&right);
    assert!(k.transition_out.unwrap().duration <= k.duration, "{:?} {:?}", k.transition_out, k.duration);
    // 前のクリップより長い切れ目のトランジションは付けられない
    assert!(t.ed.apply(Command::SetClipTransition { timeline_id: t.s.clone(), clip_id: c, edge: TransitionEdge::In, audio: false, transition: cross(1) }).is_err());
}
