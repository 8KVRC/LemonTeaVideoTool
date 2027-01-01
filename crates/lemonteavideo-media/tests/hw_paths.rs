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
/// (NVIDIA の Vulkan では、横 64・縦 16 の倍数でないと、伸びて端が切れていた。GPU の会社で、絵の置き方の刻みは違う)
///
/// 右下へ、なだらかに明るくなる絵を `encoder` で作って読む: 場所が少しずれただけで、明るさがずれる。縮め方の違いは出ない。
/// 1 つ違っても止まらずに、全部の組み合わせを見てから、違ったものをまとめて出す (ほかの PC で走らせたときに、1 回で分かるように: `scripts/radeon_test`)。
/// 戻り値は、GPU で読めた組の数
#[track_caller]
fn keeps_its_place(format: &str, encoder: &'static str, args: &[&str], sizes: &[(u32, u32)], outs: &[(u32, u32)]) -> usize {
    use lemonteavideo_core::testsupport::{codec_or_skip, encoder_here};
    let encoder = encoder_here(encoder);
    if !codec_or_skip(encoder) {
        return 0;
    }
    // 1 つずつ読む (Intel の UHD 630 は、DirectX 12 で同時に読むと、GPU ごと使えなくなったことがある)
    static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let dir = std::env::temp_dir().join(format!("ltv_hw_place_{}_{encoder}_{}", std::process::id(), sizes[0].0));
    std::fs::create_dir_all(&dir).unwrap();
    let (mut bad, mut read) = (Vec::new(), 0);
    for &(sw, sh) in sizes {
        let p = dir.join(format!("{sw}x{sh}.mp4"));
        let picture = format!("nullsrc=s={sw}x{sh}:r=5:d=0.6,format=yuv420p,geq=lum='20+100*X/W+100*Y/H':cb='60+130*X/W':cr='60+130*Y/H'");
        let mut ff = std::process::Command::new(lemonteavideo_media::builder::find_ffmpeg());
        lemonteavideo_media::ffmpeg_exe::avoid_kvazaar_crash(&mut ff);
        let o = ff.args(["-v", "error", "-y", "-f", "lavfi", "-i", &picture, "-c:v", encoder]).args(args).arg(&p).output().unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        for (w, h) in std::iter::once((sw, sh)).chain(outs.iter().copied().filter(|o| o.0 <= sw)) {
            let (_, cpu) = frame(&p, &[], w, h, 0.2);
            for k in HwKind::ALL {
                let (used, f) = frame(&p, &[k], w, h, 0.2);
                if used != Some(k) {
                    println!("{format} {sw}x{sh} → {w}x{h} {}: GPU で読めない", k.label());
                    continue;
                }
                assert_eq!((f.width, f.height, f.data.len()), (cpu.width, cpu.height, cpu.data.len()));
                let worst = f.data.iter().zip(&cpu.data).map(|(a, b)| a.abs_diff(*b)).max().unwrap();
                let mean = mean_diff(&f.data, &cpu.data, cpu.data.len());
                let line = format!("{format} {sw}x{sh} → {w}x{h} {}: 最大 {worst} 平均 {mean:.3}", k.label());
                println!("{line}");
                read += 1;
                if !(if (w, h) == (sw, sh) { worst == 0 } else { worst <= 4 && mean < 0.6 }) {
                    bad.push(line);
                }
            }
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
    for (k, name) in HwKind::ALL.into_iter().filter_map(|k| Some((k, hw::gpu_name(k)?))) {
        println!("{} の GPU: {name}", k.label());
    }
    assert!(bad.is_empty(), "CPU で読んだ絵と違う:\n{}", bad.join("\n"));
    read
}

const OUTS: [(u32, u32); 4] = [(928, 522), (640, 360), (426, 240), (321, 181)];

#[test]
fn h264_keeps_its_place() {
    keeps_its_place("H.264", "libopenh264", &["-b:v", "20M"], &[(1920, 1080), (1440, 1080), (854, 480), (1280, 720)], &OUTS);
}

/// 大きさは 8 の倍数だけ (Kvazaar で作れるもの)
#[test]
fn h265_keeps_its_place() {
    keeps_its_place("H.265", "libkvazaar", &["-b:v", "20M"], &[(1920, 1080), (1000, 600)], &OUTS[1..]);
}

#[test]
fn vp9_keeps_its_place() {
    keeps_its_place("VP9", "libvpx-vp9", &["-b:v", "20M", "-deadline", "realtime", "-cpu-used", "8"], &[(1920, 1080), (854, 480)], &OUTS[1..]);
}

#[test]
fn av1_keeps_its_place() {
    keeps_its_place("AV1", "libsvtav1", &["-preset", "10", "-crf", "20"], &[(1920, 1080), (854, 480)], &OUTS[1..]);
}

/// 幅か高さが奇数のもの (画面の録画など) は、どの経路でも、GPU を使わずに CPU で読む (CUDA は端が壊れ、DirectX 12 は作れず、Intel の Vulkan は AV1 で落ちる)
#[test]
fn odd_sizes_are_read_by_the_cpu() {
    let n = keeps_its_place("VP9-奇数", "libvpx-vp9", &["-b:v", "20M", "-deadline", "realtime", "-cpu-used", "8"], &[(1281, 721), (1280, 721)], &OUTS[1..])
        + keeps_its_place("AV1-奇数", "libaom-av1", &["-cpu-used", "8", "-crf", "20"], &[(1281, 721), (1281, 720)], &OUTS[1..]);
    assert_eq!(n, 0, "GPU で読んだ");
}

/// とても細長いもの (32:9 の小さいプロキシなど) も、CPU で読む。GPU のデコーダーは高さ 120 を断り、断られると、ほかの素材まで GPU で読まなくなる
#[test]
fn very_narrow_ones_are_read_by_the_cpu() {
    let n = keeps_its_place("VP9-細い", "libvpx-vp9", &["-b:v", "20M", "-deadline", "realtime", "-cpu-used", "8"], &[(426, 120), (120, 426)], &OUTS[1..])
        + keeps_its_place("AV1-細い", "libsvtav1", &["-preset", "10", "-crf", "20"], &[(426, 120)], &OUTS[1..]);
    assert_eq!(n, 0, "GPU で読んだ");
}
