//! testmedia/ がある場合のみ実行される実ファイルテスト（scripts/gen_testmedia.ps1 で生成）

use std::path::PathBuf;

#[track_caller]
fn testmedia(name: &str) -> Option<PathBuf> {
    lemonteavideo_core::testsupport::testmedia(name)
}

fn decode(p: &std::path::Path, start: f64, dur: Option<f64>) -> Vec<f32> {
    decode_at(p, 8000, start, dur)
}

fn decode_at(p: &std::path::Path, rate: u32, start: f64, dur: Option<f64>) -> Vec<f32> {
    let mut v = Vec::new();
    lemonteavideo_media::audio::decode_mono(p, None, rate, start, dur, |s| {
        v.extend_from_slice(s);
        true
    })
    .unwrap();
    v
}

/// 区間デコード（シーク）の先頭が、全体デコードの同じ位置と一致すること
fn check_window(name: &str) {
    let Some(p) = testmedia(name) else { return };
    let full = decode(&p, 0.0, None);
    for start in [0.0, 2.5, 7.25, 12.0] {
        let w = decode(&p, start, Some(1.0));
        let s0 = (start * 8000.0).round() as usize;
        let seg = &full[s0..s0 + w.len()];
        // ずれ量を ±400 サンプルで探索
        let mut best = (i64::MAX, f64::MIN);
        for lag in -400i64..=400 {
            let mut acc = 0.0f64;
            for (i, &x) in w.iter().enumerate() {
                let j = s0 as i64 + i as i64 + lag;
                if j >= 0 && (j as usize) < full.len() {
                    acc += x as f64 * full[j as usize] as f64;
                }
            }
            if acc > best.1 {
                best = (lag, acc);
            }
        }
        let _ = seg;
        assert!(best.0.abs() <= 1, "{name} start={start}: window is shifted by {} samples", best.0);
    }
}

/// AudioReader のシーク・連続読み出しが一括デコードと一致すること
fn check_reader(name: &str) {
    let Some(p) = testmedia(name) else { return };
    // 書き出しと同じ 48kHz で比較（リサンプルなし＝位相ずれなし）
    const R: f64 = 48000.0;
    let full = decode_at(&p, 48000, 0.0, None);
    let mut r = lemonteavideo_media::audio_reader::AudioReader::open(&p, None, 48000, 1).unwrap();
    for (start, len) in [(2.5, 48000usize), (7.25, 24000), (1.0, 12000), (-0.5, 48000)] {
        r.seek(start).unwrap();
        let mut a = Vec::new();
        r.read(len / 2, &mut a).unwrap();
        r.read(len - len / 2, &mut a).unwrap(); // 連続読み出し
        let s0 = (start * R).round() as i64;
        let (mut maxdiff, mut at, mut se, mut sig) = (0.0f32, 0usize, 0.0f64, 0.0f64);
        for (i, &x) in a.iter().enumerate() {
            let j = s0 + i as i64;
            let y = if j >= 0 && (j as usize) < full.len() { full[j as usize] } else { 0.0 };
            let d = (x - y).abs();
            if d > maxdiff {
                maxdiff = d;
                at = i;
            }
            se += (d as f64).powi(2);
            sig += (y as f64).powi(2);
        }
        // 非可逆コーデック（AAC）はシーク後の復元に微差が出るため、誤差エネルギー比で判定する
        let ratio = (se / sig.max(1e-12)).sqrt();
        assert!(ratio < 0.05, "{name} start={start}: rel err {ratio:.4}, max diff {maxdiff} at {at}");
    }
    // バッファ内の前方シーク
    r.seek(3.0).unwrap();
    let mut a = Vec::new();
    r.read(100, &mut a).unwrap();
    r.seek(3.02).unwrap();
    a.clear();
    r.read(100, &mut a).unwrap();
    let s0 = (3.02 * R).round() as usize;
    assert!(a.iter().zip(&full[s0..]).all(|(x, y)| (x - y).abs() < 0.02));
}

#[test]
fn reader_matches_bulk_decode_pcm() {
    check_reader("cam2.mov");
}

#[test]
fn reader_matches_bulk_decode_aac() {
    check_reader("Proxies/cam2_Proxy.mov");
}

#[test]
fn pcm_window_alignment() {
    check_window("cam2.mov");
}

#[test]
fn aac_proxy_window_alignment() {
    check_window("Proxies/cam2_Proxy.mov");
}

/// 生成した 440Hz の正弦波（48kHz）を、別のサンプルレートで読んでも長さと音の高さが変わらないこと。
/// 以前はリサンプラーの出力の確保が足りず、48kHz → 96kHz で半分の長さ（2 倍速）、
/// 48kHz → 8kHz で約 9% 短くなっていた。
#[test]
fn resample_keeps_length_and_pitch() {
    let dir = std::env::temp_dir().join("lemonteavideo-resample-test");
    std::fs::create_dir_all(&dir).unwrap();
    let wav = dir.join("sine440.wav");
    if !wav.exists() {
        // 3 秒・48kHz・モノラル・440Hz の WAV を自前で書く
        let sr = 48000u32;
        let n = sr * 3;
        let mut b = Vec::new();
        b.extend_from_slice(b"RIFF");
        b.extend_from_slice(&(36 + n * 2).to_le_bytes());
        b.extend_from_slice(b"WAVEfmt ");
        b.extend_from_slice(&16u32.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&sr.to_le_bytes());
        b.extend_from_slice(&(sr * 2).to_le_bytes());
        b.extend_from_slice(&2u16.to_le_bytes());
        b.extend_from_slice(&16u16.to_le_bytes());
        b.extend_from_slice(b"data");
        b.extend_from_slice(&(n * 2).to_le_bytes());
        for i in 0..n {
            let v = ((i as f64 * 440.0 * std::f64::consts::TAU / sr as f64).sin() * 16000.0) as i16;
            b.extend_from_slice(&v.to_le_bytes());
        }
        std::fs::write(&wav, b).unwrap();
    }
    for rate in [8000u32, 44100, 96000] {
        let v = decode_at(&wav, rate, 0.0, None);
        let secs = v.len() as f64 / rate as f64;
        assert!((secs - 3.0).abs() < 0.01, "{rate} Hz: {secs} 秒");
        // 1 秒あたりのゼロ交差 ≒ 880
        let zc = v.windows(2).filter(|w| (w[0] < 0.0) != (w[1] < 0.0)).count() as f64 / secs;
        assert!((zc - 880.0).abs() < 10.0, "{rate} Hz: ゼロ交差 {zc}/秒");
        // AudioReader（再生・書き出し用）も同じ
        let mut r = lemonteavideo_media::audio_reader::AudioReader::open(&wav, None, rate, 1).unwrap();
        let mut out = Vec::new();
        r.read(rate as usize * 2, &mut out).unwrap();
        let zc2 = out.windows(2).filter(|w| (w[0] < 0.0) != (w[1] < 0.0)).count() as f64 / 2.0;
        assert!((zc2 - 880.0).abs() < 10.0, "AudioReader {rate} Hz: ゼロ交差 {zc2}/秒");
    }
}