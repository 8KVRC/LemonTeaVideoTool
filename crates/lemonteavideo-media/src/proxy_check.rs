//! プロキシと元素材の整合性チェック。
//! プロキシは元素材と同じ時間軸で再生・同期・カット位置決めに使うため、長さやフレームレートが
//! ずれていると編集結果が書き出しでずれる。読み込み時に検証して警告する。

use lemonteavideo_core::MediaInfo;

#[derive(Debug, Clone, PartialEq)]
pub enum Severity {
    /// 使えるが注意
    Warning,
    /// 時間軸がずれるので使うべきでない
    Error,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Issue {
    pub severity: Severity,
    pub message: String,
}

pub fn check(original: &MediaInfo, proxy: &MediaInfo) -> Vec<Issue> {
    let mut out = Vec::new();
    let mut push = |severity, message: String| out.push(Issue { severity, message });
    match (&original.video, &proxy.video) {
        (Some(o), Some(p)) => {
            if o.frame_rate != p.frame_rate {
                push(Severity::Error, tf!("フレームレートが異なります (元 {} / プロキシ {})", o.frame_rate, p.frame_rate));
            }
            let ao = o.width as f64 / o.height as f64;
            let ap = p.width as f64 / p.height as f64;
            if (ao - ap).abs() / ao > 0.01 {
                push(Severity::Warning, tf!("アスペクト比が異なります (元 {}x{} / プロキシ {}x{})", o.width, o.height, p.width, p.height));
            }
            let frame = 1.0 / o.frame_rate.as_f64();
            let dd = (original.duration.as_f64() - proxy.duration.as_f64()).abs();
            // 音声の最後の詰め物（Opus は 20 ms 単位）でプロキシが少し長くなることがあるので、30 ms までは許す
            if dd > (frame * 1.5).max(0.03) {
                push(Severity::Error, tf!("長さが {:.3} 秒ずれています (元 {:.3} / プロキシ {:.3})", dd, original.duration.as_f64(), proxy.duration.as_f64()));
            }
        }
        (Some(_), None) => push(Severity::Error, tr!("プロキシに映像がありません").into()),
        _ => {}
    }
    if original.audio.len() != proxy.audio.len() {
        push(
            Severity::Warning,
            tf!("音声トラック数が異なります (元 {} / プロキシ {})。プロキシ音声での同期・再生は先頭トラックのみ有効", original.audio.len(), proxy.audio.len()),
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use lemonteavideo_core::{Rational, VideoInfo};

    fn info(w: u32, h: u32, fps: i64, dur_ms: i64, audio: usize) -> MediaInfo {
        MediaInfo { video_tracks: Vec::new(),
            duration: Rational::new(dur_ms, 1000),
            video: Some(VideoInfo {
                stream_index: 0,
                audio_streams: Vec::new(),
                codec: "hevc".into(),
                width: w,
                height: h,
                frame_rate: Rational::integer(fps),
                pix_fmt: "yuv420p".into(),
                vfr_suspected: false,
                alpha: None,
                still: false,
                color_space: None, scan: None, sample_aspect: None, hdr: None,
                vr: Default::default(), turn: Default::default(), fill: None,
            }),
            audio: (0..audio)
                .map(|i| lemonteavideo_core::AudioInfo { stream_index: i as u32 + 1, codec: "aac".into(), channels: 2, sample_rate: 48000, title: None })
                .collect(),
        }
    }

    #[test]
    fn ok_proxy() {
        assert!(check(&info(7680, 4320, 60, 7_800_716, 2), &info(640, 360, 60, 7_800_716, 2)).is_empty());
    }

    #[test]
    fn detects_problems() {
        let v = check(&info(7680, 4320, 60, 100_000, 2), &info(640, 480, 30, 99_000, 1));
        assert_eq!(v.iter().filter(|i| i.severity == Severity::Error).count(), 2);
        assert_eq!(v.len(), 4);
    }
}
