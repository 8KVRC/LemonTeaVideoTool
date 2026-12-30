//! lemonteavideo-mcp のライブラリ部分: ツールの中身 (`ops`) と、画面とのつなぎ (`link`。中身は lemonteavideo-link)。
//! 動画編集の画面 (lemonteavideo-editor) も使う。

pub mod animation;
pub mod ops;

pub use lemonteavideo_link::{link, process};
