//! 「長さを指定」の画面: 選んだクリップの長さを時刻の形 (00:00:05:00) で入れて、まとめて決める（`Command::SetClipDuration`）。
//!
//! 右クリックのメニュー・インスペクターの長さのボタン・Ctrl+R で開く（`Doc::open_length`）。タイムラインと同じ窓に出し、
//! 開いている間もクリップを選び直せる。決める前の見込み（何個がその長さになるか）も、決めるときと同じ計算（`lengths::plan`）で出す。
//! 「速度を変えて合わせる」がオンなら、映る範囲はそのままで速度を変える（インスペクターの「速度」の「長さから決める」は、オンで開く）

use crate::speed_ui::percent_label;
use crate::state::Doc;
use crate::timeline_ui::{fmt_tc, parse_tc};
use eframe::egui::{self, RichText};
use lemonteavideo_core::Rational;
use lemonteavideo_core::command::Command;
use lemonteavideo_core::lengths::{self, LengthBy, LengthFollow, LengthPlan, LengthStop};
use std::collections::HashSet;

/// 入れられる長さの上限（秒。100 時間）
const MAX_SECS: f64 = 360_000.0;

#[derive(Default)]
pub struct LengthUi {
    /// 入力中の文字（開いているときだけ）
    text: Option<String>,
    /// 開いた直後（入力欄へカーソルを移して、全部を選ぶ）
    focus: bool,
    /// 選んだ「後ろのクリップ」の扱い（通常のクリップ・マルチカメラのカットで別々に覚える。None は既定のまま）
    follow: [Option<LengthFollow>; 2],
    /// 「速度を変えて合わせる」（覚えているもの, 今の画面のもの。インスペクターの「速度」から開いたときは、今の画面だけオン）
    fit: [bool; 2],
    /// 前のコマで、どの欄にもカーソルがなかった
    idle: bool,
}

/// 入力した文字を長さに。頭に + / - があれば、今の長さに足す・引く長さ（全角の数字・記号も読む）
pub fn parse_length(s: &str, fps: Rational) -> Option<LengthBy> {
    let s: String = s.trim().chars().map(|c| if ('０'..='９').contains(&c) { char::from_u32(c as u32 - '０' as u32 + '0' as u32).unwrap_or(c) } else { c }).collect();
    let (sign, body) = match s.chars().next()? {
        '+' | '＋' => (Some(1), &s[s.chars().next()?.len_utf8()..]),
        '-' | '－' | '−' => (Some(-1), &s[s.chars().next()?.len_utf8()..]),
        _ => (None, s.as_str()),
    };
    // 符号は 1 つだけ
    if body.trim_start().starts_with(['+', '-']) {
        return None;
    }
    let f = fps.as_f64();
    let t = parse_tc(body, f, 0.0).filter(|t| *t <= MAX_SECS)?;
    let v = Rational::from_frames((t * f).round() as i64, fps);
    match sign {
        Some(1) => Some(LengthBy::Add(v)),
        Some(_) => Some(LengthBy::Add(-v)),
        None => (v > Rational::ZERO).then_some(LengthBy::To(v)),
    }
}

/// 長さを決められる、選んでいるクリップ（ロックしたトラックのものは除く）
fn selected(doc: &Doc) -> Vec<String> {
    let sel: HashSet<&str> = doc.selected.iter().map(|x| x.as_str()).collect();
    doc.seq().tracks.iter().filter(|t| !t.locked).flat_map(|t| &t.clips).filter(|c| sel.contains(c.id.as_str())).map(|c| c.id.clone()).collect()
}

/// リンクした映像と音声を一緒に変えるか: 「リンク」がオンで、リンクした相手をわざと外して選んでいない（Alt+クリックなど）
fn linked(doc: &Doc, ids: &[String]) -> bool {
    let sel: HashSet<&str> = ids.iter().map(|x| x.as_str()).collect();
    let clips = || doc.seq().tracks.iter().filter(|t| !t.locked).flat_map(|t| &t.clips);
    let links: HashSet<&str> = clips().filter(|c| sel.contains(c.id.as_str())).filter_map(|c| c.link.as_deref()).collect();
    doc.linked && !clips().any(|c| !sel.contains(c.id.as_str()) && c.link.as_deref().is_some_and(|l| links.contains(l)))
}

/// 決めたときの見込みの説明: (長さ, 注意の行)
fn summary(plan: &LengthPlan, fps: f64) -> (String, Vec<String>) {
    let tc = |v: Rational| fmt_tc(v.as_f64(), fps);
    let lens = || plan.targets.iter().map(|t| t.after);
    let (lo, hi) = (lens().min().unwrap_or_default(), lens().max().unwrap_or_default());
    let len = if lo == hi { tc(lo) } else { tf!("{} 〜 {}", tc(lo), tc(hi)) };
    let count = |w: LengthStop| plan.targets.iter().filter(|t| t.stop == Some(w)).count();
    let mut notes = Vec::new();
    // 速度（変える前 → 変えたあと。いくつもあれば、それぞれ一番遅いものから速いものまで）
    let speeds = |of: fn((Rational, Rational)) -> Rational| {
        let v = || plan.targets.iter().filter_map(|t| t.speed).map(of);
        let (lo, hi) = (v().min()?, v().max()?);
        Some(if lo == hi { percent_label(lo) } else { tf!("{} 〜 {}", percent_label(lo), percent_label(hi)) })
    };
    if let Some((a, b)) = speeds(|s| s.0).zip(speeds(|s| s.1)) {
        notes.push(tf!("速度: {a} → {b}"));
    }
    for (k, text) in [
        (plan.hidden.len(), nt!("リンクした音声 {k} 個が前後の音にすべて隠れるので、変えられません (前後の音を短くするか、「リンク」をオフに)")),
        (count(LengthStop::Source), nt!("{k} 個は、素材の足りる所までになります")),
        (count(LengthStop::Neighbor), nt!("{k} 個は、隣のクリップに当たる所までになります")),
        (count(LengthStop::OneFrame), nt!("{k} 個は、1 フレームまでになります")),
        (count(LengthStop::Speed), nt!("{k} 個は、速度の限り (10%〜1000%) までになります")),
        (plan.left, nt!("音声 {k} 個は、映像とそろっていないので変えません")),
        (plan.still, nt!("音声 {k} 個は動かないので、後ろの映像との位置が変わります")),
    ] {
        if k > 0 {
            notes.push(lemonteavideo_i18n::tr(text).replace("{k}", &k.to_string()));
        }
    }
    if plan.total.0 != plan.total.1 {
        notes.push(tf!("タイムラインの長さ: {} → {}", tc(plan.total.0), tc(plan.total.1)));
    }
    (len, notes)
}

impl LengthUi {
    /// 閉じる（別のプロジェクトに替わったとき）
    pub fn close(&mut self) {
        self.text = None;
    }

    /// 開く印（`Doc::open_length`）があれば開き、開いていれば出す
    pub fn show(&mut self, ctx: &egui::Context, doc: &mut Doc, msg: &mut Option<String>) {
        let (ask, ask_fit) = (std::mem::take(&mut doc.open_length), std::mem::take(&mut doc.open_length_fit));
        if !ask && self.text.is_none() {
            return;
        }
        let ids = selected(doc);
        let (fps, sid) = (doc.fps(), doc.seq_id.clone());
        let rate = fps.as_f64();
        // 今の長さと速度（長さを決めるクリップだけ）
        let now = lengths::plan(&doc.editor.project, &sid, &ids, LengthBy::Add(Rational::ZERO), LengthFollow::Stay, false, true).unwrap_or_default();
        let lens = || now.targets.iter().map(|t| t.before);
        let Some((lo, hi)) = lens().min().zip(lens().max()) else {
            // 選んでいない（開いている間に外した・ロックした）
            if ask {
                *msg = Some(tr!("長さを決めるクリップを選んでください (ロックしたトラックのクリップは変えられません)").into());
            }
            self.text = None;
            return;
        };
        if ask {
            // タイムラインを別の窓に出していて、メインの窓から開いたとき: 打つ文字がこの窓に届くように、前に出す
            if !ctx.input(|i| i.viewport().focused.unwrap_or(true)) {
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            }
            // 右クリックしたもの・最後に押したものの長さ。なければ一番前のもの
            let first = now.targets.iter().find(|t| doc.focus_clip.as_ref() == Some(&t.clip_id)).unwrap_or(&now.targets[0]);
            self.text = Some(fmt_tc(first.before.as_f64(), rate));
            (self.focus, self.idle) = (true, false);
            self.fit[1] = self.fit[0] || ask_fit;
        }
        // 文字・静止画だけなら、速度では合わせられない
        let has_speed = now.targets.iter().any(|t| t.speed.is_some());
        let auto = lengths::default_follow(&doc.editor.project, &sid, &ids);
        let slot = &mut self.follow[(auto == LengthFollow::Roll) as usize];
        let mut follow = slot.unwrap_or(auto);
        let keep = &mut self.fit;
        let linked = linked(doc, &ids);
        let Some(text) = self.text.as_mut() else { return };
        let (mut open, mut done, mut cancel, mut enter) = (true, false, false, false);
        let n = now.targets.len();
        egui::Window::new(tr!("長さを指定"))
            .id(egui::Id::unique("clip-length"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .pivot(egui::Align2::CENTER_CENTER)
            .default_pos(ctx.content_rect().center())
            .show(ctx, |ui| {
                ui.set_width(380.0);
                let tc = |v: Rational| fmt_tc(v.as_f64(), rate);
                let range = if lo == hi { tc(lo) } else { tf!("{} 〜 {}", tc(lo), tc(hi)) };
                ui.label(RichText::new(tf!("{n} 個のクリップ (今の長さ {range})")).small().weak());
                ui.add_space(4.0);
                let id = egui::Id::unique("clip-length-text");
                ui.horizontal(|ui| {
                    ui.label(tr!("長さ"));
                    let mut out = egui::TextEdit::singleline(text).id(id).font(egui::TextStyle::Monospace).desired_width(150.0).show(ui);
                    if std::mem::take(&mut self.focus) {
                        out.response.request_focus();
                        out.state.cursor.set_char_range(Some(egui::text::CCursorRange::select_all_str(text)));
                        out.state.store(ui.ctx(), id);
                    }
                    done |= out.response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                });
                ui.label(RichText::new(tr!("例: 00:00:05:00 (時:分:秒:フレーム)、2.5 (秒)、+1 / -0.5 (今の長さに足す / 引く)")).small().weak());
                ui.add_space(6.0);
                let mut fit = keep[1] && has_speed;
                let hint = tr!("オン: 映る範囲は変えずに、速くする / ゆっくりにして長さを合わせます。音の高さは、インスペクターの「音程を保つ」のとおりです\nオフ: 速度は変えずに、終わりを削る / 伸ばして長さを合わせます");
                let on_off = ui.add_enabled(has_speed, egui::Checkbox::new(&mut fit, tr!("速度を変えて合わせる (映る範囲はそのまま)")));
                if on_off.on_hover_text(hint).on_disabled_hover_text(tr!("文字と静止画には速度がないので、終わりを動かして長さを合わせます")).changed() {
                    *keep = [fit; 2];
                }
                // 速度を変えると中身の時刻も変わるので、境目だけを動かすことはできない
                if fit && follow == LengthFollow::Roll {
                    follow = LengthFollow::Ripple;
                }
                ui.add_space(6.0);
                ui.label(tr!("後ろのクリップ"));
                for (v, name, hint) in [
                    (LengthFollow::Ripple, tr!("ずらす・詰める"), tr!("長さが変わった分だけ、同じトラックの後ろのクリップをずらします (短くなったときは詰めます)。隙間も重なりもできません。リンクした映像と音声は一緒にずれます")),
                    (LengthFollow::Stay, tr!("動かさない"), tr!("短くすると後ろに隙間が空き、長くすると次のクリップの手前で止まります")),
                    (LengthFollow::Roll, tr!("カットの境目だけを動かす (音声とずれません)"), tr!("接している隣のクリップを削る・伸ばすので、その後ろの位置は変わりません。映像の中身はタイムラインの同じ時刻のままなので、音声とずれません (マルチカメラの切り替えの間隔をそろえるときに)")),
                ] {
                    let can = !fit || v != LengthFollow::Roll;
                    let pick = ui.add_enabled(can, egui::RadioButton::new(follow == v, name));
                    if pick.on_hover_text(hint).on_disabled_hover_text(tr!("速度を変えて合わせるときは使えません")).clicked() && follow != v {
                        follow = v;
                        *slot = Some(v);
                    }
                }
                // 入力欄を離れていても Enter で決める（ほかの欄に入力しているときは除く。1 行の欄は、Enter を受け取った
                // 瞬間にカーソルを外すので、前のコマにもカーソルがなかったときだけ）
                let idle = ui.ctx().memory(|m| m.focused()).is_none();
                enter |= idle && self.idle && ui.input(|i| i.key_pressed(egui::Key::Enter));
                self.idle = idle;
                cancel |= ui.input(|i| i.key_pressed(egui::Key::Escape));
                ui.add_space(6.0);
                let by = parse_length(text, fps);
                let plan = by.and_then(|by| lengths::plan(&doc.editor.project, &sid, &ids, by, follow, linked, fit));
                // 行の数が変わっても、下のボタンが動かないように
                ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), 108.0), egui::Layout::top_down(egui::Align::Min), |ui| {
                    ui.set_min_height(108.0);
                    match &plan {
                        Some(p) => {
                            let (len, notes) = summary(p, rate);
                            ui.label(RichText::new(tf!("変更後の長さ: {len}")).strong());
                            for x in notes {
                                ui.label(RichText::new(x).small());
                            }
                        }
                        None => {
                            ui.label(RichText::new(tr!("長さの形式が違います")).color(ui.visuals().error_fg_color));
                        }
                    }
                });
                let can = plan.as_ref().is_some_and(|p| !p.moves.is_empty() && p.hidden.is_empty());
                done |= enter && can;
                ui.horizontal(|ui| {
                    done |= ui.add_enabled(can, egui::Button::new(tr!("適用"))).on_hover_text("Enter").clicked();
                    cancel |= ui.button(tr!("キャンセル")).on_hover_text("Esc").clicked();
                });
                let Some(by) = by.filter(|_| done) else {
                    // 読めない文字で Enter を押したら、そのまま直せるように
                    self.focus |= done;
                    return;
                };
                let (duration, relative) = match by {
                    LengthBy::To(v) => (v, false),
                    LengthBy::Add(v) => (v, true),
                };
                let cmd = Command::SetClipDuration { timeline_id: sid.clone(), clip_ids: ids.clone(), duration, relative, follow: Some(follow), linked, fit_speed: fit };
                match doc.apply(cmd) {
                    Ok(_) => {
                        let short = plan.map_or(0, |p| p.targets.iter().filter(|t| t.stop.is_some()).count());
                        *msg = Some(if short == 0 { tf!("{n} 個のクリップの長さを変えました") } else { tf!("{n} 個のクリップの長さを変えました ({short} 個は、指定した長さにできない所までです)") });
                        cancel = true;
                    }
                    Err(e) => *msg = Some(e),
                }
            });
        if !open || cancel {
            self.text = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lemonteavideo_core::{ClipSource, TextStyle, TrackKind};

    fn r(n: i64) -> Rational {
        Rational::integer(n)
    }

    #[test]
    fn reads_typed_lengths() {
        let fps = r(60);
        let p = |s: &str| parse_length(s, fps);
        for (s, v) in [("00:00:05:00", r(5)), ("0:0:1:30", Rational::new(3, 2)), ("2.5", Rational::new(5, 2)), (" 90 ", r(90)), ("1:30", r(90)), ("００：００：０２：００", r(2))] {
            assert_eq!(p(s), Some(LengthBy::To(v)), "{s}");
        }
        for (s, v) in [("+1", r(1)), ("-0.5", Rational::new(-1, 2)), ("+00:00:00:15", Rational::new(1, 4)), ("－１", r(-1)), ("＋ 2", r(2)), ("+0", r(0))] {
            assert_eq!(p(s), Some(LengthBy::Add(v)), "{s}");
        }
        for s in ["", "+", "abc", "0", "00:00:00:00", "+-1", "--1", "1:2:3:4:5", "1e9", "360001", "inf", "NaN"] {
            assert_eq!(p(s), None, "{s}");
        }
        // 29.97: 1 秒 30 フレームで数える
        let ntsc = Rational::new(30000, 1001);
        assert_eq!(parse_length("00:00:02:00", ntsc), Some(LengthBy::To(Rational::from_frames(60, ntsc))));
    }

    /// 文字のクリップを [頭, 終わり) に並べた Doc
    fn doc(spans: &[(i64, i64)]) -> (Doc, Vec<String>) {
        let mut d = Doc::new_empty();
        let sid = d.seq_id.clone();
        let track = d.apply(Command::AddTrack { timeline_id: sid.clone(), kind: TrackKind::Video, name: "V".into() }).unwrap().created[0].clone();
        let ids = spans
            .iter()
            .map(|&(a, b)| {
                let source = ClipSource::Text { text: "a".into(), style: TextStyle::default() };
                d.apply(Command::AddClip { timeline_id: sid.clone(), track_id: track.clone(), source, start: r(a), source_in: r(0), duration: r(b - a), link: None }).unwrap().created[0].clone()
            })
            .collect();
        (d, ids)
    }

    fn spans(d: &Doc, ids: &[String]) -> Vec<(f64, f64)> {
        ids.iter()
            .map(|id| {
                let (t, c) = d.seq().find_clip(id).unwrap();
                let c = &d.seq().tracks[t].clips[c];
                (c.start.as_f64(), c.end().as_f64())
            })
            .collect()
    }

    /// 開く → 文字を打つ → Enter で、選んだクリップが全部その長さになる。1 回の「元に戻す」で戻る。読めない文字・Esc では変わらない
    #[test]
    fn type_a_length_and_press_enter() {
        let (mut d, ids) = doc(&[(0, 5), (5, 9), (9, 16)]);
        let before = spans(&d, &ids);
        let ctx = egui::Context::default();
        let mut w = LengthUi::default();
        let mut now = 0.0;
        let mut frame = |w: &mut LengthUi, d: &mut Doc, events: Vec<egui::Event>| -> (Vec<String>, Option<String>) {
            now += 0.05;
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 700.0));
            let mut msg = None;
            let out = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), time: Some(now), events, ..Default::default() }, |ui| w.show(ui.ctx(), d, &mut msg));
            let v = out.shapes.iter().filter_map(|s| if let egui::Shape::Text(t) = &s.shape { Some(t.galley.text().to_string()) } else { None }).collect();
            out.drop_without_applying_deltas();
            (v, msg)
        };
        let key = |key| vec![egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE }];
        let text = |s: &str| vec![egui::Event::Text(s.into())];
        // 選んでいなければ開かない
        d.open_length = true;
        let (v, msg) = frame(&mut w, &mut d, vec![]);
        assert!(v.is_empty() && msg.is_some() && w.text.is_none() && !d.open_length);
        d.selected = ids.clone();
        let open = |frame: &mut dyn FnMut(&mut LengthUi, &mut Doc, Vec<egui::Event>) -> (Vec<String>, Option<String>), w: &mut LengthUi, d: &mut Doc| {
            d.open_length = true;
            for _ in 0..3 {
                frame(w, d, vec![]);
            }
        };
        open(&mut frame, &mut w, &mut d);
        assert_eq!(w.text.as_deref(), Some("00:00:05:00"));
        // 開いたときは全部選んであるので、打った文字に替わる
        frame(&mut w, &mut d, text("2"));
        assert_eq!(w.text.as_deref(), Some("2"));
        let (v, _) = frame(&mut w, &mut d, vec![]);
        assert!(v.iter().any(|x| x.contains("00:00:02:00")) && v.contains(&tf!("タイムラインの長さ: {} → {}", "00:00:16:00", "00:00:06:00")), "{v:?}");
        assert_eq!(spans(&d, &ids), before, "決めるまでは変わらない");
        let (_, msg) = frame(&mut w, &mut d, key(egui::Key::Enter));
        assert_eq!((spans(&d, &ids), msg), (vec![(0.0, 2.0), (2.0, 4.0), (4.0, 6.0)], Some(tf!("{n} 個のクリップの長さを変えました", n = 3))));
        assert!(w.text.is_none(), "決めたら閉じる");
        d.undo();
        assert_eq!(spans(&d, &ids), before);
        // 読めない文字: Enter を押しても変わらず、開いたまま続けて直せる
        open(&mut frame, &mut w, &mut d);
        frame(&mut w, &mut d, text("abc"));
        frame(&mut w, &mut d, key(egui::Key::Enter));
        let (v, _) = frame(&mut w, &mut d, vec![]);
        assert!(v.contains(&tr!("長さの形式が違います").to_string()) && spans(&d, &ids) == before, "{v:?}");
        frame(&mut w, &mut d, text("+1"));
        assert_eq!(w.text.as_deref(), Some("+1"));
        frame(&mut w, &mut d, key(egui::Key::Enter));
        assert_eq!(spans(&d, &ids), [(0.0, 6.0), (6.0, 11.0), (11.0, 19.0)]);
        d.undo();
        // Esc で閉じる。選択を外しても閉じる
        open(&mut frame, &mut w, &mut d);
        frame(&mut w, &mut d, key(egui::Key::Escape));
        assert!(w.text.is_none() && spans(&d, &ids) == before);
        open(&mut frame, &mut w, &mut d);
        d.selected.clear();
        frame(&mut w, &mut d, vec![]);
        assert!(w.text.is_none());
        // 選んだ扱いは、次に開いたときも同じ
        d.selected = ids[..1].to_vec();
        w.follow[0] = Some(LengthFollow::Stay);
        open(&mut frame, &mut w, &mut d);
        frame(&mut w, &mut d, text("8"));
        let (v, _) = frame(&mut w, &mut d, vec![]);
        assert!(v.contains(&tr!("{k} 個は、隣のクリップに当たる所までになります").replace("{k}", "1")), "{v:?}");
    }

    /// 「速度を変えて合わせる」: 映る範囲はそのままで速度が変わる。インスペクターの「速度」から開いたときだけオンで、選んだら次も同じ。
    /// 文字だけなら選べず、境目だけを動かすことは一緒に使えない
    #[test]
    fn fit_the_speed_to_the_length() {
        use lemonteavideo_core::MediaInfo;
        let (mut d, texts) = doc(&[(0, 5)]);
        let sid = d.seq_id.clone();
        let info = MediaInfo { video_tracks: Vec::new(), duration: r(60), video: None, audio: vec![] };
        let m = d.apply(Command::AddMedia { path: "x.mov".into(), info: Some(info), proxy: None, fingerprint: None }).unwrap().created[0].clone();
        let track = d.seq().tracks[d.seq().find_clip(&texts[0]).unwrap().0].id.clone();
        let source = ClipSource::Media { media_id: m, stream_index: None };
        let a = d.apply(Command::AddClip { timeline_id: sid, track_id: track, source, start: r(5), source_in: r(3), duration: r(6), link: None }).unwrap().created[0].clone();
        let clip = |d: &Doc| d.seq().find_clip(&a).map(|(t, c)| d.seq().tracks[t].clips[c].clone()).unwrap();
        let ctx = egui::Context::default();
        let mut w = LengthUi::default();
        let mut now = 0.0;
        let mut frame = |w: &mut LengthUi, d: &mut Doc, events: Vec<egui::Event>| -> Vec<(String, egui::Pos2)> {
            now += 0.05;
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 700.0));
            let out = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), time: Some(now), events, ..Default::default() }, |ui| w.show(ui.ctx(), d, &mut None));
            let v = out.shapes.iter().filter_map(|s| if let egui::Shape::Text(t) = &s.shape { Some((t.galley.text().to_string(), t.pos + t.galley.size() / 2.0)) } else { None }).collect();
            out.drop_without_applying_deltas();
            v
        };
        let has = |v: &[(String, egui::Pos2)], s: &str| v.iter().any(|t| t.0 == s);
        let key = |key| vec![egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE }];
        d.selected = vec![a.clone()];
        (d.open_length, d.open_length_fit) = (true, true);
        for _ in 0..3 {
            frame(&mut w, &mut d, vec![]);
        }
        assert!(w.fit == [false, true] && !d.open_length_fit);
        frame(&mut w, &mut d, vec![egui::Event::Text("2".into())]);
        let v = frame(&mut w, &mut d, vec![]);
        assert!(has(&v, &tf!("速度: {a} → {b}", a = "100%", b = "300%")), "{v:?}");
        frame(&mut w, &mut d, key(egui::Key::Enter));
        assert_eq!((clip(&d).speed, clip(&d).duration, clip(&d).source_in, clip(&d).source_end()), (r(3), r(2), r(3), r(9)));
        d.undo();
        // Ctrl+R で開くとオフのまま。押してオンにすると、次に開いたときもオン
        d.open_length = true;
        for _ in 0..3 {
            frame(&mut w, &mut d, vec![]);
        }
        assert_eq!(w.fit, [false; 2]);
        let v = frame(&mut w, &mut d, vec![]);
        let at = v.iter().find(|t| t.0 == tr!("速度を変えて合わせる (映る範囲はそのまま)")).unwrap().1;
        let press = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
        for e in [vec![egui::Event::PointerMoved(at)], vec![press(true)], vec![press(false)], vec![]] {
            frame(&mut w, &mut d, e);
        }
        assert_eq!(w.fit, [true; 2]);
        w.follow[0] = Some(LengthFollow::Roll);
        frame(&mut w, &mut d, key(egui::Key::Escape));
        d.open_length = true;
        for _ in 0..3 {
            frame(&mut w, &mut d, vec![]);
        }
        frame(&mut w, &mut d, vec![egui::Event::Text("+6".into())]);
        frame(&mut w, &mut d, key(egui::Key::Enter));
        assert_eq!((clip(&d).speed, clip(&d).duration, w.follow[0]), (Rational::new(1, 2), r(12), Some(LengthFollow::Roll)));
        d.undo();
        // 文字だけ: 速度の行は出ず、終わりが動く
        d.selected = texts.clone();
        d.open_length = true;
        for _ in 0..3 {
            frame(&mut w, &mut d, vec![]);
        }
        frame(&mut w, &mut d, vec![egui::Event::Text("4".into())]);
        let v = frame(&mut w, &mut d, vec![]);
        assert!(!v.iter().any(|t| t.0.contains('%')), "{v:?}");
        w.follow[0] = None;
        frame(&mut w, &mut d, key(egui::Key::Enter));
        assert_eq!((spans(&d, &texts), clip(&d).start, clip(&d).speed), (vec![(0.0, 4.0)], r(4), r(1)));
    }

    /// ビットパーフェクトのタイムラインでは、音声の速度が変わるときは断る
    #[test]
    fn bitperfect_audio_keeps_its_speed() {
        use lemonteavideo_core::{AudioProcessing, MediaInfo};
        let (mut d, _) = doc(&[(0, 5)]);
        let sid = d.seq_id.clone();
        let info = MediaInfo { video_tracks: Vec::new(), duration: r(60), video: None, audio: vec![] };
        let m = d.apply(Command::AddMedia { path: "x.mov".into(), info: Some(info), proxy: None, fingerprint: None }).unwrap().created[0].clone();
        let audio = d.apply(Command::AddTrack { timeline_id: sid.clone(), kind: TrackKind::Audio, name: "A".into() }).unwrap().created[0].clone();
        let source = ClipSource::Media { media_id: m, stream_index: None };
        let a = d.apply(Command::AddClip { timeline_id: sid.clone(), track_id: audio, source, start: r(0), source_in: r(0), duration: r(6), link: None }).unwrap().created[0].clone();
        d.editor.project.sequence_mut(&sid).unwrap().settings.audio_processing = AudioProcessing::BitPerfect;
        let cmd = |fit_speed| Command::SetClipDuration { timeline_id: sid.clone(), clip_ids: vec![a.clone()], duration: r(3), relative: false, follow: None, linked: true, fit_speed };
        let e = d.apply(cmd(true)).unwrap_err();
        assert!(e.contains(tr!("音声のクリップの速度は変えられません (100% のまま)")), "{e}");
        assert_eq!(spans(&d, &[a.clone()]), [(0.0, 6.0)]);
        d.apply(cmd(false)).unwrap();
        assert_eq!(spans(&d, &[a.clone()]), [(0.0, 3.0)]);
    }

    /// 「リンク」がオンでも、リンクした相手を外して選んでいるときは、選んだものだけ
    #[test]
    fn picking_one_side_of_a_link() {
        let (mut d, ids) = doc(&[(0, 5), (5, 9)]);
        let sid = d.seq_id.clone();
        d.apply(Command::SetClipLink { timeline_id: sid, clip_ids: ids.clone(), link: Some("x".into()) }).unwrap();
        d.linked = true;
        assert!(linked(&d, &ids) && !linked(&d, &ids[..1]));
        d.linked = false;
        assert!(!linked(&d, &ids));
    }
}
