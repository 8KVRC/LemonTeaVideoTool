//! テーマ（ライト・ダーク）の切り替えと、テーマに合わせた配色（全機能で共通）。
//!
//! - テーマの設定は設定ファイルの `theme`（"system" / "light" / "dark"）。どの機能も起動時に `load` で読む
//! - 画面で直に色を塗るところは `Pal` を使う。普通の部品（ボタン・文字など）は egui の Visuals に任せる
//! - 映像のプレビューの背景と、映像の上に重ねる表示（バッジ・字幕など）は、どちらのテーマでも暗いまま
//!   （映像の見え方を変えないため）。そこには `Pal` を使わない

use eframe::egui::{self, Color32, ThemePreference};

/// 設定ファイルの項目名
const SETTING_KEY: &str = "theme";

/// 設定ファイルのテーマ
pub fn read() -> ThemePreference {
    match lemonteavideo_media::ffmpeg_exe::read_setting(SETTING_KEY).as_ref().and_then(|v| v.as_str()) {
        Some("light") => ThemePreference::Light,
        Some("dark") => ThemePreference::Dark,
        _ => ThemePreference::System,
    }
}

/// 設定ファイルのテーマを適用する（起動時に呼ぶ）。
/// 自己テスト用に環境変数 `LTV_THEME=light|dark` があればそちらを使う（設定ファイルには書かない。
/// 引数にしないのは、各機能がファイル名以外の引数を読み飛ばさないため）
///
/// 見出しの開閉などのアニメーションはなくし、すぐに開き・閉じるようにする (明るい・暗いの両方のスタイル。
/// egui の `Style::animation_time` を 0 に。開閉のほか、浮かぶ窓の現れ方のぼかしもなくなる)
pub fn load(ctx: &egui::Context) {
    let env = std::env::var("LTV_THEME").ok();
    ctx.set_theme(match env.as_deref() {
        Some("light") => ThemePreference::Light,
        Some("dark") => ThemePreference::Dark,
        _ => read(),
    });
    ctx.all_styles_mut(|s| s.animation_time = 0.0);
    crate::lang::install_check(ctx);
}

/// テーマを適用して設定ファイルに保存する
pub fn set(ctx: &egui::Context, t: ThemePreference) {
    ctx.set_theme(t);
    let s = match t {
        ThemePreference::Light => "light",
        ThemePreference::Dark => "dark",
        ThemePreference::System => "system",
    };
    lemonteavideo_media::ffmpeg_exe::write_setting(SETTING_KEY, s.into());
}

/// テーマの表示名
pub fn label(t: ThemePreference) -> &'static str {
    match t {
        ThemePreference::System => tr!("システムの設定に合わせる"),
        ThemePreference::Light => tr!("ライト"),
        ThemePreference::Dark => tr!("ダーク"),
    }
}

/// テーマを選ぶプルダウン（変えたらすぐ適用して保存する）。変えたら true
pub fn picker(ui: &mut egui::Ui, id: &str) -> bool {
    let ctx = ui.ctx().clone();
    let mut cur = ctx.options(|o| o.theme_preference);
    let before = cur;
    egui::ComboBox::from_id_salt(id).selected_text(label(cur)).show_ui(ui, |ui| {
        for t in [ThemePreference::System, ThemePreference::Light, ThemePreference::Dark] {
            ui.selectable_value(&mut cur, t, label(t));
        }
    });
    if cur != before {
        set(&ctx, cur);
        return true;
    }
    false
}

/// 今のテーマに合わせた色。色は暗いテーマで決めた値を基準にして、ライトのときは置き換える
#[derive(Clone, Copy, Debug)]
pub struct Pal {
    pub dark: bool,
}

impl Pal {
    pub fn of(ui: &egui::Ui) -> Self {
        Pal { dark: ui.visuals().dark_mode }
    }

    pub fn of_ctx(ctx: &egui::Context) -> Self {
        Pal { dark: ctx.theme() == egui::Theme::Dark }
    }

    /// テーマで色を選ぶ
    pub fn pick(self, dark: Color32, light: Color32) -> Color32 {
        if self.dark { dark } else { light }
    }

    /// テーマで色を選ぶ（RGBA。透明度はまだ掛けていない値）
    pub fn pick_rgba(self, dark: [u8; 4], light: [u8; 4]) -> Color32 {
        let c = if self.dark { dark } else { light };
        Color32::from_rgba_unmultiplied(c[0], c[1], c[2], c[3])
    }

    /// 暗いテーマでの灰色 `g`（面・線・文字）。ライトでは明暗を反転する（暗い面 → 明るい面、明るい文字 → 暗い文字）
    pub fn gray(self, g: u8) -> Color32 {
        if self.dark { Color32::from_gray(g) } else { Color32::from_gray(255 - g) }
    }

    /// 面の上にうっすら重ねる線・面（暗いテーマでは白、ライトでは黒の半透明）
    pub fn veil(self, alpha: u8) -> Color32 {
        if self.dark { Color32::from_white_alpha(alpha) } else { Color32::from_black_alpha(alpha) }
    }

    /// 普通の文字（直に塗るところ用）
    pub fn text(self) -> Color32 {
        self.gray(220)
    }

    /// 控えめな文字
    pub fn text_weak(self) -> Color32 {
        self.pick(Color32::from_gray(160), Color32::from_gray(100))
    }

    /// 使えないものの文字
    pub fn text_disabled(self) -> Color32 {
        self.pick(Color32::from_gray(105), Color32::from_gray(160))
    }

    /// エラー・失敗
    pub fn err(self) -> Color32 {
        self.pick(Color32::from_rgb(235, 115, 90), Color32::from_rgb(195, 45, 25))
    }

    /// 注意
    pub fn warn(self) -> Color32 {
        self.pick(Color32::from_rgb(230, 170, 60), Color32::from_rgb(175, 100, 0))
    }

    /// 完了・うまくいった
    pub fn ok(self) -> Color32 {
        self.pick(Color32::from_rgb(120, 205, 120), Color32::from_rgb(30, 135, 55))
    }

    /// お知らせ・処理中・強調
    pub fn info(self) -> Color32 {
        self.pick(Color32::from_rgb(130, 190, 255), Color32::from_rgb(25, 100, 200))
    }

    /// 選択・ドロップ先などの枠線
    pub fn accent(self) -> Color32 {
        self.pick(Color32::from_rgb(150, 200, 255), Color32::from_rgb(30, 110, 230))
    }

    /// 選択・ドロップ先の塗り（半透明）
    pub fn accent_fill(self, alpha: u8) -> Color32 {
        self.pick(Color32::from_rgba_unmultiplied(120, 170, 255, alpha), Color32::from_rgba_unmultiplied(40, 120, 240, alpha))
    }

    /// カードや見出しの、マウスが乗ったときの面
    pub fn hover(self) -> Color32 {
        self.pick(Color32::from_rgb(45, 70, 105), Color32::from_rgb(210, 226, 248))
    }

    /// 暗いテーマ用に決めた明るい色（文字・線）を、ライトの面の上でも読める暗さにする
    pub fn fg(self, c: Color32) -> Color32 {
        if self.dark {
            c
        } else {
            let f = |v: u8| (v as f32 * 0.62) as u8;
            Color32::from_rgba_unmultiplied(f(c.r()), f(c.g()), f(c.b()), c.a())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 起動時に読むと、明るい・暗いのどちらのテーマでも開閉などのアニメーションがない (あとでテーマを切り替えても)
    #[test]
    fn no_animation_in_both_themes() {
        let ctx = egui::Context::default();
        load(&ctx);
        for t in [ThemePreference::Light, ThemePreference::Dark, ThemePreference::Light] {
            ctx.set_theme(t);
            assert_eq!(ctx.global_style().animation_time, 0.0, "{t:?}");
        }
        // 開閉の進み具合は、切り替えたその時に開ききる・閉じきる
        let id = egui::Id::unique("open");
        assert_eq!(ctx.animate_bool(id, false), 0.0);
        assert_eq!(ctx.animate_bool(id, true), 1.0);
    }

    #[test]
    fn light_inverts_grays_and_darkens_text() {
        let (d, l) = (Pal { dark: true }, Pal { dark: false });
        assert_eq!(d.gray(30), Color32::from_gray(30));
        assert_eq!(l.gray(30), Color32::from_gray(225));
        // ライトの文字は暗く
        assert!(l.text().r() < 60 && l.fg(Color32::from_rgb(140, 200, 255)).b() < 170);
        assert_eq!(d.fg(Color32::RED), Color32::RED);
    }
}

/// 主ボタン（設定の「適用」・書き出しの「書き出す」など、その画面でいちばん大事な操作）。
/// 青 (ダークは選択の色、ライトは白い字が読める濃い青) で塗り、白い太字にして、全部の画面で同じ見た目にする。
/// 押せないとき (`ui.add_enabled(false, ..)`) は、ふつうのボタンと同じ灰色にする (青のままだと押せないと分かりにくい)
pub fn primary_button(_ui: &egui::Ui, text: &str) -> PrimaryButton {
    PrimaryButton { text: text.to_string(), min_size: egui::Vec2::ZERO }
}

/// `primary_button` のボタン（描くときに、押せるかどうかで色を決める）
pub struct PrimaryButton {
    text: String,
    min_size: egui::Vec2,
}

impl PrimaryButton {
    pub fn min_size(mut self, s: egui::Vec2) -> Self {
        self.min_size = s;
        self
    }
}

impl egui::Widget for PrimaryButton {
    fn ui(self, ui: &mut egui::Ui) -> egui::Response {
        let enabled = ui.is_enabled();
        let v = ui.visuals();
        let blue = if v.dark_mode { v.selection.bg_fill } else { Pal { dark: false }.accent() };
        let (fill, color) = if enabled { (blue, egui::Color32::WHITE) } else { (v.widgets.inactive.weak_bg_fill, v.weak_text_color()) };
        ui.add(egui::Button::new(egui::RichText::new(self.text).color(color).strong()).fill(fill).min_size(self.min_size))
    }
}
