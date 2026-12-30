/* WavPack (ロスレス) の音を読む。LemonTea Video Tool が書き出した形 (2 チャンネル・32 ビット float) だけを読む小さなもの */
'use strict';
/** 裏のスレッドにも、このまま渡して使う */
function WavPackReader() {
  /** 2 ** (n / 256) を 8 ビットの対数で書いた値 → 数 */
  const EXP = Array.from({ length: 256 }, (_, i) => Math.round(256 * 2 ** (i / 256)));
  const exp = n => { if (n < 0) return -exp(-n); const v = EXP[n & 255], s = n >> 8; return s <= 9 ? v >> (9 - s) : v << (s - 9); };

  /** 下のビットから順に読む */
  class Bits {
    constructor(b, at, end) { this.b = b; this.at = at; this.end = end; this.v = 0; this.n = 0; }
    one() {
      if (!this.n) { this.v = this.at < this.end ? this.b[this.at++] : 255; this.n = 8; }
      const r = this.v & 1; this.v >>= 1; this.n--; return r;
    }
    get(n) { let r = 0; for (let i = 0; i < n; i++) r += this.one() * 2 ** i; return r; }
    /** 続く 1 の数 (limit まで) */
    ones(limit) { let n = 0; while (n < limit && this.one()) n++; return n; }
    /** 長さの分からない数: 桁の数だけ 1 が続き、そのあとに中身 */
    big() { const n = this.ones(33); return n < 2 ? n : this.get(n - 1) + 2 ** (n - 1); }
  }

  /** 1 つのチャンネルの、次の値の大きさの見込み */
  const guess = m => [(m[0] >> 4) + 1, (m[1] >> 4) + 1, (m[2] >> 4) + 1];
  const up = (m, k, d) => { m[k] += (((m[k] + d) / d) | 0) * 5; };
  const down = (m, k, d) => { m[k] -= (((m[k] + d - 2) / d) | 0) * 2; };

  /** 予測との差の並びを読む。`ch` は中身のチャンネルの数 */
  function words(bs, med, count, ch, out) {
    let zeros = 0, held0 = false, held1 = 0;
    for (let i = 0; i < count * ch; i++) {
      const m = med[ch === 2 ? i & 1 : 0];
      if (med[0][0] < 2 && med[1][0] < 2 && !held0 && !held1) {
        // 静かな所: 0 の続く数
        if (zeros) { if (--zeros) { out[i] = 0; continue; } }
        else if ((zeros = bs.big())) { med[0].fill(0); med[1].fill(0); out[i] = 0; continue; }
      }
      let n;
      if (held0) { n = 0; held0 = false; }
      else {
        n = bs.ones(17);
        if (n >= 16) n = bs.big() + 16;
        const last = n & 1;
        n = held1 ? (n >> 1) + 1 : n >> 1;
        held1 = last; held0 = !last;
      }
      const g = guess(m);
      let low = 0, wide;
      if (n === 0) { wide = g[0]; down(m, 0, 128); }
      else {
        low = g[0]; up(m, 0, 128);
        if (n === 1) { wide = g[1]; down(m, 1, 64); }
        else {
          low += g[1]; up(m, 1, 64); wide = g[2];
          if (n === 2) down(m, 2, 32); else { low += (n - 2) * g[2]; up(m, 2, 32); }
        }
      }
      // 0 〜 wide - 1 の数を、なるべく少ないビットで
      if (wide > 1) {
        const bits = 32 - Math.clz32(wide - 1), spare = 2 ** bits - wide;
        let v = bs.get(bits - 1);
        if (v >= spare) v = v * 2 - spare + bs.one();
        low += v;
      }
      out[i] = bs.one() ? ~low : low;
    }
  }

  const apply = (w, s) => Math.floor((w * s + 512) / 1024);
  /** 予測の重みを、当たり外れに合わせて動かす */
  const learn = (w, d, a, b) => a && b ? (a ^ b) < 0 ? w - d : w + d : w;
  const learnIn = (w, d, a, b) => a && b ? (a ^ b) < 0 ? Math.max(w - d, -1024) : Math.min(w + d, 1024) : w;

  /** 予測 1 回分を戻す (2 チャンネル) */
  function pass2(p, v, count) {
    const { term, delta, a, b } = p;
    let [wa, wb] = p.w, m = 0;
    for (let i = 0; i < count * 2; i += 2) {
      const x = v[i], y = v[i + 1];
      if (term > 8) {
        const next = s => term === 17 ? 2 * s[0] - s[1] | 0 : (3 * s[0] - s[1]) >> 1, sa = next(a), sb = next(b);
        a[1] = a[0]; b[1] = b[0];
        v[i] = a[0] = apply(wa, sa) + x | 0; wa = learn(wa, delta, sa, x);
        v[i + 1] = b[0] = apply(wb, sb) + y | 0; wb = learn(wb, delta, sb, y);
      } else if (term > 0) {
        const k = (m + term) & 7, sa = a[m], sb = b[m];
        v[i] = a[k] = apply(wa, sa) + x | 0; wa = learn(wa, delta, sa, x);
        v[i + 1] = b[k] = apply(wb, sb) + y | 0; wb = learn(wb, delta, sb, y);
        m = (m + 1) & 7;
      } else if (term === -1) {
        const s = x + apply(wa, a[0]) | 0; wa = learnIn(wa, delta, a[0], x);
        v[i] = s; v[i + 1] = y + apply(wb, s) | 0; wb = learnIn(wb, delta, s, y); a[0] = v[i + 1];
      } else if (term === -2) {
        const s = y + apply(wb, b[0]) | 0; wb = learnIn(wb, delta, b[0], y);
        v[i + 1] = s; v[i] = x + apply(wa, s) | 0; wa = learnIn(wa, delta, s, x); b[0] = v[i];
      } else {
        const s = x + apply(wa, a[0]) | 0, t = y + apply(wb, b[0]) | 0;
        wa = learnIn(wa, delta, a[0], x); wb = learnIn(wb, delta, b[0], y);
        v[i] = b[0] = s; v[i + 1] = a[0] = t;
      }
    }
  }
  /** 予測 1 回分を戻す (左右が同じ音で、中身が 1 チャンネルのとき) */
  function pass1(p, v, count) {
    const { term, delta, a } = p;
    let w = p.w[0], m = 0;
    for (let i = 0; i < count; i++) {
      const x = v[i];
      let s, k = 0;
      if (term > 8) { s = term === 17 ? 2 * a[0] - a[1] | 0 : (3 * a[0] - a[1]) >> 1; a[1] = a[0]; }
      else { s = a[m]; k = (m + term) & 7; m = (m + 1) & 7; }
      v[i] = a[k] = apply(w, s) + x | 0; w = learn(w, delta, s, x);
    }
  }

  const bits32 = new Uint32Array(1), asFloat = new Float32Array(bits32.buffer);
  /** 整数にしてあった値を、32 ビットの小数に戻す。`f` は [印, ずらし, 一番大きい指数]、`more` は入りきらなかったビット */
  function float(v, f, more) {
    if (!v) {
      let r = 0;
      if (more && f[0] & 8) {
        if (more.one()) { r = more.get(23); if (f[2] >= 25) r += more.get(8) * 2 ** 23; r += more.one() * 2 ** 31; }
        else if (f[0] & 16) r = more.one() * 2 ** 31;
      }
      bits32[0] = r; return asFloat[0];
    }
    const sign = v < 0 ? 2 ** 31 : 0;
    let n = Math.abs(v) * 2 ** f[1], e = f[2];
    if (n >= 0x1000000) { n = more && more.one() ? more.get(23) : 0; e = 255; }
    else if (e) {
      let shift = 0;
      while (n < 0x800000 && --e) { n *= 2; shift++; }
      if (shift) {
        if (f[0] & 1 || (f[0] & 2 && more && more.one())) n += 2 ** shift - 1;
        else if (f[0] & 4 && more) n += more.get(shift);
      }
    }
    bits32[0] = sign + e * 2 ** 23 + n % 0x800000;
    return asFloat[0];
  }

  /** かたまり 1 つ (at から) を読む。戻り値は [次の始まり, 音の数, 左, 右] */
  function block(b, at) {
    const u16 = p => b[p] | b[p + 1] << 8, s16 = p => u16(p) << 16 >> 16, u32 = p => (u16(p) | u16(p + 2) << 16) >>> 0;
    const end = at + 8 + u32(at + 4), count = u32(at + 20), flags = u32(at + 24), ch = flags & 0x40000004 ? 1 : 2;
    let passes = [], med = [[0, 0, 0], [0, 0, 0]], f = null, bs = null, more = null, p = at + 32;
    while (p < end) {
      const id = b[p], large = id & 0x80, words = large ? b[p + 1] | b[p + 2] << 8 | b[p + 3] << 16 : b[p + 1], from = p + (large ? 4 : 2), to = from + words * 2, size = words * 2 - (id & 0x40 ? 1 : 0);
      let q = from;
      switch (id & 0x3f) {
        // 予測の決まり (使う順と逆に並ぶ)、その重み、始めの値
        case 2: for (let i = size - 1; i >= 0; i--) passes.push({ term: (b[from + i] & 31) - 5, delta: b[from + i] >> 5, w: [0, 0], a: new Int32Array(8), b: new Int32Array(8) }); break;
        case 3: {
          const get = () => { let w = (b[q++] << 24 >> 24) * 8; if (w > 0) w += (w + 64) >> 7; return w; };
          for (let i = passes.length - 1; i >= 0 && q < from + size; i--) { passes[i].w[0] = get(); if (ch === 2) passes[i].w[1] = get(); }
          break;
        }
        case 4: {
          const get = () => { const v = exp(s16(q)); q += 2; return v; };
          for (let i = passes.length - 1; i >= 0 && q < from + size; i--) {
            const s = passes[i];
            if (s.term > 8) { s.a[0] = get(); s.a[1] = get(); if (ch === 2) { s.b[0] = get(); s.b[1] = get(); } }
            else if (s.term < 0) { s.a[0] = get(); s.b[0] = get(); }
            else for (let k = 0; k < s.term; k++) { s.a[k] = get(); if (ch === 2) s.b[k] = get(); }
          }
          break;
        }
        case 5: for (let c = 0; c < ch; c++) for (let k = 0; k < 3; k++) { med[c][k] = exp(s16(q)); q += 2; } break;
        case 8: f = [b[from], b[from + 1], b[from + 2]]; break;
        case 10: bs = new Bits(b, from, from + size); break;
        case 12: more = new Bits(b, from + 4, from + size); break;
      }
      p = to;
    }
    const left = new Float32Array(count), right = new Float32Array(count);
    if (!count || !bs) return [end, count, left, right];
    const v = new Int32Array(count * ch);
    words(bs, med, count, ch, v);
    for (const s of passes) (ch === 2 ? pass2 : pass1)(s, v, count);
    if (ch === 2 && flags & 16) for (let i = 0; i < v.length; i += 2) { v[i + 1] = v[i + 1] - (v[i] >> 1) | 0; v[i] = v[i] + v[i + 1] | 0; }
    // 読み違いがないか
    let sum = 0xffffffff;
    if (ch === 2) for (let i = 0; i < v.length; i += 2) sum = Math.imul(sum, 9) + Math.imul(v[i], 3) + v[i + 1] | 0;
    else for (let i = 0; i < v.length; i++) sum = Math.imul(sum, 3) + v[i] | 0;
    if (sum >>> 0 !== u32(at + 28)) throw Error('WavPack の中身が壊れています');
    const low = (flags >> 13) & 31, scale = 1 / 2 ** (8 * (flags & 3) + 7);
    const one = f && flags & 128 ? x => float(x, f, more) : x => (x << low) * scale;
    for (let i = 0; i < count; i++) { if (ch === 2) { left[i] = one(v[i * 2]); right[i] = one(v[i * 2 + 1]); } else left[i] = right[i] = one(v[i]); }
    return [end, count, left, right];
  }

  /** かたまりの始まりか ("wvpk") */
  const starts = (b, at) => at + 32 <= b.length && b[at] === 0x77 && b[at + 1] === 0x76 && b[at + 2] === 0x70 && b[at + 3] === 0x6b;
  /** いくつかのかたまりをつないで読む: [左, 右] */
  function decode(bytes) {
    const parts = [];
    let at = 0, n = 0;
    while (starts(bytes, at)) { const r = block(bytes, at); at = r[0]; n += r[1]; parts.push(r); }
    const left = new Float32Array(n), right = new Float32Array(n);
    let to = 0;
    for (const [, c, l, r] of parts) { left.set(l, to); right.set(r, to); to += c; }
    return [left, right];
  }
  return { decode };
}
const WavPack = WavPackReader();
if (typeof module !== 'undefined') module.exports = WavPack;
