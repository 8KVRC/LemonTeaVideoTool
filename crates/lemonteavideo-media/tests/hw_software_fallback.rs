//! 経路は付けられたが、その GPU では FFmpeg が GPU での準備に失敗してソフトウェアでデコードし始めたとき
//! （UHD 630 で Vulkan を選んだとき、H.264 10 ビットを D3D12VA・Vulkan で読むときなど）、
//! GPU 向けの設定のまま遅く読み続けずに CPU で開き直すか。
//! 素材は H.264 10 ビット（NVENC で作る。作れない PC では飛ばす）
use lemonteavideo_media::hw::{self, HwKind};
use lemonteavideo_media::video::{OutFormat, VideoDecoder};

#[test]
fn reopens_on_cpu_when_ffmpeg_falls_back_to_software() {
    let dir = std::env::temp_dir().join(format!("lemonteavideo_swfb_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let clip = dir.join("h264_10.mp4");
    let ok = std::process::Command::new(lemonteavideo_media::ffmpeg_exe::find())
        .args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i", "testsrc2=s=640x360:r=30", "-frames:v", "30", "-c:v", "h264_nvenc", "-profile:v", "high10", "-pix_fmt", "p010le"])
        .arg(&clip)
        .status()
        .is_ok_and(|s| s.success());
    if !ok {
        eprintln!("H.264 10 ビットの素材を作れないので飛ばす");
        let _ = std::fs::remove_dir_all(&dir);
        return;
    }
    for k in HwKind::ALL {
        if hw::probe(k, false).is_err() {
            eprintln!("{}: 使えないので飛ばす", k.label());
            continue;
        }
        let Ok(mut d) = VideoDecoder::open_kinds(&clip, 320, 180, OutFormat::Yuv420p, false, &[k]) else { continue };
        if d.hw_kind() != Some(k) {
            eprintln!("{}: 付けられないので CPU (確かめることなし)", k.label());
            continue;
        }
        let mut ts = Vec::new();
        for _ in 0..20 {
            ts.push(d.next_frame().unwrap().unwrap().pts_secs);
        }
        eprintln!("{}: 最後の経路 {:?}、GPU で処理 {} 枚、時刻 {:?}", k.label(), d.hw_kind(), d.hw_frames, &ts[..4]);
        let step = ts[1] - ts[0];
        assert!(ts[0].abs() < 1e-6, "{}: 最初のフレームが抜けた: {ts:?}", k.label());
        assert!(ts.windows(2).all(|w| ((w[1] - w[0]) - step).abs() < 1e-6), "{}: フレームが飛んだ・重なった: {ts:?}", k.label());
        // GPU でデコードできた経路（RTX の CUDA など）はそのまま。できなかった経路は CPU で開き直している
        if d.hw_frames == 0 {
            assert_eq!(d.hw_kind(), None, "{}: ソフトウェアのデコードのまま GPU の経路に残っている", k.label());
        } else {
            assert_eq!(d.hw_kind(), Some(k));
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}
