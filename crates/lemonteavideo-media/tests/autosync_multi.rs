//! 音声が複数ある素材（ボイスとワールドを分けた録画など）の自動同期。testmedia/ がある場合のみ実行される

use lemonteavideo_media::autosync::sync_files;
use std::path::PathBuf;

#[track_caller]
fn testmedia(name: &str) -> Option<PathBuf> {
    lemonteavideo_core::testsupport::testmedia(name)
}

/// 1 本目の音声がほかのカメラと関係ない音（ボイスだけの想定）、2 本目がワールドの素材を作る
fn voice_and_world(src: &std::path::Path, out: &std::path::Path) -> bool {
    let Some(ff) = lemonteavideo_core::testsupport::ffmpeg_exe() else { return false };
    let st = std::process::Command::new(ff)
        .args(["-v", "error", "-y", "-i"])
        .arg(src)
        .args(["-f", "lavfi", "-i", "anoisesrc=d=20:c=pink:r=48000:a=0.3:seed=7", "-map", "1:a", "-map", "0:a", "-vn", "-c:a", "pcm_s16le", "-shortest"])
        .arg(out)
        .status();
    st.is_ok_and(|s| s.success())
}

#[test]
fn picks_the_audio_that_matches() {
    let (Some(cam1), Some(cam2)) = (testmedia("cam1.mov"), testmedia("cam2.mov")) else { return };
    let dir = std::env::temp_dir().join(format!("ltv_autosync_multi_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let multi = dir.join("cam2_voice_world.mkv");
    assert!(voice_and_world(&cam2, &multi), "テスト用の素材を作れない");
    let single = sync_files(&[cam1.clone(), cam2], 0).unwrap();
    let r = sync_files(&[cam1, multi.clone()], 0).unwrap();
    let _ = std::fs::remove_file(&multi);
    let _ = std::fs::remove_dir(&dir);
    assert_eq!(r[1].audio, 1, "ワールド (2 本目) で同期する: {:?}", r[1]);
    assert!(r[1].confidence >= 0.5, "{:?}", r[1]);
    assert!((r[1].offset_secs - single[1].offset_secs).abs() < 0.002, "1 本だけの素材と同じ位置: {:?} / {:?}", r[1], single[1]);
}
