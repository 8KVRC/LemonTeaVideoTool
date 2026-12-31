//! 音声編集（作曲とミックス）の、曲のデータと編集。音も画面も出さない。設計は `docs/DAW.md`。
//!
//! - `time`: 拍・小節・秒の行き来（テンポ・拍子）
//! - `theory`: 音名・音階・コード・進行
//! - `model`: 曲・トラック・クリップ・音符・ミキサーの設定
//! - `edit`: 編集コマンドと取り消し（画面・AI・コマンドライン版が、同じものを使う）
//! - `io`: 保存（`.ltvsong`）
//! - `midi`: MIDI ファイル
//! - `sing`: 歌の、音単位の編集のまとめて直す部品（音程をそろえる・ハモリなど）
//! - `slicer`: 動画・音声を切り分けて、音符で鳴らす音源の設定
//! - `film`: スライサーで鳴らした音符から、映像の並びを作る

#[macro_use]
extern crate lemonteavideo_i18n;

pub mod aim;
pub mod backing;
pub mod beat;
pub mod edit;
pub mod film;
pub mod harmonize;
pub mod harmony;
pub mod io;
pub mod karaoke;
pub mod limits;
pub mod midi;
pub mod model;
pub mod place;
pub mod score;
pub mod sing;
pub mod singers;
pub mod slicer;
pub mod takes;
pub mod theory;
pub mod theory_names;
pub mod time;
pub mod transpose;

pub use edit::{Editor, Op, Outcome};
pub use model::*;
pub use slicer::{Slice, Slicer};
pub use theory::{Chord, Scale, Tonality};
pub use time::{Meter, TICKS, Tempo, Tick, TimeMap, beats, to_beats};

pub type Result<T> = std::result::Result<T, String>;
