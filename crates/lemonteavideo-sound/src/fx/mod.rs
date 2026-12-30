//! 内蔵のエフェクト。種類と値の一覧は `KINDS`（画面・AI は、ここから欄を作る）。

mod dynamics;
mod filter;
mod space;
mod tone;

pub use filter::{Biquad, filters};

use crate::Float;
use lemonteavideo_song::TimeMap;
use std::collections::BTreeMap;

/// 処理するときの、曲の様子
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ctx<'a> {
    pub rate: f64,
    /// 曲の頭からのサンプル
    pub pos: i64,
    pub bpm: f64,
    pub playing: bool,
    pub map: &'a TimeMap,
    /// くり返す範囲（サンプル）
    pub cycle: Option<(i64, i64)>,
}

/// エフェクト（ステレオ）
pub trait Effect<S: Float>: Send {
    fn process(&mut self, io: [&mut [S]; 2], ctx: &Ctx);
    /// 値を変える（`i` は、`Kind::params` の番号。外部のプラグインでは、その値の番号）
    fn set(&mut self, i: u32, v: f64);
    /// 遅れ（サンプル）
    fn latency(&self) -> u32 {
        0
    }
    /// 中に残った音を捨てる
    fn reset(&mut self);
    /// オートメーションで動かしている値の番号（ここにない値は、動かす前に戻す。内蔵のものは、曲の設定から送り直すので要らない）
    fn lanes(&mut self, _ids: &[u32]) {}
    /// 実体の番号（`Parts::tag` と違えば、作り直す）
    fn tag(&self) -> u64 {
        0
    }
    /// 今、どれだけ音を下げているか（dB。コンプレッサーなど）
    fn reduction(&self) -> Option<f64> {
        None
    }
}

/// 値の種類
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Scale {
    Linear,
    /// 整数（半音の数・重ねる数など）
    Whole,
    /// 小さい値ほど細かく動かす（周波数・時間）
    Log,
    /// 選択（値は番号）
    Choice(&'static [&'static str]),
    Switch,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Param {
    pub key: &'static str,
    pub label: &'static str,
    pub lo: f64,
    pub hi: f64,
    pub default: f64,
    pub unit: &'static str,
    pub scale: Scale,
}

impl Param {
    /// 値 → つまみの位置（0〜1）
    pub fn place(&self, v: f64) -> f64 {
        let t = (v - self.lo) / (self.hi - self.lo);
        match self.scale {
            Scale::Log if self.lo > 0.0 => (v / self.lo).ln() / (self.hi / self.lo).ln(),
            Scale::Log => (1.0 + t * 1000.0).ln() / 1001f64.ln(),
            _ => t,
        }
        .clamp(0.0, 1.0)
    }

    /// つまみの位置 → 値
    pub fn value(&self, t: f64) -> f64 {
        let t = t.clamp(0.0, 1.0);
        match self.scale {
            Scale::Log if self.lo > 0.0 => self.lo * (self.hi / self.lo).powf(t),
            Scale::Log => self.lo + (self.hi - self.lo) * ((1001f64.ln() * t).exp() - 1.0) / 1000.0,
            Scale::Whole => (self.lo + (self.hi - self.lo) * t).round(),
            _ => self.lo + (self.hi - self.lo) * t,
        }
    }

    /// オートメーションの、`t` での値。間は、つまみを同じ速さで回したときの値（選択などは、次の点で切り替わる）
    pub fn at(&self, points: &[lemonteavideo_song::Point], t: f64) -> Option<f64> {
        let v = match self.scale {
            Scale::Log => lemonteavideo_song::model::knob_at(points, t, |v| self.place(v), |t| self.value(t)),
            _ => lemonteavideo_song::value_at(points, t),
        };
        v.map(|v| v.clamp(self.lo, self.hi))
    }
}

pub struct Kind {
    pub id: &'static str,
    pub label: &'static str,
    pub hint: &'static str,
    pub params: &'static [Param],
}

const fn p(key: &'static str, label: &'static str, lo: f64, hi: f64, default: f64, unit: &'static str) -> Param {
    Param { key, label, lo, hi, default, unit, scale: Scale::Linear }
}
const fn log(key: &'static str, label: &'static str, lo: f64, hi: f64, default: f64, unit: &'static str) -> Param {
    Param { key, label, lo, hi, default, unit, scale: Scale::Log }
}
const fn pick(key: &'static str, label: &'static str, items: &'static [&'static str], default: f64) -> Param {
    Param { key, label, lo: 0.0, hi: items.len() as f64 - 1.0, default, unit: "", scale: Scale::Choice(items) }
}
const fn sw(key: &'static str, label: &'static str, default: f64) -> Param {
    Param { key, label, lo: 0.0, hi: 1.0, default, unit: "", scale: Scale::Switch }
}

/// 音の長さの選択（ディレイなど。0 番は ms で決める）
pub const NOTES: &[&str] = &[nt!("ミリ秒で決める"), "1/32", "1/16T", "1/16", "1/8T", "1/16.", "1/8", "1/4T", "1/8.", "1/4", "1/4.", "1/2", "1/1"];
/// `NOTES` の長さ（4 分音符 = 1）
pub const NOTE_LEN: [f64; 13] = [0.0, 0.125, 1.0 / 6.0, 0.25, 1.0 / 3.0, 0.375, 0.5, 2.0 / 3.0, 0.75, 1.0, 1.5, 2.0, 4.0];

pub const KINDS: &[Kind] = &[
    Kind {
        id: "eq",
        label: nt!("イコライザー"),
        hint: nt!("高さごとに音量を変えます。いらない低い音を切る、こもりを取る、明るくする、など"),
        params: &[
            log("cut_lo", nt!("ローカット"), 0.0, 1000.0, 0.0, "Hz"),
            log("lo_hz", nt!("低域"), 20.0, 1000.0, 100.0, "Hz"),
            p("lo_db", nt!("低域のゲイン"), -18.0, 18.0, 0.0, "dB"),
            log("b1_hz", nt!("中域 1"), 40.0, 16000.0, 300.0, "Hz"),
            p("b1_db", nt!("中域 1 のゲイン"), -18.0, 18.0, 0.0, "dB"),
            log("b1_q", nt!("中域 1 の Q"), 0.2, 12.0, 1.0, ""),
            log("b2_hz", nt!("中域 2"), 40.0, 16000.0, 1000.0, "Hz"),
            p("b2_db", nt!("中域 2 のゲイン"), -18.0, 18.0, 0.0, "dB"),
            log("b2_q", nt!("中域 2 の Q"), 0.2, 12.0, 1.0, ""),
            log("b3_hz", nt!("中域 3"), 40.0, 16000.0, 3500.0, "Hz"),
            p("b3_db", nt!("中域 3 のゲイン"), -18.0, 18.0, 0.0, "dB"),
            log("b3_q", nt!("中域 3 の Q"), 0.2, 12.0, 1.0, ""),
            log("hi_hz", nt!("高域"), 1000.0, 20000.0, 9000.0, "Hz"),
            p("hi_db", nt!("高域のゲイン"), -18.0, 18.0, 0.0, "dB"),
            log("cut_hi", nt!("ハイカット"), 1000.0, 22000.0, 22000.0, "Hz"),
        ],
    },
    Kind {
        id: "comp",
        label: nt!("コンプレッサー"),
        hint: nt!("大きな音を抑えて、音量の差を小さくします。歌を聞き取りやすく、ドラムを力強く"),
        params: &[
            p("threshold", nt!("スレッショルド"), -60.0, 0.0, -18.0, "dB"),
            log("ratio", nt!("レシオ"), 1.0, 20.0, 3.0, ":1"),
            log("attack", nt!("アタック"), 0.05, 200.0, 10.0, "ms"),
            log("release", nt!("リリース"), 5.0, 2000.0, 120.0, "ms"),
            p("knee", nt!("ニー"), 0.0, 24.0, 6.0, "dB"),
            p("makeup", nt!("メイクアップゲイン"), -12.0, 24.0, 0.0, "dB"),
            log("side_cut", nt!("サイドチェインのローカット"), 0.0, 500.0, 0.0, "Hz"),
            p("mix", nt!("ドライ/ウェット"), 0.0, 100.0, 100.0, "%"),
        ],
    },
    Kind {
        id: "limiter",
        label: nt!("リミッター"),
        hint: nt!("決めた大きさを、1 度も超えないようにします。マスターの最後に"),
        params: &[p("gain", nt!("入力ゲイン"), 0.0, 24.0, 0.0, "dB"), p("ceiling", nt!("シーリング"), -20.0, 0.0, -1.0, "dBTP"), log("release", nt!("リリース"), 5.0, 1000.0, 80.0, "ms")],
    },
    Kind {
        id: "gate",
        label: nt!("ノイズゲート"),
        hint: nt!("小さな音 (ノイズ・息・もれた音) を消します"),
        params: &[
            p("threshold", nt!("スレッショルド"), -80.0, 0.0, -45.0, "dB"),
            p("range", nt!("レンジ"), -90.0, 0.0, -40.0, "dB"),
            log("attack", nt!("アタック"), 0.05, 100.0, 1.0, "ms"),
            log("hold", nt!("ホールド"), 1.0, 1000.0, 60.0, "ms"),
            log("release", nt!("リリース"), 5.0, 2000.0, 150.0, "ms"),
        ],
    },
    Kind {
        id: "deesser",
        label: nt!("ディエッサー"),
        hint: nt!("歌の「サ行」の刺さる音だけを抑えます"),
        params: &[log("hz", nt!("周波数"), 2000.0, 14000.0, 6500.0, "Hz"), p("threshold", nt!("スレッショルド"), -60.0, 0.0, -30.0, "dB"), p("amount", nt!("最大リダクション"), 0.0, 24.0, 9.0, "dB")],
    },
    Kind {
        id: "drive",
        label: nt!("ディストーション"),
        hint: nt!("温かみを足したり、はっきり歪ませたりします"),
        params: &[
            pick("shape", nt!("種類"), &[nt!("テープ"), nt!("真空管"), nt!("ハードクリップ")], 0.0),
            p("drive", nt!("ドライブ"), 0.0, 48.0, 8.0, "dB"),
            log("tone", nt!("トーン"), 500.0, 20000.0, 14000.0, "Hz"),
            p("level", nt!("音量"), -36.0, 12.0, 0.0, "dB"),
            p("mix", nt!("ドライ/ウェット"), 0.0, 100.0, 100.0, "%"),
        ],
    },
    Kind {
        id: "delay",
        label: nt!("ディレイ"),
        hint: nt!("やまびこのように、音をくり返します"),
        params: &[
            pick("note", nt!("ディレイタイム"), NOTES, 6.0),
            log("ms", nt!("ディレイタイム (ミリ秒)"), 1.0, 2000.0, 350.0, "ms"),
            p("feedback", nt!("フィードバック"), 0.0, 95.0, 35.0, "%"),
            log("cut_lo", nt!("ローカット"), 20.0, 2000.0, 150.0, "Hz"),
            log("cut_hi", nt!("ハイカット"), 500.0, 20000.0, 6000.0, "Hz"),
            sw("pingpong", nt!("ピンポン"), 1.0),
            p("mix", nt!("ドライ/ウェット"), 0.0, 100.0, 25.0, "%"),
        ],
    },
    Kind {
        id: "reverb",
        label: nt!("リバーブ"),
        hint: nt!("部屋やホールの響きを付けます"),
        params: &[
            log("time", nt!("リバーブタイム"), 0.1, 20.0, 1.8, "s"),
            p("size", nt!("ルームサイズ"), 0.0, 100.0, 60.0, "%"),
            p("predelay", nt!("プリディレイ"), 0.0, 200.0, 15.0, "ms"),
            log("damp", nt!("ハイダンプ"), 500.0, 20000.0, 6000.0, "Hz"),
            log("cut_lo", nt!("ローカット"), 20.0, 1000.0, 180.0, "Hz"),
            p("width", nt!("広がり"), 0.0, 100.0, 100.0, "%"),
            p("mix", nt!("ドライ/ウェット"), 0.0, 100.0, 25.0, "%"),
        ],
    },
    Kind {
        id: "chorus",
        label: nt!("コーラス"),
        hint: nt!("少しずれた音を重ねて、広がりと厚みを出します"),
        params: &[log("hz", nt!("レート"), 0.02, 10.0, 0.6, "Hz"), p("depth", nt!("デプス"), 0.0, 100.0, 35.0, "%"), p("ms", nt!("ディレイタイム"), 1.0, 30.0, 12.0, "ms"), p("feedback", nt!("フィードバック"), -90.0, 90.0, 0.0, "%"), p("mix", nt!("ドライ/ウェット"), 0.0, 100.0, 40.0, "%")],
    },
    Kind {
        id: "width",
        label: nt!("ステレオイメージャー"),
        hint: nt!("左右の広がりを変えます。低い音だけ真ん中にまとめることもできます"),
        params: &[p("width", nt!("広がり"), 0.0, 200.0, 100.0, "%"), log("mono_lo", nt!("低域のモノラル化"), 0.0, 500.0, 0.0, "Hz")],
    },
];

pub fn kind(id: &str) -> Option<&'static Kind> {
    KINDS.iter().find(|k| k.id == id)
}

impl Kind {
    pub fn index(&self, key: &str) -> Option<u32> {
        self.params.iter().position(|p| p.key == key).map(|i| i as u32)
    }
}

/// 内蔵のエフェクトを作る（書いていない値は、はじめの値）
pub fn create<S: Float>(id: &str, values: &BTreeMap<String, f64>, rate: f64) -> Option<Box<dyn Effect<S>>> {
    let k = kind(id)?;
    let mut e: Box<dyn Effect<S>> = match id {
        "eq" => Box::new(filter::Eq::new(rate)),
        "comp" => Box::new(dynamics::Comp::new(rate)),
        "limiter" => Box::new(dynamics::Limiter::new(rate)),
        "gate" => Box::new(dynamics::Gate::new(rate)),
        "deesser" => Box::new(dynamics::DeEsser::new(rate)),
        "drive" => Box::new(tone::Drive::new(rate)),
        "delay" => Box::new(space::Delay::new(rate)),
        "reverb" => Box::new(space::Reverb::new(rate)),
        "chorus" => Box::new(space::Chorus::new(rate)),
        "width" => Box::new(tone::Width::new(rate)),
        _ => return None,
    };
    for (i, p) in k.params.iter().enumerate() {
        e.set(i as u32, values.get(p.key).copied().unwrap_or(p.default).clamp(p.lo, p.hi));
    }
    e.reset();
    Some(e)
}

/// 64 ビットで掛けて、もとの型に戻す
#[inline]
pub(crate) fn mul<S: Float>(v: &mut S, g: f64) {
    *v = S::from_f64(v.to_f64() * g);
}

pub(crate) fn db(v: f64) -> f64 {
    10f64.powf(v / 20.0)
}

/// 大きさ → dB（無音は -200）
pub(crate) fn to_db(v: f64) -> f64 {
    if v > 1e-10 { 20.0 * v.log10() } else { -200.0 }
}

/// 値をなめらかに追いかける
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Smooth {
    pub now: f64,
    pub to: f64,
}

impl Smooth {
    /// 1 サンプル進める（`k` は、近づく割合）
    pub fn next(&mut self, k: f64) -> f64 {
        self.now += (self.to - self.now) * k;
        self.now
    }

    pub fn jump(&mut self) {
        self.now = self.to;
    }
}

/// 時間（ms）で 63% 近づく割合
pub(crate) fn pole(ms: f64, rate: f64) -> f64 {
    1.0 - (-1000.0 / (ms.max(0.001) * rate)).exp()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::PI;

    pub(super) const RATE: f64 = 48000.0;
    static MAP: std::sync::LazyLock<TimeMap> = std::sync::LazyLock::new(TimeMap::default);
    pub(super) fn ctx() -> Ctx<'static> {
        Ctx { rate: RATE, pos: 0, bpm: 120.0, playing: true, map: &MAP, cycle: None }
    }

    pub(super) fn make(id: &str, v: &[(&str, f64)]) -> Box<dyn Effect<f64>> {
        create(id, &v.iter().map(|(k, v)| (k.to_string(), *v)).collect(), RATE).unwrap()
    }

    pub(super) fn run(e: &mut dyn Effect<f64>, x: &[f64]) -> [Vec<f64>; 2] {
        let (mut l, mut r) = (x.to_vec(), x.to_vec());
        for (a, b) in l.chunks_mut(512).zip(r.chunks_mut(512)) {
            e.process([a, b], &ctx());
        }
        [l, r]
    }

    pub(super) fn sine(hz: f64, amp: f64, secs: f64) -> Vec<f64> {
        (0..(secs * RATE) as usize).map(|i| (2.0 * PI * hz * i as f64 / RATE).sin() * amp).collect()
    }

    pub(super) fn rms(x: &[f64]) -> f64 {
        (x.iter().map(|v| v * v).sum::<f64>() / x.len() as f64).sqrt()
    }

    /// 32 ビットでも 64 ビットでも、同じ音になる（違いは 32 ビットの丸めだけ）
    #[test]
    fn both_sizes_sound_the_same() {
        let x: Vec<f64> = sine(330.0, 0.4, 0.4).iter().zip(sine(2500.0, 0.2, 0.4)).map(|(a, b)| a + b).collect();
        for k in KINDS {
            // 値は、はじめから少し動かす（イコライザーなどが、何もしないことがないように）
            let v: BTreeMap<String, f64> = k.params.iter().map(|p| (p.key.to_string(), if p.scale == Scale::Linear { p.default + (p.hi - p.default) * 0.3 } else { p.default })).collect();
            // 左右で違う音
            fn both<S: Float>(e: &mut dyn Effect<S>, x: &[f64]) -> [Vec<f64>; 2] {
                let (mut l, mut r): (Vec<S>, Vec<S>) = (x.iter().map(|v| S::from_f64(*v)).collect(), x.iter().map(|v| S::from_f64(v * v)).collect());
                for (a, b) in l.chunks_mut(512).zip(r.chunks_mut(512)) {
                    e.process([a, b], &ctx());
                }
                [l, r].map(|v| v.into_iter().map(|v| v.to_f64()).collect())
            }
            let (y, z) = (both(&mut *create::<f64>(k.id, &v, RATE).unwrap(), &x), both(&mut *create::<f32>(k.id, &v, RATE).unwrap(), &x));
            let far = y.iter().flatten().zip(z.iter().flatten()).fold(0f64, |m, (a, b)| m.max((a - b).abs()));
            assert!(far < 2e-5, "{}: {far:e}", k.id);
            assert!(y[0].iter().zip(&x).any(|(a, b)| (a - b).abs() > 1e-3), "{}: 何も変わっていない", k.id);
        }
    }

    /// 正弦波を通したときの、音量の変わり方（dB）
    fn gain(e: &mut dyn Effect<f64>, hz: f64) -> f64 {
        let x = sine(hz, 0.1, 0.5);
        let y = run(e, &x);
        to_db(rms(&y[0][12000..]) / rms(&x[12000..]))
    }

    #[test]
    fn the_list_and_the_effects_agree() {
        for k in KINDS {
            let mut e = create(k.id, &BTreeMap::new(), RATE).unwrap();
            for (i, p) in k.params.iter().enumerate() {
                assert!(p.lo <= p.default && p.default <= p.hi, "{} {}", k.id, p.key);
                // どの値の端でも、壊れない
                for v in [p.lo, p.hi, p.default] {
                    e.set(i as u32, v);
                    let y = run(e.as_mut(), &sine(700.0, 0.5, 0.05));
                    assert!(y.iter().flatten().all(|v| v.is_finite() && v.abs() < 60.0), "{} {}={v}", k.id, p.key);
                }
            }
            // 無音は無音のまま（鳴らしたあとの響きは除く）
            e.reset();
            assert!(run(e.as_mut(), &[0.0; 4000]).iter().flatten().all(|v| v.abs() < 1e-12), "{}", k.id);
        }
    }

    #[test]
    fn the_equalizer_moves_only_its_band() {
        let mut flat = make("eq", &[]);
        for hz in [50.0, 1000.0, 15000.0] {
            assert!(gain(flat.as_mut(), hz).abs() < 0.01);
        }
        let mut e = make("eq", &[("b2_hz", 1000.0), ("b2_db", 9.0), ("b2_q", 2.0), ("cut_lo", 100.0), ("hi_db", -6.0)]);
        assert!((gain(e.as_mut(), 1000.0) - 9.0).abs() < 0.2 && gain(e.as_mut(), 200.0).abs() < 1.0);
        assert!(gain(e.as_mut(), 30.0) < -15.0 && (gain(e.as_mut(), 19000.0) + 6.0).abs() < 1.0);
    }

    #[test]
    fn dynamics_follow_their_settings() {
        // -8 dB の音を、-20 dB・4:1 で: 12 dB 超えた分が 3 dB に
        let x = sine(1000.0, db(-8.0), 1.0);
        let mut c = make("comp", &[("threshold", -20.0), ("ratio", 4.0), ("knee", 0.0), ("attack", 1.0), ("release", 200.0)]);
        let y = run(c.as_mut(), &x);
        let g = to_db(rms(&y[0][24000..]) / rms(&x[24000..]));
        assert!((g + 9.0).abs() < 1.2, "{g}");
        assert!(c.reduction().unwrap() < -7.0);
        // リミッター: 上限を超えない（遅れた分だけずれて、小さい所はそのまま）
        let mut l = make("limiter", &[("gain", 12.0), ("ceiling", -1.0)]);
        let mut x = sine(997.0, 0.1, 0.5);
        x.extend(sine(997.0, 0.9, 0.5));
        let y = run(l.as_mut(), &x);
        let top = y.iter().flatten().fold(0.0f64, |a, b| a.max(b.abs()));
        assert!(top <= db(-1.0) + 1e-6 && top > db(-1.6), "{top}");
        let d = l.latency() as usize;
        assert!((0..20000).all(|i| (y[0][i + d] - x[i] * db(12.0)).abs() < 1e-6));
        // ゲート
        let mut g = make("gate", &[("threshold", -40.0), ("range", -60.0), ("release", 40.0)]);
        assert!(gain(g.as_mut(), 500.0).abs() < 0.1);
        let quiet = sine(500.0, 0.001, 1.0);
        let y = run(g.as_mut(), &quiet);
        assert!(to_db(rms(&y[0][40000..]) / rms(&quiet[40000..])) < -55.0);
        // ディエッサー: 刺さる高さだけ
        let mut s = make("deesser", &[("threshold", -40.0), ("amount", 12.0)]);
        assert!(gain(s.as_mut(), 7000.0) < -8.0 && gain(s.as_mut(), 500.0).abs() < 0.5);
    }

    #[test]
    fn echoes_and_rooms() {
        let mut x = vec![0.0; 96000];
        x[0] = 1.0;
        // 120 bpm の 8 分音符 = 0.25 秒ごと。左右交互
        let mut d = make("delay", &[("note", 6.0), ("feedback", 50.0), ("cut_lo", 20.0), ("cut_hi", 20000.0), ("mix", 50.0)]);
        let y = run(d.as_mut(), &x);
        let near = |v: &[f64], at: usize| v[at - 40..at + 40].iter().fold(0.0f64, |a, b| a.max(b.abs()));
        assert!(near(&y[0], 12000) > 0.2 && near(&y[1], 12000) < 1e-6 && near(&y[1], 24000) > 0.1, "{} {}", near(&y[0], 12000), near(&y[1], 24000));
        // 響きは、決めた時間で 60 dB 下がる
        let mut r = make("reverb", &[("time", 1.0), ("mix", 100.0), ("predelay", 0.0), ("damp", 20000.0), ("cut_lo", 20.0)]);
        let y = run(r.as_mut(), &x);
        let (a, b) = (rms(&y[0][4800..9600]), rms(&y[0][28800..33600]));
        let fall = to_db(b / a);
        assert!((-40.0..-22.0).contains(&fall), "0.5 秒で {fall} dB");
        let same: f64 = y[0].iter().zip(&y[1]).map(|(a, b)| a * b).sum::<f64>() / (rms(&y[0]) * rms(&y[1]) * 96000.0);
        assert!(same.abs() < 0.3, "左右は違う音 {same}");
        // 広がり: 0 でモノラル
        let mut w = make("width", &[("width", 0.0)]);
        let (mut l, mut r) = (vec![1.0; 9600], vec![0.0; 9600]);
        w.process([&mut l, &mut r], &ctx());
        assert!((l[9000] - 0.5).abs() < 1e-6 && (r[9000] - 0.5).abs() < 1e-6);
    }
}
