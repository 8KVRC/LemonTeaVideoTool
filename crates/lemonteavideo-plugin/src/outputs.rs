//! 音声の出力のプラグイン（LTV）の一覧と、デバイスの設定の書き方。

use crate::{Kind, PluginInfo, Result, ltv, registry};

/// 出力先の設定の値（`ltv:<プラグインの ID>|<出力先の ID>`）
pub fn device(plugin_id: &str, device: &str) -> String {
    format!("{plugin_id}|{device}")
}

/// 設定の値を（プラグインの ID, 出力先の ID）に
pub fn parse(s: &str) -> Option<(String, String)> {
    let (p, d) = s.split_once('|')?;
    p.starts_with("ltv:").then(|| (p.to_string(), d.to_string()))
}

/// 使える出力のプラグインと、その出力の方式の名前（プラグインが決めたもの。環境設定の「出力の方式」に並べる）
pub fn methods() -> Vec<(PluginInfo, String)> {
    let name = |p: &PluginInfo| ltv::output_name(&p.path, p.id.trim_start_matches("ltv:")).unwrap_or_else(|_| p.name.clone());
    registry::catalog().loadable(Kind::AudioOutput).into_iter().map(|p| { let n = name(&p); (p, n) }).collect()
}

/// 使える出力のプラグインと、その出力先（一覧を作れなかったプラグインはエラーの文）
pub fn list() -> Vec<(PluginInfo, Result<Vec<ltv::AudioDevice>>)> {
    registry::catalog().loadable(Kind::AudioOutput).into_iter().map(|p| { let d = ltv::list_devices(&p.path, p.id.trim_start_matches("ltv:")); (p, d) }).collect()
}
