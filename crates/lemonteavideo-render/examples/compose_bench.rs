//! プレビューの合成の速さを CPU と GPU で比べる。
//! cargo run --release -p lemonteavideo-render --example compose_bench -- <proj> [幅] [開始秒] [秒数] [proxy|original]
//!
//! 一番上のタイムライン（`kind: timeline` の最初のもの）を、開始秒から 1/60 秒ずつ合成する（プレビューと同じく
//! ハードウェアデコード、既定でプロキシ）。LEMONTEAVIDEO_BENCH_GRADE=1 で、すべての映像のクリップに重いグレード（4 つのノード・クオリファイア・
//! ウィンドウ・色相のカーブ・色の管理・粒子）を付け、色拡張（RGBA32F）で測る。LEMONTEAVIDEO_BENCH_REALTIME=1 で、続けて壁時計の時刻を要求する再生の形でも測る。GPU は画面なしで装置を作り、毎フレーム完了まで待つ（読み戻しはしない）。
//! CPU・GPU それぞれの合成の間の、このプロセスのスレッドの数の最大も出す（`cpu::thread_count` を 20ms ごとに数える）。
//! 載せ分けをするときは、合成し終えたときのスレッドの載り方（前面 / 裏 / 指定なし。`cpu::census`）も出す。
//! LEMONTEAVIDEO_BENCH_ONLY=cpu|gpu で片方だけ測る。LEMONTEAVIDEO_BENCH_PREVIEW=1 で、合成するスレッドをプレビューと同じく前面に載せる（載せ分けをするときだけ）
use lemonteavideo_render::compose::Compositor;
use lemonteavideo_render::gpu::{Gpu, GpuCompositor, OutImage};
use lemonteavideo_render::timeline::TimelineView;
use std::sync::Arc;
use std::time::Instant;

/// スレッドの数を数え続け、最大を覚える（`stop` で止めて最大を返す）
struct ThreadPeak {
    peak: Arc<std::sync::atomic::AtomicUsize>,
    quit: Arc<std::sync::atomic::AtomicBool>,
    h: Option<std::thread::JoinHandle<()>>,
}

impl ThreadPeak {
    fn start() -> ThreadPeak {
        use std::sync::atomic::Ordering;
        let peak = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let quit = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (p, q) = (peak.clone(), quit.clone());
        let h = std::thread::spawn(move || {
            while !q.load(Ordering::Relaxed) {
                // 数えるスレッド自身は引く
                p.fetch_max(lemonteavideo_media::cpu::thread_count().saturating_sub(1), Ordering::Relaxed);
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        });
        ThreadPeak { peak, quit, h: Some(h) }
    }

    fn stop(mut self) -> usize {
        self.quit.store(true, std::sync::atomic::Ordering::Relaxed);
        if let Some(h) = self.h.take() {
            let _ = h.join();
        }
        self.peak.load(std::sync::atomic::Ordering::Relaxed)
    }
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    if std::env::var("LEMONTEAVIDEO_BENCH_PREVIEW").as_deref() == Ok("1") {
        lemonteavideo_media::cpu::place_thread(lemonteavideo_media::cpu::Work::Foreground);
    }
    // 画面と同じく、最初に内蔵 GPU かを調べてデコードの経路の選び方に知らせる（内蔵 GPU なら、自動では D3D12VA・Vulkan を使わない）。
    // 以前は GPU の装置を作る（CPU の合成のあと）まで知らせていなかったので、CPU の合成の計測だけ、画面では選ばない
    // 「UHD 630 の D3D12VA で 8K を 4 本」で読んで、極端に遅くなったり（0.7 fps）止まったりしていた
    Gpu::note_integrated();
    let only = std::env::var("LEMONTEAVIDEO_BENCH_ONLY").unwrap_or_default();
    println!("載せ分け {} / 始める前のスレッド {} 本", if lemonteavideo_media::cpu::placement_on() { "する" } else { "しない" }, lemonteavideo_media::cpu::thread_count());
    let mut proj = lemonteavideo_core::io::load(std::path::Path::new(&a[1])).unwrap().0;
    let grade = std::env::var("LEMONTEAVIDEO_BENCH_GRADE").as_deref() == Ok("1");
    if grade {
        use lemonteavideo_core::color::*;
        use lemonteavideo_core::ColorCorrection as CC;
        let g = CC {
            contrast: 10.0,
            wheels: ColorWheels { gamma: Wheel { cb: -10.0, cr: 10.0, luma: 5.0 }, ..Default::default() },
            log: LogWheels { shadow: Wheel { cb: 10.0, cr: 0.0, luma: 0.0 }, ..Default::default() },
            hue_curves: HueCurves { hue_sat: vec![[0.0, 0.5], [0.4, 0.7]], ..Default::default() },
            nodes: vec![
                CC { saturation: -30.0, qualifier: Some(Qualifier::default()), ..Default::default() },
                CC { offset: Wheel { luma: -20.0, ..Default::default() }, windows: vec![Window { invert: true, softness: 0.1, ..Default::default() }], ..Default::default() },
                CC { mode: NodeMode::Parallel, offset: Wheel { cb: 20.0, ..Default::default() }, windows: vec![Window { shape: WindowShape::Polygon, points: vec![[0.1, 0.1], [0.9, 0.1], [0.5, 0.4]], ..Default::default() }], ..Default::default() },
            ],
            input: InputSpace::Slog3Sgamut3Cine,
            grain: Some(Grain::default()),
            ..Default::default()
        };
        for s in &mut proj.sequences {
            s.settings.color_extended = true;
            for t in &mut s.tracks {
                if t.kind == lemonteavideo_core::TrackKind::Video {
                    for c in &mut t.clips {
                        c.color = Some(g.clone());
                    }
                }
            }
        }
        println!("重いグレードを付けて測ります");
    }
    let p = Arc::new(proj);
    let w: u32 = a.get(2).and_then(|v| v.parse().ok()).unwrap_or(1920);
    let t0: f64 = a.get(3).and_then(|v| v.parse().ok()).unwrap_or(0.0);
    let secs: f64 = a.get(4).and_then(|v| v.parse().ok()).unwrap_or(5.0);
    let use_proxy = a.get(5).map(|v| v != "original").unwrap_or(true);
    let seq = p.sequences.iter().find(|s| s.kind == lemonteavideo_core::SequenceKind::Timeline).expect("タイムラインがありません").clone();
    let view = TimelineView::new(&p, &seq.id).unwrap();
    let st = &seq.settings;
    let h = ((w as u64 * st.height as u64 / st.width.max(1) as u64) as u32) & !1;
    let n = (secs * 60.0) as usize;
    let res = |p: &Arc<lemonteavideo_core::Project>| {
        let p = p.clone();
        Box::new(move |id: &str| lemonteavideo_render::media_path(&p, id, use_proxy)) as lemonteavideo_render::compose::Resolver
    };
    println!("{} {w}x{h} {t0}〜{} 秒 ({n} フレーム) {}", seq.name, t0 + secs, if use_proxy { "プロキシ" } else { "元素材" });

    if only != "gpu" {
        let peak = ThreadPeak::start();
        let mut cpu = Compositor::new(w, h, st.width, true, res(&p)).with_color(st.color_space);
        let n_cpu = if grade { n.min(30) } else { n };
        let mut buf = Vec::new();
        let s = Instant::now();
        for i in 0..n_cpu {
            cpu.render_rgba(&view.frame_at(t0 + i as f64 / 60.0), &mut buf).unwrap();
        }
        let e = s.elapsed().as_secs_f64();
        println!("CPU ({n_cpu} フレーム): {:.1} fps ({:.1} ms/フレーム) 計測 デコード {:.2}s 描画 {:.2}s 合成 {:.2}s", n_cpu as f64 / e, e * 1000.0 / n_cpu as f64, cpu.prof[0], cpu.prof[1], cpu.prof[2]);
        if lemonteavideo_media::cpu::placement_on() {
            println!("CPU の合成のあとの載り方: {:?}", lemonteavideo_media::cpu::census());
        }
        drop(cpu);
        println!("CPU の合成の間のスレッドの数 (最大): {}", peak.stop());
    }
    if only == "cpu" {
        return;
    }

    let gpu = match Gpu::headless() {
        Ok(g) => g,
        Err(e) => return println!("GPU: 使えません ({e:#})"),
    };
    let peak = ThreadPeak::start();
    let mut gc = GpuCompositor::new(gpu.clone(), w, h, st.width, true, res(&p)).unwrap().with_color(st.color_space).with_extended(grade).unwrap();
    let out = OutImage::new(&gpu, w, h);
    let s = Instant::now();
    for i in 0..n {
        gc.render_to(&view.frame_at(t0 + i as f64 / 60.0), &out, true).unwrap();
    }
    let e = s.elapsed().as_secs_f64();
    if std::env::var("LEMONTEAVIDEO_BENCH_REALTIME").as_deref() == Ok("1") {
        // 再生と同じく壁時計の時刻を要求する（遅れたらその分先の時刻へ飛ぶ）。届いたコマ/秒と、1 枚の時間の最大
        let s = Instant::now();
        let (mut k, mut worst, mut last) = (0usize, 0.0f64, f64::NAN);
        while s.elapsed().as_secs_f64() < secs {
            let t = t0 + secs + (s.elapsed().as_secs_f64() * 60.0).floor() / 60.0;
            if t == last {
                std::thread::sleep(std::time::Duration::from_millis(1));
                continue;
            }
            last = t;
            let f = Instant::now();
            gc.render_to(&view.frame_at(t), &out, true).unwrap();
            worst = worst.max(f.elapsed().as_secs_f64());
            k += 1;
        }
        println!("GPU 壁時計で再生: {:.1} コマ/秒 (1 枚の最大 {:.0} ms)", k as f64 / secs, worst * 1000.0);
    }
    println!("GPU ({}): {:.1} fps ({:.1} ms/フレーム) 計測 うちデコードと送る {:.2}s 合成全体 {:.2}s 完了待ち {:.2}s", gpu.name, n as f64 / e, e * 1000.0 / n as f64, gc.prof[0], gc.prof[1], gc.prof[2]);
    if lemonteavideo_media::cpu::placement_on() {
        println!("GPU の合成のあとの載り方: {:?}", lemonteavideo_media::cpu::census());
    }
    drop(gc);
    println!("GPU の合成の間のスレッドの数 (最大): {}", peak.stop());
}
