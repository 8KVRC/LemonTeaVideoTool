//! 音を作るスレッドの組（聞くときだけ。書き出しなど、急がないときは rayon）。
//!
//! rayon の待っているスレッドは、眠る前に `yield_now`（Windows の `SwitchToThread`）を何度も呼ぶ。Windows はそのたびに、優先度の低い
//! スレッドにも 1 回の持ち時間（数十ミリ秒）をまるごと渡すので、映像の読み込みなどで CPU が混んでいると、優先度を上げておいても間に合わない
//! （測ると、0.3 ms で済む計算に 40 ms かかることがあった）。ここでは、
//!
//! - 待つときは必ず眠る。起こされたら、優先度のとおりにすぐ動く
//! - 頼んだスレッドも一緒に計算して、待つのは、ほかのスレッドがもう始めた分だけ。起こしたスレッドがなかなか動けなくても、止まらない
//! - 軽いときは、ほかのスレッドを起こさない。急に重くなったら（休んでいたトラックが一斉に入るなど）、その場で起こす

use std::any::Any;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::Instant;

/// 1 人で受け持つ重さの目安（音の長さに対する、計算の時間の割合）。合計がこれより軽ければ、頼んだスレッドだけで作る
const SHARE: f64 = 0.05;

/// 今の仕事: 番号を受け取る関数と、番号の数
#[derive(Clone, Copy)]
struct Job {
    run: *const (dyn Fn(usize) + Sync),
    count: usize,
}

// SAFETY: 指す先は、どのスレッドから呼んでもよい関数（Sync）。`Team::each` が、使っているスレッドがいなくなるまで待つ
unsafe impl Send for Job {}

#[derive(Default)]
struct State {
    job: Option<Job>,
    /// 何番目の仕事か（同じ仕事に、2 度入らないように）
    turn: u64,
    /// 今の仕事をしている、ほかのスレッドの数
    inside: usize,
    /// 仕事の中のパニック（頼んだ側に渡す）
    failed: Option<Box<dyn Any + Send>>,
    quit: bool,
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    go: Condvar,
    done: Condvar,
    /// 次に計算する番号
    next: AtomicUsize,
}

impl Shared {
    /// 残っている番号を、順に計算する。`after` は、1 つ終えるごとに呼ぶ
    fn run(&self, job: Job, mut after: impl FnMut(usize)) {
        loop {
            let i = self.next.fetch_add(1, Relaxed);
            if i >= job.count {
                return;
            }
            // SAFETY: `each` は、ここを抜けるまで待つので、関数はまだある
            unsafe { (*job.run)(i) };
            after(i);
        }
    }

    fn work(&self) {
        let (mut s, mut seen) = (self.state.lock().unwrap(), 0);
        while !s.quit {
            let Some(job) = s.job.filter(|_| s.turn != seen) else {
                s = self.go.wait(s).unwrap();
                continue;
            };
            seen = s.turn;
            s.inside += 1;
            drop(s);
            let r = catch_unwind(AssertUnwindSafe(|| self.run(job, |_| ())));
            s = self.state.lock().unwrap();
            s.inside -= 1;
            if let Err(e) = r {
                s.failed.get_or_insert(e);
            }
            if s.inside == 0 {
                self.done.notify_one();
            }
        }
    }
}

/// 並びの先頭。別々の番号だけを、別々のスレッドから使う
struct Slots<T>(*mut T);

// SAFETY: `zip` が、1 つの番号を 1 つのスレッドにだけ渡す
unsafe impl<T: Send> Sync for Slots<T> {}

impl<T> Slots<T> {
    /// # Safety
    /// `i` は並びの長さより小さく、ほかのスレッドが同じ番号を使っていないこと
    #[allow(clippy::mut_from_ref)]
    unsafe fn at(&self, i: usize) -> &mut T {
        unsafe { &mut *self.0.add(i) }
    }
}

pub struct Team {
    shared: Arc<Shared>,
    threads: Vec<JoinHandle<()>>,
    share: f64,
    /// 1 度に頼めるのは 1 つの仕事だけ
    one: Mutex<()>,
}

impl Team {
    /// 手伝うスレッドを `n` 本まで作る。`first` は、それぞれのスレッドの最初に呼ぶ（優先度を決めるなど）
    pub fn new(n: usize, first: impl Fn() + Clone + Send + 'static) -> Team {
        let shared: Arc<Shared> = Arc::default();
        let start = |i| {
            let (me, first) = (shared.clone(), first.clone());
            std::thread::Builder::new().name(format!("sound-engine-{i}")).spawn(move || {
                first();
                me.work()
            })
        };
        let threads = (1..=n).map_while(|i| start(i).ok()).collect();
        Team { shared, threads, share: SHARE, one: Mutex::new(()) }
    }

    /// 0〜`count` の番号を、1 度ずつ `f` に渡す。はじめに `helpers` 人までを起こし、`limit` 秒を過ぎても残っていれば、あとの人も起こす
    fn each(&self, count: usize, helpers: usize, limit: f64, f: &(dyn Fn(usize) + Sync)) {
        let most = count.saturating_sub(1).min(self.threads.len());
        if most == 0 {
            return (0..count).for_each(f);
        }
        let _one = self.one.lock().unwrap_or_else(|e| e.into_inner());
        // SAFETY: 長さの違うだけの型。下で、使っているスレッドがいなくなるまで待ってから戻る
        let job = Job { run: unsafe { std::mem::transmute::<*const (dyn Fn(usize) + Sync + '_), *const (dyn Fn(usize) + Sync + 'static)>(f) }, count };
        {
            let mut s = self.shared.state.lock().unwrap();
            self.shared.next.store(0, Relaxed);
            (s.job, s.turn) = (Some(job), s.turn + 1);
        }
        let wake = |n: usize| (0..n).for_each(|_| self.shared.go.notify_one());
        let (first, begun) = (helpers.min(most), Instant::now());
        wake(first);
        let mut rest = most - first;
        let mine = catch_unwind(AssertUnwindSafe(|| {
            self.shared.run(job, |i| {
                if rest > 0 && begun.elapsed().as_secs_f64() > limit {
                    wake(rest.min(count - 1 - i));
                    rest = 0;
                }
            })
        }));
        let mut s = self.shared.state.lock().unwrap();
        // これから起きるスレッドは入れない
        s.job = None;
        while s.inside > 0 {
            s = self.shared.done.wait(s).unwrap();
        }
        let theirs = s.failed.take();
        drop(s);
        if let Some(e) = mine.err().or(theirs) {
            resume_unwind(e);
        }
    }

    /// `a` と `b` の同じ番号どうしを `f` に渡す。`cost` は、前に掛かった時間の合計（この分の音の長さ `secs` に対する割合。分からなければ無限大）で、
    /// 何人に手伝ってもらうかを決めて、今の分に直す
    pub fn zip<A: Send, B: Send>(&self, cost: &mut f64, secs: f64, a: &mut [A], b: &mut [B], f: impl Fn(&mut A, &mut B) + Sync) {
        let (count, spent) = (a.len().min(b.len()), AtomicU64::new(0));
        let (a, b) = (&Slots(a.as_mut_ptr()), &Slots(b.as_mut_ptr()));
        self.each(count, (*cost / self.share) as usize, self.share * secs, &|i| {
            let t = Instant::now();
            // SAFETY: `i` は両方の長さより小さく、`each` は 1 つの番号を 1 度しか渡さない
            unsafe { f(a.at(i), b.at(i)) };
            spent.fetch_add(t.elapsed().as_nanos() as u64, Relaxed);
        });
        let now = spent.into_inner() as f64 * 1e-9 / secs;
        // 重くなったらすぐに、軽くなったらゆっくり
        *cost = if cost.is_finite() { now.max(*cost * 0.9 + now * 0.1) } else { now };
    }

    /// いつも全員を起こす（試験用）
    #[cfg(test)]
    pub fn eager(n: usize) -> Team {
        let mut t = Team::new(n, || ());
        t.share = 0.0;
        t
    }
}

impl Drop for Team {
    fn drop(&mut self) {
        self.shared.state.lock().unwrap().quit = true;
        self.shared.go.notify_all();
        for t in self.threads.drain(..) {
            t.join().ok();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_item_is_done_once() {
        let team = Team::new(3, || ());
        for k in 0..6000usize {
            let n = k % 40;
            let (mut a, mut b): (Vec<usize>, Vec<usize>) = ((0..n).collect(), vec![0; n]);
            // 全員を起こす・1 人で・2 人に手伝ってもらう
            let mut cost = [f64::INFINITY, 0.0, 0.12][k % 3];
            team.zip(&mut cost, 0.005, &mut a, &mut b, |a, b| {
                *b += *a * 2 + k;
                *a = usize::MAX;
            });
            assert!(cost.is_finite() && a.iter().all(|a| *a == usize::MAX) && b.iter().enumerate().all(|(i, b)| *b == i * 2 + k), "{k}");
        }
        // 重さ: 上がるときはすぐ、下がるときはゆっくり
        let mut cost = 0.0;
        team.zip(&mut cost, 0.01, &mut [(); 4], &mut [(); 4], |_, _| std::thread::sleep(std::time::Duration::from_millis(2)));
        assert!(cost >= 0.8, "{cost}");
        let was = cost;
        team.zip(&mut cost, 0.01, &mut [(); 4], &mut [(); 4], |_, _| ());
        assert!(cost < was && cost > was * 0.8, "{was} → {cost}");
    }

    /// 起こしたスレッドがまだ動けなくても（CPU が混んでいるとき）、頼んだ側だけで終わる
    #[test]
    fn sleepers_are_not_waited_for() {
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let g = gate.clone();
        let team = Team::new(2, move || drop(g.1.wait_while(g.0.lock().unwrap(), |open| !*open).unwrap()));
        let (mut a, mut b) = ([1; 100], [0; 100]);
        team.zip(&mut f64::INFINITY.clone(), 1.0, &mut a, &mut b, |a, b| *b += *a);
        assert_eq!(b, [1; 100]);
        *gate.0.lock().unwrap() = true;
        gate.1.notify_all();
        team.zip(&mut f64::INFINITY.clone(), 1.0, &mut a, &mut b, |a, b| *b += *a);
        assert_eq!(b, [2; 100]);
    }

    /// 前は軽かったので 1 人で始めても、重ければ、途中からほかのスレッドも手伝う
    #[test]
    fn a_sudden_weight_wakes_the_others() {
        let team = Team::new(3, || ());
        let who = Mutex::new(std::collections::HashSet::new());
        let (mut cost, mut a) = (0.0, [0; 16]);
        team.zip(&mut cost, 0.01, &mut a, &mut [(); 16], |a, _| {
            std::thread::sleep(std::time::Duration::from_millis(5));
            who.lock().unwrap().insert(std::thread::current().id());
            *a += 1;
        });
        assert_eq!(a, [1; 16]);
        assert!(who.lock().unwrap().len() > 1 && cost > 1.0, "{cost}");
    }

    /// 手伝うスレッドの中のパニックも、頼んだ側に届き、そのあとも使える
    #[test]
    fn a_panic_reaches_the_caller() {
        let team = Team::eager(3);
        for bad in [0, 17, 39] {
            let mut a: Vec<usize> = (0..40).collect();
            let r = catch_unwind(AssertUnwindSafe(|| team.zip(&mut 1.0, 1.0, &mut a, &mut [(); 40], |a, _| assert!(*a != bad, "だめな番号"))));
            assert!(r.is_err());
            team.zip(&mut 1.0, 1.0, &mut a, &mut [(); 40], |a, _| *a += 1);
            assert!(a.iter().enumerate().all(|(i, a)| *a == i + 1));
        }
    }
}
