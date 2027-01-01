//! 音源・エフェクト・波形を、後ろのスレッドで用意して、エンジンに配る。
//!
//! まだ用意できていないものは「なし」と答える。できあがるたびに `version` が変わるので、呼ぶ側は、同じ曲をもう一度エンジンに渡す。
//! 書き出しでは、`wait` で全部そろうのを待ってから始める。

use crate::{Float, Result, planes};
use crate::engine::Parts;
use crate::event::Instrument;
use crate::far::Far;
use crate::fx::{self, Effect};
use crate::pcm::{Data, Pcm, Plane};
use crate::sampler::{self, Inst, Sampler};
use crate::sing::{self, Hold, Study};
use crate::slicer::{self, Piece, Spec};
use crate::{ara, plug, stretch, synth};
use lemonteavideo_plugin::gm;
use lemonteavideo_plugin::live::ara::Source as WholeSource;
use lemonteavideo_media::wave::Wave;
use lemonteavideo_song::model::{Body, Fx, Insert, Processing, Source, Stretch, Track, Voice, VoiceNote};
use lemonteavideo_song::slicer::Video;
use lemonteavideo_song::{Clip, Media, Slice, Slicer, Song, TICKS, TimeMap};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::SystemTime;

/// ファイルの大きさと更新日時（なければ None）
fn stamp(p: &Path) -> Option<(u64, SystemTime)> {
    let m = std::fs::metadata(p).ok()?;
    Some((m.len(), m.modified().ok()?))
}

#[derive(Clone, Debug)]
enum Slot<T> {
    Loading,
    Ready(T),
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct InstKey(PathBuf, u16, u16);

/// 素材からの作り方
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Make {
    Plain,
    /// 速さ・高さ（半音）・変え方・逆から。どれも素材まるごと
    Shaped { speed: u64, pitch: u64, mode: u8, reverse: bool, notes: Edits },
    /// 曲のテンポの動きに合わせて（クリップの範囲だけ）。(出力の秒, 素材の秒) の折れ線
    Warped { points: Vec<(u64, u64)>, pitch: u64, mode: u8, reverse: bool, notes: Edits },
}

/// 音単位の編集（変えたものがあるときだけ）。中身の値で比べる
#[derive(Clone, Debug, Default)]
struct Edits(Option<Arc<Voice>>);

impl Edits {
    fn of(v: &Option<Arc<Voice>>) -> Edits {
        Edits(v.clone().filter(|v| v.notes.iter().any(|n| !n.untouched())))
    }

    /// 比べる値
    fn values(&self) -> impl Iterator<Item = [u64; 10]> + '_ {
        self.0.iter().flat_map(|v| &v.notes).map(|n| [n.from, n.to, n.found, n.pitch, n.shift, n.scale, n.drift, n.vibrato, n.formant, if n.mute { f64::NEG_INFINITY } else { n.gain_db }].map(f64::to_bits))
    }
}

impl PartialEq for Edits {
    fn eq(&self, o: &Edits) -> bool {
        match (&self.0, &o.0) {
            (Some(a), Some(b)) if Arc::ptr_eq(a, b) => true,
            _ => self.values().eq(o.values()),
        }
    }
}
impl Eq for Edits {}
impl std::hash::Hash for Edits {
    fn hash<H: std::hash::Hasher>(&self, h: &mut H) {
        self.values().for_each(|v| v.hash(h));
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct SoundKey {
    path: PathBuf,
    stream: Option<u32>,
    mono: bool,
    make: Make,
}

/// スライサーの、スライス 1 つの音（素材と、作り方）
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct SliceKey(SoundKey, Spec);

/// できあがった音声と、画面に描く波形
#[derive(Clone, Debug)]
pub struct Sound {
    pub pcm: Arc<Pcm>,
    /// まだ作っていなければ None（ファイルから少しずつ読むものは、先に鳴らせるようにして、あとから作る）
    pub wave: Option<Arc<Wave>>,
}

impl Sound {
    fn far(&self) -> Option<&Arc<Far>> {
        if let Data::Far(f) = &self.pcm.data { Some(f) } else { None }
    }
}

enum Task {
    Inst(InstKey),
    Sound(SoundKey),
    Slice(SliceKey),
    /// 歌の高さを調べる（素材そのままの鍵で）
    Study(SoundKey),
    /// 画面に描く波形
    Wave(SoundKey),
    /// 素材の全部をメモリーに
    Whole(SoundKey),
}

#[derive(Default)]
struct State {
    insts: HashMap<InstKey, Slot<Arc<Inst>>>,
    studies: HashMap<SoundKey, Slot<Arc<Study>>>,
    /// 今、調べているもの
    studying: std::collections::HashSet<SoundKey>,
    sounds: HashMap<SoundKey, (Slot<Sound>, u64)>,
    slices: HashMap<SliceKey, (Slot<Arc<Piece>>, u64)>,
    /// クリップごとの、最後に使えた音（作り直している間、代わりに鳴らす）
    recent: HashMap<String, (SoundKey, f64)>,
    /// ファイルから少しずつ読む素材の、全部をメモリーに置いたもの（音を作り直す間。新しい順に後ろ）
    wholes: Vec<(SoundKey, Arc<Pcm>)>,
    /// 読んだファイルの、そのときの大きさと更新日時（ほかのソフトで書き換えられたら、読み直す）
    files: HashMap<PathBuf, (u64, SystemTime)>,
    queue: VecDeque<Task>,
    workers: usize,
    clock: u64,
    /// 前に片付けたときの `clock`
    tidied: u64,
    /// 書き出しなどが、そろうのを待っているもの（片付けない）
    wanted: Vec<(u64, Needs)>,
}

struct Inner {
    rate: u32,
    processing: Processing,
    gm: Mutex<Option<PathBuf>>,
    state: Mutex<State>,
    done: Condvar,
    stop: AtomicBool,
    version: AtomicU64,
    /// 波形に使ってよいメモリーの目安（バイト）。超えたら、続きはファイルから少しずつ読む
    room: AtomicU64,
    /// 聞くための、外部のプラグイン
    rack: std::sync::OnceLock<plug::Rack>,
    /// ARA2 のプラグインに渡した素材（曲の中での素材の名前と、読み方ごと。同じファイルでも、別の曲では名前が違う）と、曲と違うサンプリングレートの
    /// 素材を、そのまま読むための置き場
    wholes: Mutex<HashMap<(String, SoundKey), (Arc<Pcm>, Arc<WholeSource>)>>,
    others: Mutex<HashMap<u32, Bank>>,
}

/// 聞くときに、プラグインが 1 回に処理する長さの上限
const LIVE: usize = 512;

/// 使っていない波形を残しておく量（バイト）。取り消し・やり直しで、すぐに戻せるように
const SPARE: usize = if cfg!(target_pointer_width = "32") { 1 << 27 } else { 1 << 30 };
/// 作り直すために、メモリーに置いておく素材の量
const WHOLES: usize = if cfg!(target_pointer_width = "32") { 1 << 27 } else { 1 << 30 };

/// 音源と波形の置き場（サンプリングレートと「音声の内部処理」の組につき 1 つ）
#[derive(Clone)]
pub struct Bank(Arc<Inner>);

/// 落とすと、残りの読み込みをやめる
pub struct Guard(Arc<Inner>);
impl Drop for Guard {
    fn drop(&mut self) {
        self.0.stop.store(true, Ordering::Relaxed);
        self.0.state.lock().unwrap().queue.clear();
        self.0.done.notify_all();
    }
}

impl Bank {
    /// `gm` は、GM の音色のファイル（None なら OS のもの）
    pub fn new(rate: u32, processing: Processing, gm: Option<PathBuf>) -> Bank {
        Bank(Arc::new(Inner { rate, processing, gm: Mutex::new(gm), state: Default::default(), done: Condvar::new(), stop: AtomicBool::new(false), version: AtomicU64::new(1), room: AtomicU64::new(lemonteavideo_media::cpu::total_memory().unwrap_or(16 << 30) / 4), rack: Default::default(), wholes: Default::default(), others: Default::default() }))
    }

    /// GM の音色は同じで、サンプリングレートと「音声の内部処理」が違う置き場
    pub fn like(&self, rate: u32, processing: Processing) -> Bank {
        Bank::new(rate, processing, self.0.gm.lock().unwrap().clone())
    }

    pub fn guard(&self) -> Guard {
        Guard(self.0.clone())
    }

    pub fn rate(&self) -> u32 {
        self.0.rate
    }

    pub fn processing(&self) -> Processing {
        self.0.processing
    }

    /// 波形に使ってよいメモリーの目安を変える（はじめは、載っているメモリーの 4 分の 1）
    pub fn set_room(&self, bytes: u64) {
        self.0.room.store(bytes, Ordering::Relaxed);
    }

    /// 何かができあがるたびに増える
    pub fn version(&self) -> u64 {
        self.0.version.load(Ordering::Acquire) + self.0.others.lock().unwrap().values().map(|b| b.version()).sum::<u64>()
    }

    /// GM の音色のファイル（選んだものがなければ、はじめから入っているもの）
    pub fn gm_file(&self) -> Option<PathBuf> {
        self.0.gm.lock().unwrap().clone().filter(|p| p.is_file()).or_else(gm::usual)
    }

    pub fn set_gm(&self, p: Option<PathBuf>) {
        *self.0.gm.lock().unwrap() = p;
        self.0.version.fetch_add(1, Ordering::AcqRel);
    }

    /// 用意しているものの数
    pub fn pending(&self) -> usize {
        let s = self.0.state.lock().unwrap();
        s.insts.values().filter(|x| matches!(x, Slot::Loading)).count() + s.sounds.values().filter(|x| matches!(x.0, Slot::Loading)).count() + s.slices.values().filter(|x| matches!(x.0, Slot::Loading)).count()
    }

    /// 読めなかったもの（ファイル, 理由）
    pub fn problems(&self) -> Vec<(PathBuf, String)> {
        let s = self.0.state.lock().unwrap();
        let mut v: Vec<(PathBuf, String)> = s.insts.iter().filter_map(|(k, x)| if let Slot::Failed(e) = x { Some((k.0.clone(), e.clone())) } else { None }).collect();
        v.extend(s.sounds.iter().filter_map(|(k, x)| if let Slot::Failed(e) = &x.0 { Some((k.path.clone(), e.clone())) } else { None }));
        v.extend(s.slices.iter().filter_map(|(k, x)| if let Slot::Failed(e) = &x.0 { Some((k.0.path.clone(), e.clone())) } else { None }));
        v.sort();
        v.dedup();
        v
    }

    /// 読めなかったものを、もう一度試す（ファイルを戻したときなど）
    pub fn retry(&self) {
        let mut s = self.0.state.lock().unwrap();
        s.insts.retain(|_, x| !matches!(x, Slot::Failed(_)));
        s.studies.retain(|_, x| !matches!(x, Slot::Failed(_)));
        s.sounds.retain(|_, x| !matches!(x.0, Slot::Failed(_)));
        s.slices.retain(|_, x| !matches!(x.0, Slot::Failed(_)));
        self.0.version.fetch_add(1, Ordering::AcqRel);
    }

    /// 読んだあとで書き換えられたファイルを、読み直す（曲を開いたとき・窓に戻ってきたとき・書き出すときに呼ぶ）
    pub fn refresh(&self, song: &Song) {
        let used: Vec<PathBuf> = {
            let s = self.0.state.lock().unwrap();
            let mut v: Vec<&str> = song.media.iter().map(|m| m.path.as_str()).collect();
            v.extend(song.tracks.iter().filter_map(|t| if let Source::File { path, .. } = &t.source { Some(path.as_str()) } else { None }));
            v.sort_unstable();
            v.dedup();
            v.into_iter().map(PathBuf::from).filter(|p| s.files.contains_key(p)).collect()
        };
        // 見つからないものは、読んであるものをそのまま使う（ドライブを外しても、続きができるように）
        let now: Vec<_> = used.into_iter().filter_map(|p| stamp(&p).map(|t| (p, t))).collect();
        let mut s = self.0.state.lock().unwrap();
        let changed: Vec<PathBuf> = now.into_iter().filter(|(p, t)| s.files.get(p).is_some_and(|o| o != t)).map(|x| x.0).collect();
        if changed.is_empty() {
            return;
        }
        self.0.others.lock().unwrap().values().for_each(|b| b.refresh(song));
        let old = |p: &Path| changed.iter().any(|c| c == p);
        s.files.retain(|p, _| !old(p));
        s.insts.retain(|k, x| !old(&k.0) || matches!(x, Slot::Loading));
        s.studies.retain(|k, x| !old(&k.path) || matches!(x, Slot::Loading));
        s.sounds.retain(|k, x| !old(&k.path) || matches!(x.0, Slot::Loading));
        s.slices.retain(|k, x| !old(&k.0.path) || matches!(x.0, Slot::Loading));
        s.wholes.retain(|x| !old(&x.0.path));
        s.recent.retain(|_, x| !old(&x.0.path));
        drop(s);
        self.0.version.fetch_add(1, Ordering::AcqRel);
    }

    /// この曲の、ファイルから少しずつ読んでいる素材（書き出しの間に、読めなくなっていないかを見る）
    pub(crate) fn fars(&self, song: &Song) -> Vec<(PathBuf, Arc<Far>)> {
        let sounds = self.view(song).needs().sounds;
        let s = self.0.state.lock().unwrap();
        sounds.into_iter().filter_map(|k| if let Some((Slot::Ready(p), _)) = s.sounds.get(&k) { p.far().map(|f| (k.path, f.clone())) } else { None }).collect()
    }

    /// 素材をそのまま（ファイルのサンプリングレートで）、ARA2 のプラグインに渡す形にしたもの。まだ読めていなければ、頼んでおいて None（前に読んだものがあれば、それ）
    pub(crate) fn whole_source(&self, m: &lemonteavideo_song::model::Media, stream: Option<u32>) -> Option<Arc<WholeSource>> {
        let key = SoundKey { path: PathBuf::from(&m.path), stream, mono: m.channels == 1, make: Make::Plain };
        let rate = if m.rate > 0 { m.rate } else { self.rate() };
        let sound = if rate == self.rate() {
            self.sound(key.clone())
        } else {
            let b = self.0.others.lock().unwrap().entry(rate).or_insert_with(|| self.like(rate, self.processing())).clone();
            b.sound(key.clone())
        };
        let id = lemonteavideo_song::model::ara_source(&m.id, stream);
        let key = (id.clone(), key);
        let mut w = self.0.wholes.lock().unwrap();
        let old = w.get(&key).cloned();
        let Some(pcm) = sound.map(|s| s.pcm) else { return old.map(|o| o.1) };
        if let Some(o) = old.filter(|o| Arc::ptr_eq(&o.0, &pcm)) {
            return Some(o.1);
        }
        let name = key.1.path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        // チャンネルの数は、ファイルのとおりに（左右が同じ素材を、1 つにまとめて持っていることがある）
        let s = Arc::new(ara::source(id, name, pcm.clone(), if key.1.mono { 1 } else { 2 }));
        w.insert(key, (pcm, s.clone()));
        Some(s)
    }

    /// ARA2 のプラグインに渡す素材を、全部読み終わるまで待つ（書き出しの前）
    pub(crate) fn wait_whole(&self, song: &Song, stop: &AtomicBool) -> Result<()> {
        for t in song.tracks.iter().filter(|t| ara::insert_of(t).is_some()) {
            for a in t.clips.iter().filter_map(|c| c.as_audio()).filter(|a| ara::fits(a, true)) {
                let Some(m) = song.media(&a.media) else { continue };
                while self.whole_source(m, a.stream).is_none() {
                    if stop.load(Ordering::Relaxed) {
                        return Err(tr!("中止しました").into());
                    }
                    // 読めない素材は、鳴らす側の確かめで断る
                    let b = self.0.others.lock().unwrap().get(&m.rate).cloned().unwrap_or(self.clone());
                    let s = b.0.state.lock().unwrap();
                    if s.sounds.iter().any(|(k, x)| k.path == Path::new(&m.path) && matches!(x.0, Slot::Failed(_))) {
                        break;
                    }
                    drop(b.0.done.wait_timeout(s, std::time::Duration::from_millis(20)).unwrap());
                }
            }
        }
        Ok(())
    }

    /// 曲の外部のプラグインを用意する（曲が変わるたびに。ARA2 のプラグインがある曲では、`version` が変わったときにも）。プラグインのない曲では、何もしない
    pub fn sync(&self, song: &Song) {
        let list = plug::all(song);
        if list.is_empty() && self.0.rack.get().is_none() {
            return;
        }
        let rack = self.0.rack.get_or_init(|| {
            let b = Arc::downgrade(&self.0);
            plug::Rack::new(self.0.rate, LIVE, self.0.processing == Processing::Float64, false, move || {
                if let Some(b) = b.upgrade() {
                    b.version.fetch_add(1, Ordering::AcqRel);
                }
            })
        });
        rack.want_with(&list, ara::scores(song, self, &|id| rack.stretches(id).unwrap_or(false)));
        // 使わなくなった素材を放す
        let mut w = self.0.wholes.lock().unwrap();
        if !w.is_empty() {
            let on = ara::used(song);
            w.retain(|(id, k), _| on && song.media.iter().any(|m| Path::new(&m.path) == k.path && lemonteavideo_song::model::ara_source(&m.id, k.stream) == *id));
            if w.is_empty() {
                self.0.others.lock().unwrap().clear();
            }
        }
    }

    /// 聞くための、外部のプラグインの置き場（使ったことがあれば）
    pub fn rack(&self) -> Option<&plug::Rack> {
        self.0.rack.get()
    }

    /// この曲の音を配る（エンジンに渡す）。`view` の、外部のプラグインの置き場を `rack` に替えたもの（書き出し）
    pub(crate) fn view_with<'a>(&'a self, song: &'a Song, rack: Option<&'a plug::Rack>) -> View<'a> {
        View { rack, ..self.view(song) }
    }

    pub fn view<'a>(&'a self, song: &'a Song) -> View<'a> {
        View { bank: self, song, map: song.map(), rack: self.rack() }
    }

    fn inst(&self, key: InstKey) -> Option<Arc<Inst>> {
        let mut s = self.0.state.lock().unwrap();
        match s.insts.get(&key) {
            Some(Slot::Ready(i)) => return Some(i.clone()),
            Some(_) => return None,
            None => {}
        }
        s.insts.insert(key.clone(), Slot::Loading);
        self.push(&mut s, Task::Inst(key));
        None
    }

    fn sound(&self, key: SoundKey) -> Option<Sound> {
        let mut s = self.0.state.lock().unwrap();
        s.clock += 1;
        let now = s.clock;
        match s.sounds.get_mut(&key) {
            // 使っている間にファイルが変わったものは、読み直す
            Some((Slot::Ready(p), _)) if p.far().is_some_and(|f| f.stale()) => {}
            Some((Slot::Ready(p), at)) => {
                *at = now;
                return Some(p.clone());
            }
            Some(_) => return None,
            None => {}
        }
        s.sounds.insert(key.clone(), (Slot::Loading, now));
        self.push(&mut s, Task::Sound(key));
        None
    }

    /// 素材そのままの音を、このスレッドで読む（もう読んであれば、それ）
    pub fn load(&self, m: &Media, stop: &AtomicBool) -> Result<Arc<Pcm>> {
        if stop.load(Ordering::Relaxed) {
            return Err(tr!("中止しました").into());
        }
        self.0.source(&View::media_key(m)).map(|s| s.pcm)
    }

    fn slice(&self, key: SliceKey) -> Option<Result<Arc<Piece>>> {
        let mut s = self.0.state.lock().unwrap();
        s.clock += 1;
        let now = s.clock;
        match s.slices.get_mut(&key) {
            Some((Slot::Ready(p), at)) => {
                *at = now;
                return Some(Ok(p.clone()));
            }
            Some((Slot::Failed(e), _)) => return Some(Err(e.clone())),
            Some(_) => return None,
            None => {}
        }
        s.slices.insert(key.clone(), (Slot::Loading, now));
        self.push(&mut s, Task::Slice(key));
        None
    }

    /// もうできている音だけ
    fn ready(&self, key: &SoundKey) -> Option<Sound> {
        match self.0.state.lock().unwrap().sounds.get(key) {
            Some((Slot::Ready(p), _)) => Some(p.clone()),
            _ => None,
        }
    }

    fn push(&self, s: &mut State, t: Task) {
        s.queue.push_back(t);
        if s.workers < 3 {
            s.workers += 1;
            let me = self.0.clone();
            std::thread::Builder::new().name("sound-bank".into()).spawn(move || me.work()).ok();
        }
    }

    /// この曲を鳴らすのに要るものを全部頼んで、そろうまで待つ。読めなかったものがあれば、その一覧
    pub fn wait(&self, song: &Song, stop: &AtomicBool) -> Result<Vec<(PathBuf, String)>> {
        self.refresh(song);
        let view = self.view(song);
        view.ask();
        let needs = view.needs();
        let Needs { insts, sounds, slices } = needs.clone();
        // 待っている間は、画面の側の片付けで外されないように
        struct Mark<'a>(&'a Mutex<State>, u64);
        impl Drop for Mark<'_> {
            fn drop(&mut self) {
                self.0.lock().unwrap_or_else(|e| e.into_inner()).wanted.retain(|w| w.0 != self.1);
            }
        }
        let mark = {
            let mut s = self.0.state.lock().unwrap();
            s.clock += 1;
            let n = s.clock;
            s.wanted.push((n, needs));
            Mark(&self.0.state, n)
        };
        let mut s = self.0.state.lock().unwrap();
        loop {
            if stop.load(Ordering::Relaxed) || self.0.stop.load(Ordering::Relaxed) {
                drop(s);
                return Err(tr!("中止しました").into());
            }
            // 画面の側の片付けで外されたものは、頼み直す
            if insts.iter().any(|k| !s.insts.contains_key(k)) || sounds.iter().any(|k| !s.sounds.contains_key(k)) || slices.iter().any(|k| !s.slices.contains_key(k)) {
                drop(s);
                view.ask();
                s = self.0.state.lock().unwrap();
            }
            if !insts.iter().any(|k| matches!(s.insts.get(k), Some(Slot::Loading))) && !sounds.iter().any(|k| matches!(s.sounds.get(k), Some((Slot::Loading, _)))) && !slices.iter().any(|k| matches!(s.slices.get(k), Some((Slot::Loading, _)))) {
                break;
            }
            s = self.0.done.wait_timeout(s, std::time::Duration::from_millis(100)).unwrap().0;
        }
        // ほかの曲や、もう使っていないものの失敗は、数えない
        let mut v: Vec<(PathBuf, String)> = insts.iter().filter_map(|k| if let Some(Slot::Failed(e)) = s.insts.get(k) { Some((k.0.clone(), e.clone())) } else { None }).collect();
        v.extend(sounds.iter().filter_map(|k| if let Some((Slot::Failed(e), _)) = s.sounds.get(k) { Some((k.path.clone(), e.clone())) } else { None }));
        v.extend(slices.iter().filter_map(|k| if let Some((Slot::Failed(e), _)) = s.slices.get(k) { Some((k.0.path.clone(), e.clone())) } else { None }));
        v.sort();
        v.dedup();
        drop(s);
        drop(mark);
        Ok(v)
    }

    /// 鳴らすのに要るものが、全部そろっているか
    pub(crate) fn complete(&self, song: &Song) -> bool {
        let n = self.view(song).needs();
        let s = self.0.state.lock().unwrap();
        n.insts.iter().all(|k| matches!(s.insts.get(k), Some(Slot::Ready(_)))) && n.sounds.iter().all(|k| matches!(s.sounds.get(k), Some((Slot::Ready(_), _)))) && n.slices.iter().all(|k| matches!(s.slices.get(k), Some((Slot::Ready(_), _))))
    }

    /// まだ作り始めていないもののうち、この曲で使わなくなったものを、順番待ちから外す（つまみを動かしている間に、通った値の分を全部は作らないように）
    pub fn prune(&self, song: &Song) {
        if self.0.state.lock().unwrap().queue.len() < 2 {
            return;
        }
        let view = self.view(song);
        let used: std::collections::HashSet<SoundKey> = song.tracks.iter().flat_map(|t| &t.clips).filter_map(|c| view.key(c).map(|k| k.0)).collect();
        let mut s = self.0.state.lock().unwrap();
        let gone: Vec<SoundKey> = s.queue.iter().filter_map(|t| if let Task::Sound(k) = t { Some(k) } else { None }).filter(|k| k.make != Make::Plain && !used.contains(k)).cloned().collect();
        s.queue.retain(|t| !matches!(t, Task::Sound(k) if gone.contains(k)));
        gone.iter().for_each(|k| drop(s.sounds.remove(k)));
        // スライスを動かしている間の、途中の形
        let used = view.slices(true);
        let gone: Vec<SliceKey> = s.queue.iter().filter_map(|t| if let Task::Slice(k) = t { Some(k) } else { None }).filter(|k| !used.contains(k)).cloned().collect();
        s.queue.retain(|t| !matches!(t, Task::Slice(k) if gone.contains(k)));
        gone.iter().for_each(|k| drop(s.slices.remove(k)));
        drop(s);
        self.0.done.notify_all();
    }

    /// 使っていない波形を片付ける（`song` のものは残す）
    pub fn tidy(&self, song: &Song) {
        let view = self.view(song);
        let mut slices = view.slices(true);
        // スライサーの素材は、切り直すときと、画面の波形に使う
        let mut used: std::collections::HashSet<SoundKey> = song.tracks.iter().flat_map(|t| &t.clips).filter_map(|c| view.key(c).map(|k| k.0)).chain(slices.iter().map(|k| k.0.clone())).collect();
        let mut s = self.0.state.lock().unwrap();
        for (_, w) in &s.wanted {
            used.extend(w.sounds.iter().chain(w.slices.iter().map(|k| &k.0)).cloned());
            slices.extend(w.slices.iter().cloned());
        }
        s.sounds.values().filter_map(|x| if let Slot::Ready(p) = &x.0 { p.far() } else { None }).for_each(|f| f.rest());
        // メモリーが足りなければ、使っていないものは残さない
        let keep = if s.held() > self.0.room.load(Ordering::Relaxed) { 0 } else { SPARE };
        // 前の片付けのあとに使ったもの（スライサーの画面で見ている、まだ切り分けていない素材など）も残す
        let clock = s.clock;
        let since = std::mem::replace(&mut s.tidied, clock);
        let size = |x: &Slot<Sound>| if let Slot::Ready(p) = x { p.pcm.bytes() } else { 0 };
        let mut spare: Vec<(u64, SoundKey, usize)> = s.sounds.iter().filter(|(k, x)| !used.contains(k) && x.1 <= since && matches!(x.0, Slot::Ready(_))).map(|(k, x)| (x.1, k.clone(), size(&x.0))).collect();
        spare.sort_by_key(|x| x.0);
        let mut total: usize = spare.iter().map(|x| x.2).sum();
        for (_, k, n) in spare {
            if total <= keep {
                break;
            }
            s.sounds.remove(&k);
            total -= n;
        }
        let mut spare: Vec<(u64, SliceKey, usize)> = s.slices.iter().filter(|(k, x)| !slices.contains(k) && x.1 <= since).filter_map(|(k, x)| if let Slot::Ready(p) = &x.0 { Some((x.1, k.clone(), p.bytes())) } else { None }).collect();
        spare.sort_by_key(|x| x.0);
        let mut total: usize = spare.iter().map(|x| x.2).sum();
        for (_, k, n) in spare {
            if total <= keep / 4 {
                break;
            }
            s.slices.remove(&k);
            total -= n;
        }
        s.slices.retain(|k, x| slices.contains(k) || !matches!(x.0, Slot::Failed(_)));
        // 音色も、試しただけの大きなものは残さない。失敗したものは、使わなくなったら忘れる
        let now: std::collections::HashSet<InstKey> = song.tracks.iter().filter_map(|t| view.inst_key(&t.source)).collect();
        let idle: usize = s.insts.iter().filter(|(k, _)| !now.contains(k)).map(|(_, x)| if let Slot::Ready(i) = x { i.bytes() } else { 0 }).sum();
        s.insts.retain(|k, x| now.contains(k) || match x { Slot::Loading => true, Slot::Ready(_) => idle <= keep / 4, Slot::Failed(_) => false });
        s.sounds.retain(|k, x| used.contains(k) || !matches!(x.0, Slot::Failed(_)));
        let clips: std::collections::HashSet<&str> = song.tracks.iter().flat_map(|t| &t.clips).map(|c| c.id.as_str()).collect();
        s.recent.retain(|id, _| clips.contains(id.as_str()));
    }
}

impl Inner {
    fn work(self: Arc<Self>) {
        lemonteavideo_media::cpu::place_thread_once(lemonteavideo_media::cpu::Work::Background);
        loop {
            let task = {
                let mut s = self.state.lock().unwrap();
                match s.queue.pop_front() {
                    Some(t) if !self.stop.load(Ordering::Relaxed) => t,
                    _ => {
                        s.workers -= 1;
                        return;
                    }
                }
            };
            match task {
                Task::Inst(k) => {
                    self.note(&k.0);
                    let r = sampler::load(&k.0, k.1, k.2);
                    let slot = r.map_or_else(Slot::Failed, Slot::Ready);
                    self.state.lock().unwrap().insts.insert(k, slot);
                }
                Task::Study(k) => {
                    let _ = self.study(&k);
                }
                Task::Sound(k) => {
                    let r = self.make(&k).map(Sound::from);
                    self.put(k, r);
                }
                Task::Slice(k) => {
                    let r = self.source(&k.0).and_then(|s| {
                        // 作っている間は、できあがりの何倍かを使う
                        if k.1.weight(self.rate, s.pcm.channels()) > lemonteavideo_media::cpu::total_memory().unwrap_or(16 << 30) / 8 {
                            return Err(tr!("スライスが長すぎて、メモリに入りません。短くするか、弾く鍵の範囲を狭くしてください").into());
                        }
                        let p = slicer::make(&s.pcm, &k.1, &self.stop)?;
                        if s.far().is_some_and(|f| f.stale()) { Err(tr!("読んでいる間に、ファイルが書き換えられたか、読めなくなりました").into()) } else { Ok(Arc::new(p)) }
                    });
                    let mut s = self.state.lock().unwrap();
                    let at = s.clock;
                    s.slices.insert(k, (r.map_or_else(Slot::Failed, Slot::Ready), at));
                }
                Task::Wave(k) => {
                    let pcm = match self.state.lock().unwrap().sounds.get(&k) {
                        Some((Slot::Ready(s), _)) if s.wave.is_none() => s.pcm.clone(),
                        _ => continue,
                    };
                    let w = Arc::new(pcm.wave());
                    if let Some((Slot::Ready(s), _)) = self.state.lock().unwrap().sounds.get_mut(&k)
                        && Arc::ptr_eq(&s.pcm, &pcm)
                    {
                        s.wave = Some(w);
                    }
                }
                Task::Whole(k) => {
                    let _ = self.plain(&k);
                }
            }
            self.version.fetch_add(1, Ordering::AcqRel);
            self.done.notify_all();
        }
    }

    /// 読む前の、ファイルの大きさと更新日時を覚えておく
    fn note(&self, p: &Path) {
        if let Some(t) = stamp(p) {
            self.state.lock().unwrap().files.insert(p.to_path_buf(), t);
        }
    }

    /// 素材そのままを、全部メモリーに
    fn plain(self: &Arc<Self>, k: &SoundKey) -> Result<Arc<Pcm>> {
        let s = self.source(k)?;
        self.whole(&SoundKey { make: Make::Plain, ..k.clone() }, &s)
    }

    /// 素材そのまま（ほかのスレッドが読んでいるなら、終わるのを待つ）
    fn source(self: &Arc<Self>, k: &SoundKey) -> Result<Sound> {
        let key = SoundKey { make: Make::Plain, ..k.clone() };
        let mut s = self.state.lock().unwrap();
        loop {
            match s.sounds.get(&key) {
                Some((Slot::Ready(p), _)) if !p.far().is_some_and(|f| f.stale()) => return Ok(p.clone()),
                Some((Slot::Failed(e), _)) => return Err(e.clone()),
                // 順番を待っているだけのものは、自分で読む
                Some((Slot::Loading, _)) => match s.queue.iter().position(|t| matches!(t, Task::Sound(k) if *k == key)) {
                    Some(i) => {
                        s.queue.remove(i);
                        break;
                    }
                    None => s = self.done.wait_timeout(s, std::time::Duration::from_millis(100)).unwrap().0,
                },
                // まだ読んでいないか、読んだあとでファイルが変わったもの
                None | Some((Slot::Ready(_), _)) => {
                    let at = s.clock;
                    s.sounds.insert(key.clone(), (Slot::Loading, at));
                    break;
                }
            }
            if self.stop.load(Ordering::Relaxed) {
                return Err(tr!("中止しました").into());
            }
        }
        drop(s);
        let r = self.load(&key).map(Sound::from);
        self.put(key, r.clone());
        self.done.notify_all();
        r
    }

    /// できた音を置く。画面の波形がまだなら、あとで作る
    fn put(self: &Arc<Self>, k: SoundKey, r: Result<Sound>) {
        let mut s = self.state.lock().unwrap();
        let at = s.clock;
        if r.as_ref().is_ok_and(|r| r.wave.is_none()) {
            Bank(self.clone()).push(&mut s, Task::Wave(k.clone()));
        }
        s.sounds.insert(k, (r.map_or_else(Slot::Failed, Slot::Ready), at));
    }

    /// 素材の全部を、メモリーに置いたもの（1 音ずつ直すたびに使うので、いくつかは残しておく）
    fn whole(&self, k: &SoundKey, s: &Sound) -> Result<Arc<Pcm>> {
        let Some(far) = s.far() else { return Ok(s.pcm.clone()) };
        {
            let mut t = self.state.lock().unwrap();
            if let Some(i) = t.wholes.iter().position(|x| x.0 == *k) {
                let x = t.wholes.remove(i);
                t.wholes.push(x.clone());
                return Ok(x.1);
            }
        }
        let p = Arc::new(far.whole());
        if far.stale() {
            return Err(tr!("読んでいる間に、ファイルが書き換えられたか、読めなくなりました").into());
        }
        let mut t = self.state.lock().unwrap();
        t.wholes.retain(|x| x.0 != *k);
        t.wholes.push((k.clone(), p.clone()));
        while t.wholes.len() > 1 && t.wholes.iter().map(|x| x.1.bytes()).sum::<usize>() > WHOLES {
            t.wholes.remove(0);
        }
        Ok(p)
    }

    /// 歌の高さを調べた結果（まだなら、ここで調べる。ほかのスレッドが調べているなら、終わるのを待つ）
    fn study(self: &Arc<Self>, k: &SoundKey) -> Result<Arc<Study>> {
        let key = SoundKey { make: Make::Plain, ..k.clone() };
        let mut s = self.state.lock().unwrap();
        loop {
            match s.studies.get(&key) {
                Some(Slot::Ready(p)) => return Ok(p.clone()),
                Some(Slot::Failed(e)) => return Err(e.clone()),
                Some(Slot::Loading) if s.studying.contains(&key) => {
                    s = self.done.wait_timeout(s, std::time::Duration::from_millis(100)).unwrap().0;
                }
                _ => {
                    s.queue.retain(|t| !matches!(t, Task::Study(k) if *k == key));
                    s.studies.insert(key.clone(), Slot::Loading);
                    s.studying.insert(key.clone());
                    break;
                }
            }
            if self.stop.load(Ordering::Relaxed) {
                return Err(tr!("中止しました").into());
            }
        }
        drop(s);
        let r = self.plain(&key).and_then(|p| {
            planes!(&p.data, x => {
                // 左右を混ぜて調べる
                let one: Vec<f32> = (0..p.len() as usize).map(|i| (x.iter().map(|d| d[i].to_f64()).sum::<f64>() / x.len() as f64) as f32).collect();
                Study::new(&one, self.rate, &self.stop).map(Arc::new)
            })
        });
        let mut s = self.state.lock().unwrap();
        s.studying.remove(&key);
        s.studies.insert(key, r.clone().map_or_else(Slot::Failed, Slot::Ready));
        drop(s);
        self.done.notify_all();
        r
    }

    fn load(&self, k: &SoundKey) -> Result<Pcm> {
        self.note(&k.path);
        let (stream, ch) = (k.stream.map(|s| s as usize), if k.mono { 1 } else { 2 });
        // 32-bit float で正確に持てる素材（24-bit までの整数・32-bit float の、同じサンプリングレート）は、64-bit でも 32-bit で持つ
        let exact = || {
            use lemonteavideo_media::pcm_reader::{PcmSample, pcm_format};
            pcm_format(&k.path, stream).is_ok_and(|f| f.rate == self.rate && !matches!(f.sample, Ok(PcmSample::S32 | PcmSample::F64)))
        };
        let double = self.processing == Processing::Float64;
        // メモリーの目安を超えるなら、ファイルから少しずつ読む。そのまま読めない形式は、1 度だけ一時ファイルに置く
        let (held, room) = (self.state.lock().unwrap().held(), self.room.load(Ordering::Relaxed));
        if let Some(f) = Far::direct(&k.path, k.stream, ch as usize, self.rate, double)
            && held + f.whole_bytes() > room
        {
            return Ok(Pcm { rate: self.rate, data: Data::Far(f) });
        }
        let wide = double && !exact();
        if held > room
            && let Ok(f) = Far::spool(&k.path, stream, ch as usize, self.rate, wide, &self.stop)
        {
            return Ok(Pcm { rate: self.rate, data: Data::Far(f) });
        }
        let p = if wide { Pcm::load::<f64>(&k.path, stream, ch, self.rate, &self.stop, &mut |_| {}) } else { Pcm::load::<f32>(&k.path, stream, ch, self.rate, &self.stop, &mut |_| {}) };
        p.map(Pcm::slim)
    }

    fn make(self: &Arc<Self>, k: &SoundKey) -> Result<Pcm> {
        let (mode, pitch, reverse, notes) = match &k.make {
            Make::Plain => return self.load(k),
            Make::Shaped { pitch, mode, reverse, notes, .. } | Make::Warped { pitch, mode, reverse, notes, .. } => (*mode, f64::from_bits(*pitch), *reverse, notes),
        };
        let mut src = self.plain(k)?;
        let rate = self.rate as f64;
        let total = src.len() as f64;
        let (len, map): (usize, Box<dyn Fn(f64) -> f64 + Sync>) = match &k.make {
            Make::Shaped { speed, .. } => {
                let s = f64::from_bits(*speed);
                ((total / s).ceil() as usize, Box::new(move |t| t * s))
            }
            Make::Warped { points, .. } => {
                let p: Vec<(f64, f64)> = points.iter().map(|(a, b)| (f64::from_bits(*a) * rate, f64::from_bits(*b) * rate)).collect();
                // 逆からのときは、素材の終わりから数える
                let p: Vec<(f64, f64)> = if reverse { let end = p.last().map_or(0.0, |x| x.1); let head = p[0].1; p.iter().map(|(a, b)| (*a, total - end + (b - head))).collect() } else { p };
                (p.last().map_or(0.0, |x| x.0).ceil() as usize, Box::new(move |t| line(&p, t)))
            }
            Make::Plain => unreachable!(),
        };
        // とても遅い速さ・とても長いクリップで、メモリーが足りなくなって落ちないように
        let each = 8 + if self.processing == Processing::Float64 { 8 } else { 4 };
        if (len as u64).saturating_mul(2 * each) > lemonteavideo_media::cpu::total_memory().unwrap_or(16 << 30) / 2 {
            return Err(tr!("音が長すぎて、メモリに入りません。クリップを短くするか、速さを上げてください").into());
        }
        let tape = mode == Stretch::Tape as u8;
        if tape && notes.0.is_some() {
            // 音を直してから、テープのように読む（速さで変わる高さは、そのまま）
            let study = self.study(k)?;
            let same = |t: f64| t;
            src = Arc::new(planes!(&src.data, x => match self.processing {
                Processing::Float32 => self.sing::<_, f32>(&study, x, total as usize, &same, 0.0, notes, false),
                Processing::Float64 => self.sing::<_, f64>(&study, x, total as usize, &same, 0.0, notes, false),
            })?);
        }
        if !tape && (notes.0.is_some() || mode == Stretch::Voice as u8) {
            // 逆からのときは、前から作ってから裏返す
            let study = self.study(k)?;
            let front = |t: f64| total - map(len as f64 - t);
            let map: stretch::Map = if reverse { &front } else { &*map };
            return planes!(&src.data, x => match self.processing {
                Processing::Float32 => self.sing::<_, f32>(&study, x, len, map, pitch, notes, reverse),
                Processing::Float64 => self.sing::<_, f64>(&study, x, len, map, pitch, notes, reverse),
            });
        }
        planes!(&src.data, x => {
            let x: std::borrow::Cow<[Vec<_>]> = if reverse { x.iter().map(|d| d.iter().rev().copied().collect()).collect::<Vec<_>>().into() } else { (&x[..]).into() };
            match self.processing {
                Processing::Float32 => self.shape::<_, f32>(&x, len, &*map, mode, pitch),
                Processing::Float64 => self.shape::<_, f64>(&x, len, &*map, mode, pitch),
            }
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn sing<T: Float, O: Plane>(&self, study: &Study, x: &[Vec<T>], len: usize, map: stretch::Map, pitch: f64, notes: &Edits, reverse: bool) -> Result<Pcm> {
        let mut y = sing::make::<T, O>(study, x, len, map, pitch, notes.0.as_deref(), &self.stop)?;
        if reverse {
            y.iter_mut().for_each(|d| d.reverse());
        }
        Ok(Pcm::new(self.rate, y))
    }

    fn shape<T: Float, O: Plane>(&self, x: &[Vec<T>], len: usize, map: stretch::Map, mode: u8, pitch: f64) -> Result<Pcm> {
        if mode == Stretch::Tape as u8 {
            return Ok(Pcm::new(self.rate, stretch::tape::<T, O>(x, len, map)));
        }
        let (n, strength) = if mode == Stretch::Drums as u8 { (1024, 0.8) } else { (4096, 1.3) };
        let n = (n as f64 * self.rate as f64 / 48000.0).log2().round().exp2() as usize;
        let on = stretch::onsets(x, self.rate, strength);
        Ok(Pcm::new(self.rate, stretch::stretch::<T, O>(x, len, map, pitch, n, &on, &self.stop)?))
    }
}

impl State {
    /// 波形に使っているメモリー（バイト）
    fn held(&self) -> u64 {
        let slices: u64 = self.slices.values().map(|x| if let Slot::Ready(p) = &x.0 { p.bytes() as u64 } else { 0 }).sum();
        slices + self.sounds.values().map(|x| if let Slot::Ready(s) = &x.0 { s.pcm.bytes() as u64 } else { 0 }).sum::<u64>()
    }
}

impl From<Pcm> for Sound {
    fn from(p: Pcm) -> Sound {
        let wave = (!matches!(p.data, Data::Far(_))).then(|| Arc::new(p.wave()));
        Sound { pcm: Arc::new(p), wave }
    }
}

/// 折れ線の値（端の外は、端の傾きのまま）
fn line(p: &[(f64, f64)], t: f64) -> f64 {
    if p.len() < 2 {
        return p.first().map_or(t, |x| x.1 + t - x.0);
    }
    let i = p.partition_point(|x| x.0 <= t).clamp(1, p.len() - 1);
    let (a, b) = (p[i - 1], p[i]);
    a.1 + (t - a.0) * (b.1 - a.1) / (b.0 - a.0).max(1e-9)
}

/// 鳴らすのに要るもの
#[derive(Clone)]
struct Needs {
    insts: Vec<InstKey>,
    sounds: Vec<SoundKey>,
    slices: Vec<SliceKey>,
}

/// 曲ごとの窓口
pub struct View<'a> {
    bank: &'a Bank,
    song: &'a Song,
    map: TimeMap,
    /// 外部のプラグインの置き場
    rack: Option<&'a plug::Rack>,
}

impl View<'_> {
    /// クリップの波形の作り方と、波形の中でのクリップの頭（秒）
    fn key(&self, c: &Clip) -> Option<(SoundKey, f64)> {
        let Body::Audio(a) = &c.body else { return None };
        let m = self.song.media(&a.media)?;
        let mode = a.stretch as u8;
        let pitch = if a.stretch == Stretch::Tape { 0.0 } else { a.pitch };
        let (a0, a1) = (self.map.secs(c.at as f64), self.map.secs(c.end(&self.map) as f64));
        let mut points = Vec::new();
        // 素材まるごとを 1 度に作れる速さ（端を動かしても作り直さない）。テンポが動くなら None
        let speed = match a.bpm {
            None => Some(a.speed.max(1e-3)),
            Some(bpm) => {
                // 拍ごとの、出力の秒と素材の秒（とても長いクリップは、数拍ごとに）
                let end = c.end(&self.map);
                let step = TICKS * ((end - c.at) / TICKS / 100_000 + 1);
                points.push((0.0, a.from));
                let mut t = c.at + step;
                while t < end {
                    points.push((self.map.secs(t as f64) - a0, a.from + (t - c.at) as f64 / TICKS as f64 * 60.0 / bpm));
                    t += step;
                }
                points.push((a1 - a0, a.from + a.secs));
                let s = a.secs / (a1 - a0).max(1e-9);
                points.iter().all(|(t, x)| (a.from + t * s - x).abs() < 1e-4).then(|| (s * 1e6).round() / 1e6)
            }
        };
        let notes = Edits::of(&a.voice);
        // 録音の機器の時計のずれを直すだけの速さなら、声を作り直さずに、読む速さだけを変える
        let slight = a.stretch == Stretch::Voice && pitch == 0.0 && notes.0.is_none() && speed.is_some_and(|s| (s - 1.0).abs() < lemonteavideo_song::takes::DRIFT);
        let mode = if slight { Stretch::Tape as u8 } else { mode };
        let make = match speed {
            Some(s) if s == 1.0 && pitch == 0.0 && !a.reverse && notes.0.is_none() => Make::Plain,
            Some(s) => Make::Shaped { speed: s.to_bits(), pitch: pitch.to_bits(), mode, reverse: a.reverse, notes },
            None => Make::Warped { points: points.into_iter().map(|(a, b)| (a.to_bits(), b.to_bits())).collect(), pitch: pitch.to_bits(), mode, reverse: a.reverse, notes },
        };
        let at = match &make {
            Make::Plain => a.from,
            Make::Shaped { speed, reverse, .. } => {
                let head = if *reverse { (m.secs - a.from - a.secs).max(0.0) } else { a.from };
                head / f64::from_bits(*speed)
            }
            Make::Warped { .. } => 0.0,
        };
        Some((SoundKey { path: PathBuf::from(&m.path), stream: a.stream, mono: m.channels == 1, make }, at))
    }

    fn sound(&self, c: &Clip) -> Option<(Sound, f64)> {
        let (key, at) = self.key(c)?;
        if let Some(s) = self.bank.sound(key.clone()) {
            self.bank.0.state.lock().unwrap().recent.insert(c.id.clone(), (key, at));
            return Some((s, at));
        }
        // まだなら、同じ素材の、前に使えた音で待つ
        let (old, at) = self.bank.0.state.lock().unwrap().recent.get(&c.id).filter(|(k, _)| k.path == key.path && k.stream == key.stream).cloned()?;
        self.bank.ready(&old).map(|s| (s, at))
    }

    /// 画面に描く波形と、クリップの頭に当たる秒
    pub fn wave(&self, c: &Clip) -> Option<(Arc<Wave>, f64)> {
        self.sound(c).and_then(|(s, at)| Some((s.wave?, at)))
    }

    /// クリップの素材の、歌の高さを調べた結果（まだなら頼む）
    pub fn study(&self, c: &Clip) -> Option<Result<Arc<Study>>> {
        let (key, _) = self.key(c)?;
        let key = SoundKey { make: Make::Plain, ..key };
        let mut s = self.bank.0.state.lock().unwrap();
        match s.studies.get(&key) {
            Some(Slot::Ready(p)) => return Some(Ok(p.clone())),
            Some(Slot::Failed(e)) => return Some(Err(e.clone())),
            Some(Slot::Loading) => return None,
            None => {}
        }
        s.studies.insert(key.clone(), Slot::Loading);
        self.bank.push(&mut s, Task::Study(key));
        None
    }

    /// 歌の音 `n` を、鳴らし続けるための素。待たないので、素材がまだ読めていなければ None（頼んでおく）
    pub fn hold(&self, c: &Clip, n: &VoiceNote) -> Option<Hold> {
        let (key, _) = self.key(c)?;
        let key = SoundKey { make: Make::Plain, ..key };
        let study = match self.bank.0.state.lock().unwrap().studies.get(&key)? {
            Slot::Ready(s) => s.clone(),
            _ => return None,
        };
        let mut pcm = self.bank.sound(key.clone())?.pcm;
        if matches!(pcm.data, Data::Far(_)) {
            let mut s = self.bank.0.state.lock().unwrap();
            match s.wholes.iter().find(|x| x.0 == key) {
                Some(x) => pcm = x.1.clone(),
                None => {
                    self.bank.push(&mut s, Task::Whole(key));
                    return None;
                }
            }
        }
        planes!(&pcm.data, x => Hold::new(&study, x, n))
    }

    fn inst_key(&self, s: &Source) -> Option<InstKey> {
        match s {
            Source::Gm { program, bank, drums } => Some(InstKey(self.bank.gm_file()?, if *drums { 128 } else { *bank }, *program as u16)),
            Source::File { path, bank, program, .. } => Some(InstKey(PathBuf::from(path), *bank, *program)),
            _ => None,
        }
    }

    /// 音色（まだなら頼む）
    pub fn inst(&self, s: &Source) -> Option<Arc<Inst>> {
        self.bank.inst(self.inst_key(s)?)
    }

    fn media_key(m: &Media) -> SoundKey {
        SoundKey { path: PathBuf::from(&m.path), stream: None, mono: m.channels == 1, make: Make::Plain }
    }

    /// 素材そのままの音（まだなら頼む）。スライサーの画面で、波形・切る所・高さを調べるのに使う
    pub fn media(&self, m: &Media) -> Option<Sound> {
        self.bank.sound(Self::media_key(m))
    }

    fn slice_key(&self, p: &Slicer, s: &Slice) -> Option<SliceKey> {
        Some(SliceKey(Self::media_key(self.song.media(&s.media)?), Spec::of(p, s)))
    }

    /// スライスの音（まだなら頼んで None。素材がなければ、読めなかったのと同じ）
    pub fn slice(&self, p: &Slicer, s: &Slice) -> Option<Result<Arc<Piece>>> {
        match self.slice_key(p, s) {
            Some(k) => self.bank.slice(k),
            None => Some(Err(tr!("素材がありません").into())),
        }
    }

    /// スライサーの音色（スライスの音が 1 つでもまだなら、頼んで None）
    fn slicer(&self, p: &Slicer) -> Option<Arc<Inst>> {
        slicer::inst(p, &|s| self.slice(p, s).map(|r| r.ok())).map(Arc::new)
    }

    /// スライサーの音の番号（素材・切り方・鍵・音量などが同じなら、同じ番号）
    fn slicer_tag(&self, p: &Slicer) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::hash::DefaultHasher::new();
        let state = self.bank.0.state.lock().unwrap();
        for s in &p.slices {
            let k = self.slice_key(p, s);
            k.as_ref().and_then(|k| state.files.get(&k.0.path)).hash(&mut h);
            // 読めなかったものを、もう一度試すときに、頼み直すように
            k.as_ref().is_some_and(|k| matches!(state.slices.get(k), Some((Slot::Failed(_), _)))).hash(&mut h);
            (k, s.keys, s.root.map(f64::to_bits), s.gain_db.to_bits()).hash(&mut h);
        }
        (p.long, p.whole, p.stretch).hash(&mut h);
        h.finish() | 1
    }

    /// 曲で使うスライスの全部（`all` でなければ、鳴るトラックのものだけ）
    fn slices(&self, all: bool) -> std::collections::HashSet<SliceKey> {
        let on = if all { Default::default() } else { self.song.audible() };
        self.song.tracks.iter().filter(|t| all || on.contains(&t.id)).filter_map(|t| t.slicer()).flat_map(|p| p.slices.iter().filter_map(|s| self.slice_key(p, s))).collect()
    }

    /// 鳴らすのに要るもの（ミュートしたものなど、鳴らないものは除く）
    fn needs(&self) -> Needs {
        let on = self.song.audible();
        let (mut insts, mut sounds) = (std::collections::HashSet::new(), std::collections::HashSet::new());
        for t in self.song.tracks.iter().filter(|t| on.contains(&t.id)) {
            insts.extend(self.inst_key(&t.source));
            sounds.extend(t.clips.iter().filter(|c| !c.mute).filter_map(|c| self.key(c).map(|k| k.0)));
        }
        Needs { insts: insts.into_iter().collect(), sounds: sounds.into_iter().collect(), slices: self.slices(false).into_iter().collect() }
    }

    /// 要るものを全部頼む
    fn ask(&self) {
        for t in &self.song.tracks {
            self.inst(&t.source);
            t.slicer().map(|p| self.slicer(p));
            t.clips.iter().for_each(|c| {
                self.sound(c);
            });
        }
    }
}

impl<S: Float> Parts<S> for View<'_> {
    fn instrument(&self, t: &Track, rate: f64) -> Option<Box<dyn Instrument<S>>> {
        match &t.source {
            Source::Synth { preset, values } => synth::create(preset, values, rate),
            Source::Plugin { plugin } => self.rack?.unit(&plug::key(&t.id, None), &plugin.id).map(|u| Box::new(plug::PlugInst::new(u)) as Box<dyn Instrument<S>>),
            Source::Slicer { slicer } => {
                let tag = self.slicer_tag(slicer);
                self.slicer(slicer).map(|i| Box::new(Sampler::tagged(i, rate, tag)) as Box<dyn Instrument<S>>)
            }
            s => self.inst(s).map(|i| Box::new(Sampler::new(i, rate)) as Box<dyn Instrument<S>>),
        }
    }

    fn effect(&self, owner: &str, i: &Insert, rate: f64) -> Option<Box<dyn Effect<S>>> {
        match &i.fx {
            Fx::Builtin { kind, values } => fx::create(kind, values, rate),
            Fx::Plugin(p) => self.rack?.unit(&plug::key(owner, Some(i.id)), &p.id).map(|u| Box::new(plug::PlugFx::new(u)) as Box<dyn Effect<S>>),
        }
    }

    fn swap(&self, t: &Track, i: &mut dyn Instrument<S>) {
        if let Some(p) = t.slicer() {
            let tag = self.slicer_tag(p);
            if i.tag() != tag
                && let Some(x) = self.slicer(p)
            {
                i.swap(x, tag);
            }
        }
    }

    fn tag(&self, owner: &str, insert: Option<u32>) -> u64 {
        match self.rack.and_then(|r| r.phase(&plug::key(owner, insert))) {
            Some(plug::Phase::Ready(u)) => u.id(),
            _ => 0,
        }
    }

    fn audio(&self, c: &Clip) -> Option<(Arc<Pcm>, f64)> {
        self.sound(c).map(|(s, at)| (s.pcm, at * self.bank.rate() as f64))
    }

    fn ara(&self, t: &Track) -> Option<plug::Ara> {
        let (i, p) = ara::insert_of(t).filter(|x| x.0.on)?;
        let (units, clips) = self.rack?.ara(&plug::key(&t.id, Some(i.id)), &p.id)?;
        Some(plug::Ara { insert: i.id, units, clips })
    }
}

/// ファイルを調べて、曲の素材にする（動画なら、映像の大きさと速さも）
pub fn media(p: &Path) -> Result<Media> {
    let i = lemonteavideo_media::probe::probe(p).map_err(|e| tf!("{} を読めません: {e}", p.display()))?;
    let a = i.audio.first().ok_or_else(|| tf!("{} には、音声が入っていません", p.display()))?;
    let secs = i.duration.as_f64();
    if secs <= 0.0 {
        return Err(tf!("{} の長さが分かりません", p.display()));
    }
    // 音声のファイルに入ったジャケットの画像は、映像に数えない。大きさは、映すときの形で
    let video = i.video.as_ref().filter(|v| !v.still).map(|v| lemonteavideo_core::SourceFx::auto_for(v).apply_info(v)).filter(|v| v.width > 0 && v.height > 0);
    let video = video.map(|v| Video { width: v.width, height: v.height, rate: v.frame_rate });
    Ok(Media { path: p.to_string_lossy().into_owned(), secs, rate: a.sample_rate, channels: a.channels, codec: a.codec.clone(), video, ..Default::default() })
}

/// 同じファイルを指しているか（大文字・小文字の違いは見ない）
pub fn same_file(a: &Path, b: &Path) -> bool {
    a == b || a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::engine::{Engine, Out};
    use lemonteavideo_song::edit::ClipChange;
    use lemonteavideo_song::model::{AudioClip, Media, TrackKind};
    use lemonteavideo_song::{Editor, Op, Tempo};

    /// メモリーの目安を超えた曲は、ファイルから少しずつ読んで、同じ音になる
    #[test]
    fn a_big_song_sounds_the_same_from_the_file() {
        let dir = std::env::temp_dir().join(format!("ltv-room-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut e = Editor::new(Song::default());
        let mut s = 9u32;
        for i in 0..3 {
            let p = dir.join(format!("{i}.wav"));
            let x: Vec<f64> = (0..48000 * 7).map(|k| { s = s.wrapping_mul(1664525).wrapping_add(1013904223); (s >> 8) as f64 / (1 << 24) as f64 * 0.2 + (k as f64 * 0.03 * (i + 1) as f64).sin() * 0.2 }).collect();
            wav(&p, &x);
            let m = e.apply(Op::AddMedia { media: Media { path: p.to_string_lossy().into(), secs: 7.0, rate: 48000, channels: 1, ..Default::default() } }).unwrap().created[0].clone();
            e.apply(Op::AddTrack { track: Track { kind: TrackKind::Audio, clips: vec![Arc::new(Clip::audio(i * 1000, AudioClip::new(&m, 0.5, 6.0)))], ..Default::default() }, index: None }).unwrap();
        }
        // 1 つは、高さを変えたもの（素材の全部が要る）
        let id = e.song().tracks[2].clips[0].id.clone();
        e.apply(Op::SetClips { clips: vec![ClipChange { id, pitch: Some(3.0), stretch: Some(Stretch::Tape), speed: Some(1.2), ..Default::default() }] }).unwrap();
        let stop = AtomicBool::new(false);
        let make = |room: Option<u64>| {
            let b = Bank::new(48000, Processing::Float32, None);
            if let Some(r) = room {
                b.set_room(r);
            }
            let x = crate::render::collect(e.song(), &b, crate::render::Span::of(e.song(), None), &[crate::render::Target::Master], &stop).unwrap().remove(0);
            (x, b)
        };
        let ((a, _), (z, b)) = (make(None), make(Some(0)));
        assert!(a == z);
        let v = b.view(e.song());
        let far = |i: usize| matches!(v.sound(&e.song().tracks[i].clips[0]).unwrap().0.pcm.data, Data::Far(_));
        assert_eq!([far(0), far(1), far(2)], [true, true, false]);
        // 画面の波形は、あとからできる
        let t = std::time::Instant::now();
        while v.wave(&e.song().tracks[0].clips[0]).is_none() {
            assert!(t.elapsed().as_secs() < 10);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        // 使っている間に書き換えられたら、読み直す
        wav(&dir.join("0.wav"), &vec![0.25; 48000 * 7]);
        let c = &e.song().tracks[0].clips[0];
        let mut x = [0f64; 10];
        let t = std::time::Instant::now();
        while x[0] != (0.25f64 * 32767.0).round() / 32768.0 {
            b.tidy(e.song());
            if let Some((s, _)) = v.sound(c) {
                s.pcm.read(0, 300_000, &mut x);
            }
            assert!(t.elapsed().as_secs() < 10, "{x:?}");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        drop(v);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// 48 kHz・モノラルの WAV（16 ビット）
    pub(crate) fn wav(path: &Path, x: &[f64]) {
        let mut b = Vec::new();
        b.extend(b"RIFF");
        b.extend((36 + x.len() as u32 * 2).to_le_bytes());
        b.extend(b"WAVEfmt ");
        b.extend(16u32.to_le_bytes());
        [1u16, 1].iter().for_each(|v| b.extend(v.to_le_bytes()));
        [48000u32, 96000].iter().for_each(|v| b.extend(v.to_le_bytes()));
        [2u16, 16].iter().for_each(|v| b.extend(v.to_le_bytes()));
        b.extend(b"data");
        b.extend((x.len() as u32 * 2).to_le_bytes());
        x.iter().for_each(|v| b.extend(((v * 32767.0).round() as i16).to_le_bytes()));
        std::fs::write(path, b).unwrap();
    }

    fn play(song: &Arc<Song>, bank: &Bank, secs: f64) -> Vec<f64> {
        assert_eq!(bank.wait(song, &AtomicBool::new(false)).unwrap(), vec![]);
        let mut e = Engine::new(48000.0, bank.processing());
        e.set_song(song, &bank.view(song));
        e.reset();
        e.play(true);
        let n = (secs * 48000.0) as usize;
        let mut v = [vec![0.0; n], vec![0.0; n], vec![0.0; n], vec![0.0; n]];
        let [a, b, c, d] = &mut v;
        e.process(Out { master: [a, b], cue: [c, d] });
        v[0].clone()
    }

    /// くり返すスライス: 長い音符でも、音符と一緒に終わる（時計の丸めがたまって、頭に戻らない）。ペダルを踏んでいる間は、音符が終わっても続く
    #[test]
    fn repeats_keep_time_and_follow_the_pedal() {
        use lemonteavideo_song::slicer::{FIRST, Long};
        let dir = std::env::temp_dir().join(format!("ltv-repeats-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("v.wav");
        wav(&p, &(0..48000).map(|i| (i as f64 * 0.05).sin() * 0.5).collect::<Vec<_>>());
        let mut e = Editor::new(Song { tempo: vec![Tempo { at: 0, bpm: 120.0, ramp: false }], ..Default::default() });
        let m = e.apply(Op::AddMedia { media: Media { path: p.to_string_lossy().into(), secs: 1.0, channels: 1, ..Default::default() } }).unwrap().created[0].clone();
        let mut kit = Slicer { long: Long::Repeat, ..Slicer::spread(&m, &[(0.0, 0.5)], FIRST) };
        let t = e.apply(Op::AddTrack { track: Track { source: kit.clone().into_source(), ..Default::default() }, index: None }).unwrap().created[0].clone();
        // `at` 秒からの 0.05 秒の、いちばん大きい所
        let peaks = |e: &Editor, rate: u32, at: &[f64]| -> Vec<bool> {
            let bank = Bank::new(rate, Processing::Float32, None);
            assert_eq!(bank.wait(e.song(), &AtomicBool::new(false)).unwrap(), vec![]);
            let mut g = Engine::new(rate as f64, Processing::Float32);
            g.set_song(e.song(), &bank.view(e.song()));
            g.reset();
            g.play(true);
            let n = ((at.iter().fold(0.0, |m: f64, v| m.max(*v)) + 0.1) * rate as f64) as usize;
            let mut v = [vec![0.0; n], vec![0.0; n], vec![0.0; n], vec![0.0; n]];
            let [a, b, c, d] = &mut v;
            g.process(Out { master: [a, b], cue: [c, d] });
            at.iter().map(|s| (s * rate as f64) as usize).map(|i| v[0][i..i + rate as usize / 20].iter().any(|x| x.abs() > 1e-3)).collect()
        };
        // 32 秒 = ちょうど 64 回
        let clip = |ticks: i64, pedal: Option<i64>| {
            let mut c = Clip::notes(0, TICKS * 80, vec![lemonteavideo_song::Note::new(0, ticks, FIRST, 100)]);
            if let (Some(to), lemonteavideo_song::Body::Notes(n)) = (pedal, &mut c.body) {
                let hold = |at: i64, value: f64| lemonteavideo_song::Point { at, value, shape: lemonteavideo_song::Shape::Hold };
                n.controls.insert("cc64".into(), Arc::new(vec![hold(0, 127.0), hold(to, 0.0)]));
            }
            Arc::new(c)
        };
        let id = e.apply(Op::AddClips { track: t.clone(), clips: vec![clip(TICKS * 64, None).as_ref().clone()] }).unwrap().created[0].clone();
        for (rate, whole) in [(44100, true), (44100, false), (96000, true)] {
            kit.whole = whole;
            e.apply(Op::SetTrack { id: t.clone(), name: None, color: None, source: Some(kit.clone().into_source()), fixed: None, index: None }).unwrap();
            assert_eq!(peaks(&e, rate, &[31.9, 32.05, 32.3]), [true, false, false], "{rate} {whole}");
        }
        // 1.2 秒の音符。ペダルは 4 秒まで
        kit.whole = false;
        e.apply(Op::SetTrack { id: t.clone(), name: None, color: None, source: Some(kit.clone().into_source()), fixed: None, index: None }).unwrap();
        e.apply(Op::RemoveClips { ids: vec![id] }).unwrap();
        e.apply(Op::AddClips { track: t.clone(), clips: vec![clip(TICKS * 12 / 5, Some(TICKS * 8)).as_ref().clone()] }).unwrap();
        assert_eq!(peaks(&e, 48000, &[1.0, 1.6, 2.6, 3.8, 4.3]), [true, true, true, true, false]);
        // 2 秒 (ちょうど 4 回) の音符と一緒にペダルを上げたら、もう 1 回は鳴らない
        for whole in [false, true] {
            kit.whole = whole;
            e.apply(Op::SetTrack { id: t.clone(), name: None, color: None, source: Some(kit.clone().into_source()), fixed: None, index: None }).unwrap();
            let old: Vec<String> = e.song().track(&t).unwrap().clips.iter().map(|c| c.id.clone()).collect();
            e.apply(Op::RemoveClips { ids: old }).unwrap();
            e.apply(Op::AddClips { track: t.clone(), clips: vec![clip(TICKS * 4, Some(TICKS * 4)).as_ref().clone()] }).unwrap();
            assert_eq!(peaks(&e, 48000, &[1.9, 2.01, 2.2]), [true, false, false], "{whole}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// スライサー: 強さ 100 なら、素材と同じ音が同じ大きさで鳴る。切り方を変えている間も、前の音で鳴り続ける
    #[test]
    fn slices_play_the_material_as_it_is() {
        use lemonteavideo_song::slicer::{FIRST, Long};
        #[track_caller]
        fn same(a: &[f64], b: &[f64]) {
            if let Some(i) = a.iter().zip(b).position(|(a, b)| a != b) {
                panic!("{i} 番目から違う: {:?} {:?}", &a[i..(i + 4).min(a.len())], &b[i..(i + 4).min(b.len())]);
            }
            assert_eq!(a.len(), b.len());
        }
        let dir = std::env::temp_dir().join(format!("ltv-slices-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("v.wav");
        let mut s = 5u32;
        let x: Vec<f64> = (0..96000).map(|_| { s = s.wrapping_mul(1664525).wrapping_add(1013904223); (s >> 8) as f64 / (1 << 24) as f64 - 0.5 }).collect();
        wav(&p, &x);
        let kept: Vec<f64> = x.iter().map(|v| (v * 32767.0).round() / 32768.0).collect();
        let mut e = Editor::new(Song { tempo: vec![Tempo { at: 0, bpm: 120.0, ramp: false }], ..Default::default() });
        let m = e.apply(Op::AddMedia { media: Media { path: p.to_string_lossy().into(), secs: 2.0, channels: 1, ..Default::default() } }).unwrap().created[0].clone();
        // 0.25 秒から 0.2 秒を、1 拍目（0.5 秒）に。1 秒から 0.5 秒を、0.1 秒だけ
        let kit = Slicer::spread(&m, &[(0.25, 0.2), (1.0, 0.5)], FIRST);
        let notes = vec![lemonteavideo_song::Note::new(TICKS, TICKS, FIRST, 100), lemonteavideo_song::Note::new(TICKS * 2, TICKS / 5, FIRST + 1, 100)];
        let t = e.apply(Op::AddTrack { track: Track { source: kit.clone().into_source(), clips: vec![Arc::new(Clip::notes(0, TICKS * 8, notes))], ..Default::default() }, index: None }).unwrap().created[0].clone();
        for double in [false, true] {
            let bank = Bank::new(48000, if double { Processing::Float64 } else { Processing::Float32 }, None);
            let y = play(&e.song(), &bank, 1.5);
            assert!(y[..24000].iter().all(|v| *v == 0.0));
            // 端のごく短い所のほかは、同じ値
            same(&y[24060..24000 + 9600 - 200], &kept[12060..12000 + 9600 - 200]);
            assert!(y[24000 + 9600..48000].iter().all(|v| *v == 0.0));
            same(&y[48060..52800], &kept[48060..52800]);
            assert!(y[52800 + 1500..].iter().all(|v| *v == 0.0));
        }
        // 離しても最後まで・くり返し・逆から・音量
        let bank = Bank::new(48000, Processing::Float32, None);
        let set = |e: &mut Editor, p: &Slicer| drop(e.apply(Op::SetTrack { id: t.clone(), name: None, color: None, source: Some(p.clone().into_source()), fixed: None, index: None }).unwrap());
        set(&mut e, &Slicer { whole: true, ..kit.clone() });
        same(&play(&e.song(), &bank, 1.5)[52000..71800], &kept[52000..71800]);
        set(&mut e, &Slicer { long: Long::Repeat, ..kit.clone() });
        same(&play(&e.song(), &bank, 1.5)[24000 + 9660..24000 + 19000], &kept[12060..12000 + 9400]);
        let mut back = kit.clone();
        (back.slices[0].reverse, back.slices[0].gain_db) = (true, 20.0 * 0.5f64.log10());
        set(&mut e, &back);
        let y = play(&e.song(), &bank, 1.0);
        assert!((0..9000).all(|i| (y[24000 + 300 + i] - kept[12000 + 9600 - 301 - i] * 0.5).abs() < 1e-6));
        // 続けて鳴らすと、前の音は止まる（重なって大きくならない）
        let twice = vec![lemonteavideo_song::Note::new(0, TICKS, FIRST + 1, 100), lemonteavideo_song::Note::new(TICKS / 5, TICKS, FIRST + 1, 100)];
        let c = e.song().track(&t).unwrap().clips[0].id.clone();
        let before = e.song().track(&t).unwrap().clips[0].as_notes().unwrap().list.to_vec();
        e.apply(Op::SetNotes { clip: c.clone(), list: twice, keep_made: false }).unwrap();
        set(&mut e, &kit);
        same(&play(&e.song(), &bank, 0.5)[4800 + 1000..20000], &kept[48000 + 1000..48000 + 15200]);
        e.apply(Op::SetNotes { clip: c, list: before, keep_made: false }).unwrap();
        // 鳴らしている途中で切り方を変える: できるまでは前の音のまま、できたら次の音から変わる
        set(&mut e, &Slicer { long: Long::Repeat, ..kit.clone() });
        let mut g = Engine::new(48000.0, Processing::Float32);
        assert_eq!(bank.wait(&e.song(), &AtomicBool::new(false)).unwrap(), vec![]);
        g.set_song(&e.song(), &bank.view(&e.song()));
        g.play(true);
        let run = |g: &mut Engine, n: usize| { let mut v = [vec![0.0; n], vec![0.0; n], vec![0.0; n], vec![0.0; n]]; let [a, b, c, d] = &mut v; g.process(Out { master: [a, b], cue: [c, d] }); v[0].clone() };
        run(&mut g, 26000);
        let mut moved = kit.clone();
        moved.long = Long::Repeat;
        (moved.slices[0].from, moved.slices[1].from) = (0.3, 1.25);
        set(&mut e, &moved);
        g.set_song(&e.song(), &bank.view(&e.song()));
        same(&run(&mut g, 4000), &kept[14000..18000]);
        assert_eq!(bank.wait(&e.song(), &AtomicBool::new(false)).unwrap(), vec![]);
        g.set_song(&e.song(), &bank.view(&e.song()));
        same(&run(&mut g, 3000), &kept[18000..21000]);
        run(&mut g, 15000);
        // 前の音が消えたあと
        same(&run(&mut g, 4000)[1200..], &kept[61200..64000]);
        // 止めたら、くり返しも最後まで鳴らす音も、すぐ消える
        set(&mut e, &Slicer { whole: true, ..moved.clone() });
        bank.wait(&e.song(), &AtomicBool::new(false)).unwrap();
        g.set_song(&e.song(), &bank.view(&e.song()));
        g.seek(24000);
        g.play(true);
        assert!(run(&mut g, 2000).iter().any(|v| v.abs() > 0.1));
        g.play(false);
        run(&mut g, 2400);
        assert!(run(&mut g, 2400).iter().all(|v| *v == 0.0));
        // 音符の途中から鳴らしたら、音も途中から（映像と同じ）。離したあとも最後まで鳴らすものは、離したあとからでも
        for (whole, at) in [(false, 24000 + 4800), (true, 48000 + 12000usize)] {
            set(&mut e, &Slicer { whole, ..kit.clone() });
            bank.wait(&e.song(), &AtomicBool::new(false)).unwrap();
            g.set_song(&e.song(), &bank.view(&e.song()));
            g.seek(at as i64);
            g.play(true);
            let from = if whole { at } else { at - 12000 };
            same(&run(&mut g, 4000)[200..], &kept[from + 200..from + 4000]);
            g.play(false);
            run(&mut g, 4000);
        }
        // くり返しが、音符とちょうど同じ長さで終わるなら、頭の音は、もう 1 度鳴らない
        let c = e.song().track(&t).unwrap().clips[0].id.clone();
        for (whole, ticks) in [(false, TICKS), (true, TICKS), (true, TICKS - 1), (true, TICKS + 1)] {
            let list = vec![lemonteavideo_song::Note::new(0, ticks, FIRST, 100)];
            e.apply(Op::SetNotes { clip: c.clone(), list, keep_made: false }).unwrap();
            set(&mut e, &Slicer { long: Long::Repeat, whole, ..Slicer::spread(&m, &[(0.25, 0.25)], FIRST) });
            let y = play(&e.song(), &bank, 1.0);
            same(&y[12100..23700], &kept[12100..23700]);
            assert!(y[24400..].iter().all(|v| *v == 0.0), "{whole} {ticks}");
        }
        // 試し弾きを止めても、曲の音は鳴り続ける
        set(&mut e, &Slicer { whole: true, ..kit.clone() });
        e.apply(Op::SetNotes { clip: c, list: vec![lemonteavideo_song::Note::new(0, TICKS / 5, FIRST + 1, 100)], keep_made: false }).unwrap();
        bank.wait(&e.song(), &AtomicBool::new(false)).unwrap();
        g.set_song(&e.song(), &bank.view(&e.song()));
        g.seek(0);
        g.play(true);
        run(&mut g, 3000);
        g.send(&t, crate::event::Kind::press(u32::MAX, FIRST, 1.0));
        run(&mut g, 2000);
        g.send(&t, crate::event::Kind::Hush(Some(u32::MAX)));
        run(&mut g, 3000);
        same(&run(&mut g, 3000), &kept[48000 + 8000..48000 + 11000]);
        g.play(false);
        run(&mut g, 4000);
        // 手で弾いた、離しても最後まで鳴るスライス: 止める・移ると消える。鍵を押している間は、止めても鳴り続ける
        let (hand, key) = (crate::event::HAND + 9, FIRST);
        let loud = |v: Vec<f64>| v.iter().any(|v| v.abs() > 0.01);
        for stop in [false, true] {
            g.send(&t, crate::event::Kind::press(hand, key, 1.0));
            g.send(&t, crate::event::Kind::Off { note: hand, key });
            assert!(loud(run(&mut g, 3000)));
            if stop {
                g.play(true);
                g.play(false);
            } else {
                g.seek(96000);
            }
            run(&mut g, 2400);
            assert!(!loud(run(&mut g, 2400)), "{stop}");
        }
        g.send(&t, crate::event::Kind::press(hand, key, 1.0));
        g.play(true);
        g.play(false);
        run(&mut g, 2400);
        assert!(loud(run(&mut g, 2400)));
        g.send(&t, crate::event::Kind::Off { note: hand, key });
        g.seek(0);
        // 片付けても、使っているものは残る。素材がなければ、鳴らさずに知らせる
        bank.tidy(&e.song());
        assert!(bank.complete(&e.song()) && bank.pending() == 0);
        // 読めなかったファイルを戻して、もう一度試すと、鳴るようになる
        let (away, lost) = (dir.join("away.wav"), Bank::new(48000, Processing::Float32, None));
        std::fs::rename(&p, &away).unwrap();
        assert_eq!(lost.wait(&e.song(), &AtomicBool::new(false)).unwrap().len(), 1);
        let mut g = Engine::new(48000.0, Processing::Float32);
        g.set_song(&e.song(), &lost.view(&e.song()));
        std::fs::rename(&away, &p).unwrap();
        lost.retry();
        g.set_song(&e.song(), &lost.view(&e.song()));
        assert!(lost.pending() > 0);
        assert!(lost.wait(&e.song(), &AtomicBool::new(false)).unwrap().is_empty());
        g.set_song(&e.song(), &lost.view(&e.song()));
        g.play(true);
        assert!(run(&mut g, 4000).iter().any(|v| v.abs() > 0.1));
        std::fs::remove_dir_all(&dir).unwrap();
        let empty = Bank::new(48000, Processing::Float32, None);
        assert_eq!(empty.wait(&e.song(), &AtomicBool::new(false)).unwrap().len(), 1);
    }

    /// 音単位の編集: 変えた音だけが変わり、逆再生・速さ・全体の高さとも一緒に使える
    #[test]
    fn single_notes_of_a_voice_can_be_edited() {
        use crate::sing::pitch::{tests::sing, track};
        let dir = std::env::temp_dir().join(format!("ltv-sing-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("v.wav");
        let note = |t: f64| if (0.2..0.9).contains(&t) { Some(60.0) } else if (1.2..1.8).contains(&t) { Some(65.0) } else { None };
        let x: Vec<f64> = sing(48000, 2.0, note, |t| note(t).map_or(0.0, |_| 1.0)).into_iter().map(|v| v as f64).collect();
        wav(&p, &x);
        let mut e = Editor::new(Song::default());
        e.apply_all(vec![
            Op::AddMedia { media: Media { id: "m1".into(), path: p.to_string_lossy().into(), secs: 2.0, channels: 1, ..Default::default() } },
            Op::AddTrack { track: Track { kind: TrackKind::Audio, clips: vec![Arc::new(Clip::audio(0, AudioClip { stretch: Stretch::Voice, ..AudioClip::new("m1", 0.0, 2.0) }))], ..Default::default() }, index: None },
        ])
        .unwrap();
        let bank = Bank::new(48000, Processing::Float32, None);
        let plain = play(&e.song(), &bank, 2.0);
        let clip = e.song().tracks[0].clips[0].clone();
        let study = loop {
            match bank.view(&e.song()).study(&clip) {
                Some(s) => break s.unwrap(),
                None => std::thread::sleep(std::time::Duration::from_millis(5)),
            }
        };
        let mut notes = study.split();
        assert_eq!(notes.len(), 2);
        // 調べただけなら、音は変わらない
        e.apply(Op::SetVoice { clip: clip.id.clone(), voice: Some(Voice { notes: notes.clone(), ..Default::default() }) }).unwrap();
        assert_eq!(play(&e.song(), &bank, 2.0), plain);
        notes[1].pitch = 67.0;
        e.apply(Op::SetVoice { clip: clip.id.clone(), voice: Some(Voice { notes, ..Default::default() }) }).unwrap();
        let y = play(&e.song(), &bank, 2.0);
        assert_eq!(y[..52800], plain[..52800]);
        let stop = AtomicBool::new(false);
        let pitch = |y: &[f64], a: f64, b: f64, n: f64| {
            let c = track(y, 48000, &stop).unwrap();
            assert!(((a / 0.005) as usize..(b / 0.005) as usize).all(|i| (c.pitch[i] as f64 - n).abs() < 0.1), "{n}: {:?}", &c.pitch[(a / 0.005) as usize..(b / 0.005) as usize]);
        };
        pitch(&y, 0.25, 0.85, 60.0);
        pitch(&y, 1.27, 1.75, 67.0);
        // 逆から・半分の速さ・全体を 1 半音下げる
        e.apply(Op::SetClips { clips: vec![ClipChange { id: clip.id.clone(), reverse: Some(true), pitch: Some(-1.0), speed: Some(0.5), ..Default::default() }] }).unwrap();
        let y = play(&e.song(), &bank, 4.0);
        pitch(&y, 0.5, 1.5, 66.0);
        pitch(&y, 2.3, 3.5, 59.0);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// 何も掛けていなければ、素材と 1 ビットも変わらない（どちらの内部処理でも。64-bit float の素材は、64-bit のときだけ）
    #[test]
    fn untouched_sound_is_exact() {
        let dir = std::env::temp_dir().join(format!("ltv-exact-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut s = 7u64;
        let mut next = || { s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407); (s >> 11) as f64 / (1u64 << 53) as f64 * 1.6 - 0.8 };
        let x: Vec<f64> = (0..20000).map(|_| next()).collect();
        // 16 ビットと 64-bit float
        let (a, b) = (dir.join("a.wav"), dir.join("b.wav"));
        wav(&a, &x);
        let mut w = Vec::new();
        w.extend(b"RIFF");
        w.extend((36 + x.len() as u32 * 8).to_le_bytes());
        w.extend(b"WAVEfmt ");
        w.extend(16u32.to_le_bytes());
        [3u16, 1].iter().for_each(|v| w.extend(v.to_le_bytes()));
        [48000u32, 384000].iter().for_each(|v| w.extend(v.to_le_bytes()));
        [8u16, 64].iter().for_each(|v| w.extend(v.to_le_bytes()));
        w.extend(b"data");
        w.extend((x.len() as u32 * 8).to_le_bytes());
        x.iter().for_each(|v| w.extend(v.to_le_bytes()));
        std::fs::write(&b, w).unwrap();
        let round: Vec<f64> = x.iter().map(|v| (v * 32767.0).round() / 32768.0).collect();
        for (f, want, p) in [(&a, &round, Processing::Float32), (&a, &round, Processing::Float64), (&b, &x, Processing::Float64), (&b, &x.iter().map(|v| *v as f32 as f64).collect(), Processing::Float32)] {
            let mut e = Editor::new(Song { settings: lemonteavideo_song::Settings { audio_processing: p, ..Default::default() }, ..Default::default() });
            let t = e.apply(Op::AddTrack { track: Track { kind: TrackKind::Audio, ..Default::default() }, index: None }).unwrap().created[0].clone();
            let m = e.apply(Op::AddMedia { media: Media { path: f.to_string_lossy().into(), secs: 20000.0 / 48000.0, rate: 48000, channels: 1, ..Default::default() } }).unwrap().created[0].clone();
            e.apply(Op::AddClips { track: t, clips: vec![Clip::audio(TICKS, AudioClip::new(&m, 0.0, 20000.0 / 48000.0))] }).unwrap();
            let v = play(e.song(), &Bank::new(48000, p, None), 1.5);
            assert!(v[24000..44000] == want[..], "{p:?} {}", f.display());
            assert!(v[..24000].iter().chain(&v[44000..]).all(|s| *s == 0.0));
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    /// とても遅い速さ・とても長いクリップは、メモリーを使い切って落ちる前に断る
    #[test]
    fn absurd_lengths_are_refused() {
        let dir = std::env::temp_dir().join(format!("ltv-absurd-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("a.wav");
        wav(&f, &vec![0.5; 4800]);
        let bank = Bank::new(48000, Processing::Float32, None);
        for mode in [Stretch::Tape, Stretch::Voice, Stretch::Drums, Stretch::Music] {
            let key = |make: Make| SoundKey { path: f.clone(), stream: None, mono: true, make };
            let slow = |s: f64| Make::Shaped { speed: s.to_bits(), pitch: 0f64.to_bits(), mode: mode as u8, reverse: false, notes: Edits(None) };
            let long = |secs: f64| Make::Warped { points: vec![(0f64.to_bits(), 0f64.to_bits()), (secs.to_bits(), secs.to_bits())], pitch: 0f64.to_bits(), mode: mode as u8, reverse: true, notes: Edits(None) };
            for m in [slow(1e-12), slow(f64::MIN_POSITIVE), long(1e9), long(f64::MAX)] {
                assert!(bank.0.make(&key(m)).is_err_and(|e| e.contains("長すぎ")));
            }
            assert_eq!(bank.0.make(&key(slow(0.5))).unwrap().len(), 9600);
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    /// 読めないファイルは、鳴らす曲で使うときだけ失敗になる。書き換えられたファイルは、読み直す
    #[test]
    fn only_what_is_heard_has_to_be_there() {
        let dir = std::env::temp_dir().join(format!("ltv-needs-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (here, gone) = (dir.join("a.wav"), dir.join("ない.wav"));
        wav(&here, &vec![0.5; 48000]);
        let make = |f: &Path| {
            let mut e = Editor::new(Song::default());
            let t = e.apply(Op::AddTrack { track: Track { kind: TrackKind::Audio, ..Default::default() }, index: None }).unwrap().created[0].clone();
            let m = e.apply(Op::AddMedia { media: Media { path: f.to_string_lossy().into(), secs: 1.0, channels: 1, ..Default::default() } }).unwrap().created[0].clone();
            e.apply(Op::AddClips { track: t, clips: vec![Clip::audio(0, AudioClip::new(&m, 0.0, 1.0))] }).unwrap();
            e
        };
        let bank = Bank::new(48000, Processing::Float32, None);
        let go = AtomicBool::new(false);
        let mut bad = make(&gone);
        assert_eq!(bank.wait(bad.song(), &go).unwrap().len(), 1);
        // 前の曲の失敗は、この曲には関係ない
        let good = make(&here);
        assert!((play(good.song(), &bank, 0.5)[10000] - 0.5).abs() < 1e-3);
        // ミュートしたトラックの素材は、なくてもよい
        let id = bad.song().tracks[0].id.clone();
        bad.apply(Op::SetChannel { track: id, change: lemonteavideo_song::edit::ChannelChange { mute: Some(true), ..Default::default() } }).unwrap();
        assert!(bank.wait(bad.song(), &go).unwrap().is_empty());
        // 同じ大きさで書き換えても、更新日時で気づく
        std::thread::sleep(std::time::Duration::from_millis(20));
        wav(&here, &vec![0.25; 48000]);
        assert!((play(good.song(), &bank, 0.5)[10000] - 0.25).abs() < 1e-3);
        // なくなったときは、読んであるものを使う
        std::fs::remove_file(&here).unwrap();
        assert!((play(good.song(), &bank, 0.5)[10000] - 0.25).abs() < 1e-3);
        // 曲と置き場のサンプリングレートが違っても、速さは変わらない
        wav(&here, &vec![0.25; 48000]);
        let mut half = make(&here);
        half.apply(Op::SetSong { name: None, sample_rate: Some(24000), audio_processing: None, end: None, tail: Some(1.0), tuning: None }).unwrap();
        let v = crate::render::collect(half.song(), &bank, crate::render::Span { from: 0, len: 48000 }, &[crate::render::Target::Master], &go).unwrap();
        assert!((v[0][0][20000] - 0.25).abs() < 1e-3 && v[0][0][24200..].iter().all(|x| x.abs() < 1e-6));
        std::fs::remove_dir_all(&dir).ok();
    }

    /// つまみを動かしている間に通った値の分は、作り始めていなければ作らない。待っている側は、外されても頼み直す
    #[test]
    fn values_passed_on_the_way_are_not_made() {
        let dir = std::env::temp_dir().join(format!("ltv-prune-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("a.wav");
        wav(&p, &(0..240_000).map(|i| (i as f64 * 0.05).sin() * 0.5).collect::<Vec<_>>());
        let mut e = Editor::new(Song::default());
        let t = e.apply(Op::AddTrack { track: Track { kind: TrackKind::Audio, ..Default::default() }, index: None }).unwrap().created[0].clone();
        let m = e.apply(Op::AddMedia { media: Media { path: p.to_string_lossy().into(), secs: 5.0, channels: 1, ..Default::default() } }).unwrap().created[0].clone();
        let id = e.apply(Op::AddClips { track: t, clips: vec![Clip::audio(0, AudioClip::new(&m, 0.0, 5.0))] }).unwrap().created[0].clone();
        let bank = Bank::new(48000, Processing::Float32, None);
        let first = e.song().clone();
        let mut songs = Vec::new();
        for i in 1..60 {
            e.apply(Op::SetClips { clips: vec![ClipChange { id: id.clone(), pitch: Some(i as f64 * 0.1), ..Default::default() }] }).unwrap();
            bank.view(e.song()).ask();
            bank.prune(e.song());
            songs.push(e.song().clone());
        }
        // 途中の値の曲を待っても、ちゃんとそろう
        let stop = AtomicBool::new(false);
        assert!(bank.wait(&songs[30], &stop).unwrap().is_empty() && bank.complete(&songs[30]));
        assert!(bank.wait(e.song(), &stop).unwrap().is_empty() && bank.complete(e.song()));
        let made = bank.0.state.lock().unwrap().sounds.len();
        assert!(made < 12, "{made} 個も作った");
        assert!(bank.wait(&first, &stop).unwrap().is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }

    /// 時計のずれだけを直す歌は、テープと同じ作り方で。テープの歌を 1 音だけ直しても、全体の高さは変わらない
    #[test]
    fn tape_and_voice_meet_in_the_middle() {
        use crate::sing::pitch::{tests::sing, track};
        let dir = std::env::temp_dir().join(format!("ltv-tape-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("v.wav");
        let note = |t: f64| if (0.2..0.9).contains(&t) { Some(60.0) } else if (1.2..1.8).contains(&t) { Some(65.0) } else { None };
        let x: Vec<f64> = sing(48000, 2.0, note, |t| note(t).map_or(0.0, |_| 1.0)).into_iter().map(|v| v as f64).collect();
        wav(&p, &x);
        let mut e = Editor::new(Song::default());
        let clip = AudioClip { stretch: Stretch::Voice, speed: 1.0002, ..AudioClip::new("m1", 0.0, 2.0) };
        e.apply_all(vec![
            Op::AddMedia { media: Media { id: "m1".into(), path: p.to_string_lossy().into(), secs: 2.0, channels: 1, ..Default::default() } },
            Op::AddTrack { track: Track { kind: TrackKind::Audio, clips: vec![Arc::new(Clip::audio(0, clip))], ..Default::default() }, index: None },
        ])
        .unwrap();
        let bank = Bank::new(48000, Processing::Float32, None);
        let mode = |e: &Editor| match bank.view(e.song()).key(&e.song().tracks[0].clips[0]).unwrap().0.make { Make::Shaped { mode, .. } => mode, _ => 99 };
        assert_eq!(mode(&e), Stretch::Tape as u8);
        let id = e.song().tracks[0].clips[0].id.clone();
        e.apply(Op::SetClips { clips: vec![ClipChange { id: id.clone(), pitch: Some(1.0), ..Default::default() }] }).unwrap();
        assert_eq!(mode(&e), Stretch::Voice as u8);
        // 1.2 倍のテープ (+3.16 半音) で、2 音目だけを 2 半音上げる
        let study = Study::new(&x.iter().map(|v| *v as f32).collect::<Vec<_>>(), 48000, &AtomicBool::new(false)).unwrap();
        let mut notes = study.split();
        notes[1].pitch += 2.0;
        e.apply(Op::SetClips { clips: vec![ClipChange { id: id.clone(), pitch: Some(0.0), speed: Some(1.2), stretch: Some(Stretch::Tape), ..Default::default() }] }).unwrap();
        e.apply(Op::SetVoice { clip: id, voice: Some(Voice { notes, ..Default::default() }) }).unwrap();
        let y = play(e.song(), &bank, 2.0);
        let c = track(&y, 48000, &AtomicBool::new(false)).unwrap();
        let up = 12.0 * 1.2f64.log2();
        for (t, n) in [(0.45, 60.0 + up), (1.25, 67.0 + up)] {
            assert!((c.pitch[(t / 0.005) as usize] as f64 - n).abs() < 0.12, "{t}: {} {n}", c.pitch[(t / 0.005) as usize]);
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn clips_follow_speed_pitch_and_tempo() {
        let dir = std::env::temp_dir().join(format!("ltv-bank-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("a.wav");
        // 1 秒ごとに 200・300・400… Hz
        let mut p = 0.0f64;
        let x: Vec<f64> = (0..240_000).map(|i| { p += (200.0 + 100.0 * (i / 48000) as f64) / 48000.0; (p * 2.0 * std::f64::consts::PI).sin() * 0.5 }).collect();
        wav(&f, &x);
        let mut e = Editor::new(Song::default());
        let t = e.apply(Op::AddTrack { track: Track { kind: TrackKind::Audio, ..Default::default() }, index: None }).unwrap().created[0].clone();
        let m = e.apply(Op::AddMedia { media: Media { path: f.to_string_lossy().into(), secs: 5.0, rate: 48000, channels: 1, ..Default::default() } }).unwrap().created[0].clone();
        let base = AudioClip::new(&m, 1.0, 2.0);
        let id = e.apply(Op::AddClips { track: t, clips: vec![Clip::audio(0, base.clone())] }).unwrap().created[0].clone();
        let bank = Bank::new(48000, Processing::Float32, None);
        // その時刻の高さ（0 を上へ横切る間隔から）
        let hz = |v: &[f64], at: f64| {
            let a = (at * 48000.0) as usize;
            let s: Vec<f64> = (a..a + 4800).filter(|i| v[*i] < 0.0 && v[i + 1] >= 0.0).map(|i| i as f64 + v[i] / (v[i] - v[i + 1])).collect();
            48000.0 * (s.len() - 1) as f64 / (s[s.len() - 1] - s[0])
        };
        let check = |e: &mut Editor, a: AudioClip, want: &[(f64, f64)]| {
            e.apply(Op::SetClips { clips: vec![ClipChange { id: id.clone(), speed: Some(a.speed), bpm: Some(a.bpm), pitch: Some(a.pitch), stretch: Some(a.stretch), reverse: Some(a.reverse), ..Default::default() }] }).unwrap();
            let v = play(e.song(), &bank, 6.0);
            for (at, h) in want {
                let g = hz(&v, *at);
                assert!((g / h - 1.0).abs() < 0.01, "{at} 秒: {g} （{h} のはず）");
            }
            v
        };
        let v = check(&mut e, base.clone(), &[(0.5, 300.0), (1.5, 400.0)]);
        assert!(v[96010..].iter().all(|s| *s == 0.0), "範囲の外は鳴らない");
        check(&mut e, AudioClip { reverse: true, ..base.clone() }, &[(0.5, 400.0), (1.5, 300.0)]);
        check(&mut e, AudioClip { speed: 0.5, ..base.clone() }, &[(1.0, 300.0), (3.0, 400.0)]);
        check(&mut e, AudioClip { speed: 2.0, stretch: Stretch::Tape, ..base.clone() }, &[(0.2, 600.0), (0.7, 800.0)]);
        check(&mut e, AudioClip { pitch: 12.0, ..base.clone() }, &[(0.5, 600.0), (1.5, 800.0)]);
        // 素材は 120 BPM。曲が 120 → 60 に変わると、そこから半分の速さ
        let beat = AudioClip { bpm: Some(120.0), ..base };
        check(&mut e, beat.clone(), &[(0.5, 300.0), (1.5, 400.0)]);
        e.apply(Op::SetTempo { tempo: vec![Tempo { at: 0, bpm: 120.0, ramp: false }, Tempo { at: 2 * TICKS, bpm: 60.0, ramp: false }] }).unwrap();
        check(&mut e, beat, &[(0.5, 300.0), (1.3, 400.0), (2.6, 400.0)]);
        std::fs::remove_dir_all(&dir).ok();
    }
}
