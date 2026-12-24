//! 評価結果の確認: cargo run --release -p lemonteavideo-render --example frame_at -- <proj> <seq> <秒>
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let (p, _) = lemonteavideo_core::io::load(std::path::Path::new(&a[1])).unwrap();
    let v = lemonteavideo_render::timeline::TimelineView::new(&p, &a[2]).unwrap();
    let t: f64 = a[3].parse().unwrap();
    for f in v.frame_at(t) {
        println!("track {} matte {:?}", f.track_id, f.matte.is_some());
        for l in &f.layers {
            println!("  {:?} w={} tf={:?}", l.content, l.weight, l.transform);
        }
    }
}
