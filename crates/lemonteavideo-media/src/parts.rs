//! 映像を短く区切って、いくつも同時に作り、つなぐ。
//!
//! Cinepak と Sorenson Video の、ffmpeg のエンコーダーは、CPU のコアを 1 つしか使えない (2K の Cinepak は、1 コマに 3 秒かかる)。
//! どちらも、キーフレームで区切れば前後と関係なく作れるので、コマの並びを短い組に分け、組ごとに ffmpeg を動かす。
//! 別のプロセスにするのは、エンコーダーが落ちても、このアプリを巻き込まないため (Sorenson Video は、大きな絵で落ちることがある)。

use lemonteavideo_core::Rational;
use crate::proxy;
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, mpsc};

/// この作り方をするエンコーダー
pub const ENCODERS: [&str; 2] = ["cinepak", "svq1"];
/// 1 組のコマの数 (短い動画では、同時に作る数に合わせて、ここまで減らす)
const MOST: u64 = 30;
const LEAST: u64 = 10;
/// 作り終えるのを待つ組が使う、メモリの上限
const MEMORY: u64 = 2_000_000_000;

fn frame_bytes((w, h): (u32, u32)) -> u64 {
    w as u64 * h as u64 * 3 / 2
}

/// (1 組のコマの数, 同時に作る数)
fn shape(frames: u64, size: (u32, u32)) -> (u64, usize) {
    // 画面の操作が重くならないように、少し空けておく
    let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
    let lanes = (cores * 3 / 4).max(1).min((MEMORY / (frame_bytes(size) * MOST).max(1)).max(1) as usize);
    // 組の数は、同時に作る数の 2 倍より多く (最後に数組だけが残って待つ時間を減らす)
    ((frames / (lanes as u64 * 2)).clamp(LEAST, MOST), lanes)
}

/// 試しに作るときのコマの数: 1 組を全部作れば、大きさがいちばんよく分かる。1 コマに何秒もかかるもの (大きな Cinepak) は、12 秒ほどで済む数だけ
pub fn trial((w, h): (u32, u32), cinepak: bool) -> u64 {
    if cinepak { ((12.0 / (1.3e-6 * w as f64 * h as f64)) as u64).clamp(4, MOST) } else { MOST }
}

/// 1 組を作る。`data` は圧縮しないコマ (yuv420p) の並び
#[allow(clippy::too_many_arguments)]
pub fn part(exe: &Path, size: (u32, u32), fps: Rational, encoder: &[String], rgb: Option<&str>, data: Vec<u8>, out: &Path, cancel: &AtomicBool) -> Result<(), String> {
    let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<String>>();
    let mut a = s(&["-hide_banner", "-y", "-progress", "pipe:1", "-nostats", "-f", "rawvideo", "-pix_fmt", "yuv420p", "-s", &format!("{}x{}", size.0, size.1), "-r", &format!("{}/{}", fps.num(), fps.den()), "-i", "pipe:0"]);
    if let Some(m) = rgb {
        a.extend(s(&["-vf", &format!("scale=in_color_matrix={m}:in_range=tv:flags=lanczos{},format=rgb24", crate::codecs::EXACT)]));
    }
    a.extend(encoder.iter().cloned());
    a.extend(s(&["-threads", "1", &out.to_string_lossy()]));
    let feed: proxy::Feeder = Box::new(move |mut w, _| w.write_all(&data).map_err(|e| e.to_string()));
    proxy::run_on_fed(exe, &a, 1.0, None, cancel, &mut |_| {}, Some(feed))
}

/// 1 つずつ作るときの、何倍の速さになるか (見込みの計算用。どのコアも使っているときは、1 つあたりは遅くなる)
pub fn speedup(frames: u64, size: (u32, u32)) -> f64 {
    let (len, lanes) = shape(frames, size);
    (frames.div_ceil(len).min(lanes as u64) as f64 * 0.6).max(1.0)
}

/// `next` から圧縮しないコマ (yuv420p) を受け取って、`encoder` (`-c:v` からの引数) で作り、`made` (MOV) につなぐ。`frames` は、だいたいのコマの数。
/// `rgb` は、エンコーダーが受け取るのが RGB のときの、元の色の行列
#[allow(clippy::too_many_arguments)]
pub fn encode(exe: &Path, next: &mut dyn FnMut(&mut [u8]) -> std::io::Result<bool>, size: (u32, u32), fps: Rational, encoder: &[String], rgb: Option<&str>, frames: u64, made: &Path, cancel: &AtomicBool, on_frame: &mut dyn FnMut(u64)) -> Result<(), String> {
    let dir = made.parent().unwrap_or(Path::new("."));
    let (len, lanes) = shape(frames, size);
    let one = frame_bytes(size) as usize;
    let rate = format!("{}/{}", fps.num(), fps.den());
    let name = |i: usize| format!("part_{i:06}.mkv");
    let part = |i: usize, data: Vec<u8>| part(exe, size, fps, encoder, rgb, data, &dir.join(name(i)), cancel);
    let (made_frames, failed) = (AtomicU64::new(0), Mutex::new(None::<String>));
    let count = std::thread::scope(|s| -> Result<usize, String> {
        // 空いた所から 1 組ずつ受け取る。待ち行列は作らない (メモリを使いすぎない)
        let (tx, rx) = mpsc::sync_channel::<(usize, Vec<u8>)>(0);
        let rx = std::sync::Arc::new(Mutex::new(rx));
        let workers: Vec<_> = (0..lanes)
            .map(|_| {
                let rx = rx.clone();
                let (part, made_frames, failed) = (&part, &made_frames, &failed);
                s.spawn(move || {
                    while let Ok((i, data)) = { let r = rx.lock().unwrap().recv(); r } {
                        let n = (data.len() / one) as u64;
                        match part(i, data) {
                            Ok(()) => { made_frames.fetch_add(n, Ordering::Relaxed); }
                            Err(e) => { failed.lock().unwrap().get_or_insert(e); }
                        }
                    }
                })
            })
            .collect();
        drop(rx);
        let bad = || cancel.load(Ordering::Relaxed) || failed.lock().unwrap().is_some();
        let (mut count, mut end) = (0, false);
        while !end && !bad() {
            let mut data = vec![0u8; one * len as usize];
            let mut n = 0;
            while n < len as usize {
                if !next(&mut data[n * one..(n + 1) * one]).map_err(|e| e.to_string())? {
                    end = true;
                    break;
                }
                n += 1;
            }
            data.truncate(n * one);
            if n > 0 {
                // 全部の組が作業中なら、空くまで待つ (その間も、進み具合を伝える)
                let mut job = Some((count, data));
                while let Some(j) = job.take() {
                    match tx.try_send(j) {
                        Ok(()) => count += 1,
                        Err(mpsc::TrySendError::Full(j)) if !bad() => {
                            job = Some(j);
                            on_frame(made_frames.load(Ordering::Relaxed));
                            std::thread::sleep(std::time::Duration::from_millis(5));
                        }
                        Err(_) => break,
                    }
                }
            }
        }
        drop(tx);
        while workers.iter().any(|w| !w.is_finished()) {
            on_frame(made_frames.load(Ordering::Relaxed));
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        on_frame(made_frames.load(Ordering::Relaxed));
        Ok(count)
    })?;
    if cancel.load(Ordering::Relaxed) {
        return Err(tr!("中止しました").into());
    }
    if let Some(e) = failed.into_inner().unwrap() {
        return Err(e);
    }
    // つなぐ。時刻は、組ごとの長さを足すとずれていくので、何コマ目かから付け直す。単位も 1 コマの長さにする (MKV の 1/1000 秒のままだと、
    // AVI には「1 秒 1000 コマ」と書かれ、MOV ではコマの間隔が不ぞろいになる)
    let list = dir.join("parts.txt");
    std::fs::write(&list, (0..count).map(|i| format!("file '{}'\n", name(i))).collect::<String>()).map_err(|e| tf!("途中のファイルを置けません: {e}"))?;
    let (list, made) = (list.to_string_lossy(), made.to_string_lossy());
    let ts = format!("setts=ts=N:duration=1:time_base={}/{}", fps.den(), fps.num());
    let a = ["-hide_banner", "-y", "-progress", "pipe:1", "-nostats", "-f", "concat", "-safe", "0", "-i", &list, "-map", "0:v:0", "-c", "copy", "-bsf:v", &ts, "-r", &rate, &made].map(String::from);
    proxy::run(exe, &a, 1.0, cancel, &mut |_| {})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_into_parts() {
        // 長い動画は 30 コマずつ。大きい絵では、メモリの分だけ減らす
        let (len, lanes) = shape(36_000, (1920, 1080));
        assert!(len == MOST && lanes >= 1 && lanes as u64 * len * frame_bytes((1920, 1080)) <= MEMORY);
        assert_eq!(shape(36_000, (7680, 4320)).1, 1);
        // 短い動画は、同時に作る数に合わせて短く
        let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
        assert!(shape(60, (320, 240)).0 == LEAST || cores < 4, "{:?}", shape(60, (320, 240)));
        assert!(speedup(5, (320, 240)) == 1.0 && speedup(36_000, (320, 240)) >= speedup(100, (320, 240)));
    }
}
