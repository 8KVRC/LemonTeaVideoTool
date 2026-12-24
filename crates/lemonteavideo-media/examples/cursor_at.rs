//! カーソルの確認: cargo run --release -p lemonteavideo-media --example cursor_at -- <file> <秒> [rgba|yuv] [hw]
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let t: f64 = a[2].parse().unwrap();
    let fmt = if a.get(3).map(|s| s.as_str()) == Some("yuv") { lemonteavideo_media::video::OutFormat::Yuv420p } else { lemonteavideo_media::video::OutFormat::Rgba };
    let p = std::path::Path::new(&a[1]);
    let dec = if a.get(4).is_some() { lemonteavideo_media::video::VideoDecoder::open_hw(p, 1920, 1080, fmt, true) } else { lemonteavideo_media::video::VideoDecoder::open_with(p, 1920, 1080, fmt, true) }.unwrap();
    let mut c = lemonteavideo_media::cursor::FrameCursor::new(dec);
    for dt in [0.0, 0.0167, 0.5, 1.0] {
        match c.frame_at(t + dt).unwrap() {
            Some(f) => {
                let s: u64 = f.data.iter().take(100000).map(|&b| b as u64).sum();
                println!("t={:.3} pts={:.3} {}x{} sum={s}", t + dt, f.pts_secs, f.width, f.height)
            }
            None => println!("t={:.3} None", t + dt),
        }
    }
}
