//! 開いている曲と、選んでいるもの。曲を変えるのは、必ず `lemonteavideo_song` のコマンドで。

use lemonteavideo_song::edit::Outcome;
use lemonteavideo_song::model::TrackKind;
use lemonteavideo_song::{Clip, Editor, Note, Op, Song, Tick, TimeMap, Track, io};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub struct Doc {
    /// 開くたびに変わる番号（裏の仕事の結果を、別の曲に入れないように）
    pub id: u64,
    pub editor: Editor,
    pub path: Option<PathBuf>,
    /// 保存したときの版
    saved: u64,
    map: (u64, Arc<TimeMap>),
    /// 選んでいるトラック（マスターは "master"）
    pub track: Option<String>,
    pub clips: BTreeSet<String>,
    /// 下の画面で開いているクリップと、その中で選んでいる音符
    pub open: Option<String>,
    pub notes: BTreeSet<u32>,
    /// 直前の失敗（画面の下に出す）
    pub error: Option<String>,
}

impl Doc {
    pub fn new(song: Song, path: Option<PathBuf>) -> Doc {
        let editor = Editor::new(song);
        let map = (editor.revision(), Arc::new(editor.song().map()));
        let track = editor.song().tracks.first().map(|t| t.id.clone());
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        Doc { id: NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed), saved: editor.revision(), editor, path, map, track, clips: BTreeSet::new(), open: None, notes: BTreeSet::new(), error: None }
    }

    pub fn open(path: &Path) -> Result<Doc, String> {
        Ok(Doc::new(io::load(path)?, Some(path.to_path_buf())))
    }

    pub fn song(&self) -> &Arc<Song> {
        self.editor.song()
    }

    /// 拍と時刻の対応（曲が変わったときだけ作り直す）
    pub fn map(&mut self) -> Arc<TimeMap> {
        let r = self.editor.revision();
        if self.map.0 != r {
            self.map = (r, Arc::new(self.editor.song().map()));
        }
        self.map.1.clone()
    }

    pub fn dirty(&self) -> bool {
        self.editor.revision() != self.saved
    }

    /// 保存していないものとして扱う（自動保存から戻したとき）
    pub fn unsaved(&mut self) {
        self.saved = u64::MAX;
    }

    pub fn save(&mut self, path: &Path) -> Result<(), String> {
        io::save(self.song(), path)?;
        (self.path, self.saved) = (Some(path.to_path_buf()), self.editor.revision());
        Ok(())
    }

    /// 画面に出す名前
    pub fn title(&self) -> String {
        match &self.path {
            Some(p) => p.file_stem().unwrap_or_default().to_string_lossy().into_owned(),
            None if !self.song().name.is_empty() => self.song().name.clone(),
            None => tr!("名前のない曲").into(),
        }
    }

    fn done(&mut self, r: lemonteavideo_song::Result<Outcome>) -> Option<Outcome> {
        match r {
            Ok(o) => {
                self.tidy();
                Some(o)
            }
            Err(e) => {
                self.error = Some(e);
                None
            }
        }
    }

    pub fn apply(&mut self, op: Op) -> Option<Outcome> {
        let r = self.editor.apply(op);
        self.done(r)
    }

    pub fn apply_all(&mut self, ops: Vec<Op>) -> Option<Outcome> {
        if ops.is_empty() {
            return None;
        }
        let r = self.editor.apply_all(ops);
        self.done(r)
    }

    /// ドラッグ中など。同じ `key` の間は、取り消しの 1 段になる
    pub fn live(&mut self, key: &str, ops: Vec<Op>) -> Option<Outcome> {
        let r = self.editor.apply_live(key, ops);
        self.done(r)
    }

    /// 続いている操作を終える（窓を開いている間ずっと続く操作の、その窓から）。つまみや点を離したときは `end_drag`
    pub fn end_live(&mut self) {
        self.editor.end_live();
    }

    /// ボタンを離したときの、ドラッグの終わり。窓を開いている間ずっと続く操作（位置合わせ・音量をそろえる）は、その窓が終える
    pub fn end_drag(&mut self) {
        if !self.editor.live().is_some_and(|k| [crate::align_ui::KEY, crate::level_ui::KEY].contains(&k)) {
            self.end_live();
        }
    }

    /// 取り消しの段を増やさずに変える（前の操作の続き）
    pub fn amend(&mut self, ops: Vec<Op>) -> Option<Outcome> {
        let r = self.editor.amend(ops);
        self.done(r)
    }

    /// 利用者の操作ではない変化。取り消しの段にも、「保存していない」にもしない
    pub fn quiet(&mut self, ops: Vec<Op>) {
        let clean = !self.dirty();
        if self.amend(ops).is_some() && clean {
            self.saved = self.editor.revision();
        }
    }

    /// なくなったものを、選択から外す
    pub fn tidy(&mut self) {
        let s = self.editor.song().clone();
        self.clips.retain(|c| s.clip(c).is_some());
        if self.track.as_ref().is_some_and(|t| t != "master" && s.track(t).is_none()) {
            self.track = s.tracks.first().map(|t| t.id.clone());
        }
        if self.open.as_ref().is_some_and(|c| s.clip(c).is_none()) {
            self.open = None;
            self.notes.clear();
        }
        if let Some(n) = self.open.as_ref().and_then(|c| s.clip(c)).and_then(|c| c.as_notes()) {
            self.notes.retain(|id| n.list.iter().any(|x| x.id == *id));
        }
        if let Some(v) = self.open.as_ref().and_then(|c| s.clip(c)).and_then(|c| c.as_audio()).map(|a| &a.voice) {
            self.notes.retain(|id| v.as_ref().is_some_and(|v| v.notes.iter().any(|x| x.id == *id)));
        }
    }

    pub fn undo(&mut self, redo: bool) -> Option<String> {
        self.editor.end_live();
        let r = if redo { self.editor.redo() } else { self.editor.undo() };
        self.tidy();
        r
    }

    /// 選んでいるトラック
    pub fn selected(&self) -> Option<&Arc<Track>> {
        self.song().track(self.track.as_deref()?)
    }

    /// 下の画面で開いているクリップ（トラックと）
    pub fn opened(&self) -> Option<(Arc<Track>, Arc<Clip>)> {
        let (t, c) = self.song().find_clip(self.open.as_deref()?)?;
        let t = &self.song().tracks[t];
        Some((t.clone(), t.clips[c].clone()))
    }

    /// 選んでいるクリップ（並び順に）
    pub fn picked(&self) -> Vec<(Arc<Track>, Arc<Clip>)> {
        self.song().tracks.iter().flat_map(|t| t.clips.iter().filter(|c| self.clips.contains(&c.id)).map(move |c| (t.clone(), c.clone()))).collect()
    }

    /// 開いているクリップの、選んでいる音符
    pub fn picked_notes(&self) -> Vec<Note> {
        self.opened().and_then(|(_, c)| c.as_notes().map(|n| n.list.iter().filter(|x| self.notes.contains(&x.id)).cloned().collect())).unwrap_or_default()
    }

    /// クリップを選んで、下の画面で開く（音符ならピアノロール、音声なら音単位の編集）
    pub fn show_clip(&mut self, id: &str) {
        let s = self.song().clone();
        let Some((t, _)) = s.find_clip(id) else { return };
        self.track = Some(s.tracks[t].id.clone());
        self.clips = [id.to_string()].into();
        if self.open.as_deref() != Some(id) {
            self.open = Some(id.into());
            self.notes.clear();
        }
    }

    /// `at` から `len` の、空の音符のクリップを置いて開く
    pub fn new_clip(&mut self, track: &str, at: Tick, len: Tick) {
        if let Some(id) = self.apply(Op::AddClips { track: track.into(), clips: vec![Clip::notes(at, len, vec![])] }).and_then(|o| o.created.into_iter().next()) {
            self.show_clip(&id);
        }
    }

    pub fn delete_clips(&mut self) {
        let ids: Vec<String> = self.clips.iter().cloned().collect();
        if !ids.is_empty() {
            self.apply(Op::RemoveClips { ids });
        }
    }

    pub fn delete_notes(&mut self) {
        // 音声のクリップでは、選んでいるのは歌の音（消すのは `voice::mute`）
        if !self.opened().is_some_and(|(_, c)| c.as_notes().is_some()) {
            return;
        }
        if let Some(clip) = self.open.clone().filter(|_| !self.notes.is_empty()) {
            self.apply(Op::EditNotes { clip, add: vec![], set: vec![], remove: self.notes.iter().copied().collect() });
        }
    }

    /// 番号の付け方の決まった、新しいトラックの名前
    pub fn fresh_name(&self, base: &str) -> String {
        lemonteavideo_song::place::fresh(self.song(), base)
    }

    /// 選んでいるトラックの下に足して、選ぶ
    pub fn add_track(&mut self, t: Track) -> Option<String> {
        let index = self.track.as_ref().and_then(|t| self.song().track_index(t)).map(|i| i + 1);
        let id = self.apply(Op::AddTrack { track: t, index })?.created.into_iter().next()?;
        self.track = Some(id.clone());
        Some(id)
    }
}

/// トラックの名前（付いていなければ、種類の名前）
pub fn track_name(t: &Track) -> String {
    if t.name.is_empty() { kind_name(t.kind).into() } else { t.name.clone() }
}

/// トラックの種類の名前
pub fn kind_name(k: TrackKind) -> &'static str {
    match k {
        TrackKind::Notes => tr!("楽器"),
        TrackKind::Audio => tr!("音声"),
        TrackKind::Bus => tr!("バス"),
    }
}
