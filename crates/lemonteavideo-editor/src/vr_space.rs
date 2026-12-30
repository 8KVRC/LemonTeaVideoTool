//! VR のタイムライン: 素材ごとの VR の種類（`Media::vr`）を決めるメニューと、空間に浮かぶ画面として置いた平らな絵（文字・画像・普通の動画）の
//! 向き・大きさ・距離の調整（インスペクターの「VR の置き方」と、プレビューのドラッグ）。
//!
//! 置き方はクリップの `vr`（`kind` が `flat` の `VrView`）。付いていないクリップは、正面の決まった大きさ（`VrView::screen`）に置かれ、
//! 初めて動かしたときに付ける。合成は render の `sphere`。普通の画面への切り出しは `vr_ui`。

use crate::keyframe_ui::{key_button, key_time, local_now};
use crate::state::Doc;
use crate::transform_ui::TransformUi;
use eframe::egui::{self, Color32, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, vec2};
use lemonteavideo_core::command::Command;
use lemonteavideo_core::keyframe::Param;
use lemonteavideo_core::vr::{Eyes, Vr, VrView, canvas};
use lemonteavideo_core::{Clip, ClipSource, Media, Project, Sequence, SequenceSettings, TrackKind};
use lemonteavideo_ui::look::Look;

/// ファイルのメタデータの種類
fn mark(m: &Media) -> Vr {
    m.info.as_ref().and_then(|i| i.video.as_ref()).map_or(Vr::Flat, |v| v.vr)
}

/// 動画の素材か（静止画は除く）
fn is_movie(m: &Media) -> bool {
    m.info.as_ref().and_then(|i| i.video.as_ref()).is_some_and(|v| !v.still)
}

/// 素材の VR の種類を選ぶメニュー（素材の右クリック）。選んだら Some（中の None は「ファイルのメタデータのとおり」）
pub fn kind_menu(ui: &mut egui::Ui, m: &Media) -> Option<Option<Vr>> {
    let mut out = None;
    let r = ui.menu_button(tr!("VR の種類"), |ui| {
        if ui.selectable_label(m.vr.is_none(), tf!("ファイルのメタデータに合わせる ({})", mark(m).label())).clicked() {
            out = Some(None);
        }
        ui.separator();
        for k in Vr::ALL {
            if ui.selectable_label(m.vr == Some(k), k.label()).clicked() {
                out = Some(Some(k));
            }
        }
    });
    ui.ctx().data_mut(|d| d.insert_temp(egui::Id::unique("vr-kind-menu"), r.response.rect));
    r.response.on_hover_text(tr!("VR の映像かどうかと、その種類を決めます。録画ソフトで録ったままの動画にはメタデータがないので、ここで選んでください。\nVR のタイムラインでは、VR の映像は全体に貼り、普通の動画・画像・文字は、空間に浮かぶ画面として置きます"));
    if out.is_some() {
        ui.close();
    }
    out
}

/// 右クリックのメニューの「VR の種類」の場所（自己テスト用。最後に開いたとき）
pub fn menu_rect(ctx: &egui::Context) -> Option<egui::Rect> {
    ctx.data(|d| d.get_temp(egui::Id::unique("vr-kind-menu")))
}

/// 素材 `ids` の VR の種類を `vr` にする。最初に入れた動画なら、設定がその動画のままのタイムラインの VR も合わせる。知らせる文を返す
pub fn set_kind(doc: &mut Doc, ids: &[String], vr: Option<Vr>) -> Result<String, String> {
    let p = &doc.editor.project;
    let list: Vec<&Media> = ids.iter().filter_map(|id| p.media(id)).filter(|m| m.info.as_ref().is_some_and(|i| i.video.is_some())).collect();
    let Some(one) = list.first() else { return Err(tr!("映像のない素材に、VR の種類は付けられません").into()) };
    let label = vr.unwrap_or(mark(one)).label();
    let mut text = if list.len() == 1 { tf!("「{}」を「{label}」の素材にしました", crate::state::media_name(p, &one.id)) } else { tf!("{} 個の素材を「{label}」にしました", list.len()) };
    let mut cmds: Vec<Command> = list.iter().map(|m| Command::SetMediaVr { media_id: m.id.clone(), vr }).collect();
    if let Some(m) = p.media.iter().find(|m| is_movie(m)).filter(|m| list.iter().any(|x| x.id == m.id)) {
        let (old, new) = (m.vr_kind(), vr.unwrap_or(mark(m)));
        let v = m.info.as_ref().and_then(|i| i.video.as_ref());
        let uses = |s: &Sequence| s.id == doc.seq_id || s.tracks.iter().flat_map(|t| &t.clips).any(|c| matches!(&c.source, ClipSource::Media { media_id, .. } if *media_id == m.id));
        for s in p.sequences.iter().filter(|s| old != new && s.settings.vr == old && uses(s) && v.is_some_and(|v| crate::source_ui::timeline_from(&s.settings, v))) {
            cmds.push(Command::SetTimelineSettings { timeline_id: s.id.clone(), settings: SequenceSettings { vr: new, ..s.settings.clone() }, adjust: None });
        }
        if cmds.len() > list.len() {
            text += tr!("。タイムライン設定の VR も合わせました");
        }
    }
    doc.apply_batch(cmds)?;
    Ok(text)
}

/// タイムライン `s` に置いた動画のうち、メタデータがなく種類も決めていないもので、大きさがタイムライン（設定 `st`）と同じもの（録画したままの VR の動画かもしれない）
pub fn undecided(p: &Project, s: &Sequence, st: &SequenceSettings) -> Vec<String> {
    let used = |id: &str| s.tracks.iter().filter(|t| t.kind == TrackKind::Video).flat_map(|t| &t.clips).any(|c| matches!(&c.source, ClipSource::Media { media_id, .. } if media_id == id));
    let same = |m: &Media| m.video_out().is_some_and(|v| (v.width, v.height) == (st.width, st.height));
    p.media.iter().filter(|m| m.vr.is_none() && mark(m).is_flat() && is_movie(m) && same(m) && used(&m.id)).map(|m| m.id.clone()).collect()
}

/// 見回している向き（左右, 上下。度）。見回していなければ None。プレビューが毎フレーム書く
pub fn note_look(ctx: &egui::Context, dir: Option<(f32, f32)>) {
    ctx.data_mut(|d| d.insert_temp(egui::Id::unique("vr-look-now"), dir));
}

fn look_dir(ctx: &egui::Context) -> Option<(f64, f64)> {
    ctx.data(|d| d.get_temp::<Option<(f32, f32)>>(egui::Id::unique("vr-look-now"))).flatten().map(|(a, b)| (a as f64, b as f64))
}

/// 置き方・向きを `old` から `new` にする。付いていなければ付ける
fn put(doc: &mut Doc, clip: &Clip, old: &VrView, new: &VrView, key: &str) -> Result<(), String> {
    let sid = doc.seq_id.clone();
    let r2 = |v: f64| (v * 100.0).round() / 100.0;
    if clip.vr.is_none_or(|v| v.kind.is_vr() != new.kind.is_vr()) {
        let vr = VrView { yaw: r2(new.yaw), pitch: r2(new.pitch), roll: r2(new.roll), fov: r2(new.fov), distance: r2(new.distance), ..*new };
        return doc.apply_merged(Command::SetClipVr { timeline_id: sid, clip_id: clip.id.clone(), vr: Some(vr) }, key).map(|_| ());
    }
    match crate::vr_ui::values_cmd(&sid, clip, key_time(doc, clip), old, new) {
        Some(c) => doc.apply_merged(c, key).map(|_| ()),
        None => Ok(()),
    }
}

/// 瞳孔間距離の説明
pub fn ipd_tip() -> &'static str {
    tr!("左右の目の間の幅。文字・画像・普通の動画と、トランジションの飾りの視差 (左目と右目のずれ) に使います。広くするほど、同じ距離でも近く、飛び出して見えます。ふつうは 64 mm。録画の中の人や物と距離の感じが合わないときは、録画したときの左右のカメラの間隔に合わせてください (小さいアバターで録ったものは狭く、大きいアバターでは広く)")
}

/// 瞳孔間距離（mm）の欄
pub fn ipd_value(ui: &mut egui::Ui, ipd: &mut f64) {
    let (lo, hi) = VrView::IPD;
    ui.add(crate::edit_widgets::value(ipd, lo..=hi).speed(0.25).max_decimals(1).suffix(" mm")).on_hover_text(ipd_tip());
    if *ipd != VrView::IPD_DEFAULT && ui.small_button(tr!("64 mm に戻す")).clicked() {
        *ipd = VrView::IPD_DEFAULT;
    }
}

/// インスペクターの、今のタイムラインの瞳孔間距離の行（立体の VR のタイムラインのときだけ）
fn ipd_row(ui: &mut egui::Ui, doc: &mut Doc) -> Result<(), String> {
    let cur = doc.seq().settings.vr_ipd;
    if doc.seq().settings.vr.eyes() == Eyes::One {
        return Ok(());
    }
    let mut ipd = cur;
    ui.horizontal(|ui| {
        ui.label(tr!("瞳孔間距離 (タイムライン全体)")).on_hover_text(ipd_tip());
        ipd_value(ui, &mut ipd);
    });
    if ipd == cur {
        return Ok(());
    }
    let settings = lemonteavideo_core::SequenceSettingsPatch { vr_ipd: Some(ipd), ..Default::default() };
    doc.apply_merged(Command::PatchTimelineSettings { timeline_id: doc.seq_id.clone(), settings, adjust: None }, "vr-ipd").map(|_| ())
}

/// VR のタイムラインで、動きを見せるトランジションを選んでいるときの、インスペクターの欄
pub fn transition_section(ui: &mut egui::Ui, doc: &mut Doc, kind: lemonteavideo_core::TransitionKind) -> Result<(), String> {
    if !doc.seq().settings.vr.is_vr() || !(kind.is_decor() || kind.is_over()) {
        return Ok(());
    }
    ui.separator();
    ui.label(RichText::new(tr!("VR の映像では、正面の見える範囲 (横 100 度・縦 84 度) に合わせた大きさで動きます。その外側にも、同じ場面の続きが出ます")).small().weak());
    ipd_row(ui, doc)
}

/// VR のタイムラインでの、インスペクターの VR の欄。普通のタイムラインなら何も出さずに false
pub fn section(ui: &mut egui::Ui, doc: &mut Doc, clip: &Clip) -> Option<Result<(), String>> {
    let onto = doc.seq().settings.vr;
    if !onto.is_vr() {
        return None;
    }
    let floats = doc.editor.project.floats(doc.seq(), clip);
    let mut r = Ok(());
    ui.label(RichText::new(if floats { tr!("VR の置き方") } else { tr!("VR の向き") }).strong());
    // 動画・画像の種類（メタデータのない VR の録画は、ここで VR にできる）
    if let ClipSource::Media { media_id, .. } = &clip.source {
        let kind = doc.editor.project.media(media_id).map_or(Vr::Flat, |m| m.vr_kind());
        let mut k = kind;
        ui.horizontal(|ui| {
            ui.label(tr!("素材の種類")).on_hover_text(tr!("この素材が VR の映像か、普通の映像か。VR の映像は全体に貼り、普通の映像は空間に浮かぶ画面として置きます"));
            egui::ComboBox::from_id_salt("vr-media-kind").width(160.0).selected_text(kind.label()).show_ui(ui, |ui| {
                for v in Vr::ALL {
                    ui.selectable_value(&mut k, v, v.label());
                }
            });
        });
        if k != kind {
            r = set_kind(doc, std::slice::from_ref(media_id), Some(k)).map(|_| ());
            ui.separator();
            return Some(r);
        }
    }
    let kind = if floats { Vr::Flat } else { doc.editor.project.content_vr(&clip.source) };
    let own = clip.vr.filter(|v| v.kind.is_vr() != floats);
    let mut on = floats || own.is_some();
    if !floats {
        let tip = tr!("録画した向きが正面からずれているときや、傾いているときに直します。球をまるごと回すので、映像は切れません。立体の映像では、上下と傾きを大きく変えると見づらくなります");
        if ui.checkbox(&mut on, tr!("正面と水平を直す")).on_hover_text(tip).changed() {
            r = doc.apply(Command::SetClipVr { timeline_id: doc.seq_id.clone(), clip_id: clip.id.clone(), vr: on.then(|| VrView::front(kind)) }).map(|_| ());
        }
        if !on || own.is_none() {
            ui.separator();
            return Some(r);
        }
    }
    let first = if floats { VrView::screen() } else { VrView::front(kind) };
    let shown = clip.vr_at(local_now(doc, clip)).filter(|_| own.is_some()).unwrap_or(first);
    let mut v = shown;
    let mut kcmds: Vec<Command> = Vec::new();
    let d: &Doc = doc;
    egui::Grid::new(("vr-space", &clip.id)).num_columns(2).show(ui, |ui| {
        let mut row = |ui: &mut egui::Ui, p: Param, name: &str, tip: &str, unit: &str, x: &mut f64| {
            ui.label(name).on_hover_text(tip);
            ui.horizontal(|ui| {
                if own.is_some() {
                    kcmds.extend(key_button(ui, d, clip, p));
                }
                let (lo, hi) = p.range();
                let (speed, digits) = if p == Param::VrDistance { (0.02, 2) } else { (0.3, 1) };
                ui.add(crate::edit_widgets::value(x, lo..=hi).speed(speed).max_decimals(digits).suffix(unit));
            });
            ui.end_row();
        };
        if floats {
            row(ui, Param::VrYaw, tr!("向き (左右)"), tr!("見る人から見た、置く向き。右が正。360 度のタイムラインでは、180° が真後ろ"), " °", &mut v.yaw);
            row(ui, Param::VrPitch, tr!("向き (上下)"), tr!("上が正。90° が真上"), " °", &mut v.pitch);
            row(ui, Param::VrRoll, tr!("傾き"), tr!("画面を時計回りに傾けます"), " °", &mut v.roll);
            row(ui, Param::VrFov, tr!("大きさ"), tr!("16:9 の画面の幅が、何度に見えるか。60° は、映画館の真ん中の席くらいの大きさです"), " °", &mut v.fov);
            if onto.eyes() != Eyes::One {
                row(ui, Param::VrDistance, tr!("距離"), tr!("画面までの距離。両目の絵のずれ (視差) が変わり、近いほど飛び出して見えます。見える大きさは変わりません。\n文字が人や物より遠いのに手前に重なると見づらいので、うしろの映像より近くにしてください"), " m", &mut v.distance);
            }
        } else {
            row(ui, Param::VrYaw, tr!("向き (左右)"), tr!("正面にする向き。右が正"), " °", &mut v.yaw);
            row(ui, Param::VrPitch, tr!("向き (上下)"), tr!("正面にする向き。上が正"), " °", &mut v.pitch);
            row(ui, Param::VrRoll, tr!("傾き"), tr!("傾いた録画の水平を直します"), " °", &mut v.roll);
        }
    });
    ui.horizontal_wrapped(|ui| {
        if ui.small_button(tr!("はじめに戻す")).on_hover_text(if floats { tr!("正面の 2 m 先に、60° の大きさで置きます") } else { tr!("録画したままの向きに戻します") }).clicked() {
            v = VrView { kind: v.kind, right_eye: v.right_eye, ..first };
        }
        let look = look_dir(ui.ctx());
        let (name, tip) = if floats { (tr!("見ている向きに置く"), tr!("プレビューで見回している向きの真ん中に置きます")) } else { (tr!("見ている向きを正面にする"), tr!("プレビューで見回している向きの真ん中を、正面にします")) };
        if ui.add_enabled(look.is_some(), egui::Button::new(name).small()).on_hover_text(tip).on_disabled_hover_text(tr!("プレビューの右上で「見回す」にすると使えます")).clicked() {
            if let Some((yaw, pitch)) = look {
                (v.yaw, v.pitch) = if floats { (yaw, pitch) } else { source_dir(&v, yaw, pitch) };
            }
        }
    });
    if floats {
        ui.label(RichText::new(tr!("プレビューの枠の中をドラッグすると向き、四隅のドラッグで大きさが変わります")).small().weak());
        r = r.and(ipd_row(ui, doc));
    }
    for c in kcmds {
        r = r.and(doc.apply(c).map(|_| ()));
    }
    if v != shown {
        r = r.and(put(doc, clip, &shown, &v, &format!("vrs:{}", clip.id)));
    }
    ui.separator();
    Some(r)
}

/// 向き `v` で貼った映像の、出力の向き（左右, 上下。度）に見えている所の、元の映像の中の向き
fn source_dir(v: &VrView, yaw: f64, pitch: f64) -> (f64, f64) {
    let (a, b) = (yaw.to_radians(), pitch.to_radians());
    angles(times(&v.turn(), [a.sin() * b.cos(), b.sin(), a.cos() * b.cos()]))
}

fn times(m: &[[f64; 3]; 3], d: [f64; 3]) -> [f64; 3] {
    m.map(|r| r[0] * d[0] + r[1] * d[1] + r[2] * d[2])
}

/// 向き → 左右と上下の角度（度）
fn angles(d: [f64; 3]) -> (f64, f64) {
    (d[0].atan2(d[2]).to_degrees(), d[1].atan2(d[0].hypot(d[2])).to_degrees())
}

/// プレビューの点と、向きの行き来（平面の表示・見回す表示の両方）
struct Sight<'a> {
    pic: Rect,
    onto: Vr,
    look: Option<&'a Look>,
}

impl Sight<'_> {
    /// 絵の見えている目（平面の表示では、並んだ両目）
    fn eyes(&self) -> Vec<Option<bool>> {
        match (self.onto.eyes(), self.look) {
            (Eyes::One, _) => vec![None],
            (_, Some(l)) => vec![Some(l.eye == lemonteavideo_ui::look::Eye::Right)],
            _ => vec![Some(false), Some(true)],
        }
    }

    /// `eye` の目に向き `d` に見えるものの、プレビューの点
    fn spot(&self, eye: Option<bool>, d: [f64; 3]) -> Option<Pos2> {
        let right = eye == Some(true);
        match self.look {
            None => self.onto.spot(right, d).map(|(x, y)| self.pic.lerp_inside(vec2(x as f32, y as f32))),
            Some(l) => {
                let c = l.view(self.onto, right);
                let f = c.focal(self.pic.width() as f64, self.pic.height() as f64);
                let m = c.turn();
                let s: [f64; 3] = std::array::from_fn(|i| (0..3).map(|j| m[j][i] * d[j]).sum());
                (s[2] > 0.05).then(|| self.pic.center() + vec2((s[0] / s[2] * f) as f32, (-s[1] / s[2] * f) as f32))
            }
        }
    }

    /// 平面の表示で、点 `p` がどちらの目の絵か
    fn eye_at(&self, p: Pos2) -> Option<bool> {
        let r = (p - self.pic.min) / self.pic.size();
        match (self.onto.eyes(), self.look) {
            (Eyes::One, _) => None,
            (_, Some(l)) => Some(l.eye == lemonteavideo_ui::look::Eye::Right),
            (Eyes::LeftRight, None) => Some(r.x >= 0.5),
            (Eyes::TopBottom, None) => Some(r.y >= 0.5),
        }
    }

    /// 点 `p` に見える、`eye` の目の向き（平面の表示では、その目の絵の外でも同じ割合で続ける）
    fn direction(&self, eye: Option<bool>, p: Pos2) -> [f64; 3] {
        let right = eye == Some(true);
        match self.look {
            None => {
                let r = (p - self.pic.min) / self.pic.size();
                let [px, py, pw, ph] = self.onto.part(right);
                let lon = ((r.x as f64 - px) / pw - 0.5) * self.onto.span().to_radians();
                let lat = ((0.5 - (r.y as f64 - py) / ph) * std::f64::consts::PI).clamp(-1.57, 1.57);
                [lon.sin() * lat.cos(), lat.sin(), lon.cos() * lat.cos()]
            }
            Some(l) => {
                let c = l.view(self.onto, right);
                let f = c.focal(self.pic.width() as f64, self.pic.height() as f64);
                let q = p - self.pic.center();
                times(&c.turn(), [q.x as f64 / f, -q.y as f64 / f, 1.0])
            }
        }
    }
}

/// 立体の VR のタイムラインに置いた VR の映像 `clip_id` の、片目の分の画面（位置・大きさ・色補正の窓は、片目ずつ掛かる。`render::eyes`）:
/// ポインターのある側の目の範囲と、もう片方の目までのずれ。ほかのクリップでは画面の全体。`right` は今の側（ドラッグの間は変えない）
pub fn eye_rect(ui: &egui::Ui, pic: Rect, doc: &Doc, clip_id: &str, right: &mut bool) -> (Rect, Option<egui::Vec2>) {
    let (seq, vr) = (doc.seq(), doc.seq().settings.vr);
    let clip = seq.find_clip(clip_id).map(|(t, c)| &seq.tracks[t].clips[c]);
    if vr.eyes() == Eyes::One || clip.is_none_or(|c| doc.editor.project.floats(seq, c)) {
        return (pic, None);
    }
    let of = |right: bool| {
        let [x, y, w, h] = vr.part(right).map(|v| v as f32);
        Rect::from_min_size(pic.min + vec2(x, y) * pic.size(), vec2(w, h) * pic.size())
    };
    if let (Some(p), false) = ui.input(|i| (i.pointer.hover_pos(), i.pointer.any_down())) {
        *right = !of(false).contains(p) && of(true).contains(p);
    }
    let (own, other) = (of(*right), of(!*right));
    (own, Some(other.min - own.min))
}

/// ドラッグの途中
#[derive(Clone, Copy)]
enum Drag {
    /// 向き: つかんだ目、つかんだ点の向き（度）、始めの置き方
    Move(Option<bool>, (f64, f64), VrView),
    /// 大きさ: つかんだ目、つかんだ点の画面の中心からの距離（枠の画素）、始めの置き方
    Size(Option<bool>, f64, VrView),
}

/// プレビュー（`pic` に表示中。見回していれば `look`）に、選んだ平らな絵の枠を描き、ドラッグで向きと大きさを変える。
/// 空間に置いた絵を選んでいれば true（平らな絵の上の枠は出さない）
pub fn overlay(ui: &mut egui::Ui, pic: Rect, look: Option<&Look>, doc: &mut Doc, tf: &mut TransformUi, msg: &mut Option<String>) -> bool {
    let st = doc.seq().settings.clone();
    if !st.vr.is_vr() {
        return false;
    }
    let Some((id, (bw, bh), (ox, oy), t, _)) = tf.target(doc) else { return false };
    let Some(clip) = doc.seq().find_clip(&id).map(|(a, b)| doc.seq().tracks[a].clips[b].clone()) else { return false };
    if !doc.editor.project.floats(doc.seq(), &clip) {
        return false;
    }
    let v = clip.vr_at(local_now(doc, &clip)).filter(|v| v.kind.is_flat()).unwrap_or(VrView::screen());
    let sight = Sight { pic, onto: st.vr, look };
    let (cw, ch) = canvas(st.width, st.height);
    // 枠の中の点（中心からの画素。下が正）と、向きの行き来
    let focal = |v: &VrView| v.focal(cw as f64, ch as f64);
    let ray = |v: &VrView, eye: Option<bool>, q: [f64; 2]| times(&v.for_eye(eye, st.vr_ipd).turn(), [q[0] / focal(v), -q[1] / focal(v), 1.0]);
    let on_screen = |v: &VrView, eye: Option<bool>, d: [f64; 3]| -> Option<[f64; 2]> {
        let m = v.for_eye(eye, st.vr_ipd).turn();
        let s: [f64; 3] = std::array::from_fn(|i| (0..3).map(|j| m[j][i] * d[j]).sum());
        (s[2] > 1e-3).then(|| [s[0] / s[2] * focal(v), -s[1] / s[2] * focal(v)])
    };
    // 絵の四隅
    let (half, mid) = ([bw * t.scale / 2.0, bh * t.scale / 2.0], [ox + t.x, oy + t.y]);
    let (sn, cs) = t.rotation_deg.to_radians().sin_cos();
    let at = |x: f64, y: f64| [mid[0] + x * half[0] * cs - y * half[1] * sn, mid[1] + x * half[0] * sn + y * half[1] * cs];
    let corners = [at(-1.0, -1.0), at(1.0, -1.0), at(1.0, 1.0), at(-1.0, 1.0)];
    let painter = ui.painter_at(pic);
    let line = Stroke::new(1.5, Color32::from_rgb(90, 170, 255));
    for eye in sight.eyes() {
        const N: usize = 16;
        let mut last: Option<Pos2> = None;
        for i in 0..=4 * N {
            let (a, b, k) = (corners[(i / N) % 4], corners[(i / N + 1) % 4], (i % N) as f64 / N as f64);
            let p = sight.spot(eye, ray(&v, eye, [a[0] + (b[0] - a[0]) * k, a[1] + (b[1] - a[1]) * k]));
            // 画像の左右の端をまたぐ所は、つながない
            if let (Some(a), Some(b)) = (last, p) {
                if (a - b).length() < pic.width() * 0.3 {
                    painter.line_segment([a, b], line);
                }
            }
            last = p;
        }
        for q in corners {
            if let Some(p) = sight.spot(eye, ray(&v, eye, q)).filter(|p| pic.contains(*p)) {
                let r = Rect::from_center_size(p, vec2(9.0, 9.0));
                painter.rect_filled(r, 1.0, Color32::WHITE);
                painter.rect_stroke(r, 1.0, line, StrokeKind::Inside);
            }
        }
    }
    // つかむ所: 四隅のつまみか、枠の中
    let hit = |p: Pos2| -> Option<Drag> {
        let eye = sight.eye_at(p);
        let d = sight.direction(eye, p);
        let near = |q: &[f64; 2]| sight.spot(eye, ray(&v, eye, *q)).is_some_and(|c| c.distance(p) < 11.0);
        let q = on_screen(&v, eye, d)?;
        if corners.iter().any(near) {
            return Some(Drag::Size(eye, (q[0] - mid[0]).hypot(q[1] - mid[1]).max(1.0), v));
        }
        let (x, y) = (q[0] - mid[0], q[1] - mid[1]);
        let (a, b) = (x * cs + y * sn, -x * sn + y * cs);
        // 小さい文字もつかめるように、少し広く
        let edge = focal(&v) * 0.03;
        (a.abs() <= half[0] + edge && b.abs() <= half[1] + edge).then(|| Drag::Move(eye, angles(d), v))
    };
    let key = egui::Id::unique("vr-space-drag");
    let drag: Option<Drag> = ui.data(|d| d.get_temp(key));
    let pointer = ui.input(|i| i.pointer.latest_pos()).filter(|p| pic.contains(*p));
    let over = pointer.and_then(hit);
    if drag.is_none() && over.is_none() {
        return true;
    }
    let resp = ui.interact(pic, egui::Id::unique("vr-space"), Sense::drag());
    if resp.drag_started() {
        if let Some(d) = ui.input(|i| i.pointer.press_origin()).and_then(hit).or(over) {
            ui.data_mut(|m| m.insert_temp(key, d));
        }
    }
    let drag: Option<Drag> = ui.data(|d| d.get_temp(key));
    match drag.or(over) {
        Some(Drag::Size(..)) => ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeNwSe),
        Some(Drag::Move(..)) => ui.ctx().set_cursor_icon(if drag.is_some() { egui::CursorIcon::Grabbing } else { egui::CursorIcon::Move }),
        None => {}
    }
    if let (true, Some(d), Some(p)) = (resp.dragged(), drag, resp.interact_pointer_pos()) {
        let (shift, ctrl) = ui.input(|i| (i.modifiers.shift, i.modifiers.command));
        let mut new = v;
        match d {
            Drag::Move(eye, from, v0) => {
                let to = angles(sight.direction(eye, p));
                let (mut a, mut b) = ((to.0 - from.0 + 180.0).rem_euclid(360.0) - 180.0, to.1 - from.1);
                if shift {
                    // 横か縦だけ
                    if a.abs() > b.abs() { b = 0.0 } else { a = 0.0 }
                }
                (new.yaw, new.pitch) = ((v0.yaw + a + 180.0).rem_euclid(360.0) - 180.0, (v0.pitch + b).clamp(-90.0, 90.0));
                // 正面と水平に吸い付く（Ctrl で止める）
                if !ctrl {
                    new.yaw = if new.yaw.abs() < 1.0 { 0.0 } else { new.yaw };
                    new.pitch = if new.pitch.abs() < 1.0 { 0.0 } else { new.pitch };
                }
            }
            Drag::Size(eye, from, v0) => {
                if let Some(q) = on_screen(&v0, eye, sight.direction(eye, p)) {
                    let k = (q[0] - mid[0]).hypot(q[1] - mid[1]) / from;
                    new.fov = (((v0.fov / 2.0).to_radians().tan() * k).atan().to_degrees() * 2.0).clamp(VrView::FOV.0, VrView::FOV.1);
                }
            }
        }
        if new != v {
            if let Err(e) = put(doc, &clip, &v, &new, &format!("vrsd:{}", clip.id)) {
                *msg = Some(e);
            }
        }
    }
    if resp.drag_stopped() || (drag.is_some() && !ui.input(|i| i.pointer.any_down())) {
        ui.data_mut(|d| d.remove::<Drag>(key));
        doc.editor.end_merge();
    }
    true
}

/// 空間に置いたクリップの真ん中が、プレビュー `pic` のどこに見えるか（自己テストのマウスの操作用。平面の表示では左目）
pub fn center_in_preview(doc: &Doc, pic: Rect, look: Option<&Look>, clip: &Clip) -> Option<Pos2> {
    let v = clip.vr_at(local_now(doc, clip)).unwrap_or(VrView::screen());
    let s = Sight { pic, onto: doc.seq().settings.vr, look };
    let eye = s.eyes()[0];
    s.spot(eye, times(&v.for_eye(eye, doc.seq().settings.vr_ipd).turn(), [0.0, 0.0, 1.0]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use lemonteavideo_core::{MediaInfo, Rational};

    fn info(w: u32, h: u32, vr: Vr) -> MediaInfo {
        serde_json::from_value(serde_json::json!({
            "duration": Rational::integer(60),
            "video": {"stream_index": 0, "codec": "hevc", "width": w, "height": h, "frame_rate": Rational::integer(60), "vr": vr}
        }))
        .unwrap()
    }

    /// メタデータのない動画 `n` 本を、最初の動画に合わせたタイムラインに置いたもの: (Doc, 素材, クリップ)
    fn doc(sizes: &[(u32, u32)]) -> (Doc, Vec<String>, Vec<String>) {
        let mut d = Doc::new_empty();
        let sid = d.seq_id.clone();
        let v = lemonteavideo_media::builder::settings_for(info(sizes[0].0, sizes[0].1, Vr::Flat).video.as_ref().unwrap());
        let settings = d.seq().settings.with_source(&v);
        d.apply(Command::SetTimelineSettings { timeline_id: sid.clone(), settings, adjust: None }).unwrap();
        let (mut ms, mut cs) = (Vec::new(), Vec::new());
        for (i, (w, h)) in sizes.iter().enumerate() {
            let m = d.apply(Command::AddMedia { path: format!("{i}.mov"), info: Some(info(*w, *h, Vr::Flat)), proxy: None, fingerprint: None }).unwrap().created[0].clone();
            let t = d.apply(Command::AddTrack { timeline_id: sid.clone(), kind: TrackKind::Video, name: "V".into() }).unwrap().created[0].clone();
            let source = ClipSource::Media { media_id: m.clone(), stream_index: None };
            cs.push(d.apply(Command::AddClip { timeline_id: sid.clone(), track_id: t, source, start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::integer(10), link: None }).unwrap().created[0].clone());
            ms.push(m);
        }
        (d, ms, cs)
    }

    fn clip(d: &Doc, id: &str) -> Clip {
        let (t, c) = d.seq().find_clip(id).unwrap();
        d.seq().tracks[t].clips[c].clone()
    }

    /// 最初の動画の種類を決めると、タイムライン設定も合う。2 本目では変わらない。1 回で元に戻る
    #[test]
    fn first_movie_sets_the_timeline() {
        let (mut d, m, c) = doc(&[(7680, 4320), (1920, 1080)]);
        let text = set_kind(&mut d, &m[1..], Some(Vr::Full)).unwrap();
        assert!(d.seq().settings.vr.is_flat() && d.editor.project.media(&m[1]).unwrap().vr_kind() == Vr::Full && !text.contains("タイムライン"), "{text}");
        d.undo();
        let text = set_kind(&mut d, &m[..1], Some(Vr::HalfLeftRight)).unwrap();
        assert!(d.seq().settings.vr == Vr::HalfLeftRight && text.contains("タイムライン"), "{text}");
        // 決めていない動画は、空間に浮かぶ画面になる
        let p = &d.editor.project;
        assert_eq!([&c[0], &c[1]].map(|c| p.floats(d.seq(), &clip(&d, c))), [false, true]);
        assert_eq!(crate::transform_ui::source_size(p, &clip(&d, &c[1]), Rational::ONE), Some((7680.0, 4320.0)));
        // メタデータのとおり (メタデータなし) に戻すと、タイムラインも戻る
        set_kind(&mut d, &m[..1], None).unwrap();
        assert!(d.seq().settings.vr.is_flat());
        d.undo();
        d.undo();
        assert!(d.seq().settings.vr.is_flat() && d.editor.project.media(&m[0]).unwrap().vr.is_none());
        // 解像度を変えてあるタイムラインには合わせない
        let settings = SequenceSettings { width: 3840, height: 2160, ..d.seq().settings.clone() };
        let sid = d.seq_id.clone();
        d.apply(Command::SetTimelineSettings { timeline_id: sid, settings, adjust: None }).unwrap();
        set_kind(&mut d, &m[..1], Some(Vr::Full)).unwrap();
        assert!(d.seq().settings.vr.is_flat());
    }

    /// タイムライン設定で VR を選ぶときに、一緒に VR にする候補: 置いてある、同じ大きさの、決めていない動画
    #[test]
    fn undecided_recordings() {
        let (mut d, m, _) = doc(&[(7680, 4320), (1920, 1080), (7680, 4320)]);
        let ids = |d: &Doc| undecided(&d.editor.project, d.seq(), &d.seq().settings);
        assert_eq!(ids(&d), [m[0].clone(), m[2].clone()]);
        d.apply(Command::SetMediaVr { media_id: m[2].clone(), vr: Some(Vr::Flat) }).unwrap();
        assert_eq!(ids(&d), [m[0].clone()]);
    }

    /// 置いた向きは、初めて動かしたときに付き、続きは 1 回で元に戻る。キーフレームも打てる
    #[test]
    fn placing_a_flat_clip() {
        let (mut d, m, c) = doc(&[(7680, 4320), (1920, 1080)]);
        set_kind(&mut d, &m[..1], Some(Vr::HalfLeftRight)).unwrap();
        let v = VrView::screen();
        let k = clip(&d, &c[1]);
        put(&mut d, &k, &v, &VrView { yaw: 12.345, ..v }, "k").unwrap();
        let a = clip(&d, &c[1]).vr.unwrap();
        assert_eq!(a, VrView { yaw: 12.35, ..v });
        let k = clip(&d, &c[1]);
        put(&mut d, &k, &a, &VrView { pitch: -5.0, distance: 1.0, ..a }, "k").unwrap();
        assert_eq!(clip(&d, &c[1]).vr.unwrap(), VrView { yaw: 12.35, pitch: -5.0, distance: 1.0, ..v });
        d.editor.end_merge();
        d.undo();
        assert!(clip(&d, &c[1]).vr.is_none());
    }

    /// 足した文字の大きさは、置く枠（VR では幅 60 度の画面）に対していつも同じ割合。両目を上下に並べる立体や、正方形のタイムラインでも
    #[test]
    fn new_text_looks_the_same_in_every_vr() {
        for (vr, width, height) in [(Vr::Flat, 3840, 2160), (Vr::Full, 7680, 3840), (Vr::HalfLeftRight, 8192, 4096), (Vr::FullTopBottom, 8192, 8192), (Vr::Half, 4096, 4096)] {
            let mut d = Doc::new_empty();
            let settings = lemonteavideo_core::SequenceSettingsPatch { vr: Some(vr), width: Some(width), height: Some(height), ..Default::default() };
            d.apply(Command::PatchTimelineSettings { timeline_id: d.seq_id.clone(), settings, adjust: None }).unwrap();
            d.add_text().unwrap();
            let size = d.seq().tracks.iter().flat_map(|t| &t.clips).find_map(|c| if let ClipSource::Text { style, .. } = &c.source { Some(style.size) } else { None }).unwrap();
            let (w, h) = d.seq().settings.flat_frame();
            assert!((size / h as f64 - 96.0 / 1080.0).abs() < 1e-3 && (w as f64 / h as f64 - 16.0 / 9.0).abs() < 1e-3, "{vr:?}: {size} / {w}x{h}");
        }
    }

    /// トランジションの欄: 動きを見せるものを選んでいるときだけ、VR のタイムラインで出る。瞳孔間距離は、立体のときだけ。変えるとタイムラインの設定が変わる
    #[test]
    fn transition_notes_and_eye_distance() {
        use lemonteavideo_core::TransitionKind;
        let height = |vr: Vr, kind: TransitionKind| {
            let mut d = Doc::new_empty();
            let settings = lemonteavideo_core::SequenceSettingsPatch { vr: Some(vr), ..Default::default() };
            d.apply(Command::PatchTimelineSettings { timeline_id: d.seq_id.clone(), settings, adjust: None }).unwrap();
            let mut h = 0.0;
            let ctx = egui::Context::default();
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                let top = ui.min_rect().bottom();
                transition_section(ui, &mut d, kind).unwrap();
                h = ui.min_rect().bottom() - top;
            });
            out.textures_delta.clear(); // 描かないので文字の画像は捨てる
            h
        };
        let (flat, plain, one, two) =
            (height(Vr::Flat, TransitionKind::Hearts), height(Vr::HalfLeftRight, TransitionKind::CrossDissolve), height(Vr::Half, TransitionKind::Hearts), height(Vr::HalfLeftRight, TransitionKind::PageTurn));
        assert!(flat == 0.0 && plain == 0.0 && one > 0.0 && two > one, "{flat} {plain} {one} {two}");
        // 範囲の外の値は断る
        let mut d = Doc::new_empty();
        let mut set = |v: f64| {
            let settings = lemonteavideo_core::SequenceSettingsPatch { vr_ipd: Some(v), ..Default::default() };
            d.apply(Command::PatchTimelineSettings { timeline_id: d.seq_id.clone(), settings, adjust: None }).map(|_| d.seq().settings.vr_ipd)
        };
        assert_eq!(set(58.5).unwrap(), 58.5);
        assert!(set(-1.0).is_err() && set(501.0).is_err() && set(f64::NAN).is_err());
    }

    /// 画面の点と向きの行き来: 平面の表示の両目・見回す表示
    #[test]
    fn sight_goes_both_ways() {
        let pic = Rect::from_min_size(egui::pos2(10.0, 20.0), vec2(800.0, 450.0));
        let look = Look::from_arg("30,-10,80,right");
        for onto in [Vr::HalfLeftRight, Vr::Full, Vr::FullTopBottom] {
            for look in [None, Some(&look)] {
                let s = Sight { pic, onto, look };
                for eye in s.eyes() {
                    for d in [[0.0, 0.0, 1.0], [0.5, -0.2, 1.0], [0.4, 0.1, 1.0]] {
                        let Some(p) = s.spot(eye, d) else { continue };
                        let (a, b) = (angles(s.direction(eye, p)), angles(d));
                        assert!((a.0 - b.0).abs() < 0.05 && (a.1 - b.1).abs() < 0.05, "{onto:?} {eye:?} {d:?}: {a:?} {b:?}");
                        assert!(look.is_some() || s.eye_at(p) == eye, "{onto:?} {eye:?} {p:?}");
                    }
                }
            }
        }
        // 正面を直した映像で、見ている向きの元の向き
        let v = VrView { yaw: 20.0, ..VrView::front(Vr::Full) };
        let (a, b) = source_dir(&v, 15.0, 0.0);
        assert!((a - 35.0).abs() < 1e-9 && b.abs() < 1e-9);
    }
}
