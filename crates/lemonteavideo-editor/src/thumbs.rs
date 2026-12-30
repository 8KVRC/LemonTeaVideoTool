//! タイムラインの映像クリップのサムネイル（素材のフレームの縮小画像）。
//!
//! 描くときに見えている所のフレームだけを頼み、裏のスレッドで作る（UI は止めない）。
//! 作ったものはメモリー（テクスチャ。古く使ったものから捨てる）と、ディスク（`%LOCALAPPDATA%\lemonteavideo\thumbs`。
//! 素材のファイルごとに 1 つのファイルへ PNG を足していく）に覚える。プロキシがあればプロキシから作る。
//! 波形のキャッシュ（`peaks`）のフォルダには触らない。

use eframe::egui::{self, Color32, Rect, Stroke, pos2, vec2};
use lemonteavideo_core::{ClipSource, Project, Track, TrackKind};
use lemonteavideo_media::video::Matrix;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};

/// 作る大きさ（この中に収まるよう縮小する。タイムラインの行の高さより大きめ）
pub const THUMB_W: u32 = 160;
pub const THUMB_H: u32 = 90;
/// 裏で作るスレッドの数
const WORKERS: usize = 2;
/// メモリーに覚えておく数（1 つ 160x90 の RGBA で約 56KB、全部で約 67MB）
const MEM_MAX: usize = 1200;
/// ディスクのキャッシュの合計の上限。超えたら古いファイル（素材ごと）から消して `DISK_KEEP` まで減らす
const DISK_MAX: u64 = 2 << 30;
const DISK_KEEP: u64 = 1536 << 20;
/// 素材 1 つのファイルの上限（超えたらその素材はもう足さない。メモリーには覚える）
const PACK_MAX: u64 = 256 << 20;
const MAGIC: &[u8; 8] = b"LTVTHMB1";
/// 同じ素材の続きを読むとき、シークせずに読み進める間隔の上限（秒）
const READ_AHEAD: f64 = 2.0;

/// (素材のファイル, 時刻 (ミリ秒))
type Key = (PathBuf, i64);

struct Img {
    w: u32,
    h: u32,
    rgba: Vec<u8>,
}

#[derive(Default)]
struct Queue {
    /// 作るのを待っているもの（UI が毎フレーム、見えている所のものに置き換える）
    wait: Vec<Key>,
    /// 作っている最中
    busy: HashSet<Key>,
    /// 出来たもの（UI が次のフレームで受け取ってテクスチャにする）。None は作れなかった
    done: Vec<(Key, Option<Img>)>,
    /// タイルの素材（16K・32K など）と分かったファイル。`tiled_busy`（どれかのスレッドがタイルの素材を作っている）間は取らない
    tiled: HashSet<PathBuf>,
    tiled_busy: bool,
    quit: bool,
}

type Shared = Arc<(Mutex<Queue>, Condvar)>;

enum Slot {
    /// テクスチャと、最後に使ったフレームの番号
    Ready(egui::TextureHandle, u64),
    /// 作れなかった（そのときの `file_check::changes`。ドライブが戻るなど、変わったら作り直す）
    Failed(u64),
}

pub struct Thumbs {
    shared: Shared,
    started: bool,
    mem: HashMap<PathBuf, BTreeMap<i64, Slot>>,
    count: usize,
    frame: u64,
    wanted: Vec<Key>,
    wanted_set: HashSet<Key>,
    /// ディスクのキャッシュの場所（None なら使わない）
    disk: Option<PathBuf>,
    /// ディスクのキャッシュの目次（作るスレッドと共有。キャッシュを消すときに捨てる）
    disk_index: Arc<Mutex<Disk>>,
    /// 前のフレームで描いたサムネイルの数（その時刻のもの / 近くの時刻で代わりに描いたもの）と、まだ出来ていない数（自己テスト用）
    pub drawn: u32,
    pub stand_in: u32,
    pub missing: usize,
    drawn_now: (u32, u32),
    /// YUV → RGB の行列（今のタイムラインの色空間。メインのプレビューと同じ色にする。A94）。BT.709 以外はファイルの名前に印を付けて別のサムネイルにする
    pub matrix: Matrix,
}

impl Default for Thumbs {
    fn default() -> Self {
        Self::new(std::env::var_os("LOCALAPPDATA").map(PathBuf::from).map(|d| d.join("lemonteavideo").join("thumbs")))
    }
}

impl Drop for Thumbs {
    fn drop(&mut self) {
        self.shared.0.lock().unwrap().quit = true;
        self.shared.1.notify_all();
    }
}

impl Thumbs {
    pub fn new(disk: Option<PathBuf>) -> Self {
        Thumbs {
            shared: Arc::new((Mutex::new(Queue::default()), Condvar::new())),
            started: false,
            mem: HashMap::new(),
            count: 0,
            frame: 0,
            wanted: Vec::new(),
            wanted_set: HashSet::new(),
            disk,
            disk_index: Arc::new(Mutex::new(Disk::default())),
            drawn: 0,
            stand_in: 0,
            missing: 0,
            drawn_now: (0, 0),
            matrix: Matrix::Bt709,
        }
    }

    /// ディスクのキャッシュを消す間、作るスレッドに読み書きさせず、終わったら目次を捨てる (消したファイルの位置を使わないように)。
    /// メモリーにあるサムネイルはそのまま使う
    pub fn while_clearing_disk<R>(&self, f: impl FnOnce() -> R) -> R {
        let mut d = self.disk_index.lock().unwrap();
        let r = f();
        d.packs.clear();
        r
    }

    /// 描く前に 1 回: 出来たものを受け取ってテクスチャにする
    pub fn begin(&mut self, ctx: &egui::Context) {
        self.frame += 1;
        self.wanted.clear();
        self.wanted_set.clear();
        self.drawn_now = (0, 0);
        let done = std::mem::take(&mut self.shared.0.lock().unwrap().done);
        for ((path, ms), img) in done {
            let slot = match img {
                Some(img) => {
                    let tex = ctx.load_texture(format!("tl-thumb-{}-{ms}", path.display()), egui::ColorImage::from_rgba_unmultiplied([img.w as usize, img.h as usize], &img.rgba), egui::TextureOptions::LINEAR);
                    Slot::Ready(tex, self.frame)
                }
                None => Slot::Failed(crate::file_check::changes()),
            };
            if self.mem.entry(path).or_default().insert(ms, slot).is_none() {
                self.count += 1;
            }
        }
    }

    /// その時刻のサムネイル。まだなら頼んで None（`end` で裏のスレッドへ渡す）。作れなかったものも None
    fn get(&mut self, path: &Path, ms: i64) -> Option<egui::TextureHandle> {
        match self.mem.get_mut(path).and_then(|m| m.get_mut(&ms)) {
            Some(Slot::Ready(t, used)) => {
                *used = self.frame;
                return Some(t.clone());
            }
            Some(Slot::Failed(at)) if *at == crate::file_check::changes() => return None,
            _ => {}
        }
        let key = (path.to_path_buf(), ms);
        if self.wanted_set.insert(key.clone()) {
            self.wanted.push(key);
        }
        None
    }

    /// まだ出来ていない間の代わり: 同じ素材の、いちばん近い時刻の出来ているもの
    fn nearest(&mut self, path: &Path, ms: i64) -> Option<egui::TextureHandle> {
        let m = self.mem.get_mut(path)?;
        let after = m.range(ms..).find(|(_, s)| matches!(s, Slot::Ready(..))).map(|(k, _)| *k);
        let before = m.range(..ms).rev().find(|(_, s)| matches!(s, Slot::Ready(..))).map(|(k, _)| *k);
        let k = match (before, after) {
            (Some(b), Some(a)) => {
                if ms - b <= a - ms {
                    b
                } else {
                    a
                }
            }
            (b, a) => b.or(a)?,
        };
        match m.get_mut(&k) {
            Some(Slot::Ready(t, used)) => {
                *used = self.frame;
                Some(t.clone())
            }
            _ => None,
        }
    }

    /// 描いたあとに 1 回: このフレームで頼んだもの（見えている所）だけを待ちの列にする（見えなくなったものは作らない）
    pub fn end(&mut self, ctx: &egui::Context) {
        self.drawn = self.drawn_now.0;
        self.stand_in = self.drawn_now.1;
        self.missing = self.wanted.len();
        {
            let mut q = self.shared.0.lock().unwrap();
            let busy = std::mem::take(&mut q.busy);
            q.wait = self.wanted.iter().filter(|k| !busy.contains(*k)).cloned().collect();
            q.busy = busy;
        }
        if !self.wanted.is_empty() {
            if !self.started {
                self.started = true;
                if let Some(d) = &self.disk {
                    let d = d.clone();
                    std::thread::spawn(move || prune(&d, DISK_MAX, DISK_KEEP));
                }
                let disk = self.disk_index.clone();
                for _ in 0..WORKERS {
                    let (shared, ctx, dir, disk) = (self.shared.clone(), ctx.clone(), self.disk.clone(), disk.clone());
                    std::thread::spawn(move || worker(shared, ctx, dir, disk));
                }
            }
            self.shared.1.notify_all();
        }
        // 古く使ったものから捨てる（作れなかった印は小さいので残す）
        if self.count > MEM_MAX + 100 {
            let mut used: Vec<u64> = self.mem.values().flat_map(|m| m.values()).filter_map(|s| if let Slot::Ready(_, u) = s { Some(*u) } else { None }).collect();
            if used.len() > MEM_MAX {
                used.sort_unstable();
                let cut = used[used.len() - MEM_MAX];
                for m in self.mem.values_mut() {
                    m.retain(|_, s| !matches!(s, Slot::Ready(_, u) if *u < cut));
                }
                self.mem.retain(|_, m| !m.is_empty());
                self.count = self.mem.values().map(|m| m.len()).sum();
            }
        }
    }

    /// 映像のクリップの帯 `band` にサムネイルを並べて描く（クリップの頭から、行の高さに合わせた大きさで隙間なく）。
    /// `head_x` はクリップの頭の画面の x、`head_t` はそこでの元（素材・グループ）の時刻、`pps` は 1 秒の画素数。
    /// `dir` は素材の時刻の進む向き (逆再生のクリップは -1)。
    /// 描くのは `vis`（画面に見えている範囲）と重なる所だけ。描いた数を返す
    #[allow(clippy::too_many_arguments)]
    pub fn paint_clip(&mut self, painter: &egui::Painter, p: &Project, source: &ClipSource, band: Rect, vis: Rect, head_x: f32, head_t: f64, pps: f64, dir: f64) -> u32 {
        let th = band.height();
        if th < 8.0 || pps <= 0.0 {
            return 0;
        }
        // クリップの頭に素材がなくても (マルチカメラのアングルが収録範囲の外から始まるなど)、素材のある所には描く
        let first = resolve(p, source, head_t.max(0.0), 0);
        let aspect = first.as_ref().and_then(|f| media_aspect(p, &f.0)).or_else(|| source_aspect(p, source)).unwrap_or(16.0 / 9.0);
        let tw = (th * aspect).clamp(th * 0.5, th * 3.0);
        let tile_dur = tw as f64 / pps;
        // 時刻をそろえる幅: 1 枚の長さ以下の最大の 2 の累乗（拡大を変えても、同じ時刻のものを使い回せるように）
        let g = 2f64.powf(tile_dur.log2().floor()).max(1.0 / 1024.0);
        let painter = painter.with_clip_rect(band.intersect(vis).intersect(painter.clip_rect()));
        let (x_min, x_max) = (vis.left().max(band.left()), vis.right().min(band.right()));
        let k0 = (((x_min - head_x) / tw).floor() as i64).max(0);
        let mut n = 0;
        let mut k = k0;
        loop {
            let x = head_x + k as f32 * tw;
            if x >= x_max || k - k0 > 400 {
                break;
            }
            let ts = if k == 0 { head_t } else { ((head_t + dir * k as f64 * tile_dur) / g).round() * g };
            if let Some((media_id, mt)) = if k == 0 { first.clone() } else { resolve(p, source, ts.max(0.0), 0) } {
                if let Some(path) = source_path(p, &media_id).map(|x| with_matrix(x, self.matrix)) {
                    let ms = (mt * 1000.0).round() as i64;
                    let tile = Rect::from_min_size(pos2(x, band.top()), vec2(tw, th));
                    let tex = match self.get(&path, ms) {
                        Some(t) => {
                            self.drawn_now.0 += 1;
                            Some(t)
                        }
                        None => {
                            let t = self.nearest(&path, ms);
                            self.drawn_now.1 += t.is_some() as u32;
                            t
                        }
                    };
                    if let Some(tex) = tex {
                        let [w, h] = tex.resolution();
                        painter.image(tex.id(), tile, cover_uv(w as f32 / h.max(1) as f32, tw / th), Color32::WHITE);
                        n += 1;
                    }
                    // 1 枚ごとの区切り
                    if k > 0 {
                        painter.line_segment([pos2(x, band.top()), pos2(x, band.bottom())], Stroke::new(1.0, Color32::from_black_alpha(110)));
                    }
                }
            }
            k += 1;
        }
        n
    }
}

/// 縦横比 `img` の画像で、縦横比 `tile` の枠を埋める（はみ出す所は中央で切る）ときの画像の範囲
fn cover_uv(img: f32, tile: f32) -> Rect {
    if img > tile {
        let w = tile / img;
        Rect::from_min_max(pos2(0.5 - w / 2.0, 0.0), pos2(0.5 + w / 2.0, 1.0))
    } else {
        let h = img / tile;
        Rect::from_min_max(pos2(0.0, 0.5 - h / 2.0), pos2(1.0, 0.5 + h / 2.0))
    }
}

/// クリップの元 `src` の時刻 `t`（秒）に見える映像の (素材 ID, 素材の時刻)。
/// グループは上のトラックから（非表示のトラックと、文字など素材でないものは飛ばす）、マルチカメラはそのアングルの映像
pub fn resolve(p: &Project, src: &ClipSource, t: f64, depth: u32) -> Option<(String, f64)> {
    match src {
        // 映像が何本もあるファイルの別の映像トラックは、その番号を付けた鍵（`video_key`）
        ClipSource::Media { media_id, stream_index } => {
            let v = p.media(media_id)?.info.as_ref()?.video.as_ref()?;
            Some((lemonteavideo_core::video_key(p, media_id, *stream_index), if v.still { 0.0 } else { t.max(0.0) }))
        }
        ClipSource::Sequence { timeline_id, angle_id, .. } => {
            if depth > 8 {
                return None;
            }
            let s = p.sequence(timeline_id)?;
            let in_track = |tr: &Track| {
                let c = tr.clips.iter().find(|c| !c.disabled && c.start.as_f64() <= t + 1e-9 && t < c.end().as_f64() - 1e-9)?;
                resolve(p, &c.source, c.media_time_f64(t, s.settings.frame_secs()), depth + 1)
            };
            // アングルを選んでいれば、シーケンスの種類によらずそのトラック (合成の clip_layer と同じ。マルチカメラとして使うグループも。A82)
            match angle_id {
                Some(a) => s.track(a).and_then(in_track),
                None => s.tracks.iter().rev().filter(|tr| tr.kind == TrackKind::Video && !tr.muted).find_map(in_track),
            }
        }
        ClipSource::Text { .. } | ClipSource::Animation { .. } => None,
    }
}

/// クリップの元の縦横比 (頭に素材がないとき): グループ・マルチカメラは、アングルのトラック (なければ映像のトラック) の最初の素材、なければその解像度
fn source_aspect(p: &Project, src: &ClipSource) -> Option<f32> {
    match src {
        ClipSource::Media { media_id, stream_index } => media_aspect(p, &lemonteavideo_core::video_key(p, media_id, *stream_index)),
        ClipSource::Sequence { timeline_id, angle_id, .. } => {
            let s = p.sequence(timeline_id)?;
            let media = |tr: &Track| tr.clips.iter().find_map(|c| if let ClipSource::Media { media_id, .. } = &c.source { media_aspect(p, media_id) } else { None });
            angle_id
                .as_deref()
                .and_then(|a| s.track(a))
                .and_then(media)
                .or_else(|| s.tracks.iter().rev().filter(|t| t.kind == TrackKind::Video && !t.muted).find_map(media))
                .or_else(|| (s.settings.width > 0 && s.settings.height > 0).then(|| s.settings.width as f32 / s.settings.height as f32))
        }
        ClipSource::Animation { animation_id, .. } => p.animation(animation_id).filter(|a| a.height > 0).map(|a| a.width as f32 / a.height as f32),
        ClipSource::Text { .. } => None,
    }
}

/// 素材の縦横比（映像の処理のあと）。`key` は素材の映像トラックの鍵（`video_key`）
fn media_aspect(p: &Project, key: &str) -> Option<f32> {
    let (media_id, stream) = lemonteavideo_core::split_video_key(key);
    let v = p.media(media_id)?.stream_out(stream)?;
    (v.width > 0 && v.height > 0).then(|| v.width as f32 / v.height as f32)
}

/// サムネイルを作るファイル: プロキシがあればプロキシ（軽い。今の映像の処理で作ったものだけ）、なければ元素材。
/// 映像の処理（インターレース解除・クロップなど）をしている素材は、処理の印を名前の後ろに付けて（`FX_TAG`）、
/// 処理ごとに別のサムネイルにする（開くときは印を外す。`strip_fx`）
/// 透過付きの素材は、プロキシに透明の情報がなければ（透明な所が黒になる）元素材から作り、名前の後ろに印（`ALPHA_TAG`）を付ける
/// `media_id` は素材の映像トラックの鍵（`video_key`）でもよい。別の映像トラックはプロキシにないので元素材の名前の後ろに
/// 映像トラックの印（`STREAM_TAG`）を付ける（開くときにその映像トラックを開く）
pub fn source_path(p: &Project, media_id: &str) -> Option<PathBuf> {
    if let (id, Some(s)) = lemonteavideo_core::split_video_key(media_id) {
        let m = p.media(id)?;
        let al = if m.stream_out(Some(s)).is_some_and(|v| v.alpha.is_some()) { ALPHA_TAG } else { "" };
        return crate::file_check::exists(&m.path).then(|| PathBuf::from(format!("{}{STREAM_TAG}{s}{al}", m.path)));
    }
    let m = p.media(media_id)?;
    let tag = |path: &str| match m.fx_signature() {
        Some(s) => PathBuf::from(format!("{path}{FX_TAG}{:016x}", s.bytes().fold(0xcbf29ce484222325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100000001b3)))),
        None => PathBuf::from(path),
    };
    let orig = crate::file_check::exists(&m.path);
    let px = m.proxy.as_ref().filter(|px| m.proxy_ready(|p| crate::file_check::exists(p)) || (m.proxy_matches_fx() && !orig && crate::file_check::exists(&px.path))).map(|px| &px.path);
    if m.has_alpha() && (px.is_some() || orig) {
        return Some(PathBuf::from(format!("{}{ALPHA_TAG}", tag(px.unwrap_or(&m.path)).to_string_lossy())));
    }
    if let Some(px) = px {
        return Some(tag(px));
    }
    orig.then(|| tag(&m.path))
}

/// 映像の処理の印（`source_path`）
const FX_TAG: &str = "#fx";

/// 別の映像トラックの印（`source_path`）
const STREAM_TAG: &str = "#vs";

/// 透過付きの素材の印（`source_path`）。前の版が透明を捨てて覚えたサムネイルを使わず、作り直すため
const ALPHA_TAG: &str = "#al";

/// 色の行列の印（BT.709 以外のとき。`with_matrix`）
const MATRIX_TAG: &str = "#mx";

/// サムネイルのファイルの名前に、色の行列の印を付ける（BT.709 はそのまま）
fn with_matrix(path: PathBuf, m: Matrix) -> PathBuf {
    match m {
        Matrix::Bt709 => path,
        Matrix::Bt601 => PathBuf::from(format!("{}{MATRIX_TAG}601", path.to_string_lossy())),
        Matrix::Bt2020 => PathBuf::from(format!("{}{MATRIX_TAG}2020", path.to_string_lossy())),
    }
}

/// 色の行列と透過の印を外したファイルと、その行列
fn split_matrix(path: &Path) -> (PathBuf, Matrix) {
    let s = path.to_string_lossy();
    let (a, m) = match s.rsplit_once(MATRIX_TAG) {
        Some((a, "601")) => (a, Matrix::Bt601),
        Some((a, "2020")) => (a, Matrix::Bt2020),
        _ => (&*s, Matrix::Bt709),
    };
    match a.strip_suffix(ALPHA_TAG) {
        Some(a) => (PathBuf::from(a), m),
        // 印のないものは、元の名前のまま（文字にできない名前も壊さない）
        None if a.len() == s.len() => (path.to_path_buf(), m),
        None => (PathBuf::from(a), m),
    }
}

/// 印を外した、開くファイル
fn strip_fx(path: &Path) -> PathBuf {
    let path = &split_matrix(path).0;
    let s = path.to_string_lossy();
    match s.rsplit_once(FX_TAG) {
        Some((a, h)) if h.len() == 16 && h.bytes().all(|b| b.is_ascii_hexdigit()) => PathBuf::from(a),
        _ => path.to_path_buf(),
    }
}

/// サムネイルのファイルを開く（別の映像トラックの印があればその映像トラック、処理の印は外す）
fn open_thumb(path: &Path) -> Option<lemonteavideo_media::video::VideoDecoder> {
    use lemonteavideo_media::video::{OutFormat, VideoDecoder};
    let (path, matrix) = split_matrix(path);
    let s = path.to_string_lossy();
    let mut v = if let Some((a, n)) = s.rsplit_once(STREAM_TAG).and_then(|(a, n)| Some((a, n.parse::<u32>().ok()?))) {
        VideoDecoder::open_stream(Path::new(a), Some(n), THUMB_W, THUMB_H, OutFormat::Rgba, false, false).ok()?
    } else {
        VideoDecoder::open(&strip_fx(&path), THUMB_W, THUMB_H).ok()?
    };
    v.set_matrix(matrix);
    Some(v)
}

/// サムネイルのファイルがタイルの素材（16K・32K など）なら、開くファイル（別の映像トラックを選んだものは 1 本として読むので違う）
fn tiled_file(path: &Path) -> Option<PathBuf> {
    let (p, _) = split_matrix(path);
    if p.to_string_lossy().contains(STREAM_TAG) {
        return None;
    }
    let file = strip_fx(&p);
    lemonteavideo_media::tiles::will_tile(&file, None).then_some(file)
}

/// タイルの素材のサムネイルを 1 度に作る数の上限（タイルを開き直す回数を減らすため、まとめて作る）
const TILED_BATCH: usize = 12;

/// 開いたままの読み込み口（同じ素材の少し先を頼まれたら、シークせずに読み進める）
struct Dec {
    path: PathBuf,
    v: lemonteavideo_media::video::VideoDecoder,
    /// 最後に読んだフレームの時刻と画像
    last: Option<(f64, Arc<Img>)>,
}

fn worker(shared: Shared, ctx: egui::Context, dir: Option<PathBuf>, disk: Arc<Mutex<Disk>>) {
    // サムネイルは裏の仕事（プレビューと別のコアに。載せ分けをするときだけ。ここで開くデコーダーのスレッドも同じ集合に載る）
    lemonteavideo_media::cpu::place_thread(lemonteavideo_media::cpu::Work::Background);
    let mut dec: Option<Dec> = None;
    loop {
        let key = {
            let (m, cv) = &*shared;
            let mut q = m.lock().unwrap();
            loop {
                if q.quit {
                    return;
                }
                if q.wait.iter().any(|k| !q.tiled_busy || !q.tiled.contains(&k.0)) {
                    break;
                }
                q = cv.wait(q).unwrap();
            }
            // 開いている素材の少し先があればそれ（シークしないで済む）、なければ列の頭
            let i = dec
                .as_ref()
                .and_then(|d| {
                    let last = d.last.as_ref().map(|l| l.0).unwrap_or(f64::MAX);
                    q.wait.iter().position(|k| k.0 == d.path && k.1 as f64 / 1000.0 >= last - 1e-3 && k.1 as f64 / 1000.0 - last < READ_AHEAD)
                })
                .or_else(|| q.wait.iter().position(|k| !q.tiled_busy || !q.tiled.contains(&k.0)))
                .unwrap_or(0);
            let k = q.wait.remove(i);
            q.busy.insert(k.clone());
            k
        };
        if let Some(file) = tiled_file(&key.0) {
            dec = None;
            tiled_job(&shared, &file, key, dir.as_deref(), &disk);
            ctx.request_repaint();
            continue;
        }
        let img = dir.as_ref().and_then(|d| disk.lock().unwrap().read(d, &key)).or_else(|| {
            let img = decode(&mut dec, &key.0, key.1 as f64 / 1000.0)?;
            if let Some(d) = &dir {
                disk.lock().unwrap().append(d, &key, &img);
            }
            Some(img)
        });
        let mut q = shared.0.lock().unwrap();
        q.busy.remove(&key);
        q.done.push((key, img));
        drop(q);
        ctx.request_repaint();
    }
}

/// タイルの素材のサムネイル: `key` と、同じファイルで待っているものをまとめて作る（`VideoDecoder::tiled_stills`）。
/// ほかのスレッドがタイルの素材を作っていれば、`key` を列に戻す（そのスレッドは、その間ほかの素材を作る）
fn tiled_job(shared: &Shared, file: &Path, key: Key, dir: Option<&Path>, disk: &Mutex<Disk>) {
    let keys = {
        let mut q = shared.0.lock().unwrap();
        q.tiled.insert(key.0.clone());
        if q.tiled_busy {
            q.busy.remove(&key);
            q.wait.push(key);
            return;
        }
        q.tiled_busy = true;
        let mut keys = vec![key];
        while let Some(i) = q.wait.iter().position(|k| k.0 == keys[0].0).filter(|_| keys.len() < TILED_BATCH) {
            let k = q.wait.remove(i);
            q.busy.insert(k.clone());
            keys.push(k);
        }
        keys
    };
    let mut out: Vec<(Key, Option<Img>)> = keys.into_iter().map(|k| (k.clone(), dir.and_then(|d| disk.lock().unwrap().read(d, &k)))).collect();
    let need: Vec<usize> = (0..out.len()).filter(|&i| out[i].1.is_none()).collect();
    if !need.is_empty() {
        let times: Vec<f64> = need.iter().map(|&i| out[i].0.1 as f64 / 1000.0).collect();
        let matrix = split_matrix(&out[0].0.0).1;
        let imgs = lemonteavideo_media::video::VideoDecoder::tiled_stills(file, THUMB_W, THUMB_H, matrix, &times).unwrap_or_default();
        for (i, f) in need.into_iter().zip(imgs) {
            let Some(f) = f else { continue };
            let img = Img { w: f.width, h: f.height, rgba: f.data };
            if let Some(d) = dir {
                disk.lock().unwrap().append(d, &out[i].0, &img);
            }
            out[i].1 = Some(img);
        }
    }
    let mut q = shared.0.lock().unwrap();
    q.tiled_busy = false;
    for (k, _) in &out {
        q.busy.remove(k);
    }
    q.done.extend(out);
    drop(q);
    shared.1.notify_all();
}

fn copy(i: &Img) -> Img {
    Img { w: i.w, h: i.h, rgba: i.rgba.clone() }
}

/// 素材 `path` の時刻 `t` のフレーム（縮小したもの）
fn decode(dec: &mut Option<Dec>, path: &Path, t: f64) -> Option<Img> {
    if dec.as_ref().is_none_or(|d| d.path != path) {
        *dec = None;
        let v = open_thumb(path)?;
        *dec = Some(Dec { path: path.to_path_buf(), v, last: None });
    }
    let d = dec.as_mut()?;
    let half = 0.5 / d.v.fps.max(1.0);
    // 最後に読んだフレームと同じ
    if let Some((lt, img)) = &d.last {
        if (t - lt).abs() < half {
            return Some(copy(img));
        }
    }
    let ahead = d.last.as_ref().is_some_and(|(lt, _)| t > *lt && t - lt < READ_AHEAD);
    if !ahead {
        d.last = None;
        if d.v.seek(t).is_err() {
            *dec = None;
            return None;
        }
    }
    loop {
        match d.v.next_frame() {
            Ok(Some(f)) => {
                let img = Arc::new(Img { w: f.width, h: f.height, rgba: f.data });
                d.last = Some((f.pts_secs, img.clone()));
                if f.pts_secs + half >= t {
                    return Some(copy(&img));
                }
            }
            _ => break,
        }
    }
    // 終わりを越えた: 読めた最後のフレーム。1 枚も読めなければ少し前から
    let last = d.last.take().map(|(_, i)| copy(&i));
    *dec = None;
    if last.is_some() || t < 0.3 {
        return last;
    }
    let mut v = open_thumb(path)?;
    v.seek((t - 1.0).max(0.0)).ok()?;
    let mut out = None;
    while let Ok(Some(f)) = v.next_frame() {
        out = Some(Img { w: f.width, h: f.height, rgba: f.data });
    }
    out
}

/// ディスクのキャッシュ: 素材ごとのファイルの目次
#[derive(Default)]
struct Disk {
    packs: HashMap<PathBuf, Pack>,
}

struct Pack {
    file: PathBuf,
    /// 時刻 (ミリ秒) → (PNG の位置, 長さ)
    index: HashMap<i64, (u64, u32)>,
    size: u64,
}

/// 素材のファイルのキャッシュの名前（場所・大きさ・更新日時から。素材が変われば別のファイルになる）
fn pack_name(src: &Path) -> Option<String> {
    // 名前は印（映像の処理）を含めたまま、ファイルの情報は印を外したものから
    let md = std::fs::metadata(strip_fx(src)).ok()?;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    src.to_string_lossy().hash(&mut h);
    md.len().hash(&mut h);
    md.modified().ok().map(|t| t.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0)).hash(&mut h);
    (THUMB_W, THUMB_H).hash(&mut h);
    Some(format!("{:016x}.thumbs", h.finish()))
}

/// 1 つの記録: 時刻 (i64) + PNG の長さ (u32) + PNG
const REC_HEAD: u64 = 12;

impl Disk {
    fn pack(&mut self, dir: &Path, src: &Path) -> Option<&mut Pack> {
        if !self.packs.contains_key(src) {
            let file = dir.join(pack_name(src)?);
            let mut index = HashMap::new();
            let mut size = 0;
            if let Ok(b) = std::fs::read(&file) {
                if b.len() >= 8 && &b[..8] == MAGIC {
                    let mut at = 8usize;
                    while at + REC_HEAD as usize <= b.len() {
                        let ms = i64::from_le_bytes(b[at..at + 8].try_into().unwrap());
                        let len = u32::from_le_bytes(b[at + 8..at + 12].try_into().unwrap()) as usize;
                        let body = at + REC_HEAD as usize;
                        if body + len > b.len() {
                            break;
                        }
                        index.insert(ms, (body as u64, len as u32));
                        at = body + len;
                    }
                    size = at as u64;
                    // 途中で切れた記録（書いている途中で終わったなど）は捨てる
                    if size < b.len() as u64 {
                        if let Ok(f) = std::fs::OpenOptions::new().write(true).open(&file) {
                            let _ = f.set_len(size);
                        }
                    }
                }
            }
            self.packs.insert(src.to_path_buf(), Pack { file, index, size });
        }
        self.packs.get_mut(src)
    }

    fn read(&mut self, dir: &Path, key: &Key) -> Option<Img> {
        let pk = self.pack(dir, &key.0)?;
        let (off, len) = *pk.index.get(&key.1)?;
        let mut f = std::fs::File::open(&pk.file).ok()?;
        f.seek(SeekFrom::Start(off)).ok()?;
        let mut buf = vec![0u8; len as usize];
        f.read_exact(&mut buf).ok()?;
        decode_png(&buf)
    }

    fn append(&mut self, dir: &Path, key: &Key, img: &Img) {
        let Some(png) = encode_png(img) else { return };
        let Some(pk) = self.pack(dir, &key.0) else { return };
        if pk.size + png.len() as u64 > PACK_MAX || pk.index.contains_key(&key.1) {
            return;
        }
        let _ = std::fs::create_dir_all(dir);
        let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&pk.file) else { return };
        let mut rec = Vec::with_capacity(png.len() + 20);
        if pk.size == 0 {
            rec.extend_from_slice(MAGIC);
        }
        rec.extend_from_slice(&key.1.to_le_bytes());
        rec.extend_from_slice(&(png.len() as u32).to_le_bytes());
        let body = pk.size.max(8) + REC_HEAD;
        rec.extend_from_slice(&png);
        if f.write_all(&rec).is_ok() {
            pk.index.insert(key.1, (body, png.len() as u32));
            pk.size += rec.len() as u64;
        }
    }
}

/// PNG にする。透明な所があれば RGBA、なければ RGB（小さい。前の版と同じ）
fn encode_png(img: &Img) -> Option<Vec<u8>> {
    let alpha = img.rgba.chunks_exact(4).any(|p| p[3] != 255);
    let rgb: Vec<u8> = if alpha { Vec::new() } else { img.rgba.chunks_exact(4).flat_map(|p| [p[0], p[1], p[2]]).collect() };
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, img.w, img.h);
        enc.set_color(if alpha { png::ColorType::Rgba } else { png::ColorType::Rgb });
        enc.set_depth(png::BitDepth::Eight);
        enc.set_compression(png::Compression::Fast);
        let mut w = enc.write_header().ok()?;
        w.write_image_data(if alpha { &img.rgba } else { &rgb }).ok()?;
    }
    Some(out)
}

fn decode_png(b: &[u8]) -> Option<Img> {
    let mut r = png::Decoder::new(std::io::Cursor::new(b)).read_info().ok()?;
    let mut buf = vec![0u8; r.output_buffer_size()?];
    let info = r.next_frame(&mut buf).ok()?;
    if info.bit_depth != png::BitDepth::Eight {
        return None;
    }
    buf.truncate(info.buffer_size());
    let rgba = match info.color_type {
        png::ColorType::Rgb => buf.chunks_exact(3).flat_map(|p| [p[0], p[1], p[2], 255]).collect(),
        png::ColorType::Rgba => buf,
        _ => return None,
    };
    Some(Img { w: info.width, h: info.height, rgba })
}

/// フォルダ `dir` の `.thumbs` の合計が `max` を超えていたら、更新の古いものから消して `keep` まで減らす
fn prune(dir: &Path, max: u64, keep: u64) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut files: Vec<(std::time::SystemTime, u64, PathBuf)> = rd
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "thumbs"))
        .filter_map(|e| {
            let md = e.metadata().ok()?;
            Some((md.modified().ok()?, md.len(), e.path()))
        })
        .collect();
    let mut total: u64 = files.iter().map(|f| f.1).sum();
    if total <= max {
        return;
    }
    files.sort();
    for (_, len, p) in files {
        if total <= keep {
            break;
        }
        if std::fs::remove_file(&p).is_ok() {
            total -= len;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lemonteavideo_core::SequenceKind;

    fn project() -> Option<Project> {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testmedia/test.ltvproj");
        lemonteavideo_core::io::load(&path).ok().map(|r| r.0)
    }

    #[test]
    fn cover_uv_crops_center() {
        // 16:9 の画像を 4:3 の枠に: 左右を切る
        let r = cover_uv(16.0 / 9.0, 4.0 / 3.0);
        assert!((r.left() - 0.125).abs() < 1e-4 && (r.right() - 0.875).abs() < 1e-4);
        assert_eq!((r.top(), r.bottom()), (0.0, 1.0));
        // 4:3 の画像を 16:9 の枠に: 上下を切る
        let r = cover_uv(4.0 / 3.0, 16.0 / 9.0);
        assert!((r.top() - 0.125).abs() < 1e-4 && (r.bottom() - 0.875).abs() < 1e-4);
    }

    #[test]
    fn png_round_trip() {
        let img = Img { w: 4, h: 2, rgba: (0..32).map(|i| if i % 4 == 3 { 255 } else { (i * 7) as u8 }).collect() };
        let b = encode_png(&img).unwrap();
        let back = decode_png(&b).unwrap();
        assert_eq!((back.w, back.h), (4, 2));
        assert_eq!(back.rgba, img.rgba);
    }

    /// 透明な所のある絵: 透明のまま戻る。不透明な絵は今までと同じ RGB の PNG
    #[test]
    fn png_keeps_transparency() {
        let img = Img { w: 2, h: 2, rgba: vec![255, 0, 0, 255, 0, 255, 0, 128, 9, 8, 7, 0, 1, 2, 3, 255] };
        let back = decode_png(&encode_png(&img).unwrap()).unwrap();
        assert_eq!((back.w, back.h, back.rgba), (2, 2, img.rgba));
        let color = |a: u8| {
            let b = encode_png(&Img { w: 2, h: 2, rgba: [5, 6, 7, a].repeat(4) }).unwrap();
            png::Decoder::new(std::io::Cursor::new(b)).read_info().unwrap().info().color_type
        };
        assert_eq!((color(255), color(254)), (png::ColorType::Rgb, png::ColorType::Rgba));
    }

    /// 透過付きの素材: プロキシがあっても元素材から作り、ディスクに覚えたものを読み直しても透明のまま。前の版の記録 (印なし) は使わない
    #[test]
    fn transparent_media_keeps_transparency_on_disk() {
        use lemonteavideo_core::command::{Command, Editor};
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testmedia");
        let (alpha, logo, cam) = (root.join("alpha.mov"), root.join("logo.png"), root.join("cam1.mov"));
        if ![&alpha, &logo, &cam].iter().all(|p| p.exists()) {
            return;
        }
        let dir = std::env::temp_dir().join(format!("ltv_thumbs_alpha_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut ed = Editor::new(Project::new("t", Default::default()));
        let mut add = |p: &Path| {
            let info = lemonteavideo_media::probe::probe(p).unwrap();
            ed.apply(Command::AddMedia { path: p.to_string_lossy().into(), info: Some(info), proxy: None, fingerprint: None }).unwrap().created[0].clone()
        };
        let (ma, ml, mc) = (add(&alpha), add(&logo), add(&cam));
        let mut p = ed.project.clone();
        // プロキシ (ここでは別のファイルで代わり) があっても、透明の情報がなければ、透過付きは元素材。不透明な素材はプロキシ
        for m in &mut p.media {
            m.proxy = Some(lemonteavideo_core::ProxyRef { path: root.join("cam2.mov").to_string_lossy().into(), relative_path: None, home_path: None, origin: lemonteavideo_core::ProxyOrigin::Auto, source_fx: None, alpha: None });
        }
        assert_eq!(source_path(&p, &mc).unwrap(), root.join("cam2.mov"));
        // プロキシに透明の情報があれば、透過付きでもプロキシから（透明の印は付ける）
        let mut q = p.clone();
        q.media.iter_mut().for_each(|m| m.proxy.as_mut().unwrap().alpha = Some(lemonteavideo_core::ProxyAlpha::Embedded));
        assert_eq!(source_path(&q, &ma).unwrap(), PathBuf::from(format!("{}{ALPHA_TAG}", root.join("cam2.mov").display())));
        for (id, file) in [(&ma, &alpha), (&ml, &logo)] {
            let key = source_path(&p, id).unwrap();
            assert_ne!(pack_name(&key), pack_name(file), "前の版の記録と同じ名前");
            for m in [Matrix::Bt709, Matrix::Bt601] {
                let k = with_matrix(key.clone(), m);
                assert_eq!((strip_fx(&k), split_matrix(&k).1), (file.clone(), m));
            }
            let img = decode(&mut None, &key, 0.5).unwrap();
            let clear = img.rgba.chunks_exact(4).filter(|p| p[3] < 255).count();
            assert!(clear > 100, "{}: 透明な所がない", file.display());
            let mut d = Disk::default();
            d.append(&dir, &(key.clone(), 500), &img);
            assert!(Disk::default().read(&dir, &(key.clone(), 500)).unwrap().rgba == img.rgba);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn disk_pack_appends_and_reads_back() {
        let dir = std::env::temp_dir().join(format!("ltv_thumbs_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let src = dir.join("src.bin");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&src, b"x").unwrap();
        let img = |v: u8| Img { w: 2, h: 2, rgba: vec![v, v, v, 255].repeat(4) };
        {
            let mut d = Disk::default();
            d.append(&dir, &(src.clone(), 0), &img(10));
            d.append(&dir, &(src.clone(), 1500), &img(200));
            assert_eq!(d.read(&dir, &(src.clone(), 1500)).unwrap().rgba[0], 200);
        }
        // 開き直しても読める。途中で切れた記録は捨てる
        let file = dir.join(pack_name(&src).unwrap());
        let mut f = std::fs::OpenOptions::new().append(true).open(&file).unwrap();
        f.write_all(&[1, 2, 3]).unwrap();
        drop(f);
        let mut d = Disk::default();
        assert_eq!(d.read(&dir, &(src.clone(), 0)).unwrap().rgba[0], 10);
        assert_eq!(d.read(&dir, &(src.clone(), 1500)).unwrap().rgba[0], 200);
        assert!(d.read(&dir, &(src.clone(), 42)).is_none());
        d.append(&dir, &(src.clone(), 3000), &img(77));
        let mut d = Disk::default();
        assert_eq!(d.read(&dir, &(src.clone(), 3000)).unwrap().rgba[0], 77);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn prune_removes_oldest_first() {
        let dir = std::env::temp_dir().join(format!("ltv_thumbs_prune_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for i in 0..3 {
            std::fs::write(dir.join(format!("{i}.thumbs")), vec![0u8; 100]).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(30));
        }
        std::fs::write(dir.join("other.txt"), vec![0u8; 1000]).unwrap();
        prune(&dir, 250, 150);
        assert!(!dir.join("0.thumbs").exists() && !dir.join("1.thumbs").exists());
        assert!(dir.join("2.thumbs").exists() && dir.join("other.txt").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn decode_frames_at_times() {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testmedia/cam1.mov");
        if !src.exists() {
            return;
        }
        let mut dec = None;
        // 前から順に（読み進める）・戻る（シーク）・同じ時刻
        for t in [0.0, 0.5, 1.2, 0.3, 0.3] {
            let img = decode(&mut dec, &src, t).expect("フレームを読めない");
            assert!(img.w <= THUMB_W && img.h <= THUMB_H && img.w > 0);
            assert_eq!(img.rgba.len(), (img.w * img.h * 4) as usize);
            let lt = dec.as_ref().unwrap().last.as_ref().unwrap().0;
            assert!((lt - t).abs() < 0.05, "{t} 秒を頼んで {lt} 秒");
        }
    }

    #[test]
    fn resolve_follows_groups_and_angles() {
        let Some(p) = project() else { return };
        // 素材のクリップ: そのまま
        let vid = p.media.iter().find(|m| m.info.as_ref().is_some_and(|i| i.video.as_ref().is_some_and(|v| !v.still))).unwrap();
        assert_eq!(resolve(&p, &ClipSource::Media { media_id: vid.id.clone(), stream_index: None }, 3.0, 0), Some((vid.id.clone(), 3.0)));
        // マルチカメラのアングル: そのアングルのトラックのクリップの素材と、素材の時刻
        let Some(mc) = p.sequences.iter().find(|s| s.kind == SequenceKind::Multicam) else { return };
        for a in mc.angles().iter().filter(|a| a.has_video) {
            let tr = mc.track(&a.id).unwrap();
            let c = &tr.clips[0];
            let t = c.start.as_f64() + c.duration.as_f64() * 0.5;
            let src = ClipSource::Sequence { timeline_id: mc.id.clone(), angle_id: Some(a.id.clone()), audio_mode: Default::default() };
            let (m, mt) = resolve(&p, &src, t, 0).unwrap();
            let ClipSource::Media { media_id, .. } = &c.source else { panic!() };
            assert_eq!(&m, media_id);
            assert!((mt - (c.source_in.as_f64() + t - c.start.as_f64())).abs() < 1e-9);
        }
        // 文字は素材がない
        assert!(resolve(&p, &ClipSource::Text { text: "a".into(), style: Default::default() }, 0.0, 0).is_none());
    }

    /// 色の行列の印: BT.709 は付けない (今までのキャッシュのまま)、ほかは付けて外せる。映像の処理・映像トラックの印と重ねられる (A94)
    #[test]
    fn matrix_tag_round_trip() {
        let base = PathBuf::from(format!("C:/a/b.mov{FX_TAG}0123456789abcdef"));
        assert_eq!(with_matrix(base.clone(), Matrix::Bt709), base);
        for m in [Matrix::Bt601, Matrix::Bt2020] {
            let p = with_matrix(base.clone(), m);
            assert_ne!(p, base);
            assert_eq!(split_matrix(&p), (base.clone(), m));
            assert_eq!(strip_fx(&p), PathBuf::from("C:/a/b.mov"));
        }
        let vs = PathBuf::from(format!("C:/a/b.ts{STREAM_TAG}3"));
        assert_eq!(split_matrix(&with_matrix(vs.clone(), Matrix::Bt601)).0, vs);
    }

    /// マルチカメラとして使うグループ (種類は Group で angle_id あり) も、選んだアングルのトラックの絵を出す (一番上のトラックではない。A82)
    #[test]
    fn group_used_as_multicam_follows_angle() {
        use lemonteavideo_core::command::{Command, Editor};
        use lemonteavideo_core::{MediaInfo, Rational, SequenceSettings, VideoInfo};
        let r = Rational::integer;
        let info = MediaInfo { video_tracks: Vec::new(), duration: r(100), video: Some(VideoInfo { stream_index: 0, audio_streams: Vec::new(), codec: "hevc".into(), width: 640, height: 360, frame_rate: r(30), pix_fmt: "yuv420p".into(), vfr_suspected: false, alpha: None, still: false, color_space: None, scan: None, sample_aspect: None, hdr: None, vr: Default::default(), turn: Default::default(), fill: None }), audio: vec![] };
        let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
        let add_media = |ed: &mut Editor, path: &str| ed.apply(Command::AddMedia { path: path.into(), info: Some(info.clone()), proxy: None, fingerprint: None }).unwrap().created[0].clone();
        let (m1, m2) = (add_media(&mut ed, "a.mov"), add_media(&mut ed, "b.mov"));
        let g = ed.apply(Command::CreateTimeline { name: "g".into(), settings: None }).unwrap().created[0].clone();
        let mut tracks = Vec::new();
        for (name, m) in [("V1", &m1), ("V2", &m2)] {
            let t = ed.apply(Command::AddTrack { timeline_id: g.clone(), kind: TrackKind::Video, name: name.into() }).unwrap().created[0].clone();
            ed.apply(Command::AddClip { timeline_id: g.clone(), track_id: t.clone(), source: ClipSource::Media { media_id: m.clone(), stream_index: None }, start: r(0), source_in: r(0), duration: r(10), link: None }).unwrap();
            tracks.push(t);
        }
        let mut p = ed.project.clone();
        p.sequences.iter_mut().find(|s| s.id == g).unwrap().kind = SequenceKind::Group;
        let src = |a: Option<&String>| ClipSource::Sequence { timeline_id: g.clone(), angle_id: a.cloned(), audio_mode: Default::default() };
        assert_eq!(resolve(&p, &src(None), 1.0, 0).unwrap().0, m2, "アングルなしは上のトラック");
        assert_eq!(resolve(&p, &src(Some(&tracks[0])), 1.0, 0).unwrap().0, m1, "アングルは V1");
    }

    /// マルチカメラのクリップの頭の時刻にアングルの素材がない (収録範囲の外から始まる) ときも、素材のある所のサムネイルを頼む
    /// (前は頭で素材が引けないとクリップ全体を描かなかった)
    #[test]
    fn multicam_clip_starting_outside_angle_still_requests() {
        let Some(mut p) = project() else { return };
        let Some(mi) = p.sequences.iter().position(|s| s.kind == SequenceKind::Multicam) else { return };
        let angle = p.sequences[mi].angles().into_iter().find(|a| a.has_video).unwrap().id;
        // そのアングルのクリップを 30 秒後ろへ (0〜30 秒は素材がない)
        let ti = p.sequences[mi].tracks.iter().position(|t| t.id == angle).unwrap();
        for c in &mut p.sequences[mi].tracks[ti].clips {
            c.start = c.start + lemonteavideo_core::Rational::integer(30);
        }
        let src = ClipSource::Sequence { timeline_id: p.sequences[mi].id.clone(), angle_id: Some(angle), audio_mode: Default::default() };
        assert!(resolve(&p, &src, 0.0, 0).is_none());
        let ctx = egui::Context::default();
        let painter = egui::Painter::new(ctx.clone(), egui::LayerId::background(), Rect::EVERYTHING);
        let mut th = Thumbs::new(None);
        th.begin(&ctx);
        // 1 秒 2 画素、帯の高さ 28: 1 枚 50 画素 (25 秒) ほど。600 画素 (300 秒) のクリップ
        let band = Rect::from_min_size(pos2(0.0, 0.0), vec2(600.0, 28.0));
        th.paint_clip(&painter, &p, &src, band, band, 0.0, 0.0, 2.0, 1.0);
        assert!(!th.wanted.is_empty(), "素材のある所のサムネイルを頼んでいない");
        // 頼んだのはどれも 0 秒以上の素材の時刻
        assert!(th.wanted.iter().all(|k| k.1 >= 0));
    }
}
