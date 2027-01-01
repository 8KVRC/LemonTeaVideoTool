//! 画面の言語の設定（全機能で共通）。
//!
//! - 設定ファイルの `language`（"auto" か `Lang::code`）。既定は `auto` で、OS の表示言語に合わせる（対応していない言語は英語）
//! - どの機能も起動したらすぐに `load` で読む（窓の名前・エラーの文にも使うので、画面を作る前に）
//! - 訳の表は `lemonteavideo-i18n` の `lang/*.json`
//! - 初めて起動したときに「初心者」を選ぶと、日本語の画面なら「やさしい日本語」になる（`follow_experience`）

use eframe::egui;
use lemonteavideo_i18n::Lang;

/// 設定ファイルの項目名
const SETTING_KEY: &str = "language";

/// 設定ファイルの値。`None` は OS の言語に合わせる
pub fn read() -> Option<Lang> {
    lemonteavideo_media::ffmpeg_exe::read_setting(SETTING_KEY).as_ref().and_then(|v| v.as_str()).and_then(Lang::from_code)
}

/// 設定ファイルの言語にする（起動時に呼ぶ）。
/// 自己テスト用に環境変数 `LTV_LANG`（`Lang::code`）があればそちらを使う（設定ファイルには書かない）
pub fn load() {
    let env = std::env::var("LTV_LANG").ok().and_then(|v| Lang::from_code(v.trim()));
    lemonteavideo_i18n::set(env.or_else(read).unwrap_or_else(Lang::of_system));
}

/// 言語を替えて設定ファイルに保存する（`None` は OS の言語に合わせる）。漢字の字形も替わるのでフォントも読み直す
pub fn set(ctx: &egui::Context, l: Option<Lang>) {
    lemonteavideo_i18n::set(l.unwrap_or_else(Lang::of_system));
    crate::install_ui_font(ctx);
    ctx.data_mut(|d| d.insert_temp(key(), l));
    ctx.request_repaint();
    lemonteavideo_media::ffmpeg_exe::write_setting(SETTING_KEY, l.map_or("auto", Lang::code).into());
}

/// 初めて起動したときに選んだ使い方に合わせる: 日本語の画面で初心者を選んだら「やさしい日本語」に、ほかを選んだらふつうの日本語に戻す。
/// ほかの言語の画面では変えない
pub fn follow_experience(ctx: &egui::Context, e: crate::experience::Experience) {
    if let Some(l) = for_experience(lemonteavideo_i18n::lang(), e == crate::experience::Experience::Beginner, Lang::of_system()) {
        set(ctx, l);
    }
}

/// `follow_experience` で替える言語（中の None は OS に合わせる）。替えないなら None
fn for_experience(now: Lang, beginner: bool, system: Lang) -> Option<Option<Lang>> {
    match (now, beginner) {
        (Lang::Ja, true) => Some(Some(Lang::JaEasy)),
        (Lang::JaEasy, false) => Some((system != Lang::Ja).then_some(Lang::Ja)),
        _ => None,
    }
}

/// 言語の表示名（言語の名前は、その言語のまま出す）
pub fn label(l: Option<Lang>) -> &'static str {
    l.map_or(tr!("システムの設定に合わせる"), Lang::native_name)
}

/// タイ語の画面でコピーした文から、折り返すための幅のない空白を除く（`lemonteavideo_i18n::flat`）。`install_ui_font` が付ける
pub(crate) struct Flatten;

impl egui::Plugin for Flatten {
    fn debug_name(&self) -> &'static str {
        "lang-flatten"
    }

    fn output_hook(&mut self, _ctx: &egui::Context, output: &mut egui::FullOutput) {
        for c in &mut output.platform_output.commands {
            if let egui::OutputCommand::CopyText(s) | egui::OutputCommand::TextSelectionSettled(s) = c {
                *s = lemonteavideo_i18n::flat(s).into_owned();
            }
        }
    }
}

fn key() -> egui::Id {
    egui::Id::unique("lemonteavideo_language")
}

/// 今の設定（設定ファイルを毎フレーム読まないように、一度読んだものを覚えておく）
pub fn current(ctx: &egui::Context) -> Option<Lang> {
    if let Some(l) = ctx.data(|d| d.get_temp::<Option<Lang>>(key())) {
        return l;
    }
    let l = read();
    ctx.data_mut(|d| d.insert_temp(key(), l));
    l
}

/// 言語のプルダウン（選ぶだけ）
pub fn combo(ui: &mut egui::Ui, id: &str, cur: &mut Option<Lang>) {
    egui::ComboBox::from_id_salt(id).selected_text(label(*cur)).show_ui(ui, |ui| {
        for l in std::iter::once(None).chain(Lang::MENU.into_iter().map(Some)) {
            ui.selectable_value(cur, l, label(l));
        }
    });
}

/// 言語を選ぶプルダウン（変えたらすぐ替えて保存する）
pub fn picker(ui: &mut egui::Ui, id: &str) {
    let ctx = ui.ctx().clone();
    let before = current(&ctx);
    let mut cur = before;
    combo(ui, id, &mut cur);
    if cur != before {
        set(&ctx, cur);
    }
}

/// 確認用: 環境変数 `LTV_LANG_CHECK` (ファイル) があれば、描いた文字のうち気になるものをそのファイルに 1 行ずつ足す（同じ文は 1 回）。
/// - `ja`: 日本語以外の画面なのに、日本語が残っている
/// - `cut`: 描く範囲の右の端からはみ出して切れている（スクロールする所では正しいこともある）
/// - `short`: 幅が足りず「…」で省かれている
pub fn install_check(ctx: &egui::Context) {
    if let Some(p) = std::env::var_os("LTV_LANG_CHECK") {
        ctx.add_plugin(Check { path: p.into(), seen: Default::default() });
    }
}

struct Check {
    path: std::path::PathBuf,
    seen: std::collections::HashSet<(&'static str, String)>,
}

/// 今の言語の画面に出るはずのない文字があるか（中国語は、仮名があるときだけ分かる）
fn foreign(l: Lang, s: &str) -> bool {
    s.chars().any(|c| match c {
        'ぁ'..='ゖ' | 'ァ'..='ヺ' => !l.is_ja(),
        '\u{4e00}'..='\u{9fff}' => matches!(l, Lang::En | Lang::Ko | Lang::Th),
        _ => false,
    })
}

impl Check {
    fn shape(&mut self, clip: egui::Rect, s: &egui::Shape, out: &mut String) {
        match s {
            egui::Shape::Vec(v) => v.iter().for_each(|s| self.shape(clip, s, out)),
            egui::Shape::Text(t) => {
                let text = t.galley.text();
                let r = t.visual_bounding_rect();
                if !r.intersects(clip) || text.trim().is_empty() {
                    return;
                }
                for (kind, hit) in [("ja", foreign(lemonteavideo_i18n::lang(), text)), ("cut", r.right() > clip.right() + 1.0), ("short", t.galley.elided)] {
                    if hit && self.seen.insert((kind, text.to_string())) {
                        out.push_str(&format!("{kind}\t{}\n", lemonteavideo_i18n::flat(text).replace('\n', "\\n")));
                    }
                }
            }
            _ => {}
        }
    }
}

impl egui::Plugin for Check {
    fn debug_name(&self) -> &'static str {
        "lang-check"
    }

    fn output_hook(&mut self, _ctx: &egui::Context, output: &mut egui::FullOutput) {
        let mut out = String::new();
        for s in &output.shapes {
            self.shape(s.clip_rect, &s.shape, &mut out);
        }
        if !out.is_empty() {
            use std::io::Write;
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&self.path) {
                let _ = f.write_all(out.as_bytes());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn beginners_get_easy_japanese_only_in_japanese() {
        for system in [Lang::Ja, Lang::En] {
            assert_eq!(for_experience(Lang::Ja, true, system), Some(Some(Lang::JaEasy)));
            assert_eq!((for_experience(Lang::Ja, false, system), for_experience(Lang::JaEasy, true, system)), (None, None));
            for l in [Lang::En, Lang::ZhHans, Lang::ZhHant, Lang::Ko, Lang::Th] {
                assert_eq!((for_experience(l, true, system), for_experience(l, false, system)), (None, None));
            }
        }
        // ふつうの日本語に戻す: OS が日本語なら「システムの設定に合わせる」に
        assert_eq!(for_experience(Lang::JaEasy, false, Lang::Ja), Some(None));
        assert_eq!(for_experience(Lang::JaEasy, false, Lang::En), Some(Some(Lang::Ja)));
    }
}
