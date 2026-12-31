//! 値の動きの曲線を、点と線で直す・なぞって描く部品。オートメーションの段と、ピアノロールの下の欄（ピッチベンド・MIDI CC）で共通。
//!
//! - 点のない所を押すと点ができて、そのまま動かせる。「描く」道具か、ペンでは、なぞった形の曲線になる（Shift で、まっすぐな線）
//! - 描いた線は、手の震えをならしてから、形の変わらない範囲で、できるだけ少ない点にする（あとから、点を動かして直せるように）
//! - 変わるのは、なぞった所だけ。前後に点があれば、そこの線は、描く前と同じ

use crate::parts;
use crate::view::{Snap, Span, snap};
use eframe::egui::{self, Align2, Color32, CursorIcon, Event, FontId, Id, PointerButton, Pos2, Rect, Sense, Shape as Paint, Stroke, pos2};
use lemonteavideo_i18n::tr;
use lemonteavideo_song::edit::MIN_DB;
use lemonteavideo_song::model::{Shape, cut_points, gain_at, value_at};
use lemonteavideo_song::{Point, Tick, TimeMap};
use lemonteavideo_sound::fx::{Param, Scale};
use lemonteavideo_ui::theme::Pal;

/// 点をつかめる距離
const NEAR: f32 = 8.0;
/// 手ぶれ補正の強さ（0〜100）のはじめの値
pub const SMOOTH: f32 = 40.0;

/// 動かせるものの、値の範囲と見せ方
#[derive(Clone, Copy)]
pub enum Range {
    Gain,
    Pan,
    Mute,
    Knob(Param),
    /// 外部のプラグインの値（下・上・段の数。なめらかなら 0）
    Plug(f64, f64, u16),
    /// ピアノロールの下の欄の値（下・上）
    Midi(f64, f64, Midi),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Midi {
    Plain,
    /// 真ん中（0）の近くは、ぴったり 0 に
    Bend,
    /// 踏んでいる・離している
    Pedal,
}

impl Range {
    /// 値 → 縦の位置（0〜1）と、その逆
    pub fn place(&self, v: f64) -> f64 {
        match self {
            Range::Gain => parts::db_place(v),
            Range::Pan => (v + 100.0) / 200.0,
            Range::Mute => 1.0 - v,
            Range::Knob(p) => parts::to_place(p, v),
            Range::Plug(lo, hi, _) | Range::Midi(lo, hi, _) => (v - lo) / (hi - lo).max(1e-12),
        }
        .clamp(0.0, 1.0)
    }

    pub fn value(&self, t: f64) -> f64 {
        let t = t.clamp(0.0, 1.0);
        match self {
            Range::Gain => {
                // 0 dB の近くは、ぴったり 0 に
                if (t - parts::db_place(0.0)).abs() < 0.02 { 0.0 } else { (parts::place_db(t) * 10.0).round() / 10.0 }
            }
            Range::Pan => {
                let v = (t * 200.0 - 100.0).round();
                if v.abs() < 4.0 { 0.0 } else { v }
            }
            Range::Mute => (t < 0.5) as u8 as f64,
            Range::Knob(p) => {
                let v = parts::from_place(p, t);
                if self.stepped() { v.round() } else { v }
            }
            Range::Plug(lo, hi, n) => lo + (hi - lo) * if *n > 0 { (t * *n as f64).round() / *n as f64 } else { t },
            Range::Midi(lo, hi, kind) => {
                let v = lo + (hi - lo) * t;
                match kind {
                    Midi::Plain => v.round(),
                    Midi::Bend if v.abs() < 0.04 * hi => 0.0,
                    Midi::Bend => (v * 1000.0).round() / 1000.0,
                    Midi::Pedal => if t >= 0.5 { *hi } else { *lo },
                }
            }
        }
    }

    /// 段になっているもの（間をつながない）
    pub fn stepped(&self) -> bool {
        match self {
            Range::Mute | Range::Midi(_, _, Midi::Pedal) => true,
            Range::Knob(p) => matches!(p.scale, Scale::Choice(_) | Scale::Switch | Scale::Whole),
            Range::Plug(_, _, n) => *n > 0,
            _ => false,
        }
    }

    pub fn text(&self, v: f64) -> String {
        match self {
            Range::Gain if v <= MIN_DB => "-∞ dB".into(),
            Range::Gain => format!("{v:+.1} dB"),
            Range::Pan => crate::mixer::pan_text(v),
            Range::Mute => if v >= 0.5 { tr!("ミュート") } else { tr!("鳴らす") }.into(),
            Range::Plug(..) => crate::plugs::short(v),
            Range::Knob(p) => match p.scale {
                Scale::Choice(l) => l.get(v.round().max(0.0) as usize).map_or(String::new(), |t| lemonteavideo_i18n::tr(t).to_string()),
                Scale::Switch => if v >= 0.5 { tr!("オン") } else { tr!("オフ") }.into(),
                Scale::Whole => format!("{v:.0} {}", lemonteavideo_i18n::tr(p.unit)).trim_end().into(),
                _ => format!("{v:.*} {}", if v.abs() >= 100.0 { 0 } else if v.abs() >= 10.0 { 1 } else { 2 }, lemonteavideo_i18n::tr(p.unit)).trim_end().into(),
            },
            Range::Midi(_, _, Midi::Bend) => format!("{v:+.2}"),
            Range::Midi(_, _, Midi::Pedal) => if v >= 64.0 { tr!("オン") } else { tr!("オフ") }.into(),
            Range::Midi(..) => format!("{v:.0}"),
        }
    }

    /// 打った文字 → 値（「-6 dB」「左 30」「1200 Hz」など）
    pub fn parse(&self, s: &str) -> Option<f64> {
        if let Range::Gain = self {
            return parts::parse_db(s);
        }
        let back = matches!(self, Range::Pan) && s.contains(['左', 'L', 'l', '왼']);
        let n: String = s.replace('−', "-").chars().skip_while(|c| !c.is_ascii_digit() && *c != '-' && *c != '.').take_while(|c| c.is_ascii_digit() || *c == '-' || *c == '.').collect();
        n.parse::<f64>().ok().map(|v| if back { -v.abs() } else { v })
    }

    /// 打って決められる範囲と、1 画素動かしたときの幅
    pub fn limits(&self) -> (f64, f64, f64) {
        match self {
            Range::Gain => (MIN_DB, 24.0, 0.1),
            Range::Pan => (-100.0, 100.0, 1.0),
            Range::Mute => (0.0, 1.0, 0.1),
            Range::Knob(p) => (p.lo, p.hi, if self.stepped() { 0.1 } else { (p.hi - p.lo) / 500.0 }),
            Range::Plug(lo, hi, _) => (*lo, *hi, (hi - lo) / 500.0),
            Range::Midi(lo, hi, k) => (*lo, *hi, if *k == Midi::Bend { 0.01 } else { 1.0 }),
        }
    }

    /// 点の並びの、`t` での値
    pub fn at(&self, points: &[Point], t: f64) -> Option<f64> {
        match self {
            Range::Gain => gain_at(points, t),
            Range::Knob(p) => p.at(points, t),
            _ => value_at(points, t),
        }
    }

    /// 値 `v` の点（段になっているものは、次の点まで動かさない）
    fn point(&self, at: Tick, v: f64) -> Point {
        Point { at, value: v, shape: if self.stepped() { Shape::Hold } else { Shape::Line } }
    }
}

/// 道具
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    /// 点を打つ・動かす（ペンでは、点のない所からは、なぞって描く）
    Points,
    /// なぞって描く
    Draw,
    /// なぞった所の点を消す
    Erase,
}

/// 曲線を描く所
pub struct Look<'a> {
    pub id: Id,
    /// 段の四角と、見えている所
    pub r: Rect,
    pub body: Rect,
    /// 値の下の端と上の端の、段の中の位置
    pub pad: (f32, f32),
    pub span: Span,
    pub map: &'a TimeMap,
    /// 点の時刻の 0 が、曲のどこか（クリップの頭）と、点を置ける終わり
    pub from: Tick,
    pub end: Option<Tick>,
    pub points: &'a [Point],
    /// 点がないときの値
    pub idle: f64,
    /// 使っているか
    pub on: bool,
    pub ink: Color32,
    /// ふつうの値の線と、塗りの根元（なければ、下の端から）
    pub zero: Option<f64>,
    pub root: Option<f64>,
    pub mode: Mode,
    pub snap: Snap,
}

impl Look<'_> {
    fn x(&self, at: f64) -> f32 {
        self.body.left() + self.span.x(self.from as f64 + at)
    }

    fn t(&self, x: f32) -> f64 {
        let t = (self.span.t(x - self.body.left()) - self.from as f64).max(0.0);
        self.end.map_or(t, |e| t.min(e as f64))
    }

    /// 点を置ける範囲（クリップの頭から終わり）の中か。端の数画素の外までは、中とみなす
    fn inside(&self, x: f32) -> bool {
        x > self.x(0.0) - 4.0 && self.end.is_none_or(|e| x < self.x(e as f64) + 4.0)
    }

    /// `p` のそばの、いちばん近い点
    fn near(&self, range: &Range, p: Pos2) -> Option<usize> {
        let far = |a: &Point| pos2(self.x(a.at as f64), self.y(range.place(a.value))).distance(p);
        self.points.iter().map(far).enumerate().filter(|d| d.1 < NEAR).min_by(|a, b| a.1.total_cmp(&b.1)).map(|d| d.0)
    }

    /// 値の動く高さ（画素）
    fn tall(&self) -> f32 {
        (self.r.height() - self.pad.0 - self.pad.1).max(1.0)
    }

    fn y(&self, place: f64) -> f32 {
        self.r.bottom() - self.pad.0 - place as f32 * self.tall()
    }

    fn place(&self, y: f32) -> f64 {
        (((self.r.bottom() - self.pad.0 - y) / self.tall()) as f64).clamp(0.0, 1.0)
    }

    fn spot(&self, p: Pos2) -> [f64; 2] {
        [self.t(p.x), self.place(p.y)]
    }

    /// 合わせる間隔に合わせた時刻
    fn snapped(&self, t: f64, free: bool) -> Tick {
        let step = if free { 1 } else { self.snap.step(&self.span, self.map, self.from + t as Tick) };
        let at = snap(self.map, self.from as f64 + t, step) - self.from;
        self.end.map_or(at, |e| at.min(e)).max(0)
    }
}

/// つかんでいるもの
pub struct Grab {
    id: Id,
    what: What,
}

enum What {
    /// 点: 始めたときの、ほかの点・動かす点とその番号（今作ったものは None）・つかんだ所・つかんだ所とのずれ・最後に置いた所（動かすまでは None）
    Point { rest: Vec<Point>, point: Point, i: Option<usize>, start: Pos2, off: (f64, f32), last: Option<Point> },
    Trace(Trace),
    /// 消す: 始めたときの点と、なぞった範囲・点を置ける範囲の中を通ったか
    Erase { old: Vec<Point>, from: f64, to: f64, inside: bool },
}

/// 編集の結果。`Live` は途中（`End` まで、取り消しの 1 段になる）
pub enum Act {
    /// この段を押した
    Press,
    Live(Vec<Point>),
    Set(Vec<Point>),
    End,
}

/// なぞっている線
struct Trace {
    /// 描く前の点
    old: Vec<Point>,
    /// なぞった所: [時刻, 縦の位置（0〜1）]。時刻の順。戻ってなぞった所は、上書き
    path: Vec<[f64; 2]>,
    start: Pos2,
    last: [f64; 2],
    moved: bool,
    /// 点を置ける範囲の中を通った
    inside: bool,
}

impl Trace {
    fn new(old: &[Point], start: Pos2, at: [f64; 2]) -> Trace {
        Trace { old: old.to_vec(), path: vec![at], start, last: at, moved: false, inside: true }
    }

    /// 前の所から `to` まで、まっすぐ引く
    fn stroke(&mut self, to: [f64; 2]) {
        let (a, b) = if self.last[0] <= to[0] { (self.last, to) } else { (to, self.last) };
        // 前になぞった線の、この範囲の外は変えない（速く動かすと、点の間が空くので、境目の高さを足しておく）
        const EDGE: f64 = 1e-3;
        if a[0] == b[0] {
            // まっすぐ上下に動いたときは、最後の高さだけ
            let was = self.last[1];
            self.path.retain(|p| p[0] != a[0]);
            let i = self.path.partition_point(|p| p[0] < a[0]);
            let far = |p: Option<&[f64; 2]>| p.is_some_and(|p| (p[0] - a[0]).abs() > 2.0 * EDGE);
            let l = far(self.path.get(i.wrapping_sub(1))).then_some([a[0] - EDGE, was]);
            let r = far(self.path.get(i)).then_some([a[0] + EDGE, was]);
            self.path.splice(i..i, l.into_iter().chain([to]).chain(r));
            self.last = to;
            return;
        }
        let edge = |on: bool, at: f64, new: f64| on.then(|| height(&self.path, at)).filter(|y| (y - new).abs() > 1e-9);
        let left = edge(self.path[0][0] < a[0], a[0], a[1]);
        let right = edge(self.path[self.path.len() - 1][0] > b[0], b[0], b[1]);
        self.path.retain(|p| p[0] < a[0] || p[0] > b[0]);
        let i = self.path.partition_point(|p| p[0] < a[0]);
        let (l, r) = (left.map(|y| [a[0] - EDGE, y]), right.map(|y| [b[0] + EDGE, y]));
        self.path.splice(i..i, l.into_iter().chain([a, b]).chain(r));
        self.last = to;
    }

    /// 始めた所から `to` までの、まっすぐな線だけにする
    fn straight(&mut self, from: [f64; 2], to: [f64; 2]) {
        self.path.clear();
        self.last = from;
        self.path.push(from);
        self.stroke(to);
    }
}

/// `path` の、時刻 `t` での高さ
fn height(path: &[[f64; 2]], t: f64) -> f64 {
    let i = path.partition_point(|p| p[0] <= t);
    match (path.get(i.wrapping_sub(1)), path.get(i)) {
        (Some(a), Some(b)) => a[1] + (b[1] - a[1]) * (t - a[0]) / (b[0] - a[0]).max(1e-9),
        (Some(a), None) | (None, Some(a)) => a[1],
        _ => 0.0,
    }
}

/// なぞった線を、点の並びに。`per` = 1 画素の長さ、`tall` = 縦の画素、`step` = 段になっているものを合わせる間隔
fn traced(path: &[[f64; 2]], range: &Range, per: f64, tall: f64, smooth: f32, step: impl Fn(f64) -> Tick) -> Vec<Point> {
    let (Some(a), Some(b)) = (path.first(), path.last()) else { return vec![] };
    let wide = ((b[0] - a[0]) / per).max(0.0);
    // 1 画素ごと（とても長い線は、もっと粗く）の高さ（画素）
    let n = (wide.ceil() as usize).clamp(1, 6000);
    let dx = wide / n as f64;
    let at = |i: usize| if i == n { b[0] } else { a[0] + i as f64 * dx * per };
    let mut y: Vec<f64> = (0..=n).map(|i| height(path, at(i)) * tall).collect();
    if range.stepped() {
        let mut v: Vec<Point> = Vec::new();
        for (i, y) in y.iter().enumerate() {
            let value = range.value(y / tall);
            if v.last().is_none_or(|p| p.value != value) {
                let t = step(at(i));
                if v.last().is_some_and(|p| p.at >= t) {
                    v.pop();
                }
                if v.last().is_none_or(|p| p.value != value) {
                    v.push(range.point(t, value));
                }
            }
        }
        return v;
    }
    let smooth = smooth.clamp(0.0, 100.0) as f64 / 100.0;
    y = steady(&y, smooth * 20.0 / dx.max(1e-9));
    let keep = simple(&y, dx, 0.5 + smooth);
    let mut v: Vec<Point> = Vec::with_capacity(keep.len());
    for i in keep {
        let p = range.point(at(i).round() as Tick, range.value(y[i] / tall));
        match v.last_mut() {
            Some(q) if q.at == p.at => *q = p,
            _ => v.push(p),
        }
    }
    // 同じ値が続く所の、間の点は要らない
    let mut i = 1;
    while i + 1 < v.len() {
        if v[i - 1].value == v[i].value && v[i].value == v[i + 1].value {
            v.remove(i);
        } else {
            i += 1;
        }
    }
    v
}

/// 手の震えをならす（正規分布の重みの平均。`sigma` = 広がり）。両端は動かさない
fn steady(y: &[f64], sigma: f64) -> Vec<f64> {
    let n = y.len() as i64;
    let r = ((sigma * 3.0).ceil() as i64).min(n * 2);
    if sigma < 0.3 || n < 3 {
        return y.to_vec();
    }
    // 端の外は、端の点をはさんで裏返した形にする（端の高さと傾きが、そのまま残る）
    let get = |i: i64| -> f64 {
        let (first, last) = (y[0], y[n as usize - 1]);
        if i < 0 {
            2.0 * first - y[(-i).min(n - 1) as usize]
        } else if i >= n {
            2.0 * last - y[(2 * (n - 1) - i).max(0) as usize]
        } else {
            y[i as usize]
        }
    };
    let w: Vec<f64> = (0..=r).map(|k| (-0.5 * (k as f64 / sigma).powi(2)).exp()).collect();
    let all = w[0] + 2.0 * w[1..].iter().sum::<f64>();
    (0..n).map(|i| (w[0] * y[i as usize] + (1..=r).map(|k| w[k as usize] * (get(i - k) + get(i + k))).sum::<f64>()) / all).collect()
}

/// まっすぐな線でつないでも、`tol` 画素より離れない点の番号（両端を含む。Ramer–Douglas–Peucker）
fn simple(y: &[f64], dx: f64, tol: f64) -> Vec<usize> {
    let mut keep = vec![false; y.len()];
    (keep[0], keep[y.len() - 1]) = (true, true);
    let mut todo = vec![(0, y.len() - 1)];
    while let Some((a, b)) = todo.pop() {
        if b <= a + 1 {
            continue;
        }
        let (w, h) = ((b - a) as f64 * dx, y[b] - y[a]);
        let len = w.hypot(h).max(1e-9);
        let far = |i: usize| (h * (i - a) as f64 * dx - w * (y[i] - y[a])).abs() / len;
        let (i, d) = (a + 1..b).map(|i| (i, far(i))).max_by(|x, y| x.1.total_cmp(&y.1)).unwrap();
        if d > tol {
            keep[i] = true;
            todo.extend([(a, i), (i, b)]);
        }
    }
    (0..y.len()).filter(|i| keep[*i]).collect()
}

/// 描いた点 `new`（`end` まで）を、描く前の点 `old` に入れる。描いた範囲の外の線は、描く前と同じ
fn join(old: &[Point], new: Vec<Point>, end: Tick, range: &Range, tall: f64) -> Vec<Point> {
    let (Some(a), Some(b)) = (new.first().copied(), new.last().copied()) else { return old.to_vec() };
    let end = end.max(b.at);
    // 段になっているものを、合わせる間隔より短くなぞった: 押しただけのときと同じ
    if range.stepped() && end == a.at {
        return merged(old, b);
    }
    let near = |x: f64, y: f64| (range.place(x) - range.place(y)).abs() * tall < 1.5;
    // 切り口の値は、画面や音と同じ動き方で（音量や、対数のつまみは、値でなく、つまみの位置がまっすぐに動く）
    let cut = |at: Tick| old.iter().find(|p| p.at == at).map(|p| p.value).or_else(|| range.at(old, at as f64));
    let mut v = Vec::new();
    if old.iter().any(|p| p.at < a.at) {
        v = cut_points(old, a.at).0;
        if let (Some(e), Some(c)) = (v.last_mut().filter(|e| e.at == a.at), cut(a.at)) {
            e.value = c;
        }
        // つなぎ目に段差がなければ、つなぎ目の点は要らない
        if v.len() > 1 && v.last().is_some_and(|e| e.at == a.at && near(e.value, a.value)) && v[v.len() - 2].shape == Shape::Line {
            v.pop();
        }
    }
    v.extend(new);
    if old.iter().any(|p| p.at > end) {
        let mut w = cut_points(old, end).1;
        // 描いた終わりと同じ時刻に段差があれば、後ろの側だけ
        let twins = w.iter().filter(|p| p.at == 0).count();
        w.drain(..twins.saturating_sub(1));
        let value = range.at(old, end as f64).unwrap_or(b.value);
        if w.first().is_none_or(|p| p.at > 0) {
            w.insert(0, range.point(0, value));
        } else {
            w[0].value = value;
        }
        // 段になっているものは、隣の値が近くに見えても、別の値
        let same = if range.stepped() { w[0].value == b.value } else { near(w[0].value, b.value) && w.len() > 1 && w[0].shape == Shape::Line };
        if same {
            w.remove(0);
        }
        v.extend(w.into_iter().map(|p| Point { at: p.at + end, ..p }));
    }
    v
}

/// 動かした点を、ほかの点に混ぜる（同じ時刻の点は、置きかえる）
fn merged(rest: &[Point], p: Point) -> Vec<Point> {
    let mut v: Vec<Point> = rest.iter().filter(|x| x.at != p.at).copied().collect();
    let i = v.partition_point(|x| x.at < p.at);
    v.insert(i, p);
    v
}

/// 点 `from`（`rest` に戻すと `i` 番目）を `to` へ動かしたもの。上下だけなら、同じ時刻のほかの点（段差の反対側）は残す。
/// 今作った点（`i` が None）は、いつも、同じ時刻の点と置きかえる（離れたら、その点は戻る）
fn put(rest: &[Point], i: Option<usize>, from: &Point, to: Point) -> Vec<Point> {
    let Some(i) = i.filter(|_| to.at == from.at) else { return merged(rest, to) };
    let mut v = rest.to_vec();
    v.insert(i.min(v.len()), to);
    v
}

/// 線と点を描いて、押す・動かす・なぞる・消すを受ける
pub fn edit(ui: &mut egui::Ui, grab: &mut Option<Grab>, smooth: &mut f32, l: &Look, range: &Range) -> Vec<Act> {
    let mut acts = Vec::new();
    let area = l.r.intersect(l.body);
    let resp = ui.interact(area, l.id, Sense::click_and_drag());
    let hover = ui.ctx().pointer_hover_pos().filter(|p| resp.hovered() && l.r.contains(*p));
    let near = |p: Pos2| l.near(range, p);
    let hot = hover.filter(|_| l.mode == Mode::Points && grab.is_none()).and_then(near);
    paint(ui, l, range, hot);
    let pal = Pal::of(ui);
    let q = ui.painter_at(area);
    let label = |at: f64, place: f64, text: String| q.text(pos2(l.x(at) + 9.0, (l.y(place) - 14.0).clamp(l.r.top() + 1.0, l.r.bottom() - 15.0)), Align2::LEFT_TOP, text, FontId::proportional(11.0), pal.text());
    let (pressed, down, mods, pos, events) = ui.input(|i| (i.pointer.primary_pressed(), i.pointer.primary_down(), i.modifiers, i.pointer.latest_pos(), i.events.clone()));
    if hover.is_some() && grab.is_none() {
        ui.ctx().set_cursor_icon(if hot.is_some() { CursorIcon::Grab } else { CursorIcon::Crosshair });
    }
    if l.mode == Mode::Points && resp.double_clicked() && let Some(i) = hover.and_then(near) {
        let mut v = l.points.to_vec();
        v.remove(i);
        *grab = None;
        return vec![Act::Set(v)];
    }
    if pressed && resp.contains_pointer() && let Some(p) = hover {
        acts.push(Act::Press);
        // ペンは、指やペンの知らせ（Touch）も一緒に届く
        let pen = events.iter().any(|e| matches!(e, Event::Touch { .. }));
        let what = match (l.mode, near(p)) {
            // クリップの外（くり返しの 2 回目からも）では、点を足さない
            (Mode::Points, None) if !pen && !l.inside(p.x) => return acts,
            (Mode::Erase, _) => What::Erase { old: l.points.to_vec(), from: l.t(p.x), to: l.t(p.x), inside: l.inside(p.x) },
            (Mode::Points, Some(i)) => {
                let mut rest = l.points.to_vec();
                let a = rest.remove(i);
                What::Point { rest, point: a, i: Some(i), start: p, off: (a.at as f64 - l.t(p.x), l.y(range.place(a.value)) - p.y), last: None }
            }
            (Mode::Points, None) if !pen => {
                let point = range.point(l.snapped(l.t(p.x), mods.command), range.value(l.place(p.y)));
                acts.push(Act::Live(merged(l.points, point)));
                What::Point { rest: l.points.to_vec(), point, i: None, start: p, off: (0.0, 0.0), last: Some(point) }
            }
            _ => What::Trace(Trace { inside: l.inside(p.x), ..Trace::new(l.points, p, l.spot(p)) }),
        };
        *grab = Some(Grab { id: l.id, what });
    }
    let Some(mut g) = grab.take_if(|g| g.id == l.id) else {
        if let (Some(p), true) = (hot.map(|i| l.points[i]), hover.is_some()) {
            label(p.at as f64, range.place(p.value), range.text(p.value));
        }
        menu(ui, &resp, l, hot, range, smooth, &mut acts);
        return acts;
    };
    match &mut g.what {
        What::Point { rest, point, i, start, off, last } => {
            if let Some(p) = pos.filter(|p| down && (last.is_some() || p.distance(*start) > 3.0)) {
                // Shift で、縦か横だけに
                let (mut a, mut b) = (p.x, p.y);
                if mods.shift {
                    if (a - start.x).abs() > (b - start.y).abs() { b = start.y } else { a = start.x }
                }
                let at = if (a - start.x).abs() < 4.0 { point.at } else { l.snapped((l.t(a) + off.0).max(0.0), mods.command) };
                let to = Point { at, value: if b == start.y { point.value } else { range.value(l.place(b + off.1)) }, ..*point };
                if *last != Some(to) {
                    *last = Some(to);
                    acts.push(Act::Live(put(rest, *i, point, to)));
                }
                ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
                label(to.at as f64, range.place(to.value), format!("{}  {}", l.map.label(l.from + to.at), range.text(to.value)));
            }
        }
        What::Trace(t) => {
            // この間に届いた動きを、全部使う（ペンは、画面の更新より細かく届く）
            let seen = if pressed { events.iter().rposition(|e| matches!(e, Event::PointerButton { pressed: true, button: PointerButton::Primary, .. })).map_or(0, |i| i + 1) } else { 0 };
            let mut way: Vec<Pos2> = events[seen..].iter().filter_map(|e| if let Event::PointerMoved(p) = e { Some(*p) } else { None }).collect();
            if way.is_empty() {
                way.extend(pos.filter(|_| down));
            }
            for p in way {
                if !t.moved && p.distance(t.start) <= 3.0 {
                    continue;
                }
                (t.moved, t.inside) = (true, t.inside || l.inside(p.x));
                if mods.shift { t.straight(l.spot(t.start), l.spot(p)) } else { t.stroke(l.spot(p)) }
            }
            let step = |x: f64| l.snapped(x, mods.command);
            if !t.inside {
                // クリップの外だけ
            } else if t.moved {
                let end = t.path.last().map_or(0, |p| if range.stepped() { step(p[0]) } else { p[0].round() as Tick });
                let new = traced(&t.path, range, l.span.per(), l.tall() as f64, *smooth, step);
                acts.push(Act::Live(join(&t.old, new, end, range, l.tall() as f64)));
                let [at, place] = t.last;
                label(at, place, range.text(range.value(place)));
            } else if !down {
                // 押しただけなら、点を 1 つ
                let [at, place] = t.last;
                acts.push(Act::Live(merged(&t.old, range.point(step(at), range.value(place)))));
            }
        }
        What::Erase { old, from, to, inside } => {
            if let Some(p) = pos {
                let x = l.t(p.x);
                (*from, *to, *inside) = (from.min(x), to.max(x), *inside || l.inside(p.x));
            }
            let edge = 3.0 * l.span.per();
            let v: Vec<Point> = old.iter().filter(|p| !(*from - edge..=*to + edge).contains(&(p.at as f64))).copied().collect();
            // クリップの外だけなら、頭や終わりの点を消さない
            if *inside && v.len() != l.points.len() {
                acts.push(Act::Live(v));
            }
        }
    }
    if down { *grab = Some(g) } else { acts.push(Act::End) }
    acts
}

fn paint(ui: &egui::Ui, l: &Look, range: &Range, hot: Option<usize>) {
    let pal = Pal::of(ui);
    let area = l.r.intersect(l.body);
    let q = ui.painter_at(area);
    let y = |v: f64| l.y(range.place(v));
    if let Some(z) = l.zero {
        q.line_segment([pos2(area.left(), y(z)), pos2(area.right(), y(z))], Stroke::new(1.0, pal.veil(20)));
    }
    let ink = if l.on { pal.fg(l.ink) } else { pal.gray(110) };
    let seen = area.x_range();
    let (first, last) = (l.x(0.0).max(seen.min), l.end.map_or(seen.max, |e| l.x(e as f64).min(seen.max)));
    if l.points.is_empty() {
        // 点がないときは、決めた値の点線
        q.extend(Paint::dashed_line(&[pos2(first, y(l.idle)), pos2(last, y(l.idle))], Stroke::new(1.0, pal.gray(120)), 4.0, 4.0));
        return;
    }
    // 曲がった線も、そのまま鳴る形に（数画素ごとに値を調べる）
    let value = |x: f32| range.at(l.points, l.span.t(x - l.body.left()) - l.from as f64).unwrap_or(l.idle);
    let mut line = Vec::new();
    let mut x = first;
    while x <= last + 3.0 {
        line.push(pos2(x.min(last), y(value(x.min(last)))));
        x += 3.0;
    }
    for p in l.points.iter().filter(|p| (first..=last).contains(&l.x(p.at as f64))) {
        let x = l.x(p.at as f64);
        let i = line.partition_point(|l| l.x < x);
        // 段になる所は、縦の線に
        let before = range.at(l.points, p.at as f64 - 0.5).unwrap_or(p.value);
        line.insert(i, pos2(x, y(p.value)));
        line.insert(i, pos2(x, y(before)));
    }
    let root = l.root.map_or(l.r.bottom() - 4.0, y);
    for w in line.windows(2) {
        q.add(Paint::convex_polygon(vec![w[0], w[1], pos2(w[1].x, root), pos2(w[0].x, root)], parts::alpha(ink, 34), Stroke::NONE));
    }
    q.add(Paint::line(line, Stroke::new(1.5, ink)));
    // なぞって描く間は、点を小さく（線が見えるように）
    let r = if l.mode == Mode::Points { 4.0 } else { 2.0 };
    for (i, p) in l.points.iter().enumerate() {
        let c = pos2(l.x(p.at as f64), y(p.value));
        if seen.contains(c.x) {
            let r = if hot == Some(i) { 5.5 } else { r };
            q.circle_filled(c, r, ink);
            if l.mode == Mode::Points {
                q.circle_stroke(c, r, Stroke::new(1.0, pal.gray(20)));
            }
        }
    }
}

fn menu(ui: &egui::Ui, resp: &egui::Response, l: &Look, hot: Option<usize>, range: &Range, smooth: &mut f32, acts: &mut Vec<Act>) {
    let key = Id::unique("curve-menu");
    if resp.secondary_clicked() {
        // 描く道具のときも、点の上なら、その点の値を打てるように
        let at = ui.ctx().pointer_latest_pos().and_then(|p| l.near(range, p));
        ui.data_mut(|m| m.insert_temp(key, hot.or(at).unwrap_or(usize::MAX)));
    }
    resp.context_menu(|ui| {
        let i = ui.data(|m| m.get_temp::<usize>(key)).unwrap_or(usize::MAX);
        let changed = |i: usize, f: &dyn Fn(&mut Point)| {
            let mut v = l.points.to_vec();
            f(&mut v[i]);
            v
        };
        if let Some(p) = l.points.get(i) {
            // 細かい値は、ここで打つ
            let (lo, hi, speed) = range.limits();
            let mut value = p.value;
            ui.horizontal(|ui| {
                ui.label(tr!("値"));
                let r = *range;
                let d = ui.add(egui::DragValue::new(&mut value).speed(speed).range(lo..=hi).custom_formatter(move |v, _| r.text(v)).custom_parser(move |s| r.parse(s)).update_while_editing(false));
                if d.changed() && value != p.value {
                    acts.push(Act::Live(changed(i, &|p| p.value = if range.stepped() { value.round() } else { value })));
                }
                if d.drag_stopped() || d.lost_focus() {
                    acts.push(Act::End);
                }
            });
            if ui.button(tr!("この点を消す (ダブルクリック)")).clicked() {
                let mut v = l.points.to_vec();
                v.remove(i);
                acts.push(Act::Set(v));
                ui.close();
            }
            if !range.stepped() {
                ui.separator();
                ui.label(egui::RichText::new(tr!("次の点までの動き方")).small().weak());
                for (s, t) in [(Shape::Line, tr!("まっすぐ")), (Shape::Hold, tr!("動かさずに、次の点で切り替える")), (Shape::Curve(0.6), tr!("はじめはゆっくり")), (Shape::Curve(-0.6), tr!("はじめに大きく"))] {
                    let same = match (s, p.shape) { (Shape::Curve(a), Shape::Curve(b)) => (a > 0.0) == (b > 0.0), (a, b) => a == b };
                    if ui.radio(same, t).clicked() {
                        acts.push(Act::Set(changed(i, &|p| p.shape = s)));
                        ui.close();
                    }
                }
            }
            ui.separator();
        }
        if !range.stepped() {
            steady_ui(ui, smooth);
            ui.separator();
        }
        if ui.add_enabled(!l.points.is_empty(), egui::Button::new(tr!("この段の点を全部消す"))).clicked() {
            acts.push(Act::Set(vec![]));
            ui.close();
        }
    });
}

/// 手ぶれ補正の強さ
pub fn steady_ui(ui: &mut egui::Ui, smooth: &mut f32) {
    ui.horizontal(|ui| {
        ui.label(tr!("手ぶれ補正"));
        ui.add(egui::Slider::new(smooth, 0.0..=100.0).fixed_decimals(0)).on_hover_text(tr!("なぞって描いた曲線の、手の震えをならす強さ。0 では、なぞったとおり"));
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use lemonteavideo_song::TICKS;

    const T: f64 = 200.0;
    const GAIN: Range = Range::Gain;
    const CC: Range = Range::Midi(0.0, 127.0, Midi::Plain);

    /// 横 `n` 画素（1 画素 = 100）の線
    fn line(n: usize, f: impl Fn(f64) -> f64) -> Vec<[f64; 2]> {
        let mut t = Trace::new(&[], Pos2::ZERO, [0.0, f(0.0)]);
        (1..=n).for_each(|i| t.stroke([i as f64 * 100.0, f(i as f64 / n as f64)]));
        t.path
    }

    fn plain(p: &[Point]) -> Vec<(Tick, f64)> {
        p.iter().map(|p| (p.at, p.value)).collect()
    }

    /// なぞった形のまま、少ない点になる
    #[test]
    fn a_traced_line_keeps_its_shape_with_few_points() {
        let wave = |x: f64| 0.5 + 0.35 * (x * 9.0).sin();
        let path = line(600, wave);
        let v = traced(&path, &CC, 100.0, T, 0.0, |t| t as Tick);
        assert!((8..60).contains(&v.len()), "{} 個", v.len());
        for i in 0..=600 {
            let y = value_at(&v, i as f64 * 100.0).unwrap() / 127.0;
            assert!((y - wave(i as f64 / 600.0)).abs() * T < 2.0, "{i}: {y}");
        }
        // まっすぐな線は 2 点、動かない線も 2 点
        assert_eq!(plain(&traced(&line(300, |x| x), &CC, 100.0, T, 40.0, |t| t as Tick)), [(0, 0.0), (30000, 127.0)]);
        assert_eq!(plain(&traced(&line(300, |_| 0.5), &CC, 100.0, T, 40.0, |t| t as Tick)).len(), 2);
    }

    /// 手の震えはならすが、両端の高さは変えない
    #[test]
    fn shaking_is_smoothed_but_the_ends_stay() {
        let shaky = |x: f64| (0.2 + 0.6 * x + 0.02 * (x * 600.0 * 0.9).sin()).clamp(0.0, 1.0);
        let path = line(600, shaky);
        let rough = |s: f32| traced(&path, &CC, 100.0, T, s, |t| t as Tick);
        assert!(rough(0.0).len() > 40, "{}", rough(0.0).len());
        let v = rough(40.0);
        assert!(v.len() <= 6, "{:?}", plain(&v));
        assert_eq!((v[0].value, v[v.len() - 1].value), (CC.value(shaky(0.0)), CC.value(shaky(1.0))));
        for i in [100, 300, 500] {
            assert!((value_at(&v, i as f64 * 100.0).unwrap() / 127.0 - (0.2 + 0.6 * i as f64 / 600.0)).abs() < 0.012);
        }
    }

    /// 変わるのは、なぞった所だけ
    #[test]
    fn outside_of_the_stroke_nothing_changes() {
        let old = [Point::new(0, -12.0), Point { at: 10_000, value: 0.0, shape: Shape::Curve(0.6) }, Point::new(40_000, -30.0), Point::new(60_000, 0.0)];
        let new = vec![Point::new(20_000, 6.0), Point::new(25_000, -3.0), Point::new(30_000, 6.0)];
        let v = join(&old, new, 0, &GAIN, T);
        for t in (0..20_000).step_by(500).chain((30_000..70_000).step_by(500)) {
            let (a, b) = (gain_at(&old, t as f64).unwrap(), gain_at(&v, t as f64).unwrap());
            assert!((a - b).abs() < 0.8, "{t}: {a} が {b} に");
        }
        assert_eq!([20_000, 25_000, 29_999].map(|t| gain_at(&v, t as f64).unwrap().round()), [6.0, -3.0, 6.0]);
        // 前後に点がなければ、そのまま（描いた端の値が続く）
        assert_eq!(plain(&join(&[], vec![Point::new(10, 1.0), Point::new(20, 2.0)], 0, &CC, T)), [(10, 1.0), (20, 2.0)]);
        // 段差のないつなぎ目に、余分な点を足さない
        let flat = [Point::new(0, 64.0), Point::new(100_000, 64.0)];
        assert_eq!(plain(&join(&flat, vec![Point::new(10_000, 64.0), Point::new(20_000, 100.0), Point::new(30_000, 64.0)], 0, &CC, T)), [(0, 64.0), (10_000, 64.0), (20_000, 100.0), (30_000, 64.0), (100_000, 64.0)]);
        // 前の点より手前に描いたら、描いた終わりから前の点までは、前と同じ値
        let v = join(&[Point::new(50_000, 20.0)], vec![Point::new(0, 100.0), Point::new(10_000, 100.0)], 0, &CC, T);
        assert_eq!([5_000.0, 10_000.0, 30_000.0, 60_000.0].map(|t| value_at(&v, t).unwrap()), [100.0, 20.0, 20.0, 20.0]);
    }

    /// 音量の -∞ や、対数のつまみでも、なぞった所の外の線は変わらない（つまみの位置がまっすぐに動く）
    #[test]
    fn curves_that_follow_the_knob_keep_their_outside() {
        let cut = lemonteavideo_sound::fx::KINDS.iter().flat_map(|k| k.params).find(|p| matches!(p.scale, Scale::Log) && p.hi / p.lo > 50.0).copied().unwrap();
        for (range, a, b) in [(GAIN, 0.0, MIN_DB), (GAIN, MIN_DB, 6.0), (Range::Knob(cut), cut.hi, cut.lo)] {
            for shape in [Shape::Line, Shape::Curve(0.6)] {
                let old = [Point { at: 0, value: a, shape }, Point::new(160_000, b)];
                let v = join(&old, vec![Point::new(40_000, range.value(0.9)), Point::new(80_000, range.value(0.2))], 0, &range, T);
                for t in (0..40_000).step_by(1000).chain((81_000..160_000).step_by(1000)) {
                    let (x, y) = (range.place(range.at(&old, t as f64).unwrap()), range.place(range.at(&v, t as f64).unwrap()));
                    // 曲がった線の残りは、いちばん近い形の曲がりに置きかえるので、わずかに違う（2% ほど）
                    assert!((x - y).abs() * T < if shape == Shape::Line { 1.0 } else { 5.0 }, "{t}: {x} が {y} に");
                }
            }
        }
        // 段差のある所でちょうど始めて終えても、外の側の値のまま
        let step = [Point::new(0, 10.0), Point::new(100, 20.0), Point::new(100, 90.0), Point::new(200, 50.0), Point::new(200, 0.0), Point::new(300, 30.0)];
        let v = join(&step, vec![Point::new(100, 64.0), Point::new(200, 64.0)], 0, &CC, T);
        assert_eq!([50.0, 99.0, 150.0, 250.0].map(|t| value_at(&v, t).unwrap().round()), [15.0, 20.0, 64.0, 15.0], "{:?}", plain(&v));
    }

    /// 段になっているものは、なぞった範囲の前の点がなくなる。平らになぞっても
    #[test]
    fn steps_are_replaced_as_far_as_the_stroke_goes() {
        let hold = |at: Tick, value: f64| Point { at, value, shape: Shape::Hold };
        let old = [hold(8_000, 1.0), hold(16_000, 0.0)];
        let on = |v: &[Point], t: f64| value_at(v, t).unwrap() > 0.5;
        // 2〜6 拍を、平らにミュート: そこだけが変わる
        let v = join(&old, vec![hold(2_000, 1.0)], 6_000, &Range::Mute, T);
        assert_eq!([3_000.0, 5_999.0, 9_000.0, 17_000.0].map(|t| on(&v, t)), [true, true, true, false], "{:?}", plain(&v));
        // 点の上を、反対の値で: なぞり終わりから先は、前のまま
        let v = join(&old, vec![hold(4_000, 0.0)], 12_000, &Range::Mute, T);
        assert_eq!([5_000.0, 8_500.0, 11_999.0, 12_000.0, 17_000.0].map(|t| on(&v, t)), [false, false, false, true, false], "{:?}", plain(&v));
        // 段の多いものは、隣の値に見えるほど近くても、なぞり終わりから先は、前の値
        let v = join(&[hold(0, 5.0), hold(16_000, 9.0)], vec![hold(4_000, 6.0)], 8_000, &Range::Plug(0.0, 100.0, 100), 48.0);
        assert_eq!([3_000.0, 5_000.0, 8_000.0, 15_000.0, 17_000.0].map(|t| value_at(&v, t).unwrap()), [5.0, 6.0, 5.0, 5.0, 9.0], "{:?}", plain(&v));
        // 合わせる間隔より短くなぞったら、点 1 つ
        assert_eq!(plain(&join(&old, vec![hold(8_000, 0.0)], 8_000, &Range::Mute, T)), [(8_000, 0.0), (16_000, 0.0)]);
    }

    /// 段差の片方を上下に動かしても、反対側は残る。元の値に戻せば、元のとおり
    #[test]
    fn one_side_of_a_step_moves_alone() {
        let old = [Point::new(0, 10.0), Point::new(100, 20.0), Point::new(100, 90.0), Point::new(200, 50.0)];
        let mut rest = old.to_vec();
        let p = rest.remove(1);
        assert_eq!(plain(&put(&rest, Some(1), &p, Point { value: 40.0, ..p })), [(0, 10.0), (100, 40.0), (100, 90.0), (200, 50.0)]);
        assert_eq!(put(&rest, Some(1), &p, p), old);
        assert_eq!(plain(&put(&rest, Some(1), &p, Point { at: 200, ..p })), [(0, 10.0), (100, 90.0), (200, 20.0)]);
    }

    /// 戻ってなぞると、上書きになる
    #[test]
    fn going_back_draws_over() {
        let mut t = Trace::new(&[], Pos2::ZERO, [0.0, 0.0]);
        [[1000.0, 1.0], [500.0, 0.2], [800.0, 0.2]].into_iter().for_each(|p| t.stroke(p));
        assert_eq!([0.0, 250.0, 500.0, 700.0, 800.0].map(|x| (height(&t.path, x) * 100.0).round()), [0.0, 25.0, 20.0, 20.0, 20.0]);
        assert!(t.path.windows(2).all(|w| w[0][0] < w[1][0]), "{:?}", t.path);
        // まっすぐ上下に動かしたら、最後の高さ
        [[800.0, 0.9], [800.0, 0.4]].into_iter().for_each(|p| t.stroke(p));
        assert_eq!([600.0, 800.0, 900.0].map(|x| (height(&t.path, x) * 100.0).round()), [20.0, 40.0, 84.0]);
        assert!(t.path.windows(2).all(|w| w[0][0] < w[1][0]), "{:?}", t.path);
        t.straight([0.0, 0.0], [100.0, 1.0]);
        assert_eq!(t.path, [[0.0, 0.0], [100.0, 1.0]]);
    }

    /// 段になっているものは、値の変わる所だけに、合わせた時刻の点ができる
    #[test]
    fn steps_become_held_points_on_the_grid() {
        let pedal = Range::Midi(0.0, 127.0, Midi::Pedal);
        let path = line(300, |x| if x < 0.34 { 0.1 } else if x < 0.67 { 0.9 } else { 0.1 });
        let v = traced(&path, &pedal, 100.0, T, 40.0, |t| (t / 1000.0).round() as Tick * 1000);
        assert_eq!(plain(&v), [(0, 0.0), (10_000, 127.0), (20_000, 0.0)]);
        assert!(v.iter().all(|p| p.shape == Shape::Hold));
        // とても短い間に行って戻ったら、なかったことに
        let v = traced(&line(300, |x| if (0.5..0.505).contains(&x) { 0.9 } else { 0.1 }), &pedal, 100.0, T, 0.0, |t| (t / 1000.0).round() as Tick * 1000);
        assert_eq!(plain(&v), [(0, 0.0)]);
    }

    /// クリップの中の曲線: 時刻はクリップの頭から、終わりより先には描かない。消す道具は、なぞった所の点だけを消す
    #[test]
    fn a_curve_in_a_clip_starts_at_its_head_and_stops_at_its_end() {
        let map = TimeMap::new(&[lemonteavideo_song::Tempo { at: 0, bpm: 120.0, ramp: false }], &[Default::default()]);
        let ctx = egui::Context::default();
        let r = Rect::from_min_size(pos2(50.0, 20.0), egui::vec2(800.0, 100.0));
        // 1 拍 = 40 画素。クリップは 4 拍目から、8 拍
        let span = Span { left: 0.0, px: 40.0 };
        let (mut grab, mut points, mut time) = (None, Vec::new(), 0.0);
        let mut run = |events: Vec<Event>, mode: Mode, points: &mut Vec<Point>| {
            time += 0.02;
            let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(900.0, 200.0))), time: Some(time), events, focused: true, ..Default::default() };
            let mut acts = vec![];
            ctx.run_ui(input, |ui| {
                let look = Look { id: Id::unique("test"), r, body: r, pad: (3.0, 5.0), span, map: &map, from: 4 * TICKS, end: Some(8 * TICKS), points, idle: 0.0, on: true, ink: Color32::WHITE, zero: None, root: None, mode, snap: Snap::Len(TICKS) };
                acts = edit(ui, &mut grab, &mut 0.0, &look, &CC);
            })
            .textures_delta
            .clear();
            for a in acts {
                if let Act::Live(p) | Act::Set(p) = a {
                    *points = p;
                }
            }
        };
        let at = |beat: f64, v: f64| pos2(50.0 + (4.0 + beat) as f32 * 40.0, 117.0 - v as f32 * 92.0);
        let press = |pos: Pos2, pressed: bool| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Default::default() };
        let mut stroke = |mode: Mode, a: Pos2, b: Pos2, points: &mut Vec<Point>| {
            run(vec![], mode, points);
            run(vec![Event::PointerMoved(a)], mode, points);
            run(vec![press(a, true)], mode, points);
            for i in 1..=20 {
                run(vec![Event::PointerMoved(a + (b - a) * (i as f32 / 20.0))], mode, points);
            }
            run(vec![press(b, false)], mode, points);
            run(vec![], mode, points);
        };
        // 2 拍目から、クリップの終わりの外まで
        stroke(Mode::Draw, at(2.0, 0.0), at(10.0, 1.0), &mut points);
        assert_eq!(points.first().map(|p| (p.at, p.value)), Some((2 * TICKS, 0.0)));
        assert_eq!(points.last().map(|p| p.at), Some(8 * TICKS));
        assert!((value_at(&points, 6.0 * TICKS as f64).unwrap() - 63.5).abs() < 2.0, "{:?}", plain(&points));
        // 点を足して、消す道具でなぞる
        stroke(Mode::Points, at(1.0, 0.5), at(1.0, 0.5), &mut points);
        assert_eq!(points[0].at, TICKS);
        stroke(Mode::Erase, at(1.5, 0.5), at(9.0, 0.1), &mut points);
        assert_eq!(plain(&points), [(TICKS, 64.0)]);
        // クリップの外では、押しても、なぞっても、何も変わらない。外から中へなぞれば、中だけ
        for mode in [Mode::Points, Mode::Draw] {
            stroke(mode, at(9.0, 0.2), at(9.0, 0.2), &mut points);
            stroke(mode, at(9.0, 0.2), at(10.0, 0.9), &mut points);
        }
        assert_eq!(plain(&points), [(TICKS, 64.0)]);
        stroke(Mode::Draw, at(9.0, 1.0), at(6.0, 1.0), &mut points);
        assert_eq!((points[0].at, points.last().map(|p| (p.at, p.value))), (TICKS, Some((8 * TICKS, 127.0))));
        // 消す道具も、外では何もしない。外から中へなぞれば、頭の点も消える
        points = vec![Point::new(0, 10.0), Point::new(4 * TICKS, 20.0), Point::new(8 * TICKS, 30.0)];
        let all = plain(&points);
        stroke(Mode::Erase, at(-1.0, 0.5), at(-1.0, 0.5), &mut points);
        stroke(Mode::Erase, at(9.0, 0.5), at(10.0, 0.5), &mut points);
        assert_eq!(plain(&points), all);
        stroke(Mode::Erase, at(-1.0, 0.5), at(1.0, 0.5), &mut points);
        assert_eq!(plain(&points), all[1..]);
        // 点のない所を押して、横へ動かす: 押した時刻にあった点は、離れると戻る
        stroke(Mode::Points, at(4.2, 0.9), at(6.0, 0.9), &mut points);
        assert_eq!(points.iter().map(|p| p.at).collect::<Vec<_>>(), [4 * TICKS, 6 * TICKS, 8 * TICKS]);
        assert_eq!(points[0].value, 20.0);
        // 点をつかんで、動かして、元の高さに戻す
        points = vec![Point::new(2 * TICKS, 64.0), Point::new(6 * TICKS, 64.0)];
        let (a, b) = (at(2.0, 64.0 / 127.0), at(2.0, 1.0));
        run(vec![Event::PointerMoved(a)], Mode::Points, &mut points);
        run(vec![press(a, true)], Mode::Points, &mut points);
        run(vec![Event::PointerMoved(b)], Mode::Points, &mut points);
        assert_eq!(points[0].value, 127.0);
        run(vec![Event::PointerMoved(a)], Mode::Points, &mut points);
        run(vec![press(a, false)], Mode::Points, &mut points);
        assert_eq!(plain(&points), [(2 * TICKS, 64.0), (6 * TICKS, 64.0)]);
    }

    #[test]
    fn midi_values_have_a_place_and_a_text() {
        let bend = Range::Midi(-1.0, 1.0, Midi::Bend);
        assert_eq!([bend.value(0.5), bend.value(0.51), bend.value(1.0), bend.value(0.25)], [0.0, 0.0, 1.0, -0.5]);
        assert_eq!([CC.value(0.0), CC.value(0.503), CC.value(1.0)], [0.0, 64.0, 127.0]);
        assert_eq!((bend.text(0.5), CC.text(64.2), CC.parse("100"), bend.parse("-0.25")), ("+0.50".into(), "64".into(), Some(100.0), Some(-0.25)));
    }
}
