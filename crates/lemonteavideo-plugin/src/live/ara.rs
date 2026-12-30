//! ARA 2 のホスト: クリップの音声と、曲の情報（テンポ・拍子・調・コード）を、プラグインにまるごと渡す。
//!
//! ふつうのエフェクトは、流れてきた音しか知らない。ARA のプラグインは、クリップの音声をどこからでも読み（`Audio`）、クリップごとに編集を持って、
//! 曲のどの位置の音も自分で作る（入力は使わない）。
//!
//! - **文書**（`Doc`）: プラグインの種類ごとに 1 つ。中に、トラック（region sequence）・素材（audio source）・クリップごとの編集（audio modification）と、
//!   その鳴らす範囲（playback region）を置く。曲（`Score`）を渡すたびに、変わった所だけを直す（`Doc::sync`）
//! - **実体**（`Live`）は、文書につないで使う（`Bound`）。1 つ目（0 段目）は、鳴らす・編集の途中の音を出す・画面の 3 役。
//!   クリップが重なる所は、音量とフェードをクリップごとに掛けられるように、鳴らすだけの実体を段ごとに足す
//! - **保存**: 編集はクリップごと（`AraEdit`）、調べた結果は素材ごと（`AraData`）に取り出して、曲に書き戻す。取り消し・分ける・写すは、
//!   曲にある編集を見て、入れ直すだけ（写したクリップは、名前を読み替えて入れる）
//! - どの関数も「メインのスレッド」（`desk`）で呼ぶ。プラグインからの、音声の読み取りだけは、どのスレッドからも来る

#![allow(non_upper_case_globals)]

use super::{Key, Live, desk};
use crate::ara_abi::*;
use crate::{Result, ara_size, b64};
use lemonteavideo_core::{AraData, AraEdit};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::{CStr, CString, c_void};
use std::io::{Read, Write};
use std::ptr::{addr_of, null, null_mut};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

// ---------------------------------------------------------------------------
// 曲の側から渡すもの
// ---------------------------------------------------------------------------

/// 素材の音声（素材のサンプリングレートのまま）。どのスレッドからも、どの位置からも読まれる（音のスレッドからは読まれない）
pub trait Audio: Send + Sync {
    /// `at` から読む。範囲の外は無音。読めなければ false
    fn read32(&self, ch: usize, at: i64, out: &mut [f32]) -> bool;
    fn read64(&self, ch: usize, at: i64, out: &mut [f64]) -> bool;
    /// 中身の印（同じ音声なら同じ。時間が掛かってもよい）
    fn stamp(&self) -> String;
}

/// 素材
pub struct Source {
    /// 曲の中での ID（`AraData::source`）。ASCII だけ
    pub id: String,
    pub name: String,
    pub rate: f64,
    pub channels: usize,
    /// 長さ（サンプル）
    pub len: i64,
    /// 64-bit float で渡すと、正確になる
    pub wide: bool,
    pub audio: Arc<dyn Audio>,
}

/// 調・コードの、使う音（主音からの半音ごと）
pub type Steps = [u8; 12];

/// 曲の情報。位置は 4 分音符の数
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Music {
    /// テンポ: (秒, 4 分音符の数)。2 つ以上、時刻の順。はじめは 0
    pub tempo: Vec<(f64, f64)>,
    /// 拍子: (分子, 分母, 位置)
    pub bars: Vec<(i32, i32, f64)>,
    /// 調: (主音（5 度圏。C = 0、G = 1、F = -1）, 使う音, 名前, 位置)
    pub keys: Vec<(i32, Steps, String, f64)>,
    /// コード: (根音, いちばん下の音, 音（`kARAChordDiatonicDegree…`）, 名前, 位置)。何も鳴らない所は、音がどれも 0
    pub chords: Vec<(i32, i32, Steps, String, f64)>,
    /// A4 の高さ（Hz）
    pub tuning: f32,
}

impl Music {
    /// 4 分音符の数 → 秒
    fn secs(&self, q: f64) -> f64 {
        let t = &self.tempo;
        if t.len() < 2 {
            return q * 0.5;
        }
        let i = t.partition_point(|p| p.1 <= q).clamp(1, t.len() - 1);
        let (a, b) = (t[i - 1], t[i]);
        a.0 + (q - a.1) * (b.0 - a.0) / (b.1 - a.1).max(1e-12)
    }
}

/// トラック（ARA のプラグインを付けたもの）
#[derive(Clone, Debug, PartialEq)]
pub struct Seq {
    pub key: Key,
    pub name: String,
    pub order: i32,
    pub color: [f32; 3],
}

/// クリップ
#[derive(Clone, Debug, PartialEq)]
pub struct Clip {
    pub id: String,
    pub track: Key,
    /// 素材の ID
    pub source: String,
    /// 鳴らす段（鳴らさないクリップは None）
    pub lane: Option<u32>,
    pub name: String,
    pub color: [f32; 3],
    /// 素材の中の始まりと長さ・曲の中の始まりと長さ（秒）
    pub from: f64,
    pub secs: f64,
    pub at: f64,
    pub len: f64,
    /// 曲のテンポに合わせて、長さが変わる
    pub follow: bool,
    pub edit: Option<Arc<AraEdit>>,
}

/// 1 種類のプラグインに渡す、曲の中身
#[derive(Clone, Default)]
pub struct Score {
    pub name: String,
    pub music: Arc<Music>,
    pub seqs: Vec<Seq>,
    pub sources: Vec<Arc<Source>>,
    pub clips: Vec<Clip>,
    /// 曲に保存してある、調べた結果など（ほかのプラグインのものも混ざってよい）
    pub data: Vec<Arc<AraData>>,
}

impl PartialEq for Score {
    fn eq(&self, o: &Score) -> bool {
        self.name == o.name
            && (Arc::ptr_eq(&self.music, &o.music) || self.music == o.music)
            && self.seqs == o.seqs
            && self.sources.len() == o.sources.len()
            && self.sources.iter().zip(&o.sources).all(|(a, b)| a.id == b.id && a.name == b.name && Arc::ptr_eq(&a.audio, &b.audio))
            && self.clips == o.clips
            && self.data.len() == o.data.len()
            && self.data.iter().zip(&o.data).all(|(a, b)| Arc::ptr_eq(a, b))
    }
}

/// プラグインの画面で変わって、曲に書き戻すもの
#[derive(Clone, Debug, Default)]
pub struct AraNews {
    /// (クリップ, 編集)
    pub clips: Vec<(String, Arc<AraEdit>)>,
    pub data: Vec<Arc<AraData>>,
    /// 素材を調べ終わっただけ（利用者の編集ではない）
    pub quiet: bool,
}

/// プラグインの画面からの頼み
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Ask {
    Play,
    Stop,
    /// 秒
    Seek(f64),
    Cycle(f64, f64),
    CycleOn(bool),
}

/// 画面に見せるもの
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Selection {
    pub clips: Vec<String>,
    /// 時刻の範囲（秒）
    pub range: Option<(f64, f64)>,
}

/// プラグインが見つけた音符。時刻は曲の頭からの秒
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AraNote {
    pub at: f64,
    pub len: f64,
    /// 高さ（MIDI の番号）と、そこからのずれ（セント）。高さのない音は None
    pub pitch: Option<(u8, f32)>,
    /// 強さ（0〜1）
    pub volume: f32,
}

// ---------------------------------------------------------------------------
// 道具
// ---------------------------------------------------------------------------

/// 構造体の項目を読む（詰めた並びなので、写して読む）
macro_rules! get {
    ($p:expr, $f:ident) => {
        unsafe { addr_of!((*$p).$f).read_unaligned() }
    };
}

/// プラグインの関数を呼ぶ。表にない（前の版の）関数なら None
macro_rules! call {
    ($me:expr, $T:ident :: $f:ident $(, $a:expr)*) => {{
        let (r, i): (Ref, *const $T) = $me;
        if i.is_null() || get!(i, structSize) <= std::mem::offset_of!($T, $f) {
            None
        } else {
            get!(i, $f).map(|f| unsafe { f(r $(, $a)*) })
        }
    }};
}

fn text(p: Str) -> String {
    if p.is_null() { String::new() } else { unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned() }
}

fn c(s: &str) -> CString {
    CString::new(s.replace('\0', "")).unwrap_or_default()
}

/// 保存する中身を縮めて、文字にする
fn pack(raw: &[u8]) -> Option<String> {
    let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::new(4));
    z.write_all(raw).ok()?;
    Some(b64::encode(&z.finish().ok()?))
}

fn unpack(s: &str) -> Option<Vec<u8>> {
    let mut v = Vec::new();
    // 壊れたファイルで、メモリーを使い切らないように
    flate2::read::ZlibDecoder::new(&b64::decode(s)?[..]).take(4 << 30).read_to_end(&mut v).ok()?;
    Some(v)
}

fn color(v: &[f32; 3]) -> ARAColor {
    ARAColor { r: v[0], g: v[1], b: v[2] }
}

// ---------------------------------------------------------------------------
// プラグインの ARA の入り口
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
pub(crate) struct Factory(*const ARAFactory);
// SAFETY: DLL を読み込んでいる間（終わりまで）変わらないもの
unsafe impl Send for Factory {}
unsafe impl Sync for Factory {}

unsafe extern "C" fn failed(category: i32, _: *const c_void, diagnosis: Str) {
    eprintln!("ARA のプラグインからの指摘 ({category}): {}", text(diagnosis));
}

struct Assert(std::cell::UnsafeCell<Option<AssertFn>>);
// SAFETY: 書き換えない
unsafe impl Sync for Assert {}
static ASSERT: Assert = Assert(std::cell::UnsafeCell::new(Some(failed)));

impl Factory {
    /// この版で使えるものなら
    fn check(p: *const ARAFactory) -> Option<Factory> {
        if p.is_null() || get!(p, createDocumentControllerWithDocument).is_none() {
            return None;
        }
        let (low, high) = (get!(p, lowestSupportedApiGeneration), get!(p, highestSupportedApiGeneration));
        (low <= high && low <= kARAAPIGeneration_2_3_Final && high >= kARAAPIGeneration_2_0_Final).then_some(Factory(p))
    }

    /// VST3 の実体（IComponent）から
    pub fn vst3(component: *mut c_void) -> Option<Factory> {
        // SAFETY: 生きている実体の、公開されている口を呼ぶ
        unsafe {
            let e = crate::vst3::query(component, &vst3::IID_IPlugInEntryPoint)?;
            let f = (crate::vst3_abi::vtbl::<vst3::IPlugInEntryPointVtbl>(e).getFactory)(e);
            crate::vst3::rel(e);
            Factory::check(f)
        }
    }

    pub fn clap(i: &crate::clap::Instance) -> Option<Factory> {
        let x = clap_ext(i)?;
        Factory::check(unsafe { (*x).get_factory?(i.p) })
    }

    fn archive(self) -> String {
        text(get!(self.0, documentArchiveID))
    }

    /// この形式の中身を読めるか
    fn reads(self, archive: &str) -> bool {
        if archive == self.archive() {
            return true;
        }
        let (n, p) = (get!(self.0, compatibleDocumentArchiveIDsCount), get!(self.0, compatibleDocumentArchiveIDs));
        !p.is_null() && (0..n).any(|i| text(unsafe { p.add(i).read_unaligned() }) == archive)
    }

    fn does(self, flag: i32) -> bool {
        get!(self.0, supportedPlaybackTransformationFlags) & flag != 0
    }

    /// 使い始める（DLL ごとに 1 度だけ）
    fn start(self) {
        static DONE: Mutex<Vec<usize>> = Mutex::new(Vec::new());
        let mut d = DONE.lock().unwrap();
        if d.contains(&(self.0 as usize)) {
            return;
        }
        d.push(self.0 as usize);
        let version = kARAAPIGeneration_2_0_Final.clamp(get!(self.0, lowestSupportedApiGeneration), get!(self.0, highestSupportedApiGeneration));
        let config = ARAInterfaceConfiguration { structSize: ara_size!(ARAInterfaceConfiguration, assertFunctionAddress), desiredApiGeneration: version, assertFunctionAddress: ASSERT.0.get() };
        if let Some(f) = get!(self.0, initializeARAWithConfiguration) {
            unsafe { f(&config) };
        }
    }
}

fn clap_ext(i: &crate::clap::Instance) -> Option<*const clap::clap_ara_plugin_extension> {
    let g = i.pl().get_extension?;
    [clap::CLAP_EXT_ARA_PLUGINEXTENSION, clap::CLAP_EXT_ARA_PLUGINEXTENSION_COMPAT].iter().map(|id| unsafe { g(i.p, id.as_ptr() as *const std::ffi::c_char) } as *const clap::clap_ara_plugin_extension).find(|p| !p.is_null())
}

// ---------------------------------------------------------------------------
// ホストの側の関数（プラグインが呼ぶ）
// ---------------------------------------------------------------------------

struct Reader {
    source: Arc<Source>,
    wide: bool,
}

/// 曲の情報を読むための並び（読み終わるまで、場所が変わらない）
enum Contents {
    Tempo(Vec<ARAContentTempoEntry>),
    Bars(Vec<ARAContentBarSignature>),
    Keys(Vec<ARAContentKeySignature>, #[allow(dead_code)] Vec<CString>),
    Chords(Vec<ARAContentChord>, #[allow(dead_code)] Vec<CString>),
    Tuning(ARAContentTuning),
}

impl Contents {
    fn new(m: &Music, kind: i32, range: Option<(f64, f64)>) -> Option<Contents> {
        // 次のものの手前までが、それぞれの範囲。はじめのものは、その前も受け持つ
        let part = |at: &dyn Fn(usize) -> f64, n: usize| -> std::ops::Range<usize> {
            let Some((a, b)) = range else { return 0..n };
            let hit = |i: usize| (i == 0 || at(i) < b.max(a + 1e-9)) && (i + 1 == n || at(i + 1) > a);
            let from = (0..n).find(|i| hit(*i)).unwrap_or(0);
            from..(from..n).take_while(|i| hit(*i)).last().map_or(from, |i| i + 1)
        };
        Some(match kind {
            kARAContentTypeTempoEntries => {
                let r = part(&|i| m.tempo[i].0, m.tempo.len());
                // 2 つより少なくしない（傾きが要る）
                let end = (r.end + 1).min(m.tempo.len());
                let from = r.start.min(end.saturating_sub(2));
                Contents::Tempo(m.tempo[from..end].iter().map(|t| ARAContentTempoEntry { timePosition: t.0, quarterPosition: t.1 }).collect())
            }
            kARAContentTypeBarSignatures => Contents::Bars(m.bars[part(&|i| m.secs(m.bars[i].2), m.bars.len())].iter().map(|b| ARAContentBarSignature { numerator: b.0, denominator: b.1, position: b.2 }).collect()),
            kARAContentTypeKeySignatures if !m.keys.is_empty() => {
                let v = &m.keys[part(&|i| m.secs(m.keys[i].3), m.keys.len())];
                let names: Vec<CString> = v.iter().map(|k| c(&k.2)).collect();
                Contents::Keys(v.iter().zip(&names).map(|(k, n)| ARAContentKeySignature { root: k.0, intervals: k.1, name: n.as_ptr(), position: k.3 }).collect(), names)
            }
            kARAContentTypeSheetChords if !m.chords.is_empty() => {
                let v = &m.chords[part(&|i| m.secs(m.chords[i].4), m.chords.len())];
                let names: Vec<CString> = v.iter().map(|k| c(&k.3)).collect();
                Contents::Chords(v.iter().zip(&names).map(|(k, n)| ARAContentChord { root: k.0, bass: k.1, intervals: k.2, name: n.as_ptr(), position: k.4 }).collect(), names)
            }
            kARAContentTypeStaticTuning => Contents::Tuning(ARAContentTuning { concertPitchFrequency: m.tuning, root: 0, tunings: [0.0; 12], name: c"Equal temperament".as_ptr() }),
            _ => return None,
        })
    }

    fn len(&self) -> usize {
        match self {
            Contents::Tempo(v) => v.len(),
            Contents::Bars(v) => v.len(),
            Contents::Keys(v, _) => v.len(),
            Contents::Chords(v, _) => v.len(),
            Contents::Tuning(_) => 1,
        }
    }

    fn at(&self, i: usize) -> *const c_void {
        fn p<T>(v: &[T], i: usize) -> *const c_void {
            v.get(i).map_or(null(), |x| x as *const T as *const c_void)
        }
        match self {
            Contents::Tempo(v) => p(v, i),
            Contents::Bars(v) => p(v, i),
            Contents::Keys(v, _) => p(v, i),
            Contents::Chords(v, _) => p(v, i),
            Contents::Tuning(t) => p(std::slice::from_ref(t), i),
        }
    }
}

/// プラグインからの知らせ（番号は、渡しておいたもの）
enum Told {
    Progress(usize, i32, f32),
    Source(usize),
    Clip(usize),
    Data,
}

/// 関数の表から使うもの
struct Shared {
    sources: Mutex<HashMap<usize, Arc<Source>>>,
    readers: Mutex<HashMap<usize, Arc<Reader>>>,
    contents: Mutex<HashMap<usize, Arc<Contents>>>,
    music: Mutex<Arc<Music>>,
    told: Mutex<Vec<Told>>,
    asks: Arc<Mutex<Vec<Ask>>>,
    bell: Box<dyn Fn() + Send + Sync>,
    next: AtomicUsize,
}

// SAFETY: 中身は、どれも鍵の中（並びの中の名前の場所は、並びと一緒に持っている）
unsafe impl Send for Shared {}
unsafe impl Sync for Shared {}

impl Shared {
    /// 相手に渡す番号（0 は「なし」）
    fn id(&self) -> usize {
        self.next.fetch_add(1, Ordering::Relaxed)
    }

    fn tell(&self, t: Told) {
        self.told.lock().unwrap().push(t);
    }

    fn ask(&self, a: Ask) {
        self.asks.lock().unwrap().push(a);
        (self.bell)();
    }
}

fn sh<'a>(h: Ref) -> &'a Shared {
    // SAFETY: 渡したのは `Doc::shared` の場所。文書を壊すまで生きている
    unsafe { &*(h as *const Shared) }
}

unsafe extern "C" fn a_open(h: Ref, source: Ref, wide: ARABool) -> Ref {
    let s = sh(h);
    let Some(source) = s.sources.lock().unwrap().get(&(source as usize)).cloned() else { return null_mut() };
    let id = s.id();
    s.readers.lock().unwrap().insert(id, Arc::new(Reader { source, wide: wide != kARAFalse }));
    id as Ref
}
unsafe extern "C" fn a_read(h: Ref, reader: Ref, at: i64, n: i64, to: *const *mut c_void) -> ARABool {
    let r = sh(h).readers.lock().unwrap().get(&(reader as usize)).cloned();
    let (Some(r), false, true) = (r, to.is_null(), n >= 0) else { return kARAFalse };
    let mut ok = true;
    for ch in 0..r.source.channels {
        // SAFETY: 受け皿は、素材のチャンネルの数だけ、`n` サンプルずつある
        unsafe {
            let p = *to.add(ch);
            if p.is_null() {
                continue;
            }
            ok &= if r.wide {
                let v = std::slice::from_raw_parts_mut(p as *mut f64, n as usize);
                r.source.audio.read64(ch, at, v) || { v.fill(0.0); false }
            } else {
                let v = std::slice::from_raw_parts_mut(p as *mut f32, n as usize);
                r.source.audio.read32(ch, at, v) || { v.fill(0.0); false }
            };
        }
    }
    if ok { kARATrue } else { kARAFalse }
}
unsafe extern "C" fn a_close(h: Ref, reader: Ref) {
    sh(h).readers.lock().unwrap().remove(&(reader as usize));
}

/// 保存した中身を読む・書く所（呼んでいる間だけ）
struct Store {
    data: Vec<u8>,
    id: CString,
}

unsafe extern "C" fn s_size(_: Ref, r: Ref) -> ARASize {
    unsafe { &*(r as *const Store) }.data.len()
}
unsafe extern "C" fn s_read(_: Ref, r: Ref, at: ARASize, n: ARASize, to: *mut u8) -> ARABool {
    let d = &unsafe { &*(r as *const Store) }.data;
    match at.checked_add(n).and_then(|end| d.get(at..end)) {
        Some(v) if n == 0 || !to.is_null() => {
            unsafe { std::ptr::copy_nonoverlapping(v.as_ptr(), to, n) };
            kARATrue
        }
        _ => kARAFalse,
    }
}
unsafe extern "C" fn s_write(_: Ref, w: Ref, at: ARASize, n: ARASize, from: *const u8) -> ARABool {
    let d = &mut unsafe { &mut *(w as *mut Store) }.data;
    let Some(end) = at.checked_add(n).filter(|e| *e <= 2 << 30) else { return kARAFalse };
    if n > 0 && from.is_null() {
        return kARAFalse;
    }
    if d.len() < end {
        d.resize(end, 0);
    }
    if n > 0 {
        d[at..end].copy_from_slice(unsafe { std::slice::from_raw_parts(from, n) });
    }
    kARATrue
}
unsafe extern "C" fn s_progress(_: Ref, _: f32) {}
unsafe extern "C" fn s_id(_: Ref, r: Ref) -> Str {
    unsafe { &*(r as *const Store) }.id.as_ptr()
}

unsafe extern "C" fn c_has(h: Ref, _: Ref, kind: i32) -> ARABool {
    let m = sh(h).music.lock().unwrap().clone();
    if Contents::new(&m, kind, None).is_some() { kARATrue } else { kARAFalse }
}
unsafe extern "C" fn c_grade(_: Ref, _: Ref, _: i32) -> i32 {
    kARAContentGradeAdjusted
}
unsafe extern "C" fn c_open(h: Ref, _: Ref, kind: i32, range: *const ARAContentTimeRange) -> Ref {
    let s = sh(h);
    let m = s.music.lock().unwrap().clone();
    let r = (!range.is_null()).then(|| (get!(range, start), get!(range, start) + get!(range, duration)));
    let Some(v) = Contents::new(&m, kind, r) else { return null_mut() };
    let id = s.id();
    s.contents.lock().unwrap().insert(id, Arc::new(v));
    id as Ref
}
unsafe extern "C" fn c_none(_: Ref, _: Ref, _: i32) -> ARABool {
    kARAFalse
}
unsafe extern "C" fn c_initial(_: Ref, _: Ref, _: i32) -> i32 {
    kARAContentGradeInitial
}
unsafe extern "C" fn c_null(_: Ref, _: Ref, _: i32, _: *const ARAContentTimeRange) -> Ref {
    null_mut()
}
unsafe extern "C" fn c_count(h: Ref, r: Ref) -> i32 {
    sh(h).contents.lock().unwrap().get(&(r as usize)).map_or(0, |v| v.len() as i32)
}
unsafe extern "C" fn c_get(h: Ref, r: Ref, i: i32) -> *const c_void {
    sh(h).contents.lock().unwrap().get(&(r as usize)).map_or(null(), |v| v.at(i.max(0) as usize))
}
unsafe extern "C" fn c_close(h: Ref, r: Ref) {
    sh(h).contents.lock().unwrap().remove(&(r as usize));
}

unsafe extern "C" fn u_progress(h: Ref, source: Ref, state: i32, value: f32) {
    sh(h).tell(Told::Progress(source as usize, state, value));
}
unsafe extern "C" fn u_source(h: Ref, source: Ref, _: *const ARAContentTimeRange, _: i32) {
    sh(h).tell(Told::Source(source as usize));
}
unsafe extern "C" fn u_clip(h: Ref, x: Ref, _: *const ARAContentTimeRange, _: i32) {
    sh(h).tell(Told::Clip(x as usize));
}
/// 鳴る範囲の中身が変わった（編集が変わったのなら、そちらの知らせも来る）
unsafe extern "C" fn u_region(_: Ref, _: Ref, _: *const ARAContentTimeRange, _: i32) {}
unsafe extern "C" fn u_data(h: Ref) {
    sh(h).tell(Told::Data);
}

unsafe extern "C" fn p_play(h: Ref) {
    sh(h).ask(Ask::Play);
}
unsafe extern "C" fn p_stop(h: Ref) {
    sh(h).ask(Ask::Stop);
}
unsafe extern "C" fn p_seek(h: Ref, t: f64) {
    sh(h).ask(Ask::Seek(t));
}
unsafe extern "C" fn p_cycle(h: Ref, t: f64, n: f64) {
    sh(h).ask(Ask::Cycle(t, t + n));
}
unsafe extern "C" fn p_cycle_on(h: Ref, on: ARABool) {
    sh(h).ask(Ask::CycleOn(on != kARAFalse));
}

static AUDIO: ARAAudioAccessControllerInterface = ARAAudioAccessControllerInterface { structSize: size_of::<ARAAudioAccessControllerInterface>(), createAudioReaderForSource: Some(a_open), readAudioSamples: Some(a_read), destroyAudioReader: Some(a_close) };
static ARCHIVE: ARAArchivingControllerInterface = ARAArchivingControllerInterface {
    structSize: size_of::<ARAArchivingControllerInterface>(),
    getArchiveSize: Some(s_size),
    readBytesFromArchive: Some(s_read),
    writeBytesToArchive: Some(s_write),
    notifyDocumentArchivingProgress: Some(s_progress),
    notifyDocumentUnarchivingProgress: Some(s_progress),
    getDocumentArchiveID: Some(s_id),
};
static CONTENT: ARAContentAccessControllerInterface = ARAContentAccessControllerInterface {
    structSize: size_of::<ARAContentAccessControllerInterface>(),
    isMusicalContextContentAvailable: Some(c_has),
    getMusicalContextContentGrade: Some(c_grade),
    createMusicalContextContentReader: Some(c_open),
    isAudioSourceContentAvailable: Some(c_none),
    getAudioSourceContentGrade: Some(c_initial),
    createAudioSourceContentReader: Some(c_null),
    getContentReaderEventCount: Some(c_count),
    getContentReaderDataForEvent: Some(c_get),
    destroyContentReader: Some(c_close),
};
static UPDATE: ARAModelUpdateControllerInterface = ARAModelUpdateControllerInterface {
    structSize: size_of::<ARAModelUpdateControllerInterface>(),
    notifyAudioSourceAnalysisProgress: Some(u_progress),
    notifyAudioSourceContentChanged: Some(u_source),
    notifyAudioModificationContentChanged: Some(u_clip),
    notifyPlaybackRegionContentChanged: Some(u_region),
    notifyDocumentDataChanged: Some(u_data),
};
static PLAYBACK: ARAPlaybackControllerInterface = ARAPlaybackControllerInterface {
    structSize: size_of::<ARAPlaybackControllerInterface>(),
    requestStartPlayback: Some(p_play),
    requestStopPlayback: Some(p_stop),
    requestSetPlaybackPosition: Some(p_seek),
    requestSetCycleRange: Some(p_cycle),
    requestEnableCycle: Some(p_cycle_on),
};

// ---------------------------------------------------------------------------
// 文書
// ---------------------------------------------------------------------------

/// 素材 1 つ
struct Src {
    r: Ref,
    id: usize,
    now: Arc<Source>,
    stamp: String,
    /// 調べている割合
    busy: Option<f32>,
    touched: Option<Instant>,
    /// 調べ終わっただけの変化か
    quiet: bool,
}

/// クリップ 1 つ（編集と、鳴らす範囲）
struct Mod {
    r: Ref,
    region: Ref,
    id: usize,
    now: Clip,
    /// 鳴らす実体に入れてある所
    placed: Option<(Key, u32)>,
    touched: Option<Instant>,
}

#[derive(Default)]
struct Model {
    name: String,
    music: Option<Ref>,
    seqs: Vec<(Ref, Seq)>,
    sources: BTreeMap<String, Src>,
    mods: BTreeMap<String, Mod>,
    /// 鳴らす・画面に出す実体（場所と段）
    lives: Vec<(Key, u32, Weak<Live>)>,
    /// 文書の全体の設定が変わった
    data_touched: Option<Instant>,
    told: Option<Instant>,
    /// 続けて取り出せなかった回数
    fails: u32,
}
// SAFETY: メインのスレッドだけが使う
unsafe impl Send for Model {}

/// 曲の側にある値（最後に見たもの。これと違うものが来たら、利用者が戻した・替えた）
#[derive(Default)]
struct Known {
    clips: HashMap<String, Option<Arc<AraEdit>>>,
    data: HashMap<String, Arc<AraData>>,
    /// 曲からなくなったので、もう一度渡したもの（受け取ってもらえなくても、くり返さない）
    again: HashSet<String>,
}

fn same<T: PartialEq>(a: &Option<Arc<T>>, b: &Option<Arc<T>>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => Arc::ptr_eq(a, b) || a == b,
        (None, None) => true,
        _ => false,
    }
}

/// 1 種類のプラグインの文書
pub(crate) struct Doc {
    factory: Factory,
    shared: Arc<Shared>,
    /// 長さを変えたクリップも渡せるか（プラグインの機能と、利用の許可）
    pub stretches: bool,
    /// プラグインが指し続けるもの
    _host: Box<ARADocumentControllerHostInstance>,
    dc: (Ref, *const ARADocumentControllerInterface),
    model: Mutex<Model>,
    known: Mutex<Known>,
    /// 鳴らせるようになったクリップと、その段（トラックごと）
    placed: Mutex<HashMap<Key, Arc<HashMap<String, u32>>>>,
    /// 調べている素材の名前と割合
    busy: Mutex<Option<(String, f32)>>,
    problems: Mutex<Vec<String>>,
    /// 曲に書き戻すもの
    news: Mutex<Vec<AraNews>>,
}
// SAFETY: 関数の表の呼び出しは、メインのスレッドだけ。ほかは鍵の中
unsafe impl Send for Doc {}
unsafe impl Sync for Doc {}

/// 触り終わってから、書き戻すまで
const CALM: Duration = Duration::from_millis(400);
/// 変化の知らせを聞く間隔
const LISTEN: Duration = Duration::from_millis(80);

type Dc = ARADocumentControllerInterface;

impl Doc {
    /// 新しい文書を作る
    pub fn new(factory: Factory, name: &str, asks: Arc<Mutex<Vec<Ask>>>, bell: impl Fn() + Send + Sync + 'static) -> Result<Arc<Doc>> {
        factory.start();
        let shared = Arc::new(Shared { sources: Default::default(), readers: Default::default(), contents: Default::default(), music: Default::default(), told: Default::default(), asks, bell: Box::new(bell), next: AtomicUsize::new(1) });
        let h = Arc::as_ptr(&shared) as Ref;
        let host = Box::new(ARADocumentControllerHostInstance {
            structSize: ara_size!(ARADocumentControllerHostInstance, playbackControllerInterface),
            audioAccessControllerHostRef: h,
            audioAccessControllerInterface: &AUDIO,
            archivingControllerHostRef: h,
            archivingControllerInterface: &ARCHIVE,
            contentAccessControllerHostRef: h,
            contentAccessControllerInterface: &CONTENT,
            modelUpdateControllerHostRef: h,
            modelUpdateControllerInterface: &UPDATE,
            playbackControllerHostRef: h,
            playbackControllerInterface: &PLAYBACK,
        });
        let title = c(name);
        let props = ARADocumentProperties { structSize: ara_size!(ARADocumentProperties, name), name: title.as_ptr() };
        let i = get!(factory.0, createDocumentControllerWithDocument).map_or(null(), |f| unsafe { f(&*host, &props) });
        if i.is_null() || get!(i, documentControllerInterface).is_null() {
            return Err(tr!("プラグインが、ARA2 の文書を作れませんでした").into());
        }
        let dc = (get!(i, documentControllerRef), get!(i, documentControllerInterface));
        super::ALIVE.fetch_add(1, Ordering::AcqRel);
        let stretches = factory.does(kARAPlaybackTransformationTimestretch) && call!(dc, Dc::isLicensedForCapabilities, kARAFalse, 0, null(), kARAPlaybackTransformationTimestretch).is_none_or(|r| r != kARAFalse);
        Ok(Arc::new(Doc { factory, stretches, shared, _host: host, dc, model: Mutex::new(Model { name: name.into(), ..Default::default() }), known: Default::default(), placed: Default::default(), busy: Default::default(), problems: Default::default(), news: Default::default() }))
    }

    /// 中身を全部片付ける（曲のテンポなどは、そのまま）
    pub fn clear(&self) {
        let name = self.model.lock().unwrap().name.clone();
        let music = self.shared.music.lock().unwrap().clone();
        self.sync(&Score { name, music, ..Default::default() });
    }

    /// 曲に合わせる。クリップの範囲を作り直したら true（選んでいるものを、伝え直す）
    pub fn sync(&self, score: &Score) -> bool {
        let mut made = false;
        let mut guard = self.model.lock().unwrap();
        let m = &mut *guard;
        m.lives.retain(|l| l.2.strong_count() > 0);
        let files: HashMap<&str, &Arc<Source>> = score.sources.iter().map(|s| (s.id.as_str(), s)).collect();
        let want: HashMap<&str, &Clip> = score.clips.iter().filter(|c| files.contains_key(c.source.as_str())).map(|c| (c.id.as_str(), c)).collect();
        // 曲の側で編集が変わったクリップ（取り消しなど）
        let changed: HashSet<&str> = {
            let k = self.known.lock().unwrap();
            want.values().filter(|c| m.mods.contains_key(&c.id) && k.clips.get(&c.id).is_some_and(|e| !same(e, &c.edit))).map(|c| c.id.as_str()).collect()
        };
        // 書き戻す前に取り消された編集は、もう書き戻さない
        self.news.lock().unwrap().iter_mut().for_each(|n| n.clips.retain(|x| !changed.contains(x.0.as_str())));
        // なくすもの: 消えたクリップ・素材が替わったもの・はじめの状態に戻すもの
        let gone: Vec<String> = m.mods.iter().filter(|(id, x)| want.get(id.as_str()).is_none_or(|c| c.source != x.now.source || changed.contains(c.id.as_str()) && c.edit.is_none())).map(|x| x.0.clone()).collect();
        let mut take: BTreeMap<(Key, u32), Vec<Ref>> = BTreeMap::new();
        for (id, x) in &mut m.mods {
            let to = want.get(id.as_str()).filter(|_| !gone.contains(id)).and_then(|c| Some((c.track.clone(), c.lane?)));
            if x.placed != to
                && let Some(p) = x.placed.take()
            {
                take.entry(p).or_default().push(x.region);
            }
        }
        self.place(m, &take, false);
        // なくなるトラックを、画面の実体から外す
        let old: Vec<Ref> = m.seqs.iter().filter(|s| !score.seqs.iter().any(|n| n.key == s.1.key)).map(|s| s.0).collect();
        for (r, s) in m.seqs.iter().filter(|s| old.contains(&s.0)) {
            for l in m.lives.iter().filter(|l| l.0 == s.key && l.1 == 0).filter_map(|l| l.2.upgrade()) {
                if let Some(b) = &l.ara {
                    call!(b.editor, ARAEditorRendererInterface::removeRegionSequence, *r);
                }
            }
        }
        // 書き換えられた素材と、使わなくなった素材は、先に読むのをやめてもらう
        let mut fresh: Vec<(String, String)> = Vec::new();
        for s in &score.sources {
            if let Some(x) = m.sources.get(&s.id).filter(|x| !Arc::ptr_eq(&x.now.audio, &s.audio)) {
                let stamp = s.audio.stamp();
                if stamp != x.stamp {
                    call!(self.dc, Dc::enableAudioSourceSamplesAccess, x.r, kARAFalse);
                    fresh.push((s.id.clone(), stamp));
                }
            }
        }
        let dead: Vec<String> = m.sources.keys().filter(|k| !files.contains_key(k.as_str())).cloned().collect();
        for x in dead.iter().filter_map(|k| m.sources.get(k)) {
            call!(self.dc, Dc::enableAudioSourceSamplesAccess, x.r, kARAFalse);
        }

        call!(self.dc, Dc::beginEditing);
        if m.name != score.name {
            m.name = score.name.clone();
            let name = c(&m.name);
            call!(self.dc, Dc::updateDocumentProperties, &ARADocumentProperties { structSize: ara_size!(ARADocumentProperties, name), name: name.as_ptr() });
        }
        let before = std::mem::replace(&mut *self.shared.music.lock().unwrap(), score.music.clone());
        let music = match m.music {
            Some(r) => {
                if before != score.music {
                    call!(self.dc, Dc::updateMusicalContextContent, r, null(), kARAContentUpdateEverythingChanged);
                }
                r
            }
            None => {
                let name = c(&score.name);
                let p = ARAMusicalContextProperties { structSize: ara_size!(ARAMusicalContextProperties, color), name: name.as_ptr(), orderIndex: 0, color: null() };
                *m.music.insert(call!(self.dc, Dc::createMusicalContext, self.shared.id() as Ref, &p).unwrap_or(null_mut()))
            }
        };
        for x in gone.iter().filter_map(|id| m.mods.remove(id)) {
            call!(self.dc, Dc::destroyPlaybackRegion, x.region);
            call!(self.dc, Dc::destroyAudioModification, x.r);
        }
        for x in dead.iter().filter_map(|id| m.sources.remove(id)) {
            call!(self.dc, Dc::destroyAudioSource, x.r);
            self.shared.sources.lock().unwrap().remove(&x.id);
        }
        // トラック
        for s in &score.seqs {
            let (name, tint) = (c(&s.name), color(&s.color));
            let p = ARARegionSequenceProperties { structSize: ara_size!(ARARegionSequenceProperties, color), name: name.as_ptr(), orderIndex: s.order, musicalContextRef: music, color: &tint };
            match m.seqs.iter_mut().find(|x| x.1.key == s.key) {
                Some(x) if x.1 == *s => {}
                Some(x) => {
                    call!(self.dc, Dc::updateRegionSequenceProperties, x.0, &p);
                    x.1 = s.clone();
                }
                None => {
                    let r = call!(self.dc, Dc::createRegionSequence, self.shared.id() as Ref, &p).unwrap_or(null_mut());
                    m.seqs.push((r, s.clone()));
                }
            }
        }
        // 素材
        let mut again: HashSet<String> = HashSet::new();
        let mut stale: Vec<Ref> = Vec::new();
        for s in &score.sources {
            let (name, id) = (c(&s.name), c(&s.id));
            let p = ARAAudioSourceProperties {
                structSize: ara_size!(ARAAudioSourceProperties, channelArrangement),
                name: name.as_ptr(),
                persistentID: id.as_ptr(),
                sampleCount: s.len,
                sampleRate: s.rate,
                channelCount: s.channels as i32,
                merits64BitSamples: s.wide as ARABool,
                channelArrangementDataType: kARAChannelArrangementUndefined,
                channelArrangement: null(),
            };
            let new = fresh.iter().find(|f| f.0 == s.id).map(|f| f.1.clone());
            let saved = self.saved(score, &s.id);
            if let Some(x) = m.sources.get_mut(&s.id) {
                if let Some(stamp) = &new {
                    self.shared.sources.lock().unwrap().insert(x.id, s.clone());
                    call!(self.dc, Dc::updateAudioSourceProperties, x.r, &p);
                    call!(self.dc, Dc::updateAudioSourceContent, x.r, null(), kARAContentUpdateEverythingChanged);
                    x.stamp = stamp.clone();
                } else if !Arc::ptr_eq(&x.now.audio, &s.audio) || x.now.name != s.name {
                    self.shared.sources.lock().unwrap().insert(x.id, s.clone());
                    if x.now.name != s.name {
                        call!(self.dc, Dc::updateAudioSourceProperties, x.r, &p);
                    }
                }
                x.now = s.clone();
                // 曲の側で、調べた結果が変わった（取り消しなど）。なくなっただけなら、今のまま使う
                let old = self.known.lock().unwrap().data.get(&s.id).cloned();
                if let Some(d) = saved.filter(|d| !same(&old, &Some(d.clone())) && d.stamp == x.stamp) {
                    if self.restore(&d.archive, &d.data, false, Some((&d.name, &s.id)), None) {
                        again.insert(s.id.clone());
                    }
                    self.known.lock().unwrap().data.insert(s.id.clone(), d);
                }
                continue;
            }
            let host = self.shared.id();
            self.shared.sources.lock().unwrap().insert(host, s.clone());
            let r = call!(self.dc, Dc::createAudioSource, host as Ref, &p).unwrap_or(null_mut());
            let stamp = s.audio.stamp();
            if let Some(d) = saved {
                let done = self.restore(&d.archive, &d.data, false, Some((&d.name, &s.id)), None);
                if done && !d.stamp.is_empty() && d.stamp != stamp {
                    // 調べたあとで、ファイルが書き換えられた（編集を入れてから知らせる）
                    stale.push(r);
                }
                self.known.lock().unwrap().data.insert(s.id.clone(), d);
            }
            m.sources.insert(s.id.clone(), Src { r, id: host, now: s.clone(), stamp: stamp.clone(), busy: None, touched: None, quiet: true });
            fresh.push((s.id.clone(), stamp));
        }
        // クリップ
        for c0 in score.clips.iter().filter(|c| want.contains_key(c.id.as_str())) {
            let source = &m.sources[&c0.source];
            let seq = m.seqs.iter().find(|s| s.1.key == c0.track).map_or(null_mut(), |s| s.0);
            let (name, tint) = (c(&c0.name), color(&c0.color));
            let stretch = (c0.secs - c0.len).abs() > 1e-9;
            let flags = if !stretch { kARAPlaybackTransformationNoChanges } else if c0.follow && self.factory.does(kARAPlaybackTransformationTimestretchReflectingTempo) { kARAPlaybackTransformationTimestretch | kARAPlaybackTransformationTimestretchReflectingTempo } else { kARAPlaybackTransformationTimestretch };
            let p = ARAPlaybackRegionProperties {
                structSize: ara_size!(ARAPlaybackRegionProperties, color),
                transformationFlags: flags,
                startInModificationTime: c0.from,
                durationInModificationTime: c0.secs,
                startInPlaybackTime: c0.at,
                durationInPlaybackTime: c0.len,
                musicalContextRef: null_mut(),
                regionSequenceRef: seq,
                name: name.as_ptr(),
                color: &tint,
            };
            let load = |e: &AraEdit| {
                if !self.restore(&e.archive, &e.data, false, None, Some((&e.name, &c0.id))) {
                    self.problems.lock().unwrap().push(tf!("クリップ「{}」の編集を、プラグインが読めませんでした", if c0.name.is_empty() { &source.now.name } else { &c0.name }));
                }
            };
            match m.mods.get_mut(&c0.id) {
                Some(x) => {
                    if let Some(e) = c0.edit.as_ref().filter(|_| changed.contains(c0.id.as_str()) || again.contains(&c0.source)) {
                        load(e);
                        x.touched = None;
                    }
                    let place = |c: &Clip| Clip { edit: None, lane: None, ..c.clone() };
                    if place(&x.now) != place(c0) {
                        call!(self.dc, Dc::updatePlaybackRegionProperties, x.region, &p);
                    }
                    x.now = c0.clone();
                }
                None => {
                    let host = self.shared.id();
                    let id = c(&c0.id);
                    let q = ARAAudioModificationProperties { structSize: ara_size!(ARAAudioModificationProperties, persistentID), name: name.as_ptr(), persistentID: id.as_ptr() };
                    let r = call!(self.dc, Dc::createAudioModification, source.r, host as Ref, &q).unwrap_or(null_mut());
                    c0.edit.as_deref().into_iter().for_each(load);
                    let region = call!(self.dc, Dc::createPlaybackRegion, r, self.shared.id() as Ref, &p).unwrap_or(null_mut());
                    made = true;
                    m.mods.insert(c0.id.clone(), Mod { r, region, id: host, now: c0.clone(), placed: None, touched: None });
                }
            }
            self.known.lock().unwrap().clips.insert(c0.id.clone(), c0.edit.clone());
        }
        for r in stale {
            call!(self.dc, Dc::updateAudioSourceContent, r, null(), kARAContentUpdateEverythingChanged);
        }
        for r in &old {
            call!(self.dc, Dc::destroyRegionSequence, *r);
        }
        m.seqs.retain(|s| !old.contains(&s.0));
        // プラグイン全体の設定は、いちばん最後に
        if let Some(d) = self.saved(score, "") {
            let before = self.known.lock().unwrap().data.insert(String::new(), d.clone());
            if !same(&before, &Some(d.clone())) {
                self.restore(&d.archive, &d.data, true, None, None);
            }
        }
        call!(self.dc, Dc::endEditing);

        for x in fresh.iter().filter_map(|f| m.sources.get(&f.0)) {
            call!(self.dc, Dc::enableAudioSourceSamplesAccess, x.r, kARATrue);
        }
        self.known.lock().unwrap().clips.retain(|k, _| m.mods.contains_key(k));
        self.settle_in(m);
        call!(self.dc, Dc::notifyModelUpdates);
        self.hear(m);
        self.count(m);
        self.offer(score, m);
        made
    }

    /// 素材を調べた結果は、取り消しの段に入らないので、その前まで取り消すと、曲から消える。プラグインにはまだあるので、もう一度渡す
    fn offer(&self, score: &Score, m: &Model) {
        if score.sources.is_empty() {
            return;
        }
        let mut k = self.known.lock().unwrap();
        let k = &mut *k;
        let has = |id: &str| score.data.iter().any(|d| d.source == id);
        k.again.retain(|id| !has(id));
        let lost: Vec<Arc<AraData>> = k.data.values().filter(|d| !has(&d.source) && !k.again.contains(&d.source)).filter(|d| d.source.is_empty() || m.sources.get(&d.source).is_some_and(|s| s.touched.is_none() && s.stamp == d.stamp)).cloned().collect();
        if !lost.is_empty() {
            k.again.extend(lost.iter().map(|d| d.source.clone()));
            self.news.lock().unwrap().push(AraNews { data: lost, quiet: true, ..Default::default() });
            (self.shared.bell)();
        }
    }

    /// 調べている素材を数え直す
    fn count(&self, m: &Model) {
        *self.busy.lock().unwrap() = m.sources.values().filter_map(|s| Some((s.now.name.clone(), s.busy?))).min_by(|a, b| a.1.total_cmp(&b.1));
    }

    /// 曲に保存してある、この素材（空なら全体）のもの
    fn saved(&self, score: &Score, source: &str) -> Option<Arc<AraData>> {
        score.data.iter().filter(|d| d.source == source && self.factory.reads(&d.archive)).max_by_key(|d| d.archive == self.factory.archive()).cloned()
    }

    /// クリップを、鳴らす実体に入れる（`on`）・外す。その間は、処理を止める
    fn place(&self, m: &Model, list: &BTreeMap<(Key, u32), Vec<Ref>>, on: bool) {
        for ((k, lane), regions) in list {
            let Some(l) = m.lives.iter().find(|l| l.0 == *k && l.1 == *lane).and_then(|l| l.2.upgrade()) else { continue };
            let Some(b) = &l.ara else { continue };
            l.paused(|| {
                for r in regions {
                    if on {
                        call!(b.playback, ARAPlaybackRendererInterface::addPlaybackRegion, *r);
                    } else {
                        call!(b.playback, ARAPlaybackRendererInterface::removePlaybackRegion, *r);
                    }
                }
            });
        }
    }

    /// まだ入っていないクリップを、鳴らす実体に入れて、鳴らせるものの一覧を出す
    fn settle_in(&self, m: &mut Model) {
        let mut add: BTreeMap<(Key, u32), Vec<Ref>> = BTreeMap::new();
        for x in m.mods.values_mut().filter(|x| x.placed.is_none() && !x.region.is_null()) {
            let Some(to) = x.now.lane.map(|l| (x.now.track.clone(), l)) else { continue };
            if m.lives.iter().any(|l| l.0 == to.0 && l.1 == to.1 && l.2.strong_count() > 0) {
                add.entry(to.clone()).or_default().push(x.region);
                x.placed = Some(to);
            }
        }
        self.place(m, &add, true);
        self.publish(m);
    }

    fn publish(&self, m: &Model) {
        let mut v: HashMap<Key, HashMap<String, u32>> = m.seqs.iter().map(|s| (s.1.key.clone(), HashMap::new())).collect();
        for (id, x) in &m.mods {
            if let Some((k, lane)) = &x.placed {
                v.entry(k.clone()).or_default().insert(id.clone(), *lane);
            }
        }
        *self.placed.lock().unwrap() = v.into_iter().map(|(k, v)| (k, Arc::new(v))).collect();
    }

    /// 鳴らせるクリップと、その段
    pub fn placed(&self, k: &Key) -> Arc<HashMap<String, u32>> {
        self.placed.lock().unwrap().get(k).cloned().unwrap_or_default()
    }

    /// 作った実体をつなぐ（有効にする前に）
    pub fn attach(&self, l: &Arc<Live>) {
        let Some(b) = &l.ara else { return };
        let mut g = self.model.lock().unwrap();
        let m = &mut *g;
        // 同じ場所の前の実体が、まだ片付いていなければ、先に外す（入れてあったものは、新しい方に入れ直す）
        let at = (l.key.clone(), b.lane);
        let taken: Vec<Ref> = m.mods.values_mut().filter(|x| x.placed.as_ref() == Some(&at)).map(|x| { x.placed = None; x.region }).collect();
        if !taken.is_empty() {
            self.place(m, &BTreeMap::from([(at.clone(), taken)]), false);
        }
        for o in m.lives.iter().filter(|x| (&x.0, x.1) == (&at.0, at.1) && x.1 == 0).filter_map(|x| x.2.upgrade()) {
            if let (Some(b), Some(s)) = (&o.ara, m.seqs.iter().find(|s| s.1.key == at.0)) {
                call!(b.editor, ARAEditorRendererInterface::removeRegionSequence, s.0);
            }
        }
        m.lives.retain(|x| (&x.0, x.1) != (&at.0, at.1));
        m.lives.push((l.key.clone(), b.lane, Arc::downgrade(l)));
        if b.lane == 0
            && let Some(s) = m.seqs.iter().find(|s| s.1.key == l.key)
        {
            call!(b.editor, ARAEditorRendererInterface::addRegionSequence, s.0);
        }
        self.settle_in(m);
    }

    /// 保存してある中身を入れる。（中での名前, 今の名前）
    fn restore(&self, archive: &str, data: &str, whole: bool, source: Option<(&str, &str)>, clip: Option<(&str, &str)>) -> bool {
        if !self.factory.reads(archive) {
            return false;
        }
        let Some(data) = unpack(data) else { return false };
        let mut store = Store { data, id: c(archive) };
        let names = |x: Option<(&str, &str)>| x.map(|(a, b)| (c(if a.is_empty() { b } else { a }), c(b)));
        let (s, m) = (names(source), names(clip));
        let ptr = |x: &Option<(CString, CString)>| x.as_ref().map_or([null(); 2], |x| [x.0.as_ptr(), x.1.as_ptr()]);
        let (sp, mp) = (ptr(&s), ptr(&m));
        let list = |x: &Option<(CString, CString)>, p: &[Str; 2]| -> (ARASize, *const Str, *const Str) {
            match x {
                // 名前が同じなら、読み替えは要らない
                Some(x) => (1, &p[0], if x.0 == x.1 { null() } else { &p[1] }),
                None => (0, null(), null()),
            }
        };
        let (a, b) = (list(&s, &sp), list(&m, &mp));
        let f = ARARestoreObjectsFilter {
            structSize: ara_size!(ARARestoreObjectsFilter, audioModificationCurrentIDs),
            documentData: whole as ARABool,
            audioSourceIDsCount: a.0,
            audioSourceArchiveIDs: a.1,
            audioSourceCurrentIDs: a.2,
            audioModificationIDsCount: b.0,
            audioModificationArchiveIDs: b.1,
            audioModificationCurrentIDs: b.2,
        };
        call!(self.dc, Dc::restoreObjectsFromArchive, &mut store as *mut Store as Ref, &f).is_some_and(|r| r != kARAFalse)
    }

    /// 中身を取り出す
    fn store(&self, whole: bool, source: Option<Ref>, clip: Option<Ref>) -> Option<String> {
        let mut store = Store { data: Vec::new(), id: c(&self.factory.archive()) };
        let list = |x: &Option<Ref>| x.as_ref().map_or((0, null()), |r| (1, r as *const Ref));
        let ((an, a), (bn, b)) = (list(&source), list(&clip));
        let f = ARAStoreObjectsFilter { structSize: ara_size!(ARAStoreObjectsFilter, audioModificationRefs), documentData: whole as ARABool, audioSourceRefsCount: an, audioSourceRefs: a, audioModificationRefsCount: bn, audioModificationRefs: b };
        call!(self.dc, Dc::storeObjectsToArchive, &mut store as *mut Store as Ref, &f).filter(|r| *r != kARAFalse)?;
        pack(&store.data)
    }

    /// 届いた知らせを、素材とクリップに付ける
    fn hear(&self, m: &mut Model) {
        let told = std::mem::take(&mut *self.shared.told.lock().unwrap());
        if told.is_empty() {
            return;
        }
        let now = Instant::now();
        // 調べ終わったのと同じ回に来た変化は、利用者の編集ではない
        let mut done: HashSet<String> = HashSet::new();
        for t in &told {
            match t {
                Told::Progress(id, state, v) => {
                    if let Some((k, s)) = m.sources.iter_mut().find(|x| x.1.id == *id) {
                        s.busy = (*state != kARAAnalysisProgressCompleted).then_some(v.clamp(0.0, 1.0));
                        // 調べている途中の割合と同じ回に来たものは、利用者の編集
                        if *state != kARAAnalysisProgressUpdated {
                            done.insert(k.clone());
                        }
                    }
                }
                Told::Source(id) => {
                    if let Some((k, s)) = m.sources.iter_mut().find(|x| x.1.id == *id) {
                        let first = !self.known.lock().unwrap().data.contains_key(k);
                        s.quiet = first && (s.touched.is_none() || s.quiet);
                        s.touched = Some(now);
                        done.insert(k.clone());
                    }
                }
                Told::Data => m.data_touched = Some(now),
                Told::Clip(_) => {}
            }
        }
        for id in told.iter().filter_map(|t| if let Told::Clip(id) = t { Some(*id) } else { None }) {
            if let Some((k, x)) = m.mods.iter_mut().find(|x| x.1.id == id) {
                // まだ何も編集していないクリップの、調べ終わっただけの変化は、書き戻さない
                let plain = self.known.lock().unwrap().clips.get(k).is_none_or(Option::is_none);
                if !(plain && done.contains(&x.now.source)) {
                    x.touched = Some(now);
                }
            }
        }
        // 調べ直した素材の編集は、入れてあるものも取り直す
        for x in m.mods.values_mut().filter(|x| done.contains(&x.now.source)) {
            let edited = self.known.lock().unwrap().clips.get(&x.now.id).is_some_and(Option::is_some);
            let settled = m.sources.get(&x.now.source).is_some_and(|s| s.touched.is_some());
            if edited && settled {
                x.touched = Some(now);
            }
        }
        self.count(m);
    }

    /// 触り終わったものを取り出す（`now` なら、触っている途中のものも）
    fn capture(&self, m: &mut Model, now: bool) -> Option<AraNews> {
        let calm = |t: &Option<Instant>| t.is_some_and(|t| now || t.elapsed() > CALM);
        // 1 つでも触っている途中なら、まとめて待つ
        let list: Vec<&Option<Instant>> = m.mods.values().map(|x| &x.touched).chain(m.sources.values().map(|x| &x.touched)).chain([&m.data_touched]).filter(|t| t.is_some()).collect();
        if list.is_empty() || !list.iter().all(|t| calm(t)) {
            return None;
        }
        let (archive, mut news) = (self.factory.archive(), AraNews { quiet: true, ..Default::default() });
        // 取り出せなかったものは、少し待って、もう一度
        let (mut failed, retry) = (None, (m.fails < 3).then(Instant::now));
        for (id, s) in &mut m.sources {
            if s.touched.take().is_none() {
                continue;
            }
            news.quiet &= s.quiet;
            let data = self.store(false, Some(s.r), None);
            if data.is_none() {
                (failed, s.touched) = (Some(s.now.name.clone()), retry);
            }
            if let Some(data) = data {
                news.data.push(Arc::new(AraData { archive: archive.clone(), source: id.clone(), name: id.clone(), stamp: s.stamp.clone(), data, ..Default::default() }));
            }
        }
        for (id, x) in &mut m.mods {
            if x.touched.take().is_none() {
                continue;
            }
            let data = self.store(false, None, Some(x.r));
            if data.is_none() {
                (failed, x.touched) = (Some(x.now.name.clone()), retry);
            }
            if let Some(data) = data {
                news.quiet = false;
                news.clips.push((id.clone(), Arc::new(AraEdit { archive: archive.clone(), source: x.now.source.clone(), name: id.clone(), data, ..Default::default() })));
            }
        }
        m.data_touched = None;
        match failed {
            Some(name) => {
                if now || retry.is_none() {
                    self.problems.lock().unwrap().push(tf!("「{name}」の編集を、プラグインから受け取れませんでした。まだ曲に入っていません"));
                    (self.shared.bell)();
                }
                m.fails = if retry.is_some() { m.fails + 1 } else { 0 };
            }
            None => m.fails = 0,
        }
        if let Some(data) = self.store(true, None, None) {
            news.data.push(Arc::new(AraData { archive, data, ..Default::default() }));
        }
        let k = self.known.lock().unwrap();
        news.data.retain(|d| k.data.get(&d.source).is_none_or(|o| **o != **d));
        news.clips.retain(|(id, e)| k.clips.get(id).is_none_or(|o| o.as_deref().is_none_or(|o| (&o.archive, &o.data) != (&e.archive, &e.data))));
        (!news.data.is_empty() || !news.clips.is_empty()).then_some(news)
    }

    /// 定期に
    pub fn tick(&self, offline: bool) {
        let mut g = self.model.lock().unwrap();
        let m = &mut *g;
        if m.told.is_some_and(|t| t.elapsed() < LISTEN) {
            return;
        }
        m.told = Some(Instant::now());
        call!(self.dc, Dc::notifyModelUpdates);
        self.hear(m);
        if !offline {
            self.push(m, false);
        }
    }

    /// 触っている途中のものも、すぐに取り出す（保存・書き出しの前）
    pub fn settle(&self) {
        let mut g = self.model.lock().unwrap();
        call!(self.dc, Dc::notifyModelUpdates);
        self.hear(&mut g);
        self.push(&mut g, true);
    }

    fn push(&self, m: &mut Model, now: bool) {
        if let Some(n) = self.capture(m, now) {
            self.news.lock().unwrap().push(n);
            (self.shared.bell)();
        }
    }

    /// 曲に書き戻すものを受け取る。曲と同じものとして覚える（次に曲を渡されたとき、入れ直さないように）
    pub fn drain(&self) -> Vec<AraNews> {
        let v: Vec<AraNews> = std::mem::take(&mut *self.news.lock().unwrap()).into_iter().filter(|n| !n.clips.is_empty() || !n.data.is_empty()).collect();
        let mut k = self.known.lock().unwrap();
        for n in &v {
            for (id, e) in &n.clips {
                if let Some(x) = k.clips.get_mut(id) {
                    *x = Some(e.clone());
                }
            }
            k.data.extend(n.data.iter().map(|d| (d.source.clone(), d.clone())));
        }
        v
    }

    /// 画面に、選んでいるクリップを伝える（なければトラックを）
    pub fn select(&self, l: &Live, s: &Selection) {
        let Some(b) = &l.ara else { return };
        let m = self.model.lock().unwrap();
        let regions: Vec<Ref> = s.clips.iter().filter_map(|id| m.mods.get(id)).filter(|x| x.now.track == l.key).map(|x| x.region).collect();
        let seqs: Vec<Ref> = m.seqs.iter().filter(|x| x.1.key == l.key && regions.is_empty()).map(|x| x.0).collect();
        let range = s.range.map(|(a, b)| ARAContentTimeRange { start: a, duration: b - a });
        let list = |v: &[Ref]| if v.is_empty() { null() } else { v.as_ptr() };
        let v = ARAViewSelection { structSize: ara_size!(ARAViewSelection, timeRange), playbackRegionRefsCount: regions.len(), playbackRegionRefs: list(&regions), regionSequenceRefsCount: seqs.len(), regionSequenceRefs: list(&seqs), timeRange: range.as_ref().map_or(null(), |r| r) };
        drop(m);
        call!(b.view, ARAEditorViewInterface::notifySelection, &v);
    }

    /// このトラックに、選んでいるクリップがあるか
    pub fn holds(&self, l: &Live, s: &Selection) -> bool {
        let m = self.model.lock().unwrap();
        s.clips.iter().filter_map(|id| m.mods.get(id)).any(|x| x.now.track == l.key)
    }

    /// クリップの音符（編集したあとの高さと長さで）。プラグインがまだ調べていなければ、頼んで None
    pub fn notes(&self, clip: &str) -> Option<Vec<AraNote>> {
        let m = self.model.lock().unwrap();
        let x = m.mods.get(clip)?;
        let source = m.sources.get(&x.now.source)?.r;
        let kind = kARAContentTypeNotes;
        if call!(self.dc, Dc::isPlaybackRegionContentAvailable, x.region, kind).unwrap_or(kARAFalse) == kARAFalse {
            if call!(self.dc, Dc::isAudioSourceContentAnalysisIncomplete, source, kind).unwrap_or(kARAFalse) != kARAFalse {
                call!(self.dc, Dc::requestAudioSourceContentAnalysis, source, 1, &kind);
            }
            return None;
        }
        let r = call!(self.dc, Dc::createPlaybackRegionContentReader, x.region, kind, null()).filter(|r| !r.is_null())?;
        let n = call!(self.dc, Dc::getContentReaderEventCount, r).unwrap_or(0).max(0);
        let v = (0..n)
            .filter_map(|i| {
                let p = call!(self.dc, Dc::getContentReaderDataForEvent, r, i)? as *const ARAContentNote;
                if p.is_null() {
                    return None;
                }
                let e = unsafe { p.read_unaligned() };
                let (hz, key) = (e.frequency as f64, e.pitchNumber);
                let pitch = (0..=127).contains(&key).then(|| (key as u8, if hz > 0.0 { (1200.0 * (hz / 440.0).log2() - (key - 69) as f64 * 100.0).clamp(-100.0, 100.0) as f32 } else { 0.0 }));
                Some(AraNote { at: e.startPosition, len: e.noteDuration, pitch, volume: e.volume.clamp(0.0, 1.0) })
            })
            .collect();
        call!(self.dc, Dc::destroyContentReader, r);
        Some(v)
    }

    /// 調べている素材の名前と割合
    pub fn busy(&self) -> Option<(String, f32)> {
        self.busy.lock().unwrap().clone()
    }

    pub fn problems(&self) -> Vec<String> {
        std::mem::take(&mut *self.problems.lock().unwrap())
    }
}

impl Drop for Doc {
    fn drop(&mut self) {
        let m = std::mem::take(&mut *self.model.lock().unwrap());
        for x in m.sources.values() {
            call!(self.dc, Dc::enableAudioSourceSamplesAccess, x.r, kARAFalse);
        }
        call!(self.dc, Dc::beginEditing);
        for x in m.mods.values() {
            call!(self.dc, Dc::destroyPlaybackRegion, x.region);
            call!(self.dc, Dc::destroyAudioModification, x.r);
        }
        for x in m.sources.values() {
            call!(self.dc, Dc::destroyAudioSource, x.r);
        }
        for s in &m.seqs {
            call!(self.dc, Dc::destroyRegionSequence, s.0);
        }
        if let Some(r) = m.music {
            call!(self.dc, Dc::destroyMusicalContext, r);
        }
        call!(self.dc, Dc::endEditing);
        call!(self.dc, Dc::destroyDocumentController);
        super::ALIVE.fetch_sub(1, Ordering::AcqRel);
    }
}

// ---------------------------------------------------------------------------
// 実体とのつながり
// ---------------------------------------------------------------------------

/// 文書につないだ実体の、役ごとの口
pub(crate) struct Bound {
    pub doc: Arc<Doc>,
    /// 鳴らす段（0 は、画面も受け持つ）
    pub lane: u32,
    playback: (Ref, *const ARAPlaybackRendererInterface),
    editor: (Ref, *const ARAEditorRendererInterface),
    view: (Ref, *const ARAEditorViewInterface),
}
// SAFETY: 口を呼ぶのは、メインのスレッドだけ
unsafe impl Send for Bound {}
unsafe impl Sync for Bound {}

const KNOWN: i32 = kARAPlaybackRendererRole | kARAEditorRendererRole | kARAEditorViewRole;

impl Bound {
    fn new(doc: Arc<Doc>, lane: u32, p: *const ARAPlugInExtensionInstance) -> Result<Bound> {
        if p.is_null() || get!(p, playbackRendererInterface).is_null() {
            return Err(tr!("プラグインを、ARA2 の文書につなげませんでした").into());
        }
        // 頼んでいない役の口は、使わない
        let editor = if lane == 0 { (get!(p, editorRendererRef), get!(p, editorRendererInterface)) } else { (null_mut(), null()) };
        let view = if lane == 0 { (get!(p, editorViewRef), get!(p, editorViewInterface)) } else { (null_mut(), null()) };
        Ok(Bound { doc, lane, playback: (get!(p, playbackRendererRef), get!(p, playbackRendererInterface)), editor, view })
    }

    fn roles(lane: u32) -> i32 {
        if lane == 0 { KNOWN } else { kARAPlaybackRendererRole }
    }

    /// VST3 の実体（初期化したばかりのもの）をつなぐ
    pub fn vst3(component: *mut c_void, doc: Arc<Doc>, lane: u32) -> Result<Bound> {
        // SAFETY: 生きている実体の、公開されている口を呼ぶ
        let p = unsafe {
            match crate::vst3::query(component, &vst3::IID_IPlugInEntryPoint2) {
                Some(e) => {
                    let p = (crate::vst3_abi::vtbl::<vst3::IPlugInEntryPoint2Vtbl>(e).bindToDocumentControllerWithRoles)(e, doc.dc.0, KNOWN, Bound::roles(lane));
                    crate::vst3::rel(e);
                    p
                }
                None => null(),
            }
        };
        Bound::new(doc, lane, p)
    }

    pub fn clap(i: &crate::clap::Instance, doc: Arc<Doc>, lane: u32) -> Result<Bound> {
        let p = clap_ext(i).and_then(|x| unsafe { (*x).bind_to_document_controller }).map_or(null(), |f| unsafe { f(i.p, doc.dc.0, KNOWN, Bound::roles(lane)) });
        Bound::new(doc, lane, p)
    }
}

/// メインのスレッドで落とす
pub(crate) fn drop_docs(v: Vec<Arc<Doc>>) {
    if !v.is_empty() && !desk::here() {
        desk::post(move || drop(v));
    }
}
