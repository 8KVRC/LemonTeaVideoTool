//! とても小さい値（非正規化数）を 0 として計算する設定。
//!
//! 無音が続くと、フィルターや響きの中の値が限りなく小さくなる。CPU はこの大きさの計算だけがとても遅いので、音を作る間は 0 にする
//! （ふつうの大きさの値は、1 ビットも変わらない）。設定はスレッドごと。

/// 作っている間だけ有効にして、落とすと元に戻す
pub struct Flush(u64);

impl Flush {
    pub fn new() -> Flush {
        let old = get();
        set(old | BITS);
        Flush(old)
    }
}

impl Default for Flush {
    fn default() -> Flush {
        Flush::new()
    }
}

impl Drop for Flush {
    fn drop(&mut self) {
        set(self.0);
    }
}

#[cfg(target_arch = "x86_64")]
mod cpu {
    /// 結果を 0 に (FTZ)・入ってきたものも 0 に (DAZ)
    pub const BITS: u64 = 0x8040;

    pub fn get() -> u64 {
        let mut v = 0u32;
        // SAFETY: SSE の設定（MXCSR）を、手元の場所に写すだけ
        unsafe { std::arch::asm!("stmxcsr [{}]", in(reg) &mut v, options(nostack, preserves_flags)) };
        v as u64
    }

    pub fn set(v: u64) {
        let v = v as u32;
        // SAFETY: 読んだ値の、小さい値の扱いのビットだけを変えたもの
        unsafe { std::arch::asm!("ldmxcsr [{}]", in(reg) &v, options(nostack, readonly, preserves_flags)) };
    }
}

#[cfg(target_arch = "aarch64")]
mod cpu {
    /// 小さい値を 0 に (FZ)
    pub const BITS: u64 = 1 << 24;

    pub fn get() -> u64 {
        let mut v = 0u64;
        // SAFETY: 計算の設定（FPCR）を読むだけ
        unsafe { std::arch::asm!("mrs {}, fpcr", out(reg) v, options(nomem, nostack, preserves_flags)) };
        v
    }

    pub fn set(v: u64) {
        // SAFETY: 読んだ値の、小さい値の扱いのビットだけを変えたもの
        unsafe { std::arch::asm!("msr fpcr, {}", in(reg) v, options(nomem, nostack, preserves_flags)) };
    }
}

#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
mod cpu {
    pub const BITS: u64 = 0;
    pub fn get() -> u64 {
        0
    }
    pub fn set(_: u64) {}
}

use cpu::{BITS, get, set};

#[cfg(test)]
mod tests {
    use super::*;
    use std::hint::black_box;

    #[test]
    fn tiny_values_become_zero_only_while_making_sound() {
        let small = || black_box(1e-300f64) * black_box(1e-20f64);
        assert!(small() > 0.0);
        {
            let _f = Flush::new();
            assert!(cfg!(not(any(target_arch = "x86_64", target_arch = "aarch64"))) || small() == 0.0);
            assert_eq!(black_box(0.1f64) + black_box(0.2f64), 0.30000000000000004);
        }
        assert!(small() > 0.0);
    }
}
