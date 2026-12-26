//! エンコードプリセット。中身は「変換」と共通なので、media の `presets` にある。ここは、大きな絵をタイルに分けて書く書き出しの分だけ。

pub use lemonteavideo_media::presets::*;

/// `lemonteavideo_media::presets::ensure_encoder` と同じ。GPU のエンコーダーの上限を超える大きさは、タイルに分けて書くときの大きさで確かめる
pub fn ensure_encoder(ffmpeg: &std::path::Path, args: &[String], w: u32, h: u32, pix_fmt: &str) -> (Vec<String>, Option<String>) {
    ensure_encoder_tiled(ffmpeg, args, w, h, pix_fmt, &crate::export_tile_grid)
}
