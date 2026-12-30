//! タイムライン: トラックとクリップの表示、選択、移動（トラック間も）、両端のトリム、スナップ、ズーム、マーカー。
//! 映像と音声は別の区画で、それぞれ右に縦のスクロールバー（端をつかむとトラックの高さが変わる）。
//! 下に横のスクロールバー（端をつかむと表示する時間の幅が変わる）。

use crate::state::{Doc, DropRow, GroupTrim, PlaceItem, PlacePlan, Tool, TrSel, TrimStop, clip_label, tr_name};
use eframe::egui::{self, Align2, Color32, CursorIcon, FontId, Pos2, Rect, Sense, Stroke, StrokeKind, pos2, vec2};
use lemonteavideo_ui::icons::{self, Icon};
use lemonteavideo_ui::theme::Pal;
use lemonteavideo_core::command::Command;
use lemonteavideo_core::{Clip, ClipSource, MulticamAudioMode, Rational, TrackKind, Transition};

/// トラックの見出しの幅（既定の名前「Audio 12」と音量「-12.5dB」がボタンの手前に収まる幅）
pub(crate) const HEADER_W: f32 = 192.0; // 名前・鍵・表示のボタン (鍵の分 22 を足した)
const RULER_H: f32 = 26.0;
const VIDEO_H: f32 = 46.0;
const AUDIO_H: f32 = 52.0;
/// トラックの高さの範囲（縦のスクロールバーの端で変える）
const MIN_TRACK_H: f32 = 18.0;
const MAX_TRACK_H: f32 = 260.0;
/// スクロールバーの太さ
const SB: f32 = 16.0;
/// 映像と音声の区画の境目（ドラッグで割合を変える）
const DIV: f32 = 6.0;
/// スクロールバーのつまみの端をつかめる幅
const BAR_EDGE: f32 = 6.0;
/// 端に当てたときの送りの最大の速さ (1 秒に表示の幅の何倍か)
const EDGE_SCROLL_MAX: f64 = 0.6;
/// クリップの端（トリム）をつかめる幅: クリップの内側（クリップの幅の 1/4 まで）
const EDGE_IN: f32 = 9.0;
/// クリップの端をつかめる幅: クリップの外側（隣に別のクリップがないとき）
const EDGE_OUT: f32 = 6.0;
/// 吸い付く距離（画面の画素）。1 秒が SNAP_FULL_PPS 画素までの拡大ではこの値
const SNAP_PX: f32 = 10.0;
/// 吸い付く距離を狭め始める拡大（1 秒の画素）。これより拡大すると、拡大率の平方根に反比例して狭くなる
const SNAP_FULL_PPS: f64 = 100.0;
/// 吸い付く距離の下限（画面の画素）。強く拡大しても、ほぼ重ねたときは吸い付く
const SNAP_MIN_PX: f64 = 3.0;
/// マーカーをつかめる距離（目盛りの上）
const MARKER_PX: f32 = 10.0;
/// 再生位置（目盛りの上の三角）をつかめる距離。マーカーと重なるときは近い方
const PLAYHEAD_PX: f32 = 8.0;
/// 押した所からこの距離（画面の画素）を超えて動くまでは、掴んだクリップを動かさない（egui がドラッグと見なす距離と同じ）
const GRAB_PX: f32 = 6.0;

/// 隣のクリップを削って伸ばすトリム（境目を動かす）の、描くための情報。`edge` は掴んだ端の元の時刻、
/// `back` は反対の向き（縮める向き）に境目を動かせる限り（隣を伸ばす。None なら縮める向きは今までどおり）
#[derive(Clone, Debug)]
struct RollDrag {
    edge: f64,
    neighbors: Vec<String>,
    back: Option<f64>,
}

impl RollDrag {
    fn of(plan: crate::state::RollPlan) -> Self {
        RollDrag { edge: plan.edge.as_f64(), neighbors: plan.neighbors, back: plan.back.map(|b| b.1.as_f64()) }
    }
}

#[derive(Clone, Debug)]
enum Drag {
    Seek,
    /// クリップを動かす。`partners` は一緒に動くリンクしたクリップ。
    /// `swap` はポインターが重なっている別のクリップ（離すと位置を入れ替える）と、入れ替えられるか（Some(リンクしたクリップは動かさない)、None なら重なるので入れ替えない）
    Move {
        clip: String,
        grab_dt: f64,
        dur: f64,
        kind: TrackKind,
        cur_start: f64,
        cur_track: usize,
        from_track: usize,
        orig_start: f64,
        partners: Vec<String>,
        swap: Option<(String, Option<bool>)>,
        /// Ctrl / Shift を押しながら別のクリップの上: 相手のクリップ ID、後ろか、置く開始時刻、ほかと重ならないか
        attach: Option<(String, bool, Rational, bool)>,
        /// トラックの外 (映像の区画の一番上の映像トラックより上・音声の区画の一番下の音声トラックより下) の上: 離すと新しいトラックへ動かす
        new_track: bool,
    },
    /// 選択した複数のクリップ・マーカーをまとめて動かす（トラックは変えない）。`clip` は掴んだクリップ (ID と長さ。マーカーを掴んだときは None)、
    /// `orig` / `cur` は掴んだものの元の / 今の時刻、`first` は一緒に動くものの一番前の時刻（0 秒より前に出さない）
    Group { clip: Option<(String, f64)>, grab_dt: f64, orig: f64, cur: f64, clips: Vec<String>, markers: Vec<String>, first: f64 },
    Marker { id: String, cur: f64 },
    /// 範囲のあるマーカーのアウトを動かす（`start` はイン、`cur` は今のアウトの時刻）
    MarkerEnd { id: String, start: f64, cur: f64 },
    /// クリップの端を動かす。`own` は端が一緒に動くクリップ（掴んだクリップと、リンクしていて同じ位置に端があるクリップ。ドラッグ中から全部を仮の位置に描く）、
    /// `min_start`..`max_start` / `min_end`..`max_end` は全部のクリップがそろって止まる範囲。
    /// `roll` は隣のクリップを削って伸ばすとき（環境設定がオンで、掴んだ端に接している隣のクリップがあるとき）
    TrimL { clip: String, orig_start: f64, orig_end: f64, min_start: f64, max_start: f64, cur_start: f64, own: Vec<String>, roll: Option<RollDrag> },
    TrimR { clip: String, start: f64, min_end: f64, max_end: f64, cur_end: f64, own: Vec<String>, roll: Option<RollDrag> },
    /// 選んでいる複数のクリップの端（`head` なら頭）をまとめて動かす。`clip` は掴んだクリップ、`want` はポインターの所まで動かすフレーム数
    /// （+ は後ろへ。実際に動くのは `plan` の限りまで: `GroupTrim::clamp`）
    TrimGroup { clip: String, head: bool, plan: std::sync::Arc<GroupTrim>, want: i64 },
    /// 範囲を選ぶ（空いた所からのドラッグ）。`base` は始める前の選択（追加するとき）
    /// 枠を目盛りまで広げると、枠の時間の範囲のマーカーも選ぶ（`base_markers` は始める前に選んでいたマーカー）
    Marquee { origin: Pos2, base: Vec<String>, base_markers: Vec<String> },
    /// トランジションの長さを変える。`mode` 0: 切れ目を中心に左右対称 / 1: 頭のフェード (右の端) / -1: 末尾のフェード (左の端)
    /// `group` は一緒に選んでいて、同じ長さにするもの。`moved` は長さが元から変わったか（変わるまで `group` には触らない）
    TrLen { sel: TrSel, anchor: f64, mode: i8, cur: f64, max: f64, orig: f64, moved: bool, group: Vec<TrSel> },
}

/// タイムラインに描くトランジション。`anchor` は切れ目（フェードならクリップの端）の時刻
struct TrObj {
    sel: TrSel,
    ti: usize,
    anchor: f64,
    dur: f64,
    mode: i8,
    /// 長さの上限
    max: f64,
}

impl TrObj {
    fn span(&self, dur: f64) -> (f64, f64) {
        match self.mode {
            0 => (self.anchor - dur / 2.0, self.anchor + dur / 2.0),
            1 => (self.anchor, self.anchor + dur),
            _ => (self.anchor - dur, self.anchor),
        }
    }
}

/// スクロールバー・区画の境目の操作中
#[derive(Clone, Copy, Debug)]
enum Bar {
    /// 横のつまみを動かす（始めたときの表示の頭と、つまみの位置の時刻・全体の長さ）
    HMove { vs0: f64, t0: f64, total: f64 },
    /// 横のつまみの左端（`left`）または右端で、表示する幅を変える。幅は始めたときの反対の端の時刻 `fixed` からの距離で決め、
    /// 表示の位置は再生位置を画面の同じ割合 `anchor`（0〜1。始めたときに見えていなければ中央）に保つ
    HEnd { left: bool, fixed: f64, anchor: f64, total: f64 },
    /// 縦のつまみを動かす（映像の区画か、始めたときのポインターとつまみの位置。区画の端からの距離）
    VMove { video: bool, u_ptr: f32, u0: f32 },
    /// 縦のつまみの端でトラックの高さを変える。`near` は区画の端に近い方の端。`fixed` は動かさない方の端の位置。
    /// 高さは始めたときの高さ `h0` × (始めたときのつまみの長さ `uh0` / 今のつまみの長さ)
    VEnd { video: bool, near: bool, fixed: f32, h0: f32, uh0: f32 },
}

#[derive(Default)]
pub struct TimelineUi {
    drag: Option<Drag>,
    /// `drag` を始めたときのトラックの並び（ID）。`drag` はトラックを番号で持つので、途中で変わったらやめる
    drag_tracks: Vec<String>,
    snaps: Vec<f64>,
    /// トリムで掴んだ位置と端のずれ（秒）
    trim_grab: f64,
    /// ドラッグを始めたときに押した所（`GRAB_PX` より離れるまで。離れたら None）
    grab_from: Option<Pos2>,
    /// 右クリックしたクリップ
    ctx_clip: Option<String>,
    /// 右クリックした空き部分（トラック, 時刻）。「隙間を詰める」に使う
    ctx_gap: Option<(String, f64)>,
    /// 右クリックした所の時刻
    ctx_time: Option<f64>,
    /// 右クリックしたトランジション
    ctx_tr: Option<TrSel>,
    /// Shift+クリックで範囲を選ぶときの起点のトランジション
    tr_anchor: Option<TrSel>,
    /// 映像の区画の縦スクロール（下端から上へ、ピクセル。V1 が区画の下端）
    pub(crate) scroll_v: f32,
    /// 音声の区画の縦スクロール（上端から下へ、ピクセル）
    scroll_a: f32,
    /// トラックの高さ（0 は既定）
    video_h: f32,
    audio_h: f32,
    /// 映像の区画の割合（0 は既定の半分）
    pub(crate) split: f32,
    bar: Option<Bar>,
    /// ファイルをウィンドウへドラッグしている間のポインター（OS から取る。ドロップでタイムラインに置く位置の表示）
    pub file_hover: Option<Pos2>,
    /// ドラッグしているファイルを置いたときのクリップの長さ・名前（main.rs が調べる。分からなければ既定）
    pub file_ghost: Option<DropGhost>,
    /// 自己テスト: 前のフレームで描いた、置くクリップの枠（素材パネルからとファイルの直接ドロップで同じかを確かめる）。
    /// 置くものの最初のクリップ (映像があれば映像 1)。`ghost_rects` は全部 (トラック ID か新しいトラックの名前, 枠)
    pub ghost_rect: Option<Rect>,
    pub ghost_rects: Vec<(String, Rect)>,
    /// ドラッグ中の置く所の計画 (落とす所・中身・編集が変わったときだけ計算し直す)
    ghost_plan: Option<((u64, Rational, DropRow, Vec<PlaceItem>), PlacePlan)>,
    /// クリップを並べる部分の幅（表示範囲の計算用）
    pub area_w: f32,
    /// ホイール 1 ノッチあたりのズーム倍率
    pub zoom_step: f32,
    /// ホイールで上下に移動し、Shift (Alt) + ホイールで左右に移動する（環境設定。オフなら逆）
    pub wheel_vertical: bool,
    /// 現在時刻の入力中の文字列
    tc_edit: Option<String>,
    /// 時刻の入力欄に次のフレームでフォーカスを移す
    tc_focus: bool,
    /// 前のフレームの配置（自己テストで画面上の位置を求める）
    pub geom: Option<Geom>,
    /// 編集拡張: 展開したトラック・値のグラフ
    pub kf: crate::keyframe_ui::KfState,
    /// 「長さを指定」の画面
    pub length: crate::length_ui::LengthUi,
    /// 自己テスト: このクリップを描いた枠を `probe_rect` に残す（前のフレームの描画の位置を確かめる）
    pub probe: Option<String>,
    pub probe_rect: Option<Rect>,
    /// 自己テスト: `probe_ids` のクリップを描いた枠を全部 `probe_rects` に残す（リンクしたクリップがそろって描かれるか）
    pub probe_ids: Vec<String>,
    pub probe_rects: Vec<(String, Rect)>,
    /// 自己テスト: `probe_ids` のクリップに描いたずれの数字の枠
    pub probe_offsets: Vec<(String, Rect)>,
    /// 自己テスト: 前のフレームでタイムラインを描くのにかかった時間（秒）
    pub ui_secs: f64,
    /// 自己テスト: 波形を実サンプルで描いたクリップの数（毎フレーム数え直す）
    pub probe_detail: u32,
    /// ドラッグを離して操作を確定した回数（自己テストで離したフレームを知る）
    pub releases: u32,
    /// 映像のクリップのサムネイル（表示するか。環境設定 `timeline_thumbs` を main.rs が毎フレーム写す）
    pub thumbs: crate::thumbs::Thumbs,
    pub show_thumbs: bool,
    /// アニメーションのクリップの小さな絵
    pictures: crate::animation_ui::Pictures,
    /// 「インターレース解除」をクリップへドロップした: この素材の映像の設定の画面を開く (main.rs が取り出す)
    pub open_source: Option<String>,
    /// 別の OS の窓から運んでいる素材・エフェクトの、この窓の中での位置と、離したか (main.rs が毎フレーム入れる)。
    /// Windows では押した窓がマウスをつかむので、別窓のタイムラインには egui のドラッグ&ドロップが届かない
    pub ext_drag: Option<(Pos2, bool)>,
}

/// ファイルをタイムラインへドラッグしている間に出す、置くクリップの枠の中身: ポインターの横の札と、置くもの (ファイルの順。
/// 映像・音声のクリップの数と長さ。置く所は素材パネルからと同じく `state::plan_placement` で決める)
#[derive(Clone, Debug, PartialEq)]
pub struct DropGhost {
    pub label: String,
    pub items: Vec<PlaceItem>,
}

impl Default for DropGhost {
    /// 長さの分からない素材（素材パネルで情報がないときと同じ 5 秒の映像）
    fn default() -> Self {
        Self { label: tr!("素材").into(), items: vec![PlaceItem { label: tr!("素材").into(), video: 1, audio: 0, dur: Rational::integer(5) }] }
    }
}

/// タイムラインの画面上の配置
#[derive(Clone, Debug, Default)]
pub struct Geom {
    pub area_left: f32,
    pub top: f32,
    pub view_start: f64,
    pub px_per_sec: f64,
    /// (トラック ID, 行の上端, 高さ)。区画の外（スクロールで見えない）の行も入る
    pub rows: Vec<(String, f32, f32)>,
    /// クリップを並べる部分の右端と、トラックの部分の下端
    pub right: f32,
    pub bottom: f32,
    /// 映像・音声の区画の上下（行が見えている範囲）
    pub sections: Vec<(f32, f32)>,
    /// ファイルを直接落として置くときの吸い付き先（`snap_points`）と、吸い付くか（スナップが有効で Alt を押していない）
    pub snaps: Vec<f64>,
    pub snap_on: bool,
    /// タイムラインのフレームレート（吸い付かないときはフレームの区切りへ）
    pub fps: f64,
    /// タイムラインの部分の全体（目盛り・トラックの見出しも含む。値のグラフは除く）。素材を落とせる範囲
    pub rect: Option<Rect>,
    /// `rows` の各行の区画 (`sections` の番号)。縦に送って隠れた行の座標はほかの区画に重なるので、当たりを見るときに使う
    pub row_sections: Vec<usize>,
    /// トラックの外の空き (種類, 上端, 下端): 映像の区画の一番上の映像トラックより上と、音声の区画の一番下の音声トラックより下。
    /// 素材をここへ落とすと、その種類のトラックを新しく足して置く
    pub empty: Vec<(TrackKind, f32, f32)>,
}

impl Geom {
    pub fn x_of(&self, t: f64) -> f32 {
        self.area_left + ((t - self.view_start) * self.px_per_sec) as f32
    }
    /// トラックの行の縦の中央
    pub fn row_y(&self, track_id: &str) -> Option<f32> {
        self.rows.iter().find(|r| r.0 == track_id).map(|r| r.1 + r.2 / 2.0)
    }
    /// 目盛りの縦の中央
    pub fn ruler_y(&self) -> f32 {
        self.top + RULER_H / 2.0
    }
    /// 素材を落としたときに置く所（素材パネルからのドラッグとファイルの直接ドロップで共用。表示も離したときもこれを使う）。
    /// 画面の位置がタイムラインの部分（`rect`。トラックの見出し・目盛りの上も）なら、置く時刻・吸い付いた先の時刻（吸い付かなければ None）・
    /// 落とした行（見えている行のトラック、トラックの外の空き (`empty`) なら新しいトラック、どちらでもなければ Any）。
    /// 時刻は 0 より前（見出しの上など）なら 0 にし、近くの吸い付き先（開始点・クリップの端・再生位置・マーカーなど）か、フレームの区切りへ
    pub fn drop_target(&self, p: Pos2) -> Option<(f64, Option<f64>, DropRow)> {
        if !self.rect.is_some_and(|r| r.contains(p)) {
            return None;
        }
        let raw = (self.view_start + (p.x - self.area_left) as f64 / self.px_per_sec).max(0.0);
        let (t, s) = place_time(&self.snaps, self.snap_on, raw, self.px_per_sec, self.fps);
        // 行は自分の区画の中で見えている所だけ当たる
        let visible = |i: usize, y: f32| match self.row_sections.get(i).and_then(|s| self.sections.get(*s)) {
            Some((a, b)) => y >= *a && y < *b,
            None => self.sections.iter().any(|(a, b)| y >= *a && y < *b),
        };
        let row = match self.rows.iter().enumerate().find(|(i, r)| p.y >= r.1 && p.y < r.1 + r.2 && visible(*i, p.y)) {
            Some((_, r)) => DropRow::Track(r.0.clone()),
            None => self.empty.iter().find(|(_, a, b)| p.y >= *a && p.y < *b).map(|e| DropRow::New(e.0)).unwrap_or_default(),
        };
        Some((t, s, row))
    }
    /// `drop_target` の置く時刻と行（ファイルを落としたとき）
    pub fn drop_at(&self, p: Pos2) -> Option<(f64, DropRow)> {
        self.drop_target(p).map(|(t, _, row)| (t, row))
    }
}

/// 素材をタイムラインに置くときの吸い付き先: 開始点 0・再生位置・クリップの端（`except` のクリップは除く）・マーカー・イン・アウト
pub fn snap_points(doc: &Doc, except: &str) -> Vec<f64> {
    snap_points_except(doc, &[except.to_string()])
}

/// 吸い付き先（`except` のクリップの端は除く。トリムで一緒に動くクリップ全部）
pub fn snap_points_except(doc: &Doc, except: &[String]) -> Vec<f64> {
    snap_points_by(doc, |id| {
        let own = except.iter().any(|x| x == id);
        (own, own)
    })
}

/// 吸い付き先（`moves` はクリップの頭・末尾が一緒に動くか。動く端は除く）
fn snap_points_by(doc: &Doc, moves: impl Fn(&str) -> (bool, bool)) -> Vec<f64> {
    let mut v = vec![0.0, doc.position()];
    for t in &doc.seq().tracks {
        for c in &t.clips {
            let (head, tail) = moves(&c.id);
            if !head {
                v.push(c.start.as_f64());
            }
            if !tail {
                v.push(c.end().as_f64());
            }
        }
    }
    v.extend(doc.seq().markers.iter().map(|m| m.time.as_f64()));
    v.extend(doc.in_point);
    v.extend(doc.out_point);
    v
}

/// 吸い付く距離（秒）。1 秒が SNAP_FULL_PPS 画素までは画面で SNAP_PX（今までどおり）、それより拡大すると画素で
/// SNAP_PX × √(SNAP_FULL_PPS / 拡大) に狭め（拡大 4 倍で半分）、SNAP_MIN_PX を下限にする。拡大するほど吸い付きが弱くなり、
/// 吸い付き先のすぐ近く（数フレームずらした所）にも置ける。クリップの移動・トリム・再生位置・マーカー・素材を置くときで共通
pub fn snap_range(pps: f64) -> f64 {
    let pps = pps.max(1e-9);
    let px = if pps <= SNAP_FULL_PPS { SNAP_PX as f64 } else { (SNAP_PX as f64 * (SNAP_FULL_PPS / pps).sqrt()).max(SNAP_MIN_PX) };
    px / pps
}

/// 再生位置をつかんで端に当てたときの、表示を送る速さ（1 秒に表示の幅の何倍か。+ は後ろへ）。
/// 端から離すほど速くなり、`EDGE_SCROLL_MAX` で頭打ち
fn edge_scroll(x: f32, left: f32, right: f32) -> f64 {
    let over = if x < left + 4.0 { x - (left + 4.0) } else { (x - (right - 4.0)).max(0.0) } as f64;
    (over / 120.0).clamp(-1.0, 1.0) * EDGE_SCROLL_MAX
}

/// 素材を置く時刻: 吸い付きが有効で、`raw` から `snap_range` 未満の吸い付き先があれば一番近いもの（と、その時刻）、
/// なければフレームの区切りへ丸めた時刻
pub fn place_time(snaps: &[f64], enabled: bool, raw: f64, pps: f64, fps: f64) -> (f64, Option<f64>) {
    let snap_px = snap_range(pps);
    if enabled {
        if let Some((s, _)) = snaps.iter().map(|s| (*s, (s - raw).abs())).filter(|(_, d)| *d < snap_px).min_by(|a, b| a.1.total_cmp(&b.1)) {
            return (s, Some(s));
        }
    }
    ((raw * fps).round().max(0.0) / fps, None)
}

/// Alt キーを押しているか（OS から取る。ファイルをウィンドウへドラッグしている間はキーの状態がウィンドウに届かないため）
#[cfg(windows)]
fn os_alt_down() -> bool {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetAsyncKeyState(vk: i32) -> i16;
    }
    const VK_MENU: i32 = 0x12;
    // SAFETY: 引数は仮想キーコードだけ
    (unsafe { GetAsyncKeyState(VK_MENU) } as u16 & 0x8000) != 0
}

#[cfg(not(windows))]
fn os_alt_down() -> bool {
    false
}

/// マルチカメラのアングルごとの色（プレイヤーと同じ）
pub fn angle_color(i: usize) -> Color32 {
    const C: [(u8, u8, u8); 12] = [
        (230, 80, 80),
        (80, 160, 230),
        (90, 200, 110),
        (230, 190, 60),
        (180, 100, 220),
        (60, 200, 200),
        (240, 130, 50),
        (150, 150, 150),
        (220, 90, 160),
        (120, 120, 230),
        (160, 200, 60),
        (200, 150, 110),
    ];
    let (r, g, b) = C[i % C.len()];
    Color32::from_rgb(r, g, b)
}

fn clip_color(doc: &Doc, c: &Clip, kind: TrackKind) -> Color32 {
    let p = &doc.editor.project;
    match &c.source {
        // 音声トラックのグループは音声の色
        ClipSource::Sequence { .. } if kind == TrackKind::Audio => Color32::from_rgb(60, 145, 100),
        ClipSource::Sequence { timeline_id, angle_id, .. } => {
            match angle_id {
                Some(a) => p.sequence(timeline_id).and_then(|s| s.angle_index(a)).map(angle_color).unwrap_or(Color32::GRAY).gamma_multiply(0.8),
                // 普通のネスト
                None => Color32::from_rgb(200, 150, 60),
            }
        }
        ClipSource::Text { .. } => Color32::from_rgb(150, 95, 190),
        ClipSource::Animation { .. } => Color32::from_rgb(196, 92, 128),
        ClipSource::Media { media_id, .. } => {
            let still = p.media(media_id).and_then(|m| m.info.as_ref()).and_then(|i| i.video.as_ref()).is_some_and(|v| v.still);
            match (kind, still) {
                (TrackKind::Audio, _) => Color32::from_rgb(60, 145, 100),
                (_, true) => Color32::from_rgb(55, 140, 150),
                _ => Color32::from_rgb(70, 110, 185),
            }
        }
    }
}

/// マーカーの色（名前 → 色。None は黄色）
/// 定規の目盛り 1 本。`level`: 2 = 時刻の文字を付ける大きい目盛り、1 = 中くらい、0 = 小さい
#[derive(Debug, Clone, PartialEq)]
pub struct Tick {
    pub t: f64,
    pub level: u8,
    pub label: String,
}

/// 定規の目盛り（時刻 t0〜t1、1 秒 `pps` 画素）。
/// 文字を付ける間隔は 90 画素以上になる最小の区切り（1・2・5・10 フレーム、0.5 秒、1・2・5・10・15・30 秒、1・2・5・10・15・30 分、1 時間）。
/// その間を、6 画素以上あける細かい目盛りで分ける（フレーム単位まで拡大すると 1 フレームごと）
/// `sr` (音声をサンプル単位で動かす設定のときのタイムラインのサンプリングレート) があり、1 フレームが SUB_FRAME_PX 画素以上に
/// 広がるほど拡大したら、フレームの中をサンプル数の目盛りで分ける (`sample_ticks`)
pub fn ruler_ticks(fps: f64, pps: f64, t0: f64, t1: f64, sr: Option<f64>) -> Vec<Tick> {
    if !(fps > 0.0 && pps > 0.0 && t1 > t0) {
        return Vec::new();
    }
    let fr = 1.0 / fps;
    if let Some(sr) = sr.filter(|&sr| sr >= 1.0) {
        if fr * pps >= SUB_FRAME_PX {
            return sample_ticks(fps, sr, pps, t0, t1);
        }
    }
    // 区切りの候補（秒）。フレームの候補は、フレームの長さの倍数
    let mut cands: Vec<f64> = [1.0, 2.0, 5.0, 10.0].iter().map(|n| n * fr).filter(|&s| s < 0.5).collect();
    if (fps / 2.0 - (fps / 2.0).round()).abs() < 1e-6 {
        cands.push(0.5);
    }
    cands.extend([1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0, 300.0, 600.0, 900.0, 1800.0, 3600.0]);
    let major = cands.iter().copied().find(|&s| s * pps >= 90.0).unwrap_or(3600.0);
    // 細かい目盛り: 大きい目盛りを割り切れる候補のうち、6 画素以上あく最小のもの。フレームより細かくはしない
    let divides = |big: f64, small: f64| {
        let r = big / small;
        r > 1.5 && (r - r.round()).abs() < 1e-6
    };
    // 秒の区切りを分ける 0.1・0.25・0.5 秒は、フレームの区切りと重なるとき (60 フレームで 0.1 秒 = 6 フレームなど)、
    // またはフレームレートが整数でない (29.97 など。フレームでは割り切れない) ときに使う
    let fits = |x: f64| {
        let f = x * fps;
        (f - f.round()).abs() < 1e-6 || (fps - fps.round()).abs() > 1e-6
    };
    let mut sub_cands = cands.clone();
    sub_cands.extend([0.1, 0.25, 0.5].into_iter().filter(|&x| fits(x) && !cands.iter().any(|c| (c - x).abs() < 1e-9)));
    sub_cands.sort_by(f64::total_cmp);
    let subs: Vec<f64> = sub_cands.into_iter().filter(|&s| s < major && divides(major, s) && s * pps >= 6.0).collect();
    let minor = subs.first().copied();
    // 中くらいの目盛り: 細かい目盛りより大きく、大きい目盛りを割り切れる候補（細かい目盛りの 2 倍以上）
    let mid = minor.and_then(|m| subs.iter().copied().find(|&s| s > m * 1.5 && divides(s, m) && s * pps >= 20.0));
    let base = minor.unwrap_or(major);
    let k0 = (t0 / base).floor() as i64;
    let k1 = (t1 / base).ceil() as i64;
    let mut v = Vec::new();
    for k in k0.max(0)..=k1 {
        let t = k as f64 * base;
        let is = |step: f64| {
            let r = t / step;
            (r - r.round()).abs() < 1e-6
        };
        let level = if is(major) {
            2
        } else if mid.is_some_and(is) {
            1
        } else {
            0
        };
        let label = if level == 2 {
            if major < 1.0 {
                fmt_tc(t, fps)
            } else {
                let s = t.round() as i64;
                format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
            }
        } else {
            String::new()
        };
        v.push(Tick { t, level, label });
    }
    v
}

/// 表示中のフレーム（`pos` を含むフレーム）の、頭と次のフレームの頭の時刻。目盛り `ticks`（`ruler_ticks`）が
/// フレーム単位（かサンプル単位）になるまで拡大したときだけ
fn current_frame(pos: f64, fps: f64, ticks: &[Tick]) -> Option<(f64, f64)> {
    let fine = ticks.windows(2).any(|w| (w[1].t - w[0].t) * fps < 1.0 + 1e-6);
    let f = crate::state::frame_of(pos, fps) as f64;
    fine.then(|| (f / fps, (f + 1.0) / fps))
}

/// 1 フレームがこの画素数以上に広がったら、フレームの中にサンプル数の目盛りを出す
const SUB_FRAME_PX: f64 = 180.0;

/// フレームより細かい目盛り（サンプル単位まで拡大したとき）。フレームの頭は今までどおりタイムコードの大きい目盛り。
/// その間を 1・2・5・10・20・50… サンプルの区切りで分け、文字を付ける区切り（120 画素以上あく最小のもの）には
/// フレームの頭から何サンプル後ろか (+400 サンプル) を付ける。細かい目盛り・中くらいの目盛りは `ruler_ticks` と同じ決め方
/// （6 画素・20 画素以上あく、文字の区切りを割り切れる最小のもの）。サンプルの目盛りはサンプルの区切り（時刻 0 から数えて）に置く
fn sample_ticks(fps: f64, sr: f64, pps: f64, t0: f64, t1: f64) -> Vec<Tick> {
    let frame_samples = sr / fps;
    let px = |n: f64| n / sr * pps;
    let cands = [1.0, 2.0, 5.0, 10.0, 20.0, 50.0, 100.0, 200.0, 500.0, 1000.0, 2000.0, 5000.0, 10000.0];
    let major = cands.iter().copied().find(|&n| px(n) >= 120.0 && n < frame_samples * 0.75);
    let divides = |big: f64, small: f64| small < big && (big / small - (big / small).round()).abs() < 1e-9;
    let minor = major.and_then(|m| cands.iter().copied().find(|&n| (n == m || divides(m, n)) && px(n) >= 6.0));
    let mid = match (major, minor) {
        (Some(m), Some(mi)) => cands.iter().copied().find(|&n| n > mi * 1.5 && divides(m, n) && divides(n, mi) && px(n) >= 20.0),
        _ => None,
    };
    let mut v = Vec::new();
    // フレームの頭
    let f0 = (t0 * fps).floor().max(0.0) as i64;
    let f1 = (t1 * fps).ceil() as i64;
    for f in f0..=f1 {
        let t = f as f64 / fps;
        v.push(Tick { t, level: 2, label: fmt_tc(t, fps) });
    }
    if let (Some(major), Some(base)) = (major, minor) {
        let n0 = (t0 * sr / base).floor().max(0.0) as i64;
        let n1 = (t1 * sr / base).ceil() as i64;
        for k in n0..=n1 {
            let n = k as f64 * base;
            let t = n / sr;
            // フレームの頭の近く (3 画素未満) はフレームの目盛りだけ
            let f = (t * fps + 1e-9).floor();
            let fs = f / fps;
            let fe = (f + 1.0) / fps;
            if (t - fs) * pps < 3.0 || (fe - t) * pps < 3.0 {
                continue;
            }
            let on = |step: f64| (n / step - (n / step).round()).abs() < 1e-6;
            let level = if on(major) {
                2
            } else if mid.is_some_and(on) {
                1
            } else {
                0
            };
            // 文字は、フレームの頭の文字 (タイムコード) と重ならない所だけ
            let label = if level == 2 && (t - fs) * pps >= 90.0 && (fe - t) * pps >= 80.0 {
                tf!("+{} サンプル", ((t - fs) * sr).round() as i64)
            } else {
                String::new()
            };
            v.push(Tick { t, level, label });
        }
    }
    v.sort_by(|a, b| a.t.total_cmp(&b.t));
    v
}

pub fn marker_color(name: Option<&str>) -> Color32 {
    let n = name.unwrap_or("yellow");
    lemonteavideo_core::MARKER_COLORS.iter().find(|c| c.0 == n).map(|c| Color32::from_rgb(c.1[0], c.1[1], c.1[2])).unwrap_or(Color32::from_rgb(255, 205, 0))
}

/// 今のタイムラインのタイムコードをドロップフレームで数えるか（App が毎フレーム今のタイムラインの設定から決める。
/// `fmt_tc`・`parse_tc` は、これが true でレートが 30/1.001・60/1.001 のときだけドロップフレームにする）
static DROP_FRAME: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_drop_frame(on: bool) {
    DROP_FRAME.store(on, std::sync::atomic::Ordering::Relaxed);
}

fn drop_frame() -> bool {
    DROP_FRAME.load(std::sync::atomic::Ordering::Relaxed)
}

/// 入力された時刻を秒に（タイムコードは今のタイムラインのドロップフレームの設定で読む）
pub fn parse_tc(s: &str, fps: f64, now: f64) -> Option<f64> {
    lemonteavideo_ui::parse_tc_df(s, fps, now, drop_frame())
}

/// 秒をタイムコード `HH:MM:SS:FF` に（ドロップフレームなら `HH:MM:SS;FF`）。29.97 などは 1 秒 30 フレームで数える
pub fn fmt_tc(t: f64, fps: f64) -> String {
    let r = lemonteavideo_ui::fps_rational(fps);
    lemonteavideo_core::time::timecode((t * r.as_f64()).round() as i64, r, drop_frame())
}

/// ドラッグで動かす量・変わる長さの表示: タイムコードに正負を付ける (+00:00:01:12 / -00:00:00:05。動かしていなければ符号なし)。
/// フレームの区切りでない量 (音声をサンプル単位で動かすとき) は秒も添える
pub fn fmt_delta(d: f64, fps: f64) -> String {
    let fr = d * fps;
    if fr.round() == 0.0 && fr.abs() < 1e-6 {
        return fmt_tc(0.0, fps);
    }
    let sign = if d < 0.0 { "-" } else { "+" };
    let mut s = format!("{sign}{}", fmt_tc(d.abs(), fps));
    if (fr - fr.round()).abs() > 1e-3 {
        s += &tf!(" ({sign}{:.4} 秒)", d.abs());
    }
    s
}

impl TimelineUi {
    /// 別のプロジェクトに替わる: 操作の途中のもの・前のプロジェクトのクリップとトラックを指すものを捨てる（高さなどの見た目は残す）
    pub fn leave_project(&mut self) {
        self.drag = None;
        self.snaps.clear();
        self.ctx_clip = None;
        self.ctx_gap = None;
        self.ctx_tr = None;
        self.bar = None;
        self.scroll_v = 0.0;
        self.scroll_a = 0.0;
        self.file_ghost = None;
        self.ghost_plan = None;
        self.tc_edit = None;
        self.geom = None;
        self.open_source = None;
        self.ext_drag = None;
        self.kf.leave_project();
        self.length.close();
    }

    fn check_drag_tracks(&mut self, doc: &Doc) {
        let tracks = &doc.seq().tracks;
        if !self.drag_tracks.iter().eq(tracks.iter().map(|t| &t.id)) {
            self.drag = None;
            self.drag_tracks = tracks.iter().map(|t| t.id.clone()).collect();
        }
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, doc: &mut Doc, msg: &mut Option<String>, waves: &crate::waves::Waves) {
        let t0 = std::time::Instant::now();
        self.ui_inner(ui, doc, msg, waves);
        self.ui_secs = t0.elapsed().as_secs_f64();
    }

    fn ui_inner(&mut self, ui: &mut egui::Ui, doc: &mut Doc, msg: &mut Option<String>, waves: &crate::waves::Waves) {
        // ロックしたトラックのクリップは選べない（範囲選択・すべて選択などで入っても外す）
        doc.drop_locked_selection();
        // ドラッグの途中で、取り消し・AI の編集などでトラックが増減・入れ替わったら、ドラッグをやめる
        self.check_drag_tracks(doc);
        let full = ui.available_rect_before_wrap();
        // 編集拡張: 値のグラフを出しているときは下に場所を取る
        let ext = doc.seq().settings.edit_extended;
        // 高さは最大 GRAPH_H、タイムラインの高さの 45% まで（低すぎるときは出さない）
        let gh = (full.height() * 0.45).min(crate::keyframe_ui::GRAPH_H);
        let graph_on = ext && self.kf.graph_valid(doc) && gh >= 100.0;
        let (rect, graph_rect) = if graph_on {
            let gy = full.bottom() - gh;
            (Rect::from_min_max(full.min, pos2(full.right(), gy)), Some(Rect::from_min_max(pos2(full.left(), gy), full.max)))
        } else {
            (full, None)
        };
        let resp = ui.allocate_rect(rect, Sense::click_and_drag());
        let graph_resp = graph_rect.map(|gr| ui.allocate_rect(gr, Sense::hover()));
        let painter = ui.painter_at(rect);
        let pal = Pal::of(ui);
        painter.rect_filled(rect, 0.0, pal.gray(24));
        let fps = doc.fps().as_f64();
        let pos = doc.position();
        let area_left = rect.left() + HEADER_W;
        // 右に縦のスクロールバー、下に横のスクロールバー
        let right = rect.right() - SB;
        let tracks_bottom = rect.bottom() - SB;
        let area_w = (right - area_left).max(10.0);
        self.area_w = area_w;
        let (vh, ah) = (if self.video_h > 0.0 { self.video_h } else { VIDEO_H }, if self.audio_h > 0.0 { self.audio_h } else { AUDIO_H });
        let top = rect.top() + RULER_H;
        // 映像と音声の区画（境目は割合で持つ）
        let split = if self.split > 0.0 {
            self.split
        } else {
            // 境目を動かしていないとき: 映像のトラックが全部入るならその高さ、入らなければ半分以内で行の切れ目 (一番上の行が半分隠れないように)
            let full_h = (tracks_bottom - top).max(1.0);
            let n = |k: TrackKind| doc.seq().tracks.iter().filter(|t| t.kind == k).count() as f32;
            let (need_v, need_a, half) = (n(TrackKind::Video) * vh, n(TrackKind::Audio) * ah, full_h * 0.5 - DIV / 2.0);
            if need_v <= half || vh > half {
                0.5
            } else if need_v + need_a + DIV <= full_h {
                (need_v + DIV / 2.0) / full_h
            } else {
                ((half / vh).floor() * vh + DIV / 2.0) / full_h
            }
        };
        let div_y = (top + (tracks_bottom - top) * split).clamp(top + 24.0, (tracks_bottom - 24.0).max(top + 24.0));
        let sec_v = Rect::from_min_max(pos2(rect.left(), top), pos2(right, div_y - DIV / 2.0));
        let sec_a = Rect::from_min_max(pos2(rect.left(), div_y + DIV / 2.0), pos2(right, tracks_bottom));

        // ---- ホイール: 横移動・拡大縮小・縦移動 ----
        // ホイールだけ: 横に移動 / Ctrl + ホイール: 拡大縮小 (再生中は再生位置を中心に、止めているときはポインターの位置を中心に) /
        // Shift (または Alt) + ホイール: ポインターのある区画を縦に移動。
        // 環境設定 (`wheel_vertical`) で、ホイールだけを縦の移動・Shift (Alt) + ホイールを横の移動に入れ替えられる。
        // egui は Shift を押したホイールを横方向の量に、Alt を押したものを縦方向の量に、Ctrl を押したものを拡大の量 (zoom_delta) にする。
        // キーフレームの行・区画の境目・スクロールバーは上に重ねた別の部品で、その上では `resp.hovered()` にならない。
        // 同じ層でポインターが中にあれば効かせる (メニューなど別の層の下と、ほかの部品を押している間は効かせない)
        let free = ui.is_enabled() && !ui.input(|i| i.pointer.any_down());
        let over = |r: &egui::Response| r.hovered() || (free && r.contains_pointer());
        // 値のグラフは時間の軸がタイムラインと同じ。縦に動かすものはないので、ホイールはいつも横の移動
        let on_graph = graph_resp.as_ref().is_some_and(over);
        if on_graph || over(&resp) {
            let (scroll, shift, alt, zoom) = ui.input(|i| (i.smooth_scroll_delta, i.modifiers.shift, i.modifiers.alt, i.zoom_delta()));
            let d = scroll.y + scroll.x;
            // 1 ノッチ (40) あたり zoom_step 倍。無段階ホイールの細かい回転は細かく効く
            let step = self.zoom_step.max(1.01) as f64;
            if d != 0.0 {
                if !on_graph && (alt || shift) != self.wheel_vertical {
                    // Shift のときは横方向の量になっているので、合計を縦の量として使う
                    let py = ui.input(|i| i.pointer.hover_pos()).map(|p| p.y).unwrap_or(div_y);
                    if py < div_y {
                        self.scroll_v += d;
                    } else {
                        self.scroll_a -= d;
                    }
                } else {
                    // 1 ノッチで表示幅の 1/10 (下へ回すと後ろへ)
                    doc.view_start -= (d / 40.0 * area_w * 0.1) as f64 / doc.px_per_sec;
                }
            }
            if zoom != 1.0 {
                // Ctrl + ホイール (egui の拡大の量: 1 ノッチで exp(40 / 200)) も、1 ノッチ zoom_step 倍に合わせる
                let notches = (zoom as f64).ln() / 0.2;
                let at_x = ui.input(|i| i.pointer.hover_pos()).map(|p| (p.x - area_left) as f64);
                doc.zoom_view(step.powf(notches).clamp(0.2, 5.0), area_w as f64, at_x);
            }
        }
        // 拡大の上限 (音声をサンプル単位で動かす設定をオフにしたら、超えていた分を戻す)
        doc.clamp_zoom(area_w as f64);
        // 再生中は再生位置を追う
        let view_len = area_w as f64 / doc.px_per_sec;
        if doc.playing && (pos < doc.view_start || pos > doc.view_start + view_len * 0.95) {
            doc.view_start = pos - view_len * 0.05;
        }
        doc.view_start = doc.view_start.max(0.0);
        let (vs, pps) = (doc.view_start, doc.px_per_sec);
        let x_of = |t: f64| area_left + ((t - vs) * pps) as f32;
        let t_of = |x: f32| vs + (x - area_left) as f64 / pps;

        // ---- トラックの行（映像の区画は V1 が下端で、上のトラックほど上。音声の区画は A1 が上端） ----
        let proj = doc.shared();
        let seq = proj.sequence(&doc.seq_id).expect("タイムライン");
        let mut rows: Vec<(usize, f32, f32)> = Vec::new(); // (トラック番号, y, 高さ)
        let vids: Vec<usize> = (0..seq.tracks.len()).filter(|&i| seq.tracks[i].kind == TrackKind::Video).collect();
        let auds: Vec<usize> = (0..seq.tracks.len()).filter(|&i| seq.tracks[i].kind == TrackKind::Audio).collect();
        // 編集拡張: クリップを展開したトラックは、クリップの行の下に、そのクリップの値ごとの行（キーフレーム）を出す
        // インスペクターの「キーフレームの行で見る」
        if ext {
            self.kf.take_request(seq, ui.input(|i| i.time));
        }
        self.kf.prune(seq);
        let expanded = self.kf.expanded.clone();
        let reveal = self.kf.reveal.take();
        let kf_open_of = |i: usize| crate::keyframe_ui::open_clip(&expanded, seq, i).map(|c| c.id.clone()).unwrap_or_default();
        let kf = &self.kf;
        let lane_params = |i: usize| -> Vec<crate::keyframe_ui::Lane> {
            match crate::keyframe_ui::open_clip(&expanded, seq, i).filter(|_| ext) {
                Some(c) => kf.lanes_for(seq, i, c),
                None => Vec::new(),
            }
        };
        let lane_hs = |i: usize| -> Vec<f32> {
            let id = kf_open_of(i);
            lane_params(i).iter().map(|l| kf.lane_height(&id, l)).collect()
        };
        let lane_h = |i: usize| lane_hs(i).iter().sum::<f32>();
        // 映像のトラックを展開したとき: 行は下へ伸びるので、クリップの行が区画の上に隠れないようスクロールする
        if let Some(id) = reveal {
            let mut acc = 0.0;
            for &i in vids.iter() {
                let prev = acc;
                acc += vh + lane_h(i);
                if seq.tracks[i].id == id {
                    // クリップの行が上に隠れないように。入るなら行の下の端も区画の中に（`prev` 以下）
                    let lo = acc - sec_v.height();
                    self.scroll_v = if lo <= prev { self.scroll_v.clamp(lo, prev) } else { lo };
                }
            }
        }
        let (total_v, total_a) = (vids.iter().map(|&i| vh + lane_h(i)).sum::<f32>(), auds.iter().map(|&i| ah + lane_h(i)).sum::<f32>());
        self.scroll_v = self.scroll_v.clamp(0.0, (total_v - sec_v.height()).max(0.0));
        self.scroll_a = self.scroll_a.clamp(0.0, (total_a - sec_a.height()).max(0.0));
        // 一番上の映像トラックの上端と、一番下の音声トラック (と値の行) の下端。その外の区画の空きに落とすと新しいトラック
        let (video_top, audio_bottom) = (sec_v.bottom() - total_v + self.scroll_v, sec_a.top() + total_a - self.scroll_a);
        let mut empty = Vec::new();
        if video_top > sec_v.top() + 1.0 {
            empty.push((TrackKind::Video, sec_v.top(), video_top));
        }
        if audio_bottom < sec_a.bottom() - 1.0 {
            empty.push((TrackKind::Audio, audio_bottom, sec_a.bottom()));
        }
        let empty_of = |k: TrackKind| empty.iter().find(|e| e.0 == k).map(|e| (e.1, e.2));
        // 新しいトラックの 1 本目の行の上端 (区画の外に出るときは区画の端に重ねる)
        let new_row_y = |k: TrackKind| if k == TrackKind::Video { (video_top - vh).max(sec_v.top()) } else { audio_bottom.min(sec_a.bottom() - ah) };
        // (トラック番号, 値, 行の上端, 行の高さ, 区画)
        let mut lanes: Vec<(usize, crate::keyframe_ui::Lane, f32, f32, Rect)> = Vec::new();
        let mut vrows: Vec<(usize, f32, f32)> = Vec::new();
        let mut acc = 0.0;
        for &i in vids.iter() {
            acc += vh + lane_h(i);
            let y = sec_v.bottom() - acc + self.scroll_v;
            let mut ly = y + vh;
            for (p, h) in lane_params(i).into_iter().zip(lane_hs(i)) {
                lanes.push((i, p, ly, h, sec_v));
                ly += h;
            }
            vrows.push((i, y, vh));
        }
        rows.extend(vrows.into_iter().rev());
        let mut acc = 0.0;
        for &i in auds.iter() {
            let y = sec_a.top() + acc - self.scroll_a;
            let mut ly = y + ah;
            for (p, h) in lane_params(i).into_iter().zip(lane_hs(i)) {
                lanes.push((i, p, ly, h, sec_a));
                ly += h;
            }
            rows.push((i, y, ah));
            acc += ah + lane_h(i);
        }
        // インスペクターから開いた見出しを、区画の上に来るようにスクロールする（次のフレームから）
        if let Some((cid, src)) = self.kf.scroll_to.take() {
            let hit = lanes.iter().find(|(ti, l, ..)| *l == crate::keyframe_ui::Lane::Head(src) && crate::keyframe_ui::open_clip(&expanded, seq, *ti).is_some_and(|c| c.id == cid));
            if let Some((ti, _, ly, _, sec)) = hit {
                let d = *ly - (sec.top() + 4.0);
                if seq.tracks[*ti].kind == TrackKind::Video {
                    self.scroll_v = (self.scroll_v - d).clamp(0.0, (total_v - sec_v.height()).max(0.0));
                } else {
                    self.scroll_a = (self.scroll_a + d).clamp(0.0, (total_a - sec_a.height()).max(0.0));
                }
            }
        }
        let sec_of = |ti: usize| if seq.tracks[ti].kind == TrackKind::Video { sec_v } else { sec_a };
        self.geom = Some(Geom {
            area_left,
            top: rect.top(),
            view_start: vs,
            px_per_sec: pps,
            rows: rows.iter().map(|&(i, y, h)| (seq.tracks[i].id.clone(), y, h)).collect(),
            right,
            bottom: tracks_bottom,
            sections: vec![(sec_v.top(), sec_v.bottom()), (sec_a.top(), sec_a.bottom())],
            row_sections: rows.iter().map(|&(i, ..)| (seq.tracks[i].kind == TrackKind::Audio) as usize).collect(),
            // ファイルを直接落とすとき: 素材パネルから置くときと同じ吸い付き先。Alt はドラッグ中もウィンドウに届かないので OS からも取る
            snaps: snap_points(doc, ""),
            snap_on: doc.snapping && !ui.input(|i| i.modifiers.alt) && !(self.file_hover.is_some() && os_alt_down()),
            fps,
            rect: Some(rect),
            empty: empty.clone(),
        });
        // 自己テスト用: ファイルをドラッグしている状態を作る（環境変数 LEMONTEAVIDEO_AUTOTEST_FILE_HOVER = クリップを並べる部分の左端からの画素数。
        // 一番下の映像トラックの行の上）。OS のドラッグは自己テストで起こせないため
        if self.file_hover.is_none() {
            if let Some(dx) = std::env::var("LEMONTEAVIDEO_AUTOTEST_FILE_HOVER").ok().and_then(|v| v.trim().parse::<f32>().ok()) {
                if let Some(&(_, y, h)) = vids.first().and_then(|v| rows.iter().find(|r| r.0 == *v)) {
                    self.file_hover = Some(pos2(area_left + dx, y + h / 2.0));
                }
            }
        }
        // 行は自分の区画の中で見えている所だけ当たる
        let row_at = |py: f32| rows.iter().find(|(i, y, h)| py >= *y && py < y + h && py >= sec_of(*i).top() && py < sec_of(*i).bottom()).map(|r| r.0);
        let clip_rect = |c: &Clip, y: f32, h: f32| Rect::from_min_max(pos2(x_of(c.start.as_f64()), y + 2.0), pos2(x_of(c.end().as_f64()), y + h - 2.0));

        // ---- トランジション（映像のトラックは映像の、音声のトラックは音声のもの）。クリップの上側に箱で出す ----
        if doc.selected_transitions.iter().any(|s| doc.transition_of(s).is_none()) {
            let v: Vec<TrSel> = doc.selected_transitions.iter().filter(|s| doc.transition_of(s).is_some()).cloned().collect();
            doc.selected_transitions = v;
        }
        let trs: Vec<TrObj> = doc
            .transitions()
            .into_iter()
            .map(|t| TrObj { mode: if t.prev.is_some() { 0 } else if t.sel.head { 1 } else { -1 }, sel: t.sel, ti: t.ti, anchor: t.anchor, dur: t.dur, max: t.max })
            .collect();
        // 画面上の箱（長さを変えている間は仮の長さで。細くてもつかめるよう 12px 以上）
        let tr_rect = |o: &TrObj, drag: &Option<Drag>| -> Option<Rect> {
            let (_, ry, rh) = *rows.iter().find(|r| r.0 == o.ti)?;
            let dur = match drag {
                Some(Drag::TrLen { sel, cur, .. }) if *sel == o.sel => *cur,
                // 一緒に選んでいるものも同じ長さになる (それぞれ入る長さまで)
                Some(Drag::TrLen { group, cur, moved: true, .. }) if group.contains(&o.sel) => cur.min(o.max),
                _ => o.dur,
            };
            let (a, b) = o.span(dur);
            let (mut x0, mut x1) = (x_of(a), x_of(b));
            let grow = 12.0 - (x1 - x0);
            if grow > 0.0 {
                match o.mode {
                    0 => {
                        x0 -= grow / 2.0;
                        x1 += grow / 2.0;
                    }
                    1 => x1 += grow,
                    _ => x0 -= grow,
                }
            }
            Some(Rect::from_min_max(pos2(x0, ry + 2.0), pos2(x1, ry + 2.0 + (rh - 4.0).min(20.0))))
        };
        // ポインターの下のトランジション（番号と、-1: 左の端 / 1: 右の端 / 0: 中）
        let tr_hit = |p: Pos2| -> Option<(usize, i32)> {
            let ti = row_at(p.y).filter(|&i| !seq.tracks[i].locked)?;
            trs.iter().enumerate().filter(|(_, o)| o.ti == ti).find_map(|(k, o)| {
                let r = tr_rect(o, &None)?;
                if !r.expand2(vec2(3.0, 0.0)).contains(p) {
                    return None;
                }
                let e = (r.width() * 0.3).min(7.0);
                let part = if p.x < r.left() + e && o.mode != 1 {
                    -1
                } else if p.x > r.right() - e && o.mode != -1 {
                    1
                } else {
                    0
                };
                Some((k, part))
            })
        };
        // 切れ目（接しているクリップの間）とクリップの端（隣に接するクリップがない所）にポインターを近づけると出る「+」:
        // 既定のトランジションを足す（端はフェードイン・フェードアウト）。(クリップ, 音声か, 頭か, ボタンの位置, 切れ目か)
        let plus_at = |p: Pos2| -> Option<(String, bool, bool, Rect, bool)> {
            let ti = row_at(p.y).filter(|&i| !seq.tracks[i].locked)?;
            let t = &seq.tracks[ti];
            let audio = t.kind == TrackKind::Audio;
            let (_, ry, _) = *rows.iter().find(|r| r.0 == ti)?;
            let cut = t.clips.windows(2).find_map(|w| {
                let has = if audio { w[1].audio_transition_in.is_some() } else { w[1].transition_in.is_some() };
                let x = x_of(w[1].start.as_f64());
                (w[0].end() == w[1].start && !has && (p.x - x).abs() <= 14.0).then(|| (w[1].id.clone(), audio, true, Rect::from_center_size(pos2(x, ry + 11.0), vec2(18.0, 18.0)), true))
            });
            if cut.is_some() {
                return cut;
            }
            // 端: ボタンはクリップの内側に置く（細いクリップには出さない）
            t.clips.iter().enumerate().find_map(|(ci, c)| {
                let (x0, x1) = (x_of(c.start.as_f64()), x_of(c.end().as_f64()));
                if x1 - x0 < 44.0 {
                    return None;
                }
                let (tin, tout) = if audio { (c.audio_transition_in, c.audio_transition_out) } else { (c.transition_in, c.transition_out) };
                let prev_adj = ci > 0 && t.clips[ci - 1].end() == c.start;
                let next_adj = t.clips.get(ci + 1).is_some_and(|n| n.start == c.end());
                if !prev_adj && tin.is_none() && p.x >= x0 - 4.0 && p.x <= x0 + 26.0 {
                    return Some((c.id.clone(), audio, true, Rect::from_center_size(pos2(x0 + 12.0, ry + 11.0), vec2(18.0, 18.0)), false));
                }
                if !next_adj && tout.is_none() && p.x <= x1 + 4.0 && p.x >= x1 - 26.0 {
                    return Some((c.id.clone(), audio, false, Rect::from_center_size(pos2(x1 - 12.0, ry + 11.0), vec2(18.0, 18.0)), false));
                }
                None
            })
        };

        // ---- 当たり判定 ----
        // 行の高さ全体で判定する（クリップの上下の余白も含む）。
        // クリップの上: 両端の EDGE_IN（クリップの幅の 1/4 まで。細いクリップは中を取り合わないよう端を狭く）で長さを変え、残りで移動。
        // クリップの外: EDGE_OUT 以内に端があれば（近い方の）長さを変える。隣のクリップと接している所は、ポインターがある側のクリップの端
        let hit = |p: Pos2| -> Option<(usize, usize, i32)> {
            let ti = row_at(p.y)?;
            if p.x < area_left {
                return None;
            }
            let t = &seq.tracks[ti];
            // ロックしたトラックのクリップは掴めない（クリックは空き部分と同じ）
            if t.locked {
                return None;
            }
            let (_, ry, rh) = *rows.iter().find(|r| r.0 == ti)?;
            for (ci, c) in t.clips.iter().enumerate() {
                let r = clip_rect(c, ry, rh);
                if p.x >= r.left() && p.x < r.right().max(r.left() + 1.0) {
                    let zone = if r.width() >= 12.0 { EDGE_IN.min(r.width() * 0.25) } else { 0.0 };
                    let part = if p.x < r.left() + zone {
                        -1
                    } else if p.x >= r.right() - zone {
                        1
                    } else {
                        0
                    };
                    return Some((ti, ci, part));
                }
            }
            let mut best: Option<(usize, i32, f32)> = None;
            for (ci, c) in t.clips.iter().enumerate() {
                let r = clip_rect(c, ry, rh);
                for (part, dist) in [(-1, r.left() - p.x), (1, p.x - r.right())] {
                    if dist > 0.0 && dist <= EDGE_OUT && best.is_none_or(|b| dist < b.2) {
                        best = Some((ci, part, dist));
                    }
                }
            }
            best.map(|(ci, part, _)| (ti, ci, part))
        };
        // 分割ツール: クリップの中だけ (端のすぐ外では切れない)
        let cut_fps = doc.fps();
        let cut_hit = |p: Pos2| {
            let at = Rational::from_frames(crate::state::frame_of(t_of(p.x), fps), cut_fps);
            hit(p).filter(|&(ti, ci, _)| seq.tracks[ti].clips[ci].start < at && at < seq.tracks[ti].clips[ci].end())
        };
        let pointer = ui.input(|i| i.pointer.hover_pos());
        let on_tracks = |p: Pos2| p.x >= area_left && p.x < right && p.y >= top && p.y < tracks_bottom;
        if self.drag.is_none() {
            if let Some(p) = pointer.filter(|p| rect.contains(*p)) {
                if doc.tool == Tool::Select && plus_at(p).is_some_and(|x| x.3.contains(p)) {
                    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                } else if let Some((_, part)) = tr_hit(p).filter(|_| doc.tool == Tool::Select) {
                    ui.ctx().set_cursor_icon(if part == 0 { CursorIcon::PointingHand } else { CursorIcon::ResizeHorizontal });
                } else {
                    match hit(p) {
                        _ if doc.tool == Tool::Razor => ui.ctx().set_cursor_icon(CursorIcon::Crosshair),
                        Some((_, _, -1 | 1)) => ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal),
                        Some(_) => ui.ctx().set_cursor_icon(CursorIcon::Move),
                        None => {}
                    }
                }
            }
        }

        // スナップ候補
        let make_snaps = snap_points;
        let snap_px = snap_range(pps);
        let snap = |snaps: &[f64], enabled: bool, t: f64| -> (f64, bool) {
            if !enabled {
                return (t, false);
            }
            match snaps.iter().map(|s| (*s, (s - t).abs())).filter(|(_, d)| *d < snap_px).min_by(|a, b| a.1.total_cmp(&b.1)) {
                Some((s, _)) => (s, true),
                None => (t, false),
            }
        };
        let fsnap = |t: f64| (t * fps).round() / fps;
        // 音声トラックのクリップをサンプル単位で動かす設定 (環境設定) のとき: 動かすものがどれも音声なら、サンプルの区切りへ
        let srate = doc.sample_rate() as f64;
        let ssnap = |t: f64| (t * srate).round() / srate;

        // 範囲のあるマーカーのアウト（目盛りの上）: マーカー ID とインの時刻。マーカーの頭・再生位置の方が近ければそちらを優先
        let marker_end_hit = |p: Pos2| -> Option<(String, f64)> {
            if p.y > rect.top() + RULER_H || p.x < area_left {
                return None;
            }
            let (m, d) = seq
                .markers
                .iter()
                .filter(|m| m.duration > Rational::ZERO)
                .map(|m| (m, (x_of(m.end().as_f64()) - p.x).abs()))
                .filter(|(_, d)| *d <= MARKER_PX)
                .min_by(|a, b| a.1.total_cmp(&b.1))?;
            let d_head = seq.markers.iter().map(|m| (x_of(m.time.as_f64()) - p.x).abs()).fold(f32::INFINITY, f32::min);
            let dp = (x_of(pos) - p.x).abs();
            (d < d_head && (dp > PLAYHEAD_PX || d < dp)).then(|| (m.id.clone(), m.time.as_f64()))
        };
        if self.drag.is_none() && doc.tool == Tool::Select && pointer.is_some_and(|p| marker_end_hit(p).is_some()) {
            ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
        }
        // 目盛り上のマーカー（再生位置の方が近いときは再生位置を優先: 目盛りのドラッグで再生位置を動かす）
        let marker_hit = |p: Pos2| -> Option<String> {
            if p.y > rect.top() + RULER_H {
                return None;
            }
            let (id, d) = seq.markers.iter().map(|m| (m, (x_of(m.time.as_f64()) - p.x).abs())).filter(|(_, d)| *d <= MARKER_PX).min_by(|a, b| a.1.total_cmp(&b.1)).map(|(m, d)| (m.id.clone(), d))?;
            let dp = (x_of(pos) - p.x).abs();
            (dp > PLAYHEAD_PX || d < dp).then_some(id)
        };
        // トラック `tis` の、時刻 t0〜t1 にかかるクリップ。リンクしているクリップも（Alt を押していればそのクリップだけ）
        let clips_of = |doc: &Doc, tis: &[usize], (t0, t1): (f64, f64), alt: bool| -> Vec<String> {
            let mut v: Vec<String> = Vec::new();
            let mut got = std::collections::HashSet::new();
            // リンクの印 → クリップ (1 つずつ探すと、クリップが数千個のとき囲む選択がとても重くなる)
            let mut links: std::collections::HashMap<&str, Vec<&str>> = Default::default();
            if !alt && doc.linked {
                for c in seq.tracks.iter().filter(|t| !t.locked).flat_map(|t| t.clips.iter()) {
                    if let Some(l) = &c.link {
                        links.entry(l).or_default().push(&c.id);
                    }
                }
            }
            for &ti in tis {
                for c in seq.tracks[ti].clips.iter().filter(|c| c.start.as_f64() < t1 && c.end().as_f64() > t0) {
                    let one = [c.id.as_str()];
                    for id in c.link.as_deref().and_then(|l| links.get(l)).map_or(&one[..], |v| &v[..]) {
                        if got.insert(*id) {
                            v.push(id.to_string());
                        }
                    }
                }
            }
            v
        };
        // 範囲（画面の矩形）にかかるクリップ。行は自分の区画の中で見えている所だけ (縦に送って隠れた行の座標は、ほかの区画に重なる)
        let clips_in = |doc: &Doc, r: Rect, alt: bool| -> Vec<String> {
            let seen: Vec<usize> = rows
                .iter()
                .filter(|&&(ti, ry, rh)| {
                    let sec = sec_of(ti);
                    let (y0, y1) = (ry.max(sec.top()), (ry + rh).min(sec.bottom()));
                    y0 < y1 && y1 > r.top() && y0 < r.bottom()
                })
                .map(|w| w.0)
                .collect();
            clips_of(doc, &seen, (t_of(r.left()), t_of(r.right())), alt)
        };
        // Shift+クリック: 起点のクリップからクリックしたクリップまで（時間はその両方を含む範囲、トラックは並び順で間の行すべて）
        let clips_between = |doc: &Doc, a: &str, b: &str, alt: bool| -> Option<Vec<String>> {
            let find = |id: &str| -> Option<(usize, f64, f64)> {
                let (ti, ci) = seq.find_clip(id)?;
                let c = &seq.tracks[ti].clips[ci];
                Some((rows.iter().position(|r| r.0 == ti)?, c.start.as_f64(), c.end().as_f64()))
            };
            let ((ra, a0, a1), (rb, b0, b1)) = (find(a)?, find(b)?);
            let tis: Vec<usize> = rows[ra.min(rb)..=ra.max(rb)].iter().map(|r| r.0).collect();
            // 端だけ接しているクリップは含めないよう、少し内側に
            Some(clips_of(doc, &tis, (a0.min(b0) + 1e-6, a1.max(b1) - 1e-6), alt))
        };

        // ---- 操作の開始 ----
        let (shift, ctrl, alt) = ui.input(|i| (i.modifiers.shift, i.modifiers.command, i.modifiers.alt));
        // 分割ツールで切る時刻: スナップがオン (Alt を押していない) で、再生位置の近くなら再生位置。`clip` のときは、再生位置がそのクリップの中にあるときだけ
        let razor_at = |doc: &Doc, x: f32, clip: Option<&Clip>| -> Rational {
            let (t, ph) = (t_of(x), doc.snap(doc.position()));
            let near = doc.snapping && !alt && (t - ph.as_f64()).abs() < snap_range(pps) && clip.is_none_or(|c| c.start < ph && ph < c.end());
            if near { ph } else { doc.snap(t) }
        };
        let razor = doc.tool == Tool::Razor;
        // 目盛りを押したら、離すのを待たずにその場でシークする (前は離したとき・ドラッグと決まったときだったので、再生中は
        // 押してもすぐには動かなかった)。押している間は再生位置をつかんだまま、動かせばスクラブ。マーカー・範囲のアウトの上は除く
        if self.drag.is_none() && resp.is_pointer_button_down_on() && ui.input(|i| i.pointer.primary_pressed()) {
            if let Some(p) = ui.input(|i| i.pointer.press_origin()) {
                if p.y < rect.top() + RULER_H && p.x >= area_left && p.x < right && marker_hit(p).is_none() && marker_end_hit(p).is_none() {
                    // 再生中に再生位置をマウスで動かしたら、再生を止める
                    doc.set_playing(false);
                    doc.seek(t_of(p.x));
                    self.drag = Some(Drag::Seek);
                }
            }
        }
        // 左ボタンのドラッグだけ (右・中のボタンでは動かさない)。分割ツールではドラッグにせず、押した所で切る (少し動いてもクリックと同じ)
        let started = resp.drag_started_by(egui::PointerButton::Primary);
        if started {
            self.grab_from = ui.input(|i| i.pointer.press_origin());
        }
        if razor && (resp.clicked() || (started && self.drag.is_none())) {
            // ハサミ: クリックした位置で分割（リンクしているクリップも）。Shift+クリックはすべてのトラックをまとめて
            let p0 = if started { ui.input(|i| i.pointer.press_origin()) } else { None };
            if let Some(p) = p0.or(resp.interact_pointer_pos()) {
                if shift && on_tracks(p) {
                    let at = razor_at(doc, p.x, None);
                    match doc.split_all_at(at) {
                        Ok(n) => *msg = Some(tf!("すべてのトラックで {n} 個のクリップを分割しました")),
                        Err(e) => *msg = Some(e),
                    }
                } else if let Some((ti, ci, _)) = cut_hit(p) {
                    let id = seq.tracks[ti].clips[ci].id.clone();
                    let at = razor_at(doc, p.x, Some(&seq.tracks[ti].clips[ci]));
                    match doc.split_clip_at(&id, at) {
                        Ok(n) => *msg = Some(tf!("{n} 個のクリップを分割しました")),
                        Err(e) => *msg = Some(e),
                    }
                }
            }
        } else if !razor && (started || resp.clicked()) {
            // ドラッグの始まりはポインターを押した位置で判定する（動かした後の位置ではなく）
            let p0 = if started { ui.input(|i| i.pointer.press_origin()).or(resp.interact_pointer_pos()) } else { resp.interact_pointer_pos() };
            if let Some(p) = p0 {
                let on_ruler = p.y < rect.top() + RULER_H;
                let h = hit(p);
                // 端の「+」はクリックだけ受ける（ドラッグは端の長さを変える操作のまま）。
                // 切れ目の「+」はドラッグも受ける（境目は動かせないため）。隣を削って伸ばす設定がオンなら、切れ目もドラッグで境目を動かす
                let plus = if doc.tool == Tool::Select && !on_ruler { plus_at(p).filter(|x| x.3.contains(p) && ((x.4 && !doc.roll_edit) || resp.clicked())) } else { None };
                let trh = if doc.tool == Tool::Select && !on_ruler { tr_hit(p) } else { None };
                if let Some((clip, audio, head, _, _)) = plus {
                    if resp.clicked() {
                        if let Err(e) = doc.add_transition(&clip, audio, head) {
                            *msg = Some(e);
                        }
                    }
                } else if let Some((k, part)) = trh {
                    // トランジション: クリックで選択、端のドラッグで長さを変える
                    // Ctrl: 追加・解除 / Shift: 前に選んだトランジションからここまで (間のトラックも)。選んでいるものの端をドラッグすると、全部の長さを揃える
                    let o = &trs[k];
                    let picked = doc.selected_transitions.contains(&o.sel);
                    let from = self.tr_anchor.as_ref().filter(|_| shift && !ctrl && !doc.selected_transitions.is_empty()).and_then(|a| trs.iter().find(|x| x.sel == *a));
                    if let Some(a) = from {
                        if resp.clicked() || !picked {
                            let row = |ti: usize| rows.iter().position(|r| r.0 == ti);
                            let (r0, r1) = (row(a.ti).min(row(o.ti)), row(a.ti).max(row(o.ti)));
                            let (t0, t1) = (a.anchor.min(o.anchor) - 1e-6, a.anchor.max(o.anchor) + 1e-6);
                            let v = trs.iter().filter(|x| !seq.tracks[x.ti].locked && (r0..=r1).contains(&row(x.ti)) && (t0..=t1).contains(&x.anchor)).map(|x| x.sel.clone()).collect();
                            doc.select_transitions(v);
                        }
                    } else {
                        if (shift || ctrl) && (resp.clicked() || !picked) {
                            doc.toggle_transition(o.sel.clone());
                        } else if resp.clicked() || !picked {
                            doc.select_transition(o.sel.clone());
                        }
                        self.tr_anchor = Some(o.sel.clone());
                    }
                    doc.selected_track = Some(seq.tracks[o.ti].id.clone());
                    // 自作のトランジションのダブルクリック: 中を開いて描く
                    if resp.double_clicked() && !shift && !ctrl {
                        doc.open_animation = own_of(doc, &o.sel).map(|id| (id, None));
                    }
                    if started && part != 0 {
                        let group = doc.selected_transitions.iter().filter(|s| **s != o.sel).cloned().collect();
                        self.drag = Some(Drag::TrLen { sel: o.sel.clone(), anchor: o.anchor, mode: o.mode, cur: o.dur, max: o.max, orig: o.dur, moved: false, group });
                    }
                } else if started && h.is_none() && on_tracks(p) {
                    // 空いた所からのドラッグ: 範囲を選ぶ。クリップの上からは、押したまま待った長さに関係なくクリップを動かす
                    // (前は 0.45 秒の長押しで範囲選択にしていて、動かすつもりで少し止まると範囲選択になった)。再生位置は目盛りのドラッグで動かす
                    let base = if shift || ctrl { doc.selected.clone() } else { Vec::new() };
                    doc.selected = base.clone();
                    if !(shift || ctrl) {
                        doc.selected_markers.clear();
                    }
                    doc.selected_transitions.clear();
                    self.drag = Some(Drag::Marquee { origin: p, base, base_markers: doc.selected_markers.clone() });
                } else if let Some((mid, start)) = marker_end_hit(p).filter(|_| resp.clicked() || started) {
                    // 範囲のあるマーカーのアウト: クリックでそのマーカーを選択、ドラッグで長さを変える
                    doc.selected_transitions.clear();
                    doc.selected_markers = vec![mid.clone()];
                    doc.selected.clear();
                    if started {
                        self.snaps = make_snaps(doc, "");
                        let cur = seq.markers.iter().find(|m| m.id == mid).map(|m| m.end().as_f64()).unwrap_or(start);
                        self.drag = Some(Drag::MarkerEnd { id: mid, start, cur });
                    }
                } else if let Some(mid) = marker_hit(p) {
                    // マーカー: クリックで選択 (Ctrl / Shift で追加・解除。クリップと一緒にも選べる)、ドラッグで移動。
                    // 選択しているほかのマーカー・クリップがあれば、まとめて動かす
                    doc.selected_transitions.clear();
                    let t = seq.markers.iter().find(|m| m.id == mid).map(|m| m.time.as_f64()).unwrap_or(0.0);
                    if resp.clicked() {
                        if shift || ctrl {
                            if doc.selected_markers.contains(&mid) {
                                doc.selected_markers.retain(|x| *x != mid);
                            } else {
                                doc.selected_markers.push(mid.clone());
                            }
                        } else {
                            doc.selected_markers = vec![mid.clone()];
                            doc.selected.clear();
                        }
                    } else if started {
                        if !doc.selected_markers.contains(&mid) {
                            if shift || ctrl {
                                doc.selected_markers.push(mid.clone());
                            } else {
                                doc.selected_markers = vec![mid.clone()];
                                doc.selected.clear();
                            }
                        }
                        self.snaps = make_snaps(doc, "");
                        if doc.selected_markers.len() > 1 || !doc.selected.is_empty() {
                            self.drag = Some(group_drag(&seq, doc, None, t_of(p.x) - t, t));
                            group_snaps(&mut self.snaps, &seq, &self.drag);
                        } else {
                            self.drag = Some(Drag::Marker { id: mid, cur: t });
                        }
                    }
                } else {
                match (on_ruler, h) {
                    (false, Some((ti, ci, part))) => {
                        let c = &seq.tracks[ti].clips[ci];
                        doc.selected_transitions.clear();
                        // 選択（リンクしているクリップも一緒に。Alt を押すとそのクリップだけ）。
                        // Ctrl: 追加・解除 / Shift: 前に選んだクリップ (起点) からここまでの範囲
                        let anchor = doc.anchor_clip.clone().filter(|a| seq.find_clip(a).is_some() && *a != c.id);
                        if shift && !ctrl && anchor.is_some() {
                            if resp.clicked() || !doc.selected.contains(&c.id) {
                                if let Some(v) = clips_between(doc, anchor.as_deref().unwrap(), &c.id, alt) {
                                    doc.selected = v;
                                }
                            }
                        } else if alt {
                            doc.selected = vec![c.id.clone()];
                            doc.selected_markers.clear();
                            doc.anchor_clip = Some(c.id.clone());
                        } else if shift || ctrl {
                            if resp.clicked() || !doc.selected.contains(&c.id) {
                                doc.select_clip(&c.id, true);
                            }
                            doc.anchor_clip = Some(c.id.clone());
                        } else {
                            if !doc.selected.contains(&c.id) || resp.clicked() {
                                doc.select_clip(&c.id, false);
                            }
                            doc.anchor_clip = Some(c.id.clone());
                        }
                        doc.selected_track = Some(seq.tracks[ti].id.clone());
                        if let (ClipSource::Animation { animation_id, .. }, true) = (&c.source, resp.double_clicked() && !shift && !ctrl) {
                            // アニメーションのクリップのダブルクリック: 中を開いて描く
                            doc.open_animation = Some((animation_id.clone(), Some(c.id.clone())));
                        }
                        if started {
                            self.snaps = make_snaps(doc, &c.id);
                            let t = &seq.tracks[ti];
                            let group = if part == 0 { None } else { doc.group_trim_plan(&c.id, part == -1) };
                            self.drag = Some(match part {
                                // 複数のクリップを選んでいるとき: 選んでいるクリップの同じ側の端を、まとめて同じだけ動かす
                                -1 | 1 if group.is_some() => {
                                    let plan = group.unwrap();
                                    let edge = plan.edge.as_f64();
                                    self.trim_grab = t_of(p.x) - edge;
                                    // 一緒に動く端には吸い付かない（掴んだクリップと、リンクして一緒に動く相手は反対側の端にも）。元の位置には吸い付く
                                    let own = doc.linked_with(&c.id);
                                    self.snaps = snap_points_by(doc, |id| {
                                        let of = |e: &crate::state::GroupEnds| e.ends.get(id).copied().unwrap_or_default();
                                        let (a, b) = (of(&plan.later), of(&plan.earlier));
                                        let (head, tail) = (a.0 || b.0, a.1 || b.1);
                                        let grabbed = (head || tail) && own.iter().any(|x| x == id);
                                        (head || grabbed, tail || grabbed)
                                    });
                                    self.snaps.push(edge);
                                    Drag::TrimGroup { clip: c.id.clone(), head: part == -1, plan: std::sync::Arc::new(plan), want: 0 }
                                }
                                // 端を動かす: リンクして同じ位置に端があるクリップも一緒に動き、どれかがそれ以上動かせない所で全部止まる
                                -1 | 1 => {
                                    let head = part == -1;
                                    let frame = lemonteavideo_core::Rational::from_frames(1, doc.fps());
                                    let plan = doc.trim_plan(&c.id, head).unwrap_or(crate::state::TrimPlan {
                                        edge: if head { c.start } else { c.end() },
                                        own: vec![c.id.clone()],
                                        grow: head.then_some(lemonteavideo_core::Rational::ZERO),
                                        shrink: if head { c.end() - frame } else { c.start + frame },
                                    });
                                    // 一緒に動くクリップの端には吸い付かない
                                    self.snaps = snap_points_except(doc, &plan.own);
                                    // 掴んだ位置と端のずれは保つ (掴んだだけで端がポインターへ飛ばないように)。元の位置には吸い付く
                                    let edge = if head { c.start } else { c.end() }.as_f64();
                                    self.trim_grab = t_of(p.x) - edge;
                                    self.snaps.push(edge);
                                    // 接している隣のクリップを削って伸ばせる（縮める向きは、隣を伸ばせるならその限り、なければ普通のトリムの限り）
                                    let roll = doc.roll_edit.then(|| doc.roll_plan(&c.id, head)).flatten();
                                    let (grow, back) = match &roll {
                                        Some(r) => (Some(r.limit.as_f64()), r.back.as_ref().map(|b| b.1.as_f64())),
                                        None => (plan.grow.map(|g| g.as_f64()), None),
                                    };
                                    let shrink = back.unwrap_or(plan.shrink.as_f64());
                                    let own = roll.as_ref().map(|r| r.own.clone()).unwrap_or(plan.own);
                                    let roll = roll.map(RollDrag::of);
                                    if head {
                                        Drag::TrimL { clip: c.id.clone(), orig_start: c.start.as_f64(), orig_end: c.end().as_f64(), min_start: grow.unwrap_or(0.0), max_start: shrink, cur_start: c.start.as_f64(), own, roll }
                                    } else {
                                        Drag::TrimR { clip: c.id.clone(), start: c.start.as_f64(), min_end: shrink, max_end: grow.unwrap_or(f64::MAX), cur_end: c.end().as_f64(), own, roll }
                                    }
                                }
                                _ => {
                                    // 選択中の複数のクリップ (とマーカー) を掴んだら、選択しているものをまとめて動かす（Alt でそのクリップだけ）
                                    let linked = doc.linked_with(&c.id);
                                    let multi = !alt && doc.selected.contains(&c.id) && (doc.selected.iter().any(|x| !linked.contains(x)) || !doc.selected_markers.is_empty());
                                    if multi {
                                        group_drag(&seq, doc, Some((c.id.clone(), c.duration.as_f64())), t_of(p.x) - c.start.as_f64(), c.start.as_f64())
                                    } else {
                                    Drag::Move {
                                    clip: c.id.clone(),
                                    grab_dt: t_of(p.x) - c.start.as_f64(),
                                    dur: c.duration.as_f64(),
                                    kind: t.kind,
                                    cur_start: c.start.as_f64(),
                                    cur_track: ti,
                                    from_track: ti,
                                    orig_start: c.start.as_f64(),
                                    partners: if alt { vec![] } else { linked.into_iter().filter(|x| x != &c.id).collect() },
                                    swap: None,
                                    attach: None,
                                    new_track: false,
                                    }
                                    }
                                }
                            });
                            if let Some(Drag::Move { partners, .. }) = &self.drag {
                                // リンクしているクリップの端にはスナップしない
                                let ps = partners.clone();
                                let edges: Vec<f64> = seq.tracks.iter().flat_map(|t| t.clips.iter()).filter(|x| ps.contains(&x.id)).flat_map(|x| [x.start.as_f64(), x.end().as_f64()]).collect();
                                self.snaps.retain(|s| !edges.contains(s));
                            }
                            group_snaps(&mut self.snaps, &seq, &self.drag);
                        }
                    }
                    (_, _) => {
                        // 空き部分・目盛り: シーク（目盛りのドラッグでスクラブ）
                        if p.x >= area_left && p.x < right {
                            if !on_ruler && resp.clicked() && !shift && !ctrl {
                                doc.selected.clear();
                                doc.selected_markers.clear();
                                doc.selected_transitions.clear();
                                doc.selected_track = row_at(p.y).map(|ti| seq.tracks[ti].id.clone());
                            }
                            doc.set_playing(false);
                            doc.seek(t_of(p.x));
                            if started {
                                self.drag = Some(Drag::Seek);
                            }
                        }
                    }
                }
                }
            }
        }
        if resp.secondary_clicked() {
            if let Some(p) = resp.interact_pointer_pos() {
                self.ctx_time = (p.x >= area_left).then(|| t_of(p.x));
                self.ctx_tr = tr_hit(p).filter(|_| doc.tool == Tool::Select).map(|(k, _)| trs[k].sel.clone());
                // 選んでいるものの 1 つを右クリックしたら、選択はそのまま
                if let Some(s) = self.ctx_tr.clone().filter(|s| !doc.selected_transitions.contains(s)) {
                    self.tr_anchor = Some(s.clone());
                    doc.select_transition(s);
                }
                self.ctx_clip = if self.ctx_tr.is_some() { None } else { hit(p).map(|(ti, ci, _)| seq.tracks[ti].clips[ci].id.clone()) };
                self.ctx_gap = (self.ctx_tr.is_none() && self.ctx_clip.is_none() && p.x >= area_left).then(|| row_at(p.y)).flatten().map(|ti| (seq.tracks[ti].id.clone(), t_of(p.x)));
                if let Some(id) = self.ctx_clip.clone() {
                    if !doc.selected.contains(&id) {
                        doc.select_clip(&id, false);
                    }
                }
            }
        }

        // ---- ドラッグ中 ----
        let snapping = doc.snapping && !ui.input(|i| i.modifiers.alt);
        let mut snapped_at: Option<f64> = None;
        let mut marquee_rect: Option<Rect> = None;
        // 長く押していると、動かさなくても egui はドラッグを始める。押しただけ・少し揺れただけでクリップがずれないように、
        // 押した所から離れるまでは元の位置のままにする
        if self.grab_from.zip(resp.interact_pointer_pos()).is_some_and(|(a, p)| a.distance(p) > GRAB_PX) {
            self.grab_from = None;
        }
        let held = self.grab_from.is_some() && matches!(self.drag, Some(Drag::Move { .. } | Drag::Group { .. } | Drag::TrLen { .. } | Drag::TrimGroup { .. }));
        if let (Some(d), Some(p)) = (self.drag.as_mut().filter(|_| !held), resp.interact_pointer_pos()) {
            match d {
                Drag::Seek => {
                    doc.seek(t_of(p.x.clamp(area_left, right)));
                    // 端に当てている間は、その向きへ表示を送る (押しただけでは送らない)
                    let v = if ui.input(|i| i.pointer.is_decidedly_dragging()) { edge_scroll(p.x, area_left, right) } else { 0.0 };
                    if v != 0.0 {
                        let dt = ui.input(|i| i.stable_dt).min(0.05) as f64;
                        let view_len = area_w as f64 / pps;
                        // 後ろへは、末尾が見えている所まで
                        let hi = (doc.duration() - view_len * 0.95).max(vs);
                        doc.view_start = (vs + v * view_len * dt).clamp(0.0, hi);
                        ui.ctx().request_repaint();
                    }
                }
                Drag::TrLen { anchor, mode, cur, max, orig, moved, .. } => {
                    let t = t_of(p.x);
                    let raw = match *mode {
                        0 => 2.0 * (t - *anchor).abs(),
                        1 => t - *anchor,
                        _ => *anchor - t,
                    };
                    // 切れ目を中心にするものは左右に同じだけ伸び縮みする（2 フレーム単位）
                    let step = if *mode == 0 { 2.0 / fps } else { 1.0 / fps };
                    let hi = ((*max * fps + 1e-6).floor() / fps).max(1.0 / fps);
                    *cur = ((raw / step).round() * step).clamp(step.min(hi), hi);
                    *moved = (*cur - *orig).abs() > 1e-6;
                }
                Drag::Marquee { origin, base, base_markers } => {
                    let r = Rect::from_two_pos(*origin, pos2(p.x.max(area_left), p.y));
                    let mut sel = base.clone();
                    for id in clips_in(doc, r, alt) {
                        if !sel.contains(&id) {
                            sel.push(id);
                        }
                    }
                    doc.selected = sel;
                    // 枠が目盛りにかかったら、枠の左右の間にあるマーカーも
                    let mut ms = base_markers.clone();
                    if r.top() < top {
                        for m in seq.markers.iter().filter(|m| (r.left()..=r.right()).contains(&x_of(m.time.as_f64()))) {
                            if !ms.contains(&m.id) {
                                ms.push(m.id.clone());
                            }
                        }
                    }
                    doc.selected_markers = ms;
                    marquee_rect = Some(r);
                    ui.ctx().set_cursor_icon(CursorIcon::Crosshair);
                }
                Drag::Move { clip, grab_dt, dur, kind, cur_start, cur_track, partners, swap, attach, new_track, .. } => {
                    let raw = (t_of(p.x) - *grab_dt).max(0.0);
                    let fine = doc.sample_movable(&std::iter::once(clip.clone()).chain(partners.iter().cloned()).collect::<Vec<_>>());
                    let (a, sa) = snap(&self.snaps, snapping, raw);
                    let (b, sb) = snap(&self.snaps, snapping, raw + *dur);
                    *cur_start = if sa && (!sb || (a - raw).abs() <= (b - raw - *dur).abs()) {
                        snapped_at = Some(a);
                        a
                    } else if sb {
                        snapped_at = Some(b);
                        b - *dur
                    } else if fine {
                        ssnap(raw)
                    } else {
                        fsnap(raw)
                    };
                    *cur_start = cur_start.max(0.0);
                    if let Some(ti) = row_at(p.y) {
                        if seq.tracks[ti].kind == *kind {
                            *cur_track = ti;
                        }
                    }
                    // 同じ種類のトラックの外の空き: 新しいトラックへ (入れ替え・くっつけるはしない)
                    *new_track = row_at(p.y).is_none() && empty_of(*kind).is_some_and(|(a, b)| p.y >= a && p.y < b);
                    // ポインターが別のクリップの上にあれば、離したときに位置を入れ替える
                    let tp = t_of(p.x);
                    let over = (row_at(p.y) == Some(*cur_track) && !*new_track)
                        .then(|| seq.tracks[*cur_track].clips.iter().find(|c| c.id != *clip && !partners.contains(&c.id) && c.start.as_f64() <= tp && tp < c.end().as_f64()))
                        .flatten();
                    // Ctrl / Shift: 入れ替えずに、相手のクリップの前か後ろ (ポインターが相手の後ろ半分なら後ろ) にぴったり付ける
                    let m = ui.input(|i| i.modifiers);
                    *attach = over.filter(|_| m.ctrl || m.shift).map(|b| {
                        let after = tp >= (b.start.as_f64() + b.end().as_f64()) / 2.0;
                        let (my_start, my) = seq.find_clip(clip).map(|(ti, ci)| (seq.tracks[ti].clips[ci].start, seq.tracks[ti].clips[ci].duration)).unwrap_or((Rational::ZERO, Rational::ZERO));
                        let at = if after { b.end() } else { b.start - my };
                        // 動かすもの: このクリップ (cur_track へ) と、リンクしているクリップ (同じだけずらす。トラックはそのまま)
                        let moving: Vec<&String> = std::iter::once(&*clip).chain(partners.iter()).collect();
                        let hits = |ti: usize, st: Rational, en: Rational| seq.tracks[ti].clips.iter().any(|o| !moving.contains(&&o.id) && o.start < en && st < o.end());
                        let delta = at - my_start;
                        let ok = !at.is_negative()
                            && !hits(*cur_track, at, at + my)
                            && partners.iter().all(|pid| seq.find_clip(pid).is_some_and(|(ti, ci)| {
                                let c = &seq.tracks[ti].clips[ci];
                                !(c.start + delta).is_negative() && !hits(ti, c.start + delta, c.end() + delta)
                            }));
                        (b.id.clone(), after, if at.is_negative() { Rational::ZERO } else { at }, ok)
                    });
                    if let Some((_, after, at, _)) = attach {
                        *cur_start = at.as_f64();
                        snapped_at = Some(if *after { at.as_f64() } else { at.as_f64() + *dur });
                        *swap = None;
                    } else {
                        *swap = over.map(|b| {
                            let plan = lemonteavideo_core::command::swap_plan(&seq, clip, &b.id, !partners.is_empty());
                            (b.id.clone(), plan.ok().map(|pl| pl.partners_kept))
                        });
                    }
                    if swap.is_some() {
                        snapped_at = None;
                    }
                }
                Drag::Group { clip, grab_dt, orig, cur, clips, markers, first } => {
                    let raw = t_of(p.x) - *grab_dt;
                    let gsnap = |t: f64| if markers.is_empty() && doc.sample_movable(clips) { ssnap(t) } else { fsnap(t) };
                    let delta = if !markers.is_empty() && clips.is_empty() && !doc.marker_frames {
                        // マーカーを秒単位で置く設定: まとめて 1 秒単位で動かす (クリップも一緒ならフレーム単位)
                        (raw - *orig).round().max(-first.floor())
                    } else {
                        let t = match clip {
                            Some((_, dur)) => {
                                let (a, sa) = snap(&self.snaps, snapping, raw);
                                let (b, sb) = snap(&self.snaps, snapping, raw + *dur);
                                if sa && (!sb || (a - raw).abs() <= (b - raw - *dur).abs()) {
                                    snapped_at = Some(a);
                                    a
                                } else if sb {
                                    snapped_at = Some(b);
                                    b - *dur
                                } else {
                                    gsnap(raw)
                                }
                            }
                            None => {
                                let (s, sn) = snap(&self.snaps, snapping, raw);
                                if sn {
                                    snapped_at = Some(s);
                                }
                                gsnap(s)
                            }
                        };
                        (t - *orig).max(-*first)
                    };
                    *cur = *orig + delta;
                }
                // 止まる範囲はリンクして一緒に動くクリップ全部で同じ。範囲の外で止まっているときは吸い付きの線を出さない
                Drag::TrimL { min_start, max_start, cur_start, .. } => {
                    let (s, sn) = snap(&self.snaps, snapping, t_of(p.x) - self.trim_grab);
                    *cur_start = fsnap(s).clamp(*min_start, max_start.max(*min_start));
                    if sn && (*cur_start - s).abs() < 1e-9 {
                        snapped_at = Some(s);
                    }
                }
                Drag::TrimR { min_end, max_end, cur_end, .. } => {
                    let (s, sn) = snap(&self.snaps, snapping, t_of(p.x) - self.trim_grab);
                    *cur_end = fsnap(s).clamp(min_end.min(*max_end), *max_end);
                    if sn && (*cur_end - s).abs() < 1e-9 {
                        snapped_at = Some(s);
                    }
                }
                // 掴んだ端がポインターに付いて動き、ほかの端も同じフレーム数だけ動く
                Drag::TrimGroup { plan, want, .. } => {
                    let edge = plan.edge.as_f64();
                    let (s, sn) = snap(&self.snaps, snapping, t_of(p.x) - self.trim_grab);
                    *want = ((fsnap(s) - edge) * fps).round() as i64;
                    if sn && (edge + plan.clamp(*want) as f64 / fps - s).abs() < 1e-9 {
                        snapped_at = Some(s);
                    }
                }
                Drag::Marker { cur, .. } => {
                    if doc.marker_frames {
                        let (s, sn) = snap(&self.snaps, snapping, t_of(p.x));
                        if sn {
                            snapped_at = Some(s);
                        }
                        *cur = fsnap(s).max(0.0);
                    } else {
                        // 秒単位: 近い方の秒の区切りへ
                        *cur = t_of(p.x).round().max(0.0);
                    }
                }
                Drag::MarkerEnd { start, cur, .. } => {
                    // マーカーの置き方に合わせる。フレーム単位: フレームの区切りへ (スナップあり)、インより 1 フレーム以上後ろ。
                    // 秒単位 (既定): 近い方の秒の区切りへ、インより後ろの秒の区切り
                    if doc.marker_frames {
                        let (s, sn) = snap(&self.snaps, snapping, t_of(p.x));
                        if sn {
                            snapped_at = Some(s);
                        }
                        *cur = fsnap(s).max(*start + 1.0 / fps);
                    } else {
                        *cur = t_of(p.x).round().max((*start + 1e-6).floor() + 1.0);
                    }
                }
            }
            // 長さを変える (クリップの端・トランジション・範囲のあるマーカーのアウト) は ↔、動かすのは ✥ に揃える
            if matches!(d, Drag::TrLen { .. } | Drag::TrimL { .. } | Drag::TrimR { .. } | Drag::TrimGroup { .. } | Drag::MarkerEnd { .. }) {
                ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
            } else if !matches!(d, Drag::Seek | Drag::Marquee { .. }) {
                ui.ctx().set_cursor_icon(CursorIcon::Move);
            }
        }
        // 目盛りを押して動かさずに離した (ドラッグにならなかった): つかんでいた再生位置を放す
        if matches!(self.drag, Some(Drag::Seek)) && !resp.drag_stopped() && !ui.input(|i| i.pointer.primary_down()) {
            self.drag = None;
        }
        // ---- 操作の確定 ----
        let rev_before = doc.revision();
        // Esc: egui はドラッグをやめて「離した」と伝えるので、確定せずに元のままにする
        if self.drag.is_some() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            if let Some(Drag::Marquee { base, base_markers, .. }) = self.drag.take() {
                doc.selected = base;
                doc.selected_markers = base_markers;
            }
        }
        if resp.drag_stopped() {
            if let Some(d) = self.drag.take() {
                self.releases = self.releases.wrapping_add(1);
                let sid = doc.seq_id.clone();
                let r = match d {
                    Drag::Seek => Ok(()),
                    Drag::TrLen { sel, cur, group, .. } => match doc.transition_of(&sel) {
                        Some(tr) => {
                            let f = doc.fps();
                            let d = Rational::from_frames((cur * f.as_f64()).round() as i64, f);
                            let all: Vec<TrSel> = std::iter::once(sel).chain(group).collect();
                            if d == tr.duration { Ok(()) } else { doc.edit_transitions(&all, |_, t| Some(Transition { duration: d, ..t }), None).map(|_| ()) }
                        }
                        None => Ok(()),
                    },
                    Drag::Marquee { .. } => {
                        // 選んだ中で最初のクリップを、次の Shift+クリックの起点に
                        doc.anchor_clip = doc.selected.first().cloned();
                        Ok(())
                    }
                    Drag::Group { clip, orig, cur, clips, markers, .. } => {
                        let d = cur - orig;
                        if d.abs() < 1e-9 {
                            Ok(())
                        } else {
                            // サンプル単位: 掴んだクリップの新しい頭 (ほかのクリップの端に吸い付いたならその時刻ちょうど) から
                            let grabbed = clip.as_ref().and_then(|(id, _)| seq.find_clip(id).map(|(ti, ci)| (seq.tracks[ti].clips[ci].start, seq.tracks[ti].clips[ci].duration)));
                            let fine = markers.is_empty() && doc.sample_movable(&clips);
                            let off = if let (true, Some((s0, dur))) = (fine, grabbed) {
                                doc.sample_start(cur, dur) - s0
                            } else if !markers.is_empty() && clips.is_empty() && !doc.marker_frames { Rational::integer(d.round() as i64) } else { Rational::from_frames((d * fps).round() as i64, doc.fps()) };
                            doc.move_group(clips, markers, off)
                        }
                    }
                    Drag::Move { clip, new_track: true, cur_start, kind, partners, .. } => {
                        // トラックの外で離した: 新しいトラックを足してそこへ (リンクしているクリップは同じだけずらす)
                        let fine = doc.sample_movable(&std::iter::once(clip.clone()).chain(partners.iter().cloned()).collect::<Vec<_>>());
                        let start = match seq.find_clip(&clip) {
                            Some((ti, ci)) if fine => doc.sample_start(cur_start, seq.tracks[ti].clips[ci].duration),
                            _ => doc.snap(cur_start),
                        };
                        doc.move_clip_to_new_track(&clip, start, kind, !partners.is_empty())
                    }
                    Drag::Move { clip, attach: Some((_, _, at, ok)), cur_track, from_track, partners, .. } => {
                        // Ctrl / Shift で相手の前か後ろにぴったり付ける
                        let track_id = (cur_track != from_track).then(|| seq.tracks[cur_track].id.clone());
                        if !ok {
                            Err(tr!("そこに置くとほかのクリップと重なるため、動かしませんでした").to_string())
                        } else if partners.is_empty() {
                            doc.apply(Command::MoveClip { timeline_id: sid, clip_id: clip, start: at, track_id }).map(|_| ())
                        } else {
                            doc.move_clip(&clip, at, track_id)
                        }
                    }
                    Drag::Move { clip, swap: Some((b, ok)), partners, .. } => match ok {
                        // 別のクリップの上で離した: 位置を入れ替える（重なるなら入れ替えない）
                        None => Err(tr!("入れ替えるとほかのクリップと重なるため、入れ替えませんでした").to_string()),
                        Some(kept) => {
                            let r = doc.apply(Command::SwapClips { timeline_id: sid, clip_a: clip, clip_b: b, linked: !partners.is_empty() }).map(|_| ());
                            if r.is_ok() && kept {
                                *msg = Some(tr!("リンクしているクリップは、入れ替えるとほかのクリップと重なるため、元の位置のままにしました").into());
                            }
                            r
                        }
                    },
                    Drag::Move { clip, cur_start, cur_track, from_track, orig_start, partners, .. } => {
                        let track_id = (cur_track != from_track).then(|| seq.tracks[cur_track].id.clone());
                        if (cur_start - orig_start).abs() < 1e-9 && track_id.is_none() {
                            Ok(())
                        } else {
                            let fine = doc.sample_movable(&std::iter::once(clip.clone()).chain(partners.iter().cloned()).collect::<Vec<_>>());
                            let start = match seq.find_clip(&clip) {
                                Some((ti, ci)) if fine => doc.sample_start(cur_start, seq.tracks[ti].clips[ci].duration),
                                _ => doc.snap(cur_start),
                            };
                            if partners.is_empty() {
                                doc.apply(Command::MoveClip { timeline_id: sid, clip_id: clip, start, track_id }).map(|_| ())
                            } else {
                                doc.move_clip(&clip, start, track_id)
                            }
                        }
                    }
                    Drag::TrimL { clip, cur_start, orig_start, roll, .. } => {
                        if (cur_start - orig_start).abs() < 1e-9 {
                            Ok(())
                        } else if roll.is_some() {
                            doc.roll_trim(&clip, true, doc.snap(cur_start))
                        } else {
                            doc.trim_clip(&clip, true, doc.snap(cur_start))
                        }
                    }
                    Drag::TrimR { clip, cur_end, roll: Some(_), .. } => doc.roll_trim(&clip, false, doc.snap(cur_end)),
                    Drag::TrimR { clip, cur_end, .. } => doc.trim_clip(&clip, false, doc.snap(cur_end)),
                    Drag::TrimGroup { clip, head, want, .. } => doc.group_trim(&clip, head, want),
                    Drag::Marker { id, cur } => {
                        let t = doc.marker_time(cur);
                        doc.apply(Command::EditMarker { timeline_id: sid, marker_id: id, name: None, comment: None, color: None, time: Some(t), chapter: None, duration: None }).map(|_| ())
                    }
                    Drag::MarkerEnd { id, cur, .. } => {
                        let end = doc.marker_time(cur);
                        match doc.seq().markers.iter().find(|m| m.id == id).map(|m| (m.time, m.end())) {
                            Some((t0, e0)) if end > t0 && end != e0 => doc
                                .apply(Command::EditMarker { timeline_id: sid, marker_id: id, name: None, comment: None, color: None, time: None, chapter: None, duration: Some(end - t0) })
                                .map(|_| ()),
                            _ => Ok(()),
                        }
                    }
                };
                if let Err(e) = r {
                    *msg = Some(e);
                }
            }
        }

        // 確定で変わったら、ここから先はその内容で描く。フレームの最初に取った写し (`proj`) のままだと、
        // ゴーストは消えたのにクリップは元の位置にあるので、離したフレームだけ元の位置に戻ったように見える
        let proj_after = (doc.revision() != rev_before).then(|| doc.shared());
        let seq = fresh_seq(seq, proj_after.as_deref(), &doc.seq_id);

        // ---- クリップをトラックの外へ動かしている: 足すトラックの行 (クリップはその上に描く) ----
        if let Some(Drag::Move { new_track: true, kind, .. }) = &self.drag {
            let (h, sec) = if *kind == TrackKind::Video { (vh, sec_v) } else { (ah, sec_a) };
            let y = new_row_y(*kind);
            let band = Rect::from_min_max(pos2(area_left, y), pos2(right, y + h));
            let bp = painter.with_clip_rect(sec);
            bp.rect_filled(band, 0.0, pal.accent_fill(30));
            bp.rect_stroke(band.shrink(0.5), 0.0, Stroke::new(1.0, pal.accent()), StrokeKind::Inside);
            let name = kind.default_name(seq.tracks.iter().filter(|t| t.kind == *kind).count() + 1);
            let g = bp.layout_no_wrap(tf!("+ 新しいトラック  {name}"), FontId::proportional(11.0), pal.gray(235));
            bp.galley(pos2(right - g.size().x - 6.0, y + 3.0), g, pal.gray(235));
        }

        // ---- 描画: 行とクリップ ----
        self.probe_rect = None;
        self.probe_rects.clear();
        self.probe_offsets.clear();
        self.probe_detail = 0;
        // 編集拡張: クリップの ◆ / ▼ と右クリックで開く・閉じるクリップ（フレームの最後に反映）
        let mut kf_toggle: Option<String> = None;
        self.kf.badges.clear();
        self.kf.spots.clear();
        let pos = doc.position();
        let wave_rev = doc.revision();
        let p = &doc.editor.project;
        let shared = doc.shared();
        // リンクしたクリップのずれ（クリップの上に + / - の数字）
        let link_offs = crate::state::link_offsets(doc.seq());
        let fps_r = doc.fps();
        if self.show_thumbs {
            self.thumbs.begin(ui.ctx());
        }
        // 選んでいるクリップの端をまとめて動かしているとき: 計画と、動いているフレーム数
        let group_trim = match &self.drag {
            Some(Drag::TrimGroup { plan, want, .. }) => Some((plan.clone(), plan.clamp(*want))),
            _ => None,
        };
        // そのとき赤い線を出す端: はじめから動けないので置いていくクリップ（見えているものだけ）と、全部を止めているクリップ
        let group_stuck = match &self.drag {
            Some(Drag::TrimGroup { plan, want, head, .. }) if *want != 0 => Some((plan.clone(), *want, *head)),
            _ => None,
        };
        let mut red: Vec<(usize, f32, f32, f32)> = Vec::new();
        // つかんで動かしているクリップは、すべての行を描いたあと (2 回目) に描く。
        // 行は上から順に描くので、元の行より後に描く行 (映像は下の行、音声も下の行) へ動かすと、その行の地で隠れていた
        let sel_set: std::collections::HashSet<String> = doc.selected.iter().cloned().collect();
        for pass in 0..2u8 {
        for &(ti, ry, rh) in &rows {
            if ry + rh < rect.top() + RULER_H || ry > rect.bottom() {
                continue;
            }
            let sec = sec_of(ti);
            if ry + rh <= sec.top() || ry >= sec.bottom() {
                continue;
            }
            let painter = painter.with_clip_rect(sec);
            let t = &seq.tracks[ti];
            // マルチカメラを開いているとき: このトラックのアングルの番号（映像と音声で同じ色にする）
            let angle_idx = (seq.kind == lemonteavideo_core::SequenceKind::Multicam).then(|| seq.angle_index(seq.audio_angle_of(t).unwrap_or(&t.id))).flatten();
            let sel_track = doc.selected_track.as_deref() == Some(t.id.as_str());
            if pass == 0 {
                painter.rect_filled(Rect::from_min_max(pos2(area_left, ry), pos2(right, ry + rh)), 0.0, if sel_track { pal.gray(36) } else { pal.gray(30) });
                painter.line_segment([pos2(rect.left(), ry + rh), pos2(rect.right(), ry + rh)], Stroke::new(1.0, pal.gray(20)));
            }
            for c in &t.clips {
                let moving = matches!(&self.drag, Some(Drag::Move { clip, .. }) if clip == &c.id);
                if moving != (pass == 1) {
                    continue;
                }
                // トリム中（境目を動かすときの隣も）は端だけが動き、素材の中身はタイムライン上で動かない（波形をずらさない）
                let trimming = matches!(self.drag, Some(Drag::TrimL { .. } | Drag::TrimR { .. } | Drag::TrimGroup { .. }));
                // ドラッグ中のクリップは仮の位置に描く
                let (cx0, cx1, row_off) = match &self.drag {
                    Some(Drag::Move { clip, cur_start, cur_track, dur, new_track, kind, .. }) if clip == &c.id => {
                        let (_, ty, _) = rows.iter().find(|r| r.0 == *cur_track).copied().unwrap_or((ti, ry, rh));
                        let ty = if *new_track { new_row_y(*kind) } else { ty };
                        (x_of(*cur_start), x_of(cur_start + dur), ty - ry)
                    }
                    Some(Drag::Move { partners, cur_start, orig_start, .. }) if partners.contains(&c.id) => {
                        let d = cur_start - orig_start;
                        (x_of(c.start.as_f64() + d), x_of(c.end().as_f64() + d), 0.0)
                    }
                    Some(Drag::Group { clips, orig, cur, .. }) if clips.contains(&c.id) => {
                        let d = cur - orig;
                        (x_of(c.start.as_f64() + d), x_of(c.end().as_f64() + d), 0.0)
                    }
                    Some(Drag::TrimL { clip, cur_start, orig_end, .. }) if clip == &c.id => (x_of(*cur_start), x_of(*orig_end), 0.0),
                    Some(Drag::TrimR { clip, start, cur_end, .. }) if clip == &c.id => (x_of(*start), x_of(*cur_end), 0.0),
                    // リンクして一緒に動く端（映像と音声など）も、掴んでいる間から仮の位置に
                    Some(Drag::TrimL { own, cur_start, .. }) if own.contains(&c.id) => (x_of(*cur_start), x_of(c.end().as_f64()), 0.0),
                    Some(Drag::TrimR { own, cur_end, .. }) if own.contains(&c.id) => (x_of(c.start.as_f64()), x_of(*cur_end), 0.0),
                    // 隣を削って伸ばすとき: 削られる隣のクリップも仮の位置に
                    Some(Drag::TrimL { roll: Some(r), cur_start, .. }) if r.neighbors.contains(&c.id) && (*cur_start < r.edge || r.back.is_some()) => (x_of(c.start.as_f64()), x_of(*cur_start), 0.0),
                    Some(Drag::TrimR { roll: Some(r), cur_end, .. }) if r.neighbors.contains(&c.id) && (*cur_end > r.edge || r.back.is_some()) => (x_of(*cur_end), x_of(c.end().as_f64()), 0.0),
                    // まとめて動かす端（境目を動かすときは、向こう側のクリップの端も）
                    Some(Drag::TrimGroup { .. }) => {
                        let (n, (h, t)) = group_trim.as_ref().map(|(p, n)| (*n, p.toward(*n).ends.get(&c.id).copied().unwrap_or_default())).unwrap_or_default();
                        let d = |moves: bool| if moves { n as f64 / fps } else { 0.0 };
                        (x_of(c.start.as_f64() + d(h)), x_of(c.end().as_f64() + d(t)), 0.0)
                    }
                    _ => (x_of(c.start.as_f64()), x_of(c.end().as_f64()), 0.0),
                };
                if cx1 < area_left || cx0 > rect.right() {
                    continue;
                }
                // 短いクリップも見えるよう最低 3px にする
                let r = Rect::from_min_max(pos2(cx0.max(area_left - 2.0), ry + 2.0 + row_off), pos2(cx1.max(cx0 + 3.0), ry + rh - 2.0 + row_off));
                if self.probe.as_ref() == Some(&c.id) {
                    self.probe_rect = Some(r);
                }
                if let Some((_, _, head)) = group_stuck.as_ref().filter(|(p, want, _)| p.toward(*want).stuck.contains(&c.id)) {
                    red.push((ti, if *head { cx0 } else { cx1 }, r.top(), r.bottom()));
                }
                if self.probe_ids.contains(&c.id) {
                    self.probe_rects.push((c.id.clone(), r));
                }
                let selected = sel_set.contains(c.id.as_str());
                let col = match angle_idx {
                    Some(i) if matches!(c.source, ClipSource::Media { .. }) => angle_color(i).gamma_multiply(if t.kind == TrackKind::Video { 0.8 } else { 0.55 }),
                    _ => clip_color(doc, c, t.kind),
                };
                let col = if t.muted { col.gamma_multiply(0.35) } else { col };
                // ロックしたトラックは暗く (選べない・動かせない)
                let col = if t.locked { col.gamma_multiply(0.55) } else { col };
                // 無効のクリップは色を抜いて暗く (サムネイルの上にも暗い膜を掛ける)
                let col = if c.disabled {
                    let l = ((col.r() as u16 + col.g() as u16 + col.b() as u16) / 3) as u8;
                    Color32::from_rgb(l, l, l).gamma_multiply(0.6)
                } else {
                    col
                };
                painter.rect_filled(r, 3.0, col);
                // マルチカメラ: 映像トラックのクリップでも、音声トラックに同じグループがある場合は音声はそちらなので、下端の音声の帯を出さない
                let audio_elsewhere = t.kind == TrackKind::Video
                    && matches!(&c.source, ClipSource::Sequence { timeline_id, .. } if doc.seq().tracks.iter().filter(|tr| tr.kind == TrackKind::Audio).flat_map(|tr| tr.clips.iter()).any(|a| matches!(&a.source, ClipSource::Sequence { timeline_id: s2, .. } if s2 == timeline_id)));
                // 映像のクリップのサムネイル（素材のフレーム。頭から隙間なく並べ、見えている所だけ）。名前の行は上に重ねる
                if self.show_thumbs && t.kind == TrackKind::Video && r.width() > 6.0 && !matches!(c.source, ClipSource::Text { .. }) {
                    let band_bottom = if matches!(c.source, ClipSource::Sequence { .. }) && !audio_elsewhere && r.height() >= 30.0 { r.bottom() - 13.0 } else { r.bottom() - 1.0 };
                    let band = Rect::from_min_max(pos2(r.left() + 1.0, r.top() + 1.0), pos2(r.right() - 1.0, band_bottom));
                    if band.height() >= 14.0 {
                        let shift = if trimming { 0.0 } else { (cx0 - x_of(c.start.as_f64())) as f64 / pps };
                        // 素材の時刻 = 頭 + タイムラインの経過 × 速度
                        let head_t = c.media_time_f64(t_of(cx0) - shift, doc.frame_dur());
                        let vis = Rect::from_min_max(pos2(area_left, sec.top()), pos2(right, sec.bottom()));
                        let rp = painter.with_clip_rect(r.shrink(1.0).intersect(sec));
                        self.thumbs.matrix = lemonteavideo_media::video::Matrix::of(doc.seq().settings.color_space);
                        let n = if matches!(c.source, ClipSource::Animation { .. }) {
                            self.pictures.paint_clip(&rp, &shared, &c.source, band, vis, cx0, |x| c.local_time_f64(t_of(x) - shift)) as u32
                        } else {
                            self.thumbs.paint_clip(&rp, p, &c.source, band, vis, cx0, head_t, if c.freeze { f64::MAX } else { pps / c.rate_f64() }, if c.reverse { -1.0 } else { 1.0 })
                        };
                        if n > 0 && r.height() >= 30.0 {
                            // 名前の行: クリップの色の地を敷いて読めるように
                            let lr = Rect::from_min_max(r.left_top(), pos2(r.right(), r.top() + 17.0));
                            rp.rect_filled(lr, egui::CornerRadius { nw: 3, ne: 3, sw: 0, se: 0 }, col.gamma_multiply(0.92));
                        }
                    }
                }
                if c.disabled {
                    painter.rect_filled(r, 3.0, Color32::from_black_alpha(140));
                }
                // トランジション
                let tr_mark = |painter: &egui::Painter, x0: f32, x1: f32| {
                    let tr = Rect::from_min_max(pos2(x0.max(r.left()), r.top()), pos2(x1.min(r.right()), r.bottom()));
                    if tr.width() > 1.0 {
                        painter.rect_filled(tr, 2.0, Color32::from_white_alpha(70));
                        painter.line_segment([tr.left_bottom(), tr.right_top()], Stroke::new(1.0, Color32::from_white_alpha(160)));
                    }
                };
                // 箱で出すのはトラックの種類と同じもの。映像のトラックのクリップの音声のトランジション（グループの音など）は印だけ
                let other = if t.kind == TrackKind::Audio { [(c.transition_in, true), (c.transition_out, false)] } else { [(c.audio_transition_in, true), (c.audio_transition_out, false)] };
                for (tr, head) in other {
                    if let Some(tr) = tr {
                        let d = (tr.duration.as_f64() * pps) as f32;
                        if head {
                            let adjacent = t.clips.iter().any(|o| o.end() == c.start);
                            let x0 = if adjacent { cx0 - d / 2.0 } else { cx0 };
                            tr_mark(&painter, x0, x0 + d);
                        } else {
                            tr_mark(&painter, cx1 - d, cx1);
                        }
                    }
                }
                // ラウドネスを揃えるクリップのゲイン（音声トラックだけ）
                let loud_db = if t.kind == TrackKind::Audio && c.loudness.is_some() { doc.loud.gain(&c.id).unwrap_or(0.0) } else { 0.0 };
                // 音声の波形（音声トラック。マルチカメラのアングルの音声も、組の音声トラックにある）
                if t.kind == TrackKind::Audio && r.width() > 3.0 {
                    if let ClipSource::Media { media_id, stream_index } = &c.source {
                        if let Some((wp, ws)) = crate::waves::wave_source(p, media_id, *stream_index) {
                            let wr = Rect::from_min_max(pos2(r.left().max(area_left), r.top() + 14.0), pos2(r.right().min(rect.right()), r.bottom() - 1.0));
                            match waves.get(ui.ctx(), &wp, ws) {
                                Some(pk) => {
                                    // 画面の x → タイムライン時刻 → 素材の時刻（ドラッグ中は仮の位置で）
                                    let shift = if trimming { 0.0 } else { (cx0 - x_of(c.start.as_f64())) as f64 / pps };
                                    // 素材の時刻 = 頭 + タイムラインの経過 × 速度（速度を変えたクリップは波形も縮む・伸びる）
                                    let src_at = |x: f32| c.local_time_f64(t_of(x) - shift);
                                    let spp = c.speed.as_f64() / pps;
                                    let gain = if c.muted { 0.15 } else { 10f32.powf((c.gain_db + t.gain_db + loud_db) as f32 / 20.0) };
                                    let wcol = Color32::from_rgba_unmultiplied(10, 40, 20, 200);
                                    // 強く拡大したら実サンプルで (読めるまではピークで)
                                    let detail = pps >= crate::waves::DETAIL_PPS
                                        && crate::waves::paint_detail(&painter.with_clip_rect(wr), wr, ui.ctx(), waves, &wp, ws, doc.sample_rate(), src_at, spp, gain, wcol);
                                    self.probe_detail += detail as u32;
                                    if !detail {
                                        crate::waves::paint(&painter.with_clip_rect(wr), wr, &pk, src_at, spp, gain, wcol);
                                    }
                                }
                                None => {
                                    if r.width() > 120.0 {
                                        let s = if waves.failed(&wp, ws) {
                                            tr!("音声を読めません").into()
                                        } else {
                                            waves.progress(&wp, ws).map(|s| tf!("波形を解析中 {:.0}:{:02.0}", s / 60.0, s % 60.0)).unwrap_or_else(|| tr!("波形を解析中").into())
                                        };
                                        painter.with_clip_rect(r).text(pos2(r.left() + 5.0, r.bottom() - 4.0), Align2::LEFT_BOTTOM, s, FontId::proportional(10.0), Color32::from_black_alpha(160));
                                    }
                                }
                            }
                        }
                    }
                }
                // グループ（マルチカメラを含む）の音声のクリップ: 中で鳴る音の波形
                if t.kind == TrackKind::Audio && r.width() > 3.0 && !c.freeze && matches!(c.source, ClipSource::Sequence { .. }) {
                    let wr = Rect::from_min_max(pos2(r.left().max(area_left), r.top() + 14.0), pos2(r.right().min(rect.right()), r.bottom() - 1.0));
                    let shift = if trimming { 0.0 } else { (cx0 - x_of(c.start.as_f64())) as f64 / pps };
                    let nest_at = |x: f32| c.local_time_f64(t_of(x) - shift);
                    let nspp = c.speed.as_f64() / pps;
                    let gain = if c.muted { 0.15 } else { 10f32.powf((c.gain_db + t.gain_db + loud_db) as f32 / 20.0) };
                    let wcol = Color32::from_rgba_unmultiplied(10, 40, 20, 200);
                    // 強く拡大したら、再生・書き出しと同じミキサーで合成したサンプルで (できるまではピークで)。
                    // 合成には音量・フェード・ラウドネスが入っているので、ミュートの薄い表示だけ掛ける
                    let detail = pps >= crate::waves::DETAIL_PPS
                        && crate::waves::paint_group_detail(
                            &painter.with_clip_rect(wr),
                            wr,
                            ui.ctx(),
                            waves,
                            p,
                            wave_rev,
                            &doc.seq_id,
                            &c.id,
                            doc.use_proxy,
                            doc.sample_rate(),
                            |x| t_of(x) - c.start.as_f64() - shift,
                            1.0 / pps,
                            if c.muted { 0.15 } else { 1.0 },
                            wcol,
                        );
                    self.probe_detail += detail as u32;
                    let pending = !detail && crate::waves::paint_group(&painter.with_clip_rect(wr), wr, ui.ctx(), waves, p, wave_rev, c, (t.kind == TrackKind::Audio).then_some(doc.seq_id.as_str()), nest_at, nspp, gain, wcol);
                    if pending && r.width() > 120.0 {
                        painter.with_clip_rect(r).text(pos2(r.left() + 5.0, r.top() + 16.0), Align2::LEFT_TOP, tr!("波形を解析中"), FontId::proportional(10.0), Color32::from_black_alpha(160));
                    }
                }
                // マルチカメラ: 下端に音声の帯（どのアングルの音か。1 つのアングルならその色と波形）。
                // 映像トラックのクリップでも、音声トラックに同じグループがある場合は音声はそちらなので出さない (`audio_elsewhere`)
                if let (ClipSource::Sequence { timeline_id, angle_id, audio_mode }, false) = (&c.source, audio_elsewhere) {
                    if r.height() >= 30.0 && r.width() > 3.0 {
                        let band = Rect::from_min_max(pos2(r.left(), r.bottom() - 13.0), pos2(r.right(), r.bottom() - 1.0));
                        let mc = p.sequence(timeline_id);
                        let aid = match audio_mode {
                            MulticamAudioMode::Angle(a) => Some(a.as_str()),
                            MulticamAudioMode::FollowVideo => angle_id.as_deref(),
                            _ => None,
                        };
                        let ai = aid.and_then(|a| mc.and_then(|m| m.angles().iter().position(|x| x.id == a)));
                        let bp = painter.with_clip_rect(band.intersect(rect));
                        // 音声トラックのクリップは全体に波形があるので、帯は文字だけ
                        let on_audio = t.kind == TrackKind::Audio;
                        match (matches!(audio_mode, MulticamAudioMode::Angle(_)), ai, on_audio) {
                            (_, _, true) => {}
                            (true, Some(i), _) => {
                                bp.rect_filled(band, 0.0, angle_color(i));
                            }
                            _ => {
                                bp.rect_filled(band, 0.0, Color32::from_black_alpha(90));
                            }
                        };
                        // 鳴っているアングルの波形（組の音声トラックから）
                        if let (Some(_), false, false) = (ai, on_audio, c.freeze) {
                            let shift = if trimming { 0.0 } else { (cx0 - x_of(c.start.as_f64())) as f64 / pps };
                            crate::waves::paint_group(&bp, band, ui.ctx(), waves, p, wave_rev, c, None, |x| c.local_time_f64(t_of(x) - shift), c.speed.as_f64() / pps, 1.0, Color32::from_black_alpha(130));
                        }
                        if r.width() > 60.0 {
                            let txt = crate::state::audio_mode_label(p, timeline_id, audio_mode);
                            // 波形の上でも読めるよう、音符のアイコンと文字の後ろに地を敷く
                            let g = bp.layout_no_wrap(txt, FontId::proportional(10.0), Color32::from_gray(235));
                            let tr = Rect::from_min_size(pos2(band.left().max(area_left) + 3.0, band.top() + 1.0), vec2(g.size().x + 21.0, band.height() - 2.0));
                            // 1 つのアングルだけのときは、文字の地をアングルの色に
                            let bg = match (on_audio, matches!(audio_mode, MulticamAudioMode::Angle(_)), ai) {
                                (true, true, Some(i)) => angle_color(i).gamma_multiply(0.85),
                                _ => Color32::from_black_alpha(170),
                            };
                            bp.rect_filled(tr, 2.0, bg);
                            icons::paint_at(&bp, pos2(tr.left() + 9.0, tr.center().y), 10.0, Icon::Audio, Color32::WHITE);
                            bp.galley(pos2(tr.left() + 17.0, tr.center().y - g.size().y / 2.0), g, Color32::WHITE);
                        }
                    }
                }
                // リンクしたクリップのずれ: 上の端の右寄り (編集拡張の ◆ / ◇ と端の「+」の手前)。名前はその手前で切る。
                // 入らない細いクリップには出さない
                let off_badge = link_offs.get(&c.id).and_then(|o| crate::state::offset_label(*o, fps_r)).and_then(|txt| {
                    let (vis_l, vis_r) = (r.left().max(area_left), r.right().min(right));
                    let reserve = if ext && self.drag.is_none() && vis_r - vis_l >= 70.0 { 48.0 } else { 28.0 };
                    let g = painter.layout_no_wrap(txt, FontId::proportional(10.0), Color32::WHITE);
                    let w = g.size().x + 8.0;
                    let x1 = vis_r - reserve;
                    (x1 - w - vis_l >= 10.0 && r.height() >= 18.0).then(|| (Rect::from_min_size(pos2(x1 - w, r.top() + 3.0), vec2(w, 14.0)), g))
                });
                if r.width() > 24.0 {
                    // 速度を変えたクリップは名前の後ろに速度 (「cam1  200%」)、静止画は頭に「静止画」
                    let label = if c.freeze {
                        tf!("静止画  {}", clip_label(p, &c.source))
                    } else if c.speed_changed() { format!("{}  {}", clip_label(p, &c.source), crate::speed_ui::percent_label(c.speed)) } else { clip_label(p, &c.source) };
                    let label = if c.disabled { tf!("(無効)  {label}") } else { label };
                    let gain = if c.muted {
                        tr!("  (ミュート)").to_string()
                    } else {
                        let mut s = if c.gain_db != 0.0 { format!("  {:+.1}dB", c.gain_db) } else { String::new() };
                        if t.kind == TrackKind::Audio {
                            if let Some(l) = c.loudness {
                                s += &format!("  {:.0}LUFS", l.integrated_lufs);
                            }
                        }
                        s
                    };
                    // 編集拡張の ◆ / ◇ (右上) の手前で切る
                    let mut lr = r.shrink(2.0);
                    if ext && self.drag.is_none() && r.right().min(right) - r.left().max(area_left) >= 70.0 {
                        lr.max.x = lr.max.x.min(r.right().min(right) - 48.0);
                    }
                    if let Some((br, _)) = &off_badge {
                        lr.max.x = lr.max.x.min(br.left() - 2.0);
                    }
                    // タイムライン・グループを丸ごと置いたクリップは、名前の頭にその種類のアイコン
                    let lp = painter.with_clip_rect(lr);
                    let icon_w = match crate::state::clip_icon(p, &c.source) {
                        Some(icon) => {
                            icons::paint_at(&lp, r.left_top() + vec2(11.0, 10.0), 12.0, icon, Color32::BLACK);
                            15.0
                        }
                        None => 0.0,
                    };
                    lp.text(r.left_top() + vec2(5.0 + icon_w, 3.0), Align2::LEFT_TOP, format!("{label}{gain}"), FontId::proportional(12.0), Color32::BLACK);
                }
                if let Some((br, g)) = off_badge {
                    painter.rect_filled(br, 3.0, Color32::from_rgb(225, 35, 35));
                    painter.rect_stroke(br, 3.0, Stroke::new(1.0, Color32::from_white_alpha(200)), StrokeKind::Inside);
                    painter.galley(pos2(br.center().x - g.size().x / 2.0, br.center().y - g.size().y / 2.0), g, Color32::WHITE);
                    if self.probe_ids.contains(&c.id) {
                        self.probe_offsets.push((c.id.clone(), br));
                    }
                }
                if selected {
                    painter.rect_stroke(r, 3.0, Stroke::new(2.0, Color32::WHITE), StrokeKind::Inside);
                } else {
                    painter.rect_stroke(r, 3.0, Stroke::new(1.0, Color32::from_black_alpha(140)), StrokeKind::Inside);
                }
                // 編集拡張: キーフレームのある時刻（閉じているとき、下の端に小さく）と、行を開く ◆ / 閉じる ▼
                if ext && self.drag.is_none() {
                    let open = self.kf.expanded.contains(&c.id);
                    let (cs, ce) = (c.start.as_f64(), c.end().as_f64());
                    if !open && !c.keyframes.is_empty() && r.height() >= 20.0 {
                        let kp = painter.with_clip_rect(r.shrink(1.0).intersect(sec));
                        let y = r.bottom() - 5.0;
                        for keys in c.keyframes.values() {
                            for k in keys {
                                let t = c.timeline_time_f64(k.time.as_f64());
                                if t >= cs - 1e-9 && t <= ce + 1e-9 {
                                    crate::keyframe_ui::diamond(&kp, pos2(x_of(t), y), 3.0, Color32::from_rgb(255, 200, 60), Stroke::new(1.0, Color32::from_black_alpha(170)));
                                }
                            }
                        }
                    }
                    // 編集拡張がオンなら全部のクリップに出す (キーフレームのないものは ◇ で薄く)。
                    // 幅があれば右上の、端の「+」(トランジションを足す。上の端の、端から 26 px まで) と重ならない所。
                    // 細いクリップは下の端の真ん中 (「+」は上の端なので重ならない)
                    let vis_l = r.left().max(area_left);
                    let vis_r = r.right().min(right);
                    let br = if vis_r - vis_l >= 70.0 {
                        Some(Rect::from_min_size(pos2(vis_r - 46.0, r.top() + 2.0), vec2(16.0, 16.0)))
                    } else if vis_r - vis_l >= 16.0 && r.height() >= 40.0 {
                        Some(Rect::from_center_size(pos2((vis_l + vis_r) / 2.0, r.bottom() - 10.0), vec2(16.0, 16.0)))
                    } else {
                        None
                    };
                    if let Some(br) = br.filter(|b| sec.contains_rect(*b)) {
                        // 外部プラグインのエフェクトの値のキーフレームも「使っている」に数える (編集拡張をオフにできない理由と揃える)
                        let has = c.has_keyframes();
                        self.kf.badges.push((c.id.clone(), br));
                        painter.rect_filled(br, 3.0, Color32::from_black_alpha(if open { 170 } else if has { 110 } else { 60 }));
                        let (sym, col) = match (open, has) {
                            (true, _) => (Icon::ArrowDown, Color32::from_rgb(255, 200, 60)),
                            (false, true) => (Icon::Keyframe, Color32::from_rgb(255, 200, 60)),
                            (false, false) => (Icon::KeyframeEmpty, Color32::from_gray(235)),
                        };
                        let hint = if open { tr!("キーフレームの行を閉じる") } else { tr!("キーフレームの行を開く (このクリップの値ごとの行をトラックの下に出す)") };
                        let b = ui.put(br, egui::Button::new(icons::atom_sized(sym, 10.0, Some(col))).small().frame(false));
                        if b.on_hover_text(hint).clicked() {
                            kf_toggle = Some(c.id.clone());
                        }
                    }
                }
            }
            if pass == 1 {
                continue;
            }
            // トランジション（クリップの上に重ねる）
            for o in trs.iter().filter(|o| o.ti == ti) {
                let Some(r) = tr_rect(o, &self.drag) else { continue };
                if r.right() < area_left || r.left() > right {
                    continue;
                }
                let sel = doc.selected_transitions.contains(&o.sel);
                painter.rect_filled(r, 3.0, if sel { Color32::from_rgb(205, 190, 255) } else { Color32::from_rgb(165, 145, 225) });
                painter.rect_stroke(r, 3.0, if sel { Stroke::new(2.0, Color32::WHITE) } else { Stroke::new(1.0, Color32::from_black_alpha(160)) }, StrokeKind::Inside);
                // 長さを変えられる端
                for (x, on) in [(r.left() + 3.0, o.mode != 1), (r.right() - 3.0, o.mode != -1)] {
                    if on && r.width() >= 18.0 {
                        painter.line_segment([pos2(x, r.top() + 4.0), pos2(x, r.bottom() - 4.0)], Stroke::new(1.5, Color32::from_black_alpha(130)));
                    }
                }
                let g = painter.layout_no_wrap(tr_name(o.sel.audio).into(), FontId::proportional(11.0), Color32::BLACK);
                if g.size().x + 16.0 <= r.width() && g.size().y <= r.height() {
                    painter.galley(pos2(r.center().x - g.size().x / 2.0, r.center().y - g.size().y / 2.0), g, Color32::BLACK);
                }
            }
            // 切れ目・端の「+」（ポインターが近いとき）
            if doc.tool == Tool::Select && self.drag.is_none() {
                if let Some(pp) = pointer.filter(|pp| rect.contains(*pp) && row_at(pp.y) == Some(ti)) {
                    if let Some((_, audio, head, pr, cut)) = plus_at(pp) {
                        let hot = pr.contains(pp);
                        painter.rect_filled(pr, 4.0, if hot { Color32::from_rgb(205, 190, 255) } else { Color32::from_rgba_unmultiplied(165, 145, 225, 230) });
                        painter.rect_stroke(pr, 4.0, Stroke::new(1.0, Color32::WHITE), StrokeKind::Inside);
                        painter.text(pr.center(), Align2::CENTER_CENTER, "+", FontId::proportional(16.0), Color32::BLACK);
                        if hot {
                            let kind = if audio { doc.default_audio_tr } else { doc.default_video_tr };
                            let what = match (cut, head) {
                                (true, _) => tf!("{}を追加", tr_name(audio)),
                                (false, true) => tf!("頭に{}を追加 (フェードイン)", tr_name(audio)),
                                (false, false) => tf!("末尾に{}を追加 (フェードアウト)", tr_name(audio)),
                            };
                            resp.clone().on_hover_text_at_pointer(tf!("{what}: {}\n種類はエフェクトの一覧で既定にしたもの", kind.label()));
                        }
                    }
                }
            }
        }
        }
        if self.show_thumbs {
            self.thumbs.end(ui.ctx());
        }

        // ---- Ctrl / Shift でくっつける: 相手の枠と、付ける側の縦線（重なるときは赤） ----
        if let Some(Drag::Move { attach: Some((b, after, _, ok)), .. }) = &self.drag {
            if let Some((ti, ci)) = seq.find_clip(b) {
                if let Some(&(_, ry, rh)) = rows.iter().find(|r| r.0 == ti) {
                    let c = &seq.tracks[ti].clips[ci];
                    let r = Rect::from_min_max(pos2(x_of(c.start.as_f64()), ry + 1.0), pos2(x_of(c.end().as_f64()), ry + rh - 1.0));
                    let col = if *ok { Color32::from_rgb(90, 220, 140) } else { Color32::from_rgb(255, 80, 80) };
                    let painter = painter.with_clip_rect(sec_of(ti));
                    painter.rect_stroke(r, 3.0, Stroke::new(2.0, col), StrokeKind::Inside);
                    let ex = if *after { r.right() } else { r.left() };
                    painter.line_segment([pos2(ex, ry - 2.0), pos2(ex, ry + rh + 2.0)], Stroke::new(3.0, col));
                    let label = match (ok, after) {
                        (false, _) => tr!("重なるので置けない"),
                        (true, true) => tr!("後ろに付ける"),
                        (true, false) => tr!("前に付ける"),
                    };
                    let g = painter.layout_no_wrap(label.into(), FontId::proportional(12.0), Color32::BLACK);
                    let br = Rect::from_min_size(label_pos(r, g.size() + vec2(8.0, 4.0), area_left, right, sec_of(ti)), g.size() + vec2(8.0, 4.0));
                    painter.rect_filled(br, 3.0, col);
                    painter.galley(br.min + vec2(4.0, 2.0), g, Color32::BLACK);
                }
            }
        }

        // ---- クリップの入れ替え: 入れ替える相手の枠（入れ替えられないときは赤） ----
        if let Some(Drag::Move { swap: Some((b, ok)), .. }) = &self.drag {
            if let Some((ti, ci)) = seq.find_clip(b) {
                if let Some(&(_, ry, rh)) = rows.iter().find(|r| r.0 == ti) {
                    let c = &seq.tracks[ti].clips[ci];
                    let r = Rect::from_min_max(pos2(x_of(c.start.as_f64()), ry + 1.0), pos2(x_of(c.end().as_f64()), ry + rh - 1.0));
                    let col = if ok.is_some() { Color32::from_rgb(255, 210, 60) } else { Color32::from_rgb(255, 80, 80) };
                    let painter = painter.with_clip_rect(sec_of(ti));
                    painter.rect_stroke(r, 3.0, Stroke::new(3.0, col), StrokeKind::Inside);
                    let label = match ok {
                        Some(false) => tr!("入れ替え"),
                        Some(true) => tr!("入れ替え (リンクは重なるので動かさない)"),
                        None => tr!("重なるので入れ替えない"),
                    };
                    let g = painter.layout_no_wrap(label.into(), FontId::proportional(12.0), Color32::BLACK);
                    // 相手のクリップがスクロールで見切れていても、札は見えている所に寄せる
                    let br = Rect::from_min_size(label_pos(r, g.size() + vec2(8.0, 4.0), area_left, right, sec_of(ti)), g.size() + vec2(8.0, 4.0));
                    painter.rect_filled(br, 3.0, col);
                    painter.galley(br.min + vec2(4.0, 2.0), g, Color32::BLACK);
                }
            }
        }

        // ---- まとめて動かす端がそれ以上動かないとき: 止めているクリップの端に赤い線。画面の外なら、札にその場所を書く ----
        let trim_stop = match &self.drag {
            Some(Drag::TrimGroup { plan, want, .. }) if plan.clamp(*want) != *want => plan.toward(*want).stop.clone(),
            _ => None,
        };
        let mut stop_at = String::new();
        if let Some((s, (ti, ci))) = trim_stop.as_ref().and_then(|s| Some((s, seq.find_clip(&s.clip)?))) {
            let (c, sec) = (&seq.tracks[ti].clips[ci], sec_of(ti));
            let e = if s.head { c.start } else { c.end() }.as_f64() + group_trim.as_ref().map_or(0, |g| g.1) as f64 / fps;
            let x = x_of(e);
            match rows.iter().find(|r| r.0 == ti) {
                Some(&(_, ry, rh)) if x >= area_left && x <= right && ry + rh > sec.top() && ry < sec.bottom() => red.push((ti, x, ry, ry + rh)),
                _ => stop_at = format!(" ({} {})", seq.tracks[ti].name, fmt_tc(e, fps)),
            }
        }
        for (ti, x, y0, y1) in red {
            painter.with_clip_rect(sec_of(ti)).line_segment([pos2(x, y0), pos2(x, y1)], Stroke::new(3.0, Color32::from_rgb(255, 80, 80)));
        }

        // ---- ドラッグ中の移動量 / トリムで変わる長さ: 掴んだクリップの上に時間で出す (吸い付いたときは吸い付きの線と同じ水色) ----
        if let Some(d) = &self.drag {
            // (掴んだクリップのトラック, 札を寄せる x, 文字)
            let info: Option<(usize, f32, String)> = match d {
                // 入れ替えるときは相手の枠に「入れ替え」と出るので、移動量は出さない
                Drag::Move { swap: Some(_), .. } => None,
                Drag::Move { cur_start, orig_start, cur_track, from_track, new_track, .. } => {
                    let mut s = fmt_delta(cur_start - orig_start, fps);
                    if *new_track {
                        s += &tf!("  {} → 新しいトラック", seq.tracks[*from_track].name);
                    } else if cur_track != from_track {
                        s += &format!("  {} → {}", seq.tracks[*from_track].name, seq.tracks[*cur_track].name);
                    }
                    Some((*cur_track, x_of(*cur_start), s))
                }
                Drag::Group { clip: Some((id, _)), orig, cur, .. } => seq.find_clip(id).map(|(ti, _)| (ti, x_of(*cur), fmt_delta(cur - orig, fps))),
                Drag::TrimL { clip, orig_start, orig_end, cur_start, .. } => seq
                    .find_clip(clip)
                    .map(|(ti, _)| (ti, x_of(*cur_start), tf!("長さ {} → {}", fmt_delta(orig_start - cur_start, fps), fmt_tc(orig_end - cur_start, fps)))),
                Drag::TrimR { clip, start, cur_end, .. } => seq.find_clip(clip).map(|(ti, ci)| {
                    let end0 = seq.tracks[ti].clips[ci].end().as_f64();
                    (ti, x_of(*cur_end), tf!("長さ {} → {}", fmt_delta(cur_end - end0, fps), fmt_tc(cur_end - start, fps)))
                }),
                // まとめて動かすとき: 掴んだクリップの長さ（両端が動いて長さが変わらないときは、境目の動き）と、動く数。止まっていれば理由も
                Drag::TrimGroup { clip, head, plan, want } => seq.find_clip(clip).map(|(ti, ci)| {
                    let d = plan.clamp(*want) as f64 / fps;
                    let (h, t) = plan.toward(*want).ends.get(clip).copied().unwrap_or((*head, !*head));
                    let mut s = if h && t {
                        tf!("境目 {}", fmt_delta(d, fps))
                    } else {
                        let dl = if h { -d } else { d };
                        tf!("長さ {} → {}", fmt_delta(dl, fps), fmt_tc(seq.tracks[ti].clips[ci].duration.as_f64() + dl, fps))
                    };
                    let e = plan.toward(*want);
                    let (n, m) = (e.count, e.count - e.stuck.len());
                    s += &if *want == 0 || n == m { tf!("  ({n} 個)") } else { tf!("  ({n} 個中 {m} 個)") };
                    if let Some(stop) = &trim_stop {
                        s += "  ";
                        s += match stop.why {
                            TrimStop::Neighbor => tr!("隣のクリップで止まっています"),
                            TrimStop::Source => tr!("素材の端で止まっています"),
                            TrimStop::OneFrame => tr!("1 フレームより短くできません"),
                            TrimStop::Zero => tr!("0 秒より前には動かせません"),
                        };
                        s += &stop_at;
                    }
                    (ti, x_of(plan.edge.as_f64() + d), s)
                }),
                _ => None,
            };
            if let Some((ti, x, text)) = info {
                if let Some(&(_, ry, _)) = rows.iter().find(|r| r.0 == ti) {
                    let sec = sec_of(ti);
                    let snapped = snapped_at.is_some();
                    let (bg, fg) = if snapped { (Color32::from_rgb(120, 220, 255), Color32::BLACK) } else { (Color32::from_rgba_unmultiplied(15, 15, 15, 230), Color32::WHITE) };
                    let g = painter.layout_no_wrap(text, FontId::monospace(12.0), fg);
                    let size = g.size() + vec2(10.0, 4.0);
                    // 右の端のトリムは札の右端を端に、ほかは左端を端に。見えている範囲に収め、クリップの行の上に置く (区画の上に余白がなければ行の上端の内側)
                    let left = if matches!(d, Drag::TrimR { .. } | Drag::TrimGroup { head: false, .. }) { x - size.x } else { x };
                    let left = left.clamp(area_left + 2.0, (right - size.x - 2.0).max(area_left + 2.0));
                    let top = (ry - size.y - 1.0).max(sec.top().max(rect.top() + RULER_H) + 1.0).min(sec.bottom() - size.y - 1.0);
                    let br = Rect::from_min_size(pos2(left, top), size);
                    painter.rect_filled(br, 3.0, bg);
                    painter.rect_stroke(br, 3.0, Stroke::new(1.0, if snapped { Color32::BLACK } else { pal.gray(140) }), StrokeKind::Inside);
                    painter.galley(br.min + vec2(5.0, 2.0), g, fg);
                }
            }
        }

        // ---- ハサミ: 切る位置の表示 ----
        if doc.tool == Tool::Razor && self.drag.is_none() {
            if let Some(p) = pointer.filter(|p| rect.contains(*p)) {
                if shift && on_tracks(p) {
                    // Shift を押している間: すべてのトラックにまたがる縦の線（クリックでこの位置のすべてのトラックを切る）。
                    // 切れるクリップのある行は太く、ない行は細く
                    let at = razor_at(doc, p.x, None);
                    let x = x_of(at.as_f64());
                    let red = Color32::from_rgb(255, 80, 80);
                    for (ti, ry, rh) in rows.iter().map(|r| (r.0, r.1, r.2)) {
                        let sec = sec_of(ti);
                        let (y0, y1) = (ry.max(sec.top()), (ry + rh).min(sec.bottom()));
                        if y0 < y1 {
                            let cut = !seq.tracks[ti].locked && seq.tracks[ti].clips.iter().any(|c| c.start < at && at < c.end());
                            painter.line_segment([pos2(x, y0), pos2(x, y1)], if cut { Stroke::new(2.5, red) } else { Stroke::new(1.0, red.gamma_multiply(0.7)) });
                        }
                    }
                    let tip = ui.painter().layout_no_wrap(tr!("すべてのトラックを切る").into(), FontId::proportional(11.0), Color32::WHITE);
                    let tr = Rect::from_min_size(pos2(x + 6.0, p.y - tip.size().y - 10.0), tip.size() + vec2(8.0, 4.0));
                    painter.rect_filled(tr, 3.0, red.gamma_multiply(0.85));
                    painter.galley(tr.min + vec2(4.0, 2.0), tip, Color32::WHITE);
                } else if let Some((ti, ci, _)) = cut_hit(p) {
                    // 切れるクリップすべて (リンクがオンなら、リンクしていて切る位置を含むクリップも) の行に赤い線
                    let at = razor_at(doc, p.x, Some(&seq.tracks[ti].clips[ci]));
                    let x = x_of(at.as_f64());
                    let mut cut: Vec<usize> = doc.split_targets(&seq.tracks[ti].clips[ci].id, at).iter().filter_map(|id| seq.find_clip(id).map(|f| f.0)).collect();
                    if !cut.contains(&ti) {
                        cut.push(ti);
                    }
                    for &(ri, ry, rh) in rows.iter().filter(|r| cut.contains(&r.0)) {
                        let sec = sec_of(ri);
                        let (y0, y1) = (ry.max(sec.top()), (ry + rh).min(sec.bottom()));
                        if y0 < y1 {
                            painter.line_segment([pos2(x, y0), pos2(x, y1)], Stroke::new(2.0, Color32::from_rgb(255, 80, 80)));
                        }
                    }
                }
            }
        }

        // ---- 素材パネルからのドラッグ&ドロップと、ファイルをウィンドウへ直接ドラッグしている間 ----
        // どちらも置く所は Geom::drop_target（吸い付きはスナップの設定に従い、Alt を押している間は吸い付かない。見出しの上は 0 秒）、
        // 表示は置くクリップの長さの枠（吸い付いたらその線も）。ファイルを落としたときも同じ Geom::drop_at で置く (main.rs)
        // 別の窓から運んでいるときは、その位置 (`ext_drag`) をポインターの代わりにする
        let ext_dnd = self.ext_drag.filter(|(p, _)| rect.contains(*p));
        let dnd_ptr = ext_dnd.map(|e| e.0).or(pointer);
        let ghost: Option<(Pos2, DropGhost)> = if let Some(pl) = dnd_hover::<crate::media_ui::MediaDrag>(&resp, ext_dnd) {
            if let Some((p, _)) = ext_dnd {
                // 札は運んでいる窓に出るので、こちらの窓にも出す
                crate::media_ui::drag_label(ui.ctx(), p, &pl.label);
            }
            // 置くもの (選んでいる素材をまとめて運んでいれば全部)。置けないものは置くときと同じく飛ばす
            let items = doc.place_sources(&pl.all).0.into_iter().map(|i| i.0).collect();
            dnd_ptr.map(|p| (p, DropGhost { label: pl.label.clone(), items }))
        } else {
            self.file_hover.filter(|p| rect.contains(*p)).map(|p| (p, self.file_ghost.clone().unwrap_or_default()))
        };
        self.ghost_rect = None;
        self.ghost_rects.clear();
        if let Some((p, gh)) = ghost {
            if let Some((t, s, row)) = self.geom.as_ref().and_then(|g| g.drop_target(p)) {
                if s.is_some() {
                    snapped_at = s;
                }
                // 置く所は離したときと同じ計算 (`plan_placement`)。落とす所・中身・編集が変わったときだけ計算し直す
                let at = doc.snap(t);
                let key = (doc.revision(), at, row, gh.items);
                if self.ghost_plan.as_ref().is_none_or(|(k, _)| *k != key) {
                    let plan = crate::state::plan_placement(seq, &key.3, at, &key.2, doc.editor.project.next_id);
                    self.ghost_plan = Some((key, plan));
                }
                let plan = &self.ghost_plan.as_ref().unwrap().1;
                // 新しく足すトラックの行: 映像は一番上の映像トラックの上へ、音声は一番下の音声トラックの下へ積む
                // (区画の外に出るときは、区画の端に重ねて見えるようにする)
                let new_row = |id: &str| -> Option<(f32, f32, Rect, String)> {
                    let (_, kind, name) = plan.new_tracks.iter().find(|n| n.0 == id)?;
                    let k = plan.new_tracks.iter().filter(|n| n.1 == *kind).position(|n| n.0 == id)? as f32;
                    Some(match kind {
                        TrackKind::Video => ((video_top - vh * (k + 1.0)).max(sec_v.top()), vh, sec_v, name.clone()),
                        TrackKind::Audio => ((audio_bottom + ah * k).min(sec_a.bottom() - ah), ah, sec_a, name.clone()),
                    })
                };
                for (id, _, _) in &plan.new_tracks {
                    if let Some((y, h, sec, name)) = new_row(id) {
                        let band = Rect::from_min_max(pos2(area_left, y), pos2(right, y + h));
                        let bp = painter.with_clip_rect(sec);
                        bp.rect_filled(band, 0.0, pal.accent_fill(30));
                        bp.rect_stroke(band.shrink(0.5), 0.0, Stroke::new(1.0, pal.accent()), StrokeKind::Inside);
                        let g = bp.layout_no_wrap(tf!("+ 新しいトラック  {name}"), FontId::proportional(11.0), pal.gray(235));
                        bp.galley(pos2(right - g.size().x - 6.0, y + 3.0), g, pal.gray(235));
                    }
                }
                for it in &plan.items {
                    let (a, b) = (it.start.as_f64(), (it.start + it.dur).as_f64());
                    for (k, tid) in it.video.iter().chain(&it.audio).enumerate() {
                        let place = match rows.iter().find(|r| seq.tracks[r.0].id == *tid) {
                            Some(&(ti, ry, rh)) => Some((ry, rh, sec_of(ti), tid.clone())),
                            None => new_row(tid).map(|(y, h, sec, name)| (y, h, sec, name)),
                        };
                        let Some((ry, rh, sec, key)) = place else { continue };
                        let r = Rect::from_min_max(pos2(x_of(a), ry + 2.0), pos2(x_of(b).max(x_of(a) + 3.0), ry + rh - 2.0));
                        let gp = painter.with_clip_rect(sec);
                        gp.rect_filled(r, 3.0, pal.accent_fill(90));
                        gp.rect_stroke(r, 3.0, Stroke::new(2.0, pal.accent()), StrokeKind::Inside);
                        // 名前は置くもの 1 つの最初のクリップにだけ
                        if k == 0 {
                            gp.with_clip_rect(r.intersect(sec)).text(r.left_top() + vec2(5.0, 3.0), Align2::LEFT_TOP, &it.label, FontId::proportional(12.0), pal.gray(255));
                        }
                        if self.ghost_rect.is_none() {
                            self.ghost_rect = Some(r);
                        }
                        self.ghost_rects.push((key, r));
                    }
                }
            }
            // ファイルのときも、素材パネルからのドラッグと同じくポインターの横に名前の札を出す
            if self.file_hover.is_some() {
                crate::media_ui::drag_label(ui.ctx(), p, &gh.label);
            }
        } else {
            self.ghost_plan = None;
        }
        if let Some(pl) = dnd_drop::<crate::media_ui::MediaDrag>(&resp, ext_dnd) {
            if let Some((t, _, row)) = dnd_ptr.and_then(|p| self.geom.as_ref()?.drop_target(p)) {
                let at = doc.snap(t);
                // 選んでいる素材をまとめて運んでいれば、落とした位置から横に並べて隙間なく置く (1 回の「元に戻す」で戻る)。
                // トラックの外に落としたら、新しいトラックを足して置く
                match doc.place_many_into(pl.all.clone(), at, row) {
                    Ok((n, skipped)) if pl.all.len() > 1 => {
                        *msg = Some(match skipped {
                            Some(e) => tf!("{n} 個をタイムラインに並べて置きました ({e})"),
                            None => tf!("{n} 個をタイムラインに並べて置きました"),
                        })
                    }
                    Ok((_, Some(e))) | Err(e) => *msg = Some(e),
                    Ok(_) => {}
                }
            }
        }

        // ---- エフェクトの一覧からのドラッグ&ドロップ ----
        // トランジションはポインターの下のクリップの近い方の端 (隣に接するクリップがあればその切れ目、なければフェード)。
        // エフェクトはポインターの下のクリップに付ける。トラックの種類 (映像 / 音声) が合う所だけ
        let fx_target = |p: Pos2, fx: crate::fx_ui::Fx| -> Option<(usize, usize, bool)> {
            let ti = row_at(p.y)?;
            let t = &seq.tracks[ti];
            if t.locked || (t.kind == TrackKind::Video) != fx.is_video() || p.x < area_left {
                return None;
            }
            let tt = t_of(p.x);
            let ci = t.clips.iter().position(|c| c.start.as_f64() <= tt && tt < c.end().as_f64())?;
            let c = &t.clips[ci];
            Some((ti, ci, tt < (c.start.as_f64() + c.end().as_f64()) / 2.0))
        };
        if let Some(pl) = dnd_hover::<crate::fx_ui::FxDrag>(&resp, ext_dnd) {
            let fx = pl.0;
            if let Some((p, _)) = ext_dnd {
                crate::media_ui::drag_label(ui.ctx(), p, fx.label());
            }
            if let Some((ti, ci, head)) = dnd_ptr.and_then(|p| fx_target(p, fx)) {
                if let Some(&(_, ry, rh)) = rows.iter().find(|r| r.0 == ti) {
                    let t = &seq.tracks[ti];
                    let c = &t.clips[ci];
                    let r = match fx {
                        crate::fx_ui::Fx::Transition(k) => {
                            // 離したときに付く長さで (末尾の先に接しているクリップがあれば、その頭に付く)
                            let joined = t.clips.get(ci + 1).filter(|n| !head && n.start == c.end());
                            let at = crate::state::TrSel { clip: joined.unwrap_or(c).id.clone(), audio: t.kind == TrackKind::Audio, head: head || joined.is_some() };
                            let d = doc.new_transition_length(&at, k).map_or(0.0, |d| d.as_f64());
                            let (a, b) = if head {
                                let s = c.start.as_f64();
                                if ci > 0 && t.clips[ci - 1].end() == c.start { (s - d / 2.0, s + d / 2.0) } else { (s, s + d) }
                            } else {
                                let e = c.end().as_f64();
                                if t.clips.get(ci + 1).is_some_and(|n| n.start == c.end()) { (e - d / 2.0, e + d / 2.0) } else { (e - d, e) }
                            };
                            Rect::from_min_max(pos2(x_of(a), ry + 2.0), pos2(x_of(b).max(x_of(a) + 12.0), ry + 2.0 + (rh - 4.0).min(20.0)))
                        }
                        _ => clip_rect(c, ry, rh),
                    };
                    let painter = painter.with_clip_rect(sec_of(ti));
                    // インターレース解除は動画の素材のクリップだけ (文字・画像・グループは使えないことを灰色の枠と理由で示す)
                    let refuse = match fx {
                        crate::fx_ui::Fx::Deinterlace => crate::fx_ui::deinterlace_media(&doc.editor.project, c).err(),
                        _ => None,
                    };
                    if let Some(why) = refuse {
                        painter.rect_filled(r, 3.0, Color32::from_rgba_unmultiplied(60, 60, 60, 150));
                        painter.rect_stroke(r, 3.0, Stroke::new(2.0, Color32::from_rgb(150, 150, 150)), StrokeKind::Inside);
                        painter.text(r.left_top() + vec2(4.0, 2.0), Align2::LEFT_TOP, tf!("{}: {why}には使えません", fx.label()), FontId::proportional(11.0), Color32::from_rgb(230, 230, 230));
                        ui.ctx().set_cursor_icon(egui::CursorIcon::NotAllowed);
                    } else {
                        painter.rect_filled(r, 3.0, Color32::from_rgba_unmultiplied(165, 145, 225, 120));
                        painter.rect_stroke(r, 3.0, Stroke::new(2.0, Color32::from_rgb(205, 190, 255)), StrokeKind::Inside);
                        let label = if fx == crate::fx_ui::Fx::Deinterlace { tr!("インターレース解除: 素材の映像の設定を開く").to_string() } else { fx.label().to_string() };
                        painter.text(r.left_top() + vec2(4.0, 2.0), Align2::LEFT_TOP, label, FontId::proportional(11.0), Color32::WHITE);
                    }
                }
            }
        }
        if let Some(pl) = dnd_drop::<crate::fx_ui::FxDrag>(&resp, ext_dnd) {
            let fx = pl.0;
            match dnd_ptr.and_then(|p| fx_target(p, fx)) {
                Some((ti, ci, head)) => {
                    let id = seq.tracks[ti].clips[ci].id.clone();
                    doc.selected_track = Some(seq.tracks[ti].id.clone());
                    let r = match fx {
                        crate::fx_ui::Fx::Transition(k) => doc.place_transition(&id, !k.is_video(), head, Some(k)),
                        crate::fx_ui::Fx::Stabilize => {
                            doc.selected = vec![id.clone()];
                            doc.selected_transitions.clear();
                            crate::stabilize_ui::enable(doc, &id).map(|m| *msg = Some(m))
                        }
                        crate::fx_ui::Fx::Color => {
                            doc.selected = vec![id.clone()];
                            doc.selected_transitions.clear();
                            crate::color_ui::enable(doc, &id).map(|m| *msg = Some(m))
                        }
                        crate::fx_ui::Fx::ChromaKey => {
                            doc.selected = vec![id.clone()];
                            doc.selected_transitions.clear();
                            crate::key_ui::enable(doc, &id).map(|m| *msg = Some(m))
                        }
                        crate::fx_ui::Fx::Vr => {
                            doc.selected = vec![id.clone()];
                            doc.selected_transitions.clear();
                            crate::vr_ui::enable(doc, &id).map(|m| *msg = Some(m))
                        }
                        crate::fx_ui::Fx::Video(k) => {
                            doc.selected = vec![id.clone()];
                            doc.selected_transitions.clear();
                            crate::effects_ui::add(doc, &id, k).map(|m| *msg = Some(m))
                        }
                        crate::fx_ui::Fx::TextShow(i) => {
                            doc.selected = vec![id.clone()];
                            doc.selected_transitions.clear();
                            crate::effects_ui::set_show(doc, &id, Some(i)).map(|m| *msg = Some(m))
                        }
                        crate::fx_ui::Fx::OwnText(n) => {
                            doc.selected = vec![id.clone()];
                            doc.selected_transitions.clear();
                            crate::effects_ui::set_own(doc, &id, n).map(|m| *msg = Some(m))
                        }
                        // エフェクトとしては付けず、そのクリップの素材の映像の設定の画面を開く (素材ごとの処理)
                        crate::fx_ui::Fx::Deinterlace => match crate::fx_ui::deinterlace_media(&doc.editor.project, &seq.tracks[ti].clips[ci]) {
                            Ok(mid) => {
                                doc.selected = vec![id.clone()];
                                doc.selected_transitions.clear();
                                self.open_source = Some(mid);
                                Ok(())
                            }
                            Err(why) => Err(tf!("インターレース解除は動画の素材のクリップにだけ使えます ({why}には使えません)")),
                        },
                        crate::fx_ui::Fx::Loudness => {
                            doc.selected = vec![id.clone()];
                            doc.selected_transitions.clear();
                            let cmd = Command::SetClipLoudness { timeline_id: doc.seq_id.clone(), clip_id: id.clone(), target: Some(crate::loudness_ui::DEFAULT_TARGET) };
                            doc.apply(cmd).map(|_| *msg = Some(tr!("ラウドネスを揃える設定を付けました (インスペクターで目標を変えられます)").into()))
                        }
                    };
                    if let Err(e) = r {
                        *msg = Some(e);
                    }
                }
                None => *msg = Some(tf!("「{}」は{}のトラックのクリップの上に置いてください", fx.label(), if fx.is_video() { tr!("映像") } else { tr!("音声") })),
            }
        }

        // ---- 目盛り ----
        let ruler = Rect::from_min_max(pos2(area_left, rect.top()), pos2(right, rect.top() + RULER_H));
        painter.rect_filled(ruler, 0.0, pal.gray(40));
        let ticks = ruler_ticks(fps, pps, vs, vs + area_w as f64 / pps, doc.audio_samples.then(|| doc.sample_rate() as f64));
        // 大きい目盛りは、トラックの上にも薄い縦線を引く（拡大したときに位置を追いやすいように）
        let grid = painter.with_clip_rect(Rect::from_min_max(pos2(area_left, top), pos2(right, tracks_bottom)));
        for tk in &ticks {
            let x = x_of(tk.t);
            if x < area_left {
                continue;
            }
            let (h, g) = match tk.level {
                2 => (12.0, 150),
                1 => (7.0, 110),
                _ => (4.0, 85),
            };
            painter.line_segment([pos2(x, ruler.bottom() - h), pos2(x, ruler.bottom())], Stroke::new(1.0, pal.gray(g)));
            if tk.level == 2 {
                grid.line_segment([pos2(x, top), pos2(x, tracks_bottom)], Stroke::new(1.0, pal.veil(14)));
                painter.text(pos2(x + 3.0, ruler.top() + 1.0), Align2::LEFT_TOP, &tk.label, FontId::proportional(10.0), pal.gray(180));
            }
        }
        // イン・アウト
        if doc.in_point.is_some() || doc.out_point.is_some() {
            let a = doc.in_point.unwrap_or(0.0);
            let b = doc.out_point.unwrap_or(doc.duration());
            painter.rect_filled(Rect::from_min_max(pos2(x_of(a).max(area_left), ruler.bottom() - 5.0), pos2(x_of(b), ruler.bottom())), 0.0, Color32::from_rgb(90, 140, 230));
        }
        // マーカー
        for m in &seq.markers {
            let t = match &self.drag {
                Some(Drag::Marker { id, cur }) if id == &m.id => *cur,
                Some(Drag::Group { markers, orig, cur, .. }) if markers.contains(&m.id) => m.time.as_f64() + cur - orig,
                _ => m.time.as_f64(),
            };
            let x = x_of(t);
            let col = marker_color(m.color.as_deref());
            let sel = doc.selected_markers.contains(&m.id);
            let (hw, hh) = if sel { (7.0, 12.0) } else { (5.0, 9.0) };
            // 範囲のあるマーカー: 目盛りの下端に帯 (名前の文字にかからない高さ)、アウトに細い線
            let end = match &self.drag {
                Some(Drag::MarkerEnd { id, cur, .. }) if id == &m.id => Some(*cur),
                _ => (m.duration > Rational::ZERO).then(|| t + m.duration.as_f64()),
            };
            if let Some(te) = end {
                let xe = x_of(te);
                if xe >= area_left {
                    let [r, g, b, _] = col.to_array();
                    let band = Rect::from_min_max(pos2(x.max(area_left), ruler.bottom() - 4.0), pos2(xe.min(right), ruler.bottom()));
                    painter.rect_filled(band, 1.0, Color32::from_rgba_unmultiplied(r, g, b, if sel { 200 } else { 130 }));
                    if xe <= right {
                        // アウトのつまみ (ドラッグで長さを変える)
                        painter.rect_filled(Rect::from_min_max(pos2(xe - 1.5, ruler.bottom() - hh), pos2(xe + 1.5, ruler.bottom())), 1.0, col);
                        painter.line_segment([pos2(xe, ruler.bottom() - 4.0), pos2(xe, tracks_bottom)], Stroke::new(1.0, Color32::from_rgba_unmultiplied(r, g, b, if sel { 100 } else { 35 })));
                    }
                }
            }
            if x < area_left {
                continue;
            }
            painter.add(egui::Shape::convex_polygon(
                vec![pos2(x, ruler.bottom()), pos2(x - hw, ruler.bottom() - hh), pos2(x + hw, ruler.bottom() - hh)],
                col,
                if sel { Stroke::new(1.5, pal.gray(255)) } else { Stroke::NONE },
            ));
            let [r, g, b, _] = col.to_array();
            painter.line_segment([pos2(x, ruler.bottom()), pos2(x, tracks_bottom)], Stroke::new(1.0, Color32::from_rgba_unmultiplied(r, g, b, if sel { 140 } else { 60 })));
            painter.text(pos2(x + hw + 1.0, ruler.bottom() - 11.0), Align2::LEFT_BOTTOM, &m.name, FontId::proportional(10.0), pal.fg(col));
        }
        // 範囲選択の枠
        if let Some(r) = marquee_rect {
            let r = r.intersect(Rect::from_min_max(pos2(area_left, rect.top()), pos2(right, tracks_bottom)));
            painter.rect_filled(r, 0.0, pal.accent_fill(60));
            painter.rect_stroke(r, 0.0, Stroke::new(1.5, pal.accent()), StrokeKind::Inside);
        }
        // スナップした位置
        if let Some(s) = snapped_at {
            let x = x_of(s);
            painter.line_segment([pos2(x, rect.top()), pos2(x, tracks_bottom)], Stroke::new(1.0, pal.fg(Color32::from_rgb(120, 220, 255))));
        }
        // 表示中のフレーム: フレーム単位まで拡大したら、目盛りの下端に再生位置と同じ色の線で幅を示す
        // (イン・アウトの帯 (高さ 5) と重なっても、帯の上の方が見える高さ)
        if let Some((a, b)) = current_frame(pos, fps, &ticks) {
            let (xa, xb) = (x_of(a).max(area_left), x_of(b).min(right));
            if xb > xa {
                painter.rect_filled(Rect::from_min_max(pos2(xa, ruler.bottom() - 3.0), pos2(xb, ruler.bottom())), 0.0, Color32::from_rgb(255, 70, 70));
            }
        }
        // 再生位置
        let px = x_of(pos);
        if px >= area_left && px <= right {
            painter.line_segment([pos2(px, rect.top()), pos2(px, tracks_bottom)], Stroke::new(2.0, Color32::from_rgb(255, 70, 70)));
            painter.add(egui::Shape::convex_polygon(vec![pos2(px - 6.0, rect.top()), pos2(px + 6.0, rect.top()), pos2(px, rect.top() + 9.0)], Color32::from_rgb(255, 70, 70), Stroke::NONE));
        }

        // ---- トラックのヘッダー ----
        let header_bg = Rect::from_min_max(rect.min, pos2(area_left, rect.bottom()));
        painter.rect_filled(header_bg, 0.0, pal.gray(34));
        // トラックの追加・削除（見出しの右クリック）。トラックの行は後から登録するので上になる
        let mut track_ops: Vec<TrackOp> = Vec::new();
        let head_rest = Rect::from_min_max(pos2(rect.left(), rect.top() + RULER_H), header_bg.max);
        ui.interact(head_rest, egui::Id::unique("track-head-bg"), Sense::click()).context_menu(|ui| track_menu(ui, None, &mut track_ops));
        // 現在時刻（クリックして直接入力）
        let tc_rect = Rect::from_min_size(pos2(rect.left() + 4.0, rect.top() + 2.0), vec2(HEADER_W - 10.0, RULER_H - 4.0));
        match self.tc_edit.as_mut() {
            Some(buf) => {
                let r = ui.put(tc_rect, egui::TextEdit::singleline(buf).font(FontId::monospace(13.0)).id(egui::Id::unique("tc-edit")));
                // 入力を始めたときだけフォーカスを移す（毎フレーム取り直すと、別の場所をクリックしても入力が終わらない）
                if std::mem::take(&mut self.tc_focus) {
                    r.request_focus();
                }
                let (enter, esc) = ui.input(|i| (i.key_pressed(egui::Key::Enter), i.key_pressed(egui::Key::Escape)));
                if esc {
                    self.tc_edit = None;
                } else if enter || r.lost_focus() {
                    // Enter でも、別の場所をクリックしてフォーカスが外れたときも確定する
                    match parse_tc(buf, fps, pos) {
                        Some(t) => doc.seek(t),
                        None => *msg = Some(tf!("時刻の形式が違います: {buf} ({})", lemonteavideo_i18n::tr(lemonteavideo_ui::TIMECODE_INPUT_HELP))),
                    }
                    self.tc_edit = None;
                }
            }
            None => {
                painter.text(pos2(rect.left() + 6.0, rect.top() + 5.0), Align2::LEFT_TOP, fmt_tc(pos, fps), FontId::monospace(13.0), pal.pick(Color32::from_rgb(255, 120, 120), Color32::from_rgb(200, 30, 30)));
                let r = ui.interact(tc_rect, egui::Id::unique("tc-click"), Sense::click()).on_hover_text(tr!("クリックして時刻を入力\n例: 1:02:03:15 (時:分:秒:フレーム)、1:02:03.5、90 (秒)、+10 / -2.5 (今の位置から)"));
                if r.hovered() {
                    ui.ctx().set_cursor_icon(CursorIcon::Text);
                }
                if r.clicked() {
                    self.tc_edit = Some(fmt_tc(pos, fps));
                    self.tc_focus = true;
                }
            }
        }
        let mut toggles: Vec<(String, bool)> = Vec::new();
        let mut lock_toggles: Vec<(String, bool)> = Vec::new();
        for &(ti, ry, rh) in &rows {
            let sec = sec_of(ti);
            if ry + rh <= sec.top() || ry >= sec.bottom() {
                continue;
            }
            let painter = painter.with_clip_rect(sec);
            let t = &seq.tracks[ti];
            let hr = Rect::from_min_max(pos2(rect.left(), ry), pos2(area_left - 1.0, ry + rh - 1.0));
            let sel = doc.selected_track.as_deref() == Some(t.id.as_str());
            painter.rect_filled(hr, 0.0, if sel { pal.gray(52) } else { pal.gray(40) });
            // マルチカメラ: アングルの色の印と、音声トラックは名前の頭に音符のアイコン（音声だけのアングルはその旨）
            let multicam = seq.kind == lemonteavideo_core::SequenceKind::Multicam;
            let note = multicam && t.kind == TrackKind::Audio;
            let mut info = t.name.clone();
            if let Some(i) = multicam.then(|| seq.angle_index(seq.audio_angle_of(t).unwrap_or(&t.id))).flatten() {
                painter.rect_filled(Rect::from_min_size(hr.min, vec2(3.0, hr.height())), 0.0, angle_color(i));
            }
            if t.matte.is_some() {
                info += tr!(" (マット)");
            }
            if t.gain_db != 0.0 {
                info += &format!(" {:+.1}dB", t.gain_db);
            }
            let name_x = if note { 21.0 } else { 6.0 };
            if note {
                icons::paint_at(&painter.with_clip_rect(hr), hr.left_top() + vec2(13.0, 12.0), 12.0, Icon::Audio, pal.text());
            }
            let btn = Rect::from_min_size(pos2(hr.right() - 58.0, hr.top() + 4.0), vec2(54.0, 18.0));
            // 名前はボタンの手前まで（収まらなければ … で切り、マウスを乗せると全部出す）
            let name_galley = header_name_galley(&painter, info, (btn.left() - 26.0 - hr.left() - name_x).max(0.0), pal.text()); // 鍵のボタン (ボタンの 22 前) の手前まで
            let elided = name_galley.elided.then(|| name_galley.text().to_string());
            painter.with_clip_rect(hr).galley(hr.left_top() + vec2(name_x, 5.0), name_galley, pal.text());
            let label = match (t.kind, t.muted) {
                (TrackKind::Video, false) => tr!("表示" @ "トラック"),
                (TrackKind::Video, true) => tr!("非表示"),
                (TrackKind::Audio, false) => tr!("音あり"),
                (TrackKind::Audio, true) => tr!("ミュート"),
            };
            let hint = match (multicam, t.kind) {
                (true, TrackKind::Audio) if t.angle.is_none() => tr!("マルチカメラの音声だけのアングル: 「音あり」がミックスに含める (同期と音声の調整の「音声」と同じ)"),
                (true, TrackKind::Audio) => tr!("マルチカメラのアングルの音声: 「音あり」がミックスに含める (同期と音声の調整の「音声」と同じ)"),
                (true, TrackKind::Video) => tr!("マルチカメラのアングルの映像を使うか"),
                _ => "",
            };
            // 名前の所のクリック・右クリック: 見出し全体で受ける。鍵・表示のボタンより先に登録する (後に置いたものが上になるので、
            // ボタンの上はボタンが受け、ボタンの下や間はここが受ける)
            let click = ui.interact(hr.intersect(sec), egui::Id::unique(("track-head", &t.id)), Sense::click());
            let click = match elided {
                Some(full) => click.on_hover_text(full),
                None => click,
            };
            if click.clicked() {
                doc.selected_track = Some(t.id.clone());
                doc.selected.clear();
            }
            click.context_menu(|ui| track_menu(ui, Some((t.id.as_str(), t.name.as_str(), t.clips.len())), &mut track_ops));
            // 鍵（ロック）: 表示・音ありのボタンの左
            let lock_btn = Rect::from_min_size(pos2(btn.left() - 22.0, btn.top()), vec2(18.0, 18.0));
            if sec.contains_rect(lock_btn) {
                let tip = if t.locked { tr!("ロック中: このトラックのクリップは選べず、移動・削除・トリム・分割できません。削除して詰める・隙間を詰めるときも動きません (押すと外す)") } else { tr!("トラックをロックする (クリップを選べず、動かせなくなります。削除して詰めるときも動きません)") };
                let b = ui.put(lock_btn, egui::Button::new(icons::atom_sized(if t.locked { Icon::Lock } else { Icon::Unlock }, 11.0, None)).selected(t.locked)).on_hover_text(tip);
                if b.clicked() {
                    lock_toggles.push((t.id.clone(), !t.locked));
                }
            }
            // ボタンは区画の中に収まっているときだけ（スクロールで半分隠れた行には出さない）
            if sec.contains_rect(btn) {
                let b = ui.put(btn, egui::Button::new(egui::RichText::new(label).size(10.0)).wrap_mode(egui::TextWrapMode::Extend).selected(t.muted));
                let b = if hint.is_empty() { b } else { b.on_hover_text(hint) };
                if b.clicked() {
                    toggles.push((t.id.clone(), !t.muted));
                }
            }
        }
        for op in track_ops {
            let r = match op {
                TrackOp::Add(kind) => add_track(doc, kind),
                TrackOp::Remove(track_id) => {
                    if doc.selected_track.as_deref() == Some(track_id.as_str()) {
                        doc.selected_track = None;
                    }
                    let sid = doc.seq_id.clone();
                    doc.apply(Command::RemoveTrack { timeline_id: sid, track_id }).map(|_| ())
                }
            };
            if let Err(e) = r {
                *msg = Some(e);
            }
        }
        // 編集拡張: 展開した行
        let xm = crate::keyframe_ui::XMap { area_left, right, view_start: vs, pps, fps: doc.fps() };
        if !lanes.is_empty() {
            self.kf.lanes_ui(ui, doc, &painter, rect.left(), xm, &lanes, msg);
        }
        if let Some(gr) = graph_rect {
            let gxm = crate::keyframe_ui::XMap { right: gr.right() - SB, ..xm };
            self.kf.graph_ui(ui, doc, gr, gxm, msg);
        }
        for (track_id, locked) in lock_toggles {
            let sid = doc.seq_id.clone();
            if let Err(e) = doc.apply(Command::SetTrackLock { timeline_id: sid, track_id, locked }) {
                *msg = Some(e);
            }
        }
        for (track_id, muted) in toggles {
            let sid = doc.seq_id.clone();
            if let Err(e) = doc.apply(Command::SetTrack { timeline_id: sid, track_id, name: None, muted: Some(muted), gain_db: None }) {
                *msg = Some(e);
            }
        }

        // ---- 映像と音声の区画の境目（ドラッグで割合を変える。ダブルクリックで半分に戻す） ----
        let div = Rect::from_min_max(pos2(rect.left(), div_y - DIV / 2.0), pos2(right, div_y + DIV / 2.0));
        painter.rect_filled(div, 0.0, pal.gray(14));
        let dr = ui.interact(div, egui::Id::unique("tl-split"), Sense::click_and_drag()).on_hover_text(tr!("ドラッグで映像と音声の区画の高さを変える (ダブルクリックで半分ずつに戻す)"));
        if dr.hovered() || dr.dragged() {
            ui.ctx().set_cursor_icon(CursorIcon::ResizeVertical);
        }
        if dr.dragged() {
            if let Some(p) = dr.interact_pointer_pos() {
                self.split = ((p.y - top) / (tracks_bottom - top).max(1.0)).clamp(0.1, 0.9);
            }
        }
        if dr.double_clicked() {
            self.split = 0.0;
        }

        // ---- 縦のスクロールバー（映像の区画・音声の区画） ----
        // つまみの端をドラッグすると、その区画のトラックの高さが変わる（つまみを短くすると高く、端の外まで伸ばすと低く）。ダブルクリックで既定の高さ
        let bar_col = |active: bool| if active { pal.gray(170) } else { pal.gray(120) };
        for (video, sec, total, n) in [(true, sec_v, total_v, vids.len()), (false, sec_a, total_a, auds.len())] {
            let track = Rect::from_min_max(pos2(right, sec.top()), pos2(rect.right(), sec.bottom()));
            painter.rect_filled(track, 0.0, pal.gray(30));
            let len = track.height().max(1.0);
            let visible = sec.height().max(1.0);
            let content = total.max(visible);
            let scroll = if video { self.scroll_v } else { self.scroll_a };
            // u: 区画の端（映像は下端 = V1 の側、音声は上端 = A1 の側）からの距離
            let u_of = |y: f32| if video { track.bottom() - y } else { y - track.top() };
            let y_of = |u: f32| if video { track.bottom() - u } else { track.top() + u };
            let uh = (visible / content * len).clamp(16.0_f32.min(len), len);
            let u0 = (scroll / content * len).min(len - uh).max(0.0);
            let r = ui.interact(track, egui::Id::unique(("tl-vbar", video)), Sense::click_and_drag()).on_hover_text(if video {
                tr!("映像のトラックの縦スクロール。つまみの端をドラッグで高さを変える (ダブルクリックで既定の高さ)")
            } else {
                tr!("音声のトラックの縦スクロール。つまみの端をドラッグで高さを変える (ダブルクリックで既定の高さ)")
            });
            let on_end = |u: f32| (u - u0).abs() <= BAR_EDGE || (u - (u0 + uh)).abs() <= BAR_EDGE;
            if let Some(p) = r.hover_pos() {
                if self.bar.is_none() && on_end(u_of(p.y)) {
                    ui.ctx().set_cursor_icon(CursorIcon::ResizeVertical);
                }
            }
            if r.drag_started() {
                if let Some(p) = ui.input(|i| i.pointer.press_origin()) {
                    let u = u_of(p.y);
                    let h0 = if video { vh } else { ah };
                    self.bar = Some(if (u - u0).abs() <= BAR_EDGE {
                        Bar::VEnd { video, near: true, fixed: u0 + uh, h0, uh0: uh }
                    } else if (u - (u0 + uh)).abs() <= BAR_EDGE {
                        Bar::VEnd { video, near: false, fixed: u0, h0, uh0: uh }
                    } else if u > u0 && u < u0 + uh {
                        Bar::VMove { video, u_ptr: u, u0 }
                    } else {
                        // つまみの外: そこへつまみの中央を移して動かす
                        Bar::VMove { video, u_ptr: u, u0: u - uh / 2.0 }
                    });
                }
            }
            if r.clicked() {
                if let Some(p) = r.interact_pointer_pos() {
                    let u = u_of(p.y);
                    if !(u > u0 && u < u0 + uh) {
                        let sc = ((u - uh / 2.0) / len * content).max(0.0);
                        if video { self.scroll_v = sc } else { self.scroll_a = sc }
                    }
                }
            }
            if r.double_clicked() {
                if video { self.video_h = 0.0 } else { self.audio_h = 0.0 }
            }
            if let (true, Some(b), Some(p)) = (r.dragged(), self.bar, r.interact_pointer_pos()) {
                let u = u_of(p.y);
                match b {
                    Bar::VMove { video: v, u_ptr, u0: s0 } if v == video => {
                        let sc = ((s0 + u - u_ptr) / len * content).max(0.0);
                        if video { self.scroll_v = sc } else { self.scroll_a = sc }
                    }
                    Bar::VEnd { video: v, near, fixed, h0, uh0 } if v == video && n > 0 => {
                        // 動かした端と動かさない端から、つまみの位置と長さ → トラックの高さ（つまみを短くすると高く、伸ばすと低く）
                        let (nu0, nuh) = if near { (u.min(fixed - 16.0), fixed - u.min(fixed - 16.0)) } else { (fixed, (u - fixed).max(16.0)) };
                        let h = (h0 * uh0 / nuh).clamp(MIN_TRACK_H, MAX_TRACK_H);
                        let c2 = (h * n as f32).max(visible);
                        let sc = (nu0.max(0.0) / len * c2).max(0.0);
                        if video {
                            self.video_h = h;
                            self.scroll_v = sc;
                        } else {
                            self.audio_h = h;
                            self.scroll_a = sc;
                        }
                    }
                    _ => {}
                }
                ui.ctx().request_repaint();
            }
            if r.drag_stopped() {
                self.bar = None;
            }
            let active = r.hovered() || r.dragged();
            let thumb = Rect::from_two_pos(pos2(track.left() + 2.0, y_of(u0)), pos2(track.right() - 2.0, y_of(u0 + uh)));
            painter.rect_filled(thumb, 4.0, bar_col(active));
            // 端のつかみ（高さを変えられる印）
            for y in [thumb.top() + 3.0, thumb.bottom() - 3.0] {
                painter.line_segment([pos2(thumb.left() + 3.0, y), pos2(thumb.right() - 3.0, y)], Stroke::new(1.0, pal.pick(Color32::from_gray(200), Color32::from_gray(225))));
            }
        }

        // ---- 横のスクロールバー ----
        // つまみの端をドラッグすると表示する時間の幅が変わる（再生位置は画面の同じ所のまま）。ダブルクリックで全体を表示
        {
            let hb = Rect::from_min_max(pos2(area_left, tracks_bottom), pos2(right, rect.bottom()));
            painter.rect_filled(Rect::from_min_max(pos2(rect.left(), tracks_bottom), rect.max), 0.0, pal.gray(30));
            // 送りの範囲 (トラックの側) は明るくして、左端がどこか分かるように
            painter.rect_filled(hb, 0.0, pal.gray(58));
            let view_len = area_w as f64 / doc.px_per_sec;
            let total = match self.bar {
                Some(Bar::HMove { total, .. } | Bar::HEnd { total, .. }) => total,
                _ => (doc.duration().max(doc.view_start + view_len) * 1.05).max(10.0),
            };
            let w = hb.width().max(1.0) as f64;
            let x_t = |t: f64| hb.left() + (t / total * w) as f32;
            let t_x = |x: f32| (x - hb.left()) as f64 / w * total;
            let x0 = x_t(doc.view_start);
            let x1 = x_t(doc.view_start + view_len).max(x0 + 16.0);
            let r = ui.interact(hb, egui::Id::unique("tl-hbar"), Sense::click_and_drag()).on_hover_text(tr!("横スクロール。つまみの端をドラッグで表示する幅を変える (ダブルクリックで全体を表示)"));
            if let Some(p) = r.hover_pos() {
                if self.bar.is_none() && ((p.x - x0).abs() <= BAR_EDGE || (p.x - x1).abs() <= BAR_EDGE) {
                    ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
                }
            }
            if r.drag_started() {
                if let Some(p) = ui.input(|i| i.pointer.press_origin()) {
                    let a = (doc.position() - doc.view_start) / view_len;
                    let anchor = if (0.0..=1.0).contains(&a) { a } else { 0.5 };
                    self.bar = Some(if (p.x - x0).abs() <= BAR_EDGE {
                        Bar::HEnd { left: true, fixed: doc.view_start + view_len, anchor, total }
                    } else if (p.x - x1).abs() <= BAR_EDGE {
                        Bar::HEnd { left: false, fixed: doc.view_start, anchor, total }
                    } else if p.x > x0 && p.x < x1 {
                        Bar::HMove { vs0: doc.view_start, t0: t_x(p.x), total }
                    } else {
                        Bar::HMove { vs0: t_x(p.x) - view_len / 2.0, t0: t_x(p.x), total }
                    });
                }
            }
            if r.clicked() {
                if let Some(p) = r.interact_pointer_pos() {
                    if !(p.x > x0 && p.x < x1) {
                        doc.view_start = (t_x(p.x) - view_len / 2.0).max(0.0);
                    }
                }
            }
            if r.double_clicked() {
                let d = doc.duration().max(1.0);
                doc.px_per_sec = area_w as f64 / (d * 1.02);
                doc.view_start = 0.0;
            }
            if let (true, Some(b), Some(p)) = (r.dragged(), self.bar, r.interact_pointer_pos()) {
                let t = t_x(p.x);
                // 表示する幅は 10 フレームから (音声をサンプル単位で動かす設定のときは拡大の上限まで)
                let min_len = (10.0 / fps.max(1.0)).min(area_w as f64 / doc.zoom_max(area_w as f64));
                match b {
                    Bar::HMove { vs0, t0, .. } => doc.view_start = (vs0 + t - t0).max(0.0),
                    Bar::HEnd { left, fixed, anchor, .. } => {
                        // 幅はつまみの端を動かした分だけ変える。再生中は再生位置を画面の同じ所に保ち、
                        // 止めているときは再生位置を追わず、反対の端を動かさない
                        let len = if left { fixed - t.max(0.0) } else { t - fixed }.max(min_len);
                        doc.px_per_sec = area_w as f64 / len;
                        doc.view_start = if doc.playing {
                            doc.position() - anchor * len
                        } else if left {
                            fixed - len
                        } else {
                            fixed
                        }
                        .max(0.0);
                    }
                    _ => {}
                }
                ui.ctx().request_repaint();
            }
            if r.drag_stopped() {
                self.bar = None;
            }
            let active = r.hovered() || r.dragged();
            let thumb = Rect::from_min_max(pos2(x0.max(hb.left()), hb.top() + 2.0), pos2(x1.min(hb.right()), hb.bottom() - 2.0));
            painter.rect_filled(thumb, 4.0, bar_col(active));
            for x in [thumb.left() + 3.0, thumb.right() - 3.0] {
                painter.line_segment([pos2(x, thumb.top() + 3.0), pos2(x, thumb.bottom() - 3.0)], Stroke::new(1.0, pal.pick(Color32::from_gray(200), Color32::from_gray(225))));
            }
        }

        // ---- 右クリックのメニュー ----
        let ctx_clip = self.ctx_clip.clone();
        let ctx_tr = self.ctx_tr.clone();
        let ctx_gap = self.ctx_gap.clone();
        let kf_open = self.kf.expanded.clone();
        resp.context_menu(|ui| {
            if let Some(s) = &ctx_tr {
                if let Some(id) = own_of(doc, s) {
                    if ui.button(tr!("開いて描く")).clicked() {
                        doc.open_animation = Some((id, None));
                        ui.close();
                    }
                    ui.separator();
                }
                let n = doc.selected_transitions.len();
                let label = if n > 1 { tf!("選んだ {n} 個のトランジションを削除 (Delete)") } else { tf!("{}を削除 (Delete)", tr_name(s.audio)) };
                if ui.button(label).clicked() {
                    if let Err(e) = doc.delete_selected() {
                        *msg = Some(e);
                    }
                    ui.close();
                }
                ui.separator();
                // まとめて変える (長さ・種類はインスペクター) ために選ぶ。ロックしたトラックのものは除く
                let all: Vec<_> = doc.transitions().into_iter().filter(|t| !doc.seq().tracks[t.ti].locked && t.sel.audio == s.audio).collect();
                let here: Vec<TrSel> = all.iter().find(|t| t.sel == *s).map(|a| all.iter().filter(|t| t.ti == a.ti).map(|t| t.sel.clone()).collect()).unwrap_or_default();
                if ui.add_enabled(here.len() > 1, egui::Button::new(tf!("このトラックのトランジションをすべて選択 ({})", here.len()))).clicked() {
                    doc.select_transitions(here);
                    ui.close();
                }
                if ui.add_enabled(all.len() > 1, egui::Button::new(tf!("{}をすべて選択 ({})", tr_name(s.audio), all.len()))).clicked() {
                    doc.select_transitions(all.into_iter().map(|t| t.sel).collect());
                    ui.close();
                }
                return;
            }
            let Some(id) = &ctx_clip else {
                if ui.button(tr!("ここにマーカーを追加")).clicked() {
                    let r = match self.ctx_time {
                        Some(t) => doc.add_marker_at(t),
                        None => doc.add_marker(),
                    };
                    if let Err(e) = r {
                        *msg = Some(e);
                    }
                    ui.close();
                }
                paste_button(ui, doc, msg);
                if let Some((track, at)) = &ctx_gap {
                    let locked = doc.seq().track(track).is_some_and(|t| t.locked);
                    let b = ui
                        .add_enabled(!locked, egui::Button::new(tr!("隙間を詰める")))
                        .on_hover_text(tr!("この隙間より後ろのクリップとマーカーを前へ詰めます (ロックしていないトラックすべて。ロックしたトラックは動かしません)"))
                        .on_disabled_hover_text(tr!("ロックしたトラックの隙間は詰められません"));
                    if b.clicked() {
                        if let Err(e) = doc.close_gap(track, *at) {
                            *msg = Some(e);
                        }
                        ui.close();
                    }
                }
                return;
            };
            // 編集拡張: 右クリックしたクリップの行を開く / 閉じる。長いメニュー (リンク・マルチカメラのクリップ) の下に埋もれたり、
            // 画面の下で切れたりしないよう先頭に置く
            if ext {
                let open = kf_open.contains(id);
                let b = ui.button(if open { (icons::atom(Icon::ArrowDown), tr!("キーフレームの行を閉じる")) } else { (icons::atom(Icon::Keyframe), tr!("キーフレームの行を開く")) });
                if b.on_hover_text(tr!("右クリックしたこのクリップの値ごとのキーフレームの行を、トラックの下に出す (1 つのトラックで開けるのは 1 クリップまで)")).clicked() {
                    kf_toggle = Some(id.clone());
                    ui.close();
                }
                ui.separator();
            }
            context_menu(ui, doc, id, msg);
        });
        if let Some(id) = kf_toggle.take() {
            self.kf.toggle(seq, &id);
        }
        self.length.show(ui.ctx(), doc, msg);
    }
}

/// 選択しているクリップとマーカーをまとめて動かすドラッグ
/// クリップ `r` の上に出す札 (大きさ `size`) の左上: クリップの見えている所の左上の内側。クリップが左右・上下に見切れていても、
/// 札はクリップを並べる部分 (`area_left`〜`right`) と区画 `sec` の中に収める
fn label_pos(r: Rect, size: egui::Vec2, area_left: f32, right: f32, sec: Rect) -> Pos2 {
    let x = (r.left().max(area_left) + 4.0).min(r.right().min(right) - size.x - 4.0).min(right - size.x - 2.0).max(area_left + 2.0);
    let y = (r.top().max(sec.top()) + 4.0).min(sec.bottom() - size.y - 2.0).max(sec.top() + 2.0);
    pos2(x, y)
}

/// タイムラインの上で運んでいる物 (この窓の中のドラッグか、別の窓からのドラッグ `ext`)
fn dnd_hover<P: std::any::Any + Send + Sync>(resp: &egui::Response, ext: Option<(Pos2, bool)>) -> Option<std::sync::Arc<P>> {
    resp.dnd_hover_payload::<P>().or_else(|| ext.filter(|e| !e.1).and_then(|_| egui::DragAndDrop::payload::<P>(&resp.ctx)))
}

/// タイムラインの上で離した物 (この窓の中のドラッグか、別の窓から運んで離した `ext`)。型を確かめてから取り出す
fn dnd_drop<P: std::any::Any + Send + Sync>(resp: &egui::Response, ext: Option<(Pos2, bool)>) -> Option<std::sync::Arc<P>> {
    crate::media_ui::dnd_release::<P>(resp).or_else(|| ext.filter(|e| e.1 && egui::DragAndDrop::has_payload_of_type::<P>(&resp.ctx)).and_then(|_| egui::DragAndDrop::take_payload::<P>(&resp.ctx)))
}

/// 別の窓 (`src`。画面上の内側の枠) の中の位置 `p` (その窓の座標) が、画面の上で窓 `dst` の中にあれば、`dst` の座標での位置。
/// `dst` が手前にあるものとする (別窓はメインの窓の上に出る)。`src` が別窓で、その中なら `src` が受けるので None。
/// 窓の座標はその窓の表示スケール (`src_ppp`・`dst_ppp`) で割った値なので、物理画素に直してから比べる
pub fn map_cross(src: Rect, src_ppp: f32, p: Pos2, dst: Rect, dst_ppp: f32, src_is_float: bool) -> Option<Pos2> {
    if src_is_float && Rect::from_min_size(Pos2::ZERO, src.size()).contains(p) {
        return None;
    }
    let s = (src.min + p.to_vec2()) * src_ppp;
    let d = dst * dst_ppp;
    d.contains(s).then(|| ((s - d.min) / dst_ppp).to_pos2())
}

fn group_drag(seq: &lemonteavideo_core::Sequence, doc: &Doc, clip: Option<(String, f64)>, grab_dt: f64, orig: f64) -> Drag {
    let clips = doc.selected.clone();
    let markers: Vec<String> = doc.selected_markers.iter().filter(|m| seq.markers.iter().any(|x| x.id == **m)).cloned().collect();
    let first = seq
        .tracks
        .iter()
        .flat_map(|t| t.clips.iter())
        .filter(|c| clips.contains(&c.id))
        .map(|c| c.start.as_f64())
        .chain(seq.markers.iter().filter(|m| markers.contains(&m.id)).map(|m| m.time.as_f64()))
        .fold(orig, f64::min);
    Drag::Group { clip, grab_dt, orig, cur: orig, clips, markers, first }
}

/// まとめて動かすものの端・時刻にはスナップしない
fn group_snaps(snaps: &mut Vec<f64>, seq: &lemonteavideo_core::Sequence, drag: &Option<Drag>) {
    if let Some(Drag::Group { clips, markers, .. }) = drag {
        let own: Vec<f64> = seq
            .tracks
            .iter()
            .flat_map(|t| t.clips.iter())
            .filter(|c| clips.contains(&c.id))
            .flat_map(|c| [c.start.as_f64(), c.end().as_f64()])
            .chain(seq.markers.iter().filter(|m| markers.contains(&m.id)).map(|m| m.time.as_f64()))
            .collect();
        snaps.retain(|s| !own.contains(s));
    }
    snaps.extend(origin_snaps(drag));
}

/// 掴んだものの元の時刻 (頭と終わり)。横にずれても元の時刻に吸い付き、トラックだけを変えやすくする。
/// まとめて動かすときは掴んだクリップの元の時刻 (ずれが 0 = それぞれが元の時刻)
fn origin_snaps(drag: &Option<Drag>) -> Vec<f64> {
    match drag {
        Some(Drag::Move { orig_start, dur, .. }) => vec![*orig_start, orig_start + dur],
        Some(Drag::Group { clip: Some((_, dur)), orig, .. }) => vec![*orig, orig + dur],
        Some(Drag::Group { clip: None, orig, .. }) => vec![*orig],
        _ => vec![],
    }
}

/// 描画に使うタイムライン: 確定で変わったなら新しい内容 (`after`)。トラックの数が変わったときは、
/// 行の配置 (トラックの番号) が前の内容で出来ているので前のまま (次のフレームで新しい内容になる)
fn fresh_seq<'a>(before: &'a lemonteavideo_core::Sequence, after: Option<&'a lemonteavideo_core::Project>, seq_id: &str) -> &'a lemonteavideo_core::Sequence {
    match after.and_then(|p| p.sequence(seq_id)) {
        Some(s) if s.tracks.len() == before.tracks.len() => s,
        _ => before,
    }
}

enum TrackOp {
    Add(TrackKind),
    Remove(String),
}

/// トラックの見出しの右クリックメニュー（`track` は右クリックしたトラック: ID・名前・クリップの数）
fn track_menu(ui: &mut egui::Ui, track: Option<(&str, &str, usize)>, ops: &mut Vec<TrackOp>) {
    if ui.button(tr!("映像トラックを追加")).clicked() {
        ops.push(TrackOp::Add(TrackKind::Video));
        ui.close();
    }
    if ui.button(tr!("音声トラックを追加")).clicked() {
        ops.push(TrackOp::Add(TrackKind::Audio));
        ui.close();
    }
    if let Some((id, name, clips)) = track {
        ui.separator();
        let label = if clips == 0 { tf!("{name} を削除") } else { tf!("{name} を削除 (クリップ {clips} 個も削除)") };
        if ui.button(label).clicked() {
            ops.push(TrackOp::Remove(id.to_string()));
            ui.close();
        }
    }
}

/// トラックの見出しの名前（1 行。`max_w` に収まらなければ末尾を … にする）
fn header_name_galley(painter: &egui::Painter, info: String, max_w: f32, color: Color32) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple_singleline(info, FontId::proportional(12.0), color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(max_w);
    painter.layout_job(job)
}

/// トラックを足す。名前は Video 1, Video 2... / Audio 1, Audio 2... のうち使われていない番号
pub fn add_track(doc: &mut Doc, kind: TrackKind) -> Result<(), String> {
    let name = kind.next_default_name(&doc.seq().tracks);
    let sid = doc.seq_id.clone();
    doc.apply(Command::AddTrack { timeline_id: sid, kind, name }).map(|_| ())
}

/// 右クリックの「貼り付け」
fn paste_button(ui: &mut egui::Ui, doc: &mut Doc, msg: &mut Option<String>) {
    let n = doc.clipboard.len();
    if ui
        .add_enabled(n > 0, egui::Button::new(tr!("再生位置に貼り付け (Ctrl+V)")))
        .on_hover_text(tr!("コピーしたクリップを再生位置に置く。重なるときは上のトラックへ (足りなければトラックを作ります)"))
        .on_disabled_hover_text(tr!("クリップを選んでコピー (Ctrl+C) すると使えます"))
        .clicked()
    {
        *msg = Some(match doc.paste() {
            Ok(n) => tf!("{n} 個のクリップを貼り付けました"),
            Err(e) => e,
        });
        ui.close();
    }
}

/// トランジション `s` が自作のものなら、プロジェクトのアニメーションの ID
fn own_of(doc: &Doc, s: &TrSel) -> Option<String> {
    let id = doc.transition_of(s)?.kind.own()?;
    doc.editor.project.animation(id).map(|a| a.id.clone())
}

fn context_menu(ui: &mut egui::Ui, doc: &mut Doc, clip_id: &str, msg: &mut Option<String>) {
    let sid = doc.seq_id.clone();
    let Some((ti, ci)) = doc.seq().find_clip(clip_id) else { return };
    let clip = doc.seq().tracks[ti].clips[ci].clone();
    let kind = doc.seq().tracks[ti].kind;
    let mut r: Result<(), String> = Ok(());
    if ui.button(tr!("再生位置で分割 (S)")).clicked() {
        r = doc.split_at_playhead().map(|_| ());
        ui.close();
    }
    // 再生位置のフレームで静止画を作る（映像のクリップ。再生位置がクリップの中にあるとき）
    if kind == TrackKind::Video && !matches!(clip.source, ClipSource::Text { .. }) && !clip.freeze {
        let at = doc.snap(doc.position());
        let inside = clip.start <= at && at < clip.end();
        ui.add_enabled_ui(inside, |ui| {
            ui.menu_button(tr!("このフレームで静止画を作る"), |ui| {
                use lemonteavideo_core::command::FreezePlacement;
                let secs = crate::state::FREEZE_SECS;
                let mut pick = None;
                if ui.button(tf!("間に入れる ({secs} 秒。後ろをずらす)")).on_hover_text(tr!("再生位置ですべてのトラックを切り、後ろをずらして、空いた所に止めたフレームを置きます (音はその間止まります)")).clicked() {
                    pick = Some(FreezePlacement::Insert);
                }
                if ui.button(tf!("上のトラックに置く ({secs} 秒)")).on_hover_text(tr!("すぐ上の映像トラックに止めたフレームを重ねます (下のクリップと音はそのまま続きます)。空いていなければトラックを足します")).clicked() {
                    pick = Some(FreezePlacement::Above);
                }
                if let Some(pl) = pick {
                    r = doc.freeze_frame(clip_id, pl).map(|_| *msg = Some(tr!("静止画を作りました (長さはトリムで変えられます。上に文字などを重ねられます)").into()));
                    ui.close();
                }
            });
        })
        .response
        .on_disabled_hover_text(tr!("再生位置をこのクリップの中に動かしてください"));
    }
    if ui.button(tr!("長さを指定... (Ctrl+R)")).on_hover_text(tr!("選んでいるクリップの長さを、時刻の形 (00:00:05:00) で入れてまとめて決めます")).clicked() {
        doc.open_length = true;
        ui.close();
    }
    if ui.button(tr!("削除 (Delete)")).clicked() {
        r = doc.delete_selected().map(|_| ());
        ui.close();
    }
    if ui.button(tr!("削除して詰める (Shift+Delete)")).on_hover_text(tr!("選んでいるクリップを削除し、後ろのクリップとマーカーを前へ詰めます (ロックしたトラックは動かしません)")).clicked() {
        r = doc.ripple_delete_selected().map(|_| ());
        ui.close();
    }
    ui.separator();
    if ui.button(tr!("コピー (Ctrl+C)")).on_hover_text(tr!("選んでいるクリップをコピーする。別のタイムラインにも貼り付けられます")).clicked() {
        let n = doc.copy_selected();
        *msg = Some(tf!("{n} 個のクリップをコピーしました"));
        ui.close();
    }
    paste_button(ui, doc, msg);
    ui.separator();
    // トランジションを足すのは、クリップの端・切れ目の「+」やエフェクトのパネルから（右クリックの「頭/末尾に追加」はなくした）
    if clip.transition_in.is_some() || clip.transition_out.is_some() || clip.audio_transition_in.is_some() || clip.audio_transition_out.is_some() {
        if ui.button(tr!("このクリップのトランジションをすべて外す")).clicked() {
            let mut cmds = Vec::new();
            for (edge, audio) in [(lemonteavideo_core::command::TransitionEdge::In, false), (lemonteavideo_core::command::TransitionEdge::Out, false), (lemonteavideo_core::command::TransitionEdge::In, true), (lemonteavideo_core::command::TransitionEdge::Out, true)] {
                cmds.push(Command::SetClipTransition { timeline_id: sid.clone(), clip_id: clip_id.into(), edge, audio, transition: None });
            }
            r = doc.apply_batch(cmds).map(|_| ());
            ui.close();
        }
    }
    {
        // 選んでいるクリップの上なら選んでいるものすべて、そうでなければこのクリップ (とリンクしたクリップ)
        let ids = if doc.selected.iter().any(|c| c == clip_id) { doc.selected.clone() } else { doc.linked_with(clip_id) };
        let label = if clip.disabled { tr!("有効にする (Shift+E)") } else { tr!("無効にする (Shift+E)") };
        if ui.button(label).on_hover_text(tr!("無効のクリップはタイムラインに置いたまま、映像も音声も出しません (プレビュー・書き出しとも)")).clicked() {
            *msg = Some(crate::state::Doc::disabled_message(doc.toggle_clips_disabled(&ids)));
            ui.close();
        }
    }
    if kind == TrackKind::Audio || matches!(clip.source, ClipSource::Sequence { .. }) {
        let label = if clip.muted { tr!("ミュートを解除") } else { tr!("ミュート") };
        if ui.button(label).on_hover_text(tr!("リンクしたクリップも一緒に")).clicked() {
            r = doc.apply(Command::SetClipMute { timeline_id: sid.clone(), clip_ids: doc.linked_with(clip_id), muted: !clip.muted }).map(|_| ());
            ui.close();
        }
    }
    ui.separator();
    // リンクしたクリップのずれを直す（ずれているときだけ）
    if let Some(label) = crate::state::link_offsets(doc.seq()).get(clip_id).and_then(|o| crate::state::offset_label(*o, doc.fps())) {
        if ui.button(tf!("位置をそろえる ({label})")).on_hover_text(tr!("このクリップを動かして、リンクしたクリップと素材の時刻をそろえる")).clicked() {
            r = doc.align_link(clip_id, false);
            ui.close();
        }
        if ui.button(tr!("中身をずらしてそろえる")).on_hover_text(tr!("位置と長さはそのままで、使う素材の範囲をずらしてリンクしたクリップとそろえる")).clicked() {
            r = doc.align_link(clip_id, true);
            ui.close();
        }
        ui.separator();
    }
    let sel = doc.selected.clone();
    if clip.link.is_some() {
        if ui.button(tr!("リンクを解除")).on_hover_text(tr!("映像と音声を別々に動かせるようにする")).clicked() {
            r = doc.apply(Command::SetClipLink { timeline_id: sid.clone(), clip_ids: doc.linked_all(clip_id), link: None }).map(|_| ());
            ui.close();
        }
    } else if sel.len() > 1 && ui.button(tr!("選択したクリップをリンク")).clicked() {
        let link = format!("l{}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0));
        r = doc.apply(Command::SetClipLink { timeline_id: sid.clone(), clip_ids: sel, link: Some(link) }).map(|_| ());
        ui.close();
    }
    if !doc.selected.is_empty() {
        ui.separator();
        if ui.button(tr!("グループにまとめる")).on_hover_text(tr!("選択したクリップ (リンクしたものも) を新しいグループにまとめ、ここにはそのグループを 1 つのクリップとして置く")).clicked() {
            r = doc.nest_selected().map(|m| *msg = Some(m));
            ui.close();
        }
    }
    if let ClipSource::Animation { animation_id, .. } = &clip.source {
        ui.separator();
        if ui.button(tr!("アニメーションを開いて描く")).on_hover_text(tr!("下の映像を紙に敷いて、なぞって描けます (クリップのダブルクリックでも)")).clicked() {
            doc.open_animation = Some((animation_id.clone(), Some(clip_id.into())));
            ui.close();
        }
    }
    if let ClipSource::Sequence { timeline_id, angle_id, .. } = &clip.source {
        ui.separator();
        if ui.button(tr!("グループの中を開く")).on_hover_text(tr!("中身をタブで開いて編集する (マルチカメラならアングルごとのトラック)")).clicked() {
            let id = timeline_id.clone();
            doc.switch_seq(&id);
            ui.close();
            return;
        }
        let mut mc_on = angle_id.is_some();
        if ui.checkbox(&mut mc_on, tr!("マルチカメラとして使う")).on_hover_text(tr!("オン: 映像トラックをアングルとして 1 つだけ表示 (1〜9 で切り替え)\nオフ: グループ全体を合成して表示")).changed() {
            r = doc.apply(Command::SetClipMulticam { timeline_id: sid.clone(), clip_id: clip_id.into(), multicam: mc_on }).map(|_| ());
            ui.close();
        }
        let angles: Vec<(String, String)> = doc
            .editor
            .project
            .sequence(timeline_id)
            .filter(|_| angle_id.is_some())
            .map(|s| s.angles().iter().filter(|a| a.has_video).map(|a| (a.id.clone(), a.name.clone())).collect())
            .unwrap_or_default();
        if !angles.is_empty() {
            ui.separator();
            if ui.button(tr!("音声を通常の音声トラックに展開")).on_hover_text(tr!("アングルごとの音声を音声トラックのクリップにする (クリップごとの音量・フェード・波形)")).clicked() {
                r = doc.expand_multicam_audio(timeline_id).map(|n| *msg = Some(tf!("{n} 個の音声クリップに展開しました")));
                ui.close();
            }
            ui.menu_button(tr!("アングル"), |ui| {
                for (i, (aid, name)) in angles.iter().enumerate() {
                    if ui.selectable_label(angle_id.as_deref() == Some(aid.as_str()), format!("{} {}", i + 1, name)).clicked() {
                        r = doc.apply(Command::SetClipAngle { timeline_id: sid.clone(), clip_id: clip_id.into(), angle_id: aid.clone() }).map(|_| ());
                        ui.close();
                    }
                }
            });
            if let ClipSource::Sequence { audio_mode, .. } = &clip.source {
                let choices = crate::state::audio_mode_choices(&doc.editor.project, timeline_id);
                ui.menu_button(tr!("音声 (このクリップ)"), |ui| {
                    for (label, m) in &choices {
                        if ui.selectable_label(m == audio_mode, label).clicked() {
                            r = doc.apply(Command::SetClipAudioMode { timeline_id: sid.clone(), clip_id: clip_id.into(), audio_mode: m.clone() }).map(|_| ());
                            ui.close();
                        }
                    }
                });
            }
        }
    }
    if let Err(e) = r {
        *msg = Some(e);
    }
}

#[cfg(test)]
mod tests {
    use crate::state::DropRow;
    use lemonteavideo_core::TrackKind;

    #[test]
    fn origin_is_snap_target_when_moving() {
        let mv = Some(super::Drag::Move {
            clip: "a".into(),
            grab_dt: 0.5,
            dur: 2.0,
            kind: lemonteavideo_core::TrackKind::Video,
            cur_start: 3.0,
            cur_track: 1,
            from_track: 0,
            orig_start: 3.0,
            partners: vec![],
            swap: None,
            attach: None,
            new_track: false,
        });
        // 自分の端は候補から外れていても、元の時刻 (頭と終わり) は吸い付き先に入る
        assert_eq!(super::origin_snaps(&mv), vec![3.0, 5.0]);
        let g = Some(super::Drag::Group { clip: Some(("a".into(), 2.0)), grab_dt: 0.0, orig: 3.0, cur: 3.0, clips: vec!["a".into()], markers: vec![], first: 3.0 });
        assert_eq!(super::origin_snaps(&g), vec![3.0, 5.0]);
        let m = Some(super::Drag::Group { clip: None, grab_dt: 0.0, orig: 4.0, cur: 4.0, clips: vec![], markers: vec!["m".into()], first: 4.0 });
        assert_eq!(super::origin_snaps(&m), vec![4.0]);
        assert!(super::origin_snaps(&Some(super::Drag::Seek)).is_empty());
    }

    /// 離したフレーム: フレームの最初に取った写しではなく、確定した後の内容で描く (元の位置が一瞬見えない)
    #[test]
    fn draws_committed_move_in_release_frame() {
        use lemonteavideo_core::command::Command;
        use lemonteavideo_core::{ClipSource, Rational, TrackKind};
        let mut doc = crate::state::Doc::new_empty();
        let sid = doc.seq_id.clone();
        let vt = match doc.seq().tracks.iter().find(|t| t.kind == TrackKind::Video) {
            Some(t) => t.id.clone(),
            None => doc.apply(Command::AddTrack { timeline_id: sid.clone(), kind: TrackKind::Video, name: "V1".into() }).unwrap().created[0].clone(),
        };
        let src = ClipSource::Text { text: "a".into(), style: Default::default() };
        let id = doc.apply(Command::AddClip { timeline_id: sid.clone(), track_id: vt, source: src, start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::integer(2), link: None }).unwrap().created[0].clone();
        let start_of = |s: &lemonteavideo_core::Sequence| s.find_clip(&id).map(|(ti, ci)| s.tracks[ti].clips[ci].start);
        // フレームの最初の写し
        let before = doc.shared();
        let rev = doc.revision();
        // 離したフレームで確定
        doc.apply(Command::MoveClip { timeline_id: sid.clone(), clip_id: id.clone(), start: Rational::integer(5), track_id: None }).unwrap();
        let after = (doc.revision() != rev).then(|| doc.shared());
        let old = before.sequence(&sid).unwrap();
        assert_eq!(start_of(old), Some(Rational::ZERO), "写しは元の位置のまま");
        assert_eq!(start_of(super::fresh_seq(old, after.as_deref(), &sid)), Some(Rational::integer(5)));
        // 変わっていなければ写しのまま。トラックの数が変わったら行の配置が合わないので写しのまま
        assert!(std::ptr::eq(super::fresh_seq(old, None, &sid), old));
        let mut more = (*doc.shared()).clone();
        let t2 = lemonteavideo_core::Track::new("x".into(), TrackKind::Video, "V9");
        more.sequence_mut(&sid).unwrap().tracks.push(t2);
        assert!(std::ptr::eq(super::fresh_seq(old, Some(&more), &sid), old));
    }

    #[test]
    fn add_track_uses_default_names() {
        use lemonteavideo_core::TrackKind;
        let mut doc = crate::state::Doc::new_empty();
        let names = |doc: &crate::state::Doc| doc.seq().tracks.iter().map(|t| t.name.clone()).collect::<Vec<_>>();
        assert_eq!(names(&doc), ["Video 1", "Video 2", "Video 3", "Audio 1", "Audio 2", "Audio 3"]);
        super::add_track(&mut doc, TrackKind::Video).unwrap();
        super::add_track(&mut doc, TrackKind::Audio).unwrap();
        assert_eq!(names(&doc), ["Video 1", "Video 2", "Video 3", "Audio 1", "Audio 2", "Audio 3", "Video 4", "Audio 4"]);
    }

    #[test]
    fn header_name_elides_before_button() {
        let ctx = eframe::egui::Context::default();
        let mut out = ctx.run_ui(Default::default(), |ui| {
            let painter = ui.painter().clone();
            // 見出しの幅から ボタン (58)・鍵 (22) と余白を引いた幅。既定の名前と音量は収まる
            let w = super::HEADER_W - 1.0 - 58.0 - 26.0 - 6.0;
            let g = super::header_name_galley(&painter, "Audio 12 -12.5dB".into(), w, eframe::egui::Color32::WHITE);
            assert!(!g.elided && g.size().x <= w, "{}", g.size().x);
            let g = super::header_name_galley(&painter, "とても長いトラックの名前を付けた場合".into(), w, eframe::egui::Color32::WHITE);
            assert!(g.elided && g.size().x <= w + 0.5 && g.rows[0].row.glyphs.last().map(|c| c.chr) == Some('…'), "{}", g.size().x);
        });
        out.textures_delta.clear(); // 描かないので文字の画像は捨てる
    }

    #[test]
    fn drag_delta_label() {
        assert_eq!(super::fmt_delta(0.0, 30.0), "00:00:00:00");
        assert_eq!(super::fmt_delta(1.4, 30.0), "+00:00:01:12");
        assert_eq!(super::fmt_delta(-5.0 / 30.0, 30.0), "-00:00:00:05");
        assert_eq!(super::fmt_delta(-61.0, 30.0), "-00:01:01:00");
        // 29.97 fps でもフレームの数どおり
        let f = 30000.0 / 1001.0;
        assert_eq!(super::fmt_delta(12.0 / f, f), "+00:00:00:12");
        // フレームの区切りでない量 (サンプル単位) は秒も
        assert_eq!(super::fmt_delta(0.01, 30.0), "+00:00:00:00 (+0.0100 秒)");
        assert_eq!(super::fmt_delta(-0.51, 30.0), "-00:00:00:15 (-0.5100 秒)");
    }

    /// 表示中のフレームの線は、目盛りがフレーム単位になったときだけ。再生位置を含む 1 フレームの幅
    #[test]
    fn current_frame_when_ruler_shows_frames() {
        // 29.97 は秒の区切りがフレームで割り切れないので、10 フレームごとの文字 (90 画素) になってからフレーム単位になる
        for (fps, px) in [(60.0, 6.0), (30000.0 / 1001.0, 9.0), (24.0, 6.0)] {
            let ticks = |k: f64, sr| super::ruler_ticks(fps, fps * px * k, 0.0, 2.0, sr);
            let at = |t: f64, k: f64| super::current_frame(t, fps, &ticks(k, None));
            assert_eq!(at(1.0, 0.98), None, "{fps} fps");
            for f in [0.0, 1.0, 2325.0, 215_999.0] {
                for t in [f / fps, (f + 0.9) / fps] {
                    let (a, b) = at(t, 1.01).unwrap_or_else(|| panic!("{fps} fps で出ない"));
                    assert!((a * fps - f).abs() < 1e-6 && (b * fps - f - 1.0).abs() < 1e-6, "{fps} fps のフレーム {f}: {a}〜{b}");
                }
            }
            // サンプル単位まで拡大しても出す
            assert!(super::current_frame(0.5, fps, &ticks(1000.0, Some(48000.0))).is_some());
        }
        assert_eq!(super::current_frame(1.0, 60.0, &[]), None);
    }

    /// サンプル単位まで拡大したときの目盛り: フレームの頭はタイムコード、その間はサンプルの区切りで、
    /// 文字の付く目盛りにはフレームの頭から何サンプル後ろか。設定がオフ (sr なし) ならフレームより細かくしない
    #[test]
    fn ruler_ticks_samples_when_zoomed() {
        // 60 フレーム / 48kHz、1 サンプル 10 画素 (1 フレーム 800 サンプル = 8000 画素)
        let pps = 480000.0;
        let (t0, t1) = (1.0 - 50.0 / 48000.0, 1.0 + 100.0 / 48000.0);
        let v = super::ruler_ticks(60.0, pps, t0, t1, Some(48000.0));
        let frame = v.iter().find(|t| (t.t - 1.0).abs() < 1e-12).unwrap();
        assert_eq!((frame.level, frame.label.as_str()), (2, "00:00:01:00"));
        // 文字は 20 サンプル (200 画素) ごと。細かい目盛りは 1 サンプルごと
        let labels: Vec<&str> = v.iter().filter(|t| t.t > 1.0 && t.label.ends_with("サンプル")).map(|t| t.label.as_str()).collect();
        assert_eq!(labels, ["+20 サンプル", "+40 サンプル", "+60 サンプル", "+80 サンプル", "+100 サンプル"]);
        let after: Vec<f64> = v.iter().filter(|t| t.t > 1.0 && t.t <= t1).map(|t| ((t.t - 1.0) * 48000.0).round()).collect();
        assert_eq!(after[0], 1.0);
        assert!(after.windows(2).all(|w| w[1] - w[0] == 1.0));
        // 前のフレームの終わりの側にも目盛りがある
        assert!(v.iter().any(|t| t.t < 1.0 && t.level == 2));
        // 時刻の順
        assert!(v.windows(2).all(|w| w[0].t < w[1].t));
        // 設定がオフならフレームの目盛りだけ
        let off = super::ruler_ticks(60.0, pps, t0, t1, None);
        assert!(off.iter().all(|t| (t.t * 60.0 - (t.t * 60.0).round()).abs() < 1e-6));
        // 1 フレームが狭いうち (1 秒 3000 画素で 50 画素) は、オンでも今までと同じ
        assert_eq!(super::ruler_ticks(60.0, 3000.0, 0.0, 1.0, Some(48000.0)).len(), super::ruler_ticks(60.0, 3000.0, 0.0, 1.0, None).len());
        // 29.97 フレームでも作れ、フレームの頭はタイムコード
        let v = super::ruler_ticks(30000.0 / 1001.0, pps, 10.0, 10.01, Some(48000.0));
        assert!(v.iter().any(|t| t.level == 2 && t.label.contains(':')));
        assert!(v.iter().any(|t| t.label.ends_with("サンプル")));
    }

    #[test]
    fn ruler_ticks_frames_and_seconds() {
        // 1 フレームが 30 画素 (60 フレーム): 文字は 5 フレームごと、細かい目盛りは 1 フレームごと
        let v = super::ruler_ticks(60.0, 1800.0, 10.0, 10.5, None);
        let majors: Vec<&super::Tick> = v.iter().filter(|t| t.level == 2).collect();
        assert!((majors[1].t - majors[0].t - 5.0 / 60.0).abs() < 1e-9, "{majors:?}");
        assert!((v[1].t - v[0].t - 1.0 / 60.0).abs() < 1e-9);
        assert!(majors.iter().all(|t| !t.label.is_empty()));
        // 1 秒 100 画素: 文字は 1 秒ごと、細かい目盛りは 6 画素以上
        let v = super::ruler_ticks(60.0, 100.0, 0.0, 10.0, None);
        let majors: Vec<f64> = v.iter().filter(|t| t.level == 2).map(|t| t.t).collect();
        assert_eq!(majors[..3], [0.0, 1.0, 2.0]);
        assert_eq!(v.iter().find(|t| t.level == 2 && t.t == 2.0).unwrap().label, "0:00:02");
        let gap = v[1].t - v[0].t;
        assert!(gap * 100.0 >= 6.0 && gap < 1.0, "{gap}");
        // 29.97 でも秒を分ける目盛りが出る
        let v = super::ruler_ticks(30000.0 / 1001.0, 100.0, 0.0, 10.0, None);
        assert!(v.iter().any(|t| t.level < 2));
        // 1 時間を 1000 画素ほどで見たとき
        let v = super::ruler_ticks(60.0, 0.3, 0.0, 3600.0, None);
        assert!(v.iter().filter(|t| t.level == 2).count() >= 3);
        assert!(v.len() < 1000);
    }

    #[test]
    fn place_time_snaps_like_media_panel() {
        // 1 秒 100 画素、60 fps。吸い付きは 10 画素 (0.1 秒) 未満
        let snaps = [0.0, 2.0, 5.5];
        assert_eq!(super::place_time(&snaps, true, 0.04, 100.0, 60.0), (0.0, Some(0.0)));
        assert_eq!(super::place_time(&snaps, true, 5.45, 100.0, 60.0), (5.5, Some(5.5)));
        // 遠いときはフレームの区切り
        let (t, s) = super::place_time(&snaps, true, 1.0 + 0.4 / 60.0, 100.0, 60.0);
        assert_eq!((t, s), (1.0, None));
        // 吸い付きを切った (スナップ OFF・Alt) ときもフレームの区切りだけ
        let (t, s) = super::place_time(&snaps, false, 0.04, 100.0, 60.0);
        assert!((t - 2.0 / 60.0).abs() < 1e-12 && s.is_none(), "{t}");
    }

    #[test]
    fn snap_range_narrows_when_zoomed_in() {
        let px = |pps: f64| super::snap_range(pps) * pps;
        // 1 秒 100 画素まで (拡大していないとき) は今までどおり 10 画素
        for pps in [0.002, 1.0, 20.0, 60.0, 100.0] {
            assert!((px(pps) - 10.0).abs() < 1e-9, "{pps}: {}", px(pps));
        }
        // それより拡大すると拡大率の平方根に反比例して狭く (4 倍で半分)、3 画素で止まる
        assert!((px(400.0) - 5.0).abs() < 1e-9);
        assert!((px(200.0) - 10.0 / 2f64.sqrt()).abs() < 1e-9);
        assert!((px(3000.0) - 3.0).abs() < 1e-9);
        // 画素でも時間でも、拡大するほど狭くなる (広がらない)
        let mut last = (f64::MAX, f64::MAX);
        for pps in [20.0, 100.0, 150.0, 300.0, 600.0, 1200.0, 3000.0] {
            let r = super::snap_range(pps);
            assert!(px(pps) <= last.0 + 1e-9 && r < last.1, "{pps}");
            last = (px(pps), r);
        }
        // 60 fps で 1 秒 600 画素 (1 フレーム 10 画素): 吸い付き先の 1 フレーム後ろにも置ける (前は 10 画素で吸い付いた)
        let snaps = [2.0];
        let one = 2.0 + 1.0 / 60.0;
        let (t, s) = super::place_time(&snaps, true, one, 600.0, 60.0);
        assert!((t - one).abs() < 1e-12 && s.is_none(), "{t}");
        // 同じ位置でも拡大していなければ吸い付く
        assert_eq!(super::place_time(&snaps, true, one, 100.0, 60.0), (2.0, Some(2.0)));
        // 強く拡大していても、ほぼ重ねれば (3 画素未満) 吸い付く
        assert_eq!(super::place_time(&snaps, true, 2.0 + 2.0 / 3000.0, 3000.0, 60.0), (2.0, Some(2.0)));
    }

    /// 縦に送って隠れた映像トラックの行が音声の区画に重なっていても、落とす所は見えている音声トラック
    #[test]
    fn drop_ignores_rows_scrolled_out_of_their_section() {
        let g = super::Geom {
            px_per_sec: 100.0,
            fps: 30.0,
            rows: vec![("v1".into(), 120.0, 50.0), ("a1".into(), 110.0, 50.0)],
            sections: vec![(0.0, 100.0), (100.0, 300.0)],
            row_sections: vec![0, 1],
            rect: Some(super::Rect::from_min_max(super::pos2(0.0, 0.0), super::pos2(1000.0, 300.0))),
            ..Default::default()
        };
        assert_eq!(g.drop_at(super::pos2(50.0, 130.0)).map(|d| d.1), Some(DropRow::Track("a1".into())));
    }

    #[test]
    fn file_drop_on_timeline_snaps_to_start() {
        let mut g = super::Geom {
            area_left: 100.0,
            top: 0.0,
            view_start: 0.0,
            px_per_sec: 100.0,
            rows: vec![("v1".into(), 40.0, 50.0)],
            right: 1000.0,
            bottom: 300.0,
            sections: vec![(40.0, 200.0)],
            row_sections: vec![0],
            snaps: vec![0.0, 3.0],
            snap_on: true,
            fps: 30.0,
            rect: Some(super::Rect::from_min_max(super::pos2(0.0, 0.0), super::pos2(1010.0, 300.0))),
            empty: vec![(TrackKind::Video, 40.0, 40.0), (TrackKind::Audio, 90.0, 200.0)],
        };
        let v1 = || DropRow::Track("v1".into());
        // 開始点の 6 画素右に落としても 0 に置く (以前は吸い付かず 0.06 秒 → フレームの頭に切り捨てて 1 フレーム目に置いていた)
        assert_eq!(g.drop_at(super::pos2(106.0, 60.0)), Some((0.0, v1())));
        assert_eq!(g.drop_target(super::pos2(395.0, 60.0)), Some((3.0, Some(3.0), v1())));
        // 素材パネルからのドラッグと同じく、目盛りの上は時刻だけ (トラックは置く側が決める)、見出しの上は 0 秒、タイムラインの外は置かない
        assert_eq!(g.drop_at(super::pos2(106.0, 10.0)), Some((0.0, DropRow::Any)));
        assert_eq!(g.drop_target(super::pos2(40.0, 60.0)), Some((0.0, Some(0.0), v1())));
        assert_eq!(g.drop_at(super::pos2(106.0, 320.0)), None);
        // トラックの外の空き (行より下) は新しいトラック。見出しの上でも同じ
        assert_eq!(g.drop_at(super::pos2(106.0, 150.0)), Some((0.0, DropRow::New(TrackKind::Audio))));
        assert_eq!(g.drop_at(super::pos2(40.0, 150.0)), Some((0.0, DropRow::New(TrackKind::Audio))));
        g.snap_on = false;
        assert_eq!(g.drop_at(super::pos2(106.0, 60.0)), Some((2.0 / 30.0, v1())));
    }

    /// 入れ替え・くっつける札: 相手のクリップが左右・上下に見切れていても、見えている所に収める
    #[test]
    fn swap_label_stays_visible() {
        use super::{Rect, label_pos, pos2, vec2};
        let sec = Rect::from_min_max(pos2(0.0, 100.0), pos2(1000.0, 300.0));
        let size = vec2(80.0, 18.0);
        // 見えている: クリップの左上の内側
        assert_eq!(label_pos(Rect::from_min_max(pos2(300.0, 150.0), pos2(600.0, 190.0)), size, 170.0, 984.0, sec), pos2(304.0, 154.0));
        // 左に見切れている: 並べる部分の左端に寄せる
        assert_eq!(label_pos(Rect::from_min_max(pos2(-500.0, 150.0), pos2(600.0, 190.0)), size, 170.0, 984.0, sec), pos2(174.0, 154.0));
        // 右の端だけ見えている: 札の右端が見えている所 (並べる部分の右端) に収まる
        let p = label_pos(Rect::from_min_max(pos2(960.0, 150.0), pos2(2000.0, 190.0)), size, 170.0, 984.0, sec);
        assert!(p.x + size.x <= 984.0 && p.x >= 170.0, "{p:?}");
        // 左の端だけ見えている (細い): 札は左端より右
        let p = label_pos(Rect::from_min_max(pos2(-900.0, 150.0), pos2(180.0, 190.0)), size, 170.0, 984.0, sec);
        assert!(p.x >= 172.0, "{p:?}");
        // 上に見切れている行: 区画の上端の内側
        assert_eq!(label_pos(Rect::from_min_max(pos2(300.0, 60.0), pos2(600.0, 110.0)), size, 170.0, 984.0, sec).y, 104.0);
        // 下に見切れている行: 区画の下端の内側
        let p = label_pos(Rect::from_min_max(pos2(300.0, 295.0), pos2(600.0, 340.0)), size, 170.0, 984.0, sec);
        assert!(p.y + size.y <= 300.0, "{p:?}");
    }

    /// 別の窓からのドラッグの位置: メインの窓の外 (画面の座標で別窓の中) なら別窓の座標に直す。別窓の中で運んでいるときは別窓が受ける
    #[test]
    fn cross_window_drag_maps_to_float() {
        use super::{Rect, map_cross, pos2};
        let main = Rect::from_min_max(pos2(100.0, 100.0), pos2(1100.0, 800.0));
        let float = Rect::from_min_max(pos2(1200.0, 300.0), pos2(1800.0, 700.0));
        // メインの窓の座標 (1150, 250) = 画面 (1250, 350) = 別窓の (50, 50)
        assert_eq!(map_cross(main, 1.0, pos2(1150.0, 250.0), float, 1.0, false), Some(pos2(50.0, 50.0)));
        // どちらの窓でもない
        assert_eq!(map_cross(main, 1.0, pos2(1050.0, 250.0), float, 1.0, false), None);
        // 別窓がメインの窓に重なっている (手前にある): メインの窓の中でも、別窓の上なら別窓
        let over = Rect::from_min_max(pos2(500.0, 300.0), pos2(900.0, 600.0));
        assert_eq!(map_cross(main, 1.0, pos2(450.0, 250.0), over, 1.0, false), Some(pos2(50.0, 50.0)));
        // 別窓 (エフェクトの一覧) から運んでいて、まだ別窓の中: メインの窓のタイムラインは受けない
        assert_eq!(map_cross(over, 1.0, pos2(50.0, 50.0), main, 1.0, true), None);
        // 別窓の外へ出て、メインの窓の上
        assert_eq!(map_cross(over, 1.0, pos2(-300.0, 50.0), main, 1.0, true), Some(pos2(100.0, 250.0)));
        // 別窓が 150% のモニターにある: 物理画素で (1200, 0)〜(1800, 900) の窓は、その窓の座標では 800〜1200
        let float = Rect::from_min_max(pos2(800.0, 0.0), pos2(1200.0, 600.0));
        let main = Rect::from_min_max(pos2(0.0, 0.0), pos2(1200.0, 900.0));
        assert_eq!(map_cross(main, 1.0, pos2(1350.0, 300.0), float, 1.5, false), Some(pos2(100.0, 200.0)));
        assert_eq!(map_cross(main, 1.0, pos2(1100.0, 300.0), float, 1.5, false), None, "まだメインの窓の上");
    }

    use super::parse_tc;

    #[test]
    fn timecode_input() {
        assert_eq!(parse_tc("1:02:03:30", 60.0, 0.0), Some(3723.5));
        assert_eq!(parse_tc("01:02:03.25", 60.0, 0.0), Some(3723.25));
        assert_eq!(parse_tc("2:30", 60.0, 0.0), Some(150.0));
        assert_eq!(parse_tc("90", 60.0, 0.0), Some(90.0));
        assert_eq!(parse_tc("+10", 60.0, 5.0), Some(15.0));
        assert_eq!(parse_tc("-2.5", 60.0, 5.0), Some(2.5));
        assert_eq!(parse_tc("１", 60.0, 0.0), None);
        assert_eq!(parse_tc("abc", 60.0, 0.0), None);
    }
}

#[cfg(test)]
mod drag_tests {
    use super::*;

    #[test]
    fn edge_scroll_has_a_limit() {
        assert_eq!(edge_scroll(500.0, 100.0, 1000.0), 0.0);
        assert!(edge_scroll(1000.0, 100.0, 1000.0) > 0.0 && edge_scroll(100.0, 100.0, 1000.0) < 0.0);
        assert!(edge_scroll(1000.0, 100.0, 1000.0) < edge_scroll(1050.0, 100.0, 1000.0));
        assert_eq!(edge_scroll(9000.0, 100.0, 1000.0), EDGE_SCROLL_MAX);
        assert_eq!(edge_scroll(-9000.0, 100.0, 1000.0), -EDGE_SCROLL_MAX);
    }

    /// ドラッグの途中でトラックが減ったら、ドラッグをやめる（トラックの番号が範囲の外を指して落ちない）
    #[test]
    fn drag_stops_when_tracks_change() {
        let mut d = Doc::new_empty();
        let sid = d.seq_id.clone();
        d.apply(Command::AddTrack { timeline_id: sid, kind: TrackKind::Video, name: "V".into() }).unwrap();
        let mut ui = TimelineUi::default();
        ui.check_drag_tracks(&d);
        ui.drag = Some(Drag::Seek);
        d.apply(Command::AddMarker { timeline_id: d.seq_id.clone(), time: Rational::ONE, name: "m".into(), comment: String::new() }).unwrap();
        ui.check_drag_tracks(&d);
        assert!(ui.drag.is_some(), "トラックが変わらない編集では続ける");
        d.undo();
        d.undo();
        ui.check_drag_tracks(&d);
        assert!(ui.drag.is_none());
    }

    /// クリップの上で押してからのドラッグは、押したまま待った長さに関係なくクリップを動かす (範囲選択にしない)。
    /// 長く押しただけ・少し揺れただけでは動かさない。空いた所からのドラッグは範囲選択
    #[test]
    fn drag_on_clip_moves_it_however_long_it_is_held() {
        use eframe::egui::{self, Event, Modifiers, PointerButton};
        let mut d = Doc::new_empty();
        // 吸い付きなしで、少しの揺れがそのまま動きになる状態で確かめる
        d.snapping = false;
        let sid = d.seq_id.clone();
        let tid = d.seq().tracks.iter().find(|t| t.kind == TrackKind::Video).unwrap().id.clone();
        let mut ids = Vec::new();
        for start in [10, 20] {
            let source = ClipSource::Text { text: "a".into(), style: Default::default() };
            let c = Command::AddClip { timeline_id: sid.clone(), track_id: tid.clone(), source, start: Rational::integer(start), source_in: Rational::ZERO, duration: Rational::integer(5), link: None };
            ids.push(d.apply(c).unwrap().created[0].clone());
        }
        (d.view_start, d.px_per_sec) = (0.0, 20.0);
        let mut tl = TimelineUi { split: 0.5, zoom_step: 1.25, ..Default::default() };
        let waves = crate::waves::Waves::default();
        let ctx = egui::Context::default();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), vec2(1200.0, 600.0));
        let mut now = 0.0;
        let mut frame = |tl: &mut TimelineUi, d: &mut Doc, events: Vec<Event>| {
            now += 1.0 / 60.0;
            let input = egui::RawInput { screen_rect: Some(screen), time: Some(now), events, ..Default::default() };
            ctx.run_ui(input, |ui| tl.ui(ui, d, &mut None, &waves)).drop_without_applying_deltas();
        };
        for _ in 0..3 {
            frame(&mut tl, &mut d, vec![]);
        }
        let g = tl.geom.clone().unwrap();
        let (_, y, h) = g.rows.iter().find(|r| r.0 == tid).cloned().unwrap();
        let on_clip = pos2(g.x_of(12.5), y + h / 2.0);
        // `at` で押して `hold` フレーム待ち、`to` まで動かして離す
        let mut drag = |tl: &mut TimelineUi, d: &mut Doc, at: Pos2, hold: usize, to: egui::Vec2| {
            let press = |pos: Pos2, pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
            d.selected.clear();
            frame(tl, d, vec![Event::PointerMoved(at)]);
            frame(tl, d, vec![press(at, true)]);
            for _ in 0..hold {
                frame(tl, d, vec![]);
            }
            for k in 1..=10 {
                frame(tl, d, vec![Event::PointerMoved(at + to * (k as f32 / 10.0))]);
            }
            frame(tl, d, vec![press(at + to, false)]);
            for _ in 0..40 {
                frame(tl, d, vec![]);
            }
        };
        let start = |d: &Doc| d.seq().find_clip(&ids[0]).map(|(ti, ci)| d.seq().tracks[ti].clips[ci].start.as_f64()).unwrap();
        // すぐ・0.5 秒・0.75 秒・1 秒・3 秒押してから、右へ 40 画素 (2 秒)
        for hold in [0, 30, 45, 60, 180] {
            drag(&mut tl, &mut d, on_clip, hold, vec2(40.0, 0.0));
            assert!((start(&d) - 12.0).abs() < 0.02, "{hold} フレーム押してからのドラッグ: {}", start(&d));
            assert_eq!(d.selected, [ids[0].clone()], "{hold} フレーム");
            assert!(d.undo());
        }
        // 長く押しただけ・3 画素揺れただけでは動かない (選ぶだけ)。元に戻す操作も増えない
        let rev = d.editor.revision;
        for (hold, dx) in [(60, 0.0), (60, 3.0), (180, -3.0)] {
            drag(&mut tl, &mut d, on_clip, hold, vec2(dx, 0.0));
            assert_eq!((start(&d), d.editor.revision), (10.0, rev), "{hold} フレーム、{dx} 画素");
            assert_eq!(d.selected, [ids[0].clone()]);
        }
        // 空いた所からは範囲選択 (すぐでも、長く押してからでも)
        for hold in [0, 60] {
            drag(&mut tl, &mut d, pos2(g.x_of(17.5), y + h / 2.0), hold, vec2(100.0, 0.0));
            assert_eq!((d.selected.clone(), d.editor.revision), (vec![ids[1].clone()], rev), "{hold} フレーム");
        }
    }

    /// 足すトランジションの既定の長さ (カットとカットの間は 0.5 秒、端は 1 秒) と、複数の選択 (Ctrl / Shift+クリック)、
    /// 選んでいるものの箱の端のドラッグ・まとめた変更・削除 (どれも 1 回の「元に戻す」で戻る)
    #[test]
    fn several_transitions_are_selected_and_changed_together() {
        use eframe::egui::{self, Event, Modifiers, PointerButton};
        let mut d = Doc::new_empty();
        let sid = d.seq_id.clone();
        let tid = d.seq().tracks.iter().find(|t| t.kind == TrackKind::Video).unwrap().id.clone();
        let mut ids = Vec::new();
        // 0〜5、5〜10、10〜15、15〜16 (短い)、16〜21 秒
        for (start, dur) in [(0, 5), (5, 5), (10, 5), (15, 1), (16, 5)] {
            let source = ClipSource::Text { text: "a".into(), style: Default::default() };
            let c = Command::AddClip { timeline_id: sid.clone(), track_id: tid.clone(), source, start: Rational::integer(start), source_in: Rational::ZERO, duration: Rational::integer(dur), link: None };
            ids.push(d.apply(c).unwrap().created[0].clone());
        }
        for id in &ids {
            d.add_transition(id, false, true).unwrap();
        }
        d.add_transition(&ids[4], false, false).unwrap();
        let sel: Vec<TrSel> = ids.iter().map(|c| TrSel { clip: c.clone(), audio: false, head: true }).chain([TrSel { clip: ids[4].clone(), audio: false, head: false }]).collect();
        let lens = |d: &Doc| sel.iter().map(|s| d.transition_of(s).map_or(0.0, |t| t.duration.as_f64())).collect::<Vec<_>>();
        assert_eq!(lens(&d), [1.0, 0.5, 0.5, 0.5, 0.5, 1.0]);

        (d.view_start, d.px_per_sec) = (0.0, 40.0);
        let mut tl = TimelineUi { split: 0.5, zoom_step: 1.25, ..Default::default() };
        let waves = crate::waves::Waves::default();
        let ctx = egui::Context::default();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), vec2(1200.0, 600.0));
        let mut now = 0.0;
        // 1 フレーム進める。返すのは描いた文字と位置
        let mut frame = |tl: &mut TimelineUi, d: &mut Doc, m: Modifiers, mut events: Vec<Event>| -> Vec<(String, Pos2)> {
            now += 1.0 / 60.0;
            events.insert(0, Event::ModifiersChanged(m));
            let input = egui::RawInput { screen_rect: Some(screen), time: Some(now), events, ..Default::default() };
            let out = ctx.run_ui(input, |ui| tl.ui(ui, d, &mut None, &waves));
            let texts = out.shapes.iter().filter_map(|s| match &s.shape {
                egui::Shape::Text(t) => Some((t.galley.text().to_string(), t.pos + t.galley.rect.center().to_vec2())),
                _ => None,
            }).collect();
            out.drop_without_applying_deltas();
            texts
        };
        for _ in 0..3 {
            frame(&mut tl, &mut d, Modifiers::NONE, vec![]);
        }
        let g = tl.geom.clone().unwrap();
        let y = g.rows.iter().find(|r| r.0 == tid).unwrap().1 + 8.0;
        let mut drag = |tl: &mut TimelineUi, d: &mut Doc, m: Modifiers, x: f32, dx: f32| {
            let button = |x: f32, pressed| Event::PointerButton { pos: pos2(x, y), button: PointerButton::Primary, pressed, modifiers: m };
            frame(tl, d, m, vec![Event::PointerMoved(pos2(x, y))]);
            frame(tl, d, m, vec![button(x, true)]);
            for k in 1..=10 {
                frame(tl, d, m, if dx == 0.0 { vec![] } else { vec![Event::PointerMoved(pos2(x + dx * k as f32 / 10.0, y))] });
            }
            frame(tl, d, m, vec![button(x + dx, false)]);
            for _ in 0..40 {
                frame(tl, d, m, vec![]);
            }
        };
        // クリック → その 1 つ、Ctrl+クリックで足す・外す、Shift+クリックで範囲、ふつうのクリックで 1 つに戻る
        drag(&mut tl, &mut d, Modifiers::NONE, g.x_of(5.0), 0.0);
        assert_eq!(d.selected_transitions, sel[1..2]);
        drag(&mut tl, &mut d, Modifiers::COMMAND, g.x_of(10.0), 0.0);
        assert_eq!(d.selected_transitions, sel[1..3]);
        drag(&mut tl, &mut d, Modifiers::COMMAND, g.x_of(5.0), 0.0);
        assert_eq!(d.selected_transitions, sel[2..3]);
        drag(&mut tl, &mut d, Modifiers::NONE, g.x_of(5.0), 0.0);
        drag(&mut tl, &mut d, Modifiers::SHIFT, g.x_of(16.0), 0.0);
        assert_eq!(d.selected_transitions, sel[1..5]);
        // 選んでいるものの右の端 (5.25 秒) を 6 秒まで → 2 秒。短いクリップの前後 (15・16 秒の切れ目) は 1 秒まで
        let rev = d.editor.revision;
        drag(&mut tl, &mut d, Modifiers::NONE, g.x_of(5.25) - 2.0, (0.75 * g.px_per_sec) as f32 + 2.0);
        assert_eq!(lens(&d), [1.0, 2.0, 2.0, 1.0, 1.0, 1.0]);
        assert_eq!(d.selected_transitions, sel[1..5], "ドラッグしても選択はそのまま");
        assert!(d.editor.revision > rev && d.undo());
        assert_eq!(lens(&d), [1.0, 0.5, 0.5, 0.5, 0.5, 1.0], "1 回で全部戻る");
        // 選んでいないものの端のドラッグは、それだけ
        drag(&mut tl, &mut d, Modifiers::NONE, g.x_of(1.0) - 2.0, (0.5 * g.px_per_sec) as f32 + 2.0);
        assert_eq!((lens(&d), &d.selected_transitions[..]), (vec![1.5, 0.5, 0.5, 0.5, 0.5, 1.0], &sel[..1]));
        assert!(d.undo());
        // 右クリックのメニュー: 選んでいないものの上なら、それだけを選んでから。項目を押して、このトラックのものを全部選ぶ・まとめて消す
        let mut menu = |tl: &mut TimelineUi, d: &mut Doc, x: f32, label: &str| {
            let button = |pos: Pos2, b: PointerButton, pressed| Event::PointerButton { pos, button: b, pressed, modifiers: Modifiers::NONE };
            let at = pos2(x, y);
            frame(tl, d, Modifiers::NONE, vec![Event::PointerMoved(at)]);
            frame(tl, d, Modifiers::NONE, vec![button(at, PointerButton::Secondary, true)]);
            frame(tl, d, Modifiers::NONE, vec![button(at, PointerButton::Secondary, false)]);
            let mut texts = vec![];
            for _ in 0..20 {
                texts = frame(tl, d, Modifiers::NONE, vec![]);
            }
            let at = texts.iter().find(|t| t.0 == label).unwrap_or_else(|| panic!("「{label}」がない: {texts:?}")).1;
            frame(tl, d, Modifiers::NONE, vec![Event::PointerMoved(at)]);
            frame(tl, d, Modifiers::NONE, vec![button(at, PointerButton::Primary, true)]);
            frame(tl, d, Modifiers::NONE, vec![button(at, PointerButton::Primary, false)]);
            for _ in 0..40 {
                frame(tl, d, Modifiers::NONE, vec![]);
            }
        };
        menu(&mut tl, &mut d, g.x_of(10.0), "このトラックのトランジションをすべて選択 (6)");
        assert_eq!(d.selected_transitions, sel);
        menu(&mut tl, &mut d, g.x_of(10.0), "選んだ 6 個のトランジションを削除 (Delete)");
        assert!(lens(&d).iter().all(|l| *l == 0.0) && d.undo());
        assert_eq!(lens(&d), [1.0, 0.5, 0.5, 0.5, 0.5, 1.0]);
        // 種類と長さをまとめて変える
        let n = d.edit_transitions(&sel, |_, _| Some(Transition { kind: lemonteavideo_core::TransitionKind::DipToBlack, duration: Rational::integer(3) }), None).unwrap();
        assert_eq!((n, lens(&d)), (6, vec![3.0, 3.0, 3.0, 1.0, 1.0, 3.0]));
        assert!(sel.iter().all(|s| d.transition_of(s).unwrap().kind == lemonteavideo_core::TransitionKind::DipToBlack));
        // クリップの選択から: 切れ目は前後とも選んでいるものだけ
        d.selected = ids[1..4].to_vec();
        assert_eq!(d.transitions_of_selected_clips(), sel[2..4]);
        // まとめて削除して、1 回で戻す
        d.select_transitions(sel.clone());
        assert_eq!(d.delete_selected().unwrap(), 6);
        assert!(d.selected_transitions.is_empty() && lens(&d).iter().all(|l| *l == 0.0));
        assert!(d.undo());
        assert_eq!(lens(&d), [3.0, 3.0, 3.0, 1.0, 1.0, 3.0]);
    }

    /// ホイールは、キーフレームの行・トラックの見出し・値のグラフの上でも効く。ほかの部品をドラッグしている間は効かない
    #[test]
    fn wheel_works_over_keyframe_lanes() {
        use eframe::egui::{self, Event, Modifiers, MouseWheelSource, MouseWheelUnit, PointerButton, TouchPhase};
        let mut d = Doc::new_empty_ext(false, true);
        let sid = d.seq_id.clone();
        let mut ids = Vec::new();
        for i in 0..6 {
            let tid = d.apply(Command::AddTrack { timeline_id: sid.clone(), kind: TrackKind::Video, name: format!("T{i}") }).unwrap().created[0].clone();
            let source = ClipSource::Text { text: "a".into(), style: Default::default() };
            let c = Command::AddClip { timeline_id: sid.clone(), track_id: tid.clone(), source, start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::integer(600), link: None };
            ids.push((tid, d.apply(c).unwrap().created[0].clone()));
        }
        let (tid, cid) = ids[3].clone();
        let mut tl = TimelineUi { split: 0.8, zoom_step: 1.25, ..Default::default() };
        tl.kf.expanded.insert(cid.clone());
        tl.kf.graph = Some((cid, lemonteavideo_core::keyframe::Param::X.into()));
        let waves = crate::waves::Waves::default();
        let ctx = egui::Context::default();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), vec2(1200.0, 900.0));
        let mut now = 0.0;
        let mut frame = |tl: &mut TimelineUi, d: &mut Doc, mut events: Vec<Event>, modifiers: Modifiers| {
            now += 1.0 / 60.0;
            events.insert(0, Event::ModifiersChanged(modifiers));
            let input = egui::RawInput { screen_rect: Some(screen), time: Some(now), events, ..Default::default() };
            ctx.run_ui(input, |ui| tl.ui(ui, d, &mut None, &waves)).drop_without_applying_deltas();
        };
        for _ in 0..3 {
            frame(&mut tl, &mut d, vec![], Modifiers::NONE);
        }
        // 開いたクリップの行が区画の上のほうに見えるように縦に動かす
        let row_y = |tl: &TimelineUi| tl.geom.as_ref().unwrap().rows.iter().find(|r| r.0 == tid).unwrap().1;
        let base = tl.scroll_v + tl.geom.as_ref().unwrap().sections[0].0 + 60.0 - row_y(&tl);
        tl.scroll_v = base;
        for _ in 0..3 {
            frame(&mut tl, &mut d, vec![], Modifiers::NONE);
        }
        assert!(base > 60.0 && tl.scroll_v == base, "上下どちらへも動かせる: {base} {}", tl.scroll_v);
        let g = tl.geom.clone().unwrap();
        let (_, y, h) = g.rows.iter().find(|r| r.0 == tid).cloned().unwrap();
        // 1 つ目の見出しの行と、その下の値の行
        let (head_y, lane_y) = (y + h + crate::keyframe_ui::HEAD_H / 2.0, y + h + crate::keyframe_ui::HEAD_H + crate::keyframe_ui::LANE_H / 2.0);
        assert!(lane_y < g.sections[0].1, "行が見えている");
        let x = g.area_left + 300.0;
        let spots = [
            ("クリップ", pos2(x, y + h / 2.0)),
            ("値の行", pos2(x, lane_y)),
            ("値の行の名前", pos2(g.area_left - 60.0, lane_y)),
            ("見出しの行", pos2(g.area_left - 60.0, head_y)),
            ("トラックの見出し", pos2(g.area_left - 60.0, y + h / 2.0)),
            ("値のグラフ", pos2(x, 780.0)),
        ];
        let wheel = |m: Modifiers| {
            let w = |phase, delta| Event::MouseWheel { unit: MouseWheelUnit::Line, delta, phase, source: MouseWheelSource::Wheel, modifiers: m };
            vec![w(TouchPhase::Start, egui::Vec2::ZERO), w(TouchPhase::Move, vec2(0.0, -1.0))]
        };
        let mut turn = |tl: &mut TimelineUi, d: &mut Doc, at: Pos2, m: Modifiers| {
            (d.view_start, d.px_per_sec, tl.scroll_v) = (100.0, 20.0, base);
            for _ in 0..3 {
                frame(tl, d, vec![Event::PointerMoved(at)], m);
            }
            let v0 = tl.scroll_v;
            frame(tl, d, wheel(m), m);
            for _ in 0..40 {
                frame(tl, d, vec![], m);
            }
            (d.view_start - 100.0, d.px_per_sec / 20.0, tl.scroll_v - v0)
        };
        let ctrl = Modifiers { ctrl: true, command: true, ..Modifiers::NONE };
        let mut bad = Vec::new();
        for (name, at) in spots {
            let graph = name == "値のグラフ";
            for vertical in [false, true] {
                tl.wheel_vertical = vertical;
                for (m, shift) in [(Modifiers::NONE, false), (Modifiers::SHIFT, true)] {
                    let (dx, _, dv) = turn(&mut tl, &mut d, at, m);
                    let up_down = shift != vertical && !graph;
                    if (dx > 0.5) == up_down || (dv.abs() > 5.0) != up_down {
                        bad.push(format!("{name}: 入れ替え {vertical} Shift {shift} 横 {dx:.2} 縦 {dv:.1}"));
                    }
                }
            }
            tl.wheel_vertical = false;
            let (_, z, _) = turn(&mut tl, &mut d, at, ctrl);
            if (z - 1.0 / 1.25).abs() > 0.02 {
                bad.push(format!("{name}: Ctrl の拡大縮小 {z:.3}"));
            }
        }
        assert!(bad.is_empty(), "{bad:#?}");
        // キーフレームの行を掴んでいる間は動かさない
        let at = pos2(x, lane_y);
        let press = |pressed| Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        (d.view_start, d.px_per_sec) = (100.0, 20.0);
        tl.scroll_v = base;
        for e in [vec![Event::PointerMoved(at)], vec![press(true)], wheel(Modifiers::NONE)] {
            let input = egui::RawInput { screen_rect: Some(screen), events: e, ..Default::default() };
            ctx.run_ui(input, |ui| tl.ui(ui, &mut d, &mut None, &waves)).drop_without_applying_deltas();
        }
        assert_eq!(d.view_start, 100.0);
    }
}
