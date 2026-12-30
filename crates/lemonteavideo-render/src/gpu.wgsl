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
    // 動きを見せるトランジションの「画面」（VR では正面の見える範囲。wide.rs の `Area`）: 左上 (x, y)、大きさ
    v: vec4<f32>,
    // x = 画面の外側で縮める度合い（`wd_near`。0 なら縮めない）、y = 360 度の絵の端で両側を混ぜる幅（0 なら混ぜない）、z = VR なら 1
    x: vec4<f32>,
    // 帯に分けた合成（gpu.rs の「帯」）: 描く先と読む画像が、段の全体の絵のどこからか (x, y)、段の全体の大きさ (幅, 高さ)。
    // 分けないときは (0, 0, 幅, 高さ)
    o: vec4<f32>,
};

// 絵柄・段の種類（命令ごとの値 `u.m.x` と同じ）。種類ごとに、この番号の枝（`switch (KIND)`）だけを残した小さなシェーダーにする（`wgsl.rs`）。
// 何十種類もの絵柄を 1 つのシェーダーに入れると、UHD 630 のドライバーは、コンパイルに 2〜4 秒かかっていた。
// （`override` は、使っている naga では、関数の中の定数の式を扱い損ねてエラーになる）
const KIND: u32 = 0u;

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

// VR の映像（正距円筒）を、普通の画面に写す（`vrview::Shot`。CPU の `vrview::draw` と同じ式）。t0 = 元の絵（プリマルチプライド）、
// a = (中心から見る人までの距離, 画面の中心の x, y, 不透明度)、b・c・d の xyz = 画面の点を映像の中の向きに直す行列の行、
// (b.w, c.w) と (d.w, e.x) = 使う目の絵の左上と大きさ（t0 の画素）、e.y = 絵の横に入る方位（ラジアン）、
// m.x = 1 画素の中で読む所の縦横の数、m.y = 1 なら左右の端がつながっている（360 度）
fn vr_texel(p: vec2<i32>) -> vec4<f32> {
    let size = vec2<i32>(i32(u.d.w), i32(u.e.x));
    var q = p;
    if (u.m.y == 1u) {
        q.x = ((q.x % size.x) + size.x) % size.x;
    }
    return textureLoad(t0, clamp(q, vec2<i32>(0), size - vec2<i32>(1)) + vec2<i32>(i32(u.b.w), i32(u.c.w)), 0);
}

fn vr_read(p: vec2<f32>) -> vec4<f32> {
    let r = vec3<f32>((p.x - u.a.y) / u.a.x, (u.a.z - p.y) / u.a.x, 1.0);
    let d = vec3<f32>(dot(u.b.xyz, r), dot(u.c.xyz, r), dot(u.d.xyz, r));
    let size = vec2<f32>(u.d.w, u.e.x);
    let s = vec2<f32>(atan2(d.x, d.z) / u.e.y + 0.5, 0.5 - atan2(d.y, length(d.xz)) / 3.14159265) * size - vec2<f32>(0.5);
    // 180 度の映像には後ろがない（端の 1 画素でなだらかに透明にする）
    var cover = 1.0;
    if (u.m.y == 0u) {
        cover = clamp(min(s.x + 1.0, size.x - s.x), 0.0, 1.0);
    }
    if (cover <= 0.0) {
        return vec4<f32>(0.0);
    }
    let f = floor(s);
    let t = s - f;
    // 大きく縮めるときは、周り 4 画素から（`vrview::COARSE`）
    if (u.m.x >= 3u) {
        let i = vec2<i32>(f);
        let top = mix(vr_texel(i), vr_texel(i + vec2<i32>(1, 0)), t.x);
        let bottom = mix(vr_texel(i + vec2<i32>(0, 1)), vr_texel(i + vec2<i32>(1, 1)), t.x);
        return mix(top, bottom, t.y) * cover;
    }
    var acc = vec4<f32>(0.0);
    var sum = 0.0;
    for (var j = -1; j <= 2; j++) {
        let wy = cubic(f32(j) - t.y);
        for (var i = -1; i <= 2; i++) {
            let g = cubic(f32(i) - t.x) * wy;
            acc += vr_texel(vec2<i32>(f) + vec2<i32>(i, j)) * g;
            sum += g;
        }
    }
    let c = acc / sum;
    let a = clamp(c.a, 0.0, 1.0);
    return vec4<f32>(clamp(c.rgb, vec3<f32>(0.0), vec3<f32>(a)), a) * cover;
}

@fragment
fn fs_vr(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let n = i32(u.m.x);
    let at = floor(pos.xy) + u.o.xy;
    var acc = vec4<f32>(0.0);
    for (var j = 0; j < n; j++) {
        for (var i = 0; i < n; i++) {
            acc += vr_read(at + (vec2<f32>(f32(i), f32(j)) + vec2<f32>(0.5)) / f32(n));
        }
    }
    return acc / f32(n * n) * u.a.w;
}

// VR のタイムラインに絵を貼る（`sphere::Shot`。CPU の `sphere::draw` と同じ式）。片目ずつ描く。t0 = 元の絵（プリマルチプライド）、
// a = 出力の、この目の絵の左上と大きさ（画素）、b・c・d の xyz = 出力の向き (右, 上, 正面) を元の絵の座標に直す行列の行、
// b.w = 出力の横に入る方位（ラジアン）、c.w = 平らな画面なら見る人までの距離（元の絵の画素）・VR の絵なら元の絵の横に入る方位、
// d.w = 不透明度、e = 元の絵の使う範囲の左上と大きさ（t0 の画素）、m.x = 1 画素の中で読む所の縦横の数、m.y = 1 なら VR の絵・0 なら
// 平らな画面、m.z = 1 なら元の絵の左右の端がつながっている（360 度）
fn sphere_texel(p: vec2<i32>) -> vec4<f32> {
    let size = vec2<i32>(i32(u.e.z), i32(u.e.w));
    var q = p;
    if (u.m.y == 0u) {
        if (p.x < 0 || p.y < 0 || p.x >= size.x || p.y >= size.y) {
            return vec4<f32>(0.0);
        }
    } else {
        if (u.m.z == 1u) {
            q.x = ((q.x % size.x) + size.x) % size.x;
        }
        q = clamp(q, vec2<i32>(0), size - vec2<i32>(1));
    }
    return textureLoad(t0, q + vec2<i32>(i32(u.e.x), i32(u.e.y)), 0);
}

fn sphere_read(p: vec2<f32>) -> vec4<f32> {
    let lon = ((p.x - u.a.x) / u.a.z - 0.5) * u.b.w;
    let lat = (0.5 - (p.y - u.a.y) / u.a.w) * 3.14159265;
    let d = vec3<f32>(sin(lon) * cos(lat), sin(lat), cos(lon) * cos(lat));
    let r = vec3<f32>(dot(u.b.xyz, d), dot(u.c.xyz, d), dot(u.d.xyz, d));
    let size = u.e.zw;
    if (u.m.y == 0u) {
        if (r.z < 1.0e-4) {
            return vec4<f32>(0.0);
        }
        let s = vec2<f32>(size.x * 0.5 + r.x / r.z * u.c.w, size.y * 0.5 - r.y / r.z * u.c.w) - vec2<f32>(0.5);
        if (s.x <= -1.0 || s.y <= -1.0 || s.x >= size.x || s.y >= size.y) {
            return vec4<f32>(0.0);
        }
        let f = floor(s);
        let t = s - f;
        let i = vec2<i32>(f);
        let top = mix(sphere_texel(i), sphere_texel(i + vec2<i32>(1, 0)), t.x);
        let bottom = mix(sphere_texel(i + vec2<i32>(0, 1)), sphere_texel(i + vec2<i32>(1, 1)), t.x);
        return mix(top, bottom, t.y);
    }
    let s = vec2<f32>(atan2(r.x, r.z) / u.c.w + 0.5, 0.5 - atan2(r.y, length(r.xz)) / 3.14159265) * size - vec2<f32>(0.5);
    // 180 度の映像には後ろがない（端の 1 画素でなだらかに透明にする）
    var cover = 1.0;
    if (u.m.z == 0u) {
        cover = clamp(min(s.x + 1.0, size.x - s.x), 0.0, 1.0);
    }
    if (cover <= 0.0) {
        return vec4<f32>(0.0);
    }
    let f = floor(s);
    let t = s - f;
    // 大きく縮めるときは、周り 4 画素から（`vrview::COARSE`）
    if (u.m.x >= 3u) {
        let i = vec2<i32>(f);
        let top = mix(sphere_texel(i), sphere_texel(i + vec2<i32>(1, 0)), t.x);
        let bottom = mix(sphere_texel(i + vec2<i32>(0, 1)), sphere_texel(i + vec2<i32>(1, 1)), t.x);
        return mix(top, bottom, t.y) * cover;
    }
    var acc = vec4<f32>(0.0);
    var sum = 0.0;
    for (var j = -1; j <= 2; j++) {
        let wy = cubic(f32(j) - t.y);
        for (var i = -1; i <= 2; i++) {
            let g = cubic(f32(i) - t.x) * wy;
            acc += sphere_texel(vec2<i32>(f) + vec2<i32>(i, j)) * g;
            sum += g;
        }
    }
    let c = acc / sum;
    let a = clamp(c.a, 0.0, 1.0);
    return vec4<f32>(clamp(c.rgb, vec3<f32>(0.0), vec3<f32>(a)), a) * cover;
}

@fragment
fn fs_sphere(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let n = i32(u.m.x);
    let at = floor(pos.xy) + u.o.xy;
    var acc = vec4<f32>(0.0);
    for (var j = 0; j < n; j++) {
        for (var i = 0; i < n; i++) {
            acc += sphere_read(at + (vec2<f32>(f32(i), f32(j)) + vec2<f32>(0.5)) / f32(n));
        }
    }
    return acc / f32(n * n) * u.d.w;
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
// 6 = 輝度（透過を掛けた色で書き出したもの。色はそのまま）、5 = 輝度（黒背景の録画。黒と混ざる前の色に戻す。b.z = 色に掛けるマットのべき。`hdr::Target::on_black_power`）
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
        case 6u: { return vec4<f32>(min(t.rgb, vec3<f32>(t.a * luma)), t.a * luma); }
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

// 縮めて仕上げる（b.xy = 元の大きさ、b.zw = 描く先の大きさ）: 1 画素に入る元の画素すべての平均。`fs_scale` は 4x4 画素しか読まないので、
// 何分の 1 にもするときは間の画素を飛ばしてしまう
@fragment
fn fs_out_small(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let k = u.b.xy / u.b.zw;
    let lo = (pos.xy - vec2<f32>(0.5)) * k;
    let hi = min(lo + k, u.b.xy);
    var acc = vec4<f32>(0.0);
    var sum = 0.0;
    for (var y = i32(lo.y); f32(y) < hi.y; y++) {
        let wy = min(hi.y, f32(y) + 1.0) - max(lo.y, f32(y));
        for (var x = i32(lo.x); f32(x) < hi.x; x++) {
            let w = wy * (min(hi.x, f32(x) + 1.0) - max(lo.x, f32(x)));
            acc += textureLoad(t0, vec2<i32>(x, y), 0) * w;
            sum += w;
        }
    }
    let c = acc / sum;
    let a = clamp(c.a, 0.0, 1.0);
    return vec4<f32>(clamp(c.rgb, vec3<f32>(0.0), vec3<f32>(a)), a);
}

// 書き出し: YUV（リミテッドレンジ）。キャンバスは黒の上に合成済みとして RGB を 0〜1 に切り詰める（CPU の `canvas_to_yuv` と同じ）。
// a = (kr, kb, kg, 0)、m.x = 1 なら 4:2:0（色差は左の画素を中心に横 3 画素・縦 2 行の平均）、2 なら 4:2:2（横 3 画素の平均）。
// o.xy = 描く先の左上 - キャンバスの左上（帯に分けた合成。分けないときは 0）
fn rgb_at(p: vec2<i32>) -> vec3<f32> {
    return clamp(textureLoad(t0, p + vec2<i32>(u.o.xy), 0).rgb, vec3<f32>(0.0), vec3<f32>(1.0));
}

// 横に間引く色差: 位置は動画の規格の「左の画素」なので、左の画素を中心に両どなりも使う（1・2・1）。m.w = 作業の画像の右端
fn rgb_left(p: vec2<i32>) -> vec3<f32> {
    let q = p + vec2<i32>(u.o.xy);
    let r = i32(u.m.w);
    let a = clamp(textureLoad(t0, vec2<i32>(clamp(q.x - 1, 0, r), q.y), 0).rgb, vec3<f32>(0.0), vec3<f32>(1.0));
    let b = clamp(textureLoad(t0, vec2<i32>(clamp(q.x, 0, r), q.y), 0).rgb, vec3<f32>(0.0), vec3<f32>(1.0));
    let c = clamp(textureLoad(t0, vec2<i32>(clamp(q.x + 1, 0, r), q.y), 0).rgb, vec3<f32>(0.0), vec3<f32>(1.0));
    return (a + b * 2.0 + c) * 0.25;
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
        c = (rgb_left(p) + rgb_left(p + vec2<i32>(0, 1))) * 0.5;
    } else if (u.m.x == 2u) {
        c = rgb_left(vec2<i32>(pos.xy) * vec2<i32>(2, 1));
    } else {
        c = rgb_at(vec2<i32>(pos.xy));
    }
    let y = luma(c);
    let cb = (128.0 + 224.0 * (c.b - y) / (2.0 * (1.0 - u.a.y))) / 255.0;
    let cr = (128.0 + 224.0 * (c.r - y) / (2.0 * (1.0 - u.a.x))) / 255.0;
    return vec4<f32>(clamp(cb, 0.0, 1.0), clamp(cr, 0.0, 1.0), 0.0, 1.0);
}

// 書き出しの透過（CPU の `unmix` と同じ式）: プリマルチプライドのキャンバスの色を、透過を掛ける前の色に。透明な所には近くの色を
// 広げておく（圧縮したときに、縁に黒がにじまない）
@fragment
fn fs_unmix(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let p = vec2<i32>(pos.xy);
    let c = textureLoad(t0, p, 0);
    let a = clamp(c.a, 0.0, 1.0);
    let empty = 1.0 / 4096.0;
    if (a > empty) {
        return vec4<f32>(clamp(c.rgb / a, vec3<f32>(0.0), vec3<f32>(1.0)), a);
    }
    let size = vec2<i32>(textureDimensions(t0));
    for (var r = 1; r <= 8; r = r * 2) {
        var s = vec4<f32>(0.0);
        for (var dy = -1; dy <= 1; dy++) {
            for (var dx = -1; dx <= 1; dx++) {
                let q = p + vec2<i32>(dx, dy) * r;
                if ((dx != 0 || dy != 0) && all(q >= vec2<i32>(0)) && all(q < size)) {
                    s += textureLoad(t0, q, 0);
                }
            }
        }
        if (s.a > empty) {
            return vec4<f32>(clamp(s.rgb / s.a, vec3<f32>(0.0), vec3<f32>(1.0)), a);
        }
    }
    return vec4<f32>(0.0, 0.0, 0.0, a);
}

// 書き出しの透過の面。b.xy = 透明の値と、不透明までの幅
@fragment
fn fs_a(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let a = clamp(textureLoad(t0, vec2<i32>(pos.xy), 0).a, 0.0, 1.0);
    return vec4<f32>((u.b.x + u.b.y * a) / 255.0, 0.0, 0.0, 1.0);
}

@fragment
fn fs_a16(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<u32> {
    let a = clamp(textureLoad(t0, vec2<i32>(pos.xy), 0).a, 0.0, 1.0);
    return vec4<u32>(u32(u.b.x + u.b.y * a + 0.5), 0u, 0u, 1u);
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
        c = (rgb_left(p) + rgb_left(p + vec2<i32>(0, 1))) * 0.5;
    } else if (u.m.x == 2u) {
        c = rgb_left(vec2<i32>(pos.xy) * vec2<i32>(2, 1));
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

// 幅 b (> 0) のますに分けたとき、a が入るますの番号（core の `effects::cell_of` と同じ）。
// まわりのますも見て描くもの（果物の列・パズルのピースなど）は、1 つずれても絵が変わらないので、ふつうの floor にしている
fn cell_of(a: f32, b: f32) -> f32 {
    let q = a / b;
    return floor(q + abs(q) * 5.0e-7);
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
    switch (KIND) {
        case 1u: {}
        default: {
            if (work == 1.0) {
                return cct_decode(v);
            }
        }
    }
    return sp(v, 2.2);
}

fn from_lin(l: f32, work: f32) -> f32 {
    switch (KIND) {
        case 1u: {}
        default: {
            if (work == 1.0) {
                return cct_encode(l);
            }
        }
    }
    return sp(l, 1.0 / 2.2);
}

fn wheel1(b: u32, k: u32, x: f32) -> f32 {
    return sp(pg(b + 28u + k) + pg(b + 31u + k) * x, pg(b + 34u + k));
}

// 1 つのノードの、トーンカーブ・色相のカーブ・LUT
fn apply_tables(b: u32, flags: u32, c: vec3<f32>) -> vec3<f32> {
    var o = c;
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
    switch (KIND) {
        case 1u: {}
        default: { o = apply_tables(b, flags, o); }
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

// ノードを掛ける割合（クオリファイア・ウィンドウ）
fn node_key(b: u32, c: vec3<f32>, pos: vec2<f32>, size: vec2<f32>) -> f32 {
    switch (KIND) {
        case 1u: { return 1.0; }
        default: { return node_key_all(b, c, pos, size); }
    }
}

fn node_key_all(b: u32, c: vec3<f32>, pos: vec2<f32>, size: vec2<f32>) -> f32 {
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

// 入力の変換（色の管理）
fn grade_in(cm: bool, c0: vec3<f32>) -> vec3<f32> {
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
    return c;
}

// 出力の変換（色の管理）と粒子
fn grade_out(cm: bool, c: vec3<f32>, pos: vec2<f32>, size: vec2<f32>) -> vec3<f32> {
    var o = c;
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
        let gx = i32(cell_of(pos.x, max(sz, 1e-3)));
        let gy = i32(cell_of(pos.y, max(sz, 1e-3)));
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

// プログラムを 1 画素（ストレートの RGB）に掛ける（core の `Program::apply_at` と同じ）。pos = 画素の中心、size = 画面の大きさ
fn run_grade(c0: vec3<f32>, pos: vec2<f32>, size: vec2<f32>) -> vec3<f32> {
    let split = pg(3u);
    if (split >= 0.0 && pos.x < split * size.x) {
        return c0;
    }
    let cm = pg(1u) != 0.0;
    var c = c0;
    switch (KIND) {
        case 1u: {}
        default: { c = grade_in(cm, c); }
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
        switch (KIND) {
            case 1u: {}
            default: {
                if (show == f32(i)) {
                    return vec3<f32>(k);
                }
            }
        }
        if (mode == 1.0) {
            acc = acc + (corrected - src) * k;
        } else {
            acc = acc + (corrected - acc) * k;
        }
    }
    switch (KIND) {
        case 1u: { return acc; }
        default: { return grade_out(cm, acc, pos, size); }
    }
}

// クロマキーと色補正を掛ける（CPU の `filter_px` と同じ）。KIND 1 は、クロマキーがなく、基本の補正だけのときの軽いもの（core の `Program::is_basic`）。m.x: 1 = 色補正（group 2 のプログラム。a.xy = 画面の大きさ）、2 = クロマキー、3 = 両方（キー → 色補正の順）
@fragment
fn fs_grade(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let p0 = textureLoad(t0, vec2<i32>(pos.xy), 0);
    if (p0.a <= 0.0) {
        return p0;
    }
    var c = p0.rgb / p0.a;
    var a = p0.a;
    switch (KIND) {
        case 1u: {}
        default: {
            if ((u.m.x & 2u) != 0u) {
                let kk = key(c);
                c = kk.rgb;
                a = a * kk.a;
                if (a <= 0.0) {
                    return vec4<f32>(0.0);
                }
            }
        }
    }
    if ((u.m.x & 1u) == 0u) {
        return vec4<f32>(c * a, a);
    }
    let o = run_grade(c, pos.xy + u.o.xy, u.a.xy);
    return vec4<f32>(o * a, a);
}

// ガラスが割れる（shatter.rs の `shade_px` と同じ式）。t0 = 割れる前の絵（出力と同じ大きさ、プリマルチプライド）。
// m.x = 描くものの番号。値は表 `shards` に 1 つ `SHARD_STRIDE` 個ずつ（`Shard::pack` の順）。
// a = (打った点 x, y, 1080 の画面の 1 画素が出力の何画素か, 対角線の長さ)、b = (打った所の光, 波の位置, 波の強さ, 0)、
// c, d, e = 塗る色（光・断面の暗い所・断面の明るい所。タイムラインの色）
@group(2) @binding(0) var<storage, read> shards: array<vec4<f32>>;
const SHARD_STRIDE: u32 = 19u;

fn tri(x: f32) -> f32 {
    return abs((x - floor(x)) - 0.5) * 4.0 - 1.0;
}

// 割れ口のゆらぎ（shatter.rs の `jag`）
fn jag(q: vec2<f32>, k: f32, r: f32) -> f32 {
    let p = q * k;
    let v = 0.5 * sin(p.x * 0.023 + p.y * 0.011) + 0.32 * sin(p.x * -0.009 + p.y * 0.027 + 1.3) + 0.1 * tri(p.x * 0.083 - p.y * 0.061 + 0.71) * tri(p.x * 0.031 + p.y * 0.047);
    return v * min(0.15 + r * k * 0.0035, 1.0);
}

// 割れる前の絵の (x, y) の色（画素の中心が (i + 0.5) の双線形。絵の外は端の色）
fn shard_pick(at: vec2<f32>) -> vec4<f32> {
    let s = clamp(at, vec2<f32>(0.5), u.o.zw - vec2<f32>(0.5)) - vec2<f32>(0.5);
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
    return top + (bot - top) * t.y;
}

@fragment
fn fs_shard(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let base = u.m.x * SHARD_STRIDE;
    let h0 = shards[base]; // 画面の位置、元の位置
    let h1 = shards[base + 1u]; // inv 0〜3
    let h2 = shards[base + 2u]; // inv 4, 5、種類、辺の数
    let h3 = shards[base + 3u]; // 明るさ、映り込み、不透明度、離れた度合い
    let d = pos.xy + u.o.xy - h0.xy;
    let white = u.c.xyz;
    let px = u.a.z;
    if (h2.z == 2.0) {
        // きらめき: 4 方向にのびる光と、まわりのにじみ
        let q = abs(d * vec2<f32>(h1.x, h1.w));
        let r = length(q);
        if (r >= 1.0) {
            discard;
        }
        let fall = (1.0 - r) * (1.0 - r);
        let a = min((0.012 / (q.x * q.y * 6.0 + 0.012)) * fall + (1.0 - smoothstep(0.0, 0.16, r)) + 0.22 * fall * fall, 1.0) * h3.z * shard_pick(h0.zw).a;
        return vec4<f32>(white * a, a);
    }
    let q = 1.0 + h2.x * d.x + h2.y * d.y;
    if (q <= 0.02) {
        discard;
    }
    let h4 = shards[base + 4u]; // 光の筋 (位置, 幅, 強さ)、薄さ
    let h5 = shards[base + 5u]; // 映り方のずれ、輪郭のやわらかさ、ゆらぎ
    let h6 = shards[base + 6u]; // 横の端の向きと、両端の位置
    let shadow = h2.z == 1.0;
    let loose = h3.w;
    let p = h0.zw + vec2<f32>(h1.x * d.x + h1.y * d.y, h1.z * d.x + h1.w * d.y) / q;
    let iv = p - u.a.xy;
    let r = length(iv);
    // 割れ口の模様の位置（画面の左上から）
    let gp = p - u.v.xy;
    var j = 0.0;
    if (h5.w > 0.0) {
        j = jag(gp, 1.0 / px, r) * h5.w;
    }
    var lap = 0.5;
    if (!shadow) {
        lap = 1.0 - 0.5 * loose;
    }
    let vary = 0.5 + 0.5 * tri((gp.x * 0.011 - gp.y * 0.007) / px) * tri((gp.x * 0.004 + gp.y * 0.013) / px + 0.3);
    var front = 1e30;
    var hull = 1e30;
    var dmin = 1e30;
    var el = vec4<f32>(0.0);
    var en = vec4<f32>(0.0);
    var light = 0.0;
    var dark = 0.0;
    var frost = 0.0;
    let n = u32(h2.w);
    for (var i = 0u; i < n; i = i + 1u) {
        let l = shards[base + 7u + i * 2u]; // 辺 (a, b, c, 倍率)
        let e = shards[base + 8u + i * 2u]; // 内向きの法線、ひびが届いた距離、断面の幅
        let k = abs(l.w);
        var s = j;
        if (e.z < 0.0) {
            s = 0.0;
        } else if (l.w < 0.0) {
            s = -j;
        }
        let di = (l.x * d.x + l.y * d.y + l.z) / q + s;
        let ds = di * q * k;
        front = min(front, ds);
        hull = min(hull, ds + e.w);
        if (di < dmin) {
            dmin = di;
            el = l;
            en = e;
        }
        if (shadow) {
            continue;
        }
        var reach = 0.0;
        if (e.z >= 0.0) {
            reach = clamp((e.z - r) / (0.035 * u.a.w), 0.0, 1.0);
        }
        let vis = max(loose, reach);
        if (vis > 0.0 && ds < 16.0 * px) {
            let lf = (l.x * SHARD_LIGHT.x + l.y * SHARD_LIGHT.y) * k;
            let ln = (1.0 - smoothstep(0.3, (1.7 + 1.7 * vary) * px + 0.4, ds)) * vis;
            light = max(light, ln * (0.26 - 0.6 * min(lf, 0.0) + 0.14 * vary));
            dark = max(dark, (1.0 - smoothstep(0.0, 1.5 * px + 0.7, ds)) * vis * (0.3 + 0.4 * max(lf, 0.0)));
            frost = max(frost, (1.0 - smoothstep(0.0, (3.0 + 12.0 * vary) * px, ds)) * vis * (0.2 - 0.1 * lf));
        }
    }
    let across = dot(d, h6.xy);
    hull = min(hull, min(across - h6.z, h6.w - across));
    let ch = clamp(hull / h5.z + lap, 0.0, 1.0);
    let cov = ch * h3.z;
    if (cov <= 0.0) {
        discard;
    }
    if (shadow) {
        let a = ch * ch * (3.0 - 2.0 * ch) * h3.z * shard_pick(p).a;
        return vec4<f32>(0.0, 0.0, 0.0, a);
    }
    var near = loose;
    if (en.z >= 0.0) {
        near = max(loose, clamp((en.z - r) / (0.035 * u.a.w), 0.0, 1.0));
    }
    let bevel = (1.0 - smoothstep(0.0, (9.0 + 9.0 * loose) * px, max(dmin, 0.0))) * near;
    let bend = bevel * bevel * (5.0 + 9.0 * loose) * px + max(-dmin, 0.0);
    let w = (r - u.b.y) / (0.05 * u.a.w);
    let push = u.b.z * max(1.0 - w * w, 0.0) * (1.0 - loose) / max(r, 1.0);
    let o = p + h5.xy - iv * push;
    var c = shard_pick(o + en.xy * bend);
    if (bevel > 0.02) {
        c.r = shard_pick(o + en.xy * bend * 0.55).r;
        c.b = shard_pick(o + en.xy * bend * 1.5).b;
    }
    let a = c.a;
    if (a <= 0.0) {
        discard;
    }
    let g = r / (0.11 * u.a.w);
    let flash = u.b.x * max(1.0 / (1.0 + g * g * g) - 0.02, 0.0) * (1.0 - loose);
    let crush = (1.0 - smoothstep(0.0, 0.034 * u.a.w, r)) * smoothstep(0.0, 0.03, u.b.y / u.a.w) * (0.25 + 0.5 * vary);
    let along = dot(p - h0.zw, -SHARD_LIGHT);
    let band = (1.0 - smoothstep(0.0, h4.y, abs(along - h4.x))) * h4.z;
    let sheen = min(h3.y * clamp(1.0 - along / (h4.y * 5.0), 0.2, 1.8), 1.0);
    let veil = 1.0 - (1.0 - sheen) * (1.0 - band) * (1.0 - frost) * (1.0 - crush) * (1.0 - min(flash, 1.0)) * (1.0 - light);
    let face = min(clamp(front / h5.z + lap, 0.0, 1.0) / max(ch, 1e-4), 1.0);
    let lf = (el.x * SHARD_LIGHT.x + el.y * SHARD_LIGHT.y) * abs(el.w);
    let t = (gp.x * en.y - gp.y * en.x) / px;
    let grain = 0.5 + 0.5 * tri(t * 0.021) * tri(t * 0.008 + 0.4);
    let edge = clamp(0.42 - 0.4 * lf + 0.34 * grain, 0.0, 1.0);
    let keep = 1.0 - h4.w * (1.0 - veil);
    let v = min(c.rgb * h3.x, vec3<f32>(a)) * (1.0 - dark) * keep * (1.0 - veil) + white * a * veil;
    let side = (u.d.xyz + (u.e.xyz - u.d.xyz) * edge) * a * 0.82 + c.rgb * 0.18;
    let solid = keep * (1.0 - veil) + veil;
    return vec4<f32>((v * face + side * (1.0 - face)) * cov, a * (solid * face + (1.0 - face)) * cov);
}

const SHARD_LIGHT: vec2<f32> = vec2<f32>(-0.555, -0.832);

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
    let hard = noise(i32(cell_of(pos.x, s)), i32(cell_of(pos.y, s)), sd) + 0.5;
    let v00 = noise(i0, j0, sd) + 0.5;
    let v10 = noise(i0 + 1, j0, sd) + 0.5;
    let v01 = noise(i0, j0 + 1, sd) + 0.5;
    let v11 = noise(i0 + 1, j0 + 1, sd) + 0.5;
    let top = v00 + (v10 - v00) * tx;
    let bot = v01 + (v11 - v01) * tx;
    let sm = top + (bot - top) * ty;
    return hard + (sm - hard) * soft;
}

fn fx_point(c: vec3<f32>, pos: vec2<f32>) -> vec3<f32> {
    switch (KIND) {
        case 1u: { return mix(c, vec3<f32>(1.0) - c, u.a.x); }
        case 2u: {
            let l = luma709(c);
            var k = select(0.0, 1.0, l >= u.a.x);
            if (u.a.y > 0.0) {
                k = fx_smooth(u.a.x - u.a.y * 0.5, u.a.x + u.a.y * 0.5, l);
            }
            return mix(u.b.xyz, u.c.xyz, k);
        }
        case 3u: {
            let n = u.a.x;
            return min(floor(clamp(c, vec3<f32>(0.0), vec3<f32>(1.0)) * n), vec3<f32>(n - 1.0)) / (n - 1.0);
        }
        case 4u: {
            let l = clamp(luma709(c), 0.0, 1.0);
            var g = mix(u.b.xyz, u.d.xyz, l);
            if (u.a.y >= 0.5) {
                g = select(mix(u.c.xyz, u.d.xyz, (l - 0.5) * 2.0), mix(u.b.xyz, u.c.xyz, l * 2.0), l < 0.5);
            }
            return mix(c, g, u.a.x);
        }
        case 5u: { return mix(c, u.b.xyz, u.a.x); }
        case 6u: {
            let s = u.a.y;
            let cx = i32(cell_of(pos.x, s));
            let cy = i32(cell_of(pos.y, s));
            let seed = u32(u.a.w);
            let mono = u.a.z >= 0.5;
            let n = vec3<f32>(noise(cx, cy, fx_seed(seed, 0u, mono)), noise(cx, cy, fx_seed(seed, 1u, mono)), noise(cx, cy, fx_seed(seed, 2u, mono)));
            return max(c + n * 2.0 * u.a.x, vec3<f32>(0.0));
        }
        case 7u: {
            let s = u.a.y;
            let seed = u32(u.a.w);
            let mono = u.a.z >= 0.5;
            let soft = u.b.x;
            let n = vec3<f32>(fx_block(pos, s, fx_seed(seed, 0u, mono), soft), fx_block(pos, s, fx_seed(seed, 1u, mono), soft), fx_block(pos, s, fx_seed(seed, 2u, mono), soft));
            return c + (blend3(4u, c, n) - c) * u.a.x;
        }
        default: { return c; }
    }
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
        return vec3<f32>(cell_of(pos.x - w * 0.5, s) * s + s * 0.5 + w * 0.5, cell_of(pos.y - h * 0.5, s) * s + s * 0.5 + h * 0.5, 1.0);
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
    switch (KIND) {
        case 8u: {
            // 走査線: 線の高さの中の絵を縦に平均して 1 本の中身にし、ビームの形で暗くする (CPU の `fx.rs` の op::SCANLINES と同じ)
            let period = u.a.y;
            let v = p.y + u.a.w;
            let ln = cell_of(v, period);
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
        default: {
            let al = c.a;
            if (al <= 0.0) { return c; }
            let r = fx_point(c.rgb / al, p);
            return vec4<f32>(r * al, al);
        }
        case 9u: {
            return c * fx_mask(p);
        }
        case 12u: {
            let al = c.a;
            if (al <= 0.0) { return vec4<f32>(0.0); }
            let l = luma709(c.rgb / al);
            let k = max(l - u.a.x, 0.0) / max(1.0 - u.a.x, 1.0e-3);
            return vec4<f32>(c.rgb * k * u.b.xyz, al * k);
        }
        case 13u: {
            let d = textureLoad(t1, ip, 0);
            if (u.a.x < 0.5) {
                return vec4<f32>(c.rgb + d.rgb * u.a.y, min(c.a + d.a * u.a.y, 1.0));
            }
            return vec4<f32>(max(c.rgb + (c.rgb - d.rgb) * u.a.y, vec3<f32>(0.0)), c.a);
        }
        case 14u: {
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
        case 15u: {
            let mono = u.a.z >= 0.5;
            let ep = vec2<i32>(p);
            let gx = -fx_edge_l(ep.x - 1, ep.y - 1) - 2.0 * fx_edge_l(ep.x - 1, ep.y) - fx_edge_l(ep.x - 1, ep.y + 1) + fx_edge_l(ep.x + 1, ep.y - 1) + 2.0 * fx_edge_l(ep.x + 1, ep.y) + fx_edge_l(ep.x + 1, ep.y + 1);
            let gy = -fx_edge_l(ep.x - 1, ep.y - 1) - 2.0 * fx_edge_l(ep.x, ep.y - 1) - fx_edge_l(ep.x + 1, ep.y - 1) + fx_edge_l(ep.x - 1, ep.y + 1) + 2.0 * fx_edge_l(ep.x, ep.y + 1) + fx_edge_l(ep.x + 1, ep.y + 1);
            let g4 = clamp(sqrt(gx * gx + gy * gy), vec4<f32>(0.0), vec4<f32>(1.0));
            var e = select(g4.xyz, vec3<f32>(g4.w), mono);
            if (u.a.y >= 0.5) { e = vec3<f32>(1.0) - e; }
            return vec4<f32>(c.rgb + (e * c.a - c.rgb) * u.a.x, c.a);
        }
    }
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

// SDR の色 `s`（ストレート）をタイムラインの色に。`r0`〜`r2` = 原色の行列の行、`trc` = 伝達関数（1 = PQ、2 = HLG、ほかは SDR）
fn fxc_from_sdr(s: vec3<f32>, trc: f32, r0: vec3<f32>, r1: vec3<f32>, r2: vec3<f32>) -> vec3<f32> {
    let l7 = vec3<f32>(fxc_srgb_lin(s.r), fxc_srgb_lin(s.g), fxc_srgb_lin(s.b));
    let lin = max(vec3<f32>(dot(r0, l7), dot(r1, l7), dot(r2, l7)), vec3<f32>(0.0));
    if (trc == 1.0) {
        return vec3<f32>(pq_encode(lin.r * 203.0), pq_encode(lin.g * 203.0), pq_encode(lin.b * 203.0));
    }
    if (trc == 2.0) {
        let f = lin * (203.0 / 1000.0);
        let yd = dot(vec3<f32>(0.2627, 0.6780, 0.0593), f);
        if (yd <= 0.0) {
            return vec3<f32>(0.0);
        }
        let k = pow(yd, (1.0 - 1.2) / 1.2);
        return vec3<f32>(hlg_oetf(min(f.r * k, 1.0)), hlg_oetf(min(f.g * k, 1.0)), hlg_oetf(min(f.b * k, 1.0)));
    }
    return vec3<f32>(fxc_lin_srgb(lin.r), fxc_lin_srgb(lin.g), fxc_lin_srgb(lin.b));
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
        o = fxc_from_sdr(s, trc, u.b.xyz, u.c.xyz, u.d.xyz);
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

// ---------------------------------------------------------------------------------------------
// 飾りの粒と、飾りのあるトランジション（decor.rs・festive.rs と同じ式）。
// 粒（fs_decor）・窓（fs_window）: a = (中心 x, y, 不透明度, 縁のやわらかさ)、b = 画素 → 形の座標、c.xyz・d.xyz = 色（窓は c.xy = ふくらみ・レンズ）、
// e = 形ごとの値、m.x = 形の番号
// 画面全体の式（fs_field_mask・fs_field_light）: a〜e = 20 個の値、m.x = 式の番号
// どちらも f.xyz・g.xyz・h.xyz = SDR の色をタイムラインの色に直す行列、f.w = 伝達関数（0 = 直さない、1 = PQ、2 = HLG、3 = SDR）

const DC_TAU: f32 = 6.283185307179586;

// SDR の色（プリマルチプライド）をタイムラインの色に（decor.rs の `Tone::px`）
fn dc_tone(c: vec4<f32>) -> vec4<f32> {
    if (u.f.w == 0.0 || c.a <= 0.0) {
        return c;
    }
    return vec4<f32>(fxc_from_sdr(c.rgb / c.a, u.f.w, u.f.xyz, u.g.xyz, u.h.xyz) * c.a, c.a);
}

// smoothstep と同じだが、端の大小が逆でもよい
fn dc_smooth(a: f32, b: f32, x: f32) -> f32 {
    let t = clamp((x - a) / (b - a), 0.0, 1.0);
    return t * t * (3.0 - 2.0 * t);
}

fn dc_rnd(a: u32, b: u32) -> f32 {
    var x = (a * 0x9E3779B9u) ^ (b * 0x85EBCA6Bu) ^ 0x2545F491u;
    x = x ^ (x >> 16u);
    x = x * 0x7FEB352Du;
    x = x ^ (x >> 15u);
    x = x * 0x846CA68Bu;
    x = x ^ (x >> 16u);
    return f32(x >> 8u) / 16777216.0;
}

fn dc_seg(p: vec2<f32>, a: vec2<f32>, b: vec2<f32>) -> f32 {
    let q = p - a;
    let d = b - a;
    let h = clamp(dot(q, d) / dot(d, d), 0.0, 1.0);
    return length(q - d * h);
}

fn dc_cone(p: vec2<f32>, a: vec2<f32>, b: vec2<f32>, r0: f32, r1: f32) -> f32 {
    let q = p - a;
    let d = b - a;
    let h = clamp(dot(q, d) / dot(d, d), 0.0, 1.0);
    return length(q - d * h) - mix(r0, r1, h);
}

fn dc_ellipse(p: vec2<f32>, r: vec2<f32>) -> f32 {
    let k0 = length(p / r);
    let k1 = length(p / (r * r));
    if (k1 <= 1.0e-6) {
        return -min(r.x, r.y);
    }
    return k0 * (k0 - 1.0) / k1;
}

fn dc_ellipse_r(p: vec2<f32>, c: vec2<f32>, r: vec2<f32>, cs: f32, sn: f32) -> f32 {
    let d = p - c;
    return dc_ellipse(vec2<f32>(d.x * cs + d.y * sn, -d.x * sn + d.y * cs), r);
}

fn dc_smin(a: f32, b: f32, k: f32) -> f32 {
    let h = max(k - abs(a - b), 0.0) / k;
    return min(a, b) - h * h * k * 0.25;
}

fn dc_side(p: vec2<f32>, a: vec2<f32>, b: vec2<f32>) -> f32 {
    return (b.x - a.x) * (p.y - a.y) - (b.y - a.y) * (p.x - a.x);
}

fn dc_triangle(p: vec2<f32>, a: vec2<f32>, b: vec2<f32>, c: vec2<f32>) -> f32 {
    let s = select(-1.0, 1.0, dc_side(c, a, b) >= 0.0);
    let inside = min(min(s * dc_side(p, a, b), s * dc_side(p, b, c)), s * dc_side(p, c, a));
    let d = min(min(dc_seg(p, a, b), dc_seg(p, b, c)), dc_seg(p, c, a));
    return select(d, -d, inside >= 0.0);
}

fn dc_heart(q: vec2<f32>) -> f32 {
    let x = abs(q.x) * 0.64;
    let y = 0.56 - q.y * 0.64;
    var d: f32;
    if (x + y > 1.0) {
        d = length(vec2<f32>(x - 0.25, y - 0.75)) - 0.3535534;
    } else {
        let m = 0.5 * max(x + y, 0.0);
        let a = x * x + (y - 1.0) * (y - 1.0);
        let b = (x - m) * (x - m) + (y - m) * (y - m);
        d = sqrt(min(a, b)) * select(-1.0, 1.0, x >= y);
    }
    return (d - 0.035) / 0.64;
}

fn dc_star(q: vec2<f32>) -> f32 {
    let k = vec2<f32>(0.809017, -0.58778525);
    var p = vec2<f32>(abs(q.x), -q.y);
    p = p - 2.0 * max(dot(k, p), 0.0) * k;
    let k2 = vec2<f32>(-k.x, k.y);
    p = p - 2.0 * max(dot(k2, p), 0.0) * k2;
    p.x = abs(p.x);
    let r = 0.86;
    p.y = p.y - r;
    let b = vec2<f32>(0.53 * 0.58778525, 0.53 * 0.809017 - 1.0);
    let h = clamp(dot(p, b) / dot(b, b), 0.0, r);
    return length(p - b * h) * select(-1.0, 1.0, p.y * b.x - p.x * b.y >= 0.0) - 0.13;
}

fn dc_petal(q: vec2<f32>) -> f32 {
    let side = dc_ellipse_r(vec2<f32>(abs(q.x), q.y), vec2<f32>(0.235, -0.04), vec2<f32>(0.40, 0.92), 0.968, 0.25);
    return min(side, dc_ellipse(q - vec2<f32>(0.0, 0.07), vec2<f32>(0.42, 0.85)));
}

fn dc_paw(q: vec2<f32>) -> f32 {
    let p = vec2<f32>(abs(q.x), q.y);
    var pad = dc_ellipse(p - vec2<f32>(0.0, 0.34), vec2<f32>(0.40, 0.36));
    pad = dc_smin(pad, length(p - vec2<f32>(0.27, 0.56)) - 0.235, 0.18);
    let a = dc_ellipse_r(p, vec2<f32>(0.70, -0.04), vec2<f32>(0.19, 0.265), 0.906, 0.423);
    let b = dc_ellipse_r(p, vec2<f32>(0.275, -0.50), vec2<f32>(0.205, 0.30), 0.985, 0.174);
    return min(min(pad, a), b);
}

fn dc_cat(q: vec2<f32>) -> f32 {
    let p = vec2<f32>(abs(q.x), q.y);
    let head = dc_ellipse(p - vec2<f32>(0.0, 0.17), vec2<f32>(0.92, 0.72));
    let ear = dc_triangle(p, vec2<f32>(0.80, 0.02), vec2<f32>(0.70, -0.80), vec2<f32>(0.20, -0.40)) - 0.09;
    return dc_smin(head, ear, 0.10);
}

fn dc_note(p: vec2<f32>) -> f32 {
    let head = dc_ellipse_r(p, vec2<f32>(-0.30, 0.62), vec2<f32>(0.36, 0.26), 0.927, -0.375);
    let stem = dc_seg(p, vec2<f32>(0.02, 0.52), vec2<f32>(0.02, -0.82)) - 0.055;
    let f1 = dc_cone(p, vec2<f32>(0.03, -0.80), vec2<f32>(0.24, -0.46), 0.07, 0.11);
    let f2 = dc_cone(p, vec2<f32>(0.24, -0.46), vec2<f32>(0.46, -0.18), 0.11, 0.075);
    let f3 = dc_cone(p, vec2<f32>(0.46, -0.18), vec2<f32>(0.40, 0.14), 0.075, 0.03);
    return min(min(head, stem), dc_smin(dc_smin(f1, f2, 0.08), f3, 0.06));
}

fn dc_notes(p: vec2<f32>) -> f32 {
    let a = dc_ellipse_r(p, vec2<f32>(-0.62, 0.62), vec2<f32>(0.30, 0.225), 0.927, -0.375);
    let b = dc_ellipse_r(p, vec2<f32>(0.44, 0.46), vec2<f32>(0.30, 0.225), 0.927, -0.375);
    let s1 = dc_seg(p, vec2<f32>(-0.36, 0.54), vec2<f32>(-0.36, -0.56)) - 0.05;
    let s2 = dc_seg(p, vec2<f32>(0.70, 0.38), vec2<f32>(0.70, -0.74)) - 0.05;
    let beam = dc_seg(p, vec2<f32>(-0.36, -0.54), vec2<f32>(0.70, -0.72)) - 0.115;
    return min(min(min(a, b), min(s1, s2)), beam);
}

fn dc_snow(q: vec2<f32>, t: f32, g: f32) -> f32 {
    let third = 1.0471975511965976;
    let r = length(q);
    // 中心ちょうどでは向きが決まらない
    let a = atan2(q.y, select(q.x, 1.0e-7, abs(q.x) + abs(q.y) < 1.0e-7));
    let w = a - floor(a / third + 0.5) * third;
    let p = vec2<f32>(r * cos(w), abs(r * sin(w)));
    let arm = dc_seg(p, vec2<f32>(0.0), vec2<f32>(0.95, 0.0)) - 0.034 * g;
    let l1 = 0.20 + 0.12 * t;
    let l2 = 0.30 - 0.10 * t;
    let b1 = dc_seg(p, vec2<f32>(0.34, 0.0), vec2<f32>(0.34 + l1 * 0.5, l1 * 0.866)) - 0.028 * g;
    let b2 = dc_seg(p, vec2<f32>(0.58, 0.0), vec2<f32>(0.58 + l2 * 0.5, l2 * 0.866)) - 0.026 * g;
    let b3 = dc_seg(p, vec2<f32>(0.78, 0.0), vec2<f32>(0.85, 0.12)) - 0.022 * g;
    let hx = abs(max(p.x * 0.866 + p.y * 0.5, p.x * 0.5 + p.y * 0.866 - 0.02) - 0.17) - 0.022 * g;
    return min(min(min(arm, b1), min(b2, b3)), hx);
}

fn dc_cloud(p: vec2<f32>) -> f32 {
    let base = length(vec2<f32>(max(abs(p.x) - 0.62, 0.0), p.y - 0.38)) - 0.36;
    let a = length(p - vec2<f32>(-0.52, 0.10)) - 0.42;
    let b = length(p - vec2<f32>(0.05, -0.16)) - 0.60;
    let c = length(p - vec2<f32>(0.66, 0.12)) - 0.38;
    return dc_smin(dc_smin(dc_smin(a, b, 0.12), c, 0.12), base, 0.12);
}

fn dc_sdf(p: vec2<f32>, k: vec4<f32>) -> f32 {
    switch (KIND) {
        case 2u: { return dc_star(p); }
        case 3u: { return dc_heart(p); }
        case 4u: { return dc_petal(p); }
        case 5u: { return dc_paw(p); }
        case 6u: { return dc_note(p); }
        case 7u: { return dc_notes(p); }
        case 8u: { return dc_snow(p, k.x, select(1.0, k.y, k.y > 0.0)); }
        case 12u: { return dc_cat(p); }
        case 14u: {
            let q = vec2<f32>(abs(p.x) - (1.0 - k.y), (abs(p.y) - 1.0) * k.x + k.y);
            return length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - k.y;
        }
        case 15u: { return dc_cloud(p); }
        case 21u: { return fr_lemon(p); }
        case 23u: { return fr_apple(p); }
        case 27u: { return fr_peach(p); }
        default: { return length(p) - 1.0; }
    }
}

fn dc_cover(d: f32, soft: f32) -> f32 {
    return dc_smooth(0.5, -0.5, d / max(soft, 1.0e-4));
}

fn dc_film(t: f32) -> vec3<f32> {
    return 0.5 + 0.5 * cos(DC_TAU * (vec3<f32>(t) + vec3<f32>(0.0, 0.67, 0.33)));
}

fn dc_arm(a: f32, b: f32) -> f32 {
    let k = max(1.0 - a, 0.0);
    return k * k * exp(-b * 26.0 / max(1.05 - a, 0.05));
}

fn dc_burst(p: vec2<f32>, r: f32, c0: vec3<f32>, c1: vec3<f32>, k: vec4<f32>) -> vec4<f32> {
    let t = k.x;
    let seed = u32(k.y);
    let n = max(k.z, 6.0);
    let thin = select(1.0, k.w, k.w > 0.0);
    var light = 0.0;
    var white = 0.0;
    var inner = 0.0;
    let e3 = 1.0 - t;
    let e = 1.0 - e3 * e3 * e3;
    let vy = p.y - 0.10 * t * t;
    let base = atan2(vy, select(p.x, 1.0e-7, abs(p.x) + abs(vy) < 1.0e-7)) / DC_TAU + 0.5;
    for (var ring = 0u; ring < 2u; ring = ring + 1u) {
        let turn = f32(ring) * 0.03;
        let cnt = select(n, floor(n * 0.6), ring == 1u);
        let far = select(0.93, 0.55, ring == 1u);
        let i0 = floor((base + turn) * cnt);
        for (var o = -1; o <= 1; o = o + 1) {
            var i = i0 + f32(o);
            i = i - cell_of(i, cnt) * cnt;
            let id = u32(i) + ring * 100u;
            let ang = ((i + 0.5 + 0.55 * (dc_rnd(seed + 7u, id) - 0.5)) / cnt - 0.5 - turn) * DC_TAU;
            let dir = vec2<f32>(cos(ang), sin(ang));
            let along = p.x * dir.x + vy * dir.y;
            let side = abs(-p.x * dir.y + vy * dir.x);
            let head = far * (0.80 + 0.20 * dc_rnd(seed + 13u, id)) * e;
            let tail = head * mix(0.15, 0.72, dc_smooth(0.0, 0.75, t));
            if (along < tail - 0.03 || along > head + 0.10) {
                continue;
            }
            let q = clamp((along - tail) / max(head - tail, 1.0e-3), 0.0, 1.0);
            let w = mix(0.005, 0.0165, q) * thin;
            let tw = 0.65 + 0.35 * sin(t * 60.0 + dc_rnd(seed + 17u, id) * DC_TAU);
            let l = exp(-(side / w) * (side / w)) * q * q * mix(1.0, tw, dc_smooth(0.45, 0.8, t)) * dc_smooth(0.028 * thin, 0.0, along - head);
            let hd = length(vec2<f32>(along - head, side)) / (0.026 * thin);
            let h = exp(-hd * hd);
            light = light + l * 0.9 + h * 1.2;
            white = white + h + l * q * 0.35;
            if (ring == 1u) {
                inner = max(inner, l + h);
            }
        }
    }
    let on = dc_smooth(0.0, 0.10, t);
    let flash = exp(-r * r * mix(26.0, 80.0, dc_smooth(0.0, 0.3, t))) * max(1.0 - t * 4.0, 0.0) * on;
    let hk = max(1.0 - r, 0.0);
    let halo = hk * hk * 0.30 * max(1.0 - t, 0.0) * on;
    let a = min(light + flash + halo, 1.0) * (1.0 - dc_smooth(0.72, 1.0, t));
    var c = mix(c0, c1, min(inner, 1.0));
    c = mix(c, vec3<f32>(1.0), min(white * 0.7 + flash, 1.0));
    return vec4<f32>(c * a, a);
}

fn dc_put(o: vec4<f32>, c: vec3<f32>, a: f32) -> vec4<f32> {
    return vec4<f32>(c * a, a) + o * (1.0 - a);
}

fn dc_face(p: vec2<f32>, soft: f32, ink: vec3<f32>, pink: vec3<f32>, k: vec4<f32>) -> vec4<f32> {
    let q = vec2<f32>(abs(p.x), p.y);
    var o = vec4<f32>(0.0);
    let ear = dc_triangle(q, vec2<f32>(0.72, -0.14), vec2<f32>(0.665, -0.62), vec2<f32>(0.36, -0.39)) - 0.05;
    o = dc_put(o, pink, dc_cover(ear, soft) * 0.92);
    let cheek = length(vec2<f32>((q.x - 0.60) / 1.25, q.y - 0.36));
    o = dc_put(o, pink, dc_smooth(0.17, 0.03, cheek) * 0.75);
    let blink = clamp(k.x, 0.0, 1.0);
    let open = dc_cover(dc_ellipse(q - vec2<f32>(0.37, 0.13), vec2<f32>(0.095, 0.125 * max(1.0 - blink, 0.08))), soft) * dc_smooth(0.95, 0.6, blink);
    o = dc_put(o, ink, open);
    // 左右の目の光。近いほうまでの距離で求める（左右を select で選ぶ式は、Intel のドライバーがパイプラインを作れない）
    let shine = min(distance(p, vec2<f32>(0.34, 0.085)), distance(p, vec2<f32>(-0.40, 0.085)));
    o = dc_put(o, vec3<f32>(1.0), dc_cover(shine - 0.034, soft) * dc_smooth(0.5, 0.2, blink) * open);
    let arc = abs(length(q - vec2<f32>(0.37, 0.20)) - 0.125) - 0.026;
    o = dc_put(o, ink, dc_cover(max(arc, q.y - 0.20 + 0.02), soft) * dc_smooth(0.6, 0.95, blink));
    o = dc_put(o, pink, dc_cover(dc_ellipse(q - vec2<f32>(0.0, 0.285), vec2<f32>(0.055, 0.038)), soft));
    let m = max(abs(length(q - vec2<f32>(0.083, 0.335)) - 0.083) - 0.021, 0.335 - q.y);
    o = dc_put(o, ink, dc_cover(m, soft));
    let w = min(dc_seg(q, vec2<f32>(0.80, 0.27), vec2<f32>(1.22, 0.20)), dc_seg(q, vec2<f32>(0.79, 0.38), vec2<f32>(1.24, 0.41))) - 0.018;
    return dc_put(o, ink, dc_cover(w, soft) * 0.95);
}

// ---- 画面とその外側（wide.rs の同じ名前のもの）

// 縁から先を、縁の `k` 画素より近くに縮める（`n` は画面の大きさ）
fn wd_near1(v: vec2<f32>, n: vec2<f32>, k: f32) -> vec2<f32> {
    let c = clamp(v, vec2<f32>(0.0), n);
    let z = v - c;
    return c + z * (vec2<f32>(k) / (vec2<f32>(k) + abs(z)));
}
// 絵の画素 → 画面の中の位置
fn wd_near(px: vec2<f32>) -> vec2<f32> {
    let q = px - u.v.xy;
    if (u.x.x <= 0.0) {
        return q;
    }
    return wd_near1(q, u.v.zw, u.x.x);
}

fn dc_local(px: vec2<f32>) -> vec2<f32> {
    let d = px - u.a.xy;
    return vec2<f32>(u.b.x * d.x + u.b.y * d.y, u.b.z * d.x + u.b.w * d.y);
}

@fragment
fn fs_decor(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let p = dc_local(pos.xy + u.o.xy);
    let r = length(p);
    let soft = u.a.w;
    let c0 = u.c.xyz;
    let c1 = u.d.xyz;
    let k = u.e;
    let white = vec3<f32>(1.0);
    var c = c0;
    var a = 0.0;
    switch (KIND) {
        case 0u: {
            let g = max(1.0 - r * r, 0.0);
            a = g * g * g;
            c = mix(c1, c0, a);
        }
        case 1u: {
            let q = abs(p);
            let body = max(1.0 - (sqrt(q.x) + sqrt(q.y)) * 1.12, 0.0);
            let core = exp(-r * r * 60.0);
            let hk = max(1.0 - r * 1.6, 0.0);
            let l = (dc_arm(q.x, q.y) + dc_arm(q.y, q.x)) * 0.9 + body * 1.6 + core;
            a = min(l + hk * hk * hk * 0.45, 1.0);
            c = mix(c0, white, min(l * 0.9, 1.0));
        }
        case 10u: {
            let d = abs(r - 0.92) / max(k.x, 0.004);
            a = exp(-d * d) * dc_smooth(1.1, 1.0, r);
            c = mix(c1, c0, a);
        }
        case 11u: {
            let t = clamp(0.5 - p.x * 0.5, 0.0, 1.0);
            let w = max(mix(0.95, 0.04, pow(t, 0.55)) * sqrt(dc_smooth(-0.004, 0.07, t)), 0.012);
            let g = max(1.0 - abs(p.y / w), 0.0);
            a = min(g * g * pow(1.0 - t, 1.6) * dc_smooth(1.0, 0.985, p.x) * 1.15, 1.0);
            c = mix(c0, c1, pow(t, 0.6));
            let g3 = g * g * g;
            c = mix(c, white, min(g3 * g3 * (1.0 - t) * (1.0 - t), 1.0));
        }
        case 9u: {
            let e = dc_cover(r - 1.0, soft);
            let r1 = min(r, 1.0);
            let rim = r1 * r1 * r1 * r1 * r1;
            let swirl = 0.16 * sin(p.x * 3.1 + k.x * 5.0) + 0.14 * sin(p.y * 2.7 - k.x * 4.0 + p.x);
            c = mix(dc_film(r * 0.95 + swirl + k.x), c0, 0.42);
            a = (0.07 + 0.62 * rim) * e;
            let ln = dc_smooth(0.07, 0.0, abs(r - 0.965));
            c = mix(c, white, ln * 0.55);
            a = max(a, ln * 0.72 * e);
            let h1 = dc_smooth(0.13, 0.0, max(dc_ellipse_r(p, vec2<f32>(-0.46, -0.50), vec2<f32>(0.30, 0.15), 0.731, -0.682), 0.0)) * 0.9;
            let h2 = dc_smooth(0.16, 0.0, abs(r - 0.80) * 1.6 + max(0.55 - (p.x * 0.62 + p.y * 0.785), 0.0) * 1.6) * 0.55;
            let h = max(h1, h2) * e;
            c = mix(c, white, h);
            a = a + (1.0 - a) * h;
        }
        case 16u: {
            let w = max(k.x, 0.01);
            let asp = length(u.b.xy) / max(length(u.b.zw), 1.0e-6);
            let d = dc_seg(vec2<f32>(p.x, p.y * asp), vec2<f32>(0.0, -asp * 0.84), vec2<f32>(0.0, asp * 0.84)) - w;
            let halo = exp(-max(d, 0.0) / (w * 2.4)) * dc_smooth(1.18, 0.55, abs(p.x)) * dc_smooth(1.18, 0.72, abs(p.y));
            let body = dc_cover(d, max(soft, w * 0.4));
            c = mix(c0, c1, dc_cover(d + w * 0.55, w * 0.8));
            a = min(halo * 0.42 + body, 1.0) * dc_smooth(0.98, 0.30, p.y);
        }
        case 17u: { return dc_tone(dc_burst(p, r, c0, c1, k) * u.a.z); }
        case 13u: { return dc_tone(dc_face(p, soft, c0, c1, k) * u.a.z); }
        case 19u: { return dc_tone(dc_cat_walk(p, soft, c0, k) * u.a.z); }
        case 15u: {
            a = dc_cover(dc_cloud(p), max(soft, 0.03));
            c = mix(c0, c1, dc_smooth(-0.3, 0.75, p.y + 0.16 * sin(p.x * 5.0)));
        }
        case 8u: {
            let d = dc_sdf(p, k);
            let halo = exp(-max(d, 0.0) * 13.0) * dc_smooth(1.18, 0.8, r) * 0.42;
            let body = dc_cover(d, soft);
            c = mix(c1, c0, max(body, 1.0 - r));
            a = body + (1.0 - body) * halo;
        }
        default: {
            let d = dc_sdf(p, k);
            let body = dc_cover(d, soft);
            c = mix(c0, c1, dc_smooth(-0.9, 0.95, p.y));
            let g = k.z;
            if (g > 0.0) {
                var hl: f32;
                switch (KIND) {
                    case 3u: { hl = dc_ellipse_r(p, vec2<f32>(-0.44, -0.46), vec2<f32>(0.27, 0.15), 0.80, -0.60); }
                    case 2u: { hl = dc_ellipse_r(p, vec2<f32>(-0.17, -0.36), vec2<f32>(0.13, 0.24), 0.92, 0.39); }
                    default: { hl = dc_ellipse_r(p, vec2<f32>(-0.3, -0.3), vec2<f32>(0.2, 0.12), 0.8, -0.6); }
                }
                c = mix(c, white, dc_smooth(0.05 + soft, -0.05, hl) * g);
                c = mix(c, white, dc_smooth(-0.22, 0.0, d) * 0.28 * g);
            }
            switch (KIND) {
                case 4u: {
                    let vein = dc_smooth(0.10, 0.0, abs(abs(p.x) - 0.16 * (1.0 - p.y))) * 0.10 + dc_smooth(0.06, 0.0, abs(p.x)) * 0.12;
                    c = mix(c, c1, vein * dc_smooth(-0.7, 0.4, p.y));
                }
                default: {}
            }
            a = body;
            let plain = KIND == 14u;
            let ow = select(k.x, 0.0, plain);
            if (ow > 0.0) {
                let o = dc_cover(d - ow, soft);
                if (k.w > 0.0) {
                    let one = 1.2 * max(length(u.b.xy), length(u.b.zw));
                    a = o * (1.0 - dc_cover(d + one, one));
                } else {
                    c = mix(white, c, select(1.0, body, o > 0.0));
                    a = o;
                }
            }
            let gw = select(k.y, 0.0, plain);
            if (gw > 0.0) {
                let h = exp(-max(d - ow, 0.0) / gw) * dc_smooth(1.36, 0.80, r) * 0.62 * select(1.0, 1.0 - body, k.w > 0.0);
                let col = mix(c0, white, 0.25);
                c = mix(col, c, select(0.0, a / max(a + (1.0 - a) * h, 1.0e-4), a > 0.0));
                a = a + (1.0 - a) * h;
            }
        }
    }
    a = a * u.a.z;
    return dc_tone(vec4<f32>(c * a, a));
}

// 窓: (次の映像の見える割合, 絵をずらす量 x, y)。割合を掛けて返し、over で重ねる（festive.rs の `window_px`）
@fragment
fn fs_window(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let px = pos.xy + u.o.xy;
    let p = dc_local(px);
    let c = dc_cover(dc_sdf(p, u.e) - u.c.x, u.a.w) * u.a.z;
    if (c <= 0.0) {
        discard;
    }
    let r2 = min(dot(p, p), 1.4);
    let d = (px - u.a.xy) * u.c.y * (r2 * r2 - 0.35);
    return vec4<f32>(c, c * d.x, c * d.y, c);
}

// ---------------------------------------------------------------------------------------------
// 画面全体の式: x = 次の映像の見える割合、光 = 上に重ねる色

struct Field {
    m: f32,
    light: vec4<f32>,
};

// 星が道のり a を通る時刻（festive.rs の `star_pass`。VR の画面の外側の、道の両端の先も）
fn dc_star_pass(a: f32) -> f32 {
    let t = 0.03 - a;
    if (t > 0.0) {
        let v = u.c.y * pow(0.03, 1.0 / 1.2);
        let k = u.c.y / 1.2 * pow(0.03, 1.0 / 1.2 - 1.0);
        let c = min(t, 0.07);
        return max(v - k * c + k * c * c / 0.14, 0.0) + 0.4 * (t - c) * (t - c);
    }
    return u.c.y * pow(a, 1.0 / 1.2);
}
fn dc_star_tail(px: vec2<f32>) -> Field {
    var o: Field;
    let l = u.b.x;
    let sag = u.b.y;
    let far = u.b.z;
    let p = u.b.w;
    let one = u.c.x;
    let d0 = px - u.a.xy;
    let a0 = dot(d0, u.a.zw) / l;
    let ac = clamp(a0, 0.0, 1.0);
    var b = (-d0.x * u.a.w + d0.y * u.a.z) + sag * 4.0 * ac * (1.0 - ac);
    var tau = p - u.c.y * pow(ac, 1.0 / 1.2);
    if (u.c.w > 0.0) {
        // 道の両端の先（VR の画面の外側）
        let past = max(max(-a0, a0 - 1.0), 0.0);
        b = b - sag * 4.0 * past * exp(-6.0 * past);
        tau = tau - (dc_star_pass(a0) - u.c.y * pow(ac, 1.0 / 1.2));
    }
    if (tau <= 0.0) {
        return o;
    }
    let open = far * pow(min(tau / u.c.z, 1.0), 2.4);
    let d = abs(b) - open;
    o.m = dc_smooth(3.0 * one + open * 0.012, -3.0 * one - open * 0.012, d);
    let k = 1.0 - dc_smooth(0.10, 0.75, open / far);
    let rim = exp(-abs(d) / (9.0 * one + open * 0.10)) * 0.62 * k;
    let core = exp(-abs(d) / (2.4 * one)) * 0.95 * k;
    let tw = b / (16.0 * one + 240.0 * one * tau);
    let trail = exp(-tw * tw) * exp(-tau * 10.0);
    let tint = mix(dc_film(ac * 1.1 + select(-0.12, 0.12, b >= 0.0) + p * 0.4), vec3<f32>(1.0), 0.55);
    let g = min(rim + core + trail, 1.0);
    o.light = vec4<f32>(mix(tint, vec3<f32>(1.0), min(core + trail * 0.6, 1.0)) * g, g);
    return o;
}

fn dc_wind(px: vec2<f32>) -> Field {
    var o: Field;
    let front = u.a.z;
    let p = u.a.w;
    let a = dot(px, u.a.xy);
    let b = (px.y * u.a.x - px.x * u.a.y) / length(u.a.xy) * u.b.y;
    let wave = 0.020 * sin(b * 7.0 + p * 6.0) + 0.012 * sin(b * 17.0 - p * 11.0);
    let d = a - front + wave;
    o.m = dc_smooth(0.03, -0.13, d);
    let w = d / u.b.z;
    let g = exp(-w * w) * 0.40 * dc_smooth(0.0, 0.08, p) * (1.0 - dc_smooth(0.90, 1.0, p));
    o.light = vec4<f32>(g, g * 0.86, g * 0.93, g);
    return o;
}

fn dc_ribbon(px: vec2<f32>) -> Field {
    var o: Field;
    let p = u.b.x;
    let len = length(u.a.xy);
    let a = dot(px, u.a.xy) + u.a.z;
    let b = (-px.x * u.a.y + px.y * u.a.x) / len * u.a.w;
    var c0 = array<vec3<f32>, 5>(vec3<f32>(1.0, 0.80, 0.55), vec3<f32>(0.80, 0.90, 1.0), vec3<f32>(1.0, 0.70, 0.82), vec3<f32>(1.0, 0.97, 0.90), vec3<f32>(0.84, 0.76, 1.0));
    var c1 = array<vec3<f32>, 5>(vec3<f32>(0.95, 0.55, 0.40), vec3<f32>(0.48, 0.66, 0.95), vec3<f32>(0.93, 0.36, 0.58), vec3<f32>(0.93, 0.82, 0.70), vec3<f32>(0.58, 0.47, 0.90));
    var at = array<f32, 5>(u.c.x, u.c.y, u.c.z, u.c.w, u.d.x);
    var wide = array<f32, 5>(u.d.y, u.d.z, u.d.w, u.e.x, u.e.y);
    var order = array<i32, 5>(0, 4, 1, 3, 2);
    var c = vec4<f32>(0.0);
    for (var n = 0; n < 5; n = n + 1) {
        let i = order[n];
        let f = f32(i);
        let wave = 0.030 * sin(b * 4.2 + f * 1.9 + p * 5.0) + 0.012 * sin(b * 9.5 - f + p * 8.0);
        let twist = cos(b * 2.3 + f * 2.1 + p * 4.0);
        let hw = wide[i] * 0.5 * select(max(0.25 + 0.75 * abs(twist), 0.12), 0.90 + 0.10 * twist, i == 2);
        let d = a - at[i] - wave;
        if (i == 2) {
            o.m = select(0.0, 1.0, d < 0.0);
        }
        let sh = dc_smooth(hw + 0.045, hw - 0.01, abs(d + 0.010)) * 0.30;
        c = vec4<f32>(c.rgb * (1.0 - sh), c.a + sh * (1.0 - c.a));
        let e = u.b.y * 1.2 * len;
        let cov = dc_smooth(hw + e, hw - e, abs(d));
        if (cov <= 0.0) {
            continue;
        }
        let r = d / hw;
        let fold = sin(r * 2.6 + 1.3 * sin(b * 5.0 + f * 1.3 + p * 3.0));
        var k = mix(c1[i], c0[i], 0.55 + 0.45 * fold);
        if (i != 2) {
            k = mix(k, c1[i], 0.45 * dc_smooth(0.06, -0.06, twist));
        }
        k = mix(k, vec3<f32>(1.0), pow(0.5 + 0.5 * fold, 9.0) * 0.60);
        let hem = dc_smooth(0.90, 0.93, abs(r)) * dc_smooth(1.0, 0.97, abs(r));
        k = mix(k, vec3<f32>(1.0, 0.97, 0.84), hem * 0.7);
        c = vec4<f32>(k * cov + c.rgb * (1.0 - cov), cov + c.a * (1.0 - cov));
    }
    o.light = c;
    return o;
}

fn dc_rainbow(p0: vec2<f32>) -> Field {
    var o: Field;
    // 輪の中心（雲の中）より下は、まっすぐな足
    let px = vec2<f32>(p0.x, min(p0.y, u.a.y));
    let r = distance(px, u.a.xy);
    let r0 = u.a.z;
    let band = u.a.w;
    let one = u.b.x;
    let t = (r - r0) / band;
    o.m = dc_smooth(1.5 * one, -1.5 * one, r - r0 - band * 0.02);
    if (t < -0.6 || t > 1.7) {
        return o;
    }
    var cols = array<vec3<f32>, 7>(vec3<f32>(0.80, 0.66, 1.0), vec3<f32>(0.60, 0.72, 1.0), vec3<f32>(0.55, 0.88, 1.0), vec3<f32>(0.62, 0.95, 0.72), vec3<f32>(1.0, 0.95, 0.58), vec3<f32>(1.0, 0.78, 0.52), vec3<f32>(1.0, 0.58, 0.66));
    let f = clamp(t * 7.0, 0.0, 6.999);
    let i = i32(f);
    var c = mix(cols[i], cols[min(i + 1, 6)], dc_smooth(0.80, 1.0, f - f32(i)) * 0.5);
    let edge = 2.0 * one / band;
    let body = dc_smooth(0.0 - edge, edge, t) * dc_smooth(1.0 + edge, 1.0 - edge, t);
    let gl = pow(0.5 + 0.5 * cos(atan2(px.x - u.a.x, u.a.y - px.y) * 5.0 - u.b.y * 7.0), 10.0) * 0.35;
    c = mix(c, vec3<f32>(1.0), gl + 0.10);
    var halo = 1.0;
    if (t > 1.0) {
        halo = exp(-(t - 1.0) * 5.0);
    } else if (t < 0.0) {
        halo = exp(t * 6.0);
    }
    let a = (body * 0.94 + (1.0 - body) * halo * 0.36) * u.b.z;
    c = mix(select(vec3<f32>(0.93, 0.90, 1.0), vec3<f32>(1.0, 0.86, 0.90), t > 1.0), c, body);
    o.light = vec4<f32>(c * a, a);
    return o;
}

fn dc_live(px: vec2<f32>) -> Field {
    var o: Field;
    let x = px.x / u.a.z;
    let ph = u.a.y;
    let f = (u.a.x + 0.055 * sin(x * 5.2 + ph) + 0.025 * sin(x * 11.0 - ph * 1.6)) * u.a.w;
    let d = (px.y - f) / u.a.w;
    o.m = dc_smooth(-0.015, 0.055, d);
    let g = exp(-(d - 0.03) * (d - 0.03) / 0.0165) * 0.62 * u.b.y;
    o.light = vec4<f32>(mix(dc_film(x * 1.3 + ph * 0.10), vec3<f32>(1.0), 0.35) * g, g);
    return o;
}

fn dc_flash(px: vec2<f32>) -> Field {
    var o: Field;
    let d = px - u.a.yz;
    let g = u.a.x * max(1.0 - 0.7 * dot(d, d) / (u.a.w * u.a.w), 0.0);
    o.light = vec4<f32>(g, g * 0.97, g * 0.93, g);
    return o;
}

// `at` は絵の全体の画素。式には、画面の中の位置（画面の外側は `u.x.x` で縮めたもの）を渡す
fn dc_field(at: vec2<f32>) -> Field {
    let px = wd_near(at);
    switch (KIND) {
        case 1u: { return dc_star_tail(px); }
        case 2u: {
            var o = dc_wind(px);
            if (u.x.z > 0.0) {
                // VR: 真上と真下の近くでは、風の光を消す（wide.rs の `Area::fade`）
                o.light = o.light * (1.0 - dc_smooth(68.0, 80.0, abs(at.y / u.o.w - 0.5) * 180.0));
            }
            return o;
        }
        case 3u: { return dc_ribbon(px); }
        case 4u: { return dc_rainbow(px); }
        case 5u: { return dc_live(vec2<f32>(at.x - u.v.x, px.y)); }
        case 7u: { return dc_magic(px); }
        case 8u: { return dc_mirror(px); }
        case 9u: { return fr_iris(px); }
        case 10u: { return fr_lanes(px); }
        case 11u: { return fr_bites(px); }
        case 12u: { return fr_scales(px); }
        case 13u: { return fr_river(px); }
        default: { return dc_flash(px); }
    }
}

// 360 度の絵の端（真後ろ）の近くか: x = 反対側の値を混ぜる割合（0 なら混ぜない）、y = 反対側の位置（wide.rs の `Area::seam`）
fn wd_seam(x: f32) -> vec2<f32> {
    if (u.x.y <= 0.0) {
        return vec2<f32>(0.0, x);
    }
    let d = min(x, u.o.z - x) / u.x.y;
    if (d >= 1.0) {
        return vec2<f32>(0.0, x);
    }
    if (x < u.o.z * 0.5) {
        return vec2<f32>(0.5 * (1.0 - max(d, 0.0)), x + u.o.z);
    }
    return vec2<f32>(0.5 * (1.0 - max(d, 0.0)), x - u.o.z);
}

// 画面全体の式の 1 画素（festive.rs の `field_px`）
fn dc_area(px: vec2<f32>) -> Field {
    let s = wd_seam(px.x);
    var o: Field;
    o.m = 0.0;
    o.light = vec4<f32>(0.0);
    var n = 1;
    if (s.x > 0.0) {
        n = 2;
    }
    var at = px;
    var k = 1.0 - s.x;
    for (var i = 0; i < n; i = i + 1) {
        let f = dc_field(at);
        o.m = o.m + f.m * k;
        o.light = o.light + f.light * k;
        at.x = s.y;
        k = s.x;
    }
    return o;
}

@fragment
fn fs_field_mask(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let m = dc_area(pos.xy + u.o.xy).m;
    return vec4<f32>(m, 0.0, 0.0, m);
}

@fragment
fn fs_field_light(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let l = dc_area(pos.xy + u.o.xy).light;
    if (l.a <= 0.0) {
        discard;
    }
    return dc_tone(l);
}

// 映像を窓で切り分ける（festive.rs の `reveal_px`）: t0 = 映像（プリマルチプライド）、t1 = 窓（割合, ずれ x, y）。
// m.x: 0 = 前の映像（窓の外）、1 = 次の映像（窓の中）、m.y = 1 なら次の映像が画面をすっかり覆っている。a.x = 明るさ
@fragment
fn fs_reveal(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let i = vec2<i32>(pos.xy);
    let w = select(textureLoad(t1, i, 0), vec4<f32>(1.0, 0.0, 0.0, 1.0), u.m.y == 1u);
    if (u.m.x == 0u) {
        let c = textureLoad(t0, i, 0) * (1.0 - w.r);
        return vec4<f32>(c.rgb * u.a.x, c.a);
    }
    if (w.r <= 0.0) {
        discard;
    }
    var c: vec4<f32>;
    if (w.g == 0.0 && w.b == 0.0) {
        c = textureLoad(t0, i, 0);
    } else {
        // 画素の中心が (i + 0.5) の双線形。画像の外は端の画素
        let size = vec2<i32>(u.o.zw);
        let org = vec2<i32>(u.o.xy);
        let s = clamp(pos.xy + u.o.xy + w.gb / w.r - vec2<f32>(0.5), vec2<f32>(0.0), u.o.zw - vec2<f32>(1.0));
        let f = floor(s);
        let t = s - f;
        let j = vec2<i32>(f);
        let e = size - vec2<i32>(1);
        let c00 = textureLoad(t0, min(j, e) - org, 0);
        let c10 = textureLoad(t0, min(j + vec2<i32>(1, 0), e) - org, 0);
        let c01 = textureLoad(t0, min(j + vec2<i32>(0, 1), e) - org, 0);
        let c11 = textureLoad(t0, min(j + vec2<i32>(1, 1), e) - org, 0);
        c = mix(mix(c00, c10, t.x), mix(c01, c11, t.x), t.y);
    }
    c = c * w.r;
    return vec4<f32>(c.rgb * u.a.x, c.a);
}

// ---------------------------------------------------------------------------------------------
// 映像そのものの形を変えるトランジション（stage.rs の `stage_px`・`part_px`・`mix_px` と同じ式）。t0 = 映像（プリマルチプライド）。
// a = (幅, 高さ, 単位の長さ u, 進み具合)、b〜e = 種類ごとの値（`Stage::p` の 4〜19）、f〜i = 塗る色（タイムラインの色）

fn sg_over(a: vec4<f32>, b: vec4<f32>) -> vec4<f32> {
    return a + b * (1.0 - a.a);
}
fn sg_lay(c: vec3<f32>, a: f32, o: vec4<f32>) -> vec4<f32> {
    return vec4<f32>(c * a, a) + o * (1.0 - a);
}
fn sg_ease(x: f32) -> f32 {
    return dc_smooth(0.0, 1.0, x);
}
fn sg_sat(c: vec3<f32>, k: f32, a: f32) -> vec3<f32> {
    let l = 0.3 * c.r + 0.59 * c.g + 0.11 * c.b;
    return clamp(vec3<f32>(l) + (c - vec3<f32>(l)) * k, vec3<f32>(0.0), vec3<f32>(a));
}

// 明るくした色を、白までに抑える（もとから白より明るい所はそのまま）
fn sg_cap(v: vec3<f32>, c: vec4<f32>) -> vec3<f32> {
    return min(v, max(c.rgb, u.i.rgb * c.a));
}

// 映像の、画面の中の位置 `p` の色
fn sg_pick(p: vec2<f32>) -> vec4<f32> {
    return shard_pick(p + u.v.xy);
}
// 開き具合を、画面の半分の幅の 6 割を超えたら速くして、絵の端まで届かせる（stage.rs の `opened`。VR の画面の外側）
fn sg_opened(o: f32, c: f32, end: f32, to: f32) -> f32 {
    let t = clamp((o - 0.6 * c) / (end - 0.6 * c), 0.0, 1.0);
    return o + (to - end) * t * t;
}

fn sg_page(at: vec2<f32>) -> vec4<f32> {
    let size = u.a.xy;
    let d = u.b.xy;
    let rad = u.b.w;
    var all = vec4<f32>(0.0);
    var p0 = at;
    // 360 度では、絵の左右の端を越えてめくれた紙（裏と、その影だけ）が、反対側にも出る
    var n = 1;
    if (u.x.y > 0.0) {
        n = 2;
    }
    for (var i = 0; i < n; i = i + 1) {
        // VR では、画面の右下の角で紙が 4 枚に分かれて、四方へめくれる: 角で折り返した位置で同じ形に
        let turned = vec2<bool>(u.d.w > 0.0 && p0.x > size.x, u.d.w > 0.0 && p0.y > size.y);
        let p = select(p0, 2.0 * size - p0, turned);
        let lo = select(u.e.xy, 2.0 * size - u.e.zw, turned);
        let t = dot(p - size, d) - u.b.z;
        let edge = clamp(rad - t + 0.5, 0.0, 1.0);
        let f = asin(clamp(t / rad, 0.0, 1.0));
        var qb = rad * (DC_TAU * 0.5 - f);
        var qf = rad * f;
        if (t < 0.0) {
            qb = DC_TAU * 0.5 * rad - t;
            qf = t;
        }
        let bk = p + d * (qb - t);
        let fr = p + d * (qf - t);
        let mb = min(bk - lo, size - bk);
        let mf = min(fr - lo, size - fr);
        // めくれて重なる紙の長さ（VR では、終わりに向けて巻き取られる）
        var cb = clamp(min(mb.x, mb.y) + 0.5, 0.0, 1.0) * edge;
        if (u.d.w > 0.0) {
            cb = cb * clamp(u.c.z + t + 0.5, 0.0, 1.0);
        }
        let cf = clamp(min(mf.x, mf.y) + 0.5, 0.0, 1.0) * edge;
        let k = max(t - rad, 0.0) / (90.0 * u.a.z);
        var far = length(max(max(lo - bk, bk - size), vec2<f32>(0.0)));
        if (u.d.w > 0.0) {
            far = max(far, -t - u.c.z);
        }
        var sh = 0.35 * (1.0 - dc_smooth(0.0, 60.0 * u.a.z, far));
        if (t < 0.0) {
            sh = u.c.y * (1.0 - dc_smooth(0.0, 80.0 * u.a.z, far));
        }
        var o = vec4<f32>(0.0, 0.0, 0.0, u.c.x * exp(-k * k * 1.4) * sg_pick(at).a);
        if (i == 1) {
            cb = cb * u.c.w;
            o.a = sh * sg_pick(at).a * u.c.w;
            if (t >= 0.0) {
                o.a = o.a * edge;
            }
        }
        if (i == 0 && cf > 0.0 && cb < 1.0) {
            let c = sg_pick(select(fr, 2.0 * size - fr, turned));
            let bend = f / (DC_TAU * 0.25);
            let q = (1.0 - 0.42 * bend * bend) * (1.0 - sh) * cf;
            o = sg_over(vec4<f32>(c.rgb * q, c.a * cf), o);
        }
        if (cb > 0.0) {
            let c = sg_pick(select(bk, 2.0 * size - bk, turned));
            var ang = DC_TAU * 0.25 - f;
            if (t < 0.0) {
                ang = DC_TAU * 0.25 + 0.12;
            }
            let q = min(0.84 + 0.2 * pow(max(cos(ang - 0.35), 0.0), 1.5), 1.0) * cb;
            o = sg_over(vec4<f32>((u.f.rgb * c.a * 0.87 + c.rgb * 0.13) * q, c.a * cb), o);
        }
        all = sg_over(o, all);
        if (at.x > size.x * 0.5) {
            p0.x = at.x - u.o.z;
        } else {
            p0.x = at.x + u.o.z;
        }
    }
    return all;
}

fn sg_curtain(p: vec2<f32>) -> vec4<f32> {
    let w = u.a.x;
    let un = u.a.z;
    let t = u.a.w;
    let gather = u.b.x;
    let n = u.b.y;
    let wide = u.d.w > 0.0;
    var yy = p.y / u.a.y;
    if (wide) {
        yy = max(wd_near1(p, u.a.xy, u.d.w).y, 0.0) / u.a.y;
    }
    let e = sg_ease(t * 1.3 - 0.06 - 0.24 * pow(yy, 1.4));
    let sway = 14.0 * un * sin(t * 16.0 - yy * 3.0) * gather * (1.0 - e) * yy;
    var half = w * 0.5 * (1.0 - e * 1.12) + sway * min(e, 0.3) * 3.0;
    let right = p.x >= w * 0.5;
    var m = p.x;
    if (right) {
        m = w - p.x;
    }
    // 幕の、画面の端から測った位置（0 が画面の端、1 が合わせ目）
    var a = clamp(m / max(half, 1.0), 0.0, 1.0);
    if (wide) {
        // VR では幕が絵の端まで続く: 画面の外の幕は、合わせ目が近づくまで動かない
        let c = w * 0.5;
        var far = c - u.e.x;
        if (right) {
            far = u.e.z - c;
        }
        let open = sg_opened(c - half, c, 1.12 * c, 1.12 * far);
        half = c - open;
        let l = clamp(1.6 * open, c, max(far, c));
        var q = c - m;
        if (q < l) {
            q = l * max(q - open, 0.0) / max(l - open, 1.0);
        }
        a = 1.0 - q / c;
    }
    let edge = clamp(half - m + 0.5, 0.0, 1.0);
    let d = (m - half) / (70.0 * un);
    let o = vec4<f32>(0.0, 0.0, 0.0, clamp(1.0 - u.b.z * (1.0 - 0.55 * exp(-d * d) * u.b.w), 0.0, 1.0) * sg_pick(p).a);
    if (edge <= 0.0) {
        return o;
    }
    let ph = a * n * DC_TAU + 0.6 * sin(yy * 2.2 + t * 5.0);
    let f = gather * (0.35 + 0.65 * e);
    var sx = (a + f * 0.42 / (n * DC_TAU) * sin(2.0 * ph)) * w * 0.5;
    if (right) {
        sx = w - sx;
    }
    let c = sg_pick(vec2<f32>(sx, p.y + 7.0 * un * f * cos(ph)));
    let v = 1.0 - abs(cos(ph * 0.5));
    let li = max(1.0 + f * (0.3 * cos(ph + 0.7) - 0.16 - 0.26 * v * v), 0.0);
    var rgb = sg_cap(c.rgb * li, c);
    let g0 = (half - m) / (16.0 * un);
    if (g0 < 1.0 && gather > 0.0) {
        let g = max(g0, 0.0);
        let k = 0.5 + 0.5 * sin(p.y / un * 0.55 + ph);
        let gold = mix(u.f.rgb, u.g.rgb, (0.35 + 0.65 * k) * sqrt(max(sin(g * DC_TAU * 0.5), 0.0)));
        rgb = mix(rgb, gold * c.a, gather * dc_smooth(0.0, 0.08, 1.0 - g));
    }
    return sg_over(vec4<f32>(rgb * edge, c.a * edge), o);
}

fn sg_open(y: f32) -> f32 {
    let g = max((u.b.x - y) / u.a.y, 0.0);
    let end = u.a.x * 0.5 + 90.0 * u.a.z;
    let o = mix(u.a.x * (0.2 * pow(g, 1.35) + 0.05 * g), end, u.b.y);
    if (u.d.w > 0.0) {
        let c = u.a.x * 0.5;
        return sg_opened(o, c, end, max(u.e.z - c, c - u.e.x) + 90.0 * u.a.z);
    }
    return o;
}
fn sg_box(x: f32, y: f32, hx: f32, hy: f32, r: f32) -> f32 {
    let q = vec2<f32>(abs(x) - hx + r, abs(y) - hy + r);
    return length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - r;
}
fn sg_metal(t: f32) -> vec3<f32> {
    return mix(u.g.rgb, u.h.rgb, clamp(t, 0.0, 1.0));
}
fn sg_rim(d: f32) -> f32 {
    return 0.3 * (1.0 - dc_smooth(1.6, 3.0, -d));
}

fn sg_zipper(p0: vec2<f32>) -> vec4<f32> {
    let w = u.a.x;
    let un = u.a.z;
    let wide = u.d.w > 0.0;
    // VR の画面の上の外側: 同じ所から、もう 1 つの引き手が上へ開いていく
    var p = p0;
    if (wide && p.y < -70.0 * un) {
        p.y = -140.0 * un - p.y;
    }
    let ys = u.b.x;
    let show = u.b.z;
    let open = sg_open(p.y);
    let slope = (sg_open(p.y + 2.0 * un) - sg_open(p.y - 2.0 * un)) / (4.0 * un);
    let k = sqrt(1.0 + slope * slope);
    let left = p.x < w * 0.5;
    let m = abs(p.x - w * 0.5);
    let n = (m - open) / k;
    let nu = n / un;
    let cloth = clamp(n + 0.5, 0.0, 1.0);
    let d = min(n, 0.0) / (46.0 * un);
    var solid = 1.0;
    if (show > 0.0) {
        solid = sg_pick(p0).a;
    }
    var o = vec4<f32>(0.0, 0.0, 0.0, 0.5 * exp(-d * d) * u.c.y * show * solid);
    if (cloth > 0.0) {
        // 寄せられる布の幅（VR では、開くにつれて画面の外の布まで）
        var l = w * 0.5;
        if (wide) {
            l = clamp(1.6 * open, l, max(max(u.e.z - l, l - u.e.x), l));
        }
        let a = clamp((l - m) / max(l - open, 1.0), 0.0, 1.0);
        var sh = open * pow(a, 0.7);
        if (!left) {
            sh = -sh;
        }
        let c = sg_pick(vec2<f32>(p.x + sh, p0.y));
        let li = (1.0 - 0.22 * exp(-max(nu - 26.0, 0.0) / 26.0) * show) * cloth;
        o = sg_over(vec4<f32>(c.rgb * li, c.a * cloth), o);
        if (show > 0.0 && nu < 26.0) {
            let weave = 0.9 + 0.1 * sin((p.x + p.y) / un * 1.4) * sin((p.x - p.y) / un * 1.4);
            var tape = u.f.rgb * weave;
            if (abs(nu - 20.0) < 1.3 && fract(p.y / un * 0.09) < 0.6) {
                tape = u.i.rgb;
            }
            o = sg_lay(tape, show * (1.0 - dc_smooth(24.5, 26.0, nu)) * cloth * solid, o);
        }
    }
    if (show <= 0.0) {
        return o;
    }
    if (nu >= -22.0 && nu < 16.0) {
        var shut = 0.0;
        if (p.y > ys) {
            shut = 1.0;
        }
        var t = p.y / un * mix(min(k, 1.6), 1.0, shut) / 19.0;
        if (!left) {
            t = t + 0.5;
        }
        let v = (fract(t) - 0.5) * 19.0;
        let dt = sg_box(nu - 1.0 + 4.0 * shut, v, 10.5, 4.6, 3.0) * un;
        let a = clamp(0.5 - dt, 0.0, 1.0) * show * solid;
        if (a > 0.0) {
            o = sg_lay(sg_metal(0.75 - v / 4.6 * 0.4 + 0.2 * cos(nu * 0.25)), a, o);
        }
    }
    let a = (p.x - w * 0.5) / un;
    let b = (p.y - ys) / un;
    if (abs(a) < 90.0 && b > -80.0 && b < 190.0 && ys < max(u.a.y, u.e.w) + 200.0 * un) {
        let body = sg_box(a, b - 4.0, 30.0 - 0.13 * b, 42.0, 12.0);
        let tx = a * u.b.w + (b - 16.0) * u.c.x;
        let ty = -a * u.c.x + (b - 16.0) * u.b.w;
        let tab = max(sg_box(tx, ty - 62.0, 15.0, 58.0, 9.0), -sg_box(tx, ty - 90.0, 7.0, 20.0, 5.0));
        let on = show * solid;
        o = sg_lay(vec3<f32>(0.0), 0.4 * (1.0 - dc_smooth(-4.0, 16.0, min(body, tab))) * on, o);
        o = sg_lay(sg_metal(0.72 - a * 0.011 - b * 0.003 - sg_rim(body)), clamp(0.5 - body * un, 0.0, 1.0) * on, o);
        o = sg_lay(sg_metal(0.62 + 0.3 * cos(tx / 15.0 + 0.5) - (ty - 60.0) * 0.003 - sg_rim(tab)), clamp(0.5 - tab * un, 0.0, 1.0) * on, o);
    }
    return o;
}

fn sg_smin(a: f32, b: f32, k: f32) -> f32 {
    let h = clamp(0.5 + 0.5 * (b - a) / k, 0.0, 1.0);
    return b + (a - b) * h - k * h * (1.0 - h);
}
fn sg_knob(x: f32, y: f32, s: f32) -> f32 {
    let d = length(vec2<f32>(x - 0.5, y - s * 0.085)) - 0.105;
    if (s > 0.0) {
        return sg_smin(y, d, 0.03);
    }
    return -sg_smin(-y, d, 0.03);
}
fn sg_side(k: u32, a: i32, b: i32) -> f32 {
    if (dc_rnd(k, u32(a * 64 + b)) < 0.5) {
        return 1.0;
    }
    return -1.0;
}
// 並んでいるピースの番号の範囲（左・上・右・下。stage.rs の `cells`。VR では画面の外側にも並ぶ）
fn sg_cells() -> vec4<i32> {
    if (u.d.w <= 0.0) {
        return vec4<i32>(vec2<i32>(0), vec2<i32>(u.b.xy));
    }
    let cell = u.a.xy / u.b.xy;
    return vec4<i32>(vec4<f32>(cell_of(u.e.x, cell.x), cell_of(u.e.y, cell.y), -cell_of(-u.e.z, cell.x), -cell_of(-u.e.w, cell.y)));
}
fn sg_leave(v: f32) -> f32 {
    if (v < 0.0) {
        return 0.12 * v / (0.12 - v);
    }
    if (v > 1.0) {
        return 1.0 + 0.05 * (v - 1.0) / (v - 0.95);
    }
    return v;
}
fn sg_jigsaw(i: i32, j: i32, x: f32, y: f32, n: vec4<i32>) -> f32 {
    var bottom = y - 1.0;
    if (j + 1 < n.w) {
        bottom = sg_knob(x, y - 1.0, sg_side(300u, i, j));
    }
    var top = -y;
    if (j > n.y) {
        top = -sg_knob(x, y, sg_side(300u, i, j - 1));
    }
    var right = x - 1.0;
    if (i + 1 < n.z) {
        right = sg_knob(y, x - 1.0, sg_side(301u, i, j));
    }
    var left = -x;
    if (i > n.x) {
        left = -sg_knob(y, x, sg_side(301u, i - 1, j));
    }
    return max(max(bottom, top), max(right, left));
}
fn sg_seam(d: f32, p: vec2<f32>) -> vec2<f32> {
    return vec2<f32>(1.0 - dc_smooth(0.4, 1.8, -d), (1.0 - dc_smooth(1.2, 5.0, -d)) * (0.5 + 0.5 * clamp(1.0 - p.x - p.y, -1.0, 1.0)));
}

fn sg_puzzle(p: vec2<f32>) -> vec4<f32> {
    let nf = u.b.xy;
    let n = sg_cells();
    let cell = u.a.xy / nf;
    let c0 = vec2<i32>(floor(p / cell));
    let c = sg_pick(p);
    var rgb = vec3<f32>(0.0);
    var sum = 0.0;
    for (var q = 0; q < 5; q = q + 1) {
        var g = c0;
        if (q == 1) {
            g.x = g.x + 1;
        } else if (q == 2) {
            g.x = g.x - 1;
        } else if (q == 3) {
            g.y = g.y + 1;
        } else if (q == 4) {
            g.y = g.y - 1;
        }
        if (g.x < n.x || g.y < n.y || g.x >= n.z || g.y >= n.w) {
            continue;
        }
        let gf = vec2<f32>(g);
        if (u.a.w >= 0.15 + 0.5 * (sg_leave(gf.x / nf.x) * 0.62 + sg_leave(gf.y / nf.y) * 0.38) + 0.13 * dc_rnd(310u, u32(g.x * 64 + g.y))) {
            continue;
        }
        let s = p / cell - gf;
        let d = sg_jigsaw(g.x, g.y, s.x, s.y, n) * min(cell.x, cell.y);
        // 隣との境は、両方が少し広く持つ（画面の端も欠けない）
        let k = clamp(0.7 - d, 0.0, 1.0);
        if (k > 0.0) {
            let e = sg_seam(d / u.a.z, s);
            let hi = 0.4 * e.y * u.b.z;
            rgb = rgb + (c.rgb * (1.0 - 0.6 * e.x * u.b.z) * (1.0 - hi) + u.f.rgb * c.a * hi) * k;
            sum = sum + k;
        }
    }
    let k = min(sum, 1.0);
    return vec4<f32>(rgb * (k / max(sum, 1.0e-4)), c.a * k);
}

@fragment
fn fs_stage(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let p = pos.xy + u.o.xy - u.v.xy;
    var o: vec4<f32>;
    switch (KIND) {
        case 0u: { o = sg_page(p); }
        case 1u: { o = sg_curtain(p); }
        case 2u: { o = sg_zipper(p); }
        default: { o = sg_puzzle(p); }
    }
    if (o.a <= 0.0) {
        discard;
    }
    return o;
}

// 外れたパズルのピース 1 つ: b = (列, 行, 影のぼけ, 浮き)、c = (中心 x, y（絵の全体の画素）, 余弦, 正弦)、d = (大きさ, ます x, y, `Stage::p[15]`)、
// m.x = 1 なら影
@fragment
fn fs_part(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let nf = u.b.xy;
    let cell = u.a.xy / nf;
    let d0 = pos.xy + u.o.xy - u.c.xy;
    let q = vec2<f32>(d0.x * u.c.z + d0.y * u.c.w, -d0.x * u.c.w + d0.y * u.c.z) / u.d.x;
    let s = q / cell + vec2<f32>(0.5);
    let d = sg_jigsaw(i32(u.d.y), i32(u.d.z), s.x, s.y, sg_cells()) * min(cell.x, cell.y) * u.d.x;
    let at = (u.d.yz + s) * cell;
    if (u.m.x == 1u) {
        let k = 1.0 - dc_smooth(-u.b.z, u.b.z, d);
        if (k <= 0.0) {
            discard;
        }
        return vec4<f32>(0.0, 0.0, 0.0, 0.34 * k * sg_pick(at).a);
    }
    let k = clamp(0.5 - d, 0.0, 1.0);
    if (k <= 0.0) {
        discard;
    }
    let c = sg_pick(at);
    let e = sg_seam(d / u.a.z, s);
    let hi = 0.55 * e.y;
    let rgb = sg_cap(c.rgb * ((1.0 - 0.4 * e.x) * (1.0 + 0.1 * u.b.w)), c) * (1.0 - hi) + u.f.rgb * c.a * hi;
    return vec4<f32>(rgb * k, c.a * k);
}

fn sg_corner(i: f32, j: f32) -> vec2<f32> {
    let d = i - j;
    let k = (d - floor(d / 3.0) * 3.0) * DC_TAU / 3.0 - DC_TAU * 0.25;
    return vec2<f32>(cos(k), sin(k)) * 0.577;
}
// xy = 折り返した位置、z = 鏡の継ぎ目への近さ
fn sg_fold(p: vec2<f32>) -> vec3<f32> {
    let j = p.y / 0.8660254;
    let i = p.x - j * 0.5;
    let fi = floor(i);
    let fj = floor(j);
    let a = i - fi;
    let b = j - fj;
    if (a + b < 1.0) {
        let k = 1.0 - a - b;
        return vec3<f32>(sg_corner(fi, fj) * k + sg_corner(fi + 1.0, fj) * a + sg_corner(fi, fj + 1.0) * b, min(k, min(a, b)));
    }
    let k = a + b - 1.0;
    return vec3<f32>(sg_corner(fi + 1.0, fj + 1.0) * k + sg_corner(fi, fj + 1.0) * (1.0 - a) + sg_corner(fi + 1.0, fj) * (1.0 - b), min(k, min(1.0 - a, 1.0 - b)));
}
fn sg_mirror(v: f32, n: f32) -> f32 {
    let m = v - floor(v / (2.0 * n)) * 2.0 * n;
    if (m > n) {
        return 2.0 * n - m;
    }
    return m;
}

fn sg_kaleido(p: vec2<f32>, incoming: bool) -> vec4<f32> {
    let size = u.a.xy;
    let d = min(size.x, size.y);
    let q = (p - size * 0.5) / d;
    let r = length(q);
    let k1 = 1.0 - dc_smooth(u.b.x - 0.05, u.b.x, r);
    let k2 = 1.0 - dc_smooth(u.b.y - 0.05, u.b.y, r);
    var plain = (1.0 - k1) * (1.0 - k2);
    var k = k1 * (1.0 - k2) * (1.0 - u.d.z);
    if (incoming) {
        plain = k2;
        k = k1 * (1.0 - k2) * u.d.z;
    }
    var o = vec4<f32>(0.0);
    if (plain > 0.0) {
        o = sg_pick(p) * plain;
    }
    if (k > 0.0) {
        let f = sg_fold(vec2<f32>(q.x * u.b.z - q.y * u.b.w, q.x * u.b.w + q.y * u.b.z) * u.c.x);
        let g = vec2<f32>(f.x * u.c.y - f.y * u.c.z, f.x * u.c.z + f.y * u.c.y);
        let at = size * 0.5 + (g * u.c.w + u.d.xy) * d;
        let c = sg_pick(vec2<f32>(sg_mirror(at.x, size.x), sg_mirror(at.y, size.y)));
        // 外側の暗さは、画面の角と同じまで
        var edge = r;
        if (u.d.w > 0.0) {
            edge = min(r, length(size) * 0.5 / d + 0.12);
        }
        o = o + vec4<f32>(sg_cap(sg_sat(c.rgb, 1.3, c.a) * (1.06 - 0.22 * edge), c), c.a) * k;
    }
    return o;
}

fn sg_noise(p: vec2<f32>, s: u32) -> f32 {
    let f = floor(p);
    let t0 = p - f;
    let t = t0 * t0 * (3.0 - 2.0 * t0);
    let i = vec2<i32>(f);
    let k = s * 977u;
    let a = dc_rnd(bitcast<u32>(i.x) ^ k, bitcast<u32>(i.y));
    let b = dc_rnd(bitcast<u32>(i.x + 1) ^ k, bitcast<u32>(i.y));
    let c = dc_rnd(bitcast<u32>(i.x) ^ k, bitcast<u32>(i.y + 1));
    let d = dc_rnd(bitcast<u32>(i.x + 1) ^ k, bitcast<u32>(i.y + 1));
    return mix(mix(a, b, t.x), mix(c, d, t.x), t.y);
}
fn sg_fbm(p: vec2<f32>, s: u32, n: u32) -> f32 {
    var a = 0.5;
    var o = 0.0;
    var f = 1.0;
    var sum = 0.0;
    for (var i = 0u; i < n; i = i + 1u) {
        o = o + a * sg_noise(p * f, s + i);
        sum = sum + a;
        a = a * 0.5;
        f = f * 2.03;
    }
    return o / sum;
}
fn sg_wash_time(p: vec2<f32>) -> f32 {
    let size = u.a.xy;
    let q = p / u.a.z;
    var near = q;
    if (u.d.w > 0.0) {
        near = wd_near1(p, size, u.d.w) / u.a.z;
    }
    let n = sg_fbm(q / 170.0, 11u, 3u) - 0.5;
    let fine = sg_fbm(q / 40.0, 31u, 2u) - 0.5;
    let wx = 90.0 * (sg_fbm(q / 210.0, 51u, 3u) - 0.5);
    let wy = 90.0 * (sg_fbm(q / 210.0, 71u, 3u) - 0.5);
    let reach = 0.53 * length(size) / u.a.z;
    var t = 9.0;
    for (var i = 0u; i < 9u; i = i + 1u) {
        let at = vec2<f32>(dc_rnd(400u, i), dc_rnd(401u, i)) * size / u.a.z;
        t = min(t, 0.42 * f32(i) / 9.0 + length(near + vec2<f32>(wx, wy) - at) / reach * (0.75 + 0.5 * dc_rnd(402u, i)));
    }
    return t * (1.0 + 0.8 * n) + 0.08 * n + 0.012 * fine;
}
fn sg_luma(c: vec4<f32>) -> f32 {
    return 0.3 * c.r + 0.59 * c.g + 0.11 * c.b;
}
fn sg_weight(m: vec4<f32>, l2: f32) -> f32 {
    let l = sg_luma(m);
    let v = max(l2 - l * l, 0.0) + 0.0005;
    return 1.0 / (v * v);
}
fn sg_painted(p: vec2<f32>, st: f32) -> vec4<f32> {
    let size = vec2<i32>(u.o.zw);
    let org = vec2<i32>(u.o.xy);
    var m0 = vec4<f32>(0.0);
    var m1 = vec4<f32>(0.0);
    var m2 = vec4<f32>(0.0);
    var m3 = vec4<f32>(0.0);
    var s = vec4<f32>(0.0);
    for (var j = -2; j <= 2; j = j + 1) {
        for (var i = -2; i <= 2; i = i + 1) {
            let at = clamp(vec2<i32>(floor(p + vec2<f32>(f32(i), f32(j)) * st) + u.v.xy), vec2<i32>(0), size - vec2<i32>(1));
            let c = textureLoad(t0, at - org, 0);
            let l = sg_luma(c);
            let c9 = c / 9.0;
            let l9 = l * l / 9.0;
            if (i <= 0 && j <= 0) {
                m0 = m0 + c9;
                s.x = s.x + l9;
            }
            if (i >= 0 && j <= 0) {
                m1 = m1 + c9;
                s.y = s.y + l9;
            }
            if (i <= 0 && j >= 0) {
                m2 = m2 + c9;
                s.z = s.z + l9;
            }
            if (i >= 0 && j >= 0) {
                m3 = m3 + c9;
                s.w = s.w + l9;
            }
        }
    }
    let q = vec4<f32>(sg_weight(m0, s.x), sg_weight(m1, s.y), sg_weight(m2, s.z), sg_weight(m3, s.w));
    return (m0 * q.x + m1 * q.y + m2 * q.z + m3 * q.w) / (q.x + q.y + q.z + q.w);
}

fn sg_wash(p: vec2<f32>, incoming: bool) -> vec4<f32> {
    let wet = u.b.y;
    let dry = u.b.w;
    // 360 度の絵の左右の端で、水の届く時刻をそろえる
    let seam = wd_seam(p.x + u.v.x);
    var time = 0.0;
    var n = 1;
    if (seam.x > 0.0) {
        n = 2;
    }
    var from0 = p;
    var part = 1.0 - seam.x;
    for (var i = 0; i < n; i = i + 1) {
        time = time + sg_wash_time(from0) * part;
        from0.x = seam.y - u.v.x;
        part = seam.x;
    }
    let e = u.b.x - time;
    let g = sg_fbm(p / u.a.z / 2.6, 90u, 3u) - 0.5;
    let d = sg_fbm(p / u.a.z / 60.0, 120u, 4u) - 0.5;
    let paper = u.f.rgb;
    let ahead = clamp(dc_smooth(-0.075, -0.004, e) * (0.55 + 0.6 * d), 0.0, 1.0);
    let ln = (e + 0.07) / 0.006;
    let line = 1.0 - 0.1 * exp(-ln * ln);
    let m = dc_smooth(0.0, 0.016, e) * (0.72 + 0.28 * dc_smooth(0.0, 0.14, e));
    if (!incoming) {
        if (m >= 1.0) {
            return vec4<f32>(0.0);
        }
        let c = sg_pick(p);
        var b = c;
        if (wet > 0.0) {
            b = sg_painted(p, u.c.x);
        }
        let pale = clamp(u.b.z + (0.5 * dc_smooth(-0.3, -0.02, e) + 0.3 * d) * wet, 0.0, 0.95);
        let k = 1.0 + 0.1 * g * wet;
        let rgb = (sg_cap(mix(mix(c.rgb, b.rgb, wet), paper * c.a, pale) * k, c) * (1.0 - ahead) + paper * c.a * 0.6 * ahead) * line * (1.0 - m);
        return vec4<f32>(max(rgb, vec3<f32>(0.0)), c.a * (1.0 - 0.4 * ahead) * (1.0 - m));
    }
    if (m <= 0.0 && ahead <= 0.0) {
        return vec4<f32>(0.0);
    }
    let c = sg_pick(p);
    var b = c;
    if (dry < 1.0) {
        b = sg_painted(p, u.c.x);
    }
    let r1 = (e - 0.012) / 0.014;
    let r2 = (e - 0.05) / 0.03;
    let rim = exp(-r1 * r1) + 0.35 * exp(-r2 * r2);
    var v = sg_sat(b.rgb, 1.18, b.a);
    let bright = 0.25 + 0.75 * (0.3 * v.r + 0.59 * v.g + 0.11 * v.b);
    v = mix(v, paper * b.a, clamp(0.12 + 0.3 * d, 0.0, 0.5) * (1.0 - dry) * bright);
    v = sg_cap(sg_sat(v, 1.0 + 0.5 * rim, b.a) * ((1.0 - 0.34 * rim * (1.0 - dry)) * (1.0 + 0.13 * g)), b);
    return vec4<f32>(b.rgb * 0.4 * ahead * line * (1.0 - m) + mix(v, c.rgb, dry) * m, c.a * (0.4 * ahead * (1.0 - m) + m));
}

// 前（m.y = 0）か次（m.y = 1）の映像を変えて足す: 万華鏡・水彩
@fragment
fn fs_mix(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let p = pos.xy + u.o.xy - u.v.xy;
    var o: vec4<f32>;
    switch (KIND) {
        case 4u: { o = sg_kaleido(p, u.m.y == 1u); }
        default: { o = sg_wash(p, u.m.y == 1u); }
    }
    if (o.a <= 0.0) {
        discard;
    }
    return o;
}

// 魔法陣（festive.rs の `field_magic`）
fn dc_glow(d: f32, w: f32) -> f32 {
    let a = d / w;
    let b = d / (w * 3.2);
    return max(exp(-a * a) + 0.3 / (1.0 + b * b) - 0.012, 0.0);
}
fn dc_magic(px: vec2<f32>) -> Field {
    var o: Field;
    let ct = u.b.x;
    let st = u.b.y;
    let open = u.b.z;
    let p = u.b.w;
    let fade = u.c.x;
    let q0 = (px - u.a.xy) * u.a.z;
    let b0 = q0.y / max(ct - q0.y * 0.75 * st, 0.05);
    let q = vec2<f32>(q0.x * (1.0 + b0 * 0.75 * st), b0) / u.a.w;
    let r = length(q);
    if (open > 0.0) {
        o.m = dc_smooth(open * 0.985 + 0.004, open * 0.985 - 0.020, r);
    }
    let f = 0.2 * u.c.y * exp(-max(r - 1.0, 0.0) * 1.5) * (0.4 + 0.6 * dc_smooth(0.0, 1.0, r));
    let ground = vec4<f32>(0.45 * f, 0.6 * f, f, f);
    if (r > 1.6 || fade <= 0.0) {
        o.light = ground;
        return o;
    }
    let an = atan2(q.y, q.x);
    var l = 0.0;
    var ring = array<vec3<f32>, 5>(vec3<f32>(1.0, 0.02, 3.0), vec3<f32>(0.945, 0.05, -4.0), vec3<f32>(0.79, 0.09, 5.0), vec3<f32>(0.41, 0.14, -6.0), vec3<f32>(0.37, 0.15, 6.0));
    for (var i = 0; i < 5; i = i + 1) {
        let g = ring[i];
        let t = fract((an + p * g.z) / DC_TAU);
        l = l + dc_glow(r - g.x, 0.0075) * dc_smooth(t - 0.02, t, dc_smooth(0.0, 1.0, (p - g.y) / 0.17) * 1.02 - 0.02);
    }
    let t = fract((an + p * 2.2) / DC_TAU) * 30.0;
    let id = floor(t);
    let g = vec2<f32>((t - id - 0.5) * DC_TAU / 30.0 * 0.868, r - 0.868);
    if (abs(g.y) < 0.07 && id / 30.0 < dc_smooth(0.0, 1.0, (p - 0.1) / 0.2)) {
        var d = 1.0;
        let n = u32(id);
        var a = vec2<f32>(floor(dc_rnd(200u, n) * 3.0) * 0.034 - 0.034, floor(dc_rnd(210u, n) * 3.0) * 0.036 - 0.036);
        for (var k = 1u; k <= 3u; k = k + 1u) {
            let b = vec2<f32>(floor(dc_rnd(200u + k, n) * 3.0) * 0.034 - 0.034, floor(dc_rnd(210u + k, n) * 3.0) * 0.036 - 0.036);
            d = min(d, dc_near(g, a, b));
            a = b;
        }
        l = l + dc_glow(d, 0.0055) * 0.9;
    }
    for (var k = 0; k < 6; k = k + 1) {
        let n = f32(k % 3);
        let g6 = dc_smooth(0.0, 1.0, (p - 0.12 - 0.03 * n) / 0.14);
        if (g6 > 0.0) {
            let th = (n / 3.0 + f32(k / 3) / 6.0) * DC_TAU - p * 2.6;
            let s = vec2<f32>(cos(th), sin(th)) * 0.79;
            let e = vec2<f32>(cos(th + DC_TAU / 3.0), sin(th + DC_TAU / 3.0)) * 0.79;
            l = l + dc_glow(dc_near(q, s, mix(s, e, g6)), 0.0075) * 0.85;
            l = l + dc_glow(length(q - s) - 0.075, 0.00675) * dc_smooth(0.2, 0.3, p) * 0.8;
        }
    }
    l = l + pow(abs(cos(an * 4.0 + p * 12.0)), 9.0) * dc_smooth(0.34, 0.0, r) * dc_smooth(0.12, 0.25, p) * (1.0 - open) * 0.8;
    l = l * fade * (0.85 + 0.15 * sin(p * 70.0));
    let col = mix(vec3<f32>(0.42, 0.85, 1.0), vec3<f32>(0.86, 0.55, 1.0), 0.5 + 0.5 * sin(an + p * 5.0));
    let c = min(col * (min(l, 1.6) * 0.9) + vec3<f32>(max(l - 0.75, 0.0) * 0.8), vec3<f32>(1.0));
    let e = max(c.r, max(c.g, c.b));
    o.light = vec4<f32>(c, e) + ground * (1.0 - e);
    return o;
}
fn dc_near(p: vec2<f32>, a: vec2<f32>, b: vec2<f32>) -> f32 {
    let q = p - a;
    let d = b - a;
    return length(q - d * clamp(dot(q, d) / max(dot(d, d), 1.0e-9), 0.0, 1.0));
}

// 万華鏡の光の輪と、鏡の継ぎ目（festive.rs の `field_mirror`）
fn dc_hue(n: f32) -> f32 {
    let k = fract(n / 6.0) * 6.0;
    return 1.0 - 0.45 * clamp(min(k, 4.0 - k), 0.0, 1.0);
}
fn dc_ring(o: vec4<f32>, r: f32, r0: f32, on: f32, hue: vec3<f32>) -> vec4<f32> {
    if (on <= 0.0) {
        return o;
    }
    let d = (r - r0) / 0.018;
    let w = 0.75 * exp(-d * d * 2.2) * on;
    let c = (0.55 * exp(-d * d / 4.84) + 0.2 * exp(-d * d / 36.0)) * on;
    let a = min(w + c, 1.0);
    return vec4<f32>(min(vec3<f32>(w) + hue * c, vec3<f32>(a)), a) + o * (1.0 - a);
}
fn dc_mirror(px: vec2<f32>) -> Field {
    var o: Field;
    let q = (px - u.a.xy) * u.a.z;
    let r = length(q);
    let k = (1.0 - dc_smooth(u.b.x - 0.05, u.b.x, r)) * dc_smooth(u.b.y - 0.05, u.b.y, r);
    if (k > 0.0) {
        let m = sg_fold(vec2<f32>(q.x * u.b.z - q.y * u.b.w, q.x * u.b.w + q.y * u.b.z) * u.c.x).z;
        let a = k * (0.13 * (1.0 - dc_smooth(0.0, 0.016, m)) + 0.05 * (1.0 - dc_smooth(0.0, 0.12, m)));
        o.light = vec4<f32>(0.85 * a, 0.93 * a, a, a);
    }
    let h = (atan2(q.y, q.x) / DC_TAU * 2.0 + u.a.w * 1.5) * 6.0;
    let hue = vec3<f32>(dc_hue(h + 5.0), dc_hue(h + 3.0), dc_hue(h + 1.0));
    o.light = dc_ring(o.light, r, u.b.x, u.c.y, hue);
    o.light = dc_ring(o.light, r, u.b.y, u.c.z, hue);
    return o;
}

// 横向きに歩く猫（decor.rs の `cat_walk`）
fn dc_leg(p: vec2<f32>, x: f32, f: f32, bob: f32) -> f32 {
    let q = fract(f);
    let k = clamp((q - 0.6) / 0.4, 0.0, 1.0);
    var fx = mix(-0.13, 0.13, k * k * (3.0 - 2.0 * k));
    if (q < 0.6) {
        fx = mix(0.13, -0.13, q / 0.6);
    }
    let hip = vec2<f32>(x, -0.36 + bob);
    let foot = vec2<f32>(x + fx, -0.045 - 0.09 * sin(k * DC_TAU * 0.5));
    let knee = (hip + foot) * 0.5 + vec2<f32>(0.03, 0.0);
    let a = dc_seg(p, hip, knee) - 0.076;
    let b = dc_seg(p, knee, foot) - 0.057;
    let w = p - foot - vec2<f32>(0.018, 0.004);
    return min(min(a, b), length(vec2<f32>(w.x / 1.25, w.y)) - 0.052);
}
fn dc_ear(q: vec2<f32>, s: f32) -> f32 {
    let x = q.x * s - 0.125;
    let y = q.y + 0.17;
    let r = vec2<f32>(x * 0.955336 + y * 0.29552, -x * 0.29552 + y * 0.955336);
    return max(abs(r.x) * 0.92 - (r.y + 0.15) * 0.4, r.y - 0.035) - 0.03;
}
fn dc_tail(t: f32, sw: f32, ph: f32, bob: f32) -> vec2<f32> {
    return vec2<f32>(-0.42 - 0.3 * t + 0.16 * t * t + sw * t * t, -0.53 + bob - 0.62 * t + 0.08 * sin(t * 6.0 - ph * DC_TAU) * t);
}
fn dc_cat_walk(p0: vec2<f32>, soft: f32, line: vec3<f32>, k: vec4<f32>) -> vec4<f32> {
    let p = vec2<f32>(p0.x * 1.12, p0.y * 0.86 - 0.52);
    let ph = k.x;
    let blink = k.y;
    let bob = 0.018 * sin(ph * 2.0 * DC_TAU);
    let far = min(dc_leg(p, -0.27, ph + 0.5, bob), dc_leg(p, 0.24, ph, bob));
    let near = min(dc_leg(p, -0.33, ph, bob), dc_leg(p, 0.30, ph + 0.5, bob));
    let h = clamp((p.x + 0.3) / 0.58, 0.0, 1.0);
    let body = dc_seg(p, vec2<f32>(-0.30, -0.47 + bob), vec2<f32>(0.28, -0.49 + bob)) - mix(0.165, 0.15, h);
    let sw = 0.1 * sin(ph * DC_TAU);
    var td = 9.0;
    for (var i = 0; i < 8; i = i + 1) {
        let t = f32(i) / 8.0;
        td = min(td, dc_seg(p, dc_tail(t, sw, ph, bob), dc_tail(t + 0.125, sw, ph, bob)) - mix(0.05, 0.042, t));
    }
    let q = vec2<f32>(p.x - 0.52, p.y + 0.74 - bob * 0.6);
    let head = length(vec2<f32>(q.x / 1.12, q.y)) - 0.215;
    let ears = min(dc_ear(q, 1.0), dc_ear(q, -1.0));
    let all = min(dc_smin(dc_smin(dc_smin(body, near, 0.07), head, 0.05), td, 0.05), dc_smin(ears, head, 0.02));
    let d = min(all, far);
    let aa = max(soft * 0.55, 0.003);
    let cover = dc_smooth(0.03 + aa, 0.03 - aa, d);
    if (cover <= 0.0) {
        return vec4<f32>(0.0);
    }
    var c = mix(vec3<f32>(1.0, 0.985, 0.955), vec3<f32>(1.0, 0.90, 0.82), dc_smooth(-0.6, -0.1, p.y));
    if (all > 0.0) {
        c = c * 0.86;
    }
    if (body < 0.0 && head > 0.03) {
        c = mix(c, vec3<f32>(1.0, 0.76, 0.50), dc_smooth(0.35, 0.6, sin((p.x + 0.05) * 11.0)) * dc_smooth(-0.47, -0.56, p.y - bob));
    }
    if (head > -0.02) {
        c = mix(c, vec3<f32>(1.0, 0.68, 0.75), 0.95 * dc_smooth(-0.034 + aa, -0.034 - aa, ears));
    }
    if (head < 0.0) {
        c = dc_cat_eye(c, q, -0.045, 1.0, 0.035, blink);
        c = dc_cat_eye(c, q, 0.125, 0.92, -0.03, blink);
        c = mix(c, vec3<f32>(0.96, 0.50, 0.56), dc_smooth(0.15, -0.15, length(vec2<f32>((q.x - 0.045) / 0.017, (q.y - 0.047) / 0.012)) - 1.0));
        if (q.y > 0.062) {
            let m = min(abs(distance(q, vec2<f32>(0.026, 0.062)) - 0.019), abs(distance(q, vec2<f32>(0.064, 0.062)) - 0.019));
            c = mix(c, vec3<f32>(0.50, 0.30, 0.32), dc_smooth(0.0085, 0.003, m));
        }
    }
    c = mix(c, line, dc_smooth(-aa, aa, d));
    return vec4<f32>(c * cover, cover);
}
fn dc_cat_eye(c0: vec3<f32>, q: vec2<f32>, x: f32, w: f32, ck: f32, blink: f32) -> vec3<f32> {
    let e = length(vec2<f32>((q.x - x) / (0.026 * w), q.y / (0.04 * (1.0 - blink * 0.9)))) - 1.0;
    var c = mix(c0, vec3<f32>(0.27, 0.18, 0.20), dc_smooth(0.14, -0.14, e));
    let g = length(vec2<f32>((q.x - x + 0.008) / 0.009, (q.y + 0.014) / 0.011)) - 1.0;
    c = mix(c, vec3<f32>(1.0), dc_smooth(0.25, -0.25, g) * (1.0 - blink));
    return mix(c, vec3<f32>(1.0, 0.66, 0.70), 0.75 * dc_smooth(1.0, 0.5, length(vec2<f32>((q.x - x + ck) / 0.045, (q.y - 0.066) / 0.026))));
}

// ---------------------------------------------------------------------------------------------
// 果物とにんじんの絵（fruit.rs と同じ式）

const FR_LIGHT: vec3<f32> = vec3<f32>(0.55, 0.82, 0.36);
const FR_DARK: vec3<f32> = vec3<f32>(0.27, 0.60, 0.27);
const FR_CREAM: vec3<f32> = vec3<f32>(1.0, 0.985, 0.90);

fn fr_angle(p: vec2<f32>) -> f32 {
    return atan2(p.y, select(p.x, 1.0e-7, abs(p.x) + abs(p.y) < 1.0e-7));
}
fn fr_wedge(p: vec2<f32>, r: f32, thin: f32) -> vec3<f32> {
    let a = fr_angle(p) / DC_TAU * 10.0 + 10.0;
    let f = floor(a);
    let q = a - f - 0.5;
    let spoke = r * sin((0.5 - abs(q)) * DC_TAU / 10.0);
    let e = dc_smin(dc_smin(spoke - 0.026 * thin, 0.80 - r, 0.10), r - 0.13 * thin, 0.08);
    return vec3<f32>(e, f - 10.0 * cell_of(f, 10.0), q);
}
// 果肉のつぶ: (粒の濃さ, 粒の中の位置, 粒の番号)
fn fr_grain(p: vec2<f32>, o: vec2<f32>) -> vec4<f32> {
    let row = sqrt(3.0);
    let n = floor(vec2<f32>(0.5 * (p.x - o.x) + 0.5, 0.5 * (p.y - o.y) / row + 0.5));
    let d = vec2<f32>(p.x - o.x - 2.0 * n.x, p.y - o.y - 2.0 * row * n.y);
    let k = d.x / (1.0 + 0.20 * d.y);
    return vec4<f32>(1.08 - k * k - d.y * d.y, d, n.x * 2.4 + n.y * 1.7 + o.x);
}
fn fr_pulp(c: vec3<f32>, r: f32, id: f32, q: f32, fine: f32) -> vec3<f32> {
    let p = vec2<f32>(q * r * (DC_TAU / 10.0) / 0.022, r / 0.065);
    let s = vec2<f32>(p.x + 0.30 * sin(p.y * 1.3 + id * 2.1), p.y + 0.22 * sin(q * 23.0 + id * 1.7) + 0.6 * id);
    let a = fr_grain(s, vec2<f32>(0.0, 0.0));
    let b = fr_grain(s, vec2<f32>(1.0, sqrt(3.0)));
    let w = select(b, a, a.x > b.x);
    let g = dc_smooth(0.0, 0.26, w.x);
    let v = 0.5 + 0.5 * sin(w.w + id * 1.3);
    var grain = mix(mix(c, vec3<f32>(1.0), 0.32), mix(c, c * c, 0.12 + 0.30 * v), g);
    grain = mix(grain, vec3<f32>(1.0), 0.34 * g * dc_smooth(0.50, 0.0, length(vec2<f32>(w.y + 0.28, 0.40 * (w.z - 0.15)))));
    let o = mix(mix(c, vec3<f32>(1.0), 0.06), grain, dc_smooth(0.026, 0.011, fine));
    return mix(o, FR_CREAM, 0.34 * dc_smooth(0.55, 0.05, r));
}
fn fr_citrus(p: vec2<f32>, soft: f32, fine: f32, c0: vec3<f32>, c1: vec3<f32>, ow: f32) -> vec4<f32> {
    let r = length(p);
    var o = vec4<f32>(0.0);
    if (ow > 0.0) {
        o = dc_put(o, vec3<f32>(1.0), dc_cover(r - 1.0 - ow, soft));
    }
    o = dc_put(o, mix(c0, c0 * 0.84, dc_smooth(0.90, 1.0, r)), dc_cover(r - 1.0, soft));
    o = dc_put(o, FR_CREAM, dc_cover(r - 0.885, soft));
    let w = fr_wedge(p, r, 1.0);
    o = dc_put(o, fr_pulp(c1, r, w.y, w.z, fine), dc_cover(-w.x, soft));
    let g = dc_smooth(0.30, 0.0, max(length(p + vec2<f32>(0.34, 0.42)) - 0.16, 0.0)) * 0.28;
    return dc_put(o, vec3<f32>(1.0), g * dc_cover(r - 0.80, soft));
}
fn fr_lemon(p: vec2<f32>) -> f32 {
    let d = dc_smin(dc_ellipse(p, vec2<f32>(0.80, 0.60)), length(p - vec2<f32>(0.86, 0.0)) - 0.10, 0.34);
    return dc_smin(d, length(p + vec2<f32>(0.85, 0.0)) - 0.075, 0.28);
}
fn fr_apple(p: vec2<f32>) -> f32 {
    let q = vec2<f32>(abs(p.x), p.y);
    return dc_smin(length(q - vec2<f32>(0.36, 0.06)) - 0.56, length(q - vec2<f32>(0.22, 0.36)) - 0.46, 0.30);
}
fn fr_bitten(p: vec2<f32>) -> f32 {
    return min(min(length(p - vec2<f32>(1.04, 0.02)) - 0.34, length(p - vec2<f32>(0.98, 0.36)) - 0.24), length(p - vec2<f32>(0.94, -0.31)) - 0.22);
}
fn fr_peach(p: vec2<f32>) -> f32 {
    let h = clamp((-0.22 - p.y) / 0.63, 0.0, 1.0);
    let tip = length(vec2<f32>(p.x, p.y + 0.22 + 0.63 * h)) - mix(0.46, 0.02, h * h * (1.6 - 0.6 * h));
    return dc_smin(length(p - vec2<f32>(0.0, 0.12)) - 0.76, tip, 0.56);
}
fn fr_leaf(p: vec2<f32>) -> f32 {
    var x = p.x;
    if (abs(x) < 1.0) {
        x = x + 0.16 * (1.0 - x * x);
    }
    return length(vec2<f32>(x, abs(p.y) + 0.98)) - 1.40;
}
fn fr_leaf_px(o: vec4<f32>, p: vec2<f32>, soft: f32, light: vec3<f32>, dark: vec3<f32>) -> vec4<f32> {
    var c = mix(light, dark, dc_smooth(-0.03, 0.03, p.y) * 0.55 + 0.25 * dc_smooth(-1.0, 1.0, p.x));
    c = mix(c, mix(light, vec3<f32>(1.0), 0.45), 0.6 * dc_smooth(0.045, 0.015, abs(p.y)) * dc_smooth(1.0, 0.6, p.x));
    return dc_put(o, c, dc_cover(fr_leaf(p), soft));
}
fn fr_turn(p: vec2<f32>, c: vec2<f32>, l: f32, cs: f32, sn: f32) -> vec2<f32> {
    let q = p - c;
    return vec2<f32>(q.x * cs + q.y * sn, -q.x * sn + q.y * cs) / l;
}
fn fr_shine(o: vec4<f32>, p: vec2<f32>, soft: f32, c: vec2<f32>, r: vec2<f32>, cs: f32, sn: f32, a: f32) -> vec4<f32> {
    return dc_put(o, vec3<f32>(1.0), a * dc_smooth(0.05 + soft, -0.05, dc_ellipse_r(p, c, r, cs, sn)));
}

fn fr_whole_lemon(p: vec2<f32>, soft: f32, c0: vec3<f32>, c1: vec3<f32>, k: vec4<f32>) -> vec4<f32> {
    let d = fr_lemon(p);
    var o = vec4<f32>(0.0);
    if (k.w > 0.0) {
        o = dc_put(o, vec3<f32>(1.0), dc_cover(d - k.w, soft));
    }
    var c = mix(c0, c1, dc_smooth(-0.55, 0.62, p.y + 0.12 * p.x));
    c = mix(c, mix(c0, vec3<f32>(1.0), 0.35), 0.5 * dc_smooth(-0.16, 0.0, d) * dc_smooth(-0.1, 0.5, p.y));
    c = mix(c, FR_LIGHT, 0.7 * dc_smooth(-0.78, -0.95, p.x));
    o = dc_put(o, c, dc_cover(d, soft));
    o = fr_shine(o, p, soft, vec2<f32>(-0.26, -0.30), vec2<f32>(0.26, 0.09), 0.97, -0.24, 0.80);
    return fr_shine(o, p, soft, vec2<f32>(0.16, -0.36), vec2<f32>(0.06, 0.045), 1.0, 0.0, 0.65);
}
// 半分に切ったレモン（切り口が下）
fn fr_half_lemon(p: vec2<f32>, soft: f32, c0: vec3<f32>, c1: vec3<f32>, k: vec4<f32>) -> vec4<f32> {
    let body = dc_ellipse(p - vec2<f32>(0.0, 0.26), vec2<f32>(0.80, select(0.42, 0.88, p.y < 0.26)));
    let d = dc_smin(body, length(p + vec2<f32>(0.0, 0.66)) - 0.085, 0.26);
    var o = vec4<f32>(0.0);
    if (k.w > 0.0) {
        o = dc_put(o, vec3<f32>(1.0), dc_cover(d - k.w, soft));
    }
    let q = vec2<f32>(p.x / 0.80, (p.y - 0.26) / 0.42);
    let r = max(length(q), 0.05);
    var c = mix(c0, c1, dc_smooth(-0.70, 0.45, p.y + 0.55 * p.x));
    c = mix(c, c1 * 0.90, 0.55 * dc_smooth(0.34, 0.0, r - 1.0));
    c = mix(c, FR_LIGHT, 0.6 * dc_smooth(-0.62, -0.76, p.y));
    o = dc_put(o, c, dc_cover(d, soft));
    o = fr_shine(o, p, soft, vec2<f32>(-0.42, -0.16), vec2<f32>(0.085, 0.25), 0.93, 0.37, 0.75);
    o = fr_shine(o, p, soft, vec2<f32>(-0.20, -0.47), vec2<f32>(0.045, 0.06), 1.0, 0.0, 0.6);
    let cut = fr_citrus(q, soft * length(q / vec2<f32>(0.80, 0.42)) / r, soft / 0.58, mix(c0, c1, 0.5), mix(c0, FR_CREAM, 0.14), 0.0);
    return cut + o * (1.0 - cut.w);
}
fn fr_orange(p: vec2<f32>, soft: f32, c0: vec3<f32>, c1: vec3<f32>, k: vec4<f32>) -> vec4<f32> {
    let d = length(p - vec2<f32>(0.0, 0.05)) - 0.88;
    let l = fr_turn(p, vec2<f32>(0.36, -0.86), 0.36, 0.93, -0.36);
    var o = vec4<f32>(0.0);
    if (k.w > 0.0) {
        o = dc_put(o, vec3<f32>(1.0), dc_cover(min(d, fr_leaf(l) * 0.36) - k.w, soft));
    }
    var c = mix(c0, c1, dc_smooth(-0.75, 0.90, p.y + 0.25 * p.x));
    c = mix(c, mix(c0, vec3<f32>(1.0), 0.35), 0.45 * dc_smooth(-0.20, 0.0, d) * dc_smooth(-0.1, 0.7, p.y));
    o = dc_put(o, c, dc_cover(d, soft));
    let q = vec2<f32>(p.x, p.y + 0.70);
    let t = fr_angle(q) * 2.5;
    o = dc_put(o, FR_DARK, dc_cover(length(vec2<f32>(q.x, q.y * 1.5)) - 0.10 - 0.045 * abs(cos(t)), soft));
    o = fr_leaf_px(o, l, soft / 0.36, FR_LIGHT, FR_DARK);
    o = fr_shine(o, p, soft, vec2<f32>(-0.38, -0.36), vec2<f32>(0.22, 0.12), 0.76, -0.65, 0.72);
    return fr_shine(o, p, soft, vec2<f32>(-0.60, -0.02), vec2<f32>(0.05, 0.09), 1.0, 0.0, 0.45);
}
fn fr_whole_apple(p: vec2<f32>, soft: f32, c0: vec3<f32>, c1: vec3<f32>, k: vec4<f32>) -> vec4<f32> {
    let d = fr_apple(p);
    var bite = 9.0;
    if (k.x > 0.0) {
        bite = fr_bitten(p);
    }
    let stem = min(dc_seg(p, vec2<f32>(0.0, -0.32), vec2<f32>(0.05, -0.62)), dc_seg(p, vec2<f32>(0.05, -0.62), vec2<f32>(0.15, -0.84))) - 0.042;
    let l = fr_turn(p, vec2<f32>(0.40, -0.70), 0.30, 0.94, -0.34);
    var o = vec4<f32>(0.0);
    if (k.w > 0.0) {
        o = dc_put(o, vec3<f32>(1.0), dc_cover(min(min(max(d, -bite), stem), fr_leaf(l) * 0.30) - k.w, soft));
    }
    let body = dc_cover(d, soft) * dc_cover(-bite, soft);
    var c = mix(c0, c1, dc_smooth(-0.55, 0.85, p.y + 0.35 * p.x));
    c = mix(c, vec3<f32>(1.0, 0.80, 0.42), 0.55 * dc_smooth(0.42, 0.06, length(vec2<f32>(p.x, (p.y + 0.42) * 1.5))));
    c = mix(c, mix(c0, vec3<f32>(1.0), 0.30), 0.45 * dc_smooth(-0.18, 0.0, d) * dc_smooth(0.0, 0.7, p.y));
    o = dc_put(o, c, body);
    if (k.x > 0.0) {
        o = dc_put(o, mix(FR_CREAM, vec3<f32>(0.98, 0.90, 0.66), dc_smooth(0.10, 0.0, bite)), body * dc_smooth(0.135, 0.115, bite));
    }
    o = dc_put(o, vec3<f32>(0.52, 0.36, 0.20), dc_cover(stem, soft));
    o = fr_leaf_px(o, l, soft / 0.30, FR_LIGHT, FR_DARK);
    o = fr_shine(o, p, soft, vec2<f32>(-0.50, -0.16), vec2<f32>(0.12, 0.23), 0.92, 0.39, 0.75);
    return fr_shine(o, p, soft, vec2<f32>(-0.62, 0.22), vec2<f32>(0.045, 0.08), 0.95, 0.31, 0.45);
}
fn fr_berry(p: vec2<f32>, soft: f32, c0: vec3<f32>, c1: vec3<f32>, k: vec4<f32>) -> vec4<f32> {
    var d = length(p) - 0.96;
    if (k.x > 0.0) {
        d = -dc_smin(-d, length(p + vec2<f32>(0.0, 1.26)) - 0.40, 0.22);
    }
    var o = vec4<f32>(0.0);
    if (k.w > 0.0) {
        o = dc_put(o, vec3<f32>(1.0), dc_cover(d - k.w, soft));
    }
    var c = mix(c0, c1, dc_smooth(-0.75, 0.85, p.y * 0.85 + p.x * 0.35));
    c = mix(c, mix(c0, vec3<f32>(1.0), 0.45), 0.55 * dc_smooth(-0.34, -0.04, d) * dc_smooth(0.1, 0.9, (p.x + p.y) * 0.71));
    c = mix(c, vec3<f32>(1.0), 0.14 * dc_smooth(0.75, 0.0, length(p + vec2<f32>(0.30, 0.35))));
    o = dc_put(o, c, dc_cover(d, soft));
    o = fr_shine(o, p, soft, vec2<f32>(-0.36, -0.42), vec2<f32>(0.24, 0.13), 0.80, -0.60, 0.88);
    return fr_shine(o, p, soft, vec2<f32>(-0.62, -0.06), vec2<f32>(0.05, 0.08), 0.95, 0.31, 0.55);
}
// 葉の冠: (いちばん近い葉までの距離, その番号)
fn fr_crown(p: vec2<f32>) -> vec2<f32> {
    var m = vec2<f32>(9.0, 0.0);
    for (var i = 0; i < 7; i = i + 1) {
        var n = 3.0 - floor(f32(i) * 0.5);
        if (i % 2 == 0) {
            n = -n;
        }
        if (i == 6) {
            n = 0.0;
        }
        let l = 0.70 - 0.07 * abs(n);
        let d = dc_cone(p, vec2<f32>(0.055 * n, -0.20), vec2<f32>(sin(n * 0.34) * l, -0.26 - cos(n * 0.34) * l), 0.115, 0.012);
        if (d < max(m.x, 0.0)) {
            m = vec2<f32>(d, n);
        }
    }
    return m;
}
fn fr_pine(p: vec2<f32>, soft: f32, c0: vec3<f32>, c1: vec3<f32>, k: vec4<f32>) -> vec4<f32> {
    let d = dc_ellipse(p - vec2<f32>(0.0, 0.32), vec2<f32>(0.50, 0.62));
    let w = fr_crown(p);
    var o = vec4<f32>(0.0);
    if (k.w > 0.0) {
        o = dc_put(o, vec3<f32>(1.0), dc_cover(min(d, w.x) - k.w, soft));
    }
    let g = mix(FR_LIGHT, FR_DARK, 0.18 * abs(w.y) + 0.35 * dc_smooth(-0.9, -0.2, p.y));
    o = dc_put(o, mix(g * 0.80, g, dc_smooth(0.0, -0.022, w.x)), dc_cover(w.x, soft));
    let y = p.y - 0.32;
    let ab = vec2<f32>(p.x + y * 0.80, p.x - y * 0.80) * 4.1;
    let q = ab - floor(ab) - vec2<f32>(0.5);
    let e = 0.5 - max(abs(q.x), abs(q.y));
    var c = mix(c0, c1, dc_smooth(-0.45, 0.60, y + 0.5 * p.x));
    c = mix(c, mix(c0, vec3<f32>(1.0), 0.35), 0.55 * dc_smooth(0.05, 0.40, e) * dc_smooth(0.1, -0.35, q.x + q.y));
    let fine = 5.25 * soft;
    c = mix(c, c1 * 0.82, 0.45 * dc_smooth(0.24, 0.065, e));
    c = mix(c, c1 * 0.60, 0.92 * dc_cover(e - 0.065, fine));
    c = mix(c, c1 * 0.68, 0.85 * dc_cover(length(q) - 0.105, fine));
    o = dc_put(o, c, dc_cover(d, soft));
    return fr_shine(o, p, soft, vec2<f32>(-0.24, 0.06), vec2<f32>(0.07, 0.20), 0.95, 0.31, 0.42);
}
fn fr_whole_peach(p: vec2<f32>, soft: f32, c0: vec3<f32>, c1: vec3<f32>, k: vec4<f32>) -> vec4<f32> {
    let d = fr_peach(p);
    let cr = length(p - vec2<f32>(-2.20, 0.02)) - 2.355;
    var half = -9.0;
    if (k.x < 0.0) {
        half = cr;
    }
    if (k.x > 0.0) {
        half = -cr;
    }
    let l = fr_turn(p, vec2<f32>(-0.40, 0.84), 0.38, -0.94, 0.34);
    let e = fr_turn(p, vec2<f32>(0.42, 0.84), 0.38, 0.94, 0.34);
    var o = vec4<f32>(0.0);
    var lf = 9.0;
    if (k.y <= 0.0) {
        if (k.x <= 0.0) {
            lf = fr_leaf(l) * 0.38;
        }
        if (k.x >= 0.0) {
            lf = min(lf, fr_leaf(e) * 0.38);
        }
    }
    if (k.w > 0.0) {
        o = dc_put(o, vec3<f32>(1.0), dc_cover(min(max(d, half), lf) - k.w, soft));
    }
    if (k.y <= 0.0) {
        if (k.x <= 0.0) {
            o = fr_leaf_px(o, l, soft / 0.38, FR_LIGHT, FR_DARK);
        }
        if (k.x >= 0.0) {
            o = fr_leaf_px(o, e, soft / 0.38, FR_LIGHT, FR_DARK);
        }
    }
    var c = mix(c0, c1, dc_smooth(-0.45, 1.05, p.x * 0.75 + p.y * 0.55 + 0.18));
    c = mix(c, c1, 0.55 * dc_smooth(-0.42, -0.86, p.y));
    c = mix(c, c1 * 0.90, 0.55 * (dc_smooth(-0.02, 0.01, cr) * dc_smooth(0.20, 0.0, cr)) * dc_smooth(0.95, 0.35, p.y));
    c = mix(c, mix(c0, vec3<f32>(1.0), 0.4), 0.40 * dc_smooth(-0.16, 0.0, d) * dc_smooth(0.0, 0.8, p.y));
    let body = dc_cover(max(d, half), soft);
    o = dc_put(o, c, body);
    if (k.x != 0.0) {
        o = dc_put(o, mix(vec3<f32>(1.0, 0.95, 0.80), vec3<f32>(1.0, 0.80, 0.62), dc_smooth(-0.075, -0.02, half)), body * dc_smooth(-0.105, -0.085, half));
    }
    if (k.x <= 0.0) {
        o = fr_shine(o, p, soft, vec2<f32>(-0.42, -0.24), vec2<f32>(0.13, 0.20), 0.85, 0.53, 0.62);
    }
    return o;
}
fn fr_cherry(o0: vec4<f32>, q: vec2<f32>, d: f32, soft: f32, c0: vec3<f32>, c1: vec3<f32>) -> vec4<f32> {
    var c = mix(c0, c1, dc_smooth(-0.8, 0.9, q.y + 0.3 * q.x));
    c = mix(c, mix(c0, vec3<f32>(1.0), 0.4), 0.5 * dc_smooth(0.62, 0.98, length(q)) * dc_smooth(0.1, 0.9, (q.x + q.y) * 0.71));
    let o = dc_put(o0, c, dc_cover(d, soft));
    return dc_put(o, vec3<f32>(1.0), 0.85 * dc_smooth(0.05 + soft, -0.05, dc_ellipse_r(q, vec2<f32>(-0.36, -0.40), vec2<f32>(0.22, 0.13), 0.80, -0.60)));
}
fn fr_cherries(p: vec2<f32>, soft: f32, c0: vec3<f32>, c1: vec3<f32>, k: vec4<f32>) -> vec4<f32> {
    let a = p - vec2<f32>(-0.44, 0.46);
    let b = p - vec2<f32>(0.42, 0.56);
    let l = length(a) - 0.37;
    let r = length(b) - 0.37;
    let top = vec2<f32>(0.06, -0.84);
    let s1 = min(dc_seg(p, vec2<f32>(-0.44, 0.16), vec2<f32>(-0.24, -0.38)), dc_seg(p, vec2<f32>(-0.24, -0.38), top));
    let s2 = min(dc_seg(p, vec2<f32>(0.42, 0.26), vec2<f32>(0.30, -0.30)), dc_seg(p, vec2<f32>(0.30, -0.30), top));
    let stem = min(s1, s2) - 0.030;
    let e = fr_turn(p, vec2<f32>(0.40, -0.76), 0.35, 0.97, 0.24);
    var o = vec4<f32>(0.0);
    if (k.w > 0.0) {
        o = dc_put(o, vec3<f32>(1.0), dc_cover(min(min(l, r), min(stem, fr_leaf(e) * 0.35)) - k.w, soft));
    }
    o = dc_put(o, vec3<f32>(0.42, 0.66, 0.28), dc_cover(stem, soft));
    o = fr_leaf_px(o, e, soft / 0.35, FR_LIGHT, FR_DARK);
    o = fr_cherry(o, a / 0.37, l, soft, c0, c1);
    return fr_cherry(o, b / 0.37, r, soft, c0, c1);
}
fn fr_carrot(p: vec2<f32>) -> f32 {
    return dc_cone(p, vec2<f32>(0.0, -0.13), vec2<f32>(0.0, 0.92), 0.345, 0.045);
}
fn fr_tops(p: vec2<f32>) -> f32 {
    var d = length(p + vec2<f32>(0.0, 0.52)) - 0.15;
    for (var i = 0; i < 5; i = i + 1) {
        let n = f32(i) - 2.0;
        let s = sin(n * 0.40);
        let c = cos(n * 0.40);
        var l = 0.56;
        if (abs(n) > 0.5) {
            l = 0.50;
        }
        if (abs(n) > 1.5) {
            l = 0.40;
        }
        d = min(d, dc_cone(p, vec2<f32>(0.0, -0.36), vec2<f32>(s * l, -0.40 - c * l), 0.045, 0.075));
        let m = vec2<f32>(s * l * 0.72, -0.40 - c * l * 0.72);
        let e = vec2<f32>(c, s) * 0.075;
        d = min(d, min(length(p - m - e), length(p - m + e)) - 0.060);
    }
    return d;
}
fn fr_line(c: vec3<f32>, p: vec2<f32>, soft: f32, dark: vec3<f32>, y: f32, s: f32, l: f32) -> vec3<f32> {
    let w = 0.345 - 0.285 * (p.y + 0.13);
    return mix(c, dark, 0.85 * dc_smooth(0.024 + soft, 0.012, dc_seg(p, vec2<f32>(s * w * 1.05, y), vec2<f32>(s * w * (1.0 - l), y + 0.02))));
}
fn fr_whole_carrot(p: vec2<f32>, soft: f32, c0: vec3<f32>, c1: vec3<f32>, k: vec4<f32>) -> vec4<f32> {
    let d = fr_carrot(p);
    let t = fr_tops(p);
    var o = vec4<f32>(0.0);
    if (k.w > 0.0) {
        o = dc_put(o, vec3<f32>(1.0), dc_cover(min(d, t) - k.w, soft));
    }
    o = dc_put(o, mix(FR_LIGHT, FR_DARK, dc_smooth(-0.95, -0.35, p.y)), dc_cover(t, soft));
    var c = mix(c0, c1, dc_smooth(-0.26, 0.28, p.x) * 0.85);
    let dark = c1 * 0.86;
    c = fr_line(c, p, soft, dark, -0.10, -1.0, 0.62);
    c = fr_line(c, p, soft, dark, 0.08, 1.0, 0.70);
    c = fr_line(c, p, soft, dark, 0.27, -1.0, 0.75);
    c = fr_line(c, p, soft, dark, 0.47, 1.0, 0.8);
    c = fr_line(c, p, soft, dark, 0.66, -1.0, 0.9);
    o = dc_put(o, c, dc_cover(d, soft));
    return fr_shine(o, p, soft, vec2<f32>(-0.12, 0.02), vec2<f32>(0.045, 0.17), 1.0, 0.06, 0.55);
}
fn fr_drop(p: vec2<f32>, soft: f32, c0: vec3<f32>, c1: vec3<f32>) -> vec4<f32> {
    let d = dc_smin(length(p - vec2<f32>(0.0, 0.30)) - 0.62, dc_cone(p, vec2<f32>(0.0, 0.05), vec2<f32>(0.0, -0.93), 0.42, 0.015), 0.22);
    var c = mix(c0, c1, dc_smooth(-0.6, 0.95, p.y));
    c = mix(c, mix(c0, vec3<f32>(1.0), 0.6), 0.6 * dc_smooth(-0.22, -0.02, d) * dc_smooth(0.1, 0.8, p.y));
    let o = dc_put(vec4<f32>(0.0), c, 0.94 * dc_cover(d, soft));
    return fr_shine(o, p, soft, vec2<f32>(-0.22, 0.14), vec2<f32>(0.09, 0.20), 0.96, 0.28, 0.85);
}
fn fr_plum(p: vec2<f32>, soft: f32, c0: vec3<f32>, c1: vec3<f32>, k: vec4<f32>) -> vec4<f32> {
    let r = length(p);
    let n = DC_TAU / 5.0;
    let a = fr_angle(p) + DC_TAU / 4.0;
    let t = a / n;
    let q = a - sign(t) * floor(abs(t) + 0.5) * n;
    let e = vec2<f32>(r * cos(q), r * sin(q));
    let d = min(length(e - vec2<f32>(0.52, 0.0)) - 0.41, r - 0.42);
    var o = vec4<f32>(0.0);
    if (k.w > 0.0) {
        o = dc_put(o, vec3<f32>(1.0), dc_cover(d - k.w, soft));
    }
    var c = mix(mix(c0, vec3<f32>(1.0), 0.18), c1, dc_smooth(-0.02, 0.02, e.y) * dc_smooth(0.10, 0.20, r) * 0.80);
    c = mix(c, mix(c0, vec3<f32>(1.0), 0.30), dc_smooth(0.20, 0.14, r));
    c = mix(c, mix(c0, vec3<f32>(1.0), 0.35), 0.5 * dc_smooth(-0.09, 0.0, d));
    return dc_put(o, c, dc_cover(d, soft));
}

@fragment
fn fs_fruit(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let p = dc_local(pos.xy + u.o.xy);
    let soft = u.a.w;
    let c0 = u.c.xyz;
    let c1 = u.d.xyz;
    let k = u.e;
    var o = vec4<f32>(0.0);
    if (k.z > 0.0) {
        let d = dc_sdf(p, k);
        return dc_tone(dc_put(o, c0, dc_cover(d - k.z, soft) * (1.0 - dc_cover(d + soft, soft))) * u.a.z);
    }
    switch (KIND) {
        case 20u: { o = fr_citrus(p, soft, soft, c0, c1, k.w); }
        case 21u: {
            if (k.x > 0.5) {
                o = fr_half_lemon(p, soft, c0, c1, k);
            } else {
                o = fr_whole_lemon(p, soft, c0, c1, k);
            }
        }
        case 22u: { o = fr_orange(p, soft, c0, c1, k); }
        case 23u: { o = fr_whole_apple(p, soft, c0, c1, k); }
        case 24u: { o = fr_berry(p, soft, c0, c1, k); }
        case 25u: {
            if (k.w > 0.0) {
                o = dc_put(o, vec3<f32>(1.0), dc_cover(fr_leaf(p) - k.w, soft));
            }
            o = fr_leaf_px(o, p, soft, c0, c1);
        }
        case 26u: { o = fr_pine(p, soft, c0, c1, k); }
        case 27u: { o = fr_whole_peach(p, soft, c0, c1, k); }
        case 28u: { o = fr_cherries(p, soft, c0, c1, k); }
        case 29u: { o = fr_whole_carrot(p, soft, c0, c1, k); }
        case 30u: { o = fr_drop(p, soft, c0, c1); }
        default: { o = fr_plum(p, soft, c0, c1, k); }
    }
    return dc_tone(o * u.a.z);
}

// ---- 果物とにんじんのトランジションの、画面全体の式（festive.rs の同じ名前のもの）

// レモンの輪切り: 房が 1 つずつ開く
fn fr_iris(px: vec2<f32>) -> Field {
    var o: Field;
    let q = (px - u.a.xy) * u.a.z;
    let p = vec2<f32>(q.x * u.a.w + q.y * u.b.x, -q.x * u.b.x + q.y * u.a.w);
    let r = length(p);
    let soft = u.b.w;
    if (r > 1.0 + soft) {
        o.m = 0.0;
        let g = u.c.x * exp(-(r - 1.0) * 5.0);
        o.light = vec4<f32>(vec3<f32>(1.0, 0.95, 0.62) * g, g);
        return o;
    }
    let w = fr_wedge(p, r, u.b.y);
    let open = clamp((u.b.z - w.y) / 1.6, 0.0, 1.0);
    let inner = dc_cover(-w.x, soft);
    var hole = 0.0;
    if (open > 0.0) {
        hole = dc_cover((1.0 - open) * 0.18 - w.x, soft);
    }
    let peel = vec3<f32>(1.0, 0.84, 0.20);
    let ring = dc_cover(r - 0.885, soft);
    var c = mix(mix(peel, peel * 0.84, dc_smooth(0.90, 1.0, r)), FR_CREAM, ring);
    c = mix(c, fr_pulp(vec3<f32>(1.0, 0.90, 0.40), r, w.y, w.z, soft), inner);
    let a = dc_cover(r - 1.0, soft) * (1.0 - inner * hole);
    o.m = inner * hole;
    o.light = vec4<f32>(c * a, a);
    return o;
}

// 列ごとに横切るもの（オレンジ・にんじん）の、列 i の先頭の位置
fn fr_front(i: f32) -> f32 {
    let k = i * 0.618 + 0.15;
    let s = clamp((u.b.w - 0.03 - u.a.w * (k - floor(k))) / u.b.x, 0.0, 1.0);
    let x = mix(-u.a.z * 1.3, u.c.x + u.a.z * 1.5, dc_smooth(0.0, 1.0, s) * 0.5 + s * 0.5);
    // 右の端を抜けたら速く（VR の画面の外側）
    if (u.d.y > 0.0 && x > u.c.x) {
        let z = x - u.c.x;
        return u.c.x + u.d.y * z / max(u.d.y - z, u.d.y * 0.01);
    }
    return x;
}
// 右の端を抜けたあとも速くならない先頭の位置（VR で、跡の光を決める。festive.rs の `lane_run`）
fn fr_run(i: f32) -> f32 {
    let k = i * 0.618 + 0.15;
    let s = clamp((u.b.w - 0.03 - u.a.w * (k - floor(k))) / u.b.x, 0.0, 1.0);
    return mix(-u.a.z * 1.3, u.c.x + u.a.z * 1.5, dc_smooth(0.0, 1.0, s) * 0.5 + s * 0.5);
}
fn fr_lanes(px: vec2<f32>) -> Field {
    if (u.d.y > 0.0) {
        return fr_lanes_wide(px);
    }
    var o: Field;
    o.m = 0.0;
    o.light = vec4<f32>(0.0);
    let n = u.a.x;
    let h = u.a.y;
    let i0 = floor(px.y / h);
    for (var k = -1; k < 2; k = k + 1) {
        let i = i0 + f32(k);
        if (i < 0.0 || i >= n) {
            continue;
        }
        var x = px.x;
        if (u.b.y > 0.0 && i - 2.0 * floor(i * 0.5) > 0.5) {
            x = u.c.x - x;
        }
        let dy = (px.y - (i + 0.5) * h) / h;
        let wave = 0.030 * sin(x * u.c.y * 9.0 + i * 2.3) + 0.014 * sin(x * u.c.y * 23.0 + i);
        let band = dc_smooth(0.555 + wave, 0.535 + wave, abs(dy));
        if (band <= 0.0) {
            continue;
        }
        var f = fr_front(i);
        if (u.b.y > 0.0) {
            f = f - u.a.z * 1.05 * pow(min(abs(dy) * 2.0, 1.2), 1.5);
        }
        let d = f - x;
        o.m = max(o.m, band * dc_smooth(-1.5 * u.c.z, 1.5 * u.c.z, d));
        if (d > 0.0) {
            let e = d * u.c.y;
            var c = vec3<f32>(1.0, 0.72, 0.28);
            var a = 0.88 * exp(-pow(e / 0.30, 1.4)) * (0.84 + 0.16 * sin(dy * 21.0 + e * 16.0 + i));
            if (u.b.y > 0.0) {
                c = vec3<f32>(1.0, 0.97, 0.88);
                a = 0.62 * exp(-e / 0.09) + 0.40 * exp(-e / 0.22) * dc_smooth(0.55, 0.95, sin(dy * 34.0 + i * 1.7));
            }
            a = a * band * (1.0 - o.light.a) * u.b.z;
            o.light = o.light + vec4<f32>(c * a, a);
        }
    }
    return o;
}
// VR: 画面の上と下にも列が続き、入り口から左右へ分かれて進む（festive.rs の `field_lanes` の、`q[13]` が 0 でないとき）
fn fr_lanes_wide(px: vec2<f32>) -> Field {
    var o: Field;
    o.m = 0.0;
    o.light = vec4<f32>(0.0);
    let h = u.a.y;
    let i0 = floor(px.y / h);
    for (var k = -1; k < 2; k = k + 1) {
        let i = i0 + f32(k);
        if (i < u.c.w || i >= u.d.x) {
            continue;
        }
        var x = px.x;
        if (u.b.y > 0.0 && i - 2.0 * floor(i * 0.5) > 0.5) {
            x = u.c.x - x;
        }
        let from0 = -u.a.z * 1.3 + 2.0 * u.c.z;
        x = from0 + abs(x - from0);
        // 列の入り口では帯も細い所から。真上と真下の近くでは、境目をぼかして、跡の光も消す
        let k0 = i * 0.618 + 0.15;
        let s0 = (u.b.w - 0.03 - u.a.w * (k0 - floor(k0))) / u.b.x;
        let s = clamp(s0 / 0.07, 0.0, 1.0);
        let dy = (px.y - (i + 0.5) * h) / h / max(1.0 - (1.0 - s) * (1.0 - s) * (1.0 - s), 0.02);
        let pole = dc_smooth(56.0, 74.0, abs((i + 0.5) * h - u.d.z) * u.d.w);
        let wave = 0.030 * sin(x * u.c.y * 9.0 + i * 2.3) + 0.014 * sin(x * u.c.y * 23.0 + i);
        let band = dc_smooth(0.555 + wave, 0.535 + wave, abs(dy));
        if (band <= 0.0) {
            continue;
        }
        var tip = 0.0;
        if (u.b.y > 0.0) {
            tip = u.a.z * 1.05 * pow(min(abs(dy) * 2.0, 1.2), 1.5);
        }
        var d = fr_front(i) - tip - x;
        let soft = 1.5 * u.c.z + pole * 0.30 / u.c.y;
        o.m = max(o.m, band * dc_smooth(-soft, soft, d - soft * pole));
        // 跡の光: 画面の外側では、縁の近くに縮めた位置で測る（通ってからの時間が同じなら、同じ明るさ）
        let past = max(x - u.c.x, 0.0);
        let far = past / (u.d.y + past);
        // 先頭が抜けきったあとも、外側では同じ速さで薄れていく
        let on = max(s0 - 1.0, 0.0) * (u.c.x + 2.8 * u.a.z) * far;
        d = fr_run(i) - tip - min(x, u.c.x) - u.d.y * far + on;
        if (d > 0.0) {
            let e = d * u.c.y;
            var c = vec3<f32>(1.0, 0.72, 0.28);
            var a = 0.88 * exp(-pow(e / 0.30, 1.4)) * (0.84 + 0.16 * sin(dy * 21.0 + e * 16.0 + i));
            if (u.b.y > 0.0) {
                c = vec3<f32>(1.0, 0.97, 0.88);
                a = 0.62 * exp(-e / 0.09) + 0.40 * exp(-e / 0.22) * dc_smooth(0.55, 0.95, sin(dy * 34.0 + i * 1.7));
            }
            a = a * band * (1.0 - o.light.a) * u.b.z * (1.0 - pole);
            o.light = o.light + vec4<f32>(c * a, a);
        }
    }
    return o;
}

// りんご: かじった跡
fn fr_bites(px: vec2<f32>) -> Field {
    var o: Field;
    var d = 9.0;
    // 届くのは、まわりのますの分だけ
    let c0 = vec2<i32>(vec2<f32>(floor((px.x - u.a.z) / u.a.w), floor(px.y / u.b.x)));
    let j1 = min(c0.y + 2, i32(u.d.w));
    let i1 = min(c0.x + 3, i32(u.d.y));
    for (var j = max(c0.y - 1, i32(u.d.z)); j < j1; j = j + 1) {
        for (var i = max(c0.x - 2, i32(u.d.x)); i < i1; i = i + 1) {
            let id = j * 31 + i;
            let c = vec2<f32>(u.a.z + (f32(i) + 0.5 * f32(j & 1)) * u.a.w, (f32(j) + 0.5) * u.b.x);
            let v = c.x / u.c.x;
            var late = 1.0 - clamp(v, 0.0, 1.0);
            if (u.e.x > 0.0 && i >= i32(u.a.x)) {
                late = min(0.30 + 0.60 * (v - 1.0), 1.1);
            } else if (u.e.x > 0.0 && i < 0) {
                late = 1.0 - 0.10 * min(v, 0.0) / (0.10 - min(v, 0.0));
            }
            let t = u.b.z - (0.05 + 0.70 * (0.84 * late + 0.16 * dc_rnd(540u, u32(id))));
            if (t <= 0.0) {
                continue;
            }
            let g = min(t / 0.035, 1.0);
            let q = (px - c) * u.c.y;
            let s = 1.0 - 0.055 * (1.0 - abs(cos(fr_angle(q) * 6.0 + f32(id))));
            d = min(d, length(q) - u.b.y * u.c.y * s * (g * (2.0 - g)));
        }
    }
    let w = u.b.w;
    let e = 1.5 * u.c.z * u.c.y;
    o.m = dc_smooth(-w + e, -w - e, d);
    let skin = dc_smooth(0.012 + e, 0.012 - e, d) * u.c.w;
    let flesh = dc_smooth(e, -e, d);
    var c = mix(vec3<f32>(0.86, 0.13, 0.20), mix(vec3<f32>(1.0, 0.985, 0.88), vec3<f32>(0.99, 0.91, 0.66), dc_smooth(-w * 0.45, -w, d)), flesh);
    let a = skin * (1.0 - o.m);
    let sh = 0.30 * o.m * exp(-max(-w - d, 0.0) / 0.035) * u.c.w;
    o.light = vec4<f32>(c * a, a + sh * (1.0 - a));
    return o;
}

// パイナップルの皮: ひし形が広がって、1 つずつ開く
fn fr_scales(px: vec2<f32>) -> Field {
    var o: Field;
    let q = (px - u.a.xy) / u.a.zw;
    let ab = vec2<f32>(q.x + q.y, q.x - q.y);
    let c = floor(ab);
    let l = ab - c - vec2<f32>(0.5);
    let id = u32(i32(c.x) + 200) * 401u + u32(i32(c.y) + 200);
    var at = vec2<f32>((c.x + c.y + 1.0) * 0.5 * u.a.z, (c.x - c.y) * 0.5 * u.a.w);
    // VR の画面の外側: 出てくる順は、縁の近くに縮めた位置で
    if (u.c.y > 0.0) {
        at = wd_near1(at + u.a.xy, vec2<f32>(u.b.w, u.c.x), u.c.y) - u.a.xy;
    }
    let far = length(at) * u.b.x;
    let j = 0.05 * dc_rnd(541u, id);
    let e = 0.5 - max(abs(l.x), abs(l.y));
    let g1 = clamp((u.b.y - 0.15 - 0.30 * far - j) / 0.10, 0.0, 1.0);
    let g2 = clamp((u.b.y - 0.44 - 0.30 * far - j) / 0.12, 0.0, 1.0);
    let s = u.b.z;
    var gold = 0.0;
    if (g1 > 0.0) {
        gold = dc_cover(0.5 - e - 0.53 * g1, s);
    }
    var hole = 0.0;
    if (g2 > 0.0) {
        hole = dc_cover(0.5 - e - 0.53 * g2, s);
    }
    let c0 = vec3<f32>(1.0, 0.82, 0.32);
    let c1 = vec3<f32>(0.88, 0.54, 0.14);
    var k = mix(c0, c1, dc_smooth(-0.5, 0.6, l.x - l.y + 0.2));
    k = mix(k, vec3<f32>(1.0, 0.93, 0.62), 0.65 * dc_smooth(0.05, 0.36, e) * dc_smooth(0.15, -0.45, l.x - l.y));
    k = mix(k, c1 * 0.80, 0.55 * dc_smooth(0.20, 0.05, e));
    k = mix(k, c1 * 0.52, dc_cover(e - 0.050, s));
    k = mix(k, vec3<f32>(0.46, 0.58, 0.20), 0.85 * dc_smooth(0.13, 0.09, length(l - vec2<f32>(-0.03, 0.03))));
    k = mix(k, vec3<f32>(1.0, 0.98, 0.84), 0.75 * sin(g1 * DC_TAU * 0.5));
    let a = gold * (1.0 - hole);
    o.m = hole;
    o.light = vec4<f32>(k * a, a);
    return o;
}

// 桃の川
fn fr_river(px: vec2<f32>) -> Field {
    var o: Field;
    o.m = 0.0;
    let x = px.x * u.a.w;
    let y = px.y * u.a.w;
    var c = vec4<f32>(0.0);
    for (var i = 0; i < 3; i = i + 1) {
        let k = f32(i);
        let f = u.a.x + 0.075 * k + 0.022 * sin(x * (5.0 + k) - u.a.y * (9.0 + 3.0 * k) + k * 2.0) + 0.010 * sin(x * 13.0 - u.a.y * 17.0 + k);
        let d = y - f;
        let a = dc_smooth(-1.5 * u.a.z * u.a.w, 1.5 * u.a.z * u.a.w, d);
        let foam = exp(-pow(max(d, 0.0) / 0.012, 2.0));
        let w = mix(mix(vec3<f32>(0.62, 0.88, 0.98), vec3<f32>(0.30, 0.62, 0.90), k * 0.5), vec3<f32>(1.0), 0.85 * foam);
        c = vec4<f32>(w, 1.0) * a * 0.80 + c * (1.0 - a * 0.80);
    }
    o.light = c * u.b.x;
    return o;
}
