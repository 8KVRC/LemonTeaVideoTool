//! 画面を出さずに、曲を音にする（`lemonteavideo-daw.exe --render 曲.ltvsong 出力.wv`）。動画編集が、作曲プロジェクトを素材として読むときに使う。
//! 進み具合は標準出力に `progress 0.25` の形で、だめだった理由は標準エラーに出す。

use lemonteavideo_media::ffmpeg_exe;
use lemonteavideo_song::io;
use lemonteavideo_plugin::gm;
use lemonteavideo_sound::bank::Bank;
use lemonteavideo_sound::export::{self, Depth, File, Format, Job, Output};
use lemonteavideo_sound::render::{Span, Target};
use lemonteavideo_sound::tags;
use std::io::Write;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

pub fn render(song: &Path, out: &Path) -> i32 {
    match run(song, out) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}

fn run(path: &Path, out: &Path) -> Result<(), String> {
    let song = Arc::new(io::load(path)?);
    let gm = gm::chosen(crate::setting(gm::KEY, |v| v.as_str().map(String::from)).as_deref());
    let bank = Bank::new(song.settings.sample_rate, song.settings.audio_processing, gm);
    let _guard = bank.guard();
    // 中の計算と同じ精度のまま渡す（WavPack は 32-bit float まで）
    let wav = out.extension().is_some_and(|e| e.eq_ignore_ascii_case("wav"));
    let output = Output { depth: Some(if wav { Depth::Float64 } else { Depth::Float32 }), dither: Some(false), ..Output::new(if wav { Format::Wav } else { Format::Wavpack }) };
    let span = Span::of(&song, None);
    if span.len == 0 {
        return Err(tr!("曲が空です").into());
    }
    let job = Job { song: &song, bank: &bank, ffmpeg: &ffmpeg_exe::find(), span, files: vec![File { target: Target::Master, output, path: out.to_path_buf() }], tags: tags::of(&song, ""), cover: None };
    let mut last = -1;
    export::run(&job, &AtomicBool::new(false), &mut |p| {
        let k = (p * 100.0) as i32;
        if k != last {
            last = k;
            println!("progress {p:.3}");
            let _ = std::io::stdout().flush();
        }
    })?;
    Ok(())
}
