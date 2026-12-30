//! トランスポーズ（キー変更）: 音符・コード・調・音声の高さを、まとめて動かす。

use crate::edit::ClipChange;
use crate::model::{AudioClip, KeyAt, Note, Song, Stretch, TrackKind};
use crate::takes::DRIFT;
use crate::theory::Tonality;
use crate::{ChordAt, Op, Result};

/// `keys` 半音だけ動かすコマンド。`tracks` があれば、そのトラックだけ（コードと調は、曲全体のときだけ動かす）。
/// ドラムと、打楽器として伸縮する音声は動かさない。`audio` が false なら、音声のクリップも動かさない
pub fn ops(song: &Song, keys: i32, tracks: Option<&[String]>, audio: bool) -> Result<Vec<Op>> {
    let mut out = Vec::new();
    if keys == 0 {
        return Ok(out);
    }
    let up = |k: u8| -> Result<u8> {
        u8::try_from(k as i32 + keys).ok().filter(|k| *k < 128).ok_or_else(|| tr!("音の高さが、鳴らせる範囲を超えます").to_string())
    };
    let mut clips = Vec::new();
    for t in song.tracks.iter().filter(|t| tracks.is_none_or(|v| v.contains(&t.id))) {
        match t.kind {
            TrackKind::Notes if !t.is_drums() => {
                for c in &t.clips {
                    let Some(n) = c.as_notes().filter(|n| !n.list.is_empty()) else { continue };
                    let list = n.list.iter().map(|x| Ok(Note { key: up(x.key)?, ..x.clone() })).collect::<Result<Vec<Note>>>()?;
                    out.push(Op::SetNotes { clip: c.id.clone(), list, keep_made: true });
                }
            }
            TrackKind::Audio if audio => {
                for c in &t.clips {
                    if let Some(a) = c.as_audio().filter(|a| moves(a)) {
                        // 録音の機器の時計のずれだけを直してあるものは、高さを変えられる方法に
                        let stretch = (a.stretch == Stretch::Tape).then_some(Stretch::Voice);
                        clips.push(ClipChange { id: c.id.clone(), pitch: Some(a.pitch + keys as f64), stretch, ..Default::default() });
                    }
                }
            }
            _ => {}
        }
    }
    if !clips.is_empty() {
        out.push(Op::SetClips { clips });
    }
    if tracks.is_none() {
        if !song.chords.is_empty() {
            out.push(Op::SetChords { chords: song.chords.iter().map(|c| ChordAt { chord: c.chord.transpose(keys), ..c.clone() }).collect(), from: None, to: None });
        }
        let keys_at: Vec<KeyAt> = if song.keys.is_empty() { vec![KeyAt { at: 0, key: Tonality::default() }] } else { song.keys.clone() };
        out.push(Op::SetKeys { keys: keys_at.into_iter().map(|k| KeyAt { key: moved(k.key, keys), ..k }).collect() });
    }
    Ok(out)
}

/// 高さを動かせる音声のクリップか（打楽器と、テープのように速さで高さが変わるものは動かさない）
fn moves(a: &AudioClip) -> bool {
    match a.stretch {
        Stretch::Drums => false,
        Stretch::Tape => a.bpm.is_none() && (a.speed - 1.0).abs() < DRIFT,
        _ => true,
    }
}

/// `ops` で動かない、音声のクリップの数（打楽器のほかに、テープのように伸縮するもの）
pub fn stays(song: &Song, tracks: Option<&[String]>) -> usize {
    song.tracks.iter().filter(|t| tracks.is_none_or(|v| v.contains(&t.id))).flat_map(|t| &t.clips).filter(|c| c.as_audio().is_some_and(|a| a.stretch == Stretch::Tape && !moves(a))).count()
}

/// 動かしたあとの調
pub fn moved(k: Tonality, keys: i32) -> Tonality {
    Tonality::new((k.tonic as i32 + keys).rem_euclid(12) as u8, k.scale)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Clip, Media, Source, Track};
    use crate::{Chord, Editor, TICKS};
    use std::sync::Arc;

    #[test]
    fn everything_but_the_drums_moves() {
        let mut e = Editor::new(Song::default());
        let notes = |k: u8| vec![Arc::new(Clip::notes(0, TICKS * 4, vec![Note::new(0, TICKS, k, 90)]))];
        e.apply_all(vec![
            Op::AddMedia { media: Media { id: "m1".into(), path: "a.wav".into(), secs: 4.0, channels: 1, ..Default::default() } },
            Op::SetChords { chords: vec![ChordAt { at: 0, len: TICKS * 4, chord: Chord::parse("Am7/G").unwrap() }], from: None, to: None },
            Op::AddTrack { track: Track { source: Source::Gm { program: 0, bank: 0, drums: false }, clips: notes(60), ..Default::default() }, index: None },
            Op::AddTrack { track: Track { source: Source::Gm { program: 0, bank: 0, drums: true }, clips: notes(36), ..Default::default() }, index: None },
            Op::AddTrack { track: Track { kind: TrackKind::Audio, clips: vec![Arc::new(Clip::audio(0, AudioClip { pitch: 0.5, ..AudioClip::new("m1", 0.0, 4.0) }))], ..Default::default() }, index: None },
        ])
        .unwrap();
        let key = |e: &Editor, t: usize| e.song().tracks[t].clips[0].as_notes().unwrap().list[0].key;
        let s = e.song().clone();
        e.apply_all(ops(&s, 3, None, true).unwrap()).unwrap();
        assert_eq!((key(&e, 0), key(&e, 1), e.song().tracks[2].clips[0].as_audio().unwrap().pitch), (63, 36, 3.5));
        assert_eq!((e.song().chords[0].chord.name(true), e.song().key_at(0).tonic), ("Cm7/Bb".to_string(), 3));
        // 選んだトラックだけ: コードと調はそのまま
        let s = e.song().clone();
        e.apply_all(ops(&s, -3, Some(&[s.tracks[0].id.clone()]), true).unwrap()).unwrap();
        assert_eq!((key(&e, 0), e.song().tracks[2].clips[0].as_audio().unwrap().pitch, e.song().key_at(0).tonic), (60, 3.5, 3));
        assert!(ops(e.song(), 100, None, true).is_err());
        // 録音の時計のずれだけを直した歌も動く。テープのように伸縮するものは動かない
        let id = e.song().tracks[2].clips[0].id.clone();
        let tape = |speed| Op::SetClips { clips: vec![ClipChange { id: id.clone(), pitch: Some(0.0), speed: Some(speed), stretch: Some(Stretch::Tape), ..Default::default() }] };
        for (speed, want, left) in [(1.0002, (2.0, Stretch::Voice), 0), (1.2, (0.0, Stretch::Tape), 1)] {
            e.apply(tape(speed)).unwrap();
            assert_eq!(stays(e.song(), None), left);
            let s = e.song().clone();
            e.apply_all(ops(&s, 2, None, true).unwrap()).unwrap();
            let a = e.song().tracks[2].clips[0].as_audio().unwrap().clone();
            assert_eq!((a.pitch, a.stretch, a.speed), (want.0, want.1, speed));
        }
    }
}
