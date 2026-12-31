//! ファイルの出し入れ: 音声・MIDI・音色のファイルの読み込みと、自動保存・最近使ったファイル。

use crate::doc::Doc;
use crate::sounds;
use crate::view::Cx;
use lemonteavideo_i18n::tf;
use lemonteavideo_media::ffmpeg_exe::{read_setting, write_setting};
use lemonteavideo_song::model::TrackKind;
use lemonteavideo_song::{Clip, Op, Tick, io, midi, place, singers};
use lemonteavideo_sound::sampler;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// 音声のクリップにできるファイル（動画からも、音声だけを使う）
pub const AUDIO: &[&str] = &["wav", "mp3", "m4a", "aac", "flac", "ogg", "opus", "aiff", "aif", "wv", "w64", "caf", "tta", "ape", "mka", "oga", "m4b", "wma", "mp4", "mov", "mkv", "webm"];
pub const MIDI: &[&str] = &["mid", "midi", "kar"];

fn ext(p: &Path) -> String {
    p.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default()
}

pub fn is_audio(p: &Path) -> bool {
    AUDIO.contains(&ext(p).as_str())
}

pub fn is_song(p: &Path) -> bool {
    ext(p) == io::EXT
}

fn stem(p: &Path) -> String {
    p.file_stem().unwrap_or_default().to_string_lossy().into_owned()
}

/// 調べた素材
pub use lemonteavideo_sound::bank::media;

/// 音声のファイルを並べる: 1 本目は `track`（なければ新しいトラック）に、あとは 1 つずつ新しいトラックに。読めなかったわけを返す
fn audio(doc: &mut Doc, files: &[PathBuf], track: Option<&str>, at: Tick) -> Vec<String> {
    use rayon::prelude::*;
    let (mut list, mut bad) = (Vec::new(), Vec::new());
    for (p, m) in files.iter().zip(files.par_iter().map(|p| media(p)).collect::<Vec<_>>()) {
        match m {
            Ok(media) => list.push(place::Sound { name: stem(p), media }),
            Err(e) => bad.push(e),
        }
    }
    let index = doc.track.as_ref().and_then(|t| doc.song().track_index(t)).map(|i| i + 1);
    let clip = place::ops(doc.song(), list, track, index, at).and_then(|(ops, made)| {
        let Some((_, c)) = made.last().cloned() else { return Ok(None) };
        Ok(doc.apply_all(ops).map(|_| c))
    });
    match clip {
        Ok(Some(c)) => doc.show_clip(&c),
        Ok(None) => {}
        Err(e) => bad.push(e),
    }
    bad
}

/// MIDI ファイルと、歌声合成ソフトのデータ
fn midi_file(cx: &mut Cx, p: &Path, at: Tick) -> Result<(), String> {
    let data = std::fs::read(p).map_err(|e| tf!("{} を開けません: {e}", p.display()))?;
    let e = ext(p);
    let m = if singers::EXTS.contains(&e.as_str()) { singers::read(&e, &data)? } else { midi::read(&data)? };
    let first = cx.doc.song().tracks.is_empty();
    let mut ops = Vec::new();
    if first {
        // 空の曲なら、テンポ・拍子なども受け継ぐ
        if cx.doc.song().name.is_empty() {
            ops.push(Op::SetSong { name: Some(if m.name.is_empty() { stem(p) } else { m.name.clone() }), sample_rate: None, audio_processing: None, end: None, tail: None, tuning: None });
        }
        if !m.tempo.is_empty() {
            ops.push(Op::SetTempo { tempo: m.tempo.clone() });
        }
        if !m.meter.is_empty() {
            ops.push(Op::SetMeter { meter: m.meter.clone() });
        }
        if !m.keys.is_empty() {
            ops.push(Op::SetKeys { keys: m.keys.clone() });
        }
        if !m.markers.is_empty() {
            ops.push(Op::SetMarkers { markers: m.markers.clone() });
        }
    }
    let at = if first { 0 } else { at };
    let count = m.tracks.len();
    for mut t in m.tracks {
        if t.name.is_empty() {
            t.name = sounds::source_name(&t.source);
        }
        t.clips = t.clips.into_iter().map(|c| Arc::new(Clip { at: c.at + at, ..(*c).clone() })).collect();
        ops.push(Op::AddTrack { track: t, index: None });
    }
    if count == 0 {
        return Err(tf!("{} に、音符がありません", p.display()));
    }
    cx.doc.apply_all(ops);
    cx.view.fit = first;
    Ok(())
}

/// いろいろなファイルを読み込む（ドロップ・「読み込む」）。`track` は落とした所のトラック
pub fn import(cx: &mut Cx, mut files: Vec<PathBuf>, track: Option<String>, at: Tick) {
    // 落とした順は決まらないので、名前の順に
    files.sort_by(|a, b| place::natural(&a.to_string_lossy(), &b.to_string_lossy()));
    let count = files.len();
    // 何本か落としたら、2 本目からは別のトラックに（パラの音声など）
    let (sounds, files): (Vec<PathBuf>, Vec<PathBuf>) = files.into_iter().partition(|p| AUDIO.contains(&ext(p).as_str()));
    // スライサーのトラックに落としたら、切り分ける素材に
    if let Some(t) = track.clone().filter(|t| !sounds.is_empty() && files.is_empty() && cx.doc.song().track(t).is_some_and(|t| t.slicer().is_some())) {
        return crate::slicer_ui::add_files(cx, &sounds, Some(t));
    }
    let mut bad = if sounds.is_empty() { Vec::new() } else { audio(&mut cx.doc, &sounds, track.as_deref(), at) };
    for p in files {
        let e = ext(&p);
        let r = if MIDI.contains(&e.as_str()) || singers::EXTS.contains(&e.as_str()) {
            midi_file(cx, &p, at)
        } else if sampler::EXTS.contains(&e.as_str()) {
            let s = sounds::file_source(&p);
            let on = track.clone().or(cx.doc.track.clone()).filter(|t| cx.doc.song().track(t).is_some_and(|t| t.kind == TrackKind::Notes));
            match on {
                Some(id) => drop(cx.doc.apply(Op::SetTrack { id, name: None, color: None, source: Some(s), fixed: None, index: None })),
                None => sounds::add(cx, s),
            }
            Ok(())
        } else {
            Err(tf!("{} は、読み込める形式ではありません", p.display()))
        };
        if let Err(e) = r {
            bad.push(e);
        }
    }
    if let Some(e) = bad.first() {
        cx.complain(if bad.len() > 1 { tf!("{e} (ほか {} 個)", bad.len() - 1) } else { e.clone() });
    } else if count > 0 {
        cx.say(tf!("{count} 個のファイルを読み込みました"));
    }
}

/// 見つからない素材のファイル
pub fn missing(doc: &Doc) -> Vec<String> {
    let s = doc.song();
    s.media.iter().filter(|m| s.uses_media(&m.id) && !Path::new(&m.path).is_file()).map(|m| m.path.clone()).collect()
}

const RECENT: &str = "recent_songs";

pub fn recent() -> Vec<PathBuf> {
    read_setting(RECENT).and_then(|v| v.as_array().cloned()).unwrap_or_default().iter().filter_map(|v| v.as_str().map(PathBuf::from)).collect()
}

pub fn remember(p: &Path) {
    let mut v = recent();
    v.retain(|x| !lemonteavideo_sound::bank::same_file(x, p));
    v.insert(0, p.to_path_buf());
    v.truncate(12);
    write_setting(RECENT, v.iter().map(|p| Value::from(p.to_string_lossy().into_owned())).collect());
}

/// 自動保存。落ちたときに、次の起動で戻せるように、別のフォルダに書く。使っている間は `.lock` を開いたままにして、ほかの窓と見分ける
pub struct AutoSave {
    /// 消したあとに、裏で書き終えたものを残さないための番号
    round: Arc<std::sync::atomic::AtomicU64>,
    base: Option<PathBuf>,
    _lock: Option<std::fs::File>,
    seen: u64,
    at: Instant,
    /// 裏で書いているもの（終わる前に待つ。`last`）
    #[cfg(not(windows))]
    writing: Option<std::thread::JoinHandle<()>>,
}

/// 残っていた自動保存
#[derive(Clone, Debug)]
pub struct Left {
    pub file: PathBuf,
    pub name: String,
    pub path: Option<PathBuf>,
}

fn dir() -> Option<PathBuf> {
    lemonteavideo_core::dirs::local().map(|d| d.join("lemonteavideo").join("song-autosave"))
}

impl AutoSave {
    pub fn new(on: bool) -> AutoSave {
        let base = dir().filter(|_| on).and_then(|d| {
            std::fs::create_dir_all(&d).ok()?;
            let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
            Some(d.join(format!("{}-{t}", std::process::id())))
        });
        let l = base.as_ref().and_then(|b| lemonteavideo_core::io::lock_file(&b.with_extension("lock")).ok());
        AutoSave {
            round: Default::default(),
            base,
            _lock: l,
            seen: 0,
            at: Instant::now(),
            #[cfg(not(windows))]
            writing: None,
        }
    }

    /// 変わっていれば、30 秒ごとに書く（書くのは裏で）
    pub fn tick(&mut self, doc: &Doc) {
        let r = doc.editor.revision();
        let Some(b) = self.base.clone().filter(|_| doc.dirty() && r != self.seen && self.at.elapsed() > Duration::from_secs(30)) else { return };
        (self.seen, self.at) = (r, Instant::now());
        let (song, info) = (doc.song().clone(), json!({ "name": doc.title(), "path": doc.path }));
        let round = self.round.clone();
        let now = round.load(std::sync::atomic::Ordering::Acquire);
        let _job = std::thread::spawn(move || {
            if io::save(&song, &b.with_extension(io::EXT)).is_ok() {
                let _ = std::fs::write(b.with_extension("json"), info.to_string());
            }
            if round.load(std::sync::atomic::Ordering::Acquire) != now {
                forget(&b);
            }
        });
        #[cfg(not(windows))]
        (self.writing = Some(_job));
    }

    /// 閉じてよいかを聞けずに終わるとき: 保存していなければ、次に開いたときに戻せるように、今すぐ書く
    #[cfg(not(windows))]
    pub fn last(&mut self, doc: &Doc) {
        // 同じファイルに、裏でも書いている途中かもしれない
        if let Some(t) = self.writing.take() {
            let _ = t.join();
        }
        let Some(b) = self.base.clone().filter(|_| doc.dirty()) else { return self.close() };
        if io::save(doc.song(), &b.with_extension(io::EXT)).is_ok() {
            let _ = std::fs::write(b.with_extension("json"), json!({ "name": doc.title(), "path": doc.path }).to_string());
        }
    }

    /// 保存した・何もせずに閉じるときは、もう要らない
    pub fn clear(&mut self) {
        self.round.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        if let Some(b) = &self.base {
            forget(b);
        }
        (self.seen, self.at) = (0, Instant::now());
    }

    /// 戻した自動保存を、この窓のものとして引き継ぐ
    pub fn adopt(&mut self, l: &Left) {
        let ok = self.base.as_ref().is_some_and(|b| [io::EXT, "json"].iter().all(|e| std::fs::rename(l.file.with_extension(e), b.with_extension(e)).is_ok()));
        if ok {
            let _ = std::fs::remove_file(l.file.with_extension("lock"));
        }
    }

    /// 閉じる
    pub fn close(&mut self) {
        self.clear();
        self._lock = None;
        if let Some(b) = self.base.take() {
            let _ = std::fs::remove_file(b.with_extension("lock"));
        }
    }

    /// 前に落ちたときの残り
    pub fn left() -> Vec<Left> {
        let Some(Ok(list)) = dir().map(std::fs::read_dir) else { return Vec::new() };
        let mut v: Vec<Left> = list
            .flatten()
            .map(|f| f.path())
            .filter(|p| ext(p) == "json" && p.with_extension(io::EXT).is_file())
            // 開いたままなら、ほかの窓が使っている
            .filter(|p| lemonteavideo_core::io::lock_file(&p.with_extension("lock")).is_ok())
            .filter_map(|p| {
                let j: Value = serde_json::from_str(&std::fs::read_to_string(&p).ok()?).ok()?;
                Some(Left { file: p.with_extension(io::EXT), name: j["name"].as_str().unwrap_or("").into(), path: j["path"].as_str().map(PathBuf::from) })
            })
            .collect();
        v.sort_by(|a, b| b.file.cmp(&a.file));
        v
    }
}

fn forget(base: &Path) {
    for e in ["json", io::EXT] {
        let _ = std::fs::remove_file(base.with_extension(e));
    }
}

impl Left {
    /// 読み込む（名前のない曲に、自動保存のファイル名を付けない）
    pub fn load(&self) -> Result<lemonteavideo_song::Song, String> {
        let mut s = io::load(&self.file)?;
        if s.name == stem(&self.file) {
            s.name.clear();
        }
        Ok(s)
    }

    pub fn remove(&self) {
        for e in ["json", io::EXT, "lock"] {
            let _ = std::fs::remove_file(self.file.with_extension(e));
        }
    }
}
