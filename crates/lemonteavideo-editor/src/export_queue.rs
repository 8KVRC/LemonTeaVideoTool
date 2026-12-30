//! 書き出しのキュー（独立した画面）: 書き出しの設定とプロジェクトの写しを 1 件 1 ファイルでキューのフォルダに置き、
//! キューの画面（動画編集を `--queue` で立ち上げたプロセス）が上から順に書き出す。
//!
//! - 動画編集の書き出しの画面の「キューに入れる」は、ここへ 1 件書いて、キューの画面が開いていなければ立ち上げる
//! - キューの画面は、プロジェクトファイルを読み込んでタイムラインを足すこともできる
//! - 置き場所は `%LOCALAPPDATA%\lemonteavideo\queue`（自己テストは環境変数 `LEMONTEAVIDEO_QUEUE_DIR`）。終了しても残る
//! - キューの画面が開いているかは、フォルダの `.lock` をほかから開けないように持っているかで調べる
//! - 履歴: 終わったもの (済み・失敗・中止) はキューの画面を閉じると履歴に移る (`history`。キューの一覧には出さない)。キューの一覧の ✕ も
//!   履歴に移すだけで、履歴の画面の ✕ でファイルを消す。動画編集の書き出しの画面から直接書き出したものも履歴に入れる (`direct`)

use lemonteavideo_core::{BitDepth, Chroma, Project};
use lemonteavideo_render::{sites, ExportReport, Progress};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// 書き出しの一時停止: 書き出しが進み具合を知らせるところ (`run` の `set`。映像はおよそ 1 秒ごと) で、再開か中止まで待つ。
/// 合成が止まるので、ffmpeg も入力を待って止まる。書き出しのあとのプラグインは、始まる前なら待つ (始まったものは止めない)
#[derive(Default)]
pub struct Pause {
    on: AtomicBool,
    /// 止めた時刻 (止めている間) と、それまでに止めていた長さの合計
    time: Mutex<(Option<Instant>, Duration)>,
}

impl Pause {
    pub fn set(&self, on: bool) {
        let mut t = self.time.lock().unwrap();
        if on {
            t.0.get_or_insert_with(Instant::now);
        } else if let Some(s) = t.0.take() {
            t.1 += s.elapsed();
        }
        self.on.store(on, Ordering::Relaxed);
    }

    pub fn is_on(&self) -> bool {
        self.on.load(Ordering::Relaxed)
    }

    /// 止めていた長さの合計 (今止めていれば、その分も)
    pub fn paused_for(&self) -> Duration {
        let t = self.time.lock().unwrap();
        t.1 + t.0.map(|s| s.elapsed()).unwrap_or_default()
    }

    /// 止めている間待つ (中止されたら待つのをやめる)
    pub fn wait(&self, cancel: &AtomicBool) {
        while self.is_on() && !cancel.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

/// 書き出しの中身（今の設定から決めたもの。ファイルに書ける形）
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct JobSettings {
    pub timeline_id: String,
    pub output: PathBuf,
    /// 素材を何で読むか ("cpu" / "auto" / "gpu")
    pub decode: String,
    /// GPU で合成するか
    pub use_gpu: bool,
    pub kind: JobKind,
    /// 書き出しのあとのプラグインに渡す情報
    pub timeline_name: String,
    pub duration: f64,
    pub width: u32,
    pub height: u32,
    pub frame_rate: f64,
    pub sample_rate: u32,
    pub channels: u32,
}

impl JobSettings {
    /// 書き出すファイル（アルファマットも出すときは、それも）
    fn files(&self) -> Vec<PathBuf> {
        let matte = matches!(&self.kind, JobKind::Normal { alpha, .. } if lemonteavideo_media::master::Alpha::by_id(alpha).is_ok_and(|a| a.is_matte()));
        [Some(self.output.clone()), matte.then(|| lemonteavideo_core::io::alpha_matte_path(&self.output))].into_iter().flatten().collect()
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum JobKind {
    /// 通常の画面の書き出し
    Normal {
        encoder_args: Vec<String>,
        range: Option<(f64, f64)>,
        size: Option<(u32, u32)>,
        use_proxy: bool,
        chroma: Option<Chroma>,
        bit_depth: Option<BitDepth>,
        chapters: bool,
        /// 音声だけ（GPU の装置を作らない）
        audio_only: bool,
        /// フレームレート（None ならタイムラインの設定。タイムラインより低い値だけ）
        #[serde(default)]
        frame_rate: Option<lemonteavideo_core::Rational>,
        /// HDR・広い色域のタイムラインを SDR にする（legacy）
        #[serde(default)]
        sdr: bool,
        /// 透過の書き出し方 (`master::Alpha::id`。空なら黒い背景)
        #[serde(default)]
        alpha: String,
    },
    /// 動画サイト向け（`sites::Options::parse` の形: 「サイト,premium,short,hq,noaudio」）
    Site { options: String },
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum JobState {
    #[default]
    Waiting,
    Done,
    Failed,
    Cancelled,
    /// 書き出す前にキューから外した (履歴だけにある)
    Removed,
}

impl JobState {
    pub fn label(self) -> &'static str {
        match self {
            JobState::Waiting => tr!("待ち"),
            JobState::Done => tr!("済み"),
            JobState::Failed => tr!("失敗"),
            JobState::Cancelled => tr!("中止" @ "状態"),
            JobState::Removed => tr!("外した"),
        }
    }
}

/// キューの 1 件（1 ファイル）
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct QueueJob {
    /// 一覧に出す名前（プロジェクト / タイムライン → ファイル (形式)）
    pub label: String,
    /// 元のプロジェクトファイル（書き出しのあとのプラグインに渡す。なくてもよい）
    pub project_path: Option<PathBuf>,
    /// 入れた時点のプロジェクト（.ltvproj の中身）
    pub project: String,
    pub settings: JobSettings,
    #[serde(default)]
    pub state: JobState,
    /// 結果の文
    #[serde(default)]
    pub message: String,
    /// 書き出せたが、注意がある (開けない音声があったなど)
    #[serde(default)]
    pub warned: bool,
    /// 履歴に移したもの (キューの一覧には出さず、履歴の画面に出す)
    #[serde(default)]
    pub history: bool,
    /// 動画編集の書き出しの画面から直接書き出したもの (キューを通らない。はじめから履歴)
    #[serde(default)]
    pub direct: bool,
    /// 終わった日時 (「2026-12-22 15:30」。終わっていなければ空)
    #[serde(default)]
    pub finished: String,
}

impl QueueJob {
    /// キューの一覧に出すもの (履歴に移していない)
    pub fn in_queue(&self) -> bool {
        !self.history
    }

    /// キューで書き出すのを待っているもの
    pub fn waiting(&self) -> bool {
        !self.history && self.state == JobState::Waiting
    }
}

/// 今の日時（「2026-12-22 15:30」）
pub fn now_label() -> String {
    let mut t: windows_sys::Win32::Foundation::SYSTEMTIME = unsafe { std::mem::zeroed() };
    // SAFETY: t は書き込める SYSTEMTIME
    unsafe { windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut t) };
    format!("{:04}-{:02}-{:02} {:02}:{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute)
}

/// 履歴を書くか (自己テストでは、キューのフォルダを `LEMONTEAVIDEO_QUEUE_DIR` で別にしたときだけ)
pub fn history_enabled() -> bool {
    std::env::var_os("LEMONTEAVIDEO_QUEUE_DIR").is_some() || !std::env::args().any(|a| a == "--autotest")
}

/// 終わったもの (済み・失敗・中止) を履歴に移す (キューの画面を閉じるとき・開いたとき)。移した数
pub fn archive_finished() -> usize {
    let mut n = 0;
    for (p, mut j) in list() {
        if j.in_queue() && j.state != JobState::Waiting {
            j.history = true;
            if write(&p, &j).is_ok() {
                n += 1;
            }
        }
    }
    n
}

/// 動画編集の書き出しの画面から直接書き出したものを履歴に入れる (`label` は一覧の名前。結果の文・状態とともに)
pub fn record_direct(mut job: QueueJob) -> Result<PathBuf, String> {
    job.history = true;
    job.direct = true;
    if job.finished.is_empty() {
        job.finished = now_label();
    }
    submit(&job)
}

pub fn decode_id(d: lemonteavideo_media::vram::DecodeMode) -> &'static str {
    use lemonteavideo_media::vram::DecodeMode::*;
    match d {
        Cpu => "cpu",
        Auto => "auto",
        Gpu => "gpu",
    }
}

fn decode_of(s: &str) -> lemonteavideo_media::vram::DecodeMode {
    use lemonteavideo_media::vram::DecodeMode::*;
    match s {
        "cpu" => Cpu,
        "gpu" => Gpu,
        _ => Auto,
    }
}

/// 書き出す（別のスレッドで呼ぶ）。進み具合は `progress`、書き出しのあとのプラグインの進み具合は `post`、`cancel` で止める、`pause` で一時停止する
/// 途中で落ちても（パニック）失敗として返す（返らないと、画面は「書き出し中」のまま、キューは止まったままになる）
pub fn run(
    project: &Project,
    project_path: Option<PathBuf>,
    s: &JobSettings,
    progress: &Arc<Mutex<Progress>>,
    post: &Arc<Mutex<Option<(String, f64)>>>,
    cancel: &Arc<AtomicBool>,
    pause: &Arc<Pause>,
) -> Result<ExportReport, String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run_inner(project, project_path, s, progress, post, cancel, pause))).unwrap_or_else(|p| {
        let why = p.downcast_ref::<String>().cloned().or_else(|| p.downcast_ref::<&str>().map(|x| x.to_string())).unwrap_or_default();
        Err(tf!("書き出しの途中で不具合が起きました: {why}"))
    })
}

fn run_inner(
    project: &Project,
    project_path: Option<PathBuf>,
    s: &JobSettings,
    progress: &Arc<Mutex<Progress>>,
    post: &Arc<Mutex<Option<(String, f64)>>>,
    cancel: &Arc<AtomicBool>,
    pause: &Arc<Pause>,
) -> Result<ExportReport, String> {
    let ffmpeg = lemonteavideo_media::builder::find_ffmpeg();
    let mut spec = lemonteavideo_render::ExportSpec {
        timeline_id: s.timeline_id.clone(),
        output: s.output.clone(),
        ffmpeg: ffmpeg.clone(),
        encoder_args: Vec::new(),
        range: None,
        size: None,
        use_proxy: false,
        decode: decode_of(&s.decode),
        cancel: Some(cancel.clone()),
        chroma: None,
        bit_depth: None,
        chapters: false,
        gpu: None,
        frame_rate: None,
        sdr: false,
        alpha: Default::default(),
    };
    let mut post_info = lemonteavideo_plugin::ltv::ExportInfo {
        output: s.output.clone(),
        ffmpeg: Some(ffmpeg),
        project: project_path,
        timeline_name: s.timeline_name.clone(),
        duration: s.duration,
        width: s.width,
        height: s.height,
        frame_rate: s.frame_rate,
        sample_rate: s.sample_rate,
        channels: s.channels,
    };
    let audio_only = matches!(s.kind, JobKind::Normal { audio_only: true, .. });
    let mut no_gpu = None;
    if s.use_gpu && !audio_only {
        match lemonteavideo_render::gpu::Gpu::headless() {
            Ok(g) => spec.gpu = Some(g),
            Err(e) => no_gpu = Some(format!("{e:#}")),
        }
    }
    let set = |p: &Progress| {
        *progress.lock().unwrap() = p.clone();
        pause.wait(cancel);
    };
    let r = match &s.kind {
        JobKind::Normal { encoder_args, range, size, use_proxy, chroma, bit_depth, chapters, frame_rate, sdr, alpha, .. } => {
            spec.alpha = lemonteavideo_media::master::Alpha::by_id(alpha).unwrap_or_default();
            spec.frame_rate = *frame_rate;
            spec.sdr = *sdr;
            spec.encoder_args = encoder_args.clone();
            spec.range = *range;
            spec.size = *size;
            spec.use_proxy = *use_proxy;
            spec.chroma = *chroma;
            spec.bit_depth = *bit_depth;
            spec.chapters = *chapters;
            lemonteavideo_render::export(project, &spec, set).map_err(|e| format!("{e:#}"))
        }
        JobKind::Site { options } => {
            let o = sites::Options::parse(options).ok_or_else(|| tf!("動画サイト向けの設定を読めません: {options}"))?;
            sites::export(project, &spec, &o, set)
                .map(|sr| {
                    let mut r = sr.report.clone();
                    let mut note = vec![sr.summary()];
                    note.extend(r.encoder_note.take());
                    r.encoder_note = Some(note.join(tr!("。")));
                    (post_info.width, post_info.height) = sr.plan.size;
                    r
                })
                .map_err(|e| format!("{e:#}"))
        }
    };
    let mut r = r?;
    if let Some(e) = no_gpu {
        r.compositor = tf!("CPU (GPU の装置を作れません: {e})");
    }
    // 書き出しのあとのプラグイン（書き出せたときだけ）
    pause.wait(cancel);
    if !cancel.load(Ordering::Relaxed) && !lemonteavideo_plugin::registry::catalog().config.post_export.is_empty() {
        let (outs, errs) = crate::plugin_ui::run_post_export(&post_info, post, cancel);
        let mut note = Vec::new();
        if !outs.is_empty() {
            note.push(tf!("書き出しのあとに作ったファイル: {}", outs.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(", ")));
        }
        if !errs.is_empty() {
            note.push(tf!("書き出しのあとの処理の失敗: {}", errs.join(" / ")));
        }
        if !note.is_empty() {
            r.encoder_note = Some(r.encoder_note.map(|n| tf!("{n}。")).unwrap_or_default() + &note.join(tr!("。")));
        }
    }
    Ok(r)
}

/// キューのフォルダ
pub fn dir() -> PathBuf {
    if let Some(d) = std::env::var_os("LEMONTEAVIDEO_QUEUE_DIR") {
        return PathBuf::from(d);
    }
    std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir).join("lemonteavideo").join("queue")
}

fn lock_path() -> PathBuf {
    dir().join(".lock")
}

/// ほかから開けないようにロックのファイルを開く（キューの画面が開いている間持つ）
fn open_lock() -> std::io::Result<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    std::fs::create_dir_all(dir())?;
    std::fs::OpenOptions::new().write(true).create(true).truncate(false).share_mode(0).open(lock_path())
}

/// キューの画面が開いているか
pub fn is_running() -> bool {
    open_lock().is_err() && lock_path().exists()
}

/// キューの画面を立ち上げる（開いていれば何もしない）
pub fn launch() -> Result<(), String> {
    if is_running() {
        return Ok(());
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    std::process::Command::new(exe).arg("--queue").spawn().map(|_| ()).map_err(|e| tf!("キューの画面を開けません: {e}"))
}

/// ファイルが変わったかを見る印（更新日時と大きさ）
type Stamp = (Option<std::time::SystemTime>, u64);

/// キューのフォルダのファイルと、その印（名前の順 = 入れた順）
fn files() -> Vec<(PathBuf, Stamp)> {
    let mut v: Vec<(PathBuf, Stamp)> = std::fs::read_dir(dir())
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
        .filter_map(|e| e.metadata().ok().map(|m| (e.path(), (m.modified().ok(), m.len()))))
        .collect();
    v.sort_by(|a, b| a.0.cmp(&b.0));
    v
}

/// 1 件を読む
pub fn read(path: &Path) -> Option<QueueJob> {
    std::fs::read_to_string(path).ok().and_then(|s| serde_json::from_str(&s).ok())
}

/// キューのファイル（名前の順 = 入れた順）
pub fn list() -> Vec<(PathBuf, QueueJob)> {
    files().into_iter().filter_map(|(p, _)| read(&p).map(|j| (p, j))).collect()
}

/// キューの画面の一覧。1 秒ごとに調べ、変わったファイルだけ読み直す。履歴のものはプロジェクトの写しを持たない
/// （1 件が数 MB になるので。`QueueJob::project` は空。使うときは `read` で読む）
#[derive(Default)]
pub struct Listing {
    seen: std::collections::HashMap<PathBuf, Stamp>,
}

impl Listing {
    /// `jobs` を今のフォルダに合わせる。変わっていないものは画面の側の状態のまま（状態を書けなかったものを、古い状態に戻さない）
    pub fn update(&mut self, jobs: &mut Vec<(PathBuf, QueueJob)>) {
        let now = files();
        jobs.retain(|(p, _)| now.iter().any(|(q, _)| q == p));
        self.seen.retain(|p, _| now.iter().any(|(q, _)| q == p));
        for (p, st) in now {
            if self.seen.get(&p) == Some(&st) {
                continue;
            }
            let Some(mut j) = read(&p) else { continue };
            if j.history {
                j.project = String::new();
            }
            self.seen.insert(p.clone(), st);
            match jobs.binary_search_by(|(q, _)| q.cmp(&p)) {
                Ok(i) => jobs[i].1 = j,
                Err(i) => jobs.insert(i, (p, j)),
            }
        }
    }
}

/// 待っているもの・書き出し中のものの保存先（同じ保存先に番号を付けるため）
pub fn taken_outputs() -> Vec<PathBuf> {
    /// 名前 → (更新日時と大きさ, 待っているものの保存先)。変わったファイルだけ読み直す
    static SEEN: Mutex<std::collections::BTreeMap<PathBuf, (Stamp, Vec<PathBuf>)>> = Mutex::new(std::collections::BTreeMap::new());
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    let files = files();
    seen.retain(|p, _| files.iter().any(|(q, _)| q == p));
    for (p, st) in files {
        if seen.get(&p).is_none_or(|(s, _)| *s != st) {
            let out = read(&p).filter(|j| j.waiting()).map(|j| j.settings.files()).unwrap_or_default();
            seen.insert(p, (st, out));
        }
    }
    seen.values().flat_map(|(_, o)| o.clone()).collect()
}

/// 1 件を書く（一時ファイルから置き換え）
pub fn write(path: &Path, job: &QueueJob) -> Result<(), String> {
    // 写しを持たない一覧のもの（`Listing`）で上書きすると、プロジェクトの写しが消える
    if job.project.is_empty() {
        return Err(tr!("キューに書けません: プロジェクトの写しがありません").into());
    }
    let tmp = path.with_extension("tmp");
    let s = serde_json::to_string(job).map_err(|e| e.to_string())?;
    std::fs::write(&tmp, s).and_then(|_| std::fs::rename(&tmp, path)).map_err(|e| tf!("キューに書けません: {e}"))
}

/// キューに 1 件入れる（入れた時刻の名前のファイル）。入れたファイルを返す
pub fn submit(job: &QueueJob) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir()).map_err(|e| tf!("キューのフォルダを作れません: {e}"))?;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_micros()).unwrap_or(0);
    let mut n = 0;
    let path = loop {
        let p = dir().join(format!("{now:020}-{n:02}.json"));
        if !p.exists() {
            break p;
        }
        n += 1;
    };
    write(&path, job)?;
    Ok(path)
}

/// 保存先 `want` が `taken` と同じなら「名前 (2)」のように番号を付ける。番号を付けたものが、もうあるファイルと同じなら、次の番号にする
/// （もとの名前については、書き出しの画面が「上書きします」と知らせている）
pub fn unique_output(want: &Path, taken: &[PathBuf]) -> PathBuf {
    // Windows のファイル名は、大文字と小文字を区別しない
    let key = |p: &Path| p.to_string_lossy().replace('/', "\\").to_lowercase();
    let taken: std::collections::HashSet<String> = taken.iter().map(|p| key(p)).collect();
    if !taken.contains(&key(want)) {
        return want.to_path_buf();
    }
    let stem = want.file_stem().map(|x| x.to_string_lossy().into_owned()).unwrap_or_default();
    let ext = want.extension().map(|x| x.to_string_lossy().into_owned());
    (2..100_000)
        .map(|n| {
            want.with_file_name(match &ext {
                Some(e) => format!("{stem} ({n}).{e}"),
                None => format!("{stem} ({n})"),
            })
        })
        .find(|p| !taken.contains(&key(p)) && !p.exists() && !lemonteavideo_core::io::alpha_matte_path(p).exists())
        .unwrap_or_else(|| want.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbering_and_roundtrip() {
        let a = PathBuf::from("C:/x/a.mov");
        assert_eq!(unique_output(&a, &[]), a);
        assert_eq!(unique_output(&a, &[a.clone()]), PathBuf::from("C:/x/a (2).mov"));
        assert_eq!(unique_output(&a, &[a.clone(), PathBuf::from("C:/x/a (2).mov")]), PathBuf::from("C:/x/a (3).mov"));
        // 大文字と小文字だけの違いも同じ。番号を付けた名前のファイルがもうあれば、上書きしない
        assert_eq!(unique_output(&a, &[PathBuf::from("c:\\X\\A.mov")]), PathBuf::from("C:/x/a (2).mov"));
        let dir = std::env::temp_dir().join(format!("ltv-queue-name-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("b (2).mov"), "前に書き出したもの").unwrap();
        assert_eq!(unique_output(&dir.join("b.mov"), &[dir.join("B.mov")]), dir.join("b (3).mov"));
        let _ = std::fs::remove_dir_all(&dir);
        let s = JobSettings {
            timeline_id: "s1".into(),
            output: a,
            decode: "auto".into(),
            use_gpu: true,
            kind: JobKind::Site { options: "niconico,premium,hq".into() },
            timeline_name: "t".into(),
            duration: 1.0,
            width: 1920,
            height: 1080,
            frame_rate: 30.0,
            sample_rate: 48000,
            channels: 2,
        };
        let j = QueueJob { label: "l".into(), project_path: None, project: "{}".into(), settings: s, state: JobState::Waiting, message: String::new(), warned: false, history: false, direct: false, finished: String::new() };
        let back: QueueJob = serde_json::from_str(&serde_json::to_string(&j).unwrap()).unwrap();
        assert!(matches!(back.settings.kind, JobKind::Site { ref options } if options == "niconico,premium,hq"));
        assert_eq!(back.state, JobState::Waiting);
        assert!(back.waiting() && back.in_queue());
        // 前の形 (履歴の項目がない) も読める
        let mut v: serde_json::Value = serde_json::to_value(&j).unwrap();
        for k in ["history", "direct", "finished"] {
            v.as_object_mut().unwrap().remove(k);
        }
        let old: QueueJob = serde_json::from_value(v).unwrap();
        assert!(old.in_queue() && !old.direct && old.finished.is_empty());
        // 1.0.0 で入れたもの (HDR を SDR にする項目がない) は、今までどおりに書き出す
        let kind: JobKind = serde_json::from_str(r#"{"kind":"normal","encoder_args":["-c:v","h264_nvenc"],"range":null,"size":[1920,1080],"use_proxy":false,"chroma":null,"bit_depth":null,"chapters":true,"audio_only":false,"frame_rate":null}"#).unwrap();
        assert!(matches!(&kind, JobKind::Normal { sdr: false, chapters: true, size: Some((1920, 1080)), alpha, .. } if alpha.is_empty()));
        // アルファマットも出すときは、ファイルが 2 つ
        let of = |alpha: &str| {
            let JobKind::Normal { encoder_args, range, size, use_proxy, chroma, bit_depth, chapters, audio_only, frame_rate, sdr, .. } = kind.clone() else { unreachable!() };
            let kind = JobKind::Normal { encoder_args, range, size, use_proxy, chroma, bit_depth, chapters, audio_only, frame_rate, sdr, alpha: alpha.into() };
            JobSettings { kind, output: "C:/x/a.mov".into(), ..j.settings.clone() }.files()
        };
        assert_eq!((of("").len(), of("inside").len(), of("matte")), (1, 1, vec![PathBuf::from("C:/x/a.mov"), PathBuf::from("C:/x/a.alpha.mov")]));
        let h = QueueJob { history: true, ..j };
        assert!(!h.waiting() && !h.in_queue());
        assert_eq!(now_label().len(), "2026-12-22 15:30".len());
    }

    /// 一覧: 履歴のものは写しを持たず、書けなかった状態は読み直しで戻らない
    #[test]
    fn listing_keeps_state_and_drops_projects() {
        let d = std::env::temp_dir().join(format!("ltv-queue-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        // SAFETY: ほかの試験は、この環境変数を使わない
        unsafe { std::env::set_var("LEMONTEAVIDEO_QUEUE_DIR", &d) };
        let s = JobSettings {
            timeline_id: "s1".into(),
            output: PathBuf::from("C:/x/a.mov"),
            decode: "auto".into(),
            use_gpu: false,
            kind: JobKind::Site { options: "youtube".into() },
            timeline_name: "t".into(),
            duration: 1.0,
            width: 1920,
            height: 1080,
            frame_rate: 30.0,
            sample_rate: 48000,
            channels: 2,
        };
        let j = QueueJob { label: "l".into(), project_path: None, project: "{}".into(), settings: s, state: JobState::Waiting, message: String::new(), warned: false, history: false, direct: false, finished: String::new() };
        let a = submit(&j).unwrap();
        let b = submit(&QueueJob { history: true, ..j.clone() }).unwrap();
        let (mut l, mut jobs) = (Listing::default(), Vec::new());
        l.update(&mut jobs);
        assert_eq!(jobs.iter().map(|x| x.0.clone()).collect::<Vec<_>>(), [a.clone(), b.clone()]);
        assert!(!jobs[0].1.project.is_empty() && jobs[1].1.project.is_empty());
        assert!(write(&b, &jobs[1].1).is_err() && read(&b).unwrap().project == "{}");
        assert_eq!(taken_outputs(), [PathBuf::from("C:/x/a.mov")]);
        jobs[0].1.state = JobState::Failed; // 書けなかったとき: 画面の側だけ変わっている
        l.update(&mut jobs);
        assert_eq!(jobs[0].1.state, JobState::Failed);
        std::fs::remove_file(&b).unwrap();
        l.update(&mut jobs);
        assert_eq!(jobs.len(), 1);
        std::fs::remove_file(&a).unwrap();
        let _ = std::fs::remove_dir(&d);
    }

    #[test]
    fn pause_waits_and_counts_time() {
        let p = Arc::new(Pause::default());
        let cancel = AtomicBool::new(false);
        p.wait(&cancel); // 止めていなければすぐ返る
        p.set(true);
        let p2 = p.clone();
        let t = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            p2.set(false);
        });
        let t0 = Instant::now();
        p.wait(&cancel);
        assert!(t0.elapsed() >= Duration::from_millis(250));
        t.join().unwrap();
        assert!(!p.is_on() && p.paused_for() >= Duration::from_millis(250));
        // 中止すると、止めていても待つのをやめる
        p.set(true);
        cancel.store(true, Ordering::Relaxed);
        p.wait(&cancel);
    }
}
