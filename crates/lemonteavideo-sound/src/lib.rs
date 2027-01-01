//! 音声編集（作曲とミックス）の音。画面は出さない。設計は `docs/DAW.md`。
//!
//! トラック・エフェクト・バス・マスターの間を流れる音と、読み込んだ波形は、曲の設定で選んだ 32 ビットか 64 ビットの float で持つ（`Float`）。
//! フィルターや音量の動きなど、部品の中の途中の計算は、どちらでも 64 ビット float。

#[macro_use]
extern crate lemonteavideo_i18n;

pub mod ai;
pub mod ai_plugs;
pub mod align;
pub mod ara;
pub mod bank;
pub mod clips;
pub mod engine;
pub mod event;
pub mod export;
pub mod far;
pub mod level;
mod ftz;
pub mod fx;
pub mod pcm;
pub mod plug;
pub mod render;
pub mod sheet;
pub mod sing;
pub mod sampler;
pub mod slicer;
pub mod src;
pub mod stretch;
pub mod synth;
pub mod tags;
pub mod team;
pub mod listen;
pub mod tempo;

/// 音のサンプルの型（32 ビットか 64 ビットの float。曲の設定の「音声の内部処理」）
pub use lemonteavideo_media::sample::Sample as Float;

pub type Result<T> = std::result::Result<T, String>;
