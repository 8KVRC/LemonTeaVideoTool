//! 作画の画面の自己テスト（`--autotest-animation`）の台本: 本物の入力と同じイベントで、ねこを描いて動かす。画面を撮る所は `Shot`。

use super::{Draw, Settings, Tool};
use crate::state::Doc;
use eframe::egui::{Event, Key, Modifiers, PointerButton, Pos2, TouchDeviceId, TouchId, TouchPhase, vec2};
use lemonteavideo_core::animation::Rgba;
use lemonteavideo_core::command::Command;

pub type Timed = Vec<(f64, Vec<Event>, Modifiers)>;

pub enum Step {
    /// 画面の外からの操作（新しく作る・色を選ぶなど）
    Do(fn(&mut Draw, &mut Doc, &mut Settings)),
    /// 紙の座標の点を通るドラッグ。筆圧があればペン。最後の値は、離すか
    Drag(Vec<[f64; 2]>, Option<Vec<f32>>, bool),
    Click(f64, f64),
    Key(Key, Modifiers),
    /// 区画を前に出す
    Panel(crate::layout::Panel),
    /// エフェクトの一覧を、この見出しまで送る
    Reveal(&'static str),
    /// 画面を `<出力>_<名前>.png` に撮る
    Shot(&'static str),
    Wait(f64),
}

fn oval(x: f64, y: f64, a: f64, b: f64, from: f64) -> Vec<[f64; 2]> {
    (0..=48).map(|i| { let t = from + i as f64 / 47.0 * std::f64::consts::TAU; [x + a * t.cos(), y + b * t.sin()] }).collect()
}

/// 点を通る折れ線を、`n` 等分した点に
fn path(p: &[[f64; 2]], n: usize) -> Vec<[f64; 2]> {
    let q: Vec<super::stroke::Pt> = p.iter().map(|p| [p[0], p[1], 1.0]).collect();
    let f = super::stroke::finer(&q, 4.0);
    (0..=n).map(|i| { let k = f[i * (f.len() - 1) / n]; [k[0], k[1]] }).collect()
}

/// 押して、だんだん強く、だんだん弱く
fn force(n: usize) -> Vec<f32> {
    (0..n).map(|i| 0.15 + 0.75 * (i as f32 / (n - 1) as f32 * std::f32::consts::PI).sin()).collect()
}

/// ねこの線（始めの絵）。`up` は、耳と目の高さのずれ
fn cat(up: f64) -> Vec<Step> {
    let mut v = Vec::new();
    let mut line = |p: Vec<[f64; 2]>, pen: bool| { let f = pen.then(|| force(p.len())); v.push(Step::Drag(p, f, true)) };
    line(oval(960.0, 600.0, 330.0, 260.0, -1.4), false);
    line(path(&[[712.0, 470.0], [676.0, 320.0 - up], [690.0, 230.0 - up], [780.0, 290.0 - up], [885.0, 385.0]], 36), false);
    line(path(&[[1208.0, 470.0], [1244.0, 320.0 - up], [1230.0, 230.0 - up], [1140.0, 290.0 - up], [1035.0, 385.0]], 36), false);
    line(oval(840.0, 570.0 - up * 0.2, 26.0, 40.0, -1.5), false);
    line(oval(1080.0, 570.0 - up * 0.2, 26.0, 40.0, -1.5), false);
    line(path(&[[900.0, 680.0], [925.0, 712.0], [958.0, 690.0], [960.0, 660.0], [962.0, 690.0], [995.0, 712.0], [1020.0, 680.0]], 40), true);
    for (y, d) in [(640.0, -18.0), (684.0, 6.0), (728.0, 30.0)] {
        line(path(&[[730.0, y], [640.0, y + d * 0.6], [560.0, y + d]], 18), true);
        line(path(&[[1190.0, y], [1280.0, y + d * 0.6], [1360.0, y + d]], 18), true);
    }
    v
}

fn color(v: &mut Vec<Step>, f: fn(&mut Draw, &mut Doc, &mut Settings), at: &[[f64; 2]]) {
    v.push(Step::Do(f));
    v.extend(at.iter().map(|p| Step::Click(p[0], p[1])));
}

pub fn steps() -> Vec<Step> {
    let n = Modifiers::NONE;
    let mut v = vec![
        // 新しいアニメーションを、再生位置に置いて開く
        Step::Do(|_, d, set| {
            *set = Settings::default();
            // 台本の座標は、1920x1080 の紙のもの
            let id = d.apply(Command::CreateAnimation { timeline_id: None, name: "ねこ".into(), kind: None, width: Some(1920), height: Some(1080), frame_rate: None, length: Some(12), root: None, symbols: Vec::new() }).map(|o| o.created[0].clone()).unwrap_or_default();
            let r = d.place(lemonteavideo_core::ClipSource::Animation { animation_id: id.clone(), play: Default::default(), snap_frames: false });
            println!("autotest: [作画] 置く {r:?}");
            d.open_animation = Some((id, d.selected.first().cloned()));
        }),
        Step::Wait(1.0),
        Step::Shot("start"),
        Step::Do(|_, _, set| (set.size, set.color, set.under_alpha) = (14.0, Rgba([0x4a, 0x34, 0x16, 255]), 35.0)),
    ];
    v.extend(cat(0.0));
    // 描いている途中
    v.push(Step::Drag(path(&[[800.0, 900.0], [900.0, 960.0], [1020.0, 940.0], [1130.0, 880.0], [1200.0, 800.0]], 50), None, false));
    v.push(Step::Shot("live"));
    v.push(Step::Key(Key::Escape, n));
    // 塗る
    v.push(Step::Key(Key::G, n));
    color(&mut v, |_, _, s| s.color = Rgba([0xff, 0xc9, 0x7a, 255]), &[[960.0, 780.0]]);
    color(&mut v, |_, _, s| s.color = Rgba([0xff, 0x9d, 0x8a, 255]), &[[745.0, 330.0], [1175.0, 330.0]]);
    color(&mut v, |_, _, s| s.color = Rgba([0x4a, 0x34, 0x16, 255]), &[[840.0, 570.0], [1080.0, 570.0]]);
    v.push(Step::Shot("filled"));
    // 次の絵: 前の絵を透かして、少し違う形を描く
    v.push(Step::Key(Key::F7, n));
    v.push(Step::Key(Key::B, n));
    v.push(Step::Do(|_, _, s| s.color = Rgba([0x4a, 0x34, 0x16, 255])));
    v.extend(cat(34.0));
    v.push(Step::Shot("onion"));
    // 写して次へ・補間: 選んで動かす
    v.push(Step::Key(Key::F6, n));
    v.push(Step::Key(Key::V, n));
    v.push(Step::Click(960.0, 857.0));
    v.push(Step::Shot("select"));
    v.push(Step::Drag(vec![[960.0, 857.0], [990.0, 880.0], [1020.0, 900.0]], None, true));
    v.push(Step::Do(|t, d, _| {
        // 始めの絵を選んで、部品にまとめ、2 枚先まで動かす
        t.go(d, 0);
        t.tool = Tool::Select;
        let n = t.here(d).map_or(0, |h| h.items().len());
        t.select((0..n).collect());
    }));
    v.push(Step::Key(Key::F8, n));
    v.push(Step::Wait(0.4));
    v.push(Step::Shot("part"));
    v.push(Step::Do(|t, d, _| {
        let id = t.here(d).and_then(|h| h.a().symbols.last().map(|s| s.id.clone())).unwrap_or_default();
        t.enter(d, &id);
    }));
    v.push(Step::Wait(0.4));
    v.push(Step::Shot("inside"));
    v.push(Step::Do(|t, d, _| {
        let root = t.here(d).map(|h| h.a().root.clone()).unwrap_or_default();
        t.enter(d, &root);
    }));
    // 再生
    v.push(Step::Key(Key::Space, n));
    v.push(Step::Wait(1.3));
    v.push(Step::Key(Key::Space, n));
    v.push(Step::Wait(0.3));
    v.push(Step::Shot("played"));
    // タイムライン設定と同期してから、設定の解像度とフレームレートを 2 倍にする（絵の見た目は同じまま）
    v.push(Step::Do(|t, d, _| {
        let id = t.here(d).map(|h| h.a().id.clone()).unwrap_or_default();
        // タイムラインがいくつもあると、同期する相手を選ぶ欄が出る
        let tall = lemonteavideo_core::SequenceSettings { width: 1080, height: 1920, ..d.seq().settings.clone() };
        let _ = d.apply(Command::CreateTimeline { name: "縦長の版".into(), settings: Some(tall) });
        println!("autotest: [作画] 同期 {:?}", d.apply(crate::animation_ui::sync(&id, &d.seq_id)).map(|_| ()));
        t.select(Vec::new());
        t.go(d, 6);
    }));
    v.push(Step::Wait(0.5));
    v.push(Step::Shot("sync"));
    v.push(Step::Do(|_, d, _| {
        let mut s = d.seq().settings.clone();
        (s.width, s.height, s.frame_rate) = (s.width * 2, s.height * 2, s.frame_rate * lemonteavideo_core::Rational::integer(2));
        let r = d.apply(Command::SetTimelineSettings { timeline_id: d.seq_id.clone(), settings: s, adjust: Some(lemonteavideo_core::command::LayoutAdjust::Fill) });
        println!("autotest: [作画] 設定を 2 倍に {:?} {:?}", r.map(|_| ()), d.editor.project.animations.iter().map(|a| (a.width, a.height, a.frame_rate, a.length())).collect::<Vec<_>>());
    }));
    v.push(Step::Wait(0.5));
    v.push(Step::Shot(""));
    v
}

/// 自作のトランジションを作って、クリップの切れ目に付ける
pub fn switch_steps() -> Vec<Step> {
    use lemonteavideo_core::{ClipSource, Rational, TrackKind, animation::AnimationKind};
    let n = Modifiers::NONE;
    let mut v = vec![
        // 読み込んだ 2 本を、3 秒ずつ並べる
        Step::Do(|_, d, set| {
            *set = Settings::default();
            let ids: Vec<String> = d.editor.project.media.iter().map(|m| m.id.clone()).collect();
            let old: Vec<String> = d.seq().tracks.iter().flat_map(|t| &t.clips).map(|c| c.id.clone()).collect();
            d.selected = old;
            let _ = d.delete_selected();
            let track = d.seq().tracks.iter().find(|t| t.kind == TrackKind::Video).map(|t| t.id.clone()).unwrap_or_default();
            let clip = |i: usize| Command::AddClip { timeline_id: d.seq_id.clone(), track_id: track.clone(), source: ClipSource::Media { media_id: ids[i % ids.len()].clone(), stream_index: None }, start: Rational::integer(i as i64 * 3), source_in: Rational::integer(2), duration: Rational::integer(3), link: None };
            // 2 つ目は、逆さまにして見分ける
            let r = d.apply_batch(vec![clip(0), clip(1)]).and_then(|o| d.apply(Command::SetClipTransform { timeline_id: d.seq_id.clone(), clip_id: o[1].created[0].clone(), transform: Some(lemonteavideo_core::Transform { x: 0.0, y: 0.0, scale: 1.0, rotation_deg: 180.0, opacity: 1.0, aspect_x: 1.0, aspect_y: 1.0 }) })).map(|_| ());
            println!("autotest: [自作のトランジション] 並べる {r:?} / 作る {:?}", crate::animation_ui::create(d, AnimationKind::Transition));
        }),
        Step::Wait(1.0),
        Step::Do(|t, d, _| t.go(d, 10)),
        Step::Wait(0.3),
        Step::Shot("window"),
        // 飾り: 途中のフレームに、新しい絵を足して描く
        Step::Key(Key::F7, n),
        Step::Do(|_, _, s| (s.size, s.color) = (34.0, Rgba([0xff, 0xd9, 0x3b, 255]))),
    ];
    for i in 0..10 {
        let t = i as f64 / 10.0 * std::f64::consts::TAU;
        let at = |r: f64| [960.0 + r * t.cos(), 540.0 + r * t.sin()];
        v.push(Step::Drag(path(&[at(440.0), at(470.0), at(520.0)], 12), None, true));
    }
    v.push(Step::Shot("drawn"));
    // マスクのレイヤーを選ぶと、窓の形が薄く見える
    v.push(Step::Do(|t, d, _| {
        if let (Some(h), Some(v)) = (t.here(d), t.view()) {
            v.layer = h.s().layers[1].id.clone();
        }
        t.tool = Tool::Select;
    }));
    v.push(Step::Wait(0.4));
    v.push(Step::Shot("mask"));
    // タイムラインの切れ目に付ける
    v.push(Step::Do(|t, d, _| {
        t.to_timeline(d);
        let id = d.editor.project.animations.last().map(|a| a.id.clone()).unwrap_or_default();
        let clip = d.seq().tracks.iter().flat_map(|t| &t.clips).nth(1).map(|c| c.id.clone()).unwrap_or_default();
        let r = d.place_transition(&clip, false, true, Some(lemonteavideo_core::TransitionKind::Animation(lemonteavideo_core::name::Name::new(&id))));
        println!("autotest: [自作のトランジション] 付ける {r:?} {:?}", d.selected_transitions.first().and_then(|s| d.transition_of(s)));
        d.seek(2.95);
    }));
    v.push(Step::Panel(crate::layout::Panel::Effects));
    v.push(Step::Wait(1.5));
    v.push(Step::Shot("cut"));
    // 切れ目を通して再生する（途中で撮る）
    v.push(Step::Do(|_, d, _| {
        d.seek(2.0);
        d.set_playing(true);
    }));
    v.push(Step::Wait(1.1));
    v.push(Step::Shot(""));
    v
}

/// 自作の文字の出し方の台本（`--autotest-own-text`）: ひな形を開き、飾りを描き足して、文字のクリップに付けて再生する
pub fn letter_steps() -> Vec<Step> {
    use lemonteavideo_core::animation::AnimationKind;
    let n = Modifiers::NONE;
    let mut v = vec![
        Step::Do(|_, d, set| {
            *set = Settings::default();
            // 一覧の「+ 出し方」などが押せるように
            let mut st = d.seq().settings.clone();
            st.edit_extended = true;
            let _ = d.apply(Command::SetTimelineSettings { timeline_id: d.seq_id.clone(), settings: st, adjust: None });
            let size = d.seq().settings.height as f64 / 5.0;
            let track = d.apply(Command::AddTrack { timeline_id: d.seq_id.clone(), kind: lemonteavideo_core::TrackKind::Video, name: "字".into() }).map(|o| o.created[0].clone()).unwrap_or_default();
            let style = lemonteavideo_core::TextStyle { size, color: "#FFFFFF".into(), outline_color: "#4A3416".into(), outline_width: size / 14.0, ..Default::default() };
            let zero = lemonteavideo_core::Rational::ZERO;
            let r = d.apply(Command::AddClip { timeline_id: d.seq_id.clone(), track_id: track, source: lemonteavideo_core::ClipSource::Text { text: "レモンティー".into(), style }, start: zero, source_in: zero, duration: lemonteavideo_core::Rational::integer(5), link: None });
            println!("autotest: [文字の出し方] 置く {:?} / 作る {:?}", r.map(|_| ()), crate::animation_ui::create(d, AnimationKind::TextIn));
        }),
        Step::Wait(1.0),
        Step::Do(|t, d, _| {
            let n = d.editor.project.animations.last().map_or(0, |a| a.length());
            t.go(d, n * 45 / 100);
        }),
        Step::Wait(0.4),
        Step::Shot("start"),
        // 手前の飾りの、途中のフレームに描き足す
        Step::Do(|t, d, s| {
            if let (Some(h), Some(v)) = (t.here(d), t.view()) {
                v.layer = h.s().layers[2].id.clone();
            }
            (s.size, s.color) = (22.0, Rgba([0x63, 0xbd, 0x4d, 255]));
        }),
        Step::Key(Key::F6, n),
    ];
    for i in 0..5 {
        let t = (i as f64 / 5.0 - 0.25) * std::f64::consts::TAU;
        let at = |r: f64, a: f64| [400.0 + r * (t + a).cos(), 400.0 + r * (t + a).sin()];
        v.push(Step::Drag(path(&[at(250.0, 0.0), at(300.0, 0.05), at(340.0, 0.0)], 10), None, true));
    }
    v.push(Step::Shot("drawn"));
    v.push(Step::Do(|t, d, _| {
        t.to_timeline(d);
        let id = d.editor.project.animations.last().map(|a| a.id.clone()).unwrap_or_default();
        let clip = d.seq().tracks.iter().flat_map(|t| &t.clips).find(|c| matches!(c.source, lemonteavideo_core::ClipSource::Text { .. })).map(|c| c.id.clone()).unwrap_or_default();
        d.selected = vec![clip.clone()];
        println!("autotest: [文字の出し方] 付ける {:?}", crate::effects_ui::set_own(d, &clip, lemonteavideo_core::name::Name::new(&id)));
        crate::effects_ui::SCROLL_HERE.store(true, std::sync::atomic::Ordering::Relaxed);
        d.seek(0.85);
    }));
    v.push(Step::Panel(crate::layout::Panel::Effects));
    v.push(Step::Wait(1.5));
    v.push(Step::Shot("clip"));
    v.push(Step::Reveal(crate::fx_ui::own_name(crate::own_tr::Sort::Text)));
    v.push(Step::Wait(0.4));
    v.push(Step::Shot("list"));
    v.push(Step::Do(|_, d, _| {
        d.seek(3.0);
        d.set_playing(true);
    }));
    v.push(Step::Wait(1.2));
    v.push(Step::Shot(""));
    v
}

impl Draw {
    /// 紙の座標 → 画面の点
    fn screen_at(&mut self, d: &Doc, x: f64, y: f64) -> Pos2 {
        let (Some(h), Some(area)) = (self.here(d), self.paper.area) else { return Pos2::ZERO };
        let p = self.cam(&h).to([x, y]);
        area.min + vec2(p[0] as f32, p[1] as f32) / self.paper.scale()
    }

    /// 1 手の入力（時刻の付いたイベント）
    pub fn auto_input(&mut self, d: &Doc, s: &Step) -> Timed {
        let m = Modifiers::NONE;
        let button = |p: Pos2, pressed| Event::PointerButton { pos: p, button: PointerButton::Primary, pressed, modifiers: m };
        match s {
            Step::Drag(p, f, up) => {
                let q: Vec<Pos2> = p.iter().map(|p| self.screen_at(d, p[0], p[1])).collect();
                let touch = |i: usize, phase| f.as_ref().map(|f| Event::Touch { device_id: TouchDeviceId(7), id: TouchId(1), phase, pos: q[i], force: Some(f[i]) });
                let mut v: Timed = vec![(0.0, vec![Event::PointerMoved(q[0])], m)];
                v.push((0.03, touch(0, TouchPhase::Start).into_iter().chain([Event::PointerMoved(q[0]), button(q[0], true)]).collect(), m));
                v.extend((1..q.len()).map(|i| (0.03 + i as f64 * 0.012, touch(i, TouchPhase::Move).into_iter().chain([Event::PointerMoved(q[i])]).collect(), m)));
                if *up {
                    let i = q.len() - 1;
                    v.push((0.05 + q.len() as f64 * 0.012, touch(i, TouchPhase::End).into_iter().chain([button(q[i], false)]).collect(), m));
                }
                v
            }
            Step::Click(x, y) => {
                let p = self.screen_at(d, *x, *y);
                vec![(0.0, vec![Event::PointerMoved(p)], m), (0.4, vec![button(p, true)], m), (0.45, vec![button(p, false)], m)]
            }
            Step::Key(k, mods) => {
                let e = |pressed| Event::Key { key: *k, physical_key: None, pressed, repeat: false, modifiers: *mods };
                vec![(0.0, vec![e(true)], *mods), (0.05, vec![e(false)], m)]
            }
            _ => Vec::new(),
        }
    }

    /// 様子を書き出す 1 行
    pub fn auto_say(&mut self, d: &Doc) -> String {
        let Some(h) = self.here(d) else { return "開いていない".into() };
        let cels: Vec<String> = h.at().layer().cels.iter().map(|c| format!("{}:{}", c.at, c.items.len())).collect();
        format!("{} / {} フレーム {} 絵 [{}] 選択 {:?} 描く時間 {:.1} ms 描き直し {} 回 {:.1} 百万画素 {}", h.a().name, h.s().name, h.f, cels.join(" "), self.sel(), self.paper.ms, self.paper.redraws.0, self.paper.redraws.1 as f64 / 1e6, self.say.as_deref().unwrap_or(""))
    }

    /// 頼んだ絵が届いて、途中の操作もない（再生中は待たない。最適化していない exe では、描くのが追い付かず、いつまでも届かない）
    pub fn auto_ready(&self) -> bool {
        !self.is_open() || self.play.is_some() || self.paper.settled()
    }
}
