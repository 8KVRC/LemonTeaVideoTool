//! 自動同期は音声だけ。音声で合わない素材は、利用者が選んだときだけファイル名の時刻で置く（最終手段）。testmedia/ がある場合のみ実行される

use lemonteavideo_core::MulticamAudioMode;
use lemonteavideo_media::builder::{build_multicam, time_offset_for_angle};
use lemonteavideo_sync::timestamp::TimeSource;
use std::path::{Path, PathBuf};

#[track_caller]
fn testmedia(name: &str) -> Option<PathBuf> {
    lemonteavideo_core::testsupport::testmedia(name)
}

/// 無音の WAV（48 kHz・モノラル・16 bit）。音声が壊れた素材の代わり
fn write_silent_wav(path: &Path, secs: u32) {
    let n = 48000 * secs;
    let mut b = Vec::with_capacity(44 + n as usize * 2);
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&(36 + n * 2).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&48000u32.to_le_bytes());
    b.extend_from_slice(&96000u32.to_le_bytes());
    b.extend_from_slice(&2u16.to_le_bytes());
    b.extend_from_slice(&16u16.to_le_bytes());
    b.extend_from_slice(b"data");
    b.extend_from_slice(&(n * 2).to_le_bytes());
    b.resize(44 + n as usize * 2, 0);
    std::fs::write(path, b).unwrap();
}

#[test]
fn auto_sync_ignores_time_and_chosen_angles_are_placed_by_file_name_time() {
    let (Some(c1), Some(c2), Some(novoice)) = (testmedia("Proxies/cam1_Proxy.mov"), testmedia("Proxies/cam2_Proxy.mov"), testmedia("i444.mov")) else { return };
    let dir = std::env::temp_dir().join(format!("ltv_time_fallback_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // 基準・音声で合う素材・音声が無音の素材・音声のない素材（名前は録画ソフトの既定の形とスマホの形）
    let files = [
        dir.join("cam1_2026-12-12 16-00-00_live.mov"),
        dir.join("cam2_2026-12-12 16-00-05_live.mov"),
        dir.join("broken_2026-12-12 16-00-12.wav"),
        dir.join("VID_20261212_160003.mov"),
    ];
    std::fs::copy(&c1, &files[0]).unwrap();
    std::fs::copy(&c2, &files[1]).unwrap();
    write_silent_wav(&files[2], 20);
    std::fs::copy(&novoice, &files[3]).unwrap();
    let b = build_multicam(&files, "t", true, MulticamAudioMode::Mixed);
    // ファイルの時刻は最後に読むので、消すのは置いたあと
    let result = b.map(|b| {
        let mc = b.project.sequence(&b.multicam_id).unwrap().clone();
        let angles = mc.angles();
        let angle_of = |f: &PathBuf| {
            let m = b.project.media.iter().find(|m| Path::new(&m.path) == f.as_path()).unwrap();
            angles.iter().find(|a| a.media_id == m.id).unwrap().clone()
        };
        let offs: Vec<f64> = files.iter().map(|f| angle_of(f).offset.as_f64()).collect();
        let reference = angle_of(&files[0]).id;
        let by_time: Vec<_> = files.iter().map(|f| time_offset_for_angle(&b.project, &mc, &angle_of(f).id, &reference)).collect();
        (offs, by_time, b.warnings.clone(), b.low_confidence)
    });
    for f in &files {
        let _ = std::fs::remove_file(f);
    }
    let _ = std::fs::remove_dir(&dir);
    let (offs, by_time, warnings, low) = result.unwrap();
    println!("{offs:?} {by_time:?} {warnings:?}");
    // 自動同期は音声だけ: 合わない素材は先頭 (0 秒) のまま。時刻は使わない
    assert!((offs[1] - 1.234).abs() < 0.01, "音声で合う素材は音声の位置: {offs:?}");
    assert_eq!(offs[2], 0.0, "無音の素材は先頭のまま: {offs:?}");
    assert_eq!(offs[3], 0.0, "音声のない素材も先頭のまま (自動同期全体は失敗しない): {offs:?}");
    assert!(low);
    assert!(warnings.iter().any(|w| w.contains("VID_") && w.contains("音声がない")), "{warnings:?}");
    // 選んだときだけ時刻で置く: 基準との名前の差
    assert_eq!(by_time[2], Ok((12.0, TimeSource::FileName)));
    assert_eq!(by_time[3], Ok((3.0, TimeSource::FileName)));
    // 音声で合った素材を選べば、名前どおり 5 秒 (音声の 1.234 秒ではない)
    assert_eq!(by_time[1], Ok((5.0, TimeSource::FileName)));
}
