//! 複数ファイルの音声の一部を、同時に読む / 1 つずつ順に読むときの速さ（HDD の調査用。順番待ちは通さない）:
//! cargo run --release -p lemonteavideo-media --example hdd_bench -- <par|seq> <開始秒> <秒数> <file>...
fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let par = a[0] == "par";
    let start: f64 = a[1].parse().unwrap();
    let dur: f64 = a[2].parse().unwrap();
    let files: Vec<std::path::PathBuf> = a[3..].iter().map(Into::into).collect();
    let t = std::time::Instant::now();
    let run = |p: &std::path::Path| {
        let t1 = std::time::Instant::now();
        let mut n = 0usize;
        lemonteavideo_media::audio::decode_mono(p, None, 8000, start, Some(dur), |s| {
            n += s.len();
            true
        })
        .unwrap();
        println!("  {} {:.1} 秒分 {:.1} 秒", p.display(), n as f64 / 8000.0, t1.elapsed().as_secs_f64());
    };
    if par {
        std::thread::scope(|sc| {
            for f in &files {
                sc.spawn(|| run(f));
            }
        });
    } else {
        for f in &files {
            run(f);
        }
    }
    println!("合計 {:.1} 秒", t.elapsed().as_secs_f64());
}
