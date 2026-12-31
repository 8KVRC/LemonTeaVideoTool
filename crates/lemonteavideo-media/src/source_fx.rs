//! 素材の映像の処理（`lemonteavideo_core::SourceFx`）をデコードに差し込む: インターレース解除・フィールドをずらす・クロップ・
//! 画素の縦横比、と外部プラグインのフィルタの土台（`SourcePlugin`）。
//!
//! - 処理は素材ごとの設定で、デコーダーはファイルの場所から引く（`sync_project` で登録。`VideoDecoder` は開くときに `lookup`）。
//!   プレビュー・再生・書き出し・サムネイル・解析のどれも、同じ経路で処理した映像を読む。プロキシは処理を焼き込んで作る
//!   （`proxy`。処理した後の大きさ・フレームレート）ので、プロキシの場所には登録しない
//! - 解除・クロップ・プラグインは FFmpeg のフィルタ（libavfilter）の文字列にして（`lavfi_chain`）、デコードしたフレームに掛ける
//!   （`FilterPipe`。プロキシ作成の ffmpeg.exe の -vf にも同じ文字列を使う）。画素の縦横比はフィルタにせず、出す大きさで反映する
//! - インターレースの調べ（`detect`）: ファイルの情報（フィールドの順）・デコードしたフレームの印・idet で少し調べる

use crate::{MediaError, Result, init};
use ffmpeg_next as ff;
use lemonteavideo_core::source::{PluginFilter, StreamShape};
use lemonteavideo_core::{Deinterlace, FieldOrder, Project, Rational, Scan, SourceFx};
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, RwLock};
use std::sync::atomic::{AtomicU64, Ordering};

// ---------------------------------------------------------------------------
// 素材ごとの処理の登録
// ---------------------------------------------------------------------------

static REG: RwLock<Option<HashMap<String, SourceFx>>> = RwLock::new(None);
static GENERATION: AtomicU64 = AtomicU64::new(0);

fn key(path: &Path) -> String {
    let s = path.to_string_lossy().replace('/', "\\");
    if lemonteavideo_core::io::CASELESS { s.to_lowercase() } else { s }
}

/// プロジェクトの素材の処理の表（素材の場所 → 処理）。全体の登録（`sync_project`）と、書き出しが始めたときに写して持つ表
/// （`scoped`）の中身
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Table(HashMap<String, SourceFx>);

impl Table {
    /// プロジェクトの素材の処理の表。同じファイルを別の処理で 2 回読み込んだ素材は、後の方の処理になる
    pub fn of(p: &Project) -> Table {
        let mut map: HashMap<String, SourceFx> = p.media.iter().filter_map(|m| Some((key(Path::new(&m.path)), m.source_fx()?.clone()))).collect();
        // 映像トラックが何本もあるファイルの、素材の映像トラック以外の映像トラックの処理（`lookup_stream`）
        for m in &p.media {
            for v in m.video_tracks() {
                if let Some(fx) = m.other_video_stream(Some(v.stream_index)).and_then(|s| m.stream_fx(Some(s))) {
                    map.insert(stream_key(Path::new(&m.path), v.stream_index), fx);
                }
            }
        }
        Table(map)
    }
}

thread_local! {
    /// このスレッドで、全体の登録の代わりに引く表（`scoped`）
    static SCOPED: std::cell::RefCell<Option<Arc<Table>>> = const { std::cell::RefCell::new(None) };
}

/// `f` の間、このスレッドで開くデコーダー（`lookup`・`lookup_stream`）が、全体の登録の代わりに表 `t` を引くようにする（None なら全体の登録）。
/// 書き出しは始めたときのプロジェクトの表を使う: 全体の登録は画面・プレビューが編集中のプロジェクトで書き換えるので、
/// 書き出しの途中で処理が変わっていた。デコーダーは開いたときの処理を持ち続ける（先読みのスレッドでも引き直さない）
pub fn scoped<R>(t: Option<&Arc<Table>>, f: impl FnOnce() -> R) -> R {
    let Some(t) = t else { return f() };
    let prev = SCOPED.with(|s| s.replace(Some(t.clone())));
    struct Restore(Option<Arc<Table>>);
    impl Drop for Restore {
        fn drop(&mut self) {
            let p = self.0.take();
            SCOPED.with(|s| *s.borrow_mut() = p);
        }
    }
    let _r = Restore(prev);
    f()
}

/// 引く鍵の処理（このスレッドの表があればそれ、なければ全体の登録）
fn get(k: &str) -> Option<SourceFx> {
    if let Some(v) = SCOPED.with(|s| s.borrow().as_ref().map(|t| t.0.get(k).cloned())) {
        return v;
    }
    REG.read().unwrap().as_ref()?.get(k).cloned()
}

/// プロジェクトの素材の処理を登録し直す（素材の場所 → 処理）。変わったら true（`generation` が進む。開いているデコーダーは
/// 作り直す）。同じファイルを別の処理で 2 回読み込んだ素材は、後の方の処理になる
pub fn sync_project(p: &Project) -> bool {
    let Table(map) = Table::of(p);
    {
        let r = REG.read().unwrap();
        if r.as_ref().map(|m| m == &map).unwrap_or(map.is_empty()) {
            return false;
        }
    }
    *REG.write().unwrap() = Some(map);
    GENERATION.fetch_add(1, Ordering::AcqRel);
    true
}

/// ファイル `path` の処理を登録する（プロジェクトのない高速編集で、向きを直して見せるとき。None なら外す）
pub fn register(path: &Path, fx: Option<SourceFx>) {
    let mut r = REG.write().unwrap();
    let map = r.get_or_insert_with(HashMap::new);
    match fx.filter(|f| !f.is_identity()) {
        Some(f) => map.insert(key(path), f),
        None => map.remove(&key(path)),
    };
    drop(r);
    GENERATION.fetch_add(1, Ordering::AcqRel);
}

/// ファイルに登録した処理
pub fn lookup(path: &Path) -> Option<SourceFx> {
    get(&key(path))
}

fn stream_key(path: &Path, stream: u32) -> String {
    format!("{}#{stream}", key(path))
}

/// ファイルの映像トラック `stream` を読むときの処理。None なら `lookup`（素材の映像トラック）。
/// 素材の映像トラックと同じ番号なら `lookup`、別の映像トラックは登録したもの（タイムラインに一緒に置いたもの。
/// `Media::stream_fx`）、なければその映像トラックを処理せずに読む
pub fn lookup_stream(path: &Path, stream: Option<u32>) -> Option<SourceFx> {
    let main = lookup(path);
    let Some(s) = stream else { return main };
    if main.as_ref().is_some_and(|f| f.video_stream == Some(s)) {
        return main;
    }
    if let Some(fx) = get(&stream_key(path, s)) {
        return Some(fx);
    }
    Some(SourceFx { video_stream: Some(s), ..Default::default() })
}

/// 登録が変わった回数（デコーダーを持っているところが、変わったら作り直すため）
pub fn generation() -> u64 {
    GENERATION.load(Ordering::Acquire)
}

// ---------------------------------------------------------------------------
// 外部プラグインの土台
// ---------------------------------------------------------------------------

/// 素材の映像のフィルタのプラグイン（将来の外部プラグイン。今は登録の仕組みだけで、中身のプラグインはない）。
/// 設定は `PluginFilter { id, params, output }` として素材に保存する（`SourceFx::plugins`）
pub trait SourcePlugin: Send + Sync {
    /// 設定に保存する ID（「作者.名前」のように重ならないもの）
    fn id(&self) -> &str;
    /// 画面に出す名前
    fn label(&self) -> String;
    /// 入力の形（大きさ・フレームレート）から、出力の形（フレームレート・解像度が変わってよい）。設定したとき `PluginFilter::output` に書く
    fn output(&self, input: StreamShape, params: &Map<String, Value>) -> StreamShape;
    /// FFmpeg のフィルタ（libavfilter のグラフの文字列）で表せるなら、その文字列。表せない（外部のプロセスでフレームを
    /// 処理する）ものは None。外部のプロセスとフレームをやり取りする経路は、作るときに `FilterPipe` に足す
    fn lavfi(&self, input: StreamShape, params: &Map<String, Value>) -> Option<String>;
}

static PLUGINS: RwLock<Vec<Arc<dyn SourcePlugin>>> = RwLock::new(Vec::new());

/// プラグインを登録する（同じ ID は置き換える）
pub fn register_plugin(p: Arc<dyn SourcePlugin>) {
    let mut v = PLUGINS.write().unwrap();
    v.retain(|q| q.id() != p.id());
    v.push(p);
}

/// 登録したプラグイン
pub fn plugins() -> Vec<Arc<dyn SourcePlugin>> {
    PLUGINS.read().unwrap().clone()
}

pub fn plugin(id: &str) -> Option<Arc<dyn SourcePlugin>> {
    PLUGINS.read().unwrap().iter().find(|p| p.id() == id).cloned()
}

/// プラグインの設定を作る（出力の形も聞いて書く）
pub fn plugin_filter(p: &dyn SourcePlugin, input: StreamShape, params: Map<String, Value>) -> PluginFilter {
    PluginFilter { id: p.id().to_string(), output: Some(p.output(input, &params)), params }
}

// ---------------------------------------------------------------------------
// フィルタの文字列
// ---------------------------------------------------------------------------

/// 処理に使うフィールドの順（設定 → ファイルの情報 → トップファースト）
pub fn field_order(fx: &SourceFx, file: Option<Scan>) -> FieldOrder {
    fx.field_order.or(match file {
        Some(Scan::Interlaced(o)) => o,
        _ => None,
    })
    .unwrap_or(FieldOrder::Tff)
}

/// 解除・クロップ・プラグインの FFmpeg のフィルタの文字列（要らなければ None）。画素の縦横比と、絵の向き（`SourceFx::turn`。`turn`）は含めない
pub fn lavfi_chain(fx: &SourceFx, src: StreamShape, file: Option<Scan>) -> Option<String> {
    let o = field_order(fx, file);
    let (tb, other) = match o {
        FieldOrder::Tff => ("tff", "bottom"),
        FieldOrder::Bff => ("bff", "top"),
    };
    let parity = if o == FieldOrder::Tff { "tff" } else { "bff" };
    let mut parts: Vec<String> = Vec::new();
    match fx.deinterlace {
        Deinterlace::Off => {}
        // 動き適応で 1 フィールドを 1 フレームに
        Deinterlace::Quality => parts.push(format!("bwdif=mode=send_field:parity={parity}:deint=all")),
        // 各フィールドをそのまま 1 フレームに（縦が半分）
        Deinterlace::Bob => parts.push(format!("setfield={tb},separatefields")),
        // フィールドを合わせ直し、5 コマに 1 コマ間引き、残った縞は補う（間引きを補う前にする: 後にすると時刻が詰まる）
        Deinterlace::Ivtc => parts.push(format!("fieldmatch=order={tb}:combmatch=full,decimate,bwdif=deint=interlaced")),
        // フィールドに分けて最初の 1 つを捨て、2 つずつ組み直す（前のフレームの後のフィールドと、次のフレームの先のフィールド）
        Deinterlace::FieldShift => parts.push(format!("setfield={tb},separatefields,select=gte(n\\,1),weave=first_field={other}")),
    }
    let mut shape = src;
    shape.frame_rate = src.frame_rate * fx.deinterlace.rate_scale();
    if fx.deinterlace == Deinterlace::Bob {
        shape.height = (src.height / 2).max(1);
    }
    for pf in &fx.plugins {
        match plugin(&pf.id) {
            Some(p) => {
                if let Some(s) = p.lavfi(shape, &pf.params) {
                    parts.push(s);
                }
                shape = p.output(shape, &pf.params);
            }
            None => eprintln!("映像のプラグイン {} がないので、使わずに読みます", pf.id),
        }
    }
    let c = fx.crop_in(src);
    if fx.crop.is_some() && !c.is_full(fx.pre_crop(src).width, fx.pre_crop(src).height) {
        parts.push(format!("crop={}:{}:{}:{}", c.width, c.height, c.x, c.y));
    }
    (!parts.is_empty()).then(|| parts.join(","))
}

// ---------------------------------------------------------------------------
// デコードしたフレームに掛けるフィルタ
// ---------------------------------------------------------------------------

/// デコードしたフレームにフィルタを掛ける（入れたフレーム 1 つから、0 個・1 個・2 個のフレームが出る）
pub struct FilterPipe {
    graph: ff::filter::Graph,
    /// 作り直す（シークした）ときの設定: (入力の引数, フィルタの文字列)
    spec: (String, String),
    /// 出るフレームの時刻の単位（秒）
    pub out_tb: f64,
}

// SAFETY: グラフは FilterPipe が単独で持ち、複数のスレッドから同時には触らない（`VideoDecoder` と同じ）
unsafe impl Send for FilterPipe {}

impl FilterPipe {
    /// 入力のフレームの形（大きさ・画素の形式・時刻の単位・フレームレート）と、フィルタの文字列で作る。`f` は最初のフレーム
    /// （範囲と行列を読む。伝えないと、途中で形式を変えるフィルターがあるときに値が変わる。`hw::HwPipe::new_graph` と同じ）
    pub fn new(w: u32, h: u32, pix: ff::format::Pixel, tb: ff::Rational, rate: ff::Rational, f: &ff::frame::Video, chain: &str) -> Result<FilterPipe> {
        let pix_i: ff::ffi::AVPixelFormat = pix.into();
        let args = format!(
            "video_size={w}x{h}:pix_fmt={}:time_base={}/{}:pixel_aspect=1/1:frame_rate={}/{}{}:colorspace={}",
            pix_i as i32,
            tb.numerator(),
            tb.denominator().max(1),
            rate.numerator().max(1),
            rate.denominator().max(1),
            if crate::video::is_full_range(f) { ":range=pc" } else { "" },
            crate::video::graph_color_space(f) as i32
        );
        Self::build(args, chain.to_string())
    }

    fn build(args: String, chain: String) -> Result<FilterPipe> {
        init();
        let mut graph = ff::filter::Graph::new();
        // スレッドの数（`cpu::filter_threads`。インターレース解除などは行を分けて並列に処理する）
        crate::cpu::set_graph_threads(&mut graph, crate::cpu::filter_threads());
        let buf = ff::filter::find("buffer").ok_or_else(|| MediaError::Other(tr!("FFmpeg のフィルタ buffer がありません").into()))?;
        let sink = ff::filter::find("buffersink").ok_or_else(|| MediaError::Other(tr!("FFmpeg のフィルタ buffersink がありません").into()))?;
        graph.add(&buf, "in", &args)?;
        graph.add(&sink, "out", "")?;
        graph.output("in", 0)?.input("out", 0)?.parse(&chain).map_err(|e| MediaError::Other(tf!("映像のフィルタを作れません ({chain}): {e}")))?;
        graph.validate().map_err(|e| MediaError::Other(tf!("映像のフィルタを作れません ({chain}): {e}")))?;
        let tb = graph.get("out").unwrap().sink().time_base();
        let out_tb = if tb.denominator() != 0 { tb.numerator() as f64 / tb.denominator() as f64 } else { 0.0 };
        Ok(FilterPipe { graph, spec: (args, chain), out_tb })
    }

    /// 最初の状態に戻す（シークしたとき。中に残ったフレームを捨てる）
    pub fn reset(&mut self) -> Result<()> {
        *self = Self::build(self.spec.0.clone(), self.spec.1.clone())?;
        Ok(())
    }

    /// フレームを入れる
    pub fn push(&mut self, f: &ff::frame::Video) -> Result<()> {
        self.graph.get("in").unwrap().source().add(f)?;
        Ok(())
    }

    /// 終わりを伝える（中に残ったフレームを出させる）
    pub fn finish(&mut self) -> Result<()> {
        self.graph.get("in").unwrap().source().flush()?;
        Ok(())
    }

    /// 出来たフレームを 1 つ取り出す（なければ false）
    pub fn pull(&mut self, out: &mut ff::frame::Video) -> bool {
        self.graph.get("out").unwrap().sink().frame(out).is_ok()
    }
}

// ---------------------------------------------------------------------------
// インターレースの調べ
// ---------------------------------------------------------------------------

/// 素材の調べた結果（読み込み時の確認画面に出す）
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Detection {
    /// ファイルに書かれた走査の方式
    pub tag: Option<Scan>,
    /// 調べたフレームの数と、そのうちインターレースの印があったもの・トップファーストの印があったもの
    pub frames: u32,
    pub flagged: u32,
    pub flagged_tff: u32,
    /// idet の数え（トップファースト・ボトムファースト・プログレッシブ・分からない）
    pub idet: Option<[u32; 4]>,
    /// ファイルに書かれた画素の縦横比（1:1 なら None）。1035i は 16:9 になる値（`source::hivision_aspect`）
    pub sample_aspect: Option<Rational>,
    /// 大きさ・フレームレート
    pub width: u32,
    pub height: u32,
    pub frame_rate: Rational,
    /// ファイルの映像トラックの数（2 つ以上なら確認画面でトラックを選べる）
    pub video_tracks: u32,
}

impl Detection {
    /// インターレースか: ファイルの情報 → フレームの印 → （ファイルに走査の情報がないときだけ）idet。
    /// 「プログレッシブ」と書かれた素材は idet で覆さない（細かい絵・速い動きで誤ることがある）。1 秒に 30 コマを超える素材も同じ
    /// （インターレースの形式は 25・29.97・30 コマだけ。誤って解除すると、60 コマの映像が 120 コマになる）
    pub fn interlaced(&self) -> bool {
        match self.tag {
            Some(Scan::Interlaced(_)) => return true,
            _ if self.frames > 0 && self.flagged * 2 > self.frames => return true,
            Some(Scan::Progressive) => return false,
            None => {}
        }
        self.frame_rate.as_f64() < 31.0 && self.idet_suggests()
    }

    /// idet がインターレースらしいと言っているか（目安。調べたフレームの 6 割以上がインターレースで、プログレッシブの 3 倍以上）
    pub fn idet_suggests(&self) -> bool {
        let Some([t, b, p, u]) = self.idet else { return false };
        let total = t + b + p + u;
        total >= 10 && (t + b) * 10 >= total * 6 && t + b > p * 3
    }

    /// ファイル（情報かフレームの印）から分かるフィールドの順。分からなければ None（確認画面で比べて選ぶ）
    pub fn known_order(&self) -> Option<FieldOrder> {
        if let Some(Scan::Interlaced(Some(o))) = self.tag {
            return Some(o);
        }
        if self.frames > 0 && self.flagged * 2 > self.frames {
            return Some(if self.flagged_tff * 2 >= self.flagged { FieldOrder::Tff } else { FieldOrder::Bff });
        }
        None
    }

    /// idet の推測（目安。確かではない）
    pub fn guessed_order(&self) -> Option<FieldOrder> {
        let [t, b, _, _] = self.idet?;
        if t + b == 0 {
            return None;
        }
        Some(if t >= b { FieldOrder::Tff } else { FieldOrder::Bff })
    }

    /// 確認画面を出すべきか（インターレース、または画素が正方形でない）
    pub fn needs_review(&self) -> bool {
        self.interlaced() || self.sample_aspect.is_some() || self.video_tracks > 1
    }

    /// 走査の方式の説明（「インターレース (TFF、ファイルの情報)」など）
    pub fn describe(&self) -> String {
        if !self.interlaced() {
            return tr!("プログレッシブ").into();
        }
        match (self.known_order(), self.guessed_order()) {
            (Some(o), _) => tf!("インターレース ({}、ファイルの情報)", o.short()),
            (None, Some(g)) => tf!("インターレース (フィールドの順の情報なし。調べた目安は {})", g.short()),
            (None, None) => tr!("インターレース (フィールドの順の情報なし)").into(),
        }
    }
}

/// 素材がインターレースか、フィールドの順・画素の縦横比を調べる。素材の 1 割の位置から `max_frames` フレームをデコードし、
/// フレームの印を数え、idet に掛ける。`thorough` でなければ（読み込みのとき）、「プログレッシブ」と書かれた素材と
/// 縦が 1088 より大きい素材はフレームを調べない（インターレースの素材はない。大きな素材のデコードは時間がかかる）
pub fn detect(path: &Path, max_frames: u32, thorough: bool) -> Result<Detection> {
    detect_stream(path, lookup(path).and_then(|f| f.video_stream), max_frames, thorough)
}

/// `detect` の、映像トラック `video_stream`（None はいちばん良いもの）を調べるもの
pub fn detect_stream(path: &Path, video_stream: Option<u32>, max_frames: u32, thorough: bool) -> Result<Detection> {
    // 裏の解析: 前面の計算（合成・プレビューのデコード）と別のコアに載せる（載せ分けをするときだけ。`cpu`）
    let _cpu = crate::cpu::enter(crate::cpu::Work::Background);
    init();
    let info = crate::probe::probe_stream(path, video_stream.map(|v| v as usize))?;
    // 映像トラックの数。title でタイルと分かるもの（1 枚につないで読む）は 1 本（トラックを選ぶ画面を出さない）
    let tracks = ff::format::input(path).map(|i| if crate::tiles::layout_of_input(&i).is_some() { 1 } else { i.streams().filter(crate::probe::is_video_track).count() as u32 }).unwrap_or(1);
    let v = info.video.as_ref().ok_or_else(|| MediaError::Other(tr!("映像がありません").into()))?;
    let mut d = Detection { tag: v.scan, sample_aspect: v.sample_aspect, width: v.width, height: v.height, frame_rate: v.frame_rate, video_tracks: tracks, ..Default::default() };
    if v.still || (!thorough && (v.scan == Some(Scan::Progressive) || v.height > 1088)) {
        return Ok(d);
    }
    let mut ictx = ff::format::input(path)?;
    let st = crate::video::pick_video(&ictx, video_stream).ok_or_else(|| MediaError::Other(tr!("映像ストリームがありません").into()))?;
    let idx = st.index();
    let (tb, rate) = (st.time_base(), st.avg_frame_rate());
    let ctx = ff::codec::context::Context::from_parameters(st.parameters())?;
    let mut dec = ctx.decoder().video()?;
    let dur = info.duration.as_f64();
    if dur > 10.0 {
        let ts = ((dur * 0.1) * ff::ffi::AV_TIME_BASE as f64) as i64;
        let _ = ictx.seek(ts, ..ts);
    }
    let mut frame = ff::frame::Video::empty();
    let mut out = ff::frame::Video::empty();
    let mut pipe: Option<FilterPipe> = None;
    let mut last: Option<[u32; 4]> = None;
    let mut handle = |f: &ff::frame::Video, d: &mut Detection, pipe: &mut Option<FilterPipe>, last: &mut Option<[u32; 4]>| -> Result<()> {
        d.frames += 1;
        if f.is_interlaced() {
            d.flagged += 1;
            if f.is_top_first() {
                d.flagged_tff += 1;
            }
        }
        if pipe.is_none() {
            *pipe = FilterPipe::new(f.width(), f.height(), f.format(), tb, rate, f, "idet").ok();
        }
        if let Some(p) = pipe.as_mut() {
            p.push(f)?;
            while p.pull(&mut out) {
                let m = out.metadata();
                // 値は「12.00」の形
                let g = |k: &str| m.get(&format!("lavfi.idet.multiple.{k}")).and_then(|s| s.trim().parse::<f64>().ok()).unwrap_or(0.0) as u32;
                *last = Some([g("tff"), g("bff"), g("progressive"), g("undetermined")]);
            }
        }
        Ok(())
    };
    'outer: for (s, packet) in ictx.packets() {
        if s.index() != idx {
            continue;
        }
        if dec.send_packet(&packet).is_err() {
            continue;
        }
        while dec.receive_frame(&mut frame).is_ok() {
            handle(&frame, &mut d, &mut pipe, &mut last)?;
            if d.frames >= max_frames {
                break 'outer;
            }
        }
    }
    if d.frames < max_frames {
        let _ = dec.send_eof();
        while dec.receive_frame(&mut frame).is_ok() && d.frames < max_frames {
            handle(&frame, &mut d, &mut pipe, &mut last)?;
        }
    }
    d.idet = last;
    // 走査の情報がファイルになく、フレームを調べてインターレースと分かった 1035i
    d.sample_aspect = lemonteavideo_core::source::hivision_aspect(d.width, d.height, d.interlaced(), d.sample_aspect).or(d.sample_aspect);
    Ok(d)
}

/// 映像の形（ファイルの情報から）
pub fn shape_of(v: &lemonteavideo_core::VideoInfo) -> StreamShape {
    StreamShape { width: v.width, height: v.height, frame_rate: v.frame_rate }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 全体の登録を書き換える試験を順に（同時に走ると、ほかの試験の登録の変化を見てしまう）
    static GLOBAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn project_with(path: &str, fx: Option<SourceFx>) -> Project {
        let mut p = Project::new("t", Default::default());
        let mut m: lemonteavideo_core::Media = serde_json::from_value(serde_json::json!({ "id": "m1", "path": path })).unwrap();
        m.fx = fx;
        p.media.push(m);
        p
    }

    /// 書き出しの表（`scoped`）は全体の登録より先に引き、全体の登録を書き換えても変わらない（A47 / A58）
    #[test]
    fn scoped_table_wins_over_global() {
        let _g = GLOBAL.lock().unwrap_or_else(|e| e.into_inner());
        let path = "C:/virtual/scoped_table_test.ts";
        let bob = SourceFx { deinterlace: Deinterlace::Bob, ..Default::default() };
        let quality = SourceFx { deinterlace: Deinterlace::Quality, ..Default::default() };
        let fixed = Arc::new(Table::of(&project_with(path, Some(bob.clone()))));
        // 画面が別の処理を登録する
        sync_project(&project_with(path, Some(quality.clone())));
        assert_eq!(lookup(Path::new(path)).unwrap().deinterlace, Deinterlace::Quality);
        let got = scoped(Some(&fixed), || lookup(Path::new(path)));
        assert_eq!(got.unwrap().deinterlace, Deinterlace::Bob);
        // 書き出しの表に無い素材は、全体の登録にあっても処理しない
        let empty = Arc::new(Table::of(&Project::new("t", Default::default())));
        assert_eq!(scoped(Some(&empty), || lookup(Path::new(path))), None);
        // 抜けたら全体の登録に戻る
        assert_eq!(lookup(Path::new(path)).unwrap().deinterlace, Deinterlace::Quality);
        sync_project(&Project::new("t", Default::default()));
    }

    #[test]
    fn chains() {
        let s = StreamShape { width: 720, height: 480, frame_rate: Rational::new(30000, 1001) };
        let fx = |d| SourceFx { deinterlace: d, ..Default::default() };
        assert_eq!(lavfi_chain(&fx(Deinterlace::Off), s, None), None);
        assert_eq!(lavfi_chain(&fx(Deinterlace::Quality), s, Some(Scan::Interlaced(Some(FieldOrder::Bff)))).unwrap(), "bwdif=mode=send_field:parity=bff:deint=all");
        assert_eq!(lavfi_chain(&fx(Deinterlace::Bob), s, None).unwrap(), "setfield=tff,separatefields");
        let mut c = fx(Deinterlace::Bob);
        c.crop = Some(lemonteavideo_core::Crop::centered(720, 480, 640, 480));
        assert_eq!(lavfi_chain(&c, s, None).unwrap(), "setfield=tff,separatefields,crop=640:240:40:0");
        let fs = SourceFx { deinterlace: Deinterlace::FieldShift, field_order: Some(FieldOrder::Bff), ..Default::default() };
        assert_eq!(lavfi_chain(&fs, s, None).unwrap(), "setfield=bff,separatefields,select=gte(n\\,1),weave=first_field=top");
    }

    struct Twice;
    impl SourcePlugin for Twice {
        fn id(&self) -> &str {
            "test.twice"
        }
        fn label(&self) -> String {
            "2 倍".into()
        }
        fn output(&self, i: StreamShape, _: &Map<String, Value>) -> StreamShape {
            StreamShape { width: i.width * 2, height: i.height * 2, ..i }
        }
        fn lavfi(&self, i: StreamShape, _: &Map<String, Value>) -> Option<String> {
            Some(format!("scale={}:{}", i.width * 2, i.height * 2))
        }
    }

    #[test]
    fn plugin_registry_and_chain() {
        let p: Arc<dyn SourcePlugin> = Arc::new(Twice);
        register_plugin(p.clone());
        let s = StreamShape { width: 320, height: 240, frame_rate: Rational::integer(30) };
        let pf = plugin_filter(p.as_ref(), s, Map::new());
        assert_eq!(pf.output, Some(StreamShape { width: 640, height: 480, frame_rate: Rational::integer(30) }));
        let fx = SourceFx { plugins: vec![pf], ..Default::default() };
        assert_eq!(lavfi_chain(&fx, s, None).unwrap(), "scale=640:480");
        assert_eq!(fx.output(s).width, 640);
        assert!(plugins().iter().any(|q| q.id() == "test.twice"));
    }

    #[test]
    fn registry_generation() {
        let _g = GLOBAL.lock().unwrap_or_else(|e| e.into_inner());
        let mut p = Project::new("t", Default::default());
        let g0 = generation();
        assert!(!sync_project(&p) || generation() > g0);
        let m = lemonteavideo_core::command::apply(&mut p, &lemonteavideo_core::Command::AddMedia { path: "C:/x/A.mov".into(), info: None, proxy: None, fingerprint: None }).unwrap().created[0].clone();
        lemonteavideo_core::command::apply(&mut p, &lemonteavideo_core::Command::SetMediaFx { media_id: m, fx: SourceFx { deinterlace: Deinterlace::Bob, ..Default::default() }, video: None }).unwrap();
        let g1 = generation();
        assert!(sync_project(&p));
        assert!(generation() > g1);
        assert!(!sync_project(&p));
        // 区切りの違い（と、大文字と小文字を区別しない OS では、その違い）があっても、同じ素材
        let same = Path::new(if lemonteavideo_core::io::CASELESS { "c:\\x\\a.mov" } else { "C:\\x\\A.mov" });
        assert_eq!(lookup(same).map(|f| f.deinterlace), Some(Deinterlace::Bob));
        sync_project(&Project::new("t", Default::default()));
        assert_eq!(lookup(same), None);
    }
}
