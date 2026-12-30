//! 素材ファイルからマルチカメラのプロジェクトを作る（プローブ → プロキシ検出・検証 → 音声で自動同期）。
//! CLI の `multicam` と MCP サーバーの `create_multicam_project` で共通に使う。

use crate::{MediaError, Result};
use lemonteavideo_core::command::{Command, Editor, NewAngle};
use lemonteavideo_core::{MulticamAudioMode, Project, ProxyOrigin, ProxyRef, Rational, SequenceSettings, io};
pub use lemonteavideo_sync::timestamp::TimeSource;
use lemonteavideo_sync::timestamp::{estimate_local_offset, place_by_time};
use std::path::{Path, PathBuf};

pub struct Built {
    pub project: Project,
    pub multicam_id: String,
    pub timeline_id: String,
    /// 利用者に伝えるべき注意（プロキシの不一致、同期の信頼度が低い など）
    pub warnings: Vec<String>,
    /// 自動同期を中止した（全アングルを 0 秒に揃えてある。手動で調整する）
    pub sync_cancelled: bool,
    /// 同期の信頼度が低いアングルがある
    pub low_confidence: bool,
}

/// これより信頼度の低い音声での同期は当てにしない（先頭に揃える）
pub const MIN_CONFIDENCE: f32 = 0.3;

/// 音声での同期の結果から各素材の同期位置を決める（音声だけ。時刻は使わない）。信頼度が `MIN_CONFIDENCE` 未満・
/// 音声のない素材は先頭に揃える。`names` は注意に出す名前。戻り値の bool は信頼度の低いアングルがあるか
fn place_angles(results: &[crate::autosync::SyncOutcome], names: &[String], warnings: &mut Vec<String>) -> (Vec<f64>, bool) {
    let mut low = false;
    let mut out = Vec::new();
    for (i, r) in results.iter().enumerate() {
        let conf = r.confidence;
        if conf < 0.5 {
            low = true;
        }
        if conf < MIN_CONFIDENCE {
            // 推定がほぼ当てにならない（RTSP 素材など）。でたらめな位置に置くより先頭に揃えて手動調整してもらう
            let why = if r.no_audio { tr!("には音声がないため、音声で同期できませんでした").to_string() } else { tf!("は自動同期できませんでした (信頼度 {conf:.2})") };
            warnings.push(tf!("{} {why}。先頭に揃えて配置しました。同期位置を手動で調整してください (「同期と音声の調整」の「時刻で置く」で、ファイル名などの時刻からおおよその位置に置けます)", names[i]));
            out.push(0.0);
        } else {
            if conf < 0.5 {
                warnings.push(tf!("{} の同期信頼度が低い ({conf:.2})。確認してください", names[i]));
            }
            out.push(r.offset_secs);
        }
    }
    (out, low)
}

/// マルチカメラ `mc` のアングル `target` を、ほかのアングルとのファイルの時刻（ファイル名 → 作成日時 → 更新日時）の差で
/// 置くときの同期位置（利用者が選んだときだけ使う。音声で合わない素材の最終手段）。相手は `reference` のアングルを先に、
/// 比べられなければほかのアングル（今の同期位置を正しいとみなす）。戻り値は (同期位置, 使った時刻)
pub fn time_offset_for_angle(project: &Project, mc: &lemonteavideo_core::Sequence, target: &str, reference: &str) -> std::result::Result<(f64, TimeSource), String> {
    let angles = mc.angles();
    let ti = angles.iter().position(|a| a.id == target).ok_or(tr!("アングルがありません"))?;
    let times: Vec<_> = angles
        .iter()
        .map(|a| match project.media(&a.media_id) {
            Some(m) => crate::autosync::file_times(Path::new(&m.path), m.info.as_ref().map(|i| i.duration.as_f64()).filter(|d| *d > 0.0)),
            None => Default::default(),
        })
        .collect();
    if times[ti] == Default::default() {
        return Err(tf!("{} のファイル名・作成日時・更新日時から時刻を読めません", angles[ti].name));
    }
    let known: Vec<Option<(f64, f32)>> = angles
        .iter()
        .enumerate()
        .map(|(i, a)| (i != ti).then_some((a.offset.as_f64(), if a.id == reference { 1.0 } else { 0.5 })))
        .collect();
    let local = estimate_local_offset(&times).unwrap_or_else(crate::autosync::local_utc_offset);
    let p = place_by_time(&times, &known, local)[ti].ok_or_else(|| tf!("{} と比べられる時刻を持つアングルがほかにありません", angles[ti].name))?;
    Ok((p.offset_secs, p.source))
}

/// プロキシがあればプロキシ（同期の音声読み込みが速い）
pub fn prefer_proxy(f: &Path) -> PathBuf {
    io::find_conventional_proxy(f).unwrap_or_else(|| f.to_path_buf())
}

pub fn build_multicam(files: &[PathBuf], name: &str, sync: bool, audio_mode: MulticamAudioMode) -> Result<Built> {
    build_multicam_with(files, name, sync, audio_mode, &std::sync::atomic::AtomicBool::new(false), &|_, _| {})
}

/// 決まった場所にあるプロキシのうち、元素材と合っていて使えるもの（合わなければ理由を `warnings` に足して None）
fn usable_proxy(f: &Path, info: &lemonteavideo_core::MediaInfo, warnings: &mut Vec<String>) -> Option<PathBuf> {
    use crate::proxy_check::{Severity, check};
    let p = io::find_conventional_proxy(f).filter(|p| p.is_file())?;
    match crate::probe::probe(&p) {
        Ok(pinfo) => {
            let issues = check(info, &pinfo);
            for it in &issues {
                warnings.push(tf!("プロキシ {}: {}", p.display(), it.message));
            }
            if issues.iter().any(|i| i.severity == Severity::Error) {
                warnings.push(tf!("  → {} のプロキシは使いません (元素材で再生します)", p.display()));
                return None;
            }
            Some(p)
        }
        Err(e) => {
            warnings.push(tf!("プロキシを読めません {}: {e}", p.display()));
            None
        }
    }
}

/// 自動同期で音を聞くファイル: プロキシ（軽い）。元の素材に音があるのに、音のないプロキシ（ほかのソフトで作ったものなど）なら、元の素材
fn sync_source(original: &Path, has_audio: bool, proxy: Option<PathBuf>) -> PathBuf {
    let sounds = |p: &PathBuf| !has_audio || !original.is_file() || crate::probe::probe(p).is_ok_and(|i| !i.audio.is_empty());
    proxy.filter(sounds).unwrap_or_else(|| original.to_path_buf())
}

/// 自動同期の中止と進み具合の通知つき。中止した場合は全アングルを 0 秒に揃えて作る。
pub fn build_multicam_with(
    files: &[PathBuf],
    name: &str,
    sync: bool,
    audio_mode: MulticamAudioMode,
    cancel: &std::sync::atomic::AtomicBool,
    progress: &(dyn Fn(usize, f64) + Sync),
) -> Result<Built> {
    if files.is_empty() {
        return Err(MediaError::Other(tr!("ファイルを指定してください").into()));
    }
    let files: Vec<PathBuf> = files.iter().map(std::path::absolute).collect::<std::io::Result<_>>().map_err(|e| MediaError::Other(e.to_string()))?;
    let infos: Vec<_> = files
        .iter()
        .map(|f| crate::probe::probe(f).map_err(|e| MediaError::Other(format!("{}: {e}", f.display()))))
        .collect::<Result<_>>()?;
    let mut warnings = Vec::new();
    // シーケンス設定（解像度・フレームレート・色空間）は先頭の映像に合わせる
    let settings = infos.iter().find_map(|i| i.video.as_ref()).map(|v| settings_for(&v.upright())).unwrap_or_default();
    // プロキシは先に確かめる（使わないものの音で同期しないように）
    let proxies: Vec<Option<PathBuf>> = files.iter().zip(&infos).map(|(f, info)| usable_proxy(f, info, &mut warnings)).collect();
    let mut sync_cancelled = false;
    let mut low_confidence = false;
    let offsets: Vec<f64> = if !sync || files.len() < 2 {
        vec![0.0; files.len()]
    } else {
        let srcs: Vec<PathBuf> = files.iter().zip(&proxies).zip(&infos).map(|((f, p), info)| sync_source(f, !info.audio.is_empty(), p.clone())).collect();
        match crate::autosync::sync_files_with(&srcs, 0, cancel, progress) {
            Ok(r) => {
                let names: Vec<String> = files.iter().map(|f| f.display().to_string()).collect();
                let (p, low) = place_angles(&r, &names, &mut warnings);
                low_confidence = low;
                p
            }
            Err(_) if cancel.load(std::sync::atomic::Ordering::Relaxed) => {
                sync_cancelled = true;
                warnings.push(tr!("自動同期を中止しました。全アングルを 0 秒に揃えてあります。「同期と音声の調整」で合わせてください").into());
                vec![0.0; files.len()]
            }
            Err(e) => return Err(e),
        }
    };
    let mut ed = Editor::new(Project::new(name, settings.clone()));
    let ce = |e: lemonteavideo_core::command::CommandError| MediaError::Other(e.to_string());
    let mut angles = Vec::new();
    for (i, (f, info)) in files.iter().zip(infos).enumerate() {
        let proxy = proxies[i].as_ref().map(|p| ProxyRef { path: p.to_string_lossy().into_owned(), relative_path: None, home_path: None, origin: ProxyOrigin::Auto, source_fx: None, alpha: crate::proxy::carries_alpha(Some(&info), p) });
        let fp = io::fingerprint(f).ok();
        let o = ed.apply(Command::AddMedia { path: f.to_string_lossy().into_owned(), info: Some(info), proxy, fingerprint: fp }).map_err(ce)?;
        let off = offsets[i];
        angles.push(NewAngle {
            media_id: o.created[0].clone(),
            name: Some(f.file_stem().unwrap_or_default().to_string_lossy().into_owned()),
            // サンプル精度（1/48000 秒）で保存
            offset: Rational::from_seconds_f64(off, 48000),
            vr: None,
        });
    }
    let multicam_id = ed.apply(Command::CreateMulticam { name: name.to_string(), angles, settings: Some(settings) }).map_err(ce)?.created[0].clone();
    let timeline_id = ed
        .apply(Command::CreateMulticamTimeline { name: tf!("{name} 編集"), multicam_id: multicam_id.clone(), audio_mode })
        .map_err(ce)?
        .created[0]
        .clone();
    Ok(Built { project: ed.project, multicam_id, timeline_id, warnings, sync_cancelled, low_confidence })
}

/// プロジェクトに読み込み済みの素材からマルチカメラを作るための計算結果
#[derive(Debug, Clone)]
pub struct MulticamPlan {
    pub angles: Vec<NewAngle>,
    pub settings: SequenceSettings,
    pub warnings: Vec<String>,
    /// 自動同期を中止した（全アングルを 0 秒に揃えた）
    pub sync_cancelled: bool,
    /// 同期の信頼度が低いアングルがある
    pub low_confidence: bool,
}

/// プロジェクトに読み込み済みの素材（`media_ids` の順、先頭が基準）を音声で同期し、マルチカメラのアングルを決める。
/// 同期にはプロキシがあればプロキシを使う（同じ音声で読み込みが軽い）
pub fn plan_multicam(
    project: &Project,
    media_ids: &[String],
    cancel: &std::sync::atomic::AtomicBool,
    progress: &(dyn Fn(usize, f64) + Sync),
) -> Result<MulticamPlan> {
    // 裏の解析: 前面の計算（合成・プレビューのデコード）と別のコアに載せる（載せ分けをするときだけ。`cpu`）
    let _cpu = crate::cpu::enter(crate::cpu::Work::Background);
    if media_ids.len() < 2 {
        return Err(MediaError::Other(tr!("2 つ以上の素材を選んでください").into()));
    }
    let mut paths = Vec::new();
    let mut names = Vec::new();
    for id in media_ids {
        let m = project.media(id).ok_or_else(|| MediaError::Other(tf!("素材 {id} がありません")))?;
        let px = m.proxy.as_ref().map(|p| PathBuf::from(&p.path)).filter(|p| p.exists());
        paths.push(sync_source(Path::new(&m.path), m.info.as_ref().is_none_or(|i| !i.audio.is_empty()), px));
        names.push(std::path::Path::new(&m.path).file_stem().unwrap_or_default().to_string_lossy().into_owned());
    }
    let settings = media_ids.iter().find_map(|id| settings_for_media(project.media(id)?)).unwrap_or_default();
    let mut warnings = Vec::new();
    let mut sync_cancelled = false;
    let mut low_confidence = false;
    let offsets: Vec<f64> = match crate::autosync::sync_files_with(&paths, 0, cancel, progress) {
        Ok(r) => {
            let (p, low) = place_angles(&r, &names, &mut warnings);
            low_confidence = low;
            p
        }
        Err(_) if cancel.load(std::sync::atomic::Ordering::Relaxed) => {
            sync_cancelled = true;
            warnings.push(tr!("自動同期を中止しました。全アングルを 0 秒に揃えてあります。「同期と音声の調整」で合わせてください").into());
            vec![0.0; paths.len()]
        }
        Err(e) => return Err(e),
    };
    let mut angles = Vec::new();
    for (i, id) in media_ids.iter().enumerate() {
        angles.push(NewAngle { media_id: id.clone(), name: Some(names[i].clone()), offset: Rational::from_seconds_f64(offsets[i], 48000), vr: None });
    }
    Ok(MulticamPlan { angles, settings, warnings, sync_cancelled, low_confidence })
}

/// 素材に合わせた設定（`settings_for`）。VR の種類は、手で決めたものも（`Media::vr_kind`）。映像がなければ None
pub fn settings_for_media(m: &lemonteavideo_core::Media) -> Option<SequenceSettings> {
    let v = m.video_out()?;
    Some(SequenceSettings { vr: m.vr_kind(), ..settings_for(&v) })
}

/// 映像素材に合わせたシーケンス設定（解像度・フレームレート・色空間）
pub fn settings_for(v: &lemonteavideo_core::VideoInfo) -> SequenceSettings {
    SequenceSettings {
        width: v.width / 2 * 2,
        height: v.height / 2 * 2,
        // NTSC に近い値 (2997/100 など、素材によっては丸めて記録されている) は正しい分数に
        frame_rate: lemonteavideo_core::time::near_ntsc(v.frame_rate).unwrap_or(v.frame_rate),
        sample_rate: 48000,
        // 印のない小さな映像（DV・DVD・古い AVI など）は BT.601（`codecs::untagged`。「変換」・ほかの再生ソフトと同じ見方）
        // RGB で記録したものは、プロキシ（BT.709 で作る）と合うように BT.709
        color_space: v.color_space.unwrap_or_else(|| if crate::probe::is_rgb(&v.pix_fmt) { Default::default() } else { crate::codecs::untagged(v.width, v.height) }),
        chroma: lemonteavideo_core::Chroma::from_pix_fmt(&v.pix_fmt),
        bit_depth: lemonteavideo_core::BitDepth::from_pix_fmt(&v.pix_fmt),
        color_extended: false,
        edit_extended: false,
        non_drop_frame: false,
        loudness: Default::default(),
        audio_processing: Default::default(),
        audio_layout: Default::default(),
        // HDR のマスタリングの情報は素材のものを受け継ぐ (A87)
        hdr_mastering: v.hdr,
        vr: v.vr,
        ..Default::default()
    }
}

/// 書き出し・プロキシ作成・無劣化カットに使う ffmpeg.exe（`crate::ffmpeg_exe::find`）
pub fn find_ffmpeg() -> PathBuf {
    crate::ffmpeg_exe::find()
}
