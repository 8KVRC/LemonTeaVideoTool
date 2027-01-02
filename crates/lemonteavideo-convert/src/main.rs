//! lemonteavideo-convert: 変換（動画・音声を、することを選んで簡単に変換）
//!
//! 使い方: lemonteavideo-convert <ファイル>...（またはウィンドウにドロップ）
//! - 「動画サイトに投稿」「どこでも再生」などから、することを選ぶ。映像を作り直すか・そのまま写すか・何もしなくてよいかは、
//!   ファイルごとに自動で決めて、できあがりの見込みを出す（計画は `make`、実行は `exec`、見込みは `estimate`、画面は `screen`）
//! - 「形式だけ変える」「音声だけ取り出す」は映像を作り直さない（`-c copy` で無劣化。入れられない音声は変換、入れられない映像は断る）
//! - 音声は Opus / AAC / FLAC / WAV / Vorbis / WMA / MP3 / MP2 に変換。AAC は CoreAudio AAC が使えれば優先
//! - 複数のファイルをまとめて変換。保存先は元のファイルと同じフォルダか、選んだフォルダ（同じ名前があれば上書きせず名前を変える）
//! - 上級者向けに、ffmpeg のコマンドを表示・自分で書ける

// コンソールの窓を出さない (起動画面から起動したときにコマンドプロンプトの画面が出ないように)。
// コマンドプロンプトから起動したときの出力は `attach_parent_console` で、その画面に出す
#![windows_subsystem = "windows"]

#[macro_use]
extern crate lemonteavideo_i18n;

mod estimate;
mod exec;
mod look;
mod make;
mod plan;
mod screen;
mod settings;

use eframe::egui;
use estimate::{Estimate, Measuring};
use look::Look;
use make::{Decision, Fix, Kind, Make, Purpose, Quality, VideoMode, Want};
use plan::{AacEncoder, AudioFormat, AudioMode, VIDEO_FORMATS};
use lemonteavideo_core::vr::Vr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const MEDIA_EXT: &[&str] = &["mov", "mp4", "mkv", "webm", "avi", "wmv", "mxf", "m4v", "ts", "m2ts", "mts", "mpg", "mpeg", "vob", "flv", "wav", "mp3", "m4a", "aac", "flac", "ogg", "opus", "wma"];

/// 変換の状態
#[derive(Clone, PartialEq)]
enum Status {
    Waiting,
    Running,
    Done(Vec<PathBuf>),
    Failed(String),
}

/// 1 つのファイルをどう変換するか。一括設定なら一覧の全部に、個別設定ならファイルごとに持つ
#[derive(Clone, Copy, PartialEq, Debug)]
struct Setup {
    want: Want,
    /// レターボックスを自動で削る
    letterbox: bool,
    /// 古い映像を自動で直す（オフなら、ファイルごとに選ぶ）
    fix_auto: bool,
    aac: AacEncoder,
}

impl Setup {
    /// `before` から `after` で変えた項目だけを写す（いくつも選んで変えたとき、変えていない項目はファイルごとの値のまま）
    fn take(&mut self, before: &Setup, after: &Setup) {
        macro_rules! take {
            ($($($f:ident).+),+) => { $(if before.$($f).+ != after.$($f).+ { self.$($f).+ = after.$($f).+; })+ };
        }
        take!(
            want.purpose, want.site.site, want.site.account, want.site.short, want.site.high_quality, want.site.dither, want.site.no_audio, want.any_preset, want.web_preset, want.vp9_cpu, want.any_size, want.web_size, want.quality,
            want.no_audio, want.multipass, want.keep, want.container, want.audio, want.sound, want.custom.container, want.custom.video, want.custom.audio, want.custom.size, want.custom.video_args, want.custom.audio_args, want.vr, letterbox, fix_auto, aac
        );
        for (k, f) in self.want.fps.iter_mut().enumerate() {
            if before.want.fps[k] != after.want.fps[k] {
                *f = after.want.fps[k];
            }
        }
        for (k, l) in self.want.limits.iter_mut().enumerate() {
            if before.want.limits[k] != after.want.limits[k] {
                *l = after.want.limits[k];
            }
        }
    }
}

/// 一覧の 1 つ
struct Item {
    path: PathBuf,
    /// 調べた結果（None は調べている途中）
    look: Option<Result<Look, String>>,
    /// 残すトラック。映像を作り直す用途（はじめは、いちばん良い映像と 1 本目の音声）と、写すだけの用途（はじめは全部）で別々に持つ
    keep_make: Vec<bool>,
    keep_copy: Vec<bool>,
    /// 古い映像の直し方（手動のとき）と、このファイルのレターボックスを削るか
    fix: Fix,
    status: Status,
    /// 個別設定（まだ変えていなければ None で、一括設定と同じ）
    own: Option<Setup>,
    /// 個別設定で、設定を変えるために選んでいる（いくつでも）
    picked: bool,
    /// 測り終えた見込み（測ったときの設定と、その結果。測れなければ None）
    measured: Option<(Make, Option<Estimate>)>,
}

impl Item {
    fn new(path: PathBuf) -> Item {
        Item { path, look: None, keep_make: Vec::new(), keep_copy: Vec::new(), fix: Fix::AUTO, status: Status::Waiting, own: None, picked: false, measured: None }
    }

    fn set_look(&mut self, l: Result<Look, String>) {
        if let Ok(l) = &l {
            self.keep_make = l.first_choice();
            self.keep_copy = vec![true; l.streams.len()];
        }
        self.look = Some(l);
    }

    fn found(&self) -> Option<&Look> {
        self.look.as_ref()?.as_ref().ok()
    }

    fn name(&self) -> String {
        self.path.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
    }
}

/// ファイル 1 つですること
/// 保存先のフォルダがあるか。つながらない共有フォルダは、答えが返るまで何秒もかかるので、画面とは別のスレッドで確かめて覚える
#[derive(Default)]
struct DirSeen {
    path: PathBuf,
    asked: Option<std::time::Instant>,
    /// 分かった答え（まだなら None）
    answer: Arc<Mutex<Option<bool>>>,
    busy: Arc<AtomicBool>,
}

impl DirSeen {
    /// `dir` があるか（まだ分からなければ「ある」とみなし、分かったら描き直す）
    fn ok(&mut self, ctx: &egui::Context, dir: &std::path::Path) -> bool {
        if self.path != dir {
            *self = DirSeen { path: dir.to_path_buf(), ..Default::default() };
        }
        if self.asked.is_none_or(|t| t.elapsed().as_secs() >= 3) && !self.busy.swap(true, Ordering::Relaxed) {
            self.asked = Some(std::time::Instant::now());
            let (p, answer, busy, ctx) = (self.path.clone(), self.answer.clone(), self.busy.clone(), ctx.clone());
            std::thread::spawn(move || {
                let is = p.is_dir();
                if answer.lock().unwrap().replace(is) != Some(is) {
                    ctx.request_repaint();
                }
                busy.store(false, Ordering::Relaxed);
            });
        }
        self.answer.lock().unwrap().unwrap_or(true)
    }
}

/// 書き始める直前に、できるファイルの名前を取っておく: 決めたときには空いていた名前が、ほかの窓の「変換」やほかのソフトに
/// 使われていれば、番号を付け直す（空のファイルを先に作るので、同時でも重ならない）。引数の中の名前も直す。
/// 引数にその名前がそのまま出てこないもの（直接入力で、連番の画像などにしたとき）は、そのまま
fn claim(out: PathBuf, args: Option<&mut Vec<String>>) -> PathBuf {
    let same = |a: &String| std::path::Path::new(a) == out;
    if args.as_ref().is_some_and(|a| !a.iter().any(same)) {
        return out;
    }
    let stem = out.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    // もう付いている番号「 (2)」は外してから
    let base = stem.strip_suffix(')').and_then(|s| s.rsplit_once(" (")).filter(|(_, n)| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit())).map_or(stem.as_str(), |x| x.0);
    let ext = out.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    let names = std::iter::once(out.clone()).chain((2..10_000).map(|n| out.with_file_name(format!("{base} ({n}){ext}"))));
    for p in names {
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&p) {
            Ok(_) => {
                if let Some(a) = args {
                    a.iter_mut().filter(|a| same(a)).for_each(|a| *a = p.to_string_lossy().into_owned());
                }
                return p;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            // 書けない理由は、変換のほうで知らせる
            Err(_) => break,
        }
    }
    out
}

/// 取っておいただけで、何も書かれなかった名前を片付ける
fn unclaim(out: &std::path::Path) {
    if std::fs::metadata(out).is_ok_and(|m| m.is_file() && m.len() == 0) {
        let _ = std::fs::remove_file(out);
    }
}

enum Work {
    /// ffmpeg の引数のとおりに（出力ごと）。カスタムで選んだエンコーダーで作るときは、その引数 (`-c:v` から) と大きさも
    Args(Vec<(PathBuf, Vec<String>)>, Option<(Vec<String>, (u32, u32))>),
    /// 映像を作り直す
    Make(Box<Make>, PathBuf),
}

struct Job {
    item: usize,
    work: Work,
    seconds: f64,
    /// 付ける VR のメタデータ
    vr: Option<Vr>,
}

struct Running {
    cancel: Arc<AtomicBool>,
    /// (今のファイルの番号, 進み具合 0〜1。上限を超えて作り直しているときは、その回数を足したもの (`exec::round_of`))
    progress: Arc<Mutex<(usize, f64)>>,
    results: Arc<Mutex<Vec<(usize, Status)>>>,
    handle: Option<std::thread::JoinHandle<()>>,
    /// この回に始めたもの（`items` の番号）
    jobs: Vec<usize>,
    /// そのうち、マルチパスで作るもの
    twice: Vec<usize>,
    /// 今のファイルの、今の回を始めた時刻: ((ファイルの番号, 作り直した回数), 時刻)
    since: ((usize, usize), Instant),
    eta: lemonteavideo_media::eta::Eta,
    /// 今のファイルの残り（秒）
    left: Option<f64>,
}

/// (映像, 音声) のエンコーダーの、名前と表示
type Encoders = Arc<(Vec<(String, String)>, Vec<(String, String)>)>;

struct App {
    /// 画面のサーフェスの設定に失敗したら、次のフレームで設定し直す (lemonteavideo_ui::gpu_errors)
    surface_retry: lemonteavideo_ui::gpu_errors::SurfaceRetry,
    /// GPU が止まっても、別の装置で描き続ける
    gpu_recover: lemonteavideo_ui::gpu_recover::GpuRecover,
    /// 変換中に閉じるときの確認
    close: lemonteavideo_ui::close_guard::CloseGuard,
    items: Vec<Item>,
    /// 裏で調べ終えたファイル
    looked: Arc<Mutex<Vec<(PathBuf, Result<Look, String>)>>>,
    /// 「変換する」を押したときに、まだ調べている途中のファイルがあったので、調べ終わったら始める
    soon: bool,
    /// 今、レターボックスを調べているファイルと、その結果 (調べ終わるまで None)
    banding: Option<(PathBuf, Arc<Mutex<Option<Option<lemonteavideo_media::letterbox::Letterbox>>>>)>,
    /// 選んでいるファイル（いくつも選んでいるときは、最後に選んだもの）
    selected: usize,
    /// 一括設定
    batch: Setup,
    /// 個別設定にしている
    each: bool,
    /// 画面で変えている設定（一括設定か、選んでいるファイルの設定の写し。`screen` が描く前後で出し入れする）
    now: Setup,
    aac_choices: Vec<AacEncoder>,
    ffmpeg: PathBuf,
    /// 使う ffmpeg の映像と音声のエンコーダー (名前と表示。調べている途中は None)
    encoders: Arc<Mutex<Option<Encoders>>>,
    /// カスタムの、映像と音声の一覧の検索欄
    search: [String; 2],
    /// 使う ffmpeg に libfdk_aac が入っていれば、その ffmpeg（調べている途中は None。入っていなければ Some(None)）
    fdk: Arc<Mutex<Option<Option<PathBuf>>>>,
    custom: bool,
    custom_text: String,
    /// 「ffmpeg のコマンド」を開いておく（ベテラン・コマンドを自分で書くとき）
    command_open: bool,
    tracks_open: bool,
    /// 自己テスト: 開いて撮るプルダウン (container / video / audio / preset) と、帯の絵 (bands)
    open_list: String,
    /// 保存先を選んだフォルダにする（オフなら元のファイルと同じフォルダ）
    use_out_dir: bool,
    /// 保存先のフォルダがあるか
    out_dir_seen: DirSeen,
    /// 選んだ保存先（オフにしても覚えておく）
    out_dir: PathBuf,
    /// 見込みを測っているもの
    measuring: Option<Measuring>,
    /// 最後に設定が変わった時刻（続けて変えている間は測り始めない）
    changed: Instant,
    running: Option<Running>,
    message: String,
    /// まだ使い方（初心者・一般・ベテラン）を選んでいないので、選ぶ画面を出す
    ask_experience: bool,
    autotest: Option<AutoTest>,
    /// 設定ファイルに書いてある (読んだ・書いた) 設定。変わったら書く。自己テストでは None (書かない)
    saved: Option<settings::Saved>,
}

struct AutoTest {
    out: PathBuf,
    run: bool,
    /// 見込みを測り終えるまで待つ
    estimate: bool,
    /// 調べ終わる前に「変換する」を押す
    early: bool,
    stage: u32,
    start: Instant,
    done: Arc<AtomicBool>,
}

/// コマンドラインで選んだこと（自己テスト用。書かなければ前回の設定）
#[derive(Default)]
struct Options {
    files: Vec<PathBuf>,
    autotest: Option<PathBuf>,
    run: bool,
    estimate: bool,
    early: bool,
    show_experience: bool,
    /// 自己テストの窓の大きさ
    window: Option<[f32; 2]>,
    tracks: bool,
    open_list: String,
    command: bool,
    custom: Option<String>,
    out_dir: Option<PathBuf>,
    /// 個別設定にして、ファイルに順に割り当てる用途（legacy,web,site など）
    each: Vec<Purpose>,
    /// (引数, 値)
    rest: Vec<(String, String)>,
}

impl Options {
    fn parse(args: impl Iterator<Item = String>) -> Options {
        let mut o = Options::default();
        let mut it = args;
        while let Some(a) = it.next() {
            match a.as_str() {
                "--autotest" => o.autotest = it.next().map(PathBuf::from),
                // 自己テストで変換まで行う
                "--autotest-run" => o.run = true,
                // 自己テストで、できあがりの見込みを測り終えるまで待つ
                "--autotest-estimate" => o.estimate = true,
                "--autotest-early" => o.early = true,
                "--show-experience" => o.show_experience = true,
                "--autotest-window" => o.window = it.next().and_then(|s| s.split_once('x').and_then(|(w, h)| Some([w.parse().ok()?, h.parse().ok()?]))),
                "--tracks" => o.tracks = true,
                "--open-list" => o.open_list = it.next().unwrap_or_default(),
                "--command" => o.command = true,
                // 直接入力の引数（{入力} / {出力}.拡張子）
                "--custom" => o.custom = it.next(),
                // 保存先のフォルダ（設定には書かない）
                "--out-dir" => o.out_dir = it.next().map(PathBuf::from),
                "--each" => o.each = it.next().unwrap_or_default().split(',').filter_map(Purpose::from_id).collect(),
                "--no-audio" | "--remake" => o.rest.push((a, String::new())),
                // すること: site / legacy / web / custom / remux / audio
                "--purpose"
                // 動画サイト（niconico,premium,hq など）・web と legacy の形式 (webm / vp9 / vp9-cpu / vp8 / mp4 / avi / mpg)・解像度 (original / 240 / 360 / 480 / 720 / 2k / 2.5k / 4k)・コマの数 (original / 60 / 60000/1001)・
                // 画質 (fine / standard / small)・上限 (MB)・古い映像の直し (auto / manual)・レターボックス (on / off)
                | "--site" | "--format" | "--size" | "--fps" | "--quality" | "--limit" | "--fix" | "--letterbox" | "--video-args" | "--audio-args" | "--vr"
                // カスタムのコンテナ (mp4 / mkv など) と映像 (`make::VideoMode::id`。hevc / h264 / copy / none など)
                | "--container" | "--video"
                // コンテナ: mp4 / mov / mkv / webm / wmv / mpg / avi / audio（音声だけ）。映像を作り直さない用途になる。
                // 前の書き方の audio-copy / opus / aac / flac / wav / wma / mp3 などは「音声だけ」+ 音声の指定
                | "--target"
                // 音声: keep / none / opus / aac / flac / wav / wma / mp3 / mp2。AAC のエンコーダー: coreaudio / fdk / ffmpeg
                | "--audio" | "--aac" => {
                    if let Some(v) = it.next() {
                        o.rest.push((a, v));
                    }
                }
                s if s.starts_with("--") => {}
                s => o.files.push(PathBuf::from(s)),
            }
        }
        o
    }

    fn apply(&self, app: &mut App) {
        let audio_format = |t: &str| AudioFormat::ALL.into_iter().find(|f| settings::audio_key(*f) == t);
        let w = &mut app.batch.want;
        for (k, v) in &self.rest {
            let v = v.as_str();
            match k.as_str() {
                "--purpose" => w.purpose = Purpose::from_id(v).unwrap_or(w.purpose),
                "--site" => w.site = lemonteavideo_media::sites::Options::parse(v).unwrap_or(w.site),
                "--format" => {
                    let (name, cpu) = v.strip_suffix("-cpu").map_or((v, false), |n| (n, true));
                    if let (Some(p), Some(now)) = (w.purpose.presets().iter().copied().find(|p| p.id() == name), w.preset_mut()) {
                        *now = p;
                        w.vp9_cpu = cpu;
                    }
                }
                "--size" => {
                    if let Some(z) = w.purpose.sizes().iter().copied().find(|z| z.id() == v) {
                        *(match w.purpose {
                            Purpose::Web => &mut w.web_size,
                            Purpose::Custom => &mut w.custom.size,
                            _ => &mut w.any_size,
                        }) = z;
                    }
                }
                "--fps" => {
                    if let (Some(f), Some(r)) = (settings::fps_from(v), w.rate_mut()) {
                        *r = f;
                    }
                }
                "--quality" => w.quality = Quality::ALL.into_iter().find(|q| q.id() == v).unwrap_or(w.quality),
                "--limit" => {
                    if let Some(l) = w.limit_mut() {
                        *l = v.parse().ok();
                    }
                }
                "--container" => w.custom.container = VIDEO_FORMATS.iter().position(|f| f.ext == v).unwrap_or(w.custom.container),
                "--video" => w.custom.video = VideoMode::from_id(v).unwrap_or(w.custom.video),
                "--video-args" => w.custom.video_args = Some(plan::intern(v)),
                "--audio-args" => w.custom.audio_args = Some(plan::intern(v)),
                "--fix" => app.batch.fix_auto = v != "manual",
                "--letterbox" => app.batch.letterbox = v != "off",
                "--vr" => w.vr = Vr::from_id(v),
                "--no-audio" => w.no_audio = true,
                "--multipass" => w.multipass = true,
                "--remake" => w.keep = false,
                "--target" => {
                    if let Some(i) = VIDEO_FORMATS.iter().position(|f| f.ext == v) {
                        (w.purpose, w.container) = (Purpose::Remux, i);
                    } else {
                        (w.purpose, w.sound) = (Purpose::Audio, audio_format(v));
                    }
                }
                "--audio" => {
                    let f = audio_format(v);
                    w.audio = if v == "none" { AudioMode::Remove } else { f.map_or(AudioMode::Keep, AudioMode::Convert) };
                    (w.custom.audio, w.sound) = (v.strip_prefix(make::RAW).map_or(w.audio, |e| AudioMode::Raw(plan::intern(e))), f);
                }
                "--aac" => app.batch.aac = match v {
                    "coreaudio" => AacEncoder::CoreAudio,
                    "fdk" => AacEncoder::Fdk,
                    _ => AacEncoder::Ffmpeg,
                },
                _ => {}
            }
        }
        if let Some(d) = &self.out_dir {
            (app.use_out_dir, app.out_dir) = (true, d.clone());
        }
        if let Some(c) = &self.custom {
            (app.custom, app.custom_text) = (true, c.clone());
        }
        app.command_open |= self.command || app.custom;
        app.tracks_open |= self.tracks;
        app.open_list = self.open_list.clone();
        app.ask_experience |= self.show_experience;
    }
}

fn main() -> eframe::Result<()> {
    // 受け取ったプロジェクトのフォルダに仕込まれた DLL を読まない (どの DLL を読むよりも先に)
    lemonteavideo_media::dll_search::guard();
    lemonteavideo_ui::lang::load();
    lemonteavideo_ui::attach_parent_console();
    // 落ちたとき・パニックしたときにクラッシュレポートを書く (動画編集の次の起動で知らせる)
    lemonteavideo_media::crash::install(tr!("変換"));
    let args = Options::parse(std::env::args().skip(1));
    let mut options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_icon(Arc::new(lemonteavideo_ui::app_icon()))
            .with_inner_size(args.window.unwrap_or([1180.0, 860.0]))
            .with_title(tf!("{} - 変換", lemonteavideo_ui::APP_TITLE))
            .with_drag_and_drop(true),
        ..Default::default()
    };
    lemonteavideo_ui::remember_window(&mut options, "convert", args.autotest.is_some());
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
            #[cfg(not(ltv_legacy))]
            if let Some(rs) = &cc.wgpu_render_state {
                lemonteavideo_ui::gpu_errors::watch(&rs.device, tr!("変換"));
            }
            let mut app = App::new(args.autotest.is_some());
            args.apply(&mut app);
            app.add(args.files.clone(), &cc.egui_ctx);
            app.each |= !args.each.is_empty();
            for (it, p) in app.items.iter_mut().zip(&args.each) {
                it.own = Some(Setup { want: Want { purpose: *p, ..app.batch.want }, ..app.batch });
            }
            // 次からの変更だけを覚える (コマンドラインの指定はそのままでは書かない)。自己テストでは書かない
            app.saved = args.autotest.is_none().then(|| app.remembered());
            app.autotest = args.autotest.clone().map(|out| AutoTest { out, run: args.run, estimate: args.estimate, early: args.early, stage: 0, start: Instant::now(), done: Default::default() });
            Ok(Box::new(app))
        }),
    )
}

impl App {
    fn new(autotest: bool) -> App {
        let ffmpeg = lemonteavideo_media::ffmpeg_exe::find();
        let mut aac_choices = Vec::new();
        if lemonteavideo_media::coreaudio_aac::available() {
            aac_choices.push(AacEncoder::CoreAudio);
        }
        aac_choices.push(AacEncoder::Ffmpeg);
        // 使う ffmpeg に libfdk_aac が入っているかを調べる（ffmpeg を動かして調べるので別スレッドで）。
        // ほかの ffmpeg は探さない（入っていなければ libfdk_aac は選択肢に出さない）
        let encoders = Arc::new(Mutex::new(None));
        let (e, exe) = (encoders.clone(), ffmpeg.clone());
        std::thread::spawn(move || {
            let (video, mut audio) = lemonteavideo_media::encoders::list(&exe);
            audio.retain(|a| a.name != "libfdk_aac");
            let names = |v: Vec<lemonteavideo_media::encoders::Encoder>| v.into_iter().map(|e| (e.name.clone(), e.label())).collect();
            *e.lock().unwrap() = Some(Arc::new((names(video), names(audio))));
        });
        let fdk = Arc::new(Mutex::new(None));
        let f = fdk.clone();
        let exe = ffmpeg.clone();
        std::thread::spawn(move || {
            let has = lemonteavideo_media::ffmpeg_exe::describe(&exe).is_some_and(|i| i.fdk_aac);
            *f.lock().unwrap() = Some(has.then_some(exe));
        });
        std::thread::spawn(|| exec::sweep(&std::env::temp_dir()));
        // 前回の設定 (無い・壊れた・今は使えない値は既定の値)
        let v = settings::read(lemonteavideo_media::ffmpeg_exe::settings_file().as_deref());
        let experience = settings::experience_of(&v);
        let s = settings::Saved::from_json(&v, &aac_choices);
        let batch = Setup { want: s.want, letterbox: s.letterbox, fix_auto: s.fix_auto, aac: s.aac };
        App {
            surface_retry: Default::default(),
            gpu_recover: Default::default(),
            close: Default::default(),
            items: Vec::new(),
            looked: Default::default(),
            selected: 0,
            batch,
            each: s.each,
            now: batch,
            aac_choices,
            ffmpeg,
            fdk,
            custom: s.custom,
            custom_text: s.custom_text,
            command_open: s.custom || experience == Some(lemonteavideo_ui::experience::Experience::Veteran),
            tracks_open: false,
            open_list: String::new(),
            use_out_dir: s.use_out_dir,
            out_dir_seen: DirSeen::default(),
            out_dir: s.out_dir,
            encoders,
            search: Default::default(),
            soon: false,
            banding: None,
            measuring: None,
            changed: Instant::now(),
            running: None,
            message: String::new(),
            ask_experience: experience.is_none() && !autotest,
            autotest: None,
            saved: None,
        }
    }

    /// 一覧に足す。中身は裏で調べる（古い映像は少しデコードするので）
    fn add(&mut self, files: Vec<PathBuf>, ctx: &egui::Context) {
        let mut new = Vec::new();
        for f in files {
            if !self.items.iter().any(|i| i.path == f) {
                self.items.push(Item::new(f.clone()));
                new.push(f);
            }
        }
        if new.is_empty() {
            return;
        }
        self.message.clear();
        let (looked, ctx) = (self.looked.clone(), ctx.clone());
        std::thread::spawn(move || {
            for p in new {
                let l = look::look(&p);
                looked.lock().unwrap().push((p, l));
                ctx.request_repaint();
            }
        });
    }

    /// 保存先のフォルダ（None なら元のファイルと同じフォルダ）
    fn out_dir(&self) -> Option<&Path> {
        (self.use_out_dir && !self.out_dir.as_os_str().is_empty()).then_some(self.out_dir.as_path())
    }

    /// 今の設定のうち、次に開いたときに戻すもの
    fn remembered(&self) -> settings::Saved {
        settings::Saved {
            want: self.batch.want,
            letterbox: self.batch.letterbox,
            fix_auto: self.batch.fix_auto,
            aac: self.batch.aac,
            each: self.each,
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

    /// 使い方（初心者・一般・ベテラン）を選んだ: まだ変えていない項目を、それに合わせる
    fn choose_experience(&mut self, e: lemonteavideo_ui::experience::Experience) {
        self.ask_experience = false;
        self.command_open |= e == lemonteavideo_ui::experience::Experience::Veteran;
        self.batch.fix_auto = settings::Saved::defaults(&self.aac_choices, Some(e)).fix_auto;
        // 使い方だけを書く (はじめの値は、次に開いたときも使い方から決まる)
        if self.saved.is_some() {
            if let Some(p) = lemonteavideo_media::ffmpeg_exe::settings_file() {
                let _ = settings::save_experience(&p, e);
            }
            self.saved = Some(self.remembered());
        }
    }

    fn fdk_path(&self) -> Option<PathBuf> {
        self.fdk.lock().unwrap().clone().flatten()
    }

    /// そのファイルの設定
    fn setup(&self, it: &Item) -> Setup {
        it.own.filter(|_| self.each).unwrap_or(self.batch)
    }

    /// 画面で変えた設定（`before` から `now`）を、一括設定か、選んでいるファイルに入れる。変わったファイルは、もう一度変換できるようにする
    fn put(&mut self, before: Setup) {
        if self.now == before {
            return;
        }
        self.changed = Instant::now();
        self.message.clear();
        if self.each && !self.items.is_empty() {
            for it in self.items.iter_mut().filter(|i| i.picked) {
                let mut own = it.own.unwrap_or(self.batch);
                own.take(&before, &self.now);
                it.own = Some(own);
                it.status = Status::Waiting;
            }
        } else {
            self.batch = self.now;
            self.items.iter_mut().for_each(|i| i.status = Status::Waiting);
        }
    }

    /// 一括設定と個別設定を切り替える。設定の変わるファイルは、もう一度変換できるようにする
    fn set_each(&mut self, each: bool) {
        if self.each == each {
            return;
        }
        self.each = each;
        self.changed = Instant::now();
        self.message.clear();
        for it in self.items.iter_mut().filter(|i| i.own.is_some_and(|o| o != self.batch)) {
            it.status = Status::Waiting;
        }
    }

    /// ファイル `i` を選ぶ。個別設定では、Ctrl で足す・外す、Shift で前に選んだものからの範囲
    fn pick(&mut self, i: usize, ctrl: bool, shift: bool) {
        let n = self.items.len();
        if i >= n {
            return;
        }
        if self.each && ctrl {
            self.items[i].picked = !self.items[i].picked;
            // 1 つは選んでおく
            match self.items.iter().position(|x| x.picked) {
                Some(first) => self.selected = if self.items[i].picked { i } else { first },
                None => (self.items[i].picked, self.selected) = (true, i),
            }
        } else if self.each && shift {
            let (a, b) = (self.selected.min(i), self.selected.max(i));
            self.items.iter_mut().enumerate().for_each(|(k, x)| x.picked = (a..=b).contains(&k));
        } else {
            self.selected = i;
            self.items.iter_mut().enumerate().for_each(|(k, x)| x.picked = k == i);
        }
    }

    /// 足した・外したあとも、選んでいるものが 1 つはあるようにする
    fn keep_picked(&mut self) {
        self.selected = self.selected.min(self.items.len().saturating_sub(1));
        if !self.items.get(self.selected).is_none_or(|i| i.picked) {
            match self.items.iter().position(|x| x.picked) {
                Some(k) if self.each => self.selected = k,
                _ => self.pick(self.selected, false, false),
            }
        }
    }

    /// そのファイルの直し方
    fn fix(&self, it: &Item) -> Fix {
        let s = self.setup(it);
        let vr = it.found().and_then(|l| l.video.as_ref()).is_some_and(|v| s.want.vr_of(v).is_vr());
        let f = if s.fix_auto { Fix::AUTO } else { it.fix };
        // VR の動画では、`decide` と同じく、帯も比率も直さない
        Fix { letterbox: s.letterbox && it.fix.letterbox && !vr, aspect: f.aspect && !vr, ..f }
    }

    /// そのファイルですること（調べ終えていない・読めないファイルは None）
    fn decide(&self, it: &Item) -> Option<Decision> {
        let s = self.setup(it);
        let keep = if s.want.makes() { &it.keep_make } else { &it.keep_copy };
        // 一括設定では、設定に合わない素材を自動で調整する
        Some(make::decide(it.found()?, keep, self.fix(it), &Want { adjust: !self.each, ..s.want }, s.aac))
    }

    /// 見込み: None はまだ、Some(None) は測れなかった
    fn estimate(&self, it: &Item, m: &Make) -> Option<Option<Estimate>> {
        if let Some((_, e)) = it.measured.as_ref().filter(|x| x.0 == *m) {
            return Some(*e);
        }
        self.measuring.as_ref().filter(|x| x.path == it.path && x.make == *m)?.so_far().map(Some)
    }

    /// レターボックスを調べ終わるのを待っているか (削る設定で、映像を作り直すときだけ)
    fn banding(&self, it: &Item) -> bool {
        let s = self.setup(it);
        s.letterbox && s.want.makes() && !s.want.vr.is_some_and(Vr::is_vr) && self.bands_left(it)
    }

    /// レターボックスを、これから調べる映像か (音声だけを取り出すときと、コマンドを自分で書くときは要らない)
    fn bands_left(&self, it: &Item) -> bool {
        !self.custom && self.setup(it).want.purpose != Purpose::Audio && it.found().and_then(|l| l.video.as_ref()).is_some_and(|v| !v.bands_known)
    }

    /// レターボックスを、一覧の順に 1 つずつ裏で調べる (一覧にはすぐ出し、見つかったら印と大きさを変える)
    fn look_for_bands(&mut self, ctx: &egui::Context) {
        if let Some((path, found)) = self.banding.take() {
            let Some(b) = found.lock().unwrap().take() else {
                self.banding = Some((path, found.clone()));
                return;
            };
            if let Some(v) = self.items.iter_mut().filter(|i| i.path == path).find_map(|i| i.look.as_mut()?.as_mut().ok()?.video.as_mut()) {
                (v.letterbox, v.bands_known) = (b, true);
            }
        }
        if self.running.is_some() {
            return;
        }
        // 待たれているものを先に
        let left = |i: &&Item| self.bands_left(i);
        let Some(it) = self.items.iter().filter(left).find(|i| self.banding(i)).or_else(|| self.items.iter().find(left)) else { return };
        let Some((stream, seconds)) = it.found().and_then(|l| Some((l.video.as_ref()?.stream, l.seconds))) else { return };
        let (path, found) = (it.path.clone(), Arc::new(Mutex::new(None)));
        self.banding = Some((path.clone(), found.clone()));
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            // 調べている途中で落ちても、待たせ続けない
            let b = std::panic::catch_unwind(|| look::bands(&path, stream, seconds)).unwrap_or_default();
            *found.lock().unwrap() = Some(b);
            ctx.request_repaint();
        });
    }

    /// まだ調べている途中のファイルか (調べ終わらないと、することが決まらない)
    fn unknown(&self, it: &Item) -> bool {
        matches!(it.status, Status::Waiting | Status::Failed(_)) && (it.look.is_none() || self.banding(it))
    }

    /// 「変換する」: まだ調べている途中のファイルがあれば、調べ終わってから全部を始める
    fn go(&mut self) {
        self.soon = self.items.iter().any(|i| self.unknown(i));
        if !self.soon {
            self.start();
        }
    }

    /// 変換するファイルか
    fn waits(&self, it: &Item) -> bool {
        matches!(it.status, Status::Waiting | Status::Failed(_)) && !self.banding(it) && if self.custom { true } else { self.decide(it).is_some_and(|d| matches!(d.kind, Kind::Copy | Kind::Make(_) | Kind::Raw(..)) && !d.plan.outputs.is_empty()) }
    }

    /// 実行する内容
    fn jobs(&self) -> Vec<Job> {
        let mut taken: Vec<PathBuf> = Vec::new();
        let mut out = Vec::new();
        for (i, it) in self.items.iter().enumerate().filter(|i| self.waits(i.1)) {
            let seconds = it.found().map_or(0.0, |l| l.seconds);
            let mut path = |suffix: &str, ext: &str| {
                let p = plan::output_path(&it.path, self.out_dir(), suffix, ext, &taken);
                taken.push(p.clone());
                p
            };
            let mut vr = None;
            let work = if self.custom {
                let args = plan::split_args(&plan::normalize(&self.custom_text));
                let ext = plan::custom_ext(&args).unwrap_or_else(|| "mkv".into());
                let o = path("", &ext);
                // {出力}.拡張子 の拡張子は output_path が付けるので、{出力} だけを置き換える
                let args: Vec<String> = args.iter().map(|a| a.replace(&format!("{}.{ext}", plan::OUT), plan::OUT).replace(&format!("{}.{}", plan::OUT, ext.to_uppercase()), plan::OUT)).collect();
                Work::Args(vec![(o.clone(), plan::fill(&args, &it.path, &o))], None)
            } else {
                let Some(d) = self.decide(it) else { continue };
                vr = d.vr;
                let chosen = d.chosen();
                match d.kind {
                    Kind::Make(m) => Work::Make(m, path(&d.plan.outputs[0].suffix, &d.plan.outputs[0].ext)),
                    _ => Work::Args(d.plan.outputs.iter().map(|o| {
                        let p = path(&o.suffix, &o.ext);
                        (p.clone(), plan::fill(&o.args, &it.path, &p))
                    }).collect(), chosen),
                }
            };
            out.push(Job { item: i, work, seconds, vr });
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
        let progress = Arc::new(Mutex::new((jobs[0].item, 0.0)));
        let results = Arc::new(Mutex::new(Vec::new()));
        for j in &jobs {
            self.items[j.item].status = Status::Waiting;
        }
        let (c, p, r) = (cancel.clone(), progress.clone(), results.clone());
        let ffmpeg = self.ffmpeg.clone();
        let fdk = self.fdk_path();
        let inputs: Vec<PathBuf> = self.items.iter().map(|i| i.path.clone()).collect();
        let numbers: Vec<usize> = jobs.iter().map(|j| j.item).collect();
        let twice = jobs.iter().filter(|j| matches!(&j.work, Work::Make(m, _) if m.two_passes())).map(|j| j.item).collect();
        // 見込みを測るのはやめて、動いている 1 か所が終わってから始める (GPU のエンコードを重ねない。CPU だけで作る形式は、すぐ止まる)
        let measuring = self.measuring.take().inspect(Measuring::stop);
        let first = numbers[0];
        let handle = std::thread::spawn(move || {
            let _awake = lemonteavideo_media::awake::Awake::new();
            if let Some(m) = measuring {
                m.wait();
            }
            for j in jobs {
                if c.load(Ordering::Relaxed) {
                    break;
                }
                let (i, input) = (j.item, &inputs[j.item]);
                *p.lock().unwrap() = (i, 0.0);
                r.lock().unwrap().push((i, Status::Running));
                let mut done = Vec::new();
                let mut err = None;
                match j.work {
                    Work::Make(m, out) => { let out = claim(out, None); match exec::make(&ffmpeg, fdk.as_deref(), input, &out, &m, &c, &mut |v| *p.lock().unwrap() = (i, v)).and_then(|m| exec::finish_vr(&out, j.vr, &c).map(|_| m)) {
                        Ok(made) => {
                            println!("{} → {} ({}{})", input.display(), out.display(), made.encoder, if made.redone > 0 { format!("、上限を超えたので {} 回作り直し", made.redone) } else { String::new() });
                            done.push(out);
                        }
                        Err(e) => {
                            unclaim(&out);
                            err = Some(e);
                        }
                    } }
                    Work::Args(outs, chosen) => {
                        let n = outs.len() as f64;
                        let remade = chosen.is_some();
                        err = chosen.and_then(|(a, size)| exec::wrong_size(&ffmpeg, &a, size));
                        let outs = if err.is_some() { Vec::new() } else { outs };
                        for (k, (out, mut args)) in outs.into_iter().enumerate() {
                            let out = claim(out, Some(&mut args));
                            match exec::run_marked(&ffmpeg, fdk.as_deref(), input, &out, &args, j.seconds, j.vr, &c, &mut |v| *p.lock().unwrap() = (i, (k as f64 + v) / n)).and_then(|_| if remade { exec::has_picture(&out) } else { Ok(()) }).and_then(|_| exec::finish_vr(&out, j.vr, &c)) {
                                Ok(()) => done.push(out),
                                Err(e) => {
                                    unclaim(&out);
                                    err = Some(e);
                                    break;
                                }
                            }
                        }
                    }
                }
                r.lock().unwrap().push((i, match err {
                    Some(e) => Status::Failed(e),
                    None => Status::Done(done),
                }));
            }
        });
        self.running = Some(Running { cancel, progress, results, handle: Some(handle), jobs: numbers, twice, since: ((first, 0), Instant::now()), eta: Default::default(), left: None });
        self.message.clear();
    }

    fn poll(&mut self) {
        for (p, l) in self.looked.lock().unwrap().drain(..) {
            if let Some(it) = self.items.iter_mut().find(|i| i.path == p && i.look.is_none()) {
                it.set_look(l);
            }
        }
        let Some(r) = self.running.as_mut() else { return };
        let (i, p) = *r.progress.lock().unwrap();
        let now = (i, exec::round_of(p).0);
        if r.since.0 != now {
            r.since = (now, Instant::now());
        }
        let t = r.since.1.elapsed().as_secs_f64();
        let k = exec::round_of(p).1;
        // マルチパスの前半と後半は、速さが大きく違う
        let half = k >= 0.5 && r.twice.contains(&i);
        r.eta.update(&format!("{now:?} {half}"), t, k, 1.0);
        r.left = r.eta.left(t);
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

    /// できあがりの見込みを、裏で 1 つずつ測る
    fn measure(&mut self, ctx: &egui::Context) {
        if let Some(m) = self.measuring.take_if(|m| m.finished()) {
            let e = m.so_far();
            // 途中でやめて、まだ何も分かっていなければ、覚えない (同じ設定に戻したら、測り直す)
            if let Some(it) = self.items.iter_mut().find(|i| i.path == m.path).filter(|_| e.is_some() || !m.stopped()) {
                it.measured = Some((m.make.clone(), e));
            }
        }
        if self.running.is_some() || self.custom || self.ask_experience {
            return;
        }
        // 設定を変えたら、前の設定で測っているものはやめる
        if let Some(m) = &self.measuring {
            let wanted = self.items.iter().find(|i| i.path == m.path).and_then(|i| self.decide(i)).is_some_and(|d| matches!(&d.kind, Kind::Make(x) if **x == m.make));
            if !wanted {
                m.stop();
            }
            return;
        }
        let next: Vec<(PathBuf, Make)> = self
            .items
            .iter()
            .filter(|i| i.status == Status::Waiting && !self.banding(i))
            .filter_map(|i| match self.decide(i)?.kind {
                Kind::Make(m) if m.seconds > 0.5 && i.measured.as_ref().is_none_or(|x| x.0 != *m) => Some((i.path.clone(), *m)),
                _ => None,
            })
            .collect();
        // 続けて選び直している間は待つ
        let wait = Duration::from_millis(500).saturating_sub(self.changed.elapsed());
        if next.is_empty() || !wait.is_zero() {
            if !next.is_empty() {
                ctx.request_repaint_after(wait);
            }
            return;
        }
        let light = next.len() > 4;
        let (path, make) = next.into_iter().next().unwrap();
        self.measuring = Some(Measuring::start(self.ffmpeg.clone(), path, make, light, ctx.clone()));
    }

    /// AAC に変換する音声があるか（形式だけ変える・音声だけ取り出すとき）
    fn uses_aac(&self) -> bool {
        self.items.iter().filter(|i| !self.each || i.picked).any(|it| self.decide(it).is_some_and(|d| d.plan.outputs.iter().any(|o| o.args.windows(2).any(|w| w[0].starts_with("-c:a") && matches!(w[1].as_str(), "aac" | "aac_at" | "libfdk_aac")))))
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

    fn on_exit(&mut self) {
        if let Some(m) = self.measuring.take() {
            m.close();
        }
        if let Some(r) = self.running.as_ref().filter(|_| !self.close.closing()) {
            r.cancel.store(true, Ordering::Relaxed);
            lemonteavideo_ui::close_guard::settle(|| r.handle.as_ref().is_none_or(|h| h.is_finished()));
        }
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
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        // libfdk_aac を調べ終えたら、使えるときだけ選択肢に足す。使えないのに選ばれていたら (--aac fdk) 最初の選択肢に戻す
        let checked = self.fdk.lock().unwrap().clone();
        match checked {
            Some(Some(_)) if !self.aac_choices.contains(&AacEncoder::Fdk) => {
                let at = self.aac_choices.len().saturating_sub(1);
                self.aac_choices.insert(at, AacEncoder::Fdk);
            }
            Some(None) if self.batch.aac == AacEncoder::Fdk => {
                self.batch.aac = self.aac_choices[0];
                // 使えないので戻しただけ (選び直していない) なので、設定ファイルの libfdk_aac は残す
                if let Some(s) = &mut self.saved {
                    s.aac = self.batch.aac;
                }
            }
            _ => {}
        }
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).filter(|p| !p.as_os_str().is_empty()).collect());
        if !dropped.is_empty() && self.running.is_none() {
            self.add(dropped, ctx);
        }
        let before = self.custom;
        self.screen(root);
        if self.ask_experience {
            if let Some(e) = lemonteavideo_ui::experience::dialog(ctx) {
                lemonteavideo_ui::lang::follow_experience(ctx, e);
                self.choose_experience(e);
            }
        }
        if before != self.custom {
            // 変換し終えたものも、もう一度変換できるようにする
            self.changed = Instant::now();
            self.message.clear();
            self.items.iter_mut().for_each(|i| i.status = Status::Waiting);
        }
        self.look_for_bands(ctx);
        if self.soon {
            self.go();
        }
        self.measure(ctx);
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
        ctx.request_repaint_after(Duration::from_millis(100));
        let el = at.start.elapsed().as_secs_f64();
        match at.stage {
            0 if at.early => {
                self.go();
                at.stage = 1;
                println!("autotest: {} 個のうち {} 個を調べている途中で「変換する」", self.items.len(), self.items.iter().filter(|i| self.unknown(i)).count());
            }
            0 if el > 1.5 => {
                // 調べ終えるまで待つ（libfdk_aac は最大 10 秒）
                if self.items.iter().any(|i| i.look.is_none() || self.bands_left(i)) || self.fdk.lock().unwrap().is_none() && el < 10.0 {
                    return;
                }
                let decided: Vec<(String, Option<Decision>, Option<Option<Estimate>>)> = self
                    .items
                    .iter()
                    .map(|i| {
                        let d = self.decide(i);
                        let e = match d.as_ref().map(|d| &d.kind) {
                            Some(Kind::Make(m)) => i.measured.as_ref().filter(|x| x.0 == **m).map(|x| x.1),
                            _ => Some(None),
                        };
                        (i.name(), d, e)
                    })
                    .collect();
                if at.estimate && decided.iter().any(|d| d.2.is_none()) {
                    return;
                }
                at.stage = 1;
                for (name, d, e) in decided {
                    let Some(d) = d else { continue };
                    let what = match &d.kind {
                        Kind::Ready(_) => "何もしない",
                        Kind::Copy => "映像は写す",
                        Kind::Make(_) | Kind::Raw(..) => "映像を作り直す",
                        Kind::Refused => "できない",
                    };
                    println!("autotest: {name}: {what} {}", d.notes.iter().map(|n| n.text()).collect::<Vec<_>>().join(" / "));
                    for o in &d.plan.outputs {
                        println!("autotest: {name} → {}", plan::join_args(&o.args));
                    }
                    if let Some(r) = &d.plan.refused {
                        println!("autotest: {name} は変換できない: {r}");
                    }
                    if let Some(Some(e)) = e {
                        println!("autotest: {name} の見込み {:.1} MB・{:.1} 秒", e.bytes as f64 / 1e6, e.seconds);
                    }
                }
                if at.run {
                    at.start = Instant::now();
                    self.start();
                }
            }
            1 if self.running.is_none() && !self.soon => {
                at.stage = 2;
                for it in &self.items {
                    match &it.status {
                        Status::Done(o) => println!("autotest: 完了 {} → {o:?} ({:.1} MB。全部で {el:.1} 秒)", it.name(), screen::size_of(o) as f64 / 1e6),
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

#[cfg(test)]
mod tests {
    use super::*;

    /// 変えた項目だけを写す。どの項目も写せる (設定を足したときの書き忘れを見つける)
    #[test]
    fn takes_only_changes() {
        let of = |s: settings::Saved| Setup { want: s.want, letterbox: s.letterbox, fix_auto: s.fix_auto, aac: s.aac };
        let base = of(settings::Saved::defaults(&[AacEncoder::CoreAudio, AacEncoder::Ffmpeg], None));
        let all = of(settings::tests::sample());
        let mut x = base;
        x.take(&base, &all);
        assert_eq!(x, all);
        // 変えていない項目は、もとの値のまま
        let mut x = all;
        x.take(&base, &Setup { want: Want { purpose: Purpose::Remux, ..base.want }, ..base });
        assert_eq!(x, Setup { want: Want { purpose: Purpose::Remux, ..all.want }, ..all });
    }

    /// 一括設定と個別設定: 選んだファイルだけが変わり、切り替えて戻しても残る
    #[test]
    fn batch_and_each() {
        let mut app = App::new(true);
        app.batch = Setup { want: Want { purpose: Purpose::Any, ..Default::default() }, letterbox: true, fix_auto: true, aac: AacEncoder::Ffmpeg };
        app.each = false;
        for n in ["a", "b", "c", "d"] {
            app.items.push(Item::new(n.into()));
        }
        let picked = |a: &App| a.items.iter().map(|i| if i.picked { 'o' } else { '.' }).collect::<String>();
        let purposes = |a: &App| a.items.iter().map(|i| a.setup(i).want.purpose.id()).collect::<Vec<_>>().join(" ");
        // 画面で変えたときと同じ流れ
        fn edit(a: &mut App, f: impl Fn(&mut Setup)) {
            a.now = a.setup(&a.items[a.selected]);
            let before = a.now;
            f(&mut a.now);
            a.put(before);
        }
        app.keep_picked();
        assert_eq!(picked(&app), "o...");
        // 一括設定: 全部が変わる。Ctrl・Shift でも 1 つだけ選ぶ
        app.items[1].status = Status::Done(vec![]);
        edit(&mut app, |s| s.want.purpose = Purpose::Web);
        assert_eq!(purposes(&app), "web web web web");
        assert!(app.items[1].status == Status::Waiting, "設定を変えたら、もう一度変換できる");
        app.pick(2, true, false);
        assert_eq!((picked(&app).as_str(), app.selected), ("..o.", 2));
        // 個別設定: 選んだものだけ。はじめは一括設定と同じ
        app.set_each(true);
        assert_eq!(purposes(&app), "web web web web");
        edit(&mut app, |s| s.want.purpose = Purpose::Site);
        app.pick(0, true, false);
        assert_eq!((picked(&app).as_str(), app.selected), ("o.o.", 0));
        app.items[1].status = Status::Done(vec![]);
        // 用途の違う 2 つを選んで画質だけを変えても、用途はそれぞれのまま
        edit(&mut app, |s| s.want.quality = Quality::Fine);
        assert_eq!(purposes(&app), "web web site web");
        assert_eq!(app.items.iter().map(|i| app.setup(i).want.quality == Quality::Fine).collect::<Vec<_>>(), [true, false, true, false]);
        assert!(matches!(app.items[1].status, Status::Done(_)), "選んでいないものは、変換し終えたまま");
        // Ctrl で外す。最後の 1 つは外れない
        app.pick(0, true, false);
        app.pick(2, true, false);
        assert_eq!((picked(&app).as_str(), app.selected), ("..o.", 2));
        // Shift は、前に選んだものからの範囲
        app.pick(0, false, true);
        assert_eq!(picked(&app), "ooo.");
        // 一括設定に戻すと全部同じ。もう一度個別設定にすると、前に決めた設定に戻る
        app.set_each(false);
        assert_eq!(purposes(&app), "web web web web");
        app.set_each(true);
        assert_eq!(purposes(&app), "web web site web");
        // 外したあとも、1 つは選んでいる
        app.pick(3, false, false);
        app.items.remove(3);
        app.keep_picked();
        assert_eq!((picked(&app).as_str(), app.selected), ("..o", 2));
        app.items.clear();
        app.keep_picked();
        assert_eq!(app.selected, 0);
    }

    /// 書き始める直前に名前を取っておく: 埋まっていれば番号を付け直し、引数の中の名前も直す。書かれなかった名前は片付ける
    #[test]
    fn output_names_are_claimed_when_writing_starts() {
        let d = std::env::temp_dir().join(format!("ltv-claim-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let p = |n: &str| d.join(n);
        let args = |f: &PathBuf| vec!["-i".to_string(), "x".into(), f.to_string_lossy().into_owned()];
        let mut a = args(&p("a.mp4"));
        assert_eq!((claim(p("a.mp4"), Some(&mut a)), a.last().cloned()), (p("a.mp4"), Some(p("a.mp4").to_string_lossy().into_owned())));
        // もう 1 つの窓が、同じ名前で始めた
        let mut a = args(&p("a.mp4"));
        assert_eq!((claim(p("a.mp4"), Some(&mut a)), a.last().cloned()), (p("a (2).mp4"), Some(p("a (2).mp4").to_string_lossy().into_owned())));
        assert_eq!(claim(p("a (2).mp4"), None), p("a (3).mp4"));
        // 引数に名前がそのまま出てこないもの (連番の画像など) は、そのまま
        let mut odd = vec![format!("{}_%03d.png", p("b.mkv").display())];
        assert_eq!(claim(p("b.mkv"), Some(&mut odd)), p("b.mkv"));
        assert!(!p("b.mkv").exists());
        std::fs::write(p("a.mp4"), b"done").unwrap();
        for f in ["a.mp4", "a (2).mp4", "a (3).mp4"] {
            unclaim(&p(f));
        }
        assert!(p("a.mp4").is_file() && !p("a (2).mp4").exists() && !p("a (3).mp4").exists());
        let _ = std::fs::remove_dir_all(&d);
    }
}
