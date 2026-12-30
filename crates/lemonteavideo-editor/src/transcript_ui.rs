//! 文字起こしパネル（動画編集）。
//!
//! - 音声の選択: タイムライン上のマルチカメラの各アングル、または素材のクリップ
//! - 範囲: 表示中の範囲 / イン〜アウト / 全体。タイムラインの時刻から素材の時刻へ変換して文字起こしする
//! - 一覧: クリックでシーク、ダブルクリックで修正、右クリックで「字幕に使わない」、検索、再生位置に追従
//! - プレビューに字幕を重ねて表示、字幕クリップ（文字クリップ）の作成、SRT の書き出し
//! - 初回はモデルをダウンロード（約 1.6GB、利用者がボタンを押したときだけ）
//! - 歌詞を合わせる: 貼り付けた歌詞の行を文字起こしの文字と突き合わせて時刻を決め（`lemonteavideo_core::lyrics`）、
//!   字幕と同じように文字クリップにして新しいトラックに並べる・SRT に書き出す

use crate::state::{Doc, media_name};
use crate::timeline_ui::angle_color;
use eframe::egui::{self, RichText};
use lemonteavideo_ui::theme::Pal;
use lemonteavideo_core::command::Command;
use lemonteavideo_core::lyrics::{self, LyricLine};
use lemonteavideo_core::transcript::{self, Filter, PlacedSegment};
use lemonteavideo_core::{ClipSource, Rational, TextStyle, TrackKind, TranscriptSegment};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};

fn hms(t: f64) -> String {
    let s = t.max(0.0) as i64;
    format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}

/// 0:00:00.00（歌詞の行の時刻）
fn hms_ms(t: f64) -> String {
    let cs = (t.max(0.0) * 100.0).round() as i64;
    format!("{}:{:02}:{:02}.{:02}", cs / 360_000, cs / 6000 % 60, cs / 100 % 60, cs % 100)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RangeMode {
    View,
    InOut,
    Whole,
}

/// 文字起こしできる音声
#[derive(Clone, Debug, PartialEq)]
struct Source {
    label: String,
    media_id: String,
    /// 音声トラックが複数ある素材のどれか（None は既定の音声）
    stream_index: Option<u32>,
    /// 色付けに使うアングル番号
    angle_index: Option<usize>,
}

enum JobMsg {
    Progress { done: f64, total: f64, new: Vec<lemonteavideo_transcribe::Segment> },
    /// 区間ごとの結果と、モデルの名前
    Finished(Result<(Vec<lemonteavideo_transcribe::Output>, String), String>),
}

struct Job {
    /// 始めたときのプロジェクト（`Doc::id`。別のプロジェクトを開いたら、結果を登録しない）
    doc_id: u64,
    rx: Receiver<JobMsg>,
    cancel: Arc<AtomicBool>,
    done: f64,
    total: f64,
    /// 実行中に届いた行（タイムライン時刻, テキスト）
    live: Vec<(f64, String)>,
    media_id: String,
    stream_index: Option<u32>,
    label: String,
    /// 文字起こしする素材の区間 (途中を切って詰めたタイムラインでは何本かになる)
    spans: Vec<transcript::MediaSpan>,
    /// 順番待ちの項目から始めたものなら、その番号
    queue_index: Option<usize>,
}

/// 順番に処理する範囲
#[derive(Clone, Debug, PartialEq)]
enum QState {
    Waiting,
    Running,
    Done(usize),
    Failed(String),
    Cancelled,
}

#[derive(Clone, Debug)]
struct QItem {
    src: Source,
    /// タイムラインの範囲
    range: (f64, f64),
    /// 一覧に入れたときの素材の区間 (待っている間にタイムラインを編集しても、入れたときの所を文字起こしする)
    spans: Result<Vec<transcript::MediaSpan>, String>,
    state: QState,
}

struct Download {
    rx: Receiver<Result<(u64, u64), String>>,
    cancel: Arc<AtomicBool>,
    got: u64,
    total: u64,
}

/// タイムラインの範囲 `t0`〜`t1` にある、音声 `src` の素材の区間
fn spans_for(doc: &Doc, src: &Source, (t0, t1): (f64, f64)) -> Result<Vec<transcript::MediaSpan>, String> {
    let p = &doc.editor.project;
    if mapping_for(doc, &src.media_id, t0).is_none() {
        return Err(tr!("この音声はタイムラインにありません").into());
    }
    let dur = p.media(&src.media_id).and_then(|m| m.info.as_ref()).map(|i| i.duration);
    // 範囲の中に置かれている素材の区間ごとに (途中を切って詰めたタイムラインでも、捨てた所は飛ばして後ろまで)。
    // 2 秒までのすき間はつなぐ (言葉の途中で細かく切らないように)
    let range = (Rational::from_seconds_f64(t0, 1000), Rational::from_seconds_f64(t1, 1000));
    let mut spans = transcript::media_spans(p, doc.seq(), &src.media_id, range, Rational::integer(2));
    for s in &mut spans {
        // 素材の時刻は 1/1000 秒で覚える
        s.from = Rational::from_seconds_f64(s.from.as_f64(), 1000);
        s.to = Rational::from_seconds_f64(dur.map_or(s.to, |d| s.to.min(d)).as_f64(), 1000);
    }
    // 短すぎる区間 (0.2 秒未満) は声を聞き取れないので飛ばす
    spans.retain(|s| s.to - s.from >= Rational::new(1, 5));
    if spans.iter().map(|s| (s.to - s.from).as_f64()).sum::<f64>() < 0.5 {
        return Err(tr!("この範囲には、この音声の収録がありません").into());
    }
    Ok(spans)
}

pub struct TranscriptUi {
    /// `placed_now` の覚え: (編集の版, 結果)
    placed_memo: std::cell::RefCell<Option<(u64, std::rc::Rc<Vec<PlacedSegment>>)>>,
    source: usize,
    range_mode: RangeMode,
    include_singing: bool,
    /// 元素材から読む（環境設定に保存。オフならプロキシから）
    pub from_original: bool,
    search: String,
    follow: bool,
    /// 一覧・字幕・書き出しを選んだ音声だけにする
    only_source: bool,
    pub overlay: bool,
    job: Option<Job>,
    download: Option<Download>,
    /// 行の編集を始めた (カーソルを入れる)
    edit_focus: bool,
    missing_bytes: Option<u64>,
    editing: Option<(String, usize, String)>,
    pub status: String,
    /// 順番に処理する範囲の一覧
    queue: Vec<QItem>,
    /// 一覧を順番に処理中
    queue_running: bool,
    /// 歌詞を合わせる画面
    lyrics: LyricsUi,
}

/// 歌詞を合わせる画面の状態
#[derive(Default)]
struct LyricsUi {
    open: bool,
    /// 貼り付けた歌詞（改行で行に分ける）
    text: String,
    /// 合わせた結果と、そのときの範囲
    result: Option<(Vec<LyricLine>, (f64, f64))>,
    status: String,
}

impl Default for TranscriptUi {
    fn default() -> Self {
        TranscriptUi {
            placed_memo: Default::default(),
            source: 0,
            range_mode: RangeMode::View,
            include_singing: false,
            from_original: false,
            search: String::new(),
            follow: true,
            only_source: false,
            overlay: true,
            job: None,
            download: None,
            edit_focus: false,
            missing_bytes: None,
            editing: None,
            status: String::new(),
            queue: Vec::new(),
            queue_running: false,
            lyrics: LyricsUi::default(),
        }
    }
}

/// タイムライン上の音声の候補（マルチカメラの各アングル → 素材のクリップの順）
fn sources(doc: &Doc) -> Vec<Source> {
    let p = &doc.editor.project;
    let mut out: Vec<Source> = Vec::new();
    for t in &doc.seq().tracks {
        for c in &t.clips {
            match &c.source {
                ClipSource::Sequence { timeline_id, angle_id: Some(_), .. } => {
                    let Some(mc) = p.sequence(timeline_id) else { continue };
                    for (i, a) in mc.angles().iter().enumerate() {
                        // 音声のあるアングルだけ（音声だけのアングルも含む）
                        if a.audio_track.is_some() && !out.iter().any(|s| s.media_id == a.media_id) {
                            out.push(Source { label: format!("{} {}", i + 1, a.name), media_id: a.media_id.clone(), stream_index: a.audio.stream_index, angle_index: Some(i) });
                        }
                    }
                }
                ClipSource::Media { media_id, stream_index } => {
                    let has_audio = p.media(media_id).and_then(|m| m.info.as_ref()).is_some_and(|i| !i.audio.is_empty());
                    if has_audio && !out.iter().any(|s| &s.media_id == media_id && s.stream_index == *stream_index) {
                        out.push(Source { label: crate::state::clip_label(p, &c.source), media_id: media_id.clone(), stream_index: *stream_index, angle_index: None });
                    }
                }
                // 普通のネストの中の素材は、ネストを開いて文字起こしする
                ClipSource::Sequence { angle_id: None, .. } | ClipSource::Text { .. } | ClipSource::Animation { .. } => {}
            }
        }
    }
    out
}

/// 素材がタイムラインのどこに置かれているか（時刻 t 付近のクリップ。速度を変えたクリップはその倍率で）
fn mapping_for(doc: &Doc, media_id: &str, t: f64) -> Option<transcript::MediaMapping> {
    transcript::media_mapping_at(&doc.editor.project, doc.seq(), media_id, Rational::from_seconds_f64(t, 1000))
}

/// 文字起こしで読むファイル。既定はプロキシ、`from_original` なら元素材（`media::proxy::audio_source`）。どちらもなければ None
pub(crate) fn transcribe_path(p: &lemonteavideo_core::Project, media_id: &str, stream: Option<u32>, from_original: bool) -> Option<PathBuf> {
    let path = lemonteavideo_media::proxy::audio_source(p.media(media_id)?, stream, from_original, |x| crate::file_check::exists(x));
    crate::file_check::exists(&path).then_some(path)
}

/// タイムライン上の文字起こし（非表示の行も含む）
pub fn placed(doc: &Doc) -> Vec<PlacedSegment> {
    transcript::placed_segments(&doc.editor.project, doc.seq(), &Filter { transcript_ids: vec![], include_hidden: true })
}

pub fn is_hidden(doc: &Doc, g: &PlacedSegment) -> bool {
    doc.editor.project.transcripts.iter().find(|t| t.id == g.transcript_id).and_then(|t| t.segments.get(g.index)).is_some_and(|x| x.hidden)
}

impl TranscriptUi {
    /// `placed` の結果。編集したとき・タイムラインを切り替えたときだけ計算し直す（切れ目とカメラの多いタイムラインでは、数十ミリ秒かかる）
    fn placed_now(&self, doc: &Doc) -> std::rc::Rc<Vec<PlacedSegment>> {
        let mut memo = self.placed_memo.borrow_mut();
        match &*memo {
            Some((rev, v)) if *rev == doc.revision() => v.clone(),
            _ => {
                let v = std::rc::Rc::new(placed(doc));
                *memo = Some((doc.revision(), v.clone()));
                v
            }
        }
    }

    pub fn busy(&self) -> bool {
        self.job.is_some() || self.download.is_some()
    }

    /// 試験用: 素材 `id` を文字起こししている途中で、次の範囲も一覧で待っている状態にする。返したものを呼ぶと、1 行できて終わったことになる
    #[cfg(test)]
    pub fn test_job(&mut self, doc: &Doc, id: &str) -> impl FnOnce() + use<> {
        let (tx, rx) = channel();
        let spans = transcript::media_spans(&doc.editor.project, doc.seq(), id, (Rational::ZERO, Rational::integer(5)), Rational::integer(2));
        assert_eq!(spans.len(), 1);
        let src = Source { label: "a".into(), media_id: id.into(), stream_index: None, angle_index: None };
        self.queue = vec![QItem { src, range: (5.0, 10.0), spans: Err(String::new()), state: QState::Waiting }];
        self.queue_running = true;
        self.job = Some(Job { doc_id: doc.id, rx, cancel: Default::default(), done: 0.0, total: 5.0, live: vec![(0.0, tr!("前の歌詞").into())], media_id: id.into(), stream_index: None, label: "a".into(), spans, queue_index: None });
        move || {
            let seg = lemonteavideo_transcribe::Segment { start: 1.0, end: 2.0, text: tr!("前の歌詞").into(), no_speech: 0.0, confidence: 1.0 };
            tx.send(JobMsg::Finished(Ok((vec![lemonteavideo_transcribe::Output { language: "ja".into(), segments: vec![seg] }], "m".into())))).unwrap();
        }
    }

    /// 文字起こしの途中か（モデルのダウンロードは含まない）
    pub fn working(&self) -> bool {
        self.job.is_some() || self.queue_running
    }

    /// アプリを閉じる: 途中の文字起こし・モデルのダウンロードを中止し、残りの一覧も始めない（後片付けは `poll`）
    pub fn cancel_all(&mut self) {
        if let Some(j) = &self.job {
            j.cancel.store(true, Ordering::Relaxed);
        }
        if let Some(d) = &self.download {
            d.cancel.store(true, Ordering::Relaxed);
        }
        self.queue.clear();
        self.queue_running = false;
    }

    /// 別のプロジェクトに替わる: 途中の文字起こしを止め、前のプロジェクトの素材・範囲のものを捨てる
    /// （モデルのダウンロードは続ける。止めた文字起こしの後片付けは `poll`）
    pub fn leave_project(&mut self) {
        if let Some(j) = &self.job {
            j.cancel.store(true, Ordering::Relaxed);
        }
        self.queue.clear();
        self.queue_running = false;
        self.editing = None;
        self.lyrics = LyricsUi::default();
        self.source = 0;
        self.status.clear();
    }

    /// プレビューに重ねる字幕（時刻 t）
    pub fn overlay_text(&self, doc: &Doc, t: f64) -> String {
        if !self.overlay {
            return String::new();
        }
        // 再生中は毎コマ呼ばれる。文字起こしがなければ、何も調べない
        let have = !doc.editor.project.transcripts.is_empty();
        let src = if have && self.only_source { sources(doc).get(self.source).map(|s| s.media_id.clone()) } else { None };
        let mut lines: Vec<String> = Vec::new();
        let list = if have { self.placed_now(doc) } else { Default::default() };
        for g in list.iter().filter(|g| g.start.as_f64() <= t && t < g.end.as_f64()) {
            if is_hidden(doc, g) || (self.only_source && src.as_ref() != Some(&g.media_id)) {
                continue;
            }
            if !lines.contains(&g.text) {
                lines.push(g.text.clone());
            }
        }
        if lines.is_empty() {
            if let Some(j) = self.job.as_ref().filter(|j| j.doc_id == doc.id) {
                if let Some((_, x)) = j.live.iter().rev().find(|(s, _)| *s <= t && t < s + 4.0) {
                    return x.clone();
                }
            }
        }
        lines.join("\n")
    }

    fn missing(&mut self) -> u64 {
        *self.missing_bytes.get_or_insert_with(lemonteavideo_transcribe::models::missing_for_use)
    }

    pub fn poll(&mut self, doc: &mut Doc) {
        // モデルのダウンロード
        if let Some(d) = self.download.as_mut() {
            let mut end = None;
            while let Ok(m) = d.rx.try_recv() {
                match m {
                    Ok((0, 0)) => end = Some(Ok(())),
                    Ok((g, t)) => {
                        d.got = g;
                        d.total = t;
                    }
                    Err(e) => end = Some(Err(e)),
                }
            }
            if let Some(r) = end {
                self.download = None;
                self.missing_bytes = None;
                self.status = match r {
                    Ok(()) => tr!("モデルの準備ができました").into(),
                    Err(e) => e,
                };
            }
        }
        // 文字起こし
        let Some(job) = self.job.as_mut() else { return };
        if job.doc_id != doc.id {
            // 前のプロジェクトのもの: 止めて、終わるのを待つだけ（結果は今のプロジェクトに登録しない）
            job.cancel.store(true, Ordering::Relaxed);
            if job.rx.try_iter().any(|m| matches!(m, JobMsg::Finished(_))) {
                self.job = None;
            }
            return;
        }
        let mut finished = None;
        while let Ok(m) = job.rx.try_recv() {
            match m {
                JobMsg::Progress { done, total, new } => {
                    job.done = done;
                    job.total = total;
                    for g in new {
                        let t = Rational::from_seconds_f64(g.start, 1000);
                        if let Some(s) = job.spans.iter().rev().find(|s| s.from <= t).or(job.spans.first()) {
                            job.live.push((s.to_sequence(t).as_f64(), g.text));
                        }
                    }
                }
                JobMsg::Finished(r) => finished = Some(r),
            }
        }
        let Some(r) = finished else { return };
        let job = self.job.take().unwrap();
        let cancelled = job.cancel.load(Ordering::Relaxed);
        let qi = job.queue_index;
        let result_state = match &r {
            Ok((out, _)) => QState::Done(out.iter().map(|o| o.segments.len()).sum()),
            Err(_) if cancelled => QState::Cancelled,
            Err(e) => QState::Failed(e.clone()),
        };
        self.status = match r {
            Ok((out, model)) => {
                let n: usize = out.iter().map(|o| o.segments.len()).sum();
                let cmds = job
                    .spans
                    .iter()
                    .zip(out)
                    .map(|(s, o)| Command::AddTranscript {
                        media_id: job.media_id.clone(),
                        stream_index: job.stream_index,
                        range_start: s.from,
                        range_end: s.to,
                        language: o.language,
                        model: model.clone(),
                        segments: o
                            .segments
                            .iter()
                            .map(|g| TranscriptSegment { start: Rational::from_seconds_f64(g.start, 100), end: Rational::from_seconds_f64(g.end, 100), text: g.text.clone(), hidden: false })
                            .collect(),
                    })
                    .collect();
                match doc.apply_batch(cmds) {
                    Ok(_) => tf!("文字起こし完了: {} の {n} 行", job.label),
                    Err(e) => tf!("文字起こしを登録できません: {e}"),
                }
            }
            Err(e) => e,
        };
        if let Some(q) = qi.and_then(|i| self.queue.get_mut(i)) {
            q.state = result_state;
        }
        if cancelled {
            self.queue_running = false;
        }
        if self.queue_running {
            self.next_in_queue(doc);
        }
    }

    /// 一覧の次の範囲を始める（なければ終わり）
    fn next_in_queue(&mut self, doc: &Doc) {
        let Some(i) = self.queue.iter().position(|q| q.state == QState::Waiting) else {
            self.queue_running = false;
            let done = self.queue.iter().filter(|q| matches!(q.state, QState::Done(_))).count();
            self.status = tf!("一覧の文字起こしが終わりました ({done} / {} 範囲)", self.queue.len());
            return;
        };
        let q = self.queue[i].clone();
        self.start_spans(doc, &q.src, q.range, q.spans);
        match &mut self.job {
            Some(j) => {
                j.queue_index = Some(i);
                self.queue[i].state = QState::Running;
                self.status = tf!("文字起こし中 ({}/{}): {}", i + 1, self.queue.len(), self.status.trim_start_matches(tr!("文字起こし中: ")));
            }
            None => {
                // 始められなかった（範囲に収録がないなど）。理由を残して次へ
                self.queue[i].state = QState::Failed(self.status.clone());
                self.next_in_queue(doc);
            }
        }
    }

    fn range(&self, doc: &Doc, view_w: f32) -> (f64, f64) {
        match self.range_mode {
            RangeMode::View => (doc.view_start, doc.view_start + view_w as f64 / doc.px_per_sec),
            RangeMode::InOut => (doc.in_point.unwrap_or(0.0), doc.out_point.unwrap_or(doc.duration())),
            RangeMode::Whole => (0.0, doc.duration()),
        }
    }

    fn start(&mut self, doc: &Doc, src: &Source, range: (f64, f64)) {
        self.start_spans(doc, src, range, spans_for(doc, src, range));
    }

    /// 素材の区間 `spans` を文字起こしする (`t0`〜`t1` は表示のためのタイムラインの範囲)
    fn start_spans(&mut self, doc: &Doc, src: &Source, (t0, t1): (f64, f64), spans: Result<Vec<transcript::MediaSpan>, String>) {
        let p = &doc.editor.project;
        let Some(media) = p.media(&src.media_id) else { return };
        let spans = match spans {
            Ok(s) => s,
            Err(e) => {
                self.status = e;
                return;
            }
        };
        let total = spans.iter().map(|s| (s.to - s.from).as_f64()).sum::<f64>();
        let Some(path) = transcribe_path(p, &src.media_id, src.stream_index, self.from_original) else {
            self.status = tf!("素材がありません: {}", media.path);
            return;
        };
        let Some(model) = lemonteavideo_transcribe::find_default_model() else {
            self.missing_bytes = None;
            self.status = tr!("文字起こしモデルがありません").into();
            return;
        };
        let (tx, rx) = channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let c2 = cancel.clone();
        let opts = lemonteavideo_transcribe::Options { vad_threshold: if self.include_singing { 0.0 } else { 0.5 }, cancel: Some(cancel.clone()), ..Default::default() };
        let stream = src.stream_index;
        let from_proxy = media.proxy.as_ref().is_some_and(|px| path == PathBuf::from(&px.path));
        let ranges: Vec<(f64, f64)> = spans.iter().map(|s| (s.from.as_f64(), s.to.as_f64())).collect();
        std::thread::spawn(move || {
            let res = (|| {
                let tr = lemonteavideo_transcribe::Transcriber::load(&model, true).or_else(|_| lemonteavideo_transcribe::Transcriber::load(&model, false)).map_err(|e| e.to_string())?;
                let mut outs = Vec::new();
                let mut before = 0.0;
                for (from, to) in ranges {
                    let mut cb = |done: f64, _: f64, new: &[lemonteavideo_transcribe::Segment]| {
                        let _ = tx.send(JobMsg::Progress { done: before + done, total, new: new.to_vec() });
                        !c2.load(Ordering::Relaxed)
                    };
                    outs.push(tr.transcribe_file(&path, stream.map(|s| s as usize), from, to, &opts, &mut cb).map_err(|e| e.to_string())?);
                    before += to - from;
                }
                Ok((outs, tr.model_name.clone()))
            })();
            let _ = tx.send(JobMsg::Finished(res));
        });
        self.job = Some(Job { doc_id: doc.id, rx, cancel, done: 0.0, total, live: Vec::new(), media_id: src.media_id.clone(), stream_index: src.stream_index, label: src.label.clone(), spans, queue_index: None });
        self.status = tf!("文字起こし中: {} {}〜{} ({})", src.label, hms(t0), hms(t1), if from_proxy { tr!("プロキシから") } else { tr!("元素材から") });
    }

    /// 自己テスト用: 最初の音声で複数の範囲を一覧に入れて順番に処理
    pub fn test_queue(&mut self, doc: &Doc, ranges: &[(f64, f64)]) {
        if let Some(s) = sources(doc).first().cloned() {
            for r in ranges {
                self.queue.push(QItem { spans: spans_for(doc, &s, *r), src: s.clone(), range: *r, state: QState::Waiting });
            }
            self.queue_running = true;
            self.next_in_queue(doc);
        }
    }

    /// 自己テスト用: 一覧の状態
    pub fn queue_summary(&self) -> Vec<String> {
        self.queue.iter().map(|q| format!("{}〜{} {:?}", hms(q.range.0), hms(q.range.1), q.state)).collect()
    }

    pub fn queue_running(&self) -> bool {
        self.queue_running
    }

    /// 自己テスト用: 最初の音声で範囲を文字起こし
    pub fn test_start(&mut self, doc: &Doc, range: (f64, f64)) {
        if let Some(s) = sources(doc).first().cloned() {
            self.start(doc, &s, range);
        }
    }

    /// 自己テスト用: 範囲の行から字幕クリップを作る
    pub fn test_subtitles(&mut self, doc: &mut Doc, range: (f64, f64)) -> Result<usize, String> {
        let srcs = sources(doc);
        let segs = self.visible(doc, &srcs);
        let r = self.make_subtitle_clips(doc, &segs, range);
        if r.is_ok() {
            self.overlay = false;
        }
        r
    }

    /// 一覧・字幕に使う行
    fn visible(&self, doc: &Doc, srcs: &[Source]) -> Vec<PlacedSegment> {
        let src = srcs.get(self.source).map(|s| s.media_id.clone());
        placed(doc).into_iter().filter(|g| !self.only_source || src.as_ref() == Some(&g.media_id)).collect()
    }

    /// 文字起こしの行から字幕クリップ（文字クリップ）を作る。新しいビデオトラック「字幕」に置く。
    fn make_subtitle_clips(&self, doc: &mut Doc, segs: &[PlacedSegment], (t0, t1): (f64, f64)) -> Result<usize, String> {
        let fps = doc.fps();
        let mut rows: Vec<(Rational, Rational, String)> = Vec::new();
        for g in segs.iter().filter(|g| !is_hidden(doc, g) && g.end.as_f64() > t0 && g.start.as_f64() < t1) {
            let s = g.start.snap_to_frame(fps);
            let mut e = g.end.snap_to_frame(fps);
            // 前の行と重なる場合は、前の行を縮める
            if let Some(prev) = rows.last_mut() {
                if prev.1 > s {
                    prev.1 = s;
                }
                if prev.1 <= prev.0 {
                    rows.pop();
                }
            }
            if e <= s {
                e = s + Rational::from_frames(1, fps);
            }
            rows.push((s, e, g.text.trim().to_string()));
        }
        rows.retain(|r| r.1 > r.0 && !r.2.is_empty());
        if rows.is_empty() {
            return Err(tr!("この範囲に字幕にできる行がありません").into());
        }
        place_text_clips(doc, rows, tr!("字幕"))
    }

    /// 歌詞を合わせる: 範囲の文字起こし（字幕に使わない行と、「選んだ音声だけ」なら他の音声を除く）に、貼り付けた歌詞を合わせる
    fn align_lyrics(&mut self, doc: &Doc, srcs: &[Source], (t0, t1): (f64, f64)) {
        let rec: Vec<lyrics::Recognized> = self
            .visible(doc, srcs)
            .iter()
            .filter(|g| !is_hidden(doc, g) && g.end.as_f64() > t0 && g.start.as_f64() < t1)
            .map(|g| lyrics::Recognized { start: g.start.as_f64(), end: g.end.as_f64(), text: g.text.clone() })
            .collect();
        match lyrics::align(&self.lyrics.text, &rec, &lyrics::Options::default()) {
            Ok(lines) => {
                let est = lines.iter().filter(|l| l.estimated).count();
                self.lyrics.status = if est == 0 { tf!("{} 行を合わせました", lines.len()) } else { tf!("{} 行を合わせました (うち {est} 行は文字起こしに見つからず、前後の行から補いました)", lines.len()) };
                self.lyrics.result = Some((lines, (t0, t1)));
            }
            Err(e) => {
                self.lyrics.status = e;
                self.lyrics.result = None;
            }
        }
    }

    /// 合わせた歌詞の行を文字クリップにして、新しいビデオトラック「歌詞」に並べる（字幕クリップと同じ置き方）
    fn make_lyric_clips(&self, doc: &mut Doc, lines: &[LyricLine]) -> Result<usize, String> {
        let fps = doc.fps();
        let mut rows: Vec<(Rational, Rational, String)> = Vec::new();
        for l in lines {
            let s = Rational::from_seconds_f64(l.start, 1000).snap_to_frame(fps);
            let mut e = Rational::from_seconds_f64(l.end, 1000).snap_to_frame(fps);
            if let Some(prev) = rows.last_mut() {
                if prev.1 > s {
                    prev.1 = s;
                }
                if prev.1 <= prev.0 {
                    rows.pop();
                }
            }
            if e <= s {
                e = s + Rational::from_frames(1, fps);
            }
            rows.push((s, e, l.text.clone()));
        }
        rows.retain(|r| r.1 > r.0 && !r.2.is_empty());
        if rows.is_empty() {
            return Err(tr!("文字クリップにできる行がありません").into());
        }
        place_text_clips(doc, rows, tr!("歌詞"))
    }

    /// 歌詞を合わせる画面（別の窓）
    fn lyrics_window(&mut self, ctx: &egui::Context, doc: &mut Doc, srcs: &[Source], range: (f64, f64)) {
        let mut open = self.lyrics.open;
        let mut seek = None;
        egui::Window::new(tr!("歌詞を合わせる")).open(&mut open).default_size([560.0, 620.0]).resizable(true).collapsible(false).show(ctx, |ui| {
            ui.label(tr!("曲の歌詞を改行ごと貼り付けると、文字起こしの文字と比べて行ごとの時刻を決め、その通りに文字クリップを並べます。"));
            ui.label(
                RichText::new(tf!(
                    "合わせる文字起こし: {}〜{} (文字起こしパネルの「範囲」{})。歌は「歌や BGM 付きの声も文字起こしする」をオンにして先に文字起こししてください",
                    hms(range.0),
                    hms(range.1),
                    if self.only_source { tr!("・選んだ音声だけ") } else { "" }
                ))
                .small()
                .weak(),
            );
            let n = lyrics::split_lines(&self.lyrics.text).len();
            ui.horizontal(|ui| {
                ui.label(RichText::new(tr!("歌詞")).strong());
                ui.label(RichText::new(tf!("{n} 行 (空の行は除く)")).small().weak());
            });
            egui::ScrollArea::vertical().id_salt("tr-lyrics-text").max_height(220.0).show(ui, |ui| {
                ui.add(egui::TextEdit::multiline(&mut self.lyrics.text).desired_rows(10).desired_width(f32::INFINITY).hint_text(tr!("ここに歌詞を貼り付け (1 行ずつ改行。そのままコピーした改行のある文で OK)")));
            });
            ui.horizontal(|ui| {
                if ui.add_enabled(n > 0, egui::Button::new(tr!("文字起こしに合わせる"))).on_hover_text(tr!("歌詞と文字起こしを文字ごとに比べて、行ごとの始まり・終わりを決めます (誤認識・抜けがあっても、合う文字の多い所に置く。見つからない行は前後の行のあいだに補う)")).clicked() {
                    self.align_lyrics(doc, srcs, range);
                }
                if ui.add_enabled(!self.lyrics.text.is_empty(), egui::Button::new(tr!("消す"))).clicked() {
                    self.lyrics.text.clear();
                    self.lyrics.result = None;
                    self.lyrics.status.clear();
                }
            });
            if !self.lyrics.status.is_empty() {
                ui.label(RichText::new(&self.lyrics.status).small());
            }
            let Some((lines, _)) = &self.lyrics.result else { return };
            ui.separator();
            let lines = lines.clone();
            let mut make = false;
            let mut srt = false;
            ui.horizontal(|ui| {
                make = ui.button(tr!("文字クリップを作る")).on_hover_text(tr!("行ごとの文字クリップを、新しいトラック「歌詞」に並べます (インスペクターで大きさ・位置・文字のエフェクトを調整できます)")).clicked();
                srt = ui.button(tr!("SRT 書き出し...")).clicked();
            });
            let pos = doc.position();
            egui::ScrollArea::vertical().id_salt("tr-lyrics-result").auto_shrink([false, false]).show(ui, |ui| {
                egui::Grid::new("tr-lyrics-grid").num_columns(3).striped(true).show(ui, |ui| {
                    for l in &lines {
                        let cur = l.start <= pos && pos < l.end;
                        if ui.add(egui::Button::new(RichText::new(tf!("{}〜{}", hms_ms(l.start), hms_ms(l.end))).monospace()).small()).on_hover_text(tr!("この行の始まりへ移動")).clicked() {
                            seek = Some(l.start);
                        }
                        let mut t = RichText::new(&l.text);
                        if cur {
                            t = t.strong().background_color(Pal::of(ui).pick(egui::Color32::from_rgb(60, 60, 20), egui::Color32::from_rgb(255, 240, 160)));
                        }
                        ui.label(t);
                        if l.estimated {
                            ui.label(RichText::new(tr!("補った")).color(Pal::of(ui).warn())).on_hover_text(tr!("文字起こしに見つからなかったので、前後の行のあいだに置きました。文字クリップを作ったあとで位置を直してください"));
                        } else {
                            let col = if l.score >= 0.6 { Pal::of(ui).ok() } else { ui.visuals().weak_text_color() };
                            ui.label(RichText::new(format!("{:.0}%", l.score * 100.0)).color(col)).on_hover_text(tr!("行の文字のうち、文字起こしと同じ文字だった割合"));
                        }
                        ui.end_row();
                    }
                });
            });
            if make {
                self.lyrics.status = match self.make_lyric_clips(doc, &lines) {
                    Ok(n) => {
                        self.overlay = false;
                        tf!("歌詞の文字クリップを {n} 個作りました (トラック「歌詞」)")
                    }
                    Err(e) => e,
                };
            }
            if srt {
                let name = doc.path.as_ref().and_then(|p| p.file_stem()).map(|s| tf!("{}_歌詞.srt", s.to_string_lossy())).unwrap_or_else(|| tr!("歌詞.srt").into());
                if let Some(p) = rfd::FileDialog::new().add_filter("SRT", &["srt"]).set_file_name(name).save_file() {
                    self.lyrics.status = match std::fs::write(&p, lyrics::to_srt(&lines)) {
                        Ok(()) => tf!("{} 行を書き出しました: {}", lines.len(), p.display()),
                        Err(e) => tf!("書き出せません: {e}"),
                    };
                }
            }
        });
        self.lyrics.open = open;
        if let Some(t) = seek {
            doc.seek(t);
        }
    }

    /// 自己テスト用: 歌詞の画面を開いて、歌詞を入れて合わせる
    pub fn test_lyrics(&mut self, doc: &Doc, text: &str, range: (f64, f64)) -> String {
        let srcs = sources(doc);
        self.lyrics.open = true;
        self.lyrics.text = text.into();
        self.align_lyrics(doc, &srcs, range);
        self.lyrics.status.clone()
    }

    /// 自己テスト用: 合わせた歌詞を文字クリップにする
    pub fn test_lyric_clips(&mut self, doc: &mut Doc) -> Result<usize, String> {
        let lines = self.lyrics.result.as_ref().map(|r| r.0.clone()).unwrap_or_default();
        let r = self.make_lyric_clips(doc, &lines);
        if r.is_ok() {
            self.overlay = false;
        }
        r
    }

    /// 自己テスト（`--autotest-lyrics`。保存しない）: 最初の音声に試しの文字起こし（誤認識・余分なしゃべり入り。`--at` から 20 秒）を足し、
    /// 歌詞（改行の位置・書き方の違う 6 行）を貼って合わせ、画面を撮る（_1）。文字クリップを作って 2 行目のプレビューを撮る（_2）。終わったら true
    #[allow(clippy::too_many_arguments)]
    pub fn autotest_lyrics_step(&mut self, ctx: &egui::Context, doc: &mut Doc, stage: &mut u32, memo: &mut Vec<f64>, el: f64, at: f64, out: &std::path::Path, done: &Arc<AtomicBool>, focus: &mut Option<crate::layout::Panel>) -> bool {
        let shot = |n: u32| {
            let p = out.with_file_name(format!("{}_{n}.png", out.file_stem().unwrap_or_default().to_string_lossy()));
            let d = done.clone();
            d.store(false, Ordering::Release);
            ctx.request_screenshot(move |img| {
                crate::save_png(&p, &img);
                d.store(true, Ordering::Release);
            });
        };
        let is_done = done.load(Ordering::Acquire);
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
        match *stage {
            0 => {
                doc.set_playing(false);
                *focus = Some(crate::layout::Panel::Transcript);
                let Some(src) = sources(doc).first().cloned() else {
                    println!("autotest: [歌詞] 音声のあるクリップがありません");
                    return true;
                };
                let Some(map) = mapping_for(doc, &src.media_id, at) else { return true };
                let m0 = map.to_media(Rational::from_seconds_f64(at, 1000)).as_f64().max(0.0);
                // 文字起こしの試験の音声と同じ文と時刻（参照の SRT）に、誤認識と余分なしゃべりを入れたもの
                let rows = [
                    (0.0, 0.28, "えー"),
                    (0.28, 3.76, "こんにちは。これは文字お越しの動作テストです。"),
                    (3.76, 10.46, "ビジュアルスタジオ2026で作り直したプログラムが正しく動くかを確かめています"),
                    (10.46, 14.82, "今日は晴れていて、とても気持ちのいい一日です。"),
                    (15.5, 17.0, "ありがとうございました"),
                ];
                let segments = rows.iter().map(|(a, b, t)| TranscriptSegment { start: Rational::from_seconds_f64(m0 + a, 100), end: Rational::from_seconds_f64(m0 + b, 100), text: (*t).into(), hidden: false }).collect();
                let r = doc.apply(Command::AddTranscript { media_id: src.media_id.clone(), stream_index: src.stream_index, range_start: Rational::from_seconds_f64(m0, 1000), range_end: Rational::from_seconds_f64(m0 + 20.0, 1000), language: "ja".into(), model: "autotest".into(), segments });
                println!("autotest: [歌詞] 試しの文字起こし {:?}", r.map(|_| ()));
                let lyrics = "こんにちは\nこれは文字起こしの動作テストです\n\nVisual Studio 2026で作り直したプログラムが\n正しく動くかを確かめています\n今日は晴れていて\nとても気持ちの良い1日です\n";
                println!("autotest: [歌詞] {}", self.test_lyrics(doc, lyrics, (at, at + 20.0)));
                if let Some((lines, _)) = &self.lyrics.result {
                    for l in lines {
                        println!("autotest: [歌詞]   {:7.2}〜{:7.2} {:>4.0}%{} {}", l.start - at, l.end - at, l.score * 100.0, if l.estimated { " 補った" } else { "" }, l.text);
                    }
                }
                *memo = vec![el];
                *stage = 1;
            }
            1 if el > memo[0] + 2.0 => {
                shot(1);
                *stage = 2;
            }
            2 if is_done => {
                println!("autotest: [歌詞] 文字クリップ {:?}", self.test_lyric_clips(doc));
                self.lyrics.open = false;
                let second = self.lyrics.result.as_ref().and_then(|r| r.0.get(1)).map(|l| l.start + 0.3).unwrap_or(at);
                doc.seek(second);
                *memo = vec![el];
                *stage = 3;
            }
            3 if el > memo[0] + 3.0 => {
                shot(2);
                *stage = 4;
            }
            4 if is_done => return true,
            _ => {}
        }
        false
    }
}

/// 文字クリップを新しいビデオトラック「V? `name`」に並べる（字幕・歌詞）。並べた数
fn place_text_clips(doc: &mut Doc, rows: Vec<(Rational, Rational, String)>, name: &str) -> Result<usize, String> {
    {
        // 文字の書式は字幕クリップと同じ（下寄り・縁取り付き）
        let h = doc.seq().settings.flat_frame().1 as f64;
        let style = TextStyle { size: (h * 0.05).round(), outline_width: (h * 0.004).round().max(2.0), y: h * 0.40, font: lemonteavideo_render::fonts::new_text_spec(), ..Default::default() };
        let n = rows.len();
        let sid = doc.seq_id.clone();
        let tracks = doc.seq().tracks.iter().filter(|t| t.kind == TrackKind::Video).count();
        let mark = doc.editor.undo_mark();
        let out = doc.apply(Command::AddTrack { timeline_id: sid.clone(), kind: TrackKind::Video, name: format!("{} {name}", TrackKind::Video.default_name(tracks + 1)) })?;
        let track_id = out.created[0].clone();
        let cmds = rows
            .into_iter()
            .map(|(s, e, text)| Command::AddClip { timeline_id: sid.clone(), track_id: track_id.clone(), source: ClipSource::Text { text, style: style.clone() }, start: s, source_in: Rational::ZERO, duration: e - s, link: None })
            .collect();
        let r = doc.apply_batch(cmds);
        // トラックを足すのと並べるのを、1 回の「元に戻す」で
        doc.editor.join_undo(mark);
        r?;
        Ok(n)
    }
}

impl TranscriptUi {
    pub fn ui(&mut self, ui: &mut egui::Ui, doc: &mut Doc, view_w: f32) {
        let srcs = sources(doc);
        if self.source >= srcs.len() {
            self.source = 0;
        }
        // ---- 実行 ----
        if srcs.is_empty() {
            ui.label(RichText::new(tr!("タイムラインに音声のあるクリップを置くと文字起こしできます")).weak());
        } else {
            ui.horizontal(|ui| {
                ui.label(tr!("音声"));
                egui::ComboBox::from_id_salt("tr-src").selected_text(srcs[self.source].label.clone()).width(230.0).show_ui(ui, |ui| {
                    for (i, s) in srcs.iter().enumerate() {
                        ui.selectable_value(&mut self.source, i, &s.label);
                    }
                });
            });
        }
        ui.horizontal(|ui| {
            ui.label(tr!("範囲"));
            ui.radio_value(&mut self.range_mode, RangeMode::View, tr!("表示中"));
            ui.add_enabled_ui(doc.in_point.is_some() || doc.out_point.is_some(), |ui| {
                ui.radio_value(&mut self.range_mode, RangeMode::InOut, tr!("イン〜アウト"));
            });
            ui.radio_value(&mut self.range_mode, RangeMode::Whole, tr!("全体"));
        });
        ui.checkbox(&mut self.include_singing, tr!("歌や BGM 付きの声も文字起こしする")).on_hover_text(
            tr!("オフ: 会話だけを検出して文字起こし (無音での誤認識が少なく速い)\nオン: すべての区間を文字起こし (歌詞も拾うが、誤認識が増える)"),
        );
        let missing = self.missing();
        let range = self.range(doc, view_w);
        if let Some(d) = &self.download {
            let frac = if d.total > 0 { d.got as f32 / d.total as f32 } else { 0.0 };
            ui.add(egui::ProgressBar::new(frac).text(tf!("モデルをダウンロード中 {:.0} / {:.0} MB", d.got as f64 / 1e6, d.total as f64 / 1e6)));
            if ui.button(tr!("中止")).clicked() {
                d.cancel.store(true, Ordering::Relaxed);
            }
        } else if missing > 0 {
            ui.label(tr!("初めて使うときは、文字起こしモデルのダウンロードが必要です。"));
            ui.label(RichText::new(tf!("保存先: {}", lemonteavideo_transcribe::models::download_dir().display())).small().weak());
            if ui.button((lemonteavideo_ui::icons::atom(lemonteavideo_ui::icons::Icon::Download), tf!("モデルをダウンロード (約 {:.1} GB)", missing as f64 / 1e9))).clicked() {
                let (tx, rx) = channel();
                let cancel = Arc::new(AtomicBool::new(false));
                let c2 = cancel.clone();
                std::thread::spawn(move || {
                    let r = lemonteavideo_transcribe::models::download_missing(&mut |got, total| {
                        let _ = tx.send(Ok((got, total)));
                        !c2.load(Ordering::Relaxed)
                    });
                    let _ = tx.send(r.map(|_| (0, 0)).map_err(|e| e.to_string()));
                });
                self.download = Some(Download { rx, cancel, got: 0, total: missing });
            }
        } else if self.job.as_ref().is_some_and(|j| j.doc_id != doc.id) {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(tr!("前のプロジェクトの文字起こしを止めています..."));
            });
        } else if let Some(j) = &self.job {
            let frac = if j.total > 0.0 { (j.done / j.total) as f32 } else { 0.0 };
            ui.add(egui::ProgressBar::new(frac).show_percentage().text(format!("{} {:.0}%", j.label, frac * 100.0)));
            if ui.button(tr!("中止")).clicked() {
                j.cancel.store(true, Ordering::Relaxed);
            }
        } else if !srcs.is_empty() {
            let mins = ((range.1 - range.0) / 60.0).ceil().max(0.0) as i64;
            ui.horizontal(|ui| {
                if ui.button((lemonteavideo_ui::icons::atom(lemonteavideo_ui::icons::Icon::Play), tf!("文字起こし ({} 〜 {}、{} 分)", hms(range.0), hms(range.1), mins))).clicked() {
                    let s = srcs[self.source].clone();
                    self.start(doc, &s, range);
                }
                if ui.button(tr!("+ 一覧に追加")).on_hover_text(tr!("この音声と範囲を一覧に追加して、あとでまとめて順番に処理する (長い動画を 1 曲ずつなど)")).clicked() {
                    let src = srcs[self.source].clone();
                    match spans_for(doc, &src, range) {
                        Ok(s) => self.queue.push(QItem { src, range, spans: Ok(s), state: QState::Waiting }),
                        Err(e) => self.status = e,
                    }
                }
            });
        }
        // ---- 順番に処理する範囲の一覧 ----
        if !self.queue.is_empty() {
            ui.label(RichText::new(tr!("順番に処理する範囲")).strong());
            let mut remove = None;
            egui::Grid::new("tr-queue").num_columns(4).striped(true).show(ui, |ui| {
                for (i, q) in self.queue.iter().enumerate() {
                    ui.label(format!("{}", i + 1));
                    ui.label(tf!("{}  {}〜{}", q.src.label, hms(q.range.0), hms(q.range.1)));
                    let (text, col) = match &q.state {
                        QState::Waiting => (tr!("待ち").to_string(), ui.visuals().weak_text_color()),
                        QState::Running => {
                            let f = self.job.as_ref().filter(|j| j.queue_index == Some(i)).map(|j| if j.total > 0.0 { j.done / j.total } else { 0.0 }).unwrap_or(0.0);
                            (tf!("処理中 {:.0}%", f * 100.0), Pal::of(ui).info())
                        }
                        QState::Done(n) => (tf!("済み ({n} 行)"), Pal::of(ui).ok()),
                        QState::Failed(_) => (tr!("失敗").to_string(), Pal::of(ui).err()),
                        QState::Cancelled => (tr!("中止" @ "状態").to_string(), ui.visuals().weak_text_color()),
                    };
                    let r = ui.label(RichText::new(text).color(col));
                    if let QState::Failed(e) = &q.state {
                        r.on_hover_text(e);
                    }
                    if q.state != QState::Running && ui.small_button(lemonteavideo_ui::icons::atom_sized(lemonteavideo_ui::icons::Icon::Close, 10.0, None)).on_hover_text(tr!("一覧から外す")).clicked() {
                        remove = Some(i);
                    }
                    ui.end_row();
                }
            });
            if let Some(i) = remove {
                self.queue.remove(i);
                // 実行中の項目の番号をずらす
                if let Some(j) = self.job.as_mut() {
                    if let Some(k) = j.queue_index.filter(|k| *k > i) {
                        j.queue_index = Some(k - 1);
                    }
                }
            }
            ui.horizontal(|ui| {
                let waiting = self.queue.iter().filter(|q| q.state == QState::Waiting).count();
                if ui.add_enabled(waiting > 0 && self.job.is_none() && self.download.is_none() && missing == 0, egui::Button::new((lemonteavideo_ui::icons::atom(lemonteavideo_ui::icons::Icon::Play), tf!("一覧を順番に処理 ({waiting})")))).clicked() {
                    self.queue_running = true;
                    self.next_in_queue(doc);
                }
                if self.queue_running && ui.button(tr!("一覧の処理を止める")).on_hover_text(tr!("今の範囲が終わったら止める")).clicked() {
                    self.queue_running = false;
                }
                if ui.add_enabled(self.queue.iter().any(|q| matches!(q.state, QState::Done(_) | QState::Cancelled | QState::Failed(_))), egui::Button::new(tr!("終わったものを消す"))).clicked() {
                    self.queue.retain(|q| matches!(q.state, QState::Waiting | QState::Running));
                    if let Some(j) = self.job.as_mut() {
                        j.queue_index = self.queue.iter().position(|q| q.state == QState::Running);
                    }
                }
            });
        }
        if !self.status.is_empty() {
            ui.label(RichText::new(&self.status).small());
        }
        ui.separator();

        // ---- 一覧の操作 ----
        let segs = self.visible(doc, &srcs);
        ui.horizontal(|ui| {
            ui.label(tr!("検索"));
            ui.add(egui::TextEdit::singleline(&mut self.search).desired_width(120.0));
            ui.checkbox(&mut self.follow, tr!("追従"));
            ui.checkbox(&mut self.overlay, tr!("プレビューに表示")).on_hover_text(tr!("確認用の表示で、書き出しには入りません。書き出すには「字幕クリップを作る」"));
        });
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut self.only_source, tr!("選んだ音声だけ")).on_hover_text(tr!("複数のマイクを文字起こしした場合に、同じ発言が重複しないようにする"));
            if ui.add_enabled(!segs.is_empty(), egui::Button::new(tr!("字幕クリップを作る"))).on_hover_text(tr!("範囲内の行を文字クリップにして、新しいトラックに並べる")).clicked() {
                let r = self.make_subtitle_clips(doc, &segs, range);
                self.status = match r {
                    Ok(n) => {
                        // 字幕クリップと重なって二重に見えないよう、プレビューへの重ね表示は切る
                        self.overlay = false;
                        tf!("字幕クリップを {n} 個作りました (インスペクターで大きさ・位置を調整できます)")
                    }
                    Err(e) => e,
                };
            }
            if ui.button(tr!("歌詞を合わせる...")).on_hover_text(tr!("曲の歌詞を貼り付けて、文字起こしと比べた時刻で行ごとの文字クリップを並べます")).clicked() {
                self.lyrics.open = true;
            }
            if ui.add_enabled(!segs.is_empty(), egui::Button::new(tr!("SRT 書き出し..."))).clicked() {
                let name = doc.path.as_ref().and_then(|p| p.file_stem()).map(|s| format!("{}.srt", s.to_string_lossy())).unwrap_or_else(|| tr!("字幕.srt").into());
                if let Some(p) = rfd::FileDialog::new().add_filter("SRT", &["srt"]).add_filter("WebVTT", &["vtt"]).set_file_name(name).save_file() {
                    let shown: Vec<PlacedSegment> = segs.iter().filter(|g| !is_hidden(doc, g)).cloned().collect();
                    let text = if p.extension().is_some_and(|e| e.eq_ignore_ascii_case("vtt")) { transcript::to_vtt(&shown) } else { transcript::to_srt(&shown) };
                    self.status = match std::fs::write(&p, text) {
                        Ok(()) => tf!("{} 行を書き出しました: {}", shown.len(), p.display()),
                        Err(e) => tf!("書き出せません: {e}"),
                    };
                }
            }
        });

        // ---- 一覧 ----
        let pos = doc.position();
        let q = self.search.trim().to_string();
        let current = segs.iter().rposition(|g| g.start.as_f64() <= pos + 1e-6);
        let angle_of = |media_id: &str| srcs.iter().find(|s| s.media_id == media_id).and_then(|s| s.angle_index);
        let mut apply: Option<Command> = None;
        let mut seek: Option<f64> = None;
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            for (k, g) in segs.iter().enumerate() {
                if !q.is_empty() && !g.text.contains(&q) {
                    continue;
                }
                let hidden = is_hidden(doc, g);
                let is_cur = Some(k) == current;
                let editing_this = self.editing.as_ref().is_some_and(|(t, i, _)| *t == g.transcript_id && *i == g.index);
                ui.horizontal_wrapped(|ui| {
                    let col = Pal::of(ui).fg(angle_of(&g.media_id).map(angle_color).unwrap_or(egui::Color32::GRAY));
                    if ui.add(egui::Button::new(RichText::new(hms(g.start.as_f64())).monospace().color(col)).small()).on_hover_text(media_name(&doc.editor.project, &g.media_id)).clicked() {
                        seek = Some(g.start.as_f64());
                    }
                    if editing_this {
                        let (_, _, buf) = self.editing.as_mut().unwrap();
                        let r = ui.add(egui::TextEdit::singleline(buf).desired_width(ui.available_width() - 50.0));
                        // 編集を始めたときだけカーソルを入れる。別の所を押す・Enter で確定 (Esc は下でやめる)
                        if self.edit_focus {
                            self.edit_focus = false;
                            r.request_focus();
                        }
                        let done = r.lost_focus() && !ui.input(|i| i.key_pressed(egui::Key::Escape));
                        if ui.small_button(tr!("確定")).clicked() || done {
                            apply = Some(Command::EditTranscriptSegment { transcript_id: g.transcript_id.clone(), index: g.index, text: Some(buf.clone()), start: None, end: None, hidden: None });
                        }
                    } else {
                        let mut text = RichText::new(&g.text);
                        if hidden {
                            text = text.strikethrough().weak();
                        }
                        if is_cur {
                            text = text.strong().background_color(Pal::of(ui).pick(egui::Color32::from_rgb(60, 60, 20), egui::Color32::from_rgb(255, 240, 160)));
                        }
                        let r = ui.add(egui::Label::new(text).sense(egui::Sense::click()));
                        if r.clicked() {
                            seek = Some(g.start.as_f64());
                        }
                        if r.double_clicked() {
                            self.editing = Some((g.transcript_id.clone(), g.index, g.text.clone()));
                            self.edit_focus = true;
                        }
                        r.context_menu(|ui| {
                            if ui.button(tr!("修正 (ダブルクリックでも可)")).clicked() {
                                self.editing = Some((g.transcript_id.clone(), g.index, g.text.clone()));
                            self.edit_focus = true;
                                ui.close();
                            }
                            if ui.button(if hidden { tr!("字幕に使う") } else { tr!("字幕に使わない (誤認識など)") }).clicked() {
                                apply = Some(Command::EditTranscriptSegment { transcript_id: g.transcript_id.clone(), index: g.index, text: None, start: None, end: None, hidden: Some(!hidden) });
                                ui.close();
                            }
                            if ui.button(tr!("この時刻にマーカー")).clicked() {
                                let name: String = g.text.chars().take(20).collect();
                                apply = Some(Command::AddMarker { timeline_id: doc.seq_id.clone(), time: g.start.snap_to_frame(doc.fps()), name, comment: String::new() });
                                ui.close();
                            }
                        });
                        if is_cur && self.follow && doc.playing {
                            r.scroll_to_me(Some(egui::Align::Center));
                        }
                    }
                });
            }
            if segs.is_empty() {
                ui.label(RichText::new(tr!("まだ文字起こしがありません")).weak());
            }
        });
        if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.editing = None;
        }
        if let Some(c) = apply {
            if let Err(e) = doc.apply(c) {
                self.status = e;
            }
            self.editing = None;
        }
        if let Some(t) = seek {
            doc.seek(t);
        }
        if self.lyrics.open {
            let ctx = ui.ctx().clone();
            self.lyrics_window(&ctx, doc, &srcs, range);
        }
    }
}
