//! 手で描いた線を作る計算: 手ぶれ補正・入り抜き・筆圧・点の間引き。
//!
//! ポインターを動かした跡（`Raw`）から、線の形（`Pt` の並び）を作る。描いている間も、離したあとも同じ計算なので、離したときに
//! 線が別の形に変わって見えない（変わるのは、終わりの「抜き」だけ）。
//!
//! 手ぶれ補正は 2 つ:
//! - あとから整える: 遅れずに描いて、通ったあとの線を、前後の時刻と混ぜてなめらかにする
//! - ひっぱる: 線の先が、ポインターを追いかける
//!
//! 座標は、描いているシンボルの中のもの。時間は秒、速さは画面の上の長さ（ポイント）で測る（拡大しても描き味が変わらない）

use lemonteavideo_core::animation::Points;

/// ポインターの跡の 1 点
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Raw {
    pub x: f64,
    pub y: f64,
    /// 筆圧 0〜1。マウスなど、筆圧のないものは None
    pub press: Option<f32>,
    /// 時刻（秒）
    pub t: f64,
}

/// 線の 1 点 [x, y, 太さの割合]
pub type Pt = [f64; 3];

/// 線の描き方
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Style {
    /// 手ぶれ補正の強さ 0〜100
    pub smooth: f64,
    /// 補正のしかたが「ひっぱる」か（`false` は「あとから整える」）
    pub pull: bool,
    /// 入り・抜き: 始めと終わりを細くする長さ（線の長さに対する %）
    pub head: f64,
    pub tail: f64,
    /// 速く動かすと細くする強さ 0〜100（筆圧があるときは使わない）
    pub speed: f64,
    /// 太さ
    pub size: f64,
    /// 座標の 1 が、画面で何ポイントか
    pub zoom: f64,
    /// 紙の大きさの倍率（短い辺が 1080 の紙で 1。大きな紙でも、入り抜きが同じに見えるように）
    pub unit: f64,
}

/// 線に沿って並べ直す間隔（秒）
const STEP: f64 = 0.004;
/// 入り・抜きの長さの上限（太さに関係なく、長い線の端だけを細くする。短い辺が 1080 の紙で）
const HEAD_MAX: f64 = 260.0;
const TAIL_MAX: f64 = 340.0;

/// 描いている途中の線
pub struct Trail {
    raw: Vec<Raw>,
    /// 筆圧が 1 度でも届いた（ペンの触れ始めは筆圧がまだないことがあるので、あとから分かる）
    pen: bool,
    /// 「ひっぱる」: 線の先と、通った跡・進めた時刻・速さで決めた太さ
    tip: Pt,
    path: Vec<Pt>,
    at: f64,
    fast: f64,
}

fn mix(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t
}

impl Trail {
    pub fn new(r: Raw) -> Trail {
        let p = [r.x, r.y, r.press.map_or(1.0, f64::from)];
        Trail { raw: vec![r], pen: r.press.is_some(), tip: p, path: vec![p], at: r.t, fast: 1.0 }
    }

    /// 筆圧で太さが変わる線か
    #[cfg(test)]
    fn pen(&self) -> bool {
        self.pen
    }

    fn width(&self, r: &Raw) -> f64 {
        if self.pen { r.press.map_or(0.0, f64::from) } else { 1.0 }
    }

    /// ポインターが動いた
    pub fn push(&mut self, r: Raw, s: &Style) {
        if r.press.is_some() && !self.pen {
            // 触れ始めに筆圧がなかったペン: それまでの所は、力の入っていない所とする
            self.pen = true;
            self.tip[2] = 0.0;
            self.path.iter_mut().for_each(|p| p[2] = 0.0);
        }
        self.raw.push(r);
        self.follow(r.t, s);
    }

    /// 「ひっぱる」: 線の先を、時刻 `now` まで進める（止まっている間も追いつくように、毎フレーム呼ぶ）
    pub fn follow(&mut self, now: f64, s: &Style) {
        let dt = ((now - self.at) * 1000.0).min(60.0);
        if dt <= 0.0 {
            return;
        }
        self.at = now;
        let to = *self.raw.last().expect("始めの点がある");
        let a = if s.smooth > 0.0 { 1.0 - (-dt / (s.smooth * 1.3)).exp() } else { 1.0 };
        let b = 1.0 - (-dt / 28.0f64).exp();
        let [x, y, k] = self.tip;
        let p = [mix(x, to.x, a), mix(y, to.y, a), mix(k, self.width(&to), b)];
        let moved = (p[0] - x).hypot(p[1] - y) * s.zoom;
        if s.speed > 0.0 && !self.pen {
            self.fast += (thinner(moved / dt, s.speed) - self.fast) * 0.25;
        }
        self.tip = p;
        let last = self.path[self.path.len() - 1];
        if (p[0] - last[0]).hypot(p[1] - last[1]) * s.zoom > 0.35 {
            self.path.push([p[0], p[1], p[2] * self.fast]);
        }
    }

    /// 離した: 「ひっぱる」は、ポインターの所まで追いつかせる
    pub fn finish(&mut self, s: &Style) {
        let to = *self.raw.last().expect("始めの点がある");
        for _ in 0..200 {
            if (to.x - self.tip[0]).hypot(to.y - self.tip[1]) * s.zoom <= 0.25 {
                break;
            }
            self.follow(self.at + 0.008, s);
        }
    }

    /// 今の線の形。`done` は離したあと（終わりを細くする）
    pub fn shape(&self, s: &Style, done: bool) -> Vec<Pt> {
        let pts = if s.pull {
            let mut v = self.path.clone();
            v.push([self.tip[0], self.tip[1], self.path[self.path.len() - 1][2]]);
            v
        } else {
            self.settle(s)
        };
        taper(pts, s, done)
    }

    /// 始めの点から今の点までの、まっすぐな線（太さは、一番強く押した筆圧）
    pub fn straight(&self, s: &Style, done: bool) -> Vec<Pt> {
        let w = self.raw.iter().map(|r| self.width(r)).fold(0.0, f64::max).max(0.05);
        let (a, b) = (self.raw[0], self.raw[self.raw.len() - 1]);
        taper(finer(&[[a.x, a.y, w], [b.x, b.y, w]], (s.size * 0.7).max(4.0 / s.zoom.max(0.01))), s, done)
    }

    /// 「あとから整える」: 跡を同じ時間の間隔に並べ直し、前後の時刻と混ぜる（両端は動かさない）。止まっていた時間は短く数える。
    /// 途中までの結果は、続きを描いても変わらない（描いている間は、変わった所だけを描き直せる）
    fn settle(&self, s: &Style) -> Vec<Pt> {
        let raw: Vec<Pt> = self.raw.iter().map(|r| [r.x, r.y, self.width(r)]).collect();
        if raw.len() < 3 {
            return raw;
        }
        let mut at = Vec::with_capacity(raw.len());
        at.push(0.0);
        for w in self.raw.windows(2) {
            at.push(at[at.len() - 1] + (w[1].t - w[0].t).clamp(0.0005, 0.04));
        }
        let end = at[at.len() - 1];
        let n = ((end / STEP).ceil() as usize).max(2);
        let mut even: Vec<Pt> = Vec::with_capacity(n + 1);
        let mut j = 0;
        for i in 0..=n {
            let t = if i == n { end } else { i as f64 * STEP };
            while j + 2 < raw.len() && at[j + 1] < t {
                j += 1;
            }
            let u = ((t - at[j]) / (at[j + 1] - at[j])).clamp(0.0, 1.0);
            even.push(std::array::from_fn(|k| mix(raw[j][k], raw[j + 1][k], u)));
        }
        steady(&mut even, s.smooth * 0.00106);
        blur(&mut even, 0.022, &[2]);
        if s.speed > 0.0 && !self.pen {
            let mut f = 1.0;
            for i in 1..even.len() {
                let v = (even[i][0] - even[i - 1][0]).hypot(even[i][1] - even[i - 1][1]) * s.zoom / (STEP * 1000.0);
                f += (thinner(v, s.speed) - f) * 0.12;
                even[i][2] *= f;
            }
        }
        even.iter_mut().for_each(|p| p[2] = p[2].max(0.02));
        even
    }
}

/// 速さ `v`（画面の 1 ミリ秒あたりのポイント）で動かしたときの太さの割合
fn thinner(v: f64, speed: f64) -> f64 {
    (1.0 - v * speed / 110.0).clamp(0.25, 1.0)
}

/// 揺れをならす。ただ前後と混ぜる（`blur`）だけだと、速く描いた曲線が内側に縮む（直径を 0.35 秒で描いた丸で 16%）。
/// 混ぜて失った分を、もう一度混ぜたものから見積もって戻す（1 - (1 - 混ぜる)³）と、同じだけ揺れを抑えて、縮みは 2% ほどになる
fn steady(p: &mut [Pt], sec: f64) {
    let mut one = p.to_vec();
    blur(&mut one, sec, &[0, 1]);
    let mut two = one.clone();
    blur(&mut two, sec, &[0, 1]);
    let mut three = two.clone();
    blur(&mut three, sec, &[0, 1]);
    for (i, p) in p.iter_mut().enumerate() {
        for k in 0..2 {
            p[k] = 3.0 * one[i][k] - 3.0 * two[i][k] + three[i][k];
        }
    }
}

/// 時間の幅 `sec`（標準偏差）で前後と混ぜる。端の外は、端の点で折り返した形とみなすので、両端は動かない
fn blur(p: &mut [Pt], sec: f64, which: &[usize]) {
    let s = sec / STEP;
    if s < 0.3 {
        return;
    }
    let r = (s * 3.0).ceil() as isize;
    let w: Vec<f64> = (0..=r).map(|i| (-((i * i) as f64) / (2.0 * s * s)).exp()).collect();
    let all = w[0] + 2.0 * w[1..].iter().sum::<f64>();
    let a = p.to_vec();
    let n = a.len() as isize - 1;
    let get = |i: isize, k: usize| {
        if i < 0 {
            2.0 * a[0][k] - a[(-i).min(n) as usize][k]
        } else if i > n {
            2.0 * a[n as usize][k] - a[(2 * n - i).max(0) as usize][k]
        } else {
            a[i as usize][k]
        }
    };
    for i in 0..=n {
        for &k in which {
            let v = w[0] * a[i as usize][k] + (1..=r).map(|j| (get(i - j, k) + get(i + j, k)) * w[j as usize]).sum::<f64>();
            p[i as usize][k] = v / all;
        }
    }
}

/// 入り・抜き。太さより短い線（点を打ったとき）は細くしない
fn taper(mut p: Vec<Pt>, s: &Style, done: bool) -> Vec<Pt> {
    let mut at = Vec::with_capacity(p.len());
    at.push(0.0);
    for w in p.windows(2) {
        at.push(at[at.len() - 1] + (w[1][0] - w[0][0]).hypot(w[1][1] - w[0][1]));
    }
    let all: f64 = at[at.len() - 1];
    // 点を打っただけなら丸い点に、長くなるにつれて入り抜きを付ける
    let k = (all / s.size.max(0.1) - 0.5).clamp(0.0, 1.0);
    let (a, b) = ((all * s.head / 100.0).min(HEAD_MAX * s.unit), if done { (all * s.tail / 100.0).min(TAIL_MAX * s.unit) } else { 0.0 });
    let up = |d: f64, len: f64| {
        if len <= 0.0 {
            return 1.0;
        }
        mix(1.0, 0.06 + 0.94 * ((d / len).clamp(0.0, 1.0) * std::f64::consts::FRAC_PI_2).sin(), k)
    };
    for (p, d) in p.iter_mut().zip(at) {
        p[2] *= up(d, a) * up(all - d, b);
    }
    p
}

/// 点で描いた線（クリックで置いた点を、なめらかにつなぐ）の形
pub fn points(p: &[[f64; 2]], s: &Style) -> Vec<Pt> {
    // 細くする所が点と点の間に入るように、曲線の上に点を足してから入り抜きを付ける
    let v: Vec<Pt> = p.iter().map(|p| [p[0], p[1], 1.0]).collect();
    taper(finer(&v, (s.size * 0.7).max(4.0 / s.zoom.max(0.01))), s, true)
}

/// 点を通るなめらかな曲線（描くときと同じ）の上に、`gap` より間が空かないように点を足す
pub fn finer(p: &[Pt], gap: f64) -> Vec<Pt> {
    let Some(first) = p.first() else { return Vec::new() };
    let mut out = vec![*first];
    for i in 0..p.len() - 1 {
        let (b, c) = (p[i], p[i + 1]);
        let [_, c1, c2, _] = curve(p, i);
        let n = (((c[0] - b[0]).hypot(c[1] - b[1]) / gap).ceil() as usize).clamp(1, 200);
        for k in 1..=n {
            let t = k as f64 / n as f64;
            let u = 1.0 - t;
            let q = |j: usize| u * u * u * b[j] + 3.0 * u * u * t * c1[j] + 3.0 * u * t * t * c2[j] + t * t * t * c[j];
            out.push(if k == n { c } else { [q(0), q(1), mix(b[2], c[2], t)] });
        }
    }
    out
}

/// 点 `i` と次の点の間の曲線の、4 つの制御点（`render` の `vector::stroke` と同じ Catmull-Rom）
pub fn curve(p: &[Pt], i: usize) -> [[f64; 2]; 4] {
    let at = |k: isize| { let q = p[k.clamp(0, p.len() as isize - 1) as usize]; [q[0], q[1]] };
    let i = i as isize;
    span(at(i - 1), at(i), at(i + 1), at(i + 2))
}

/// 前後の点が `a`・`d` のときの、`b` から `c` への曲線の制御点。`a` = `b`（`c` = `d`）なら、そこは曲線の端
pub fn span(a: [f64; 2], b: [f64; 2], c: [f64; 2], d: [f64; 2]) -> [[f64; 2]; 4] {
    let gap = |u: [f64; 2], v: [f64; 2]| (v[0] - u[0]).hypot(v[1] - u[1]).sqrt();
    let (d1, d2, d3) = (gap(a, b), gap(b, c), gap(c, d));
    let mid = |near: [f64; 2], far: [f64; 2], back: [f64; 2], da: f64, db: f64| std::array::from_fn(|k| (da * da * far[k] - db * db * back[k] + (2.0 * da * da + 3.0 * da * db + db * db) * near[k]) / (3.0 * da * (da + db)));
    let c1 = if d1 > 1e-3 && d2 > 1e-3 { mid(b, c, a, d1, d2) } else { b };
    let c2 = if d3 > 1e-3 && d2 > 1e-3 { mid(c, b, d, d3, d2) } else { c };
    [b, c1, c2, c]
}

/// 形の変わらない点を省く。`tol` は許すずれ（座標）、`size` は太さ（太さの違いも見る）
pub fn thin(p: &[Pt], tol: f64, size: f64) -> Vec<Pt> {
    if p.len() < 3 {
        return p.to_vec();
    }
    let mut keep = vec![false; p.len()];
    keep[0] = true;
    keep[p.len() - 1] = true;
    let mut todo = vec![(0, p.len() - 1)];
    while let Some((a, b)) = todo.pop() {
        let ([ax, ay, ak], [bx, by, bk]) = (p[a], p[b]);
        let len2 = ((bx - ax).powi(2) + (by - ay).powi(2)).max(1e-12);
        let (mut far, mut at) = (tol, None);
        for (i, q) in p.iter().enumerate().take(b).skip(a + 1) {
            let t = (((q[0] - ax) * (bx - ax) + (q[1] - ay) * (by - ay)) / len2).clamp(0.0, 1.0);
            let d = (q[0] - mix(ax, bx, t)).hypot(q[1] - mix(ay, by, t)).max((q[2] - mix(ak, bk, t)).abs() * size * 0.35);
            if d > far {
                (far, at) = (d, Some(i));
            }
        }
        if let Some(i) = at {
            keep[i] = true;
            todo.extend([(a, i), (i, b)]);
        }
    }
    p.iter().zip(keep).filter(|(_, k)| *k).map(|(p, _)| *p).collect()
}

/// 保存する点: 省ける点を省く。全体が太さの 1/8 より短ければ、1 つの点（丸い点）にする
pub fn finished(p: &[Pt], s: &Style) -> Points {
    let len: f64 = p.windows(2).map(|w| (w[1][0] - w[0][0]).hypot(w[1][1] - w[0][1])).sum();
    if len < (s.size / 8.0).max(0.02) {
        let w = p.iter().map(|q| q[2]).fold(0.0, f64::max);
        return Points::new([[p[0][0], p[0][1], w.max(0.05)]]);
    }
    Points::new(thin(p, (0.3 / s.zoom.max(0.01)).clamp(0.02, 1.0), s.size))
}

/// 描いている間に見せる点: 画面で `STEP` ごとの点が細かすぎる所を省く（前から順に決めるので、続きを描いても前の所は変わらない）
pub fn shown(p: &[Pt], s: &Style) -> Points {
    let near = 0.4 / s.zoom.max(0.01);
    let mut out: Vec<Pt> = Vec::with_capacity(p.len());
    for (i, q) in p.iter().enumerate() {
        let far = out.last().is_none_or(|l| (q[0] - l[0]).hypot(q[1] - l[1]) > near || (q[2] - l[2]).abs() * s.size * s.zoom > 0.3);
        if far || i + 1 == p.len() {
            out.push(*q);
        }
    }
    Points::new(out)
}

/// 線 `a` を `b` に描き替えるとき、描き直す範囲 [左, 上, 右, 下]（座標）。変わった所だけ
pub fn changed(a: &[[f32; 3]], b: &[[f32; 3]], size: f64, zoom: f64) -> Vec<[f64; 4]> {
    let near = 0.02 / zoom.max(0.01);
    let same = |p: &[f32; 3], q: &[f32; 3]| (p[0] - q[0]).abs() as f64 <= near && (p[1] - q[1]).abs() as f64 <= near && (p[2] - q[2]).abs() as f64 * size * zoom <= 0.12;
    let n = a.len().min(b.len());
    // 変わった点の番号の範囲。間が少しだけ空いたものはつなぐ
    let mut runs: Vec<(usize, usize)> = Vec::new();
    let mut note = |i: usize, j: usize| match runs.last_mut() {
        Some(r) if i <= r.1 + 12 => r.1 = j,
        _ => runs.push((i, j)),
    };
    for i in 0..n {
        if !same(&a[i], &b[i]) {
            note(i, i);
        }
    }
    if a.len() != b.len() {
        note(n.saturating_sub(1), a.len().max(b.len()));
    }
    runs.into_iter()
        .filter_map(|(i, j)| {
            // 曲線の形は、前後 2 つの点で決まる
            let (i, j) = (i.saturating_sub(2), j + 3);
            let mut r = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
            for p in [a, b].into_iter().flat_map(|v| v.get(i.min(v.len())..j.min(v.len())).unwrap_or(&[])) {
                let w = p[2] as f64 * size / 2.0;
                let (x, y) = (p[0] as f64, p[1] as f64);
                r = [r[0].min(x - w), r[1].min(y - w), r[2].max(x + w), r[3].max(y + w)];
            }
            // 点と点の間で、曲線が少し外へふくらむ分
            let grow = ((r[2] - r[0]).max(r[3] - r[1]) * 0.02).min(8.0 / zoom.max(0.01)) + 2.0 / zoom.max(0.01);
            (r[0] <= r[2]).then(|| [r[0] - grow, r[1] - grow, r[2] + grow, r[3] + grow])
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: Style = Style { smooth: 40.0, pull: false, head: 25.0, tail: 35.0, speed: 0.0, size: 12.0, zoom: 1.0, unit: 1.0 };

    /// 右へ進みながら、上下に細かく揺れる線（1 秒に 1000 進む。揺れは `amp`、25 Hz）
    fn shaky(s: &Style, amp: f64, press: Option<f32>, n: usize) -> Trail {
        let at = |i: usize| Raw { x: 100.0 + i as f64 * 8.0, y: 500.0 + amp * (i as f64 * 0.008 * 25.0 * std::f64::consts::TAU).sin(), press, t: i as f64 * 0.008 };
        let mut t = Trail::new(at(0));
        (1..n).for_each(|i| t.push(at(i), s));
        t
    }

    fn sway(p: &[Pt]) -> f64 {
        p.iter().filter(|p| p[0] > 300.0 && p[0] < 700.0).map(|p| (p[1] - 500.0).abs()).fold(0.0, f64::max)
    }

    #[test]
    fn shaking_is_smoothed_without_lag() {
        for pull in [false, true] {
            let s = Style { pull, ..S };
            let raw = Style { smooth: 0.0, ..s };
            let mut t = shaky(&s, 6.0, None, 101);
            let mut r = shaky(&raw, 6.0, None, 101);
            assert!(sway(&r.shape(&raw, false)) > 5.0, "補正なしは、揺れが残る");
            assert!(sway(&t.shape(&s, false)) < 1.0, "揺れが小さくなる: {}", sway(&t.shape(&s, false)));
            // 描いている間: 「あとから整える」は、線の先がいつもポインターの所にある
            let tip = *t.shape(&s, false).last().unwrap();
            assert_eq!((tip[0] - 900.0).abs() < 1e-6, !pull, "{tip:?}");
            t.finish(&s);
            r.finish(&raw);
            let tip = *t.shape(&s, true).last().unwrap();
            assert!((tip[0] - 900.0).abs() < 0.3, "離すと、ポインターの所まで来る: {tip:?}");
            let head = t.shape(&s, true)[0];
            assert!((head[0] - 100.0).abs() < 1e-6 && (head[1] - 500.0).abs() < 1e-6);
        }
    }

    /// 速く描いた丸が縮まず、手の震え（8 Hz）は小さくなる
    #[test]
    fn fast_circles_keep_their_size() {
        let s = Style { head: 0.0, tail: 0.0, ..S };
        let draw = |secs: f64, shake: f64| {
            let at = |i: usize| { let t = i as f64 * 0.006; let (a, r) = (t / secs * std::f64::consts::TAU, 200.0 + shake * (t * 8.0 * std::f64::consts::TAU).sin()); Raw { x: r * a.cos(), y: r * a.sin(), press: None, t } };
            let mut tr = Trail::new(at(0));
            (1..(secs * 2.0 / 0.006) as usize).for_each(|i| tr.push(at(i), &s));
            let p = tr.shape(&s, true);
            let mid = &p[p.len() / 4..p.len() * 3 / 4];
            let r: Vec<f64> = mid.iter().map(|p| p[0].hypot(p[1])).collect();
            (r.iter().sum::<f64>() / r.len() as f64, r.iter().fold(0.0f64, |m, v| m.max(*v)) - r.iter().fold(f64::MAX, |m, v| m.min(*v)))
        };
        let (r, _) = draw(0.4, 0.0);
        assert!(r > 194.0 && r < 202.0, "0.4 秒で 1 周: 半径 {r}");
        let (r, wide) = draw(1.5, 6.0);
        assert!(r > 199.0 && wide < 5.0, "半径 {r} 震え {wide} (描いたのは 12)");
    }

    #[test]
    fn ends_get_thin_but_dots_stay_round() {
        let p = shaky(&S, 0.0, None, 101).shape(&S, true);
        let mid = p.iter().find(|p| p[0] > 480.0).unwrap()[2];
        assert!(p[0][2] < 0.1 && p[p.len() - 1][2] < 0.1 && mid > 0.98, "{} {mid} {}", p[0][2], p[p.len() - 1][2]);
        // 描いている間は、先はまだ細くしない
        assert!(shaky(&S, 0.0, None, 101).shape(&S, false).last().unwrap()[2] > 0.98);
        // 押してすぐ離したものは、太さいっぱいの丸い点
        let mut t = Trail::new(Raw { x: 5.0, y: 6.0, press: None, t: 0.0 });
        t.push(Raw { x: 5.2, y: 6.0, press: None, t: 0.01 }, &S);
        let q = finished(&t.shape(&S, true), &S);
        assert_eq!(q.len(), 1);
        assert!((q[0][2] - 1.0).abs() < 1e-3, "{q:?}");
    }

    #[test]
    fn pressure_sets_the_width() {
        let flat = Style { head: 0.0, tail: 0.0, ..S };
        for pull in [false, true] {
            let s = Style { pull, ..flat };
            let t = shaky(&s, 0.0, Some(0.4), 101);
            assert!(t.pen());
            assert!(t.shape(&s, true).iter().skip(1).all(|p| (p[2] - 0.4).abs() < 0.02));
            // 触れ始めに筆圧のないペン: 始めが太い塊にならない
            let mut t = Trail::new(Raw { x: 100.0, y: 500.0, press: None, t: 0.0 });
            for i in 1..60 {
                t.push(Raw { x: 100.0 + i as f64 * 8.0, y: 500.0, press: (i > 2).then_some(0.5), t: i as f64 * 0.008 }, &s);
            }
            let p = t.shape(&s, true);
            assert!(p[0][2] < 0.2, "{:?}", &p[..3]);
            assert!((p[p.len() / 2][2] - 0.5).abs() < 0.03);
        }
    }

    #[test]
    fn fast_strokes_get_thin() {
        let s = Style { speed: 60.0, head: 0.0, tail: 0.0, ..S };
        let slow = Style { zoom: 0.05, ..s };
        let (f, l) = (shaky(&s, 0.0, None, 101).shape(&s, true), shaky(&slow, 0.0, None, 101).shape(&slow, true));
        assert!(f[f.len() / 2][2] < 0.6 && l[l.len() / 2][2] > 0.9, "{} {}", f[f.len() / 2][2], l[l.len() / 2][2]);
    }

    #[test]
    fn thinning_keeps_the_shape() {
        // 大きくうねる線（手で描く速さの曲がり方）
        let mut t = Trail::new(Raw { x: 100.0, y: 500.0, press: None, t: 0.0 });
        (1..=150).for_each(|i| t.push(Raw { x: 100.0 + i as f64 * 5.0, y: 500.0 + 80.0 * (i as f64 * 0.09).sin(), press: None, t: i as f64 * 0.008 }, &S));
        let p = t.shape(&S, true);
        let q = thin(&p, 0.3, 12.0);
        assert!(q.len() < p.len() / 3, "{} → {}", p.len(), q.len());
        // 省いたあとの曲線から、元の点が離れない
        let fine = finer(&q, 0.5);
        for a in &p {
            let d = fine.iter().map(|b| (a[0] - b[0]).hypot(a[1] - b[1])).fold(f64::MAX, f64::min);
            assert!(d < 0.6, "{a:?} が {d} 離れた");
        }
    }

    /// 続きを描いても、前の所は変わらない（変わった所だけを描き直す範囲が、小さいまま）
    #[test]
    fn only_the_end_changes_while_drawing() {
        let s = Style { head: 0.0, ..S };
        let (a, b) = (shaky(&s, 6.0, None, 300), shaky(&s, 6.0, None, 302));
        let (a, b) = (shown(&a.shape(&s, false), &s), shown(&b.shape(&s, false), &s));
        let r = changed(&a, &b, s.size, 1.0);
        assert_eq!(r.len(), 1, "{r:?}");
        assert!(r[0][0] > 100.0 + 299.0 * 8.0 - 320.0 && r[0][2] > 100.0 + 301.0 * 8.0, "{r:?}");
        // 入りのある線は、始めの所の太さも変わる。どちらの範囲も、変わった点を含む
        let (a, b) = (shaky(&S, 6.0, None, 80), shaky(&S, 6.0, None, 82));
        let (a, b) = (shown(&a.shape(&S, false), &S), shown(&b.shape(&S, false), &S));
        let r = changed(&a, &b, S.size, 1.0);
        for (p, q) in a.iter().zip(b.iter()) {
            let moved = (p[0] - q[0]).abs() > 0.05 || (p[1] - q[1]).abs() > 0.05 || (p[2] - q[2]).abs() > 0.02;
            assert!(!moved || r.iter().any(|r| r[0] <= p[0] as f64 && p[0] as f64 <= r[2]), "{p:?} {q:?} {r:?}");
        }
        assert!(changed(&a, &a, 12.0, 1.0).is_empty());
    }

    #[test]
    fn clicked_points_become_a_curve() {
        let s = Style { zoom: 0.5, ..S };
        let p = points(&[[0.0, 0.0], [100.0, 80.0], [200.0, 0.0]], &s);
        assert!(p.len() > 20 && p[0][2] < 0.1 && p[p.len() - 1][2] < 0.1);
        for q in [[0.0, 0.0], [100.0, 80.0], [200.0, 0.0]] {
            assert!(p.iter().any(|p| (p[0] - q[0]).hypot(p[1] - q[1]) < 1e-9), "置いた点を通る: {q:?}");
        }
    }

    /// 大きな紙（4 倍の座標）に同じ絵を描くと、入り抜きも 4 倍の長さになる
    #[test]
    fn tapers_grow_with_the_paper() {
        let ends = |unit: f64| {
            let s = Style { size: 12.0 * unit, zoom: 1.0 / unit, unit, ..S };
            let p = points(&[[0.0, 0.0], [1000.0 * unit, 0.0], [2000.0 * unit, 0.0]], &s);
            // 太さが 0.9 になる所（始めと終わりから）
            let head = p.iter().find(|p| p[2] > 0.9).unwrap()[0] / unit;
            (head, 2000.0 - p.iter().rfind(|p| p[2] > 0.9).unwrap()[0] / unit)
        };
        let (a, b) = (ends(1.0), ends(4.0));
        assert!((a.0 - b.0).abs() < 12.0 && (a.1 - b.1).abs() < 12.0 && a.0 > 100.0, "{a:?} {b:?}");
    }
}
