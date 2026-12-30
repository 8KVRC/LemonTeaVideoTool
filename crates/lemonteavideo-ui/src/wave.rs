//! 拡大できる波形（`lemonteavideo_media::wave`）を描く。画面の画素 1 列ごとに最小から最大までの縦の線を並べ、サンプルが見えるまで拡大したら、点をつなぐ。

use egui::{Color32, Mesh, Painter, Pos2, Rect, Shape, Stroke, pos2};
use lemonteavideo_media::wave::{BIN, Detail, Wave};

/// `rect` に、チャンネル `ch` のサンプル `from`〜`to` を描く。`gain` は振幅の倍率、`color` はサンプルの位置から決める色
#[allow(clippy::too_many_arguments)]
pub fn paint(p: &Painter, rect: Rect, w: &Wave, ch: usize, (from, to): (f64, f64), detail: Option<&Detail>, gain: f32, color: &dyn Fn(f64) -> Color32) {
    let ppp = p.pixels_per_point();
    let n = (rect.width() * ppp).round().max(1.0) as usize;
    let per = (to - from) / n as f64;
    if !(per > 0.0) || w.channels == 0 {
        return;
    }
    let y = |v: f32| rect.center().y - (v * gain).clamp(-1.0, 1.0) * rect.height() * 0.5;
    let detail = detail.filter(|_| per < BIN as f64);
    if let Some(d) = detail.filter(|_| per < 0.5) {
        return dots(p, rect, d, ch, (from, to), &y, color);
    }
    let px = 1.0 / ppp;
    let mut mesh = Mesh::default();
    let mut last: Option<(f32, f32)> = None;
    for i in 0..n {
        let (a, b) = (from + i as f64 * per, from + (i + 1) as f64 * per);
        let got = match detail {
            Some(d) => span(d, ch, a, b),
            None => w.range(ch, a, b).map(|[lo, hi]| (lo as f32 / 32767.0, hi as f32 / 32767.0)),
        };
        let Some((lo, hi)) = got else {
            last = None;
            continue;
        };
        // となりの列とつながるように
        let (mut top, mut bottom) = (y(hi), y(lo));
        if let Some((t, b)) = last {
            (top, bottom) = (top.min(b), bottom.max(t));
        }
        last = Some((y(hi), y(lo)));
        if bottom - top < px {
            let m = (top + bottom) * 0.5;
            (top, bottom) = (m - px * 0.5, m + px * 0.5);
        }
        let x = rect.left() + i as f32 * px;
        mesh.add_colored_rect(Rect::from_min_max(pos2(x, top), pos2(x + px, bottom)), color((a + b) * 0.5));
    }
    p.add(Shape::mesh(mesh));
}

fn span(d: &Detail, ch: usize, a: f64, b: f64) -> Option<(f32, f32)> {
    let c = ch.min(d.channels.max(1) - 1);
    let (i, j) = ((a.floor() as i64 - d.from).max(0), (b.ceil() as i64 - d.from).min(d.frames()));
    let v = (i..j).map(|k| d.data[k as usize * d.channels + c]);
    v.fold(None, |r: Option<(f32, f32)>, x| Some(r.map_or((x, x), |(lo, hi)| (lo.min(x), hi.max(x)))))
}

fn dots(p: &Painter, rect: Rect, d: &Detail, ch: usize, (from, to): (f64, f64), y: &dyn Fn(f32) -> f32, color: &dyn Fn(f64) -> Color32) {
    let c = ch.min(d.channels.max(1) - 1);
    let step = rect.width() as f64 / (to - from);
    let (i, j) = ((from.floor() as i64 - 1).max(d.from), (to.ceil() as i64 + 1).min(d.from + d.frames() - 1));
    let at = |k: i64| pos2(rect.left() + ((k as f64 - from) * step) as f32, y(d.data[(k - d.from) as usize * d.channels + c]));
    let line: Vec<Pos2> = (i..=j).map(at).collect();
    if line.is_empty() {
        return;
    }
    let col = color((from + to) * 0.5);
    if step >= 6.0 {
        let r = (step as f32 * 0.18).clamp(1.5, 3.5);
        line.iter().for_each(|q| {
            p.circle_filled(*q, r, col);
        });
    }
    p.add(Shape::line(line, Stroke::new(1.2, col)));
}
