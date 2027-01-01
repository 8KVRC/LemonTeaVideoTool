use super::*;
use std::path::PathBuf;
use std::process::Command;

fn ffmpeg() -> PathBuf {
    crate::builder::find_ffmpeg()
}

/// ffmpeg の出す圧縮しないコマ
fn raw(args: &[&str]) -> Vec<u8> {
    let o = Command::new(ffmpeg()).args(["-v", "error"]).args(args).args(["-f", "rawvideo", "-pix_fmt", "yuv420p", "pipe:1"]).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    o.stdout
}

/// この PC にエンコーダーがあるか。古い Windows 向けの版では、ないと「作れない」のか「壊れた」のか分からないので、失敗にする
#[cfg(windows)]
fn here(kind: Kind) -> bool {
    let found = available(kind);
    assert!(found || cfg!(not(ltv_legacy)), "{kind:?} のエンコーダーを開けない (Windows Media Player が要る)");
    if !found {
        println!("{kind:?} のエンコーダーがない");
    }
    found
}

fn encode_all(frames: &[u8], s: &Settings, out: &Path) -> Result<u64, String> {
    let mut chunks = frames.chunks_exact(s.width as usize * s.height as usize * 3 / 2);
    let mut next = |b: &mut [u8]| Ok(chunks.next().map(|c| b.copy_from_slice(c)).is_some());
    encode(&mut next, s, out, &AtomicBool::new(false), &mut |_| {})
}

/// 作ったものを FFmpeg で読むと、同じコマが同じ順に、同じ色で出る。はじめはキーフレームで、時刻は 0 から。
/// 16 の倍数でない大きさ・分数のコマの数でも
#[test]
#[cfg(windows)]
fn frames_come_back() {
    let dir = std::env::temp_dir().join(format!("ltv-wmv-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for (kind, codec) in [(Kind::Wmv9, "wmv3"), (Kind::Vc1, "vc1")] {
        if !here(kind) {
            continue;
        }
        let (w, h) = (854u32, 482u32);
        let src = raw(&["-f", "lavfi", "-i", &format!("testsrc2=s={w}x{h}:r=30000/1001:d=6")]);
        let out = dir.join(format!("{codec}.mkv"));
        let s = Settings { kind, width: w, height: h, fps: Rational::new(30000, 1001), rate: Rate::Quality(95), key_seconds: 4.0, color: ColorSpace::Bt601, primaries: ColorSpace::Bt601 };
        assert_eq!(encode_all(&src, &s, &out), Ok(180));
        let i = crate::probe::probe(&out).unwrap().video.unwrap();
        assert_eq!((i.codec.as_str(), i.width, i.height, i.color_space), (codec, w, h, Some(ColorSpace::Bt601)));
        assert!((i.frame_rate.as_f64() - 29.97).abs() < 0.02, "{:?}", i.frame_rate);
        let packets = crate::probe::packet_sizes(&out, 0).unwrap();
        let keys: Vec<usize> = packets.iter().enumerate().filter(|p| p.1.0).map(|p| p.0).collect();
        assert!(packets.len() == 180 && keys[0] == 0 && keys.windows(2).all(|k| k[1] - k[0] <= 121) && keys.len() >= 2, "{keys:?}");
        let back = raw(&["-i", out.to_str().unwrap(), "-fps_mode", "passthrough"]);
        assert_eq!(back.len(), src.len());
        let size = (w * h * 3 / 2) as usize;
        for (n, (a, b)) in src.chunks_exact(size).zip(back.chunks_exact(size)).enumerate() {
            // 輝度と色を別々に
            for (what, r) in [("輝度", 0..(w * h) as usize), ("色", (w * h) as usize..size)] {
                let e = a[r.clone()].iter().zip(&b[r.clone()]).map(|(x, y)| (*x as f64 - *y as f64).powi(2)).sum::<f64>() / r.len() as f64;
                let psnr = 10.0 * (255.0 * 255.0 / e.max(1e-9)).log10();
                assert!(psnr > 30.0, "{codec} {n} コマ目の{what}: {psnr:.1}");
            }
        }
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// 絵が止まっていても、コマの数と長さは変わらない
#[test]
#[cfg(windows)]
fn still_pictures_keep_their_frames() {
    let out = std::env::temp_dir().join(format!("ltv-wmv-still-{}.mkv", std::process::id()));
    // はじめの 1 秒だけ動いて、あとの 3 秒は止まっている
    let moving = raw(&["-f", "lavfi", "-i", "testsrc2=s=320x240:r=30:d=1"]);
    let mut src = moving.clone();
    for _ in 0..90 {
        src.extend_from_slice(&moving[moving.len() - 320 * 240 * 3 / 2..]);
    }
    for kind in Kind::ALL.into_iter().filter(|k| here(*k)) {
        for rate in [Rate::Quality(80), Rate::Average { bps: 600_000, buffer_ms: 2000 }] {
            let s = Settings { kind, width: 320, height: 240, fps: Rational::integer(30), rate, key_seconds: 4.0, color: ColorSpace::Bt601, primaries: ColorSpace::Bt601 };
            assert_eq!(encode_all(&src, &s, &out), Ok(120));
            assert_eq!(crate::probe::packet_sizes(&out, 0).unwrap().len(), 120, "{kind:?}");
        }
    }
    let _ = std::fs::remove_file(&out);
}

/// 平均ビットレートの指定が効く。中止すると止まる
#[test]
#[cfg(windows)]
fn average_and_cancel() {
    if !here(Kind::Vc1) {
        return;
    }
    let out = std::env::temp_dir().join(format!("ltv-wmv-average-{}.mkv", std::process::id()));
    let src = raw(&["-f", "lavfi", "-i", "mandelbrot=s=640x360:r=30", "-t", "8"]);
    let mut s = Settings { kind: Kind::Vc1, width: 640, height: 360, fps: Rational::integer(30), rate: Rate::Average { bps: 400_000, buffer_ms: 2000 }, key_seconds: 4.0, color: ColorSpace::Bt709, primaries: ColorSpace::Bt709 };
    let mut size = |bps| {
        s.rate = Rate::Average { bps, buffer_ms: 2000 };
        assert_eq!(encode_all(&src, &s, &out), Ok(240));
        std::fs::metadata(&out).unwrap().len() as f64 * 8.0 / 8.0
    };
    let (a, b) = (size(400_000), size(1_200_000));
    println!("400k → {:.0}k、1200k → {:.0}k", a / 1000.0, b / 1000.0);
    assert!((250_000.0..560_000.0).contains(&a) && (800_000.0..1_600_000.0).contains(&b), "{a} {b}");
    let stop = AtomicBool::new(true);
    assert!(encode(&mut |_| Ok(true), &s, &out, &stop, &mut |_| {}).is_err());
    let _ = std::fs::remove_file(&out);
}

#[test]
fn names() {
    for k in Kind::ALL {
        assert_eq!(Kind::from_encoder(k.encoder()), Some(k));
    }
    assert_eq!(Kind::from_encoder("wmv2"), None);
}
