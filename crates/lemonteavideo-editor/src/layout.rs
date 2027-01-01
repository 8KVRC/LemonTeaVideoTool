//! 画面のレイアウト（パネルの配置・大きさ・別窓・ロック）。
//!
//! パネルの並びは egui_dock の `DockState` で持つ（タブをドラッグして画面の端・ほかのパネルの横へ動かす、
//! 境目をドラッグして大きさを変える）。別窓に出したパネルは OS の窓（egui の複数ビューポート）にして `floats` に持つ。
//! 利用者ごとに `%APPDATA%\lemonteavideo\layout.json` に保存し、次の起動で戻す（自己テストでは読まず・書かない）。

use eframe::egui;
use egui_dock::{DockState, NodeIndex, Surface, SurfaceIndex};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// 画面の区画（パネル）
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Panel {
    Preview,
    Timeline,
    /// プロジェクト（タイムライン・グループ・素材）
    Project,
    Effects,
    Inspector,
    Transcript,
    /// 音量のメーター (再生中の音量のゲージ・ラウドネスメーターと、再生の音量のバー)。既定はタイムラインの右
    Meter,
    /// マルチカメラの全アングル。レイアウトにないとき（既定）はプレビューの右に並べて出す
    Multicam,
    /// スコープ（波形・パレード・ベクトルスコープ・ヒストグラム・色度図）。出したときだけ
    Scopes,
    /// カラー（ノード・一次補正・カーブ・クオリファイア・ウィンドウなど）。出したときだけ
    Color,
}

impl Panel {
    /// いつもレイアウトのどこかにあるパネル（マルチカメラは分けたときだけ）
    pub const CORE: &[Panel] = if lemonteavideo_core::edition::TRANSCRIBE {
        &[Panel::Preview, Panel::Timeline, Panel::Project, Panel::Effects, Panel::Inspector, Panel::Transcript, Panel::Meter]
    } else {
        &[Panel::Preview, Panel::Timeline, Panel::Project, Panel::Effects, Panel::Inspector, Panel::Meter]
    };
    /// すべてのパネル
    pub const ALL: [Panel; 10] = [Panel::Preview, Panel::Timeline, Panel::Project, Panel::Effects, Panel::Inspector, Panel::Transcript, Panel::Meter, Panel::Multicam, Panel::Scopes, Panel::Color];

    pub fn title(self) -> &'static str {
        match self {
            Panel::Preview => tr!("プレビュー"),
            Panel::Timeline => tr!("タイムライン"),
            Panel::Project => tr!("プロジェクト"),
            Panel::Effects => tr!("エフェクト"),
            Panel::Inspector => tr!("インスペクター"),
            Panel::Transcript => tr!("文字起こし"),
            Panel::Meter => tr!("音量メーター"),
            Panel::Multicam => tr!("マルチカメラ"),
            Panel::Scopes => tr!("スコープ"),
            Panel::Color => tr!("カラー"),
        }
    }

    /// 自己テストの引数の名前 (preview / timeline / project / effects / inspector / transcript / meter / multicam)
    pub fn from_name(s: &str) -> Option<Panel> {
        Panel::ALL.into_iter().find(|p| format!("{p:?}").eq_ignore_ascii_case(s))
    }

    /// 同じ区画にタブで並べる相手（別窓から戻すときにそこへ入れる）
    fn sibling(self) -> Option<Panel> {
        match self {
            Panel::Project => Some(Panel::Effects),
            Panel::Effects => Some(Panel::Project),
            Panel::Inspector => Some(Panel::Transcript),
            Panel::Transcript => Some(Panel::Inspector),
            _ => None,
        }
    }
}

/// 別窓に出したパネル
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Float {
    pub panel: Panel,
    /// 窓の左上（画面の座標、ポイント）。None なら OS に任せる
    pub pos: Option<[f32; 2]>,
    /// 窓の中の大きさ（ポイント）
    pub size: [f32; 2],
    /// 窓を作ったときの位置と大きさ（作ったあとは窓を動かしても変えない。変えると窓に移動の命令が送られるため）
    #[serde(skip)]
    pub born: Option<(Option<[f32; 2]>, [f32; 2])>,
}

#[derive(Serialize, Deserialize)]
#[serde(default)]
pub struct Layout {
    pub dock: DockState<Panel>,
    pub floats: Vec<Float>,
    /// レイアウトのロック（既定は ON）。ロック中はパネルの移動・別窓への切り離しができない（境目での大きさの変更はできる）
    pub locked: bool,
    /// ダイアログの別窓の位置と大きさ (`dialog_win`。窓ごとの名前で)
    pub dialogs: std::collections::BTreeMap<String, crate::dialog_win::Place>,
    /// 次のフレームで前に出すパネル（タブ）
    #[serde(skip)]
    pub pending_focus: Option<Panel>,
    /// 最後に保存した中身（変わったときだけ書く）
    #[serde(skip)]
    saved: String,
    #[serde(skip)]
    last_check: Option<std::time::Instant>,
}

impl Default for Layout {
    fn default() -> Self {
        Layout { dock: default_dock(), floats: Vec::new(), locked: true, dialogs: Default::default(), pending_focus: None, saved: String::new(), last_check: None }
    }
}

/// 既定のレイアウト: 上にプロジェクト / プレビュー / インスペクター、下に横長のタイムライン（今までの配置）
/// (egui_dock の分け方の割合は、左・上の区画の割合)
pub fn default_dock() -> DockState<Panel> {
    let mut d = DockState::new(vec![Panel::Preview]);
    let s = d.main_surface_mut();
    let [top, timeline] = s.split_below(NodeIndex::root(), 0.62, vec![Panel::Timeline]);
    let _ = s.split_right(timeline, 0.96, vec![Panel::Meter]);
    // 古い Windows 向けの版は 1024x768 の画面が多いので、素材の名前が切れないように、左を広めに
    let side = if lemonteavideo_core::edition::LEGACY { 0.25 } else { 0.19 };
    let [center, _] = s.split_left(top, side, vec![Panel::Project, Panel::Effects]);
    let _ = s.split_right(center, 0.725, vec![Panel::Inspector, Panel::Transcript]);
    named(d)
}

/// タイムラインを左に縦長に置くレイアウト（右の上にプレビュー、下にプロジェクトとインスペクター）
pub fn vertical_timeline_dock(left: bool) -> DockState<Panel> {
    let mut d = DockState::new(vec![Panel::Preview]);
    let s = d.main_surface_mut();
    let [rest, timeline] = if left { s.split_left(NodeIndex::root(), 0.38, vec![Panel::Timeline]) } else { s.split_right(NodeIndex::root(), 0.62, vec![Panel::Timeline]) };
    let _ = s.split_right(timeline, 0.9, vec![Panel::Meter]);
    let [_, bottom] = s.split_below(rest, 0.6, vec![Panel::Project, Panel::Effects]);
    let _ = s.split_right(bottom, 0.45, vec![Panel::Inspector, Panel::Transcript]);
    named(d)
}

/// カラー用のレイアウト: 上にプレビューとスコープ、真ん中にタイムライン、下にカラー（左）とインスペクターなど（右）
pub fn color_dock() -> DockState<Panel> {
    let mut d = DockState::new(vec![Panel::Preview]);
    let s = d.main_surface_mut();
    let [top, rest] = s.split_below(NodeIndex::root(), 0.46, vec![Panel::Timeline]);
    let _ = s.split_right(top, 0.56, vec![Panel::Scopes]);
    let [timeline, bottom] = s.split_below(rest, 0.36, vec![Panel::Color]);
    let _ = s.split_right(timeline, 0.95, vec![Panel::Meter]);
    let _ = s.split_right(bottom, 0.7, vec![Panel::Inspector, Panel::Project, Panel::Effects, Panel::Transcript]);
    named(d)
}

/// タブの右クリックの「別窓に出す」の表記。文字起こしのない版では、そのパネルを外す
/// (どの配置でも、ほかのパネルと同じ区画にあるので、区画は空にならない。空になるときの注意は `remove_one`)
fn named(mut d: DockState<Panel>) -> DockState<Panel> {
    if !lemonteavideo_core::edition::TRANSCRIBE {
        d.retain_tabs(|t| *t != Panel::Transcript);
    }
    d.translations.tab_context_menu.eject_button = tr!("別窓に出す").into();
    d
}

fn path() -> Option<PathBuf> {
    Some(lemonteavideo_media::ffmpeg_exe::settings_file()?.with_file_name("layout.json"))
}

impl Layout {
    /// 保存したレイアウトを読む（ない・壊れているときは既定）
    pub fn load() -> Self {
        let text = path().and_then(|p| std::fs::read_to_string(p).ok()).filter(|s| !s.trim().is_empty());
        let (mut l, ok) = text.as_deref().map(Self::parse).unwrap_or((Layout::default(), true));
        if !ok {
            // 読めなかった所があるので、上書きする前に写しを残す
            if let Some(p) = path() {
                lemonteavideo_media::ffmpeg_exe::keep_broken(&p);
            }
        }
        l.repair();
        l.saved = l.to_json();
        l
    }

    /// 保存した JSON を読む。全部読めたかも返す。この版が知らないパネル（新しい版で足したもの）などで読めない項目は、
    /// その項目だけを既定にする（ロック・ダイアログの位置まで失わないように）
    fn parse(s: &str) -> (Self, bool) {
        if let Ok(l) = serde_json::from_str(s) {
            return (l, true);
        }
        let Ok(serde_json::Value::Object(mut m)) = serde_json::from_str::<serde_json::Value>(s) else { return (Layout::default(), false) };
        fn known(v: &serde_json::Value) -> bool {
            serde_json::from_value::<Panel>(v.clone()).is_ok()
        }
        // 知らないパネルのタブだけを外す
        fn drop_tabs(v: &mut serde_json::Value) {
            match v {
                serde_json::Value::Object(o) => {
                    if let Some(serde_json::Value::Array(tabs)) = o.get_mut("tabs") {
                        tabs.retain(known);
                        let n = tabs.len();
                        if let Some(a) = o.get_mut("active").filter(|a| a.as_u64().is_some_and(|a| a as usize >= n.max(1))) {
                            *a = serde_json::Value::from(0);
                        }
                    }
                    o.values_mut().for_each(drop_tabs);
                }
                serde_json::Value::Array(a) => a.iter_mut().for_each(drop_tabs),
                _ => {}
            }
        }
        if let Some(d) = m.get_mut("dock") {
            drop_tabs(d);
        }
        if let Some(serde_json::Value::Array(f)) = m.get_mut("floats") {
            f.retain(|x| serde_json::from_value::<Float>(x.clone()).is_ok());
        }
        fn get<T: serde::de::DeserializeOwned>(m: &serde_json::Map<String, serde_json::Value>, k: &str) -> Option<T> {
            serde_json::from_value(m.get(k)?.clone()).ok()
        }
        let d = Layout::default();
        let dock = get(&m, "dock").filter(|d: &DockState<Panel>| !d.main_surface().is_empty() && d.main_surface().iter().all(|n| n.tabs().is_none_or(|t| !t.is_empty()))).unwrap_or(d.dock);
        (Layout { dock, floats: get(&m, "floats").unwrap_or_default(), locked: get(&m, "locked").unwrap_or(d.locked), dialogs: get(&m, "dialogs").unwrap_or_default(), ..Default::default() }, false)
    }

    /// JSON にする。区画の大きさを測る前の値 (無限大) は JSON で null になって読めないので 0 にする
    pub fn to_json(&self) -> String {
        fn fix(v: &mut serde_json::Value) {
            match v {
                serde_json::Value::Object(m) => {
                    let point = m.len() == 2 && m.contains_key("x") && m.contains_key("y");
                    for (_, x) in m.iter_mut() {
                        if point && x.is_null() {
                            *x = serde_json::Value::from(0.0);
                        } else {
                            fix(x);
                        }
                    }
                }
                serde_json::Value::Array(a) => a.iter_mut().for_each(fix),
                _ => {}
            }
        }
        let mut v = serde_json::to_value(self).unwrap_or_default();
        fix(&mut v);
        serde_json::to_string_pretty(&v).unwrap_or_default()
    }

    /// 変わっていれば保存する（0.5 秒に 1 回まで確かめる。ボタンを押している間はドラッグの途中なので待つ）
    pub fn save_if_changed(&mut self, ctx: &egui::Context) {
        let now = std::time::Instant::now();
        if self.last_check.is_some_and(|t| now.duration_since(t).as_secs_f32() < 0.5) || ctx.input(|i| i.pointer.any_down()) {
            return;
        }
        self.last_check = Some(now);
        self.save();
    }

    pub fn save(&mut self) {
        let s = self.to_json();
        if s == self.saved {
            return;
        }
        if let Some(p) = path() {
            let _ = std::fs::create_dir_all(p.parent().unwrap());
            if lemonteavideo_media::ffmpeg_exe::write_whole(&p, &s).is_ok() {
                self.saved = s;
            }
        }
    }

    /// 既定のレイアウトに戻す（ロックはそのまま）
    pub fn reset(&mut self, dock: DockState<Panel>) {
        self.dock = dock;
        self.floats.clear();
        self.pending_focus = None;
    }

    /// 読み込んだレイアウトを直す: どのパネルも 1 つずつ、足りないパネルは戻す。窓の中の窓 (egui_dock の窓) は別窓に
    pub fn repair(&mut self) {
        self.dock.translations.tab_context_menu.eject_button = tr!("別窓に出す").into();
        let mut seen: Vec<Panel> = Vec::new();
        self.floats.retain(|f| {
            let dup = seen.contains(&f.panel);
            seen.push(f.panel);
            !dup
        });
        // 別窓にあるものはドックから消す。ドックの中の重複も消す
        for p in Panel::ALL {
            let keep = usize::from(!seen.contains(&p));
            while self.dock.iter_all_tabs().filter(|(_, t)| **t == p).count() > keep {
                self.remove_one(p);
            }
        }
        self.windows_to_floats(None);
        if self.dock.main_surface().num_tabs() == 0 {
            // ドックが空になったら (すべて別窓 / 壊れている) 既定に戻す
            *self = Layout { locked: self.locked, ..Default::default() };
            return;
        }
        for p in Panel::CORE.iter().copied() {
            if !self.contains(p) {
                self.dock_back(p);
            }
        }
    }

    /// パネルがレイアウトのどこか (ドック・別窓) にあるか
    pub fn contains(&self, p: Panel) -> bool {
        self.dock.find_tab(&p).is_some() || self.floats.iter().any(|f| f.panel == p)
    }

    #[cfg(test)]
    /// ドックの中で、いま見えている (タブが前に出ている) か。別窓なら見えている
    pub fn visible(&self, p: Panel) -> bool {
        if self.floats.iter().any(|f| f.panel == p) {
            return true;
        }
        let Some(path) = self.dock.find_tab(&p) else { return false };
        self.dock.leaf(path.node_path()).is_ok_and(|l| l.active == path.tab)
    }

    /// パネルを前に出す (同じ区画のタブを切り替える)
    pub fn apply_focus(&mut self) {
        if let Some(p) = self.pending_focus.take() {
            if let Some(path) = self.dock.find_tab(&p) {
                let _ = self.dock.set_active_tab(path);
            }
        }
    }

    /// egui_dock の窓 (タブを外へドラッグ・「別窓に出す」で出来る) を、すぐに OS の別窓にする
    /// (egui_dock の窓としては描かない)。`at` は窓を置く画面の座標 (タブを離した・右クリックした所)。
    /// None なら OS に位置を任せる。
    /// egui_dock の `WindowState::rect()` は 0.23 ではどこからも設定されず、いつも空なので使わない
    pub fn windows_to_floats(&mut self, at: Option<egui::Pos2>) {
        let windows: Vec<SurfaceIndex> = self.dock.iter_surfaces_indexed().filter(|(_, s)| matches!(s, Surface::Window(..))).map(|(i, _)| i).collect();
        // 後ろから消す (途中の窓を消すと空きになるだけだが、最後の窓は詰められるので番号がずれないように)
        for i in windows.into_iter().rev() {
            let Some(Surface::Window(tree, _)) = self.dock.remove_surface(i) else { continue };
            for (k, &panel) in tree.tabs().enumerate() {
                let pos = at.map(|p| [p.x - 40.0 + 24.0 * k as f32, p.y - 16.0 + 24.0 * k as f32]);
                if !self.floats.iter().any(|f| f.panel == panel) {
                    self.floats.push(Float { panel, pos, size: default_float_size(panel), born: None });
                }
                if panel == Panel::Timeline {
                    self.reattach_meter();
                }
            }
        }
    }

    /// 音量メーターを置き直す: タイムラインが出入りしたとき、横にあったメーターだけが下の幅いっぱいに広がらないように
    /// (タイムラインがメインの窓にあればその右、なければ右の端に縦長に)
    fn reattach_meter(&mut self) {
        if self.dock.find_main_surface_tab(&Panel::Meter).is_some_and(|(n, _)| self.dock.main_surface()[n].tabs_count() == 1) && self.dock.main_surface().num_tabs() > 1 {
            self.remove_one(Panel::Meter);
            self.dock_back(Panel::Meter);
        }
    }

    /// パネルを別窓に出す (位置は OS に任せる)
    pub fn float(&mut self, p: Panel) {
        self.float_at(p, None);
    }

    /// パネルを別窓に出す。`at` は窓を置く画面の座標 (右クリックした所)。None なら OS に任せる
    pub fn float_at(&mut self, p: Panel, at: Option<egui::Pos2>) {
        if self.floats.iter().any(|f| f.panel == p) {
            return;
        }
        if self.dock.find_tab(&p).is_some() && self.dock.main_surface().num_tabs() <= 1 {
            // メインの窓を空にはしない
            return;
        }
        while self.remove_one(p) {}
        if self.dock.main_surface().num_tabs() == 0 {
            // メインの窓を空にはしない
            self.dock_back(p);
            return;
        }
        let pos = at.map(|a| [a.x - 40.0, a.y - 16.0]);
        self.floats.push(Float { panel: p, pos, size: default_float_size(p), born: None });
        if p == Panel::Timeline {
            self.reattach_meter();
        }
    }

    /// メインの窓のタブの帯を出すか決める (毎フレーム、描く前に呼ぶ): タイムラインだけの区画はタブを出さず、
    /// タイムラインの名前の行を掴んで動かす (タイムラインの領域を広く使うため)。ほかのパネルとタブで並べたときは出す
    pub fn update_tab_bars(dock: &mut DockState<Panel>) {
        for (path, leaf) in dock.iter_leaves_mut() {
            leaf.tab_bar_hidden = path.surface.is_main() && leaf.tabs == [Panel::Timeline];
        }
    }

    /// パネルの幅を `px` に保つ (メーターは中身に合わせた幅。毎フレーム、描いた後に呼ぶ。`sep` は境目の幅)。
    /// そのパネルだけの区画が左右に分けた区画の片側にあるときだけ、分け方の割合を直す (上下に重ねたとき・タブで並べたときは変えない)。
    /// 割合は親の区画の幅だけから計算し、egui_dock が毎フレーム割合を収める範囲 (区画の最小の幅 `min`。
    /// `egui_dock::SeparatorStyle::extra`) に収める (範囲の外にすると egui_dock が戻し、こちらがまた直して、
    /// パネルが毎フレーム揺れた)。割合を直したら true (もう 1 フレーム描く)
    pub fn keep_width(&mut self, p: Panel, px: f32, sep: f32, min: f32) -> bool {
        let Some((node, _)) = self.dock.find_main_surface_tab(&p) else { return false };
        let t = self.dock.main_surface_mut();
        if !matches!(&t[node], egui_dock::Node::Leaf(l) if l.tabs.len() == 1) {
            return false;
        }
        let Some(parent) = node.parent() else { return false };
        let egui_dock::Node::Horizontal(split) = &mut t[parent] else { return false };
        let total = split.rect.width();
        if !split.rect.is_finite() || total <= (px + sep) * 1.5 {
            return false;
        }
        // 割合は左の区画の分 (境目は割合の位置を中心に `sep` の幅)
        let want = if node.is_left() { (px + sep * 0.5) / total } else { (total - px - sep * 0.5) / total };
        let lo = (min / total).min(0.5);
        let want = want.clamp(lo, 1.0 - lo);
        if ((split.fraction - want) * total).abs() < 0.25 {
            return false;
        }
        split.fraction = want;
        true
    }

    /// 別窓のパネルをメインの窓に戻す
    pub fn unfloat(&mut self, p: Panel) {
        self.floats.retain(|f| f.panel != p);
        if self.dock.find_tab(&p).is_none() {
            self.dock_back(p);
            if p == Panel::Timeline {
                self.reattach_meter();
            }
        }
    }

    /// 別窓をすべてメインの窓に戻す
    pub fn unfloat_all(&mut self) {
        let ps: Vec<Panel> = self.floats.iter().map(|f| f.panel).collect();
        for p in ps {
            self.unfloat(p);
        }
    }

    /// マルチカメラを別のパネルにする (プレビューの右に分ける)
    pub fn separate_multicam(&mut self) {
        if self.contains(Panel::Multicam) {
            return;
        }
        self.dock_back(Panel::Multicam);
    }

    /// パネルを出す（スコープ・カラーなど、いつもはないもの）。もうあれば前に出す
    pub fn show(&mut self, p: Panel) {
        if !self.contains(p) {
            self.dock_back(p);
        }
        self.pending_focus = Some(p);
    }

    /// パネルをしまう（いつもはないものだけ）
    pub fn hide(&mut self, p: Panel) {
        if Panel::CORE.contains(&p) {
            return;
        }
        self.floats.retain(|f| f.panel != p);
        while self.remove_one(p) {}
    }

    /// マルチカメラのパネルをなくしてプレビューに戻す
    pub fn merge_multicam(&mut self) {
        self.floats.retain(|f| f.panel != Panel::Multicam);
        while self.remove_one(Panel::Multicam) {}
    }

    /// ドックからパネルを 1 つ外す。空になった区画は消して、隣の区画を広げる
    /// (egui_dock の `retain_tabs` は、空になる区画が 2 つ以上あると木の形が崩れて何も描かれなくなるので使わない)
    fn remove_one(&mut self, p: Panel) -> bool {
        let Some(path) = self.dock.find_tab(&p) else { return false };
        let np = egui_dock::NodePath { surface: path.surface, node: path.node };
        if self.dock.leaf(np).is_ok_and(|l| l.tabs.len() == 1) {
            self.dock.remove_leaf(np);
        } else {
            self.dock.remove_tab(path);
        }
        true
    }

    /// ドックに入れる: 同じ区画の相手があればそのタブに、なければ既定の位置 (端) に分けて置く
    fn dock_back(&mut self, p: Panel) {
        if let Some(path) = p.sibling().and_then(|s| self.dock.find_main_surface_tab(&s)) {
            if let Ok(leaf) = self.dock.main_surface_mut().leaf_mut(path.0) {
                leaf.append_tab(p);
                return;
            }
        }
        if p == Panel::Meter {
            if let Some((node, _)) = self.dock.find_main_surface_tab(&Panel::Timeline) {
                let _ = self.dock.main_surface_mut().split_right(node, 0.96, vec![p]);
                return;
            }
        }
        if p == Panel::Scopes {
            if let Some((node, _)) = self.dock.find_main_surface_tab(&Panel::Preview) {
                let _ = self.dock.main_surface_mut().split_right(node, 0.6, vec![p]);
                return;
            }
        }
        if p == Panel::Color {
            if let Some((node, _)) = self.dock.find_main_surface_tab(&Panel::Preview) {
                let _ = self.dock.main_surface_mut().split_below(node, 0.55, vec![p]);
                return;
            }
        }
        if p == Panel::Multicam {
            if let Some((node, _)) = self.dock.find_main_surface_tab(&Panel::Preview) {
                let _ = self.dock.main_surface_mut().split_right(node, 0.5, vec![p]);
                return;
            }
        }
        let s = self.dock.main_surface_mut();
        if s.is_empty() {
            *s = egui_dock::Tree::new(vec![p]);
            return;
        }
        let _ = match p {
            Panel::Timeline => s.split_below(NodeIndex::root(), 0.62, vec![p]),
            Panel::Project | Panel::Effects => s.split_left(NodeIndex::root(), 0.19, vec![p]),
            Panel::Preview => s.split_above(NodeIndex::root(), 0.4, vec![p]),
            Panel::Meter => s.split_right(NodeIndex::root(), 0.96, vec![p]),
            _ => s.split_right(NodeIndex::root(), 0.78, vec![p]),
        };
    }
}

fn default_float_size(p: Panel) -> [f32; 2] {
    match p {
        Panel::Timeline => [1200.0, 420.0],
        Panel::Preview | Panel::Multicam => [960.0, 600.0],
        Panel::Scopes => [720.0, 480.0],
        Panel::Color => [900.0, 520.0],
        Panel::Meter => [120.0, 420.0],
        _ => [380.0, 640.0],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn panels(l: &Layout) -> Vec<Panel> {
        let mut v: Vec<Panel> = l.dock.iter_all_tabs().map(|(_, t)| *t).collect();
        v.extend(l.floats.iter().map(|f| f.panel));
        v.sort_by_key(|p| *p as u8);
        v
    }

    #[test]
    fn default_has_every_panel_once() {
        let l = Layout::default();
        assert_eq!(panels(&l), Panel::CORE.to_vec());
        assert!(l.locked);
        assert!(l.visible(Panel::Project) && !l.visible(Panel::Effects));
        assert!(l.visible(Panel::Inspector) && !l.visible(Panel::Transcript));
    }

    #[test]
    fn save_and_load_roundtrip() {
        let mut l = Layout { dock: vertical_timeline_dock(true), locked: false, ..Default::default() };
        l.floats.push(Float { panel: Panel::Multicam, pos: Some([100.0, 50.0]), size: [800.0, 500.0], born: None });
        let s = l.to_json();
        let mut back: Layout = serde_json::from_str(&s).unwrap();
        back.repair();
        assert!(!back.locked);
        assert_eq!(back.floats, l.floats);
        assert_eq!(back.to_json(), l.to_json());
    }

    /// この版が知らないパネルがあっても、ほかの並び・ロック・ダイアログの位置は残す
    #[test]
    fn unknown_panel_keeps_the_rest() {
        let l = Layout { dock: vertical_timeline_dock(true), locked: false, ..Default::default() };
        let s = l.to_json().replacen("\"Transcript\"", "\"FuturePanel\"", 1);
        assert_ne!(s, l.to_json());
        let (mut back, ok) = Layout::parse(&s);
        assert!(!ok && !back.locked);
        back.repair();
        assert_eq!(panels(&back), panels(&l));
        assert_eq!(back.dock.main_surface().len(), l.dock.main_surface().len(), "並びはそのまま");
        assert!(!Layout::parse("{").1);
    }

    #[test]
    fn repair_restores_missing_and_removes_duplicates() {
        let mut l = Layout { dock: DockState::new(vec![Panel::Preview, Panel::Preview, Panel::Timeline]), ..Default::default() };
        l.floats.push(Float { panel: Panel::Timeline, pos: None, size: [10.0, 10.0], born: None });
        l.repair();
        assert_eq!(panels(&l), Panel::CORE.to_vec());
        // 別窓にあるものはドックに残さない
        assert!(l.dock.find_tab(&Panel::Timeline).is_none());
        // 戻すと同じ区画の相手のタブに入る
        l.unfloat(Panel::Timeline);
        assert!(l.floats.is_empty());
        assert_eq!(panels(&l), Panel::CORE.to_vec());
    }

    #[test]
    fn floats_dock_back_next_to_sibling() {
        let mut l = Layout::default();
        let path = l.dock.find_tab(&Panel::Effects).unwrap();
        l.dock.detach_tab(path, egui::Rect::from_min_size(egui::pos2(10.0, 20.0), egui::vec2(300.0, 400.0)));
        // すぐに別窓にする (egui_dock の窓としては描かない)。位置はタブを離した所
        l.windows_to_floats(Some(egui::pos2(500.0, 300.0)));
        assert_eq!(l.floats.len(), 1);
        assert_eq!(l.floats[0].pos, Some([460.0, 284.0]));
        assert_eq!(l.dock.surfaces_count(), 1);
        l.unfloat(Panel::Effects);
        let a = l.dock.find_tab(&Panel::Effects).unwrap();
        let b = l.dock.find_tab(&Panel::Project).unwrap();
        assert_eq!(a.node, b.node);
    }

    /// どの区画も、親をたどると根まで分割の区画でつながっている (崩れていない)
    fn assert_tree_ok(l: &Layout) {
        let t = l.dock.main_surface();
        let mut leaves = 0;
        for (i, n) in t.iter().enumerate() {
            if n.is_leaf() {
                leaves += 1;
                assert!(n.tabs_count() > 0, "空の区画 {i}");
                let mut k = NodeIndex(i);
                while let Some(p) = k.parent() {
                    assert!(t[p].is_parent(), "区画 {i} の親 {} が分割でない", p.0);
                    k = p;
                }
            }
        }
        assert!(leaves > 0);
    }

    #[test]
    fn float_keeps_tree_valid() {
        let mut l = Layout::default();
        l.float(Panel::Preview);
        l.float(Panel::Timeline);
        assert_tree_ok(&l);
        assert_eq!(panels(&l), Panel::CORE.to_vec());
        l.float(Panel::Project);
        l.float(Panel::Effects);
        assert_tree_ok(&l);
        l.unfloat_all();
        assert_tree_ok(&l);
        assert_eq!(panels(&l), Panel::CORE.to_vec());
        let mut l = Layout { dock: vertical_timeline_dock(true), ..Default::default() };
        l.separate_multicam();
        l.float(Panel::Inspector);
        l.float(Panel::Transcript);
        l.merge_multicam();
        assert_tree_ok(&l);
        // 最後の 1 つは別窓にしない
        for p in Panel::CORE.iter().copied() {
            l.float(p);
        }
        assert_tree_ok(&l);
        assert_eq!(l.dock.main_surface().num_tabs(), 1);
    }

    #[test]
    fn timeline_tab_bar_hidden_only_when_alone() {
        let mut l = Layout::default();
        Layout::update_tab_bars(&mut l.dock);
        let hidden = |l: &Layout, p: Panel| {
            let path = l.dock.find_tab(&p).unwrap();
            l.dock.leaf(path.node_path()).unwrap().tab_bar_hidden
        };
        assert!(hidden(&l, Panel::Timeline));
        assert!(!hidden(&l, Panel::Meter) && !hidden(&l, Panel::Preview) && !hidden(&l, Panel::Project));
        // ほかのパネルとタブで並べたら出す
        let (node, _) = l.dock.find_main_surface_tab(&Panel::Timeline).unwrap();
        l.dock.main_surface_mut().leaf_mut(node).unwrap().append_tab(Panel::Multicam);
        Layout::update_tab_bars(&mut l.dock);
        assert!(!hidden(&l, Panel::Timeline));
    }

    #[test]
    fn meter_keeps_its_width_right_of_timeline() {
        let mut l = Layout::default();
        let (node, _) = l.dock.find_main_surface_tab(&Panel::Meter).unwrap();
        let parent = node.parent().unwrap();
        // 描いた後の大きさ: 横 1000 の区画の右 40 がメーター
        {
            let t = l.dock.main_surface_mut();
            if let egui_dock::Node::Horizontal(s) = &mut t[parent] {
                s.rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1000.0, 300.0));
                s.fraction = 0.96;
            }
        }
        assert!(l.keep_width(Panel::Meter, 70.0, 2.0, 40.0));
        let egui_dock::Node::Horizontal(s) = &l.dock.main_surface()[parent] else { panic!() };
        assert!((s.fraction - 0.929).abs() < 1e-4, "{}", s.fraction);
        // 一度合わせたら、次のフレームからは変えない (揺れない)
        for _ in 0..3 {
            assert!(!l.keep_width(Panel::Meter, 70.0, 2.0, 40.0));
        }
        // 区画の最小の幅より細くはしない (egui_dock が戻すので、合わせ直しを繰り返さない)
        assert!(l.keep_width(Panel::Meter, 70.0, 2.0, 175.0));
        assert!(!l.keep_width(Panel::Meter, 70.0, 2.0, 175.0));
        let egui_dock::Node::Horizontal(s) = &l.dock.main_surface()[parent] else { panic!() };
        assert!((s.fraction - 0.825).abs() < 1e-4, "{}", s.fraction);
        // 別窓から戻すとタイムラインの右に
        l.float(Panel::Meter);
        assert!(l.dock.find_tab(&Panel::Meter).is_none());
        l.unfloat(Panel::Meter);
        let (m, _) = l.dock.find_main_surface_tab(&Panel::Meter).unwrap();
        let (tl, _) = l.dock.find_main_surface_tab(&Panel::Timeline).unwrap();
        assert_eq!(m.parent(), tl.parent());
        assert!(m.is_right());
        // タイムラインを別窓に出すと、メーターは右の端に縦長に。戻すとまたタイムラインの右に
        l.float(Panel::Timeline);
        let (m, _) = l.dock.find_main_surface_tab(&Panel::Meter).unwrap();
        assert_eq!(m.parent(), Some(NodeIndex::root()));
        l.unfloat(Panel::Timeline);
        let (m, _) = l.dock.find_main_surface_tab(&Panel::Meter).unwrap();
        let (tl, _) = l.dock.find_main_surface_tab(&Panel::Timeline).unwrap();
        assert_eq!(m.parent(), tl.parent());
        assert_tree_ok(&l);
        // 前の版で保存したレイアウト (メーターなし) を読むと足す
        let mut old = Layout { dock: DockState::new(vec![Panel::Preview, Panel::Timeline]), ..Default::default() };
        old.repair();
        assert!(old.contains(Panel::Meter));
    }

    #[test]
    fn multicam_separate_and_merge() {
        let mut l = Layout::default();
        assert!(!l.contains(Panel::Multicam));
        l.separate_multicam();
        assert!(l.visible(Panel::Multicam) && l.visible(Panel::Preview));
        l.merge_multicam();
        assert!(!l.contains(Panel::Multicam));
        assert_eq!(panels(&l), Panel::CORE.to_vec());
    }
}
