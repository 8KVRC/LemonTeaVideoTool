//! シークとフレームの時刻の確認: cargo run --release -p lemonteavideo-media --example seek_check -- <file> [時刻 ...] [--fx bwdif|bob|off] [--cpu]
//!
//! 開始時刻が 0 でない素材（MPEG-PS・地デジの .ts など）で、指定の時刻にシークして最初に出るフレームの時刻を表示する。
//! 音声も同じ時刻から少し読み、音が出ているか（最大値）を表示する
use lemonteavideo_core::source::{Deinterlace, SourceFx};
use lemonteavideo_media::video::{OutFormat, VideoDecoder};
use std::path::Path;

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let p = Path::new(&a[0]);
    let mut times = Vec::new();
    let mut fx: Option<SourceFx> = None;
    let mut cpu = false;
    let mut i = 1;
    while i < a.len() {
        match a[i].as_str() {
            "--fx" => {
                i += 1;
                let d = match a[i].as_str() {
                    "bwdif" => Deinterlace::Quality,
                    "bob" => Deinterlace::Bob,
                    _ => Deinterlace::Off,
                };
                fx = Some(SourceFx { deinterlace: d, ..Default::default() });
            }
            "--cpu" => cpu = true,
            t => times.push(t.parse::<f64>().unwrap()),
        }
        i += 1;
    }
    if times.is_empty() {
        times = vec![0.0, 10.0, 60.0, 5.0];
    }
    let info = lemonteavideo_media::probe::probe(p).unwrap();
    println!("長さ {:.3} 秒 / 映像 {:?} / 音声 {} 本", info.duration.as_f64(), info.video.as_ref().map(|v| (v.stream_index, v.width, v.height, &v.codec)), info.audio.len());
    for au in &info.audio {
        println!("  音声 #{} {} {}ch {}Hz", au.stream_index, au.codec, au.channels, au.sample_rate);
    }
    let t0 = std::time::Instant::now();
    let mut d = if fx.is_some() {
        VideoDecoder::open_fx(p, 640, 360, OutFormat::Rgba, false, fx.as_ref()).unwrap()
    } else if cpu {
        VideoDecoder::open(p, 640, 360).unwrap()
    } else {
        VideoDecoder::open_hw(p, 640, 360, OutFormat::Rgba, false).unwrap()
    };
    println!("経路 {} / 出力 {:?} / fps {:.3}", d.hw_label(), d.output_size(), d.fps);
    for &t in &times {
        let s = std::time::Instant::now();
        match d.seek(t) {
            Ok(()) => {}
            Err(e) => {
                println!("{t:>8.3}: シーク失敗 {e}");
                continue;
            }
        }
        match d.next_frame() {
            Ok(Some(f)) => {
                let mean = f.data.iter().step_by(4).map(|&v| v as u64).sum::<u64>() / (f.data.len() as u64 / 4).max(1);
                println!("{t:>8.3}: フレーム {:.3} ({} ms, R の平均 {mean})", f.pts_secs, s.elapsed().as_millis());
            }
            Ok(None) => println!("{t:>8.3}: 終わり ({} ms)", s.elapsed().as_millis()),
            Err(e) => println!("{t:>8.3}: 失敗 {e}"),
        }
    }
    println!("映像 {} ms", t0.elapsed().as_millis());
    for au in &info.audio {
        for &t in &times {
            let r = lemonteavideo_media::audio_reader::AudioReader::open(p, Some(au.stream_index as usize), 48000, 2).and_then(|mut r| {
                r.seek(t)?;
                let mut v = Vec::new();
                r.read(24000, &mut v)?;
                Ok(v)
            });
            match r {
                Ok(v) => {
                    let peak = v.iter().fold(0f32, |m, x| m.max(x.abs()));
                    println!("音声 #{} {t:>8.3}: {} サンプル 最大 {peak:.3}", au.stream_index, v.len());
                }
                Err(e) => println!("音声 #{} {t:>8.3}: 失敗 {e}", au.stream_index),
            }
        }
    }
}
