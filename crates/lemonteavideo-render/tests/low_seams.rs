//! 全体のかみ合わせの調査 (docs/INTEGRATION_AUDIT.md) の「低」の、タイムラインの映像の評価の試験。番号 (A107 など) は調査の番号

use lemonteavideo_core::command::{Command, Editor, TransitionEdge};
use lemonteavideo_core::*;
use lemonteavideo_render::timeline::{LayerContent, TimelineView};

/// A107: マットに使うトラックの「黒を経由」の単色はマットに入れない (入れると切れ目の中央でマットが全面になる)。
/// 表示するトラックの単色はそのまま
#[test]
fn a107_dip_solid_is_not_in_matte() {
    let r = Rational::integer;
    let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
    let seq = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: None }).unwrap().created[0].clone();
    let track = |ed: &mut Editor, name: &str| ed.apply(Command::AddTrack { timeline_id: seq.clone(), kind: TrackKind::Video, name: name.into() }).unwrap().created[0].clone();
    let (v1, v2) = (track(&mut ed, "V1"), track(&mut ed, "V2"));
    let text = |ed: &mut Editor, tr: &str, start: i64| {
        let src = ClipSource::Text { text: "A".into(), style: Default::default() };
        ed.apply(Command::AddClip { timeline_id: seq.clone(), track_id: tr.into(), source: src, start: r(start), source_in: r(0), duration: r(4), link: None }).unwrap().created[0].clone()
    };
    // V1 (見せる側) と、V2 (マット) の文字 2 本を接して置き、切れ目に黒を経由
    text(&mut ed, &v1, 0);
    text(&mut ed, &v1, 4);
    text(&mut ed, &v2, 0);
    let b = text(&mut ed, &v2, 4);
    let dip = Some(Transition { kind: TransitionKind::DipToBlack, duration: r(2) });
    ed.apply(Command::SetClipTransition { timeline_id: seq.clone(), clip_id: b, edge: TransitionEdge::In, audio: false, transition: dip }).unwrap();
    ed.apply(Command::SetTrackMatte { timeline_id: seq.clone(), track_id: v1.clone(), matte: Some(TrackMatte { track_id: v2.clone(), mode: MatteMode::Alpha }) }).unwrap();
    let v = TimelineView::new(&ed.project, &seq).unwrap();
    let f = v.frame_at(4.0);
    let (m, _) = f.iter().find(|x| x.track_id == v1).unwrap().matte.as_ref().unwrap();
    assert!(!m.iter().any(|l| matches!(l.content, LayerContent::Solid(_))), "マットに黒の単色が入っている");
    // マットのトラックを外せば、表示のときは黒の単色がある (経由の黒はそのまま)
    ed.apply(Command::SetTrackMatte { timeline_id: seq.clone(), track_id: v1.clone(), matte: None }).unwrap();
    let v = TimelineView::new(&ed.project, &seq).unwrap();
    let f = v.frame_at(4.0);
    assert!(f.iter().find(|x| x.track_id == v2).unwrap().layers.iter().any(|l| matches!(l.content, LayerContent::Solid(_))));
}

/// A84: SDR と HDR の間の白は、静止画・文字の変換 (`hdr::Converter`) と色の管理 (`grade`) で同じ 203 nits (BT.2408)。
/// PQ のタイムラインで sRGB の画像と、色の管理をした sRGB のクリップが同じ明るさになる。SDR のタイムラインに置いた PQ も同じ白
#[test]
fn a84_sdr_white_is_203_nits_in_both_paths() {
    use lemonteavideo_core::color::{InputSpace, OutputTransform, WorkingSpace};
    use lemonteavideo_core::grade::{GradeContext, compile, pq_to_nits};
    use lemonteavideo_media::still::{Primaries, Trc};
    use lemonteavideo_render::hdr::{Converter, Target};
    // PQ のタイムライン: SDR (sRGB) の白は 203 nits、中間の値も同じ
    let still = Converter::new(Trc::Sdr, Primaries::Bt709, Target::of(ColorSpace::Bt2020Pq));
    let cc = ColorCorrection { input: InputSpace::Srgb, ..Default::default() };
    let g = compile(&cc, &GradeContext { timeline: ColorSpace::Bt2020Pq, working: WorkingSpace::AcesCct, ..Default::default() });
    for x in [1.0f64, 0.5, 0.2] {
        let a = still.convert([x; 3])[1];
        let b = g.apply([x as f32; 3])[1] as f64;
        assert!((a - b).abs() < 3e-3, "sRGB {x}: 静止画 {a} ({:.1} nits) / 色の管理 {b} ({:.1} nits)", pq_to_nits(a), pq_to_nits(b));
    }
    assert!((pq_to_nits(g.apply([1.0; 3])[1] as f64) - 203.0).abs() < 2.0);
    // SDR のタイムライン: PQ の 203 nits が白 1.0、100 nits も近い値 (曲線は静止画が sRGB、動画が 2.4 乗なので少しだけ違う)
    let pq = |n: f64| lemonteavideo_core::grade::pq_encode(n as f32);
    let g = compile(&ColorCorrection { input: InputSpace::Rec2100Pq, ..Default::default() }, &GradeContext { timeline: ColorSpace::Bt709, working: WorkingSpace::AcesCct, output: OutputTransform::Clip, ..Default::default() });
    let w = g.apply([pq(203.0); 3])[1];
    assert!((w - 1.0).abs() < 5e-3, "PQ の 203 nits → {w}");
    let still = Converter::new(Trc::Pq, Primaries::Bt2020, Target::of(ColorSpace::Bt709));
    let a = still.convert([pq(100.0) as f64; 3])[1];
    let b = g.apply([pq(100.0); 3])[1] as f64;
    assert!((a - b).abs() < 0.02, "PQ の 100 nits: 静止画 {a} / 色の管理 {b}");
}
