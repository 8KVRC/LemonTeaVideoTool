//! 再生の音量を、ぷつぷつ鳴らさずに変える。
//!
//! Windows の音量ミキサーのアプリの音量は、値を変えると音の区切り（10 ms）で段になって変わる（なだらかにつながらない。
//! 2026-12-23 に 1 kHz の音をループバックで録って確かめた）。つまみの動きをそのまま渡すと、動かしている間ぷつぷつする。そこで:
//!
//! - 下げるとき: サンプルに掛ける音量をすぐに下げ（コールバックがなだらかに変える。`Ramp`）、ミキサーの音量は細かい刻みで
//!   あとから追いつかせる。追いつく間は、サンプル × ミキサーが頼まれた音量のまま
//! - 上げるとき: ミキサーの音量を細かい刻みに分けて上げる（サンプルを 1 倍より大きくすると、割れたり、ミキサーを外で上げたときに
//!   大きな音が出たりするので、しない）
//! - 鳴らしていない間は、すぐに変える
//!
//! ユーザーがミキサーのつまみを動かしたときの段は Windows の中のことなので、アプリでは消せない

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

/// 出力の側のアプリの音量（倍率 0〜1）。WASAPI 共有モードでは、Windows の音量ミキサーのもの
pub(crate) trait MixerVolume: Send + Sync {
    fn set(&self, gain: f32) -> bool;
    fn get(&self) -> Option<f32>;
}

/// サンプルに掛ける音量をなだらかに変える（10 ms ほどで近づける）。目当ての値に着いたら、ちょうどその値になる
pub(crate) struct Ramp {
    now: Option<f32>,
    k: f32,
}

impl Ramp {
    pub fn new(sr: u32) -> Ramp {
        Ramp { now: None, k: 1.0 - (-1.0 / (0.01 * sr.max(1) as f32)).exp() }
    }

    /// 鳴らしていない: 次は目当ての値から始める
    pub fn reset(&mut self) {
        self.now = None;
    }

    /// 次の 1 サンプル（全チャンネル）に掛ける音量
    pub fn next(&mut self, target: f32) -> f32 {
        let v = match self.now {
            Some(v) if (v - target).abs() > 1e-5 => v + (target - v) * self.k,
            _ => target,
        };
        self.now = Some(v);
        v
    }
}

/// 刻みの間隔（Windows の音の区切りと同じ）
const TICK: Duration = Duration::from_millis(10);
/// 止めた・無音にしたあと、溜まった音が鳴り終わるのを待つ刻みの数
const DRAIN_TICKS: u32 = 10;

/// ミキサーの音量の次の値。上げるときは行き先の 1.2 % ずつ（無音から上げても 0.9 秒ほど）、下げる（追いつく）ときは差に合わせて 0.05〜0.1 dB ずつ
fn step(out: f32, want: f32) -> f32 {
    if want <= 0.0 {
        return want;
    }
    if out <= want {
        return want.min(out + want * 0.012);
    }
    let d = (20.0 * (want / out).log10() / 200.0).clamp(-0.1, -0.05);
    want.max(out * 10f32.powf(d / 20.0))
}

struct State {
    /// 頼まれた音量
    want: f32,
    /// ミキサーの今の音量（最後に見た・変えた値。まだ見ていなければ None）
    out: Option<f32>,
    /// ミキサーの音量を変えられなかった（次に頼まれるまで試さない）
    failed: bool,
    quit: bool,
}

struct Shared {
    st: Mutex<State>,
    cv: Condvar,
    mixer: Arc<dyn MixerVolume>,
    /// サンプルに掛ける音量（f32 のビット）
    gain: Arc<AtomicU32>,
    playing: Arc<AtomicBool>,
}

impl Shared {
    fn put(&self, st: &mut State, v: f32) {
        if self.mixer.set(v) {
            st.out = Some(v);
        } else {
            st.failed = true;
        }
        self.store_gain(st);
    }

    /// サンプルに掛ける分: ミキサーがまだ大きければ、その差だけ下げる（1 倍より大きくはしない）
    fn store_gain(&self, st: &State) {
        let g = match st.out {
            Some(o) if o > st.want => st.want / o,
            _ => 1.0,
        };
        self.gain.store(g.to_bits(), Ordering::Relaxed);
    }

    fn run(&self) {
        // 止まっている・無音の刻みの数
        let mut quiet = 0u32;
        let mut st = self.st.lock().unwrap();
        loop {
            let out = match st.out {
                Some(o) if o != st.want && !st.failed && !st.quit => o,
                _ if st.quit => return,
                _ => {
                    quiet = 0;
                    st = self.cv.wait(st).unwrap();
                    continue;
                }
            };
            quiet = if !self.playing.load(Ordering::Acquire) || st.want <= 0.0 { quiet + 1 } else { 0 };
            if quiet >= DRAIN_TICKS {
                let w = st.want;
                self.put(&mut st, w);
            } else if st.want > 0.0 {
                let v = step(out, st.want);
                self.put(&mut st, v);
            }
            drop(st);
            std::thread::sleep(TICK);
            st = self.st.lock().unwrap();
        }
    }
}

/// ミキサーの音量を、サンプルの音量と合わせてなだらかに変える。落とすと、残りをすぐに変えて終わる
pub(crate) struct Glide {
    sh: Arc<Shared>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Glide {
    pub fn new(mixer: Arc<dyn MixerVolume>, gain: Arc<AtomicU32>, playing: Arc<AtomicBool>) -> Glide {
        let st = State { want: 1.0, out: None, failed: false, quit: false };
        let sh = Arc::new(Shared { st: Mutex::new(st), cv: Condvar::new(), mixer, gain, playing });
        let s = sh.clone();
        Glide { sh, thread: Some(std::thread::spawn(move || s.run())) }
    }

    /// 音量を頼む。ミキサーの音量を変えられなければ false（呼ぶ側がサンプルに掛ける）
    pub fn set(&self, v: f32) -> bool {
        let v = if v.is_finite() { v.clamp(0.0, 1.0) } else { 1.0 };
        let mut st = self.sh.st.lock().unwrap();
        if st.out.is_none() {
            st.out = self.sh.mixer.get();
        }
        if st.out.is_none() {
            return false;
        }
        st.want = v;
        st.failed = false;
        if self.sh.playing.load(Ordering::Acquire) {
            self.sh.store_gain(&st);
            self.sh.cv.notify_all();
        } else {
            self.sh.put(&mut st, v);
        }
        !st.failed
    }

    /// ミキサーの音量が外で変えられていれば、その値（以後はそれに合わせ、追いつかせる途中ならやめる）。`first` なら変わっていなくても返す
    pub fn changed(&self, first: bool) -> Option<f32> {
        let mut st = self.sh.st.lock().unwrap();
        let cur = self.sh.mixer.get()?;
        if !first && st.out.is_some_and(|o| (o - cur).abs() < 1e-4) {
            return None;
        }
        st.out = Some(cur);
        st.want = cur;
        self.sh.store_gain(&st);
        Some(cur)
    }

    /// 追いつかせるのをやめる（ミキサーの音量は今のまま。このあとサンプルの音量は呼ぶ側が決める）
    pub fn cancel(&self) {
        let mut st = self.sh.st.lock().unwrap();
        if let Some(o) = st.out {
            st.want = o;
        }
    }
}

impl Drop for Glide {
    fn drop(&mut self) {
        self.sh.st.lock().unwrap().quit = true;
        self.sh.cv.notify_all();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        // Windows はアプリの音量を覚えているので、途中の値を残さない
        let mut st = self.sh.st.lock().unwrap();
        if st.out.is_some_and(|o| o != st.want) {
            let w = st.want;
            self.sh.put(&mut st, w);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 変えた値をすべて覚えるミキサー
    struct Fake(Mutex<Vec<f32>>);
    impl MixerVolume for Fake {
        fn set(&self, g: f32) -> bool {
            self.0.lock().unwrap().push(g);
            true
        }
        fn get(&self) -> Option<f32> {
            self.0.lock().unwrap().last().copied()
        }
    }

    fn setup(v: f32, playing: bool) -> (Arc<Fake>, Arc<AtomicU32>, Arc<AtomicBool>, Glide) {
        let m = Arc::new(Fake(Mutex::new(vec![v])));
        let gain = Arc::new(AtomicU32::new(1f32.to_bits()));
        let p = Arc::new(AtomicBool::new(playing));
        let g = Glide::new(m.clone(), gain.clone(), p.clone());
        assert_eq!(g.changed(true), Some(v));
        assert_eq!(g.changed(false), None);
        (m, gain, p, g)
    }
    fn gain(g: &AtomicU32) -> f32 {
        f32::from_bits(g.load(Ordering::Relaxed))
    }
    fn wait(m: &Fake, v: f32) {
        for _ in 0..500 {
            if m.get() == Some(v) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("{v} に着きません: {:?}", m.get());
    }

    #[test]
    fn ramp_is_smooth_and_lands_exactly() {
        let mut r = Ramp::new(48000);
        assert_eq!(r.next(1.0), 1.0);
        let mut last = 1.0;
        for _ in 0..48000 / 5 {
            let v = r.next(0.2);
            assert!(v <= last && last - v < 0.002, "{last} {v}");
            last = v;
        }
        assert_eq!(last, 0.2);
        // 止めたあとは、なだらかにせず目当ての値から
        r.reset();
        assert_eq!(r.next(1.0), 1.0);
    }

    #[test]
    fn steps_are_small_and_arrive() {
        for (a, b) in [(1.0f32, 0.5f32), (1.0, 0.01), (0.1, 1.0), (0.5, 0.52), (0.0, 0.3), (0.9, 0.0)] {
            let (mut v, mut n) = (a, 0);
            while v != b {
                let w = step(v, b);
                if b > 0.0 {
                    assert!((w - v).abs() < 0.0125 * v.max(b), "{a} -> {b}: {v} {w}");
                }
                assert!((w - v) * (b - a) > 0.0, "{a} -> {b}: {v} {w}");
                v = w;
                n += 1;
                assert!(n < 700, "{a} -> {b}");
            }
        }
    }

    /// 再生中に下げる: サンプルはすぐ下がり、ミキサーは細かく追いつき、最後はサンプルが 1 倍に戻る
    #[test]
    fn lowering_while_playing() {
        let (m, g, _p, gl) = setup(1.0, true);
        assert!(gl.set(0.8));
        assert!(m.get().unwrap() * gain(&g) < 0.82);
        // 自分で動かしている途中を、外で変えられたと間違えない
        for _ in 0..10 {
            assert_eq!(gl.changed(false), None);
            std::thread::sleep(Duration::from_millis(5));
        }
        wait(&m, 0.8);
        drop(gl);
        assert_eq!(gain(&g), 1.0);
        assert!(m.0.lock().unwrap().windows(2).all(|w| w[1] < w[0] && w[1] / w[0] > 0.98));
    }

    /// 再生中に上げる: サンプルは 1 倍を超えず、ミキサーが細かく上がる
    #[test]
    fn raising_while_playing() {
        let (m, g, _p, gl) = setup(0.5, true);
        assert!(gl.set(1.0));
        assert_eq!(gain(&g), 1.0);
        wait(&m, 1.0);
        assert!(m.0.lock().unwrap().windows(2).all(|w| w[1] > w[0] && w[1] / w[0] < 1.03));
    }

    #[test]
    fn stopped_mute_external_and_drop() {
        // 止まっている間はすぐに
        let (m, g, p, gl) = setup(1.0, false);
        assert!(gl.set(0.25));
        assert_eq!((m.get(), gain(&g)), (Some(0.25), 1.0));
        // 再生中の無音: サンプルはすぐ 0、ミキサーは鳴り終わってから 0
        p.store(true, Ordering::Release);
        assert!(gl.set(0.0));
        assert_eq!(gain(&g), 0.0);
        wait(&m, 0.0);
        // 追いつかせる途中で外から変えられたら、そちらに合わせる
        p.store(false, Ordering::Release);
        gl.set(1.0);
        p.store(true, Ordering::Release);
        gl.set(0.1);
        std::thread::sleep(Duration::from_millis(50));
        {
            let st = gl.sh.st.lock().unwrap();
            m.set(0.6);
            drop(st);
        }
        assert_eq!(gl.changed(false), Some(0.6));
        assert_eq!(gain(&g), 1.0);
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(m.get(), Some(0.6));
        // やめる: ミキサーは今のまま
        gl.set(0.2);
        gl.cancel();
        let v = m.get();
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(m.get(), v);
        // 落とすと、頼まれた値で終わる
        gl.set(0.3);
        drop(gl);
        assert_eq!(m.get(), Some(0.3));
    }
}
