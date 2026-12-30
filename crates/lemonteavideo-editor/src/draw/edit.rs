//! コマ・レイヤー・部品の操作を、編集コマンドにする（`Doc::apply_batch` で当てると、1 回の「元に戻す」で戻る）。

use lemonteavideo_core::animation::{AnimLayer, Animation, Cel, Item, Items, Mat, Play, Shape, Symbol, Tween, geom};
use lemonteavideo_core::command::Command;
use std::borrow::Cow;

/// 今いる所
#[derive(Clone, Copy)]
pub struct At<'a> {
    pub a: &'a Animation,
    pub s: &'a Symbol,
    /// レイヤーの番号
    pub l: usize,
    /// フレーム
    pub f: u32,
}

impl<'a> At<'a> {
    pub fn layer(&self) -> &'a AnimLayer {
        &self.s.layers[self.l]
    }

    /// 今のフレームに見えている絵の番号
    pub fn cel_no(&self) -> Option<usize> {
        self.layer().cel_at(self.f as f64)
    }

    pub fn cel(&self) -> Option<&'a Cel> {
        self.cel_no().map(|i| &self.layer().cels[i])
    }

    /// 補間の途中のフレームか（見えている形は、どの絵にも入っていない）
    pub fn between(&self) -> bool {
        self.cel().is_some_and(|c| c.tween.is_some() && self.f > c.at) && self.cel_no().is_some_and(|i| self.layer().cels.get(i + 1).is_some())
    }

    /// 今のフレームに見えているもの（補間の途中なら、間の形）。並びは、今の絵の中と同じ
    pub fn now(&self) -> Cow<'a, [Item]> {
        if self.between() { self.a.items_at(&self.s.id, self.l, self.f as f64).into() } else { self.cel().map_or(&[][..], |c| &c.items[..]).into() }
    }

    /// `now` を変えたものを、今のフレームに当てる（補間の途中なら、その場に絵を作って）
    pub fn set_now(&self, items: Vec<Item>) -> Vec<Command> {
        if !self.between() {
            return vec![self.set_items(items)];
        }
        let mut c = next(self, true, 1).0;
        c.push(self.set_cel(self.f, Some(items.into()), None));
        c
    }

    /// 絵 `i` の終わり（次の絵の始まりか、シンボルの終わり）
    pub fn end(&self, i: usize) -> u32 {
        self.layer().cels.get(i + 1).map_or(self.s.length, |n| n.at)
    }

    pub fn set_cel(&self, at: u32, items: Option<Items>, tween: Option<Option<Tween>>) -> Command {
        Command::SetCel { animation_id: self.a.id.clone(), symbol_id: Some(self.s.id.clone()), layer_id: self.layer().id.clone(), at, items, tween }
    }

    /// 今の絵の中身を替える。今のフレームに絵がなければ、ここに作る
    pub fn set_items(&self, items: Vec<Item>) -> Command {
        self.set_cel(self.cel().map_or(self.f, |c| c.at), Some(items.into()), None)
    }

    fn length(&self, n: u32) -> Command {
        set_symbol(self.a, &self.s.id, None, Some(n))
    }

    fn set_cels(&self, cels: Vec<Cel>) -> Command {
        layer(self.a, self.s, Some(&self.layer().id), |c| c.cels = Some(cels))
    }
}

pub fn set_symbol(a: &Animation, id: &str, name: Option<String>, length: Option<u32>) -> Command {
    Command::SetSymbol { animation_id: a.id.clone(), symbol_id: Some(id.into()), name, length, layers: None }
}

/// `SetLayer` の中身（書いた項目だけを変える）
#[derive(Default)]
pub struct Change {
    pub name: Option<String>,
    pub cels: Option<Vec<Cel>>,
    pub opacity: Option<f64>,
    pub blend: Option<lemonteavideo_core::effects::BlendMode>,
    pub mask: Option<String>,
    pub mask_invert: Option<bool>,
    pub hidden: Option<bool>,
    pub locked: Option<bool>,
    pub below: Option<String>,
}

/// レイヤー `id` を変える（None は新しいレイヤー）
pub fn layer(a: &Animation, s: &Symbol, id: Option<&str>, f: impl FnOnce(&mut Change)) -> Command {
    let mut c = Change::default();
    f(&mut c);
    Command::SetLayer {
        animation_id: a.id.clone(),
        symbol_id: Some(s.id.clone()),
        layer_id: id.map(Into::into),
        name: c.name,
        cels: c.cels,
        opacity: c.opacity,
        blend: c.blend,
        mask: c.mask,
        mask_invert: c.mask_invert,
        hidden: c.hidden,
        locked: c.locked,
        below: c.below,
    }
}

/// 次の絵へ（F6・F7）。`copy` は今の絵を写し、そうでなければ白紙。戻り値は、するコマンドと移る先のフレーム。
///
/// 今のフレームが絵の始まりなら `step` フレーム先に、絵の途中ならその場に作る（始めの絵と、離れた所の絵を先に決めて、間を補間で
/// 動かすとき）。補間の途中なら、その間の形を写す。そこまでにもう次の絵があれば、そこへ移るだけ
pub fn next(at: &At, copy: bool, step: u32) -> (Vec<Command>, u32) {
    let step = step.max(1);
    let Some(c) = at.cel() else {
        // まだ絵がない所: ここに白紙を作る
        return (vec![at.set_cel(at.f, Some(Items::default()), None)], at.f);
    };
    let to = if at.f > c.at { at.f } else { c.at + step };
    let after = at.cel_no().and_then(|i| at.layer().cels.get(i + 1));
    if let Some(n) = after.filter(|n| n.at <= to) {
        return (Vec::new(), n.at);
    }
    let mut cmds = Vec::new();
    if copy && c.tween.is_some() && after.is_some() {
        let mid = at.a.items_at(&at.s.id, at.l, to as f64);
        cmds.push(at.set_cel(to, Some(mid.into()), Some(c.tween.clone())));
        // 回した分は、間の絵の角度に入った
        if let Some(t) = c.tween.as_ref().filter(|t| t.spin != 0.0) {
            cmds.push(at.set_cel(c.at, None, Some(Some(Tween { spin: 0.0, ..t.clone() }))));
        }
    } else {
        cmds.push(at.set_cel(to, Some(if copy { c.items.clone() } else { Items::default() }), None));
    }
    if to >= at.s.length {
        cmds.push(at.length(to + step));
    }
    (cmds, to)
}

/// 今の絵を `n` フレーム長くする（負は短く。F5・Shift+F5）。後ろの絵は、その分だけ動く
pub fn stretch(at: &At, n: i32) -> Vec<Command> {
    let Some(i) = at.cel_no() else { return Vec::new() };
    let cels = &at.layer().cels;
    let len = at.end(i).saturating_sub(cels[i].at) as i64;
    if len + n as i64 <= 0 {
        return Vec::new();
    }
    let moved: Vec<Cel> = cels.iter().enumerate().map(|(k, c)| Cel { at: if k > i { (c.at as i64 + n as i64) as u32 } else { c.at }, ..c.clone() }).collect();
    let last = i + 1 == cels.len();
    let own = moved.last().map_or(0, |c| c.at + 1);
    let others = at.s.layers.iter().enumerate().filter(|(k, _)| *k != at.l).filter_map(|(_, l)| l.cels.last()).map(|c| c.at + 1).max().unwrap_or(0);
    let want = if last { (at.s.length as i64 + n as i64).max(1) as u32 } else { at.s.length };
    let length = want.max(own).max(others.min(at.s.length));
    let mut cmds = Vec::new();
    if !last {
        cmds.push(at.set_cels(moved));
    }
    if length != at.s.length {
        cmds.push(at.length(length));
    }
    cmds
}

/// 今の絵を消す（前の絵が続く）。最初の絵は白紙にする
pub fn remove(at: &At) -> (Vec<Command>, u32) {
    match at.cel_no() {
        Some(0) => (if at.layer().cels[0].items.is_empty() { Vec::new() } else { vec![at.set_cel(at.layer().cels[0].at, Some(Items::default()), Some(None))] }, at.f),
        Some(i) => {
            let c = Command::RemoveCel { animation_id: at.a.id.clone(), symbol_id: Some(at.s.id.clone()), layer_id: at.layer().id.clone(), at: at.layer().cels[i].at };
            (vec![c], at.layer().cels[i - 1].at)
        }
        None => (Vec::new(), at.f),
    }
}

/// 絵 `i` の始まりを `to` へ動かす（前後の絵の間まで）。`all` は後ろの絵も一緒に
pub fn move_cel(at: &At, i: usize, to: i64, all: bool) -> Vec<Command> {
    let cels = &at.layer().cels;
    let Some(c) = cels.get(i) else { return Vec::new() };
    let low = i.checked_sub(1).map_or(0, |k| cels[k].at as i64 + 1);
    let high = if all { i64::MAX } else { cels.get(i + 1).map_or(at.s.length.max(c.at + 1) as i64, |n| n.at as i64) - 1 };
    let to = to.clamp(low, high.max(low));
    let by = to - c.at as i64;
    if by == 0 {
        return Vec::new();
    }
    let moved: Vec<Cel> = cels.iter().enumerate().map(|(k, c)| Cel { at: if k == i || (all && k > i) { (c.at as i64 + by) as u32 } else { c.at }, ..c.clone() }).collect();
    let end = moved.last().map_or(1, |c| c.at + 1);
    let mut cmds = vec![at.set_cels(moved)];
    if end > at.s.length {
        cmds.push(at.length(end));
    }
    cmds
}

/// 使っていない `i1`・`i2` … のような名前
pub fn fresh(used: &mut std::collections::HashSet<String>, prefix: &str) -> String {
    let id = (1..).map(|n| format!("{prefix}{n}")).find(|id| !used.contains(id)).unwrap_or_default();
    used.insert(id.clone());
    id
}

fn kind(s: &Shape) -> u8 {
    match s {
        Shape::Stroke { .. } => 0,
        Shape::Path { .. } => 1,
        Shape::Symbol { .. } => 2,
        Shape::Text(_) => 3,
        Shape::Image { .. } => 4,
        Shape::Other { .. } => 5,
        Shape::Input { .. } => 6,
    }
}

/// 絵 `i` から次の絵までの補間を付ける・変える・外す（None）。
/// 補間は同じ `id` のものどうしをつなぐので、まだつながっていないものを組にして名前を付ける: 同じ形で同じ所のもの・同じ形のもの・
/// 同じ種類どうしで並びの順、の順に（塗りを足した・1 つ消したあとでも、残ったものどうしがつながるように）
pub fn tween(at: &At, i: usize, t: Option<Tween>) -> Vec<Command> {
    let cels = &at.layer().cels;
    let Some(c) = cels.get(i) else { return Vec::new() };
    let Some(n) = cels.get(i + 1).filter(|_| t.is_some()) else {
        return vec![at.set_cel(c.at, None, Some(t))];
    };
    let (mut a, mut b) = (c.items.to_vec(), n.items.to_vec());
    let mut used: std::collections::HashSet<String> = at.s.layers.iter().flat_map(|l| &l.cels).flat_map(|c| c.items.iter()).filter_map(|i| i.id.clone()).collect();
    // もう一方の絵に同じ名前のものがあれば、それとつながっている
    let free = |v: &[Item], o: &[Item]| -> Vec<usize> { (0..v.len()).filter(|i| v[*i].id.is_none() || !o.iter().any(|x| x.id == v[*i].id)).collect() };
    let (mut fa, mut fb) = (free(&a, &b), free(&b, &a));
    let (mut ca, mut cb) = (false, false);
    for pass in 0..3 {
        let mut rest = Vec::new();
        for i in fa {
            let x = &a[i];
            let like = |j: &usize| {
                let y = &b[*j];
                let form = || x.shape == y.shape;
                (x.id.is_none() || y.id.is_none()) && x.erase == y.erase && match pass {
                    0 => form() && (x.x, x.y, x.scale_x, x.scale_y, x.rotation) == (y.x, y.y, y.scale_x, y.scale_y, y.rotation),
                    1 => form(),
                    _ => kind(&x.shape) == kind(&y.shape),
                }
            };
            let Some(n) = fb.iter().position(like) else {
                rest.push(i);
                continue;
            };
            let j = fb.remove(n);
            let id = x.id.clone().or_else(|| b[j].id.clone()).unwrap_or_else(|| fresh(&mut used, "i"));
            (ca, cb) = (ca || x.id.is_none(), cb || b[j].id.is_none());
            (a[i].id, b[j].id) = (Some(id.clone()), Some(id));
        }
        fa = rest;
    }
    let mut cmds = vec![at.set_cel(c.at, ca.then(|| a.into()), Some(t))];
    if cb {
        cmds.push(at.set_cel(n.at, Some(b.into()), None));
    }
    cmds
}

/// 新しいレイヤーを、今のレイヤーの上に（始めに白紙の絵が 1 枚）
pub fn add_layer(at: &At, name: String) -> Command {
    let above = at.s.layers.get(at.l + 1).map_or(String::new(), |l| l.id.clone());
    layer(at.a, at.s, None, |c| (c.name, c.cels, c.below) = (Some(name), Some(vec![Cel::default()]), Some(above)))
}

/// 今のレイヤーの写しを、すぐ上に
pub fn copy_layer(at: &At, name: String) -> Command {
    let above = at.s.layers.get(at.l + 1).map_or(String::new(), |l| l.id.clone());
    let l = at.layer();
    layer(at.a, at.s, None, |c| {
        *c = Change { name: Some(name), cels: Some(l.cels.clone()), opacity: Some(l.opacity), blend: Some(l.blend), mask: l.mask.clone(), mask_invert: Some(l.mask_invert), below: Some(above), ..Change::default() }
    })
}

/// レイヤー `from` を、番号 `to` の所へ（後ろの番号ほど上）
pub fn move_layer(at: &At, from: usize, to: usize) -> Option<Command> {
    if from == to || from >= at.s.layers.len() || to >= at.s.layers.len() {
        return None;
    }
    // 自分を抜いた並びで、すぐ上に来るレイヤー
    let above = at.s.layers.iter().enumerate().filter(|(i, _)| *i != from).nth(to).map_or(String::new(), |(_, l)| l.id.clone());
    Some(layer(at.a, at.s, Some(&at.s.layers[from].id), |c| c.below = Some(above)))
}

/// `it` の動きを、行列 `m` に合わせる（斜めにつぶれた分は表せないので捨てる）。回転の中心は変えない
pub fn with_matrix(it: &Item, m: &Mat) -> Item {
    let sx = m[0].hypot(m[1]);
    let sy = if sx > 1e-9 { (m[0] * m[3] - m[1] * m[2]) / sx } else { m[2].hypot(m[3]) };
    let mut o = it.clone();
    (o.scale_x, o.scale_y, o.rotation) = (sx, sy, if sx > 1e-9 { m[1].atan2(m[0]).to_degrees() } else { it.rotation });
    let (x, y) = (o.x, o.y);
    let now = geom::apply(&o.matrix(), [0.0, 0.0]);
    (o.x, o.y) = (x + m[4] - now[0], y + m[5] - now[1]);
    o
}

/// 選んだもの `sel`（番号）を、1 つの部品にまとめる。`center` は部品の原点にする所、`world` は、それぞれのシンボルの座標への動き
pub fn to_symbol(at: &At, sel: &[usize], world: &[Mat], center: [f64; 2], name: String) -> Option<(Vec<Command>, usize)> {
    let c = at.cel()?;
    let top = *sel.iter().max()?;
    let inside = |id: &str| sel.iter().any(|k| c.items[*k].id.as_deref() == Some(id));
    let own: Vec<Item> = sel
        .iter()
        .map(|k| {
            let it = &c.items[*k];
            // 親が一緒に入るなら、そのまま。親を残していくものは、今の見た目の動きを自分で持つ
            let mut o = match &it.parent {
                Some(p) if inside(p) => return it.clone(),
                Some(_) => Item { parent: None, ..with_matrix(it, &world[*k]) },
                None => it.clone(),
            };
            (o.x, o.y) = (o.x - center[0], o.y - center[1]);
            o
        })
        .collect();
    let id = { let mut used = at.a.symbols.iter().map(|s| s.id.clone()).collect(); fresh(&mut used, "sy") };
    let l = AnimLayer { cels: vec![Cel::new(0, own)], ..AnimLayer::new("la1", tr!("レイヤー 1")) };
    let mut put = Item::new(Shape::Symbol { symbol: id.clone(), play: Play::Loop, frame: 0.0, speed: 1.0 });
    (put.x, put.y) = (center[0], center[1]);
    let mut items = Vec::new();
    let mut place = 0;
    for (k, it) in c.items.iter().enumerate() {
        if k == top {
            place = items.len();
            items.push(put.clone());
        } else if !sel.contains(&k) {
            items.push(it.clone());
        }
    }
    let make = Command::SetSymbol { animation_id: at.a.id.clone(), symbol_id: Some(id), name: Some(name), length: Some(1), layers: Some(vec![l]) };
    Some((vec![make, at.set_items(items)], place))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::Doc;
    use lemonteavideo_core::animation::{Ease, FillRule, Points, Rgba};

    /// 1 枚のレイヤーに、`at` から始まる絵（線 1 本ずつ。左の端が絵の番号 x 100）
    fn doc(at: &[u32], length: u32) -> (Doc, String) {
        let mut d = Doc::new_empty();
        let cels = at.iter().enumerate().map(|(i, a)| Cel::new(*a, vec![line(i as f64 * 100.0)])).collect();
        let s = Symbol::new("s", "", length, vec![AnimLayer { cels, ..AnimLayer::new("l", "線") }]);
        let id = d.apply(Command::CreateAnimation { timeline_id: None, name: "a".into(), kind: None, width: None, height: None, frame_rate: None, length: None, root: None, symbols: vec![s] }).unwrap().created[0].clone();
        (d, id)
    }

    fn line(x: f64) -> Item {
        Item::new(Shape::Stroke { points: Points::new([[x, 0.0, 1.0], [x + 50.0, 50.0, 1.0]]), size: 10.0, color: Rgba([0, 0, 0, 255]) })
    }

    fn run(d: &mut Doc, id: &str, f: u32, make: impl Fn(&At) -> Vec<Command>) -> Vec<u32> {
        let a = d.editor.project.animation(id).unwrap().clone();
        let cmds = make(&At { a: &a, s: a.symbol("s").unwrap(), l: 0, f });
        d.apply_batch(cmds).unwrap();
        ats(d, id)
    }

    fn sym<'a>(d: &'a Doc, id: &str) -> &'a Symbol {
        d.editor.project.animation(id).unwrap().symbol("s").unwrap()
    }

    fn ats(d: &Doc, id: &str) -> Vec<u32> {
        sym(d, id).layers[0].cels.iter().map(|c| c.at).collect()
    }

    #[test]
    fn next_picture_goes_a_step_ahead_or_to_the_playhead() {
        let (mut d, id) = doc(&[0], 4);
        // 絵の始まりから: 2 コマ先へ写す。続けると、長さも伸びる
        assert_eq!(run(&mut d, &id, 0, |at| next(at, true, 2).0), [0, 2]);
        assert_eq!(run(&mut d, &id, 2, |at| { let (c, to) = next(at, false, 2); assert_eq!(to, 4); c }), [0, 2, 4]);
        assert_eq!(sym(&d, &id).length, 6);
        assert!(sym(&d, &id).layers[0].cels[1].items.same(&sym(&d, &id).layers[0].cels[0].items), "写した絵は、同じものを指す");
        assert!(sym(&d, &id).layers[0].cels[2].items.is_empty());
        // もう絵がある所へは、移るだけ
        run(&mut d, &id, 0, |at| { let (c, to) = next(at, true, 2); assert!(c.is_empty() && to == 2); c });
        // 絵の途中では、その場に
        let (mut d, id) = doc(&[0], 48);
        assert_eq!(run(&mut d, &id, 24, |at| next(at, true, 2).0), [0, 24]);
        assert_eq!(sym(&d, &id).length, 48);
        // 次の絵がすぐ後ろにあれば、その絵へ移るだけ（後ろに割り込まない）
        let (mut d, id) = doc(&[0, 1, 5], 8);
        run(&mut d, &id, 0, |at| { let (c, to) = next(at, true, 2); assert!(c.is_empty() && to == 1); c });
        assert_eq!(run(&mut d, &id, 1, |at| next(at, false, 2).0), [0, 1, 3, 5]);
        // まだ絵のない所
        let (mut d, id) = doc(&[10], 48);
        assert_eq!(run(&mut d, &id, 3, |at| next(at, true, 2).0), [3, 10]);
    }

    #[test]
    fn stretching_moves_what_follows() {
        let (mut d, id) = doc(&[0, 2, 4], 6);
        assert_eq!(run(&mut d, &id, 1, |at| stretch(at, 1)), [0, 3, 5]);
        assert_eq!(sym(&d, &id).length, 6);
        assert_eq!(run(&mut d, &id, 3, |at| stretch(at, 1)), [0, 3, 6]);
        assert_eq!(sym(&d, &id).length, 7, "最後の絵が 1 フレームは出るように、長くなる");
        assert_eq!(run(&mut d, &id, 6, |at| stretch(at, 3)), [0, 3, 6]);
        assert_eq!(sym(&d, &id).length, 10);
        // 短くするのは、1 フレームまで
        assert_eq!(run(&mut d, &id, 0, |at| stretch(at, -2)), [0, 1, 4]);
        run(&mut d, &id, 0, |at| { assert!(stretch(at, -1).is_empty()); vec![] });
        // ほかのレイヤーの絵を、終わりの外に出さない
        let a = d.editor.project.animation(&id).unwrap().clone();
        let s = a.symbol("s").unwrap();
        d.apply(layer(&a, s, None, |c| c.cels = Some(vec![Cel::new(0, vec![]), Cel::new(8, vec![line(0.0)])]))).unwrap();
        run(&mut d, &id, 5, |at| stretch(at, -5));
        assert_eq!(sym(&d, &id).length, 9);
    }

    #[test]
    fn removing_and_moving_pictures() {
        let (mut d, id) = doc(&[0, 4, 8], 12);
        assert_eq!(run(&mut d, &id, 5, |at| { let (c, to) = remove(at); assert_eq!(to, 0); c }), [0, 8]);
        assert_eq!(run(&mut d, &id, 0, |at| remove(at).0), [0, 8]);
        assert!(sym(&d, &id).layers[0].cels[0].items.is_empty(), "最初の絵は白紙に");
        run(&mut d, &id, 0, |at| { assert!(remove(at).0.is_empty()); vec![] });
        let (mut d, id) = doc(&[0, 4, 8], 12);
        assert_eq!(run(&mut d, &id, 0, |at| move_cel(at, 1, 6, false)), [0, 6, 8]);
        assert_eq!(run(&mut d, &id, 0, |at| move_cel(at, 1, 20, false)), [0, 7, 8], "次の絵は越えない");
        assert_eq!(run(&mut d, &id, 0, |at| move_cel(at, 1, 12, true)), [0, 12, 13]);
        assert_eq!(sym(&d, &id).length, 14);
        assert_eq!(run(&mut d, &id, 0, |at| move_cel(at, 2, 0, false)), [0, 12, 13]);
    }

    #[test]
    fn tweens_connect_the_same_kind_in_order() {
        let (mut d, id) = doc(&[0, 10], 20);
        run(&mut d, &id, 0, |at| tween(at, 0, Some(Tween { ease: Ease::InOut, spin: 1.0 })));
        let c = &sym(&d, &id).layers[0].cels;
        assert_eq!((c[0].items[0].id.as_deref(), c[1].items[0].id.as_deref()), (Some("i1"), Some("i1")));
        // 途中の絵: 間の形を写し、その先も続けて動く
        let mid = d.editor.project.animation(&id).unwrap().items_at("s", 0, 5.0);
        let before: Vec<_> = (0..=10).map(|f| d.editor.project.animation(&id).unwrap().items_at("s", 0, f as f64)[0].clone()).collect();
        assert_eq!(run(&mut d, &id, 5, |at| next(at, true, 2).0), [0, 5, 10]);
        let c = &sym(&d, &id).layers[0].cels;
        assert_eq!(c[1].items[0].rotation, mid[0].rotation);
        assert!(c[1].tween.is_some() && c[0].tween.as_ref().unwrap().spin == 0.0);
        let after = |f: u32| d.editor.project.animation(&id).unwrap().items_at("s", 0, f as f64)[0].clone();
        for f in [0, 5, 10] {
            assert!((after(f).rotation - before[f as usize].rotation).abs() < 1e-6, "フレーム {f}: {} / {}", after(f).rotation, before[f as usize].rotation);
        }
        // 補間の始めの絵から: 2 フレーム先の、間の形を写す
        let want = d.editor.project.animation(&id).unwrap().items_at("s", 0, 7.0)[0].clone();
        assert_eq!(run(&mut d, &id, 5, |at| next(at, true, 2).0), [0, 5, 7, 10]);
        let c = &sym(&d, &id).layers[0].cels[2];
        assert!((c.items[0].rotation - want.rotation).abs() < 1e-6 && c.tween.is_some());
        // 外すと、名前は残って、動きだけなくなる
        run(&mut d, &id, 0, |at| tween(at, 0, None));
        assert!(sym(&d, &id).layers[0].cels[0].tween.is_none());
        // 種類の違うものは、つながない
        let (mut d, id) = doc(&[0, 10], 20);
        run(&mut d, &id, 10, |at| vec![at.set_items(vec![Item::new(Shape::Path { d: Default::default(), fill: None, line: None, rule: FillRule::NonZero })])]);
        run(&mut d, &id, 0, |at| tween(at, 0, Some(Tween::default())));
        assert!(sym(&d, &id).layers[0].cels[0].items[0].id.is_none());
    }

    #[test]
    fn layers_are_added_above_and_reordered() {
        let (mut d, id) = doc(&[0], 4);
        let names = |d: &Doc| sym(d, &id).layers.iter().map(|l| l.name.clone()).collect::<Vec<_>>();
        run(&mut d, &id, 0, |at| vec![add_layer(at, "上".into())]);
        run(&mut d, &id, 0, |at| vec![add_layer(at, "中".into())]);
        assert_eq!(names(&d), ["線", "中", "上"]);
        run(&mut d, &id, 0, |at| move_layer(at, 0, 2).into_iter().collect());
        assert_eq!(names(&d), ["中", "上", "線"]);
        run(&mut d, &id, 0, |at| move_layer(at, 2, 1).into_iter().collect());
        assert_eq!(names(&d), ["中", "線", "上"]);
        run(&mut d, &id, 0, |at| { assert!(move_layer(at, 1, 1).is_none() && move_layer(at, 1, 3).is_none()); vec![copy_layer(at, "中の写し".into())] });
        assert_eq!(names(&d), ["中", "中の写し", "線", "上"]);
    }

    #[test]
    fn matrices_can_be_put_back_into_an_item() {
        let mut it = line(0.0);
        (it.x, it.y, it.rotation, it.scale_x, it.scale_y, it.origin) = (30.0, -20.0, 40.0, 1.5, -0.7, [25.0, 25.0]);
        let m = geom::mul(&[0.0, 2.0, -2.0, 0.0, 100.0, 50.0], &it.matrix());
        let o = with_matrix(&it, &m);
        assert!(o.matrix().iter().zip(m).all(|(a, b)| (a - b).abs() < 1e-9), "{:?} {m:?}", o.matrix());
        assert_eq!(o.origin, it.origin);
    }

    #[test]
    fn selection_becomes_a_part_without_moving() {
        let (mut d, id) = doc(&[0], 4);
        run(&mut d, &id, 0, |at| {
            let mut p = line(200.0);
            (p.id, p.rotation, p.x) = (Some("p".into()), 30.0, 40.0);
            let mut c = line(300.0);
            (c.parent, c.y) = (Some("p".into()), 10.0);
            vec![at.set_items(vec![line(0.0), p, line(100.0), c])]
        });
        let all = |d: &Doc| { let a = d.editor.project.animation(&id).unwrap(); let mut v = Vec::new(); flat(&a.nodes("s", 0.0), &mut v); v };
        let before = all(&d);
        let world: Vec<Mat> = d.editor.project.animation(&id).unwrap().parts("s", 0, 0.0).iter().map(|p| p.m).collect();
        // 親を残して、子と、もう 1 本だけをまとめる
        run(&mut d, &id, 0, |at| { let (c, place) = to_symbol(at, &[2, 3], &world, [150.0, 40.0], "部品".into()).unwrap(); assert_eq!(place, 2); c });
        let after = all(&d);
        assert_eq!(before.len(), after.len());
        for (a, b) in before.iter().zip(&after) {
            assert!(a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-6), "{a:?} {b:?}");
        }
        let a = d.editor.project.animation(&id).unwrap();
        assert_eq!(a.symbols.len(), 2);
        assert_eq!(a.symbols[1].name, "部品");
        assert!(matches!(&a.symbol("s").unwrap().layers[0].cels[0].items[2].shape, Shape::Symbol { symbol, .. } if *symbol == a.symbols[1].id));
        // 1 回の「元に戻す」で戻る
        assert!(d.undo());
        assert_eq!(d.editor.project.animation(&id).unwrap().symbols.len(), 1);
    }

    fn flat(n: &[lemonteavideo_core::animation::Node], out: &mut Vec<Mat>) {
        for n in n {
            match n {
                lemonteavideo_core::animation::Node::Draw(d) => out.push(d.m),
                lemonteavideo_core::animation::Node::Group(g) => flat(&g.nodes, out),
            }
        }
    }
}
