//! 版の違い: 本体 (Windows 11) と、古い Windows 向けの版 (`ltv_legacy`。docs/LEGACY.md)。
//!
//! 既定値と、画面に出さない機能は、ここだけで決める。使う側は `cfg` を書かずに、この値を見る。
//! `ltv_legacy` は `legacy` フォルダのワークスペースで組むときだけ付くので、本体の値は変わらない

/// 古い Windows 向けの版か
pub const LEGACY: bool = cfg!(ltv_legacy);

/// 新しいプロジェクトの解像度とフレームレート (古い Windows 向けの版は、その頃のテレビと同じ 4:3 の 480)
pub const NEW_SIZE: (u32, u32) = if LEGACY { (640, 480) } else { (3840, 2160) };
pub const NEW_FPS: i64 = 60;

/// 設定と作業用のデータを置くフォルダを、本体と分けるための、親のフォルダ。同じ PC で両方を動かしても、設定を取り合わない
pub const DATA_PARENT: Option<&str> = if LEGACY { Some("lemonteavideo-legacy") } else { None };

/// 入っている機能 (画面に出すか)
pub const TRANSCRIBE: bool = !LEGACY;
pub const AI_CONTROL: bool = !LEGACY;
pub const PLUGINS: bool = !LEGACY;
/// 音声編集と録音 (古い Windows 向けの版にも入っている。外して組むときのために残す)
pub const AUDIO_EDITOR: bool = true;
pub const UPDATE_CHECK: bool = !LEGACY;
/// 書き出しの主な形式 (master・動画サイト向け) を H.265 にする。CPU だけの版では重すぎるので、H.264 に (H.265 も、master の種類とカスタムで選べる)
pub const HEVC: bool = !LEGACY;
/// 画像を WebP・JPEG XL にする (同じく、エンコーダーがない)
pub const WEBP_JXL: bool = !LEGACY;
/// GPU での合成・デコード・書き出し
pub const GPU: bool = !LEGACY;
/// 排他モードと、音のドライバーを動かす別のプログラム
pub const EXCLUSIVE_AUDIO: bool = !LEGACY;
