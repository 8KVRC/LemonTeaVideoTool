//! 映像・音声のエンコーダーを選ぶ一覧 (検索欄つき) と、引数の欄。動画編集の書き出しの「custom」と「変換」のカスタムで共通。

use eframe::egui::{self, RichText};

/// 一覧の、よく使うものの key の頭 (ffmpeg の名前と区別する)
pub const KNOWN: &str = "\u{2}";

/// 一覧の、よく使うもの 1 つ
pub struct Choice {
    pub key: String,
    pub label: String,
    pub hint: &'static str,
    /// 選べない理由
    pub refused: Option<String>,
}

/// 引数の欄と「標準に戻す」
pub fn args_row(ui: &mut egui::Ui, args: &mut String, recommended: &str, hint: &str) {
    ui.horizontal(|ui| {
        ui.add(egui::TextEdit::singleline(args).code_editor().hint_text(tf!("{hint} (空ならエンコーダーの既定)")).desired_width(300.0));
        if ui.add_enabled(args.as_str() != recommended, egui::Button::new(tr!("標準に戻す")).small()).clicked() {
            *args = recommended.to_string();
        }
    });
}

/// 一覧から選ぶ (いちばん上に検索欄)。`(key, shown)` は今選んでいるものとその表示、`groups` は見出しごとのよく使うもの、`all` は ffmpeg の全部
/// (名前と表示) で、`title` はその見出し。選んだものの key か名前
pub fn pick(ui: &mut egui::Ui, id: &str, (key, shown): (&str, &str), filter: &mut String, groups: &[(&str, Vec<Choice>)], title: &str, all: &[(String, String)]) -> Option<String> {
    let mut chosen = None;
    let combo = egui::ComboBox::from_id_salt(id).width(300.0).height(440.0).selected_text(shown).truncate();
    // 検索欄を押しても閉じない (選んだら閉じる)
    combo.close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show_ui(ui, |ui| {
        // 開いたら、前に探した字を消して、すぐ打てるようにする
        let (seen, now) = (ui.scope_id().with("seen"), ui.ctx().cumulative_frame_nr());
        let opened = ui.data(|d| d.get_temp::<u64>(seen)).is_none_or(|t| t + 2 < now);
        ui.data_mut(|d| d.insert_temp(seen, now));
        if opened {
            filter.clear();
        }
        let r = ui.add(egui::TextEdit::singleline(filter).hint_text(tr!("検索 (名前の一部)")).desired_width(f32::INFINITY));
        if opened {
            r.request_focus();
        }
        let words: Vec<String> = filter.to_lowercase().split_whitespace().map(String::from).collect();
        let hit = |text: &str| { let t = lemonteavideo_i18n::flat(text).to_lowercase(); words.iter().all(|w| t.contains(w)) };
        let mut first = None;
        egui::ScrollArea::vertical().max_height(380.0).show(ui, |ui| {
            for (head, items) in groups {
                let items: Vec<&Choice> = items.iter().filter(|c| hit(&format!("{} {}", c.label, c.hint))).collect();
                if items.is_empty() {
                    continue;
                }
                if !head.is_empty() {
                    ui.label(RichText::new(*head).small().weak());
                }
                for c in items {
                    let text = if head.is_empty() { c.label.clone() } else { format!("  {}", c.label) };
                    let r = ui.add_enabled(c.refused.is_none(), egui::Button::selectable(key == c.key, text)).on_disabled_hover_text(c.refused.as_deref().unwrap_or_default());
                    if c.refused.is_none() && first.is_none() {
                        first = Some(c.key.clone());
                    }
                    if if c.hint.is_empty() { r } else { r.on_hover_text(c.hint) }.clicked() {
                        chosen = Some(c.key.clone());
                    }
                }
            }
            let found: Vec<&(String, String)> = all.iter().filter(|i| hit(&i.1)).collect();
            if !found.is_empty() {
                ui.separator();
                ui.label(RichText::new(title).small().weak());
            } else if first.is_none() {
                ui.label(RichText::new(tr!("見つかりません")).weak());
            }
            for (name, label) in found {
                first.get_or_insert_with(|| name.clone());
                if ui.add(egui::Button::selectable(key == name, format!("  {label}"))).clicked() {
                    chosen = Some(name.clone());
                }
            }
        });
        // Enter で、いちばん上のもの
        if r.lost_focus() && !words.is_empty() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
            chosen = first;
        }
        if chosen.is_some() {
            ui.close();
        }
    });
    chosen
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 検索欄: 開いたらそのまま打てて、全部の語を含むものだけになり、Enter でいちばん上のものを選んで閉じる
    #[test]
    fn search_and_choose() {
        let ctx = egui::Context::default();
        let groups = [("", vec![Choice { key: "known".into(), label: "H.265/HEVC".into(), hint: "", refused: None }])];
        let all: Vec<(String, String)> = [("prores_aw", "prores_aw  Apple ProRes"), ("prores_ks", "prores_ks  Apple ProRes (iCodec Pro)"), ("hevc_nvenc", "hevc_nvenc  NVIDIA NVENC hevc encoder")].map(|x| (x.0.into(), x.1.into())).into();
        let (mut filter, mut chosen, mut open) = ("前に探した字".to_string(), None, false);
        let mut frame = |events: Vec<egui::Event>, open_now: bool| {
            let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 800.0))), events, focused: true, ..Default::default() };
            let mut out = ctx.run_ui(input, |ui| {
                let id = ui.make_persistent_id(egui::IdSalt::new("list")).with("popup");
                if open_now {
                    egui::Popup::open_id(ui.ctx(), id);
                }
                if let Some(c) = pick(ui, "list", ("known", "H.265/HEVC"), &mut filter, &groups, "all", &all) {
                    chosen = Some(c);
                }
                open = egui::Popup::is_id_open(ui.ctx(), id);
            });
            out.textures_delta.clear();
            (filter.clone(), chosen.clone(), open)
        };
        let key = |k| egui::Event::Key { key: k, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() };
        frame(vec![], true);
        assert_eq!(frame(vec![], false), (String::new(), None, true));
        assert_eq!(frame(vec![egui::Event::Text("icodec PRORES".into())], false), ("icodec PRORES".to_string(), None, true));
        frame(vec![key(egui::Key::Enter)], false);
        let (_, c, open) = frame(vec![], false);
        assert_eq!((c.as_deref(), open), (Some("prores_ks"), false));
    }
}
