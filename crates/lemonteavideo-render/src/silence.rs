//! 無音の区間を探す（「無音の区間をまとめて切る」）: タイムラインの音声をミックスして、音量がしきい値より小さい時間が
//! 決めた長さ以上続く所を探す。切る範囲は前後に少し音を残し、フレームの境にそろえる（`Command::CutRanges` に渡す）。

use anyhow::Result;
use lemonteavideo_core::{Project, Rational};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// 調べるときのサンプリングレート（無音かどうかだけなので低くてよい）
const RATE: u32 = 16000;
/// 音量を測る窓（10 ms）
const WINDOW: usize = (RATE / 100) as usize;
/// 一度にミックスする長さ（1 秒）
const CHUNK: usize = RATE as usize;

/// 探し方
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Settings {
    /// これより小さい音量 (dBFS、窓ごとの RMS。チャンネルのうち大きいほう) を無音とみなす
    pub threshold_db: f64,
    /// 無音がこれ以上続けば切る（秒）
    pub min_seconds: f64,
    /// 切る範囲の前後に残す長さ（秒。音の頭や余韻を切らないように）
    pub keep_seconds: f64,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { threshold_db: -45.0, min_seconds: 1.0, keep_seconds: 0.2 }
    }
}

/// 見つけた無音の区間（切る範囲。フレームの境）
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Span {
    pub start: Rational,
    pub end: Rational,
}

impl Span {
    pub fn seconds(&self) -> f64 {
        (self.end - self.start).as_f64()
    }
}

/// タイムライン `seq_id` の無音の区間を探す。`progress` は 0〜1。`cancel` で止めると Err
pub fn find(project: &Project, seq_id: &str, s: &Settings, cancel: &AtomicBool, progress: &mut dyn FnMut(f64)) -> Result<Vec<Span>> {
    let seq = project.sequence(seq_id).ok_or_else(|| anyhow::anyhow!(tr!("タイムラインがありません")))?;
    let fps = seq.settings.frame_rate;
    let dur = project.sequence_duration(seq);
    let total = (dur.as_f64() * RATE as f64).round().max(0.0) as usize;
    let mut mixer = crate::mixer::Mixer::<f32>::new(Arc::new(project.clone()), seq_id, RATE, false);
    let ch = mixer.layout().channels().max(1);
    let thr = 10f64.powf(s.threshold_db / 20.0);
    let mut quiet = Vec::with_capacity(total / WINDOW + 1);
    let mut buf = vec![0f32; CHUNK * ch];
    let mut pos = 0usize;
    while pos < total {
        if cancel.load(Ordering::Relaxed) {
            anyhow::bail!(tr!("止めました"));
        }
        let n = CHUNK.min(total - pos);
        buf[..n * ch].fill(0.0);
        mixer.render(pos as i64, n, &mut buf[..n * ch])?;
        // 読めない素材の所を無音とみなすと、中身のある所を切ってしまう
        if let Some(e) = mixer.problem() {
            anyhow::bail!(tf!("読めない音声があるので、無音の区間を探せません: {e}"));
        }
        for w in buf[..n * ch].chunks(WINDOW * ch) {
            quiet.push(window_rms(w, ch) < thr);
        }
        pos += n;
        progress(pos as f64 / total.max(1) as f64);
    }
    Ok(spans(&quiet, WINDOW as f64 / RATE as f64, dur, fps, s))
}

/// 窓の RMS（チャンネルのうち大きいほう）
fn window_rms(w: &[f32], ch: usize) -> f64 {
    let frames = (w.len() / ch).max(1);
    (0..ch)
        .map(|c| (w.iter().skip(c).step_by(ch).map(|&x| x as f64 * x as f64).sum::<f64>() / frames as f64).sqrt())
        .fold(0.0, f64::max)
}

/// 窓ごとの無音 `quiet`（1 つ `win` 秒）から切る範囲を決める: `min_seconds` 以上続く無音の、前後に `keep_seconds` を残した所。
/// タイムラインの頭と終わりに接する無音は、その側には残さない。範囲はフレームの境へ内側にそろえる
fn spans(quiet: &[bool], win: f64, dur: Rational, fps: Rational, s: &Settings) -> Vec<Span> {
    let mut out = Vec::new();
    let end_t = dur.as_f64();
    let mut i = 0;
    while i < quiet.len() {
        if !quiet[i] {
            i += 1;
            continue;
        }
        let j = quiet[i..].iter().position(|q| !q).map_or(quiet.len(), |k| i + k);
        let (a, b) = (i as f64 * win, (j as f64 * win).min(end_t));
        i = j;
        if b - a < s.min_seconds {
            continue;
        }
        let a = if a <= 0.0 { 0.0 } else { a + s.keep_seconds };
        let b = if b >= end_t - 1e-9 { end_t } else { b - s.keep_seconds };
        // フレームの境へ内側に（頭は切り上げ、終わりは切り捨て。タイムラインの終わりはそのまま）
        let fa = Rational::from_seconds_f64(a, 1_000_000).to_frames_floor(fps);
        let fa = if Rational::from_frames(fa, fps).as_f64() < a - 1e-9 { fa + 1 } else { fa };
        let start = Rational::from_frames(fa, fps);
        let end = if b >= end_t { dur } else { Rational::from_frames(Rational::from_seconds_f64(b, 1_000_000).to_frames_floor(fps), fps) };
        if end > start {
            out.push(Span { start, end });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn st() -> Settings {
        Settings { threshold_db: -40.0, min_seconds: 1.0, keep_seconds: 0.2 }
    }

    /// 窓の無音の並びから: 短い無音は切らない。前後に残す。頭と終わりの無音は端まで切る。フレームの境
    #[test]
    fn spans_from_windows() {
        let fps = Rational::integer(10);
        // 0.1 秒の窓: 0〜1.5 秒は無音 (頭)、1.5〜3 秒は音、3〜3.5 秒は無音 (短い)、3.5〜5 秒は音、5〜7 秒は無音、7〜8 秒は音、8〜10 秒は無音 (終わり)
        let mut q = Vec::new();
        for (n, quiet) in [(15, true), (15, false), (5, true), (15, false), (20, true), (10, false), (20, true)] {
            q.extend(std::iter::repeat(quiet).take(n));
        }
        let got = spans(&q, 0.1, Rational::integer(10), fps, &st());
        let secs: Vec<(f64, f64)> = got.iter().map(|s| (s.start.as_f64(), s.end.as_f64())).collect();
        let want = [(0.0, 1.3), (5.2, 6.8), (8.2, 10.0)];
        assert_eq!(secs.len(), want.len(), "{secs:?}");
        for (g, w) in secs.iter().zip(want) {
            assert!((g.0 - w.0).abs() < 1e-6 && (g.1 - w.1).abs() < 1e-6, "{secs:?}");
        }
    }

    /// 実際のミックスから: 2 秒の音・3 秒の空き・2 秒の音のタイムラインで、空きの前後 0.2 秒を残した所が見つかる
    #[test]
    fn finds_gap_in_timeline() {
        use lemonteavideo_core::command::{Command, Editor};
        use lemonteavideo_core::*;
        let d = std::env::temp_dir().join(format!("lemonteavideo-silence-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let wav = d.join("n.wav");
        crate::bitperfect::tests::write_wav(&wav, 16, 48000, 2, 48000 * 3, 5);
        let st = SequenceSettings { frame_rate: Rational::integer(30), ..Default::default() };
        let mut ed = Editor::new(Project::new("t", st.clone()));
        let seq = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: Some(st) }).unwrap().created[0].clone();
        let tr = ed.apply(Command::AddTrack { timeline_id: seq.clone(), kind: TrackKind::Audio, name: "A1".into() }).unwrap().created[0].clone();
        let info = MediaInfo {
            video_tracks: Vec::new(),
            duration: Rational::integer(3),
            video: None,
            audio: vec![AudioInfo { stream_index: 0, codec: "pcm_s16le".into(), channels: 2, sample_rate: 48000, title: None }],
        };
        let m = ed.apply(Command::AddMedia { path: wav.to_string_lossy().into(), info: Some(info), proxy: None, fingerprint: None }).unwrap().created[0].clone();
        for start in [0, 5] {
            let src = ClipSource::Media { media_id: m.clone(), stream_index: None };
            ed.apply(Command::AddClip { timeline_id: seq.clone(), track_id: tr.clone(), source: src, start: Rational::integer(start), source_in: Rational::ZERO, duration: Rational::integer(2), link: None }).unwrap();
        }
        let got = find(&ed.project, &seq, &Settings::default(), &AtomicBool::new(false), &mut |_| {}).unwrap();
        let secs: Vec<(f64, f64)> = got.iter().map(|s| (s.start.as_f64(), s.end.as_f64())).collect();
        assert_eq!(secs.len(), 1, "{secs:?}");
        assert!((secs[0].0 - 2.2).abs() < 0.05 && (secs[0].1 - 4.8).abs() < 0.05, "{secs:?}");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn rms_takes_louder_channel() {
        let w = [0.5f32, 0.0, -0.5, 0.0];
        assert!((window_rms(&w, 2) - 0.5).abs() < 1e-9);
    }
}
