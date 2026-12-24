//! 音声が複数あるファイルを高速編集のプレビューと同じように混ぜたとき、-1 dBFS のリミッターがどれだけ効くかを出す。
//! 以前の経路（音声ごとにモノラルにして足し、モノラルのリミッター）と今の経路（ステレオで足し、ステレオのリミッター）を比べる。
//!
//! cargo run --release -p lemonteavideo-playback --example preview_mix_check -- <ファイル> <開始秒> <長さ秒> <ストリーム番号>...

use lemonteavideo_render::limiter::Limiter;
use std::path::Path;

/// (下げたサンプルの割合 %, 1 dB 以上下げた割合 %, 最大の下げ幅 dB, 下げ幅の平均 dB（下げた所だけ）)
fn reduction(input: &[f32], output: &[f32]) -> (f64, f64, f64, f64) {
    let (mut n, mut n1, mut worst, mut sum) = (0usize, 0usize, 0.0f64, 0.0f64);
    for (a, b) in input.iter().zip(output) {
        if a.abs() > 1e-4 && b.abs() < a.abs() * 0.9999 {
            let db = 20.0 * (b.abs() as f64 / a.abs() as f64).log10();
            n += 1;
            if db < -1.0 {
                n1 += 1;
            }
            worst = worst.min(db);
            sum += db;
        }
    }
    let len = input.len().max(1) as f64;
    (n as f64 / len * 100.0, n1 as f64 / len * 100.0, worst, if n > 0 { sum / n as f64 } else { 0.0 })
}

fn peak_db(x: &[f32]) -> f64 {
    20.0 * (x.iter().fold(0.0f32, |m, v| m.max(v.abs())) as f64).max(1e-9).log10()
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let path = Path::new(&a[1]);
    let (start, dur): (f64, f64) = (a[2].parse().unwrap(), a[3].parse().unwrap());
    let streams: Vec<usize> = a[4..].iter().map(|s| s.parse().unwrap()).collect();
    let sr = 48000u32;
    let th = lemonteavideo_playback::audio::PREVIEW_PEAK_DB;
    let n = (dur * sr as f64).round() as usize;

    // 以前: 音声ごとにモノラルで読んで足す
    let mut mono = vec![0.0f32; n];
    for &s in &streams {
        let mut k = 0;
        lemonteavideo_media::audio::decode_mono(path, Some(s), sr, start, Some(dur), |c| {
            for v in c {
                if k < n {
                    mono[k] += v;
                    k += 1;
                }
            }
            true
        })
        .unwrap();
        println!("  ストリーム {s} まで足したピーク (モノラル) {:.2} dBFS", peak_db(&mono));
    }
    let before = mono.clone();
    let mut l = Limiter::new(th, sr, 0);
    for c in mono.chunks_mut(480) {
        l.process_mono_in_place(c);
    }
    let (p, p1, w, avg) = reduction(&before, &mono);
    println!("以前 (モノラルで足す): 足したピーク {:.2} dBFS / 下げたサンプル {p:.2}% (1 dB 以上 {p1:.2}%) / 最大 {w:.1} dB / 平均 {avg:.2} dB", peak_db(&before));

    // 今: ステレオで足す
    let mut st = vec![0.0f32; n * 2];
    for &s in &streams {
        let (raw, _) = lemonteavideo_playback::audio::render_offline(path, Some(s), sr, start, dur);
        st.iter_mut().zip(raw).for_each(|(m, v)| *m += v);
    }
    let before = st.clone();
    let mut l = Limiter::new(th, sr, 0);
    for c in st.chunks_mut(960) {
        l.process_in_place(c);
    }
    let (p, p1, w, avg) = reduction(&before, &st);
    println!("今 (ステレオで足す): 足したピーク {:.2} dBFS / 下げたサンプル {p:.2}% (1 dB 以上 {p1:.2}%) / 最大 {w:.1} dB / 平均 {avg:.2} dB", peak_db(&before));
}
