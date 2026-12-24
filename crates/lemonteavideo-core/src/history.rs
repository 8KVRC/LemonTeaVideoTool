//! 「元に戻す」の履歴の 1 段。プロジェクトを丸ごと写すと、大きな編集では 500 段で何 GB にもなるので、
//! 前の段と同じ素材・文字起こし・クリップは同じもの (`Arc`) を指し、変わったものだけを持つ
use crate::project::{Clip, Media, Project, Transcript};
use std::collections::HashMap;
use std::sync::Arc;

pub(crate) struct Snap {
    /// 素材・文字起こし・クリップを抜いた残り
    base: Project,
    media: Vec<Arc<Media>>,
    transcripts: Vec<Arc<Transcript>>,
    /// タイムラインごと・トラックごとのクリップ
    clips: Vec<Vec<Vec<Arc<Clip>>>>,
    /// この段で新しく持ったものの大きさの目安 (バイト)
    pub(crate) bytes: usize,
}

fn clip_bytes(c: &Clip) -> usize {
    let keys: usize = c.keyframes.values().map(|k| k.len()).sum::<usize>() + c.video_plugins.iter().chain(&c.audio_plugins).flat_map(|e| e.keyframes.values()).map(|k| k.len()).sum::<usize>();
    std::mem::size_of::<Clip>() + 256 + keys * std::mem::size_of::<crate::keyframe::Keyframe>()
}

impl Snap {
    /// `p` を 1 段にする。`near` (隣の段) にある同じものは写さずに指す
    pub(crate) fn new(mut p: Project, near: Option<&Snap>) -> Snap {
        let mut bytes = 4096;
        let old: HashMap<&str, &Arc<Clip>> = near.iter().flat_map(|n| n.clips.iter().flatten().flatten()).map(|c| (c.id.as_str(), c)).collect();
        let old_media: HashMap<&str, &Arc<Media>> = near.iter().flat_map(|n| &n.media).map(|m| (m.id.as_str(), m)).collect();
        let old_tr: HashMap<&str, &Arc<Transcript>> = near.iter().flat_map(|n| &n.transcripts).map(|t| (t.id.as_str(), t)).collect();
        let media = std::mem::take(&mut p.media)
            .into_iter()
            .map(|m| match old_media.get(m.id.as_str()) {
                Some(o) if ***o == m => Arc::clone(o),
                _ => {
                    bytes += std::mem::size_of::<Media>() + 1024;
                    Arc::new(m)
                }
            })
            .collect();
        let transcripts = std::mem::take(&mut p.transcripts)
            .into_iter()
            .map(|t| match old_tr.get(t.id.as_str()) {
                Some(o) if ***o == t => Arc::clone(o),
                _ => {
                    bytes += t.segments.len() * 400;
                    Arc::new(t)
                }
            })
            .collect();
        let clips = p
            .sequences
            .iter_mut()
            .map(|s| {
                s.tracks
                    .iter_mut()
                    .map(|t| {
                        std::mem::take(&mut t.clips)
                            .into_iter()
                            .map(|c| match old.get(c.id.as_str()) {
                                Some(o) if ***o == c => Arc::clone(o),
                                _ => {
                                    bytes += clip_bytes(&c);
                                    Arc::new(c)
                                }
                            })
                            .collect()
                    })
                    .collect()
            })
            .collect();
        Snap { base: p, media, transcripts, clips, bytes }
    }

    pub(crate) fn next_id(&self) -> u64 {
        self.base.next_id
    }

    /// 元のプロジェクトに戻す
    pub(crate) fn into_project(self) -> Project {
        let mut p = self.base;
        p.media = self.media.into_iter().map(Arc::unwrap_or_clone).collect();
        p.transcripts = self.transcripts.into_iter().map(Arc::unwrap_or_clone).collect();
        for (s, tracks) in p.sequences.iter_mut().zip(self.clips) {
            for (t, clips) in s.tracks.iter_mut().zip(tracks) {
                t.clips = clips.into_iter().map(Arc::unwrap_or_clone).collect();
            }
        }
        p
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::{Command, Editor};
    use crate::*;

    #[test]
    fn snapshots_share_unchanged_parts() {
        let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
        let s = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: None }).unwrap().created[0].clone();
        let v = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Video, name: "V1".into() }).unwrap().created[0].clone();
        let mut ids = Vec::new();
        for i in 0..100 {
            let source = ClipSource::Text { text: "a".into(), style: TextStyle::default() };
            ids.push(ed.apply(Command::AddClip { timeline_id: s.clone(), track_id: v.clone(), source, start: Rational::integer(i * 10), source_in: Rational::ZERO, duration: Rational::integer(5), link: None }).unwrap().created[0].clone());
        }
        let a = Snap::new(ed.project.clone(), None);
        let before = ed.project.clone();
        ed.apply(Command::MoveClip { timeline_id: s.clone(), clip_id: ids[3].clone(), start: Rational::integer(32), track_id: None }).unwrap();
        let b = Snap::new(ed.project.clone(), Some(&a));
        let shared = a.clips[0][0].iter().zip(&b.clips[0][0]).filter(|(x, y)| Arc::ptr_eq(x, y)).count();
        assert_eq!(shared, 99, "動かした 1 個だけを新しく持つ");
        assert!(b.bytes < a.bytes / 10);
        assert_eq!(a.into_project(), before);
        assert_eq!(b.into_project(), ed.project);
        // 全部戻して全部やり直すと同じ
        let end = ed.project.clone();
        while ed.undo() {}
        assert!(ed.project.sequences.is_empty());
        while ed.redo() {}
        assert_eq!(ed.project, end);
    }
}
