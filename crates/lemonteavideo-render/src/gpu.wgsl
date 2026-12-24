// GPU での合成（gpu.rs）のシェーダー。CPU の合成（compose.rs）と同じ計算をする。
// どの描画も画面全体を覆う三角形 1 つで、範囲は鋏（シザー）で絞る。

struct U {
    a: vec4<f32>,
    b: vec4<f32>,
    c: vec4<f32>,
    m: vec4<u32>,
    d: vec4<f32>,
    e: vec4<f32>,
    f: vec4<f32>,
    g: vec4<f32>,
    h: vec4<f32>,
    i: vec4<f32>,
    j: vec4<f32>,
    // 帯に分けた合成（gpu.rs の「帯」）: 描く先と読む画像が、段の全体の絵のどこからか (x, y)、段の全体の大きさ (幅, 高さ)。
    // 分けないときは (0, 0, 幅, 高さ)
    o: vec4<f32>,
};

@group(0) @binding(0) var<uniform> u: U;
@group(1) @binding(0) var t0: texture_2d<f32>;
@group(1) @binding(1) var t1: texture_2d<f32>;
@group(1) @binding(2) var t2: texture_2d<f32>;
@group(1) @binding(3) var smp: sampler;
// 色補正（fs_grade だけ）: グレードのプログラム（core の `grade::Program` の f32 の並び）
@group(2) @binding(0) var<storage, read> prog: array<f32>;

@vertex
fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let x = f32((i << 1u) & 2u);
    let y = f32(i & 2u);
    return vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
}

// 素材の変換: プリマルチプライドの RGBA にする。
// m.x: 0 = RGBA8（ストレートアルファ）、1 = YUV 4:2:0、2 = YUV 4:4:4、3 = YUV 4:2:2（YUV はリミテッドレンジ）
// a = (kr, kb, kg, 0)、b = (幅, 高さ, 色差の幅, 色差の高さ)、c.x = 読んだ値 → 0〜255 の目盛りの倍率
// （8 ビットは 0〜1 で読めるので 255、10 ビットは 0〜1023 の値のまま送るので 1/4）
@fragment
fn fs_convert(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let p = vec2<i32>(pos.xy);
    if (u.m.x == 0u) {
        let c = textureLoad(t0, p, 0);
        return vec4<f32>(c.rgb * c.a, c.a);
    }
    let yv = textureLoad(t0, p, 0).r;
    var cb: f32;
    var cr: f32;
    if (u.m.x == 1u) {
        // 4:2:0 の色差は、横は左の画素の位置、縦は 2 行の間（MPEG-2 と同じ）。双線形で補間する
        let uv = vec2<f32>((floor(pos.x) * 0.5 + 0.5) / u.b.z, (pos.y * 0.5) / u.b.w);
        if (u.m.y == 1u) {
            // NV12 / P010: 色差は 1 面に Cb, Cr の 2 成分
            let c = textureSampleLevel(t1, smp, uv, 0.0);
            cb = c.r;
            cr = c.g;
        } else {
            cb = textureSampleLevel(t1, smp, uv, 0.0).r;
            cr = textureSampleLevel(t2, smp, uv, 0.0).r;
        }
    } else if (u.m.x == 3u) {
        // 4:2:2 の色差は、横は 4:2:0 と同じ（左の画素の位置）、縦は同じ行
        let uv = vec2<f32>((floor(pos.x) * 0.5 + 0.5) / u.b.z, pos.y / u.b.w);
        cb = textureSampleLevel(t1, smp, uv, 0.0).r;
        cr = textureSampleLevel(t2, smp, uv, 0.0).r;
    } else {
        cb = textureLoad(t1, p, 0).r;
        cr = textureLoad(t2, p, 0).r;
    }
    return yuv_rgb(yv, cb, cr);
}

fn yuv_rgb(yv: f32, cb: f32, cr: f32) -> vec4<f32> {
    let k = u.c.x;
    let y = (yv * k - 16.0) / 219.0;
    let pb = (cb * k - 128.0) / 224.0;
    let pr = (cr * k - 128.0) / 224.0;
    let kr = u.a.x;
    let kb = u.a.y;
    let kg = u.a.z;
    let r = y + 2.0 * (1.0 - kr) * pr;
    let b = y + 2.0 * (1.0 - kb) * pb;
    let g = (y - kr * r - kb * b) / kg;
    return vec4<f32>(clamp(vec3<f32>(r, g, b), vec3<f32>(0.0), vec3<f32>(1.0)), 1.0);
}

// 素材の一部だけの変換（帯に分けた合成で、素材が GPU の画像 1 枚の上限を超えるとき）。素材の全体の座標で考える:
// g.xy = 描く先の左上、d.xy = t0 の左上、e = t1 の色差の (左上 x, y, 幅, 高さ)、f = 隣の NV12 の色差 t2 の (同じ。幅 0 ならなし)、
// h.xy = 全体の色差の大きさ。m.x = `fs_convert` と同じ、m.y: 0 = 色差は t1・t2 の 2 面、1 = NV12 / P010（t1 に 2 成分）
fn win_uv(i: vec2<i32>) -> vec2<f32> {
    let a = clamp(i, vec2<i32>(0), vec2<i32>(u.h.xy) - vec2<i32>(1));
    let q = a - vec2<i32>(u.e.xy);
    if (u.m.y == 0u) {
        return vec2<f32>(textureLoad(t1, q, 0).r, textureLoad(t2, q, 0).r);
    }
    let n = vec2<i32>(u.e.zw);
    if (u.f.z == 0.0 || (q.x >= 0 && q.y >= 0 && q.x < n.x && q.y < n.y)) {
        return textureLoad(t1, clamp(q, vec2<i32>(0), n - vec2<i32>(1)), 0).rg;
    }
    return textureLoad(t2, clamp(a - vec2<i32>(u.f.xy), vec2<i32>(0), vec2<i32>(u.f.zw) - vec2<i32>(1)), 0).rg;
}

@fragment
fn fs_convert_win(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let p = vec2<i32>(pos.xy) + vec2<i32>(u.g.xy);
    let c = textureLoad(t0, p - vec2<i32>(u.d.xy), 0);
    if (u.m.x == 0u) {
        return vec4<f32>(c.rgb * c.a, c.a);
    }
    var uv: vec2<f32>;
    if (u.m.x == 2u) {
        uv = win_uv(p);
    } else {
        // `fs_convert` の双線形の補間と同じ位置（横は左の画素、縦は 4:2:0 なら 2 行の間、4:2:2 なら同じ行）
        let cx = f32(p.x) * 0.5;
        let cy = select(f32(p.y), (f32(p.y) + 0.5) * 0.5 - 0.5, u.m.x == 1u);
        let i0 = vec2<i32>(i32(floor(cx)), i32(floor(cy)));
        let t = vec2<f32>(cx - floor(cx), cy - floor(cy));
        let top = mix(win_uv(i0), win_uv(i0 + vec2<i32>(1, 0)), t.x);
        let bot = mix(win_uv(i0 + vec2<i32>(0, 1)), win_uv(i0 + vec2<i32>(1, 1)), t.x);
        uv = mix(top, bot, t.y);
    }
    return yuv_rgb(c.r, uv.x, uv.y);
}

// 拡大（バイキュービック。swscale の既定と同じ B = 0、C = 0.6 の係数。端の画素を延ばす）。
// t0 = 元の大きさの画像（プリマルチプライド）、b = (元の幅, 元の高さ, 出力の幅, 出力の高さ)、o.xy = 描く先の左上（出力の座標）、
// d.xy = t0 の左上（元の座標）
fn cubic(x: f32) -> f32 {
    let a = abs(x);
    if (a < 1.0) {
        return 1.4 * a * a * a - 2.4 * a * a + 1.0;
    }
    if (a < 2.0) {
        return -0.6 * a * a * a + 3.0 * a * a - 4.8 * a + 2.4;
    }
    return 0.0;
}

@fragment
fn fs_scale(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let src = u.b.xy;
    let s = (pos.xy + u.o.xy) * src / u.b.zw - vec2<f32>(0.5);
    let f = floor(s);
    let t = s - f;
    let hi = vec2<i32>(src) - vec2<i32>(1);
    var acc = vec4<f32>(0.0);
    var wsum = 0.0;
    for (var j = -1; j <= 2; j++) {
        let wy = cubic(f32(j) - t.y);
        for (var i = -1; i <= 2; i++) {
            let wgt = cubic(f32(i) - t.x) * wy;
            let p = clamp(vec2<i32>(f) + vec2<i32>(i, j), vec2<i32>(0), hi);
            acc += textureLoad(t0, p - vec2<i32>(u.d.xy), 0) * wgt;
            wsum += wgt;
        }
    }
    let c = acc / wsum;
    // 行き過ぎ（リンギング）を 8 ビットと同じ範囲に収める
    let a = clamp(c.a, 0.0, 1.0);
    return vec4<f32>(clamp(c.rgb, vec3<f32>(0.0), vec3<f32>(a)), a);
}

// size = 画像の全体の大きさ、org = t0 の左上（全体の座標）
fn texel(p: vec2<i32>, size: vec2<i32>, org: vec2<i32>) -> vec4<f32> {
    if (p.x < 0 || p.y < 0 || p.x >= size.x || p.y >= size.y) {
        return vec4<f32>(0.0);
    }
    return textureLoad(t0, p - org, 0);
}

fn bilinear(uu0: f32, vv0: f32, iw: f32, ih: f32) -> vec4<f32> {
    let uu = clamp(uu0, 0.0, iw - 1.0);
    let vv = clamp(vv0, 0.0, ih - 1.0);
    let f = floor(vec2<f32>(uu, vv));
    let t = vec2<f32>(uu, vv) - f;
    let i0 = vec2<i32>(f);
    let size = vec2<i32>(i32(iw), i32(ih));
    let org = vec2<i32>(u.d.zw);
    let c00 = texel(i0, size, org);
    let c10 = texel(i0 + vec2<i32>(1, 0), size, org);
    let c01 = texel(i0 + vec2<i32>(0, 1), size, org);
    let c11 = texel(i0 + vec2<i32>(1, 1), size, org);
    let top = c00 + (c10 - c00) * t.x;
    let bot = c01 + (c11 - c01) * t.x;
    return top + (bot - top) * t.y;
}

// 配置して描く。m.x: 0 = 画像（t0、プリマルチプライド）、1 = 単色（c）
// a = (中心 x, 中心 y, cos, sin)、b = (1 / 拡大率, 画像の幅, 画像の高さ, 不透明度)、c = (1 / 縦の拡大率, 拡大率, 縦の拡大率, -)
// m.y・m.z = 横・縦のタップの数（表示比率で縮める向きを多タップの平均で読む。1 ならバイリニア）、d.xy = 横・縦の幅（画像の画素）、d.zw = t0 の左上（画像の全体の座標）
// 画像の外は読まずに端の画素を延ばし、端は出力の画素が画像に覆われる割合で薄くする（CPU の `draw_image` の `edge_cover` と同じ）
@fragment
fn fs_draw(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    if (u.m.x == 1u) {
        return u.c;
    }
    let dx = pos.x + u.o.x - u.a.x;
    let dy = pos.y + u.o.y - u.a.y;
    let cs = u.a.z;
    let sn = u.a.w;
    let inv = u.b.x;
    let iw = u.b.y;
    let ih = u.b.z;
    // 出力の画素 → 画像の座標（逆回転・逆拡大）
    let uu0 = (dx * cs + dy * sn) * inv + iw * 0.5 - 0.5;
    let vv0 = (-dx * sn + dy * cs) * u.c.x + ih * 0.5 - 0.5;
    let cover = edge_cover(uu0, iw, u.c.y) * edge_cover(vv0, ih, u.c.z);
    if (cover <= 0.0) {
        discard;
    }
    let nu = max(u.m.y, 1u);
    let nv = max(u.m.z, 1u);
    if (nu * nv == 1u) {
        return bilinear(uu0, vv0, iw, ih) * (u.b.w * cover);
    }
    var acc = vec4<f32>(0.0);
    for (var j = 0u; j < nv; j++) {
        let vj = vv0 + ((f32(j) + 0.5) / f32(nv) - 0.5) * u.d.y;
        for (var i = 0u; i < nu; i++) {
            let ui = uu0 + ((f32(i) + 0.5) / f32(nu) - 0.5) * u.d.x;
            acc += bilinear(ui, vj, iw, ih);
        }
    }
    return acc / f32(nu * nv) * (u.b.w * cover);
}

fn edge_cover(p: f32, n: f32, scale: f32) -> f32 {
    return clamp(min(p + 0.5, n - 0.5 - p) * scale + 0.5, 0.0, 1.0);
}

// トラックの画素 t をトラックマット（t1）で切り抜く。m.x: 0 = マットなし、1 = アルファ、2 = アルファの反転、3 = 輝度、4 = 輝度の反転、
// 5 = 輝度（黒背景の録画。黒と混ざる前の色に戻す。b.z = 色に掛けるマットのべき。`hdr::Target::on_black_power`）
fn matted(t: vec4<f32>, p: vec2<i32>) -> vec4<f32> {
    if (u.m.x == 0u) {
        return t;
    }
    let m = textureLoad(t1, p, 0);
    let a = clamp(m.a, 0.0, 1.0);
    // プリマルチプライドなので輝度は「明るさ × 不透明度」
    let luma = clamp(dot(u.a.yzw, m.rgb) / u.a.x, 0.0, 1.0);
    switch u.m.x {
        case 1u: { return t * a; }
        case 2u: { return t * (1.0 - a); }
        case 3u: { return t * luma; }
        case 4u: { return t * (1.0 - luma); }
        default: {
            let o = t.a * luma;
            return vec4<f32>(min(t.rgb * pow(luma, u.b.z), vec3<f32>(o)), o);
        }
    }
}

// トラック（t0）をトラックマット（t1。`matted`）で切り抜いてキャンバスへ
@fragment
fn fs_track(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let p = vec2<i32>(pos.xy);
    let t = textureLoad(t0, p, 0);
    let o = matted(t, p);
    // 下に重ねるときの係数（1 - アルファ）が負にならないように、アルファは 1 までにする（CPU の合成と同じ）
    return vec4<f32>(o.rgb, clamp(o.a, 0.0, 1.0));
}

// 仕上げ: RGBA8（プリマルチプライド、透明度つき）
@fragment
fn fs_out(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let c = textureLoad(t0, vec2<i32>(pos.xy), 0);
    let a = clamp(c.a, 0.0, 1.0);
    return vec4<f32>(clamp(c.rgb, vec3<f32>(0.0), vec3<f32>(a)), a);
}

// 書き出し: YUV（リミテッドレンジ）。キャンバスは黒の上に合成済みとして RGB を 0〜1 に切り詰める（CPU の `canvas_to_yuv` と同じ）。
// a = (kr, kb, kg, 0)、m.x = 1 なら 4:2:0（色差は 2x2 画素の平均）、2 なら 4:2:2（横 2 画素の平均）。
// o.xy = 描く先の左上 - キャンバスの左上（帯に分けた合成。分けないときは 0）
fn rgb_at(p: vec2<i32>) -> vec3<f32> {
    return clamp(textureLoad(t0, p + vec2<i32>(u.o.xy), 0).rgb, vec3<f32>(0.0), vec3<f32>(1.0));
}

fn luma(c: vec3<f32>) -> f32 {
    return u.a.x * c.r + u.a.z * c.g + u.a.y * c.b;
}

@fragment
fn fs_y(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let y = luma(rgb_at(vec2<i32>(pos.xy)));
    return vec4<f32>((16.0 + 219.0 * y) / 255.0, 0.0, 0.0, 1.0);
}

@fragment
fn fs_uv(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    var c: vec3<f32>;
    if (u.m.x == 1u) {
        let p = vec2<i32>(pos.xy) * 2;
        c = (rgb_at(p) + rgb_at(p + vec2<i32>(1, 0)) + rgb_at(p + vec2<i32>(0, 1)) + rgb_at(p + vec2<i32>(1, 1))) * 0.25;
    } else if (u.m.x == 2u) {
        let p = vec2<i32>(pos.xy) * vec2<i32>(2, 1);
        c = (rgb_at(p) + rgb_at(p + vec2<i32>(1, 0))) * 0.5;
    } else {
        c = rgb_at(vec2<i32>(pos.xy));
    }
    let y = luma(c);
    let cb = (128.0 + 224.0 * (c.b - y) / (2.0 * (1.0 - u.a.y))) / 255.0;
    let cr = (128.0 + 224.0 * (c.r - y) / (2.0 * (1.0 - u.a.x))) / 255.0;
    return vec4<f32>(clamp(cb, 0.0, 1.0), clamp(cr, 0.0, 1.0), 0.0, 1.0);
}

// 10 ビットの書き出し（R16Uint / Rg16Uint に 0〜1023）。CPU の `canvas_to_yuv` と同じく 8 ビットの式の 4 倍を切り捨てる
fn q10(v: f32) -> u32 {
    return u32(clamp(v * 4.0 + 0.5, 0.0, 1023.0));
}

// m.y: 左へずらすビット数（CUDA の NVENC に渡す P010 の並びは 6。読み戻すときは 0）
@fragment
fn fs_y16(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<u32> {
    let y = luma(rgb_at(vec2<i32>(pos.xy)));
    return vec4<u32>(q10(16.0 + 219.0 * y) << u.m.y, 0u, 0u, 1u);
}

@fragment
fn fs_uv16(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<u32> {
    var c: vec3<f32>;
    if (u.m.x == 1u) {
        let p = vec2<i32>(pos.xy) * 2;
        c = (rgb_at(p) + rgb_at(p + vec2<i32>(1, 0)) + rgb_at(p + vec2<i32>(0, 1)) + rgb_at(p + vec2<i32>(1, 1))) * 0.25;
    } else if (u.m.x == 2u) {
        let p = vec2<i32>(pos.xy) * vec2<i32>(2, 1);
        c = (rgb_at(p) + rgb_at(p + vec2<i32>(1, 0))) * 0.5;
    } else {
        c = rgb_at(vec2<i32>(pos.xy));
    }
    let y = luma(c);
    let cb = 128.0 + 224.0 * (c.b - y) / (2.0 * (1.0 - u.a.y));
    let cr = 128.0 + 224.0 * (c.r - y) / (2.0 * (1.0 - u.a.x));
    return vec4<u32>(q10(cb) << u.m.y, q10(cr) << u.m.y, 0u, 1u);
}

// 色補正（基本補正）。t0 = 補正するレイヤー（出力と同じ大きさ、プリマルチプライド）。CPU の `grade_px`（core の `grade.rs` の `apply_node`）と同じ式:
// 色をアルファで割り、2.2 乗で光の量にして a.rgb（露出・色温度・色かぶり）を掛け、戻してからコントラスト（b.x、中心 0.5）、
// 彩度（b.y、BT.709 の輝度が中心）。範囲の外の値（1 より明るいなど）も切り詰めない
fn spow(v: f32, e: f32) -> f32 {
    let a = abs(v);
    if (a > 0.0) {
        return pow(a, e);
    }
    return 0.0;
}

// クロマキー（core の `KeyParams::apply` と同じ式）。c = (キーの Cb, Cr, 透明にする距離, ぼかしの幅)、d.x = スピル除去の強さ。
// 色差（BT.709）の距離で残す割合を決め、スピル除去は色差のうちキーの色の向きの成分を減らす（明るさは保つ）。戻り値の a が残す割合
fn key(c: vec3<f32>) -> vec4<f32> {
    let y = 0.2126 * c.r + 0.7152 * c.g + 0.0722 * c.b;
    let cb = (c.b - y) / 1.8556;
    let cr = (c.r - y) / 1.5748;
    let dd = vec2<f32>(cb, cr) - u.c.xy;
    let d = sqrt(dot(dd, dd));
    var k = 0.0;
    if (u.c.w > 0.0) {
        k = clamp((d - u.c.z) / u.c.w, 0.0, 1.0);
    } else if (d > u.c.z) {
        k = 1.0;
    }
    let len = sqrt(dot(u.c.xy, u.c.xy));
    if (u.d.x <= 0.0 || len <= 1e-6) {
        return vec4<f32>(c, k);
    }
    let n = u.c.xy / len;
    let s = max(cb * n.x + cr * n.y, 0.0) * u.d.x;
    let cb2 = cb - n.x * s;
    let cr2 = cr - n.y * s;
    let r = y + 1.5748 * cr2;
    let b = y + 1.8556 * cb2;
    let g = (y - 0.2126 * r - 0.0722 * b) / 0.7152;
    return vec4<f32>(r, g, b, k);
}

// ---- 色補正: グレードのプログラム（core の `grade.rs` と同じ並び・同じ式）----
// 並びの場所は core の grade.rs の定数（H_* = 頭、N_* = ノードの区画の中、表は並びの後ろ）

fn luma709(c: vec3<f32>) -> f32 {
    return 0.2126 * c.r + 0.7152 * c.g + 0.0722 * c.b;
}

fn pg(i: u32) -> f32 {
    return prog[i];
}

fn pg3(i: u32) -> vec3<f32> {
    return vec3<f32>(prog[i], prog[i + 1u], prog[i + 2u]);
}

fn pmat(at: u32, c: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(
        prog[at] * c.x + prog[at + 1u] * c.y + prog[at + 2u] * c.z,
        prog[at + 3u] * c.x + prog[at + 4u] * c.y + prog[at + 5u] * c.z,
        prog[at + 6u] * c.x + prog[at + 7u] * c.y + prog[at + 8u] * c.z,
    );
}

fn sp(v: f32, e: f32) -> f32 {
    let a = spow(v, e);
    if (v < 0.0) {
        return -a;
    }
    return a;
}

fn cct_decode(x: f32) -> f32 {
    if (x <= 0.15525114) {
        return (x - 0.07290553) / 10.540237;
    }
    return exp2(x * 17.52 - 9.72);
}

fn cct_encode(l: f32) -> f32 {
    if (l <= 0.0078125) {
        return 10.540237 * l + 0.07290553;
    }
    return (log2(l) + 9.72) / 17.52;
}

fn ramp(e0: f32, e1: f32, x: f32) -> f32 {
    if (e1 <= e0) {
        return select(0.0, 1.0, x >= e0);
    }
    let t = clamp((x - e0) / (e1 - e0), 0.0, 1.0);
    return t * t * (3.0 - 2.0 * t);
}

fn filmic(x0: f32) -> f32 {
    let x = clamp(x0 * 0.6, 0.0, 1.0e4);
    return min((x * (2.51 * x + 0.03)) / (x * (2.43 * x + 0.59) + 0.14), 1.0);
}

fn hdr_tone(x: f32, peak: f32) -> f32 {
    let n = max(x, 0.0) * (26.0 / 0.18);
    let knee = peak * 0.5;
    if (n <= knee) {
        return n;
    }
    return knee + (peak - knee) * (1.0 - exp(-(n - knee) / (peak - knee)));
}

fn pq_encode(n: f32) -> f32 {
    let y = max(n / 10000.0, 0.0);
    let p = pow(y, 0.15930176);
    return pow((0.8359375 + 18.851563 * p) / (1.0 + 18.6875 * p), 78.84375);
}

fn hlg_oetf(e0: f32) -> f32 {
    let e = max(e0, 0.0);
    if (e <= 1.0 / 12.0) {
        return sqrt(3.0 * e);
    }
    return 0.17883277 * log(12.0 * e - 0.28466892) + 0.5599107;
}

fn hash_u(x: u32) -> u32 {
    let v = x * 747796405u + 2891336453u;
    let w = ((v >> ((v >> 28u) + 4u)) ^ v) * 277803737u;
    return (w >> 22u) ^ w;
}

fn noise(x: i32, y: i32, s: u32) -> f32 {
    let h = hash_u(bitcast<u32>(x) ^ hash_u(bitcast<u32>(y) ^ hash_u(s)));
    return f32(h >> 8u) / 16777216.0 - 0.5;
}

fn curve(t: u32, ch: u32, x: f32) -> f32 {
    let xc = clamp(x, 0.0, 1.0);
    let f = xc * 1023.0;
    let i = min(u32(floor(f)), 1022u);
    let tt = f - f32(i);
    let a = prog[t + ch * 1024u + i];
    let b = prog[t + ch * 1024u + i + 1u];
    return a + (b - a) * tt + (x - xc);
}

fn hue_tab(t: u32, k: u32, x: f32) -> f32 {
    let base = t + k * 256u;
    if (k < 3u) {
        let f = (x - floor(x)) * 256.0;
        let i = min(u32(floor(f)), 255u);
        let tt = f - f32(i);
        let j = (i + 1u) % 256u;
        return prog[base + i] + (prog[base + j] - prog[base + i]) * tt;
    }
    let f = clamp(x, 0.0, 1.0) * 255.0;
    let i = min(u32(floor(f)), 254u);
    let tt = f - f32(i);
    return prog[base + i] + (prog[base + i + 1u] - prog[base + i]) * tt;
}

fn lut_at(t: u32, n: u32, r: u32, g: u32, b: u32) -> vec3<f32> {
    return pg3(t + ((b * n + g) * n + r) * 3u);
}

// LUT の 1 つの軸: (下の段, 段の間の割合)
fn lut_axis(b0: u32, k: u32, v: f32, n: u32) -> vec2<f32> {
    let lo = pg(b0 + 48u + k);
    let hi = pg(b0 + 51u + k);
    let x = clamp((v - lo) / (hi - lo), 0.0, 1.0) * f32(n - 1u);
    let i = min(u32(floor(x)), n - 2u);
    return vec2<f32>(f32(i), x - f32(i));
}

fn lut(b0: u32, c: vec3<f32>) -> vec3<f32> {
    let t = u32(pg(b0 + 5u));
    let n = u32(pg(b0 + 6u));
    let ar = lut_axis(b0, 0u, c.x, n);
    let ag = lut_axis(b0, 1u, c.y, n);
    let ab = lut_axis(b0, 2u, c.z, n);
    let r = u32(ar.x);
    let g = u32(ag.x);
    let b = u32(ab.x);
    let f = vec3<f32>(ar.y, ag.y, ab.y);
    let c00 = mix(lut_at(t, n, r, g, b), lut_at(t, n, r + 1u, g, b), f.x);
    let c10 = mix(lut_at(t, n, r, g + 1u, b), lut_at(t, n, r + 1u, g + 1u, b), f.x);
    let c01 = mix(lut_at(t, n, r, g, b + 1u), lut_at(t, n, r + 1u, g, b + 1u), f.x);
    let c11 = mix(lut_at(t, n, r, g + 1u, b + 1u), lut_at(t, n, r + 1u, g + 1u, b + 1u), f.x);
    return mix(mix(c00, c10, f.y), mix(c01, c11, f.y), f.z);
}

// (明るさ, Cb, Cr, 色相 0〜1, 彩度)
struct HS {
    y: f32,
    cb: f32,
    cr: f32,
    h: f32,
    s: f32,
};

fn hue_sat(c: vec3<f32>) -> HS {
    let y = luma709(c);
    let cb = (c.b - y) / 1.8556;
    let cr = (c.r - y) / 1.5748;
    let h0 = atan2(cr, cb) / 6.2831855;
    return HS(y, cb, cr, h0 - floor(h0), sqrt(cb * cb + cr * cr) * 2.0);
}

fn from_ycc(y: f32, cb: f32, cr: f32) -> vec3<f32> {
    let r = y + 1.5748 * cr;
    let b = y + 1.8556 * cb;
    let g = (y - 0.2126 * r - 0.0722 * b) / 0.7152;
    return vec3<f32>(r, g, b);
}

// 作業の色空間 ⇔ 直線（work: 0 = 2.2 乗、1 = ACEScct）
fn to_lin(v: f32, work: f32) -> f32 {
    if (work == 1.0) {
        return cct_decode(v);
    }
    return sp(v, 2.2);
}

fn from_lin(l: f32, work: f32) -> f32 {
    if (work == 1.0) {
        return cct_encode(l);
    }
    return sp(l, 1.0 / 2.2);
}

fn wheel1(b: u32, k: u32, x: f32) -> f32 {
    return sp(pg(b + 28u + k) + pg(b + 31u + k) * x, pg(b + 34u + k));
}

fn apply_node(b: u32, c: vec3<f32>, work: f32) -> vec3<f32> {
    let flags = u32(pg(b + 2u));
    var o = c;
    if ((flags & 1u) != 0u) {
        var lin = vec3<f32>(to_lin(o.x, work), to_lin(o.y, work), to_lin(o.z, work)) * pg3(b + 8u);
        if ((flags & 2u) != 0u) {
            lin = pmat(b + 16u, lin);
        }
        o = vec3<f32>(from_lin(lin.x, work), from_lin(lin.y, work), from_lin(lin.z, work));
    }
    o = o + pg3(b + 25u);
    let ct = pg(b + 11u);
    let pv = pg(b + 13u);
    if ((flags & 128u) != 0u) {
        let y = luma709(o);
        let dy = (y - pv) * ct + pv - y;
        o = o + vec3<f32>(dy);
    } else {
        o = (o - vec3<f32>(pv)) * ct + vec3<f32>(pv);
    }
    let y = luma709(o);
    o = vec3<f32>(y) + (o - vec3<f32>(y)) * pg(b + 12u);
    if ((flags & 4u) != 0u) {
        o = vec3<f32>(wheel1(b, 0u, o.x), wheel1(b, 1u, o.y), wheel1(b, 2u, o.z));
    }
    if ((flags & 256u) != 0u) {
        let yy = luma709(o);
        let lo = pg(b + 46u);
        let hi = pg(b + 47u);
        let ws = 1.0 - ramp(lo - 0.1, lo + 0.1, yy);
        let wh = ramp(hi - 0.1, hi + 0.1, yy);
        let wm = max(1.0 - ws - wh, 0.0);
        o = o + ws * pg3(b + 37u) + wm * pg3(b + 40u) + wh * pg3(b + 43u);
    }
    if ((flags & 8u) != 0u) {
        let t = u32(pg(b + 3u));
        o = vec3<f32>(curve(t, 0u, o.r), curve(t, 1u, o.g), curve(t, 2u, o.b));
    }
    if ((flags & 16u) != 0u) {
        let t = u32(pg(b + 4u));
        let hs = hue_sat(o);
        let turn = hue_tab(t, 0u, hs.h);
        let k = hue_tab(t, 1u, hs.h) * hue_tab(t, 3u, hs.y) * hue_tab(t, 4u, hs.s);
        let yy = hs.y + hue_tab(t, 2u, hs.h) * min(hs.s * 4.0, 1.0);
        let sn = sin(turn * 6.2831855);
        let cs = cos(turn * 6.2831855);
        o = from_ycc(yy, (hs.cb * cs - hs.cr * sn) * k, (hs.cb * sn + hs.cr * cs) * k);
    }
    if ((flags & 32u) != 0u) {
        o = o + (lut(b, o) - o) * pg(b + 7u);
    }
    return o;
}

fn band(x: f32, lo: f32, hi: f32, soft: f32) -> f32 {
    return ramp(lo - soft, lo, x) * (1.0 - ramp(hi, hi + soft, x));
}

fn window(o: u32, pos: vec2<f32>, size: vec2<f32>) -> f32 {
    let shape = pg(o);
    let soft = pg(o + 7u) * size.y;
    var sd: f32;
    if (shape == 3.0) {
        let t = u32(pg(o + 10u));
        let n = u32(pg(o + 11u));
        var dist = 3.0e38;
        var inside = false;
        for (var i = 0u; i < n; i++) {
            var j = i - 1u;
            if (i == 0u) {
                j = n - 1u;
            }
            let a = vec2<f32>(pg(t + i * 2u) * size.x, pg(t + i * 2u + 1u) * size.y);
            let bb = vec2<f32>(pg(t + j * 2u) * size.x, pg(t + j * 2u + 1u) * size.y);
            let e = bb - a;
            let w = pos - a;
            let h = clamp((w.x * e.x + w.y * e.y) / max(e.x * e.x + e.y * e.y, 1e-12), 0.0, 1.0);
            let q = w - e * h;
            dist = min(dist, sqrt(q.x * q.x + q.y * q.y));
            if ((a.y > pos.y) != (bb.y > pos.y) && pos.x < (bb.x - a.x) * (pos.y - a.y) / (bb.y - a.y) + a.x) {
                inside = !inside;
            }
        }
        sd = select(dist, -dist, inside);
    } else {
        let cx = pg(o + 1u) * size.x;
        let cy = pg(o + 2u) * size.y;
        let hw = max(pg(o + 3u) * size.x, 1e-3);
        let hh = max(pg(o + 4u) * size.y, 1e-3);
        let cs = pg(o + 5u);
        let sn = pg(o + 6u);
        let dx = pos.x - cx;
        let dy = pos.y - cy;
        let rx = dx * cs + dy * sn;
        let ry = -dx * sn + dy * cs;
        if (shape == 1.0) {
            let nx = rx / hw;
            let ny = ry / hh;
            sd = (sqrt(nx * nx + ny * ny) - 1.0) * min(hw, hh);
        } else {
            let r = pg(o + 9u) * min(hw, hh);
            let qx = abs(rx) - hw + r;
            let qy = abs(ry) - hh + r;
            let mx = max(qx, 0.0);
            let my = max(qy, 0.0);
            sd = sqrt(mx * mx + my * my) + min(max(qx, qy), 0.0) - r;
        }
    }
    let m = 1.0 - ramp(0.0, soft, sd);
    if (pg(o + 8u) != 0.0) {
        return 1.0 - m;
    }
    return m;
}

// クオリファイアの 1 つの軸の値（使わない軸は 1）
fn qual_axis(q: u32, a: u32, x: f32, kind: f32) -> f32 {
    if (pg(q + 1u + a) == 0.0) {
        return 1.0;
    }
    let p0 = pg(q + 4u + a * 3u);
    let p1 = pg(q + 5u + a * 3u);
    let s = pg(q + 6u + a * 3u);
    if (kind == 1.0 && a == 0u) {
        let d0 = abs(x - p0);
        let dd = min(d0, 1.0 - d0);
        return 1.0 - ramp(p1, p1 + s, dd);
    }
    return band(x, p0, p1, s);
}

fn node_key(b: u32, c: vec3<f32>, pos: vec2<f32>, size: vec2<f32>) -> f32 {
    let flags = u32(pg(b + 2u));
    var k = 1.0;
    if ((flags & 64u) != 0u) {
        let q = b + 56u;
        let kind = pg(q);
        let hs = hue_sat(c);
        var v = vec3<f32>(hs.h, hs.s, hs.y);
        if (kind == 2.0) {
            v = c;
        }
        var m = qual_axis(q, 0u, v.x, kind) * qual_axis(q, 1u, v.y, kind) * qual_axis(q, 2u, v.z, kind);
        let bl = pg(q + 13u);
        let wh = pg(q + 14u);
        m = clamp((m - bl) / max(wh - bl, 1e-6), 0.0, 1.0);
        if (pg(q + 15u) != 0.0) {
            m = 1.0 - m;
        }
        k = k * m;
    }
    if ((flags & 512u) != 0u) {
        let n = u32(pg(b + 72u));
        var wm = 0.0;
        for (var i = 0u; i < n; i++) {
            wm = max(wm, window(b + 80u + i * 24u, pos, size));
        }
        k = k * wm;
    }
    return k;
}

// 入力の変換の表（信号の値 → 直線）
fn in_tab(t: u32, n: u32, lo: f32, hi: f32, v: f32) -> f32 {
    let f = clamp((v - lo) / (hi - lo), 0.0, 1.0) * f32(n - 1u);
    let i = min(u32(floor(f)), n - 2u);
    let tt = f - f32(i);
    return prog[t + i] + (prog[t + i + 1u] - prog[t + i]) * tt;
}

// 出力の変換の 1 つの色: トーンマップ（tm: 1 = フィルム調、2 = HDR、ほか = 白で切る）→ 曲線（enc: 2 = PQ、3 = HLG、ほか = ガンマ 2.4）
fn out1(l: f32, tm: f32, peak: f32, enc: f32) -> f32 {
    var m: f32;
    if (tm == 1.0) {
        m = filmic(l);
    } else if (tm == 2.0) {
        m = hdr_tone(l, peak);
    } else {
        m = clamp(l, 0.0, 1.0);
    }
    if (enc == 2.0) {
        return pq_encode(m);
    } else if (enc == 3.0) {
        return hlg_oetf(pow(max(m, 0.0) / 1000.0, 1.0 / 1.2));
    }
    return sp(m, 1.0 / 2.4);
}

// プログラムを 1 画素（ストレートの RGB）に掛ける（core の `Program::apply_at` と同じ）。pos = 画素の中心、size = 画面の大きさ
fn run_grade(c0: vec3<f32>, pos: vec2<f32>, size: vec2<f32>) -> vec3<f32> {
    let split = pg(3u);
    if (split >= 0.0 && pos.x < split * size.x) {
        return c0;
    }
    let cm = pg(1u) != 0.0;
    var c = c0;
    if (cm) {
        let t = u32(pg(4u));
        let n = u32(pg(5u));
        let lo = pg(6u);
        let hi = pg(7u);
        let lin = vec3<f32>(in_tab(t, n, lo, hi, c.x), in_tab(t, n, lo, hi, c.y), in_tab(t, n, lo, hi, c.z));
        let m = pmat(16u, lin);
        c = vec3<f32>(cct_encode(m.x), cct_encode(m.y), cct_encode(m.z));
    }
    let work = pg(11u);
    let nn = u32(pg(0u));
    let show = pg(2u);
    var acc = c;
    var gin = c;
    for (var i = 0u; i < nn; i++) {
        let b = 48u + 192u * i;
        let mode = pg(b);
        if (mode == 0.0) {
            gin = acc;
        }
        let src = gin;
        let corrected = apply_node(b, src, work);
        let k = node_key(b, src, pos, size) * pg(b + 1u);
        if (show == f32(i)) {
            return vec3<f32>(k);
        }
        if (mode == 1.0) {
            acc = acc + (corrected - src) * k;
        } else {
            acc = acc + (corrected - acc) * k;
        }
    }
    var o = acc;
    if (cm) {
        let tm = pg(9u);
        let peak = pg(10u);
        let m = pmat(25u, vec3<f32>(cct_decode(o.x), cct_decode(o.y), cct_decode(o.z)));
        let enc = pg(8u);
        o = vec3<f32>(out1(m.x, tm, peak, enc), out1(m.y, tm, peak, enc), out1(m.z, tm, peak, enc));
    }
    let ga = pg(12u);
    if (ga > 0.0) {
        let sz = pg(13u) * size.y / 1080.0;
        let gx = i32(floor(pos.x / max(sz, 1e-3)));
        let gy = i32(floor(pos.y / max(sz, 1e-3)));
        let seed = u32(pg(15u)) * 4u;
        let n0 = noise(gx, gy, seed);
        let cr = pg(14u);
        let y = clamp(luma709(o), 0.0, 1.0);
        let w = ga * max(1.0 - (2.0 * y - 1.0) * (2.0 * y - 1.0), 0.15);
        let nc = vec3<f32>(noise(gx, gy, seed + 1u), noise(gx, gy, seed + 2u), noise(gx, gy, seed + 3u));
        o = o + w * (vec3<f32>(n0 * (1.0 - cr)) + nc * cr);
    }
    return o;
}

// クロマキーと色補正を掛ける（CPU の `filter_px` と同じ）。m.x: 1 = 色補正（group 2 のプログラム。a.xy = 画面の大きさ）、2 = クロマキー、3 = 両方（キー → 色補正の順）
@fragment
fn fs_grade(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let p0 = textureLoad(t0, vec2<i32>(pos.xy), 0);
    if (p0.a <= 0.0) {
        return p0;
    }
    var c = p0.rgb / p0.a;
    var a = p0.a;
    if ((u.m.x & 2u) != 0u) {
        let kk = key(c);
        c = kk.rgb;
        a = a * kk.a;
        if (a <= 0.0) {
            return vec4<f32>(0.0);
        }
    }
    if ((u.m.x & 1u) == 0u) {
        return vec4<f32>(c * a, a);
    }
    let o = run_grade(c, pos.xy + u.o.xy, u.a.xy);
    return vec4<f32>(o * a, a);
}

// ガラスが割れる破片（shatter.rs の `shade_px` と同じ式）。t0 = 割れる前の絵（出力と同じ大きさ、プリマルチプライド）。
// a, b.xy = 出力の画素 → 元の位置、b.z = 明るさ、b.w = 不透明度、c = (打った点 x, y, ひびの届いた距離, 線の太さ)、
// d, e, f = 元の位置での 4 つの辺 (nx, ny, c。内側が正) を順に詰めたもの、
// g = (中心 x, y, 光の筋の位置, 幅)、h = (光の筋の強さ, 映り込みのずれ x, y, 割れ口のずれの大きさ)、i = (割れ口の模様の細かさ, 光の向き x, y, ガラスの厚みの強さ)
fn tri(x: f32) -> f32 {
    return abs((x - floor(x)) - 0.5) * 4.0 - 1.0;
}

fn jag(q: vec2<f32>) -> f32 {
    let p = q * u.i.x;
    return u.h.w * (0.5 * sin(p.x * 0.023 + p.y * 0.011) + 0.32 * sin(p.x * -0.009 + p.y * 0.027 + 1.3) + 0.06 * tri(p.x * 0.083 - p.y * 0.061 + 0.71) * tri(p.x * 0.031 + p.y * 0.047));
}

fn edge(e: vec3<f32>, p: vec2<f32>, j: f32) -> f32 {
    var s = -1.0;
    if (e.x > 0.0 || (e.x == 0.0 && e.y > 0.0)) {
        s = 1.0;
    }
    return e.x * p.x + e.y * p.y + e.z + s * j;
}

@fragment
fn fs_shard(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let px = pos.xy + u.o.xy;
    let q = vec2<f32>(u.a.x * px.x + u.a.y * px.y + u.b.x, u.a.z * px.x + u.a.w * px.y + u.b.y);
    let j = jag(q);
    var dmin = edge(u.d.xyz, q, j);
    dmin = min(dmin, edge(vec3<f32>(u.d.w, u.e.x, u.e.y), q, j));
    dmin = min(dmin, edge(vec3<f32>(u.e.z, u.e.w, u.f.x), q, j));
    dmin = min(dmin, edge(u.f.yzw, q, j));
    let cov = clamp(dmin + 1.0, 0.0, 1.0) * u.b.w;
    if (cov <= 0.0) {
        discard;
    }
    // 画素の中心が (i + 0.5) の双線形。映り込みは少しずらす
    let s = q + u.h.yz - vec2<f32>(0.5);
    let fl = floor(s);
    let t = s - fl;
    let i0 = vec2<i32>(fl);
    let size = vec2<i32>(u.o.zw);
    let org = vec2<i32>(u.o.xy);
    let c00 = texel(i0, size, org);
    let c10 = texel(i0 + vec2<i32>(1, 0), size, org);
    let c01 = texel(i0 + vec2<i32>(0, 1), size, org);
    let c11 = texel(i0 + vec2<i32>(1, 1), size, org);
    let top = c00 + (c10 - c00) * t.x;
    let bot = c01 + (c11 - c01) * t.x;
    let c = top + (bot - top) * t.y;
    if (c.a <= 0.0) {
        discard;
    }
    let dv = q - u.c.xy;
    var crack = 0.0;
    if (dot(dv, dv) < u.c.z * u.c.z) {
        crack = (1.0 - smoothstep(0.0, u.c.w, dmin)) * 0.65;
    }
    let band = dot(q - u.g.xy, u.i.yz) - u.g.z;
    let glint = (1.0 - smoothstep(0.0, u.g.w, abs(band))) * u.h.x;
    let hk = max(crack, glint);
    // 縁のガラスの厚み（青緑の帯）と、面のうっすらした白さ
    let rim = (1.0 - smoothstep(0.0, u.c.w * 4.0, dmin)) * 0.7 * u.i.w;
    let haze = 0.07 * u.i.w;
    var rgb = min(c.rgb * u.b.z, vec3<f32>(c.a));
    rgb = rgb * (1.0 - haze) + c.a * haze;
    rgb = rgb * (1.0 - rim) + c.a * rim * vec3<f32>(0.72, 0.9, 0.86);
    let o = (rgb * (1.0 - hk) + c.a * hk * vec3<f32>(0.92, 0.96, 1.0)) * cov;
    return vec4<f32>(o, c.a * cov);
}

// ---------------------------------------------------------------------------------------------
// 映像のエフェクト（core の `effects::compile` のプログラムの 1 段。CPU の `fx::pass_px` と同じ式）
// m.x = 命令の番号（`effects::op`）。数の並び p[0..40] は a, b, c, d, e, f, g, h, i, j の順（p0〜p3 = a.xyzw、p4〜p7 = b ...）。
// t0 = 読む絵 a、t1 = 読む絵 b（合わせる段）

// x, y = 段の全体の座標（t0 は o.xy からの一部のことがある）
fn fx_fetch(x: i32, y: i32, edge: u32) -> vec4<f32> {
    let sz = vec2<i32>(u.o.zw);
    var p = vec2<i32>(x, y);
    if (edge == 0u) {
        if (x < 0 || y < 0 || x >= sz.x || y >= sz.y) {
            return vec4<f32>(0.0);
        }
    } else if (edge == 2u) {
        p = vec2<i32>(((x % sz.x) + sz.x) % sz.x, ((y % sz.y) + sz.y) % sz.y);
    } else {
        p = clamp(p, vec2<i32>(0), sz - vec2<i32>(1));
    }
    return textureLoad(t0, p - vec2<i32>(u.o.xy), 0);
}

fn fx_sample(x: f32, y: f32, edge: u32) -> vec4<f32> {
    let fx = x - 0.5;
    let fy = y - 0.5;
    let x0 = floor(fx);
    let y0 = floor(fy);
    let tx = fx - x0;
    let ty = fy - y0;
    let ix = i32(x0);
    let iy = i32(y0);
    let c00 = fx_fetch(ix, iy, edge);
    let c10 = fx_fetch(ix + 1, iy, edge);
    let c01 = fx_fetch(ix, iy + 1, edge);
    let c11 = fx_fetch(ix + 1, iy + 1, edge);
    let top = c00 + (c10 - c00) * tx;
    let bot = c01 + (c11 - c01) * tx;
    return top + (bot - top) * ty;
}

fn fx_smooth(e0: f32, e1: f32, x: f32) -> f32 {
    let t = clamp((x - e0) / (e1 - e0), 0.0, 1.0);
    return t * t * (3.0 - 2.0 * t);
}

fn blend1(code: u32, b: f32, s: f32) -> f32 {
    var r = s;
    if (code == 1u) { r = b + s; }
    else if (code == 2u) { r = b + s - b * s; }
    else if (code == 3u) { r = b * s; }
    else if (code == 4u) { r = select(1.0 - 2.0 * (1.0 - b) * (1.0 - s), 2.0 * b * s, b <= 0.5); }
    else if (code == 5u) { r = abs(b - s); }
    else if (code == 6u) { r = max(b, s); }
    else if (code == 7u) { r = min(b, s); }
    return r;
}

// しきい値 th の前後 soft の幅で 0 → 1 に滑らかに（幅 0 なら th 以上で 1。core の `smooth_edge` と同じ）
fn backdrop_edge(th: f32, soft: f32, x: f32) -> f32 {
    if (soft <= 0.0) { return select(0.0, 1.0, x >= th); }
    let t = clamp((x - (th - soft * 0.5)) / soft, 0.0, 1.0);
    return t * t * (3.0 - 2.0 * t);
}

fn blend3(code: u32, b: vec3<f32>, s: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(blend1(code, b.x, s.x), blend1(code, b.y, s.y), blend1(code, b.z, s.z));
}

// 合成モードの式を、SDR の白の信号の値 w を 1 として計算する（core の `blend1w` と同じ。A83）
fn blend1w(code: u32, b: f32, s: f32, w: f32) -> f32 {
    let bn = b / w;
    let sn = s / w;
    var r = blend1(code, bn, sn);
    if (code == 2u || code == 4u) {
        let bc = min(bn, 1.0);
        let sc = min(sn, 1.0);
        r = blend1(code, bc, sc) + (bn - bc) + select(0.0, sn - sc, code == 2u);
    }
    return r * w;
}

fn blend3w(code: u32, b: vec3<f32>, s: vec3<f32>, w: f32) -> vec3<f32> {
    return vec3<f32>(blend1w(code, b.x, s.x, w), blend1w(code, b.y, s.y, w), blend1w(code, b.z, s.z, w));
}

// ノイズの値（チャンネル k、白黒なら同じ種）
fn fx_seed(seed: u32, k: u32, mono: bool) -> u32 {
    return select(seed + k * 101u, seed, mono);
}

fn fx_block(pos: vec2<f32>, s: f32, sd: u32, soft: f32) -> f32 {
    let fx = pos.x / s - 0.5;
    let fy = pos.y / s - 0.5;
    let fi = floor(fx);
    let fj = floor(fy);
    var tx = fx - fi;
    var ty = fy - fj;
    tx = tx * tx * (3.0 - 2.0 * tx);
    ty = ty * ty * (3.0 - 2.0 * ty);
    let i0 = i32(fi);
    let j0 = i32(fj);
    let hard = noise(i32(floor(pos.x / s)), i32(floor(pos.y / s)), sd) + 0.5;
    let v00 = noise(i0, j0, sd) + 0.5;
    let v10 = noise(i0 + 1, j0, sd) + 0.5;
    let v01 = noise(i0, j0 + 1, sd) + 0.5;
    let v11 = noise(i0 + 1, j0 + 1, sd) + 0.5;
    let top = v00 + (v10 - v00) * tx;
    let bot = v01 + (v11 - v01) * tx;
    let sm = top + (bot - top) * ty;
    return hard + (sm - hard) * soft;
}

fn fx_rem(a: f32, b: f32) -> f32 {
    // Rust の rem_euclid と同じ（b > 0）
    let r = a - b * trunc(a / b);
    if (r < 0.0) { return r + b; }
    return r;
}

fn fx_point(o: u32, c: vec3<f32>, pos: vec2<f32>) -> vec3<f32> {
    if (o == 1u) { return mix(c, vec3<f32>(1.0) - c, u.a.x); }
    if (o == 2u) {
        let l = luma709(c);
        var k = select(0.0, 1.0, l >= u.a.x);
        if (u.a.y > 0.0) {
            k = fx_smooth(u.a.x - u.a.y * 0.5, u.a.x + u.a.y * 0.5, l);
        }
        return mix(u.b.xyz, u.c.xyz, k);
    }
    if (o == 3u) {
        let n = u.a.x;
        return min(floor(clamp(c, vec3<f32>(0.0), vec3<f32>(1.0)) * n), vec3<f32>(n - 1.0)) / (n - 1.0);
    }
    if (o == 4u) {
        let l = clamp(luma709(c), 0.0, 1.0);
        var g = mix(u.b.xyz, u.d.xyz, l);
        if (u.a.y >= 0.5) {
            g = select(mix(u.c.xyz, u.d.xyz, (l - 0.5) * 2.0), mix(u.b.xyz, u.c.xyz, l * 2.0), l < 0.5);
        }
        return mix(c, g, u.a.x);
    }
    if (o == 5u) { return mix(c, u.b.xyz, u.a.x); }
    if (o == 6u) {
        let s = u.a.y;
        let cx = i32(floor(pos.x / s));
        let cy = i32(floor(pos.y / s));
        let seed = u32(u.a.w);
        let mono = u.a.z >= 0.5;
        let n = vec3<f32>(noise(cx, cy, fx_seed(seed, 0u, mono)), noise(cx, cy, fx_seed(seed, 1u, mono)), noise(cx, cy, fx_seed(seed, 2u, mono)));
        return max(c + n * 2.0 * u.a.x, vec3<f32>(0.0));
    }
    if (o == 7u) {
        let s = u.a.y;
        let seed = u32(u.a.w);
        let mono = u.a.z >= 0.5;
        let soft = u.b.x;
        let n = vec3<f32>(fx_block(pos, s, fx_seed(seed, 0u, mono), soft), fx_block(pos, s, fx_seed(seed, 1u, mono), soft), fx_block(pos, s, fx_seed(seed, 2u, mono), soft));
        return c + (blend3(4u, c, n) - c) * u.a.x;
    }
    return c;
}

fn fx_mask(pos: vec2<f32>) -> f32 {
    let dx = pos.x - u.a.y;
    let dy = pos.y - u.a.z;
    let rx = u.a.w;
    let ry = u.b.x;
    var d = 1.0e9;
    if (rx > 0.0 && ry > 0.0) {
        if (u.a.x < 0.5) {
            let qx = dx / rx;
            let qy = dy / ry;
            d = (sqrt(qx * qx + qy * qy) - 1.0) * min(rx, ry);
        } else {
            let r = u.b.y * min(rx, ry);
            let qx = abs(dx) - (rx - r);
            let qy = abs(dy) - (ry - r);
            let mx = max(qx, 0.0);
            let my = max(qy, 0.0);
            d = sqrt(mx * mx + my * my) + min(max(qx, qy), 0.0) - r;
        }
    }
    let f = u.b.z;
    var k = 0.0;
    if (f >= 1.0) { k = 1.0 - fx_smooth(-f * 0.5, f * 0.5, d); } else { k = clamp(0.5 - d, 0.0, 1.0); }
    if (u.b.w >= 0.5) { return 1.0 - k; }
    return k;
}

// 座標を変える段の読む位置。z = 0 なら透明
fn fx_warp_src(pos: vec2<f32>, w: f32, h: f32) -> vec3<f32> {
    let k = u.a.x;
    if (k == 0.0) {
        let nx = u.b.x;
        let ny = u.b.y;
        var uu = (pos.x - w * 0.5 - u.b.w) / w * nx + 0.5;
        var vv = (pos.y - h * 0.5 - u.c.x) / h * ny + 0.5;
        let cu = floor(uu);
        let cv = floor(vv);
        uu = uu - cu;
        vv = vv - cv;
        if (u.b.z >= 0.5) {
            if (((i32(cu) % 2) + 2) % 2 == 1) { uu = 1.0 - uu; }
            if (((i32(cv) % 2) + 2) % 2 == 1) { vv = 1.0 - vv; }
        }
        return vec3<f32>(uu * w, vv * h, 1.0);
    } else if (k == 1.0) {
        let cx = w * 0.5;
        let cy = h * 0.5;
        let dx = pos.x - cx;
        let dy = pos.y - cy;
        let r2 = (dx * dx + dy * dy) / (cx * cx + cy * cy);
        let f = 1.0 + u.b.x * r2;
        return vec3<f32>(cx + dx * f, cy + dy * f, 1.0);
    } else if (k == 2.0) {
        let dx = pos.x - u.b.x;
        let dy = pos.y - u.b.y;
        let r = sqrt(dx * dx + dy * dy);
        if (r < 1.0e-3) { return vec3<f32>(pos, 1.0); }
        var fall = 1.0;
        if (u.c.y > 0.0) { fall = clamp(1.0 - r / u.c.y, 0.0, 1.0); }
        let disp = u.b.z * sin(6.2831855 * r / u.b.w - u.c.x) * fall;
        return vec3<f32>(pos.x - dx / r * disp, pos.y - dy / r * disp, 1.0);
    } else if (k == 3.0) {
        return vec3<f32>(pos.x + u.b.x * sin(6.2831855 * pos.y / u.b.y + u.b.z), pos.y, 1.0);
    } else if (k == 4.0) {
        // p4..p12 = b.xyzw, c.xyzw, d.x
        let x = pos.x;
        let y = pos.y;
        let ww = u.c.z * x + u.c.w * y + u.d.x;
        if (ww <= 1.0e-6) { return vec3<f32>(0.0); }
        return vec3<f32>((u.b.x * x + u.b.y * y + u.b.z) / ww, (u.b.w * x + u.c.x * y + u.c.y) / ww, 1.0);
    } else if (k == 5.0) {
        let s = u.b.x;
        return vec3<f32>(floor((pos.x - w * 0.5) / s) * s + s * 0.5 + w * 0.5, floor((pos.y - h * 0.5) / s) * s + s * 0.5 + h * 0.5, 1.0);
    }
    return vec3<f32>(pos, 1.0);
}

// 輪郭の抽出に使う値（R, G, B と明るさ）
fn fx_edge_l(x: i32, y: i32) -> vec4<f32> {
    let s = fx_fetch(x, y, 1u);
    return vec4<f32>(s.rgb, luma709(s.rgb));
}

@fragment
fn fs_fx(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let ip = vec2<i32>(pos.xy);
    let sz = u.o.zw;
    let p = pos.xy + u.o.xy;
    let c = textureLoad(t0, ip, 0);
    let o = u.m.x;
    if (o == 8u) {
        // 走査線: 線の高さの中の絵を縦に平均して 1 本の中身にし、ビームの形で暗くする (CPU の `fx.rs` の op::SCANLINES と同じ)
        let period = u.a.y;
        let v = p.y + u.a.w;
        let ln = floor(v / period);
        let top = ln * period - u.a.w;
        let n = clamp(i32(ceil(period)), 1, 64);
        var l = vec4<f32>(0.0);
        for (var k = 0; k < n; k = k + 1) {
            l = l + fx_sample(p.x, top + (f32(k) + 0.5) * period / f32(n), 1u);
        }
        l = l / f32(n);
        if (l.a <= 0.0) { return vec4<f32>(0.0); }
        let d = abs((v - ln * period) / period - 0.5) * 2.0;
        let wb = 1.0 - u.a.z;
        let kk = min(wb, 1.0 - wb);
        var beam = select(0.0, 1.0, d < wb);
        if (kk > 1.0e-6) { beam = 1.0 - fx_smooth(wb - kk, wb + kk, d); }
        return vec4<f32>(mix(l.rgb / l.a, u.b.xyz, u.a.x * (1.0 - beam)) * l.a, l.a);
    }
    if (o >= 1u && o <= 7u) {
        let al = c.a;
        if (al <= 0.0) { return c; }
        let r = fx_point(o, c.rgb / al, p);
        return vec4<f32>(r * al, al);
    }
    if (o == 9u) {
        return c * fx_mask(p);
    }
    if (o == 12u) {
        let al = c.a;
        if (al <= 0.0) { return vec4<f32>(0.0); }
        let l = luma709(c.rgb / al);
        let k = max(l - u.a.x, 0.0) / max(1.0 - u.a.x, 1.0e-3);
        return vec4<f32>(c.rgb * k * u.b.xyz, al * k);
    }
    if (o == 13u) {
        let d = textureLoad(t1, ip, 0);
        if (u.a.x < 0.5) {
            return vec4<f32>(c.rgb + d.rgb * u.a.y, min(c.a + d.a * u.a.y, 1.0));
        }
        return vec4<f32>(max(c.rgb + (c.rgb - d.rgb) * u.a.y, vec3<f32>(0.0)), c.a);
    }
    if (o == 14u) {
        let edge = u32(u.a.y);
        if (u.a.x == 6.0) {
            let r = fx_sample(p.x + u.b.x, p.y + u.b.y, edge);
            let g = fx_sample(p.x, p.y, edge);
            let b = fx_sample(p.x - u.b.x, p.y - u.b.y, edge);
            return vec4<f32>(r.r, g.g, b.b, max(max(r.a, g.a), b.a));
        }
        let s = fx_warp_src(p, sz.x, sz.y);
        if (s.z == 0.0) { return vec4<f32>(0.0); }
        return fx_sample(s.x, s.y, edge);
    }
    if (o == 15u) {
        let mono = u.a.z >= 0.5;
        let ep = vec2<i32>(p);
        let gx = -fx_edge_l(ep.x - 1, ep.y - 1) - 2.0 * fx_edge_l(ep.x - 1, ep.y) - fx_edge_l(ep.x - 1, ep.y + 1) + fx_edge_l(ep.x + 1, ep.y - 1) + 2.0 * fx_edge_l(ep.x + 1, ep.y) + fx_edge_l(ep.x + 1, ep.y + 1);
        let gy = -fx_edge_l(ep.x - 1, ep.y - 1) - 2.0 * fx_edge_l(ep.x, ep.y - 1) - fx_edge_l(ep.x + 1, ep.y - 1) + fx_edge_l(ep.x - 1, ep.y + 1) + 2.0 * fx_edge_l(ep.x, ep.y + 1) + fx_edge_l(ep.x + 1, ep.y + 1);
        let g4 = clamp(sqrt(gx * gx + gy * gy), vec4<f32>(0.0), vec4<f32>(1.0));
        var e = select(g4.xyz, vec3<f32>(g4.w), mono);
        if (u.a.y >= 0.5) { e = vec3<f32>(1.0) - e; }
        return vec4<f32>(c.rgb + (e * c.a - c.rgb) * u.a.x, c.a);
    }
    return c;
}

// 映像のエフェクトの前後で、タイムラインの色（HDR・BT.2020）と SDR の BT.709 の値を行き来する段（64 = SDR に、65 = 戻す。
// `fx::for_timeline`。CPU の `fx::timeline_color` と同じ式）。u.a.x = 伝達関数（0 = SDR、1 = PQ、2 = HLG）、u.b/c/d = 原色の行列の行
fn fxc_srgb_lin(v: f32) -> f32 {
    let a = abs(v);
    var l: f32;
    if (a <= 0.04045) { l = a / 12.92; } else { l = pow((a + 0.055) / 1.055, 2.4); }
    return select(l, -l, v < 0.0);
}

fn fxc_lin_srgb(l: f32) -> f32 {
    let a = abs(l);
    var v: f32;
    if (a <= 0.0031308) { v = a * 12.92; } else { v = 1.055 * pow(a, 1.0 / 2.4) - 0.055; }
    return select(v, -v, l < 0.0);
}

fn fxc_pq_decode(v: f32) -> f32 {
    let p = pow(clamp(v, 0.0, 1.0), 1.0 / 78.84375);
    return pow(max(p - 0.8359375, 0.0) / (18.851563 - 18.6875 * p), 1.0 / 0.15930176) * 10000.0;
}

fn fxc_hlg_inv(v0: f32) -> f32 {
    let v = max(v0, 0.0);
    if (v <= 0.5) { return v * v / 3.0; }
    return (exp((v - 0.55991073) / 0.17883277) + 0.28466892) / 12.0;
}

@fragment
fn fs_fxcolor(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let c = textureLoad(t0, vec2<i32>(pos.xy), 0);
    let al = c.a;
    if (al <= 0.0) { return c; }
    let s = c.rgb / al;
    let trc = u.a.x;
    let y2020 = vec3<f32>(0.2627, 0.6780, 0.0593);
    var o: vec3<f32>;
    if (u.m.x == 64u) {
        var lin: vec3<f32>;
        if (trc == 1.0) {
            lin = vec3<f32>(fxc_pq_decode(s.r), fxc_pq_decode(s.g), fxc_pq_decode(s.b)) / 203.0;
        } else if (trc == 2.0) {
            let e = vec3<f32>(fxc_hlg_inv(s.r), fxc_hlg_inv(s.g), fxc_hlg_inv(s.b));
            let ys = max(dot(y2020, e), 0.0);
            lin = e * (1000.0 * pow(ys, 0.2)) / 203.0;
        } else {
            lin = vec3<f32>(fxc_srgb_lin(s.r), fxc_srgb_lin(s.g), fxc_srgb_lin(s.b));
        }
        let l7 = vec3<f32>(dot(u.b.xyz, lin), dot(u.c.xyz, lin), dot(u.d.xyz, lin));
        o = vec3<f32>(fxc_lin_srgb(l7.r), fxc_lin_srgb(l7.g), fxc_lin_srgb(l7.b));
    } else {
        let l7 = vec3<f32>(fxc_srgb_lin(s.r), fxc_srgb_lin(s.g), fxc_srgb_lin(s.b));
        let lin = max(vec3<f32>(dot(u.b.xyz, l7), dot(u.c.xyz, l7), dot(u.d.xyz, l7)), vec3<f32>(0.0));
        if (trc == 1.0) {
            o = vec3<f32>(pq_encode(lin.r * 203.0), pq_encode(lin.g * 203.0), pq_encode(lin.b * 203.0));
        } else if (trc == 2.0) {
            let f = lin * (203.0 / 1000.0);
            let yd = dot(y2020, f);
            if (yd <= 0.0) {
                o = vec3<f32>(0.0);
            } else {
                let k = pow(yd, (1.0 - 1.2) / 1.2);
                o = vec3<f32>(hlg_oetf(min(f.r * k, 1.0)), hlg_oetf(min(f.g * k, 1.0)), hlg_oetf(min(f.b * k, 1.0)));
            }
        } else {
            o = vec3<f32>(fxc_lin_srgb(lin.r), fxc_lin_srgb(lin.g), fxc_lin_srgb(lin.b));
        }
    }
    return vec4<f32>(o * al, al);
}

// 映像のエフェクトのブラーの段（10 = 一方向、11 = 放射状）。ほかの段と同じシェーダーに入れると、DirectX の古いコンパイラ（FXC）が
// 「compilation aborted」で失敗するので分けた
@fragment
fn fs_fxblur(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let p = pos.xy + u.o.xy;
    let o = u.m.x;
    if (o == 10u) {
        let dir = u.a.xy;
        let sigma = u.a.z;
        let n = i32(u.a.w);
        let step = u.b.x;
        let uniform_w = u.b.y >= 0.5;
        var acc = vec4<f32>(0.0);
        var ws = 0.0;
        for (var t = -n; t <= n; t++) {
            let off = f32(t) * step;
            var wt = 1.0;
            if (!uniform_w) { wt = exp(-(off * off) / (2.0 * sigma * sigma)); }
            acc += fx_sample(p.x + dir.x * off, p.y + dir.y * off, 1u) * wt;
            ws += wt;
        }
        return acc / ws;
    }
    if (o == 11u) {
        let v = (u.a.xy - p) * u.a.z;
        let len = sqrt(v.x * v.x + v.y * v.y);
        let n = clamp(i32(ceil(len / 1.5)), 1, 64);
        var acc = vec4<f32>(0.0);
        for (var t = 0; t < n; t++) {
            let f = f32(t) / f32(n);
            acc += fx_sample(p.x + v.x * f, p.y + v.y * f, 1u);
        }
        return acc / f32(n);
    }
    return vec4<f32>(0.0);
}

// 映像のエフェクトの縁取りの段（16 = 輪郭の点を見つける、17 = 遠くへ伝える、18 = 線を敷く。CPU の `fx::outline_*` と同じ式）。
// 数の並びは `effects::compile` の EffectKind::Outline。輪郭の点は (横の画素の数, 縦の画素の数, 横の端数, 縦の端数)、
// 横が 30000（`effects::OUTLINE_NONE`）なら点がない
@fragment
fn fs_fxline(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let ip = vec2<i32>(pos.xy);
    let q = vec2<i32>(pos.xy + u.o.xy);
    let o = u.m.x;
    var best = vec4<f32>(30000.0, 0.0, 0.0, 0.0);
    if (o == 16u) {
        let c = textureLoad(t0, ip, 0).a * u.a.y;
        var near = 2.0;
        for (var k = 0; k < 4; k++) {
            // 右・左・下・上
            var d = vec2<i32>(1 - 2 * (k & 1), 0);
            if (k >= 2) { d = d.yx; }
            let n = fx_fetch(q.x + d.x, q.y + d.y, 1u).a * u.a.y;
            if ((n >= u.a.x) != (c >= u.a.x)) {
                let t = clamp((u.a.x - c) / (n - c), 0.0, 1.0);
                if (t < near) {
                    near = t;
                    best = vec4<f32>(0.0, 0.0, vec2<f32>(d) * t);
                }
            }
        }
        return best;
    }
    if (o == 17u) {
        let sz = vec2<i32>(u.o.zw);
        let s = i32(u.a.x);
        var near = 1.0e30;
        for (var k = 0; k < 9; k++) {
            let d = vec2<i32>(k % 3 - 1, k / 3 - 1) * s;
            let r = q + d;
            if (r.x >= 0 && r.y >= 0 && r.x < sz.x && r.y < sz.y) {
                let v = fx_fetch(r.x, r.y, 1u);
                if (v.x < 30000.0) {
                    let cell = v.xy + vec2<f32>(d);
                    let e = cell + v.zw;
                    let l = dot(e, e);
                    if (l < near) {
                        near = l;
                        best = vec4<f32>(cell, v.zw);
                    }
                }
            }
        }
        return best;
    }
    let c = textureLoad(t0, ip, 0);
    let v = textureLoad(t1, ip, 0);
    let al = c.a * u.a.y;
    var d = 1.0e6;
    if (v.x < 30000.0) { d = length(v.xy + v.zw); }
    if (al >= u.a.x) { d = -d; }
    var t = clamp((u.a.z - d) / u.a.w + 0.5, 0.0, 1.0);
    if (u.a.w > 1.0) { t = t * t * (3.0 - 2.0 * t); }
    let k = u.b.w * t * max(1.0 - al, 0.0);
    return vec4<f32>(c.rgb + u.b.xyz * k, c.a + k);
}

// 合成モードで重ねる（CPU の `effects::blend_px` と同じ式）。t0 = トラック、t1 = トラックマット、t2 = 下の絵（キャンバス）
// m.x = マットの方式（`fs_track` と同じ）、m.y = 合成モード（`BlendMode::code`）
@fragment
fn fs_blend(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let p = vec2<i32>(pos.xy);
    let t = textureLoad(t0, p, 0);
    let s0 = matted(t, p);
    let s = vec4<f32>(s0.rgb, clamp(s0.a, 0.0, 1.0));
    let d = textureLoad(t2, p, 0);
    let sa = clamp(s.a, 0.0, 1.0);
    let da = clamp(d.a, 0.0, 1.0);
    // 下の映像を読む文字（CPU の `effects::backdrop_px` と同じ式）: 100 = 抜き文字、101 = 映像で塗る、
    // 102 = 下の明るさで色を変える（u.b.x = しきい値、u.b.y = やわらかさ、u.c = 暗い所の色、u.d = 明るい所の色）
    if (u.m.y >= 100u) {
        if (u.m.y == 100u) { return d * (1.0 - sa); }
        if (u.m.y == 101u) { return d * sa; }
        let cb = select(vec3<f32>(0.0), d.rgb / max(da, 1.0e-20), da > 0.0);
        let l = clamp(dot(u.a.yzw, cb) / max(u.a.x, 1.0e-6), 0.0, 1.0);
        let e = backdrop_edge(u.b.x, u.b.y, l);
        let c = u.c + (u.d - u.c) * e;
        let a = sa * c.a;
        return vec4<f32>(c.rgb * a + d.rgb * (1.0 - a), a + d.a * (1.0 - a));
    }
    if (u.m.y == 0u || sa <= 0.0) {
        return s + d * (1.0 - sa);
    }
    let cs = s.rgb / sa;
    let cb = select(vec3<f32>(0.0), d.rgb / max(da, 1.0e-20), da > 0.0);
    let rgb = s.rgb * (1.0 - da) + d.rgb * (1.0 - sa) + sa * da * blend3w(u.m.y, cb, cs, u.a.x);
    return vec4<f32>(rgb, sa + da * (1.0 - sa));
}
