//! lemonteavideo-fast: 高速編集（無劣化切り出し）
//!
//! 使い方: lemonteavideo-fast <動画ファイル>...（またはウィンドウにドロップ）
//! - Space: 再生/停止   ←/→: 1 フレーム   Shift+←/→: 1 秒   [ / ]: 前/次のキーフレーム
//! - I: 開始点   O: 終了点（開始点とあわせて区間を追加）   Delete: 最後の区間を削除
//! - 「区間ごとに書き出し」「結合して書き出し」: -c copy で無劣化（開始はキーフレームに丸められる）
//! - 複数のファイル: 「前後に結合する」（つなげて 1 本の動画として扱う）、「トラックを増やす」（別録りの音声などを 0 秒から重ねる）
//! - 右の「ファイルとトラック」で、書き出しに残すトラック（ストリーム）を選ぶ
//! - 区間の開始・終了の時刻は、下の一覧で直接入力・ドラッグで変えられる

// コンソールの窓を出さない (起動画面から起動したときにコマンドプロンプトの画面が出ないように)。
// コマンドプロンプトから起動したときの出力は `attach_parent_console` で、その画面に出す
#![windows_subsystem = "windows"]

#[macro_use]
extern crate lemonteavideo_i18n;

use eframe::egui;
use lemonteavideo_core::SourceFx;
use lemonteavideo_core::vr::Vr;
use lemonteavideo_media::cut::{self, Segment, StreamKind};
use lemonteavideo_playback::{audio, video};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;

static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();

/// プロキシで表示するときの読み込みの大きさ（プロキシは 640x360 なのでこれで十分）
const PROXY_VIEW: (u32, u32) = (1280, 720);

/// ドットバイドットで表示するかの設定の名前
const DOTS: &str = "fast_dots";

/// 開く動画の拡張子
const VIDEO_EXT: &[&str] = &["mov", "mp4", "mkv", "webm", "avi", "mxf", "m4v", "ts", "m2ts", "flv", "wmv"];
/// トラックとして足せる音声の拡張子
const AUDIO_EXT: &[&str] = &["wav", "mp3", "m4a", "aac", "flac", "ogg", "opus", "aiff", "aif", "wv", "w64", "caf", "tta", "ape", "mka", "oga", "m4b", "wma"];

fn main() -> eframe::Result<()> {
    // 受け取ったプロジェクトのフォルダに仕込まれた DLL を読まない (どの DLL を読むよりも先に)
    lemonteavideo_media::dll_search::guard();
    lemonteavideo_ui::lang::load();
    lemonteavideo_ui::attach_parent_console();
    START.get_or_init(Instant::now);
    // 落ちたとき・パニックしたときにクラッシュレポートを書く (動画編集の次の起動で知らせる)
    lemonteavideo_media::crash::install(tr!("高速編集"));
    lemonteavideo_media::proxy::load_spare_dir();
    let args: Vec<String> = std::env::args().collect();
    let mut files = Vec::new();
    let mut autotest = None;
    let mut autotest_mode = None;
    let mut autotest_proxy = false;
    let mut look = lemonteavideo_ui::look::Look::default();
    let mut it = args.iter().skip(1);
    while let Some(a) = it.next() {
        match a.as_str() {
            "--autotest" => autotest = it.next().map(PathBuf::from),
            "--autotest-mode" => autotest_mode = it.next().cloned(),
            // 自己テストでプロキシ ON のままにする（既定は途中で OFF にする）
            "--autotest-proxy-on" => autotest_proxy = true,
            // 右,上,画角[,left|right|both]: 見回す表示で始める (VR のメタデータのある動画だけ。表示の確認用)
            "--look" => look = it.next().map(|l| lemonteavideo_ui::look::Look::from_arg(l)).unwrap_or_default(),
            s if s.starts_with("--") => {}
            s => files.push(PathBuf::from(s)),
        }
    }
    let mut options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_icon(std::sync::Arc::new(lemonteavideo_ui::app_icon())).with_inner_size([1360.0, 880.0]).with_title(tf!("{} - 高速編集", lemonteavideo_ui::APP_TITLE)).with_drag_and_drop(true),
        ..Default::default()
    };
    lemonteavideo_ui::remember_window(&mut options, "fast", autotest.is_some());
    lemonteavideo_ui::wgpu_backend(&mut options);
    lemonteavideo_ui::gpu_recover::enable(tr!("高速編集"), None);
    eframe::run_native(
        "lemonteavideo-fast",
        options,
        Box::new(move |cc| {
            lemonteavideo_ui::load_window(cc.storage);
            install_ui_font(&cc.egui_ctx);
            lemonteavideo_ui::theme::load(&cc.egui_ctx);
            lemonteavideo_ui::scroll::install(&cc.egui_ctx);
            // 受け取り先のない GPU のエラーで落とさない (記録して続ける)
            #[cfg(not(ltv_legacy))]
            if let Some(rs) = &cc.wgpu_render_state {
                lemonteavideo_ui::gpu_errors::watch(&rs.device, tr!("高速編集"));
                // 画面の描画の GPU が内蔵 GPU なら、デコードが自動のとき D3D12VA・Vulkan を使わず CPU で読む (動画編集と同じ。
                // UHD 630 では D3D12VA で 4K HEVC 10 ビットを開くと空のフレームが出た。どの GPU の経路も CPU より遅い)
                let info = rs.adapter.get_info();
                lemonteavideo_media::hw::set_render_gpu(&info.name, info.vendor, info.device, info.device_type == eframe::wgpu::DeviceType::IntegratedGpu);
                lemonteavideo_media::crash::set_context(tr!("画面の描画"), tf!("{} ({:?}、ドライバー {})", info.name, info.backend, info.driver_info));
            }
            lemonteavideo_media::hw::warm_up_cuda();
            let mut app = App { autotest: autotest.map(|out| AutoTest { out, start: None, stage: 0, done: Default::default(), keep_proxy: autotest_proxy, early_shot: false, wav: autotest_mode.as_deref() == Some("wav"), each: autotest_mode.as_deref() == Some("each"), reverse: autotest_mode.as_deref() == Some("reverse"), audio: autotest_mode.as_deref() == Some("audio"), play: autotest_mode.as_deref() == Some("play"), dots: autotest_mode.as_deref() == Some("dots"), frames: 0, rev_from: 0.0 }), look, dots_on: lemonteavideo_media::ffmpeg_exe::read_setting(DOTS).and_then(|v| v.as_bool()).unwrap_or(false), ..Default::default() };
            match (autotest_mode.as_deref(), files.len()) {
                (Some("concat"), _) => app.apply_open(files, OpenMode::Concat),
                (Some("track"), _) | (Some("audio"), 2..) => app.apply_open(files, OpenMode::Tracks),
                _ => app.request_open(files),
            }
            Ok(Box::new(app))
        }),
    )
}

mod sound;
mod still;

use lemonteavideo_ui::icons::{self, Icon};
use lemonteavideo_ui::{fmt_hms_ms as fmt_time, install_ui_font, theme::Pal};
use std::sync::atomic::{AtomicBool, Ordering};

struct AutoTest {
    out: PathBuf,
    start: Option<Instant>,
    stage: u32,
    done: Arc<std::sync::atomic::AtomicBool>,
    /// プロキシ ON のまま続ける
    keep_proxy: bool,
    /// 最初のファイルを表示しているところを撮った（<out>_early.png）
    early_shot: bool,
    /// 最初の音声だけを残して .wav で書き出す（`--autotest-mode wav`）
    wav: bool,
    /// 結合せずに、区間ごとに書き出す（`--autotest-mode each`）
    each: bool,
    /// 巻き戻し再生 (J) を確かめる（`--autotest-mode reverse`）
    reverse: bool,
    /// 音声が複数あるファイルで、音声ごとに鳴っているかを確かめる（`--autotest-mode audio`）
    audio: bool,
    /// 再生して、届いたフレームの数を数える（`--autotest-mode play`）
    play: bool,
    dots: bool,
    /// 表示したフレームの数（再生・巻き戻しの確認用）
    frames: u32,
    /// 巻き戻しを始めた位置・数え始めた時刻
    rev_from: f64,
}

/// 読み込んだファイル 1 つ
struct Source {
    path: PathBuf,
    duration: f64,
    fps: f64,
    /// キーフレーム（このファイルの中の時刻）
    keyframes: Vec<f64>,
    /// 切り出しの始まるキーフレームを、ファイルを読んで探す（`cut::unsure`）。見つかったものを覚える
    unsure: bool,
    starts: Arc<Starts>,
    /// プロキシのファイル（あれば）
    proxy: Option<PathBuf>,
    /// 元素材が見つからず、プロキシで代わりに読み込んだ（書き出しはできない）
    missing: bool,
    /// 元素材の解像度（元素材の表示はこれが上限）。映像がなければ None
    src_size: Option<(u32, u32)>,
    streams: Vec<cut::StreamInfo>,
    /// VR の動画のメタデータ
    vr: Vr,
    /// プロキシの中の音声ストリームの番号（並びは元素材と同じ。プロキシが無ければ空）
    proxy_audio: Vec<usize>,
    /// 書き出しに残すストリーム（streams と同じ並び）
    keep: Vec<bool>,
}

impl Source {
    fn load(path: &Path) -> anyhow::Result<Source> {
        let proxy = lemonteavideo_core::io::find_conventional_proxy(path);
        // 元素材が無くプロキシだけあるときは、プロキシで代わりに読み込む（プレビューだけ。書き出しはできない）
        let missing = !path.exists() && proxy.is_some();
        let read = if missing { proxy.as_deref().unwrap() } else { path };
        let info = lemonteavideo_media::probe::probe(read)?;
        lemonteavideo_media::large::check_media(read, &info).map_err(|e| anyhow::anyhow!("{e}"))?;
        let streams = cut::streams(read).unwrap_or_default();
        let vr = lemonteavideo_media::vr::of(read, &streams.iter().filter(|s| s.kind == StreamKind::Video).map(|s| s.index).collect::<Vec<_>>()).unwrap_or_default();
        let proxy_audio = match &proxy {
            Some(p) => cut::streams(p).unwrap_or_default().into_iter().filter(|s| s.kind == StreamKind::Audio).map(|s| s.index).collect(),
            None => Vec::new(),
        };
        let keyframes = if info.video.is_some() { cut::keyframes(read).unwrap_or_default() } else { vec![] };
        // スマートフォンの縦の動画など: ファイルに書かれた向きで見せる（切り出したファイルにも、同じメタデータが残る）
        let turn = info.video.as_ref().map(|v| v.turn).unwrap_or_default();
        lemonteavideo_media::source_fx::register(read, Some(SourceFx { turn, ..Default::default() }));
        let size = |v: &lemonteavideo_core::VideoInfo| (v.width, v.height);
        if let Some(p) = proxy.as_ref().filter(|_| !missing) {
            // プロキシも、そのファイルのメタデータのとおりに（回さずに作ったものには、元のメタデータが残っている）
            lemonteavideo_media::source_fx::register(p, Some(SourceFx { turn: lemonteavideo_media::turn::of_file(p), ..Default::default() }));
        }
        Ok(Source {
            path: path.to_path_buf(),
            unsure: !missing && cut::unsure(read, &keyframes),
            starts: Default::default(),
            duration: info.duration.as_f64(),
            // 音声だけのファイルは、サンプル単位で切れるように
            fps: info.video.as_ref().map(|v| v.frame_rate.as_f64()).unwrap_or_else(|| info.audio.first().map_or(1000.0, |a| a.sample_rate.max(1000) as f64)),
            keyframes,
            proxy,
            missing,
            src_size: info.video.as_ref().map(|v| turn.size(size(v))),
            proxy_audio,
            // カバー画像などと、どの入れ物にも書けないデータ (カメラの記録など。書き手が印を知らない) は、選ばれたときだけ
            keep: streams.iter().map(|s| s.kind != StreamKind::Other && (s.kind != StreamKind::Data || s.codec != "none")).collect(),
            vr,
            streams,
        })
    }

    /// プレビューで読み込むファイルと、それがプロキシかどうか
    fn preview_src(&self, use_proxy: bool) -> (PathBuf, bool) {
        match &self.proxy {
            Some(p) if use_proxy || self.missing => (p.clone(), true),
            _ => (self.path.clone(), false),
        }
    }

    /// プロキシ ON / OFF で表示を切り替えられるか（元素材とプロキシの両方がある）
    fn switchable(&self) -> bool {
        self.proxy.is_some() && !self.missing
    }

    fn name(&self) -> String {
        self.path.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
    }

    /// 前後に結合できるか比べるための、ストリームの並び（種類とコーデック）
    fn maps(&self) -> Vec<usize> {
        self.streams.iter().zip(&self.keep).filter(|(_, k)| **k).map(|(s, _)| s.index).collect()
    }

    /// 再生で鳴らす音声。音声ストリームごとに（読むファイル, その中のストリームの番号）。
    /// `use_proxy`（既定の設定ではプロキシ ON / OFF。`PreviewAudioSource::use_proxy`）か元素材が無ければプロキシ（`-map 0:a?` で
    /// 元素材と同じ並び）から読み、プロキシに無い番目（古いプロキシなど）は元素材から。そうでなければ元素材から（プロキシの音は圧縮で劣化している）
    fn audio_srcs(&self, use_proxy: bool) -> Vec<(PathBuf, usize)> {
        self.streams
            .iter()
            .filter(|s| s.kind == StreamKind::Audio)
            .enumerate()
            .map(|(k, s)| match (&self.proxy, self.proxy_audio.get(k)) {
                (Some(p), Some(&i)) if use_proxy || self.missing => (p.clone(), i),
                _ => (self.path.clone(), s.index),
            })
            .collect()
    }

    /// 音声ストリームごとの「残す」（音声ストリームの並び）
    fn audio_keep(&self) -> Vec<bool> {
        self.streams.iter().zip(&self.keep).filter(|(s, _)| s.kind == StreamKind::Audio).map(|(_, k)| *k).collect()
    }

    /// 開始点を、この位置で見えているフレーム以前のキーフレームに丸める（キーフレームが分からなければそのまま）。
    /// 位置はフレームの区切りに丸めてあり、キーフレームの時刻より少し手前のことがあるので、半フレーム後ろまで見る
    /// ファイルを読まないと分からないもの（TS など）は、裏で探す（見つかるまでは見込みの値）
    fn snap(&self, t: f64) -> f64 {
        let at = t + 0.5 / self.fps.max(1.0);
        let listed = if self.keyframes.is_empty() { t } else { cut::keyframe_at_or_before(&self.keyframes, at) };
        if self.unsure { self.starts.get(&self.path, &self.keyframes, at).unwrap_or(listed) } else { listed }
    }

    /// `snap` の、見つかるまで待つもの（書き出すとき）
    fn exact(&self, t: f64) -> f64 {
        if self.unsure { self.starts.wait(&self.path, &self.keyframes, t + 0.5 / self.fps.max(1.0)) } else { self.snap(t) }
    }
}

/// 切り出しの始まるキーフレームを、ファイルを読んで探した結果（`cut::real_start`）
#[derive(Default)]
struct Starts(Mutex<Searching>);

#[derive(Default)]
struct Searching {
    /// 位置（1/10000 秒）ごとの、見つかったキーフレーム
    found: HashMap<i64, f64>,
    /// 次に探す位置（あとから頼まれたものだけ）と、探しているか
    want: Option<f64>,
    busy: bool,
}

impl Starts {
    fn key(t: f64) -> i64 {
        (t * 1e4).round() as i64
    }

    /// 見つかっていれば、それを。なければ裏で探し始めて None
    fn get(self: &Arc<Self>, path: &Path, kfs: &[f64], t: f64) -> Option<f64> {
        let mut s = self.0.lock().unwrap();
        if let Some(k) = s.found.get(&Self::key(t)) {
            return Some(*k);
        }
        s.want = Some(t);
        if !std::mem::replace(&mut s.busy, true) {
            let (me, path, kfs) = (self.clone(), path.to_path_buf(), kfs.to_vec());
            std::thread::spawn(move || {
                loop {
                    let next = {
                        let mut s = me.0.lock().unwrap();
                        let next = s.want.take();
                        s.busy = next.is_some();
                        next
                    };
                    let Some(t) = next else { return };
                    let k = cut::real_start(&path, &kfs, t);
                    me.0.lock().unwrap().found.insert(Self::key(t), k);
                }
            });
        }
        None
    }

    fn wait(&self, path: &Path, kfs: &[f64], t: f64) -> f64 {
        if let Some(k) = self.0.lock().unwrap().found.get(&Self::key(t)) {
            return *k;
        }
        let k = cut::real_start(path, kfs, t);
        self.0.lock().unwrap().found.insert(Self::key(t), k);
        k
    }

    fn busy(&self) -> bool {
        self.0.lock().unwrap().busy
    }
}

/// 音声エンジンを作る。main / extras の順に、音声ストリームごとの音声エンジンのトラック番号も返す
fn build_audio(main: &[Source], offsets: &[f64], extras: &[Source], use_proxy: bool) -> (Option<audio::AudioEngine>, Vec<Vec<usize>>) {
    let mut srcs = Vec::new();
    let mut audio_tracks = Vec::new();
    for (s, off) in main.iter().zip(offsets.iter().copied()).chain(extras.iter().map(|s| (s, 0.0))) {
        // 音声が複数あるファイルは、ストリームごとに別のトラックにして混ぜる
        let mut ts = Vec::new();
        for (path, stream) in s.audio_srcs(use_proxy) {
            ts.push(srcs.len());
            srcs.push(audio::AngleAudioSrc { path, stream: Some(stream), offset: off });
        }
        audio_tracks.push(ts);
    }
    let audio = if srcs.is_empty() { None } else { audio::AudioEngine::new(srcs) };
    (audio, audio_tracks)
}

/// 開き直しても残す状態
#[derive(Default)]
struct Keep {
    segments: Vec<Segment>,
    pending_in: Option<f64>,
    pos: f64,
}

impl Keep {
    /// `at` 秒から `len` 秒の範囲をなくして、後ろを前に詰める
    fn cut_out(&mut self, at: f64, len: f64) {
        let map = |t: f64| if t <= at { t } else { (t - len).max(at) };
        for s in &mut self.segments {
            *s = Segment { start: map(s.start), end: map(s.end) };
        }
        self.segments.retain(|s| s.end - s.start > 1e-3);
        self.pending_in = self.pending_in.filter(|p| *p < at || *p >= at + len).map(map);
        self.pos = map(self.pos);
    }
}

struct Doc {
    /// 現在時刻の直接入力中の文字列
    tc_edit: Option<String>,
    /// 時刻の入力欄に次のフレームでフォーカスを移す
    tc_focus: bool,
    /// 前後に結合したファイル（1 つ目のストリームの選択を全部に使う）
    main: Vec<Source>,
    /// 各ファイルの開始時刻
    offsets: Vec<f64>,
    /// 0 秒から重ねるトラック（別録りの音声など）
    extras: Vec<Source>,
    duration: f64,
    fps: f64,
    /// 全体の時刻でのキーフレーム
    keyframes: Vec<f64>,
    /// 今表示している main の番号
    cur: usize,
    stream: Option<video::AngleStream>,
    /// 画面に出しているコマの時刻（全体の時刻）
    shown: Option<f64>,
    /// 映像を開けなかった理由
    video_error: Option<String>,
    /// 映像を読み込んでいる大きさ
    stream_size: (u32, u32),
    texture: Option<egui::TextureHandle>,
    /// 音声の機器を開き直した回数と、最後に開き直した時刻（`recover_audio`）
    audio_retry: (u32, Option<Instant>),
    audio: Option<audio::AudioEngine>,
    /// main / extras の順に、音声ストリームごとの音声エンジンのトラック番号（音声が無ければ空）
    audio_tracks: Vec<Vec<usize>>,
    playing: bool,
    /// 巻き戻し再生中 (J)
    reverse: bool,
    /// 巻き戻し中の映像: 最後にシークした時刻 (このファイルの中)、そのフレームが届いたか、シークした時刻
    rev_seek: Option<(f64, bool, Instant)>,
    paused_pos: f64,
    wall: Option<(Instant, f64)>,
    pending_in: Option<f64>,
    segments: Vec<Segment>,
    /// プレビューにプロキシを使う（オフで元素材の画質を確認。起動時はオフ、切り替えはソフトを閉じるまで保つ）
    use_proxy: bool,
    /// 音の読み先の設定（動画編集の環境設定。ファイルを開いたときに読む）
    audio_source: audio::PreviewAudioSource,
    /// 表示の大きさ（画素）。元素材はこの大きさで読み込む
    view_px: (f32, f32),
    /// 今表示している映像（テクスチャ）をプロキシで読んだか。プレビューの「プロキシ」の印に使う
    texture_proxy: bool,
    /// 音声だけのファイルの、波形の画面（`sound`）と、作ったか
    sound: Option<sound::SoundView>,
    sound_asked: bool,
}

impl Doc {
    fn new(main: Vec<Source>, extras: Vec<Source>, keep: Keep, use_proxy: bool) -> Doc {
        let mut offsets = Vec::new();
        let mut t = 0.0;
        let mut keyframes = Vec::new();
        for s in &main {
            offsets.push(t);
            keyframes.extend(s.keyframes.iter().map(|k| k + t));
            t += s.duration;
        }
        let audio_source = audio::PreviewAudioSource::load();
        let (audio, audio_tracks) = build_audio(&main, &offsets, &extras, audio_source.use_proxy(use_proxy));
        let mut d = Doc {
            fps: main.first().map(|s| s.fps).unwrap_or(30.0),
            main,
            offsets,
            extras,
            duration: t,
            keyframes,
            cur: usize::MAX,
            stream: None,
            video_error: None,
            stream_size: (0, 0),
            texture: None,
            audio_retry: (0, None),
            audio,
            audio_tracks,
            playing: false,
            reverse: false,
            rev_seek: None,
            paused_pos: 0.0,
            shown: None,
            wall: None,
            pending_in: keep.pending_in,
            segments: keep.segments,
            use_proxy,
            audio_source,
            view_px: (PROXY_VIEW.0 as f32, PROXY_VIEW.1 as f32),
            texture_proxy: false,
            sound: None,
            sound_asked: false,
            tc_edit: None,
            tc_focus: false,
        };
        d.segments.retain(|s| s.start < d.duration);
        d.segments.iter_mut().for_each(|s| s.end = s.end.min(d.duration));
        d.update_gains();
        d.seek(keep.pos);
        d
    }

    /// 開き直すときに残す状態を取り出し、読み込んだファイルを返す
    fn into_parts(self) -> (Vec<Source>, Vec<Source>, Keep) {
        let pos = self.position();
        (self.main, self.extras, Keep { segments: self.segments, pending_in: self.pending_in, pos })
    }

    /// 映像のない（音声だけの）ファイルか
    fn sound_only(&self) -> bool {
        self.main.iter().all(|s| s.src_size.is_none())
    }

    /// 矢印キーとボタンで動かす幅（秒）。音声だけなら 0.01 秒
    fn step(&self) -> f64 {
        if self.sound_only() { 0.01 } else { 1.0 / self.fps }
    }

    /// 時刻の欄の 1 目盛り（1 秒あたり）
    fn ticks(&self) -> f64 {
        if self.sound_only() { 100.0 } else { self.fps }
    }

    /// 可逆の音声を 1 つだけ残すなら、その深さ（ほかの可逆の形式でも書ける）
    fn lossless(&self) -> Option<lemonteavideo_media::pcm_reader::PcmSample> {
        let s = self.main.first().filter(|_| self.sound_only() && self.extras.iter().all(|e| e.maps().is_empty()))?;
        let [i] = s.maps()[..] else { return None };
        self.sound.as_ref().filter(|_| s.streams.iter().any(|st| st.index == i && st.kind == StreamKind::Audio))?.lossless()
    }

    fn clip_at(&self, t: f64) -> usize {
        self.offsets.partition_point(|&o| o <= t + 1e-9).saturating_sub(1).min(self.main.len().saturating_sub(1))
    }

    /// 今のファイルをプロキシで表示しているか（プロキシ ON のとき、元素材が無いとき）
    fn showing_proxy(&self) -> bool {
        self.main.get(self.cur).is_some_and(|s| s.preview_src(self.use_proxy).1)
    }

    /// プロキシ ON / OFF を切り替えられるファイルがあるか
    fn any_proxy(&self) -> bool {
        self.main.iter().any(|s| s.switchable())
    }

    /// 今のファイルの表示についての説明（プロキシで表示しているときだけ。元素材のときは何も出さない）
    fn source_label(&self) -> String {
        match self.main.get(self.cur) {
            Some(s) if s.missing => tr!("プロキシで表示 (元素材が見つかりません)").into(),
            Some(_) if self.showing_proxy() => tr!("プロキシで表示").into(),
            _ => String::new(),
        }
    }

    /// プレビューの「プロキシ」の印にかざしたときの説明
    fn proxy_tip(&self) -> &'static str {
        match self.main.get(self.cur) {
            Some(s) if s.missing => tr!("この画面はプロキシで表示しています (元素材が見つからないため、プロキシで代わりに表示しています。このままでは書き出せません)"),
            _ => tr!("この画面はプロキシで表示しています (書き出しは元素材で行います)"),
        }
    }

    /// 読み込む大きさ。プロキシは 1280x720 まで、元素材は表示の画素数そのまま（元素材の解像度まで、128 画素ごと）。
    /// 4K モニターなら 4K まで、8K モニターで大きく表示すれば 8K の元素材を 8K のまま見られる
    fn want_size(&self) -> (u32, u32) {
        if self.showing_proxy() {
            return PROXY_VIEW;
        }
        let src = self.main.get(self.cur).and_then(|s| s.src_size).unwrap_or((3840, 2160));
        let r = |v: f32, cap: u32| ((((v / 128.0).ceil() * 128.0) as u32).clamp(256.min(cap), cap)) & !1;
        (r(self.view_px.0, src.0.max(2)), r(self.view_px.1, src.1.max(2)))
    }

    /// 今のファイルの映像を開き直す（再生位置はそのまま）
    fn open_video(&mut self) {
        let Some(s) = self.main.get(self.cur) else { return };
        let size = self.want_size();
        let (src, is_proxy) = s.preview_src(self.use_proxy);
        let hw = !is_proxy;
        self.video_error = None;
        self.stream = if s.src_size.is_none() {
            None
        } else {
            match video::AngleStream::open_with(src.clone(), size.0, size.1, hw) {
                Ok(st) => Some(st),
                Err(e) => {
                    eprintln!("映像を開けません {} ({}x{}): {e:#}", src.display(), size.0, size.1);
                    self.video_error = Some(format!("{e:#}"));
                    self.texture = None; // 前の絵を残さない
                    None
                }
            }
        };
        self.stream_size = size;
        self.rev_seek = None;
        if std::env::var_os("LEMONTEAVIDEO_DEBUG_VIEW").is_some() {
            eprintln!("open_video #{} {:?} proxy={} ({})", self.cur, size, is_proxy, src.display());
        }
        let local = self.position() - self.offsets[self.cur];
        if let Some(st) = &self.stream {
            st.seek(local);
        }
    }

    /// 再生位置のファイルに映像を切り替える（境目をまたいだとき）
    fn follow_clip(&mut self, t: f64) {
        let k = self.clip_at(t);
        if k != self.cur {
            self.cur = k;
            self.open_video();
        }
    }

    fn position(&self) -> f64 {
        if !self.playing {
            return self.paused_pos;
        }
        match (&self.audio, &self.wall) {
            (Some(a), _) => a.position(),
            (None, Some((t0, p0))) if self.reverse => (p0 - t0.elapsed().as_secs_f64()).max(0.0),
            (None, Some((t0, p0))) => p0 + t0.elapsed().as_secs_f64(),
            _ => self.paused_pos,
        }
    }

    /// 前のキーフレーム
    fn prev_key(&self, pos: f64) -> f64 {
        cut::keyframe_at_or_before(&self.keyframes, pos - 1.0 / self.fps)
    }

    /// 次のキーフレーム (今見えているフレームは飛ばす)
    fn next_key(&self, pos: f64) -> Option<f64> {
        self.keyframes.iter().copied().find(|k| *k > pos + 0.5 / self.fps)
    }

    fn seek(&mut self, t: f64) {
        self.seek_exact((t.clamp(0.0, self.duration) * self.fps).round() / self.fps);
    }

    /// 時刻をフレームの区切りに丸めずに移る (キーフレームの時刻は区切りと合わないことがある)
    fn seek_exact(&mut self, t: f64) {
        let t = t.clamp(0.0, self.duration);
        self.paused_pos = t;
        // 巻き戻し再生が前の位置のフレームを待ち続けないように
        self.rev_seek = None;
        if let Some(a) = &self.audio {
            a.seek(t);
        }
        if self.playing {
            self.wall = Some((Instant::now(), t));
        }
        let k = self.clip_at(t);
        if k != self.cur {
            self.cur = k;
            self.open_video();
        } else if let Some(s) = &self.stream {
            s.seek(t - self.offsets[k]);
        }
    }

    /// 再生 / 停止（再生は前向き）
    fn set_playing(&mut self, p: bool) {
        self.play(p, false);
    }

    /// 再生 / 停止。`reverse` なら巻き戻し再生 (J)
    fn play(&mut self, p: bool, reverse: bool) {
        let reverse = p && reverse;
        if p == self.playing && reverse == self.reverse {
            return;
        }
        let pos = self.position();
        self.playing = p;
        self.reverse = reverse;
        self.rev_seek = None;
        self.paused_pos = pos;
        if let Some(a) = &self.audio {
            a.set_reverse(reverse);
            a.seek(pos);
            a.set_playing(p);
        }
        self.wall = p.then(|| (Instant::now(), pos));
        if !p {
            self.seek(pos);
        }
    }

    fn set_use_proxy(&mut self, on: bool) {
        if on != self.use_proxy {
            let before = self.audio_source.use_proxy(self.use_proxy);
            self.use_proxy = on;
            self.open_video();
            self.reopen_audio(before);
        }
    }

    /// 音の読み先（プロキシ / 元素材）が変わったら、音声エンジンを作り直す（位置・再生中・巻き戻し・鳴らす音声・全体の音量は引き継ぐ）。
    /// `before` は前に音をプロキシから読んでいたか
    fn reopen_audio(&mut self, before: bool) {
        let now = self.audio_source.use_proxy(self.use_proxy);
        let srcs = |d: &Doc, p: bool| -> Vec<Vec<(PathBuf, usize)>> { d.main.iter().chain(&d.extras).map(|s| s.audio_srcs(p)).collect() };
        if self.audio.is_none() || srcs(self, now) == srcs(self, before) {
            return;
        }
        self.rebuild_audio();
    }

    /// 音声の機器が使えなくなっていたら（外した・Windows の音の設定を変えた）開き直す。続けて使えなくなるときは 3 回まで。開き直したら true
    fn recover_audio(&mut self) -> bool {
        let since = self.audio_retry.1.map(|t| t.elapsed().as_secs_f64());
        if !self.audio.as_ref().is_some_and(|a| a.device_lost()) || since.is_some_and(|s| s < 2.0) {
            return false;
        }
        let n = if since.is_some_and(|s| s > 60.0) { 0 } else { self.audio_retry.0 };
        self.audio_retry = (n + 1, Some(Instant::now()));
        if n < 3 {
            self.rebuild_audio();
        } else {
            let pos = self.position();
            self.audio = None;
            self.wall = self.playing.then(|| (Instant::now(), pos));
        }
        true
    }

    /// 音声エンジンを作り直す（位置・再生中・巻き戻し・鳴らす音声・全体の音量は引き継ぐ）
    fn rebuild_audio(&mut self) {
        let now = self.audio_source.use_proxy(self.use_proxy);
        let pos = self.position();
        let master = self.audio.as_ref().map(|a| a.master()).unwrap_or(1.0);
        // 先に止めて出力の装置を離す
        self.audio = None;
        let (audio, tracks) = build_audio(&self.main, &self.offsets, &self.extras, now);
        self.audio = audio;
        self.audio_tracks = tracks;
        self.update_gains();
        if let Some(a) = &self.audio {
            a.set_master(master);
            a.set_reverse(self.reverse);
            a.seek(pos);
            a.set_playing(self.playing);
        }
        if self.playing {
            self.wall = Some((Instant::now(), pos));
        }
    }

    /// 表示する大きさ（画素）に合わせて読み込む大きさを変える
    fn fit_view(&mut self, w: f32, h: f32) {
        self.view_px = (w, h);
        if self.want_size() != self.stream_size {
            self.open_video();
        }
    }

    /// 書き出しに残す音声に合わせて、プレビューの音を鳴らす・消す（音声ストリームごと）。
    /// 前後に結合したファイルは、1 つ目のファイルの選択を同じ番目の音声に使う（書き出しと同じ）
    fn update_gains(&self) {
        let Some(a) = &self.audio else { return };
        for (t, on) in self.audio_gains() {
            a.set_gain(t, if on { 1.0 } else { 0.0 });
        }
    }

    /// 音声エンジンのトラックごとに、鳴らすかどうか
    fn audio_gains(&self) -> Vec<(usize, bool)> {
        audio_gains(&self.main, &self.extras, &self.audio_tracks)
    }

    fn mark_in(&mut self) {
        self.pending_in = Some(self.position());
    }

    /// 最後のフレームの頭
    fn last_frame(&self) -> f64 {
        last_frame(self.duration, self.fps)
    }

    /// 終了点: 今見えているフレームまで (そのフレームを含む) を区間にする
    fn mark_out(&mut self) -> Result<(), String> {
        // 画面に出しているコマの頭から 1 コマ分。コマの時刻が区切りに合っていない動画 (結合した 2 本目以降など) では、再生位置から数えると、
        // 次のコマまで入る
        let at = self.position();
        let shown = self.shown.filter(|s| (at - s).abs() < 1.5 / self.fps).unwrap_or(at);
        let end = if self.sound_only() { at } else { (shown + 1.0 / self.fps).min(self.duration) };
        let start = self.pending_in.ok_or(tr!("先に I で開始点を設定してください"))?;
        if end <= start {
            return Err(tr!("終了点は開始点より後にしてください").into());
        }
        self.pending_in = None;
        self.segments.push(Segment { start, end });
        self.segments.sort_by(|a, b| a.start.total_cmp(&b.start));
        Ok(())
    }

    /// 全体の時刻で、実際に切り出しが始まる位置（キーフレームに丸めた位置）
    fn snapped(&self, t: f64) -> f64 {
        let k = self.clip_at(t);
        self.offsets[k] + self.main[k].snap(t - self.offsets[k])
    }

    /// 書き出すストリームの種類とコーデック（結合したときは 1 つ目のファイルの選択がすべてに共通）
    fn kept(&self) -> Vec<(StreamKind, String)> {
        self.main.iter().take(1).chain(&self.extras).flat_map(|s| s.streams.iter().zip(&s.keep).filter(|(_, k)| **k).map(|(st, _)| (st.kind, st.codec.clone()))).collect()
    }

    /// 元のファイル（1 つ目）の拡張子（小文字）
    fn input_ext(&self) -> String {
        self.main.first().and_then(|s| s.path.extension()).map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_else(|| "mov".into())
    }

    /// 選べる形式: 一覧の形式（元のファイルの拡張子が一覧にないときは、それを先頭に）
    fn container_choices(&self) -> Vec<String> {
        let input = self.input_ext();
        if self.lossless().is_some() {
            let mut v: Vec<String> = lemonteavideo_media::sound_cut::LOSSLESS_EXT.map(String::from).to_vec();
            v.sort_by_key(|e| *e != input);
            return v;
        }
        let mut v: Vec<String> = cut::CONTAINERS.iter().map(|(e, _)| e.to_string()).collect();
        if !v.contains(&input) {
            v.insert(0, input);
        }
        v
    }

    /// 形式 `ext` に今のトラックを入れられるか
    fn container_check(&self, ext: &str) -> Result<(), String> {
        if let Some(s) = self.lossless() {
            return lemonteavideo_media::sound_cut::lossless_encoder(ext, s).map(|_| ()).ok_or_else(|| tf!(".{ext} には、このビット深度 ({}) の音声を入れられません", s.label()));
        }
        let kept = self.kept();
        let refs: Vec<(StreamKind, &str)> = kept.iter().map(|(k, c)| (*k, c.as_str())).collect();
        cut::container_check(ext, &refs)
    }

    /// 書き出す拡張子: 選んだ形式（入れられないとき・選んでいないときは元のファイルと同じ。それも無理なら入れられる最初の形式）
    fn export_ext(&self, chosen: Option<&str>) -> String {
        if let Some(c) = chosen.filter(|c| self.container_check(c).is_ok()) {
            return c.to_string();
        }
        let input = self.input_ext();
        if self.container_check(&input).is_ok() {
            return input;
        }
        self.container_choices().into_iter().find(|e| self.container_check(e).is_ok()).unwrap_or(input)
    }

    /// 書き出しの計画: 区間ごとに、ファイルの境目で分けた切り出し（それぞれ複数の入力）
    fn export_plan(&self) -> Result<Vec<Vec<Vec<cut::CutInput>>>, String> {
        export_plan(&self.main, &self.offsets, &self.extras, &self.segments)
    }
}

/// 長さ `duration` の最後のフレームの頭 (終わりの境目には映すフレームがない)
fn last_frame(duration: f64, fps: f64) -> f64 {
    ((duration * fps - 1e-3).ceil() - 1.0).max(0.0) / fps
}

/// `Doc::export_plan` の中身。
/// 途中で終わる追加トラックは、終わった後の切り出しには入らない。結合はトラックを番号で対応させるので、そのときは長いトラックから順に
/// 入れて、なくなるのがいつも後ろのトラックからになるようにする（前からなくなると、後ろのトラックの音が前のトラックに混ざる）
fn export_plan(main: &[Source], offsets: &[f64], extras: &[Source], segments: &[Segment]) -> Result<Vec<Vec<Vec<cut::CutInput>>>, String> {
    {
        let main_maps = main.first().map(|s| s.maps()).unwrap_or_default();
        // 残すトラックは、1 つ目のファイルの一覧の何番目か、で選ぶ（タイムコードなどの一覧に出さないトラックの位置が違うと、番号はずれる）
        let maps_of = |s: &Source| match main.first() {
            Some(m) if m.streams.len() == s.streams.len() => s.streams.iter().zip(&m.keep).filter(|(_, k)| **k).map(|(st, _)| st.index).collect(),
            _ => main_maps.clone(),
        };
        let mut extras: Vec<&Source> = extras.iter().filter(|e| !e.maps().is_empty()).collect();
        if main_maps.is_empty() && extras.is_empty() {
            return Err(tr!("書き出すトラックがありません (右の「ファイルとトラック」でチェックしてください)").into());
        }
        let last = segments.iter().map(|s| s.end).fold(0.0, f64::max);
        if extras.iter().any(|e| e.duration < last) {
            extras.sort_by(|a, b| b.duration.total_cmp(&a.duration));
        }
        let mut segs = segments.to_vec();
        segs.sort_by(|a, b| a.start.total_cmp(&b.start));
        // 開始点をファイルを読んで探す素材 (TS など) は、区間の分を何本か同時に探しておく
        let asked: Vec<(&Source, f64)> = segs.iter().flat_map(|seg| main.iter().zip(offsets).map(move |(s, o)| (s, seg.start.max(*o) - o))).filter(|(s, a)| s.unsure && *a > 0.0 && *a < s.duration).collect();
        for few in asked.chunks(8) {
            std::thread::scope(|sc| few.iter().for_each(|&(s, a)| drop(sc.spawn(move || s.exact(a)))));
        }
        let mut plan = Vec::new();
        for seg in segs {
            let mut pieces = Vec::new();
            for (k, s) in main.iter().enumerate() {
                let o = offsets[k];
                let (a, b) = (seg.start.max(o) - o, seg.end.min(o + s.duration) - o);
                if b - a < 1e-3 {
                    continue;
                }
                let a = s.exact(a);
                let mut inputs = Vec::new();
                if !main_maps.is_empty() {
                    inputs.push(cut::CutInput { path: s.path.clone(), start: a, end: b, maps: maps_of(s) });
                }
                for e in &extras {
                    let m = e.maps();
                    if o + a < e.duration {
                        inputs.push(cut::CutInput { path: e.path.clone(), start: o + a, end: o + b, maps: m });
                    }
                }
                // 追加のトラックだけを残していて、どれも終わった後
                if !inputs.is_empty() {
                    pieces.push(inputs);
                }
            }
            if !pieces.is_empty() {
                plan.push(pieces);
            }
        }
        if plan.is_empty() {
            return Err(tr!("区間の所に書き出すトラックがありません (残すトラックは、区間より前で終わっています)").into());
        }
        Ok(plan)
    }
}

/// 書き出しの進み具合（別スレッドから更新）
#[derive(Default, Clone)]
struct ExportProgress {
    /// 書き終えた秒数（全区間の合計に対して）
    done: f64,
    /// 区間ごとの、書き終えたときの秒数
    ends: Vec<f64>,
    /// 区間ごとのファイルを作ってからつなぐときの、結合中と、その進み具合 (0〜1)
    joining: bool,
    joined: f64,
    /// 終わったら結果
    result: Option<Result<String, String>>,
}

struct ExportJob {
    progress: Arc<Mutex<ExportProgress>>,
    cancel: Arc<AtomicBool>,
    started: Instant,
    eta: Mutex<lemonteavideo_media::eta::Eta>,
}

/// すでに開いているときに、別のファイルをどう読み込むか
#[derive(Clone, Copy, PartialEq, Debug)]
enum OpenMode {
    /// 今のファイルを閉じて新しく開く
    New,
    /// 0 秒から重ねるトラックとして足す
    Tracks,
    /// 後ろにつなげる
    Concat,
}

#[derive(Default)]
struct App {
    /// 書き出し中にファイルをドロップされた時刻（開けない理由を少しの間出す）
    drop_refused: Option<Instant>,
    /// 画面のサーフェスの設定に失敗したら、次のフレームで設定し直す (lemonteavideo_ui::gpu_errors)
    surface_retry: lemonteavideo_ui::gpu_errors::SurfaceRetry,
    /// GPU が止まっても、別の装置で描き続ける
    gpu_recover: lemonteavideo_ui::gpu_recover::GpuRecover,
    /// 書き出し中に閉じるときの確認
    close: lemonteavideo_ui::close_guard::CloseGuard,
    doc: Option<Doc>,
    message: String,
    export: Option<ExportJob>,
    first_frame_at: Option<f64>,
    autotest: Option<AutoTest>,
    show_credits: bool,
    /// 読み込み方を選んでもらう途中のファイル
    pending_open: Option<Vec<PathBuf>>,
    /// 開こうとしたファイルにプロキシのファイルらしいものがあり、開く前に確かめている途中のファイル
    proxy_confirm: Option<Vec<PathBuf>>,
    /// 形式が違うので前後に結合しなかったファイル（基準のファイル名, [(ファイル名, 違い)]）。知らせる画面に出す
    join_refused: Option<(String, Vec<(String, Vec<String>)>)>,
    /// 「区間ごとに書き出し」で上書きすることになる既存のファイルを確かめている途中 (保存先, 既存のファイル)
    overwrite_ask: Option<(PathBuf, Vec<PathBuf>)>,
    /// プレビューにプロキシを使うか（起動時はオフ。ファイルを開き直しても、ソフトを閉じるまで保つ）
    use_proxy: bool,
    /// 書き出す形式（拡張子）。None は元のファイルと同じ。入れられないトラックがあるときは使わない
    container: Option<String>,
    /// VR の動画のメタデータ (None は元のまま)。ファイルごとに違うので、開き直したら元に戻す
    vr: Option<Vr>,
    /// VR の動画を、プレビューで見回す表示 (表示だけ)
    look: lemonteavideo_ui::look::Look,
    /// 見回す表示とドットバイドットで、止めている間の細かい絵
    still: still::Still,
    /// ドットバイドットで表示するか (動画の 1 画素をモニターの 1 画素に) と、見ている位置
    dots_on: bool,
    dots: lemonteavideo_ui::dots::Dots,
    /// その間だけ、プロキシを OFF にする
    no_proxy: lemonteavideo_ui::dots::NoProxy,
    /// 環境設定で、解像度の制限をなくしてあるか (ファイルを開いたときに読む)
    dots_free: bool,
    /// 区間と開始点の取り消し・やり直し (Ctrl+Z / Ctrl+Y)
    hist: History,
}

/// 区間と開始点の取り消し・やり直し。毎フレーム今の状態と比べ、変わっていたら前の状態を積む
/// (ボタン・キー・入力欄のどこで変えても同じに扱える)。マウスのボタンを押している間は積まない
#[derive(Default)]
struct History {
    undo: Vec<(Vec<Segment>, Option<f64>)>,
    redo: Vec<(Vec<Segment>, Option<f64>)>,
    last: Option<(Vec<Segment>, Option<f64>)>,
}

impl History {
    const MAX: usize = 200;

    fn clear(&mut self) {
        *self = History::default();
    }

    /// 今の状態を見て、変わっていれば前の状態を積む
    fn observe(&mut self, segments: &[Segment], pending_in: Option<f64>, busy_pointer: bool) {
        let cur = (segments.to_vec(), pending_in);
        match &self.last {
            Some(last) if *last == cur => {}
            Some(_) if busy_pointer => {}
            Some(last) => {
                self.undo.push(last.clone());
                if self.undo.len() > Self::MAX {
                    self.undo.remove(0);
                }
                self.redo.clear();
                self.last = Some(cur);
            }
            None => self.last = Some(cur),
        }
    }

    /// 取り消す (やり直すなら `redo`)。変えたら true
    fn step(&mut self, d: &mut Doc, redo: bool) -> bool {
        self.step_state(&mut d.segments, &mut d.pending_in, redo)
    }

    fn step_state(&mut self, segments: &mut Vec<Segment>, pending_in: &mut Option<f64>, redo: bool) -> bool {
        let (from, to) = if redo { (&mut self.redo, &mut self.undo) } else { (&mut self.undo, &mut self.redo) };
        let Some(prev) = from.pop() else { return false };
        to.push((segments.clone(), *pending_in));
        *segments = prev.0.clone();
        *pending_in = prev.1;
        self.last = Some(prev);
        true
    }
}


fn pick_files() -> Option<Vec<PathBuf>> {
    let all: Vec<&str> = VIDEO_EXT.iter().chain(AUDIO_EXT).copied().collect();
    rfd::FileDialog::new().add_filter(tr!("動画・音声"), &all).add_filter(tr!("動画"), VIDEO_EXT).add_filter(tr!("音声"), AUDIO_EXT).pick_files()
}

impl App {
    /// ファイルを開く。プロキシのファイルらしいものがあれば、まず確かめる画面を出す（OK のときだけ開く。読み込み方を選ぶ画面より先）
    fn request_open(&mut self, files: Vec<PathBuf>) {
        if files.is_empty() {
            return;
        }
        if files.iter().any(|p| lemonteavideo_core::io::looks_like_proxy_file(p)) {
            self.proxy_confirm = Some(files);
        } else {
            self.request_open_confirmed(files);
        }
    }

    /// （確認の済んだ）ファイルを開く（すでに開いているとき・複数のときは読み込み方を選んでもらう）
    fn request_open_confirmed(&mut self, mut files: Vec<PathBuf>) {
        files.sort();
        if self.doc.is_none() && files.len() == 1 {
            self.apply_open(files, OpenMode::New);
        } else {
            self.pending_open = Some(files);
        }
    }

    fn load_sources(&mut self, files: &[PathBuf]) -> Vec<Source> {
        let mut out = Vec::new();
        let mut errs = Vec::new();
        for f in files {
            match Source::load(f) {
                Ok(s) => out.push(s),
                Err(e) => errs.push(format!("{} ({e:#})", f.display())),
            }
        }
        if !errs.is_empty() {
            self.message = tf!("開けません: {}", errs.join(", "));
        }
        out
    }

    fn apply_open(&mut self, files: Vec<PathBuf>, mode: OpenMode) {
        if mode == OpenMode::New && files.len() > 1 && self.doc.is_some() {
            // 新しく開く複数のファイルは、どう並べるか改めて選んでもらう
            self.doc = None;
            self.pending_open = Some(files);
            return;
        }
        self.message.clear();
        let new = self.load_sources(&files);
        if new.is_empty() {
            return;
        }
        let fresh = self.doc.is_none() || mode == OpenMode::New;
        let (mut main, mut extras, keep) = match self.doc.take() {
            Some(d) if mode != OpenMode::New => d.into_parts(),
            _ => {
                self.hist.clear();
                (vec![], vec![], Keep::default())
            }
        };
        let mut warn = String::new();
        // 前後に結合できないファイル（形式が違う。結合すると再生できない動画になるので、加えない）
        let mut refused: Vec<(String, Vec<String>)> = Vec::new();
        let mut new = new;
        if main.is_empty() {
            // 最初のファイルが基準。トラックを重ねるときは、映像のある最初のもの（別録りの音声の名前が先に並んでも、映像が出るように）
            let i = new.iter().position(|s| s.src_size.is_some()).filter(|_| mode == OpenMode::Tracks).unwrap_or(0);
            main.push(new.remove(i));
        }
        for s in new {
            match mode {
                OpenMode::Tracks => extras.push(s),
                OpenMode::Concat | OpenMode::New => {
                    // 元素材が無くプロキシで読んだファイルは、元素材の形式が分からないので比べない（書き出しもできない）
                    if !s.missing && !main[0].missing {
                        let c = cut::join_check(&main[0].streams, &s.streams);
                        if !c.errors.is_empty() {
                            refused.push((s.name(), c.errors));
                            continue;
                        }
                        if !c.warnings.is_empty() {
                            warn = tf!("結合しましたが、「{}」は{}。つなぎ目の後で再生の速さや音とのずれがおかしくなることがあります", s.name(), c.warnings.join(tr!("、")));
                        }
                    }
                    main.push(s);
                }
            }
        }
        let main_name = main[0].name();
        if !refused.is_empty() {
            self.join_refused = Some((main_name.clone(), refused.clone()));
        }
        let n = main.len() + extras.len();
        let d = Doc::new(main, extras, keep, self.use_proxy);
        self.dots_free = lemonteavideo_ui::dots::unlimited();
        if fresh {
            // 前のファイルのために選んだメタデータを、違うファイルに付けない
            self.vr = None;
            self.look.front();
        }
        let what = match mode {
            OpenMode::New if n == 1 => tr!("開きました").to_string(),
            OpenMode::Tracks => tf!("トラックを増やしました ({} ファイル)", n),
            _ => tf!("前後に結合しました ({} ファイル、合計 {})", d.main.len(), fmt_time(d.duration)),
        };
        let kf = d.keyframes.len();
        let label = d.source_label();
        if self.message.is_empty() {
            let label = if label.is_empty() { String::new() } else { tf!("{label}、") };
            self.message = if !refused.is_empty() {
                let names: Vec<String> = refused.iter().map(|(n, _)| tf!("「{n}」")).collect();
                tf!("形式が「{main_name}」と違うため、前後に結合しませんでした: {}", names.join(tr!("、")))
            } else if warn.is_empty() {
                tf!("{what}: {label}キーフレーム {kf} 個")
            } else {
                warn
            };
        }
        self.doc = Some(d);
    }

    /// 結合・トラックのファイルを外す
    fn remove_source(&mut self, main_idx: Option<usize>, extra_idx: Option<usize>) {
        let Some(d) = self.doc.take() else { return };
        let (mut main, mut extras, mut keep) = d.into_parts();
        if let Some(k) = main_idx {
            if main.len() > 1 {
                let at: f64 = main[..k].iter().map(|s| s.duration).sum();
                let gone = main.remove(k);
                // 後ろのファイルが前に詰まるので、区間・開始点・位置もずらす（外したファイルの中のものは消える）
                keep.cut_out(at, gone.duration);
                // 残すトラックの選択は 1 つ目のファイルが持つので、1 つ目を外すときは次に引き継ぐ
                if k == 0 && main[0].keep.len() == gone.keep.len() {
                    main[0].keep = gone.keep;
                }
                // 取り消しの記録は前の並びの時刻なので使えない
                self.hist.clear();
            }
        }
        if let Some(j) = extra_idx {
            extras.remove(j);
        }
        self.doc = Some(Doc::new(main, extras, keep, self.use_proxy));
        self.dots_free = lemonteavideo_ui::dots::unlimited();
    }

    fn start_export(&mut self, merge: bool, to: Option<PathBuf>) {
        let Some(d) = &self.doc else { return };
        if d.segments.is_empty() {
            self.message = tr!("区間がありません (開始点 I と終了点 O で区間を作ってください)").into();
            return;
        }
        if self.export.is_some() {
            return;
        }
        // 元素材が無いファイルは切り出せない（プロキシから書き出すと画質が変わるため、書き出さない）
        let missing: Vec<String> = d.main.iter().chain(&d.extras).filter(|s| s.missing).map(|s| s.name()).collect();
        if !missing.is_empty() {
            self.message = tf!("元素材が見つからないため書き出せません (プロキシで表示中): {}", missing.join(", "));
            return;
        }
        let plan = match d.export_plan() {
            Ok(p) => p,
            Err(e) => {
                self.message = e;
                return;
            }
        };
        let input = d.main[0].path.clone();
        let stem = input.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let ext = d.export_ext(self.container.as_deref());
        if let Err(e) = d.container_check(&ext) {
            self.message = e;
            return;
        }
        // 保存先を選ぶ（同じ名前のファイルがあれば、ダイアログで上書きの確認が出る）
        let chosen = to.is_some();
        let output = match to {
            Some(o) => o,
            None => {
                let mut dlg = rfd::FileDialog::new().set_file_name(format!("{stem}_cut.{ext}")).add_filter(ext.as_str(), &[ext.as_str()]);
                if let Some(dir) = input.parent() {
                    dlg = dlg.set_directory(dir);
                }
                let Some(o) = dlg.save_file() else { return };
                o
            }
        };
        let outputs: Vec<PathBuf> = if merge || plan.len() == 1 { vec![output.clone()] } else { (0..plan.len()).map(|i| cut::part_path(&output, i)).collect() };
        // 元の動画は、上書きを選んでも守る
        if let Some(p) = outputs.iter().find(|o| d.main.iter().chain(&d.extras).any(|s| cut::same_file(&s.path, o))) {
            self.message = tf!("元のファイルには書き出せません。別の名前にしてください: {}", p.display());
            return;
        }
        // 区間ごとのファイル名は保存のダイアログでは確かめられないので、既にあるものがあればここで聞く
        if !chosen && outputs.len() > 1 {
            let exists: Vec<PathBuf> = outputs.iter().filter(|p| p.exists()).cloned().collect();
            if !exists.is_empty() {
                self.overwrite_ask = Some((output, exists));
                return;
            }
        }
        // 上書きする先をほかのソフトが開いていると、書き終えてから置き換えられずに失敗するので、始める前に確かめる
        if let Some((p, e)) = outputs.iter().find_map(|p| Some((p, lemonteavideo_core::io::replaceable(p).err()?))) {
            self.message = tf!("{} を置き換えられません。ほかのソフトで開いていれば閉じるか、別の名前にしてください ({e})", p.display());
            return;
        }
        let len_of = |inputs: &Vec<cut::CutInput>| inputs.first().map(|i| i.end - i.start).unwrap_or(0.0);
        let mut total = 0.0;
        let ends: Vec<f64> = plan.iter().map(|p| {
            total += p.iter().map(len_of).sum::<f64>();
            total
        }).collect();
        let joined = merge && plan.len() > 1;
        let sound_only = d.sound_only();
        // 書き出すファイルごとの、つなぐ切り出し（ファイルの境目をまたぐ区間は、ファイルごとに分かれている）
        let jobs: Vec<(PathBuf, Vec<Vec<cut::CutInput>>)> = outputs.into_iter().zip(if joined { vec![plan.into_iter().flatten().collect()] } else { plan }).collect();
        let progress = Arc::new(Mutex::new(ExportProgress { ends, ..Default::default() }));
        let cancel = Arc::new(AtomicBool::new(false));
        let (pr, can) = (progress.clone(), cancel.clone());
        // メタデータを書けない入れ物では、何もしない
        // (映像を残さないときも)
        let vr = self.vr.or(Some(d.main[0].vr).filter(|v| v.is_vr())).filter(|_| d.kept().iter().any(|k| k.0 == StreamKind::Video)).filter(|_| lemonteavideo_media::vr::can_hold(&output.extension().unwrap_or_default().to_string_lossy()));
        std::thread::spawn(move || {
            let _awake = lemonteavideo_media::awake::Awake::new();
            let ff = lemonteavideo_media::builder::find_ffmpeg();
            // 進み具合を標準出力に出す。中止・失敗したら、途中まで書いたファイルを消す (完成品と同じ名前で残さない)
            // 別の名前に書いて、できてから置き換える（上書きを選んだファイルを、中止・失敗で壊さない）
            let stuck = AtomicBool::new(false);
            let replace = |out: &Path, write: &mut dyn FnMut(&Path) -> Result<(), String>| -> Result<(), String> {
                if can.load(Ordering::Relaxed) {
                    return Err(tr!("中止しました").into());
                }
                let tmp = out.with_file_name(format!("~{}-{}", std::process::id(), out.file_name().unwrap_or_default().to_string_lossy()));
                let r = write(&tmp).and_then(|_| {
                    std::fs::rename(&tmp, out).map_err(|e| {
                        // 写し方を変えてやり直しても同じ
                        stuck.store(true, Ordering::Relaxed);
                        tf!("{}: 置き換えられません: {e}", out.display())
                    })
                });
                if r.is_err() {
                    let _ = std::fs::remove_file(&tmp);
                }
                r
            };
            // このアプリの中で写した結果。`only`: ffmpeg.exe でやり直しても同じ (ffmpeg.exe では扱えない・ディスクに書けない)
            let why = |e: lemonteavideo_media::MediaError, only: &mut bool| {
                *only |= matches!(e, lemonteavideo_media::MediaError::Io(_));
                e.to_string()
            };
            // できたか。思わぬ形式でつまずいたら false (ffmpeg.exe でやり直す)
            let app_done = |r: Option<Result<(), String>>, only: bool| match r {
                Some(Err(e)) if only || stuck.load(Ordering::Relaxed) || can.load(Ordering::Relaxed) => Err(e),
                Some(Err(e)) => {
                    eprintln!("アプリの中で写せないので、ffmpeg.exe で写します: {e}");
                    Ok(false)
                }
                Some(Ok(())) => Ok(true),
                None => Ok(false),
            };
            let run = |mut a: Vec<String>, out: &Path, len: f64, on: &mut dyn FnMut(f64)| -> Result<(), String> {
                a.splice(0..0, ["-nostats".to_string(), "-progress".to_string(), "pipe:1".to_string()]);
                replace(out, &mut |tmp| {
                    match a.last_mut() {
                        Some(last) => *last = tmp.to_string_lossy().into_owned(),
                        None => return Err(tr!("書き出す引数の並びが想定と違います").into()),
                    }
                    lemonteavideo_media::proxy::run(&ff, &a, len, &can, on)
                })
            };
            // できたファイルに、VR のメタデータを (アプリの中で写すときは写しながら付くので、ffmpeg.exe で写したときだけ効く)
            let mark = |out: &Path| match vr {
                Some(v) => lemonteavideo_media::vr::set(out, v, &can).map_err(|e| tf!("VR のメタデータを付けられませんでした: {e}")),
                None => Ok(()),
            };
            let result = (|| -> Result<String, String> {
                let ext = output.extension().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "mov".into());
                let mut done = 0.0;
                for (out, pieces) in &jobs {
                    let whole: f64 = pieces.iter().map(len_of).sum();
                    // 音声だけのファイル: サンプル単位で
                    if let Some(list) = sound_only.then(|| sound::pieces(pieces, out)).flatten() {
                        let on = &mut |f: f64| pr.lock().unwrap().done = done + f * whole;
                        replace(out, &mut |tmp| lemonteavideo_media::sound_cut::write(&ff, &list, tmp, &can, on))?;
                        done += whole;
                        continue;
                    }
                    // 元から 1 回で書く。できない形式なら、下で、区間ごとに切り出す (いくつかあれば、それをつなぐ)
                    let list: Vec<&[cut::CutInput]> = pieces.iter().map(Vec::as_slice).collect();
                    let mut only = false;
                    let on = &mut |f: f64| pr.lock().unwrap().done = done + f * whole;
                    let app = cut::joins_at_once(&list, out).then(|| replace(out, &mut |tmp| cut::join_at_once(&list, tmp, vr, &can, on).map_err(|e| why(e, &mut only))));
                    if app_done(app, only)? {
                        done += whole;
                        continue;
                    }
                    // 途中のファイルは専用のフォルダに置く (前に書き出した _part001 などと同じ名前にしない。終わったら・失敗したら消す)
                    let work = (pieces.len() > 1).then(|| cut::WorkDir::beside(out)).transpose().map_err(|e| tf!("途中のファイルを置けません: {e}"))?;
                    let mut files = Vec::new();
                    for (j, inputs) in pieces.iter().enumerate() {
                        let o = work.as_ref().map_or(out.clone(), |w| w.file(&format!("piece{:03}.{ext}", j + 1)));
                        let len = len_of(inputs);
                        let on = &mut |f: f64| pr.lock().unwrap().done = done + f * len;
                        let mut only = cut::needs_in_app(inputs);
                        let app = cut::in_app(inputs, &o).then(|| replace(&o, &mut |tmp| cut::copy_segment(inputs, tmp, vr, &can, on).map_err(|e| why(e, &mut only))));
                        if !app_done(app, only)? {
                            if let Some(why) = cut::refuse(inputs) {
                                return Err(why);
                            }
                            run(cut::multi_segment_args(inputs, &o), &o, len, on)?;
                        }
                        done += len;
                        pr.lock().unwrap().done = done;
                        files.push(o);
                    }
                    if let Some(work) = &work {
                        let on = &mut |f: f64| {
                            let mut p = pr.lock().unwrap();
                            (p.joining, p.joined) = (f < 1.0 || joined, f);
                        };
                        on(0.0);
                        let mut only = cut::needs_join_in_app(&files);
                        let app = cut::join_in_app(&files, out).then(|| replace(out, &mut |tmp| cut::join_files(&files, tmp, vr, &can, on).map_err(|e| why(e, &mut only))));
                        if !app_done(app, only)? {
                            let list = work.file("concat.txt");
                            std::fs::write(&list, cut::concat_list(&files)).map_err(|e| e.to_string())?;
                            run(cut::concat_args(&list, out), out, whole, on)?;
                        }
                        on(1.0);
                    }
                    mark(out)?;
                }
                if joined {
                    let done = tf!("結合して書き出しました: {}", output.display());
                    // AVI の音声には時刻がないので、区間ごとの映像との長さの差が、つなぎ目のたびに積み重なる
                    let drifts = jobs.iter().any(|(o, p)| p.len() > 1 && p.iter().any(|i| cut::join_drifts(i, o)));
                    return Ok(if drifts { format!("{done}\n{}", tr!("AVI では、つなぎ目のたびに音が少しずつずれることがあります。MKV か MOV で書き出すと、ずれません")) } else { done });
                }
                Ok(tf!("{} ファイルを書き出しました: {}", jobs.len(), jobs[0].0.display()))
            })();
            pr.lock().unwrap().result = Some(result);
        });
        self.export = Some(ExportJob { progress, cancel, started: Instant::now(), eta: Mutex::default() });
    }

    /// 書き出しが終わっていれば結果を知らせる
    fn poll_export(&mut self) {
        let Some(job) = &self.export else { return };
        let r = job.progress.lock().unwrap().result.clone();
        if let Some(r) = r {
            let el = job.started.elapsed().as_secs_f64();
            self.message = match r {
                Ok(m) => tf!("{m} ({el:.1} 秒)"),
                Err(_) if job.cancel.load(Ordering::Relaxed) => tr!("書き出しを中止しました").into(),
                Err(e) => tf!("書き出せませんでした: {e}"),
            };
            self.export = None;
        }
    }

    fn run_autotest(&mut self, ctx: &egui::Context) {
        let Some(at) = self.autotest.as_mut() else { return };
        let Some(d) = self.doc.as_mut() else {
            // 開く前の確認の画面（プロキシのファイル・読み込み方）が出ているときは、それを撮って終わる
            if self.proxy_confirm.is_some() || self.pending_open.is_some() {
                let el = at.start.get_or_insert_with(Instant::now).elapsed().as_secs_f64();
                if at.stage == 0 && el > 0.8 {
                    at.stage = 1;
                    println!("autotest: 確認の画面 プロキシのファイル {} / 読み込み方 {}", self.proxy_confirm.is_some(), self.pending_open.is_some());
                    let (out, done) = (at.out.clone(), at.done.clone());
                    ctx.request_screenshot(move |img| {
                        let _ = save_png(&out, &img);
                        done.store(true, std::sync::atomic::Ordering::Release);
                    });
                }
                if at.done.load(std::sync::atomic::Ordering::Acquire) {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                ctx.request_repaint();
                return;
            }
            eprintln!("autotest: 開けません: {}", self.message);
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        };
        let start = *at.start.get_or_insert_with(|| {
            if let Some(a) = &d.audio {
                a.set_master(0.0); // 無音でテスト（トラックごとの鳴り方は levels で確かめる）
            }
            // 結合したときは、境目をまたぐ位置から
            let t = if d.main.len() > 1 { d.offsets[1] - 1.5 } else { d.duration * 0.3 };
            d.seek(t);
            d.set_playing(true);
            Instant::now()
        });
        let el = start.elapsed().as_secs_f64();
        if at.audio {
            // 音声が複数あるファイル: 全部残す → 2 本目を外す → 戻してプロキシを切り替える → 巻き戻し (J) の順に、
            // 音声エンジンのトラックごとの音の大きさを出す（出力は無音）
            let show = |d: &Doc, what: &str| {
                let lv = d.audio.as_ref().map(|a| a.levels()).unwrap_or_default();
                let out = d.audio.as_ref().map(|a| a.output_peak()).unwrap_or_default();
                let on: Vec<bool> = d.audio_gains().into_iter().map(|(_, on)| on).collect();
                let lv: Vec<String> = lv.iter().map(|v| format!("{v:.3}")).collect();
                println!("autotest: [音声] {what}: トラック {:?} / 鳴らす {:?} / 大きさ {:?} / リミッター後 {:.3} / 位置 {:.3} / 再生中 {}", d.audio_tracks, on, lv, out, d.position(), d.playing);
            };
            // 2 本目の音声（音声が 2 本以上ある最初のファイルの 2 本目）の「残す」を切り替える
            let toggle_second = |d: &mut Doc, keep: bool| {
                let s = d.main.iter_mut().take(1).chain(d.extras.iter_mut()).find(|s| s.audio_srcs(false).len() >= 2);
                if let Some(s) = s {
                    let i = s.streams.iter().enumerate().filter(|(_, st)| st.kind == StreamKind::Audio).nth(1).map(|(i, _)| i).unwrap();
                    s.keep[i] = keep;
                }
                d.update_gains();
            };
            let steps = [1.2, 2.4, 3.6, 5.0];
            if (at.stage as usize) < steps.len() && el > steps[at.stage as usize] {
                match at.stage {
                    0 => {
                        show(d, "全部残す");
                        toggle_second(d, false);
                    }
                    1 => {
                        show(d, "2 本目を外す");
                        toggle_second(d, true);
                        d.set_use_proxy(!d.use_proxy);
                        let _ = d.audio.as_ref().map(|a| (a.levels(), a.output_peak()));
                    }
                    2 => {
                        show(d, &format!("戻してプロキシ {}", if d.use_proxy { "ON" } else { "OFF" }));
                        d.play(true, true);
                        let _ = d.audio.as_ref().map(|a| (a.levels(), a.output_peak()));
                    }
                    _ => {
                        show(d, "巻き戻し");
                        let (out, done) = (at.out.clone(), at.done.clone());
                        ctx.request_screenshot(move |img| {
                            let _ = save_png(&out, &img);
                            done.store(true, std::sync::atomic::Ordering::Release);
                        });
                    }
                }
                at.stage += 1;
            }
            if at.done.load(std::sync::atomic::Ordering::Acquire) {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            ctx.request_repaint();
            return;
        }
        // ドットバイドットの間だけプロキシが OFF になるか (開き直すのが 1 回ずつかは、`LEMONTEAVIDEO_DEBUG_VIEW` の記録で)
        if at.dots {
            if el > at.rev_from + 1.2 {
                at.rev_from = el;
                let what = ["はじめ", "プロキシ ON", "ドットバイドット", "やめたあと"][at.stage.min(3) as usize];
                println!("autotest: [ドットバイドット] {what}: プロキシ {} / {:?}", if d.use_proxy { "ON" } else { "OFF" }, d.stream_size);
                match at.stage {
                    0 => d.set_use_proxy(true),
                    1 => self.dots_on = true,
                    2 => self.dots_on = false,
                    _ => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
                }
                at.stage += 1;
            }
            ctx.request_repaint();
            return;
        }
        if at.play {
            // 1 秒たってから 4 秒の間に届いたフレームの数（読み込む大きさごとの滑らかさの確認用）
            if at.stage == 0 && el > 1.0 {
                (at.stage, at.frames, at.rev_from) = (1, 0, el);
            }
            if at.stage == 1 && el > at.rev_from + 4.0 {
                println!("autotest: [再生] {:?} を {:.1} fps", d.stream_size, at.frames as f64 / (el - at.rev_from));
                d.set_playing(false);
                (at.stage, at.rev_from) = (2, el);
            }
            // 止めたあとの細かい絵が届くまで待って撮る
            if at.stage == 2 && (self.still.size().is_some() || el > at.rev_from + 4.0) {
                at.stage = 3;
                println!("autotest: [再生] 止めたあとの細かい絵 {:?} ({:.2} 秒)", self.still.size(), el - at.rev_from);
                let (out, done) = (at.out.clone(), at.done.clone());
                ctx.request_screenshot(move |img| {
                    let _ = save_png(&out, &img);
                    done.store(true, std::sync::atomic::Ordering::Release);
                });
            }
            if at.done.load(std::sync::atomic::Ordering::Acquire) {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            ctx.request_repaint();
            return;
        }
        if at.reverse {
            // 0.5 秒前向きに再生してから巻き戻し (J) を 2 秒。位置が戻り、映像のフレームが届くことを確かめる
            if at.stage == 0 && el > 0.5 {
                at.stage = 1;
                at.rev_from = d.position();
                at.frames = 0;
                d.play(true, true);
            }
            if at.stage == 1 && el > 2.5 {
                at.stage = 2;
                let pos = d.position();
                println!("autotest: [巻き戻し] {:.3} → {:.3} 秒 ({:.3} 秒戻った) / 届いたフレーム {} / 再生中 {} / 巻き戻し {}", at.rev_from, pos, at.rev_from - pos, at.frames, d.playing, d.reverse);
                let (out, done) = (at.out.clone(), at.done.clone());
                ctx.request_screenshot(move |img| {
                    let _ = save_png(&out, &img);
                    done.store(true, std::sync::atomic::Ordering::Release);
                });
            }
            if at.done.load(std::sync::atomic::Ordering::Acquire) {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            ctx.request_repaint();
            return;
        }
        if at.stage == 0 && el > 0.5 {
            // 起動時はプロキシ OFF（元素材）。`--keep-proxy` 相当の指定ではプロキシ ON で確かめる
            d.set_use_proxy(at.keep_proxy);
            d.mark_in();
            at.stage = 1;
        }
        // 結合したときは境目の前（1 つ目のファイル）も撮る
        if !at.early_shot && el > 1.2 && d.texture.is_some() {
            at.early_shot = true;
            println!("autotest: [前半] 今のファイル #{} / プロキシ {} / 「プロキシ」の印 {} / {}", d.cur, if d.use_proxy { "ON" } else { "OFF" }, if d.texture_proxy { "あり" } else { "なし" }, d.source_label());
            let stem = at.out.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            let out = at.out.with_file_name(format!("{stem}_early.png"));
            ctx.request_screenshot(move |img| {
                let _ = save_png(&out, &img);
            });
        }
        if at.stage == 1 && el > 3.0 {
            let _ = d.mark_out();
            at.stage = 2;
        }
        if at.stage == 2 && el > 3.5 {
            // 2 つ目の区間を作り、結合して書き出す（進み具合の表示を確かめる）
            let p = d.position();
            d.segments.push(Segment { start: p + 5.0, end: p + 9.0 });
            // 2 つ目のトラック以降の音声は残さない（トラックの選択を確かめる）
            for e in d.extras.iter_mut().skip(1) {
                e.keep.iter_mut().for_each(|k| *k = false);
            }
            at.stage = 10;
            let mut ext = if d.sound_only() { d.export_ext(None) } else { "mov".to_string() };
            if at.wav {
                // 映像などのチェックを外す前は .wav を選べない（選んでも元の形式で書き出す）
                println!("autotest: [形式] 映像あり: .wav {:?} / 書き出す拡張子 {}", d.container_check("wav"), d.export_ext(Some("wav")));
                let mut first = true;
                for s in d.main.iter_mut().take(1).chain(d.extras.iter_mut()) {
                    for (st, k) in s.streams.iter().zip(s.keep.iter_mut()) {
                        *k = st.kind == StreamKind::Audio && std::mem::take(&mut first);
                    }
                }
                println!("autotest: [形式] 音声 1 つだけ {:?}: .wav {:?} / .mp4 {:?}", d.kept(), d.container_check("wav"), d.container_check("mp4"));
                self.container = Some("wav".into());
                ext = d.export_ext(self.container.as_deref());
            }
            let (out, merge) = (at.out.with_extension(format!("cut.{ext}")), !at.each);
            if at.each {
                ext = d.export_ext(None);
                println!("autotest: [トラック] {:?}", d.kept());
            }
            let _ = std::fs::remove_file(&out);
            self.start_export(merge, Some(out.with_extension(ext)));
            return;
        }
        // 書き出しの途中（ゲージが出ている状態）を撮る
        // （書き出せないときは、そのまま撮る）
        if at.stage == 10 && (self.export.is_none() || self.export.as_ref().is_some_and(|j| j.progress.lock().unwrap().done > 0.0)) {
            at.stage = 11;
            let out = at.out.clone();
            ctx.request_screenshot(move |img| {
                let _ = save_png(&out, &img);
            });
        }
        // 音声だけのファイル: 書き出したあと、1 つ目の区間の頭を大きく拡大して撮る
        if at.stage == 11 && self.export.is_none() && !at.early_shot && el > 5.0 {
            d.set_playing(false);
            if let (Some(v), Some(s)) = (d.sound.as_mut(), d.segments.first()) {
                v.look_at(s.start, 0.004, d.duration);
                at.early_shot = true;
                at.rev_from = el;
                ctx.request_repaint();
                return;
            }
        }
        if at.stage == 11 && d.sound.is_some() && at.early_shot && at.frames == 0 && el > at.rev_from + 0.8 {
            at.frames = 1;
            let stem = at.out.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            let out = at.out.with_file_name(format!("{stem}_zoom.png"));
            ctx.request_screenshot(move |img| {
                let _ = save_png(&out, &img);
            });
        }
        // 書き出しが終わり、映像が読み込みの大きさで届くまで（最大 12 秒）待つ
        let full = d.sound.is_some() && at.frames > 0 && el > at.rev_from + 1.4 || d.texture.as_ref().is_some_and(|t| t.resolution()[0] as u32 > PROXY_VIEW.0 || d.showing_proxy());
        if at.stage == 11 && self.export.is_none() && (full || el > 12.0) {
            println!("autotest: 書き出し {}", self.message);
            println!("autotest: 起動から最初のフレーム表示まで {:.3} 秒", self.first_frame_at.unwrap_or(-1.0));
            println!("autotest: ファイル {} 個 + トラック {} 個 / 長さ {:.3} / 今のファイル #{}", d.main.len(), d.extras.len(), d.duration, d.cur);
            println!("autotest: 区間 {:?}", d.segments);
            println!("autotest: 書き出しの計画 {:?}", d.export_plan());
            println!("autotest: キーフレーム {} 個 / {}", d.keyframes.len(), d.source_label());
            println!("autotest: プロキシ {} / 「プロキシ」の印 {}", if d.use_proxy { "ON" } else { "OFF" }, if d.texture_proxy { "あり" } else { "なし" });
            println!("autotest: 読み込みの大きさ {:?} / 表示中の映像 {:?} / 細かい絵 {:?}", d.stream_size, d.texture.as_ref().map(|t| t.resolution()), self.still.size());
            at.done.store(true, std::sync::atomic::Ordering::Release);
            at.stage = 12;
        }
        if at.done.load(std::sync::atomic::Ordering::Acquire) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        ctx.request_repaint();
    }

    /// 形式が違うため前後に結合しなかったファイルを知らせる
    fn join_refused_dialog(&mut self, ctx: &egui::Context) {
        let Some((base, files)) = self.join_refused.clone() else { return };
        let mut close = false;
        let modal = egui::Modal::new(egui::Id::unique("join_refused")).show(ctx, |ui| {
            ui.set_width(560.0);
            ui.heading(egui::RichText::new(tr!("前後に結合できないファイルがあります")).color(Pal::of(ui).warn()));
            ui.add_space(4.0);
            ui.label(tf!("形式が「{base}」と違うため、次のファイルは結合しませんでした。"));
            ui.add_space(6.0);
            egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                for (name, errs) in &files {
                    ui.label(egui::RichText::new(name).strong());
                    for e in errs {
                        ui.label(tf!("・{e}"));
                    }
                    ui.add_space(4.0);
                }
            });
            ui.add_space(6.0);
            ui.label(tr!("無劣化の結合 (再エンコードなし) は中身をそのままつなぐので、形式が違うと、つないだ動画をうまく再生できなくなります。"));
            ui.label(tr!("結合するには、同じ設定で書き出した (撮影した) ファイルを選んでください。"));
            ui.add_space(10.0);
            if ui.add(egui::Button::new(egui::RichText::new("OK").size(15.0)).min_size(egui::vec2(120.0, 30.0))).clicked() {
                close = true;
            }
        });
        if close || modal.should_close() {
            self.join_refused = None;
        }
    }

    /// 「区間ごとに書き出し」の保存先に同じ名前のファイルがあるときの確認
    fn overwrite_dialog(&mut self, ctx: &egui::Context) {
        let Some((output, files)) = self.overwrite_ask.clone() else { return };
        let mut answer: Option<bool> = None;
        let modal = egui::Modal::new(egui::Id::unique("overwrite_ask")).show(ctx, |ui| {
            ui.set_width(520.0);
            ui.heading(egui::RichText::new(tr!("同じ名前のファイルがあります")).color(Pal::of(ui).warn()));
            ui.add_space(4.0);
            ui.label(tf!("次の {} 個のファイルを上書きして書き出しますか? 前の中身は元に戻せません。", files.len()));
            ui.add_space(6.0);
            for f in files.iter().take(8) {
                ui.label(egui::RichText::new(f.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()).monospace());
            }
            if files.len() > 8 {
                ui.label(tf!("ほか {} ファイル", files.len() - 8));
            }
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if ui.add(egui::Button::new(egui::RichText::new(tr!("キャンセル")).size(15.0)).min_size(egui::vec2(120.0, 30.0))).clicked() {
                    answer = Some(false);
                }
                if ui.add(egui::Button::new(tr!("上書きして書き出す")).min_size(egui::vec2(0.0, 30.0))).clicked() {
                    answer = Some(true);
                }
            });
        });
        if modal.should_close() && answer.is_none() {
            answer = Some(false);
        }
        if let Some(ok) = answer {
            self.overwrite_ask = None;
            if ok {
                self.start_export(false, Some(output));
            } else {
                self.message = tr!("書き出しを取り消しました").into();
            }
        }
    }

    /// プロキシのファイルを開こうとしたときの確認（間違って選んでいないか）。OK のときだけ開く
    fn proxy_notice_dialog(&mut self, ctx: &egui::Context) {
        let Some(files) = self.proxy_confirm.clone() else { return };
        let names: Vec<String> = files
            .iter()
            .filter(|p| lemonteavideo_core::io::looks_like_proxy_file(p))
            .map(|p| p.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default())
            .collect();
        let mut answer: Option<bool> = None;
        let modal = egui::Modal::new(egui::Id::unique("proxy_notice")).show(ctx, |ui| {
            ui.set_width(520.0);
            ui.heading(egui::RichText::new(tr!("プロキシのファイルが選ばれています")).color(Pal::of(ui).warn()));
            ui.add_space(4.0);
            ui.label(egui::RichText::new(tr!("間違って選んでいませんか?")).size(17.0).strong());
            ui.add_space(6.0);
            for n in names.iter().take(8) {
                ui.label(egui::RichText::new(n).monospace());
            }
            if names.len() > 8 {
                ui.label(tf!("ほか {} ファイル", names.len() - 8));
            }
            ui.add_space(6.0);
            ui.label(tr!("ファイル名の最後が _Proxy の、プレビュー用の低画質のファイル (プロキシ) のようです。ふつうは元素材のファイルを開きます (プロキシは自動で使われます)。"));
            ui.label(tr!("このまま開くと普通の動画として扱うので、書き出しもこのファイルの画質 (低画質) になります。"));
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if ui.add(egui::Button::new(egui::RichText::new(tr!("キャンセル")).size(15.0)).min_size(egui::vec2(120.0, 30.0))).clicked() {
                    answer = Some(false);
                }
                if ui.add(egui::Button::new(tr!("OK (このまま開く)")).min_size(egui::vec2(0.0, 30.0))).clicked() {
                    answer = Some(true);
                }
            });
        });
        if modal.should_close() && answer.is_none() {
            answer = Some(false);
        }
        if let Some(ok) = answer {
            self.proxy_confirm = None;
            if ok {
                self.request_open_confirmed(files);
            } else {
                self.message = tr!("開くのを取り消しました").into();
            }
        }
    }

    /// 読み込み方を選ぶ画面
    fn open_choice(&mut self, ctx: &egui::Context) {
        let Some(files) = self.pending_open.clone() else { return };
        let has_doc = self.doc.is_some();
        let mut choice: Option<Option<OpenMode>> = None;
        egui::Modal::new(egui::Id::unique("open_choice")).show(ctx, |ui| {
            ui.set_width(520.0);
            ui.heading(if has_doc { tr!("読み込み方を選んでください") } else { tr!("複数のファイルの並べ方を選んでください") });
            ui.add_space(6.0);
            for f in files.iter().take(8) {
                ui.label(egui::RichText::new(f.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()).monospace());
            }
            if files.len() > 8 {
                ui.label(tf!("ほか {} ファイル", files.len() - 8));
            }
            ui.add_space(10.0);
            let big = |ui: &mut egui::Ui, title: &str, desc: &str| {
                ui.add(egui::Button::new(egui::RichText::new(title).size(16.0)).min_size(egui::vec2(160.0, 34.0))).on_hover_text(desc).clicked()
            };
            ui.horizontal(|ui| {
                if has_doc && big(ui, tr!("新しく読み込む"), tr!("今のファイルを閉じて、このファイルを開きます (作った区間は消えます)")) {
                    choice = Some(Some(OpenMode::New));
                }
                if big(ui, tr!("トラックを増やす"), tr!("0 秒の位置をそろえて重ねます (別録りの音声などを足す)\n書き出しに残すトラックは右の一覧で選べます")) {
                    choice = Some(Some(OpenMode::Tracks));
                }
                if big(ui, tr!("前後に結合する"), tr!("後ろにつなげて 1 本の動画として扱います (分割して録画したファイルなど)\n同じ形式 (コーデック・解像度) のファイル向けです")) {
                    choice = Some(Some(OpenMode::Concat));
                }
            });
            ui.add_space(4.0);
            ui.label(egui::RichText::new(tr!("並びはファイル名の順です")).small().weak());
            ui.add_space(6.0);
            if ui.button(tr!("キャンセル")).clicked() {
                choice = Some(None);
            }
        });
        if let Some(c) = choice {
            self.pending_open = None;
            if let Some(mode) = c {
                self.apply_open(files, mode);
            }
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

/// 時刻の入力欄（「時:分:秒.ミリ秒」で表示、秒や「分:秒」でも入力できる。ドラッグで 1 フレームずつ、`sound` なら 0.01 秒ずつ）
fn time_edit(ui: &mut egui::Ui, v: &mut f64, max: f64, fps: f64, sound: bool) -> egui::Response {
    // 「+10」などは、打ち始めたときの値から。確定すると、欄は続けて 2 回読まれるので、今の値から数えると 2 回足される
    let id = ui.next_auto_id();
    let editing = ui.memory(|m| m.has_focus(id)) || ui.ctx().read_response(id).is_some_and(|r| r.lost_focus());
    let base = id.with("before");
    let now = ui.data_mut(|d| match d.get_temp::<f64>(base).filter(|_| editing) {
        Some(t) => t,
        None => {
            d.insert_temp(base, *v);
            *v
        }
    });
    ui.add(
        egui::DragValue::new(v)
            .speed(1.0 / fps.max(1.0))
            .range(0.0..=max)
            .custom_formatter(|t, _| fmt_time(t))
            // 現在時刻の欄と同じ読み方。打ち終わるまで値を変えない（+10 が打つたびに足されないように）
            .update_while_editing(false)
            .custom_parser(move |s| lemonteavideo_ui::parse_tc(s, fps, now)),
    )
    .on_hover_text(if sound {
        tf!("クリックで入力、左右にドラッグで 0.01 秒ずつ\n{}", lemonteavideo_i18n::tr(lemonteavideo_ui::TIME_INPUT_HELP))
    } else {
        tf!("クリックで入力、左右にドラッグで 1 フレームずつ\n{}", lemonteavideo_i18n::tr(lemonteavideo_ui::TIME_INPUT_HELP))
    })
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
        if let Some(j) = self.export.as_ref().filter(|_| !self.close.closing()) {
            j.cancel.store(true, Ordering::Relaxed);
            lemonteavideo_ui::close_guard::settle(|| j.progress.lock().unwrap().result.is_some());
        }
    }

    /// 最小化していても呼ばれる
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_export();
        self.close.logic(ctx, self.export.is_some() && self.autotest.is_none());
        lemonteavideo_ui::playing(self.doc.as_ref().is_some_and(|d| d.playing));
    }

    fn ui(&mut self, root: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = &root.ctx().clone();
        self.surface_retry.tick(ctx, frame);
        self.gpu_recover.tick(ctx, frame);
        if self.close.dialog(ctx, tr!("書き出し中です。終了すると中止し、途中のファイルは消します。")) {
            if let Some(j) = &self.export {
                j.cancel.store(true, Ordering::Relaxed);
            }
        }
        let dropped: Vec<PathBuf> =
            ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).filter(|p| !p.as_os_str().is_empty()).collect());
        if !dropped.is_empty() {
            if self.export.is_none() {
                self.request_open(dropped);
            } else {
                self.drop_refused = Some(Instant::now());
            }
        }
        if self.autotest.is_some() {
            self.run_autotest(ctx);
        }
        self.poll_export();
        if let Some(d) = &self.doc {
            self.use_proxy = d.use_proxy;
        }
        self.proxy_notice_dialog(ctx);
        self.join_refused_dialog(ctx);
        self.overwrite_dialog(ctx);
        self.open_choice(ctx);
        let Some(d) = self.doc.as_mut() else {
            let mut open = false;
            egui::CentralPanel::default().show(root, |ui| {
                ui.add_space(ui.available_height() * 0.25);
                ui.vertical_centered(|ui| {
                    ui.heading(tf!("{} - 高速編集", lemonteavideo_ui::APP_NAME));
                    ui.label(tr!("動画と音声を無劣化で切り出します。ファイルをここへドロップするか、「開く...」で選んでください。"));
                    ui.label(egui::RichText::new(tr!("複数のファイルを選ぶと、前後に結合するか、トラックとして重ねるかを選べます")).weak());
                    ui.add_space(12.0);
                    if ui.add(egui::Button::new(egui::RichText::new(tr!("開く...")).size(16.0)).min_size(egui::vec2(160.0, 36.0))).clicked() {
                        open = true;
                    }
                    ui.add_space(12.0);
                    ui.label(&self.message);
                    ui.add_space(24.0);
                    if ui.small_button(tr!("ライセンスと謝辞")).clicked() {
                        self.show_credits = true;
                    }
                });
            });
            lemonteavideo_ui::credits::window(ctx, &mut self.show_credits);
            if open {
                if let Some(f) = pick_files() {
                    self.request_open(f);
                }
            }
            return;
        };

        if d.recover_audio() {
            self.message = match &d.audio {
                Some(a) => tf!("音声の出力先が使えなくなったので、開き直しました: {}", a.device_name),
                None => tr!("音声の出力先が使えなくなりました (音なしで再生します)").into(),
            };
        }
        // キー操作（入力欄に文字を打っているときは使わない）
        let typing = ctx.egui_wants_keyboard_input() || self.pending_open.is_some() || self.proxy_confirm.is_some() || self.join_refused.is_some() || self.overwrite_ask.is_some();
        let (space, left, right, shift, i_key, o_key, del, lb, rb) = if typing {
            Default::default()
        } else {
            ctx.input(|i| {
                // Ctrl・Alt などと一緒に押したときは効かない（Shift は ← → だけ）
                let plain = lemonteavideo_ui::key_modifiers(i).is_none();
                (
                    plain && i.key_pressed(egui::Key::Space),
                    i.key_pressed(egui::Key::ArrowLeft),
                    i.key_pressed(egui::Key::ArrowRight),
                    i.modifiers.shift,
                    plain && i.key_pressed(egui::Key::I),
                    plain && i.key_pressed(egui::Key::O),
                    plain && i.key_pressed(egui::Key::Delete),
                    plain && i.key_pressed(egui::Key::OpenBracket),
                    plain && i.key_pressed(egui::Key::CloseBracket),
                )
            })
        };
        // 取り消し・やり直し (Ctrl+Z / Ctrl+Y、Ctrl+Shift+Z)、J 巻き戻し・K 停止・L 再生、Home / End 先頭・末尾
        let (undo, redo, j_key, k_key, l_key, home, end) = if typing {
            Default::default()
        } else {
            ctx.input(|i| {
                let m = lemonteavideo_ui::key_modifiers(i);
                let c = m.command;
                (
                    c && !m.shift && i.key_pressed(egui::Key::Z),
                    c && (i.key_pressed(egui::Key::Y) || (m.shift && i.key_pressed(egui::Key::Z))),
                    !c && i.key_pressed(egui::Key::J),
                    !c && i.key_pressed(egui::Key::K),
                    !c && i.key_pressed(egui::Key::L),
                    i.key_pressed(egui::Key::Home),
                    i.key_pressed(egui::Key::End),
                )
            })
        };
        if (undo || redo) && !self.hist.step(d, redo) {
            self.message = if redo { tr!("やり直せる操作がありません").into() } else { tr!("取り消せる操作がありません").into() };
        }
        if k_key {
            d.set_playing(false);
        }
        if j_key {
            d.play(true, true);
        }
        if l_key {
            d.play(true, false);
        }
        if home {
            d.seek(0.0);
        }
        if end {
            let t = d.last_frame();
            d.seek(t);
        }
        if space {
            let p = !d.playing;
            d.set_playing(p);
        }
        let step = if shift { 1.0 } else { d.step() };
        if left {
            let t = d.position() - step;
            d.seek(t);
        }
        if right {
            let t = d.position() + step;
            d.seek(t);
        }
        if lb {
            let t = d.prev_key(d.position());
            d.seek_exact(t);
        }
        if rb {
            if let Some(k) = d.next_key(d.position()) {
                d.seek_exact(k);
            }
        }
        if i_key {
            d.mark_in();
        }
        if o_key {
            if let Err(e) = d.mark_out() {
                self.message = e;
            }
        }
        if del {
            d.segments.pop();
        }
        if d.playing && !d.reverse && d.position() >= d.duration {
            // 最後のフレームで止める
            d.set_playing(false);
            let t = d.last_frame();
            d.seek(t);
        }
        if d.playing && d.reverse && d.position() <= 0.0 {
            // 先頭まで戻った
            d.set_playing(false);
            d.seek(0.0);
        }

        // フレーム更新（結合したファイルの境目をまたいだら、映像を次のファイルに切り替える）
        let pos = d.position();
        d.follow_clip(pos);
        let local = pos - d.offsets[d.cur];
        if let Some(st) = &d.stream {
            if st.shared.0.lock().unwrap().waker.is_none() {
                // フレームが出来たら描き直す（止めている間は、出来るまで描き直さない）
                let c = ctx.clone();
                st.set_waker(Arc::new(move || c.request_repaint()));
            }
            // 巻き戻し中: デコードは前向きにしか進まないので、1 フレームずつシークする。
            // 前にシークしたフレームが届いてから今の位置へシークし直す (重い素材・キーフレームの間隔が長い素材ではフレームが飛ぶ。
            // シークのたびにキーフレームから読み直すので、途中で頼み直すと永久に届かない。届かないまま 5 秒経ったときだけ頼み直す)
            let want = if d.playing && d.reverse {
                let fd = 1.0 / d.fps;
                let again = match d.rev_seek {
                    None => true,
                    Some((t, got, at)) => (got && local < t - fd * 0.5) || at.elapsed().as_secs_f64() > 5.0,
                };
                if again {
                    st.seek(local.max(0.0));
                    d.rev_seek = Some((local.max(0.0), false, Instant::now()));
                }
                d.rev_seek.map(|r| r.0).unwrap_or(local)
            } else {
                local
            };
            let mut got = st.take_frame_for(want, 1.0 / d.fps);
            if got.is_none() && d.playing && !d.reverse {
                // 再生位置がフレームの境目に重なっていても、わずかな揺れで飛ばないように (`steady_frame` と同じ考え)
                got = st.take_frame_for(want + lemonteavideo_playback::clock::STEADY.min(0.25 / d.fps), 1.0 / d.fps);
            }
            if let Some(f) = got {
                if let Some(r) = &mut d.rev_seek {
                    r.1 = true;
                }
                d.shown = Some(d.offsets.get(d.cur).copied().unwrap_or(0.0) + f.pts_secs);
                if let Some(at) = &mut self.autotest {
                    at.frames += 1;
                }
                let img = lemonteavideo_ui::rgba_image(f.width as usize, f.height as usize, &f.data);
                match &mut d.texture {
                    Some(t) => t.set(img, egui::TextureOptions::LINEAR),
                    None => d.texture = Some(ctx.load_texture("preview", img, egui::TextureOptions::LINEAR)),
                }
                // 映像は今のファイル・今のプロキシ ON / OFF で開き直しているので、届いたフレームはその読み込み元のもの
                d.texture_proxy = d.showing_proxy();
                if self.first_frame_at.is_none() {
                    self.first_frame_at = Some(START.get().unwrap().elapsed().as_secs_f64());
                }
            }
        }

        if !std::mem::replace(&mut d.sound_asked, true) {
            d.sound = sound::SoundView::of(d, ctx);
        }
        let sound_only = d.sound_only();
        let mut seek_to = None;
        let mut key_to = None;
        let mut export: Option<bool> = None;
        let mut open_other = false;
        let mut toggle = false;
        let mut remove: (Option<usize>, Option<usize>) = (None, None);
        let mut keep_changed = false;
        let busy = self.export.is_some();

        // ---- ファイルとトラック ----
        egui::Panel::right("tracks").resizable(true).default_size(300.0).min_size(220.0).show(root, |ui| {
            ui.add_space(4.0);
            ui.heading(tr!("ファイルとトラック"));
            ui.label(egui::RichText::new(tr!("チェックしたトラックだけを書き出します")).small().weak());
            ui.separator();
            // 書き出す形式（コンテナ・拡張子）
            let eff = d.export_ext(self.container.as_deref());
            ui.horizontal(|ui| {
                ui.label(tr!("書き出す形式"));
                ui.add_enabled_ui(!busy, |ui| {
                    egui::ComboBox::from_id_salt("container").selected_text(format!(".{eff}")).width(90.0).show_ui(ui, |ui| {
                        let input = d.input_ext();
                        for ext in d.container_choices() {
                            let desc = match cut::CONTAINERS.iter().find(|(e, _)| *e == ext) {
                                _ if d.lossless().is_some() => tr!("可逆の形式 (どれで書き出しても、音の値は元のまま)").into(),
                                Some((_, d)) => lemonteavideo_i18n::tr(d).to_string(),
                                None => tr!("元のファイルと同じ形式").into(),
                            };
                            let text = if ext == input { tf!(".{ext}  (元と同じ)") } else { format!(".{ext}") };
                            let check = d.container_check(&ext);
                            let r = ui.add_enabled(check.is_ok(), egui::Button::selectable(ext == eff, text)).on_hover_text(&desc);
                            let r = match &check {
                                Err(e) => r.on_disabled_hover_text(format!("{desc}
{e}")),
                                Ok(()) => r,
                            };
                            if r.clicked() {
                                self.container = if ext == input { None } else { Some(ext.clone()) };
                            }
                        }
                    });
                });
            })
            .response
            .on_hover_text(tr!("書き出すファイルの形式 (拡張子)。チェックしたトラックを入れられる形式だけを選べます
例えば PCM の音声を 1 つだけ残すと .wav を選べます"));
            // VR の動画のメタデータ: 元のメタデータを残す・付ける・外す
            if !sound_only {
              ui.horizontal(|ui| {
                ui.label(tr!("VR のメタデータ"));
                ui.add_enabled_ui(!busy && lemonteavideo_media::vr::can_hold(&eff), |ui| lemonteavideo_ui::vr::combo(ui, "vr", &mut self.vr)).inner.on_hover_text(lemonteavideo_ui::vr::about()).on_disabled_hover_text(tr!("この形式には、VR のメタデータを付けられません (再生すると、平らな絵のままになります)"));
              });
            }
            if let Some(v) = d.main.first().map(|s| s.vr).filter(|v| v.is_vr()) {
                ui.label(egui::RichText::new(tf!("元のメタデータ: {}", v.label())).small().weak());
            }
            if let Some(c) = self.container.as_deref().filter(|c| *c != eff) {
                let why = d.container_check(c).err().unwrap_or_default();
                ui.label(egui::RichText::new(tf!(".{c} は使えないため .{eff} で書き出します ({why})")).small().color(Pal::of(ui).warn()));
            }
            ui.separator();
            egui::ScrollArea::vertical().show(ui, |ui| {
                let stream_rows = |ui: &mut egui::Ui, s: &mut Source, changed: &mut bool| {
                    for (st, k) in s.streams.iter().zip(s.keep.iter_mut()) {
                        let text = format!("{} {}  {}", st.kind.label(), st.codec, st.detail);
                        if ui.checkbox(k, text).on_hover_text(tf!("ストリーム #{}", st.index)).changed() {
                            *changed = true;
                        }
                    }
                    if s.streams.is_empty() {
                        ui.label(egui::RichText::new(tr!("トラックの一覧を読めませんでした")).weak());
                    }
                };
                ui.label(egui::RichText::new(match (sound_only, d.main.len() > 1) {
                    (false, true) => tr!("動画 (前後に結合した順)"),
                    (false, false) => tr!("動画"),
                    (true, true) => tr!("音声 (前後に結合した順)"),
                    (true, false) => tr!("音声"),
                }).strong());
                let n = d.main.len();
                for (k, s) in d.main.iter().enumerate() {
                    ui.horizontal(|ui| {
                        let cur = k == d.cur;
                        let name = egui::RichText::new(s.name());
                        ui.label(if cur { name.strong() } else { name }).on_hover_text(s.path.display().to_string());
                        if n > 1 && !busy && ui.small_button(icons::atom_sized(Icon::Close, 10.0, None)).on_hover_text(tr!("このファイルを外す")).clicked() {
                            remove.0 = Some(k);
                        }
                    });
                    ui.label(egui::RichText::new(tf!("{} から  長さ {}", fmt_time(d.offsets[k]), fmt_time(s.duration))).small().weak());
                }
                ui.add_space(4.0);
                if n > 1 {
                    ui.label(egui::RichText::new(tr!("残すトラック (すべてのファイルに共通)")).small());
                }
                stream_rows(ui, &mut d.main[0], &mut keep_changed);
                for (j, e) in d.extras.iter_mut().enumerate() {
                    ui.separator();
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new(tr!("追加したトラック")).strong());
                        if !busy && ui.small_button(icons::atom_sized(Icon::Close, 10.0, None)).on_hover_text(tr!("このファイルを外す")).clicked() {
                            remove.1 = Some(j);
                        }
                    });
                    ui.label(e.name()).on_hover_text(e.path.display().to_string());
                    ui.label(egui::RichText::new(tf!("0 秒から  長さ {}", fmt_time(e.duration))).small().weak());
                    stream_rows(ui, e, &mut keep_changed);
                }
                ui.add_space(8.0);
                ui.label(
                    egui::RichText::new(tr!("ファイルを足すには、ドロップするか「開く」で選び、「トラックを増やす」か「前後に結合する」を選んでください。プレビューでは、チェックした音声だけが鳴ります"))
                        .small()
                        .weak(),
                );
            });
        });

        egui::Panel::bottom("bottom").min_size(220.0).show(root, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(tr!("開始点:"));
                match d.pending_in {
                    Some(mut t) => {
                        if time_edit(ui, &mut t, d.duration, d.ticks(), sound_only).changed() {
                            d.pending_in = Some(t);
                        }
                        if ui.small_button(icons::atom_sized(Icon::Close, 10.0, None)).on_hover_text(tr!("開始点を取り消す")).clicked() {
                            d.pending_in = None;
                        }
                    }
                    None => {
                        ui.label("-");
                    }
                }
                ui.separator();
                if let Some(v) = &d.sound {
                    let (text, tip) = v.precision(&d.export_ext(self.container.as_deref()));
                    ui.label(text).on_hover_text(tip);
                    return;
                }
                let snap = d.snapped(d.pending_in.unwrap_or(pos));
                // 裏で探しているキーフレームが見つかったら、描き直す
                if d.main.iter().any(|s| s.starts.busy()) {
                    ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
                }
                ui.label(tf!("実際の開始 (キーフレーム): {}", fmt_time(snap))).on_hover_text(tr!("無劣化の切り出しは、指定した位置の直前のキーフレームから始まります"));
                ui.separator();
                // プロキシの切り替え: 上の段に (下の段のボタンの近く)
                // プロキシが無いときは無効 (暗転) にして「プロキシ OFF」と表示する (実際に元素材で表示しているため)
                let has_proxy = d.any_proxy();
                let proxy_on = has_proxy && d.use_proxy;
                let label = if proxy_on { tr!("プロキシ ON") } else { tr!("プロキシ OFF") };
                let r = ui
                    .add_enabled(has_proxy, egui::Button::new(label).selected(proxy_on))
                    .on_hover_text(tr!("OFF にするとプレビューを元素材で表示します (元の画質の確認用。重くなります)\n起動時は OFF です。切り替えはソフトを閉じるまで保たれます\nプロキシで表示している間は、プレビューの左上に「プロキシ」と出ます"))
                    .on_disabled_hover_text(if d.showing_proxy() {
                        tr!("元素材で表示できないため、プロキシで表示しています (元素材が見つかりません)")
                    } else {
                        tr!("この動画のプロキシ (Proxies フォルダ) がないため、元素材で表示しています")
                    });
                if r.clicked() {
                    let on = !d.use_proxy;
                    d.set_use_proxy(on);
                    self.no_proxy.picked(on);
                }
                let tip = tr!("ドットバイドット: 動画の 1 画素を、モニターの 1 画素で表示します (Windows の表示の倍率によりません)\nはみ出した所は、ドラッグかホイールで動かして見られます\nこの表示の間は、プロキシを OFF にします (やめると、元に戻します)");
                if !d.sound_only() && ui.add(egui::Button::new(icons::atom(Icon::Dots)).selected(self.dots_on)).on_hover_text(tip).clicked() {
                    self.dots_on = !self.dots_on;
                    self.dots = Default::default();
                    lemonteavideo_media::ffmpeg_exe::write_setting(DOTS, self.dots_on.into());
                }
                ui.label(egui::RichText::new(d.source_label()).small().weak());
            });
            // ツールボックス（シークバーのすぐ上に置いて、マウスの移動を短く）
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                // 現在時刻（動画編集と同じく左端。クリックして直接入力。Enter か別の場所のクリックで確定、Esc で取り消し）
                let ticks = d.ticks();
                match d.tc_edit.as_mut() {
                    Some(buf) => {
                        // 入力欄は表示と同じ幅に (左端にあるので、幅が変わると右のボタンがずれる)
                        let w = ui.painter().layout_no_wrap(fmt_time(pos), egui::TextStyle::Monospace.resolve(ui.style()), egui::Color32::WHITE).size().x;
                        let r = ui.add(egui::TextEdit::singleline(buf).font(egui::TextStyle::Monospace).desired_width(w).margin(egui::Margin::ZERO));
                        if std::mem::take(&mut d.tc_focus) {
                            r.request_focus();
                        }
                        let (enter, esc) = ui.input(|i| (i.key_pressed(egui::Key::Enter), i.key_pressed(egui::Key::Escape)));
                        if esc {
                            d.tc_edit = None;
                        } else if enter || r.lost_focus() {
                            match lemonteavideo_ui::parse_tc(buf, ticks, pos) {
                                Some(t) => seek_to = Some(t),
                                None => self.message = tf!("時刻の形式が違います: {buf} ({})", lemonteavideo_i18n::tr(lemonteavideo_ui::TIME_INPUT_HELP)),
                            }
                            d.tc_edit = None;
                        }
                    }
                    None => {
                        let r = ui
                            .add(egui::Label::new(egui::RichText::new(fmt_time(pos)).monospace()).sense(egui::Sense::click()))
                            .on_hover_text(tf!("クリックして時刻を入力\n{}", lemonteavideo_i18n::tr(lemonteavideo_ui::TIME_INPUT_HELP)));
                        if r.hovered() {
                            ui.ctx().set_cursor_icon(egui::CursorIcon::Text);
                        }
                        if r.clicked() {
                            d.tc_edit = Some(fmt_time(pos));
                            d.tc_focus = true;
                        }
                    }
                }
                ui.monospace(format!("/ {}", fmt_time(d.duration)));
                ui.add_space(4.0);
                ui.separator();
                let open_tip = if busy { tr!("書き出しが終わるまで、動画は開けません") } else { tr!("動画を開く (複数選べます)\n新しく読み込む・トラックを増やす・前後に結合するを選べます") };
                let r = ui.add_enabled_ui(!busy, |ui| icons::button(ui, Icon::Open, false, open_tip)).inner;
                if r.on_disabled_hover_text(open_tip).clicked() {
                    open_other = true;
                }
                ui.separator();
                if icons::button(ui, Icon::StepBack, false, if sound_only { tr!("0.01 秒戻る (←)、Shift+← で 1 秒") } else { tr!("1 フレーム戻る (←)、Shift+← で 1 秒") }).clicked() {
                    seek_to = Some(pos - d.step());
                }
                if icons::button(ui, if d.playing { Icon::Pause } else { Icon::Play }, d.playing, if d.playing { tr!("停止 (Space)") } else { tr!("再生 (Space)") }).clicked() {
                    toggle = true;
                }
                if icons::button(ui, Icon::StepForward, false, if sound_only { tr!("0.01 秒進む (→)、Shift+→ で 1 秒") } else { tr!("1 フレーム進む (→)、Shift+→ で 1 秒") }).clicked() {
                    seek_to = Some(pos + d.step());
                }
                ui.separator();
                if !sound_only {
                    if icons::button(ui, Icon::KeyPrev, false, tr!("前のキーフレームへ ([)\n無劣化で切れるのはキーフレームの位置からです")).clicked() {
                        key_to = Some(d.prev_key(pos));
                    }
                    if icons::button(ui, Icon::KeyNext, false, tr!("次のキーフレームへ (])")).clicked() {
                        key_to = d.next_key(pos);
                    }
                    ui.separator();
                }
                if icons::button_text(ui, Icon::MarkIn, tr!("開始点"), d.pending_in.is_some(), tr!("開始点 (I)\n再生位置を区間の始まりにする")).clicked() {
                    d.mark_in();
                }
                if icons::button_text(ui, Icon::MarkOut, tr!("終了点"), false, if sound_only { tr!("終了点 (O)\n今の位置までを区間にして追加する") } else { tr!("終了点 (O)\n今見えているフレームまでを区間にして追加する") }).clicked() {
                    if let Err(e) = d.mark_out() {
                        self.message = e;
                    }
                }
                ui.separator();
                ui.add_enabled_ui(!busy && !d.segments.is_empty(), |ui| {
                    if icons::button_text(ui, Icon::ExportParts, tr!("区間ごとに書き出し"), false, tr!("区間ごとに書き出し (区間ごとに別のファイル)\n無劣化 (再エンコードなし) なので速い")).clicked() {
                        export = Some(false);
                    }
                    if icons::button_text(ui, Icon::ExportJoin, tr!("結合して書き出し"), false, tr!("結合して書き出し (区間をつなげて 1 つのファイル)\n無劣化 (再エンコードなし) なので速い")).clicked() {
                        export = Some(true);
                    }
                });
            });
            ui.add_space(2.0);
            let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 46.0), egui::Sense::click_and_drag());
            let p = ui.painter_at(rect);
            let pal = Pal::of(ui);
            p.rect_filled(rect, 3.0, pal.gray(30));
            let dur = d.duration.max(0.001);
            let x = |t: f64| rect.left() + (t / dur) as f32 * rect.width();
            // キーフレーム（多すぎる場合は間引く）
            let step = (d.keyframes.len() / 2000).max(1);
            for k in d.keyframes.iter().step_by(step) {
                p.line_segment([egui::pos2(x(*k), rect.bottom() - 8.0), egui::pos2(x(*k), rect.bottom())], egui::Stroke::new(1.0, pal.gray(110)));
            }
            // 音声だけのファイル: 全体の波形と、上の波形で見えている範囲
            if let Some(v) = &d.sound {
                v.strip(&p, rect, d, pal);
            }
            // 結合したファイルの境目
            for o in d.offsets.iter().skip(1) {
                p.line_segment([egui::pos2(x(*o), rect.top()), egui::pos2(x(*o), rect.bottom())], egui::Stroke::new(1.0, pal.warn()));
            }
            // 区間ごとの、実際に切り出しが始まる位置（開始点の前のキーフレーム）
            let snaps: Vec<f64> = d.segments.iter().map(|s| d.snapped(s.start).min(s.start)).collect();
            for (s, k) in d.segments.iter().zip(&snaps) {
                // キーフレームまで戻って足される分は薄く
                if x(s.start) - x(*k) >= 1.0 {
                    let r = egui::Rect::from_min_max(egui::pos2(x(*k), rect.top() + 4.0), egui::pos2(x(s.start), rect.bottom() - 10.0));
                    p.rect_filled(r, 0.0, pal.pick_rgba([70, 140, 255, 60], [60, 130, 240, 55]));
                }
                let r = egui::Rect::from_min_max(egui::pos2(x(s.start), rect.top() + 4.0), egui::pos2(x(s.end).max(x(s.start) + 2.0), rect.bottom() - 10.0));
                p.rect_filled(r, 2.0, pal.pick_rgba([70, 140, 255, 160], [60, 130, 240, 140]));
            }
            if let Some(t) = d.pending_in {
                p.line_segment([egui::pos2(x(t), rect.top()), egui::pos2(x(t), rect.bottom())], egui::Stroke::new(2.0, pal.ok()));
            }
            p.line_segment([egui::pos2(x(pos), rect.top()), egui::pos2(x(pos), rect.bottom())], egui::Stroke::new(2.0, pal.gray(255)));
            if let Some(pp) = resp.interact_pointer_pos() {
                if resp.clicked() || resp.dragged() {
                    seek_to = Some(((pp.x - rect.left()) / rect.width()) as f64 * dur);
                }
            }
            // 区間の一覧（開始・終了の時刻を直接入力できる）
            let total: f64 = d.segments.iter().zip(&snaps).map(|(s, k)| s.end - k).sum();
            ui.horizontal(|ui| {
                ui.label(tf!("区間 {} 個 (合計 {})", d.segments.len(), fmt_time(total))).on_hover_text(tr!("書き出す長さの合計 (開始点の前のキーフレームから切り出す分も入れています)"));
                // 区間と開始点の取り消し・やり直し (ツールボックスは幅が足りないので、区間の見出しの横に)
                ui.spacing_mut().item_spacing.x = 2.0;
                let (can_undo, can_redo) = (!self.hist.undo.is_empty(), !self.hist.redo.is_empty());
                if ui.add_enabled_ui(can_undo, |ui| icons::button(ui, Icon::Undo, false, tr!("元に戻す (Ctrl+Z)\n区間と開始点の変更を取り消す"))).inner.clicked() {
                    self.hist.step(d, false);
                }
                if ui.add_enabled_ui(can_redo, |ui| icons::button(ui, Icon::Redo, false, tr!("やり直し (Ctrl+Y)"))).inner.clicked() {
                    self.hist.step(d, true);
                }
            });
            egui::ScrollArea::vertical().max_height(78.0).auto_shrink([false, true]).show(ui, |ui| {
                let (dur, fps) = (d.duration, d.ticks());
                let mut remove_seg = None;
                ui.horizontal_wrapped(|ui| {
                    for (i, s) in d.segments.iter_mut().enumerate() {
                        egui::Frame::group(ui.style()).inner_margin(egui::Margin::symmetric(6, 2)).show(ui, |ui| {
                            ui.horizontal(|ui| {
                                if ui.small_button(format!("{}", i + 1)).on_hover_text(tr!("この区間の開始へ移動")).clicked() {
                                    seek_to = Some(s.start);
                                }
                                let a = time_edit(ui, &mut s.start, dur, fps, sound_only);
                                if let Some(k) = snaps.get(i).filter(|k| s.start - **k > 0.5 / fps) {
                                    ui.label(egui::RichText::new(tf!("(実際 {})", fmt_time(*k))).small().weak()).on_hover_text(tr!("無劣化で切れるのはキーフレームからなので、書き出すファイルはこの位置から始まります"));
                                }
                                ui.label("-");
                                let b = time_edit(ui, &mut s.end, dur, fps, sound_only);
                                // 開始と終了が入れ替わらないように
                                if a.changed() && s.start >= s.end {
                                    s.end = (s.start + 1.0 / fps).min(dur);
                                    s.start = s.start.min(s.end - 1.0 / fps);
                                }
                                if b.changed() && s.end <= s.start {
                                    s.start = (s.end - 1.0 / fps).max(0.0);
                                    s.end = s.end.max(s.start + 1.0 / fps);
                                }
                                if a.dragged() || a.changed() {
                                    seek_to = Some(s.start);
                                } else if b.dragged() || b.changed() {
                                    // 終わりの時刻は「入らない最初のコマの頭」なので、入る最後のコマを見せる
                                    seek_to = Some((s.end - 1.0 / fps).max(s.start));
                                }
                                if ui.small_button(icons::atom_sized(Icon::Close, 10.0, None)).on_hover_text(tr!("この区間を削除")).clicked() {
                                    remove_seg = Some(i);
                                }
                            });
                        });
                    }
                    if d.segments.is_empty() {
                        ui.label(egui::RichText::new(tr!("開始点 (I) と終了点 (O) で、切り出す区間を追加してください")).weak());
                    }
                });
                if let Some(i) = remove_seg {
                    d.segments.remove(i);
                }
            });
            // 書き出しの進み具合
            if let Some(job) = &self.export {
                let pr = job.progress.lock().unwrap().clone();
                let total = pr.ends.last().copied().unwrap_or(0.0);
                let frac = if pr.joining { pr.joined as f32 } else if total > 0.0 { (pr.done / total).clamp(0.0, 1.0) as f32 } else { 0.0 };
                ui.horizontal(|ui| {
                    let text = if frac > 0.9999 {
                        // 写し終えて、ディスクまで書き終えるのを待っている
                        tr!("仕上げ中...").to_string()
                    } else if pr.joining {
                        format!("{}  {:.0}%", tr!("結合中..."), frac * 100.0)
                    } else {
                        let el = job.started.elapsed().as_secs_f64();
                        let mut eta = job.eta.lock().unwrap();
                        eta.update("", el, pr.done, total);
                        let rest = eta.left(el).map_or_else(String::new, |l| tf!("、残り約 {}", lemonteavideo_media::eta::about(l)));
                        let part = pr.ends.iter().filter(|e| pr.done >= **e - 1e-6).count() + 1;
                        tf!("書き出し中 {}/{}  {:.0}%{rest}", part.min(pr.ends.len()), pr.ends.len(), frac * 100.0)
                    };
                    ui.add(egui::ProgressBar::new(frac).text(text).desired_width(ui.available_width() - 80.0).animate(true));
                    if ui.button(tr!("中止")).clicked() {
                        job.cancel.store(true, Ordering::Relaxed);
                    }
                });
                if self.drop_refused.is_some_and(|t| t.elapsed().as_secs() < 6) {
                    ui.colored_label(ui.visuals().warn_fg_color, tr!("書き出しが終わるまで、動画は開けません"));
                }
                ctx.request_repaint_after(std::time::Duration::from_millis(100));
            } else {
                ui.label(egui::RichText::new(&self.message).small());
            }
            ui.label(egui::RichText::new(if sound_only { tr!("Space 再生/停止 ・ J 巻き戻し ・ K 停止 ・ L 再生 ・ I 開始点 ・ O 終了点 ・ Delete 最後の区間を削除 ・ Ctrl+Z 元に戻す ・ Ctrl+Y やり直し ・ ←→ 0.01 秒 (Shift で 1 秒) ・ Home / End 先頭 / 末尾") } else { tr!("Space 再生/停止 ・ J 巻き戻し ・ K 停止 ・ L 再生 ・ I 開始点 ・ O 終了点 ・ Delete 最後の区間を削除 ・ Ctrl+Z 元に戻す ・ Ctrl+Y やり直し ・ [ ] キーフレーム移動 ・ ←→ フレーム (Shift で 1 秒) ・ Home / End 先頭 / 末尾") }).small().weak());
        });
        let mut view_px: Option<(f32, f32)> = None;
        let mut dotted = false;
        egui::CentralPanel::default().show(root, |ui| {
            if let Some(mut v) = d.sound.take() {
                seek_to = v.show(ui, d, pos).or(seek_to);
                d.sound = Some(v);
                return;
            }
            let avail = ui.available_rect_before_wrap();
            let ppp = ui.ctx().pixels_per_point();
            // メタデータを付けると選んだ種類、選んでいなければ元のメタデータの種類で見回す
            let vr = self.vr.unwrap_or_else(|| d.main.get(d.cur).map_or(Vr::Flat, |s| s.vr));
            let look = self.look.active(vr);
            // ドットバイドット: 動画の 1 画素をモニターの 1 画素に
            let video = d.main.get(d.cur).and_then(|s| s.src_size).filter(|_| self.dots_on && !look);
            let free = self.dots_free.then(|| ui.input(|i| i.max_texture_side));
            let whole = video.map(|v| lemonteavideo_ui::dots::Dots::size(v, free));
            // 再生で読む長い辺: 流せる大きさまで (ドットバイドットで制限をなくしてあれば、動画の大きさのまま)
            let play = free.filter(|_| whole.is_some()).map_or(still::PLAY_W, lemonteavideo_ui::dots::play_side);
            dotted = whole.is_some();
            // 見回す表示は絵の一部を広げて見るので、その分だけ大きく読む (縦は横に合わせる)。再生は 60 fps で流せる大きさまで
            let need = whole.map_or((self.look.need_width(vr, avail.size() * ppp) / 512.0).ceil() * 512.0, |w| w.0.0 as f32);
            let part = look || whole.is_some();
            view_px = Some(if let Some(((w, h), _)) = whole {
                // (縦と横の動画を結合した境目で開き直さないように、長い辺だけで決める)
                let side = play.min(w.max(h) as f32);
                (side, side)
            } else if look {
                (need.min(still::PLAY_W), f32::INFINITY)
            } else {
                (avail.width() * ppp, avail.height() * ppp)
            });
            let fine = d.main.get(d.cur).filter(|_| part && !d.playing && !d.showing_proxy()).and_then(|s| {
                let (w, h) = s.src_size?;
                let w = w.min(need as u32).min(ui.input(|i| i.max_texture_side) as u32);
                (if look { w } else { w.max(h) } as f32 > play).then(|| still::Key { path: s.path.clone(), t: d.paused_pos - d.offsets[d.cur], size: (w, h) })
            });
            let fine = self.still.get(ui.ctx(), fine);
            // 映像の外の帯: テーマに合わせる (ダークは黒に近く、ライトは白に近く)
            ui.painter().rect_filled(avail, 0.0, Pal::of(ui).gray(20));
            if let Some((size, _)) = whole {
                self.dots.hands(ui, avail, size);
                ui.set_clip_rect(avail.intersect(ui.clip_rect()));
            }
            if let Some(t) = fine.as_ref().or(d.texture.as_ref()) {
                let [w, h] = t.resolution();
                let aspect = w as f32 / h as f32;
                let ww = avail.width().min(avail.height() * aspect);
                let r = match whole {
                    _ if look => avail,
                    Some((size, _)) => self.dots.place(avail, size, ppp),
                    None => egui::Rect::from_center_size(avail.center(), egui::vec2(ww, ww / aspect)),
                };
                let seen = r.intersect(avail);
                lemonteavideo_ui::paint_checker(ui, r);
                if look {
                    self.look.show(ui, r, vr, Some((t.id(), [w, h])));
                } else {
                    ui.painter().image(t.id(), r, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), egui::Color32::WHITE);
                }
                // 「プロキシ」の印: 表示中の映像をプロキシで読んでいるときだけ（プロキシ ON、元素材が見つからない）。
                // 元素材で表示しているときは何も出さない。結合したファイルは今のファイルに合わせる
                if d.texture_proxy {
                    let painter = ui.painter();
                    let galley = painter.layout_no_wrap(tr!("プロキシ").into(), egui::FontId::proportional(13.0), egui::Color32::WHITE);
                    let badge = egui::Rect::from_min_size(seen.left_top() + egui::vec2(8.0, 8.0), galley.size() + egui::vec2(16.0, 6.0));
                    painter.rect_filled(badge, 4.0, egui::Color32::from_rgba_unmultiplied(30, 100, 190, 220));
                    painter.galley(badge.min + egui::vec2(8.0, 3.0), galley, egui::Color32::WHITE);
                    ui.interact(badge, egui::Id::unique("proxy-badge"), egui::Sense::hover()).on_hover_text(d.proxy_tip());
                }
                if let (Some(v), Some((size, by))) = (video, whole) {
                    // 大きな動画は、再生中だけ粗く読む (`still`)
                    let rough = !d.texture_proxy && (w as u32) < size.0;
                    let mut note = if rough && by == 1 { tr!("再生中は、なめらかに動くように粗く表示しています。止めると、動画の画素のとおりに表示します") } else { "" }.to_string();
                    let more = lemonteavideo_ui::dots::hint(by, rough, free.is_some());
                    if !more.is_empty() {
                        note = format!("{note}\n{more}").trim_start().to_string();
                    }
                    lemonteavideo_ui::dots::badge(ui, seen, v, by, vr.is_vr(), &note);
                }
            } else if d.main[d.cur].src_size.is_none() {
                ui.painter().text(avail.center(), egui::Align2::CENTER_CENTER, tr!("映像のないファイルです"), egui::FontId::proportional(16.0), egui::Color32::GRAY);
            }
            // 映像を開けない・途中で読めなくなった理由
            let err = d.video_error.clone().or_else(|| d.stream.as_ref().and_then(|s| s.shared.0.lock().unwrap().error.clone()));
            if let Some(e) = err {
                let g = ui.painter().layout(tf!("映像を表示できません: {e}"), egui::FontId::proportional(14.0), Pal::of(ui).warn(), (avail.width() - 40.0).max(100.0));
                let r = egui::Rect::from_center_size(avail.center(), g.size()).expand(8.0);
                ui.painter().rect_filled(r, 4.0, Pal::of(ui).gray(30));
                ui.painter().galley(r.min + egui::vec2(8.0, 8.0), g, egui::Color32::WHITE);
            }
            if vr.is_vr() {
                self.look.choice(ui, avail, vr, None);
            }
        });
        // 表示する大きさに合わせて読み込みの大きさを変える（元素材の画質を粗くしない）
        // ドットバイドットの間は、プロキシを使わない (やめたら元に戻す)。大きさも一緒に変わるので、先に入れて、開き直すのを 1 回にする
        if let Some(v) = view_px {
            d.view_px = v;
        }
        let on = self.no_proxy.update(dotted, d.use_proxy);
        d.set_use_proxy(on);
        if let Some((w, h)) = view_px {
            d.fit_view(w, h);
        }
        if keep_changed {
            d.update_gains();
        }
        if toggle {
            let p = !d.playing;
            d.set_playing(p);
        }
        if let Some(t) = key_to {
            d.seek_exact(t);
        }
        if let Some(t) = seek_to {
            d.seek(t);
        }
        // 区間・開始点が変わっていたら、取り消せるように前の状態を積む
        let pointer_down = ctx.input(|i| i.pointer.any_down());
        self.hist.observe(&d.segments, d.pending_in, pointer_down);
        // 止めている間は描き直さない（映像のフレームは出来たときにデコードのスレッドから描き直しを頼む）。
        // 頼み忘れがあっても止まったままにならないよう、1 秒ごとには描き直す
        if d.playing {
            ctx.request_repaint();
        } else {
            ctx.request_repaint_after(std::time::Duration::from_secs(1));
        }
        if remove != (None, None) {
            self.remove_source(remove.0, remove.1);
        }
        if open_other && !busy {
            if let Some(f) = pick_files() {
                self.request_open(f);
            }
        }
        if let Some(m) = export {
            self.start_export(m, None);
        }
    }
}

/// 音声エンジンのトラックごとに、鳴らすかどうか（`audio_tracks` は main / extras の順に音声ストリームごとのトラック番号）。
/// 前後に結合したファイルは、1 つ目のファイルの選択を同じ番目の音声に使う
fn audio_gains(main: &[Source], extras: &[Source], audio_tracks: &[Vec<usize>]) -> Vec<(usize, bool)> {
    let main_keep = main.first().map(|s| s.audio_keep()).unwrap_or_default();
    let keeps = main.iter().map(|_| main_keep.clone()).chain(extras.iter().map(|e| e.audio_keep()));
    audio_tracks.iter().zip(keeps).flat_map(|(ts, keep)| ts.iter().enumerate().map(move |(k, t)| (*t, keep.get(k).copied().unwrap_or(false)))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn st(index: usize, kind: StreamKind) -> cut::StreamInfo {
        cut::StreamInfo { index, kind, ..Default::default() }
    }

    /// 映像 1 本 + 音声 n 本のファイル（ファイルは読まない）
    fn source(name: &str, audios: usize, proxy_audio: Vec<usize>) -> Source {
        let streams: Vec<_> = std::iter::once(st(0, StreamKind::Video)).chain((0..audios).map(|k| st(k + 1, StreamKind::Audio))).collect();
        Source {
            path: PathBuf::from(format!("{name}.mov")),
            duration: 10.0,
            fps: 30.0,
            keyframes: vec![],
            unsure: false,
            starts: Default::default(),
            proxy: (!proxy_audio.is_empty()).then(|| PathBuf::from(format!("Proxies/{name}_Proxy.mov"))),
            missing: false,
            src_size: Some((1920, 1080)),
            keep: vec![true; streams.len()],
            streams,
            vr: Vr::Flat,
            proxy_audio,
        }
    }

    /// 音声が複数あるファイルは、音声ストリームごとに鳴らす。プロキシ ON ならプロキシの同じ番目から、無い番目は元素材から。
    /// プロキシ OFF なら元素材から（元素材が無ければプロキシ）
    #[test]
    fn audio_sources_per_stream() {
        let s = source("a", 2, vec![]);
        assert_eq!(s.audio_srcs(true), vec![(PathBuf::from("a.mov"), 1), (PathBuf::from("a.mov"), 2)]);
        let mut s = source("b", 2, vec![1, 2]);
        assert_eq!(s.audio_srcs(true), vec![(PathBuf::from("Proxies/b_Proxy.mov"), 1), (PathBuf::from("Proxies/b_Proxy.mov"), 2)]);
        assert_eq!(s.audio_srcs(false), vec![(PathBuf::from("b.mov"), 1), (PathBuf::from("b.mov"), 2)]);
        s.missing = true;
        assert_eq!(s.audio_srcs(false), s.audio_srcs(true));
        // 音声が 1 本だけの古いプロキシ: 2 本目は元素材から
        let s = source("c", 2, vec![1]);
        assert_eq!(s.audio_srcs(true), vec![(PathBuf::from("Proxies/c_Proxy.mov"), 1), (PathBuf::from("c.mov"), 2)]);
        assert!(source("d", 0, vec![]).audio_srcs(true).is_empty());
    }

    /// 時刻の欄に「+10」と入れて確定すると、10 秒だけ進む（確定のあとのフレームでも、もう一度は足さない）
    #[test]
    fn relative_times_are_added_once() {
        let ctx = egui::Context::default();
        let mut v = 60.0;
        let mut at = egui::Rect::NOTHING;
        let mut frame = |events: Vec<egui::Event>, v: &mut f64| {
            let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(400.0, 200.0))), events, ..Default::default() };
            ctx.run_ui(input, |ui| at = time_edit(ui, v, 600.0, 30.0, false).rect).textures_delta.clear();
            at.center()
        };
        let c = frame(vec![], &mut v);
        let button = |pressed| egui::Event::PointerButton { pos: c, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
        frame(vec![egui::Event::PointerMoved(c)], &mut v);
        frame(vec![button(true)], &mut v);
        frame(vec![button(false)], &mut v);
        frame(vec![], &mut v);
        let all = egui::Modifiers { ctrl: true, command: true, ..Default::default() };
        frame(vec![egui::Event::Key { key: egui::Key::A, physical_key: None, pressed: true, repeat: false, modifiers: all }], &mut v);
        frame(vec![egui::Event::Text("+10".into())], &mut v);
        frame(vec![egui::Event::Key { key: egui::Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE }], &mut v);
        for _ in 0..5 {
            frame(vec![], &mut v);
        }
        assert_eq!(v, 70.0);
    }

    /// 前後に結合したファイルでは、残すトラックを「一覧の何番目か」で選ぶ（タイムコードの位置が違うと、番号がずれる）。終わりは、見えているコマまで
    #[test]
    fn joined_files_keep_their_own_track_numbers() {
        let a = source("a", 1, vec![]);
        let mut b = source("b", 1, vec![]);
        b.streams[1].index = 2;
        let p = export_plan(&[a, b], &[0.0, 10.0], &[], &[Segment { start: 5.0, end: 15.0 }]).unwrap();
        assert_eq!(p[0].iter().map(|i| i[0].maps.clone()).collect::<Vec<_>>(), [vec![0, 1], vec![0, 2]]);
    }

    /// 途中で終わる追加トラックは、なくなるのがいつも後ろのトラックからになる（結合で別のトラックに混ざらない）
    #[test]
    fn short_extra_tracks_go_last() {
        let mut m = source("m", 1, vec![]);
        m.duration = 100.0;
        let mut ex = [source("a", 1, vec![]), source("b", 1, vec![])];
        (ex[0].duration, ex[1].duration) = (30.0, 100.0);
        let names = |segs: &[Segment], m: &Source, ex: &[Source]| -> Vec<Vec<String>> {
            export_plan(std::slice::from_ref(m), &[0.0], ex, segs).unwrap().iter().map(|p| p[0].iter().map(|i| i.path.display().to_string()).collect()).collect()
        };
        let segs = [Segment { start: 10.0, end: 20.0 }, Segment { start: 40.0, end: 50.0 }];
        assert_eq!(names(&segs, &m, &ex), [vec!["m.mov", "b.mov", "a.mov"], vec!["m.mov", "b.mov"]]);
        // どれも終わらなければ並びはそのまま
        assert_eq!(names(&segs[..1], &m, &ex), [vec!["m.mov", "a.mov", "b.mov"]]);
        // 追加のトラックだけを残していても、終わっていないものがあれば書き出せる
        m.keep.fill(false);
        assert_eq!(names(&segs, &m, &ex), [vec!["b.mov", "a.mov"], vec!["b.mov"]]);
        ex[1].keep.fill(false);
        assert_eq!(names(&segs, &m, &ex), [vec!["a.mov"]]);
        assert!(export_plan(std::slice::from_ref(&m), &[0.0], &ex, &segs[1..]).is_err());
    }

    /// 結合したファイルを外すと、後ろの区間・開始点・位置が前に詰まる
    #[test]
    fn removing_a_file_shifts_segments() {
        let seg = |start: f64, end: f64| Segment { start, end };
        let mut k = Keep { segments: vec![seg(10.0, 20.0), seg(50.0, 70.0), seg(70.0, 80.0), seg(130.0, 140.0)], pending_in: Some(75.0), pos: 125.0 };
        // 60〜120 秒のファイルを外す
        k.cut_out(60.0, 60.0);
        assert_eq!(k.segments, [seg(10.0, 20.0), seg(50.0, 60.0), seg(70.0, 80.0)]);
        assert_eq!((k.pending_in, k.pos), (None, 65.0));
    }

    /// 鳴らす音声は「残す」と連動（音声ごと）。結合したファイルは 1 つ目の選択を使う
    #[test]
    fn audio_gains_follow_keep() {
        let mut m1 = source("m1", 2, vec![]);
        let m2 = source("m2", 3, vec![]);
        let mut ex = source("ex", 2, vec![]);
        m1.keep[2] = false; // 1 つ目の 2 本目の音声を外す
        ex.keep[1] = false; // トラックの 1 本目の音声を外す
        let tracks = vec![vec![0, 1], vec![2, 3, 4], vec![5, 6]];
        let g = audio_gains(&[m1, m2], &[ex], &tracks);
        assert_eq!(g, vec![(0, true), (1, false), (2, true), (3, false), (4, false), (5, false), (6, true)]);
    }

    /// 実際のファイル（testmedia/two_audio.mp4 があるときだけ）: 音声 2 本をそれぞれ読む
    #[test]
    fn load_two_audio_file() {
        let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../testmedia/two_audio.mp4");
        if !p.exists() || lemonteavideo_core::io::find_conventional_proxy(&p).is_some() {
            return;
        }
        let s = Source::load(&p).unwrap();
        assert_eq!(s.audio_srcs(true).iter().map(|(_, i)| *i).collect::<Vec<_>>(), vec![1, 2]);
        assert_eq!(s.audio_keep(), vec![true, true]);
    }

    #[test]
    fn last_frame_is_inside() {
        assert!((last_frame(10.0, 60.0) - 599.0 / 60.0).abs() < 1e-9);
        // 音声のほうが少し長いファイルなど、端がフレームの途中
        assert!((last_frame(10.005, 60.0) - 600.0 / 60.0).abs() < 1e-9);
        assert_eq!(last_frame(0.0, 60.0), 0.0);
    }

    #[test]
    fn history_undo_redo() {
        let mut h = History::default();
        let mut segs: Vec<Segment> = vec![];
        let mut pin: Option<f64> = None;
        h.observe(&segs, pin, false);
        // 開始点 → 終了点 (区間を追加)
        pin = Some(1.0);
        h.observe(&segs, pin, false);
        segs.push(Segment { start: 1.0, end: 2.0 });
        pin = None;
        h.observe(&segs, pin, false);
        // マウスを押している間の変更は、離すまで積まない
        segs[0].end = 2.5;
        h.observe(&segs, pin, true);
        segs[0].end = 3.0;
        h.observe(&segs, pin, true);
        h.observe(&segs, pin, false);
        assert_eq!(h.undo.len(), 3);
        assert!(h.step_state(&mut segs, &mut pin, false));
        assert_eq!(segs[0].end, 2.0);
        h.observe(&segs, pin, false);
        assert!(h.step_state(&mut segs, &mut pin, false));
        assert!(segs.is_empty() && pin == Some(1.0));
        assert!(h.step_state(&mut segs, &mut pin, true));
        assert_eq!(segs.len(), 1);
        // 新しく変えたら、やり直しは消える
        segs.clear();
        h.observe(&segs, pin, false);
        assert!(h.redo.is_empty());
        assert!(!h.step_state(&mut segs, &mut pin, true));
    }
}
