//! 透過付きの素材のプロキシ（アルファマット方式）。
//!
//! 透過付きの素材の形式（ProRes 4444・PNG・アニメーションなど）は GPU でデコードできないものが多く、GPU で読める H.265 には
//! 透明を入れられない。そこで、色と透明（アルファマット: 白 = 不透明、黒 = 透明の白黒の映像）を、別々の H.265 のファイルにする。
//! どちらも GPU でデコードでき、読むときに 1 枚の RGBA に戻す（`Matte::apply`）。
//!
//! - 色と音声は普通のプロキシ `<名前>_Proxy.mkv`、マットは隣の `<名前>_Proxy.alpha.mkv`（映像だけ。`io::alpha_matte_path`。
//!   名前の規則は OBS のプラグイン Alpha Recorder と同じ）
//! - 色はアルファを掛けたもの（プリマルチプライド）。縮小と圧縮のときに、透明な所に隠れている色が縁ににじまない。
//!   透明な所は黒になるので、ほかのソフトで開いても普通のプロキシと同じに見える。読むときにアルファで割って戻す
//! - マットはリミテッドレンジの輝度（16 = 透明、235 = 不透明）
//! - 色のファイルのタグ `ALPHA_TAG` で見分ける。タグのないファイルは、隣に `.alpha` のファイルがあっても 1 枚に重ねない
//!   （Alpha Recorder の録画は別々の素材として読み、グループにまとめるときにトラックマットにする。`Command::CreateGroup`）

use crate::video::{RgbaFrame, VideoDecoder};
use crate::Result;
use ffmpeg_next as ff;
use lemonteavideo_core::ProxyAlpha;
use std::path::{Path, PathBuf};

/// アルファマットのあるプロキシの色のファイルに書くタグと、その値（色の持ち方）
pub const ALPHA_TAG: &str = "LEMONTEAVIDEO_PROXY_ALPHA";
pub const ALPHA_KIND: &str = "premultiplied";

/// 開いた `path` がアルファマットのあるプロキシなら、マットのファイル（タグがない・ファイルがなければ None）
pub(crate) fn file_of(ictx: &ff::format::context::Input, path: &Path) -> Option<PathBuf> {
    (ictx.metadata().get(ALPHA_TAG) == Some(ALPHA_KIND)).then(|| lemonteavideo_core::io::alpha_matte_path(path)).filter(|p| p.is_file())
}

/// プロキシの、透明の情報の持ち方（なければ・読めなければ None）
pub fn alpha_of_proxy(path: &Path) -> Option<ProxyAlpha> {
    crate::init();
    if ff::format::input(path).ok().is_some_and(|i| file_of(&i, path).is_some()) {
        return Some(ProxyAlpha::Matte);
    }
    has_alpha(path).then_some(ProxyAlpha::Embedded)
}

/// 映像が透過付きか（アルファのある形式か、アルファマットのあるプロキシ）。読めなければ false
pub fn has_alpha(path: &Path) -> bool {
    crate::probe::probe(path).is_ok_and(|i| i.video.is_some_and(|v| v.alpha.is_some()))
}

/// アルファマットのデコーダーと、読んだマット
pub(crate) struct Matte {
    /// 色と同じ大きさの Yuv420p（輝度だけを使う）
    dec: Box<VideoDecoder>,
    /// 今のフレームのマット
    cur: Option<RgbaFrame>,
    /// 読んだが、色のフレームがまだ追いついていないもの
    next: Option<RgbaFrame>,
}

impl Matte {
    pub fn new(dec: VideoDecoder) -> Matte {
        Matte { dec: Box::new(dec), cur: None, next: None }
    }

    pub fn seek(&mut self, secs: f64) -> Result<()> {
        (self.cur, self.next) = (None, None);
        self.dec.seek(secs)
    }

    /// 色のフレーム `f`（RGBA か RGBA 16 ビット）に、同じ時刻のマットのアルファを入れ、色をストレートアルファに戻す
    pub fn apply(&mut self, f: &mut RgbaFrame) -> Result<()> {
        let half = self.dec.frame_dur() * 0.5;
        // 色と同じ時刻のマットまで進める（同じ ffmpeg.exe で同時に作るので、時刻は同じ）
        while self.cur.as_ref().is_none_or(|c| c.pts_secs + half < f.pts_secs) {
            let Some(n) = self.next.take().map_or_else(|| self.dec.next_frame(), |n| Ok(Some(n)))? else { break };
            if n.pts_secs > f.pts_secs + half && self.cur.is_some() {
                self.next = Some(n);
                break;
            }
            self.cur = Some(n);
        }
        let Some(m) = &self.cur else { return Ok(()) };
        let n = f.width as usize * f.height as usize;
        if (m.width, m.height) != (f.width, f.height) || m.data.len() < n {
            return Err(crate::MediaError::Other(tr!("アルファマットの大きさが映像と合いません").into()));
        }
        if f.format.is_deep() { merge16(&mut f.data, &m.data[..n]) } else { merge8(&mut f.data, &m.data[..n]) }
        Ok(())
    }
}

/// マットの輝度（リミテッド）→ アルファ（0〜255）。圧縮のノイズで透明な所がうっすら見えたり、不透明な所が透けたりしないように、
/// 端のごく近くは 0 と 255 にそろえる
fn alpha_of(y: u8) -> u8 {
    match ((y as f32 - 16.0) * 255.0 / 219.0).round() {
        a if a <= 2.0 => 0,
        a if a >= 253.0 => 255,
        a => a as u8,
    }
}

fn merge8(rgba: &mut [u8], y: &[u8]) {
    // アルファごとの、割る数の逆数（16 ビットの小数）
    let table: [(u8, u32); 256] = std::array::from_fn(|y| {
        let a = alpha_of(y as u8);
        (a, (255u32 << 16) / (a as u32).max(1))
    });
    for (p, y) in rgba.chunks_exact_mut(4).zip(y) {
        match table[*y as usize] {
            (255, _) => p[3] = 255,
            (0, _) => p.fill(0),
            (a, k) => {
                for c in &mut p[..3] {
                    *c = ((*c as u32 * k + (1 << 15)) >> 16).min(255) as u8;
                }
                p[3] = a;
            }
        }
    }
}

fn merge16(rgba: &mut [u8], y: &[u8]) {
    for (p, y) in rgba.chunks_exact_mut(8).zip(y) {
        match alpha_of(*y) {
            255 => p[6..8].fill(255),
            0 => p.fill(0),
            a => {
                for c in p[..6].chunks_exact_mut(2) {
                    let v = u16::from_le_bytes([c[0], c[1]]) as u32 * 255 / a as u32;
                    c.copy_from_slice(&(v.min(65535) as u16).to_le_bytes());
                }
                p[6..8].copy_from_slice(&(a as u16 * 257).to_le_bytes());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merges_and_unpremultiplies() {
        assert_eq!([0, 16, 18, 234, 235, 255].map(alpha_of), [0, 0, 0, 255, 255, 255]);
        // 半透明（輝度 126 → 128）: アルファを掛けた色 64 は 128 に戻る。割って 255 を超えるものは 255
        let mut p = vec![64, 0, 200, 255, 10, 20, 30, 255, 90, 80, 70, 255];
        merge8(&mut p, &[126, 16, 235]);
        assert_eq!(p, [128, 0, 255, 128, 0, 0, 0, 0, 90, 80, 70, 255]);
        let mut q: Vec<u8> = [64u16 * 257, 0, 65535, 65535].iter().flat_map(|v| v.to_le_bytes()).collect();
        merge16(&mut q, &[126]);
        let q: Vec<u16> = q.chunks(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        assert!(q[0].abs_diff(128 * 257) < 300, "{q:?}");
        assert_eq!(q[1..], [0, 65535, 128 * 257]);
    }
}
