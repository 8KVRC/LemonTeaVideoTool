//! スライサーの映像のコマ。素材の要る所だけを、先に小さく読んで持っておく（音符ごとに飛び飛びの所を映しても、すぐに出るように）。

use eframe::egui::{self, Color32, Pos2, Rect, TextureHandle, TextureOptions, pos2};
use lemonteavideo_media::video::{Matrix, OutFormat, RgbaFrame, ToRgba, VideoDecoder};
use lemonteavideo_song::Media;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex};

/// 1 度に読む長さ（秒）
pub const CHUNK: f64 = 0.5;
/// コマの大きさの上限
const SIZE: (u32, u32) = (640, 360);
/// 持っておくコマの量の上限（バイト）
const ROOM: usize = 512 << 20;
/// コマの間隔の下限（秒）。60 fps の素材は、1 つおきに
const GAP: f64 = 1.0 / 31.0;
/// 小さい絵の大きさと、持っておく数
const THUMB: (u32, u32) = (192, 108);
const THUMBS: usize = 600;
/// 続きから読んだ方が、頭出しをするより速い間（秒）
const NEAR: f64 = 1.5;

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
    started: bool,
    quit: bool,
}

impl State {
    /// 次に読む所。持っておける量を超える分は、読まない
    fn next(&mut self) -> Option<Key> {
        let mut room = ROOM * 9 / 10;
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

    /// 素材の `t` 秒のコマ（まだ読んでいなければ None）
    pub fn frame(&self, path: &Arc<str>, t: f64) -> Option<Pic> {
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
        let i = here.partition_point(|f| f.pts_secs <= t + 1e-4);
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
    Some(v)
}

fn frames(me: &Shared) {
    lemonteavideo_media::cpu::place_thread(lemonteavideo_media::cpu::Work::Background);
    lemonteavideo_media::hw::quick_start_thread();
    let mut slot = None;
    loop {
        let k = {
            let mut s = me.state.lock().unwrap();
            loop {
                if s.quit {
                    return;
                }
                if let Some(k) = s.next() {
                    break k;
                }
                s = me.wake.wait(s).unwrap();
            }
        };
        let t = std::time::Instant::now();
        let r = read(&mut slot, &k);
        // 確かめ用: 読むのに掛かった時間を書く
        if std::env::var_os("LEMONTEAVIDEO_DEBUG_PREVIEW").is_some() {
            println!("スライサーの映像: {} を {:.0} ms ({})", k.1, t.elapsed().as_secs_f64() * 1000.0, slot.as_ref().map_or(String::new(), |o: &Open| o.v.hw_label()));
        }
        let mut s = me.state.lock().unwrap();
        let now = s.clock;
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
    let mut slot = None;
    loop {
        let k = {
            let mut s = me.state.lock().unwrap();
            loop {
                if s.quit {
                    return;
                }
                // 新しく頼まれたもの（今見えている所）から
                if let Some(k) = s.ask.pop() {
                    break k;
                }
                s = me.wake.wait(s).unwrap();
            }
        };
        let t = k.1 as f64 / 1000.0;
        // 頼んだ時刻を過ぎる手前のコマ
        let f = take(&mut slot, &k.0, THUMB, t).then(|| {
            let o = slot.as_mut()?;
            let mut f = o.next()?;
            while f.pts_secs < t - 1e-3 {
                let n = o.next()?;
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
            let f = wait(|| r.frame(&path, t));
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
        assert!(r.frame(&none, 0.0).is_none());
        assert_eq!(Key::span(&path, 0.4, 1.0).map(|k| k.1).collect::<Vec<_>>(), [0, 1]);
        assert_eq!(Key::span(&path, 1.0, 1.0).map(|k| k.1).collect::<Vec<_>>(), [2]);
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
