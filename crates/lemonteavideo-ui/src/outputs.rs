//! 音声の出力のプラグイン（LTV）を選ぶ画面の部品。動画編集と音声編集の環境設定で使う。
//!
//! デバイスの設定は `ltv:<プラグインの ID>|<出力先の ID>`。プラグインの値（バッファの大きさなど）は、プラグインの設定
//! （`registry::Config::settings`）に保存し、どちらのアプリでも同じものを使う。

use egui::RichText;
use lemonteavideo_core::PluginEffect;
use lemonteavideo_plugin::outputs::{device, parse};
use lemonteavideo_plugin::{ParamKind, PluginInfo, registry};

/// プラグイン `p` の、最初の出力先の設定
pub fn first(p: &PluginInfo) -> String {
    let id = lemonteavideo_plugin::ltv::list_devices(&p.path, p.id.trim_start_matches("ltv:")).ok().and_then(|d| d.first().map(|x| x.id.clone())).unwrap_or_default();
    device(&p.id, &id)
}

/// 出力先の一覧。選んだら、新しい設定を返す
pub fn devices(ui: &mut egui::Ui, p: &PluginInfo, now: &str, width: f32) -> Option<String> {
    let did = parse(now).map(|x| x.1).unwrap_or_default();
    let mut out = None;
    match lemonteavideo_plugin::ltv::list_devices(&p.path, p.id.trim_start_matches("ltv:")) {
        Ok(d) if !d.is_empty() => {
            let label = d.iter().find(|x| x.id == did).map_or_else(|| if did.is_empty() { tr!("選んでいません").to_string() } else { tf!("見つからない出力先 ({did})") }, |x| x.name.clone());
            egui::ComboBox::from_id_salt(("plugin-output-device", &p.id)).width(width).selected_text(label).truncate().show_ui(ui, |ui| {
                for x in &d {
                    if ui.selectable_label(x.id == did, &x.name).clicked() && x.id != did {
                        out = Some(device(&p.id, &x.id));
                    }
                }
            });
        }
        Ok(_) => _ = ui.colored_label(ui.visuals().warn_fg_color, tr!("このプラグインには使える出力先がありません")),
        Err(e) => _ = ui.colored_label(ui.visuals().warn_fg_color, tf!("出力先の一覧を作れませんでした: {e}")),
    }
    out
}

/// プラグインの値（すぐに保存する）。変えたら true
pub fn values(ui: &mut egui::Ui, p: &PluginInfo) -> bool {
    let cfg = registry::catalog().config;
    let Some(n) = rows(ui, &cfg.setting(&p.id), p) else { return false };
    let mut c = cfg.clone();
    c.settings.insert(p.id.clone(), n);
    registry::set_config(c);
    true
}

/// 値の欄。変えたら、新しい値を返す
pub fn rows(ui: &mut egui::Ui, e: &PluginEffect, p: &PluginInfo) -> Option<PluginEffect> {
    let mut out = None;
    egui::Grid::new(("plugin-values", &p.id)).num_columns(2).spacing([8.0, 4.0]).show(ui, |ui| {
        for x in p.params.iter().filter(|x| !x.hidden) {
            ui.label(RichText::new(&x.name).small());
            let now = e.params.get(&x.key).copied().unwrap_or(x.default);
            let mut set = |v: f64| {
                let mut n = e.clone();
                n.params.insert(x.key.clone(), v);
                out = Some(n);
            };
            match x.kind {
                ParamKind::Bool => {
                    let mut b = now >= 0.5 * (x.min + x.max);
                    if ui.checkbox(&mut b, "").changed() {
                        set(if b { x.max } else { x.min });
                    }
                }
                ParamKind::Choice => {
                    let at = ((now - x.min).round().max(0.0) as usize).min(x.choices.len().saturating_sub(1));
                    egui::ComboBox::from_id_salt(("plugin-value", &p.id, &x.key)).selected_text(x.choices.get(at).cloned().unwrap_or_default()).show_ui(ui, |ui| {
                        for (k, c) in x.choices.iter().enumerate() {
                            if ui.selectable_label(k == at, c).clicked() && k != at {
                                set(x.min + k as f64);
                            }
                        }
                    });
                }
                ParamKind::Text | ParamKind::Path | ParamKind::Folder => {
                    // 打っている間は覚えておくだけにして、打ち終わってから使う（1 文字ごとに、出力を開き直さない）
                    let (id, now) = (ui.make_persistent_id(("plugin-text", &p.id, &x.key)), e.text.get(&x.key).cloned().unwrap_or_else(|| x.default_text.clone()));
                    let mut t = ui.data(|d| d.get_temp::<String>(id)).unwrap_or_else(|| now.clone());
                    ui.horizontal(|ui| {
                        let r = ui.add(egui::TextEdit::singleline(&mut t).desired_width(180.0));
                        if r.changed() {
                            ui.data_mut(|d| d.insert_temp(id, t.clone()));
                        }
                        let mut changed = false;
                        if r.lost_focus() {
                            changed = t != now;
                            ui.data_mut(|d| d.remove::<String>(id));
                        }
                        if x.kind != ParamKind::Text
                            && ui.small_button(tr!("選ぶ...")).clicked()
                            && let Some(f) = if x.kind == ParamKind::Folder { rfd::FileDialog::new().pick_folder() } else { rfd::FileDialog::new().pick_file() }
                        {
                            (t, changed) = (f.to_string_lossy().into_owned(), true);
                        }
                        if changed {
                            let mut n = e.clone();
                            n.text.insert(x.key.clone(), t.clone());
                            out = Some(n);
                        }
                    });
                }
                ParamKind::Float | ParamKind::Int => {
                    let (lo, hi) = if x.max > x.min { (x.min, x.max) } else { (x.min, x.min + 1.0) };
                    // 引いている間は見せるだけにして、離してから使う
                    let id = ui.make_persistent_id(("plugin-number", &p.id, &x.key));
                    let mut v = ui.data(|d| d.get_temp::<f64>(id)).unwrap_or(now);
                    let mut d = egui::DragValue::new(&mut v).range(lo..=hi).speed((hi - lo) / 300.0).update_while_editing(false);
                    if x.kind == ParamKind::Int {
                        d = d.fixed_decimals(0);
                    }
                    if !x.unit.is_empty() {
                        d = d.suffix(format!(" {}", x.unit));
                    }
                    let r = ui.add(d);
                    if r.dragged() {
                        ui.data_mut(|d| d.insert_temp(id, v));
                    } else if r.changed() || r.drag_stopped() {
                        ui.data_mut(|d| d.remove::<f64>(id));
                        let v = if x.kind == ParamKind::Int { v.round() } else { v };
                        if v != now {
                            set(v);
                        }
                    }
                }
            }
            ui.end_row();
        }
    });
    out
}
