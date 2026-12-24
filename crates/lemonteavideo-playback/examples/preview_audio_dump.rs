//! プレビューの音の確かめ: 音声エンジンと同じ読み方・混ぜ方で作った音を WAV（f32 ステレオ）に書き出す。
//! 元素材をそのまま読んだ音（リミッターなし）も書き、リミッターがどれだけ下げたかを出す。
//!
//! cargo run --release -p lemonteavideo-playback --example preview_audio_dump -- <読むファイル> <元素材> <開始秒> <長さ秒> <出力の名前の頭>
//!   <頭>_mono.wav    以前の高速編集のプレビュー（モノラルに混ぜる・モノラルのリミッター）
//!   <頭>_engine.wav  今の音声エンジン（`lemonteavideo_playback::audio::render_offline`）
//!   <頭>_ref.wav     元素材のステレオ（リミッターなし）

use std::io::Write;
use std::path::Path;

fn write_wav(path: &str, rate: u32, ch: u16, data: &[f32]) {
    let mut f = std::io::BufWriter::new(std::fs::File::create(path).unwrap());
    let bytes = (data.len() * 4) as u32;
    f.write_all(b"RIFF").unwrap();
    f.write_all(&(36 + bytes).to_le_bytes()).unwrap();
    f.write_all(b"WAVEfmt ").unwrap();
    f.write_all(&16u32.to_le_bytes()).unwrap();
    f.write_all(&3u16.to_le_bytes()).unwrap(); // IEEE float
    f.write_all(&ch.to_le_bytes()).unwrap();
    f.write_all(&rate.to_le_bytes()).unwrap();
    f.write_all(&(rate * ch as u32 * 4).to_le_bytes()).unwrap();
    f.write_all(&(ch * 4).to_le_bytes()).unwrap();
    f.write_all(&32u16.to_le_bytes()).unwrap();
    f.write_all(b"data").unwrap();
    f.write_all(&bytes.to_le_bytes()).unwrap();
    for v in data {
        f.write_all(&v.to_le_bytes()).unwrap();
    }
}

/// 下げた割合: 入力の大きさに対して出力が小さくなったサンプルの割合と、最大の下げ幅 (dB)
fn reduction(input: &[f32], output: &[f32]) -> (f64, f64) {
    let mut n = 0usize;
    let mut worst = 0.0f64;
    for (a, b) in input.iter().zip(output) {
        if a.abs() > 1e-6 && b.abs() < a.abs() * 0.9999 {
            n += 1;
            worst = worst.min(20.0 * (b.abs() as f64 / a.abs() as f64).log10());
        }
    }
    (n as f64 / input.len().max(1) as f64 * 100.0, worst)
}

fn peak_db(x: &[f32]) -> f64 {
    20.0 * (x.iter().fold(0.0f32, |m, v| m.max(v.abs())) as f64).max(1e-9).log10()
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    if a.len() < 6 {
        eprintln!("使い方: preview_audio_dump <読むファイル> <元素材> <開始秒> <長さ秒> <出力の名前の頭>");
        std::process::exit(2);
    }
    let (src, orig) = (Path::new(&a[1]), Path::new(&a[2]));
    let (start, dur): (f64, f64) = (a[3].parse().unwrap(), a[4].parse().unwrap());
    let head = &a[5];
    let sr = 48000u32;
    let lim_db = lemonteavideo_playback::audio::PREVIEW_PEAK_DB;

    // 以前の高速編集: モノラルに混ぜて読み、モノラルのリミッター
    let mut mono = Vec::new();
    lemonteavideo_media::audio::decode_mono(src, None, sr, start, Some(dur), |c| {
        mono.extend_from_slice(c);
        true
    })
    .unwrap();
    let before = mono.clone();
    let mut lim = lemonteavideo_render::limiter::Limiter::new(lim_db, sr, 0);
    for c in mono.chunks_mut(480) {
        lim.process_mono_in_place(c);
    }
    let (pct, worst) = reduction(&before, &mono);
    println!("以前 (モノラル): リミッター前のピーク {:.2} dBFS / 下げたサンプル {:.2}% / 最大の下げ幅 {:.1} dB", peak_db(&before), pct, worst);
    write_wav(&format!("{head}_mono.wav"), sr, 1, &mono);

    // 今の音声エンジン（オフラインで同じ処理）
    let (raw, out) = lemonteavideo_playback::audio::render_offline(src, None, sr, start, dur);
    let (pct, worst) = reduction(&raw, &out);
    println!("今の音声エンジン (ステレオ): リミッター前のピーク {:.2} dBFS / 下げたサンプル {:.2}% / 最大の下げ幅 {:.1} dB", peak_db(&raw), pct, worst);
    write_wav(&format!("{head}_engine.wav"), sr, 2, &out);

    // 元素材（ステレオ・リミッターなし）
    let mut r = lemonteavideo_media::audio_reader::AudioReader::open(orig, None, sr, 2).unwrap();
    r.seek(start).unwrap();
    let mut refs = Vec::new();
    r.read((dur * sr as f64).round() as usize, &mut refs).unwrap();
    println!("元素材 (ステレオ): ピーク {:.2} dBFS", peak_db(&refs));
    write_wav(&format!("{head}_ref.wav"), sr, 2, &refs);
}
