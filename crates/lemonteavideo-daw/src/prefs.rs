//! 環境設定と、操作の一覧。

use crate::midi_in::MidiIn;
use crate::player::{Ahead, Player};
use eframe::egui::{self, RichText, vec2};
use lemonteavideo_i18n::{nt, tf, tr};
use lemonteavideo_media::ffmpeg_exe::write_setting;
use lemonteavideo_playback::output::{self, DeviceInfo, OutputMode, OutputSettings};
use lemonteavideo_plugin::gm;
use lemonteavideo_song::theory;
use lemonteavideo_sound::sampler;
use lemonteavideo_ui::{asio, outputs};
use std::path::{Path, PathBuf};

pub struct Prefs {
    pub open: bool,
    /// GM の音色: 設定の値のまま（None ははじめから入っているもの、`gm::OS` は OS のもの、ほかはファイル）
    gm: Option<String>,
    pub volume: f32,
    pub ahead: Ahead,
    devices: Option<Vec<DeviceInfo>>,
    /// 一緒に配る GM の音色があるか
    bundled: Option<bool>,
}

const VOLUME: &str = "daw_volume";
const AHEAD: &str = "daw_ahead";
const MIDDLE: &str = "daw_middle_c";

impl Prefs {
    pub fn load() -> Prefs {
        theory::set_middle(crate::setting(MIDDLE, |v| v.as_i64()).filter(|v| *v == 3).unwrap_or(4) as i32);
        Prefs {
            open: false,
            gm: crate::setting(gm::KEY, |v| v.as_str().map(String::from)).filter(|p| p == gm::OS || crate::exists(Path::new(p))),
            volume: crate::setting(VOLUME, |v| v.as_f64()).unwrap_or(0.7).clamp(0.0, 4.0) as f32,
            ahead: crate::setting(AHEAD, |v| v.as_str().map(crate::ahead_of)).unwrap_or_default(),
            devices: None,
            bundled: None,
        }
    }

    /// 選んだ GM の音色のファイル（None は、はじめのもの）
    pub fn gm(&self) -> Option<PathBuf> {
        gm::chosen(self.gm.as_deref())
    }

    /// 聞く音量を覚える（ときどき呼ぶ）
    pub fn keep(&mut self, p: &Player) {
        if (p.volume() - self.volume).abs() > 1e-4 {
            self.volume = p.volume();
            write_setting(VOLUME, (self.volume as f64).into());
        }
    }

    /// 窓。機器を開き直すなら true
    pub fn show(&mut self, ctx: &egui::Context, player: &mut Player, midi: &mut MidiIn, ai: &mut bool) -> bool {
        if !self.open {
            self.devices = None;
            return false;
        }
        let mut again = false;
        let mut open = true;
        let devices = self.devices.get_or_insert_with(output::list_devices).clone();
        egui::Window::new(tr!("環境設定")).open(&mut open).collapsible(false).resizable(false).pivot(egui::Align2::CENTER_CENTER).default_pos(ctx.content_rect().center()).show(ctx, |ui| {
            ui.set_width(520.0);
            egui::Grid::new("daw-prefs").num_columns(2).spacing(vec2(12.0, 10.0)).show(ui, |ui| {
                let now = OutputSettings::load();
                // 出力のプラグイン（LTV）は、入っているときだけ、プラグインの決めた名前で並べる
                let methods = output::plugin_output_methods();
                let used = (now.mode == OutputMode::Plugin).then(|| output::parse_plugin_device(&now.device)).flatten().and_then(|(id, _)| methods.iter().find(|m| m.0.id == id));
                let mut put = |mode: OutputMode, device: &str| {
                    OutputSettings::leave(&now.device);
                    write_setting(OutputMode::KEY, mode.as_str().into());
                    write_setting(OutputSettings::DEVICE_KEY, device.into());
                    again = true;
                };
                ui.label(tr!("音声の出力"));
                egui::ComboBox::from_id_salt("out-mode").width(300.0).selected_text(used.map_or(now.mode.label(), |m| m.1.as_str())).show_ui(ui, |ui| {
                    // WASAPI の機器は、共有モードと排他モードで同じ。ほかの方式からは、前に選んでいたもの
                    for m in OutputMode::ALL.iter().copied() {
                        if ui.selectable_label(now.mode == m, m.label()).clicked() && now.mode != m {
                            let keep = if OutputMode::ALL.contains(&now.mode) { now.device.clone() } else { OutputSettings::back(m).unwrap_or_default() };
                            put(m, &keep);
                        }
                    }
                    let m = OutputMode::Asio;
                    if asio::available() && ui.selectable_label(now.mode == m, m.label()).on_hover_text(output::asio_note()).clicked() && now.mode != m {
                        put(m, &OutputSettings::back(m).unwrap_or_else(asio::first));
                    }
                    for m in &methods {
                        let on = used.is_some_and(|u| u.0.id == m.0.id);
                        if ui.selectable_label(on, &m.1).on_hover_text(format!("{} ({})", m.0.name, m.0.vendor)).clicked() && !on {
                            put(OutputMode::Plugin, &OutputSettings::back_to(&m.0.id).unwrap_or_else(|| outputs::first(&m.0)));
                        }
                    }
                });
                ui.end_row();
                // (値の欄が何行にもなるときも、見出しは上に)
                ui.vertical(|ui| ui.label(tr!("出力先")));
                if now.mode == OutputMode::Plugin {
                    match used {
                        Some((p, _)) => {
                            if let Some(d) = outputs::devices(ui, p, &now.device, 300.0) {
                                put(OutputMode::Plugin, &d);
                            }
                            if !p.params.is_empty() {
                                ui.end_row();
                                ui.label("");
                                ui.vertical(|ui| again |= outputs::values(ui, p));
                            }
                        }
                        None => _ = ui.colored_label(ui.visuals().warn_fg_color, tr!("選んでいた出力のプラグインが見つからないため、共有モードで鳴らします。ほかの方式を選んでください")),
                    }
                } else if now.mode == OutputMode::Asio {
                    match ui.vertical(|ui| asio::settings(ui, &now.device, 260.0)).inner {
                        Some(asio::Change::Driver(d)) => put(OutputMode::Asio, &d),
                        Some(asio::Change::Values) => again = true,
                        None => {}
                    }
                } else {
                    let name = |id: &str| if id.is_empty() { tf!("既定のデバイス ({})", output::default_device_name().unwrap_or_default()) } else { devices.iter().find(|d| d.id == id).map_or_else(|| tr!("(見つかりません)").to_string(), |d| d.name.clone()) };
                    egui::ComboBox::from_id_salt("out-device").width(300.0).selected_text(name(&now.device)).truncate().show_ui(ui, |ui| {
                        for id in std::iter::once("").chain(devices.iter().map(|d| d.id.as_str())) {
                            if ui.selectable_label(now.device == id, name(id)).clicked() {
                                put(now.mode, id);
                            }
                        }
                    });
                }
                ui.end_row();
                // 選んだものと違う機器で鳴っているとき（開けなかったなど）は、理由も
                ui.label("");
                ui.vertical(|ui| match player.output() {
                    Some(o) => {
                        ui.label(RichText::new(tf!("今の出力: {} / {}", o.device_name, o.format)).small().weak());
                        if let Some(w) = &o.warning {
                            ui.add(egui::Label::new(RichText::new(w).small().color(ui.visuals().warn_fg_color)).wrap());
                        }
                    }
                    None => _ = ui.label(RichText::new(player.sounding().unwrap_or_else(|| tr!("音の出る機器がありません").into())).small().weak()),
                });
                ui.end_row();
                ui.label(tr!("先に作って溜める長さ")).on_hover_text(tr!("長いほど途切れにくく、短いほど、弾いてから聞こえるまでが早くなります。MIDI キーボードで弾いている間は、自動で短くします"));
                ui.horizontal(|ui| {
                    for a in Ahead::ALL {
                        if ui.radio(self.ahead == a, format!("{} ({} ms)", a.label(), a.ms())).clicked() {
                            self.ahead = a;
                            player.set_ahead(a);
                            write_setting(AHEAD, a.id().into());
                        }
                    }
                });
                ui.end_row();
                ui.vertical(|ui| ui.label(tr!("MIDI キーボード")).on_hover_text(tr!("USB などでつないだ MIDI キーボードやパッドで、選んでいる楽器のトラックを弾けます。一度弾いてみてから録音のボタンを押すと、そのあと弾いたとおりに音符になります")));
                ui.vertical(|ui| {
                    if let Some(s) = lemonteavideo_ui::midi::settings(ui, &midi.devices(), &midi.settings(), true) {
                        midi.change(s);
                    }
                });
                ui.end_row();
                ui.label(tr!("真ん中のドの名前")).on_hover_text(tr!("音の名前のオクターブの数え方。ソフトや楽器によって違うので、いつも使うものに合わせられます"));
                ui.horizontal(|ui| {
                    for m in [4, 3] {
                        if ui.radio(theory::middle() == m, theory::note_name(60, false, m)).clicked() {
                            theory::set_middle(m);
                            write_setting(MIDDLE, m.into());
                        }
                    }
                });
                ui.end_row();
                ui.label(tr!("GM の音色")).on_hover_text(tr!("ピアノ・ギター・ドラムなど、基本の楽器を鳴らす音色のファイル。良い SoundFont を選ぶと、全部の曲の音が良くなります"));
                let bundled = *self.bundled.get_or_insert_with(|| gm::bundled().is_some());
                let name = |g: Option<&str>| match g {
                    None if bundled => tr!("はじめから入っている音色").to_string(),
                    None | Some(gm::OS) => tr!("OS に入っている音色").to_string(),
                    Some(p) => Path::new(p).file_name().unwrap_or_default().to_string_lossy().into_owned(),
                };
                let r = egui::ComboBox::from_id_salt("gm").width(300.0).selected_text(name(self.gm.as_deref())).truncate().show_ui(ui, |ui| {
                    let mut to = None;
                    let mut row = |ui: &mut egui::Ui, g: Option<&str>| {
                        if ui.selectable_label(self.gm.as_deref() == g || !bundled && g.is_none() && self.gm.as_deref() == Some(gm::OS), name(g)).clicked() {
                            to = Some(g.map(String::from));
                        }
                    };
                    row(ui, None);
                    if bundled {
                        row(ui, Some(gm::OS));
                    }
                    if let Some(p) = self.gm.as_deref().filter(|p| *p != gm::OS) {
                        row(ui, Some(p));
                    }
                    if ui.selectable_label(false, tr!("SoundFont を選ぶ...")).clicked()
                        && let Some(f) = rfd::FileDialog::new().set_title(tr!("GM の音色のファイルを選ぶ")).add_filter(tr!("音色のファイル"), &sampler::BANKS).pick_file()
                    {
                        to = Some(Some(f.to_string_lossy().into_owned()));
                    }
                    to
                });
                if let Some(p) = self.gm.as_deref().filter(|p| *p != gm::OS) {
                    r.response.on_hover_text(p);
                }
                if let Some(g) = r.inner.flatten() {
                    self.gm = g;
                    write_setting(gm::KEY, self.gm.clone().map_or(serde_json::Value::Null, Into::into));
                    player.set_gm(self.gm());
                }
                ui.end_row();
                ui.label(tr!("テーマ"));
                lemonteavideo_ui::theme::picker(ui, "daw-theme");
                ui.end_row();
                ui.label(tr!("言語"));
                lemonteavideo_ui::lang::picker(ui, "daw-lang");
                ui.end_row();
            });
            let mut on = *ai;
            if lemonteavideo_core::edition::AI_CONTROL && ui.checkbox(&mut on, tr!("MCP からの操作を受け付ける (この PC の中だけ)")).on_hover_text(tr!("オンにすると、AI (MCP サーバー) が、この画面で開いている曲を直接編集できます。AI の編集も、Ctrl+Z で取り消せます")).changed() {
                *ai = on;
                write_setting(crate::ai_host::KEY, on.into());
                // AI が、確かめていないプラグインを信頼に足すことも、一緒に（動画編集の環境設定と同じ）
                lemonteavideo_ui::plugins::save_mcp_trust(on, None);
            }
            ui.label(RichText::new(tr!("音声の出力・MIDI キーボード・テーマ・言語・MCP の設定は、動画編集と共通です")).small().weak());
        });
        self.open = open;
        again
    }
}

const KEYS: &[(&str, &[(&str, &str)])] = &[
    (nt!("再生"), &[
        (nt!("スペース"), nt!("再生・停止")),
        ("R", nt!("録音 (止めるのも)")),
        ("Home / End", nt!("曲の頭・終わりへ")),
        ("← / →", nt!("前・次の小節へ (音符を選んでいるときは、音符を動かす)")),
        ("L", nt!("くり返しのオン・オフ")),
        ("K", nt!("メトロノーム")),
    ]),
    (nt!("トラックの並び"), &[
        (nt!("ホイール"), nt!("横に移動")),
        (nt!("Shift+ホイール"), nt!("縦に移動")),
        (nt!("Ctrl+ホイール"), nt!("拡大・縮小")),
        (nt!("何もない所のダブルクリック"), nt!("空のクリップを置く")),
        (nt!("クリップの端のドラッグ"), nt!("長さを変える")),
        (nt!("コード・場面のドラッグ"), nt!("動かす (コードは、端を引くと長さが変わる)")),
        (nt!("コード・場面の段のダブルクリック"), nt!("書く・書き直す・名前を付ける")),
        (nt!("Alt+ドラッグ"), nt!("写しを作る")),
        ("V / C", nt!("選ぶ / カット (クリックで分ける・なぞった所を切り取る)")),
        ("B", nt!("描く (オートメーションの段に、なぞって曲線を描く)")),
        ("S", nt!("再生位置で分ける")),
        ("T", nt!("次のテイク (同じ所を重ねて録ったもの)")),
    ]),
    (nt!("ピアノロール"), &[
        ("B / V / E", nt!("描く / 選ぶ / 消す")),
        (nt!("ホイール"), nt!("縦に移動 (Shift で横、Ctrl で横の拡大、Alt で縦の拡大)")),
        ("↑ / ↓", nt!("選んだ音符を半音動かす (Shift で 1 オクターブ)")),
        ("Q", nt!("始まりをそろえる")),
        (nt!("Shift+クリック"), nt!("選ぶ音符を足す・外す")),
    ]),
    (nt!("MIDI キーボード"), &[
        (nt!("鍵盤・パッド"), nt!("選んでいる楽器のトラックを弾く")),
        ("R", nt!("弾いたとおりに、音符を録る (楽器のトラックを選んでいるとき)")),
        (nt!("ペダル"), nt!("ステップ入力の間は、休符の分だけ進む")),
    ]),
    (nt!("スライサーの窓"), &[
        (nt!("スペース"), nt!("なぞった範囲か、選んだスライスを聞く・止める")),
        ("Enter", nt!("なぞった範囲をスライスにする")),
        (nt!("波形のダブルクリック"), nt!("両どなりの音の始まりの間を選ぶ")),
        (nt!("Shift+ドラッグ"), nt!("音の始まりなどに吸い付けずに動かす")),
        (nt!("Ctrl+ホイール"), nt!("拡大・縮小")),
    ]),
    (nt!("そのほか"), &[
        ("Ctrl+Z / Ctrl+Y", nt!("取り消し・やり直し")),
        ("Ctrl+C / X / V / D", nt!("コピー・切り取り・貼り付け・すぐ後ろに複製")),
        ("Ctrl+S / Ctrl+E", nt!("保存・書き出し")),
        ("X", nt!("下の画面を切り替える")),
    ]),
];

pub fn keys_window(ctx: &egui::Context, open: &mut bool) {
    egui::Window::new(tr!("操作の一覧")).open(open).collapsible(false).resizable(false).pivot(egui::Align2::CENTER_CENTER).default_pos(ctx.content_rect().center()).show(ctx, |ui| {
        egui::Grid::new("daw-keys").num_columns(2).spacing(vec2(24.0, 4.0)).show(ui, |ui| {
            for (head, list) in KEYS {
                ui.label(RichText::new(lemonteavideo_i18n::tr(head)).strong());
                ui.end_row();
                for (k, t) in *list {
                    ui.label(lemonteavideo_i18n::tr(k));
                    ui.label(lemonteavideo_i18n::tr(t));
                    ui.end_row();
                }
            }
        });
    });
}
