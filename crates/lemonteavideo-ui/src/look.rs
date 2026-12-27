//! VR の動画 (180 度・360 度) を、中から見回す表示 (動画編集・高速編集のプレビューで共通)。
//!
//! 正距円筒の絵を、見る人を囲む球の内側に貼ったものとして、向きと画角で見える所だけを描く。球を細かい網目に分け、網目の点ごとに
//! 画面の位置を計算して、絵を貼った三角形で egui に渡す。
//! - 向きを変えても、合成も読み込みもし直さない (ドラッグにすぐ追従する)
//! - 絵の作り方 (GPU・CPU の合成、プロキシ) によらない
//! - 網目を画面ではなく球の上で切るので、360 度の継ぎ目と真上・真下でも乱れない

use eframe::egui;
use egui::{Color32, Mesh, Pos2, Rect, Sense, TextureId, epaint::Vertex, pos2, vec2};
use lemonteavideo_core::vr::{Eyes, Vr, VrView};

/// 立体の動画で、どちらの目の絵を見るか
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Eye {
    #[default]
    Left,
    Right,
    /// 左目を赤、右目を青緑にして重ねる (赤青のメガネで立体に見える)
    Both,
}

const FOV: f32 = 90.0;
/// 選べる画角
const FOV_RANGE: (f32, f32) = (30.0, 120.0);
/// 画角を変えてから、絵の大きさを合わせ直すまでの秒数 (大きさを変えると読み込みを開き直すので、回している間は待つ)
const SETTLE: f64 = 0.4;
/// 向きと画角の表示を残す秒数
const NOTE: f64 = 1.5;

/// 見回しの状態。表示だけのもので、プロジェクトにも書き出しにも入らない
#[derive(Clone, Copy, Debug)]
pub struct Look {
    /// 見回す表示にしているか (VR の動画のときだけ効く)
    pub on: bool,
    pub eye: Eye,
    /// 向き (度)。右と上が正
    pub yaw: f32,
    pub pitch: f32,
    /// 画面の長い方の辺の画角 (度)
    pub fov: f32,
    /// 絵の大きさを決めた画角
    sized: f32,
    /// 最後に向きか画角を変えた時刻
    moved: f64,
    /// 最後に描いた、見回す所と切り替えのボタンの場所 (自己テストのマウスの操作用)
    pub places: [Rect; 2],
}

impl Default for Look {
    fn default() -> Self {
        Look { on: false, eye: Eye::Left, yaw: 0.0, pitch: 0.0, fov: FOV, sized: FOV, moved: f64::MIN, places: [Rect::NOTHING; 2] }
    }
}

/// 画面の中心から見る人までの距離 (画素)
fn focal(view: egui::Vec2, fov: f32) -> f32 {
    view.max_elem() / 2.0 / (fov / 2.0).to_radians().tan()
}

impl Look {
    /// 自己テストの引数 (右,上,画角[,left|right|both]) から
    pub fn from_arg(s: &str) -> Look {
        let mut l = Look { on: true, ..Default::default() };
        for (i, p) in s.split(',').enumerate() {
            match (i, p.trim(), p.trim().parse::<f32>()) {
                (0, _, Ok(v)) => l.yaw = v,
                (1, _, Ok(v)) => l.pitch = v,
                (2, _, Ok(v)) => (l.fov, l.sized) = (v, v),
                (_, "right", _) => l.eye = Eye::Right,
                (_, "both", _) => l.eye = Eye::Both,
                _ => {}
            }
        }
        l
    }

    /// この動画を、見回す表示にするか
    pub fn active(&self, vr: Vr) -> bool {
        self.on && vr.is_vr()
    }

    /// 正面に戻す (平面か見回すか、どちらの目かは変えない)
    pub fn front(&mut self) {
        (self.yaw, self.pitch, self.fov) = (0.0, 0.0, FOV);
    }

    /// 見回す表示を粗くしないために要る、絵全体の横の画素数。`view` は表示の大きさ (画素)
    pub fn need_width(&self, vr: Vr, view: egui::Vec2) -> f32 {
        let turn = std::f32::consts::TAU * focal(view, self.sized);
        turn * if vr.half() { 0.5 } else { 1.0 } * if vr.eyes() == Eyes::LeftRight { 2.0 } else { 1.0 }
    }

    /// `rect` いっぱいに見回した絵を描き、ドラッグで向き、ホイールで画角、ダブルクリックで正面に戻す。
    /// `size` は絵の大きさ (画素)。向きを決める操作は、絵がまだないときも効く
    pub fn show(&mut self, ui: &mut egui::Ui, rect: Rect, vr: Vr, picture: Option<(TextureId, [usize; 2])>) {
        let resp = ui.interact(rect, egui::Id::unique("vr-look"), Sense::click_and_drag());
        self.places[0] = rect;
        let now = ui.input(|i| i.time);
        let mut moved = false;
        if resp.dragged() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
            if resp.drag_delta() != egui::Vec2::ZERO {
                self.turn(vr, resp.drag_delta(), 0.0, 1.0, rect);
                moved = true;
            }
        } else if resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
        }
        if resp.contains_pointer() {
            let (wheel, zoom) = ui.input(|i| (i.smooth_scroll_delta.y, i.zoom_delta()));
            if wheel != 0.0 || zoom != 1.0 {
                self.turn(vr, egui::Vec2::ZERO, wheel, zoom, rect);
                moved = true;
            }
        }
        if resp.double_clicked() {
            self.front();
            moved = true;
        }
        self.keep_inside(vr);
        if moved {
            self.moved = now;
        }
        let since = now - self.moved;
        if since >= SETTLE {
            self.sized = self.fov;
        } else {
            ui.ctx().request_repaint_after_secs((SETTLE - since) as f32);
        }
        let p = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
        if let Some((id, size)) = picture {
            let draw = |right: bool, tint: Color32| {
                p.add(mesh(id, size, &self.view(vr, right), rect, tint));
            };
            match self.eye {
                Eye::Both if vr.eyes() != Eyes::One => {
                    // 黒の上に、赤と青緑を足し合わせる
                    p.rect_filled(rect, 0.0, Color32::BLACK);
                    draw(false, Color32::from_rgb_additive(255, 0, 0));
                    draw(true, Color32::from_rgb_additive(0, 255, 255));
                }
                e => draw(e == Eye::Right, Color32::WHITE),
            }
        }
        if since < NOTE {
            note(&p, rect, &self.view(vr, false));
            ui.ctx().request_repaint_after_secs((NOTE - since) as f32);
        }
    }

    fn turn(&mut self, vr: Vr, drag: egui::Vec2, wheel: f32, zoom: f32, rect: Rect) {
        let v = moved(&self.view(vr, false), drag, wheel, zoom, focal(rect.size(), self.fov));
        (self.yaw, self.pitch, self.fov) = (v.yaw as f32, v.pitch as f32, v.fov as f32);
    }

    /// 向きと画角を、選べる範囲に収める
    fn keep_inside(&mut self, vr: Vr) {
        self.fov = self.fov.clamp(FOV_RANGE.0, FOV_RANGE.1);
        self.pitch = self.pitch.clamp(-90.0, 90.0);
        // 180 度の動画には、後ろの絵がない
        self.yaw = if vr.half() { self.yaw.clamp(-90.0, 90.0) } else { (self.yaw + 180.0).rem_euclid(360.0) - 180.0 };
    }

    /// 平面と見回すの切り替え。`area` の右上に置く (`show` の後に呼ぶ。先に呼ぶと、押してもドラッグになる)
    /// `more`: 見回している間だけ一覧の最後に足す操作。押したら true
    pub fn choice(&mut self, ui: &mut egui::Ui, area: Rect, vr: Vr, more: Option<&str>) -> bool {
        let mut pressed = false;
        let stereo = vr.eyes() != Eyes::One;
        let name = |v: Option<Eye>| match v {
            None => tr!("平面"),
            Some(_) if !stereo => tr!("見回す"),
            Some(Eye::Left) => tr!("見回す (左目)"),
            Some(Eye::Right) => tr!("見回す (右目)"),
            Some(Eye::Both) => tr!("見回す (赤青)"),
        };
        let list = [None, Some(Eye::Left), Some(Eye::Right), Some(Eye::Both)];
        let list = &list[..if stereo { 4 } else { 2 }];
        let font = egui::TextStyle::Button.resolve(ui.style());
        let wide = list.iter().map(|v| ui.painter().layout_no_wrap(name(*v).to_string(), font.clone(), Color32::WHITE).size().x).fold(0.0, f32::max);
        let wide = wide + ui.spacing().button_padding.x * 2.0 + 24.0;
        let at = Rect::from_min_size(pos2((area.right() - wide - 8.0).max(area.left()), area.top() + 8.0), vec2(wide, ui.spacing().interact_size.y));
        let before = self.on.then_some(if stereo { self.eye } else { Eye::Left });
        let mut now = before;
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(at));
        let combo = egui::ComboBox::from_id_salt("vr-look-choice").width(wide).selected_text(name(now)).show_ui(&mut child, |ui| {
            for v in list {
                ui.selectable_value(&mut now, *v, name(*v));
            }
            if let Some(more) = more.filter(|_| self.on) {
                ui.separator();
                pressed = ui.button(more).clicked();
            }
        });
        self.places[1] = combo.response.rect;
        combo.response.on_hover_text(tr!(
            "VR の動画を、中から見回すように表示します (プレビューだけ。書き出しには影響しません)\nドラッグで向き、ホイールで画角を変えます。ダブルクリックで正面に戻ります\n細かい所まで見るときは、プロキシを OFF にしてください"
        ));
        if now != before {
            self.on = now.is_some();
            if let (Some(e), true) = (now, stereo) {
                self.eye = e;
            }
            ui.ctx().request_repaint();
        }
        pressed
    }

    /// 今の向き
    pub fn view(&self, kind: Vr, right_eye: bool) -> VrView {
        VrView { right_eye, yaw: self.yaw as f64, pitch: self.pitch as f64, fov: self.fov as f64, ..VrView::front(kind) }
    }
}

/// ドラッグとホイールで動かしたあとの向きと画角 (`focal` は画面の中心から見る人までの距離。画面の点の単位)
pub fn moved(v: &VrView, drag: egui::Vec2, wheel: f32, zoom: f32, focal: f32) -> VrView {
    let mut v = *v;
    if drag != egui::Vec2::ZERO {
        // つかんだ景色が指についてくる向き (傾いた絵では、絵の縦横に沿って)。上や下を向いているほど、同じ動きで大きく回る
        let (s, c) = v.roll.to_radians().sin_cos();
        let (x, up) = ((drag.x / focal) as f64, (-drag.y / focal) as f64);
        v.yaw -= ((x * c - up * s) / v.pitch.to_radians().cos().max(0.3)).to_degrees();
        v.pitch = (v.pitch - (x * s + up * c).to_degrees()).clamp(-90.0, 90.0);
    }
    v.fov *= (-wheel as f64 / 400.0).exp() / zoom as f64;
    v
}

/// 向きと画角を、画面 `rect` の左下に小さく出す
pub fn note(p: &egui::Painter, rect: Rect, v: &VrView) {
    let mut text = tf!("左右 {}° 上下 {}° 画角 {}°", v.yaw.round() as i32, v.pitch.round() as i32, v.fov.round() as i32);
    if v.roll.round() != 0.0 {
        text += &tf!(" 傾き {}°", v.roll.round() as i32);
    }
    let g = p.layout_no_wrap(text, egui::FontId::proportional(13.0), Color32::WHITE);
    let r = Rect::from_min_size(rect.left_bottom() + vec2(8.0, -8.0 - g.size().y - 6.0), g.size() + vec2(16.0, 6.0));
    p.rect_filled(r, 4.0, Color32::from_black_alpha(170));
    p.galley(r.min + vec2(8.0, 3.0), g, Color32::WHITE);
}

/// VR の絵 (大きさ `size` 画素) を、向き `v` で見たように `rect` いっぱいに貼る網目
pub fn mesh(id: TextureId, size: [usize; 2], v: &VrView, rect: Rect, tint: Color32) -> Mesh {
    let f = v.focal(rect.width() as f64, rect.height() as f64) as f32;
    let (yaw, pitch) = (v.yaw as f32, v.pitch as f32);
    // 画面の中心から隅までの角度
    let reach = (rect.size().length() / 2.0 / f).atan().to_degrees();
    // 網目の細かさ: 三角形の中では絵の位置をまっすぐ補うので、ずれが 1 画素より小さくなるまで細かくする
    let step = v.fov as f32 / 80.0;
    let rows = (180.0 / step).ceil();
    let row = |j: i32| (-90.0 + j as f32 * 180.0 / rows).to_radians();
    let j0 = (((pitch - reach).max(-90.0) + 90.0) / 180.0 * rows).floor() as i32;
    let j1 = (((pitch + reach).min(90.0) + 90.0) / 180.0 * rows).ceil() as i32;
    // 見える範囲がどれも赤道から離れているときは、横は粗くてよい (緯度の円が小さい)
    let low = (pitch.abs() - reach).max(0.0).to_radians();
    let span = v.kind.span() as f32;
    let cols = (span * low.cos() / step).ceil().max(8.0);
    // 真上か真下が見えるときは、方位は全部
    let side = if pitch.abs() + reach >= 89.0 { 180.0 } else { (reach.to_radians().sin() / pitch.to_radians().cos()).min(1.0).asin().to_degrees() };
    let col = |deg: f32| (deg + span / 2.0) / span * cols;
    let (mut i0, mut i1) = (col(yaw - side).floor() as i32, col(yaw + side).ceil() as i32);
    if v.kind.half() {
        (i0, i1) = (i0.max(0), i1.min(cols as i32));
    } else {
        i1 = i1.min(i0 + cols as i32);
    }
    // もう片方の目の絵と混ざらないように、端の半画素を除く
    let [px, py, pw, ph] = v.part().map(|x| x as f32);
    let uv = Rect::from_min_size(pos2(px, py), vec2(pw, ph)).shrink2(vec2(0.5 / size[0].max(1) as f32, 0.5 / size[1].max(1) as f32));
    let ((sin_p, cos_p), (sin_r, cos_r)) = (pitch.to_radians().sin_cos(), (v.roll as f32).to_radians().sin_cos());
    let c = rect.center();
    // 画面の位置 (見える所から大きく外れた点は None)
    let place = |sin_h: f32, cos_h: f32, lat: f32| -> Option<Pos2> {
        let (y, r) = lat.sin_cos();
        let (x, z) = (r * sin_h, r * cos_h);
        let depth = y * sin_p + z * cos_p;
        let (x, up) = (x / depth, (y * cos_p - z * sin_p) / depth);
        (depth > 0.1).then(|| pos2(c.x + f * (x * cos_r + up * sin_r), c.y - f * (up * cos_r - x * sin_r)))
    };
    let mut m = Mesh::with_texture(id);
    for i in i0..i1 {
        // 360 度の継ぎ目をまたいでも、画面の位置は続き、絵の位置だけが端から端へ移る
        let k = i.rem_euclid(cols as i32) as f32;
        let edge = [i, i + 1].map(|i| (i as f32 * span / cols - span / 2.0 - yaw).to_radians().sin_cos());
        let u = [k, k + 1.0].map(|k| egui::lerp(uv.x_range(), k / cols));
        let mut last: [Option<u32>; 2] = [None; 2];
        for j in j0..=j1 {
            let v = egui::lerp(uv.y_range(), 1.0 - j as f32 / rows);
            let mut now = [None; 2];
            for (n, (&(s, co), &u)) in now.iter_mut().zip(edge.iter().zip(&u)) {
                *n = place(s, co, row(j)).map(|pos| {
                    m.vertices.push(Vertex { pos, uv: pos2(u, v), color: tint });
                    m.vertices.len() as u32 - 1
                });
            }
            if let ([Some(a), Some(b)], [Some(d), Some(e)]) = (last, now) {
                m.indices.extend([a, b, d, b, e, d]);
            }
            last = now;
        }
    }
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    const RECT: Rect = Rect { min: Pos2 { x: 100.0, y: 50.0 }, max: Pos2 { x: 1100.0, y: 612.0 } };

    /// 画面の点に見える絵の位置 (計算で求めた正しい値)。方位と高さを度で返す
    fn truth(v: &VrView, at: Pos2) -> (f32, f32) {
        let f = v.focal(RECT.width() as f64, RECT.height() as f64);
        let (x, y) = ((at.x - RECT.center().x) as f64 / f, -(at.y - RECT.center().y) as f64 / f);
        let d = v.turn().map(|m| m[0] * x + m[1] * y + m[2]);
        (d[0].atan2(d[2]).to_degrees() as f32, d[1].atan2(d[0].hypot(d[2])).to_degrees() as f32)
    }

    fn view(kind: Vr, yaw: f64, pitch: f64, roll: f64, fov: f64) -> VrView {
        VrView { yaw, pitch, roll, fov, ..VrView::front(kind) }
    }

    /// 画面の点を覆う三角形の、絵の位置。覆う三角形の数と一緒に返す
    fn seen(m: &Mesh, at: Pos2) -> (usize, Pos2) {
        let mut found = (0, Pos2::ZERO);
        for t in m.indices.chunks(3) {
            let [a, b, c] = [t[0], t[1], t[2]].map(|i| m.vertices[i as usize]);
            let cross = |p: Pos2, q: Pos2, r: Pos2| (q.x - p.x) as f64 * (r.y - p.y) as f64 - (q.y - p.y) as f64 * (r.x - p.x) as f64;
            let all = cross(a.pos, b.pos, c.pos);
            if all.abs() < 1e-9 {
                continue;
            }
            let (wa, wb, wc) = (cross(b.pos, c.pos, at) / all, cross(c.pos, a.pos, at) / all, cross(a.pos, b.pos, at) / all);
            if wa >= 0.0 && wb >= 0.0 && wc >= 0.0 {
                let mix = |f: fn(&Vertex) -> f32| (f(&a) as f64 * wa + f(&b) as f64 * wb + f(&c) as f64 * wc) as f32;
                found = (found.0 + 1, pos2(mix(|v| v.uv.x), mix(|v| v.uv.y)));
            }
        }
        found
    }

    fn look(yaw: f32, pitch: f32, fov: f32) -> Look {
        Look { on: true, yaw, pitch, fov, ..Default::default() }
    }

    fn points() -> impl Iterator<Item = Pos2> {
        // 網目の線の上に乗らない、半端な間隔
        (0..14).flat_map(|i| (0..9).map(move |j| pos2(RECT.left() + 3.3 + i as f32 * 76.31, RECT.top() + 2.7 + j as f32 * 69.17)))
    }

    #[test]
    fn every_point_shows_the_right_direction() {
        // 端の半画素を除く分のずれ (絵の 1 画素の半分まで) を含めずに、網目だけのずれを測る
        let size = [1 << 22, 1 << 22];
        for (yaw, pitch, roll, fov) in [(0.0, 0.0, 0.0, 90.0), (37.0, -20.0, 0.0, 120.0), (179.0, 10.0, 30.0, 90.0), (-175.0, 70.0, 0.0, 60.0), (12.0, 90.0, 0.0, 90.0), (-60.0, -90.0, 0.0, 30.0), (95.0, 45.0, -140.0, 120.0)] {
            let l = view(Vr::Full, yaw, pitch, roll, fov);
            let m = mesh(TextureId::default(), size, &l, RECT, Color32::WHITE);
            assert!(m.is_valid() && m.indices.len() / 3 < 60_000, "{} 個", m.indices.len() / 3);
            let f = l.focal(RECT.width() as f64, RECT.height() as f64) as f32;
            for p in points() {
                let (n, uv) = seen(&m, p);
                let (lon, lat) = truth(&l, p);
                assert_eq!(n, 1, "向き {yaw} {pitch} 画角 {fov}: {p:?} を覆う三角形 {n} 個");
                let turn = ((uv.x - 0.5) * 360.0 - lon + 180.0).rem_euclid(360.0) - 180.0;
                let off = vec2(turn * lat.to_radians().cos(), (0.5 - uv.y) * 180.0 - lat).length().to_radians() * f;
                // 画面の隅では絵が最大 4 倍に広がるので、中心の画素で測る
                assert!(off < 0.25, "向き {yaw} {pitch} 画角 {fov}: {p:?} が {off} 画素ずれる");
            }
        }
    }

    #[test]
    fn eyes_do_not_mix() {
        let l = |kind, right_eye| VrView { right_eye, ..view(kind, 20.0, 5.0, 0.0, 100.0) };
        for (vr, size) in [(Vr::HalfLeftRight, [7680, 4320]), (Vr::FullLeftRight, [8192, 4096]), (Vr::FullTopBottom, [4096, 4096])] {
            for right in [false, true] {
                let m = mesh(TextureId::default(), size, &l(vr, right), RECT, Color32::WHITE);
                let [x, y, w, h] = vr.part(right).map(|v| v as f32);
                let r = Rect::from_min_size(pos2(x, y), vec2(w, h));
                assert!(!m.indices.is_empty());
                assert!(m.vertices.iter().all(|v| r.contains(v.uv)));
                // 2 つの目の絵の境から、半画素より内側だけを読む
                let gap = m.vertices.iter().map(|v| if vr.eyes() == Eyes::TopBottom { (v.uv.y - 0.5).abs() * size[1] as f32 } else { (v.uv.x - 0.5).abs() * size[0] as f32 }).fold(f32::MAX, f32::min);
                assert!(gap >= 0.49, "{vr:?}: 境まで {gap} 画素");
            }
        }
        // 右目は、同じ向きの右半分
        let at = RECT.center() + vec2(1.3, 2.1);
        let uv = [false, true].map(|r| seen(&mesh(TextureId::default(), [7680, 4320], &l(Vr::HalfLeftRight, r), RECT, Color32::WHITE), at).1);
        assert!((uv[1].x - uv[0].x - 0.5).abs() < 1e-4 && (uv[1].y - uv[0].y).abs() < 1e-5);
    }

    #[test]
    fn behind_a_half_sphere_is_empty() {
        let l = view(Vr::Half, 80.0, 0.0, 0.0, 90.0);
        let m = mesh(TextureId::default(), [4096, 4096], &l, RECT, Color32::WHITE);
        for p in points() {
            let (lon, _) = truth(&l, p);
            if (lon - 90.0).abs() > 0.5 {
                assert_eq!(seen(&m, p).0, usize::from(lon < 90.0), "方位 {lon}");
            }
        }
    }

    #[test]
    fn needed_size_follows_the_view() {
        let v = vec2(1000.0, 562.0);
        let l = look(0.0, 0.0, 90.0);
        let near = |a: f32, b: f32| assert!((a - b).abs() < 2.0, "{a} と {b}");
        near(l.need_width(Vr::Full, v), 3142.0);
        near(l.need_width(Vr::HalfLeftRight, v), 3142.0);
        near(l.need_width(Vr::Half, v), 1571.0);
        near(l.need_width(Vr::FullLeftRight, v), 6283.0);
    }

    /// マウスの操作を 1 フレームずつ送る
    fn drive(l: &mut Look, vr: Vr, frames: &[Vec<egui::Event>]) {
        let ctx = egui::Context::default();
        crate::scroll::install(&ctx);
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(1200.0, 700.0));
        // 部品の場所を覚えさせるため、始めに何もないフレームを 1 つ
        for (n, events) in std::iter::once(&Vec::new()).chain(frames).enumerate() {
            let input = egui::RawInput { screen_rect: Some(screen), time: Some(n as f64 * 0.05), events: events.clone(), ..Default::default() };
            let mut out = ctx.run_ui(input, |ui| {
                l.show(ui, RECT, vr, None);
                l.choice(ui, RECT, vr, None);
            });
            out.textures_delta.clear();
        }
    }

    #[test]
    fn drag_wheel_and_double_click() {
        use egui::{Event, Modifiers, MouseWheelSource, MouseWheelUnit, PointerButton};
        let at = RECT.center();
        let press = |pos: Pos2, pressed: bool| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        // 右下へドラッグ: 景色がついてくるので、向きは左上へ
        let mut l = look(0.0, 0.0, 90.0);
        let drag = |to: Pos2| vec![vec![Event::PointerMoved(at)], vec![press(at, true)], vec![Event::PointerMoved(at + (to - at) / 2.0)], vec![Event::PointerMoved(to)], vec![press(to, false)]];
        drive(&mut l, Vr::Full, &drag(at + vec2(100.0, 50.0)));
        assert!((l.yaw + 11.46).abs() < 0.3 && (l.pitch - 5.73).abs() < 0.2, "{l:?}");
        // 真上より先・180 度の後ろには行かない。360 度は一周する
        let mut l = look(85.0, 80.0, 90.0);
        drive(&mut l, Vr::HalfLeftRight, &drag(at + vec2(-400.0, 200.0)));
        assert_eq!((l.yaw, l.pitch), (90.0, 90.0));
        let mut l = look(175.0, 0.0, 90.0);
        drive(&mut l, Vr::Full, &drag(at + vec2(-100.0, 0.0)));
        assert!((l.yaw + 173.5).abs() < 0.4, "{l:?}");
        // ホイールを前へ 1 つ回すと寄り、後ろへ回すと戻る。画角には端がある
        let wheel = |y: f32| vec![Event::PointerMoved(at), Event::MouseWheel { unit: MouseWheelUnit::Line, delta: vec2(0.0, y), phase: egui::TouchPhase::Move, source: MouseWheelSource::Wheel, modifiers: Modifiers::NONE }];
        let mut l = look(0.0, 0.0, 90.0);
        drive(&mut l, Vr::Full, &[wheel(1.0)]);
        assert!((l.fov - 81.4).abs() < 0.5, "{l:?}");
        drive(&mut l, Vr::Full, &[wheel(-1.0)]);
        assert!((l.fov - 90.0).abs() < 0.5, "{l:?}");
        drive(&mut l, Vr::Full, &[wheel(30.0)]);
        assert_eq!(l.fov, 30.0);
        // ダブルクリックで正面へ
        let mut l = look(40.0, 10.0, 50.0);
        drive(&mut l, Vr::Full, &[vec![Event::PointerMoved(at)], vec![press(at, true)], vec![press(at, false)], vec![press(at, true)], vec![press(at, false)]]);
        assert_eq!((l.yaw, l.pitch, l.fov), (0.0, 0.0, 90.0));
    }

    #[test]
    fn tilted_picture_follows_the_drag() {
        // 時計回りに 90 度傾けた絵では、右へのドラッグが、絵の中の上へのドラッグになる
        let v = moved(&view(Vr::Full, 0.0, 0.0, 90.0, 90.0), vec2(100.0, 0.0), 0.0, 1.0, 1000.0);
        assert!(v.yaw.abs() < 1e-6 && (v.pitch + 5.73).abs() < 0.01, "{v:?}");
        // つかんだ点が、動かした先に来る
        for roll in [0.0, 25.0] {
            let v = view(Vr::Full, 10.0, 0.0, roll, 90.0);
            let f = v.focal(RECT.width() as f64, RECT.height() as f64) as f32;
            let (at, d) = (RECT.center(), vec2(30.0, -20.0));
            let (a, b) = (truth(&v, at), truth(&moved(&v, d, 0.0, 1.0, f), at + d));
            assert!((a.0 - b.0).abs() < 0.1 && (a.1 - b.1).abs() < 0.1, "傾き {roll}: {a:?} と {b:?}");
        }
    }

    #[test]
    fn flat_videos_are_never_looked_around() {
        let l = look(0.0, 0.0, 90.0);
        assert!(!l.active(Vr::Flat) && l.active(Vr::Half) && !Look::default().active(Vr::Full));
    }
}
