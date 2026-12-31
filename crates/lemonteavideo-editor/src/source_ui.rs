//! 素材の映像の確認画面（インターレース解除・フィールドをずらす・画素の縦横比・クロップ。`core::source::SourceFx`）。
//!
//! - 読み込んだ動画を裏で調べ（`source_fx::detect`）、インターレースか画素が正方形でない素材は、すぐにこの画面を出す
//!   （1 つずつ。解除の方式・解除しない、を選べる）。素材の右クリックの「映像の設定」からはいつでも開ける
//! - フィールドの順の情報がない素材は、トップファースト (TFF)・ボトムファースト (BFF) で解除した映像を左右に並べて
//!   コマ送り・無音で見せ、動きが滑らかな方を選んでもらう
//! - ファイルに書かれた画素の縦横比はすぐには使わず、この画面で確かめてから反映する
//! - 映像トラックが 2 つ以上あるファイル（放送の録画の .ts のワンセグなど）は、使う映像トラックを選べる（`SourceFx::video_stream`）
//! - 1 枚の大きな映像（16K など）を何本かの映像トラックに分けたファイルは、title に位置が書いてあれば自動で 1 枚につなぐ。
//!   書いていなければ、この画面で並びを選んで 1 枚につなげる（`SourceFx::tiles`。つないだ見本を見せる）
//! - 見落とさないように: 読み込んだときに開いた画面は、上に目立つ色で「インターレースの素材です」と出す。開いている間と、
//!   「後で決める」・窓を閉じた素材があるときは、タイムラインの上に帯を出す（`SourceUi::banner`。後にした素材は自動では開き直さない）
//! - 毎回うるさくならないように: 同じ形（大きさ・フレームレート・走査・フィールドの順・比率）の素材をまとめて読み込んだら、
//!   1 つ目の答えを残りにも使える（`Review::apply_same`）

use crate::state::Doc;
use eframe::egui::{self, Color32, RichText};
use lemonteavideo_core::command::Command;
use lemonteavideo_core::source::{CROP_PRESETS, DISPLAY_ASPECTS, StreamShape, TileGrid};
use lemonteavideo_core::{Crop, Deinterlace, FieldOrder, Rational, SourceFx};
use lemonteavideo_media::source_fx::Detection;
use lemonteavideo_media::tiles::TileLayout;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Instant;

/// 比べる映像のコマの数と、コマ送りの間隔（秒）
const COMPARE_FRAMES: usize = 24;
const STEP_SECS: f64 = 0.2;
/// 比べる映像の大きさ（この中に収める）
const COMPARE_W: u32 = 320;
const COMPARE_H: u32 = 240;
/// つなぐ映像の全体の 1 辺の上限（タイムラインの上限と同じ）
const MAX_TILED_SIDE: u32 = 32768;

/// 画素の縦横比の選び方
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum AspectChoice {
    /// 正方形（1:1）
    Square,
    /// ファイルに書かれたもの
    File,
    /// 元のフレーム全体の表示の縦横比
    Display(i64, i64),
    /// 数値で（画素の縦横比）
    Custom,
}

/// クロップの選び方
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum CropChoice {
    None,
    Center(u32, u32),
    Custom,
}

/// 比べる映像（TFF と BFF で同じ方式で解除したもの）
struct Compare {
    /// 何で作ったか（方式・映像トラック・始める位置が変わったら作り直す）
    method: Deinterlace,
    track: Option<u32>,
    /// コマを作り始めた素材の時刻（秒）
    start: f64,
    /// [TFF, BFF] のコマと、TFF のコマの素材の時刻
    frames: [Vec<egui::TextureHandle>; 2],
    times: Vec<f64>,
    rx: Receiver<(usize, u32, u32, Vec<u8>, f64)>,
    done: bool,
    index: usize,
    playing: bool,
    last_step: Instant,
}

/// 裏で調べた、ファイルの映像トラックの一覧・既定のもの・1 枚につなげる並び
type Tracks = (Vec<lemonteavideo_core::VideoInfo>, Option<u32>, Vec<(TileGrid, TileLayout)>);

/// タイルを 1 枚につないだ見本（並びが変わったら作り直す）
struct TilePicture {
    grid: TileGrid,
    rx: Receiver<Result<(u32, u32, Vec<u8>), String>>,
    result: Option<Result<egui::TextureHandle, String>>,
}

/// 開いている確認画面
pub struct Review {
    pub media_id: String,
    name: String,
    path: PathBuf,
    /// 調べた結果（まだなら None）
    det: Option<Detection>,
    det_rx: Option<Receiver<Result<Detection, String>>>,
    src: StreamShape,
    pub fx: SourceFx,
    aspect: AspectChoice,
    custom_par: (u32, u32),
    crop: CropChoice,
    custom_crop: Crop,
    /// 順を比べて選ぶ映像を見せるか
    show_compare: bool,
    compare: Option<Compare>,
    /// 見比べる映像を作り始める位置（秒。シークバー。None は素材の 1 割の位置 (10 秒まで)）と、素材の長さ
    compare_at: Option<f64>,
    /// 位置のバーをドラッグしている間の値（離したら `compare_at` にして作り直す）
    compare_drag: Option<f64>,
    duration: f64,
    /// タイムライン設定もこの素材に合わせる
    pub match_timeline: bool,
    /// 読み込んだときに開いたか（「後で」の言い方・目立つ知らせ）
    from_import: bool,
    /// 読み込んで確認を待っている、この素材と同じ形の素材（`SourceUi::show` が毎回求める）と、同じ答えを使うか
    same: Vec<String>,
    pub apply_same: bool,
    /// ファイルの映像トラックの一覧と、既定（いちばん良いもの）のストリームの番号（調べ終わるまで空）
    pub tracks: Vec<lemonteavideo_core::VideoInfo>,
    default_track: Option<u32>,
    tracks_rx: Option<Receiver<Tracks>>,
    /// 映像トラックを 1 枚につなげる並び（つなげなければ空）と、つないだ見本
    pub grids: Vec<(TileGrid, TileLayout)>,
    tile_picture: Option<TilePicture>,
}

/// 画面の答え
pub enum Answer {
    /// 反映する（素材 (1 つ目が画面の素材、続きは同じ答えを使う同じ形の素材)・タイムライン設定も 1 つ目に合わせるか）
    Apply(Vec<String>, SourceFx, bool),
    /// 何もしない（素材の数）
    Skip(usize),
    /// 閉じる
    Later,
}

#[derive(Default)]
pub struct SourceUi {
    /// 調べている読み込んだ素材の結果を受け取る
    jobs_tx: Option<Sender<(String, PathBuf, Result<Detection, String>)>>,
    jobs_rx: Option<Receiver<(String, PathBuf, Result<Detection, String>)>>,
    /// 確認を待っている素材 (素材 ID, 場所, 調べた結果)
    queue: VecDeque<(String, PathBuf, Detection)>,
    pub open: Option<Review>,
    /// 調べている数（自己テスト用）
    pub pending: usize,
    /// 読み込んだので調べる素材（次の `poll` で調べ始める）
    to_check: Vec<String>,
    /// 読み込んだときの確認を「後で決める」・窓を閉じた素材（自動では開き直さず、タイムラインの上の帯から開く）
    deferred: VecDeque<(String, PathBuf, Detection)>,
    /// 環境設定の「インターレース素材は自動で解除」: 読み込んだインターレースの素材は確認画面を出さずにおすすめの設定にする
    pub auto_deinterlace: bool,
    /// そうして自動で設定する素材（`take_auto` で受け取る）
    auto: Vec<(String, Detection)>,
    /// 読み込んだ動画を調べ終わった素材（確認が要るかどうかに関わらず。`take_checked`）
    checked: Vec<(String, bool)>,
}

/// 同じ答えを使える調べた結果か（大きさ・フレームレート・走査・ファイルのフィールドの順・画素の縦横比が同じで、映像トラックが 1 つ）
fn same_kind(a: &Detection, b: &Detection) -> bool {
    (a.width, a.height, a.frame_rate) == (b.width, b.height, b.frame_rate)
        && a.interlaced() == b.interlaced()
        && a.known_order() == b.known_order()
        && a.sample_aspect == b.sample_aspect
        && a.video_tracks <= 1
        && b.video_tracks <= 1
}

fn par_from(det: Option<&Detection>, fx: &SourceFx) -> AspectChoice {
    match fx.pixel_aspect {
        None => AspectChoice::Square,
        Some(a) if a == Rational::ONE => AspectChoice::Square,
        Some(a) if det.and_then(|d| d.sample_aspect) == Some(a) => AspectChoice::File,
        Some(_) => AspectChoice::Custom,
    }
}

impl SourceUi {
    /// 読み込んだ素材を調べている・確認の答えを待っている（素材の大きさが、このあと変わるかもしれない）
    pub fn waiting(&self) -> bool {
        self.pending > 0 || !self.to_check.is_empty() || !self.queue.is_empty() || self.open.is_some()
    }

    /// 別のプロジェクトに替わる: 前のプロジェクトの素材の確認・調べている途中のものを捨てる
    pub fn leave_project(&mut self) {
        *self = SourceUi { auto_deinterlace: self.auto_deinterlace, ..Default::default() };
    }

    /// 読み込んだ素材を調べる（次の `poll` で裏で調べ始め、インターレースか画素が正方形でなければ確認画面を出す）
    pub fn queue_check(&mut self, ids: &[String]) {
        self.to_check.extend(ids.iter().cloned());
    }

    fn start_checks(&mut self, ctx: &egui::Context, doc: &Doc) {
        let p = &doc.editor.project;
        for id in std::mem::take(&mut self.to_check).iter() {
            let Some(m) = p.media(id) else { continue };
            if m.info.as_ref().and_then(|i| i.video.as_ref()).is_none_or(|v| v.still) {
                continue;
            }
            if self.jobs_tx.is_none() {
                let (tx, rx) = channel();
                self.jobs_tx = Some(tx);
                self.jobs_rx = Some(rx);
            }
            let tx = self.jobs_tx.clone().unwrap();
            let (id, path, ctx) = (id.clone(), PathBuf::from(&m.path), ctx.clone());
            self.pending += 1;
            std::thread::spawn(move || {
                let r = lemonteavideo_media::source_fx::detect(&path, 60, false).map_err(|e| e.to_string());
                let _ = tx.send((id, path, r));
                ctx.request_repaint();
            });
        }
    }

    /// 素材の確認画面を開く（素材の右クリックから。フレームも調べ直す）
    pub fn open_for(&mut self, ctx: &egui::Context, doc: &Doc, media_id: &str) -> Result<(), String> {
        let m = doc.editor.project.media(media_id).ok_or(tr!("素材がありません"))?;
        let v = m.info.as_ref().and_then(|i| i.video.as_ref()).filter(|v| !v.still).ok_or(tr!("動画の素材ではありません"))?;
        let path = PathBuf::from(&m.path);
        let (tx, rx) = channel();
        let (p2, ctx2) = (path.clone(), ctx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(lemonteavideo_media::source_fx::detect(&p2, 90, true).map_err(|e| e.to_string()));
            ctx2.request_repaint();
        });
        let fx = m.fx.clone().unwrap_or_default();
        let mut r = Review::new(doc, media_id, path, None, false);
        r.src = lemonteavideo_media::source_fx::shape_of(v);
        r.aspect = par_from(None, &fx);
        r.fx = fx;
        r.det_rx = Some(rx);
        r.init_choices();
        // 開いていた確認は「後で決める」にする（読み込みの確認が、答えないまま消えないように）
        if let Some(prev) = self.open.take() {
            self.settle(prev, true);
        }
        self.open = Some(r);
        Ok(())
    }

    /// 調べ始め、調べた結果を受け取り、待っている確認画面を開く
    pub fn poll(&mut self, ctx: &egui::Context, doc: &Doc) {
        if !self.to_check.is_empty() {
            self.start_checks(ctx, doc);
        }
        if let Some(rx) = &self.jobs_rx {
            while let Ok((id, path, r)) = rx.try_recv() {
                self.pending = self.pending.saturating_sub(1);
                match r {
                    // 自動で解除: インターレースの素材は確認画面を出さない（映像トラックが何本もあれば、いちばん良いトラックのまま。素材の右クリックの「映像の設定」で変えられる）
                    Ok(d) if self.auto_deinterlace && d.interlaced() => {
                        self.checked.push((id.clone(), true));
                        self.auto.push((id, d));
                    }
                    Ok(d) if d.needs_review() => {
                        self.checked.push((id.clone(), d.interlaced()));
                        self.queue.push_back((id, path, d));
                    }
                    Ok(_) => self.checked.push((id, false)),
                    Err(e) => {
                        eprintln!("素材を調べられません ({}): {e}", path.display());
                        self.checked.push((id, false));
                    }
                }
            }
        }
        if self.open.is_none() {
            while let Some((id, path, d)) = self.queue.pop_front() {
                if doc.editor.project.media(&id).is_some() {
                    self.open = Some(Review::new(doc, &id, path, Some(d), true));
                    break;
                }
            }
        }
        if let Some(r) = self.open.as_mut() {
            if let Some(rx) = &r.tracks_rx {
                if let Ok((t, best, grids)) = rx.try_recv() {
                    r.tracks = t;
                    r.default_track = best;
                    r.grids = grids;
                    r.tracks_rx = None;
                }
            }
            if let Some(rx) = &r.det_rx {
                if let Ok(d) = rx.try_recv() {
                    r.det_rx = None;
                    match d {
                        Ok(d) => {
                            r.det = Some(d);
                            if r.fx.field_order.is_none() && r.order_known().is_none() && r.det.as_ref().is_some_and(|d| d.interlaced()) {
                                r.show_compare = true;
                            }
                        }
                        Err(e) => eprintln!("素材を調べられません: {e}"),
                    }
                }
            }
        }
    }

    /// 画面を描く。答えが出たら返す
    pub fn show(&mut self, ctx: &egui::Context, doc: &Doc) -> Option<Answer> {
        let r = self.open.as_mut()?;
        // 読み込んで確認を待っている同じ形の素材（同じ答えを使える）
        r.same = match r.det.as_ref().filter(|_| r.from_import) {
            Some(d) => self.queue.iter().chain(self.deferred.iter()).filter(|(id, _, e)| *id != r.media_id && same_kind(d, e) && doc.editor.project.media(id).is_some()).map(|(id, _, _)| id.clone()).collect(),
            None => Vec::new(),
        };
        r.pump_compare(ctx);
        r.pump_tiles(ctx);
        let mut answer = None;
        // 別窓で出す (出している間もメインの窓を操作できる)。窓を閉じたら「あとで」と同じ
        let mut open = true;
        crate::dialog_win::show(ctx, "source_review", tr!("素材の映像の確認"), [400.0 + 2.0 * COMPARE_W as f32 + 56.0, 520.0], true, &mut open, |ui| {
            ui.set_width(400.0 + 2.0 * COMPARE_W as f32 + 40.0);
            answer = r.ui(ui, doc);
        });
        if !open && answer.is_none() {
            answer = Some(Answer::Later);
        }
        if answer.is_some() {
            let r = self.open.take().unwrap();
            self.settle(r, matches!(answer, Some(Answer::Later)));
        }
        answer
    }

    /// 答えの出た画面を片付ける。`later` なら後にする（自動では開き直さず、タイムラインの上の帯から開く。同じ答えを使う同じ形の素材も一緒に）。
    /// 答えたなら、同じ答えを使った素材を待ちから外す
    fn settle(&mut self, r: Review, later: bool) {
        let same: Vec<String> = if r.apply_same && r.fx.video_stream.is_none() { r.same.clone() } else { Vec::new() };
        match later {
            true if r.from_import => {
                if let Some(d) = r.det.clone() {
                    self.deferred.push_back((r.media_id.clone(), r.path.clone(), d));
                }
                let moved: Vec<_> = self.queue.iter().filter(|q| same.contains(&q.0)).cloned().collect();
                self.queue.retain(|q| !same.contains(&q.0));
                self.deferred.extend(moved);
            }
            true => {}
            false => {
                self.queue.retain(|q| !same.contains(&q.0) && q.0 != r.media_id);
                self.deferred.retain(|q| !same.contains(&q.0) && q.0 != r.media_id);
            }
        }
    }

    /// 確認画面を出さずに自動で解除する素材と、その設定（おすすめの設定: `auto_fx`）・タイムライン設定も合わせるか
    pub fn take_auto(&mut self, doc: &Doc) -> Vec<(String, SourceFx, bool)> {
        std::mem::take(&mut self.auto).into_iter().filter(|(id, _)| doc.editor.project.media(id).is_some()).map(|(id, d)| {
            let (fx, timeline) = auto_fx(doc, &id, &d);
            (id, fx, timeline)
        }).collect()
    }

    /// 調べ終わった読み込んだ素材 (素材 ID, インターレースか)（前に受け取ってから）
    pub fn take_checked(&mut self) -> Vec<(String, bool)> {
        std::mem::take(&mut self.checked)
    }

    /// 映像の設定が決まっていないか: 確認を待っている・確認画面を開いている・後にした・自動で解除する前（素材 ID。プロキシの自動作成が待つ。
    /// 読み込んだ素材は `take_checked` で受け取ってから聞く）
    pub fn is_waiting(&self, id: &str) -> bool {
        self.to_check.iter().any(|x| x == id) || self.queue.iter().any(|q| q.0 == id) || self.deferred.iter().any(|q| q.0 == id) || self.open.as_ref().is_some_and(|r| r.media_id == id) || self.auto.iter().any(|q| q.0 == id)
    }

    /// 読み込んだときの確認を後にした素材の数（自己テスト用）
    pub fn deferred_len(&self) -> usize {
        self.deferred.len()
    }

    /// 自己テスト: 開いている画面を「後で決める」にする
    pub fn defer_open(&mut self, doc: &Doc) {
        if let Some(r) = self.open.as_mut() {
            // 同じ形の素材は `show` で毎回求めるので、ここでも求める
            r.same = match r.det.as_ref().filter(|_| r.from_import) {
                Some(d) => self.queue.iter().chain(self.deferred.iter()).filter(|(id, _, e)| *id != r.media_id && same_kind(d, e) && doc.editor.project.media(id).is_some()).map(|(id, _, _)| id.clone()).collect(),
                None => Vec::new(),
            };
        }
        if let Some(r) = self.open.take() {
            self.settle(r, true);
        }
    }

    /// タイムラインの上の帯（見落とさないように）: 読み込んだ素材の確認を別の窓で開いている間と、後にした素材があるとき
    pub fn banner(&mut self, ui: &mut egui::Ui, doc: &Doc) {
        self.deferred.retain(|q| doc.editor.project.media(&q.0).is_some());
        let warn = ui.visuals().warn_fg_color;
        let frame = egui::Frame::new().fill(warn.gamma_multiply(0.14)).stroke(egui::Stroke::new(1.5, warn)).corner_radius(4.0).inner_margin(egui::Margin::symmetric(8, 4));
        if let Some(r) = self.open.as_ref().filter(|r| r.from_import) {
            let rest = self.queue.len() + self.deferred.len();
            let what = if r.det.as_ref().is_some_and(|d| d.interlaced()) { tr!("インターレースの素材") } else { tr!("読み込んだ素材") };
            frame.show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(tf!("{what}「{}」の映像の確認を、別の窓で開いています{}", r.name, if rest > 0 { tf!(" (ほかに {rest} 個)") } else { String::new() })).color(warn).strong());
                    if ui.button(tr!("窓を前に出す")).clicked() {
                        crate::dialog_win::focus(ui.ctx(), "source_review");
                    }
                });
            });
            return;
        }
        if self.deferred.is_empty() || self.open.is_some() {
            return;
        }
        let n = self.deferred.len();
        let interlaced = self.deferred.iter().any(|q| q.2.interlaced());
        let first = crate::state::media_name(&doc.editor.project, &self.deferred[0].0);
        let others = if n > 1 { tf!("ほか {} 個", n - 1) } else { String::new() };
        let mut open_next = false;
        frame.show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                if interlaced {
                    ui.label(RichText::new(tf!("インターレースの素材があります (「{first}」{others})。解除しないと、動きのある所に横じまが出ます")).color(warn).strong());
                } else {
                    ui.label(RichText::new(tf!("映像の設定 (比率など) を確かめていない素材があります (「{first}」{others})")).color(warn).strong());
                }
                if ui.add(lemonteavideo_ui::theme::primary_button(ui, tr!("確認する"))).clicked() {
                    open_next = true;
                }
                if ui.button(tr!("このまま使う")).on_hover_text(tr!("解除・比率の設定をせずに使います。素材の右クリックの「映像の設定」からいつでも変えられます")).clicked() {
                    self.deferred.clear();
                }
            });
        });
        if open_next {
            if let Some((id, path, d)) = self.deferred.pop_front() {
                self.open = Some(Review::new(doc, &id, path, Some(d), true));
            }
        }
    }
}

impl Review {
    /// 1035i (アナログハイビジョンの世代) か。画素の縦横比 (`Detection::sample_aspect`) は、ファイルに書かれたものではなく、16:9 になる値
    fn old_hd(&self) -> bool {
        lemonteavideo_core::source::HIVISION_LINES.contains(&self.src.height) && self.det.as_ref().is_some_and(|d| d.interlaced() && d.sample_aspect.is_some())
    }

    fn new(doc: &Doc, media_id: &str, path: PathBuf, det: Option<Detection>, from_import: bool) -> Review {
        let p = &doc.editor.project;
        let m = p.media(media_id);
        let v = m.and_then(|m| m.info.as_ref()).and_then(|i| i.video.as_ref());
        let src = v.map(lemonteavideo_media::source_fx::shape_of).unwrap_or(StreamShape { width: 1920, height: 1080, frame_rate: Rational::integer(30) });
        let name = crate::state::media_name(p, media_id);
        let mut fx = m.and_then(|m| m.fx.clone()).unwrap_or_default();
        let mut aspect = par_from(det.as_ref(), &fx);
        if from_import {
            if let Some(d) = &det {
                // 読み込んだときのおすすめ: インターレースなら高品質、ファイルの画素の縦横比
                if d.interlaced() && fx.deinterlace.is_off() {
                    fx.deinterlace = Deinterlace::Quality;
                }
                if let Some(a) = d.sample_aspect {
                    fx.pixel_aspect = Some(a);
                    aspect = AspectChoice::File;
                }
            }
        }
        // 動画がこの素材だけか、今のタイムライン設定がこの素材の処理前の形 (読み込んだときに最初の動画に合わせた) なら、
        // タイムライン設定も合わせる (地デジの 1440x1080 を 2 つ一緒に読み込んだら、16:9 にした 1920x1080 に)
        let only_video = p.media.iter().filter(|m| m.info.as_ref().and_then(|i| i.video.as_ref()).is_some_and(|v| !v.still)).count() <= 1;
        let only_video = only_video || v.is_some_and(|v| timeline_from(&doc.seq().settings, v));
        // アニメーションがあるときは、自分で選んだときだけ (`Doc::keeps_settings`)
        let only_video = only_video && !doc.keeps_settings();
        let mut r = Review {
            media_id: media_id.to_string(),
            name,
            path,
            show_compare: false,
            det,
            det_rx: None,
            src,
            fx,
            aspect,
            custom_par: (1, 1),
            crop: CropChoice::None,
            custom_crop: Crop { x: 0, y: 0, width: src.width, height: src.height },
            compare: None,
            compare_at: None,
            compare_drag: None,
            duration: m.and_then(|m| m.info.as_ref()).map(|i| i.duration.as_f64()).unwrap_or(0.0),
            match_timeline: only_video,
            from_import,
            same: Vec::new(),
            apply_same: true,
            tracks: Vec::new(),
            default_track: None,
            tracks_rx: None,
            grids: Vec::new(),
            tile_picture: None,
        };
        // 映像トラックの一覧（裏で調べる）
        let (tx, rx) = channel();
        let p2 = r.path.clone();
        std::thread::spawn(move || {
            let tracks = lemonteavideo_media::probe::video_streams(&p2).unwrap_or_default();
            let best = lemonteavideo_media::probe::probe_stream(&p2, None).ok().and_then(|i| i.video).map(|v| v.stream_index);
            // 映像が何本もあれば、1 枚につなげる並び（大きさ・フレームレートがそろう格子）
            let grids = TileGrid::choices(if tracks.len() > 1 { tracks.len() as u32 } else { 0 })
                .into_iter()
                .filter_map(|g| Some((g, lemonteavideo_media::tiles::manual_layout_of(&p2, g)?)))
                .filter(|(_, l)| l.width.max(l.height) <= MAX_TILED_SIDE)
                .collect();
            let _ = tx.send((tracks, best, grids));
        });
        r.tracks_rx = Some(rx);
        r.init_choices();
        if r.det.as_ref().is_some_and(|d| d.interlaced()) && r.order_known().is_none() && r.fx.field_order.is_none() {
            r.show_compare = true;
        }
        r
    }

    fn init_choices(&mut self) {
        if let Some(a) = self.fx.pixel_aspect {
            self.custom_par = (a.num().clamp(1, 10000) as u32, a.den().clamp(1, 10000) as u32);
            if self.aspect == AspectChoice::Custom {
                // 表示の縦横比で表せるならそれを選ぶ
                for (w, h) in DISPLAY_ASPECTS {
                    if SourceFx::pixel_aspect_for(self.src.width, self.src.height, Rational::new(w, h)) == a {
                        self.aspect = AspectChoice::Display(w, h);
                    }
                }
            }
        }
        self.crop = match self.fx.crop {
            None => CropChoice::None,
            Some(c) if c == Crop::centered(self.src.width, self.src.height, c.width, c.height) && CROP_PRESETS.contains(&(c.width, c.height)) => CropChoice::Center(c.width, c.height),
            Some(c) => {
                self.custom_crop = c;
                CropChoice::Custom
            }
        };
    }

    /// ファイルから分かるフィールドの順
    fn order_known(&self) -> Option<FieldOrder> {
        self.det.as_ref().and_then(|d| d.known_order())
    }

    /// 比べる映像の解除の方式（しない・フィールドをずらすのときは Bob で見せる）
    fn compare_method(&self) -> Deinterlace {
        match self.fx.deinterlace {
            Deinterlace::Off | Deinterlace::FieldShift => Deinterlace::Bob,
            d => d,
        }
    }

    /// 比べる映像を作る（方式が変わったら作り直す）・出来たコマを受け取る・コマを送る
    fn pump_compare(&mut self, ctx: &egui::Context) {
        if !self.show_compare {
            return;
        }
        let method = self.compare_method();
        let track = self.fx.video_stream;
        let start = self.compare_start();
        if self.compare.as_ref().is_none_or(|c| c.method != method || c.track != track || (c.start - start).abs() > 1e-6) {
            let (tx, rx) = channel();
            let path = self.path.clone();
            let ctx2 = ctx.clone();
            std::thread::spawn(move || {
                for (k, order) in [FieldOrder::Tff, FieldOrder::Bff].into_iter().enumerate() {
                    let fx = SourceFx { deinterlace: method, field_order: Some(order), video_stream: track, ..Default::default() };
                    let Ok(mut d) = lemonteavideo_media::video::VideoDecoder::open_fx(&path, COMPARE_W, COMPARE_H, lemonteavideo_media::video::OutFormat::Rgba, false, Some(&fx)) else { return };
                    d.use_own_matrix();
                    // シークバーの位置から（既定は素材の 1 割の位置 (10 秒まで)）
                    if start > 0.0 {
                        let _ = d.seek(start);
                    }
                    for _ in 0..COMPARE_FRAMES {
                        let Ok(Some(f)) = d.next_frame() else { break };
                        if tx.send((k, f.width, f.height, f.data, f.pts_secs)).is_err() {
                            return;
                        }
                        ctx2.request_repaint();
                    }
                }
            });
            // 前のコマ送りの状態（再生中か）は引き継ぐ
            let playing = self.compare.as_ref().is_none_or(|c| c.playing);
            self.compare = Some(Compare { method, track, start, frames: [Vec::new(), Vec::new()], times: Vec::new(), rx, done: false, index: 0, playing, last_step: Instant::now() });
        }
        let c = self.compare.as_mut().unwrap();
        loop {
            match c.rx.try_recv() {
                Ok((k, w, h, data, t)) => {
                    let n = c.frames[k].len();
                    if k == 0 {
                        c.times.push(t);
                    }
                    let tex = ctx.load_texture(format!("source-compare-{k}-{n}"), egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &data), egui::TextureOptions::NEAREST);
                    c.frames[k].push(tex);
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    c.done = true;
                    break;
                }
            }
        }
        let n = c.frames[0].len().min(c.frames[1].len());
        if c.playing && n > 1 {
            if c.last_step.elapsed().as_secs_f64() >= STEP_SECS {
                c.index = (c.index + 1) % n;
                c.last_step = Instant::now();
            }
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(STEP_SECS / 2.0));
        }
    }

    /// タイルを 1 枚につないだ見本を作る（並びが変わったら作り直す）・受け取る
    fn pump_tiles(&mut self, ctx: &egui::Context) {
        let Some(g) = self.fx.tiles else {
            self.tile_picture = None;
            return;
        };
        if self.tile_picture.as_ref().is_none_or(|p| p.grid != g) {
            let (tx, rx) = channel();
            let (path, ctx2, at) = (self.path.clone(), ctx.clone(), self.compare_start());
            std::thread::spawn(move || {
                use lemonteavideo_media::video::{OutFormat, VideoDecoder};
                let fx = SourceFx { tiles: Some(g), ..Default::default() };
                let r = VideoDecoder::open_fx(&path, 2 * COMPARE_W, 2 * COMPARE_H, OutFormat::Rgba, false, Some(&fx)).and_then(|mut d| {
                    d.use_own_matrix();
                    if at > 0.0 {
                        d.seek(at)?;
                    }
                    d.next_frame()
                });
                let _ = tx.send(match r {
                    Ok(Some(f)) => Ok((f.width, f.height, f.data.to_vec())),
                    Ok(None) => Err(tr!("映像がありません").to_string()),
                    Err(e) => Err(e.to_string()),
                });
                ctx2.request_repaint();
            });
            self.tile_picture = Some(TilePicture { grid: g, rx, result: None });
        }
        let Some(p) = self.tile_picture.as_mut().filter(|p| p.result.is_none()) else { return };
        if let Ok(r) = p.rx.try_recv() {
            p.result = Some(r.map(|(w, h, data)| ctx.load_texture("source-tiles", egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &data), egui::TextureOptions::LINEAR)));
        }
    }

    /// つないだ見本が出来たか（自己テスト用。1 枚につながないなら true）
    pub fn tiles_ready(&self) -> bool {
        self.fx.tiles.is_none() || self.tile_picture.as_ref().is_some_and(|p| p.result.is_some())
    }

    /// 映像トラックを `g` の並びで 1 枚につなぐ設定にする（None はやめて、既定の映像トラックに戻す）
    pub fn set_tiles(&mut self, ctx: &egui::Context, g: Option<TileGrid>) {
        match g {
            Some(g) => {
                let Some((_, l)) = self.grids.iter().find(|(c, _)| (c.cols, c.rows) == (g.cols, g.rows)) else { return };
                // 絵を作り変える処理は掛けられない
                self.fx = SourceFx { tiles: Some(g), ..Default::default() };
                self.src = StreamShape { width: l.width, height: l.height, frame_rate: self.src.frame_rate };
                self.aspect = AspectChoice::Square;
                self.crop = CropChoice::None;
                self.custom_crop = Crop { x: 0, y: 0, width: l.width, height: l.height };
                self.compare = None;
                self.show_compare = false;
            }
            None => {
                if let (Some(_), Some(d)) = (self.fx.tiles.take(), self.default_track) {
                    self.set_track(ctx, d);
                }
            }
        }
    }

    /// 見比べる映像を作り始める位置（秒）
    pub fn compare_start(&self) -> f64 {
        let max = (self.duration - 0.1).max(0.0);
        self.compare_at.unwrap_or((self.duration * 0.1).min(10.0)).clamp(0.0, max)
    }

    /// 見比べる映像を `t` 秒の位置から作り直す（シークバー・自己テスト）
    pub fn seek_compare(&mut self, t: f64) {
        self.compare_at = Some(t.max(0.0));
    }

    /// 比べる映像が揃ったか（自己テスト用）
    pub fn compare_ready(&self) -> bool {
        self.compare.as_ref().is_some_and(|c| c.done || c.frames.iter().all(|f| f.len() >= COMPARE_FRAMES))
    }

    pub fn detected(&self) -> bool {
        self.det.is_some()
    }

    /// 比べる映像を見せているか
    pub fn wants_compare(&self) -> bool {
        self.show_compare && self.fx.deinterlace.needs_field_order()
    }

    fn ui(&mut self, ui: &mut egui::Ui, doc: &Doc) -> Option<Answer> {
        let weak = ui.visuals().weak_text_color();
        ui.heading(tf!("素材の映像の確認: {}", self.name));
        ui.add_space(4.0);
        // 読み込んだときに開いた: 何のための画面かを目立つ色で（見落とさないように）
        if let Some(d) = self.det.as_ref().filter(|_| self.from_import) {
            let warn = ui.visuals().warn_fg_color;
            let (title, body) = if d.interlaced() {
                (tr!("インターレースの素材です"), tr!("このままだと、動きのある所に横じま (くし状のギザギザ) が出ます。おすすめの解除 (高品質) を選んであります。「反映する」で使えます"))
            } else if d.video_tracks > 1 {
                (tr!("映像が何本も入った素材です"), tr!("使う映像トラックと置き方を選んでください"))
            } else {
                (tr!("画素が正方形でない素材です"), tr!("このままだと横か縦に伸びて見えます。ファイルの情報どおりの比率を選んであります。「反映する」で使えます"))
            };
            egui::Frame::new().fill(warn.gamma_multiply(0.14)).stroke(egui::Stroke::new(1.5, warn)).corner_radius(4.0).inner_margin(egui::Margin::symmetric(10, 6)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new(title).size(18.0).strong().color(warn));
                ui.label(body);
            });
            ui.add_space(4.0);
        }
        // 素材の情報
        let s = self.src;
        let scan = match (&self.det, &self.det_rx) {
            (Some(d), _) => d.describe(),
            (None, Some(_)) => tr!("調べています...").into(),
            (None, None) => "-".into(),
        };
        let file_par = self.det.as_ref().and_then(|d| d.sample_aspect);
        let old_hd = self.old_hd();
        let size = match self.det.as_ref().is_some_and(|d| d.interlaced()) {
            true => crate::labels::footage_detail(s.width, s.height, true),
            false => format!("{}x{}", s.width, s.height),
        };
        ui.label(tf!(
            "元の映像: {size} {}  ・  走査: {scan}  ・  ファイルの画素の縦横比: {}",
            crate::labels::fps_label(s.frame_rate),
            file_par.map(|a| format!("{}:{}{}", a.num(), a.den(), if old_hd { " (1035i)" } else { "" })).unwrap_or(tr!("1:1 (書かれていない)").into())
        ));
        if let Some([t, b, p, _]) = self.det.as_ref().and_then(|d| d.idet) {
            ui.label(RichText::new(tf!("フレームを調べた目安: TFF {t} / BFF {b} / プログレッシブ {p}")).small().color(weak));
        }
        ui.separator();
        let mut answer = None;
        let cols = ui.horizontal_top(|ui| {
            let left = ui.vertical(|ui| {
                ui.set_width(400.0);
                self.settings_ui(ui, file_par);
            });
            // 区切り線は 2 つの列の高さだけ引く (ui.separator() は横に並べると残りの高さいっぱいに伸び、別窓が中身に合わせて縮まない)
            let (gap, _) = ui.allocate_exact_size(egui::vec2(ui.spacing().item_spacing.x, 0.0), egui::Sense::hover());
            let right = ui.vertical(|ui| {
                ui.set_width(2.0 * COMPARE_W as f32 + 16.0);
                answer = self.result_ui(ui, doc);
            });
            (gap.center().x, left.response.rect.top(), left.response.rect.bottom().max(right.response.rect.bottom()))
        });
        let (x, top, bottom) = cols.inner;
        ui.painter().vline(x, top..=bottom, ui.visuals().widgets.noninteractive.bg_stroke);
        answer
    }

    /// 使う映像トラックを変える（大きさ・走査が変わるので、比率・クロップを戻して調べ直す）
    pub fn set_track(&mut self, ctx: &egui::Context, stream: u32) {
        let Some(v) = self.tracks.iter().find(|v| v.stream_index == stream).cloned() else { return };
        self.fx.video_stream = (Some(stream) != self.default_track).then_some(stream);
        self.src = lemonteavideo_media::source_fx::shape_of(&v);
        self.fx.crop = None;
        self.crop = CropChoice::None;
        self.custom_crop = Crop { x: 0, y: 0, width: v.width, height: v.height };
        self.fx.pixel_aspect = v.sample_aspect;
        self.aspect = if v.sample_aspect.is_some() { AspectChoice::File } else { AspectChoice::Square };
        self.fx.field_order = None;
        self.fx.turn = v.turn;
        // 解除はトラックの走査に合わせる（インターレースなら高品質、ほかは解除しない。調べた結果で比べる画面を出す）
        self.fx.deinterlace = if matches!(v.scan, Some(lemonteavideo_core::Scan::Interlaced(_))) { Deinterlace::Quality } else { Deinterlace::Off };
        self.compare = None;
        self.show_compare = false;
        self.det = None;
        let (tx, rx) = channel();
        let (p2, ctx2) = (self.path.clone(), ctx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(lemonteavideo_media::source_fx::detect_stream(&p2, Some(stream), 90, true).map_err(|e| e.to_string()));
            ctx2.request_repaint();
        });
        self.det_rx = Some(rx);
    }

    /// 映像トラックの一覧を調べ終えたか
    pub fn tracks_ready(&self) -> bool {
        self.tracks_rx.is_none()
    }

    /// 選んでいる映像トラック（ファイルの中のストリームの番号。分からなければ None）
    pub fn track(&self) -> Option<u32> {
        self.fx.video_stream.or(self.default_track)
    }

    /// 左の列: 映像トラック・解除の方式・比率・クロップ
    fn settings_ui(&mut self, ui: &mut egui::Ui, file_par: Option<Rational>) {
        let weak = ui.visuals().weak_text_color();
        if self.tracks.len() > 1 {
            ui.label(RichText::new(tr!("映像トラック")).strong());
            ui.horizontal(|ui| {
                ui.label(tr!("タイムラインに:"));
                // 0: すべて置く / 1: 1 本を選ぶ / 2: 1 枚につなぐ
                let cur = if self.fx.tiles.is_some() { 2 } else { u8::from(self.fx.one_video_track) };
                let mut how = cur;
                ui.radio_value(&mut how, 0, tr!("すべて置く"))
                    .on_hover_text(tr!("映像の本数だけ映像トラックに重ねて置く (映像 1 がいちばん下。音声もすべて置く)"));
                ui.radio_value(&mut how, 1, tr!("1 本を選ぶ")).on_hover_text(tr!("下で選んだ映像と、その番組の音声 1 本だけを置く"));
                if !self.grids.is_empty() || cur == 2 {
                    ui.radio_value(&mut how, 2, tr!("1 枚につなぐ")).on_hover_text(tr!("すべての映像を格子に並べて、1 枚の大きな映像にする (16K などの映像を、何本かに分けて入れたファイル用)"));
                }
                if how != cur {
                    let g = self.grids.first().map(|g| g.0).filter(|_| how == 2);
                    self.set_tiles(ui.ctx(), g);
                    self.fx.one_video_track = how == 1;
                }
            });
            if let Some(g) = self.fx.tiles {
                self.tiles_ui(ui, g);
                return;
            }
            let cur = self.track();
            let mut pick = None;
            for (n, v) in self.tracks.iter().enumerate() {
                let size = match v.scan {
                    Some(lemonteavideo_core::Scan::Interlaced(_)) => crate::labels::footage_detail(v.width, v.height, true),
                    _ => format!("{}x{}", v.width, v.height),
                };
                let label = format!(
                    "{}: {} {size} {}{}",
                    n + 1,
                    v.codec,
                    crate::labels::fps_label(v.frame_rate),
                    if Some(v.stream_index) == self.default_track { tr!(" (既定)") } else { "" }
                );
                if ui.radio(cur == Some(v.stream_index), label).on_hover_text(tf!("ファイルの中のストリーム #{}", v.stream_index)).clicked() && cur != Some(v.stream_index) {
                    pick = Some(v.stream_index);
                }
            }
            if let Some(i) = pick {
                self.set_track(ui.ctx(), i);
            }
            let note = if self.fx.one_video_track {
                tr!("このファイルには映像が何本も入っています (放送の録画のワンセグなど)。使う映像を選んでください。音声も、選んだ映像と同じ番組のもの 1 本だけを置きます (番組が分からなければファイルの最初の音声)")
            } else {
                tr!("このファイルには映像が何本も入っています (放送の録画のワンセグなど)。映像 1 をいちばん下に、番号の順に上のトラックへ重ねて置きます。下の解除・比率・クロップは選んだ映像の設定です (ほかの映像はファイルの情報どおりに解除・比率を合わせます)")
            };
            ui.label(RichText::new(note).small().color(weak));
            ui.separator();
        }
        let s = self.src;
        ui.label(RichText::new(tr!("インターレース解除")).strong());
        for d in Deinterlace::ALL {
            ui.radio_value(&mut self.fx.deinterlace, d, d.label()).on_hover_text(d.description());
        }
        ui.label(RichText::new(self.fx.deinterlace.description()).small().color(weak));
        // 高品質の方式: bwdif（同梱）か QTGMC（この PC の VapourSynth）
        if self.fx.deinterlace == Deinterlace::Quality {
            lemonteavideo_media::vapoursynth::detect_in_background();
            ui.horizontal(|ui| {
                ui.label(tr!("高品質の方式"));
                egui::ComboBox::from_id_salt("quality-method").selected_text(self.fx.quality_method.label()).show_ui(ui, |ui| {
                    for m in lemonteavideo_core::QualityMethod::ALL {
                        ui.selectable_value(&mut self.fx.quality_method, m, m.label());
                    }
                });
            });
            ui.label(RichText::new(lemonteavideo_media::vapoursynth::method_label(&self.fx)).strong());
            match lemonteavideo_media::vapoursynth::status_if_known() {
                Some(st) => {
                    ui.label(RichText::new(st.describe()).small().color(weak));
                    if !st.ready() {
                        egui::CollapsingHeader::new(tr!("QTGMC を使うには")).id_salt("qtgmc-guide").default_open(std::env::args().any(|a| a == "--source-guide")).show(ui, |ui| {
                            ui.label(RichText::new(lemonteavideo_i18n::tr(lemonteavideo_media::vapoursynth::INSTALL_GUIDE)).small());
                        });
                    }
                }
                None => {
                    ui.ctx().request_repaint_after(std::time::Duration::from_millis(300));
                }
            }
        }
        ui.separator();

        // ---- 画素の縦横比 ----
        let old_hd = self.old_hd();
        ui.label(RichText::new(tr!("比率 (画素の縦横比)")).strong());
        ui.radio_value(&mut self.aspect, AspectChoice::Square, tr!("そのまま (正方形の画素)"));
        if let Some(a) = file_par {
            let dar = SourceFx { pixel_aspect: Some(a), ..Default::default() }.display_aspect(s.width, s.height);
            if old_hd {
                ui.radio_value(&mut self.aspect, AspectChoice::File, tf!("1035i の比率 (画素 {}:{}、全体 {:.3}:1)", a.num(), a.den(), dar.as_f64()));
                ui.label(RichText::new(tr!("1035i はアナログハイビジョンの世代の形で、1035 本で 16:9 の絵です。縦に伸ばして 1920x1080 にするのが正しい見え方です")).small().color(weak));
            } else {
                ui.radio_value(&mut self.aspect, AspectChoice::File, tf!("ファイルの情報 (画素 {}:{}、全体 {:.3}:1)", a.num(), a.den(), dar.as_f64()));
            }
        }
        ui.horizontal_wrapped(|ui| {
            for (w, h) in DISPLAY_ASPECTS {
                ui.radio_value(&mut self.aspect, AspectChoice::Display(w, h), tf!("全体を {w}:{h} に"));
            }
        });
        ui.radio_value(&mut self.aspect, AspectChoice::Custom, tr!("画素の縦横比を数値で"));
        if self.aspect == AspectChoice::Custom {
            ui.horizontal(|ui| {
                ui.label(tr!("画素の幅 : 高さ ="));
                ui.add(crate::edit_widgets::value(&mut self.custom_par.0, 1..=10000));
                ui.label(":");
                ui.add(crate::edit_widgets::value(&mut self.custom_par.1, 1..=10000));
            });
        }
        self.fx.pixel_aspect = match self.aspect {
            AspectChoice::Square => None,
            AspectChoice::File => file_par,
            AspectChoice::Display(w, h) => Some(SourceFx::pixel_aspect_for(s.width, s.height, Rational::new(w, h))),
            AspectChoice::Custom => Some(Rational::new(self.custom_par.0.max(1) as i64, self.custom_par.1.max(1) as i64)),
        }
        .filter(|a| *a != Rational::ONE);
        ui.separator();

        // ---- クロップ ----
        ui.label(RichText::new(tr!("クロップ (比率は変えずに切り取る)")).strong());
        ui.horizontal_wrapped(|ui| {
            ui.radio_value(&mut self.crop, CropChoice::None, tr!("しない"));
            for (w, h) in CROP_PRESETS {
                if w <= s.width && h <= s.height && (w, h) != (s.width, s.height) {
                    ui.radio_value(&mut self.crop, CropChoice::Center(w, h), tf!("中心 {w}x{h}"));
                }
            }
            ui.radio_value(&mut self.crop, CropChoice::Custom, tr!("数値で"));
        });
        if self.crop != CropChoice::None && !self.fx.turn.is_none() {
            ui.label(RichText::new(tr!("位置と大きさは、向きを直す前の映像でのものです")).small().color(weak));
        }
        if self.crop == CropChoice::Custom {
            let c = &mut self.custom_crop;
            ui.horizontal_wrapped(|ui| {
                ui.label(tr!("左"));
                ui.add(egui::DragValue::new(&mut c.x).range(0..=s.width.saturating_sub(2))); // 下書き
                ui.label(tr!("上"));
                ui.add(egui::DragValue::new(&mut c.y).range(0..=s.height.saturating_sub(2))); // 下書き
                ui.label(tr!("幅"));
                ui.add(egui::DragValue::new(&mut c.width).range(2..=s.width)); // 下書き
                ui.label(tr!("高さ"));
                ui.add(egui::DragValue::new(&mut c.height).range(2..=s.height)); // 下書き
            });
            c.width = c.width.min(s.width - c.x.min(s.width - 2));
            c.height = c.height.min(s.height - c.y.min(s.height - 2));
        }
        self.fx.crop = match self.crop {
            CropChoice::None => None,
            CropChoice::Center(w, h) => Some(Crop::centered(s.width, s.height, w, h)),
            CropChoice::Custom => Some(self.custom_crop),
        }
        .filter(|c| !c.is_full(s.width, s.height));
    }

    /// 左の列の、1 枚につなぐときの設定: 並びと向き
    fn tiles_ui(&mut self, ui: &mut egui::Ui, g: TileGrid) {
        let weak = ui.visuals().weak_text_color();
        let mut want = g;
        ui.add_space(4.0);
        ui.label(RichText::new(tr!("並び")).strong());
        for (c, l) in &self.grids {
            if ui.radio((c.cols, c.rows) == (g.cols, g.rows), l.label()).on_hover_text(tr!("横の枚数 x 縦の枚数 (つないだ大きさ)")).clicked() {
                want = TileGrid { down: g.down, ..*c };
            }
        }
        // 縦か横に 1 列だけなら、向きを変えても同じ
        if want.cols > 1 && want.rows > 1 {
            ui.add_space(4.0);
            ui.label(RichText::new(tr!("並べる順")).strong());
            ui.radio_value(&mut want.down, false, tr!("左上から右へ (端まで来たら下の行へ)"));
            ui.radio_value(&mut want.down, true, tr!("左上から下へ (端まで来たら右の列へ)"));
        } else {
            want.down = false;
        }
        if want != g {
            self.set_tiles(ui.ctx(), Some(want));
        }
        ui.add_space(4.0);
        ui.label(RichText::new(tr!("映像を、ファイルの中の順に並べて 1 枚の映像にします。右の見本で、絵がつながっているか確かめてください")).small().color(weak));
        ui.label(RichText::new(tr!("1 枚につなぐときは、インターレース解除・比率・クロップは使えません")).small().color(weak));
    }

    /// 右の列: フィールドの順（見比べる映像）・出す映像・ボタン
    fn result_ui(&mut self, ui: &mut egui::Ui, doc: &Doc) -> Option<Answer> {
        let weak = ui.visuals().weak_text_color();
        let s = self.src;
        if self.fx.tiles.is_some() {
            ui.label(RichText::new(tr!("つないだ見本")).strong());
            // 見本の縦横比で場所を取る（作っている間も大きさが変わらないように）
            let k = (2.0 * COMPARE_W as f32 / s.width.max(1) as f32).min(1.5 * COMPARE_H as f32 / s.height.max(1) as f32);
            let (rect, _) = ui.allocate_exact_size(egui::vec2(s.width as f32 * k, s.height as f32 * k), egui::Sense::hover());
            let p = ui.painter_at(rect);
            p.rect_filled(rect, 2.0, Color32::BLACK);
            match self.tile_picture.as_ref().and_then(|t| t.result.as_ref()) {
                Some(Ok(t)) => {
                    p.image(t.id(), rect, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE);
                }
                Some(Err(e)) => {
                    p.text(rect.center(), egui::Align2::CENTER_CENTER, tf!("見本を作れません: {e}"), egui::FontId::proportional(14.0), ui.visuals().warn_fg_color);
                }
                None => {
                    p.text(rect.center(), egui::Align2::CENTER_CENTER, tr!("作っています..."), egui::FontId::proportional(14.0), Color32::GRAY);
                }
            }
            ui.separator();
        }
        if self.fx.deinterlace.needs_field_order() {
            let known = self.order_known();
            let order = self.fx.field_order.or(known);
            ui.label(RichText::new(tr!("フィールドの順")).strong());
            ui.horizontal_wrapped(|ui| {
                for o in [FieldOrder::Tff, FieldOrder::Bff] {
                    if ui.radio(order == Some(o), o.label()).clicked() {
                        self.fx.field_order = Some(o);
                    }
                }
                if ui.selectable_label(self.show_compare, tr!("TFF と BFF を見比べる")).clicked() {
                    self.show_compare = !self.show_compare;
                }
            });
            match (known, self.fx.field_order) {
                (Some(k), None) => {
                    ui.label(RichText::new(tf!("ファイルの情報: {}", k.label())).small().color(weak));
                }
                (None, None) => {
                    ui.colored_label(ui.visuals().warn_fg_color, tr!("この素材にはフィールドの順の情報がありません。2 つの映像を見比べて、動きが滑らかな (行ったり来たりしない) 方を選んでください"));
                }
                _ => {}
            }
            if self.show_compare {
                self.compare_ui(ui);
            }
            ui.separator();
        }
        let out = self.fx.output(s);
        ui.label(RichText::new(tf!("出す映像: {}x{} {}", out.width, out.height, crate::labels::fps_label(out.frame_rate))).strong());
        if out.frame_rate != s.frame_rate {
            ui.colored_label(
                ui.visuals().warn_fg_color,
                tf!("素材のフレームレートが {} → {} に変わります (素材の時刻・クリップの位置はそのまま)", crate::labels::fps_label(s.frame_rate), crate::labels::fps_label(out.frame_rate)),
            );
        }
        if self.fx.deinterlace == Deinterlace::Bob {
            let f = self.fx.pre_crop(s);
            ui.label(RichText::new(tf!("Bob はフィールドを 1 フレームにするので、フレームは {}x{} (縦が半分) になります。出すときは縦横比に合わせて伸ばします", f.width, f.height)).small().color(weak));
        }
        let m = doc.editor.project.media(&self.media_id);
        let new_sig = self.fx.signature();
        if m.is_some_and(|m| m.proxy.is_some() && m.fx_signature() != new_sig) {
            ui.label(RichText::new(tr!("この素材のプロキシは前の設定で作ったものなので、反映すると使わなくなります (作り直してください)")).small().color(ui.visuals().warn_fg_color));
        }
        let cur = &doc.seq().settings;
        let changes_timeline = (out.width, out.height, out.frame_rate) != (cur.width, cur.height, cur.frame_rate);
        if changes_timeline {
            ui.checkbox(&mut self.match_timeline, tf!("タイムライン設定もこの映像に合わせる (今は {}x{} {})", cur.width, cur.height, crate::labels::fps_label(cur.frame_rate)));
        }
        // 同じ形の素材をまとめて読み込んだ: 1 つ目の答えを残りにも使う（1 つずつ聞かない）
        let same = self.from_import && !self.same.is_empty() && self.fx.video_stream.is_none();
        if same {
            ui.checkbox(&mut self.apply_same, tf!("読み込んだ同じ形の素材 (ほか {} 個) にも同じ答えを使う", self.same.len()))
                .on_hover_text(tf!("大きさ・フレームレート・走査・フィールドの順・比率がこの素材と同じもの:\n{}", self.same.iter().map(|id| crate::state::media_name(&doc.editor.project, id)).collect::<Vec<_>>().join("\n")));
        }
        let ids = || {
            let mut v = vec![self.media_id.clone()];
            if same && self.apply_same {
                v.extend(self.same.iter().cloned());
            }
            v
        };
        ui.add_space(8.0);
        let mut answer = None;
        ui.horizontal_wrapped(|ui| {
            let big = |t: &str| egui::Button::new(t.to_string()).min_size(egui::vec2(0.0, 30.0));
            if ui.add(lemonteavideo_ui::theme::primary_button(ui, tr!("反映する")).min_size(egui::vec2(0.0, 30.0))).clicked() {
                answer = Some(Answer::Apply(ids(), self.fx.clone(), self.match_timeline && changes_timeline));
            }
            if ui.add(big(tr!("何もしない (このまま使う)"))).on_hover_text(tr!("解除・比率・クロップをしない")).clicked() {
                answer = Some(Answer::Skip(ids().len()));
            }
            let later = if self.from_import { tr!("後で決める") } else { tr!("閉じる") };
            if ui.add(big(later)).on_hover_text(tr!("素材の右クリックの「映像の設定」からいつでも開けます")).clicked() {
                answer = Some(Answer::Later);
            }
        });
        answer
    }

    /// TFF と BFF の映像を左右に並べる（コマ送り・無音）。押した方の順を選ぶ
    fn compare_ui(&mut self, ui: &mut egui::Ui) {
        let Some(c) = self.compare.as_mut() else { return };
        let n = c.frames[0].len().min(c.frames[1].len());
        let selected = self.fx.field_order.or(self.det.as_ref().and_then(|d| d.known_order()));
        ui.horizontal(|ui| {
            for (k, order) in [FieldOrder::Tff, FieldOrder::Bff].into_iter().enumerate() {
                ui.vertical(|ui| {
                    ui.label(RichText::new(order.label()).strong());
                    let (rect, resp) = ui.allocate_exact_size(egui::vec2(COMPARE_W as f32, COMPARE_H as f32), egui::Sense::click());
                    let p = ui.painter_at(rect);
                    p.rect_filled(rect, 2.0, Color32::BLACK);
                    match c.frames[k].get(c.index.min(n.saturating_sub(1))) {
                        Some(tex) if n > 0 => {
                            let sz = tex.resolution_vec2();
                            let s = (rect.width() / sz.x).min(rect.height() / sz.y);
                            let r = egui::Rect::from_center_size(rect.center(), sz * s);
                            p.image(tex.id(), r, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE);
                        }
                        _ => {
                            p.text(rect.center(), egui::Align2::CENTER_CENTER, tr!("作っています..."), egui::FontId::proportional(14.0), Color32::GRAY);
                        }
                    }
                    if selected == Some(order) {
                        p.rect_stroke(rect, 2.0, egui::Stroke::new(3.0, Color32::from_rgb(120, 200, 255)), egui::StrokeKind::Inside);
                    }
                    if resp.on_hover_text(tr!("押すとこの順を選ぶ")).clicked() {
                        self.fx.field_order = Some(order);
                    }
                    if ui.radio(selected == Some(order), tr!("こちらを選ぶ")).clicked() {
                        self.fx.field_order = Some(order);
                    }
                });
            }
        });
        // シークバー: 見比べやすい動きのある位置へ移る（離したところから作り直し、コマ送りを続ける）
        let mut seek_to = None;
        if self.duration > 0.2 {
            ui.horizontal(|ui| {
                ui.label(tr!("位置"));
                let mut v = self.compare_drag.or(self.compare_at).unwrap_or(c.start);
                ui.spacing_mut().slider_width = 2.0 * COMPARE_W as f32 - 150.0;
                let r = ui.add(crate::edit_widgets::slider(&mut v, 0.0..=(self.duration - 0.1).max(0.0)).show_value(false));
                self.compare_drag = r.dragged().then_some(v);
                if r.drag_stopped() || (r.changed() && !r.dragged()) {
                    seek_to = Some(v);
                }
                let now = c.times.get(c.index).copied().unwrap_or(c.start);
                ui.label(RichText::new(format!("{} / {}", fmt_secs(now), fmt_secs(self.duration))).monospace());
            });
        }
        if let Some(t) = seek_to {
            self.compare_at = Some(t);
            return;
        }
        ui.horizontal(|ui| {
            if ui.button(if c.playing { tr!("止める") } else { tr!("コマ送りで再生") }).clicked() {
                c.playing = !c.playing;
            }
            if ui.button(tr!("前のコマ")).clicked() && n > 0 {
                c.playing = false;
                c.index = (c.index + n - 1) % n;
            }
            if ui.button(tr!("次のコマ")).clicked() && n > 0 {
                c.playing = false;
                c.index = (c.index + 1) % n;
            }
            ui.label(RichText::new(tf!("{} / {n} コマ (無音。{})", if n > 0 { c.index + 1 } else { 0 }, c.method.short())).small().weak());
        });
    }
}

/// 秒を「分:秒.小数 2 桁」に
fn fmt_secs(t: f64) -> String {
    let t = t.max(0.0);
    format!("{}:{:05.2}", (t / 60.0) as u64, t % 60.0)
}

/// 確認画面を出さずに自動で解除するときの設定（読み込んだときの確認画面のおすすめと同じ: 高品質で解除・ファイルの画素の縦横比。
/// フィールドの順はファイルの情報、なければ調べた目安、それもなければトップファースト）と、タイムライン設定も合わせるか
pub fn auto_fx(doc: &Doc, media_id: &str, d: &Detection) -> (SourceFx, bool) {
    let p = &doc.editor.project;
    let m = p.media(media_id);
    let mut fx = m.and_then(|m| m.fx.clone()).unwrap_or_default();
    if d.interlaced() && fx.deinterlace.is_off() {
        fx.deinterlace = Deinterlace::Quality;
    }
    if fx.field_order.is_none() && d.known_order().is_none() {
        fx.field_order = Some(d.guessed_order().unwrap_or(FieldOrder::Tff));
    }
    if let Some(a) = d.sample_aspect {
        fx.pixel_aspect = Some(a);
    }
    // タイムライン設定も合わせるか: 確認画面と同じ (動画がこの素材だけか、今のタイムライン設定がこの素材の処理前の形)
    let v = m.and_then(|m| m.info.as_ref()).and_then(|i| i.video.as_ref());
    let only_video = p.media.iter().filter(|m| m.info.as_ref().and_then(|i| i.video.as_ref()).is_some_and(|v| !v.still)).count() <= 1;
    let only_video = only_video || v.is_some_and(|v| timeline_from(&doc.seq().settings, v));
    let changes = v.is_some_and(|v| {
        let out = fx.output(lemonteavideo_media::source_fx::shape_of(v));
        let cur = &doc.seq().settings;
        (out.width, out.height, out.frame_rate) != (cur.width, cur.height, cur.frame_rate)
    });
    (fx, only_video && changes && !doc.keeps_settings())
}

/// タイムライン設定が素材の処理前の形 (大きさ・フレームレート) か（読み込んだときに、この素材に合わせたもの）
pub fn timeline_from(cur: &lemonteavideo_core::SequenceSettings, v: &lemonteavideo_core::VideoInfo) -> bool {
    let s = lemonteavideo_media::builder::settings_for(&v.upright());
    (cur.width, cur.height, cur.frame_rate) == (s.width, s.height, s.frame_rate)
}

/// 答えを反映する（素材の処理と、選んだときはタイムライン設定。1 回の「元に戻す」）
pub fn apply(doc: &mut Doc, media_id: &str, fx: SourceFx, match_timeline: bool) -> Result<String, String> {
    let p = &doc.editor.project;
    let m = p.media(media_id).ok_or(tr!("素材がありません"))?;
    // 映像トラックに分けたタイルは 1 枚につないで読むので、絵を作り変える処理は掛けられない（黙って無視しない）
    if fx.changes_picture() && fx.video_stream.is_none() && (fx.tiles.is_some() || lemonteavideo_media::tiles::layout(std::path::Path::new(&m.path)).is_some()) {
        return Err(tr!("この素材は映像がタイルに分かれているため、クロップ・インターレース解除・画素の縦横比・プラグインは使えません").into());
    }
    // 映像トラック・タイルの並びを変えたら、そのトラック（つないだ 1 枚）の情報に替える
    let video = if m.fx.as_ref().map(|f| (f.video_stream, f.tiles)).unwrap_or_default() != (fx.video_stream, fx.tiles) {
        if fx.tiles.is_some_and(|g| lemonteavideo_media::tiles::manual_layout_of(std::path::Path::new(&m.path), g).is_none()) {
            return Err(tr!("この素材の映像は、選んだ並びでは 1 枚につなげません (映像の数・大きさ・フレームレートがそろっていません)").into());
        }
        let info = lemonteavideo_media::probe::probe_fx(std::path::Path::new(&m.path), Some(&fx)).map_err(|e| tf!("映像トラックを読めません: {e}"))?;
        lemonteavideo_media::large::check_media(std::path::Path::new(&m.path), &info)?;
        Some(info.video.ok_or(tr!("映像がありません"))?)
    } else {
        None
    };
    let mut cmds = vec![Command::SetMediaFx { media_id: media_id.to_string(), fx: fx.clone(), video: video.clone() }];
    let mut after = m.clone();
    after.fx = (!fx.is_identity()).then(|| fx.clone());
    if let (Some(v), Some(info)) = (video, after.info.as_mut()) {
        info.video = Some(v);
    }
    let out = after.video_out().ok_or(tr!("映像がありません"))?;
    if match_timeline {
        let cur = doc.seq().settings.clone();
        // 素材から決まる項目だけを合わせる (色の管理・グループのグレード・音声・拡張機能・タイムコードなどは今のまま)
        let s = cur.with_source(&lemonteavideo_media::builder::settings_for(&out));
        if s != cur {
            // 配置は直さない（この素材は処理のあとの大きさで画面に収め直されるので、倍率で直すと二重に拡大される）
            cmds.push(Command::SetTimelineSettings { timeline_id: doc.seq_id.clone(), settings: s, adjust: None });
        }
    }
    let stale_proxy = m.proxy.is_some() && m.fx_signature() != fx.signature();
    doc.apply_batch(cmds)?;
    let mut msg = tf!("映像の設定を反映しました: {}x{} {}", out.width, out.height, crate::labels::fps_label(out.frame_rate));
    if match_timeline {
        msg.push_str(tr!(" (タイムライン設定も合わせました)"));
    }
    if stale_proxy {
        msg.push_str(tr!("。プロキシは前の設定のものなので使いません (作り直してください)"));
    }
    Ok(msg)
}

/// 素材の一覧に出す処理の短い説明（なければ None）
pub fn badge(m: &lemonteavideo_core::Media) -> Option<String> {
    let fx = m.source_fx()?;
    let mut v: Vec<String> = Vec::new();
    if !fx.deinterlace.is_off() {
        v.push(fx.deinterlace.short().to_string());
    }
    if fx.pixel_aspect.is_some() {
        v.push(tr!("比率").into());
    }
    if fx.crop.is_some() {
        v.push(tr!("クロップ").into());
    }
    if !fx.plugins.is_empty() {
        v.push(tr!("プラグイン").into());
    }
    // ファイルに書かれたとおりなら、知らせるまでもない
    if fx.turn != m.info.as_ref().and_then(|i| i.video.as_ref()).map(|v| v.turn).unwrap_or_default() {
        v.push(tr!("向き").into());
    }
    if let Some(g) = fx.tiles {
        v.push(tf!("{}x{} タイル", g.cols, g.rows));
    }
    if fx.one_video_track {
        v.push(tf!("映像トラック #{} だけ", m.main_video_stream().map(|i| i.to_string()).unwrap_or_default()));
    } else if let Some(i) = fx.video_stream {
        v.push(tf!("映像トラック #{i}"));
    }
    (!v.is_empty()).then(|| v.join(tr!("・")))
}
