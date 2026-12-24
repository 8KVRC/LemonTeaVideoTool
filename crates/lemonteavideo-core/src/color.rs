//! 色補正の拡張: リフト / ガンマ / ゲイン（色相環）・トーンカーブ・LUT（.cube の 3D LUT）。
//!
//! どれもクリップの `ColorCorrection` の中に持つ（`wheels` / `curves` / `lut`）。掛けるのは `grade::Program`
//! （`compile` で並びにして `apply_at` で掛ける。1 つのノードの中の順は docs/COLOR_GRADING.md）。
//! 計算は CPU と GPU の合成で同じ（GPU は `gpu.wgsl` の `fs_grade`。カーブと LUT は同じ表を送って同じ補間で読む）。
//!
//! - 色相環: 3 つの輪（リフト = 暗部、ガンマ = 中間、ゲイン = 明部）それぞれに、色の向き（輪の中の点。横 = 青み (Cb)、
//!   縦 = 赤み (Cr)。ベクトルスコープと同じ向き）と明るさ。色の向きは明るさを変えない色差（BT.709）として足す
//! - トーンカーブ: 明るさ（R・G・B 全体）と R・G・B の 4 本。点を通る滑らかな曲線（単調な 3 次補間。点の間で行き過ぎない）。
//!   明るさのカーブ → 各色のカーブの順で、合わせた表（`CURVE_N` 段）にしてから線形補間で読む
//! - LUT: .cube の 3D LUT（`LUT_3D_SIZE`）を読み、3 次元の線形補間で読む。強さ（0〜100%）で元の色と混ぜる。
//!   ファイルはパスで持ち、読んだものは更新時刻が変わるまで使い回す（`load_lut`）

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

fn is_zero(v: &f64) -> bool {
    *v == 0.0
}

/// 色相環の 1 つの輪。値はすべて -100〜100、0 で何もしない
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Default)]
pub struct Wheel {
    /// 色の向きの横（+ で青、- で黄）
    #[serde(default, skip_serializing_if = "is_zero")]
    pub cb: f64,
    /// 色の向きの縦（+ で赤、- でシアン）
    #[serde(default, skip_serializing_if = "is_zero")]
    pub cr: f64,
    /// 明るさ
    #[serde(default, skip_serializing_if = "is_zero")]
    pub luma: f64,
}

impl Wheel {
    pub fn is_identity(&self) -> bool {
        *self == Wheel::default()
    }

    /// R・G・B ごとの量（-1〜1 程度）: 明るさ + 色の向き（明るさを変えない色差。BT.709）
    pub fn rgb(&self) -> [f64; 3] {
        let (cb, cr) = (self.cb / 100.0 * 0.5, self.cr / 100.0 * 0.5);
        let r = 1.5748 * cr;
        let b = 1.8556 * cb;
        let g = -(0.2126 * r + 0.0722 * b) / 0.7152;
        let m = self.luma / 100.0;
        [m + r, m + g, m + b]
    }
}

/// リフト / ガンマ / ゲイン（色相環）
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Default)]
pub struct ColorWheels {
    /// リフト（暗部。白はそのまま）
    #[serde(default, skip_serializing_if = "Wheel::is_identity")]
    pub lift: Wheel,
    /// ガンマ（中間の明るさ。黒と白はそのまま）
    #[serde(default, skip_serializing_if = "Wheel::is_identity")]
    pub gamma: Wheel,
    /// ゲイン（明部。黒はそのまま）
    #[serde(default, skip_serializing_if = "Wheel::is_identity")]
    pub gain: Wheel,
}

/// 色相環の計算に使う係数（R・G・B ごと）: `v = spow(lift + slope * x, exp)`
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WheelParams {
    pub lift: [f32; 3],
    pub slope: [f32; 3],
    pub exp: [f32; 3],
}

impl ColorWheels {
    pub fn is_identity(&self) -> bool {
        *self == ColorWheels::default()
    }

    pub fn values(&self) -> [f64; 9] {
        let w = [self.lift, self.gamma, self.gain];
        [w[0].cb, w[0].cr, w[0].luma, w[1].cb, w[1].cr, w[1].luma, w[2].cb, w[2].cr, w[2].luma]
    }

    /// リフトは黒を ±0.25、ゲインは白を 2 の累乗（±1 段）、ガンマは中間を指数 2^(-v) で動かす
    pub fn params(&self) -> WheelParams {
        let (l, g, k) = (self.lift.rgb(), self.gamma.rgb(), self.gain.rgb());
        let mut p = WheelParams { lift: [0.0; 3], slope: [1.0; 3], exp: [1.0; 3] };
        for c in 0..3 {
            let lift = 0.25 * l[c];
            let gain = 2f64.powf(k[c]);
            p.lift[c] = lift as f32;
            p.slope[c] = (gain - lift) as f32;
            p.exp[c] = 2f64.powf(-g[c]) as f32;
        }
        p
    }
}

impl WheelParams {
    /// ストレートの RGB に掛ける（GPU の `fs_grade` と同じ式）
    #[inline(always)]
    pub fn apply(&self, c: [f32; 3]) -> [f32; 3] {
        let mut o = [0f32; 3];
        for k in 0..3 {
            let v = self.lift[k] + self.slope[k] * c[k];
            let a = v.abs();
            let p = if a > 0.0 { a.powf(self.exp[k]) } else { 0.0 };
            o[k] = p.copysign(v);
        }
        o
    }
}

/// トーンカーブ 1 本の点（入力, 出力。どちらも 0〜1）
pub type CurvePoints = Vec<[f64; 2]>;

/// トーンカーブ（明るさ・R・G・B）。点がない（空の）カーブは何もしない
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct ToneCurves {
    /// 明るさ（R・G・B 全体に同じだけ掛ける）
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub luma: CurvePoints,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub red: CurvePoints,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub green: CurvePoints,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blue: CurvePoints,
}

/// トーンカーブの表の段数（0〜1 を等分。間は線形補間）
pub const CURVE_N: usize = 1024;
/// 1 本のカーブの点の数の上限
pub const CURVE_MAX_POINTS: usize = 16;

/// 何もしないカーブの点（両端）
pub fn identity_curve() -> CurvePoints {
    vec![[0.0, 0.0], [1.0, 1.0]]
}

/// カーブが何もしないか（点がない、またはすべての点が入力 = 出力で、両端が 0 と 1）
pub fn curve_is_identity(c: &[[f64; 2]]) -> bool {
    c.is_empty() || (c.iter().all(|p| p[0] == p[1]) && c.first().is_some_and(|p| p[0] <= 0.0) && c.last().is_some_and(|p| p[0] >= 1.0))
}

/// カーブの点の確かめ。問題があれば説明
pub fn curve_invalid(c: &[[f64; 2]]) -> Option<String> {
    if c.is_empty() {
        return None;
    }
    if c.len() < 2 || c.len() > CURVE_MAX_POINTS {
        return Some(tf!("カーブの点は 2〜{CURVE_MAX_POINTS} 個にしてください"));
    }
    if c.iter().any(|p| !(0.0..=1.0).contains(&p[0]) || !(0.0..=1.0).contains(&p[1])) {
        return Some(tr!("カーブの点は 0〜1 にしてください").into());
    }
    if c.windows(2).any(|w| w[1][0] <= w[0][0]) {
        return Some(tr!("カーブの点は入力の小さい順に、同じ入力を重ねずに並べてください").into());
    }
    None
}

/// 点を通る単調な 3 次補間（Fritsch–Carlson）で、入力 `x` の出力。最初の点より左は最初の出力、最後の点より右は最後の出力
pub fn eval_curve(c: &[[f64; 2]], x: f64) -> f64 {
    let n = c.len();
    if n == 0 {
        return x;
    }
    if n == 1 || x <= c[0][0] {
        return c[0][1];
    }
    if x >= c[n - 1][0] {
        return c[n - 1][1];
    }
    // 傾き
    let d: Vec<f64> = c.windows(2).map(|w| (w[1][1] - w[0][1]) / (w[1][0] - w[0][0])).collect();
    let mut m = vec![0.0; n];
    m[0] = d[0];
    m[n - 1] = d[n - 2];
    for k in 1..n - 1 {
        m[k] = if d[k - 1] * d[k] <= 0.0 { 0.0 } else { (d[k - 1] + d[k]) / 2.0 };
    }
    for k in 0..n - 1 {
        if d[k] == 0.0 {
            m[k] = 0.0;
            m[k + 1] = 0.0;
            continue;
        }
        let (a, b) = (m[k] / d[k], m[k + 1] / d[k]);
        let s = a * a + b * b;
        if s > 9.0 {
            let t = 3.0 / s.sqrt();
            m[k] = t * a * d[k];
            m[k + 1] = t * b * d[k];
        }
    }
    let k = c.partition_point(|p| p[0] <= x).saturating_sub(1).min(n - 2);
    let (x0, x1, y0, y1) = (c[k][0], c[k + 1][0], c[k][1], c[k + 1][1]);
    let h = x1 - x0;
    let t = (x - x0) / h;
    let (t2, t3) = (t * t, t * t * t);
    (2.0 * t3 - 3.0 * t2 + 1.0) * y0 + (t3 - 2.0 * t2 + t) * h * m[k] + (-2.0 * t3 + 3.0 * t2) * y1 + (t3 - t2) * h * m[k + 1]
}

/// トーンカーブを合わせた表（R・G・B の順に `CURVE_N` 段ずつ）
#[derive(Debug, PartialEq)]
pub struct CurveTable {
    /// 同じ表かの見分け（GPU に送った表の使い回しに使う）
    pub id: u64,
    pub data: Vec<f32>,
}

impl CurveTable {
    /// 色 `ch`（0 = R）の入力 `x` の出力。0〜1 の外は端の値に、外れた分をそのまま足す（GPU の `curve` と同じ）
    #[inline(always)]
    pub fn eval(&self, ch: usize, x: f32) -> f32 {
        let xc = x.clamp(0.0, 1.0);
        let f = xc * (CURVE_N - 1) as f32;
        let i = (f.floor() as usize).min(CURVE_N - 2);
        let t = f - i as f32;
        let tab = &self.data[ch * CURVE_N..];
        let v = tab[i] + (tab[i + 1] - tab[i]) * t;
        v + (x - xc)
    }
}

impl ToneCurves {
    pub fn is_identity(&self) -> bool {
        [&self.luma, &self.red, &self.green, &self.blue].iter().all(|c| curve_is_identity(c))
    }

    pub fn invalid(&self) -> Option<String> {
        [&self.luma, &self.red, &self.green, &self.blue].iter().find_map(|c| curve_invalid(c))
    }

    /// 合わせた表を作る。何もしないなら None
    pub fn table(&self) -> Option<CurveTable> {
        if self.is_identity() {
            return None;
        }
        let mut data = Vec::with_capacity(CURVE_N * 3);
        for ch in [&self.red, &self.green, &self.blue] {
            for i in 0..CURVE_N {
                let x = i as f64 / (CURVE_N - 1) as f64;
                let y = if curve_is_identity(&self.luma) { x } else { eval_curve(&self.luma, x) };
                let z = if curve_is_identity(ch) { y } else { eval_curve(ch, y) };
                data.push(z as f32);
            }
        }
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        for v in &data {
            v.to_bits().hash(&mut h);
        }
        Some(CurveTable { id: h.finish(), data })
    }

    /// `self` の表と `other` の表を割合 `s`（0 で self、1 で other）で混ぜた表（キーフレームの間）。どちらも何もしないなら None。
    /// 表は入力ごとの出力の値で、読むときは線形補間なので、表を混ぜた結果は 2 つのカーブの出力を混ぜたものと同じ
    pub fn table_mixed(&self, other: &ToneCurves, s: f64) -> Option<CurveTable> {
        if s <= 0.0 {
            return self.table();
        }
        if s >= 1.0 {
            return other.table();
        }
        let (a, b) = (self.table(), other.table());
        if a.is_none() && b.is_none() {
            return None;
        }
        let ident = || -> Vec<f32> { (0..3).flat_map(|_| (0..CURVE_N).map(|i| (i as f64 / (CURVE_N - 1) as f64) as f32)).collect() };
        let da = a.map_or_else(ident, |t| t.data);
        let db = b.map_or_else(ident, |t| t.data);
        let s = s as f32;
        let data: Vec<f32> = da.iter().zip(&db).map(|(x, y)| x + (y - x) * s).collect();
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        for v in &data {
            v.to_bits().hash(&mut h);
        }
        Some(CurveTable { id: h.finish(), data })
    }
}

/// プロジェクトで使っている LUT のファイルの場所（`Project::lut_files`）。素材（`Media`）と同じく、保存のときに相対パスを作り直し
/// （`io::save`）、開くときに探す（`io::resolve_media_paths`。見つけた場所に、同じパスを指すすべての LUT を書き換える）。
/// 協力者に渡す ZIP・フォルダでは `LUTs/` に入れる（`collab::handover`）
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct LutLocation {
    /// .cube のファイルのパス（クリップ・ノード・グループの `LutRef::path`、キーフレームの `ColorCorrection::lut_keys` と同じ文字）
    pub path: String,
    /// プロジェクトファイルからの相対パス（`/` 区切り）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relative_path: Option<String>,
    /// 別の場所（協力者の PC など）で開いて場所が変わったときの、もとの絶対パス（`Media::home_path` と同じ）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub home_path: Option<String>,
}

/// クリップに掛ける LUT（.cube の 3D LUT のファイルと強さ）
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct LutRef {
    /// .cube のファイルのパス
    pub path: String,
    /// 強さ（0〜100%。0 で元の色、100 で LUT の色）
    pub strength: f64,
}

/// 読み込んだ 3D LUT
#[derive(Debug, PartialEq)]
pub struct Lut3d {
    /// 同じ LUT かの見分け（読み込むごとに違う番号。GPU に送った LUT の使い回しに使う）
    pub id: u64,
    pub title: String,
    /// 1 辺の段数
    pub size: usize,
    pub domain_min: [f32; 3],
    pub domain_max: [f32; 3],
    /// R・G・B の 3 つずつ。R が一番速く変わる（.cube の並び）
    pub data: Vec<f32>,
}

/// 3D LUT の 1 辺の段数の上限
pub const LUT_MAX_SIZE: usize = 256;

/// .cube の文を読む
pub fn parse_cube(text: &str) -> Result<Lut3d, String> {
    let mut title = String::new();
    let mut size = 0usize;
    let mut dmin = [0f32; 3];
    let mut dmax = [1f32; 3];
    let mut data: Vec<f32> = Vec::new();
    let three = |rest: &str| -> Result<[f32; 3], String> {
        let v: Vec<f32> = rest.split_whitespace().map(|s| s.parse::<f32>()).collect::<Result<_, _>>().map_err(|_| tf!("数を読めません: {rest}"))?;
        if v.len() != 3 {
            return Err(tf!("3 つの数が要ります: {rest}"));
        }
        Ok([v[0], v[1], v[2]])
    };
    for line in text.lines() {
        let l = line.trim();
        if l.is_empty() || l.starts_with('#') {
            continue;
        }
        let (kw, rest) = l.split_once(char::is_whitespace).map(|(a, b)| (a, b.trim())).unwrap_or((l, ""));
        match kw {
            "TITLE" => title = rest.trim_matches('"').to_string(),
            "LUT_3D_SIZE" => size = rest.parse().map_err(|_| tf!("LUT_3D_SIZE を読めません: {rest}"))?,
            "LUT_1D_SIZE" => return Err(tr!("1D の LUT には対応していません (3D の LUT を選んでください)").into()),
            "DOMAIN_MIN" => dmin = three(rest)?,
            "DOMAIN_MAX" => dmax = three(rest)?,
            "LUT_3D_INPUT_RANGE" => {
                let v = three(&format!("{rest} 0")).ok().map(|v| [v[0], v[1]]);
                if let Some([a, b]) = v {
                    dmin = [a; 3];
                    dmax = [b; 3];
                }
            }
            _ if kw.starts_with(|c: char| c.is_ascii_digit() || c == '-' || c == '.' || c == '+') => data.extend(three(l)?),
            // 知らない項目（LUT_IN_VIDEO_RANGE など）は飛ばす
            _ => {}
        }
    }
    if size < 2 || size > LUT_MAX_SIZE {
        return Err(tf!("LUT_3D_SIZE は 2〜{LUT_MAX_SIZE} にしてください (読んだ値: {size})"));
    }
    if data.len() != size * size * size * 3 {
        return Err(tf!("値の数が合いません ({} 行。{} 行のはず)", data.len() / 3, size * size * size));
    }
    if (0..3).any(|k| dmax[k] <= dmin[k]) || data.iter().any(|v| !v.is_finite()) {
        return Err(tr!("範囲 (DOMAIN_MIN / DOMAIN_MAX) か値が正しくありません").into());
    }
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    Ok(Lut3d { id: NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed), title, size, domain_min: dmin, domain_max: dmax, data })
}

impl Lut3d {
    /// ストレートの RGB を LUT で変える（3 次元の線形補間。範囲の外は端に収める。GPU の `lut` と同じ式）
    #[inline(always)]
    pub fn apply(&self, c: [f32; 3]) -> [f32; 3] {
        let n = self.size;
        let mut i0 = [0usize; 3];
        let mut f = [0f32; 3];
        for k in 0..3 {
            let t = ((c[k] - self.domain_min[k]) / (self.domain_max[k] - self.domain_min[k])).clamp(0.0, 1.0) * (n - 1) as f32;
            let i = (t.floor() as usize).min(n - 2);
            i0[k] = i;
            f[k] = t - i as f32;
        }
        let at = |r: usize, g: usize, b: usize| -> [f32; 3] {
            let i = ((b * n + g) * n + r) * 3;
            [self.data[i], self.data[i + 1], self.data[i + 2]]
        };
        let lerp = |a: [f32; 3], b: [f32; 3], t: f32| [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t];
        let [r, g, b] = i0;
        let c00 = lerp(at(r, g, b), at(r + 1, g, b), f[0]);
        let c10 = lerp(at(r, g + 1, b), at(r + 1, g + 1, b), f[0]);
        let c01 = lerp(at(r, g, b + 1), at(r + 1, g, b + 1), f[0]);
        let c11 = lerp(at(r, g + 1, b + 1), at(r + 1, g + 1, b + 1), f[0]);
        lerp(lerp(c00, c10, f[1]), lerp(c01, c11, f[1]), f[2])
    }
}

struct CachedLut {
    stamp: (Option<std::time::SystemTime>, u64),
    lut: Result<Arc<Lut3d>, String>,
    /// 最後に使った順番
    used: u64,
}

#[derive(Default)]
struct LutCache {
    items: HashMap<PathBuf, CachedLut>,
    clock: u64,
}

impl LutCache {
    /// 覚えておく数と、値の数の合計（f32。128 MB 分）の上限
    const MAX: usize = 64;
    const VALUES: usize = 32 << 20;

    fn get(&mut self, path: &Path, stamp: (Option<std::time::SystemTime>, u64)) -> Option<Result<Arc<Lut3d>, String>> {
        self.clock += 1;
        let c = self.items.get_mut(path).filter(|c| c.stamp == stamp)?;
        c.used = self.clock;
        Some(c.lut.clone())
    }

    /// 覚える。上限を超えたら、しばらく使っていないものから外す（今入れたものは残す）
    fn put(&mut self, path: &Path, stamp: (Option<std::time::SystemTime>, u64), lut: Result<Arc<Lut3d>, String>) {
        self.clock += 1;
        self.items.insert(path.to_path_buf(), CachedLut { stamp, lut, used: self.clock });
        while self.items.len() > 1 && (self.items.len() > Self::MAX || self.items.values().filter_map(|c| c.lut.as_ref().ok()).map(|l| l.data.len()).sum::<usize>() > Self::VALUES) {
            let Some(old) = self.items.iter().min_by_key(|(_, c)| c.used).map(|(p, _)| p.clone()) else { break };
            self.items.remove(&old);
        }
    }
}

/// .cube のファイルを読む。読んだものは、ファイルの更新時刻と大きさが変わるまで使い回す（失敗も覚える。しばらく使っていないものは外す）
pub fn load_lut(path: &Path) -> Result<Arc<Lut3d>, String> {
    static CACHE: OnceLock<Mutex<LutCache>> = OnceLock::new();
    let meta = std::fs::metadata(path).map_err(|e| tf!("LUT のファイルを開けません ({}): {e}", path.display()))?;
    let stamp = (meta.modified().ok(), meta.len());
    let cache = CACHE.get_or_init(Default::default);
    if let Some(r) = cache.lock().unwrap().get(path, stamp) {
        return r;
    }
    let r = std::fs::read(path)
        .map_err(|e| tf!("LUT のファイルを読めません: {e}"))
        .and_then(|b| parse_cube(&String::from_utf8_lossy(&b)))
        .map(Arc::new)
        .map_err(|e| tf!("LUT を読めません ({}): {e}", path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()));
    cache.lock().unwrap().put(path, stamp, r.clone());
    r
}

type BlendCache = Vec<((u64, u64, u32), Arc<Lut3d>)>;

/// 2 つの LUT を割合 `s`（0 で `a`、1 で `b`）で混ぜた LUT（LUT のファイルのキーフレームの間）。
/// 段数と範囲が同じなら値をそのまま混ぜる（3 次元の線形補間は値について線形なので、出力を混ぜたものと同じ）。
/// 違うときは、段数の多い方・両方を含む範囲の格子で、2 つの LUT の出力を混ぜた値を作る。直前に作ったもの（8 つ）は使い回す
pub fn blend_lut(a: &Arc<Lut3d>, b: &Arc<Lut3d>, s: f64) -> Arc<Lut3d> {
    static CACHE: OnceLock<Mutex<BlendCache>> = OnceLock::new();
    let s = s.clamp(0.0, 1.0) as f32;
    if s == 0.0 {
        return a.clone();
    }
    if s == 1.0 {
        return b.clone();
    }
    let key = (a.id, b.id, s.to_bits());
    let cache = CACHE.get_or_init(Default::default);
    if let Some((_, l)) = cache.lock().unwrap().iter().find(|(k, _)| *k == key) {
        return l.clone();
    }
    let same = a.size == b.size && a.domain_min == b.domain_min && a.domain_max == b.domain_max;
    let (size, dmin, dmax, data) = if same {
        (a.size, a.domain_min, a.domain_max, a.data.iter().zip(&b.data).map(|(x, y)| x + (y - x) * s).collect::<Vec<f32>>())
    } else {
        let n = a.size.max(b.size);
        let dmin = [0, 1, 2].map(|k| a.domain_min[k].min(b.domain_min[k]));
        let dmax = [0, 1, 2].map(|k| a.domain_max[k].max(b.domain_max[k]));
        let mut data = Vec::with_capacity(n * n * n * 3);
        let at = |k: usize, i: usize| dmin[k] + (dmax[k] - dmin[k]) * i as f32 / (n - 1) as f32;
        for bi in 0..n {
            for gi in 0..n {
                for ri in 0..n {
                    let c = [at(0, ri), at(1, gi), at(2, bi)];
                    let (x, y) = (a.apply(c), b.apply(c));
                    data.extend((0..3).map(|k| x[k] + (y[k] - x[k]) * s));
                }
            }
        }
        (n, dmin, dmax, data)
    };
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1 << 40);
    let l = Arc::new(Lut3d { id: NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed), title: String::new(), size, domain_min: dmin, domain_max: dmax, data });
    let mut c = cache.lock().unwrap();
    if c.len() >= 8 {
        c.remove(0);
    }
    c.push((key, l.clone()));
    l
}

/// キーフレームの間の、トーンカーブと LUT のファイルの途中（`Clip::color_at` が主ノードに入れる。保存しない）
#[derive(Clone, Debug, PartialEq, Default)]
pub struct ShapeAnim {
    /// トーンカーブ: 次のキーフレームの形と割合（今の形は `ColorCorrection::curves`）
    pub curves: Option<(ToneCurves, f64)>,
    /// LUT のファイル: 前のキーフレームのファイル・次のキーフレームのファイル（None は LUT なし）・割合・強さ（0〜100）。
    /// あるときは `ColorCorrection::lut` の代わりにこちらを掛ける
    pub lut: Option<LutAnim>,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct LutAnim {
    pub a: Option<String>,
    pub b: Option<String>,
    pub s: f64,
    pub strength: f64,
}

impl LutAnim {
    /// 掛ける LUT と強さ（0〜100）。片方が LUT なしなら、もう片方を割合ぶん弱めて掛ける（元の色と LUT の色を混ぜるのと同じ）。
    /// 読めないファイルは LUT なしとして扱う
    pub fn plan(&self) -> Option<(Arc<Lut3d>, f64)> {
        let load = |p: &Option<String>| p.as_deref().filter(|p| !p.is_empty()).and_then(|p| load_lut(Path::new(p)).ok());
        let s = self.s.clamp(0.0, 1.0);
        let (a, b) = (if s < 1.0 { load(&self.a) } else { None }, if s > 0.0 { load(&self.b) } else { None });
        let r = match (a, b) {
            (Some(a), Some(b)) if a.id == b.id => (a, self.strength),
            (Some(a), Some(b)) => (blend_lut(&a, &b, s), self.strength),
            (Some(a), None) => (a, self.strength * (1.0 - s)),
            (None, Some(b)) => (b, self.strength * s),
            (None, None) => return None,
        };
        (r.1 > 0.0).then_some(r)
    }
}

// ---------------------------------------------------------------------------------------------
// カラーグレーディング（docs/COLOR_GRADING.md）: ログの色相環・色相のカーブ・クオリファイア・ウィンドウ・ノード・色の管理

fn default_low() -> f64 {
    LogWheels::LOW
}
fn default_high() -> f64 {
    LogWheels::HIGH
}
fn is_default_low(v: &f64) -> bool {
    *v == LogWheels::LOW
}
fn is_default_high(v: &f64) -> bool {
    *v == LogWheels::HIGH
}

/// ログの色相環（シャドウ / ミッドトーン / ハイライト）。明るさで分けた範囲だけに、色の向きと明るさを足す
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct LogWheels {
    #[serde(default, skip_serializing_if = "Wheel::is_identity")]
    pub shadow: Wheel,
    #[serde(default, skip_serializing_if = "Wheel::is_identity")]
    pub midtone: Wheel,
    #[serde(default, skip_serializing_if = "Wheel::is_identity")]
    pub highlight: Wheel,
    /// シャドウとミッドトーンの境（作業の色空間の明るさ。0〜1）
    #[serde(default = "default_low", skip_serializing_if = "is_default_low")]
    pub low: f64,
    /// ミッドトーンとハイライトの境
    #[serde(default = "default_high", skip_serializing_if = "is_default_high")]
    pub high: f64,
}

impl Default for LogWheels {
    fn default() -> Self {
        LogWheels { shadow: Wheel::default(), midtone: Wheel::default(), highlight: Wheel::default(), low: Self::LOW, high: Self::HIGH }
    }
}

impl LogWheels {
    pub const LOW: f64 = 0.333;
    pub const HIGH: f64 = 0.55;
    /// 色が変わらない（範囲の値は見ない）
    pub fn is_identity(&self) -> bool {
        self.shadow.is_identity() && self.midtone.is_identity() && self.highlight.is_identity()
    }
    pub fn is_default(&self) -> bool {
        *self == LogWheels::default()
    }
}

/// 色相・彩度のカーブ。点は (入力, 出力) で、出力の 0.5 が「何もしない」。
/// 色相の 3 本（`hue_*`）の入力は色相（0〜1 で一回り。0 = 青み (Cb) の向きから赤みの向きへ回る）で、両端はつながる
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct HueCurves {
    /// 色相 vs 色相（出力 0.5 ± 0.5 で ±半周 回す）
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hue_hue: CurvePoints,
    /// 色相 vs 彩度（出力 × 2 倍の彩度）
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hue_sat: CurvePoints,
    /// 色相 vs 明るさ（出力 0.5 ± 0.5 で明るさ ±0.25。色の薄い所ほど弱く）
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hue_lum: CurvePoints,
    /// 明るさ vs 彩度（出力 × 2 倍の彩度）
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lum_sat: CurvePoints,
    /// 彩度 vs 彩度（出力 × 2 倍の彩度）
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sat_sat: CurvePoints,
}

/// 色相のカーブの表の段数（1 本あたり）
pub const HUE_N: usize = 256;

/// 何もしない色相のカーブの点
pub fn flat_curve() -> CurvePoints {
    vec![[0.0, 0.5], [1.0, 0.5]]
}

fn hue_curve_is_identity(c: &[[f64; 2]]) -> bool {
    c.iter().all(|p| p[1] == 0.5)
}

/// 色相（両端がつながる）のカーブの値: 点を一周ぶん前後に写して、単調な 3 次補間で読む
pub fn eval_hue_curve(c: &[[f64; 2]], x: f64) -> f64 {
    if c.is_empty() {
        return 0.5;
    }
    if c.len() == 1 {
        return c[0][1];
    }
    // 前後の 1 周の点は、置いてある点の範囲の外だけに足す（0 と 1 の両方に点があるとき、1 の点が 0 の点を消していた）
    let (lo, hi) = (c[0][0], c[c.len() - 1][0]);
    let mut ext: Vec<[f64; 2]> = Vec::with_capacity(c.len() * 3);
    ext.extend(c.iter().map(|p| [p[0] - 1.0, p[1]]).filter(|p| p[0] < lo - 1e-9));
    ext.extend(c);
    ext.extend(c.iter().map(|p| [p[0] + 1.0, p[1]]).filter(|p| p[0] > hi + 1e-9));
    eval_curve(&ext, x.rem_euclid(1.0))
}

impl HueCurves {
    pub fn all(&self) -> [&CurvePoints; 5] {
        [&self.hue_hue, &self.hue_sat, &self.hue_lum, &self.lum_sat, &self.sat_sat]
    }
    pub fn all_mut(&mut self) -> [&mut CurvePoints; 5] {
        [&mut self.hue_hue, &mut self.hue_sat, &mut self.hue_lum, &mut self.lum_sat, &mut self.sat_sat]
    }
    pub fn is_identity(&self) -> bool {
        self.all().iter().all(|c| hue_curve_is_identity(c))
    }
    pub fn invalid(&self) -> Option<String> {
        self.all().iter().find_map(|c| curve_invalid(c))
    }
    /// 表（5 本 × `HUE_N` 段。そのまま使う量: 回す量（周）・彩度の倍率・明るさの足し・彩度の倍率・彩度の倍率）
    pub fn table(&self) -> Vec<f32> {
        let mut out = Vec::with_capacity(HUE_N * 5);
        for (k, c) in self.all().iter().enumerate() {
            for i in 0..HUE_N {
                let periodic = k < 3;
                let x = if periodic { i as f64 / HUE_N as f64 } else { i as f64 / (HUE_N - 1) as f64 };
                let y = if hue_curve_is_identity(c) { 0.5 } else if periodic { eval_hue_curve(c, x) } else { eval_curve(c, x) };
                let v = match k {
                    0 => y - 0.5,
                    2 => (y - 0.5) * 0.5,
                    _ => y * 2.0,
                };
                out.push(v as f32);
            }
        }
        out
    }
}

/// クオリファイアの種類
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum QualifierKind {
    /// 色相・彩度・明るさ
    #[default]
    Hsl,
    /// R・G・B
    Rgb,
    /// 明るさだけ
    Luma,
}

/// クオリファイアの 1 つの軸の範囲（0〜1）。色相は `lo` から上へ回って `hi` まで（`lo` > `hi` なら 0 をまたぐ）
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct QualRange {
    /// この軸で選ぶか（使わない軸はすべてを選ぶ）
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub on: bool,
    pub lo: f64,
    pub hi: f64,
    /// 範囲の外へなめらかに移る幅
    #[serde(default, skip_serializing_if = "is_zero")]
    pub soft: f64,
}

fn yes() -> bool {
    true
}
fn is_true(b: &bool) -> bool {
    *b
}
fn is_false(b: &bool) -> bool {
    !*b
}

impl QualRange {
    pub fn all() -> Self {
        QualRange { on: false, lo: 0.0, hi: 1.0, soft: 0.0 }
    }
}

/// クオリファイア（色で選ぶキー）。ノードの入力の色で決める
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Qualifier {
    #[serde(default)]
    pub kind: QualifierKind,
    /// HSL: 色相・彩度・明るさ。RGB: R・G・B。明るさだけ: 3 つめ（明るさ）だけ使う
    pub ranges: [QualRange; 3],
    /// キーの値の 0〜`black` を 0 に（黒の切り詰め。0〜1）
    #[serde(default, skip_serializing_if = "is_zero")]
    pub black: f64,
    /// キーの値の `white`〜1 を 1 に（白の切り詰め。0〜1、既定 1）
    #[serde(default = "one", skip_serializing_if = "is_one")]
    pub white: f64,
    /// 反転
    #[serde(default, skip_serializing_if = "is_false")]
    pub invert: bool,
}

fn one() -> f64 {
    1.0
}
fn is_one(v: &f64) -> bool {
    *v == 1.0
}
fn hundred() -> f64 {
    100.0
}
fn is_hundred(v: &f64) -> bool {
    *v == 100.0
}

impl Default for Qualifier {
    /// 肌色あたりを選ぶ HSL
    fn default() -> Self {
        Qualifier {
            kind: QualifierKind::Hsl,
            ranges: [QualRange { on: true, lo: 0.30, hi: 0.42, soft: 0.05 }, QualRange { on: true, lo: 0.08, hi: 1.0, soft: 0.05 }, QualRange { on: true, lo: 0.1, hi: 0.95, soft: 0.05 }],
            black: 0.0,
            white: 1.0,
            invert: false,
        }
    }
}

impl Qualifier {
    pub fn invalid(&self) -> Option<String> {
        if self.ranges.iter().any(|r| ![r.lo, r.hi, r.soft].iter().all(|v| (0.0..=1.0).contains(v))) || !(0.0..=1.0).contains(&self.black) || !(0.0..=1.0).contains(&self.white) {
            return Some(tr!("クオリファイアの値は 0〜1 にしてください").into());
        }
        if self.white <= self.black {
            return Some(tr!("クオリファイアの白の切り詰めは黒より大きくしてください").into());
        }
        None
    }
}

/// ウィンドウの形
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum WindowShape {
    #[default]
    Ellipse,
    Rect,
    Polygon,
}

/// ウィンドウ（画面の上の形でノードの効く所を絞る）。座標はタイムラインの画面の割合（0〜1。左上が 0）
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Window {
    #[serde(default)]
    pub shape: WindowShape,
    /// 中心（楕円・四角）
    pub x: f64,
    pub y: f64,
    /// 幅・高さ（画面の幅・高さの割合。楕円・四角）
    pub w: f64,
    pub h: f64,
    /// 回転（度。楕円・四角）
    #[serde(default, skip_serializing_if = "is_zero")]
    pub rotation: f64,
    /// 外へぼかす幅（画面の高さの割合）
    #[serde(default, skip_serializing_if = "is_zero")]
    pub softness: f64,
    /// 四角の角の丸み（0〜1。短い辺の半分に対する割合）
    #[serde(default, skip_serializing_if = "is_zero")]
    pub roundness: f64,
    /// 反転（形の外に効く）
    #[serde(default, skip_serializing_if = "is_false")]
    pub invert: bool,
    /// 多角形の点（画面の割合。3〜`WINDOW_MAX_POINTS` 個）
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub points: Vec<[f64; 2]>,
}

/// 1 つのノードのウィンドウの数の上限
pub const WINDOW_MAX: usize = 4;
/// 多角形の点の数の上限
pub const WINDOW_MAX_POINTS: usize = 16;

impl Default for Window {
    fn default() -> Self {
        Window { shape: WindowShape::Ellipse, x: 0.5, y: 0.5, w: 0.3, h: 0.5, rotation: 0.0, softness: 0.05, roundness: 0.0, invert: false, points: Vec::new() }
    }
}

impl Window {
    pub fn invalid(&self) -> Option<String> {
        let ok = |v: f64, lo: f64, hi: f64| v.is_finite() && v >= lo && v <= hi;
        if !ok(self.x, -1.0, 2.0) || !ok(self.y, -1.0, 2.0) || !ok(self.w, 0.0, 4.0) || !ok(self.h, 0.0, 4.0) || !ok(self.softness, 0.0, 1.0) || !ok(self.roundness, 0.0, 1.0) || !ok(self.rotation, -360.0, 360.0) {
            return Some(tr!("ウィンドウの値が範囲の外です").into());
        }
        if self.shape == WindowShape::Polygon && !(3..=WINDOW_MAX_POINTS).contains(&self.points.len()) {
            return Some(tf!("多角形のウィンドウの点は 3〜{WINDOW_MAX_POINTS} 個にしてください"));
        }
        None
    }
}

/// ノードのつなぎ方
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum NodeMode {
    /// 前のノードの結果を入力にする
    #[default]
    Serial,
    /// 直前の直列のノードと同じ入力から、変わった分を足し合わせる（並列ミキサー）
    Parallel,
    /// 直前の直列のノードと同じ入力から、上に重ねる（レイヤーミキサー。後のノードが上）
    Layer,
}

impl NodeMode {
    pub fn is_default(&self) -> bool {
        *self == NodeMode::Serial
    }
    pub fn label(&self) -> &'static str {
        match self {
            NodeMode::Serial => tr!("直列"),
            NodeMode::Parallel => tr!("並列"),
            NodeMode::Layer => tr!("レイヤー"),
        }
    }
}

/// 素材の色空間（クリップの `color.input`）。信号の値がどの色空間・曲線で書かれているか
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default, Hash)]
#[serde(rename_all = "snake_case")]
pub enum InputSpace {
    /// タイムラインと同じ（色の管理をしない。作業の色空間が ACEScct ならタイムラインの色空間として読む）
    #[default]
    Timeline,
    /// Rec.709（BT.1886 のガンマ 2.4）
    Rec709,
    /// sRGB
    Srgb,
    /// Rec.2020（ガンマ 2.4）
    Rec2020,
    /// P3-D65（ガンマ 2.6）
    P3D65,
    /// Rec.2100 PQ
    Rec2100Pq,
    /// Rec.2100 HLG
    Rec2100Hlg,
    /// S-Log3 / S-Gamut3.Cine
    Slog3Sgamut3Cine,
    /// S-Log3 / S-Gamut3
    Slog3Sgamut3,
    /// LogC3（EI 800）/ ARRI Wide Gamut 3
    LogC3,
    /// LogC4 / ARRI Wide Gamut 4
    LogC4,
    /// V-Log / V-Gamut
    Vlog,
    /// F-Log / F-Gamut（Rec.2020 の原色）
    Flog,
    /// ACEScct（AP1）
    AcesCct,
    /// ACEScg（直線。AP1）
    AcesCg,
    /// 直線の Rec.709（1.0 = 白）
    LinearRec709,
}

impl InputSpace {
    pub const ALL: [InputSpace; 16] = [
        InputSpace::Timeline,
        InputSpace::Rec709,
        InputSpace::Srgb,
        InputSpace::Rec2020,
        InputSpace::P3D65,
        InputSpace::Rec2100Pq,
        InputSpace::Rec2100Hlg,
        InputSpace::Slog3Sgamut3Cine,
        InputSpace::Slog3Sgamut3,
        InputSpace::LogC3,
        InputSpace::LogC4,
        InputSpace::Vlog,
        InputSpace::Flog,
        InputSpace::AcesCct,
        InputSpace::AcesCg,
        InputSpace::LinearRec709,
    ];
    pub fn is_default(&self) -> bool {
        *self == InputSpace::Timeline
    }
    pub fn label(&self) -> &'static str {
        match self {
            InputSpace::Timeline => tr!("タイムラインと同じ"),
            InputSpace::Rec709 => tr!("Rec.709 (ガンマ 2.4)"),
            InputSpace::Srgb => "sRGB",
            InputSpace::Rec2020 => tr!("Rec.2020 (ガンマ 2.4)"),
            InputSpace::P3D65 => tr!("P3-D65 (ガンマ 2.6)"),
            InputSpace::Rec2100Pq => "Rec.2100 PQ",
            InputSpace::Rec2100Hlg => "Rec.2100 HLG",
            InputSpace::Slog3Sgamut3Cine => "S-Log3 / S-Gamut3.Cine",
            InputSpace::Slog3Sgamut3 => "S-Log3 / S-Gamut3",
            InputSpace::LogC3 => "LogC3 (EI 800) / AWG3",
            InputSpace::LogC4 => "LogC4 / AWG4",
            InputSpace::Vlog => "V-Log / V-Gamut",
            InputSpace::Flog => "F-Log / F-Gamut",
            InputSpace::AcesCct => "ACEScct",
            InputSpace::AcesCg => tr!("ACEScg (直線)"),
            InputSpace::LinearRec709 => tr!("直線 (Rec.709)"),
        }
    }
    /// 撮影時の対数・直線の素材（シーンの光）か。表示の素材（Rec.709 など）は false
    pub fn is_scene(&self) -> bool {
        !matches!(self, InputSpace::Timeline | InputSpace::Rec709 | InputSpace::Srgb | InputSpace::Rec2020 | InputSpace::P3D65 | InputSpace::Rec2100Pq | InputSpace::Rec2100Hlg)
    }
}

/// 作業の色空間（タイムラインの `color_working`）
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default, Hash)]
#[serde(rename_all = "snake_case")]
pub enum WorkingSpace {
    /// タイムラインの色のまま（表示の値で調整する。今までどおり）
    #[default]
    Timeline,
    /// ACEScct（AP1 の原色・対数）。保存の名前は "aces_cct"。"acescct" も読む（以前の資料・AI 向けの説明の書き方）
    #[serde(alias = "acescct")]
    AcesCct,
}

impl WorkingSpace {
    pub fn is_default(&self) -> bool {
        *self == WorkingSpace::Timeline
    }
    pub fn label(&self) -> &'static str {
        match self {
            WorkingSpace::Timeline => tr!("タイムラインのまま"),
            WorkingSpace::AcesCct => "ACEScct",
        }
    }
}

/// 出力の変換（色の管理をするとき、作業の色空間 → タイムライン）
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default, Hash)]
#[serde(rename_all = "snake_case")]
pub enum OutputTransform {
    /// フィルム調のトーンマップ（ACES の出力変換の近似の曲線）
    #[default]
    Filmic,
    /// トーンマップなし（1.0 を超えた所は切る）
    Clip,
}

impl OutputTransform {
    pub fn is_default(&self) -> bool {
        *self == OutputTransform::Filmic
    }
    pub fn label(&self) -> &'static str {
        match self {
            OutputTransform::Filmic => tr!("フィルム調 (ACES の近似)"),
            OutputTransform::Clip => tr!("なし (白で切る)"),
        }
    }
}

/// フィルムの粒子（仕上げ。主ノードだけ）
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct Grain {
    /// 強さ（0〜100）
    pub amount: f64,
    /// 粒の大きさ（1〜10。画面の 1080 の高さでの画素）
    #[serde(default = "one", skip_serializing_if = "is_one")]
    pub size: f64,
    /// 色の粒（0〜100。0 は明るさだけ）
    #[serde(default, skip_serializing_if = "is_zero")]
    pub color: f64,
}

impl Default for Grain {
    fn default() -> Self {
        Grain { amount: 20.0, size: 1.0, color: 0.0 }
    }
}

/// グループのグレード（タイムラインの `color_groups`）: 同じグループのクリップに共通で掛けるノード。
/// クリップのノードの前（`pre`）と後（`post`）に入る（`grade::with_group`）
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ColorGroup {
    pub id: String,
    pub name: String,
    /// クリップのノードの前に掛ける補正（主ノードと 2 番目以降のノード）
    /// (省くのは初期値のままのときだけ。止めたノード・混ぜる 0% のように、見た目が変わらないだけの補正は残す)
    #[serde(default, skip_serializing_if = "is_default_grade")]
    pub pre: crate::ColorCorrection,
    /// クリップのノードの後に掛ける補正
    #[serde(default, skip_serializing_if = "is_default_grade")]
    pub post: crate::ColorCorrection,
}

fn is_default_grade(c: &crate::ColorCorrection) -> bool {
    *c == crate::ColorCorrection::default()
}

pub(crate) fn mix_default() -> f64 {
    hundred()
}
pub(crate) fn mix_is_default(v: &f64) -> bool {
    is_hundred(v)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ColorCorrection;

    fn close(a: [f32; 3], b: [f32; 3], eps: f32) -> bool {
        (0..3).all(|k| (a[k] - b[k]).abs() <= eps)
    }

    /// 止めたノード・混ぜる 0%・クオリファイアだけの補正も、グループの補正として保存に残る (初期値のままのときだけ省く)
    #[test]
    fn group_grade_without_effect_survives_saving() {
        let node = ColorCorrection { exposure: 1.0, ..Default::default() };
        for c in [ColorCorrection { off: true, ..node.clone() }, ColorCorrection { mix: 0.0, ..node.clone() }, ColorCorrection { label: "肌".into(), ..Default::default() }] {
            assert!(c.is_identity());
            let g = ColorGroup { id: "g1".into(), name: "A".into(), pre: c.clone(), post: ColorCorrection::default() };
            let s = serde_json::to_string(&g).unwrap();
            assert!(!s.contains("post"));
            assert_eq!(serde_json::from_str::<ColorGroup>(&s).unwrap(), g);
        }
    }

    #[test]
    fn wheels_math() {
        // 何もしない
        let id = ColorWheels::default().params();
        for c in [[0.0, 0.0, 0.0], [0.3, 0.5, 0.9], [1.0, 1.0, 1.0], [-0.1, 1.2, 0.5]] {
            assert!(close(id.apply(c), c, 1e-6));
        }
        // リフトの明るさ: 黒が上がり、白はそのまま
        let l = ColorWheels { lift: Wheel { luma: 40.0, ..Default::default() }, ..Default::default() }.params();
        assert!(l.apply([0.0; 3])[0] > 0.09);
        assert!(close(l.apply([1.0; 3]), [1.0; 3], 1e-6));
        // ゲイン: 黒はそのまま、白が変わる
        let g = ColorWheels { gain: Wheel { luma: -50.0, ..Default::default() }, ..Default::default() }.params();
        assert!(close(g.apply([0.0; 3]), [0.0; 3], 1e-6));
        assert!(g.apply([1.0; 3])[0] < 0.75);
        // ガンマ: 黒と白はそのまま、中間が明るくなる
        let m = ColorWheels { gamma: Wheel { luma: 50.0, ..Default::default() }, ..Default::default() }.params();
        assert!(close(m.apply([0.0; 3]), [0.0; 3], 1e-6) && close(m.apply([1.0; 3]), [1.0; 3], 1e-6));
        assert!(m.apply([0.5; 3])[0] > 0.6);
        // 色の向き: 青み + は青が増え、赤み + は赤が増える。灰色の明るさ（BT.709）はほぼ変えない
        let b = ColorWheels { gain: Wheel { cb: 60.0, ..Default::default() }, ..Default::default() }.params().apply([0.5; 3]);
        assert!(b[2] > 0.55 && b[1] < 0.5 && (b[0] - 0.5).abs() < 1e-6);
        let r = ColorWheels { gamma: Wheel { cr: 60.0, ..Default::default() }, ..Default::default() }.params().apply([0.5; 3]);
        assert!(r[0] > 0.55 && r[1] < 0.5);
        let off = Wheel { cb: 70.0, cr: -40.0, luma: 0.0 }.rgb();
        assert!((0.2126 * off[0] + 0.7152 * off[1] + 0.0722 * off[2]).abs() < 1e-9);
    }

    #[test]
    fn curve_math() {
        assert!(curve_is_identity(&[]) && curve_is_identity(&identity_curve()) && curve_is_identity(&[[0.0, 0.0], [0.4, 0.4], [1.0, 1.0]]));
        assert!(!curve_is_identity(&[[0.2, 0.2], [1.0, 1.0]]), "左が平らになる");
        // 点を通り、行き過ぎない（単調な点なら単調）
        let c = vec![[0.0, 0.0], [0.25, 0.1], [0.5, 0.5], [0.75, 0.95], [1.0, 1.0]];
        for p in &c {
            assert!((eval_curve(&c, p[0]) - p[1]).abs() < 1e-12);
        }
        let mut prev = -1.0;
        for i in 0..=1000 {
            let y = eval_curve(&c, i as f64 / 1000.0);
            assert!(y >= prev - 1e-12 && (0.0..=1.0).contains(&y));
            prev = y;
        }
        // 山の形でも点の間で行き過ぎない
        let hill = vec![[0.0, 0.0], [0.5, 1.0], [1.0, 0.0]];
        assert!((0..=100).all(|i| eval_curve(&hill, i as f64 / 100.0) <= 1.0 + 1e-12));
        // 確かめ
        assert!(curve_invalid(&[[0.0, 0.0]]).is_some());
        assert!(curve_invalid(&[[0.5, 0.0], [0.5, 1.0]]).is_some());
        assert!(curve_invalid(&c).is_none());
        // 表: 明るさ → 各色の順。0〜1 の外は外れた分をそのまま足す
        let t = ToneCurves { luma: vec![[0.0, 0.0], [1.0, 0.5]], red: vec![[0.0, 1.0], [1.0, 0.0]], ..Default::default() }.table().unwrap();
        assert!((t.eval(0, 1.0) - 0.5).abs() < 1e-6, "赤: 1 → 明るさ 0.5 → 反転 0.5");
        assert!((t.eval(1, 1.0) - 0.5).abs() < 1e-6);
        assert!((t.eval(1, 1.2) - 0.7).abs() < 1e-6);
        assert!((t.eval(2, -0.1) + 0.1).abs() < 1e-6);
        assert!(ToneCurves::default().table().is_none());
    }

    #[test]
    fn cube_parse_and_apply() {
        // 2 段の恒等の LUT（R が一番速い）
        let id = parse_cube("# comment\nTITLE \"id\"\nLUT_3D_SIZE 2\n0 0 0\n1 0 0\n0 1 0\n1 1 0\n0 0 1\n1 0 1\n0 1 1\n1 1 1\n").unwrap();
        assert_eq!((id.title.as_str(), id.size), ("id", 2));
        for c in [[0.0, 0.0, 0.0], [0.2, 0.7, 0.4], [1.0, 1.0, 1.0]] {
            assert!(close(id.apply(c), c, 1e-6));
        }
        // 範囲の外は端に
        assert!(close(id.apply([1.5, -0.2, 0.5]), [1.0, 0.0, 0.5], 1e-6));
        // R と B を入れ替える LUT
        let mut s = String::from("LUT_3D_SIZE 3\nDOMAIN_MIN 0 0 0\nDOMAIN_MAX 1 1 1\n");
        for b in 0..3 {
            for g in 0..3 {
                for r in 0..3 {
                    s += &format!("{} {} {}\n", b as f32 / 2.0, g as f32 / 2.0, r as f32 / 2.0);
                }
            }
        }
        let sw = parse_cube(&s).unwrap();
        assert!(close(sw.apply([0.9, 0.3, 0.1]), [0.1, 0.3, 0.9], 1e-6));
        // 読めないもの
        assert!(parse_cube("LUT_1D_SIZE 2\n0 0 0\n1 1 1\n").unwrap_err().contains("1D"));
        assert!(parse_cube("LUT_3D_SIZE 2\n0 0 0\n").is_err());
        assert!(parse_cube("LUT_3D_SIZE 1\n0 0 0\n").is_err());
        assert!(parse_cube("LUT_3D_SIZE 2\n0 0 x\n").is_err());
    }

    #[test]
    fn grade_order_and_strength() {
        let dir = std::env::temp_dir().join(format!("ltv_color_unit_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("black.cube");
        std::fs::write(&p, "LUT_3D_SIZE 2\n".to_string() + &"0 0 0\n".repeat(8)).unwrap();
        // 強さ 25%: 黒へ 1/4 だけ寄る
        let c = ColorCorrection { lut: Some(LutRef { path: p.to_string_lossy().into_owned(), strength: 25.0 }), ..Default::default() };
        assert!(close(c.params().apply([0.8, 0.4, 0.2]), [0.6, 0.3, 0.15], 1e-6));
        // 強さ 0 は何もしない（読まない）
        let z = ColorCorrection { lut: Some(LutRef { path: p.to_string_lossy().into_owned(), strength: 0.0 }), ..Default::default() };
        assert!(z.is_identity() && z.params().is_identity());
        // 読めない LUT は LUT なし（理由が分かる）
        let m = ColorCorrection { lut: Some(LutRef { path: dir.join("none.cube").to_string_lossy().into_owned(), strength: 100.0 }), ..Default::default() };
        assert!(m.params().data[crate::grade::HEADER + crate::grade::N_FLAGS] as u32 & crate::grade::F_LUT == 0 && m.lut_error().is_some());
        // 色相環 → カーブの順: ゲインで白を下げてから、カーブで反転
        let o = ColorCorrection {
            wheels: ColorWheels { gain: Wheel { luma: -100.0, ..Default::default() }, ..Default::default() },
            curves: ToneCurves { luma: vec![[0.0, 1.0], [1.0, 0.0]], ..Default::default() },
            ..Default::default()
        };
        assert!(close(o.params().apply([1.0; 3]), [0.5; 3], 1e-3));
        // ファイルが変わったら読み直す
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(&p, "LUT_3D_SIZE 2\n".to_string() + &"1 1 1\n".repeat(8) + "\n").unwrap();
        assert!(close(c.params().apply([0.8, 0.4, 0.2]), [0.85, 0.55, 0.4], 1e-6));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
