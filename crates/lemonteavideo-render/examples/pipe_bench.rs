//! 合成のシェーダーを作る（コンパイルする）速さを測る。配布の exe と同じ、最適化ありの形で（`cargo test` の試験は最適化なしなので、ずっと速く見える）。
//! cargo run --release --example pipe_bench
//!
//! GPU は `LEMONTEAVIDEO_COMPOSE_GPU`（名前の一部）、API は `WGPU_BACKEND`（dx12・vulkan）で選ぶ
use lemonteavideo_render::gpu::{Gpu, bench_shaders};
use std::collections::BTreeMap;

fn main() {
    let g = match Gpu::headless() {
        Ok(g) => g,
        Err(e) => return println!("GPU がない: {e:#}"),
    };
    let (each, all) = bench_shaders(&g);
    println!("{}: {}", g.name, each.iter().map(|(n, ms)| format!("{n} {ms:.0}")).collect::<Vec<_>>().join("、"));
    // 種類で分けたもの（「Decor/3」など）は、合計と一番遅いものも
    let mut group: BTreeMap<&str, (usize, f64, f64)> = BTreeMap::new();
    for (n, ms) in each.iter().filter_map(|(n, ms)| n.split_once('/').map(|x| (x.0, *ms))) {
        let e = group.entry(n).or_default();
        *e = (e.0 + 1, e.1 + ms, e.2.max(ms));
    }
    println!("種類で分けたもの: {}", group.iter().map(|(n, (c, sum, max))| format!("{n} {c} 個 合計 {sum:.0} 最大 {max:.0}")).collect::<Vec<_>>().join("、"));
    println!("1 つずつ: {} 個 {:.1} 秒、並べて: {all:.1} 秒", each.len(), each.iter().map(|x| x.1).sum::<f64>() / 1000.0);
}
