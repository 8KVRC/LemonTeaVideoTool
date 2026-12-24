//! 複数ファイルの音声から自動同期オフセットを求める（lemonteavideo-sync の 2 段階推定をファイルに適用）。

use crate::{Result, audio::decode_mono};
use lemonteavideo_sync::{EnvelopeBuilder, coarse_offset, refine_offset};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

pub const ENV_RATE: u32 = 200;
pub const FINE_RATE: u32 = 8000;

#[derive(Debug, Clone, Copy)]
pub struct SyncOutcome {
    /// 基準ファイルの時間軸で、このファイルの 0 秒が置かれる時刻（秒）
    pub offset_secs: f64,
    /// 0〜1。0.5 未満は要確認
    pub confidence: f32,
    /// 精密化に成功したか（失敗時は粗推定の値）
    pub refined: bool,
    /// 同期に使った、このファイルの音声（何番目の音声か。0 から）
    pub audio: usize,
    /// 同期に使った、基準ファイルの音声（何番目の音声か。0 から）
    pub reference_audio: usize,
    /// このファイルに音声がない（読めない）。信頼度は 0（基準なら 1 のまま）
    pub no_audio: bool,
}

/// 1 本の音声の、全体の音量エンベロープと長さ（秒）
struct Env {
    /// ファイルの中のストリーム番号
    stream: usize,
    env: Vec<f32>,
    len: f64,
}

/// ファイル全体の音量エンベロープと長さ（秒）。最適な音声ストリーム 1 本
pub fn envelope_of(path: &Path) -> Result<(Vec<f32>, f64)> {
    let mut eb = EnvelopeBuilder::new(FINE_RATE, ENV_RATE);
    let mut n = 0usize;
    crate::audio::decode_mono_scan(path, None, FINE_RATE, 0.0, None, &AtomicBool::new(false), |s| {
        n += s.len();
        eb.push(s);
        true
    })?;
    Ok((eb.finish(), n as f64 / FINE_RATE as f64))
}

/// 中止できるエンベロープ計算。音声ストリームを全部、1 回の読み込みで。progress には読み終えた秒数を渡す。
fn envelopes_with(path: &Path, cancel: &AtomicBool, progress: &mut dyn FnMut(f64)) -> Result<Vec<Env>> {
    // HDD では同じドライブのファイルを読むほかの処理と順番に（`bulk_io::open_scan`）
    let mut ebs: Vec<(EnvelopeBuilder, usize)> = Vec::new();
    let mut last = 0usize;
    let streams = crate::audio::decode_mono_scan_all(path, FINE_RATE, cancel, |k, s| {
        while ebs.len() <= k {
            ebs.push((EnvelopeBuilder::new(FINE_RATE, ENV_RATE), 0));
        }
        ebs[k].0.push(s);
        ebs[k].1 += s.len();
        let n = ebs.iter().map(|e| e.1).max().unwrap_or(0);
        if n - last > FINE_RATE as usize * 10 {
            last = n;
            progress(n as f64 / FINE_RATE as f64);
        }
        !cancel.load(Ordering::Relaxed)
    })?;
    if cancel.load(Ordering::Relaxed) {
        return Err(crate::MediaError::Other(tr!("中止しました").into()));
    }
    let mut out = Vec::new();
    let mut ebs = ebs.into_iter();
    for stream in streams {
        // 1 サンプルも出てこなかった音声は空のエンベロープ
        let (eb, n) = ebs.next().unwrap_or_else(|| (EnvelopeBuilder::new(FINE_RATE, ENV_RATE), 0));
        out.push(Env { stream, env: eb.finish(), len: n as f64 / FINE_RATE as f64 });
    }
    Ok(out)
}

fn window(path: &Path, stream: usize, start: f64, dur: f64) -> Result<Vec<f32>> {
    let mut v = Vec::with_capacity((dur * FINE_RATE as f64) as usize + 16);
    decode_mono(path, Some(stream), FINE_RATE, start.max(0.0), Some(dur), |s| {
        v.extend_from_slice(s);
        true
    })?;
    Ok(v)
}

/// `paths[reference]` を基準に、各ファイルのオフセットを求める。基準自身は 0。
/// エンベロープ計算はファイルごとに並列で行う（HDD では同じドライブのものは順番に。`bulk_io::open_scan`）。
pub fn sync_files(paths: &[PathBuf], reference: usize) -> Result<Vec<SyncOutcome>> {
    sync_files_with(paths, reference, &AtomicBool::new(false), &|_, _| {})
}

/// 中止・進み具合の通知つき。progress(ファイル番号, 読み終えた秒数)。中止すると Err。
/// 音声が複数あるファイル（ボイスとワールドを分けた録画など）は全部の音声を読み、基準ファイルの音声との組のうち
/// 一番よく合う組で同期する
pub fn sync_files_with(paths: &[PathBuf], reference: usize, cancel: &AtomicBool, progress: &(dyn Fn(usize, f64) + Sync)) -> Result<Vec<SyncOutcome>> {
    // ファイルごとのスレッドは、呼んだスレッドと同じ集合に（素材を並べる `plan_multicam` からなら裏。`cpu`）
    let work = crate::cpu::current_work();
    let envs: Vec<Result<Vec<Env>>> = std::thread::scope(|sc| {
        let hs: Vec<_> = paths
            .iter()
            .enumerate()
            .map(|(i, p)| {
                sc.spawn(move || {
                    crate::cpu::place_as(work);
                    envelopes_with(p, cancel, &mut |s| progress(i, s))
                })
            })
            .collect();
        hs.into_iter().map(|h| h.join().expect("sync thread panicked")).collect()
    });
    if cancel.load(Ordering::Relaxed) {
        return Err(crate::MediaError::Other(tr!("中止しました").into()));
    }
    // 音声のない（読めない）ファイルは音声なしとして続ける（時刻での仮の同期などに任せる）
    let envs: Vec<Vec<Env>> = envs
        .into_iter()
        .zip(paths)
        .map(|(e, p)| {
            e.unwrap_or_else(|err| {
                eprintln!("自動同期: {} の音声を読めません: {err}", p.display());
                Vec::new()
            })
        })
        .collect();
    let refs = &envs[reference];
    let mut out = Vec::with_capacity(paths.len());
    for (i, file) in envs.iter().enumerate() {
        if i == reference {
            out.push(SyncOutcome { offset_secs: 0.0, confidence: 1.0, refined: true, audio: 0, reference_audio: 0, no_audio: file.iter().all(|e| e.env.is_empty()) });
            continue;
        }
        // 全部の組で粗推定し、信頼度が一番高い組を使う
        let mut best: Option<(usize, usize, lemonteavideo_sync::CoarseResult)> = None;
        for (ri, r) in refs.iter().enumerate() {
            for (k, e) in file.iter().enumerate() {
                let min_overlap = (e.len.min(r.len) * 0.3).clamp(1.0, 30.0);
                if let Some(c) = coarse_offset(&r.env, &e.env, ENV_RATE, min_overlap) {
                    if best.as_ref().is_none_or(|b| c.confidence > b.2.confidence) {
                        best = Some((ri, k, c));
                    }
                }
            }
        }
        let Some((ri, k, c)) = best else {
            out.push(SyncOutcome { offset_secs: 0.0, confidence: 0.0, refined: false, audio: 0, reference_audio: 0, no_audio: file.iter().all(|e| e.env.is_empty()) });
            continue;
        };
        let (r, e) = (&refs[ri], &file[k]);
        // 重なり区間の中央付近 最大 20 秒で精密化
        let ov_start_b = (-c.offset_secs).max(0.0);
        let ov_end_b = e.len.min(r.len - c.offset_secs);
        let win = (ov_end_b - ov_start_b).min(20.0);
        let mut res = SyncOutcome { offset_secs: c.offset_secs, confidence: c.confidence, refined: false, audio: k, reference_audio: ri, no_audio: false };
        if win > 1.0 {
            let b_start = ov_start_b + ((ov_end_b - ov_start_b) - win) / 2.0;
            let margin = 0.1;
            let a_start = (b_start + c.offset_secs - margin).max(0.0);
            // 細かく合わせるための読み直しに失敗しても、粗い結果は使える（`refined` は false のまま）
            let near = window(&paths[i], e.stream, b_start, win).and_then(|bw| Ok((window(&paths[reference], r.stream, a_start, win + 2.0 * margin)?, bw)));
            if let Some(f) = near.ok().and_then(|(aw, bw)| refine_offset(&aw, a_start, &bw, b_start, FINE_RATE, c.offset_secs, 0.03)) {
                res.offset_secs = f;
                res.refined = true;
            }
        }
        out.push(res);
    }
    Ok(out)
}

/// ファイルの録画の開始の時刻の手がかり（ファイル名・メタデータの作成日時・更新日時 - 長さ）。
/// `duration` は素材の長さ（秒。更新日時から開始を出すのに使う）。プロキシではなく元の素材を渡す
pub fn file_times(path: &Path, duration: Option<f64>) -> lemonteavideo_sync::timestamp::FileTimes {
    use lemonteavideo_sync::timestamp::{FileTimes, parse_iso_utc, parse_name};
    let name = path.file_stem().and_then(|s| s.to_str()).and_then(parse_name);
    let metadata = creation_time(path).and_then(|s| parse_iso_utc(&s));
    let modified_start = duration.and_then(|d| {
        let m = std::fs::metadata(path).ok()?.modified().ok()?;
        let secs = m.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs_f64();
        Some(secs - d)
    });
    FileTimes { name, metadata, modified_start }
}

/// コンテナ（なければ最初のストリーム）のメタデータの creation_time
fn creation_time(path: &Path) -> Option<String> {
    crate::init();
    let ictx = ffmpeg_next::format::input(path).ok()?;
    if let Some(v) = ictx.metadata().get("creation_time") {
        return Some(v.to_string());
    }
    ictx.streams().find_map(|s| s.metadata().get("creation_time").map(|v| v.to_string()))
}

/// このパソコンの、現地時刻 - UTC（秒）
pub fn local_utc_offset() -> f64 {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::Time::{GetTimeZoneInformation, TIME_ZONE_INFORMATION};
        let mut tz: TIME_ZONE_INFORMATION = std::mem::zeroed();
        let r = GetTimeZoneInformation(&mut tz);
        // 2 = TIME_ZONE_ID_DAYLIGHT（夏時間中）。UTC = 現地時刻 + Bias（分）
        let bias = tz.Bias + if r == 2 { tz.DaylightBias } else { tz.StandardBias };
        -(bias as f64) * 60.0
    }
    #[cfg(not(windows))]
    0.0
}
