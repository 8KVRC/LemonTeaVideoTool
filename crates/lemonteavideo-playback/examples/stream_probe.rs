//! プレビューの読み込みを確かめる: -- <動画> <幅> <高さ> <hw 0/1> <秒>
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let (w, h, hw, t): (u32, u32, bool, f64) = (a[2].parse().unwrap(), a[3].parse().unwrap(), a[4] == "1", a[5].parse().unwrap());
    let s = lemonteavideo_playback::video::AngleStream::open_with(a[1].clone().into(), w, h, hw).unwrap();
    println!("出力の大きさ {:?}", s.size);
    s.seek(t);
    let t0 = std::time::Instant::now();
    let mut n = 0;
    while t0.elapsed().as_secs_f64() < 5.0 {
        let now = t + t0.elapsed().as_secs_f64();
        if let Some(f) = s.take_frame_for(now, 1.0 / 60.0) {
            if n == 0 {
                println!("最初のフレーム {:.2} 秒後: {}x{} pts {:.3}", t0.elapsed().as_secs_f64(), f.width, f.height, f.pts_secs);
            }
            n += 1;
        }
        if let Some(e) = &s.shared.0.lock().unwrap().error {
            println!("エラー: {e}");
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    println!("5 秒で {n} フレーム");
}
