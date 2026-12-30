//! タイルの素材（16K など）を GPU の合成で読む速さを、CUDA と共有した画像で GPU の上で組む経路（方法 B。`gpu_share`）と
//! 今までの経路（CPU でつなぐ）で比べる。
//! cargo run --release -p lemonteavideo-render --example share_bench -- <素材> [幅] [高さ] [フレーム数] [preview|yuv|yuvq] [on|off|both]
//!
//! 全画面に素材を 1 本置いたタイムラインを、頭から 1 フレームずつ合成する。preview は画面と同じく RGBA8 の画像に描いて完了を待つ
//! （読み戻さない）、yuv は YUV にして 1 枚ずつ読み戻す（全画面の 1 本なので高速経路）、yuvq は書き出しと同じく読み戻しを別のスレッドで
//! 行い、次のフレームの合成と重ねる（`render_yuv_deferred`）。
//! 10 ビットで測るときは LEMONTEAVIDEO_BENCH_DEPTH=10
use lemonteavideo_render::gpu::{Gpu, GpuCompositor, OutImage};
use lemonteavideo_render::timeline::{Layer, LayerContent, TrackFrame};
use std::path::PathBuf;
use std::time::Instant;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let path = PathBuf::from(args.get(1).expect("素材のパス"));
    let w: u32 = args.get(2).and_then(|v| v.parse().ok()).unwrap_or(16384);
    let h: u32 = args.get(3).and_then(|v| v.parse().ok()).unwrap_or(12288);
    let n: u32 = args.get(4).and_then(|v| v.parse().ok()).unwrap_or(120);
    let mode = args.get(5).cloned().unwrap_or_else(|| "preview".into());
    let which = args.get(6).cloned().unwrap_or_else(|| "both".into());
    let deep = std::env::var("LEMONTEAVIDEO_BENCH_DEPTH").is_ok_and(|v| v.trim() == "10");
    let fps = lemonteavideo_media::probe::probe(&path).ok().and_then(|p| p.video.map(|v| v.frame_rate.as_f64())).filter(|f| *f > 0.0).unwrap_or(30.0);
    let g = Gpu::headless().expect("GPU");
    println!("{} {w}x{h} {n} フレーム {mode} ({}、{fps:.3} コマ/秒、共有の置き場 {})", path.display(), g.name, if g.shared_sink().is_some() { "あり" } else { "なし" });
    let runs: Vec<bool> = match which.as_str() {
        "on" => vec![true],
        "off" => vec![false],
        _ => vec![true, false],
    };
    for share in runs {
        let p2 = path.clone();
        let mut c = GpuCompositor::new(g.clone(), w, h, w, true, Box::new(move |_| Some(p2.clone())))
            .unwrap()
            .with_depth(if deep { lemonteavideo_core::BitDepth::Ten } else { lemonteavideo_core::BitDepth::Eight })
            .with_gpu_share(share);
        let out = OutImage::new(&g, w, h);
        let mut buf = Vec::new();
        let frame = |i: u32| {
            vec![TrackFrame {
                track_id: "t".into(),
                layers: vec![Layer {
                    content: LayerContent::Media { media_id: "v".into(), time: i as f64 / fps, still: false, native: 1.0 },
                    transform: None,
                    weight: 1.0,
                    clip_id: String::new(),
                    region: None,
                    push: 0.0,
                    over: None,
                    reveal: Vec::new(), own: None,
                    color: None,
                    key: None,
                    grade_ctx: Default::default(),
                    plugins: Vec::new(),
                    fx: Vec::new(),
                    blend: Default::default(),
                    local: 0.0,
                }],
                matte: None,
            }]
        };
        // yuvq: 書き出しの書き込みのスレッドの代わり（読み戻して、入れ物を返す）
        let (to_reader, from_main) = std::sync::mpsc::sync_channel::<(Option<lemonteavideo_render::gpu::PendingYuv>, Vec<u8>)>(3);
        let (to_main, recycled) = std::sync::mpsc::channel::<Vec<u8>>();
        let reader = std::thread::spawn(move || {
            for (p, mut b) in from_main {
                if let Some(p) = p {
                    b.clear();
                    p.resolve(&mut b).unwrap();
                }
                let _ = to_main.send(b);
            }
        });
        // 1 枚目（デコーダーを開く・パイプラインを作る）は数えない
        let render = |c: &mut GpuCompositor, buf: &mut Vec<u8>, i: u32| {
            if mode == "yuv" {
                c.render_yuv(&frame(i), buf).unwrap();
            } else if mode == "yuvq" {
                let mut b = recycled.try_recv().unwrap_or_default();
                let p = c.render_yuv_deferred(&frame(i), &mut b).unwrap();
                to_reader.send((p, b)).unwrap();
            } else {
                c.render_to(&frame(i), &out, true).unwrap();
            }
        };
        render(&mut c, &mut buf, 0);
        let t0 = Instant::now();
        for i in 1..n {
            render(&mut c, &mut buf, i);
        }
        drop(to_reader);
        reader.join().unwrap();
        let dt = t0.elapsed().as_secs_f64();
        println!(
            "  共有 {}: {:.1} コマ/秒 ({:.1} ms/コマ)、共有の画像を読んだ {} / {} 枚、高速経路 {}、計測 (デコードして送る / 命令 / 完了待ち / 読み戻し) {:.2?} 秒",
            if share { "あり" } else { "なし" },
            (n - 1) as f64 / dt,
            dt * 1000.0 / (n - 1) as f64,
            c.shared_frames(),
            n,
            c.fast_frames,
            c.prof
        );
    }
}
