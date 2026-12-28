//! カラーのパネル（`Panel::Color`）: ノード・一次補正・ログ・カーブ・色相のカーブ・クオリファイア・ウィンドウ・LUT・色の管理・仕上げ・
//! ギャラリー、比べる（バイパス・分割表示・キーの表示・ワイプ）、写し / 貼り付け、ショットの合わせ（docs/COLOR_GRADING.md）。
//!
//! 調整するクリップは、選んでいる映像のクリップ（なければ再生位置の一番上の映像のクリップ）。補正の値はクリップの `color` に持ち、
//! 主ノードのキーフレームのある値は再生位置のキーフレームを変える（インスペクターの「色補正」と同じ。`commit`）。
//! 表示だけの設定（バイパスなど）はプレビューにだけ渡す（`preview_view`。書き出しには入らない）。

use crate::state::Doc;
use eframe::egui::{self, pos2, vec2, Color32, Pos2, Rect, RichText, Sense, Shape, Stroke};
use lemonteavideo_core::color::{self, Grain, InputSpace, LutRef, NodeMode, OutputTransform, QualRange, Qualifier, QualifierKind, Window, WindowShape, WorkingSpace};
use lemonteavideo_core::command::Command;
use lemonteavideo_core::grade::GradeView;
use lemonteavideo_core::keyframe::Param;
use lemonteavideo_core::{Clip, ColorCorrection, TrackKind};
use lemonteavideo_ui::theme::Pal;
use std::path::PathBuf;

/// 表示だけの設定を使っている間は、プレビューの絵を保存・比較に使えない
const VIEW_ONLY: &str = nt!("バイパス・分割・キーの表示をやめてから押してください (今の絵は補正を掛けた絵ではありません)");

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tab {
    Primary,
    Log,
    Curves,
    Hue,
    Qualifier,
    Window,
    Lut,
    Manage,
    Finish,
    Gallery,
}

impl Tab {
    const ALL: [Tab; 10] = [Tab::Primary, Tab::Log, Tab::Curves, Tab::Hue, Tab::Qualifier, Tab::Window, Tab::Lut, Tab::Manage, Tab::Finish, Tab::Gallery];
    fn label(self) -> &'static str {
        match self {
            Tab::Primary => tr!("一次"),
            Tab::Log => tr!("ログ"),
            Tab::Curves => tr!("カーブ"),
            Tab::Hue => tr!("色相のカーブ"),
            Tab::Qualifier => tr!("クオリファイア"),
            Tab::Window => tr!("ウィンドウ"),
            Tab::Lut => "LUT",
            Tab::Manage => tr!("色の管理"),
            Tab::Finish => tr!("仕上げ"),
            Tab::Gallery => tr!("ギャラリー"),
        }
    }
}

/// ギャラリーの 1 枚（静止画と補正）
pub struct Still {
    pub name: String,
    pub png: PathBuf,
    pub grade: Option<ColorCorrection>,
    pub stats: Option<[[f64; 2]; 3]>,
    pub tex: Option<egui::TextureHandle>,
    /// 絵（RGBA8 ストレート）と大きさ（ワイプ・ショットの合わせ）
    pub size: [usize; 2],
    pub rgba: Vec<u8>,
}

/// カラーのパネルで調整するもの
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Scope {
    Clip,
    /// グループの前
    Pre,
    /// グループの後
    Post,
}

pub struct GradeUi {
    pub scope: Scope,
    pub node: usize,
    pub tab: Tab,
    pub bypass: bool,
    pub split: bool,
    pub split_pos: f32,
    pub show_key: bool,
    /// ワイプで比べるギャラリーの静止画
    pub wipe: Option<usize>,
    pub wipe_pos: f32,
    /// 写した補正
    pub clipboard: Option<ColorCorrection>,
    pub gallery: Vec<Still>,
    gallery_loaded: bool,
    /// 調整しているクリップ（最後に描いたとき）
    pub target: Option<String>,
    /// 最後に描いた egui のフレームの番号（プレビューの読み戻しを続けるか）
    pub drawn_frame: u64,
    /// ウィンドウの点をドラッグしている（ウィンドウの番号, 点の番号。中心は usize::MAX）
    drag: Option<(usize, usize)>,
    /// 立体の VR: ウィンドウのつまみを右目の側に出す（`vr_space::eye_rect`）
    right_eye: bool,
    pub hue_ch: usize,
}

impl Default for GradeUi {
    fn default() -> Self {
        GradeUi { scope: Scope::Clip, node: 0, tab: Tab::Primary, bypass: false, split: false, split_pos: 0.5, show_key: false, wipe: None, wipe_pos: 0.5, clipboard: None, gallery: Vec::new(), gallery_loaded: false, target: None, drawn_frame: 0, drag: None, right_eye: false, hue_ch: 0 }
    }
}

/// 自己テストのギャラリーのフォルダ（一時フォルダ。ユーザーのギャラリーに書かない）
pub static GALLERY_OVERRIDE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// ギャラリーのフォルダ（`%LOCALAPPDATA%\lemonteavideo\gallery`。自己テストでは一時フォルダ）
pub fn gallery_dir() -> Option<PathBuf> {
    if let Some(d) = GALLERY_OVERRIDE.get() {
        return Some(d.clone());
    }
    if let Some(d) = std::env::var_os("LEMONTEAVIDEO_GALLERY_DIR") {
        return Some(PathBuf::from(d));
    }
    Some(PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("lemonteavideo").join("gallery"))
}

/// 調整するクリップ: 選んでいる映像のクリップ、なければ再生位置の一番上の映像のクリップ
pub fn target_clip(doc: &Doc) -> Option<Clip> {
    let seq = doc.seq();
    let video = |id: &str| seq.find_clip(id).filter(|(ti, _)| seq.tracks[*ti].kind == TrackKind::Video).map(|(ti, ci)| seq.tracks[ti].clips[ci].clone());
    if let Some(c) = doc.selected.iter().find_map(|id| video(id)) {
        return Some(c);
    }
    let t = doc.position();
    seq.tracks.iter().filter(|tr| tr.kind == TrackKind::Video).flat_map(|tr| tr.clips.iter()).filter(|c| c.start.as_f64() <= t && t < c.end().as_f64()).last().cloned()
}

fn node_mut(c: &mut ColorCorrection, i: usize) -> &mut ColorCorrection {
    if i == 0 || i > c.nodes.len() { c } else { &mut c.nodes[i - 1] }
}

/// 変えた補正をクリップに入れる。主ノードのキーフレームを打てる値（`Param::COLOR`）は、キーフレームがあればその時刻に置き、
/// なければ固定の値を変える（インスペクターと同じ）。ほかの値（ノード・ウィンドウなど）は固定の値。
/// 「形」（SetClipColor）と値（SetClipValues）は 1 回の Undo にまとめる（ドラッグ中も 1 つ。A76）
pub fn commit(doc: &mut Doc, clip: &Clip, before: &ColorCorrection, after: &ColorCorrection) -> Result<(), String> {
    commit_with(doc, Vec::new(), clip, before, after)
}

/// `commit` の前に `first` のコマンドも同じ 1 回の操作で入れる（「新しいグループ」のタイムラインの設定など）
pub fn commit_with(doc: &mut Doc, first: Vec<Command>, clip: &Clip, before: &ColorCorrection, after: &ColorCorrection) -> Result<(), String> {
    let cmds = commit_cmds(doc, first, clip, before, after);
    doc.apply_batch_merged(cmds, &format!("grade:{}", clip.id)).map(|_| ())
}

/// `commit` で入れるコマンド（今のクリップの補正と、`before` から `after` への変更から作る）
pub fn commit_cmds(doc: &Doc, mut cmds: Vec<Command>, clip: &Clip, before: &ColorCorrection, after: &ColorCorrection) -> Vec<Command> {
    if before == after {
        return cmds;
    }
    let sid = doc.seq_id.clone();
    let base = clip.color.clone().unwrap_or_default();
    let mut merged = after.clone();
    merged.anim = None;
    for p in Param::COLOR {
        p.set_color_value(&mut merged, p.color_value(&base));
    }
    // 形の値（トーンカーブ・LUT のファイル）にキーフレームがあれば、固定の形はそのままにして、再生位置のキーフレームの形を変える
    // （再生位置になければキーフレームを足す）
    let mut shape_keys: Vec<Command> = Vec::new();
    for p in Param::SHAPES {
        if !clip.is_animated(p) {
            continue;
        }
        let (now, was) = match p {
            Param::Curves => (serde_json::to_string(&after.curves).unwrap_or_default(), serde_json::to_string(&before.curves).unwrap_or_default()),
            _ => (after.lut.as_ref().map(|l| l.path.clone()).unwrap_or_default(), before.lut.as_ref().map(|l| l.path.clone()).unwrap_or_default()),
        };
        // 固定の形・並びは元のまま（LUT の強さは上で固定の値に戻してある）
        match p {
            Param::Curves => {
                merged.curves = base.curves.clone();
                merged.curve_keys = base.curve_keys.clone();
            }
            _ => {
                let strength = merged.lut.as_ref().map(|l| l.strength);
                merged.lut = base.lut.clone();
                if let (Some(l), Some(s)) = (merged.lut.as_mut(), strength) {
                    l.strength = s;
                }
                merged.lut_keys = base.lut_keys.clone();
            }
        }
        if now == was {
            continue;
        }
        let local = clip.local_time(crate::keyframe_ui::key_time(doc, clip));
        let mut keys = clip.keyframes.get(&p).cloned().unwrap_or_default();
        let slot = match keys.iter().find(|k| k.time == local) {
            Some(k) => k.value.max(0.0) as usize,
            None => {
                let n = if p == Param::Curves { merged.curve_keys.len() } else { merged.lut_keys.len() };
                lemonteavideo_core::keyframe::upsert(&mut keys, local, n as f64);
                shape_keys.push(Command::SetClipKeyframes { timeline_id: sid.clone(), clip_id: clip.id.clone(), param: p, keyframes: keys });
                n
            }
        };
        match p {
            Param::Curves => {
                merged.curve_keys.resize(merged.curve_keys.len().max(slot + 1), Default::default());
                merged.curve_keys[slot] = after.curves.clone();
            }
            _ => {
                merged.lut_keys.resize(merged.lut_keys.len().max(slot + 1), String::new());
                merged.lut_keys[slot] = now;
            }
        }
    }
    if merged != base {
        cmds.push(Command::SetClipColor { timeline_id: sid.clone(), clip_id: clip.id.clone(), color: Some(merged) });
    }
    // 足したキーフレームは、形を並びに足した後に（番号が並びの中になるように）
    cmds.extend(shape_keys);
    let values: Vec<(Param, f64)> = Param::COLOR.iter().filter(|p| p.color_value(after) != p.color_value(before)).map(|p| (*p, p.limit(p.color_value(after)))).collect();
    if !values.is_empty() {
        // キーフレームの時刻は SetClipColor で変わらない（クリップの位置・速度は同じ）ので、今のクリップで決めてよい
        let fresh = doc.seq().find_clip(&clip.id).map(|(ti, ci)| doc.seq().tracks[ti].clips[ci].clone()).unwrap_or_else(|| clip.clone());
        let at = crate::keyframe_ui::key_time(doc, &fresh);
        cmds.push(Command::SetClipValues { timeline_id: sid, clip_id: clip.id.clone(), at, values });
    }
    cmds
}

fn slider(ui: &mut egui::Ui, name: &str, hint: &str, v: &mut f64, lo: f64, hi: f64, step: f64, suffix: &str) -> egui::Response {
    ui.label(name).on_hover_text(hint);
    let r = ui.add(crate::edit_widgets::slider(v, lo..=hi).step_by(step).suffix(suffix));
    ui.end_row();
    r
}

/// 標準が範囲の真ん中のつまみ（溝をダブルクリックすると戻る）
fn centered(ui: &mut egui::Ui, name: &str, hint: &str, v: &mut f64, lo: f64, hi: f64, step: f64, suffix: &str) {
    ui.label(name).on_hover_text(hint);
    let r = ui.add(crate::edit_widgets::slider(v, lo..=hi).step_by(step).suffix(suffix));
    crate::edit_widgets::centered(ui, r, v, (lo + hi) / 2.0, name).on_hover_text(crate::edit_widgets::reset_tip());
    ui.end_row();
}

impl GradeUi {
    /// 別のプロジェクトに替わる: 前のプロジェクトのクリップを指すものを捨てる
    pub fn leave_project(&mut self) {
        self.node = 0;
        self.target = None;
        self.drag = None;
    }

    /// プレビューが、バイパス・分割・キーの表示中か（合成した絵が、補正を掛けた絵ではない）
    fn view_only(&self) -> bool {
        self.bypass || self.split || self.show_key
    }

    /// プレビューに渡す表示だけの設定
    pub fn preview_view(&self, active: bool, doc: &Doc) -> GradeView {
        if !active {
            return GradeView::default();
        }
        // 合成はグループの前・後のノードをつないだ並び (`with_group`) の番号でキーを探すので、その番号に直す (A79)
        let show_key = self.show_key.then(|| self.target.clone()).flatten().and_then(|id| {
            let s = doc.seq();
            let (ti, ci) = s.find_clip(&id)?;
            let cc = s.tracks[ti].clips[ci].color.clone().unwrap_or_default();
            let part = match self.scope {
                Scope::Clip => lemonteavideo_core::grade::GroupPart::Clip,
                Scope::Pre => lemonteavideo_core::grade::GroupPart::Pre,
                Scope::Post => lemonteavideo_core::grade::GroupPart::Post,
            };
            lemonteavideo_core::grade::group_node_index(&cc, &s.settings.color_groups, part, self.node).map(|n| (id, n))
        });
        GradeView { bypass: self.bypass, show_key, split: self.split.then_some(self.split_pos) }
    }

    fn load_gallery(&mut self) {
        if self.gallery_loaded {
            return;
        }
        self.gallery_loaded = true;
        let Some(dir) = gallery_dir() else { return };
        let Ok(rd) = std::fs::read_dir(&dir) else { return };
        let mut items: Vec<PathBuf> = rd.filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "png")).collect();
        items.sort();
        for png in items {
            if let Some(s) = read_still(&png) {
                self.gallery.push(s);
            }
        }
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, doc: &mut Doc, msg: &mut Option<String>) {
        self.drawn_frame = ui.ctx().cumulative_frame_nr();
        self.load_gallery();
        let extended = doc.seq().settings.color_extended;
        let Some(clip) = target_clip(doc) else {
            self.target = None;
            ui.label(RichText::new(tr!("映像のクリップを選ぶか、再生位置を映像のクリップに合わせてください")).weak());
            return;
        };
        self.target = Some(clip.id.clone());
        let name = crate::state::clip_label(&doc.editor.project, &clip.source);
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(&name).strong());
            ui.separator();
            if ui.button(tr!("写す")).on_hover_text(tr!("このクリップの補正 (すべてのノード) を写します")).clicked() {
                self.clipboard = clip.color.clone();
                *msg = Some(tr!("補正を写しました").into());
            }
            let can_paste = self.clipboard.is_some() && extended;
            if ui.add_enabled(can_paste, egui::Button::new(tr!("貼る"))).on_hover_text(tr!("写した補正を、選んでいる映像のクリップすべて (選んでいなければこのクリップ) に貼ります")).clicked() {
                *msg = Some(self.paste(doc, &clip));
            }
            ui.separator();
            ui.toggle_value(&mut self.bypass, tr!("バイパス")).on_hover_text(tr!("すべてのクリップの補正を止めて、元の絵と比べます (プレビューだけ)"));
            ui.toggle_value(&mut self.split, tr!("分割")).on_hover_text(tr!("プレビューの左側を補正なし、右側を補正ありで並べます (境はプレビューの上でドラッグ)"));
            ui.toggle_value(&mut self.show_key, tr!("キーを表示")).on_hover_text(tr!("選んでいるノードのキー (クオリファイア × ウィンドウ) を白黒で出します"));
            ui.separator();
            if ui.add_enabled(!self.view_only(), egui::Button::new(tr!("ギャラリーに保存"))).on_disabled_hover_text(lemonteavideo_i18n::tr(VIEW_ONLY)).on_hover_text(tr!("今のフレームの絵と、このクリップの補正をギャラリーに保存します")).clicked() {
                *msg = Some(self.save_still(doc, &clip, &name));
            }
        });
        if clip.color.is_none() {
            ui.add_space(8.0);
            if !extended {
                ui.label(RichText::new(lemonteavideo_i18n::tr(crate::color_ui::NEED_EXTENDED)).weak());
                if ui.button(tr!("タイムライン設定を開く")).clicked() {
                    doc.show_seq_settings = true;
                }
                return;
            }
            if ui.button(tr!("色補正を付ける")).clicked() {
                let r = doc.apply(Command::SetClipColor { timeline_id: doc.seq_id.clone(), clip_id: clip.id.clone(), color: Some(ColorCorrection::default()) });
                if let Err(e) = r {
                    *msg = Some(e);
                }
            }
            return;
        }
        let now = crate::keyframe_ui::local_now(doc, &clip);
        let clip_before = clip.color_at(now).unwrap_or_default();
        // グループのグレード: どのグループか・何を調整するか（クリップ / グループの前 / 後）
        let groups = doc.seq().settings.color_groups.clone();
        let group = groups.iter().find(|g| g.id == clip_before.group).cloned();
        let mut new_group: Option<String> = None;
        // 「新しいグループ」のタイムラインの設定（クリップを入れるのと 1 回の Undo にする）
        let mut new_group_settings: Option<Command> = None;
        ui.add_enabled_ui(extended, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(tr!("グループ")).on_hover_text(tr!("同じグループのクリップに、共通の補正 (クリップのノードの前と後) を掛けます"));
                let mut sel = clip_before.group.clone();
                let name = group.as_ref().map_or(tr!("なし").to_string(), |g| g.name.clone());
                egui::ComboBox::from_id_salt("color group").selected_text(name).width(120.0).show_ui(ui, |ui| {
                    ui.selectable_value(&mut sel, String::new(), tr!("なし"));
                    for g in &groups {
                        ui.selectable_value(&mut sel, g.id.clone(), &g.name);
                    }
                });
                if sel != clip_before.group {
                    new_group = Some(sel);
                }
                if ui.button(tr!("新しいグループ")).on_hover_text(tr!("グループを作って、このクリップを入れます")).clicked() {
                    // id はプロジェクト全体で空いているもの (タイムラインごとの連番だと、貼り付けで別のタイムラインの同じ id のグループに入る)。
                    // 名前の番号はこのタイムラインの中で空いているもの
                    let id = doc.editor.project.new_color_group_id();
                    let n = (1..).find(|n| !groups.iter().any(|g| g.name == tf!("グループ {n}"))).unwrap_or(1);
                    let mut st = doc.seq().settings.clone();
                    st.color_groups.push(color::ColorGroup { id: id.clone(), name: tf!("グループ {n}"), pre: Default::default(), post: Default::default() });
                    new_group_settings = Some(Command::SetTimelineSettings { timeline_id: doc.seq_id.clone(), settings: st, adjust: None });
                    new_group = Some(id);
                }
                if group.is_some() {
                    ui.separator();
                    for (s, label, hint) in [(Scope::Clip, tr!("クリップ"), tr!("このクリップだけの補正")), (Scope::Pre, tr!("グループ (前)"), tr!("グループのクリップすべてに、クリップの補正の前に掛ける補正")), (Scope::Post, tr!("グループ (後)"), tr!("グループのクリップすべてに、クリップの補正の後に掛ける補正"))] {
                        if ui.selectable_label(self.scope == s, label).on_hover_text(hint).clicked() && self.scope != s {
                            self.scope = s;
                            self.node = 0;
                        }
                    }
                }
            });
        });
        if let Some(g) = new_group {
            let c2 = ColorCorrection { group: g, ..clip_before.clone() };
            let r = match new_group_settings {
                Some(st) => {
                    // 別の操作として（前のドラッグにまとめない）
                    doc.editor.end_merge();
                    commit_with(doc, vec![st], &clip, &clip_before, &c2)
                }
                None => commit(doc, &clip, &clip_before, &c2),
            };
            if let Err(e) = r {
                *msg = Some(e);
            }
            return;
        }
        if group.is_none() {
            self.scope = Scope::Clip;
        }
        let before = match (&group, self.scope) {
            (Some(g), Scope::Pre) => g.pre.clone(),
            (Some(g), Scope::Post) => g.post.clone(),
            _ => clip_before.clone(),
        };
        let mut c = before.clone();
        self.node = self.node.min(c.nodes.len());
        ui.add_enabled_ui(extended, |ui| {
            self.node_strip(ui, &mut c);
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                for t in Tab::ALL {
                    if ui.selectable_label(self.tab == t, t.label()).clicked() {
                        self.tab = t;
                    }
                }
            });
            ui.separator();
            egui::ScrollArea::vertical().id_salt("grade body").auto_shrink([false, false]).show(ui, |ui| {
                let sel = self.node;
                match self.tab {
                    Tab::Primary => primary_ui(ui, node_mut(&mut c, sel), &clip.id),
                    Tab::Log => log_ui(ui, node_mut(&mut c, sel)),
                    Tab::Curves => crate::color_ui::curves_ui(ui, &format!("{}:{sel}", clip.id), &mut node_mut(&mut c, sel).curves),
                    Tab::Hue => hue_curves_ui(ui, &mut self.hue_ch, &format!("{}:{sel}", clip.id), &mut node_mut(&mut c, sel).hue_curves),
                    Tab::Qualifier => qualifier_ui(ui, node_mut(&mut c, sel)),
                    Tab::Window => windows_ui(ui, node_mut(&mut c, sel)),
                    Tab::Lut => lut_ui(ui, node_mut(&mut c, sel)),
                    Tab::Manage | Tab::Finish if self.scope != Scope::Clip => {
                        ui.label(RichText::new(tr!("素材の色空間と仕上げはクリップごとの設定です (「クリップ」を選んでください)")).weak());
                    }
                    Tab::Manage => manage_ui(ui, doc, &mut c, msg),
                    Tab::Finish => finish_ui(ui, &mut c),
                    Tab::Gallery => self.gallery_ui(ui, doc, &clip, &mut c, msg),
                }
            });
        });
        let r = match (&group, self.scope) {
            (Some(g), Scope::Pre | Scope::Post) if c != before => {
                // グループの前・後: タイムラインの設定の中のグループを変える
                let mut st = doc.seq().settings.clone();
                if let Some(x) = st.color_groups.iter_mut().find(|x| x.id == g.id) {
                    if self.scope == Scope::Pre {
                        x.pre = ColorCorrection { input: Default::default(), grain: None, group: String::new(), ..c.clone() };
                    } else {
                        x.post = ColorCorrection { input: Default::default(), grain: None, group: String::new(), ..c.clone() };
                    }
                }
                doc.apply_merged(Command::SetTimelineSettings { timeline_id: doc.seq_id.clone(), settings: st, adjust: None }, &format!("grade-group:{}", g.id)).map(|_| ())
            }
            (Some(_), Scope::Pre | Scope::Post) => Ok(()),
            _ => commit(doc, &clip, &before, &c),
        };
        if let Err(e) = r {
            *msg = Some(e);
        }
    }

    /// ノードの並び（クリックで選ぶ）と、足す・消す・止める・動かす
    fn node_strip(&mut self, ui: &mut egui::Ui, c: &mut ColorCorrection) {
        let pal = Pal::of(ui);
        egui::ScrollArea::horizontal().id_salt("node strip").show(ui, |ui| {
            ui.horizontal(|ui| {
                let n = c.nodes.len() + 1;
                for i in 0..n {
                    let node = if i == 0 { &*c } else { &c.nodes[i - 1] };
                    let mode = if i == 0 { NodeMode::Serial } else { node.mode };
                    if i > 0 {
                        let arrow = match mode {
                            NodeMode::Serial => "→",
                            NodeMode::Parallel => "‖",
                            NodeMode::Layer => "≡",
                        };
                        ui.label(RichText::new(arrow).color(pal.gray(150))).on_hover_text(mode.label());
                    }
                    let (rect, resp) = ui.allocate_exact_size(vec2(78.0, 44.0), Sense::click());
                    let sel = self.node == i;
                    let bg = if sel { pal.accent().gamma_multiply(0.5) } else { pal.gray(40) };
                    ui.painter().rect(rect, 5.0, bg, Stroke::new(if sel { 2.0 } else { 1.0 }, if sel { pal.accent() } else { pal.gray(80) }), egui::StrokeKind::Inside);
                    let txt_col = if node.off { pal.gray(110) } else { pal.gray(230) };
                    let title = if node.label.is_empty() { format!("{}", i + 1) } else { format!("{} {}", i + 1, node.label) };
                    ui.painter().text(rect.left_top() + vec2(6.0, 4.0), egui::Align2::LEFT_TOP, title, egui::FontId::proportional(12.0), txt_col);
                    let mut marks = Vec::new();
                    if node.qualifier.is_some() {
                        marks.push("Q");
                    }
                    if !node.windows.is_empty() {
                        marks.push("W");
                    }
                    if node.lut.is_some() {
                        marks.push("LUT");
                    }
                    if node.off {
                        marks.push(tr!("止"));
                    }
                    if !node.node_is_identity() && !node.off {
                        marks.push("●");
                    }
                    ui.painter().text(rect.left_bottom() + vec2(6.0, -4.0), egui::Align2::LEFT_BOTTOM, marks.join(" "), egui::FontId::proportional(10.0), pal.gray(170));
                    if resp.on_hover_text(tf!("ノード {} ({})。クリックで選ぶ", i + 1, mode.label())).clicked() {
                        self.node = i;
                    }
                }
            });
        });
        ui.horizontal_wrapped(|ui| {
            for (m, hint) in [(NodeMode::Serial, tr!("前のノードの結果に続けて掛けるノードを足します")), (NodeMode::Parallel, tr!("直前の直列のノードと同じ入力から、変わった分を足し合わせるノードを足します")), (NodeMode::Layer, tr!("直前の直列のノードと同じ入力から、上に重ねるノードを足します (キーのある所だけ上書き)"))] {
                if ui.add_enabled(c.nodes.len() + 1 < lemonteavideo_core::COLOR_MAX_NODES, egui::Button::new(format!("+ {}", m.label()))).on_hover_text(hint).clicked() {
                    let at = self.node.min(c.nodes.len());
                    c.nodes.insert(at, ColorCorrection { mode: m, ..Default::default() });
                    self.node = at + 1;
                }
            }
            ui.separator();
            let i = self.node;
            if i > 0 {
                if ui.button(tr!("消す")).on_hover_text(tr!("選んでいるノードを消します")).clicked() {
                    c.nodes.remove(i - 1);
                    self.node = i - 1;
                    return;
                }
                if i > 1 && ui.button("◀").on_hover_text(tr!("前へ")).clicked() {
                    c.nodes.swap(i - 1, i - 2);
                    self.node -= 1;
                    return;
                }
                if i < c.nodes.len() && ui.button("▶").on_hover_text(tr!("後ろへ")).clicked() {
                    c.nodes.swap(i - 1, i);
                    self.node += 1;
                    return;
                }
                let n = &mut c.nodes[i - 1];
                egui::ComboBox::from_id_salt("node mode").selected_text(n.mode.label()).width(80.0).show_ui(ui, |ui| {
                    for m in [NodeMode::Serial, NodeMode::Parallel, NodeMode::Layer] {
                        ui.selectable_value(&mut n.mode, m, m.label());
                    }
                });
            }
            let n = node_mut(c, i);
            let mut on = !n.off;
            if ui.checkbox(&mut on, tr!("効かせる")).on_hover_text(tr!("外すとこのノードを止めます (比べるとき)")).changed() {
                n.off = !on;
            }
            ui.label(tr!("名前"));
            ui.add(egui::TextEdit::singleline(&mut n.label).desired_width(90.0));
            ui.label(tr!("混ぜる"));
            ui.add(crate::edit_widgets::slider(&mut n.mix, 0.0..=100.0).step_by(1.0).suffix("%"));
            if ui.button(tr!("このノードを戻す")).on_hover_text(tr!("このノードの補正を何もしない値に戻します (つなぎ方・名前は残します)")).clicked() {
                let keep = (n.mode, n.label.clone(), std::mem::take(&mut n.nodes), n.input, n.grain, std::mem::take(&mut n.group));
                *n = ColorCorrection { mode: keep.0, label: keep.1, nodes: keep.2, input: keep.3, grain: keep.4, group: keep.5, ..Default::default() };
            }
        });
    }

    fn paste(&mut self, doc: &mut Doc, clip: &Clip) -> String {
        let Some(g) = self.clipboard.clone() else { return tr!("写した補正がありません").into() };
        let seq = doc.seq();
        let mut ids: Vec<String> = doc.selected.iter().filter(|id| seq.find_clip(id).is_some_and(|(ti, _)| seq.tracks[ti].kind == TrackKind::Video)).cloned().collect();
        if ids.is_empty() {
            ids.push(clip.id.clone());
        }
        let sid = doc.seq_id.clone();
        // グループのグレードの所属は、このタイムラインにあるグループだけ持ち込む (別のタイムラインから写したものは、貼る先のクリップの今の所属のまま)
        let here = seq.settings.color_groups.iter().any(|x| x.id == g.group);
        let mut cmds = Vec::new();
        for id in &ids {
            let mut g = g.clone();
            let Some(target) = seq.find_clip(id).map(|(ti, ci)| &seq.tracks[ti].clips[ci]) else { continue };
            let now = target.color.as_ref();
            if !here {
                g.group = now.map(|c| c.group.clone()).unwrap_or_default();
            }
            // トーンカーブ・LUT のキーフレームがあるクリップでは、キーフレームの形はそのクリップのものを残す (キーフレームは番号で形を指す)
            if target.is_animated(Param::Curves) {
                g.curve_keys = now.map(|c| c.curve_keys.clone()).unwrap_or_default();
            }
            if target.is_animated(Param::LutFile) {
                g.lut_keys = now.map(|c| c.lut_keys.clone()).unwrap_or_default();
            }
            cmds.push(Command::SetClipColor { timeline_id: sid.clone(), clip_id: id.clone(), color: Some(g) });
        }
        let n = cmds.len();
        if let Err(e) = doc.apply_batch(cmds) {
            return e;
        }
        tf!("補正を {n} 個のクリップに貼りました")
    }

    pub fn save_still(&mut self, doc: &Doc, clip: &Clip, name: &str) -> String {
        let Some((f, all)) = doc.preview.latest().and_then(|f| doc.preview.pixels(&f).map(|p| (f, p))) else { return tr!("プレビューの絵がまだありません (少し待ってからもう一度押してください)").into() };
        let Some(dir) = gallery_dir() else { return tr!("ギャラリーのフォルダがありません").into() };
        let _ = std::fs::create_dir_all(&dir);
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
        let png = dir.join(format!("{stamp}.png"));
        // ストレートにして保存
        let mut rgba = all.to_vec();
        for p in rgba.chunks_mut(4) {
            let a = p[3] as f32;
            if a > 0.0 && a < 255.0 {
                for v in &mut p[..3] {
                    *v = ((*v as f32) * 255.0 / a).min(255.0) as u8;
                }
            }
        }
        if let Err(e) = write_png(&png, f.w, f.h, &rgba) {
            return tf!("保存できません: {e}");
        }
        let meta = serde_json::json!({ "name": name, "time": doc.position(), "grade": clip.color_at(clip.local_time(crate::keyframe_ui::key_time(doc, clip)).as_f64()) });
        let json = png.with_extension("json");
        if let Err(e) = std::fs::write(&json, serde_json::to_string_pretty(&meta).unwrap_or_default()) {
            // 補正の値のない絵だけが残らないように、今書いた絵も消す
            let _ = std::fs::remove_file(&json);
            let _ = std::fs::remove_file(&png);
            return tf!("保存できません: {e}");
        }
        if let Some(s) = read_still(&png) {
            self.gallery.push(s);
        }
        tf!("ギャラリーに保存しました ({})", png.display())
    }

    fn gallery_ui(&mut self, ui: &mut egui::Ui, doc: &Doc, _clip: &Clip, c: &mut ColorCorrection, msg: &mut Option<String>) {
        ui.label(RichText::new(tr!("保存した静止画と補正。補正を当てる・ワイプで比べる・ショットを合わせる")).small().weak());
        if self.gallery.is_empty() {
            ui.label(tr!("まだありません (上の「ギャラリーに保存」で保存します)"));
            return;
        }
        let mut remove = None;
        let view_only = self.view_only();
        for (i, s) in self.gallery.iter_mut().enumerate() {
            ui.horizontal(|ui| {
                if s.tex.is_none() && !s.rgba.is_empty() {
                    let img = egui::ColorImage::from_rgba_unmultiplied(s.size, &s.rgba);
                    s.tex = Some(ui.ctx().load_texture(format!("still {i}"), img, egui::TextureOptions::LINEAR));
                }
                if let Some(t) = &s.tex {
                    let h = 54.0;
                    let w = h * s.size[0] as f32 / s.size[1].max(1) as f32;
                    ui.add(egui::Image::new((t.id(), vec2(w, h))));
                }
                ui.vertical(|ui| {
                    ui.label(RichText::new(&s.name).small());
                    ui.horizontal(|ui| {
                        if ui.add_enabled(s.grade.is_some(), egui::Button::new(tr!("補正を当てる"))).on_hover_text(tr!("この静止画の補正を、調整中のクリップに入れます (今の補正は置き換え)")).clicked() {
                            if let Some(g) = &s.grade {
                                // グループのグレードの所属は今のまま (保存したときのタイムラインの id を持ち込まない)
                                *c = ColorCorrection { group: c.group.clone(), ..g.clone() };
                                *msg = Some(tr!("ギャラリーの補正を当てました").into());
                            }
                        }
                        let on = self.wipe == Some(i);
                        if ui.selectable_label(on, tr!("ワイプ")).on_hover_text(tr!("プレビューの左側にこの静止画を重ねて比べます (境はプレビューの上でドラッグ)")).clicked() {
                            self.wipe = if on { None } else { Some(i) };
                        }
                        if ui.add_enabled(!view_only, egui::Button::new(tr!("ショットを合わせる"))).on_disabled_hover_text(lemonteavideo_i18n::tr(VIEW_ONLY)).on_hover_text(tr!("今のフレームの色の平均とばらつきを、この静止画に合わせるノードを足します")).clicked() {
                            match (doc.preview.latest().and_then(|f| doc.preview.pixels(&f).map(|p| (f, p))), s.stats) {
                                (Some((f, all)), Some(st)) => {
                                    let cur = lemonteavideo_core::grade::rgb_stats(&all, f.w as usize, f.h as usize);
                                    let mut node = lemonteavideo_core::grade::match_node(cur, st);
                                    node.mode = NodeMode::Serial;
                                    if c.nodes.len() + 1 < lemonteavideo_core::COLOR_MAX_NODES {
                                        c.nodes.push(node);
                                        self.node = c.nodes.len();
                                        *msg = Some(tr!("ショットを合わせるノードを最後に足しました").into());
                                    }
                                }
                                _ => *msg = Some(tr!("プレビューの絵がまだありません").into()),
                            }
                        }
                        if ui.small_button(tr!("消す")).on_hover_text(tr!("この静止画をギャラリーから外します (ファイルは消さず、ギャラリーのフォルダの removed へ移します)")).clicked() {
                            remove = Some(i);
                        }
                    });
                });
            });
        }
        if let Some(i) = remove {
            let s = self.gallery.remove(i);
            let _ = set_aside(&s.png);
            let _ = set_aside(&s.png.with_extension("json"));
            // ワイプ中のものを消したらワイプをやめる。前のものを消したら番号が 1 つずれる
            self.wipe = match self.wipe {
                Some(w) if w == i => None,
                Some(w) if w > i => Some(w - 1),
                w => w,
            };
        }
    }

    /// プレビューの上: 分割表示の境・ワイプ・選んでいるノードのウィンドウの形（ドラッグで動かす）
    pub fn overlay(&mut self, ui: &mut egui::Ui, pic: Rect, doc: &mut Doc, active: bool) {
        if !active {
            return;
        }
        let painter = ui.painter_at(pic);
        // ワイプ: 左側にギャラリーの静止画
        if let Some(s) = self.wipe.and_then(|i| self.gallery.get(i)) {
            if let Some(t) = &s.tex {
                let x = pic.left() + pic.width() * self.wipe_pos;
                let r = Rect::from_min_max(pic.min, pos2(x, pic.bottom()));
                painter.image(t.id(), r, Rect::from_min_max(pos2(0.0, 0.0), pos2(self.wipe_pos, 1.0)), Color32::WHITE);
                self.divider(ui, pic, true);
            }
        }
        if self.split {
            self.divider(ui, pic, false);
        }
        let Some(id) = self.target.clone() else { return };
        let Some(clip) = doc.seq().find_clip(&id).map(|(ti, ci)| doc.seq().tracks[ti].clips[ci].clone()) else { return };
        let Some(before) = clip.color.clone() else { return };
        if self.tab != Tab::Window || self.scope != Scope::Clip {
            return;
        }
        let mut c = before.clone();
        let wins = &mut node_mut(&mut c, self.node).windows;
        // 立体の VR は、窓も片目ずつ（形はどちらの目にも描き、つまみはポインターのある側に）
        let (pic, twin) = crate::vr_space::eye_rect(ui, pic, doc, &id, &mut self.right_eye);
        let to = |p: [f64; 2]| pos2(pic.left() + p[0] as f32 * pic.width(), pic.top() + p[1] as f32 * pic.height());
        let from = |q: Pos2| [((q.x - pic.left()) / pic.width()) as f64, ((q.y - pic.top()) / pic.height()) as f64];
        let col = Color32::from_rgb(255, 210, 80);
        let mut changed = false;
        for (wi, w) in wins.iter_mut().enumerate() {
            let outline: Vec<Pos2> = match w.shape {
                WindowShape::Polygon => w.points.iter().map(|p| to(*p)).collect(),
                _ => {
                    let (s, co) = w.rotation.to_radians().sin_cos();
                    let (hw, hh) = (w.w / 2.0 * pic.width() as f64, w.h / 2.0 * pic.height() as f64);
                    let c0 = to([w.x, w.y]);
                    (0..48)
                        .map(|k| {
                            let a = k as f64 / 48.0 * std::f64::consts::TAU;
                            let (mut x, mut y) = if w.shape == WindowShape::Ellipse {
                                (a.cos() * hw, a.sin() * hh)
                            } else {
                                // 四角の周り
                                let t = k as f64 / 12.0;
                                match k / 12 {
                                    0 => (-hw + 2.0 * hw * t.fract(), -hh),
                                    1 => (hw, -hh + 2.0 * hh * t.fract()),
                                    2 => (hw - 2.0 * hw * t.fract(), hh),
                                    _ => (-hw, hh - 2.0 * hh * t.fract()),
                                }
                            };
                            (x, y) = (x * co - y * s, x * s + y * co);
                            pos2(c0.x + x as f32, c0.y + y as f32)
                        })
                        .collect()
                }
            };
            if outline.len() >= 2 {
                let mut pts = outline.clone();
                pts.push(outline[0]);
                if let Some(d) = twin {
                    painter.add(Shape::line(pts.iter().map(|p| *p + d).collect(), Stroke::new(1.0, col.gamma_multiply(0.6))));
                }
                painter.add(Shape::line(pts, Stroke::new(1.5, col)));
            }
            // つまみ: 中心（楕円・四角）・点（多角形）
            let handles: Vec<(usize, Pos2)> = if w.shape == WindowShape::Polygon { w.points.iter().enumerate().map(|(k, p)| (k, to(*p))).collect() } else { vec![(usize::MAX, to([w.x, w.y]))] };
            for (k, hp) in handles {
                let r = ui.interact(Rect::from_center_size(hp, vec2(14.0, 14.0)), egui::Id::unique(("grade win handle", wi, k)), Sense::drag());
                painter.circle(hp, 5.0, if r.hovered() || r.dragged() { col } else { Color32::from_black_alpha(160) }, Stroke::new(1.5, col));
                if r.drag_started() {
                    self.drag = Some((wi, k));
                }
                if r.dragged() && self.drag == Some((wi, k)) {
                    if let Some(q) = r.interact_pointer_pos() {
                        let before = w.clone();
                        let p = from(q);
                        let p = [(p[0] * 1000.0).round() / 1000.0, (p[1] * 1000.0).round() / 1000.0];
                        if k == usize::MAX {
                            if w.shape == WindowShape::Polygon {
                                continue;
                            }
                            w.x = p[0].clamp(-1.0, 2.0);
                            w.y = p[1].clamp(-1.0, 2.0);
                        } else if let Some(pt) = w.points.get_mut(k) {
                            *pt = [p[0].clamp(-1.0, 2.0), p[1].clamp(-1.0, 2.0)];
                        }
                        // 掴んだまま止めている間は書き直さない
                        changed |= *w != before;
                    }
                }
                if r.drag_stopped() {
                    self.drag = None;
                }
                r.on_hover_text(tr!("ドラッグでウィンドウを動かす"));
            }
        }
        if changed {
            let sid = doc.seq_id.clone();
            let _ = doc.apply_merged(Command::SetClipColor { timeline_id: sid, clip_id: id.clone(), color: Some(c) }, &format!("grade-shape:{id}"));
        }
    }

    /// 分割表示・ワイプの境の線（ドラッグで動かす）
    fn divider(&mut self, ui: &mut egui::Ui, pic: Rect, wipe: bool) {
        let pos = if wipe { &mut self.wipe_pos } else { &mut self.split_pos };
        let x = pic.left() + pic.width() * *pos;
        let r = ui.interact(Rect::from_min_max(pos2(x - 6.0, pic.top()), pos2(x + 6.0, pic.bottom())), egui::Id::unique(("grade divider", wipe)), Sense::drag());
        if r.dragged() {
            *pos = (*pos + r.drag_delta().x / pic.width()).clamp(0.0, 1.0);
        }
        // 真ん中には手で合わせにくいので、ダブルクリックで戻す（表示だけの線。保存しない）
        if crate::edit_widgets::double_clicked(ui, &r) {
            *pos = 0.5;
        }
        if r.hovered() || r.dragged() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
        }
        let x = pic.left() + pic.width() * *pos;
        r.on_hover_text(tr!("ドラッグで境を動かします。ダブルクリックで真ん中に戻ります"));
        let col = if wipe { Color32::from_rgb(120, 200, 255) } else { Color32::WHITE };
        ui.painter().line_segment([pos2(x, pic.top()), pos2(x, pic.bottom())], Stroke::new(1.5, col));
        let label = if wipe { tr!("静止画 | 今") } else { tr!("補正なし | 補正あり") };
        ui.painter().text(pos2(x, pic.top() + 6.0), egui::Align2::CENTER_TOP, label, egui::FontId::proportional(11.0), col);
    }
}

fn primary_ui(ui: &mut egui::Ui, n: &mut ColorCorrection, clip_id: &str) {
    let size = ((ui.available_width() - 3.0 * ui.spacing().item_spacing.x - 18.0) / 4.0).clamp(56.0, 120.0);
    ui.horizontal(|ui| {
        crate::color_ui::wheel_widget(ui, &mut n.wheels.lift, size, tr!("リフト"), tr!("暗部の色と明るさ (白はそのまま)"));
        crate::color_ui::wheel_widget(ui, &mut n.wheels.gamma, size, tr!("ガンマ"), tr!("中間の明るさの色と明るさ (黒と白はそのまま)"));
        crate::color_ui::wheel_widget(ui, &mut n.wheels.gain, size, tr!("ゲイン"), tr!("明部の色と明るさ (黒はそのまま)"));
        crate::color_ui::wheel_widget(ui, &mut n.offset, size, tr!("オフセット"), tr!("全体に同じだけ足します (暗部から明部まで同じ量)"));
    });
    egui::Grid::new(("primary", clip_id)).num_columns(2).show(ui, |ui| {
        centered(ui, tr!("露出"), tr!("光の量を段で変えます (+1 段で 2 倍の明るさ)"), &mut n.exposure, -4.0, 4.0, 0.01, tr!(" 段"));
        centered(ui, tr!("コントラスト"), tr!("ピボットを中心に明暗の差を広げる (+) / 狭める (-)"), &mut n.contrast, -100.0, 100.0, 1.0, "");
        centered(ui, tr!("ピボット"), tr!("コントラストの中心のずらし (0 = 標準: タイムラインのままは 50%、ACEScct は 18% の灰色)"), &mut n.pivot, -0.5, 0.5, 0.005, "");
        ui.label("");
        ui.checkbox(&mut n.contrast_luma, tr!("彩度を保つ (明るさだけに掛ける)"));
        ui.end_row();
        centered(ui, tr!("彩度"), tr!("色の濃さ (-100 で白黒、+100 で 2 倍)"), &mut n.saturation, -100.0, 100.0, 1.0, "");
        centered(ui, tr!("色温度 (簡易)"), tr!("+ で暖かく (赤み)、- で冷たく (青み)"), &mut n.temperature, -100.0, 100.0, 1.0, "");
        centered(ui, tr!("色かぶり (簡易)"), tr!("+ でマゼンタ寄り、- で緑寄り"), &mut n.tint, -100.0, 100.0, 1.0, "");
        ui.label(tr!("白の補正")).on_hover_text(tr!("照明の色温度 (ケルビン) を指定すると、その光の色を白 (D65) に直します (Bradford の色順応)"));
        let mut on = n.kelvin > 0.0;
        ui.horizontal(|ui| {
            if ui.checkbox(&mut on, tr!("使う")).changed() {
                n.kelvin = if on { 6500.0 } else { 0.0 };
                n.kelvin_tint = 0.0;
            }
            if on {
                let r = ui.add(crate::edit_widgets::slider(&mut n.kelvin, 1700.0..=25000.0).logarithmic(true).step_by(10.0).suffix(" K"));
                crate::edit_widgets::centered(ui, r, &mut n.kelvin, 6500.0, tr!("白の補正"))
                    .on_hover_text(format!("{}\n{}", tr!("撮ったときの照明の色温度 (例: 電球 3200 K、晴天 5600 K)"), crate::edit_widgets::reset_tip()));
            }
        });
        ui.end_row();
        if on {
            centered(ui, tr!("照明の緑 ⇔ マゼンタ"), tr!("+ は照明が緑に寄っている (絵をマゼンタへ直す)"), &mut n.kelvin_tint, -100.0, 100.0, 1.0, "");
        }
        ui.label(tr!("プリンターライト")).on_hover_text(tr!("R・G・B の光の量をポイントで変えます (12 ポイントで 1 段 = 2 倍の明るさ)"));
        ui.horizontal(|ui| {
            for (k, name) in ["R", "G", "B"].iter().enumerate() {
                ui.label(*name);
                if ui.small_button("-").clicked() {
                    n.printer[k] = (n.printer[k] - 1.0).max(-50.0);
                }
                ui.add(crate::edit_widgets::value(&mut n.printer[k], -50.0..=50.0).speed(0.2).fixed_decimals(0));
                if ui.small_button("+").clicked() {
                    n.printer[k] = (n.printer[k] + 1.0).min(50.0);
                }
            }
        });
        ui.end_row();
    });
}

fn log_ui(ui: &mut egui::Ui, n: &mut ColorCorrection) {
    ui.label(RichText::new(tr!("明るさで分けた範囲 (シャドウ / ミッドトーン / ハイライト) だけに、色の向きと明るさを足します")).small().weak());
    let size = ((ui.available_width() - 2.0 * ui.spacing().item_spacing.x - 18.0) / 3.0).clamp(56.0, 120.0);
    ui.horizontal(|ui| {
        crate::color_ui::wheel_widget(ui, &mut n.log.shadow, size, tr!("シャドウ" @ "色"), tr!("暗い範囲 (下の境より暗い所)"));
        crate::color_ui::wheel_widget(ui, &mut n.log.midtone, size, tr!("ミッドトーン"), tr!("中間の範囲"));
        crate::color_ui::wheel_widget(ui, &mut n.log.highlight, size, tr!("ハイライト"), tr!("明るい範囲 (上の境より明るい所)"));
    });
    egui::Grid::new("log ranges").num_columns(2).show(ui, |ui| {
        slider(ui, tr!("下の境"), tr!("シャドウとミッドトーンの境 (作業の色空間の明るさ)"), &mut n.log.low, 0.0, 1.0, 0.005, "");
        slider(ui, tr!("上の境"), tr!("ミッドトーンとハイライトの境"), &mut n.log.high, 0.0, 1.0, 0.005, "");
    });
    if n.log.low > n.log.high {
        n.log.high = n.log.low;
    }
}

const HUE_NAMES: [(&str, &str); 5] = [
    (nt!("色相 vs 色相"), nt!("色相ごとに色相を回します (上で + 方向、下で - 方向)")),
    (nt!("色相 vs 彩度"), nt!("色相ごとに彩度を変えます (上で濃く、下で薄く)")),
    (nt!("色相 vs 明るさ"), nt!("色相ごとに明るさを変えます (色の薄い所ほど弱く効きます)")),
    (nt!("明るさ vs 彩度"), nt!("明るさごとに彩度を変えます (左が暗部)")),
    (nt!("彩度 vs 彩度"), nt!("彩度ごとに彩度を変えます (左が薄い色)")),
];

/// 色相の点の色（表示用）
fn hue_color(h: f64) -> Color32 {
    let a = h * std::f64::consts::TAU;
    let (cb, cr) = (a.cos() * 0.3, a.sin() * 0.3);
    let y = 0.5;
    let r = y + 1.5748 * cr;
    let b = y + 1.8556 * cb;
    let g = (y - 0.2126 * r - 0.0722 * b) / 0.7152;
    let f = |v: f64| (v.clamp(0.0, 1.0) * 255.0) as u8;
    Color32::from_rgb(f(r), f(g), f(b))
}

fn hue_curves_ui(ui: &mut egui::Ui, ch: &mut usize, id: &str, hc: &mut color::HueCurves) {
    ui.horizontal_wrapped(|ui| {
        for (i, (name, hint)) in HUE_NAMES.iter().enumerate() {
            let name = lemonteavideo_i18n::tr(name);
            let used = hc.all()[i].iter().any(|p| p[1] != 0.5);
            let label = if used { format!("{name} *") } else { name.to_string() };
            if ui.selectable_label(*ch == i, label).on_hover_text(lemonteavideo_i18n::tr(hint)).clicked() {
                *ch = i;
            }
        }
        if ui.small_button(tr!("戻す")).on_hover_text(tr!("このカーブを平ら (何もしない) に戻します")).clicked() {
            hc.all_mut()[*ch].clear();
        }
    });
    let periodic = *ch < 3;
    let size = vec2((ui.available_width() - 18.0).clamp(160.0, 520.0), 130.0);
    let (resp, painter) = ui.allocate_painter(size, Sense::click_and_drag());
    let pal = Pal::of(ui);
    painter.rect_filled(resp.rect, 2.0, pal.gray(28));
    let rect = resp.rect.shrink(6.0);
    // 下の帯: 色相の色（色相のカーブ）か、暗い → 明るい（明るさ）・薄い → 濃い（彩度）
    let band = Rect::from_min_max(pos2(rect.left(), rect.bottom() - 8.0), rect.right_bottom());
    for k in 0..64 {
        let t = k as f64 / 64.0;
        let col = if periodic { hue_color(t) } else if *ch == 3 { Color32::from_gray((t * 255.0) as u8) } else { hue_color(0.95).gamma_multiply(t as f32) };
        painter.rect_filled(Rect::from_min_max(pos2(band.left() + band.width() * t as f32, band.top()), pos2(band.left() + band.width() * (t + 1.0 / 64.0) as f32, band.bottom())), 0.0, col);
    }
    let to = |p: [f64; 2]| pos2(rect.left() + p[0] as f32 * rect.width(), rect.bottom() - 10.0 - p[1] as f32 * (rect.height() - 10.0));
    let from = |q: Pos2| [(((q.x - rect.left()) / rect.width()) as f64).clamp(0.0, 1.0), (((rect.bottom() - 10.0 - q.y) / (rect.height() - 10.0)) as f64).clamp(0.0, 1.0)];
    painter.line_segment([to([0.0, 0.5]), to([1.0, 0.5])], Stroke::new(0.8, pal.gray(90)));
    let mut pts = hc.all()[*ch].clone();
    if pts.is_empty() {
        pts = color::flat_curve();
    }
    let drag_id = ui.make_persistent_id(("hue drag", id, *ch));
    let mut drag: Option<usize> = ui.data(|d| d.get_temp(drag_id)).flatten();
    let near = |q: Pos2, pts: &[[f64; 2]]| pts.iter().enumerate().map(|(i, p)| (i, to(*p).distance(q))).filter(|(_, d)| *d < 9.0).min_by(|a, b| a.1.total_cmp(&b.1)).map(|(i, _)| i);
    let mut changed = false;
    let add = |pts: &mut Vec<[f64; 2]>, p: [f64; 2]| -> Option<usize> {
        if let Some(i) = pts.iter().position(|q| (q[0] - p[0]).abs() < 0.01) {
            return Some(i);
        }
        if pts.len() >= color::CURVE_MAX_POINTS {
            return None;
        }
        let i = pts.partition_point(|q| q[0] < p[0]);
        pts.insert(i, p);
        Some(i)
    };
    if resp.drag_started() {
        if let Some(q) = resp.interact_pointer_pos() {
            drag = near(q, &pts).or_else(|| add(&mut pts, from(q)));
            changed = drag.is_some();
        }
    }
    if resp.dragged() {
        if let (Some(i), Some(q)) = (drag, resp.interact_pointer_pos()) {
            if i < pts.len() {
                let mut p = from(q);
                let lo = if i > 0 { pts[i - 1][0] + 0.01 } else { 0.0 };
                let hi = if i + 1 < pts.len() { pts[i + 1][0] - 0.01 } else { 1.0 };
                p[0] = p[0].clamp(lo, hi.max(lo));
                // 色相は 1 周でつながっているので、両端 (0 と 1) の点は同じ所: 横には動かさず、高さを一緒に変える
                let ends = periodic && pts.len() > 1 && pts[0][0] <= 0.0 && pts[pts.len() - 1][0] >= 1.0;
                let other = match i {
                    0 if ends => Some(pts.len() - 1),
                    i if ends && i == pts.len() - 1 => Some(0),
                    _ => None,
                };
                if other.is_some() {
                    p[0] = pts[i][0];
                }
                p = [(p[0] * 1000.0).round() / 1000.0, (p[1] * 1000.0).round() / 1000.0];
                if pts[i] != p || other.is_some_and(|o| pts[o][1] != p[1]) {
                    pts[i] = p;
                    if let Some(o) = other {
                        pts[o][1] = p[1];
                    }
                    changed = true;
                }
            }
        }
    }
    if resp.drag_stopped() {
        drag = None;
    }
    if resp.double_clicked() || resp.secondary_clicked() {
        if let Some(i) = resp.interact_pointer_pos().and_then(|q| near(q, &pts)) {
            if pts.len() > 2 {
                pts.remove(i);
                changed = true;
            }
        }
    }
    ui.data_mut(|d| d.insert_temp(drag_id, drag));
    if changed {
        *hc.all_mut()[*ch] = if pts.iter().all(|p| p[1] == 0.5) { Vec::new() } else { pts.clone() };
    }
    let eval = |x: f64| if periodic { color::eval_hue_curve(&pts, x) } else { color::eval_curve(&pts, x) };
    let line: Vec<Pos2> = (0..=128).map(|k| k as f64 / 128.0).map(|x| to([x, eval(x).clamp(0.0, 1.0)])).collect();
    painter.add(Shape::line(line, Stroke::new(1.8, pal.gray(230))));
    for (j, p) in pts.iter().enumerate() {
        let fill = if Some(j) == drag { pal.accent() } else { if periodic { hue_color(p[0]) } else { pal.gray(40) } };
        painter.circle(to(*p), 4.5, fill, Stroke::new(1.5, Color32::WHITE));
    }
    resp.on_hover_text(tf!("{}\n点をドラッグ / 空いた所をドラッグして点を足す / 点をダブルクリックか右クリックで消す", lemonteavideo_i18n::tr(HUE_NAMES[*ch].1)));
}

fn range_row(ui: &mut egui::Ui, name: &str, r: &mut QualRange, hue: bool) {
    ui.checkbox(&mut r.on, name);
    ui.add_enabled_ui(r.on, |ui| {
        ui.horizontal(|ui| {
            ui.label(if hue { tr!("から") } else { tr!("下") });
            ui.add(crate::edit_widgets::value(&mut r.lo, 0.0..=1.0).speed(0.002).fixed_decimals(3));
            ui.label(if hue { tr!("まで") } else { tr!("上") });
            ui.add(crate::edit_widgets::value(&mut r.hi, 0.0..=1.0).speed(0.002).fixed_decimals(3));
            ui.label(tr!("やわらかさ"));
            ui.add(crate::edit_widgets::value(&mut r.soft, 0.0..=1.0).speed(0.002).fixed_decimals(3));
        });
    });
    ui.end_row();
}

fn qualifier_ui(ui: &mut egui::Ui, n: &mut ColorCorrection) {
    ui.label(RichText::new(tr!("色で選んだ所だけにこのノードを効かせます。上の「キーを表示」で選んだ所を白黒で確かめられます")).small().weak());
    let mut on = n.qualifier.is_some();
    if ui.checkbox(&mut on, tr!("クオリファイアを使う")).changed() {
        n.qualifier = on.then(Qualifier::default);
    }
    let Some(q) = n.qualifier.as_mut() else { return };
    ui.horizontal(|ui| {
        for (k, name) in [(QualifierKind::Hsl, "HSL"), (QualifierKind::Rgb, "RGB"), (QualifierKind::Luma, tr!("明るさだけ"))] {
            if ui.selectable_label(q.kind == k, name).clicked() && q.kind != k {
                q.kind = k;
                if k == QualifierKind::Rgb {
                    q.ranges = [QualRange { on: true, lo: 0.0, hi: 1.0, soft: 0.05 }; 3];
                }
            }
        }
        if ui.small_button(tr!("肌色")).on_hover_text(tr!("肌色あたりを選ぶ値にします")).clicked() {
            *q = Qualifier::default();
        }
    });
    if q.kind == QualifierKind::Hsl {
        // 色相の範囲を色の帯で見せる
        let (rect, _) = ui.allocate_exact_size(vec2((ui.available_width() - 18.0).clamp(160.0, 520.0), 14.0), Sense::hover());
        for k in 0..72 {
            let t = k as f64 / 72.0;
            ui.painter().rect_filled(Rect::from_min_max(pos2(rect.left() + rect.width() * t as f32, rect.top()), pos2(rect.left() + rect.width() * (t + 1.0 / 72.0) as f32, rect.bottom())), 0.0, hue_color(t));
        }
        let r = q.ranges[0];
        let mark = |x: f64| pos2(rect.left() + rect.width() * x.rem_euclid(1.0) as f32, rect.center().y);
        ui.painter().line_segment([mark(r.lo) - vec2(0.0, 9.0), mark(r.lo) + vec2(0.0, 9.0)], Stroke::new(2.0, Color32::WHITE));
        ui.painter().line_segment([mark(r.hi) - vec2(0.0, 9.0), mark(r.hi) + vec2(0.0, 9.0)], Stroke::new(2.0, Color32::WHITE));
    }
    egui::Grid::new("qual grid").num_columns(2).show(ui, |ui| {
        let names: [&str; 3] = match q.kind {
            QualifierKind::Hsl => [tr!("色相"), tr!("彩度"), tr!("明るさ")],
            QualifierKind::Rgb => ["R", "G", "B"],
            QualifierKind::Luma => ["", "", tr!("明るさ")],
        };
        for (k, name) in names.iter().enumerate() {
            if q.kind == QualifierKind::Luma && k < 2 {
                continue;
            }
            range_row(ui, name, &mut q.ranges[k], q.kind == QualifierKind::Hsl && k == 0);
        }
        ui.label(tr!("仕上げ" @ "キー")).on_hover_text(tr!("キーの値の黒・白を詰めて、選んだ所をくっきりさせます"));
        ui.horizontal(|ui| {
            ui.label(tr!("黒"));
            ui.add(crate::edit_widgets::value(&mut q.black, 0.0..=0.99).speed(0.005).fixed_decimals(2));
            ui.label(tr!("白"));
            ui.add(crate::edit_widgets::value(&mut q.white, 0.01..=1.0).speed(0.005).fixed_decimals(2));
            ui.checkbox(&mut q.invert, tr!("反転"));
        });
        ui.end_row();
    });
    if q.white <= q.black {
        q.white = (q.black + 0.01).min(1.0);
    }
}

fn windows_ui(ui: &mut egui::Ui, n: &mut ColorCorrection) {
    ui.label(RichText::new(tr!("画面の上の形の中 (反転なら外) だけにこのノードを効かせます。プレビューの上の点をドラッグして動かせます")).small().weak());
    ui.horizontal(|ui| {
        let full = n.windows.len() >= color::WINDOW_MAX;
        if ui.add_enabled(!full, egui::Button::new(tr!("+ 楕円"))).clicked() {
            n.windows.push(Window::default());
        }
        if ui.add_enabled(!full, egui::Button::new(tr!("+ 四角"))).clicked() {
            n.windows.push(Window { shape: WindowShape::Rect, w: 0.4, h: 0.4, ..Default::default() });
        }
        if ui.add_enabled(!full, egui::Button::new(tr!("+ 多角形"))).clicked() {
            n.windows.push(Window { shape: WindowShape::Polygon, points: vec![[0.3, 0.3], [0.7, 0.3], [0.7, 0.7], [0.3, 0.7]], ..Default::default() });
        }
    });
    let mut remove = None;
    for (i, w) in n.windows.iter_mut().enumerate() {
        ui.group(|ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("{} {}", i + 1, match w.shape { WindowShape::Ellipse => tr!("楕円"), WindowShape::Rect => tr!("四角"), WindowShape::Polygon => tr!("多角形") })).strong());
                ui.checkbox(&mut w.invert, tr!("反転"));
                if ui.small_button(tr!("消す")).clicked() {
                    remove = Some(i);
                }
            });
            egui::Grid::new(("win", i)).num_columns(2).show(ui, |ui| {
                if w.shape != WindowShape::Polygon {
                    centered(ui, tr!("中心 X"), tr!("画面の幅に対する割合"), &mut w.x, -0.5, 1.5, 0.001, "");
                    centered(ui, tr!("中心 Y"), tr!("画面の高さに対する割合"), &mut w.y, -0.5, 1.5, 0.001, "");
                    slider(ui, tr!("幅"), tr!("画面の幅に対する割合"), &mut w.w, 0.0, 2.0, 0.001, "");
                    slider(ui, tr!("高さ"), tr!("画面の高さに対する割合"), &mut w.h, 0.0, 2.0, 0.001, "");
                    centered(ui, tr!("回転"), tr!("度"), &mut w.rotation, -180.0, 180.0, 0.5, "°");
                }
                if w.shape == WindowShape::Rect {
                    slider(ui, tr!("角の丸み"), tr!("0 で角、1 で短い辺の半分の丸み"), &mut w.roundness, 0.0, 1.0, 0.01, "");
                }
                slider(ui, tr!("やわらかさ"), tr!("外へぼかす幅 (画面の高さに対する割合)"), &mut w.softness, 0.0, 0.5, 0.001, "");
            });
            if w.shape == WindowShape::Polygon {
                ui.horizontal(|ui| {
                    ui.label(tf!("点 {} 個", w.points.len()));
                    if w.points.len() < color::WINDOW_MAX_POINTS && ui.small_button(tr!("点を足す")).on_hover_text(tr!("最後の点と最初の点の間に足します")).clicked() {
                        let (a, b) = (w.points[w.points.len() - 1], w.points[0]);
                        w.points.push([(a[0] + b[0]) / 2.0, (a[1] + b[1]) / 2.0]);
                    }
                    if w.points.len() > 3 && ui.small_button(tr!("最後の点を消す")).clicked() {
                        w.points.pop();
                    }
                });
            }
        });
    }
    if let Some(i) = remove {
        n.windows.remove(i);
    }
}

fn lut_ui(ui: &mut egui::Ui, n: &mut ColorCorrection) {
    ui.label(RichText::new(tr!("色の変換表 (.cube の 3D LUT) をこのノードで掛けます。強さで元の色と混ぜます")).small().weak());
    ui.horizontal(|ui| {
        if ui.button(tr!("ファイルを選ぶ...")).clicked() {
            let mut dlg = rfd::FileDialog::new().add_filter("3D LUT (.cube)", &["cube"]);
            if let Some(dir) = n.lut.as_ref().and_then(|l| std::path::Path::new(&l.path).parent().map(|p| p.to_path_buf())) {
                dlg = dlg.set_directory(dir);
            }
            if let Some(p) = dlg.pick_file() {
                let strength = n.lut.as_ref().map_or(100.0, |l| l.strength);
                n.lut = Some(LutRef { path: p.to_string_lossy().into_owned(), strength });
            }
        }
        if n.lut.is_some() && ui.small_button(tr!("外す")).clicked() {
            n.lut = None;
        }
    });
    let Some(l) = n.lut.as_mut() else { return };
    match color::load_lut(std::path::Path::new(&l.path)) {
        Ok(t) => {
            ui.label(RichText::new(tf!("{} ({} 点)", std::path::Path::new(&l.path).file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default(), t.size)).small());
        }
        Err(e) => {
            ui.label(RichText::new(tf!("{e} (LUT なしで描きます)")).small().color(Pal::of(ui).warn()));
        }
    }
    ui.horizontal(|ui| {
        ui.label(tr!("強さ"));
        ui.add(crate::edit_widgets::slider(&mut l.strength, 0.0..=100.0).step_by(1.0).suffix("%"));
    });
}

fn manage_ui(ui: &mut egui::Ui, doc: &mut Doc, c: &mut ColorCorrection, msg: &mut Option<String>) {
    ui.label(RichText::new(tr!("素材の色空間はクリップごと、作業の色空間と出力の変換はタイムラインごとの設定です")).small().weak());
    egui::Grid::new("manage").num_columns(2).show(ui, |ui| {
        ui.label(tr!("素材の色空間")).on_hover_text(tr!("素材の信号の値がどの色空間・曲線で書かれているか (撮影時の対数の素材は、ここで選ぶと ACEScct で調整して出力の変換を掛けます)"));
        egui::ComboBox::from_id_salt("input space").selected_text(c.input.label()).width(220.0).show_ui(ui, |ui| {
            for s in InputSpace::ALL {
                ui.selectable_value(&mut c.input, s, s.label());
            }
        });
        ui.end_row();
        let mut st = doc.seq().settings.clone();
        let old = st.clone();
        ui.label(tr!("作業の色空間")).on_hover_text(tr!("色補正を掛ける色空間 (タイムラインの設定)。ACEScct は撮影時の素材の調整に向きます"));
        egui::ComboBox::from_id_salt("working space").selected_text(st.color_working.label()).width(220.0).show_ui(ui, |ui| {
            for s in [WorkingSpace::Timeline, WorkingSpace::AcesCct] {
                ui.selectable_value(&mut st.color_working, s, s.label());
            }
        });
        ui.end_row();
        ui.label(tr!("出力の変換")).on_hover_text(tr!("色の管理をするとき、作業の色空間からタイムラインへ変える方法 (SDR のタイムライン)"));
        egui::ComboBox::from_id_salt("output transform").selected_text(st.color_output.label()).width(220.0).show_ui(ui, |ui| {
            for s in [OutputTransform::Filmic, OutputTransform::Clip] {
                ui.selectable_value(&mut st.color_output, s, s.label());
            }
        });
        ui.end_row();
        if st.color_space.is_bt2020() && matches!(st.color_space, lemonteavideo_core::ColorSpace::Bt2020Pq | lemonteavideo_core::ColorSpace::Bt2020Hlg) {
            ui.label(tr!("HDR のピーク")).on_hover_text(tr!("色の管理をするとき、明るい所をなめらかに収める上限 (nits)"));
            if st.color_space == lemonteavideo_core::ColorSpace::Bt2020Hlg && st.color_hdr_peak >= lemonteavideo_core::grade::HLG_PEAK_NITS {
                // HLG は基準のディスプレイ (1000 nits) で信号にするので、それより上は使わない (値は変えずに残す。PQ に戻したときのため)
                ui.label(tf!("{} nits (HLG の基準)", lemonteavideo_core::grade::HLG_PEAK_NITS))
                    .on_hover_text(tr!("HLG は 1000 nits のディスプレイを基準に信号にするので、明るい所は 1000 nits になめらかに収めます"));
            } else {
                let hi = if st.color_space == lemonteavideo_core::ColorSpace::Bt2020Hlg { lemonteavideo_core::grade::HLG_PEAK_NITS } else { 10000.0 };
                ui.add(crate::edit_widgets::slider(&mut st.color_hdr_peak, 400.0..=hi).logarithmic(true).step_by(10.0).suffix(" nits"));
            }
            ui.end_row();
        }
        if st != old {
            let key = format!("grade-manage:{}", doc.seq_id);
            if let Err(e) = doc.apply_merged(Command::SetTimelineSettings { timeline_id: doc.seq_id.clone(), settings: st, adjust: None }, &key) {
                *msg = Some(e);
            }
        }
    });
    let cm = doc.seq().settings.color_working == WorkingSpace::AcesCct || c.input.is_scene();
    ui.label(RichText::new(if cm { tr!("このクリップは色の管理をしています (素材 → ACEScct で調整 → 出力の変換)") } else { tr!("このクリップはタイムラインの色のまま調整しています") }).small());
}

fn finish_ui(ui: &mut egui::Ui, c: &mut ColorCorrection) {
    ui.label(RichText::new(tr!("仕上げはクリップの最後 (出力の変換のあと) に掛けます")).small().weak());
    let mut on = c.grain.is_some();
    if ui.checkbox(&mut on, tr!("フィルムの粒子")).changed() {
        c.grain = on.then(Grain::default);
    }
    if let Some(g) = c.grain.as_mut() {
        egui::Grid::new("grain").num_columns(2).show(ui, |ui| {
            slider(ui, tr!("強さ"), tr!("粒子の濃さ"), &mut g.amount, 0.0, 100.0, 1.0, "");
            slider(ui, tr!("粒の大きさ"), tr!("2K の高さでの画素"), &mut g.size, 1.0, 10.0, 0.1, "");
            slider(ui, tr!("色の粒"), tr!("0 で明るさだけ、100 で R・G・B ばらばら"), &mut g.color, 0.0, 100.0, 1.0, "");
        });
    }
    ui.add_space(6.0);
    ui.label(RichText::new(tr!("グロー・シャープ・ブラーは、エフェクトの一覧の映像のエフェクトから付けられます")).small().weak());
}

fn write_png(path: &std::path::Path, w: u32, h: u32, rgba: &[u8]) -> Result<(), String> {
    let file = std::fs::File::create(path).map_err(|e| e.to_string())?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut wr = enc.write_header().map_err(|e| e.to_string())?;
    wr.write_image_data(rgba).map_err(|e| e.to_string())
}

fn read_still(png_path: &std::path::Path) -> Option<Still> {
    let dec = png::Decoder::new(std::io::BufReader::new(std::fs::File::open(png_path).ok()?));
    let mut r = dec.read_info().ok()?;
    let mut buf = vec![0u8; r.output_buffer_size()?];
    let info = r.next_frame(&mut buf).ok()?;
    if info.color_type != png::ColorType::Rgba || info.bit_depth != png::BitDepth::Eight {
        return None;
    }
    let (w, h) = (info.width as usize, info.height as usize);
    buf.truncate(w * h * 4);
    let meta: Option<serde_json::Value> = std::fs::read_to_string(png_path.with_extension("json")).ok().and_then(|s| serde_json::from_str(&s).ok());
    let grade = meta.as_ref().and_then(|m| serde_json::from_value::<ColorCorrection>(m.get("grade")?.clone()).ok());
    let name = meta.as_ref().and_then(|m| m.get("name")?.as_str().map(|s| s.to_string())).unwrap_or_else(|| png_path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default());
    let stats = Some(lemonteavideo_core::grade::rgb_stats(&buf, w, h));
    // 表示用に縮める（ワイプは縮めた絵で十分）
    let step = (w / 960).max(1);
    let (sw, sh) = (w.div_ceil(step), h.div_ceil(step));
    let mut small = Vec::with_capacity(sw * sh * 4);
    for y in (0..h).step_by(step) {
        for x in (0..w).step_by(step) {
            small.extend_from_slice(&buf[(y * w + x) * 4..(y * w + x) * 4 + 4]);
        }
    }
    Some(Still { name, png: png_path.to_path_buf(), grade, stats, tex: None, size: [sw, sh], rgba: small })
}

/// ギャラリーから外したファイルを、同じフォルダの `removed` へ移す（消さない）
fn set_aside(p: &std::path::Path) -> Result<(), String> {
    if !p.exists() {
        return Ok(());
    }
    let dir = p.parent().ok_or(tr!("フォルダがありません"))?.join("removed");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    std::fs::rename(p, dir.join(p.file_name().ok_or(tr!("名前がありません"))?)).map_err(|e| e.to_string())
}
