//! 文字のアニメーション（まとまりごとに描く文字）: 縁取りがとなりの字に重なる所を足し込まない。
//! 一番下のトラックでも、上のトラックと同じ絵になる（一番下は「足し込み」で描いていて、重なる所が明るくなっていた）

use lemonteavideo_core::command::{Command, Editor};
use lemonteavideo_core::effects::{EffectKind, VideoEffect};
use lemonteavideo_core::*;
use lemonteavideo_render::compose::Compositor;
use lemonteavideo_render::timeline::TimelineView;

#[test]
fn overlapping_units_are_not_added() {
    let (w, h) = (640, 360);
    let st = SequenceSettings { width: w, height: h, frame_rate: Rational::integer(30), edit_extended: true, color_extended: true, ..Default::default() };
    // `under` = 下のトラックに（見えない）黒い点を置く
    let project = |under: bool| {
        let mut ed = Editor::new(Project::new("t", st.clone()));
        let tl = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: Some(st.clone()) }).unwrap().created[0].clone();
        let mut add = |name: &str, source: ClipSource| {
            let vt = ed.apply(Command::AddTrack { timeline_id: tl.clone(), kind: TrackKind::Video, name: name.into() }).unwrap().created[0].clone();
            ed.apply(Command::AddClip { timeline_id: tl.clone(), track_id: vt, source, start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::integer(4), link: None }).unwrap().created[0].clone()
        };
        if under {
            add("V1", ClipSource::Text { text: ".".into(), style: TextStyle { size: 10.0, color: "#000000".into(), outline_width: 0.0, x: -300.0, ..Default::default() } });
        }
        let style = TextStyle { size: 90.0, color: "#808080".into(), outline_color: "#606060".into(), outline_width: 24.0, ..Default::default() };
        let c = add("V2", ClipSource::Text { text: "MWMW".into(), style });
        ed.apply(Command::SetClipEffects { timeline_id: tl.clone(), clip_id: c, effects: vec![VideoEffect::new(EffectKind::TextAnimate, 0)] }).unwrap();
        (ed.project, tl)
    };
    let mut pics: Vec<Vec<u8>> = Vec::new();
    let mut gpu = lemonteavideo_render::gpu::Gpu::headless().ok().map(|g| lemonteavideo_render::gpu::GpuCompositor::new(g, w, h, 640, false, Box::new(|_: &str| None)).unwrap());
    for under in [true, false] {
        let (p, tl) = project(under);
        let f = TimelineView::new(&p, &tl).unwrap().frame_at(2.0);
        let mut a = Vec::new();
        Compositor::new(w, h, 640, false, Box::new(|_: &str| None)).render_rgba(&f, &mut a).unwrap();
        pics.push(a);
        if let Some(g) = &mut gpu {
            let mut b = Vec::new();
            g.render_rgba(&f, &mut b).unwrap();
            pics.push(b);
        }
    }
    for a in &pics {
        let max = a.chunks(4).map(|p| p[0].max(p[1]).max(p[2])).max().unwrap();
        assert!((120..=130).contains(&max), "重なる所が明るい: {max}");
        let d = a.chunks(4).zip(pics[0].chunks(4)).map(|(x, y)| (0..3).map(|k| x[k].abs_diff(y[k])).max().unwrap()).max().unwrap();
        assert!(d <= 3, "置く場所・合成のしかたで絵が違う: {d}");
    }
}
