//! 録音と一緒に流す伴奏と、伴奏・テイクを並べた作曲プロジェクト。
//!
//! 伴奏を流しながら録ったファイルは、どれも頭が伴奏の頭とそろっている（`recorder::With`）ので、0 秒に並べるだけでミックスを始められる。

use lemonteavideo_media::probe::probe;
use lemonteavideo_playback::speaker::{self, Sound, Speaker};
use lemonteavideo_song::model::{AudioClip, Media, Settings, Stretch, TrackKind};
use lemonteavideo_song::{Clip, Editor, Op, Song, Track};
use lemonteavideo_sound::pcm::Pcm;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// 画面に描く波形の細かさ
const WAVE: usize = 1500;

/// 流す伴奏
pub struct Backing {
    pub path: PathBuf,
    /// 出力の機器（空なら Windows の既定）
    pub output: String,
    /// 機器のサンプリングレートにした音
    pub sound: Sound,
    /// 細かく分けた所ごとの、いちばん大きな値（0〜1）
    pub wave: Vec<f32>,
}

impl Backing {
    pub fn load(path: &Path, output: &str) -> Result<Backing, String> {
        let rate = speaker::rate(output)?;
        let pcm = Pcm::load::<f32>(path, None, 2, rate, &Default::default(), &mut |_| {})?;
        let read = |c: usize| {
            let mut v = vec![0f32; pcm.len().max(0) as usize];
            pcm.read(c, 0, &mut v);
            v
        };
        let data = [read(0), read(1)];
        if data[0].is_empty() {
            return Err(tf!("{} に、音声が入っていません", path.display()));
        }
        Ok(Backing::of(path.to_path_buf(), output.into(), Sound { rate, data: Arc::new(data) }))
    }

    pub fn of(path: PathBuf, output: String, sound: Sound) -> Backing {
        let n = sound.len() as usize;
        let top = |a: usize, b: usize| sound.data.iter().flat_map(|c| &c[a..b.max(a + 1).min(n)]).fold(0f32, |m, v| m.max(v.abs()));
        let wave = (0..WAVE.min(n)).map(|i| top(i * n / WAVE.min(n), (i + 1) * n / WAVE.min(n)).min(1.0)).collect();
        Backing { path, output, sound, wave }
    }

    pub fn secs(&self) -> f64 {
        self.sound.len() as f64 / self.sound.rate as f64
    }

    /// 伴奏だけを、`at` 秒から流す（録る前の試し）。出力の機器のサンプリングレートが、読み込んだときと違えば、読み直したものも返す
    pub fn play(path: &Path, output: &str, sound: Sound, at: f64, volume: f32) -> Result<(Speaker, Option<Backing>), String> {
        let fresh = if speaker::rate(output)? != sound.rate { Some(Backing::load(path, output)?) } else { None };
        let sound = fresh.as_ref().map_or(sound, |b| b.sound.clone());
        let from = (at * sound.rate as f64).round() as i64;
        Ok((Speaker::start(output, sound, from, volume)?, fresh))
    }

    pub fn name(&self) -> String {
        self.path.file_name().unwrap_or_default().to_string_lossy().into_owned()
    }
}

/// 伴奏と一緒に録ったファイル
#[derive(Clone, Debug, PartialEq)]
pub struct Take {
    pub path: PathBuf,
    /// 音が入り始める所（伴奏の秒）
    pub from: f64,
    pub secs: f64,
    /// 終わりの所の、伴奏とのずれ（秒。機器の時計の速さの違い）
    pub drift: f64,
}

/// これより小さいずれは、直さない（秒）
const SMALL: f64 = 0.003;

/// 伴奏と、テイクを並べた曲。いちばん新しい（並びの最後の）テイクだけを鳴らす
pub fn song(name: &str, back: &Path, takes: &[Take]) -> Result<Song, String> {
    let media = |p: &Path| -> Result<Media, String> {
        let i = probe(p).map_err(|e| format!("{}: {e}", p.display()))?;
        let a = i.audio.first().ok_or_else(|| tf!("{} に、音声が入っていません", p.display()))?;
        Ok(Media { path: p.to_string_lossy().into_owned(), secs: i.duration.as_f64(), rate: a.sample_rate, channels: a.channels, codec: a.codec.clone(), ..Default::default() })
    };
    let first = media(back)?;
    let rate = takes.last().map(|t| media(&t.path)).transpose()?.map_or(first.rate, |m| m.rate);
    let mut e = Editor::new(Song { name: name.into(), settings: Settings { sample_rate: rate, ..Settings::default() }, ..Default::default() });
    let mut add = |m: Media, name: String, at: f64, clip: &dyn Fn(&str) -> AudioClip, mute: bool| -> Result<(), String> {
        let id = e.apply(Op::AddMedia { media: m })?.created.into_iter().next().unwrap_or_default();
        let at = e.song().map().tick(at).round() as i64;
        let c = Clip { name: name.clone(), ..Clip::audio(at, clip(&id)) };
        let mut t = Track { name, kind: TrackKind::Audio, clips: vec![Arc::new(c)], ..Default::default() };
        t.channel.mute = mute;
        e.apply(Op::AddTrack { track: t, index: None }).map(drop)
    };
    let secs = first.secs;
    add(first, tr!("伴奏").into(), 0.0, &|id| AudioClip::new(id, 0.0, secs), false)?;
    for (i, t) in takes.iter().enumerate() {
        let m = media(&t.path)?;
        let (from, long) = (t.from.clamp(0.0, m.secs), m.secs);
        let clip = |id: &str| {
            let mut c = AudioClip::new(id, from, long - from);
            c.stretch = Stretch::Voice;
            if t.drift.abs() >= SMALL && long - from > 1.0 {
                // 入力の時計が遅いか速い分だけ、速さを戻す（音程の違いは、聞こえないほど小さい）
                c.speed = (long - from) / (long - from - t.drift);
            }
            c
        };
        add(m, tf!("テイク {}", i + 1), from, &clip, i + 1 != takes.len())?;
    }
    Ok(e.song().as_ref().clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takes_become_a_song() {
        let dir = std::env::temp_dir().join(format!("ltv-takes-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = |n: &str, secs: usize| {
            let p = dir.join(n);
            let mut w = lemonteavideo_media::wav_file::WavFile::create(&p, 48000, 1, 16, false).unwrap();
            w.write(&vec![1u8; 96000 * secs]).unwrap();
            w.finish().unwrap();
            p
        };
        let (back, a, b) = (file("伴奏.wav", 20), file("a.wav", 20), file("b.wav", 20));
        let take = |p: &PathBuf, from: f64, drift: f64| Take { path: p.clone(), from, secs: 20.0, drift };
        let s = song("歌の録音", &back, &[take(&a, 0.0, 0.001), take(&b, 10.0, 0.01)]).unwrap();
        assert_eq!(s.tracks.iter().map(|t| t.channel.mute).collect::<Vec<_>>(), [false, true, false]);
        let map = s.map();
        let c = |i: usize| s.tracks[i].clips[0].clone();
        assert_eq!((c(0).at, c(1).at, c(1).as_audio().unwrap().speed), (0, 0, 1.0));
        // 途中から録ったテイクは、音の入った所から。終わりが 10 ms 遅れるなら、その分だけ速く
        assert!((map.secs(c(2).at as f64) - 10.0).abs() < 1e-3);
        assert!((map.secs(c(2).end(&map) as f64) - 19.99).abs() < 1e-3, "{}", map.secs(c(2).end(&map) as f64));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_picture_of_the_backing_follows_the_sound() {
        let data = [vec![0.0f32; 48000].into_iter().chain(vec![0.5; 48000]).collect::<Vec<_>>(), vec![0.0; 96000]];
        let b = Backing::of("a.wav".into(), String::new(), Sound { rate: 48000, data: Arc::new(data) });
        assert_eq!((b.secs(), b.wave.len(), b.wave[100], b.wave[1400]), (2.0, WAVE, 0.0, 0.5));
        let b = Backing::of("a.wav".into(), String::new(), Sound { rate: 48000, data: Arc::new([vec![0.1; 10], vec![-0.2; 10]]) });
        assert_eq!(b.wave, vec![0.2; 10]);
    }
}
