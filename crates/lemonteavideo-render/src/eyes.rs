//! 立体の VR のタイムラインで、絵の形を変える処理を片目ずつ掛ける（`LayerContent::Eye`）。
//!
//! 立体の VR の絵は、1 枚の中に両目の絵が並んでいる（左右か上下の半分ずつ）。画面の全体にぼかし・ワイプ・拡大などを掛けると、両目の絵の境を
//! またいでしまう（もう片方の目の絵がにじみ出る・片方の目だけ先に切り替わる）。そこで、そうした処理の掛かるトラックは、片目の大きさの画面 2 つに
//! 分けて合成し（エフェクト・変形・トランジション・色補正の窓は、その中で普通の動画と同じに掛かる）、できた 2 枚を元の並びに置く（`split`）。
//! 掛からないトラックは、両目をまとめて合成する（軽い）。平らな絵（文字など）は、空間に浮かぶ画面の中で処理してから貼るので（`crate::sphere`）、
//! もともと片目ずつになっている。
//!
//! 動きを見せるトランジション（ハート・ページめくりなど）は、VR の映像では、正面の見える範囲で動かす（`in_view`）。180 度・360 度の全体に
//! 広げると、ゴーグルで一度に見えるのはそのごく一部なので、何が起きているのか分からない。範囲の外には、同じ場面の続きを描く（`crate::wide`）。

use crate::sphere::Map;
use crate::timeline::{Layer, LayerContent, TrackFrame};
use crate::wide::View;
use lemonteavideo_core::effects::EffectKind;
use lemonteavideo_core::vr::{Eyes, VrView};
use lemonteavideo_core::{BlendMode, SequenceSettings, Transform};

/// 動きを見せるトランジションを動かす範囲（度。横・縦）: ゴーグルで一度に見える広さ（およそ 100 x 95 度）に収まるくらい
const VIEW: (f64, f64) = (100.0, 84.0);

/// 両目の絵の並びの、横と縦の数
pub(crate) fn grid(eyes: Eyes) -> (u32, u32) {
    match eyes {
        Eyes::One => (1, 1),
        Eyes::LeftRight => (2, 1),
        Eyes::TopBottom => (1, 2),
    }
}

/// 両目の絵が並んだ画像（`iw` x `ih`）の中の、`right` の目の絵の (左, 上, 幅, 高さ)
pub(crate) fn half(eyes: Eyes, right: bool, iw: u32, ih: u32) -> [u32; 4] {
    let (kx, ky) = grid(eyes);
    let (w, h) = ((iw / kx).max(1), (ih / ky).max(1));
    [if right && kx > 1 { iw - w } else { 0 }, if right && ky > 1 { ih - h } else { 0 }, w, h]
}

/// 両目の分の大きさから、片目の分の大きさに（分からないときの (0, 0) はそのまま）
pub(crate) fn one_size(eyes: Eyes, (w, h): (u32, u32)) -> (u32, u32) {
    let (kx, ky) = grid(eyes);
    (w / kx, h / ky)
}

/// VR の絵を貼り直しただけの画面（`TimelineView::vr_screen`）なら、その絵のレイヤー
fn globe(c: &LayerContent) -> Option<&Layer> {
    let LayerContent::Nested { frames, .. } = c else { return None };
    let [TrackFrame { layers, matte: None, .. }] = frames.as_slice() else { return None };
    let [l] = layers.as_slice() else { return None };
    (matches!(l.content, LayerContent::Sphere { map: Map::Globe, .. }) && l.transform.is_none() && l.fx.is_empty()).then_some(l)
}

/// 色補正に「形」（画面の位置で掛かる範囲）があるか
pub(crate) fn windows(c: &lemonteavideo_core::ColorCorrection) -> bool {
    !c.windows.is_empty() || c.nodes.iter().any(|n| !n.windows.is_empty())
}

/// 片目ずつに分けないと、両目の絵の境をまたぐ処理の掛かったレイヤーか
fn needs(l: &Layer) -> bool {
    let moved = |t: &Transform| t.x != 0.0 || t.y != 0.0 || t.rotation_deg % 360.0 != 0.0 || [t.aspect_x, t.aspect_y].iter().any(|a| (t.scale * a - 1.0).abs() > 1e-6);
    let plugins = match globe(&l.content) {
        // 貼り直す前の素材に掛けるもの: 素材が立体のときだけ
        Some(g) => !g.plugins.is_empty() && matches!(&g.content, LayerContent::Sphere { view, .. } if view.kind.eyes() != Eyes::One),
        None => !l.plugins.is_empty(),
    };
    l.region.is_some()
        || l.push != 0.0
        || l.over.is_some()
        || !l.reveal.is_empty()
        || matches!(l.content, LayerContent::Decor { .. })
        || l.fx.iter().any(|e| !e.off && !e.kind.is_text())
        || plugins
        || l.transform.as_ref().is_some_and(moved)
        || l.color.as_ref().is_some_and(windows)
}

/// 両目の絵が並んだ中身を、`right` の目の分だけのものに
fn one_eye(c: &LayerContent, eyes: Eyes, right: bool) -> LayerContent {
    match c {
        LayerContent::Solid(_) | LayerContent::Decor { .. } | LayerContent::Text { .. } | LayerContent::Animation { .. } => c.clone(),
        // 貼り直した絵は、この目の画面に直接貼る
        LayerContent::Nested { frames, width, height } if globe(c).is_some() => {
            let mut frames = frames.clone();
            let l = &mut frames[0].layers[0];
            l.content = one_eye(&l.content, eyes, right);
            let (width, height) = one_size(eyes, (*width, *height));
            LayerContent::Nested { frames, width, height }
        }
        _ => LayerContent::Eye { inner: Box::new(c.clone()), eyes, right },
    }
}

const PLAIN: Transform = Transform { x: 0.0, y: 0.0, scale: 1.0, rotation_deg: 0.0, opacity: 1.0, aspect_x: 1.0, aspect_y: 1.0 };

/// VR の映像どうしの、動きを見せるトランジションの途中か。空間に浮かぶ平らな絵のものは、その画面の中で動く（ここでは見ない）
fn staged(f: &TrackFrame) -> bool {
    let flat = |l: &Layer| matches!(l.content, LayerContent::Sphere { map: Map::Screen { .. }, .. });
    f.layers.iter().any(|l| !l.reveal.is_empty() || l.over.is_some()) && !f.layers.iter().any(flat)
}

/// VR の絵（横 `st.vr` の範囲、縦 180 度。`w` x `h`）の、動きを見せるトランジションの途中のトラック `f` の場面を、正面の見える範囲（`VIEW`）で
/// 動かす: 範囲の中は、そこだけを切り出した普通の動画と同じ動き。外側には、同じ場面の続きを描く（`crate::wide`）。
/// `right`: 立体のときの、右目か。飾りは、置いた平らな絵のはじめの距離（2 m）に見えるように、左右の目でずらす
fn in_view(mut f: TrackFrame, w: u32, h: u32, st: &SequenceSettings, right: Option<bool>) -> TrackFrame {
    let view = view(w, h, st, right);
    f.layers.iter_mut().for_each(|l| put_view(l, view));
    f
}

/// レイヤーの、動きを見せるトランジションの場面を `view` の中で動かす
pub(crate) fn put_view(l: &mut Layer, view: View) {
    if let Some(o) = &mut l.over {
        o.view = Some(view);
    }
    l.reveal.iter_mut().for_each(|r| r.view = Some(view));
    if let LayerContent::Decor { view: v, .. } = &mut l.content {
        *v = Some(view);
    }
}

/// 動きを見せるトランジションを動かす、正面の見える範囲（`in_view`）
pub(crate) fn view(w: u32, h: u32, st: &SequenceSettings, right: Option<bool>) -> View {
    let even = |v: f64| (((v / 2.0).round() as u32) * 2).max(2);
    // 1 度あたりの画素
    let (dx, dy) = (w as f64 / st.vr.span(), h as f64 / 180.0);
    let (vw, vh) = (even(VIEW.0 * dx).min(w) as f64, even(VIEW.1 * dy).min(h) as f64);
    let shift = (VrView::screen().for_eye(right, st.vr_ipd).yaw * dx).round();
    let (x, y) = ((w as f64 - vw) / 2.0 + shift, (h as f64 - vh) / 2.0);
    View { at: [x / w as f64, y / h as f64, (x + vw) / w as f64, (y + vh) / h as f64], around: !st.vr.half() }
}

/// VR のタイムライン（設定 `st`）のトラックの絵 `f` を、VR の絵に合う形に組み直す: 立体で、両目の境をまたぐ処理が掛かっていれば、片目ずつの
/// 画面 2 つに分ける。動きを見せるトランジションは、正面の見える範囲に
pub(crate) fn split(f: TrackFrame, st: &SequenceSettings) -> TrackFrame {
    let eyes = st.vr.eyes();
    let moving = st.vr.is_vr() && staged(&f);
    if eyes == Eyes::One {
        return if moving { in_view(f, st.width, st.height, st, None) } else { f };
    }
    if !moving && !f.layers.iter().chain(f.matte.iter().flat_map(|(m, _)| m)).any(needs) {
        return f;
    }
    let Some(main) = crate::compose::main_layer(&f).or(f.layers.first()).cloned() else { return f };
    let (width, height) = one_size(eyes, (st.width, st.height));
    // 下のトラックとの重ね方（合成モード・下の映像を読む文字）は、できた画面のほうに
    let below = |e: &lemonteavideo_core::VideoEffect| e.kind == EffectKind::TextBackdrop;
    let side = |right: bool| {
        let one = |l: &Layer| Layer {
            content: one_eye(&l.content, eyes, right),
            push: l.push * width as f64 / st.width.max(1) as f64,
            fx: l.fx.iter().filter(|e| !below(e)).cloned().collect(),
            blend: BlendMode::default(),
            ..l.clone()
        };
        let inner = TrackFrame {
            track_id: f.track_id.clone(),
            layers: f.layers.iter().map(one).collect(),
            matte: f.matte.as_ref().map(|(m, mode)| (m.iter().map(one).collect(), *mode)),
        };
        let inner = if moving { in_view(inner, width, height, st, Some(right)) } else { inner };
        let at = if right { 0.5 } else { -0.5 };
        let (kx, ky) = grid(eyes);
        Layer {
            content: LayerContent::Nested { frames: vec![inner], width, height },
            transform: Some(Transform { x: if kx > 1 { at * width as f64 } else { 0.0 }, y: if ky > 1 { at * height as f64 } else { 0.0 }, ..PLAIN }),
            weight: 1.0,
            region: None,
            push: 0.0,
            over: None,
            reveal: Vec::new(), own: None,
            color: None,
            key: None,
            plugins: Vec::new(),
            fx: main.fx.iter().filter(|e| below(e)).cloned().collect(),
            ..main.clone()
        }
    };
    TrackFrame { layers: vec![side(false), side(true)], track_id: f.track_id.clone(), matte: None }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn halves() {
        assert_eq!(half(Eyes::LeftRight, false, 100, 40), [0, 0, 50, 40]);
        assert_eq!(half(Eyes::LeftRight, true, 100, 40), [50, 0, 50, 40]);
        assert_eq!(half(Eyes::TopBottom, true, 100, 40), [0, 20, 100, 20]);
        assert_eq!(half(Eyes::One, true, 100, 40), [0, 0, 100, 40]);
        assert_eq!((one_size(Eyes::LeftRight, (0, 0)), one_size(Eyes::TopBottom, (8, 6))), ((0, 0), (8, 3)));
    }

    /// 境をまたぐ処理のあるトラックだけを分ける。下のトラックとの重ね方は外に、マットと重みは中に残す。平らなタイムラインと立体でない VR では分けない
    #[test]
    fn splits_only_when_needed() {
        use lemonteavideo_core::vr::Vr;
        let plain = |weight: f32| Layer {
            content: LayerContent::Media { media_id: "m".into(), time: 0.0, still: false, native: 1.0 },
            transform: None,
            weight,
            clip_id: "c".into(),
            region: None,
            push: 0.0,
            over: None,
            reveal: Vec::new(), own: None,
            color: None,
            key: None,
            grade_ctx: Default::default(),
            plugins: Vec::new(),
            fx: Vec::new(),
            blend: BlendMode::Screen,
            local: 0.0,
        };
        let frame = |l: Layer, matte: Option<Layer>| TrackFrame { track_id: "t".into(), layers: vec![l, Layer { blend: BlendMode::Screen, ..plain(0.25) }], matte: matte.map(|m| (vec![m], lemonteavideo_core::MatteMode::Alpha)) };
        let st = |vr: Vr| SequenceSettings { width: 800, height: 400, vr, ..Default::default() };
        let faded = Transform { x: 0.0, y: 0.0, scale: 1.0, rotation_deg: 0.0, opacity: 0.5, aspect_x: 1.0, aspect_y: 1.0 };
        let still = frame(Layer { transform: Some(faded.clone()), ..plain(0.75) }, Some(plain(1.0)));
        assert_eq!(split(still.clone(), &st(Vr::HalfLeftRight)), still, "不透明度・重みだけなら分けない");
        let moved = frame(Layer { transform: Some(Transform { x: 10.0, ..faded }), ..plain(0.75) }, Some(plain(1.0)));
        for vr in [Vr::Flat, Vr::Full, Vr::Half] {
            assert_eq!(split(moved.clone(), &st(vr)), moved);
        }
        let out = split(moved.clone(), &st(Vr::HalfLeftRight));
        assert!(out.matte.is_none() && out.layers.len() == 2);
        for (l, x) in out.layers.iter().zip([-200.0, 200.0]) {
            assert!(l.blend == BlendMode::Screen && l.weight == 1.0 && l.transform.as_ref().is_some_and(|t| (t.x, t.y, t.scale) == (x, 0.0, 1.0)));
            let LayerContent::Nested { frames, width: 400, height: 400 } = &l.content else { panic!("{:?}", l.content) };
            let f = &frames[0];
            assert!(f.layers.iter().all(|l| l.blend == BlendMode::default() && matches!(&l.content, LayerContent::Eye { right, .. } if *right == (x > 0.0))));
            assert!(f.layers[0].weight == 0.75 && f.layers[0].transform.as_ref().is_some_and(|t| t.x == 10.0) && f.matte.is_some());
        }
        // マットのほうだけに処理があっても分ける
        let matte = frame(plain(1.0), Some(Layer { push: 80.0, ..plain(1.0) }));
        let out = split(matte, &st(Vr::FullTopBottom));
        let LayerContent::Nested { frames, width: 800, height: 200 } = &out.layers[1].content else { panic!() };
        assert_eq!(frames[0].matte.as_ref().unwrap().0[0].push, 80.0);
    }
}
