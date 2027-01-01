//! lemonteavideo のコア: プロジェクトモデル・時間・編集コマンド・ファイル入出力。
//! FFmpeg や GPU には依存しない（CLI・MCP・GUI から共通に使う）。

#[macro_use]
extern crate lemonteavideo_i18n;

pub mod about;
pub mod animation;
pub mod chapters;
pub mod collab;
pub mod color;
pub mod command;
pub mod copy;
pub mod dirs;
pub mod edition;
pub mod effects;
pub mod grade;
mod history;
mod nested;
pub mod io;
pub mod keyframe;
pub mod lengths;
pub mod lyrics;
pub mod html;
pub mod name;
pub mod plugin;
pub mod project;
pub mod relink;
pub mod script;
pub mod sizes;
pub mod song_film;
pub mod source;
#[doc(hidden)]
pub mod testsupport;
pub mod text_looks;
pub mod text_parts;
pub mod time;
pub mod transcript;
pub mod unknown;
pub mod vr;

pub use animation::Animation;
pub use command::{Command, Editor};
pub use effects::{BlendMode, EffectKind, VideoEffect};
pub use keyframe::{Interp, Keyframe};
pub use plugin::{AraData, AraEdit, EffectUid, PluginChannels, PluginEffect};
pub use project::*;
pub use source::{Crop, Deinterlace, FieldOrder, QualityMethod, Scan, SourceFx, Turn};
pub use time::Rational;

pub fn written_by() -> String {
    format!("LemonTea Video Tool {}", env!("CARGO_PKG_VERSION"))
}
