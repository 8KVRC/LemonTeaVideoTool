// SPDX-License-Identifier: GPL-3.0-only
//! 音を溜めておく所。サンプルの 1 つずつに、頭からの番号がある。
//!
//! 入れるスレッドは、来た順に、番号の所へ書く。取り出すスレッド (ドライバーの呼び出し) は、頼まれた数だけ、いつも番号を進める。
//! まだ来ていない番号は無音になり、あとから来ても鳴らない。そのため、間に合わないことがあっても、順番も、鳴る時刻もずれない。どちらも待たない

use std::sync::atomic::Ordering::{Acquire, Relaxed, Release};
use std::sync::atomic::{AtomicU32, AtomicU64};

pub struct Ring {
    data: Box<[AtomicU32]>,
    /// 次に書く番号と、次に鳴らす番号 (増えるだけ。間に合わないと、鳴らす方が先に進む)
    put: AtomicU64,
    taken: AtomicU64,
}

impl Ring {
    pub fn new(size: usize) -> Ring {
        Ring { data: (0..size).map(|_| AtomicU32::new(0)).collect(), put: 0.into(), taken: 0.into() }
    }

    fn at(&self, n: u64) -> &AtomicU32 {
        &self.data[(n % self.data.len() as u64) as usize]
    }

    /// 続きを入れる。まだ鳴らしていないものを上書きしてしまうほど多ければ、入れずに false (頼んだ分だけが来ていれば、起こらない)
    pub fn push(&self, src: &[f32]) -> bool {
        let put = self.put.load(Relaxed);
        let end = put + src.len() as u64;
        if end > self.taken.load(Acquire) + self.data.len() as u64 {
            return false;
        }
        for (n, x) in (put..end).zip(src) {
            self.at(n).store(x.to_bits(), Relaxed);
        }
        self.put.store(end, Release);
        true
    }

    /// `out` の分だけ番号を進めて、間に合っていた数を返す (残りは無音)
    pub fn pop(&self, out: &mut [f32]) -> usize {
        let taken = self.taken.load(Relaxed);
        let n = self.put.load(Acquire).saturating_sub(taken).min(out.len() as u64) as usize;
        let (ready, late) = out.split_at_mut(n);
        for (n, x) in (taken..).zip(ready) {
            *x = f32::from_bits(self.at(n).load(Relaxed));
        }
        late.fill(0.0);
        self.taken.store(taken + out.len() as u64, Release);
        n
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn late_sound_never_moves() {
        let r = Ring::new(8);
        let pop = |n: usize| {
            let mut b = vec![9.0; n];
            let ready = r.pop(&mut b);
            (ready, b)
        };
        assert!(r.push(&[1.0, 2.0, 3.0]));
        assert_eq!(pop(2), (2, vec![1.0, 2.0]));
        // 1 つ足りない・全部足りない
        assert_eq!(pop(2), (1, vec![3.0, 0.0]));
        assert_eq!(pop(2), (0, vec![0.0, 0.0]));
        // 4・5・6 番目のものは、もう無音で鳴らした。7 番目から鳴る
        assert!(r.push(&[4.0, 5.0, 6.0, 7.0]));
        assert_eq!(pop(2), (1, vec![7.0, 0.0]));
        assert!(r.push(&[8.0, 9.0, 10.0]));
        assert_eq!(pop(2), (2, vec![9.0, 10.0]));
        // 1 周分まで
        assert!(r.push(&[1.0; 8]) && !r.push(&[1.0]));
        assert_eq!(pop(9).0, 8);
    }

    /// 2 つのスレッドで、わざと間に合わないことがあるようにして: 鳴ったものは、いつも番号のとおり
    #[test]
    fn keeps_its_place_across_threads() {
        const ALL: u64 = 200_000;
        let r = Ring::new(256);
        std::thread::scope(|s| {
            s.spawn(|| {
                let mut n = 0;
                while n < ALL {
                    let b: Vec<f32> = (n..(n + 37).min(ALL)).map(|x| x as f32 + 1.0).collect();
                    if r.push(&b) {
                        n += b.len() as u64;
                    } else {
                        std::thread::yield_now();
                    }
                }
            });
            let (mut n, mut good, mut b) = (0u64, 0, [0.0; 23]);
            while n < ALL {
                // 8 回に 1 回は、来ているかを見ずに取り出す
                while n % 8 != 0 && r.put.load(Acquire) < (n + 23).min(ALL) {
                    std::thread::yield_now();
                }
                r.pop(&mut b);
                for x in b {
                    assert!(x == 0.0 || x == n as f32 + 1.0, "{n}: {x}");
                    good += (x != 0.0) as u64;
                    n += 1;
                }
            }
            assert!(good > ALL / 2, "{good}");
        });
    }
}
