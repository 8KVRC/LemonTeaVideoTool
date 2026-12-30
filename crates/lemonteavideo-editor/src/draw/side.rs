//! 道具の設定（インスペクターの区画）: 線・色・塗り、選んだものの値、前後の絵、下に敷く映像、部品、アニメーションの大きさ。

use super::{Draw, Here, Settings, Tool, col, edit, pick};
use crate::edit_widgets;
use crate::state::Doc;
use eframe::egui::{self, Color32, Rect, RichText, Sense, Stroke, vec2};
use lemonteavideo_core::animation::{Cel, InputKind, Item, MAX_SIZE, Paint, Play, Rgba, Shape, Symbol};
use lemonteavideo_core::command::Command;
use lemonteavideo_ui::theme::Pal;

/// はじめから並べておく色
const COLORS: [[u8; 3]; 14] = [
    [0x1b, 0x21, 0x46],
    [0x4a, 0x34, 0x16],
    [0xe4, 0x57, 0x2e],
    [0xff, 0x8a, 0x3d],
    [0xff, 0xd9, 0x3b],
    [0x63, 0xbd, 0x4d],
    [0x2a, 0x9d, 0x8f],
    [0x3a, 0x86, 0xff],
    [0x7b, 0x5c, 0xd6],
    [0xe2, 0x50, 0x8c],
    [0xff, 0xd9, 0xc2],
    [0xff, 0xff, 0xff],
    [0x8a, 0x8f, 0x98],
    [0x00, 0x00, 0x00],
];
/// 太さの上限
const THICK: f64 = 300.0;

#[derive(Default)]
pub struct Side {
    pics: crate::animation_ui::Pictures,
    /// 名前を変えている部品と、入力中の名前・始めにカーソルを移すか
    rename: Option<(String, String, bool)>,
    /// 入力中の大きさ（決めるまで当てない）
    size: Option<[u32; 2]>,
}

/// `[` `]` のキーでの、次の太さ
pub fn next_size(v: f64, up: bool) -> f64 {
    const S: [f64; 22] = [0.5, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 8.0, 10.0, 12.0, 15.0, 20.0, 25.0, 30.0, 40.0, 50.0, 60.0, 80.0, 100.0, 150.0, 200.0, 300.0];
    if up { S.into_iter().find(|s| *s > v + 1e-6).unwrap_or(v) } else { S.into_iter().rev().find(|s| *s < v - 1e-6).unwrap_or(v) }
}

pub(super) fn head(ui: &mut egui::Ui, text: &str) {
    ui.add_space(2.0);
    ui.label(RichText::new(text).strong());
}

/// 大きさとフレームレートを変えられないわけ
pub(super) fn synced() -> &'static str {
    tr!("タイムライン設定と同期しています。自分で決めるときは、右の欄の「タイムライン設定と同期」をオフにします")
}

/// 名前と部品を並べた 1 行
pub(super) fn line<R>(ui: &mut egui::Ui, name: &str, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    ui.horizontal(|ui| {
        let w = 96.0;
        let (r, _) = ui.allocate_exact_size(vec2(w, ui.spacing().interact_size.y), Sense::hover());
        // 長い名前は、つまみに隠れないように字を小さくする
        let mut font = egui::TextStyle::Body.resolve(ui.style());
        let wide = ui.painter().layout_no_wrap(name.into(), font.clone(), Color32::WHITE).size().x;
        font.size *= ((w - 2.0) / wide.max(1.0)).clamp(0.7, 1.0);
        ui.painter().text(r.left_center(), egui::Align2::LEFT_CENTER, name, font, ui.visuals().text_color());
        add(ui)
    })
    .inner
}

/// 短い辺が 1080 の紙での値 `v` を、今の紙の座標（`unit` 倍）で見せて変えるつまみ。`digits` が 0 より大きければ、小さい値ほど細かく動く
fn scaled(ui: &mut egui::Ui, v: &mut f64, range: std::ops::RangeInclusive<f64>, unit: f64, digits: usize) -> egui::Response {
    let mut x = *v * unit;
    let r = ui.add(edit_widgets::slider(&mut x, range.start() * unit..=range.end() * unit).logarithmic(digits > 0).max_decimals(digits));
    if r.changed() {
        *v = x / unit;
    }
    r
}

/// 色の四角。押したら true
fn swatch(ui: &mut egui::Ui, c: Rgba, on: bool) -> bool {
    let (r, resp) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::click());
    let q = r.shrink(1.0);
    if c.0[3] < 255 {
        lemonteavideo_ui::paint_checker(ui, q);
    }
    let pal = Pal::of(ui);
    let edge = if on { Stroke::new(2.5, pal.accent()) } else { Stroke::new(1.0, pal.gray(if resp.hovered() { 180 } else { 90 })) };
    ui.painter().rect(q, 3.0, col(c), edge, egui::StrokeKind::Inside);
    resp.on_hover_text(c.to_string()).clicked()
}

/// 色のボタンと、並べた色から選ぶ欄。選んだら true
fn colors(ui: &mut egui::Ui, c: &mut Rgba, recent: &[Rgba]) -> bool {
    let old = *c;
    ui.horizontal(|ui| {
        ui.spacing_mut().interact_size = vec2(54.0, 24.0);
        ui.color_edit_button_srgba_unmultiplied(&mut c.0).on_hover_text(tr!("好きな色を選ぶ (薄さも)"));
        ui.label(RichText::new(c.to_string()).monospace().small());
    });
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(2.0, 2.0);
        for [r, g, b] in COLORS {
            let s = Rgba([r, g, b, 255]);
            if swatch(ui, s, s == old) {
                *c = s;
            }
        }
    });
    // 並べておく色にないものだけ
    let own: Vec<Rgba> = recent.iter().copied().filter(|r| r.0[3] < 255 || !COLORS.contains(&[r.0[0], r.0[1], r.0[2]])).collect();
    if !own.is_empty() {
        ui.label(RichText::new(tr!("最近使った色")).small().weak());
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(2.0, 2.0);
            for s in own {
                if swatch(ui, s, s == old) {
                    *c = s;
                }
            }
        });
    }
    *c != old
}

impl Draw {
    pub fn side(&mut self, ui: &mut egui::Ui, doc: &mut Doc, set: &mut Settings) {
        let Some(h) = self.here(doc) else { return };
        let before = set.clone();
        egui::ScrollArea::vertical().id_salt("draw-side").auto_shrink(false).show(ui, |ui| {
            ui.spacing_mut().slider_width = (ui.available_width() - 96.0 - 90.0).clamp(60.0, 220.0);
            let selected = self.tool == Tool::Select && !self.sel().is_empty();
            if selected {
                self.selection(ui, doc, &h, set);
            } else {
                self.tool_settings(ui, &h, set);
            }
            ui.separator();
            if h.switch() {
                self.switch_settings(ui, doc, &h);
                ui.separator();
            } else if h.letter() {
                self.letter_settings(ui, doc, &h);
                ui.separator();
            }
            self.layer_settings(ui, doc, &h);
            ui.separator();
            self.onion_settings(ui, set);
            if h.stage() && h.plain() {
                ui.separator();
                self.under_settings(ui, doc, set);
            }
            ui.separator();
            self.symbols(ui, doc, &h);
            ui.separator();
            self.whole(ui, doc, &h, set);
            ui.add_space(12.0);
        });
        self.changed |= *set != before;
    }

    fn tool_settings(&mut self, ui: &mut egui::Ui, h: &Here, set: &mut Settings) {
        let _ = h;
        head(ui, self.tool.name());
        let smooth = |ui: &mut egui::Ui, set: &mut Settings| {
            line(ui, tr!("手ぶれ補正"), |ui| ui.add(edit_widgets::slider(&mut set.smooth, 0.0..=100.0).fixed_decimals(0))).on_hover_text(tr!("線の細かい揺れをなめらかにする強さ。0 はそのまま"));
            line(ui, tr!("補正のしかた"), |ui| {
                ui.radio_value(&mut set.pull, false, tr!("あとから整える")).on_hover_text(tr!("遅れずに描けて、通ったあとの線が整う"));
                ui.radio_value(&mut set.pull, true, tr!("ひっぱる")).on_hover_text(tr!("線の先が、ポインターを少し遅れて追いかける。ゆっくり描く長い曲線に"));
            });
        };
        match self.tool {
            Tool::Brush | Tool::Points => {
                line(ui, tr!("太さ"), |ui| scaled(ui, &mut set.size, 0.5..=THICK, self.unit(), 1)).on_hover_text(tr!("[ と ] のキーでも変えられる"));
                if self.tool == Tool::Brush {
                    smooth(ui, set);
                }
                line(ui, tr!("入り"), |ui| ui.add(edit_widgets::slider(&mut set.head, 0.0..=60.0).fixed_decimals(0).suffix(" %"))).on_hover_text(tr!("線の始めを細くする長さ (線の長さに対する割合)"));
                line(ui, tr!("抜き"), |ui| ui.add(edit_widgets::slider(&mut set.tail, 0.0..=60.0).fixed_decimals(0).suffix(" %"))).on_hover_text(tr!("線の終わりを細くする長さ (線の長さに対する割合)"));
                if self.tool == Tool::Brush {
                    line(ui, tr!("速いと細く"), |ui| ui.add(edit_widgets::slider(&mut set.speed, 0.0..=100.0).fixed_decimals(0))).on_hover_text(tr!("速く動かした所を細くする強さ (ペンの筆圧を使わないとき)"));
                    ui.checkbox(&mut set.pressure, tr!("ペンの筆圧で太さを変える"));
                    ui.label(RichText::new(tr!("Shift を押しながらドラッグすると、まっすぐな線になります")).small().weak());
                }
            }
            Tool::Erase => {
                line(ui, tr!("太さ"), |ui| scaled(ui, &mut set.erase_size, 0.5..=THICK, self.unit(), 1)).on_hover_text(tr!("[ と ] のキーでも変えられる"));
                smooth(ui, set);
            }
            Tool::Fill => {
                line(ui, tr!("すき間を閉じる"), |ui| scaled(ui, &mut set.gap, 0.0..=20.0, self.unit(), 0)).on_hover_text(tr!("線の途切れた所を、つながっていると見なす広さ。塗りが外に漏れるときに大きくする"));
                ui.label(RichText::new(tr!("塗りは、今のレイヤーの線の下に入ります")).small().weak());
            }
            t => drop(ui.label(RichText::new(t.help()).small().weak())),
        }
        if matches!(self.tool, Tool::Brush | Tool::Points | Tool::Fill | Tool::Pick) {
            head(ui, tr!("色"));
            let recent = set.recent.clone();
            colors(ui, &mut set.color, &recent);
        }
    }

    /// 選んだものの値
    fn selection(&mut self, ui: &mut egui::Ui, doc: &mut Doc, h: &Here, set: &mut Settings) {
        let sel = self.sel().to_vec();
        // 補間の途中では、見えている間の形の値（変えると、その場に絵ができる）
        let shown = h.at().now();
        let items = &shown[..];
        let Some(first) = sel.first().and_then(|k| items.get(*k)) else { return };
        let name = match (&first.shape, sel.len()) {
            (_, 2..) => tf!("{} 個を選択中", sel.len()),
            (Shape::Stroke { .. }, _) if first.erase => tr!("消しゴムの線").into(),
            (Shape::Stroke { .. }, _) => tr!("線").into(),
            (Shape::Path { .. }, _) => tr!("塗り").into(),
            (Shape::Symbol { symbol, .. }, _) => tf!("部品: {}", h.a().symbol(symbol).map_or("", |s| &s.name)),
            (Shape::Text(_), _) => tr!("文字").into(),
            (Shape::Image { .. }, _) => tr!("画像").into(),
            (Shape::Input { which: InputKind::From }, _) => tr!("前の映像").into(),
            (Shape::Input { which: InputKind::To }, _) => tr!("次の映像").into(),
            (Shape::Input { which: InputKind::Text }, _) => tr!("文字").into(),
            (Shape::Other { kind, .. }, _) => kind.clone(),
        };
        head(ui, &name);
        // 値を変える: 選んだものすべてに同じ値を
        let mut new: Option<(Vec<Item>, &str)> = None;
        let all = |f: &dyn Fn(&mut Item)| -> Vec<Item> { sel.iter().map(|k| { let mut i = items[*k].clone(); f(&mut i); i }).collect() };
        if sel.len() == 1 {
            let (mut x, mut y) = (first.x, first.y);
            line(ui, tr!("位置"), |ui| {
                let a = ui.add(egui::DragValue::new(&mut x).prefix("x ").max_decimals(1).speed(1.0)).changed();
                let b = ui.add(egui::DragValue::new(&mut y).prefix("y ").max_decimals(1).speed(1.0)).changed();
                if a || b {
                    new = Some((all(&|i| (i.x, i.y) = (x, y)), "pos"));
                }
            });
            let (mut sx, mut sy) = (first.scale_x * 100.0, first.scale_y * 100.0);
            line(ui, tr!("大きさ"), |ui| {
                let a = ui.add(egui::DragValue::new(&mut sx).prefix(tr!("横 ")).suffix(" %").max_decimals(1)).changed();
                let b = ui.add(egui::DragValue::new(&mut sy).prefix(tr!("縦 ")).suffix(" %").max_decimals(1)).changed();
                if a || b {
                    new = Some((all(&|i| (i.scale_x, i.scale_y) = (sx / 100.0, sy / 100.0)), "size"));
                }
            });
            let mut r = first.rotation;
            line(ui, tr!("角度"), |ui| {
                if ui.add(egui::DragValue::new(&mut r).suffix(" °").max_decimals(1)).changed() {
                    new = Some((all(&|i| i.rotation = r), "turn"));
                }
            });
        }
        let mut o = first.opacity * 100.0;
        line(ui, tr!("不透明度"), |ui| {
            if ui.add(edit_widgets::slider(&mut o, 0.0..=100.0).fixed_decimals(0).suffix(" %")).changed() {
                new = Some((all(&|i| i.opacity = (o / 100.0).clamp(0.0, 1.0)), "opacity"));
            }
        });
        // 線の太さ
        let sizes: Vec<f64> = sel.iter().filter_map(|k| if let Shape::Stroke { size, .. } = &items[*k].shape { Some(*size) } else { None }).collect();
        if let Some(&old) = sizes.first() {
            let (mut v, unit) = (old, self.unit());
            line(ui, tr!("太さ"), |ui| {
                if ui.add(edit_widgets::slider(&mut v, 0.5..=THICK * unit).logarithmic(true).max_decimals(1)).changed() {
                    // いくつも選んでいるときは、太さの違いを保って、同じ割合で
                    let k = v / old.max(0.01);
                    new = Some((all(&|i| if let Shape::Stroke { size, .. } = &mut i.shape { *size = (*size * k).clamp(0.1, 10_000.0) }), "thick"));
                }
            });
        }
        if let (Shape::Symbol { play, frame, speed, symbol }, 1) = (&first.shape, sel.len()) {
            self.symbol_values(ui, h, &mut new, &all, *play, *frame, *speed, symbol);
        }
        // 色
        let color = sel.iter().find_map(|k| match &items[*k].shape {
            Shape::Stroke { color, .. } if !items[*k].erase => Some(*color),
            Shape::Path { fill: Some(Paint::Color(c)), .. } => Some(*c),
            _ => None,
        });
        if let Some(mut c) = color {
            head(ui, tr!("色"));
            if colors(ui, &mut c, &set.recent) {
                new = Some((
                    all(&|i| match &mut i.shape {
                        Shape::Stroke { color, .. } => *color = c,
                        Shape::Path { fill: Some(f @ Paint::Color(_)), .. } => *f = Paint::Color(c),
                        _ => {}
                    }),
                    "color",
                ));
            }
        }
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            let n = items.len();
            let mut order: Option<Vec<usize>> = None;
            let rest: Vec<usize> = (0..n).filter(|k| !sel.contains(k)).collect();
            let mut own = sel.clone();
            own.sort_unstable();
            if ui.button(tr!("一番手前へ")).clicked() {
                order = Some(rest.iter().chain(&own).copied().collect());
            }
            if ui.button(tr!("一番奥へ")).clicked() {
                order = Some(own.iter().chain(&rest).copied().collect());
            }
            if let Some(o) = order {
                if self.may_edit(h) && self.run(doc, vec![h.at().set_items(o.iter().map(|k| h.items()[*k].clone()).collect())]) {
                    self.select(o.iter().enumerate().filter(|(_, k)| sel.contains(k)).map(|(i, _)| i).collect());
                }
            }
            let video = sel.iter().any(|k| matches!(items[*k].shape, Shape::Input { which: InputKind::From | InputKind::To }));
            for (text, x) in [(tr!("左右に反転"), true), (tr!("上下に反転"), false)] {
                if ui.add_enabled(!video, egui::Button::new(text)).on_disabled_hover_text(tr!("前・次の映像は、裏返せません")).clicked() {
                    let parts = h.parts(h.a(), h.l);
                    if let Some(f) = self.frame(h, doc.revision()) {
                        new = Some((pick::flip(&f, items, &parts, &sel, x), ""));
                    }
                }
            }
            if ui.button(tr!("部品にまとめる (F8)")).on_hover_text(tr!("選んだものを 1 つの部品 (シンボル) にする。何度でも置けて、中を直すと、置いた所がすべて変わる")).clicked() {
                self.make_symbol(doc);
            }
            if ui.button(tr!("削除")).clicked() {
                self.delete(doc);
            }
        });
        if let Some((v, what)) = new {
            if self.may_edit(h) {
                self.put_items(doc, h, &sel, v, Some(&format!("draw-{what}")).filter(|_| !what.is_empty()).map(|s| s.as_str()));
            }
        }
    }

    /// 部品の動かし方
    #[allow(clippy::too_many_arguments)]
    fn symbol_values<'a>(&mut self, ui: &mut egui::Ui, h: &Here, new: &mut Option<(Vec<Item>, &'a str)>, all: &dyn Fn(&dyn Fn(&mut Item)) -> Vec<Item>, play: Play, frame: f64, speed: f64, symbol: &str) {
        let len = h.a().symbol(symbol).map_or(1, |s| s.length);
        if len > 1 {
            let mut p = play;
            line(ui, tr!("動かし方"), |ui| {
                ui.vertical(|ui| {
                    ui.radio_value(&mut p, Play::Loop, tr!("くり返す"));
                    ui.radio_value(&mut p, Play::Once, tr!("1 回だけ"));
                    ui.radio_value(&mut p, Play::Still, tr!("1 枚で止める"));
                });
            });
            if p != play {
                *new = Some((all(&|i| if let Shape::Symbol { play, .. } = &mut i.shape { *play = p }), "play"));
            }
            let mut f = frame as i64 + 1;
            line(ui, if play == Play::Still { tr!("見せる絵") } else { tr!("始めのフレーム") }, |ui| {
                if ui.add(edit_widgets::value(&mut f, 1..=len as i64).speed(0.1)).changed() {
                    *new = Some((all(&|i| if let Shape::Symbol { frame, .. } = &mut i.shape { *frame = (f - 1) as f64 }), "frame"));
                }
            });
            if play != Play::Still {
                let mut v = speed * 100.0;
                line(ui, tr!("速さ"), |ui| {
                    if ui.add(edit_widgets::value(&mut v, 1.0..=1000.0).suffix(" %").max_decimals(0)).changed() {
                        *new = Some((all(&|i| if let Shape::Symbol { speed, .. } = &mut i.shape { *speed = v / 100.0 }), "speed"));
                    }
                });
            }
        }
        ui.label(RichText::new(tr!("ダブルクリックで、部品の中を開きます")).small().weak());
    }

    fn layer_settings(&mut self, ui: &mut egui::Ui, doc: &mut Doc, h: &Here) {
        let l = h.at().layer();
        head(ui, &tf!("レイヤー: {}", l.name));
        let mut o = l.opacity * 100.0;
        line(ui, tr!("不透明度"), |ui| {
            if ui.add(edit_widgets::slider(&mut o, 0.0..=100.0).fixed_decimals(0).suffix(" %")).changed() {
                let c = edit::layer(h.a(), h.s(), Some(&l.id), |c| c.opacity = Some((o / 100.0).clamp(0.0, 1.0)));
                if let Err(e) = doc.apply_merged(c, &format!("draw-layer-opacity {} {} {}", h.a().id, h.s().id, l.id)) {
                    self.say = Some(e);
                }
            }
        });
    }

    fn onion_settings(&mut self, ui: &mut egui::Ui, set: &mut Settings) {
        ui.checkbox(&mut set.onion, RichText::new(tr!("前後の絵を透かす")).strong()).on_hover_text(tr!("前の絵を青、後の絵をだいだい色で、うっすら見せる (オニオンスキン)。書き出しには出ない"));
        ui.add_enabled_ui(set.onion, |ui| {
            line(ui, tr!("前 (青)"), |ui| ui.add(edit_widgets::slider(&mut set.before, 0..=5).suffix(tr!(" 枚"))));
            line(ui, tr!("後 (だいだい)"), |ui| ui.add(edit_widgets::slider(&mut set.after, 0..=5).suffix(tr!(" 枚"))));
        });
    }

    fn under_settings(&mut self, ui: &mut egui::Ui, doc: &Doc, set: &mut Settings) {
        let linked = self.linked(doc).is_some();
        ui.add_enabled_ui(linked, |ui| {
            ui.checkbox(&mut set.under, RichText::new(tr!("下の映像を敷く")).strong()).on_hover_text(tr!("タイムラインで、このアニメーションの下にある映像を紙に敷く。なぞって描くとき・動きを合わせるときに。書き出しには影響しない"));
            ui.add_enabled_ui(set.under, |ui| line(ui, tr!("濃さ"), |ui| ui.add(edit_widgets::slider(&mut set.under_alpha, 5.0..=100.0).fixed_decimals(0).suffix(" %"))));
        });
        if !linked {
            ui.label(RichText::new(tr!("タイムラインに置いたクリップをダブルクリックで開くと、下の映像と音に合わせて描けます")).small().weak());
        }
    }

    /// 部品の一覧
    fn symbols(&mut self, ui: &mut egui::Ui, doc: &mut Doc, h: &Here) {
        let a = h.a();
        ui.horizontal(|ui| {
            head(ui, tr!("部品 (シンボル)"));
            if ui.small_button(tr!("+ 新規")).on_hover_text(tr!("何もない部品を作って、中を開く")).clicked() {
                let n = a.symbols.len();
                let l = lemonteavideo_core::animation::AnimLayer { cels: vec![Cel::default()], ..lemonteavideo_core::animation::AnimLayer::new("la1", tr!("レイヤー 1")) };
                let c = Command::SetSymbol { animation_id: a.id.clone(), symbol_id: None, name: Some(tf!("部品 {n}")), length: Some(1), layers: Some(vec![l]) };
                if let Some(id) = self.made(doc, vec![c]).and_then(|v| v.into_iter().next()) {
                    self.enter(doc, &id);
                }
            }
        });
        let list: Vec<&Symbol> = a.symbols.iter().filter(|s| s.id != a.root).collect();
        if list.is_empty() {
            ui.label(RichText::new(tr!("何度も使う絵や、別々に動かす絵 (目・口・手など) は、部品にすると、中を直すだけで置いた所がすべて変わります")).small().weak());
        }
        let ctx = ui.ctx().clone();
        let mut cmds: Vec<Command> = Vec::new();
        for s in list {
            let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 38.0), Sense::click());
            let pal = Pal::of(ui);
            let here = s.id == h.s().id;
            ui.painter().rect_filled(r, 4.0, if here { pal.accent_fill(60) } else if resp.hovered() { pal.gray(48) } else { Color32::TRANSPARENT });
            let pic = Rect::from_min_size(r.min + vec2(3.0, 3.0), vec2(44.0, 32.0));
            ui.painter().rect_filled(pic, 3.0, Color32::from_gray(235));
            if let Some(t) = self.side.pics.symbol(&ctx, &h.p, a, &s.id) {
                ui.painter().image(t.id(), pic, Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE);
            }
            let name = Rect::from_min_max(egui::pos2(pic.right() + 8.0, r.top()), r.max);
            if let Some((_, text, focus)) = self.side.rename.as_mut().filter(|n| n.0 == s.id) {
                let e = ui.put(Rect::from_min_size(name.min + vec2(0.0, 7.0), vec2(name.width() - 4.0, 24.0)), egui::TextEdit::singleline(text));
                if std::mem::take(focus) {
                    e.request_focus();
                } else if e.lost_focus() || !e.has_focus() {
                    let t = text.trim().to_string();
                    if !t.is_empty() && t != s.name && !ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                        cmds.push(edit::set_symbol(a, &s.id, Some(t), None));
                    }
                    self.side.rename = None;
                }
                continue;
            }
            let p = ui.painter_at(name);
            p.text(egui::pos2(name.left(), r.top() + 5.0), egui::Align2::LEFT_TOP, &s.name, egui::FontId::proportional(13.0), pal.text());
            p.text(egui::pos2(name.left(), r.bottom() - 4.0), egui::Align2::LEFT_BOTTOM, tf!("{} フレーム", s.length), egui::FontId::proportional(10.0), pal.text_weak());
            let resp = resp.on_hover_text(tr!("クリックで今の絵に置く。ダブルクリックで中を開く"));
            if resp.double_clicked() {
                // 1 回目のクリックで置いた分は、取り消す
                if std::mem::take(&mut self.placed) {
                    doc.undo();
                }
                self.enter(doc, &s.id);
            } else if resp.clicked() {
                self.placed = self.put_symbol(doc, h, &s.id);
            }
            resp.context_menu(|ui| {
                if ui.button(tr!("中を開く")).clicked() {
                    self.enter(doc, &s.id);
                    ui.close();
                }
                if ui.button(tr!("今の絵に置く")).clicked() {
                    self.put_symbol(doc, h, &s.id);
                    ui.close();
                }
                ui.separator();
                if ui.button(tr!("名前を変更")).clicked() {
                    self.side.rename = Some((s.id.clone(), s.name.clone(), true));
                    ui.close();
                }
                if ui.button(tr!("複製")).clicked() {
                    cmds.push(Command::SetSymbol { animation_id: a.id.clone(), symbol_id: None, name: Some(tf!("{} のコピー", s.name)), length: Some(s.length), layers: Some(s.layers.clone()) });
                    ui.close();
                }
                let used = a.users_of(&s.id);
                if ui.add_enabled(used.is_empty(), egui::Button::new(tr!("削除"))).on_disabled_hover_text(tf!("「{}」に置かれているため削除できません", used.first().map_or("", |s| &s.name))).clicked() {
                    cmds.push(Command::RemoveSymbol { animation_id: a.id.clone(), symbol_id: s.id.clone() });
                    ui.close();
                }
            });
        }
        if !cmds.is_empty() {
            self.run(doc, cmds);
        }
        // 画像
        let images: Vec<(&str, String)> = h.p.media.iter().filter(|m| m.info.as_ref().and_then(|i| i.video.as_ref()).is_some_and(|v| v.still)).map(|m| (m.id.as_str(), crate::state::media_name(&h.p, &m.id))).collect();
        if !images.is_empty() {
            ui.menu_button(tr!("画像を置く"), |ui| {
                for (id, name) in images {
                    if ui.button(name).clicked() {
                        self.put_image(doc, h, id, None);
                        ui.close();
                    }
                }
            }).response.on_hover_text(tr!("プロジェクトの画像の素材を、今の絵に置く。プロジェクトのパネルから紙へドラッグしてもよい"));
        }
    }

    /// 紙の、今見えている所の真ん中
    fn middle(&self) -> [f64; 2] {
        let v = self.now.as_ref().and_then(|id| self.views.get(id)).and_then(|v| v.cam);
        v.map_or([0.0; 2], |c| self.paper.center(c)).map(f64::round)
    }

    /// 部品 `id` を今の絵に置いて選ぶ
    fn put_symbol(&mut self, doc: &mut Doc, h: &Here, id: &str) -> bool {
        let mut it = Item::new(Shape::Symbol { symbol: id.into(), play: Play::Loop, frame: 0.0, speed: 1.0 });
        let at = if self.view().is_some_and(|v| v.cam.is_none()) && h.stage() { [h.a().width as f64 / 2.0, h.a().height as f64 / 2.0] } else { self.middle() };
        (it.x, it.y) = (at[0], at[1]);
        self.put_new(doc, h, it)
    }

    /// 画像の素材 `id` を、`at`（なければ見えている所の真ん中）に置いて選ぶ。紙より大きければ、収まる大きさに
    pub(super) fn put_image(&mut self, doc: &mut Doc, h: &Here, id: &str, at: Option<[f64; 2]>) -> bool {
        let mut it = Item::new(Shape::Image { media_id: id.into(), width: None, height: None });
        let at = at.unwrap_or_else(|| if self.view().is_some_and(|v| v.cam.is_none()) && h.stage() { [h.a().width as f64 / 2.0, h.a().height as f64 / 2.0] } else { self.middle() });
        (it.x, it.y) = (at[0], at[1]);
        if let Some(v) = h.p.media(id).and_then(|m| m.stream_out(None)) {
            let k = (h.a().width as f64 / v.width.max(1) as f64).min(h.a().height as f64 / v.height.max(1) as f64).min(1.0);
            (it.scale_x, it.scale_y) = (k, k);
        }
        self.put_new(doc, h, it)
    }

    pub(super) fn put_new(&mut self, doc: &mut Doc, h: &Here, it: Item) -> bool {
        if !self.may_edit(h) {
            return false;
        }
        self.stop(doc);
        let mut items = h.items().to_vec();
        items.push(it);
        let n = items.len() - 1;
        let ok = self.run(doc, vec![h.at().set_items(items)]);
        if ok {
            self.tool = Tool::Select;
            self.select(vec![n]);
        }
        ok
    }

    /// 「タイムライン設定と同期」
    fn sync_box(&mut self, ui: &mut egui::Ui, doc: &mut Doc, h: &Here) {
        let now = h.a().follows().map(str::to_string);
        let mut to = now.clone();
        let mut on = now.is_some();
        if ui.checkbox(&mut on, tr!("タイムライン設定と同期")).on_hover_text(crate::animation_ui::sync_tip()).changed() {
            to = on.then(|| doc.seq_id.clone());
        }
        // タイムラインがいくつもあるときは、どれと同期するかを選べる
        let list = crate::animation_ui::partners(&h.p, h.a(), &doc.seq_id);
        if let (Some(id), true) = (&mut to, on && list.len() > 1) {
            line(ui, tr!("タイムライン"), |ui| {
                let name = list.iter().find(|l| l.0 == id).map_or("", |l| l.1).to_string();
                egui::ComboBox::from_id_salt("animation-sync").width(150.0).selected_text(name).truncate().show_ui(ui, |ui| {
                    for (i, n) in &list {
                        ui.selectable_value(id, i.to_string(), *n);
                    }
                }).response.on_hover_text(tr!("どのタイムラインの設定と同期するか。ほかのタイムラインに置いた分も、見た目の大きさと速さは変わりません"));
            });
        }
        if to != now && self.run(doc, vec![crate::animation_ui::sync(&h.a().id, to.as_deref().unwrap_or(""))]) {
            self.say = crate::animation_ui::slowed(&h.p, &doc.editor.project).or(self.say.take());
        }
    }

    /// アニメーション全体の設定
    fn whole(&mut self, ui: &mut egui::Ui, doc: &mut Doc, h: &Here, set: &mut Settings) {
        head(ui, tr!("アニメーション"));
        if h.plain() {
            self.sync_box(ui, doc, h);
        }
        let free = h.a().follows().is_none();
        let now = [h.a().width, h.a().height];
        let mut v = self.side.size.filter(|_| free).unwrap_or(now);
        line(ui, tr!("大きさ"), |ui| {
            let a = ui.add_enabled(free, edit_widgets::value(&mut v[0], 1..=MAX_SIZE)).on_disabled_hover_text(synced());
            ui.label("x");
            let b = ui.add_enabled(free, edit_widgets::value(&mut v[1], 1..=MAX_SIZE)).on_disabled_hover_text(synced());
            if a.changed() || b.changed() {
                self.side.size = Some(v);
            }
            // ドラッグを離した・入力を終えたときに、まとめて当てる
            let busy = [&a, &b].iter().any(|r| r.dragged() || r.has_focus());
            if let (Some(s), false) = (self.side.size, busy) {
                self.side.size = None;
                if s != now {
                    self.run(doc, vec![Command::SetAnimation { timeline_id: None, animation_id: h.a().id.clone(), name: None, kind: None, width: Some(s[0]), height: Some(s[1]), frame_rate: None, root: None }]);
                    self.keep_view(doc);
                }
            }
        });
        self.kind_box(ui, doc, h);
        if h.plain() && ui.button(tr!("HTML に書き出す...")).on_hover_text(tr!("ブラウザーで見られるページのフォルダを作ります。線と塗りは、見る人の画面の解像度で描くので、大きくしても粗くなりません")).clicked() {
            doc.open_html = Some(lemonteavideo_render::html::HtmlTarget::Animation(h.a().id.clone()));
        }
        ui.label(RichText::new(tr!("大きさは、縦横の割合と座標の物差しです。線と塗りは、書き出す解像度で描くので、大きく置いても粗くなりません")).small().weak());
        line(ui, tr!("紙の色"), |ui| {
            ui.color_edit_button_srgba_unmultiplied(&mut set.paper.0);
            set.paper.0[3] = 255;
            if set.paper.0 != [255; 4] && ui.small_button(tr!("白に戻す")).clicked() {
                set.paper = Rgba([255; 4]);
            }
        })
        ;
        ui.label(RichText::new(tr!("紙の色は、描くときだけのものです。タイムラインに置くと、何も描いていない所は透けます")).small().weak());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn size_keys_step_and_stop() {
        assert_eq!((next_size(12.0, true), next_size(12.0, false), next_size(13.0, true), next_size(13.0, false)), (15.0, 10.0, 15.0, 12.0));
        assert_eq!((next_size(300.0, true), next_size(0.5, false)), (300.0, 0.5));
    }
}
