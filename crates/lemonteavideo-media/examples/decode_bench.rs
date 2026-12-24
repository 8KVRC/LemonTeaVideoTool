//! 映像デコード速度の計測: cargo run --release -p lemonteavideo-media --example decode_bench -- <file> [幅] [高さ] [rgba|yuv] [フレーム数] [同時に読む本数]
//!
//! 経路は設定（環境変数 LEMONTEAVIDEO_DECODE_PATH で上書きできる）に従う。最後に、使った経路・GPU で処理した枚数・
//! フレームの時刻が飛んだり重なったりしていないか（途中で CPU に開き直したときの確認）を表示する。
//! 同時に読む本数を 2 以上にすると、同じファイルを別々のデコーダーで並べて読み（マルチカメラのタイルの代わり）、合計の fps を出す。
//! LEMONTEAVIDEO_BENCH_CPUS=background|foreground で、このプロセスをその集合に載せる（裏の仕事の代わりにするとき）。
//! CPU でのデコードのスレッドの数は LEMONTEAVIDEO_DECODE_THREADS（0 = FFmpeg の自動）・LEMONTEAVIDEO_CPU_POLICY=off で変えられる
//! 同時に読むときは、本ごとに全フレームの中身の要約（FNV-1a）と、デコーダーを開くまでの時間を出す（同じファイルなので、全部同じ要約なら絵は正しい）。
//! LEMONTEAVIDEO_BENCH_SERIAL=1 で、1 本のスレッドで本ごとに 1 フレームずつ交互に読む（プレビューの合成と同じ形）。
//! LEMONTEAVIDEO_BENCH_FILES=a;b;c で、本ごとに別のファイルを読む（足りない分はくり返す。複数のトラックの代わり）
//! LEMONTEAVIDEO_BENCH_NOHASH=1 で中身の要約を計算しない（16K のような大きなフレームは要約の計算の方が遅いので）。
//! タイルの素材（`tiles`）は 1 本としてタイルごとのデコーダーで読む（経路の表示に「× 4 本 (2x2 タイル ...)」と出る）
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let p = a[1].clone();
    let w = a.get(2).and_then(|v| v.parse().ok()).unwrap_or(1920);
    let h = a.get(3).and_then(|v| v.parse().ok()).unwrap_or(1080);
    let fmt = if a.get(4).map(|s| s.as_str()) == Some("rgba") { lemonteavideo_media::video::OutFormat::Rgba } else { lemonteavideo_media::video::OutFormat::Yuv420p };
    let max: usize = a.get(5).and_then(|v| v.parse().ok()).unwrap_or(300);
    let streams: usize = a.get(6).and_then(|v| v.parse().ok()).unwrap_or(1).max(1);
    if let Some(w) = lemonteavideo_media::cpu::place_this_process_from_env() {
        println!("このプロセスを {w:?} の集合に載せる (LEMONTEAVIDEO_BENCH_CPUS)");
    }
    println!("CPU デコードのスレッド {} 本/デコーダー (0 = 自動) / 同時に {streams} 本", lemonteavideo_media::cpu::decode_threads());
    let t = std::time::Instant::now();
    let nohash = std::env::var("LEMONTEAVIDEO_BENCH_NOHASH").as_deref() == Ok("1");
    let files: Vec<String> = std::env::var("LEMONTEAVIDEO_BENCH_FILES").ok().map(|v| v.split(';').filter(|s| !s.is_empty()).map(String::from).collect()).unwrap_or_default();

    if std::env::var("LEMONTEAVIDEO_BENCH_SERIAL").as_deref() == Ok("1") {
        // 1 本のスレッドで、本ごとに 1 フレームずつ交互に読む（プレビューの合成が層を順に読むのと同じ形）
        let mut ds: Vec<_> = (0..streams)
            .map(|si| {
                let p = if files.is_empty() { p.clone() } else { files[si % files.len()].clone() };
                lemonteavideo_media::video::VideoDecoder::open_hw(std::path::Path::new(&p), w, h, fmt, true).unwrap()
            })
            .collect();
        let t = std::time::Instant::now();
        let mut n = 0;
        'outer: for _ in 0..max {
            for d in ds.iter_mut() {
                if d.next_frame().unwrap().is_none() {
                    break 'outer;
                }
                n += 1;
            }
        }
        println!("1 本のスレッドで {streams} 本を交互に: 合計 {n} frames {:.1} fps (1 本あたり {:.1} fps)", n as f64 / t.elapsed().as_secs_f64(), n as f64 / streams as f64 / t.elapsed().as_secs_f64());
        return;
    }
    let hs: Vec<_> = (0..streams)
        .map(|si| {
            let p = if files.is_empty() { p.clone() } else { files[si % files.len()].clone() };
            std::thread::spawn(move || {
                // LEMONTEAVIDEO_BENCH_THREAD=foreground|background: デコーダーを開くスレッドを載せる（FFmpeg のフレームスレッドも同じ集合に載る。載せ分けをするときだけ）
                match std::env::var("LEMONTEAVIDEO_BENCH_THREAD").as_deref() {
                    Ok("foreground") => lemonteavideo_media::cpu::place_thread(lemonteavideo_media::cpu::Work::Foreground),
                    Ok("background") => lemonteavideo_media::cpu::place_thread(lemonteavideo_media::cpu::Work::Background),
                    _ => {}
                }
                let t_open = std::time::Instant::now();
                let mut d = lemonteavideo_media::video::VideoDecoder::open_hw(std::path::Path::new(&p), w, h, fmt, true).unwrap();
                let open_ms = t_open.elapsed().as_secs_f64() * 1000.0;
                if si == 0 {
                    println!("経路 {} {:?} (設定 {})", d.hw_label(), fmt, lemonteavideo_media::hw::path().label());
                }
                let t = std::time::Instant::now();
                let mut n = 0;
                let mut ts = Vec::new();
                let mut hash: u64 = 0xcbf29ce484222325;
                while let Some(f) = d.next_frame().unwrap() {
                    n += 1;
                    if n == 1 && si == 0 {
                        println!("first frame {}x{} {} bytes pts {}", f.width, f.height, f.data.len(), f.pts_secs);
                    }
                    ts.push(f.pts_secs);
                    if !nohash {
                        // 8 バイトずつ（1 バイトずつでは 960x540 でも 1 フレーム 0.7 ms かかり、測る速さが 1 割ほど下がる）
                        let c = f.data.chunks_exact(8);
                        let rest = c.remainder().iter().fold(0u64, |a, b| a << 8 | *b as u64);
                        for v in c.map(|v| u64::from_le_bytes(v.try_into().unwrap())).chain([rest]) {
                            hash = (hash ^ v).wrapping_mul(0x100000001b3).rotate_left(23);
                        }
                    }
                    if n >= max {
                        break;
                    }
                }
                let fps = n as f64 / t.elapsed().as_secs_f64();
                let step = 1.0 / d.fps.max(1.0);
                let bad = ts.windows(2).filter(|w| ((w[1] - w[0]) - step).abs() > step * 0.25).count();
                if streams == 1 {
                    println!("{n} frames {fps:.1} fps 要約 {hash:016x}");
                    println!("最後の経路 {} / GPU で処理 {} 枚 / 時刻の飛び・重なり {}", d.hw_label(), d.hw_frames, if bad == 0 { "なし".to_string() } else { format!("{bad} か所") });
                }
                if streams > 1 {
                    println!("  {si}: {n} frames {fps:.1} fps 開く {open_ms:.0} ms 経路 {} GPU {} 枚 飛び {bad} 要約 {hash:016x} {}", d.hw_label(), d.hw_frames, std::path::Path::new(&p).file_name().map(|s| s.to_string_lossy()).unwrap_or_default());
                }
                (n, fps)
            })
        })
        .collect();
    let r: Vec<(usize, f64)> = hs.into_iter().map(|h| h.join().unwrap()).collect();
    if streams > 1 {
        let total: usize = r.iter().map(|x| x.0).sum();
        let min = r.iter().map(|x| x.1).fold(f64::INFINITY, f64::min);
        println!("{streams} 本で合計 {total} frames {:.1} fps (1 本あたり 一番遅いもの {min:.1} fps)", total as f64 / t.elapsed().as_secs_f64());
    }
}
