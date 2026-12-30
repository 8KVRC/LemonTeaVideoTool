//! 音単位の編集: 歌など、1 度に 1 音の素材の高さを調べて（`pitch`）、1 音ずつに分け（`split`）、変えた値のとおりに作り直す（`make`）。
//! つかんでいる音を鳴らし続けるのは `hold`。

pub mod hold;
pub mod make;
pub mod pitch;
pub mod split;

pub use hold::{Hold, Holding};
pub use make::{Study, make};
pub use pitch::{Curve, STEP};
