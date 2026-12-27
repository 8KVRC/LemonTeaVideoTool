//! 大きな素材（プロキシのない 4K・8K など）をたくさん並べたマルチカメラのタイルを、数本のスレッドで交代に 1 枚ずつ読む。
//!
//! 全部を同時に開くと、GPU のメモリー（8K は 1 本で 1.3 GB ほど）が足りなくなり、CPU で読むことになった分が本体のメモリーも
//! 使い切る（8K を 40 台で 43 GB）。ここでは、読むたびに開いて、1 枚出したら閉じる。長く更新していないタイルから順に。
//! 再生中は手前のキーフレームを出し（1 秒に 1 回まで）、止めている間はその時刻のコマを出す。

use lemonteavideo_media::video::{Matrix, OutFormat, RgbaFrame, VideoDecoder};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// 同時に読む本数。再生中は 1 本だけ（同じ GPU のデコーダーで読んでいるプレビューの再生を妨げない）
const WORKERS: usize = 4;
/// 再生中に、同じタイルを読み直すまでの時間
const AGAIN: Duration = Duration::from_secs(1);

/// タイルに出したいもの
#[derive(Clone, PartialEq, Debug)]
pub struct Shot {
    pub path: PathBuf,
    /// 映像が何本もあるファイルの、別の映像トラックの番号
    pub stream: Option<u32>,
    pub size: (u32, u32),
    pub matrix: Matrix,
    /// 素材の時刻（秒）
    pub t: f64,
}

struct Tile {
    want: Shot,
    /// 最後に読んだもの（読めなかったものも）と、その時刻・順番
    shown: Option<Shot>,
    at: Option<Instant>,
    order: u64,
    busy: bool,
    ready: Option<Result<RgbaFrame, String>>,
}

#[derive(Default)]
struct State {
    tiles: HashMap<String, Tile>,
    playing: bool,
    order: u64,
    /// 読んだ枚数（確認用）
    decoded: u64,
    quit: bool,
}

impl State {
    /// 次に読むタイル: 読み直しの要るものの中で、最も長く更新していないもの
    fn next(&self) -> Option<String> {
        if self.playing && self.tiles.values().any(|t| t.busy) {
            return None;
        }
        self.tiles.iter().filter(|(_, t)| !t.busy && self.stale(t)).min_by_key(|(id, t)| (t.order, id.as_str())).map(|(id, _)| id.clone())
    }

    fn stale(&self, t: &Tile) -> bool {
        match &t.shown {
            None => true,
            Some(s) if *s == t.want => false,
            // 別の素材に替わったら、すぐに
            Some(s) if (&s.path, s.stream) != (&t.want.path, t.want.stream) => true,
            Some(_) => !self.playing || t.at.is_none_or(|a| a.elapsed() >= AGAIN),
        }
    }
}

pub struct Turns {
    shared: Arc<(Mutex<State>, Condvar)>,
    handles: Vec<std::thread::JoinHandle<()>>,
}

impl Turns {
    /// `waker`: 1 枚読めたときに呼ぶ（画面の描き直し）
    pub fn new(waker: crate::Waker) -> Self {
        let shared = Arc::new((Mutex::new(State::default()), Condvar::new()));
        let handles = (0..WORKERS)
            .filter_map(|i| {
                let (s, w) = (shared.clone(), waker.clone());
                std::thread::Builder::new().name(format!("tile turns {i}")).spawn(move || worker(s, w)).ok()
            })
            .collect();
        Turns { shared, handles }
    }

    /// 出したいものを伝える（`tiles` にないタイルはやめる）
    pub fn want(&self, tiles: Vec<(String, Shot)>, playing: bool) {
        let (m, cv) = &*self.shared;
        let mut s = m.lock().unwrap();
        s.playing = playing;
        s.tiles.retain(|id, _| tiles.iter().any(|(k, _)| k == id));
        for (id, want) in tiles {
            match s.tiles.get_mut(&id) {
                Some(t) => t.want = want,
                None => drop(s.tiles.insert(id, Tile { want, shown: None, at: None, order: 0, busy: false, ready: None })),
            }
        }
        cv.notify_all();
    }

    /// 読めたもの（なければ None。前の絵のまま）
    pub fn take(&self, id: &str) -> Option<Result<RgbaFrame, String>> {
        self.shared.0.lock().unwrap().tiles.get_mut(id)?.ready.take()
    }

    pub fn decoded(&self) -> u64 {
        self.shared.0.lock().unwrap().decoded
    }
}

impl Drop for Turns {
    fn drop(&mut self) {
        self.shared.0.lock().unwrap().quit = true;
        self.shared.1.notify_all();
        for h in self.handles.drain(..) {
            let _ = h.join();
        }
    }
}

fn worker(shared: Arc<(Mutex<State>, Condvar)>, waker: crate::Waker) {
    lemonteavideo_media::cpu::yield_to_ui();
    let (m, cv) = &*shared;
    loop {
        let (id, shot, exact) = {
            let mut s = m.lock().unwrap();
            loop {
                if s.quit {
                    return;
                }
                if let Some(id) = s.next() {
                    let exact = !s.playing;
                    let t = s.tiles.get_mut(&id).unwrap();
                    t.busy = true;
                    break (id, t.want.clone(), exact);
                }
                // 再生中は、時間がたつと読み直しの要るものが出てくる
                s = cv.wait_timeout(s, Duration::from_millis(200)).unwrap().0;
            }
        };
        let r = read(&shot, exact);
        let mut s = m.lock().unwrap();
        s.order += 1;
        s.decoded += 1;
        let order = s.order;
        if let Some(t) = s.tiles.get_mut(&id) {
            (t.busy, t.order, t.at) = (false, order, Some(Instant::now()));
            t.shown = Some(shot);
            // 読めても絵がない（終わりより後ろ）なら、前の絵のまま
            if let Some(r) = r.transpose() {
                t.ready = Some(r);
            }
        }
        drop(s);
        waker();
    }
}

fn read(shot: &Shot, exact: bool) -> Result<Option<RgbaFrame>, String> {
    let run = || -> lemonteavideo_media::Result<Option<RgbaFrame>> {
        let open = || VideoDecoder::open_stream(&shot.path, shot.stream, shot.size.0, shot.size.1, OutFormat::Rgba, false, true);
        let mut d = lemonteavideo_media::cpu::with_decode_limit(2, || lemonteavideo_media::hw::with_quick_start(open))?;
        d.set_matrix(shot.matrix);
        if exact { d.seek(shot.t)? } else { d.seek_near(shot.t)? }
        d.next_frame()
    };
    run().map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shot(p: &str, t: f64) -> Shot {
        Shot { path: p.into(), stream: None, size: (160, 90), matrix: Matrix::default(), t }
    }

    fn tile(want: Shot, shown: Option<Shot>, order: u64) -> Tile {
        Tile { want, shown, at: Some(Instant::now()), order, busy: false, ready: None }
    }

    /// 長く更新していないものから。もう出しているもの・読んでいる途中のもの・再生中に読んだばかりのものは飛ばす
    #[test]
    fn oldest_first() {
        let mut s = State::default();
        s.tiles.insert("a".into(), tile(shot("a", 1.0), Some(shot("a", 0.5)), 5));
        s.tiles.insert("b".into(), tile(shot("b", 1.0), Some(shot("b", 0.5)), 3));
        s.tiles.insert("c".into(), tile(shot("c", 1.0), Some(shot("c", 1.0)), 1));
        assert_eq!(s.next().as_deref(), Some("b"));
        s.tiles.get_mut("b").unwrap().busy = true;
        assert_eq!(s.next().as_deref(), Some("a"));
        s.tiles.insert("d".into(), tile(shot("d", 1.0), None, 0));
        assert_eq!(s.next().as_deref(), Some("d"));
        // 再生中は 1 本ずつで、同じタイルは 1 秒に 1 回まで。素材が替わったタイルはすぐ
        s.playing = true;
        assert_eq!(s.next(), None);
        s.tiles.get_mut("b").unwrap().busy = false;
        s.tiles.get_mut("d").unwrap().shown = Some(shot("d", 0.9));
        assert_eq!(s.next(), None);
        s.tiles.get_mut("a").unwrap().want = shot("a2", 1.0);
        assert_eq!(s.next().as_deref(), Some("a"));
    }

    /// 試験の素材で: 止めている間はその時刻のコマ、再生中は手前のキーフレーム
    #[test]
    fn reads_one_frame_each() {
        let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testmedia/cam1.mov");
        if !p.is_file() {
            return;
        }
        lemonteavideo_media::init();
        let turns = Turns::new(Arc::new(|| {}));
        let want = |t: f64, playing: bool| turns.want((0..6).map(|i| (format!("t{i}"), Shot { path: p.clone(), stream: None, size: (320, 180), matrix: Matrix::default(), t: t + i as f64 * 0.1 })).collect(), playing);
        let wait = || {
            let t0 = Instant::now();
            let mut got = HashMap::new();
            while got.len() < 6 && t0.elapsed() < Duration::from_secs(60) {
                for i in 0..6 {
                    if let Some(r) = turns.take(&format!("t{i}")) {
                        got.insert(i, r.unwrap());
                    }
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            got
        };
        want(3.0, false);
        let got = wait();
        assert_eq!(got.len(), 6);
        for (i, f) in &got {
            assert!((f.pts_secs - (3.0 + *i as f64 * 0.1)).abs() < 1.0 / 50.0, "{i}: {}", f.pts_secs);
            assert_eq!((f.width, f.height), (320, 180));
        }
        std::thread::sleep(AGAIN);
        want(6.0, true);
        let got = wait();
        assert_eq!(got.len(), 6);
        assert!(got.iter().all(|(i, f)| f.pts_secs <= 6.0 + *i as f64 * 0.1 + 1e-6 && f.pts_secs > 1.0), "{:?}", got.values().map(|f| f.pts_secs).collect::<Vec<_>>());
    }
}
