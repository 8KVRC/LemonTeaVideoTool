//! キー操作・マウス操作の一覧（F1、メニューの「ヘルプ」）。
//!
//! 実際の操作は main.rs の `keyboard` と timeline_ui.rs にある。操作を足したら、ここにも足す

use eframe::egui::{self, RichText};

/// (見出し, [(キー・操作, すること)])
const SECTIONS: &[(&str, &[(&str, &str)])] = &[
    (
        nt!("再生"),
        &[
            ("Space", nt!("再生 / 停止")),
            ("L", nt!("再生 (続けて押すと 2 倍・4 倍・8 倍)")),
            ("J", nt!("巻き戻し再生 (続けて押すと 2 倍・4 倍・8 倍)")),
            ("K", nt!("停止 (速さを等倍に戻す)")),
            ("← / →", nt!("1 フレーム戻る / 進む")),
            ("Shift+← / →", nt!("1 秒戻る / 進む")),
            ("Alt+← / →", nt!("選んだ音声クリップを 1 サンプル動かす (Shift で 10。環境設定でオンのとき)")),
            ("Home / End", nt!("先頭 / 末尾へ")),
            ("I / O", nt!("イン点 / アウト点")),
        ],
    ),
    (
        nt!("編集"),
        &[
            ("V", nt!("選択ツール")),
            ("C", nt!("分割ツール (ハサミ)")),
            (nt!("分割ツールで Shift+クリック"), nt!("Shift を押している間はすべてのトラックにまたがる線が出る。クリックでその位置のすべてのトラックのクリップをまとめて分割")),
            ("Esc", nt!("選択ツールに戻す")),
            ("S", nt!("再生位置で分割")),
            ("Delete / Backspace", nt!("選んだクリップを削除 (最後にクリックしたのが「プロジェクト」パネルなら、選んだ素材を削除)")),
            ("Shift+Delete", nt!("選んだクリップを削除して、後ろを詰める")),
            ("Shift+E", nt!("選んだクリップの有効 / 無効を切り替え")),
            ("Ctrl+C / Ctrl+X", nt!("クリップのコピー / 切り取り")),
            ("Ctrl+V", nt!("再生位置に貼り付け (別のタイムラインへも)")),
            ("Ctrl+Z / Ctrl+Y", nt!("元に戻す / やり直し")),
            ("M", nt!("再生位置にマーカーを追加")),
            ("Ctrl+T", nt!("再生位置に文字を追加")),
            ("Ctrl+R", nt!("選んだクリップの長さを、時刻の形で入れてまとめて決める")),
        ],
    ),
    (
        nt!("マルチカメラ"),
        &[
            ("1〜9", nt!("そのアングルに切り替え")),
            ("Shift+1〜9", nt!("音声だけそのアングルに (イン点・アウト点があればその区間だけ)")),
            ("Shift+0", nt!("音声をミックスに戻す")),
            ("F2", nt!("マルチカメラの画面を出す / 隠す")),
        ],
    ),
    (
        nt!("タイムラインの表示"),
        &[
            ("+ / -", nt!("拡大 / 縮小 (再生中は再生位置、止めているときは表示の真ん中を中心に)")),
            (nt!("ホイール"), nt!("横に移動")),
            (nt!("Ctrl+ホイール"), nt!("拡大縮小 (再生中は再生位置、止めているときはポインターの位置を中心に)")),
            (nt!("Shift+ホイール (Alt+ホイール)"), nt!("ポインターのある区画 (映像 / 音声) を縦に移動")),
            (nt!("横のスクロールバーのダブルクリック"), nt!("全体を表示")),
            (nt!("縦のスクロールバーのダブルクリック"), nt!("トラックの高さを戻す")),
            (nt!("映像と音声の境目のダブルクリック"), nt!("境目を真ん中に戻す")),
        ],
    ),
    (
        nt!("タイムラインのマウス操作"),
        &[
            (nt!("クリック"), nt!("クリップを選ぶ (リンクした映像と音声も一緒に)")),
            (nt!("Ctrl+クリック"), nt!("選択に足す / 外す")),
            (nt!("Shift+クリック"), nt!("前に選んだクリップからここまでをまとめて選ぶ")),
            (nt!("Alt+クリック / ドラッグ"), nt!("リンクした相手を含めず、そのクリップだけ")),
            (nt!("空いた所からドラッグ"), nt!("枠に掛かるクリップを選ぶ")),
            (nt!("クリップの端をドラッグ"), nt!("長さを変える (複数選んでいれば、まとめて同じだけ)")),
            (nt!("トランジションを Ctrl / Shift+クリック"), nt!("複数選んで、長さと種類をまとめて変える")),
            (nt!("ドラッグ中に Alt"), nt!("スナップしない")),
            (nt!("クリップを別のクリップの上へドラッグ"), nt!("位置を入れ替える (Ctrl / Shift を押すと、入れ替えずに前か後ろにぴったり付ける)")),
        ],
    ),
    (
        nt!("ファイル"),
        &[
            ("Ctrl+S", nt!("保存")),
            ("Ctrl+Shift+S", nt!("名前を付けて保存")),
            ("Ctrl+E", nt!("書き出し")),
            ("F1", nt!("この一覧")),
        ],
    ),
];

/// 一覧のウィンドウ
pub fn window(ctx: &egui::Context, open: &mut bool) {
    egui::Window::new(tr!("キー操作の一覧")).open(open).collapsible(false).resizable(true).default_size([760.0, 620.0]).show(ctx, |ui| {
        ui.label(RichText::new(tr!("文字の入力欄にカーソルがあるときは、キー操作は入力欄に使われます")).small().weak());
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            for (title, rows) in SECTIONS {
                ui.add_space(6.0);
                ui.label(RichText::new(lemonteavideo_i18n::tr(title)).strong());
                egui::Grid::new(("shortcuts", *title)).num_columns(2).spacing([24.0, 4.0]).striped(true).min_col_width(230.0).show(ui, |ui| {
                    for (key, what) in *rows {
                        ui.label(RichText::new(lemonteavideo_i18n::tr(key)).monospace());
                        ui.label(lemonteavideo_i18n::tr(what));
                        ui.end_row();
                    }
                });
            }
        });
    });
}

#[cfg(test)]
mod tests {
    /// 一覧のキーの表記: 英語由来の記号は半角 (全角の ＋ ／ （ ） ： などを使わない)
    #[test]
    fn halfwidth_symbols() {
        for (t, rows) in super::SECTIONS {
            for s in std::iter::once(*t).chain(rows.iter().flat_map(|(k, w)| [*k, *w])) {
                assert!(!s.chars().any(|c| "＋／（）：！？％".contains(c)), "{s}");
            }
        }
    }
}
