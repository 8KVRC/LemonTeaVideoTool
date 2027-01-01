//! CPU で描いて、GDI で窓に貼る。
//!
//! egui の絵のほとんどは、軸に平行な四角 (塗り・文字・画像) なので、2 つの三角形の組から四角を見つけて、専用の速い道で描く。
//! 残り (丸い角・線・波形) だけを、ふつうの三角形として描く。色は、アルファを乗算済み

use crate::{Frame, Hwnd, Painter};
use egui::epaint::{ImageData, Primitive, Vertex};
use egui::{Color32, ColorImage, TextureFilter, TextureId, TextureWrapMode, TexturesDelta};
use std::collections::HashMap;
use windows_sys::Win32::Graphics::Gdi::*;

struct Tex {
    w: usize,
    h: usize,
    px: Vec<Color32>,
    nearest: bool,
    repeat: bool,
}

/// 窓ごとの、描く先 (OS のメモリの絵。窓へは BitBlt で写すだけ)
struct Canvas {
    dc: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u32,
    w: usize,
    h: usize,
}

impl Canvas {
    fn new(window: Hwnd, w: usize, h: usize) -> Option<Canvas> {
        // SAFETY: 作れたものは Drop で返す。bits は w * h 画素
        unsafe {
            let screen = GetDC(window);
            let dc = CreateCompatibleDC(screen);
            let bi = BITMAPINFO { bmiHeader: BITMAPINFOHEADER { biSize: 40, biWidth: w as i32, biHeight: -(h as i32), biPlanes: 1, biBitCount: 32, ..Default::default() }, ..Default::default() };
            let mut bits = std::ptr::null_mut();
            let bitmap = CreateDIBSection(screen, &bi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
            ReleaseDC(window, screen);
            if bitmap.is_null() || bits.is_null() {
                DeleteDC(dc);
                return None;
            }
            let old = SelectObject(dc, bitmap);
            Some(Canvas { dc, bitmap, old, bits: bits.cast(), w, h })
        }
    }

    fn pixels(&mut self) -> &mut [u32] {
        // SAFETY: bits は、この絵が消えるまで w * h 画素
        unsafe { std::slice::from_raw_parts_mut(self.bits, self.w * self.h) }
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        // SAFETY: new で作ったもの
        unsafe {
            SelectObject(self.dc, self.old);
            DeleteObject(self.bitmap);
            DeleteDC(self.dc);
        }
    }
}

#[derive(Default)]
pub struct Soft {
    textures: HashMap<TextureId, Tex>,
    canvases: HashMap<usize, Canvas>,
}

/// 乗算済みの色 `s` (RGBA) を、下の画素 (0x00RRGGBB) に重ねる
#[inline(always)]
fn over(d: &mut u32, s: [u8; 4]) {
    let t = (s[0] as u32) << 16 | (s[1] as u32) << 8 | s[2] as u32;
    if s[3] == 255 {
        *d = t;
        return;
    }
    let k = 256 - s[3] as u32; // 255 で割る代わりに 256 で
    let rb = ((*d & 0xFF00FF) * k) >> 8 & 0xFF00FF;
    let g = ((*d & 0xFF00) * k) >> 8 & 0xFF00;
    // 足してあふれた成分は、255 で止める (加算の光など)
    let (a, b) = (rb + (t & 0xFF00FF), g + (t & 0xFF00));
    let fix = |v: u32, high: u32, max: u32| if v & high != 0 { max } else { v & max };
    *d = fix(a & 0xFFFF_0000, 0x0100_0000, 0xFF0000) | fix(b, 0x1_0000, 0xFF00) | fix(a & 0xFFFF, 0x100, 0xFF);
}

#[inline(always)]
fn mul(a: [u8; 4], b: [u8; 4]) -> [u8; 4] {
    let m = |x: u8, y: u8| {
        let t = x as u32 * y as u32 + 128;
        ((t + (t >> 8)) >> 8) as u8
    };
    [m(a[0], b[0]), m(a[1], b[1]), m(a[2], b[2]), m(a[3], b[3])]
}

impl Tex {
    #[inline(always)]
    fn at(&self, x: i32, y: i32) -> [u8; 4] {
        let f = |v: i32, n: usize| if self.repeat { v.rem_euclid(n as i32) as usize } else { v.clamp(0, n as i32 - 1) as usize };
        self.px[f(y, self.h) * self.w + f(x, self.w)].to_array()
    }
}

/// 切り抜く四角 (左・上・右・下。画素)
type Clip = [i32; 4];

/// 続く 2 つの三角形が、1 色の、軸に平行な四角なら、その左上と右下の頂点
#[inline]
fn quad<'a>(v: &'a [Vertex], ix: &[u32]) -> Option<(&'a Vertex, &'a Vertex)> {
    let (lo, hi) = ix.iter().fold((u32::MAX, 0), |(l, h), &i| (l.min(i), h.max(i)));
    if hi != lo + 3 {
        return None;
    }
    let q = &v[lo as usize..lo as usize + 4];
    if q[1..].iter().any(|p| p.color != q[0].color) {
        return None;
    }
    let (mut a, mut b) = (&q[0], &q[0]);
    for p in &q[1..] {
        if p.pos.x <= a.pos.x && p.pos.y <= a.pos.y {
            a = p;
        }
        if p.pos.x >= b.pos.x && p.pos.y >= b.pos.y {
            b = p;
        }
    }
    let ok = |p: &Vertex| {
        let (l, t) = (p.pos.x == a.pos.x, p.pos.y == a.pos.y);
        (l || p.pos.x == b.pos.x) && (t || p.pos.y == b.pos.y) && p.uv.x == if l { a.uv.x } else { b.uv.x } && p.uv.y == if t { a.uv.y } else { b.uv.y }
    };
    (a.pos.x < b.pos.x && a.pos.y < b.pos.y && q.iter().all(ok)).then_some((a, b))
}

fn rect(px: &mut [u32], w: usize, t: &Tex, clip: Clip, (a, b): (&Vertex, &Vertex), k: f32) {
    let (x0, y0, x1, y1) = (a.pos.x * k, a.pos.y * k, b.pos.x * k, b.pos.y * k);
    let (l, u) = ((x0.round() as i32).max(clip[0]), (y0.round() as i32).max(clip[1]));
    let (r, d) = ((x1.round() as i32).min(clip[2]), (y1.round() as i32).min(clip[3]));
    if r <= l || d <= u {
        return;
    }
    let col = a.color.to_array();
    let (du, dv) = ((b.uv.x - a.uv.x) * t.w as f32 / (x1 - x0), (b.uv.y - a.uv.y) * t.h as f32 / (y1 - y0));
    if a.uv == b.uv {
        let c = mul(t.at((a.uv.x * t.w as f32) as i32, (a.uv.y * t.h as f32) as i32), col);
        for y in u..d {
            for p in &mut px[y as usize * w + l as usize..y as usize * w + r as usize] {
                over(p, c);
            }
        }
        return;
    }
    let (u0, v0) = (a.uv.x * t.w as f32 + (l as f32 + 0.5 - x0) * du, a.uv.y * t.h as f32);
    let white = col == [255; 4];
    let same = (du - 1.0).abs() < 0.01 && (dv - 1.0).abs() < 0.01;
    for y in u..d {
        let row = &mut px[y as usize * w + l as usize..y as usize * w + r as usize];
        let v = v0 + (y as f32 + 0.5 - y0) * dv;
        if same && !t.repeat {
            // 文字と、等倍の映像: 1 画素ずつ、そのまま
            let sy = (v as i32).clamp(0, t.h as i32 - 1) as usize;
            let (src, mut sx) = (&t.px[sy * t.w..(sy + 1) * t.w], u0 as i32);
            for p in row {
                let s = src[sx.clamp(0, t.w as i32 - 1) as usize].to_array();
                sx += 1;
                if s[3] != 0 || s != [0; 4] {
                    over(p, if white { s } else { mul(s, col) });
                }
            }
        } else if t.nearest {
            let mut x = u0;
            for p in row {
                over(p, mul(t.at(x.floor() as i32, v.floor() as i32), col));
                x += du;
            }
        } else {
            // 双線形 (小数は 8 ビット)
            let (fy, ty) = ((v - 0.5).floor(), (((v - 0.5) - (v - 0.5).floor()) * 256.0) as u32);
            let (mut sx, step) = (((u0 - 0.5) * 65536.0) as i64, (du * 65536.0) as i64);
            let mix = |a: u32, b: u32, f: u32| {
                let rb = ((a & 0xFF00FF) * (256 - f) + (b & 0xFF00FF) * f) >> 8 & 0xFF00FF;
                let ag = ((a >> 8 & 0xFF00FF) * (256 - f) + (b >> 8 & 0xFF00FF) * f) & 0xFF00_FF00;
                rb | ag
            };
            for p in row {
                let (ix, tx) = ((sx >> 16) as i32, (sx >> 8 & 255) as u32);
                let g = |dx: i32, dy: i32| u32::from_le_bytes(t.at(ix + dx, fy as i32 + dy));
                let s = mix(mix(g(0, 0), g(1, 0), tx), mix(g(0, 1), g(1, 1), tx), ty).to_le_bytes();
                over(p, if white { s } else { mul(s, col) });
                sx += step;
            }
        }
    }
}

fn triangle(px: &mut [u32], w: usize, t: &Tex, clip: Clip, v: [&Vertex; 3], k: f32) {
    let p = v.map(|q| (q.pos.x * k, q.pos.y * k));
    let area = (p[1].0 - p[0].0) * (p[2].1 - p[0].1) - (p[1].1 - p[0].1) * (p[2].0 - p[0].0);
    if area.abs() < 1e-6 {
        return;
    }
    let inv = 1.0 / area;
    let min = |f: fn(&(f32, f32)) -> f32| p.iter().map(f).fold(f32::INFINITY, f32::min);
    let max = |f: fn(&(f32, f32)) -> f32| p.iter().map(f).fold(f32::NEG_INFINITY, f32::max);
    let (x0, y0) = (((min(|q| q.0) - 0.5).ceil() as i32).max(clip[0]), ((min(|q| q.1) - 0.5).ceil() as i32).max(clip[1]));
    let (x1, y1) = (((max(|q| q.0) + 0.5).floor() as i32).min(clip[2]), ((max(|q| q.1) + 0.5).floor() as i32).min(clip[3]));
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let c = v.map(|q| q.color.to_array().map(|x| x as f32));
    let flat = v[0].color == v[1].color && v[1].color == v[2].color;
    let plain = v[0].uv == v[1].uv && v[1].uv == v[2].uv;
    let one = mul(v[0].color.to_array(), t.at((v[0].uv.x * t.w as f32) as i32, (v[0].uv.y * t.h as f32) as i32));
    // 重み b1・b2 は、x に 1 進むと同じだけ増える
    let (d1, d2) = ((p[2].1 - p[0].1) * inv, -(p[1].1 - p[0].1) * inv);
    for y in y0..y1 {
        let (fx, fy) = (x0 as f32 + 0.5 - p[0].0, y as f32 + 0.5 - p[0].1);
        let (s1, s2) = ((fx * (p[2].1 - p[0].1) - fy * (p[2].0 - p[0].0)) * inv, ((p[1].0 - p[0].0) * fy - (p[1].1 - p[0].1) * fx) * inv);
        // この行で三角形の中になる範囲 (3 つの重みが 0 以上) を先に出して、外の画素を見ない
        let (mut from, mut to) = (0.0f32, (x1 - x0) as f32);
        for (s, d) in [(s1, d1), (s2, d2), (1.0 - s1 - s2, -d1 - d2)] {
            if d > 0.0 {
                from = from.max((-s / d).ceil());
            } else if d < 0.0 {
                to = to.min((-s / d).floor() + 1.0);
            } else if s < 0.0 {
                to = 0.0;
            }
        }
        if to <= from {
            continue;
        }
        let (from, to) = (from as usize, to as usize);
        let row = &mut px[y as usize * w + x0 as usize..][from..to];
        if flat && plain {
            for d in row {
                over(d, one);
            }
            continue;
        }
        for (i, d) in row.iter_mut().enumerate() {
            let n = (from + i) as f32;
            let (b1, b2) = (s1 + d1 * n, s2 + d2 * n);
            let b0 = 1.0 - b1 - b2;
            let mut s = if flat { v[0].color.to_array() } else { std::array::from_fn(|q| (c[0][q] * b0 + c[1][q] * b1 + c[2][q] * b2 + 0.5) as u8) };
            let (u, vv) = (v[0].uv.x * b0 + v[1].uv.x * b1 + v[2].uv.x * b2, v[0].uv.y * b0 + v[1].uv.y * b1 + v[2].uv.y * b2);
            s = mul(s, t.at((u * t.w as f32).floor() as i32, (vv * t.h as f32).floor() as i32));
            over(d, s);
        }
    }
}

impl Soft {
    fn draw(&self, px: &mut [u32], w: usize, h: usize, f: &Frame) {
        px.fill((f.clear[0] as u32) << 16 | (f.clear[1] as u32) << 8 | f.clear[2] as u32);
        for p in f.prims {
            let Primitive::Mesh(m) = &p.primitive else { continue };
            let Some(t) = self.textures.get(&m.texture_id) else { continue };
            let c = p.clip_rect;
            let e = |v: f32, most: usize| ((v * f.scale).round() as i32).clamp(0, most as i32);
            let clip = [e(c.min.x, w), e(c.min.y, h), e(c.max.x, w), e(c.max.y, h)];
            if clip[2] <= clip[0] || clip[3] <= clip[1] {
                continue;
            }
            let (v, ix, mut i) = (&m.vertices, &m.indices, 0);
            while i + 2 < ix.len() {
                if let Some(q) = ix.get(i..i + 6).and_then(|s| quad(v, s)) {
                    rect(px, w, t, clip, q, f.scale);
                    i += 6;
                } else {
                    triangle(px, w, t, clip, [&v[ix[i] as usize], &v[ix[i + 1] as usize], &v[ix[i + 2] as usize]], f.scale);
                    i += 3;
                }
            }
        }
    }
}

impl Painter for Soft {
    fn name(&self) -> &'static str {
        "CPU + GDI"
    }

    fn max_texture_side(&self) -> usize {
        // (CPU で描くので、上限はメモリだけ)
        if cfg!(target_pointer_width = "64") { 16384 } else { 4096 }
    }

    fn set_textures(&mut self, delta: &TexturesDelta) {
        for (id, list) in &delta.set {
            for d in list {
                let ImageData::Color(img) = &d.image;
                let [w, h] = img.resolution();
                match d.pos {
                    None => {
                        let o = d.options;
                        self.textures.insert(*id, Tex { w, h, px: img.pixels().to_vec(), nearest: o.magnification == TextureFilter::Nearest, repeat: o.wrap_mode != TextureWrapMode::ClampToEdge });
                    }
                    Some([x, y]) => {
                        let Some(t) = self.textures.get_mut(id) else { continue };
                        for r in 0..h {
                            let o = (y + r) * t.w + x;
                            t.px[o..o + w].copy_from_slice(&img.pixels()[r * w..(r + 1) * w]);
                        }
                    }
                }
            }
        }
    }

    fn free_textures(&mut self, delta: &TexturesDelta) {
        for id in &delta.free {
            self.textures.remove(id);
        }
    }

    fn paint(&mut self, f: &Frame) -> Option<ColorImage> {
        let (w, h) = (f.size.0.max(0) as usize, f.size.1.max(0) as usize);
        if w == 0 || h == 0 {
            return None;
        }
        let key = f.window as usize;
        let mut c = match self.canvases.remove(&key).filter(|c| (c.w, c.h) == (w, h)) {
            Some(c) => c,
            None => Canvas::new(f.window, w, h)?,
        };
        self.draw(c.pixels(), w, h, f);
        // SAFETY: dc は窓のもので、使ったあとで返す
        unsafe {
            let dc = GetDC(f.window);
            BitBlt(dc, 0, 0, w as i32, h as i32, c.dc, 0, 0, SRCCOPY);
            ReleaseDC(f.window, dc);
            GdiFlush();
        }
        let shot = f.shot.then(|| ColorImage::new([w, h], c.pixels().iter().map(|p| Color32::from_rgb((p >> 16) as u8, (p >> 8) as u8, *p as u8)).collect()));
        self.canvases.insert(key, c);
        shot
    }

    fn again(&mut self, window: Hwnd, dc: Hwnd) -> bool {
        let Some(c) = self.canvases.get(&(window as usize)) else { return false };
        // SAFETY: dc は、呼んでいる間だけ有効
        unsafe { BitBlt(dc, 0, 0, c.w as i32, c.h as i32, c.dc, 0, 0, SRCCOPY) != 0 }
    }

    fn forget(&mut self, window: Hwnd) {
        self.canvases.remove(&(window as usize));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Rect, pos2};

    fn tex() -> Tex {
        Tex { w: 2, h: 2, px: vec![Color32::WHITE, Color32::RED, Color32::GREEN, Color32::BLUE], nearest: true, repeat: false }
    }

    fn v(x: f32, y: f32, u: f32, w: f32, color: Color32) -> Vertex {
        Vertex { pos: pos2(x, y), uv: pos2(u, w), color }
    }

    /// 四角の速い道と、三角形 2 つで描いた絵が同じ
    #[test]
    fn a_rectangle_is_the_same_as_two_triangles() {
        for color in [Color32::WHITE, Color32::from_rgba_premultiplied(60, 30, 10, 128)] {
            let q = [v(1.0, 1.0, 0.0, 0.0, color), v(9.0, 1.0, 1.0, 0.0, color), v(1.0, 7.0, 0.0, 1.0, color), v(9.0, 7.0, 1.0, 1.0, color)];
            let (mut a, mut b) = (vec![0x203040u32; 100], vec![0x203040u32; 100]);
            let clip = [0, 0, 10, 10];
            rect(&mut a, 10, &tex(), clip, quad(&q, &[0, 1, 2, 2, 1, 3]).unwrap(), 1.0);
            triangle(&mut b, 10, &tex(), clip, [&q[0], &q[1], &q[2]], 1.0);
            triangle(&mut b, 10, &tex(), clip, [&q[2], &q[1], &q[3]], 1.0);
            // 2 つの三角形の境目の画素は、両方が描くことがある (不透明なら同じ。半透明では少し濃い)
            let diff = a.iter().zip(&b).filter(|(x, y)| x != y).count();
            assert!(diff <= if color == Color32::WHITE { 0 } else { 8 }, "{color:?}: {diff}");
            assert_eq!(a[0], 0x203040);
        }
    }

    #[test]
    fn colors_are_blended_and_do_not_overflow() {
        let mut d = 0x80FF40;
        over(&mut d, [255, 0, 0, 255]);
        assert_eq!(d, 0xFF0000);
        let mut d = 0xF0F0F0;
        over(&mut d, [100, 100, 100, 0]); // 加算 (アルファ 0)
        assert_eq!(d, 0xFFFFFF);
        let mut d = 0xFFFFFF;
        over(&mut d, [0, 0, 0, 128]);
        assert_eq!(d, 0x7F7F7F);
    }

    #[test]
    fn the_clip_is_kept() {
        let c = Color32::WHITE;
        let q = [v(-5.0, -5.0, 0.0, 0.0, c), v(50.0, -5.0, 0.0, 0.0, c), v(-5.0, 50.0, 0.0, 0.0, c), v(50.0, 50.0, 0.0, 0.0, c)];
        let mut px = vec![0u32; 100];
        rect(&mut px, 10, &tex(), [2, 2, 4, 4], (&q[0], &q[3]), 1.0);
        triangle(&mut px, 10, &tex(), [6, 6, 8, 8], [&q[0], &q[1], &q[2]], 1.0);
        assert_eq!(px.iter().filter(|p| **p != 0).count(), 8);
        let _ = Rect::NOTHING;
    }
}
