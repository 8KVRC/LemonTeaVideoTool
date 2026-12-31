//! プラグインのホストを確かめるための、試験用のプラグイン（この PC に CLAP・OpenFX のプラグインがないため）。
//! 同じ DLL が CLAP（`clap_entry`）・OpenFX（`OfxGetNumberOfPlugins` / `OfxGetPlugin`）・VST3（`GetPluginFactory`）を公開する。
//! 拡張子を `.clap` / `.ofx` / `.vst3` にした写しを読み込ませて使う（`tests` と自己テスト）。
//!
//! - 音声編集のホストの確かめ: 音源「Test Synth」（CLAP。`synth_clap`）・「Test Synth 3」（VST3）と、エフェクト「Test Echo 3」（VST3。`vst3_test`）。
//!   中身と画面は `tone`。使われ方の間違い（スレッドの役・バッファーの数など）は `tone::WRONG` に残る
//! - ARA2: 「Test Voice」（CLAP）・「Test Voice 3」（VST3）。クリップの音声をまるごと読んで、クリップごとの音量で鳴らす（`ara_test`）
//! - CLAP: 「試験用ゲイン」（値: ゲイン dB・反転。状態の保存と復元）と「試験用ディレイ」（64 サンプル遅らせ、遅れを 64 と答える）、
//!   多チャンネルの「Test Gain 5.1」（configurable-audio-ports・surround。並びを逆にする）と「Test Gain Configs」（audio-ports-config）
//! - OpenFX: 「試験用の反転」（filter。値: 量 0〜1・色 RGB。8 ビットと float）
//! - OpenFX（DLL には出さず、試験から登録するだけ）: 「試験用の色の管理」（Core の方式で直線の BT.2020 を頼み、明るさを掛ける）

// ほかの OS では、Windows でだけ使う部品が余る (docs/PORTING.md)
#![cfg_attr(not(windows), allow(dead_code))]

#[path = "../../lemonteavideo-plugin/src/ara_abi.rs"]
pub mod ara_abi;
#[path = "../../lemonteavideo-plugin/src/clap_abi.rs"]
pub mod clap_abi;
#[path = "../../lemonteavideo-plugin/src/ofx_abi.rs"]
pub mod ofx_abi;
#[path = "../../lemonteavideo-plugin/src/vst3_abi.rs"]
pub mod vst3_abi;

pub mod ara_test;
pub mod clap_test;
pub mod ofx_cm_test;
pub mod ofx_test;
pub mod synth_clap;
pub mod tone;
pub mod vst3_test;
