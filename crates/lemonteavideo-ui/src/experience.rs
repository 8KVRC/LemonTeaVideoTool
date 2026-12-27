//! 初めて起動したときに選ぶ使い方（初心者・一般・ベテラン）と、それを選ぶ画面。動画編集と変換で同じ画面を使う。
//!
//! 選んだ値は、設定ファイルの `experience` に書く（動画編集。パネルの並びなども合わせる）。変換だけを先に開いて選んだときは
//! [`CONVERT_KEY`] に書き、動画編集を次に開いたときに、聞き直さずに同じ使い方を反映する。

use eframe::egui::{self, RichText};

/// 選んだ使い方（動画編集が書く）
pub const KEY: &str = "experience";
/// 変換で先に選んだ使い方（動画編集が反映したら消す）
pub const CONVERT_KEY: &str = "convert_experience";

/// 使い方。選ぶと環境設定のいくつかを合わせる
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Experience {
    Beginner,
    Standard,
    Veteran,
}

impl Experience {
    pub const ALL: [Experience; 3] = [Experience::Beginner, Experience::Standard, Experience::Veteran];

    pub fn as_str(self) -> &'static str {
        match self {
            Experience::Beginner => "beginner",
            Experience::Standard => "standard",
            Experience::Veteran => "veteran",
        }
    }

    pub fn parse(s: &str) -> Option<Experience> {
        Experience::ALL.into_iter().find(|e| e.as_str() == s)
    }

    pub fn label(self) -> &'static str {
        match self {
            Experience::Beginner => tr!("初心者"),
            Experience::Standard => tr!("一般"),
            Experience::Veteran => tr!("ベテラン"),
        }
    }

    /// 選ぶ画面の説明（変わる設定）
    pub fn description(self) -> &'static str {
        match self {
            // 日本語の画面だけ: 「やさしい日本語」になる
            Experience::Beginner if lemonteavideo_i18n::lang().is_ja() => {
                "専門の言葉を減らした「やさしい日本語」で表示します。書き出しの画面は「動画サイト向け」で開きます (投稿する動画サイトを選ぶだけで書き出せます)。ほかは一般と同じです"
            }
            Experience::Beginner => tr!("書き出しの画面を「動画サイト向け」で開きます (投稿する動画サイトを選ぶだけで書き出せます)。ほかは一般と同じです"),
            Experience::Standard => tr!("標準の設定で始めます。書き出しの画面は「通常」で開きます"),
            Experience::Veteran => tr!("新しいタイムラインの色拡張・編集拡張を ON、インターレース素材は自動で解除せずに確認画面で選ぶ、音声トラックのクリップをサンプル単位で動かす、プロキシの音声をロスレス、レイアウトのロックを OFF、スコープとカラーのパネルを表示"),
        }
    }
}

/// 選ぶ画面。選ぶまで閉じない。選んだら、その使い方を返す
pub fn dialog(ctx: &egui::Context) -> Option<Experience> {
    let mut chosen = None;
    egui::Modal::new(egui::Id::unique("experience")).show(ctx, |ui| {
        ui.set_width(620.0);
        ui.heading(tf!("{} へようこそ", crate::APP_NAME));
        ui.add_space(4.0);
        ui.label(tr!("使い方に合わせて、はじめの設定を選んでください"));
        ui.add_space(10.0);
        for e in Experience::ALL {
            ui.horizontal(|ui| {
                let b = egui::Button::new(RichText::new(e.label()).size(18.0).strong()).min_size(egui::vec2(140.0, 54.0));
                if ui.add(b).clicked() {
                    chosen = Some(e);
                }
                ui.add(egui::Label::new(RichText::new(e.description()).size(11.0)).wrap());
            });
            ui.add_space(6.0);
        }
        ui.add_space(4.0);
        ui.label(RichText::new(tr!("「変換」では、ベテランだけ、古い映像のインターレース解除と比率の反映が手動になります (ほかは自動)")).small().weak());
        ui.label(RichText::new(tr!("あとから環境設定でいつでも変えられます (環境設定の「初期化」で、この画面をもう一度出せます)")).small().weak());
    });
    chosen
}
