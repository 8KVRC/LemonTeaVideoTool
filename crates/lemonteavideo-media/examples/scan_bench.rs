//! 素材を読む処理（波形・同期と同じ読み込み口 `bulk_io::open_scan`）を、複数ファイル同時に動かしたときの速さ（HDD の調査用）:
//! cargo run --release -p lemonteavideo-media --example scan_bench -- <auto|one_at_a_time|parallel> <開始秒> <秒数 (0 なら最後まで)> <file>...
use lemonteavideo_media::drive_queue::{self, ReadMode};
use std::sync::atomic::AtomicBool;

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    drive_queue::set_mode(ReadMode::from_str(&a[0]));
    let start: f64 = a[1].parse().unwrap();
    let dur: f64 = a[2].parse().unwrap();
    let files: Vec<std::path::PathBuf> = a[3..].iter().map(Into::into).collect();
    for f in &files {
        println!("  {} 音声の割合 {:?}", f.file_name().unwrap().to_string_lossy(), lemonteavideo_media::bulk_io::audio_share_of(f, None));
    }
    let t = std::time::Instant::now();
    let cancel = AtomicBool::new(false);
    std::thread::scope(|sc| {
        for f in &files {
            let (t, cancel) = (&t, &cancel);
            sc.spawn(move || {
                let mut n = 0usize;
                lemonteavideo_media::audio::decode_mono_scan(f, None, 8000, start, (dur > 0.0).then_some(dur), cancel, |s| {
                    n += s.len();
                    true
                })
                .unwrap();
                println!("  {} {:.0} 秒分 {:.1} 秒で終わり", f.file_name().unwrap().to_string_lossy(), n as f64 / 8000.0, t.elapsed().as_secs_f64());
            });
        }
    });
    println!("{:?} 合計 {:.1} 秒", drive_queue::mode(), t.elapsed().as_secs_f64());
}
