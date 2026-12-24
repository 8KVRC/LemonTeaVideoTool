//! 激しいシークで壊れやすい素材（放送の録画の MPEG-TS）を、読み込み直す合図。
//!
//! .ts はシークを繰り返すと、デコーダーの状態が崩れて映像が出なくなったり、音声がとても大きな値（爆音）になったりすることがある
//! （遠くへシークしてから頭に戻して再生する、など。再現の条件はまだ分からない）。壊れたまま使い続けないよう、
//! 再生を始めるとき（`reset`。`TimelineAudio::set_playing`）に、開いている .ts のデコーダー・音声の読み込みを捨てて開き直す
//! （合成の `Sources`・ミキサーが `generation` を見る）。シークのたびにも開き直す（`VideoDecoder::seek`・`AudioReader::seek`）。音声は読んだ値もたしかめ、壊れた値なら鳴らさずに開き直す（`broken_audio`）

use crate::sample::Sample;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

static GENERATION: AtomicU64 = AtomicU64::new(0);

/// 激しいシークで壊れやすい形式か（MPEG-TS: .ts・.m2ts・.mts・.m2t・.tts・.trp）
pub fn is_fragile(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "ts" | "m2ts" | "mts" | "m2t" | "tts" | "trp"))
}

/// シークできない形式か（PS1 の STR・RoQ など。FFmpeg のデマルチプレクサーにシークがない）。ファイルを開いて頭へのシークを試す。
/// 結果はファイルごとに覚える。シークできない素材は、シークのたびに開き直して頭から目標まで読み進める
/// （`VideoDecoder::seek`・`AudioReader::seek`。短い素材が多いので、それで足りる）
pub fn unseekable(path: &Path) -> bool {
    use std::collections::HashMap;
    use std::sync::Mutex;
    static CACHE: Mutex<Option<HashMap<std::path::PathBuf, bool>>> = Mutex::new(None);
    if let Some(v) = CACHE.lock().unwrap().get_or_insert_with(HashMap::new).get(path) {
        return *v;
    }
    crate::init();
    let v = match ffmpeg_next::format::input(path) {
        Ok(mut ictx) => {
            let ts = unsafe { (*ictx.as_ptr()).start_time }.max(0);
            ictx.seek(ts, ..ts).is_err()
        }
        Err(_) => false,
    };
    CACHE.lock().unwrap().get_or_insert_with(HashMap::new).insert(path.to_path_buf(), v);
    v
}

/// 壊れやすい形式の、開いているデコーダー・音声の読み込みを開き直させる（次に使うときに開き直す）
pub fn reset() {
    GENERATION.fetch_add(1, Ordering::AcqRel);
}

/// `reset` の回数（変わったら開き直す）
pub fn generation() -> u64 {
    GENERATION.load(Ordering::Acquire)
}

/// 素材から読んだ音（ゲインを掛ける前）が壊れているか: 数でない値か、+18 dBFS（8 倍）を超える値がある。
/// デコーダーが出す音がここまで大きくなることはないので、デコーダーの状態が崩れたとみなす
pub fn broken_audio<S: Sample>(v: &[S]) -> bool {
    v.iter().any(|x| {
        let f = x.to_f64();
        !f.is_finite() || f.abs() > 8.0
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fragile_formats() {
        assert!(is_fragile(Path::new(r"Z:\録画\a.ts")));
        assert!(is_fragile(Path::new("b.M2TS")));
        assert!(is_fragile(Path::new("c.mts")));
        assert!(!is_fragile(Path::new("d.mp4")));
        assert!(!is_fragile(Path::new("e.mpg")));
        assert!(!is_fragile(Path::new("ts")));
    }

    #[test]
    fn broken_values() {
        assert!(!broken_audio(&[0.5f32, -1.0, 1.2]));
        assert!(broken_audio(&[0.5f32, 1000.0]));
        assert!(broken_audio(&[f32::NAN]));
        assert!(broken_audio(&[f64::INFINITY]));
        assert!(!broken_audio::<f64>(&[]));
    }

    #[test]
    fn reset_moves_generation() {
        let g = generation();
        reset();
        assert!(generation() > g);
    }
}
