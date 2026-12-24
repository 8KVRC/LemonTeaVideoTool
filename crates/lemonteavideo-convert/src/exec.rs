//! 変換の実行。ffmpeg の引数をそのまま実行する。
//!
//! 音声に `-c:a aac_at`（CoreAudio AAC。Mac 版の ffmpeg と同じ書き方）があるときは、Windows の ffmpeg では使えないので:
//! 1. その音声を ffmpeg で PCM (f32) に取り出す → 2. CoreAudio で AAC (ADTS) にする →
//! 3. 元の引数の、その音声の入力を ADTS に差し替えて `-c copy` でまとめる（先頭の遅延は `-itsoffset`、
//!    MP4 / MOV / M4A は末尾の余りも `elst` で切る）。
//!
//! 32K の映像は ffmpeg.exe が `-c copy` で書けないので、映像はこのアプリの中で写す (`run_big`。音声の変換などは、先に ffmpeg.exe で別のファイルに作る)。
//!
//! 3 段階にできるのは、音声を `-map 0:番号` で指定していて、音声の加工（`-af` など）や切り出し（`-ss` など）がないとき。

use lemonteavideo_media::big_copy;
use lemonteavideo_media::coreaudio_aac as ca;
use lemonteavideo_media::cut::{self, StreamKind};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

/// ffmpeg を `-progress` 付きで実行する
fn ffmpeg(exe: &Path, args: &[String], total: f64, cancel: &AtomicBool, progress: &mut dyn FnMut(f64)) -> Result<(), String> {
    let mut a = args.to_vec();
    a.splice(0..0, ["-progress", "pipe:1", "-nostats"].map(String::from));
    lemonteavideo_media::proxy::run(exe, &a, total.max(0.001), cancel, progress)
}

/// 引数の中で、`-c:a` / `-c:a:N` の値が `codec` の出力音声の番号（`-c:a` なら全部 = None）
fn audio_codec_slots(args: &[String], codec: &str) -> Vec<Option<usize>> {
    args.windows(2)
        .filter(|w| w[1] == codec)
        .filter_map(|w| match w[0].as_str() {
            "-c:a" | "-codec:a" | "-acodec" => Some(None),
            k => k.strip_prefix("-c:a:").or_else(|| k.strip_prefix("-codec:a:")).and_then(|n| n.parse().ok()).map(Some),
        })
        .collect()
}

/// 1 つの出力を作る。`args` は `{入力}` / `{出力}` を埋めたもの。`fdk` は libfdk_aac が入っているときの、使う ffmpeg
pub fn run(exe: &Path, fdk: Option<&Path>, input: &Path, output: &Path, args: &[String], total: f64, cancel: &AtomicBool, progress: &mut dyn FnMut(f64)) -> Result<(), String> {
    if let Some(b) = big_copy::big_video(input) {
        if let Some(job) = big_job(args, b.stream) {
            let r = run_big(exe, fdk, input, output, &job, total, cancel, progress);
            if r.is_err() {
                let _ = std::fs::remove_file(output);
            }
            return r;
        }
    }
    let exe = if audio_codec_slots(args, "libfdk_aac").is_empty() { exe } else { fdk.ok_or(tr!("使っている ffmpeg に libfdk_aac が入っていません"))? };
    let r = if audio_codec_slots(args, "aac_at").is_empty() { ffmpeg(exe, args, total, cancel, progress) } else { run_coreaudio(exe, input, output, args, total, cancel, progress) };
    if r.is_err() {
        let _ = std::fs::remove_file(output);
    }
    r
}

/// 大きすぎる映像 (ストリーム `big`) を写す変換の分け方
#[derive(Debug, PartialEq)]
struct BigJob {
    /// 出力の並び。true が映像、false が残り (`rest` の出力の順)
    order: Vec<bool>,
    big: usize,
    /// 映像のほかを作る ffmpeg の引数 (出力の場所は最後。映像だけなら None)
    rest: Option<Vec<String>>,
    faststart: bool,
}

/// `-map 0:番号` で大きすぎる映像を選び、`-c copy` で写す引数を、映像と残りに分ける。映像を変換する・`-map` のない引数なら None
fn big_job(args: &[String], big: usize) -> Option<BigJob> {
    let me = format!("0:{big}");
    let copies = args.windows(2).any(|w| w[0] == "-c" && w[1] == "copy") || args.windows(2).any(|w| (w[0] == "-c:v" || w[0] == "-vcodec") && w[1] == "copy");
    let changes = args.windows(2).any(|w| (w[0].starts_with("-c:v") || w[0] == "-vcodec") && w[1] != "copy") || args.iter().any(|a| ["-vf", "-filter:v", "-filter_complex", "-ss", "-to", "-t"].contains(&a.as_str()));
    let maps: Vec<usize> = args.iter().enumerate().filter(|(_, a)| *a == "-map").map(|(i, _)| i).collect();
    if !copies || changes || maps.iter().filter(|&&i| args.get(i + 1) == Some(&me)).count() != 1 {
        return None;
    }
    let order: Vec<bool> = maps.iter().map(|&i| args.get(i + 1) == Some(&me)).collect();
    let faststart = args.iter().any(|a| a.contains("faststart"));
    let at = order.iter().position(|v| *v)?;
    let rest = (order.len() > 1).then(|| {
        let mut a = args.to_vec();
        a.drain(maps[at]..maps[at] + 2);
        // 出力の番号で書いた映像の印は外す
        if let Some(i) = a.iter().position(|x| *x == format!("-tag:{at}")) {
            a.drain(i..i + 2);
        }
        a
    });
    Some(BigJob { order, big, rest, faststart })
}

/// 大きすぎる映像はこのアプリの中で写し、残り (音声・字幕) は先に ffmpeg で作っておいて一緒にまとめる
fn run_big(exe: &Path, fdk: Option<&Path>, input: &Path, output: &Path, job: &BigJob, total: f64, cancel: &AtomicBool, progress: &mut dyn FnMut(f64)) -> Result<(), String> {
    let src = |p: &Path| big_copy::Input { path: p.to_path_buf(), start: 0.0, end: None };
    let opts = big_copy::Options { make_zero: false, faststart: job.faststart };
    let Some(rest) = &job.rest else {
        return big_copy::copy(&[src(input)], &[(0, job.big)], output, opts, cancel, progress).map_err(|e| e.to_string());
    };
    // 途中のファイルは出力の隣の専用のフォルダに置く (終わったら・失敗したら消す)
    let work = cut::WorkDir::beside(output).map_err(|e| tf!("途中のファイルを置けません: {e}"))?;
    let aux = work.file(&format!("rest.{}", output.extension().and_then(|e| e.to_str()).unwrap_or("mkv")));
    let mut a = rest.clone();
    match a.last_mut() {
        Some(last) if Path::new(last.as_str()) == output => *last = aux.to_string_lossy().into_owned(),
        _ => return Err(tr!("書き出す引数の並びが想定と違います").into()),
    }
    run(exe, fdk, input, &aux, &a, total, cancel, &mut |p| progress(p * 0.5))?;
    let made = big_copy::all_streams(&aux).map_err(|e| e.to_string())?;
    let mut left = made.iter();
    let order: Vec<(usize, usize)> = job.order.iter().filter_map(|v| if *v { Some((0, job.big)) } else { left.next().map(|s| (1, *s)) }).collect();
    big_copy::copy(&[src(input), src(&aux)], &order, output, opts, cancel, &mut |p| progress(0.5 + p * 0.5)).map_err(|e| e.to_string())
}

fn run_coreaudio(exe: &Path, input: &Path, output: &Path, args: &[String], total: f64, cancel: &AtomicBool, progress: &mut dyn FnMut(f64)) -> Result<(), String> {
    if !ca::available() {
        return Err(tr!("CoreAudio AAC が見つかりません (AAC のエンコーダーを変えてください)").into());
    }
    for bad in ["-af", "-filter:a", "-filter_complex", "-lavfi", "-ss", "-t", "-to", "-ar", "-ac"] {
        if args.iter().any(|a| a == bad) {
            return Err(tf!("CoreAudio AAC (aac_at) と {bad} は一緒に使えません (音声は -map 0:番号 で選び、加工はしないでください)"));
        }
    }
    if args.iter().filter(|a| *a == "-i").count() != 1 {
        return Err(tr!("CoreAudio AAC (aac_at) を使うときは、入力を 1 つにしてください").into());
    }
    let streams = cut::streams(input).map_err(|e| e.to_string())?;
    let slots = audio_codec_slots(args, "aac_at");
    let all = slots.contains(&None);
    // 出力のストリームの順番（-map 0:N）。音声だけ数えて、出力の音声の番号を付ける
    let maps: Vec<(usize, usize)> = args.windows(2).enumerate().filter(|(_, w)| w[0] == "-map").filter_map(|(i, w)| w[1].strip_prefix("0:").and_then(|n| n.parse().ok()).map(|n| (i + 1, n))).collect();
    if maps.is_empty() {
        return Err(tr!("CoreAudio AAC (aac_at) を使うときは、ストリームを -map 0:番号 で指定してください").into());
    }
    let mut targets = Vec::new(); // (引数の中の -map の値の位置, 入力のストリーム, 出力の音声の番号)
    let mut a_out = 0;
    for (pos, idx) in &maps {
        let s = streams.iter().find(|s| s.index == *idx).ok_or_else(|| tf!("ストリーム 0:{idx} がありません"))?;
        if s.kind == StreamKind::Audio {
            if all || slots.contains(&Some(a_out)) {
                targets.push((*pos, s.clone(), a_out));
            }
            a_out += 1;
        }
    }
    let steps = targets.len() as f64 + 1.0;
    let tmp_base = std::env::temp_dir().join(format!("lemonteavideo-convert-{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0)));
    let mut tmps: Vec<PathBuf> = Vec::new();
    let result = (|| {
        let mut encoded = Vec::new();
        for (k, (_, s, n)) in targets.iter().enumerate() {
            // 1. PCM (f32) に取り出す。CoreAudio AAC は 2 チャンネル・48kHz まで
            let ch = s.channels.clamp(1, 2);
            let rate = match s.sample_rate {
                r @ (8000 | 11025 | 12000 | 16000 | 22050 | 24000 | 32000 | 44100 | 48000) => r,
                _ => 48000,
            };
            let pcm = tmp_base.with_extension(format!("{k}.f32"));
            let aac = tmp_base.with_extension(format!("{k}.aac"));
            tmps.extend([pcm.clone(), aac.clone()]);
            let a: Vec<String> = ["-hide_banner", "-y", "-i"]
                .map(String::from)
                .into_iter()
                .chain([input.to_string_lossy().into_owned(), "-map".into(), format!("0:{}", s.index), "-ac".into(), ch.to_string(), "-ar".into(), rate.to_string(), "-f".into(), "f32le".into(), pcm.to_string_lossy().into_owned()])
                .collect();
            let base = k as f64;
            ffmpeg(exe, &a, total, cancel, &mut |p| progress((base + p * 0.8) / steps))?;
            // 2. CoreAudio で AAC (ADTS) に
            let e = ca::encode_f32_file(&pcm, rate, ch, &ca::Settings::from_args(args, Some(*n))?, &aac, Some(cancel))?;
            let _ = std::fs::remove_file(&pcm);
            encoded.push((aac, e, rate));
        }
        // 3. 差し替えてまとめる
        let mut a: Vec<String> = args.to_vec();
        for (j, (pos, _, n)) in targets.iter().enumerate() {
            a[*pos] = format!("{}:0", j + 1);
            for key in [format!("-c:a:{n}"), format!("-codec:a:{n}")] {
                if let Some(i) = a.iter().position(|x| *x == key) {
                    a[i + 1] = "copy".into();
                }
            }
            if let Some(i) = a.iter().position(|x| *x == format!("-b:a:{n}")) {
                a.drain(i..i + 2);
            }
        }
        for key in ["-c:a", "-codec:a", "-acodec"] {
            if let Some(i) = a.iter().position(|x| x == key).filter(|i| a.get(i + 1).is_some_and(|v| v == "aac_at")) {
                a[i + 1] = "copy".into();
            }
        }
        // ffmpeg の AAC・aac_at 用の指定は外す（コピーには使わない）
        let mut i = 0;
        while i < a.len() {
            let per_stream = a[i].starts_with("-q:a:") || ca::is_aac_at_option(&a[i]);
            if (per_stream || ["-b:a", "-aac_coder", "-q:a", "-profile:a"].contains(&a[i].as_str())) && i + 1 < a.len() {
                a.drain(i..i + 2);
            } else {
                i += 1;
            }
        }
        let at = a.iter().position(|x| x == "-i").unwrap() + 2;
        let mut ins = Vec::new();
        for (aac, e, rate) in &encoded {
            ins.extend(["-itsoffset".to_string(), format!("-{:.6}", e.priming as f64 / *rate as f64), "-f".into(), "aac".into(), "-i".into(), aac.to_string_lossy().into_owned()]);
        }
        a.splice(at..at, ins);
        // MP4 / MOV / M4A は末尾をサンプル単位で切れるよう、ムービーのタイムスケールを音声に合わせる（全部同じ周波数のときだけ）
        let mp4 = output.extension().and_then(|e| e.to_str()).is_some_and(|e| ["mp4", "mov", "m4a", "m4v"].contains(&e.to_ascii_lowercase().as_str()));
        let same_rate = encoded.iter().all(|x| x.2 == encoded[0].2);
        let only_converted_audio = streams.iter().filter(|s| s.kind == StreamKind::Audio && maps.iter().any(|m| m.1 == s.index)).count() == encoded.len();
        let trim = mp4 && same_rate && only_converted_audio && encoded.iter().all(|x| x.1.samples == encoded[0].1.samples);
        if trim {
            let out = a.pop().unwrap();
            a.extend(["-movie_timescale".to_string(), encoded[0].2.to_string(), out]);
        }
        let base = targets.len() as f64;
        ffmpeg(exe, &a, total, cancel, &mut |p| progress((base + p) / steps))?;
        if trim {
            ca::trim_mp4_audio(output, encoded[0].1.samples).map_err(|e| tf!("音声の長さの調整: {e}"))?;
        }
        Ok(())
    })();
    for t in tmps {
        let _ = std::fs::remove_file(t);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 32K の映像を写す引数を、映像と残りに分ける。映像を変換する引数は分けない
    #[test]
    fn big_video_is_split_from_the_rest() {
        let v = |s: &str| -> Vec<String> { s.split(' ').map(String::from).collect() };
        let a = v("-y -i in.mkv -map 0:0 -map 0:1 -c copy -tag:0 hvc1 -c:a:0 aac -movflags +faststart out.mp4");
        assert_eq!(big_job(&a, 0), Some(BigJob { order: vec![true, false], big: 0, rest: Some(v("-y -i in.mkv -map 0:1 -c copy -c:a:0 aac -movflags +faststart out.mp4")), faststart: true }));
        assert_eq!(big_job(&v("-i in.mkv -map 0:0 -c copy out.mkv"), 0), Some(BigJob { order: vec![true], big: 0, rest: None, faststart: false }));
        assert_eq!(big_job(&v("-i in.mkv -map 0:1 -c copy out.mka"), 0), None);
        assert_eq!(big_job(&v("-i in.mkv -map 0:0 -c copy -c:v hevc_nvenc out.mkv"), 0), None);
    }

    #[test]
    fn slots_and_bitrate() {
        let a: Vec<String> = ["-c", "copy", "-c:a:1", "aac_at", "-b:a:1", "256k", "-c:a", "aac_at"].map(String::from).to_vec();
        assert_eq!(audio_codec_slots(&a, "aac_at"), vec![Some(1), None]);
        let b = |n| ca::Settings::from_args(&a, Some(n)).unwrap().bitrate;
        assert_eq!(b(1), 256_000);
        assert_eq!(b(0), 320_000);
        // モード・品質も CoreAudio に渡す（Mac 版の ffmpeg と同じ書き方）
        let v: Vec<String> = ["-c:a", "aac_at", "-q:a:1", "4", "-aac_at_quality", "1"].map(String::from).to_vec();
        let s = ca::Settings::from_args(&v, Some(1)).unwrap();
        assert_eq!((s.mode, s.vbr_q, s.quality), (ca::Mode::Vbr, 4, 1));
    }
}
