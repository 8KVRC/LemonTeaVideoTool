//! 2 つのファイルの音声のずれ: cargo run --release -p lemonteavideo-media --example av_offset -- <a> <b> <開始秒> [長さ]
//! b の時刻 t の音が a の時刻 t + ずれ にある、の「ずれ」を表示する（5 番目の引数で、おおよそのずれを指定できる）
fn dec(p: &str, start: f64, dur: f64) -> Vec<f32> {
    let mut v = Vec::new();
    lemonteavideo_media::audio::decode_mono(std::path::Path::new(p), None, 8000, start, Some(dur), |s| {
        v.extend_from_slice(s);
        true
    })
    .unwrap();
    v
}
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let start: f64 = a[3].parse().unwrap();
    let dur: f64 = a.get(4).and_then(|v| v.parse().ok()).unwrap_or(20.0);
    let coarse: f64 = a.get(5).and_then(|v| v.parse().ok()).unwrap_or(0.0);
    let margin = 1.0;
    let aw = dec(&a[1], start + coarse - margin, dur + 2.0 * margin);
    let bw = dec(&a[2], start, dur);
    let r = lemonteavideo_sync::refine_offset(&aw, start + coarse - margin, &bw, start, 8000, coarse, margin);
    println!("ずれ {:?} 秒", r);
}
