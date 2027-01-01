//! 編集コマンドと、取り消し・やり直し。
//!
//! 画面・AI・コマンドライン版のどれも、曲はこのコマンド（JSON では `{"op": "add_track", …}`）だけで変える。
//! 取り消しは、曲まるごとの写しを積む（中身は `Arc` なので、増えるのは変えた所だけ）。

use crate::Result;
use crate::model::*;
use crate::theory::Tonality;
use crate::time::{Meter, Tempo, Tick, TimeMap};
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::BTreeMap;
use std::sync::Arc;

/// 「書いていない」と「null（なしにする）」を分けて読む
fn some<'de, T: Deserialize<'de>, D: Deserializer<'de>>(d: D) -> std::result::Result<Option<Option<T>>, D::Error> {
    Option::<T>::deserialize(d).map(Some)
}

/// 音符の一部だけを変える
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct NoteChange {
    pub id: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<Tick>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub len: Option<Tick>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vel: Option<u8>,
    #[serde(default, deserialize_with = "some", skip_serializing_if = "Option::is_none")]
    pub lyric: Option<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mute: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cents: Option<f32>,
}

/// クリップの一部だけを変える（音符のクリップ・音声のクリップにない項目は、書くと断る）
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct ClipChange {
    pub id: String,
    /// 移すトラック
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub track: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<Tick>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mute: Option<bool>,
    // 音符のクリップ
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub len: Option<Tick>,
    #[serde(default, deserialize_with = "some", skip_serializing_if = "Option::is_none")]
    pub cycle: Option<Option<Tick>>,
    // 音声のクリップ
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secs: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gain_db: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fade_in: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fade_out: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed: Option<f64>,
    #[serde(default, deserialize_with = "some", skip_serializing_if = "Option::is_none")]
    pub bpm: Option<Option<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pitch: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stretch: Option<Stretch>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reverse: Option<bool>,
    /// 鳴らすテイク（重ね録りしたもの。0 から）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub take: Option<usize>,
}

/// ミキサーの一部だけを変える
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct ChannelChange {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gain_db: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pan: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mute: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub solo: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invert: Option<bool>,
    #[serde(default, deserialize_with = "some", skip_serializing_if = "Option::is_none")]
    pub output: Option<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cue: Option<bool>,
}

/// 音単位の編集の 1 音を変える
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct VoiceChange {
    pub id: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pitch: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shift: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drift: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vibrato: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub formant: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gain_db: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mute: Option<bool>,
}

/// ARA2 のプラグインでの、クリップ 1 つの編集（None なら、はじめの状態）
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct AraChange {
    pub clip: String,
    #[serde(default, with = "crate::model::arc_opt")]
    pub edit: Option<Arc<AraEdit>>,
}

/// 編集コマンド
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Op {
    /// 曲の名前・設定
    SetSong {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sample_rate: Option<u32>,
        /// 音声の内部処理（"float32"・"float64"）
        #[serde(default, skip_serializing_if = "Option::is_none")]
        audio_processing: Option<Processing>,
        /// 曲の終わり（null で、最後の音まで）
        #[serde(default, deserialize_with = "some", skip_serializing_if = "Option::is_none")]
        end: Option<Option<Tick>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tail: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tuning: Option<f64>,
    },
    /// スライサーの映像の、画面の使い方（"newest"・"split"）
    SetScreen { screen: crate::slicer::Screen },
    /// 曲の情報（`model::TAGS`）。渡したものだけを変える。null か空の文字で消す
    SetTags {
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        tags: BTreeMap<String, Option<String>>,
        /// ジャケットの画像の場所（null で外す）
        #[serde(default, deserialize_with = "some", skip_serializing_if = "Option::is_none")]
        cover: Option<Option<String>>,
    },
    SetTempo { tempo: Vec<Tempo> },
    SetMeter { meter: Vec<Meter> },
    SetKeys { keys: Vec<KeyAt> },
    /// コードを入れ替える。`from`・`to` があれば、その範囲だけ
    SetChords {
        chords: Vec<ChordAt>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Option<Tick>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        to: Option<Tick>,
    },
    SetSections { sections: Vec<Section> },
    SetMarkers { markers: Vec<Marker> },
    SetCue { cue: Cue },
    AddMedia { media: Media },
    SetMedia { media: Media },
    /// 使っていない素材を外す
    RemoveMedia { ids: Vec<String> },
    /// トラックを足す（ID は付け直す）
    AddTrack {
        track: Track,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<usize>,
    },
    SetTrack {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        color: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source: Option<Source>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fixed: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<usize>,
    },
    RemoveTracks { ids: Vec<String> },
    /// 録音に使うマイクを決める（None なら、録音の設定で選んだもの）
    SetMic {
        track: String,
        #[serde(default)]
        mic: Option<Mic>,
    },
    /// ミキサーの列を変える。`track` が "master" ならマスター
    SetChannel {
        track: String,
        #[serde(flatten)]
        change: ChannelChange,
    },
    SetInserts { track: String, inserts: Vec<Insert> },
    SetSends { track: String, sends: Vec<Send> },
    /// オートメーションの 1 本を入れ替える（点が空なら消す）
    SetLane {
        track: String,
        param: String,
        points: Vec<Point>,
        #[serde(default = "yes")]
        on: bool,
    },
    AddClips { track: String, clips: Vec<Clip> },
    SetClips { clips: Vec<ClipChange> },
    RemoveClips { ids: Vec<String> },
    SplitClips { ids: Vec<String>, at: Tick },
    /// `from`〜`to` の間だけを切り取る（残りは、その場所のまま。間が全部なら、クリップを消す）
    CutClips { ids: Vec<String>, from: Tick, to: Tick },
    /// 同じトラックの音符のクリップを、1 つにつなぐ
    JoinClips { ids: Vec<String> },
    /// 音符を全部入れ替える
    SetNotes {
        clip: String,
        list: Vec<Note>,
        /// 自動作成の伴奏を、手で直したことにしない（移調・端を縮めるなど、音の並びを変えないとき）
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        keep_made: bool,
    },
    /// 音符を足す・変える・消す
    EditNotes {
        clip: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        add: Vec<Note>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        set: Vec<NoteChange>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        remove: Vec<u32>,
    },
    /// 値の動き（cc1・bend など）を入れ替える（点が空なら消す）
    SetControl { clip: String, control: String, points: Vec<Point> },
    /// 音単位の編集を付ける・外す
    SetVoice {
        clip: String,
        #[serde(default)]
        voice: Option<Voice>,
    },
    EditVoice { clip: String, set: Vec<VoiceChange> },
    /// ARA2 のプラグインでの編集と、調べた結果を入れ替える
    SetAra {
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        clips: Vec<AraChange>,
        #[serde(default, with = "crate::model::arcs", skip_serializing_if = "Vec::is_empty")]
        data: Vec<Arc<AraData>>,
    },
    /// テイクを消す（番号。鳴らしているものを消したら、隣のものを鳴らす。素材のファイルは消さない）
    RemoveTakes { clip: String, takes: Vec<usize> },
    /// 同じ所に重なっている音声のクリップを、いちばん上のトラックの 1 つのクリップに、テイクとしてまとめる
    GatherTakes { ids: Vec<String> },
}

fn yes() -> bool {
    true
}

/// コマンドの結果
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Outcome {
    /// 作ったものの ID（作った順）
    pub created: Vec<String>,
}

impl Op {
    /// 「元に戻す」に出す名前
    pub fn label(&self) -> &'static str {
        match self {
            Op::SetSong { .. } => tr!("曲の設定"),
            Op::SetScreen { .. } => tr!("画面の使い方"),
            Op::SetTags { .. } => tr!("曲の情報"),
            Op::SetTempo { .. } => tr!("テンポ"),
            Op::SetMeter { .. } => tr!("拍子"),
            Op::SetKeys { .. } => tr!("調"),
            Op::SetChords { .. } => tr!("コード"),
            Op::SetSections { .. } => tr!("場面"),
            Op::SetMarkers { .. } => tr!("マーカー"),
            Op::SetCue { .. } => tr!("自分だけの音"),
            Op::AddMedia { .. } | Op::SetMedia { .. } => tr!("素材"),
            Op::RemoveMedia { .. } => tr!("素材を外す"),
            Op::AddTrack { .. } => tr!("トラックを足す"),
            Op::SetTrack { .. } => tr!("トラックの設定"),
            Op::RemoveTracks { .. } => tr!("トラックを消す"),
            Op::SetMic { .. } => tr!("マイクを選ぶ"),
            Op::SetChannel { .. } => tr!("ミキサー"),
            Op::SetInserts { .. } => tr!("エフェクト"),
            Op::SetSends { .. } => tr!("センド"),
            Op::SetLane { .. } => tr!("オートメーション"),
            Op::AddClips { .. } => tr!("クリップを置く"),
            Op::SetClips { .. } => tr!("クリップの変更"),
            Op::RemoveClips { .. } => tr!("クリップを消す"),
            Op::SplitClips { .. } => tr!("クリップを分ける"),
            Op::CutClips { .. } => tr!("いらない所を切り取る"),
            Op::JoinClips { .. } => tr!("クリップをつなぐ"),
            Op::SetNotes { .. } | Op::EditNotes { .. } => tr!("音符"),
            Op::SetControl { .. } => tr!("値の動き"),
            Op::SetVoice { .. } | Op::EditVoice { .. } => tr!("音単位の編集"),
            Op::SetAra { .. } => tr!("プラグインでの編集"),
            Op::RemoveTakes { .. } => tr!("テイクを消す"),
            Op::GatherTakes { .. } => tr!("テイクにまとめる"),
        }
    }
}

fn gone(what: &str) -> String {
    tf!("{what} がありません")
}

impl Song {
    fn new_id(&mut self, head: &str) -> String {
        loop {
            self.next_id = self.next_id.max(1);
            let id = format!("{head}{}", self.next_id);
            self.next_id += 1;
            if self.track(&id).is_none() && self.media(&id).is_none() && self.find_clip(&id).is_none() {
                return id;
            }
        }
    }

    fn track_mut(&mut self, id: &str) -> Result<&mut Track> {
        self.tracks.iter_mut().find(|t| t.id == id).map(Arc::make_mut).ok_or_else(|| gone(&tf!("トラック {id}")))
    }

    fn clip_mut(&mut self, id: &str) -> Result<&mut Clip> {
        let (t, c) = self.find_clip(id).ok_or_else(|| gone(&tf!("クリップ {id}")))?;
        Ok(Arc::make_mut(&mut Arc::make_mut(&mut self.tracks[t]).clips[c]))
    }

    fn channel_mut(&mut self, track: &str) -> Result<&mut Channel> {
        if track == MASTER { Ok(Arc::make_mut(&mut self.master)) } else { Ok(&mut self.track_mut(track)?.channel) }
    }

    fn sort_clips(&mut self, track: usize) {
        if !self.tracks[track].clips.is_sorted_by_key(|c| c.at) {
            Arc::make_mut(&mut self.tracks[track]).clips.sort_by_key(|c| c.at);
        }
    }

    /// `track` の音が、`to` のバスを通って自分に戻ってこないか（`track` から `to` へ送ってよいか）
    fn can_route(&self, track: &str, to: &str) -> Result<()> {
        let bus = self.track(to).ok_or_else(|| gone(&tf!("バス {to}")))?;
        if bus.kind != TrackKind::Bus {
            return Err(tf!("「{}」は、バスではありません", bus.name));
        }
        let mut open = vec![to.to_string()];
        let mut seen = Vec::new();
        while let Some(id) = open.pop() {
            if id == track {
                return Err(tr!("音が輪になるので、つなげません (送り先のバスが、このトラックへ送っています)").into());
            }
            if seen.contains(&id) {
                continue;
            }
            if let Some(t) = self.track(&id) {
                open.extend(t.channel.output.iter().cloned());
                open.extend(t.channel.sends.iter().map(|s| s.to.clone()));
            }
            seen.push(id);
        }
        Ok(())
    }

    /// コマンドを 1 つ実行する。失敗したら、呼ぶ側が元の写しに戻す
    pub fn apply(&mut self, op: Op, out: &mut Outcome) -> Result<()> {
        match op {
            Op::SetSong { name, sample_rate, audio_processing, end, tail, tuning } => {
                if let Some(n) = name {
                    self.name = n;
                }
                if let Some(r) = sample_rate {
                    if !(8000..=768_000).contains(&r) {
                        return Err(tr!("サンプリングレートは 8000〜768000 Hz です").into());
                    }
                    self.settings.sample_rate = r;
                }
                if let Some(p) = audio_processing {
                    self.settings.audio_processing = p;
                }
                if let Some(e) = end {
                    self.settings.end = e.map(|t| t.max(1));
                }
                if let Some(t) = tail {
                    self.settings.tail = t.clamp(0.0, 600.0);
                }
                if let Some(t) = tuning {
                    self.settings.tuning = t.clamp(220.0, 880.0);
                }
            }
            Op::SetScreen { screen } => self.settings.screen = screen,
            Op::SetTags { tags, cover } => {
                for (k, v) in tags {
                    if !TAGS.iter().any(|t| t.0 == k) {
                        return Err(tf!("「{k}」という項目はありません ({})", TAGS.map(|t| t.0).join(", ")));
                    }
                    match v.map(|v| v.trim().to_string()).filter(|v| !v.is_empty()) {
                        Some(v) => self.tags.insert(k, v),
                        None => self.tags.remove(&k),
                    };
                }
                if self.tags.values().map(|v| v.encode_utf16().count()).sum::<usize>() > TAG_CHARS {
                    return Err(tf!("曲の情報が長すぎます (全部で {} 文字まで)", TAG_CHARS));
                }
                if let Some(c) = cover {
                    self.cover = c.filter(|c| !c.is_empty()).map(|path| Picture { path, ..Default::default() });
                }
            }
            Op::SetTempo { mut tempo } => {
                if tempo.iter().any(|t| !(crate::time::MIN_BPM..=crate::time::MAX_BPM).contains(&t.bpm)) {
                    return Err(tf!("テンポは {}〜{} です", crate::time::MIN_BPM, crate::time::MAX_BPM));
                }
                tempo.sort_by_key(|t| t.at);
                let old = self.map();
                self.tempo = tempo;
                self.keep_fixed(&old);
            }
            Op::SetMeter { mut meter } => {
                if meter.iter().any(|m| m.num == 0 || m.num > 64 || !m.den.is_power_of_two() || m.den > 64) {
                    return Err(tr!("拍子の分母は 1・2・4・8・16・32・64、分子は 1〜64 です").into());
                }
                meter.sort_by_key(|m| m.bar);
                self.meter = meter;
            }
            Op::SetKeys { mut keys } => {
                for k in &mut keys {
                    k.key = Tonality::new(k.key.tonic, k.key.scale);
                }
                keys.sort_by_key(|k| k.at);
                self.keys = keys;
            }
            Op::SetChords { chords, from, to } => {
                let (a, b) = (from.unwrap_or(Tick::MIN), to.unwrap_or(Tick::MAX));
                let (a, b) = (a.min(b), a.max(b));
                let mut v: Vec<ChordAt> = Vec::new();
                for c in self.chords.iter().copied() {
                    let end = c.at + c.len;
                    if end <= a || c.at >= b {
                        v.push(c);
                        continue;
                    }
                    // 範囲をまたぐものは、外の部分を残す
                    if c.at < a {
                        v.push(ChordAt { len: a - c.at, ..c });
                    }
                    if end > b {
                        v.push(ChordAt { at: b, len: end - b, ..c });
                    }
                }
                v.extend(chords.into_iter().filter(|c| c.len > 0));
                v.sort_by_key(|c| c.at);
                // 重なりは、後のものを優先
                for i in 1..v.len() {
                    let at = v[i].at;
                    let p = &mut v[i - 1];
                    p.len = p.len.min(at.saturating_sub(p.at));
                }
                v.retain(|c| c.len > 0);
                self.chords = v;
            }
            Op::SetSections { mut sections } => {
                sections.sort_by_key(|s| s.at);
                self.sections = sections;
            }
            Op::SetMarkers { mut markers } => {
                markers.sort_by_key(|m| m.at);
                self.markers = markers;
            }
            Op::SetCue { cue } => self.cue = cue,
            Op::AddMedia { mut media } => {
                // 同じファイルは 1 つだけ。1.1.0 までに足した動画には、映像の大きさが入っていないので、足し直したときに入れる
                if let Some(m) = self.media.iter_mut().find(|m| m.path == media.path) {
                    if m.video.is_none() && media.video.is_some() {
                        Arc::make_mut(m).video = media.video;
                    }
                    out.created.push(m.id.clone());
                    return Ok(());
                }
                media.id = self.new_id("m");
                out.created.push(media.id.clone());
                self.media.push(Arc::new(media));
            }
            Op::SetMedia { media } => {
                let m = self.media.iter_mut().find(|m| m.id == media.id).ok_or_else(|| gone(&tf!("素材 {}", media.id)))?;
                *m = Arc::new(media);
            }
            Op::RemoveMedia { ids } => {
                if let Some(id) = ids.iter().find(|i| self.uses_media(i)) {
                    return Err(tf!("素材 {id} は、トラックで使っています"));
                }
                self.media.retain(|m| !ids.contains(&m.id));
                self.ara.retain(|d| !ids.iter().any(|i| i == ara_media(&d.source)));
            }
            Op::AddTrack { mut track, index } => {
                track.id = self.new_id("t");
                for c in std::mem::take(&mut track.clips) {
                    let mut c = Arc::unwrap_or_clone(c);
                    c.id = self.new_id("c");
                    tidy(&mut c);
                    self.check_clip(&track, &c)?;
                    track.clips.push(Arc::new(c));
                }
                track.clips.sort_by_key(|c| c.at);
                if track.kind != TrackKind::Audio {
                    track.channel.inserts.iter_mut().for_each(|i| i.ara = false);
                }
                clean_channel(&mut track.channel);
                self.check_source(&mut track.source)?;
                let (id, output, sends) = (track.id.clone(), track.channel.output.take(), std::mem::take(&mut track.channel.sends));
                out.created.push(id.clone());
                out.created.extend(track.clips.iter().map(|c| c.id.clone()));
                let i = index.unwrap_or(self.tracks.len()).min(self.tracks.len());
                self.tracks.insert(i, Arc::new(track));
                if let Some(o) = output {
                    self.apply(Op::SetChannel { track: id.clone(), change: ChannelChange { output: Some(Some(o)), ..Default::default() } }, out)?;
                }
                if !sends.is_empty() {
                    self.apply(Op::SetSends { track: id, sends }, out)?;
                }
            }
            Op::SetTrack { id, name, color, source, fixed, index } => {
                let mut source = source;
                if let Some(s) = &mut source {
                    self.check_source(s)?;
                }
                let t = self.track_mut(&id)?;
                if let Some(n) = name {
                    t.name = n;
                }
                if let Some(c) = color {
                    t.color = c;
                }
                if let Some(s) = source {
                    if t.kind != TrackKind::Notes && !s.is_none() {
                        return Err(tr!("音源を付けられるのは、音符のトラックだけです").into());
                    }
                    // つまみの違う音色に替えたら、前の音色のつまみの動きは消す（番号が同じ、別のつまみを動かしてしまう）
                    if !s.same_knobs(&t.source) {
                        t.lanes.retain(|l| !l.param.starts_with("source:"));
                    }
                    t.source = s;
                }
                if let Some(f) = fixed {
                    t.fixed = f;
                }
                if let (Some(to), Some(from)) = (index, self.track_index(&id)) {
                    let t = self.tracks.remove(from);
                    self.tracks.insert(to.min(self.tracks.len()), t);
                }
            }
            Op::RemoveTracks { ids } => {
                if let Some(id) = ids.iter().find(|i| self.track(i).is_none()) {
                    return Err(gone(&tf!("トラック {id}")));
                }
                self.tracks.retain(|t| !ids.contains(&t.id));
                // 消したバスへの出力・センドを外す
                for t in &mut self.tracks {
                    let c = &t.channel;
                    if c.output.as_ref().is_some_and(|o| ids.contains(o)) || c.sends.iter().any(|s| ids.contains(&s.to)) {
                        let t = Arc::make_mut(t);
                        t.channel.output.take_if(|o| ids.contains(o));
                        let left = t.channel.sends.iter().filter(|s| !ids.contains(&s.to)).cloned().collect();
                        resend(t, left);
                    }
                }
            }
            Op::SetMic { track, mic } => {
                let t = self.track_mut(&track)?;
                if t.kind != TrackKind::Audio {
                    return Err(tr!("マイクを選べるのは、音声のトラックだけです").into());
                }
                t.mic = mic;
            }
            Op::SetChannel { track, change: c } => {
                if let Some(Some(to)) = &c.output {
                    if track == MASTER {
                        return Err(tr!("マスターの出力先は、曲の中では変えられません").into());
                    }
                    self.can_route(&track, to)?;
                }
                let ch = self.channel_mut(&track)?;
                if let Some(v) = c.gain_db {
                    ch.gain_db = v.clamp(MIN_DB, 24.0);
                }
                if let Some(v) = c.pan {
                    ch.pan = v.clamp(-100.0, 100.0);
                }
                if let Some(v) = c.width {
                    ch.width = v.clamp(0.0, 2.0);
                }
                if let Some(v) = c.mute {
                    ch.mute = v;
                }
                if let Some(v) = c.solo {
                    ch.solo = v;
                }
                if let Some(v) = c.invert {
                    ch.invert = v;
                }
                if let Some(v) = c.output {
                    ch.output = v;
                }
                if let Some(v) = c.cue {
                    if v && track == MASTER {
                        return Err(tr!("マスターは、自分だけの音にできません").into());
                    }
                    ch.cue = v;
                }
            }
            Op::SetInserts { track, mut inserts } => {
                if self.track(&track).is_none_or(|t| t.kind != TrackKind::Audio) {
                    inserts.iter_mut().for_each(|i| i.ara = false);
                }
                let ch = self.channel_mut(&track)?;
                ch.inserts = inserts;
                clean_channel(ch);
                let ids: Vec<u32> = ch.inserts.iter().map(|i| i.id).collect();
                // なくなったエフェクトのオートメーションを消す
                let lanes = if track == MASTER { &mut self.master_lanes } else { &mut self.track_mut(&track)?.lanes };
                lanes.retain(|l| l.param.strip_prefix("fx:").and_then(|r| r.split(':').next()?.parse::<u32>().ok()).is_none_or(|i| ids.contains(&i)));
            }
            Op::SetSends { track, sends } => {
                if track == MASTER {
                    return Err(tr!("マスターには、センドを付けられません").into());
                }
                for s in &sends {
                    self.can_route(&track, &s.to)?;
                }
                resend(self.track_mut(&track)?, sends);
            }
            Op::SetLane { track, param, mut points, on } => {
                points.sort_by_key(|p| p.at);
                let lanes = if track == MASTER { &mut self.master_lanes } else { &mut self.track_mut(&track)?.lanes };
                let i = lanes.iter().position(|l| l.param == param);
                match (i, points.is_empty()) {
                    (Some(i), true) => drop(lanes.remove(i)),
                    (Some(i), false) => lanes[i] = Lane { param, on, points },
                    (None, true) => {}
                    (None, false) => lanes.push(Lane { param, on, points }),
                }
            }
            Op::AddClips { track, clips } => {
                let ti = self.track_index(&track).ok_or_else(|| gone(&tf!("トラック {track}")))?;
                for mut c in clips {
                    c.id = self.new_id("c");
                    tidy(&mut c);
                    self.check_clip(&self.tracks[ti].clone(), &c)?;
                    out.created.push(c.id.clone());
                    Arc::make_mut(&mut self.tracks[ti]).clips.push(Arc::new(c));
                }
                self.sort_clips(ti);
            }
            Op::SetClips { clips } => {
                for c in clips {
                    self.set_clip(c)?;
                }
                for t in 0..self.tracks.len() {
                    self.sort_clips(t);
                }
            }
            Op::RemoveClips { ids } => {
                if let Some(id) = ids.iter().find(|i| self.find_clip(i).is_none()) {
                    return Err(gone(&tf!("クリップ {id}")));
                }
                for t in &mut self.tracks {
                    if t.clips.iter().any(|c| ids.contains(&c.id)) {
                        Arc::make_mut(t).clips.retain(|c| !ids.contains(&c.id));
                    }
                }
            }
            Op::SplitClips { ids, at } => {
                let map = self.map();
                for id in ids {
                    let (t, i) = self.find_clip(&id).ok_or_else(|| gone(&tf!("クリップ {id}")))?;
                    let c = self.tracks[t].clips[i].clone();
                    let Some((a, mut b)) = split(&c, at, &map) else { continue };
                    b.id = self.new_id("c");
                    out.created.push(b.id.clone());
                    let v = &mut Arc::make_mut(&mut self.tracks[t]).clips;
                    v[i] = Arc::new(a);
                    v.push(Arc::new(b));
                    self.sort_clips(t);
                }
            }
            Op::CutClips { ids, from, to } => {
                let map = self.map();
                for id in ids {
                    let (t, i) = self.find_clip(&id).ok_or_else(|| gone(&tf!("クリップ {id}")))?;
                    let c = self.tracks[t].clips[i].clone();
                    if to <= from || to <= c.at || from >= c.end(&map) {
                        continue;
                    }
                    Arc::make_mut(&mut self.tracks[t]).clips.remove(i);
                    // 残りのうち、前のものが、もとの ID のまま
                    for (k, mut x) in cut(&c, from, to, &map).into_iter().enumerate() {
                        if k > 0 {
                            x.id = self.new_id("c");
                            out.created.push(x.id.clone());
                        }
                        Arc::make_mut(&mut self.tracks[t]).clips.push(Arc::new(x));
                    }
                    self.sort_clips(t);
                }
            }
            Op::JoinClips { ids } => self.join(ids, out)?,
            Op::SetNotes { clip, list, keep_made } => {
                let c = self.clip_mut(&clip)?;
                if !keep_made {
                    by_hand(c);
                }
                notes_of(c)?.set(list);
            }
            Op::EditNotes { clip, mut add, set, remove } => {
                let c = self.clip_mut(&clip)?;
                by_hand(c);
                let n = notes_of(c)?;
                // 消した音符の番号は、新しい音符に使わない（前の番号で指したものが、別の音符にならないように）
                n.top = n.last_id();
                let mut next = n.top + 1;
                let mut list = Arc::unwrap_or_clone(std::mem::take(&mut n.list));
                for x in add.iter_mut().filter(|x| x.id == 0) {
                    x.id = next;
                    next += 1;
                }
                if !remove.is_empty() {
                    let r: std::collections::HashSet<u32> = remove.into_iter().collect();
                    list.retain(|x| !r.contains(&x.id));
                }
                if !set.is_empty() {
                    let at: std::collections::HashMap<u32, usize> = list.iter().enumerate().map(|(i, x)| (x.id, i)).collect();
                    for s in set {
                        let i = *at.get(&s.id).ok_or_else(|| gone(&tf!("音符 {}", s.id)))?;
                        change_note(&mut list[i], s);
                    }
                }
                list.extend(add);
                n.set(list);
            }
            Op::SetControl { clip, control, mut points } => {
                let c = self.clip_mut(&clip)?;
                by_hand(c);
                let n = notes_of(c)?;
                points.sort_by_key(|p| p.at);
                if points.is_empty() {
                    n.controls.remove(&control);
                } else {
                    n.controls.insert(control, Arc::new(points));
                }
            }
            Op::SetVoice { clip, voice } => {
                let a = audio_of(self.clip_mut(&clip)?)?;
                a.voice = voice.map(|mut v| {
                    number_voice(&mut v);
                    Arc::new(v)
                });
            }
            Op::SetAra { clips, data } => {
                for c in clips {
                    audio_of(self.clip_mut(&c.clip)?)?.ara = c.edit;
                }
                for d in data {
                    match self.ara.iter_mut().find(|o| (&o.archive, &o.source) == (&d.archive, &d.source)) {
                        Some(o) => *o = d,
                        None => self.ara.push(d),
                    }
                }
            }
            Op::RemoveTakes { clip, takes } => {
                let a = audio_of(self.clip_mut(&clip)?)?;
                if let Some(i) = takes.iter().find(|i| **i >= a.takes.len()) {
                    return Err(tf!("テイク {} はありません", i));
                }
                a.drop_takes(&takes);
            }
            Op::GatherTakes { ids } => {
                for op in crate::takes::gather(self, &ids)? {
                    self.apply(op, out)?;
                }
            }
            Op::EditVoice { clip, set } => {
                let a = audio_of(self.clip_mut(&clip)?)?;
                let v = Arc::make_mut(a.voice.as_mut().ok_or(tr!("このクリップの音は、まだ調べていません"))?);
                for s in set {
                    let n = v.notes.iter_mut().find(|n| n.id == s.id).ok_or_else(|| gone(&tf!("音 {}", s.id)))?;
                    let put = |to: &mut f64, v: Option<f64>, lo: f64, hi: f64| {
                        if let Some(v) = v {
                            *to = v.clamp(lo, hi);
                        }
                    };
                    put(&mut n.pitch, s.pitch, 0.0, 127.0);
                    put(&mut n.shift, s.shift, -60.0, 60.0);
                    put(&mut n.scale, s.scale, 0.1, 10.0);
                    put(&mut n.drift, s.drift, 0.0, 2.0);
                    put(&mut n.vibrato, s.vibrato, 0.0, 4.0);
                    put(&mut n.formant, s.formant, -12.0, 12.0);
                    put(&mut n.gain_db, s.gain_db, -60.0, 24.0);
                    if let Some(m) = s.mute {
                        n.mute = m;
                    }
                }
            }
        }
        Ok(())
    }

    /// 時刻に固定したトラックのクリップを、テンポを変える前と同じ秒の所に
    fn keep_fixed(&mut self, old: &TimeMap) {
        let new = self.map();
        for t in self.tracks.iter_mut().filter(|t| t.fixed && !t.clips.is_empty()) {
            for c in &mut Arc::make_mut(t).clips {
                let at = new.tick(old.secs(c.at as f64)).round() as Tick;
                if at != c.at {
                    Arc::make_mut(c).at = at;
                }
            }
        }
    }

    /// スライスに番号を付けて、素材があるかを確かめる
    fn check_source(&self, s: &mut Source) -> Result<()> {
        let Source::Slicer { slicer } = s else { return Ok(()) };
        if let Some(x) = slicer.slices.iter().find(|x| self.media(&x.media).is_none()) {
            return Err(gone(&tf!("素材 {}", x.media)));
        }
        if slicer.slices.len() > crate::slicer::MOST {
            return Err(tf!("スライスは {} 個までです", crate::slicer::MOST));
        }
        if slicer.unnumbered() {
            Arc::make_mut(slicer).number();
        }
        Ok(())
    }

    fn check_clip(&self, t: &Track, c: &Clip) -> Result<()> {
        match (&c.body, t.kind) {
            (Body::Notes(_), TrackKind::Notes) => Ok(()),
            (Body::Audio(a), TrackKind::Audio) => {
                if let Some(m) = std::iter::once(&a.media).chain(a.takes.iter().map(|t| &t.media)).find(|m| self.media(m).is_none()) {
                    return Err(gone(&tf!("素材 {}", m)));
                }
                if a.take > 0 && a.take >= a.takes.len() || a.takes.iter().any(|t| !(t.speed > 0.0 && t.base.is_finite())) {
                    return Err(tr!("テイクの値が正しくありません").into());
                }
                if !(a.secs > 0.0 && a.secs.is_finite() && a.from.is_finite() && a.speed > 0.0) {
                    return Err(tr!("音声のクリップの長さと速さは、0 より大きい数です").into());
                }
                Ok(())
            }
            (Body::Notes(_), _) => Err(tf!("「{}」には、音符のクリップを置けません", t.name)),
            (Body::Audio(_), _) => Err(tf!("「{}」には、音声のクリップを置けません", t.name)),
        }
    }

    fn set_clip(&mut self, s: ClipChange) -> Result<()> {
        if let Some(m) = &s.media
            && self.media(m).is_none()
        {
            return Err(gone(&tf!("素材 {m}")));
        }
        let c = self.clip_mut(&s.id)?;
        if let Some(v) = s.at {
            c.at = v;
        }
        if let Some(v) = s.name {
            c.name = v;
        }
        if let Some(v) = s.color {
            c.color = v;
        }
        if let Some(v) = s.mute {
            c.mute = v;
        }
        match &mut c.body {
            Body::Notes(n) => {
                if s.media.is_some() || s.from.is_some() || s.secs.is_some() || s.speed.is_some() || s.pitch.is_some() || s.take.is_some() || s.gain_db.is_some() || s.fade_in.is_some() || s.fade_out.is_some() || s.bpm.is_some() || s.stretch.is_some() || s.reverse.is_some() {
                    return Err(tr!("これは音符のクリップです (音声のクリップの値は変えられません)").into());
                }
                if let Some(v) = s.len {
                    n.len = v.max(1);
                }
                if let Some(v) = s.cycle {
                    n.cycle = v.filter(|c| *c > 0);
                }
            }
            Body::Audio(a) => {
                if s.len.is_some() || s.cycle.is_some() {
                    return Err(tr!("これは音声のクリップです (長さは secs で変えます)").into());
                }
                if let Some(i) = s.take {
                    if i != a.take && !a.switch(i) {
                        return Err(tf!("テイク {} はありません", i));
                    }
                }
                if let Some(v) = s.media {
                    a.media = v;
                }
                let pitch = a.pitch;
                let put = |to: &mut f64, v: Option<f64>, lo: f64, hi: f64| {
                    if let Some(v) = v.filter(|v| v.is_finite()) {
                        *to = v.clamp(lo, hi);
                    }
                };
                put(&mut a.from, s.from, -1e6, 1e9);
                put(&mut a.secs, s.secs, 1e-4, 1e9);
                put(&mut a.gain_db, s.gain_db, MIN_DB, 48.0);
                put(&mut a.fade_in, s.fade_in, 0.0, 1e6);
                put(&mut a.fade_out, s.fade_out, 0.0, 1e6);
                put(&mut a.speed, s.speed, 0.05, 20.0);
                put(&mut a.pitch, s.pitch, -48.0, 48.0);
                // 高さは、ほかのテイクも同じだけ動かす（キーを変えたあとで切り替えても、合うように）
                if a.pitch != pitch {
                    let (by, now) = (a.pitch - pitch, a.take);
                    a.takes.iter_mut().enumerate().filter(|(i, _)| *i != now).for_each(|(_, t)| t.pitch = (t.pitch + by).clamp(-48.0, 48.0));
                }
                if let Some(v) = s.bpm {
                    a.bpm = v.filter(|b| *b > 0.0);
                }
                if let Some(v) = s.stretch {
                    a.stretch = v;
                }
                if let Some(v) = s.reverse {
                    a.reverse = v;
                }
            }
        }
        if let Some(to) = s.track {
            let ti = self.track_index(&to).ok_or_else(|| gone(&tf!("トラック {to}")))?;
            let (from, i) = self.find_clip(&s.id).ok_or_else(|| gone(&tf!("クリップ {}", s.id)))?;
            if from != ti {
                self.check_clip(&self.tracks[ti].clone(), &self.tracks[from].clips[i].clone())?;
                let c = Arc::make_mut(&mut self.tracks[from]).clips.remove(i);
                Arc::make_mut(&mut self.tracks[ti]).clips.push(c);
            }
        }
        Ok(())
    }

    fn join(&mut self, ids: Vec<String>, out: &mut Outcome) -> Result<()> {
        let mut at: Vec<(usize, usize)> = ids.iter().map(|id| self.find_clip(id).ok_or_else(|| gone(&tf!("クリップ {id}")))).collect::<Result<_>>()?;
        at.sort_by_key(|(t, i)| (*t, self.tracks[*t].clips[*i].at));
        at.dedup();
        if at.len() < 2 || at.iter().any(|x| x.0 != at[0].0) {
            return Err(tr!("つなぐには、同じトラックのクリップを 2 つ以上選んでください").into());
        }
        let t = at[0].0;
        let clips: Vec<Arc<Clip>> = at.iter().map(|(t, i)| self.tracks[*t].clips[*i].clone()).collect();
        let mut first = clips[0].as_ref().clone();
        let start = first.at;
        let mut list = Vec::new();
        let mut len = 0;
        let mut controls: std::collections::BTreeMap<String, Vec<Point>> = Default::default();
        // 鳴らさないクリップの音符は、鳴らさないまま残す（全部が鳴らさないものなら、つないだものも鳴らさない）
        let silent = clips.iter().all(|c| c.mute);
        // 音符の番号は、もとが 1 つのクリップだったもの（番号が 1 つも重ならない）なら、そのまま。そうでなければ、うしろのクリップのものは付け直す
        // （スライサーの映像の手直しは、番号で見分けるので、別の音符の番号になると、手直しがそちらに付いてしまう）
        let mut used = std::collections::HashSet::new();
        let mut top = 0;
        for c in &clips {
            let n = c.as_notes().ok_or(tr!("つなげるのは、音符のクリップだけです"))?;
            let off = c.at - start;
            let mute = c.mute && !silent;
            let same = n.list.iter().any(|x| used.contains(&x.id));
            used.extend(n.list.iter().map(|x| x.id));
            top = n.last_id().max(top);
            // くり返しは、広げて音符にする
            list.extend(n.unrolled().map(|(a, l, x)| Note { id: if same { 0 } else { x.id }, at: off + a, len: l, mute: x.mute || mute, ..x.clone() }));
            len = len.max(off + n.len);
            for (k, p) in n.controls.iter().filter(|_| !mute) {
                controls.entry(k.clone()).or_default().extend(n.moves(p).into_iter().map(|p| Point { at: p.at + off, ..p }));
            }
        }
        // 同じパートの自動作成の伴奏どうしなら、つないだあとも作り直せる
        let part = |c: &Clip| c.made.as_ref().map(|m| m.part.clone());
        let made = clips[0].made.clone().filter(|m| clips.iter().all(|c| part(c).as_ref() == Some(&m.part)));
        let edited = clips.iter().any(|c| c.made.as_ref().is_some_and(|m| m.edited));
        (first.mute, first.made) = (silent, made.map(|m| Made { edited, ..m }));
        let n = notes_of(&mut first)?;
        (n.len, n.cycle, n.top) = (len, None, top);
        n.controls = controls.into_iter().map(|(k, mut v)| { v.sort_by_key(|p| p.at); (k, Arc::new(v)) }).collect();
        n.set(list);
        out.created.push(first.id.clone());
        let v = &mut Arc::make_mut(&mut self.tracks[t]).clips;
        v.retain(|c| !clips.iter().any(|x| x.id == c.id));
        v.push(Arc::new(first));
        self.sort_clips(t);
        Ok(())
    }
}

/// 音が出ない音量（dB）
pub const MIN_DB: f64 = -144.0;
/// マスターを指すときの、トラックの ID
pub const MASTER: &str = "master";

pub(crate) fn clean_channel(c: &mut Channel) {
    let mut next = c.inserts.iter().map(|i| i.id).filter(|i| *i < crate::limits::TOP_ID).max().unwrap_or(0) + 1;
    let mut seen = Vec::new();
    for i in &mut c.inserts {
        if i.id == 0 || i.id >= crate::limits::TOP_ID || seen.contains(&i.id) {
            i.id = next;
            next += 1;
        }
        seen.push(i.id);
    }
    // クリップをまるごと読むプラグインは、1 つだけで、いつも先頭
    if let Some(i) = c.inserts.iter().position(|i| i.ara) {
        let first = c.inserts.remove(i);
        c.inserts.iter_mut().for_each(|i| i.ara = false);
        c.inserts.insert(0, first);
    }
}

/// 置く前に整える（音符は時刻の順に並べて、番号を付ける）
fn tidy(c: &mut Clip) {
    if let Body::Notes(n) = &mut c.body {
        n.len = n.len.max(1);
        let list = std::mem::take(&mut n.list);
        n.set(Arc::unwrap_or_clone(list));
    }
}

/// 自動作成の伴奏を、手で直した（作り直すときに、残す）
fn by_hand(c: &mut Clip) {
    if let Some(m) = &mut c.made {
        m.edited = true;
    }
}

pub(crate) fn number_voice(v: &mut Voice) {
    let mut next = v.notes.iter().map(|n| n.id).filter(|i| *i < crate::limits::TOP_ID).max().unwrap_or(0) + 1;
    let mut seen = std::collections::HashSet::new();
    for n in &mut v.notes {
        if n.id == 0 || n.id >= crate::limits::TOP_ID || !seen.insert(n.id) {
            n.id = next;
            seen.insert(next);
            next += 1;
        }
    }
    v.notes.sort_by(|a, b| a.from.total_cmp(&b.from));
}

fn notes_of(c: &mut Clip) -> Result<&mut NotesClip> {
    if let Body::Notes(n) = &mut c.body { Ok(n) } else { Err(tf!("クリップ {} は、音符のクリップではありません", c.id)) }
}

fn audio_of(c: &mut Clip) -> Result<&mut AudioClip> {
    if let Body::Audio(a) = &mut c.body { Ok(a) } else { Err(tf!("クリップ {} は、音声のクリップではありません", c.id)) }
}

fn change_note(n: &mut Note, s: NoteChange) {
    if let Some(v) = s.at {
        n.at = v;
    }
    if let Some(v) = s.len {
        n.len = v;
    }
    if let Some(v) = s.key {
        n.key = v;
    }
    if let Some(v) = s.vel {
        n.vel = v;
    }
    if let Some(v) = s.lyric {
        n.lyric = v.filter(|x| !x.is_empty()).map(Arc::from);
    }
    if let Some(v) = s.mute {
        n.mute = v;
    }
    if let Some(v) = s.cents {
        n.cents = v.clamp(-100.0, 100.0);
    }
}

/// クリップを拍 `at` で 2 つに分ける（中になければ None）。音符は、またぐものを前の側で切る
pub fn split(c: &Clip, at: Tick, map: &TimeMap) -> Option<(Clip, Clip)> {
    if at <= c.at || at >= c.end(map) {
        return None;
    }
    let (mut a, mut b) = (c.clone(), c.clone());
    b.at = at;
    let cut = at - c.at;
    match (&mut a.body, &mut b.body, &c.body) {
        (Body::Notes(x), Body::Notes(y), Body::Notes(n)) => {
            x.len = cut;
            y.len = n.len - cut;
            // くり返しの切れ目で分けるなら、くり返しのまま。途中なら、くり返しを全部書いた形にして分ける
            if !n.cycle.is_some_and(|k| k > 0 && k < n.len && cut % k == 0) {
                let n = n.flat();
                (x.cycle, y.cycle) = (None, None);
                x.set(n.list.iter().filter(|n| n.at < cut).map(|n| Note { len: n.len.min(cut - n.at), ..n.clone() }).collect());
                y.set(n.list.iter().filter(|n| n.at >= cut).map(|n| Note { at: n.at - cut, ..n.clone() }).collect());
                for (k, p) in &n.controls {
                    let (a, b) = cut_points(p, cut);
                    for (to, p) in [(&mut x.controls, a), (&mut y.controls, b)] {
                        if p.is_empty() { drop(to.remove(k)) } else { drop(to.insert(k.clone(), Arc::new(p))) }
                    }
                }
            }
        }
        (Body::Audio(x), Body::Audio(y), Body::Audio(n)) => {
            let used = match n.bpm {
                Some(b) => cut as f64 / crate::TICKS as f64 * 60.0 / b,
                None => (map.secs(at as f64) - map.secs(c.at as f64)) * n.speed,
            }
            .clamp(0.0, n.secs);
            (x.secs, y.secs) = (used, n.secs - used);
            // 逆向きに鳴らすときは、後ろの部分が先に鳴る
            if n.reverse {
                x.from = n.from + n.secs - used;
            } else {
                y.from = n.from + used;
            }
            (x.fade_out, y.fade_in) = (0.0, 0.0);
            (x.pad[1], y.pad[0]) = (0.0, 0.0);
            if y.secs <= 1e-6 || x.secs <= 1e-6 {
                return None;
            }
        }
        _ => return None,
    }
    Some((a, b))
}

/// 切り取った切り口の、音声のフェード（秒）。鳴っている途中で切っても、プツッと鳴らないように
const SOFT: f64 = 0.005;

/// クリップの `from`〜`to` を切り取った残り（前と後ろ。残らないものは入らない）
pub fn cut(c: &Clip, from: Tick, to: Tick, map: &TimeMap) -> Vec<Clip> {
    let soft = |mut c: Clip, end: bool| {
        let long = map.secs(c.end(map) as f64) - map.secs(c.at as f64);
        match &mut c.body {
            Body::Audio(a) => {
                let f = if end { &mut a.fade_out } else { &mut a.fade_in };
                *f = f.max(SOFT.min(long / 4.0));
            }
            Body::Notes(n) if end => let_go(n),
            _ => {}
        }
        c
    };
    let before = split(c, from, map).map(|x| soft(x.0, true));
    before.into_iter().chain(split(c, to, map).map(|x| soft(x.1, false))).collect()
}

/// 切り取った前の残りの終わりで、踏んだままのペダルを離し、曲げたままのベンドを戻す（切り取った所を越えて、鳴り続けないように）
fn let_go(n: &mut NotesClip) {
    let once = n.cycle.filter(|k| *k > 0 && *k < n.len).unwrap_or(n.len);
    let left = |p: &Arc<Vec<Point>>| value_at(p, once as f64 - 0.5).unwrap_or(0.0);
    let held: Vec<&str> = [("cc64", 64.0), ("bend", 1e-3)].iter().filter(|(k, least)| n.controls.get(*k).is_some_and(|p| left(p).abs() >= *least)).map(|x| x.0).collect();
    if held.is_empty() || n.len < 2 {
        return;
    }
    *n = n.flat();
    for k in held {
        let Some(p) = n.controls.get(k) else { continue };
        // 値を送るのは、クリップの終わりの手前まで
        let mut v = cut_points(p, n.len - 1).0;
        v.push(Point { at: n.len - 1, value: 0.0, shape: Shape::Hold });
        n.controls.insert(k.to_string(), Arc::new(v));
    }
}

/// センドを入れ替える。オートメーションは番号で指しているので、減ったときは、送り先が同じものの番号に付け替える（なくなったものの動きは消す）
fn resend(t: &mut Track, new: Vec<Send>) {
    let old = std::mem::replace(&mut t.channel.sends, new);
    let new = &t.channel.sends;
    if new.len() >= old.len() {
        return;
    }
    let mut free: Vec<usize> = (0..new.len()).collect();
    let moved: Vec<Option<usize>> = old.iter().map(|o| free.iter().position(|k| new[*k].to == o.to).map(|i| free.remove(i))).collect();
    t.lanes.retain_mut(|l| {
        let Some(i) = l.param.strip_prefix("send:").and_then(|i| i.parse::<usize>().ok()) else { return true };
        let Some(k) = moved.get(i).copied().flatten() else { return false };
        l.param = format!("send:{k}");
        true
    });
}

// ---------------------------------------------------------------------------
// 取り消し
// ---------------------------------------------------------------------------

/// 取り消しの段の数の上限
const DEPTH: usize = 500;

#[derive(Clone)]
struct Step {
    song: Arc<Song>,
    label: String,
    /// 通し番号
    id: u64,
}

impl Step {
    fn new(song: Arc<Song>, label: String) -> Step {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        Step { song, label, id: NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed) }
    }
}

/// 編集中の曲と、取り消し・やり直し
pub struct Editor {
    song: Arc<Song>,
    undo: Vec<Step>,
    redo: Vec<Step>,
    /// まとめている操作（ドラッグなど）の名前。同じ名前の間は、始める前の曲からやり直す
    live: Option<String>,
    revision: u64,
}

impl Editor {
    pub fn new(mut song: Song) -> Editor {
        crate::limits::settle(&mut song, None);
        Editor { song: Arc::new(song), undo: Vec::new(), redo: Vec::new(), live: None, revision: 1 }
    }

    pub fn song(&self) -> &Arc<Song> {
        &self.song
    }

    /// 変わるたびに増える番号
    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn apply(&mut self, op: Op) -> Result<Outcome> {
        self.apply_all(vec![op])
    }

    /// 続けて実行し、1 回の取り消しにまとめる。1 つでも失敗したら、何も変えない
    pub fn apply_all(&mut self, ops: Vec<Op>) -> Result<Outcome> {
        self.live = None;
        // 素材を足すのは下ごしらえなので、次の操作の名前にする
        let label = ops.iter().find(|o| !matches!(o, Op::AddMedia { .. })).or(ops.first()).map(Op::label).unwrap_or_default().to_string();
        self.run(self.song.clone(), ops, label, true)
    }

    /// ドラッグなどの、続いている操作。同じ `key` で呼ぶ間は、始める前の曲に `ops` を実行した結果にする（1 回の取り消しで戻る）
    pub fn apply_live(&mut self, key: &str, ops: Vec<Op>) -> Result<Outcome> {
        let label = ops.first().map(Op::label).unwrap_or_default().to_string();
        let going = self.live.as_deref() == Some(key) && !self.undo.is_empty();
        let base = if going { self.undo.last().map(|s| s.song.clone()).unwrap_or_else(|| self.song.clone()) } else { self.song.clone() };
        let r = self.run(base, ops, label, !going);
        if r.is_ok() {
            self.live = Some(key.to_string());
        }
        r
    }

    /// 続いている操作の名前
    pub fn live(&self) -> Option<&str> {
        self.live.as_deref()
    }

    /// 取り消しの段を増やさずに変える（やり直しも、そのまま残る）
    pub fn amend(&mut self, ops: Vec<Op>) -> Result<Outcome> {
        self.live = None;
        self.run(self.song.clone(), ops, String::new(), false)
    }

    /// 続いている操作の終わり
    pub fn end_live(&mut self) {
        if self.live.take().is_some() && self.undo.last().is_some_and(|s| *s.song == *self.song) {
            self.undo.pop();
        }
    }

    fn run(&mut self, base: Arc<Song>, ops: Vec<Op>, label: String, push: bool) -> Result<Outcome> {
        let mut s = base.as_ref().clone();
        let mut out = Outcome::default();
        for op in ops {
            s.apply(op, &mut out)?;
        }
        if crate::limits::settle(&mut s, Some(&base)) {
            return Err(tf!("位置・長さ・くり返しなどの値が、範囲の外です (曲の長さは {} 小節まで)", crate::limits::LAST_BAR));
        }
        if push {
            self.undo.push(Step::new(base, label));
            if self.undo.len() > DEPTH {
                self.undo.remove(0);
            }
            self.redo.clear();
        }
        self.song = Arc::new(s);
        self.revision += 1;
        Ok(out)
    }

    /// 画面の状態（開いている所など）だけを変える。取り消しには入れない
    pub fn set_view(&mut self, key: &str, v: serde_json::Value) {
        if self.song.view.get(key) != Some(&v) {
            Arc::make_mut(&mut self.song).view.insert(key.into(), v);
        }
    }

    /// 元に戻す。戻した操作の名前
    pub fn undo(&mut self) -> Option<String> {
        self.live = None;
        let s = self.undo.pop()?;
        self.redo.push(Step::new(std::mem::replace(&mut self.song, s.song), s.label.clone()));
        self.revision += 1;
        Some(s.label)
    }

    pub fn redo(&mut self) -> Option<String> {
        self.live = None;
        let s = self.redo.pop()?;
        self.undo.push(Step::new(std::mem::replace(&mut self.song, s.song), s.label.clone()));
        self.revision += 1;
        Some(s.label)
    }

    /// 取り消せる段の数
    pub fn depth(&self) -> usize {
        self.undo.len()
    }

    /// いちばん新しい、取り消しの段の番号（ほかの操作や取り消しで段が変われば、変わる。段がなければ 0）
    pub fn step(&self) -> u64 {
        self.undo.last().map_or(0, |s| s.id)
    }

    pub fn can_undo(&self) -> Option<&str> {
        self.undo.last().map(|s| s.label.as_str())
    }

    pub fn can_redo(&self) -> Option<&str> {
        self.redo.last().map(|s| s.label.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::TICKS;
    use serde_json::json;

    fn op(v: serde_json::Value) -> Op {
        serde_json::from_value(v).unwrap()
    }

    fn start() -> (Editor, String, String, String) {
        let mut e = Editor::new(Song::default());
        let r = e.apply_all(vec![
            op(json!({ "op": "add_track", "track": { "id": "", "name": "メロディー", "kind": "notes" } })),
            op(json!({ "op": "add_track", "track": { "id": "", "name": "歌", "kind": "audio" } })),
            op(json!({ "op": "add_track", "track": { "id": "", "name": "響き", "kind": "bus" } })),
        ]);
        let v = r.unwrap().created;
        (e, v[0].clone(), v[1].clone(), v[2].clone())
    }

    #[test]
    fn tags_and_the_cover_are_set_and_cleared() {
        let mut e = Editor::new(Song::default());
        e.apply(op(json!({ "op": "set_tags", "tags": { "artist": " 名前 ", "album": "盤", "genre": "" }, "cover": "C:/a.jpg" }))).unwrap();
        assert_eq!(e.song().tags.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect::<Vec<_>>(), [("album", "盤"), ("artist", "名前")]);
        e.apply(op(json!({ "op": "set_tags", "tags": { "album": null } }))).unwrap();
        assert_eq!((e.song().tags.len(), e.song().cover.as_ref().map(|c| c.path.as_str())), (1, Some("C:/a.jpg")));
        e.apply(op(json!({ "op": "set_tags", "cover": null }))).unwrap();
        assert!(e.song().cover.is_none() && e.song().tags["artist"] == "名前");
        assert!(e.apply(op(json!({ "op": "set_tags", "tags": { "mood": "x" } }))).unwrap_err().contains("mood"));
        assert!(e.undo().is_some() && e.song().cover.is_some());
    }

    #[test]
    fn notes_are_added_changed_and_undone() {
        let (mut e, t, ..) = start();
        let c = e.apply(op(json!({ "op": "add_clips", "track": t, "clips": [{ "id": "", "at": 0, "notes": { "len": 15360, "list": [[0, 0, 3840, 60, 100], [0, 3840, 3840, 64, 90]] } }] }))).unwrap().created[0].clone();
        let n = |e: &Editor| e.song().clip(&c).unwrap().as_notes().unwrap().list.iter().map(|n| (n.id, n.at, n.key)).collect::<Vec<_>>();
        assert_eq!(n(&e), [(1, 0, 60), (2, 3840, 64)]);
        e.apply(op(json!({ "op": "edit_notes", "clip": c, "add": [[0, 7680, 100, 67, 80]], "set": [{ "id": 1, "key": 62, "lyric": "ら" }], "remove": [2] }))).unwrap();
        assert_eq!(n(&e), [(1, 0, 62), (3, 7680, 67)]);
        assert!(e.apply(op(json!({ "op": "edit_notes", "clip": c, "set": [{ "id": 99 }] }))).is_err());
        assert_eq!((e.undo().is_some(), n(&e)), (true, vec![(1, 0, 60), (2, 3840, 64)]));
        e.redo();
        assert_eq!(n(&e)[0].2, 62);
        // ドラッグ: 何度呼んでも、始める前から動かした結果。1 回で戻る
        for d in 1..=5 {
            e.apply_live("move", vec![Op::EditNotes { clip: c.clone(), add: vec![], set: vec![NoteChange { id: 1, at: Some(d * 10), ..Default::default() }], remove: vec![] }]).unwrap();
        }
        e.end_live();
        assert_eq!(n(&e)[0].1, 50);
        e.undo();
        assert_eq!(n(&e)[0].1, 0);
        // 変わらなかったドラッグは、段を残さない
        let before = e.can_undo().map(String::from);
        e.apply_live("x", vec![Op::EditNotes { clip: c.clone(), add: vec![], set: vec![NoteChange { id: 1, at: Some(0), ..Default::default() }], remove: vec![] }]).unwrap();
        e.end_live();
        assert_eq!(e.can_undo().map(String::from), before);
    }

    /// いらない所だけを切り取ると、残りは、その場所で、同じ音を鳴らす
    #[test]
    fn a_part_of_a_clip_is_cut_away() {
        let (mut e, t, a, _) = start();
        let m = e.apply(op(json!({ "op": "add_media", "media": { "id": "", "path": "a.wav", "secs": 30.0, "rate": 48000 } }))).unwrap().created[0].clone();
        // 120 bpm なので、2 拍 = 1 秒。素材の 5 秒目から 10 秒を、4 拍目に置く
        let put = |e: &mut Editor, more: serde_json::Value| {
            let mut audio = json!({ "media": m, "from": 5.0, "secs": 10.0, "fade_in": 0.5, "fade_out": 1.0 });
            audio.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            e.apply(op(json!({ "op": "add_clips", "track": a, "clips": [{ "id": "", "at": 4 * TICKS, "audio": audio }] }))).unwrap().created[0].clone()
        };
        let of = |e: &Editor, id: &str| { let c = e.song().clip(id).unwrap().clone(); let a = c.as_audio().unwrap(); (c.at / TICKS, a.from, a.secs, a.fade_in, a.fade_out) };
        let count = |e: &Editor| e.song().track(&a).unwrap().clips.len();
        let c = put(&mut e, json!({}));
        // 真ん中: 2 つに分かれる。前が、もとの ID のまま。切り口だけに、ごく短いフェード
        let b = e.apply(Op::CutClips { ids: vec![c.clone()], from: 8 * TICKS, to: 12 * TICKS }).unwrap().created;
        assert_eq!(b.len(), 1);
        assert_eq!((of(&e, &c), of(&e, &b[0])), ((4, 5.0, 2.0, 0.5, SOFT), (12, 9.0, 6.0, SOFT, 1.0)));
        // 1 回の取り消しで戻る
        e.undo();
        assert_eq!((of(&e, &c), count(&e)), ((4, 5.0, 10.0, 0.5, 1.0), 1));
        // 頭から・終わりまで・外側だけ・全部
        assert!(e.apply(Op::CutClips { ids: vec![c.clone()], from: 0, to: 6 * TICKS }).unwrap().created.is_empty());
        assert_eq!(of(&e, &c), (6, 6.0, 9.0, SOFT, 1.0));
        e.apply(Op::CutClips { ids: vec![c.clone()], from: 20 * TICKS, to: 90 * TICKS }).unwrap();
        assert_eq!(of(&e, &c), (6, 6.0, 7.0, SOFT, SOFT));
        for (from, to) in [(0, 6 * TICKS), (20 * TICKS, 30 * TICKS), (9 * TICKS, 9 * TICKS), (12 * TICKS, 9 * TICKS)] {
            e.apply(Op::CutClips { ids: vec![c.clone()], from, to }).unwrap();
        }
        assert_eq!((of(&e, &c), count(&e)), ((6, 6.0, 7.0, SOFT, SOFT), 1));
        e.apply(Op::CutClips { ids: vec![c.clone()], from: 6 * TICKS, to: 20 * TICKS }).unwrap();
        assert_eq!(count(&e), 0);
        // 逆から鳴らすものは、後ろの素材が前に残る
        let c = put(&mut e, json!({ "reverse": true }));
        let b = e.apply(Op::CutClips { ids: vec![c.clone()], from: 8 * TICKS, to: 12 * TICKS }).unwrap().created[0].clone();
        assert_eq!((of(&e, &c).1, of(&e, &c).2, of(&e, &b).1, of(&e, &b).2), (13.0, 2.0, 5.0, 6.0));
        // 音符: またぐものは、切った所まで
        let n = e.apply(op(json!({ "op": "add_clips", "track": t, "clips": [{ "id": "", "at": 1000, "notes": { "len": 8000, "list": [[0, 0, 6000, 60, 100], [0, 3000, 500, 62, 90], [0, 5000, 1000, 64, 90]] } }] }))).unwrap().created[0].clone();
        let r = e.apply(Op::CutClips { ids: vec![n.clone()], from: 3000, to: 5000 }).unwrap().created[0].clone();
        let of = |e: &Editor, id: &str| { let c = e.song().clip(id).unwrap().clone(); let n = c.as_notes().unwrap(); (c.at, n.len, n.list.iter().map(|n| (n.at, n.len, n.key)).collect::<Vec<_>>()) };
        assert_eq!((of(&e, &n), of(&e, &r)), ((1000, 2000, vec![(0, 2000, 60)]), (5000, 4000, vec![(1000, 1000, 64)])));
        assert!(e.apply(Op::CutClips { ids: vec!["nothing".into()], from: 0, to: 10 }).is_err());
    }

    /// 切り取った所を越えて、ペダルやベンドが残らない。離してある・真ん中にあるものは、そのまま
    #[test]
    fn held_pedals_and_bends_end_where_the_clip_was_cut() {
        let (mut e, t, ..) = start();
        let clip = |more: serde_json::Value| {
            let mut n = json!({ "len": 400, "list": [[0, 0, 300, 60, 100]] });
            n.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            op(json!({ "op": "add_clips", "track": t, "clips": [{ "id": "", "at": 1000, "notes": n }] }))
        };
        let value = |e: &Editor, id: &str, k: &str, at: f64| { let c = e.song().clip(id).unwrap().clone(); let n = c.as_notes().unwrap(); value_at(&n.moves(&n.controls[k]), at).unwrap() };
        // 100 で踏んで 300 で離す・100 から 300 まで曲げていく。150〜250 を切り取る
        let c = e.apply(clip(json!({ "controls": { "cc64": [[100, 127.0, "hold"], [300, 0.0, "hold"]], "bend": [[100, 0.0], [300, 2.0]], "cc1": [[0, 90.0]] } }))).unwrap().created[0].clone();
        let r = e.apply(Op::CutClips { ids: vec![c.clone()], from: 1150, to: 1250 }).unwrap().created[0].clone();
        assert_eq!([120.0, 148.9, 149.0].map(|t| value(&e, &c, "cc64", t)), [127.0, 127.0, 0.0]);
        assert!((value(&e, &c, "bend", 140.0) - 0.4).abs() < 0.01 && value(&e, &c, "bend", 149.0) == 0.0 && value(&e, &c, "cc1", 149.0) == 90.0);
        // 後ろの残りは、切り口の値から
        assert_eq!((value(&e, &r, "cc64", 0.0), value(&e, &r, "cc64", 60.0), value(&e, &r, "bend", 0.0)), (127.0, 0.0, 1.5));
        // 離したあとで切ったら、点は増えない
        e.undo();
        e.apply(Op::CutClips { ids: vec![c.clone()], from: 1350, to: 1400 }).unwrap();
        assert_eq!(e.song().clip(&c).unwrap().as_notes().unwrap().controls["cc64"].len(), 2);
        // くり返しの切れ目でも
        let c = e.apply(clip(json!({ "cycle": 100, "controls": { "cc64": [[10, 0.0, "hold"], [60, 127.0, "hold"]] } }))).unwrap().created[0].clone();
        e.apply(Op::CutClips { ids: vec![c.clone()], from: 1200, to: 1400 }).unwrap();
        assert_eq!([98.0, 120.0, 180.0, 199.0].map(|t| value(&e, &c, "cc64", t)), [127.0, 0.0, 127.0, 0.0]);
    }

    /// マイクは、音声のトラックだけに付いて、曲と一緒に残る
    #[test]
    fn a_track_remembers_its_microphone() {
        let (mut e, t, a, _) = start();
        let mic = Mic { id: "{0.0.1}".into(), name: "マイク (USB)".into(), only: Some(1) };
        e.apply(op(json!({ "op": "set_mic", "track": a, "mic": { "id": "{0.0.1}", "name": "マイク (USB)", "only": 1 } }))).unwrap();
        assert_eq!(e.song().track(&a).unwrap().mic.as_ref(), Some(&mic));
        let text = serde_json::to_string(e.song().track(&a).unwrap().as_ref()).unwrap();
        assert_eq!(serde_json::from_str::<Track>(&text).unwrap().mic, Some(mic.clone()));
        assert!(e.apply(Op::SetMic { track: t.clone(), mic: Some(mic) }).is_err());
        assert!(!serde_json::to_string(e.song().track(&t).unwrap().as_ref()).unwrap().contains("mic"));
        e.apply(Op::SetMic { track: a.clone(), mic: None }).unwrap();
        assert_eq!(e.song().track(&a).unwrap().mic, None);
    }

    #[test]
    fn clips_are_split_and_joined() {
        let (mut e, t, a, _) = start();
        let c = e.apply(op(json!({ "op": "add_clips", "track": t, "clips": [{ "id": "", "at": 1000, "notes": { "len": 8000, "list": [[0, 0, 6000, 60, 100], [0, 5000, 1000, 64, 90]], "controls": { "cc1": [[0, 0.0], [8000, 80.0]] } } }] }))).unwrap().created[0].clone();
        let b = e.apply(Op::SplitClips { ids: vec![c.clone()], at: 5000 }).unwrap().created[0].clone();
        let of = |e: &Editor, id: &str| { let c = e.song().clip(id).unwrap().clone(); let n = c.as_notes().unwrap(); (c.at, n.len, n.list.iter().map(|n| (n.at, n.len)).collect::<Vec<_>>()) };
        assert_eq!((of(&e, &c), of(&e, &b)), ((1000, 4000, vec![(0, 4000)]), (5000, 4000, vec![(1000, 1000)])));
        assert_eq!(e.song().clip(&b).unwrap().as_notes().unwrap().controls["cc1"][0].value, 40.0);
        e.apply(Op::JoinClips { ids: vec![b, c.clone()] }).unwrap();
        assert_eq!(of(&e, &c), (1000, 8000, vec![(0, 4000), (5000, 1000)]));
        // 音符の番号は、分けても、つないでも、なるべくそのまま（スライサーの映像は、番号で見分けて手直しを残す）
        let numbers = |e: &Editor, id: &str| e.song().clip(id).unwrap().as_notes().unwrap().list.iter().map(|n| (n.key, n.id)).collect::<Vec<_>>();
        assert_eq!(numbers(&e, &c), [(60, 1), (64, 2)]);
        let d = e.apply(op(json!({ "op": "add_clips", "track": t, "clips": [{ "id": "", "at": 20000, "notes": { "len": 200, "cycle": 100, "list": [[0, 0, 50, 70, 100], [0, 50, 50, 71, 100]] } }] }))).unwrap().created[0].clone();
        assert_eq!(e.song().clip(&d).unwrap().as_notes().unwrap().flat().list.iter().map(|n| (n.at, n.id)).collect::<Vec<_>>(), [(0, 1), (50, 2), (100, 3), (150, 4)]);
        e.apply(Op::JoinClips { ids: vec![d, c.clone()] }).unwrap();
        assert_eq!(numbers(&e, &c), [(60, 1), (64, 2), (70, 3), (71, 4), (70, 5), (71, 6)]);
        // 番号がいくつか空いていても、別のクリップの音符が、その番号にはならない
        let add = |e: &mut Editor, at: Tick, n: i64| e.apply(op(json!({ "op": "add_clips", "track": t, "clips": [{ "id": "", "at": at, "notes": { "len": 400, "list": (0..n).map(|i| json!([0, i * 100, 50, 60 + i, 100])).collect::<Vec<_>>() } }] }))).unwrap().created[0].clone();
        let (x, y) = (add(&mut e, 40000, 4), add(&mut e, 40400, 4));
        e.apply(Op::EditNotes { clip: x.clone(), add: vec![], set: vec![], remove: vec![3] }).unwrap();
        e.apply(Op::JoinClips { ids: vec![x.clone(), y] }).unwrap();
        assert_eq!(numbers(&e, &x), [(60, 1), (61, 2), (63, 4), (60, 5), (61, 6), (62, 7), (63, 8)]);
        // いちばん大きい番号の音符を消して、あとから足しても、同じ番号にはならない（分けても、保存して開いても）
        e.apply(Op::EditNotes { clip: x.clone(), add: vec![], set: vec![], remove: vec![7, 8] }).unwrap();
        assert_eq!(e.song().clip(&x).unwrap().as_notes().unwrap().top, 8);
        let z = e.apply(Op::SplitClips { ids: vec![x.clone()], at: 40300 }).unwrap().created[0].clone();
        let mut song = crate::io::from_str(&crate::io::to_string(e.song())).unwrap();
        for (id, want) in [(&x, 9), (&z, 9)] {
            let c = song.tracks.iter_mut().find_map(|t| Arc::make_mut(t).clips.iter_mut().find(|c| c.id == *id)).unwrap();
            let Body::Notes(n) = &mut Arc::make_mut(c).body else { panic!() };
            let list = n.list.iter().cloned().chain([Note { id: 0, at: 10, ..n.list[0].clone() }]).collect();
            n.set(list);
            assert_eq!(n.last_id(), want);
        }
        // 音声: 120 bpm の 2 拍 = 1 秒。速さ 2 なら素材は 2 秒分
        let m = e.apply(op(json!({ "op": "add_media", "media": { "id": "", "path": "a.wav", "secs": 30.0, "rate": 48000 } }))).unwrap().created[0].clone();
        let x = e.apply(op(json!({ "op": "add_clips", "track": a, "clips": [{ "id": "", "at": 0, "audio": { "media": m, "from": 5.0, "secs": 10.0, "speed": 2.0, "fade_out": 1.0 } }] }))).unwrap().created[0].clone();
        assert_eq!(e.song().clip(&x).unwrap().end(&e.song().map()), 10 * TICKS);
        let y = e.apply(Op::SplitClips { ids: vec![x.clone()], at: 2 * TICKS }).unwrap().created[0].clone();
        let of = |e: &Editor, id: &str| { let c = e.song().clip(id).unwrap().clone(); let a = c.as_audio().unwrap(); (a.from, a.secs, a.fade_out) };
        assert_eq!((of(&e, &x), of(&e, &y)), ((5.0, 2.0, 0.0), (7.0, 8.0, 1.0)));
        // 置ける所
        assert!(e.apply(Op::SetClips { clips: vec![ClipChange { id: y.clone(), track: Some(t), ..Default::default() }] }).is_err());
        assert!(e.apply(Op::RemoveMedia { ids: vec![m] }).unwrap_err().contains("使っています"));
    }

    /// ARA2 のプラグイン: 音声のトラックの先頭に 1 つだけ。編集は、分けても残り、書き戻しは、取り消しの段を増やさずにもできる
    #[test]
    fn a_plugin_that_edits_whole_clips_has_its_place() {
        let (mut e, t, a, _) = start();
        let m = e.apply(op(json!({ "op": "add_media", "media": { "id": "", "path": "a.wav", "secs": 30.0, "rate": 48000 } }))).unwrap().created[0].clone();
        let c = e.apply(op(json!({ "op": "add_clips", "track": a, "clips": [{ "id": "", "at": 0, "audio": { "media": m, "secs": 10.0 } }] }))).unwrap().created[0].clone();
        let list = json!([{ "id": 1, "kind": "eq" }, { "id": 2, "plugin": { "id": "vst3:A" }, "ara": true }, { "id": 3, "plugin": { "id": "vst3:B" }, "ara": true }]);
        for track in [&a, &t, &"master".to_string()] {
            e.apply(op(json!({ "op": "set_inserts", "track": track, "inserts": list }))).unwrap();
        }
        let of = |c: &Channel| c.inserts.iter().map(|i| (i.id, i.ara)).collect::<Vec<_>>();
        assert_eq!(of(&e.song().track(&a).unwrap().channel), [(2, true), (1, false), (3, false)]);
        assert_eq!((of(&e.song().track(&t).unwrap().channel), of(&e.song().master)), (vec![(1, false), (2, false), (3, false)], vec![(1, false), (2, false), (3, false)]));
        let edit = |d: &str| json!({ "archive": "x", "source": m, "name": c, "data": d });
        e.apply(op(json!({ "op": "set_ara", "clips": [{ "clip": c, "edit": edit("1") }], "data": [{ "archive": "x", "source": m, "data": "a" }] }))).unwrap();
        e.amend(vec![op(json!({ "op": "set_ara", "clips": [{ "clip": c, "edit": edit("2") }], "data": [{ "archive": "x", "source": m, "data": "b" }, { "archive": "x", "data": "c" }] }))]).unwrap();
        let of = |e: &Editor, id: &str| e.song().clip(id).unwrap().as_audio().unwrap().ara.as_ref().map(|a| a.data.clone());
        assert_eq!((of(&e, &c).as_deref(), e.song().ara.iter().map(|d| d.data.as_str()).collect::<Vec<_>>()), (Some("2"), vec!["b", "c"]));
        let b = e.apply(Op::SplitClips { ids: vec![c.clone()], at: TICKS }).unwrap().created[0].clone();
        assert_eq!((of(&e, &c), of(&e, &b)), (Some("2".into()), Some("2".into())));
        e.undo();
        // 足した変化も、一緒に戻る
        e.undo();
        assert_eq!((of(&e, &c), e.song().ara.len()), (None, 0));
        e.redo();
        assert_eq!(of(&e, &c).as_deref(), Some("2"));
        assert!(e.apply(op(json!({ "op": "set_ara", "clips": [{ "clip": "c999" }] }))).is_err());
        e.apply_all(vec![Op::RemoveClips { ids: vec![c] }, Op::RemoveMedia { ids: vec![m] }]).unwrap();
        assert_eq!(e.song().ara.iter().map(|d| d.data.as_str()).collect::<Vec<_>>(), ["c"]);
    }

    /// くり返し・ペダル・「鳴らさない」が、分けても、つないでも残る
    #[test]
    fn loops_pedals_and_muted_notes_survive_cutting() {
        let (mut e, t, ..) = start();
        let clip = json!({ "id": "", "at": 0, "notes": { "len": 400, "cycle": 100, "list": [[0, 0, 50, 60, 100], [0, 50, 50, 62, 100, { "mute": true }]], "controls": { "cc64": [[10, 127.0, "hold"], [60, 0.0, "hold"]] } } });
        let c = e.apply(op(json!({ "op": "add_clips", "track": t, "clips": [clip] }))).unwrap().created[0].clone();
        let pedal = |e: &Editor| -> Vec<(Tick, f64)> {
            e.song().track(&t).unwrap().clips.iter().flat_map(|c| { let n = c.as_notes().unwrap(); n.moves(&n.controls["cc64"]).into_iter().map(|p| (c.at + p.at, p.value)).collect::<Vec<_>>() }).collect()
        };
        let notes = |e: &Editor| -> Vec<(Tick, u8, bool)> { e.song().track(&t).unwrap().clips.iter().flat_map(|c| c.as_notes().unwrap().unrolled().map(|(a, _, n)| (c.at + a, n.key, n.mute)).collect::<Vec<_>>()).collect() };
        let (p, n) = (pedal(&e), notes(&e));
        assert_eq!((p.len(), n.len()), (8, 8));
        let b = e.apply(Op::SplitClips { ids: vec![c.clone()], at: 130 }).unwrap().created[0].clone();
        // 切り口では、踏んだままの値を送り直す
        let mut want = p.clone();
        want.insert(3, (130, 127.0));
        assert_eq!((pedal(&e), notes(&e)), (want.clone(), n.clone()));
        e.apply(Op::JoinClips { ids: vec![c.clone(), b.clone()] }).unwrap();
        assert_eq!((pedal(&e), notes(&e), e.song().track(&t).unwrap().clips.len()), (want, n, 1));
        // くり返しの切れ目なら、くり返しのまま
        e.undo();
        e.undo();
        let b = e.apply(Op::SplitClips { ids: vec![c.clone()], at: 200 }).unwrap().created[0].clone();
        assert_eq!((e.song().clip(&b).unwrap().as_notes().unwrap().cycle, pedal(&e)), (Some(100), p));
        // 鳴らさないクリップを混ぜてつなぐと、その音符は鳴らさないまま
        e.apply(Op::SetClips { clips: vec![ClipChange { id: b.clone(), mute: Some(true), ..Default::default() }] }).unwrap();
        e.apply(Op::JoinClips { ids: vec![c.clone(), b] }).unwrap();
        let x = e.song().clip(&c).unwrap().clone();
        assert_eq!((x.mute, x.as_notes().unwrap().played().count(), x.as_notes().unwrap().controls["cc64"].len()), (false, 2, 4));
    }

    #[test]
    fn wrong_values_are_refused_or_put_right() {
        let (mut e, t, ..) = start();
        let c = e.apply(op(json!({ "op": "add_track", "track": { "name": "x", "clips": [{ "at": 0, "notes": { "len": 100, "list": [[0, 50, 10, 64, 90], [0, 0, 10, 60, 90]] } }] } }))).unwrap().created[1].clone();
        assert_eq!(e.song().clip(&c).unwrap().as_notes().unwrap().list.iter().map(|n| (n.id, n.at)).collect::<Vec<_>>(), [(2, 0), (1, 50)]);
        for bad in [json!({ "gain_db": 1.0 }), json!({ "fade_in": 1.0 }), json!({ "bpm": 100.0 }), json!({ "stretch": "voice" }), json!({ "reverse": true })] {
            let mut x = bad.clone();
            x["id"] = json!(c);
            assert!(e.apply(op(json!({ "op": "set_clips", "clips": [x] }))).is_err(), "{bad}");
        }
        e.apply(op(json!({ "op": "set_keys", "keys": [{ "at": 0, "tonic": 14, "scale": "major" }] }))).unwrap();
        assert_eq!(e.song().key_at(0).tonic, 2);
        let _ = t;
    }

    #[test]
    fn sounds_never_go_round() {
        let (mut e, t, _, b) = start();
        let b2 = e.apply(op(json!({ "op": "add_track", "track": { "id": "", "name": "まとめ", "kind": "bus", "channel": { "output": b } } }))).unwrap().created[0].clone();
        e.apply(op(json!({ "op": "set_channel", "track": t, "output": b2, "gain_db": -3.0 }))).unwrap();
        assert!(e.apply(op(json!({ "op": "set_channel", "track": b, "output": b2 }))).unwrap_err().contains("輪"));
        assert!(e.apply(op(json!({ "op": "set_sends", "track": b, "sends": [{ "to": b }] }))).is_err());
        assert!(e.apply(op(json!({ "op": "set_channel", "track": t, "output": t }))).is_err());
        // 消したバスへの線は外れる
        e.apply(Op::RemoveTracks { ids: vec![b2] }).unwrap();
        assert_eq!(e.song().track(&t).unwrap().channel.output, None);
        e.apply(op(json!({ "op": "set_channel", "track": t, "output": null }))).unwrap();
        // エフェクトを外すと、そのオートメーションも消える
        e.apply(op(json!({ "op": "set_inserts", "track": t, "inserts": [{ "kind": "eq" }, { "kind": "comp" }] }))).unwrap();
        assert_eq!(e.song().track(&t).unwrap().channel.inserts.iter().map(|i| i.id).collect::<Vec<_>>(), [1, 2]);
        e.apply(op(json!({ "op": "set_lane", "track": t, "param": "fx:2:ratio", "points": [[0, 1.0]] }))).unwrap();
        e.apply(op(json!({ "op": "set_inserts", "track": t, "inserts": [{ "id": 1, "kind": "eq" }] }))).unwrap();
        assert!(e.song().track(&t).unwrap().lanes.is_empty());
    }

    /// センドを減らしたら、残ったセンドの動きだけが、番号を合わせて残る。つまみの違う音源に替えたら、前の音源の動きは消える
    #[test]
    fn lanes_follow_what_they_move() {
        let (mut e, t, _, b) = start();
        let b2 = e.apply(op(json!({ "op": "add_track", "track": { "id": "", "name": "b2", "kind": "bus" } }))).unwrap().created[0].clone();
        let lanes = |e: &Editor| e.song().track(&t).unwrap().lanes.iter().map(|l| (l.param.clone(), l.points[0].value)).collect::<Vec<_>>();
        let lane = |p: &str, v: f64| op(json!({ "op": "set_lane", "track": t, "param": p, "points": [[0, v]] }));
        let sends = |to: &[&String]| op(json!({ "op": "set_sends", "track": t, "sends": to.iter().map(|b| json!({ "to": b })).collect::<Vec<_>>() }));
        e.apply_all(vec![sends(&[&b, &b2]), lane("send:0", -3.0), lane("send:1", -9.0), lane("gain", 1.0)]).unwrap();
        e.apply(sends(&[&b2])).unwrap();
        assert_eq!(lanes(&e).into_iter().filter(|l| l.0 != "gain").collect::<Vec<_>>(), [("send:0".to_string(), -9.0)]);
        e.undo();
        e.apply(Op::RemoveTracks { ids: vec![b.clone()] }).unwrap();
        assert!(lanes(&e).contains(&("send:0".to_string(), -9.0)) && !lanes(&e).iter().any(|l| l.0 == "send:1"));
        e.apply_all(vec![op(json!({ "op": "set_track", "id": t, "source": { "type": "synth", "preset": "piano" } })), lane("source:0", 0.5)]).unwrap();
        e.apply(op(json!({ "op": "set_track", "id": t, "source": { "type": "synth", "preset": "pad" } }))).unwrap();
        assert!(lanes(&e).iter().any(|l| l.0 == "source:0"));
        e.apply(op(json!({ "op": "set_track", "id": t, "source": { "type": "plugin", "plugin": { "id": "vst3:0", "name": "p" } } }))).unwrap();
        assert!(!lanes(&e).iter().any(|l| l.0 == "source:0") && lanes(&e).iter().any(|l| l.0 == "gain"));
        // 曲の情報は、長すぎたら断る
        assert!(e.apply(op(json!({ "op": "set_tags", "tags": { "comment": "あ".repeat(TAG_CHARS + 1) } }))).is_err() && e.song().tags.is_empty());
    }

    /// クリップの前後に足す無音は、分けた内側には付けない
    #[test]
    fn silence_stays_at_the_ends() {
        let mut a = crate::AudioClip::new("m1", 1.0, 2.0);
        a.pad = [0.3, 0.4];
        let c = Clip::audio(0, a);
        let map = Song::default().map();
        let (x, y) = split(&c, TICKS * 2, &map).unwrap();
        assert_eq!((x.as_audio().unwrap().pad, y.as_audio().unwrap().pad), ([0.3, 0.0], [0.0, 0.4]));
    }

    #[test]
    fn fixed_tracks_stay_in_seconds() {
        let (mut e, t, ..) = start();
        let c = e.apply(op(json!({ "op": "add_clips", "track": t, "clips": [{ "id": "", "at": 7680, "notes": { "len": 3840 } }] }))).unwrap().created[0].clone();
        e.apply(op(json!({ "op": "set_track", "id": t, "fixed": true }))).unwrap();
        e.apply(op(json!({ "op": "set_tempo", "tempo": [{ "at": 0, "bpm": 60.0 }] }))).unwrap();
        assert_eq!(e.song().clip(&c).unwrap().at, 3840, "1 秒の所のまま");
        assert!(e.apply(op(json!({ "op": "set_tempo", "tempo": [{ "at": 0, "bpm": 5.0 }] }))).is_err());
        assert_eq!(e.song().tempo[0].bpm, 60.0, "失敗したら、何も変わらない");
    }

    #[test]
    fn chords_replace_only_their_range() {
        let (mut e, ..) = start();
        e.apply(op(json!({ "op": "set_chords", "chords": [{ "at": 0, "len": 400, "chord": "C" }, { "at": 400, "len": 400, "chord": "Am" }] }))).unwrap();
        e.apply(op(json!({ "op": "set_chords", "from": 200, "to": 600, "chords": [{ "at": 200, "len": 400, "chord": "F" }] }))).unwrap();
        assert_eq!(e.song().chords.iter().map(|c| (c.at, c.len, c.chord.name(false))).collect::<Vec<_>>(), [(0, 200, "C".into()), (200, 400, "F".into()), (600, 200, "Am".to_string())]);
        assert!(serde_json::from_value::<Op>(json!({ "op": "set_chords", "chords": [{ "at": 0, "len": 1, "chord": "Q" }] })).is_err());
    }
}
