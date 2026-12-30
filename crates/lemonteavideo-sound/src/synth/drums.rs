//! 打楽器の音を計算で作る。できた波形は、サンプラーの音色（`Inst`）にして鳴らす（重ね方・止め方・強さは同じ仕組み）。

use crate::fx::{Biquad, db};
use crate::sampler::{By, Curve, From, Inst, LoopMode, Mod, Sample, To, Zone};
use std::collections::HashMap;
use std::f64::consts::PI;
use std::sync::{Arc, LazyLock, Mutex};

const RATE: f64 = 48000.0;

/// 組ごとの性格
#[derive(Clone, Copy)]
struct Style {
    /// 音の長さの倍率・高さのずらし（半音）・歪み（dB）
    long: f64,
    tune: f64,
    drive: f64,
    /// ゲーム機の音（粗い段と、短いノイズ）
    chip: bool,
}

pub fn kit(id: &str) -> Option<Arc<Inst>> {
    static KITS: LazyLock<Mutex<HashMap<String, Arc<Inst>>>> = LazyLock::new(Default::default);
    let s = match id {
        "drums" => Style { long: 1.0, tune: 0.0, drive: 3.0, chip: false },
        "drums_deep" => Style { long: 2.4, tune: -3.0, drive: 1.0, chip: false },
        "drums_hard" => Style { long: 0.8, tune: 1.0, drive: 14.0, chip: false },
        "drums_chip" => Style { long: 0.7, tune: 0.0, drive: 0.0, chip: true },
        _ => return None,
    };
    Some(KITS.lock().unwrap().entry(id.into()).or_insert_with(|| Arc::new(build(id, s))).clone())
}

fn build(id: &str, s: Style) -> Inst {
    let mut zones = Vec::new();
    for key in 27..=87u8 {
        let Some((x, pan, group)) = hit(key, s) else { continue };
        let x = finish(x, s);
        let mut z = Zone::new(Arc::new(Sample::new("", RATE, vec![x])));
        (z.keys, z.root, z.track, z.looped, z.pan, z.group) = ((key, key), key as f32, 0.0, LoopMode::OneShot, pan, group);
        z.mods = vec![
            Mod { from: From::Vel, curve: Curve::Concave, flip: true, both: false, by: By::ONE, to: To::Attenuation, amount: 72.0 },
            Mod { from: From::Cc(7), curve: Curve::Concave, flip: true, both: false, by: By::ONE, to: To::Attenuation, amount: 96.0 },
            Mod { from: From::Cc(11), curve: Curve::Concave, flip: true, both: false, by: By::ONE, to: To::Attenuation, amount: 96.0 },
            Mod { from: From::Cc(10), curve: Curve::Linear, flip: false, both: true, by: By::ONE, to: To::Pan, amount: 1.0 },
        ];
        zones.push(z);
    }
    Inst::new(id, zones)
}

/// 決まった順に出てくるノイズ（毎回同じ音になる）
struct Noise(u64);
impl Noise {
    fn next(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as f64 / (1u64 << 52) as f64 - 1.0
    }
}

fn wave(secs: f64, mut f: impl FnMut(f64) -> f64) -> Vec<f64> {
    (0..(secs * RATE) as usize).map(|i| f(i as f64 / RATE)).collect()
}

/// `t` 秒で 60 dB 小さくなる
fn fall(t: f64, secs: f64) -> f64 {
    (-6.9 * t / secs).exp()
}

/// 高さが `from` から `to` へ落ちる、丸い音
fn drop(from: f64, to: f64, bend: f64, secs: f64) -> Vec<f64> {
    let mut p = 0.0;
    wave(secs * 1.1, |t| {
        p += (to + (from - to) * (-t / bend).exp()) / RATE;
        (2.0 * PI * p).sin() * fall(t, secs) * (t * 3000.0).min(1.0)
    })
}

/// 帯を絞ったノイズ
fn hiss(seed: u64, lo: f64, hi: f64, secs: f64) -> Vec<f64> {
    let mut n = Noise(seed);
    let (mut a, mut b) = (Biquad::default(), Biquad::default());
    a.high_pass(lo, 0.7, RATE);
    b.low_pass(hi, 0.7, RATE);
    wave(secs * 1.1, |t| b.run(0, a.run(0, n.next())) * fall(t, secs))
}

/// 金物: 半端な割合の四角い波を集めて、低い所を切る
fn metal(base: f64, lo: f64, secs: f64) -> Vec<f64> {
    let hz = [1.0, 1.342, 1.2312, 1.6532, 1.9523, 2.1523].map(|r| r * base);
    let (mut a, mut b) = (Biquad::default(), Biquad::default());
    a.high_pass(lo, 0.8, RATE);
    b.high_pass(lo, 0.8, RATE);
    let mut ph = [0.0f64; 6];
    wave(secs * 1.1, |t| {
        let mut v = 0.0;
        for (p, h) in ph.iter_mut().zip(hz) {
            *p = (*p + h / RATE).fract();
            v += if *p < 0.5 { 1.0 } else { -1.0 };
        }
        b.run(0, a.run(0, v / 6.0)) * fall(t, secs)
    })
}

fn add(mut a: Vec<f64>, b: &[f64], gain: f64, late: f64) -> Vec<f64> {
    let k = (late * RATE) as usize;
    a.resize(a.len().max(b.len() + k), 0.0);
    b.iter().enumerate().for_each(|(i, v)| a[i + k] += v * gain);
    a
}

/// 鍵ごとの音（波形, 左右, 止め合う番号）
fn hit(key: u8, s: Style) -> Option<(Vec<f64>, f32, u32)> {
    let (l, tune) = (s.long, 2f64.powf(s.tune / 12.0));
    let n = 0x51_7cc1_b727u64.wrapping_mul(key as u64 * 2 + 1);
    let tom = |hz: f64| add(drop(hz * 1.7 * tune, hz * tune, 0.04, 0.45 * l), &hiss(n, 200.0, 3000.0, 0.04), 0.25, 0.0);
    let snare = |hz: f64, d: f64| {
        let body = add(drop(hz * 1.8 * tune, hz * tune, 0.015, 0.16 * l), &drop(hz * 2.6 * tune, hz * 1.75 * tune, 0.01, 0.1 * l), 0.6, 0.0);
        add(body, &hiss(n, 1200.0, 11000.0, d * l.sqrt()), 0.75, 0.0)
    };
    let skin = |hz: f64, d: f64, slap: f64| add(drop(hz * 1.3, hz, 0.01, d), &hiss(n, 1000.0, 6000.0, 0.02), slap, 0.0);
    if s.chip {
        return chip(key, n);
    }
    Some(match key {
        35 | 36 => {
            let low = if key == 35 { 43.0 } else { 49.0 } * tune;
            let v = add(drop(low * 5.5, low, 0.028, 0.5 * l), &drop(low * 30.0, low * 8.0, 0.004, 0.02), 0.35, 0.0);
            (add(v, &hiss(n, 2500.0, 12000.0, 0.012), 0.2, 0.0), 0.0, 0)
        }
        37 | 31 => (add(drop(1900.0, 1650.0, 0.002, 0.035), &hiss(n, 2500.0, 9000.0, 0.02), 0.5, 0.0), 0.0, 0),
        38 => (snare(185.0, 0.22), 0.0, 0),
        40 => (snare(220.0, 0.15), 0.0, 0),
        39 => {
            // 手拍子: 3 回の短い音と、広がり
            let a = hiss(n, 800.0, 3500.0, 0.018);
            let v = add(add(add(vec![], &a, 1.0, 0.0), &a, 0.9, 0.011), &a, 0.9, 0.022);
            (add(v, &hiss(n + 2, 700.0, 4500.0, 0.22 * l.sqrt()), 0.8, 0.03), 0.0, 0)
        }
        41 => (tom(75.0), -0.4, 0),
        43 => (tom(92.0), -0.25, 0),
        45 => (tom(112.0), -0.1, 0),
        47 => (tom(134.0), 0.1, 0),
        48 => (tom(160.0), 0.25, 0),
        50 => (tom(190.0), 0.4, 0),
        42 => (metal(330.0, 7000.0, 0.07), 0.2, 1),
        44 => (metal(330.0, 6500.0, 0.05), 0.2, 1),
        46 => (metal(330.0, 6500.0, 0.55 * l), 0.2, 1),
        49 | 57 | 55 | 52 => {
            let (secs, base) = match key { 49 => (2.0, 300.0), 57 => (1.7, 340.0), 55 => (0.8, 420.0), _ => (1.4, 250.0) };
            (add(metal(base, 3500.0, secs * l.sqrt()), &hiss(n, 3000.0, 15000.0, secs * 0.7), 0.6, 0.0), if key == 49 { -0.4 } else { 0.4 }, 0)
        }
        51 | 59 => (add(metal(410.0, 5500.0, 1.1 * l.sqrt()), &drop(3200.0, 3150.0, 0.01, 0.4), 0.12, 0.0), 0.35, 0),
        53 => (add(metal(560.0, 3500.0, 0.9 * l.sqrt()), &drop(2650.0, 2640.0, 0.01, 0.8), 0.4, 0.0), 0.35, 0),
        54 => (add(metal(720.0, 6500.0, 0.16), &metal(720.0, 6500.0, 0.1), 0.7, 0.02), -0.2, 0),
        56 => {
            // カウベル: 2 つの四角い波
            let mut b = Biquad::default();
            b.band_pass(2640.0, 1.0, RATE);
            let (mut p, mut q) = (0.0f64, 0.0f64);
            (wave(0.4, |t| {
                (p, q) = ((p + 540.0 / RATE).fract(), (q + 800.0 / RATE).fract());
                let v = if p < 0.5 { 0.5 } else { -0.5 } + if q < 0.5 { 0.5 } else { -0.5 };
                b.run(0, v) * 1.6 * (0.6 * fall(t, 0.05) + 0.4 * fall(t, 0.35))
            }), 0.15, 0)
        }
        60 => (skin(420.0, 0.16, 0.2), 0.3, 0),
        61 => (skin(300.0, 0.2, 0.2), 0.3, 0),
        62 => (skin(330.0, 0.07, 0.6), -0.3, 0),
        63 => (skin(310.0, 0.24, 0.2), -0.3, 0),
        64 => (skin(210.0, 0.3, 0.2), -0.3, 0),
        65 => (add(skin(420.0, 0.3, 0.2), &metal(500.0, 3000.0, 0.2), 0.2, 0.0), 0.3, 0),
        66 => (add(skin(300.0, 0.35, 0.2), &metal(430.0, 3000.0, 0.2), 0.2, 0.0), 0.3, 0),
        67 => (add(drop(1450.0, 1440.0, 0.01, 0.3), &drop(3900.0, 3890.0, 0.01, 0.15), 0.4, 0.0), -0.3, 0),
        68 => (add(drop(1060.0, 1050.0, 0.01, 0.35), &drop(2850.0, 2840.0, 0.01, 0.15), 0.4, 0.0), -0.3, 0),
        69 | 70 => (hiss(n, 5000.0, 14000.0, if key == 69 { 0.09 } else { 0.06 }), 0.3, 0),
        73 | 74 => (hiss(n, 3000.0, 9000.0, if key == 73 { 0.08 } else { 0.3 }), -0.2, 0),
        75 => (drop(2520.0, 2500.0, 0.001, 0.07), 0.2, 0),
        76 => (drop(1120.0, 1100.0, 0.002, 0.09), 0.2, 0),
        77 => (drop(790.0, 780.0, 0.002, 0.1), -0.2, 0),
        80 => (metal(1500.0, 5000.0, 0.08), 0.2, 2),
        81 => (add(metal(1500.0, 5000.0, 1.2), &drop(4600.0, 4590.0, 0.01, 1.2), 0.4, 0.0), 0.2, 2),
        82 => (hiss(n, 5500.0, 15000.0, 0.1), -0.3, 0),
        _ => return None,
    })
}

/// ゲーム機の打楽器: 段のある三角波と、値をしばらく保つノイズ
fn chip(key: u8, seed: u64) -> Option<(Vec<f64>, f32, u32)> {
    let hold = |every: f64, secs: f64| {
        let mut n = Noise(seed);
        let (mut v, mut left) = (0.0, 0.0);
        wave(secs, move |t| {
            left -= 1.0;
            if left <= 0.0 {
                v = if n.next() > 0.0 { 1.0 } else { -1.0 };
                left += RATE / every;
            }
            // 音量は 16 段
            v * ((1.0 - t / secs) * 15.0).ceil() / 15.0
        })
    };
    let tri = |from: f64, to: f64, secs: f64| {
        let mut p = 0.0f64;
        wave(secs, move |t| {
            p = (p + (to + (from - to) * (-t / (secs * 0.25)).exp()) / RATE).fract();
            let x = 1.0 - (p * 4.0 - 2.0).abs();
            (x * 7.5).round() / 7.5 * (1.0 - t / secs)
        })
    };
    Some(match key {
        35 | 36 => (tri(320.0, 45.0, 0.16), 0.0, 0),
        38 | 40 => (add(hold(if key == 38 { 9000.0 } else { 13000.0 }, 0.14), &tri(300.0, 140.0, 0.08), 0.8, 0.0), 0.0, 0),
        37 | 39 | 75..=77 => (hold(20000.0, 0.05), 0.0, 0),
        42 | 44 | 69 | 70 | 82 => (hold(44000.0, 0.04), 0.0, 1),
        46 | 54 => (hold(44000.0, 0.2), 0.0, 1),
        49 | 57 | 52 | 55 => (hold(24000.0, 0.9), 0.0, 0),
        51 | 53 | 59 | 56 => (hold(32000.0, 0.3), 0.0, 0),
        41 | 43 | 45 | 47 | 48 | 50 | 60..=68 => {
            let hz = 70.0 * 2f64.powf(((key - 41) as f64).min(20.0) / 8.0);
            (tri(hz * 3.0, hz, 0.22), 0.0, 0)
        }
        _ => return None,
    })
}

/// 大きさをそろえて、歪みを足し、終わりを無音につなぐ
fn finish(mut x: Vec<f64>, s: Style) -> Vec<f32> {
    let top = |x: &[f64]| x.iter().fold(1e-9f64, |m, v| m.max(v.abs()));
    if s.drive > 0.0 {
        let k = db(s.drive) / top(&x);
        x.iter_mut().for_each(|v| *v = (*v * k).tanh());
    }
    let k = 0.7 / top(&x);
    let n = x.len();
    let tail = 480.min(n / 4);
    x.iter().enumerate().map(|(i, v)| (v * k * ((n - i) as f64 / tail as f64).min(1.0)) as f32).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kits_cover_the_usual_drums() {
        for id in ["drums", "drums_deep", "drums_hard", "drums_chip"] {
            let k = kit(id).unwrap();
            let has = |n: u8| k.at(n).first().map(|z| &k.zones[*z as usize]);
            for n in [35, 36, 37, 38, 39, 40, 41, 42, 43, 44, 45, 46, 47, 48, 49, 50, 51, 57] {
                let z = has(n).unwrap_or_else(|| panic!("{id} {n}"));
                let d = &z.sample.data[0];
                let top = d.iter().fold(0f32, |m, v| m.max(v.abs()));
                assert!((0.6..0.75).contains(&top) && d.iter().all(|v| v.is_finite()), "{id} {n}: {top}");
                // 後ろに行くほど小さい
                let e = |x: &[f32]| x.iter().map(|v| (v * v) as f64).sum::<f64>();
                assert!(e(&d[..d.len() / 2]) > 4.0 * e(&d[d.len() / 2..]), "{id} {n}");
            }
            assert_eq!(has(42).unwrap().group, has(46).unwrap().group, "ハイハットは止め合う");
        }
        assert!(kit("x").is_none());
    }
}
