//! 書き出しダイアログ: プリセット・解像度・範囲・出力先を選び、別スレッドで書き出す。
//! タイムラインの選択の右のボタンで「動画サイト向け」の画面 (サイトと最低限の項目を選ぶだけで、投稿の上限に収まるように書き出す。
//! `lemonteavideo_render::sites`) に切り替える。サイトの名前を出すのはその画面だけ。

use lemonteavideo_media::eta::Eta;
use crate::export_queue::{self, JobKind, JobSettings, JobState, QueueJob};
use crate::state::Doc;
use eframe::egui::{self, RichText};
use lemonteavideo_ui::codec_list::{Choice, KNOWN, args_row, pick};
use lemonteavideo_ui::theme::Pal;
use lemonteavideo_media::codecs::Codec;
use lemonteavideo_media::coreaudio_aac as ca;
use lemonteavideo_media::formats::{AudioFormat, Combo, Group, VIDEO_FORMATS, VideoFormat};
use lemonteavideo_media::master::{Alpha, Kind, Master, Place, Prores};
use lemonteavideo_media::passes;
use lemonteavideo_render::{custom, finish};
use lemonteavideo_media::vram::DecodeMode;
use lemonteavideo_render::presets::{self, Backend, PRESETS};
use lemonteavideo_render::sites;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Size {
    Sequence,
    P240,
    P360,
    P480,
    /// 1280x720
    Hd,
    Fhd,
    /// 2560x1440
    Qhd,
    Uhd,
    Uhd8k,
}

impl Size {
    /// 呼び名のあるもの (小さい順)
    const NAMED: [Size; 8] = [Size::P240, Size::P360, Size::P480, Size::Hd, Size::Fhd, Size::Qhd, Size::Uhd, Size::Uhd8k];

    /// プリセットの既定の大きさ（draft は 720、legacy は 2K (AVI は 480、MPG は 240)。custom はタイムライン）
    fn default_for(p: Option<&presets::Preset>) -> Size {
        let class = p.and_then(|p| p.default_size);
        Size::NAMED.into_iter().find(|z| class.is_some() && z.class() == class).unwrap_or(Size::Sequence)
    }

    /// 呼び名の枠（16:9 の横長）
    fn class(self) -> Option<(u32, u32)> {
        match self {
            Size::Sequence => None,
            Size::P240 => Some((426, 240)),
            Size::P360 => Some((640, 360)),
            Size::P480 => Some((854, 480)),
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
    /// `video_args` の標準の値 (大きさなどで変わる)。欄が標準のままなら、追いかける
    video_auto: String,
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
            video_auto: custom::recommended_video_args(UNRESOLVED_AV1),
            audio: custom::Audio::TimelinePcm,
            audio_args: String::new(),
            filter: Default::default(),
        }
    }
}

impl CustomFmt {
    /// よく使うコンテナのうちの、どれか (自分で選んだほかのコンテナなら None)
    fn format(&self) -> Option<&'static VideoFormat> {
        VIDEO_FORMATS.iter().find(|f| f.ext == self.ext && (custom::muxer_of(f, None) == self.muxer || custom::muxer_of(f, Some(Codec::Mpeg1)) == self.muxer))
    }

    fn codec(&self) -> Option<Codec> {
        self.video.as_deref().and_then(Codec::from_encoder)
    }

    /// 書き出しに使う、ffmpeg の muxer の名前 (MPG は、映像で変わる)
    fn muxer(&self) -> &str {
        self.format().map_or(self.muxer.as_str(), |f| custom::muxer_of(f, self.codec()))
    }

    /// 音声の形式 (一覧の見出しの中のもの。ほかのエンコーダーなら None)
    fn sound(&self) -> Option<AudioFormat> {
        let custom::Audio::Encoder(e) = &self.audio else { return None };
        AudioFormat::ALL.into_iter().find(|f| custom::sound_encoder(*f) == e || *f == AudioFormat::Aac && e == "aac")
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
/// (`bitperfect::fix_encoder_args` と同じ決まり: MP4 は FLAC だけ、MOV は PCM だけ、WavPack は MKV / MKA / WV だけ、WebM・MPG はどれも入らない)
fn bp_fits(c: BpCodec, ext: &str, sample: lemonteavideo_media::pcm_reader::PcmSample) -> bool {
    let ext = ext.to_ascii_lowercase();
    match c {
        BpCodec::Auto => true,
        BpCodec::Pcm => !matches!(ext.as_str(), "mp4" | "m4v" | "webm" | "mpg" | "flac" | "wv"),
        BpCodec::Flac => sample.flac_ok() && !matches!(ext.as_str(), "mov" | "webm" | "mpg" | "wav" | "wv"),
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

/// 経過と残り: 「経過 10 分、残り約 3 時間 20 分 (1.5 fps)」。`el` は、止めていた間を除いた経過（秒）
pub(crate) fn time_text(p: &lemonteavideo_render::Progress, eta: &mut Eta, el: f64) -> String {
    eta.update(p.phase, el, p.frame as f64, p.total_frames as f64);
    let took = lemonteavideo_media::sites::duration_label(el);
    if p.total_frames > 0 && p.frame >= p.total_frames {
        return tf!("経過 {took}、仕上げています");
    }
    match (eta.left(el), eta.rate()) {
        (Some(l), Some(fps)) if p.phase == tr!("映像 (マルチパス 1 回目)") => {
            tf!("経過 {took}、1 回目の残り約 {} ({fps:.1} fps)。2 回目にかかる時間は、始まると分かります", lemonteavideo_media::eta::about(l))
        }
        (Some(l), Some(fps)) => tf!("経過 {took}、残り約 {} ({fps:.1} fps)", lemonteavideo_media::eta::about(l)),
        _ => tf!("経過 {took}、残り時間を計算しています"),
    }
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
    eta: Mutex<Eta>,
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
    /// legacy・web の形式 (「種類」)
    legacy: Combo,
    web: Combo,
    /// master の種類 (H.265・ProRes・FFV1) と設定
    master: Master,
    /// master の透過の書き出し方 (選んだ種類で書き出せないものなら、黒い背景にする: `alpha_now`)
    alpha: Alpha,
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
    /// 同じく、web の VP9 で使うもの (作れるエンコーダーがほかの形式と違うので、別に覚える: `encoder`)
    vp9: Backend,
    /// プリセットごとの、この PC で使えるエンコーダー（別スレッドで調べる。None なら確認中）。いちばん後ろは web の VP9 の分 (`avail_index`)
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
    /// マルチパス (`passes`。対応するエンコーダーのときだけ効く)
    pub multipass: bool,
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
    /// プロキシ・色差・ビット深度を合わせ終えたプリセット（プリセットが変わったら `sync_preset` で合わせる）
    synced_preset: Option<usize>,
    /// draft・legacy にしたときに自動で変えた (前の値, 変えた値)。離れるとき、手で変えていなければ前の値に戻す
    preset_auto: Option<(AutoOpts, AutoOpts)>,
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
    /// 開いておくプルダウン (custom-muxer・custom-video・custom-audio・preset-combo。自己テストの画面の確認用)
    pub open_list: String,
    /// ショート投稿を自動で合わせたときの (タイムライン, サイト, ショートに向くか)。変わったときだけ合わせ直す (その後は手で外せる)
    short_auto: Option<(String, sites::Site, bool)>,
}

/// プリセットを選んだときに自動で合わせる設定: (プロキシから書き出す, 色差, ビット深度)
type AutoOpts = (bool, Option<lemonteavideo_core::Chroma>, Option<lemonteavideo_core::BitDepth>);

/// draft・legacy を選んだときの設定 (ほかのプリセットは None)。`seq` はタイムラインの色差・ビット深度。
/// draft: プロキシから書き出すをオンに、色差が 4:2:0 でなければ (タイムラインの設定に任せていてタイムラインが 4:2:0 でない場合も) 4:2:0 に。
/// すでに 4:2:0 ならそのまま（「タイムライン (4:2:0)」は変えない）。4:2:0 はどのエンコーダー (NVENC / AMF / QSV / CPU) でも書き出せる。
/// legacy: 古い機器で再生できるのは 4:2:0 の 8 bpc だけなので、その 2 つを同じように
fn auto_opts(preset: &str, cur: AutoOpts, seq: (lemonteavideo_core::Chroma, lemonteavideo_core::BitDepth)) -> Option<AutoOpts> {
    use lemonteavideo_core::{BitDepth, Chroma};
    let chroma = if cur.1.unwrap_or(seq.0) == Chroma::Yuv420 { cur.1 } else { Some(Chroma::Yuv420) };
    let depth = if cur.2.unwrap_or(seq.1) == BitDepth::Eight { cur.2 } else { Some(BitDepth::Eight) };
    match preset {
        "draft" => Some((true, chroma, cur.2)),
        "legacy" => Some((cur.0, chroma, depth)),
        _ => None,
    }
}

/// 離れるとき: 自動で変えた値のままの項目だけ前の値に戻す（手で変えた項目はそのまま）
fn leave_auto(cur: AutoOpts, before: AutoOpts, set: AutoOpts) -> AutoOpts {
    (if cur.0 == set.0 { before.0 } else { cur.0 }, if cur.1 == set.1 { before.1 } else { cur.1 }, if cur.2 == set.2 { before.2 } else { cur.2 })
}

/// ビットレートの表示 (「880 Mbps」「7.0 Gbps」)
fn rate_text(mbps: f64) -> String {
    if mbps < 1000.0 { format!("{mbps:.0} Mbps") } else { format!("{:.1} Gbps", mbps / 1000.0) }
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
            legacy: Combo::Mp4,
            web: if lemonteavideo_core::edition::LEGACY { Combo::WebVp8 } else { Combo::Webm },
            master: Master::default(),
            alpha: Alpha::Black,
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
            // (使えるエンコーダーを確かめるまでの、はじめの表示)
            backend: if lemonteavideo_core::edition::GPU { Backend::Nvenc } else { Backend::Cpu },
            vp9: if lemonteavideo_core::edition::GPU { Backend::Qsv } else { Backend::Cpu },
            avail: Arc::default(),
            avail_started: false,
            audio: 0,
            aac: ca::Settings::default(),
            bp_codec: BpCodec::Auto,
            dither: None,
            nvenc: Arc::default(),
            no_audio: false,
            multipass: false,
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
            preset_auto: None,
            cf: CustomFmt::default(),
            caps: Arc::default(),
            checks: Arc::default(),
            processing: Default::default(),
            site_mode: false,
            site: sites::Options::default(),
            site_audio_open: false,
            open_list: String::new(),
            short_auto: None,
        }
    }
}

impl ExportUi {
    /// プリセットを ID で選ぶ（自己テストの画面の確認用。custom も。「legacy:avi」「master:prores-4444」で種類も。
    /// 「master:hevc:matte」で透過の書き出し方も）
    pub fn select_preset(&mut self, id: &str) {
        let (id, kind) = id.split_once(':').unwrap_or((id, ""));
        let (kind, alpha) = kind.split_once(':').unwrap_or((kind, ""));
        self.alpha = Alpha::by_id(alpha).unwrap_or(self.alpha);
        self.legacy = Combo::LEGACY.into_iter().find(|x| x.id() == kind).unwrap_or(self.legacy);
        self.web = Combo::WEB.into_iter().find(|x| x.id() == kind).unwrap_or(self.web);
        self.master = Master::by_id(kind).unwrap_or(self.master);
        if let Some(i) = PRESETS.iter().position(|p| p.id == id).or((id == CUSTOM_ID).then_some(CUSTOM)) {
            self.preset = i;
            self.audio = 0;
            self.size = Size::default_for(self.preset_ref());
        }
    }

    /// 選んでいるプリセット（custom なら None）。legacy・web は、選んだ種類のもの
    fn preset_ref(&self) -> Option<&'static presets::Preset> {
        let p = PRESETS.get(self.preset)?;
        Some(match p.combo {
            Some(Combo::Webm) => presets::variant(p, self.web),
            Some(_) => presets::variant(p, self.legacy),
            None => p,
        })
    }

    /// web の VP9 を選んでいるか
    fn is_vp9(&self) -> bool {
        self.preset_ref().is_some_and(|p| p.combo == Some(Combo::Vp9))
    }

    /// 今の形式で使う、映像のエンコーダーの種類。選んだものがこの形式で使えなければ、使えるもの（選んだことは変えない。AV1 を GPU で作れない PC で
    /// web を見たあとも、master などは GPU のまま）
    fn encoder(&self) -> Backend {
        let chosen = if self.is_vp9() { self.vp9 } else { self.backend };
        let avail = self.avail.lock().unwrap();
        match avail.as_ref().and_then(|v| v.get(self.avail_index())).map(|v| v.as_slice()) {
            Some([first, ..]) if !avail.as_ref().is_some_and(|v| v[self.avail_index()].contains(&chosen)) => *first,
            _ => chosen,
        }
    }

    fn set_encoder(&mut self, b: Backend) {
        *(if self.is_vp9() { &mut self.vp9 } else { &mut self.backend }) = b;
    }

    /// `avail` の中の、今の形式の番号
    fn avail_index(&self) -> usize {
        if self.is_vp9() { PRESETS.len() } else { self.preset }
    }

    /// master の、はじめのものでない種類 (ProRes・FFV1。古い Windows 向けの版では H.265 も) を選んでいれば、その設定
    fn own_master(&self) -> Option<Master> {
        self.preset_ref().filter(|p| p.id == "master" && self.master.kind != Kind::default()).map(|_| self.master)
    }

    /// 透過の書き出し方。master で、選んだ種類で書き出せるものだけ
    fn alpha_now(&self) -> Alpha {
        let ok = self.preset_ref().is_some_and(|p| p.id == "master") && self.master.alphas().contains(&self.alpha);
        if ok { self.alpha } else { Alpha::Black }
    }

    /// アルファマットを書き出せない理由（`args` で書き出す大きさから。書き出せるなら None）
    fn matte_refused(&self, doc: &Doc, args: &[String]) -> Option<&'static str> {
        let ((w, h), _) = self.result(doc, args);
        lemonteavideo_render::export_tile_grid(args, w, h).map(|_| tr!("GPU のエンコーダーで 1 本の映像にできない大きさ (8192 まで) では、アルファマットを書き出せません"))
    }

    /// 書き出しに使う、透過の書き出し方
    fn alpha_for(&self, doc: &Doc, args: &[String]) -> Alpha {
        let a = self.alpha_now();
        if a.is_matte() && self.matte_refused(doc, args).is_some() { Alpha::Black } else { a }
    }

    /// 今の設定の映像が、大きさ・コマの数・色の決まっている古い形式か
    fn old_codec(&self) -> Option<Codec> {
        finish::old_codec(&self.encoder_args())
    }

    /// HDR・広い色域のタイムラインを SDR にして書き出すか (legacy。引数を直接指定したときは、そのとおりに)
    fn to_sdr(&self) -> bool {
        !self.custom && self.preset_ref().is_some_and(|p| p.id == "legacy")
    }

    /// 書き出す大きさ (None ならタイムラインの大きさ)。legacy の AVI・MPG は、昔の機器で再生できる大きさ (16 の倍数など)
    fn dims(&self, seq: (u32, u32)) -> Option<(u32, u32)> {
        match self.preset_ref().and_then(presets::old_combo) {
            Some(c) => Some(c.size(self.size.class(), seq)),
            None => self.size.dims(seq),
        }
    }

    /// 解像度 `z` を選べない理由 (選べるなら None)。`old` は `old_codec`
    fn size_refused(&self, z: Size, seq: (u32, u32), old: Option<Codec>) -> Option<String> {
        let (w, h) = z.fit(seq).unwrap_or(seq);
        if let Some(p) = self.preset_ref() {
            let over = match presets::old_combo(p) {
                Some(c) if z == Size::Sequence => c.over(seq),
                _ => presets::over_max(p, (w, h)),
            };
            if over {
                return Some(p.combo.unwrap_or(Combo::Mp4).size_reason().into());
            }
        } else if let Some((c, (most, name))) = old.and_then(|c| Some((c, c.most()?))) {
            // 「タイムライン」は選べて、その形式の上限まで縮める
            if z.class().is_some_and(|class| class.1 > most.1) {
                return Some(tf!("{} で作れるのは {} までです", c.label(), name));
            }
        }
        // ffmpeg の 1 枚の上限 (32K は、H.265 のタイルに分けた書き出しだけ)
        if let Some(m) = self.own_master().filter(|_| !lemonteavideo_media::tile_encode::ffmpeg_can_mux(w, h)) {
            return Some(tf!("{} で作れるのは {} までです", m.kind.label(), "16K"));
        }
        z.larger_than(seq).then(|| tf!("{w}x{h}: タイムラインより大きいので選べません"))
    }

    /// 一覧・履歴に出す、形式の名前 (「legacy AVI」など)
    fn format_name(&self) -> String {
        let id = Self::preset_id(self.preset);
        match (self.preset_ref().and_then(presets::old_combo), self.own_master()) {
            (Some(c), _) => format!("{id} {}", c.id().to_ascii_uppercase()),
            (_, Some(m)) => format!("{id} {}", m.label()),
            _ if self.is_vp9() => format!("{id} VP9"),
            _ if self.preset_ref().is_some_and(|p| p.combo == Some(Combo::WebVp8)) => format!("{id} VP8"),
            _ => id.to_string(),
        }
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
        match (self.own_master(), self.preset_ref()) {
            (Some(m), _) => m.extension(),
            (_, Some(p)) => p.extension,
            _ => &self.cf.ext,
        }
    }

    /// custom の映像・コンテナ・音声を決める（自己テストの確認用）。「コンテナ,映像,音声」で、空の項目は変えない。
    /// 音声は pcm (タイムラインに合わせる)・none (なし)・エンコーダーの名前
    pub fn select_custom(&mut self, spec: &str) {
        let mut it = spec.split(',').map(str::trim);
        if let Some(m) = it.next().filter(|m| !m.is_empty()) {
            // よく使うものは拡張子で、ほかは ffmpeg の名前で (拡張子は、一覧を調べ終わってから決まる)
            let known = VIDEO_FORMATS.iter().find(|f| f.ext == m);
            self.cf.muxer = known.map_or(m, |f| custom::muxer_of(f, None)).to_string();
            self.cf.ext = known.map_or("", |f| f.ext).to_string();
        }
        if let Some(v) = it.next().filter(|v| !v.is_empty()) {
            self.cf.video = Some(v.to_string());
            self.cf.video_args = custom::recommended_video_args(v);
            self.cf.video_auto = self.cf.video_args.clone();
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

    /// 自己テスト用: 書き出しのフレームレート（"30"・"30000/1001"。タイムラインより高い値は画面で戻る）
    pub fn select_fps(&mut self, fps: &str) {
        self.frame_rate = fps.parse().ok();
    }

    /// 映像のエンコーダーを名前（libaom-av1 など）で選ぶ（自己テストの画面の確認用。今のプリセットで選べなければ変えない）
    pub fn select_encoder(&mut self, enc: &str) {
        let Some(p) = self.preset_ref() else {
            self.select_custom(&format!(",{enc},"));
            return;
        };
        if let Some(b) = presets::backends(p).into_iter().find(|b| presets::encoder_name(p, *b) == enc) {
            self.set_encoder(b);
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

    /// プリセットが変わったら、draft なら「プロキシから書き出す」をオン・色差を 4:2:0 に、legacy なら 4:2:0 の 8 bpc に合わせる。
    /// 選んだときに一度だけ合わせるので、その後に手で戻してもよい。離れるときは、変えたままの項目を前に戻す
    fn sync_preset(&mut self, seq: (lemonteavideo_core::Chroma, lemonteavideo_core::BitDepth)) {
        if self.synced_preset == Some(self.preset) {
            return;
        }
        let cur = (self.use_proxy, self.chroma, self.bit_depth);
        let cur = self.preset_auto.take().map_or(cur, |(before, set)| leave_auto(cur, before, set));
        let set = auto_opts(Self::preset_id(self.preset), cur, seq);
        self.preset_auto = set.map(|set| (cur, set));
        (self.use_proxy, self.chroma, self.bit_depth) = set.unwrap_or(cur);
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
        if self.multipass {
            passes::add(&mut a);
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
        let a = presets::build_with(p, self.encoder(), (self.split > 0).then_some(self.split), Some(ac), aac_extra.as_deref().unwrap_or(extra));
        self.own_master().map_or(a.clone(), |m| m.apply(&a, self.alpha_now() == Alpha::Inside))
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
        custom::build(cf.muxer(), video, &presets::split_args(&cf.video_args), audio, experimental)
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
            let vp9 = presets::find("web").map(|p| presets::variant(p, Combo::Vp9));
            let v: Vec<Vec<Backend>> = PRESETS.iter().chain(vp9).map(|p| presets::available(&ff, p)).collect();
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
    fn check_params(&self, doc: &Doc, args: &[String]) -> (String, String, u32, u32, &'static str, u32, lemonteavideo_core::AudioLayout) {
        let s = &doc.seq().settings;
        let ((w, h), _) = self.result(doc, args);
        let (chroma, depth) = finish::colors(args, (self.chroma.unwrap_or(s.chroma), self.bit_depth.unwrap_or(s.bit_depth)));
        let pix_fmt = chroma.pix_fmt_depth(depth);
        let rate = s.sample_rate.max(1);
        let layout = lemonteavideo_render::mixer::mix_layout(&doc.editor.project, &doc.seq_id);
        let ext = std::path::Path::new(self.output.trim()).extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_else(|| self.cf.ext.clone());
        let key = format!("{}|{ext}|{w}x{h}|{pix_fmt}|{rate}|{}", presets::join_args(args), layout.ffmpeg_name());
        (key, ext, w, h, pix_fmt, rate, layout)
    }

    /// 引数 `args` で書き出したときの、できあがりの (大きさ, 1 秒のコマの数)
    fn result(&self, doc: &Doc, args: &[String]) -> ((u32, u32), lemonteavideo_core::Rational) {
        let s = &doc.seq().settings;
        let want = self.dims((s.width, s.height)).unwrap_or((s.width, s.height));
        finish::result(args, want, lemonteavideo_render::out_frame_rate(s.frame_rate, self.out_fps(doc)), s)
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
            let p = std::path::Path::new(name);
            let matte = self.alpha_now().is_matte() && lemonteavideo_core::io::alpha_matte_path(p).is_file();
            self.exists = Some((name.to_string(), Instant::now(), !name.is_empty() && (p.is_file() || matte)));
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
        let avail: Option<Vec<Backend>> = self.avail.lock().unwrap().as_ref().map(|v| v.get(self.avail_index()).cloned().unwrap_or_default());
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
                    self.cf.video_auto = self.cf.video_args.clone();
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
        let n_chapters = doc.seq().markers.iter().filter(|m| m.chapter).count();
        let seq_color = (doc.seq().settings.chroma, doc.seq().settings.bit_depth);
        self.sync_preset(seq_color);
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
                if p.phase.starts_with(tr!("映像")) {
                    ui.label(RichText::new(time_text(&p, &mut job.eta.lock().unwrap(), el)).small());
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
                    let (prev, prev_size) = (self.preset, Size::default_for(self.preset_ref()));
                    egui::ComboBox::from_id_salt("preset").selected_text(Self::preset_id(self.preset)).width(300.0).show_ui(ui, |ui| {
                        for (i, p) in PRESETS.iter().enumerate() {
                            ui.selectable_value(&mut self.preset, i, format!("{}  {}", p.id, lemonteavideo_i18n::tr(p.description)));
                        }
                        ui.selectable_value(&mut self.preset, CUSTOM, format!("{CUSTOM_ID}  {}", lemonteavideo_i18n::tr(CUSTOM_DESC)));
                    });
                    if prev != self.preset {
                        self.format_changed(prev_size);
                        // draft ならプロキシから書き出す・4:2:0 に（同じフレームのうちに下の欄へ反映する）
                        self.sync_preset(seq_color);
                    }
                    ui.end_row();
                    ui.label("");
                    ui.label(RichText::new(lemonteavideo_i18n::tr(self.preset_ref().map(|p| p.description).unwrap_or(CUSTOM_DESC))).small().weak());
                    ui.end_row();
                    self.combo_row(ui);
                    self.master_rows(ui, doc);
                    if self.own_master().is_some() {
                    } else if let Some(p) = self.preset_ref().filter(|p| presets::cpu_only(p)) {
                        ui.label(tr!("エンコーダー"));
                        ui.label(presets::backend_label(p, Backend::Cpu));
                        ui.end_row();
                    } else if let Some(p) = self.preset_ref().filter(|p| !presets::is_audio_only(p)) {
                        ui.label(tr!("エンコーダー"));
                        ui.horizontal(|ui| {
                            egui::ComboBox::from_id_salt("backend").width(230.0).selected_text(presets::backend_label(p, self.encoder())).show_ui(ui, |ui| {
                                for b in presets::backends(p) {
                                    let ok = avail.as_ref().is_none_or(|av| av.contains(&b));
                                    let label = presets::backend_label(p, b);
                                    let resp = ui.add_enabled(ok, egui::Button::selectable(self.encoder() == b, label));
                                    let resp = if b == Backend::Cpu && !ok && !self.is_vp9() { resp.on_disabled_hover_text(tr!("この ffmpeg には H.264 / H.265 の CPU エンコーダー (x264 / x265) が入っていません。AV1 (web) は CPU でも書き出せます")) } else { resp.on_disabled_hover_text(tr!("この PC では使えません")) };
                                    if resp.clicked() {
                                        self.set_encoder(b);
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
                                    if matches!(self.encoder(), Backend::Amf | Backend::Qsv) && !self.is_vp9() {
                                        ui.label(RichText::new(tr!("画質の設定は NVENC に合わせた目安です")).small().weak());
                                    }
                                }
                            }
                        });
                        ui.end_row();
                    } else if self.is_custom() {
                        self.custom_rows(ui, doc, bitperfect);
                    }
                    });
                    if !audio_only {
                        section(ui, tr!("映像"));
                        egui::Grid::new("export-video").num_columns(2).min_col_width(LABEL_W).spacing([12.0, 8.0]).show(ui, |ui| {
                        if !audio_only {
                            ui.label(tr!("解像度"));
                            let s = &doc.seq().settings;
                            let seq_wh = (s.width, s.height);
                            // 選べない解像度は、選べるものに戻す（タイムライン・形式を変えて、大きすぎるようになったとき）
                            self.limit_size(seq_wh);
                            let old = self.old_codec();
                            let combo = self.preset_ref().and_then(presets::old_combo);
                            ui.vertical(|ui| {
                                let refused = self.size_refused(Size::Sequence, seq_wh, old);
                                ui.add_enabled_ui(refused.is_none(), |ui| {
                                    ui.radio_value(&mut self.size, Size::Sequence, tf!("タイムライン ({})", crate::labels::resolution_label(s.width, s.height)))
                                        .on_disabled_hover_text(refused.unwrap_or_default());
                                });
                                ui.horizontal(|ui| {
                                    // 呼び名の枠にタイムラインの縦横比で収めた大きさ（縦長・4:3 などのタイムラインでも、プレビューと同じ絵になる）
                                    for z in Size::NAMED {
                                        let (cw, ch) = z.class().unwrap();
                                        let (w, h) = combo.map_or_else(|| z.fit(seq_wh).unwrap(), |c| c.size(z.class(), seq_wh));
                                        let refused = self.size_refused(z, seq_wh, old);
                                        ui.add_enabled_ui(refused.is_none(), |ui| {
                                            ui.radio_value(&mut self.size, z, crate::labels::resolution_label(cw, ch)).on_hover_text(format!("{w}x{h}")).on_disabled_hover_text(refused.unwrap_or_default());
                                        });
                                    }
                                });
                                // 形式の上限に合わせて縮めること・黒い帯が付くこと
                                if let Some(c) = old.filter(|_| combo.is_none()) {
                                    let ((w, h), _) = self.result(doc, &self.encoder_args());
                                    let want = self.dims(seq_wh).unwrap_or(seq_wh);
                                    let mut notes = Vec::new();
                                    if let Some((_, most)) = c.most().filter(|_| w + c.grid() <= want.0 || h + c.grid() <= want.1) {
                                        notes.push(tf!("{} で作れるのは {} までです", c.label(), most));
                                    }
                                    if c == Codec::H261 {
                                        notes.push(tr!("縦横比が違うので、余った所は黒い帯になります").to_string());
                                    }
                                    for n in notes {
                                        ui.label(RichText::new(n).small().weak());
                                    }
                                }
                            });
                            ui.end_row();
                            ui.label(tr!("フレームレート"));
                            let seq_fps = s.frame_rate;
                            // タイムラインより高いフレームレートは選べない（タイムラインを変えて超えたら、タイムラインに戻す）
                            if self.frame_rate.is_some_and(|r| r >= seq_fps) {
                                self.frame_rate = None;
                            }
                            // legacy の AVI・MPG は 30 fps まで。選んであった値が上限を超えるときは、割り切れる数まで減らした数にして見せる (選んだ値は残す)
                            let over = |r: lemonteavideo_core::Rational| combo.filter(|c| c.most_fps().is_some_and(|m| r > m)).map(Combo::fps_reason);
                            let shown = if over(self.frame_rate.unwrap_or(seq_fps)).is_some() { self.out_fps(doc) } else { self.frame_rate };
                            let label = |r: Option<lemonteavideo_core::Rational>| match r {
                                None => tf!("タイムライン ({})", crate::labels::fps_label(seq_fps)),
                                Some(r) => crate::labels::fps_label(r),
                            };
                            egui::ComboBox::from_id_salt("export_fps").width(220.0).selected_text(label(shown)).show_ui(ui, |ui| {
                                for r in std::iter::once(None).chain(crate::labels::fps_presets().map(Some)).filter(|r| *r != Some(seq_fps)) {
                                    let refused = if r.is_some_and(|r| r > seq_fps) { Some(tr!("タイムラインより高いので選べません")) } else { over(r.unwrap_or(seq_fps)) };
                                    if ui.add_enabled(refused.is_none(), egui::Button::selectable(shown == r, label(r))).on_disabled_hover_text(refused.unwrap_or_default()).clicked() {
                                        self.frame_rate = r;
                                    }
                                }
                            })
                            .response
                            .on_hover_text(tr!("タイムラインより低くすると、その間隔の時刻のフレームを書き出します (フレームを間引きます)"));
                            ui.end_row();
                            // コマの数の決まっている形式
                            if let Some(c) = old {
                                let want = lemonteavideo_render::out_frame_rate(seq_fps, self.out_fps(doc));
                                let (_, made) = self.result(doc, &self.encoder_args());
                                if (made.as_f64() / want.as_f64() - 1.0).abs() > 0.01 {
                                    ui.label("");
                                    ui.label(RichText::new(tf!("{} では {} fps にできないので、{} fps にします", c.label(), crate::labels::fps_decimal(want), crate::labels::fps_decimal(made))).small().weak());
                                    ui.end_row();
                                }
                            }
                            // 古い形式は 4:2:0 の 8 bpc だけ: 決まった形で押せなくする (選んだ値は残す)
                            // MPEG-2 は 4:2:2 も書ける (放送用の MXF など)
                            let half = old == Some(Codec::H262);
                            // ProRes は種類で決まる
                            let fixed = lemonteavideo_media::master::fixed_colors(&self.encoder_args());
                            let why = match fixed {
                                Some((c, _)) => &tf!("この種類の ProRes は、{} の 10 bpc に決まっています", c.short()),
                                None if half => tr!("この形式で書けるのは、4:2:0 か 4:2:2 の 8 bpc だけです"),
                                None => tr!("この形式で書けるのは、4:2:0 の 8 bpc だけです"),
                            };
                            ui.label(tr!("色差"));
                            ui.horizontal(|ui| {
                                let seq_c = doc.seq().settings.chroma;
                                let fits = |c: lemonteavideo_core::Chroma| fixed.is_none() && (old.is_none() || half && c != lemonteavideo_core::Chroma::Yuv444);
                                let mut now = if let Some((c, _)) = fixed { Some(c) } else if old.is_none() || half && fits(self.chroma.unwrap_or(seq_c)) { self.chroma } else if half { Some(lemonteavideo_core::Chroma::Yuv422) } else { Some(lemonteavideo_core::Chroma::Yuv420) };
                                let was = now;
                                ui.add_enabled_ui(fits(seq_c), |ui| ui.radio_value(&mut now, None, tf!("タイムライン ({})", seq_c.label())).on_disabled_hover_text(why));
                                for c in lemonteavideo_core::Chroma::ALL {
                                    ui.add_enabled_ui(fits(c), |ui| ui.radio_value(&mut now, Some(c), c.short()).on_hover_text(crate::labels::chroma_hint(c)).on_disabled_hover_text(why));
                                }
                                if now != was {
                                    self.chroma = now;
                                }
                            });
                            ui.end_row();
                            ui.label(tr!("ビット深度"));
                            ui.horizontal(|ui| {
                                let seq_d = doc.seq().settings.bit_depth;
                                let free = old.is_none() && fixed.is_none();
                                let mut now = if let Some((_, d)) = fixed { Some(d) } else if old.is_some() { Some(lemonteavideo_core::BitDepth::Eight) } else { self.bit_depth };
                                ui.add_enabled_ui(free, |ui| {
                                    ui.radio_value(&mut now, None, tf!("タイムライン ({})", seq_d.label())).on_disabled_hover_text(why);
                                    for d in lemonteavideo_core::BitDepth::ALL {
                                        ui.radio_value(&mut now, Some(d), d.label()).on_hover_text(crate::labels::depth_hint(d)).on_disabled_hover_text(why);
                                    }
                                });
                                if free {
                                    self.bit_depth = now;
                                }
                            });
                            ui.end_row();
                            self.alpha_row(ui, doc);
                            ui.label(tr!("マルチパス"));
                            ui.vertical(|ui| match passes::fit(&self.encoder_args()).why_not() {
                                Some(why) => {
                                    ui.add_enabled(false, egui::Checkbox::new(&mut false, passes::label())).on_disabled_hover_text(why);
                                    ui.add(egui::Label::new(RichText::new(why).small().weak()).wrap());
                                }
                                None => {
                                    ui.checkbox(&mut self.multipass, passes::label()).on_hover_text(passes::hint());
                                }
                            });
                            ui.end_row();
                            let st = &doc.seq().settings;
                            if st.color_space.is_hdr() && (old.is_some() || self.to_sdr()) {
                                ui.label("");
                                ui.label(RichText::new(tr!("HDR を普通の明るさの色に直します")).small().weak());
                                ui.end_row();
                            } else if st.color_space.is_hdr() && fixed.is_none() && self.bit_depth.unwrap_or(st.bit_depth) == lemonteavideo_core::BitDepth::Eight {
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
                        if self.preset_ref().is_some_and(|p| p.split_encode) && self.own_master().is_none() && self.encoder() == Backend::Nvenc && !audio_only {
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
                            if self.alpha_now().is_matte() {
                                ui.label("");
                                ui.label(RichText::new(tr!("本体とアルファマットの両方を、この数に分けます")).small().weak());
                                ui.end_row();
                            }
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
                    // 手ブレ補正の動きの解析が足りない素材（このまま書き出すと、その所は補正なしになる）
                    let stab = lemonteavideo_render::stabilize::missing(&doc.editor.project, &doc.seq_id);
                    if !stab.is_empty() {
                        let names = stab.iter().map(|(n, c)| format!("{n} ({:.0}%)", c * 100.0)).collect::<Vec<_>>().join(tr!("、"));
                        ui.colored_label(Pal::of(ui).warn(), tf!("手ブレ補正の動きの解析が終わっていない素材があります: {names}"))
                            .on_hover_text(tr!("解析していない所は補正なしで書き出されます。クリップを選んでインスペクターの「解析する」で解析してください"));
                    }
                    let chroma = self.chroma.unwrap_or(doc.seq().settings.chroma);
                    // (VP9 の 4:4:4 は作れるが、web では再生できない機器が多いので、AV1 と同じく 4:2:0 だけにする)
                    let av1_444 = chroma != lemonteavideo_core::Chroma::Yuv420
                        && match self.preset_ref() {
                            Some(p) => p.id == "web",
                            // custom: 書き出しの側で止める AV1 (NVENC) だけ（ほかの AV1 のエンコーダーは 4:4:4 なども受け取る）
                            None => self.encoder_args().iter().any(|a| a == "av1_nvenc"),
                        };
                    if av1_444 && self.is_custom() {
                        ui.colored_label(Pal::of(ui).warn(), tf!("AV1 (NVENC) は {} に対応していません。4:2:0 にするか、ほかのエンコーダーを選んでください", chroma.short()));
                    } else if av1_444 {
                        ui.colored_label(Pal::of(ui).warn(), tf!("{} (web) は {} に対応していません。4:2:0 にするか master を選んでください", self.preset_ref().and_then(|p| p.combo).map_or("AV1", |c| c.codec().label()), chroma.short()));
                    } else if chroma != lemonteavideo_core::Chroma::Yuv420 && id == "legacy" && self.old_codec().is_none() {
                        ui.colored_label(Pal::of(ui).warn(), tf!("H.264 の {} は再生できる環境が限られます (レガシー向けなら 4:2:0 を推奨)", chroma.short()));
                    }
                    let no_encoder = !self.custom && !self.is_custom() && !self.audio_only() && self.own_master().is_none() && !self.preset_ref().is_some_and(presets::cpu_only) && avail.as_ref().is_some_and(|av| !av.contains(&self.encoder()));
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
                    let can = !av1_444 && !no_encoder && !bp_blocked && bp_format.is_none() && !custom_blocked && !self.output.trim().is_empty();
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
            Some(_) if self.own_master().is_some() => self.format_name(),
            Some(p) => format!("{}  {}", self.format_name(), presets::backend_label(p, if presets::cpu_only(p) { Backend::Cpu } else { self.encoder() })),
            None => {
                let name = self.cf.video.as_deref().unwrap_or("AV1");
                let video = self.cf.codec().map_or(name.to_string(), |c| format!("{} ({name})", c.label()));
                format!("{CUSTOM_ID}  {}\n{video}", self.cf.format().map_or(self.cf.muxer.as_str(), |f| f.label))
            }
        };
        let args = self.encoder_args();
        rows.push((tr!("形式"), if self.custom { tf!("{fmt} (ffmpeg の引数を直接)") } else { fmt }));
        if !audio_only {
            let ((w, h), fps) = self.result(doc, &args);
            // 古い形式は、書ける色差・ビット深度が決まっている
            let (chroma, depth) = finish::colors(&args, (self.chroma.unwrap_or(st.chroma), self.bit_depth.unwrap_or(st.bit_depth)));
            // 呼び名のない大きさ (昔の機器に合わせた 720x400 など) は、縦横の数だけを
            let (name, size) = (crate::labels::resolution_label(w, h), format!("{w}x{h}"));
            let size = if name == size { size } else { format!("{name} ({size})") };
            rows.push((tr!("映像"), format!("{size}  {}\n{}  {}", crate::labels::fps_label(fps), chroma.short(), depth.label()) + &if passes::wanted(&args) { format!("\n{}", tr!("マルチパス")) } else { String::new() }));
        }
        match self.alpha_for(doc, &args) {
            Alpha::Black => {}
            Alpha::Inside => rows.push((tr!("透過"), tr!("動画の中に入れる").into())),
            _ => rows.push((tr!("透過"), tr!("アルファマットを別のファイルに出す").into())),
        }
        if !audio_only && st.vr.is_vr() {
            let holds = lemonteavideo_media::vr::can_hold(self.extension());
            rows.push(("VR", if holds { tf!("{} (メタデータを付ける)", st.vr.label()) } else { tr!("この形式には、VR のメタデータを付けられません").into() }));
        }
        let no_audio = presets::args_no_audio(&args);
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
            opts.get(self.audio).or(opts.first()).map(|o| o.0.to_string()).unwrap_or_else(|| match &self.cf.audio {
                custom::Audio::TimelinePcm => format!("PCM ({})", custom::timeline_pcm(self.processing)),
                custom::Audio::Encoder(e) => self.cf.sound().filter(|f| *f != AudioFormat::Wav).map_or(e.clone(), |f| format!("{} ({e})", f.name())),
            })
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

    /// 形式 (プリセット・種類) を変えたとき: 拡張子・音声・解像度を合わせる。`prev_size` は、前の形式の既定の大きさ
    fn format_changed(&mut self, prev_size: Size) {
        self.set_output_extension();
        self.audio = 0;
        // 解像度を形式の既定に（draft は 720、legacy は 2K など、ほかはタイムライン。手で変えていれば、そのまま）
        if self.size == prev_size {
            self.size = Size::default_for(self.preset_ref());
        }
    }

    /// legacy・web の「種類」: コンテナと映像と音声の組み合わせ (「変換」の「どこでも再生」「小さくして保存」と同じもの)
    fn combo_row(&mut self, ui: &mut egui::Ui) {
        let Some(p) = PRESETS.get(self.preset).filter(|p| p.combo.is_some()) else { return };
        let prev_size = Size::default_for(self.preset_ref());
        let now = if p.combo == Some(Combo::Webm) { &mut self.web } else { &mut self.legacy };
        let (was, all) = (*now, presets::combos(p));
        ui.label(tr!("種類"));
        open_for_shot(ui, &self.open_list, "preset-combo");
        egui::ComboBox::from_id_salt("preset-combo").width(300.0).selected_text(now.label()).show_ui(ui, |ui| {
            for c in all {
                ui.selectable_value(now, *c, c.label());
            }
        });
        ui.end_row();
        let now = *now;
        if let Some(h) = now.hint() {
            ui.label("");
            ui.label(RichText::new(h).small().weak());
            ui.end_row();
        }
        if now != was {
            self.format_changed(prev_size);
        }
    }

    /// master の「種類」: H.265・ProRes・FFV1 と、ProRes・FFV1 の設定
    fn master_rows(&mut self, ui: &mut egui::Ui, doc: &Doc) {
        if self.preset_ref().is_none_or(|p| p.id != "master") {
            return;
        }
        let was = self.extension().to_string();
        let ((w, h), fps) = self.result(doc, &self.encoder_args());
        let m = &mut self.master;
        ui.label(tr!("種類"));
        open_for_shot(ui, &self.open_list, "master-kind");
        egui::ComboBox::from_id_salt("master-kind").width(300.0).selected_text(m.kind.label()).show_ui(ui, |ui| {
            for k in Kind::ALL {
                ui.selectable_value(&mut m.kind, k, k.label());
            }
        });
        ui.end_row();
        ui.label("");
        ui.add(egui::Label::new(RichText::new(m.kind.hint()).small().weak()).wrap());
        ui.end_row();
        if m.kind == Kind::Prores {
            ui.label("");
            open_for_shot(ui, &self.open_list, "master-prores");
            egui::ComboBox::from_id_salt("master-prores").width(300.0).selected_text(m.prores.label()).show_ui(ui, |ui| {
                for p in Prores::ALL {
                    let c = if p.is_444() { "4:4:4" } else { "4:2:2" };
                    ui.selectable_value(&mut m.prores, p, tf!("{} ({c}、約 {})", p.label(), rate_text(p.estimate((w, h), fps.as_f64()))));
                }
            });
            ui.end_row();
            let mbps = m.prores.estimate((w, h), fps.as_f64());
            ui.label("");
            ui.label(RichText::new(tf!("この大きさでは約 {} (1 分で約 {:.1} GB)", rate_text(mbps), mbps * 60.0 / 8000.0)).small().weak());
            ui.end_row();
        }
        if m.kind != Kind::default() && !lemonteavideo_core::edition::GPU {
            ui.label(tr!("エンコーダー"));
            ui.label(if m.kind == Kind::Hevc { "CPU (libkvazaar)" } else { "CPU" });
            ui.end_row();
        } else if m.kind != Kind::default() {
            ui.label(tr!("エンコーダー"));
            egui::ComboBox::from_id_salt("master-place").width(230.0).selected_text(m.place.label()).show_ui(ui, |ui| {
                for p in Place::ALL {
                    ui.selectable_value(&mut m.place, p, p.label());
                }
            });
            ui.end_row();
        }
        if self.extension() != was {
            self.set_output_extension();
        }
    }

    /// 「透過」: 黒い背景・動画の中に入れる・アルファマットを別のファイルに（master だけ）
    fn alpha_row(&mut self, ui: &mut egui::Ui, doc: &Doc) {
        if self.preset_ref().is_none_or(|p| p.id != "master") {
            return;
        }
        let args = self.encoder_args();
        let (now, refused, alphas) = (self.alpha_for(doc, &args), self.matte_refused(doc, &args), self.master.alphas());
        let mut new = now;
        ui.label(tr!("透過"));
        ui.vertical(|ui| {
            ui.radio_value(&mut new, Alpha::Black, tr!("使わない (黒い背景)")).on_hover_text(tr!("何も置いていない所・半透明の所は、黒い背景に重ねます"));
            ui.add_enabled_ui(alphas.contains(&Alpha::Inside), |ui| {
                ui.radio_value(&mut new, Alpha::Inside, tr!("動画の中に入れる"))
                    .on_hover_text(tr!("透過を持てる動画として書き出します。ほかの映像の上に、そのまま重ねられます"))
                    .on_disabled_hover_text(tr!("動画の中に透過を入れられるのは、ProRes 4444・4444 XQ と FFV1 だけです"));
            });
            ui.add_enabled_ui(alphas.contains(&Alpha::MatteOnBlack) && refused.is_none(), |ui| {
                let on = now.is_matte();
                let r = ui
                    .radio(on, tr!("アルファマットを別のファイルに出す"))
                    .on_hover_text(tr!("本体と同時に、黒い背景に白いシルエットの動画「名前.alpha.mov」を、同じ設定で書き出します。2 つを同じフォルダに置いて一緒にグループにすると、透明になります"))
                    .on_disabled_hover_text(refused.unwrap_or(tr!("この種類は、動画の中に透過を入れられます")));
                if r.clicked() && !on {
                    new = Alpha::Matte;
                }
            });
            if now.is_matte() {
                ui.horizontal(|ui| {
                    ui.add_space(22.0);
                    ui.label(RichText::new(tr!("本体の色")).small());
                    ui.radio_value(&mut new, Alpha::Matte, tr!("透過を掛ける前のまま")).on_hover_text(tr!("アルファマットと合わせたときに、半透明の縁が黒ずみません。ほかの編集ソフトに渡すときも、こちらを選びます"));
                    ui.radio_value(&mut new, Alpha::MatteOnBlack, tr!("黒い背景に重ねる")).on_hover_text(tr!("透過を使わないときと同じ絵なので、そのままでも見られます。このアプリで組にすると、半透明の所も元どおりに重なります"));
                });
                if now == Alpha::Matte {
                    ui.add(egui::Label::new(RichText::new(tr!("本体だけを見ると、縁がギザギザで、フェードが効いていないように見えます。アルファマットと合わせると、元どおりになります")).small().weak()).wrap());
                }
                let name = lemonteavideo_core::io::alpha_matte_path(std::path::Path::new(self.output.trim()));
                ui.add(egui::Label::new(RichText::new(tf!("一緒に書き出すファイル: {}", name.file_name().unwrap_or_default().to_string_lossy())).small().weak()).wrap());
            } else if let Some(why) = refused.filter(|_| self.alpha_now().is_matte()) {
                ui.add(egui::Label::new(RichText::new(why).small().weak()).wrap());
            }
        });
        ui.end_row();
        if new != now {
            self.alpha = new;
        }
    }

    /// 解像度を、選べる範囲に戻す: タイムラインより大きければタイムラインに、プリセットの上限（legacy は 2K）を超えていればその上限に
    fn limit_size(&mut self, seq: (u32, u32)) {
        let old = self.old_codec();
        let best = Size::default_for(self.preset_ref());
        // 選べる中で、いちばん近いもの: 形式の既定 (上限) → タイムラインのまま → 大きい順
        if let Some(z) = [self.size, best, Size::Sequence].into_iter().chain(Size::NAMED.into_iter().rev()).find(|z| self.size_refused(*z, seq, old).is_none()) {
            self.size = z;
        }
    }

    /// 書き出しのフレームレート（タイムラインより低いときだけ Some。音声だけの書き出しは None）。legacy の AVI・MPG は 30 fps まで
    fn out_fps(&self, doc: &Doc) -> Option<lemonteavideo_core::Rational> {
        if self.audio_only() {
            return None;
        }
        let seq = doc.seq().settings.frame_rate;
        let r = lemonteavideo_render::out_frame_rate(seq, self.frame_rate);
        let r = self.preset_ref().and_then(|p| finish::preset_rate(p, r)).unwrap_or(r);
        (r < seq).then_some(r)
    }

    /// 今の設定から、書き出しの中身を決める（すぐ書き出すときもキューに入れるときも同じ）
    fn settings(&mut self, doc: &Doc) -> (String, JobSettings) {
        let seq = doc.seq();
        let st = &seq.settings;
        self.limit_size((st.width, st.height));
        let size = self.dims((st.width, st.height));
        let args = self.final_args(doc);
        // 古い形式は、書ける色差・ビット深度が決まっている (画面にもそう出している)
        let old = finish::old_codec(&args).is_some();
        let fixed = finish::colors(&args, (self.chroma.unwrap_or(st.chroma), self.bit_depth.unwrap_or(st.bit_depth)));
        let range = match self.range {
            Range::All => None,
            Range::InOut => Some((doc.in_point.unwrap_or(0.0), doc.out_point.unwrap_or(doc.duration()))),
        };
        let ((pw, ph), fps) = self.result(doc, &args);
        let label = format!("{} → {} ({})", seq.name, file_name(&self.output), self.format_name());
        let alpha = self.alpha_for(doc, &args);
        let s = JobSettings {
            timeline_id: seq.id.clone(),
            output: PathBuf::from(self.output.trim()),
            decode: export_queue::decode_id(self.decode).into(),
            use_gpu: self.use_gpu,
            kind: JobKind::Normal {
                encoder_args: args,
                range,
                size,
                use_proxy: self.use_proxy,
                chroma: if old { Some(fixed.0) } else { self.chroma },
                bit_depth: if old { Some(fixed.1) } else { self.bit_depth },
                chapters: self.chapters,
                audio_only: self.audio_only(),
                frame_rate: self.out_fps(doc),
                sdr: self.to_sdr(),
                alpha: alpha.id().into(),
            },
            timeline_name: seq.name.clone(),
            duration: range.map(|(a, b)| b - a).unwrap_or(doc.duration()),
            width: pw,
            height: ph,
            frame_rate: fps.as_f64(),
            sample_rate: st.sample_rate,
            channels: st.audio_layout.channels() as u32,
        };
        (label, s)
    }

    /// 書き出し始める（今のプロジェクトの写しを、別のスレッドで）
    fn launch(&mut self, doc: &Doc, label: String, mut s: JobSettings) {
        if let Err(e) = check_output_dir(&s.output) {
            self.last_message = Some(tf!("書き出せません: {e}"));
            return;
        }
        // キューで待っているもの・書き出し中のものと同じ保存先なら、番号を付ける（あとでキューが上書きしないように。キューに入れるときと同じ）
        let output = export_queue::unique_output(&s.output, &export_queue::taken_outputs());
        if output != s.output {
            self.output = output.display().to_string();
            s.output = output;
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
                    warned: false,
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
        self.job = Some(Job { post, progress, cancel, pause, result, output, started: Instant::now(), eta: Mutex::default(), timeline_id, doc_id: doc.id });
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
            warned: false,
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
        let source = sites::source_checked(&doc.editor.project, &doc.seq().id, checked.as_deref());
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

    /// 映像の形式 `c` に使うエンコーダー (この PC で使えるもの)
    fn encoder_for(&self, c: Codec) -> String {
        let avail = self.avail.lock().unwrap();
        let of = custom::preset_of(c).and_then(|p| PRESETS.iter().position(|x| x.id == p.id)).and_then(|i| avail.as_ref()?.get(i));
        custom::encoder_for(c, of.map(|v| v.as_slice()))
    }

    /// 映像の引数の標準の値 (今の大きさ・コマの数で)
    fn video_standard(&self, doc: &Doc) -> String {
        let enc = self.cf.video.as_deref().unwrap_or(UNRESOLVED_AV1);
        let (size, rate) = self.result(doc, &["-c:v".to_string(), enc.to_string()]);
        custom::video_args_for(enc, &self.cf.ext, size, rate)
    }

    /// custom の映像を選ぶ (引数は標準に)
    fn choose_video(&mut self, doc: &Doc, enc: String) {
        self.cf.video = Some(enc);
        self.cf.video_args = self.video_standard(doc);
        self.cf.video_auto = self.cf.video_args.clone();
    }

    /// custom の音声を選ぶ (引数は標準に)
    fn choose_sound(&mut self, enc: &str) {
        self.cf.audio = custom::Audio::Encoder(enc.to_string());
        self.cf.audio_args = custom::recommended_audio_args(enc).to_string();
    }

    /// よく使うコンテナ `f` を選ぶ。選んであった映像・音声が入れられないなら、入れられる標準のものに
    fn choose_format(&mut self, doc: &Doc, f: &VideoFormat) {
        self.cf.muxer = custom::muxer_of(f, None).into();
        self.cf.ext = f.ext.into();
        if let Some(c) = self.cf.codec().filter(|c| !f.takes_video(*c)).and_then(|_| f.usual_video()) {
            let enc = self.encoder_for(c);
            self.choose_video(doc, enc);
        }
        let name = match (&self.cf.audio, self.cf.sound()) {
            (custom::Audio::TimelinePcm, _) => Some(custom::timeline_pcm(self.processing)),
            (_, s) => s.map(|s| s.codec()),
        };
        if name.is_some_and(|n| !f.takes_audio(n)) {
            self.choose_sound(custom::sound_encoder(f.audio_to));
        }
        self.set_output_extension();
    }

    /// 形式「custom」の欄: コンテナ・映像のエンコーダーと引数・音声のエンコーダーと引数。一覧には、よく使うものを「変換」と同じ見出しと名前で先に出し、
    /// その下に ffmpeg の全部を出す
    fn custom_rows(&mut self, ui: &mut egui::Ui, doc: &Doc, bitperfect: bool) {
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
        let note = |ui: &mut egui::Ui, t: &str| drop(ui.label(RichText::new(t).small().weak()));
        // コンテナ
        ui.label(tr!("コンテナ"));
        let format = self.cf.format();
        ui.vertical(|ui| {
            let groups = Group::ORDER.map(|g| {
                let of = VIDEO_FORMATS.iter().filter(|f| f.group == g).map(|f| Choice { key: format!("{KNOWN}{}", f.ext), label: f.label.into(), hint: lemonteavideo_i18n::tr(f.desc), refused: None });
                (g.label(), of.collect())
            });
            let muxers: Vec<(String, String)> = caps.muxers.iter().map(|m| (m.name.clone(), format!(".{}  {} ({})", m.ext(), m.long_name, m.name))).collect();
            let (key, cur) = match format {
                Some(f) => (format!("{KNOWN}{}", f.ext), f.label.to_string()),
                None => (self.cf.muxer.clone(), muxers.iter().find(|m| m.0 == self.cf.muxer).map(|m| m.1.clone()).unwrap_or_else(|| self.cf.muxer.clone())),
            };
            open_for_shot(ui, &self.open_list, "custom-muxer");
            if let Some(m) = pick(ui, "custom-muxer", (&key, &cur), &mut self.cf.filter[0], &groups, tr!("ffmpeg のすべてのコンテナ"), &muxers) {
                if let Some(f) = m.strip_prefix(KNOWN).and_then(|e| VIDEO_FORMATS.iter().find(|f| f.ext == e)) {
                    self.choose_format(doc, f);
                } else if let Some(mx) = caps.muxer(&m) {
                    self.cf.ext = mx.ext().to_string();
                    self.cf.muxer = m;
                    self.set_output_extension();
                }
            }
            if let Some(f) = format {
                note(ui, lemonteavideo_i18n::tr(f.desc));
            }
        });
        ui.end_row();
        // 映像
        ui.label(tr!("映像"));
        ui.vertical(|ui| {
            let groups = Group::ORDER.map(|g| {
                let of = Codec::ALL.into_iter().filter(|c| c.group() == g).map(|c| {
                    let fits = format.is_none_or(|f| f.takes_video(c));
                    let refused = if !fits { format.map(|f| tf!("{} に入れられません", f.label)) } else if !c.available() { Some(tr!("この PC では作れません").into()) } else { None };
                    Choice { key: format!("{KNOWN}{}", c.id()), label: c.label().into(), hint: c.desc(), refused }
                });
                (g.codec_label(), of.collect())
            });
            let items: Vec<(String, String)> = caps.video.iter().map(|e| (e.name.clone(), e.label())).collect();
            let name = self.cf.video.clone().unwrap_or_default();
            // 見出しの中のものを選んだときのエンコーダーなら、形式の名前で
            let codec = self.cf.codec().filter(|c| self.encoder_for(*c) == name);
            let (key, cur) = match codec {
                _ if name.is_empty() => (String::new(), tr!("AV1 (使えるエンコーダーを確認中)").to_string()),
                Some(c) => (format!("{KNOWN}{}", c.id()), format!("{}  ({name})", c.label())),
                None => (name.clone(), items.iter().find(|i| i.0 == name).map(|i| i.1.clone()).unwrap_or(name)),
            };
            open_for_shot(ui, &self.open_list, "custom-video");
            if let Some(v) = pick(ui, "custom-video", (&key, &cur), &mut self.cf.filter[1], &groups, tr!("ffmpeg のすべてのエンコーダー"), &items) {
                let enc = match v.strip_prefix(KNOWN).and_then(|id| Codec::ALL.into_iter().find(|c| c.id() == id)) {
                    Some(c) => self.encoder_for(c),
                    None => v,
                };
                self.choose_video(doc, enc);
            }
            // 標準のままの引数は、大きさなどを変えたら追いかける
            let standard = self.video_standard(doc);
            if self.cf.video_args == self.cf.video_auto {
                self.cf.video_args = standard.clone();
            }
            args_row(ui, &mut self.cf.video_args, &standard, tr!("映像の引数"));
            self.cf.video_auto = standard;
            if let Some(c) = self.cf.codec() {
                note(ui, c.desc());
                let ((w, h), _) = self.result(doc, &self.encoder_args());
                if c == Codec::Vvc && w.max(h) > 4096 {
                    note(ui, tr!("8K の H.266 を作るには、空いているメモリが 14 GB ほど要ります"));
                }
            }
        });
        ui.end_row();
        let legacy = self.cf.codec().is_some_and(|c| c.group() == Group::Legacy);
        // 音声（ビットパーフェクトのときは下の欄で素材のまま）。
        // 「音声なし」と同じ状態を使う: 一覧の「なし」を選ぶとチェックが入り、チェックが入っている間はここを押せなくする
        // (下の引数の欄は残す。チェックを押したときに画面が動かないように)
        let silent = self.silent();
        if !bitperfect {
            ui.add_enabled(!silent, egui::Label::new(tr!("音声")));
            ui.add_enabled_ui(!silent, |ui| ui.vertical(|ui| self.custom_sound(ui, &caps, format, silent))).response.on_disabled_hover_text(no_audio_why());
            ui.end_row();
        }
        if legacy || !bitperfect && !silent && self.cf.sound().is_some_and(|f| f.group() == Group::Legacy) {
            ui.label("");
            note(ui, tr!("レガシーのコーデックは、品質が落ちる可能性が高いです"));
            ui.end_row();
        }
    }

    /// custom の音声の欄
    fn custom_sound(&mut self, ui: &mut egui::Ui, caps: &custom::Caps, format: Option<&'static VideoFormat>, silent: bool) {
        const PCM: &str = "\u{1}pcm";
        const NONE: &str = "\u{1}none";
        let note = |ui: &mut egui::Ui, t: &str| drop(ui.label(RichText::new(t).small().weak()));
        // 64-bit float の PCM は 32-bit float のタイムラインでは出さない (選んであったらタイムラインに合わせる PCM に戻す)
        let f64_ok = presets::f64_audio_ok(self.processing);
        if matches!(&self.cf.audio, custom::Audio::Encoder(e) if !f64_ok && presets::is_f64_pcm(e)) {
            self.cf.audio = custom::Audio::TimelinePcm;
            self.cf.audio_args.clear();
        }
        let pcm = custom::timeline_pcm(self.processing);
        let refused = |name: &str| format.filter(|f| !f.takes_audio(name)).map(|f| tf!("{} に入れられません", f.label));
        let name = |f: AudioFormat| if f == AudioFormat::Wav { "PCM 16-bit" } else { f.name() };
        let mut groups: Vec<(&str, Vec<Choice>)> = vec![("", vec![
            Choice { key: PCM.into(), label: tf!("PCM (タイムラインに合わせる: {})", pcm), hint: "", refused: refused(pcm) },
            Choice { key: NONE.into(), label: tr!("なし (映像だけ)").into(), hint: "", refused: None },
        ])];
        groups.extend(Group::ORDER.map(|g| {
            let of = AudioFormat::ALL.into_iter().filter(|f| f.group() == g).map(|f| {
                let hint = if f == AudioFormat::Wav { "" } else { f.desc() };
                Choice { key: format!("{KNOWN}{}", f.codec()), label: name(f).into(), hint, refused: refused(f.codec()) }
            });
            (g.codec_label(), of.collect())
        }));
        let items: Vec<(String, String)> = caps.audio.iter().filter(|e| f64_ok || !presets::is_f64_pcm(&e.name)).map(|e| (e.name.clone(), e.label())).collect();
        let (key, cur) = match (&self.cf.audio, self.cf.sound()) {
            _ if silent => (NONE.to_string(), tr!("なし (映像だけ)").to_string()),
            (custom::Audio::TimelinePcm, _) => (PCM.to_string(), groups[0].1[0].label.clone()),
            (custom::Audio::Encoder(e), Some(f)) if custom::sound_encoder(f) == e => (format!("{KNOWN}{}", f.codec()), format!("{}  ({e})", name(f))),
            (custom::Audio::Encoder(e), _) => (e.clone(), items.iter().find(|i| i.0 == *e).map(|i| i.1.clone()).unwrap_or_else(|| e.clone())),
        };
        open_for_shot(ui, &self.open_list, "custom-audio");
        match pick(ui, "custom-audio", (&key, &cur), &mut self.cf.filter[2], &groups, tr!("ffmpeg のすべてのエンコーダー"), &items) {
            Some(a) if a == NONE => self.no_audio = true,
            Some(a) if a == PCM => {
                self.cf.audio = custom::Audio::TimelinePcm;
                self.cf.audio_args.clear();
            }
            Some(a) => match a.strip_prefix(KNOWN).and_then(|id| AudioFormat::ALL.into_iter().find(|f| f.codec() == id)) {
                Some(f) => self.choose_sound(custom::sound_encoder(f)),
                None => self.choose_sound(&a),
            },
            None => {}
        }
        match &self.cf.audio {
            custom::Audio::Encoder(e) if e == custom::COREAUDIO_AAC => aac_settings_ui(ui, &mut self.aac),
            custom::Audio::Encoder(e) => {
                let rec = custom::recommended_audio_args(e);
                args_row(ui, &mut self.cf.audio_args, rec, tr!("音声の引数"));
            }
            custom::Audio::TimelinePcm => note(ui, tr!("音声の内部処理の形式のまま書き出します (変換しない)")),
        }
        if let Some(f) = self.cf.sound().filter(|f| *f != AudioFormat::Wav) {
            note(ui, f.desc());
        }
    }
}

/// 自己テストの画面の確認用: `list` (`--export-list`) が `id` のプルダウンなら、開いておく。窓の大きさが中身に合ってから開く
/// (小さい窓で開くと、枠が小さいままになる)
fn open_for_shot(ui: &egui::Ui, list: &str, id: &str) {
    if list == id && ui.ctx().cumulative_frame_nr() > 300 {
        egui::Popup::open_id(ui.ctx(), ui.make_persistent_id(egui::IdSalt::new(id)).with("popup"));
    }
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
    use lemonteavideo_core::BitDepth::{Eight, Ten};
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
        for z in [Size::P480, Size::Hd, Size::Fhd, Size::Qhd, Size::Uhd, Size::Uhd8k] {
            assert!(z.larger_than((640, 360)));
        }
        assert!(!Size::Sequence.larger_than((640, 360)));
        // legacy は 2K まで。ほかのプリセットと custom には上限がない
        let at = |id: &str| PRESETS.iter().position(|p| p.id == id).unwrap_or(CUSTOM);
        let limited = |preset, size, seq| {
            let mut u = ExportUi { preset, size, ..Default::default() };
            u.limit_size(seq);
            u.size.dims(seq).unwrap_or(seq)
        };
        for z in [Size::Sequence, Size::Fhd, Size::Qhd, Size::Uhd] {
            assert_eq!(limited(at("legacy"), z, uhd), (1920, 1080));
        }
        assert_eq!((limited(at("legacy"), Size::Hd, uhd), limited(at("legacy"), Size::Sequence, (1080, 1920)), limited(at("legacy"), Size::Sequence, (2160, 3840))), ((1280, 720), (1080, 1920), (1080, 1920)));
        assert_eq!((limited(at("master"), Size::Sequence, uhd), limited(at("web"), Size::Uhd, uhd), limited(CUSTOM, Size::Sequence, uhd)), (uhd, uhd, uhd));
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
        let draft = |cur, seq| auto_opts("draft", cur, (seq, Ten)).unwrap();
        // 4:2:2 を選んでいた → 4:2:0 に、プロキシはオン。ビット深度はそのまま
        assert_eq!(draft((false, Some(Yuv422), None), Yuv420), (true, Some(Yuv420), None));
        // タイムラインに任せていて、タイムラインが 4:4:4 → 4:2:0 を選ぶ
        assert_eq!(draft((false, None, Some(Ten)), Yuv444), (true, Some(Yuv420), Some(Ten)));
        // タイムラインが 4:2:0 なら「タイムライン」のまま
        assert_eq!(draft((false, None, None), Yuv420), (true, None, None));
        // すでに 4:2:0・プロキシがオンなら変えない
        assert_eq!(draft((true, Some(Yuv420), None), Yuv444), (true, Some(Yuv420), None));
        // legacy: 4:2:0 の 8 bpc に。タイムラインがそうなら「タイムライン」のまま。ほかのプリセットでは変えない
        assert_eq!(auto_opts("legacy", (false, None, None), (Yuv444, Ten)), Some((false, Some(Yuv420), Some(Eight))));
        assert_eq!(auto_opts("legacy", (true, None, Some(Ten)), (Yuv420, Eight)), Some((true, None, Some(Eight))));
        assert_eq!(auto_opts("legacy", (false, None, None), (Yuv420, Eight)), Some((false, None, None)));
        assert_eq!((auto_opts("master", (false, None, None), (Yuv444, Ten)), auto_opts(CUSTOM_ID, (false, None, None), (Yuv444, Ten))), (None, None));
    }

    #[test]
    fn leaving_draft_restores_only_untouched() {
        let before = (false, Some(Yuv422), None);
        let set = (true, Some(Yuv420), Some(Eight));
        // 何も触っていなければ前の値に
        assert_eq!(leave_auto(set, before, set), before);
        // プロキシを手で切っていたら、そのまま (ほかは戻す)
        assert_eq!(leave_auto((false, Some(Yuv420), Some(Eight)), before, set), (false, Some(Yuv422), None));
        // 色差・ビット深度を手で変えていたら、そのまま
        assert_eq!(leave_auto((true, Some(Yuv444), Some(Ten)), before, set), (false, Some(Yuv444), Some(Ten)));
    }

    /// master の種類: はじめは H.265 の MOV。FFV1 だけ MKV。ProRes は色差とビット深度が決まり、NVENC の設定は出ない
    #[test]
    fn master_kinds() {
        let (seq, big) = ((7680, 4320), (30720, 17280));
        let mut u = ExportUi { output: "D:/a/b.mov".into(), ..Default::default() };
        assert_eq!((u.preset_ref().unwrap().id, u.extension(), u.format_name().as_str(), u.own_master()), ("master", "mov", "master", None));
        assert!(u.encoder_args().contains(&"hevc_nvenc".to_string()) && u.size_refused(Size::Sequence, big, None).is_none());
        for (id, ext, name, enc) in [
            ("prores-hq", "mov", "master ProRes 422 HQ", "prores_ks_vulkan"),
            ("prores-4444xq", "mov", "master ProRes 4444 XQ", "prores_ks_vulkan"),
            ("ffv1", "mkv", "master FFV1", "ffv1_vulkan"),
        ] {
            u.select_preset(&format!("master:{id}"));
            let a = u.encoder_args();
            assert_eq!((u.extension(), u.format_name().as_str()), (ext, name));
            assert!(a.contains(&enc.to_string()) && a.contains(&"-c:a".to_string()) && !a.iter().any(|x| x.contains("nvenc")), "{a:?}");
            assert!(passes::fit(&a).why_not().is_some());
            // 32K のタイムラインは、1 枚の絵の上限を超えるので 8K までに
            assert!(u.size_refused(Size::Sequence, seq, None).is_none() && u.size_refused(Size::Sequence, big, None).unwrap().contains("16K"));
            u.limit_size(big);
            assert_eq!(u.size, Size::Uhd8k);
        }
        u.no_audio = true;
        assert!(u.encoder_args().ends_with(&["-an".into()]));
        // 透過: 種類で書き出せないものを選んでいたら、黒い背景に (選んだ値は残す)
        u.select_preset("master:prores-4444:inside");
        assert!(u.alpha_now() == Alpha::Inside && u.encoder_args().windows(2).any(|a| a == ["-alpha_bits", "16"]));
        u.select_preset("master:prores-hq");
        assert!(u.alpha_now() == Alpha::Black && u.encoder_args().windows(2).any(|a| a == ["-alpha_bits", "0"]));
        u.select_preset("master:hevc:matte");
        assert_eq!(u.alpha_now(), Alpha::Matte);
        u.select_preset("web");
        assert_eq!(u.alpha_now(), Alpha::Black);
        // ほかのプリセットには効かない
        u.select_preset("web");
        assert_eq!((u.own_master(), u.extension()), (None, "webm"));
        assert_eq!((rate_text(880.4), rate_text(7040.0)), ("880 Mbps".into(), "7.0 Gbps".into()));
    }

    /// legacy の種類: AVI は 480 の 30 fps、MPG は 240 の 30 fps まで。大きさは昔の機器で再生できるものに
    #[test]
    fn legacy_kinds_have_their_limits() {
        let at = |id: &str| PRESETS.iter().position(|p| p.id == id).unwrap();
        let ui = |legacy, size| ExportUi { preset: at("legacy"), legacy, size, ..Default::default() };
        let k8 = (7680, 4320);
        for (c, size, refused, dims, small) in [(Combo::Avi, Size::P480, Size::Hd, (720, 400), (624, 352)), (Combo::Mpg, Size::P240, Size::P360, (352, 198), (352, 198))] {
            let mut u = ui(c, Size::Fhd);
            assert_eq!((u.extension().to_string(), Size::default_for(u.preset_ref())), (c.id().to_string(), size));
            assert!(u.size_refused(refused, k8, None).is_some_and(|r| r == c.size_reason()) && u.size_refused(Size::Sequence, k8, None).is_some() && u.size_refused(size, k8, None).is_none());
            u.limit_size(k8);
            assert_eq!((u.size, u.dims(k8)), (size, Some(dims)));
            assert!(u.old_codec() == Some(c.codec()) && u.to_sdr());
            // 小さいタイムライン
            let mut u = ui(c, size);
            u.limit_size((640, 360));
            assert_eq!(u.dims((640, 360)), Some(small), "{c:?} {:?}", u.size);
        }
        // MP4 は今までどおり
        let u = ui(Combo::Mp4, Size::Fhd);
        assert_eq!((u.extension(), u.dims(k8), u.old_codec()), ("mp4", Some((1920, 1080)), None));
        // 種類・プリセットを変える: 解像度は、手で変えていなければ、新しい既定に
        let mut u = ui(Combo::Mp4, Size::Fhd);
        let prev = Size::default_for(u.preset_ref());
        u.legacy = Combo::Mpg;
        u.format_changed(prev);
        assert_eq!((u.size, u.format_name().as_str()), (Size::P240, "legacy MPG"));
        let prev = Size::default_for(u.preset_ref());
        u.preset = at("web");
        u.format_changed(prev);
        assert_eq!((u.size, u.extension(), u.format_name().as_str(), u.to_sdr()), (Size::Sequence, "webm", "web", false));
        let mut u = ExportUi { size: Size::P360, ..ui(Combo::Avi, Size::P360) };
        let prev = Size::default_for(u.preset_ref());
        u.preset = at("master");
        u.format_changed(prev);
        assert_eq!(u.size, Size::P360);
    }

    /// AV1 を GPU で作れない PC で web を見ても、ほかの形式で選んだエンコーダーは変わらない
    #[test]
    fn looking_at_web_does_not_change_the_other_formats() {
        let mut u = ExportUi { backend: Backend::Nvenc, ..Default::default() };
        let list = PRESETS.iter().map(|p| if p.id == "web" { vec![Backend::Cpu, Backend::CpuAom] } else { vec![Backend::Nvenc, Backend::Cpu] }).chain([vec![Backend::Cpu]]).collect();
        *u.avail.lock().unwrap() = Some(list);
        let video = |u: &ExportUi| u.setting_args(true).iter().skip_while(|a| *a != "-c:v").nth(1).cloned().unwrap();
        u.select_preset("web");
        assert_eq!((u.encoder(), video(&u).as_str()), (Backend::Cpu, "libsvtav1"));
        u.select_preset("master");
        assert_eq!((u.encoder(), video(&u).as_str()), (Backend::Nvenc, "hevc_nvenc"));
        // 自分で選べば、どの形式でも、それ
        u.set_encoder(Backend::Cpu);
        u.select_preset("web");
        u.select_preset("legacy");
        assert_eq!((u.encoder(), u.backend), (Backend::Cpu, Backend::Cpu));
        // 1 つも使えなければ、選んだもののまま（書き出しのときに知らせる）
        *u.avail.lock().unwrap() = Some(PRESETS.iter().map(|_| vec![]).collect());
        assert_eq!(u.encoder(), Backend::Cpu);
    }

    /// web の種類: はじめは AV1。VP9 で選んだエンコーダーは、ほかの形式に持ち越さない
    #[test]
    fn web_vp9_keeps_its_own_encoder() {
        let mut u = ExportUi { backend: Backend::Nvenc, ..Default::default() };
        u.select_preset("web");
        assert_eq!((u.web, u.is_vp9(), u.encoder(), u.format_name().as_str(), u.extension()), (Combo::Webm, false, Backend::Nvenc, "web", "webm"));
        let video = |u: &ExportUi| u.setting_args(true).iter().skip_while(|a| *a != "-c:v").nth(1).cloned().unwrap();
        assert_eq!(video(&u), "av1_nvenc");
        u.select_preset("web:vp9");
        assert_eq!((u.is_vp9(), u.encoder(), u.format_name().as_str(), u.extension(), video(&u).as_str()), (true, Backend::Qsv, "web VP9", "webm", "vp9_qsv"));
        u.select_encoder("libvpx-vp9");
        assert_eq!((u.encoder(), u.backend, video(&u).as_str()), (Backend::Cpu, Backend::Nvenc, "libvpx-vp9"));
        // 使えるエンコーダーは、AV1 と VP9 で別に調べたもの
        assert_eq!(u.avail_index(), PRESETS.len());
        u.select_preset("master");
        assert_eq!((u.is_vp9(), u.encoder(), video(&u).as_str()), (false, Backend::Nvenc, "hevc_nvenc"));
        u.select_preset("web:webm");
        assert_eq!((u.encoder(), video(&u).as_str(), PRESETS[u.avail_index()].id), (Backend::Nvenc, "av1_nvenc", "web"));
    }

    /// custom: コンテナを選ぶと、入れられない映像・音声を、入れられる標準のものに替える。古い形式の大きさの上限
    #[test]
    fn custom_keeps_the_parts_together() {
        let st = lemonteavideo_core::SequenceSettings { width: 7680, height: 4320, frame_rate: lemonteavideo_core::Rational::integer(60), ..Default::default() };
        let mut ed = lemonteavideo_core::Editor::new(lemonteavideo_core::Project::new("t", st.clone()));
        let s = ed.apply(lemonteavideo_core::command::Command::CreateTimeline { name: "tl".into(), settings: Some(st) }).unwrap().created[0].clone();
        let mut doc = Doc::from_project(ed.project, None, false);
        doc.seq_id = s;
        let mut u = ExportUi { preset: CUSTOM, ..Default::default() };
        let format = |ext: &str| VIDEO_FORMATS.iter().find(|f| f.ext == ext).unwrap();
        let k8 = (7680, 4320);
        *u.avail.lock().unwrap() = Some(PRESETS.iter().map(|_| vec![Backend::Amf]).collect());
        u.choose_video(&doc, u.encoder_for(Codec::Hevc));
        assert_eq!((u.cf.video.as_deref(), u.encoder_for(Codec::Av1).as_str()), (Some("hevc_amf"), "av1_amf"));
        // MP4 に PCM は入れない。MKV に戻しても、選んだものはそのまま
        u.choose_format(&doc, format("mp4"));
        assert_eq!((u.cf.muxer(), u.cf.codec(), u.cf.sound()), ("mp4", Some(Codec::Hevc), Some(AudioFormat::Aac)));
        u.choose_format(&doc, format("avi"));
        assert_eq!((u.cf.video.as_deref(), u.cf.sound(), u.old_codec()), (Some("h263p"), Some(AudioFormat::Mp3), Some(Codec::H263)));
        u.choose_video(&doc, u.encoder_for(Codec::Mpeg4));
        assert!(u.cf.video_args.contains("-tag:v XVID") && !u.cf.video_args.contains("-r "), "{}", u.cf.video_args);
        u.choose_format(&doc, format("wmv"));
        assert_eq!((u.cf.muxer(), u.cf.video.as_deref(), u.cf.sound()), ("asf", Some("wmv3_mf"), Some(AudioFormat::Wma)));
        // MPG: 映像に合わせて、入れ物の形を変える。最大ビットレートは大きさで決まる
        u.choose_format(&doc, format("mpg"));
        assert_eq!((u.cf.muxer(), u.cf.codec(), u.cf.sound()), ("vob", Some(Codec::H262), Some(AudioFormat::Mp2)));
        assert!(u.cf.video_args.contains("-maxrate 80000k") && u.cf.video_args.contains("-g 30"), "{}", u.cf.video_args);
        u.choose_video(&doc, u.encoder_for(Codec::Mpeg1));
        assert_eq!((u.cf.muxer(), u.args_with(true).join(" ").ends_with("-c:a mp2 -b:a 384k -f mpeg")), ("mpeg", true));
        for (z, max) in [(Size::P480, "-maxrate 60000k"), (Size::P360, "-maxrate 15000k"), (Size::P240, "-maxrate 15000k")] {
            u.size = z;
            assert!(u.video_standard(&doc).contains(max), "{z:?} {}", u.video_standard(&doc));
        }
        // 上限より大きい解像度は選べない。「タイムライン」は選べて、縮める
        assert!(u.size_refused(Size::Qhd, k8, u.old_codec()).is_some_and(|r| r.contains("2K")) && u.size_refused(Size::Fhd, k8, u.old_codec()).is_none() && u.size_refused(Size::Sequence, k8, u.old_codec()).is_none());
        u.size = Size::Uhd;
        u.limit_size(k8);
        assert_eq!((u.size, u.result(&doc, &u.encoder_args())), (Size::Sequence, ((1920, 1080), lemonteavideo_core::Rational::integer(60))));
        // H.264 には、解像度の上限をかけない
        u.choose_format(&doc, format("mp4"));
        u.choose_video(&doc, u.encoder_for(Codec::H264));
        assert!(Size::NAMED.into_iter().all(|z| u.size_refused(z, k8, u.old_codec()).is_none()) && !u.to_sdr());
        // GPU も x264・x265 もない PC
        *u.avail.lock().unwrap() = Some(PRESETS.iter().map(|_| vec![]).collect());
        assert_eq!([Codec::H264, Codec::Hevc, Codec::Av1].map(|c| u.encoder_for(c)), ["libopenh264", "libkvazaar", "libsvtav1"]);
        // ffmpeg の一覧から選んだ、ほかのものはそのまま
        u.cf.video = Some("ffv1".into());
        u.choose_format(&doc, format("mkv"));
        assert_eq!((u.cf.video.as_deref(), u.cf.muxer(), u.old_codec()), (Some("ffv1"), "matroska", None));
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
        assert!(!bp_fits(BpCodec::Pcm, "mpg", S::S16) && !bp_fits(BpCodec::Flac, "mpg", S::S16) && bp_fits(BpCodec::Pcm, "avi", S::S16));
        assert!(!bp_fits(BpCodec::Pcm, "mp4", S::F32) && !bp_fits(BpCodec::Flac, "webm", S::S16));
        assert!(!bp_fits(BpCodec::Flac, "mov", S::S24) && bp_fits(BpCodec::Flac, "mkv", S::S24));
        assert!(!bp_fits(BpCodec::WavPack, "mov", S::S24) && bp_fits(BpCodec::WavPack, "mka", S::S24));
        // 自動で選んだものは、書き出しの側の決まり (fix_encoder_args) でも通る
        for ext in ["mov", "mkv", "mka", "mp4", "wv", "wav", "avi", "mpg"] {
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
        e.sync_preset((Yuv420, Eight));
        assert_eq!((e.use_proxy, e.chroma), (false, Some(Yuv444)));
        e.sync_preset((Yuv420, Eight));
        assert_eq!((e.use_proxy, e.chroma), (false, Some(Yuv444)));
        e.preset = draft;
        e.sync_preset((Yuv420, Eight));
        assert_eq!((e.use_proxy, e.chroma), (true, Some(Yuv420)));
        // 選んだ後に手で戻したら、次のフレームでも戻さない
        e.use_proxy = false;
        e.chroma = Some(Yuv422);
        e.sync_preset((Yuv420, Eight));
        assert_eq!((e.use_proxy, e.chroma), (false, Some(Yuv422)));
        // master に戻す: 手で変えた値はそのまま
        e.preset = master;
        e.sync_preset((Yuv420, Eight));
        assert_eq!((e.use_proxy, e.chroma), (false, Some(Yuv422)));
        // もう一度 draft → master: 触らなければ前の値に戻る
        e.preset = draft;
        e.sync_preset((Yuv420, Eight));
        assert_eq!((e.use_proxy, e.chroma), (true, Some(Yuv420)));
        e.preset = master;
        e.sync_preset((Yuv420, Eight));
        assert_eq!((e.use_proxy, e.chroma), (false, Some(Yuv422)));
        // legacy: 4:2:0 の 8 bpc に。draft へ移ると、前の値から合わせ直す
        e.preset = PRESETS.iter().position(|p| p.id == "legacy").unwrap();
        e.sync_preset((Yuv444, Ten));
        assert_eq!((e.use_proxy, e.chroma, e.bit_depth), (false, Some(Yuv420), Some(Eight)));
        e.preset = draft;
        e.sync_preset((Yuv444, Ten));
        assert_eq!((e.use_proxy, e.chroma, e.bit_depth), (true, Some(Yuv420), None));
        e.preset = master;
        e.sync_preset((Yuv444, Ten));
        assert_eq!((e.use_proxy, e.chroma, e.bit_depth), (false, Some(Yuv422), None));
    }
}
