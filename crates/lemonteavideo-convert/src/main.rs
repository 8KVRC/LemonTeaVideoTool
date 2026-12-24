//! lemonteavideo-convert: 変換（動画・音声の形式をプリセットから簡単に変換）
//!
//! 使い方: lemonteavideo-convert <ファイル>...（またはウィンドウにドロップ）
//! - 出力はコンテナ・映像・音声をそれぞれ選ぶ（入れられるものは `-c copy` で無劣化、入れられない音声は変換、入れられない映像は断る）。
//!   映像や音声を入れないことも、音声だけ取り出すこともできる
//! - 音声は Opus / AAC / FLAC / WAV / WMA / MP3 に変換。AAC は CoreAudio AAC が使えれば優先
//! - 複数のファイルをまとめて変換。保存先は元のファイルと同じフォルダか、選んだフォルダ（同じ名前があれば上書きせず名前を変える）
//! - 上級者向けに、ffmpeg のコマンドを表示・自分で書ける

// コンソールの窓を出さない (起動画面から起動したときにコマンドプロンプトの画面が出ないように)。
// コマンドプロンプトから起動したときの出力は `attach_parent_console` で、その画面に出す
#![windows_subsystem = "windows"]

#[macro_use]
extern crate lemonteavideo_i18n;

mod exec;
mod plan;
mod settings;

use eframe::egui::{self, Color32, RichText};
use lemonteavideo_ui::theme::Pal;
use lemonteavideo_media::cut::{StreamInfo, StreamKind};
use plan::{AacEncoder, Action, AudioFormat, AudioMode, Group, Target, VIDEO_FORMATS};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

const MEDIA_EXT: &[&str] = &["mov", "mp4", "mkv", "webm", "avi", "wmv", "mxf", "m4v", "ts", "m2ts", "flv", "wav", "mp3", "m4a", "aac", "flac", "ogg", "opus", "wma"];

/// 変換の状態
#[derive(Clone, PartialEq)]
enum Status {
    Waiting,
    Running,
    Done(Vec<PathBuf>),
    Failed(String),
}

struct Item {
    path: PathBuf,
    streams: Result<Vec<StreamInfo>, String>,
    keep: Vec<bool>,
    duration: f64,
    status: Status,
}

impl Item {
    fn load(path: PathBuf) -> Item {
        let info = lemonteavideo_media::probe::probe(&path);
        // 環境設定で読み込みをオフにしている 16K・32K の動画は、読めないファイルと同じ扱い (理由を出す)
        let allowed = info.as_ref().map_or(Ok(()), |i| lemonteavideo_media::large::check_media(&path, i));
        let streams = allowed.and_then(|_| lemonteavideo_media::cut::streams(&path).map_err(|e| e.to_string()));
        let duration = info.map(|m| m.duration.as_f64()).unwrap_or(0.0);
        let keep = streams.as_ref().map(|s| vec![true; s.len()]).unwrap_or_default();
        Item { path, streams, keep, duration, status: Status::Waiting }
    }

    fn is_video(&self) -> bool {
        self.streams.as_ref().is_ok_and(|s| s.iter().any(|s| s.kind == StreamKind::Video))
    }

    fn name(&self) -> String {
        self.path.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
    }
}

/// コンテナ（入れ物の形式）
#[derive(Clone, Copy, PartialEq, Debug)]
enum Container {
    /// 動画のコンテナ（`VIDEO_FORMATS` の番号）
    Video(usize),
    /// 音声だけのファイル（拡張子は音声の形式で決まる）
    AudioOnly,
}

struct Running {
    cancel: Arc<AtomicBool>,
    /// (今のファイルの番号, 進み具合 0〜1)
    progress: Arc<Mutex<(usize, f64)>>,
    results: Arc<Mutex<Vec<(usize, Status)>>>,
    handle: Option<std::thread::JoinHandle<()>>,
    /// この回に始めたもの（`items` の番号）
    jobs: Vec<usize>,
}

struct App {
    /// 画面のサーフェスの設定に失敗したら、次のフレームで設定し直す (lemonteavideo_ui::gpu_errors)
    surface_retry: lemonteavideo_ui::gpu_errors::SurfaceRetry,
    /// GPU が止まっても、別の装置で描き続ける
    gpu_recover: lemonteavideo_ui::gpu_recover::GpuRecover,
    /// 変換中に閉じるときの確認
    close: lemonteavideo_ui::close_guard::CloseGuard,
    items: Vec<Item>,
    selected: usize,
    container: Container,
    /// 映像を入れる（動画のコンテナのとき）
    keep_video: bool,
    audio: AudioMode,
    aac: AacEncoder,
    aac_choices: Vec<AacEncoder>,
    ffmpeg: PathBuf,
    /// 使う ffmpeg に libfdk_aac が入っていれば、その ffmpeg（調べている途中は None。入っていなければ Some(None)）
    fdk: Arc<Mutex<Option<Option<PathBuf>>>>,
    custom: bool,
    custom_text: String,
    /// 保存先を選んだフォルダにする（オフなら元のファイルと同じフォルダ）
    use_out_dir: bool,
    /// 選んだ保存先（オフにしても覚えておく）
    out_dir: PathBuf,
    running: Option<Running>,
    message: String,
    autotest: Option<AutoTest>,
    /// 設定ファイルに書いてある (読んだ・書いた) 設定。変わったら書く。自己テストでは None (書かない)
    saved: Option<settings::Saved>,
}

struct AutoTest {
    out: PathBuf,
    run: bool,
    stage: u32,
    start: std::time::Instant,
    done: Arc<AtomicBool>,
}

fn main() -> eframe::Result<()> {
    // 受け取ったプロジェクトのフォルダに仕込まれた DLL を読まない (どの DLL を読むよりも先に)
    lemonteavideo_media::dll_search::guard();
    lemonteavideo_ui::lang::load();
    lemonteavideo_ui::attach_parent_console();
    // 落ちたとき・パニックしたときにクラッシュレポートを書く (動画編集の次の起動で知らせる)
    lemonteavideo_media::crash::install(tr!("変換"));
    let args: Vec<String> = std::env::args().collect();
    let mut files = Vec::new();
    let mut autotest = None;
    let mut run = false;
    let mut target = None;
    let mut aac = None;
    let mut custom = None;
    let mut out_dir = None;
    let mut video_opt = None;
    let mut audio_opt = None;
    let mut it = args.iter().skip(1);
    while let Some(a) = it.next() {
        match a.as_str() {
            "--autotest" => autotest = it.next().map(PathBuf::from),
            // 自己テストで変換まで行う
            "--autotest-run" => run = true,
            // コンテナ: mp4 / mov / mkv / webm / wmv / avi / audio（音声だけ）。
            // 前の書き方の audio-copy / opus / aac / flac / wav / wma / mp3 は「音声だけ」+ 音声の指定
            "--target" => target = it.next().cloned(),
            // 映像: copy / none
            "--video" => video_opt = it.next().cloned(),
            // 音声: keep / none / opus / aac / flac / wav / wma / mp3
            "--audio" => audio_opt = it.next().cloned(),
            // coreaudio / fdk / ffmpeg
            "--aac" => aac = it.next().cloned(),
            // 直接入力の引数（{入力} / {出力}.拡張子）
            "--custom" => custom = it.next().cloned(),
            // 保存先のフォルダ（設定には書かない）
            "--out-dir" => out_dir = it.next().map(PathBuf::from),
            s if s.starts_with("--") => {}
            s => files.push(PathBuf::from(s)),
        }
    }
    let mut options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_icon(Arc::new(lemonteavideo_ui::app_icon()))
            .with_inner_size([1180.0, 860.0])
            .with_title(tf!("{} - 変換(ベータ)", lemonteavideo_ui::APP_TITLE))
            .with_drag_and_drop(true),
        ..Default::default()
    };
    lemonteavideo_ui::remember_window(&mut options, "convert", autotest.is_some());
    lemonteavideo_ui::wgpu_backend(&mut options);
    lemonteavideo_ui::gpu_recover::enable(tr!("変換"), None);
    eframe::run_native(
        "lemonteavideo-convert",
        options,
        Box::new(move |cc| {
            lemonteavideo_ui::load_window(cc.storage);
            lemonteavideo_ui::install_ui_font(&cc.egui_ctx);
            lemonteavideo_ui::theme::load(&cc.egui_ctx);
            lemonteavideo_ui::scroll::install(&cc.egui_ctx);
            // 受け取り先のない GPU のエラーで落とさない (記録して続ける)
            if let Some(rs) = &cc.wgpu_render_state {
                lemonteavideo_ui::gpu_errors::watch(&rs.device, tr!("変換"));
            }
            let mut app = App::new();
            app.add(files);
            let audio_format = |t: &str| AudioFormat::ALL.into_iter().find(|f| f.ext() == t || (t == "aac" && *f == AudioFormat::Aac));
            if let Some(t) = target.as_deref() {
                if let Some(i) = VIDEO_FORMATS.iter().position(|f| f.ext == t) {
                    app.container = Container::Video(i);
                } else if t == "audio" || t == "audio-copy" {
                    app.container = Container::AudioOnly;
                } else if let Some(f) = audio_format(t) {
                    app.container = Container::AudioOnly;
                    app.audio = AudioMode::Convert(f);
                }
            }
            match video_opt.as_deref() {
                Some("none") => app.keep_video = false,
                Some("copy") => app.keep_video = true,
                _ => {}
            }
            match audio_opt.as_deref() {
                Some("keep") => app.audio = AudioMode::Keep,
                Some("none") => app.audio = AudioMode::Remove,
                Some(t) => {
                    if let Some(f) = audio_format(t) {
                        app.audio = AudioMode::Convert(f);
                    }
                }
                None => {}
            }
            match aac.as_deref() {
                Some("coreaudio") => app.aac = AacEncoder::CoreAudio,
                Some("fdk") => app.aac = AacEncoder::Fdk,
                Some("ffmpeg") => app.aac = AacEncoder::Ffmpeg,
                _ => {}
            }
            if let Some(d) = out_dir {
                app.use_out_dir = true;
                app.out_dir = d;
            }
            if let Some(c) = custom {
                app.custom = true;
                app.custom_text = c;
            }
            // 次からの変更だけを覚える (コマンドラインの指定はそのままでは書かない)。自己テストでは書かない
            app.saved = autotest.is_none().then(|| app.remembered());
            app.autotest = autotest.map(|out| AutoTest { out, run, stage: 0, start: std::time::Instant::now(), done: Default::default() });
            Ok(Box::new(app))
        }),
    )
}

impl App {
    fn new() -> App {
        let ffmpeg = lemonteavideo_media::ffmpeg_exe::find();
        let mut aac_choices = Vec::new();
        if lemonteavideo_media::coreaudio_aac::available() {
            aac_choices.push(AacEncoder::CoreAudio);
        }
        aac_choices.push(AacEncoder::Ffmpeg);
        // 使う ffmpeg に libfdk_aac が入っているかを調べる（ffmpeg を動かして調べるので別スレッドで）。
        // ほかの ffmpeg は探さない（入っていなければ libfdk_aac は選択肢に出さない）
        let fdk = Arc::new(Mutex::new(None));
        let f = fdk.clone();
        let exe = ffmpeg.clone();
        std::thread::spawn(move || {
            let has = lemonteavideo_media::ffmpeg_exe::describe(&exe).is_some_and(|i| i.fdk_aac);
            *f.lock().unwrap() = Some(has.then_some(exe));
        });
        // 前回の設定 (無い・壊れた・今は使えない値は既定の値)
        let s = settings::load_from(lemonteavideo_media::ffmpeg_exe::settings_file().as_deref(), &aac_choices);
        App {
            surface_retry: Default::default(),
            gpu_recover: Default::default(),
            close: Default::default(),
            items: Vec::new(),
            selected: 0,
            container: s.container,
            keep_video: s.keep_video,
            audio: s.audio,
            aac: s.aac,
            aac_choices,
            ffmpeg,
            fdk,
            custom: s.custom,
            custom_text: s.custom_text,
            use_out_dir: s.use_out_dir,
            out_dir: s.out_dir,
            running: None,
            message: String::new(),
            autotest: None,
            saved: None,
        }
    }

    fn add(&mut self, files: Vec<PathBuf>) {
        for f in files {
            if !self.items.iter().any(|i| i.path == f) {
                self.items.push(Item::load(f));
            }
        }
    }

    /// 保存先のフォルダ（None なら元のファイルと同じフォルダ）
    fn out_dir(&self) -> Option<&Path> {
        (self.use_out_dir && !self.out_dir.as_os_str().is_empty()).then_some(self.out_dir.as_path())
    }

    /// 今の設定のうち、次に開いたときに戻すもの
    fn remembered(&self) -> settings::Saved {
        settings::Saved {
            container: self.container,
            keep_video: self.keep_video,
            audio: self.audio,
            aac: self.aac,
            custom: self.custom,
            custom_text: self.custom_text.clone(),
            use_out_dir: self.use_out_dir,
            out_dir: self.out_dir.clone(),
        }
    }

    /// 設定が変わっていたら、変わった項目を設定ファイルに書く（次に開いたときも同じにする）
    fn save_settings(&mut self) {
        let Some(old) = &self.saved else { return };
        let now = self.remembered();
        if now != *old {
            if let Some(p) = lemonteavideo_media::ffmpeg_exe::settings_file() {
                let _ = settings::save_changes(&p, old, &now);
            }
            self.saved = Some(now);
        }
    }

    fn fdk_path(&self) -> Option<PathBuf> {
        self.fdk.lock().unwrap().clone().flatten()
    }

    /// そのファイルで作るもの
    fn target(&self, it: &Item) -> Target {
        match self.container {
            Container::Video(format) if it.is_video() => Target::Video { format, video: self.keep_video, audio: self.audio },
            // 音声だけ（音声のファイルは、コンテナに関係なく音声だけのファイルにする）
            _ => match self.audio {
                AudioMode::Keep => Target::AudioCopy,
                AudioMode::Convert(f) => Target::Audio(f),
                AudioMode::Remove => Target::Nothing,
            },
        }
    }

    fn plan(&self, it: &Item) -> Option<plan::FilePlan> {
        let s = it.streams.as_ref().ok()?;
        Some(plan::plan(s, &it.keep, self.target(it), self.aac))
    }

    /// 実行する内容: (入力, 出力, 引数, 長さ)
    fn jobs(&self) -> Vec<(usize, Vec<(PathBuf, Vec<String>)>, f64)> {
        let mut taken: Vec<PathBuf> = Vec::new();
        let mut out = Vec::new();
        for (i, it) in self.items.iter().enumerate() {
            if !matches!(it.status, Status::Waiting | Status::Failed(_)) {
                continue;
            }
            let mut v = Vec::new();
            if self.custom {
                let args = plan::split_args(&plan::normalize(&self.custom_text));
                let ext = plan::custom_ext(&args).unwrap_or_else(|| "mkv".into());
                let o = plan::output_path(&it.path, self.out_dir(), "", &ext, &taken);
                taken.push(o.clone());
                // {出力}.拡張子 の拡張子は output_path が付けるので、{出力} だけを置き換える
                let args: Vec<String> = args.iter().map(|a| a.replace(&format!("{}.{ext}", plan::OUT), plan::OUT).replace(&format!("{}.{}", plan::OUT, ext.to_uppercase()), plan::OUT)).collect();
                v.push((o.clone(), plan::fill(&args, &it.path, &o)));
            } else if let Some(p) = self.plan(it) {
                for o in &p.outputs {
                    let path = plan::output_path(&it.path, self.out_dir(), &o.suffix, &o.ext, &taken);
                    taken.push(path.clone());
                    v.push((path.clone(), plan::fill(&o.args, &it.path, &path)));
                }
            }
            if !v.is_empty() {
                out.push((i, v, it.duration));
            }
        }
        out
    }

    fn start(&mut self) {
        if let Some(d) = self.out_dir() {
            if !d.is_dir() {
                self.message = tf!("保存先のフォルダがありません: {}", d.display());
                return;
            }
        }
        let jobs = self.jobs();
        if jobs.is_empty() {
            self.message = tr!("変換できるファイルがありません").into();
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(Mutex::new((jobs[0].0, 0.0)));
        let results = Arc::new(Mutex::new(Vec::new()));
        for (i, _, _) in &jobs {
            self.items[*i].status = Status::Waiting;
        }
        let (c, p, r) = (cancel.clone(), progress.clone(), results.clone());
        let ffmpeg = self.ffmpeg.clone();
        let fdk = self.fdk_path();
        let inputs: Vec<PathBuf> = self.items.iter().map(|i| i.path.clone()).collect();
        let numbers: Vec<usize> = jobs.iter().map(|j| j.0).collect();
        let handle = std::thread::spawn(move || {
            for (i, outs, dur) in jobs {
                if c.load(Ordering::Relaxed) {
                    break;
                }
                r.lock().unwrap().push((i, Status::Running));
                let n = outs.len() as f64;
                let mut done = Vec::new();
                let mut err = None;
                for (k, (out, args)) in outs.into_iter().enumerate() {
                    let res = exec::run(&ffmpeg, fdk.as_deref(), &inputs[i], &out, &args, dur, &c, &mut |v| *p.lock().unwrap() = (i, (k as f64 + v) / n));
                    match res {
                        Ok(()) => done.push(out),
                        Err(e) => {
                            err = Some(e);
                            break;
                        }
                    }
                }
                r.lock().unwrap().push((i, match err {
                    Some(e) => Status::Failed(e),
                    None => Status::Done(done),
                }));
            }
        });
        self.running = Some(Running { cancel, progress, results, handle: Some(handle), jobs: numbers });
        self.message.clear();
    }

    fn poll(&mut self) {
        let Some(r) = self.running.as_mut() else { return };
        // 終わったかを先に見る（見たあとに最後の結果が届いて、受け取らずに捨てることがないように）
        let finished = r.handle.as_ref().is_some_and(|h| h.is_finished());
        for (i, s) in r.results.lock().unwrap().drain(..) {
            if let Some(it) = self.items.get_mut(i) {
                it.status = s;
            }
        }
        if finished {
            let cancelled = r.cancel.load(Ordering::Relaxed);
            let jobs = std::mem::take(&mut r.jobs);
            self.running = None;
            for it in &mut self.items {
                if it.status == Status::Running {
                    it.status = Status::Failed(tr!("中止しました").into());
                }
            }
            let mine = || jobs.iter().filter_map(|&i| self.items.get(i));
            let ok = mine().filter(|i| matches!(i.status, Status::Done(_))).count();
            let ng = mine().filter(|i| matches!(i.status, Status::Failed(_))).count();
            self.message = if cancelled { tr!("中止しました").into() } else if ng > 0 { tf!("{ok} 個を変換しました ({ng} 個は失敗)") } else { tf!("{ok} 個を変換しました") };
        }
    }

    /// 出力の形式の欄（コンテナ・映像・音声のプルダウンを横に並べる）
    fn format_row(&mut self, ui: &mut egui::Ui) {
        let video_container = matches!(self.container, Container::Video(_));
        ui.horizontal(|ui| {
            // コンテナ
            ui.label(RichText::new(tr!("コンテナ")).strong());
            let shown = match self.container {
                Container::Video(i) => VIDEO_FORMATS[i].label,
                Container::AudioOnly => tr!("音声だけ"),
            };
            let w = combo_width(ui, VIDEO_FORMATS.iter().map(|f| format!("  {}", f.label)).chain([tr!("音声だけ").to_string()]));
            egui::ComboBox::from_id_salt("container").width(w).height(COMBO_HEIGHT).selected_text(shown).show_ui(ui, |ui| {
                for g in Group::ORDER {
                    ui.label(RichText::new(g.label()).small().weak());
                    for (i, f) in VIDEO_FORMATS.iter().enumerate().filter(|f| f.1.group == g) {
                        ui.selectable_value(&mut self.container, Container::Video(i), format!("  {}", f.label)).on_hover_text(lemonteavideo_i18n::tr(f.desc));
                    }
                }
                ui.separator();
                ui.selectable_value(&mut self.container, Container::AudioOnly, tr!("音声だけ"))
                    .on_hover_text(tr!("映像を入れず、音声だけのファイルにします。拡張子は音声の形式で決まります (AAC → .m4a、そのままなら元の形式: Opus → .opus など)。音声が複数あれば 1 つずつ別のファイルにします"));
            });
            ui.add_space(14.0);
            // 映像
            ui.label(RichText::new(tr!("映像")).strong());
            ui.add_enabled_ui(video_container, |ui| {
                let shown = if video_container && self.keep_video { tr!("そのまま (無劣化)") } else { tr!("入れない") };
                let w = combo_width(ui, [tr!("そのまま (無劣化)"), tr!("入れない")].map(String::from));
                egui::ComboBox::from_id_salt("video").width(w).height(COMBO_HEIGHT).selected_text(shown).show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.keep_video, true, tr!("そのまま (無劣化)")).on_hover_text(tr!("映像は変換せずにコピーします。コンテナに入れられない映像のファイルは変換できません (映像の変換はまだできません)"));
                    ui.selectable_value(&mut self.keep_video, false, tr!("入れない"));
                });
            });
            ui.add_space(14.0);
            // 音声
            ui.label(RichText::new(tr!("音声")).strong());
            let shown = match self.audio {
                AudioMode::Keep => tr!("そのまま (無劣化)").to_string(),
                AudioMode::Convert(f) if video_container => f.name().to_string(),
                AudioMode::Convert(f) => f.label().to_string(),
                AudioMode::Remove => tr!("入れない").to_string(),
            };
            let keep_hint = match self.container {
                Container::Video(i) => tf!("変換しないでコピーします。{} に入れられない音声だけ {} に変換します", VIDEO_FORMATS[i].label, VIDEO_FORMATS[i].audio_to.name()),
                Container::AudioOnly => tr!("変換しないで取り出します (無劣化)").to_string(),
            };
            let w = combo_width(ui, AudioFormat::ALL.into_iter().map(|f| format!("  {}", f.label())).chain([tr!("そのまま (無劣化)"), tr!("入れない")].map(String::from)));
            egui::ComboBox::from_id_salt("audio").width(w).height(COMBO_HEIGHT).selected_text(shown).show_ui(ui, |ui| {
                ui.selectable_value(&mut self.audio, AudioMode::Keep, tr!("そのまま (無劣化)")).on_hover_text(keep_hint);
                for g in Group::ORDER {
                    ui.label(RichText::new(g.label()).small().weak());
                    for f in AudioFormat::ALL.into_iter().filter(|f| f.group() == g) {
                        let fits = match self.container {
                            Container::Video(i) => plan::audio_fits(i, f),
                            Container::AudioOnly => true,
                        };
                        let text = format!("  {}", if video_container { f.name() } else { f.label() });
                        let r = ui.add_enabled(fits, egui::Button::selectable(self.audio == AudioMode::Convert(f), text));
                        let r = if fits { r.on_hover_text(f.desc()) } else { r.on_disabled_hover_text(tf!("{} に入れられません", shown_container(self.container))) };
                        if r.clicked() {
                            self.audio = AudioMode::Convert(f);
                        }
                    }
                }
                ui.separator();
                ui.add_enabled(video_container, egui::Button::selectable(self.audio == AudioMode::Remove, tr!("入れない"))).clicked().then(|| self.audio = AudioMode::Remove);
            })
            .response
            .on_hover_text(tr!("非可逆 (Opus / AAC / WMA / MP3) は、変換を繰り返すほど劣化します (写真の JPEG のように)。大きさを減らしたいとき向け。可逆 (FLAC / WAV) は劣化しません (PNG のように)。編集の中間データや品質重視向け"));
            // AAC のエンコーダー
            if self.uses_aac() {
                ui.add_space(14.0);
                ui.label(tr!("AAC のエンコーダー"));
                let w = combo_width(ui, self.aac_choices.iter().map(|a| a.label().to_string()));
                egui::ComboBox::from_id_salt("aac").width(w).height(COMBO_HEIGHT).selected_text(self.aac.label()).show_ui(ui, |ui| {
                    for a in &self.aac_choices {
                        ui.selectable_value(&mut self.aac, *a, a.label());
                    }
                });
            }
        });
        // コンテナを変えて、選んでいた音声の形式が入れられなくなったら「そのまま」に戻す
        match (self.container, self.audio) {
            (Container::Video(i), AudioMode::Convert(f)) if !plan::audio_fits(i, f) => self.audio = AudioMode::Keep,
            (Container::AudioOnly, AudioMode::Remove) => self.audio = AudioMode::Keep,
            _ => {}
        }
        // 説明（1 行ずつ）
        let mut notes = Vec::new();
        if let Container::Video(i) = self.container {
            notes.push(format!("{}: {}", VIDEO_FORMATS[i].label, lemonteavideo_i18n::tr(VIDEO_FORMATS[i].desc)));
        }
        if let AudioMode::Convert(f) = self.audio {
            notes.push(format!("{}: {}", f.name(), f.desc()));
        }
        if self.uses_aac() {
            notes.push(
                match self.aac {
                    AacEncoder::CoreAudio => tr!("AAC: この PC の CoreAudio AAC を使います (音声を取り出して符号化し、まとめ直します)。モノラルは CoreAudio AAC の上限の 256kbps になります"),
                    AacEncoder::Fdk => tr!("AAC: libfdk_aac を使います (サンプリング周波数の 6 倍 × チャンネル数のビットレート)"),
                    AacEncoder::Ffmpeg => tr!("AAC: FFmpeg の AAC を使います"),
                }
                .to_string(),
            );
        }
        if video_container && self.items.iter().any(|i| i.streams.is_ok() && !i.is_video()) {
            notes.push(tr!("音声のファイルは、コンテナに関係なく音声だけのファイルにします").into());
        }
        for n in notes {
            ui.label(RichText::new(n).small().weak());
        }
    }

    fn uses_aac(&self) -> bool {
        self.items.iter().any(|it| {
            let t = self.target(it);
            match t {
                Target::Audio(f) => f == AudioFormat::Aac,
                Target::Video { audio: AudioMode::Convert(f), .. } => f == AudioFormat::Aac,
                // そのまま: 入れられない音声があれば、コンテナの決まった形式に変換する
                Target::Video { format, audio: AudioMode::Keep, .. } => VIDEO_FORMATS[format].audio_to == AudioFormat::Aac && self.plan(it).is_some_and(|p| p.streams.iter().any(|(s, a)| s.kind == StreamKind::Audio && matches!(a, Action::Convert(_)))),
                _ => false,
            }
        })
    }
}

impl eframe::App for App {
    /// 画面の中の状態 (スクロールなど) は覚えない。ウィンドウの位置・大きさだけ覚える (`remember_window`)
    fn persist_egui_memory(&self) -> bool {
        false
    }

    /// 最小化しているときの窓の大きさを覚えない
    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        lemonteavideo_ui::save_window(storage);
    }

    /// 最小化していても呼ばれる
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll();
        self.close.logic(ctx, self.running.is_some());
    }

    fn ui(&mut self, root: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = &root.ctx().clone();
        self.surface_retry.tick(ctx, frame);
        self.gpu_recover.tick(ctx, frame);
        if self.close.dialog(ctx, tr!("変換中です。終了すると中止し、途中のファイルは消します。")) {
            if let Some(r) = &self.running {
                r.cancel.store(true, Ordering::Relaxed);
            }
        }
        if self.running.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
        // libfdk_aac を調べ終えたら、使えるときだけ選択肢に足す。使えないのに選ばれていたら (--aac fdk) 最初の選択肢に戻す
        let checked = self.fdk.lock().unwrap().clone();
        match checked {
            Some(Some(_)) if !self.aac_choices.contains(&AacEncoder::Fdk) => {
                let at = self.aac_choices.iter().position(|a| *a == AacEncoder::Ffmpeg).unwrap_or(self.aac_choices.len());
                self.aac_choices.insert(at, AacEncoder::Fdk);
            }
            Some(None) if self.aac == AacEncoder::Fdk => {
                self.aac = self.aac_choices[0];
                // 使えないので戻しただけ (選び直していない) なので、設定ファイルの libfdk_aac は残す
                if let Some(s) = &mut self.saved {
                    s.aac = self.aac;
                }
            }
            _ => {}
        }
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).filter(|p| !p.as_os_str().is_empty()).collect());
        if !dropped.is_empty() && self.running.is_none() {
            self.add(dropped);
        }
        let busy = self.running.is_some();
        egui::CentralPanel::default().show(root, |ui| {
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                ui.heading(tf!("{} - 変換(ベータ)", lemonteavideo_ui::APP_NAME));
                ui.label(RichText::new(tr!("動画・音声の形式をプリセットから簡単に変換します。ファイルをここへドロップするか「ファイルを追加...」で選んでください。同じ名前のファイルがあっても上書きはしません")).weak());
                ui.add_space(6.0);
                ui.add_enabled_ui(!busy, |ui| {
                    ui.horizontal(|ui| {
                        if ui.button(tr!("ファイルを追加...")).clicked() {
                            let all: Vec<&str> = MEDIA_EXT.to_vec();
                            if let Some(f) = rfd::FileDialog::new().add_filter(tr!("動画・音声"), &all).add_filter(tr!("すべて"), &["*"]).pick_files() {
                                self.add(f);
                            }
                        }
                        if ui.button(tr!("一覧を空にする")).clicked() {
                            self.items.clear();
                            self.selected = 0;
                        }
                    });
                });
                // ---- ファイルの一覧 ----
                ui.add_space(4.0);
                let mut remove = None;
                egui::Grid::new("files").striped(true).num_columns(4).spacing([14.0, 4.0]).show(ui, |ui| {
                    ui.label(RichText::new(tr!("ファイル")).strong());
                    ui.label(RichText::new(tr!("種類")).strong());
                    ui.label(RichText::new(tr!("状態")).strong());
                    ui.label("");
                    ui.end_row();
                    let prog = self.running.as_ref().map(|r| *r.progress.lock().unwrap());
                    for (i, it) in self.items.iter().enumerate() {
                        if ui.selectable_label(self.selected == i, it.name()).on_hover_text(it.path.to_string_lossy()).clicked() {
                            self.selected = i;
                        }
                        ui.label(match &it.streams {
                            Err(_) => tr!("読めません"),
                            Ok(_) if it.is_video() => tr!("動画"),
                            Ok(_) => tr!("音声"),
                        });
                        match &it.status {
                            Status::Waiting => {
                                let refused = if self.custom { None } else { self.plan(it).and_then(|p| p.refused) };
                                match (&it.streams, refused) {
                                    (Err(e), _) => ui.label(RichText::new(e).color(Pal::of(ui).err())),
                                    (_, Some(r)) => ui.label(RichText::new(r).color(Pal::of(ui).warn())),
                                    _ => ui.label(RichText::new(tr!("待ち")).weak()),
                                };
                            }
                            Status::Running => {
                                let p = prog.filter(|p| p.0 == i).map(|p| p.1).unwrap_or(0.0);
                                ui.add(egui::ProgressBar::new(p as f32).desired_width(220.0).text(tf!("変換中 {:.0}%", p * 100.0)));
                            }
                            Status::Done(outs) => {
                                let names: Vec<String> = outs.iter().map(|o| o.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()).collect();
                                ui.label(RichText::new(tf!("済み: {}", names.join(", "))).color(Pal::of(ui).ok()));
                            }
                            Status::Failed(e) => {
                                ui.label(RichText::new(tf!("失敗: {}", e.lines().last().unwrap_or(e))).color(Pal::of(ui).err())).on_hover_text(e.as_str());
                            }
                        }
                        if !busy && ui.small_button(tr!("外す")).clicked() {
                            remove = Some(i);
                        }
                        ui.end_row();
                    }
                });
                if let Some(i) = remove {
                    self.items.remove(i);
                    self.selected = self.selected.min(self.items.len().saturating_sub(1));
                }
                if self.items.is_empty() {
                    ui.label(RichText::new(tr!("まだファイルがありません")).weak());
                }
                ui.separator();
                // ---- 出力の形式: コンテナ・映像・音声 ----
                ui.add_enabled_ui(!busy, |ui| self.format_row(ui));
                ui.separator();
                // ---- 選択中のファイル ----
                if let Some(it) = self.items.get(self.selected) {
                    ui.label(RichText::new(tf!("選択中: {}", it.name())).strong());
                    match &it.streams {
                        Err(e) => {
                            ui.label(RichText::new(e).color(Pal::of(ui).err()));
                        }
                        Ok(_) => {
                            let p = self.plan(it);
                            let mut toggle = None;
                            egui::Grid::new("streams").striped(true).num_columns(4).spacing([14.0, 3.0]).show(ui, |ui| {
                                if let Some(p) = &p {
                                    for (k, (s, act)) in p.streams.iter().enumerate() {
                                        let mut keep = it.keep.get(k).copied().unwrap_or(true);
                                        if ui.add_enabled(!busy && !self.custom, egui::Checkbox::new(&mut keep, format!("{} {}", s.kind.label(), s.index))).changed() {
                                            toggle = Some(k);
                                        }
                                        ui.label(&s.codec);
                                        ui.label(RichText::new(&s.detail).small());
                                        let color = match act {
                                            Action::Copy => Pal::of(ui).ok(),
                                            Action::Convert(_) => Pal::of(ui).info(),
                                            Action::Drop(_) => ui.visuals().weak_text_color(),
                                            Action::Refuse(_) => Pal::of(ui).warn(),
                                        };
                                        ui.label(RichText::new(if self.custom { tr!("(直接入力のコマンドに従う)").to_string() } else { act.label() }).color(color));
                                        ui.end_row();
                                    }
                                }
                            });
                            if let Some(k) = toggle {
                                let it = &mut self.items[self.selected];
                                if let Some(v) = it.keep.get_mut(k) {
                                    *v = !*v;
                                }
                            }
                        }
                    }
                    ui.add_space(4.0);
                }
                // ---- ffmpeg のコマンド（上級者向け） ----
                egui::CollapsingHeader::new(tr!("ffmpeg のコマンド (上級者向け)")).default_open(self.custom).show(ui, |ui| {
                    if let Some(p) = self.items.get(self.selected).and_then(|it| self.plan(it)) {
                        if !self.custom {
                            for o in &p.outputs {
                                let mut s = plan::shown(&plan::join_args(&o.args));
                                ui.add(egui::TextEdit::multiline(&mut s).desired_rows(2).desired_width(f32::INFINITY).font(egui::TextStyle::Monospace));
                            }
                        }
                    }
                    ui.add_enabled_ui(!busy, |ui| {
                        let was = self.custom;
                        ui.checkbox(&mut self.custom, tr!("コマンドを自分で書く (一覧の全部のファイルに使う)"));
                        if self.custom && !was && self.custom_text.trim().is_empty() {
                            // 今の設定のコマンドから始める
                            self.custom_text = self
                                .items
                                .get(self.selected)
                                .and_then(|it| self.plan(it))
                                .and_then(|p| p.outputs.first().map(|o| {
                                    let mut a = o.args.clone();
                                    if let Some(l) = a.last_mut() {
                                        *l = format!("{}.{}", plan::OUT, o.ext);
                                    }
                                    plan::shown(&plan::join_args(&a))
                                }))
                                .unwrap_or_else(|| plan::shown(&format!("-hide_banner -y -i {} -c copy {}.mkv", plan::IN, plan::OUT)));
                        }
                        if self.custom {
                            ui.add(egui::TextEdit::multiline(&mut self.custom_text).desired_rows(3).desired_width(f32::INFINITY).font(egui::TextStyle::Monospace));
                            ui.label(
                                RichText::new(tf!(
                                    "入力は {in}、出力は {out}.拡張子 と書きます (出力は保存先のフォルダに元のファイルと同じ名前で作ります。同じ名前があれば上書きせず名前を変えます)。CoreAudio AAC は -c:a aac_at -b:a 320k と書きます (そのときは音声を -map 0:番号 で指定し、音声の加工はしないでください)",
                                    in = plan::shown(plan::IN),
                                    out = plan::shown(plan::OUT)
                                ))
                                .small()
                                .weak(),
                            );
                        }
                    });
                });
                ui.separator();
                // ---- 保存先 ----
                ui.add_enabled_ui(!busy, |ui| {
                    ui.label(RichText::new(tr!("保存先")).strong());
                    ui.horizontal(|ui| {
                        ui.radio_value(&mut self.use_out_dir, false, tr!("元のファイルと同じフォルダ"));
                        ui.radio_value(&mut self.use_out_dir, true, tr!("次のフォルダ:"));
                        let shown = if self.out_dir.as_os_str().is_empty() { tr!("(まだ選んでいません)").to_string() } else { self.out_dir.to_string_lossy().into_owned() };
                        let missing = !self.out_dir.as_os_str().is_empty() && !self.out_dir.is_dir();
                        let text = RichText::new(shown);
                        let text = if missing { text.color(Pal::of(ui).err()) } else if self.use_out_dir { text } else { text.weak() };
                        ui.label(text).on_hover_text(if missing { tr!("このフォルダはありません") } else { "" });
                        if ui.button(tr!("選ぶ...")).clicked() {
                            let mut d = rfd::FileDialog::new().set_title(tr!("保存先のフォルダ"));
                            if self.out_dir.is_dir() {
                                d = d.set_directory(&self.out_dir);
                            }
                            if let Some(f) = d.pick_folder() {
                                self.out_dir = f;
                                self.use_out_dir = true;
                            }
                        }
                    });
                    if self.use_out_dir && self.out_dir.as_os_str().is_empty() {
                        ui.label(RichText::new(tr!("フォルダを選ぶまでは、元のファイルと同じフォルダに作ります")).small().weak());
                    }
                });
                ui.separator();
                // ---- 実行 ----
                ui.horizontal(|ui| {
                    if busy {
                        if ui.button(tr!("中止")).clicked() {
                            if let Some(r) = &self.running {
                                r.cancel.store(true, Ordering::Relaxed);
                            }
                        }
                        ui.spinner();
                    } else {
                        let n = self.jobs().len();
                        if ui.add_enabled(n > 0, egui::Button::new(RichText::new(tf!("変換する ({n} 個)")).size(16.0).color(egui::Color32::WHITE).strong()).fill(ui.visuals().selection.bg_fill).min_size(egui::vec2(160.0, 30.0))).clicked() {
                            self.start();
                        }
                    }
                    if !self.message.is_empty() {
                        ui.label(&self.message);
                    }
                });
                ui.add_space(12.0);
                ui.label(RichText::new(format!("ffmpeg: {}", self.ffmpeg.display())).small().weak());
            });
        });
        self.save_settings();
        self.autotest(ctx);
    }
}

impl App {
    /// 自己テスト: (変換して) 画面を撮って終わる
    fn autotest(&mut self, ctx: &egui::Context) {
        let Some(mut at) = self.autotest.take() else { return };
        self.autotest_step(ctx, &mut at);
        self.autotest = Some(at);
    }

    fn autotest_step(&mut self, ctx: &egui::Context, at: &mut AutoTest) {
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
        let el = at.start.elapsed().as_secs_f64();
        match at.stage {
            0 if el > 1.5 => {
                // libfdk_aac を調べ終えるまで待つ（最大 10 秒）
                if self.fdk.lock().unwrap().is_none() && el < 10.0 {
                    return;
                }
                at.stage = 1;
                for it in &self.items {
                    if let Some(p) = self.plan(it) {
                        for o in &p.outputs {
                            println!("autotest: {} → {}", it.name(), plan::join_args(&o.args));
                        }
                        if let Some(r) = &p.refused {
                            println!("autotest: {} は変換できない: {r}", it.name());
                        }
                    }
                }
                if at.run {
                    self.start();
                }
            }
            1 if self.running.is_none() => {
                at.stage = 2;
                for it in &self.items {
                    match &it.status {
                        Status::Done(o) => println!("autotest: 完了 {} → {:?}", it.name(), o),
                        Status::Failed(e) => println!("autotest: 失敗 {}: {e}", it.name()),
                        _ => {}
                    }
                }
                let (out, done) = (at.out.clone(), at.done.clone());
                ctx.request_screenshot(move |img| {
                    let _ = save_png(&out, &img);
                    done.store(true, Ordering::Release);
                });
            }
            _ => {}
        }
        if at.done.load(Ordering::Acquire) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }
}

/// プルダウンを開いたときの高さの上限（全部の項目がスクロールせずに見えるように、大きくしておく）
const COMBO_HEIGHT: f32 = 2000.0;

/// プルダウンの幅: 選べるものの一番長い文字が最後まで見える幅（右の ▼ の分も足す）
fn combo_width(ui: &egui::Ui, texts: impl IntoIterator<Item = String>) -> f32 {
    let font = egui::TextStyle::Button.resolve(ui.style());
    let painter = ui.painter();
    let text_w = texts.into_iter().map(|t| painter.layout_no_wrap(t, font.clone(), Color32::WHITE).size().x).fold(0.0, f32::max);
    let sp = &ui.spacing();
    text_w + sp.button_padding.x * 2.0 + sp.icon_width + sp.icon_spacing + sp.item_spacing.x + 4.0
}

fn shown_container(c: Container) -> &'static str {
    match c {
        Container::Video(i) => VIDEO_FORMATS[i].label,
        Container::AudioOnly => tr!("音声だけ"),
    }
}

fn save_png(path: &Path, img: &egui::ColorImage) -> std::io::Result<()> {
    let f = std::io::BufWriter::new(std::fs::File::create(path)?);
    let [w, h] = img.resolution();
    let mut enc = png::Encoder::new(f, w as u32, h as u32);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut wr = enc.write_header().map_err(std::io::Error::other)?;
    let bytes: Vec<u8> = img.pixels().iter().flat_map(|c| c.to_array()).collect();
    wr.write_image_data(&bytes).map_err(std::io::Error::other)
}
