//! MPEG-2 の PS（.mpg）・放送の録画のような TS（.ts）の読み込み（要望 16・17・18）。
//! 素材は同梱の FFmpeg で作る: 長い GOP の MPEG-PS（時刻でのシークが目標の後ろに着く）、頭が欠けた TS（AAC と AAC LATM。
//! 壊れたパケットで始まる）、途中で時刻が飛ぶ MPEG-PS（2 つをつないだもの）、映像が 2 本ある TS
use lemonteavideo_core::SourceFx;
use lemonteavideo_media::audio_reader::AudioReader;
use lemonteavideo_media::cursor::FrameCursor;
use lemonteavideo_media::video::{OutFormat, VideoDecoder};
use std::path::{Path, PathBuf};

fn ffmpeg(args: &[&str], out: &Path) {
    let ok = std::process::Command::new(lemonteavideo_media::ffmpeg_exe::find())
        .args(["-hide_banner", "-loglevel", "error", "-y"])
        .args(args)
        .arg(out)
        .status()
        .is_ok_and(|s| s.success());
    assert!(ok, "素材を作れません: {}", out.display());
}

fn dir(name: &str) -> PathBuf {
    // 全角の文字・スペースを含むフォルダ（実際の素材の場所と同じ条件）
    let d = std::env::temp_dir().join(format!("lemonteavideo_mpeg_{}_{name}", std::process::id())).join("録画　（全角）");
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// 長い GOP（3 秒）・B フレームのインターレースの MPEG-2 と MP2 の MPEG-PS（開始時刻は 181 秒）
fn long_gop_ps(d: &Path) -> PathBuf {
    let p = d.join("長いGOP.mpg");
    ffmpeg(
        &["-f", "lavfi", "-i", "testsrc2=s=720x480:r=30000/1001:d=20", "-f", "lavfi", "-i", "sine=f=440:r=48000:d=20", "-c:v", "mpeg2video", "-g", "90", "-bf", "2", "-b:v", "4M", "-flags", "+ilme+ildct", "-c:a", "mp2", "-ac", "2", "-b:a", "192k", "-output_ts_offset", "181.3", "-f", "vob"],
        &p,
    );
    p
}

fn first_frame_at(d: &mut VideoDecoder, t: f64) -> f64 {
    d.seek(t).unwrap();
    d.next_frame().unwrap().expect("フレームがありません").pts_secs
}

fn peak(p: &Path, stream: Option<usize>, t: f64) -> f32 {
    let mut r = AudioReader::open(p, stream, 48000, 2).unwrap();
    r.seek(t).unwrap();
    let mut v = Vec::new();
    r.read(12000, &mut v).unwrap();
    v.iter().fold(0f32, |m, x| m.max(x.abs()))
}

#[test]
fn long_gop_ps_seeks_to_the_target() {
    let d = dir("gop");
    let p = long_gop_ps(&d);
    let mut dec = VideoDecoder::open(&p, 320, 240).unwrap();
    let dur = 1.0 / dec.fps;
    // 前は 5 秒 → 6.0 秒、9 秒 → 12.0 秒のように次の GOP に着き、止めた位置の絵が出なかった
    for t in [5.0, 9.0, 2.0, 14.5, 0.0, 17.2] {
        let f = first_frame_at(&mut dec, t);
        assert!(f <= t + dur * 0.5 + 1e-6 && f >= t - dur, "目標 {t} で {f}");
    }
    // 音声も読める（前は MP2 のシークの後の壊れたパケットで読むのをやめていた）
    for t in [0.0, 5.0, 9.0, 14.5] {
        assert!(peak(&p, None, t) > 0.05, "音声が鳴りません: {t}");
    }
    // プレビューのカーソル: どの時刻でも絵が出る
    let mut cur = FrameCursor::new(VideoDecoder::open(&p, 320, 240).unwrap());
    for t in [9.0, 9.1, 3.0, 12.5] {
        let f = cur.frame_at(t).unwrap().expect("絵が出ません");
        assert!((f.pts_secs - t).abs() <= dur, "{t} → {}", f.pts_secs);
    }
}

/// 番組が 2 つ（MPEG-2 720x480 と AAC・MPEG-2 320x180 と AAC LATM）の TS。開始時刻は 40341 秒。
/// `cut` なら頭を切って、途中から録ったように（壊れたパケットで始まる）
fn two_program_ts(d: &Path, latm: bool, cut: bool) -> PathBuf {
    let p = d.join(if latm { "番組2つ_latm.ts" } else { "番組2つ.ts" });
    let mut a = vec![
        "-f", "lavfi", "-i", "testsrc2=s=720x480:r=30000/1001:d=12", "-f", "lavfi", "-i", "sine=f=440:r=48000:d=12", "-f", "lavfi", "-i", "testsrc=s=320x180:r=15000/1001:d=12", "-f", "lavfi", "-i",
        "sine=f=880:r=48000:d=12", "-map", "0:v", "-map", "1:a", "-map", "2:v", "-map", "3:a", "-c:v", "mpeg2video", "-g", "15", "-b:v:0", "4M", "-c:a", "aac", "-ac", "2",
    ];
    if latm {
        a.extend(["-mpegts_flags", "latm"]);
    }
    a.extend(["-program", "title=main:st=0:st=1", "-program", "title=one:st=2:st=3", "-output_ts_offset", "40341.5", "-f", "mpegts"]);
    ffmpeg(&a, &p);
    if cut {
        let b = std::fs::read(&p).unwrap();
        // TS のパケットの途中から（188 バイトの区切りからもずらす）
        std::fs::write(&p, &b[188 * 1500 + 77..]).unwrap();
    }
    p
}

#[test]
fn broadcast_ts_plays_audio_and_video() {
    let d = dir("ts");
    for latm in [false, true] {
        let p = two_program_ts(&d, latm, true);
        let info = lemonteavideo_media::probe::probe(&p).unwrap();
        assert_eq!(info.audio.len(), 2, "{latm}");
        assert!(info.duration.as_f64() > 10.0 && info.duration.as_f64() < 13.0, "{latm}: {:?}", info.duration);
        for a in &info.audio {
            for t in [0.5, 3.0, 8.0] {
                assert!(peak(&p, Some(a.stream_index as usize), t) > 0.05, "latm {latm} 音声 #{} {t} 秒が鳴りません", a.stream_index);
            }
        }
        let mut dec = VideoDecoder::open(&p, 320, 240).unwrap();
        let dur = 1.0 / dec.fps;
        for t in [3.0, 8.0, 1.0] {
            let f = first_frame_at(&mut dec, t);
            assert!((f - t).abs() <= dur, "latm {latm} 目標 {t} で {f}");
        }
        // 頭（デコードできる最初のフレームより前）でも、プレビューのカーソルは最初の絵を出す
        let mut cur = FrameCursor::new(VideoDecoder::open(&p, 320, 240).unwrap());
        assert!(cur.frame_at(0.0).unwrap().is_some(), "latm {latm}: 頭で絵が出ません");
        assert!(cur.frame_at(0.1).unwrap().is_some());
        assert_eq!(cur.seeks, 1, "頭の絵を出す間にシークし直さない");
    }
}

/// .ts はシークのたびにファイルとデコーダーを開き直す（激しいシークで状態が崩れ、映像が出ない・爆音になることがある。`fragile`）。
/// 遠く → 頭 → 遠く…と何度シークしても目標の絵・音が出る。開いたばかりのシークでは開き直さない
#[test]
fn ts_reopens_on_every_seek() {
    let d = dir("reopen");
    let p = two_program_ts(&d, false, true);
    let seeks = [10.0, 0.5, 8.0, 0.2, 11.0, 3.0, 0.0, 6.0];
    for gpu in [false, true] {
        let mut dec = if gpu { VideoDecoder::open_gpu_stream(&p, None, 320, 240, false, true, false).unwrap() } else { VideoDecoder::open(&p, 320, 240).unwrap() };
        let dur = 1.0 / dec.fps;
        for (i, t) in seeks.into_iter().enumerate() {
            let f = first_frame_at(&mut dec, t);
            // 頭はデコードできる最初のフレーム（頭を切った TS なので 0 より後ろ）
            assert!((f - t).abs() <= dur || (t < 1.0 && f < 1.0), "GPU {gpu} 目標 {t} で {f}");
            assert_eq!(dec.reopens, i as u32, "GPU {gpu}: 開いたばかりのシークでは開き直さず、そのあとは毎回開き直す");
        }
    }
    let mut r = AudioReader::open_layout(&p, None, 48000, "stereo", false).unwrap();
    for (i, t) in seeks.into_iter().enumerate() {
        r.seek(t).unwrap();
        // 1 秒読む: 頭を切った TS の最初の音声がどこから始まるかは、素材を作った FFmpeg の多重化の並びで変わる
        // (頭の 0.25 秒が無音のことがある)。音が出ることと、読んだ位置が合うことを確かめる
        let mut v: Vec<f32> = Vec::new();
        r.read(48000, &mut v).unwrap();
        let peak = v.iter().fold(0f32, |m, x| m.max(x.abs()));
        assert!(peak > 0.05 && peak < 1.5, "{t} 秒: {peak}");
        assert!((r.position() - t - 1.0).abs() < 1e-3, "{t} 秒: 位置 {}", r.position());
        assert_eq!(r.reopens, i as u32);
    }
    // .ts 以外は開き直さない
    let ps = long_gop_ps(&d);
    let mut dec = VideoDecoder::open(&ps, 320, 240).unwrap();
    first_frame_at(&mut dec, 5.0);
    first_frame_at(&mut dec, 1.0);
    assert_eq!(dec.reopens, 0);
}

#[test]
fn multiple_video_tracks_can_be_chosen() {
    let d = dir("tracks");
    let p = two_program_ts(&d, false, false);
    let tracks = lemonteavideo_media::probe::video_streams(&p).unwrap();
    assert_eq!(tracks.iter().map(|v| (v.width, v.height)).collect::<Vec<_>>(), vec![(720, 480), (320, 180)]);
    let second = tracks[1].stream_index;
    // 既定はいちばん良いもの
    assert_eq!(lemonteavideo_media::probe::probe(&p).unwrap().video.unwrap().width, 720);
    let info = lemonteavideo_media::probe::probe_stream(&p, Some(second as usize)).unwrap();
    assert_eq!((info.video.as_ref().unwrap().width, info.video.as_ref().unwrap().height), (320, 180));
    // 選んだトラックをデコードする
    let fx = SourceFx { video_stream: Some(second), ..Default::default() };
    assert!(!fx.is_identity() && !fx.changes_picture());
    let mut dec = VideoDecoder::open_fx(&p, 4096, 4096, OutFormat::Rgba, false, Some(&fx)).unwrap();
    assert_eq!((dec.width, dec.height), (320, 180));
    let f = dec.next_frame().unwrap().unwrap();
    assert_eq!((f.width, f.height), (320, 180));
    assert!((dec.fps - 15000.0 / 1001.0).abs() < 0.01, "{}", dec.fps);
    // 素材に登録すると、ほかの経路（プロキシ・サムネイル・書き出し）もそのトラックを読む
    let mut proj = lemonteavideo_core::Project::new("t", Default::default());
    let mut m = lemonteavideo_core::Media { id: "m1".into(), path: p.to_string_lossy().into_owned(), relative_path: None, home_path: None, fingerprint: None, info: Some(lemonteavideo_media::probe::probe(&p).unwrap()), proxy: None, folder: None, fx: None, vr: None, extra: Default::default() };
    m.info.as_mut().unwrap().audio.clear();
    proj.media.push(m);
    lemonteavideo_core::command::apply(&mut proj, &lemonteavideo_core::Command::SetMediaFx { media_id: "m1".into(), fx: fx.clone(), video: info.video.clone() }).unwrap();
    assert_eq!(proj.media[0].info.as_ref().unwrap().video.as_ref().unwrap().width, 320);
    assert_eq!(proj.media[0].video_out().unwrap().width, 320);
    // 違うトラックの情報は断る
    let bad = lemonteavideo_core::Command::SetMediaFx { media_id: "m1".into(), fx, video: Some(tracks[0].clone()) };
    assert!(lemonteavideo_core::command::apply(&mut proj, &bad).is_err());
    lemonteavideo_media::source_fx::sync_project(&proj);
    let mut dec = VideoDecoder::open(&p, 4096, 4096).unwrap();
    assert_eq!(dec.next_frame().unwrap().unwrap().width, 320);
    assert_eq!(lemonteavideo_media::probe::probe(&p).unwrap().video.unwrap().width, 320);
    let det = lemonteavideo_media::source_fx::detect(&p, 10, true).unwrap();
    assert_eq!((det.width, det.video_tracks), (320, 2));
    assert!(det.needs_review());
    lemonteavideo_media::source_fx::sync_project(&lemonteavideo_core::Project::new("t", Default::default()));
}

#[test]
fn ps_time_jumps_are_closed() {
    let d = dir("jump");
    // 赤 6 秒（時刻 100〜）と青 6 秒（時刻 200〜）の MPEG-PS をつなぐ: 106 秒の次が 200 秒に飛ぶ
    let part = |name: &str, color: &str, off: &str| {
        let p = d.join(name);
        ffmpeg(&["-f", "lavfi", "-i", &format!("color=c={color}:s=320x240:r=30000/1001:d=6"), "-f", "lavfi", "-i", "sine=f=440:r=48000:d=6", "-c:v", "mpeg2video", "-g", "15", "-c:a", "mp2", "-ac", "2", "-output_ts_offset", off, "-f", "vob"], &p);
        std::fs::read(p).unwrap()
    };
    let mut b = part("a.mpg", "red", "100");
    b.extend(part("b.mpg", "blue", "200"));
    let p = d.join("つないだ　素材.mpg");
    std::fs::write(&p, &b).unwrap();
    // FFmpeg の変換（プロキシと同じ経路）は飛びを詰める
    let conv = d.join("conv.mkv");
    ffmpeg(&["-i", p.to_str().unwrap(), "-c:v", "mpeg4", "-c:a", "pcm_s16le"], &conv);
    let conv_len = lemonteavideo_media::probe::probe(&conv).unwrap().duration.as_f64();
    let m = lemonteavideo_media::timemap::for_path(&p).expect("飛びを見つけていません");
    assert_eq!(m.jumps(), 1);
    let len = lemonteavideo_media::probe::probe(&p).unwrap().duration.as_f64();
    assert!((len - 12.0).abs() < 0.3, "長さ {len}");
    assert!((len - conv_len).abs() < 0.2, "変換したものの長さ {conv_len} と違う: {len}");
    // つないだ所の前後の色（赤の R・青の B）
    let mut dec = VideoDecoder::open(&p, 64, 48).unwrap();
    let mut color_at = |t: f64| {
        dec.seek(t).unwrap();
        let f = dec.next_frame().unwrap().unwrap();
        assert!((f.pts_secs - t).abs() < 0.05, "{t} → {}", f.pts_secs);
        (f.data[0], f.data[2])
    };
    for (t, red) in [(1.0, true), (5.5, true), (6.5, false), (11.0, false), (3.0, true), (8.0, false)] {
        let (r, b) = color_at(t);
        assert_eq!(r > 128 && b < 128, red, "{t} 秒: R {r} B {b}");
    }
    for t in [1.0, 5.5, 6.5, 11.0] {
        assert!(peak(&p, None, t) > 0.05, "{t} 秒の音声");
    }
    // 波形（頭から読む）もつないだ長さ
    let mut n = 0usize;
    lemonteavideo_media::audio::decode_mono(&p, None, 1000, 0.0, None, |s| {
        n += s.len();
        true
    })
    .unwrap();
    assert!((n as f64 / 1000.0 - 12.0).abs() < 0.3, "波形の長さ {}", n as f64 / 1000.0);
}

#[test]
fn all_video_tracks_are_listed_and_read() {
    let d = dir("alltracks");
    let p = two_program_ts(&d, false, false);
    let info = lemonteavideo_media::probe::probe(&p).unwrap();
    // 映像が 2 本: 一覧はファイルの並び、素材の映像トラックはいちばん良いもの
    assert_eq!(info.video_tracks.iter().map(|v| (v.width, v.height)).collect::<Vec<_>>(), vec![(720, 480), (320, 180)]);
    let (main, second) = (info.video_tracks[0].stream_index, info.video_tracks[1].stream_index);
    assert_eq!(info.video.as_ref().unwrap().stream_index, main);
    let mut m = lemonteavideo_core::Media { id: "m1".into(), path: p.to_string_lossy().into_owned(), relative_path: None, home_path: None, fingerprint: None, info: Some(info), proxy: None, folder: None, fx: None, vr: None, extra: Default::default() };
    // 置くのはファイルの並びのとおり（映像 1 がいちばん下）
    assert_eq!(m.placed_video_streams(), vec![Some(main), Some(second)]);
    assert_eq!((m.other_video_stream(Some(main)), m.other_video_stream(Some(second)), m.other_video_stream(Some(99))), (None, Some(second), None));
    assert_eq!(m.stream_out(Some(second)).map(|v| (v.width, v.height)), Some((320, 180)));
    // 1 本だけにすると素材の映像トラックだけ（絵は変えないのでプロキシの印も変わらない）
    m.fx = Some(SourceFx { one_video_track: true, ..Default::default() });
    assert_eq!(m.placed_video_streams(), vec![None]);
    assert_eq!(m.fx_signature(), None);
    // 映像トラックごとに同じ番組の音声（番組 2 本に 1 本ずつ）。1 本だけ置くときの音声は、素材の映像トラックの番組のもの
    let i = m.info.as_ref().unwrap();
    let (a0, a1) = (i.video_tracks[0].audio_streams.clone(), i.video_tracks[1].audio_streams.clone());
    assert!(a0.len() == 1 && a1.len() == 1 && a0 != a1, "{a0:?} {a1:?}");
    assert_eq!(i.video.as_ref().unwrap().audio_streams, a0);
    assert_eq!(m.placed_audio_streams(), vec![Some(a0[0])]);
    m.fx = None;
    assert_eq!(m.placed_audio_streams().len(), 2);
    // 処理の登録（`sync_project`）はほかのテストと共有なので使わない。登録がなくても、その映像トラックを処理せずに読む
    let fx = lemonteavideo_media::source_fx::lookup_stream(&p, Some(second)).unwrap();
    assert_eq!(fx.video_stream, Some(second));
    // 同じファイルの 2 本を別々に開ける（素材の映像トラックは今までどおり）
    let mut a = VideoDecoder::open(&p, 4096, 4096).unwrap();
    let mut b = VideoDecoder::open_stream(&p, Some(second), 4096, 4096, OutFormat::Rgba, false, false).unwrap();
    let mut g = VideoDecoder::open_gpu_stream(&p, Some(second), 4096, 4096, false, false, false).unwrap();
    assert_eq!(a.next_frame().unwrap().unwrap().width, 720);
    assert_eq!(b.next_frame().unwrap().unwrap().width, 320);
    assert_eq!(g.next_frame().unwrap().unwrap().width, 320);
    // シークしても別の映像トラックのフレーム
    let mut c = FrameCursor::new(VideoDecoder::open_stream(&p, Some(second), 4096, 4096, OutFormat::Rgba, false, false).unwrap());
    let f = c.frame_at(6.0).unwrap().unwrap();
    assert!((f.pts_secs - 6.0).abs() < 0.1 && f.width == 320, "{} {}", f.pts_secs, f.width);
}
