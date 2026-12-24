//! デコードの経路（CUDA・D3D12VA・Vulkan）が使えるかを確かめて表示する（環境設定を開いたときと同じ確かめ方）。
//! 最初に CPU の構成（ソケット・L3 を共有する範囲・コアの種類・SMT）と、仕事ごとのスレッドの数も表示する。
//! cargo run --release -p lemonteavideo-media --example hw_check
//!
//! 試験用の動画（%LOCALAPPDATA%\lemonteavideo\decode_test.mp4）を ffmpeg.exe で作り、各経路で 320x180 にデコード・縮小してみる
fn main() {
    print!("CPU: {}", lemonteavideo_media::cpu::Topology::get().describe());
    match lemonteavideo_media::hw::test_clip() {
        Ok(p) => println!("試験用の動画: {}", p.display()),
        Err(e) => println!("試験用の動画を作れません: {e}"),
    }
    for k in lemonteavideo_media::hw::HwKind::ALL {
        let t = std::time::Instant::now();
        let r = lemonteavideo_media::hw::probe(k, true);
        let ms = t.elapsed().as_secs_f64() * 1000.0;
        match r {
            Ok(()) => match lemonteavideo_media::hw::gpu_name(k) {
                Some(n) => println!("{}: 使える ({ms:.0} ms) / GPU {n}", k.label()),
                None => println!("{}: 使える ({ms:.0} ms)", k.label()),
            },
            Err(e) => println!("{}: 使えない ({e}) ({ms:.0} ms)", k.label()),
        }
    }
    println!("設定: {}", lemonteavideo_media::hw::path().label());
}
