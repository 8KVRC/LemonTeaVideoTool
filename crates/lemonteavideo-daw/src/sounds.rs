//! 音色を選ぶ所: GM の音色・内蔵のシンセ・ファイル（SoundFont など）と、トラックを足すメニュー。

use crate::view::Cx;
use eframe::egui::{self, RichText};
use lemonteavideo_i18n::{tf, tr};
use lemonteavideo_song::model::{Source, Track, TrackKind};
use lemonteavideo_song::{Op, theory_names};
use lemonteavideo_sound::{sampler, synth};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};

/// ファイルの中の音色の一覧（1 度読んだら覚えておく）
type Listed = Result<Arc<Vec<sampler::Preset>>, String>;

pub fn presets(path: &Path) -> Option<Listed> {
    static SEEN: LazyLock<Mutex<HashMap<PathBuf, Option<Listed>>>> = LazyLock::new(Default::default);
    let mut m = SEEN.lock().unwrap();
    if let Some(v) = m.get(path) {
        return v.clone();
    }
    // 大きなファイルでも画面が止まらないように、裏で読む
    m.insert(path.into(), None);
    let p = path.to_path_buf();
    std::thread::spawn(move || {
        let r = sampler::presets(&p).map(Arc::new);
        SEEN.lock().unwrap().insert(p, Some(r));
    });
    None
}

/// 音源の名前
pub fn source_name(s: &Source) -> String {
    match s {
        Source::None => tr!("音色なし").into(),
        Source::Gm { drums: true, .. } => tr!("ドラム").into(),
        Source::Gm { program, .. } => theory_names::gm(*program).into(),
        Source::Synth { preset, .. } => synth::preset(preset).map_or(preset.clone(), |p| lemonteavideo_i18n::tr(p.label).into()),
        Source::File { name, path, .. } if name.is_empty() => Path::new(path).file_stem().unwrap_or_default().to_string_lossy().into_owned(),
        Source::File { name, .. } => name.clone(),
        Source::Plugin { plugin } if plugin.name.is_empty() => plugin.id.clone(),
        Source::Plugin { plugin } => plugin.name.clone(),
        Source::Slicer { .. } => tr!("スライサー").into(),
    }
}

/// 音色を選ぶメニュー。選んだら返す
pub fn source_menu(ui: &mut egui::Ui) -> Option<Source> {
    let mut out = None;
    ui.menu_button(tr!("ドラム"), |ui| {
        if ui.button(tr!("ドラムセット (GM)")).clicked() {
            out = Some(Source::Gm { program: 0, bank: 0, drums: true });
        }
        for p in synth::PRESETS.iter().filter(|p| p.is_drums()) {
            if ui.button(lemonteavideo_i18n::tr(p.label)).clicked() {
                out = Some(Source::Synth { preset: p.id.into(), values: Default::default() });
            }
        }
    });
    for (g, name) in theory_names::gm_groups().into_iter().enumerate() {
        ui.menu_button(name, |ui| {
            for i in g as u8 * 8..g as u8 * 8 + 8 {
                if ui.button(theory_names::gm(i)).clicked() {
                    out = Some(Source::Gm { program: i, bank: 0, drums: false });
                }
            }
        });
    }
    ui.separator();
    let mut groups: Vec<&str> = synth::PRESETS.iter().filter(|p| !p.is_drums()).map(|p| p.group).collect();
    groups.dedup();
    ui.menu_button(tr!("内蔵のシンセ"), |ui| {
        for g in groups {
            ui.menu_button(lemonteavideo_i18n::tr(g), |ui| {
                for p in synth::PRESETS.iter().filter(|p| p.group == g) {
                    if ui.button(lemonteavideo_i18n::tr(p.label)).clicked() {
                        out = Some(Source::Synth { preset: p.id.into(), values: Default::default() });
                    }
                }
            });
        }
    });
    if ui.button(tr!("ファイルから (SoundFont・SFZ など)...")).clicked() {
        out = pick_file();
    }
    if out.is_some() {
        ui.close();
    }
    out
}

/// 音色を選ぶメニューの、プラグインの項目。押したら true（選ぶ窓を開く）
pub fn plugin_item(ui: &mut egui::Ui) -> bool {
    if !lemonteavideo_core::edition::PLUGINS {
        return false;
    }
    let r = ui.button(tr!("プラグインの音源 (VST3・CLAP)...")).clicked();
    if r {
        ui.close();
    }
    r
}

/// 音色のファイルを選ぶ。最初の音色になる（あとから、右の欄で選び直せる）
pub fn pick_file() -> Option<Source> {
    let f = rfd::FileDialog::new().set_title(tr!("音色のファイルを選ぶ")).add_filter(tr!("音色のファイル"), &sampler::EXTS).pick_file()?;
    Some(file_source(&f))
}

pub fn file_source(f: &Path) -> Source {
    let first = sampler::presets(f).ok().and_then(|v| v.into_iter().next());
    let (bank, program, name, drums) = first.map_or((0, 0, String::new(), false), |p| (p.bank, p.program, p.name, p.drums));
    Source::File { path: f.to_string_lossy().into_owned(), relative_path: None, home_path: None, bank, program, name, drums, values: Default::default() }
}

/// 新しいトラックの名前と一緒に足す
pub fn add(cx: &mut Cx, source: Source) {
    let name = cx.doc.fresh_name(&source_name(&source));
    cx.doc.add_track(Track { name, kind: TrackKind::Notes, source, ..Default::default() });
}

pub fn add_menu(ui: &mut egui::Ui, cx: &mut Cx) {
    ui.label(RichText::new(tr!("楽器")).weak());
    if let Some(s) = source_menu(ui) {
        add(cx, s);
    }
    if plugin_item(ui) {
        cx.view.plugs.pick = Some(crate::plugs::Pick::Source(None));
    }
    if crate::slicer_ui::item(ui) {
        cx.view.slicer.ask = Some(None);
    }
    ui.separator();
    if ui.button(tr!("音声のトラック")).on_hover_text(tr!("録音した歌や、音声のファイルを並べるトラックです。ファイルをここへドロップしても作れます")).clicked() {
        let name = cx.doc.fresh_name(tr!("音声"));
        cx.doc.add_track(Track { name, kind: TrackKind::Audio, ..Default::default() });
        ui.close();
    }
    if ui.button(tr!("バス")).on_hover_text(tr!("いくつかのトラックの音を集めて、まとめて音量やエフェクトを掛けるためのトラックです")).clicked() {
        let name = cx.doc.fresh_name(tr!("バス"));
        cx.doc.add_track(Track { name, kind: TrackKind::Bus, ..Default::default() });
        ui.close();
    }
}

/// 右の欄: ファイルの中の音色を選ぶ
pub fn file_presets(ui: &mut egui::Ui, cx: &mut Cx, track: &Track) {
    let Source::File { path, bank, program, .. } = &track.source else { return };
    let p = Path::new(path);
    ui.label(RichText::new(path).small().weak());
    match presets(p) {
        None => {
            ui.spinner();
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
        }
        Some(Err(e)) => {
            ui.colored_label(ui.visuals().error_fg_color, e);
        }
        Some(Ok(list)) => {
            ui.label(tf!("{} 個の音色", list.len()));
            egui::ScrollArea::vertical().id_salt("file-presets").max_height(220.0).auto_shrink([false, true]).show_rows(ui, 18.0, list.len(), |ui, r| {
                for x in &list[r] {
                    let on = (x.bank, x.program) == (*bank, *program);
                    if ui.selectable_label(on, format!("{:03}:{:03}  {}", x.bank, x.program, x.name)).clicked() && !on {
                        let source = Source::File { path: path.clone(), relative_path: None, home_path: None, bank: x.bank, program: x.program, name: x.name.clone(), drums: x.drums, values: Default::default() };
                        cx.doc.apply(Op::SetTrack { id: track.id.clone(), name: None, color: None, source: Some(source), fixed: None, index: None });
                    }
                }
            });
        }
    }
}
