//! スライサーの映像のコマ。素材の要る所だけを、先に小さく読んで持っておく（音符ごとに飛び飛びの所を映しても、すぐに出るように）。

use eframe::egui::{self, Color32, Pos2, Rect, TextureHandle, TextureOptions, pos2};
use lemonteavideo_media::video::{Matrix, OutFormat, RgbaFrame, ToRgba, VideoDecoder};
use lemonteavideo_song::Media;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, SystemTime};

/// 1 度に読む長さ（秒）
pub const CHUNK: f64 = 0.5;
/// コマの大きさの上限
const SIZE: (u32, u32) = (640, 360);
/// 持っておくコマの量の上限（バイト）
const ROOM: usize = if cfg!(target_pointer_width = "32") { 96 << 20 } else { 512 << 20 };
/// コマの間隔の下限（秒）。60 fps の素材は、1 つおきに
const GAP: f64 = 1.0 / 31.0;
/// 小さい絵の大きさと、持っておく数
const THUMB: (u32, u32) = (192, 108);
const THUMBS: usize = 600;
/// 続きから読んだ方が、頭出しをするより速い間（秒）
const NEAR: f64 = 1.5;
/// 頼まれるものがなければ、これだけ待ってからファイルを閉じる（開いたままだと、消す・名前を変えることができない）
const REST: Duration = Duration::from_secs(4);

/// 読む所: ファイルと、`CHUNK` の何番目か
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Key(Arc<str>, i64);

impl Key {
    /// 素材の `[a, b)` 秒に掛かる所
    pub fn span(path: &Arc<str>, a: f64, b: f64) -> impl Iterator<Item = Key> + '_ {
        let (i, j) = ((a.max(0.0) / CHUNK) as i64, ((b.max(a) - 1e-6).max(0.0) / CHUNK) as i64);
        (i..=j.max(i)).map(|k| Key(path.clone(), k))
    }
}

enum Slot {
    Loading,
    /// コマの並びと、最後に使った時
    Ready(Arc<Vec<RgbaFrame>>, u64),
    Failed,
}

fn bytes(v: &[RgbaFrame]) -> usize {
    v.iter().map(|f| f.data.len()).sum()
}

type Small = (Arc<str>, i64);

#[derive(Default)]
struct State {
    /// 要る所（頼む側ごと。先に要る順）
    want: HashMap<&'static str, Vec<Key>>,
    chunks: HashMap<Key, Slot>,
    held: usize,
    clock: u64,
    /// 小さい絵（素材の時刻は、ミリ秒で）
    ask: Vec<Small>,
    small: HashMap<Small, (Option<Arc<RgbaFrame>>, u64)>,
    /// 読んだファイルの、そのときの大きさと更新日時
    files: HashMap<Arc<str>, Option<(u64, SystemTime)>>,
    /// 書き換えられたものがあった回数（増えたら、開いたままのファイルを開き直す）
    turn: u64,
    started: bool,
    quit: bool,
}

impl State {
    /// 次に読む所。持っておける量を超える分は、読まない
    fn next(&mut self) -> Option<Key> {
        let mut room = ROOM / 10 * 9;
        let most = self.want.values().map(Vec::len).max().unwrap_or(0);
        let list = (0..most).flat_map(|i| self.want.values().filter_map(move |v| v.get(i)));
        let mut pick = None;
        for k in list {
            room = room.checked_sub(match self.chunks.get(k) {
                Some(Slot::Ready(v, _)) => bytes(v),
                Some(Slot::Failed) => 0,
                _ => OutFormat::Yuv420p.frame_bytes(SIZE.0, SIZE.1) * (CHUNK / GAP) as usize,
            })?;
            if !self.chunks.contains_key(k) {
                pick = Some(k.clone());
                break;
            }
        }
        let k = pick?;
        self.chunks.insert(k.clone(), Slot::Loading);
        Some(k)
    }

    /// 多すぎる分を、使っていないものから捨てる
    fn trim(&mut self) {
        if self.held <= ROOM {
            return;
        }
        let used: HashSet<&Key> = self.want.values().flatten().collect();
        let mut old: Vec<(bool, u64, Key, usize)> = self.chunks.iter().filter_map(|(k, s)| if let Slot::Ready(v, at) = s { Some((used.contains(k), *at, k.clone(), bytes(v))) } else { None }).collect();
        old.sort_by_key(|x| (x.0, x.1));
        for (_, _, k, n) in old {
            if self.held <= ROOM {
                break;
            }
            self.chunks.remove(&k);
            self.held -= n;
        }
    }
}

/// ファイルの大きさと更新日時
fn stamp(path: &str) -> Option<(u64, SystemTime)> {
    std::fs::metadata(path).ok().and_then(|m| Some((m.len(), m.modified().ok()?)))
}

struct Shared {
    state: Mutex<State>,
    wake: Condvar,
    ctx: egui::Context,
}

/// コマの置き場。落とすと、読むのをやめる
pub struct Reels(Arc<Shared>);

impl Drop for Reels {
    fn drop(&mut self) {
        self.0.state.lock().unwrap().quit = true;
        self.0.wake.notify_all();
    }
}

impl Reels {
    pub fn new(ctx: &egui::Context) -> Reels {
        Reels(Arc::new(Shared { state: Default::default(), wake: Condvar::new(), ctx: ctx.clone() }))
    }

    fn start(&self, s: &mut State) {
        if !s.started {
            s.started = true;
            // 初めて使う PC では、GPU の縮小の準備に何秒もかかる。先に裏で始めておけば、済むまでは CPU で縮めて出す
            lemonteavideo_media::hw::warm_up_cuda();
            for small in [false, true] {
                let me = self.0.clone();
                std::thread::Builder::new().name("slicer-film".into()).spawn(move || if small { thumbs(&me) } else { frames(&me) }).ok();
            }
        }
        self.0.wake.notify_all();
    }

    /// 要る所を頼む（先に要る順。`who` の前の頼みは取り替える）
    pub fn want(&self, who: &'static str, list: Vec<Key>) {
        let mut s = self.0.state.lock().unwrap();
        if s.want.get(who).is_none_or(|v| *v != list) {
            s.want.insert(who, list);
            self.start(&mut s);
        }
    }

    /// 読んだあとで書き換えられたファイルと、読めなかったファイルを、読み直す（窓に戻ってきたとき・「もう一度」のときに）
    pub fn refresh(&self) {
        let me = self.0.clone();
        // ネットワークのドライブもあるので、裏で確かめる
        std::thread::spawn(move || {
            let old: Vec<(Arc<str>, Option<(u64, SystemTime)>)> = me.state.lock().unwrap().files.iter().map(|(p, s)| (p.clone(), *s)).collect();
            let new: Vec<Arc<str>> = old.into_iter().filter(|(p, s)| stamp(p) != *s).map(|x| x.0).collect();
            let mut s = me.state.lock().unwrap();
            let mut freed = 0;
            s.chunks.retain(|k, x| {
                let keep = match x {
                    Slot::Loading => true,
                    Slot::Failed => false,
                    Slot::Ready(v, _) => {
                        let gone = new.contains(&k.0);
                        freed += if gone { bytes(v) } else { 0 };
                        !gone
                    }
                };
                keep
            });
            s.held -= freed;
            s.small.retain(|k, x| x.0.is_some() && !new.contains(&k.0));
            s.files.retain(|p, _| !new.contains(p));
            s.turn += !new.is_empty() as u64;
            drop(s);
            me.wake.notify_all();
            me.ctx.request_repaint();
        });
    }

    /// 素材の `t` 秒のコマ（まだ読んでいなければ None）。`from` は場面の頭（1 つおきに読んだコマで、前の場面のものを出さないように）
    pub fn frame(&self, path: &Arc<str>, t: f64, from: f64) -> Option<Pic> {
        let mut s = self.0.state.lock().unwrap();
        s.clock += 1;
        let now = s.clock;
        let k = (t.max(0.0) / CHUNK) as i64;
        let mut get = |k: i64| {
            let Some(Slot::Ready(v, at)) = s.chunks.get_mut(&Key(path.clone(), k)) else { return None };
            *at = now;
            Some(v.clone())
        };
        let here = get(k)?;
        let mut i = here.partition_point(|f| f.pts_secs <= t + 1e-4);
        if i < here.len() && (i > 0 && here[i - 1].pts_secs < from - 2e-3 || i == 0 && here[0].pts_secs - from < GAP && from < here[0].pts_secs) {
            i += 1;
        }
        if i > 0 {
            return Some(Pic(here, i - 1));
        }
        // 区切りの頭のコマは、前の区切りの最後にあることがある
        match get(k - 1).filter(|v| k > 0 && !v.is_empty()) {
            Some(v) => { let n = v.len() - 1; Some(Pic(v, n)) }
            None => (!here.is_empty()).then_some(Pic(here, 0)),
        }
    }

    /// 映像を読めない素材か
    pub fn failed(&self, path: &Arc<str>, t: f64) -> bool {
        matches!(self.0.state.lock().unwrap().chunks.get(&Key(path.clone(), (t.max(0.0) / CHUNK) as i64)), Some(Slot::Failed))
    }

    /// 小さい絵（まだなら頼む）
    pub fn small(&self, path: &Arc<str>, t: f64) -> Option<Arc<RgbaFrame>> {
        let mut s = self.0.state.lock().unwrap();
        s.clock += 1;
        let (now, k) = (s.clock, (path.clone(), (t.max(0.0) * 1000.0).round() as i64));
        if let Some((v, at)) = s.small.get_mut(&k) {
            *at = now;
            return v.clone();
        }
        if !s.ask.contains(&k) {
            // 画面を動かしている間の、もう見えない分は忘れる
            if s.ask.len() > 40 {
                s.ask.remove(0);
            }
            s.ask.push(k);
            self.start(&mut s);
        }
        None
    }
}

/// 読んだコマの 1 つ
#[derive(Clone)]
pub struct Pic(Arc<Vec<RgbaFrame>>, usize);

/// 開いたままのファイル（続きなら、頭出しをしないで読む）
struct Open {
    path: Arc<str>,
    v: VideoDecoder,
    /// 読んだけれど、次の区切りのコマ
    left: Option<RgbaFrame>,
    /// 次に読むコマの、およその時刻
    at: f64,
}

fn open(path: &Arc<str>, size: (u32, u32)) -> Option<Open> {
    // スマートフォンの縦の動画・インターレース・画素が正方形でない動画は、映すときの形で（素材の `video` の大きさと同じ決まり）
    if let Some(fx) = lemonteavideo_media::probe::probe(Path::new(&**path)).ok().and_then(|i| i.video).map(|v| lemonteavideo_core::SourceFx::auto_for(&v)).filter(|f| f.changes_picture()) {
        lemonteavideo_media::source_fx::register(Path::new(&**path), Some(fx));
    }
    let v = VideoDecoder::open_hw(Path::new(&**path), size.0, size.1, OutFormat::Yuv420p, false).ok()?;
    Some(Open { path: path.clone(), v, left: None, at: 0.0 })
}

impl Open {
    fn go(&mut self, t: f64) -> bool {
        if self.at <= t + 1e-3 && t - self.at < NEAR {
            return true;
        }
        self.left = None;
        self.at = t;
        self.v.seek(t).is_ok()
    }

    fn next(&mut self) -> Option<RgbaFrame> {
        let f = self.left.take().or_else(|| self.v.next_frame().ok().flatten())?;
        self.at = f.pts_secs;
        Some(f)
    }

    /// `t` 秒より前の、最後のコマ（映像が、音声より先に終わる動画で、そのあとに出すもの）
    fn last(&mut self, t: f64) -> Option<RgbaFrame> {
        for back in [1.0, 8.0, f64::MAX] {
            self.left = None;
            self.at = (t - back).max(0.0);
            self.v.seek(self.at).ok()?;
            let mut last = None;
            while let Some(f) = self.next().filter(|f| f.pts_secs <= t) {
                last = Some(f);
            }
            if last.is_some() || self.at <= 0.0 && back > t {
                return last;
            }
        }
        None
    }
}

fn take(slot: &mut Option<Open>, path: &Arc<str>, size: (u32, u32), t: f64) -> bool {
    if slot.as_ref().is_none_or(|o| o.path != *path) {
        *slot = open(path, size);
    }
    let ok = slot.as_mut().is_some_and(|o| o.go(t));
    if !ok {
        *slot = None;
    }
    ok
}

/// `k` の区切りのコマを読む
fn read(slot: &mut Option<Open>, k: &Key) -> Option<Vec<RgbaFrame>> {
    let (a, b) = (k.1 as f64 * CHUNK, (k.1 + 1) as f64 * CHUNK);
    if !take(slot, &k.0, SIZE, a) {
        return None;
    }
    let o = slot.as_mut()?;
    let mut v: Vec<RgbaFrame> = Vec::new();
    while let Some(f) = o.next() {
        if f.pts_secs >= b - 1e-4 {
            o.left = Some(f);
            break;
        }
        // 手前から読み進めている間のものは、区切りの頭のコマだけ
        if f.pts_secs < a && v.last().is_some_and(|l| l.pts_secs < a) {
            v.pop();
        }
        if v.last().is_none_or(|l| f.pts_secs - l.pts_secs >= GAP) {
            v.push(f);
        }
    }
    if v.is_empty() && o.left.is_none() {
        v.extend(o.last(b));
    }
    Some(v)
}

fn frames(me: &Shared) {
    lemonteavideo_media::cpu::place_thread(lemonteavideo_media::cpu::Work::Background);
    lemonteavideo_media::hw::quick_start_thread();
    let (mut slot, mut turn): (Option<Open>, u64) = (None, 0);
    loop {
        let k = {
            let mut s = me.state.lock().unwrap();
            loop {
                if s.quit {
                    return;
                }
                if let Some(k) = s.next() {
                    if std::mem::replace(&mut turn, s.turn) != s.turn {
                        slot = None;
                    }
                    break k;
                }
                let (g, t) = me.wake.wait_timeout(s, REST).unwrap();
                s = g;
                if t.timed_out() {
                    slot = None;
                }
            }
        };
        let t = std::time::Instant::now();
        let old = stamp(&k.0);
        let r = read(&mut slot, &k);
        // 確かめ用: 読むのに掛かった時間を書く
        if std::env::var_os("LEMONTEAVIDEO_DEBUG_PREVIEW").is_some() {
            println!("スライサーの映像: {} を {:.0} ms ({})", k.1, t.elapsed().as_secs_f64() * 1000.0, slot.as_ref().map_or(String::new(), |o: &Open| o.v.hw_label()));
        }
        let mut s = me.state.lock().unwrap();
        let now = s.clock;
        s.files.insert(k.0.clone(), old);
        match r {
            Some(v) => {
                s.held += bytes(&v);
                s.chunks.insert(k, Slot::Ready(Arc::new(v), now));
                s.trim();
            }
            None => drop(s.chunks.insert(k, Slot::Failed)),
        }
        drop(s);
        me.ctx.request_repaint();
    }
}

fn thumbs(me: &Shared) {
    lemonteavideo_media::cpu::place_thread(lemonteavideo_media::cpu::Work::Background);
    lemonteavideo_media::hw::quick_start_thread();
    let (mut slot, mut turn): (Option<Open>, u64) = (None, 0);
    loop {
        let k = {
            let mut s = me.state.lock().unwrap();
            loop {
                if s.quit {
                    return;
                }
                // 新しく頼まれたもの（今見えている所）から
                if let Some(k) = s.ask.pop() {
                    if std::mem::replace(&mut turn, s.turn) != s.turn {
                        slot = None;
                    }
                    break k;
                }
                let (g, t) = me.wake.wait_timeout(s, REST).unwrap();
                s = g;
                if t.timed_out() {
                    slot = None;
                }
            }
        };
        let t = k.1 as f64 / 1000.0;
        let old = stamp(&k.0);
        // 頼んだ時刻を過ぎる手前のコマ
        let f = take(&mut slot, &k.0, THUMB, t).then(|| {
            let o = slot.as_mut()?;
            let Some(mut f) = o.next() else { return o.last(t) };
            while f.pts_secs < t - 1e-3 {
                let Some(n) = o.next() else { break };
                if n.pts_secs > t + 1e-3 {
                    o.left = Some(n);
                    break;
                }
                f = n;
            }
            Some(f)
        });
        let mut s = me.state.lock().unwrap();
        let now = s.clock;
        s.files.insert(k.0.clone(), old);
        s.small.insert(k, (f.flatten().map(Arc::new), now));
        if s.small.len() > THUMBS {
            let mut v: Vec<u64> = s.small.values().map(|x| x.1).collect();
            v.sort_unstable();
            let old = v[THUMBS / 4];
            s.small.retain(|_, x| x.1 > old);
        }
        drop(s);
        me.ctx.request_repaint();
    }
}

/// YUV から RGB への行列（小さい映像は BT.601）
pub fn matrix(m: &Media) -> Matrix {
    if m.video.is_some_and(|v| v.height >= 720 || v.width >= 1280) { Matrix::Bt709 } else { Matrix::Bt601 }
}

/// 映像の縦横比
pub fn aspect(m: &Media) -> f32 {
    m.video.filter(|v| v.width > 0 && v.height > 0).map_or(16.0 / 9.0, |v| v.width as f32 / v.height as f32)
}

/// `r` の真ん中に、縦横比 `k` で収まる大きさ
pub fn inside(r: Rect, k: f32) -> Rect {
    let w = r.width().min(r.height() * k);
    Rect::from_center_size(r.center(), egui::vec2(w, w / k))
}

/// 1 つの映像を出す所（同じコマを、2 度は送らない）
#[derive(Default)]
pub struct Screen {
    tex: Option<TextureHandle>,
    shown: Option<(usize, usize)>,
    conv: ToRgba,
}

impl Screen {
    fn put(&mut self, ctx: &egui::Context, f: &RgbaFrame, id: (usize, usize), m: Matrix) {
        if self.shown == Some(id) {
            return;
        }
        let Ok(f) = self.conv.convert(f, SIZE.0, SIZE.1, m) else { return };
        let img = lemonteavideo_ui::rgba_image(f.width as usize, f.height as usize, &f.data);
        self.shown = Some(id);
        match &mut self.tex {
            Some(t) => t.set(img, TextureOptions::LINEAR),
            None => self.tex = Some(ctx.load_texture("slicer-film", img, TextureOptions::LINEAR)),
        }
    }

    /// コマを替える
    pub fn show(&mut self, ctx: &egui::Context, p: &Pic, m: Matrix) {
        self.put(ctx, &p.0[p.1], (Arc::as_ptr(&p.0) as usize, p.1), m);
    }

    pub fn show_small(&mut self, ctx: &egui::Context, f: &Arc<RgbaFrame>, m: Matrix) {
        self.put(ctx, f, (Arc::as_ptr(f) as usize, usize::MAX), m);
    }

    /// 今のコマを `r` いっぱいに描く。`flip` なら左右を入れ替えて
    pub fn paint(&self, p: &egui::Painter, r: Rect, flip: bool) {
        if let Some(t) = &self.tex {
            let uv: [Pos2; 2] = if flip { [pos2(1.0, 0.0), pos2(0.0, 1.0)] } else { [pos2(0.0, 0.0), pos2(1.0, 1.0)] };
            p.image(t.id(), r, Rect::from_min_max(uv[0], uv[1]), Color32::WHITE);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wait<T>(mut f: impl FnMut() -> Option<T>) -> T {
        let t = std::time::Instant::now();
        loop {
            if let Some(v) = f() {
                return v;
            }
            assert!(t.elapsed().as_secs() < 30, "時間切れ");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    /// 開く・頭出し・読むのに掛かる時間を見る: `LTV_FILM_FILE` に動画のファイル
    #[test]
    #[ignore]
    fn show_the_speed_of_a_file() {
        let Some(f) = std::env::var_os("LTV_FILM_FILE") else { return };
        let path: Arc<str> = f.to_string_lossy().into();
        for (name, hw, size) in [("GPU", true, SIZE), ("CPU", false, SIZE), ("GPU 小", true, THUMB), ("CPU 小", false, THUMB)] {
            lemonteavideo_media::hw::quick_start_thread();
            let t = std::time::Instant::now();
            let v = if hw { VideoDecoder::open_hw(Path::new(&*path), size.0, size.1, OutFormat::Yuv420p, false) } else { VideoDecoder::open_with(Path::new(&*path), size.0, size.1, OutFormat::Yuv420p, false) }.unwrap();
            let opened = t.elapsed();
            let mut slot = Some(Open { path: path.clone(), v, left: None, at: 0.0 });
            let mut line = format!("{name}: 開く {:.0} ms ({})", opened.as_secs_f64() * 1000.0, slot.as_ref().unwrap().v.hw_label());
            for k in [0i64, 1, 2, 9, 3, 12, 6] {
                let t = std::time::Instant::now();
                let n = read(&mut slot, &Key(path.clone(), k)).map_or(0, |v| v.len());
                line += &format!(" / {k}: {n} コマ {:.0} ms", t.elapsed().as_secs_f64() * 1000.0);
            }
            println!("{line}");
        }
    }

    /// 飛び飛びの所を頼んでも、その時刻のコマが出る。小さい絵も
    #[test]
    fn frames_come_from_the_right_place() {
        let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testmedia/cam1.mov");
        let Ok(i) = lemonteavideo_media::probe::probe(&p) else { return eprintln!("testmedia がないので飛ばす") };
        let secs = i.duration.as_f64();
        let path: Arc<str> = p.to_string_lossy().into();
        let r = Reels::new(&egui::Context::default());
        let at = [secs * 0.6, 0.0, secs * 0.3, secs * 0.3 + 0.7];
        r.want("a", at.iter().flat_map(|t| Key::span(&path, *t, t + 0.2)).collect());
        for t in at {
            let f = wait(|| r.frame(&path, t, 0.0));
            let f = &f.0[f.1];
            assert!(f.pts_secs <= t + 1e-3 && f.pts_secs > t - 0.08 || t == 0.0 && f.pts_secs < 0.1, "{t}: {}", f.pts_secs);
            assert!(f.width <= SIZE.0 && f.height <= SIZE.1 && f.data.len() == OutFormat::Yuv420p.frame_bytes(f.width, f.height));
        }
        for t in [1.0, secs * 0.5, 0.25] {
            let f = wait(|| r.small(&path, t));
            assert!((f.pts_secs - t).abs() < 0.08 && f.width <= THUMB.0, "{t}: {}", f.pts_secs);
        }
        // ないファイルは、待ち続けない
        let none: Arc<str> = "Z:/ない.mp4".into();
        r.want("b", Key::span(&none, 0.0, 0.1).collect());
        wait(|| r.failed(&none, 0.0).then_some(()));
        assert!(r.frame(&none, 0.0, 0.0).is_none());
        assert_eq!(Key::span(&path, 0.4, 1.0).map(|k| k.1).collect::<Vec<_>>(), [0, 1]);
        assert_eq!(Key::span(&path, 1.0, 1.0).map(|k| k.1).collect::<Vec<_>>(), [2]);
    }

    /// 縦に撮った動画は立てて、映像が先に終わる動画は最後のコマで、60 fps の動画は場面の中のコマだけを出す。書き換えたら、読み直す
    #[test]
    fn odd_files_are_shown_as_they_should_be() {
        let ff = lemonteavideo_media::ffmpeg_exe::find();
        let d = std::env::temp_dir().join(format!("ltv-reel-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let make = |name: &str, args: &[&str]| -> Arc<str> {
            let p = d.join(name);
            assert!(std::process::Command::new(&ff).args(["-v", "error", "-y"]).args(args).arg(&p).status().unwrap().success(), "{name}");
            p.to_string_lossy().into()
        };
        // 上が赤・下が青の、60 fps で 1 秒の映像と、3 秒の音声
        let film = ["-f", "lavfi", "-i", "color=red:s=320x90:r=60:d=1,format=yuv420p,pad=320:180:0:0:blue", "-f", "lavfi", "-i", "sine=440:d=3", "-c:v", "mpeg4", "-q:v", "2", "-g", "30", "-c:a", "aac"];
        let plain = make("a.mp4", &film);
        let tall = make("tall.mp4", &["-display_rotation", "90", "-i", &plain, "-c", "copy"]);
        let r = Reels::new(&egui::Context::default());
        let get = |p: &Arc<str>, t: f64, from: f64| {
            r.want("a", Key::span(p, t, t + 0.01).collect());
            let f = wait(|| r.frame(p, t, from));
            let f = &f.0[f.1];
            (f.width, f.height, f.pts_secs)
        };
        let f = get(&plain, 0.2, 0.0);
        assert!(f.0 > f.1 && (f.2 - 0.2).abs() < 0.04, "{f:?}");
        let f = get(&tall, 0.2, 0.0);
        assert!(f.1 > f.0, "{f:?}");
        // 音声だけが続く所
        for t in [1.2, 2.6] {
            let f = get(&plain, t, 0.9);
            assert!(f.2 > 0.9 && f.2 <= 1.0, "{t}: {f:?}");
            assert!(wait(|| r.small(&plain, t)).pts_secs > 0.9);
        }
        // どのコマから始まる場面でも、その前のコマは出さない
        for k in 6..18 {
            let from = k as f64 / 60.0;
            assert!(get(&plain, from, from).2 > from - 2e-3, "{k}");
        }
        // 書き換えると、新しい方が出る
        std::thread::sleep(Duration::from_millis(20));
        let small = make("b.mp4", &["-f", "lavfi", "-i", "testsrc=s=160x160:r=30:d=1", "-c:v", "mpeg4"]);
        wait(|| std::fs::copy(&*small, &*plain).ok());
        r.refresh();
        r.want("a", Key::span(&plain, 0.2, 0.21).collect());
        wait(|| r.frame(&plain, 0.2, 0.0).filter(|f| f.0[f.1].width == f.0[f.1].height).map(|_| ()));
        drop(r);
        wait(|| std::fs::remove_dir_all(&d).ok());
    }

    /// 持っておく量を超えたら、使っていないものから捨てる
    #[test]
    fn unused_frames_are_dropped_first() {
        let mut s = State::default();
        let path: Arc<str> = "a".into();
        let one = || RgbaFrame { pts_secs: 0.0, width: 2, height: 2, format: OutFormat::Yuv420p, data: vec![0; ROOM / 4], gpu: None };
        for i in 0..6 {
            s.chunks.insert(Key(path.clone(), i), Slot::Ready(Arc::new(vec![one()]), 10 - i as u64));
            s.held += ROOM / 4;
        }
        s.want.insert("a", vec![Key(path.clone(), 5), Key(path.clone(), 9)]);
        s.trim();
        let mut left: Vec<i64> = s.chunks.keys().map(|k| k.1).collect();
        left.sort();
        assert_eq!((left, s.held), (vec![0, 1, 2, 5], ROOM));
        // いっぱいのときは、頼まれていても読まない分がある
        s.want.insert("a", (0..3).chain([5, 9]).map(|i| Key(path.clone(), i)).collect());
        assert!(s.next().is_none());
        s.want.insert("a", vec![Key(path.clone(), 9), Key(path.clone(), 1)]);
        assert_eq!(s.next(), Some(Key(path.clone(), 9)));
        assert!(s.next().is_none());
    }
}
