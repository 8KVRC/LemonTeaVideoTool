//! 「元に戻す」の履歴の 1 段。プロジェクトを丸ごと写すと、大きな編集では 500 段で何 GB にもなるので、
//! 前の段と同じ素材・文字起こし・クリップは同じもの (`Arc`) を指し、変わったものだけを持つ
use crate::plugin::PluginEffect;
use crate::project::{Clip, Media, Project, Transcript};
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::sync::Arc;

pub(crate) struct Snap {
    /// 素材・文字起こし・クリップを抜いた残り
    base: Project,
    media: Vec<Arc<Media>>,
    transcripts: Vec<Arc<Transcript>>,
    /// タイムラインごと・トラックごとのクリップ
    clips: Vec<Vec<Vec<Arc<Clip>>>>,
    /// タイムラインごとの、全体の音声のエフェクトと、トラックごとの音声のエフェクト (中に大きな状態を持つことがある)
    plugins: Vec<(Arc<Vec<PluginEffect>>, Vec<Arc<Vec<PluginEffect>>>)>,
    /// タイムラインごとの、そのほかの項目 (スライサーの映像のグループでは、音符の数だけ大きい)
    extras: Vec<Arc<Map<String, Value>>>,
    /// この段で新しく持ったものの大きさの目安 (バイト)
    pub(crate) bytes: usize,
    /// 積んだときの通し番号 (`Editor::rollback_to`。「やり直し」で積み直した段は 0)
    pub(crate) mark: u64,
    /// 続けて動かす操作 (`Editor::apply_merged`) で積んだ段か
    pub(crate) merged: bool,
}

const KEY: usize = std::mem::size_of::<crate::keyframe::Keyframe>();

/// 外部プラグインのエフェクトの大きさの目安 (状態・文字の値・キーフレーム)
fn plugin_bytes(list: &[PluginEffect]) -> usize {
    let of = |e: &PluginEffect| {
        let text: usize = e.text.iter().map(|(k, v)| k.len() + v.len()).sum();
        std::mem::size_of::<PluginEffect>() + e.state.as_ref().map_or(0, String::len) + text + e.params.len() * 48 + e.keyframes.values().map(|k| k.len() * KEY).sum::<usize>()
    };
    list.iter().map(of).sum()
}

fn json_bytes(v: &Value) -> usize {
    std::mem::size_of::<Value>()
        + match v {
            Value::String(s) => s.len(),
            Value::Array(a) => a.iter().map(json_bytes).sum(),
            Value::Object(m) => map_bytes(m),
            _ => 0,
        }
}

fn map_bytes(m: &Map<String, Value>) -> usize {
    m.iter().map(|(k, v)| 48 + k.len() + json_bytes(v)).sum()
}

fn clip_bytes(c: &Clip) -> usize {
    let keys: usize = c.keyframes.values().map(|k| k.len()).sum();
    std::mem::size_of::<Clip>() + 256 + keys * KEY + plugin_bytes(&c.video_plugins) + plugin_bytes(&c.audio_plugins)
}

/// アニメーションの絵の中身
fn cels(p: &Project) -> impl Iterator<Item = &crate::animation::Items> {
    p.animations.iter().flat_map(|a| &a.symbols).flat_map(|s| &s.layers).flat_map(|l| &l.cels).map(|c| &c.items)
}

impl Snap {
    /// 素材 `id`（ファイルが `path` のもの）のプロキシを `proxy` にする。同じものを指していた段は、直したあとも同じものを指す（`made`: 前のもの →
    /// 直したもの）。その素材がなければ false
    pub(crate) fn set_proxy(&mut self, id: &str, path: &str, proxy: &crate::project::ProxyRef, made: &mut HashMap<usize, Arc<Media>>) -> bool {
        let mut found = false;
        for m in self.media.iter_mut().filter(|m| m.id == id && m.path == path) {
            let new = made.entry(Arc::as_ptr(m) as usize).or_insert_with(|| Arc::new(Media { proxy: Some(proxy.clone()), ..(**m).clone() }));
            *m = Arc::clone(new);
            found = true;
        }
        found
    }

    /// 素材 `id`（ファイルが `path` のもの）の、ファイルに付いている VR のメタデータを `vr` にする（`set_proxy` と同じ）
    pub(crate) fn set_vr(&mut self, id: &str, path: &str, vr: crate::vr::Vr, made: &mut HashMap<usize, Arc<Media>>) {
        for m in self.media.iter_mut().filter(|m| m.id == id && m.path == path) {
            let new = made.entry(Arc::as_ptr(m) as usize).or_insert_with(|| {
                let mut x = (**m).clone();
                if let Some(v) = x.info.as_mut().and_then(|i| i.video.as_mut()) {
                    v.vr = vr;
                }
                Arc::new(x)
            });
            *m = Arc::clone(new);
        }
    }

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
        // エフェクトの列: 隣の段の同じ場所のものと同じなら、それを指す
        let mut share = |now: Vec<PluginEffect>, old: Option<&Arc<Vec<PluginEffect>>>| match old {
            Some(o) if **o == now => Arc::clone(o),
            _ => {
                bytes += plugin_bytes(&now);
                Arc::new(now)
            }
        };
        let old_plugins: HashMap<(&str, Option<&str>), &Arc<Vec<PluginEffect>>> = near
            .iter()
            .flat_map(|n| n.base.sequences.iter().zip(&n.plugins))
            .flat_map(|(s, (whole, tracks))| std::iter::once(((s.id.as_str(), None), whole)).chain(s.tracks.iter().zip(tracks).map(|(t, x)| ((s.id.as_str(), Some(t.id.as_str())), x))))
            .collect();
        let plugins = p
            .sequences
            .iter_mut()
            .map(|s| {
                let id = s.id.clone();
                let whole = share(std::mem::take(&mut s.settings.audio_plugins), old_plugins.get(&(id.as_str(), None)).copied());
                let tracks = s.tracks.iter_mut().map(|t| share(std::mem::take(&mut t.audio_plugins), old_plugins.get(&(id.as_str(), Some(t.id.as_str()))).copied())).collect();
                (whole, tracks)
            })
            .collect();
        let old_extras: HashMap<&str, &Arc<Map<String, Value>>> = near.iter().flat_map(|n| n.base.sequences.iter().zip(&n.extras)).map(|(s, x)| (s.id.as_str(), x)).collect();
        let extras = p
            .sequences
            .iter_mut()
            .map(|s| {
                let now = std::mem::take(&mut s.extra);
                match old_extras.get(s.id.as_str()) {
                    Some(o) if ***o == now => Arc::clone(o),
                    _ => {
                        bytes += map_bytes(&now);
                        Arc::new(now)
                    }
                }
            })
            .collect();
        // アニメーションの絵は、写しても同じものを指している（`animation::Items`）。前の段にないものだけを数える
        let old_cels: std::collections::HashSet<usize> = near.iter().flat_map(|n| cels(&n.base)).map(|i| i.place()).collect();
        let mut seen = std::collections::HashSet::new();
        bytes += cels(&p).map(|i| 64 + if old_cels.contains(&i.place()) || !seen.insert(i.place()) { 0 } else { i.bytes() }).sum::<usize>();
        Snap { base: p, media, transcripts, clips, plugins, extras, bytes, mark: 0, merged: false }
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
        for (s, (whole, tracks)) in p.sequences.iter_mut().zip(self.plugins) {
            s.settings.audio_plugins = Arc::unwrap_or_clone(whole);
            for (t, x) in s.tracks.iter_mut().zip(tracks) {
                t.audio_plugins = Arc::unwrap_or_clone(x);
            }
        }
        for (s, x) in p.sequences.iter_mut().zip(self.extras) {
            s.extra = Arc::unwrap_or_clone(x);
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

    /// スライサーの映像のグループの、音符の記録も、変えていない段では写さず、大きさにも数える
    #[test]
    fn records_of_song_films_are_shared_and_counted() {
        let notes = |n: usize| -> serde_json::Value { (0..n).map(|i| (format!("[\"c1\",{i},0,0]"), serde_json::json!("1/2 0 1/2 1 - m2"))).collect::<Map<_, _>>().into() };
        let mut p = Project::new("t", SequenceSettings::default());
        let mut ed = Editor::new(p.clone());
        ed.apply(Command::CreateTimeline { name: "tl".into(), settings: None }).unwrap();
        p = ed.project.clone();
        p.sequences[0].extra = [("a".to_string(), serde_json::json!(1)), ("song_film".to_string(), serde_json::json!({ "made": { "t1": notes(20_000) } })), ("b".to_string(), serde_json::json!(2))].into_iter().collect();
        let a = Snap::new(p.clone(), None);
        assert!(a.bytes > 2_500_000, "{}", a.bytes);
        let mut later = p.clone();
        later.name = "別の名前".into();
        let b = Snap::new(later.clone(), Some(&a));
        assert!(b.bytes < 10_000 && Arc::ptr_eq(&a.extras[0], &b.extras[0]), "{}", b.bytes);
        later.sequences[0].extra["song_film"]["made"]["t1"] = notes(10_000);
        let c = Snap::new(later.clone(), Some(&b));
        assert!((1_250_000..2_000_000).contains(&c.bytes), "{}", c.bytes);
        let (p2, later2) = (a.into_project(), c.into_project());
        assert_eq!(serde_json::to_string(&p2).unwrap(), serde_json::to_string(&p).unwrap());
        assert_eq!((p2, later2), (p, later));
    }

    /// トラック・タイムライン全体のプラグインの大きな状態は、変えていない段では写さず、大きさにも数える
    #[test]
    fn plugin_states_are_shared_and_counted() {
        let state = "x".repeat(3_000_000);
        let fx = |v: f64| {
            let mut e = PluginEffect { id: "clap:a".into(), state: Some(state.clone()), ..Default::default() };
            e.params.insert("gain".into(), v);
            vec![e]
        };
        let mut p = Project::new("t", SequenceSettings::default());
        let mut ed = Editor::new(p.clone());
        let s = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: None }).unwrap().created[0].clone();
        ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Audio, name: "A1".into() }).unwrap();
        p = ed.project.clone();
        let q = p.sequence_mut(&s).unwrap();
        (q.settings.audio_plugins, q.tracks[0].audio_plugins) = (fx(1.0), fx(2.0));
        let a = Snap::new(p.clone(), None);
        assert!(a.bytes > 6_000_000);
        let mut later = p.clone();
        later.name = "別の名前".into();
        let b = Snap::new(later.clone(), Some(&a));
        assert!(b.bytes < 100_000, "{}", b.bytes);
        assert!(Arc::ptr_eq(&a.plugins[0].0, &b.plugins[0].0) && Arc::ptr_eq(&a.plugins[0].1[0], &b.plugins[0].1[0]));
        later.sequence_mut(&s).unwrap().tracks[0].audio_plugins = fx(3.0);
        let c = Snap::new(later.clone(), Some(&b));
        assert!((3_000_000..3_100_000).contains(&c.bytes), "{}", c.bytes);
        assert_eq!((a.into_project(), c.into_project()), (p, later));
    }
}
