//! サンプリングレートの変換。長い sinc のフィルターを、必要な位置の分だけ作っておいて掛ける（位相はずれない。長さも合う）。

use std::f64::consts::PI;

/// 1 度に掛ける掛け算の区切り
const LANES: usize = 8;

pub struct Resampler {
    /// 出力 / 入力 = up / down
    up: usize,
    down: usize,
    taps: usize,
    /// 位置ごとの重み（`up` 本 x `taps`）
    rows: Vec<f64>,
    hist: [Vec<f64>; 2],
    /// `hist` の頭に当たる、入力の位置
    head: i64,
    /// 次に作る出力の番号
    next: i64,
    /// 受け取った入力の長さ
    got: i64,
}

fn gcd(a: usize, b: usize) -> usize {
    if b == 0 { a } else { gcd(b, a % b) }
}

fn bessel(x: f64) -> f64 {
    let (mut s, mut t, mut k) = (1.0, 1.0, 1.0);
    while t > s * 1e-17 {
        t *= (x / (2.0 * k)).powi(2);
        s += t;
        k += 1.0;
    }
    s
}

impl Resampler {
    /// 書き出し用（折り返しの音は -120 dB より下。上の端の 9% で切り終える）
    pub fn new(from: u32, to: u32) -> Resampler {
        Resampler::with(from, to, 0.093, 13.0)
    }

    /// 聞くとき用（遅れが短い）
    pub fn quick(from: u32, to: u32) -> Resampler {
        Resampler::with(from, to, 0.25, 9.0)
    }

    /// `slope` は、切り始めから切り終わりまで（低い方のサンプリングレートの半分に対する割合）。`beta` はカイザー窓の形
    fn with(from: u32, to: u32, slope: f64, beta: f64) -> Resampler {
        let g = gcd(from as usize, to as usize).max(1);
        let (up, down) = (to as usize / g, from as usize / g);
        // 1 = 入力のサンプリングレート
        let top = 0.5 * (to as f64 / from as f64).min(1.0);
        let width = slope * top;
        let cut = top - width / 2.0;
        // カイザー窓の長さの式（beta から減衰、減衰から長さ）
        let att = beta / 0.1102 + 8.7;
        let taps = (((att - 7.95) / (14.36 * width)).ceil() as usize).div_ceil(LANES) * LANES;
        let half = taps as f64 / 2.0;
        let i0 = bessel(beta);
        let mut rows = Vec::with_capacity(up * taps);
        for p in 0..up {
            let f = p as f64 / up as f64;
            let row: Vec<f64> = (0..taps)
                .map(|k| {
                    let x = k as f64 - (half - 1.0) - f;
                    let s = if x.abs() < 1e-12 { 2.0 * cut } else { (2.0 * PI * cut * x).sin() / (PI * x) };
                    s * bessel(beta * (1.0 - (x / half).powi(2)).max(0.0).sqrt()) / i0
                })
                .collect();
            let sum: f64 = row.iter().sum();
            rows.extend(row.into_iter().map(|v| v / sum));
        }
        let pad = taps / 2;
        Resampler { up, down, taps, rows, hist: [vec![0.0; pad], vec![0.0; pad]], head: -(pad as i64), next: 0, got: 0 }
    }

    /// 出力が入力より遅れる分（入力のサンプル）。先の入力が届くまで、作れない
    pub fn wait(&self) -> usize {
        self.taps / 2
    }

    /// `x` を渡して、作れるところまで `out` に足す
    pub fn push(&mut self, x: [&[f64]; 2], out: &mut [Vec<f64>; 2]) {
        self.got += x[0].len() as i64;
        for c in 0..2 {
            self.hist[c].extend_from_slice(x[c]);
        }
        self.make(i64::MAX, out);
    }

    /// 終わり。全部で `ceil(入力の長さ x 出力 / 入力)` サンプルになるまで作る
    pub fn finish(&mut self, out: &mut [Vec<f64>; 2]) {
        let total = (self.got * self.up as i64 + self.down as i64 - 1) / self.down as i64;
        self.hist.iter_mut().for_each(|h| h.extend(std::iter::repeat_n(0.0, self.taps + 1)));
        self.make(total, out);
    }

    fn make(&mut self, end: i64, out: &mut [Vec<f64>; 2]) {
        let half = (self.taps / 2) as i64;
        while self.next < end {
            let at = self.next * self.down as i64;
            let (i, p) = (at.div_euclid(self.up as i64), at.rem_euclid(self.up as i64) as usize);
            let from = i - half + 1 - self.head;
            if from + self.taps as i64 > self.hist[0].len() as i64 {
                break;
            }
            let row = &self.rows[p * self.taps..][..self.taps];
            for c in 0..2 {
                out[c].push(dot(&self.hist[c][from as usize..][..self.taps], row));
            }
            self.next += 1;
        }
        // もう使わない所を捨てる
        let need = (self.next * self.down as i64).div_euclid(self.up as i64) - half + 1 - self.head;
        if need > 65536 {
            let n = (need as usize).min(self.hist[0].len());
            self.hist.iter_mut().for_each(|h| {
                h.drain(..n);
            });
            self.head += n as i64;
        }
    }
}

fn dot(a: &[f64], b: &[f64]) -> f64 {
    let mut s = [0f64; LANES];
    for (a, b) in a.chunks_exact(LANES).zip(b.chunks_exact(LANES)) {
        for k in 0..LANES {
            s[k] += a[k] * b[k];
        }
    }
    s.iter().sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(hz: f64, rate: f64, n: usize) -> Vec<f64> {
        (0..n).map(|i| (2.0 * PI * hz * i as f64 / rate).sin() * 0.5).collect()
    }

    fn run(x: &[f64], from: u32, to: u32) -> Vec<f64> {
        let mut r = Resampler::new(from, to);
        let mut o = [vec![], vec![]];
        // ばらばらの長さで渡す
        let (mut a, mut k) = (0, 100);
        while a < x.len() {
            let b = (a + k).min(x.len());
            r.push([&x[a..b], &x[a..b]], &mut o);
            (a, k) = (b, k * 7 % 1013 + 1);
        }
        r.finish(&mut o);
        assert!(o[0] == o[1]);
        o[0].clone()
    }

    #[test]
    fn tones_keep_their_place_and_nothing_folds_back() {
        for (from, to) in [(96000, 44100), (48000, 44100), (44100, 48000), (48000, 96000), (192000, 48000), (44100, 96000)] {
            let n = from as usize / 2;
            let y = run(&tone(1000.0, from as f64, n), from, to);
            assert_eq!(y.len(), (n * to as usize).div_ceil(from as usize), "{from} {to}");
            let want = tone(1000.0, to as f64, y.len());
            // 端の、窓に入り切らない所を除く
            let e = (1000..y.len() - 1000).fold(0f64, |m, i| m.max((y[i] - want[i]).abs()));
            assert!(e < 1e-6, "{from} {to}: {e:e}");
            if to < from {
                // 出せない高さの音は消える
                let y = run(&tone(to as f64 * 0.51, from as f64, n), from, to);
                let e = y[2000..y.len() - 2000].iter().fold(0f64, |m, v| m.max(v.abs()));
                assert!(e < 1e-6, "{from} {to}: 折り返し {e:e}");
            }
            // 20 kHz の音は残る
            if from.min(to) >= 48000 {
                let y = run(&tone(20000.0, from as f64, n), from, to);
                let top = y[2000..y.len() - 2000].iter().fold(0f64, |m, v| m.max(v.abs()));
                assert!((0.495..0.505).contains(&top), "{from} {to}: 20 kHz {top}");
            }
        }
    }
}
