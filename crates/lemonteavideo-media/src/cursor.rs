//! フレームカーソル: 「時刻 t に表示すべきフレーム」を順次取得する。
//! 前方への小さな移動はデコードを進めるだけ、後方や大きな移動はシークする。
//!
//! デコードはカーソルごとの別のスレッドで少し先まで進めておく（`Reader`）。合成は層を順に読むので、同じスレッドで
//! デコードすると何本の映像でも 1 本ずつしか進まず、NVDEC を 2 基持つ GPU（RTX 5090 など）でも片方ずつしか使えない。
//! 別のスレッドなら、ほかの層を読む・合成する間も次のフレームのデコードが進み、全部の層が同時にデコードされる。
//! 8K HEVC 2 本を 1 本のスレッドで交互に読むと合計約 135 コマ/秒、別々のスレッドなら約 200 コマ/秒（2026-12-16、RTX 5090）。
//! `LEMONTEAVIDEO_CURSOR_AHEAD=0` で先読みをやめる（同じスレッドでデコードする。比べるとき）
//!
//! 再生中のプレビュー（`with_live`）では、デコードが実時間に間に合わないとき、追いつくまで待たずに遅れたフレームを出す。
//! 待つと、その間にも再生位置が進むので、わずかに遅いだけ（60 fps の素材を 57 コマ/秒でしか読めないなど）でも遅れが縮まらず、
//! 1 秒に 1 枚ほどしか絵が出なかった。読み進めるより早く追いつけるときは、先のキーフレームへ飛び、再生位置が来るのを待つ

use crate::Result;
use crate::video::{Frame, VideoDecoder};
use std::collections::VecDeque;
use std::cell::Cell;
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// 時刻 `t` のフレームを選ぶときの余裕（フレームの長さに対する割合）: 始まりが `t` + 余裕 までのいちばん新しいフレームを出す。
/// 時刻の丸め（MKV の 1 ミリ秒など）を吸収するためのもの。半分 (0.5) や 1/3 のような切りのよい割合だと、60 fps のタイムラインに 30 fps の
/// 素材を置いたときなどに、フレームの境目がちょうど余裕の端に来て、計算の誤差でフレームが前後にぶれるので、そうならない値にする。
/// 手ブレ補正のフレームの番号（`render::stabilize`）・タイルの再生（`playback::video`）も同じ選び方にする
pub const FRAME_EPS: f64 = 0.31;

/// `FRAME_EPS` を秒にしたもの（`frame_dur` は 1 コマの長さ）。1 枚が長い動画（スライド・コマの少ない録画）で、次の絵が何コマも早く
/// 出ないように、15 fps の分までにする
pub fn eps(frame_dur: f64) -> f64 {
    frame_dur.min(1.0 / 15.0) * FRAME_EPS
}

/// 時刻 `prev` のフレームの次の、時刻 `n` のフレームに進んでよい余裕（秒）。コマの間隔が不ぞろいな動画では、平均の長さ `frame_dur` ではなく
/// 前のフレームとの間隔から（平均で決めると、コマの詰まった所で次の絵が早く出る）
fn slack(frame_dur: f64, prev: Option<f64>, n: f64) -> f64 {
    let gap = prev.map_or(f64::INFINITY, |p| n - p);
    eps(if gap > 0.0 && gap < frame_dur * 0.75 { gap } else { frame_dur })
}

/// 時刻の順のフレームの中で、時刻 `t` に見えているもの
fn seen_at(list: &[Frame], t: f64, frame_dur: f64) -> usize {
    (0..list.len()).rev().find(|&i| list[i].pts_secs <= t + slack(frame_dur, i.checked_sub(1).map(|k| list[k].pts_secs), list[i].pts_secs)).unwrap_or(0)
}

/// これより遅れたら、先のキーフレームへ飛ぶかを考える（秒）
const LATE: f64 = 0.15;
/// 遅れの縮み方を見る長さ（この 2 倍まで見たら、見始めを今に移す）
const LATE_WATCH: Duration = Duration::from_millis(500);
/// 飛ぶと、そのキーフレームまで絵が止まる。止まる長さが、今の遅れよりこれ以上長いなら、近づくまで遅れたまま流す（秒）
const FREEZE: f64 = 0.3;
/// 飛んだ先の最初のフレームをデコードしておく時間（秒）
const PREROLL: f64 = 0.2;

thread_local! {
    static LIVE: Cell<bool> = const { Cell::new(false) };
}

/// 前向きに再生中か（`on`）を、`f` の間に読む `FrameCursor` に知らせる。再生中は、間に合わなければ遅れたフレームを出す。
/// 書き出し・止めているときのプレビューは、いつも頼んだ時刻のフレームを待つ
pub fn with_live<R>(on: bool, f: impl FnOnce() -> R) -> R {
    struct Back(bool);
    impl Drop for Back {
        fn drop(&mut self) {
            LIVE.set(self.0);
        }
    }
    let _back = Back(LIVE.replace(on));
    f()
}

/// 再生中でも、これより長く使っていなかったカーソル（マルチカメラで元のアングルに戻ったなど）は、1 回目は頼んだ時刻のフレームを待つ。
/// 待たないと、前に使ったときの古いフレームからの早送りが見える
const UNUSED: Duration = Duration::from_millis(250);

/// 遅れ始めたとき（`FrameCursor::catch_up`）
struct Late {
    at: Instant,
    /// そのときの再生位置と遅れ（秒）
    t: f64,
    lag: f64,
}

pub struct FrameCursor {
    reader: Reader,
    cur: Option<Frame>,
    next: Option<Frame>,
    eof: bool,
    frame_dur: f64,
    /// シークした所に目標より後ろのフレームしかなかったとき（素材の頭のデコードできるフレームの前・長い欠け）の目標の時刻。
    /// ここから `cur` までは `cur` を出す（シークし直さない）
    floor: f64,
    /// シーク回数（統計）
    pub seeks: u64,
    /// 後ろへの小さな移動（逆再生）のために、少し前からまとめてデコードしておいたフレーム（時刻の順）。空なら使っていない
    back: Vec<Frame>,
    /// `back` の中で今出しているフレーム
    back_at: usize,
    /// 最後に前向きに読み終えた時刻（実時間）
    used: Option<Instant>,
    /// 再生が遅れている
    late: Option<Late>,
    /// 遅れたので先のキーフレームへ飛んだ: その時刻。ここまでは `cur`（飛ぶ前のフレーム）を出す
    gap: Option<f64>,
    /// 飛ぶ先を調べるファイルと、その結果（初めて遅れたときに裏で調べる）
    key_file: Option<PathBuf>,
    keys: Option<Arc<OnceLock<Vec<f64>>>>,
    /// 映像の終わりの時刻（`VideoDecoder::picture_end`。分からなければ 0）
    end: f64,
    /// 最後に頼まれた時刻と、再生の速さ（実時間 1 秒あたりに進む素材の秒。`jumped`）
    asked: f64,
    /// 最後に頼まれたとき（`asked` を受け取ったとき。出し終えたときは `used`）
    asked_at: Option<Instant>,
    pace: f64,
}

/// これより先へのジャンプはデコードを進めずにシークする（秒）
const SEEK_THRESHOLD: f64 = 3.0;

/// 後ろへの移動のうち、これより近いもの（逆再生）は、少し前からまとめてデコードして覚えておく（秒）
const BACK_JUMP: f64 = 1.5;
/// まとめてデコードする長さの上限（秒）と、覚えておくフレームの大きさの合計の上限
const BACK_SPAN: f64 = 1.0;
const BACK_BYTES: usize = if cfg!(target_pointer_width = "32") { 192 << 20 } else { 768 << 20 };
/// 先に作っておくフレームの数の上限
const AHEAD_FRAMES: usize = 16;
/// 先に作っておくフレームの大きさの合計の上限（8K の RGBA 16 ビットは 1 枚 265 MB。それでも 1 枚は先に作る）
const AHEAD_BYTES: usize = 96 << 20;

impl FrameCursor {
    pub fn new(dec: VideoDecoder) -> Self {
        Self::with_read_ahead(dec, ahead_enabled())
    }

    /// 先読みするかを決めて作る（`new` は先読みする。`LEMONTEAVIDEO_CURSOR_AHEAD=0` ならしない）
    pub fn with_read_ahead(dec: VideoDecoder, ahead: bool) -> Self {
        let frame_dur = 1.0 / dec.fps.max(1.0);
        let key_file = dec.key_file().filter(|_| ahead);
        let end = dec.picture_end().unwrap_or(0.0);
        let reader = if ahead { Reader::Ahead(Ahead::start(dec)) } else { Reader::Inline(Box::new(dec)) };
        FrameCursor { reader, cur: None, next: None, eof: false, frame_dur, floor: f64::INFINITY, seeks: 0, back: Vec::new(), back_at: 0, used: None, late: None, gap: None, key_file, keys: None, end, asked: 0.0, asked_at: None, pace: 1.0 }
    }

    /// 再生の進み方より、ずっと先の時刻を頼まれたか（素材を切って詰めた切れ目・再生中のクリック）。頼まれた時刻も覚える。
    /// 進み方は、頼まれたときどうしで比べる（出し終えたときから数えると、読み取りに時間がかかる PC で、ふつうに進んだだけでも
    /// 飛んだことになり、毎回追いつくまで待って止まってしまう）
    fn jumped(&mut self, t: f64) -> bool {
        let el = self.asked_at.replace(Instant::now()).map_or(f64::INFINITY, |a| a.elapsed().as_secs_f64()).max(1e-3);
        let step = t - std::mem::replace(&mut self.asked, t);
        let jumped = step > el * self.pace * 2.0 + 0.1;
        if step > 0.0 && el.is_finite() {
            let now = step / el;
            // 速い再生にはすぐに合わせ、切れ目の 1 回では大きく変えない
            self.pace = if jumped { now.min(self.pace * 2.0) } else { self.pace * 0.7 + now * 0.3 }.clamp(0.5, 32.0);
        }
        jumped
    }

    /// デコードしている経路（GPU でなければ None。途中で CPU に開き直したら None になる）
    pub fn hw_kind(&self) -> Option<crate::hw::HwKind> {
        match &self.reader {
            Reader::Inline(d) => d.hw_kind(),
            Reader::Ahead(a) => a.shared.0.lock().unwrap().hw_kind,
        }
    }

    /// しばらく使わないカーソルを休ませる: 先読みを止め、先に作ったフレームと今のフレームを捨てる（スレッドとデコーダーは残す）。
    /// 次に読むときはシークから。合成は一度読んだ素材のカーソルを持ち続けるので、休ませないと使っていない素材ごとに
    /// 最大 96MB の先のフレームと、デコードし続けるスレッドが残っていた
    pub fn rest(&mut self) {
        if let Reader::Ahead(a) = &self.reader {
            if a.rest() {
                self.back.clear();
                self.cur = None;
                self.next = None;
                self.eof = false;
                self.floor = f64::INFINITY;
                self.late = None;
                self.gap = None;
            }
        }
    }

    /// 休んでいるか（`rest`。先読みしないカーソルは休まない）
    pub fn resting(&self) -> bool {
        match &self.reader {
            Reader::Inline(_) => false,
            Reader::Ahead(a) => a.shared.0.lock().unwrap().resting,
        }
    }

    /// `reach` がこれ以上なら、シークが要る
    pub const SEEK: f64 = 86_400.0;

    /// 時刻 `t` のフレームを出すまでの遠さ（秒）: 手元にあれば 0、先へ読み進めれば着くならその長さ、シークが要るなら `SEEK` を足した大きな値。
    /// 同じ素材を読むカーソルがいくつかあるときに、いちばん近いものを選ぶため
    pub fn reach(&self, t: f64) -> f64 {
        const SEEK: f64 = FrameCursor::SEEK;
        let eps = eps(self.frame_dur);
        if let (Some(a), Some(b)) = (self.back.first(), self.back.last()) {
            let near = t + eps >= a.pts_secs && t <= b.pts_secs + self.frame_dur * 1.5;
            return if near { 0.0 } else { SEEK + (t - b.pts_secs).abs() };
        }
        let Some(c) = &self.cur else { return 2.0 * SEEK };
        let d = t - self.next.as_ref().unwrap_or(c).pts_secs;
        if t + eps < c.pts_secs.min(self.floor) || d > SEEK_THRESHOLD { SEEK + d.abs() } else { d.max(0.0) }
    }

    /// 先に作ってあるフレームの大きさの合計（バイト。試験用）
    pub fn ahead_bytes(&self) -> usize {
        match &self.reader {
            Reader::Inline(_) => 0,
            Reader::Ahead(a) => a.shared.0.lock().unwrap().bytes,
        }
    }

    /// 時刻 `t` に表示すべきフレーム（pts <= t の最新）。範囲外なら None。再生中（`with_live`）は、間に合わなければそれより前のフレーム。
    /// 後ろへの小さな移動（逆再生）は、そのたびにキーフレームからデコードし直さず、少し前からまとめてデコードして覚えておいたフレームから出す
    pub fn frame_at(&mut self, t: f64) -> Result<Option<&Frame>> {
        let eps = eps(self.frame_dur);
        let jumped = self.jumped(t);
        if t >= -eps {
            // 覚えておいたフレームの範囲の中
            if let (Some(first), Some(last)) = (self.back.first(), self.back.last()) {
                if t + eps >= first.pts_secs && t <= last.pts_secs + self.frame_dur * 1.5 {
                    self.back_at = seen_at(&self.back, t, self.frame_dur);
                    return Ok(Some(&self.back[self.back_at]));
                }
                let further_back = t + eps < first.pts_secs && t > first.pts_secs - BACK_JUMP;
                if !further_back {
                    // 前向きに戻った・大きく飛んだ: ふつうの読み方へ（読み手の位置は分からないのでシークから）
                    self.back.clear();
                    self.cur = None;
                }
            }
            // 今のフレームより少し前（逆再生）
            let before = match (self.back.first(), &self.cur) {
                (Some(f), _) => Some(f.pts_secs),
                (None, Some(c)) => Some(c.pts_secs.min(self.floor)),
                _ => None,
            };
            if before.is_some_and(|b| t + eps < b && t > b - BACK_JUMP) && self.fill_back(t)? {
                self.back_at = seen_at(&self.back, t, self.frame_dur);
                return Ok(Some(&self.back[self.back_at]));
            }
        }
        let live = LIVE.get() && matches!(self.reader, Reader::Ahead(_));
        let need_seek = match &self.cur {
            None => true,
            // 遅れて飛ばした所を、止めて見る: そのフレームは読んでいないので、シークから
            Some(_) if !live && self.gap.is_some_and(|k| t + eps < k) => true,
            Some(c) if t + eps < c.pts_secs.min(self.floor) => true,
            // 読んである所（次のフレームも読んであれば、そこ）から、先へ大きく進んだ。もうフレームがなければ、シークしても同じ
            Some(c) => !self.eof && t > self.next.as_ref().unwrap_or(c).pts_secs + SEEK_THRESHOLD,
        };
        if need_seek {
            self.reader.seek(t.max(0.0))?;
            self.seeks += 1;
            self.cur = None;
            self.next = None;
            self.eof = false;
            self.floor = f64::INFINITY;
            self.late = None;
            self.gap = None;
        }
        // 飛んだ先に再生位置が来るまでは、飛ぶ前のフレームのまま（デコードを待たない）
        if self.gap.is_some_and(|k| t + eps < k) {
            self.used = Some(Instant::now());
            return Ok(self.cur.as_ref());
        }
        self.gap = None;
        let shown = self.cur.as_ref().map(|c| c.pts_secs);
        let started = Instant::now();
        // 切れ目で先へ飛んだときは、目標のフレームまで待つ（待たないと、間の切り取った所が早送りで見える）
        let going = live && !need_seek && !jumped && self.used.is_some_and(|u| u.elapsed() < UNUSED);
        loop {
            if self.next.is_none() && !self.eof {
                // 再生中: 前のフレームから進んでいて、次がまだデコードできていなければ、遅れたまま出す
                if going && self.cur.as_ref().map(|c| c.pts_secs) != shown && started.elapsed().as_secs_f64() >= self.frame_dur * 0.5 && !self.reader.ready() {
                    break;
                }
                self.next = self.reader.next_frame()?;
                if self.next.is_none() {
                    self.eof = true;
                }
            }
            match &self.next {
                Some(n) if n.pts_secs <= t + slack(self.frame_dur, self.cur.as_ref().map(|c| c.pts_secs), n.pts_secs) => {
                    self.cur = self.next.take();
                    // `floor` は、シークした所で出した「目標より後ろのフレーム」だけのもの。次のフレームに進んだら捨てる
                    // （残すと、そのあと `floor` より後ろへ戻ってもシークせず、進んだ先のフレームを出し続けた）
                    self.floor = f64::INFINITY;
                }
                _ => break,
            }
        }
        self.used = Some(Instant::now());
        if going {
            self.catch_up(t);
        } else {
            self.late = None;
        }
        // シークした所に目標より後ろのフレームしかない: 黒にせず、その最初のフレームを出す
        // （出さないと、次の呼び出しでもまたシークして、いつまでも絵が出ない）
        if need_seek && self.cur.is_none() && t >= -eps {
            if let Some(n) = self.next.take() {
                self.floor = t;
                self.cur = Some(n);
            }
        }
        if t < -eps {
            return Ok(None);
        }
        // 終端を過ぎた（最後のフレームから 1 フレーム以上先で、入れ物に書かれた映像の終わりも過ぎた。音声が数フレーム長い素材の終わりで黒くならないよう、0.1 秒までは最後のフレーム）
        let hold = (self.frame_dur * 1.5).max(0.1);
        // 終わりのすぐ先へ直接シークした（映像が音声や表示の長さより数フレーム短い素材の、最後のフレームで止めた）: そこから先に
        // フレームがないので、少し前から最後まで読む。続けて再生してきたときと同じ絵になる
        if need_seek && self.cur.is_none() && self.eof && t > eps {
            self.reader.seek((t - hold).max(0.0))?;
            self.seeks += 1;
            while let Some(f) = self.reader.next_frame()?.filter(|f| f.pts_secs <= t + eps) {
                self.cur = Some(f);
            }
        }
        if self.eof && self.cur.as_ref().is_some_and(|c| t > (c.pts_secs + hold).max(self.end)) {
            return Ok(None);
        }
        Ok(self.cur.as_ref())
    }
}

impl FrameCursor {
    /// 再生中に遅れているとき: 今の縮み方で追いつくより、先のキーフレームに再生位置が来るのを待つほうが早ければ、そこへ飛ぶ。
    /// キーフレームの間隔が長い素材（NVENC の既定は 250 フレーム）で長く止まらないように、近づいてから飛ぶ
    fn catch_up(&mut self, t: f64) {
        let Some(c) = &self.cur else { return };
        let lag = t - c.pts_secs - self.frame_dur;
        // 次のフレームがもう分かっていれば、遅れではない（1 枚が長いだけ）
        if lag <= LATE || self.eof || self.next.is_some() {
            self.late = None;
            return;
        }
        let shown = c.pts_secs;
        if self.keys.is_none() {
            if let Some(p) = self.key_file.take() {
                let keys = Arc::new(OnceLock::new());
                let k = keys.clone();
                let _ = std::thread::Builder::new().name(tr!("キーフレームの一覧").into()).spawn(move || k.set(crate::cut::keyframes(&p).unwrap_or_default()));
                self.keys = Some(keys);
            }
        }
        let now = Late { at: Instant::now(), t, lag };
        let Some(l) = &self.late else {
            self.late = Some(now);
            return;
        };
        let took = l.at.elapsed();
        if took < LATE_WATCH {
            return;
        }
        // 再生の速さと、1 秒あたりに縮む遅れ。どちらも実時間あたり
        let speed = ((t - l.t) / took.as_secs_f64()).max(0.1);
        let shrink = (l.lag - lag) / took.as_secs_f64();
        if took >= LATE_WATCH * 2 {
            self.late = Some(now);
        }
        let Some(keys) = self.keys.as_ref().and_then(|k| k.get()) else { return };
        let Some(&key) = keys.get(keys.partition_point(|&k| k < t + PREROLL * speed)) else { return };
        let freeze = (key - t) / speed;
        let slow = shrink <= 0.0 || lag / shrink > freeze;
        // `cur` を持ったまま待つので、シークし直す遠さには飛ばない
        if slow && freeze <= lag / speed + FREEZE && key < shown + SEEK_THRESHOLD {
            // キーフレームの時刻の丸めで、1 つ前のキーフレームから読まないように少し先を頼む
            if self.reader.seek(key + self.frame_dur * 0.25).is_ok() {
                self.seeks += 1;
                self.next = None;
                self.gap = Some(key);
                self.late = None;
            }
        }
    }

    /// `t` の少し前（`BACK_SPAN` 秒、ただし覚えるフレームの大きさの合計が `BACK_BYTES` まで）にシークして、`t` までを前向きにデコードして覚える。
    /// キーフレームからのデコードはまとめた分につき 1 回なので、逆再生でも 1 コマごとにシークし直さない。
    /// 覚えられたフレームがなければ false（ふつうの読み方にまかせる。`t` より後ろのフレームがあれば `cur` にしてある）
    fn fill_back(&mut self, t: f64) -> Result<bool> {
        let eps = eps(self.frame_dur);
        // 1 枚の大きさ（覚えているフレームか今のフレームから）で、まとめる長さを決める
        let one = self.back.first().or(self.cur.as_ref()).map(|f| f.bytes().max(1)).unwrap_or(1);
        let frames = (BACK_BYTES / one).clamp(4, 240) as f64;
        let span = (frames * self.frame_dur).min(BACK_SPAN);
        let start = (t - span).max(0.0);
        self.reader.seek(start)?;
        self.seeks += 1;
        self.back.clear();
        self.cur = None;
        self.next = None;
        self.eof = false;
        self.floor = f64::INFINITY;
        self.late = None;
        self.gap = None;
        let mut bytes = 0usize;
        while let Some(f) = self.reader.next_frame()? {
            if f.pts_secs > t + eps {
                if self.back.is_empty() {
                    // `start` から `t` までにフレームがない（素材の頭のすき間・長い欠け）: ふつうの読み方と同じく、その次のフレームを
                    // `start` から出す（シークし直さない。1 コマ戻るごとに 2 回ずつシークしていた）
                    self.floor = start;
                    self.cur = Some(f);
                }
                break;
            }
            // `start` より前に始まるフレームも、`start` の時刻に見えているもの（1 枚が長く続くところ）なので覚える
            bytes += f.bytes();
            self.back.push(f);
            // 大きすぎるときは古い (遠い) フレームから捨てる
            while bytes > BACK_BYTES && self.back.len() > 1 {
                bytes -= self.back.remove(0).bytes();
            }
        }
        // 読み手の位置は `t` の先なので、前向きの読み方に戻るときはシークから
        Ok(!self.back.is_empty())
    }
}

/// `LEMONTEAVIDEO_CURSOR_AHEAD=0` でなければ先読みする
fn ahead_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("LEMONTEAVIDEO_CURSOR_AHEAD").map(|v| v.trim() != "0").unwrap_or(true))
}

enum Reader {
    /// 同じスレッドでデコードする
    Inline(Box<VideoDecoder>),
    /// 別のスレッドで先までデコードしておく
    Ahead(Ahead),
}

impl Reader {
    fn seek(&mut self, t: f64) -> Result<()> {
        match self {
            Reader::Inline(d) => d.seek(t),
            Reader::Ahead(a) => {
                a.seek(t);
                Ok(())
            }
        }
    }

    fn next_frame(&mut self) -> Result<Option<Frame>> {
        match self {
            Reader::Inline(d) => d.next_frame(),
            Reader::Ahead(a) => a.next_frame(),
        }
    }

    /// `next_frame` が待たずに返せるか
    fn ready(&self) -> bool {
        match self {
            Reader::Inline(_) => false,
            Reader::Ahead(a) => {
                let s = a.shared.0.lock().unwrap();
                !s.queue.is_empty() || s.dead
            }
        }
    }
}

/// 先読みのスレッドと分け合うもの
struct State {
    /// デコードした結果（フレーム・終わり (None)・失敗）。並びはデコーダーから出た順
    queue: VecDeque<Result<Option<Frame>>>,
    /// `queue` のフレームの大きさの合計
    bytes: usize,
    /// シークの頼み（スレッドが受け取ったら None）
    seek_to: Option<f64>,
    /// シークを頼んだ回数（デコードの途中で頼まれたら、そのフレームは捨てる）
    generation: u64,
    /// 終わりか失敗まで読んだ（シークするまで読まない）
    ended: bool,
    /// 休んでいる（`FrameCursor::rest`。シークを頼まれるまでデコードしない）
    resting: bool,
    quit: bool,
    /// スレッドが異常終了した（このあとは何も出ない）
    dead: bool,
    hw_kind: Option<crate::hw::HwKind>,
    /// 1 枚ごとに余分に待つ（遅い PC のまね）
    #[cfg(test)]
    delay: Duration,
}

struct Ahead {
    shared: Arc<(Mutex<State>, Condvar)>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl Ahead {
    fn start(dec: VideoDecoder) -> Ahead {
        let st = State { queue: VecDeque::new(), bytes: 0, seek_to: None, generation: 0, ended: false, resting: false, quit: false, dead: false, hw_kind: dec.hw_kind(), #[cfg(test)] delay: Duration::ZERO };
        let shared = Arc::new((Mutex::new(st), Condvar::new()));
        let s = shared.clone();
        // 開いたスレッドと同じ CPU の集合に載せる（プレビューの合成は前面、書き出しは裏）
        let work = crate::cpu::current_work();
        let worker = std::thread::Builder::new()
            .name(tr!("フレームの先読み").into())
            .spawn(move || {
                if let Some(w) = work {
                    crate::cpu::place_thread(w);
                }
                // 壊れた素材などでデコードの処理が落ちても、待っている側を待たせ続けない
                let s2 = s.clone();
                if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| ahead_worker(dec, s))).is_err() {
                    s2.0.lock().unwrap_or_else(|e| e.into_inner()).dead = true;
                    s2.1.notify_all();
                }
            })
            .expect("先読みのスレッドを作れません");
        Ahead { shared, worker: Some(worker) }
    }

    fn seek(&self, t: f64) {
        let (m, cv) = &*self.shared;
        let mut s = m.lock().unwrap();
        s.queue.clear();
        s.bytes = 0;
        s.seek_to = Some(t);
        s.generation += 1;
        s.ended = false;
        s.resting = false;
        cv.notify_all();
    }

    /// 休ませる（休んでいなかったら true）。デコードの途中のフレームも捨てる
    fn rest(&self) -> bool {
        let (m, cv) = &*self.shared;
        let mut s = m.lock().unwrap();
        if s.resting {
            return false;
        }
        s.resting = true;
        s.queue.clear();
        s.bytes = 0;
        s.seek_to = None;
        s.generation += 1;
        cv.notify_all();
        true
    }

    fn next_frame(&self) -> Result<Option<Frame>> {
        let (m, cv) = &*self.shared;
        let mut s = m.lock().unwrap();
        loop {
            if let Some(r) = s.queue.pop_front() {
                if let Ok(Some(f)) = &r {
                    s.bytes -= f.bytes();
                }
                cv.notify_all();
                return r;
            }
            if s.dead {
                return Err(crate::MediaError::Other(tr!("デコードの処理が異常終了しました (素材が壊れている可能性があります)").into()));
            }
            // 終わりか失敗のあとにまた頼まれた: 同じスレッドで読むときと同じく、もう一度デコーダーに頼む
            if s.ended && s.seek_to.is_none() {
                s.ended = false;
                cv.notify_all();
            }
            s = cv.wait(s).unwrap();
        }
    }
}

/// 別のスレッドで先までデコードするデコーダー（タイルの素材で、タイルごとに使う: `tiles`。全部のタイルが同時に
/// 先へ進み、つなぐ間も次のフレームのデコードが進む）。先に作るフレームの数・大きさの上限は `FrameCursor` と同じ
pub(crate) struct AheadDecoder(Ahead);

impl AheadDecoder {
    pub(crate) fn start(dec: VideoDecoder) -> AheadDecoder {
        AheadDecoder(Ahead::start(dec))
    }

    pub(crate) fn seek(&self, t: f64) {
        self.0.seek(t);
    }

    pub(crate) fn next_frame(&self) -> Result<Option<Frame>> {
        self.0.next_frame()
    }

    /// デコードしている経路（途中で CPU に開き直したら None）
    pub(crate) fn hw_kind(&self) -> Option<crate::hw::HwKind> {
        self.0.shared.0.lock().unwrap().hw_kind
    }
}

impl Drop for Ahead {
    fn drop(&mut self) {
        {
            let (m, cv) = &*self.shared;
            m.lock().unwrap().quit = true;
            cv.notify_all();
        }
        if let Some(w) = self.worker.take() {
            let _ = w.join();
        }
    }
}

fn ahead_worker(mut dec: VideoDecoder, shared: Arc<(Mutex<State>, Condvar)>) {
    let (m, cv) = &*shared;
    loop {
        // 次にやること: シーク、または先が空いていればデコード
        let (seek, generation) = {
            let mut s = m.lock().unwrap();
            loop {
                if s.quit {
                    return;
                }
                if s.seek_to.is_some() {
                    break;
                }
                let full = s.queue.len() >= AHEAD_FRAMES || (!s.queue.is_empty() && s.bytes >= AHEAD_BYTES);
                if !s.ended && !full && !s.resting {
                    break;
                }
                s = cv.wait(s).unwrap();
            }
            (s.seek_to.take(), s.generation)
        };
        let r = match seek {
            Some(t) => match dec.seek(t) {
                Ok(()) => continue,
                Err(e) => Err(e),
            },
            None => dec.next_frame(),
        };
        #[cfg(test)]
        {
            let d = m.lock().unwrap().delay;
            std::thread::sleep(d);
        }
        let mut s = m.lock().unwrap();
        s.hw_kind = dec.hw_kind();
        if s.generation != generation {
            continue; // デコードの途中でシークを頼まれた
        }
        if !matches!(r, Ok(Some(_))) {
            s.ended = true;
        }
        if let Ok(Some(f)) = &r {
            s.bytes += f.bytes();
        }
        s.queue.push_back(r);
        cv.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 休ませると先に作ったフレームを捨ててデコードを止め、次に読むときはシークして同じフレームを返す（A48）
    #[test]
    fn rest_drops_read_ahead() {
        crate::init();
        let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testmedia/cam1.mov");
        if !p.is_file() {
            return;
        }
        let dec = VideoDecoder::open(&p, 160, 90).unwrap();
        let mut c = FrameCursor::with_read_ahead(dec, true);
        let t0 = c.frame_at(0.5).unwrap().unwrap().pts_secs;
        // 先読みが進むのを待つ
        for _ in 0..200 {
            if c.ahead_bytes() > 0 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(c.ahead_bytes() > 0);
        c.rest();
        assert!(c.resting());
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert_eq!(c.ahead_bytes(), 0, "休んでいるのに先を作っている");
        let seeks = c.seeks;
        let t1 = c.frame_at(0.5).unwrap().unwrap().pts_secs;
        assert_eq!(t0, t1);
        assert_eq!(c.seeks, seeks + 1);
        assert!(!c.resting());
    }

    /// 映像が音声より 2 フレーム短い素材: 終わりへ直接シークしても、続けて再生してきたときと同じく最後のフレームを出す（0.1 秒まで）
    #[test]
    fn seek_just_past_the_last_frame_holds_it() {
        let ff = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deps/ffmpeg/bin").join(crate::ffmpeg_exe::EXE);
        if !ff.is_file() {
            return;
        }
        crate::init();
        let p = std::env::temp_dir().join(format!("ltv_short_video_{}.mkv", std::process::id()));
        let st = std::process::Command::new(&ff)
            .args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i", "sine=frequency=440:duration=2", "-f", "lavfi", "-i", "testsrc2=size=160x120:rate=60:duration=2,format=yuv420p"])
            .args(["-map", "1:v", "-map", "0:a", "-frames:v", "118", "-c:v", "mpeg2video", "-g", "15", "-bf", "2", "-c:a", "pcm_s16le"])
            .arg(&p)
            .status()
            .unwrap();
        assert!(st.success());
        for ahead in [false, true] {
            let cursor = || FrameCursor::with_read_ahead(VideoDecoder::open(&p, 160, 120).unwrap(), ahead);
            let pts = |c: &mut FrameCursor, t: f64| c.frame_at(t).unwrap().map(|f| (f.pts_secs * 60.0).round() as i64);
            let mut played = cursor();
            for n in 100..140 {
                let t = n as f64 / 60.0;
                let want = pts(&mut played, t);
                assert_eq!(pts(&mut cursor(), t), want, "先読み {ahead} フレーム {n}");
                assert_eq!(want, if n <= 117 { Some(n) } else if n <= 123 { Some(117) } else { None }, "再生 {n}");
            }
            // そのあと前へ戻っても、その時刻のフレーム
            let mut c = cursor();
            assert_eq!([119, 60, 118, 117, 3].map(|n| pts(&mut c, n as f64 / 60.0)), [Some(117), Some(60), Some(117), Some(117), Some(3)]);
        }
        let _ = std::fs::remove_file(&p);
    }

    /// 映像が音声より遅れて始まる（頭にすき間がある）素材: 前へ進んだあとに戻っても・頭へ飛んでも・逆再生しても、その時刻の
    /// フレームを出す（進んだ先のフレームで止まらない）。すき間の中では最初のフレームを出し、1 コマごとにはシークしない
    #[test]
    fn late_video_start_goes_back() {
        let ff = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deps/ffmpeg/bin").join(crate::ffmpeg_exe::EXE);
        if !ff.is_file() {
            return;
        }
        crate::init();
        let dir = std::env::temp_dir().join(format!("ltv_late_start_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for late in ["0.02", "0.5", "1.6"] {
            let p = dir.join(format!("late{late}.mkv"));
            let st = std::process::Command::new(&ff)
                .args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i", "sine=frequency=440:duration=5", "-itsoffset", late, "-f", "lavfi", "-i", "testsrc2=size=160x120:rate=30:duration=3,format=yuv420p"])
                .args(["-map", "1:v", "-map", "0:a", "-c:v", "mpeg2video", "-g", "15", "-bf", "2", "-c:a", "pcm_s16le"])
                .arg(&p)
                .status()
                .unwrap();
            assert!(st.success());
            let open = || VideoDecoder::open(&p, 160, 120).unwrap();
            let all: Vec<f64> = {
                let mut d = open();
                std::iter::from_fn(|| d.next_frame().unwrap().map(|f| f.pts_secs)).collect()
            };
            assert!(all.len() > 80 && all[0] > 0.01, "{late}: {} 枚、頭 {}", all.len(), all[0]);
            let eps = FRAME_EPS / 30.0;
            let want = |t: f64| all.iter().rev().find(|p| **p <= t + eps).copied().unwrap_or(all[0]);
            let step = |i: i32| i as f64 / 30.0;
            // 前へ 2.5 秒 → 頭へ → 前へ少し → 1 コマずつ頭まで戻る → 前へ → 少し前の所へ飛ぶ（同じ素材の前の方を続けて置いた書き出し）→ 頭まで逆再生
            let mut walk: Vec<f64> = (0..75).map(step).collect();
            walk.extend([0.0, step(1), step(2)]);
            walk.extend((0..60).map(step));
            walk.extend((0..60).rev().map(step));
            walk.extend((0..70).map(step));
            walk.extend((5..40).map(step));
            walk.extend((0..40).rev().map(step));
            for ahead in [false, true] {
                let mut c = FrameCursor::with_read_ahead(open(), ahead);
                for (i, &t) in walk.iter().enumerate() {
                    let got = c.frame_at(t).unwrap().map(|f| f.pts_secs);
                    assert_eq!(got, Some(want(t)), "遅れ {late}、先読み {ahead}、{i} 番目の時刻 {t}");
                }
                assert!(c.seeks <= 16, "遅れ {late}、先読み {ahead}: シーク {} 回", c.seeks);
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// デコードが実時間に間に合わない再生: 追いつくまで待たずに遅れたフレームを出し、先のキーフレームへ飛んで遅れを戻す。
    /// 止めたら（飛ばした所でも）頼んだ時刻のフレームを出す
    #[test]
    fn live_playback_keeps_moving_when_decoding_is_slow() {
        crate::init();
        let dir = std::env::temp_dir().join(format!("ltv_cursor_live_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("a.mkv");
        let ok = std::process::Command::new(crate::builder::find_ffmpeg())
            .args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i", "testsrc2=s=160x90:r=60:d=8", "-c:v", "mpeg4", "-g", "60", "-bf", "0", "-sc_threshold", "1000000000"])
            .arg(&src)
            .status()
            .is_ok_and(|s| s.success());
        if !ok {
            return;
        }
        let exact = |t: f64, got: f64| (got - t).abs() < 0.6 / 60.0;
        let mut c = FrameCursor::with_read_ahead(VideoDecoder::open(&src, 160, 90).unwrap(), true);
        if let Reader::Ahead(a) = &c.reader {
            // 60 fps の素材を、1 秒に 45 枚ほど
            a.shared.0.lock().unwrap().delay = Duration::from_millis(21);
        }
        c.frame_at(0.0).unwrap();
        let start = Instant::now();
        let (mut shown, mut worst, mut jumped) = (Vec::<f64>::new(), 0.0f64, None);
        loop {
            let t = (start.elapsed().as_secs_f64() * 60.0).floor() / 60.0;
            if t > 6.0 {
                break;
            }
            let pts = with_live(true, || c.frame_at(t)).unwrap().unwrap().pts_secs;
            worst = worst.max(t - pts);
            if shown.last() != Some(&pts) {
                assert!(shown.last().is_none_or(|l| pts > *l), "{t}: 戻った {pts}");
                shown.push(pts);
            }
            // 2 回目に飛んだところで止める
            if c.gap.is_some_and(|k| t + 0.05 < k) && jumped.replace(c.seeks).is_some_and(|n| n != c.seeks) {
                let got = c.frame_at(t).unwrap().unwrap().pts_secs;
                assert!(exact(t, got), "止めた所 {t}: {got}");
                assert!(c.gap.is_none());
                break;
            }
            std::thread::sleep(Duration::from_secs_f64((t + 1.0 / 60.0 - start.elapsed().as_secs_f64()).max(0.0)));
        }
        let took = start.elapsed().as_secs_f64();
        eprintln!("{took:.1} 秒に {} 枚、遅れの最大 {worst:.2} 秒、シーク {} 回", shown.len(), c.seeks);
        // GitHub の macOS の環境は 3 コアで、ほかの試験と取り合うので、少なめに
        let least = if cfg!(target_os = "macos") { 5.0 } else { 15.0 };
        assert!(shown.len() as f64 > took * least, "{took:.1} 秒に {} 枚", shown.len());
        assert!(worst < if cfg!(target_os = "macos") { 4.0 } else { 2.0 }, "遅れ {worst}");
        assert!(c.seeks > 1, "先へ飛ばない");
        // しばらく使わなかったカーソルは、再生中でも頼んだ時刻のフレームを待つ
        let at = c.cur.as_ref().unwrap().pts_secs + 0.7;
        std::thread::sleep(UNUSED * 2);
        let got = with_live(true, || c.frame_at(at)).unwrap().unwrap().pts_secs;
        assert!(exact((at * 60.0).round() / 60.0, got), "使っていなかったあと {at}: {got}");
        // 遅れているときに止める（飛んでいないとき）・別の所を見る
        for t in [6.5, 6.6, 6.55, 2.0] {
            let got = c.frame_at(t).unwrap().unwrap().pts_secs;
            assert!(exact(t, got), "{t}: {got}");
        }
        drop(c);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 読み取りがとても遅い（1 枚 0.12 秒。性能の低い PC の、プロキシなしの大きな動画）: 追いつくまで待って止まらずに、読めたものから出す
    #[test]
    fn very_slow_decoding_is_not_taken_for_a_jump() {
        crate::init();
        let dir = std::env::temp_dir().join(format!("ltv_cursor_slow_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("a.mkv");
        let ok = std::process::Command::new(crate::builder::find_ffmpeg())
            .args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i", "testsrc2=s=160x90:r=60:d=6", "-c:v", "mpeg4", "-g", "250", "-bf", "0", "-sc_threshold", "1000000000"])
            .arg(&src)
            .status()
            .is_ok_and(|s| s.success());
        if !ok {
            return;
        }
        let mut c = FrameCursor::with_read_ahead(VideoDecoder::open(&src, 160, 90).unwrap(), true);
        c.frame_at(0.0).unwrap();
        if let Reader::Ahead(a) = &c.reader {
            a.shared.0.lock().unwrap().delay = Duration::from_millis(120);
        }
        let start = Instant::now();
        let mut shown = Vec::<f64>::new();
        while start.elapsed().as_secs_f64() < 3.0 {
            let t = (start.elapsed().as_secs_f64() * 60.0).floor() / 60.0;
            let pts = with_live(true, || c.frame_at(t)).unwrap().unwrap().pts_secs;
            if shown.last() != Some(&pts) {
                shown.push(pts);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let took = start.elapsed().as_secs_f64();
        eprintln!("{took:.1} 秒に {} 枚", shown.len());
        assert!(shown.len() as f64 > took * 3.0, "{took:.1} 秒に {} 枚", shown.len());
        drop(c);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 逆再生（後ろへ 1 コマずつ）: 前向きに読んだときと同じフレームを出し、1 コマごとにはシークしない
    #[test]
    fn backward_steps_reuse_decoded_frames() {
        crate::init();
        let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testmedia/cam1.mov");
        if !p.is_file() {
            return;
        }
        let fwd: Vec<f64> = {
            let mut c = FrameCursor::with_read_ahead(VideoDecoder::open(&p, 160, 90).unwrap(), false);
            (0..90).map(|i| c.frame_at(1.0 + i as f64 / 60.0).unwrap().unwrap().pts_secs).collect()
        };
        for ahead in [false, true] {
            let mut c = FrameCursor::with_read_ahead(VideoDecoder::open(&p, 160, 90).unwrap(), ahead);
            c.frame_at(3.0).unwrap();
            let seeks = c.seeks;
            let mut got = Vec::new();
            for i in (0..90).rev() {
                got.push(c.frame_at(1.0 + i as f64 / 60.0).unwrap().unwrap().pts_secs);
            }
            got.reverse();
            assert_eq!(got, fwd, "先読み {ahead}");
            // 1.5 秒を 90 コマ戻っても、まとめてデコードした回数だけ (1 秒ずつ) しかシークしない
            assert!(c.seeks - seeks <= 3, "シーク {} 回", c.seeks - seeks);
            // 前向きに戻っても正しいフレーム
            assert_eq!(c.frame_at(2.5).unwrap().unwrap().pts_secs, {
                let mut d = FrameCursor::with_read_ahead(VideoDecoder::open(&p, 160, 90).unwrap(), false);
                d.frame_at(2.5).unwrap().unwrap().pts_secs
            });
        }
    }
}