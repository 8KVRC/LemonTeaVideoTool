//! 大きな映像の変化（全カメラに映る切り替わりの候補）を探す: -- <プロジェクト> <開始> <終了>
use lemonteavideo_media::motion::frame_changes;
use std::path::Path;
use std::sync::atomic::AtomicBool;

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let (p, _) = lemonteavideo_core::io::load(Path::new(&a[1])).unwrap();
    let (s, e): (f64, f64) = (a[2].parse().unwrap(), a[3].parse().unwrap());
    let mc = p.sequences.iter().find(|s| s.kind == lemonteavideo_core::SequenceKind::Multicam).unwrap();
    let cancel = AtomicBool::new(false);
    let mut all = Vec::new();
    for an in &mc.angles() {
        let m = p.media(&an.media_id).unwrap();
        let path = m.proxy.as_ref().map(|x| x.path.clone()).filter(|x| Path::new(x).exists()).unwrap_or(m.path.clone());
        let off = an.offset.as_f64();
        let c = frame_changes(Path::new(&path), s - off, e - off, &cancel).unwrap();
        // ネスト時刻で、変化が大きい順に
        let mut ev: Vec<(f64, f32)> = c.samples.iter().map(|x| (x.0 + off, x.1)).filter(|x| x.1 > 0.08).collect();
        ev.sort_by(|a, b| a.0.total_cmp(&b.0));
        all.push(ev);
    }
    // 基準 (アングル 1) の大きな変化それぞれについて、他のアングルで 1.5 秒以内の大きな変化
    for (t, v) in &all[0] {
        let mut line = format!("{t:9.3} ({v:.2})");
        let mut n = 0;
        for ev in &all[1..] {
            match ev.iter().filter(|x| (x.0 - t).abs() < 1.5).max_by(|a, b| a.1.total_cmp(&b.1)) {
                Some(x) => {
                    n += 1;
                    line += &format!("  {:+.3} ({:.2})", x.0 - t, x.1)
                }
                None => line += "        -       ",
            }
        }
        if n >= 2 {
            println!("{line}");
        }
    }
}
