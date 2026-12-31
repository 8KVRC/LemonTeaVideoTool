//! 作画の画面の試験: 画面を出さずに、マウス・ペン・キーの入力を渡して 1 フレームずつ描く。

use super::*;
use eframe::egui::{Event, Modifiers, PointerButton, Pos2, Rect, TextureId, pos2, vec2};
use lemonteavideo_core::animation::{Paint, Play, Shape};
use lemonteavideo_core::animation::Scene;
use lemonteavideo_render::vector::Painter;

const PAPER: Rect = Rect { min: Pos2 { x: 0.0, y: 0.0 }, max: Pos2 { x: 900.0, y: 520.0 } };
const SHEET: Rect = Rect { min: Pos2 { x: 0.0, y: 520.0 }, max: Pos2 { x: 900.0, y: 800.0 } };
const SIDE: Rect = Rect { min: Pos2 { x: 900.0, y: 0.0 }, max: Pos2 { x: 1240.0, y: 1400.0 } };

struct Stage {
    ctx: egui::Context,
    d: Doc,
    ui: Draw,
    set: Settings,
    now: f64,
    ppp: f32,
    /// 画面に送ったテクスチャ（紙の絵が正しいかを見る）: 幅と画素
    tex: HashMap<TextureId, (usize, Vec<Color32>)>,
    mods: Modifiers,
    texts: Vec<(Pos2, String)>,
}

impl Stage {
    fn new() -> Stage {
        Stage::scaled(1.0)
    }

    /// 拡大率 `ppp` の画面で、新しいアニメーションを開く
    fn scaled(ppp: f32) -> Stage {
        let mut d = Doc::new_empty();
        let c = Command::CreateAnimation { timeline_id: None, name: "試し".into(), kind: None, width: None, height: None, frame_rate: None, length: None, root: None, symbols: Vec::new() };
        let id = d.apply(c).unwrap().created[0].clone();
        Stage::open(d, &id, ppp)
    }

    fn open(d: Doc, id: &str, ppp: f32) -> Stage {
        let mut s = Stage { ctx: egui::Context::default(), d, ui: Draw::default(), set: Settings { head: 0.0, tail: 0.0, ..Default::default() }, now: 0.0, ppp, tex: HashMap::new(), mods: Modifiers::NONE, texts: Vec::new() };
        s.ui.open(&mut s.d, id, None);
        s.frame(vec![], Modifiers::NONE);
        s.rest();
        s
    }

    /// 新しい自作のトランジションを開く
    fn transition() -> Stage {
        let mut d = Doc::new_empty();
        let settings = lemonteavideo_core::SequenceSettings { width: 1920, height: 1080, frame_rate: lemonteavideo_core::Rational::integer(24), ..d.seq().settings.clone() };
        d.apply(Command::SetTimelineSettings { timeline_id: d.seq_id.clone(), settings, adjust: None }).unwrap();
        crate::animation_ui::create(&mut d, AnimationKind::Transition).unwrap();
        let id = d.open_animation.take().unwrap().0;
        Stage::open(d, &id, 1.0)
    }

    /// レイヤー `l`（下から）を選ぶ
    fn layer(&mut self, l: usize) {
        let id = self.a().symbols[0].layers[l].id.clone();
        self.ui.view().unwrap().layer = id;
        self.rest();
    }

    fn frame(&mut self, mut events: Vec<Event>, m: Modifiers) {
        self.now += 0.016;
        if self.mods != m {
            self.mods = m;
            events.insert(0, Event::ModifiersChanged(m));
        }
        let mut input = egui::RawInput { time: Some(self.now), screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1240.0, 1400.0))), events, focused: true, ..Default::default() };
        input.viewports.entry(egui::ViewportId::ROOT).or_default().native_pixels_per_point = Some(self.ppp);
        let (ui, d, set) = (&mut self.ui, &mut self.d, &mut self.set);
        let out = self.ctx.run_ui(input, |root| {
            ui.tick(root.ctx(), d);
            if !root.ctx().egui_wants_keyboard_input() {
                ui.keys(root.ctx(), d, set);
            }
            let mut put = |r: Rect, f: &mut dyn FnMut(&mut egui::Ui)| {
                let mut c = root.new_child(egui::UiBuilder::new().max_rect(r).id_salt((r.min.x as i32, r.min.y as i32)));
                c.set_clip_rect(r);
                f(&mut c);
            };
            put(PAPER, &mut |c| ui.paper(c, d, set, None));
            put(SHEET, &mut |c| ui.sheet(c, d, set, false));
            put(SIDE, &mut |c| ui.side(c, d, set));
        });
        for (id, list) in &out.textures_delta.set {
            for t in list {
                let egui::ImageData::Color(img) = &t.image;
                match t.pos {
                    None => drop(self.tex.insert(*id, (img.resolution()[0], img.pixels().to_vec()))),
                    Some([x, y]) => {
                        let (w, to) = self.tex.get_mut(id).unwrap();
                        let n = img.resolution()[0];
                        for (k, row) in img.pixels().chunks_exact(n).enumerate() {
                            let at = (y + k) * *w + x;
                            to[at..at + n].copy_from_slice(row);
                        }
                    }
                }
            }
        }
        self.texts.clear();
        for s in &out.shapes {
            if let egui::Shape::Text(t) = &s.shape {
                self.texts.push((t.pos + t.galley.rect.center().to_vec2(), t.galley.text().to_string()));
            }
        }
        out.drop_without_applying_deltas();
    }

    /// 裏で描いている絵が届くまで進める
    fn rest(&mut self) {
        let began = std::time::Instant::now();
        while began.elapsed().as_secs() < 30 {
            self.frame(vec![], Modifiers::NONE);
            if self.ui.paper.settled() {
                self.frame(vec![], Modifiers::NONE);
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(3));
        }
        panic!("紙の絵が届かない");
    }

    fn a(&self) -> &Animation {
        &self.d.editor.project.animations[0]
    }

    /// 開いているシンボルの、レイヤー `l`・絵 `i` の中身
    fn items(&self, l: usize, i: usize) -> Vec<Item> {
        let v = &self.ui.views[&self.a().id];
        self.a().symbol(&v.symbol).unwrap().layers[l].cels[i].items.to_vec()
    }

    fn ats(&self, l: usize) -> Vec<u32> {
        let v = &self.ui.views[&self.a().id];
        self.a().symbol(&v.symbol).unwrap().layers[l].cels.iter().map(|c| c.at).collect()
    }

    /// 座標 → 画面の点
    fn at(&mut self, x: f64, y: f64) -> Pos2 {
        let h = self.ui.here(&self.d).unwrap();
        let c = self.ui.cam(&h);
        let p = c.to([x, y]);
        self.ui.paper.area.unwrap().min + vec2(p[0] as f32, p[1] as f32) / self.ppp
    }

    fn button(p: Pos2, b: PointerButton, pressed: bool, m: Modifiers) -> Event {
        Event::PointerButton { pos: p, button: b, pressed, modifiers: m }
    }

    /// 座標の点を順に通るドラッグ。`press` は、点ごとの筆圧（ペン）
    fn drag_with(&mut self, p: &[[f64; 2]], b: PointerButton, m: Modifiers, press: Option<&[f32]>) {
        let q: Vec<Pos2> = p.iter().map(|p| self.at(p[0], p[1])).collect();
        self.drag_px(&q, b, m, press, true);
    }

    fn drag_px(&mut self, q: &[Pos2], b: PointerButton, m: Modifiers, press: Option<&[f32]>, up: bool) {
        let touch = |i: usize, phase| press.map(|f| Event::Touch { device_id: egui::TouchDeviceId(1), id: egui::TouchId(1), phase, pos: q[i], force: Some(f[i]) });
        self.frame(vec![Event::PointerMoved(q[0])], m);
        self.frame(touch(0, egui::TouchPhase::Start).into_iter().chain([Event::PointerMoved(q[0]), Self::button(q[0], b, true, m)]).collect(), m);
        for i in 1..q.len() {
            self.frame(touch(i, egui::TouchPhase::Move).into_iter().chain([Event::PointerMoved(q[i])]).collect(), m);
        }
        if up {
            self.frame(vec![Self::button(q[q.len() - 1], b, false, m)], m);
            self.frame(vec![], m);
        }
    }

    fn drag(&mut self, p: &[[f64; 2]]) {
        self.drag_with(p, PointerButton::Primary, Modifiers::NONE, None);
    }

    fn click_px(&mut self, p: Pos2, b: PointerButton, m: Modifiers) {
        self.frame(vec![Event::PointerMoved(p)], m);
        self.frame(vec![Self::button(p, b, true, m)], m);
        self.frame(vec![Self::button(p, b, false, m)], m);
        self.frame(vec![], m);
    }

    fn click(&mut self, x: f64, y: f64) {
        let p = self.at(x, y);
        self.click_px(p, PointerButton::Primary, Modifiers::NONE);
        // 次のクリックが、ダブルクリックにならないように
        self.now += 1.0;
    }

    fn key(&mut self, k: Key, m: Modifiers) {
        let e = |pressed| Event::Key { key: k, physical_key: None, pressed, repeat: false, modifiers: m };
        self.frame(vec![e(true)], m);
        self.frame(vec![e(false)], Modifiers::NONE);
    }

    fn press(&mut self, k: Key) {
        self.key(k, Modifiers::NONE);
    }

    /// 書いてある文字 `t` を押す
    fn push(&mut self, t: &str) {
        let p = self.texts.iter().find(|x| x.1 == t).unwrap_or_else(|| panic!("「{t}」がない: {:?}", self.texts.iter().map(|x| &x.1).collect::<Vec<_>>())).0;
        self.click_px(p, PointerButton::Primary, Modifiers::NONE);
        self.now += 1.0;
    }

    /// 画面に出ている紙の絵と、今の絵を描き直したものの、一番大きな違い
    fn off(&mut self) -> u8 {
        let h = self.ui.here(&self.d).unwrap();
        let (cam, [w, hh]) = (self.ui.cam(&h), self.ui.paper.size());
        let s = Scene { width: 1, height: 1, nodes: h.a().nodes(&h.s().id, h.f as f64), key: 0 };
        let img = Painter::new(Box::new(|_| None)).draw(&h.p, &s, &cam.mat(), w, hh, false, None).unwrap();
        let want = lemonteavideo_ui::rgba_image(w as usize, hh as usize, &img.data);
        let got = &self.tex[&self.ui.paper.shown_id().unwrap()];
        assert_eq!((got.0, got.1.len()), (want.resolution()[0], want.pixels().len()));
        got.1.iter().zip(want.pixels()).map(|(a, b)| a.to_array().iter().zip(b.to_array()).map(|(a, b)| a.abs_diff(b)).max().unwrap()).max().unwrap()
    }

    /// 紙の、座標 (x, y) の色（乗算済み）
    fn pixel(&mut self, x: f64, y: f64) -> [u8; 4] {
        let p = (self.at(x, y) - self.ui.paper.area.unwrap().min) * self.ppp;
        let t = &self.tex[&self.ui.paper.shown_id().unwrap()];
        t.1[p.y as usize * t.0 + p.x as usize].to_array()
    }

    fn undo_len(&self) -> usize {
        self.d.editor.undo_len()
    }
}

/// 座標の (x, y) から、右へ `n` 点、`step` ずつ、上下に `amp` うねる
fn wave(x: f64, y: f64, n: usize, step: f64, amp: f64) -> Vec<[f64; 2]> {
    (0..n).map(|i| [x + i as f64 * step, y + amp * (i as f64 * 0.35).sin()]).collect()
}

fn circle(x: f64, y: f64, r: f64) -> Vec<[f64; 2]> {
    (0..=40).map(|i| { let a = i as f64 / 40.0 * std::f64::consts::TAU; [x + r * a.cos(), y + r * a.sin()] }).collect()
}

fn points(i: &Item) -> Vec<[f32; 3]> {
    let Shape::Stroke { points, .. } = &i.shape else { panic!("線でない: {i:?}") };
    points.to_vec()
}

#[test]
fn drawing_a_line_adds_one_stroke_where_the_pointer_went() {
    for ppp in [1.0, 1.5, 2.0] {
        let mut s = Stage::scaled(ppp);
        let n = s.undo_len();
        s.drag(&wave(300.0, 500.0, 30, 30.0, 60.0));
        let v = s.items(0, 0);
        assert_eq!((v.len(), s.undo_len()), (1, n + 1));
        let p = points(&v[0]);
        let (a, b) = (p[0], p[p.len() - 1]);
        assert!((a[0] - 300.0).abs() < 1.5 && (a[1] - 500.0).abs() < 1.5 && (b[0] - 1170.0).abs() < 1.5, "拡大率 {ppp}: {a:?} {b:?}");
        assert!(p.len() < 60, "{}", p.len());
        // 離したあと、描き直した絵が届くと、保存した線そのもの
        s.rest();
        assert_eq!(s.off(), 0);
        s.key(Key::Z, Modifiers::COMMAND);
        assert!(s.items(0, 0).is_empty());
        s.rest();
        assert_eq!(s.off(), 0);
    }
}

/// 描いている途中の絵が、その線を足して全体を描き直した絵と同じ（変わった所だけを描き直しても、消し残し・描き残しがない）
#[test]
fn the_line_being_drawn_looks_like_the_finished_one() {
    for (tool, pull) in [(Tool::Brush, false), (Tool::Brush, true), (Tool::Erase, false)] {
        let mut s = Stage::new();
        s.set.head = 25.0;
        s.drag(&wave(200.0, 300.0, 40, 35.0, 90.0));
        s.drag(&wave(200.0, 600.0, 40, 35.0, 90.0));
        s.rest();
        (s.ui.tool, s.set.pull, s.set.erase_size) = (tool, pull, 60.0);
        let q: Vec<Pos2> = wave(250.0, 450.0, 36, 35.0, 260.0).iter().map(|p| s.at(p[0], p[1])).collect();
        s.drag_px(&q, PointerButton::Primary, Modifiers::NONE, None, false);
        assert!(s.ui.paper.busy());
        let (count, _) = s.ui.paper.redraws;
        assert!(count > 20, "途中で何度も描き直している: {count}");
        // 途中の線を足した絵
        let live = s.ui.paper.live_item().unwrap();
        let h = s.ui.here(&s.d).unwrap();
        let mut items = h.items().to_vec();
        items.push(live);
        let mut a = h.a().clone();
        a.symbols[0].layers[0].cels[0].items = items.into();
        let (cam, [w, hh]) = (s.ui.cam(&h), s.ui.paper.size());
        let scene = Scene { width: 1, height: 1, nodes: a.nodes(&h.s().id, 0.0), key: 0 };
        let img = Painter::new(Box::new(|_| None)).draw(&h.p, &scene, &cam.mat(), w, hh, false, None).unwrap();
        let want = lemonteavideo_ui::rgba_image(w as usize, hh as usize, &img.data);
        let got = &s.tex[&s.ui.paper.shown_id().unwrap()];
        let bad = got.1.iter().zip(want.pixels()).filter(|(a, b)| a.to_array().iter().zip(b.to_array()).any(|(a, b)| a.abs_diff(b) > 12)).count();
        assert!(bad < 12, "{tool:?} ひっぱる {pull}: {bad} 画素が違う");
        // Esc でやめると、元の絵に戻る
        s.press(Key::Escape);
        s.frame(vec![Stage::button(q[35], PointerButton::Primary, false, Modifiers::NONE)], Modifiers::NONE);
        s.rest();
        assert_eq!((s.items(0, 0).len(), s.off()), (2, 0));
    }
}

#[test]
fn pen_pressure_changes_the_width() {
    let mut s = Stage::new();
    let p = wave(300.0, 500.0, 40, 25.0, 0.0);
    let force: Vec<f32> = (0..40).map(|i| 0.1 + 0.8 * i as f32 / 39.0).collect();
    s.drag_with(&p, PointerButton::Primary, Modifiers::NONE, Some(&force));
    let q = points(&s.items(0, 0)[0]);
    let w = |x: f32| q.iter().min_by(|a, b| (a[0] - x).abs().total_cmp(&(b[0] - x).abs())).unwrap()[2];
    assert!(w(320.0) < 0.25 && w(1250.0) > 0.75, "{q:?}");
    // 筆圧を使わない設定と、マウスでは、同じ太さ
    s.set.pressure = false;
    s.drag_with(&p, PointerButton::Primary, Modifiers::NONE, Some(&force));
    s.set.pressure = true;
    s.drag(&p);
    for i in [1, 2] {
        assert!(points(&s.items(0, 0)[i]).iter().all(|p| (p[2] - 1.0).abs() < 0.01), "{i}");
    }
}

#[test]
fn shift_draws_a_straight_line() {
    let mut s = Stage::new();
    s.drag_with(&wave(300.0, 500.0, 30, 30.0, 80.0), PointerButton::Primary, Modifiers::SHIFT, None);
    let p = points(&s.items(0, 0)[0]);
    let (a, b) = (p[0], p[p.len() - 1]);
    assert!(p.iter().all(|q| ((b[0] - a[0]) * (q[1] - a[1]) - (b[1] - a[1]) * (q[0] - a[0])).abs() / (b[0] - a[0]) < 0.05), "{p:?}");
}

#[test]
fn erasing_removes_what_is_below_and_can_be_undone() {
    let mut s = Stage::new();
    s.set.size = 40.0;
    s.drag(&wave(400.0, 500.0, 30, 30.0, 0.0));
    s.rest();
    assert_eq!(s.pixel(800.0, 500.0)[3], 255);
    s.press(Key::E);
    s.drag(&[[800.0, 400.0], [800.0, 450.0], [800.0, 500.0], [800.0, 550.0], [800.0, 600.0]]);
    s.rest();
    assert!(s.items(0, 0)[1].erase);
    assert_eq!((s.pixel(800.0, 500.0)[3], s.pixel(700.0, 500.0)[3]), (0, 255));
    s.key(Key::Z, Modifiers::COMMAND);
    s.rest();
    assert_eq!(s.pixel(800.0, 500.0)[3], 255);
}

#[test]
fn filling_goes_under_the_line_and_repainting_does_not_pile_up() {
    let mut s = Stage::new();
    s.drag(&circle(900.0, 500.0, 200.0));
    s.press(Key::G);
    s.set.color = Rgba([255, 200, 0, 255]);
    s.click(900.0, 500.0);
    let v = s.items(0, 0);
    assert_eq!(v.len(), 2, "{:?}", s.ui.say);
    assert!(matches!(&v[0].shape, Shape::Path { fill: Some(Paint::Color(Rgba([255, 200, 0, 255]))), .. }) && matches!(v[1].shape, Shape::Stroke { .. }), "塗りは線の下");
    s.rest();
    assert_eq!(s.pixel(900.0, 400.0), [255, 200, 0, 255]);
    // 同じ所をもう一度: 重ねずに、色だけ変わる
    s.set.color = Rgba([0, 120, 255, 255]);
    s.click(850.0, 520.0);
    let v = s.items(0, 0);
    assert!(v.len() == 2 && matches!(&v[0].shape, Shape::Path { fill: Some(Paint::Color(Rgba([0, 120, 255, 255]))), .. }), "{v:?}");
    // 線の上: 線の色が変わる
    s.click(1100.0, 500.0);
    assert!(matches!(s.items(0, 0)[1].shape, Shape::Stroke { color: Rgba([0, 120, 255, 255]), .. }));
    // 色を拾う
    s.set.color = Rgba([1, 2, 3, 255]);
    s.press(Key::I);
    s.click(880.0, 480.0);
    assert_eq!(s.set.color, Rgba([0, 120, 255, 255]));
    // 外側: 紙の端まで塗って、知らせる
    s.press(Key::G);
    s.set.color = Rgba([200, 255, 200, 255]);
    s.ui.say = None;
    s.click(200.0, 200.0);
    assert_eq!(s.items(0, 0).len(), 3);
    assert!(s.ui.say.as_ref().is_some_and(|m| m.contains("紙の端まで")));
}

#[test]
fn clicked_points_make_a_curve() {
    let mut s = Stage::new();
    s.press(Key::P);
    for (x, y) in [(300.0, 700.0), (700.0, 300.0), (1100.0, 700.0)] {
        s.click(x, y);
    }
    assert!(s.items(0, 0).is_empty(), "まだ終わっていない");
    // ダブルクリックで終わる（最後の点は 1 つ）
    let p = s.at(1500.0, 300.0);
    s.click_px(p, PointerButton::Primary, Modifiers::NONE);
    s.click_px(p, PointerButton::Primary, Modifiers::NONE);
    let q = points(&s.items(0, 0)[0]);
    for (x, y) in [(300.0f32, 700.0f32), (700.0, 300.0), (1500.0, 300.0)] {
        assert!(q.iter().any(|p| (p[0] - x).hypot(p[1] - y) < 3.0), "({x}, {y}) を通る: {q:?}");
    }
    // Esc: やめる。Enter: 終わる
    s.now += 1.0;
    s.click(300.0, 200.0);
    s.click(500.0, 200.0);
    s.press(Key::Escape);
    assert_eq!(s.items(0, 0).len(), 1);
    s.click(300.0, 200.0);
    s.click(500.0, 200.0);
    s.press(Key::Enter);
    assert_eq!(s.items(0, 0).len(), 2);
    assert!(!s.ui.playing(), "Enter は、点を終えるのに使った");
}

#[test]
fn thickness_can_be_fixed_later() {
    let mut s = Stage::new();
    s.drag(&wave(300.0, 500.0, 40, 30.0, 0.0));
    s.press(Key::W);
    let hold = |s: &mut Stage, x: f64, m: Modifiers| {
        let p = s.at(x, 500.0);
        s.drag_px(&[p; 30], PointerButton::Primary, m, None, true);
    };
    let n = s.undo_len();
    hold(&mut s, 700.0, Modifiers::NONE);
    hold(&mut s, 1200.0, Modifiers::ALT);
    assert_eq!(s.undo_len(), n + 2, "1 回のドラッグが 1 段");
    let q = points(&s.items(0, 0)[0]);
    let near = |x: f32| q.iter().min_by(|a, b| (a[0] - x).abs().total_cmp(&(b[0] - x).abs())).unwrap()[2];
    assert!(near(700.0) > 1.5 && near(1200.0) < 0.7, "{q:?}");
    s.rest();
    assert_eq!(s.off(), 0);
}

#[test]
fn selected_things_move_scale_and_delete() {
    let mut s = Stage::new();
    s.set.size = 20.0;
    s.drag(&wave(400.0, 400.0, 20, 20.0, 0.0));
    s.drag(&wave(400.0, 700.0, 20, 20.0, 0.0));
    s.press(Key::V);
    s.click(600.0, 400.0);
    assert_eq!(s.ui.sel(), [0]);
    let n = s.undo_len();
    s.drag(&[[600.0, 400.0], [650.0, 420.0], [700.0, 450.0]]);
    let v = s.items(0, 0);
    assert!((v[0].x - 100.0).abs() < 2.0 && (v[0].y - 50.0).abs() < 2.0 && s.undo_len() == n + 1, "{} {}", v[0].x, v[0].y);
    s.rest();
    assert_eq!(s.off(), 0);
    // 押しただけでは動かない
    s.click(700.0, 450.0);
    assert_eq!(s.undo_len(), n + 1);
    // 真ん中を掴んでも、回転の中心ではなく、もの自体が動く。Alt を押しながらなら、回転の中心だけ
    let c = [(400.0 + 780.0) / 2.0 + 100.0, 450.0];
    s.drag(&[c, [c[0] + 20.0, c[1]], [c[0] + 40.0, c[1]]]);
    assert!((s.items(0, 0)[0].x - v[0].x - 40.0).abs() < 2.0);
    let c = [c[0] + 40.0, c[1]];
    s.drag_with(&[c, [c[0] - 50.0, c[1]], [c[0] - 200.0, c[1]]], PointerButton::Primary, Modifiers::ALT, None);
    let v = s.items(0, 0);
    let p = geom::apply(&v[0].matrix(), v[0].origin);
    assert!((p[0] - c[0] + 200.0).abs() < 3.0 && v[0].rotation == 0.0, "{p:?} {:?}", v[0]);
    s.rest();
    assert_eq!(s.off(), 0);
    // 右の辺のつまみ（線の右の端は 780 + 140 + 太さの半分）で、横に 2 倍
    s.drag(&[[930.0, 450.0], [1000.0, 450.0], [1330.0, 450.0]]);
    let v = s.items(0, 0);
    assert!((v[0].scale_x - 2.0).abs() < 0.03 && v[0].scale_y == 1.0, "{:?}", (v[0].scale_x, v[0].scale_y));
    // 矢印のキー（続けて押したものは、まとめて 1 段）
    let n = s.undo_len();
    let x = s.items(0, 0)[0].x;
    for _ in 0..3 {
        s.press(Key::ArrowRight);
    }
    s.key(Key::ArrowRight, Modifiers::SHIFT);
    assert!((s.items(0, 0)[0].x - x - 13.0).abs() < 1e-6 && s.undo_len() == n + 1);
    // 枠で両方を選んで、消す
    s.drag(&[[200.0, 200.0], [800.0, 600.0], [1500.0, 900.0]]);
    assert_eq!(s.ui.sel(), [0, 1]);
    s.press(Key::Delete);
    assert!(s.items(0, 0).is_empty() && s.ui.sel().is_empty());
    s.key(Key::Z, Modifiers::COMMAND);
    assert_eq!(s.items(0, 0).len(), 2);
}

#[test]
fn copying_goes_to_another_picture() {
    let mut s = Stage::new();
    s.drag(&wave(400.0, 400.0, 20, 20.0, 0.0));
    s.press(Key::F7);
    assert_eq!((s.ats(0), s.items(0, 1).len()), (vec![0, 2], 0));
    s.press(Key::Comma);
    s.frame(vec![Event::Copy], Modifiers::NONE);
    s.press(Key::Period);
    s.frame(vec![Event::Paste("x".into())], Modifiers::NONE);
    assert_eq!(s.items(0, 1).len(), 1);
    assert_eq!((s.ui.tool, s.ui.sel()), (Tool::Select, &[0][..]));
    s.key(Key::D, Modifiers::COMMAND);
    assert_eq!((s.items(0, 1).len(), s.ui.sel()), (2, &[1][..]));
}

#[test]
fn frames_advance_with_the_function_keys() {
    let mut s = Stage::new();
    let frame = |s: &Stage| s.ui.views[&s.a().id].frame;
    s.drag(&wave(300.0, 500.0, 20, 20.0, 0.0));
    s.press(Key::F6);
    assert_eq!((s.ats(0), frame(&s), s.items(0, 1).len()), (vec![0, 2], 2, 1));
    s.drag(&wave(300.0, 600.0, 20, 20.0, 0.0));
    assert_eq!((s.items(0, 0).len(), s.items(0, 1).len()), (1, 2), "描いたのは、次の絵だけ");
    s.press(Key::F7);
    assert_eq!((frame(&s), s.items(0, 2).len()), (4, 0));
    s.press(Key::Comma);
    s.press(Key::F5);
    assert_eq!(s.ats(0), [0, 2, 5]);
    s.key(Key::F5, Modifiers::SHIFT);
    assert_eq!(s.ats(0), [0, 2, 4]);
    s.key(Key::F6, Modifiers::SHIFT);
    assert_eq!((s.ats(0), frame(&s)), (vec![0, 4], 0));
    s.press(Key::ArrowRight);
    s.press(Key::End);
    assert_eq!(frame(&s), 47);
    s.press(Key::Home);
    assert_eq!(frame(&s), 0);
}

/// 始めの絵を写して、離れた所で動かし、間を補間でつなぐ
#[test]
fn a_moved_copy_is_tweened() {
    let mut s = Stage::new();
    s.drag(&circle(500.0, 500.0, 100.0));
    s.ui.go(&mut s.d, 24);
    s.press(Key::F6);
    assert_eq!(s.ats(0), [0, 24]);
    s.key(Key::A, Modifiers::COMMAND);
    s.drag(&[[540.0, 540.0], [800.0, 540.0], [940.0, 540.0]]);
    assert!((s.items(0, 1)[0].x - 400.0).abs() < 2.0);
    s.press(Key::Home);
    s.push("間を動かす");
    let mid = s.a().items_at("sy1", 0, 12.0);
    assert!((mid[0].x - 200.0).abs() < 2.0, "{}", mid[0].x);
    // 途中のフレームでは、選んだものの枠も、動いた先に出る
    s.ui.go(&mut s.d, 12);
    s.rest();
    assert_eq!((s.off(), s.pixel(800.0, 500.0)[3], s.pixel(400.0, 500.0)[3]), (0, 255, 0));
    s.press(Key::Home);
    s.push("間を動かす");
    assert!(s.a().symbols[0].layers[0].cels[0].tween.is_none());
}

#[test]
fn playing_loops_and_space_pans() {
    let mut s = Stage::new();
    s.press(Key::Space);
    assert!(s.ui.playing());
    std::thread::sleep(std::time::Duration::from_millis(150));
    s.frame(vec![], Modifiers::NONE);
    let f = s.ui.views[&s.a().id].frame;
    assert!((2..30).contains(&f), "{f}");
    s.press(Key::Space);
    assert!(!s.ui.playing());
    // スペースキーを押しながらのドラッグ: 紙が動き、離しても再生しない
    let down = |pressed| Event::Key { key: Key::Space, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE };
    let a = s.at(0.0, 0.0);
    s.frame(vec![down(true)], Modifiers::NONE);
    s.drag_px(&[pos2(300.0, 200.0), pos2(320.0, 210.0), pos2(340.0, 230.0)], PointerButton::Primary, Modifiers::NONE, None, true);
    s.frame(vec![down(false)], Modifiers::NONE);
    let b = s.at(0.0, 0.0);
    assert!((b - a - vec2(40.0, 30.0)).length() < 1.1 && !s.ui.playing() && s.items(0, 0).is_empty(), "{a:?} {b:?}");
    // 動かしたあとも、描いた所に線ができる
    s.drag(&wave(300.0, 500.0, 20, 20.0, 0.0));
    let p = points(&s.items(0, 0)[0]);
    assert!((p[0][0] - 300.0).abs() < 2.0 && (p[0][1] - 500.0).abs() < 2.0);
    s.key(Key::Num0, Modifiers::COMMAND);
    assert!((s.at(0.0, 0.0) - a).length() < 1.1);
}

#[test]
fn the_sheet_moves_pictures_and_hides_layers() {
    let mut s = Stage::new();
    s.drag(&wave(300.0, 500.0, 20, 20.0, 0.0));
    for _ in 0..2 {
        s.press(Key::F6);
    }
    assert_eq!(s.ats(0), [0, 2, 4]);
    // 丸を掴んで 3 フレーム後ろへ
    let p = |s: &Stage, f: f32, r: usize| pos2(s.ui.sheet.x_of(f + 0.5), s.ui.sheet.y_of(r));
    let q = [p(&s, 4.0, 0), p(&s, 5.5, 0), p(&s, 7.0, 0)];
    s.drag_px(&q, PointerButton::Primary, Modifiers::NONE, None, true);
    assert_eq!((s.ats(0), s.ui.views[&s.a().id].frame), (vec![0, 2, 7], 7));
    // 目盛りの所をなぞると、フレームが動く
    let y = s.ui.sheet.grid.unwrap().top() + 8.0;
    let q = [pos2(s.ui.sheet.x_of(1.5), y), pos2(s.ui.sheet.x_of(9.5), y)];
    s.drag_px(&q, PointerButton::Primary, Modifiers::NONE, None, true);
    assert_eq!((s.ats(0), s.ui.views[&s.a().id].frame), (vec![0, 2, 7], 9));
    // レイヤーを足して、描く先が替わる
    s.push("+ レイヤー");
    s.press(Key::Home);
    s.drag(&wave(300.0, 300.0, 20, 20.0, 0.0));
    assert_eq!((s.a().symbols[0].layers.len(), s.items(1, 0).len(), s.items(0, 0).len()), (2, 1, 1));
    // 目の印: 隠すと、描けない
    let head = s.ui.sheet.head.unwrap();
    s.click_px(pos2(head.left() + 14.0, s.ui.sheet.y_of(0)), PointerButton::Primary, Modifiers::NONE);
    assert!(s.a().symbols[0].layers[1].hidden);
    let n = s.undo_len();
    s.press(Key::B);
    s.drag(&wave(300.0, 700.0, 20, 20.0, 0.0));
    assert!(s.undo_len() == n && s.ui.say.as_ref().is_some_and(|m| m.contains("隠しています")), "{:?}", s.ui.say);
    // 下のレイヤーの行を押すと、そちらに描ける
    s.now += 1.0;
    s.click_px(pos2(head.left() + 100.0, s.ui.sheet.y_of(1)), PointerButton::Primary, Modifiers::NONE);
    s.drag(&wave(300.0, 700.0, 20, 20.0, 0.0));
    assert_eq!(s.items(0, 0).len(), 2);
    // 並べ替え: 下の行を上へ
    let ids = |s: &Stage| s.a().symbols[0].layers.iter().map(|l| l.id.clone()).collect::<Vec<_>>();
    let before = ids(&s);
    let q = [pos2(head.left() + 100.0, s.ui.sheet.y_of(1)), pos2(head.left() + 100.0, s.ui.sheet.y_of(1) - 10.0), pos2(head.left() + 100.0, s.ui.sheet.y_of(0) - 4.0)];
    s.drag_px(&q, PointerButton::Primary, Modifiers::NONE, None, true);
    assert_eq!(ids(&s), [before[1].clone(), before[0].clone()]);
}

#[test]
fn parts_are_made_opened_and_left() {
    let mut s = Stage::new();
    s.drag(&circle(900.0, 500.0, 100.0));
    s.press(Key::V);
    s.click(1000.0, 500.0);
    s.press(Key::F8);
    let v = s.items(0, 0);
    let Shape::Symbol { symbol, play: Play::Loop, .. } = &v[0].shape else { panic!("{v:?}") };
    assert!((v[0].x - 900.0).abs() < 8.0 && (v[0].y - 500.0).abs() < 8.0, "{} {}", v[0].x, v[0].y);
    let id = symbol.clone();
    s.rest();
    assert_eq!(s.off(), 0);
    // ダブルクリックで中へ。原点が真ん中
    let p = s.at(1000.0, 500.0);
    s.click_px(p, PointerButton::Primary, Modifiers::NONE);
    s.click_px(p, PointerButton::Primary, Modifiers::NONE);
    assert_eq!(s.ui.views[&s.a().id].symbol, id);
    s.rest();
    let area = s.ui.paper.area.unwrap();
    assert!((s.at(0.0, 0.0) - area.center()).length() < 4.0, "{:?}", s.at(0.0, 0.0));
    s.press(Key::B);
    s.drag(&[[-50.0, 0.0], [-20.0, 0.0], [20.0, 0.0], [50.0, 0.0]]);
    assert_eq!(s.items(0, 0).len(), 2, "部品の中に描いた");
    // 描いても、見え方は動かない
    s.rest();
    assert!((s.at(0.0, 0.0) - area.center()).length() < 4.0);
    s.push("ステージ");
    assert_eq!(s.ui.views[&s.a().id].symbol, s.a().root);
    s.rest();
    assert_eq!(s.pixel(900.0, 500.0)[3], 255, "置いた所にも、中で描いた線が出る");
    // 部品が消えたら（元に戻すで）、ステージに戻る
    s.ui.enter(&mut s.d, &id);
    s.frame(vec![], Modifiers::NONE);
    s.key(Key::Z, Modifiers::COMMAND);
    s.key(Key::Z, Modifiers::COMMAND);
    s.frame(vec![], Modifiers::NONE);
    assert!(s.a().symbol(&id).is_none());
    assert_eq!(s.ui.views[&s.a().id].symbol, s.a().root);
}

#[test]
fn a_placed_clip_follows_the_timeline() {
    let mut s = Stage::new();
    // 1 秒の所に置いて、つなげる
    s.d.editor.project.sequences[0].settings.edit_extended = true;
    s.d.seek(1.0);
    s.push("タイムラインに置く");
    let link = s.ui.views[&s.a().id].link.clone().expect("つながる");
    let clip = find_clip(s.d.seq(), &link.clip).unwrap().clone();
    assert_eq!(clip.start, Rational::integer(1));
    s.ui.go(&mut s.d, 12);
    assert!((s.d.position() - 1.5).abs() < 0.02, "{}", s.d.position());
    // フレーム → 時刻 → フレームで、同じ絵になる
    for f in 0..48 {
        let t = s.ui.timeline_time(&s.d, f as f64).unwrap();
        let t = s.d.snap(t).as_f64();
        assert_eq!((s.ui.timeline_frame(&s.d, t).unwrap() + 1e-6) as u32, f, "{t}");
    }
    // 下に敷く映像: このクリップを除いたもの。線を描いても、同じ番号のまま（合成し直さない）
    let b = s.ui.below(&mut s.d, &s.set).unwrap();
    assert!(b.project.sequences[0].tracks.iter().all(|t| t.clips.is_empty()) && is_below(b.revision));
    s.drag(&wave(300.0, 500.0, 20, 20.0, 0.0));
    assert_eq!(s.ui.below(&mut s.d, &s.set).unwrap().revision, b.revision);
    s.d.apply(Command::SetClipTransform { timeline_id: link.timeline.clone(), clip_id: link.clip.clone(), transform: Some(lemonteavideo_core::Transform { x: 100.0, y: 0.0, scale: 0.5, rotation_deg: 0.0, opacity: 1.0, aspect_x: 1.0, aspect_y: 1.0 }) }).unwrap();
    let c = s.ui.below(&mut s.d, &s.set).unwrap();
    let (tw, th) = (s.d.seq().settings.width as f64, s.d.seq().settings.height as f64);
    let p = geom::apply(&c.m, [tw / 2.0 + 100.0, th / 2.0]);
    assert!((p[0] - 960.0).abs() < 1e-6 && (p[1] - 540.0).abs() < 1e-6, "クリップの真ん中は、紙の真ん中: {p:?}");
    // クリップを消すと、つながりが切れるだけで、タブは残る
    s.d.apply(Command::DeleteClip { timeline_id: link.timeline.clone(), clip_id: link.clip.clone() }).unwrap();
    s.frame(vec![], Modifiers::NONE);
    assert!(s.ui.is_open() && s.ui.views[&s.a().id].link.is_none() && s.ui.below(&mut s.d, &s.set).is_none());
    // アニメーションが消えると、タイムラインに戻る
    let id = s.a().id.clone();
    s.d.apply(Command::RemoveAnimation { animation_id: id }).unwrap();
    s.frame(vec![], Modifiers::NONE);
    assert!(!s.ui.is_open() && s.ui.tabs.is_empty());
}

#[test]
fn zooming_keeps_the_point_under_the_pointer() {
    let mut s = Stage::new();
    s.drag(&circle(900.0, 500.0, 100.0));
    let p = s.at(900.0, 500.0);
    s.frame(vec![Event::PointerMoved(p)], Modifiers::NONE);
    let wheel = |phase, y: f32| Event::MouseWheel { unit: egui::MouseWheelUnit::Line, delta: vec2(0.0, y), phase, source: egui::MouseWheelSource::Wheel, modifiers: Modifiers::NONE };
    let z = s.ui.paper.zoom().unwrap();
    for _ in 0..5 {
        s.frame(vec![wheel(egui::TouchPhase::Start, 0.0), wheel(egui::TouchPhase::Move, 1.0)], Modifiers::NONE);
    }
    s.rest();
    assert!(s.ui.paper.zoom().unwrap() > z * 1.5 && (s.at(900.0, 500.0) - p).length() < 1.0);
    assert_eq!(s.off(), 0, "拡大した大きさで描き直す");
    // キーでは、見えている所の真ん中を中心に
    let h = s.ui.here(&s.d).unwrap();
    let c = s.ui.cam(&h);
    let mid = s.ui.paper.center(c);
    let before = s.at(mid[0], mid[1]);
    s.press(Key::Minus);
    s.rest();
    assert!((s.at(mid[0], mid[1]) - before).length() < 0.01 && s.ui.paper.zoom().unwrap() < c.z);
}

/// 新しいアニメーションは、タイムラインと同じ解像度・フレームレート。大きな紙でも、線の太さと絵の替わる速さは同じに見える
#[test]
fn new_animations_follow_the_timeline() {
    let rate = lemonteavideo_core::Rational::new(60000, 1001);
    let mut d = Doc::new_empty();
    let settings = lemonteavideo_core::SequenceSettings { width: 7680, height: 4320, frame_rate: rate, ..d.seq().settings.clone() };
    d.apply(Command::SetTimelineSettings { timeline_id: d.seq_id.clone(), settings, adjust: None }).unwrap();
    for (kind, length) in [(AnimationKind::Transition, 60), (AnimationKind::Animation, 120)] {
        crate::animation_ui::create(&mut d, kind).unwrap();
        let a = d.editor.project.animations.last().unwrap();
        assert_eq!((a.width, a.height, a.frame_rate, a.length()), (7680, 4320, rate, length));
    }
    let id = d.open_animation.take().unwrap().0;
    let mut s = Stage::open(d, &id, 1.0);
    s.drag(&[[2000.0, 2000.0], [3500.0, 2100.0], [5000.0, 2200.0]]);
    let size = match &s.d.editor.project.animation(&id).unwrap().symbols[0].layers[0].cels[0].items[0].shape {
        Shape::Stroke { size, .. } => *size,
        o => panic!("{o:?}"),
    };
    assert_eq!(size, 12.0 * 4.0);
    s.press(Key::F7);
    assert_eq!(s.ui.view().unwrap().frame, 5, "1 秒に 12 枚");
    assert_eq!([24.0, 30.0, 59.94, 120.0].map(super::sheet::steps), [vec![1, 2, 3, 4], vec![1, 2, 3, 4, 5], vec![1, 2, 3, 4, 5, 7, 10], vec![1, 2, 3, 4, 5, 10, 15, 20]]);
}

/// 新しいアニメーションは、タイムライン設定と同期する: 設定を変えると、描いた線は同じ見た目のまま、同じ時刻の絵を見ている。オフにすると、自分で変えられる
#[test]
fn a_new_animation_follows_the_settings() {
    let rate = |n: i64| lemonteavideo_core::Rational::integer(n);
    let mut d = Doc::new_empty();
    let settings = lemonteavideo_core::SequenceSettings { width: 1920, height: 1080, frame_rate: rate(24), ..d.seq().settings.clone() };
    d.apply(Command::SetTimelineSettings { timeline_id: d.seq_id.clone(), settings: settings.clone(), adjust: None }).unwrap();
    crate::animation_ui::create(&mut d, AnimationKind::Animation).unwrap();
    let id = d.open_animation.take().unwrap().0;
    let mut s = Stage::open(d, &id, 1.0);
    assert_eq!(s.a().follows(), Some(s.d.seq_id.as_str()));
    s.drag(&[[300.0, 300.0], [900.0, 400.0], [1500.0, 300.0]]);
    let size = |s: &Stage| match &s.items(0, 0)[0].shape { Shape::Stroke { size, .. } => *size, o => panic!("{o:?}") };
    assert_eq!(size(&s), 12.0);
    s.ui.go(&mut s.d, 12);
    s.rest();
    // 紙を拡大して見ていても、全体が見える所に戻る
    s.ui.view().unwrap().cam = Some(Cam { z: 3.0, x: 100.0, y: 100.0 });
    s.rest();
    let seq = s.d.seq_id.clone();
    s.d.apply(Command::SetTimelineSettings { timeline_id: seq.clone(), settings: lemonteavideo_core::SequenceSettings { width: 3840, height: 2160, frame_rate: rate(60), ..settings }, adjust: None }).unwrap();
    s.rest();
    assert_eq!((s.a().width, s.a().height, s.a().frame_rate, s.a().length()), (3840, 2160, rate(60), 120));
    assert_eq!((s.ui.view().unwrap().frame, s.ui.view().unwrap().cam.is_none(), size(&s)), (30, true, 24.0));
    // 続けて描く線も、同じ太さ
    s.drag(&[[600.0, 1200.0], [1800.0, 1300.0], [3000.0, 1200.0]]);
    assert!(s.a().symbols[0].layers[0].cels.iter().flat_map(|c| c.items.iter()).all(|i| matches!(&i.shape, Shape::Stroke { size, .. } if *size == 24.0)));
    // 欄: 同期している間は、FPS は字だけ。オフにすると選べて、変えてもフレームの番号はそのまま
    assert!(s.texts.iter().any(|t| t.1 == tr!("タイムライン設定と同期")));
    s.d.apply(crate::animation_ui::sync(&id, "")).unwrap();
    s.rest();
    assert_eq!((s.a().follows(), s.a().width), (None, 3840));
    // 取り消していくと、見ているフレームも戻る
    for _ in 0..3 {
        assert!(s.d.undo());
    }
    s.rest();
    assert_eq!((s.a().width, s.a().frame_rate, s.ui.view().unwrap().frame), (1920, rate(24), 12));
}

/// 自作のトランジション: 前・次の映像の見本が見え、窓の形を描き変えられる
#[test]
fn a_transition_shows_the_videos_and_its_window() {
    let mut s = Stage::transition();
    assert_eq!(s.a().symbols[0].layers.len(), 4);
    let blue = |p: [u8; 4]| p[2] > p[0] + 20;
    let red = |p: [u8; 4]| p[0] > p[2] + 20;
    // 始めは前の映像だけ。真ん中まで進むと、真ん中に次の映像
    assert!(blue(s.pixel(960.0, 300.0)) && blue(s.pixel(100.0, 1000.0)));
    s.ui.go(&mut s.d, 12);
    s.rest();
    let (mid, out) = (s.pixel(960.0, 300.0), s.pixel(100.0, 1000.0));
    assert!(red(mid) && blue(out), "{mid:?} {out:?}");
    // 飾りに描くと、上に見える
    s.set.color = Rgba([0, 255, 0, 255]);
    s.set.size = 60.0;
    s.drag(&[[700.0, 300.0], [960.0, 300.0], [1200.0, 300.0]]);
    s.rest();
    assert_eq!(s.pixel(960.0, 300.0), [0, 255, 0, 255]);
    s.d.undo();
    s.rest();
    // 窓の形のレイヤー: 窓が薄い色で見え、押して選べる。ほかのレイヤーでは見えない
    s.layer(1);
    let veiled = s.pixel(960.0, 300.0);
    assert!(veiled[0] > mid[0] + 10 && veiled[1] < mid[1], "{veiled:?} {mid:?}");
    s.press(Key::V);
    s.click(960.0, 300.0);
    assert_eq!(s.ui.sel(), [0]);
    // 最後のフレームでは、窓がいっぱいに広がっている
    s.press(Key::Escape);
    s.ui.go(&mut s.d, 23);
    s.rest();
    assert!(red(s.pixel(100.0, 1000.0)), "最後は、角まで次の映像");
}

/// 窓の形のレイヤーに、線で囲んで塗る。前・次の映像は、塗りの邪魔をしない
#[test]
fn a_drawn_window_can_be_filled() {
    let mut s = Stage::transition();
    // 始めの窓を消して、描く
    s.layer(1);
    s.d.apply(Command::SetLayer { animation_id: s.a().id.clone(), symbol_id: None, layer_id: Some("window".into()), name: None, cels: Some(vec![lemonteavideo_core::animation::Cel::default()]), opacity: None, blend: None, mask: None, mask_invert: None, hidden: None, locked: None, below: None }).unwrap();
    s.rest();
    s.press(Key::B);
    s.set.size = 14.0;
    s.drag(&circle(960.0, 540.0, 250.0));
    s.press(Key::G);
    s.click(960.0, 700.0);
    let v = s.items(1, 0);
    assert_eq!((v.len(), matches!(v[0].shape, Shape::Path { .. })), (2, true), "{:?}", s.ui.say);
    s.layer(3);
    let (mid, out) = (s.pixel(960.0, 700.0), s.pixel(300.0, 700.0));
    assert!(mid[0] > mid[2] + 20 && out[2] > out[0] + 20, "塗った所だけ、次の映像: {mid:?} {out:?}");
    // 飾りのレイヤーでも、映像ではなく、線で囲まれた所を塗る
    s.press(Key::B);
    s.drag(&circle(500.0, 300.0, 120.0));
    s.press(Key::G);
    s.click(500.0, 300.0);
    let v = s.items(3, 0);
    assert_eq!(v.len(), 2, "{:?}", s.ui.say);
    assert!(s.ui.say.is_none(), "{:?}", s.ui.say);
}

/// 置いた映像は、ステージの大きさの枠で選べ、動かせる
#[test]
fn a_video_can_be_placed_and_moved() {
    let mut s = Stage::transition();
    let h = s.ui.here(&s.d).unwrap();
    assert!(s.ui.put_new(&mut s.d, &h, Item::new(Shape::Input { which: lemonteavideo_core::animation::InputKind::To })));
    s.rest();
    assert_eq!((s.ui.sel().to_vec(), s.ui.tool), (vec![0], Tool::Select));
    let h = s.ui.here(&s.d).unwrap();
    let f = s.ui.frame(&h, s.d.revision()).unwrap();
    assert!((0..4).all(|i| (f.b[i] - [0.0, 0.0, 1920.0, 1080.0][i]).abs() < 1.0), "{:?}", f.b);
    s.drag(&[[960.0, 800.0], [900.0, 800.0], [660.0, 800.0]]);
    let v = s.items(3, 0);
    assert_eq!((v[0].x.round(), v[0].y.round()), (-300.0, 0.0));
    let p = s.pixel(1800.0, 1000.0);
    assert!(p[2] > p[0] + 20, "空いた所は、前の映像: {p:?}");
}

/// ふつうのアニメーションを、あとからトランジション・文字の出し方に使えるようにできる
#[test]
fn a_drawn_animation_gets_another_use() {
    let mut s = Stage::new();
    s.drag(&[[300.0, 300.0], [600.0, 300.0]]);
    let find = |s: &Stage, t: &str| s.texts.iter().rev().find(|x| x.1 == t).map(|x| x.0);
    for (kind, name, layers, button) in [
        (AnimationKind::Transition, "トランジション", vec!["前の映像", "窓の形", "次の映像", "レイヤー 1"], "次の映像を置く"),
        (AnimationKind::TextIn, "文字の出し方", vec!["文字", "レイヤー 1"], "文字を置く"),
    ] {
        // 「使い道」を開いて選ぶ
        s.click_px(find(&s, "アニメーション").unwrap(), PointerButton::Primary, Modifiers::NONE);
        s.rest();
        s.click_px(find(&s, name).unwrap(), PointerButton::Primary, Modifiers::NONE);
        s.rest();
        assert_eq!((s.a().kind, s.a().symbols[0].layers.iter().map(|l| l.name.clone()).collect::<Vec<_>>()), (kind, layers.into_iter().map(String::from).collect()));
        assert!(s.a().notes().is_empty() && s.a().check().is_ok());
        assert!(find(&s, button).is_some());
        s.d.undo();
        s.rest();
        assert_eq!((s.a().kind, s.a().symbols[0].layers.len()), (AnimationKind::Animation, 1));
    }
}

/// 新しい文字の出し方: 見本の字と、いつもの字の所の薄い字が見える。飾りを描き足せる
#[test]
fn a_letter_shows_its_sample_and_its_place() {
    let mut d = Doc::new_empty();
    crate::animation_ui::create(&mut d, AnimationKind::TextIn).unwrap();
    let a = d.editor.project.animations[0].clone();
    assert_eq!((a.width, a.height, a.frame_rate, a.length(), a.name.as_str()), (800, 800, d.fps(), (d.fps().as_f64() * 0.8).round() as u32, "文字の出し方 1"));
    let id = d.open_animation.take().unwrap().0;
    let mut s = Stage::open(d, &id, 1.0);
    // 字の真ん中の高さの、一番濃い所（紙は別に塗るので、何もない所は透明）
    let dark = |s: &mut Stage| (300..500).step_by(4).map(|x| s.pixel(x as f64, 400.0)[3]).max().unwrap();
    assert_eq!(dark(&mut s), 36, "始めは、いつもの字の所を示す薄い字だけ");
    s.ui.view().unwrap().frame = a.length() * 8 / 10;
    s.rest();
    assert_eq!(dark(&mut s), 255, "見本の字");
    // 手前の飾りのレイヤーに描く
    s.ui.view().unwrap().frame = 0;
    s.layer(2);
    s.drag(&[[100.0, 100.0], [300.0, 120.0]]);
    assert_eq!(s.items(2, 0).len(), 1);
    assert!(s.d.editor.project.animations[0].text_layers() == [false, true, false]);
}

const UNDO: Modifiers = Modifiers::COMMAND;

/// 絵の丸を掴んだまま「元に戻す」をして、掴んだ絵がなくなっても、落ちない。Esc では、動かさずにやめる
#[test]
fn undoing_while_a_picture_is_grabbed() {
    let mut s = Stage::new();
    s.drag(&wave(300.0, 500.0, 20, 20.0, 0.0));
    s.press(Key::F6);
    s.press(Key::F6);
    assert_eq!(s.ats(0), [0, 2, 4]);
    let p = |s: &Stage, f: f32| pos2(s.ui.sheet.x_of(f + 0.5), s.ui.sheet.y_of(0));
    let q = [p(&s, 4.0), p(&s, 5.5), p(&s, 7.0)];
    s.drag_px(&q, PointerButton::Primary, Modifiers::NONE, None, false);
    s.key(Key::Z, UNDO);
    assert_eq!(s.ats(0), [0, 2]);
    s.frame(vec![Event::PointerMoved(p(&s, 8.0))], Modifiers::NONE);
    s.frame(vec![Stage::button(p(&s, 8.0), PointerButton::Primary, false, Modifiers::NONE)], Modifiers::NONE);
    s.frame(vec![], Modifiers::NONE);
    assert_eq!(s.ats(0), [0, 2]);
    // Esc
    let q = [p(&s, 2.0), p(&s, 4.5), p(&s, 6.0)];
    s.drag_px(&q, PointerButton::Primary, Modifiers::NONE, None, false);
    s.press(Key::Escape);
    s.frame(vec![Stage::button(q[2], PointerButton::Primary, false, Modifiers::NONE)], Modifiers::NONE);
    s.frame(vec![], Modifiers::NONE);
    assert_eq!(s.ats(0), [0, 2]);
}

/// 描くのに時間がかかって、「離す」と「次に押す」が 1 回の更新にまとめて届いても、どの線も残る
#[test]
fn strokes_arriving_together_are_all_kept() {
    let mut s = Stage::new();
    s.set.smooth = 0.0;
    let b = |p: Pos2, down: bool| Stage::button(p, PointerButton::Primary, down, Modifiers::NONE);
    let row = |s: &mut Stage, y: f64| [300.0, 340.0, 400.0].map(|x| s.at(x, y));
    let v: Vec<[Pos2; 3]> = (0..5).map(|i| row(&mut s, 200.0 + i as f64 * 150.0)).collect();
    let go = Event::PointerMoved;
    // 1 本目の終わりと、2 本目の始まり
    s.frame(vec![go(v[0][0])], Modifiers::NONE);
    s.frame(vec![b(v[0][0], true)], Modifiers::NONE);
    s.now += 0.2;
    s.frame(vec![go(v[0][1]), go(v[0][2]), b(v[0][2], false), go(v[1][0]), b(v[1][0], true), go(v[1][1])], Modifiers::NONE);
    // 2 本目の終わり、3 本目の全部、4 本目の始まり
    s.now += 0.2;
    s.frame(vec![go(v[1][2]), b(v[1][2], false), go(v[2][0]), b(v[2][0], true), go(v[2][1]), go(v[2][2]), b(v[2][2], false), go(v[3][0]), b(v[3][0], true)], Modifiers::NONE);
    s.frame(vec![go(v[3][1]), go(v[3][2])], Modifiers::NONE);
    s.frame(vec![b(v[3][2], false)], Modifiers::NONE);
    s.frame(vec![], Modifiers::NONE);
    let got = s.items(0, 0);
    assert_eq!(got.len(), 4);
    for (i, it) in got.iter().enumerate() {
        let p = points(it);
        let y = 200.0 + i as f32 * 150.0;
        assert!((p[0][0] - 300.0).abs() < 2.0 && p.iter().all(|p| (p[1] - y).abs() < 2.0) && (p[p.len() - 1][0] - 400.0).abs() < 2.0, "{i}: {p:?}");
    }
    s.rest();
    assert_eq!(s.off(), 0);
}

/// 点で描いている途中の「元に戻す」は、最後の点だけを外す。フレームを移ると、線は元の絵に入る
#[test]
fn undo_takes_back_the_last_point() {
    let mut s = Stage::new();
    s.drag(&wave(300.0, 900.0, 20, 20.0, 0.0));
    s.press(Key::P);
    for (x, y) in [(300.0, 300.0), (700.0, 300.0), (1100.0, 700.0)] {
        s.click(x, y);
    }
    let n = s.undo_len();
    s.key(Key::Z, UNDO);
    assert_eq!((s.items(0, 0).len(), s.undo_len()), (1, n), "前に描いた線は、消えない");
    s.press(Key::Enter);
    let p = points(&s.items(0, 0)[1]);
    assert!((p[p.len() - 1][0] - 700.0).abs() < 2.0, "{p:?}");
    // 途中で次の絵へ（F7）: 線は、描いていた絵に
    for (x, y) in [(300.0, 500.0), (700.0, 500.0)] {
        s.click(x, y);
    }
    s.press(Key::F7);
    assert_eq!((s.items(0, 0).len(), s.items(0, 1).len()), (3, 0));
    // 途中でレイヤーを足しても、線は元のレイヤーに
    s.press(Key::Home);
    for (x, y) in [(300.0, 600.0), (700.0, 600.0)] {
        s.click(x, y);
    }
    s.push("+ レイヤー");
    assert_eq!((s.items(0, 0).len(), s.a().symbols[0].layers.len()), (4, 2));
    s.rest();
    assert_eq!(s.off(), 0);
}

/// 消しゴムで消した所も塗れる。消えて見えない線は、塗る・色を拾うの相手にならない
#[test]
fn erased_places_can_be_filled() {
    let mut s = Stage::new();
    s.set.size = 20.0;
    s.drag(&circle(900.0, 500.0, 200.0));
    // 円の中へはみ出した線と、それを消した跡
    s.set.color = Rgba([200, 0, 0, 255]);
    s.drag(&[[820.0, 420.0], [900.0, 500.0], [980.0, 580.0]]);
    s.press(Key::E);
    s.set.erase_size = 60.0;
    s.drag(&[[780.0, 380.0], [900.0, 500.0], [1020.0, 620.0]]);
    s.rest();
    assert_eq!(s.pixel(900.0, 500.0)[3], 0);
    s.press(Key::G);
    s.set.color = Rgba([0, 0, 255, 255]);
    s.click(900.0, 500.0);
    s.rest();
    assert_eq!((s.pixel(900.0, 500.0), s.pixel(780.0, 560.0)), ([0, 0, 255, 255], [0, 0, 255, 255]), "消した跡も、ほかの所も: {:?}", s.ui.say);
    assert!(s.items(0, 0).iter().any(|i| matches!(i.shape, Shape::Stroke { color: Rgba([200, 0, 0, 255]), .. })), "見えない線の色は、変えない");
    // 塗った上に、線は残っている
    assert_ne!(s.pixel(1100.0, 500.0), [0, 0, 255, 255]);
    s.press(Key::I);
    s.click(900.0, 500.0);
    assert_eq!(s.set.color, Rgba([0, 0, 255, 255]));
}

/// 細い線の、まっすぐな所（点の間が空いている所）でも、太さが直せる
#[test]
fn thin_lines_can_be_thickened() {
    let mut s = Stage::new();
    s.set.size = 4.0;
    s.drag(&wave(300.0, 500.0, 40, 30.0, 0.0));
    s.press(Key::W);
    let p = s.at(900.0, 500.0);
    s.drag_px(&[p; 40], PointerButton::Primary, Modifiers::NONE, None, true);
    let q = points(&s.items(0, 0)[0]);
    let near = q.iter().min_by(|a, b| (a[0] - 900.0).abs().total_cmp(&(b[0] - 900.0).abs())).unwrap()[2];
    assert!(near > 1.7 && q.len() < 40, "{q:?}");
}

/// 片方の絵だけに塗りを足しても・1 つ消しても、同じ線どうしがつながる
#[test]
fn tweens_join_the_same_things() {
    let mut s = Stage::new();
    s.drag(&circle(500.0, 300.0, 100.0));
    s.drag(&wave(300.0, 700.0, 20, 20.0, 0.0));
    s.drag(&wave(300.0, 900.0, 20, 20.0, 0.0));
    s.ui.go(&mut s.d, 24);
    s.press(Key::F6);
    // 写した方だけ、塗って（一番下に入る）、線を 1 つ消し、もう 1 つを動かす
    s.press(Key::G);
    s.click(500.0, 300.0);
    s.press(Key::V);
    s.click(400.0, 700.0);
    s.press(Key::Delete);
    s.click(400.0, 900.0);
    s.drag(&[[500.0, 900.0], [600.0, 900.0], [900.0, 900.0]]);
    s.press(Key::Home);
    s.push("間を動かす");
    let (a, b) = (s.items(0, 0), s.items(0, 1));
    assert_eq!((a.len(), b.len()), (3, 3));
    assert!(a[0].id.is_some() && a[0].id == b[1].id, "円どうし");
    assert!(a[2].id.is_some() && a[2].id == b[2].id && a[1].id != b[2].id, "動かした線: {:?} {:?}", a.iter().map(|i| &i.id).collect::<Vec<_>>(), b.iter().map(|i| &i.id).collect::<Vec<_>>());
    assert!((s.a().items_at("sy1", 0, 12.0)[2].x - 200.0).abs() < 3.0);
}

/// 補間の途中のフレームで動かすと、ポインターの分だけ動き、その場に絵ができる
#[test]
fn moving_between_pictures_makes_one_there() {
    let mut s = Stage::new();
    s.drag(&circle(500.0, 500.0, 100.0));
    s.ui.go(&mut s.d, 24);
    s.press(Key::F6);
    s.key(Key::A, UNDO);
    s.drag(&[[540.0, 540.0], [800.0, 540.0], [940.0, 540.0]]);
    s.press(Key::Home);
    s.push("間を動かす");
    s.ui.go(&mut s.d, 18);
    s.key(Key::A, UNDO);
    s.rest();
    // 見えている所（x 800）を、下へ 200
    s.drag(&[[800.0, 520.0], [800.0, 600.0], [800.0, 720.0]]);
    assert_eq!(s.ats(0), [0, 18, 24]);
    let v = s.items(0, 1);
    assert!((v[0].x - 300.0).abs() < 3.0 && (v[0].y - 200.0).abs() < 3.0, "{} {}", v[0].x, v[0].y);
    assert_eq!((s.items(0, 0)[0].x, s.items(0, 0)[0].y), (0.0, 0.0), "始めの絵は、そのまま");
    assert!(s.a().symbols[0].layers[0].cels[1].tween.is_some() && s.ui.sel() == [0]);
    s.rest();
    assert_eq!(s.off(), 0);
    s.key(Key::Z, UNDO);
    assert_eq!(s.ats(0), [0, 24], "1 回で戻る");
}

/// 部品を、別のアニメーションに貼る: 部品（その中の部品も）も一緒に入り、2 度目は増えない
#[test]
fn parts_can_be_pasted_into_another_animation() {
    let mut s = Stage::new();
    s.drag(&circle(900.0, 500.0, 100.0));
    s.key(Key::A, UNDO);
    s.press(Key::F8);
    s.key(Key::A, UNDO);
    s.press(Key::F8);
    s.frame(vec![Event::Copy], Modifiers::NONE);
    let from = s.a().clone();
    assert_eq!(from.symbols.len(), 3);
    // もう 1 つのアニメーションには、同じ番号の別の部品がある
    crate::animation_ui::create(&mut s.d, AnimationKind::Animation).unwrap();
    let id = s.d.open_animation.take().unwrap().0;
    let cel = |items: Vec<Item>| lemonteavideo_core::animation::Cel::new(0, items);
    let layer = lemonteavideo_core::animation::AnimLayer { cels: vec![cel(vec![])], ..lemonteavideo_core::animation::AnimLayer::new("la1", "x") };
    s.d.apply(Command::SetSymbol { animation_id: id.clone(), symbol_id: Some("sy2".into()), name: Some("別の部品".into()), length: Some(1), layers: Some(vec![layer]) }).unwrap();
    let mut u = std::mem::take(&mut s.ui);
    u.open(&mut s.d, &id, None);
    u.take_message();
    for n in 1..=2 {
        u.paste(&mut s.d);
        assert!(u.say.is_none(), "{:?}", u.say);
        let a = s.d.editor.project.animation(&id).unwrap();
        assert_eq!((a.symbols.len(), a.symbols[0].layers[0].cels[0].items.len()), (4, n), "部品は、2 度目には増えない");
        let Shape::Symbol { symbol, .. } = &a.symbols[0].layers[0].cels[0].items[n - 1].shape else { panic!() };
        let outer = a.symbol(symbol).unwrap();
        let Shape::Symbol { symbol, .. } = &outer.layers[0].cels[0].items[0].shape else { panic!() };
        assert!(matches!(a.symbol(symbol).unwrap().layers[0].cels[0].items[0].shape, Shape::Stroke { .. }));
    }
}

/// 終わりより後ろにはみ出した絵を右クリックで消すと、その絵が消える（見えている絵ではなく）
#[test]
fn a_picture_past_the_end_can_be_removed() {
    let mut s = Stage::new();
    s.drag(&wave(300.0, 500.0, 20, 20.0, 0.0));
    for _ in 0..3 {
        s.press(Key::F6);
    }
    let id = s.a().id.clone();
    s.d.apply(Command::SetSymbol { animation_id: id, symbol_id: Some("sy1".into()), name: None, length: Some(5), layers: None }).unwrap();
    s.frame(vec![], Modifiers::NONE);
    assert_eq!((s.ats(0), s.a().length()), (vec![0, 2, 4, 6], 5));
    let p = pos2(s.ui.sheet.x_of(6.5), s.ui.sheet.y_of(0));
    s.click_px(p, PointerButton::Secondary, Modifiers::NONE);
    s.rest();
    s.push("絵を消す (Shift+F6)");
    assert_eq!(s.ats(0), [0, 2, 4]);
}

/// 部品の中から戻ると、描いていたレイヤーに戻る
#[test]
fn leaving_a_part_returns_to_the_same_layer() {
    let mut s = Stage::new();
    s.drag(&circle(900.0, 500.0, 100.0));
    s.key(Key::A, UNDO);
    s.press(Key::F8);
    s.push("+ レイヤー");
    s.push("+ レイヤー");
    s.layer(1);
    let id = s.a().symbols[0].layers[1].id.clone();
    let part = s.a().symbols[1].id.clone();
    s.ui.enter(&mut s.d, &part);
    s.rest();
    s.push("ステージ");
    assert_eq!((s.ui.view().unwrap().layer.clone(), s.ui.view().unwrap().symbol.clone()), (id, s.a().root.clone()));
}
