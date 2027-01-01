//! 文字起こし結果をシーケンス上の時刻へ対応付け、字幕（SRT / WebVTT）として書き出す。
//!
//! 文字起こしは素材内の時刻で保存している（`Project::transcripts`）。
//! - マルチカメラ: シーケンス時刻 = 素材時刻 + アングルのオフセット
//! - タイムライン: クリップの配置（start / source_in / duration）で変換し、クリップの範囲外は切り捨てる。
//!   マルチカメラのネストを参照するクリップは、ネスト内の時刻を経由して変換する。

use crate::project::*;
use crate::time::Rational;
use serde::Serialize;

/// シーケンス上に配置された 1 行の文字起こし。
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct PlacedSegment {
    pub start: Rational,
    pub end: Rational,
    pub text: String,
    pub transcript_id: String,
    /// `Transcript::segments` 内の位置（編集コマンドで使う）
    pub index: usize,
    pub media_id: String,
}

/// 字幕にする文字起こしの選び方。
#[derive(Clone, Debug, Default)]
pub struct Filter {
    /// 指定した文字起こしだけを使う（空ならすべて）
    pub transcript_ids: Vec<String>,
    /// 非表示（hidden）の行も含める
    pub include_hidden: bool,
}

impl Filter {
    fn accepts(&self, t: &Transcript) -> bool {
        self.transcript_ids.is_empty() || self.transcript_ids.iter().any(|id| id == &t.id)
    }
}

/// 素材 `media_id` の区間 [src_from, src_to) を、シーケンス上の `素材時刻 × scale + shift` に置く。
/// すべてのメディア→シーケンス変換はこの形（`scale` はクリップの速度の逆数の積。等倍なら 1）になる。
struct Placement {
    media_id: String,
    src_from: Rational,
    src_to: Rational,
    shift: Rational,
    scale: Rational,
}

fn placements(p: &Project, seq: &Sequence, depth: u32) -> Vec<Placement> {
    let mut out = Vec::new();
    if depth > 4 {
        return out; // 循環参照の保険
    }
    match seq.kind {
        SequenceKind::Timeline | SequenceKind::Multicam | SequenceKind::Group => {
            for t in &seq.tracks {
                for c in t.clips.iter().filter(|c| !c.freeze && !c.disabled) {
                    // クリップが見せるソース区間 [source_in, source_end) → タイムライン [start, end)。t = start + (n - source_in) / speed
                    let inv = Rational::ONE / c.speed;
                    let clip_shift = c.start - c.source_in * inv;
                    match &c.source {
                        ClipSource::Media { media_id, .. } => out.push(Placement {
                            media_id: media_id.clone(),
                            src_from: c.source_in,
                            src_to: c.source_end(),
                            shift: clip_shift,
                            scale: inv,
                        }),
                        ClipSource::Sequence { timeline_id, .. } => {
                            let Some(inner) = p.sequence(timeline_id) else { continue };
                            for ip in placements(p, inner, depth + 1) {
                                // ネスト内の時刻 n = 素材時刻 × ip.scale + ip.shift。クリップ範囲 [source_in, source_end) で切る。
                                let from = ip.src_from.max((c.source_in - ip.shift) / ip.scale);
                                let to = ip.src_to.min((c.source_end() - ip.shift) / ip.scale);
                                if from < to {
                                    out.push(Placement {
                                        media_id: ip.media_id,
                                        src_from: from,
                                        src_to: to,
                                        shift: ip.shift * inv + clip_shift,
                                        scale: ip.scale * inv,
                                    });
                                }
                            }
                        }
                        ClipSource::Text { .. } | ClipSource::Animation { .. } => {}
                    }
                }
            }
        }
    }
    out
}

/// 素材の時刻とシーケンスの時刻の対応: シーケンス時刻 = 素材時刻 × scale + shift（scale はクリップの速度の逆数。等倍なら 1）
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MediaMapping {
    pub shift: Rational,
    pub scale: Rational,
}

impl MediaMapping {
    pub fn to_sequence(&self, media_time: Rational) -> Rational {
        media_time * self.scale + self.shift
    }
    pub fn to_media(&self, sequence_time: Rational) -> Rational {
        (sequence_time - self.shift) / self.scale
    }
}

/// 素材 `media_id` の音声が、シーケンスの時刻 `t` 付近でどう置かれているか（文字起こしする範囲の変換に使う）。
/// t を含むクリップ、なければ t に最も近いクリップの対応を返す。素材のクリップのほか、
/// マルチカメラのネストを参照するクリップ（アングルの音声の同期位置で）も見る。止めたフレーム（静止画）と無効のクリップは音がないので除く。
pub fn media_mapping_at(p: &Project, seq: &Sequence, media_id: &str, t: Rational) -> Option<MediaMapping> {
    let mut best: Option<(Rational, MediaMapping)> = None; // (t からの距離, 対応)
    for tr in &seq.tracks {
        for c in tr.clips.iter().filter(|c| !c.freeze && !c.disabled) {
            let inv = Rational::ONE / c.speed;
            let off = match &c.source {
                ClipSource::Media { media_id: m, .. } if m == media_id => Rational::ZERO,
                ClipSource::Sequence { timeline_id, .. } => {
                    let Some(s) = p.sequence(timeline_id) else { continue };
                    let Some(a) = s.angles().into_iter().find(|a| a.media_id == media_id) else { continue };
                    let nest = c.local_time(t.max(c.start).min(c.end()));
                    // 文字起こしは音声なので、アングルの音声トラックの同期位置で（音声だけずらしていればその分も）
                    s.angle_audio_offset_at(&a.id, nest).unwrap_or_else(|| s.angle_offset(&a.id, nest))
                }
                _ => continue,
            };
            // ネスト内の時刻 n = 素材時刻 + off、シーケンス時刻 = start + (n - source_in) / speed
            let m = MediaMapping { shift: c.start + (off - c.source_in) * inv, scale: inv };
            let d = if t < c.start {
                c.start - t
            } else if t > c.end() {
                t - c.end()
            } else {
                Rational::ZERO
            };
            if best.as_ref().is_none_or(|b| d < b.0) {
                best = Some((d, m));
            }
        }
    }
    best.map(|b| b.1)
}

/// 素材の中の 1 続きの区間 [from, to) と、その中の対応（区間の途中で置き方が変わることがある: (素材の始まり, 対応)）
#[derive(Clone, Debug, PartialEq)]
pub struct MediaSpan {
    pub from: Rational,
    pub to: Rational,
    pub maps: Vec<(Rational, MediaMapping)>,
}

impl MediaSpan {
    pub fn to_sequence(&self, media_time: Rational) -> Rational {
        let m = self.maps.iter().rev().find(|m| m.0 <= media_time).or(self.maps.first());
        m.map_or(media_time, |m| m.1.to_sequence(media_time))
    }
}

/// シーケンスの範囲 [t0, t1) に実際に置かれている、素材 `media_id` の区間（素材の時刻の順）。
/// 途中を切って詰めたタイムラインでも、残した所だけを漏れなく返す。すき間が `join` 以下の区間はつなぐ
pub fn media_spans(p: &Project, seq: &Sequence, media_id: &str, (t0, t1): (Rational, Rational), join: Rational) -> Vec<MediaSpan> {
    let mut v: Vec<MediaSpan> = placements(p, seq, 0)
        .into_iter()
        .filter(|pl| pl.media_id == media_id)
        .filter_map(|pl| {
            let map = MediaMapping { shift: pl.shift, scale: pl.scale };
            let (from, to) = (pl.src_from.max(map.to_media(t0)).max(Rational::ZERO), pl.src_to.min(map.to_media(t1)));
            (from < to).then(|| MediaSpan { from, to, maps: vec![(from, map)] })
        })
        .collect();
    v.sort_by(|a, b| a.from.cmp(&b.from).then(a.to.cmp(&b.to)));
    let mut out: Vec<MediaSpan> = Vec::new();
    for s in v {
        match out.last_mut() {
            Some(l) if s.from <= l.to + join => {
                l.to = l.to.max(s.to);
                if l.maps.last().is_none_or(|m| m.1 != s.maps[0].1) {
                    l.maps.extend(s.maps);
                }
            }
            _ => out.push(s),
        }
    }
    out
}

/// シーケンス上に現れる文字起こしの行を時刻順に返す。
pub fn placed_segments(p: &Project, seq: &Sequence, filter: &Filter) -> Vec<PlacedSegment> {
    let pls = placements(p, seq, 0);
    let mut out: Vec<PlacedSegment> = Vec::new();
    for t in p.transcripts.iter().filter(|t| filter.accepts(t)) {
        for pl in pls.iter().filter(|pl| pl.media_id == t.media_id) {
            for (i, s) in t.segments.iter().enumerate() {
                if s.hidden && !filter.include_hidden {
                    continue;
                }
                let from = s.start.max(pl.src_from);
                let to = s.end.min(pl.src_to);
                if from >= to {
                    continue;
                }
                out.push(PlacedSegment {
                    start: from * pl.scale + pl.shift,
                    end: to * pl.scale + pl.shift,
                    text: s.text.clone(),
                    transcript_id: t.id.clone(),
                    index: i,
                    media_id: t.media_id.clone(),
                });
            }
        }
    }
    // 同じ行がクリップの境目で分かれた場合（カットしてもソースが連続している）は 1 つにつなぐ。
    // 映像トラックと音声トラックが同じ素材を同じ位置で参照している場合などの重複も除く。
    out.sort_by(|a, b| (&a.transcript_id, a.index, a.start).cmp(&(&b.transcript_id, b.index, b.start)));
    let mut merged: Vec<PlacedSegment> = Vec::with_capacity(out.len());
    for g in out {
        if let Some(l) = merged.last_mut() {
            if l.transcript_id == g.transcript_id && l.index == g.index && g.start <= l.end {
                l.end = l.end.max(g.end);
                continue;
            }
        }
        merged.push(g);
    }
    merged.sort_by(|a, b| a.start.cmp(&b.start).then(a.end.cmp(&b.end)));
    merged
}

/// 検索の言葉 `query` が行の文 `text` にあるか（大文字と小文字は区別しない）
pub fn matches(text: &str, query: &str) -> bool {
    text.contains(query) || text.to_lowercase().contains(&query.to_lowercase())
}

fn ts(t: Rational, sep: char) -> String {
    let ms = (t.as_f64().max(0.0) * 1000.0).round() as u64;
    format!("{:02}:{:02}:{:02}{sep}{:03}", ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, ms % 1000)
}

/// SRT 形式。
pub fn to_srt(segs: &[PlacedSegment]) -> String {
    let mut s = String::new();
    for (i, g) in segs.iter().enumerate() {
        s += &format!("{}\n{} --> {}\n{}\n\n", i + 1, ts(g.start, ','), ts(g.end, ','), g.text.trim());
    }
    s
}

/// WebVTT 形式。
pub fn to_vtt(segs: &[PlacedSegment]) -> String {
    let mut s = String::from("WEBVTT\n\n");
    for g in segs {
        s += &format!("{} --> {}\n{}\n\n", ts(g.start, '.'), ts(g.end, '.'), g.text.trim());
    }
    s
}

/// 読みやすいテキスト（`[01:02:03] 本文`）。AI に渡す要約・検索用。
pub fn to_text(segs: &[PlacedSegment]) -> String {
    let mut s = String::new();
    for g in segs {
        let sec = g.start.as_f64().max(0.0) as u64;
        s += &format!("[{:02}:{:02}:{:02}] {}\n", sec / 3600, sec / 60 % 60, sec % 60, g.text.trim());
    }
    s
}
