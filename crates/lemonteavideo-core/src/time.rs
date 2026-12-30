//! 有理数による正確な時間表現。
//!
//! プロジェクトファイルに浮動小数点の秒を保存すると、長期的にフレームのずれが生じる。
//! そのため時間は常に `num/den` 秒の有理数で保持し、JSON には `"1001/30000"` のような
//! 文字列で保存する（人間にも AI にも読みやすく、精度が落ちない）。

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::cmp::Ordering;
use std::fmt;
use std::ops::{Add, Div, Mul, Neg, Sub};
use std::str::FromStr;

/// `num / den` を表す既約分数。`den` は常に正。
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Rational {
    num: i64,
    den: i64,
}

/// 0 (`0/1`)。derive だと分母が 0 になり、計算したときに落ちる
impl Default for Rational {
    fn default() -> Self {
        Rational::ZERO
    }
}

fn gcd(mut a: i128, mut b: i128) -> i128 {
    a = a.abs();
    b = b.abs();
    while b != 0 {
        let t = a % b;
        a = b;
        b = t;
    }
    a
}

/// 四捨五入の割り算 (`k` は正)
fn div_round(n: i128, k: i128) -> i128 {
    let (q, r) = (n / k, n % k);
    if r.abs() >= k - r.abs() { q + n.signum() } else { q }
}

impl Rational {
    pub const ZERO: Rational = Rational { num: 0, den: 1 };
    pub const ONE: Rational = Rational { num: 1, den: 1 };

    /// 既約化して生成する。`den == 0` の場合はパニックする。
    pub fn new(num: i64, den: i64) -> Self {
        Self::from_i128(num as i128, den as i128)
    }

    fn from_i128(num: i128, den: i128) -> Self {
        assert!(den != 0, "Rational の分母が 0");
        let g = gcd(num, den).max(1);
        let (mut n, mut d) = (num / g, den / g);
        if d < 0 {
            n = -n;
            d = -d;
        }
        // i64 に収まらない (手書き・AI の極端な値など): 落とさずに、分母を小さくして一番近い値にする。大きさも収まらなければ端の値
        const MAX: i128 = i64::MAX as i128;
        while d > MAX || (n.abs() > MAX && d > 1) {
            let k = ((d / MAX).max(n.abs() / MAX) + 1).min(d);
            n = div_round(n, k);
            d = (d / k).max(1);
        }
        let n = n.clamp(-MAX, MAX);
        if d == 1 || gcd(n, d) == 1 { Rational { num: n as i64, den: d as i64 } } else { Self::from_i128(n, d) }
    }

    /// 既約・分母が正の値から作る（定数用。既約でなくても動くが比べるときに違う値になるので、既約で渡す）
    pub const fn new_const(num: i64, den: i64) -> Self {
        Rational { num, den }
    }

    pub fn integer(n: i64) -> Self {
        Rational { num: n, den: 1 }
    }

    pub fn num(&self) -> i64 {
        self.num
    }

    pub fn den(&self) -> i64 {
        self.den
    }

    pub fn as_f64(&self) -> f64 {
        self.num as f64 / self.den as f64
    }

    /// 秒(f64)から、指定した分母で丸めて生成する（例: 分母 48000 でサンプル精度）。
    pub fn from_seconds_f64(secs: f64, den: i64) -> Self {
        Rational::new((secs * den as f64).round() as i64, den)
    }

    /// 秒(f64) → 時間。フレームの区切りから 1 µs 以内なら区切りそのもの、そうでなければ µs に丸める。
    /// k/fps を f64 や µs にすると約 3 回に 1 回わずかに手前になり、そのまま切り捨てると 1 フレーム前になる
    pub fn from_seconds_on_grid(secs: f64, fps: Rational) -> Self {
        if fps > Rational::ZERO && secs.is_finite() {
            let g = Rational::from_frames((secs * fps.as_f64()).round() as i64, fps);
            if (g.as_f64() - secs).abs() <= 1e-6 {
                return g;
            }
        }
        Rational::from_seconds_f64(secs, 1_000_000)
    }

    /// フレーム番号 → 時間。`fps` はフレームレート（例: 60/1, 30000/1001）。
    pub fn from_frames(frames: i64, fps: Rational) -> Self {
        Rational::from_i128(frames as i128 * fps.den as i128, fps.num as i128)
    }

    /// 時間 → フレーム番号（切り捨て）。
    pub fn to_frames_floor(&self, fps: Rational) -> i64 {
        let n = self.num as i128 * fps.num as i128;
        let d = self.den as i128 * fps.den as i128;
        n.div_euclid(d) as i64
    }

    /// 時間 → フレーム番号（四捨五入）。
    pub fn to_frames_round(&self, fps: Rational) -> i64 {
        let n = self.num as i128 * fps.num as i128 * 2 + self.den as i128 * fps.den as i128;
        let d = self.den as i128 * fps.den as i128 * 2;
        n.div_euclid(d) as i64
    }

    /// 指定フレームレートのフレーム境界に切り捨てる。
    pub fn snap_to_frame(&self, fps: Rational) -> Self {
        Rational::from_frames(self.to_frames_floor(fps), fps)
    }

    pub fn is_negative(&self) -> bool {
        self.num < 0
    }

    pub fn max(self, other: Self) -> Self {
        if self >= other { self } else { other }
    }

    pub fn min(self, other: Self) -> Self {
        if self <= other { self } else { other }
    }
}

impl Add for Rational {
    type Output = Rational;
    fn add(self, o: Rational) -> Rational {
        Rational::from_i128(
            self.num as i128 * o.den as i128 + o.num as i128 * self.den as i128,
            self.den as i128 * o.den as i128,
        )
    }
}

impl Sub for Rational {
    type Output = Rational;
    fn sub(self, o: Rational) -> Rational {
        self + (-o)
    }
}

impl Mul for Rational {
    type Output = Rational;
    fn mul(self, o: Rational) -> Rational {
        Rational::from_i128(self.num as i128 * o.num as i128, self.den as i128 * o.den as i128)
    }
}

/// 割る数が 0 ならパニックする
impl Div for Rational {
    type Output = Rational;
    fn div(self, o: Rational) -> Rational {
        Rational::from_i128(self.num as i128 * o.den as i128, self.den as i128 * o.num as i128)
    }
}

impl Neg for Rational {
    type Output = Rational;
    fn neg(self) -> Rational {
        Rational { num: self.num.checked_neg().unwrap_or(i64::MAX), den: self.den }
    }
}

impl Ord for Rational {
    fn cmp(&self, o: &Self) -> Ordering {
        (self.num as i128 * o.den as i128).cmp(&(o.num as i128 * self.den as i128))
    }
}

impl PartialOrd for Rational {
    fn partial_cmp(&self, o: &Self) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}

impl fmt::Display for Rational {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.den == 1 {
            write!(f, "{}", self.num)
        } else {
            write!(f, "{}/{}", self.num, self.den)
        }
    }
}

impl fmt::Debug for Rational {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self)
    }
}

#[derive(Debug, thiserror::Error)]
#[error("{}", tf!("時間の形式が不正です: {0:?} (例: \"0\", \"30000/1001\")", _0))]
pub struct ParseRationalError(String);

impl FromStr for Rational {
    type Err = ParseRationalError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let err = || ParseRationalError(s.to_string());
        let s = s.trim();
        match s.split_once('/') {
            Some((n, d)) => {
                let n: i64 = n.trim().parse().map_err(|_| err())?;
                let d: i64 = d.trim().parse().map_err(|_| err())?;
                if d == 0 {
                    return Err(err());
                }
                Ok(Rational::new(n, d))
            }
            None if s.contains(':') => {
                // h:mm:ss(.fff) / mm:ss(.fff)。頭の - は全体に掛かる (`format_hms_millis` の書き方)
                let (neg, body) = match s.strip_prefix('-') {
                    Some(b) => (true, b),
                    None => (false, s),
                };
                let mut total = Rational::ZERO;
                for part in body.split(':') {
                    let part = part.trim();
                    if part.starts_with('-') {
                        return Err(err());
                    }
                    total = total * Rational::integer(60) + parse_decimal(part).ok_or_else(err)?;
                }
                Ok(if neg { -total } else { total })
            }
            None => parse_decimal(s).ok_or_else(err),
        }
    }
}

/// "12" / "-1.5" / "0.0166" を有理数に（小数点以下 9 桁までは誤差なし。それより細かい桁は 9 桁に丸める）
fn parse_decimal(s: &str) -> Option<Rational> {
    let (neg, body) = match s.strip_prefix('-') {
        Some(b) => (true, b),
        None => (false, s),
    };
    let (ip, fp) = body.split_once('.').unwrap_or((body, ""));
    if (ip.is_empty() && fp.is_empty()) || !ip.chars().chain(fp.chars()).all(|c| c.is_ascii_digit()) {
        return None;
    }
    let (fp, up) = if fp.len() > 9 { (&fp[..9], fp.as_bytes()[9] >= b'5') } else { (fp, false) };
    let den = 10i64.pow(fp.len() as u32);
    let ipv: i64 = if ip.is_empty() { 0 } else { ip.parse().ok()? };
    let fpv: i64 = if fp.is_empty() { 0 } else { fp.parse().ok()? };
    let n = ipv.checked_mul(den)?.checked_add(fpv + i64::from(up))?;
    Some(Rational::new(if neg { -n } else { n }, den))
}

impl Serialize for Rational {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for Rational {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        // 文字列 "a/b" のほか、整数・小数（"12.5" / 12.5）・"h:mm:ss.fff" も受け付ける
        // （手書き・AI 生成の JSON への寛容さ）。保存は常に "a/b"。
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Repr {
            S(String),
            I(i64),
            F(f64),
        }
        match Repr::deserialize(d)? {
            Repr::S(s) => s.parse().map_err(serde::de::Error::custom),
            Repr::I(i) => Ok(Rational::integer(i)),
            // f64 の最短表記（"12.5" など）を小数として読む
            Repr::F(x) => format!("{x}").parse().map_err(serde::de::Error::custom),
        }
    }
}

/// NTSC 由来のフレームレート（整数の n に対する n/1.001 = n*1000/1001）の n
pub const NTSC_BASES: [i64; 5] = [24, 30, 48, 60, 120];

/// フレームレートが n/1.001 (n*1000/1001) なら n
pub fn ntsc_base(fps: Rational) -> Option<i64> {
    (fps.den() == 1001 && fps.num() % 1000 == 0).then(|| fps.num() / 1000)
}

/// NTSC のフレームレートに近い値 (29.97・2997/100・29.970 など) なら、正しい分数 (30000/1001 など)。
/// 差が 0.006 fps 以内のものだけ (29.97 と 30000/1001 の差は 0.00003、23.98 と 24000/1001 は 0.0036)。すでに正しい分数・整数なら None
pub fn near_ntsc(fps: Rational) -> Option<Rational> {
    if fps.den() == 1 || ntsc_base(fps).is_some() {
        return None;
    }
    let v = fps.as_f64();
    NTSC_BASES.iter().map(|&n| Rational::new(n * 1000, 1001)).find(|r| (r.as_f64() - v).abs() < 0.006)
}

/// ドロップフレームのタイムコードが定義されているフレームレート (30/1.001 と 60/1.001 だけ)
pub fn drop_frame_rate(fps: Rational) -> bool {
    matches!(ntsc_base(fps), Some(30 | 60))
}

/// タイムコードで数える 1 秒のフレーム数 (29.97 は 30)
pub fn nominal_fps(fps: Rational) -> i64 {
    (fps.as_f64().round() as i64).max(1)
}

/// 何フレーム目かを `HH:MM:SS:FF` (ドロップフレームなら `HH:MM:SS;FF`) に。
/// 100 fps を超えるとフレームの番号は 3 桁 (120 fps なら 000〜119)。どのフレームでも同じ桁数にして、再生中に表示の幅が変わらないように
/// ドロップフレームは 10 の倍数でない分の頭で、30/1.001 は 2 つ、60/1.001 は 4 つの番号を飛ばす
/// (実際のフレームは飛ばさず、時計の時刻とずれないように番号だけを飛ばす)。`drop` は `drop_frame_rate` のときだけ効く
pub fn timecode(frames: i64, fps: Rational, drop: bool) -> String {
    let n = nominal_fps(fps);
    let frames = frames.max(0);
    let drop = drop && drop_frame_rate(fps);
    let label = if drop {
        let d = n / 15; // 30 → 2、60 → 4
        let per10 = n * 600 - d * 9;
        let per1 = n * 60 - d;
        let (tens, rem) = (frames / per10, frames % per10);
        let skipped = d * 9 * tens + if rem >= d { d * ((rem - d) / per1) } else { 0 };
        frames + skipped
    } else {
        frames
    };
    let s = label / n;
    let digits = (n - 1).max(1).ilog10().max(1) as usize + 1;
    format!("{:02}:{:02}:{:02}{}{:0digits$}", s / 3600, s / 60 % 60, s % 60, if drop { ';' } else { ':' }, label % n)
}

/// タイムコードの各部分 (時・分・秒・フレーム) から何フレーム目か。`timecode` の逆。
/// ドロップフレームで飛ばした番号 (00:01:00;00 など) は次のフレームとして読む
pub fn timecode_frames(h: i64, m: i64, s: i64, f: i64, fps: Rational, drop: bool) -> i64 {
    let n = nominal_fps(fps);
    let mut frames = (h * 3600 + m * 60 + s) * n + f;
    if drop && drop_frame_rate(fps) {
        let d = n / 15;
        let mins = h * 60 + m;
        frames -= d * (mins - mins / 10);
        if m % 10 != 0 && s == 0 && f < d {
            frames += d - f;
        }
    }
    frames.max(0)
}

/// 秒を `HH:MM:SS.mmm` 形式で表示する。
pub fn format_hms_millis(t: Rational) -> String {
    let neg = t.is_negative();
    let ms_total = (t.as_f64().abs() * 1000.0).round() as i64;
    let (h, m, s, ms) = (
        ms_total / 3_600_000,
        ms_total / 60_000 % 60,
        ms_total / 1000 % 60,
        ms_total % 1000,
    );
    format!("{}{:02}:{:02}:{:02}.{:03}", if neg { "-" } else { "" }, h, m, s, ms)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seconds_on_grid_never_lands_one_frame_early() {
        for fps in [Rational::new(24000, 1001), Rational::integer(24), Rational::integer(25), Rational::new(30000, 1001), Rational::integer(30), Rational::new(60000, 1001), Rational::integer(60), Rational::integer(120)] {
            for k in (0..20_000).chain(5_000_000..5_000_300) {
                let t = Rational::from_frames(k, fps);
                assert_eq!(Rational::from_seconds_on_grid(t.as_f64(), fps), t);
            }
        }
        // 区切りの間の時刻はそのまま (切り捨てると、そのフレームの頭)
        let t = Rational::from_seconds_on_grid(0.05, Rational::integer(30));
        assert_eq!((t, t.to_frames_floor(Rational::integer(30))), (Rational::new(1, 20), 1));
    }

    #[test]
    fn lenient_parsing() {
        let p = |s: &str| s.parse::<Rational>().unwrap();
        assert_eq!(p("12.5"), Rational::new(25, 2));
        assert_eq!(p("-0.25"), Rational::new(-1, 4));
        assert_eq!(p("1:02:03.5"), Rational::new(7447, 2));
        assert_eq!(p("2:30"), Rational::integer(150));
        assert_eq!(p("601/60"), Rational::new(601, 60));
        assert!("abc".parse::<Rational>().is_err());
        assert!("1.2.3".parse::<Rational>().is_err());
        let r: Rational = serde_json::from_str("12.25").unwrap();
        assert_eq!(r, Rational::new(49, 4));
        let r: Rational = serde_json::from_str("\"0:10\"").unwrap();
        assert_eq!(r, Rational::integer(10));
        // 保存形式は変わらない
        assert_eq!(serde_json::to_string(&Rational::new(25, 2)).unwrap(), "\"25/2\"");
    }

    #[test]
    fn reduce_and_sign() {
        assert_eq!(Rational::new(2, 4), Rational::new(1, 2));
        assert_eq!(Rational::new(1, -2), Rational::new(-1, 2));
        assert_eq!(Rational::new(1, -2).den(), 2);
    }

    #[test]
    fn arithmetic_and_order() {
        let a = Rational::new(1, 3);
        let b = Rational::new(1, 6);
        assert_eq!(a + b, Rational::new(1, 2));
        assert_eq!(a - b, Rational::new(1, 6));
        assert!(a > b);
    }

    #[test]
    fn frames_ntsc() {
        let fps = Rational::new(30000, 1001);
        let t = Rational::from_frames(30, fps);
        assert_eq!(t, Rational::new(1001, 1000));
        assert_eq!(t.to_frames_floor(fps), 30);
        // 1 フレームの途中は切り捨て
        assert_eq!((t + Rational::new(1, 100)).to_frames_floor(fps), 30);
    }

    #[test]
    fn serde_roundtrip() {
        let t = Rational::new(1001, 30000);
        let s = serde_json::to_string(&t).unwrap();
        assert_eq!(s, "\"1001/30000\"");
        let back: Rational = serde_json::from_str(&s).unwrap();
        assert_eq!(back, t);
        let int: Rational = serde_json::from_str("5").unwrap();
        assert_eq!(int, Rational::integer(5));
    }

    #[test]
    fn ntsc_rates() {
        assert_eq!(ntsc_base(Rational::new(30000, 1001)), Some(30));
        assert_eq!(ntsc_base(Rational::integer(30)), None);
        assert_eq!(near_ntsc(Rational::new(2997, 100)), Some(Rational::new(30000, 1001)));
        assert_eq!(near_ntsc(Rational::new(23976, 1000)), Some(Rational::new(24000, 1001)));
        assert_eq!(near_ntsc(Rational::new(2398, 100)), Some(Rational::new(24000, 1001)));
        assert_eq!(near_ntsc(Rational::new(5994, 100)), Some(Rational::new(60000, 1001)));
        assert_eq!(near_ntsc(Rational::new(47952, 1000)), Some(Rational::new(48000, 1001)));
        assert_eq!(near_ntsc(Rational::new(11988, 100)), Some(Rational::new(120000, 1001)));
        assert_eq!(near_ntsc(Rational::new(30000, 1001)), None);
        assert_eq!(near_ntsc(Rational::integer(30)), None);
        assert_eq!(near_ntsc(Rational::new(299, 10)), None);
        assert!(drop_frame_rate(Rational::new(30000, 1001)) && drop_frame_rate(Rational::new(60000, 1001)));
        assert!(!drop_frame_rate(Rational::new(24000, 1001)) && !drop_frame_rate(Rational::integer(30)));
    }

    #[test]
    fn drop_frame_timecode() {
        let df = Rational::new(30000, 1001);
        assert_eq!(timecode(0, df, true), "00:00:00;00");
        assert_eq!(timecode(1799, df, true), "00:00:59;29");
        // 1 分の頭は 00 と 01 を飛ばす
        assert_eq!(timecode(1800, df, true), "00:01:00;02");
        // 10 分の頭は飛ばさない
        assert_eq!(timecode(17982, df, true), "00:10:00;00");
        // 1 時間 (実時間の 1 時間 = 107892 フレーム) で 01:00:00;00
        assert_eq!(timecode(107892, df, true), "01:00:00;00");
        assert_eq!(timecode(1800, df, false), "00:01:00:00");
        let df60 = Rational::new(60000, 1001);
        assert_eq!(timecode(3600, df60, true), "00:01:00;04");
        assert_eq!(timecode(215784, df60, true), "01:00:00;00");
        // 定義されていないレートでは drop を無視する
        assert_eq!(timecode(1800, Rational::new(24000, 1001), true), "00:01:15:00");
        // 逆変換は往復する
        for &(fps, drop) in &[(df, true), (df60, true), (df, false), (Rational::integer(25), false)] {
            for f in [0, 1, 1799, 1800, 1801, 3597, 3598, 17981, 17982, 107891, 107892, 215784, 1_000_003] {
                let t = timecode(f, fps, drop);
                let p: Vec<i64> = t.split([':', ';']).map(|x| x.parse().unwrap()).collect();
                assert_eq!(timecode_frames(p[0], p[1], p[2], p[3], fps, drop), f, "{t}");
            }
        }
        // 飛ばした番号は次のフレーム
        assert_eq!(timecode_frames(0, 1, 0, 0, df, true), 1800);
    }

    /// フレームの番号の桁数は、フレームレートごとにいつも同じ (100 fps までは 2 桁、120 fps は 3 桁)。読み戻しても同じフレーム
    #[test]
    fn timecode_has_a_fixed_width() {
        let tc = |f: i64, fps: Rational| timecode(f, fps, false);
        let f120 = Rational::integer(120);
        assert_eq!((tc(32 * 120 + 5, f120), tc(32 * 120 + 112, f120)), ("00:00:32:005".to_string(), "00:00:32:112".to_string()));
        for (fps, len) in [(1, 11), (24, 11), (60, 11), (100, 11), (101, 12), (120, 12), (240, 12), (1000, 12)].map(|(n, l)| (Rational::integer(n), l)).into_iter().chain([(Rational::new(120000, 1001), 12)]) {
            for f in 0..nominal_fps(fps) * 2 {
                let t = tc(f, fps);
                let p: Vec<i64> = t.split(':').map(|x| x.parse().unwrap()).collect();
                assert_eq!((t.len(), timecode_frames(p[0], p[1], p[2], p[3], fps, false)), (len, f), "{fps:?} {t}");
            }
        }
    }

    #[test]
    fn hms() {
        assert_eq!(format_hms_millis(Rational::new(3723500, 1000)), "01:02:03.500");
    }

    /// 既定の値は 0。分母 0 になって足し算で落ちない
    #[test]
    fn default_is_zero() {
        assert_eq!(Rational::default(), Rational::ZERO);
        assert_eq!(Rational::default() + Rational::ONE, Rational::ONE);
    }

    /// 頭の - は時刻の全体に掛かる。書いた形をそのまま読み戻せる
    #[test]
    fn negative_clock_times() {
        let p = |s: &str| s.parse::<Rational>().unwrap();
        assert_eq!(p("-1:30"), Rational::integer(-90));
        assert_eq!(p("-0:05"), Rational::integer(-5));
        assert_eq!(p("-0:00:02.000"), Rational::integer(-2));
        assert_eq!(p("1:00:01.5"), Rational::new(7203, 2));
        for v in [Rational::new(-3, 2), Rational::new(-3725, 1), Rational::new(1, 4)] {
            assert_eq!(p(&format_hms_millis(v)), v);
        }
        assert!("0:-5".parse::<Rational>().is_err());
        assert!("1:--5".parse::<Rational>().is_err());
        assert!("--1:05".parse::<Rational>().is_err());
    }

    /// 細かすぎる小数は丸めて読み、極端な値の計算は落ちずに一番近い値になる
    #[test]
    fn long_decimals_and_huge_values() {
        let v: Rational = serde_json::from_str("1.0333333333333334").unwrap();
        assert_eq!(v, Rational::new(1033333333, 1000000000));
        assert_eq!("0.9999999999".parse::<Rational>().unwrap(), Rational::ONE);
        let big = Rational::integer(i64::MAX);
        assert_eq!(big + Rational::ONE, big);
        assert_eq!(-big - Rational::ONE, -big);
        assert_eq!(big * big, big);
        let sum = Rational::integer(9_300_000_000_000_000) + Rational::new(1, 1000);
        assert!((sum.as_f64() - 9.3e15).abs() < 2.0);
        let (a, b) = (Rational::new(1, i64::MAX), Rational::new(1, i64::MAX - 1));
        assert!((a + b).as_f64() < 1e-18 && a + b >= Rational::ZERO);
        assert_eq!((a * b).as_f64(), 0.0);
        assert!((Rational::new(i64::MAX, 3) * Rational::new(5, 7)).as_f64() > 2e18);
        assert!("99999999999999999:00:00".parse::<Rational>().is_ok());
    }
}
