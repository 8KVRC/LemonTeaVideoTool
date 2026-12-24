//! プラグインのホストを確かめるための、試験用のプラグイン（この PC に CLAP・OpenFX のプラグインがないため）。
//! 同じ DLL が CLAP（`clap_entry`）と OpenFX（`OfxGetNumberOfPlugins` / `OfxGetPlugin`）の両方を公開する。
//! 拡張子を `.clap` / `.ofx` にした写しを読み込ませて使う（`tests` と自己テスト）。
//!
//! - CLAP: 「試験用ゲイン」（値: ゲイン dB・反転。状態の保存と復元）と「試験用ディレイ」（64 サンプル遅らせ、遅れを 64 と答える）、
//!   多チャンネルの「Test Gain 5.1」（configurable-audio-ports・surround。並びを逆にする）と「Test Gain Configs」（audio-ports-config）
//! - OpenFX: 「試験用の反転」（filter。値: 量 0〜1・色 RGB。8 ビットと float）
//! - OpenFX（DLL には出さず、試験から登録するだけ）: 「試験用の色の管理」（Core の方式で直線の BT.2020 を頼み、明るさを掛ける）

#[path = "../../lemonteavideo-plugin/src/clap_abi.rs"]
pub mod clap_abi;
#[path = "../../lemonteavideo-plugin/src/ofx_abi.rs"]
pub mod ofx_abi;

pub mod clap_test;
pub mod ofx_cm_test;
pub mod ofx_test;
