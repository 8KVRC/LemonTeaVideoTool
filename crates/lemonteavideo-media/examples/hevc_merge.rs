//! タイルごとの HEVC（NVENC などで別に符号化したもの）を、1 本のタイル付きの HEVC につなぎ、確かめる。
//!   cargo run --release -p lemonteavideo-media --example hevc_merge -- <出力> <タイル 1> <タイル 2> ... [--grid CxR] [--compare N] [--roundtrip <切り出し.mkv>]
//! --compare N: つないだ 1 本を CPU（libavcodec）で 1 枚の絵として読み、タイルごとのファイル（CPU）と比べる（Y の差。
//!   差のある画素が、タイルの内側の境目からどれだけ離れているかの分布も出す）。
//! --roundtrip <切り出し.mkv>: つないだ 1 本を `split_file` でタイルに戻して、LEMONTEAVIDEO_DECODE_PATH の経路（既定は GPU）で読み、
//!   元のタイルのファイル（CPU）と比べる（一致するはず）
use lemonteavideo_media::video::{OutFormat, VideoDecoder};
use std::path::{Path, PathBuf};

const BINS: [u32; 8] = [8, 16, 32, 64, 128, 256, 512, u32::MAX];

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let opt = |k: &str| a.iter().position(|x| x == k).and_then(|i| a.get(i + 1)).cloned();
    let output = PathBuf::from(&a[1]);
    let mut inputs = Vec::new();
    let mut i = 2;
    while i < a.len() {
        if a[i].starts_with("--") {
            i += 2;
            continue;
        }
        inputs.push(PathBuf::from(&a[i]));
        i += 1;
    }
    let grid = opt("--grid").map(|g| {
        let (c, r) = g.split_once('x').expect("--grid は 2x2 の形式");
        (c.parse().unwrap(), r.parse().unwrap())
    });
    let compare: usize = opt("--compare").and_then(|v| v.parse().ok()).unwrap_or(0);
    let roundtrip = opt("--roundtrip").map(PathBuf::from);
    let t = std::time::Instant::now();
    let r = lemonteavideo_media::hevc_tiles::merge_file(&inputs, grid, &output, &mut |_| {}).unwrap_or_else(|e| panic!("{e}"));
    let secs = t.elapsed().as_secs_f64();
    println!("つなぎ: {}x{} タイル、全体 {}x{}、{} フレーム、{secs:.1} 秒 ({:.1} フレーム/秒)", r.cols, r.rows, r.width, r.height, r.frames, r.frames as f64 / secs);
    for w in &r.warnings {
        println!("  注意: {w}");
    }
    let m = {
        // タイルの位置（つないだときと同じ計算）
        let ps: Vec<_> = inputs
            .iter()
            .map(|p| {
                let mut d = VideoDecoder::open_with(p, 1 << 15, 1 << 15, OutFormat::Yuv420p, false).unwrap();
                let f = d.next_frame().unwrap().unwrap();
                (f.width, f.height)
            })
            .collect();
        ps
    };
    if compare > 0 {
        compare_whole(&output, &inputs, &m, r.cols, r.width, r.height, compare);
    }
    if let Some(rt) = roundtrip {
        let t = std::time::Instant::now();
        let s = lemonteavideo_media::hevc_tiles::split_file(&output, &rt, &mut |_| {}).unwrap_or_else(|e| panic!("{e}"));
        println!("切り出し: {} フレーム、{:.1} 秒", s.frames, t.elapsed().as_secs_f64());
        let layout = lemonteavideo_media::tiles::layout(&rt).expect("切り出したファイルがタイルとして読めません");
        let n = if compare > 0 { compare } else { usize::MAX };
        for (k, (t, inp)) in layout.tiles.iter().zip(&inputs).enumerate() {
            let mut a = VideoDecoder::open_stream(&rt, Some(t.stream_index), t.width, t.height, OutFormat::Yuv420p, false, true).unwrap();
            let mut b = VideoDecoder::open_with(inp, t.width, t.height, OutFormat::Yuv420p, false).unwrap();
            let (mut frames, mut diff_frames, mut mx) = (0, 0, 0u8);
            while frames < n {
                let (Some(fa), Some(fb)) = (a.next_frame().unwrap(), b.next_frame().unwrap()) else { break };
                let d = fa.data.iter().zip(&fb.data).map(|(x, y)| x.abs_diff(*y)).max().unwrap_or(0);
                if d > 0 || fa.data.len() != fb.data.len() {
                    diff_frames += 1;
                }
                mx = mx.max(d);
                frames += 1;
            }
            println!("タイル {k} を戻したもの ({}): {frames} フレーム、違うフレーム {diff_frames} (Y・U・V の最大の差 {mx})", a.hw_label());
        }
    }
}

/// つないだ 1 本（CPU）とタイルごとのファイル（CPU）を比べる
fn compare_whole(merged: &Path, inputs: &[PathBuf], sizes: &[(u32, u32)], cols: u32, w: u32, h: u32, n: usize) {
    let mut full = VideoDecoder::open_with(merged, w, h, OutFormat::Yuv420p, false).unwrap();
    println!("全体の経路: {}", full.hw_label());
    let mut decs: Vec<VideoDecoder> = inputs.iter().zip(sizes).map(|(p, &(tw, th))| VideoDecoder::open_with(p, tw, th, OutFormat::Yuv420p, false).unwrap()).collect();
    // タイルの位置
    let mut pos = Vec::new();
    let rows = sizes.len() as u32 / cols;
    let mut y = 0;
    for r in 0..rows {
        let mut x = 0;
        for c in 0..cols {
            let (tw, th) = sizes[(r * cols + c) as usize];
            pos.push((x, y, tw, th));
            x += tw;
        }
        y += sizes[(r * cols) as usize].1;
    }
    let mut hist_all = [0u64; BINS.len()];
    let mut worst_psnr = f64::INFINITY;
    let mut far_max = 0u32;
    for f in 0..n {
        let Some(ff) = full.next_frame().unwrap() else { break };
        let tiles: Vec<_> = decs.iter_mut().map(|d| d.next_frame().unwrap().expect("タイルが先に終わりました")).collect();
        let fw = ff.width as usize;
        let results: Vec<(f64, u64, u8, [u64; BINS.len()], u32)> = std::thread::scope(|s| {
            let hs: Vec<_> = tiles
                .iter()
                .zip(&pos)
                .map(|(tf, &(tx, ty, tw, th))| {
                    let ff = &ff;
                    s.spawn(move || {
                        let (mut se, mut cnt, mut mx, mut hist, mut far) = (0f64, 0u64, 0u8, [0u64; BINS.len()], 0u32);
                        for y in 0..th {
                            let row_a = &ff.data[(ty + y) as usize * fw + tx as usize..][..tw as usize];
                            let row_b = &tf.data[(y * tw) as usize..][..tw as usize];
                            for x in 0..tw {
                                let d = row_a[x as usize].abs_diff(row_b[x as usize]);
                                if d == 0 {
                                    continue;
                                }
                                se += (d as f64).powi(2);
                                cnt += 1;
                                mx = mx.max(d);
                                // 内側の境目（絵の端ではない辺）までの距離
                                let mut dist = u32::MAX;
                                if tx > 0 {
                                    dist = dist.min(x);
                                }
                                if ty > 0 {
                                    dist = dist.min(y);
                                }
                                if tx + tw < ff.width {
                                    dist = dist.min(tw - 1 - x);
                                }
                                if ty + th < ff.height {
                                    dist = dist.min(th - 1 - y);
                                }
                                far = far.max(if dist == u32::MAX { 0 } else { dist });
                                let b = BINS.iter().position(|&e| dist < e).unwrap();
                                hist[b] += 1;
                            }
                        }
                        (se, cnt, mx, hist, far)
                    })
                })
                .collect();
            hs.into_iter().map(|h| h.join().unwrap()).collect()
        });
        let total_px = (ff.width as f64) * (ff.height as f64);
        let se: f64 = results.iter().map(|r| r.0).sum();
        let cnt: u64 = results.iter().map(|r| r.1).sum();
        let mx = results.iter().map(|r| r.2).max().unwrap();
        let far = results.iter().map(|r| r.4).max().unwrap();
        let psnr = if se == 0.0 { f64::INFINITY } else { 10.0 * (255.0f64.powi(2) / (se / total_px)).log10() };
        for r in &results {
            for (k, v) in r.3.iter().enumerate() {
                hist_all[k] += v;
            }
        }
        worst_psnr = worst_psnr.min(psnr);
        far_max = far_max.max(far);
        println!("  フレーム {f:4}: PSNR {psnr:6.2} dB、違う画素 {:.4}% ({cnt})、最大の差 {mx}、境目から最も遠い違い {far} 画素", cnt as f64 * 100.0 / total_px);
    }
    let all: u64 = hist_all.iter().sum();
    println!("全体: 最低の PSNR {worst_psnr:.2} dB、境目から最も遠い違い {far_max} 画素");
    let mut lo = 0;
    for (k, &e) in BINS.iter().enumerate() {
        let label = if e == u32::MAX { format!("{lo}〜") } else { format!("{lo}〜{}", e - 1) };
        println!("  境目からの距離 {label:>10} 画素: {:6.2}% ({})", if all > 0 { hist_all[k] as f64 * 100.0 / all as f64 } else { 0.0 }, hist_all[k]);
        lo = e;
    }
}
