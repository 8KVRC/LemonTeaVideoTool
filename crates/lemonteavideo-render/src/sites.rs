//! 動画サイト向けの書き出し（書き出しの画面の「動画サイト向け」）。サイト・アカウントごとの上限と形式の表と、設定の決め方は、「変換」と共通なので media の
//! `sites` にある。ここは、タイムラインから書き出す分（`source`・`export`）。
//!
//! 色: SDR のサイトに HDR・BT.601 のタイムラインを書き出すときは、タイムラインの色のまま合成し、仕上げ（`finish`）で BT.709 にする。
//! 書き出したあとに大きさを確かめ、超えていたら最大ビットレートを下げて書き直す（2 回まで）。

use crate::{ExportReport, ExportSpec, Progress};
use anyhow::{bail, Context, Result};
use lemonteavideo_core::{AudioProcessing, BitDepth, Chroma, Project, Rational};
pub use lemonteavideo_media::sites::*;

/// 大きさが上限を超えたときに書き直す回数
const RETRIES: u32 = 2;

/// サイト・アカウント・選択とタイムラインから、書き出しの設定を決める。書き出せないときはその理由
pub fn plan(p: &Profile, o: &Options, s: &Source) -> Result<Plan, String> {
    lemonteavideo_media::sites::plan(p, o, s).map_err(|r| r.timeline_text())
}

/// 書き出すタイムライン `timeline_id` の情報
pub fn source(project: &Project, timeline_id: &str) -> Option<Source> {
    source_checked(project, timeline_id, None)
}

/// `source` の、ビットパーフェクトを調べた結果 (`bitperfect::check`) を渡す版（画面では調べた結果を使い回す）。
/// ビットパーフェクトのタイムラインで `checked` が None なら、ここで調べる
pub fn source_checked(
    project: &Project,
    timeline_id: &str,
    checked: Option<&std::result::Result<crate::bitperfect::Plan, Vec<crate::bitperfect::Problem>>>,
) -> Option<Source> {
    let seq = project.sequence(timeline_id)?;
    let s = &seq.settings;
    let mut channels = crate::mixer::mix_layout(project, timeline_id).channels() as u32;
    let own;
    let checked = match checked {
        Some(c) => Some(c),
        None if s.audio_processing == AudioProcessing::BitPerfect => {
            own = crate::bitperfect::check(project, timeline_id);
            Some(&own)
        }
        None => None,
    };
    let bit_perfect = checked.filter(|_| s.audio_processing == AudioProcessing::BitPerfect).map(|c| match c {
        Ok(bp) => {
            channels = bp.channels.max(1);
            Ok(bp.sample)
        }
        Err(ps) => Err(tf!("ビットパーフェクトで書き出せない箇所が {} 件あります (タイムラインの上に一覧)", ps.len())),
    });
    // 尺は書き出しと同じく、フレームに切り捨てた長さ（`crate::export`）
    let fps = s.frame_rate;
    let frames = project.sequence_duration(seq).to_frames_floor(fps);
    Some(Source {
        width: s.width,
        height: s.height,
        fps: fps.as_f64(),
        seconds: Rational::from_frames(frames, fps).as_f64(),
        channels,
        sample_rate: s.sample_rate.max(1),
        bit_depth: s.bit_depth,
        color_space: s.color_space,
        vr: s.vr.is_vr(),
        bit_perfect,
    })
}

/// 動画サイト向けの書き出しの結果
#[derive(Debug, Clone)]
pub struct SiteReport {
    pub report: ExportReport,
    pub plan: Plan,
    pub encoder: Encoder,
    /// 書き出したファイルの大きさ（バイト）
    pub bytes: u64,
    /// 書き出した回数（上限を超えて書き直したら 2 以上）
    pub attempts: u32,
}

impl SiteReport {
    /// 結果の文（「動画サイト向け: 1920x1080・H.265 (hevc_nvenc)・SDR (BT.709) 8 bpc・PCM 24-bit・123 MB (上限 256 GB)」）。
    /// メインの窓の下の欄にも出るので、サイトの名前は入れない
    pub fn summary(&self) -> String {
        let redo = if self.attempts > 1 { tf!("・大きさが上限を超えたので {} 回書き直しました", self.attempts - 1) } else { String::new() };
        tf!(
            "動画サイト向け: {}x{}・{} ({})・{}・{}・{} (上限 {}){redo}",
            self.plan.size.0,
            self.plan.size.1,
            self.encoder.codec_label(),
            self.encoder.name(),
            color_label(&self.plan),
            self.plan.audio_label(),
            bytes_label(self.bytes),
            bytes_label(self.plan.limit_bytes)
        )
    }
}

/// 動画サイト向けに書き出す。`spec` からは timeline_id・output・ffmpeg・hw・cancel・gpu を使い、ほか（エンコーダーの引数・大きさ・
/// 色差・ビット深度・範囲 (全体)・プロキシ (使わない)・チャプター (入れない)）はここで決める
pub fn export(project: &Project, spec: &ExportSpec, o: &Options, progress: impl FnMut(&Progress)) -> Result<SiteReport> {
    export_profile(project, spec, o.profile(), o, progress)
}

/// `export` の、上限と形式を指定する版（確かめ用に小さな上限でも試せるように）
pub fn export_profile(project: &Project, spec: &ExportSpec, p: &Profile, o: &Options, mut progress: impl FnMut(&Progress)) -> Result<SiteReport> {
    let src = source(project, &spec.timeline_id).context(tr!("書き出すタイムラインがありません"))?;
    let mut plan = plan(p, o, &src).map_err(anyhow::Error::msg)?;
    let Some(enc) = pick_encoder(&spec.ffmpeg, &plan, p.cq) else {
        let codec = if lemonteavideo_core::edition::NEW_CODECS { "H.265/HEVC" } else { "H.264" };
        bail!(tf!("この PC で使える {} のエンコーダーがありません ({} を試しました)", codec, Encoder::ORDER.iter().map(|e| e.name()).collect::<Vec<_>>().join(tr!("・"))));
    };
    let mut attempt = 1;
    loop {
        let mut args = fitted_args(enc, &plan, p.cq);
        // ビットパーフェクトは素材のサンプルのまま
        if src.bit_perfect.is_none() {
            crate::set_dither(&mut args, o.dither);
        }
        let s = ExportSpec {
            encoder_args: args,
            range: None,
            size: plan.scaled.then_some(plan.size),
            use_proxy: false,
            chroma: Some(Chroma::Yuv420),
            bit_depth: Some(plan.bit_depth),
            chapters: false,
            // HDR・BT.601 のタイムラインは、そのまま合成してから BT.709 にする (`finish`。動画の素材の値は、タイムラインの色空間のものとして
            // 使われるので、タイムラインの色空間だけを書き換えると、動画だけが変換されずに白っぽくなる)
            sdr: plan.color_out != plan.color_in,
            ..spec.clone_light()
        };
        let report = crate::export(project, &s, |pr| {
            if attempt > 1 && pr.phase == tr!("映像") {
                progress(&Progress { phase: tr!("映像 (大きさを下げて書き直し)"), ..pr.clone() });
            } else {
                progress(pr);
            }
        })?;
        // 書き出しのときにエンコーダーが使えず、ほかのもの (最大ビットレートの指定がない) に差し替わったら、上限を守れないので止める
        if report.video_encoder != enc.name() {
            let _ = std::fs::remove_file(&spec.output);
            bail!(
                tf!("映像のエンコーダー {} が書き出しのときに使えなくなりました (ほかの書き出しが GPU を使っているなど)。大きさの上限を守れないため、書き出したファイルを消しました。もう一度書き出してください",
                enc.name())
            );
        }
        let bytes = std::fs::metadata(&spec.output).with_context(|| spec.output.display().to_string())?.len();
        if bytes <= plan.limit_bytes {
            // 10 bpc を書けないエンコーダー (GPU のエンコーダーがない PC) では 8 bpc で書き出しているので、結果もそう伝える (理由は `encoder_note`)
            if !crate::presets::keeps_depth(&spec.ffmpeg, enc.name(), Chroma::Yuv420.pix_fmt_depth(plan.bit_depth)) {
                plan.bit_depth = BitDepth::Eight;
            }
            return Ok(SiteReport { report, plan, encoder: enc, bytes, attempts: attempt });
        }
        if attempt > RETRIES {
            // 上限を超えたファイルは投稿できないので残さない
            let _ = std::fs::remove_file(&spec.output);
            bail!(
                tf!("書き出したファイル ({}) が大きさの上限 ({}) を超えました。{} 回書き直しても収まらなかったので、ファイルを消しました",
                bytes_label(bytes),
                bytes_label(plan.limit_bytes),
                RETRIES)
            );
        }
        eprintln!("動画サイト向け: {} が上限 {} を超えたので、映像のビットレートを下げて書き直します", bytes_label(bytes), bytes_label(plan.limit_bytes));
        shrink(&mut plan, bytes);
        attempt += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lemonteavideo_core::ColorSpace;
    use lemonteavideo_media::pcm_reader::PcmSample;

    const MB: u64 = 1_000_000;

    fn src(w: u32, h: u32, fps: f64, seconds: f64) -> Source {
        Source { width: w, height: h, fps, seconds, channels: 2, sample_rate: 48000, bit_depth: BitDepth::Ten, color_space: ColorSpace::Bt709, vr: false, bit_perfect: None }
    }

    fn opts(site: Site, account: Account) -> Options {
        Options { site, account, ..Default::default() }
    }

    /// X は、96 kHz より高い PCM を受け取らないので、半分のレートにする。ほかのサイトは、タイムラインのまま
    #[test]
    fn x_gets_a_rate_it_accepts() {
        for (rate, want) in [(48000, None), (96000, None), (176_400, Some("88200")), (192_000, Some("96000"))] {
            for site in Site::ALL {
                let pl = plan(profile(site, Account::Free), &opts(site, Account::Free), &Source { sample_rate: rate, ..src(1280, 720, 30.0, 30.0) }).unwrap();
                let a = encoder_args(Encoder::Nvenc, &pl, 18);
                let ar = a.windows(2).find(|w| w[0] == "-ar").map(|w| w[1].as_str());
                assert!(matches!(pl.audio, Audio::Pcm(_)) && ar == want.filter(|_| site == Site::X), "{site:?} {rate}: {a:?}");
            }
        }
    }

    /// 音声なし: 音声のぶんの大きさを使わず、ビットパーフェクトの決まり (サイトが受け取れない形式・書き出せない箇所) も関係ない
    #[test]
    fn no_audio() {
        for site in Site::ALL {
            for account in Account::ALL {
                let p = profile(site, account);
                let on = opts(site, account);
                let off = Options { no_audio: true, high_quality: true, dither: Some(true), ..on };
                let s = src(1280, 720, 30.0, 120.0);
                let (a, b) = (plan(p, &on, &s).unwrap(), plan(p, &off, &s).unwrap());
                assert_eq!((b.audio, b.audio_bps, b.audio_label().as_str()), (Audio::None, 0, "音声なし"));
                assert!(b.video_max_bps >= a.video_max_bps && b.size == a.size);
                let mut args = encoder_args(Encoder::Nvenc, &b, p.cq);
                crate::set_dither(&mut args, off.dither);
                assert_eq!(args.last().map(String::as_str), Some("-an"), "{args:?}");
                assert!(!args.iter().any(|x| x == "-c:a" || x == "-af"));
                for bp in [Err("書き出せない箇所".to_string()), Ok(PcmSample::F64)] {
                    assert_eq!(plan(p, &off, &Source { bit_perfect: Some(bp), sample_rate: 192000, ..s.clone() }).unwrap().audio, Audio::None);
                }
            }
        }
    }

    /// 実際に書き出す: 2560x1440 30 fps 2 秒の文字のタイムラインを、各サイトの設定で。形式・解像度・音声・大きさを確かめる。
    /// 小さな上限 (書き直しが要る) でも上限に収まるか。H.265 のエンコーダーがなければ飛ばす
    #[test]
    fn export_each_profile() {
        use lemonteavideo_core::command::Command;
        use lemonteavideo_core::Rational;
        let ff = lemonteavideo_media::builder::find_ffmpeg();
        if !ff.exists() {
            eprintln!("ffmpeg がないので飛ばす");
            return;
        }
        let st = lemonteavideo_core::SequenceSettings { width: 2560, height: 1440, frame_rate: Rational::integer(30), ..Default::default() };
        let mut ed = lemonteavideo_core::Editor::new(Project::new("t", st.clone()));
        let s = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: Some(st) }).unwrap().created[0].clone();
        let v = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: lemonteavideo_core::TrackKind::Video, name: "V1".into() }).unwrap().created[0].clone();
        let text = lemonteavideo_core::ClipSource::Text { text: "動画サイト".into(), style: Default::default() };
        ed.apply(Command::AddClip { timeline_id: s.clone(), track_id: v, source: text, start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::integer(2), link: None }).unwrap();
        let src = source(&ed.project, &s).unwrap();
        let probe_plan = plan(profile(Site::X, Account::Free), &opts(Site::X, Account::Free), &src).unwrap();
        if pick_encoder(&ff, &probe_plan, 18).is_none() {
            eprintln!("H.265 のエンコーダーがないので飛ばす");
            return;
        }
        let out = std::env::temp_dir().join(format!("lemonteavideo-test-site-{}.mov", std::process::id()));
        let spec = ExportSpec {
            timeline_id: s.clone(),
            output: out.clone(),
            ffmpeg: ff.clone(),
            encoder_args: Vec::new(),
            range: None,
            size: None,
            use_proxy: false,
            decode: lemonteavideo_media::vram::DecodeMode::Cpu,
            cancel: None,
            chroma: None,
            bit_depth: None,
            chapters: false,
            gpu: None,
            frame_rate: None,
            sdr: false,
            alpha: Default::default(),
        };
        let cases = [
            (opts(Site::YouTube, Account::Free), (2560, 1440), "pcm_f32le"),
            (opts(Site::Niconico, Account::Free), (1280, 720), "pcm_s16le"),
            (opts(Site::Niconico, Account::Premium), (1920, 1080), "pcm_s16le"),
            (opts(Site::X, Account::Free), (1280, 720), "pcm_s16le"),
            (opts(Site::X, Account::Premium), (2560, 1440), "pcm_s16le"),
        ];
        for (o, size, pcm) in cases {
            let r = export(&ed.project, &spec, &o, |_| {}).unwrap_or_else(|e| panic!("{:?}: {e:#}", o));
            eprintln!("{}", r.summary());
            let info = lemonteavideo_media::probe::probe(&out).unwrap();
            let vi = info.video.unwrap();
            assert_eq!((vi.width, vi.height), size, "{o:?}");
            assert_eq!(vi.codec, "hevc", "{o:?}");
            assert_eq!(r.plan.audio, Audio::Pcm(pcm), "{o:?}");
            assert_eq!(info.audio.first().map(|a| a.codec.as_str()), Some(pcm), "{o:?}");
            // 映像と音声の 2 本だけ (タイムコードのトラックを入れない)
            let n = std::process::Command::new(ff.with_file_name(lemonteavideo_media::ffmpeg_exe::PROBE_EXE)).args(["-v", "error", "-show_entries", "stream=index", "-of", "csv=p=0"]).arg(&out).output();
            if let Ok(n) = n {
                assert_eq!(String::from_utf8_lossy(&n.stdout).lines().count(), 2, "{o:?}");
            }
            assert_eq!(std::fs::metadata(&out).unwrap().len(), r.bytes);
            assert!(r.bytes <= o.profile().max_bytes);
            assert_eq!(r.attempts, 1);
        }
        // 音声なし: 映像の 1 本だけ
        let r = export(&ed.project, &spec, &Options { no_audio: true, ..opts(Site::X, Account::Free) }, |_| {}).unwrap();
        eprintln!("{}", r.summary());
        assert!(r.summary().contains("音声なし") && r.report.no_audio);
        let info = lemonteavideo_media::probe::probe(&out).unwrap();
        assert!(info.audio.is_empty() && info.video.is_some_and(|v| v.codec == "hevc"));
        // HDR (BT.2020 PQ / HLG・10 bpc) のタイムライン: YouTube は HDR のまま (PQ はマスタリングディスプレイの情報も)、niconico は SDR に変換
        let probe_exe = ff.with_file_name(lemonteavideo_media::ffmpeg_exe::PROBE_EXE);
        for (cs, site, want) in [
            (ColorSpace::Bt2020Pq, Site::YouTube, ("bt2020", "smpte2084", "bt2020nc", "yuv420p10le")),
            (ColorSpace::Bt2020Hlg, Site::YouTube, ("bt2020", "arib-std-b67", "bt2020nc", "yuv420p10le")),
            (ColorSpace::Bt2020Pq, Site::Niconico, ("bt709", "bt709", "bt709", "yuv420p")),
        ] {
            let mut st = ed.project.sequence(&s).unwrap().settings.clone();
            st.color_space = cs;
            st.bit_depth = BitDepth::Ten;
            let mut e2 = lemonteavideo_core::Editor::new(ed.project.clone());
            e2.apply(Command::SetTimelineSettings { timeline_id: s.clone(), settings: st, adjust: None }).unwrap();
            let o = opts(site, Account::Free);
            let r = export(&e2.project, &spec, &o, |_| {}).unwrap_or_else(|e| panic!("{cs:?} {site:?}: {e:#}"));
            eprintln!("{}", r.summary());
            // 10 bpc を書けないエンコーダーでは 8 bpc になり、結果の文とお知らせがそう伝える
            let deep = r.plan.bit_depth == BitDepth::Ten;
            let hdr = want.3 != "yuv420p";
            assert_eq!(r.summary().contains("10 bpc"), hdr && deep, "{}", r.summary());
            if hdr {
                assert_eq!(r.report.encoder_note.as_deref().is_some_and(|n| n.contains("8 bpc")), !deep, "{:?}", r.report.encoder_note);
            }
            let pix = if deep { want.3 } else { "yuv420p" };
            if !probe_exe.exists() {
                continue;
            }
            let q = |entries: &str| {
                let o = std::process::Command::new(&probe_exe).args(["-v", "error", "-select_streams", "v:0", "-show_entries", entries, "-of", "default=nw=1:nk=1"]).arg(&out).output().unwrap();
                String::from_utf8_lossy(&o.stdout).lines().map(str::to_string).collect::<Vec<_>>()
            };
            assert_eq!(q("stream=color_primaries,color_transfer,color_space,pix_fmt"), {
                // ffprobe の並びは pix_fmt・color_space・color_transfer・color_primaries
                vec![pix.to_string(), want.2.to_string(), want.1.to_string(), want.0.to_string()]
            }, "{cs:?} {site:?}");
            let side = q("stream_side_data=side_data_type");
            assert_eq!(side.iter().any(|l| l.contains("Mastering display")), cs == ColorSpace::Bt2020Pq && site == Site::YouTube, "{cs:?} {site:?}: {side:?}");
        }
        // 小さな上限 (2 秒で 3 MB。容器の見積もりが 2 MB あるので、映像は 1.6 Mbps ほど・音声は AAC になる): 上限に収まる
        let tiny = Profile { max_bytes: 3 * MB, ..profile(Site::X, Account::Free).clone() };
        let o = Options { high_quality: false, ..opts(Site::X, Account::Free) };
        match export_profile(&ed.project, &spec, &tiny, &o, |_| {}) {
            Ok(r) => {
                eprintln!("小さな上限: {}", r.summary());
                assert!(matches!(r.plan.audio, Audio::Aac(_)), "{:?}", r.plan.audio);
                assert!(r.bytes <= 3 * MB);
            }
            Err(e) => {
                // 文字だけの画面は小さく収まるはずだが、収まらなければ理由を知らせる
                assert!(format!("{e:#}").contains("超えました"), "{e:#}");
            }
        }
        let _ = std::fs::remove_file(&out);
    }
}
