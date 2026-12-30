//! 試験用の ARA2 のプラグイン: クリップごとに音量（`edit` で変える。利用者の編集の代わり）を持ち、素材をまるごと読んで鳴らす。
//! 「調べた結果」は、素材のいちばん大きい値。VST3 の「Test Voice 3」と、画面つきの CLAP の「Test Voice」の、2 つの形で使う。
//! 決まりに合わない呼び方（編集の外での追加・使っている素材を消す・有効な間のクリップの出し入れなど）は、`tone::WRONG` に残す
#![allow(non_upper_case_globals, non_snake_case, unused_unsafe)]

use crate::ara_abi::*;
use crate::ara_size;
use crate::clap_abi::*;
use crate::tone::wrong;
use crate::vst3_abi::*;
use std::ffi::{CStr, c_char, c_void};
use std::ptr::{addr_of, null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{JoinHandle, ThreadId};

pub const VOICE: TUID = *b"LemonTestVoice3\0";
pub const VOICE_ID: &str = "jp.lemonkaju.test.voice";
/// 鳴らすときの遅れ（サンプル）
pub const LAG: usize = 48;

/// 調べた回数（保存した結果を入れれば、調べ直さない）
pub static STUDIED: AtomicU32 = AtomicU32::new(0);
/// 画面で選ばれているもの（クリップの名前。なければ「トラック:名前」）
pub static SELECTED: Mutex<Vec<String>> = Mutex::new(Vec::new());
/// 編集の画面の、試しの音（0.125 の直流）
pub static PREVIEW: AtomicBool = AtomicBool::new(false);
/// 受け取った曲の情報
pub static MUSIC: Mutex<String> = Mutex::new(String::new());
/// 今ある文書
static DOCS: Mutex<Vec<usize>> = Mutex::new(Vec::new());
static MAIN: Mutex<Option<ThreadId>> = Mutex::new(None);

macro_rules! get {
    ($p:expr, $f:ident) => {
        unsafe { addr_of!((*$p).$f).read_unaligned() }
    };
}
/// ホストの関数を呼ぶ
macro_rules! host {
    ($d:expr, $r:ident, $i:ident, $f:ident $(, $a:expr)*) => {{
        let (r, i) = (get!($d.host, $r), get!($d.host, $i));
        let f = get!(i, $f).expect("ホストの関数");
        unsafe { f(r $(, $a)*) }
    }};
}

fn text(p: Str) -> String {
    if p.is_null() { String::new() } else { unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned() }
}

struct Src {
    host: Ref,
    id: String,
    len: i64,
    rate: f64,
    channels: usize,
    access: bool,
    level: Arc<Mutex<Option<f64>>>,
    cache: Arc<Mutex<Option<Vec<Vec<f64>>>>>,
    work: Option<JoinHandle<()>>,
    stop: Arc<AtomicBool>,
    told: bool,
    mods: usize,
}
struct Clip {
    host: Ref,
    id: String,
    src: *mut Src,
    gain: f64,
    touched: bool,
    regions: usize,
}
struct Seq {
    name: String,
    regions: usize,
    editors: usize,
}
#[derive(Clone)]
struct Region {
    clip: *mut Clip,
    seq: *mut Seq,
    name: String,
    from: f64,
    secs: f64,
    at: f64,
    len: f64,
}
struct Reg {
    now: Mutex<Region>,
    holders: usize,
}

struct Doc {
    host: *const ARADocumentControllerHostInstance,
    instance: ARADocumentControllerInstance,
    editing: bool,
    music: usize,
    music_new: Option<Ref>,
    sources: Vec<*mut Src>,
    clips: Vec<*mut Clip>,
    regions: Vec<*mut Reg>,
    seqs: Vec<*mut Seq>,
    custom: u32,
    notes: Vec<Box<Vec<ARAContentNote>>>,
}

fn doc<'a>(r: Ref) -> &'a mut Doc {
    if *MAIN.lock().unwrap() != Some(std::thread::current().id()) {
        wrong("ARA: 文書の関数のスレッドが違う");
    }
    unsafe { &mut *(r as *mut Doc) }
}
fn graph<'a>(r: Ref, what: &str) -> &'a mut Doc {
    let d = doc(r);
    if !d.editing {
        wrong(&format!("ARA: 編集の外で {what}"));
    }
    d
}
fn drop_ref<T>(v: &mut Vec<*mut T>, r: Ref, what: &str) -> Option<Box<T>> {
    let Some(i) = v.iter().position(|x| *x as Ref == r) else {
        wrong(&format!("ARA: ない {what} を消した"));
        return None;
    };
    Some(unsafe { Box::from_raw(v.swap_remove(i)) })
}

/// 利用者が画面でクリップの編集を変えたことにする
pub fn edit(clip: &str, gain: f64) -> bool {
    let mut hit = false;
    for d in DOCS.lock().unwrap().iter() {
        let d = unsafe { &mut *(*d as *mut Doc) };
        for c in &d.clips {
            let c = unsafe { &mut **c };
            if c.id == clip {
                (c.gain, c.touched, hit) = (gain, true, true);
            }
        }
    }
    hit
}

/// クリップの編集の今（文書ごと）
pub fn gains(clip: &str) -> Vec<f64> {
    DOCS.lock().unwrap().iter().flat_map(|d| unsafe { &*(*d as *const Doc) }.clips.iter()).map(|c| unsafe { &**c }).filter(|c| c.id == clip).map(|c| c.gain).collect()
}

/// 素材ごとの、調べた結果
pub fn levels() -> Vec<(String, Option<f64>)> {
    DOCS.lock().unwrap().iter().flat_map(|d| unsafe { &*(*d as *const Doc) }.sources.iter()).map(|s| unsafe { &**s }).map(|s| (s.id.clone(), *s.level.lock().unwrap())).collect()
}

/// 画面の再生・停止・移動のボタン（ほかのスレッドから呼んでもよい）
pub fn press(play: bool, at: f64) {
    let d = unsafe { &*(DOCS.lock().unwrap()[0] as *const Doc) };
    let (r, i) = (get!(d.host, playbackControllerHostRef), get!(d.host, playbackControllerInterface));
    unsafe {
        get!(i, requestSetPlaybackPosition).unwrap()(r, at);
        if play { get!(i, requestStartPlayback).unwrap()(r) } else { get!(i, requestStopPlayback).unwrap()(r) }
        get!(i, requestSetCycleRange).unwrap()(r, 1.0, 2.5);
        get!(i, requestEnableCycle).unwrap()(r, kARATrue);
    }
}

// --- 文書 ---

unsafe extern "C" fn d_destroy(r: Ref) {
    let d = doc(r);
    if d.music + d.sources.len() + d.clips.len() + d.regions.len() + d.seqs.len() > 0 {
        wrong("ARA: 中身の残っている文書を消した");
    }
    DOCS.lock().unwrap().retain(|x| *x != r as usize);
    drop(unsafe { Box::from_raw(r as *mut Doc) });
}
unsafe extern "C" fn d_factory(_: Ref) -> *const ARAFactory {
    &FACTORY.0
}
unsafe extern "C" fn d_begin(r: Ref) {
    let d = doc(r);
    if d.editing {
        wrong("ARA: beginEditing が 2 度");
    }
    d.editing = true;
}
unsafe extern "C" fn d_end(r: Ref) {
    let d = graph(r, "endEditing");
    d.editing = false;
    if let Some(m) = d.music_new.take() {
        read_music(d, m);
    }
}
fn read_music(d: &Doc, m: Ref) {
    let mut s = String::new();
    for kind in [kARAContentTypeTempoEntries, kARAContentTypeBarSignatures, kARAContentTypeKeySignatures, kARAContentTypeSheetChords, kARAContentTypeStaticTuning] {
        if host!(d, contentAccessControllerHostRef, contentAccessControllerInterface, isMusicalContextContentAvailable, m, kind) == kARAFalse {
            continue;
        }
        let r = host!(d, contentAccessControllerHostRef, contentAccessControllerInterface, createMusicalContextContentReader, m, kind, null());
        let n = host!(d, contentAccessControllerHostRef, contentAccessControllerInterface, getContentReaderEventCount, r);
        for i in 0..n {
            let p = host!(d, contentAccessControllerHostRef, contentAccessControllerInterface, getContentReaderDataForEvent, r, i);
            s += &match kind {
                kARAContentTypeTempoEntries => { let e = unsafe { (p as *const ARAContentTempoEntry).read_unaligned() }; format!("t{:.3}={:.3} ", { e.timePosition }, { e.quarterPosition }) }
                kARAContentTypeBarSignatures => { let e = unsafe { (p as *const ARAContentBarSignature).read_unaligned() }; format!("b{}/{}@{:.3} ", { e.numerator }, { e.denominator }, { e.position }) }
                kARAContentTypeKeySignatures => { let e = unsafe { (p as *const ARAContentKeySignature).read_unaligned() }; format!("k{}:{}:{}@{:.3} ", { e.root }, e.intervals.iter().filter(|x| **x != 0).count(), text(e.name), { e.position }) }
                kARAContentTypeSheetChords => { let e = unsafe { (p as *const ARAContentChord).read_unaligned() }; format!("c{}/{}:{:?}:{}@{:.3} ", { e.root }, { e.bass }, { e.intervals }, text(e.name), { e.position }) }
                _ => { let e = unsafe { (p as *const ARAContentTuning).read_unaligned() }; format!("a{:.1} ", { e.concertPitchFrequency }) }
            };
        }
        host!(d, contentAccessControllerHostRef, contentAccessControllerInterface, destroyContentReader, r);
    }
    *MUSIC.lock().unwrap() = s.trim().to_string();
}
unsafe extern "C" fn d_notify(r: Ref) {
    let d = doc(r);
    if d.editing {
        wrong("ARA: 編集の間に notifyModelUpdates");
    }
    for s in d.sources.clone() {
        let s = unsafe { &mut *s };
        if !s.told && s.work.as_ref().is_some_and(|w| w.is_finished()) && s.level.lock().unwrap().is_some() {
            s.told = true;
            for (state, v) in [(kARAAnalysisProgressStarted, 0.0), (kARAAnalysisProgressUpdated, 0.5), (kARAAnalysisProgressCompleted, 1.0)] {
                host!(d, modelUpdateControllerHostRef, modelUpdateControllerInterface, notifyAudioSourceAnalysisProgress, s.host, state, v);
            }
            host!(d, modelUpdateControllerHostRef, modelUpdateControllerInterface, notifyAudioSourceContentChanged, s.host, null(), 0);
            // 調べ終わると、何も編集していないクリップの中身も変わる
            for c in d.clips.iter().map(|c| unsafe { &**c }).filter(|c| std::ptr::eq(c.src, s)) {
                host!(d, modelUpdateControllerHostRef, modelUpdateControllerInterface, notifyAudioModificationContentChanged, c.host, null(), 0);
            }
        }
    }
    for c in d.clips.clone() {
        let c = unsafe { &mut *c };
        if std::mem::take(&mut c.touched) {
            host!(d, modelUpdateControllerHostRef, modelUpdateControllerInterface, notifyAudioModificationContentChanged, c.host, null(), 0);
        }
    }
}
unsafe extern "C" fn d_no1(_: Ref, _: Ref) -> ARABool {
    wrong("ARA: 前の版の保存の関数を呼んだ");
    kARAFalse
}
unsafe extern "C" fn d_name(r: Ref, p: *const ARADocumentProperties) {
    graph(r, "updateDocumentProperties");
    let _ = text(get!(p, name));
}
unsafe extern "C" fn m_new(r: Ref, h: Ref, _: *const ARAMusicalContextProperties) -> Ref {
    let d = graph(r, "createMusicalContext");
    d.music += 1;
    d.music_new = Some(h);
    Box::into_raw(Box::new(h)) as Ref
}
unsafe extern "C" fn m_props(r: Ref, _: Ref, _: *const ARAMusicalContextProperties) {
    graph(r, "updateMusicalContextProperties");
}
unsafe extern "C" fn m_content(r: Ref, m: Ref, _: *const ARAContentTimeRange, _: i32) {
    graph(r, "updateMusicalContextContent").music_new = Some(unsafe { *(m as *const Ref) });
}
unsafe extern "C" fn m_destroy(r: Ref, m: Ref) {
    graph(r, "destroyMusicalContext").music -= 1;
    drop(unsafe { Box::from_raw(m as *mut Ref) });
}

fn source_props(s: &mut Src, p: *const ARAAudioSourceProperties) {
    let new = (get!(p, sampleCount), get!(p, sampleRate), get!(p, channelCount) as usize);
    if s.access && new != (s.len, s.rate, s.channels) {
        wrong("ARA: 読めるままで、素材の形を変えた");
    }
    (s.len, s.rate, s.channels) = new;
    s.id = text(get!(p, persistentID));
}
unsafe extern "C" fn s_new(r: Ref, h: Ref, p: *const ARAAudioSourceProperties) -> Ref {
    let d = graph(r, "createAudioSource");
    let mut s = Box::new(Src { host: h, id: String::new(), len: 0, rate: 0.0, channels: 0, access: false, level: Default::default(), cache: Default::default(), work: None, stop: Default::default(), told: false, mods: 0 });
    source_props(&mut s, p);
    if d.sources.iter().any(|x| unsafe { &**x }.id == s.id) {
        wrong("ARA: 同じ名前の素材");
    }
    let s = Box::into_raw(s);
    d.sources.push(s);
    s as Ref
}
unsafe extern "C" fn s_props(r: Ref, s: Ref, p: *const ARAAudioSourceProperties) {
    graph(r, "updateAudioSourceProperties");
    source_props(unsafe { &mut *(s as *mut Src) }, p);
}
unsafe extern "C" fn s_content(r: Ref, s: Ref, _: *const ARAContentTimeRange, _: i32) {
    graph(r, "updateAudioSourceContent");
    let s = unsafe { &mut *(s as *mut Src) };
    // 調べ直す
    *s.level.lock().unwrap() = None;
    *s.cache.lock().unwrap() = None;
    s.told = false;
}
fn quiet(s: &mut Src) {
    s.stop.store(true, Ordering::Relaxed);
    if let Some(w) = s.work.take() {
        let _ = w.join();
    }
}
struct Loan(usize, usize);
unsafe extern "C" fn s_access(r: Ref, s: Ref, on: ARABool) {
    let d = doc(r);
    let s = unsafe { &mut *(s as *mut Src) };
    quiet(s);
    s.access = on != kARAFalse;
    if !s.access {
        return;
    }
    s.stop = Default::default();
    let (level, cache, stop, n, ch, loan) = (s.level.clone(), s.cache.clone(), s.stop.clone(), s.len, s.channels, Loan(d.host as usize, s.host as usize));
    let known = level.lock().unwrap().is_some();
    if known {
        s.told = true;
    }
    s.work = Some(std::thread::spawn(move || {
        let loan = loan;
        let h = loan.0 as *const ARADocumentControllerHostInstance;
        let (hr, hi) = (get!(h, audioAccessControllerHostRef), get!(h, audioAccessControllerInterface));
        // 全体を 64-bit で、はじめの少しは 32-bit でも読む
        let mut all: Vec<Vec<f64>> = vec![vec![0.0; n as usize]; ch];
        unsafe {
            let open = |wide| get!(hi, createAudioReaderForSource).unwrap()(hr, loan.1 as Ref, wide);
            let read = get!(hi, readAudioSamples).unwrap();
            let r = open(kARATrue);
            let mut at = 0;
            while at < n && !stop.load(Ordering::Relaxed) {
                let k = (n - at).min(10_000);
                let to: Vec<*mut c_void> = all.iter_mut().map(|c| c[at as usize..].as_mut_ptr() as *mut c_void).collect();
                if read(hr, r, at, k, to.as_ptr()) == kARAFalse {
                    wrong("ARA: 素材を読めない");
                }
                at += k;
            }
            get!(hi, destroyAudioReader).unwrap()(hr, r);
            // 途中でやめた（混み合っていると、読み始める前に閉じられることがある）。読んでいない所と比べない
            if stop.load(Ordering::Relaxed) {
                return;
            }
            let r = open(kARAFalse);
            // 範囲の外は無音
            let mut few = vec![vec![9f32; 100]; ch];
            let to: Vec<*mut c_void> = few.iter_mut().map(|c| c.as_mut_ptr() as *mut c_void).collect();
            read(hr, r, -50, 100, to.as_ptr());
            for (f, a) in few.iter().zip(&all) {
                if f[..50].iter().any(|v| *v != 0.0) || f[50..].iter().zip(a).any(|(x, y)| *x != *y as f32) {
                    wrong("ARA: 32-bit で読んだ音が違う");
                }
            }
            get!(hi, destroyAudioReader).unwrap()(hr, r);
        }
        if stop.load(Ordering::Relaxed) {
            return;
        }
        if !known {
            STUDIED.fetch_add(1, Ordering::Relaxed);
            *level.lock().unwrap() = Some(all.iter().flatten().fold(0.0, |m, v| f64::max(m, v.abs())));
        }
        *cache.lock().unwrap() = Some(all);
    }));
}
unsafe extern "C" fn s_undo(_: Ref, _: Ref, _: ARABool) {}
unsafe extern "C" fn s_destroy(r: Ref, s: Ref) {
    let d = graph(r, "destroyAudioSource");
    if let Some(mut s) = drop_ref(&mut d.sources, s, "素材") {
        if s.mods > 0 || s.access {
            wrong("ARA: 使っている素材を消した");
        }
        quiet(&mut s);
    }
}

unsafe extern "C" fn c_new(r: Ref, s: Ref, h: Ref, p: *const ARAAudioModificationProperties) -> Ref {
    let d = graph(r, "createAudioModification");
    let src = s as *mut Src;
    unsafe { &mut *src }.mods += 1;
    let id = text(get!(p, persistentID));
    if d.clips.iter().any(|x| unsafe { &**x }.id == id) {
        wrong("ARA: 同じ名前のクリップ");
    }
    let c = Box::into_raw(Box::new(Clip { host: h, id, src, gain: 1.0, touched: false, regions: 0 }));
    d.clips.push(c);
    c as Ref
}
unsafe extern "C" fn c_props(r: Ref, _: Ref, _: *const ARAAudioModificationProperties) {
    graph(r, "updateAudioModificationProperties");
}
unsafe extern "C" fn c_destroy(r: Ref, c: Ref) {
    let d = graph(r, "destroyAudioModification");
    if let Some(c) = drop_ref(&mut d.clips, c, "クリップ") {
        if c.regions > 0 {
            wrong("ARA: 鳴らす範囲のあるクリップを消した");
        }
        unsafe { &mut *c.src }.mods -= 1;
    }
}

fn region(p: *const ARAPlaybackRegionProperties, clip: *mut Clip) -> Region {
    let flags = get!(p, transformationFlags);
    let len = get!(p, durationInPlaybackTime);
    let secs = get!(p, durationInModificationTime);
    if flags & kARAPlaybackTransformationTimestretch == 0 && (secs - len).abs() > 1e-9 || flags & !kARAPlaybackTransformationTimestretch != 0 {
        wrong("ARA: 使えない伸び縮み");
    }
    let seq = get!(p, regionSequenceRef) as *mut Seq;
    if seq.is_null() {
        wrong("ARA: トラックのないクリップ");
    } else {
        unsafe { &mut *seq }.regions += 1;
    }
    Region { clip, seq, name: text(get!(p, name)), from: get!(p, startInModificationTime), secs, at: get!(p, startInPlaybackTime), len }
}
unsafe extern "C" fn r_new(r: Ref, c: Ref, _: Ref, p: *const ARAPlaybackRegionProperties) -> Ref {
    let d = graph(r, "createPlaybackRegion");
    unsafe { &mut *(c as *mut Clip) }.regions += 1;
    let x = Box::into_raw(Box::new(Reg { now: Mutex::new(region(p, c as *mut Clip)), holders: 0 }));
    d.regions.push(x);
    x as Ref
}
unsafe extern "C" fn r_props(r: Ref, x: Ref, p: *const ARAPlaybackRegionProperties) {
    graph(r, "updatePlaybackRegionProperties");
    let mut n = unsafe { &*(x as *mut Reg) }.now.lock().unwrap();
    unsafe { &mut *n.seq }.regions -= 1;
    *n = region(p, n.clip);
}
unsafe extern "C" fn r_destroy(r: Ref, x: Ref) {
    let d = graph(r, "destroyPlaybackRegion");
    if let Some(x) = drop_ref(&mut d.regions, x, "範囲") {
        if x.holders > 0 {
            wrong("ARA: 鳴らしている範囲を消した");
        }
        let n = x.now.lock().unwrap().clone();
        unsafe {
            (*n.clip).regions -= 1;
            (*n.seq).regions -= 1;
        }
    }
}
unsafe extern "C" fn q_new(r: Ref, _: Ref, p: *const ARARegionSequenceProperties) -> Ref {
    let d = graph(r, "createRegionSequence");
    let s = Box::into_raw(Box::new(Seq { name: text(get!(p, name)), regions: 0, editors: 0 }));
    d.seqs.push(s);
    s as Ref
}
unsafe extern "C" fn q_props(r: Ref, s: Ref, p: *const ARARegionSequenceProperties) {
    graph(r, "updateRegionSequenceProperties");
    unsafe { &mut *(s as *mut Seq) }.name = text(get!(p, name));
}
unsafe extern "C" fn q_destroy(r: Ref, s: Ref) {
    let d = graph(r, "destroyRegionSequence");
    if let Some(s) = drop_ref(&mut d.seqs, s, "トラック") {
        if s.regions > 0 || s.editors > 0 {
            wrong("ARA: 使っているトラックを消した");
        }
    }
}

unsafe extern "C" fn k_no(_: Ref, _: Ref, _: i32) -> ARABool {
    kARAFalse
}
unsafe extern "C" fn k_grade(_: Ref, _: Ref, _: i32) -> i32 {
    0
}
unsafe extern "C" fn k_want(_: Ref, _: Ref, _: ARASize, _: *const i32) {}
unsafe extern "C" fn k_none(_: Ref, _: Ref, _: i32, _: *const ARAContentTimeRange) -> Ref {
    null_mut()
}
unsafe extern "C" fn k_region(_: Ref, x: Ref, kind: i32) -> ARABool {
    let c = unsafe { &*(*(x as *const Reg)).now.lock().unwrap().clip };
    let known = unsafe { &*c.src }.level.lock().unwrap().is_some();
    (kind == kARAContentTypeNotes && known) as ARABool
}
/// 音符は 1 つ: クリップの頭から 0.1 秒の所に、音量の分だけ高い C4
unsafe extern "C" fn k_open(r: Ref, x: Ref, _: i32, _: *const ARAContentTimeRange) -> Ref {
    let d = doc(r);
    let n = unsafe { &*(x as *const Reg) }.now.lock().unwrap().clone();
    let key = 60 + (12.0 * unsafe { &*n.clip }.gain.log2()).round() as i32;
    let hz = 440.0 * ((key as f64 + 0.25 - 69.0) / 12.0).exp2();
    let v = Box::new(vec![ARAContentNote { frequency: hz as f32, pitchNumber: key, volume: 0.5, startPosition: n.at + 0.1, attackDuration: 0.0, noteDuration: 0.5, signalDuration: 0.6 }]);
    let p = &*v as *const Vec<ARAContentNote> as Ref;
    d.notes.push(v);
    p
}
unsafe extern "C" fn k_count(_: Ref, r: Ref) -> i32 {
    unsafe { &*(r as *const Vec<ARAContentNote>) }.len() as i32
}
unsafe extern "C" fn k_get(_: Ref, r: Ref, i: i32) -> *const c_void {
    unsafe { &*(r as *const Vec<ARAContentNote>) }.get(i as usize).map_or(null(), |n| n as *const _ as *const c_void)
}
unsafe extern "C" fn k_close(d: Ref, r: Ref) {
    doc(d).notes.retain(|v| &**v as *const _ as Ref != r);
}
unsafe extern "C" fn r_tail(_: Ref, _: Ref, a: *mut f64, b: *mut f64) {
    unsafe { (*a, *b) = (0.0, 0.0) };
}

unsafe fn list(n: ARASize, p: *const Str) -> Vec<String> {
    (0..n).map(|i| text(unsafe { p.add(i).read_unaligned() })).collect()
}
unsafe extern "C" fn a_restore(r: Ref, reader: Ref, f: *const ARARestoreObjectsFilter) -> ARABool {
    let d = graph(r, "restoreObjectsFromArchive");
    let id = host!(d, archivingControllerHostRef, archivingControllerInterface, getDocumentArchiveID, reader);
    if text(id) != "jp.lemonkaju.test.voice.1" {
        wrong("ARA: 保存した中身の ID が違う");
    }
    let n = host!(d, archivingControllerHostRef, archivingControllerInterface, getArchiveSize, reader);
    let mut b = vec![0u8; n];
    if host!(d, archivingControllerHostRef, archivingControllerInterface, readBytesFromArchive, reader, 0, n, b.as_mut_ptr()) == kARAFalse {
        wrong("ARA: 保存した中身を読めない");
    }
    let Ok(b) = String::from_utf8(b) else { return kARAFalse };
    // (中での名前, 今の名前)
    let ids = |n: ARASize, a: *const Str, c: *const Str| -> Vec<(String, String)> {
        let a = unsafe { list(n, a) };
        let c = if c.is_null() { a.clone() } else { unsafe { list(n, c) } };
        a.into_iter().zip(c).collect()
    };
    let s = ids(get!(f, audioSourceIDsCount), get!(f, audioSourceArchiveIDs), get!(f, audioSourceCurrentIDs));
    let m = ids(get!(f, audioModificationIDsCount), get!(f, audioModificationArchiveIDs), get!(f, audioModificationCurrentIDs));
    let mut done = 0;
    for l in b.lines() {
        let w: Vec<&str> = l.split(' ').collect();
        match w[..] {
            ["source", id, v] => {
                for (_, to) in s.iter().filter(|x| x.0 == id) {
                    if let Some(x) = d.sources.iter().map(|x| unsafe { &mut **x }).find(|x| x.id == *to) {
                        *x.level.lock().unwrap() = v.parse().ok();
                        done += 1;
                    }
                }
            }
            ["clip", id, v] => {
                for (_, to) in m.iter().filter(|x| x.0 == id) {
                    if let Some(x) = d.clips.iter().map(|x| unsafe { &mut **x }).find(|x| x.id == *to) {
                        if unsafe { &*x.src }.level.lock().unwrap().is_none() {
                            wrong("ARA: 素材より先に、クリップの編集を入れた");
                        }
                        x.gain = v.parse().unwrap();
                        done += 1;
                    }
                }
            }
            ["custom", v] if get!(f, documentData) != kARAFalse => d.custom = v.parse().unwrap(),
            _ => {}
        }
    }
    (done == s.len() + m.len()) as ARABool
}
unsafe extern "C" fn a_store(r: Ref, writer: Ref, f: *const ARAStoreObjectsFilter) -> ARABool {
    let d = doc(r);
    if d.editing {
        wrong("ARA: 編集の間に保存した");
    }
    let refs = |n: ARASize, p: *const Ref| (0..n).map(move |i| unsafe { p.add(i).read_unaligned() });
    let mut s = String::new();
    for x in refs(get!(f, audioSourceRefsCount), get!(f, audioSourceRefs)) {
        let x = unsafe { &*(x as *const Src) };
        let Some(v) = *x.level.lock().unwrap() else { return kARAFalse };
        s += &format!("source {} {v}\n", x.id);
    }
    for x in refs(get!(f, audioModificationRefsCount), get!(f, audioModificationRefs)) {
        let x = unsafe { &*(x as *const Clip) };
        s += &format!("clip {} {}\n", x.id, x.gain);
    }
    if get!(f, documentData) != kARAFalse {
        s += &format!("custom {}\n", d.custom + 1);
    }
    // 後ろから先に書く
    let (b, half) = (s.as_bytes(), s.len() / 2);
    for (at, part) in [(half, &b[half..]), (0, &b[..half])] {
        if host!(d, archivingControllerHostRef, archivingControllerInterface, writeBytesToArchive, writer, at, part.len(), part.as_ptr()) == kARAFalse {
            return kARAFalse;
        }
    }
    kARATrue
}
unsafe extern "C" fn x_count(_: Ref) -> i32 {
    0
}
unsafe extern "C" fn x_licensed(_: Ref, _: ARABool, _: ARASize, _: *const i32, _: i32) -> ARABool {
    kARATrue
}

static CONTROLLER: ARADocumentControllerInterface = ARADocumentControllerInterface {
    structSize: size_of::<ARADocumentControllerInterface>(),
    destroyDocumentController: Some(d_destroy),
    getFactory: Some(d_factory),
    beginEditing: Some(d_begin),
    endEditing: Some(d_end),
    notifyModelUpdates: Some(d_notify),
    beginRestoringDocumentFromArchive: Some(d_no1),
    endRestoringDocumentFromArchive: Some(d_no1),
    storeDocumentToArchive: Some(d_no1),
    updateDocumentProperties: Some(d_name),
    createMusicalContext: Some(m_new),
    updateMusicalContextProperties: Some(m_props),
    updateMusicalContextContent: Some(m_content),
    destroyMusicalContext: Some(m_destroy),
    createAudioSource: Some(s_new),
    updateAudioSourceProperties: Some(s_props),
    updateAudioSourceContent: Some(s_content),
    enableAudioSourceSamplesAccess: Some(s_access),
    deactivateAudioSourceForUndoHistory: Some(s_undo),
    destroyAudioSource: Some(s_destroy),
    createAudioModification: Some(c_new),
    cloneAudioModification: Some(c_new),
    updateAudioModificationProperties: Some(c_props),
    deactivateAudioModificationForUndoHistory: Some(s_undo),
    destroyAudioModification: Some(c_destroy),
    createPlaybackRegion: Some(r_new),
    updatePlaybackRegionProperties: Some(r_props),
    destroyPlaybackRegion: Some(r_destroy),
    isAudioSourceContentAvailable: Some(k_no),
    isAudioSourceContentAnalysisIncomplete: Some(k_no),
    requestAudioSourceContentAnalysis: Some(k_want),
    getAudioSourceContentGrade: Some(k_grade),
    createAudioSourceContentReader: Some(k_none),
    isAudioModificationContentAvailable: Some(k_no),
    getAudioModificationContentGrade: Some(k_grade),
    createAudioModificationContentReader: Some(k_none),
    isPlaybackRegionContentAvailable: Some(k_region),
    getPlaybackRegionContentGrade: Some(k_grade),
    createPlaybackRegionContentReader: Some(k_open),
    getContentReaderEventCount: Some(k_count),
    getContentReaderDataForEvent: Some(k_get),
    destroyContentReader: Some(k_close),
    createRegionSequence: Some(q_new),
    updateRegionSequenceProperties: Some(q_props),
    destroyRegionSequence: Some(q_destroy),
    getPlaybackRegionHeadAndTailTime: Some(r_tail),
    restoreObjectsFromArchive: Some(a_restore),
    storeObjectsToArchive: Some(a_store),
    getProcessingAlgorithmsCount: Some(x_count),
    getProcessingAlgorithmProperties: None,
    getProcessingAlgorithmForAudioSource: None,
    requestProcessingAlgorithmForAudioSource: None,
    isLicensedForCapabilities: Some(x_licensed),
    storeAudioSourceToAudioFileChunk: None,
    isAudioModificationPreservingAudioSourceSignal: None,
};

unsafe extern "C" fn f_start(c: *const ARAInterfaceConfiguration) {
    static ONCE: AtomicU32 = AtomicU32::new(0);
    if ONCE.fetch_add(1, Ordering::Relaxed) > 0 || get!(c, desiredApiGeneration) != 4 {
        wrong("ARA: 使い始め方が違う");
    }
    let f = get!(c, assertFunctionAddress);
    if f.is_null() || unsafe { *f }.is_none() {
        wrong("ARA: assertFunctionAddress がない");
    }
}
unsafe extern "C" fn f_end() {}
unsafe extern "C" fn f_new(host: *const ARADocumentControllerHostInstance, _: *const ARADocumentProperties) -> *const ARADocumentControllerInstance {
    MAIN.lock().unwrap().get_or_insert_with(|| std::thread::current().id());
    let d = Box::into_raw(Box::new(Doc { host, instance: ARADocumentControllerInstance { structSize: size_of::<ARADocumentControllerInstance>(), documentControllerRef: null_mut(), documentControllerInterface: &CONTROLLER }, editing: false, music: 0, music_new: None, sources: vec![], clips: vec![], regions: vec![], seqs: vec![], custom: 0, notes: vec![] }));
    unsafe { (*d).instance.documentControllerRef = d as Ref };
    DOCS.lock().unwrap().push(d as usize);
    unsafe { addr_of!((*d).instance) }
}

struct Fact(ARAFactory);
unsafe impl Sync for Fact {}
static FACTORY: Fact = Fact(ARAFactory {
    structSize: ara_size!(ARAFactory, supportsStoringAudioFileChunks),
    lowestSupportedApiGeneration: 4,
    highestSupportedApiGeneration: 4,
    factoryID: c"jp.lemonkaju.test.voice.factory".as_ptr(),
    initializeARAWithConfiguration: Some(f_start),
    uninitializeARA: Some(f_end),
    plugInName: c"Test Voice".as_ptr(),
    manufacturerName: c"LemonKaju".as_ptr(),
    informationURL: c"".as_ptr(),
    version: c"1.0.0".as_ptr(),
    createDocumentControllerWithDocument: Some(f_new),
    documentArchiveID: c"jp.lemonkaju.test.voice.1".as_ptr(),
    compatibleDocumentArchiveIDsCount: 0,
    compatibleDocumentArchiveIDs: null(),
    analyzeableContentTypesCount: 0,
    analyzeableContentTypes: null(),
    supportedPlaybackTransformationFlags: kARAPlaybackTransformationTimestretch,
    supportsStoringAudioFileChunks: kARAFalse,
});

// --- 鳴らす・試しの音・画面 ---

struct Voice {
    regions: Mutex<Vec<*mut Reg>>,
    seqs: Vec<*mut Seq>,
    roles: i32,
    rate: f64,
    offline: bool,
    active: bool,
    /// つなぐより先に、してはいけないことをした
    late: bool,
    ext: ARAPlugInExtensionInstance,
}

impl Voice {
    fn new() -> Box<Voice> {
        Box::new(Voice { regions: Default::default(), seqs: vec![], roles: 0, rate: 0.0, offline: false, active: false, late: false, ext: unsafe { std::mem::zeroed() } })
    }

    fn bind(&mut self, dc: Ref, known: i32, roles: i32) -> *const ARAPlugInExtensionInstance {
        if self.late || self.roles != 0 || known != 7 || dc.is_null() {
            wrong("ARA: つなぎ方が違う");
        }
        self.roles = roles;
        let me = self as *mut Voice as Ref;
        self.ext.structSize = size_of::<ARAPlugInExtensionInstance>();
        if roles & kARAPlaybackRendererRole != 0 {
            (self.ext.playbackRendererRef, self.ext.playbackRendererInterface) = (me, &PLAY);
        }
        if roles & kARAEditorRendererRole != 0 {
            (self.ext.editorRendererRef, self.ext.editorRendererInterface) = (me, &TRY);
        }
        if roles & kARAEditorViewRole != 0 {
            (self.ext.editorViewRef, self.ext.editorViewInterface) = (me, &LOOKING);
        }
        &self.ext
    }

    /// `pos` から `n` サンプル。ARA で使っていなければ None
    fn render(&self, pos: i64, playing: bool, n: usize) -> Option<[Vec<f64>; 2]> {
        if self.roles == 0 {
            return None;
        }
        let mut out = [vec![0.0; n], vec![0.0; n]];
        for r in self.regions.lock().unwrap().iter().filter(|_| playing) {
            let r = unsafe { &**r }.now.lock().unwrap().clone();
            let c = unsafe { &*r.clip };
            let s = unsafe { &*c.src };
            while self.offline && s.cache.lock().unwrap().is_none() {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            let cache = s.cache.lock().unwrap();
            let Some(x) = cache.as_ref() else { continue };
            for i in 0..n {
                let t = (pos + i as i64 - LAG as i64) as f64 / self.rate - r.at;
                if t < -1e-9 || t >= r.len - 1e-9 {
                    continue;
                }
                let at = (r.from + t * if r.len > 0.0 { r.secs / r.len } else { 1.0 }) * s.rate;
                let (k, f) = if (at - at.round()).abs() < 1e-4 { (at.round() as i64, 0.0) } else { (at.floor() as i64, at.fract()) };
                let v = |d: &Vec<f64>, k: i64| if k < 0 { 0.0 } else { d.get(k as usize).copied().unwrap_or(0.0) };
                for ch in 0..2 {
                    let d = x.get(ch).unwrap_or(&x[0]);
                    out[ch][i] += (v(d, k) * (1.0 - f) + v(d, k + 1) * f) * c.gain;
                }
            }
        }
        if self.roles & kARAEditorRendererRole != 0 && !self.seqs.is_empty() && PREVIEW.load(Ordering::Relaxed) {
            out.iter_mut().flatten().for_each(|v| *v += 0.125);
        }
        Some(out)
    }
}

impl Drop for Voice {
    fn drop(&mut self) {
        for r in self.regions.lock().unwrap().iter() {
            unsafe { &mut **r }.holders -= 1;
        }
        for s in &self.seqs {
            unsafe { &mut **s }.editors -= 1;
        }
    }
}

unsafe extern "C" fn v_add(r: Ref, x: Ref) {
    let v = unsafe { &*(r as *const Voice) };
    if v.active {
        wrong("ARA: 有効な間に、鳴らす範囲を入れた");
    }
    unsafe { &mut *(x as *mut Reg) }.holders += 1;
    v.regions.lock().unwrap().push(x as *mut Reg);
}
unsafe extern "C" fn v_remove(r: Ref, x: Ref) {
    let v = unsafe { &*(r as *const Voice) };
    if v.active {
        wrong("ARA: 有効な間に、鳴らす範囲を外した");
    }
    let mut l = v.regions.lock().unwrap();
    match l.iter().position(|y| *y as Ref == x) {
        Some(i) => {
            l.swap_remove(i);
            unsafe { &mut *(x as *mut Reg) }.holders -= 1;
        }
        None => wrong("ARA: 入れていない範囲を外した"),
    }
}
static PLAY: ARAPlaybackRendererInterface = ARAPlaybackRendererInterface { structSize: size_of::<ARAPlaybackRendererInterface>(), addPlaybackRegion: Some(v_add), removePlaybackRegion: Some(v_remove) };
unsafe extern "C" fn t_region(_: Ref, _: Ref) {}
unsafe extern "C" fn t_add(r: Ref, s: Ref) {
    unsafe {
        (*(s as *mut Seq)).editors += 1;
        (*(r as *mut Voice)).seqs.push(s as *mut Seq);
    }
}
unsafe extern "C" fn t_remove(r: Ref, s: Ref) {
    unsafe {
        (*(s as *mut Seq)).editors -= 1;
        (*(r as *mut Voice)).seqs.retain(|x| *x as Ref != s);
    }
}
static TRY: ARAEditorRendererInterface = ARAEditorRendererInterface { structSize: size_of::<ARAEditorRendererInterface>(), addPlaybackRegion: Some(t_region), removePlaybackRegion: Some(t_region), addRegionSequence: Some(t_add), removeRegionSequence: Some(t_remove) };
unsafe extern "C" fn l_select(_: Ref, s: *const ARAViewSelection) {
    let refs = |n: ARASize, p: *const Ref| (0..n).map(move |i| unsafe { p.add(i).read_unaligned() });
    let mut v: Vec<String> = refs(get!(s, playbackRegionRefsCount), get!(s, playbackRegionRefs)).map(|r| unsafe { &*(r as *const Reg) }.now.lock().unwrap().name.clone()).collect();
    v.extend(refs(get!(s, regionSequenceRefsCount), get!(s, regionSequenceRefs)).map(|r| format!("トラック:{}", unsafe { &*(r as *const Seq) }.name)));
    let t = get!(s, timeRange);
    if !t.is_null() {
        v.push(format!("{:.2}+{:.2}", get!(t, start), get!(t, duration)));
    }
    *SELECTED.lock().unwrap() = v;
}
unsafe extern "C" fn l_hide(_: Ref, _: ARASize, _: *const Ref) {}
static LOOKING: ARAEditorViewInterface = ARAEditorViewInterface { structSize: size_of::<ARAEditorViewInterface>(), notifySelection: Some(l_select), notifyHideRegionSequences: Some(l_hide) };

// ---------------------------------------------------------------------------
// VST3 の形
// ---------------------------------------------------------------------------

#[repr(C)]
struct Part {
    component: *const IComponentVtbl,
    processor: *const IAudioProcessorVtbl,
    entry: *const vst3::IPlugInEntryPointVtbl,
    entry2: *const vst3::IPlugInEntryPoint2Vtbl,
    refs: AtomicU32,
    v: Box<Voice>,
    wide: bool,
}

macro_rules! part {
    ($this:expr, $field:ident) => {
        unsafe { &mut *(($this as *mut u8).sub(std::mem::offset_of!(Part, $field)) as *mut Part) }
    };
}
fn part_qi(p: &mut Part, iid: *const TUID, obj: *mut *mut c_void) -> tresult {
    let i = unsafe { *iid };
    let at = if i == IID_FUnknown || i == IID_IPluginBase || i == IID_IComponent {
        &p.component as *const _ as *mut c_void
    } else if i == IID_IAudioProcessor {
        &p.processor as *const _ as *mut c_void
    } else if i == vst3::IID_IPlugInEntryPoint {
        &p.entry as *const _ as *mut c_void
    } else if i == vst3::IID_IPlugInEntryPoint2 {
        &p.entry2 as *const _ as *mut c_void
    } else {
        null_mut()
    };
    unsafe { *obj = at };
    if at.is_null() {
        return kNoInterface;
    }
    p.refs.fetch_add(1, Ordering::AcqRel);
    kResultOk
}
macro_rules! unknown {
    ($qi:ident, $add:ident, $rel:ident, $field:ident) => {
        unsafe extern "system" fn $qi(this: *mut c_void, iid: *const TUID, obj: *mut *mut c_void) -> tresult {
            part_qi(part!(this, $field), iid, obj)
        }
        unsafe extern "system" fn $add(this: *mut c_void) -> u32 {
            part!(this, $field).refs.fetch_add(1, Ordering::AcqRel) + 1
        }
        unsafe extern "system" fn $rel(this: *mut c_void) -> u32 {
            let p = part!(this, $field);
            let n = p.refs.fetch_sub(1, Ordering::AcqRel) - 1;
            if n == 0 {
                drop(unsafe { Box::from_raw(p as *mut Part) });
            }
            n
        }
    };
}
unknown!(a_qi, a_add, a_rel, component);
unknown!(b_qi, b_add, b_rel, processor);
unknown!(e_qi, e_add, e_rel, entry);
unknown!(g_qi, g_add, g_rel, entry2);

unsafe extern "system" fn ok1(_: *mut c_void) -> tresult {
    kResultOk
}
unsafe extern "system" fn ok2(_: *mut c_void, _: *mut c_void) -> tresult {
    kResultOk
}
unsafe extern "system" fn no_controller(_: *mut c_void, _: *mut TUID) -> tresult {
    kNotImplemented
}
unsafe extern "system" fn mode(_: *mut c_void, _: i32) -> tresult {
    kNotImplemented
}
unsafe extern "system" fn count(_: *mut c_void, ty: i32, _: i32) -> i32 {
    (ty == kAudio) as i32
}
unsafe extern "system" fn bus(_: *mut c_void, ty: i32, dir: i32, i: i32, b: *mut BusInfo) -> tresult {
    if ty != kAudio || i != 0 {
        return kInvalidArgument;
    }
    unsafe { *b = BusInfo { mediaType: ty, direction: dir, channelCount: 2, name: [0; 128], busType: 0, flags: kDefaultActive } };
    kResultOk
}
unsafe extern "system" fn routing(_: *mut c_void, _: *mut c_void, _: *mut c_void) -> tresult {
    kNotImplemented
}
unsafe extern "system" fn activate_bus(_: *mut c_void, _: i32, _: i32, _: i32, _: TBool) -> tresult {
    kResultOk
}
unsafe extern "system" fn active(this: *mut c_void, on: TBool) -> tresult {
    let v = &mut part!(this, component).v;
    (v.active, v.late) = (on != 0, true);
    kResultOk
}
unsafe extern "system" fn set_state(this: *mut c_void, _: *mut c_void) -> tresult {
    part!(this, component).v.late = true;
    kResultOk
}
static COMPONENT: IComponentVtbl = IComponentVtbl {
    base: IPluginBaseVtbl { base: FUnknownVtbl { queryInterface: a_qi, addRef: a_add, release: a_rel }, initialize: ok2, terminate: ok1 },
    getControllerClassId: no_controller,
    setIoMode: mode,
    getBusCount: count,
    getBusInfo: bus,
    getRoutingInfo: routing,
    activateBus: activate_bus,
    setActive: active,
    setState: set_state,
    getState: ok2,
};
unsafe extern "system" fn arrange(_: *mut c_void, _: *mut u64, _: i32, _: *mut u64, _: i32) -> tresult {
    kResultOk
}
unsafe extern "system" fn arrangement(_: *mut c_void, _: i32, _: i32, a: *mut u64) -> tresult {
    unsafe { *a = kSpeakerStereo };
    kResultOk
}
unsafe extern "system" fn size(_: *mut c_void, _: i32) -> tresult {
    kResultOk
}
unsafe extern "system" fn latency(_: *mut c_void) -> u32 {
    LAG as u32
}
unsafe extern "system" fn setup(this: *mut c_void, s: *mut ProcessSetup) -> tresult {
    let (p, s) = (part!(this, processor), unsafe { &*s });
    (p.v.rate, p.v.offline, p.wide) = (s.sampleRate, s.processMode == kOffline, s.symbolicSampleSize == kSample64);
    kResultOk
}
unsafe extern "system" fn processing(_: *mut c_void, _: TBool) -> tresult {
    kResultOk
}
unsafe extern "system" fn tail(_: *mut c_void) -> u32 {
    0
}
unsafe extern "system" fn process(this: *mut c_void, d: *mut ProcessData) -> tresult {
    let (p, d) = (part!(this, processor), unsafe { &mut *d });
    let n = d.numSamples as usize;
    if n == 0 {
        return kResultOk;
    }
    let c = unsafe { &*(d.processContext as *const ProcessContext) };
    let ch = |b: *mut AudioBusBuffers, c: usize| unsafe { *((*b).channelBuffers32 as *mut *mut c_void).add(c) };
    let out = p.v.render(c.projectTimeSamples, c.state & kPlaying != 0, n);
    for c in 0..2 {
        for i in 0..n {
            unsafe {
                if p.wide {
                    let x = *(ch(d.inputs, c) as *const f64).add(i);
                    if out.is_some() && x != 0.0 {
                        wrong("ARA: 入力に音がある");
                    }
                    *(ch(d.outputs, c) as *mut f64).add(i) = out.as_ref().map_or(x, |o| o[c][i]);
                } else {
                    let x = *(ch(d.inputs, c) as *const f32).add(i);
                    *(ch(d.outputs, c) as *mut f32).add(i) = out.as_ref().map_or(x, |o| o[c][i] as f32);
                }
            }
        }
    }
    kResultOk
}
static PROCESSOR: IAudioProcessorVtbl =
    IAudioProcessorVtbl { base: FUnknownVtbl { queryInterface: b_qi, addRef: b_add, release: b_rel }, setBusArrangements: arrange, getBusArrangement: arrangement, canProcessSampleSize: size, getLatencySamples: latency, setupProcessing: setup, setProcessing: processing, process, getTailSamples: tail };
unsafe extern "system" fn factory(_: *mut c_void) -> *const ARAFactory {
    &FACTORY.0
}
unsafe extern "system" fn bind_old(_: *mut c_void, _: Ref) -> *const ARAPlugInExtensionInstance {
    wrong("ARA: 前の版のつなぎ方");
    null()
}
static ENTRY: vst3::IPlugInEntryPointVtbl = vst3::IPlugInEntryPointVtbl { base: FUnknownVtbl { queryInterface: e_qi, addRef: e_add, release: e_rel }, getFactory: factory, bindToDocumentController: bind_old };
unsafe extern "system" fn bind(this: *mut c_void, dc: Ref, known: i32, roles: i32) -> *const ARAPlugInExtensionInstance {
    part!(this, entry2).v.bind(dc, known, roles)
}
static ENTRY2: vst3::IPlugInEntryPoint2Vtbl = vst3::IPlugInEntryPoint2Vtbl { base: FUnknownVtbl { queryInterface: g_qi, addRef: g_add, release: g_rel }, bindToDocumentControllerWithRoles: bind };

/// `vst3_test` の一覧から作る
pub fn create3(iid: *const TUID, obj: *mut *mut c_void) -> tresult {
    let p = Box::into_raw(Box::new(Part { component: &COMPONENT, processor: &PROCESSOR, entry: &ENTRY, entry2: &ENTRY2, refs: AtomicU32::new(0), v: Voice::new(), wide: false }));
    part_qi(unsafe { &mut *p }, iid, obj)
}

// ---------------------------------------------------------------------------
// CLAP の形（画面つき）
// ---------------------------------------------------------------------------

struct Feats([*const c_char; 3]);
unsafe impl Sync for Feats {}
static FEATURES: Feats = Feats([c"audio-effect".as_ptr(), c"ara:supported".as_ptr(), null()]);
pub static DESC: clap_plugin_descriptor = clap_plugin_descriptor {
    clap_version: CLAP_VERSION,
    id: c"jp.lemonkaju.test.voice".as_ptr(),
    name: c"Test Voice".as_ptr(),
    vendor: c"LemonKaju".as_ptr(),
    url: c"".as_ptr(),
    manual_url: c"".as_ptr(),
    support_url: c"".as_ptr(),
    version: c"1.0.0".as_ptr(),
    description: c"ARA2 test effect".as_ptr(),
    features: &FEATURES.0 as *const [*const c_char; 3] as *const *const c_char,
};

struct Clap {
    clap: clap_plugin,
    v: Box<Voice>,
    pane: AtomicUsize,
}
fn me<'a>(p: *const clap_plugin) -> &'a mut Clap {
    unsafe { &mut *((*p).plugin_data as *mut Clap) }
}
unsafe extern "C" fn q_true(_: *const clap_plugin) -> bool {
    true
}
unsafe extern "C" fn q_none(_: *const clap_plugin) {}
unsafe extern "C" fn q_drop(p: *const clap_plugin) {
    drop(unsafe { Box::from_raw((*p).plugin_data as *mut Clap) });
}
unsafe extern "C" fn q_on(p: *const clap_plugin, rate: f64, _: u32, _: u32) -> bool {
    let v = &mut me(p).v;
    (v.active, v.late, v.rate) = (true, true, rate);
    true
}
unsafe extern "C" fn q_off(p: *const clap_plugin) {
    me(p).v.active = false;
}
unsafe extern "C" fn q_process(p: *const clap_plugin, pr: *const clap_process) -> i32 {
    let (m, pr) = (me(p), unsafe { &*pr });
    let t = unsafe { &*(pr.transport as *const clap_event_transport) };
    // 秒の位置から（CLAP に、曲の頭からのサンプルの項目はない）
    let pos = (t.song_pos_seconds as f64 / CLAP_SECTIME_FACTOR * m.v.rate).round() as i64;
    let n = pr.frames_count as usize;
    let out = m.v.render(pos, t.flags & CLAP_TRANSPORT_IS_PLAYING != 0, n);
    let (i, o) = unsafe { (&*pr.audio_inputs, &*pr.audio_outputs) };
    for c in 0..2 {
        for k in 0..n {
            unsafe {
                if o.data64.is_null() {
                    *(*o.data32.add(c)).add(k) = out.as_ref().map_or(*(*i.data32.add(c)).add(k), |x| x[c][k] as f32);
                } else {
                    *(*o.data64.add(c)).add(k) = out.as_ref().map_or(*(*i.data64.add(c)).add(k), |x| x[c][k]);
                }
            }
        }
    }
    CLAP_PROCESS_CONTINUE
}
unsafe extern "C" fn q_ports(_: *const clap_plugin, _: bool) -> u32 {
    1
}
unsafe extern "C" fn q_port(_: *const clap_plugin, _: u32, _: bool, info: *mut clap_audio_port_info) -> bool {
    let o = unsafe { &mut *info };
    *o = unsafe { std::mem::zeroed() };
    (o.flags, o.channel_count, o.port_type, o.in_place_pair) = (CLAP_AUDIO_PORT_IS_MAIN | CLAP_AUDIO_PORT_SUPPORTS_64BITS, 2, c"stereo".as_ptr(), CLAP_INVALID_ID);
    true
}
static PORTS: clap_plugin_audio_ports = clap_plugin_audio_ports { count: Some(q_ports), get: Some(q_port) };
unsafe extern "C" fn q_latency(_: *const clap_plugin) -> u32 {
    LAG as u32
}
static LATENCY: clap_plugin_latency = clap_plugin_latency { get: Some(q_latency) };
unsafe extern "C" fn q_render(p: *const clap_plugin, mode: i32) -> bool {
    me(p).v.offline = mode == CLAP_RENDER_OFFLINE;
    true
}
unsafe extern "C" fn q_hard(_: *const clap_plugin) -> bool {
    false
}
static RENDER: clap_plugin_render = clap_plugin_render { has_hard_realtime_requirement: Some(q_hard), set: Some(q_render) };
unsafe extern "C" fn q_factory(_: *const clap_plugin) -> *const ARAFactory {
    &FACTORY.0
}
unsafe extern "C" fn q_bind(p: *const clap_plugin, dc: Ref, known: i32, roles: i32) -> *const ARAPlugInExtensionInstance {
    me(p).v.bind(dc, known, roles)
}
static ARA: clap::clap_ara_plugin_extension = clap::clap_ara_plugin_extension { get_factory: Some(q_factory), bind_to_document_controller: Some(q_bind) };

unsafe extern "C" fn g_api(_: *const clap_plugin, api: *const c_char, floating: bool) -> bool {
    !floating && unsafe { CStr::from_ptr(api) }.to_bytes_with_nul() == CLAP_WINDOW_API_WIN32
}
unsafe extern "C" fn g_new(_: *const clap_plugin, _: *const c_char, _: bool) -> bool {
    true
}
unsafe extern "C" fn g_drop(p: *const clap_plugin) {
    let h = me(p).pane.swap(0, Ordering::Relaxed);
    #[cfg(windows)]
    if h != 0 {
        crate::tone::pane::destroy(h);
    }
    let _ = h;
}
unsafe extern "C" fn g_size(_: *const clap_plugin, w: *mut u32, h: *mut u32) -> bool {
    unsafe { (*w, *h) = (240, 120) };
    true
}
unsafe extern "C" fn g_scale(_: *const clap_plugin, _: f64) -> bool {
    true
}
unsafe extern "C" fn g_parent(p: *const clap_plugin, win: *const clap_window) -> bool {
    #[cfg(windows)]
    me(p).pane.store(crate::tone::pane::create(unsafe { (*win).ptr } as usize, 240, 120, Box::new(|_| {})), Ordering::Relaxed);
    let _ = (p, win);
    true
}
static GUI: clap_plugin_gui = clap_plugin_gui {
    is_api_supported: Some(g_api),
    get_preferred_api: None,
    create: Some(g_new),
    destroy: Some(g_drop),
    set_scale: Some(g_scale),
    get_size: Some(g_size),
    can_resize: Some(q_hard),
    get_resize_hints: None,
    adjust_size: None,
    set_size: None,
    set_parent: Some(g_parent),
    set_transient: None,
    suggest_title: None,
    show: Some(q_true),
    hide: Some(q_true),
};

unsafe extern "C" fn q_extension(_: *const clap_plugin, id: *const c_char) -> *const c_void {
    let id = unsafe { CStr::from_ptr(id) }.to_bytes_with_nul();
    let list: [(&[u8], *const c_void); 5] = [(CLAP_EXT_AUDIO_PORTS, &PORTS as *const _ as _), (CLAP_EXT_LATENCY, &LATENCY as *const _ as _), (CLAP_EXT_RENDER, &RENDER as *const _ as _), (CLAP_EXT_GUI, &GUI as *const _ as _), (clap::CLAP_EXT_ARA_PLUGINEXTENSION, &ARA as *const _ as _)];
    list.iter().find(|e| e.0 == id).map_or(null(), |e| e.1)
}

pub fn create(_: *const clap_host) -> *const clap_plugin {
    let clap = clap_plugin {
        desc: &DESC,
        plugin_data: null_mut(),
        init: Some(q_true),
        destroy: Some(q_drop),
        activate: Some(q_on),
        deactivate: Some(q_off),
        start_processing: Some(q_true),
        stop_processing: Some(q_none),
        reset: Some(q_none),
        process: Some(q_process),
        get_extension: Some(q_extension),
        on_main_thread: Some(q_none),
    };
    let b = Box::into_raw(Box::new(Clap { clap, v: Voice::new(), pane: AtomicUsize::new(0) }));
    unsafe {
        (*b).clap.plugin_data = b as *mut c_void;
        &(*b).clap
    }
}
