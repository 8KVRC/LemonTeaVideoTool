//! プラグインに渡すバッファー: ポート（VST3 ではバス）ごと、チャンネルごと。

use std::ffi::c_void;

/// 音の値（32-bit float か 64-bit float）
pub trait Sample: Copy + Send + 'static {
    fn wide(self) -> f64;
    fn narrow(v: f64) -> Self;
}

impl Sample for f32 {
    fn wide(self) -> f64 {
        self as f64
    }
    fn narrow(v: f64) -> f32 {
        v as f32
    }
}

impl Sample for f64 {
    fn wide(self) -> f64 {
        self
    }
    fn narrow(v: f64) -> f64 {
        v
    }
}

#[derive(Default)]
pub struct Wires {
    /// 64-bit float で渡すか
    pub wide: bool,
    narrow: Vec<Vec<Vec<f32>>>,
    double: Vec<Vec<Vec<f64>>>,
    p32: Vec<Vec<*mut f32>>,
    p64: Vec<Vec<*mut f64>>,
}

// SAFETY: 指しているのは、自分の持つバッファーだけ
unsafe impl Send for Wires {}

impl Wires {
    /// `channels` は、ポートごとのチャンネル数。`frames` は、1 回の長さの上限
    pub fn new(channels: &[usize], frames: usize, wide: bool) -> Wires {
        fn make<T: Copy + Default>(channels: &[usize], frames: usize) -> (Vec<Vec<Vec<T>>>, Vec<Vec<*mut T>>) {
            let mut v: Vec<Vec<Vec<T>>> = channels.iter().map(|c| vec![vec![T::default(); frames]; *c]).collect();
            let p = v.iter_mut().map(|p| p.iter_mut().map(|c| c.as_mut_ptr()).collect()).collect();
            (v, p)
        }
        let mut w = Wires { wide, ..Default::default() };
        if wide {
            (w.double, w.p64) = make(channels, frames);
        } else {
            (w.narrow, w.p32) = make(channels, frames);
        }
        w
    }

    pub fn ports(&self) -> usize {
        self.p32.len().max(self.p64.len())
    }

    pub fn channels(&self, port: usize) -> usize {
        if self.wide { self.p64[port].len() } else { self.p32[port].len() }
    }

    /// チャンネルのバッファーの場所の並び（32-bit なら `*mut *mut f32`）
    pub fn pointers(&mut self, port: usize) -> *mut c_void {
        if self.wide { self.p64[port].as_mut_ptr() as *mut c_void } else { self.p32[port].as_mut_ptr() as *mut c_void }
    }

    pub fn clear(&mut self, n: usize) {
        self.narrow.iter_mut().flatten().for_each(|c| c[..n].fill(0.0));
        self.double.iter_mut().flatten().for_each(|c| c[..n].fill(0.0));
    }

    /// 最初のポートに、ステレオの音を入れる（モノラルのプラグインには、左右を混ぜる）
    pub fn put<S: Sample>(&mut self, [l, r]: [&[S]; 2]) {
        fn go<S: Sample, T: Sample>(port: Option<&mut Vec<Vec<T>>>, l: &[S], r: &[S]) {
            match port.map(|p| &mut p[..]) {
                Some([one]) => one.iter_mut().zip(l.iter().zip(r)).for_each(|(o, (l, r))| *o = T::narrow((l.wide() + r.wide()) * 0.5)),
                Some([a, b, ..]) => {
                    a.iter_mut().zip(l).for_each(|(o, v)| *o = T::narrow(v.wide()));
                    b.iter_mut().zip(r).for_each(|(o, v)| *o = T::narrow(v.wide()));
                }
                _ => {}
            }
        }
        if self.wide { go(self.double.first_mut(), l, r) } else { go(self.narrow.first_mut(), l, r) }
    }

    /// 最初のポートの音を取り出す（モノラルなら、左右に同じ音）。`add` なら足す
    pub fn take<S: Sample>(&self, [l, r]: [&mut [S]; 2], add: bool) {
        fn go<S: Sample, T: Sample>(port: Option<&Vec<Vec<T>>>, l: &mut [S], r: &mut [S], add: bool) {
            let Some((a, b)) = port.and_then(|p| Some((p.first()?, p.get(1).or(p.first())?))) else { return };
            for (o, x) in [(l, a), (r, b)] {
                if add {
                    o.iter_mut().zip(x).for_each(|(o, v)| *o = S::narrow(o.wide() + v.wide()));
                } else {
                    o.iter_mut().zip(x).for_each(|(o, v)| *o = S::narrow(v.wide()));
                }
            }
        }
        if self.wide { go(self.double.first(), l, r, add) } else { go(self.narrow.first(), l, r, add) }
    }
}
