//! 合成エンジン（CPU）。書き出しとプレビュー（GUI）で共通に使う。
//!
//! - トラック内のレイヤーは重みで足し合わせ（トランジション）、トラックマットで切り抜き、
//!   下のトラックへ「上に重ねる（over）」で合成する。
//! - 内部はプリマルチプライド RGBA の f32（RGBA32F）。最後に黒の背景へ合成して YUV（4:2:0 / 4:2:2 / 4:4:4、8 / 10 ビット）か RGBA8 にする。
//! - 10 ビット（`with_depth`）では、10 ビット以上の素材を RGBA 16 ビットで読み、10 ビットの YUV で書き出す。
//! - クロマキー（`Layer::key`）と色補正（`Layer::color`）は、レイヤーを別の画像に描いてから 1 画素ずつ掛けて重ねる
//!   （`filter_px`: キー → 色補正の順。GPU の `fs_grade` と同じ式）。
//! - 映像 1 本だけを全画面で表示する一般的な場面（マルチカメラ編集の大半）は、合成せずに
//!   デコーダーの YUV をそのまま使う高速経路を通る。
//!
//! 同じ合成を GPU で行うのが `crate::gpu::GpuCompositor`（プレビューと書き出し。GPU が失敗したら CPU のこちらに切り替える）。素材の読み込み（`Sources`）は共通。

use crate::text::{RgbaImage, TextRenderer, parse_color};
use crate::timeline::{Layer, LayerContent, TrackFrame};
use anyhow::{Context, Result};
use lemonteavideo_core::vr::Eyes;
use lemonteavideo_core::{MatteMode, Transform};
use lemonteavideo_media::cursor::FrameCursor;
use lemonteavideo_media::video::{Matrix, OutFormat, VideoDecoder, with_gpu_tiles};
use rayon::prelude::*;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

pub type Resolver = Box<dyn Fn(&str) -> Option<PathBuf> + Send>;

/// 同じ素材の 2 つ目からのカーソルを、使わなくなってから閉じるまでのフレームの数
const IDLE_CURSOR: u64 = 120;

/// 同じ素材の複数箇所（トランジションで同じ素材の前後が重なる場合）に備え、素材ごとにカーソルを複数持つ
struct CursorPool {
    cursors: Vec<FrameCursor>,
    /// 最後に使ったフレーム番号（カーソルごと）
    last_used: Vec<u64>,
}

impl CursorPool {
    fn new(c: FrameCursor) -> Self {
        CursorPool { cursors: vec![c], last_used: vec![0] }
    }

    /// フレーム `frame_no` でまだ使っていないカーソルの番号（同じフレームで同じ素材の別の時刻が要るときは別のカーソル。
    /// 足りなければ `open` で足す）。時刻 `time` にいちばん近いものを選ぶ: 同じ動画を切ってつないだ所のトランジションのあとで、続きを読んでいる
    /// ほうを使わずに、前のクリップの続きにいるほうをシークし直すと、そこで止まる。しばらく使っていないカーソルは閉じる（1 つは残す）
    fn pick(&mut self, frame_no: u64, time: f64, open: impl FnOnce() -> Result<FrameCursor>) -> Result<usize> {
        // 番号が変わるので、このフレームでまだ何も選んでいないときだけ
        let newest = self.last_used();
        if self.cursors.len() > 1 && newest != frame_no && self.last_used.iter().any(|u| frame_no.saturating_sub(*u) > IDLE_CURSOR) {
            let used = std::mem::take(&mut self.last_used);
            let mut keep = used.iter().map(|u| *u == newest || frame_no.saturating_sub(*u) <= IDLE_CURSOR);
            self.cursors.retain(|_| keep.next().unwrap_or(true));
            self.last_used = used.into_iter().filter(|u| *u == newest || frame_no.saturating_sub(*u) <= IDLE_CURSOR).collect();
        }
        let free = (0..self.cursors.len()).filter(|&i| self.last_used[i] != frame_no);
        let i = match free.min_by(|a, b| self.cursors[*a].reach(time).total_cmp(&self.cursors[*b].reach(time))) {
            Some(i) => i,
            None => {
                self.cursors.push(open()?);
                self.last_used.push(0);
                self.cursors.len() - 1
            }
        };
        self.last_used[i] = frame_no;
        Ok(i)
    }

    fn last_used(&self) -> u64 {
        self.last_used.iter().copied().max().unwrap_or(0)
    }
}

/// マルチカメラのタイルへ渡す、GPU の上だけのフレーム
pub(crate) struct GpuTap {
    pub media_id: String,
    /// 素材のカーソルの番号
    pub cursor: usize,
    pub pts: f64,
    /// 読んだファイル
    pub path: Option<std::path::PathBuf>,
    /// タイルの大きさ
    pub size: (u32, u32),
}

/// 素材の読み込み（動画のデコーダー・静止画・文字の画像）。CPU と GPU の合成で共通に使う
pub(crate) struct Sources {
    hw: bool,
    /// 書き出しの「デコード」の選び方（自動なら GPU のメモリの空きで素材ごとに決める）。None なら `hw` のとおり
    pub(crate) decode: Option<Arc<lemonteavideo_media::vram::DecodePolicy>>,
    /// 色空間（RGB ⇔ YUV の行列）
    pub(crate) matrix: Matrix,
    resolve: Resolver,
    /// GPU 合成用: 動画は YUV のまま読む（`VideoDecoder::open_gpu`。色の変換は GPU で行う）
    gpu: bool,
    /// 10 ビット以上の素材を 10 ビット（16 ビット）のまま読む（タイムラインのビット深度が 10）
    pub(crate) deep: bool,
    rgba: HashMap<String, CursorPool>,
    /// 動画の素材を読んでいるファイル（デコーダーを開いたときに解決したもの。`crate::tap` に渡すとき比べる）
    paths: HashMap<String, Option<std::path::PathBuf>>,
    /// プレビュー: デコードした素材のフレームをマルチカメラのタイルへ渡す（`crate::tap`。書き出しでは使わない）
    pub(crate) tap: bool,
    /// このフレームで、マルチカメラのタイルが頼んだ素材を GPU の上だけのフレーム（CUDA と共有した画像）で読んだもの。
    /// GPU の合成が、変換したテクスチャを縮めて読み戻し、タイルへ渡す（`GpuCompositor::frame`）
    pub(crate) gpu_taps: Vec<GpuTap>,
    /// 静止画と、最後に使ったフレーム（`frame_no`）
    stills: HashMap<String, (Arc<RgbaImage>, u64)>,
    /// SVG: 読んだ図形（素材ごと。SVG でない素材は None）と、最後に描いた大きさの画像
    svgs: HashMap<String, Option<Arc<resvg::usvg::Tree>>>,
    /// 素材が 10 ビット以上か（外部プラグインのエフェクトを付けたクリップで使う。コマごとにファイルを開いて調べない）
    deep_src: HashMap<String, bool>,
    svg_imgs: HashMap<String, Arc<RgbaImage>>,
    texts: HashMap<String, Arc<RgbaImage>>,
    /// 色送りの途中の文字の画像（毎フレーム変わりうる。進みが止まっているあいだは使い回す。少しだけ覚える）
    live_texts: HashMap<String, Arc<RgbaImage>>,
    /// 文字の見た目の中心のずれ（`text_ink_dy`）
    ink_dys: HashMap<String, f64>,
    /// 文字の出し方・消し方で使う、字の形から求めたもの（`glyph_map`）
    glyph_maps: HashMap<String, Arc<crate::textshow::GlyphMap>>,
    /// アニメーションの絵の中に置く、字の画像（描いている間だけ。`crate::textown`）
    lent: HashMap<String, Arc<RgbaImage>>,
    text: TextRenderer,
    /// アニメーションの描いた絵（`animation`）: 鍵・絵・最後に使ったフレーム。新しいものほど後ろ
    animations: Vec<(String, Option<Arc<crate::vector::Picture>>, u64)>,
    /// アニメーションの中の画像を読んだ細かさ（元の大きさの何分の 1 か。`vector::Pictures::image`）
    animation_stills: HashMap<String, u32>,
    /// 素材の元の大きさ（デコーダーが縮小する前。動画と静止画）。縮小した画像は縦横を偶数に丸めてあるので、
    /// 置くときは元の縦横比に戻す（`fit_scale`）
    src_size: HashMap<String, (u32, u32)>,
    /// 何フレーム目を合成しているか（同じフレームで同じ素材を複数箇所で使うときにカーソルを分ける）
    pub(crate) frame_no: u64,
    /// 素材の映像の処理の登録の回数（`source_fx::generation`。変わったらデコーダーを開き直す）
    fx_gen: u64,
    /// 壊れやすい素材（.ts）を開き直す合図の回数（`lemonteavideo_media::fragile::generation`。変わったら .ts のデコーダーを開き直す）
    fragile_gen: u64,
    /// タイムラインの色（静止画・文字・単色をこの色に合わせる。`crate::hdr`）
    pub(crate) target: crate::hdr::Target,
    /// 外部プラグインの映像のエフェクト（`plugin_frame`）: 素材を RGBA で読むカーソル（CPU・GPU の合成とも同じ画像にするため別に持つ）、
    /// エフェクトの実体（`PluginFx::key` ごと。プラグインの ID と一緒に）、一覧が変わった回数、出したエラー
    fx_cursors: HashMap<String, CursorPool>,
    /// エフェクトの実体: (プラグインの ID, 実体, 最後に使ったフレームの番号)
    fx_inst: HashMap<String, (String, Option<Box<dyn lemonteavideo_plugin::VideoEffect>>, u64)>,
    fx_reg: u64,
    fx_warned: std::collections::BTreeMap<String, String>,
    /// 書き出しの高速経路のデコーダー（YUV のまま。`fast_yuv`）と、最後に使ったフレームの番号
    yuv: HashMap<String, (FrameCursor, u64)>,
    /// 透過があって、高速経路を使えない素材
    with_alpha: std::collections::HashSet<String>,
    /// 書き出し: 始めたときの素材の処理の表とプラグインの一覧（`fix`）。None なら全体の登録（プレビュー: 編集に付いていく）
    table: Option<Arc<lemonteavideo_media::source_fx::Table>>,
    catalog: Option<Arc<lemonteavideo_plugin::registry::Catalog>>,
    /// 素材の処理が変わって読んだものを捨てた回数（GPU の合成が、送ったテクスチャも捨てるため）
    pub(crate) epoch: u64,
    /// しばらく使わずに捨てた動画の素材（GPU の合成が、その素材のテクスチャも捨てるため。`take_evicted`）
    evicted: Vec<String>,
    /// GPU の合成: デコードしたタイルを CPU を通さずに受け取る、CUDA と共有する画像の置き場（`lemonteavideo_media::gpu_share`）
    sink: Option<Arc<dyn lemonteavideo_media::gpu_share::SharedSink>>,
    /// 素材をタイルとして読むか（`gpu_tiled`）
    tiled: HashMap<String, bool>,
    /// このフレームで選んだカーソルの番号（(素材の ID, 時刻) ごと）: 同じ時刻を何か所かで使うとき（重ねた同じ動画・立体の VR の両目・帯に分けた
    /// 合成のそれぞれの帯）に、1 つのカーソルで済ませる
    pub(crate) seen: HashMap<(String, u64), usize>,
    /// 帯に分けた GPU の合成（`GpuCompositor::new_banded`）。プラグインの結果も、1 フレームに 1 回だけ作る（`plugin_frame_once`）
    pub(crate) banded: bool,
    /// 帯に分けた GPU の合成用: このフレームで作った、プラグインのエフェクトの結果（`plugin_frame_once`）
    plugin_done: HashMap<String, Option<(Arc<RgbaImage>, (u32, u32))>>,
    /// 帯に分けた合成: GPU の画像 1 枚の上限を超えるタイルの素材を、上限以下の範囲に分けて GPU の上で組んで読むもの（`video_parts`）。
    /// 使えない素材は空
    parts: HashMap<String, Vec<PartSet>>,
    /// 立体の VR を片目ずつ描くとき（`LayerContent::Eye`）に、もう片方の目のために取っておくもの
    eye: EyeStore,
}

/// 片目ずつ描くときの、このフレームの間だけ覚えておくもの（両目でプラグインに素材を 2 回渡さない）
#[derive(Default)]
struct EyeStore {
    /// プラグインに渡すために切り分けた、もう片方の目の絵: (素材と時刻, 右目か, 絵, 片目の分の元の大きさ)
    other: Option<((String, u64), bool, lemonteavideo_plugin::Image, (u32, u32))>,
    /// プラグインを掛けた結果
    done: HashMap<String, Option<(Arc<RgbaImage>, (u32, u32))>>,
}

/// 画像の一部 `[左, 上, 幅, 高さ]`
fn cut_image(img: &lemonteavideo_plugin::Image, [x, y, w, h]: [u32; 4]) -> lemonteavideo_plugin::Image {
    fn rows<T: Copy>(d: &[T], iw: u32, [x, y, w, h]: [u32; 4]) -> Vec<T> {
        (y..y + h).flat_map(|r| { let a = ((r * iw + x) * 4) as usize; d[a..a + w as usize * 4].iter().copied() }).collect()
    }
    match &img.pixels {
        lemonteavideo_plugin::Pixels::Rgba8(d) => lemonteavideo_plugin::Image::rgba8(w, h, rows(d, img.width, [x, y, w, h])),
        lemonteavideo_plugin::Pixels::Rgba16(d) => lemonteavideo_plugin::Image::rgba16(w, h, rows(d, img.width, [x, y, w, h])),
    }
}

/// 大きなタイルの素材の範囲ごとの読み手（全体の中の範囲と、その範囲だけを読むカーソル）
struct PartSet {
    cursors: Vec<(crate::bands::Win, FrameCursor)>,
    last_used: u64,
    /// 最後に読んだ時刻
    time: u64,
    /// GPU のメモリの見込みの分（閉じるまで持つ）
    _lease: Option<lemonteavideo_media::vram::Lease>,
}

/// 書き出しの結果に出す、読んだファイルの名前。タイルの素材の一部だけを GPU で読んだときは、その枚数を付ける
fn decoded_name(path: &std::path::Path, on: usize, all: usize) -> String {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.display().to_string());
    if on > 0 && on < all { tf!("{name} (タイル {all} 枚のうち {on} 枚)") } else { name }
}

/// `video_parts` の 1 つの範囲（全体の中の範囲とフレーム）
pub(crate) type PartFrame = (crate::bands::Win, Arc<dyn lemonteavideo_media::gpu_share::SharedImage>);

/// `video_parts` の結果
pub(crate) struct Parts {
    #[cfg_attr(not(windows), allow(dead_code))]
    pub(crate) parts: Vec<PartFrame>,
    /// 素材の全体の大きさ
    pub(crate) size: (u32, u32),
    pub(crate) format: OutFormat,
}

/// 使わないカーソルを休ませるまでのフレームの数（`FrameCursor::rest`。シークの判定の 3 秒くらい）
const CURSOR_REST_AFTER: u64 = 90;
/// 使わないカーソル（デコーダー）を閉じるまでのフレームの数
pub(crate) const CURSOR_DROP_AFTER: u64 = 600;
/// 使っていない動画のカーソルを取っておく本数と、「使っていない」とみなすまでのフレームの数（`trim_idle`）
const KEEP_IDLE: usize = 8;
const IDLE_AFTER: u64 = 45;
/// 使わないプラグインのエフェクトの実体を捨てるまでのフレームの数
const FX_DROP_AFTER: u64 = 120;

impl Sources {
    pub(crate) fn new(hw: bool, resolve: Resolver, gpu: bool) -> Self {
        Sources { hw, decode: None, matrix: Matrix::Bt709, resolve, gpu, deep: false, rgba: HashMap::new(), paths: HashMap::new(), tap: false, gpu_taps: Vec::new(), stills: HashMap::new(), svgs: HashMap::new(), deep_src: HashMap::new(), svg_imgs: HashMap::new(), texts: HashMap::new(), live_texts: HashMap::new(), ink_dys: HashMap::new(), glyph_maps: HashMap::new(), lent: HashMap::new(), text: TextRenderer::default(), animations: Vec::new(), animation_stills: HashMap::new(), src_size: HashMap::new(), frame_no: 0, fx_gen: lemonteavideo_media::source_fx::generation(), fragile_gen: lemonteavideo_media::fragile::generation(), target: crate::hdr::Target::of(lemonteavideo_core::ColorSpace::Bt709), fx_cursors: HashMap::new(), fx_inst: HashMap::new(), fx_reg: lemonteavideo_plugin::registry::generation(), fx_warned: Default::default(), yuv: HashMap::new(), with_alpha: Default::default(), table: None, catalog: None, epoch: 0, evicted: Vec::new(), sink: None, tiled: HashMap::new(), seen: HashMap::new(), banded: false, plugin_done: HashMap::new(), eye: EyeStore::default(), parts: HashMap::new() }
    }

    /// GPU の合成: 共有する画像の置き場を渡す（`Gpu::shared_sink`）
    pub(crate) fn with_sink(mut self, sink: Option<Arc<dyn lemonteavideo_media::gpu_share::SharedSink>>) -> Self {
        self.sink = sink;
        self
    }

    /// 共有する画像の置き場があるか
    pub(crate) fn has_sink(&self) -> bool {
        self.sink.is_some()
    }

    /// 素材をタイルとして読むか（GPU の上で組める素材か）
    pub(crate) fn gpu_tiled(&mut self, media_id: &str) -> bool {
        if let Some(&t) = self.tiled.get(media_id) {
            return t;
        }
        let t = (self.resolve)(media_id).is_some_and(|path| {
            let stream = lemonteavideo_core::split_video_key(media_id).1;
            self.scoped(|| lemonteavideo_media::tiles::will_tile(&path, stream))
        });
        self.tiled.insert(media_id.to_string(), t);
        t
    }

    /// 書き出し用: プロジェクト `p` の今の素材の処理とプラグインの一覧で固定する。書き出しの途中で画面・プレビューが
    /// 全体の登録を書き換えても（編集・取り消し・別のプロジェクト）、この合成の絵は変わらない
    pub(crate) fn fix(&mut self, p: &lemonteavideo_core::Project) {
        self.table = Some(Arc::new(lemonteavideo_media::source_fx::Table::of(p)));
        self.catalog = Some(Arc::new(lemonteavideo_plugin::registry::catalog()));
    }

    /// デコーダーを開く間、素材の処理を自分の表から引く（`fix` していなければ全体の登録）
    fn scoped<R>(&self, f: impl FnOnce() -> R) -> R {
        lemonteavideo_media::source_fx::scoped(self.table.as_ref(), f)
    }

    /// 1 フレームの合成の始め: フレームの番号を進め、素材の処理の変更を確かめ、しばらく使っていないものを休ませる・捨てる
    pub(crate) fn begin_frame(&mut self) {
        self.frame_no += 1;
        self.eye = EyeStore::default();
        self.gpu_taps.clear();
        self.seen.clear();
        self.plugin_done.clear();
        let n = self.frame_no;
        self.parts.retain(|_, v| v.is_empty() || v.iter().any(|p| n.saturating_sub(p.last_used) <= CURSOR_REST_AFTER));
        self.check_fx();
        let now = self.frame_no;
        let idle = |last: u64| now.saturating_sub(last);
        // 動画のカーソル: 休ませてから、もっと使わなければ閉じる
        let evicted = &mut self.evicted;
        self.rgba.retain(|id, pool| {
            let last = pool.last_used();
            if idle(last) > CURSOR_DROP_AFTER {
                evicted.push(id.clone());
                return false;
            }
            if idle(last) > CURSOR_REST_AFTER {
                pool.cursors.iter_mut().for_each(FrameCursor::rest);
            }
            true
        });
        self.fx_cursors.retain(|_, pool| {
            let last = pool.last_used();
            if idle(last) > CURSOR_DROP_AFTER {
                return false;
            }
            if idle(last) > CURSOR_REST_AFTER {
                pool.cursors.iter_mut().for_each(FrameCursor::rest);
            }
            true
        });
        self.yuv.retain(|_, (c, last)| {
            if idle(*last) > CURSOR_DROP_AFTER {
                return false;
            }
            if idle(*last) > CURSOR_REST_AFTER {
                c.rest();
            }
            true
        });
        self.trim_idle();
        self.stills.retain(|_, (_, last)| idle(*last) <= CURSOR_DROP_AFTER);
        // プラグインのエフェクトの実体（分割などで使わなくなったクリップのものも、ここで捨てる。捨てると destroy を呼ぶ）
        self.fx_inst.retain(|_, (_, _, last)| idle(*last) <= FX_DROP_AFTER);
    }

    /// 今使っていない動画のカーソル（デコーダー）を `KEEP_IDLE` 本までにして、古いものから閉じる。カメラを次々に切り替えると、
    /// 1 台ずつ GPU のメモリを持ったまま増え、足りなくなる
    fn trim_idle(&mut self) {
        if self.rgba.len() + self.fx_cursors.len() + self.yuv.len() <= KEEP_IDLE {
            return;
        }
        let now = self.frame_no;
        let idle = |last: u64| now.saturating_sub(last) > IDLE_AFTER;
        // (最後に使ったコマ, どの表か, 素材)
        let mut v: Vec<(u64, u8, String)> = Vec::new();
        v.extend(self.rgba.iter().filter(|(_, p)| idle(p.last_used())).map(|(id, p)| (p.last_used(), 0, id.clone())));
        v.extend(self.yuv.iter().filter(|(_, (_, last))| idle(*last)).map(|(id, (_, last))| (*last, 1, id.clone())));
        v.sort_unstable();
        v.truncate(v.len().saturating_sub(KEEP_IDLE));
        for (_, table, id) in v {
            // デコーダーを閉じるのは少し掛かるので、別のスレッドで（合成を待たせない）
            if table == 0 {
                let p = self.rgba.remove(&id);
                std::thread::spawn(move || drop(p));
                self.evicted.push(id);
            } else {
                let c = self.yuv.remove(&id);
                std::thread::spawn(move || drop(c));
            }
        }
    }

    /// `video` が返したカーソルの番号が、まだあるか（同じ素材を同時に使う数が減ると後ろから閉じる）
    pub(crate) fn has_cursor(&self, media_id: &str, i: usize) -> bool {
        self.rgba.get(media_id).is_some_and(|p| i < p.cursors.len())
    }

    /// 開いたデコーダー・読んだ画像を、次のフレームの始めにすべて捨てる（`check_fx`）。素材のファイルの場所が変わったとき:
    /// 素材の ID ごとに持っているので、捨てないと前のファイルの絵が残る
    pub(crate) fn reopen(&mut self) {
        self.fx_gen = u64::MAX;
    }

    /// しばらく使わずに閉じた動画の素材（呼ぶと空にする）
    pub(crate) fn take_evicted(&mut self) -> Vec<String> {
        std::mem::take(&mut self.evicted)
    }

    /// 素材の映像の処理が変わっていたら、開いたデコーダー・読んだ画像を捨てる。
    /// 再生を始めたとき（`lemonteavideo_media::fragile::reset`）は、.ts のデコーダーだけ捨てる（激しいシークで壊れていることがある）
    /// `fix` した合成（書き出し）は全体の登録の変更を見ない。
    fn check_fx(&mut self) {
        let g = lemonteavideo_media::source_fx::generation();
        if g != self.fx_gen {
            self.fx_gen = g;
            if self.table.is_none() {
                self.rgba.clear();
                self.stills.clear();
                // SVG の図形と、描いた画像・「SVG ではない」という覚えも（別のファイルに指定し直したとき）
                self.svgs.clear();
                self.deep_src.clear();
                self.svg_imgs.clear();
                self.src_size.clear();
                self.fx_cursors.clear();
                self.yuv.clear();
                self.parts.clear();
                self.tiled.clear();
                // このフレームで選んだカーソルの番号も（残すと、捨てたカーソルを使って落ちる）
                self.seen.clear();
                self.plugin_done.clear();
                self.epoch += 1;
            }
        }
        let f = lemonteavideo_media::fragile::generation();
        if f != self.fragile_gen {
            self.fragile_gen = f;
            let resolve = &self.resolve;
            let fragile = |id: &String| resolve(id).is_some_and(|p| lemonteavideo_media::fragile::is_fragile(&p));
            self.rgba.retain(|id, _| !fragile(id));
            self.seen.retain(|(id, _), _| self.rgba.contains_key(id));
            // プラグインのエフェクトを付けたクリップのデコーダーも（A55）
            self.fx_cursors.retain(|id, _| !fragile(&id.trim_end_matches("#16").to_string()));
        }
    }

    /// 素材 `media_id` を GPU のデコーダーで開くか（書き出しの「デコード」の選び方があればそれで決める）
    /// 自動で、タイルの素材の全部が GPU のメモリに収まらなければ、一部のタイルだけを GPU で読む（`Decision::gpu_tiles`）
    fn decide_hw(&self, media_id: &str) -> lemonteavideo_media::vram::Decision {
        use lemonteavideo_media::vram::{DecodeMode, Decision, TileParts};
        match &self.decode {
            Some(p) => {
                let (id, stream) = lemonteavideo_core::split_video_key(media_id);
                let parts = (p.mode() == DecodeMode::Auto && stream.is_none())
                    .then(|| (self.resolve)(id))
                    .flatten()
                    .and_then(|path| self.scoped(|| lemonteavideo_media::tiles::will_tile(&path, None).then(|| lemonteavideo_media::tiles::source_layout(&path)).flatten()).map(|l| (path, l)))
                    .map(|(path, l)| TileParts::new(l.tiles.len(), l.width, l.height, lemonteavideo_media::video::source_is_deep(&path)));
                p.decide_tiles(media_id, parts)
            }
            None => Decision { try_hw: self.hw, lease: None, reason: None, gpu_tiles: None },
        }
    }

    /// 開いた結果を記録し（書き出しの結果に出す）、GPU で開けたら GPU のメモリの見込みの分をデコーダーに持たせる
    fn note_open(&self, path: &std::path::Path, dec: &mut VideoDecoder, d: lemonteavideo_media::vram::Decision) {
        let Some(p) = &self.decode else { return };
        let (on, all) = dec.gpu_tiles();
        let gpu = on > 0;
        let name = decoded_name(path, on, all);
        let reason = if gpu { None } else { d.reason.or_else(|| d.try_hw.then(|| lemonteavideo_media::hw::why_cpu().unwrap_or(tr!("GPU のデコーダーで開けない素材のため")).to_string())) };
        // GPU で読むタイルが 0 でも、GPU の上でつなぐ画像の分がある
        if let (true, Some(l)) = (gpu || d.gpu_tiles.is_some(), d.lease) {
            dec.set_lease(l);
        }
        p.record(&name, gpu, reason);
    }

    /// `w` x `h` に収まる大きさで開く
    /// `media_id` は素材の映像トラックの鍵（`lemonteavideo_core::video_key`。別の映像トラックならその番号を付けたもの）
    pub(crate) fn open(&self, media_id: &str, fmt: OutFormat, w: u32, h: u32) -> Result<VideoDecoder> {
        let path = (self.resolve)(media_id).with_context(|| tf!("素材 {media_id} がありません"))?;
        let d = self.decide_hw(media_id);
        let hw = d.try_hw;
        let dec = self.scoped(|| {
            with_gpu_tiles(d.gpu_tiles, || match lemonteavideo_core::split_video_key(media_id).1 {
                Some(s) => VideoDecoder::open_stream(&path, Some(s), w, h, fmt, true, hw),
                None if hw => VideoDecoder::open_hw(&path, w, h, fmt, true),
                None => VideoDecoder::open_with(&path, w, h, fmt, true),
            })
        });
        let mut dec = dec.with_context(|| path.display().to_string())?;
        self.note_open(&path, &mut dec, d);
        dec.set_matrix(self.matrix);
        Ok(dec)
    }

    /// 動画を開く（CPU の合成は RGBA、GPU の合成は YUV のまま）
    /// `w` x `h` は読む大きさの枠（画面に収まる大きさの、素材の解像度までの倍）、`sw` x `sh` は画面の大きさ
    fn open_video(&self, media_id: &str, w: u32, h: u32, sw: u32, sh: u32) -> Result<VideoDecoder> {
        self.scoped(|| self.open_video_inner(media_id, w, h, sw, sh))
    }

    fn open_video_inner(&self, media_id: &str, w: u32, h: u32, sw: u32, sh: u32) -> Result<VideoDecoder> {
        if !self.gpu {
            // 素材より大きくは読まない（枠は元素材の解像度から決めているので、プロキシ 640x360 を 4K の枠まで拡大して
            // 読むと、画素数が何倍にもなってとても遅い）。ただし画面より小さい素材は、前と同じく画面の大きさまで拡大して読む
            // （CPU の合成の拡大はバイリニアなので、デコーダーのバイキュービックで拡大しておく）
            let path = (self.resolve)(media_id).with_context(|| tf!("素材 {media_id} がありません"))?;
            let stream = lemonteavideo_core::split_video_key(media_id).1;
            // 10 ビットのタイムラインでは、10 ビット以上の素材を RGBA 16 ビットで読む
            let fmt = OutFormat::Rgba.with_depth(self.deep && lemonteavideo_media::video::source_is_deep_stream(&path, stream));
            let d = self.decide_hw(media_id);
            let hw = d.try_hw;
            let open = |w, h, up| {
                with_gpu_tiles(d.gpu_tiles, || match stream {
                    Some(_) => VideoDecoder::open_stream(&path, stream, w, h, fmt, up, hw),
                    None if hw => VideoDecoder::open_hw(&path, w, h, fmt, up),
                    None => VideoDecoder::open_with(&path, w, h, fmt, up),
                })
            };
            let same = (w, h) == (sw, sh);
            let mut dec = open(w, h, same).with_context(|| path.display().to_string())?;
            let (ow, oh) = dec.out_size();
            if !same && ow < sw && oh < sh {
                dec = open(sw, sh, true).with_context(|| path.display().to_string())?;
            }
            self.note_open(&path, &mut dec, d);
            dec.set_matrix(self.matrix);
            return Ok(dec);
        }
        let path = (self.resolve)(media_id).with_context(|| tf!("素材 {media_id} がありません"))?;
        // 拡大はしない（元の大きさのまま送って GPU で拡大する。縮小は送る量が減るのでデコーダーで行う）
        let stream = lemonteavideo_core::split_video_key(media_id).1;
        let d = self.decide_hw(media_id);
        let sink = self.sink.clone();
        let mut dec = with_gpu_tiles(d.gpu_tiles, || VideoDecoder::open_gpu_shared(&path, stream, w, h, false, d.try_hw, self.deep, sink)).with_context(|| path.display().to_string())?;
        self.note_open(&path, &mut dec, d);
        dec.set_matrix(self.matrix);
        Ok(dec)
    }

    /// 動画の時刻 `time` のフレーム（`w` x `h` に収まる大きさ）。カーソルの番号も返す（同じフレームの中で
    /// 同じ素材を別の時刻で使うと別の番号になる）と、素材の元の大きさ（`src_size`）も返す
    /// 同じ時刻を 2 か所で使うとき（同じ動画を重ねたもの・立体の VR の両目など）は、1 つのカーソルで読む
    pub(crate) fn video(&mut self, media_id: &str, time: f64, w: u32, h: u32, sw: u32, sh: u32) -> Result<(usize, (u32, u32), Option<&lemonteavideo_media::video::Frame>)> {
        self.check_fx();
        let at = (media_id.to_string(), time.to_bits());
        let i = match self.seen.get(&at).copied() {
            Some(i) => {
                // `release` で空けたものも、また使っていることにする
                if let Some(u) = self.rgba.get_mut(media_id).and_then(|p| p.last_used.get_mut(i)) {
                    *u = self.frame_no;
                }
                i
            }
            None => {
                let i = self.cursor_for(media_id, time, w, h, sw, sh)?;
                self.seen.insert(at, i);
                i
            }
        };
        let size = self.src_size(media_id);
        let tap = (self.tap && crate::tap::active()).then(|| self.paths.get(media_id).cloned().flatten());
        let cur = &mut self.rgba.get_mut(media_id).unwrap().cursors[i];
        let f = cur.frame_at(time)?;
        if frame_log() {
            log_frame(media_id, time, f);
        }
        // マルチカメラのタイルが頼んだ素材なら、そのままの絵を渡す（同じ素材を二重にデコードしない）。GPU の上だけのフレーム
        // （16K のタイルを GPU の上で組んだもの）は、GPU の合成が変換したものを読み戻して渡す（`gpu_taps`）
        if let (Some(path), Some(f)) = (tap, f) {
            let shared = matches!(f.gpu, Some(lemonteavideo_media::gpu_share::GpuFrame::Shared(_)));
            match crate::tap::wants(media_id, path.as_deref()).filter(|_| shared) {
                Some(size) => {
                    if !self.gpu_taps.iter().any(|t| t.media_id == media_id && t.cursor == i) {
                        self.gpu_taps.push(GpuTap { media_id: media_id.to_string(), cursor: i, pts: f.pts_secs, path, size });
                    }
                }
                None => crate::tap::offer(media_id, path.as_deref(), f),
            }
        }
        Ok((i, size, f))
    }

    /// 帯に分けた GPU の合成用: 1 辺が `max` を超えるタイルの素材の、時刻 `time` のフレームを、`max` 以下の範囲（2 つまで）ごとに
    /// GPU の上で組んだ画像で返す（CPU を通さない）。元の大きさのまま読む（`w` x `h` は読む大きさの枠。縮めて読む所では使わない）。
    /// 使えない素材・形式、組めなかったフレームは None（ふつうの読み方 `video` で読む）
    pub(crate) fn video_parts(&mut self, media_id: &str, time: f64, max: u32, w: u32, h: u32) -> Result<Option<Parts>> {
        self.check_fx();
        if !self.gpu || self.sink.is_none() || !self.gpu_tiled(media_id) {
            return Ok(None);
        }
        let now = self.frame_no;
        let bits = time.to_bits();
        let mut sets = match self.parts.remove(media_id) {
            Some(v) => v,
            None => match self.open_parts(media_id, max, w, h) {
                Some(p) => vec![p],
                None => Vec::new(),
            },
        };
        let r = (|| -> Result<Option<Parts>> {
            if sets.is_empty() {
                return Ok(None);
            }
            // 同じフレームの中の同じ時刻は同じ読み手。違う時刻（トランジションの前後）は別の読み手
            let i = match sets.iter().position(|s| s.last_used == now && s.time == bits).or_else(|| sets.iter().position(|s| s.last_used != now)) {
                Some(i) => i,
                None => match self.open_parts(media_id, max, w, h) {
                    Some(p) => {
                        sets.push(p);
                        sets.len() - 1
                    }
                    None => return Ok(None),
                },
            };
            let s = &mut sets[i];
            (s.last_used, s.time) = (now, bits);
            let size = s.cursors.iter().fold((0, 0), |m, (r, _)| (m.0.max(r.x + r.w), m.1.max(r.y + r.h)));
            let mut out = Vec::new();
            let (mut pts, mut format) = (None, OutFormat::Yuv420p);
            for (rect, c) in &mut s.cursors {
                let Some(f) = c.frame_at(time)? else { return Ok(None) };
                let Some(lemonteavideo_media::gpu_share::GpuFrame::Shared(img)) = &f.gpu else { return Ok(None) };
                if (f.width, f.height) != (rect.w, rect.h) || pts.is_some_and(|p: f64| (p - f.pts_secs).abs() > 1e-4) {
                    return Ok(None);
                }
                pts = Some(f.pts_secs);
                format = f.format;
                out.push((*rect, img.clone()));
            }
            Ok(Some(Parts { parts: out, size, format }))
        })();
        while sets.len() > 1 && now.saturating_sub(sets.last().unwrap().last_used) > CURSOR_REST_AFTER {
            sets.pop();
        }
        self.parts.insert(media_id.to_string(), sets);
        r
    }

    /// `video_parts` の読み手を閉じる（ふつうの読み方だけで読むと決めた素材）
    pub(crate) fn close_parts(&mut self, media_id: &str) {
        self.parts.remove(media_id);
    }

    /// `video_parts` の読み手を開く（使えなければ None）
    fn open_parts(&self, media_id: &str, max: u32, w: u32, h: u32) -> Option<PartSet> {
        let sink = self.sink.clone()?;
        let path = (self.resolve)(media_id)?;
        if lemonteavideo_core::split_video_key(media_id).1.is_some() {
            return None;
        }
        self.scoped(|| {
            let l = lemonteavideo_media::tiles::source_layout(&path)?;
            if l.width.max(l.height) <= max || l.width > w || l.height > h || lemonteavideo_media::source_fx::lookup(&path).is_some_and(|f| f.changes_picture()) {
                return None;
            }
            let d = self.decide_hw(media_id);
            if !d.try_hw {
                return None;
            }
            // タイルの境目で、`max` までの範囲に分ける
            let cut = |mut at: Vec<(u32, u32)>| -> Option<Vec<(u32, u32)>> {
                at.sort_unstable();
                at.dedup();
                let mut v: Vec<(u32, u32)> = Vec::new();
                for (p, n) in at {
                    match v.last_mut() {
                        Some(last) if last.0 + last.1 == p && last.1 + n <= max => last.1 += n,
                        _ if n <= max => v.push((p, n)),
                        _ => return None,
                    }
                }
                Some(v)
            };
            let xs = cut(l.tiles.iter().map(|t| (t.x, t.width)).collect())?;
            let ys = cut(l.tiles.iter().map(|t| (t.y, t.height)).collect())?;
            // 境目の色差は隣の範囲も読んで補間するので、隣が 1 つだけの並びに限る（`GpuCompositor` の `State::parts_image`）
            if xs.len() * ys.len() > 2 {
                return None;
            }
            let mut cursors = Vec::new();
            let n = xs.len() * ys.len();
            let (mut on, mut all) = (0, 0);
            for (i, (&(y, ph), &(x, pw))) in ys.iter().flat_map(|y| xs.iter().map(move |x| (y, x))).enumerate() {
                // 一部のタイルだけを GPU で読むときは、範囲ごとに同じくらいの数に分ける
                let part = d.gpu_tiles.map(|k| k * (i + 1) / n - k * i / n);
                let open = |deep| with_gpu_tiles(part, || VideoDecoder::open_gpu_region(&path, (x, y, pw, ph), deep, sink.clone()));
                // 10 ビットの素材は、8 ビットのタイムラインでも 10 ビットのまま読む（`VideoDecoder::open_gpu_shared` と同じ理由）
                let r = open(true).or_else(|_| open(false));
                match r {
                    Ok(mut c) => {
                        c.set_matrix(self.matrix);
                        let (a, b) = c.gpu_tiles();
                        (on, all) = (on + a, all + b);
                        cursors.push((crate::bands::Win { x, y, w: pw, h: ph }, FrameCursor::new(c)));
                    }
                    Err(e) => {
                        eprintln!("{} を範囲に分けて GPU で読めないので、CPU でつないで読みます: {e}", path.display());
                        return None;
                    }
                }
            }
            if let Some(p) = &self.decode {
                p.record(&decoded_name(&path, on, all), on > 0, d.reason.filter(|_| on == 0));
            }
            Some(PartSet { cursors, last_used: 0, time: 0, _lease: d.lease })
        })
    }

    /// GPU の合成で開いた、素材 `media_id` のカーソルが時刻 `t` の続きを読んでいて、合成しない経路（`fast_yuv`）のカーソルはシークが要るか
    fn continues(&self, media_id: &str, t: f64) -> bool {
        let near = |c: &FrameCursor| c.reach(t) < FrameCursor::SEEK;
        self.gpu && self.rgba.get(media_id).is_some_and(|p| p.cursors.iter().any(near)) && !self.yuv.get(media_id).is_some_and(|(c, _)| near(c))
    }

    /// `video` で読んだカーソルを、このフレームでまだ使っていないことにする: 速い経路で読んだフレームが使えず、ふつうの合成で
    /// 同じ素材をもう一度読むとき、別のカーソル（デコーダー）を足さずに、今のフレームをそのまま使う
    pub(crate) fn release(&mut self, media_id: &str) {
        let n = self.frame_no;
        if let Some(p) = self.rgba.get_mut(media_id) {
            p.last_used.iter_mut().filter(|u| **u == n).for_each(|u| *u = n.saturating_sub(1));
        }
    }

    /// `plugin_frame` の、帯に分けた合成では 1 フレームに 1 回だけ作る形（プラグインを同じ時刻で何度も動かさない）。
    /// 先頭は、フレームの中で画像を見分けるための名前
    pub(crate) fn plugin_frame_once(&mut self, media_id: &str, time: f64, still: bool, w: u32, h: u32, fx: &[crate::timeline::PluginFx], peak: f64) -> Result<Option<(String, Arc<RgbaImage>, (u32, u32))>> {
        if !self.banded {
            return Ok(self.plugin_frame(media_id, time, still, w, h, fx, peak)?.map(|(i, s)| (String::new(), Arc::new(i), s)));
        }
        let mut key = format!("{media_id}\u{0}{}", time.to_bits());
        for f in fx {
            key += "\u{0}";
            key += &f.key;
        }
        if let Some(v) = self.plugin_done.get(&key) {
            return Ok(v.clone().map(|(i, s)| (key, i, s)));
        }
        let v = self.plugin_frame(media_id, time, still, w, h, fx, peak)?.map(|(i, s)| (Arc::new(i), s));
        self.plugin_done.insert(key.clone(), v.clone());
        Ok(v.map(|(i, s)| (key, i, s)))
    }

    /// 外部プラグインの映像のエフェクトを掛けた素材の 1 フレーム（RGBA 8 ビット、ストレートアルファ）と、素材の元の大きさ。
    /// CPU の合成でも GPU の合成でも、素材を CPU で RGBA 8 ビットに読んでエフェクトを掛けたこの画像を、静止画と同じ経路で重ねる
    /// （プレビューと書き出しで同じ画像）。プラグインがない・失敗したエフェクトは素通し（エラーは 1 回だけ書く）
    #[allow(clippy::too_many_arguments)]
    /// 素材の 1 フレームに外部プラグインの映像のエフェクトを順に掛ける。10 ビットのタイムラインでは 10 ビット以上の素材・16 ビットの静止画を
    /// 16 ビットのまま渡す（A100）。HDR を理解しないプラグインには、HDR・BT.2020 のタイムラインでも SDR の BT.709 に直して渡し、結果を戻す（A85）。
    /// `peak` はタイムラインの HDR のピーク（nits。プラグインに伝える）
    pub(crate) fn plugin_frame(&mut self, media_id: &str, time: f64, still: bool, w: u32, h: u32, fx: &[crate::timeline::PluginFx], peak: f64) -> Result<Option<(RgbaImage, (u32, u32))>> {
        let Some((img, size)) = self.plugin_source(media_id, time, still, w, h)? else { return Ok(None) };
        Ok(Some((self.plugin_apply(img, size, fx, peak), size)))
    }

    /// 立体の VR を片目ずつ描くとき（`LayerContent::Eye`）の `plugin_frame`: 両目の絵が並んだ素材（並び `eyes`）の、`right` の目の絵だけを渡して
    /// 掛ける（大きさも片目の分）。実体は目ごとに分ける（前のコマを覚えるプラグインが、左右の絵を交互に受け取らないように）。立体でない素材
    /// （`eyes` が `One`）は、どちらの目にも同じ結果を使う。先頭は、フレームの中で画像を見分けるための名前
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn plugin_for_eye(&mut self, media_id: &str, time: f64, still: bool, w: u32, h: u32, fx: &[crate::timeline::PluginFx], peak: f64, eyes: Eyes, right: bool) -> Result<Option<(String, Arc<RgbaImage>, (u32, u32))>> {
        let right = right && eyes != Eyes::One;
        let mut key = format!("{media_id}\u{0}{}\u{0}{right}", time.to_bits());
        for f in fx {
            key += "\u{0}";
            key += &f.key;
        }
        if let Some(v) = self.eye.done.get(&key) {
            return Ok(v.clone().map(|(i, s)| (key, i, s)));
        }
        let v = if eyes == Eyes::One {
            self.plugin_frame(media_id, time, still, w, h, fx, peak)?
        } else {
            let at = (media_id.to_string(), time.to_bits());
            let got = match self.eye.other.take().filter(|o| o.0 == at && o.1 == right) {
                Some(o) => Some((o.2, o.3)),
                None => self.plugin_source(media_id, time, still, w, h)?.map(|(img, size)| {
                    let [mine, other] = [right, !right].map(|r| cut_image(&img, crate::eyes::half(eyes, r, img.width, img.height)));
                    let size = crate::eyes::one_size(eyes, size);
                    self.eye.other = Some((at, !right, other, size));
                    (mine, size)
                }),
            };
            got.map(|(img, size)| {
                let fx: Vec<crate::timeline::PluginFx> =
                    fx.iter().map(|f| crate::timeline::PluginFx { key: format!("{}/{}", f.key, if right { "R" } else { "L" }), seq: crate::eyes::one_size(eyes, f.seq), ..f.clone() }).collect();
                (self.plugin_apply(img, size, &fx, peak), size)
            })
        };
        let v = v.map(|(i, s)| (Arc::new(i), s));
        self.eye.done.insert(key.clone(), v.clone());
        Ok(v.map(|(i, s)| (key, i, s)))
    }

    /// 外部プラグインに渡す素材の 1 フレーム（RGBA）と、素材の元の大きさ
    fn plugin_source(&mut self, media_id: &str, time: f64, still: bool, w: u32, h: u32) -> Result<Option<(lemonteavideo_plugin::Image, (u32, u32))>> {
        self.check_fx();
        let reg = lemonteavideo_plugin::registry::generation();
        if reg != self.fx_reg {
            self.fx_reg = reg;
            // 書き出しは始めたときの一覧のまま（`fix`）
            if self.catalog.is_none() {
                self.fx_inst.clear();
            }
        }
        let frame_no = self.frame_no;
        Ok(Some(if still {
            let s = self.still(media_id, w, h)?;
            let img = if s.deep { lemonteavideo_plugin::Image::rgba16(s.w, s.h, s.data.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect()) } else { lemonteavideo_plugin::Image::rgba8(s.w, s.h, s.data.clone()) };
            (img, self.src_size(media_id))
        } else {
            // 通常の経路（`cursor_for`）と同じく、同じフレームで同じ素材の別の時刻（分割したクリップのあいだのトランジション）には
            // 別のカーソルを使う（1 つのカーソルを前後にシークし直さない。A97）
            // 10 ビットのタイムラインでは、10 ビット以上の素材を RGBA 16 ビットで読む（通常の経路と同じ。A100）
            let fmt = if self.deep {
                let deep = match self.deep_src.get(media_id) {
                    Some(d) => *d,
                    None => {
                        let d = (self.resolve)(media_id).is_some_and(|path| lemonteavideo_media::video::source_is_deep_stream(&path, lemonteavideo_core::split_video_key(media_id).1));
                        self.deep_src.insert(media_id.to_string(), d);
                        d
                    }
                };
                OutFormat::Rgba.with_depth(deep)
            } else {
                OutFormat::Rgba
            };
            // 読む形式ごとにカーソルを分ける（タイムラインの深さを変えたときに 8 ビットのカーソルを使い回さない）
            let pool_key = if fmt.is_deep() { format!("{media_id}#16") } else { media_id.to_string() };
            let mut pool = match self.fx_cursors.remove(&pool_key) {
                Some(p) => p,
                None => {
                    let dec = self.open(media_id, fmt, w, h)?;
                    self.src_size.insert(media_id.to_string(), (dec.width, dec.height));
                    CursorPool::new(FrameCursor::new(dec))
                }
            };
            let i = pool.pick(frame_no, time, || self.open(media_id, fmt, w, h).map(FrameCursor::new));
            let f = i.and_then(|i| {
                Ok(pool.cursors[i].frame_at(time)?.map(|f| {
                    if f.format.is_deep() {
                        lemonteavideo_plugin::Image::rgba16(f.width, f.height, f.data.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect())
                    } else {
                        lemonteavideo_plugin::Image::rgba8(f.width, f.height, f.data.clone())
                    }
                }))
            });
            self.fx_cursors.insert(pool_key, pool);
            let size = self.src_size(media_id);
            let Some(img) = f? else { return Ok(None) };
            (img, size)
        }))
    }

    /// 素材の 1 フレーム `img`（元の大きさは `size`）に、外部プラグインの映像のエフェクトを順に掛ける
    fn plugin_apply(&mut self, mut img: lemonteavideo_plugin::Image, size: (u32, u32), fx: &[crate::timeline::PluginFx], peak: f64) -> RgbaImage {
        let frame_no = self.frame_no;
        // 渡す画像の、素材の元の解像度に対する倍率（プレビューは画面の大きさに縮めて渡す。プラグインは画素の単位の値をこれで換算する）
        let render_scale = if size.0 > 0 { img.width as f64 / size.0 as f64 } else { 1.0 };
        // HDR を理解しないプラグインに渡すときは SDR (BT.709) に直す。続けて同じ扱いのプラグインなら直したまま渡す
        let target = self.target;
        let convert = !target.sdr_passthrough();
        let mut in_sdr = false;
        for f in fx {
            let slot = self.fx_inst.entry(f.key.clone()).or_insert_with(|| (String::new(), None, frame_no));
            slot.2 = frame_no;
            if slot.0 != f.effect.id {
                *slot = (f.effect.id.clone(), None, frame_no);
                match lemonteavideo_plugin::registry::create_video_in(self.catalog.as_deref(), &f.effect) {
                    Ok(v) => slot.1 = Some(v),
                    Err(e) => {
                        if !self.fx_warned.contains_key(&f.key) {
                            let m = tf!("映像のエフェクトを素通しにします ({}): {e}", lemonteavideo_plugin::registry::name_of(&f.effect));
                            eprintln!("{m}");
                            self.fx_warned.insert(f.key.clone(), m);
                        }
                    }
                }
            }
            let Some(inst) = slot.1.as_mut() else { continue };
            let values = f.effect.values_at(f.local);
            let want_sdr = convert && !inst.hdr_aware();
            if want_sdr != in_sdr {
                plugin_color_convert(&mut img, target, want_sdr);
                in_sdr = want_sdr;
            }
            let color = if in_sdr { lemonteavideo_plugin::ColorInfo::default() } else { target.plugin_color(peak) };
            let ctx = lemonteavideo_plugin::VideoCtx { time: f.local, frame_rate: f.fps, sequence_size: f.seq, render_scale, values: &values, text: &f.effect.text, color };
            let before = img.clone();
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| inst.render(&mut img, &ctx))).unwrap_or_else(|_| Err("panic".into()));
            if let Err(e) = r {
                img = before;
                if !self.fx_warned.contains_key(&f.key) {
                    let m = tf!("映像のエフェクトが失敗したので素通しにします ({}): {e}", lemonteavideo_plugin::registry::name_of(&f.effect));
                    eprintln!("{m}");
                    self.fx_warned.insert(f.key.clone(), m);
                }
            }
        }
        if in_sdr {
            plugin_color_convert(&mut img, target, false);
        }
        match img.pixels {
            lemonteavideo_plugin::Pixels::Rgba8(d) => RgbaImage { w: img.width, h: img.height, data: d, deep: false },
            lemonteavideo_plugin::Pixels::Rgba16(d) => RgbaImage { w: img.width, h: img.height, data: d.iter().flat_map(|v| v.to_le_bytes()).collect(), deep: true },
        }
    }

    /// 1 つの素材に開いている動画のカーソルの、いちばん多い数
    #[cfg(test)]
    pub(crate) fn most_cursors(&self) -> usize {
        self.rgba.values().chain(self.fx_cursors.values()).map(|p| p.cursors.len()).max().unwrap_or(0)
    }

    /// 使えずに素通しにしたエフェクト（書き出しの結果に出す）
    pub(crate) fn fx_failures(&self) -> Vec<String> {
        self.fx_warned.values().cloned().collect()
    }

    /// 静止画（RGBA、ストレートアルファ）。HDR のタイムラインと HDR の画像は、タイムラインの色の 16 ビットにする（`still_converted`）
    pub(crate) fn still(&mut self, media_id: &str, w: u32, h: u32) -> Result<Arc<RgbaImage>> {
        let now = self.frame_no;
        if !self.stills.contains_key(media_id) {
            if let Some((img, size)) = self.scoped(|| self.still_converted(media_id, w, h)) {
                self.src_size.insert(media_id.to_string(), size);
                let img = Arc::new(img);
                self.stills.insert(media_id.to_string(), (img.clone(), now));
                return Ok(img);
            }
            let mut dec = self.open(media_id, OutFormat::Rgba, w, h)?;
            self.src_size.insert(media_id.to_string(), (dec.width, dec.height));
            let f = dec.next_frame()?.with_context(|| tf!("画像を読めません: {media_id}"))?;
            self.stills.insert(media_id.to_string(), (Arc::new(RgbaImage { w: f.width, h: f.height, data: f.data, deep: false }), now));
        }
        let (img, last) = self.stills.get_mut(media_id).expect("読んだ静止画");
        *last = now;
        Ok(img.clone())
    }

    /// 静止画を色の情報つきで読み、タイムラインの色（HDR なら PQ / HLG）の 16 ビットにする。SDR の BT.709 のタイムラインの
    /// SDR の画像（と、読めない形式）は None（今までどおり読む）。SDR の画像は白を SDR の白の基準（203 nits）に合わせる
    fn still_converted(&self, media_id: &str, w: u32, h: u32) -> Option<(RgbaImage, (u32, u32))> {
        use lemonteavideo_media::still::{Primaries, Trc};
        let path = (self.resolve)(media_id)?;
        let pass = self.target.sdr_passthrough();
        if pass && !lemonteavideo_media::still::may_be_hdr(&path) {
            return None;
        }
        let s = lemonteavideo_media::still::decode(&path, w, h).ok()?;
        if pass && s.trc == Trc::Sdr && s.primaries == Primaries::Bt709 {
            return None;
        }
        let data = crate::hdr::still_to_rgba16(&s, self.target);
        Some((RgbaImage { w: s.width, h: s.height, data, deep: true }, s.src_size))
    }

    /// 単色（8 ビットの sRGB）をタイムラインの色の 0〜1 の値（ストレートアルファ）に
    pub(crate) fn solid(&self, c: [u8; 4]) -> [f32; 4] {
        let o = crate::hdr::Converter::new(lemonteavideo_media::still::Trc::Sdr, lemonteavideo_media::still::Primaries::Bt709, self.target).convert([c[0], c[1], c[2]].map(|v| v as f64 / 255.0));
        [o[0] as f32, o[1] as f32, o[2] as f32, c[3] as f32 / 255.0]
    }

    /// 素材の元の大きさ（読んだことがなければ (0, 0)）
    pub(crate) fn src_size(&self, media_id: &str) -> (u32, u32) {
        self.src_size.get(media_id).copied().unwrap_or((0, 0))
    }

    /// 素材が SVG か（SVG なら読んだ図形を覚えておく）。SVG は表示する大きさで描き直す（`svg`）
    pub(crate) fn is_svg(&mut self, media_id: &str) -> bool {
        if !self.svgs.contains_key(media_id) {
            let tree = (self.resolve)(media_id).filter(|p| crate::svg::is_svg_path(p)).and_then(|p| crate::svg::load(&p).ok()).map(Arc::new);
            self.svgs.insert(media_id.to_string(), tree);
        }
        self.svgs[media_id].is_some()
    }

    /// SVG を `w` x `h` に収まる大きさで描いた画像（RGBA、ストレートアルファ）。同じ大きさなら前の画像を使う
    pub(crate) fn svg(&mut self, media_id: &str, w: u32, h: u32) -> Result<(String, Arc<RgbaImage>)> {
        let key = format!("{media_id}\u{0}{w}x{h}");
        if let Some(img) = self.svg_imgs.get(&key) {
            return Ok((key, img.clone()));
        }
        let tree = self.svgs.get(media_id).cloned().flatten().with_context(|| tf!("SVG を読めません: {media_id}"))?;
        let mut img = crate::svg::render(&tree, w, h);
        // HDR のタイムライン: SDR の白の基準で載せる（16 ビットに）
        if !self.target.sdr_passthrough() {
            img = RgbaImage { data: crate::hdr::srgb8_to_rgba16(&img.data, self.target), deep: true, ..img };
        }
        let img = Arc::new(img);
        // 大きさを変えるたびに増えるので、素材ごとに最後の 1 枚だけ残す
        self.svg_imgs.retain(|k, _| !k.starts_with(&format!("{media_id}\u{0}")));
        self.svg_imgs.insert(key.clone(), img.clone());
        Ok((key, img))
    }

    /// アニメーションの絵の鍵（同じなら、同じ画素の絵）。`m` はアニメーションの座標 → 出力の画素
    pub(crate) fn animation_key(&self, scene: &lemonteavideo_core::animation::Scene, media: &[(String, (u32, u32))], m: &lemonteavideo_core::animation::Mat, w: u32, h: u32) -> String {
        format!("{:032x}\u{0}{w}x{h}\u{0}{:x?}\u{0}{media:?}\u{0}{}", scene.key, m.map(f64::to_bits), self.epoch)
    }

    /// 字の画像を、絵の中の画像 `key` として使えるようにする。もうあれば false
    pub(crate) fn lend(&mut self, key: String, img: Arc<RgbaImage>) -> bool {
        self.lent.insert(key, img).is_none()
    }

    pub(crate) fn give_back(&mut self) {
        self.lent.clear();
    }

    /// アニメーションの絵を、`w` x `h` の出力に描いたもの（`crate::vector`）。`key`（`animation_key`）が同じ絵は使い回す。見えるものがなければ None
    pub(crate) fn animation(&mut self, key: &str, scene: &lemonteavideo_core::animation::Scene, media: &[(String, (u32, u32))], m: &lemonteavideo_core::animation::Mat, w: u32, h: u32) -> Result<Option<Arc<crate::vector::Picture>>> {
        let now = self.frame_no;
        if let Some(i) = self.animations.iter().position(|(k, ..)| k == key) {
            let mut e = self.animations.remove(i);
            e.2 = now;
            let pic = e.1.clone();
            self.animations.push(e);
            return Ok(pic);
        }
        let sizes = |id: &str| media.iter().find(|(k, _)| k == id).map(|x| x.1);
        let pic = crate::vector::render(scene, m, w, h, true, &sizes, self)?.map(Arc::new);
        // GPU の合成では、送ったテクスチャの方を覚えるので（`gpu::State::pictures`）、このフレームのものだけ残す（帯に分けた合成で使う）
        if self.gpu {
            self.animations.retain(|(.., last)| *last == now);
        }
        let bytes = |p: &Option<Arc<crate::vector::Picture>>| p.as_ref().map_or(0, |p| p.img.data.len());
        let mut total = self.animations.iter().map(|(_, p, _)| bytes(p)).sum::<usize>() + bytes(&pic);
        while total > TEXT_CACHE_BYTES && self.animations.first().is_some_and(|(.., last)| *last < now) {
            total -= bytes(&self.animations.remove(0).1);
        }
        self.animations.push((key.to_string(), pic.clone(), now));
        Ok(pic)
    }

    /// 文字の画像（RGBA、ストレートアルファ）。`st` は出力の解像度に合わせた大きさ。同じ内容は使い回す
    /// 文字の縦の中心のずれ（出力の画素。`v_center` が見た目のときだけ。`TextRenderer::ink_offset_xy`）。同じ内容は使い回す
    pub(crate) fn text_ink_dy(&mut self, text: &str, st: &lemonteavideo_core::TextStyle, xy: [f64; 2]) -> Result<f64> {
        if st.v_center.is_line() {
            return Ok(0.0);
        }
        // 要素の色は関係ない（色が毎フレーム変わる文字でも使い回せるように）
        let key = format!("{text}\u{0}{:?}\u{0}{xy:?}", lemonteavideo_core::TextStyle { parts: Vec::new(), ..st.clone() });
        if let Some(d) = self.ink_dys.get(&key) {
            return Ok(*d);
        }
        if self.ink_dys.len() > 512 {
            self.ink_dys.clear();
        }
        let d = self.text.ink_offset_xy(text, st, xy)?;
        self.ink_dys.insert(key, d);
        Ok(d)
    }

    /// 表示比率 `xy`（[横, 縦]。1 ならそのまま）を掛けた形で描いた文字。`paint` は色送り・グラデーション・2 重の縁取り（`crate::textfx::paint`）。
    /// 毎フレーム変わる画像（色送りの境が途中にある・グラデーションが流れる）は使い回さず、鍵の頭に `LIVE_TEXT` を付ける（GPU も使い回さない）
    pub(crate) fn text_xy(&mut self, text: &str, st: &lemonteavideo_core::TextStyle, xy: [f64; 2], paint: Option<&crate::text::TextPaint>) -> Result<(String, Arc<RgbaImage>)> {
        // HDR のタイムライン: 色をタイムラインの色に（塗りは明るさ `brightness` の nits、縁取り・シャドウは SDR の白の基準）
        let (conv, pconv);
        let (st, paint) = if self.target.sdr_passthrough() {
            (st, paint)
        } else {
            conv = crate::hdr::text_style(st, self.target);
            // 要素のグラデーションも段にならないよう 16 ビットで描く (`TextPaint::deep`)
            let own = st.parts.iter().any(|p| p.gradient.is_some()).then(crate::text::TextPaint::default);
            pconv = paint.or(own.as_ref()).map(|p| crate::hdr::text_paint(p, st.brightness, self.target));
            (&conv, pconv.as_ref())
        };
        let mut key = if xy == [1.0, 1.0] { format!("{text}\u{0}{st:?}") } else { format!("{text}\u{0}{st:?}\u{0}{xy:?}") };
        if let Some(p) = paint {
            key = format!("{key}\u{0}{p:?}");
        }
        if paint.is_some_and(|p| p.is_live()) || crate::text::flows(st) {
            let key = format!("{LIVE_TEXT}{key}");
            if let Some(img) = self.live_texts.get(&key) {
                return Ok((key, img.clone()));
            }
            if self.live_texts.len() >= 16 {
                self.live_texts.clear();
            }
            let img = Arc::new(self.text.render_painted(text, st, xy, paint)?);
            self.live_texts.insert(key.clone(), img.clone());
            return Ok((key, img));
        }
        if !self.texts.contains_key(&key) {
            // 数のほか、大きさの合計でも捨てる
            if self.texts.len() > 512 || self.texts.values().map(|i| i.data.len()).sum::<usize>() > TEXT_CACHE_BYTES {
                self.texts.clear();
            }
            let img = self.text.render_painted(text, st, xy, paint)?;
            self.texts.insert(key.clone(), Arc::new(img));
        }
        let img = self.texts[&key].clone();
        Ok((key, img))
    }

    /// 文字の色の変え方（色送り・グラデーション・2 重の縁取り）。付いていなければ None。`st`・`xy` は描く大きさ（`text_unscaled`）、`k` はクリップの拡大
    pub(crate) fn text_paint(&mut self, text: &str, st: &lemonteavideo_core::TextStyle, xy: [f64; 2], fx: &[lemonteavideo_core::effects::VideoEffect], unit: f64) -> Result<Option<crate::text::TextPaint>> {
        if !crate::textfx::has_paint(fx) {
            return Ok(None);
        }
        let boxes = self.text.line_boxes_xy(text, st, xy)?;
        // 色送りの境は行の字の外の縁取り (と字のはみ出し) まで動かす (行の頭・終わりで縁取りの色が跳ばないように)
        let reach = st.outline_width.max(0.0) * (xy[0].max(1e-4) * xy[1].max(1e-4)).sqrt() + st.size * xy[0] * 0.05 + 1.0;
        // 1 文字ずつ・単語ずつの色送りは、まとまりの区切りで進める
        let steps = match crate::textfx::wipe_steps(fx) {
            Some(kind) => Some(self.text.unit_spans_xy(text, st, kind, xy)?),
            None => None,
        };
        Ok(crate::textfx::paint(fx, boxes, unit, reach, steps.as_deref()).map(|mut p| {
            p.vertical = st.vertical;
            p
        }))
    }

    /// まとまりを 1 つで描くときの色の変え方（`TextPaint::for_unit`。行の向きの長さは描いた画像の幅（縦書きは高さ）で見積もる）
    pub(crate) fn unit_paint(&mut self, p: &crate::text::TextPaint, u_text: &str, st: &lemonteavideo_core::TextStyle, xy: [f64; 2], line: usize, cx: f64, cy: f64) -> Result<crate::text::TextPaint> {
        let (w, h) = self.text.measure_xy(u_text, st, xy)?;
        Ok(p.for_unit(line, cx, cy, if st.vertical { h } else { w } as f64))
    }

    /// まとまりの字の形から求めるもの（粒の行き先・輪郭など。`crate::textshow`）と、その鍵。`paint` は塗りを描く回のもの。
    /// 色には関係しないので、色が毎フレーム変わる文字でも使い回す
    pub(crate) fn glyph_map(&mut self, text: &str, st: &lemonteavideo_core::TextStyle, xy: [f64; 2], paint: Option<&crate::text::TextPaint>) -> Result<(String, Arc<crate::textshow::GlyphMap>)> {
        let shape = lemonteavideo_core::TextStyle { parts: Vec::new(), color: String::new(), outline_color: String::new(), brightness: None, ..st.clone() };
        let key = format!("{text}\u{0}{shape:?}\u{0}{xy:?}\u{0}{:?}\u{0}{}", paint.and_then(|p| p.join), paint.map_or(0.0, |p| p.border));
        if let Some(m) = self.glyph_maps.get(&key) {
            return Ok((key, m.clone()));
        }
        if self.glyph_maps.len() > 512 || self.glyph_maps.values().map(|m| m.bytes()).sum::<usize>() > TEXT_CACHE_BYTES {
            self.glyph_maps.clear();
        }
        let (w, h, fill) = self.text.fill_of(text, st, xy, paint)?;
        let m = Arc::new(crate::textshow::GlyphMap::new(text, w, h, fill, (st.size * (xy[0] * xy[1]).sqrt()) as f32));
        self.glyph_maps.insert(key.clone(), m.clone());
        Ok((key, m))
    }

    /// まとまりのまわりの光の画像（`GlyphMap::glow`）と、その 1 画素が字の画像の何画素か
    fn glow_image(&mut self, key: &str, m: &crate::textshow::GlyphMap, color: [f32; 3], gain: f32) -> (String, Arc<RgbaImage>, f32) {
        let key = format!("glow\u{0}{key}\u{0}{color:?}\u{0}{gain}");
        if let Some(i) = self.texts.get(&key) {
            return (key, i.clone(), m.glow_step());
        }
        let i = Arc::new(m.glow(color, gain));
        self.texts.insert(key.clone(), i.clone());
        (key, i, m.glow_step())
    }

    /// 素材のカーソルを選ぶ。同じ素材の別の時刻が同じフレームで要るとき（トランジションで
    /// 同じ素材の前後が重なる場合）は別のカーソルを使う。
    fn cursor_for(&mut self, media_id: &str, time: f64, w: u32, h: u32, sw: u32, sh: u32) -> Result<usize> {
        let frame_no = self.frame_no;
        let mut pool = match self.rgba.remove(media_id) {
            Some(p) => p,
            None => {
                let dec = self.open_video(media_id, w, h, sw, sh)?;
                self.src_size.insert(media_id.to_string(), (dec.width, dec.height));
                self.paths.insert(media_id.to_string(), (self.resolve)(media_id));
                CursorPool::new(FrameCursor::new(dec))
            }
        };
        let i = pool.pick(frame_no, time, || self.open_video(media_id, w, h, sw, sh).map(FrameCursor::new));
        self.rgba.insert(media_id.to_string(), pool);
        i
    }
}

/// 窓の画像の鍵: 種類・進み具合（ビット）・幅・高さ
type MaskKey = (lemonteavideo_core::TransitionKind, u32, crate::wide::Area);

pub struct Compositor {
    pub w: u32,
    pub h: u32,
    /// 出力 1px あたりのシーケンス座標の倍率（出力幅 / シーケンス幅）。
    /// 位置・文字サイズはシーケンスの解像度で指定されるため、4K のシーケンスを 1080p で書き出す・
    /// 小さくプレビューするときにこの倍率で縮める。
    unit: f64,
    /// 素材を画面に収める枠（出力の画素。ふつうは出力の大きさ。`with_seq_height`、`fit_scale`）
    fit: (f64, f64),
    /// 書き出しの色差の間引き
    chroma: lemonteavideo_core::Chroma,
    /// 書き出しで、透過の面も出す（None なら黒の上に合成したものだけ）
    alpha: Option<AlphaOut>,
    pub(crate) src: Sources,
    canvas: Vec<f32>,
    track: Vec<f32>,
    matte: Vec<f32>,
    /// ガラスが割れるトランジションの割れる前の絵（作業用）
    shard: Vec<f32>,
    /// 飾りのあるトランジションの、窓で切り分ける前の映像（作業用）と、最後に作った窓の画像（種類・進み具合・大きさ。`crate::festive::mask`）
    part: Vec<f32>,
    mask: Option<(MaskKey, Vec<[f32; 3]>)>,
    /// 色補正を掛けるレイヤーを描く画像（作業用）
    grade: Vec<f32>,
    /// 映像のエフェクトの作業用の画像（`crate::fx::run`）
    fxbufs: Vec<Vec<f32>>,
    /// 色補正の表示だけの設定（プレビューのバイパス・キーの表示・分割表示。書き出しでは既定のまま）
    pub view: lemonteavideo_core::grade::GradeView,
    /// 統計: 高速経路を通ったフレーム数 / 合成したフレーム数
    pub fast_frames: u64,
    pub composed_frames: u64,
    /// 計測（秒）: デコード / 描画 / トラックの合成 / 色変換
    pub prof: [f64; 4],
}

impl Compositor {
    /// プレビュー: デコードした素材のフレームをマルチカメラのタイルへ渡す（`crate::tap`）
    pub fn with_tap(mut self) -> Self {
        self.src.tap = true;
        self
    }

    /// `seq_w`: シーケンスの幅（位置・文字サイズの基準）
    pub fn new(w: u32, h: u32, seq_w: u32, hw: bool, resolve: Resolver) -> Self {
        crate::init_threads();
        Compositor {
            w,
            h,
            unit: w as f64 / seq_w.max(1) as f64,
            fit: (w as f64, h as f64),
            chroma: lemonteavideo_core::Chroma::Yuv420,
            alpha: None,
            src: Sources::new(hw, resolve, false),
            canvas: Vec::new(),
            track: Vec::new(),
            matte: Vec::new(),
            shard: Vec::new(),
            part: Vec::new(),
            mask: None,
            grade: Vec::new(),
            fxbufs: Vec::new(),
            view: Default::default(),
            fast_frames: 0,
            composed_frames: 0,
            prof: [0.0; 4],
        }
    }

    /// 素材のファイルの場所が変わった: 次のフレームで、素材をすべて開き直す
    pub fn reopen_media(&mut self) {
        self.src.reopen();
    }

    /// シーケンスの色空間を指定する（RGB での合成と YUV への変換に使う行列。既定は BT.709）
    pub fn with_color(mut self, cs: lemonteavideo_core::ColorSpace) -> Self {
        self.src.matrix = Matrix::of(cs);
        self.src.target = crate::hdr::Target::of(cs);
        self
    }

    /// シーケンスの高さ。出力の縦横比がシーケンスとわずかに違うとき（プレビューの大きさを偶数に丸めたとき）に、
    /// 素材を画面に収める大きさをシーケンスの枠で決める（出力の枠で決めると端が 1〜数画素足りず、透明な所が見えていた）
    pub fn with_seq_height(mut self, seq_h: u32) -> Self {
        self.fit = (self.w as f64, seq_h.max(1) as f64 * self.unit);
        self
    }

    /// 書き出し用: タイムライン（`new` の `seq_w` x `seq_h`）を出力に収める。出力の縦横比がタイムラインと違うときは、
    /// 文字・位置の倍率（`unit`）も素材を収める枠も、タイムラインの全体が収まる倍率にそろえる（左右か上下に黒の帯）。
    /// 幅の倍率だけで文字・位置を伸ばし、素材は出力の枠に収めていたので、縦横比が違うと両者の関係が崩れていた
    pub fn with_seq_box(mut self, seq_h: u32) -> Self {
        (self.unit, self.fit) = seq_box(self.w, self.h, self.unit, seq_h);
        self
    }

    /// 書き出しの色差の間引きを指定する（既定は 4:2:0）
    pub fn with_chroma(mut self, c: lemonteavideo_core::Chroma) -> Self {
        self.chroma = c;
        self
    }

    /// 書き出し用: 素材の映像の処理とプラグインの一覧を、プロジェクト `p` の今のもので固定する（`Sources::fix`）
    pub fn with_fixed_sources(mut self, p: &lemonteavideo_core::Project) -> Self {
        self.src.fix(p);
        self
    }

    /// 書き出しの「デコード」の選び方（素材ごとに GPU と CPU のどちらで読むか）
    pub fn with_decode(mut self, p: Arc<lemonteavideo_media::vram::DecodePolicy>) -> Self {
        self.src.decode = Some(p);
        self
    }

    /// ビット深度を指定する（10 なら 10 ビット以上の素材を 16 ビットで読み、10 ビットの YUV で書き出す。既定は 8）
    pub fn with_depth(mut self, d: lemonteavideo_core::BitDepth) -> Self {
        self.src.deep = d == lemonteavideo_core::BitDepth::Ten;
        self
    }

    /// 書き出しで、YUV の後ろに透過の面も出す
    pub fn with_alpha(mut self, a: Option<AlphaOut>) -> Self {
        self.alpha = a;
        self
    }

    fn yuv_format(&self) -> OutFormat {
        yuv_format(self.chroma).with_depth(self.src.deep)
    }

    /// 単純な場面（全画面の映像 1 本）なら、その素材と時刻
    pub(crate) fn simple(frames: &[TrackFrame]) -> Option<(&str, f64)> {
        let [f] = frames else { return None };
        let [l] = f.layers.as_slice() else { return None };
        if f.matte.is_some() || l.weight < 0.9999 || !is_identity(l.transform.as_ref()) || l.region.is_some() || l.push != 0.0 || l.over.is_some() || !l.reveal.is_empty() || l.color.is_some() || l.key.is_some() || !l.plugins.is_empty() || !l.fx.is_empty() || !l.blend.is_normal() {
            return None;
        }
        match &l.content {
            LayerContent::Media { media_id, time, still: false, .. } => Some((media_id, *time)),
            _ => None,
        }
    }

    /// 書き出し用: YUV（色差は `with_chroma`、8 / 10 ビットは `with_depth`。リミテッドレンジ、行列は色空間）の 1 フレームを `out` に書く。
    /// `with_alpha` なら、その後ろに透過の面（Y と同じ大きさ・深さ）も
    pub fn render_yuv(&mut self, frames: &[TrackFrame], out: &mut Vec<u8>) -> Result<()> {
        self.src.begin_frame();
        self.src.take_evicted();
        let (w, h) = (self.w, self.h);
        out.clear();
        let fmt = self.yuv_format();
        // 透過も出すときは、素材の周りの空きも透明なので、いつも合成する
        if self.alpha.is_none() && fast_yuv(&mut self.src, frames, w, h, self.fit, fmt, out)? {
            self.fast_frames += 1;
            return Ok(());
        }
        self.compose(frames)?;
        let t0 = std::time::Instant::now();
        if let Some(a) = self.alpha {
            if a.straight {
                let mut tmp = std::mem::take(&mut self.track);
                zeroed(&mut tmp, (w * h * 4) as usize)?;
                unmix(&self.canvas, w, h, &mut tmp);
                canvas_to_yuv(&tmp, w, h, out, self.src.matrix, fmt);
                self.track = tmp;
            } else {
                canvas_to_yuv(&self.canvas, w, h, out, self.src.matrix, fmt);
            }
            push_alpha(&self.canvas, w, h, out, a, fmt.is_deep());
        } else {
            canvas_to_yuv(&self.canvas, w, h, out, self.src.matrix, fmt);
        }
        self.prof[3] += t0.elapsed().as_secs_f64();
        self.composed_frames += 1;
        Ok(())
    }

    /// プレビュー用: RGBA8（プリマルチプライド、透明度つき）の 1 フレームを `out` に書く。
    /// 透明な部分はプレビューの市松模様が見えるように残す（書き出しは `render_yuv` で黒の上に合成）
    pub fn render_rgba(&mut self, frames: &[TrackFrame], out: &mut Vec<u8>) -> Result<()> {
        self.src.begin_frame();
        self.src.take_evicted();
        self.compose(frames)?;
        out.clear();
        out.resize((self.w * self.h * 4) as usize, 0);
        out.par_chunks_mut(4).zip(self.canvas.par_chunks(4)).for_each(|(o, c)| {
            let a = c[3].clamp(0.0, 1.0);
            for k in 0..3 {
                o[k] = (c[k].clamp(0.0, a) * 255.0 + 0.5) as u8;
            }
            o[3] = (a * 255.0 + 0.5) as u8;
        });
        Ok(())
    }

    /// 合成して `self.canvas`（プリマルチプライド、黒の背景に合成済み）に結果を置く
    fn compose(&mut self, frames: &[TrackFrame]) -> Result<()> {
        let n = (self.w * self.h * 4) as usize;
        let mut canvas = std::mem::take(&mut self.canvas);
        zeroed(&mut canvas, n)?; // 黒（出力は不透明として扱うのでアルファは使わない）
        for (ti, f) in frames.iter().enumerate() {
            // 中間バッファが要らない場合は直接キャンバスへ:
            // - 一番下のトラック（黒の上なので足し込みと同じ）
            // - レイヤーが 1 つでマットなし（over で重ねる）
            let bm = track_blend(f);
            if f.matte.is_none() && bm == 0 && (ti == 0 || f.layers.len() == 1) {
                let mode = if ti == 0 { Blend::Add } else { Blend::Over };
                for (i, l) in f.layers.iter().enumerate() {
                    // 1 つ目は何もない所に描くので over と同じ（文字のまとまりどうしが重なる所を足し込まない）
                    self.draw_layer(&mut canvas, l, if i == 0 { Blend::Over } else { mode })?;
                }
                continue;
            }
            let mut track = std::mem::take(&mut self.track);
            zeroed(&mut track, n)?;
            for (i, l) in f.layers.iter().enumerate() {
                self.draw_layer(&mut track, l, if i == 0 { Blend::Over } else { Blend::Add })?;
            }
            if let Some((matte_layers, mode)) = &f.matte {
                let mut m = std::mem::take(&mut self.matte);
                zeroed(&mut m, n)?;
                for (i, l) in matte_layers.iter().enumerate() {
                    self.draw_layer(&mut m, l, if i == 0 { Blend::Over } else { Blend::Add })?;
                }
                let mode = *mode;
                let bp = self.src.target.blend_params();
                let on_black = self.src.target.on_black_power();
                track.par_chunks_mut(4 * 1024).zip(m.par_chunks(4 * 1024)).for_each(|(t, mm)| {
                    for (t, mm) in t.chunks_mut(4).zip(mm.chunks(4)) {
                        let k = matte_factor(mm, mode, bp);
                        if mode == MatteMode::LumaPremultiplied {
                            // 色にはもう掛かっている（圧縮の誤差で、透過の値を超えないように）
                            let a = t[3] * k;
                            t[..3].iter_mut().for_each(|v| *v = v.min(a));
                            t[3] = a;
                        } else if mode == MatteMode::LumaOnBlack {
                            // 黒と混ざる前の色に戻す（信号の上限を超えない。GPU の `matted` と同じ式）
                            let (c, a) = (k.powf(on_black), t[3] * k);
                            t[..3].iter_mut().for_each(|v| *v = (*v * c).min(a));
                            t[3] = a;
                        } else {
                            t.iter_mut().for_each(|v| *v *= k);
                        }
                    }
                });
                self.matte = m;
            }
            let t0 = std::time::Instant::now();
            if bm >= lemonteavideo_core::effects::BACKDROP_KNOCKOUT {
                // 下の映像を読む文字（GPU の `fs_blend` の 100 番台と同じ式）
                let (th, soft, dark, bright) = track_backdrop(f, self.src.target);
                let bp = self.src.target.blend_params();
                canvas.par_chunks_mut(4 * 1024).zip(track.par_chunks(4 * 1024)).for_each(|(c, t)| {
                    for (c, t) in c.chunks_mut(4).zip(t.chunks(4)) {
                        let o = lemonteavideo_core::effects::backdrop_px(bm, [c[0], c[1], c[2], c[3]], [t[0], t[1], t[2], t[3]], th, soft, dark, bright, bp);
                        c.copy_from_slice(&o);
                    }
                });
            } else if bm == 0 {
                canvas.par_chunks_mut(4 * 1024).zip(track.par_chunks(4 * 1024)).for_each(|(c, t)| {
                    for (c, t) in c.chunks_mut(4).zip(t.chunks(4)) {
                        let inv = 1.0 - t[3].clamp(0.0, 1.0);
                        for k in 0..4 {
                            c[k] = t[k] + c[k] * inv;
                        }
                    }
                });
            } else {
                // 合成モード（GPU の `fs_blend` と同じ式。タイムラインの SDR の白を 1 として計算する。A83）
                let w = self.src.target.white_signal();
                canvas.par_chunks_mut(4 * 1024).zip(track.par_chunks(4 * 1024)).for_each(|(c, t)| {
                    for (c, t) in c.chunks_mut(4).zip(t.chunks(4)) {
                        let tt = [t[0], t[1], t[2], t[3].clamp(0.0, 1.0)];
                        let o = lemonteavideo_core::effects::blend_px_w(bm, [c[0], c[1], c[2], c[3]], tt, w);
                        c.copy_from_slice(&o);
                    }
                });
            }
            self.prof[2] += t0.elapsed().as_secs_f64();
            self.track = track;
        }
        self.canvas = canvas;
        Ok(())
    }

    /// 飾りのあるトランジションの途中の映像: 別の画像に描いて（エフェクト・色補正も掛けて）から、窓の形で切り分けて重ねる（`crate::festive`）
    fn draw_reveal(&mut self, dst: &mut [f32], l: &Layer, mode: Blend) -> Result<()> {
        let Some((r, rest)) = l.reveal.split_last() else { return Ok(()) };
        let (w, h) = (self.w, self.h);
        let inner = Layer { reveal: rest.to_vec(), ..l.clone() };
        let area = crate::wide::Area::of(r.view, w, h);
        let s = crate::festive::scene(r.kind, r.p, &area);
        // 次の映像が画面をすっかり覆ったら、前の映像は描かず、次の映像はそのまま描く
        if s.done && s.gain == [1.0, 1.0] {
            return if r.incoming { self.draw_layer(dst, &inner, mode) } else { Ok(()) };
        }
        let mut tmp = std::mem::take(&mut self.part);
        zeroed(&mut tmp, (w * h * 4) as usize)?;
        let res = self.draw_layer(&mut tmp, &inner, Blend::Over);
        if res.is_ok() && crate::stage::mixes(r.kind) {
            // 万華鏡・水彩: 映像そのものを変えて足す
            let t = crate::stage::stage(r.kind, r.p, &area, &crate::decor::Tone::of(self.src.target));
            dst.par_chunks_mut(4 * w as usize).enumerate().for_each(|(y, row)| {
                for (x, d) in row.chunks_mut(4).enumerate() {
                    let c = crate::stage::mix_px(&t, x as f32 + 0.5, y as f32 + 0.5, r.incoming, |x, y| pick(&tmp, w, h, x, y));
                    if c[3] > 0.0 {
                        put(d, c, mode);
                    }
                }
            });
        } else if res.is_ok() {
            // 窓の画像は、前後の映像で同じものを使う
            let key = (r.kind, r.p.to_bits(), area);
            if self.mask.as_ref().is_none_or(|m| m.0 != key) {
                self.mask = Some((key, crate::festive::mask(&s, w, h)));
            }
            let m = &self.mask.as_ref().unwrap().1;
            let (n, src) = (w as usize, &tmp);
            let gain = s.gain[r.incoming as usize];
            dst.par_chunks_mut(4 * n).enumerate().for_each(|(y, row)| {
                for (x, d) in row.chunks_mut(4).enumerate() {
                    let c = crate::festive::reveal_px(src, &m[y * n + x], n, h as usize, x, y, r.incoming, gain);
                    if c[3] != 0.0 || c[0] != 0.0 || c[1] != 0.0 || c[2] != 0.0 {
                        put(d, c, mode);
                    }
                }
            });
        }
        self.part = tmp;
        res
    }

    fn draw_layer(&mut self, dst: &mut [f32], l: &Layer, mode: Blend) -> Result<()> {
        if !l.reveal.is_empty() {
            return self.draw_reveal(dst, l, mode);
        }
        let prog = post_program(l, self.w, self.h, self.unit, self.src.target);
        // プッシュのずらし: エフェクトがなければ変形の x に足して描く（エフェクトがあれば、掛けた結果をずらす。A106）
        if l.push != 0.0 && prog.is_none() {
            return self.draw_layer(dst, &pushed(l), mode);
        }
        // 映像のエフェクト: 別の画像に描いて（クロマキー・色補正も掛けて）から、エフェクトのプログラムを描いて重ねる。
        // トランジションの幾何（ワイプの見える範囲・プッシュのずらし・ガラスの破片）は、エフェクトを掛けた結果に掛ける（A106）
        if let Some(prog) = prog {
            let inner = fx_inner(l);
            let l_in = inner.as_ref().unwrap_or(l);
            let n = (self.w * self.h * 4) as usize;
            let mut bufs = std::mem::take(&mut self.fxbufs);
            if bufs.is_empty() {
                bufs.push(Vec::new());
            }
            let mut b0 = std::mem::take(&mut bufs[0]);
            zeroed(&mut b0, n)?;
            let r = self.draw_content(&mut b0, l_in, Blend::Over);
            if r.is_ok() {
                let g = layer_program(&self.view, l);
                let g = g.as_deref().filter(|p| !p.is_identity());
                let k = l.key;
                let w = self.w as usize;
                let size = [self.w as f32, self.h as f32];
                if g.is_some() || k.is_some() {
                    b0.par_chunks_mut(4 * w).enumerate().for_each(|(y, row)| {
                        row.chunks_mut(4).enumerate().for_each(|(x, c)| c.copy_from_slice(&filter_px([c[0], c[1], c[2], c[3]], k.as_ref(), g, [x as f32 + 0.5, y as f32 + 0.5], size)))
                    });
                }
                bufs[0] = b0;
                crate::fx::run(&prog, &mut bufs, self.w, self.h);
                let res = &bufs[prog.result as usize];
                match l.over {
                    Some(p) => draw_over(dst, res, self.w, self.h, p, self.src.target),
                    // ワイプの見える範囲・プッシュのずらし: 結果を置き直す（GPU の `draw_image` と同じ）
                    None if l.region.is_some() || l.push != 0.0 => draw_image(dst, self.w, self.h, &F32(res), self.w, self.h, result_placement(l, self.unit, self.w, self.h), 1.0, mode, l.region),
                    None => dst.par_chunks_mut(4 * w).zip(res.par_chunks(4 * w)).for_each(|(d, t)| {
                        for (d, t) in d.chunks_mut(4).zip(t.chunks(4)) {
                            if t[3] != 0.0 || t[0] != 0.0 || t[1] != 0.0 || t[2] != 0.0 {
                                put(d, [t[0], t[1], t[2], t[3]], mode);
                            }
                        }
                    }),
                }
            } else {
                bufs[0] = b0;
            }
            self.fxbufs = bufs;
            return r;
        }
        // クロマキー・色補正: 別の画像に描いてから 1 画素ずつ掛けて重ねる（ガラスが割れるときは掛けてから破片にする）
        // 足し込むレイヤー（トランジションの相手）の文字のまとまりも、別の画像にまとめてから足す（重なる所を足し込まない）
        if l.color.is_some() || l.key.is_some() || (mode == Blend::Add && text_units(l)) {
            let n = (self.w * self.h * 4) as usize;
            let mut tmp = std::mem::take(&mut self.grade);
            zeroed(&mut tmp, n)?;
            let r = self.draw_content(&mut tmp, l, Blend::Over);
            if r.is_ok() {
                let g = layer_program(&self.view, l);
                let g = g.as_deref().filter(|p| !p.is_identity());
                let k = l.key;
                let (w, h) = (self.w as usize, self.h as usize);
                let size = [w as f32, h as f32];
                match l.over {
                    Some(p) => {
                        tmp.par_chunks_mut(4 * w).enumerate().for_each(|(y, row)| {
                            row.chunks_mut(4).enumerate().for_each(|(x, c)| c.copy_from_slice(&filter_px([c[0], c[1], c[2], c[3]], k.as_ref(), g, [x as f32 + 0.5, y as f32 + 0.5], size)))
                        });
                        draw_over(dst, &tmp, self.w, self.h, p, self.src.target);
                    }
                    None => dst.par_chunks_mut(4 * w).zip(tmp.par_chunks(4 * w)).enumerate().for_each(|(y, (d, t))| {
                        for (x, (d, t)) in d.chunks_mut(4).zip(t.chunks(4)).enumerate() {
                            if t[3] != 0.0 || t[0] != 0.0 || t[1] != 0.0 || t[2] != 0.0 {
                                put(d, filter_px([t[0], t[1], t[2], t[3]], k.as_ref(), g, [x as f32 + 0.5, y as f32 + 0.5], size), mode);
                            }
                        }
                    }),
                }
                let _ = h;
            }
            self.grade = tmp;
            return r;
        }
        // ガラスが割れる: 別の画像に描いてから、破片にして over で重ねる
        if let Some(p) = l.over {
            let n = (self.w * self.h * 4) as usize;
            let mut tmp = std::mem::take(&mut self.shard);
            zeroed(&mut tmp, n)?;
            let r = self.draw_content(&mut tmp, l, Blend::Over);
            if r.is_ok() {
                draw_over(dst, &tmp, self.w, self.h, p, self.src.target);
            }
            self.shard = tmp;
            return r;
        }
        self.draw_content(dst, l, mode)
    }

    /// グループの中身を、別のキャンバス（`w` x `h`）で合成したもの
    fn nested_canvas(&mut self, frames: &[TrackFrame], w: u32, h: u32, unit: f64, fit: (f64, f64)) -> Result<Vec<f32>> {
        let saved = (std::mem::take(&mut self.canvas), std::mem::take(&mut self.track), std::mem::take(&mut self.matte), self.w, self.h, self.unit, self.fit);
        (self.w, self.h, self.unit, self.fit) = (w, h, unit, fit);
        let r = self.compose(frames);
        let inner = std::mem::replace(&mut self.canvas, saved.0);
        self.track = saved.1;
        self.matte = saved.2;
        (self.w, self.h, self.unit, self.fit) = (saved.3, saved.4, saved.5, saved.6);
        r.map(|()| inner)
    }

    /// VR の映像 `inner`（素材・グループ。元の大きさ `size`）を読んで、`p` で描く。何も映らなければ描かない
    /// `eye`: 片目ずつ描くとき（`draw_eye`）の、プラグインに渡す素材の両目の並び（立体でなければ `One`）と、右目か
    fn vr_picture(&mut self, inner: &LayerContent, size: (u32, u32), l: &Layer, eye: Option<(Eyes, bool)>, mut p: impl PaintVr) -> Result<()> {
        let img = |p: &mut dyn FnMut(u32, u32, bool, &[u8]), iw: u32, ih: u32, deep: bool, data: &[u8]| p(iw, ih, deep, data);
        let mut paint = |iw: u32, ih: u32, deep: bool, data: &[u8]| {
            if deep {
                p.paint(iw, ih, |i| Rgba16(data).get(i));
            } else {
                p.paint(iw, ih, |i| Rgba8(data).get(i));
            }
        };
        let (bw, bh) = crate::vrview::read_box(size);
        match inner {
            LayerContent::Media { media_id, time, still, .. } if !l.plugins.is_empty() => {
                let i = match eye {
                    Some((eyes, right)) => self.src.plugin_for_eye(media_id, *time, *still, bw, bh, &l.plugins, l.grade_ctx.hdr_peak, eyes, right)?.map(|(_, i, _)| i),
                    None => self.src.plugin_frame(media_id, *time, *still, bw, bh, &l.plugins, l.grade_ctx.hdr_peak)?.map(|(i, _)| Arc::new(i)),
                };
                if let Some(i) = i {
                    img(&mut paint, i.w, i.h, i.deep, &i.data);
                }
            }
            LayerContent::Media { media_id, still: true, .. } => {
                let i = self.src.still(media_id, bw, bh)?;
                img(&mut paint, i.w, i.h, i.deep, &i.data);
            }
            LayerContent::Media { media_id, time, .. } => {
                let t0 = std::time::Instant::now();
                let (_, _, frame) = self.src.video(media_id, *time, bw, bh, 1, 1)?;
                let t1 = std::time::Instant::now();
                if let Some(f) = frame {
                    img(&mut paint, f.width, f.height, f.format.is_deep(), &f.data);
                }
                self.prof[0] += (t1 - t0).as_secs_f64();
                self.prof[1] += t1.elapsed().as_secs_f64();
            }
            LayerContent::Nested { frames, width, height } => {
                let inner = self.nested_canvas(frames, *width, *height, 1.0, (*width as f64, *height as f64))?;
                p.paint(*width, *height, |i| F32(&inner).get(i));
            }
            _ => {}
        }
        Ok(())
    }

    /// 両目の絵が並んだ `inner` の、`right` の目の分だけを描く（`LayerContent::Eye`。この画面は片目の分の大きさ）。GPU の `draw_eye` と同じ
    #[allow(clippy::too_many_arguments)]
    fn draw_eye(&mut self, dst: &mut [f32], l: &Layer, inner: &LayerContent, eyes: Eyes, right: bool, opacity: f32, mode: Blend) -> Result<()> {
        let (w, h, unit) = (self.w, self.h, self.unit);
        let (kx, ky) = crate::eyes::grid(eyes);
        // 両目の分の画面の大きさと、素材を収める枠
        let (fw, fh) = (w * kx, h * ky);
        let fit = (self.fit.0 * kx as f64, self.fit.1 * ky as f64);
        if let LayerContent::Sphere { inner, map, view, onto, size } = inner {
            let crate::sphere::Map::Screen { canvas, .. } = map else {
                let (view, cut) = crate::sphere::for_plugins(view, l);
                return self.vr_picture(inner, *size, l, Some((cut, right)), Globe { dst, w, view: &view, onto: *onto, full: (fw, fh), eye: Some(right), opacity, add: mode == Blend::Add });
            };
            let LayerContent::Nested { frames, .. } = &**inner else { return Ok(()) };
            let (iw, ih) = crate::sphere::texture(view, *onto, *canvas, *size, fw, fh);
            let img = self.nested_canvas(frames, iw, ih, iw as f64 / size.0.max(1) as f64, (iw as f64, ih as f64))?;
            for s in crate::sphere::eye_shots(right, *map, view, *onto, *size, fw, fh, iw, ih) {
                crate::sphere::draw(dst, w, iw, |i| F32(&img).get(i), &s, opacity, mode == Blend::Add);
            }
            return Ok(());
        }
        // 片目の分の絵（`hw` x `hh`。元の大きさ `size`）を、この画面に収めて置く
        let own = self.fit;
        let place = |hw: u32, hh: u32, size: (u32, u32)| {
            let fs = fit_scale(own, hw, hh, size);
            placement(l.transform.as_ref(), fs.0, 0.0, 0.0, unit, w, h).stretch_y(fs.1)
        };
        // 両目の分の画像（`iw` x `ih`。元の大きさ `size`）から
        let mut paint = |data: &[u8], deep: bool, iw: u32, ih: u32, size: (u32, u32)| {
            let at = crate::eyes::half(eyes, right, iw, ih);
            let p = place(at[2], at[3], crate::eyes::one_size(eyes, size));
            if deep {
                draw_image(dst, w, h, &Half::new(&Rgba16(data), iw, at), at[2], at[3], p, opacity, mode, l.region);
            } else {
                draw_image(dst, w, h, &Half::new(&Rgba8(data), iw, at), at[2], at[3], p, opacity, mode, l.region);
            }
        };
        match inner {
            LayerContent::Media { media_id, time, still, native } if !l.plugins.is_empty() && !self.src.is_svg(media_id) => {
                let (bw, bh) = decode_box(fw, fh, *native);
                if let Some((_, img, size)) = self.src.plugin_for_eye(media_id, *time, *still, bw, bh, &l.plugins, l.grade_ctx.hdr_peak, eyes, right)? {
                    let p = place(img.w, img.h, size);
                    if img.deep {
                        draw_image(dst, w, h, &Rgba16(&img.data), img.w, img.h, p, opacity, mode, l.region);
                    } else {
                        draw_image(dst, w, h, &Rgba8(&img.data), img.w, img.h, p, opacity, mode, l.region);
                    }
                }
            }
            LayerContent::Media { media_id, still: true, native, .. } => {
                let (img, size) = if self.src.is_svg(media_id) {
                    let (bw, bh) = svg_box(fw, fh, l.transform.as_ref());
                    (self.src.svg(media_id, bw, bh)?.1, (0, 0))
                } else {
                    let (bw, bh) = still_box(fw, fh, *native);
                    (self.src.still(media_id, bw, bh)?, self.src.src_size(media_id))
                };
                paint(&img.data, img.deep, img.w, img.h, size);
            }
            LayerContent::Media { media_id, time, native, .. } => {
                let (bw, bh) = decode_box(fw, fh, *native);
                if let (_, size, Some(f)) = self.src.video(media_id, *time, bw, bh, fw, fh)? {
                    paint(&f.data, f.format.is_deep(), f.width, f.height, size);
                }
            }
            LayerContent::Nested { frames, width, height } => {
                let k = nested_scale(fit, unit, *width, *height, l.transform.as_ref());
                let (nw, nh) = ((((*width as f64 * k) as u32) & !1).max(2), (((*height as f64 * k) as u32) & !1).max(2));
                let img = self.nested_canvas(frames, nw, nh, k, (*width as f64 * k, *height as f64 * k))?;
                let at = crate::eyes::half(eyes, right, nw, nh);
                let p = place(at[2], at[3], crate::eyes::one_size(eyes, (*width, *height)));
                draw_image(dst, w, h, &Half::new(&F32(&img), nw, at), at[2], at[3], p, opacity, mode, l.region);
            }
            _ => {}
        }
        Ok(())
    }

    fn draw_content(&mut self, dst: &mut [f32], l: &Layer, mode: Blend) -> Result<()> {
        let opacity = l.transform.as_ref().map(|t| t.opacity as f32).unwrap_or(1.0) * l.weight;
        if opacity <= 0.0 {
            return Ok(());
        }
        let (w, h, unit) = (self.w, self.h, self.unit);
        match &l.content {
            LayerContent::Solid(c) => {
                // 単色（黒・白を経由するトランジションなど）もタイムラインの色に（HDR の白は SDR の白の基準）
                let c = self.src.solid(*c);
                let a = c[3] * opacity;
                let px = [c[0] * a, c[1] * a, c[2] * a, a];
                dst.par_chunks_mut(4 * 1024).for_each(|d| d.chunks_mut(4).for_each(|d| put(d, px, mode)));
            }
            // 飾りのあるトランジションの光と粒（いつも over で重ねる）
            LayerContent::Decor { kind, p, view } => crate::festive::draw(dst, w, h, &crate::festive::scene(*kind, *p, &crate::wide::Area::of(*view, w, h)), &crate::decor::Tone::of(self.src.target)),
            // 外部プラグインの映像のエフェクトの付いた素材（SVG は除く）: エフェクトを掛けた画像を静止画と同じように重ねる
            LayerContent::Media { media_id, time, still, native } if !l.plugins.is_empty() && !self.src.is_svg(media_id) => {
                let (bw, bh) = decode_box(w, h, *native);
                if let Some((img, size)) = self.src.plugin_frame(media_id, *time, *still, bw, bh, &l.plugins, l.grade_ctx.hdr_peak)? {
                    let fs = fit_scale(self.fit, img.w, img.h, size);
                    let p = placement(l.transform.as_ref(), fs.0, 0.0, 0.0, unit, w, h).stretch_y(fs.1);
                    if img.deep {
                        draw_image(dst, w, h, &Rgba16(&img.data), img.w, img.h, p, opacity, mode, l.region);
                    } else {
                        draw_image(dst, w, h, &Rgba8(&img.data), img.w, img.h, p, opacity, mode, l.region);
                    }
                }
            }
            LayerContent::Media { media_id, time: _, still: true, native } => {
                // SVG は表示する大きさで描き直す（拡大しても粗くならない）
                let (img, size) = if self.src.is_svg(media_id) {
                    let (bw, bh) = svg_box(w, h, l.transform.as_ref());
                    (self.src.svg(media_id, bw, bh)?.1, (0, 0))
                } else {
                    let (bw, bh) = still_box(w, h, *native);
                    (self.src.still(media_id, bw, bh)?, self.src.src_size(media_id))
                };
                // 静止画は画面に収まる大きさが基準
                let fs = fit_scale(self.fit, img.w, img.h, size);
                let p = placement(l.transform.as_ref(), fs.0, 0.0, 0.0, unit, w, h).stretch_y(fs.1);
                if img.deep {
                    draw_image(dst, w, h, &Rgba16(&img.data), img.w, img.h, p, opacity, mode, l.region);
                } else {
                    draw_image(dst, w, h, &Rgba8(&img.data), img.w, img.h, p, opacity, mode, l.region);
                }
            }
            LayerContent::Media { media_id, time, still: false, native } => {
                let t0 = std::time::Instant::now();
                let (bw, bh) = decode_box(w, h, *native);
                let (_, size, frame) = self.src.video(media_id, *time, bw, bh, w, h)?;
                let t1 = std::time::Instant::now();
                if let Some(f) = frame {
                    // 動画はデコード時に画面に収まる大きさにしてある（縦横は偶数に丸めてあるので、元の縦横比に戻して置く）
                    let fs = fit_scale(self.fit, f.width, f.height, size);
                    let p = placement(l.transform.as_ref(), fs.0, 0.0, 0.0, unit, w, h).stretch_y(fs.1);
                    if f.format.is_deep() {
                        draw_image(dst, w, h, &Rgba16(&f.data), f.width, f.height, p, opacity, mode, l.region);
                    } else {
                        draw_image(dst, w, h, &Rgba8(&f.data), f.width, f.height, p, opacity, mode, l.region);
                    }
                }
                self.prof[0] += (t1 - t0).as_secs_f64();
                self.prof[1] += t1.elapsed().as_secs_f64();
            }
            LayerContent::Nested { frames, width, height } => {
                // 別のキャンバスで合成してから、1 枚の画像として重ねる（位置・大きさ・不透明度・トランジションが効く）。
                // ネストしたシーケンスの解像度・縦横比が違う場合は、映像と同じく画面に収まる大きさを基準にする。
                // ネストの解像度どおりの大きさ（拡大 100%）の方が大きければ、その大きさで合成する（拡大してぼやけないように）
                let k = nested_scale(self.fit, unit, *width, *height, l.transform.as_ref());
                let (nw, nh) = ((((*width as f64 * k) as u32) & !1).max(2), (((*height as f64 * k) as u32) & !1).max(2));
                let inner = self.nested_canvas(frames, nw, nh, k, (*width as f64 * k, *height as f64 * k))?;
                // 中の合成結果（プリマルチプライドの f32）をそのまま重ねる（8 ビットに丸めない。GPU の合成と同じ）。
                // 中の画像は偶数に丸めた大きさなので、グループの縦横比に戻して置く
                let fs = fit_scale(self.fit, nw, nh, (*width, *height));
                draw_image(dst, w, h, &F32(&inner), nw, nh, placement(l.transform.as_ref(), fs.0, 0.0, 0.0, unit, w, h).stretch_y(fs.1), opacity, mode, l.region);
            }
            LayerContent::Vr { inner, view, size } => self.vr_picture(inner, *size, l, None, Reframe { dst, w, h, view, opacity })?,
            LayerContent::Eye { inner, eyes, right } => self.draw_eye(dst, l, inner, *eyes, *right, opacity, mode)?,
            LayerContent::Sphere { inner, map: map @ crate::sphere::Map::Screen { canvas, .. }, view, onto, size } => {
                // 平らな絵: 枠の広さを別のキャンバスで合成してから、空間に浮かぶ画面として貼る
                let LayerContent::Nested { frames, .. } = &**inner else { return Ok(()) };
                let (iw, ih) = crate::sphere::texture(view, *onto, *canvas, *size, w, h);
                let img = self.nested_canvas(frames, iw, ih, iw as f64 / size.0.max(1) as f64, (iw as f64, ih as f64))?;
                for s in crate::sphere::shots(*map, view, *onto, *size, w, h, iw, ih) {
                    crate::sphere::draw(dst, w, iw, |i| F32(&img).get(i), &s, opacity, mode == Blend::Add);
                }
            }
            LayerContent::Sphere { inner, view, onto, size, .. } => self.vr_picture(inner, *size, l, None, Globe { dst, w, view, onto: *onto, full: (w, h), eye: None, opacity, add: mode == Blend::Add })?,
            LayerContent::Animation { scene, media } => {
                let m = animation_matrix(scene, l, self.fit, unit, w, h);
                let key = self.src.animation_key(scene, media, &m, w, h);
                if let Some(pic) = self.src.animation(&key, scene, media, &m, w, h)? {
                    let (img, p) = (&pic.img, pic.place());
                    if img.deep {
                        draw_image(dst, w, h, &Rgba16(&img.data), img.w, img.h, p, opacity, mode, l.region);
                    } else {
                        draw_image(dst, w, h, &Rgba8(&img.data), img.w, img.h, p, opacity, mode, l.region);
                    }
                }
            }
            LayerContent::Text { text, style } if crate::textfx::unit_kind(&l.fx).is_some() => {
                // 文字のアニメーション・パス: まとまりごとに描いて置く（GPU の合成と同じ置き方。`text_unit_draws`）
                let UnitDraws { back, items, front } = text_unit_draws(&mut self.src, text, style, l, unit, w, h)?;
                let tone = crate::decor::Tone::of(self.src.target);
                crate::decor::draw(dst, w, h, &back, &tone, l.region);
                for (_, img, p, op, region, over) in items {
                    let blend = if over { Blend::Over } else { mode };
                    if img.deep {
                        draw_image(dst, w, h, &Rgba16(&img.data), img.w, img.h, p, opacity * op, blend, region);
                    } else {
                        draw_image(dst, w, h, &Rgba8(&img.data), img.w, img.h, p, opacity * op, blend, region);
                    }
                }
                crate::decor::draw(dst, w, h, &front, &tone, l.region);
            }
            LayerContent::Text { text, style } => {
                // 文字は出力の解像度で描く（縮小した画像を拡大しないので常にくっきり）
                // 拡大は使わず大きさに繰り入れて描く（引き伸ばしてぼやけないように。`Clip::fold_text_scale`）
                let (st, tf, xy) = text_unscaled(style, l.transform.as_ref(), unit);
                if xy[0] <= 0.0 || xy[1] <= 0.0 {
                    return Ok(());
                }
                let k = l.transform.as_ref().map(|t| t.scale).filter(|s| *s > 0.0).unwrap_or(1.0);
                let paint = self.src.text_paint(text, &st, xy, &l.fx, unit * k)?;
                let (_, img) = self.src.text_xy(text, &st, xy, paint.as_ref())?;
                let p = placement(tf.as_ref(), 1.0, style.x, style.y, unit, w, h).ink_shift(self.src.text_ink_dy(text, &st, xy)?);
                if img.deep {
                    draw_image(dst, w, h, &Rgba16(&img.data), img.w, img.h, p, opacity, mode, l.region);
                } else {
                    draw_image(dst, w, h, &Rgba8(&img.data), img.w, img.h, p, opacity, mode, l.region);
                }
            }
        }
        Ok(())
    }
}

/// 確認用: 環境変数 `LEMONTEAVIDEO_FRAME_LOG=1` で、合成に渡す素材の絵ごとに 1 行（素材・時刻・中身のハッシュ・明るさの平均）を
/// 標準エラー出力に書く。書き出した絵がおかしいとき、デコードと合成のどちらの問題かを分ける
fn frame_log() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("LEMONTEAVIDEO_FRAME_LOG").is_some_and(|v| v == "1"))
}

fn log_frame(media_id: &str, time: f64, f: Option<&lemonteavideo_media::video::Frame>) {
    use std::hash::Hasher;
    let Some(f) = f else {
        eprintln!("FRAME {media_id} {time:.4} none");
        return;
    };
    // DefaultHasher::new() の鍵は決まっているので、同じ中身なら実行ごとに同じ値になる
    let mut h = std::collections::hash_map::DefaultHasher::new();
    h.write(&f.data);
    // 先頭の面（Y か RGBA）の平均
    let b = f.format.sample_bytes();
    let n = (f.width as usize * f.height as usize * b * if f.format.is_rgba() { 4 } else { 1 }).min(f.data.len());
    let sum: u64 = f.data[..n].chunks_exact(b).map(|c| if b == 1 { c[0] as u64 } else { u16::from_le_bytes([c[0], c[1]]) as u64 }).sum();
    let (key, hash) = (format!("{media_id} {time:.4}"), format!("{:016x}", h.finish()));
    let odd = if frame_ref().is_some_and(|r| r.odd(&key, &hash, f)) { format!(" ODD{}", black_part(f)) } else { String::new() };
    eprintln!("FRAME {key} pts={:.4} {}x{} {:?} hash={hash} mean={:.2}{odd}", f.pts_secs, f.width, f.height, f.format, sum as f64 / (n / b).max(1) as f64);
}

/// `log_frame` で比べる正しい絵。環境変数 `LEMONTEAVIDEO_FRAME_REF=<ファイル>`（1 行に「素材 時刻 ハッシュ」）で指定する
struct FrameRef {
    right: std::collections::HashMap<String, String>,
    /// 中身の違う絵を書くフォルダ（一覧の隣の odd）
    dir: std::path::PathBuf,
}

fn frame_ref() -> Option<&'static FrameRef> {
    static REF: std::sync::OnceLock<Option<FrameRef>> = std::sync::OnceLock::new();
    REF.get_or_init(|| {
        let path = std::path::PathBuf::from(std::env::var_os("LEMONTEAVIDEO_FRAME_REF")?);
        let text = std::fs::read_to_string(&path).ok()?;
        let right = text.lines().filter_map(|l| l.trim().rsplit_once(' ')).map(|(k, h)| (k.to_string(), h.to_string())).collect();
        Some(FrameRef { right, dir: path.with_file_name("odd") })
    })
    .as_ref()
}

impl FrameRef {
    /// 絵 `f`（`key` = 素材と時刻）が一覧と違うか。違えば、中身（YUV の値の並び）をファイルに書く（多すぎないように 24 枚まで）
    fn odd(&self, key: &str, hash: &str, f: &lemonteavideo_media::video::Frame) -> bool {
        let odd = self.right.get(key).is_some_and(|r| r != hash);
        if odd && std::fs::create_dir_all(&self.dir).is_ok() && std::fs::read_dir(&self.dir).map_or(0, |d| d.count()) < 24 {
            let _ = std::fs::write(self.dir.join(format!("{}_{hash}_{}x{}.yuv", key.replace(' ', "_"), f.width, f.height)), &f.data);
        }
        odd
    }
}

/// `log_frame` で中身の違った絵の、真っ黒な所の印。GPU がまだ絵を描いていない所は、0 か、背景の黒（8 ビットで 16・128）のまま残る。
/// 面（Y = 明るさ、C = 色差）と値ごとの、画素の数・列と行の範囲（64 より少なければ書かない）
fn black_part(f: &lemonteavideo_media::video::Frame) -> String {
    if f.format.is_rgba() || f.data.is_empty() {
        return String::new();
    }
    let (w, h, b) = (f.width as usize, f.height as usize, f.format.sample_bytes());
    let (dx, dy) = f.format.chroma_div();
    let (cw, ch) = (w / dx, h / dy);
    let (u, v) = (w * h, w * h + cw * ch);
    // 8 ビットにした値。10 ビットの途中の値は 255
    let at = |i: usize| match b {
        1 => f.data[i],
        _ => match u16::from_le_bytes([f.data[i * 2], f.data[i * 2 + 1]]) {
            v if v % 4 == 0 => (v / 4) as u8,
            _ => 255,
        },
    };
    let mut o = String::new();
    for (name, w, h, hit) in [
        ("Y0", w, h, &(|i| at(i) == 0) as &dyn Fn(usize) -> bool),
        ("Y16", w, h, &|i| at(i) == 16),
        ("C0", cw, ch, &|i| at(u + i) == 0 && at(v + i) == 0),
        ("C128", cw, ch, &|i| at(u + i) == 128 && at(v + i) == 128),
    ] {
        // 画素の数・左・右・上・下
        let mut r = (0usize, usize::MAX, 0usize, usize::MAX, 0usize);
        for i in (0..w * h).filter(|i| hit(*i)) {
            let (x, y) = (i % w, i / w);
            r = (r.0 + 1, r.1.min(x), r.2.max(x), r.3.min(y), r.4.max(y));
        }
        if r.0 >= 64 {
            o += &format!(" {name}={},x{}-{},y{}-{}", r.0, r.1, r.2, r.3, r.4);
        }
    }
    o
}

/// まとまりごとに描く文字（アニメーション・パス）のレイヤーか
pub(crate) fn text_units(l: &Layer) -> bool {
    matches!(l.content, LayerContent::Text { .. }) && crate::textfx::unit_kind(&l.fx).is_some()
}

/// 文字を描く書式（出力の解像度の大きさ）と、拡大・表示比率を除いた変形と、表示比率 [横, 縦]。
/// 変形の拡大は大きさ・縁取り・シャドウに繰り入れ、表示比率は文字（グリフ）を描くときの横・縦の倍率にする（描いた画像を引き伸ばさない）
pub(crate) fn text_unscaled(style: &lemonteavideo_core::TextStyle, t: Option<&Transform>, unit: f64) -> (lemonteavideo_core::TextStyle, Option<Transform>, [f64; 2]) {
    let k = t.map(|t| t.scale).filter(|s| *s > 0.0).unwrap_or(1.0);
    let xy = t.map_or([1.0, 1.0], |t| [t.aspect_x.max(0.0), t.aspect_y.max(0.0)]);
    let mut st = style.clone();
    st.scale_px(unit * k);
    (st, t.map(|t| Transform { scale: 1.0, aspect_x: 1.0, aspect_y: 1.0, ..t.clone() }), xy)
}

/// 映像のエフェクトのプログラム（文字のもの以外がなければ None）。`target` はタイムラインの色（`crate::fx::for_timeline`）
/// 外部プラグインの画像の色を、タイムラインの色 ⇔ SDR（BT.709）に直す（`to_sdr` が true ならタイムライン → SDR。アルファはそのまま。A85）
pub(crate) fn plugin_color_convert(img: &mut lemonteavideo_plugin::Image, t: crate::hdr::Target, to_sdr: bool) {
    let f = |c: [f64; 3]| if to_sdr { t.to_plugin_sdr(c) } else { t.from_plugin_sdr(c) };
    match &mut img.pixels {
        lemonteavideo_plugin::Pixels::Rgba8(d) => d.par_chunks_mut(4).for_each(|p| {
            let o = f([p[0], p[1], p[2]].map(|v| v as f64 / 255.0));
            for k in 0..3 {
                p[k] = (o[k].clamp(0.0, 1.0) * 255.0).round() as u8;
            }
        }),
        lemonteavideo_plugin::Pixels::Rgba16(d) => d.par_chunks_mut(4).for_each(|p| {
            let o = f([p[0], p[1], p[2]].map(|v| v as f64 / 65535.0));
            for k in 0..3 {
                p[k] = (o[k].clamp(0.0, 1.0) * 65535.0).round() as u16;
            }
        }),
    }
}

/// プッシュのずらしを変形の x に足したレイヤー（エフェクトのないレイヤー。A106）
pub(crate) fn pushed(l: &Layer) -> Layer {
    let mut tf = l.transform.clone().unwrap_or(lemonteavideo_core::Transform { x: 0.0, y: 0.0, scale: 1.0, rotation_deg: 0.0, opacity: 1.0, aspect_x: 1.0, aspect_y: 1.0 });
    tf.x += l.push;
    Layer { transform: Some(tf), push: 0.0, ..l.clone() }
}

/// エフェクトを掛ける前の絵を描くレイヤー: ワイプの見える範囲で切らずに描く（範囲はエフェクトの結果に掛ける。A106）。そのままでよければ None
pub(crate) fn fx_inner(l: &Layer) -> Option<Layer> {
    l.region.is_some().then(|| Layer { region: None, ..l.clone() })
}

/// エフェクトを掛けた結果（出力と同じ大きさ）を置く位置: プッシュのずらしだけ横にずらす（A106）
pub(crate) fn result_placement(l: &Layer, unit: f64, w: u32, h: u32) -> Placement {
    Placement { scale: 1.0, ay: 1.0, cos: 1.0, sin: 0.0, cx: w as f64 / 2.0 + l.push * unit, cy: h as f64 / 2.0, aniso: false }
}

pub(crate) fn post_program(l: &Layer, w: u32, h: u32, unit: f64, target: crate::hdr::Target) -> Option<lemonteavideo_core::effects::FxProgram> {
    if l.fx.iter().all(|e| e.kind.is_text()) {
        return None;
    }
    // `draw_content` が絵に掛ける不透明度と同じもの
    let opacity = l.transform.as_ref().map_or(1.0, |t| t.opacity) * l.weight as f64;
    let ctx = lemonteavideo_core::effects::FxContext { w, h, unit, frame: l.grade_ctx.frame, time: l.local, anchor: layer_anchor(l, unit, w, h), opacity };
    let p = lemonteavideo_core::effects::compile(&l.fx, &ctx);
    (!p.is_empty()).then(|| crate::fx::for_timeline(p, target))
}

/// レイヤーの位置（出力の画素。3D 回転の中心）: 変形の位置 + 文字の位置
pub(crate) fn layer_anchor(l: &Layer, unit: f64, w: u32, h: u32) -> (f64, f64) {
    let (tx, ty) = l.transform.as_ref().map_or((0.0, 0.0), |t| (t.x, t.y));
    let (ox, oy) = match &l.content {
        LayerContent::Text { style, .. } => (style.x, style.y),
        _ => (0.0, 0.0),
    };
    (w as f64 / 2.0 + (tx + ox) * unit, h as f64 / 2.0 + (ty + oy) * unit)
}

/// トラックの重ね方を決めるレイヤー: 重みの一番大きいもの。飾りのあるトランジションの途中（どちらも重みは 1）では、前半は前の映像、
/// 後半は次の映像
pub(crate) fn main_layer(f: &TrackFrame) -> Option<&Layer> {
    let own = || f.layers.iter().filter(|l| l.weight > 0.0 && !matches!(l.content, LayerContent::Decor { .. }));
    let half = |l: &&Layer| l.reveal.iter().all(|r| r.incoming == (r.p >= 0.5));
    own().find(|l| !l.reveal.is_empty() && half(l)).or_else(|| own().max_by(|a, b| a.weight.total_cmp(&b.weight)))
}

/// トラックの合成モード（`main_layer` のもの。`BlendMode::code`）。そのレイヤーに下の映像を読む文字
/// （`effects::backdrop`）があれば、その式の番号（100 番台）
pub(crate) fn track_blend(f: &TrackFrame) -> u32 {
    let Some(l) = main_layer(f) else { return 0 };
    lemonteavideo_core::effects::backdrop(&l.fx).map_or(l.blend.code(), |b| b.code)
}

/// 下の映像を読む文字の値（`track_blend` が 100 番台のとき）: (しきい値, やわらかさ, 暗い所の色, 明るい所の色)。
/// 色はタイムラインの色の信号の値（ストレート。HDR は SDR の白の基準）、アルファは 0〜1
pub(crate) fn track_backdrop(f: &TrackFrame, target: crate::hdr::Target) -> (f32, f32, [f32; 4], [f32; 4]) {
    let b = main_layer(f).and_then(|l| lemonteavideo_core::effects::backdrop(&l.fx));
    let Some(b) = b else { return (0.5, 0.0, [1.0; 4], [0.0, 0.0, 0.0, 1.0]) };
    let conv = |c: [u8; 4]| {
        let o = target.srgb8_to_signal([c[0], c[1], c[2]]);
        [o[0], o[1], o[2], c[3] as f32 / 255.0]
    };
    (b.threshold, b.softness, conv(b.on_dark), conv(b.on_bright))
}

/// まとまり 1 つを描く命令: (文字の画像の鍵, 画像, 置き方, 不透明度, 見える範囲, 上に重ねて描くか)
pub(crate) type UnitItem = (String, Arc<RgbaImage>, Placement, f32, Option<[f32; 4]>, bool);

/// 文字のまとまりを描く命令（`text_unit_draws`）
#[derive(Default)]
pub(crate) struct UnitDraws {
    /// 文字の下と上に重ねる飾りの粒（文字の出し方・消し方。画面の位置で、クリップの不透明度も掛けてある）
    pub(crate) back: Vec<crate::decor::Sprite>,
    pub(crate) items: Vec<UnitItem>,
    pub(crate) front: Vec<crate::decor::Sprite>,
}

/// 文字のアニメーション・パス・出し方と消し方の、まとまりごとの (文字の画像の鍵, 画像, 置き方, 不透明度, 見える範囲)。画像は `Sources::text` で作ってある。
/// 見える範囲は `Layer::region` と同じ形（出力の割合）で、文字を曲げる帯では隣の帯と画素の境でちょうど接するように切る
/// 最後の値が true のものは、上に重ねて描く (over。2 重の縁取りを先に描いたときの塗りと縁取り。足し込むと下の 2 重の縁取りが透ける)
pub(crate) fn text_unit_draws(src: &mut Sources, text: &str, style: &lemonteavideo_core::TextStyle, l: &Layer, unit: f64, w: u32, h: u32) -> Result<UnitDraws> {
    let k = l.transform.as_ref().map(|t| t.scale).filter(|s| *s > 0.0).unwrap_or(1.0);
    let (mut st, tf, xy) = text_unscaled(style, l.transform.as_ref(), unit);
    // 文字のパスは行の向きに沿って並べるので、縦書きでも横書きの並びで置く
    if l.fx.iter().any(|e| e.kind == lemonteavideo_core::effects::EffectKind::TextPath) {
        st.vertical = false;
    }
    let Some(kind) = crate::textfx::unit_kind(&l.fx) else { return Ok(Default::default()) };
    if xy[0] <= 0.0 || xy[1] <= 0.0 {
        return Ok(Default::default());
    }
    let units = src.text.units_xy(text, &st, kind, xy)?;
    let mut draws = crate::textfx::layout(&units, &l.fx, unit * k);
    // 動きの頭の色: 動いているまとまりの塗りを、動きの頭の色へ混ぜる（割合は 1/32 に丸めて画像を使い回す）
    let tint = crate::textfx::tint_color(&l.fx);
    // 色送り・グラデーション・2 重の縁取り: まとまりごとに、文字全体の中の位置で塗る
    let paint = src.text_paint(text, &st, xy, &l.fx, unit * k)?;
    let underlined = st.underline.as_ref().is_some_and(|u| u.width > 0.0);
    let joins = if underlined { crate::text::joins(&units, st.vertical) } else { Vec::new() };
    // 文字の要素: 字の番号をまとまりの中の番号に直す。グラデーションは文字全体の中の位置で塗る。
    // まとまりに出てこない要素は空にする（その色だけが変わっても、まとまりの画像を使い回せるように。並びは変えない）
    let slice = |u: &crate::text::TextUnit| -> Vec<lemonteavideo_core::TextPart> {
        let own = lemonteavideo_core::text_parts::slice(&st.parts, u.start, u.text.chars().count());
        own.into_iter().map(|p| if p.ranges.is_empty() && !(p.underline && underlined) { Default::default() } else { p }).collect()
    };
    let unit_parts: Vec<Vec<lemonteavideo_core::TextPart>> = if st.parts.is_empty() { Vec::new() } else { units.iter().map(slice).collect() };
    let boxes = src.text.part_boxes_xy(text, &st, xy)?;
    let mut unit_paints: Vec<Option<crate::text::TextPaint>> = Vec::with_capacity(units.len());
    for (i, u) in units.iter().enumerate() {
        let mut p = match &paint {
            Some(p) => Some(src.unit_paint(p, &u.text, &st, xy, u.line, u.cx, u.cy)?),
            None => None,
        };
        if let Some(j) = joins.get(i) {
            p.get_or_insert_with(Default::default).join = Some(*j);
        }
        let seen = |b: &&crate::text::PartBox| b.line == u.line && (!unit_parts[i][b.part].ranges.is_empty() || underlined && unit_parts[i][b.part].underline);
        let own: Vec<crate::text::PartBox> = boxes.iter().filter(seen).cloned().collect();
        if !own.is_empty() {
            let p = p.get_or_insert_with(Default::default);
            (p.parts, p.origin, p.line_base) = (own, (u.cx, u.cy), u.line);
        }
        unit_paints.push(p);
    }
    let base = placement(tf.as_ref(), 1.0, style.x, style.y, unit, w, h).ink_shift(src.text_ink_dy(text, &st, xy)?);
    // 2 重の縁取りがあれば 2 回に分けて描く: 先に全部のまとまりの 2 重の縁取り (影も。塗りの形ごと 2 重の縁取りの色)、あとから塗りと縁取り。
    // まとまりごとに 2 重の縁取りまで描くと、後のまとまりの 2 重の縁取りが前のまとまりの塗りに重なる (文字全体で描くときは塗りの下)
    let with = |paints: &[Option<crate::text::TextPaint>], f: &dyn Fn(&mut crate::text::TextPaint)| -> Vec<Option<crate::text::TextPaint>> {
        paints.iter().map(|p| p.clone().map(|mut p| {
            f(&mut p);
            p
        })).collect()
    };
    let mut passes: Vec<UnitPass> = Vec::new();
    let mut body = UnitPass { style: st.clone(), paints: unit_paints, fill: true };
    // 自作の出し方・消し方の途中（`crate::textown`）
    let own = l.own.as_ref().zip(crate::textown::phase(&l.fx)).map(|(o, p)| (o, p, body.clone()));
    if paint.as_ref().is_some_and(|p| p.border > 0.0) {
        // 塗りを描かない回は、要素の色・グラデーションの位置を使わない
        let ring = lemonteavideo_core::TextStyle { parts: Vec::new(), ..st.clone() };
        passes.push(UnitPass { style: ring, paints: with(&body.paints, &|p| {
            p.ring = true;
            p.parts.clear();
            p.drop_place();
        }), fill: false });
        body = UnitPass { style: lemonteavideo_core::TextStyle { shadow: None, ..body.style }, paints: with(&body.paints, &|p| p.border = 0.0), fill: true };
    }
    // 下線は隣のまとまりへ続くので、縁取りも先に全部のまとまりに描き（塗りの形ごと縁取りの色）、塗りをあとから重ねる
    // （後のまとまりの縁取りが前のまとまりの下線の端を切らない）。文字の出し方・消し方の途中も同じ
    // （落ち着いたあとの、文字全体で描いた絵と同じ重なり方になる）
    let state = crate::textshow::state(&l.fx);
    if (underlined || state.is_some() || own.is_some()) && st.outline_width > 0.0 {
        let edge = if crate::text::parse_color(&st.outline_color).is_some() { st.outline_color.clone() } else { "#000000".into() };
        let outer = lemonteavideo_core::TextStyle { color: edge, brightness: None, parts: Vec::new(), ..body.style.clone() };
        passes.push(UnitPass { style: outer, paints: with(&body.paints, &|p| {
            (p.grad_fill, p.wipe_fill) = (p.grad_edge, p.wipe_edge);
            p.parts.clear();
            p.drop_place();
        }), fill: false });
        body.style = lemonteavideo_core::TextStyle { outline_width: 0.0, shadow: None, ..body.style };
    }
    passes.push(body);
    if let Some((own, phase, whole)) = own {
        // 飾りと字を 1 枚の絵に描く
        let most = (2048.0 / (st.size * xy[0].max(xy[1])).max(1.0)).max(1.0);
        let set = crate::textown::Letters { draws: &draws, passes: &passes, whole: &whole, base, size: xy.map(|v| st.size * v), most };
        let mut pic = |src: &mut Sources, p: &UnitPass, d: &crate::textfx::UnitDraw, q: f64| {
            let own = unit_parts.get(d.index).filter(|_| p.fill).map(|s| lemonteavideo_core::TextStyle { parts: s.clone(), ..p.style.clone() });
            text_image(src, &d.text, own.as_ref().unwrap_or(&p.style), xy, q, tinted(p.paints[d.index].as_ref(), tint.filter(|_| p.fill), d.tint).as_ref())
        };
        let made = crate::textown::draw(src, own, &phase, &set, &mut pic, (w, h))?;
        let item = made.map(|(key, p)| (format!("{LIVE_TEXT}{key}"), p.img.clone(), p.place(), 1.0, l.region, false));
        return Ok(UnitDraws { items: item.into_iter().collect(), ..Default::default() });
    }
    // 曲面に沿って曲げる: 1 文字を縦の帯に分け、帯ごとに曲面の上の位置・縮み・奥の暗さで置く（帯の画像は文字の画像の一部）
    let bend = crate::textfx::bends(&l.fx);
    let placer = bend.then(|| crate::textfx::placer(&units, &l.fx, unit * k));
    let mut out: Vec<UnitItem> = Vec::with_capacity(draws.len() * passes.len());
    // まとまりの中心と回転・拡大 → 画面の置き方
    let put_at = |d: &crate::textfx::UnitDraw| -> Placement {
        let cx = base.cx + d.dx * base.cos - d.dy * base.sin;
        let cy = base.cy + d.dx * base.sin + d.dy * base.cos;
        let mut rot = base.sin.atan2(base.cos).to_degrees() + d.rot;
        // 左右の裏返しは 180 度の回転と上下の裏返しにする（`Placement` は横の倍率が正）
        let (scale, ay) = if d.sx < 0.0 {
            rot += 180.0;
            (-d.sx, -d.sy / -d.sx)
        } else {
            (d.sx, d.sy / d.sx)
        };
        let r = rot.to_radians();
        // 縦横の倍率が違う（円柱の横の端の文字など）ときは、縮める向きを多タップの平均で読む
        Placement { scale, ay, cos: r.cos(), sin: r.sin(), cx, cy, aniso: (ay.abs() - 1.0).abs() > 0.05 }
    };
    // 文字の出し方・消し方（`crate::textshow`）: まとまりごとに置き方と字の画像を変え、前後に粒を重ねる
    let tone = crate::decor::Tone::of(src.target);
    let body = passes.last().expect("塗りを描く回");
    let maps = match &state {
        Some(_) => units.iter().enumerate().map(|(i, u)| src.glyph_map(&u.text, &body.style, xy, body.paints[i].as_ref())).collect::<Result<Vec<_>>>()?,
        None => Vec::new(),
    };
    // 文字の大きさと、まとまりの形（位置は、アニメーション・パスのあと）
    let size = (st.size * (xy[0] * xy[1]).sqrt()) as f32;
    let mut at = vec![(0.0, 0.0); units.len()];
    draws.iter().for_each(|d| at[d.index] = (d.dx as f32, d.dy as f32));
    let glyphs: Vec<crate::textshow::Glyph> = units
        .iter()
        .zip(&maps)
        .enumerate()
        .map(|(i, (u, (_, map)))| {
            let (along, across) = (u.len as f32, (st.size * if st.vertical { xy[0] } else { xy[1] }) as f32);
            let (gw, gh, line) = if st.vertical { (across, along, 0) } else { (along, across, u.line) };
            crate::textshow::Glyph { cx: at[i].0, cy: at[i].1, w: gw, h: gh, line, map }
        })
        .collect();
    let show = state.as_ref().map(|s| {
        // 文字ブロックの幅と高さ（中心から両側に同じだけ）
        let (bw, bh) = glyphs.iter().fold((0f32, 0f32), |m, g| (m.0.max(g.cx.abs() + g.w * 0.5), m.1.max(g.cy.abs() + g.h * 0.5)));
        crate::textshow::show(s, &glyphs, size, bw * 2.0, bh * 2.0)
    });
    if let Some(v) = &show {
        // 輪郭・ぼかしは、初めて使うときにまとまりを並べて計算する
        use rayon::prelude::*;
        glyphs.par_iter().zip(&v.looks).for_each(|(g, k)| g.map.prepare(&k.ink));
        for d in &mut draws {
            let k = &v.looks[d.index];
            let whole = d.opacity;
            d.dx += k.dx as f64;
            d.dy += k.dy as f64;
            d.rot += k.rot.to_degrees() as f64;
            d.sx *= k.sx as f64;
            d.sy *= k.sy as f64;
            d.opacity *= k.alpha as f64;
            // まわりの光（全部の字の下に）
            if k.glow > 0.005 && !bend {
                let (key, map) = &maps[d.index];
                let strong = k.glow_gain();
                let (gkey, img, step) = src.glow_image(key, map, tone.rgb(k.glow_color), 1.25 * strong);
                let g = crate::textfx::UnitDraw { sx: d.sx * step as f64, sy: d.sy * step as f64, ..d.clone() };
                out.push((gkey, img, put_at(&g), ((k.glow / strong).min(1.0) as f64 * whole) as f32, l.region, true));
            }
        }
    }
    let last = passes.len() - 1;
    for (pi, UnitPass { style: pst, paints, fill }) in passes.iter().enumerate() {
        // まとまり `i` の書式と色の変え方
        let styled = |i: usize| match unit_parts.get(i).filter(|_| *fill) {
            Some(s) => std::borrow::Cow::Owned(lemonteavideo_core::TextStyle { parts: s.clone(), ..pst.clone() }),
            None => std::borrow::Cow::Borrowed(pst),
        };
        let painted = |i: usize, amount: f64| tinted(paints[i].as_ref(), tint.filter(|_| *fill), amount);
        let mut parts: Vec<(crate::textfx::UnitDraw, String, Arc<RgbaImage>, f64, Option<(f64, f64)>)> = Vec::with_capacity(draws.len());
        for d in draws.iter().cloned() {
            let big = d.sx.abs().max(d.sy.abs());
            // 描き直す文字は 2048 画素くらいまで（それより先の拡大は置き方で引き伸ばす。際限なく大きく描くとメモリが足りなくなる）
            let most = (2048.0 / (st.size * xy[0].max(xy[1])).max(1.0)).max(1.0);
            let q = if big > 1.02 { 2f64.powf((big.log2() * 16.0).round() / 16.0).min(most) } else { 1.0 };
            let q = show.as_ref().filter(|_| !bend).map_or(q, |v| q / v.looks[d.index].ink.coarse(&glyphs[d.index], size, q as f32) as f64);
            let Some(pl) = placer.as_ref().filter(|_| !d.text.trim().is_empty()) else {
                parts.push((d, String::new(), Arc::new(RgbaImage { w: 0, h: 0, data: Vec::new(), deep: false }), q, None));
                continue;
            };
            let (key, img) = text_image(src, &d.text, &styled(d.index), xy, q, painted(d.index, d.tint).as_ref())?;
            let n = bend_strips(img.w);
            let edge = |x: usize| (x as f64 - img.w as f64 / 2.0) / q;
            // 帯が縦にまっすぐ並ぶとき（円柱。クリップの回転なし）は、帯の境の出力の横の位置で帯を切る（重ねて描いても縁が二重にならない）。
            // 帯が回る（円・円柱の中）ときは切らない（重ねた所の縁がわずかに濃くなる）
            let upright = base.sin.abs() < 1e-12 && base.cos > 0.0 && pl.place(d.index, 0.0).rot == 0.0;
            let bx: Vec<f64> = if upright { (0..=n).map(|j| base.cx + pl.place(d.index, edge(img.w as usize * j / n)).dx).collect() } else { Vec::new() };
            for j in 0..n {
                let (x0, x1) = (img.w as usize * j / n, img.w as usize * (j + 1) / n);
                if x1 <= x0 {
                    continue;
                }
                // 帯の中心の、文字の中心からのずれ（出力の画素。q 倍で描いた画像なので q で割る）
                let ds = ((x0 + x1) as f64 / 2.0 - img.w as f64 / 2.0) / q;
                let mut sd = pl.place(d.index, ds);
                if let Some(v) = &show {
                    // 曲げた文字では字の画像を変えられないので、動きと、およその見える割合だけを使う
                    let k = &v.looks[d.index];
                    sd.dx += k.dx as f64;
                    sd.dy += k.dy as f64;
                    sd.opacity *= (k.alpha * k.ink.share(&glyphs[d.index])) as f64;
                }
                // 帯の端は補間で半分透けるので、左右に 2 画素ずつ重ねて切り出す（透ける端が隣の帯の中に隠れて、継ぎ目が見えない）。
                // 置く中心は重ねた分だけずらす
                let (x0e, x1e) = (x0.saturating_sub(2), (x1 + 2).min(img.w as usize));
                let strip = crop_cols(&img, x0e, x1e);
                let shift = ((x0e + x1e) as f64 - (x0 + x1) as f64) / 2.0 / q;
                let sd = crate::textfx::UnitDraw { dx: sd.dx + shift * sd.sx * sd.rot.to_radians().cos(), dy: sd.dy + shift * sd.sx * sd.rot.to_radians().sin(), ..sd };
                // 外側の帯は外側を切らない（文字の縁・余白はそのまま）
                let clip = upright.then(|| {
                    let (a, b) = (bx[j], bx[j + 1]);
                    let out_a = if a <= b { f64::NEG_INFINITY } else { f64::INFINITY };
                    let a = if j == 0 { out_a } else { a };
                    let b = if j + 1 == n { -out_a } else { b };
                    (a.min(b), a.max(b))
                });
                parts.push((sd, format!("{key}|band{j}/{n}"), Arc::new(strip), q, clip));
            }
        }
        if bend {
            // 帯も奥から順に
            parts.sort_by(|a, b| a.0.z.total_cmp(&b.0.z));
        }
        for (d, key0, img0, q, clip) in parts {
            if d.opacity <= 0.0 || d.sx.abs() < 1e-4 || d.sy.abs() < 1e-4 {
                continue;
            }
            // まとまりの拡大（円柱の手前・円柱の中の近くの文字など）は、その大きさで文字を描き直す（引き伸ばしてにじませない）。
            // 大きさは 1/16 オクターブ刻みに丸めて描いた画像を使い回し、残り（±2% 以内）と縦横の違いだけを置き方で掛ける
            let (key, img) = if img0.w > 0 { (key0, img0) } else { text_image(src, &d.text, &styled(d.index), xy, q, painted(d.index, d.tint).as_ref())? };
            // 文字の出し方・消し方の途中: 字の画像を変える（毎フレーム変わるので、使い回さない）
            let (key, img) = match show.as_ref().filter(|_| !bend) {
                Some(v) => {
                    let ink = &v.looks[d.index].ink;
                    // 開ききった折り紙のように、毎コマ同じになる画像は使い回す
                    let still = ink.still().then(|| format!("paper\u{0}{key}\u{0}{ink:?}\u{0}{}", pi == 0));
                    if let Some((k, i)) = still.as_ref().and_then(|k| Some((k.clone(), src.texts.get(k)?.clone()))) {
                        (k, i)
                    } else {
                        match crate::textshow::apply(&img, ink, &glyphs[d.index], size, q as f32, &tone, pi == last, pi == 0) {
                            crate::textshow::Inked::Nothing => continue,
                            crate::textshow::Inked::Same => (key, img),
                            crate::textshow::Inked::Changed(i) => {
                                let i = Arc::new(i);
                                match still {
                                    Some(k) => {
                                        src.texts.insert(k.clone(), i.clone());
                                        (k, i)
                                    }
                                    None => (format!("{LIVE_TEXT}{key}\u{0}{ink:?}\u{0}{:?}\u{0}{pi}", at[d.index]), i),
                                }
                            }
                        }
                    }
                }
                None => (key, img),
            };
            let place = put_at(&crate::textfx::UnitDraw { sx: d.sx / q, sy: d.sy / q, ..d.clone() });
            let region = match clip {
                None => l.region,
                Some((a, b)) => {
                    let [x0, y0, x1, y1] = l.region.unwrap_or([0.0, 0.0, 1.0, 1.0]);
                    let (a, b) = ((a / w as f64).clamp(-1.0, 2.0) as f32, (b / w as f64).clamp(-1.0, 2.0) as f32);
                    Some([x0.max(a), y0, x1.min(b), y1])
                }
            };
            out.push((key, img, place, d.opacity as f32, region, pi > 0 || show.is_some()));
        }
    }
    let Some(v) = show else { return Ok(UnitDraws { items: out, ..Default::default() }) };
    // 粒は文字ブロックの中心からの位置なので、クリップの位置と回転で画面に置く
    let opacity = l.transform.as_ref().map_or(1.0, |t| t.opacity as f32) * l.weight;
    let placed = |list: Vec<crate::decor::Sprite>| -> Vec<crate::decor::Sprite> {
        list.iter().map(|p| crate::decor::Sprite { alpha: p.alpha * opacity, ..p.placed(base.cos as f32, base.sin as f32, base.cx as f32, base.cy as f32) }).collect()
    };
    Ok(UnitDraws { back: placed(v.back), items: out, front: placed(v.front) })
}

/// 文字のまとまりを全部描く 1 回分（`text_unit_draws`）
#[derive(Clone)]
pub(crate) struct UnitPass {
    style: lemonteavideo_core::TextStyle,
    /// まとまりごとの色の変え方
    paints: Vec<Option<crate::text::TextPaint>>,
    /// 塗りを描く回か（一部の色・動きの頭の色を使う。縁取りだけの回は false）
    fill: bool,
}

/// まとまりの色の変え方に動きの頭の色を足したもの（混ぜる割合が 0 のときはそのまま）
fn tinted(p: Option<&crate::text::TextPaint>, tint: Option<[u8; 4]>, amount: f64) -> Option<crate::text::TextPaint> {
    let k = ((amount.clamp(0.0, 1.0) * 32.0).round() / 32.0) as f32;
    match tint {
        Some(c) if k > 0.0 => {
            let mut p = p.cloned().unwrap_or_default();
            p.tint = Some((c, k));
            Some(p)
        }
        _ => p.cloned(),
    }
}

/// 文字の画像（`q` 倍の大きさで描く）
fn text_image(src: &mut Sources, text: &str, st: &lemonteavideo_core::TextStyle, xy: [f64; 2], q: f64, paint: Option<&crate::text::TextPaint>) -> Result<(String, Arc<RgbaImage>)> {
    if q != 1.0 {
        let mut sq = st.clone();
        sq.scale_px(q);
        let pq = paint.map(|p| {
            let mut p = p.clone();
            p.scale(q);
            p
        });
        src.text_xy(text, &sq, xy, pq.as_ref())
    } else {
        src.text_xy(text, st, xy, paint)
    }
}

/// 覚えておく文字の画像の大きさの合計の上限（バイト。GPU の合成のテクスチャも同じ）
pub(crate) const TEXT_CACHE_BYTES: usize = if cfg!(target_pointer_width = "32") { 128 << 20 } else { 512 << 20 };

/// 毎フレーム変わる文字の画像の鍵の頭（使い回さない。`Sources::text_xy`）
pub(crate) const LIVE_TEXT: &str = "~live\u{0}";

/// 曲げる文字を分ける帯の数（1 文字 12 本。細い文字は 1 本 4 画素より細くしない）
pub(crate) fn bend_strips(w: u32) -> usize {
    (w as usize / 4).clamp(1, 12)
}

/// 画像の横 `x0..x1` の列だけを切り出す
fn crop_cols(img: &RgbaImage, x0: usize, x1: usize) -> RgbaImage {
    let bpp = if img.deep { 8 } else { 4 };
    let (w, h) = (img.w as usize, img.h as usize);
    let mut data = Vec::with_capacity((x1 - x0) * h * bpp);
    for y in 0..h {
        data.extend_from_slice(&img.data[(y * w + x0) * bpp..(y * w + x1) * bpp]);
    }
    RgbaImage { w: (x1 - x0) as u32, h: img.h, data, deep: img.deep }
}

/// SVG を描く大きさの枠（出力の画素）: 画面に収まる大きさ × 拡大（合成の基準の拡大）。大きすぎるときは 16384（出力がそれより大きければ出力の長い辺）まで
pub(crate) fn svg_box(w: u32, h: u32, t: Option<&Transform>) -> (u32, u32) {
    let k = t.map(|t| t.scale * t.aspect_x.max(t.aspect_y)).filter(|s| *s > 0.0).unwrap_or(1.0);
    let f = |v: u32| ((v as f64 * k).ceil() as u32).clamp(1, w.max(h).max(16384));
    (f(w), f(h))
}

/// 収める枠 `fit` が出力（`w` x `h`）いっぱいか（偶数への丸めの差は見ない）
pub(crate) fn fills(fit: (f64, f64), w: u32, h: u32) -> bool {
    (fit.0 - w as f64).abs() < 2.0 && (fit.1 - h as f64).abs() < 2.0
}

/// `with_seq_box` の (unit, fit)。`unit` は `new` の値（出力の幅 / タイムラインの幅）
pub(crate) fn seq_box(w: u32, h: u32, unit: f64, seq_h: u32) -> (f64, (f64, f64)) {
    let seq_w = w as f64 / unit;
    let u = unit.min(h as f64 / seq_h.max(1) as f64);
    (u, (seq_w * u, seq_h.max(1) as f64 * u))
}

/// 素材・文字の画像の 1 辺の上限（GPU のテクスチャの上限）
const MAX_SIDE: f64 = 16384.0;

/// 素材を読む大きさの枠: 画面（`w` x `h`）に収まる大きさの `native` 倍まで（素材の解像度どおりの大きさ = 拡大 100% まで細かく読む）。
/// 画面より小さくはしない
pub(crate) fn decode_box(w: u32, h: u32, native: f64) -> (u32, u32) {
    // GPU のテクスチャの大きさの上限（16384）を超えない
    let n = native.clamp(1.0, 16.0).min(MAX_SIDE / w.max(h).max(1) as f64).max(1.0);
    ((w as f64 * n).ceil() as u32, (h as f64 * n).ceil() as u32)
}

/// 静止画を読む大きさの枠。GPU の画像 1 枚の上限を超える画面（32K）では、画面より小さい画像の拡大を 8192 までにする
/// （480x270 のロゴを画面いっぱいの数億画素にしてから縮めて置くと、遅く、帯に分けた合成では 1 つの帯で全体が要る）。
/// 残りの拡大は合成がする
pub(crate) fn still_box(w: u32, h: u32, native: f64) -> (u32, u32) {
    let side = w.max(h) as f64;
    if side <= MAX_SIDE {
        return decode_box(w, h, native);
    }
    let n = native.max(8192.0 / side).min(1.0);
    ((w as f64 * n).ceil() as u32, (h as f64 * n).ceil() as u32)
}

/// ネストを合成する倍率（出力の画素 / ネストの画素）。`fit` は画面に収める枠（`fit_scale`）、`t` は置き方
pub(crate) fn nested_scale(fit: (f64, f64), unit: f64, width: u32, height: u32, t: Option<&Transform>) -> f64 {
    let f = (fit.0 / width.max(1) as f64).min(fit.1 / height.max(1) as f64);
    // 画面より小さいグループを、元の大きさ（拡大 100%）以下で置くときは、元の大きさで合成する（画面に広げて合成してから縮めると、遅くてぼやける）
    if f > unit && f * t.map_or(1.0, |t| t.scale * t.aspect_x.max(t.aspect_y)) <= unit * (1.0 + 1e-6) {
        return unit;
    }
    f.max(unit.min(f * 16.0))
}

/// `iw` x `ih` の画像を画面に収めて置く倍率: (横の倍率, 縦の倍率 / 横の倍率)。
/// `fit` は収める枠（出力の画素。ふつうは出力の大きさ、プレビューではシーケンスの縦横比の枠）。
/// `src` は元の大きさ（(0, 0) なら画像の大きさ）: 縮小した画像は縦横を偶数に丸めてあり縦横比がわずかにずれるので、
/// 元の縦横比の大きさに戻して置く（ずれたまま置くと、枠いっぱいの素材の端が 1 画素ほど足りず透明な所が見えていた）
pub(crate) fn fit_scale(fit: (f64, f64), iw: u32, ih: u32, src: (u32, u32)) -> (f64, f64) {
    let (iw, ih) = (iw.max(1) as f64, ih.max(1) as f64);
    let (sw, sh) = if src.0 == 0 || src.1 == 0 { (iw, ih) } else { (src.0 as f64, src.1 as f64) };
    let f = (fit.0 / sw).min(fit.1 / sh);
    let (bx, by) = (sw * f / iw, sh * f / ih);
    (bx, by / bx)
}

pub(crate) fn yuv_format(c: lemonteavideo_core::Chroma) -> OutFormat {
    match c {
        lemonteavideo_core::Chroma::Yuv420 => OutFormat::Yuv420p,
        lemonteavideo_core::Chroma::Yuv422 => OutFormat::Yuv422p,
        lemonteavideo_core::Chroma::Yuv444 => OutFormat::Yuv444p,
    }
}

/// 書き出しの高速経路: 全画面の映像 1 本だけの場面なら、合成せずにデコーダーの YUV をそのまま `out` に書いて true。
/// CPU と GPU の合成で共通
pub(crate) fn fast_yuv(src: &mut Sources, frames: &[TrackFrame], w: u32, h: u32, fit: (f64, f64), fmt: OutFormat, out: &mut Vec<u8>) -> Result<bool> {
    let Some((media_id, t)) = Compositor::simple(frames) else { return Ok(false) };
    // タイムラインと違う縦横比で書き出すとき: 素材はタイムラインの枠に収める（出力いっぱいにすると、文字が重なる所と大きさが変わる）。
    // 透過のある素材: YUV には透過がないので合成する
    if !fills(fit, w, h) || src.with_alpha.contains(media_id) {
        return Ok(false);
    }
    let frame_no = src.frame_no;
    // GPU の合成: トランジションなどで開いたカーソルがこの続きを読んでいれば、それを使う（大きさと形式が出力と同じなら、そのまま。違えば合成
    // する）。この経路のカーソルは別なので、合成する所としない所が替わるたびにシークすると、8K の録画の書き出しに 2 倍以上かかっていた
    if src.continues(media_id, t) {
        let hit = match src.video(media_id, t, w, h, w, h)?.2 {
            Some(f) if f.gpu.is_none() && (f.width, f.height, f.format) == (w, h, fmt) && f.data.len() == fmt.frame_bytes(w, h) => {
                out.extend_from_slice(&f.data);
                true
            }
            _ => false,
        };
        if !hit {
            src.release(media_id);
        }
        return Ok(hit);
    }
    if !src.yuv.contains_key(media_id) {
        let dec = src.open(media_id, fmt, w, h)?;
        // 画面の大きさまで拡大できなかった素材（FFmpeg の 1 枚の上限。32K）も、拡大の残りがあるので合成する
        let (ow, oh) = dec.out_size();
        // 横に倒した 4:2:2 の素材は、4:4:4 で届く: そのままでは書けないので合成する
        if dec.has_alpha() || dec.out_format() != fmt || (ow + 4 < w && oh + 4 < h) {
            src.with_alpha.insert(media_id.to_string());
            return Ok(false);
        }
        src.yuv.insert(media_id.to_string(), (FrameCursor::new(dec), frame_no));
    }
    let (c, last) = src.yuv.get_mut(media_id).unwrap();
    *last = frame_no;
    if let Some(f) = c.frame_at(t)? {
        if f.width == w && f.height == h {
            out.extend_from_slice(&f.data);
        } else {
            out.extend_from_slice(&black_yuv_ex(w, h, fmt));
            blit_center_yuv_ex(out, w, h, &f.data, f.width, f.height, fmt);
        }
    } else {
        out.extend_from_slice(&black_yuv_ex(w, h, fmt));
    }
    Ok(true)
}

/// 重ね方: Add = 足し込み（トラック内のトランジション）、Over = 上に重ねる
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Blend {
    Add,
    Over,
}

/// 映像 `src`（プリマルチプライド）の (x, y) の色。画素の中心が (i + 0.5) の双線形で、外は端の色（GPU の `shard_pick` と同じ）
fn pick(src: &[f32], w: u32, h: u32, x: f32, y: f32) -> [f32; 4] {
    let (u, v) = (x.clamp(0.5, w as f32 - 0.5) - 0.5, y.clamp(0.5, h as f32 - 0.5) - 0.5);
    let (i, j) = (u as usize, v as usize);
    let (tx, ty) = (u - i as f32, v - j as f32);
    let (i1, j1) = ((i + 1).min(w as usize - 1), (j + 1).min(h as usize - 1));
    let at = |i: usize, j: usize| &src[(j * w as usize + i) * 4..][..4];
    let (a, b, c, d) = (at(i, j), at(i1, j), at(i, j1), at(i1, j1));
    std::array::from_fn(|k| {
        let (top, bot) = (a[k] + (b[k] - a[k]) * tx, c[k] + (d[k] - c[k]) * tx);
        top + (bot - top) * ty
    })
}

/// 前の映像 `src` を形にして、`dst` の上に重ねる（割れたガラス・めくれるページ・カーテンなど）
fn draw_over(dst: &mut [f32], src: &[f32], w: u32, h: u32, o: crate::timeline::Over, target: crate::hdr::Target) {
    if o.kind.is_shatter() {
        return draw_shards(dst, src, w, h, o, target);
    }
    use crate::stage;
    let s = stage::stage(o.kind, o.p, &crate::wide::Area::of(o.view, w, h), &crate::decor::Tone::of(target));
    let parts = stage::parts(&s);
    const ROWS: usize = 16;
    let row = w as usize * 4;
    dst.par_chunks_mut(row * ROWS).enumerate().for_each(|(i, band)| {
        let (y0, y1) = ((i * ROWS) as u32, (i * ROWS + band.len() / row) as u32);
        let at = |x: f32, y: f32| pick(src, w, h, x, y);
        let mut lay = |x: u32, y: u32, c: [f32; 4]| {
            if c[3] > 0.0 {
                put(&mut band[(y - y0) as usize * row + x as usize * 4..][..4], c, Blend::Over);
            }
        };
        for y in y0..y1 {
            for x in 0..w {
                lay(x, y, stage::stage_px(&s, x as f32 + 0.5, y as f32 + 0.5, at));
            }
        }
        for t in &parts {
            for y in t.bbox[1].max(y0)..t.bbox[3].min(y1) {
                for x in t.bbox[0]..t.bbox[2] {
                    lay(x, y, stage::part_px(&s, t, x as f32 + 0.5, y as f32 + 0.5, at));
                }
            }
        }
    });
}

/// VR の映像の絵（`iw` x `ih`。`texel` は画素の番号からプリマルチプライドの色）を読みながら描くもの（`Compositor::vr_picture`）
trait PaintVr {
    fn paint(&mut self, iw: u32, ih: u32, texel: impl Fn(usize) -> [f32; 4] + Sync);
}

/// 普通の画面に切り出す（`crate::vrview`）
struct Reframe<'a> {
    dst: &'a mut [f32],
    w: u32,
    h: u32,
    view: &'a lemonteavideo_core::vr::VrView,
    opacity: f32,
}

impl PaintVr for Reframe<'_> {
    fn paint(&mut self, iw: u32, ih: u32, texel: impl Fn(usize) -> [f32; 4] + Sync) {
        crate::vrview::draw(self.dst, self.w, self.h, iw, texel, &crate::vrview::Shot::of(self.view, self.w, self.h, iw, ih), self.opacity);
    }
}

/// VR のタイムラインに、種類と向きを合わせて貼る（`crate::sphere`）
struct Globe<'a> {
    dst: &'a mut [f32],
    /// 描く画面の横
    w: u32,
    /// 両目の分の画面の大きさ
    full: (u32, u32),
    /// 片目の分だけの画面に描くとき、右目か（None は両目の分を 1 枚に）
    eye: Option<bool>,
    view: &'a lemonteavideo_core::vr::VrView,
    onto: lemonteavideo_core::vr::Vr,
    opacity: f32,
    add: bool,
}

impl PaintVr for Globe<'_> {
    fn paint(&mut self, iw: u32, ih: u32, texel: impl Fn(usize) -> [f32; 4] + Sync) {
        let ((w, h), map) = (self.full, crate::sphere::Map::Globe);
        let shots = match self.eye {
            None => crate::sphere::shots(map, self.view, self.onto, (iw, ih), w, h, iw, ih),
            Some(right) => crate::sphere::eye_shots(right, map, self.view, self.onto, (iw, ih), w, h, iw, ih),
        };
        for s in shots {
            crate::sphere::draw(self.dst, self.w, iw, &texel, &s, self.opacity, self.add);
        }
    }
}

/// 割れた破片を over で重ねる（`src` は割れる前の絵。出力と同じ大きさのプリマルチプライド）
fn draw_shards(dst: &mut [f32], src: &[f32], w: u32, h: u32, o: crate::timeline::Over, target: crate::hdr::Target) {
    let f = crate::shatter::frame(o.p, &crate::wide::Area::of(o.view, w, h));
    let paint = crate::shatter::Paint::of(target);
    let (wi, hi) = (w as i64, h as i64);
    let texel = |x: i64, y: i64| -> [f32; 4] {
        if x < 0 || y < 0 || x >= wi || y >= hi {
            return [0.0; 4];
        }
        let s = ((y * wi + x) * 4) as usize;
        [src[s], src[s + 1], src[s + 2], src[s + 3]]
    };
    // 画素の中心が (i + 0.5) の双線形
    let sample = |x: f32, y: f32| -> [f32; 4] {
        let (u, v) = (x - 0.5, y - 0.5);
        let (fx, fy) = (u.floor(), v.floor());
        let (tx, ty) = (u - fx, v - fy);
        let (x0, y0) = (fx as i64, fy as i64);
        let (a, b, c, d) = (texel(x0, y0), texel(x0 + 1, y0), texel(x0, y0 + 1), texel(x0 + 1, y0 + 1));
        let mut o = [0f32; 4];
        for k in 0..4 {
            let top = a[k] + (b[k] - a[k]) * tx;
            let bot = c[k] + (d[k] - c[k]) * tx;
            o[k] = top + (bot - top) * ty;
        }
        o
    };
    let boxes: Vec<_> = f.shards.iter().filter_map(|s| Some((s, s.pixels(w, h)?))).collect();
    // 行の帯ごとに、掛かる破片を順に重ねる（小さな破片がたくさんあるので、破片ごとに分けるより速い）
    const ROWS: usize = 16;
    let row = w as usize * 4;
    dst.par_chunks_mut(row * ROWS).enumerate().for_each(|(i, band)| {
        let (y0, y1) = ((i * ROWS) as u32, (i * ROWS + band.len() / row) as u32);
        for (s, b) in &boxes {
            for y in b[1].max(y0)..b[3].min(y1) {
                let line = &mut band[(y - y0) as usize * row..][..row];
                for x in b[0]..b[2] {
                    if let Some(c) = crate::shatter::shade_px(&f, s, &paint, x as f32 + 0.5, y as f32 + 0.5, sample) {
                        put(&mut line[x as usize * 4..][..4], c, Blend::Over);
                    }
                }
            }
        }
    });
}

/// プリマルチプライドの色 `s` を `d` に重ねる
#[inline(always)]
fn put(d: &mut [f32], s: [f32; 4], mode: Blend) {
    match mode {
        Blend::Add => {
            for k in 0..4 {
                d[k] += s[k];
            }
        }
        Blend::Over => {
            let inv = 1.0 - s[3];
            for k in 0..4 {
                d[k] = s[k] + d[k] * inv;
            }
        }
    }
}
fn is_identity(t: Option<&Transform>) -> bool {
    t.is_none_or(|t| t.x == 0.0 && t.y == 0.0 && t.scale == 1.0 && t.rotation_deg == 0.0 && t.opacity >= 0.9999 && !t.has_aspect())
}

/// 画像座標 → 出力座標の変換（中心基準: 拡大 → 回転 → 平行移動）
#[derive(Clone, Copy, Debug)]
pub(crate) struct Placement {
    pub(crate) scale: f64,
    /// 縦の倍率 / 横の倍率（縮小で丸めた画像を元の縦横比に戻す。ほぼ 1）
    pub(crate) ay: f64,
    pub(crate) cos: f64,
    pub(crate) sin: f64,
    pub(crate) cx: f64,
    pub(crate) cy: f64,
    /// 表示比率で伸び縮みさせる（縮める向きは多タップの平均で読む。`Placement::taps`）
    pub(crate) aniso: bool,
}

/// `ox, oy, transform.x/y` はシーケンス座標。`unit` で出力座標へ。表示比率は横の倍率を `scale` に、縦との比を `ay` に入れる
pub(crate) fn placement(t: Option<&Transform>, base: f64, ox: f64, oy: f64, unit: f64, w: u32, h: u32) -> Placement {
    let (s, r, x, y) = t.map(|t| (t.scale, t.rotation_deg, t.x, t.y)).unwrap_or((1.0, 0.0, 0.0, 0.0));
    let (ax, ay) = t.map_or((1.0, 1.0), |t| (t.aspect_x.max(0.0), t.aspect_y.max(0.0)));
    let rad = r.to_radians();
    Placement {
        scale: base * s * ax,
        ay: if ax > 0.0 { ay / ax } else { 0.0 },
        cos: rad.cos(),
        sin: rad.sin(),
        cx: w as f64 / 2.0 + (ox + x) * unit,
        cy: h as f64 / 2.0 + (oy + y) * unit,
        aniso: ax != 1.0 || ay != 1.0,
    }
}

/// 多タップの平均の 1 つの向きのタップの数の上限
pub(crate) const MAX_TAPS: u32 = 64;

/// アニメーションの座標 → 出力の画素。アニメーションの広さの画像を、グループと同じように画面に置くときの変形（拡大・回転も、ここで図形に掛ける）
pub(crate) fn animation_matrix(s: &lemonteavideo_core::animation::Scene, l: &Layer, fit: (f64, f64), unit: f64, w: u32, h: u32) -> lemonteavideo_core::animation::Mat {
    let fs = fit_scale(fit, s.width, s.height, (0, 0));
    placement(l.transform.as_ref(), fs.0, 0.0, 0.0, unit, w, h).stretch_y(fs.1).matrix(s.width as f64, s.height as f64)
}

/// 大きさ `w` x `h` のものを、変形 `t` で `tw` x `th` のタイムラインに置いたときの、その中の座標 → タイムラインの画素
pub fn clip_matrix(t: Option<&Transform>, w: f64, h: f64, tw: u32, th: u32) -> lemonteavideo_core::animation::Mat {
    placement(t, 1.0, 0.0, 0.0, 1.0, tw, th).matrix(w, h)
}

impl crate::vector::Picture {
    /// 出力に置く置き方（描いた画素の所にそのまま。にじまない）
    pub(crate) fn place(&self) -> Placement {
        Placement { scale: 1.0, ay: 1.0, cos: 1.0, sin: 0.0, cx: self.x as f64 + self.img.w as f64 / 2.0, cy: self.y as f64 + self.img.h as f64 / 2.0, aniso: false }
    }
}

impl crate::vector::Pictures for Sources {
    fn text(&mut self, text: &str, style: &lemonteavideo_core::TextStyle, xy: [f64; 2]) -> Result<(Arc<RgbaImage>, f64)> {
        let img = self.text_xy(text, style, xy, None)?.1;
        Ok((img, self.text_ink_dy(text, style, xy)?))
    }

    fn image(&mut self, media_id: &str, size: (u32, u32), need: [f64; 2]) -> Result<Arc<RgbaImage>> {
        if let Some(i) = self.lent.get(media_id) {
            return Ok(i.clone());
        }
        if self.is_svg(media_id) {
            let f = |v: f64| (v.round() as u32).clamp(1, 16384);
            return Ok(self.svg(media_id, f(need[0]), f(need[1]))?.1);
        }
        // 元の大きさの 1/2・1/4 … のうち、足りる一番小さいもので読む（足りなくなったら読み直す）
        let fits = |k: u32| (size.0 >> k) as f64 >= need[0] && (size.1 >> k) as f64 >= need[1];
        let k = (1..8).take_while(|k| fits(*k)).last().unwrap_or(0);
        let key = lemonteavideo_core::vr_key(media_id);
        if self.animation_stills.get(media_id).is_some_and(|old| *old > k) {
            self.stills.remove(&key);
        }
        if !self.stills.contains_key(&key) {
            self.animation_stills.insert(media_id.to_string(), k);
        }
        self.still(&key, (size.0 >> k).max(1), (size.1 >> k).max(1))
    }

    fn target(&self) -> (crate::hdr::Target, bool) {
        (self.target, self.deep || !self.target.sdr_passthrough())
    }
}

impl Placement {
    /// `iw` x `ih` の画像の座標（左上が 0,0）→ 出力の画素
    pub(crate) fn matrix(&self, iw: f64, ih: f64) -> lemonteavideo_core::animation::Mat {
        let (sx, sy) = (self.scale, self.scale * self.ay);
        let (a, b, c, d) = (sx * self.cos, sx * self.sin, -sy * self.sin, sy * self.cos);
        [a, b, c, d, self.cx - a * iw / 2.0 - c * ih / 2.0, self.cy - b * iw / 2.0 - d * ih / 2.0]
    }

    /// 縦だけ `ay` 倍に（`fit_scale` の 2 つ目）
    pub(crate) fn stretch_y(mut self, ay: f64) -> Self {
        self.ay *= ay;
        self
    }

    /// 文字を見た目の中心に置く: 画像を文字の向き（回転）で下へ `d`（出力の画素。`Sources::text_ink_dy`）ずらす
    pub(crate) fn ink_shift(mut self, d: f64) -> Self {
        self.cx -= d * self.sin;
        self.cy += d * self.cos;
        self
    }

    /// 描けない（表示比率 0 などで幅か高さが 0）
    pub(crate) fn empty(&self) -> bool {
        !(self.scale > 0.0) || !(self.ay.abs() > 0.0)
    }

    /// 縮める向きの読み方: (横のタップの数, 縦のタップの数, 横の幅, 縦の幅)。幅は出力の 1 画素が覆う画像の画素の数（画像の向き）。
    /// 表示比率のないレイヤーは (1, 1, 0, 0)（今までどおりバイリニア）。比率のあるレイヤーは、出力の 1 画素が覆う範囲を
    /// 向きごとに `ceil(幅)` 個の点（バイリニア）の平均で読む（片方の向きだけ大きく縮めてもエイリアシング・モアレが出ない）
    pub(crate) fn taps(&self) -> (u32, u32, f64, f64) {
        if !self.aniso || self.empty() {
            return (1, 1, 0.0, 0.0);
        }
        let k = self.cos.abs() + self.sin.abs();
        let fu = k / self.scale;
        let fv = k / (self.scale * self.ay).abs();
        let n = |f: f64| if f > 1.0 { ((f - 1e-6).ceil() as u32).clamp(1, MAX_TAPS) } else { 1 };
        let (nu, nv) = (n(fu), n(fv));
        (nu, nv, if nu > 1 { fu } else { 0.0 }, if nv > 1 { fv } else { 0.0 })
    }

    /// 出力上の範囲（4 隅を変換した外接の四角形）: (x0, y0, x1, y1)
    pub(crate) fn bounds(&self, iw: f64, ih: f64) -> (f64, f64, f64, f64) {
        let corners = [(-iw / 2.0, -ih / 2.0), (iw / 2.0, -ih / 2.0), (-iw / 2.0, ih / 2.0), (iw / 2.0, ih / 2.0)];
        let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
        for (u, v) in corners {
            let (u, v) = (u * self.scale, v * self.scale * self.ay);
            let (x, y) = (self.cx + u * self.cos - v * self.sin, self.cy + u * self.sin + v * self.cos);
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x);
            y1 = y1.max(y);
        }
        (x0, y0, x1, y1)
    }
}

/// 画像の端の覆い方（0〜1）: 画像の座標 `u`（画素の中心が整数）が、幅 `n` の画像の内側に何画素（出力の画素）入っているか。
/// 端の画素は画像の外（透明）と混ぜずに端の色を延ばし、そのうえで出力の画素が画像に覆われる割合を掛ける
/// （画像の外と混ぜると、枠いっぱいに拡大した素材の端の画素が半透明になり、プレビューで市松模様が透けていた）
#[inline(always)]
fn edge_cover(u: f64, n: f64, scale: f64) -> f32 {
    ((u + 0.5).min(n - 0.5 - u) * scale + 0.5).clamp(0.0, 1.0) as f32
}

/// 画像の画素の読み方（`draw_image` の元の画像）。`get` は `i` 番目の画素のプリマルチプライドの RGBA
trait Texels: Sync {
    fn get(&self, i: usize) -> [f32; 4];
}

/// RGBA8（ストレートアルファ）
struct Rgba8<'a>(&'a [u8]);

impl Texels for Rgba8<'_> {
    #[inline(always)]
    fn get(&self, i: usize) -> [f32; 4] {
        let s = &self.0[i * 4..i * 4 + 4];
        let a = s[3] as f32 / 255.0;
        [s[0] as f32 / 255.0 * a, s[1] as f32 / 255.0 * a, s[2] as f32 / 255.0 * a, a]
    }
}

/// RGBA 16 ビット（リトルエンディアン、ストレートアルファ。10 ビット以上の素材）
struct Rgba16<'a>(&'a [u8]);

impl Texels for Rgba16<'_> {
    #[inline(always)]
    fn get(&self, i: usize) -> [f32; 4] {
        let s = &self.0[i * 8..i * 8 + 8];
        let v = |k: usize| u16::from_le_bytes([s[k * 2], s[k * 2 + 1]]) as f32 / 65535.0;
        let a = v(3);
        [v(0) * a, v(1) * a, v(2) * a, a]
    }
}

/// プリマルチプライドの f32（グループの中の合成結果）
struct F32<'a>(&'a [f32]);

impl Texels for F32<'_> {
    #[inline(always)]
    fn get(&self, i: usize) -> [f32; 4] {
        let s = &self.0[i * 4..i * 4 + 4];
        [s[0], s[1], s[2], s[3]]
    }
}

/// 両目の絵が並んだ画像（横 `row` 画素）の、片目の分 `[左, 上, 幅, 高さ]` だけの画像（`crate::eyes::half`）
struct Half<'a, T> {
    src: &'a T,
    row: usize,
    at: usize,
    w: usize,
}

impl<'a, T: Texels> Half<'a, T> {
    fn new(src: &'a T, row: u32, [x, y, w, _]: [u32; 4]) -> Self {
        Half { src, row: row as usize, at: (y * row + x) as usize, w: w as usize }
    }
}

impl<T: Texels> Texels for Half<'_, T> {
    #[inline(always)]
    fn get(&self, i: usize) -> [f32; 4] {
        self.src.get(self.at + i / self.w * self.row + i % self.w)
    }
}

/// レイヤーの色補正のプログラム（表示だけの設定を足して。バイパス・色補正なしなら None）
pub fn layer_program(view: &lemonteavideo_core::grade::GradeView, l: &Layer) -> Option<std::sync::Arc<lemonteavideo_core::grade::Program>> {
    if view.bypass {
        return None;
    }
    let c = l.color.as_ref()?;
    let ctx = lemonteavideo_core::grade::GradeContext { show_key: view.show_key.as_ref().filter(|(id, _)| *id == l.clip_id).map(|(_, n)| *n), split: view.split, ..l.grade_ctx.clone() };
    Some(lemonteavideo_core::grade::program(c, &ctx))
}

/// クロマキー（`k`）と色補正（`g`）を 1 画素（プリマルチプライド）に掛ける。キー → 色補正の順（GPU の `fs_grade` と同じ）。
/// `pos` は画素の中心（画素）、`size` は画面の大きさ（ウィンドウ・粒子に使う）
#[inline(always)]
pub(crate) fn filter_px(p: [f32; 4], k: Option<&lemonteavideo_core::KeyParams>, g: Option<&lemonteavideo_core::grade::Program>, pos: [f32; 2], size: [f32; 2]) -> [f32; 4] {
    let mut p = p;
    if let Some(k) = k {
        let a = p[3];
        if a <= 0.0 {
            return p;
        }
        let (c, m) = k.apply([p[0] / a, p[1] / a, p[2] / a]);
        let a = a * m;
        p = [c[0] * a, c[1] * a, c[2] * a, a];
    }
    match g {
        Some(g) => grade_px(p, g, pos, size),
        None => p,
    }
}

/// 色補正を 1 画素（プリマルチプライド）に掛ける。色はアルファで割ってから補正し、掛け直す（GPU の `fs_grade` と同じ）
#[inline(always)]
pub(crate) fn grade_px(p: [f32; 4], g: &lemonteavideo_core::grade::Program, pos: [f32; 2], size: [f32; 2]) -> [f32; 4] {
    let a = p[3];
    if a <= 0.0 {
        return p;
    }
    let c = g.apply_at([p[0] / a, p[1] / a, p[2] / a], pos, size);
    [c[0] * a, c[1] * a, c[2] * a, a]
}

/// 画像を出力バッファに重みを掛けて足し込む（バイリニア補間、画像の外は透明）
#[allow(clippy::too_many_arguments)]
fn draw_image<T: Texels>(dst: &mut [f32], w: u32, h: u32, src: &T, img_w: u32, img_h: u32, p: Placement, opacity: f32, mode: Blend, region: Option<[f32; 4]>) {
    let (iw, ih) = (img_w as f64, img_h as f64);
    if p.empty() {
        return;
    }
    // 出力上の範囲（4 隅を変換）
    let (x0, y0, x1, y1) = p.bounds(iw, ih);
    // 見える範囲（ワイプ）
    let [rx0, ry0, rx1, ry1] = region.map(|r| r.map(|v| v.clamp(0.0, 1.0) as f64)).unwrap_or([0.0, 0.0, 1.0, 1.0]);
    let bx0 = (x0.floor().max(0.0).max((rx0 * w as f64).round())) as usize;
    let by0 = (y0.floor().max(0.0).max((ry0 * h as f64).round())) as usize;
    let bx1 = (x1.ceil().min(w as f64).min((rx1 * w as f64).round())) as usize;
    let by1 = (y1.ceil().min(h as f64).min((ry1 * h as f64).round())) as usize;
    if bx0 >= bx1 || by0 >= by1 {
        return;
    }
    let row_len = (w * 4) as usize;
    let (sw, sh) = (img_w as i64, img_h as i64);

    // 拡大率 1・回転なし・整数位置: そのままコピー（文字・等倍の素材）
    let ix = p.cx - iw / 2.0;
    let iy = p.cy - ih / 2.0;
    if (p.scale - 1.0).abs() < 1e-9 && (p.ay - 1.0).abs() < 1e-9 && p.sin == 0.0 && p.cos > 0.0 && ix.fract() == 0.0 && iy.fract() == 0.0 {
        let (ix, iy) = (ix as i64, iy as i64);
        dst.par_chunks_mut(row_len).enumerate().skip(by0).take(by1 - by0).for_each(|(y, row)| {
            let sy = y as i64 - iy;
            if sy < 0 || sy >= sh {
                return;
            }
            for x in bx0..bx1 {
                let sx = x as i64 - ix;
                if sx < 0 || sx >= sw {
                    continue;
                }
                let c = src.get((sy * sw + sx) as usize);
                put(&mut row[x * 4..x * 4 + 4], c.map(|v| v * opacity), mode);
            }
        });
        return;
    }

    // 一般の場合: 出力画素 → 画像座標（逆変換）でバイリニア補間。画像の外は読まず端の画素を延ばし、端は覆う割合で薄くする（`edge_cover`）
    let (inv, inv_y, scale_y) = (1.0 / p.scale, 1.0 / (p.scale * p.ay), p.scale * p.ay);
    let texel = |x: i64, y: i64| -> [f32; 4] { src.get((y.clamp(0, sh - 1) * sw + x.clamp(0, sw - 1)) as usize) };
    let bilinear = |u: f64, v: f64| -> [f32; 4] {
        let (u, v) = (u.clamp(0.0, iw - 1.0), v.clamp(0.0, ih - 1.0));
        let (fx, fy) = (u.floor(), v.floor());
        let (tx, ty) = ((u - fx) as f32, (v - fy) as f32);
        let (x0, y0) = (fx as i64, fy as i64);
        let (a, b, c, d4) = (texel(x0, y0), texel(x0 + 1, y0), texel(x0, y0 + 1), texel(x0 + 1, y0 + 1));
        let mut s = [0f32; 4];
        for k in 0..4 {
            let top = a[k] + (b[k] - a[k]) * tx;
            let bot = c[k] + (d4[k] - c[k]) * tx;
            s[k] = top + (bot - top) * ty;
        }
        s
    };
    let (nu, nv, fu, fv) = p.taps();
    if nu * nv > 1 {
        // 表示比率で縮める向き: 出力の画素が覆う範囲（画像の向き）を nu x nv 個の点の平均で読む（GPU の `fs_draw` と同じ順に足す）
        let n = (nu * nv) as f32;
        dst.par_chunks_mut(row_len).enumerate().skip(by0).take(by1 - by0).for_each(|(y, row)| {
            let dy = y as f64 + 0.5 - p.cy;
            for x in bx0..bx1 {
                let dx = x as f64 + 0.5 - p.cx;
                let u = (dx * p.cos + dy * p.sin) * inv + iw / 2.0 - 0.5;
                let v = (-dx * p.sin + dy * p.cos) * inv_y + ih / 2.0 - 0.5;
                let cover = edge_cover(u, iw, p.scale) * edge_cover(v, ih, scale_y.abs());
                if cover <= 0.0 {
                    continue;
                }
                let mut acc = [0f32; 4];
                for j in 0..nv {
                    let vj = v + ((j as f64 + 0.5) / nv as f64 - 0.5) * fv;
                    for i in 0..nu {
                        let ui = u + ((i as f64 + 0.5) / nu as f64 - 0.5) * fu;
                        let s = bilinear(ui, vj);
                        for k in 0..4 {
                            acc[k] += s[k];
                        }
                    }
                }
                put(&mut row[x * 4..x * 4 + 4], acc.map(|v| v / n * opacity * cover), mode);
            }
        });
        return;
    }
    dst.par_chunks_mut(row_len).enumerate().skip(by0).take(by1 - by0).for_each(|(y, row)| {
        let dy = y as f64 + 0.5 - p.cy;
        for x in bx0..bx1 {
            let dx = x as f64 + 0.5 - p.cx;
            // 逆回転・逆拡大
            let u = (dx * p.cos + dy * p.sin) * inv + iw / 2.0 - 0.5;
            let v = (-dx * p.sin + dy * p.cos) * inv_y + ih / 2.0 - 0.5;
            let cover = edge_cover(u, iw, p.scale) * edge_cover(v, ih, scale_y.abs());
            if cover <= 0.0 {
                continue;
            }
            let (u, v) = (u.clamp(0.0, iw - 1.0), v.clamp(0.0, ih - 1.0));
            let (fx, fy) = (u.floor(), v.floor());
            let (tx, ty) = ((u - fx) as f32, (v - fy) as f32);
            let (x0, y0) = (fx as i64, fy as i64);
            let (a, b, c, d4) = (texel(x0, y0), texel(x0 + 1, y0), texel(x0, y0 + 1), texel(x0 + 1, y0 + 1));
            let mut s = [0f32; 4];
            for k in 0..4 {
                let top = a[k] + (b[k] - a[k]) * tx;
                let bot = c[k] + (d4[k] - c[k]) * tx;
                s[k] = (top + (bot - top) * ty) * opacity * cover;
            }
            put(&mut row[x * 4..x * 4 + 4], s, mode);
        }
    });
}

/// マットの係数。`bp` は `hdr::Target::blend_params`（SDR の白の信号の値とルマの係数。SDR の白で全部見せる。A83）
fn matte_factor(m: &[f32], mode: MatteMode, bp: [f32; 4]) -> f32 {
    let a = m[3].clamp(0.0, 1.0);
    // プリマルチプライドなので輝度は「明るさ × 不透明度」
    let luma = ((bp[1] * m[0] + bp[2] * m[1] + bp[3] * m[2]) / bp[0]).clamp(0.0, 1.0);
    match mode {
        MatteMode::Alpha => a,
        MatteMode::AlphaInverted => 1.0 - a,
        MatteMode::Luma | MatteMode::LumaOnBlack | MatteMode::LumaPremultiplied => luma,
        MatteMode::LumaInverted => 1.0 - luma,
    }
}

/// 書き出しの透過の出し方（`Compositor::with_alpha`・`GpuCompositor::with_alpha`）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AlphaOut {
    /// 色を、透過を掛ける前のものにする。false なら、黒い背景に重ねたもの（透過を出さないときと同じ）
    pub straight: bool,
    /// 透過の面を、リミテッドレンジ（アルファマットの動画の輝度）にする。false なら 0〜最大
    pub limited: bool,
}

impl AlphaOut {
    /// 書き出しの設定から（黒い背景に重ねるだけなら None）
    pub fn of(a: lemonteavideo_media::master::Alpha) -> Option<AlphaOut> {
        use lemonteavideo_media::master::Alpha;
        match a {
            Alpha::Black => None,
            Alpha::Inside => Some(AlphaOut { straight: true, limited: false }),
            Alpha::MatteOnBlack => Some(AlphaOut { straight: false, limited: true }),
            Alpha::Matte => Some(AlphaOut { straight: true, limited: true }),
        }
    }

    /// 透過の面の値: 透明の値と、不透明までの幅
    pub(crate) fn range(self, deep: bool) -> (f32, f32) {
        match (self.limited, deep) {
            (false, false) => (0.0, 255.0),
            (false, true) => (0.0, 1023.0),
            (true, false) => (16.0, 219.0),
            (true, true) => (64.0, 876.0),
        }
    }
}

/// これより薄い所は、書くと 0 になる。透過を掛ける前の色に戻すときは、透明とみなして近くの色を使う
const EMPTY: f32 = 1.0 / 4096.0;

/// 書き出しの透過: プリマルチプライドのキャンバス `c` の色を、透過を掛ける前の色に。透明な所には近くの色を広げておく（圧縮したときに、
/// 縁に黒がにじまない）。GPU の `fs_unmix` と同じ式
fn unmix(c: &[f32], w: u32, h: u32, out: &mut [f32]) {
    let (w, h) = (w as usize, h as usize);
    // 何か描いてある行。上下 8 行にもなければ、広げる色もない
    let used: Vec<bool> = c.par_chunks(4 * w).map(|r| r.chunks_exact(4).any(|p| p[3] > 0.0)).collect();
    out.par_chunks_mut(4 * w).enumerate().for_each(|(y, row)| {
        if !used[y.saturating_sub(8)..(y + 9).min(h)].contains(&true) {
            return;
        }
        for (x, o) in row.chunks_exact_mut(4).enumerate() {
            let p = &c[(y * w + x) * 4..][..4];
            let a = p[3].clamp(0.0, 1.0);
            // 近い輪から順に、色のある所を探す
            let near = || {
                [1isize, 2, 4, 8].into_iter().map(|r| {
                    let mut s = [0f32; 4];
                    for (dx, dy) in [(-1, -1), (0, -1), (1, -1), (-1, 0), (1, 0), (-1, 1), (0, 1), (1, 1)] {
                        let (Some(u), Some(v)) = (x.checked_add_signed(dx * r).filter(|u| *u < w), y.checked_add_signed(dy * r).filter(|v| *v < h)) else { continue };
                        s.iter_mut().zip(&c[(v * w + u) * 4..][..4]).for_each(|(s, q)| *s += q);
                    }
                    s
                })
            };
            let s = if a > EMPTY { Some([p[0], p[1], p[2], a]) } else { near().find(|s| s[3] > EMPTY) };
            if let Some(s) = s {
                (0..3).for_each(|i| o[i] = (s[i] / s[3]).clamp(0.0, 1.0));
            }
            o[3] = a;
        }
    });
}

/// キャンバスの透過を、`canvas_to_yuv` の YUV の後ろに 1 つの面として並べる
fn push_alpha(c: &[f32], w: u32, h: u32, out: &mut Vec<u8>, a: AlphaOut, deep: bool) {
    let (w, h, b) = (w as usize, h as usize, if deep { 2 } else { 1 });
    let (low, span) = a.range(deep);
    let base = out.len();
    out.resize(base + w * h * b, 0);
    out[base..].par_chunks_mut(w * b).zip(c.par_chunks(4 * w)).for_each(|(row, c)| {
        for (o, p) in row.chunks_exact_mut(b).zip(c.chunks_exact(4)) {
            let v = low + span * p[3].clamp(0.0, 1.0) + 0.5;
            if deep { o.copy_from_slice(&(v as u16).to_le_bytes()) } else { o[0] = v as u8 }
        }
    });
}

/// 不透明なキャンバス（RGB 0〜1）→ YUV420P / YUV422P / YUV444P（`fmt`。10 ビットの形式なら 16 ビットのリトルエンディアンに 0〜1023。
/// リミテッドレンジ、行列は色空間に合わせる）。間引く色差は、左の画素を中心にした RGB の平均（4:2:0 は縦 2 行も）から
pub(crate) fn canvas_to_yuv(c: &[f32], w: u32, h: u32, out: &mut Vec<u8>, m: Matrix, fmt: OutFormat) {
    let (dx, dy) = fmt.chroma_div();
    let (kr, kb) = match m {
        Matrix::Bt709 => (0.2126f32, 0.0722f32),
        Matrix::Bt601 => (0.299, 0.114),
        Matrix::Bt2020 => (0.2627, 0.0593),
    };
    let kg = 1.0 - kr - kb;
    let (cb_div, cr_div) = (2.0 * (1.0 - kb), 2.0 * (1.0 - kr));
    // 8 ビット: Y 16〜235、色差 16〜240（中心 128）。10 ビットは 4 倍（Y 64〜940、色差 64〜960、中心 512）
    let deep = fmt.is_deep();
    let (k, max) = if deep { (4.0f32, 1023.0f32) } else { (1.0, 255.0) };
    let b = fmt.sample_bytes();
    let wr = move |row: &mut [u8], x: usize, v: f32| {
        let v = (v + 0.5).clamp(0.0, max);
        if deep {
            row[x * 2..x * 2 + 2].copy_from_slice(&(v as u16).to_le_bytes());
        } else {
            row[x] = v as u8;
        }
    };
    let luma = |r: f32, g: f32, b: f32| kr * r + kg * g + kb * b;
    let (w, h) = (w as usize, h as usize);
    let (cw, ch) = (w / dx, h / dy);
    out.clear();
    out.resize((w * h + 2 * cw * ch) * b, 0);
    let (y_plane, uv) = out.split_at_mut(w * h * b);
    let (u_plane, v_plane) = uv.split_at_mut(cw * ch * b);
    y_plane.par_chunks_mut(w * b).enumerate().for_each(|(y, row)| {
        for x in 0..w {
            let p = &c[(y * w + x) * 4..];
            wr(row, x, k * (16.0 + 219.0 * luma(p[0].clamp(0.0, 1.0), p[1].clamp(0.0, 1.0), p[2].clamp(0.0, 1.0))));
        }
    });
    // 横に間引く色差の位置は、動画の規格の「左の画素」（読むときと同じ）なので、左の画素を中心に、両どなりの画素も使う
    // （重みは 1・2・1。画面の端では端の画素を延ばす）。縦は 2 行の間なので、2 行の平均。GPU の `fs_uv` と同じ式
    let taps: &[(isize, f32)] = if dx == 2 { &[(-1, 1.0), (0, 2.0), (1, 1.0)] } else { &[(0, 1.0)] };
    let n = taps.iter().map(|t| t.1).sum::<f32>() * dy as f32;
    u_plane.par_chunks_mut(cw * b).zip(v_plane.par_chunks_mut(cw * b)).enumerate().for_each(|(cy, (urow, vrow))| {
        for cx in 0..cw {
            let (mut r, mut g, mut bl) = (0.0f32, 0.0f32, 0.0f32);
            for sy in 0..dy {
                for &(sx, k) in taps {
                    let x = (cx * dx).saturating_add_signed(sx).min(w - 1);
                    let p = &c[((cy * dy + sy) * w + x) * 4..];
                    r += p[0].clamp(0.0, 1.0) * k;
                    g += p[1].clamp(0.0, 1.0) * k;
                    bl += p[2].clamp(0.0, 1.0) * k;
                }
            }
            let (r, g, bl) = (r / n, g / n, bl / n);
            let yv = luma(r, g, bl);
            wr(urow, cx, k * (128.0 + 224.0 * (bl - yv) / cb_div));
            wr(vrow, cx, k * (128.0 + 224.0 * (r - yv) / cr_div));
        }
    });
}

/// 灰色の色差の面 2 つ（アルファマットの動画の、輝度のあとに続ける）
pub(crate) fn gray_chroma(c: lemonteavideo_core::Chroma, deep: bool, w: u32, h: u32) -> Vec<u8> {
    let (dx, dy) = yuv_format(c).chroma_div();
    let n = 2 * (w as usize / dx) * (h as usize / dy);
    if deep { 512u16.to_le_bytes().repeat(n) } else { vec![128; n] }
}

/// 黒の YUV フレーム（`fmt` は 4:2:0 / 4:2:2 / 4:4:4）
pub fn black_yuv_ex(w: u32, h: u32, fmt: OutFormat) -> Vec<u8> {
    let (dx, dy) = fmt.chroma_div();
    let y = (w * h) as usize;
    let c = (w as usize / dx) * (h as usize / dy);
    if fmt.is_deep() {
        // 10 ビット: Y 64、色差 512（16 ビットのリトルエンディアン）
        let mut v = Vec::with_capacity((y + 2 * c) * 2);
        for _ in 0..y {
            v.extend_from_slice(&64u16.to_le_bytes());
        }
        for _ in 0..2 * c {
            v.extend_from_slice(&512u16.to_le_bytes());
        }
        return v;
    }
    let mut v = vec![16u8; y];
    v.resize(y + 2 * c, 128);
    v
}

/// アスペクト比が異なる素材を中央に配置（レターボックス / ピラーボックス。`fmt` は 4:2:0 / 4:2:2 / 4:4:4、8 / 10 ビット）。
/// 位置は色差の間引きの単位にそろえる
pub fn blit_center_yuv_ex(dst: &mut [u8], dw: u32, dh: u32, src: &[u8], sw: u32, sh: u32, fmt: OutFormat) {
    let (dx, dy) = fmt.chroma_div();
    let b = fmt.sample_bytes();
    let (dw, dh, sw, sh) = (dw as usize, dh as usize, sw as usize, sh as usize);
    let ox = (dw - sw.min(dw)) / 2 / dx * dx;
    let oy = (dh - sh.min(dh)) / 2 / dy * dy;
    for y in 0..sh.min(dh) {
        let d = ((oy + y) * dw + ox) * b;
        dst[d..d + sw.min(dw) * b].copy_from_slice(&src[y * sw * b..(y * sw + sw.min(dw)) * b]);
    }
    let (dcw, dch, scw, sch) = (dw / dx, dh / dy, sw / dx, sh / dy);
    for p in 0..2 {
        let dbase = dw * dh + p * dcw * dch;
        let sbase = sw * sh + p * scw * sch;
        for y in 0..sch.min(dch) {
            let d = (dbase + (oy / dy + y) * dcw + ox / dx) * b;
            let s = (sbase + y * scw) * b;
            dst[d..d + scw.min(dcw) * b].copy_from_slice(&src[s..s + scw.min(dcw) * b]);
        }
    }
}

pub fn black_yuv(w: u32, h: u32) -> Vec<u8> {
    black_yuv_ex(w, h, OutFormat::Yuv420p)
}

/// アスペクト比が異なる素材を中央に配置（4:2:0）
pub fn blit_center_yuv(dst: &mut [u8], dw: u32, dh: u32, src: &[u8], sw: u32, sh: u32) {
    blit_center_yuv_ex(dst, dw, dh, src, sw, sh, OutFormat::Yuv420p)
}

/// 単色の RGBA（テスト・GUI 用）
pub fn solid(color: &str) -> Option<[u8; 4]> {
    parse_color(color)
}

/// `v` を 0 の `n` 個にする。メモリが取れなければエラー（`resize` のままだとアプリごと落ちる）
fn zeroed(v: &mut Vec<f32>, n: usize) -> Result<()> {
    v.clear();
    if v.try_reserve_exact(n).is_err() {
        *v = Vec::new();
        anyhow::bail!(tf!("メモリが足りません (合成に {:.1} GB 必要)", n as f64 * 4.0 / 1e9));
    }
    v.resize(n, 0.0);
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use lemonteavideo_core::TextStyle;

    fn comp(w: u32, h: u32) -> Compositor {
        Compositor::new(w, h, w, false, Box::new(|_| None))
    }

    fn layer(content: LayerContent, weight: f32, transform: Option<Transform>) -> Layer {
        Layer { content, transform, weight, clip_id: String::new(), region: None, push: 0.0, over: None, reveal: Vec::new(), own: None, color: None, key: None, grade_ctx: Default::default(), plugins: Vec::new(), fx: Vec::new(), blend: Default::default(), local: 0.0 }
    }

    #[test]
    fn blit_pillarbox() {
        let (dw, dh) = (8u32, 4u32);
        let mut dst = black_yuv(dw, dh);
        let src = vec![200u8; (4 * 4 + 2 * 2 * 2) as usize];
        blit_center_yuv(&mut dst, dw, dh, &src, 4, 4);
        assert_eq!(&dst[0..8], &[16, 16, 200, 200, 200, 200, 16, 16]);
    }

    #[test]
    fn solid_mix_and_yuv_range() {
        let mut c = comp(16, 8);
        // 白 0.5 + 黒 0.5 → 灰色。白 100% → Y=235、黒 → Y=16
        let f = |w: f32| vec![TrackFrame { track_id: "t".into(), layers: vec![layer(LayerContent::Solid([255, 255, 255, 255]), w, None)], matte: None }];
        let mut out = Vec::new();
        c.render_yuv(&f(1.0), &mut out).unwrap();
        assert_eq!(out[0], 235);
        assert_eq!(out[16 * 8], 128); // U
        c.render_yuv(&f(0.0), &mut out).unwrap();
        assert_eq!(out[0], 16);
        c.render_yuv(&f(0.5), &mut out).unwrap();
        assert!((out[0] as i32 - 126).abs() <= 1, "{}", out[0]);
    }

    /// 10 ビットの書き出し: 白は Y=940、黒は Y=64、色差の中心は 512（16 ビットのリトルエンディアン）。8 ビットの 4 倍
    #[test]
    fn yuv10_output() {
        let u16s = |b: &[u8]| b.chunks(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect::<Vec<_>>();
        for chroma in lemonteavideo_core::Chroma::ALL {
            let mut c = comp(8, 4).with_chroma(chroma).with_depth(lemonteavideo_core::BitDepth::Ten);
            let f = |col: [u8; 4]| vec![TrackFrame { track_id: "t".into(), layers: vec![layer(LayerContent::Solid(col), 1.0, None)], matte: None }];
            let mut out = Vec::new();
            c.render_yuv(&f([255, 255, 255, 255]), &mut out).unwrap();
            assert_eq!(out.len(), yuv_format(chroma).with_depth(true).frame_bytes(8, 4));
            let v = u16s(&out);
            assert!(v[..32].iter().all(|&y| y == 940) && v[32..].iter().all(|&c| c == 512), "{chroma:?} {v:?}");
            c.render_yuv(&f([0, 0, 0, 255]), &mut out).unwrap();
            assert!(u16s(&out)[..32].iter().all(|&y| y == 64));
            // 赤: 8 ビットの値の約 4 倍（Y 63 → 250 前後、Cr 240 → 960）
            c.render_yuv(&f([255, 0, 0, 255]), &mut out).unwrap();
            let v = u16s(&out);
            assert!((v[0] as i32 - 250).abs() <= 1 && *v.last().unwrap() == 960, "{chroma:?} {} {}", v[0], v.last().unwrap());
        }
        // 黒の画面と中央に置く（10 ビット）
        let fmt = OutFormat::Yuv422p10;
        let mut dst = black_yuv_ex(8, 4, fmt);
        assert_eq!(u16s(&dst[..2])[0], 64);
        let mut src = Vec::new();
        for _ in 0..(4 * 2 + 2 * 2 * 2) {
            src.extend_from_slice(&700u16.to_le_bytes());
        }
        blit_center_yuv_ex(&mut dst, 8, 4, &src, 4, 2, fmt);
        let v = u16s(&dst);
        assert_eq!(&v[8..16], &[64, 64, 700, 700, 700, 700, 64, 64]);
    }

    /// 色補正: レイヤーを補正してから重ねる（彩度 -100 で白黒、透明な所はそのまま）
    #[test]
    fn grade_layer() {
        let mut c = comp(16, 8);
        let mut l = layer(LayerContent::Solid([200, 60, 30, 255]), 1.0, None);
        l.color = Some(lemonteavideo_core::ColorCorrection { saturation: -100.0, ..Default::default() });
        let f = vec![TrackFrame { track_id: "t".into(), layers: vec![layer(LayerContent::Solid([0, 0, 255, 255]), 1.0, None)], matte: None }, TrackFrame { track_id: "u".into(), layers: vec![l.clone()], matte: None }];
        let mut out = Vec::new();
        c.render_rgba(&f, &mut out).unwrap();
        assert!(out[0] == out[1] && out[1] == out[2] && out[0] > 60 && out[0] < 200, "{:?}", &out[..4]);
        // 半透明: 下の青が透けて見える（補正は色だけに掛かり、透明度は変えない）
        l.transform = Some(Transform { x: 0.0, y: 0.0, scale: 1.0, rotation_deg: 0.0, opacity: 0.5, aspect_x: 1.0, aspect_y: 1.0 });
        let f = vec![f[0].clone(), TrackFrame { track_id: "u".into(), layers: vec![l], matte: None }];
        c.render_rgba(&f, &mut out).unwrap();
        assert!(out[2] > out[0] + 60, "{:?}", &out[..4]);
        // 色補正の付いた動画 1 本は、高速経路（素材の YUV をそのまま）を通らない
        let mut v = layer(LayerContent::Media { media_id: "v".into(), time: 0.0, still: false, native: 1.0 }, 1.0, None);
        assert!(Compositor::simple(&[TrackFrame { track_id: "t".into(), layers: vec![v.clone()], matte: None }]).is_some());
        v.color = Some(lemonteavideo_core::ColorCorrection { exposure: 1.0, ..Default::default() });
        assert!(Compositor::simple(&[TrackFrame { track_id: "t".into(), layers: vec![v], matte: None }]).is_none());
    }

    /// クロマキー: キーの色の所が透明になり、下のトラックが見える。離れた色は残る。高速経路を通らない
    #[test]
    fn chroma_key_layer() {
        let mut c = comp(16, 8);
        let key = |spill: f64| lemonteavideo_core::ChromaKey { color: "#00FF00".into(), tolerance: 20.0, softness: 10.0, spill }.params();
        let mut l = layer(LayerContent::Solid([0, 255, 0, 255]), 1.0, None);
        l.key = Some(key(0.0));
        let blue = TrackFrame { track_id: "t".into(), layers: vec![layer(LayerContent::Solid([0, 0, 255, 255]), 1.0, None)], matte: None };
        let mut out = Vec::new();
        c.render_rgba(&[blue.clone(), TrackFrame { track_id: "u".into(), layers: vec![l.clone()], matte: None }], &mut out).unwrap();
        assert_eq!(&out[..4], &[0, 0, 255, 255], "緑が抜けて下の青が見える");
        // 離れた色（赤）は残る
        l.content = LayerContent::Solid([255, 0, 0, 255]);
        c.render_rgba(&[blue.clone(), TrackFrame { track_id: "u".into(), layers: vec![l.clone()], matte: None }], &mut out).unwrap();
        assert_eq!(&out[..4], &[255, 0, 0, 255]);
        // 色補正と両方: キーで抜けた所は補正しても透明のまま
        l.content = LayerContent::Solid([0, 255, 0, 255]);
        l.color = Some(lemonteavideo_core::ColorCorrection { exposure: 2.0, ..Default::default() });
        c.render_rgba(&[blue, TrackFrame { track_id: "u".into(), layers: vec![l], matte: None }], &mut out).unwrap();
        assert_eq!(&out[..4], &[0, 0, 255, 255]);
        let mut v = layer(LayerContent::Media { media_id: "v".into(), time: 0.0, still: false, native: 1.0 }, 1.0, None);
        v.key = Some(key(30.0));
        assert!(Compositor::simple(&[TrackFrame { track_id: "t".into(), layers: vec![v], matte: None }]).is_none());
    }

    #[test]
    fn yuv444_output() {
        // 赤一色を 4:4:4 で: Y / U / V の各面が全画素あり、BT.709 の赤の値になる
        let mut c = comp(8, 4).with_chroma(lemonteavideo_core::Chroma::Yuv444);
        let f = vec![TrackFrame { track_id: "t".into(), layers: vec![layer(LayerContent::Solid([255, 0, 0, 255]), 1.0, None)], matte: None }];
        let mut out = Vec::new();
        c.render_yuv(&f, &mut out).unwrap();
        assert_eq!(out.len(), 8 * 4 * 3);
        let (y, u, v) = (out[0], out[32], out[64]);
        // BT.709 の赤: Y=63, Cb=102, Cr=240
        assert!((y as i32 - 63).abs() <= 1 && (u as i32 - 102).abs() <= 1 && (v as i32 - 240).abs() <= 1, "{y} {u} {v}");
        assert!(out[32..64].iter().all(|&x| x == u));
    }

    #[test]
    fn yuv422_output() {
        // 4:2:2: 色差は横だけ半分（縦は全行）。左右で色が違う 2 画素は平均、上下で違う行はそれぞれの色
        let mut c = comp(8, 4).with_chroma(lemonteavideo_core::Chroma::Yuv422);
        let f = vec![TrackFrame { track_id: "t".into(), layers: vec![layer(LayerContent::Solid([255, 0, 0, 255]), 1.0, None)], matte: None }];
        let mut out = Vec::new();
        c.render_yuv(&f, &mut out).unwrap();
        assert_eq!(out.len(), 8 * 4 + 2 * 4 * 4);
        let (u, v) = (out[32], out[48]);
        assert!((u as i32 - 102).abs() <= 1 && (v as i32 - 240).abs() <= 1, "{u} {v}");
        // 上半分を白、下半分を赤にしたキャンバス: 色差の行は上 2 行が白 (128)、下 2 行が赤
        let mut out = Vec::new();
        let mut canvas = vec![0f32; 8 * 4 * 4];
        for (i, p) in canvas.chunks_mut(4).enumerate() {
            p.copy_from_slice(if i < 16 { &[1.0, 1.0, 1.0, 1.0] } else { &[1.0, 0.0, 0.0, 1.0] });
        }
        canvas_to_yuv(&canvas, 8, 4, &mut out, Matrix::Bt709, OutFormat::Yuv422p);
        let up = &out[32..48];
        assert!(up[..8].iter().all(|&x| x == 128) && up[8..].iter().all(|&x| (x as i32 - 102).abs() <= 1), "{up:?}");
        // 左右の 2 画素の平均（左が白、右が黒 → 灰色、色差は 128）
        let mut canvas = vec![0f32; 8 * 4 * 4];
        for (i, p) in canvas.chunks_mut(4).enumerate() {
            p.copy_from_slice(if i % 2 == 0 { &[1.0, 1.0, 1.0, 1.0] } else { &[0.0, 0.0, 0.0, 1.0] });
        }
        canvas_to_yuv(&canvas, 8, 4, &mut out, Matrix::Bt709, OutFormat::Yuv422p);
        assert!(out[32..].iter().all(|&x| x == 128));
        // 中央に配置: 4:2:2 の色差は縦の位置を行ごとに合わせる
        let mut dst = black_yuv_ex(8, 4, OutFormat::Yuv422p);
        let src = vec![200u8; 4 * 2 + 2 * 2 * 2];
        blit_center_yuv_ex(&mut dst, 8, 4, &src, 4, 2, OutFormat::Yuv422p);
        assert_eq!(&dst[8..16], &[16, 16, 200, 200, 200, 200, 16, 16]);
        assert_eq!(&dst[32 + 4..32 + 8], &[128, 200, 200, 128]);
    }

    #[test]
    fn track_matte_cuts_out() {
        let mut c = comp(8, 8);
        // 白い全面を、左半分だけ不透明な単色マットで切り抜く…は単色では作れないので、
        // 不透明度 0.25 の白をマットにして「白 × 0.25」になることを確認
        let matte = vec![layer(LayerContent::Solid([255, 255, 255, 255]), 0.25, None)];
        let f = vec![TrackFrame {
            track_id: "t".into(),
            layers: vec![layer(LayerContent::Solid([255, 255, 255, 255]), 1.0, None)],
            matte: Some((matte.clone(), MatteMode::Alpha)),
        }];
        let mut out = Vec::new();
        c.render_rgba(&f, &mut out).unwrap();
        assert!((out[0] as i32 - 64).abs() <= 1, "{}", out[0]);
        let f = vec![TrackFrame { matte: Some((matte, MatteMode::AlphaInverted)), ..f[0].clone() }];
        c.render_rgba(&f, &mut out).unwrap();
        assert!((out[0] as i32 - 191).abs() <= 1, "{}", out[0]);
    }

    /// 縦長のシーケンス（1080x1920）を横長の出力にネストすると、画面に収まる大きさ（中央の縦長の部分）に描かれる
    #[test]
    fn nested_keeps_aspect() {
        let mut c = comp(320, 180);
        let inner = vec![TrackFrame { track_id: "i".into(), layers: vec![layer(LayerContent::Solid([255, 0, 0, 255]), 1.0, None)], matte: None }];
        let f = vec![TrackFrame { track_id: "t".into(), layers: vec![layer(LayerContent::Nested { frames: inner, width: 1080, height: 1920 }, 1.0, None)], matte: None }];
        let mut out = Vec::new();
        c.render_rgba(&f, &mut out).unwrap();
        let px = |x: usize, y: usize| (out[(y * 320 + x) * 4], out[(y * 320 + x) * 4 + 1]);
        assert_eq!(px(160, 90), (255, 0), "中央は赤");
        assert_eq!(px(160, 2), (255, 0), "縦は画面いっぱい");
        assert_eq!(px(40, 90), (0, 0), "左右は黒");
        assert_eq!(px(280, 90), (0, 0));
    }

    /// 枠いっぱいに拡大した画像の端の画素が半透明にならない（プレビューで市松模様が透けていた）
    #[test]
    fn scaled_image_edges_are_opaque() {
        let (w, h) = (10u32, 10u32);
        let mut dst = vec![0f32; (w * h * 4) as usize];
        let img = [255u8; 2 * 2 * 4];
        let p = placement(None, 5.0, 0.0, 0.0, 1.0, w, h);
        draw_image(&mut dst, w, h, &Rgba8(&img), 2, 2, p, 1.0, Blend::Over, None);
        assert!(dst.chunks(4).all(|c| (c[3] - 1.0).abs() < 1e-6), "端まで不透明: {:?}", dst.chunks(4).map(|c| c[3]).collect::<Vec<_>>());
        // 画像の外の画素は覆う割合だけ（半分かかる画素は半分）
        let mut dst = vec![0f32; (w * h * 4) as usize];
        let p = placement(None, 4.0, 0.0, 0.0, 1.0, w, h); // 8x8 を 10x10 の中央に (1〜9)
        draw_image(&mut dst, w, h, &Rgba8(&img), 2, 2, p, 1.0, Blend::Over, None);
        let a = |x: u32, y: u32| dst[((y * w + x) * 4 + 3) as usize];
        assert_eq!((a(0, 5), a(1, 5), a(5, 5), a(8, 5), a(9, 5)), (0.0, 1.0, 1.0, 1.0, 0.0));
    }

    /// 偶数に丸めて縮小した画像も、元の縦横比で枠いっぱいに置く
    #[test]
    fn fit_scale_restores_aspect() {
        // 1920x1080 を 1280x536 の枠に収めると 952.9x536。デコーダーは 952x536 にする
        let (bx, ay) = fit_scale((1280.0, 536.0), 952, 536, (1920, 1080));
        assert!((952.0 * bx - 1920.0 * 536.0 / 1080.0).abs() < 1e-9 && (536.0 * bx * ay - 536.0).abs() < 1e-9);
        // 元の大きさが分からなければ画像の大きさで
        assert_eq!(fit_scale((100.0, 100.0), 50, 25, (0, 0)), (2.0, 1.0));
    }

    /// プレビューの大きさを偶数に丸めて縦横比がずれても、シーケンスの枠で収めれば左右の端まで埋まる
    #[test]
    fn seq_height_fills_rounded_preview() {
        let inner = vec![TrackFrame { track_id: "i".into(), layers: vec![layer(LayerContent::Solid([255, 0, 0, 255]), 1.0, None)], matte: None }];
        let f = vec![TrackFrame { track_id: "t".into(), layers: vec![layer(LayerContent::Nested { frames: inner, width: 1920, height: 804 }, 1.0, None)], matte: None }];
        // 1920x804 のタイムラインを 320 幅で: 本当は 134 の高さ。132 に丸めた
        let alpha = |c: &mut Compositor| {
            let mut out = Vec::new();
            c.render_rgba(&f, &mut out).unwrap();
            (out[(66 * 320) * 4 + 3], out[(66 * 320 + 319) * 4 + 3])
        };
        assert_ne!(alpha(&mut Compositor::new(320, 132, 1920, false, Box::new(|_| None))), (255, 255), "出力の枠で収めると左右が足りない");
        assert_eq!(alpha(&mut Compositor::new(320, 132, 1920, false, Box::new(|_| None)).with_seq_height(804)), (255, 255));
    }

    #[test]
    fn source_scale_boxes() {
        // 素材を読む枠: 画面より小さくしない。100% が画面の 2 倍なら 2 倍の枠
        assert_eq!(decode_box(960, 540, 0.5), (960, 540));
        // 32K の静止画: 小さい画像の拡大は 8192 まで、大きい画像は画像の大きさまで
        assert_eq!(still_box(16384, 8192, 0.01), (16384, 8192));
        assert_eq!(still_box(32768, 16384, 0.01), (8192, 4096));
        assert_eq!(still_box(32768, 16384, 0.5), (16384, 8192));
        assert_eq!(still_box(32768, 16384, 2.0), (32768, 16384));
        assert_eq!(decode_box(960, 540, 2.0), (1920, 1080));
        // ネスト: 3840x2160 のグループを 1920x1080 の出力 (タイムラインも 1920x1080, unit 1) に置くと、収めた大きさ (0.5) より
        // 解像度どおり (1) の方が大きいので 1 で合成し、画面に収めるには 0.5 倍
        assert_eq!(nested_scale((1920.0, 1080.0), 1.0, 3840, 2160, None), 1.0);
        assert_eq!(fit_scale((1920.0, 1080.0), 3840, 2160, (3840, 2160)), (0.5, 1.0));
        // 小さいグループは収めた大きさで合成
        assert_eq!(nested_scale((1920.0, 1080.0), 1.0, 960, 540, None), 2.0);
        // 元の大きさ以下に置くなら、元の大きさで
        let at = |scale: f64| Transform { x: 0.0, y: 0.0, scale, rotation_deg: 0.0, opacity: 1.0, aspect_x: 1.0, aspect_y: 1.0 };
        assert_eq!([0.5, 0.2, 0.6, 1.0].map(|s| nested_scale((1920.0, 1080.0), 1.0, 960, 540, Some(&at(s)))), [1.0, 1.0, 2.0, 2.0]);
        // 文字は拡大を大きさ・縁取りに繰り入れて描く（引き伸ばさない）
        let style = TextStyle { size: 40.0, outline_width: 2.0, x: 7.0, ..Default::default() };
        let tf = Transform { x: 1.0, y: 2.0, scale: 3.0, rotation_deg: 5.0, opacity: 0.5, aspect_x: 1.0, aspect_y: 1.0 };
        let (st, t, xy) = text_unscaled(&style, Some(&tf), 0.5);
        assert_eq!((st.size, st.outline_width, st.x), (60.0, 3.0, 7.0));
        assert_eq!(t, Some(Transform { scale: 1.0, ..tf.clone() }));
        assert_eq!(xy, [1.0, 1.0]);
        // 表示比率は文字を描くときの横・縦の倍率にして、変形からは外す
        let (_, t, xy) = text_unscaled(&style, Some(&Transform { aspect_x: 2.0, aspect_y: 0.25, ..tf.clone() }), 0.5);
        assert_eq!(t, Some(Transform { scale: 1.0, ..tf }));
        assert_eq!(xy, [2.0, 0.25]);
    }

    /// 2 重の縁取りは、文字のアニメーションでまとまりごとに描いても隣の字の塗りに重ならない (先に全部の 2 重の縁取りを描く):
    /// 動きの終わった文字のアニメーション付きの絵は、文字全体で描いた絵とほとんど同じ
    #[test]
    fn unit_border_stays_under_neighbours() {
        use lemonteavideo_core::effects::{EffectKind, VideoEffect};
        let style = TextStyle { size: 60.0, outline_width: 5.0, color: "#FFFFFF".into(), outline_color: "#000000".into(), ..Default::default() };
        let mut border = VideoEffect::new(EffectKind::TextBorder, 2);
        border.set("border", 8.0);
        border.set("color", lemonteavideo_core::keyframe::pack_rgba([255, 0, 0, 255]));
        let run = |fx: Vec<VideoEffect>| {
            let mut c = comp(320, 180);
            let mut l = layer(LayerContent::Text { text: "歌詞歌詞".into(), style: style.clone() }, 1.0, None);
            l.fx = fx;
            let f = vec![TrackFrame { track_id: "t".into(), layers: vec![l], matte: None }];
            let mut out = Vec::new();
            c.render_rgba(&f, &mut out).map(|_| out)
        };
        let Ok(whole) = run(vec![border.clone()]) else { return };
        let units = run(vec![VideoEffect::new(EffectKind::TextAnimate, 1), border]).unwrap();
        let red = |o: &Vec<u8>| o.chunks(4).filter(|p| p[0] > 200 && p[1] < 60 && p[2] < 60).count();
        let differ = whole.chunks(4).zip(units.chunks(4)).filter(|(a, b)| a.iter().zip(b.iter()).any(|(x, y)| x.abs_diff(*y) > 60)).count();
        assert!(red(&whole) > 200);
        assert!(differ * 10 < red(&whole), "まとまりごとの絵が文字全体の絵と違う画素 {differ} (2 重の縁取り {})", red(&whole));
    }

    /// HDR のタイムラインでは、グラデーションの要素のある文字を 16 ビットで描く（段にならないように）。1 色の要素だけなら 8 ビットのまま
    #[test]
    fn hdr_part_gradient_is_deep() {
        use lemonteavideo_core::{TextPart, TextPartGradient};
        let mut c = comp(320, 180);
        c.src.target = crate::hdr::Target::of(lemonteavideo_core::ColorSpace::Bt2020Pq);
        let style = |gradient: Option<TextPartGradient>| TextStyle { size: 80.0, outline_width: 0.0, parts: vec![TextPart { id: 1, color: "#808080".into(), gradient, ranges: vec![[0, 1]], ..Default::default() }], ..Default::default() };
        let Ok((_, plain)) = c.src.text_xy("■", &style(None), [1.0, 1.0], None) else { return };
        let (_, img) = c.src.text_xy("■", &style(Some(TextPartGradient { color: "#A0A0A0".into(), ..Default::default() })), [1.0, 1.0], None).unwrap();
        assert!(!plain.deep && img.deep && img.data.len() == plain.data.len() * 2);
        let row = &img.data[(img.h / 2 * img.w) as usize * 8..][..img.w as usize * 8];
        let mut levels: Vec<u16> = row.chunks(8).filter(|p| p[6..8] == [255, 255]).map(|p| u16::from_le_bytes([p[0], p[1]])).filter(|v| *v > 0).collect();
        assert!(levels.is_sorted(), "{levels:?}");
        levels.dedup();
        assert!(levels.len() > 25, "{levels:?}");
    }

    /// 流れるグラデーションの文字は毎フレーム変わるので、描いた画像を貯めない。文字のアニメーションでは、流れる要素のないまとまりの画像は使い回す
    #[test]
    fn flowing_text_is_not_hoarded() {
        use lemonteavideo_core::effects::{EffectKind, VideoEffect};
        use lemonteavideo_core::{TextPart, TextPartGradient};
        let mut c = comp(320, 180);
        let style = |shift: f64| {
            let gradient = Some(TextPartGradient { color: "#0000FF".into(), repeat: 2.0, speed: 0.5, shift, ..Default::default() });
            TextStyle { size: 60.0, parts: vec![TextPart { id: 1, color: "#FF0000".into(), gradient, ranges: vec![[0, 2]], ..Default::default() }], ..Default::default() }
        };
        let Ok((key, a)) = c.src.text_xy("ab cd", &style(0.1), [1.0, 1.0], None) else { return };
        let (_, b) = c.src.text_xy("ab cd", &style(0.4), [1.0, 1.0], None).unwrap();
        assert!(key.starts_with(LIVE_TEXT) && a.data != b.data && c.src.texts.is_empty());
        // 同じ時刻なら同じ画像（止めているときに描き直さない）
        assert!(Arc::ptr_eq(&b, &c.src.text_xy("ab cd", &style(0.4), [1.0, 1.0], None).unwrap().1));
        let mut anim = VideoEffect::new(EffectKind::TextAnimate, 1);
        anim.set("unit", 1.0);
        for shift in [0.1, 0.4, 0.7] {
            let mut l = layer(LayerContent::Text { text: "ab cd".into(), style: style(shift) }, 1.0, None);
            l.fx = vec![anim.clone()];
            c.render_rgba(&[TrackFrame { track_id: "t".into(), layers: vec![l], matte: None }], &mut Vec::new()).unwrap();
        }
        assert_eq!(c.src.texts.len(), 1, "流れない単語 (cd) の 1 枚だけ");
    }

    /// 要素の色・下線の付いた文字を、文字のアニメーションでまとまりごとに描いても、文字全体で描いた絵とほとんど同じ
    /// （範囲の番号がずれない・下線がまとまりの間や空白で途切れない・隣の縁取りが下線を切らない）
    #[test]
    fn unit_colors_and_underline_match_whole() {
        use lemonteavideo_core::effects::{EffectKind, VideoEffect};
        use lemonteavideo_core::{TextPart, TextPartGradient, TextUnderline};
        // "#始まり>#終わり" はグラデーション、"#始まり>>#終わり" はくり返して流れるグラデーション（途中の時刻）
        let part = |r: &[[usize; 2]], c: &str, underline: bool| {
            let (a, b) = c.split_once('>').map_or((c, None), |(a, b)| (a, Some(b)));
            let gradient = b.map(|b| match b.strip_prefix('>') {
                Some(b) => TextPartGradient { color: b.into(), angle: 20.0, repeat: 1.5, speed: 1.0, shift: 0.3 },
                None => TextPartGradient { color: b.into(), angle: 20.0, ..Default::default() },
            });
            TextPart { color: a.into(), gradient, ranges: r.to_vec(), underline, ..Default::default() }
        };
        let (w, h) = (480usize, 270usize);
        let shot = |style: &TextStyle, fx: Vec<VideoEffect>| {
            let mut c = comp(w as u32, h as u32);
            let mut l = layer(LayerContent::Text { text: "Ab gj\n歌 詞xy".into(), style: style.clone() }, 1.0, None);
            l.fx = fx;
            let f = vec![TrackFrame { track_id: "t".into(), layers: vec![l], matte: None }];
            let mut out = Vec::new();
            c.render_rgba(&f, &mut out).map(|_| out)
        };
        let mut border = VideoEffect::new(EffectKind::TextBorder, 2);
        border.set("border", 6.0);
        border.set("color", lemonteavideo_core::keyframe::pack_rgba([0, 0, 255, 255]));
        let line_grad = "#00FF00>#FF4000";
        let line_flow = "#00FF00>>#FF4000";
        for (outline, color, vertical, fx) in [
            (0.0, "", false, vec![]),
            (6.0, "", false, vec![]),
            (6.0, "#00FF00", false, vec![]),
            (5.0, "#00FF00", false, vec![border.clone()]),
            (6.0, "", true, vec![]),
            (0.0, line_grad, false, vec![]),
            (5.0, line_grad, false, vec![border]),
            (6.0, line_grad, true, vec![]),
            (0.0, line_flow, false, vec![]),
            (5.0, line_flow, true, vec![]),
        ] {
            let second = if color == line_grad { "#FFFF00>#FF00FF" } else if color == line_flow { "#FFFF00>>#FF00FF" } else { "#FFFF00" };
            let style = TextStyle {
                size: if vertical { 44.0 } else { 70.0 },
                outline_width: outline,
                vertical,
                parts: [part(&[[1, 4]], "#FF0000", false), part(&[[6, 9]], second, false)].into_iter().chain((!color.is_empty()).then(|| part(&[], color, true))).collect(),
                underline: Some(TextUnderline { width: 8.0, gap: 6.0 }),
                ..Default::default()
            };
            let Ok(whole) = shot(&style, fx.clone()) else { return };
            // まとまりごとに描くと字の置き方が 1 画素より小さくずれるので、文字全体の絵の隣までの画素の値の範囲に入らない画素だけを数える
            let differ = |o: &[u8]| {
                let px = |x: usize, y: usize, k: usize| whole[(y * w + x) * 4 + k];
                (1..h - 1).flat_map(|y| (1..w - 1).map(move |x| (x, y))).filter(|&(x, y)| (0..4).any(|k| {
                    let near = (0..9).map(|i| px(x + i % 3 - 1, y + i / 3 - 1, k));
                    let (lo, hi) = near.fold((255, 0), |m: (u8, u8), v| (m.0.min(v), m.1.max(v)));
                    let v = o[(y * w + x) * 4 + k];
                    v < lo.saturating_sub(40) || v > hi.saturating_add(40)
                })).count()
            };
            for unit in [0.0, 1.0, 2.0] {
                let mut anim = VideoEffect::new(EffectKind::TextAnimate, 1);
                anim.set("unit", unit);
                let mut list = vec![anim];
                list.extend(fx.clone());
                let name = format!("縁取り {outline} 下線 {color:?} 縦書き {vertical} まとまり {unit}");
                let units = shot(&style, list).unwrap();
                let d = differ(&units);
                eprintln!("{name}: 違う画素 {d}");
                assert!(d <= 40, "{name}: 違う画素 {d}");
                // 下線の真ん中の行（縦書きは列）: 2 行それぞれ、頭から終わりまで途切れず、縁取りの色も混ざらない
                let at = |o: &[u8], along: usize, across: usize| {
                    let i = if vertical { along * w + across } else { across * w + along } * 4;
                    [o[i], o[i + 1], o[i + 2], o[i + 3]]
                };
                let (long, short) = if vertical { (h, w) } else { (w, h) };
                let filled = |o: &[u8], y: usize| (0..long).filter(|&x| at(o, x, y)[3] == 255 && at(o, x, y)[..2].iter().any(|v| *v > 100)).collect::<Vec<_>>();
                for part in [0..short / 2, short / 2..short] {
                    let most = part.clone().map(|y| filled(&whole, y).len()).max().unwrap();
                    let rows: Vec<usize> = part.filter(|&y| filled(&whole, y).len() == most).collect();
                    let y = rows[rows.len() / 2];
                    let (want, got) = (filled(&whole, y), filled(&units, y));
                    assert!(want.len() > 60 && want.len().abs_diff(got.len()) <= 2, "{name}: {y} 行目の下線の長さ {} / {}", got.len(), want.len());
                    assert_eq!(got.len(), got[got.len() - 1] - got[0] + 1, "{name}: {y} 行目の下線が途切れる");
                    let moved = want.iter().filter(|&&x| at(&whole, x, y).iter().zip(at(&units, x, y)).any(|(a, b)| a.abs_diff(b) > 40)).count();
                    assert!(moved <= 8, "{name}: {y} 行目の下線の色が違う画素 {moved}");
                }
            }
        }
    }

    #[test]
    fn text_and_transform() {
        let mut c = comp(320, 180);
        let style = TextStyle { size: 40.0, outline_width: 0.0, y: 40.0, ..Default::default() };
        let f = vec![TrackFrame { track_id: "t".into(), layers: vec![layer(LayerContent::Text { text: "■".into(), style }, 1.0, None)], matte: None }];
        let mut out = Vec::new();
        c.render_rgba(&f, &mut out).unwrap();
        let px = |out: &Vec<u8>, x: usize, y: usize| out[(y * 320 + x) * 4];
        // 文字は中心から 40px 下（y=130 付近）に白く描かれ、上の方は黒のまま
        assert!(px(&out, 160, 128) > 200, "{}", px(&out, 160, 128));
        assert_eq!(px(&out, 160, 40), 0);
        // 拡大・移動・不透明度
        let tr = Transform { x: -100.0, y: 0.0, scale: 0.5, rotation_deg: 0.0, opacity: 0.5, aspect_x: 1.0, aspect_y: 1.0 };
        let style = TextStyle { size: 40.0, outline_width: 0.0, ..Default::default() };
        let f = vec![TrackFrame { track_id: "t".into(), layers: vec![layer(LayerContent::Text { text: "■".into(), style }, 1.0, Some(tr))], matte: None }];
        c.render_rgba(&f, &mut out).unwrap();
        let v = px(&out, 60, 90);
        assert!((100..=140).contains(&v), "{v}");
        assert_eq!(px(&out, 160, 90), 0);
        // シーケンスが 4 倍の解像度（1280 幅）でも、位置と大きさは縮めて同じ所に描かれる
        let mut c4 = Compositor::new(320, 180, 1280, false, Box::new(|_| None));
        let style = TextStyle { size: 160.0, outline_width: 0.0, y: 160.0, ..Default::default() };
        let f = vec![TrackFrame { track_id: "t".into(), layers: vec![layer(LayerContent::Text { text: "■".into(), style }, 1.0, None)], matte: None }];
        c4.render_rgba(&f, &mut out).unwrap();
        assert!(px(&out, 160, 128) > 200, "{}", px(&out, 160, 128));
        assert_eq!(px(&out, 160, 40), 0);
    }

    /// 文字を曲面に沿って曲げる (文字のパスの bend): 正面の文字は曲げない描き方とほぼ同じ。円柱の横の方の文字は形が変わる
    #[test]
    fn bend_matches_flat_in_front_and_curves_at_side() {
        use lemonteavideo_core::effects::{EffectKind, VideoEffect};
        let render = |radius: f64, angle: f64, bend: f64| {
            let mut c = comp(320, 180);
            let style = TextStyle { size: 90.0, outline_width: 0.0, ..Default::default() };
            let mut l = layer(LayerContent::Text { text: "H".into(), style }, 1.0, None);
            let mut p = VideoEffect::new(EffectKind::TextPath, 1);
            for (k, v) in [("path", 1.0), ("radius", radius), ("angle", angle), ("distance", 100_000.0), ("back_dim", 0.0), ("bend", bend)] {
                p.set(k, v);
            }
            l.fx = vec![p];
            let f = vec![TrackFrame { track_id: "t".into(), layers: vec![l], matte: None }];
            let mut out = Vec::new();
            c.render_rgba(&f, &mut out).unwrap();
            out
        };
        let diff = |a: &[u8], b: &[u8]| {
            let d: Vec<i32> = a.iter().zip(b).map(|(x, y)| (*x as i32 - *y as i32).abs()).collect();
            (*d.iter().max().unwrap(), d.iter().map(|v| *v as f64).sum::<f64>() / d.len() as f64)
        };
        // 正面 (半径が大きく、文字の幅ではほとんど曲がらない): 帯に分けても同じ絵
        let (front_flat, front_bend) = (render(3000.0, 0.0, 0.0), render(3000.0, 0.0, 1.0));
        assert!(front_flat.iter().any(|v| *v > 200), "文字が描かれていない");
        let (max, mean) = diff(&front_flat, &front_bend);
        eprintln!("正面: max {max} mean {mean:.4}");
        assert!(mean < 0.05 && max <= 24, "正面: max {max} mean {mean}");
        // 小さな円柱の横の方: 文字の左右で縮み方が違う
        let (side_flat, side_bend) = (render(60.0, 55.0, 0.0), render(60.0, 55.0, 1.0));
        let (max, mean) = diff(&side_flat, &side_bend);
        eprintln!("横: max {max} mean {mean:.4}");
        // 既定のフォントの太さで変わる (游ゴシックの太字と、Noto Sans CJK の標準)
        assert!(mean > if cfg!(windows) { 1.0 } else { 0.7 }, "横の文字が曲がっていない: max {max} mean {mean}");
    }

    #[track_caller]
    fn testmedia(name: &str) -> Option<PathBuf> {
        lemonteavideo_core::testsupport::testmedia(name).filter(|p| p.is_file())
    }

    fn media_frames(id: &str, time: f64, plugins: Vec<crate::timeline::PluginFx>) -> Vec<TrackFrame> {
        let mut l = layer(LayerContent::Media { media_id: id.into(), time, still: false, native: 1.0 }, 1.0, None);
        l.plugins = plugins;
        vec![TrackFrame { track_id: "t".into(), layers: vec![l], matte: None }]
    }

    /// A85: HDR を理解しないプラグインには、PQ / HLG / BT.2020 のタイムラインでも SDR の BT.709 に直して渡す。
    /// SDR の白 (203 nits) は 1、白までの値は戻すと元の値。白い画像を反転すると黒になって戻る (SDR のタイムラインと同じ働き)
    #[test]
    fn plugin_gets_sdr_on_hdr_timelines() {
        use crate::hdr::Target;
        use lemonteavideo_core::ColorSpace;
        for cs in [ColorSpace::Bt2020Pq, ColorSpace::Bt2020Hlg, ColorSpace::Bt2020] {
            let t = Target::of(cs);
            let w = t.white_signal() as f64;
            let s = t.to_plugin_sdr([w; 3]);
            assert!(s.iter().all(|v| (v - 1.0).abs() < 2e-3), "{cs:?} 白 → {s:?}");
            for x in [0.05, 0.2, 0.4, w * 0.9] {
                // BT.709 の色域の中の色 (外の色は BT.709 に直すときに切れる)
                let c = [x, x * 0.95, x * 0.9];
                let back = t.from_plugin_sdr(t.to_plugin_sdr(c));
                assert!(back.iter().zip(c).all(|(a, b)| (a - b).abs() < 2e-4), "{cs:?} {c:?} → {back:?}");
            }
            // 16 ビットの画像で反転のプラグインを通したのと同じこと: 白 → SDR の 1 → 反転して 0 → 黒
            let wv = (w * 65535.0).round() as u16;
            let mut img = lemonteavideo_plugin::Image::rgba16(1, 1, vec![wv, wv, wv, 65535]);
            plugin_color_convert(&mut img, t, true);
            let lemonteavideo_plugin::Pixels::Rgba16(d) = &mut img.pixels else { unreachable!() };
            assert!(d[..3].iter().all(|v| *v >= 65400), "{d:?}");
            d[..3].iter_mut().for_each(|v| *v = 65535 - *v);
            plugin_color_convert(&mut img, t, false);
            let lemonteavideo_plugin::Pixels::Rgba16(d) = &img.pixels else { unreachable!() };
            assert!(d[..3].iter().all(|v| *v < 600) && d[3] == 65535, "{cs:?} 黒にならない: {d:?}");
        }
        // 色の情報 (HDR を理解するプラグインに渡すもの)
        let c = Target::of(ColorSpace::Bt2020Pq).plugin_color(1000.0);
        assert_eq!((c.primaries, c.transfer, c.peak_nits), (lemonteavideo_plugin::ltv_abi::LTV_PRIMARIES_BT2020, lemonteavideo_plugin::ltv_abi::LTV_TRANSFER_PQ, 1000.0));
        assert!((c.sdr_white - 0.5807).abs() < 1e-3);
        assert_eq!(Target::of(ColorSpace::Bt709).plugin_color(1000.0), lemonteavideo_plugin::ColorInfo::default());
    }

    /// 試験用の OpenFX の反転（プラグインの testkit）を、仮の場所 `path` に登録したエフェクト
    pub(crate) fn test_plugin(path: &str, key: &str) -> crate::timeline::PluginFx {
        let path = std::path::Path::new(path);
        unsafe {
            lemonteavideo_plugin::ofx::register_entry(
                path,
                std::mem::transmute::<unsafe extern "C" fn() -> std::ffi::c_int, unsafe extern "C" fn() -> std::ffi::c_int>(lemonteavideo_plugin_testkit::ofx_test::count),
                std::mem::transmute::<unsafe extern "C" fn(std::ffi::c_int) -> *mut lemonteavideo_plugin_testkit::ofx_abi::OfxPlugin, unsafe extern "C" fn(std::ffi::c_int) -> *mut lemonteavideo_plugin::ofx_abi::OfxPlugin>(lemonteavideo_plugin_testkit::ofx_test::get),
            )
            .unwrap();
        }
        lemonteavideo_plugin::registry::register(lemonteavideo_plugin::ofx::inspect(path).unwrap());
        let mut e = lemonteavideo_core::PluginEffect::new("ofx:jp.lemonkaju.test.invert", "Test Invert");
        e.params.insert("amount".into(), 1.0);
        crate::timeline::PluginFx { key: key.into(), effect: e, local: 0.5, fps: 30.0, seq: (64, 36) }
    }

    /// 帯に分けた合成の 1 フレームの途中で素材の処理が変わっても（プレビュー中のクロップなど）、捨てたカーソルを使わずに開き直す
    #[test]
    fn changed_source_in_the_middle_of_a_frame() {
        let Some(v) = testmedia("Proxies/cam1_Proxy.mov") else { return };
        let mut s = Sources::new(false, Box::new(move |id: &str| (id == "v").then(|| v.clone())), false);
        s.banded = true;
        s.begin_frame();
        let first = s.video("v", 0.5, 64, 36, 64, 36).unwrap().2.unwrap().data.clone();
        // ほかのスレッドが処理を変えたときと同じ状態
        s.fx_gen = s.fx_gen.wrapping_sub(1);
        let again = s.video("v", 0.5, 64, 36, 64, 36).unwrap().2.unwrap().data.clone();
        assert!(first == again, "開き直した絵が違う");
    }

    /// 同じ動画の離れた 2 か所をつないだクロスディゾルブ: カーソルは 2 つで、シークもそれぞれ 1 回ずつだけ（終わったあとは、続きを読んでいるほうを
    /// 使う）。使わなくなったほうは閉じる。絵は、1 か所ずつ読んだものと同じ
    #[test]
    fn dissolve_in_one_video_seeks_once_each() {
        let Some(v) = testmedia("Proxies/cam1_Proxy.mov") else { return };
        // 素材の処理の一覧は、始めたときのもので固定する（同じプログラムのほかの試験が変えると、読み手を開き直してしまう）
        let open = || Compositor::new(64, 36, 64, false, Box::new({ let v = v.clone(); move |id: &str| (id == "v").then(|| v.clone()) })).with_fixed_sources(&lemonteavideo_core::Project::new("t", Default::default()));
        let shot = |c: &mut Compositor, f: &[TrackFrame]| { let mut o = Vec::new(); c.render_rgba(f, &mut o).unwrap(); o };
        let part = |time: f64, weight: f32| layer(LayerContent::Media { media_id: "v".into(), time, still: false, native: 1.0 }, weight, None);
        let mut c = open();
        let mut seeks = 0;
        for n in 0..190u32 {
            let t = 0.5 + n as f64 / 30.0;
            let w = (n as f32 - 15.0) / 30.0;
            let layers = if w <= 0.0 { vec![part(t, 1.0)] } else if w >= 1.0 { vec![part(t + 5.0, 1.0)] } else { vec![part(t, 1.0 - w), part(t + 5.0, w)] };
            let got = shot(&mut c, &[TrackFrame { track_id: "t".into(), layers, matte: None }]);
            let pool = &c.src.rgba["v"];
            assert!(pool.cursors.len() <= 2);
            seeks = seeks.max(pool.cursors.iter().map(|c| c.seeks).sum());
            if n == 60 {
                assert!(got == shot(&mut open(), &media_frames("v", t + 5.0, Vec::new())), "切り替わったあとの絵が違う");
            }
        }
        assert_eq!(seeks, 2, "切り替わりのあとに読み直している");
        assert_eq!(c.src.rgba["v"].cursors.len(), 1, "使わなくなったほうが開いたまま");
    }

    /// しばらく使わない素材のカーソルは休ませ（先読みを止める）、もっと使わなければ閉じる（A48）
    #[test]
    fn idle_cursors_rest_then_close() {
        let Some(v) = testmedia("Proxies/cam1_Proxy.mov") else { return };
        let mut c = Compositor::new(64, 36, 64, false, Box::new(move |id: &str| (id == "v").then(|| v.clone()))).with_fixed_sources(&lemonteavideo_core::Project::new("t", Default::default()));
        let mut out = Vec::new();
        c.render_rgba(&media_frames("v", 0.5, Vec::new()), &mut out).unwrap();
        let first = out.clone();
        assert!(c.src.rgba.contains_key("v"));
        for _ in 0..=CURSOR_REST_AFTER {
            c.render_rgba(&[], &mut out).unwrap();
        }
        assert!(c.src.rgba["v"].cursors.iter().all(|k| k.resting() || std::env::var("LEMONTEAVIDEO_CURSOR_AHEAD").is_ok()));
        for _ in 0..CURSOR_DROP_AFTER {
            c.render_rgba(&[], &mut out).unwrap();
        }
        assert!(!c.src.rgba.contains_key("v"), "使っていない素材のカーソルが残っている");
        // また使えば開き直して同じ絵
        c.render_rgba(&media_frames("v", 0.5, Vec::new()), &mut out).unwrap();
        assert_eq!(out, first);
    }

    /// 使わなくなったクリップのプラグインのエフェクトの実体は捨てる（A9）。素材を読むカーソルも同じく閉じる
    #[test]
    fn unused_plugin_instances_are_dropped() {
        let Some(v) = testmedia("Proxies/cam1_Proxy.mov") else { return };
        let fx = test_plugin("C:/virtual/render-sweep.ofx", "c1#v0");
        let mut c = Compositor::new(64, 36, 64, false, Box::new(move |id: &str| (id == "v").then(|| v.clone()))).with_fixed_sources(&lemonteavideo_core::Project::new("t", Default::default()));
        let mut out = Vec::new();
        c.render_rgba(&media_frames("v", 0.5, vec![fx.clone()]), &mut out).unwrap();
        assert_eq!(c.src.fx_inst.len(), 1);
        assert!(c.src.fx_cursors.contains_key("v"));
        // 分割などで別の ID になったクリップ: 前のクリップの実体はしばらくして捨てる
        let fx2 = crate::timeline::PluginFx { key: "c2#v0".into(), ..fx };
        for _ in 0..=FX_DROP_AFTER {
            c.render_rgba(&media_frames("v", 0.5, vec![fx2.clone()]), &mut out).unwrap();
        }
        assert_eq!(c.src.fx_inst.keys().collect::<Vec<_>>(), vec!["c2#v0"]);
        for _ in 0..=CURSOR_DROP_AFTER {
            c.render_rgba(&[], &mut out).unwrap();
        }
        assert!(c.src.fx_inst.is_empty(), "使っていない実体が残っている");
        assert!(c.src.fx_cursors.is_empty());
    }

    /// プラグインの経路も、同じフレームで同じ素材の別の時刻には別のカーソルを使う（通常の経路の CursorPool と同じ。A97）
    #[test]
    fn plugin_path_uses_cursor_pool() {
        let Some(v) = testmedia("Proxies/cam1_Proxy.mov") else { return };
        let fx = test_plugin("C:/virtual/render-pool.ofx", "c1#v0");
        let mut c = Compositor::new(64, 36, 64, false, Box::new(move |id: &str| (id == "v").then(|| v.clone()))).with_fixed_sources(&lemonteavideo_core::Project::new("t", Default::default()));
        let mut out = Vec::new();
        // 分割した同じ素材の 2 つのクリップのあいだのトランジション: 同じフレームで 0.5 秒と 3.0 秒
        let two = |a: f64, b: f64| {
            let mut f = media_frames("v", a, vec![fx.clone()]);
            let mut l2 = f[0].layers[0].clone();
            l2.content = LayerContent::Media { media_id: "v".into(), time: b, still: false, native: 1.0 };
            l2.plugins = vec![crate::timeline::PluginFx { key: "c2#v0".into(), ..fx.clone() }];
            f[0].layers.push(l2);
            f
        };
        c.render_rgba(&two(0.5, 3.0), &mut out).unwrap();
        assert_eq!(c.src.fx_cursors["v"].cursors.len(), 2, "1 つのカーソルを前後に行き来させている");
        c.render_rgba(&two(0.55, 3.05), &mut out).unwrap();
        assert_eq!(c.src.fx_cursors["v"].cursors.len(), 2);
    }

    /// .ts を開き直す合図（再生の開始）は、プラグインのエフェクトを付けたクリップのデコーダーにも届く（A55 / A67）
    #[test]
    fn fragile_reset_reaches_plugin_cursors() {
        let ff = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deps/ffmpeg/bin").join(lemonteavideo_media::ffmpeg_exe::EXE);
        if !ff.is_file() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("ltv_render_fragile_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let ts = dir.join("a.ts");
        let ok = std::process::Command::new(&ff).args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i", "testsrc2=size=64x36:rate=25:duration=1", "-c:v", "mpeg2video"]).arg(&ts).status().unwrap().success();
        assert!(ok);
        let fx = test_plugin("C:/virtual/render-fragile.ofx", "c#v0");
        let t2 = ts.clone();
        let mut c = Compositor::new(64, 36, 64, false, Box::new(move |id: &str| (id == "v").then(|| t2.clone()))).with_fixed_sources(&lemonteavideo_core::Project::new("t", Default::default()));
        let mut out = Vec::new();
        c.render_rgba(&media_frames("v", 0.5, vec![fx]), &mut out).unwrap();
        assert!(c.src.fx_cursors.contains_key("v"));
        lemonteavideo_media::fragile::reset();
        c.render_rgba(&[], &mut out).unwrap();
        assert!(!c.src.fx_cursors.contains_key("v"), "プラグインの付いたクリップの .ts のデコーダーが開き直されない");
        drop(c);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 書き出し（`with_fixed_sources`）は、画面・プレビューが全体の素材の処理の登録を書き換えても読み直さない（A47 / A58）。
    /// 固定しない合成（プレビュー）は読み直す
    #[test]
    fn fixed_sources_ignore_global_changes() {
        let Some(v) = testmedia("Proxies/cam1_Proxy.mov") else { return };
        let v2 = v.clone();
        let p = lemonteavideo_core::Project::new("t", Default::default());
        let mut fixed = Compositor::new(64, 36, 64, false, Box::new(move |id: &str| (id == "v").then(|| v.clone()))).with_fixed_sources(&p);
        let mut live = Compositor::new(64, 36, 64, false, Box::new(move |id: &str| (id == "v").then(|| v2.clone())));
        let mut out = Vec::new();
        fixed.render_rgba(&media_frames("v", 0.5, Vec::new()), &mut out).unwrap();
        live.render_rgba(&media_frames("v", 0.5, Vec::new()), &mut out).unwrap();
        // 画面が別のプロジェクトの処理を登録する
        let mut other = lemonteavideo_core::Project::new("o", Default::default());
        other.media.push(lemonteavideo_core::Media {
            id: "m".into(),
            path: format!("C:/virtual/fixed_sources_{}.ts", std::process::id()),
            relative_path: None,
            home_path: None,
            fingerprint: None,
            info: None,
            proxy: None,
            folder: None,
            fx: Some(lemonteavideo_core::SourceFx { deinterlace: lemonteavideo_core::Deinterlace::Bob, ..Default::default() }),
            vr: None, extra: Default::default(),
        });
        let g = lemonteavideo_media::source_fx::generation();
        lemonteavideo_media::source_fx::sync_project(&other);
        assert!(lemonteavideo_media::source_fx::generation() > g);
        fixed.render_rgba(&[], &mut out).unwrap();
        live.render_rgba(&[], &mut out).unwrap();
        assert!(fixed.src.rgba.contains_key("v"), "書き出しのデコーダーが、画面の登録の変更で開き直された");
        assert_eq!(fixed.src.epoch, 0);
        assert!(!live.src.rgba.contains_key("v"));
        assert_eq!(live.src.epoch, 1);
        lemonteavideo_media::source_fx::sync_project(&lemonteavideo_core::Project::new("t", Default::default()));
    }

    /// 外部プラグインには、渡す画像の素材の元の解像度に対する倍率を伝える（OFX は RenderScale、プロジェクトの大きさは素材の
    /// 元の解像度。A52 / A56）: プレビューのように縮めて渡すときは 1 より小さく、元の大きさなら 1
    #[test]
    fn plugins_get_render_scale() {
        let Some(v) = testmedia("Proxies/cam1_Proxy.mov") else { return };
        let fx = test_plugin("C:/virtual/render-scale.ofx", "c#v0");
        let mut out = Vec::new();
        let mut src_w = 0;
        for w in [320u32, 640] {
            let v = v.clone();
            let mut c = Compositor::new(w, w * 9 / 16, 1920, false, Box::new(move |id: &str| (id == "v").then(|| v.clone()))).with_fixed_sources(&lemonteavideo_core::Project::new("t", Default::default()));
            c.render_rgba(&media_frames("v", 0.5, vec![fx.clone()]), &mut out).unwrap();
            src_w = c.src.src_size("v").0;
        }
        assert_eq!(src_w, 640);
        let got = lemonteavideo_plugin_testkit::ofx_test::RENDERS.lock().unwrap().clone();
        for (img_w, scale) in [(320, 0.5), (640, 1.0)] {
            assert!(got.iter().any(|&(s, pw, iw)| iw == img_w && (s - scale).abs() < 1e-9 && (pw - src_w as f64).abs() < 1e-6), "画像の幅 {img_w} の倍率 {scale} が伝わっていない: {got:?}");
        }
    }

    /// 書き出し: タイムラインと縦横比の違う出力でも、文字・位置の倍率と素材を収める枠がそろう（A57）
    #[test]
    fn seq_box_keeps_relation() {
        // 縦長 (9:16) のタイムラインを横長の 640x360 に
        let c = Compositor::new(640, 360, 360, false, Box::new(|_| None)).with_seq_box(640);
        assert!((c.unit - 0.5625).abs() < 1e-9, "{}", c.unit);
        assert!((c.fit.0 - 202.5).abs() < 1e-9 && (c.fit.1 - 360.0).abs() < 1e-9, "{:?}", c.fit);
        // 同じ縦横比なら今までどおり
        let c = Compositor::new(640, 360, 1920, false, Box::new(|_| None)).with_seq_box(1080);
        assert!((c.unit - 1.0 / 3.0).abs() < 1e-9 && (c.fit.0 - 640.0).abs() < 1e-9 && (c.fit.1 - 360.0).abs() < 1e-9);
        // 書き出しの大きさの呼び名は、タイムラインの縦横比に合わせる
        use crate::presets::fit_to_timeline;
        assert_eq!(fit_to_timeline((1280, 720), (1080, 1920)), (720, 1280));
        assert_eq!(fit_to_timeline((1920, 1080), (1440, 1080)), (1440, 1080));
        assert_eq!(fit_to_timeline((1920, 1080), (3840, 1608)), (1920, 804));
        assert_eq!(fit_to_timeline((3840, 2160), (1920, 1080)), (3840, 2160));
        assert_eq!(fit_to_timeline((1280, 720), (1080, 1080)), (720, 720));
    }
    /// 表示比率で縦に大きく縮めても、細かい横縞がモアレにならず平均の明るさになる（向きごとの多タップの平均）。
    /// 比率のないレイヤーは今までどおり（バイリニア）。比率 0 は描かない
    #[test]
    fn aspect_squash_averages_stripes() {
        let (w, h) = (200, 100);
        // 2 画素おきの白黒の横縞（400x400）
        let (iw, ih) = (400u32, 400u32);
        let mut img = vec![0f32; (iw * ih * 4) as usize];
        for y in 0..ih {
            let v = if (y / 2) % 2 == 0 { 1.0 } else { 0.0 };
            for x in 0..iw {
                let i = ((y * iw + x) * 4) as usize;
                img[i..i + 4].copy_from_slice(&[v, v, v, 1.0]);
            }
        }
        let tf = |ay: f64| Transform { x: 0.0, y: 0.0, scale: 0.4, rotation_deg: 0.0, opacity: 1.0, aspect_x: 1.0, aspect_y: ay };
        let run = |t: &Transform| {
            let mut dst = vec![0f32; (w * h * 4) as usize];
            draw_image(&mut dst, w, h, &F32(&img), iw, ih, placement(Some(t), 1.0, 0.0, 0.0, 1.0, w, h), 1.0, Blend::Over, None);
            dst
        };
        // 縦 5%: 400 画素の縞が 8 画素に入る（出力の 1 画素に 50 画素）
        let d = run(&tf(0.05));
        let (cx, cy) = (w / 2, h / 2);
        let col: Vec<f32> = (cy - 3..cy + 3).map(|y| d[((y * w + cx) * 4) as usize]).collect();
        for v in &col {
            assert!((v - 0.5).abs() < 0.08, "平均の明るさにならない {col:?}");
        }
        assert_eq!(placement(Some(&tf(1.0)), 1.0, 0.0, 0.0, 1.0, w, h).taps(), (1, 1, 0.0, 0.0));
        let (nu, nv, _, fv) = placement(Some(&tf(0.05)), 1.0, 0.0, 0.0, 1.0, w, h).taps();
        assert_eq!((nu, nv), (3, 50));
        assert!((fv - 50.0).abs() < 1e-9);
        let z = run(&tf(0.0));
        assert!(z.iter().all(|v| *v == 0.0));
    }

    /// 表示比率の文字は、比率の形で文字（グリフ）を描く: 縦 10% の画像の高さは文字の高さの 1 割ほどで、
    /// 縁は滑らか（中間の濃さの画素がある。引き伸ばしたぼやけではなく、輪郭から描いた形）
    #[test]
    fn aspect_text_draws_glyphs() {
        let mut r = crate::text::TextRenderer::default();
        let st = lemonteavideo_core::TextStyle { size: 200.0, outline_width: 0.0, ..Default::default() };
        let full = r.render("Heaven", &st).unwrap();
        let flat = r.render_xy("Heaven", &st, [1.5, 0.1]).unwrap();
        let wide = r.render_xy("Heaven", &st, [1.5, 1.0]).unwrap();
        let pad = 4.0; // 上下左右の余白（縁取りなし: 2 画素ずつ）
        assert!(((flat.h as f64 - pad) - (full.h as f64 - pad) * 0.1).abs() <= 2.0, "{} / {}", flat.h, full.h);
        assert!(((wide.w as f64 - pad) - (full.w as f64 - pad) * 1.5).abs() <= 2.0, "{} / {}", wide.w, full.w);
        assert!(flat.data.chunks(4).any(|p| p[3] > 20 && p[3] < 235), "縁が滑らかでない");
        assert!(flat.data.chunks(4).any(|p| p[3] == 255), "塗りの画素がない");
    }
    /// 縦の中心「見た目」: 数字だけの文字が、描かれた字の上端〜下端の真ん中で画面の中心に来る（行の高さの真ん中では上にずれる）。
    /// 回転・表示比率を掛けても見た目の中心は位置のまま。大きさのアニメーション（1 フレームずつの大きさ）でも上下に揺れない
    #[test]
    fn text_ink_center() {
        use lemonteavideo_core::TextVCenter;
        // 行の高さの真ん中と、数字の見た目の真ん中がずれているフォントで確かめる（Windows の既定のフォントは、どれもずれている）
        if !cfg!(windows) && !crate::text::font_available("yumin.ttf") {
            return lemonteavideo_core::testsupport::skip_optional("游明朝 (yumin.ttf)");
        }
        let (w, h) = (400u32, 300u32);
        let mut c = comp(w, h);
        // 白い画素の範囲の中心 (x, y)
        let ink = |c: &mut Compositor, style: TextStyle, tf: Option<Transform>| {
            let f = vec![TrackFrame { track_id: "t".into(), layers: vec![layer(LayerContent::Text { text: "8".into(), style }, 1.0, tf)], matte: None }];
            let mut out = Vec::new();
            c.render_rgba(&f, &mut out).unwrap();
            let (mut x0, mut y0, mut x1, mut y1) = (u32::MAX, u32::MAX, 0, 0);
            for y in 0..h {
                for x in 0..w {
                    if out[((y * w + x) * 4) as usize] > 127 {
                        (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
                    }
                }
            }
            ((x0 + x1) as f64 / 2.0, (y0 + y1) as f64 / 2.0)
        };
        let st = |size: f64, v: TextVCenter| TextStyle { size, outline_width: 0.0, font: "yumin.ttf".into(), v_center: v, ..Default::default() };
        let (cx, cy) = (w as f64 / 2.0 - 0.5, h as f64 / 2.0 - 0.5);
        let (_, ly) = ink(&mut c, st(160.0, TextVCenter::Line), None);
        assert!(cy - ly > 4.0, "行の高さの真ん中なら数字は上にずれる ({ly})");
        let (ix, iy) = ink(&mut c, st(160.0, TextVCenter::Ink), None);
        assert!((iy - cy).abs() <= 1.0 && (ix - cx).abs() <= 2.0, "見た目の中心 ({ix}, {iy})");
        // 回転 90 度 + 表示比率: 見た目の中心は位置のまま
        let tf = Transform { x: 0.0, y: 0.0, scale: 1.0, rotation_deg: 90.0, opacity: 1.0, aspect_x: 1.4, aspect_y: 0.6 };
        let (ix, iy) = ink(&mut c, st(160.0, TextVCenter::Ink), Some(tf));
        assert!((iy - cy).abs() <= 2.0 && (ix - cx).abs() <= 1.5, "回転と表示比率 ({ix}, {iy})");
        // 大きさを 1 フレームずつ変えても、見た目の中心は揺れない
        for size in (100..=170).step_by(7) {
            let (_, iy) = ink(&mut c, st(size as f64, TextVCenter::Ink), None);
            assert!((iy - cy).abs() <= 1.0, "大きさ {size} で {iy}");
        }
        // 文字のアニメーションの途中でも、ずれは文章全体で決まる（入って来る途中の字の形によらない）
        let mut r = crate::text::TextRenderer::default();
        let s = st(160.0, TextVCenter::Ink);
        assert_eq!(r.ink_offset_xy("88", &s, [1.0, 1.0]).unwrap(), r.ink_offset_xy("88", &s, [1.0, 1.0]).unwrap());
        assert_eq!(r.ink_offset_xy(" ", &s, [1.0, 1.0]).unwrap(), 0.0);
    }
}
