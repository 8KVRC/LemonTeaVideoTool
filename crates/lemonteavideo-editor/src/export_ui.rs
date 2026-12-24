//! 書き出しダイアログ: プリセット・解像度・範囲・出力先を選び、別スレッドで書き出す。
//! タイムラインの選択の右のボタンで「動画サイト向け」の画面 (サイトと最低限の項目を選ぶだけで、投稿の上限に収まるように書き出す。
//! `lemonteavideo_render::sites`) に切り替える。サイトの名前を出すのはその画面だけ。

use crate::export_queue::{self, JobKind, JobSettings, JobState, QueueJob};
use crate::state::Doc;
use eframe::egui::{self, RichText};
use lemonteavideo_ui::theme::Pal;
use lemonteavideo_media::coreaudio_aac as ca;
use lemonteavideo_render::custom;
use lemonteavideo_media::vram::DecodeMode;
use lemonteavideo_render::presets::{self, Backend, PRESETS};
use lemonteavideo_render::sites;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Size {
    Sequence,
    Uhd,
    Uhd8k,
    Fhd,
    /// 2560x1440
    Qhd,
    /// 1280x720
    Hd,
}

impl Size {
    /// プリセットの既定の大きさ（draft は 720。custom はタイムライン）
    fn default_for(p: Option<&presets::Preset>) -> Size {
        match p.and_then(|p| p.default_size) {
            Some((1280, 720)) => Size::Hd,
            _ => Size::Sequence,
        }
    }

    /// 呼び名の枠（16:9 の横長）
    fn class(self) -> Option<(u32, u32)> {
        match self {
            Size::Sequence => None,
            Size::Hd => Some((1280, 720)),
            Size::Fhd => Some((1920, 1080)),
            Size::Qhd => Some((2560, 1440)),
            Size::Uhd => Some((3840, 2160)),
            Size::Uhd8k => Some((7680, 4320)),
        }
    }

    /// 呼び名の枠にタイムライン（`seq`）の縦横比で収めた大きさ（`presets::fit_to_timeline`。縦長なら枠も縦）。
    /// タイムラインと同じ縦横比にするので、プレビューと同じ絵になる
    fn fit(self, seq: (u32, u32)) -> Option<(u32, u32)> {
        self.class().map(|c| presets::fit_to_timeline(c, seq))
    }

    /// タイムラインより大きくなるか（大きくはできないので選べない）
    fn larger_than(self, seq: (u32, u32)) -> bool {
        self.fit(seq).is_some_and(|(w, h)| w > seq.0 || h > seq.1)
    }

    /// 書き出す大きさ（None ならタイムラインの大きさ）。タイムラインより大きくなる呼び名は、タイムラインの大きさにする
    fn dims(self, seq: (u32, u32)) -> Option<(u32, u32)> {
        if self.larger_than(seq) { None } else { self.fit(seq) }
    }
}

/// 形式の一覧での「custom」の番号（PRESETS の後ろ）
const CUSTOM: usize = PRESETS.len();
const CUSTOM_ID: &str = "custom";
const CUSTOM_DESC: &str = nt!("ffmpeg のコンテナと映像・音声のエンコーダーから自由に選ぶ (上級者向け)");

/// 形式「custom」の設定（初期は MKV・AV1・PCM）
struct CustomFmt {
    /// コンテナ（ffmpeg の muxer の名前）と、その拡張子
    muxer: String,
    ext: String,
    /// 映像のエンコーダー（None なら AV1 の使えるもの。エンコーダーの確認が済んだら決める）
    video: Option<String>,
    video_args: String,
    audio: custom::Audio,
    audio_args: String,
    /// 一覧の絞り込み（コンテナ・映像・音声）
    filter: [String; 3],
}

impl Default for CustomFmt {
    fn default() -> Self {
        CustomFmt {
            muxer: custom::DEFAULT_MUXER.into(),
            ext: custom::DEFAULT_EXT.into(),
            video: None,
            video_args: custom::recommended_video_args(UNRESOLVED_AV1),
            audio: custom::Audio::TimelinePcm,
            audio_args: String::new(),
            filter: Default::default(),
        }
    }
}

/// 使える AV1 のエンコーダーが分かる前に使う名前（書き出しでは使えなければ同じ AV1 の使えるものに差し替わる）
const UNRESOLVED_AV1: &str = "av1_nvenc";

/// custom の組み合わせの確認
#[derive(Default)]
struct CheckState {
    /// 確かめた結果
    done: HashMap<String, Result<(), String>>,
    /// 今の組み合わせと、それに変わった時刻（打ち終わるのを待ってから確かめる）
    want: Option<(String, std::time::Instant)>,
    /// 確かめているところ（同時に 1 つだけ。書き出しと同じ大きさで符号化するので重い）
    running: bool,
    /// 使う ffmpeg を変えた回数（変える前に始めた確認の結果は使わない）
    generation: u64,
}
type Checks = Arc<Mutex<CheckState>>;

/// custom の引数が変わってから、確かめ始めるまでの時間
const CHECK_DELAY: std::time::Duration = std::time::Duration::from_millis(600);

/// ビットパーフェクトの音声の入れ方
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum BpCodec {
    /// 出力の形式 (コンテナ) に入れられるものを選ぶ (`bp_auto`)
    Auto,
    /// 素材と同じ深度の PCM
    Pcm,
    Flac,
    WavPack,
}

/// ビットパーフェクトの音声の入れ方 `c` を、出力の形式 (拡張子 `ext`) と素材の深度 `sample` で入れられるか
/// (`bitperfect::fix_encoder_args` と同じ決まり: MP4 は FLAC だけ、MOV は PCM だけ、WavPack は MKV / MKA / WV だけ、WebM はどれも入らない)
fn bp_fits(c: BpCodec, ext: &str, sample: lemonteavideo_media::pcm_reader::PcmSample) -> bool {
    let ext = ext.to_ascii_lowercase();
    match c {
        BpCodec::Auto => true,
        BpCodec::Pcm => !matches!(ext.as_str(), "mp4" | "m4v" | "webm" | "flac" | "wv"),
        BpCodec::Flac => sample.flac_ok() && !matches!(ext.as_str(), "mov" | "webm" | "wav" | "wv"),
        BpCodec::WavPack => sample.wavpack_ok() && lemonteavideo_render::bitperfect::wavpack_ext_ok(&ext),
    }
}

/// 自動のときの入れ方: 出力の形式に入れられるもののうち PCM → FLAC → WavPack の順 (圧縮しないものを先に)。
/// どれも入らない形式 (WebM・MP4 の 32-bit float など) では PCM (書き出す前に理由を出して止める)
fn bp_auto(ext: &str, sample: lemonteavideo_media::pcm_reader::PcmSample) -> BpCodec {
    [BpCodec::Pcm, BpCodec::Flac, BpCodec::WavPack].into_iter().find(|c| bp_fits(*c, ext, sample)).unwrap_or(BpCodec::Pcm)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Range {
    All,
    InOut,
}

struct Job {
    /// 書き出しのあとのプラグインの進み具合（説明, 0〜1。分からなければ負）
    post: Arc<Mutex<Option<(String, f64)>>>,
    progress: Arc<Mutex<lemonteavideo_render::Progress>>,
    cancel: Arc<AtomicBool>,
    pause: Arc<export_queue::Pause>,
    result: Arc<Mutex<Option<Result<lemonteavideo_render::ExportReport, String>>>>,
    output: PathBuf,
    started: Instant,
    /// 書き出しているタイムライン（書き出しの間、動画編集では編集できない）と、そのプロジェクト（`Doc::id`）
    timeline_id: String,
    doc_id: u64,
}

pub struct ExportUi {
    pub open: bool,
    /// GPU で合成するか（環境設定）。毎フレーム App が設定する。書き出しは画面の描画とは別の装置を書き出しのたびに作って使う
    /// （内蔵 GPU で、書き出しの 4K・8K の合成で装置が使えなくなっても、画面の描画を巻き込まずに CPU に切り替えられるように。
    /// UHD 630 で、画面と同じ装置で書き出すと画面の描画が止まって終了した）
    pub use_gpu: bool,
    preset: usize,
    size: Size,
    range: Range,
    split: u32,
    use_proxy: bool,
    /// 書き出しのときに動画の素材を何で読むか（既定は自動: GPU のメモリ (VRAM) の空きで素材ごとに GPU と CPU に振り分ける。
    /// 8K の素材が多いと GPU のデコーダーが GPU のメモリを使い切り、5760x4320 の書き出しが 69 分 → CPU で 32 分だった）
    decode: DecodeMode,
    /// この PC の GPU のメモリの状態（開いたときに別スレッドで調べる）: None は確認中、Some(None) は分からない
    vram: Arc<Mutex<Option<Option<lemonteavideo_media::vram::VramInfo>>>>,
    /// 色差の間引き（None ならタイムラインの設定）
    chroma: Option<lemonteavideo_core::Chroma>,
    /// ビット深度（None ならタイムラインの設定）
    bit_depth: Option<lemonteavideo_core::BitDepth>,
    /// フレームレート（None ならタイムラインの設定。タイムラインより高い値は選べない）
    frame_rate: Option<lemonteavideo_core::Rational>,
    output: String,
    job: Option<Job>,
    /// キューの画面の中の書き出しの画面（「書き出す」を出さず、「キューに入れる」だけ）
    pub queue_only: bool,
    /// 書き出すタイムライン（開いたときは編集中のタイムライン）
    timeline: Option<String>,
    /// 書き出すタイムラインが編集中のものと違うか（イン〜アウトを使わない）
    other_timeline: bool,
    /// 画面で変えた音量の仕上げ（`show` の終わりに入れる）
    pending_loudness: Option<(lemonteavideo_core::command::Command, String)>,
    /// 出力先にもうファイルがあるか（調べた名前と時刻。毎フレームは調べない）
    exists: Option<(String, Instant, bool)>,
    pub last_message: Option<String>,
    /// 映像のエンコーダーの種類
    backend: Backend,
    /// プリセットごとの、この PC で使えるエンコーダー（別スレッドで調べる。None なら確認中）
    avail: Arc<Mutex<Option<Vec<Vec<Backend>>>>>,
    avail_started: bool,
    /// ビットパーフェクトのタイムラインの音声の入れ方（素材と同じ深度の PCM・FLAC・WavPack）
    bp_codec: BpCodec,
    /// 音声のディザ（None は自動: 16 ビット以下の整数の PCM のときだけ掛ける、Some(true) 掛ける、Some(false) 掛けない）
    dither: Option<bool>,
    /// この PC の NVENC の数（GPU の名前から。別スレッドで調べる）: None は確認中、Some((数, GPU の名前))。数が None は分からない GPU
    nvenc: Arc<Mutex<Option<(Option<u32>, Option<String>)>>>,
    /// 音声の選択肢の番号（presets::audio_options）
    audio: usize,
    /// CoreAudio AAC のモード・ビットレート・品質（音声で CoreAudio AAC を選んだとき）
    aac: ca::Settings,
    /// 音声なし（映像だけを書き出す。通常の画面。動画サイト向けは `site.no_audio`）。音声だけの形式では効かない
    no_audio: bool,
    /// チャプターを埋め込む
    chapters: bool,
    /// ffmpeg の引数を直接指定する（上級者向け）
    custom: bool,
    custom_args: String,
    /// 記憶した書き出しのフォルダ（環境設定の export_dir。毎フレーム App が設定する）
    pub export_dir: String,
    /// 自己テスト用: 記憶したフォルダの代わりに使う（このときは記憶しない。設定ファイルに書かない）
    pub dir_override: Option<String>,
    /// 新しく記憶するフォルダ（空なら記憶を消す）。App が受け取って環境設定に保存する
    pub remember: Option<String>,
    /// 出力先の欄が既定のままなら、その値（タイムラインの名前・形式が変われば追いかける）
    auto: Option<String>,
    /// 開いている間の既定のフォルダと、記憶したフォルダかどうか（開くたびに決め直す）
    auto_dir: Option<(PathBuf, bool)>,
    was_open: bool,
    /// ユーザーのビデオフォルダ（最初に使うときに調べる）
    videos: Option<Option<PathBuf>>,
    /// プロキシ・色差を合わせ終えたプリセット（プリセットが変わったら draft_switch で合わせる）
    synced_preset: Option<usize>,
    /// draft にしたときに自動で変えた (前の値, 変えた値)。draft から離れるとき、手で変えていなければ前の値に戻す
    draft_auto: Option<(DraftOpts, DraftOpts)>,
    /// 形式「custom」の設定
    cf: CustomFmt,
    /// この ffmpeg で選べるコンテナ・エンコーダー（別スレッドで調べる。None なら確認中）
    caps: Arc<Mutex<Option<custom::Caps>>>,
    /// custom の組み合わせを実際に書き出して確かめた結果
    checks: Checks,
    /// タイムラインの音声の内部処理（毎フレーム合わせる。custom の「PCM (タイムラインに合わせる)」に使う）
    processing: lemonteavideo_core::AudioProcessing,
    /// 「動画サイト向け」の画面を出しているか（右上のボタンで通常の画面と切り替える）
    site_mode: bool,
    /// 動画サイト向けの画面で選んだもの（サイト・アカウント・ショート投稿・高音質・音声なし）
    site: sites::Options,
    /// 動画サイト向けの画面の「音声の詳細」を、初めて出すときに開いておくか（既定は畳む。自己テストの画面の確認用）
    pub site_audio_open: bool,
    /// ショート投稿を自動で合わせたときの (タイムライン, サイト, ショートに向くか)。変わったときだけ合わせ直す (その後は手で外せる)
    short_auto: Option<(String, sites::Site, bool)>,
}

/// draft で自動で合わせる設定: (プロキシから書き出す, 色差)
type DraftOpts = (bool, Option<lemonteavideo_core::Chroma>);

/// draft を選んだときの設定: プロキシから書き出すをオンに、色差が 4:2:0 でなければ (タイムラインの設定に任せていて
/// タイムラインが 4:2:0 でない場合も) 4:2:0 に。すでに 4:2:0 ならそのまま（「タイムライン (4:2:0)」は変えない）。
/// 4:2:0 はどのエンコーダー (NVENC / AMF / QSV / CPU) でも書き出せる
fn draft_opts(cur: DraftOpts, seq_chroma: lemonteavideo_core::Chroma) -> DraftOpts {
    let chroma = if cur.1.unwrap_or(seq_chroma) == lemonteavideo_core::Chroma::Yuv420 { cur.1 } else { Some(lemonteavideo_core::Chroma::Yuv420) };
    (true, chroma)
}

/// draft から離れるとき: draft が変えた値のままの項目だけ前の値に戻す（手で変えた項目はそのまま）
fn leave_draft_opts(cur: DraftOpts, before: DraftOpts, set: DraftOpts) -> DraftOpts {
    (if cur.0 == set.0 { before.0 } else { cur.0 }, if cur.1 == set.1 { before.1 } else { cur.1 })
}

/// 保存先のファイル名（一覧に出す）
fn file_name(output: &str) -> String {
    output.trim().rsplit(['\\', '/']).next().unwrap_or("").to_string()
}

impl Default for ExportUi {
    fn default() -> Self {
        ExportUi {
            open: false,
            use_gpu: false,
            preset: 0,
            size: Size::Sequence,
            range: Range::All,
            split: 0,
            use_proxy: false,
            decode: DecodeMode::default(),
            vram: Arc::default(),
            chroma: None,
            bit_depth: None,
            frame_rate: None,
            output: String::new(),
            job: None,
            queue_only: false,
            timeline: None,
            other_timeline: false,
            pending_loudness: None,
            exists: None,
            last_message: None,
            backend: Backend::Nvenc,
            avail: Arc::default(),
            avail_started: false,
            audio: 0,
            aac: ca::Settings::default(),
            bp_codec: BpCodec::Auto,
            dither: None,
            nvenc: Arc::default(),
            no_audio: false,
            chapters: true,
            custom: false,
            custom_args: String::new(),
            export_dir: String::new(),
            dir_override: None,
            remember: None,
            auto: None,
            auto_dir: None,
            was_open: false,
            videos: None,
            synced_preset: None,
            draft_auto: None,
            cf: CustomFmt::default(),
            caps: Arc::default(),
            checks: Arc::default(),
            processing: Default::default(),
            site_mode: false,
            site: sites::Options::default(),
            site_audio_open: false,
            short_auto: None,
        }
    }
}

impl ExportUi {
    /// プリセットを ID で選ぶ（自己テストの画面の確認用。custom も）
    pub fn select_preset(&mut self, id: &str) {
        if let Some(i) = PRESETS.iter().position(|p| p.id == id).or((id == CUSTOM_ID).then_some(CUSTOM)) {
            self.preset = i;
            self.audio = 0;
            self.size = Size::default_for(self.preset_ref());
        }
    }

    /// 選んでいるプリセット（custom なら None）
    fn preset_ref(&self) -> Option<&'static presets::Preset> {
        PRESETS.get(self.preset)
    }

    fn is_custom(&self) -> bool {
        self.preset == CUSTOM
    }

    /// 音声だけを書き出す形式か（WAV (音声のみ)。引数を直接指定したときは -vn があって映像のエンコーダーがないもの）
    fn audio_only(&self) -> bool {
        if self.custom {
            return presets::args_audio_only(&presets::split_args(&self.custom_args));
        }
        self.preset_ref().is_some_and(presets::is_audio_only)
    }

    /// 「音声なし」が効いているか（音声だけの形式では選べないので効かない）
    fn silent(&self) -> bool {
        self.no_audio && !self.audio_only()
    }

    /// 「音声なし」を選ぶ（自己テストの画面の確認用。通常の画面。動画サイト向けは `select_site` の noaudio）
    pub fn set_no_audio(&mut self, on: bool) {
        self.no_audio = on;
    }

    fn preset_id(i: usize) -> &'static str {
        PRESETS.get(i).map(|p| p.id).unwrap_or(CUSTOM_ID)
    }

    /// 出力の拡張子（custom はコンテナの拡張子）
    /// 出力のファイル名の拡張子（小文字）
    fn output_ext(&self) -> String {
        std::path::Path::new(self.output.trim()).extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase()
    }

    fn extension(&self) -> &str {
        if self.site_mode {
            return SITE_EXT;
        }
        match self.preset_ref() {
            Some(p) => p.extension,
            None => &self.cf.ext,
        }
    }

    /// custom の映像・コンテナ・音声を決める（自己テストの確認用）。「コンテナ,映像,音声」で、空の項目は変えない。
    /// 音声は pcm (タイムラインに合わせる)・none (なし)・エンコーダーの名前
    pub fn select_custom(&mut self, spec: &str) {
        let mut it = spec.split(',').map(str::trim);
        if let Some(m) = it.next().filter(|m| !m.is_empty()) {
            self.cf.muxer = m.to_string();
            self.cf.ext = String::new();
        }
        if let Some(v) = it.next().filter(|v| !v.is_empty()) {
            self.cf.video = Some(v.to_string());
            self.cf.video_args = custom::recommended_video_args(v);
        }
        if let Some(a) = it.next().filter(|a| !a.is_empty()) {
            self.no_audio |= a == "none";
            self.cf.audio = match a {
                "pcm" | "none" => custom::Audio::TimelinePcm,
                e => custom::Audio::Encoder(e.to_string()),
            };
            self.cf.audio_args = match &self.cf.audio {
                custom::Audio::Encoder(e) => custom::recommended_audio_args(e).to_string(),
                _ => String::new(),
            };
        }
    }

    /// CoreAudio AAC の設定を ffmpeg の引数の書き方で決める（自己テストの画面の確認用。読めなければ変えない）
    pub fn set_aac_args(&mut self, a: &str) {
        if let Ok(s) = ca::Settings::from_args(&presets::split_args(a), None) {
            self.aac = s;
        }
    }

    /// 映像のエンコーダーを名前（libaom-av1 など）で選ぶ（自己テストの画面の確認用。今のプリセットで選べなければ変えない）
    /// 自己テスト用: 書き出しのフレームレート（"30"・"30000/1001"。タイムラインより高い値は画面で戻る）
    pub fn select_fps(&mut self, fps: &str) {
        self.frame_rate = fps.parse().ok();
    }

    pub fn select_encoder(&mut self, enc: &str) {
        let Some(p) = self.preset_ref() else {
            self.select_custom(&format!(",{enc},"));
            return;
        };
        if let Some(b) = presets::backends(p).into_iter().find(|b| presets::encoder_name(p, *b) == enc) {
            self.backend = b;
        }
    }

    /// 開いたときの画面を選ぶ（環境設定の「書き出しの画面を開いたとき」。`site` なら動画サイト向け、でなければ通常）
    pub fn set_site_mode(&mut self, site: bool) {
        if self.site_mode != site {
            self.site_mode = site;
            self.set_output_extension();
        }
    }

    /// 動画サイト向けの画面にして、サイトなどを選ぶ（自己テストの画面の確認用。「サイト,premium,short,hq,noaudio」。読めなければ変えない）
    pub fn select_site(&mut self, spec: &str) {
        if let Some(o) = sites::Options::parse(spec) {
            self.site_mode = true;
            self.site = o;
            self.set_output_extension();
        }
    }

    /// 出力先を決める（自己テストの画面の確認用）
    pub fn set_output(&mut self, p: &str) {
        self.output = p.to_string();
    }

    /// プリセットが変わったら、draft なら「プロキシから書き出す」をオン・色差を 4:2:0 に合わせる。
    /// 選んだときに一度だけ合わせるので、その後に手で戻してもよい。draft から離れるときは、draft が変えたままの項目を前に戻す
    fn sync_preset(&mut self, seq_chroma: lemonteavideo_core::Chroma) {
        if self.synced_preset == Some(self.preset) {
            return;
        }
        let cur = (self.use_proxy, self.chroma);
        let next = if Self::preset_id(self.preset) == "draft" {
            let set = draft_opts(cur, seq_chroma);
            // 別のプリセットを経ずに draft を選び直したときは、最初の前の値を残す
            let before = match self.draft_auto {
                Some((b, _)) if self.synced_preset.is_some_and(|i| Self::preset_id(i) == "draft") => b,
                _ => cur,
            };
            self.draft_auto = Some((before, set));
            set
        } else {
            match self.draft_auto.take() {
                Some((before, set)) => leave_draft_opts(cur, before, set),
                None => cur,
            }
        };
        (self.use_proxy, self.chroma) = next;
        self.synced_preset = Some(self.preset);
    }

    /// 書き出し中のタイムライン（動画編集の「書き出す」の間だけ）
    /// 開いているプロジェクト（`doc_id`）のものだけ（書き出しは写しを使うので、別のプロジェクトを開いても続く）
    pub fn exporting_timeline(&self, doc_id: u64) -> Option<String> {
        self.job.as_ref().filter(|j| j.doc_id == doc_id).map(|j| j.timeline_id.clone())
    }

    pub fn busy(&self) -> bool {
        self.job.is_some()
    }

    /// 書き出し中なら中止する (途中のファイルは書き出しのスレッドが消す)
    pub fn cancel(&self) {
        if let Some(j) = &self.job {
            j.cancel.store(true, Ordering::Relaxed);
        }
    }

    /// 今の設定でのエンコーダー引数（「音声なし」なら音声の設定を外して `-an`）
    fn encoder_args(&self) -> Vec<String> {
        self.args_with(!self.silent())
    }

    /// 今の設定でのエンコーダー引数。`audio` が false なら音声なし
    fn args_with(&self, audio: bool) -> Vec<String> {
        let mut a = if self.custom { presets::split_args(&self.custom_args) } else { self.setting_args(audio) };
        if !audio {
            presets::drop_audio(&mut a);
        }
        a
    }

    /// 画面の欄で選んだ設定の引数（引数を直接指定しているときも、欄のほう）
    fn setting_args(&self, audio: bool) -> Vec<String> {
        let Some(p) = self.preset_ref() else { return self.custom_format_args(audio) };
        let opts = presets::audio_options_for(p, self.processing);
        let (_, ac, extra) = opts.get(self.audio).copied().unwrap_or(opts[0]);
        // CoreAudio AAC: 画面で選んだモード・ビットレート・品質（既定なら -b:a 320k だけで、前と同じ）
        let aac_extra = (ac == "aac_at").then(|| self.aac.to_args());
        let aac_extra: Option<Vec<&str>> = aac_extra.as_ref().map(|v| v.iter().map(|x| x.as_str()).collect());
        presets::build_with(p, self.backend, (self.split > 0).then_some(self.split), Some(ac), aac_extra.as_deref().unwrap_or(extra))
    }

    /// 形式「custom」の引数（コンテナ・映像・音声のエンコーダーと、それぞれの引数）。`with_audio` が false なら音声なし
    fn custom_format_args(&self, with_audio: bool) -> Vec<String> {
        let cf = &self.cf;
        let video = cf.video.as_deref().unwrap_or(UNRESOLVED_AV1);
        let aac = self.aac.to_args();
        let audio_args = presets::split_args(&cf.audio_args);
        let audio: Option<(&str, &[String])> = match &cf.audio {
            _ if !with_audio => None,
            custom::Audio::TimelinePcm => Some((custom::timeline_pcm(self.processing), &[])),
            // CoreAudio AAC は画面で選んだモード・ビットレート・品質
            custom::Audio::Encoder(e) if e == custom::COREAUDIO_AAC => Some((e.as_str(), &aac[..])),
            custom::Audio::Encoder(e) => Some((e.as_str(), &audio_args[..])),
        };
        let caps = self.caps.lock().unwrap();
        let experimental = caps.as_ref().is_some_and(|c| c.experimental(video) || matches!(&cf.audio, custom::Audio::Encoder(e) if with_audio && c.experimental(e)));
        custom::build(&cf.muxer, video, &presets::split_args(&cf.video_args), audio, experimental)
    }

    /// 使う ffmpeg を変えたときに、使えるエンコーダーを調べ直す
    pub fn reset_detect(&mut self) {
        self.avail_started = false;
        *self.avail.lock().unwrap() = None;
        *self.caps.lock().unwrap() = None;
        let mut c = self.checks.lock().unwrap();
        c.done.clear();
        c.generation += 1;
    }

    /// 使えるエンコーダーを調べ始める（最初に開いたときだけ）
    fn detect(&mut self) {
        if self.avail_started {
            return;
        }
        self.avail_started = true;
        let avail = self.avail.clone();
        // 分割エンコードに使える NVENC の数
        let nvenc = self.nvenc.clone();
        std::thread::spawn(move || {
            let name = presets::nvidia_gpu_name();
            *nvenc.lock().unwrap() = Some((name.as_deref().and_then(presets::nvenc_engines), name));
        });
        std::thread::spawn(move || {
            let ff = lemonteavideo_media::builder::find_ffmpeg();
            let v: Vec<Vec<Backend>> = PRESETS.iter().map(|p| presets::available(&ff, p)).collect();
            *avail.lock().unwrap() = Some(v);
        });
        // custom で選べるコンテナ・エンコーダーの一覧
        let caps = self.caps.clone();
        std::thread::spawn(move || {
            let c = custom::list(&lemonteavideo_media::builder::find_ffmpeg());
            *caps.lock().unwrap() = Some(c);
        });
    }

    /// custom の組み合わせの失敗を忘れて、確かめ直す（ほかの書き出しで GPU が埋まっていたなど、一時的な失敗のとき）
    fn recheck_custom(&self, doc: &Doc, args: &[String]) {
        let key = self.check_params(doc, args).0;
        self.checks.lock().unwrap().done.remove(&key);
    }

    /// custom の組み合わせを確かめた結果（まだなら、打ち終わるのを待って別スレッドで確かめ始めて None）
    fn check_custom(&self, doc: &Doc, args: Vec<String>) -> Option<Result<(), String>> {
        let (key, ext, w, h, pix_fmt, rate, channels) = self.check_params(doc, &args);
        let mut checks = self.checks.lock().unwrap();
        if let Some(r) = checks.done.get(&key) {
            return Some(r.clone());
        }
        let since = match &checks.want {
            Some((k, t)) if *k == key => *t,
            _ => {
                let now = std::time::Instant::now();
                checks.want = Some((key.clone(), now));
                now
            }
        };
        if checks.running || since.elapsed() < CHECK_DELAY {
            return None;
        }
        checks.running = true;
        let generation = checks.generation;
        let all = self.checks.clone();
        std::thread::spawn(move || {
            let r = std::panic::catch_unwind(|| custom::check(&lemonteavideo_media::builder::find_ffmpeg(), &args, &ext, w, h, pix_fmt, rate, channels)).unwrap_or_else(|_| Err(tr!("確かめられませんでした").into()));
            let mut c = all.lock().unwrap();
            c.running = false;
            if c.generation == generation {
                c.done.insert(key, r);
            }
        });
        None
    }

    /// custom の確認に使う値: (キー, 拡張子, 幅, 高さ, 画素の形式, サンプリングレート, チャンネル数)
    #[allow(clippy::type_complexity)]
    fn check_params(&self, doc: &Doc, args: &[String]) -> (String, String, u32, u32, &'static str, u32, u32) {
        let s = &doc.seq().settings;
        let (w, h) = self.size.dims((s.width, s.height)).unwrap_or((s.width, s.height));
        let pix_fmt = self.chroma.unwrap_or(s.chroma).pix_fmt_depth(self.bit_depth.unwrap_or(s.bit_depth));
        let rate = s.sample_rate.max(1);
        let channels = lemonteavideo_render::mixer::mix_layout(&doc.editor.project, &doc.seq_id).channels() as u32;
        let ext = std::path::Path::new(self.output.trim()).extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_else(|| self.cf.ext.clone());
        let key = format!("{}|{ext}|{w}x{h}|{pix_fmt}|{rate}|{channels}", presets::join_args(args));
        (key, ext, w, h, pix_fmt, rate, channels)
    }

    /// 書き出しに使う引数（ビットパーフェクトでは音声を素材のまま (PCM か FLAC) にする）
    fn final_args(&self, doc: &Doc) -> Vec<String> {
        let mut a = self.encoder_args();
        // 音声なし (-an): 音声の設定は関係ない
        if presets::args_no_audio(&a) {
            return a;
        }
        if doc.seq().settings.audio_processing != lemonteavideo_core::AudioProcessing::BitPerfect {
            // ディザ (自動なら書き出しの側で 16 ビット以下のときだけ掛ける)
            lemonteavideo_render::set_dither(&mut a, self.dither);
        }
        // ビットパーフェクト: FLAC / WavPack を選んだときだけ flac / wavpack（ほかは書き出しの側で素材と同じ深度の PCM にする。
        // 素材の深度・出力の形式で入れられないときも PCM）
        if doc.seq().settings.audio_processing == lemonteavideo_core::AudioProcessing::BitPerfect {
            let c = match self.bp_resolved(doc) {
                BpCodec::Flac => "flac",
                BpCodec::WavPack if lemonteavideo_render::bitperfect::wavpack_ext_ok(self.output_ext().as_str()) => "wavpack",
                _ => "pcm_s16le",
            };
            match a.iter().position(|x| x == "-c:a") {
                Some(i) if i + 1 < a.len() => a[i + 1] = c.to_string(),
                _ => a.extend(["-c:a".to_string(), c.to_string()]),
            }
        }
        a
    }

    /// ビットパーフェクトの音声の入れ方 (自動なら出力の形式と素材の深度から決めたもの。素材の深度が分からなければ PCM)
    fn bp_resolved(&self, doc: &Doc) -> BpCodec {
        if self.bp_codec != BpCodec::Auto {
            return self.bp_codec;
        }
        let sample = crate::bitperfect_ui::check(doc).and_then(|r| r.as_ref().as_ref().ok().map(|plan| plan.sample));
        sample.map(|s| bp_auto(&self.output_ext(), s)).unwrap_or(BpCodec::Pcm)
    }

    fn videos(&mut self) -> Option<PathBuf> {
        self.videos.get_or_insert_with(crate::export_dest::videos_dir).clone()
    }

    fn remembered(&self) -> PathBuf {
        PathBuf::from(self.dir_override.as_deref().unwrap_or(&self.export_dir))
    }

    /// 既定の出力先: 書き出すタイムライン（開いているタイムライン。グループの中を開いていればそのグループ）の名前（動画サイト向けは「_サイト名」を付ける）と、
    /// 記憶したフォルダ（なければ・消えていればビデオフォルダ）
    fn default_output(&mut self, doc: &Doc) -> String {
        if self.auto_dir.is_none() {
            let videos = self.videos();
            let remembered = self.remembered();
            let dir = crate::export_dest::default_dir(Some(&remembered), videos, doc.path.as_deref());
            let is_remembered = !remembered.as_os_str().is_empty() && dir == remembered;
            self.auto_dir = Some((dir, is_remembered));
        }
        let dir = &self.auto_dir.as_ref().unwrap().0;
        // 動画サイト向けは名前の最後にサイトの名前を付ける (「タイムライン_YouTube.mov」。サイトを切り替えると付け直す)
        // (タイムラインの名前が空ならプロジェクトのファイル名の後ろに付ける)
        let mut p = crate::export_dest::default_output(&doc.seq().name, self.extension(), dir, doc.path.as_deref());
        if self.site_mode {
            let stem = p.file_stem().map(|x| x.to_string_lossy().into_owned()).unwrap_or_default();
            p = p.with_file_name(format!("{stem}_{}.{}", self.site.site.file_tag(), self.extension()));
        }
        // 動画サイト向けの画面は保存先を変えられないので、前に書き出したファイルを上書きしないように番号を付ける
        let p = if self.site_mode { crate::export_dest::unused_path(&p) } else { p };
        p.display().to_string()
    }

    /// 出力先にもうファイルがあるか（1 秒ごとに調べ直す）
    fn output_exists(&mut self) -> bool {
        let name = self.output.trim();
        if !self.exists.as_ref().is_some_and(|(n, t, _)| n == name && t.elapsed().as_secs_f64() < 1.0) {
            self.exists = Some((name.to_string(), Instant::now(), !name.is_empty() && std::path::Path::new(name).is_file()));
        }
        self.exists.as_ref().is_some_and(|e| e.2) && self.job.is_none()
    }

    /// 書き出しの画面。書き出すタイムラインは画面の上で選ぶ (開いたときは編集中のタイムライン)。選んだタイムラインは、
    /// 画面を描く間だけ `doc.seq_id` にして使い、編集中のタイムラインは切り替えない
    pub fn show(&mut self, ctx: &egui::Context, doc: &mut Doc) {
        if !self.open {
            self.was_open = false;
            return;
        }
        if !self.was_open || self.timeline.as_ref().is_none_or(|t| doc.editor.project.sequence(t).is_none()) {
            self.timeline = Some(doc.seq_id.clone());
        }
        let editing = std::mem::replace(&mut doc.seq_id, self.timeline.clone().unwrap_or_default());
        self.other_timeline = doc.seq_id != editing;
        // イン〜アウトは編集中のタイムラインのもの。ほかのタイムラインは全体を書き出す
        if self.other_timeline {
            self.range = Range::All;
        }
        self.show_inner(ctx, doc);
        doc.seq_id = editing;
        // 音量の仕上げの変更は、編集中のタイムラインに戻してから入れる (描いている間に入れると、再生の音・タブ・選択が、
        // 書き出すほうのタイムラインに切り替わる)
        if let Some((cmd, key)) = self.pending_loudness.take() {
            if let Err(e) = doc.apply_merged(cmd, &key) {
                self.last_message = Some(e);
            }
        }
    }

    /// 別のプロジェクトに替わる: 書き出すタイムライン・範囲・出力先を選び直す (前のプロジェクトの出力先のままだと、
    /// 前に書き出したファイルを違う中身で上書きしてしまう)。始めた書き出しは写しを使うので続ける
    pub fn leave_project(&mut self) {
        self.timeline = None;
        self.range = Range::All;
        self.output.clear();
        self.auto = None;
        self.auto_dir = None;
        self.short_auto = None;
    }

    fn show_inner(&mut self, ctx: &egui::Context, doc: &mut Doc) {
        if !self.was_open {
            // 開くたびに既定のフォルダを決め直す（記憶したフォルダが消えていればビデオフォルダ）
            self.was_open = true;
            self.auto_dir = None;
            // GPU のメモリの状態（デコードの説明に出す。開くたびに調べ直す）
            let vram = self.vram.clone();
            std::thread::spawn(move || {
                let v = lemonteavideo_media::vram::query(None);
                *vram.lock().unwrap() = Some(v);
            });
        }
        {
            let fresh = self.default_output(doc);
            if self.output.is_empty() || self.auto.as_deref() == Some(self.output.as_str()) {
                self.output = fresh.clone();
                self.auto = Some(fresh);
            }
        }
        self.detect();
        let avail: Option<Vec<Backend>> = self.avail.lock().unwrap().as_ref().map(|v| v.get(self.preset).cloned().unwrap_or_default());
        if avail.is_none() || self.caps.lock().unwrap().is_none() || self.vram.lock().unwrap().is_none() {
            ctx.request_repaint_after(std::time::Duration::from_millis(300));
        }
        self.processing = doc.seq().settings.audio_processing;
        // custom の映像の初期値: AV1 のうち、この PC で使えるもの（ハードウェアがあればそれ、なければ CPU）
        if self.cf.video.is_none() {
            let web = PRESETS.iter().position(|p| p.id == "web");
            if let Some(av) = self.avail.lock().unwrap().as_ref().and_then(|v| web.and_then(|i| v.get(i))) {
                let v = custom::default_video(av);
                self.cf.video = Some(v.to_string());
                if self.cf.video_args == custom::recommended_video_args(UNRESOLVED_AV1) {
                    self.cf.video_args = custom::recommended_video_args(v);
                }
            }
        }
        // custom のコンテナの拡張子（自己テストで名前だけ決めたときなど）
        if self.cf.ext.is_empty() {
            let found = self.caps.lock().unwrap().as_ref().and_then(|c| c.muxer(&self.cf.muxer).cloned());
            if let Some(m) = found {
                self.cf.ext = m.ext().to_string();
                if self.is_custom() {
                    self.set_output_extension();
                }
            }
        }
        // 選んでいるエンコーダーが使えなければ、使えるものに切り替える（音声だけの形式では映像のエンコーダーを使わないので変えない）
        if let Some(av) = avail.as_ref().filter(|_| !self.is_custom() && !self.audio_only()) {
            if !av.contains(&self.backend) {
                if let Some(b) = av.first() {
                    self.backend = *b;
                }
            }
        }
        let n_chapters = doc.seq().markers.iter().filter(|m| m.chapter).count();
        let seq_chroma = doc.seq().settings.chroma;
        self.sync_preset(seq_chroma);
        let mut open = self.open;
        crate::dialog_win::show(ctx, "export", tr!("書き出し"), [460.0, 420.0], true, &mut open, |ui| {
            if self.job.is_some() {
                let job = self.job.as_ref().unwrap();
                let p = job.progress.lock().unwrap().clone();
                let frac = if p.total_frames > 0 { p.frame as f32 / p.total_frames as f32 } else { 0.0 };
                let post = job.post.lock().unwrap().clone();
                if let Some((m, f)) = post {
                    ui.label(tr!("書き出しのあとの処理をしています"));
                    if f >= 0.0 {
                        ui.add(egui::ProgressBar::new(f as f32).show_percentage().text(m));
                    } else {
                        ui.add(egui::ProgressBar::new(0.0).animate(true).text(m));
                    }
                    if ui.button(tr!("中止")).clicked() {
                        job.cancel.store(true, Ordering::Relaxed);
                    }
                } else {
                let paused = job.pause.is_on();
                ui.label(format!("{} {}", job.output.display(), if paused { tr!("への書き出しを一時停止しています") } else { tr!("に書き出し中") }));
                ui.add(egui::ProgressBar::new(frac).show_percentage().text(format!("{} {}/{}", p.phase, p.frame, p.total_frames)));
                // 経過・残り・速さは止めていた間を除く
                let el = (job.started.elapsed().saturating_sub(job.pause.paused_for())).as_secs_f64();
                if p.phase == tr!("映像") && frac > 0.01 {
                    let rest = el / frac as f64 - el;
                    ui.label(RichText::new(tf!("経過 {:.0} 秒、残り約 {:.0} 秒 ({:.1} fps)", el, rest, p.frame as f64 / el.max(0.001))).small());
                }
                ui.horizontal(|ui| {
                    let (label, hint) = if paused { (tr!("再開"), tr!("一時停止した所から書き出しを続けます")) } else { (tr!("一時停止"), tr!("書き出しを一時停止します (映像はおよそ 1 秒以内に止まります)。止めている間も中止できます")) };
                    if ui.button(label).on_hover_text(hint).clicked() {
                        job.pause.set(!paused);
                    }
                    if ui.button(tr!("中止")).on_hover_text(tr!("今の書き出しを止めます")).clicked() {
                        job.cancel.store(true, Ordering::Relaxed);
                    }
                });
                }
                ctx.request_repaint_after(std::time::Duration::from_millis(200));
                // 書き出し中も下に設定を出すが、変えられないようにする (キューの画面の中の書き出しの画面は、キューに入れるだけなので変えられる)
                ui.add_space(4.0);
                ui.label(RichText::new(tr!("書き出し中は設定を変えられません (終わるか中止すると変えられます)")).small().weak());
                ui.separator();
            }
            let locked = self.job.is_some() && !self.queue_only;
            ui.add_enabled_ui(!locked, |ui| {
            // 書き出すタイムライン (キューの画面でプロジェクトを開いて足すときは、プロジェクトの名前も)
            {
                let timelines: Vec<(String, String)> =
                    doc.editor.project.sequences.iter().filter(|s| s.kind == lemonteavideo_core::SequenceKind::Timeline).map(|s| (s.id.clone(), s.name.clone())).collect();
                let project = doc.path.as_ref().and_then(|p| p.file_name()).map(|x| x.to_string_lossy().into_owned()).unwrap_or_default();
                egui::Grid::new("export-queue-source").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
                    if self.queue_only {
                        ui.label(tr!("プロジェクト"));
                        ui.label(project);
                        ui.end_row();
                    }
                    ui.label(tr!("タイムライン"));
                    let cur = timelines.iter().find(|t| t.0 == doc.seq_id).map(|t| t.1.clone()).unwrap_or_default();
                    ui.horizontal(|ui| {
                        egui::ComboBox::from_id_salt("export-queue-timeline").selected_text(cur).width(300.0).show_ui(ui, |ui| {
                            for (id, n) in &timelines {
                                if ui.selectable_label(*id == doc.seq_id, n).clicked() && *id != doc.seq_id {
                                    self.timeline = Some(id.clone());
                                    // 保存先の既定 (タイムラインの名前) も選び直したタイムラインに
                                    if self.auto.as_deref() == Some(self.output.as_str()) {
                                        self.output.clear();
                                    }
                                }
                            }
                        });
                        // タイムラインの選択の右: 今の画面 (通常 / 動画サイト向け) と切り替え (面積を取らないよう同じ行に)
                        ui.add_space(24.0);
                        ui.separator();
                        ui.label(RichText::new(if self.site_mode { tr!("動画サイト向け") } else { tr!("通常" @ "書き出し") }).strong());
                        let (label, hint) = if self.site_mode {
                            (tr!("通常の画面へ"), tr!("形式・エンコーダー・解像度・音声などを細かく選んで書き出す画面に切り替えます"))
                        } else {
                            (tr!("動画サイト向けの画面へ"), tr!("投稿する動画サイトと最低限の項目を選ぶだけで、サイトの上限 (大きさ・尺・解像度) に収まるように書き出す画面に切り替えます"))
                        };
                        if ui.button(label).on_hover_text(hint).clicked() {
                            self.site_mode = !self.site_mode;
                            self.set_output_extension();
                        }
                    });
                    ui.end_row();
                });
                ui.separator();
            }
            if self.site_mode {
                self.site_ui(ui, doc);
                return;
            }
            let bitperfect = crate::bitperfect_ui::check(doc).is_some();
            let audio_only = self.audio_only();
            // 左: 見出しごとの設定 (細かい項目は「詳細」にたたむ)。右: まとめ・注意・出力先・ボタン
            ui.horizontal_top(|ui| {
                ui.vertical(|ui| {
                    ui.set_width(LEFT_W);
                    section(ui, tr!("ファイルの形式"));
                    egui::Grid::new("export-format").num_columns(2).min_col_width(LABEL_W).spacing([12.0, 8.0]).show(ui, |ui| {
                    ui.label(tr!("形式"));
                    let prev = self.preset;
                    egui::ComboBox::from_id_salt("preset").selected_text(Self::preset_id(self.preset)).width(300.0).show_ui(ui, |ui| {
                        for (i, p) in PRESETS.iter().enumerate() {
                            ui.selectable_value(&mut self.preset, i, format!("{}  {}", p.id, lemonteavideo_i18n::tr(p.description)));
                        }
                        ui.selectable_value(&mut self.preset, CUSTOM, format!("{CUSTOM_ID}  {}", lemonteavideo_i18n::tr(CUSTOM_DESC)));
                    });
                    if prev != self.preset {
                        // 拡張子を合わせる
                        self.set_output_extension();
                        self.audio = 0;
                        // 解像度をプリセットの既定に（draft は 720、ほかはタイムライン）
                        if self.size == Size::default_for(PRESETS.get(prev)) {
                            self.size = Size::default_for(self.preset_ref());
                        }
                        // draft ならプロキシから書き出す・4:2:0 に（同じフレームのうちに下の欄へ反映する）
                        self.sync_preset(seq_chroma);
                    }
                    ui.end_row();
                    ui.label("");
                    ui.label(RichText::new(lemonteavideo_i18n::tr(self.preset_ref().map(|p| p.description).unwrap_or(CUSTOM_DESC))).small().weak());
                    ui.end_row();
                    if let Some(p) = self.preset_ref().filter(|p| !presets::is_audio_only(p)) {
                        ui.label(tr!("エンコーダー"));
                        ui.horizontal(|ui| {
                            egui::ComboBox::from_id_salt("backend").width(230.0).selected_text(presets::backend_label(p, self.backend)).show_ui(ui, |ui| {
                                for b in presets::backends(p) {
                                    let ok = avail.as_ref().is_none_or(|av| av.contains(&b));
                                    let label = presets::backend_label(p, b);
                                    let resp = ui.add_enabled(ok, egui::Button::selectable(self.backend == b, label));
                                    let resp = if b == Backend::Cpu && !ok { resp.on_disabled_hover_text(tr!("この ffmpeg には H.264 / H.265 の CPU エンコーダー (x264 / x265) が入っていません。AV1 (web) は CPU でも書き出せます")) } else { resp.on_disabled_hover_text(tr!("この PC では使えません")) };
                                    if resp.clicked() {
                                        self.backend = b;
                                    }
                                }
                            });
                            match &avail {
                                None => {
                                    ui.spinner();
                                    ui.label(RichText::new(tr!("使えるエンコーダーを確認中")).small().weak());
                                }
                                Some(av) if av.is_empty() => {
                                    ui.colored_label(Pal::of(ui).warn(), tr!("この形式はこの PC で書き出せません。別の形式を選んでください"));
                                }
                                _ => {
                                    if matches!(self.backend, Backend::Amf | Backend::Qsv) {
                                        ui.label(RichText::new(tr!("画質の設定は NVENC に合わせた目安です")).small().weak());
                                    }
                                }
                            }
                        });
                        ui.end_row();
                    } else if self.is_custom() {
                        self.custom_rows(ui, bitperfect);
                    }
                    });
                    if !audio_only {
                        section(ui, tr!("映像"));
                        egui::Grid::new("export-video").num_columns(2).min_col_width(LABEL_W).spacing([12.0, 8.0]).show(ui, |ui| {
                        if !audio_only {
                            ui.label(tr!("解像度"));
                            let s = &doc.seq().settings;
                            let seq_wh = (s.width, s.height);
                            // タイムラインより大きい解像度は選べない（タイムラインやプリセットを変えて超えたら、タイムラインに戻す）
                            if self.size.larger_than(seq_wh) {
                                self.size = Size::Sequence;
                            }
                            ui.horizontal(|ui| {
                                ui.radio_value(&mut self.size, Size::Sequence, tf!("タイムライン ({})", crate::labels::resolution_label(s.width, s.height)));
                                // 呼び名の枠にタイムラインの縦横比で収めた大きさ（縦長・4:3 などのタイムラインでも、プレビューと同じ絵になる）
                                for z in [Size::Hd, Size::Fhd, Size::Qhd, Size::Uhd, Size::Uhd8k] {
                                    let (cw, ch) = z.class().unwrap();
                                    let (w, h) = z.fit(seq_wh).unwrap();
                                    ui.add_enabled_ui(!z.larger_than(seq_wh), |ui| {
                                        ui.radio_value(&mut self.size, z, crate::labels::resolution_label(cw, ch))
                                            .on_hover_text(format!("{w}x{h}"))
                                            .on_disabled_hover_text(tf!("{w}x{h}: タイムラインより大きいので選べません"));
                                    });
                                }
                            });
                            ui.end_row();
                            ui.label(tr!("フレームレート"));
                            let seq_fps = s.frame_rate;
                            // タイムラインより高いフレームレートは選べない（タイムラインを変えて超えたら、タイムラインに戻す）
                            if self.frame_rate.is_some_and(|r| r >= seq_fps) {
                                self.frame_rate = None;
                            }
                            let label = |r: Option<lemonteavideo_core::Rational>| match r {
                                None => tf!("タイムライン ({})", crate::labels::fps_label(seq_fps)),
                                Some(r) => crate::labels::fps_label(r),
                            };
                            egui::ComboBox::from_id_salt("export_fps").width(220.0).selected_text(label(self.frame_rate)).show_ui(ui, |ui| {
                                ui.selectable_value(&mut self.frame_rate, None, label(None));
                                for r in crate::labels::fps_presets() {
                                    if r == seq_fps {
                                        continue;
                                    }
                                    ui.add_enabled_ui(r < seq_fps, |ui| {
                                        ui.selectable_value(&mut self.frame_rate, Some(r), label(Some(r))).on_disabled_hover_text(tr!("タイムラインより高いので選べません"));
                                    });
                                }
                            })
                            .response
                            .on_hover_text(tr!("タイムラインより低くすると、その間隔の時刻のフレームを書き出します (フレームを間引きます)"));
                            ui.end_row();
                            ui.label(tr!("色差"));
                            ui.horizontal(|ui| {
                                let seq_c = doc.seq().settings.chroma;
                                ui.radio_value(&mut self.chroma, None, tf!("タイムライン ({})", seq_c.label()));
                                for c in lemonteavideo_core::Chroma::ALL {
                                    ui.radio_value(&mut self.chroma, Some(c), c.short()).on_hover_text(crate::labels::chroma_hint(c));
                                }
                            });
                            ui.end_row();
                            ui.label(tr!("ビット深度"));
                            ui.horizontal(|ui| {
                                let seq_d = doc.seq().settings.bit_depth;
                                ui.radio_value(&mut self.bit_depth, None, tf!("タイムライン ({})", seq_d.label()));
                                for d in lemonteavideo_core::BitDepth::ALL {
                                    ui.radio_value(&mut self.bit_depth, Some(d), d.label()).on_hover_text(crate::labels::depth_hint(d));
                                }
                            });
                            ui.end_row();
                            let st = &doc.seq().settings;
                            if st.color_space.is_hdr() && self.bit_depth.unwrap_or(st.bit_depth) == lemonteavideo_core::BitDepth::Eight {
                                ui.label("");
                                ui.colored_label(Pal::of(ui).warn(), lemonteavideo_i18n::tr(crate::labels::HDR_8BIT_NOTE));
                                ui.end_row();
                            }
                        }
                        });
                    }
                    section(ui, tr!("音声"));
                    egui::Grid::new("export-audio").num_columns(2).min_col_width(LABEL_W).spacing([12.0, 8.0]).show(ui, |ui| {
                    ui.label("");
                    no_audio_ui(ui, &mut self.no_audio, audio_only);
                    ui.end_row();
                    // 「音声なし」なら、下の音声の項目をまとめて押せなくする (選んだ値は残す)
                    let silent = self.silent();
                    if silent {
                        ui.disable();
                    }
                    // 64-bit float は 32-bit float のタイムラインでは出さない (`presets::f64_audio_ok`)
                    let opts = self.preset_ref().map(|p| presets::audio_options_for(p, self.processing)).unwrap_or_default();
                    if let Some(bp) = crate::bitperfect_ui::check(doc) {
                        // ビットパーフェクト: 素材と同じ深度の PCM か FLAC だけ
                        ui.label(tr!("形式"));
                        ui.vertical(|ui| {
                            if let Some(note) = lemonteavideo_render::bitperfect::plugin_note(&doc.editor.project, &doc.seq_id) {
                                ui.colored_label(Pal::of(ui).warn(), note);
                            }
                            match bp.as_ref() {
                                Ok(plan) => {
                                    let ext = self.output_ext();
                                    // 選べるのは出力の形式 (コンテナ) に入れられるものだけ。形式を変えて入らなくなったら自動に戻す
                                    if !bp_fits(self.bp_codec, &ext, plan.sample) {
                                        self.bp_codec = BpCodec::Auto;
                                    }
                                    let auto = bp_auto(&ext, plan.sample);
                                    let name = |c: BpCodec| match c {
                                        BpCodec::Flac => "FLAC",
                                        BpCodec::WavPack => "WavPack",
                                        _ => "PCM",
                                    };
                                    let fits = |c: BpCodec| bp_fits(c, &ext, plan.sample);
                                    let ext_up = ext.to_ascii_uppercase();
                                    // 1 行に収まるよう短く (説明は乗せたときに出す)
                                    ui.horizontal(|ui| {
                                        ui.radio_value(&mut self.bp_codec, BpCodec::Auto, tf!("自動 ({})", name(auto)))
                                            .on_hover_text(tr!("出力の形式に入れられるものを選びます (PCM を優先。MP4 は FLAC、WV は WavPack)"));
                                        ui.add_enabled_ui(fits(BpCodec::Pcm), |ui| {
                                            ui.radio_value(&mut self.bp_codec, BpCodec::Pcm, format!("PCM {}", plan.sample.label()))
                                                .on_hover_text(tr!("素材と同じ深度の PCM (圧縮しない)"))
                                                .on_disabled_hover_text(tf!("{ext_up} には PCM を入れられません"));
                                        });
                                        ui.add_enabled_ui(fits(BpCodec::Flac), |ui| {
                                            ui.radio_value(&mut self.bp_codec, BpCodec::Flac, "FLAC").on_hover_text(tr!("可逆圧縮 (16-bit / 24-bit の整数)")).on_disabled_hover_text(if plan.sample.flac_ok() {
                                                tf!("{ext_up} には FLAC を入れられません")
                                            } else {
                                                tr!("FLAC に入れられるのは 16-bit / 24-bit の整数だけです").to_string()
                                            });
                                        });
                                        ui.add_enabled_ui(fits(BpCodec::WavPack), |ui| {
                                            ui.radio_value(&mut self.bp_codec, BpCodec::WavPack, "WavPack")
                                                .on_hover_text(tr!("可逆圧縮。32-bit float・多チャンネルもそのまま入ります"))
                                                .on_disabled_hover_text(if plan.sample.wavpack_ok() {
                                                    tr!("WavPack を入れられるのは MKV / MKA / WV だけです")
                                                } else {
                                                    tr!("WavPack に入れられるのは 16-bit / 24-bit / 32-bit の整数と 32-bit float だけです")
                                                });
                                        });
                                    });
                                    if !fits(auto) {
                                        ui.colored_label(Pal::of(ui).warn(), tr!("この形式には素材のままの音声を入れられません。出力を .mov か .mkv にしてください"));
                                    }
                                    let layout = plan.layout.as_deref().map(|l| format!(" ({l})")).unwrap_or_default();
                                    ui.label(RichText::new(tf!("{}ch{layout}・{} Hz", plan.channels, plan.rate)).small().weak());
                                }
                                Err(ps) => {
                                    ui.colored_label(Pal::of(ui).warn(), tf!("ビットパーフェクト: 書き出せない箇所が {} 件あります (タイムラインの上に一覧)", ps.len()));
                                }
                            }
                            ui.label(RichText::new(tr!("音声の内部処理がビットパーフェクトのため、素材のサンプルをそのまま書き出します")).small().weak());
                        });
                        ui.end_row();
                    } else if opts.len() > 1 && !self.is_custom() {
                        ui.label(tr!("形式"));
                        self.audio = self.audio.min(opts.len() - 1);
                        egui::ComboBox::from_id_salt("audio-codec").width(220.0).selected_text(opts[self.audio].0).show_ui(ui, |ui| {
                            for (i, o) in opts.iter().enumerate() {
                                ui.selectable_value(&mut self.audio, i, o.0);
                            }
                        });
                        ui.end_row();
                        if opts[self.audio].1 == "aac_at" {
                            ui.label("");
                            aac_settings_ui(ui, &mut self.aac);
                            ui.end_row();
                        }
                    }
                    if !bitperfect {
                        // 音声のディザ: 整数の PCM のときだけ意味がある
                        let pcm = lemonteavideo_render::integer_pcm(&self.encoder_args());
                        ui.label(tr!("ディザ"));
                        let why = if silent { no_audio_why() } else { tr!("ディザは整数の PCM にするときだけ使います (浮動小数点の PCM・圧縮した音声には掛けません)") };
                        dither_ui(ui, &mut self.dither, pcm || silent, why);
                        ui.end_row();
                    }
                    if audio_only {
                        ui.label(tr!("大きさ"));
                        let bp = crate::bitperfect_ui::check(doc);
                        let bp = bp.as_deref().and_then(|r| r.as_ref().ok());
                        let secs = match self.range {
                            Range::All => doc.duration(),
                            Range::InOut => doc.out_point.unwrap_or(doc.duration()) - doc.in_point.unwrap_or(0.0),
                        }
                        .max(0.0);
                        ui.label(RichText::new(wav_size_note(&self.final_args(doc), bp, doc, secs)).small().weak());
                        ui.end_row();
                    }
                    ui.label(tr!("音量の仕上げ"));
                    if let Some(c) = loudness_row(ui, doc) {
                        self.pending_loudness = Some(c);
                    }
                    ui.end_row();
                    });
                    section(ui, tr!("範囲・チャプター"));
                    egui::Grid::new("export-range").num_columns(2).min_col_width(LABEL_W).spacing([12.0, 8.0]).show(ui, |ui| {
                    ui.label(tr!("範囲"));
                    ui.horizontal(|ui| {
                        ui.radio_value(&mut self.range, Range::All, tr!("全体"));
                        let other = self.other_timeline;
                        ui.add_enabled_ui(!other && (doc.in_point.is_some() || doc.out_point.is_some()), |ui| {
                            let r = ui.radio_value(&mut self.range, Range::InOut, tr!("イン〜アウト (I / O キー)"));
                            if other {
                                r.on_disabled_hover_text(tr!("イン〜アウトは編集中のタイムラインのものです。ほかのタイムラインは全体を書き出します"));
                            }
                        });
                    });
                    ui.end_row();
                    if !audio_only {
                        ui.label(tr!("チャプター"));
                        let support = lemonteavideo_media::container::chapters_support(std::path::Path::new(self.output.trim()), &self.encoder_args());
                        let why_not = if n_chapters == 0 { Some(tr!("チャプターにするマーカーがありません").to_string()) } else { support.err() };
                        ui.vertical(|ui| {
                            ui.add_enabled_ui(why_not.is_none(), |ui| {
                                let mut on = self.chapters && why_not.is_none();
                                let r = ui
                                    .checkbox(&mut on, tf!("マーカーをチャプターとして入れる ({n_chapters} 個)"))
                                    .on_hover_text(tr!("「チャプターとして書き出す」にしたマーカー。範囲を指定した場合は範囲内のもの。MKV・MP4・MOV・WebM などに入れられます"));
                                if r.changed() {
                                    self.chapters = on;
                                }
                            });
                            if let Some(w) = &why_not {
                                if n_chapters > 0 {
                                    ui.label(RichText::new(w).small().color(Pal::of(ui).warn()));
                                } else {
                                    ui.label(RichText::new(w).small().weak());
                                }
                            }
                        });
                        ui.end_row();
                    }
                    });
                    ui.add_space(4.0);
                    egui::CollapsingHeader::new(RichText::new(tr!("詳細")).strong()).id_salt("export-detail").default_open(false).show(ui, |ui| {
                            egui::Grid::new("export-detail").num_columns(2).min_col_width(LABEL_W).spacing([12.0, 8.0]).show(ui, |ui| {
                        if self.preset_ref().is_some_and(|p| p.split_encode) && self.backend == Backend::Nvenc && !audio_only {
                            ui.label(tr!("分割エンコード"));
                            // GPU の NVENC の数を確かめてから、使える分割の数だけ出す (足りない数を指定してもドライバーが黙って減らすため)
                            let nv = self.nvenc.lock().unwrap().clone();
                            ui.horizontal(|ui| match nv {
                                None => {
                                    ui.spinner();
                                    ui.label(RichText::new(tr!("この PC の NVENC の数を確認中")).small().weak());
                                }
                                Some((engines, name)) => {
                                    let max = engines.map(|e| e.min(4)).unwrap_or(4);
                                    if self.split > max || self.split == 1 {
                                        self.split = 0;
                                    }
                                    ui.add_enabled_ui(max >= 2, |ui| {
                                        egui::ComboBox::from_id_salt("split").selected_text(if self.split == 0 { tr!("使わない").to_string() } else { tf!("{} 分割", self.split) }).show_ui(ui, |ui| {
                                            ui.selectable_value(&mut self.split, 0, tr!("使わない"));
                                            for n in 2..=max {
                                                ui.selectable_value(&mut self.split, n, tf!("{n} 分割 (速いが圧縮効率は下がる)"));
                                            }
                                        });
                                    });
                                    let gpu = name.unwrap_or_else(|| tr!("NVIDIA の GPU").into());
                                    let note = match engines {
                                        Some(e) if e < 2 => tf!("{gpu} は NVENC が 1 つなので使えません"),
                                        Some(e) => tf!("{gpu}: NVENC {e} つ ({} 分割まで)", e.min(4)),
                                        None => tf!("{gpu} の NVENC の数が分からないため、4 分割まで出しています (足りない数はドライバーが自動で減らします)"),
                                    };
                                    ui.label(RichText::new(note).small().weak());
                                }
                            });
                            ui.end_row();
                        }
                        ui.label("");
                        ui.checkbox(&mut self.use_proxy, tr!("プロキシから書き出す (低品質・確認用・速い)")).on_hover_text(tr!("プロキシのない素材は元素材から書き出します"));
                        ui.end_row();
                        if !audio_only {
                            ui.label(tr!("デコード"));
                            ui.vertical(|ui| {
                                egui::ComboBox::from_id_salt("decode").width(300.0).selected_text(self.decode.label()).show_ui(ui, |ui| {
                                    for m in DecodeMode::ALL {
                                        ui.selectable_value(&mut self.decode, m, m.label()).on_hover_text(m.hint());
                                    }
                                })
                                .response
                                .on_hover_text(tf!("{}\n(書き出しのときだけ。プレビューは環境設定の「映像のデコード」のままです)", self.decode.hint()));
                                let cpu = lemonteavideo_media::hw::why_cpu();
                                let note = match (self.decode, self.vram.lock().unwrap().clone()) {
                                    (DecodeMode::Cpu, _) => None,
                                    _ if cpu.is_some() => cpu.map(|w| tf!("{w}、CPU で読みます")),
                                    (_, None) => Some(tr!("GPU のメモリ (VRAM) を確認中").to_string()),
                                    (DecodeMode::Auto, Some(None)) => Some(tr!("VRAM の空きが分からないため、CPU で読みます").to_string()),
                                    (DecodeMode::Gpu, Some(None)) => Some(tr!("GPU のメモリ (VRAM) の使用量が増えます").to_string()),
                                    (m, Some(Some(i))) => Some(tf!(
                                        "{}: VRAM の空き {:.1} GB / {:.1} GB{}",
                                        i.adapter,
                                        i.free() as f64 / 1e9,
                                        i.budget as f64 / 1e9,
                                        if m == DecodeMode::Gpu { tr!("。VRAM の使用量が増えます") } else { "" }
                                    )),
                                };
                                if let Some(n) = note {
                                    ui.label(RichText::new(n).small().weak());
                                }
                            });
                            ui.end_row();
                        }
                        });
                    // ---- 上級者向け: ffmpeg の引数を直接 ----
                    let was = self.custom;
                    ui.checkbox(&mut self.custom, tr!("ffmpeg の引数を直接指定する (上級者向け)"));
                    // 欄に入れる引数は「音声なし」を掛ける前のもの (書き出すときに音声を外す。チェックを外せば音声が戻るように)
                    if self.custom && !was {
                        self.custom_args = presets::join_args(&self.setting_args(true));
                    }
                    if self.custom {
                        ui.label(RichText::new(tr!("映像と音声の入力・色情報・チャプター・出力ファイルはアプリが付けます。ここには -c:v 以降のエンコードの設定を書きます")).small().weak());
                        ui.add(egui::TextEdit::multiline(&mut self.custom_args).code_editor().desired_rows(3).desired_width(f32::INFINITY));
                        if self.silent() {
                            ui.label(RichText::new(tr!("「音声なし」がオンなので、音声の引数は使いません")).small().weak());
                        }
                        if ui.small_button(tr!("今の設定に戻す")).clicked() {
                            self.custom_args = presets::join_args(&self.setting_args(true));
                        }
                    }
                    });
                });
                ui.separator();
                ui.vertical(|ui| {
                    ui.set_width(RIGHT_W);
                    section(ui, tr!("まとめ"));
                    self.summary_ui(ui, doc, audio_only, bitperfect);
                    let po = lemonteavideo_render::proxy_only_count(&doc.editor.project, |p| crate::file_check::exists(p));
                    if po > 0 && !self.use_proxy {
                        ui.label(RichText::new(tf!("元素材が見つからない素材が {po} 個あります。その素材はプロキシ画質で書き出されます")).color(Pal::of(ui).warn()));
                    }
                    section(ui, tr!("出力先"));
                    ui.horizontal(|ui| {
                        // 長いパスでも全体が見えるように折り返して表示する（1 行の欄だと先頭しか見えず、
                        // フォルダやファイル名を変えても表示が変わらないように見えていた）
                        let id = ui.make_persistent_id("export-output");
                        ui.add(egui::TextEdit::multiline(&mut self.output).id(id).desired_rows(2).desired_width(RIGHT_W - 70.0));
                        // 「パスのコピー」で付く前後の引用符は外す
                        if let Some(p) = self.output.trim().strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
                            self.output = p.to_string();
                        }
                        if self.output.contains('\n') {
                            self.output = self.output.replace(['\r', '\n'], "");
                        }
                        // 押してから離すまでに上の注意の行などが増減しても押したことになるように、決まった名前の部品にする
                        if stable_button(ui, "export-browse", tr!("参照...")).clicked() {
                            self.browse_output(ui.ctx(), Some(id));
                        }
                    });
                    let from_remembered = self.auto_dir.as_ref().is_some_and(|d| d.1);
                    let hint = if from_remembered {
                        tr!("既定はタイムラインの名前と、前に書き出したフォルダ")
                    } else {
                        tr!("既定はタイムラインの名前とビデオフォルダ。別のフォルダに書き出すと、次からそのフォルダが既定になります")
                    };
                    ui.label(RichText::new(hint).small().weak());
                    if self.output_exists() {
                        ui.colored_label(Pal::of(ui).warn(), tr!("同じ名前のファイルがあります。書き出すと上書きします"));
                    }
                    ui.add_space(6.0);
                    if let Some(m) = &self.last_message {
                        ui.label(RichText::new(m).small());
                    }
                    let id = Self::preset_id(self.preset);
                    let s = &doc.seq().settings;
                    let too_big_for_h264 = id == "legacy" && {
                        let (w, h) = self.size.dims((s.width, s.height)).unwrap_or((s.width, s.height));
                        w > 4096 || h > 4096
                    };
                    if too_big_for_h264 {
                        ui.colored_label(Pal::of(ui).warn(), tr!("H.264 (legacy) は 8K に対応していません"));
                    }
                    // 手ブレ補正の動きの解析が足りない素材（このまま書き出すと、その所は補正なしになる）
                    let stab = lemonteavideo_render::stabilize::missing(&doc.editor.project, &doc.seq_id);
                    if !stab.is_empty() {
                        let names = stab.iter().map(|(n, c)| format!("{n} ({:.0}%)", c * 100.0)).collect::<Vec<_>>().join(tr!("、"));
                        ui.colored_label(Pal::of(ui).warn(), tf!("手ブレ補正の動きの解析が終わっていない素材があります: {names}"))
                            .on_hover_text(tr!("解析していない所は補正なしで書き出されます。クリップを選んでインスペクターの「解析する」で解析してください"));
                    }
                    let chroma = self.chroma.unwrap_or(doc.seq().settings.chroma);
                    let av1_444 = chroma != lemonteavideo_core::Chroma::Yuv420
                        && match self.preset_ref() {
                            Some(p) => p.args.iter().any(|a| a.contains("av1")),
                            // custom: 書き出しの側で止める AV1 (NVENC) だけ（ほかの AV1 のエンコーダーは 4:4:4 なども受け取る）
                            None => self.encoder_args().iter().any(|a| a == "av1_nvenc"),
                        };
                    if av1_444 && self.is_custom() {
                        ui.colored_label(Pal::of(ui).warn(), tf!("AV1 (NVENC) は {} に対応していません。4:2:0 にするか、ほかのエンコーダーを選んでください", chroma.short()));
                    } else if av1_444 {
                        ui.colored_label(Pal::of(ui).warn(), tf!("AV1 (web) は {} に対応していません。4:2:0 にするか master を選んでください", chroma.short()));
                    } else if chroma != lemonteavideo_core::Chroma::Yuv420 && id == "legacy" {
                        ui.colored_label(Pal::of(ui).warn(), tf!("H.264 の {} は再生できる環境が限られます (レガシー向けなら 4:2:0 を推奨)", chroma.short()));
                    }
                    let no_encoder = !self.custom && !self.is_custom() && !self.audio_only() && avail.as_ref().is_some_and(|av| !av.contains(&self.backend));
                    // custom: 組み合わせを実際に書き出して確かめる（合わなければ書き出さない）
                    let custom_check = self.is_custom().then(|| {
                        let pending = self.cf.video.is_none() && !self.custom;
                        if pending { None } else { self.check_custom(doc, self.final_args(doc)) }
                    });
                    let custom_blocked = match &custom_check {
                        Some(None) => {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label(RichText::new(tr!("この組み合わせで書き出せるか、ffmpeg で確かめています")).small().weak());
                            });
                            ctx.request_repaint_after(std::time::Duration::from_millis(200));
                            true
                        }
                        Some(Some(Err(e))) => {
                            ui.colored_label(Pal::of(ui).warn(), tf!("この組み合わせでは書き出せません: {e}"));
                            if ui.button(tr!("もう一度確かめる")).on_hover_text(tr!("ほかの書き出しで GPU が埋まっていたときなど、一時的な失敗ならやり直せます")).clicked() {
                                self.recheck_custom(doc, &self.final_args(doc));
                            }
                            true
                        }
                        Some(Some(Ok(()))) => {
                            ui.label(RichText::new(tr!("この組み合わせで書き出せることを ffmpeg で確かめました")).small().weak());
                            false
                        }
                        None => false,
                    };
                    // 音声なしなら、ビットパーフェクトで書き出せない箇所があっても書き出せる
                    let checked = crate::bitperfect_ui::check(doc).filter(|_| !presets::args_no_audio(&self.encoder_args()));
                    let bp_blocked = checked.as_ref().is_some_and(|r| r.is_err());
                    // ビットパーフェクト: 出力の形式に素材のままの音声 (PCM など) を入れられるか (MP4 の PCM・WebM など。書き出す前に止める)
                    let bp_format = checked.as_ref().and_then(|r| r.as_ref().as_ref().ok().map(|plan| plan.sample)).and_then(|sample| {
                        let mut a = self.final_args(doc);
                        lemonteavideo_render::bitperfect::fix_encoder_args(&mut a, sample, std::path::Path::new(self.output.trim())).err().map(|e| format!("{e:#}"))
                    });
                    if let Some(e) = &bp_format {
                        ui.colored_label(Pal::of(ui).warn(), tf!("書き出せません: {e}"));
                    }
                    crate::plugin_ui::post_export_section(ui);
                    let can = !too_big_for_h264 && !av1_444 && !no_encoder && !bp_blocked && bp_format.is_none() && !custom_blocked && !self.output.trim().is_empty();
                    let (go, queue) = ui
                        .horizontal(|ui| {
                            let go = !self.queue_only && ui.add_enabled(can && self.job.is_none(), lemonteavideo_ui::theme::primary_button(ui, tr!("書き出す"))).on_disabled_hover_text(if self.job.is_some() { tr!("書き出し中です") } else { tr!("今の設定では書き出せません (理由は上に出ています)") }).clicked();
                            let queue = if self.queue_only { ui.add_enabled(can, lemonteavideo_ui::theme::primary_button(ui, tr!("キューに入れる"))) } else { ui.add_enabled(can, egui::Button::new(tr!("キューに入れる"))) }.on_hover_text(tr!("今のタイムラインと設定を書き出しのキューに送ります。キューの画面 (開いていなければ開きます) で、入れた順に書き出します")).on_disabled_hover_text(tr!("今の設定では書き出せないので、キューにも入れられません (理由は上に出ています)")).clicked();
                            (go, queue)
                        })
                        .inner;
                    if go {
                        self.start(doc);
                        self.remember_output_dir();
                    }
                    if queue {
                        self.remember_output_dir();
                        self.enqueue(doc, false);
                    }
                });
            });
            });
        });
        self.open = open;
        self.poll();
    }

    /// 右の「まとめ」: 何をどう書き出すか (形式・映像・音声・範囲) を短い行で
    fn summary_ui(&self, ui: &mut egui::Ui, doc: &Doc, audio_only: bool, bitperfect: bool) {
        let st = &doc.seq().settings;
        let mut rows: Vec<(&str, String)> = Vec::new();
        let fmt = match self.preset_ref() {
            Some(p) if presets::is_audio_only(p) => tf!("{} (音声のみ)", p.id),
            Some(p) => format!("{}  {}", p.id, presets::backend_label(p, self.backend)),
            None => format!("{CUSTOM_ID}  {}", self.cf.video.as_deref().unwrap_or("")),
        };
        rows.push((tr!("形式"), if self.custom { tf!("{fmt} (ffmpeg の引数を直接)") } else { fmt }));
        if !audio_only {
            let (w, h) = self.size.dims((st.width, st.height)).unwrap_or((st.width, st.height));
            let fps = lemonteavideo_render::out_frame_rate(st.frame_rate, self.out_fps(doc));
            let chroma = self.chroma.unwrap_or(st.chroma);
            let depth = self.bit_depth.unwrap_or(st.bit_depth);
            rows.push((tr!("映像"), format!("{} ({w}x{h})  {}\n{}  {}", crate::labels::resolution_label(w, h), crate::labels::fps_label(fps), chroma.short(), depth.label())));
        }
        let no_audio = presets::args_no_audio(&self.encoder_args());
        let audio = if no_audio {
            tr!("なし").to_string()
        } else if bitperfect {
            match crate::bitperfect_ui::check(doc).as_deref() {
                Some(Ok(plan)) => tf!("{} {} (素材のまま)", match self.bp_resolved(doc) {
                    BpCodec::Flac if plan.sample.flac_ok() => "FLAC",
                    BpCodec::WavPack if plan.sample.wavpack_ok() && lemonteavideo_render::bitperfect::wavpack_ext_ok(&self.output_ext()) => "WavPack",
                    _ => "PCM",
                }, plan.sample.label()),
                _ => tr!("ビットパーフェクト (書き出せない箇所あり)").to_string(),
            }
        } else {
            let opts = self.preset_ref().map(|p| presets::audio_options_for(p, self.processing)).unwrap_or_default();
            opts.get(self.audio).or(opts.first()).map(|o| o.0.to_string()).unwrap_or_else(|| tr!("custom の指定").into())
        };
        rows.push((tr!("音声"), if no_audio { audio } else { format!("{audio}\n{} Hz  {}", st.sample_rate, st.audio_layout.label()) }));
        let secs = match self.range {
            Range::All => doc.duration(),
            Range::InOut => doc.out_point.unwrap_or(doc.duration()) - doc.in_point.unwrap_or(0.0),
        }
        .max(0.0);
        let t = secs.round() as u64;
        let len = format!("{}:{:02}:{:02}", t / 3600, t / 60 % 60, t % 60);
        rows.push((tr!("範囲"), format!("{}  ({len})", if self.range == Range::All { tr!("全体") } else { tr!("イン〜アウト") })));
        egui::Grid::new("export-summary").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
            for (k, v) in rows {
                ui.label(RichText::new(k).weak());
                ui.label(v);
                ui.end_row();
            }
        });
    }

    /// 自己テスト用 (`--autotest-export-queue`): 今の設定の入り点〜出点を、同じ保存先 `output` で 2 つキューに入れる
    /// (2 つ目は「名前 (2)」になる。キューの画面は立ち上げない)
    pub fn queue_test(&mut self, doc: &Doc, output: &std::path::Path) {
        self.range = Range::InOut;
        self.queue_only = true;
        for _ in 0..2 {
            self.output = output.display().to_string();
            self.enqueue(doc, false);
            println!("autotest: [キュー] {}", self.last_message.clone().unwrap_or_default());
        }
    }

    /// 自己テスト用: 今の設定で、入り点〜出点を `output` に書き出し始める
    pub fn start_test(&mut self, doc: &Doc, output: &std::path::Path) {
        self.output = output.display().to_string();
        // 動画サイト向け: 画面と同じくタイムライン全体を
        if self.site_mode {
            self.start_site(doc);
            return;
        }
        self.range = Range::InOut;
        // custom: 画面と同じく、組み合わせを確かめてから（合わなければ書き出さない）
        if self.is_custom() {
            let args = self.final_args(doc);
            let (_, ext, w, h, pix_fmt, rate, channels) = self.check_params(doc, &args);
            if let Err(e) = custom::check(&lemonteavideo_media::builder::find_ffmpeg(), &args, &ext, w, h, pix_fmt, rate, channels) {
                self.last_message = Some(tf!("この組み合わせでは書き出せません: {e}"));
                return;
            }
        }
        self.start(doc);
    }


    fn start(&mut self, doc: &Doc) {
        let (label, s) = self.settings(doc);
        self.launch(doc, label, s);
    }

    /// 書き出しのフレームレート（タイムラインより低いときだけ Some。音声だけの書き出しは None）
    fn out_fps(&self, doc: &Doc) -> Option<lemonteavideo_core::Rational> {
        self.frame_rate.filter(|r| !self.audio_only() && *r < doc.seq().settings.frame_rate)
    }

    /// 今の設定から、書き出しの中身を決める（すぐ書き出すときもキューに入れるときも同じ）
    fn settings(&mut self, doc: &Doc) -> (String, JobSettings) {
        let seq = doc.seq();
        let st = &seq.settings;
        let size = self.size.dims((st.width, st.height));
        let range = match self.range {
            Range::All => None,
            Range::InOut => Some((doc.in_point.unwrap_or(0.0), doc.out_point.unwrap_or(doc.duration()))),
        };
        let (pw, ph) = size.unwrap_or((st.width, st.height));
        let label = format!("{} → {} ({})", seq.name, file_name(&self.output), Self::preset_id(self.preset));
        let s = JobSettings {
            timeline_id: seq.id.clone(),
            output: PathBuf::from(self.output.trim()),
            decode: export_queue::decode_id(self.decode).into(),
            use_gpu: self.use_gpu,
            kind: JobKind::Normal {
                encoder_args: self.final_args(doc),
                range,
                size,
                use_proxy: self.use_proxy,
                chroma: self.chroma,
                bit_depth: self.bit_depth,
                chapters: self.chapters,
                audio_only: self.audio_only(),
                frame_rate: self.out_fps(doc),
            },
            timeline_name: seq.name.clone(),
            duration: range.map(|(a, b)| b - a).unwrap_or(doc.duration()),
            width: pw,
            height: ph,
            frame_rate: lemonteavideo_render::out_frame_rate(st.frame_rate, self.out_fps(doc)).as_f64(),
            sample_rate: st.sample_rate,
            channels: st.audio_layout.channels() as u32,
        };
        (label, s)
    }

    /// 書き出し始める（今のプロジェクトの写しを、別のスレッドで）
    fn launch(&mut self, doc: &Doc, label: String, s: JobSettings) {
        if let Err(e) = check_output_dir(&s.output) {
            self.last_message = Some(tf!("書き出せません: {e}"));
            return;
        }
        let (project, path) = (doc.editor.project.clone(), doc.path.clone());
        let output = s.output.clone();
        let timeline_id = s.timeline_id.clone();
        let post = Arc::new(Mutex::new(None));
        let cancel = Arc::new(AtomicBool::new(false));
        let pause = Arc::new(export_queue::Pause::default());
        let progress = Arc::new(Mutex::new(lemonteavideo_render::Progress::default()));
        let result = Arc::new(Mutex::new(None));
        let (p2, post2, c2, pa2, r2) = (progress.clone(), post.clone(), cancel.clone(), pause.clone(), result.clone());
        let project_name = doc.path.as_ref().and_then(|p| p.file_stem()).map(|x| x.to_string_lossy().into_owned()).unwrap_or_else(|| tr!("無題").into());
        std::thread::spawn(move || {
            let t0 = Instant::now();
            let r = export_queue::run(&project, path.clone(), &s, &p2, &post2, &c2, &pa2);
            // 書き出しのキューの画面の履歴にも残す (キューを通らない書き出し。そこから「もう一度」でキューに入れられる)
            if export_queue::history_enabled() {
                let el = t0.elapsed().saturating_sub(pa2.paused_for()).as_secs_f64();
                let (state, message) = match &r {
                    Ok(rep) => (JobState::Done, rep.summary(&s.output, el)),
                    Err(_) if c2.load(Ordering::Relaxed) => (JobState::Cancelled, tr!("中止しました").to_string()),
                    Err(e) => (JobState::Failed, tf!("書き出せませんでした: {e}")),
                };
                let job = QueueJob {
                    label: format!("{project_name} / {label}"),
                    project_path: path,
                    project: lemonteavideo_core::io::to_string(&project),
                    settings: s.clone(),
                    state,
                    message,
                    history: true,
                    direct: true,
                    finished: String::new(),
                };
                if let Err(e) = export_queue::record_direct(job) {
                    eprintln!("書き出しの履歴を書けません: {e}");
                }
            }
            *r2.lock().unwrap() = Some(r);
        });
        self.job = Some(Job { post, progress, cancel, pause, result, output, started: Instant::now(), timeline_id, doc_id: doc.id });
        self.last_message = None;
    }

    /// 今の設定と今のプロジェクトの写しを、書き出しのキュー（`export_queue`）に入れる（`site` は動画サイト向けの画面）。
    /// 保存先がキューで待っているものと同じなら「名前 (2)」にする。キューの画面が開いていなければ立ち上げる
    fn enqueue(&mut self, doc: &Doc, site: bool) {
        let want = PathBuf::from(self.output.trim());
        if let Err(e) = check_output_dir(&want) {
            self.last_message = Some(tf!("キューに入れられません: {e}"));
            return;
        }
        self.output = export_queue::unique_output(&want, &export_queue::taken_outputs()).display().to_string();
        let (label, s) = if site { self.settings_site(doc) } else { self.settings(doc) };
        let project_name = doc.path.as_ref().and_then(|p| p.file_stem()).map(|x| x.to_string_lossy().into_owned()).unwrap_or_else(|| tr!("無題").into());
        let job = QueueJob {
            label: format!("{project_name} / {label}"),
            project_path: doc.path.clone(),
            project: lemonteavideo_core::io::to_string(&doc.editor.project),
            settings: s,
            state: JobState::Waiting,
            message: String::new(),
            history: false,
            direct: false,
            finished: String::new(),
        };
        let r = export_queue::submit(&job).and_then(|_| if self.queue_only { Ok(()) } else { export_queue::launch() });
        self.last_message = Some(match r {
            Ok(()) if self.queue_only => tf!("キューに入れました: {}", job.label),
            Ok(()) => tf!("キューに入れました (キューの画面で書き出します): {}", job.label),
            Err(e) => e,
        });
        // 次も既定の保存先から
        self.output.clear();
        self.auto = None;
    }

    pub fn poll(&mut self) {
        let Some(job) = &self.job else { return };
        let Some(r) = job.result.lock().unwrap().take() else { return };
        let el = job.started.elapsed().saturating_sub(job.pause.paused_for()).as_secs_f64();
        self.last_message = Some(match r {
            Ok(r) => {
                // 次の書き出しは、また既定 (タイムラインの名前と記憶したフォルダ) から
                self.output.clear();
                self.auto = None;
                self.auto_dir = None;
                r.summary(&job.output, el)
            }
            Err(e) => tf!("書き出せませんでした: {e}"),
        });
        self.job = None;
    }
}

/// WAV (音声のみ) の大きさの目安の文: 長さ `secs` 秒・タイムラインのサンプリングレート・チャンネル数・深さから。
/// 4 GB を超えるなら RF64 で書くことも出す。ビットパーフェクトなら素材の深さ・チャンネル数
/// 書き出しの画面の左 (設定) と右 (まとめ・出力先・ボタン) の幅、項目名の列の幅
const LEFT_W: f32 = 560.0;
const RIGHT_W: f32 = 300.0;
const LABEL_W: f32 = 110.0;

/// 並びが変わっても同じ部品とみなすボタン (egui は、押したときと離したときの部品の番号が違うとクリックにしない。
/// 番号は並び順で決まるので、エンコーダーの確認の途中などで上の行が増減すると、押しても何も起きないことがあった)
fn stable_button(ui: &mut egui::Ui, name: &str, text: &str) -> egui::Response {
    ui.scope_builder(egui::UiBuilder::new().scope_id(egui::Id::unique(name)), |ui| ui.button(text)).inner
}

/// 書き出す前に、保存先のフォルダがあるか確かめる（なければ、音声を作り終えてから失敗してしまう）
fn check_output_dir(out: &std::path::Path) -> Result<(), String> {
    match out.parent() {
        Some(d) if !d.as_os_str().is_empty() && !d.is_dir() => Err(tf!("保存先のフォルダがありません: {}", d.display())),
        _ if out.is_dir() => Err(tf!("保存先と同じ名前のフォルダがあります: {}", out.display())),
        _ => Ok(()),
    }
}

/// 設定の見出し (「形式」「映像」など)
fn section(ui: &mut egui::Ui, title: &str) {
    ui.add_space(6.0);
    ui.label(RichText::new(title).strong().size(15.0));
    ui.separator();
}

fn wav_size_note(args: &[String], bp: Option<&lemonteavideo_render::bitperfect::Plan>, doc: &Doc, secs: f64) -> String {
    let st = &doc.seq().settings;
    let (bytes, ch, rate) = match bp {
        Some(p) => (p.sample.bytes() as u64, p.channels as u64, p.rate as u64),
        None => {
            let codec = args.windows(2).rfind(|w| w[0] == "-c:a").map(|w| w[1].as_str()).unwrap_or("");
            let ch = lemonteavideo_render::mixer::mix_layout(&doc.editor.project, &doc.seq_id).channels() as u64;
            (presets::pcm_bytes(codec).unwrap_or(2), ch, st.sample_rate.max(1) as u64)
        }
    };
    let total = (secs * rate as f64).round() as u64 * ch * bytes;
    let gb = total as f64 / 1e9;
    let size = if gb >= 1.0 { format!("{gb:.2} GB") } else { format!("{:.0} MB", (total as f64 / 1e6).max(1.0)) };
    let how = if presets::wav_rf64_mode(total, presets::WAV_RIFF_LIMIT) == "always" { tr!("4 GB を超えるので RF64 で書きます") } else { tr!("4 GB を超えるときは RF64 で書きます") };
    tf!("約 {size} ({rate} Hz・{ch}ch)。{how}")
}

/// 音声の項目が「音声なし」で押せないときの説明
fn no_audio_why() -> &'static str {
    tr!("「音声なし」がオンなので使いません")
}

/// 「音声なし」のチェック（通常の画面と動画サイト向けの画面で同じ）。音声だけの形式 (`audio_only`) では外した形で押せなくする（選んだ値は変えない）
fn no_audio_ui(ui: &mut egui::Ui, on: &mut bool, audio_only: bool) {
    if audio_only {
        ui.add_enabled(false, egui::Checkbox::new(&mut false, tr!("音声なし"))).on_disabled_hover_text(tr!("音声だけの形式では選べません"));
    } else {
        ui.checkbox(on, tr!("音声なし")).on_hover_text(tr!("音声トラックを入れずに、映像だけを書き出します"));
    }
}

/// 「ディザ」の選択（通常の画面と動画サイト向けの画面で同じ）。`why` は選べないときの理由
fn dither_ui(ui: &mut egui::Ui, dither: &mut Option<bool>, enabled: bool, why: &str) {
    ui.vertical(|ui| {
        ui.add_enabled_ui(enabled, |ui| {
            ui.horizontal(|ui| {
                ui.radio_value(dither, None, tr!("自動")).on_hover_text(tr!("16-bit 以下の PCM にするときだけ掛けます (小さな音・消えていく音の粗い段を細かいノイズに変えます)"));
                ui.radio_value(dither, Some(true), tr!("掛ける")).on_hover_text(tr!("24-bit などの PCM でも掛けます"));
                ui.radio_value(dither, Some(false), tr!("掛けない")).on_hover_text(tr!("16-bit の PCM でも掛けずに丸めます"));
            });
        })
        .response
        .on_disabled_hover_text(why);
        ui.label(RichText::new(tr!("プラグインでディザを掛けるときは「掛けない」を選んでください")).small().weak());
    });
}

/// ショート投稿の自動の合わせ方: 前に合わせたときと (タイムライン, サイト, ショートに向くか) が変わったら、向くかどうかに合わせる。
/// 変わらなければ今の選択のまま（自動で入れたあとに手で外せる）
fn auto_short(last: &mut Option<(String, sites::Site, bool)>, key: (String, sites::Site, bool), cur: bool) -> bool {
    if last.as_ref() == Some(&key) {
        return cur;
    }
    let fits = key.2;
    *last = Some(key);
    fits
}

/// 動画サイト向けの書き出しの拡張子（どのサイトも MOV）
const SITE_EXT: &str = "mov";

impl ExportUi {
    /// 保存先を OS のダイアログで選ぶ（今の形式の拡張子）。`edit` は出力先の入力欄（あれば、新しいパスを頭から表示し直す）
    fn browse_output(&mut self, ctx: &egui::Context, edit: Option<egui::Id>) {
        let ext = self.extension().to_string();
        let ext = ext.as_str();
        let cur = PathBuf::from(self.output.trim());
        let mut dlg = rfd::FileDialog::new().add_filter(ext, &[ext]).set_file_name(cur.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
        if let Some(dir) = cur.parent().filter(|d| d.is_dir()) {
            dlg = dlg.set_directory(dir);
        }
        if let Some(p) = dlg.save_file() {
            self.output = p.display().to_string();
            // 入力欄のカーソル・スクロールの位置を捨てて、新しいパスを頭から表示し直す
            if let Some(id) = edit {
                if egui::TextEdit::load_state(ctx, id).is_some() {
                    egui::text_edit::TextEditState::default().store(ctx, id);
                }
            }
            ctx.request_repaint();
        }
    }

    /// 既定から保存先を変えて書き出したら、そのフォルダを記憶する（自己テストの置き換えのときは記憶しない）
    fn remember_output_dir(&mut self) {
        if self.dir_override.is_none() {
            let videos = self.videos();
            let remembered = self.remembered();
            self.remember = crate::export_dest::remember_dir(std::path::Path::new(self.output.trim()), Some(&remembered), videos.as_deref());
        }
    }

    /// 動画サイト向けの画面: サイト・アカウントの種類・ショート投稿・高音質・音声なしと保存先（ほかの音声の項目は「音声の詳細」に畳む）。書き出せないときはその理由
    fn site_ui(&mut self, ui: &mut egui::Ui, doc: &mut Doc) {
        let mut browse = false;
        let mut loud = None;
        let (tw, th) = (doc.seq().settings.width, doc.seq().settings.height);
        let bit_perfect = doc.seq().settings.audio_processing == lemonteavideo_core::AudioProcessing::BitPerfect;
        // 縦型・正方形で 3 分以内のタイムラインは、自動でショート投稿にする（タイムライン・サイト・向くかどうかが変わったときだけ）
        // タイムラインの情報 (ビットパーフェクトを調べた結果はタイムラインの上の帯と使い回す)
        let checked = crate::bitperfect_ui::check(doc);
        let source = sites::Source::of_checked(&doc.editor.project, &doc.seq().id, checked.as_deref());
        let fits = source.as_ref().is_some_and(|s| sites::short_fits(self.site.profile(), s));
        self.site.short = auto_short(&mut self.short_auto, (doc.seq().id.clone(), self.site.site, fits), self.site.short);
        let o = &mut self.site;
        // ショート投稿の行の幅は、いちばん広くなる形 (「ショート投稿 (3 分まで)」と横長のタイムラインの理由) に合わせて決めておく
        // (サイト・タイムラインが変わっても窓の幅が動かない)
        let tw_of = |ui: &egui::Ui, t: &str, style: egui::TextStyle| ui.fonts_mut(|f| f.layout_no_wrap(t.to_string(), style.resolve(ui.style()), egui::Color32::WHITE).size().x);
        let sp = ui.spacing().clone();
        let short_row_w = sp.icon_width + sp.icon_spacing + tw_of(ui, tr!("ショート投稿 (3 分まで)"), egui::TextStyle::Body) + sp.item_spacing.x + tw_of(ui, lemonteavideo_i18n::tr(sites::SHORT_NEEDS_PORTRAIT), egui::TextStyle::Small) + 16.0;
        egui::Grid::new("export-site").num_columns(2).min_col_width(84.0).spacing([12.0, 10.0]).show(ui, |ui| {
            ui.label(tr!("サイト"));
            ui.horizontal(|ui| {
                for s in sites::Site::ALL {
                    let b = egui::Button::selectable(o.site == s, RichText::new(s.label()).size(15.0)).min_size(egui::vec2(112.0, 32.0));
                    if ui.add(b).clicked() {
                        o.site = s;
                    }
                }
            });
            ui.end_row();
            // アカウント・ショート投稿・高音質は、サイトを切り替えても画面が動かないよう、どのサイトにも出す (選べないものは押せなくする)
            ui.label(tr!("アカウント"));
            ui.horizontal(|ui| {
                if o.site.has_accounts() {
                    for a in sites::Account::ALL {
                        ui.radio_value(&mut o.account, a, a.label());
                    }
                } else {
                    // アカウントの種類で上限が変わらないサイト: どちらも選ばない形で押せなくする (選んだ値は変えない)
                    for a in sites::Account::ALL {
                        ui.add_enabled(false, egui::RadioButton::new(false, a.label())).on_disabled_hover_text(tr!("このサイトは、アカウントの種類で上限が変わりません"));
                    }
                }
            });
            ui.end_row();
            ui.label("");
            match o.profile().short_seconds {
                Some(short) => {
                    // ショート投稿は縦型・正方形のタイムラインだけ。横長では外して押せなくし、理由を出す
                    let ok = sites::short_allowed(tw, th);
                    if !ok {
                        o.short = false;
                    }
                    ui.horizontal(|ui| {
                        ui.set_min_width(short_row_w);
                        ui.add_enabled(ok, egui::Checkbox::new(&mut o.short, tf!("ショート投稿 ({} まで)", sites::duration_label(short))));
                        if !ok {
                            ui.label(RichText::new(lemonteavideo_i18n::tr(sites::SHORT_NEEDS_PORTRAIT)).small().weak());
                        }
                    });
                }
                None => {
                    // ショート投稿のないサイト: 外した形で押せなくする (選んだ値は変えない。書き出しはショートの上限を使わない)
                    let mut off = false;
                    ui.horizontal(|ui| {
                        ui.set_min_width(short_row_w);
                        ui.add_enabled(false, egui::Checkbox::new(&mut off, tr!("ショート投稿"))).on_disabled_hover_text(tr!("このサイトには、ショート投稿がありません"));
                    });
                }
            }
            ui.end_row();
            // 高音質: 表記をそろえるため、どのサイトにも出す。選べないときは決まった形で押せなくする
            // （選んだ値は変えない。書き出しの設定はこれまでどおり `sites::plan` が決める）
            ui.label(tr!("音声"));
            let fixed = match o.profile().audio {
                sites::AudioRule::Pcm => Some((true, tr!("このサイトでは、音声をいつも PCM (圧縮しない音声) で書き出します"))),
                sites::AudioRule::Auto => Some((false, tr!("このサイトでは、投稿したあとに音声が AAC 128kbps に変換され高い音が削られるため、高音質になりません"))),
                sites::AudioRule::PcmOrAac if bit_perfect => Some((true, tr!("音声の内部処理がビットパーフェクトのため、音声をいつも素材のままの PCM で書き出します"))),
                sites::AudioRule::PcmOrAac => None,
            };
            // 「音声なし」のときは、ほかの音声の項目を押せなくする (選んだ値は残す)
            let fixed = if o.no_audio { Some((fixed.map_or(o.high_quality, |f| f.0), no_audio_why())) } else { fixed };
            ui.horizontal(|ui| {
                match fixed {
                    Some((on, why)) => {
                        let mut on = on;
                        ui.add_enabled(false, egui::Checkbox::new(&mut on, tr!("高音質"))).on_disabled_hover_text(why);
                    }
                    None => {
                        ui.checkbox(&mut o.high_quality, tr!("高音質"))
                            .on_hover_text(tr!("音声を必ず PCM (圧縮しない音声) で書き出します。オフのときは、長い動画で大きさの上限に収まるように自動で AAC にします"));
                    }
                }
                ui.add_space(12.0);
                no_audio_ui(ui, &mut o.no_audio, false);
            });
            ui.end_row();
            // ほかの音声の項目 (ディザ・音量の仕上げ) は畳んでおき、要るときに開く
            ui.label("");
            ui.add_enabled_ui(!o.no_audio, |ui| {
            egui::CollapsingHeader::new(tr!("音声の詳細")).id_salt("export-site-audio").default_open(self.site_audio_open).show(ui, |ui| {
            egui::Grid::new("export-site-audio").num_columns(2).spacing([12.0, 10.0]).show(ui, |ui| {
            // ディザ: 書き出しの設定が整数の PCM になるときだけ選べる。どのサイトにも出す (切り替えても画面が動かないように)
            ui.label(tr!("ディザ"));
            let pcm = source.as_ref().and_then(|s| sites::plan(o.profile(), o, s).ok()).is_some_and(|p| matches!(p.audio, sites::Audio::Pcm(c) if !c.starts_with("pcm_f")));
            let why = if o.no_audio { no_audio_why() } else if bit_perfect { tr!("音声の内部処理がビットパーフェクトのため、素材のサンプルのまま書き出します") } else { tr!("今の設定では、音声が整数の PCM にならないため使いません (浮動小数点の PCM・AAC には掛けません)") };
            dither_ui(ui, &mut o.dither, (pcm && !bit_perfect) || o.no_audio, why);
            ui.end_row();
            // 音量の仕上げ (通常の画面と同じ。タイムラインの設定なので、どちらの画面で変えても同じ)
            ui.label(tr!("音量の仕上げ"));
            loud = loudness_row(ui, doc);
            ui.end_row();
            });
            });
            });
            ui.end_row();
            ui.label(tr!("保存先"));
            ui.horizontal(|ui| {
                browse = stable_button(ui, "export-browse-site", tr!("参照...")).on_hover_text(tr!("保存する場所とファイル名を選びます。別のフォルダに書き出すと、次からそのフォルダが既定になります")).clicked();
                ui.add(egui::Label::new(RichText::new(self.output.trim()).small().weak()).wrap());
            });
            ui.end_row();
        });
        if browse {
            self.browse_output(ui.ctx(), None);
        }
        if loud.is_some() {
            self.pending_loudness = loud;
        }
        ui.add_space(6.0);
        let plan = source.ok_or_else(|| tr!("タイムラインがありません").to_string()).and_then(|s| sites::plan(self.site.profile(), &self.site, &s));
        if let Err(e) = &plan {
            ui.colored_label(Pal::of(ui).warn(), e);
        }
        let po = lemonteavideo_render::proxy_only_count(&doc.editor.project, |p| crate::file_check::exists(p));
        if po > 0 {
            ui.colored_label(Pal::of(ui).warn(), tf!("元素材が見つからない素材が {po} 個あります。その素材はプロキシ画質で書き出されます"));
        }
        if let Some(m) = &self.last_message {
            ui.label(RichText::new(m).small());
        }
        let can = plan.is_ok() && !self.output.trim().is_empty();
        let (go, queue) = ui
            .horizontal(|ui| {
                let go = !self.queue_only && ui.add_enabled(can && self.job.is_none(), lemonteavideo_ui::theme::primary_button(ui, tr!("書き出す"))).on_disabled_hover_text(if self.job.is_some() { tr!("書き出し中です") } else { tr!("今の設定では書き出せません (理由は上に出ています)") }).clicked();
                let queue = if self.queue_only { ui.add_enabled(can, lemonteavideo_ui::theme::primary_button(ui, tr!("キューに入れる"))) } else { ui.add_enabled(can, egui::Button::new(tr!("キューに入れる"))) }.on_hover_text(tr!("今のタイムラインと設定を書き出しのキューに送ります。キューの画面 (開いていなければ開きます) で、入れた順に書き出します")).on_disabled_hover_text(tr!("今の設定では書き出せないので、キューにも入れられません (理由は上に出ています)")).clicked();
                (go, queue)
            })
            .inner;
        if go {
            self.start_site(doc);
            self.remember_output_dir();
        }
        if queue {
            self.remember_output_dir();
            self.enqueue(doc, true);
        }
    }

    /// 動画サイト向けに書き出し始める（タイムライン全体。設定は `sites::export` が決め、上限を超えていれば下げて書き直す）
    fn start_site(&mut self, doc: &Doc) {
        let (label, s) = self.settings_site(doc);
        self.launch(doc, label, s);
    }

    /// 動画サイト向けの書き出しの中身（大きさは書き出しで決まるので、タイムラインの大きさを入れておく）
    fn settings_site(&mut self, doc: &Doc) -> (String, JobSettings) {
        let seq = doc.seq();
        let st = &seq.settings;
        let label = tf!("{} → {} (動画サイト向け)", seq.name, file_name(&self.output));
        let o = self.site;
        let options = format!(
            "{},{}{}{}{}{}",
            o.site.id(),
            if o.account == sites::Account::Premium { "premium" } else { "free" },
            if o.short { ",short" } else { "" },
            if o.high_quality { ",hq" } else { "" },
            match o.dither {
                None => "",
                Some(true) => ",dither",
                Some(false) => ",nodither",
            },
            if o.no_audio { ",noaudio" } else { "" }
        );
        let s = JobSettings {
            timeline_id: seq.id.clone(),
            output: PathBuf::from(self.output.trim()),
            decode: export_queue::decode_id(self.decode).into(),
            use_gpu: self.use_gpu,
            kind: JobKind::Site { options },
            timeline_name: seq.name.clone(),
            duration: doc.duration(),
            width: st.width,
            height: st.height,
            frame_rate: st.frame_rate.as_f64(),
            sample_rate: st.sample_rate,
            channels: st.audio_layout.channels() as u32,
        };
        (label, s)
    }

    /// 出力先の拡張子を今の形式に合わせる（既定のままの出力先なら、既定として追いかけ続ける）
    fn set_output_extension(&mut self) {
        let was_auto = self.auto.as_deref() == Some(self.output.as_str());
        let ext = self.extension().to_string();
        if self.output.trim().is_empty() || ext.is_empty() {
            return;
        }
        self.output = PathBuf::from(&self.output).with_extension(ext).display().to_string();
        if was_auto {
            self.auto = Some(self.output.clone());
        }
    }

    /// 形式「custom」の欄: コンテナ・映像のエンコーダーと引数・音声のエンコーダーと引数
    fn custom_rows(&mut self, ui: &mut egui::Ui, bitperfect: bool) {
        let caps = self.caps.lock().unwrap().clone();
        let Some(caps) = caps else {
            ui.label(tr!("コンテナ"));
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(RichText::new(tr!("ffmpeg で使えるコンテナ・エンコーダーを調べています")).small().weak());
            });
            ui.end_row();
            return;
        };
        // コンテナ
        ui.label(tr!("コンテナ"));
        let muxers: Vec<(String, String)> = caps.muxers.iter().map(|m| (m.name.clone(), format!(".{}  {} ({})", m.ext(), m.long_name, m.name))).collect();
        let cur = muxers.iter().find(|m| m.0 == self.cf.muxer).map(|m| m.1.clone()).unwrap_or_else(|| self.cf.muxer.clone());
        if let Some(m) = pick(ui, "custom-muxer", &cur, &mut self.cf.filter[0], &muxers) {
            if let Some(mx) = caps.muxer(&m) {
                self.cf.muxer = m;
                self.cf.ext = mx.ext().to_string();
                self.set_output_extension();
            }
        }
        ui.end_row();
        // 映像
        ui.label(tr!("映像"));
        ui.vertical(|ui| {
            let items: Vec<(String, String)> = caps.video.iter().map(|e| (e.name.clone(), enc_label(e))).collect();
            let name = self.cf.video.clone().unwrap_or_default();
            let cur = if name.is_empty() { tr!("AV1 (使えるエンコーダーを確認中)").to_string() } else { items.iter().find(|i| i.0 == name).map(|i| i.1.clone()).unwrap_or(name) };
            if let Some(v) = pick(ui, "custom-video", &cur, &mut self.cf.filter[1], &items) {
                self.cf.video_args = custom::recommended_video_args(&v);
                self.cf.video = Some(v);
            }
            args_row(ui, &mut self.cf.video_args, &custom::recommended_video_args(self.cf.video.as_deref().unwrap_or(UNRESOLVED_AV1)), tr!("映像の引数"));
        });
        ui.end_row();
        // 音声（ビットパーフェクトのときは下の欄で素材のまま）
        if bitperfect {
            return;
        }
        // 「音声なし」と同じ状態を使う: 一覧の「なし」を選ぶとチェックが入り、チェックが入っている間はここを押せなくする
        // (下の引数の欄は残す。チェックを押したときに画面が動かないように)
        let silent = self.silent();
        ui.add_enabled(!silent, egui::Label::new(tr!("音声")));
        ui.add_enabled_ui(!silent, |ui| ui.vertical(|ui| {
            const PCM: &str = "\u{1}pcm";
            const NONE: &str = "\u{1}none";
            let mut items: Vec<(String, String)> =
                vec![(PCM.into(), tf!("PCM (タイムラインに合わせる: {})", custom::timeline_pcm(self.processing))), (NONE.into(), tr!("なし (映像だけ)").into())];
            // 64-bit float の PCM は 32-bit float のタイムラインでは出さない (選んであったらタイムラインに合わせる PCM に戻す)
            let f64_ok = presets::f64_audio_ok(self.processing);
            if matches!(&self.cf.audio, custom::Audio::Encoder(e) if !f64_ok && presets::is_f64_pcm(e)) {
                self.cf.audio = custom::Audio::TimelinePcm;
                self.cf.audio_args.clear();
            }
            items.extend(caps.audio.iter().filter(|e| f64_ok || !presets::is_f64_pcm(&e.name)).map(|e| (e.name.clone(), enc_label(e))));
            let key = match &self.cf.audio {
                _ if silent => NONE.to_string(),
                custom::Audio::TimelinePcm => PCM.to_string(),
                custom::Audio::Encoder(e) => e.clone(),
            };
            let cur = items.iter().find(|i| i.0 == key).map(|i| i.1.clone()).unwrap_or(key);
            match pick(ui, "custom-audio", &cur, &mut self.cf.filter[2], &items) {
                Some(a) if a == NONE => self.no_audio = true,
                Some(a) => {
                    self.cf.audio = if a == PCM { custom::Audio::TimelinePcm } else { custom::Audio::Encoder(a.clone()) };
                    self.cf.audio_args = custom::recommended_audio_args(&a).to_string();
                }
                None => {}
            }
            match &self.cf.audio {
                custom::Audio::Encoder(e) if e == custom::COREAUDIO_AAC => aac_settings_ui(ui, &mut self.aac),
                custom::Audio::Encoder(e) => {
                    let rec = custom::recommended_audio_args(e);
                    args_row(ui, &mut self.cf.audio_args, rec, tr!("音声の引数"));
                }
                custom::Audio::TimelinePcm => {
                    ui.label(RichText::new(tr!("音声の内部処理の形式のまま書き出します (変換しない)")).small().weak());
                }
            }
        }))
        .response
        .on_disabled_hover_text(no_audio_why());
        ui.end_row();
    }
}

/// エンコーダーの一覧の表示（試験的なものは印を付ける）
fn enc_label(e: &custom::Encoder) -> String {
    format!("{}  {}{}", e.name, e.long_name, if e.experimental { tr!(" (試験的)") } else { "" })
}

/// 引数の欄と「標準に戻す」
fn args_row(ui: &mut egui::Ui, args: &mut String, recommended: &str, hint: &str) {
    ui.horizontal(|ui| {
        ui.add(egui::TextEdit::singleline(args).code_editor().hint_text(tf!("{hint} (空ならエンコーダーの既定)")).desired_width(300.0));
        if ui.add_enabled(args.as_str() != recommended, egui::Button::new(tr!("標準に戻す")).small()).clicked() {
            *args = recommended.to_string();
        }
    });
}

/// 一覧から選ぶ（絞り込みの欄つき）。選んだものの名前
fn pick(ui: &mut egui::Ui, id: &str, selected: &str, filter: &mut String, items: &[(String, String)]) -> Option<String> {
    let mut chosen = None;
    egui::ComboBox::from_id_salt(id).width(300.0).height(420.0).selected_text(selected).truncate().show_ui(ui, |ui| {
        ui.add(egui::TextEdit::singleline(filter).hint_text(tr!("絞り込み")).desired_width(f32::INFINITY));
        let f = filter.to_lowercase();
        egui::ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
            for (name, label) in items.iter().filter(|i| f.is_empty() || i.1.to_lowercase().contains(&f)) {
                if ui.add(egui::Button::selectable(label == selected, label.as_str())).clicked() {
                    chosen = Some(name.clone());
                }
            }
        });
    });
    chosen
}

/// 書き出しの音量の仕上げ（全体の目標 LUFS とピーク）。タイムラインの設定に保存する（プレビューのリミッターにも使う）。
/// 変えたら、その編集とまとめの鍵（`ExportUi::show` の終わりに入れる）
fn loudness_row(ui: &mut egui::Ui, doc: &Doc) -> Option<(lemonteavideo_core::command::Command, String)> {
    let mut st = doc.seq().settings.clone();
    let before = st.loudness;
    let l = &mut st.loudness;
    // ビットパーフェクトでは入れられない (音が変わる。前から入っているものは切れる。`Doc::bp_filter`)
    let bp = doc.is_bitperfect(&doc.seq_id);
    ui.vertical(|ui| {
        if bp {
            ui.label(RichText::new(tr!("ビットパーフェクトのタイムラインでは使えません (素材の音のまま書き出します)")).small().weak());
        }
        ui.horizontal(|ui| {
            let mut on = l.target_lufs.is_some();
            let mut v = l.target_lufs.unwrap_or(-14.0);
            ui.add_enabled(!bp || on, egui::Checkbox::new(&mut on, tr!("全体のラウドネスを揃える"))).on_hover_text(tr!("書き出すときに、ミックスした音全体を測って目標のラウドネスに合わせます (プレビューには掛かりません)"));
            ui.add_enabled(on, crate::edit_widgets::value(&mut v, lemonteavideo_core::TARGET_LUFS_RANGE).speed(0.1).max_decimals(1).suffix(" LUFS"));
            l.target_lufs = on.then_some(v);
        });
        ui.horizontal(|ui| {
            let mut on = l.peak_db.is_some();
            let mut v = l.peak_db.unwrap_or(lemonteavideo_core::DEFAULT_PEAK_DB);
            ui.add_enabled(!bp || on, egui::Checkbox::new(&mut on, tr!("ピークを抑える"))).on_hover_text(tr!("最後にリミッターを掛けて、この値 (トゥルーピーク、dBTP。サンプルの間の山も見る) を超えないようにします。プレビューでも掛かります (書き出しは音の手前から滑らかに下げます)
クリップの「ラウドネスを揃える」を最初に設定したときに自動でオンになり、全部外したときにオフになります
タイムラインの右の音量のバーの下にある「ピークを抑える」と同じ設定です。プレビューでは、再生の音量を掛けた後にも同じ値で掛かります。オフにすると、プレビューでも掛からないので、音量を上げすぎて割れたことに気づけます"));
            ui.add_enabled(on, crate::edit_widgets::value(&mut v, lemonteavideo_core::PEAK_DB_RANGE).speed(0.1).max_decimals(1).suffix(" dBTP"));
            l.peak_db = on.then_some(v);
        });
        ui.label(RichText::new(tr!("動画サイトへの投稿は -14 LUFS、放送は -23 LUFS が目安。ピークは -1 dBTP が目安")).small().weak());
    });
    if st.loudness == before {
        return None;
    }
    let cmd = lemonteavideo_core::command::Command::SetTimelineSettings { timeline_id: doc.seq_id.clone(), settings: st, adjust: None };
    let key = format!("master-loud:{}", doc.seq_id);
    Some((cmd, key))
}

/// CoreAudio AAC で選べるビットレート（kbps）
const AAC_BITRATES: [u32; 7] = [320, 256, 224, 192, 160, 128, 96];

/// CoreAudio AAC のモード・ビットレート (VBR では品質の値)・符号化の品質を選ぶ
fn aac_settings_ui(ui: &mut egui::Ui, s: &mut ca::Settings) {
    ui.vertical(|ui| {
        egui::Grid::new("aac-at-settings").num_columns(2).spacing([8.0, 4.0]).show(ui, |ui| {
            ui.label(tr!("モード"));
            egui::ComboBox::from_id_salt("aac-at-mode").width(260.0).selected_text(s.mode.label()).show_ui(ui, |ui| {
                for m in ca::Mode::ALL {
                    ui.selectable_value(&mut s.mode, m, m.label());
                }
            });
            ui.end_row();
            if s.mode.uses_bitrate() {
                ui.label(if s.mode == ca::Mode::Cvbr { tr!("ビットレート (上限の目安)") } else if s.mode == ca::Mode::Abr { tr!("ビットレート (平均)") } else { tr!("ビットレート") });
                egui::ComboBox::from_id_salt("aac-at-bitrate").width(120.0).selected_text(format!("{}kbps", s.bitrate / 1000)).show_ui(ui, |ui| {
                    for b in AAC_BITRATES {
                        ui.selectable_value(&mut s.bitrate, b * 1000, format!("{b}kbps"));
                    }
                });
            } else {
                ui.label(tr!("品質"));
                ui.horizontal(|ui| {
                    // -q:a は 0 が最高なので、右ほど高音質になるよう逆向きに
                    #[allow(clippy::reversed_empty_ranges)]
                    ui.add(crate::edit_widgets::slider(&mut s.vbr_q, ca::VBR_Q_MAX..=0).text(tr!("(0 が最高)")));
                });
            }
            ui.end_row();
            ui.label(tr!("符号化の品質"));
            egui::ComboBox::from_id_salt("aac-at-quality").width(120.0).selected_text(lemonteavideo_i18n::tr(ca::QUALITY_LABELS[s.quality.min(2) as usize])).show_ui(ui, |ui| {
                for (i, l) in ca::QUALITY_LABELS.iter().enumerate() {
                    ui.selectable_value(&mut s.quality, i as u32, lemonteavideo_i18n::tr(l));
                }
            });
            ui.end_row();
        });
        let hint = match s.mode {
            ca::Mode::Cbr => tr!("どの場面も同じビットレートで符号化します"),
            ca::Mode::Abr => tr!("全体の平均がビットレートになるよう、場面に応じて配分します"),
            ca::Mode::Cvbr => tr!("ビットレートを目安に、場面に応じて増減させます (大きく超えません)"),
            ca::Mode::Vbr => tr!("ビットレートの代わりに品質の値で決めます。大きさは音の内容によって変わります"),
        };
        ui.label(RichText::new(hint).small().weak());
    });
}

#[cfg(test)]
mod output_dir_tests {
    #[test]
    fn missing_folder_is_refused_before_export() {
        let d = std::env::temp_dir();
        assert!(super::check_output_dir(&d.join("ltv-out.mp4")).is_ok());
        assert!(super::check_output_dir(std::path::Path::new("out.mp4")).is_ok());
        assert!(super::check_output_dir(&d.join("ltv-ないフォルダ").join("out.mp4")).is_err());
        assert!(super::check_output_dir(&d).is_err());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lemonteavideo_core::Chroma::*;

    /// タイムラインより大きい解像度は選べず、選んであってもタイムラインの大きさで書き出す
    #[test]
    fn sizes_never_exceed_timeline() {
        // 4K のタイムライン: 8K だけ大きい。4K は同じ大きさなので選べる
        let uhd = (3840, 2160);
        assert!(Size::Uhd8k.larger_than(uhd));
        assert_eq!(Size::Uhd8k.dims(uhd), None);
        assert!(!Size::Uhd.larger_than(uhd));
        assert_eq!(Size::Uhd.dims(uhd), Some(uhd));
        assert_eq!(Size::Fhd.dims(uhd), Some((1920, 1080)));
        // 縦長の 2K (1080x1920): 2.5K 以上は大きい
        let tall = (1080, 1920);
        assert!(!Size::Fhd.larger_than(tall));
        assert!(Size::Qhd.larger_than(tall));
        // 4:3 の 5760x4320: 8K の枠に収めると同じ大きさなので選べる
        assert_eq!(Size::Uhd8k.dims((5760, 4320)), Some((5760, 4320)));
        // 720 より小さいタイムライン: どれも選べない (タイムラインのみ)
        for z in [Size::Hd, Size::Fhd, Size::Qhd, Size::Uhd, Size::Uhd8k] {
            assert!(z.larger_than((640, 360)));
        }
        assert!(!Size::Sequence.larger_than((640, 360)));
    }

    /// ショート投稿: 向くタイムラインでは自動で入れ、手で外したら同じ条件のうちは外したまま。条件が変われば合わせ直す
    #[test]
    fn short_auto_once_per_change() {
        use sites::Site::*;
        let mut last = None;
        let k = |id: &str, s, f| (id.to_string(), s, f);
        assert!(auto_short(&mut last, k("a", YouTube, true), false));
        // 手で外したら、そのまま
        assert!(!auto_short(&mut last, k("a", YouTube, true), false));
        // 3 分を超えたら外す
        assert!(!auto_short(&mut last, k("a", YouTube, false), true));
        // 戻れば入れる・サイトやタイムラインが変われば合わせ直す
        assert!(auto_short(&mut last, k("a", YouTube, true), false));
        assert!(auto_short(&mut last, k("a", Niconico, true), false));
        assert!(!auto_short(&mut last, k("b", Niconico, false), true));
    }

    #[test]
    fn draft_turns_on_proxy_and_420() {
        // 4:2:2 を選んでいた → 4:2:0 に、プロキシはオン
        assert_eq!(draft_opts((false, Some(Yuv422)), Yuv420), (true, Some(Yuv420)));
        // タイムラインに任せていて、タイムラインが 4:4:4 → 4:2:0 を選ぶ
        assert_eq!(draft_opts((false, None), Yuv444), (true, Some(Yuv420)));
        // タイムラインが 4:2:0 なら「タイムライン」のまま
        assert_eq!(draft_opts((false, None), Yuv420), (true, None));
        // すでに 4:2:0・プロキシがオンなら変えない
        assert_eq!(draft_opts((true, Some(Yuv420)), Yuv444), (true, Some(Yuv420)));
    }

    #[test]
    fn leaving_draft_restores_only_untouched() {
        let before = (false, Some(Yuv422));
        let set = (true, Some(Yuv420));
        // 何も触っていなければ前の値に
        assert_eq!(leave_draft_opts(set, before, set), before);
        // プロキシを手で切っていたら、そのまま (色差だけ戻す)
        assert_eq!(leave_draft_opts((false, Some(Yuv420)), before, set), (false, Some(Yuv422)));
        // 色差を手で 4:4:4 にしていたら、そのまま
        assert_eq!(leave_draft_opts((true, Some(Yuv444)), before, set), (false, Some(Yuv444)));
    }

    #[test]
    fn bitperfect_codec_fits_container() {
        use lemonteavideo_media::pcm_reader::PcmSample as S;
        assert_eq!(bp_auto("mov", S::S24), BpCodec::Pcm);
        assert_eq!(bp_auto("mkv", S::F32), BpCodec::Pcm);
        assert_eq!(bp_auto("mp4", S::S24), BpCodec::Flac);
        assert_eq!(bp_auto("MP4", S::S16), BpCodec::Flac);
        assert_eq!(bp_auto("wv", S::F32), BpCodec::WavPack);
        assert_eq!(bp_auto("flac", S::S16), BpCodec::Flac);
        // 入れられるものがない: PCM (書き出す前に止める)
        assert_eq!(bp_auto("mp4", S::F32), BpCodec::Pcm);
        assert!(!bp_fits(BpCodec::Pcm, "mp4", S::F32) && !bp_fits(BpCodec::Flac, "webm", S::S16));
        assert!(!bp_fits(BpCodec::Flac, "mov", S::S24) && bp_fits(BpCodec::Flac, "mkv", S::S24));
        assert!(!bp_fits(BpCodec::WavPack, "mov", S::S24) && bp_fits(BpCodec::WavPack, "mka", S::S24));
        // 自動で選んだものは、書き出しの側の決まり (fix_encoder_args) でも通る
        for ext in ["mov", "mkv", "mka", "mp4", "wv", "wav"] {
            for smp in [S::S16, S::S24, S::S32, S::F32] {
                let c = bp_auto(ext, smp);
                if !bp_fits(c, ext, smp) {
                    continue;
                }
                let codec = match c { BpCodec::Flac => "flac", BpCodec::WavPack => "wavpack", _ => "pcm_s16le" };
                let mut a = vec!["-c:a".to_string(), codec.to_string()];
                let r = lemonteavideo_render::bitperfect::fix_encoder_args(&mut a, smp, std::path::Path::new(&format!("x.{ext}")));
                assert!(r.is_ok(), "{ext} {smp:?} {c:?}: {r:?}");
            }
        }
    }

    #[test]
    fn sync_preset_once_on_select() {
        let draft = PRESETS.iter().position(|p| p.id == "draft").unwrap();
        let master = PRESETS.iter().position(|p| p.id == "master").unwrap();
        let mut e = ExportUi { chroma: Some(Yuv444), ..Default::default() };
        // custom から draft へ・draft から custom へも同じ
        e.preset = CUSTOM;
        e.sync_preset(Yuv420);
        assert_eq!((e.use_proxy, e.chroma), (false, Some(Yuv444)));
        e.sync_preset(Yuv420);
        assert_eq!((e.use_proxy, e.chroma), (false, Some(Yuv444)));
        e.preset = draft;
        e.sync_preset(Yuv420);
        assert_eq!((e.use_proxy, e.chroma), (true, Some(Yuv420)));
        // 選んだ後に手で戻したら、次のフレームでも戻さない
        e.use_proxy = false;
        e.chroma = Some(Yuv422);
        e.sync_preset(Yuv420);
        assert_eq!((e.use_proxy, e.chroma), (false, Some(Yuv422)));
        // master に戻す: 手で変えた値はそのまま
        e.preset = master;
        e.sync_preset(Yuv420);
        assert_eq!((e.use_proxy, e.chroma), (false, Some(Yuv422)));
        // もう一度 draft → master: 触らなければ前の値に戻る
        e.preset = draft;
        e.sync_preset(Yuv420);
        assert_eq!((e.use_proxy, e.chroma), (true, Some(Yuv420)));
        e.preset = master;
        e.sync_preset(Yuv420);
        assert_eq!((e.use_proxy, e.chroma), (false, Some(Yuv422)));
    }
}
