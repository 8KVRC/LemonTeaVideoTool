//! 外部プラグインのエフェクトの設定（クリップの `video_plugins` / `audio_plugins`、トラックの `audio_plugins`）。
//!
//! - `id` は「形式:プラグインの ID」（`ofx:` / `clap:` / `vst3:` / `ltv:`）。プラグインの読み込み・処理は `lemonteavideo-plugin`
//! - 値（`params`）はプラグインの単位の数値（鍵は OpenFX・LTV は値の名前、CLAP・VST3 は値の番号の 10 進）。文字の値は `text`
//! - キーフレーム（`keyframes`）は値ごと。時刻はクリップのキーフレームと同じく素材の中の時刻（トラックのエフェクトはタイムラインの時刻）
//! - プラグインがない PC で開いても、設定は消さずに残す（そのエフェクトは素通し）
//!
//! 設計は `docs/PLUGINS.md`

use crate::keyframe::{self, Keyframe};
use crate::time::Rational;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

fn yes() -> bool {
    true
}

fn is_true(b: &bool) -> bool {
    *b
}

/// 付けたエフェクトを見分ける番号（この起動の間だけ。保存しない）。写し（元に戻すの記録・並べ替え）では変わらず、読み込む・新しく付けると新しい番号になる。
/// 開いているプラグインの画面・値のグラフが、並びの順番でなくこの番号で相手を覚える。
/// 設定の中身ではないので、`PluginEffect` の比較では常に等しい（見分けるのは `same`）
#[derive(Clone, Copy)]
pub struct EffectUid(u64);

impl EffectUid {
    pub fn same(self, o: EffectUid) -> bool {
        self.0 == o.0
    }

    pub fn get(self) -> u64 {
        self.0
    }
}

impl Default for EffectUid {
    fn default() -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        EffectUid(NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
    }
}

impl PartialEq for EffectUid {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl std::fmt::Debug for EffectUid {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("_")
    }
}

/// 列を入れ替えるとき、番号を引き継ぐ: 書き直された列（AI・コマンドライン版からの JSON など）は番号が新しいので、
/// 同じ順番に同じプラグインがあり、その番号がほかで使われていなければ前の番号にする。同じ番号が 2 つあれば後の方を新しくする
pub fn keep_uids(old: &[PluginEffect], new: &mut [PluginEffect]) {
    for i in 0..new.len() {
        if new[..i].iter().any(|e| e.uid.same(new[i].uid)) {
            new[i].uid = EffectUid::default();
        }
        if let Some(o) = old.get(i)
            && o.id == new[i].id
            && !old.iter().any(|e| e.uid.same(new[i].uid))
            && !new.iter().any(|e| e.uid.same(o.uid))
        {
            new[i].uid = o.uid;
        }
    }
}

/// 1 つのプラグインのエフェクト
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct PluginEffect {
    /// 「形式:プラグインの ID」
    pub id: String,
    /// 付けたときのプラグインの名前（この PC にないときの表示用）
    #[serde(default)]
    pub name: String,
    /// オフにすると素通し（設定は残す）
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub enabled: bool,
    /// 数値の値（プラグインの単位）
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, f64>,
    /// 文字の値（OpenFX の String・LTV の文字・ファイルの場所）
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub text: BTreeMap<String, String>,
    /// 値ごとのキーフレーム
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub keyframes: BTreeMap<String, Vec<Keyframe>>,
    /// プラグインの状態（CLAP の state、VST3 の component / controller の state。base64）。開くときは状態 → 値の順に入れる
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    /// 音声のエフェクト: 3ch 以上（5.1 など）のタイムラインで、ステレオまでのプラグインをどのチャンネルに掛けるか。
    /// プラグインがタイムラインの並びに対応していれば、この設定によらず全部のチャンネルを渡す
    #[serde(default, skip_serializing_if = "PluginChannels::is_default")]
    pub channel_mode: PluginChannels,
    /// 見分ける番号（保存しない）
    #[serde(skip)]
    pub uid: EffectUid,
}

/// クリップの音声をまるごと読んで編集するプラグイン（ARA2）の、クリップ 1 つの編集（音声編集）
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct AraEdit {
    /// 中身の形式（プラグインの決めた ID）
    pub archive: String,
    /// どの素材の編集か（`AraData::source` と同じ形）
    pub source: String,
    /// 中身の中での名前（保存したときのクリップの ID。分けた・写したクリップでは、今の ID と違う）
    pub name: String,
    /// 中身（zlib で縮めて、base64 にしたもの）
    pub data: String,
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

/// ARA2 のプラグインが、素材を調べた結果（と、プラグイン全体の設定）
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct AraData {
    pub archive: String,
    /// 素材の ID（2 つ目からの音声なら「ID:番号」）。空なら、プラグイン全体の設定
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub source: String,
    /// 中身の中での名前
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// 調べた音声の中身の印（ファイルが書き換えられたら、調べ直してもらう）
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub stamp: String,
    pub data: String,
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

/// ステレオまでの音声のプラグインを 3ch 以上のタイムラインに掛ける方法（`PluginEffect::channel_mode`）
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default, Hash)]
#[serde(rename_all = "snake_case")]
pub enum PluginChannels {
    /// 前の L / R だけに掛ける（ほかのチャンネルはそのまま。遅れの分は合わせる）
    #[default]
    Front,
    /// 2ch ずつ（L/R・C/LFE・後ろ・横）に、同じ設定の別の実体で掛ける（余った 1ch はモノラルで）
    Pairs,
}

impl PluginChannels {
    pub const ALL: [PluginChannels; 2] = [PluginChannels::Front, PluginChannels::Pairs];

    pub fn is_default(&self) -> bool {
        *self == PluginChannels::Front
    }

    pub fn label(&self) -> &'static str {
        match self {
            PluginChannels::Front => tr!("前の L/R だけ"),
            PluginChannels::Pairs => tr!("2ch ずつ全部"),
        }
    }

    pub fn hint(&self) -> &'static str {
        match self {
            PluginChannels::Front => tr!("ステレオのプラグインを前の L/R だけに掛けます。ほかのチャンネル (C・LFE・後ろなど) はそのまま"),
            PluginChannels::Pairs => tr!("ステレオのプラグインを 2ch ずつ (L/R・C/LFE・後ろ・横) に、同じ設定で掛けます"),
        }
    }
}

impl PluginEffect {
    pub fn new(id: impl Into<String>, name: impl Into<String>) -> Self {
        PluginEffect { id: id.into(), name: name.into(), enabled: true, ..Default::default() }
    }

    /// 形式（`ofx` / `clap` / `vst3` / `ltv`）
    pub fn format(&self) -> &str {
        self.id.split_once(':').map(|(f, _)| f).unwrap_or("")
    }

    /// 時刻 `local`（秒。キーフレームの基準）の数値の値（キーフレームのある値は曲線の値）
    pub fn values_at(&self, local: f64) -> BTreeMap<String, f64> {
        let mut v = self.params.clone();
        for (k, keys) in &self.keyframes {
            if let Some(x) = keyframe::eval(keys, local) {
                v.insert(k.clone(), x);
            }
        }
        v
    }

    /// 値 `key` にキーフレームがあるか
    pub fn is_animated(&self, key: &str) -> bool {
        self.keyframes.get(key).is_some_and(|k| !k.is_empty())
    }

    /// 値を変える: キーフレームのある値は時刻 `at` にキーフレームを置き（あれば値を変え）、ない値は固定の値を変える
    pub fn set_value(&mut self, key: &str, at: Rational, v: f64) {
        match self.keyframes.get_mut(key) {
            Some(keys) if !keys.is_empty() => keyframe::upsert(keys, at, v),
            _ => {
                self.params.insert(key.to_string(), v);
            }
        }
    }

    /// 値 `key` のキーフレームを入れる・外す（入れるときは今の値で時刻 `at` に 1 つ打つ。外すときは `at` の値を固定の値に残す）。
    /// `default` はまだ触っていない値（`params` にない）の、プラグインの既定の値
    pub fn toggle_keyframes(&mut self, key: &str, at: Rational, default: f64) {
        let now = self.values_at(at.as_f64()).get(key).copied().unwrap_or(default);
        if self.is_animated(key) {
            self.keyframes.remove(key);
            self.params.insert(key.to_string(), now);
        } else {
            self.keyframes.insert(key.to_string(), vec![Keyframe::new(at, now)]);
        }
    }

    /// 範囲 [a, b] の外のキーフレームを消す（分割・トリムのあと。端には範囲の端の値を残す）
    pub fn trim_keyframes(&mut self, a: Rational, b: Rational) {
        for keys in self.keyframes.values_mut() {
            keyframe::trim(keys, a, b);
        }
    }
}

/// エフェクトの列のどれかが有効か
pub fn any_enabled(fx: &[PluginEffect]) -> bool {
    fx.iter().any(|e| e.enabled)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_follow_keyframes() {
        let mut e = PluginEffect::new("ofx:x.blur", "ぼかし");
        e.params.insert("radius".into(), 2.0);
        e.params.insert("amount".into(), 0.5);
        e.toggle_keyframes("radius", Rational::integer(0), 9.0);
        assert_eq!(e.keyframes["radius"][0].value, 2.0);
        // 触っていない値は、プラグインの既定の値で打つ
        e.toggle_keyframes("mix", Rational::integer(0), 0.75);
        assert_eq!(e.keyframes.remove("mix").unwrap()[0].value, 0.75);
        e.set_value("radius", Rational::integer(2), 6.0);
        let v = e.values_at(1.0);
        assert!((v["radius"] - 4.0).abs() < 1e-9, "{v:?}");
        assert_eq!(v["amount"], 0.5);
        // キーフレームを外すと、その時刻の値を固定の値に残す
        e.toggle_keyframes("radius", Rational::integer(1), 9.0);
        assert!(!e.is_animated("radius"));
        assert!((e.params["radius"] - 4.0).abs() < 1e-9);
        // 保存の形: 既定の値は書かない
        let s = serde_json::to_string(&PluginEffect::new("clap:a", "A")).unwrap();
        assert_eq!(s, r#"{"id":"clap:a","name":"A"}"#);
        let back: PluginEffect = serde_json::from_str(&s).unwrap();
        assert!(back.enabled);
    }
}
