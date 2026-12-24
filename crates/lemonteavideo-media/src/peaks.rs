//! 音声の波形（タイムライン・同期調整の表示用）。
//!
//! 音声を 1 秒あたり `PEAK_RATE` 個の区間に分け、区間ごとの最大振幅（0〜255）を持つ。
//! 2.5 時間で約 900KB。計算は数十秒かかるので、結果を `%LOCALAPPDATA%\lemonteavideo\peaks` に保存して使い回す
//! （ファイルのパス・大きさ・更新時刻・音声トラックが同じなら再計算しない）。

use crate::{MediaError, Result, audio::decode_mono_scan};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

pub const PEAK_RATE: u32 = 100;
/// 解析に使うサンプルレート（波形の表示には十分。自動同期と同じ 8kHz。4kHz への変換は長いファイルの途中で失敗することがあった）
const DECODE_RATE: u32 = 8000;
const MAGIC: &[u8; 8] = b"MCPEAK02";

#[derive(Debug, Clone, PartialEq)]
pub struct Peaks {
    /// 1 秒あたりの区間数
    pub rate: u32,
    /// 区間ごとの最大振幅（0〜255）
    pub data: Vec<u8>,
}

impl Peaks {
    /// [t0, t1) 秒の最大振幅（0〜1）
    pub fn max_in(&self, t0: f64, t1: f64) -> f32 {
        let a = (t0 * self.rate as f64).floor().max(0.0) as usize;
        let b = ((t1 * self.rate as f64).ceil() as usize).max(a + 1).min(self.data.len());
        if a >= b {
            return 0.0;
        }
        self.data[a..b].iter().copied().max().unwrap_or(0) as f32 / 255.0
    }

    pub fn duration(&self) -> f64 {
        self.data.len() as f64 / self.rate as f64
    }
}

fn cache_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir).join("lemonteavideo").join("peaks")
}

fn cache_path(path: &Path, stream: Option<usize>) -> Option<PathBuf> {
    let md = std::fs::metadata(path).ok()?;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    path.to_string_lossy().hash(&mut h);
    md.len().hash(&mut h);
    md.modified().ok().map(|t| t.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0)).hash(&mut h);
    stream.hash(&mut h);
    Some(cache_dir().join(format!("{:016x}.peaks", h.finish())))
}

fn load_cache(p: &Path) -> Option<Peaks> {
    let b = std::fs::read(p).ok()?;
    if b.len() < 12 || &b[..8] != MAGIC {
        return None;
    }
    let rate = u32::from_le_bytes([b[8], b[9], b[10], b[11]]);
    Some(Peaks { rate, data: b[12..].to_vec() })
}

fn save_cache(p: &Path, pk: &Peaks) {
    let _ = std::fs::create_dir_all(p.parent().unwrap());
    let mut b = Vec::with_capacity(12 + pk.data.len());
    b.extend_from_slice(MAGIC);
    b.extend_from_slice(&pk.rate.to_le_bytes());
    b.extend_from_slice(&pk.data);
    let tmp = p.with_extension("tmp");
    if std::fs::write(&tmp, b).is_ok() {
        let _ = std::fs::rename(tmp, p);
    }
}

/// 保存済みの波形（なければ None。素材の中身は読まないので速い）
pub fn cached(path: &Path, stream: Option<usize>) -> Option<Peaks> {
    // LEMONTEAVIDEO_PEAKS_NOCACHE を設定すると保存済みの結果を使わない（調査用）
    if std::env::var_os("LEMONTEAVIDEO_PEAKS_NOCACHE").is_some() {
        return None;
    }
    let c = cache_path(path, stream)?;
    // 以前の内部名のフォルダに保存したものも読む（名前は同じ。古いフォルダは変えない）
    let olds = c.file_name().map(|n| crate::ffmpeg_exe::old_local_dirs("peaks").into_iter().map(|d| d.join(n)).collect::<Vec<_>>()).unwrap_or_default();
    std::iter::once(c).chain(olds).find_map(|p| load_cache(&p))
}

/// 波形を求める（保存済みならそれを使う）。`progress` には解析し終えた秒数を渡す。
/// HDD では同じドライブのファイルを読むほかの処理と順番に読む（`bulk_io::open_scan`）
pub fn peaks_of(path: &Path, stream: Option<usize>, cancel: &AtomicBool, progress: &mut dyn FnMut(f64)) -> Result<Peaks> {
    // 裏の仕事: 前面の計算（合成・プレビューのデコード）と別のコアに載せる
    let _cpu = crate::cpu::enter(crate::cpu::Work::Background);
    if let Some(pk) = cached(path, stream) {
        return Ok(pk);
    }
    let cache = cache_path(path, stream);
    let per_bin = (DECODE_RATE / PEAK_RATE) as usize;
    let mut data = Vec::new();
    let mut cur = 0f32;
    let mut k = 0usize;
    let mut n = 0usize;
    decode_mono_scan(path, stream, DECODE_RATE, 0.0, None, cancel, |s| {
        for &v in s {
            cur = cur.max(v.abs());
            k += 1;
            if k == per_bin {
                data.push((cur.min(1.0) * 255.0).round() as u8);
                cur = 0.0;
                k = 0;
            }
        }
        n += s.len();
        if n % (DECODE_RATE as usize * 30) < s.len() {
            progress(n as f64 / DECODE_RATE as f64);
        }
        !cancel.load(Ordering::Relaxed)
    })?;
    if cancel.load(Ordering::Relaxed) {
        return Err(MediaError::Other(tr!("中止しました").into()));
    }
    if k > 0 {
        data.push((cur.min(1.0) * 255.0).round() as u8);
    }
    let pk = Peaks { rate: PEAK_RATE, data };
    if let Some(c) = cache {
        save_cache(&c, &pk);
    }
    Ok(pk)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn max_in_ranges() {
        let pk = Peaks { rate: 100, data: (0..=255u8).collect() };
        assert!((pk.max_in(0.0, 0.01) - 0.0).abs() < 1e-6);
        assert!((pk.max_in(1.0, 1.5) - 149.0 / 255.0).abs() < 1e-6);
        assert!((pk.max_in(10.0, 11.0) - 0.0).abs() < 1e-6); // 範囲外
        assert!((pk.duration() - 2.56).abs() < 1e-9);
    }
}
