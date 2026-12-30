//! アニメーション（ベクター）を描く速さ: 見本（動く全画面の絵）と、手描きの線の多い絵を、いくつかの大きさで描く。
//! `cargo run --release --workspace --example animation_speed [スレッドの数]`

use lemonteavideo_core::animation::{AnimLayer, Animation, Cel, Item, PathData, Points, Rgba, Seg, Shape, Symbol};
use lemonteavideo_core::{Project, SequenceSettings};
use lemonteavideo_render::vector::Painter;
use std::time::Instant;

/// 手描きらしい線 `lines` 本と、塗り `fills` 個の 1 枚
fn drawn(lines: usize, fills: usize) -> Animation {
    let mut n = 88172645463325252u64;
    let mut r = move || {
        n ^= n << 13;
        n ^= n >> 7;
        n ^= n << 17;
        (n >> 40) as f64 / (1u64 << 24) as f64
    };
    let mut items = Vec::new();
    for _ in 0..fills {
        let (cx, cy, s) = (384.0 + 1152.0 * r(), 216.0 + 648.0 * r(), 60.0 + 200.0 * r());
        let p: Vec<[f32; 2]> = (0..24).map(|i| { let a = i as f64 / 24.0 * std::f64::consts::TAU; let q = s * (0.7 + 0.5 * r()); [(cx + a.cos() * q) as f32, (cy + a.sin() * q) as f32] }).collect();
        let mut d = PathData::default();
        d.push(Seg::Move(p[0]));
        p[1..].as_chunks::<3>().0.iter().for_each(|c| d.push(Seg::Cubic(c[0], c[1], c[2])));
        d.push(Seg::Close);
        let color = Rgba([(r() * 255.0) as u8, (r() * 255.0) as u8, (r() * 255.0) as u8, 255]);
        items.push(Item::new(Shape::Path { d, fill: Some(lemonteavideo_core::animation::Paint::Color(color)), line: None, rule: Default::default() }));
    }
    for _ in 0..lines {
        let (mut x, mut y, mut a) = (r() * 1920.0, r() * 1080.0, r() * std::f64::consts::TAU);
        let points = Points::new((0..40).map(|i| {
            a += (r() - 0.5) * 0.7;
            x += a.cos() * 12.0;
            y += a.sin() * 12.0;
            [x, y, 0.2 + (i as f64 / 39.0 * std::f64::consts::PI).sin()]
        }));
        items.push(Item::new(Shape::Stroke { points, size: 6.0, color: Rgba([26, 33, 69, 255]) }));
    }
    let l = AnimLayer { cels: vec![Cel::new(0, items)], ..AnimLayer::new("l", "") };
    Animation { id: "a".into(), name: String::new(), kind: Default::default(), width: 1920, height: 1080, frame_rate: Animation::default_rate(), timeline_id: None, root: "r".into(), symbols: vec![Symbol::new("r", "", 96, vec![l])], extra: Default::default() }
}

fn main() {
    let threads = std::env::args().nth(1).and_then(|a| a.parse().ok()).unwrap_or(0);
    rayon::ThreadPoolBuilder::new().num_threads(threads).build_global().unwrap();
    println!("{} スレッド", rayon::current_num_threads());
    let lemon: Animation = serde_json::from_str(include_str!("../../lemonteavideo-core/tests/fixtures/animation/lemon.json")).unwrap();
    let p = Project::new("t", SequenceSettings::default());
    let mut painter = Painter::new(Box::new(|_| None));
    for (name, a) in [("見本 (レモン)", lemon), ("線 300 本 + 塗り 40", drawn(300, 40)), ("線 1000 本 + 塗り 100", drawn(1000, 100))] {
        for w in [1920u32, 3840, 7680] {
            let (h, k) = (w * 9 / 16, w as f64 / 1920.0);
            let mut t = Vec::new();
            for i in 0..12 {
                let s = a.scene(i as f64 * 7.3);
                let t0 = Instant::now();
                std::hint::black_box(painter.draw_raw(&p, &s, &[k, 0.0, 0.0, k, 0.0, 0.0], w, h).unwrap());
                t.push(t0.elapsed().as_secs_f64() * 1000.0);
            }
            t.sort_by(f64::total_cmp);
            println!("{name} {w}x{h}: 中央 {:.1} ms (最小 {:.1})", t[6], t[0]);
        }
    }
}
