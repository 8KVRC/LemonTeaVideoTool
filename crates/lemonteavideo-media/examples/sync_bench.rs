//! 音声での同期（ファイル全体を読む）の速さを、読み方を変えて比べる（HDD の調査用）:
//! cargo run --release -p lemonteavideo-media --example sync_bench -- <auto|one_at_a_time|parallel> <file>...
use lemonteavideo_media::drive_queue::{self, ReadMode};

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    drive_queue::set_mode(ReadMode::from_str(&a[0]));
    let files: Vec<std::path::PathBuf> = a[1..].iter().map(Into::into).collect();
    let bytes: u64 = files.iter().filter_map(|f| std::fs::metadata(f).ok()).map(|m| m.len()).sum();
    println!("{:?} HDD: {:?} {:.1} GB", drive_queue::mode(), drive_queue::is_hdd(&files[0]), bytes as f64 / 1e9);
    let t = std::time::Instant::now();
    let r = lemonteavideo_media::autosync::sync_files(&files, 0).unwrap();
    let s = t.elapsed().as_secs_f64();
    for (f, o) in files.iter().zip(&r) {
        println!("  {} {:+.3} 秒 (信頼度 {:.2})", f.file_name().unwrap().to_string_lossy(), o.offset_secs, o.confidence);
    }
    println!("合計 {s:.1} 秒 ({:.0} MB/s)", bytes as f64 / 1e6 / s);
}
