//! アングルごとの映像デコードスレッド。
//!
//! UI は毎フレーム「メディア内時刻 t」を要求し、スレッドは t の少し先までデコードしてキューに溜める。
//! シーク（世代番号の変更）を検知するとデコーダーをシークし直す。

use lemonteavideo_media::video::{RgbaFrame, VideoDecoder};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

const QUEUE_MAX: usize = 6;

pub struct Shared {
    pub want: f64,
    pub generation: u64,
    pub frames: VecDeque<RgbaFrame>,
    pub eof: bool,
    pub quit: bool,
    pub error: Option<String>,
    /// デコード済みフレーム数（統計用）
    pub decoded: u64,
    /// フレームが出来た・エラーになったときに呼ぶ（画面の描き直し）
    pub waker: Option<crate::Waker>,
}

pub struct AngleStream {
    pub shared: Arc<(Mutex<Shared>, Condvar)>,
    handle: Option<std::thread::JoinHandle<()>>,
    pub size: (u32, u32),
}

impl AngleStream {
    pub fn open(path: PathBuf, max_w: u32, max_h: u32) -> anyhow::Result<Self> {
        Self::open_with(path, max_w, max_h, false)
    }

    /// `hw` が true なら NVDEC + GPU 縮小を試す（8K 元素材を直接プレビューする場合）
    pub fn open_with(path: PathBuf, max_w: u32, max_h: u32, hw: bool) -> anyhow::Result<Self> {
        Self::open_as(path, None, max_w, max_h, hw, None, false)
    }

    /// `open_with` の、YUV → RGB の行列を選べるもの（動画編集のマルチカメラのタイルは、タイムラインの色空間の行列で
    /// メインのプレビューの合成と同じ色にする。`Matrix::of`）。`stream` は映像が何本もあるファイルの、別の映像トラックの番号
    /// `light`: 何十本も同時に開くタイル。デコードを 1 本のスレッドにして、画面・音声・プレビューに譲る
    pub fn open_matrix(path: PathBuf, stream: Option<u32>, max_w: u32, max_h: u32, hw: bool, matrix: lemonteavideo_media::video::Matrix, light: bool) -> anyhow::Result<Self> {
        Self::open_as(path, stream, max_w, max_h, hw, Some(matrix), light)
    }

    /// `matrix` が None なら、ファイルの色の印のとおりに
    fn open_as(path: PathBuf, stream: Option<u32>, max_w: u32, max_h: u32, hw: bool, matrix: Option<lemonteavideo_media::video::Matrix>, light: bool) -> anyhow::Result<Self> {
        // プレビューのデコードは前面の計算（CPU デコードのフレームスレッドを前面の候補に載せる。載せ分けをするときだけ）
        let _cpu = lemonteavideo_media::cpu::enter(lemonteavideo_media::cpu::Work::Foreground);
        let open = || lemonteavideo_media::hw::with_quick_start(|| VideoDecoder::open_stream(&path, stream, max_w, max_h, lemonteavideo_media::video::OutFormat::Rgba, false, hw));
        let mut dec = if light { lemonteavideo_media::cpu::with_decode_limit(1, open) } else { open() }?;
        match matrix {
            Some(m) => dec.set_matrix(m),
            None => dec.use_own_matrix(),
        }
        let size = dec.output_size();
        let shared = Arc::new((
            Mutex::new(Shared { want: 0.0, generation: 1, frames: VecDeque::new(), eof: false, quit: false, error: None, decoded: 0, waker: None }),
            Condvar::new(),
        ));
        let s2 = shared.clone();
        let handle = std::thread::Builder::new()
            .name(format!("video {}", path.display()))
            .spawn(move || worker(dec, s2, light))?;
        Ok(AngleStream { shared, handle: Some(handle), size })
    }

    /// フレームが出来たときに呼ぶものを設定する（画面の描き直しを頼む）
    pub fn set_waker(&self, w: crate::Waker) {
        self.shared.0.lock().unwrap().waker = Some(w);
    }

    /// 再生位置を飛ばす（キューを破棄してシーク）
    pub fn seek(&self, t: f64) {
        let (m, cv) = &*self.shared;
        let mut s = m.lock().unwrap();
        s.want = t;
        s.generation += 1;
        s.frames.clear();
        s.eof = false;
        cv.notify_all();
    }

    /// 時刻 t に表示すべきフレームを取り出す。新しいフレームがなければ None（前のフレームを表示し続ける）。
    /// t より古いフレームは捨てる。
    pub fn take_frame_for(&self, t: f64, frame_dur: f64) -> Option<RgbaFrame> {
        let (m, cv) = &*self.shared;
        let mut s = m.lock().unwrap();
        s.want = t;
        let mut best = None;
        while let Some(f) = s.frames.front() {
            if f.pts_secs <= t + lemonteavideo_media::cursor::eps(frame_dur) {
                best = s.frames.pop_front();
            } else {
                break;
            }
        }
        cv.notify_all();
        best
    }
}

impl Drop for AngleStream {
    fn drop(&mut self) {
        {
            let (m, cv) = &*self.shared;
            m.lock().unwrap().quit = true;
            cv.notify_all();
        }
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

/// 再生位置よりこれだけ（秒）遅れたら、順に読むのをやめて、再生位置の手前のキーフレームへ飛ぶ
const TOO_LATE: f64 = 1.0;
/// 飛んでも前に進めなかった（キーフレームの間が長い）とき、もう一度飛んでみるまでに進む再生位置（秒）
const JUMP_AGAIN: f64 = 5.0;

fn worker(mut dec: VideoDecoder, shared: Arc<(Mutex<Shared>, Condvar)>, light: bool) {
    // デコードを進めるこのスレッドも前面に（GPU から CPU に開き直したときのフレームスレッド・フィルタのスレッドもここで作られる。
    // 載せ分けをするときだけ）
    lemonteavideo_media::cpu::place_thread(lemonteavideo_media::cpu::Work::Foreground);
    let (m, cv) = &*shared;
    let frame_dur = 1.0 / dec.fps.max(1.0);
    if light {
        lemonteavideo_media::cpu::yield_to_ui();
    }
    let mut my_gen = 0u64;
    // 最後に読んだコマの時刻と、追いつくために飛んでよくなる再生位置
    let (mut last, mut jump_from) = (f64::NAN, f64::MIN);
    loop {
        // 次にやることを決める
        let (generation, want) = {
            let mut s = m.lock().unwrap();
            loop {
                if s.quit {
                    return;
                }
                if s.generation != my_gen {
                    break;
                }
                let ahead = s.frames.back().map(|f| f.pts_secs > s.want + 0.5).unwrap_or(false);
                if !s.eof && s.frames.len() < QUEUE_MAX && !ahead {
                    break;
                }
                // 何もすることがない間は眠る（シーク・フレームの取り出し・終了で起きる。念のため 1 秒で見直す）
                s = cv.wait_timeout(s, Duration::from_secs(1)).unwrap().0;
            }
            (s.generation, s.want)
        };
        if generation != my_gen {
            my_gen = generation;
            if let Err(e) = dec.seek(want.max(0.0)) {
                let mut s = m.lock().unwrap();
                s.error = Some(e.to_string());
                wake(&s);
                continue;
            }
            (last, jump_from) = (f64::NAN, f64::MIN);
        } else if want - last > TOO_LATE && want > jump_from {
            // デコードが再生に追いつかない（たくさんのカメラ・重い素材）: 遅れたコマを順に出しても、ずれは開くばかり
            if dec.seek_near(want).is_err() {
                jump_from = f64::MAX;
            }
            jump_from = jump_from.max(want + TOO_LATE);
        }
        let got = if light { lemonteavideo_media::cpu::with_tile_slot(|| dec.next_frame()) } else { dec.next_frame() };
        match got {
            Ok(Some(f)) => {
                if f.pts_secs <= last {
                    jump_from = want + JUMP_AGAIN;
                }
                last = f.pts_secs;
                let mut s = m.lock().unwrap();
                if s.generation != my_gen {
                    continue; // シーク中に古いフレームが出来た
                }
                // 要求時刻より大きく遅れているフレームは捨てる（追いつき）
                if f.pts_secs + frame_dur < s.want && !s.frames.is_empty() {
                    s.frames.pop_front();
                }
                s.decoded += 1;
                s.frames.push_back(f);
                cv.notify_all();
                wake(&s);
            }
            Ok(None) => {
                m.lock().unwrap().eof = true;
            }
            Err(e) => {
                let mut s = m.lock().unwrap();
                s.error = Some(e.to_string());
                s.eof = true;
                wake(&s);
            }
        }
    }
}

fn wake(s: &Shared) {
    if let Some(w) = &s.waker {
        w();
    }
}
