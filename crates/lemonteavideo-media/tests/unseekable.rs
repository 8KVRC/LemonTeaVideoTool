//! 入れ物に長さが書いていない・シークできない素材（RoQ。PS1 の STR も同じ）: 長さをパケットから数え、シークは開き直して頭から読み進める

use lemonteavideo_media::video::VideoDecoder;
use std::path::PathBuf;

fn make_roq() -> Option<PathBuf> {
    // ないときは飛ばしたことを残す (LTV_TEST_REQUIRE=ffmpeg なら失敗)
    let ff = lemonteavideo_core::testsupport::ffmpeg_exe()?;
    let dir = std::env::temp_dir().join(format!("ltv_unseekable_{}", std::process::id()));
    std::fs::create_dir_all(&dir).ok()?;
    let out = dir.join("t.roq");
    let st = std::process::Command::new(ff)
        .args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i", "testsrc=s=256x256:r=30:d=3", "-f", "lavfi", "-i", "sine=f=440:r=22050:d=3", "-c:v", "roqvideo", "-c:a", "roq_dpcm", "-ac", "1", "-f", "roq"])
        .arg(&out)
        .status()
        .ok()?;
    st.success().then_some(out)
}

#[test]
fn roq_duration_and_seek() {
    let Some(p) = make_roq() else { return };
    let info = lemonteavideo_media::probe::probe(&p).unwrap();
    let d = info.duration.as_f64();
    assert!((d - 3.0).abs() < 0.1, "長さ {d}");
    assert!(lemonteavideo_media::fragile::unseekable(&p));
    let mut dec = VideoDecoder::open(&p, 256, 256).unwrap();
    // 前へ・後ろへ・また前へ: どれも目標のフレームから返る
    for t in [2.0, 0.5, 2.5, 0.0] {
        dec.seek(t).unwrap();
        let f = dec.next_frame().unwrap().expect("フレーム");
        assert!((f.pts_secs - t).abs() < 0.05, "{t} 秒へ → {}", f.pts_secs);
    }
    let _ = std::fs::remove_dir_all(p.parent().unwrap());
}
