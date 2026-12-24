//! マルチカメラ画面: 再生位置のマルチカメラクリップについて、全アングルを並べて表示し、
//! クリック（または 1〜9 キー）でアングルを切り替える。再生中はその位置でカットを入れて切り替え（ライブ切り替え）、
//! 再生していないときは再生位置のクリップ全体を切り替える（環境設定で、再生していないときもカットを入れられる）。
//! 右クリックで同期位置（アングルのオフセット）を調整できる。

use crate::state::Doc;
use crate::timeline_ui::angle_color;
use eframe::egui::{self, Color32, FontId, Rect, Stroke, StrokeKind, pos2, vec2};
use lemonteavideo_core::command::Command;
use lemonteavideo_ui::icons::{self, Icon};
use lemonteavideo_core::{ClipSource, Rational};
use lemonteavideo_playback::timeline::preview_path_ex;
use lemonteavideo_playback::video::AngleStream;
use std::path::PathBuf;

const TILE_W: u32 = 640;
const TILE_H: u32 = 360;
/// オリジナル画質のタイルの幅の上限 (2K)
const FULL_MAX_W: u32 = 1920;
/// プレビューのフレームが来なくて自分で読むことにしてから、もう一度プレビューのフレームを使ってみるまで
const SHARE_RETRY: std::time::Duration = std::time::Duration::from_secs(3);

/// アングルの読み込み方 (変わったら開き直す)
#[derive(Clone, PartialEq, Debug)]
struct OpenKey {
    path: Option<PathBuf>,
    /// 映像が何本もあるファイルの、別の映像トラックの番号
    stream: Option<u32>,
    w: u32,
    h: u32,
    hw: bool,
    /// 素材の映像の処理の登録の回数（変わったら開き直す）
    fx: u64,
    /// YUV → RGB の行列（タイムラインの色空間。メインのプレビューの合成と同じ色にする。A94）
    matrix: lemonteavideo_media::video::Matrix,
}

struct AngleView {
    id: String,
    name: String,
    /// 今の時刻のクリップの素材（別の映像トラックなら番号を付けた鍵 `video_key`）。アングルの途中でクリップの素材が変わると変わる
    media_id: String,
    /// 前に出した (クリップの ID, 素材の時刻)。つなぎ目で素材の時刻が続かなくなったらシークする
    last_src: Option<(String, f64)>,
    /// 後ろへ進む（逆再生のクリップ）ときに読みに行っている素材の時刻。そのフレームが来るまで次のシークをしない
    back: Option<(f64, std::time::Instant)>,
    stream: Option<AngleStream>,
    texture: Option<egui::TextureHandle>,
    error: Option<String>,
    using_proxy: bool,
    /// 今の読み込み方 (None なら未だ開いていない)
    key: Option<OpenKey>,
    /// 音声だけのアングル（映像を開かない）
    audio_only: bool,
    /// プレビューの合成がデコードしたフレームを使っている（自分のデコーダーは止めている。`lemonteavideo_render::tap`）
    shared: bool,
    /// この読み込み方ではプレビューのフレームを使えない（GPU の上だけのフレーム・小さすぎる）。開き直したら見直す
    share_bad: bool,
    /// 使っているのに、プレビューのフレームが来ないまま待っている時刻（長く続いたら自分で読む）
    share_wait: Option<std::time::Instant>,
    /// フレームが来なくて自分で読むことにした時刻（しばらくしたら、もう一度プレビューのフレームを使ってみる）
    share_timeout_at: Option<std::time::Instant>,
    /// 開いてから、プレビューのフレームを 1 枚でも受け取ったか（受け取る前は、プレビューのデコーダーを開く時間の分も待つ）
    share_got: bool,
}

#[derive(Default)]
pub struct MulticamUi {
    pub open: bool,
    /// 表示中のマルチカメラ
    multicam_id: Option<String>,
    angles: Vec<AngleView>,
    /// 前のフレームで表示したネスト時刻と再生状態（シークの検出用）
    last: Option<(f64, bool)>,
    /// マルチカメラ画面を 2 つ同時に出したとき、読むタイルの大きさを大きい方にそろえる
    /// （それぞれの大きさで開き直すと、オリジナル画質で毎フレーム開き直してしまう）。(描画の番号, この描画の最大, 前の描画の最大)
    tile_px_max: (u64, f32, f32),
    /// 「同期と音声の調整」を開く要求
    pub open_adjust: bool,
    /// 環境設定「プロキシOFFの時マルチカメラのタイルのプロキシ強制を緩和」
    pub full_quality: bool,
    /// タイルの表示の更新回数 (自己テストの計測用)
    pub tile_updates: u64,
    /// そのうちプレビューの合成のフレームを使った回数 (自己テストの計測用)
    pub shared_updates: u64,
    /// プレビューのフレームをタイルの大きさの RGBA にする
    to_rgba: Option<lemonteavideo_media::video::ToRgba>,
}

/// アングルに素材がない時刻（空白）の種類
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum AngleGap {
    /// 最初のクリップより前（収録前）
    Before,
    /// クリップとクリップの間
    Between,
    /// 最後のクリップより後（収録後）
    After,
}

impl AngleGap {
    fn label(self) -> &'static str {
        match self {
            AngleGap::Before => tr!("収録前 (最初のフレーム)"),
            AngleGap::Between => tr!("合間 (直前の最後のフレーム)"),
            AngleGap::After => tr!("収録後 (最後のフレーム)"),
        }
    }
}

/// タイルに出す素材の時刻 (秒) と空白の種類。空白では止めたフレームを出す:
/// 収録前は最初のクリップの最初のフレーム、合間・収録後は直前のクリップの最後のフレーム
pub fn angle_tile_time(mc: &lemonteavideo_core::Sequence, id: &str, nest: f64, fd: f64) -> (f64, Option<AngleGap>) {
    let t = Rational::from_seconds_f64(nest, 1_000_000);
    let fallback = || (nest - mc.angle_offset(id, t).as_f64(), None);
    let Some(tr) = mc.track(id) else { return fallback() };
    if let Some(i) = tr.clip_index_at(t) {
        return (tr.clips[i].media_time_f64(nest, fd), None);
    }
    if let Some(prev) = tr.clips.iter().rev().find(|c| c.end() <= t) {
        let last = (prev.end().as_f64() - fd).max(prev.start.as_f64());
        let gap = if tr.clips.iter().any(|c| c.start > t) { AngleGap::Between } else { AngleGap::After };
        return (prev.media_time_f64(last, fd), Some(gap));
    }
    match tr.clips.first() {
        Some(first) => (first.media_time_f64(first.start.as_f64(), fd), Some(AngleGap::Before)),
        None => (fallback().0, Some(AngleGap::Before)),
    }
}

/// 時刻 `nest` のタイルに出すクリップ（空白では、止めたフレームを出すクリップ。`angle_tile_time` と同じ選び方）
fn angle_clip<'a>(mc: &'a lemonteavideo_core::Sequence, id: &str, nest: f64) -> Option<&'a lemonteavideo_core::Clip> {
    let t = Rational::from_seconds_f64(nest, 1_000_000);
    let tr = mc.track(id)?;
    tr.clip_index_at(t).map(|i| &tr.clips[i]).or_else(|| tr.clips.iter().rev().find(|c| c.end() <= t)).or(tr.clips.first())
}

/// タイルに出す素材の鍵（`video_key`）
fn clip_key(p: &lemonteavideo_core::Project, c: &lemonteavideo_core::Clip) -> Option<String> {
    match &c.source {
        ClipSource::Media { media_id, stream_index } => Some(lemonteavideo_core::video_key(p, media_id, *stream_index)),
        _ => None,
    }
}

/// プレビューの合成が、素材 `media_id` の時刻 `t` (1 フレームの余裕) を、外部プラグインを通さずにデコードするか (グループ・マットの中も)
fn preview_reads(frames: &[lemonteavideo_render::timeline::TrackFrame], media_id: &str, t: f64, fd: f64) -> bool {
    use lemonteavideo_render::timeline::LayerContent;
    frames.iter().any(|f| {
        f.layers.iter().chain(f.matte.iter().flat_map(|m| m.0.iter())).any(|l| match &l.content {
            LayerContent::Media { media_id: m, time, still: false, .. } => m == media_id && l.plugins.is_empty() && (time - t).abs() <= fd,
            LayerContent::Nested { frames, .. } => preview_reads(frames, media_id, t, fd),
            _ => false,
        })
    })
}

/// 再生位置にあるマルチカメラクリップ: (マルチカメラ ID, ネスト内の時刻, 表示中のアングル ID)
pub fn multicam_at(doc: &Doc, t: f64) -> Option<(String, f64, Option<String>)> {
    let at = Rational::from_seconds_on_grid(t, doc.fps());
    let s = doc.seq();
    // 切り替え (`Doc::switch_angle`) と同じクリップを出す
    if let Some((_, c)) = doc.multicam_clip_at(t) {
        if let ClipSource::Sequence { timeline_id, angle_id, .. } = &c.source {
            return Some((timeline_id.clone(), c.local_time(at).as_f64(), angle_id.clone()));
        }
    }
    // マルチカメラのシーケンスそのものを開いているときは、そのアングルを並べる（ネスト内の時刻 = 再生位置）
    if s.kind == lemonteavideo_core::SequenceKind::Multicam {
        return Some((s.id.clone(), t, None));
    }
    None
}

impl MulticamUi {
    /// 別のプロジェクトに替わる: 前のプロジェクトのアングルの表示を捨てる（同じ ID でも素材が違う）
    pub fn leave_project(&mut self) {
        self.multicam_id = None;
        self.angles.clear();
        self.last = None;
    }

    /// 表示中のアングルの数
    pub fn angle_count(&self) -> usize {
        self.angles.len()
    }

    /// タイルのデコーダーがデコードしたフレームの合計 (自己テストの計測用)
    pub fn decoded_total(&self) -> u64 {
        self.angles.iter().filter_map(|a| a.stream.as_ref()).map(|s| s.shared.0.lock().unwrap().decoded).sum()
    }

    /// タイルの読み込み方の要約 (自己テストの表示用): 「名前: プロキシ / 元素材 幅x高さ」
    pub fn tile_summary(&self) -> String {
        self.angles
            .iter()
            .map(|v| {
                let size = v.stream.as_ref().map(|s| format!(" {}x{}", s.size.0, s.size.1)).unwrap_or_default();
                format!("{}: {}{}", v.name, if v.using_proxy { tr!("プロキシ") } else { tr!("元素材") }, size)
            })
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// 表示するマルチカメラを用意する（変わったときだけアングルを開き直す）
    fn prepare(&mut self, doc: &Doc, mc_id: &str) {
        let Some(mc) = doc.editor.project.sequence(mc_id) else { return };
        let mc_angles = mc.angles();
        let same = self.multicam_id.as_deref() == Some(mc_id)
            && self.angles.len() == mc_angles.len()
            && self.angles.iter().zip(&mc_angles).all(|(v, a)| v.id == a.id && v.audio_only == !a.has_video);
        if same {
            // 名前の変更だけ反映
            for (v, a) in self.angles.iter_mut().zip(&mc_angles) {
                v.name = a.name.clone();
            }
            return;
        }
        // 開くのは reconcile で (タイルの大きさが決まってから)
        self.angles = mc
            .angles()
            .iter()
            .map(|a| AngleView {
                id: a.id.clone(),
                name: a.name.clone(),
                media_id: a.media_id.clone(),
                last_src: None,
                back: None,
                stream: None,
                texture: None,
                error: None,
                using_proxy: false,
                key: None,
                audio_only: !a.has_video,
                shared: false,
                share_bad: false,
                share_wait: None,
                share_timeout_at: None,
                share_got: false,
            })
            .collect();
        self.multicam_id = Some(mc_id.to_string());
        self.last = None;
    }

    /// アングルの読み込み方を決める。`tile_px` はタイルの表示の幅 (物理画素)。
    /// 通常はプロキシ (なければ元素材) を 640x360 で読む。
    /// 「プロキシ強制を緩和」の設定が ON で、プレビューがプロキシ OFF (またはプロキシが 1 つもない) なら、アングルを
    /// タイルの表示画素数 (128 画素ごと、2K・元素材の幅まで) で、GPU デコードで読む。
    fn open_key(&self, doc: &Doc, media_id: &str, tile_px: f32) -> (OpenKey, bool) {
        let p = &doc.editor.project;
        let (id, stream) = lemonteavideo_core::split_video_key(media_id);
        // 別の映像トラックはプロキシに入っていない
        let proxy = p.media(id).filter(|m| stream.is_none() && m.proxy_matches_fx()).and_then(|m| m.proxy.as_ref()).map(|px| PathBuf::from(&px.path)).filter(|px| crate::file_check::exists(px));
        let src_w = p.media(id).and_then(|m| m.stream_out(stream)).map(|v| v.width).unwrap_or(0);
        let matrix = lemonteavideo_media::video::Matrix::of(doc.seq().settings.color_space);
        let normal = || {
            let path = preview_path_ex(p, media_id, true);
            let using_proxy = proxy.is_some() && path == proxy;
            // プロキシのない大きな元素材 (2K より大きい) は GPU でデコードする
            // (8K の元素材を CPU でデコードして 640x360 にすると、止めた直後のタイルが 1 秒以上黒いままだった)
            let hw = !using_proxy && src_w > FULL_MAX_W;
            (OpenKey { path, stream, w: TILE_W, h: TILE_H, hw, fx: lemonteavideo_media::source_fx::generation(), matrix }, using_proxy)
        };
        // プロキシ ON の状態 (プロキシがあって ON) では、読めるものはすべてプロキシ、ないものは 640x360 で読む (設定は効かない)。
        // 設定が効くのは、プロキシ OFF のときと、プロキシが 1 つもないとき (ボタンが押せない「プロキシ OFF」) だけ
        let proxy_on = doc.use_proxy && p.media.iter().any(|m| m.proxy.is_some());
        if !self.full_quality || proxy_on {
            return normal();
        }
        let (sw, sh) = p.media(id).and_then(|m| m.stream_out(stream)).map(|v| (v.width, v.height)).unwrap_or((1920, 1080));
        let cap = FULL_MAX_W.min(sw.max(2));
        let w = ((((tile_px / 128.0).ceil() * 128.0) as u32).clamp(TILE_W.min(cap), cap)) & !1;
        // プロキシ OFF でも、タイルがプロキシ (640x360) 以下の大きさなら元素材にしても見た目は変わらず重くなるだけなので、プロキシのまま
        // (8K 4 アングルの 2x2 の並びで元素材を読むと、メインのプレビューが 33 fps → 2 fps 程度まで落ちた)
        if proxy.is_some() && w <= TILE_W {
            return normal();
        }
        let path = preview_path_ex(p, media_id, false);
        if proxy.is_some() && path == proxy {
            return normal(); // 元素材が見つからない (プロキシだけ受け取った PC など)
        }
        let h = ((w as u64 * sh.max(1) as u64).div_ceil(sw.max(1) as u64) as u32).max(2);
        (OpenKey { path, stream, w, h, hw: true, fx: lemonteavideo_media::source_fx::generation(), matrix }, false)
    }

    /// プレビューの合成がデコードしたフレームを使えるアングル: プレビューが今、そのアングルの素材を同じファイルから、タイルと同じ時刻で
    /// (外部プラグインを通さずに) 読んでいるもの。プレビューがプロキシでタイルが元素材 (またはその逆)・別の時刻・プラグインを通す・
    /// GPU の上だけのフレーム・小さすぎるときは、今までどおり自分で読む
    #[allow(clippy::too_many_arguments)]
    fn share_target(&self, doc: &Doc, proj: &lemonteavideo_core::Project, mc: &lemonteavideo_core::Sequence, mc_angles: &[lemonteavideo_core::Angle], nest: f64, pos: f64, fd: f64) -> Vec<usize> {
        if std::env::var_os("LEMONTEAVIDEO_TILE_SHARE").is_some_and(|v| v == "0") {
            return Vec::new();
        }
        let Ok(view) = lemonteavideo_render::timeline::TimelineView::new(proj, &doc.seq().id) else { return Vec::new() };
        let frames = view.frame_at(pos);
        let mut out = Vec::new();
        for (i, (v, a)) in self.angles.iter().zip(mc_angles).enumerate() {
            // フレームが来なくてやめたもの（プレビューが遅かっただけのことがある: 16K の素材で、自分でも同じ素材をデコードすると
            // NVDEC を取り合ってプレビューがさらに遅くなる）は、しばらくしたらもう一度使ってみる
            let retry = v.share_timeout_at.is_some_and(|t| t.elapsed() > SHARE_RETRY);
            if v.audio_only || (v.share_bad && !retry) || v.stream.is_none() {
                continue;
            }
            let Some(path) = v.key.as_ref().and_then(|k| k.path.as_ref()) else { continue };
            if preview_path_ex(proj, &v.media_id, doc.use_proxy).as_ref() != Some(path) {
                continue;
            }
            let (t, _) = angle_tile_time(mc, &a.id, nest, fd);
            if preview_reads(&frames, &v.media_id, t, fd) {
                out.push(i);
            }
        }
        out
    }

    /// 読み込み方が変わったアングルを開き直す (設定・プロキシ ON / OFF・タイルの大きさの変化をすぐに反映)
    fn reconcile(&mut self, ctx: &egui::Context, doc: &Doc, tile_px: f32) {
        for i in 0..self.angles.len() {
            if self.angles[i].audio_only {
                continue;
            }
            let (key, using_proxy) = self.open_key(doc, &self.angles[i].media_id, tile_px);
            let v = &mut self.angles[i];
            if v.key.as_ref() == Some(&key) {
                continue;
            }
            v.stream = None; // 先に閉じる (デコードのスレッドを止める)
            let (stream, error) = match key.path.clone().map(|p| AngleStream::open_matrix(p, key.stream, key.w, key.h, key.hw, key.matrix)) {
                Some(Ok(s)) => (Some(s), None),
                Some(Err(e)) => (None, Some(format!("{e:#}"))),
                None => (None, Some(tr!("素材がありません").into())),
            };
            if std::env::var_os("LEMONTEAVIDEO_DEBUG_VIEW").is_some() {
                eprintln!("multicam tile {} {:?} 要求 {}x{} hw={} → {:?}", v.name, key.path, key.w, key.h, key.hw, stream.as_ref().map(|s| s.size));
            }
            if let Some(s) = &stream {
                // フレームが出来たら描き直す（止めている間にシークしたときも、タイルがすぐ変わるように）
                let c = ctx.clone();
                s.set_waker(std::sync::Arc::new(move || c.request_repaint()));
            }
            v.stream = stream;
            v.error = error;
            v.using_proxy = using_proxy;
            v.key = Some(key);
            (v.shared, v.share_bad, v.share_wait, v.share_timeout_at, v.share_got) = (false, false, None, None, false);
            v.last_src = None; // 開き直したアングルを再生位置へ
        }
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, doc: &mut Doc, msg: &mut Option<String>) {
        let rect = ui.available_rect_before_wrap();
        let painter = ui.painter_at(rect);
        // タイルの外の帯: テーマに合わせる
        painter.rect_filled(rect, 0.0, lemonteavideo_ui::theme::Pal::of(ui).gray(18));
        let pos = doc.position();
        let Some((mc_id, nest, active_angle)) = multicam_at(doc, pos) else {
            lemonteavideo_render::tap::want(&[]);
            painter.text(rect.center(), egui::Align2::CENTER_CENTER, tr!("再生位置にマルチカメラのクリップがありません"), FontId::proportional(15.0), lemonteavideo_ui::theme::Pal::of(ui).text_weak());
            self.last = None;
            return;
        };
        self.prepare(doc, &mc_id);
        let proj = doc.shared();
        let Some(mc) = proj.sequence(&mc_id) else { return };
        let mc_angles = mc.angles();
        let fd = doc.frame_dur();

        // 並べ方: アングル数に合わせた格子
        let n = self.angles.len().max(1);
        let header = 22.0;
        let grid = Rect::from_min_max(pos2(rect.left(), rect.top() + header), rect.max);
        painter.text(rect.left_top() + vec2(6.0, 3.0), egui::Align2::LEFT_TOP, tf!("{}  (1〜9: 映像 / Shift+1〜9: 音声)", mc.name), FontId::proportional(12.0), lemonteavideo_ui::theme::Pal::of(ui).text_weak());
        let btn = Rect::from_min_size(pos2(rect.right() - 170.0, rect.top() + 1.0), vec2(166.0, 20.0));
        if ui.put(btn, egui::Button::new(egui::RichText::new(tr!("同期と音声の調整...")).size(12.0))).on_hover_text(tr!("波形を見ながら同期位置を合わせる、アングルごとの音声の設定、音声トラックへの展開")).clicked() {
            self.open_adjust = true;
        }
        let aspect = self.angles.iter().find_map(|a| a.stream.as_ref().map(|s| s.size.0 as f32 / s.size.1.max(1) as f32)).unwrap_or(16.0 / 9.0);
        // 列数: タイルが最も大きくなるもの
        let cols = (1..=n)
            .max_by(|&a, &b| {
                let size = |c: usize| {
                    let rows = n.div_ceil(c);
                    (grid.width() / c as f32).min(grid.height() / rows as f32 * aspect)
                };
                size(a).total_cmp(&size(b))
            })
            .unwrap_or(1);
        let rows = n.div_ceil(cols);
        let (cw, ch) = (grid.width() / cols as f32, grid.height() / rows as f32);
        // タイルの表示の幅 (物理画素)。オリジナル画質の設定ではこの大きさで読む
        let tile_px = (cw - 6.0).min((ch - 6.0) * aspect).max(1.0) * ui.ctx().pixels_per_point();
        let nr = ui.ctx().cumulative_frame_nr();
        if self.tile_px_max.0 != nr {
            self.tile_px_max = (nr, 0.0, self.tile_px_max.1);
        }
        self.tile_px_max.1 = self.tile_px_max.1.max(tile_px);
        // 今の時刻のクリップの素材を読む（つなぎ目で素材が変わったら `reconcile` が開き直す）
        for (v, a) in self.angles.iter_mut().zip(&mc_angles) {
            v.media_id = angle_clip(mc, &a.id, nest).and_then(|c| clip_key(&proj, c)).unwrap_or_else(|| a.media_id.clone());
        }
        self.reconcile(ui.ctx(), doc, tile_px.max(self.tile_px_max.1).max(self.tile_px_max.2));

        // シークの検出: 停止中に位置が変わった、再生開始、再生中に大きく飛んだ
        let playing = doc.playing;
        let need_seek = match self.last {
            None => true,
            Some((last, was_playing)) => (!playing && (nest - last).abs() > 1e-6) || (playing && !was_playing) || (playing && !(0.0..=0.5).contains(&(nest - last))),
        };
        self.last = Some((nest, playing));
        // プレビューに映っているアングルは、プレビューの合成がデコードしたフレームを使う (同じ素材を二重にデコードしない)
        let share = self.share_target(doc, &proj, mc, &mc_angles, nest, pos, fd);
        lemonteavideo_render::tap::want(&share.iter().filter_map(|&i| Some((self.angles[i].media_id.clone(), self.angles[i].key.as_ref()?.path.clone()?))).collect::<Vec<_>>());
        let conv = self.to_rgba.get_or_insert_with(Default::default);
        for (i, (v, a)) in self.angles.iter_mut().zip(&mc_angles).enumerate() {
            let Some(st) = &v.stream else { continue };
            // 空白の時刻は収録の端のフレームの時刻 (止めて出す)
            let (t, _) = angle_tile_time(mc, &a.id, nest, fd);
            // つなぎ目などで素材の時刻が前から続いていない（ネスト内の時刻が続いていても）なら、このアングルだけシークする
            let clip = angle_clip(mc, &a.id, nest).map(|c| c.id.clone()).unwrap_or_default();
            let (jumped, backward) = match &v.last_src {
                None => (true, false),
                Some((c, l)) => (!(-1e-6..=0.5).contains(&(t - l)), *c == clip && t < *l && l - t < 0.5),
            };
            v.last_src = Some((clip, t));
            if share.contains(&i) {
                if v.share_bad && v.share_timeout_at.is_some() {
                    // もう一度使ってみる（`share_target` の retry）
                    (v.share_bad, v.share_timeout_at, v.share_wait) = (false, None, None);
                }
                v.shared = true;
                let (f, gpu_only, _) = lemonteavideo_render::tap::take(&v.media_id, t, fd);
                let key = v.key.clone().unwrap();
                let own = st.size;
                let img = f.and_then(|f| {
                    // 自分で読むときの大きさより小さい (プレビューが小さい) なら、自分で読む (タイルの絵を粗くしない)
                    if f.width as u64 * 10 < own.0 as u64 * 9 {
                        v.share_bad = true;
                        return None;
                    }
                    conv.convert(&f, own.0, own.1, key.matrix).ok()
                });
                if gpu_only {
                    v.share_bad = true;
                }
                match img {
                    Some(f) => {
                        v.share_wait = None;
                        v.share_got = true;
                        let img = lemonteavideo_ui::rgba_image(f.width as usize, f.height as usize, &f.data);
                        match &mut v.texture {
                            Some(tex) => tex.set(img, egui::TextureOptions::LINEAR),
                            None => v.texture = Some(ui.ctx().load_texture(format!("mc-{}", v.id), img, egui::TextureOptions::LINEAR)),
                        }
                        self.tile_updates += 1;
                        self.shared_updates += 1;
                    }
                    None => {
                        // 来ないまま待ちすぎたら (プレビューが止まった・別の経路で読んでいる)、自分で読む。待つのは 0.5 秒、
                        // プレビューの合成が遅いときはその 3 回分、最初のフレームの前はデコーダーを開く時間も見て 2 秒まで
                        // (16K の素材は、プレビューが最初の 1 枚を出すまでに 1 秒ほどかかる)
                        let w0 = *v.share_wait.get_or_insert_with(std::time::Instant::now);
                        let slow = std::time::Duration::from_secs_f64((doc.preview.last_ms() * 3.0 / 1000.0).min(5.0));
                        let first = if v.share_got { std::time::Duration::ZERO } else { std::time::Duration::from_secs(2) };
                        if w0.elapsed() > std::time::Duration::from_millis(500).max(slow).max(first) {
                            v.share_bad = true;
                            v.share_timeout_at = Some(std::time::Instant::now());
                        }
                    }
                }
                if !v.share_bad {
                    continue;
                }
            }
            if v.shared {
                // プレビューのフレームを使うのをやめた: 止めていた自分のデコーダーを今の位置へ
                (v.shared, v.share_wait) = (false, None);
                st.seek(t.max(0.0));
            } else if backward && playing && doc.speed > 0.0 {
                // 逆再生のクリップ: 毎回シークするとフレームが出来る前に捨ててしまうので、頼んだフレームが来てから次へ
                if v.back.is_none_or(|(_, at)| at.elapsed() > std::time::Duration::from_secs(2)) {
                    v.back = Some((t.max(0.0), std::time::Instant::now()));
                    st.seek(t.max(0.0));
                }
            } else if need_seek || jumped {
                v.back = None;
                st.seek(t.max(0.0));
            }
            let mut got = st.take_frame_for(v.back.map_or(t, |b| b.0), fd);
            if got.is_none() && playing && !backward && doc.speed > 0.0 {
                // 再生位置がフレームの境目に重なっていても、わずかな揺れで飛ばないように (`steady_frame` と同じ考え)
                got = st.take_frame_for(t + (lemonteavideo_playback::clock::STEADY * doc.speed).min(fd * 0.25), fd);
            }
            if let Some(f) = got {
                v.back = None;
                let img = lemonteavideo_ui::rgba_image(f.width as usize, f.height as usize, &f.data);
                match &mut v.texture {
                    Some(tex) => tex.set(img, egui::TextureOptions::LINEAR),
                    None => v.texture = Some(ui.ctx().load_texture(format!("mc-{}", v.id), img, egui::TextureOptions::LINEAR)),
                }
                self.tile_updates += 1;
            }
            if let Some(e) = &st.shared.0.lock().unwrap().error {
                v.error = Some(e.clone());
            }
        }

        // 再生位置のクリップの音声の扱い（どのアングルの音が鳴っているか）
        let audio_mode = doc.multicam_clip_at(pos).and_then(|(_, c)| match c.source {
            ClipSource::Sequence { audio_mode, .. } => Some(audio_mode),
            _ => None,
        });
        let has_in_out = doc.in_point.zip(doc.out_point).is_some_and(|(i, o)| o > i);
        let mut audio_set: Option<(lemonteavideo_core::MulticamAudioMode, bool)> = None;
        let mut clicked: Option<usize> = None;
        let mut offset_change: Option<(String, f64, bool)> = None;
        let mut resync_add: Option<String> = None;
        let mut resync_remove: Option<(String, Rational)> = None;
        let mut audio_change: Option<(String, lemonteavideo_core::AngleAudio)> = None;
        let mut track_change: Option<(String, bool)> = None;
        for (i, v) in self.angles.iter().enumerate() {
            let cell = Rect::from_min_size(pos2(grid.left() + (i % cols) as f32 * cw, grid.top() + (i / cols) as f32 * ch), vec2(cw, ch)).shrink(3.0);
            let w = cell.width().min(cell.height() * aspect);
            let img = Rect::from_center_size(cell.center(), vec2(w, w / aspect));
            painter.rect_filled(img, 0.0, Color32::from_gray(10));
            let off = mc.angle_offset(&mc_angles[i].id, Rational::from_seconds_f64(nest, 1_000_000)).as_f64();
            // このアングルに素材がない時刻（収録の前後・クリップの間の空白）は、収録の端のフレームを止めて出し、
            // 少し暗くして下に小さく「収録前」などの帯を重ねる (絵は見えるように控えめに)
            let gap = if v.audio_only { None } else { angle_tile_time(mc, &mc_angles[i].id, nest, fd).1 };
            if let Some(tex) = &v.texture {
                painter.image(tex.id(), img, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
            }
            if let Some(g) = gap {
                painter.rect_filled(img, 0.0, Color32::from_black_alpha(70));
                let galley = painter.layout_no_wrap(g.label().into(), FontId::proportional(12.0), Color32::from_gray(235));
                let band = Rect::from_min_max(pos2(img.left(), img.bottom() - galley.size().y - 6.0), img.right_bottom());
                painter.rect_filled(band, 0.0, Color32::from_black_alpha(140));
                painter.galley(pos2(band.center().x - galley.size().x * 0.5, band.top() + 3.0), galley, Color32::WHITE);
            }
            let active = active_angle.as_deref() == Some(v.id.as_str());
            // アングルの色（タイムラインのクリップと同じ）の枠。使用中のアングルは太い白の枠（アングルの色と重ならない）
            let active_col = Color32::WHITE;
            painter.rect_stroke(img, 0.0, Stroke::new(2.0, angle_color(i)), StrokeKind::Inside);
            if active {
                painter.rect_stroke(img.expand(3.0), 2.0, Stroke::new(4.0, active_col), StrokeKind::Outside);
            }
            let sounding = match &audio_mode {
                Some(lemonteavideo_core::MulticamAudioMode::Mixed) => mc_angles[i].audio.enabled,
                Some(lemonteavideo_core::MulticamAudioMode::FollowVideo) => active,
                Some(lemonteavideo_core::MulticamAudioMode::Angle(id)) => *id == v.id,
                _ => false,
            };
            // プロキシで表示しているタイルにだけ「(プロキシ)」を付ける (元素材のときは何も付けない。メインのプレビューの印と同じ方針)
            // 「(使用中の丸) 番号 名前 (鳴っている音声の音符) (プロキシ)」。丸と音符はアイコン
            let text_col = if active { Color32::BLACK } else { Color32::WHITE };
            let name_g = painter.layout_no_wrap(format!("{} {}", i + 1, v.name), FontId::proportional(13.0), text_col);
            // メインのプレビューの「プロキシ」の印と同じ青系 (白い地の使用中のアングルでは濃く)
            let proxy_col = if active { Color32::from_rgb(20, 80, 170) } else { Color32::from_rgb(130, 185, 255) };
            let proxy_g = v.using_proxy.then(|| painter.layout_no_wrap(tr!(" (プロキシ)").into(), FontId::proportional(13.0), proxy_col));
            let icon_w = 15.0;
            let w = if active { icon_w } else { 0.0 } + name_g.size().x + if sounding { icon_w + 2.0 } else { 0.0 } + proxy_g.as_ref().map_or(0.0, |g| g.size().x);
            let lr = Rect::from_min_size(img.left_top() + vec2(4.0, 4.0), vec2(w + 8.0, name_g.size().y + 4.0));
            painter.rect_filled(lr, 3.0, if active { active_col } else { Color32::from_black_alpha(150) });
            let cy = lr.center().y;
            let mut x = lr.left() + 4.0;
            if active {
                icons::paint_at(&painter, pos2(x + icon_w / 2.0 - 1.0, cy), 10.0, Icon::Dot, text_col);
                x += icon_w;
            }
            let name_w = name_g.size().x;
            painter.galley(pos2(x, lr.top() + 2.0), name_g, text_col);
            x += name_w;
            if sounding {
                icons::paint_at(&painter, pos2(x + 2.0 + icon_w / 2.0, cy), 12.0, Icon::Audio, text_col);
                x += icon_w + 2.0;
            }
            if let Some(g) = proxy_g {
                painter.galley(pos2(x, lr.top() + 2.0), g, proxy_col);
            }
            if let Some(e) = &v.error {
                painter.text(img.center(), egui::Align2::CENTER_CENTER, e, FontId::proportional(12.0), Color32::RED);
            }
            if v.audio_only {
                let g = painter.layout_no_wrap(tr!("音声だけのアングル").into(), FontId::proportional(15.0), Color32::from_gray(170));
                let x0 = img.center().x - (g.size().x + 20.0) / 2.0;
                icons::paint_at(&painter, pos2(x0 + 8.0, img.center().y), 15.0, Icon::Audio, Color32::from_gray(170));
                painter.galley(pos2(x0 + 20.0, img.center().y - g.size().y / 2.0), g, Color32::from_gray(170));
            }
            let resp = ui.interact(img, egui::Id::unique(("mc-tile", &v.id)), egui::Sense::click());
            if resp.clicked() {
                if v.audio_only {
                    // 音声だけのアングルは映像に使えないので、クリックで音声をこのアングルにする
                    audio_set = Some((lemonteavideo_core::MulticamAudioMode::Angle(v.id.clone()), false));
                } else {
                    clicked = Some(i);
                }
            }
            let hover = if v.audio_only {
                tr!("クリック: ここから先の音声をこのアングルだけに / 右クリック: 音声・同期位置\n名前の後ろの音符 = 今鳴っている音声")
            } else {
                if doc.playing {
                    tr!("クリック: ここから先をこのアングルに / 右クリック: 音声・同期位置\n名前の後ろの音符 = 今鳴っている音声")
                } else {
                    tr!("クリック: 再生位置のクリップ全体をこのアングルに (再生中は、ここから先) / 右クリック: 音声・同期位置\n名前の後ろの音符 = 今鳴っている音声")
                }
            };
            resp.on_hover_text(hover).context_menu(|ui| {
                ui.label(egui::RichText::new(tr!("音声")).strong());
                let key = if i < 9 { format!("  Shift+{}", i + 1) } else { String::new() };
                if ui.button(tf!("このアングルの音声だけ使う (ここから){key}")).on_hover_text(tr!("映像のアングルとは別に、再生位置から次に音声を切り替えた所までの音声をこのアングルにする")).clicked() {
                    audio_set = Some((lemonteavideo_core::MulticamAudioMode::Angle(v.id.clone()), false));
                    ui.close();
                }
                if ui
                    .add_enabled(has_in_out, egui::Button::new(tr!("このアングルの音声だけ使う (イン〜アウト)")))
                    .on_hover_text(tr!("イン点 (I) とアウト点 (O) の間だけ。「この曲だけ別のカメラの音声」に"))
                    .on_disabled_hover_text(tr!("イン点 (I) とアウト点 (O) を設定すると使えます"))
                    .clicked()
                {
                    audio_set = Some((lemonteavideo_core::MulticamAudioMode::Angle(v.id.clone()), true));
                    ui.close();
                }
                if ui.button(tr!("音声をミックスに戻す (ここから)  Shift+0")).clicked() {
                    audio_set = Some((lemonteavideo_core::MulticamAudioMode::Mixed, false));
                    ui.close();
                }
                ui.separator();
                ui.label(egui::RichText::new(tf!("{} の同期位置", v.name)).strong());
                let nest_r = Rational::from_seconds_f64(nest, 1_000_000);
                let seg = mc.angle_cut_at(&mc_angles[i].id, nest_r);
                ui.label(tf!("オフセット: {off:.3} 秒{}", seg.map(|s| tf!("  ({} から先)", crate::timeline_ui::fmt_tc(s.as_f64(), doc.fps().as_f64()))).unwrap_or_default()));
                ui.label(egui::RichText::new(tr!("+ でこのアングルが後ろへずれる (遅れて映る)")).small().weak());
                ui.horizontal(|ui| {
                    for (label, d) in [(tr!("-1 秒"), -1.0), ("-0.1", -0.1), ("-1F", -fd), ("+1F", fd), ("+0.1", 0.1), (tr!("+1 秒"), 1.0)] {
                        if ui.button(label).clicked() {
                            offset_change = Some((v.id.clone(), off + d, false));
                        }
                    }
                });
                let mut x = off;
                ui.horizontal(|ui| {
                    ui.label(tr!("直接入力:"));
                    let r = ui.add(egui::DragValue::new(&mut x).speed(fd).suffix(tr!(" 秒")).max_decimals(3));
                    if r.changed() {
                        offset_change = Some((v.id.clone(), x, r.dragged()));
                    } else if r.drag_stopped() {
                        doc.editor.end_merge();
                    }
                });
                if ui
                    .button(tr!("ここから先の同期位置を分ける"))
                    .on_hover_text(tr!("途中から大きくずれたアングル用。再生位置から先だけ別の同期位置にして、上のボタンで合わせ直す
(マルチカメラの「同期と音声の調整」でも同じことができます)"))
                    .clicked()
                {
                    resync_add = Some(v.id.clone());
                    ui.close();
                }
                if let Some(at) = seg {
                    if ui.button(tr!("この途中からの同期位置を消す")).on_hover_text(tr!("前の同期位置に戻す")).clicked() {
                        resync_remove = Some((v.id.clone(), at));
                        ui.close();
                    }
                }
                // 音声が複数ある素材は、音声トラックごとにミックスに入れるかを選べる
                let atracks: Vec<(String, bool)> = doc.editor.project.sequence(&mc_id).map(|s| s.angle_audio_tracks(&v.id).map(|t| (t.id.clone(), t.muted)).collect()).unwrap_or_default();
                // 前に作ったマルチカメラ（音声トラックが 1 本）は、使う音声を選べる
                let streams: Vec<u32> = doc.editor.project.media(&v.media_id).and_then(|m| m.info.as_ref()).map(|i| i.audio.iter().map(|a| a.stream_index).collect()).unwrap_or_default();
                if atracks.len() > 1 {
                    ui.separator();
                    ui.label(egui::RichText::new(tr!("このアングルの音声 (ミックスに含める)")).strong());
                    for (k, (tid, muted)) in atracks.iter().enumerate() {
                        let mut on = !muted;
                        if ui.checkbox(&mut on, tf!("音声 {}", k + 1)).on_hover_text(tr!("映像に合わせる・1 つのアングルの音声でも、オンにした音声だけ鳴る (全部オフなら全部鳴る)")).changed() {
                            track_change = Some((tid.clone(), !on));
                        }
                    }
                } else if streams.len() > 1 {
                    ui.separator();
                    ui.label(egui::RichText::new(tr!("このアングルの音声")).strong());
                    let cur = mc_angles[i].audio.stream_index;
                    for (k, si) in streams.iter().enumerate() {
                        let selected = cur == Some(*si) || (cur.is_none() && k == 0);
                        if ui.selectable_label(selected, tf!("音声 {}", k + 1)).clicked() {
                            let mut a = mc_angles[i].audio.clone();
                            a.stream_index = Some(*si);
                            audio_change = Some((v.id.clone(), a));
                        }
                    }
                }
            });
        }
        if let Some(i) = clicked {
            *msg = Some(doc.switch_angle(i).unwrap_or_else(|e| e));
        }
        if let Some((mode, in_out)) = audio_set {
            *msg = Some(doc.set_multicam_audio(mode, in_out).unwrap_or_else(|e| e));
        }
        if let Some((track_id, muted)) = track_change {
            if let Err(e) = doc.apply(Command::SetTrack { timeline_id: mc_id.clone(), track_id, name: None, muted: Some(muted), gain_db: None }) {
                *msg = Some(e);
            }
        }
        if let Some((angle_id, audio)) = audio_change {
            if let Err(e) = doc.apply(Command::SetAngleAudio { timeline_id: mc_id.clone(), angle_id, audio }) {
                *msg = Some(e);
            }
        }
        if let Some(angle_id) = resync_add {
            *msg = Some(match add_resync(doc, &mc_id, &angle_id) {
                Ok(s) => s,
                Err(e) => e,
            });
        }
        if let Some((angle_id, at)) = resync_remove {
            if let Some(c) = crate::state::join_cmd(&mc, &angle_id, at) {
                if let Err(e) = doc.apply(c) {
                    *msg = Some(e);
                }
            }
            self.last = None;
        }
        if let Some((angle_id, off, dragging)) = offset_change {
            let nest_r = Rational::from_seconds_f64(nest, 1_000_000);
            // ボタンは押すたびに 1 回の「元に戻す」、ドラッグは 1 回分にまとめる
            let cmd = crate::state::offset_cmd(&mc, &angle_id, nest_r, off);
            let r = if dragging { doc.apply_merged(cmd, &format!("offset:{angle_id}")) } else { doc.apply(cmd) };
            if let Err(e) = r {
                *msg = Some(e);
            }
            self.last = None; // 位置が変わったので読み直す
        }
    }
}

/// 再生位置から先の同期位置を分ける（最初は今の同期位置のまま。そのあと合わせ直す）
pub fn add_resync(doc: &mut Doc, mc_id: &str, angle_id: &str) -> Result<String, String> {
    let (cur_mc, at) = doc.nest_at_playhead().ok_or(tr!("再生位置にマルチカメラのクリップがありません"))?;
    if cur_mc != mc_id {
        return Err(tr!("再生位置のマルチカメラが違います").into());
    }
    let mc = doc.editor.project.sequence(mc_id).cloned().ok_or(tr!("マルチカメラがありません"))?;
    let name = mc.angle(angle_id).map(|a| a.name).ok_or(tr!("アングルがありません"))?;
    let cmd = crate::state::split_angle_cmd(&mc, angle_id, at).ok_or(tr!("この位置にはアングルのクリップがないか、既にクリップの切れ目です"))?;
    doc.apply_batch(cmd)?;
    Ok(tf!("{name}: {} から先の同期位置を分けました。この位置で合わせ直してください", crate::timeline_ui::fmt_tc(at.as_f64(), doc.fps().as_f64())))
}

#[cfg(test)]
mod tests {
    use super::{AngleGap, angle_tile_time};
    use lemonteavideo_core::command::{Command, Editor};
    use lemonteavideo_core::*;

    fn r(n: i64) -> Rational {
        Rational::integer(n)
    }

    #[test]
    fn gaps_show_edge_frames() {
        let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
        let s = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: None }).unwrap().created[0].clone();
        let v = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Video, name: "cam".into() }).unwrap().created[0].clone();
        let info = MediaInfo { video_tracks: Vec::new(),
            duration: r(100),
            video: Some(VideoInfo { stream_index: 0, audio_streams: Vec::new(), codec: "hevc".into(), width: 640, height: 360, frame_rate: r(10), pix_fmt: "yuv420p".into(), vfr_suspected: false, alpha: None, still: false, color_space: None , scan: None, sample_aspect: None, hdr: None }),
            audio: vec![],
        };
        let m = ed.apply(Command::AddMedia { path: "x.mov".into(), info: Some(info), proxy: None, fingerprint: None }).unwrap().created[0].clone();
        // 10〜20 秒に素材の 5〜15 秒、30〜40 秒に素材の 50〜60 秒
        for (start, src_in) in [(10, 5), (30, 50)] {
            let src = ClipSource::Media { media_id: m.clone(), stream_index: None };
            ed.apply(Command::AddClip { timeline_id: s.clone(), track_id: v.clone(), source: src, start: r(start), source_in: r(src_in), duration: r(10), link: None }).unwrap();
        }
        let seq = ed.project.sequence(&s).unwrap();
        let fd = 0.1;
        let at = |t: f64| angle_tile_time(seq, &v, t, fd);
        let near = |(a, g): (f64, Option<AngleGap>), b: f64, gb: Option<AngleGap>| assert!((a - b).abs() < 1e-6 && g == gb, "{a} {g:?} / {b} {gb:?}");
        near(at(3.0), 5.0, Some(AngleGap::Before)); // 収録前: 最初のフレーム
        near(at(12.0), 7.0, None);
        near(at(25.0), 14.9, Some(AngleGap::Between)); // 合間: 直前のクリップの最後のフレーム
        near(at(31.0), 51.0, None);
        near(at(45.0), 59.9, Some(AngleGap::After)); // 収録後: 最後のフレーム
    }
}
