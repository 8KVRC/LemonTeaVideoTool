//! 素材パネル: プロジェクトのタイムライン・グループ（マルチカメラを含む）・素材の一覧、読み込み、グループの作成、タイムラインへの配置。

use crate::state::{Doc, media_name};
use crate::timeline_ui::fmt_tc;
use eframe::egui::{self, Color32, FontId, Rect, RichText, Sense};
use lemonteavideo_ui::icons::{self, Icon};
use lemonteavideo_ui::theme::Pal;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};
use lemonteavideo_core::animation::AnimationKind;
use lemonteavideo_render::html::HtmlTarget;
use lemonteavideo_core::{ClipSource, MulticamAudioMode, SequenceKind};

/// 素材パネルからタイムラインへドラッグするときの中身
#[derive(Clone, Debug)]
pub struct MediaDrag {
    /// 掴んだ行の素材・グループ
    pub source: ClipSource,
    pub label: String,
    /// 置くもの（選んでいる素材の 1 つを掴んだときは、選んでいるものすべてを一覧の並び順に。そうでなければ `source` だけ）。
    /// タイムラインへ落としたら、この順に横に並べて隙間なく置く（`Doc::place_many_at`）
    pub all: Vec<ClipSource>,
}

/// 一覧の 1 行（素材・グループ・タイムライン）をタイムラインに置くときの中身と長さ・名前・映像の有無
fn drag_item(p: &lemonteavideo_core::Project, id: &str) -> Option<(ClipSource, f64, String, bool)> {
    if let Some(sq) = p.sequence(id) {
        let has_video = sq.tracks.iter().any(|t| t.kind == lemonteavideo_core::TrackKind::Video);
        return Some((seq_source(sq), p.sequence_duration(sq).as_f64(), sq.name.clone(), has_video));
    }
    if let Some(a) = p.animation(id) {
        return Some((animation_source(id), a.duration().as_f64(), a.name.clone(), true));
    }
    let m = p.media(id)?;
    let video = m.info.as_ref().and_then(|i| i.video.as_ref());
    let still = video.is_some_and(|v| v.still);
    let dur = if still { 5.0 } else { m.info.as_ref().map(|i| i.duration.as_f64()).unwrap_or(5.0) };
    Some((ClipSource::Media { media_id: id.to_string(), stream_index: None }, dur, media_name(p, id), video.is_some()))
}

/// アニメーション `id` を置くときの中身（くり返す・なめらかに動かす）
fn animation_source(id: &str) -> ClipSource {
    ClipSource::Animation { animation_id: id.to_string(), play: Default::default(), snap_frames: false }
}

/// `ids`（並べる順）をまとめて運ぶ中身。`grabbed` は掴んだ行
fn drag_payload(p: &lemonteavideo_core::Project, ids: &[String], grabbed: &str) -> Option<MediaDrag> {
    let items: Vec<(ClipSource, f64, String, bool)> = ids.iter().filter_map(|id| drag_item(p, id)).collect();
    let (source, _, name, _) = drag_item(p, grabbed)?;
    let label = if items.len() > 1 { tf!("{name} ほか {} 個", items.len() - 1) } else { name };
    Some(MediaDrag {
        source,
        label,
        all: items.into_iter().map(|i| i.0).collect(),
    })
}

/// 素材パネルの中でフォルダをドラッグするときの中身（別のフォルダへ入れる）
#[derive(Clone, Debug)]
struct FolderDrag {
    id: String,
}

/// 今開いているタイムライン・グループの行のドラッグ（一覧の並び替えだけ。自分の中には置けないので `MediaDrag` にしない）
#[derive(Clone, Debug)]
struct RowDrag {
    id: String,
}

/// 一覧の並べ方
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum SortKey {
    /// 追加した順。行をドラッグして並べ替えられる
    #[default]
    Manual,
    Name,
    Length,
    /// 素材は動画・画像・音声、グループはマルチカメラ・グループの順
    Kind,
}

/// 一覧の並べ方と、逆順にするか（手動では使わない）
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(default)]
pub struct Sort {
    pub key: SortKey,
    pub desc: bool,
}

impl Sort {
    fn label(self) -> &'static str {
        match (self.key, self.desc) {
            (SortKey::Manual, _) => tr!("並び替え"),
            (SortKey::Name, false) => tr!("名前順"),
            (SortKey::Name, true) => tr!("名前順 (逆)"),
            (SortKey::Length, false) => tr!("短い順"),
            (SortKey::Length, true) => tr!("長い順"),
            (SortKey::Kind, false) => tr!("種類順"),
            (SortKey::Kind, true) => tr!("種類順 (逆)"),
        }
    }

    /// `v` を並べる。同じものは今の並びのまま
    fn apply<T>(self, v: &mut [T], name: impl Fn(&T) -> String, length: impl Fn(&T) -> f64, kind: impl Fn(&T) -> u8) {
        match self.key {
            SortKey::Manual => return,
            SortKey::Name => v.sort_by_cached_key(|t| natural_key(&name(t))),
            SortKey::Length => v.sort_by(|a, b| length(a).total_cmp(&length(b))),
            SortKey::Kind => v.sort_by_key(|t| kind(t)),
        }
        if self.desc {
            v.reverse();
        }
    }
}

/// 名前で並べるときの鍵: 大文字・小文字は同じ、数字の並びは数として比べる（「カメラ 2」が「カメラ 10」より前）
fn natural_key(s: &str) -> Vec<(u8, u128, String)> {
    let mut out: Vec<(u8, u128, String)> = Vec::new();
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        let digit = c.is_ascii_digit();
        let mut t = String::from(c);
        while let Some(n) = chars.next_if(|n| n.is_ascii_digit() == digit) {
            t.push(n);
        }
        out.push(match t.parse::<u128>() {
            Ok(n) if digit => (0, n, String::new()),
            _ => (1, 0, t.to_lowercase()),
        });
    }
    out
}

/// 見出しの「並び替え」のメニュー
fn sort_menu(ui: &mut egui::Ui, sort: &mut Sort, kind: bool) {
    let r = ui.menu_button(RichText::new(sort.label()).small(), |ui| {
        for (key, label) in [(SortKey::Manual, tr!("手動 (ドラッグで並べる)")), (SortKey::Name, tr!("名前")), (SortKey::Length, tr!("長さ")), (SortKey::Kind, tr!("種類"))] {
            if (kind || key != SortKey::Kind) && ui.radio(sort.key == key, label).clicked() {
                *sort = Sort { key, desc: sort.desc && key != SortKey::Manual };
                ui.close();
            }
        }
        ui.separator();
        if ui.add_enabled(sort.key != SortKey::Manual, egui::Checkbox::new(&mut sort.desc, tr!("逆順"))).changed() {
            ui.close();
        }
    });
    r.response.on_hover_text(tr!("一覧の並べ方を選ぶ。「手動」では、行をドラッグして行の間へ落とすと並べ替えられます"));
}

/// 手動の並びのとき、行 `id` の上・下の端へのドロップで並べ替える: 落とす所に線を出し、離したら (動かすもの, `id`, 後ろか) を返す。
/// `ok` は同じ区分のものか
fn reorder_target(ui: &egui::Ui, r: &egui::Response, id: &str, ok: impl Fn(&str) -> bool) -> Option<(Vec<String>, String, bool)> {
    let ids: Vec<String> = if let Some(d) = r.dnd_hover_payload::<RowDrag>() {
        vec![d.id.clone()]
    } else {
        let d = r.dnd_hover_payload::<MediaDrag>()?;
        d.all
            .iter()
            .filter_map(|s| match s {
                ClipSource::Media { media_id, .. } => Some(media_id.clone()),
                ClipSource::Sequence { timeline_id, .. } => Some(timeline_id.clone()),
                _ => None,
            })
            .collect()
    };
    let ids: Vec<String> = ids.into_iter().filter(|x| ok(x)).collect();
    if ids.is_empty() || ids.iter().any(|x| x == id) {
        return None;
    }
    let after = ui.input(|i| i.pointer.interact_pos()).is_some_and(|p| p.y > r.rect.center().y);
    let y = if after { r.rect.bottom() } else { r.rect.top() };
    ui.painter().line_segment([egui::pos2(r.rect.left(), y), egui::pos2(r.rect.right(), y)], egui::Stroke::new(3.0, Pal::of(ui).accent()));
    if ui.input(|i| i.pointer.any_released()) {
        egui::DragAndDrop::clear_payload(ui.ctx());
        return Some((ids, id.to_string(), after));
    }
    None
}

/// フォルダを落とす所
struct FolderDrop {
    /// 運んでいるフォルダ
    id: String,
    /// 入れるフォルダ (None は一番上)
    parent: Option<String>,
    /// このフォルダの前 (true なら後ろ) に並べる。None は、入れる所のフォルダの最後
    beside: Option<(String, bool)>,
}

/// フォルダの行 `r` の上・下の端に、運んでいるフォルダを落とすところか: その前・後ろに並べる。落とす所に線を出す。
/// 開いていて中身が見えているフォルダの下の端は、中へ入れるのと見分けが付かないので使わない (中へ入れる)
/// `free` が false（名前順）なら、行の間には置けないので、線も出さない
fn folder_gap(ui: &egui::Ui, r: &egui::Response, p: &lemonteavideo_core::Project, id: &str, shows_inside: bool, indent: f32, free: bool) -> Option<FolderDrop> {
    let d = r.dnd_hover_payload::<FolderDrag>().filter(|_| free)?;
    // 自分と、自分の中のフォルダの隣へは動かせない
    if p.folder_within(id, &d.id) {
        return None;
    }
    let y = ui.input(|i| i.pointer.interact_pos())?.y;
    let edge = r.rect.height() * 0.3;
    let after = if y < r.rect.top() + edge {
        false
    } else if y > r.rect.bottom() - edge && !shows_inside {
        true
    } else {
        return None;
    };
    drop_line(ui, r.rect.left() + indent, r.rect.right(), if after { r.rect.bottom() } else { r.rect.top() });
    Some(FolderDrop { id: d.id.clone(), parent: p.folder(id).and_then(|f| f.parent.clone()), beside: Some((id.to_string(), after)) })
}

/// 落とす所の線
fn drop_line(ui: &egui::Ui, x0: f32, x1: f32, y: f32) {
    ui.painter().line_segment([egui::pos2(x0, y), egui::pos2(x1, y)], egui::Stroke::new(3.0, Pal::of(ui).accent()));
}

/// フォルダを `d` の所へ動かすコマンド (もうそこにあれば空)
fn folder_cmds(p: &lemonteavideo_core::Project, d: &FolderDrop) -> Vec<lemonteavideo_core::command::Command> {
    use lemonteavideo_core::command::Command;
    let Some(f) = p.folder(&d.id) else { return vec![] };
    let mates: Vec<String> = p.folders.iter().filter(|f| f.parent == d.parent).map(|f| f.id.clone()).collect();
    let ids = vec![d.id.clone()];
    let before = d.beside.as_ref().and_then(|(t, after)| before_of(&mates, &ids, t, *after));
    let mut c = vec![];
    if f.parent != d.parent {
        c.push(Command::MoveToFolder { media_ids: vec![], folder_ids: ids.clone(), folder: d.parent.clone() });
    } else {
        // 今の次のフォルダの前へ = 動かない
        let next = mates.iter().position(|m| *m == d.id).and_then(|i| mates.get(i + 1));
        if next == before.as_ref() || before.as_ref() == Some(&d.id) {
            return vec![];
        }
    }
    c.push(Command::ReorderFolders { folder_ids: ids, before });
    c
}

/// `target` の前 (`after` なら後ろ) に入れるときの、`before` (この前に入れるもの。None は最後)。`order` は今の並び
fn before_of(order: &[String], ids: &[String], target: &str, after: bool) -> Option<String> {
    if !after {
        return Some(target.to_string());
    }
    let i = order.iter().position(|x| x == target)?;
    order[i + 1..].iter().find(|x| !ids.contains(x)).cloned()
}

/// タイルに分かれた素材の表示（「2x2 タイル (16384x12288)」）。ファイルを開いて調べるので裏で行い、出来るまでは None。
/// タイルでなければ None。1 枚が NVDEC などの上限に近い大きなもの（長い辺が 4096 より大きいもの）と、手で並びを指定したものだけ調べる
pub fn tile_label(ctx: &egui::Context, m: &lemonteavideo_core::Media) -> Option<String> {
    type Key = (String, Option<lemonteavideo_core::source::TileGrid>);
    /// 調べた結果（調べている間は None）
    static FOUND: std::sync::Mutex<Option<HashMap<Key, Option<Option<String>>>>> = std::sync::Mutex::new(None);
    let v = m.info.as_ref()?.video.as_ref()?;
    let fx = m.source_fx();
    let grid = fx.and_then(|f| f.tiles);
    if v.still || fx.is_some_and(|f| f.video_stream.is_some()) || (grid.is_none() && v.width.max(v.height) <= 4096) {
        return None;
    }
    let key = (m.path.clone(), grid);
    let mut found = FOUND.lock().unwrap();
    let found = found.get_or_insert_with(HashMap::new);
    if let Some(l) = found.get(&key) {
        return l.clone().flatten();
    }
    found.insert(key.clone(), None);
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let l = lemonteavideo_media::tiles::source_layout_as(std::path::Path::new(&key.0), key.1).map(|l| l.label());
        if let Some(f) = FOUND.lock().unwrap().as_mut() {
            f.insert(key, Some(l));
        }
        ctx.request_repaint();
    });
    None
}

/// フォルダの行の高さ
const FOLDER_H: f32 = 26.0;
/// 入れ子 1 段の字下げ
const INDENT: f32 = 16.0;

/// 素材の一覧の並び（フォルダを開いた状態に合わせて）
enum Item {
    Folder { id: String, name: String, depth: usize, count: usize },
    Media { index: usize, depth: usize },
}

/// フォルダ `parent`（None は一番上）の中身を、フォルダ → 素材の順に並べる（閉じたフォルダの中は出さない）
fn list_items(p: &lemonteavideo_core::Project, collapsed: &std::collections::HashSet<String>, sort: Sort, parent: Option<&str>, depth: usize, out: &mut Vec<Item>) {
    if depth > 32 {
        return;
    }
    // 親が見つからないフォルダ・素材は一番上に
    fn at<'a>(p: &lemonteavideo_core::Project, f: Option<&'a String>) -> Option<&'a str> {
        match f {
            Some(f) if p.folder(f).is_some() => Some(f.as_str()),
            _ => None,
        }
    }
    let mut folders: Vec<_> = p.folders.iter().filter(|f| at(p, f.parent.as_ref()) == parent && Some(f.id.as_str()) != parent).collect();
    // フォルダに長さ・種類はないので、名前で並べるときだけ
    if sort.key == SortKey::Name {
        sort.apply(&mut folders, |f| f.name.clone(), |_| 0.0, |_| 0);
    }
    for f in folders {
        let count = p.media.iter().filter(|m| m.folder.as_deref().is_some_and(|mf| p.folder_within(mf, &f.id))).count();
        out.push(Item::Folder { id: f.id.clone(), name: f.name.clone(), depth, count });
        if !collapsed.contains(&f.id) {
            list_items(p, collapsed, sort, Some(&f.id), depth + 1, out);
        }
    }
    let mut media: Vec<usize> = p.media.iter().enumerate().filter(|(_, m)| at(p, m.folder.as_ref()) == parent).map(|(i, _)| i).collect();
    let video = |i: usize| p.media[i].info.as_ref().and_then(|x| x.video.as_ref());
    sort.apply(
        &mut media,
        |&i| media_name(p, &p.media[i].id),
        |&i| p.media[i].info.as_ref().filter(|_| !video(i).is_some_and(|v| v.still)).map_or(0.0, |x| x.duration.as_f64()),
        |&i| video(i).map_or(2, |v| v.still as u8),
    );
    out.extend(media.into_iter().map(|index| Item::Media { index, depth }));
}

/// ドロップされた物を受け取る (離したフレームで、`P` の型の物を運んでいるときだけ取り出す)。
/// egui の `Response::dnd_release_payload` は型を確かめる前に運んでいる物を取り出し、型が違えば捨ててしまう。
/// 1 つの領域で何種類も受けると、先に呼んだ方が別の型の物を消し、後の方には何も届かない
/// (タイムラインで素材を先に受けていたので、エフェクトの一覧からのドロップが置かれなかった)。そのため型を確かめてから取り出す
pub fn dnd_release<P: std::any::Any + Send + Sync>(r: &egui::Response) -> Option<std::sync::Arc<P>> {
    if egui::DragAndDrop::has_payload_of_type::<P>(&r.ctx) { r.dnd_release_payload::<P>() } else { None }
}

/// ドラッグ中なら中身を渡し、ポインターの横に名前を表示する
fn drag_source(ui: &egui::Ui, r: &egui::Response, payload: MediaDrag) {
    let r = r.interact(egui::Sense::drag());
    if r.dragged() {
        let label = payload.label.clone();
        r.dnd_set_drag_payload(payload);
        ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        if let Some(p) = ui.ctx().pointer_hover_pos() {
            drag_label(ui.ctx(), p, &label);
        }
    }
}

/// ドラッグしている素材の名前の札（ポインターの右下）。ファイルをウィンドウへ直接ドラッグしているときもタイムラインが同じ札を出す
pub fn drag_label(ctx: &egui::Context, p: egui::Pos2, label: &str) {
    let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("media-drag")));
    let galley = painter.layout_no_wrap(label.to_string(), egui::FontId::proportional(13.0), egui::Color32::WHITE);
    let rect = egui::Rect::from_min_size(p + egui::vec2(14.0, 10.0), galley.size() + egui::vec2(10.0, 6.0));
    painter.rect_filled(rect, 4.0, egui::Color32::from_rgba_unmultiplied(40, 80, 140, 220));
    painter.galley(rect.min + egui::vec2(5.0, 3.0), galley, egui::Color32::WHITE);
}

/// サムネイルを作る仕事: (素材 ID, 絵の鍵, ファイル, 場面の目安の秒)
type ThumbJob = (String, String, PathBuf, f64);

/// 素材の縮小画像（サムネイル）。別のスレッドで 1 つずつ作る
#[derive(Default)]
struct Thumbs {
    /// 素材 ID → (今の絵の鍵, 絵)。鍵が変わったら作り直す間は前の絵のまま
    map: HashMap<String, (String, Option<egui::TextureHandle>)>,
    jobs: Option<Sender<ThumbJob>>,
    done: Option<Receiver<(String, String, Option<(u32, u32, Vec<u8>)>)>>,
}

impl Thumbs {
    /// サムネイル（まだなら作り始めて None）
    fn get(&mut self, ctx: &egui::Context, p: &lemonteavideo_core::Project, media_id: &str) -> Option<egui::TextureHandle> {
        // できたものを受け取る
        if let Some(rx) = &self.done {
            while let Ok((id, key, img)) = rx.try_recv() {
                // 作っている間に処理が変わった・消えた素材のものは捨てる
                let Some(e) = self.map.get_mut(&id).filter(|e| e.0 == key) else { continue };
                e.1 = img.map(|(w, h, data)| ctx.load_texture(format!("thumb-{id}"), egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &data), egui::TextureOptions::LINEAR));
            }
        }
        if self.map.len() > p.media.len() {
            self.map.retain(|id, _| p.media(id).is_some());
        }
        let m = p.media(media_id)?;
        let info = m.info.as_ref()?;
        let v = info.video.as_ref()?;
        // プロキシがあればプロキシから（速い。今の映像の処理で作ったものだけ）。少し先の場面（冒頭の黒い画面を避ける）。
        // 透過付きの素材で、プロキシに透明の情報がないときは元素材から
        let path = m.proxy.as_ref().filter(|_| m.proxy_ready(|p| crate::file_check::exists(p)) || !crate::file_check::exists(&m.path)).map(|px| PathBuf::from(&px.path)).filter(|p| crate::file_check::exists(p)).unwrap_or_else(|| PathBuf::from(&m.path));
        // この素材の処理（インターレース解除・クロップなど）かファイルが変わったら作り直す。ファイルがない間は作らず、戻ったら作る
        let old = self.map.get(media_id);
        let Some(modified) = crate::file_check::modified(&path) else { return old.and_then(|e| e.1.clone()) };
        let file = path.to_string_lossy().into_owned();
        let key = format!("{file}\u{0}{}\u{0}{modified:?}", m.fx_signature().unwrap_or_default());
        if let Some((k, t)) = old
            && *k == key
        {
            return t.clone();
        }
        // 作り直す間は、同じファイルの前の絵を出しておく
        let keep = old.filter(|(k, _)| k.split('\u{0}').next() == Some(&file)).and_then(|(_, t)| t.clone());
        // 候補の場面: t, 3t, 5t, 8t（長さの 1 / 10 まで）
        let t = if v.still { 0.0 } else { (info.duration.as_f64() * 0.1).min(60.0) / 8.0 * 1.0 + 0.001 };
        if self.jobs.is_none() {
            let (jtx, jrx) = channel::<ThumbJob>();
            let (dtx, drx) = channel();
            let ctx2 = ctx.clone();
            std::thread::spawn(move || {
                // 素材の一覧のサムネイルは裏の仕事（載せ分けをするときだけ）
                lemonteavideo_media::cpu::place_thread(lemonteavideo_media::cpu::Work::Background);
                let mut waiting: std::collections::VecDeque<ThumbJob> = Default::default();
                loop {
                    // 頼まれたものをためて、同じ素材は最後に頼まれたものだけを作る（クロップのドラッグなど）
                    if waiting.is_empty() {
                        let Ok(j) = jrx.recv() else { break };
                        waiting.push_back(j);
                    }
                    for j in jrx.try_iter() {
                        waiting.retain(|w| w.0 != j.0);
                        waiting.push_back(j);
                    }
                    let Some((id, key, path, t)) = waiting.pop_front() else { continue };
                    // タイルの素材（16K・32K など）は時間がかかるので、ほかの素材を先に
                    let tiled = |p: &PathBuf| lemonteavideo_media::tiles::will_tile(p, None);
                    if tiled(&path) && waiting.iter().any(|w| !tiled(&w.2)) {
                        waiting.push_back((id, key, path, t));
                        continue;
                    }
                    // 暗い場面（開演前など）を避けるため、いくつかの場面から一番明るいものを使う
                    let img = (|| {
                        use lemonteavideo_media::video::{Matrix, VideoDecoder};
                        let points: Vec<f64> = if t > 0.0 { [1.0, 3.0, 5.0, 8.0].iter().map(|k| t * k).collect() } else { vec![0.0] };
                        // タイルの素材は、タイルを 1 枚ずつ読んでまとめて作る（全部のタイルを同時に開くと、プレビューとメモリ・CPU を取り合う）
                        let mut stills = VideoDecoder::tiled_stills(&path, 160, 90, Matrix::Bt709, &points);
                        let mut dec = if stills.is_none() { Some(VideoDecoder::open(&path, 160, 90).ok()?) } else { None };
                        // 色はファイルのメタデータのとおりに
                        dec.iter_mut().for_each(VideoDecoder::use_own_matrix);
                        let mut best: Option<(f32, (u32, u32, Vec<u8>))> = None;
                        for (i, at) in points.into_iter().enumerate() {
                            let f = match (&mut stills, &mut dec) {
                                (Some(s), _) => s[i].take(),
                                (None, Some(d)) => {
                                    if at > 0.0 && d.seek(at).is_err() {
                                        continue;
                                    }
                                    d.next_frame().ok().flatten()
                                }
                                _ => None,
                            };
                            let Some(f) = f else { continue };
                            // 透明な所は明るさに数えない（何も写っていない場面を選ばない）
                            let luma = f.data.chunks_exact(4).map(|p| (p[0] as f32 * 0.2 + p[1] as f32 * 0.7 + p[2] as f32 * 0.1) * p[3] as f32 / 255.0).sum::<f32>() / (f.data.len() / 4).max(1) as f32;
                            if best.as_ref().is_none_or(|b| luma > b.0) {
                                best = Some((luma, (f.width, f.height, f.data)));
                            }
                            if luma > 60.0 {
                                break;
                            }
                        }
                        best.map(|b| b.1)
                    })();
                    let _ = dtx.send((id, key, img));
                    ctx2.request_repaint();
                }
            });
            self.jobs = Some(jtx);
            self.done = Some(drx);
        }
        self.map.insert(media_id.to_string(), (key.clone(), keep.clone()));
        if let Some(j) = &self.jobs {
            let _ = j.send((media_id.to_string(), key, path, t));
        }
        keep
    }
}

/// ドラッグの枠での範囲選択
struct Marquee {
    /// 押した位置（一覧の中身の左上からの位置。スクロールしてもずれない）
    start: egui::Vec2,
    /// 枠で選ぶ前から選んでいたもの（Ctrl・Shift を押して始めたとき。枠の中のものを足す）
    base: Vec<String>,
}

#[derive(Default)]
pub struct MediaUi {
    /// 選択中の項目（素材 ID・グループ・タイムライン）。Ctrl で追加・解除、Shift で範囲、ドラッグの枠で範囲
    selected: Vec<String>,
    /// Shift で範囲を選ぶときの起点
    anchor: Option<String>,
    /// ドラッグの枠で範囲を選んでいる間
    marquee: Option<Marquee>,
    /// 前のフレームの行の位置（自己テスト用）
    pub last_rects: Vec<(String, Rect)>,
    /// フォルダの行の位置 (自己テストのマウスの操作用)
    pub folder_rects: Vec<(String, Rect)>,
    /// 並べ方（タイムライン・グループ・素材。環境設定に覚えておく）
    pub sort: [Sort; 3],
    /// 前のフレームの一覧の見えている範囲（自己テスト用）
    pub last_view: Option<Rect>,
    /// 右クリックのメニューの「プロキシを作成」のボタンの位置（開いているときだけ。自己テスト用）
    pub last_proxy_button: Option<Rect>,
    /// 名前を変更中のタイムライン・グループ・フォルダ（ID, 入力中の名前）
    renaming: Option<(String, String)>,
    /// 名前の入力欄に次のフレームでフォーカスを移す（始めた最初の 1 回だけ）
    rename_focus: bool,
    /// 閉じているフォルダ
    collapsed: std::collections::HashSet<String>,
    /// 最後にクリックしたのが素材パネルの中（Delete キーで選んだ素材を削除する）
    pub active: bool,
    thumbs: Thumbs,
    /// アニメーションの小さな絵
    pictures: crate::animation_ui::Pictures,
}

pub enum MediaAction {
    None,
    /// プロキシを作る（None ならプロキシのない動画すべて）
    MakeProxies(Option<Vec<String>>),
    /// 今あるプロキシを作り直す
    RemakeProxies(Vec<String>),
    /// プロキシのファイルを選ぶ
    PickProxy(String),
    /// 素材に使うファイルを選び直す
    PickFile(String),
    /// 見つからない素材を、フォルダの中からまとめて探す
    FindInFolder(Vec<String>),
    /// 選んだ素材でマルチカメラのグループを作る（音声で同期）
    MakeMulticam(Vec<String>),
    /// 選んだ素材でグループを作る（前から並べる）
    MakeGroup(Vec<String>),
    /// 作曲プロジェクトの素材の、スライサーの映像のグループを作る（作り直す）
    SongFilm(String),
    /// VR の録画 1 本から、向きの違う何台ものカメラのマルチカメラを作る画面を開く
    VrCameras(String),
    /// 素材の VR の種類を決める（None はファイルのメタデータのとおり）
    SetVr(Vec<String>, Option<lemonteavideo_core::vr::Vr>),
    /// 素材の絵の向きを変える
    Turn(Vec<String>, crate::turn_ui::Act),
    /// 素材の映像の設定（インターレース解除・比率・クロップ）の画面を開く
    SourceFx(String),
    /// 書き出しの画面を開く (タイムラインの一覧の「書き出し」)
    Export,
    /// 新しいアニメーション・自作のトランジションを作って、作画の画面で開く
    NewAnimation(AnimationKind),
    /// SVG・アニメーションのファイルを選んで、取り込む
    ImportAnimation,
    /// アニメーションをファイルに保存する
    SaveAnimation(String),
}

const ROW_H: f32 = 46.0;
const THUMB: egui::Vec2 = egui::vec2(64.0, 36.0);

/// 行の左の余白の幅。ここは行に入れず、空いた所と同じく範囲選択のドラッグを受け取る
/// （素材が多くて一覧の下に空いた所がないときも、必ず枠で選べるように）
const GUTTER: f32 = 16.0;

/// 1 行の場所を取る（描く範囲と、受け取る操作）。左の余白は空ける。
/// 行と行の間の隙間は両側の行で受け取る（行を掴んだつもりで範囲選択にならないように）
fn alloc_row(ui: &mut egui::Ui, h: f32) -> (Rect, egui::Response) {
    let (id, mut rect) = ui.allocate_space(egui::vec2(ui.available_width(), h));
    rect.min.x = (rect.min.x + GUTTER).min(rect.max.x);
    let gap = ui.spacing().item_spacing.y / 2.0;
    (rect, ui.interact(rect.expand2(egui::vec2(0.0, gap)), id, Sense::click()))
}

/// 名前の変更の入力欄。`at`（名前を描く範囲。左上が文字の左上）に重ねて置き、行の大きさと文字の位置を変えない
fn name_edit(ui: &mut egui::Ui, at: Rect, size: f32, id: &str, text: &mut String) -> egui::Response {
    let m = egui::vec2(4.0, 2.0);
    // 親の `ui` の置く位置を進めないように、別の `ui` に置く
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_max(at.min - m, egui::pos2(at.max.x, at.min.y + size * 2.0))));
    child.add(
        egui::TextEdit::singleline(text)
            .id_salt(("rename", id))
            .font(FontId::proportional(size))
            .margin(egui::Margin::symmetric(m.x as i8, m.y as i8))
            .desired_width(f32::INFINITY),
    )
}

/// 一覧の 1 行: サムネイル（なければ記号）、名前、詳しい情報、右側の印。返すのは操作と、名前を描く範囲
fn row(ui: &mut egui::Ui, selected: bool, thumb: Option<&egui::TextureHandle>, icon: Icon, icon_col: Color32, title: &str, detail: &str, badges: &[(&str, Color32)]) -> (egui::Response, Rect) {
    let (rect, resp) = alloc_row(ui, ROW_H);
    let p = ui.painter_at(rect);
    let pal = Pal::of(ui);
    let bg = if selected {
        ui.visuals().selection.bg_fill
    } else if resp.hovered() {
        pal.gray(48)
    } else {
        Color32::TRANSPARENT
    };
    p.rect_filled(rect.shrink2(egui::vec2(0.0, 1.0)), 4.0, bg);
    let tr = Rect::from_min_size(rect.left_top() + egui::vec2(4.0, (ROW_H - THUMB.y) / 2.0), THUMB);
    p.rect_filled(tr, 3.0, pal.gray(22));
    match thumb {
        Some(t) => {
            // 縦横比を保って枠に収める
            let [tw, th] = t.resolution();
            let k = (THUMB.x / tw as f32).min(THUMB.y / th as f32);
            let r = Rect::from_center_size(tr.center(), egui::vec2(tw as f32 * k, th as f32 * k));
            p.image(t.id(), r, Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE);
        }
        None => {
            icons::paint_at(&p, tr.center(), 18.0, icon, pal.fg(icon_col));
        }
    }
    let x = tr.right() + 8.0;
    let text_col = if selected { pal.pick(Color32::WHITE, ui.visuals().selection.stroke.color) } else { pal.gray(230) };
    // 印（右寄せ）
    let mut bx = rect.right() - 4.0;
    for (b, col) in badges.iter().rev() {
        let g = p.layout_no_wrap(b.to_string(), FontId::proportional(11.0), Color32::BLACK);
        let br = Rect::from_min_size(egui::pos2(bx - g.size().x - 8.0, rect.top() + 6.0), g.size() + egui::vec2(8.0, 2.0));
        p.rect_filled(br, 3.0, *col);
        p.galley(br.min + egui::vec2(4.0, 1.0), g, Color32::BLACK);
        bx = br.left() - 4.0;
    }
    let title_clip = Rect::from_min_max(egui::pos2(x, rect.top()), egui::pos2(bx - 2.0, rect.bottom()));
    p.with_clip_rect(title_clip).text(egui::pos2(x, rect.top() + 6.0), egui::Align2::LEFT_TOP, title, FontId::proportional(14.0), text_col);
    p.with_clip_rect(Rect::from_min_max(egui::pos2(x, rect.top()), egui::pos2(rect.right() - 4.0, rect.bottom())))
        .text(egui::pos2(x, rect.top() + 26.0), egui::Align2::LEFT_TOP, detail, FontId::proportional(11.5), pal.text_weak());
    (resp, Rect::from_min_max(egui::pos2(x, rect.top() + 6.0), title_clip.max))
}

/// 区分の見出し
fn header(ui: &mut egui::Ui, title: &str, count: usize) {
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.label(RichText::new(title).strong().size(13.5));
        ui.label(RichText::new(format!("{count}")).small().weak());
    });
}

impl MediaUi {
    pub fn ui(&mut self, ui: &mut egui::Ui, doc: &mut Doc, msg: &mut Option<String>) -> MediaAction {
        // 押した場所で、素材パネルとほかの区画のどちらを操作しているかを決める
        if let Some(pos) = ui.input(|i| if i.pointer.any_pressed() { i.pointer.press_origin() } else { None }) {
            self.active = ui.max_rect().contains(pos);
        }
        let mut action = MediaAction::None;
        self.last_proxy_button = None;
        let p = doc.shared();
        let fps = doc.fps().as_f64();
        // どのタイムライン・グループにも置いている素材 (置いていないものに「未使用」の印)
        let used = p.used_media_ids();
        // 動画編集の「書き出す」で書き出し中のタイムライン・グループ・マルチカメラと素材 (「書き出し中」の印。編集できない)
        let exporting_media = doc.export_media();
        let exporting_color = Color32::from_rgb(240, 150, 80);
        let mut unused_pick: Option<Vec<String>> = None;
        let sel_media: Vec<String> = p.media.iter().filter(|m| self.selected.contains(&m.id)).map(|m| m.id.clone()).collect();
        let mut place = false;
        let mut open: Option<String> = None;
        let mut cmd: Option<lemonteavideo_core::command::Command> = None;
        let mut make_timeline: Option<String> = None;
        // 選んだ素材を入れる新しいフォルダを作る
        let mut new_folder_with: Option<Vec<String>> = None;
        let ctx = ui.ctx().clone();
        // 素材の並び（フォルダの開き具合に合わせて）
        let mut items = Vec::new();
        let sort = self.sort;
        list_items(&p, &self.collapsed, sort[2], None, 0, &mut items);
        let sorted_seqs = |timelines: bool| {
            let mut v: Vec<&lemonteavideo_core::Sequence> = p.sequences.iter().filter(|s| s.kind.is_group() != timelines).collect();
            sort[!timelines as usize].apply(&mut v, |s| s.name.clone(), |s| p.sequence_duration(s).as_f64(), |s| (s.kind != SequenceKind::Multicam) as u8);
            v
        };
        // 手動の並び替え: (動かすもの, どの行の, 後ろか)
        let mut reorder: Option<(Vec<String>, String, bool)> = None;
        // 一覧の並び（タイムライン → グループ → 素材）。Shift・ドラッグの枠での範囲選択に使う
        let all_order: Vec<String> = sorted_seqs(true)
            .into_iter()
            .chain(sorted_seqs(false))
            .map(|s| s.id.clone())
            .chain(p.animations.iter().map(|a| a.id.clone()))
            .chain(items.iter().filter_map(|it| match it {
                Item::Media { index, .. } => Some(p.media[*index].id.clone()),
                _ => None,
            }))
            .collect();
        // フォルダへの移動（素材とフォルダ, 行き先）
        let mut move_to: Option<(Vec<String>, Vec<String>, Option<String>)> = None;
        // フォルダの並べ替え。名前順のときは、並びを変えても見た目が変わらないので使わない
        let mut folder_to: Option<FolderDrop> = None;
        let mut folder_step: Option<FolderDrop> = None;
        self.folder_rects.clear();
        let folders_free = sort[2].key != SortKey::Name;
        // フォルダの中ごとの、最初の素材の行の上の端 (フォルダはどれもその上に並ぶ)
        let mut folders_end: HashMap<Option<String>, f32> = HashMap::new();
        // 行の位置（ドラッグの枠に掛かる行を探す）
        let mut rects: Vec<(String, Rect)> = Vec::new();
        // 行の左の余白（フォルダの中の行は字下げの分も。乗せたときに色を付ける）
        let mut gutter: Vec<Rect> = Vec::new();
        let mods = ui.input(|i| i.modifiers);
        // 一覧の中身の左上（スクロールに合わせて動く）と、見えている範囲・空いた所の操作
        let mut origin = egui::Pos2::ZERO;
        let mut view = Rect::NOTHING;
        let mut bg: Option<egui::Response> = None;
        let marquee_on = self.marquee.is_some();
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            // 空いた所（行・見出しのない所）のクリック・ドラッグを受け取る。行より下に敷くので、行の上では行が受け取る
            let sc = ui.scope_builder(egui::UiBuilder::new().sense(Sense::click_and_drag()), |ui| {
            origin = ui.max_rect().min;
            view = ui.clip_rect();
            // ---- タイムライン・グループ ----
            for (title, timelines) in [(tr!("タイムライン"), true), (tr!("グループ"), false)] {
                let list = sorted_seqs(timelines);
                let si = !timelines as usize;
                ui.horizontal(|ui| {
                    header(ui, title, list.len());
                    if timelines && ui.small_button(tr!("+ 新規")).on_hover_text(tr!("新しいタイムラインを作って開く (今のタイムラインと同じ設定)")).clicked() {
                        if let Err(e) = doc.new_sequence() {
                            *msg = Some(e);
                        }
                    }
                    if timelines && ui.small_button(tr!("書き出し")).on_hover_text(tr!("書き出しの画面を開く (編集中のタイムライン。画面の上でほかのタイムラインも選べます。Ctrl+E と同じ)")).clicked() {
                        action = MediaAction::Export;
                    }
                    if list.len() >= 2 {
                        sort_menu(ui, &mut self.sort[si], !timelines);
                    }
                });
                if !timelines && list.is_empty() {
                    ui.label(RichText::new(tr!("素材を選んで「グループ作成」、2 つ以上選んで「マルチカメラ作成」、またはタイムラインのクリップを右クリック「グループにまとめる」")).small().weak());
                }
                for sq in list {
                    let dur = fmt_tc(p.sequence_duration(sq).as_f64(), fps);
                    let current = sq.id == doc.seq_id;
                    let s = &sq.settings;
                    let (icon, col, detail) = match sq.kind {
                        SequenceKind::Multicam => (Icon::Multicam, Color32::from_rgb(120, 180, 255), tf!("マルチカメラ {} アングル ・ {dur}", sq.angle_tracks().count())),
                        SequenceKind::Group => (Icon::Group, Color32::from_rgb(220, 170, 80), tf!("グループ ・ {dur}")),
                        SequenceKind::Timeline => (Icon::Timeline, Color32::from_gray(200), tf!("{} {} ・ {dur}", crate::labels::resolution_label(s.width, s.height), crate::labels::fps_label(s.frame_rate))),
                    };
                    // グループは最初の映像素材のサムネイル
                    let thumb = if sq.kind.is_group() {
                        sq.angle_tracks().flat_map(|t| t.clips.iter()).find_map(|c| match &c.source {
                            ClipSource::Media { media_id, .. } => Some(media_id.clone()),
                            _ => None,
                        })
                    } else {
                        None
                    }
                    .and_then(|m| self.thumbs.get(&ctx, &p, &m));
                    let mut badges: Vec<(&str, Color32)> = if current && doc.drawing.is_none() { vec![(tr!("編集中"), Color32::from_rgb(120, 200, 255))] } else { vec![] };
                    if doc.export_lock.contains(&sq.id) {
                        badges.push((tr!("書き出し中"), exporting_color));
                    }
                    // 名前の変更中も行はそのまま描き、名前の所だけを入力欄にする（一覧がずれないように）
                    let editing = self.renaming.as_ref().is_some_and(|r| r.0 == sq.id);
                    let (r, title) = row(ui, self.selected.contains(&sq.id), thumb.as_ref(), icon, col, if editing { "" } else { &sq.name }, &detail, &badges);
                    rects.push((sq.id.clone(), r.rect));
                    gutter.push(Rect::from_x_y_ranges(origin.x..=r.rect.left(), r.rect.y_range()));
                    if let Some((rid, text)) = self.renaming.as_mut().filter(|_| editing) {
                        let e = name_edit(ui, title, 14.0, rid, text);
                        match rename_done(ui, &e, &mut self.rename_focus) {
                            Some(true) if !text.trim().is_empty() && text.trim() != sq.name => {
                                cmd = Some(lemonteavideo_core::command::Command::RenameTimeline { timeline_id: rid.clone(), name: text.trim().to_string() });
                                self.renaming = None;
                            }
                            Some(_) => self.renaming = None,
                            None => {}
                        }
                        continue;
                    }
                    let r = r.on_hover_text(match sq.kind {
                        SequenceKind::Multicam => tr!("ダブルクリックで中を開く (アングルごとのトラックで同期を直せる)。タイムラインへドラッグでマルチカメラとして置く"),
                        SequenceKind::Group => tr!("ダブルクリックで中を開く。タイムラインへドラッグで 1 つのクリップとして置く"),
                        SequenceKind::Timeline => tr!("ダブルクリックで開く。別のタイムラインへドラッグすると、まとめて 1 つのクリップとして置ける"),
                    });
                    if r.clicked() {
                        self.click(&sq.id, &all_order, mods);
                    }
                    if r.double_clicked() {
                        self.select(Some(sq.id.clone()));
                        open = Some(sq.id.clone());
                    }
                    self.modifier_marquee(ui, &r, mods, origin);
                    if !current && self.marquee.is_none() {
                        self.drag_row(ui, &r, &sq.id, &p, &all_order, &doc.seq_id);
                    } else if current && self.marquee.is_none() && sort[si].key == SortKey::Manual {
                        let dr = r.interact(Sense::drag());
                        if dr.dragged() {
                            dr.dnd_set_drag_payload(RowDrag { id: sq.id.clone() });
                            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                        }
                    }
                    if sort[si].key == SortKey::Manual {
                        let same = |x: &str| p.sequence(x).is_some_and(|s| s.kind.is_group() != timelines);
                        reorder = reorder_target(ui, &r, &sq.id, same).or(reorder.take());
                    }
                    r.context_menu(|ui| {
                        if ui.add_enabled(!current, egui::Button::new(if sq.kind.is_group() { tr!("中を開く") } else { tr!("開く") })).clicked() {
                            open = Some(sq.id.clone());
                            ui.close();
                        }
                        if ui.add_enabled(!current, egui::Button::new(tr!("再生位置に配置"))).clicked() {
                            self.select(Some(sq.id.clone()));
                            place = true;
                            ui.close();
                        }
                        if sq.kind == SequenceKind::Multicam && ui.button(tr!("このマルチカメラで新しいタイムラインを作る")).clicked() {
                            make_timeline = Some(sq.id.clone());
                            ui.close();
                        }
                        ui.separator();
                        if ui.button(tr!("名前を変更")).clicked() {
                            self.start_rename(sq.id.clone(), sq.name.clone());
                            ui.close();
                        }
                        if ui.button(tr!("複製")).clicked() {
                            cmd = Some(lemonteavideo_core::command::Command::DuplicateTimeline { timeline_id: sq.id.clone(), name: tf!("{} のコピー", sq.name) });
                            ui.close();
                        }
                        if timelines && ui.button(tr!("HTML に書き出す...")).on_hover_text(tr!("ブラウザーで見られるページのフォルダを作ります。文字とアニメーションは線と塗りのまま、ほかは動画と音にして入れます")).clicked() {
                            doc.open_html = Some(HtmlTarget::Timeline(sq.id.clone()));
                            ui.close();
                        }
                        if ui.add_enabled(p.sequences.len() > 1, egui::Button::new(tr!("削除"))).on_hover_text(tr!("タイムラインに置かれているものは削除できません。元に戻す (Ctrl+Z) で戻せます")).clicked() {
                            cmd = Some(lemonteavideo_core::command::Command::DeleteTimeline { timeline_id: sq.id.clone() });
                            ui.close();
                        }
                    });
                }
            }

            // ---- アニメーション（編集拡張。もうあるものは、いつでも出す）----
            let extended = doc.seq().settings.edit_extended;
            if extended || !p.animations.is_empty() {
                let mut placed: std::collections::HashSet<&str> = Default::default();
                for c in p.sequences.iter().flat_map(|s| &s.tracks).flat_map(|t| &t.clips) {
                    if let ClipSource::Animation { animation_id, .. } = &c.source {
                        placed.insert(animation_id);
                    }
                    placed.extend([c.transition_in, c.transition_out].into_iter().flatten().filter_map(|t| t.kind.own()));
                    placed.extend(c.effects.iter().flat_map(|e| e.own).flatten().map(|n| n.as_str()));
                }
                ui.horizontal_wrapped(|ui| {
                    header(ui, tr!("アニメーション"), p.animations.len());
                    if extended && ui.small_button(tr!("+ 新規")).on_hover_text(tr!("新しいアニメーションを作って、描き始める")).clicked() {
                        action = MediaAction::NewAnimation(AnimationKind::Animation);
                    }
                    if extended && ui.small_button(tr!("+ トランジション")).on_hover_text(tr!("新しいトランジションを作って、描き始める (丸い窓が開くひな形から)")).clicked() {
                        action = MediaAction::NewAnimation(AnimationKind::Transition);
                    }
                    if extended && ui.small_button(tr!("+ 文字の出し方")).on_hover_text(tr!("新しい文字の出し方を作って、描き始める (字がはずんで現れるひな形から)")).clicked() {
                        action = MediaAction::NewAnimation(AnimationKind::TextIn);
                    }
                    if extended && ui.small_button(tr!("+ ファイル")).on_hover_text(tr!("SVG の絵 (線と塗りのまま。大きくしても粗くならない) か、保存したアニメーションを取り込む")).clicked() {
                        action = MediaAction::ImportAnimation;
                    }
                });
                if p.animations.is_empty() {
                    ui.label(RichText::new(tr!("線と塗りの絵を動かすアニメーション。自分で描くほか、SVG の絵を取り込んだり、AI に頼んで作ったりできます")).small().weak());
                }
                for a in &p.animations {
                    let editing = self.renaming.as_ref().is_some_and(|r| r.0 == a.id);
                    let thumb = self.pictures.get(&ctx, &p, a, crate::animation_ui::cover(a));
                    let mut badges: Vec<(&str, Color32)> = if placed.contains(a.id.as_str()) { vec![] } else { vec![(tr!("未使用"), Color32::from_gray(150))] };
                    if doc.drawing.as_ref() == Some(&a.id) {
                        badges.insert(0, (tr!("編集中"), Color32::from_rgb(120, 200, 255)));
                    }
                    // 自作のトランジション・文字の出し方（クリップとしては置かない）
                    let own = crate::own_tr::Sort::of(a.kind).map(|s| crate::fx_ui::own_fx(s, lemonteavideo_core::name::Name::new(&a.id)));
                    let switch = own.is_some();
                    let (r, title) = row(ui, self.selected.contains(&a.id), thumb.as_ref(), Icon::Animation, Color32::from_rgb(230, 130, 165), if editing { "" } else { &a.name }, &crate::animation_ui::detail(a), &badges);
                    rects.push((a.id.clone(), r.rect));
                    gutter.push(Rect::from_x_y_ranges(origin.x..=r.rect.left(), r.rect.y_range()));
                    if let Some((rid, text)) = self.renaming.as_mut().filter(|_| editing) {
                        let e = name_edit(ui, title, 14.0, rid, text);
                        match rename_done(ui, &e, &mut self.rename_focus) {
                            Some(true) if !text.trim().is_empty() && text.trim() != a.name => {
                                cmd = Some(rename_animation(rid, text.trim()));
                                self.renaming = None;
                            }
                            Some(_) => self.renaming = None,
                            None => {}
                        }
                        continue;
                    }
                    // タイムラインがいくつもあるときは、同期している相手も
                    let with = a.follows().filter(|_| p.sequences.iter().filter(|s| s.kind == SequenceKind::Timeline).count() > 1).and_then(|t| p.sequence(t)).map(|s| "\n".to_string() + &tf!("「{}」の設定と同期しています", s.name));
                    let r = r.on_hover_text(if a.kind.is_text() { tr!("ダブルクリックで開いて描く。タイムラインの文字のクリップへドラッグで付ける") } else if switch { tr!("ダブルクリックで開いて描く。タイムラインのクリップの切れ目へドラッグで付ける") } else { tr!("ダブルクリックで開いて描く。タイムラインへドラッグで置く") }.to_string() + with.as_deref().unwrap_or(""));
                    if r.clicked() {
                        self.click(&a.id, &all_order, mods);
                    }
                    if r.double_clicked() {
                        doc.open_animation = Some((a.id.clone(), None));
                    }
                    self.modifier_marquee(ui, &r, mods, origin);
                    if let Some(fx) = own.filter(|_| self.marquee.is_none()) {
                        crate::fx_ui::drag(ui, &r.interact(Sense::drag()), fx);
                    } else if self.marquee.is_none() {
                        self.drag_row(ui, &r, &a.id, &p, &all_order, &doc.seq_id);
                    }
                    r.context_menu(|ui| {
                        if ui.button(tr!("開いて描く")).clicked() {
                            doc.open_animation = Some((a.id.clone(), None));
                            ui.close();
                        }
                        if !switch && ui.button(tr!("再生位置に配置")).clicked() {
                            self.select(Some(a.id.clone()));
                            place = true;
                            ui.close();
                        }
                        ui.separator();
                        if ui.button(tr!("名前を変更")).clicked() {
                            self.start_rename(a.id.clone(), a.name.clone());
                            ui.close();
                        }
                        if ui.button(tr!("複製")).clicked() {
                            cmd = Some(lemonteavideo_core::command::Command::DuplicateAnimation { animation_id: a.id.clone(), name: tf!("{} のコピー", a.name) });
                            ui.close();
                        }
                        if a.kind.is_plain() {
                            cmd = crate::animation_ui::sync_menu(ui, &p, a, &doc.seq_id).or(cmd.take());
                        }
                        if ui.button(tr!("ファイルに保存…")).on_hover_text(tr!("1 つのファイルにします。ほかのプロジェクトやほかの人が、「+ ファイル」で取り込めます")).clicked() {
                            action = MediaAction::SaveAnimation(a.id.clone());
                            ui.close();
                        }
                        if !switch && ui.button(tr!("HTML に書き出す...")).on_hover_text(tr!("ブラウザーで見られるページのフォルダを作ります。線と塗りは、見る人の画面の解像度で描くので、大きくしても粗くなりません")).clicked() {
                            doc.open_html = Some(HtmlTarget::Animation(a.id.clone()));
                            ui.close();
                        }
                        if ui.button(tr!("削除")).on_hover_text(tr!("タイムラインに置かれているものは削除できません。元に戻す (Ctrl+Z) で戻せます")).clicked() {
                            cmd = Some(lemonteavideo_core::command::Command::RemoveAnimation { animation_id: a.id.clone() });
                            ui.close();
                        }
                    });
                }
            }

            // ---- 素材 ----
            let head = ui.horizontal(|ui| {
                header(ui, tr!("素材"), p.media.len());
                if ui.small_button(tr!("+ フォルダ")).on_hover_text(tr!("素材を分けるフォルダを作る (プロジェクトの中だけの分類。素材をドラッグで入れる)")).clicked() {
                    cmd = Some(lemonteavideo_core::command::Command::AddFolder { name: next_folder_name(&p), parent: None });
                }
                if p.media.len() >= 2 {
                    sort_menu(ui, &mut self.sort[2], true);
                }
                // 選んでいる素材の数 (見出しの右端。欄が狭くて、ボタンと重なるときは出さない)
                if !p.media.is_empty() {
                    let text = egui::WidgetText::from(RichText::new(tf!("{} 個の素材を選択中", sel_media.len())).small());
                    let text = text.into_galley(ui, Some(egui::TextWrapMode::Extend), f32::INFINITY, egui::TextStyle::Small);
                    if text.size().x <= ui.available_width() {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| ui.label(text));
                    } else {
                        // 見出しへのドロップの範囲を、右の端までにする
                        ui.allocate_space(egui::vec2(ui.available_width(), 0.0));
                    }
                }
            });
            // 見出しへのドロップ: フォルダの外 (一番上) へ出す
            drop_target(ui, &head.response, &self.selected, None, &mut move_to);
            // 素材の見出しの下: 選んでいる素材をグループ (1 つでも)・マルチカメラ (2 つ以上) にする。
            // 選んだ数で行が出たり消えたりすると一覧がずれる (ドラッグの枠で範囲を選んでいる途中に行が動く) ので、行は常に出しておく。
            // 行の空いた所のクリックで選択が外れないように (下に敷いた空いた所の操作に渡さないように)、行でクリックを受け取る
            if !p.media.is_empty() {
                let two = sel_media.len() >= 2;
                ui.scope_builder(egui::UiBuilder::new().sense(Sense::click_and_drag()), |ui| ui.horizontal_wrapped(|ui| {
                    if ui
                        .add_enabled(two, egui::Button::new(tr!("マルチカメラ作成")))
                        .on_hover_text(tr!("音声で自動同期して、マルチカメラのグループを作る (選んだ順の先頭が同期の基準)"))
                        .on_disabled_hover_text(tr!("素材を 2 つ以上選ぶと使えます (Ctrl で追加、Shift で範囲、左端の余白か空いた所からドラッグで枠の中を選ぶ)"))
                        .clicked()
                    {
                        action = MediaAction::MakeMulticam(self.ordered(&sel_media));
                    }
                    if ui
                        .add_enabled(!sel_media.is_empty(), egui::Button::new(tr!("グループ作成")))
                        .on_hover_text(tr!("選んだ素材を前から順に並べて、1 つのグループにまとめる\nアルファマット (名前の最後が .alpha の素材) を本体と一緒に選ぶと、トラックマットに設定して透明にする"))
                        .on_disabled_hover_text(tr!("素材を選ぶと使えます (1 つでも作れます)"))
                        .clicked()
                    {
                        action = MediaAction::MakeGroup(self.ordered(&sel_media));
                    }
                    // どのタイムライン・グループにも置いていない素材をまとめて選ぶ (整理・削除・収集の前の確かめに)
                    let unused: Vec<String> = all_order.iter().filter(|id| p.media(id).is_some() && !used.contains(*id)).cloned().collect();
                    let label = if unused.is_empty() { tr!("未使用を選ぶ").to_string() } else { tf!("未使用を選ぶ ({})", unused.len()) };
                    if ui
                        .add_enabled(!unused.is_empty(), egui::Button::new(label))
                        .on_hover_text(tr!("どのタイムライン・グループにも置いていない素材をまとめて選ぶ (Delete でプロジェクトから外せます。ファイルは消えません)"))
                        .on_disabled_hover_text(tr!("使っていない素材はありません"))
                        .clicked()
                    {
                        unused_pick = Some(unused);
                    }
                    // プロキシの作成のボタンは置かない (面積の節約。追加した動画は自動で作る (環境設定)。右クリックの「プロキシを作成」・「ファイル > プロキシをまとめて作成」で作れる)
                }));
            }
            if p.media.is_empty() {
                ui.label(RichText::new(tr!("動画・画像・音声をここ (ウィンドウ) へドロップするか、「ファイル > 素材を読み込む...」で追加")).weak());
            }
            let order: Vec<String> = all_order.clone();
            for item in &items {
                let (m, depth) = match item {
                    Item::Folder { id, name, depth, count } => {
                        let open_now = !self.collapsed.contains(id);
                        let editing = self.renaming.as_ref().is_some_and(|r| &r.0 == id);
                        let (r, title) = folder_row(ui, *depth, open_now, name, *count, editing);
                        gutter.push(Rect::from_x_y_ranges(origin.x..=r.rect.left(), r.rect.y_range()));
                        self.folder_rects.push((id.clone(), r.rect));
                        if let Some((rid, text)) = self.renaming.as_mut().filter(|_| editing) {
                            let e = name_edit(ui, title, 13.5, rid, text);
                            match rename_done(ui, &e, &mut self.rename_focus) {
                                Some(true) if !text.trim().is_empty() && text.trim() != name.as_str() => {
                                    cmd = Some(lemonteavideo_core::command::Command::RenameFolder { folder_id: rid.clone(), name: text.trim().to_string() });
                                    self.renaming = None;
                                }
                                Some(_) => self.renaming = None,
                                None => {}
                            }
                            continue;
                        }
                        let r = r.on_hover_text(tr!("クリックで開く・閉じる。素材やフォルダをここへドラッグすると中へ入れる。フォルダは、行の上か下の端へ落とすと、その前か後ろに並ぶ。右クリックで名前の変更・移動・削除"));
                        if r.clicked() {
                            if open_now {
                                self.collapsed.insert(id.clone());
                            } else {
                                self.collapsed.remove(id);
                            }
                        }
                        // フォルダのドラッグ（別のフォルダへ入れる・並べ替える）
                        let dr = r.interact(Sense::drag());
                        if dr.dragged() {
                            dr.dnd_set_drag_payload(FolderDrag { id: id.clone() });
                            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                        }
                        let shows_inside = open_now && (*count > 0 || p.folders.iter().any(|f| f.parent.as_ref() == Some(id)));
                        match folder_gap(ui, &r, &p, id, shows_inside, 6.0 + *depth as f32 * INDENT, folders_free) {
                            Some(d) => folder_to = Some(d),
                            None => drop_target(ui, &r, &self.selected, Some(id.clone()), &mut move_to),
                        }
                        r.context_menu(|ui| {
                            if folders_free {
                                // 同じ所に並んでいるフォルダの中で、1 つずつ動かす
                                let parent = p.folder(id).and_then(|f| f.parent.clone());
                                let mates: Vec<&String> = p.folders.iter().filter(|f| f.parent == parent).map(|f| &f.id).collect();
                                let at = mates.iter().position(|m| *m == id).unwrap_or(0);
                                for (label, to, after) in [(tr!("ひとつ上へ"), at.checked_sub(1), false), (tr!("ひとつ下へ"), Some(at + 1), true)] {
                                    let to = to.and_then(|i| mates.get(i));
                                    if ui.add_enabled(to.is_some(), egui::Button::new(label)).clicked() {
                                        folder_step = to.map(|t| FolderDrop { id: id.clone(), parent: parent.clone(), beside: Some((t.to_string(), after)) });
                                        ui.close();
                                    }
                                }
                                ui.separator();
                            }
                            if ui.button(tr!("名前を変更")).clicked() {
                                self.start_rename(id.clone(), name.clone());
                                ui.close();
                            }
                            if ui.button(tr!("この中に新しいフォルダ")).clicked() {
                                cmd = Some(lemonteavideo_core::command::Command::AddFolder { name: next_folder_name(&p), parent: Some(id.clone()) });
                                self.collapsed.remove(id);
                                ui.close();
                            }
                            if p.folder(id).is_some_and(|f| f.parent.is_some()) && ui.button(tr!("フォルダの外へ出す")).clicked() {
                                let up = p.folder(id).and_then(|f| f.parent.as_deref()).and_then(|pa| p.folder(pa)).and_then(|f| f.parent.clone());
                                move_to = Some((vec![], vec![id.clone()], up));
                                ui.close();
                            }
                            ui.separator();
                            if ui.button(tr!("フォルダを削除")).on_hover_text(tr!("中の素材とフォルダもいっしょにプロジェクトから削除する (ファイルは消しません)。タイムラインなどに置かれている素材が中にあれば削除できません。元に戻す (Ctrl+Z) で戻せます")).clicked() {
                                cmd = Some(lemonteavideo_core::command::Command::RemoveFolder { folder_id: id.clone(), contents: true });
                                ui.close();
                            }
                            if ui.button(tr!("フォルダだけ削除")).on_hover_text(tr!("中の素材とフォルダはひとつ上へ出す")).clicked() {
                                cmd = Some(lemonteavideo_core::command::Command::RemoveFolder { folder_id: id.clone(), contents: false });
                                ui.close();
                            }
                        });
                        continue;
                    }
                    Item::Media { index, depth } => (&p.media[*index], *depth),
                };
                let info = m.info.as_ref();
                let video = info.and_then(|i| i.video.as_ref());
                let still = video.is_some_and(|v| v.still);
                let (icon, col) = match video {
                    Some(_) if still => (Icon::Image, Color32::from_rgb(90, 190, 200)),
                    Some(_) => (Icon::Editor, Color32::from_rgb(110, 150, 230)),
                    None => (Icon::Audio, Color32::from_rgb(90, 200, 130)),
                };
                let mut detail: Vec<String> = Vec::new();
                if let Some(v) = video {
                    // 映像の処理（インターレース解除など）のあとの大きさ・フレームレート。インターレースの素材は、元の走査線の数で「480i」と呼ぶ
                    let o = m.video_out().unwrap_or_else(|| v.clone());
                    detail.push(if still { tf!("画像 {}x{}", o.width, o.height) } else { {
                        let size = if m.interlaced() { crate::labels::footage_label(v.width, v.height, true) } else { crate::labels::resolution_label(o.width, o.height) };
                        format!("{size} {}", crate::labels::fps_label(o.frame_rate))
                    } });
                    if m.vr_kind().is_vr() {
                        // 一覧の幅に入るように、立体の並びは省く（乗せたときの説明には全部を出す）
                        detail.push(format!("VR {}", if m.vr_kind().half() { tr!("180 度") } else { tr!("360 度") }));
                    }
                    if let Some(b) = crate::source_ui::badge(m) {
                        detail.push(b);
                    }
                } else {
                    detail.push(tr!("音声").into());
                }
                if let Some(i) = info.filter(|_| !still) {
                    detail.push(fmt_tc(i.duration.as_f64(), fps));
                    if i.audio.len() > 1 {
                        detail.push(tf!("音声 {} 本", i.audio.len()));
                    }
                }
                let exists = crate::file_check::exists(&m.path);
                let proxy_ok = m.proxy.as_ref().is_some_and(|px| crate::file_check::exists(&px.path));
                let mut badges: Vec<(&str, Color32)> = Vec::new();
                if !exists && proxy_ok {
                    badges.push((tr!("プロキシのみ"), Color32::from_rgb(240, 180, 70)));
                } else if !exists {
                    badges.push((tr!("見つかりません"), Color32::from_rgb(240, 110, 100)));
                }
                if m.proxy.is_some() && exists {
                    // 前の映像の処理で作ったプロキシ・透明の情報のないプロキシは使わない（灰色）
                    badges.push(("P", if m.proxy_ready(|p| crate::file_check::exists(p)) { Color32::from_rgb(120, 200, 140) } else { Color32::from_gray(120) }));
                }
                // どのタイムライン・グループにも置いていない素材
                let unused = !used.contains(&m.id);
                if unused {
                    badges.push((tr!("未使用"), Color32::from_gray(150)));
                }
                if exporting_media.contains(&m.id) {
                    badges.push((tr!("書き出し中"), exporting_color));
                }
                let thumb = self.thumbs.get(&ctx, &p, &m.id);
                let r = ui
                    .horizontal(|ui| {
                        ui.add_space(depth as f32 * INDENT);
                        row(ui, self.selected.contains(&m.id), thumb.as_ref(), icon, col, &media_name(&p, &m.id), &detail.join(tr!(" ・ ")), &badges).0
                    })
                    .inner;
                let lost = if exists { String::new() } else { format!("\n{}", tr!("元のファイルが見つかりません。移したとき・名前を変えたときは、右クリックから直せます")) };
                // 16K・32K の素材は、タイルに分かれているかも出す (乗せたときだけ調べる。ファイルごとに覚えている)
                let tiles = match r.hovered().then(|| tile_label(&ctx, m)).flatten() {
                    Some(l) => format!("\n{l}"),
                    None => String::new(),
                };
                let r = r.on_hover_text(tf!(
                    "{}{}\nダブルクリックで再生位置に置く。Ctrl で追加、Shift で範囲、左端の余白か空いた所からドラッグで枠の中を選べる (1 つ以上でグループ、2 つ以上でマルチカメラにできる)",
                    format!("{}{lost}", m.path),
                    video.map(|v| {
                        let size = if m.interlaced() { crate::labels::footage_detail(v.width, v.height, true) } else { format!("{}x{}", v.width, v.height) };
                        let vr = if m.vr_kind().is_vr() { format!("\nVR: {}", m.vr_kind().label()) } else { String::new() };
                        format!("\n{size} {} {}{vr}{tiles}", crate::labels::fps_label(v.frame_rate), v.pix_fmt)
                    }).unwrap_or_default()
                ));
                rects.push((m.id.clone(), r.rect));
                gutter.push(Rect::from_x_y_ranges(origin.x..=r.rect.left(), r.rect.y_range()));
                if r.clicked() {
                    self.click(&m.id, &all_order, mods);
                }
                self.modifier_marquee(ui, &r, mods, origin);
                if r.double_clicked() {
                    self.select(Some(m.id.clone()));
                    place = true;
                }
                let is_video = video.is_some() && !still;
                let multi = self.selected.len() >= 2 && self.selected.contains(&m.id);
                r.context_menu(|ui| {
                    // 見つからない素材があれば、場所を直すものを一番上に
                    let lost: Vec<String> = context_targets(&self.selected, &m.id, &order).into_iter().filter(|id| p.media(id).is_some_and(|x| !crate::file_check::exists(&x.path))).collect();
                    let pick_file = |ui: &mut egui::Ui| ui.button(tr!("ファイルを指定し直す...")).on_hover_text(tr!("この素材に使うファイルを選び直す (移した先のファイルなど)。タイムラインのクリップ・同期・文字起こしはそのまま")).clicked();
                    if !lost.is_empty() {
                        if !multi && pick_file(ui) {
                            action = MediaAction::PickFile(m.id.clone());
                            ui.close();
                        }
                        let label = if multi { tf!("見つからない {} 個をフォルダから探す...", lost.len()) } else { tr!("フォルダから探す...").to_string() };
                        if ui.button(label).on_hover_text(tr!("選んだフォルダの中 (下のフォルダも) を名前と中身で探して、見つかったものの場所をまとめて直す。名前が変わっていても、中身が同じなら見つかります")).clicked() {
                            action = MediaAction::FindInFolder(lost.clone());
                            ui.close();
                        }
                        ui.separator();
                    }
                    if multi {
                        let ids: Vec<String> = order.iter().filter(|x| self.selected.contains(x)).cloned().collect();
                        if ui.button(tf!("選んだ {} 個でマルチカメラを作る (音声で同期)", ids.len())).clicked() {
                            action = MediaAction::MakeMulticam(self.ordered(&ids));
                            ui.close();
                        }
                        if ui.button(tf!("選んだ {} 個でグループを作る", ids.len())).clicked() {
                            action = MediaAction::MakeGroup(self.ordered(&ids));
                            ui.close();
                        }
                        ui.separator();
                    } else {
                        if ui.button(tr!("この素材でグループを作る")).clicked() {
                            action = MediaAction::MakeGroup(vec![m.id.clone()]);
                            ui.close();
                        }
                        if is_video && ui.button(tr!("VR の録画からマルチカメラを作る...")).on_hover_text(tr!("VR の録画 (180 度・360 度) 1 本を、向きの違う何台ものカメラとして使います")).clicked() {
                            action = MediaAction::VrCameras(m.id.clone());
                            ui.close();
                        }
                        ui.separator();
                    }
                    // VR の種類: 選んでいる素材すべて (この素材を選んでいなければこれだけ) に
                    if video.is_some() {
                        if let Some(vr) = crate::vr_space::kind_menu(ui, m) {
                            action = MediaAction::SetVr(context_targets(&self.selected, &m.id, &order), vr);
                            ui.close();
                        }
                        if let Some(act) = crate::turn_ui::menu(ui) {
                            action = MediaAction::Turn(context_targets(&self.selected, &m.id, &order), act);
                            ui.close();
                        }
                    }
                    if is_video && ui.button(tr!("映像の設定 (インターレース・比率・クロップ)...")).on_hover_text(tr!("インターレース解除・フィールドをずらす・画素の縦横比・クロップ")).clicked() {
                        action = MediaAction::SourceFx(m.id.clone());
                        ui.close();
                    }
                    if let Some(px) = &m.proxy {
                        ui.label(RichText::new(tf!("プロキシ: {}", px.path)).small());
                    } else if is_video {
                        ui.label(RichText::new(tr!("プロキシなし")).small().weak());
                    }
                    // 選んでいる素材すべて (この素材を選んでいなければこれだけ) のうち、プロキシのない動画を作る
                    let targets: Vec<String> = context_targets(&self.selected, &m.id, &order)
                        .into_iter()
                        .filter(|id| p.media(id).is_some_and(crate::proxy_ui::needs_proxy))
                        .collect();
                    let many = self.selected.len() >= 2 && self.selected.contains(&m.id);
                    if many || is_video {
                        let label = if many { tf!("プロキシを作成 ({})", targets.len()) } else { tr!("プロキシを作成").to_string() };
                        let codec = lemonteavideo_media::proxy::CODEC;
                        let hover = if many {
                            tf!("選んでいる素材のうち、プロキシのない動画をまとめて作る (素材のフォルダの Proxies に {codec} で。解像度・音声は環境設定)")
                        } else {
                            tf!("素材のフォルダの Proxies に作る ({codec}。解像度・音声は環境設定)")
                        };
                        let b = ui.add_enabled(!targets.is_empty(), egui::Button::new(label)).on_hover_text(hover).on_disabled_hover_text(tr!("プロキシのない動画がありません"));
                        self.last_proxy_button = Some(b.rect);
                        if b.clicked() {
                            action = MediaAction::MakeProxies(Some(targets));
                            ui.close();
                        }
                    }
                    if is_video && ui.button(tr!("プロキシを選ぶ...")).on_hover_text(tr!("作成済みのプロキシのファイルを手動で指定する")).clicked() {
                        action = MediaAction::PickProxy(m.id.clone());
                        ui.close();
                    }
                    let have: Vec<String> = context_targets(&self.selected, &m.id, &order).into_iter().filter(|id| p.media(id).is_some_and(|m| m.proxy.is_some() && crate::file_check::exists(&m.path))).collect();
                    if !have.is_empty() && ui.button(tr!("プロキシを作り直す")).on_hover_text(tr!("同じ名前で録り直した・書き直した素材など、プロキシの中身が古いときに")).clicked() {
                        action = MediaAction::RemakeProxies(have);
                        ui.close();
                    }
                    if m.proxy.is_some() && ui.button(tr!("プロキシを外す")).on_hover_text(tr!("ファイルは消さない")).clicked() {
                        if let Err(e) = doc.apply(lemonteavideo_core::command::Command::SetProxy { media_id: m.id.clone(), proxy: None }) {
                            *msg = Some(e);
                        }
                        ui.close();
                    }
                    // 見つかっている素材でも、別のファイルに変えられる (前に選び間違えたときなど)
                    if lost.is_empty() && !multi {
                        ui.separator();
                        if pick_file(ui) {
                            action = MediaAction::PickFile(m.id.clone());
                            ui.close();
                        }
                    }
                    if !multi && lemonteavideo_plugin::song::original(m).is_some() {
                        let label = if p.song_film(&m.id).is_some() { tr!("スライサーの映像を、今の曲に合わせる") } else { tr!("スライサーの映像のグループを作る") };
                        if ui.button(label).on_hover_text(tr!("動画を切り分けて鳴らしたトラックの映像を、音符のとおりに並べたグループにします。グループを開くと、1 音ずつエフェクトなどを付けられます")).clicked() {
                            action = MediaAction::SongFilm(m.id.clone());
                            ui.close();
                        }
                    }
                    // フォルダへ移す（選んでいる素材すべて。この素材を選んでいなければこれだけ）
                    ui.separator();
                    let ids: Vec<String> = if self.selected.contains(&m.id) { p.media.iter().filter(|x| self.selected.contains(&x.id)).map(|x| x.id.clone()).collect() } else { vec![m.id.clone()] };
                    ui.menu_button(if ids.len() > 1 { tf!("{} 個をフォルダへ移す", ids.len()) } else { tr!("フォルダへ移す").to_string() }, |ui| {
                        if ui.button(tr!("新しいフォルダ...")).clicked() {
                            new_folder_with = Some(ids.clone());
                            ui.close();
                        }
                        if m.folder.is_some() && ui.button(tr!("フォルダの外 (一番上)")).clicked() {
                            move_to = Some((ids.clone(), vec![], None));
                            ui.close();
                        }
                        for f in &p.folders {
                            if ui.add_enabled(m.folder.as_ref() != Some(&f.id), egui::Button::new(folder_path(&p, &f.id))).clicked() {
                                move_to = Some((ids.clone(), vec![], Some(f.id.clone())));
                                ui.close();
                            }
                        }
                    });
                    ui.separator();
                    let label = if ids.len() > 1 { tf!("{} 個をプロジェクトから削除", ids.len()) } else { tr!("プロジェクトから削除").to_string() };
                    if ui.button(label).on_hover_text(tr!("ファイルは消しません。タイムラインなどに置かれている素材は削除できません。元に戻す (Ctrl+Z) で戻せます")).clicked() {
                        cmd = Some(lemonteavideo_core::command::Command::RemoveMedia { media_ids: ids.clone() });
                        self.selected.retain(|x| !ids.contains(x));
                        ui.close();
                    }
                });
                if self.marquee.is_some() {
                    continue;
                }
                self.drag_row(ui, &r, &m.id, &p, &all_order, &doc.seq_id);
                if sort[2].key == SortKey::Manual {
                    reorder = reorder_target(ui, &r, &m.id, |x| p.media(x).is_some()).or(reorder.take());
                }
                // フォルダを素材の行へ: 素材の入っている所の、フォルダの最後へ (フォルダは素材の上に並ぶので、線もそこに出す)
                let parent = m.folder.clone().filter(|f| p.folder(f).is_some());
                let end = *folders_end.entry(parent.clone()).or_insert(r.rect.top());
                if let Some(d) = r.dnd_hover_payload::<FolderDrag>().filter(|d| parent.as_ref().is_none_or(|f| !p.folder_within(f, &d.id))) {
                    drop_line(ui, r.rect.left() + 6.0 + depth as f32 * INDENT, r.rect.right(), end);
                    folder_to = Some(FolderDrop { id: d.id.clone(), parent, beside: None });
                }
            }
            // 一覧の下の空いた所へ: 一番上のフォルダの最後へ
            let last = ui.cursor().top();
            if let (Some(d), Some(at)) = (egui::DragAndDrop::payload::<FolderDrag>(ui.ctx()), ui.input(|i| i.pointer.interact_pos())) {
                if at.y > last && ui.clip_rect().contains(at) {
                    drop_line(ui, ui.max_rect().left() + GUTTER + 6.0, ui.max_rect().right(), folders_end.get(&None).copied().unwrap_or(last));
                    folder_to = Some(FolderDrop { id: d.id.clone(), parent: None, beside: None });
                }
            }
            // 一覧の下の空いた所も、見えている範囲の下端まで受け取る
            let rest = ui.clip_rect().bottom() - ui.cursor().top();
            if rest > 0.0 {
                ui.allocate_space(egui::vec2(ui.available_width(), rest));
            }
            });
            bg = Some(sc.response);
            // 枠で選んでいる間、ポインターが一覧の上・下へ出たらスクロールする
            if marquee_on {
                if let Some(py) = ui.input(|i| i.pointer.interact_pos()).map(|p| p.y) {
                    let v = ui.clip_rect();
                    let d = if py < v.top() { (v.top() - py).min(40.0) } else if py > v.bottom() { -(py - v.bottom()).min(40.0) } else { 0.0 };
                    if d != 0.0 {
                        ui.scroll_with_delta(egui::vec2(0.0, d * 0.5));
                        ui.ctx().request_repaint();
                    }
                }
            }
        });
        self.last_rects = rects.clone();
        self.last_view = Some(view);
        // 左の余白に乗せたら、範囲選択の場所だと分かるように十字のカーソルと薄い色を出す
        if let Some(b) = bg.as_ref().filter(|b| b.hovered() && self.marquee.is_none())
            && let Some(pos) = ui.input(|i| i.pointer.hover_pos())
            && gutter.iter().any(|g| g.contains(pos))
        {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
            let painter = ui.painter().with_clip_rect(view);
            for g in &gutter {
                painter.rect_filled(*g, 0.0, Pal::of(ui).accent_fill(40));
            }
            b.clone().on_hover_text_at_pointer(tr!("ここからドラッグで範囲選択"));
        }
        // 空いた所 (左の余白も): すぐにドラッグで枠を出して範囲を選ぶ。クリックで選択を外す
        if let Some(bg) = &bg {
            if bg.drag_started() && self.marquee.is_none() {
                if let Some(p0) = ui.input(|i| i.pointer.press_origin()) {
                    let base = if mods.command || mods.shift { self.selected.clone() } else { vec![] };
                    self.marquee = Some(Marquee { start: p0 - origin, base });
                }
            } else if bg.clicked() && !mods.command && !mods.shift {
                self.selected.clear();
            }
        }
        // ドラッグの枠: 枠に掛かる行を選ぶ（離したら終わり）
        if let Some(mq) = &self.marquee {
            if ui.input(|i| i.pointer.primary_down()) {
                ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
                if let Some(pos) = ui.input(|i| i.pointer.interact_pos()) {
                    let fr = Rect::from_two_pos(origin + mq.start, pos);
                    // 行は横いっぱいなので、縦に重なる行を選ぶ
                    let hit: Vec<&String> = rects.iter().filter(|(_, r)| r.top() <= fr.bottom() && r.bottom() >= fr.top()).map(|(id, _)| id).collect();
                    let mut sel = mq.base.clone();
                    for id in &all_order {
                        if hit.contains(&id) && !sel.contains(id) {
                            sel.push(id.clone());
                        }
                    }
                    if let Some(first) = all_order.iter().find(|id| hit.contains(id)) {
                        self.anchor = Some(first.clone());
                    }
                    self.selected = sel;
                    let painter = ui.painter().with_clip_rect(view);
                    let fr = fr.intersect(view);
                    painter.rect_filled(fr, 0.0, Pal::of(ui).accent_fill(60));
                    painter.rect_stroke(fr, 0.0, egui::Stroke::new(1.5, Pal::of(ui).accent()), egui::StrokeKind::Inside);
                }
            } else {
                self.marquee = None;
            }
        }
        if let Some(c) = cmd {
            if let Some(m) = doc.apply(c).map_or_else(Some, |_| crate::animation_ui::slowed(&p, &doc.editor.project)) {
                *msg = Some(m);
            }
        }
        if let Some((ids, target, after)) = reorder {
            use lemonteavideo_core::command::Command;
            let cmds = if let Some(t) = p.media(&target) {
                let order: Vec<String> = p.media.iter().map(|m| m.id.clone()).collect();
                let before = before_of(&order, &ids, &target, after);
                let mut c = vec![];
                // 別のフォルダの行の間へ落としたら、そのフォルダへ移す
                if ids.iter().any(|i| p.media(i).is_some_and(|m| m.folder != t.folder)) {
                    c.push(Command::MoveToFolder { media_ids: ids.clone(), folder_ids: vec![], folder: t.folder.clone() });
                }
                c.push(Command::ReorderMedia { media_ids: ids, before });
                c
            } else {
                let order: Vec<String> = p.sequences.iter().map(|s| s.id.clone()).collect();
                let before = before_of(&order, &ids, &target, after);
                vec![Command::ReorderTimelines { timeline_ids: ids, before }]
            };
            if let Err(e) = doc.apply_batch(cmds) {
                *msg = Some(e);
            }
        }
        // フォルダは、離したときに動かす (右クリックの「ひとつ上へ」などはすぐに)
        let dropped = folder_to.filter(|_| ui.input(|i| i.pointer.any_released()));
        if dropped.is_some() {
            egui::DragAndDrop::clear_payload(ui.ctx());
        }
        if let Some(d) = dropped.or(folder_step) {
            let cmds = folder_cmds(&p, &d);
            if !cmds.is_empty() {
                match doc.apply_batch(cmds) {
                    Ok(_) => {
                        if let Some(f) = &d.parent {
                            self.collapsed.remove(f);
                        }
                    }
                    Err(e) => *msg = Some(e),
                }
            }
        }
        if let Some((media_ids, folder_ids, folder)) = move_to {
            if let Err(e) = doc.apply(lemonteavideo_core::command::Command::MoveToFolder { media_ids, folder_ids, folder: folder.clone() }) {
                *msg = Some(e);
            } else if let Some(f) = folder {
                self.collapsed.remove(&f);
            }
        }
        if let Some(ids) = new_folder_with {
            // フォルダを作って入れる（1 回の「元に戻す」で戻る）
            let id = format!("f{}", doc.editor.project.next_id);
            let parent = p.media.iter().find(|m| ids.contains(&m.id)).and_then(|m| m.folder.clone());
            let name = next_folder_name(&p);
            let r = doc.apply_batch(vec![
                lemonteavideo_core::command::Command::AddFolder { name: name.clone(), parent },
                lemonteavideo_core::command::Command::MoveToFolder { media_ids: ids, folder_ids: vec![], folder: Some(id.clone()) },
            ]);
            match r {
                Ok(_) => {
                    self.start_rename(id, name);
                }
                Err(e) => *msg = Some(e),
            }
        }
        if let Some(id) = open {
            doc.switch_seq(&id);
        }
        if let Some(mc) = make_timeline {
            let name = tf!("{} の編集", p.sequence(&mc).map(|s| s.name.clone()).unwrap_or_default());
            match doc.apply(lemonteavideo_core::command::Command::CreateMulticamTimeline { name, multicam_id: mc, audio_mode: MulticamAudioMode::Mixed }) {
                Ok(o) => doc.switch_seq(&o.created[0]),
                Err(e) => *msg = Some(e),
            }
        }
        if place {
            if let Err(e) = self.place(doc) {
                *msg = Some(e);
            }
        }
        // 「未使用を選ぶ」: 選んだ状態にして、Delete が素材パネルに効くように
        if let Some(ids) = unused_pick {
            self.select_many(ids);
            self.active = true;
        }
        action
    }

    /// 一覧の行をクリックしたとき: Ctrl で追加・解除、Shift で起点からここまで、何も押さなければこれだけ
    fn click(&mut self, id: &str, order: &[String], mods: egui::Modifiers) {
        if mods.command {
            if let Some(i) = self.selected.iter().position(|x| x == id) {
                self.selected.remove(i);
            } else {
                self.selected.push(id.to_string());
            }
            self.anchor = Some(id.to_string());
        } else if mods.shift && self.anchor.as_ref().is_some_and(|a| order.contains(a)) {
            let a = order.iter().position(|x| Some(x) == self.anchor.as_ref()).unwrap_or(0);
            let b = order.iter().position(|x| x == id).unwrap_or(0);
            self.selected = order[a.min(b)..=a.max(b)].to_vec();
        } else {
            self.selected = vec![id.to_string()];
            self.anchor = Some(id.to_string());
        }
    }

    /// タイムライン・グループ・フォルダの名前の変更を始める（行の名前の所が入力欄になる）
    pub fn start_rename(&mut self, id: String, name: String) {
        self.renaming = Some((id, name));
        self.rename_focus = true;
    }

    /// 行の上から枠で選ぶ: Ctrl・Shift を押しながらドラッグ（今の選択に足す）。
    /// 何も押していなければ、押したまま待った長さに関係なく行を運ぶドラッグ（枠は左の余白か空いた所から）
    fn modifier_marquee(&mut self, ui: &egui::Ui, r: &egui::Response, mods: egui::Modifiers, origin: egui::Pos2) {
        if self.marquee.is_some() || !(mods.command || mods.shift) {
            return;
        }
        let r = r.interact(Sense::drag());
        if r.is_pointer_button_down_on() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
        }
        if r.drag_started()
            && let Some(p0) = ui.input(|i| i.pointer.press_origin())
        {
            self.marquee = Some(Marquee { start: p0 - origin, base: self.selected.clone() });
        }
    }

    /// 行のドラッグ。始めたとき、掴んだ行を選んでいなければ選択をその行だけにする
    /// （前に選んだ別の行の選択の表示を残さない）。2 つ以上選んでいるうちの 1 つを掴んだなら選択はそのままで、
    /// 選んでいるものすべて（今開いているタイムラインは除く）を一覧の並び順に運ぶ
    fn drag_row(&mut self, ui: &egui::Ui, r: &egui::Response, id: &str, p: &lemonteavideo_core::Project, order: &[String], current: &str) {
        let dr = r.interact(Sense::drag());
        if dr.drag_started() {
            self.drag_start(id);
        }
        if dr.dragged() {
            if let Some(pl) = drag_payload(p, &self.drag_ids(id, order, current), id) {
                drag_source(ui, &dr, pl);
            }
        }
    }

    /// ドラッグを始めた行 `id` に合わせて選択を変える
    fn drag_start(&mut self, id: &str) {
        if !self.selected.iter().any(|s| s == id) {
            self.selected = vec![id.to_string()];
            self.anchor = Some(id.to_string());
        }
    }

    /// 行 `id` を掴んでドラッグしているときに運ぶもの（並べる順）
    fn drag_ids(&self, id: &str, order: &[String], current: &str) -> Vec<String> {
        if self.selected.len() >= 2 && self.selected.iter().any(|s| s == id) {
            order.iter().filter(|x| x.as_str() != current && self.selected.contains(x)).cloned().collect()
        } else {
            vec![id.to_string()]
        }
    }

    /// 選んだ素材を、選んだ順（先に選んだものが先頭）に
    fn ordered(&self, ids: &[String]) -> Vec<String> {
        let mut v: Vec<String> = self.selected.iter().filter(|s| ids.contains(s)).cloned().collect();
        for id in ids {
            if !v.contains(id) {
                v.push(id.clone());
            }
        }
        v
    }

    /// Delete キー: 選んでいる素材をプロジェクトから削除する（タイムライン・グループは消さない）
    pub fn delete_selected(&mut self, doc: &mut Doc) -> Result<String, String> {
        let ids: Vec<String> = doc.editor.project.media.iter().filter(|m| self.selected.contains(&m.id)).map(|m| m.id.clone()).collect();
        if ids.is_empty() {
            return Err(tr!("タイムライン・グループ・アニメーションは Delete キーでは削除しません (右クリックの「削除」で)").into());
        }
        doc.apply(lemonteavideo_core::command::Command::RemoveMedia { media_ids: ids.clone() })?;
        self.selected.retain(|x| !ids.contains(x));
        Ok(tf!("{} 個の素材をプロジェクトから削除しました (元に戻す: Ctrl+Z)", ids.len()))
    }

    pub fn selected(&self) -> &[String] {
        &self.selected
    }

    /// 選択を `id` だけにする。Shift で範囲を選ぶ起点もここにする
    /// （素材を追加したあとなどに選んだものから、次の Shift + クリックで範囲を選べるように）
    pub fn select(&mut self, id: Option<String>) {
        self.anchor = id.clone();
        self.selected = id.into_iter().collect();
    }

    /// 選択を `ids` にする（選んだ順。自己テスト用）。起点は最初のもの
    pub fn select_many(&mut self, ids: Vec<String>) {
        self.anchor = ids.first().cloned();
        self.selected = ids;
    }

    fn place(&self, doc: &mut Doc) -> Result<(), String> {
        let [id] = self.selected.as_slice() else { return Ok(()) };
        let src = match doc.editor.project.sequence(id) {
            Some(sq) => seq_source(sq),
            None if doc.editor.project.animation(id).is_some() => animation_source(id),
            None => ClipSource::Media { media_id: id.clone(), stream_index: None },
        };
        doc.place(src)
    }
}

fn rename_animation(id: &str, name: &str) -> lemonteavideo_core::command::Command {
    lemonteavideo_core::command::Command::SetAnimation { timeline_id: None, animation_id: id.into(), name: Some(name.into()), kind: None, width: None, height: None, frame_rate: None, root: None }
}

/// 新しいフォルダの名前（「フォルダ 1」から空いている番号）
fn next_folder_name(p: &lemonteavideo_core::Project) -> String {
    (1..).map(|n| tf!("フォルダ {n}")).find(|n| !p.folders.iter().any(|f| &f.name == n)).unwrap()
}

/// フォルダの場所の表示（「親 / 子」）
fn folder_path(p: &lemonteavideo_core::Project, id: &str) -> String {
    let mut names = Vec::new();
    let mut cur = Some(id.to_string());
    while let Some(f) = cur.and_then(|c| p.folder(&c)) {
        names.push(f.name.clone());
        cur = f.parent.clone();
        if names.len() > 32 {
            break;
        }
    }
    names.reverse();
    names.join(" / ")
}

/// フォルダの行（開閉の三角、名前、中の素材の数）。`editing` は名前の変更中（名前を描かない）。返すのは操作と、名前を描く範囲
fn folder_row(ui: &mut egui::Ui, depth: usize, open: bool, name: &str, count: usize, editing: bool) -> (egui::Response, Rect) {
    let (rect, resp) = alloc_row(ui, FOLDER_H);
    let p = ui.painter_at(rect);
    let pal = Pal::of(ui);
    if resp.hovered() {
        p.rect_filled(rect.shrink2(egui::vec2(0.0, 1.0)), 4.0, pal.gray(48));
    }
    let x = rect.left() + 6.0 + depth as f32 * INDENT;
    icons::paint_at(&p, egui::pos2(x + 4.0, rect.center().y), 9.0, if open { Icon::ArrowDown } else { Icon::ArrowRight }, pal.gray(190));
    icons::paint_at(&p, egui::pos2(x + 21.0, rect.center().y), 15.0, Icon::Open, pal.fg(Color32::from_rgb(230, 190, 90)));
    let g = p.layout_no_wrap(format!("{name}  ({count})"), FontId::proportional(13.5), pal.gray(230));
    let at = egui::pos2(x + 34.0, rect.center().y - g.size().y / 2.0);
    if !editing {
        p.with_clip_rect(rect).galley(at, g, pal.gray(230));
    }
    (resp, Rect::from_min_max(at, egui::pos2(rect.right() - 4.0, rect.bottom())))
}

/// フォルダの行・素材の見出しへのドロップ: 素材（選んでいる素材をドラッグしたなら選んでいるものすべて）・フォルダを `folder` へ移す
fn drop_target(ui: &egui::Ui, r: &egui::Response, selected: &[String], folder: Option<String>, move_to: &mut Option<(Vec<String>, Vec<String>, Option<String>)>) {
    let media = r.dnd_hover_payload::<MediaDrag>().filter(|d| matches!(d.source, ClipSource::Media { .. }));
    let fold = r.dnd_hover_payload::<FolderDrag>();
    if media.is_some() || fold.is_some() {
        ui.painter().rect_stroke(r.rect, 4.0, egui::Stroke::new(2.0, Pal::of(ui).accent()), egui::StrokeKind::Inside);
    }
    if let Some(d) = dnd_release::<MediaDrag>(r) {
        if let ClipSource::Media { media_id, .. } = &d.source {
            let ids = if selected.contains(media_id) { selected.iter().filter(|x| x.starts_with('m')).cloned().collect() } else { vec![media_id.clone()] };
            *move_to = Some((ids, vec![], folder.clone()));
        }
    }
    if let Some(d) = dnd_release::<FolderDrag>(r) {
        if folder.as_ref() != Some(&d.id) {
            *move_to = Some((vec![], vec![d.id.clone()], folder));
        }
    }
}

/// グループ・タイムラインをクリップとして置くときの中身: マルチカメラは最初のアングル、それ以外は全体を合成
fn seq_source(sq: &lemonteavideo_core::Sequence) -> ClipSource {
    let angle_id = if sq.kind == SequenceKind::Multicam { sq.angle_tracks().find(|t| t.kind == lemonteavideo_core::TrackKind::Video).map(|t| t.id.clone()) } else { None };
    ClipSource::Sequence { timeline_id: sq.id.clone(), angle_id, audio_mode: MulticamAudioMode::Mixed }
}

/// 名前の入力欄: 始めた最初のフレームでフォーカスを移す。Enter か、ほかをクリックしてフォーカスが外れたら確定 (Some(true))、
/// Esc なら取り消し (Some(false))。続けるなら None
fn rename_done(ui: &egui::Ui, r: &egui::Response, focus: &mut bool) -> Option<bool> {
    if *focus {
        r.request_focus();
        *focus = false;
        return None;
    }
    let (enter, esc) = ui.input(|i| (i.key_pressed(egui::Key::Enter), i.key_pressed(egui::Key::Escape)));
    if esc && (r.has_focus() || r.lost_focus()) {
        return Some(false);
    }
    if r.lost_focus() || (r.has_focus() && enter) {
        return Some(true);
    }
    None
}

/// 右クリックのメニューの対象: 右クリックした項目が選択に含まれていれば選んでいるものすべて (一覧の並び順。素材以外も含む)、
/// 含まれていなければその 1 つだけ
fn context_targets(selected: &[String], clicked: &str, order: &[String]) -> Vec<String> {
    if selected.iter().any(|s| s == clicked) {
        let mut v: Vec<String> = order.iter().filter(|x| selected.contains(x)).cloned().collect();
        // 一覧に見えていないもの (閉じたフォルダの中など) も落とさない
        v.extend(selected.iter().filter(|x| !order.contains(x)).cloned());
        v
    } else {
        vec![clicked.to_string()]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fx_ui::{Fx, FxDrag};

    #[test]
    fn context_menu_targets_selection() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        let order = s(&["m1", "m2", "m3", "m4"]);
        // 枠で選んだ 3 つの 1 つを右クリック: 3 つ全部 (一覧の並び順)
        assert_eq!(context_targets(&s(&["m3", "m1", "m2"]), "m2", &order), s(&["m1", "m2", "m3"]));
        // 選択に含まれていない素材を右クリック: その 1 つだけ
        assert_eq!(context_targets(&s(&["m1", "m2"]), "m4", &order), s(&["m4"]));
        // 何も選んでいない
        assert_eq!(context_targets(&[], "m1", &order), s(&["m1"]));
        // 一覧に見えていない選択も落とさない
        assert_eq!(context_targets(&s(&["m9", "m1"]), "m1", &order), s(&["m1", "m9"]));
    }

    /// 素材 A を選んだあと別の素材 B をドラッグし始めたら、選択は B だけ (A の選択の表示を残さない)。
    /// 選んでいる 2 つ以上の 1 つを掴んだら選択はそのままで、選んでいるものすべてを一覧の順に運ぶ (今のタイムラインは除く)
    #[test]
    fn drag_moves_selection_or_carries_all() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        let order = s(&["s1", "s2", "m1", "m2", "m3"]);
        let mut ui = MediaUi::default();
        ui.selected = s(&["m1"]);
        ui.drag_start("m2");
        assert_eq!(ui.selected, s(&["m2"]));
        assert_eq!(ui.drag_ids("m2", &order, "s1"), s(&["m2"]));
        // 選んだ順ではなく一覧の並び順。今開いているタイムライン (s1) は運ばない
        ui.selected = s(&["m3", "s1", "m1", "s2"]);
        ui.drag_start("m1");
        assert_eq!(ui.selected, s(&["m3", "s1", "m1", "s2"]), "選んでいる 1 つを掴んだら選択はそのまま");
        assert_eq!(ui.drag_ids("m1", &order, "s1"), s(&["s2", "m1", "m3"]));
        // 選んでいない行を掴んだら、その 1 つだけ
        ui.drag_start("m2");
        assert_eq!(ui.drag_ids("m2", &order, "s1"), s(&["m2"]));
    }

    /// 素材を追加したあとなどにプログラムから 1 つ選んだら、そこが Shift の起点になる
    /// (前は起点が残らず、最初の Shift + クリックがその 1 つだけの選択になっていた)
    #[test]
    fn select_sets_shift_anchor() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        let order = s(&["m1", "m2", "m3", "m4"]);
        let shift = egui::Modifiers { shift: true, ..Default::default() };
        let mut ui = MediaUi::default();
        ui.select(Some("m1".into()));
        ui.click("m3", &order, shift);
        assert_eq!(ui.selected, s(&["m1", "m2", "m3"]));
        // 起点は動かないので、続けて Shift + クリックすると範囲を変えられる
        ui.click("m4", &order, shift);
        assert_eq!(ui.selected, s(&["m1", "m2", "m3", "m4"]));
        // select_many は最初のものが起点
        ui.select_many(s(&["m2", "m3"]));
        ui.click("m4", &order, shift);
        assert_eq!(ui.selected, s(&["m2", "m3", "m4"]));
    }

    /// まとめて運ぶ中身: 掴んだ行が中心の名前、長さは合計、映像の有無はどれか 1 つでも
    #[test]
    fn drag_payload_sums_items() {
        let mut doc = Doc::new_empty();
        let info = |secs: i64, video: bool| lemonteavideo_core::MediaInfo {
            video_tracks: Vec::new(),
            duration: lemonteavideo_core::Rational::integer(secs),
            video: video.then(|| lemonteavideo_core::VideoInfo {
                stream_index: 0,
                audio_streams: Vec::new(),
                codec: "h264".into(),
                width: 64,
                height: 64,
                frame_rate: lemonteavideo_core::Rational::integer(30),
                pix_fmt: "yuv420p".into(),
                vfr_suspected: false,
                alpha: None,
                still: false,
                color_space: None,
                scan: None,
                sample_aspect: None, hdr: None,
                vr: Default::default(), turn: Default::default(), fill: None,
            }),
            audio: Vec::new(),
        };
        let mut add = |name: &str, i| doc.apply(lemonteavideo_core::command::Command::AddMedia { path: name.into(), info: Some(i), proxy: None, fingerprint: None }).unwrap().created[0].clone();
        let a = add("a.wav", info(3, false));
        let b = add("b.mov", info(4, true));
        let p = doc.shared();
        let pl = drag_payload(&p, &[a.clone(), b.clone()], &b).unwrap();
        assert_eq!(pl.label, "b.mov ほか 1 個");
        assert_eq!(pl.all.len(), 2);
        assert!(matches!(&pl.all[0], ClipSource::Media { media_id, .. } if media_id == &a));
        // タイムラインの上の置く所の表示は、置くものから (`Doc::place_sources`。置くときと同じく、映像も音声もない a は飛ばす)
        let (items, skipped) = doc.place_sources(&pl.all);
        assert_eq!(items.iter().map(|i| (i.0.dur.as_f64(), i.0.video)).collect::<Vec<_>>(), vec![(4.0, 1)]);
        assert!(skipped.is_some_and(|e| e.contains("a.wav")));
        let one = drag_payload(&p, &[a.clone()], &a).unwrap();
        assert_eq!((one.label.as_str(), one.all.len()), ("a.wav", 1));
    }

    /// 素材 `n` 個（ファイルはない）のプロジェクトと、一覧だけを出した画面を動かすもの
    struct Panel {
        ctx: egui::Context,
        doc: Doc,
        ui: MediaUi,
        now: f64,
        ids: Vec<String>,
        /// 前のフレームに描いた文字と位置
        texts: Vec<(String, egui::Pos2)>,
        action: MediaAction,
    }

    impl Panel {
        fn new(n: usize) -> Panel {
            let mut doc = Doc::new_empty();
            let ids = (1..=n)
                .map(|k| {
                    let info = lemonteavideo_core::MediaInfo { video_tracks: Vec::new(), duration: lemonteavideo_core::Rational::integer(3), video: None, audio: Vec::new() };
                    doc.apply(lemonteavideo_core::command::Command::AddMedia { path: format!("a{k}.wav"), info: Some(info), proxy: None, fingerprint: None }).unwrap().created[0].clone()
                })
                .collect();
            let mut p = Panel { ctx: egui::Context::default(), doc, ui: MediaUi::default(), now: 0.0, ids, texts: vec![], action: MediaAction::None };
            p.frames(3);
            p
        }

        fn frame(&mut self, events: Vec<egui::Event>) {
            self.now += 1.0 / 60.0;
            let screen = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(420.0, 500.0));
            let input = egui::RawInput { screen_rect: Some(screen), time: Some(self.now), events, ..Default::default() };
            let (media, doc, action) = (&mut self.ui, &mut self.doc, &mut self.action);
            let out = self.ctx.clone().run_ui(input, |ui| {
                let a = media.ui(ui, doc, &mut None);
                if !matches!(a, MediaAction::None) {
                    *action = a;
                }
            });
            self.texts = out.shapes.iter().filter_map(|s| match &s.shape {
                egui::Shape::Text(t) => Some((t.galley.text().to_string(), t.pos + t.galley.rect.min.to_vec2())),
                _ => None,
            }).collect();
            out.drop_without_applying_deltas();
        }

        fn frames(&mut self, n: usize) {
            for _ in 0..n {
                self.frame(vec![]);
            }
        }

        fn row(&self, id: &str) -> Rect {
            self.ui.last_rects.iter().find(|r| r.0 == id).unwrap().1
        }

        fn text(&self, t: &str) -> egui::Pos2 {
            self.texts.iter().find(|x| x.0 == t).unwrap_or_else(|| panic!("「{t}」がない: {:?}", self.texts)).1
        }

        /// `at` で押して `hold` フレーム待ち、`to` まで動かす（離さない）
        fn press_and_drag(&mut self, at: egui::Pos2, hold: usize, to: egui::Pos2) {
            self.frame(vec![egui::Event::PointerMoved(at)]);
            self.frame(vec![button(at, true)]);
            self.frames(hold);
            for k in 1..=10 {
                self.frame(vec![egui::Event::PointerMoved(at + (to - at) * (k as f32 / 10.0))]);
            }
        }

        fn release(&mut self, at: egui::Pos2) {
            self.frame(vec![button(at, false)]);
            self.frames(40);
        }
    }

    fn button(pos: egui::Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE }
    }

    /// フォルダのドラッグ: 行の上の端・下の端なら前・後ろに並べ、真ん中なら中へ入れる。素材の行・一覧の下なら、フォルダの最後へ。
    /// 1 回で元に戻る。名前順のときは並べ替えない。右クリックの「ひとつ下へ」でも動く
    #[test]
    fn folders_can_be_moved() {
        use lemonteavideo_core::command::Command;
        let mut p = Panel::new(2);
        let f: Vec<String> = ["甲", "乙", "丙"].map(|n| p.doc.apply(Command::AddFolder { name: n.into(), parent: None }).unwrap().created[0].clone()).to_vec();
        p.frames(3);
        // 一覧の順の「名前」(中にあるものは「親/名前」)
        let list = |p: &Panel| {
            let pr = &p.doc.editor.project;
            let name = |id: &str| pr.folder(id).map(|f| f.name.clone()).unwrap_or_default();
            pr.folders.iter().map(|f| f.parent.as_ref().map_or(f.name.clone(), |q| format!("{}/{}", name(q), f.name))).collect::<Vec<_>>().join(" ")
        };
        // フォルダの行の、上から `k` の割合の所
        let at = |p: &Panel, name: &str, k: f32| p.text(&format!("{name}  (0)")) + egui::vec2(60.0, 8.5 + FOLDER_H * (k - 0.5));
        let go = |p: &mut Panel, name: &str, to: egui::Pos2| {
            let from = at(p, name, 0.5);
            p.press_and_drag(from, 0, to);
            p.release(to);
        };
        assert_eq!(list(&p), "甲 乙 丙");
        let to = at(&p, "甲", 0.1);
        go(&mut p, "丙", to);
        assert_eq!(list(&p), "丙 甲 乙");
        let to = at(&p, "乙", 0.9);
        go(&mut p, "丙", to);
        assert_eq!(list(&p), "甲 乙 丙");
        // すぐ隣の端は、今の所なので何も変えない (元に戻す履歴も足さない)
        let to = at(&p, "乙", 0.1);
        go(&mut p, "甲", to);
        assert_eq!(list(&p), "甲 乙 丙");
        p.doc.undo();
        assert_eq!(list(&p), "丙 甲 乙");
        p.frames(3);
        // 真ん中は中へ。中から、外のフォルダの前へ (入っている所も並びも変わる)
        let to = at(&p, "乙", 0.5);
        go(&mut p, "丙", to);
        assert_eq!(list(&p), "乙/丙 甲 乙");
        let to = at(&p, "乙", 0.1);
        go(&mut p, "丙", to);
        assert_eq!(list(&p), "甲 丙 乙");
        p.doc.undo();
        assert_eq!(list(&p), "乙/丙 甲 乙");
        p.doc.undo();
        p.frames(3);
        // 素材の行・一覧の下の空いた所: フォルダの最後へ
        let ids = p.ids.clone();
        let to = p.row(&ids[1]).center();
        go(&mut p, "丙", to);
        assert_eq!(list(&p), "甲 乙 丙");
        let to = p.row(&ids[1]).center_bottom() + egui::vec2(0.0, 40.0);
        go(&mut p, "甲", to);
        assert_eq!(list(&p), "乙 丙 甲");
        // 素材の並びと選択はそのまま
        assert_eq!(p.doc.editor.project.media.iter().map(|m| m.id.clone()).collect::<Vec<_>>(), ids);
        // 右クリックの「ひとつ下へ」
        let here = at(&p, "乙", 0.5);
        let right = |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Secondary, pressed, modifiers: egui::Modifiers::NONE };
        p.frame(vec![egui::Event::PointerMoved(here)]);
        p.frame(vec![right(here, true)]);
        p.frame(vec![right(here, false)]);
        p.frames(3);
        let down = p.text("ひとつ下へ") + egui::vec2(4.0, 4.0);
        p.frame(vec![egui::Event::PointerMoved(down)]);
        p.frame(vec![button(down, true)]);
        p.release(down);
        assert_eq!(list(&p), "丙 乙 甲");
        // 名前順のときは、端に落としても中へ入れるだけ
        p.ui.sort[2] = Sort { key: SortKey::Name, desc: false };
        p.frames(3);
        let to = at(&p, "乙", 0.1);
        go(&mut p, "甲", to);
        assert_eq!(list(&p), "丙 乙 乙/甲");
        assert_eq!(f.len(), 3);
    }

    /// 行の上からのドラッグは、押したまま待った長さに関係なく素材を運ぶ (範囲選択にしない)。行と行の境目を掴んでも同じ。
    /// 左の余白・一覧の下の空いた所からのドラッグは、いつでも範囲選択
    #[test]
    fn drag_on_row_carries_it_and_margin_selects() {
        let mut p = Panel::new(4);
        let ids = p.ids.clone();
        let (r0, r1, r2) = (p.row(&ids[0]), p.row(&ids[1]), p.row(&ids[2]));
        assert!((r0.bottom() - r1.top()).abs() < 0.01, "行と行の間に隙間がない: {r0:?} {r1:?}");
        let out = egui::pos2(r0.center().x, r0.top() - 60.0);
        for hold in [0, 30, 60, 180] {
            for at in [r1.center(), egui::pos2(r1.left() + 1.0, r1.center().y), egui::pos2(r1.center().x, r1.top() + 0.5)] {
                p.press_and_drag(at, hold, out);
                let pl = egui::DragAndDrop::payload::<MediaDrag>(&p.ctx).map(|d| d.label.clone());
                assert_eq!((pl.as_deref(), p.ui.marquee.is_some()), (Some("a2.wav"), false), "{hold} フレーム、{at:?}");
                assert_eq!(p.ui.selected, [ids[1].clone()]);
                p.release(out);
            }
            // 余白・下の空いた所
            let below = egui::pos2(r0.center().x, p.row(&ids[3]).bottom() + 30.0);
            for (from, to, want) in [
                (egui::pos2(r0.left() - 8.0, r0.center().y), egui::pos2(r0.left() - 8.0, r2.center().y), &ids[..3]),
                (egui::pos2(r0.left() - 2.0, r2.center().y), r1.center(), &ids[1..3]),
                (below, r2.center(), &ids[2..]),
            ] {
                p.press_and_drag(from, hold, to);
                assert!(p.ui.marquee.is_some() && !egui::DragAndDrop::has_any_payload(&p.ctx), "{hold} フレーム、{from:?}");
                p.release(to);
                assert_eq!(p.ui.selected, want, "{hold} フレーム、{from:?}");
            }
        }
    }

    /// 名前の変更中も、行の位置・ほかの文字の位置・名前の文字の位置が変わらない (タイムライン・グループ・フォルダ)
    #[test]
    fn renaming_does_not_move_the_list() {
        use lemonteavideo_core::command::Command;
        let mut p = Panel::new(2);
        let media = vec![p.ids[0].clone()];
        let g = p.doc.apply(Command::CreateGroup { name: "まとめ".into(), media_ids: media, settings: None }).unwrap().created.last().unwrap().clone();
        let f = p.doc.apply(Command::AddFolder { name: "整理".into(), parent: None }).unwrap().created[0].clone();
        p.frames(3);
        let s = p.doc.seq_id.clone();
        let name = p.doc.seq().name.clone();
        for (id, name, shown) in [(s, name.clone(), name), (g, "まとめ".into(), "まとめ".to_string()), (f, "整理".into(), "整理  (0)".to_string())] {
            let (rects, texts, at) = (p.ui.last_rects.clone(), p.texts.clone(), p.text(&shown));
            p.ui.start_rename(id.clone(), name.clone());
            p.frames(5);
            assert_eq!(p.ui.last_rects, rects, "{name}");
            assert!(p.text(&name).distance(at) < 0.6, "{name}: {at:?} → {:?}", p.text(&name));
            for t in texts.iter().filter(|t| t.0 != shown) {
                assert!(p.texts.contains(t), "{name} の変更中に {t:?} が動いた");
            }
            // 打って Enter で決まる
            p.frame(vec![egui::Event::Text("新".into())]);
            p.frame(vec![egui::Event::Key { key: egui::Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE }]);
            p.frames(3);
            assert!(p.ui.renaming.is_none());
            assert_eq!(p.ui.last_rects, rects);
            let now = p.doc.editor.project.sequence(&id).map(|s| s.name.clone()).or(p.doc.editor.project.folder(&id).map(|f| f.name.clone())).unwrap();
            assert_eq!(now, format!("{name}新"));
        }
    }

    /// 素材 1 つを選んでいれば「グループ作成」が押せる (「マルチカメラ作成」は 2 つ以上)。選んでいなければ押せない
    #[test]
    fn one_item_can_be_made_into_a_group() {
        let mut p = Panel::new(3);
        let ids = p.ids.clone();
        let mut press = |sel: &[String], label: &str| {
            p.ui.select_many(sel.to_vec());
            p.action = MediaAction::None;
            p.frames(2);
            let at = p.text(label) + egui::vec2(4.0, 4.0);
            p.frame(vec![egui::Event::PointerMoved(at)]);
            p.frame(vec![button(at, true)]);
            p.release(at);
            match &p.action {
                MediaAction::MakeGroup(v) => ("グループ", v.clone()),
                MediaAction::MakeMulticam(v) => ("マルチカメラ", v.clone()),
                _ => ("", vec![]),
            }
        };
        assert_eq!(press(&ids[1..2], "グループ作成"), ("グループ", ids[1..2].to_vec()));
        assert_eq!(press(&ids[..2], "グループ作成"), ("グループ", ids[..2].to_vec()));
        assert_eq!(press(&[], "グループ作成"), ("", vec![]));
        assert_eq!(press(&ids[1..2], "マルチカメラ作成"), ("", vec![]));
        assert_eq!(press(&ids[..2], "マルチカメラ作成"), ("マルチカメラ", ids[..2].to_vec()));
        // 右クリックのメニュー: 1 つなら「この素材で」、選んでいる複数の 1 つなら「選んだ n 個で」
        for (sel, label, want) in [(&ids[..0], "この素材でグループを作る", &ids[1..2]), (&ids[..2], "選んだ 2 個でグループを作る", &ids[..2])] {
            let p = menu(sel, &ids[1], label);
            assert!(matches!(&p.action, MediaAction::MakeGroup(v) if v == want), "{label}");
        }
    }

    /// 素材 3 つの一覧で `sel` を選び、`row` を右クリックしてメニューの `label` を押したところ
    fn menu(sel: &[String], row: &str, label: &str) -> Panel {
        menu_of(Panel::new(3), sel, row, label)
    }

    fn menu_of(mut p: Panel, sel: &[String], row: &str, label: &str) -> Panel {
        p.ui.select_many(sel.to_vec());
        p.frames(2);
        let at = p.row(row).center();
        let right = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Secondary, pressed, modifiers: egui::Modifiers::NONE };
        p.frame(vec![egui::Event::PointerMoved(at)]);
        p.frame(vec![right(true)]);
        p.frame(vec![right(false)]);
        p.frames(20);
        let at = p.text(label) + egui::vec2(4.0, 4.0);
        p.frame(vec![egui::Event::PointerMoved(at)]);
        p.frame(vec![button(at, true)]);
        p.frame(vec![button(at, false)]);
        p
    }

    /// 見つからない素材の右クリック: 1 つならファイルを指定するかフォルダから探す、選んでいる複数の 1 つならまとめて探す
    /// (選んでいない素材を右クリックしたら、それだけ)
    #[test]
    fn missing_items_can_be_looked_for() {
        let ids = Panel::new(3).ids;
        assert!(matches!(&menu(&[], &ids[1], "ファイルを指定し直す...").action, MediaAction::PickFile(id) if *id == ids[1]));
        for (sel, row, label, want) in [
            (&ids[..0], &ids[1], "フォルダから探す...", &ids[1..2]),
            (&ids[..2], &ids[1], "見つからない 2 個をフォルダから探す...", &ids[..2]),
            (&ids[..2], &ids[2], "フォルダから探す...", &ids[2..]),
        ] {
            let p = menu(sel, row, label);
            assert!(matches!(&p.action, MediaAction::FindInFolder(v) if v == want), "{label}");
        }
    }

    /// 作曲プロジェクトから作った素材だけに、スライサーの映像の項目が出る
    #[test]
    fn songs_can_make_their_pictures() {
        let mut p = Panel::new(3);
        let id = p.ids[1].clone();
        let extra = serde_json::json!({ "original": "C:/曲.ltvsong", "plugin": lemonteavideo_plugin::song::ID });
        p.doc.editor.project.media.iter_mut().find(|m| m.id == id).unwrap().extra.insert(lemonteavideo_core::io::IMPORTED_FROM.into(), extra);
        // 画面は、編集のたびに写しを取り直す
        p.doc.apply(lemonteavideo_core::command::Command::AddFolder { name: "f".into(), parent: None }).unwrap();
        p.frames(2);
        let p = menu_of(p, &[], &id, "スライサーの映像のグループを作る");
        assert!(matches!(&p.action, MediaAction::SongFilm(x) if *x == id));
        let p = menu(&[], &id, "フォルダから探す...");
        assert!(!p.texts.iter().any(|t| t.0.contains("スライサー")));
    }

    /// 1 フレーム進め、(100, 100)〜(300, 200) の受け口の領域で `f` を呼ぶ
    fn frame(ctx: &egui::Context, events: Vec<egui::Event>, f: &mut dyn FnMut(&egui::Response)) {
        let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(400.0, 300.0))), events, ..Default::default() };
        let mut out = ctx.run_ui(input, |ui| {
            let r = ui.interact(Rect::from_min_size(egui::pos2(100.0, 100.0), egui::vec2(200.0, 100.0)), egui::Id::unique("drop"), Sense::hover());
            f(&r);
        });
        out.textures_delta.clear(); // 描かないので文字の画像は捨てる (捨てずに落とすと debug で止まる)
    }

    /// エフェクトを運んで受け口の上で離したフレームで、`take` で受け取ったもの (素材のフォルダ → エフェクトの順に受ける)
    fn drop_fx(take: &dyn Fn(&egui::Response) -> (bool, Option<Fx>)) -> (bool, Option<Fx>) {
        let ctx = egui::Context::default();
        let p = egui::pos2(150.0, 150.0);
        let button = |pressed| egui::Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
        frame(&ctx, vec![egui::Event::PointerMoved(p), button(true)], &mut |_| {});
        egui::DragAndDrop::set_payload(&ctx, FxDrag(Fx::Loudness));
        let mut got = (false, None);
        frame(&ctx, vec![button(false)], &mut |r| got = take(r));
        got
    }

    #[test]
    fn release_of_other_type_keeps_payload() {
        // egui のままだと、先に別の型で受けた所で運んでいる物が消え、エフェクトは届かない (直す前のタイムラインと同じ)
        let raw = drop_fx(&|r| (r.dnd_release_payload::<FolderDrag>().is_some(), r.dnd_release_payload::<FxDrag>().map(|d| d.0)));
        assert_eq!(raw, (false, None));
        // 型を確かめてから受け取れば、別の型の受け口を先に通ってもエフェクトが届く
        let got = drop_fx(&|r| (dnd_release::<FolderDrag>(r).is_some(), dnd_release::<FxDrag>(r).map(|d| d.0)));
        assert_eq!(got, (false, Some(Fx::Loudness)));
    }
}

#[cfg(test)]
mod sort_tests {
    use super::*;

    #[test]
    fn natural_name_order() {
        let mut v = vec!["cam10", "Cam2", "cam1", "音声", "cam2b", "12", "3"];
        Sort { key: SortKey::Name, desc: false }.apply(&mut v, |s| s.to_string(), |_| 0.0, |_| 0);
        assert_eq!(v, ["3", "12", "cam1", "Cam2", "cam2b", "cam10", "音声"]);
        Sort { key: SortKey::Name, desc: true }.apply(&mut v, |s| s.to_string(), |_| 0.0, |_| 0);
        assert_eq!(v[0], "音声");
        let before = v.clone();
        Sort::default().apply(&mut v, |s| s.to_string(), |_| 0.0, |_| 0);
        assert_eq!(v, before, "手動は今の並びのまま");
    }

    #[test]
    fn drop_position() {
        let o: Vec<String> = ["a", "b", "c", "d"].map(String::from).to_vec();
        let ids = |s: &[&str]| s.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(before_of(&o, &ids(&["d"]), "b", false).as_deref(), Some("b"));
        assert_eq!(before_of(&o, &ids(&["a"]), "b", true).as_deref(), Some("c"));
        assert_eq!(before_of(&o, &ids(&["c"]), "b", true).as_deref(), Some("d"), "動かすものは飛ばす");
        assert_eq!(before_of(&o, &ids(&["a"]), "d", true), None);
    }
}
