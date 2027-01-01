//! 止めている間だけ出す、細かい絵 (見回す表示)。
//!
//! 見回す表示は絵の一部を広げて見るので、粗くしないためには 8K をそのまま読むほどの大きさが要る。このアプリの再生の絵は 1 枚ごとに
//! CPU を通して画面へ送るので、その大きさでは 60 fps で流せない (RTX 5090 の PC でも 8K は 18 fps)。そこで、再生は流せる大きさ
//! ([`PLAY_W`]) で読み、止めたら、見えている大きさに足りる 1 枚を裏で読み直して差し替える。

use eframe::egui;
use lemonteavideo_media::cursor::FrameCursor;
use lemonteavideo_media::video::{OutFormat, VideoDecoder};
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// 見回す表示で、再生に使う絵の横の大きさの上限 (画素)
/// (古い Windows 向けの版は、CPU だけで読んで描くので、その頃の画面の幅まで)
pub const PLAY_W: f32 = if lemonteavideo_core::edition::LEGACY { 1024.0 } else { 3072.0 };
/// 位置が動かなくなってから読み始めるまで (シークバーを動かしている間は読まない)
const WAIT: Duration = Duration::from_millis(250);

/// どのファイルの、どの時刻の絵を、どの大きさで
#[derive(Clone, PartialEq, Debug)]
pub struct Key {
    pub path: PathBuf,
    /// ファイルの中の時刻 (秒)
    pub t: f64,
    pub size: (u32, u32),
}

#[derive(Default)]
struct State {
    /// 頼んだ絵と、その番号 (`asked`。同じ位置をもう一度頼んだときも見分ける)
    want: Option<(u64, Key)>,
    asked: u64,
    /// 読めた絵。読めなかったときは None (同じものを何度も読まない)
    got: Option<(Key, Option<egui::ColorImage>)>,
    quit: bool,
}

/// 読む側のスレッド。続けて 1 コマずつ送ったときのために、デコーダーを開いたまま待つ
struct Worker(Arc<(Mutex<State>, Condvar)>);

impl Drop for Worker {
    fn drop(&mut self) {
        // 読んでいる途中なら、その 1 枚が終わってから止まる (画面は待たせない)
        self.0.0.lock().unwrap().quit = true;
        self.0.1.notify_all();
    }
}

#[derive(Default)]
pub struct Still {
    /// 今の絵と、それが決まった時刻
    now: Option<(Key, Instant)>,
    worker: Option<Worker>,
    shown: Option<(Key, egui::TextureHandle)>,
}

impl Still {
    /// 今出している細かい絵の大きさ (自己テスト用)
    pub fn size(&self) -> Option<(u32, u32)> {
        self.shown.as_ref().map(|s| s.0.size)
    }

    /// `key` の細かい絵。まだ読めていなければ None (その間は再生の絵を出す)。`key` が None (再生中など) なら、持っているものを片付ける
    pub fn get(&mut self, ctx: &egui::Context, key: Option<Key>) -> Option<egui::TextureHandle> {
        let Some(key) = key else {
            *self = Still::default();
            return None;
        };
        if self.now.as_ref().is_none_or(|(k, _)| *k != key) {
            self.now = Some((key.clone(), Instant::now()));
            self.shown = None;
        }
        let since = self.now.as_ref().map_or(Duration::ZERO, |n| n.1.elapsed());
        if since < WAIT {
            ctx.request_repaint_after(WAIT - since);
            return None;
        }
        if self.shown.is_none() {
            let w = self.worker.get_or_insert_with(|| start(ctx.clone()));
            let mut s = w.0.0.lock().unwrap();
            if s.got.as_ref().is_some_and(|g| g.0 == key) {
                match s.got.take() {
                    // 渡したら、頼んだことも忘れる（ほかの位置へ動いてすぐ戻ったときに、頼み直せるように）
                    Some((_, Some(img))) => {
                        s.want = None;
                        self.shown = Some((key, ctx.load_texture("still", img, egui::TextureOptions::LINEAR)));
                    }
                    // 読めなかった: 覚えておいて、同じ位置では頼み直さない
                    none => s.got = none,
                }
            } else if s.want.as_ref().is_none_or(|w| w.1 != key) {
                let n = s.asked + 1;
                (s.asked, s.want) = (n, Some((n, key)));
                w.0.1.notify_all();
            }
        }
        self.shown.as_ref().map(|s| s.1.clone())
    }
}

fn start(ctx: egui::Context) -> Worker {
    let shared: Arc<(Mutex<State>, Condvar)> = Default::default();
    let s2 = shared.clone();
    let run = move || {
        lemonteavideo_media::cpu::place_thread(lemonteavideo_media::cpu::Work::Foreground);
        let (m, cv) = &*s2;
        let mut open: Option<(PathBuf, (u32, u32), FrameCursor)> = None;
        let mut done: Option<u64> = None;
        loop {
            let (number, key) = {
                let mut s = m.lock().unwrap();
                loop {
                    if s.quit {
                        return;
                    }
                    match &s.want {
                        Some((n, k)) if done != Some(*n) => break (*n, k.clone()),
                        _ => s = cv.wait(s).unwrap(),
                    }
                }
            };
            if open.as_ref().is_none_or(|(p, z, _)| (p, z) != (&key.path, &key.size)) {
                drop(open.take()); // 先に閉じる (GPU のデコーダーを 2 つ同時に開かない)
                let dec = lemonteavideo_media::hw::with_quick_start(|| VideoDecoder::open_hw(&key.path, key.size.0, key.size.1, OutFormat::Rgba, false));
                open = dec.ok().map(|mut d| {
                    // 再生の絵と同じく、ファイルの色の印のとおりに
                    d.use_own_matrix();
                    (key.path.clone(), key.size, FrameCursor::with_read_ahead(d, false))
                });
            }
            let img = open.as_mut().and_then(|(_, _, c)| {
                let f = c.frame_at(key.t).ok()??;
                Some(lemonteavideo_ui::rgba_image(f.width as usize, f.height as usize, &f.data))
            });
            if img.is_none() {
                open = None;
            }
            done = Some(number);
            m.lock().unwrap().got = Some((key, img));
            ctx.request_repaint();
        }
    };
    if let Err(e) = std::thread::Builder::new().name("still".into()).spawn(run) {
        eprintln!("細かい絵を読むスレッドを作れません: {e}");
    }
    Worker(shared)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 動かなくなってから、頼んだ大きさの、頼んだ時刻の絵が届く。位置が変わったら前の絵は出さない。再生中は片付ける
    #[test]
    fn sharp_picture_after_stopping() {
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testmedia/Proxies/cam1_Proxy.mov");
        if !src.exists() {
            eprintln!("素材がないので飛ばす");
            return;
        }
        let ctx = egui::Context::default();
        let mut still = Still::default();
        let key = |t: f64| Key { path: src.clone(), t, size: (640, 360) };
        assert!(still.get(&ctx, Some(key(1.0))).is_none(), "止まってすぐには読まない");
        let wait = |still: &mut Still, k: Key| {
            let t0 = Instant::now();
            loop {
                if let Some(t) = still.get(&ctx, Some(k.clone())) {
                    return t;
                }
                assert!(t0.elapsed() < Duration::from_secs(20), "絵が届かない");
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        let a = wait(&mut still, key(1.0));
        assert_eq!(a.resolution(), [640, 360]);
        // 位置を変えたら、読み終わるまでは出さない
        assert!(still.get(&ctx, Some(key(2.0))).is_none());
        let _ = wait(&mut still, key(2.0));
        // 読めないファイルでも、待ち続けずに再生の絵のまま
        let none = Key { path: "ない.mov".into(), t: 0.0, size: (640, 360) };
        for _ in 0..60 {
            assert!(still.get(&ctx, Some(none.clone())).is_none());
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(still.get(&ctx, None).is_none() && still.worker.is_none() && still.shown.is_none());
        ctx.tex_manager().write().take_delta().clear();
    }
}
