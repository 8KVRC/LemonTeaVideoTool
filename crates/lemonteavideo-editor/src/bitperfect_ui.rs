//! 音声の内部処理がビットパーフェクトのタイムラインの表示: 書き出せない箇所（`lemonteavideo_render::bitperfect::check`）を
//! タイムラインの上の帯に出し、押すとその時刻へ移る。書き出し画面も同じ結果を使う。

use crate::state::Doc;
use eframe::egui::{self, RichText};
use lemonteavideo_core::AudioProcessing;
use lemonteavideo_render::bitperfect::{Plan, Problem};
use lemonteavideo_ui::theme::Pal;
use std::cell::RefCell;
use std::rc::Rc;

type Checked = Rc<Result<Plan, Vec<Problem>>>;

thread_local! {
    /// (タイムライン, 編集の番号) ごとの結果。素材の形式は `bitperfect` の側で覚えているので、調べ直しは軽い
    static CACHE: RefCell<Option<((String, u64), Checked)>> = const { RefCell::new(None) };
    /// (タイムライン, 編集の番号, 優先する音声ファイル, レート) ごとの、無効になるほかの音声のクリップの数
    static CONFLICTS: RefCell<Option<((String, u64, String, u32), Result<usize, String>)>> = const { RefCell::new(None) };
    /// (タイムライン, 編集の番号) ごとの、鳴っている素材のサンプリングレート
    static RATES: RefCell<Option<((String, u64), Rc<Vec<u32>>)>> = const { RefCell::new(None) };
}

/// 鳴っている非圧縮・可逆圧縮の素材のサンプリングレート（音声の内部処理の設定に関わらず調べる）
pub fn source_rates(doc: &Doc) -> Rc<Vec<u32>> {
    let key = (doc.seq_id.clone(), doc.revision());
    RATES.with(|c| {
        let mut c = c.borrow_mut();
        if let Some((k, v)) = c.as_ref() {
            if *k == key {
                return v.clone();
            }
        }
        let v = Rc::new(lemonteavideo_render::bitperfect::source_rates(&doc.editor.project, &doc.seq_id));
        *c = Some((key, v.clone()));
        v
    })
}

/// 素材のサンプリングレートがタイムラインと違うときの、変更を促す表示とボタン。押したら true
pub fn rate_hint(ui: &mut egui::Ui, doc: &Doc, timeline_rate: u32, button: &str) -> Option<u32> {
    let rates = source_rates(doc);
    let pal = Pal::of(ui);
    match rates.as_slice() {
        [r] if *r != timeline_rate => {
            let mut set = None;
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(tf!("素材のサンプリングレートは {r} Hz で、タイムライン ({timeline_rate} Hz) と違います。ビットパーフェクトでは同じにしてください")).small().color(pal.warn()));
                if ui.button(tf!("{button}{r} Hz にする")).on_hover_text(tr!("タイムラインのサンプリングレートを素材に合わせます (書き出しとプレビューの出力もこのレートになります)")).clicked() {
                    set = Some(*r);
                }
            });
            set
        }
        [_, _, ..] => {
            let list: Vec<String> = rates.iter().map(|r| format!("{r} Hz")).collect();
            ui.label(RichText::new(tf!("素材のサンプリングレートが {} と混ざっています。ビットパーフェクトでは 1 つにそろえてください", list.join(tr!("・")))).small().color(pal.warn()));
            None
        }
        _ => None,
    }
}

/// タイムライン設定の「優先する音声ファイル」(ビットパーフェクトのときだけ出す)。選ぶと、サンプリングレートもその音声ファイルに合わせる
pub fn priority_picker(ui: &mut egui::Ui, doc: &Doc, s: &mut lemonteavideo_core::SequenceSettings) {
    use crate::state::{bp_file_format, is_audio_file, media_name};
    let p = &doc.editor.project;
    let auto = tr!("自動 (初めて置いたときに確認)");
    ui.vertical(|ui| {
        let now = s.audio_priority.as_deref().map(|m| media_name(p, m)).unwrap_or_else(|| auto.to_string());
        egui::ComboBox::from_id_salt("audio-priority")
            .width(320.0)
            .truncate()
            .selected_text(now)
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut s.audio_priority, None, auto);
                let files: Vec<&str> = p.media.iter().map(|m| m.id.as_str()).filter(|m| is_audio_file(p, m)).collect();
                for m in &files {
                    let picked = s.audio_priority.as_deref() == Some(*m);
                    match bp_file_format(p, m) {
                        Ok((format, rate)) => {
                            if ui.selectable_label(picked, format!("{} ({format})", media_name(p, m))).clicked() {
                                s.audio_priority = Some(m.to_string());
                                s.sample_rate = rate;
                            }
                        }
                        Err(e) => {
                            ui.add_enabled(false, egui::Button::selectable(picked, media_name(p, m))).on_disabled_hover_text(e);
                        }
                    }
                }
                if files.is_empty() {
                    ui.label(RichText::new(tr!("音声ファイルがありません (プロジェクトに読み込むと選べます)")).small().weak());
                }
            })
            .response
            .on_hover_text(tr!("ビットパーフェクトで優先する音声ファイル (曲など)。選ぶとサンプリングレートをその音声ファイルに合わせ、一緒に使えないほかの音声のクリップ (同じ時間に鳴る・形式が違う) を無効にします (映像はそのまま)。あとから置いた音声も同じです。自動では、音声ファイルを初めて置いたときに、優先するか確認します"));
        let Some(m) = s.audio_priority.clone() else { return };
        let st = &doc.seq().settings;
        let changed = (st.audio_processing, &st.audio_priority, st.sample_rate) != (s.audio_processing, &s.audio_priority, s.sample_rate);
        let key = (doc.seq_id.clone(), doc.revision(), m.clone(), s.sample_rate);
        let found = CONFLICTS.with(|c| {
            let mut c = c.borrow_mut();
            match c.as_ref() {
                Some((k, v)) if *k == key => v.clone(),
                _ => {
                    let v = doc.bp_priority_conflicts(&m, s.sample_rate);
                    *c = Some((key, v.clone()));
                    v
                }
            }
        });
        let warn = Pal::of(ui).warn();
        match found {
            Ok(n) if n > 0 && changed => {
                ui.label(RichText::new(tf!("適用すると、一緒に使えないほかの音声のクリップ {n} 個を無効にします (映像はそのまま)")).small().color(warn));
            }
            Ok(_) => {}
            Err(e) => {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(e).small().color(warn));
                    if let Some((_, r)) = bp_file_format(p, &m).ok().filter(|(_, r)| *r != s.sample_rate) {
                        let button = "";
                        if ui.button(tf!("{button}{r} Hz にする")).clicked() {
                            s.sample_rate = r;
                        }
                    }
                });
            }
        }
    });
}

/// ビットパーフェクトのタイムラインなら、調べた結果
pub fn check(doc: &Doc) -> Option<Checked> {
    if doc.seq().settings.audio_processing != AudioProcessing::BitPerfect {
        return None;
    }
    let key = (doc.seq_id.clone(), doc.revision());
    CACHE.with(|c| {
        let mut c = c.borrow_mut();
        if let Some((k, v)) = c.as_ref() {
            if *k == key {
                return Some(v.clone());
            }
        }
        let v: Checked = Rc::new(lemonteavideo_render::bitperfect::check(&doc.editor.project, &doc.seq_id));
        *c = Some((key, v.clone()));
        Some(v)
    })
}

/// タイムラインの上の帯（ビットパーフェクトのときだけ）
pub fn banner(ui: &mut egui::Ui, doc: &mut Doc) {
    let Some(r) = check(doc) else { return };
    let pal = Pal::of(ui);
    // 掛からない音声のプラグイン（書き出しは止めない）
    if let Some(note) = lemonteavideo_render::bitperfect::plugin_note(&doc.editor.project, &doc.seq_id) {
        ui.label(RichText::new(tf!("音声: {note}")).small().color(pal.warn()));
    }
    match r.as_ref() {
        Ok(plan) => {
            let what = if plan.segments.is_empty() { tr!("音声なし").to_string() } else { format!("{} / {} Hz / {}ch", plan.sample.label(), plan.rate, plan.channels) };
            ui.label(RichText::new(tf!("音声: ビットパーフェクト ({what})。素材のサンプルをそのまま書き出します (プレビューは機器に合わせて変換して鳴らします)")).small().weak());
        }
        Err(ps) => {
            let rate = doc.seq().settings.sample_rate;
            if let Some(r) = rate_hint(ui, doc, rate, tr!("タイムラインを ")) {
                let mut st = doc.seq().settings.clone();
                st.sample_rate = r;
                let cmd = lemonteavideo_core::command::Command::SetTimelineSettings { timeline_id: doc.seq_id.clone(), settings: st, adjust: None };
                if let Err(e) = doc.apply(cmd) {
                    doc.last_notice = Some(tf!("サンプリングレートを変えられませんでした: {e}"));
                }
            }
            let mut seek = None;
            egui::CollapsingHeader::new(RichText::new(tf!("音声: ビットパーフェクトで書き出せない箇所が {} 件あります", ps.len())).color(pal.warn()))
                .id_salt("bitperfect-problems")
                .show(ui, |ui| {
                    egui::ScrollArea::vertical().max_height(90.0).show(ui, |ui| {
                        for p in ps {
                            if p.end > p.at {
                                if ui.link(p.label()).on_hover_text(tr!("この時刻へ移る")).clicked() {
                                    seek = Some(p.at);
                                }
                            } else {
                                ui.label(p.label());
                            }
                        }
                    });
                    ui.label(RichText::new(tr!("同時に鳴らせる音は 1 つだけで、音量・フェード・ラウドネスは変えられません。素材は非圧縮・可逆圧縮で、深度・サンプリングレート (タイムラインと同じ)・チャンネル数がすべて同じものだけ使えます。タイムラインの設定で 32-bit float にすると、ふつうにミックスして書き出せます")).small().weak());
                });
            if let Some(t) = seek {
                doc.seek(t);
            }
        }
    }
}

/// ビットパーフェクトのタイムラインに音声ファイルを初めて置いたとき、優先するかの確認 (`Doc::bp_audio_ask`)
pub fn audio_ask_dialog(ctx: &egui::Context, doc: &mut Doc) {
    let Some(a) = doc.bp_audio_ask.clone() else { return };
    let mut answer: Option<bool> = None;
    let names = a.names.iter().take(2).cloned().collect::<Vec<_>>().join(tr!("・")) + if a.names.len() > 2 { tr!(" ほか") } else { "" };
    let modal = egui::Modal::new(egui::Id::unique("bp_audio_ask")).show(ctx, |ui| {
        ui.set_width(520.0);
        let warn = Pal::of(ui).warn();
        ui.heading(tr!("音声ファイルを優先しますか?"));
        ui.add_space(4.0);
        ui.label(tf!("置いた音声ファイル: {names} ({})", a.format));
        ui.label(tr!("ビットパーフェクトのタイムラインでは、同時に鳴らせる音は 1 つだけで、形式 (ビット深度・サンプリングレート・チャンネル数) もそろえる必要があります。"));
        ui.add_space(6.0);
        if a.rate != a.from {
            ui.label(tf!("優先すると、タイムラインのサンプリングレートを {} Hz から {} Hz にします (書き出しとプレビューの出力も同じ)。", a.from, a.rate));
        }
        if a.others > 0 {
            ui.label(RichText::new(tf!("優先すると、一緒に使えないほかの音声のクリップ {} 個を無効にします (映像はそのまま)。", a.others)).color(warn));
        }
        let keep = if a.off.is_empty() {
            tr!("優先しないときは、どの音声もそのまま残します (重なっている所や形式の違う所は、ビットパーフェクトで書き出せません)。")
        } else {
            tr!("優先しないときは、置いた音声ファイルのクリップを無効にします。")
        };
        ui.label(RichText::new(keep).small().weak());
        ui.label(RichText::new(tr!("優先する音声ファイルは、タイムライン設定の「音声」であとから変えられます。")).small().weak());
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            if ui.add(egui::Button::new(tr!("音声ファイルを優先する")).min_size(egui::vec2(0.0, 30.0))).clicked() {
                answer = Some(true);
            }
            if ui.add(egui::Button::new(tr!("優先しない")).min_size(egui::vec2(0.0, 30.0))).clicked() {
                answer = Some(false);
            }
        });
    });
    if modal.should_close() && answer.is_none() {
        answer = Some(false);
    }
    if let Some(ok) = answer {
        if let Err(e) = doc.answer_bp_audio(ok) {
            doc.lock_notice = Some(tf!("音声ファイルを優先できませんでした: {e}"));
        }
    }
}
