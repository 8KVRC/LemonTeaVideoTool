/* 書き出したアニメーションを再生する。絵と動きのデータは data.js、描き方は LemonTea Video Tool の書き出しと同じ */
'use strict';
const Player = (() => {
  const lerp = (a, b, t) => a + (b - a) * t;
  const clamp = (v, a, b) => Math.min(b, Math.max(a, v));
  const DEEP = 16;

  // ---- 変形 [a, b, c, d, e, f]: x' = a x + c y + e、y' = b x + d y + f ----

  const UNIT = [1, 0, 0, 1, 0, 0];
  const mul = (m, n) => [m[0] * n[0] + m[2] * n[1], m[1] * n[0] + m[3] * n[1], m[0] * n[2] + m[2] * n[3], m[1] * n[2] + m[3] * n[3], m[0] * n[4] + m[2] * n[5] + m[4], m[1] * n[4] + m[3] * n[5] + m[5]];
  /** 置いたものの動き: 移動 → 回転 → 拡大 (回転・拡大の中心は ox, oy) */
  function matrix(i) {
    const r = i.r * Math.PI / 180, s = Math.sin(r), c = Math.cos(r), a = c * i.sx, b = s * i.sx, u = -s * i.sy, v = c * i.sy;
    return [a, b, u, v, i.x + i.ox - a * i.ox - u * i.oy, i.y + i.oy - b * i.ox - v * i.oy];
  }
  /** 一番伸びる向きの倍率 */
  function grow(m) {
    const e = m[0] * m[0] + m[1] * m[1] + m[2] * m[2] + m[3] * m[3], f = m[0] * m[3] - m[1] * m[2];
    return Math.sqrt((e + Math.sqrt(Math.max(0, e * e - 4 * f * f))) / 2);
  }

  // ---- 色 ----

  const rgba = (s = '#000000') => [1, 3, 5, 7].map(i => i < s.length ? parseInt(s.slice(i, i + 2), 16) : 255);
  const css = c => `rgba(${c[0]},${c[1]},${c[2]},${c[3] / 255})`;
  const mixColor = (a, b, t) => a.map((v, i) => clamp(Math.round(lerp(v, b[i], t)), 0, 255));

  // ---- 形 (描くまで、詰めたままにしておく) ----

  const CODE = new Map([...'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/'].map((c, i) => [c, i]));
  /** 手描きの線の点 [x, y, 太さの割合, ...]: 前の点との差を、1 文字 5 ビットずつ書いたもの */
  function points(s) {
    if (typeof s.p !== 'string') return s.p;
    const out = [], last = [0, 0, 0];
    let n = 0, by = 1, k = 0;
    for (const c of s.p) {
      const v = CODE.get(c);
      n += (v & 31) * by; by *= 32;
      if (v & 32) continue;
      last[k] += n % 2 ? -(n - 1) / 2 : n / 2;
      out.push(last[k] / (k === 2 ? 1000 : 100));
      n = 0; by = 1; k = (k + 1) % 3;
    }
    return s.p = out;
  }
  /** 図形の輪郭: [命令の並び, 座標の並び] */
  function outline(s) {
    if (typeof s.d !== 'string') return s.d;
    const cmds = [], v = [];
    for (const w of s.d.split(' ')) { if (w >= 'A') cmds.push(w); else if (w) v.push(+w); }
    return s.d = [cmds.join(''), v];
  }

  const paint = p => typeof p === 'string' ? { c: rgba(p) } : p && { kind: p.type, from: p.from, to: p.to, stops: p.stops.map(([t, c]) => [t, rgba(c)]) };
  function shape(i) {
    switch (i.type) {
      case 'stroke': return { t: 'stroke', p: i.points, size: i.size, c: rgba(i.color) };
      case 'path': return { t: 'path', d: i.d, fill: paint(i.fill), line: i.line && { c: rgba(i.line.color), w: i.line.width }, even: i.rule === 'evenodd' };
      case 'symbol': return { t: 'symbol', id: i.symbol, play: i.play || 'loop', frame: i.frame || 0, speed: i.speed ?? 1, size: i.size, own: i.own };
      case 'text': return { t: 'text', g: i.glyphs.map(g => ({ k: { d: g.d }, fill: paint(g.fill) })), edge: i.edge && { c: rgba(i.edge.color), w: i.edge.width }, shade: i.shade && { ...i.shade, c: rgba(i.shade.color) }, main: rgba(i.main), size: i.size, base: i.base, x: i.at[0], y: i.at[1], down: i.down };
      case 'image': return { t: 'image', n: i.image, w: i.width, h: i.height };
      default: return { t: '' };
    }
  }
  const prep = i => ({ id: i.id, parent: i.parent, erase: !!i.erase, x: i.x || 0, y: i.y || 0, sx: i.scale_x ?? 1, sy: i.scale_y ?? 1, r: i.rotation || 0, ox: i.origin?.[0] || 0, oy: i.origin?.[1] || 0, o: i.opacity ?? 1, s: shape(i), raw: i });
  /** 絵の中のもの。初めて使うときに読む */
  const items = c => c.v ||= (c.items || []).map(prep);

  // ---- 補間 ----

  const EASE = { linear: t => t, in: t => t * t, out: t => 1 - (1 - t) * (1 - t), in_out: t => t < .5 ? 2 * t * t : 1 - 2 * (1 - t) * (1 - t) };
  function ease(e, t) {
    t = clamp(t, 0, 1);
    if (!Array.isArray(e)) return (EASE[e] || EASE.linear)(t);
    const [x1, y1, x2, y2] = e, f = (a, b, u) => 3 * a * u * (1 - u) * (1 - u) + 3 * b * u * u * (1 - u) + u * u * u;
    let lo = 0, hi = 1;
    for (let i = 0; i < 32; i++) { const m = (lo + hi) / 2; if (f(x1, x2, m) < t) lo = m; else hi = m; }
    return f(y1, y2, (lo + hi) / 2);
  }
  function mixPath(a, b, t) {
    const p = outline(a), q = outline(b);
    return p[0] === q[0] ? { d: [p[0], p[1].map((v, i) => lerp(v, q[1][i], t))] } : null;
  }
  function mixPaint(a, b, t) {
    if (!a || !b) return a;
    if (a.c && b.c) return { c: mixColor(a.c, b.c, t) };
    if (a.kind && a.kind === b.kind && a.stops.length === b.stops.length) return { kind: a.kind, from: a.from.map((v, i) => lerp(v, b.from[i], t)), to: a.to.map((v, i) => lerp(v, b.to[i], t)), stops: a.stops.map((s, i) => [lerp(s[0], b.stops[i][0], t), mixColor(s[1], b.stops[i][1], t)]) };
    return a;
  }
  function mixShape(a, b, t) {
    if (a.t !== b.t) return a;
    if (a.t === 'stroke') {
      const p = points(a), q = points(b);
      return { ...a, path: null, p: p.length === q.length ? p.map((v, i) => lerp(v, q[i], t)) : p, size: Math.max(0, lerp(a.size, b.size, t)), c: mixColor(a.c, b.c, t) };
    }
    if (a.t === 'path') {
      const m = mixPath(a, b, t);
      return { ...a, ...(m && { ...m, path: null }), fill: mixPaint(a.fill, b.fill, t), line: a.line && b.line ? { c: mixColor(a.line.c, b.line.c, t), w: Math.max(0, lerp(a.line.w, b.line.w, t)) } : a.line };
    }
    if (a.t === 'symbol') return { ...a, frame: a.play === 'still' ? a.frame : lerp(a.frame, b.frame, t), size: a.size && b.size ? a.size.map((v, i) => Math.max(0, lerp(v, b.size[i], t))) : a.size };
    if (a.t === 'text') {
      const size = Math.max(0, lerp(a.size, b.size, t)), c = mixColor(a.main, b.main, t);
      return { ...a, main: c, g: a.g.map(g => g.fill.c && String(g.fill.c) === String(a.main) ? { ...g, fill: { c } } : g), edge: a.edge && b.edge ? { c: mixColor(a.edge.c, b.edge.c, t), w: Math.max(0, lerp(a.edge.w, b.edge.w, t)) } : a.edge, size, x: lerp(a.x, b.x, t), y: lerp(a.y, b.y, t) };
    }
    if (a.t === 'image') return { ...a, w: Math.max(0, lerp(a.w, b.w, t)), h: Math.max(0, lerp(a.h, b.h, t)) };
    return a;
  }
  const NUM = ['x', 'y', 'sx', 'sy', 'r', 'ox', 'oy'];
  function mix(a, b, t, spin, same) {
    const o = { ...a, s: same ? a.s : mixShape(a.s, b.s, t), o: clamp(lerp(a.o, b.o, t), 0, 1) };
    for (const k of NUM) o[k] = lerp(a[k], b[k], t);
    o.r += 360 * spin * t;
    return o;
  }

  // ---- ある時刻の絵を、描く順の並びにする ----
  // 並びの 1 つは、描くもの { it, m, o } か、まとめてから重ねるもの { nodes, o, blend, mask, invert, erase }

  function celAt(l, f) { let i = l.cels.length - 1; while (i >= 0 && l.cels[i].at > f + 1e-6) i--; return i; }
  const SHAPE = /^(id|x|y|scale_x|scale_y|rotation|origin|opacity|parent)$/;
  const inside = i => JSON.stringify(i, (k, v) => SHAPE.test(k) ? undefined : v);
  /** 絵 c のものと、次の絵 n の同じ id のもののつながり: [相手, まったく同じか, 形は同じか] */
  function links(c, n) {
    if (c.links) return c.links;
    const by = new Map(items(n).filter(i => i.id !== undefined).map(i => [i.id, i]));
    return c.links = items(c).map(a => { const b = a.id !== undefined && by.get(a.id); return b ? [b, JSON.stringify(a.raw) === JSON.stringify(b.raw), inside(a.raw) === inside(b.raw)] : null; });
  }
  /** レイヤーの、フレーム f に見えているもの */
  function now(l, f) {
    const i = celAt(l, f);
    if (i < 0) return [];
    const c = l.cels[i], n = c.tween && l.cels[i + 1], one = it => ({ it, l, i });
    if (!n) return items(c).map(one);
    const spin = c.tween.spin || 0, to = links(c, n), t = ease(c.tween.ease, (f - c.at) / Math.max(1, n.at - c.at));
    return items(c).map((a, k) => { const b = to[k]; return one(!b || (!spin && b[1]) ? a : mix(a, b[0], t, spin, b[2])); });
  }
  /** 置いた部品が現れたフレーム: 前の絵にも同じ id で同じ部品があれば、そこから続いている */
  function since(n) {
    let i = n.i;
    const { id, s } = n.it;
    if (id !== undefined && s.t === 'symbol') while (i > 0 && items(n.l.cels[i - 1]).some(x => x.id === id && x.s.t === 'symbol' && x.s.id === s.id && x.s.play === 'once')) i--;
    return n.l.cels[i].at;
  }
  function world(n, by, deep) {
    const own = matrix(n.it), p = n.it.parent !== undefined && deep < DEEP && by.get(n.it.parent);
    return p ? mul(world(p, by, deep + 1), own) : own;
  }
  function place(D, list, by, t, f, m, deep, out) {
    for (const n of list) {
      const it = n.it, s = it.s;
      if (it.o <= 0) continue;
      let w = mul(m, world(n, by, 0));
      if (s.t !== 'symbol') { out.push({ it, m: w, o: it.o }); continue; }
      const sym = deep < DEEP && D.symbols[s.id];
      if (!sym) continue;
      // SVG の画像: 真ん中が原点・決めた大きさになるように
      if (s.size) w = mul(w, [s.size[0] / s.own[0], 0, 0, s.size[1] / s.own[1], -s.size[0] / 2, -s.size[1] / 2]);
      const at = s.play === 'still' ? s.frame : s.play === 'once' ? clamp((f - since(n)) * s.speed + s.frame, 0, Math.max(1, sym.length) - 1) : t * s.speed + s.frame;
      if (it.o >= 1 && !it.erase) { symbol(D, sym, at, w, deep + 1, out); continue; }
      const nodes = [];
      symbol(D, sym, at, w, deep + 1, nodes);
      if (nodes.length) out.push({ nodes, o: it.o, erase: it.erase });
    }
  }
  function symbol(D, s, t, m, deep, out) {
    if (s.cut) { const nodes = []; symbol(D, { ...s, cut: null }, t, m, deep, nodes); if (nodes.length) out.push({ nodes, o: 1, cut: [m, s.cut] }); return; }
    const len = Math.max(1, s.length);
    let f = ((t % len) + len) % len;
    if (!(f < len)) f = 0;
    const shown = s.layers.map(l => now(l, f)), by = new Map(), masks = new Set(s.layers.map(l => l.mask ?? undefined));
    for (const v of shown) for (const n of v) if (n.it.id !== undefined) by.set(n.it.id, n);
    s.layers.forEach((l, k) => {
      const own = shown[k], o = l.opacity ?? 1;
      if (l.hidden || !own.length || o <= 0 || masks.has(l.id)) return;
      const mask = l.mask ? s.layers.findIndex(x => x.id === l.mask) : -1;
      const list = v => { const n = []; place(D, v, by, t, f, m, deep, n); return n; };
      if (mask < 0 && o >= 1 && !l.blend && !own.some(n => n.it.erase)) return void place(D, own, by, t, f, m, deep, out);
      const nodes = list(own);
      if (nodes.length) out.push({ nodes, o, blend: l.blend, mask: mask >= 0 ? list(shown[mask]) : null, invert: l.mask_invert });
    });
  }

  /** 値の並び [[時刻, 値...], ...] の、時刻 t の値 (間はまっすぐ) */
  function track(v, t) {
    let lo = 0, hi = v.length - 1;
    if (hi <= 0 || t <= v[0][0]) return v[0].slice(1);
    if (t >= v[hi][0]) return v[hi].slice(1);
    while (hi - lo > 1) { const m = (lo + hi) >> 1; if (v[m][0] <= t) lo = m; else hi = m; }
    const a = v[lo], b = v[hi], k = (t - a[0]) / (b[0] - a[0]);
    return a.slice(1).map((x, i) => lerp(x, b[i + 1], k));
  }
  /** クリップ c のアニメーションの、時刻 t のフレーム */
  function frame(D, c, t) {
    let f = (c.local ? track(c.local, t)[0] : t - c.from) * c.rate;
    if (c.snap) f = Math.floor(f + 1e-6);
    return c.once ? clamp(f, 0, D.symbols[c.symbol].length - 1) : f;
  }
  /** 部品 (中に置いた部品も) の変わり方: 0 = 変わらない、1 = コマごと、2 = コマの間でも */
  function moves(D, id, seen = new Set()) {
    const s = D.symbols[id];
    if (!s || seen.has(id)) return 0;
    if (s.moves !== undefined) return s.moves;
    seen.add(id);
    let v = s.layers.some(l => l.cels.length > 1 || l.cels.some(c => c.at > 0)) ? 1 : 0;
    for (const l of s.layers) for (const c of l.cels) {
      if (c.tween) v = 2;
      for (const i of c.items || []) if (i.type === 'symbol') v = Math.max(v, moves(D, i.symbol, seen), i.play !== 'still' && (i.speed ?? 1) !== 1 ? 2 : 0);
    }
    return s.moves = v;
  }
  /** 時刻 t の絵を決める値。前に描いたときと同じなら、描き直さなくてよい */
  function state(D, t) {
    const out = [];
    D.clips.forEach((c, i) => {
      if (t < c.from || (c.to !== undefined && t >= c.to)) return;
      out.push(i, ...(c.track ? track(c.track, t) : []));
      const k = c.symbol === undefined ? 0 : moves(D, c.symbol);
      if (k) out.push(k > 1 ? frame(D, c, t) : Math.floor(frame(D, c, t) + 1e-6));
    });
    return out.join();
  }
  /** 時刻 t (秒) の絵 */
  function scene(D, t) {
    const out = [];
    let lane, group;
    for (const c of D.clips) {
      if (t < c.from || (c.to !== undefined && t >= c.to)) continue;
      const v = c.track ? track(c.track, t) : [...UNIT, 1], m = v.slice(0, 6), o = v[6];
      if (o <= 0) continue;
      const nodes = [];
      if (c.symbol !== undefined) symbol(D, D.symbols[c.symbol], frame(D, c, t), m, 0, nodes);
      else nodes.push({ it: c.item.s ? c.item : (c.item = prep(c.item)), m, o: 1 });
      if (!nodes.length) continue;
      const one = { nodes, o, blend: c.blend, cut: c.cut && [m, c.cut], lane: c.lane };
      if (c.lane !== undefined && c.lane === lane) {
        // 同じトラックで切り替わる 2 つ: 重みのとおりに足し合わせる (重ねると、下が透けて暗くなる)
        if (!group) { const first = out.pop(); out.push(group = { nodes: [{ ...first, blend: 'add' }], o: 1, blend: first.blend, lane }); }
        group.nodes.push({ ...one, blend: 'add' });
      } else { group = null; out.push(...(c.lane === undefined && o >= 1 && !c.blend && !c.cut ? nodes : [one])); }
      lane = c.lane;
    }
    return out;
  }

  // ---- 描く ----

  const TOL = .08;
  /** 曲線を分ける数 (画面の画素で、ずれが目に見えないように)。r は線の太さの半分 */
  function pieces(p, r, k) {
    const bend = (a, b, c) => Math.hypot(a[0] - 2 * b[0] + c[0], a[1] - 2 * b[1] + c[1]);
    let n = Math.sqrt(.75 * k * Math.max(bend(p[0], p[1], p[2]), bend(p[1], p[2], p[3])) / TOL);
    if (r * k > 2) {
      const v = (a, b) => [b[0] - a[0], b[1] - a[1]], turn = (a, b) => (a[0] || a[1]) && (b[0] || b[1]) ? Math.abs(Math.atan2(a[0] * b[1] - a[1] * b[0], a[0] * b[0] + a[1] * b[1])) : 0;
      const a = v(p[0], p[1]), b = v(p[1], p[2]), c = v(p[2], p[3]);
      n = Math.max(n, (turn(a, b) + turn(b, c)) * Math.sqrt(r * k / (8 * TOL)));
    }
    return clamp(Math.ceil(n), 1, 256);
  }
  /** 手描きの線を通る点: 点の間隔が違っても輪を作らない、なめらかな曲線 */
  function bend(p, size, k) {
    const n = p.length / 3, at = i => { i = clamp(i, 0, n - 1) * 3; return [p[i], p[i + 1]]; }, w = i => Math.max(0, p[i * 3 + 2] * size / 2), out = [[...at(0), w(0)]];
    const gap = (u, v) => Math.sqrt(Math.hypot(v[0] - u[0], v[1] - u[1]));
    const mid = (b, c, a, x, y) => [0, 1].map(i => (x * x * c[i] - y * y * a[i] + (2 * x * x + 3 * x * y + y * y) * b[i]) / (3 * x * (x + y)));
    for (let i = 0; i < n - 1; i++) {
      const a = at(i - 1), b = at(i), c = at(i + 1), d = at(i + 2), x = gap(a, b), y = gap(b, c), z = gap(c, d);
      const c1 = x > 1e-3 && y > 1e-3 ? mid(b, c, a, x, y) : b, c2 = z > 1e-3 && y > 1e-3 ? mid(c, b, d, z, y) : c, r0 = w(i), r1 = w(i + 1), m = pieces([b, c1, c2, c], Math.max(r0, r1), k);
      for (let j = 1; j <= m; j++) {
        const t = j / m, u = 1 - t, q = e => u * u * u * b[e] + 3 * u * u * t * c1[e] + 3 * u * t * t * c2[e] + t * t * t * c[e];
        out.push([q(0), q(1), lerp(r0, r1, t)]);
      }
    }
    return out;
  }
  /** 太さの変わる線の形: 短い四角と、つなぎ目のくさび・丸を並べる。向きをそろえるので、重なっても穴にならない */
  function strokePath(s, k) {
    // 大きさが少し変わるたびに作り直さないように、段を付ける
    const step = 2 ** Math.ceil(Math.log2(Math.max(k, 1e-6)));
    if (s.path && s.at === step) return s.path;
    const path = new Path2D(), near = .01 / Math.max(1, step), v = bend(points(s), s.size, step).filter((p, i, a) => !i || Math.hypot(p[0] - a[i - 1][0], p[1] - a[i - 1][1]) > near);
    const dot = p => { path.moveTo(p[0] + p[2], p[1]); path.arc(p[0], p[1], p[2], 0, Math.PI * 2); path.closePath(); };
    // となりと向きが逆にならないように、面積が正の順に置く
    const tri = (a, b, c) => { const n = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]); path.moveTo(...a); if (n > 0) { path.lineTo(...b); path.lineTo(...c); } else { path.lineTo(...c); path.lineTo(...b); } path.closePath(); };
    dot(v[0]);
    let last = null;
    for (let i = 1; i < v.length; i++) {
      const p = v[i - 1], q = v[i], L = Math.hypot(q[0] - p[0], q[1] - p[1]), n = [-(q[1] - p[1]) / L, (q[0] - p[0]) / L];
      const side = (o, w) => [o[0] + n[0] * o[2] * w, o[1] + n[1] * o[2] * w], a = side(p, -1), b = side(q, -1), c = side(q, 1), d = side(p, 1);
      path.moveTo(...a); path.lineTo(...b); path.lineTo(...c); path.lineTo(...d); path.closePath();
      if (last) {
        const cross = last[0] * n[1] - last[1] * n[0], w = cross > 0 ? -1 : 1;
        if (last[0] * n[0] + last[1] * n[1] < .94) dot(p);
        else tri([p[0], p[1]], [p[0] + last[0] * p[2] * w, p[1] + last[1] * p[2] * w], [p[0] + n[0] * p[2] * w, p[1] + n[1] * p[2] * w]);
      }
      last = n;
    }
    if (v.length > 1) dot(v[v.length - 1]);
    s.at = step;
    return s.path = path;
  }
  function fillPath(s) {
    if (s.path) return s.path;
    const [cmds, v] = outline(s), p = new Path2D();
    let i = 0;
    for (const c of cmds) {
      if (c === 'M') p.moveTo(v[i++], v[i++]);
      else if (c === 'L') p.lineTo(v[i++], v[i++]);
      else if (c === 'Q') p.quadraticCurveTo(v[i++], v[i++], v[i++], v[i++]);
      else if (c === 'C') p.bezierCurveTo(v[i++], v[i++], v[i++], v[i++], v[i++], v[i++]);
      else p.closePath();
    }
    return s.path = p;
  }
  function ink(g, f) {
    if (f.c) return css(f.c);
    const r = Math.hypot(f.to[0] - f.from[0], f.to[1] - f.from[1]);
    if (r < 1e-9) return css(f.stops[f.stops.length - 1][1]);
    const l = f.kind === 'radial' ? g.createRadialGradient(...f.from, 0, ...f.from, r) : g.createLinearGradient(...f.from, ...f.to);
    for (const [t, c] of f.stops) l.addColorStop(clamp(t, 0, 1), css(c));
    return l;
  }

  const BLEND = { add: 'lighter', screen: 'screen', multiply: 'multiply', overlay: 'overlay', difference: 'difference', lighten: 'lighten', darken: 'darken' };
  const pool = [];
  /** 別の紙 (まとめてから重ねるもの用)。使い終わったら pool に返す */
  function sheet(g) {
    const c = pool.pop() || document.createElement('canvas'), w = g.canvas.width, h = g.canvas.height;
    if (c.width !== w || c.height !== h) { c.width = w; c.height = h; }
    const s = c.getContext('2d');
    s.setTransform(1, 0, 0, 1, 0, 0); s.globalAlpha = 1; s.globalCompositeOperation = 'source-over'; s.shadowColor = 'transparent'; s.imageSmoothingQuality = 'high';
    s.clearRect(0, 0, w, h);
    return s;
  }
  function lay(g, s, alpha, how) {
    g.setTransform(1, 0, 0, 1, 0, 0); g.globalAlpha = alpha; g.globalCompositeOperation = how;
    g.drawImage(s.canvas, 0, 0);
    g.globalAlpha = 1; g.globalCompositeOperation = 'source-over'; g.shadowColor = 'transparent';
    pool.push(s.canvas);
  }
  /** 並び nodes を、画面の変形 view で描く */
  function draw(D, g, nodes, view) {
    for (const n of nodes) {
      if (!n.nodes) { one(D, g, n, view); continue; }
      const s = sheet(g);
      s.save();
      if (n.cut) { s.setTransform(...mul(view, n.cut[0])); s.beginPath(); s.rect(0, 0, ...n.cut[1]); s.clip(); }
      draw(D, s, n.nodes, view);
      s.restore();
      if (n.mask) { const k = sheet(g); draw(D, k, n.mask, view); lay(s, k, 1, n.invert ? 'destination-out' : 'destination-in'); }
      lay(g, s, n.o, n.erase ? 'destination-out' : BLEND[n.blend] || 'source-over');
    }
  }
  function one(D, g, n, view) {
    const { it, o } = n, s = it.s, m = mul(view, n.m), how = it.erase ? 'destination-out' : 'source-over';
    // 塗りと縁が重なるものは、まとめてから薄くする (重なりが透けないように)
    const twice = (s.t === 'path' && s.fill && s.line && o < 1) || (s.t === 'text' && (o < 1 || s.shade || (s.edge && s.edge.w > 0 && s.edge.c[3] < 255)));
    if (twice) {
      const h = sheet(g);
      put(D, h, s, m, 1);
      if (s.t === 'text' && s.shade) {
        const k = grow(m) * s.size / s.base, f = s.shade, r = Math.max(1, Math.round(f.blur * k / 3)), at = (x, y) => [(m[0] * x + m[2] * y) * s.size / s.base, (m[1] * x + m[3] * y) * s.size / s.base];
        // 影は、縁取りまで描いた形全体の影
        const w = sheet(g);
        w.shadowColor = css(f.c); w.shadowBlur = f.blur > 0 ? 2 * Math.sqrt(r * (r + 1)) : 0; [w.shadowOffsetX, w.shadowOffsetY] = at(f.dx, f.dy);
        lay(w, h, 1, 'source-over');
        return lay(g, w, o, how);
      }
      return lay(g, h, o, how);
    }
    g.globalCompositeOperation = how;
    put(D, g, s, m, o);
    g.globalCompositeOperation = 'source-over';
  }
  function put(D, g, s, m, o) {
    if (!m.every(isFinite)) return;
    g.setTransform(...m); g.globalAlpha = o; g.lineJoin = g.lineCap = 'round';
    if (s.t === 'stroke') { g.fillStyle = css(s.c); g.fill(strokePath(s, grow(m))); }
    else if (s.t === 'path') {
      const p = fillPath(s);
      if (s.fill) { g.fillStyle = ink(g, s.fill); g.fill(p, s.even ? 'evenodd' : 'nonzero'); }
      if (s.line && s.line.w > 0) { g.strokeStyle = css(s.line.c); g.lineWidth = s.line.w; g.stroke(p); }
    } else if (s.t === 'text') {
      const k = s.size / s.base;
      if (!(k > 0)) return;
      g.translate(s.x, s.y + s.down * k); g.scale(k, k);
      if (s.edge && s.edge.w > 0) {
        // 縁取りは、字の外側だけに広げる太さ
        const h = s.edge.c[3] < 255 ? sheet(g) : g;
        if (h !== g) { h.setTransform(g.getTransform()); h.lineJoin = h.lineCap = 'round'; }
        h.fillStyle = h.strokeStyle = css([...s.edge.c.slice(0, 3), 255]); h.lineWidth = 2 * s.edge.w / k;
        for (const c of s.g) { const p = fillPath(c.k); h.stroke(p); h.fill(p); }
        if (h !== g) { const t = g.getTransform(); lay(g, h, s.edge.c[3] / 255, 'source-over'); g.setTransform(t); g.globalAlpha = o; }
      }
      for (const c of s.g) { g.fillStyle = ink(g, c.fill); g.fill(fillPath(c.k)); }
    } else if (s.t === 'image') {
      const i = D.pictures?.[s.n];
      if (i?.complete && i.naturalWidth && s.w > 0 && s.h > 0) g.drawImage(i, -s.w / 2, -s.h / 2, s.w, s.h);
    }
  }

  // ---- 画面 ----

  /** キャンバスが占める、画面の実際の画素の数を知らせる (始めと、窓の大きさ・拡大率・モニターが変わるたび)。
      この数のまま描けば、画面に出すときに引き延ばされないので、ぼやけない */
  function fit(canvas, then) {
    const tell = (w, h) => then(Math.max(1, w), Math.max(1, h));
    const rough = () => { const r = canvas.getBoundingClientRect(), k = devicePixelRatio || 1; tell(Math.round(r.width * k), Math.round(r.height * k)); };
    try { new ResizeObserver(e => { const b = e[0].devicePixelContentBoxSize[0]; tell(b.inlineSize, b.blockSize); }).observe(canvas, { box: 'device-pixel-content-box' }); }
    catch { rough(); addEventListener('resize', rough); }
  }

  /** コマの間で変わるものがあるか (なければ、コマが変わるときだけ描く) */
  const flows = D => D.clips.some(c => c.track?.length > 1 || (c.symbol !== undefined && !c.snap && moves(D, c.symbol) > 1));

  // ---- 音と動画 ----

  /** 並べて鳴らす音 (WavPack と、短い Opus・FLAC): ファイルを順に読んで波形に戻し、Web Audio に途切れないように並べる。
      どれも同じ時計に並べるので、互いにずれず、くり返しにも継ぎ目がない */
  function deck(D, list) {
    const rate = list[0].rate, lap = Math.round(D.end * rate), rows = list.map(s => ({ ...s, kept: new Map(), at: 0, laps: 0, busy: 0 }));
    let ctx, zero = NaN, live = 0, worker, last = Promise.resolve();
    const bytes = text => { const b = atob(text), v = new Uint8Array(b.length); for (let i = 0; i < v.length; i++) v[i] = b.charCodeAt(i); return v; };
    const code = () => URL.createObjectURL(new Blob([`const W = (${WavPackReader})(), bytes = ${bytes}; onmessage = e => { try { const r = W.decode(bytes(e.data)); postMessage(r, [r[0].buffer, r[1].buffer]); } catch (x) { postMessage(null); } };`], { type: 'text/javascript' }));
    const unpack = text => new Promise(ok => { worker ||= new Worker(code()); worker.onmessage = e => ok(e.data); worker.onerror = () => ok(null); worker.postMessage(text); });
    // この細かさ (サンプリングレート) に対応していないブラウザーでは、ブラウザーの細かさで鳴らす
    const attempt = (a, b) => { try { return a(); } catch { return b(); } };
    const decode = text => attempt(() => new OfflineAudioContext(2, 1, rate), () => new OfflineAudioContext(2, 1, 48000)).decodeAudioData(bytes(text).buffer).catch(() => null);
    const load = src => new Promise(ok => { const e = document.createElement('script'); self.SOUND = text => { e.remove(); ok(text); }; e.onerror = () => { e.remove(); ok(null); }; e.src = src; document.head.append(e); });
    /** 音 w の i 番目の部分 ([左, 右] か、ブラウザーが戻した音)。始めの部分と、短いもの (くり返しのため) は覚えておく */
    function part(w, i) {
      const v = w.kept.get(i) || (last = last.then(async () => { const text = await load(w.files[i][0]); return text && (w.wavpack ? unpack : decode)(text); }));
      if (!i || w.files.length < 6) w.kept.set(i, v);
      return v;
    }
    /** 8 秒先まで並べる。始まりは、いつもサンプルの境目に (間だと、値が変わってしまう) */
    async function fill(w, turn) {
      if (w.busy === turn || zero !== zero) return;
      w.busy = turn;
      while (turn === live && w.at < w.files.length) {
        const [, first, count] = w.files[w.at], when = zero + w.laps * lap + first;
        if (when / rate > ctx.currentTime + 8) break;
        const v = await part(w, w.at);
        if (turn !== live) return;
        const late = Math.max(0, Math.ceil(ctx.currentTime * rate) - when);
        if (v && late < count) {
          const n = ctx.createBufferSource();
          let b = v;
          if (Array.isArray(v)) { b = ctx.createBuffer(2, v[0].length, rate); b.copyToChannel(v[0], 0); b.copyToChannel(v[1], 1); }
          n.buffer = b; n.connect(ctx.destination);
          n.start((when + late) / rate, late / rate);
        }
        if (++w.at === w.files.length && D.loop) { w.at = 0; w.laps++; }
      }
      w.busy = 0;
    }
    for (const w of rows) part(w, 0);
    return {
      async start() {
        const turn = ++live;
        ctx?.close();
        ctx = attempt(() => new AudioContext({ sampleRate: rate, latencyHint: 'playback' }), () => new AudioContext());
        zero = NaN;
        // 始めの部分の用意ができてから、鳴らす時刻を決める
        for (const w of rows) { w.at = w.laps = 0; await part(w, 0); }
        if (turn !== live) return;
        zero = Math.round((ctx.currentTime + .1) * rate);
        for (const w of rows) fill(w, turn);
      },
      /** 今聞こえている所 (鳴り始めるまでは負) */
      time() {
        const o = ctx.getOutputTimestamp?.(), heard = o?.performanceTime > 0 ? Math.min(ctx.currentTime, o.contextTime + (performance.now() - o.performanceTime) / 1000) : ctx.currentTime - (ctx.outputLatency || ctx.baseLatency || 0);
        return ctx.state === 'running' ? heard - zero / rate : NaN;
      },
      low: () => false,
      tick() { for (const w of rows) fill(w, live); },
      pause() { ctx.suspend(); },
      resume() { ctx.resume(); },
    };
  }
  /** ブラウザーに任せる音 (長い Opus・FLAC): 読みながら鳴らす */
  function plain(D, s) {
    const e = new Audio(s.src);
    e.preload = 'auto'; e.loop = !!D.loop;
    return {
      e,
      start() { e.currentTime = 0; return e.play(); },
      // 終わっていれば、終わりの時刻 (画面が隠れている間に、音だけが終わることがある)
      time: () => e.ended ? D.end : e.paused || e.readyState < 3 ? NaN : e.currentTime,
      low: () => !e.error && !e.ended && e.readyState < 3,
      tick() {},
      pause() { e.pause(); },
      resume() { if (!e.ended) e.play().catch(() => {}); },
    };
  }

  function start(D, canvas) {
    const g = canvas.getContext('2d'), end = D.end ?? Infinity;
    let last = 0, key;
    D.pictures = (D.images || []).map(src => { const i = new Image(); i.onload = () => show(last); i.src = src; return i; });
    // 動画は、キャンバスの下に置いて、そのまま見せる (ブラウザーが画面の更新に合わせて出すので、なめらか)。
    // 文字・アニメーションの間に重ねる、透過のある動画 (lane のあるもの) は、見せずに、キャンバスに描く
    const videos = [...(D.videos || []), ...(D.floats || [])].map(v => {
      const e = document.createElement('video');
      e.muted = e.playsInline = true; e.preload = 'auto'; e.src = v.src;
      // 終わりの時刻は、コマの数からの計算と曲の長さからの計算で、最後の桁が違うことがある
      e.loop = !!D.loop && v.from === 0 && Math.abs(v.to - end) < .5 / D.fps;
      e.onseeked = e.onloadeddata = () => { if (!going) show(last); };
      e.onerror = () => { const n = document.querySelector('.note') || document.body.appendChild(Object.assign(document.createElement('div'), { className: 'note' })); n.textContent = D.failed; };
      e.style.background = v.lane !== undefined ? 'transparent' : v.clear ? D.paper || 'transparent' : '#000';
      canvas.before(e);
      return { ...v, e };
    });
    // 1 つ目に、絵とほかの音を合わせる
    const laid = (D.sounds || []).filter(s => s.files), sounds = [...laid.length ? [deck(D, laid)] : [], ...(D.sounds || []).filter(s => s.src).map(s => plain(D, s))];
    const at = t => videos.find(v => v.lane === undefined && t >= v.from && t < v.to);
    const above = t => videos.filter(v => v.lane !== undefined && t >= v.from && t < v.to).sort((a, b) => a.lane - b.lane);

    /** 絵の置き場所 (キャンバスの画素): [x, y, 幅, 高さ] */
    function area() {
      const W = canvas.width, H = canvas.height, z = Math.min(W / D.width, H / D.height), w = Math.round(D.width * z), h = Math.round(D.height * z);
      return [(W - w) >> 1, (H - h) >> 1, w, h];
    }
    function show(t) {
      last = t;
      const r = area(), view = [r[2] / D.width, 0, 0, r[3] / D.height, r[0], r[1]], mixed = scene(D, t).some(n => n.blend), under = at(t), tops = above(t);
      let nodes = scene(D, t);
      for (const v of videos) v.e.style.visibility = v === under ? 'visible' : 'hidden';
      g.setTransform(1, 0, 0, 1, 0, 0); g.globalAlpha = 1; g.globalCompositeOperation = 'source-over'; g.imageSmoothingQuality = 'high';
      g.clearRect(0, 0, canvas.width, canvas.height);
      g.save(); g.beginPath(); g.rect(...r); g.clip();
      // 混ぜ方のあるものには、下の映像の画素が要るので、キャンバスにも描く
      if (D.paper && (!under || mixed)) { g.fillStyle = D.paper; g.fillRect(...r); }
      if (under && mixed && under.e.readyState > 1) g.drawImage(under.e, ...r);
      // アニメーションだけのときは、紙の色と混ざらないように、別の紙に描いてから重ねる
      if (mixed && D.paper && !D.solid) { const s = sheet(g); draw(D, s, nodes, view); lay(g, s, 1, 'source-over'); }
      else {
        for (const v of tops) {
          draw(D, g, nodes.filter(n => n.lane < v.lane), view);
          nodes = nodes.filter(n => !(n.lane < v.lane));
          g.setTransform(1, 0, 0, 1, 0, 0); g.globalAlpha = 1;
          if (v.e.readyState > 1) g.drawImage(v.e, ...r);
        }
        draw(D, g, nodes, view);
      }
      g.restore();
      key = tops.length || under && mixed ? undefined : state(D, t) + videos.indexOf(under);
    }
    fit(canvas, (w, h) => {
      canvas.width = w; canvas.height = h;
      const k = canvas.clientWidth / w || 1, r = area();
      for (const v of videos) ['left', 'top', 'width', 'height'].forEach((s, i) => { v.e.style[s] = `${r[i] * k}px`; });
      show(last);
    });

    const smooth = !D.limit && flows(D);
    let going = false, held = false, t = 0, before = 0, gap = 1000 / 60, fine = 0, timer;
    /** 2 つの時刻の差 (秒)。くり返しの継ぎ目をまたぐときは、近い方で */
    const off = (a, b) => { const d = a - b; return D.loop && Math.abs(d) > end / 2 ? d - Math.sign(d) * end : d; };
    const wrap = a => D.loop && end < Infinity ? ((a % end) + end) % end : a;
    /** e を時刻 want に合わせる: 大きなずれは頭出しで、小さなずれは再生の速さで直す */
    function pull(e, want, wide, near, slow, fast) {
      const d = off(want, e.currentTime);
      if (Math.abs(d) > wide) { e.currentTime = Math.max(0, want); e.playbackRate = 1; e.fixing = false; return; }
      e.fixing = Math.abs(d) > (e.fixing ? near : near * 3);
      const k = e.fixing ? 1 + clamp(Math.round(d * 400) / 100, slow, fast) : 1;
      if (e.playbackRate !== k) e.playbackRate = k;
    }
    /** 動画 e の、読み込んである先の長さ (秒) */
    function ahead(e) {
      const b = e.buffered, at = e.currentTime;
      for (let i = 0; i < b.length; i++) if (b.start(i) <= at + .1 && at <= b.end(i)) return e.duration - b.end(i) < .1 ? Infinity : b.end(i) - at;
      return 0;
    }
    const lead = () => sounds.map(s => s.time()).find(v => v === v);
    /** 音の用意と、2 つ目からの音のずれ。画面が隠れている間も続ける */
    function keep() {
      const a = lead();
      for (const s of sounds) {
        s.tick();
        if (s !== sounds[0] && s.time() === s.time() && a > 0) pull(s.e, wrap(a), .5, .006, -.05, .05);
      }
    }
    function go(ms) {
      if (!going) return;
      requestAnimationFrame(go);
      const dt = before ? Math.min(1000, ms - before) : 0, now0 = wrap(t), live = videos.filter(v => now0 >= v.from && now0 < v.to);
      before = ms;
      if (dt) gap += (Math.min(50, dt) - gap) * .1;
      // 読み込みが追いつかないときは、音と絵をそろえて止め、少し先まで読めるのを待つ
      const slow = live.some(v => !v.e.error && !v.e.ended && (v.e.readyState < 3 || (held ? ahead(v.e) < 2 : ahead(v.e) < .5 && off(now0 - v.from, v.e.currentTime) > .25)));
      if (!slow && !sounds.some(s => s.low())) fine = ms;
      if (held !== ms - fine > (held ? 0 : 400)) { held = !held; for (const s of sounds) held ? s.pause() : s.resume(); if (held) for (const v of live) v.e.pause(); }
      if (held) return;
      // 音に合わせる。音の時計は少し粗いので、画面の更新の間は時計で進めて、少しずつ寄せる
      const a = lead();
      if (a < 0) return void (t = 0);
      t += dt / 1000;
      if (a !== undefined) { const d = off(wrap(a), wrap(t)); t += Math.abs(d) > .3 ? d : d * .05; }
      if (t >= end && !D.loop) { stop(); show(Math.max(0, end - .5 / D.fps)); return over(); }
      const now = wrap(t);
      for (const v of videos) {
        // 次の動画は、動き出すまでにかかる分だけ早く
        // (終わりまで再生した動画は、止まっている。頭に戻しておかないと、次の周の始めに、最後の絵が出る)
        if (now < v.from - .05 || now >= v.to) { if (!v.e.paused) v.e.pause(); if (v.e.currentTime) v.e.currentTime = 0; continue; }
        if (v.e.ended && now - v.from < v.e.duration - .1) v.e.currentTime = Math.max(0, now - v.from);
        if (v.e.paused && !v.e.ended) v.e.play().catch(() => {});
        if (now >= v.from && v.e.readyState > 2 && !v.e.seeking) pull(v.e, now - v.from, 1, .008, -.5, 1);
      }
      // 描くのは、いつも画面の更新 1 回につき 1 回まで。設定の FPS に制限するときは、コマの区切りを、更新と更新の真ん中に置く (同じ所だと、
      // 更新の時刻のわずかな揺れで、コマが飛んだり重なったりする)
      const f = Math.min(Math.floor((now + gap / 2000) * D.fps), Math.round(end * D.fps) - 1), at0 = smooth ? now : f / D.fps + 1e-6;
      if (key === undefined || key !== state(D, at0) + videos.indexOf(at(at0))) show(at0);
    }
    function run() { going = true; held = false; before = 0; fine = performance.now(); timer = setInterval(keep, 250); requestAnimationFrame(go); }
    function stop() { going = false; clearInterval(timer); for (const s of sounds) s.pause(); for (const v of videos) v.e.pause(); }
    async function begin() {
      t = 0;
      for (const v of videos) if (v.e.currentTime) v.e.currentTime = 0;
      // 音が鳴り始めてから、絵を動かす。並べて鳴らす音は、用意ができてから鳴り始めるので、ほかの音は、それまで音を消して、頭をそろえる
      // (押された瞬間に始めないと、ブラウザーが断ることがある)
      const [first, ...rest] = sounds, late = first && !first.e ? rest : [];
      for (const s of late) s.e.muted = true;
      await Promise.allSettled(sounds.map(s => s.start()));
      if (late.length) {
        const wait = -first.time();
        if (wait > 0) await new Promise(ok => setTimeout(ok, wait * 1000));
        for (const s of late) { s.e.currentTime = 0; s.e.muted = false; }
      }
      run();
    }
    function resume() { for (const s of sounds) s.resume(); run(); }

    // 音があるときは、見る人が 1 回押すまで、ブラウザーは再生しない。終わったあと・止めたときも、同じボタンを出す
    let button;
    function ask(then) {
      button ||= document.body.appendChild(Object.assign(document.createElement('button'), { type: 'button', className: 'play', ariaLabel: D.label || 'Play' }));
      button.hidden = false;
      button.onclick = e => { e.stopPropagation(); button.hidden = true; then(); };
    }
    const over = () => { if (D.solid) ask(begin); };
    // キーボードの再生・停止のキーなどで、音だけが止まった・動き出した: 絵も合わせる
    for (const { e } of sounds) {
      e?.addEventListener('pause', () => { if (going && !held && e.paused && !e.ended) { stop(); ask(resume); } });
      e?.addEventListener('play', () => { if (!going && !e.paused && button && !button.hidden) button.click(); });
    }
    if (D.solid) {
      const toggle = () => { if (going) { stop(); ask(resume); } else if (button && !button.hidden) button.click(); };
      canvas.addEventListener('click', toggle);
      addEventListener('keydown', e => { if (e.code === 'Space') { e.preventDefault(); toggle(); } });
    }
    if (sounds.length) ask(begin); else begin();
    return show;
  }

  return { start, scene, symbol, matrix, mul, points, outline, bend, ease };
})();
if (typeof module !== 'undefined') module.exports = Player;
