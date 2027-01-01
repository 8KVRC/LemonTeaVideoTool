//! lemonteavideo-daw: 音声編集（作曲・ミックス・編集）。設計は `docs/DAW.md`。
//!
//! 使い方: lemonteavideo-daw [曲・音声・MIDI のファイル]...（またはウィンドウにドロップ）

// コンソールの窓を出さない（起動画面から起動したときに）
#![windows_subsystem = "windows"]

#[macro_use]
extern crate lemonteavideo_i18n;

mod ai_host;
mod align_ui;
mod ara_ui;
mod arrange;
mod autos;
mod bars;
mod batch_ui;
mod compose;
mod corpus;
mod corpus_ui;
mod curve;
mod delay;
mod doc;
mod drums;
mod export_ui;
mod files;
mod gear;
mod headless;
mod film_ui;
mod inspect;
mod karaoke;
mod lag_ui;
mod level_ui;
mod midi_in;
mod midi_rec;
mod mixer;
mod parts;
mod player;
mod plugs;
mod prefs;
mod rec_ui;
mod recorder;
mod reel;
mod roll;
mod second;
mod selftest;
mod sheet_ui;
mod slicer_ui;
mod song_rec;
mod sounds;
mod takes;
mod tags_ui;
mod takes_ui;
mod view;
mod voice;

use lemonteavideo_core::edition;
use crate::doc::Doc;
use crate::files::AutoSave;
use crate::player::{Ahead, Player};
use crate::view::{Cx, Hand, Pane, Tool};
use eframe::egui::{self, Key, RichText, vec2};
use lemonteavideo_media::midi::State;
use lemonteavideo_song::model::{Click, KeyAt};
use lemonteavideo_song::{Meter, Op, Scale, Song, Tempo, Tick, Tonality, io, theory};
use lemonteavideo_ui::icons::{self, Icon};
use lemonteavideo_ui::theme::{Pal, primary_button};
use std::path::{Path, PathBuf};
use std::time::Instant;

fn main() -> eframe::Result<()> {
    // 受け取ったプロジェクトのフォルダに仕込まれた DLL を読まない（どの DLL を読むよりも先に）
    lemonteavideo_media::dll_search::guard();
    lemonteavideo_ui::lang::load();
    // プラグインを調べる・画面を撮る、別のプロセス（落ちても、本体は続く）
    let own: Vec<String> = std::env::args().skip(1).take(3).collect();
    match &own[..] {
        [a, f, ..] if a == "--plugin-scan" => std::process::exit(lemonteavideo_plugin::scan::child_main(Path::new(f))),
        [a, id, out] if a == "--plugin-shot" => std::process::exit(plugs::shoot(id, Path::new(out))),
        _ => {}
    }
    lemonteavideo_ui::attach_parent_console();
    lemonteavideo_media::crash::install(tr!("音声編集"));
    let mut files = Vec::new();
    let mut test = None;
    let mut record = false;
    let mut probe = None;
    let mut bench = false;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--autotest" => test = args.next().map(PathBuf::from),
            "--record" => record = true,
            // 確かめ用: 今の機器で本当に録って、曲をそこへ保存して閉じる
            "--autotest-record" => probe = args.next().map(PathBuf::from),
            // 確かめ用: 渡した曲を鳴らしながら画面を動かして、1 コマにかかる時間を出して閉じる
            "--autotest-bench" => bench = true,
            "--render" => {
                let (Some(song), Some(out)) = (args.next(), args.next()) else { std::process::exit(2) };
                let code = headless::render(Path::new(&song), Path::new(&out));
                lemonteavideo_media::child::end_all();
                lemonteavideo_plugin::live::quit(code, std::time::Duration::from_secs(10));
                std::process::exit(code);
            }
            s if s.starts_with("--") => {}
            s => files.push(PathBuf::from(s)),
        }
    }
    // 起動画面の「録音」からは、録音だけの小さな窓
    let (size, title, id) = if record { ([720.0, 880.0], tf!("{} - 録音", lemonteavideo_ui::APP_TITLE), "record") } else { ([1500.0, 920.0], tf!("{} - 音声編集", lemonteavideo_ui::APP_TITLE), "daw") };
    let mut options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_icon(std::sync::Arc::new(lemonteavideo_ui::app_icon())).with_inner_size(size).with_min_inner_size([520.0, 480.0]).with_title(title).with_drag_and_drop(true),
        ..Default::default()
    };
    lemonteavideo_ui::remember_window(&mut options, id, test.is_some());
    lemonteavideo_ui::wgpu_backend(&mut options);
    lemonteavideo_ui::gpu_recover::enable(tr!("音声編集"), None);
    let r = eframe::run_native(
        "lemonteavideo-daw",
        options,
        Box::new(move |cc| {
            lemonteavideo_ui::load_window(cc.storage);
            lemonteavideo_ui::install_ui_font(&cc.egui_ctx);
            lemonteavideo_ui::theme::load(&cc.egui_ctx);
            lemonteavideo_ui::scroll::install(&cc.egui_ctx);
            // 文字や数字を打っている途中でほかの所を押したら、押したときに決める（離したときだと、ドラッグでは打ったままになり、
            // パッドなどでは、次に選んだものに入る）
            cc.egui_ctx.options_mut(|o| o.input_options.surrender_focus_on = egui::SurrenderFocusOn::Presses);
            #[cfg(not(ltv_legacy))]
            if let Some(rs) = &cc.wgpu_render_state {
                lemonteavideo_ui::gpu_errors::watch(&rs.device, tr!("音声編集"));
                let info = rs.adapter.get_info();
                eprintln!("画面の描画: {} ({:?})", info.name, info.backend);
                // スライサーの映像の読み方（内蔵の GPU だけなら、CPU で。動画編集と同じ）
                lemonteavideo_media::hw::set_render_gpu(&info.name, info.vendor, info.device, info.device_type == eframe::wgpu::DeviceType::IntegratedGpu);
                lemonteavideo_media::crash::set_context(tr!("画面の描画"), tf!("{} ({:?}、ドライバー {})", info.name, info.backend, info.driver_info));
            }
            if record {
                return Ok(Box::new(rec_ui::RecApp::new(&cc.egui_ctx, test)));
            }
            let mut a = App::new(&cc.egui_ctx, files, test);
            a.cx.player.window = window(cc);
            a.probe = probe.map(selftest::RecProbe::new);
            a.bench = bench.then(selftest::Bench::new);
            Ok(Box::new(a))
        }),
    );
    // プラグインを使っていれば、片付けてから、その場で終わる
    lemonteavideo_media::child::end_all();
    lemonteavideo_plugin::live::quit(r.is_err() as i32, std::time::Duration::from_secs(5));
    r
}

/// 本体の窓の番号
#[cfg(ltv_legacy)]
fn window(cc: &eframe::CreationContext) -> usize {
    cc.hwnd()
}

#[cfg(not(ltv_legacy))]
fn window(cc: &eframe::CreationContext) -> usize {
    use eframe::wgpu::rwh::{HasWindowHandle, RawWindowHandle};
    match cc.window_handle().map(|h| h.as_raw()) {
        Ok(RawWindowHandle::Win32(h)) => h.hwnd.get() as usize,
        _ => 0,
    }
}

/// 曲を替える前の確認のあとに、すること
#[derive(Clone, Debug)]
enum Next {
    New,
    Open(PathBuf),
    /// 自動保存から戻す
    Restore(files::Left),
    Close,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Focus {
    Arrange,
    Roll,
}

struct App {
    cx: Cx,
    prefs: prefs::Prefs,
    export: export_ui::ExportUi,
    batch: batch_ui::BatchUi,
    autosave: AutoSave,
    left: Vec<files::Left>,
    ask: Option<Next>,
    /// 録音を止めて、曲に置いてからすること
    after: Option<Next>,
    /// 確認が済んで、閉じてよい
    leave: bool,
    /// 書き出している間に閉じようとしたときの確認
    close: lemonteavideo_ui::close_guard::CloseGuard,
    focus: Focus,
    song_window: bool,
    credits: bool,
    keys_window: bool,
    /// 遅れの内訳の窓
    lags: bool,
    karaoke: karaoke::Karaoke,
    /// スライサーの映像の窓と、そのコマの置き場
    film: film_ui::Film,
    reels: reel::Reels,
    sheet: sheet_ui::SheetUi,
    plugs: plugs::Plugs,
    rec: song_rec::SongRec,
    /// MIDI キーボードなど
    midi: midi_in::MidiIn,
    midi_rec: midi_rec::MidiRec,
    /// トラックの並びの範囲（落としたファイルの置き場所を決める）
    body: egui::Rect,
    title: String,
    ai: ai_host::AiHost,
    checked: Instant,
    /// 前のフレームで、窓が前面にあったか
    focused: bool,
    test: Option<selftest::Test>,
    probe: Option<selftest::RecProbe>,
    bench: Option<selftest::Bench>,
    surface_retry: lemonteavideo_ui::gpu_errors::SurfaceRetry,
    gpu_recover: lemonteavideo_ui::gpu_recover::GpuRecover,
}

impl App {
    fn new(ctx: &egui::Context, list: Vec<PathBuf>, test: Option<PathBuf>) -> App {
        let prefs = prefs::Prefs::load();
        let doc = Doc::new(Song::default(), None);
        let player = Player::new(doc.song(), prefs.gm(), prefs.volume, prefs.ahead, test.is_some());
        let midi = midi_in::MidiIn::new(ctx, player.hands(), test.is_some());
        let mut a = App {
            cx: Cx::new(doc, player),
            prefs,
            export: Default::default(),
            batch: Default::default(),
            autosave: AutoSave::new(test.is_none()),
            left: if test.is_none() && list.is_empty() { AutoSave::left() } else { vec![] },
            ask: None,
            after: None,
            leave: false,
            close: Default::default(),
            focus: Focus::Arrange,
            song_window: false,
            credits: false,
            keys_window: false,
            lags: false,
            karaoke: Default::default(),
            film: Default::default(),
            reels: reel::Reels::new(ctx),
            sheet: Default::default(),
            plugs: plugs::Plugs::new(test.is_some()),
            rec: song_rec::SongRec::new(test.is_some()),
            midi,
            midi_rec: Default::default(),
            body: egui::Rect::NOTHING,
            title: String::new(),
            ai: ai_host::AiHost::new(ctx, test.is_none() && edition::AI_CONTROL),
            checked: Instant::now(),
            focused: true,
            test: test.map(selftest::Test::new),
            probe: None,
            bench: None,
            surface_retry: Default::default(),
            gpu_recover: Default::default(),
        };
        a.receive(list, None);
        a
    }

    /// ファイルを受け取る（起動の引数・ドロップ）。曲のファイルなら開き、ほかは今の曲に読み込む
    fn receive(&mut self, list: Vec<PathBuf>, at: Option<egui::Pos2>) {
        if let Some(p) = list.iter().find(|p| files::is_song(p)) {
            return self.request(Next::Open(p.clone()));
        }
        if list.is_empty() {
            return;
        }
        let (track, tick) = match at {
            Some(p) => arrange::place(&mut self.cx, self.body, p),
            None => (None, self.cx.view.cursor.round() as Tick),
        };
        files::import(&mut self.cx, list, track, tick);
    }

    /// 弾いて録れるときの、先のトラック: 弾いたことのある MIDI の機器がつながっていて、楽器のトラックを選んでいる（歌などのトラックなら、マイクで録る）
    fn midi_track(&self) -> Option<String> {
        self.cx.doc.track.clone().filter(|t| self.midi.known() && midi_in::plays(self.cx.doc.song(), t))
    }

    /// 録音のボタンと R
    fn record(&mut self, ctx: &egui::Context) {
        if self.midi_rec.on() {
            self.midi_rec.stop(&mut self.cx);
        } else if let Some(t) = self.midi_track().filter(|_| !self.rec.busy()) {
            self.midi_rec.start(&mut self.cx, &t, self.rec.lead);
        } else {
            self.rec.press(ctx, &mut self.cx);
        }
    }

    /// 保存していなければ、確かめてから
    fn request(&mut self, n: Next) {
        self.midi_rec.stop(&mut self.cx);
        plugs::settle(&mut self.cx);
        if self.rec.busy() {
            // 録っているものを、今の曲に置いてから
            self.after = Some(n);
        } else if self.cx.doc.dirty() && self.test.is_none() {
            self.ask = Some(n);
        } else {
            self.go(n);
        }
    }

    fn go(&mut self, n: Next) {
        match n {
            Next::New => self.set(Doc::new(Song::default(), None)),
            Next::Open(p) => match Doc::open(&p) {
                Ok(d) => {
                    self.set(d);
                    files::remember(&p);
                    if self.cx.doc.song().mended {
                        self.cx.complain(tr!("ファイルの中に正しくない値があったので、直して開きました。元のファイルは、保存するまで変わりません"));
                    }
                    let gone = files::missing(&self.cx.doc);
                    if !gone.is_empty() {
                        self.cx.complain(tf!("見つからない素材が {} 個あります: {}", gone.len(), gone[0]));
                    }
                }
                Err(e) => self.cx.complain(e),
            },
            Next::Restore(l) => match l.load() {
                Ok(s) => {
                    let mut d = Doc::new(s, l.path.clone());
                    d.unsaved();
                    self.set(d);
                    // 次に書くまでの間に落ちても戻せるように、この窓の自動保存として引き継ぐ
                    self.autosave.adopt(&l);
                    self.left.retain(|x| x.file != l.file);
                    self.cx.say(tr!("自動保存から戻しました。よければ保存してください"));
                }
                Err(e) => self.cx.complain(e),
            },
            Next::Close => self.leave = true,
        }
    }

    fn set(&mut self, d: Doc) {
        self.autosave.clear();
        self.cx.swap(d);
        // 前の曲の題名・トラック・名前が残らないように
        self.sheet.renew();
        self.karaoke.renew();
        self.film.renew();
        self.export.close();
        self.cx.player.bank().refresh(self.cx.doc.song());
    }

    /// 保存する。`other` なら、名前を付けて。できたら true
    fn save(&mut self, other: bool) -> bool {
        let path = match self.cx.doc.path.clone().filter(|_| !other) {
            Some(p) => p,
            None => {
                let mut d = rfd::FileDialog::new().set_title(tr!("曲を保存")).add_filter(tr!("作曲プロジェクト"), &[io::EXT]).set_file_name(format!("{}.{}", lemonteavideo_sound::export::file_name(&self.cx.doc.title()), io::EXT));
                if let Some(f) = self.cx.doc.path.as_ref().and_then(|p| p.parent()) {
                    d = d.set_directory(f);
                }
                match d.save_file() {
                    Some(p) => p,
                    None => return false,
                }
            }
        };
        plugs::settle(&mut self.cx);
        match self.cx.doc.save(&path) {
            Ok(()) => {
                self.keep_saved(&path);
                self.cx.say(tf!("保存しました: {}", path.display()));
                true
            }
            Err(e) => {
                self.cx.complain(e);
                false
            }
        }
    }

    /// 保存したあとの片付け（自動保存を消して、最近使った曲に入れる）
    fn keep_saved(&mut self, path: &Path) {
        self.autosave.clear();
        files::remember(path);
    }

    fn open_dialog(&mut self) {
        if let Some(p) = rfd::FileDialog::new().set_title(tr!("曲を開く")).add_filter(tr!("作曲プロジェクト"), &[io::EXT]).pick_file() {
            self.request(Next::Open(p));
        }
    }

    fn import_dialog(&mut self) {
        let all: Vec<&str> = files::AUDIO.iter().chain(files::MIDI).chain(&lemonteavideo_song::singers::EXTS).chain(&lemonteavideo_sound::sampler::EXTS).copied().collect();
        if let Some(v) = rfd::FileDialog::new().set_title(tr!("読み込むファイルを選ぶ")).add_filter(tr!("音声・MIDI・音色のファイル"), &all).pick_files() {
            self.receive(v, None);
        }
    }

    fn menu(&mut self, ui: &mut egui::Ui) {
        egui::MenuBar::new().ui(ui, |ui| {
            ui.menu_button(tr!("ファイル"), |ui| {
                if ui.button(tr!("新しい曲 (Ctrl+N)")).clicked() {
                    self.request(Next::New);
                    ui.close();
                }
                if ui.button(tr!("開く... (Ctrl+O)")).clicked() {
                    ui.close();
                    self.open_dialog();
                }
                ui.menu_button(tr!("最近使った曲"), |ui| {
                    let v = files::recent();
                    if v.is_empty() {
                        ui.label(RichText::new(tr!("まだありません")).weak());
                    }
                    for p in v {
                        if ui.button(p.file_stem().unwrap_or_default().to_string_lossy()).on_hover_text(p.to_string_lossy()).clicked() {
                            self.request(Next::Open(p));
                            ui.close();
                        }
                    }
                });
                ui.separator();
                if ui.button(tr!("保存 (Ctrl+S)")).clicked() {
                    ui.close();
                    self.save(false);
                }
                if ui.button(tr!("名前を付けて保存... (Ctrl+Shift+S)")).clicked() {
                    ui.close();
                    self.save(true);
                }
                ui.separator();
                if ui.button(tr!("音声・MIDI・音色のファイルを読み込む...")).clicked() {
                    ui.close();
                    self.import_dialog();
                }
                if ui.button(tr!("録音をまとめて直す...")).on_hover_text(tr!("1 文ずつ録ったファイルなどを、1 つのトラックに並べて、前後の無音と音量をそろえます")).clicked() {
                    self.batch.show_for(true);
                    ui.close();
                }
                if ui.button(tr!("MIDI ファイルに書き出す...")).clicked() {
                    ui.close();
                    self.save_midi();
                }
                if ui.button(tr!("楽譜に書き出す (PDF・SVG)...")).clicked() {
                    self.sheet.open = true;
                    ui.close();
                }
                if ui.button(tr!("音声の書き出し... (Ctrl+E)")).clicked() {
                    ui.close();
                    self.export.open(&self.cx);
                }
                ui.separator();
                if ui.button(tr!("曲の設定...")).clicked() {
                    self.song_window = true;
                    ui.close();
                }
                if edition::PLUGINS && ui.button(tr!("プラグインの管理...")).clicked() {
                    self.cx.view.plugs.manage = true;
                    ui.close();
                }
                if ui.button(tr!("環境設定...")).clicked() {
                    self.prefs.open = true;
                    ui.close();
                }
            });
            ui.menu_button(tr!("編集"), |ui| {
                for redo in [false, true] {
                    let what = if redo { self.cx.doc.editor.can_redo() } else { self.cx.doc.editor.can_undo() }.map(str::to_string);
                    let name = if redo { tr!("やり直し (Ctrl+Y)") } else { tr!("取り消し (Ctrl+Z)") };
                    if ui.add_enabled(what.is_some(), egui::Button::new(match &what { Some(w) => format!("{name}: {w}"), None => name.to_string() })).clicked() {
                        self.undo(redo);
                        ui.close();
                    }
                }
                ui.separator();
                for (t, k) in [(tr!("切り取り (Ctrl+X)"), Key::X), (tr!("コピー (Ctrl+C)"), Key::C), (tr!("貼り付け (Ctrl+V)"), Key::V), (tr!("すぐ後ろに複製 (Ctrl+D)"), Key::D), (tr!("全部選ぶ (Ctrl+A)"), Key::A)] {
                    if ui.button(t).clicked() {
                        self.edit(ui.ctx(), k);
                        ui.close();
                    }
                }
                if ui.button(tr!("消す (Delete)")).clicked() {
                    self.delete();
                    ui.close();
                }
                ui.separator();
                if ui.button(tr!("再生位置で分ける (S)")).clicked() {
                    self.cx.split_here();
                    ui.close();
                }
                if ui.button(tr!("ノーマライズ (音量をそろえる)...")).clicked() {
                    level_ui::start(ui.ctx(), &mut self.cx);
                    ui.close();
                }
                ui.separator();
                if ui.button(tr!("トランスポーズ (キー変更)...")).clicked() {
                    self.cx.view.transpose.open = true;
                    ui.close();
                }
            });
            ui.menu_button(tr!("トラック"), |ui| {
                sounds::add_menu(ui, &mut self.cx);
                ui.separator();
                if ui.add_enabled(!self.rec.busy() && !self.midi_rec.on(), egui::Button::new(tr!("録音の設定..."))).clicked() {
                    self.rec.show_window(ui.ctx(), &self.cx);
                    ui.close();
                }
            });
            ui.menu_button(tr!("表示"), |ui| {
                if ui.checkbox(&mut self.sheet.open, tr!("楽譜")).clicked() {
                    ui.close();
                }
                if ui.checkbox(&mut self.lags, tr!("遅れの内訳")).on_hover_text(tr!("弾いてから聞こえるまでの長さと、トラック・エフェクトごとの遅れを出します")).clicked() {
                    ui.close();
                }
                if ui.checkbox(&mut self.cx.view.film, tr!("スライサーの映像")).on_hover_text(tr!("鳴っているスライスの映像を、曲に合わせて別の窓に出します")).clicked() {
                    ui.close();
                }
                if ui.checkbox(&mut self.karaoke.open, tr!("カラオケ表示 (歌詞と音程)")).on_hover_text(tr!("選んだトラックの歌詞と音程バーを、曲に合わせて別の窓に出します")).clicked() {
                    ui.close();
                }
            });
            ui.menu_button(tr!("ヘルプ"), |ui| {
                if ui.button(tr!("操作の一覧")).clicked() {
                    self.keys_window = true;
                    ui.close();
                }
                if ui.button(tr!("ライセンスと謝辞")).clicked() {
                    self.credits = true;
                    ui.close();
                }
            });
        });
    }

    fn save_midi(&mut self) {
        let name = format!("{}.mid", lemonteavideo_sound::export::file_name(&self.cx.doc.title()));
        if let Some(p) = rfd::FileDialog::new().set_title(tr!("MIDI ファイルに書き出す")).add_filter("MIDI", &["mid"]).set_file_name(name).save_file() {
            match io::write_atomic(&p, &lemonteavideo_song::midi::write(self.cx.doc.song(), None)) {
                Ok(()) => self.cx.say(tf!("書き出しました: {}", p.display())),
                Err(e) => self.cx.complain(tf!("{} に保存できません: {e}", p.display())),
            }
        }
    }

    /// 閉じる前に、弾いて録っているものを終える
    fn end_take(&mut self) {
        if self.midi_rec.on() {
            // 窓をしまっている間は描かれないので、その間に弾いたものを受け取ってから
            let ctx = self.midi.ctx();
            self.midi.tick(&ctx, &mut self.cx, true);
            self.midi_rec.tick(&mut self.cx);
        }
        self.midi_rec.stop(&mut self.cx);
    }

    fn undo(&mut self, redo: bool) {
        // 弾いて録っていれば、止めてから（取り消すのは、録ったもの。まだ何も弾いていなければ、止めるだけ）
        if self.midi_rec.on() && !self.midi_rec.stop(&mut self.cx) {
            return;
        }
        self.midi_rec.done = false;
        match self.cx.doc.undo(redo) {
            Some(w) => self.cx.say(if redo { tf!("やり直しました: {w}") } else { tf!("取り消しました: {w}") }),
            None => self.cx.say(if redo { tr!("やり直すものがありません") } else { tr!("取り消すものがありません") }),
        }
    }

    /// 切り取り・コピー・貼り付け・複製・全部選ぶ（触っている画面のものに）
    fn edit(&mut self, ctx: &egui::Context, k: Key) {
        let cx = &mut self.cx;
        let low = self.focus == Focus::Roll && cx.view.pane == Pane::Roll;
        // 音単位の編集では、全部選ぶだけ（ほかは、クリップに）
        if low
            && k == Key::A
            && let Some(v) = cx.doc.opened().and_then(|(_, c)| c.as_audio().and_then(|a| a.voice.clone()))
        {
            cx.doc.notes = v.notes.iter().map(|n| n.id).collect();
            return;
        }
        let roll = low && cx.doc.opened().is_some_and(|(_, c)| c.as_notes().is_some());
        // OS のクリップボードにも文字を入れておく（空か画像だと、貼り付けのキーが届かない）
        if matches!(k, Key::C | Key::X) {
            let (notes, clips) = (cx.doc.notes.len(), cx.doc.clips.len());
            if roll && notes > 0 {
                ctx.copy_text(tf!("{} 個の音符", notes));
            } else if !roll && clips > 0 {
                ctx.copy_text(tf!("{n} 個のクリップ", n = clips));
            }
        }
        match (k, roll) {
            (Key::C, true) => roll::copy(cx),
            (Key::X, true) => {
                roll::copy(cx);
                cx.doc.delete_notes();
            }
            (Key::V, true) => roll::paste(cx),
            (Key::D, true) => roll::duplicate(cx),
            (Key::A, true) => cx.doc.notes = cx.doc.opened().and_then(|(_, c)| c.as_notes().map(|n| n.list.iter().map(|x| x.id).collect())).unwrap_or_default(),
            (Key::C, _) => cx.copy_clips(),
            (Key::X, _) => {
                cx.copy_clips();
                cx.doc.delete_clips();
            }
            (Key::V, _) => {
                let map = cx.doc.map();
                let at = cx.now();
                let step = cx.view.snap.step(&cx.view.span, &map, at as Tick);
                cx.paste_clips(view::snap(&map, at, step));
            }
            (Key::D, _) => cx.duplicate_clips(),
            (Key::A, _) => cx.doc.clips = cx.doc.song().tracks.iter().flat_map(|t| &t.clips).map(|c| c.id.clone()).collect(),
            _ => {}
        }
    }

    fn delete(&mut self) {
        // 下の画面に触っている間は、並びのクリップは消さない（音符を消したあとの、もう 1 度の Delete などで）
        if self.focus == Focus::Arrange {
            self.cx.doc.delete_clips();
        } else if self.cx.view.pane == Pane::Roll && !self.cx.doc.notes.is_empty() {
            self.cx.doc.delete_notes();
            voice::mute(&mut self.cx);
        }
    }

    fn shortcuts(&mut self, ctx: &egui::Context) {
        if ctx.egui_wants_keyboard_input() || self.rec.open || self.cx.view.rename.is_some() || self.ask.is_some() || self.export.busy() || self.prefs.open {
            return;
        }
        let (pressed, m) = ctx.input(|i| (i.events.iter().filter_map(|e| if let egui::Event::Key { key, pressed: true, repeat, .. } = e { Some((*key, *repeat)) } else { None }).collect::<Vec<_>>(), lemonteavideo_ui::key_modifiers(i)));
        // コピーなどは、キーでなく専用の知らせで届くことがある
        let (copy, cut, paste) = ctx.input(|i| (i.events.contains(&egui::Event::Copy), i.events.contains(&egui::Event::Cut), i.events.iter().any(|e| matches!(e, egui::Event::Paste(_) | egui::Event::PasteImage(_)))));
        for (on, k) in [(copy, Key::C), (cut, Key::X), (paste, Key::V)] {
            if on {
                self.edit(ctx, k);
            }
        }
        let roll = self.focus == Focus::Roll && self.cx.view.pane == Pane::Roll && self.cx.doc.open.is_some();
        for (k, again) in pressed {
            // 押したままの間のくり返しは、動かすものと、取り消し・やり直しだけに効かせる
            if again && !matches!(k, Key::ArrowUp | Key::ArrowDown | Key::ArrowLeft | Key::ArrowRight) && !(m.command && matches!(k, Key::Z | Key::Y)) {
                continue;
            }
            match (k, m.command, m.shift) {
                (Key::Z, true, false) => self.undo(false),
                (Key::Y, true, _) | (Key::Z, true, true) => self.undo(true),
                (Key::S, true, s) => drop(self.save(s)),
                (Key::O, true, _) => self.open_dialog(),
                (Key::N, true, _) => self.request(Next::New),
                (Key::E, true, _) => self.export.open(&self.cx),
                (Key::A | Key::D, true, _) => self.edit(ctx, k),
                (Key::ArrowUp | Key::ArrowDown, false, s) if roll && !self.cx.doc.notes.is_empty() => {
                    let up = if k == Key::ArrowUp { 1 } else { -1 };
                    roll::shift(&mut self.cx, if s { 12 } else { 1 } * up, 0);
                    voice::shift(&mut self.cx, if s { 12.0 } else if m.alt { 0.1 } else { 1.0 } * up as f64);
                }
                (Key::ArrowLeft | Key::ArrowRight, false, _) if roll && !self.cx.doc.notes.is_empty() => {
                    let map = self.cx.doc.map();
                    let at = self.cx.now() as Tick;
                    let step = if drums::shown(&self.cx) { drums::step(&self.cx, &map, at) } else { self.cx.view.roll_snap.step(&self.cx.view.roll, &map, at) }.max(1);
                    roll::shift(&mut self.cx, 0, if k == Key::ArrowRight { step } else { -step });
                }
                (Key::ArrowLeft | Key::ArrowRight, false, _) => {
                    let map = self.cx.doc.map();
                    let now = self.cx.now().round() as Tick;
                    let (bar, beat, rest) = map.bar_beat(now);
                    let to = if k == Key::ArrowRight { map.bar_start(bar + 1) } else if beat > 0 || rest > 0 { map.bar_start(bar) } else { map.bar_start((bar - 1).max(0)) };
                    self.cx.seek(to as f64);
                }
                (Key::Space, false, _) if self.midi_rec.on() => _ = self.midi_rec.stop(&mut self.cx),
                (Key::Space, false, _) if self.rec.busy() => {
                    if self.rec.recording() {
                        self.rec.stop(ctx, &mut self.cx);
                    }
                }
                (Key::R, false, _) => self.record(ctx),
                (Key::Space, false, _) => {
                    let on = !self.cx.player.playing();
                    self.cx.play(on);
                }
                (Key::Home, _, _) => self.cx.seek(0.0),
                (Key::End, _, _) => {
                    let map = self.cx.doc.map();
                    let end = self.cx.doc.song().end(&map);
                    self.cx.seek(end as f64);
                }
                (Key::Delete | Key::Backspace, false, _) => self.delete(),
                (Key::S, false, _) => self.cx.split_here(),
                (Key::T, false, _) => takes_ui::next(&mut self.cx),
                // カットと選ぶは、動画編集と同じキー
                (Key::C, false, _) => self.cx.view.hand = Hand::Cut,
                (Key::Escape, ..) => self.cx.view.hand = Hand::Select,
                (Key::L, false, _) => self.cx.view.cycle_on = !self.cx.view.cycle_on,
                (Key::K, false, _) => self.click(),
                (Key::B, false, _) => (self.cx.view.tool, self.cx.view.hand) = (Tool::Draw, Hand::Draw),
                (Key::V, false, _) => (self.cx.view.tool, self.cx.view.hand) = (Tool::Select, Hand::Select),
                (Key::E, false, _) => self.cx.view.tool = Tool::Erase,
                // （録り終わったあとは、並びの側に触っていても、選んである録った音符をそろえられる）
                (Key::Q, false, _) if roll || self.cx.view.pane == Pane::Roll && !self.cx.doc.notes.is_empty() => {
                    let map = self.cx.doc.map();
                    roll::quantize(&mut self.cx, &map, 1.0, false);
                }
                (Key::X, false, _) => {
                    self.cx.view.pane = match self.cx.view.pane {
                        Pane::Roll => Pane::Compose,
                        Pane::Compose => Pane::Mixer,
                        Pane::Mixer => Pane::Roll,
                    }
                }
                _ => {}
            }
        }
    }

    fn click(&mut self) {
        let mut cue = self.cx.doc.song().cue.clone();
        cue.click = Click { on: !cue.click.on, ..cue.click };
        self.cx.doc.apply(Op::SetCue { cue });
    }

    /// 再生と、曲の速さ・調など
    fn transport(&mut self, ui: &mut egui::Ui) {
        let song = self.cx.doc.song().clone();
        let map = self.cx.doc.map();
        let now = self.cx.now();
        let at = now.round() as Tick;
        ui.horizontal(|ui| {
            ui.set_min_height(40.0);
            ui.spacing_mut().item_spacing.x = 4.0;
            if icons::button(ui, Icon::Undo, false, tr!("取り消し (Ctrl+Z)")).clicked() {
                self.undo(false);
            }
            if icons::button(ui, Icon::Redo, false, tr!("やり直し (Ctrl+Y)")).clicked() {
                self.undo(true);
            }
            ui.separator();
            if icons::button(ui, Icon::ToStart, false, tr!("頭へ (Home)")).clicked() {
                self.cx.seek(0.0);
            }
            let on = self.cx.player.playing();
            if icons::button_text(ui, if on { Icon::Stop } else { Icon::Play }, if on { tr!("停止") } else { tr!("再生") }, on, tr!("再生・停止 (スペース)")).clicked() {
                if self.midi_rec.on() {
                    self.midi_rec.stop(&mut self.cx);
                } else if self.rec.recording() {
                    self.rec.stop(ui.ctx(), &mut self.cx);
                } else if !self.rec.busy() {
                    self.cx.play(!on);
                }
            }
            let to = self.midi_track();
            let name = to.as_ref().and_then(|t| song.track(t)).map(|t| doc::track_name(t).to_string());
            let r = self.rec.button(ui, name.as_deref(), self.midi_rec.on());
            if r.clicked() {
                self.record(ui.ctx());
            }
            if to.is_some() {
                r.context_menu(|ui| {
                    self.rec.lead_menu(ui);
                    ui.separator();
                    if ui.add_enabled(!self.midi_rec.on() && !self.rec.busy(), egui::Button::new(tr!("マイクで録る..."))).clicked() {
                        self.rec.show_window(ui.ctx(), &self.cx);
                        ui.close();
                    }
                });
            } else if r.secondary_clicked() && !self.rec.busy() {
                self.rec.show_window(ui.ctx(), &self.cx);
            }
            if icons::button(ui, Icon::Repeat, self.cx.view.cycle_on, tr!("くり返し (L)。範囲は、トラックの上の細い帯のドラッグで決めます")).clicked() {
                self.cx.view.cycle_on = !self.cx.view.cycle_on;
                if self.cx.view.cycle.is_none() {
                    let a = map.bar_of(at).0;
                    self.cx.view.cycle = Some((a, map.bar_start(map.bar_beat(a).0 + 4)));
                }
            }
            let c = &song.cue.click;
            let r = icons::button(ui, Icon::Metronome, c.on, tr!("メトロノーム (K)。自分だけに聞こえます。右クリックで設定"));
            if r.clicked() {
                self.click();
            }
            r.context_menu(|ui| self.click_menu(ui, &song));
            ui.separator();
            // 位置
            let secs = map.secs(now);
            let (bar, beat, rest) = map.bar_beat(at);
            egui::Frame::new().fill(Pal::of(ui).gray(20)).corner_radius(4.0).inner_margin(egui::Margin::symmetric(10, 3)).show(ui, |ui| {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    ui.set_width(96.0);
                    ui.label(RichText::new(format!("{}.{}.{:03}", bar + 1, beat + 1, rest * 1000 / map.meter(at).beat_len())).size(17.0).monospace());
                    ui.label(RichText::new(lemonteavideo_ui::fmt_hms_ms(secs)).size(11.0).weak());
                });
            });
            self.tempo(ui, &song, at);
            self.meter(ui, &song, bar);
            self.key(ui, &song, at);
            ui.separator();
            let (r, _) = ui.allocate_exact_size(vec2(18.0, 28.0), egui::Sense::hover());
            icons::paint_at(ui.painter(), r.center(), 16.0, Icon::Headphones, Pal::of(ui).text_weak());
            let mut v = self.cx.player.volume();
            if ui.add(egui::Slider::new(&mut v, 0.0..=1.0).show_value(false)).on_hover_text(tr!("聞く音量。書き出しには関係ありません")).changed() {
                self.cx.player.set_volume(v);
            }
            if let Some(l) = self.cx.levels.get("master") {
                let (r, _) = ui.allocate_exact_size(vec2(120.0, 14.0), egui::Sense::hover());
                parts::meter(ui.painter(), Pal::of(ui), r, l, false);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if icons::button(ui, Icon::Settings, false, tr!("環境設定")).clicked() {
                    self.prefs.open = true;
                }
                if ui.add_enabled(!self.cx.doc.song().tracks.is_empty(), primary_button(ui, tr!("書き出し..."))).clicked() {
                    self.export.open(&self.cx);
                }
            });
        });
    }

    /// 下の行の、つながっている MIDI の機器。届くと光り、押すと環境設定が開く
    fn midi_label(&mut self, ui: &mut egui::Ui) {
        // （機器を抜いても、効いたまま）
        let odd = self.midi.odd();
        if !odd.is_empty() {
            let text = odd.iter().map(|(n, v)| format!("{} {v}", lemonteavideo_i18n::tr(n))).collect::<Vec<_>>().join(" / ");
            let r = ui.add(egui::Label::new(RichText::new(text).small().color(Pal::of(ui).warn())).sense(egui::Sense::click()));
            if r.on_hover_text(tr!("MIDI キーボードのつまみの値が、選んでいるトラックに効いています (曲には入っていません)。クリックすると、はじめの値に戻します")).clicked() {
                self.midi.calm();
            }
        }
        let list: Vec<_> = self.midi.devices().into_iter().filter(|d| d.1 != State::Off).collect();
        let Some((name, _)) = list.first() else { return };
        let last = self.midi.last.as_ref().filter(|l| l.1.elapsed().as_secs_f32() < 0.2).map(|l| l.0.as_str());
        let bad = list.iter().find_map(|d| if let State::Failed(e) = &d.1 { Some(format!("{}: {e}", d.0)) } else { None });
        let pal = Pal::of(ui);
        let col = if last.is_some() { pal.ok() } else if bad.is_some() { pal.warn() } else { pal.text_weak() };
        let text = if list.len() > 1 { tf!("{} ほか {} 台", last.unwrap_or(name), list.len() - 1) } else { name.clone() };
        let r = ui.add(egui::Label::new(RichText::new(text).color(col)).sense(egui::Sense::click()));
        let (dot, _) = ui.allocate_exact_size(vec2(16.0, 16.0), egui::Sense::hover());
        icons::paint_at(ui.painter(), dot.center(), 14.0, Icon::Piano, col);
        let tip = bad.unwrap_or_else(|| tr!("MIDI キーボード: 選んでいる楽器のトラックを弾けます。クリックで設定").to_string());
        if r.on_hover_text(tip).clicked() {
            self.prefs.open = true;
        }
        if last.is_some() {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(210));
        }
    }

    fn click_menu(&mut self, ui: &mut egui::Ui, song: &Song) {
        let mut cue = song.cue.clone();
        let old = cue.clone();
        ui.horizontal(|ui| {
            ui.label(tr!("音量"));
            ui.add(egui::DragValue::new(&mut cue.click.gain_db).range(-60.0..=12.0).speed(0.2).suffix(" dB"));
        });
        ui.checkbox(&mut cue.click.accent, tr!("小節の頭を高い音にする"));
        ui.horizontal(|ui| {
            ui.label(tr!("1 拍の間に鳴らす数"));
            for n in [1u8, 2, 3, 4] {
                ui.selectable_value(&mut cue.click.divide, n, n.to_string());
            }
        });
        if cue != old {
            self.cx.doc.live("click", vec![Op::SetCue { cue }]);
        }
    }

    fn tempo(&mut self, ui: &mut egui::Ui, song: &Song, at: Tick) {
        let i = song.tempo.iter().rposition(|t| t.at <= at).unwrap_or(0);
        let mut b = song.tempo.get(i).map_or(120.0, |t| t.bpm);
        let r = ui.add(egui::DragValue::new(&mut b).range(lemonteavideo_song::time::MIN_BPM..=lemonteavideo_song::time::MAX_BPM).clamp_existing_to_range(false).speed(0.2).max_decimals(3).prefix("♩= ").update_while_editing(false)).on_hover_text(tr!("テンポ (1 分間の拍の数)。右クリックで、この位置からテンポを変える"));
        let with = |f: &dyn Fn(&mut Vec<Tempo>)| {
            let mut v = song.tempo.clone();
            if v.is_empty() {
                v.push(Tempo { at: 0, bpm: 120.0, ramp: false });
            }
            f(&mut v);
            vec![Op::SetTempo { tempo: v }]
        };
        if r.changed() {
            self.cx.doc.live("tempo", with(&|v| {
                let k = i.min(v.len() - 1);
                v[k].bpm = b;
            }));
        }
        if r.drag_stopped() || r.lost_focus() {
            self.cx.doc.end_drag();
        }
        r.context_menu(|ui| {
            let bar = self.cx.doc.map().bar_of(at).0;
            if ui.button(tf!("{} 小節から、別のテンポにする", self.cx.doc.map().bar_beat(bar).0 + 1)).clicked() {
                self.cx.doc.apply_all(with(&|v| {
                    v.retain(|t| t.at != bar);
                    v.push(Tempo { at: bar, bpm: b, ramp: false });
                    v.sort_by_key(|t| t.at);
                }));
                ui.close();
            }
            if ui.add_enabled(i > 0, egui::Button::new(tr!("ここのテンポの変化を消す"))).clicked() {
                self.cx.doc.apply_all(with(&|v| {
                    v.remove(i);
                }));
                ui.close();
            }
        });
    }

    fn meter(&mut self, ui: &mut egui::Ui, song: &Song, bar: i64) {
        let i = song.meter.iter().rposition(|m| m.bar as i64 <= bar);
        let now = i.map_or(Meter::default(), |i| song.meter[i]);
        egui::ComboBox::from_id_salt("meter").width(58.0).selected_text(format!("{}/{}", now.num, now.den)).show_ui(ui, |ui| {
            for (num, den) in [(4u8, 4u8), (3, 4), (2, 4), (6, 8), (12, 8), (5, 4), (7, 8), (9, 8), (2, 2)] {
                if ui.selectable_label((now.num, now.den) == (num, den), format!("{num}/{den}")).clicked() {
                    let mut v = song.meter.clone();
                    match i {
                        Some(i) => (v[i].num, v[i].den) = (num, den),
                        None => v.insert(0, Meter { bar: 0, num, den }),
                    }
                    self.cx.doc.apply(Op::SetMeter { meter: v });
                }
            }
            if bar > 0 && ui.button(tf!("{} 小節から、別の拍子にする", bar + 1)).clicked() {
                let mut v = song.meter.clone();
                if v.is_empty() {
                    v.push(Meter::default());
                }
                v.retain(|m| m.bar as i64 != bar);
                v.push(Meter { bar: bar as u32, ..now });
                v.sort_by_key(|m| m.bar);
                self.cx.doc.apply(Op::SetMeter { meter: v });
            }
        })
        .response
        .on_hover_text(tr!("拍子"));
    }

    fn key(&mut self, ui: &mut egui::Ui, song: &Song, at: Tick) {
        let now = song.key_at(at);
        let i = song.keys.iter().rposition(|k| k.at <= at);
        let mut to = now;
        egui::ComboBox::from_id_salt("key").width(120.0).selected_text(now.label()).truncate().show_ui(ui, |ui| {
            ui.horizontal(|ui| {
                for scale in [Scale::Major, Scale::Minor] {
                    ui.vertical(|ui| {
                        for tonic in 0..12u8 {
                            let k = Tonality { tonic, scale };
                            ui.selectable_value(&mut to, k, k.label());
                        }
                    });
                }
                ui.vertical(|ui| {
                    ui.label(RichText::new(tr!("音階")).weak());
                    for scale in Scale::ALL {
                        ui.selectable_value(&mut to, Tonality { scale, ..now }, scale.label());
                    }
                });
            });
        })
        .response
        .on_hover_text(tr!("調。ピアノロールの背景の色や、コードの候補に使います"));
        if to != now {
            let mut v = song.keys.clone();
            match i {
                Some(i) => v[i].key = to,
                None => v.insert(0, KeyAt { at: 0, key: to }),
            }
            self.cx.doc.apply(Op::SetKeys { keys: v });
        }
    }

    fn status(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let old = self.cx.message.as_ref().is_some_and(|m| m.2.elapsed().as_secs() > if m.1 { 20 } else { 6 });
            if old {
                self.cx.message = None;
            }
            let pending = self.cx.player.bank().pending();
            if let Some((t, bad, _)) = &self.cx.message {
                let c = if *bad { Pal::of(ui).err() } else { ui.visuals().text_color() };
                ui.add(egui::Label::new(RichText::new(t).color(c)).truncate()).on_hover_text(t);
            } else if pending > 0 {
                ui.spinner();
                ui.label(tf!("音を読み込んでいます ({pending})"));
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
            } else if let Some((name, v)) = self.cx.player.bank().rack().and_then(|r| r.studying()) {
                ui.spinner();
                ui.label(tf!("プラグインが「{name}」を調べています ({:.0}%)", v * 100.0));
            } else if let Some((p, e)) = self.cx.player.bank().problems().into_iter().next() {
                ui.colored_label(Pal::of(ui).err(), tf!("読めないファイルがあります: {} ({e})", p.display()));
                if ui.small_button(tr!("もう一度")).clicked() {
                    self.cx.player.bank().retry();
                    self.reels.refresh();
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                self.ai_label(ui);
                let load = self.cx.player.load();
                let c = if load > 0.8 { Pal::of(ui).err() } else if load > 0.5 { Pal::of(ui).warn() } else { Pal::of(ui).text_weak() };
                ui.label(RichText::new(format!("CPU {:.0}%", load * 100.0)).color(c)).on_hover_text(tf!("音を作るのに使っている時間の割合。100% を超えると音が途切れます。途切れた回数: {}", self.cx.player.dropouts()));
                let rate = self.cx.doc.song().settings.sample_rate as f64;
                let lag = self.cx.player.info().latency as f64 / rate * 1000.0;
                let r = ui.add(egui::Label::new(RichText::new(tf!("遅れ {:.1} ms", lag + self.cx.player.output_ms())).weak()).sense(egui::Sense::click()));
                if r.on_hover_text(tf!("弾いてから聞こえるまでの目安: エフェクトなど {lag:.1} ms + 先に作って溜める分と機器 {:.1} ms (クリックで内訳)", self.cx.player.output_ms())).clicked() {
                    self.lags = !self.lags;
                }
                self.midi_label(ui);
                if let Some(s) = self.cx.player.sounding() {
                    let r = ui.label(RichText::new(s).weak());
                    if let Some(w) = self.cx.player.output().and_then(|o| o.warning.as_ref()) {
                        r.on_hover_text(w);
                    }
                } else if self.test.is_none() {
                    // 機器の遅れを測っている間は、出力を閉じている
                    let measuring = self.rec.gear.measure.as_ref().is_some_and(|m| m.job.is_some());
                    if measuring { ui.weak(tr!("測っています...")) } else { ui.colored_label(Pal::of(ui).warn(), tr!("音の出る機器がありません")) };
                }
            });
        });
    }

    /// 名前・歌詞・コードを打つ小さな窓
    fn rename(&mut self, ctx: &egui::Context) {
        let Some((what, mut text)) = self.cx.view.rename.take() else { return };
        let (kind, id) = what.split_once(':').unwrap_or((&what, ""));
        let title = match kind {
            "chord" => tr!("コード"),
            "lyric" => tr!("歌詞"),
            _ => tr!("名前"),
        };
        let mut done = None;
        let r = egui::Modal::new(egui::Id::unique("rename")).show(ctx, |ui| {
            ui.set_width(340.0);
            ui.label(RichText::new(title).strong());
            let r = ui.add(egui::TextEdit::singleline(&mut text).desired_width(f32::INFINITY));
            r.request_focus();
            match kind {
                "chord" => drop(ui.label(RichText::new(tr!("例: C、Am7、F#m7b5、G/B。空にすると消します")).small().weak())),
                "lyric" => drop(ui.label(RichText::new(tr!("選んだ音符に、頭から順に割り当てます。空白で区切るか、続けて書くと 1 文字ずつになります (小さい「ゃ」などは前の文字と一緒)。「_」の所は、歌詞を付けません")).small().weak())),
                _ => {}
            }
            if ui.input(|i| i.key_pressed(Key::Enter)) {
                done = Some(true);
            }
            ui.horizontal(|ui| {
                if ui.button(tr!("決定")).clicked() {
                    done = Some(true);
                }
                if ui.button(tr!("キャンセル")).clicked() {
                    done = Some(false);
                }
            });
        });
        if r.should_close() && done.is_none() {
            done = Some(false);
        }
        match done {
            None => self.cx.view.rename = Some((what, text)),
            Some(false) => {}
            Some(true) => self.named(kind, id, text.trim()),
        }
    }

    fn named(&mut self, kind: &str, id: &str, text: &str) {
        match kind {
            "track" => drop(self.cx.doc.apply(Op::SetTrack { id: id.into(), name: Some(text.into()), color: None, source: None, fixed: None, index: None })),
            "clip" => drop(self.cx.doc.apply(Op::SetClips { clips: vec![lemonteavideo_song::edit::ClipChange { id: id.into(), name: Some(text.into()), ..Default::default() }] })),
            "lyric" => {
                let notes = self.cx.doc.picked_notes();
                // 1 つだけなら、書いた文字を全部
                let words = if notes.len() == 1 { vec![text.to_string()] } else { lyrics(text) };
                let word = |i: usize| words.get(i).filter(|w| !w.is_empty() && *w != roll::NO_LYRIC).cloned();
                let set = notes.iter().enumerate().map(|(i, n)| lemonteavideo_song::edit::NoteChange { id: n.id, lyric: Some(word(i)), ..Default::default() }).collect();
                self.cx.doc.apply(Op::EditNotes { clip: id.into(), add: vec![], set, remove: vec![] });
            }
            "chord" => {
                let Ok(at) = id.parse::<Tick>() else { return };
                let song = self.cx.doc.song().clone();
                let map = self.cx.doc.map();
                let old = song.chords.iter().find(|c| c.at == at).cloned();
                let len = old.as_ref().map_or_else(|| arrange::gap(&song, &map, at).1 - at, |c| c.len);
                let chords = if text.is_empty() {
                    vec![]
                } else {
                    match theory::Chord::parse(text) {
                        Some(chord) => vec![lemonteavideo_song::ChordAt { at, len, chord }],
                        None => return self.cx.complain(tf!("コード「{s}」が読めません", s = text)),
                    }
                };
                self.cx.doc.apply(Op::SetChords { chords, from: Some(at), to: Some(at + len) });
            }
            _ => {}
        }
    }

    fn dialogs(&mut self, ctx: &egui::Context) {
        self.rename(ctx);
        if let Some(n) = self.ask.clone() {
            let r = egui::Modal::new(egui::Id::unique("song-ask")).show(ctx, |ui| {
                ui.set_width(380.0);
                ui.heading(tr!("保存していない変更があります"));
                ui.label(tf!("「{}」を保存しますか?", self.cx.doc.title()));
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.add(primary_button(ui, tr!("保存する"))).clicked() {
                        self.ask = None;
                        if self.save(false) {
                            self.go(n.clone());
                        }
                    }
                    if ui.button(tr!("保存しない")).clicked() {
                        self.ask = None;
                        self.go(n.clone());
                    }
                    if ui.button(tr!("キャンセル")).clicked() {
                        self.ask = None;
                    }
                });
            });
            if r.should_close() {
                self.ask = None;
            }
        }
        if let Some(l) = self.left.first().cloned().filter(|_| self.ask.is_none()) {
            egui::Modal::new(egui::Id::unique("song-left")).show(ctx, |ui| {
                ui.set_width(420.0);
                ui.heading(tr!("保存していない曲が残っています"));
                ui.label(tf!("前に閉じる前に保存していなかった「{}」の自動保存があります。続きから始めますか?", l.name));
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.add(primary_button(ui, tr!("続きから始める"))).clicked() {
                        self.request(Next::Restore(l.clone()));
                    }
                    if ui.button(tr!("消す")).clicked() {
                        l.remove();
                        self.left.remove(0);
                    }
                    if ui.button(tr!("あとで")).clicked() {
                        self.left.clear();
                    }
                });
            });
        }
        if self.close.dialog(ctx, tr!("書き出し中です。終了すると中止し、途中のファイルは消します。")) {
            self.export.cancel();
        }
        self.song_settings(ctx);
        compose::transpose(ctx, &mut self.cx);
        align_ui::show(ctx, &mut self.cx);
        level_ui::show(ctx, &mut self.cx);
        self.rec.pick(ctx, &mut self.cx);
        self.rec.window(ctx, &mut self.cx);
        self.karaoke.show(ctx, &mut self.cx);
        slicer_ui::show(ctx, &mut self.cx, &self.reels);
        self.film.open = self.cx.view.film;
        self.film.show(ctx, &mut self.cx, &self.reels);
        self.cx.view.film = self.film.open;
        self.sheet.show(ctx, &mut self.cx);
        self.plugs.show(ctx, &mut self.cx);
        lag_ui::show(ctx, &mut self.cx, &mut self.lags);
        self.export.show(ctx, &mut self.cx);
        if let Some(t) = self.batch.show(ctx, &mut self.cx) {
            self.export.open_clips(&self.cx, t);
        }
        let mut on = self.ai.enabled();
        if self.prefs.show(ctx, &mut self.cx.player, &mut self.midi, &mut on) {
            self.cx.player.reopen();
        }
        self.ai.set_enabled(on);
        lemonteavideo_ui::credits::window(ctx, &mut self.credits);
        prefs::keys_window(ctx, &mut self.keys_window);
    }

    fn song_settings(&mut self, ctx: &egui::Context) {
        if !self.song_window {
            return;
        }
        let song = self.cx.doc.song().clone();
        let s = &song.settings;
        let mut open = true;
        let mut ops = Vec::new();
        let set = |(name, sample_rate, audio_processing, end, tail, tuning)| Op::SetSong { name, sample_rate, audio_processing, end, tail, tuning };
        egui::Window::new(tr!("曲の設定")).open(&mut open).collapsible(false).resizable(false).pivot(egui::Align2::CENTER_CENTER).default_pos(ctx.content_rect().center()).show(ctx, |ui| {
            ui.set_width(460.0);
            egui::Grid::new("song-settings").num_columns(2).spacing(vec2(12.0, 8.0)).show(ui, |ui| {
                ui.label(tr!("曲の名前"));
                let mut n = song.name.clone();
                if ui.add(egui::TextEdit::singleline(&mut n).desired_width(280.0)).changed() {
                    ops.push(("song-name", set((Some(n), None, None, None, None, None))));
                }
                ui.end_row();
                ui.label(tr!("サンプリングレート"));
                egui::ComboBox::from_id_salt("song-rate").selected_text(format!("{} Hz", s.sample_rate)).show_ui(ui, |ui| {
                    for r in [44100, 48000, 88200, 96000, 176400, 192000] {
                        if ui.selectable_label(s.sample_rate == r, format!("{r} Hz")).clicked() {
                            ops.push(("song-rate", set((None, Some(r), None, None, None, None))));
                        }
                    }
                });
                ui.end_row();
                ui.label(tr!("音声の内部処理"));
                egui::ComboBox::from_id_salt("song-float")
                    .selected_text(s.audio_processing.label())
                    .show_ui(ui, |ui| {
                        for p in lemonteavideo_song::Processing::ALL {
                            if ui.selectable_label(s.audio_processing == p, p.label()).on_hover_text(player::processing_tip(p)).clicked() {
                                ops.push(("song-float", set((None, None, Some(p), None, None, None))));
                            }
                        }
                    })
                    .response
                    .on_hover_text(player::processing_tip(s.audio_processing));
                ui.end_row();
                ui.label(tr!("余韻")).on_hover_text(tr!("曲の終わりのあとに、書き出しに入れる長さ。リバーブなどの消えるまでの音が入ります"));
                let mut t = s.tail;
                if ui.add(egui::DragValue::new(&mut t).range(0.0..=60.0).speed(0.05).suffix(format!(" {}", tr!("秒")))).changed() {
                    ops.push(("song-tail", set((None, None, None, None, Some(t), None))));
                }
                ui.end_row();
                ui.label(tr!("基準の高さ")).on_hover_text(tr!("ラ (A4) の高さ。普通は 440 Hz です"));
                let mut a = s.tuning;
                if ui.add(egui::DragValue::new(&mut a).range(400.0..=480.0).speed(0.1).suffix(" Hz")).changed() {
                    ops.push(("song-tuning", set((None, None, None, None, None, Some(a)))));
                }
                ui.end_row();
            });
            ui.add(egui::Label::new(RichText::new(player::processing_tip(s.audio_processing)).small().weak()).wrap());
        });
        // サンプリングレートか内部処理を替えると、プラグインは作り直しになる。画面で触ったばかりのものを、先に曲へ
        if ops.iter().any(|(_, o)| matches!(o, Op::SetSong { sample_rate, audio_processing, .. } if sample_rate.is_some() || audio_processing.is_some())) {
            plugs::settle(&mut self.cx);
        }
        for (k, op) in ops {
            self.cx.doc.live(k, vec![op]);
        }
        self.song_window = open;
    }
}

/// 歌詞を、音符ごとに分ける
fn lyrics(text: &str) -> Vec<String> {
    if text.split_whitespace().count() > 1 {
        return text.split_whitespace().map(String::from).collect();
    }
    let small = "ゃゅょぁぃぅぇぉゎャュョァィゥェォヮ";
    // アルファベットとタイ文字は単語のまま（音節で歌うので、分けるときは空白で区切って書く）、日本語は 1 文字ずつ
    if text.is_ascii() || text.contains(|c| ('\u{0e01}'..='\u{0e4e}').contains(&c)) {
        return if text.is_empty() { vec![] } else { vec![text.into()] };
    }
    let mut v: Vec<String> = Vec::new();
    for c in text.chars() {
        match v.last_mut() {
            Some(l) if small.contains(c) => l.push(c),
            _ => v.push(c.into()),
        }
    }
    v
}

impl eframe::App for App {
    fn persist_egui_memory(&self) -> bool {
        false
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        lemonteavideo_ui::save_window(storage);
    }

    /// macOS の Cmd+Q・Dock の「終了」・ログアウトは、閉じてよいかを聞かずにここへ来る
    #[cfg(not(windows))]
    fn on_exit(&mut self) {
        if self.test.is_none() && !self.leave {
            self.end_take();
            self.autosave.last(&self.cx.doc);
        }
    }

    fn raw_input_hook(&mut self, _: &egui::Context, raw: &mut egui::RawInput) {
        if let Some(t) = &mut self.test {
            t.input(raw);
        }
    }

    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.export.poll();
        self.poll_ai(ctx);
        // 映像やカラオケ表示を動かしているときは、それを描く所で知らせ直す (音だけなら、再生しながらの操作も速く見えるように)
        lemonteavideo_ui::playing(false);
        voice::poll(ctx, &mut self.cx);
        compose::poll(&mut self.cx);
        ara_ui::poll(ctx, &mut self.cx);
        self.plugs.poll(ctx, &mut self.cx);
        // 録音のあとにすること（別の曲を開くなど）
        if self.after.is_some() {
            if self.rec.recording() {
                self.rec.stop(ctx, &mut self.cx);
            } else if !self.rec.busy()
                && let Some(n) = self.after.take()
            {
                self.request(n);
            }
        }
        // 戻ってきたら、ほかのソフトで書き換えられた素材を読み直す（ネットワークのドライブもあるので、裏で）
        let focused = ctx.input(|i| i.viewport().focused).unwrap_or(true);
        if focused && !self.focused {
            let (bank, song) = (self.cx.player.bank().clone(), self.cx.doc.song().clone());
            std::thread::spawn(move || bank.refresh(&song));
            self.reels.refresh();
        }
        self.focused = focused;
        self.midi.hide(ctx.input(|i| i.viewport().minimized) == Some(true) && !self.cx.player.playing());
        if self.test.is_none() {
            self.close.logic(ctx, self.export.busy());
        }
        if ctx.input(|i| i.viewport().close_requested()) && !self.leave && self.test.is_none() && !self.export.busy() {
            self.end_take();
            plugs::settle(&mut self.cx);
            if ctx.input(|i| i.viewport().minimized) == Some(true) && (self.rec.busy() || self.cx.doc.dirty()) {
                // 確認の窓が見えるように
                ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            }
            if self.rec.busy() {
                // 録っているものを曲に置いてから
                self.rec.stop(ctx, &mut self.cx);
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            } else if self.cx.doc.dirty() {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.ask = Some(Next::Close);
            } else {
                self.leave = true;
            }
        }
        if self.leave {
            self.autosave.close();
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        self.autosave.tick(&self.cx.doc);
    }

    fn ui(&mut self, root: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = &root.ctx().clone();
        self.surface_retry.tick(ctx, frame);
        self.gpu_recover.tick(ctx, frame);
        let mut dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).filter(|p| !p.as_os_str().is_empty()).collect());
        dropped.retain(|p| !self.export.takes(p));
        if !dropped.is_empty() {
            let at = lemonteavideo_ui::os_pointer::os_pointer_pos(ctx, egui::ViewportId::ROOT).or_else(|| ctx.input(|i| i.pointer.latest_pos()));
            self.receive(dropped, at);
        }
        self.cx.tick();
        self.midi.tick(ctx, &mut self.cx, self.midi_rec.on());
        self.cx.view.rec.hand = self.midi_track();
        self.midi_rec.tick(&mut self.cx);
        if std::mem::take(&mut self.midi_rec.done) && self.cx.view.pane != Pane::Roll {
            // （隠れている間は休んでいたステップ入力が、動き出さないように）
            (self.cx.view.pane, self.cx.view.midi.step) = (Pane::Roll, false);
        }
        self.rec.tick(ctx, &mut self.cx);
        if self.checked.elapsed().as_secs_f32() > 1.0 {
            self.checked = Instant::now();
            if self.cx.player.recover(self.focused) {
                // （ほかの方式に替わったときは、そのわけも）
                let why = self.cx.player.output().and_then(|o| o.warning.as_ref()).map(|w| format!(" / {}", w.replace('\n', " / "))).unwrap_or_default();
                self.cx.say(format!("{}{why}", tr!("音声の出力先を開き直しました")));
            }
            self.prefs.keep(&self.cx.player);
            self.cx.player.bank().tidy(self.cx.doc.song());
        }
        self.shortcuts(ctx);
        let title = tf!("{}{} - {} - 音声編集", if self.cx.doc.dirty() { "* " } else { "" }, self.cx.doc.title(), lemonteavideo_ui::APP_TITLE);
        if title != self.title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.title = title;
        }
        egui::Panel::top("menu").show(root, |ui| self.menu(ui));
        egui::Panel::top("transport").show(root, |ui| self.transport(ui));
        egui::Panel::bottom("status").show(root, |ui| self.status(ui));
        egui::Panel::right("inspect").resizable(true).default_size(300.0).min_size(230.0).max_size(520.0).show(root, |ui| inspect::show(ui, &mut self.cx));
        let r = egui::Panel::bottom("pane").resizable(true).default_size(360.0).min_size(140.0).show(root, |ui| {
            // 中身が少なくても、欄の高さは変えない
            ui.set_min_height(ui.available_height());
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.horizontal(|ui| {
                let sing = self.cx.doc.opened().is_some_and(|(_, c)| c.as_audio().is_some());
                let sliced = self.cx.doc.opened().is_some_and(|(t, _)| t.slicer().is_some_and(|p| p.is_kit()));
                let first = if sing { (Pane::Roll, Icon::Mic, tr!("音単位の編集")) } else if sliced { (Pane::Roll, Icon::Razor, tr!("スライス")) } else if drums::shown(&self.cx) { (Pane::Roll, Icon::Drum, tr!("ドラム")) } else { (Pane::Roll, Icon::Piano, tr!("ピアノロール")) };
                for (p, i, t) in [first, (Pane::Compose, Icon::Chord, tr!("コードと伴奏")), (Pane::Mixer, Icon::Mixer, tr!("ミキサー"))] {
                    if icons::button_text(ui, i, t, self.cx.view.pane == p, tr!("下の画面を切り替える (X)")).clicked() {
                        self.cx.view.pane = p;
                    }
                }
            });
            match self.cx.view.pane {
                Pane::Roll => roll::show(ui, &mut self.cx),
                Pane::Compose => compose::show(ui, &mut self.cx),
                Pane::Mixer => mixer::show(ui, &mut self.cx),
            }
        });
        let pane = r.response.rect;
        egui::CentralPanel::default().frame(egui::Frame::new()).show(root, |ui| self.body = arrange::show(ui, &mut self.cx));
        if self.cx.doc.song().tracks.is_empty() {
            self.welcome(root);
        }
        // 最後に触った画面
        if let Some(p) = ctx.input(|i| i.pointer.any_pressed().then(|| i.pointer.latest_pos()).flatten()) {
            if pane.contains(p) {
                self.focus = Focus::Roll;
            } else if self.body.contains(p) {
                self.focus = Focus::Arrange;
            }
        }
        self.dialogs(ctx);
        // ボタンを離したら、ドラッグ中の編集を 1 段にまとめて終える。先に描く欄で終えると、あとで描く欄の最後の 1 回が、もう 1 度足されてしまう
        if ctx.input(|i| i.pointer.any_released()) {
            self.cx.doc.end_drag();
        }
        if let Some(mut t) = self.test.take() {
            t.step(ctx, self);
            self.test = Some(t);
        }
        if let Some(mut t) = self.probe.take() {
            t.step(ctx, self);
            self.probe = Some(t);
        }
        if let Some(mut t) = self.bench.take() {
            t.step(ctx, self, frame.info().cpu_usage.unwrap_or(0.0));
            self.bench = Some(t);
        }
        if self.cx.player.playing() || self.cx.levels.values().any(|l| l.now[0].max(l.now[1]) > 1e-4) {
            ctx.request_repaint();
        } else {
            ctx.request_repaint_after(std::time::Duration::from_millis(250));
        }
    }
}

impl App {
    /// まだ何もない曲で出す案内
    fn welcome(&mut self, root: &mut egui::Ui) {
        let r = self.body.shrink(8.0);
        let recent = files::recent();
        let size = vec2(r.width().min(560.0), (146.0 + if recent.is_empty() { 0.0 } else { 34.0 + 20.0 * recent.len().min(3) as f32 }).min(r.height()));
        let area = egui::Rect::from_center_size(r.center(), size);
        let pal = Pal::of(root);
        root.painter().rect(area, 10.0, pal.gray(36), egui::Stroke::new(1.0, pal.gray(62)), egui::StrokeKind::Inside);
        let mut ui = root.new_child(egui::UiBuilder::new().max_rect(area.shrink(16.0)).layout(egui::Layout::top_down(egui::Align::Center)));
        ui.set_clip_rect(area);
        ui.heading(tr!("新しい曲"));
        ui.label(RichText::new(tr!("楽器のトラックを足すか、音声・MIDI のファイルをここへドロップすると始まります")).weak());
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            ui.add_space(((ui.available_width() - 3.0 * 134.0 - 20.0) / 2.0).max(0.0));
            let b = |t: &str| egui::Button::new(RichText::new(t).size(14.0)).min_size(vec2(134.0, 40.0));
            if ui.add(b(tr!("ピアノから"))).clicked() {
                sounds::add(&mut self.cx, lemonteavideo_song::model::Source::Gm { program: 0, bank: 0, drums: false });
            }
            if ui.add(b(tr!("ドラムから"))).clicked() {
                sounds::add(&mut self.cx, lemonteavideo_song::model::Source::Gm { program: 0, bank: 0, drums: true });
            }
            if ui.add(b(tr!("ファイルから..."))).clicked() {
                self.import_dialog();
            }
        });
        if !recent.is_empty() {
            ui.add_space(10.0);
            ui.label(RichText::new(tr!("最近使った曲")).small().weak());
            for p in recent.into_iter().take(3) {
                if ui.link(p.file_stem().unwrap_or_default().to_string_lossy()).on_hover_text(p.to_string_lossy()).clicked() {
                    self.request(Next::Open(p));
                }
            }
        }
    }
}

/// 設定ファイルの値
pub fn setting<T>(key: &str, f: impl Fn(&serde_json::Value) -> Option<T>) -> Option<T> {
    lemonteavideo_media::ffmpeg_exe::read_setting(key).and_then(|v| f(&v))
}

pub fn ahead_of(s: &str) -> Ahead {
    Ahead::ALL.into_iter().find(|a| a.id() == s).unwrap_or_default()
}

pub fn exists(p: &Path) -> bool {
    p.is_file()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lyrics_are_split_like_they_are_sung() {
        assert_eq!(lyrics("きゃっとしっぽ"), ["きゃ", "っ", "と", "し", "っ", "ぽ"]);
        assert_eq!(lyrics("la la  loo"), ["la", "la", "loo"]);
        assert_eq!((lyrics("love"), lyrics("")), (vec!["love".to_string()], vec![]));
        // タイ語は、母音や声調の記号だけの音符にならない
        assert_eq!((lyrics("น้ำตา"), lyrics("น้ำ ตา")), (vec!["น้ำตา".to_string()], vec!["น้ำ".to_string(), "ตา".to_string()]));
        // 打つ欄に出した文字を、そのまま決めても変わらない（歌詞のない音符が混ざっていても）
        let n = |l: Option<&str>| lemonteavideo_song::Note { lyric: l.map(Into::into), ..lemonteavideo_song::Note::new(0, 1, 60, 90) };
        assert_eq!(lyrics(&roll::lyric_text(&[n(Some("がっ")), n(None), n(Some("い"))])), ["がっ", roll::NO_LYRIC, "い"]);
        assert_eq!(roll::lyric_text(&[n(None), n(None)]), "");
    }
}
