//! プレビューの合成がデコードした素材のフレームを、マルチカメラのタイルへ渡す（同じ素材を二重にデコードしない）。
//!
//! - マルチカメラの画面は、プレビューに映っているアングルの素材を `want` で頼む（素材の ID と、タイルが読むはずのファイル）。
//! - プレビューの合成（`with_tap` を付けたもの）は、頼まれた素材のフレームをデコードしたら、エフェクト・変形・色補正の前の
//!   そのままの絵を写して置く（`offer`。同じファイルを読んでいるときだけ）。タイルは `take` で取り出して、自分の大きさの RGBA にする。
//! - フレームが GPU の上にしかない（CPU を通さずに組んだタイル）ときは写せないので、`Tapped::gpu_only` で知らせる
//!   （タイルは自分のデコーダーで読む）。
//! - 書き出しの合成は `with_tap` を付けないので、ここを通らない。

use lemonteavideo_media::video::RgbaFrame;
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

/// 素材ごとに置いておくフレームの数（プレビューの先読みで少し先のフレームが来ても、今のフレームを捨てないように）
const KEEP: usize = 4;

/// 渡すフレーム（素材の中の時刻 `pts_secs`。並びはデコーダーの出力のまま: YUV の 8 / 10 ビット、または RGBA）
pub struct Tapped {
    pub frames: VecDeque<RgbaFrame>,
    /// GPU の上にしかないフレームが来た（写せない）
    pub gpu_only: bool,
    /// 写したフレームの数（統計）
    pub count: u64,
}

#[derive(Default)]
struct State {
    /// 素材の ID → タイルが読むファイルと、タイルの大きさ
    wanted: HashMap<String, (PathBuf, (u32, u32))>,
    got: HashMap<String, Tapped>,
    /// 最後に頼まれた・取り出された時刻（マルチカメラの画面が閉じて取りに来なくなったら、写すのをやめる）
    touched: Option<std::time::Instant>,
}

/// 取りに来なくなってから写すのをやめるまで（試験では、込み合っていて 1 枚に 1 秒以上かかっても切れないように長くする）
const IDLE: std::time::Duration = std::time::Duration::from_secs(if cfg!(test) { 60 } else { 1 });

static ANY: AtomicBool = AtomicBool::new(false);

/// テストで、頼みの一覧（プロセスで 1 つ）を同時に書き換えないため
#[cfg(test)]
pub(crate) static TEST_LOCK: Mutex<()> = Mutex::new(());

fn state() -> &'static Mutex<State> {
    static S: OnceLock<Mutex<State>> = OnceLock::new();
    S.get_or_init(Default::default)
}

/// 渡してほしい素材（ID・ファイル・タイルの大きさ）を決める（前の頼みは置き換える。空なら何も渡さない）。頼まなくなった素材のフレームは
/// 捨てる
pub fn want(list: &[(String, PathBuf, (u32, u32))]) {
    let mut s = state().lock().unwrap();
    s.touched = Some(std::time::Instant::now());
    let same = s.wanted.len() == list.len() && list.iter().all(|(id, p, z)| s.wanted.get(id).is_some_and(|w| (&w.0, &w.1) == (p, z)));
    if same {
        return;
    }
    s.wanted = list.iter().map(|(id, p, z)| (id.clone(), (p.clone(), *z))).collect();
    let keep: Vec<String> = s.wanted.keys().cloned().collect();
    s.got.retain(|k, _| keep.contains(k));
    ANY.store(!s.wanted.is_empty(), Ordering::Release);
}

/// 素材 `media_id` について渡されたもの（時刻 `t` 以前で、`t` に近いものから使う）。フレームは取り出したら消える
pub fn take(media_id: &str, t: f64, frame_dur: f64) -> (Option<RgbaFrame>, bool, u64) {
    let mut s = state().lock().unwrap();
    s.touched = Some(std::time::Instant::now());
    let Some(g) = s.got.get_mut(media_id) else { return (None, false, 0) };
    // `AngleStream::take_frame_for` と同じ: t (`FRAME_EPS` の余裕) までのうちいちばん新しいもの。古いものは捨てる
    let mut best = None;
    while let Some(f) = g.frames.front() {
        if f.pts_secs <= t + lemonteavideo_media::cursor::eps(frame_dur) {
            best = g.frames.pop_front();
        } else {
            break;
        }
    }
    // 先のフレームしかないのに大きく離れている (シークした・別の所を合成した) ものは捨てる
    while g.frames.front().is_some_and(|f| f.pts_secs > t + 1.0) {
        g.frames.pop_front();
    }
    (best, g.gpu_only, g.count)
}

/// 何か頼まれているか（合成が毎フレーム見る。頼まれていなければ鍵を取らない）
pub(crate) fn active() -> bool {
    ANY.load(Ordering::Acquire)
}

/// 素材 `media_id` を、このファイル `path` で頼まれていれば、タイルの大きさ（GPU の上だけのフレームを、縮めて読み戻すため）
pub(crate) fn wants(media_id: &str, path: Option<&Path>) -> Option<(u32, u32)> {
    let media_id = lemonteavideo_core::plain_key(media_id);
    let s = state().lock().unwrap();
    s.wanted.get(media_id).filter(|w| s.touched.is_some_and(|t| t.elapsed() <= IDLE) && path == Some(w.0.as_path())).map(|w| w.1)
}

/// プレビューの合成がデコードしたフレームを置く（頼まれた素材で、同じファイルを読んでいるときだけ）
pub(crate) fn offer(media_id: &str, path: Option<&Path>, f: &RgbaFrame) {
    let media_id = lemonteavideo_core::plain_key(media_id);
    let mut s = state().lock().unwrap();
    if s.touched.is_none_or(|t| t.elapsed() > IDLE) {
        return;
    }
    let Some(want) = s.wanted.get(media_id) else { return };
    if path != Some(want.0.as_path()) {
        return;
    }
    let g = s.got.entry(media_id.to_string()).or_insert_with(|| Tapped { frames: VecDeque::new(), gpu_only: false, count: 0 });
    if f.gpu.is_some() || f.data.is_empty() {
        g.gpu_only = true;
        return;
    }
    g.gpu_only = false;
    // 同じフレームを何度も合成する (止めている・同じ時刻) ときは写さない
    if g.frames.iter().any(|x| x.pts_secs == f.pts_secs) {
        return;
    }
    // 前へ戻った (シーク) ら、先のフレームは捨てる
    if g.frames.back().is_some_and(|x| x.pts_secs > f.pts_secs) {
        g.frames.clear();
    }
    if g.frames.len() >= KEEP {
        g.frames.pop_front();
    }
    g.count += 1;
    g.frames.push_back(RgbaFrame { pts_secs: f.pts_secs, width: f.width, height: f.height, format: f.format, data: f.data.clone(), gpu: None });
}

#[cfg(test)]
mod tests {
    use super::*;
    use lemonteavideo_media::video::OutFormat;

    fn fr(t: f64) -> RgbaFrame {
        RgbaFrame { pts_secs: t, width: 2, height: 2, format: OutFormat::Rgba, data: vec![0; 16], gpu: None }
    }

    /// 頼んだ素材・同じファイルだけ置く。時刻で取り出す。シークで先のものを捨てる。頼みをやめたら捨てる
    #[test]
    fn offer_and_take() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let p = PathBuf::from("a.mov");
        want(&[("m1".into(), p.clone(), (640, 360))]);
        assert_eq!((wants("m1", Some(&p)), wants("m1", None), wants("m2", Some(&p))), (Some((640, 360)), None, None));
        offer("m2", Some(&p), &fr(1.0));
        offer("m1", Some(Path::new("other.mov")), &fr(1.0));
        assert!(take("m1", 1.0, 0.04).0.is_none());
        for t in [1.0, 1.04, 1.08, 1.08] {
            offer("m1", Some(&p), &fr(t));
        }
        let (f, gpu, n) = take("m1", 1.05, 0.04);
        assert_eq!((f.map(|f| f.pts_secs), gpu, n), (Some(1.04), false, 3));
        // 戻った
        offer("m1", Some(&p), &fr(0.5));
        assert_eq!(take("m1", 0.5, 0.04).0.map(|f| f.pts_secs), Some(0.5));
        assert!(take("m1", 2.0, 0.04).0.is_none());
        // GPU の上だけのフレーム
        offer("m1", Some(&p), &RgbaFrame { data: Vec::new(), ..fr(3.0) });
        assert!(take("m1", 3.0, 0.04).1);
        want(&[]);
        assert!(!active());
        assert!(take("m1", 3.0, 0.04).0.is_none());
    }
}
