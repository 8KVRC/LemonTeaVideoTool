//! 再生エンジン（プレイヤー・高速編集共通）: 映像デコードスレッドと音声出力。

// ほかの OS では、Windows でだけ使う部品が余る (docs/PORTING.md)
#![cfg_attr(any(not(windows), ltv_legacy), allow(dead_code))]

#[macro_use]
extern crate lemonteavideo_i18n;

pub mod audio;
pub mod clock;
pub mod input;
pub mod output;
pub mod speaker;
pub mod timeline;
pub mod turns;
pub mod video;
mod volume;

/// 別スレッドの処理が新しい結果を出したときに呼ぶもの（画面に描き直しを頼む。何もしていない間は描き直さないため）
pub type Waker = std::sync::Arc<dyn Fn() + Send + Sync>;
