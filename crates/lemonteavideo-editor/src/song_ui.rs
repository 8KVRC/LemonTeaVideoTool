//! 作曲プロジェクト (音声編集の `.ltvsong`) から作った素材の見張り: もとの曲が変わったら知らせて、読み込み直す。
//! 調べるのは、窓が前面に来たときと、前面にある間の 5 秒ごと（別のスレッドで）。
//!
//! 曲に、動画を切り分けて鳴らすトラック（スライサー）があれば、その映像と音をまとめたグループも作る（`SongFilms`）。

use crate::relink_ui::RelinkUi;
use crate::state::{Doc, new_link_id};
use eframe::egui;
use lemonteavideo_core::{ClipSource, Command, Rational, SequenceKind, TrackKind};
use lemonteavideo_plugin::song;
use lemonteavideo_song::{Song, film};
use std::collections::{BTreeSet, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

/// 変わった素材: (素材の ID, もとの曲, 今の鍵)
type Changed = (String, PathBuf, String);

#[derive(Default)]
pub struct SongWatch {
    rx: Option<Receiver<Vec<Changed>>>,
    list: Vec<Changed>,
    /// 「あとで」にしたもの（素材の ID と鍵）。もう一度変わったら、また知らせる
    later: BTreeSet<(String, String)>,
    at: Option<Instant>,
    doc: Option<u64>,
}

impl SongWatch {
    pub fn show(&mut self, ctx: &egui::Context, doc: &mut Doc, relink: &mut RelinkUi, msg: &mut String) {
        if self.doc != Some(doc.id) {
            *self = SongWatch { doc: Some(doc.id), ..Default::default() };
        }
        if let Some(v) = self.rx.as_ref().and_then(|r| r.try_recv().ok()) {
            self.rx = None;
            self.list = v;
        }
        let focused = ctx.input(|i| i.viewport().focused).unwrap_or(false);
        if focused && self.rx.is_none() && self.at.is_none_or(|t| t.elapsed() > Duration::from_secs(5)) {
            self.at = Some(Instant::now());
            let songs: Vec<lemonteavideo_core::Media> = doc.editor.project.media.iter().filter(|m| song::original(m).is_some()).cloned().collect();
            if songs.is_empty() {
                self.list.clear();
            } else {
                let (tx, rx) = std::sync::mpsc::channel();
                let c = ctx.clone();
                std::thread::spawn(move || {
                    let v = songs.iter().filter_map(|m| song::changed(m).map(|(f, key)| (m.id.clone(), f, key))).collect();
                    let _ = tx.send(v);
                    c.request_repaint();
                });
                self.rx = Some(rx);
            }
        }
        if relink.converting() {
            return;
        }
        let Some((id, file, key)) = self.list.iter().find(|x| !self.later.contains(&(x.0.clone(), x.2.clone())) && doc.editor.project.media(&x.0).is_some()).cloned() else { return };
        let name = file.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        egui::Window::new(tr!("作曲プロジェクトが変わっています")).id(egui::Id::unique("song-changed")).collapsible(false).resizable(false).anchor(egui::Align2::RIGHT_BOTTOM, [-16.0, -40.0]).show(ctx, |ui| {
            ui.set_max_width(340.0);
            ui.label(tf!("「{}」は、読み込んだあとに保存し直されています。新しい曲に入れ替えますか?", name));
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if ui.add(lemonteavideo_ui::theme::primary_button(ui, tr!("読み込み直す"))).clicked() {
                    self.list.retain(|x| x.0 != id);
                    self.at = Some(Instant::now());
                    if let Some(m) = relink.use_song(doc, &id, &file) {
                        *msg = m;
                    }
                }
                if ui.button(tr!("あとで")).clicked() {
                    self.later.insert((id.clone(), key.clone()));
                }
            });
        });
    }
}

/// スライサーの映像のグループを作る仕事
struct Job {
    media: String,
    /// もとの曲の名前
    name: String,
    /// 利用者が頼んだものか（映像がないときも知らせる）
    asked: bool,
    rx: Receiver<Result<Song, String>>,
    song: Option<Arc<Song>>,
    /// 足りない動画を、もう読み込ませた
    loaded: bool,
}

/// 読み込んだ曲のスライサーの映像を、グループにする。曲を読むのは裏で、足りない動画は、いつもの読み込みで足してもらう
#[derive(Default)]
pub struct SongFilms {
    jobs: VecDeque<Job>,
    doc: Option<u64>,
}

impl SongFilms {
    /// 進める。読み込んでほしい動画のファイルがあれば返す
    pub fn step(&mut self, ctx: &egui::Context, doc: &mut Doc, busy: bool, msg: &mut String) -> Vec<PathBuf> {
        if self.doc != Some(doc.id) {
            *self = SongFilms { doc: Some(doc.id), ..Default::default() };
        }
        for (media, asked) in std::mem::take(&mut doc.songs) {
            // 作ったグループを消してあれば、曲を読み込み直しても、頼まれるまで作り直さない
            if !asked && doc.editor.project.song_film_removed(&media) {
                continue;
            }
            let Some(file) = doc.editor.project.media(&media).and_then(song::original) else { continue };
            let (tx, rx) = std::sync::mpsc::channel();
            let name = file.file_stem().unwrap_or_default().to_string_lossy().into_owned();
            let c = ctx.clone();
            std::thread::spawn(move || {
                let _ = tx.send(lemonteavideo_song::io::load(&file));
                c.request_repaint();
            });
            self.jobs.push_back(Job { media, name, asked, rx, song: None, loaded: false });
        }
        let Some(job) = self.jobs.front_mut() else { return Vec::new() };
        if job.song.is_none() {
            match job.rx.try_recv() {
                Ok(Ok(s)) if film::any(&s) || doc.editor.project.song_film(&job.media).is_some() => job.song = Some(Arc::new(s)),
                Err(std::sync::mpsc::TryRecvError::Empty) => return Vec::new(),
                r => {
                    if job.asked {
                        *msg = if let Ok(Err(e)) = r { e } else { tf!("「{}」には、スライサーの映像がありません", job.name) };
                    }
                    self.jobs.pop_front();
                    return Vec::new();
                }
            }
        }
        if busy {
            return Vec::new();
        }
        let Some(song) = job.song.clone() else { return Vec::new() };
        if !std::mem::replace(&mut job.loaded, true) {
            // まだ素材にない動画（ファイルのあるものだけ）
            let need: Vec<PathBuf> = film::needs(&song, &doc.editor.project, &job.media).into_iter().map(PathBuf::from).filter(|p| p.is_file()).collect();
            if !need.is_empty() {
                return need;
            }
        }
        let Some(job) = self.jobs.pop_front() else { return Vec::new() };
        match put(doc, &song, &job.media, &job.name) {
            Ok(Some(n)) => *msg = n,
            Ok(None) if job.asked => *msg = tf!("「{}」には、スライサーの映像がありません", job.name),
            Ok(None) => {}
            Err(e) => *msg = e,
        }
        Vec::new()
    }
}

/// グループを作って（今の曲に合わせて）、曲を置いてある所に映像も並べる。1 回で元に戻せる。知らせる文を返す（映像がなければ None）
fn put(doc: &mut Doc, song: &Song, media: &str, name: &str) -> Result<Option<String>, String> {
    let title = tf!("{} (映像)", name);
    let plan = film::plan(song, &doc.editor.project, media, &title, &doc.seq().settings.clone());
    let lost = plan.lost.join(tr!("、"));
    if plan.commands.is_empty() {
        return Ok((!lost.is_empty()).then(|| tf!("スライサーの動画が見つからないので、映像のグループを作れません: {}", lost)));
    }
    let mark = doc.editor.undo_mark();
    let group = doc.apply_batch(plan.commands)?.into_iter().flat_map(|o| o.created).next().unwrap_or_default();
    let n = if plan.again { 0 } else { beside(doc, media, &group)? };
    doc.editor.join_undo(mark);
    let shown = doc.editor.project.sequence(&group).map_or(title, |s| s.name.clone());
    let mut t = if plan.again {
        tf!("今の曲に合わせて、グループ「{}」の映像を直しました。グループの中で手を加えた所は、そのまま残っています", shown)
    } else if n > 0 {
        tf!("曲のスライサーの映像を、グループ「{}」にして、曲の上に並べました", shown)
    } else {
        tf!("曲のスライサーの映像と音を、グループ「{}」にまとめました。素材の一覧からタイムラインに置けます", shown)
    };
    if plan.locked > 0 {
        t += &format!(" / {}", tf!("ロックしたトラック {} 本は、変えていません", plan.locked));
    }
    if !lost.is_empty() {
        t += &format!(" / {}", tf!("見つからない動画: {}", lost));
    }
    Ok(Some(t))
}

/// 今のタイムラインに置いてある曲の音の上に、映像のグループを並べる。並べた数。
/// グループの中にも曲の音があるので、置いた映像のクリップはミュートにする（同じ音が重なって、2 倍の大きさで鳴らないように）
fn beside(doc: &mut Doc, media: &str, group: &str) -> Result<usize, String> {
    if doc.seq().kind != SequenceKind::Timeline {
        return Ok(0);
    }
    let id = doc.seq_id.clone();
    let songs: Vec<_> = doc.seq().tracks.iter().filter(|t| t.kind == TrackKind::Audio && !t.locked).flat_map(|t| &t.clips).filter(|c| matches!(&c.source, ClipSource::Media { media_id, .. } if media_id == media) && c.speed == Rational::ONE).cloned().collect();
    for c in &songs {
        let end = c.end();
        let free = |t: &lemonteavideo_core::Track| t.kind == TrackKind::Video && !t.locked && t.clips.iter().all(|x| x.end() <= c.start || end <= x.start);
        let track = match doc.seq().tracks.iter().find(|t| free(t)).map(|t| t.id.clone()) {
            Some(t) => t,
            None => {
                let name = TrackKind::Video.next_default_name(&doc.seq().tracks);
                doc.apply(Command::AddTrack { timeline_id: id.clone(), kind: TrackKind::Video, name })?.created.into_iter().next().unwrap_or_default()
            }
        };
        let link = c.link.clone().unwrap_or_else(new_link_id);
        let mut cmds = vec![Command::AddClip { timeline_id: id.clone(), track_id: track, source: ClipSource::Sequence { timeline_id: group.into(), angle_id: None, audio_mode: Default::default() }, start: c.start, source_in: c.source_in, duration: c.duration, link: Some(link.clone()) }];
        if c.link.is_none() {
            cmds.push(Command::SetClipLink { timeline_id: id.clone(), clip_ids: vec![c.id.clone()], link: Some(link) });
        }
        let made: Vec<String> = doc.apply_batch(cmds)?.into_iter().flat_map(|o| o.created).collect();
        doc.apply(Command::SetClipMute { timeline_id: id.clone(), clip_ids: made, muted: true })?;
    }
    Ok(songs.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::MatchChoice;
    use std::path::Path;
    use lemonteavideo_song::{Clip, Media, Note, Op, Slicer, Track};

    /// 頼んでも、何も始まらない
    fn films_idle(doc: &mut Doc) -> bool {
        let (mut f, mut msg) = (SongFilms { doc: Some(doc.id), ..Default::default() }, String::new());
        let need = f.step(&egui::Context::default(), doc, false, &mut msg);
        need.is_empty() && msg.is_empty() && f.jobs.is_empty() && doc.songs.is_empty()
    }

    /// 曲を読み込むと、足りない動画を頼んでから、映像と音のグループができる。置いてある曲の上にも並ぶ。曲を直すと、並べ直す
    #[test]
    fn a_song_brings_its_pictures() {
        let video = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testmedia/two_audio.mp4");
        if !video.is_file() {
            return eprintln!("testmedia がないので飛ばす");
        }
        let video = std::fs::canonicalize(&video).unwrap().to_string_lossy().trim_start_matches(r"\\?\").to_string();
        let dir = std::env::temp_dir().join(format!("ltv-song-film-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // 曲: 動画の 2 か所を、1 拍（0.5 秒）ずつ
        let mut e = lemonteavideo_song::Editor::new(Song { tempo: vec![lemonteavideo_song::Tempo { at: 0, bpm: 120.0, ramp: false }], ..Default::default() });
        let seen = lemonteavideo_song::slicer::Video { width: 1280, height: 720, rate: Rational::integer(30) };
        let m = e.apply(Op::AddMedia { media: Media { path: video.clone(), secs: 5.0, video: Some(seen), ..Default::default() } }).unwrap().created[0].clone();
        let beat = lemonteavideo_song::TICKS;
        let notes = vec![Note::new(0, beat, 36, 100), Note::new(beat, beat, 37, 100)];
        let t = e.apply(Op::AddTrack { track: Track { name: "動画".into(), source: Slicer::spread(&m, &[(1.0, 0.5), (3.0, 0.5)], 36).into_source(), clips: vec![Arc::new(Clip::notes(0, beat * 4, notes))], ..Default::default() }, index: None }).unwrap().created[0].clone();
        let file = dir.join("曲.ltvsong");
        lemonteavideo_song::io::save(e.song(), &file).unwrap();
        // 曲の音（変換した中間ファイルの代わり）を素材にして、タイムラインに置く
        let wav = dir.join("曲.wav");
        let mut w = lemonteavideo_media::wav_file::WavFile::create(&wav, 48000, 1, 16, false).unwrap();
        w.write(&vec![0u8; 48000 * 2 * 2]).unwrap();
        w.finish().unwrap();
        let mut doc = Doc::new_empty();
        let id = doc.import_probed(Doc::probe_files(&[wav]).unwrap(), MatchChoice::Keep).unwrap()[0].clone();
        assert!(doc.songs.is_empty());
        let extra = serde_json::json!({ "original": file, "plugin": song::ID });
        doc.editor.project.media.iter_mut().find(|m| m.id == id).unwrap().extra.insert(lemonteavideo_core::io::IMPORTED_FROM.into(), extra);
        doc.place_at(ClipSource::Media { media_id: id.clone(), stream_index: None }, Rational::integer(1), None).unwrap();
        let (ctx, mut films, mut msg) = (egui::Context::default(), SongFilms::default(), String::new());
        let mut go = |doc: &mut Doc, msg: &mut String| {
            msg.clear();
            for _ in 0..500 {
                let need = films.step(&ctx, doc, false, msg);
                if !need.is_empty() || !msg.is_empty() {
                    return need;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            panic!("終わらない");
        };
        doc.songs.push((id.clone(), false));
        let need = go(&mut doc, &mut msg);
        assert_eq!(need, [PathBuf::from(&video)]);
        doc.import_probed(Doc::probe_files(&need).unwrap(), MatchChoice::Keep).unwrap();
        assert!(go(&mut doc, &mut msg).is_empty() && msg.contains("曲の上に並べました"), "{msg}");
        let g = doc.editor.project.song_film(&id).unwrap().clone();
        let shot = |g: &lemonteavideo_core::Sequence| g.tracks[0].clips.iter().map(|c| (c.start.as_f64(), c.source_in.as_f64(), c.freeze)).collect::<Vec<_>>();
        assert_eq!((g.name.as_str(), g.tracks[0].name.as_str(), &shot(&g)[..2]), ("曲 (映像)", "動画", &[(0.0, 1.0, false), (0.5, 3.0, false)][..]));
        // 映像の方はミュート: 曲の音は 1 つだけ鳴る
        let heard = |doc: &Doc| lemonteavideo_render::timeline::TimelineView::new(&doc.editor.project, &doc.seq_id).unwrap().audio_at(1.2).len();
        assert_eq!((doc.seq().tracks.iter().flat_map(|t| &t.clips).filter(|c| c.muted).count(), heard(&doc)), (1, 1));
        // 置いてある曲の上に、リンクした映像
        let on: Vec<_> = doc.seq().tracks.iter().flat_map(|t| &t.clips).map(|c| (matches!(c.source, ClipSource::Sequence { .. }), c.start.as_f64(), c.duration.as_f64(), c.link.clone())).collect();
        assert!(on.len() == 2 && on[0].0 != on[1].0 && on.iter().all(|c| c.1 == 1.0 && c.2 == 2.0 && c.3.is_some() && c.3 == on[0].3), "{on:?}");
        // 曲で、2 つ目の音符を 1 拍後ろへ
        let c = e.song().track(&t).unwrap().clips[0].id.clone();
        e.apply(Op::SetNotes { clip: c, list: vec![Note { id: 1, ..Note::new(0, beat, 36, 100) }, Note { id: 2, ..Note::new(beat * 2, beat, 37, 100) }], keep_made: false }).unwrap();
        lemonteavideo_song::io::save(e.song(), &file).unwrap();
        doc.songs.push((id.clone(), false));
        assert!(go(&mut doc, &mut msg).is_empty() && msg.contains("今の曲に合わせて"), "{msg}");
        let h = doc.editor.project.song_film(&id).unwrap();
        assert!(h.id == g.id && shot(h).contains(&(1.0, 3.0, false)), "{:?}", shot(h));
        // 1 回で元に戻る
        doc.undo();
        assert_eq!(shot(doc.editor.project.song_film(&id).unwrap()), shot(&g));
        // グループを消したら、読み込み直しても作らない。頼めば作る
        let mark = doc.editor.undo_mark();
        let placed: Vec<String> = doc.seq().tracks.iter().flat_map(|t| &t.clips).filter(|c| matches!(c.source, ClipSource::Sequence { .. })).map(|c| c.id.clone()).collect();
        for c in placed {
            doc.apply(Command::DeleteClip { timeline_id: doc.seq_id.clone(), clip_id: c }).unwrap();
        }
        doc.apply(Command::DeleteTimeline { timeline_id: g.id.clone() }).unwrap();
        doc.editor.join_undo(mark);
        doc.songs.push((id.clone(), false));
        for _ in 0..40 {
            assert!(films_idle(&mut doc));
        }
        doc.undo();
        // 映像のない曲では、頼んだときだけ知らせる
        lemonteavideo_song::io::save(&Song::default(), &file).unwrap();
        doc.undo();
        assert!(doc.editor.project.song_film(&id).is_none());
        doc.songs.push((id, true));
        go(&mut doc, &mut msg);
        assert!(msg.contains("ありません"), "{msg}");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
