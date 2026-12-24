//! AAC の頭には、0 秒より前に助走のパケットがある。頭に戻ったときも、そこから読んで頭の音が欠けないこと
use lemonteavideo_media::audio_reader::AudioReader;

#[test]
fn seeking_back_to_the_start_keeps_the_first_samples() {
    let Some(ff) = lemonteavideo_core::testsupport::ffmpeg_exe() else { return };
    let dir = std::env::temp_dir().join(format!("ltv_aac_priming_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // B フレームのない映像と一緒・音だけ・Matroska・Opus（同じく助走がある）
    for (name, video, codec) in [("v.mov", true, "aac"), ("v.mp4", true, "aac"), ("a.m4a", false, "aac"), ("v.mkv", true, "aac"), ("a.aac", false, "aac"), ("a.ogg", false, "libopus"), ("v.ts", true, "aac")] {
        let p = dir.join(name);
        let mut c = std::process::Command::new(&ff);
        c.args(["-v", "error", "-y", "-f", "lavfi", "-i", "sine=f=440:r=48000:d=8"]);
        if video {
            c.args(["-f", "lavfi", "-i", "testsrc2=s=320x180:r=30:d=8", "-c:v", "mpeg2video", "-bf", "0", "-g", "30"]);
        }
        assert!(c.args(["-c:a", codec, "-b:a", "128k"]).arg(&p).status().unwrap().success(), "{name}");
        let read = |seek: Option<f64>| {
            let mut r = AudioReader::open(&p, None, 48000, 1).unwrap();
            let mut v: Vec<f32> = Vec::new();
            if let Some(t) = seek {
                r.seek(5.0).unwrap();
                r.read(1000, &mut v).unwrap();
                v.clear();
                r.seek(t).unwrap();
            }
            r.read(48000, &mut v).unwrap();
            v
        };
        let full = read(None);
        let rms = |d: &mut dyn Iterator<Item = f32>| (d.map(|x| (x * x) as f64).sum::<f64>() / 2048.0).sqrt();
        for t in [0.0, -0.5, 0.01] {
            let v = read(Some(t));
            let s = (t * 48000.0).round() as i64;
            // 目標から 2048 サンプル（-0.5 秒からなら、0.5 秒の無音のあと）
            let (i, j) = ((-s).max(0) as usize, s.max(0) as usize);
            let err = rms(&mut v[i..i + 2048].iter().zip(&full[j..j + 2048]).map(|(a, b)| a - b));
            let level = rms(&mut full[j..j + 2048].iter().copied());
            println!("{name} {t}: {err:.4} / {level:.4}");
            assert!(level > 0.01 && err < level * 0.05, "{name} {t} 秒: 誤差 {err:.4} / 音 {level:.4}");
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}
