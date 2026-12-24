//! 波形解析の速度: cargo run --release -p lemonteavideo-media --example peaks_bench -- <file>
fn main() {
    let p = std::env::args().nth(1).unwrap();
    let t = std::time::Instant::now();
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let mut last = 0.0;
    let r = lemonteavideo_media::peaks::peaks_of(std::path::Path::new(&p), None, &cancel, &mut |s| {
        if s - last >= 600.0 {
            last = s;
            println!("  {:.0} 分 ({:.1} 秒経過)", s / 60.0, t.elapsed().as_secs_f64());
        }
    });
    match r {
        Ok(pk) => println!("{} 区間 ({:.0} 秒分) {:.1} 秒", pk.data.len(), pk.duration(), t.elapsed().as_secs_f64()),
        Err(e) => println!("失敗: {e}"),
    }
}
