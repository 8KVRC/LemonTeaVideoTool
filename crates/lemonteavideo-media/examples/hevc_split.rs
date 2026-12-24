//! 1 本の HEVC（タイルで符号化したもの）を、タイルごとの映像トラックの MKV に切り出し、元の絵と比べる。
//!   cargo run --release -p lemonteavideo-media --example hevc_split -- <入力> <出力.mkv> [--force] [--compare N] [--band B]
//! --force: 切り出せない条件（タイルの境目をまたぐループフィルタ）でも切り出す。--compare N: 最初の N フレームを、元をデコードして
//! タイルの所を切り抜いたものと比べる（Y の最大の差と PSNR。--band B でタイルの内側の境目から B 画素を除いた値も出す）。
//! 比べるのは CPU のデコード（libavcodec）。切り出したものは LEMONTEAVIDEO_DECODE_PATH の経路で読む
use lemonteavideo_media::video::{OutFormat, VideoDecoder};
use std::path::Path;

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let input = Path::new(&a[1]);
    let output = Path::new(&a[2]);
    let force = a.iter().any(|x| x == "--force");
    let opt = |k: &str| a.iter().position(|x| x == k).and_then(|i| a.get(i + 1)).and_then(|v| v.parse::<usize>().ok());
    let compare = opt("--compare").unwrap_or(0);
    let band = opt("--band").unwrap_or(0) as u32;
    let t = std::time::Instant::now();
    let r = lemonteavideo_media::hevc_tiles::split_file_ex(input, output, force, &mut |_| {}).unwrap_or_else(|e| panic!("{e}"));
    let secs = t.elapsed().as_secs_f64();
    println!("切り出し: {}x{} タイル、全体 {}x{}、{} フレーム、{secs:.1} 秒 ({:.1} フレーム/秒)", r.cols, r.rows, r.width, r.height, r.frames, r.frames as f64 / secs);
    if r.multi_tile_slices > 0 {
        println!("  タイルを何枚も含むスライス {} 個 (規格に合わない切り出し)", r.multi_tile_slices);
    }
    for w in &r.check.warnings {
        println!("  注意: {w}");
    }
    for p in &r.check.problems {
        println!("  問題 (--force で切り出した): {p}");
    }
    if compare == 0 {
        return;
    }
    let layout = lemonteavideo_media::tiles::layout(output).expect("切り出したファイルがタイルとして読めません");
    let mut full = VideoDecoder::open_with(input, r.width, r.height, OutFormat::Yuv420p, false).unwrap();
    let mut decs: Vec<VideoDecoder> = layout.tiles.iter().map(|t| VideoDecoder::open_stream(output, Some(t.stream_index), t.width, t.height, OutFormat::Yuv420p, false, true).unwrap()).collect();
    println!("切り出したものの経路: {}", decs[0].hw_label());
    let mut worst = vec![(0u8, 0u8, f64::INFINITY); decs.len()];
    for f in 0..compare {
        let Some(ff) = full.next_frame().unwrap() else { break };
        let w = ff.width as usize;
        for (k, (d, t)) in decs.iter_mut().zip(&layout.tiles).enumerate() {
            let Some(tf) = d.next_frame().unwrap() else { panic!("タイル {k} が {f} フレームで終わりました") };
            assert!((tf.pts_secs - ff.pts_secs).abs() < 1e-3, "時刻が違う {} {}", tf.pts_secs, ff.pts_secs);
            let (mut mx, mut mx_in, mut se, mut n) = (0u8, 0u8, 0f64, 0f64);
            for y in 0..t.height {
                for x in 0..t.width {
                    let a = ff.data[(t.y + y) as usize * w + (t.x + x) as usize];
                    let b = tf.data[(y * t.width + x) as usize];
                    let dd = a.abs_diff(b);
                    mx = mx.max(dd);
                    // 内側の境目（絵の端ではない所）から band 画素の中か
                    let near = (t.x > 0 && x < band) || (t.y > 0 && y < band) || (t.x + t.width < r.width && x + band >= t.width) || (t.y + t.height < r.height && y + band >= t.height);
                    if !near {
                        mx_in = mx_in.max(dd);
                    }
                    se += (dd as f64).powi(2);
                    n += 1.0;
                }
            }
            let psnr = if se == 0.0 { f64::INFINITY } else { 10.0 * (255.0f64.powi(2) / (se / n)).log10() };
            let wk = &mut worst[k];
            *wk = (wk.0.max(mx), wk.1.max(mx_in), wk.2.min(psnr));
        }
    }
    for (k, (mx, mx_in, psnr)) in worst.iter().enumerate() {
        println!("タイル {k}: Y の最大の差 {mx} (境目の {band} 画素を除くと {mx_in})、最低の PSNR {psnr:.1} dB");
    }
}
