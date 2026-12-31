//! クリップの音量をそろえる（ノーマライズ）。
//!
//! 音のファイルは変えずに、クリップの音量（`gain_db`）だけを決める。大きさは、聞こえるとおりに（速さ・高さ・音単位の編集を掛けたあとで）測る。
//! クリップの音量・フェード・トラックの音量とエフェクトは、測るときには掛けない。

use crate::Result;
use crate::bank::Bank;
use crate::clips::{CEILING, Meter};
use crate::render::{Span, Target, render};
use lemonteavideo_song::edit::MIN_DB;
use lemonteavideo_song::model::{Body, Clip, Song, Track, TrackKind};
use rayon::prelude::*;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// クリップの音量の上限（dB）
pub const MOST: f64 = 48.0;

/// クリップ 1 つの、音量を掛ける前の大きさ
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Loud {
    /// いちばん大きい所（dBTP）
    pub peak: f64,
    /// ラウドネス（LUFS。モノラルのものも、曲の中で両側から鳴る大きさで）
    pub lufs: f64,
    /// 測った長さ（秒）
    pub secs: f64,
}

/// 何をそろえるか
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Aim {
    /// いちばん大きい所（dB）
    Peak(f64),
    /// 聞こえる大きさ（LUFS）。いちばん大きい所は、`CEILING` を超えない
    Loudness(f64),
}

/// 決めた音量
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Gain {
    pub db: f64,
    /// 頼まれた大きさには、できなかった
    pub limited: bool,
}

/// クリップ 1 つだけを鳴らして測る（音は出さない）。音がなければ None
pub fn measure(song: &Arc<Song>, bank: &Bank, clip: &Clip, stop: &AtomicBool) -> Result<Option<Loud>> {
    let mut a = clip.as_audio().ok_or_else(|| tr!("音声のクリップを選んでください").to_string())?.clone();
    (a.gain_db, a.fade_in, a.fade_out) = (0.0, 0.0, 0.0);
    let one = Clip { mute: false, body: Body::Audio(a), ..clip.clone() };
    let end = clip.end(&song.map());
    let track = Track { id: "t".into(), kind: TrackKind::Audio, clips: vec![Arc::new(one)], ..Default::default() };
    let alone = Arc::new(Song { tracks: vec![Arc::new(track)], master: Default::default(), master_lanes: vec![], cue: Default::default(), ..song.as_ref().clone() });
    let (span, rate) = (Span::of(&alone, Some((clip.at, end))), alone.settings.sample_rate);
    let mut m = Meter::new(2, rate);
    render(&alone, bank, span, &[Target::Master], stop, &mut |_| {}, &mut |_, x| {
        m.feed(&x);
        Ok(())
    })?;
    Ok(m.loud().map(|(lufs, peak)| Loud { peak, lufs, secs: span.len as f64 / rate as f64 }))
}

/// いくつかのクリップを測る。`done` は、測り終わった数
pub fn measure_all(song: &Arc<Song>, bank: &Bank, clips: &[Arc<Clip>], stop: &AtomicBool, done: &AtomicUsize) -> Result<Vec<Option<Loud>>> {
    let all = || clips.par_iter().map(|c| measure(song, bank, c, stop).inspect(|_| _ = done.fetch_add(1, Ordering::Relaxed))).collect();
    // 測る側は、音ができるのを待つ。音を作る側は全体のスレッドプールで計算するので、そこで待つと、全部がふさがって、どちらも進まなくなる
    let n = std::thread::available_parallelism().map_or(4, |n| n.get()).min(clips.len()).max(1);
    rayon::ThreadPoolBuilder::new().num_threads(n).thread_name(|i| format!("sound-level-{i}")).build().map_err(|e| e.to_string())?.install(all)
}

/// クリップをまるごと編集するプラグイン（ARA2）で直してあるか。測るときは、直す前の音になる
pub fn edited_outside(song: &Song, clip: &Clip) -> bool {
    clip.as_audio().is_some_and(|a| a.ara.is_some()) && song.tracks.iter().any(|t| t.channel.inserts.iter().any(|i| i.ara && i.on) && t.clips.iter().any(|c| c.id == clip.id))
}

/// そろえたときの音量。`list` は、今の音量（dB）と、その前の大きさ（音がないものは None で、そのままにする）。
/// `together` なら、全部を同じだけ変える（クリップの間の、大きさの差を残す）
pub fn gains(list: &[(f64, Option<Loud>)], aim: Aim, together: bool) -> Vec<Option<Gain>> {
    // 目標に届く変え方と、いちばん大きい所のための上限（どちらも dB）
    let want = |peak: f64, lufs: f64| match aim {
        Aim::Peak(p) => (p - peak, f64::INFINITY),
        Aim::Loudness(l) => (l - lufs, CEILING - peak),
    };
    let done = |now: f64, by: f64, short: bool| {
        // 端数を切り捨てる（決めた大きさを、わずかでも超えないように）
        let db = ((now + by) * 100.0 + 1e-6).floor() / 100.0;
        Gain { db: db.clamp(MIN_DB, MOST), limited: short || db > MOST + 0.05 }
    };
    let heard: Vec<(f64, Loud)> = list.iter().filter_map(|(g, l)| Some((*g, (*l)?))).collect();
    if together && !heard.is_empty() {
        let top = heard.iter().map(|(g, l)| g + l.peak).fold(f64::NEG_INFINITY, f64::max);
        let secs: f64 = heard.iter().map(|x| x.1.secs).sum();
        let mean = heard.iter().map(|(g, l)| 10f64.powf((g + l.lufs) / 10.0) * l.secs).sum::<f64>() / secs.max(1e-9);
        let (by, most) = want(top, 10.0 * mean.max(1e-20).log10());
        // どれか 1 つでも上限を超えると、間の差が変わってしまう
        let most = most.min(MOST - heard.iter().map(|x| x.0).fold(f64::NEG_INFINITY, f64::max));
        return list.iter().map(|(g, l)| l.map(|_| done(*g, by.min(most), by > most + 0.05))).collect();
    }
    list.iter().map(|(_, l)| l.map(|l| { let (by, most) = want(l.peak, l.lufs); done(0.0, by.min(most), by > most + 0.05) })).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clips::tests::sound;
    use lemonteavideo_song::model::{AudioClip, Media, Processing};
    use lemonteavideo_song::{Editor, Op, TICKS};

    fn near(a: f64, b: f64, by: f64) -> bool {
        (a - b).abs() < by
    }

    #[test]
    fn each_clip_gets_the_same_size() {
        let l = |peak, lufs| Some(Loud { peak, lufs, secs: 1.0 });
        // ピーク: それぞれが、ちょうど決めた大きさに。今の音量には関係ない
        let v = gains(&[(0.0, l(-12.0, -30.0)), (6.0, l(-3.0, -20.0)), (2.0, None)], Aim::Peak(-1.0), false);
        assert_eq!(v, [Some(Gain { db: 11.0, limited: false }), Some(Gain { db: 2.0, limited: false }), None]);
        // ラウドネス: いちばん大きい所が -1 dB を超えるなら、そこまで
        let v = gains(&[(0.0, l(-12.0, -30.0)), (0.0, l(-2.0, -30.0))], Aim::Loudness(-20.0), false);
        assert_eq!(v, [Some(Gain { db: 10.0, limited: false }), Some(Gain { db: 1.0, limited: true })]);
        // とても小さい音は、クリップの音量の上限まで
        assert_eq!(gains(&[(0.0, l(-80.0, -90.0))], Aim::Peak(-1.0), false), [Some(Gain { db: MOST, limited: true })]);
        assert_eq!(gains(&[], Aim::Peak(-1.0), true), []);
    }

    #[test]
    fn together_keeps_the_difference() {
        let l = |peak, lufs, secs| Some(Loud { peak, lufs, secs });
        // 今の音量を入れて、いちばん大きいもの（-6 dB）が -1 dB に。無音のものは、そのまま
        let v = gains(&[(0.0, l(-12.0, -30.0, 1.0)), (-3.0, l(-3.0, -20.0, 1.0)), (4.0, None)], Aim::Peak(-1.0), true);
        assert_eq!(v, [Some(Gain { db: 5.0, limited: false }), Some(Gain { db: 2.0, limited: false }), None]);
        // ラウドネスは、長さの分だけ重くした平均で
        let v = gains(&[(0.0, l(-30.0, -30.0, 3.0)), (0.0, l(-30.0, -30.0, 1.0))], Aim::Loudness(-20.0), true);
        assert_eq!(v, [Some(Gain { db: 10.0, limited: false }); 2]);
        let v = gains(&[(0.0, l(-30.0, -40.0, 9.0)), (0.0, l(-10.0, -20.0, 1.0))], Aim::Loudness(-25.0), true).into_iter().flatten().collect::<Vec<_>>();
        assert!(v[0].db == v[1].db && near(v[0].db, 5.0 - 0.3, 0.6) && !v[0].limited, "{v:?}");
        // どれかが上限に当たったら、全部をそこまでにして、差を残す
        let v = gains(&[(0.0, l(-30.0, -40.0, 1.0)), (0.0, l(-5.0, -40.0, 1.0))], Aim::Loudness(-20.0), true);
        assert_eq!(v, [Some(Gain { db: 4.0, limited: true }); 2]);
        let v = gains(&[(40.0, l(-60.0, -70.0, 1.0)), (0.0, l(-60.0, -70.0, 1.0))], Aim::Peak(-1.0), true);
        assert_eq!(v, [Some(Gain { db: 48.0, limited: true }), Some(Gain { db: 8.0, limited: true })]);
    }

    /// 音の作り直しが要るクリップが、CPU のコアより多くても、待ち合いにならずに終わる
    #[test]
    fn many_unmade_clips_do_not_wait_for_each_other() {
        let d = std::env::temp_dir().join(format!("ltv-level-many-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("a.wav");
        let mut w = lemonteavideo_media::wav_file::WavFile::create(&p, 48000, 1, 32, true).unwrap();
        w.write(&sound(&[(0.5, 0.5)], 48000).iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<_>>()).unwrap();
        w.finish().unwrap();
        let mut e = Editor::new(Song::default());
        let m = e.apply(Op::AddMedia { media: Media { path: p.to_string_lossy().into_owned(), secs: 0.5, rate: 48000, channels: 1, ..Default::default() } }).unwrap().created[0].clone();
        let t = e.apply(Op::AddTrack { track: Track { kind: TrackKind::Audio, ..Default::default() }, index: None }).unwrap().created[0].clone();
        // どれも高さが違うので、1 つずつ作る
        let n = rayon::current_num_threads() + 6;
        let list = (0..n).map(|i| Clip::audio(TICKS * 2 * i as i64, AudioClip { pitch: 0.1 + i as f64 * 0.05, ..AudioClip::new(&m, 0.0, 0.5) })).collect();
        e.apply(Op::AddClips { track: t, clips: list }).unwrap();
        let (song, b, stop, done) = (e.song().clone(), Bank::new(48000, Processing::Float32, None), Arc::new(AtomicBool::new(false)), Arc::new(AtomicUsize::new(0)));
        let (tx, rx) = std::sync::mpsc::channel();
        let (s, k) = (stop.clone(), done.clone());
        std::thread::spawn(move || tx.send(measure_all(&song, &b, &song.tracks[0].clips, &s, &k)));
        let r = rx.recv_timeout(std::time::Duration::from_secs(100));
        stop.store(true, Ordering::Relaxed);
        let v = r.unwrap_or_else(|_| panic!("終わらない ({} / {n})", done.load(Ordering::Relaxed))).unwrap();
        assert!(v.len() == n && v.iter().all(|l| near(l.unwrap().peak, -5.6, 0.8)), "{v:?}");
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// 測った大きさは、クリップの範囲だけのもので、今の音量・フェード・トラックの音量には関係ない。そろえると、本当にその大きさで鳴る
    #[test]
    fn a_clip_is_measured_as_it_sounds() {
        let d = std::env::temp_dir().join(format!("ltv-level-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("a.wav");
        // 小さい音 2 秒のあとに、大きい音 2 秒、無音 2 秒
        let x = sound(&[(2.0, 0.1), (2.0, 0.5), (2.0, 0.0)], 48000);
        let mut w = lemonteavideo_media::wav_file::WavFile::create(&p, 48000, 1, 32, true).unwrap();
        w.write(&x.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<_>>()).unwrap();
        w.finish().unwrap();
        let mut e = Editor::new(Song::default());
        let m = e.apply(Op::AddMedia { media: Media { path: p.to_string_lossy().into_owned(), secs: 6.0, rate: 48000, channels: 1, ..Default::default() } }).unwrap().created[0].clone();
        let mut t = Track { kind: TrackKind::Audio, ..Default::default() };
        t.channel.gain_db = -20.0;
        let t = e.apply(Op::AddTrack { track: t, index: None }).unwrap().created[0].clone();
        let clip = |from: f64, secs: f64| AudioClip { gain_db: -9.0, fade_in: 0.5, fade_out: 0.5, ..AudioClip::new(&m, from, secs) };
        let list = [clip(0.0, 2.0), clip(2.0, 2.0), clip(4.0, 2.0), clip(1.0, 2.0), clip(0.5, 0.2)];
        let ids: Vec<String> = e.apply(Op::AddClips { track: t.clone(), clips: list.iter().enumerate().map(|(i, a)| Clip::audio(TICKS * (4 + 8 * i as i64), a.clone())).collect() }).unwrap().created;
        let b = Bank::new(48000, Processing::Float32, None);
        let loud = |e: &Editor, i: usize| measure(e.song(), &b, e.song().clip(&ids[i]).unwrap(), &Default::default()).unwrap();
        let (small, big) = (loud(&e, 0).unwrap(), loud(&e, 1).unwrap());
        assert!(near(small.peak, -20.0, 0.1) && near(big.peak, -6.02, 0.1) && near(big.lufs - small.lufs, 13.98, 0.1) && near(small.secs, 2.0, 1e-3), "{small:?} {big:?}");
        // 0 dBFS の正弦波を両側から鳴らすと、約 -0.7 LUFS（220 Hz では、少し小さい）
        assert!(near(small.lufs, -20.7, 0.5), "{small:?}");
        assert_eq!(loud(&e, 2), None);
        // 範囲の中だけ・とても短いもの
        assert!(near(loud(&e, 3).unwrap().peak, -6.02, 0.1) && near(loud(&e, 4).unwrap().lufs, small.lufs, 0.5));
        // そろえてから、フェードを外して鳴らすと、その大きさ
        let set = |e: &mut Editor, g: f64, i: usize| {
            let c = lemonteavideo_song::edit::ClipChange { id: ids[i].clone(), gain_db: Some(g), fade_in: Some(0.0), fade_out: Some(0.0), ..Default::default() };
            e.apply(Op::SetClips { clips: vec![c] }).unwrap();
        };
        let g = gains(&[(-9.0, Some(small)), (-9.0, Some(big))], Aim::Peak(-1.0), false);
        for (i, g) in g.iter().enumerate() {
            set(&mut e, g.unwrap().db, i);
        }
        e.apply(Op::SetChannel { track: t, change: lemonteavideo_song::edit::ChannelChange { gain_db: Some(0.0), ..Default::default() } }).unwrap();
        for i in 0..2 {
            let c = e.song().clip(&ids[i]).unwrap().clone();
            let map = e.song().map();
            let x = crate::render::collect(e.song(), &b, Span::of(e.song(), Some((c.at, c.end(&map)))), &[Target::Master], &Default::default()).unwrap().remove(0);
            let top = x[0].iter().fold(0f64, |m, v| m.max(v.abs()));
            assert!(near(20.0 * top.log10(), -1.0, 0.1), "{i} {top}");
        }
        std::fs::remove_dir_all(&d).unwrap();
    }
}
