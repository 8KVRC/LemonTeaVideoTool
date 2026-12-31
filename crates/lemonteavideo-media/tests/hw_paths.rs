//! デコードの経路（CUDA・D3D12VA・Vulkan）の確認。その GPU で使えない経路は飛ばす（結果を表示する）。
//! testmedia/ がある場合だけ素材での確認もする
use lemonteavideo_media::cursor::FrameCursor;
use lemonteavideo_media::hw::{self, HwKind};
use lemonteavideo_media::video::{OutFormat, VideoDecoder};
use std::path::PathBuf;

#[track_caller]
fn testmedia(name: &str) -> Option<PathBuf> {
    lemonteavideo_core::testsupport::testmedia(name)
}

fn frame(p: &std::path::Path, kinds: &[HwKind], w: u32, h: u32, t: f64) -> (Option<HwKind>, lemonteavideo_media::video::Frame) {
    let d = VideoDecoder::open_kinds(p, w, h, OutFormat::Yuv420p, false, kinds).unwrap();
    let mut c = FrameCursor::new(d);
    let f = c.frame_at(t).unwrap().unwrap();
    let f = lemonteavideo_media::video::Frame { pts_secs: f.pts_secs, width: f.width, height: f.height, format: f.format, data: f.data.clone(), gpu: None };
    (c.hw_kind(), f)
}

/// 平均の差（Y の面）
fn mean_diff(a: &[u8], b: &[u8], n: usize) -> f64 {
    a[..n].iter().zip(&b[..n]).map(|(x, y)| x.abs_diff(*y) as f64).sum::<f64>() / n as f64
}

#[test]
fn probe_and_decode_each_path() {
    let usable: Vec<HwKind> = HwKind::ALL
        .into_iter()
        .filter(|&k| match hw::probe(k, true) {
            Ok(()) => {
                eprintln!("{}: 使える", k.label());
                true
            }
            Err(e) => {
                eprintln!("{}: 使えない ({e})", k.label());
                false
            }
        })
        .collect();
    // 8K（4:2:0）を 960x540 に縮小: どの経路も CPU のデコードとほぼ同じ絵（縮小の方法の違いだけ）
    if let Some(p) = testmedia("cam1.mov") {
        let (_, cpu) = frame(&p, &[], 960, 540, 2.0);
        for &k in &usable {
            let (used, f) = frame(&p, &[k], 960, 540, 2.0);
            assert_eq!(used, Some(k), "{} で開けない", k.label());
            assert_eq!((f.width, f.height, f.data.len()), (cpu.width, cpu.height, cpu.data.len()));
            assert!((f.pts_secs - cpu.pts_secs).abs() < 1e-6, "時刻が違う {} {}", f.pts_secs, cpu.pts_secs);
            let d = mean_diff(&f.data, &cpu.data, 960 * 540);
            eprintln!("8K → 960x540 {}: CPU との Y の平均の差 {d:.3}", k.label());
            assert!(d < 3.0, "{}: {d}", k.label());
        }
    }
    // サムネイルのような小さい大きさ（CUDA の縮小の 1 回の上限を超える 64 分の 1）でも、CPU で開き直さずに読む
    if let Some(p) = testmedia("cam1.mov").filter(|_| usable.contains(&HwKind::Cuda)) {
        let (_, cpu) = frame(&p, &[], 120, 68, 2.0);
        let (used, f) = frame(&p, &[HwKind::Cuda], 120, 68, 2.0);
        assert_eq!(used, Some(HwKind::Cuda), "CUDA で縮められない");
        assert_eq!((f.width, f.height), (cpu.width, cpu.height));
        let d = mean_diff(&f.data, &cpu.data, (f.width * f.height) as usize);
        eprintln!("8K → {}x{} CUDA: CPU との Y の平均の差 {d:.3}", f.width, f.height);
        assert!(d < 4.0, "{d}");
    }
    // 4:4:4: D3D12VA・Vulkan では GPU で扱わず CPU で読む（CUDA は GPU のまま）
    if let Some(p) = testmedia("i444.mov") {
        for &k in &usable {
            let d = VideoDecoder::open_kinds(&p, 640, 360, OutFormat::Yuv444p, false, &[k]).unwrap();
            let want = if k == HwKind::Cuda { Some(k) } else { None };
            eprintln!("4:4:4 {}: {:?}", k.label(), d.hw_kind());
            assert_eq!(d.hw_kind(), want, "{}", k.label());
        }
    }
}

/// どの経路でも、どんな大きさでも、絵が伸びたりずれたりしない。同じ大きさなら、CPU と 1 つも違わない。
/// (NVIDIA の Vulkan では、横 64・縦 16 の倍数でないと、伸びて端が切れていた)
#[test]
fn pictures_keep_their_place() {
    let dir = std::env::temp_dir().join(format!("ltv_hw_place_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for (sw, sh) in [(1920u32, 1080u32), (1440, 1080), (854, 480), (1280, 720)] {
        // 右下へ、なだらかに明るくなる絵: 場所が少しずれただけで、明るさがずれる。縮め方の違いは出ない
        let p = dir.join(format!("{sw}x{sh}.mp4"));
        let picture = format!("nullsrc=s={sw}x{sh}:r=5:d=0.6,format=yuv420p,geq=lum='20+100*X/W+100*Y/H':cb='60+130*X/W':cr='60+130*Y/H'");
        let mut ff = std::process::Command::new(lemonteavideo_media::builder::find_ffmpeg());
        let o = ff.args(["-v", "error", "-y", "-f", "lavfi", "-i", &picture, "-c:v", lemonteavideo_core::testsupport::encoder_here("libopenh264"), "-b:v", "20M"]).arg(&p).output().unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        for (w, h) in [(sw, sh), (928, 522), (640, 360), (426, 240), (321, 181)] {
            if w > sw {
                continue;
            }
            let (_, cpu) = frame(&p, &[], w, h, 0.2);
            for k in HwKind::ALL {
                let (used, f) = frame(&p, &[k], w, h, 0.2);
                if used != Some(k) {
                    continue;
                }
                let worst = f.data.iter().zip(&cpu.data).map(|(a, b)| a.abs_diff(*b)).max().unwrap();
                let mean = mean_diff(&f.data, &cpu.data, cpu.data.len());
                println!("{sw}x{sh} → {w}x{h} {}: 最大 {worst} 平均 {mean:.3}", k.label());
                assert!((f.width, f.height, f.data.len()) == (cpu.width, cpu.height, cpu.data.len()));
                assert!(if (w, h) == (sw, sh) { worst == 0 } else { worst <= 4 && mean < 0.6 }, "{sw}x{sh} → {w}x{h} {}: 最大 {worst} 平均 {mean}", k.label());
            }
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}
