//! 映像の変化での位置合わせを試す: cargo run --release -p lemonteavideo-media --example video_sync -- <プロジェクト> <ネスト時刻>...
//! 各時刻の前後 5 秒で、アングル 1 を基準に他のアングルを何秒ずらすとよいかを表示する。
use lemonteavideo_media::motion::{best_shift, frame_changes};
use std::path::Path;
use std::sync::atomic::AtomicBool;

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let (p, _) = lemonteavideo_core::io::load(Path::new(&a[1])).unwrap();
    let mc = p.sequences.iter().find(|s| s.kind == lemonteavideo_core::SequenceKind::Multicam).unwrap();
    let cancel = AtomicBool::new(false);
    for t in a[2..].iter().map(|s| s.parse::<f64>().unwrap()) {
        let max: f64 = std::env::var("MAX").ok().and_then(|v| v.parse().ok()).unwrap_or(0.2);
        let (w0, w1) = (t - 5.0, t + 5.0);
        let t0 = std::time::Instant::now();
        let ch: Vec<_> = mc
            .angles()
            .iter()
            .map(|an| {
                let m = p.media(&an.media_id).unwrap();
                let path = m.proxy.as_ref().map(|x| x.path.clone()).filter(|x| Path::new(x).exists()).unwrap_or(m.path.clone());
                let off = an.offset.as_f64();
                (frame_changes(Path::new(&path), w0 - max - off, w1 + max - off, &cancel).unwrap(), off)
            })
            .collect();
        let peak = |c: &lemonteavideo_media::motion::Changes| c.samples.iter().map(|s| s.1).fold(0.0, f32::max);
        print!("{t:>8.1} 秒 ({:.1} 秒): ", t0.elapsed().as_secs_f64());
        for (i, (c, off)) in ch.iter().enumerate().skip(1) {
            let (r, roff) = &ch[0];
            let m = best_shift(|x| r.at(x - roff), |x| c.at(x - off), w0, w1, max, 0.001);
            print!(" [{}] {:?} 山 {:.3}/{:.3}", i + 1, m.map(|m| (format!("{:+.3}", m.shift), format!("{:.2}", m.score))), peak(r), peak(c));
        }
        println!();
    }
}
