//! することの計画: 画面で選んだこと (`Want`) と調べたこと (`Look`) から、ファイルごとに、そのまま写すか・作り直すか・何もしなくてよいかを決め、
//! ffmpeg の引数を組み立てる。ファイルも ffmpeg も動かさない (動かすのは `exec`)。
//!
//! - 作り直さずに済む映像は、そのまま写す (`Want::keep`。速くて、画質も落ちない)
//! - 元より大きい解像度・多いコマ数にはしない (選んだ値は「ここまで下げる」の意味)
//! - 「大きさを決める」は MP4 の H.265 (同じ大きさで、H.264 より高い解像度を保てる)
//! - 画質の「標準」は、動画編集の書き出しの legacy (H.264)・web (AV1) と同じ値。設定は 1 段軽くして速くする (`presets::faster`)
//! - 動画サイト向けは、書き出しと同じ上限の表と決め方 (`sites`)

use crate::look::{Look, Picture};
use crate::plan::{self, AacEncoder, Action, AudioFormat, AudioMode, FilePlan, Output, Target, IN, OUT, VIDEO_FORMATS};
use lemonteavideo_core::vr::Vr;
use lemonteavideo_core::source::{Crop, Deinterlace, StreamShape};
use lemonteavideo_core::{BitDepth, ColorSpace, Rational, SourceFx};
pub use lemonteavideo_media::codecs::{Codec, Quality, Work};
use lemonteavideo_media::codecs::{CpuJob, even, evenly, inside, sixteens};
use lemonteavideo_media::cut::{StreamInfo, StreamKind};
use lemonteavideo_media::encoders;
use lemonteavideo_media::letterbox::{self, Trim};
/// 「小さくして保存」「どこでも再生」で選ぶ形式。書き出しの web・legacy と同じもの
pub use lemonteavideo_media::formats::Combo as Preset;
use lemonteavideo_media::presets::{self, Backend};
use lemonteavideo_media::probe::stereo_filter;
use lemonteavideo_core::edition;
use lemonteavideo_media::sites::{self, Refusal};
use lemonteavideo_media::source_fx;
use lemonteavideo_media::still::Trc;
use lemonteavideo_ui::labels::{footage_label, fps_decimal};
use std::path::Path;

/// すること (画面で選ぶ 6 つ)
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Purpose {
    /// 動画サイトに投稿
    Site,
    /// どこでも再生 (書き出しの legacy と同じ MP4 か、もっと古い MPG)
    Any,
    /// 小さくして保存 (書き出しの web と同じ WebM)
    Web,
    /// カスタム (コンテナと、映像・音声のコーデックを選ぶ)
    Custom,
    /// 形式だけ変える
    Remux,
    /// 音声だけ取り出す
    Audio,
}

impl Purpose {
    /// 画面に並べる順
    pub const ALL: [Purpose; 6] = [Purpose::Site, Purpose::Web, Purpose::Any, Purpose::Remux, Purpose::Audio, Purpose::Custom];

    /// 設定ファイル・コマンドラインでの名前
    pub fn id(self) -> &'static str {
        match self {
            Purpose::Site => "site",
            Purpose::Any => "legacy",
            Purpose::Web => "web",
            Purpose::Custom => "custom",
            Purpose::Remux => "remux",
            Purpose::Audio => "audio",
        }
    }

    pub fn from_id(s: &str) -> Option<Purpose> {
        Purpose::ALL.iter().copied().find(|p| p.id() == s)
    }

    /// 選べる形式 (「小さくして保存」「どこでも再生」だけ)
    pub fn presets(self) -> &'static [Preset] {
        match self {
            Purpose::Web => &Preset::WEB,
            Purpose::Any => &Preset::LEGACY,
            _ => &[],
        }
    }

    /// 選べる解像度。「どこでも再生」は、書き出しの legacy と同じ 2K まで (カスタムの H.264 には、この制限を掛けない)
    pub fn sizes(self) -> &'static [Size] {
        match self {
            Purpose::Any => &[Size::Original, Size::P240, Size::P360, Size::P480, Size::P720, Size::K2],
            Purpose::Web | Purpose::Custom => &Size::ALL,
            _ => &[],
        }
    }
}

/// 選べる、いちばん大きい解像度
pub fn most_size(p: Preset) -> Option<Size> {
    Size::ALL.into_iter().find(|z| z.class().is_some() && z.class() == p.most())
}

/// 作り直さなくてよい映像か (`ext` は、元のファイルの拡張子)。AVI は、もう AVI のものだけ (MP4・MKV のものは、コマの順番の書き方が
/// 違って、昔の機器では乱れることがある)
fn takes(p: Preset, v: &Picture, ext: &str) -> bool {
    match p {
        Preset::Webm => matches!(v.codec.as_str(), "av1" | "vp9"),
        Preset::Vp9 => v.codec == "vp9",
        Preset::Avi if ext != "avi" => false,
        _ => p.codec().is(&v.codec) && v.plain() && !v.color_space().is_hdr() && !v.full_range,
    }
}

/// 解像度 (元より大きくはしない)
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Size {
    Original,
    K4,
    /// 2560x1440
    K25,
    K2,
    P720,
    P480,
    P360,
    P240,
}

impl Size {
    /// 画面に並べる順 (動画編集の書き出しと同じく、「元のまま」のあとは小さい順)
    pub const ALL: [Size; 8] = [Size::Original, Size::P240, Size::P360, Size::P480, Size::P720, Size::K2, Size::K25, Size::K4];

    pub fn label(self) -> &'static str {
        match self {
            Size::Original => tr!("元のまま"),
            Size::K4 => "4K",
            Size::K25 => "2.5K",
            Size::K2 => "2K",
            Size::P720 => "720",
            Size::P480 => "480",
            Size::P360 => "360",
            Size::P240 => "240",
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Size::Original => "original",
            Size::K4 => "4k",
            Size::K25 => "2.5k",
            Size::K2 => "2k",
            Size::P720 => "720",
            Size::P480 => "480",
            Size::P360 => "360",
            Size::P240 => "240",
        }
    }

    /// `other` より大きい枠か (「元のまま」は含まない)
    pub fn above(self, other: Size) -> bool {
        self.class().zip(other.class()).is_some_and(|(a, b)| a.1 > b.1)
    }

    /// 元の大きさ `source` より大きくなるか (画面では選べない)
    pub fn larger_than(self, (w, h): (u32, u32)) -> bool {
        self.class().is_some_and(|c| {
            let (bw, bh) = if h > w { (c.1, c.0) } else { c };
            bw > w && bh > h
        })
    }

    /// 16:9 の横長の枠
    fn class(self) -> Option<(u32, u32)> {
        match self {
            Size::Original => None,
            Size::K4 => Some((3840, 2160)),
            Size::K25 => Some((2560, 1440)),
            Size::K2 => Some((1920, 1080)),
            Size::P720 => Some((1280, 720)),
            Size::P480 => Some((854, 480)),
            Size::P360 => Some((640, 360)),
            Size::P240 => Some((426, 240)),
        }
    }
}

/// カスタムの映像
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum VideoMode {
    Make(Codec),
    /// そのまま (無劣化)
    Keep,
    /// 入れない
    Remove,
    /// ffmpeg のエンコーダー (名前)
    Raw(&'static str),
}

impl VideoMode {
    /// 画面に並べる順 (音声と同じく、そのまま → 入れない → 見出しごとの形式)
    pub const ALL: [VideoMode; 2 + Codec::ALL.len()] = {
        let mut all = [VideoMode::Keep; 2 + Codec::ALL.len()];
        all[1] = VideoMode::Remove;
        let mut i = 0;
        while i < Codec::ALL.len() {
            all[2 + i] = VideoMode::Make(Codec::ALL[i]);
            i += 1;
        }
        all
    };

    pub fn id(self) -> &'static str {
        match self {
            VideoMode::Make(c) => c.id(),
            VideoMode::Keep => "copy",
            VideoMode::Remove => "none",
            VideoMode::Raw(e) => plan::intern(&format!("{RAW}{e}")),
        }
    }

    pub fn from_id(id: &str) -> Option<VideoMode> {
        id.strip_prefix(RAW).filter(|e| !e.is_empty()).map(|e| VideoMode::Raw(plan::intern(e))).or_else(|| VideoMode::ALL.into_iter().find(|m| m.id() == id))
    }

    pub fn label(self) -> &'static str {
        match self {
            VideoMode::Make(c) => c.label(),
            VideoMode::Keep => tr!("そのまま (無劣化)"),
            VideoMode::Remove => tr!("入れない"),
            VideoMode::Raw(e) => e,
        }
    }

    /// コンテナ (`VIDEO_FORMATS` の番号) に入れられるか (そのままのものは、素材しだい)
    pub fn fits(self, format: usize) -> bool {
        match self {
            VideoMode::Make(c) => VIDEO_FORMATS[format].video.is_none_or(|v| v.contains(&c.id())),
            _ => true,
        }
    }
}

/// 設定ファイルでの、ffmpeg のエンコーダーの名前の頭 (形式の名前と区別する)
pub const RAW: &str = "ffmpeg:";

/// カスタムで選ぶもの
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Custom {
    /// 入れ物 (`VIDEO_FORMATS` の番号)
    pub container: usize,
    pub video: VideoMode,
    pub audio: AudioMode,
    pub size: Size,
    /// 自分で書いた、映像・音声の引数 (`-c:v`・`-c:a` の後ろ)。標準のままなら None
    pub video_args: Option<&'static str>,
    pub audio_args: Option<&'static str>,
}

impl Custom {
    /// 音声のエンコーダーの名前 (引数を自分で決められるもの。AAC は CoreAudio AAC を使うことがあるので、FFmpeg の AAC のときだけ)
    pub fn sound_encoder(&self, aac: AacEncoder) -> Option<&'static str> {
        match self.audio {
            AudioMode::Raw(e) => Some(e),
            AudioMode::Convert(AudioFormat::Aac) => (aac == AacEncoder::Ffmpeg).then_some("aac"),
            AudioMode::Convert(f) => Some(encoders::sound_encoder(f)),
            _ => None,
        }
    }

    /// エンコーダーか引数を自分で決めた音声は、その 2 つをつないだものに
    fn with_sound(self, aac: AacEncoder) -> Custom {
        let raw = match (self.sound_encoder(aac), self.audio_args, self.audio) {
            (Some(e), Some(a), _) => format!("{e} {a}"),
            (Some(e), None, AudioMode::Raw(_)) => format!("{e} {}", encoders::recommended_audio_args(e)),
            _ => return self,
        };
        Custom { audio: AudioMode::Raw(plan::intern(raw.trim())), ..self }
    }

    /// 選んだコンテナに入れられる映像。入れられなければ、入れられる最初の形式 (WebM は AV1、WMV は WMV、AVI は H.263、MPG は H.262)。
    /// 選んだ値は、コンテナを戻したときのために残す
    pub fn fitting(&self) -> VideoMode {
        if self.video.fits(self.container) { self.video } else { VIDEO_FORMATS[self.container].usual_video().map_or(VideoMode::Keep, VideoMode::Make) }
    }
}

/// 画面で選んだこと
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Want {
    pub purpose: Purpose,
    pub site: sites::Options,
    /// 「どこでも再生」と「小さくして保存」の形式
    pub any_preset: Preset,
    pub web_preset: Preset,
    /// 「小さくして保存」の VP9 を、CPU だけで作る (オフなら、QSV で作れれば QSV で)
    pub vp9_cpu: bool,
    /// 「どこでも再生」と「小さくして保存」の解像度 (はじめの値が違うので別々に覚える)
    pub any_size: Size,
    pub web_size: Size,
    /// 1 秒のコマの数 (これより多いものを、ここまで減らす。None は元のまま)。`Purpose` の番号の順に、映像を作り直す 4 つの分
    pub fps: [Option<Rational>; 4],
    pub quality: Quality,
    /// 大きさを決める: 上限 (MB。10^6 バイト。None は決めない)。`Purpose` の番号の順 (動画サイト向けでは使わない)
    pub limits: [Option<u32>; 4],
    pub no_audio: bool,
    /// 対応するエンコーダーで、2 回通して作る (マルチパス)
    pub multipass: bool,
    /// 作り直さなくてよい映像は、そのまま入れる
    pub keep: bool,
    /// 「形式だけ変える」の入れ物 (`VIDEO_FORMATS` の番号) と音声
    pub container: usize,
    pub audio: AudioMode,
    /// 「音声だけ取り出す」の形式 (None はそのまま)
    pub sound: Option<AudioFormat>,
    pub custom: Custom,
    /// VR の動画のメタデータ (None は元のまま)。「その動画が何か」なので、次に開いたときには残さない
    pub vr: Option<Vr>,
    /// 設定に合わない素材を、断らずに自動で調整する (一括設定のとき。画面が決める。覚えない)
    pub adjust: bool,
}

impl Default for Want {
    fn default() -> Self {
        // 古い Windows 向けの版: 軽い「どこでも再生」から始める。「小さくして保存」は VP8 (VP9 の 8 倍ほど速く作れる)
        let (purpose, any_size, codec) = if edition::LEGACY { (Purpose::Any, Size::P480, Codec::H264) } else { (Purpose::Web, Size::K2, Codec::Hevc) };
        let web_preset = if edition::LEGACY { Preset::WebVp8 } else { Preset::Webm };
        Want { purpose, site: Default::default(), any_preset: Preset::Mp4, web_preset, vp9_cpu: edition::LEGACY, any_size, web_size: Size::Original, fps: [None, Some(Rational::integer(60)), None, None], quality: Quality::Standard, limits: [None; 4], no_audio: false, multipass: false, keep: true, container: 0, audio: AudioMode::Keep, sound: None,
            custom: Custom { container: 0, video: VideoMode::Make(codec), audio: AudioMode::Keep, size: Size::Original, video_args: None, audio_args: None }, vr: None, adjust: false }
    }
}

impl Want {
    /// `v` をこの設定で変換したあとの、VR の動画のメタデータ
    pub fn vr_of(&self, v: &Picture) -> Vr {
        self.vr.unwrap_or(v.vr)
    }

    /// 映像を作り直すことがあるか
    pub fn makes(&self) -> bool {
        match self.purpose {
            Purpose::Site | Purpose::Any | Purpose::Web => true,
            Purpose::Custom => matches!(self.custom.fitting(), VideoMode::Make(_) | VideoMode::Raw(_)),
            Purpose::Remux | Purpose::Audio => false,
        }
    }

    /// 今の用途の、選んだ形式 (「小さくして保存」「どこでも再生」だけ)
    pub fn preset(&self) -> Option<Preset> {
        let mut w = *self;
        w.preset_mut().copied()
    }

    pub fn preset_mut(&mut self) -> Option<&mut Preset> {
        match self.purpose {
            Purpose::Any => Some(&mut self.any_preset),
            Purpose::Web => Some(&mut self.web_preset),
            _ => None,
        }
    }

    /// 今の用途の、選んだ解像度 (選んだ形式の上限まで)
    pub fn size(&self) -> Size {
        match self.purpose {
            Purpose::Any => most_size(self.any_preset).filter(|most| self.any_size.above(*most)).unwrap_or(self.any_size),
            Purpose::Web => self.web_size,
            Purpose::Custom => self.custom.size,
            _ => Size::Original,
        }
    }

    /// 今の用途の、大きさの上限 (MB)。動画サイト向けと、映像を作り直さない用途・大きさを決められない形式にはない
    pub fn limit_mut(&mut self) -> Option<&mut Option<u32>> {
        let sizable = self.purpose != Purpose::Custom || matches!(self.custom.fitting(), VideoMode::Make(c) if c.sizable()) && self.custom.video_args.is_none();
        if self.purpose == Purpose::Site || !self.makes() || !sizable { None } else { self.limits.get_mut(self.purpose as usize) }
    }

    /// 今の用途の、大きさの上限 (バイト)
    fn limit(&self) -> Option<u64> {
        let mut w = *self;
        w.limit_mut().copied().flatten().map(|m| m as u64 * 1_000_000)
    }

    /// 今の用途の、1 秒のコマの数 (選んだ形式の上限より多ければ、選んでいないのと同じ。`decide` が、割り切れる数まで減らす)
    pub fn rate(&self) -> Option<Rational> {
        let most = self.preset().and_then(Preset::most_fps);
        self.fps.get(self.purpose as usize).copied().flatten().filter(|r| most.is_none_or(|m| *r <= m))
    }

    pub fn rate_mut(&mut self) -> Option<&mut Option<Rational>> {
        self.fps.get_mut(self.purpose as usize)
    }
}

/// 1 秒 `rate` コマの映像を `want` まで減らすときの、実際の数 (減らさないなら None)。
/// 119.88 に 60 を選んだときのように、n/1.001 なら割り切れるときはそれに (割り切れないと、コマの間隔がそろわず、動きがかくつく)
fn lower(rate: Rational, want: Option<Rational>) -> Option<Rational> {
    let want = want?;
    let ntsc = want * Rational::new(1000, 1001);
    let whole = |r: Rational| (rate / r).den() == 1;
    let r = if want.den() == 1 && !whole(want) && whole(ntsc) { ntsc } else { want };
    (r < rate).then_some(r)
}

/// 古い映像の直し方 (ファイルごと)
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Fix {
    /// インターレースを解除する
    pub deinterlace: bool,
    /// 画素の縦横比を反映する
    pub aspect: bool,
    /// レターボックスを削る
    pub letterbox: bool,
}

impl Fix {
    /// 全部直す
    pub const AUTO: Fix = Fix { deinterlace: true, aspect: true, letterbox: true };
}

/// できあがりについて伝えること
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Note {
    Deinterlaced,
    /// 比率を反映した大きさ
    Aspect(u32, u32),
    /// インターレースのまま残る
    StripesLeft,
    /// レターボックスを削る (削ったあとの縦横比)
    Trimmed(f64),
    /// 映像を作り直さないので、レターボックスが残る
    BandsLeft,
    /// VR の動画のメタデータを付ける・替える (平らなら、外す)
    VrMark(Vr),
    /// 選んだ形式には、VR のメタデータを付けられない
    VrLost,
    /// HDR から SDR にする
    FromHdr,
    /// 音声が何本もあるうちの 1 本だけを入れる
    OneAudio(usize),
    /// 字幕を入れない (下の一覧で選べば入る)
    NoSubtitles(usize),
    /// 上限に収めるために、画質がかなり落ちる
    Rough,
    /// コマの数が割り切れない (元の数・減らした数)
    Uneven(Rational, Rational),
    /// 自動の調整: 元が選んだ解像度より小さい・選んだ数よりコマが少ないので、変えない (元の値。大きさの true はインターレース)
    SmallSource(u32, u32, bool),
    SlowSource(Rational),
    /// 自動の調整: 選んだコンテナに入れられない映像なので、別のものにする (`VIDEO_FORMATS` の番号)
    Instead(usize, usize),
    /// 上限に収まる、音声の形式とビットレート (kbps)
    SoundRate(&'static str, u32),
    /// その形式で作れる大きさまで小さくする (呼び名)
    Most(Codec, &'static str),
    /// その形式で作れるコマの数にする (元の数・作る数)
    Rate(Codec, Rational, Rational),
    /// 決まった大きさに収めるので、余った所が黒い帯になる (H.261)
    Bars,
    /// 作るのに、とても多くのメモリを使う (8K の H.266)
    Heavy,
}

impl Note {
    pub fn text(self) -> String {
        match self {
            Note::Deinterlaced => tr!("インターレースを解除").into(),
            Note::Aspect(w, h) => tf!("比率を反映 ({w}x{h})"),
            Note::StripesLeft => tr!("インターレースのままなので、動きのある所に横じまが残ります").into(),
            Note::Trimmed(r) => tf!("レターボックスを削る ({})", letterbox::ratio_name(r)),
            Note::VrMark(v) if v.is_vr() => tf!("VR のメタデータを付ける ({})", v.label()),
            Note::VrMark(_) => tr!("VR のメタデータを外す").into(),
            Note::VrLost => tr!("この形式には、VR のメタデータを付けられません (再生すると、平らな絵のままになります)").into(),
            Note::BandsLeft => tr!("映像はそのままなので、レターボックスは残ります").into(),
            Note::FromHdr => tr!("HDR を普通の明るさの色に直します").into(),
            Note::OneAudio(n) => tf!("音声 {n} 本のうち 1 本だけを入れます (下の一覧で変えられます)"),
            Note::NoSubtitles(n) => tf!("字幕 {n} 本は入れません (下の一覧で選ぶと入ります)"),
            Note::Rough => tr!("画質はかなり落ちます").into(),
            Note::SmallSource(w, h, i) => tf!("元が {} なので、大きさは変えません", footage_label(w, h, i)),
            Note::SlowSource(r) => tf!("元が {} fps なので、コマの数は変えません", fps_decimal(r)),
            Note::Instead(a, b) => tf!("{} に入れられない映像なので、{} にします", VIDEO_FORMATS[a].label, VIDEO_FORMATS[b].label),
            Note::SoundRate(f, k) => tf!("音声は、上限に収まるように {k}kbps の {f} にします"),
            Note::Heavy => tr!("8K の H.266 を作るには、空いているメモリが 14 GB ほど要ります").into(),
            Note::Rate(c, a, b) => tf!("{} では {} fps にできないので、{} fps にします", c.label(), fps_decimal(a), fps_decimal(b)),
            Note::Bars => tr!("縦横比が違うので、余った所は黒い帯になります").into(),
            Note::Most(c, most) => tf!("{} で作れるのは {} までです", c.label(), most),
            Note::Uneven(a, b) => tf!("{} fps は {} fps で割り切れないので、動きが少しかくつきます", fps_decimal(a), fps_decimal(b)),
        }
    }

    pub fn warns(self) -> bool {
        matches!(self, Note::StripesLeft | Note::Rough | Note::VrLost)
    }
}

/// ファイル 1 つですること
#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    /// 何もしなくてよい (その理由)
    Ready(String),
    /// 映像は作り直さない
    Copy,
    /// 映像を作り直す
    Make(Box<Make>),
    /// 選んだ ffmpeg のエンコーダーで、映像を作り直す (エンコーダーの名前と、できあがりの大きさ。引数は `FilePlan` のとおり)
    Raw(&'static str, (u32, u32)),
    /// できない (理由は `FilePlan::refused`)
    Refused,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Decision {
    pub kind: Kind,
    /// ストリームごとの扱いと、出力 (作り直すときの引数は、画面に出すための例。使うエンコーダーは実行のときに決める)
    pub plan: FilePlan,
    pub notes: Vec<Note>,
    /// できた動画に付ける、VR の動画のメタデータ (None なら、何もしない)
    pub vr: Option<Vr>,
}

/// 映像のエンコーダー (試す順)
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Encoder {
    Nvenc,
    Amf,
    Qsv,
    /// x264・x265・SVT-AV1・VVenC (H.266)・libvpx (VP9)・ffmpeg の H.261〜H.263・OS に入っている WMV 9 と VC-1
    Cpu,
    /// 同梱の ffmpeg にある、画質を固定できないもの (OpenH264・Kvazaar) と、WMV 8
    Spare,
}

impl Encoder {
    pub const ORDER: &[Encoder] = if edition::GPU { &[Encoder::Nvenc, Encoder::Amf, Encoder::Qsv, Encoder::Cpu, Encoder::Spare] } else { &[Encoder::Cpu, Encoder::Spare] };
}

/// 大きさの上限 (作ったものが超えたら、映像のビットレートを下げて作り直す)
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Cap {
    pub limit: u64,
    /// 映像の最大ビットレート (VBV) と、画質を固定できないエンコーダーで使う平均
    pub max_bps: u64,
    pub target_bps: u64,
}

/// 元の読み方 (速い順に試す)
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Decode {
    /// NVIDIA で読んで、縮小もエンコードも GPU の上で
    Cuda,
    /// GPU で読んで、CPU に取り出す (`-hwaccel` の名前)
    Gpu(&'static str),
    Cpu,
}

/// 映像の作り直し
#[derive(Clone, Debug, PartialEq)]
pub struct Make {
    pub codec: Codec,
    pub ext: &'static str,
    /// できあがりの大きさ・1 秒のコマの数・長さ
    pub size: (u32, u32),
    pub fps: f64,
    /// 1 秒のコマの数 (分数で)
    pub rate: Rational,
    pub seconds: f64,
    /// 10 ビットで書く
    pub deep: bool,
    /// 画質 (`Codec::quality`。H.264・H.265・AV1 は NVENC の -cq の値)
    pub cq: u32,
    /// 自分で書いた映像の引数 (`-c:v 名前` の後ろ)
    pub own: Option<&'static str>,
    /// 昔の DVD プレーヤーなどで再生できる範囲で作る (「どこでも再生」の AVI)
    pub player: bool,
    pub work: Work,
    pub cap: Option<Cap>,
    /// 動画サイト向けの設定 (形式・音声・ビットレートはこれから決める)
    pub site: Option<sites::Plan>,
    /// 写すストリーム (映像が先) と、映像の設定より前・後ろに置く、音声などの引数 (サイト向けでは空)
    maps: Vec<usize>,
    pre: Vec<String>,
    audio: Vec<String>,
    /// 字幕も入れる
    pub subtitles: bool,
    /// 入力の前に置く引数 (`Picture::input_args`)
    input: Vec<String>,
    /// 元の映像に、立体のメタデータがある
    pub stereo: bool,
    /// できたファイルのコンテナに、VR の種類を書く (`exec::finish_vr`)
    marks_vr: bool,
    /// 音声の大きさの見込み (1 秒あたりのバイト)
    pub audio_rate: f64,
    /// マルチパス (`Want::multipass`)
    pub multipass: bool,
    /// VP9 を、QSV でも作る (「小さくして保存」だけ。`Want::vp9_cpu`)
    pub qsv: bool,
}

impl Make {
    /// エンコーダー `e` で作るもの: Kvazaar は、幅と高さが 8 の倍数でないと開けないので、いちばん近い大きさに
    /// (動画サイト向けは、解像度の上限を超えないように小さいほうへ)
    pub fn for_encoder(&self, e: Encoder) -> Make {
        let mut m = self.clone();
        if e == Encoder::Spare && self.codec == Codec::Hevc {
            m.size = if self.site.is_some() { (self.size.0 / 8 * 8, self.size.1 / 8 * 8) } else { lemonteavideo_media::proxy::kvazaar_size(self.size) };
        }
        m
    }

    /// エンコーダー `e` の映像の引数 (`-c:v` から)。その形式にないエンコーダーなら None
    pub fn video_args(&self, e: Encoder) -> Option<Vec<String>> {
        let a = self.standard_args(e)?;
        Some(match self.own {
            Some(own) => a.into_iter().take(2).chain(presets::split_args(own)).collect(),
            None => a,
        })
    }

    /// `video_args` の、標準のもの
    pub fn standard_args(&self, e: Encoder) -> Option<Vec<String>> {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<String>>();
        if let Some(p) = &self.site {
            use sites::Encoder as E;
            let e = match e {
                Encoder::Nvenc => E::Nvenc,
                Encoder::Amf => E::Amf,
                Encoder::Qsv => E::Qsv,
                Encoder::Cpu => E::X265,
                Encoder::Spare if !edition::HEVC => E::OpenH264,
                Encoder::Spare => E::Kvazaar,
            };
            let mut a = sites::encoder_args(e, p, self.cq);
            presets::faster(&mut a);
            return Some(a);
        }
        let k = |bps: u64| format!("{}k", (bps / 1000).max(1));
        if self.codec.on_cpu() {
            return self.cpu_args(e);
        }
        let backend = match e {
            Encoder::Nvenc => Backend::Nvenc,
            Encoder::Amf => Backend::Amf,
            Encoder::Qsv => Backend::Qsv,
            Encoder::Cpu => Backend::Cpu,
            Encoder::Spare => {
                // 平均ビットレートだけで決めるもの (同梱の ffmpeg の H.264・H.265)。H.264 は 1 画素に 0.1 ビットを標準に
                let by = [1.7, 1.0, 0.55][(self.cq > 18) as usize + (self.cq > 23) as usize];
                let bps = (sites::enough_bps(self.size.0, self.size.1, self.fps) as f64 * by) as u64;
                let bps = self.cap.map_or(bps, |c| c.target_bps.min(bps));
                return match self.codec {
                    Codec::H264 => Some(s(&["-c:v", "libopenh264", "-profile:v", "high", "-b:v", &k(bps), "-maxrate", &k(self.cap.map_or(bps * 2, |c| c.max_bps))])),
                    // Kvazaar には頭打ちの設定がない (超えたら、下げて作り直す)
                    // Kvazaar は 8 ビットだけなので、HDR のままでは作らない (階調が足りず、段になる)
                    Codec::Hevc if self.deep && self.work.to.is_hdr() => None,
                    Codec::Hevc => Some(s(&["-c:v", "libkvazaar", "-b:v", &k(bps), "-tag:v", "hvc1"])),
                    _ => None,
                };
            }
        };
        let mut a = presets::video_args_for(self.codec.id(), self.cq, backend);
        if let Some(c) = self.cap {
            // 上限があるとき: 画質を固定できるものは頭打ちだけ、できないものは平均ビットレートで
            let enc = a[1].clone();
            // SVT-AV1 は 100 Mbps までしか受け取らない (短い動画に大きな上限を選んだとき)
            let most = if enc == "libsvtav1" { c.max_bps.min(100_000_000) } else { c.max_bps };
            let (max, buf, target) = (k(most), k(most * 2), k(c.target_bps));
            a = match e {
                Encoder::Qsv => s(&["-c:v", &enc, "-preset", "veryslow", "-b:v", &target]),
                Encoder::Amf => s(&["-c:v", &enc, "-quality", "high_quality", "-rc", "vbr_peak", "-b:v", &target]),
                _ => a,
            };
            // libaom は -maxrate では頭打ちにならない。-crf と一緒に書いた -b:v が上限になる
            if let Some(i) = a.iter().position(|x| x == "-b:v").filter(|_| enc == "libaom-av1") {
                a[i + 1].clone_from(&target);
            }
            // NVENC の H.265 は固定 QP (`presets`。書き出しの master) なので、頭打ちの効く VBR に
            if let Some(i) = a.iter().position(|x| x == "constqp") {
                a.splice(i..i + 3, ["vbr", "-cq", &self.cq.to_string(), "-b:v", "0"].map(String::from));
            }
            a.extend(s(&["-maxrate", &max, "-bufsize", &buf]));
        }
        if self.codec == Codec::H264 && e != Encoder::Qsv && !a.iter().any(|x| x == "-profile:v") {
            a.extend(s(&["-profile:v", "high"]));
        }
        // iPhone・Mac の標準の再生ソフトは、この印がないと開かない
        if self.codec == Codec::Hevc {
            a.extend(s(&["-tag:v", "hvc1"]));
        }
        presets::faster(&mut a);
        Some(a)
    }

    /// 書き出しの設定 (`presets`) にない形式の引数 (`codecs::CpuJob`)
    fn cpu_args(&self, e: Encoder) -> Option<Vec<String>> {
        let job = CpuJob { codec: self.codec, ext: self.ext, size: self.size, rate: self.rate, seconds: self.seconds, cq: self.cq, player: self.player, cap: self.cap.map(|c| (c.target_bps, c.max_bps)) };
        match (e, self.cap) {
            (Encoder::Cpu, _) => job.args(false),
            (Encoder::Spare, _) => job.args(true),
            (Encoder::Qsv, None) if self.qsv => Some(presets::video_args_for("vp9", self.cq, Backend::Qsv)),
            // 大きさを決めるとき: 平均ビットレートで
            (Encoder::Qsv, Some(c)) if self.qsv => {
                let k = |bps: u64| format!("{}k", (bps / 1000).max(1));
                Some(["-c:v", "vp9_qsv", "-preset", "veryslow", "-b:v", &k(c.target_bps), "-maxrate", &k(c.max_bps), "-bufsize", &k(c.max_bps * 2), "-g", "250"].map(String::from).to_vec())
            }
            _ => None,
        }
    }

    /// 途中のファイル (映像と PCM の音声) の拡張子。MOV なら、コマの時刻が丸められない。MOV に入れられない映像・字幕があるときは、ほかのもの
    pub fn mid_ext(&self) -> &'static str {
        // MP4・MOV の字幕 (mov_text) は MKV にそのままでは入らず、MKV などの字幕は MOV に入らない
        match self.codec {
            _ if self.subtitles && !matches!(self.ext, "mp4" | "mov") => "mkv",
            // MOV には入れられない
            Codec::Vp9 | Codec::Av1 => "mp4",
            Codec::Vp8 | Codec::Wmv | Codec::Vc1 => "mkv",
            _ => "mov",
        }
    }

    /// 使えるか分かる前に、画面に出すエンコーダー
    pub fn likely_encoder(&self) -> Encoder {
        Encoder::ORDER.iter().copied().find(|e| self.video_args(*e).is_some()).unwrap_or(Encoder::Cpu)
    }

    /// 映像のコマの形式
    pub fn pix_fmt(&self) -> &'static str {
        if self.deep { "yuv420p10le" } else { "yuv420p" }
    }

    /// 元の読み方を、試す順に
    pub fn decodes(&self, e: Encoder) -> Vec<Decode> {
        // 幅か高さが奇数のもの (画面の録画など) は、GPU が偶数に切り上げて渡し、右と下の端に黒い線が 1 本足されるので、CPU で読む
        if !edition::GPU || self.work.source.0 % 2 != 0 || self.work.source.1 % 2 != 0 {
            return vec![Decode::Cpu];
        }
        match e {
            Encoder::Nvenc if self.work.on_gpu() => vec![Decode::Cuda, Decode::Gpu("cuda"), Decode::Cpu],
            Encoder::Nvenc | Encoder::Cpu | Encoder::Spare => vec![Decode::Gpu("cuda"), Decode::Cpu],
            Encoder::Amf => vec![Decode::Gpu("d3d11va"), Decode::Cpu],
            // 内蔵 GPU で大きな映像を読むのは不安定なので、CPU で読む
            Encoder::Qsv => vec![Decode::Cpu],
        }
    }

    /// ffmpeg の引数の全部 (入力・出力は `{入力}`・`{出力}`)。`video` は `video_args` のもの
    pub fn args(&self, video: &[String], decode: Decode, lut: Option<&Path>) -> Vec<String> {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<String>>();
        let mut a = s(&["-hide_banner", "-y"]);
        match decode {
            Decode::Cuda => a.extend(s(&["-hwaccel", "cuda", "-hwaccel_output_format", "cuda"])),
            Decode::Gpu(k) => a.extend(s(&["-hwaccel", k])),
            Decode::Cpu => {}
        }
        a.extend(self.input.iter().cloned());
        a.extend(s(&["-i", IN]));
        for m in &self.maps {
            a.extend(["-map".to_string(), format!("0:{m}")]);
        }
        a.extend(self.pre.iter().cloned());
        a.push("-vf".into());
        a.push(if decode == Decode::Cuda { self.work.cuda(self.size, self.deep) } else { self.work.cpu(self.size, if self.deep { "yuv420p10le" } else { "yuv420p" }, lut) });
        a.extend(video.iter().cloned());
        // MKV にするときも、途中の MOV を通ると (`exec::split_coreaudio`)、コンテナには残らない
        let mid_mov = self.mid_ext() == "mov" && self.pre.iter().chain(&self.audio).any(|x| x == "aac_at");
        if self.stereo && (self.marks_vr || self.ext == "mov" || matches!(self.ext, "mkv" | "webm") && !mid_mov) {
            a.extend(one_stereo(video));
        }
        if self.site.is_none() {
            let (p, t, m) = self.work.tags();
            a.extend(s(&["-color_primaries", p, "-color_trc", t, "-colorspace", m, "-color_range", "tv"]));
        }
        a.extend(self.audio.iter().cloned());
        a.extend(plan::muxer_args(self.ext, self.codec.id()).iter().map(|x| x.to_string()));
        presets::tag_vp9(&mut a);
        a.push(OUT.into());
        a
    }

    /// 見込みを測る引数: `at` 秒から `len` 秒の、映像だけを作る
    pub fn sample_args(&self, video: &[String], decode: Decode, lut: Option<&Path>, at: f64, len: f64) -> Vec<String> {
        let mut m = self.clone();
        m.maps.truncate(1);
        (m.pre, m.audio) = (vec![], vec![]);
        let mut a = m.args(video, decode, lut);
        let i = a.iter().position(|x| x == "-i").unwrap_or(0);
        a.splice(i..i, ["-ss", &format!("{at:.3}"), "-t", &format!("{len:.3}")].map(String::from));
        a
    }

    /// 作ったものが上限を超えたので、映像のビットレートを下げる。大きく超えていたら (砂嵐のように細かく、これ以上粗くできない絵では、
    /// ビットレートの上限が効かない)、解像度も下げる
    pub fn shrink(&mut self, bytes: u64) {
        if let Some(p) = &mut self.site {
            return sites::shrink(p, bytes);
        }
        if let Some(c) = &mut self.cap {
            let over = bytes as f64 / c.limit as f64;
            if over > 1.3 {
                let s = (0.85 / over).sqrt();
                let g = if self.player { 16 } else { self.codec.grid() };
                let near = |v: u32, least: u32| ((v as f64 * s / g as f64).round() as u32 * g).max(least.min(v));
                self.size = if self.codec == Codec::H261 { (176, 144) } else { (near(self.size.0, 192), near(self.size.1, 128)) };
                // 色の行列は、できあがりの大きさで決まる形式がある (小さければ BT.601)
                let to = self.codec.color(self.work.from, self.size);
                if to != self.work.to {
                    (self.work.to, self.work.tag) = (to, true);
                }
            }
            let k = (0.95 / over).min(0.9);
            c.max_bps = ((c.max_bps as f64 * k) as u64).max(1000);
            c.target_bps = ((c.target_bps as f64 * k) as u64).clamp(1000, c.max_bps);
        }
    }

    /// 大きさの上限 (バイト)
    pub fn limit(&self) -> Option<u64> {
        self.site.as_ref().map(|p| p.limit_bytes).or(self.cap.map(|c| c.limit))
    }
}

/// 直したあとの、見せる形
fn shape(v: &Picture, fx: &SourceFx) -> (u32, u32, Rational) {
    let o = fx.output(StreamShape { width: v.width, height: v.height, frame_rate: v.fps });
    if v.turn % 180 != 0 { (o.height, o.width, o.frame_rate) } else { (o.width, o.height, o.frame_rate) }
}

/// 1035i (アナログハイビジョンの世代) に黒い帯を付けて、1080i に入れた映像か。そうなら、帯を削る範囲。
/// 残る 1035 本は 1.855:1 の絵ではなく、16:9 の絵を画素の形を変えて入れたもの (`source::hivision_aspect`)。1.85:1 の映画 (1038 本) とは線の数で見分ける
fn boxed_hivision(v: &Picture, fix: Fix) -> Option<Crop> {
    let b = v.letterbox.as_ref().filter(|_| fix.letterbox && fix.aspect && v.interlaced() && v.height == 1080)?.bars;
    let wide = v.width as f64 * v.scan.sample_aspect.map_or(1.0, |a| a.as_f64()) / 1080.0;
    let lines = 1080u32.saturating_sub(b.top + b.bottom);
    if (wide - 16.0 / 9.0).abs() > 0.01 || b.left + b.right > 0 || !(1033..=1036).contains(&lines) {
        return None;
    }
    // 帯が残らないように、内側へそろえる (インターレースのまま残すなら 4 の倍数)
    let step = if fix.deinterlace { 2 } else { 4 };
    let (y, end) = (b.top.div_ceil(step) * step, (1080 - b.bottom) / step * step);
    Some(Crop { x: 0, y, width: v.width / 2 * 2, height: end - y })
}

/// 出すときに反映する画素の縦横比
fn pixel_aspect(v: &Picture, fix: Fix) -> Option<Rational> {
    match boxed_hivision(v, fix) {
        Some(c) => Some(SourceFx::pixel_aspect_for(c.width, c.height, Rational::new(16, 9))),
        None => v.scan.sample_aspect.filter(|_| v.stretched() && fix.aspect),
    }
}

/// レターボックスを削るときの、切り抜く範囲 (回す前の向き)
pub fn trimmed(v: &Picture, fix: Fix) -> Option<Trim> {
    if let Some(crop) = boxed_hivision(v, fix) {
        return Some(Trim { crop, ratio: 16.0 / 9.0 });
    }
    let l = v.letterbox.as_ref().filter(|_| fix.letterbox)?;
    // インターレースのまま残すなら、上下の位置を 4 の倍数に (色の並びがずれない)
    let step = if v.interlaced() && !fix.deinterlace { 4 } else { 2 };
    letterbox::trim(l.bars, (v.width, v.height), v.scan.sample_aspect.map_or(1.0, |a| a.as_f64()), step)
}

/// 切り抜く範囲を、時計回りに `turn` 度回して、`mirror` なら左右を反転した向きに (ffmpeg は、回してからフィルターを掛ける)
fn turned(c: Crop, (w, h): (u32, u32), turn: i32, mirror: bool) -> Crop {
    let (c, w) = match turn.rem_euclid(360) {
        90 => (Crop { x: h - c.y - c.height, y: c.x, width: c.height, height: c.width }, h),
        180 => (Crop { x: w - c.x - c.width, y: h - c.y - c.height, ..c }, w),
        270 => (Crop { x: c.y, y: w - c.x - c.width, width: c.height, height: c.width }, h),
        _ => (c, w),
    };
    if mirror { Crop { x: w - c.x - c.width, ..c } } else { c }
}

/// 直したあとの、元の映像の大きさ
pub fn source_size(v: &Picture, fix: Fix) -> (u32, u32) {
    let fx = SourceFx { pixel_aspect: pixel_aspect(v, fix), crop: trimmed(v, fix).map(|t| t.crop), ..Default::default() };
    let (w, h, _) = shape(v, &fx);
    (w, h)
}

/// サイトの上限に合わせられない理由の、ファイルを変換するときの文
fn refusal_text(r: &Refusal) -> String {
    match r {
        Refusal::TooLong { max, seconds, .. } => {
            let now = Refusal::now(*max, *seconds);
            tf!("長さの上限 ({}) を超えています (この動画は {now})。高速編集で短くしてください", sites::duration_label(*max))
        }
        Refusal::TooBig { limit, .. } => tf!("{} に収めるには長すぎます。高速編集で短くしてください", sites::bytes_label(*limit)),
        Refusal::Empty => tr!("長さが分かりません").into(),
        r => r.timeline_text(),
    }
}

/// 「大きさを決める」の、(解像度の枠, その大きさにしてよい映像のビットレート (bps))。大きい順に見て、足りるものを選ぶ。
/// 1 秒 60 コマのものと、それでは足りないときの 30 コマのもの。8K のライブの録画 4 本を、大きさ・コマの数・ビットレートを変えて H.265 で作り、
/// 2K 60 fps の画面で見たときの VMAF で比べた: 2K 60 fps は 1〜1.8 Mbps から 720 60 fps よりよく、720 60 fps は 0.45 Mbps までは
/// コマを減らしたもの・小さいものよりよい。2K より上は、画素の数に合わせて増やした
const LADDER_60: [((u32, u32), f64); 5] = [((7680, 4320), 28.8e6), ((3840, 2160), 7.2e6), ((2560, 1440), 3.2e6), ((1920, 1080), 1.8e6), ((1280, 720), 0.45e6)];
const LADDER_30: [((u32, u32), f64); 5] = [((1280, 720), 0.35e6), ((960, 540), 0.25e6), ((854, 480), 0.2e6), ((640, 360), 0.1e6), ((426, 240), 0.0)];

/// ステレオの音声の、いちばん低いビットレート (kbps。CoreAudio AAC はこれより下げられない)
const LEAST_SOUND: u32 = 64;

/// 圧縮しない・可逆の音声か
fn lossless(codec: &str) -> bool {
    codec.starts_with("pcm_") || matches!(codec, "flac" | "alac" | "wavpack" | "truehd")
}

/// 圧縮した音声をそのまま入れたときのビットレート (kbps。書かれていなければ、その形式でよくあるいちばん高いもの)
fn kept_kbps(s: &StreamInfo) -> f64 {
    match s.codec.as_str() {
        c if lossless(c) => whole_kbps(s, false),
        _ if s.kbps > 0.0 => s.kbps,
        "aac" | "mp3" => 320.0,
        "mp2" => 384.0,
        "opus" | "vorbis" => 500.0,
        "dts" | "eac3" => 1536.0,
        _ => 640.0,
    }
}

/// 音声 `s` を形式 `f` に変換したときのビットレート (kbps)
fn made_kbps(f: AudioFormat, s: &StreamInfo) -> f64 {
    match f {
        AudioFormat::Wav | AudioFormat::Flac => whole_kbps(s, f == AudioFormat::Flac),
        f => plan::usual_kbps(f, s.channels),
    }
}

/// 圧縮しない・可逆のまま入れたときの、だいたいのビットレート (kbps。24 ビットとみなす)
fn whole_kbps(s: &StreamInfo, flac: bool) -> f64 {
    s.sample_rate as f64 * s.channels.max(1) as f64 * 24.0 / 1000.0 * if flac { 0.7 } else { 1.0 }
}

/// 音声だけのファイルを、`limit` バイトに収める。`p` は今の設定 (`to` は変換先の形式) での計画で、そのまま収まるならそれを、収まらないなら
/// ビットレートを下げる (圧縮しない・可逆のものは、`lossy` (AAC か Opus。計画は `again`) にする)
fn sound_within(look: &Look, limit: u64, p: FilePlan, to: Option<AudioFormat>, lossy: AudioFormat, again: impl Fn() -> FilePlan) -> Decision {
    let has = |p: &FilePlan, f: fn(&str) -> bool| p.outputs.iter().any(|o| o.args.windows(2).any(|w| w[0].starts_with("-c:a") && f(&w[1])));
    let most = (limit as f64 * 0.97 - 20_000.0) * 8.0 / look.seconds.max(0.1) / 1000.0;
    let copies = has(&p, |c| c == "copy");
    let whole = has(&p, lossless) && look.audio().all(|(_, s)| whole_kbps(s, has(&p, |c| c == "flac")) <= most);
    if p.refused.is_some() || copies && look.bytes <= limit || whole {
        return Decision::copied(p, vec![]);
    }
    let Some(k) = [320, 256, 192, 160, 128, 96, LEAST_SOUND].into_iter().find(|k| *k as f64 <= most) else {
        return Decision::refused(look, refusal_text(&Refusal::TooBig { limit, hint: "" }));
    };
    let changed = copies || has(&p, lossless);
    let mut p = if changed { again() } else { p };
    let tracks: Vec<StreamInfo> = p.streams.iter().filter(|(s, a)| s.kind == StreamKind::Audio && !matches!(a, Action::Drop(_))).map(|(s, _)| s.clone()).collect();
    let lowered = p.outputs.iter_mut().zip(&tracks).fold(false, |low, (o, s)| lower_sound(&mut o.args, k, &[s]) || low);
    // 下げたときと、形式を変えたときだけ知らせる
    let name = to.filter(|_| !changed).unwrap_or(lossy).name();
    let notes = if lowered || changed { vec![Note::SoundRate(name, k)] } else { vec![] };
    Decision::copied(p, notes)
}

/// 音声のビットレートを `k` kbps までに下げる (標準より下げたら true)。`tracks` は、作る順の元の音声
fn lower_sound(args: &mut Vec<String>, k: u32, tracks: &[&StreamInfo]) -> bool {
    let mut lowered = false;
    for (n, s) in tracks.iter().enumerate() {
        // Vorbis は品質で作るので、ビットレートの上限を決めた形に、まるごと替える
        let usual = plan::audio_args(AudioFormat::Vorbis, AacEncoder::Ffmpeg, n, s);
        if let Some(i) = args.windows(usual.len()).position(|w| w == usual) {
            args.splice(i..i + usual.len(), plan::vorbis_within(n, s, k));
            lowered |= k < 320;
        }
    }
    for i in 1..args.len() {
        let now = args[i].strip_suffix('k').and_then(|n| n.parse::<u32>().ok());
        if args[i - 1].starts_with("-b:a") && now.is_some_and(|n| n > k) {
            args[i] = format!("{k}k");
            lowered = true;
        }
    }
    lowered
}

/// 上限に収めるときの、大きさ・コマの数と、映像の上限
struct Within {
    size: (u32, u32),
    rate: Rational,
    cap: Cap,
    rough: bool,
}

/// 選んだ大きさ `size`・コマの数 `rate` から始めて、`limit` バイトに収まるところまで下げる。`sound` は音声の合計 (bps)、`tracks` は音声の数
fn within(limit: u64, secs: f64, codec: Codec, size: (u32, u32), rate: Rational, sound: u64, tracks: usize) -> Result<Within, Refusal> {
    if secs <= 0.0 {
        return Err(Refusal::Empty);
    }
    // 入れ物の分: 1 コマ・1 パケットごとの目次
    let over = 60_000 + (secs * (rate.as_f64() * 24.0 + 47.0 * 12.0 * tracks as f64)) as u64;
    let max = sites::video_max(limit, secs, over, sound * 105 / 100);
    if max < 40_000 {
        return Err(Refusal::TooBig { limit, hint: "" });
    }
    // 目安は枠いっぱいの大きさのものなので、画素の数とコマの数・形式に合わせる
    let pick = |ladder: &[((u32, u32), f64)], rate: Rational, base: f64, margin: f64| {
        let k = (rate.as_f64().max(1.0) / base).sqrt() * codec.weight() * margin;
        ladder.iter().map(|(c, bps)| (codec.fit(*c, size), *c, *bps)).find(|(s, c, bps)| max as f64 >= bps * k * (s.0 as f64 * s.1 as f64) / (c.0 as f64 * c.1 as f64)).map(|x| (x.0, rate))
    };
    // 枠より大きいもの (VR の 8192x4096 など) は、まずその大きさのまま入るかを見る。画素あたりのビットレートは、いちばん大きい枠と同じ
    let area = |s: (u32, u32)| s.0 as f64 * s.1 as f64;
    let ladder = |l: &[((u32, u32), f64)]| -> Vec<((u32, u32), f64)> {
        let whole = (size.0 > l[0].0.0 || size.1 > l[0].0.1).then(|| (size, l[0].1 * area(size) / area(l[0].0)));
        whole.into_iter().chain(l.iter().copied()).collect()
    };
    let (many, few) = (ladder(&LADDER_60), ladder(&LADDER_30));
    let halve = |over: f64| std::iter::successors(Some(rate), |r| Some(*r * Rational::new(1, 2))).find(|r| r.as_f64() <= over).unwrap_or(rate);
    // 60 コマより多いものは、余裕があるときだけそのまま。720 より小さくする前に 30 コマまで減らす
    let full = pick(&many[..1], rate, 60.0, 2.0).filter(|_| rate.as_f64() > 60.5);
    let (size, rate) = full.or_else(|| pick(&many, halve(60.5), 60.0, 1.0)).or_else(|| pick(&few, halve(40.0), 30.0, 1.0)).unwrap_or((codec.fit((426, 240), size), halve(40.0)));
    let fps = rate.as_f64().max(1.0);
    let enough = 0.9e6 * codec.weight() * (size.0 as f64 * size.1 as f64) / (1280.0 * 720.0) * (fps / 60.0).sqrt();
    let target = max.min((sites::enough_bps(size.0, size.1, fps) as f64 * 0.8 * codec.weight()) as u64);
    Ok(Within { size, rate, cap: Cap { limit, max_bps: max, target_bps: target }, rough: size.0.min(size.1) <= 720 && (max as f64) < enough })
}

fn format_of(ext: &str) -> usize {
    VIDEO_FORMATS.iter().position(|f| f.ext == ext).unwrap_or(0)
}

impl Decision {
    fn refused(look: &Look, why: String) -> Decision {
        let streams = look.streams.iter().map(|s| (s.clone(), Action::Drop(tr!("入れない").into()))).collect();
        Decision { kind: Kind::Refused, plan: FilePlan { streams, outputs: vec![], refused: Some(why) }, notes: vec![], vr: None }
    }

    fn copied(plan: FilePlan, notes: Vec<Note>) -> Decision {
        Decision { kind: if plan.refused.is_some() { Kind::Refused } else { Kind::Copy }, plan, notes, vr: None }
    }

    fn ready(look: &Look, why: String) -> Decision {
        let streams = look.streams.iter().map(|s| (s.clone(), Action::Copy)).collect();
        Decision { kind: Kind::Ready(why), plan: FilePlan { streams, outputs: vec![], refused: None }, notes: vec![], vr: None }
    }
}

/// 映像を写して AVI にするとき、1 秒のコマの数を明示する。書かないと ffmpeg は時刻の単位から決め、MKV の映像なら 1000、MOV なら 600 と書く
/// (コマの間に空のコマが入り、古いソフトではなめらかに再生できない)
fn avi_rate(mut p: FilePlan, v: Option<&Picture>) -> FilePlan {
    let Some(v) = v.filter(|v| !v.uneven && v.fps.as_f64() >= 1.0) else { return p };
    if p.streams.iter().any(|(s, a)| s.kind == StreamKind::Video && *a == Action::Copy) {
        for o in p.outputs.iter_mut().filter(|o| o.ext == "avi") {
            let at = o.args.len() - 1;
            o.args.splice(at..at, ["-r".to_string(), format!("{}/{}", v.fps.num(), v.fps.den())]);
        }
    }
    p
}

impl Decision {
    /// カスタムで選んだエンコーダーの引数 (`-c:v` から、自分で書いたものまで) と、頼む大きさ
    pub fn chosen(&self) -> Option<(Vec<String>, (u32, u32))> {
        let Kind::Raw(enc, size) = self.kind else { return None };
        let a = &self.plan.outputs.first()?.args;
        let from = a.windows(2).position(|x| x[0] == "-c:v" && x[1] == enc)?;
        let to = a[from..].iter().position(|x| x == "-strict").map_or(a.len(), |n| from + n);
        Some((a[from..to].to_vec(), size))
    }
}

/// カスタムの映像の、エンコーダーの名前と標準の引数。`look` は例にするファイル (なければ 2K の 60 fps)、`first` は使えるエンコーダーを選ぶもの
pub fn standard_video(look: Option<&Look>, w: &Want, first: impl Fn(&Make) -> Encoder) -> Option<(String, String)> {
    let video = Picture { mates: vec![], codec: "none".into(), width: 1920, height: 1080, fps: Rational::integer(60), pix_fmt: "yuv420p".into(), color: Some(ColorSpace::Bt709), bands_known: true, ..Default::default() };
    let stream = StreamInfo { kind: StreamKind::Video, codec: "none".into(), ..Default::default() };
    let example = Look { streams: vec![stream], seconds: 60.0, bytes: 100_000_000, ext: "mov".into(), video: Some(video) };
    let l = look.unwrap_or(&example);
    let w = Want { purpose: Purpose::Custom, keep: false, custom: Custom { video_args: None, audio: AudioMode::Keep, ..w.custom }, ..*w };
    match decide(l, &l.first_choice(), Fix::AUTO, &w, AacEncoder::Ffmpeg).kind {
        Kind::Make(m) => m.standard_args(first(&m)).filter(|a| a.len() >= 2).map(|a| (a[1].clone(), presets::join_args(&a[2..]))),
        Kind::Raw(e, size) => Some((e.into(), encoders::video_args_for(e, VIDEO_FORMATS[w.custom.container].ext, size, l.video.as_ref().map_or(Rational::integer(60), |v| v.fps)))),
        _ => None,
    }
}

/// `v` を `ext` のファイルに変換したあとで、VR の種類をコンテナに書くか (平らにするときに、消すのも)
fn marks_vr(w: &Want, v: &Picture, ext: &str) -> bool {
    let vr = w.vr_of(v);
    (vr.is_vr() || vr != v.vr) && lemonteavideo_media::vr::can_hold(ext)
}

/// 立体のメタデータをコンテナに書く動画で、映像の中からは外す引数 (`video` は、エンコーダーとその引数)。2 か所にあると、できた動画を ffmpeg で
/// 読めない (`PictureFlags::stereo_twice`)。x264 のオープン GOP とイントラリフレッシュは、途中から再生するときの目印も同じ所にあるので、外さない
fn one_stereo(video: &[String]) -> Vec<String> {
    let has = |k: &str| video.iter().any(|a| a.contains(k));
    let filter = video.windows(2).find(|w| w[0] == "-c:v").and_then(|w| stereo_filter(&w[1]));
    filter.filter(|_| !["-bsf", "open", "refresh"].into_iter().any(has)).map_or(vec![], |f| vec!["-bsf:v".into(), f.into()])
}

/// ファイル 1 つですることを決める。`keep` は、残すストリーム (`Look::streams` の並び)
pub fn decide(look: &Look, keep: &[bool], fix: Fix, w: &Want, aac: AacEncoder) -> Decision {
    let w = &Want { custom: w.custom.with_sound(aac), ..*w };
    let Some(v) = look.video.as_ref().filter(|_| w.purpose != Purpose::Audio) else { return decide_flat(look, keep, fix, w, aac, false) };
    let vr = w.vr_of(v);
    // VR の動画では、画面いっぱいが決まった範囲の全部。絵のない所を削ったり、画素の縦横比を直したりしない
    let fix = if vr.is_vr() { Fix { letterbox: false, aspect: false, ..fix } } else { fix };
    let mut d = decide_flat(look, keep, fix, w, aac, vr != v.vr);
    let shows = d.plan.streams.iter().any(|(s, a)| s.index == v.stream && matches!(a, Action::Copy | Action::Convert(_)));
    if (vr.is_vr() || vr != v.vr) && shows && matches!(d.kind, Kind::Copy | Kind::Make(_) | Kind::Raw(..)) {
        if d.plan.outputs.iter().all(|o| marks_vr(w, v, &o.ext)) {
            d.vr = Some(vr);
            d.notes.extend((vr != v.vr).then_some(Note::VrMark(vr)));
        } else if vr.is_vr() {
            d.notes.push(Note::VrLost);
        }
    }
    d
}

/// `decide` の、VR のメタデータのほか。`retag` なら、メタデータを付け替えるので、そのままでよいファイルも写す
fn decide_flat(look: &Look, keep: &[bool], fix: Fix, w: &Want, aac: AacEncoder, retag: bool) -> Decision {
    let copy = |t: Target, keep: &[bool]| avi_rate(plan::plan(&look.streams, keep, t, aac), look.video.as_ref());
    let sound = |f: Option<AudioFormat>| f.map_or(Target::AudioCopy, Target::Audio);
    let Some(v) = look.video.as_ref().filter(|_| w.purpose != Purpose::Audio) else {
        // 音声のファイル・音声だけ: 用途に合う形式の、音声だけのファイルに
        let of = |a: AudioMode| match a {
            AudioMode::Keep => Target::AudioCopy,
            AudioMode::Convert(f) => Target::Audio(f),
            AudioMode::Remove => Target::Nothing,
            AudioMode::Raw(r) => Target::AudioRaw(r),
        };
        let t = match w.purpose {
            Purpose::Audio => sound(w.sound),
            Purpose::Remux => of(w.audio),
            Purpose::Custom => of(w.custom.audio),
            Purpose::Site => return Decision::refused(look, tr!("映像がないので、動画サイトには投稿できません").into()),
            Purpose::Any | Purpose::Web => {
                let (f, ok) = w.preset().unwrap_or(Preset::Mp4).sound();
                if w.keep && look.audio().all(|(_, s)| ok.contains(&s.codec.as_str())) { Target::AudioCopy } else { Target::Audio(f) }
            }
        };
        let p = copy(t, keep);
        return match w.limit() {
            Some(l) => {
                let f = match w.preset() {
                    Some(p) => p.sound().0,
                    None if VIDEO_FORMATS[w.custom.container].ext == "webm" => AudioFormat::Opus,
                    None => AudioFormat::Aac,
                };
                sound_within(look, l, p, if let Target::Audio(to) = t { Some(to) } else { None }, f, || copy(Target::Audio(f), keep))
            }
            None => Decision::copied(p, vec![]),
        };
    };
    // 映像を作り直さない: 入れ物だけを変える
    let mux = |container: usize, video: bool, audio: AudioMode| {
        let mut notes = if v.interlaced() && video { vec![Note::StripesLeft] } else { vec![] };
        notes.extend((video && fix.letterbox && v.letterbox.is_some()).then_some(Note::BandsLeft));
        let into = |format: usize| copy(Target::Video { format, video, audio }, keep);
        let mut p = into(container);
        // 選んだコンテナに入れられない映像だけ、入れられるもの (まず、ほぼ何でも入る MKV) にする
        if p.refused.is_some() && w.adjust {
            if let Some(f) = ["mkv", "mp4", "mov"].map(format_of).into_iter().find(|f| into(*f).refused.is_none()) {
                notes.push(Note::Instead(container, f));
                p = into(f);
            }
        }
        Decision::copied(p, notes)
    };
    match (w.purpose, w.custom.fitting()) {
        (Purpose::Remux, _) => return mux(w.container, true, w.audio),
        (Purpose::Custom, VideoMode::Keep) => return mux(w.custom.container, true, w.custom.audio),
        (Purpose::Custom, VideoMode::Remove) => return mux(w.custom.container, false, w.custom.audio),
        _ => {}
    }
    if v.big {
        return Decision::refused(look, tr!("大きすぎて、映像を作り直せません (「形式だけ変える」は使えます)").into());
    }
    // --- 直し方と、直したあとの形
    let mut fx = SourceFx::default();
    let mut notes = Vec::new();
    if v.interlaced() {
        if fix.deinterlace {
            fx.deinterlace = Deinterlace::Quality;
            fx.field_order = if v.scan.known_order().is_none() { v.scan.guessed_order() } else { None };
            notes.push(Note::Deinterlaced);
        } else {
            notes.push(Note::StripesLeft);
        }
    }
    fx.pixel_aspect = pixel_aspect(v, fix);
    let trim = trimmed(v, fix);
    fx.crop = trim.map(|t| t.crop);
    let changed = fx.changes_picture();
    let (sw, sh, rate) = shape(v, &fx);
    if fx.pixel_aspect.is_some() {
        notes.push(Note::Aspect(sw, sh));
    }
    if let Some(t) = trim {
        notes.push(Note::Trimmed(if v.turn % 180 != 0 { 1.0 / t.ratio } else { t.ratio }));
    }
    // ffmpeg に渡すフィルターは、回したあとの向きで
    let filter = {
        let s = StreamShape { width: v.width, height: v.height, frame_rate: v.fps };
        let shown = if v.turn % 180 != 0 { StreamShape { width: v.height, height: v.width, ..s } } else { s };
        let fx = SourceFx { crop: fx.crop.map(|c| turned(c, (v.width, v.height), v.turn, v.mirror)), ..fx.clone() };
        source_fx::lavfi_chain(&fx, shown, v.scan.tag)
    };
    if w.adjust {
        // 選んだ値より元が小さい・少ないので、変えなかったこと
        let small = if v.interlaced() { Note::SmallSource(v.width, v.height, true) } else { Note::SmallSource(sw, sh, false) };
        notes.extend(w.size().larger_than((sw, sh)).then_some(small));
        notes.extend(w.rate().filter(|r| *r * Rational::new(1000, 1001) > rate).map(|_| Note::SlowSource(rate)));
    }
    // 選んだ数まで減らす
    let thin = lower(rate, w.rate());
    let rate = thin.unwrap_or(rate);
    let fps = rate.as_f64().max(1.0);
    if let Some(t) = thin {
        let full = shape(v, &fx).2;
        if (full / t).den() != 1 {
            notes.push(Note::Uneven(full, t));
        }
    }
    let no_audio = if w.purpose == Purpose::Custom { w.custom.audio == AudioMode::Remove } else { w.no_audio };
    let audio: Vec<&StreamInfo> = if no_audio { vec![] } else { look.audio().filter(|(i, s)| keep.get(*i).copied().unwrap_or(true) && !s.unreadable).map(|a| a.1).collect() };
    let tracks = look.audio().count();
    if audio.len() == 1 && tracks > 1 {
        notes.push(Note::OneAudio(tracks));
    }
    let left = look.streams.iter().enumerate().filter(|(i, s)| s.kind == StreamKind::Subtitle && !keep.get(*i).copied().unwrap_or(true)).count();
    if left > 0 && w.makes() {
        notes.push(Note::NoSubtitles(left));
    }
    // 元のファイルのままで、選んだとおりの音声が鳴るか (何本もあるときは、1 本目が鳴る)
    let heard = audio.first().map(|a| a.index) == look.audio().next().map(|a| a.1.index);
    // 写すだけのときに残すストリーム (映像が何本もあれば、いちばん良いものだけ。カスタムでは、選んだ字幕も)
    let kept: Vec<bool> = look.streams.iter().enumerate().map(|(i, s)| s.index == v.stream || audio.iter().any(|a| a.index == s.index) || w.purpose == Purpose::Custom && s.kind == StreamKind::Subtitle && keep.get(i).copied().unwrap_or(false)).collect();
    let color = v.color_space();
    let work = |to: ColorSpace, thin: Option<Rational>| Work {
        fx: filter.clone(),
        square: fx.pixel_aspect.is_some() || !v.stretched(),
        turned: v.turn != 0 || v.mirror,
        deep: v.deep(),
        tone: (color.is_hdr() && !to.is_hdr()).then_some(if color == ColorSpace::Bt2020Hlg { Trc::Hlg } else { Trc::Pq }),
        from: color,
        to,
        full_range: v.full_range,
        rgb: v.rgb(),
        tag: v.color.is_none() || v.full_range || color != to,
        // 間隔が不ぞろいな映像は、いつも決めた数にそろえる (ffmpeg に任せると、平均の数や時刻の目盛りで作る)
        thin: thin.or(v.uneven.then_some(rate)),
        source: (v.width, v.height),
        frame: None,
    };
    let sound = |ext: &str, f: AudioFormat, ok: &[&str]| -> (Vec<String>, Vec<(usize, Action)>) {
        let (mut args, mut acts) = (Vec::new(), Vec::new());
        for (k, s) in audio.iter().enumerate() {
            if ok.contains(&s.codec.as_str()) && s.channels <= 2 {
                args.extend([format!("-c:a:{k}"), "copy".into()]);
                acts.push((s.index, Action::Copy));
                continue;
            }
            args.extend(plan::audio_args_in(ext, f, aac, k, s));
            if s.channels > 2 && f != AudioFormat::Opus {
                // どこでも再生できるのはステレオまで
                args.extend([format!("-ac:a:{k}"), "2".into()]);
            }
            acts.push((s.index, Action::Convert(if f == AudioFormat::Aac { aac.label_for(s) } else { f.name().into() })));
        }
        (args, acts)
    };
    let done = |m: Make, acts: Vec<(usize, Action)>, suffix: String, notes: Vec<Note>| {
        let streams = look
            .streams
            .iter()
            .map(|s| {
                let act = if s.index == v.stream { Action::Convert(format!("{} {}x{}", m.codec.label(), m.size.0, m.size.1)) } else { acts.iter().find(|a| a.0 == s.index).map_or_else(|| Action::Drop(tr!("入れない").into()), |a| a.1.clone()) };
                (s.clone(), act)
            })
            .collect();
        let args = m.args(&m.video_args(m.likely_encoder()).unwrap_or_default(), Decode::Cpu, m.work.tone.map(|_| Path::new("hdr.cube")));
        Decision { plan: FilePlan { streams, outputs: vec![Output { ext: m.ext.into(), suffix, args }], refused: None }, kind: Kind::Make(Box::new(m)), notes, vr: None }
    };
    let mut notes = notes;
    // カスタムで、ffmpeg のエンコーダーを選んだとき: 直しと大きさだけをこちらで決めて、あとは引数のとおりに
    if let (Purpose::Custom, VideoMode::Raw(enc)) = (w.purpose, w.custom.fitting()) {
        let f = &VIDEO_FORMATS[w.custom.container];
        let size = w.custom.size.class().map_or(even((sw, sh)), |c| lemonteavideo_media::codecs::fit(c, (sw, sh), 2));
        // Kvazaar は、幅と高さが 8 の倍数でないと開けないので、いちばん近い大きさに (下の、ほかの直しと同じ 1 つの -vf で合わせる)
        let size = if enc == "libkvazaar" { lemonteavideo_media::proxy::kvazaar_size(size) } else { size };
        // コンテナに入れられるかは、ffmpeg に任せる (音声・字幕の扱いは、いつもの映像を入れるつもりで決める)
        // (H.265 を写すつもりにすると、その印まで付いてしまうので、H.264 か、入れられるもの)
        let codec = if VideoMode::Make(Codec::H264).fits(w.custom.container) { "h264" } else { f.usual_video().map_or("h264", Codec::id) };
        let mut streams = look.streams.clone();
        streams.iter_mut().filter(|s| s.index == v.stream).for_each(|s| s.codec = codec.into());
        let mut p = plan::plan(&streams, &kept, Target::Video { format: w.custom.container, video: true, audio: w.custom.audio }, aac);
        let mut chain: Vec<String> = filter.iter().cloned().collect();
        chain.extend(thin.map(|r| format!("fps={}/{}", r.num(), r.den())));
        // RGB の映像は、YUV で書くエンコーダーのために、色の行列を決めておく (決めないと BT.601 で計算される)
        let matrix = if v.rgb() { lemonteavideo_media::codecs::rgb_to_yuv(color) } else { String::new() };
        // 画素の縦横比の直しは、フィルターには入っていない (`lavfi_chain`) ので、実際の画素の数と比べて、大きさを変える
        let (pw, ph, _) = shape(v, &SourceFx { pixel_aspect: None, ..fx.clone() });
        chain.extend((size != (pw, ph) || v.rgb()).then(|| format!("scale=w={}:h={}:flags=lanczos{matrix}", size.0, size.1)));
        // 近い大きさに丸めた分の、わずかに正方形でない画素のメタデータ (427:428 など) も残さない
        chain.extend((fx.pixel_aspect.is_some() || size != (pw, ph) && !v.stretched()).then(|| "setsar=1".to_string()));
        for o in &mut p.outputs {
            if let Some(i) = o.args.iter().position(|x| x == "-i") {
                o.args.splice(i..i, v.input_args());
            }
            let at = o.args.iter().position(|x| x == "-c").map_or(o.args.len() - 1, |i| i + 2);
            let mut a = if chain.is_empty() { vec![] } else { vec!["-vf".to_string(), chain.join(",")] };
            a.extend(["-c:v".to_string(), enc.to_string()]);
            let own = w.custom.video_args.map_or_else(|| encoders::video_args_for(enc, f.ext, size, rate), String::from);
            a.extend(presets::split_args(&own));
            // 試験的なエンコーダーも使えるように
            a.extend(["-strict", "experimental"].map(String::from));
            // (この指定があると、ffmpeg は MP4 にも立体のメタデータを書く)
            if v.stereo && (marks_vr(w, v, f.ext) || matches!(f.ext, "mkv" | "webm" | "mov" | "mp4")) {
                let extra = one_stereo(&a);
                a.extend(extra);
            }
            if (f.ext == "mp4" || f.ext == "mov") && Codec::from_encoder(enc) == Some(Codec::Hevc) && !own.contains("-tag") {
                a.extend(["-tag:v", "hvc1"].map(String::from));
            }
            if w.multipass {
                lemonteavideo_media::passes::add(&mut a);
            }
            o.args.splice(at..at, a);
        }
        for (s, act) in p.streams.iter_mut().filter(|(s, _)| s.index == v.stream) {
            s.codec = v.codec.clone();
            *act = Action::Convert(format!("{enc} {}x{}", size.0, size.1));
        }
        let kind = if p.refused.is_some() { Kind::Refused } else { Kind::Raw(enc, size) };
        return Decision { kind, plan: p, notes, vr: None };
    }
    match w.purpose {
        Purpose::Any | Purpose::Web | Purpose::Custom => {
            // 形式・入れ物・いちばん大きい枠 (legacy は書き出しと同じ 2K まで)
            let preset = w.preset();
            let (codec, format) = match (preset, w.custom.fitting()) {
                (Some(p), _) => (p.codec(), format_of(p.ext())),
                (None, VideoMode::Make(c)) => (c, w.custom.container),
                _ => unreachable!("上で決めた"),
            };
            let custom = w.purpose == Purpose::Custom;
            let most = match w.purpose {
                Purpose::Any => presets::find("legacy").and_then(|p| p.max_size).unwrap_or((1920, 1080)),
                // VR では、横が 8192 の録画 (8192x4096 など) もそのまま
                _ if w.vr_of(v).is_vr() && codec.most().is_none() => (8192, 8192),
                _ => codec.most().map_or((7680, 4320), |m| m.0),
            };
            let ext = VIDEO_FORMATS[format].ext;
            let limit = w.limit();
            let class = w.size().class();
            let class = preset.map_or(class, |p| p.class(class)).filter(|c| c.1 <= most.1).unwrap_or(most);
            let size = codec.fit(class, (sw, sh));
            // 形式の上限まで減らす
            let (thin, rate) = match preset.and_then(Preset::most_fps).map(|m| evenly(rate, m.as_f64() + 0.01)) {
                Some(r) if r != rate => (Some(r), r),
                _ => (thin, rate),
            };
            // コマの数が決まっている形式
            let (thin, rate) = match codec.rate(rate) {
                r if r == rate => (thin, rate),
                r => {
                    // ほぼ同じ数にそろえるだけなら、知らせない
                    notes.extend(((r.as_f64() / rate.as_f64() - 1.0).abs() > 0.01).then_some(Note::Rate(codec, rate, r)));
                    (Some(r), r)
                }
            };
            let fps = rate.as_f64().max(1.0);
            // 作り直さなくてよいか
            let own = w.custom.video_args.filter(|_| custom);
            let fits = own.is_none() && preset.map_or_else(|| codec.is(&v.codec), |p| takes(p, v, &look.ext));
            if w.keep && !changed && size == (sw, sh) && thin.is_none() && fits && limit.is_none_or(|l| look.bytes <= l) {
                let (to, ok) = preset.unwrap_or(Preset::Mp4).sound();
                let sound_ok = if custom { w.custom.audio == AudioMode::Keep && audio.iter().all(|a| VIDEO_FORMATS[format].takes_audio(&a.codec)) } else { audio.iter().all(|a| ok.contains(&a.codec.as_str())) };
                if look.ext == ext && sound_ok && heard && !retag {
                    let why = match w.purpose {
                        Purpose::Any => tr!("もう、どこでも再生できる形です (変換は要りません)"),
                        Purpose::Web => tr!("もう WebM です (変換は要りません)"),
                        _ => tr!("もう、この形式です (変換は要りません)"),
                    };
                    return Decision::ready(look, why.into());
                }
                let mode = if custom { w.custom.audio } else if audio.is_empty() { AudioMode::Remove } else if sound_ok { AudioMode::Keep } else { AudioMode::Convert(to) };
                // 音声の変換で大きくなる分も、上限に入れる (入らなければ、作り直す)
                let more: f64 = audio.iter().map(|s| match mode {
                    AudioMode::Convert(f) => made_kbps(f, s) - s.kbps,
                    AudioMode::Keep if !VIDEO_FORMATS[format].takes_audio(&s.codec) => made_kbps(VIDEO_FORMATS[format].audio_to, s) - s.kbps,
                    AudioMode::Raw(r) if lossless(r.split(' ').next().unwrap_or(r)) => whole_kbps(s, false) - s.kbps,
                    AudioMode::Raw(_) => 320.0 - s.kbps,
                    _ => 0.0,
                }).sum();
                if limit.is_none_or(|l| look.bytes as f64 + more.max(0.0) * 125.0 * look.seconds <= l as f64) {
                    return Decision::copied(copy(Target::Video { format, video: true, audio: mode }, &kept), notes);
                }
            }
            if color.is_hdr() && !codec.deep() {
                notes.push(Note::FromHdr);
            }
            if let Some((_, most)) = codec.most().filter(|_| custom && w.size() == Size::Original && (size.0 + codec.grid() <= sw || size.1 + codec.grid() <= sh)) {
                notes.push(Note::Most(codec, most));
            }
            // --- 音声: カスタムは、選んだ形式 (大きさを決めるときの無圧縮・可逆は、AAC か Opus に)。上限があれば、全体の 1 割ほどまで
            let secs = look.seconds;
            let lossy = match (preset, VIDEO_FORMATS[format].audio_to) {
                // 同じ WebM でも、VP8 には Vorbis
                (Some(p), _) => p.sound().0,
                (None, AudioFormat::Flac | AudioFormat::Wav) => AudioFormat::Aac,
                (None, f) => f,
            };
            // 音声に使ってよいビットレート (kbps)
            let room = limit.filter(|_| !audio.is_empty() && secs > 0.0).map(|l| l as f64 * 8.0 / secs * 0.12 / 1000.0);
            let tight = |flac: bool| room.is_some_and(|r| audio.iter().any(|s| whole_kbps(s, flac) > r));
            // そのまま入れる音声が、使ってよい分を超えるか (圧縮した音声も数える。数えないと、映像をいくら下げても収まらない)
            let heavy = room.is_some_and(|r| audio.iter().any(|s| VIDEO_FORMATS[format].takes_audio(&s.codec) && kept_kbps(s) > r.max(LEAST_SOUND as f64)));
            let mode = match w.custom.audio {
                AudioMode::Keep if heavy => AudioMode::Convert(lossy),
                AudioMode::Raw(r) if lossless(r.split(' ').next().unwrap_or(r)) && tight(false) => AudioMode::Convert(lossy),
                AudioMode::Convert(f @ (AudioFormat::Flac | AudioFormat::Wav)) if tight(f == AudioFormat::Flac) => AudioMode::Convert(lossy),
                m => m,
            };
            let most_sound = room.map(|r| [320, 256, 192, 160, 128, 96].into_iter().find(|k| *k as f64 <= r).unwrap_or(LEAST_SOUND));
            let (mut pre, mut args) = (vec![], vec![]);
            let acts: Vec<(usize, Action)>;
            if custom {
                // 音声・字幕の扱いは、作り直したあとの映像を写すつもりで決める (`plan`)
                let mut streams = look.streams.clone();
                streams.iter_mut().filter(|s| s.index == v.stream).for_each(|s| s.codec = codec.id().into());
                let p = plan::plan(&streams, &kept, Target::Video { format, video: true, audio: mode }, aac);
                if let Some(why) = p.refused {
                    return Decision::refused(look, why);
                }
                let a = &p.outputs[0].args;
                let (from, end) = (a.iter().position(|x| x == "-c").unwrap_or(0), a.len() - 1 - plan::muxer_args(ext, codec.id()).len());
                pre = a[from..end].to_vec();
                // 写すつもりの H.265 の印は、もとの並びの番号で付いている (音声が先のファイルでは、音声に付く)。映像の引数にもあるので外す
                while let Some(i) = pre.iter().position(|x| x.strip_prefix("-tag:").is_some_and(|n| n.parse::<usize>().is_ok())) {
                    pre.drain(i..(i + 2).min(pre.len()));
                }
                acts = p.streams.into_iter().filter(|(s, _)| s.index != v.stream).map(|(s, act)| (s.index, act)).collect();
            } else {
                // 上限があるときは、写さずに、決めたビットレートで
                let ok: &[&str] = match preset {
                    _ if limit.is_some() => &[],
                    Some(Preset::Mp4) => &["aac"],
                    p => p.map_or(&[], |p| p.sound().1),
                };
                (args, acts) = sound(ext, lossy, ok);
            }
            if let Some(k) = most_sound {
                lower_sound(&mut args, k, &audio);
                lower_sound(&mut pre, k, &audio);
                let name = match mode {
                    AudioMode::Convert(f) if custom => f.name(),
                    _ => lossy.name(),
                };
                // 標準より下げたときと、選んだ形式を変えたときだけ知らせる
                notes.extend((!custom || mode != AudioMode::Keep).then_some(Note::SoundRate(name, k)).filter(|_| k < 192 || custom && mode != w.custom.audio));
            }
            // 音声の大きさの見込み (1 本の kbps)
            let kbps = |s: &StreamInfo| -> f64 {
                let made = match (custom, mode) {
                    (true, AudioMode::Keep) if VIDEO_FORMATS[format].takes_audio(&s.codec) => return kept_kbps(s),
                    (true, AudioMode::Raw(r)) if lossless(r.split(' ').next().unwrap_or(r)) => return whole_kbps(s, false),
                    (true, AudioMode::Convert(f @ (AudioFormat::Wav | AudioFormat::Flac))) => return whole_kbps(s, f == AudioFormat::Flac),
                    (true, AudioMode::Convert(f)) => plan::usual_kbps(f, s.channels),
                    (true, _) => plan::usual_kbps(lossy, s.channels),
                    _ => plan::usual_kbps(lossy, s.channels.min(2)),
                };
                most_sound.map_or(made, |k| made.min(k as f64))
            };
            let sound_kbps: f64 = audio.iter().map(|s| kbps(s)).sum();
            // --- 大きさを決める: 選んだ解像度・コマの数から始めて、収まるところまで下げる
            let (mut out, mut thin, mut cap) = (size, thin, None);
            let (mut fps, mut out_rate) = (fps, rate);
            if let Some(l) = limit {
                let x = match within(l, secs, codec, size, rate, (sound_kbps * 1000.0) as u64, audio.len()) {
                    Ok(x) => x,
                    Err(r) => return Decision::refused(look, refusal_text(&r)),
                };
                if x.rate != rate {
                    thin = Some(x.rate);
                }
                notes.extend(x.rough.then_some(Note::Rough));
                (out, fps, out_rate, cap) = (x.size, x.rate.as_f64().max(1.0), x.rate, Some(x.cap));
            }
            notes.extend((codec == Codec::Vvc && out.0.max(out.1) > 4096).then_some(Note::Heavy));
            let player = preset == Some(Preset::Avi);
            if player {
                out = sixteens(out, (sw, sh));
            }
            let frame = (codec == Codec::H261).then_some((sw, sh));
            notes.extend(frame.is_some_and(|f| inside(out, f, 2) != out).then_some(Note::Bars));
            let m = Make {
                multipass: w.multipass,
                qsv: preset == Some(Preset::Vp9) && !w.vp9_cpu,
                codec,
                ext,
                size: out,
                fps,
                rate: out_rate,
                seconds: secs,
                // VVenC が受け取るのは 10 ビットだけ
                deep: codec.deep() && v.deep() || codec == Codec::Vvc,
                cq: preset.map_or_else(|| codec.quality(w.quality), |p| p.quality(w.quality)),
                own,
                player,
                work: Work { frame, ..work(codec.color(color, out), thin) },
                cap,
                site: None,
                maps: std::iter::once(v.stream).chain(look.streams.iter().zip(&kept).filter(|(s, k)| **k && s.index != v.stream && acts.iter().any(|a| a.0 == s.index && matches!(a.1, Action::Copy | Action::Convert(_)))).map(|(s, _)| s.index)).collect(),
                pre,
                audio: args,
                subtitles: look.streams.iter().zip(&kept).any(|(s, k)| *k && s.kind == StreamKind::Subtitle),
                input: v.input_args(),
                stereo: v.stereo,
                marks_vr: marks_vr(w, v, ext),
                audio_rate: sound_kbps * 1000.0 / 8.0,
            };
            done(m, acts, String::new(), notes)
        }
        Purpose::Site => {
            let o = sites::Options { no_audio: audio.is_empty(), short: false, dither: None, ..w.site };
            let (p, a) = (o.profile(), audio.first());
            let src = sites::Source {
                width: sw,
                height: sh,
                fps,
                seconds: look.seconds,
                channels: a.map_or(2, |a| a.channels.max(1)),
                sample_rate: a.map_or(48000, |a| a.sample_rate.max(1)),
                bit_depth: if v.deep() { BitDepth::Ten } else { BitDepth::Eight },
                color_space: color,
                vr: w.vr_of(v).is_vr(),
                bit_perfect: None,
            };
            let refused = |r: Refusal| Decision::refused(look, refusal_text(&r));
            let mut plan = match sites::plan(p, &o, &src) {
                Ok(p) => p,
                Err(r) => return refused(r),
            };
            // 5.1 などを圧縮して入れるときは、ステレオにまとめる (どのサイトでも鳴る形)。見積もりも、まとめたあとの数で
            let stereo = src.channels > 2 && matches!(plan.audio, sites::Audio::Aac(_));
            if stereo {
                plan = match sites::plan(p, &o, &sites::Source { channels: 2, ..src.clone() }) {
                    Ok(p) => p,
                    Err(r) => return refused(r),
                };
            }
            plan.size = even(plan.size);
            // 投稿できる形の映像なら、そのまま
            let youtube = o.site == sites::Site::YouTube;
            let codec_ok = matches!(v.codec.as_str(), "h264" | "hevc") || youtube && matches!(v.codec.as_str(), "av1" | "vp9");
            let depth_ok = v.plain() || youtube && v.pix_fmt.starts_with("yuv420p10");
            let video_ok = codec_ok && depth_ok && !plan.scaled && !changed && thin.is_none() && look.bytes <= p.max_bytes && (youtube || !color.is_hdr());
            if w.keep && video_ok {
                let sound_ok = |s: &StreamInfo| match s.codec.as_str() {
                    "aac" => true,
                    c if c.starts_with("pcm_") && c.ends_with("le") => match o.site {
                        sites::Site::YouTube => true,
                        sites::Site::Niconico => c != "pcm_f64le",
                        sites::Site::X => matches!(c, "pcm_s16le" | "pcm_s24le" | "pcm_f32le") && s.sample_rate <= sites::X_BIT_PERFECT_MAX_RATE,
                    },
                    "opus" | "vorbis" => youtube && matches!(look.ext.as_str(), "webm" | "mkv"),
                    _ => false,
                };
                let file_ok = matches!(look.ext.as_str(), "mp4" | "mov") || youtube && matches!(look.ext.as_str(), "webm" | "mkv");
                let all_ok = audio.iter().all(|a| sound_ok(a));
                if file_ok && all_ok && heard && !retag {
                    return Decision::ready(look, tr!("そのまま投稿できます (変換は要りません)").into());
                }
                if matches!(v.codec.as_str(), "h264" | "hevc") {
                    // PCM にするのは、いつも PCM のサイトと、高音質を選んだとき・元が可逆のとき (圧縮した音声を PCM にしても、大きくなるだけ)
                    let pcm = matches!(plan.audio, sites::Audio::Pcm(_)) && (p.audio == sites::AudioRule::Pcm || o.high_quality || audio.iter().any(|a| lossless(&a.codec)));
                    let mode = if audio.is_empty() { AudioMode::Remove } else if all_ok { AudioMode::Keep } else { AudioMode::Convert(if pcm { AudioFormat::Wav } else { AudioFormat::Aac }) };
                    // 音声の変換で大きくなる分も、上限に入れる (入らなければ、作り直す)
                    let more: f64 = if let AudioMode::Convert(f) = mode { audio.iter().map(|s| made_kbps(f, s) - s.kbps).sum() } else { 0.0 };
                    if look.bytes as f64 + more.max(0.0) * 125.0 * look.seconds <= p.max_bytes as f64 {
                        let mut c = copy(Target::Video { format: format_of("mov"), video: true, audio: mode }, &kept);
                        c.outputs.iter_mut().for_each(|x| x.suffix = format!("_{}", o.site.file_tag()));
                        return Decision::copied(c, notes);
                    }
                }
            }
            if color.is_hdr() && !plan.color_out.is_hdr() {
                notes.push(Note::FromHdr);
            }
            let acts = audio.iter().take(1).map(|a| (a.index, Action::Convert(plan.audio_label()))).collect();
            let m = Make {
                qsv: false,
                multipass: w.multipass,
                codec: if edition::HEVC { Codec::Hevc } else { Codec::H264 },
                ext: "mov",
                size: plan.size,
                fps,
                rate,
                seconds: look.seconds,
                deep: plan.bit_depth == BitDepth::Ten,
                cq: p.cq,
                own: None,
                player: false,
                work: work(plan.color_out, thin),
                cap: None,
                maps: std::iter::once(v.stream).chain(audio.first().map(|a| a.index)).collect(),
                pre: vec![],
                subtitles: false,
                input: v.input_args(),
                stereo: v.stereo,
                marks_vr: marks_vr(w, v, "mov"),
                // MOV の PCM には隙間を書けないので、抜けた所は無音で埋める (詰まると、そこから先がずっと早く鳴る)
                audio: [if matches!(plan.audio, sites::Audio::Pcm(_)) && !audio.is_empty() { vec!["-af".to_string(), plan::FILL.into()] } else { vec![] }, if stereo { vec!["-ac".into(), "2".into()] } else { vec![] }].concat(),
                audio_rate: plan.audio_bps as f64 / 8.0,
                site: Some(plan),
            };
            done(m, acts, format!("_{}", o.site.file_tag()), notes)
        }
        Purpose::Remux | Purpose::Audio => unreachable!("上で決めた"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lemonteavideo_media::codecs::{HEVC_CQ, over_legacy};
    use lemonteavideo_core::Scan;

    fn st(index: usize, kind: StreamKind, codec: &str) -> StreamInfo {
        let a = kind == StreamKind::Audio;
        StreamInfo { index, kind, codec: codec.into(), channels: if a { 2 } else { 0 }, sample_rate: if a { 48000 } else { 0 }, ..Default::default() }
    }

    /// 映像 (コーデック・大きさ・コマ) と音声のファイル
    fn file(ext: &str, codec: &str, (w, h): (u32, u32), fps: i64, audio: &[&str], seconds: f64, mb: f64) -> Look {
        let streams = std::iter::once(st(0, StreamKind::Video, codec)).chain(audio.iter().enumerate().map(|(k, a)| st(k + 1, StreamKind::Audio, a))).collect();
        let video = Picture { mates: vec![], stream: 0, codec: codec.into(), width: w, height: h, fps: Rational::new(fps, 1), pix_fmt: "yuv420p".into(), color: Some(ColorSpace::Bt709), ..Default::default() };
        Look { streams, seconds, bytes: (mb * 1e6) as u64, ext: ext.into(), video: Some(video) }
    }

    const AUTO: Fix = Fix::AUTO;

    fn go(l: &Look, w: Want) -> Decision {
        let keep = if w.makes() { l.first_choice() } else { vec![true; l.streams.len()] };
        decide(l, &keep, AUTO, &w, AacEncoder::Ffmpeg)
    }

    fn want(purpose: Purpose) -> Want {
        Want { purpose, ..Default::default() }
    }

    fn made(d: &Decision) -> &Make {
        match &d.kind {
            Kind::Make(m) => m,
            k => panic!("作り直しのはず: {k:?} {:?}", d.plan.refused),
        }
    }

    fn ready(d: &Decision) -> bool {
        matches!(d.kind, Kind::Ready(_))
    }

    /// どこでも再生: 条件に合う映像はそのまま。大きいもの・形式の違うものは作り直す。元より大きくしない
    #[test]
    fn anywhere() {
        let w = want(Purpose::Any);
        let m = made(&go(&file("mov", "hevc", (7680, 4320), 60, &["pcm_s16le"], 180.0, 7900.0), w)).clone();
        assert_eq!((m.codec, m.size, m.fps, m.ext, m.cq), (Codec::H264, (1920, 1080), 60.0, "mp4", 21));
        // H.264 と AAC の MKV は、入れ物だけ変える。MP4 なら何もしない
        let d = go(&file("mkv", "h264", (1920, 1080), 60, &["aac"], 60.0, 50.0), w);
        assert!(d.kind == Kind::Copy && d.plan.outputs[0].ext == "mp4" && d.plan.outputs[0].args.contains(&"copy".to_string()));
        assert!(ready(&go(&file("mp4", "h264", (1280, 720), 30, &["aac"], 60.0, 50.0), w)));
        // 音声だけ合わなければ、音声だけを変える
        let d = go(&file("mkv", "h264", (1920, 1080), 60, &["opus"], 60.0, 50.0), w);
        assert!(d.kind == Kind::Copy && d.plan.outputs[0].args.iter().any(|a| a == "aac"), "{:?}", d.plan.outputs);
        // 音声が何本もあっても、1 本目が鳴れば要らない。別の音声を選んだら、それだけを入れて写す
        let two = file("mp4", "h264", (1920, 1080), 60, &["aac", "aac"], 60.0, 50.0);
        assert!(ready(&go(&two, w)));
        let d = decide(&two, &[true, false, true], AUTO, &w, AacEncoder::Ffmpeg);
        assert!(d.kind == Kind::Copy && d.plan.outputs[0].args.contains(&"0:2".to_string()) && !d.plan.outputs[0].args.contains(&"0:1".to_string()));
        // 「そのまま入れる」を外せば、作り直す (音声は、合っていれば写す)
        let d = go(&file("mp4", "h264", (1280, 720), 30, &["aac"], 60.0, 50.0), Want { keep: false, ..w });
        assert!(made(&d).size == (1280, 720) && made(&d).args(&[], Decode::Cpu, None).join(" ").contains("-c:a:0 copy"));
        // 書き出しの legacy と同じく、どう選んでも 2K まで (H.264 の 4K もそのままにはしない)。縦長は縦長のまま
        for z in Size::ALL {
            let d = go(&file("mp4", "h264", (3840, 2160), 60, &["aac"], 60.0, 90.0), Want { any_size: z, ..w });
            let want = match z {
                Size::P720 => (1280, 720),
                Size::P480 => (854, 480),
                Size::P360 => (640, 360),
                Size::P240 => (426, 240),
                _ => (1920, 1080),
            };
            assert_eq!(made(&d).size, want);
        }
        // 並びは小さい順
        let widths = |p: Purpose| p.sizes().iter().filter_map(|z| z.class()).map(|c| c.0).collect::<Vec<_>>();
        // 元より大きいか: 枠に収めた大きさで比べる (同じ大きさは選べる)
        assert!(Size::K2.larger_than((1280, 720)) && !Size::P720.larger_than((1280, 720)) && Size::K2.larger_than((720, 1280)) && !Size::K2.larger_than((1080, 1080)));
        assert!(!Size::K2.larger_than((1440, 1080)) && !Size::K4.larger_than((3840, 1600)) && !Size::Original.larger_than((320, 240)) && Size::P480.larger_than((360, 640)));
        assert!(over_legacy((3840, 2160)) && !over_legacy((1080, 1920)));
        assert_eq!((widths(Purpose::Any), widths(Purpose::Web)), (vec![426, 640, 854, 1280, 1920], vec![426, 640, 854, 1280, 1920, 2560, 3840]));
        // 4:3 は、枠の中に収める
        assert_eq!(made(&go(&file("avi", "mpeg4", (1440, 1080), 30, &[], 60.0, 90.0), Want { any_size: Size::P480, ..w })).size, (640, 480));
        assert_eq!(made(&go(&file("mov", "hevc", (2160, 3840), 60, &[], 60.0, 900.0), w)).size, (1080, 1920));
        // 画質の 3 段
        let cq = |q| made(&go(&file("mov", "hevc", (3840, 2160), 60, &[], 60.0, 900.0), Want { quality: q, ..w })).cq;
        assert!(cq(Quality::Fine) < cq(Quality::Standard) && cq(Quality::Standard) < cq(Quality::Small));
        // 大きすぎて ffmpeg.exe が読めない映像は、断る
        let mut l = file("mkv", "hevc", (32768, 16384), 30, &[], 10.0, 900.0);
        l.video.as_mut().unwrap().big = true;
        assert!(go(&l, w).kind == Kind::Refused && go(&l, want(Purpose::Remux)).kind == Kind::Copy);
    }

    /// 小さくして保存: AV1 と Opus の WebM。解像度・10 ビット・HDR はそのまま
    /// 「小さくして保存」の VP9: QSV か CPU。画質は AV1 と同じ見た目になる値。カスタムの VP9 は、今までどおり CPU だけ
    #[test]
    fn webm_by_vp9() {
        let l = file("mov", "hevc", (1920, 1080), 60, &["pcm_s16le"], 60.0, 900.0);
        let w = Want { web_preset: Preset::Vp9, ..want(Purpose::Web) };
        let m = made(&go(&l, w)).clone();
        assert_eq!((m.codec, m.ext, m.cq, m.qsv, m.size), (Codec::Vp9, "webm", 25, true, (1920, 1080)));
        assert!([Encoder::Nvenc, Encoder::Amf, Encoder::Spare].iter().all(|e| m.video_args(*e).is_none()) && m.likely_encoder() == Encoder::Qsv);
        // QSV は、映像の中に色の情報を書かないので、書き足す
        let line = |m: &Make, e| m.args(&m.video_args(e).unwrap(), Decode::Cpu, None).join(" ");
        assert!(line(&m, Encoder::Qsv).contains("-c:v vp9_qsv -bsf:v vp9_metadata=color_space=bt709:color_range=tv -preset veryslow -q:v 51 -qsv_params QPI=52:QPP=70:QPB=70"), "{}", line(&m, Encoder::Qsv));
        assert!(line(&m, Encoder::Cpu).contains("-c:v libvpx-vp9 -crf 25 -b:v 0") && !line(&m, Encoder::Cpu).contains("vp9_metadata"));
        for (q, cq) in [(Quality::Fine, 19), (Quality::Small, 35)] {
            assert_eq!(made(&go(&l, Want { quality: q, ..w })).cq, cq);
        }
        // HDR はそのまま
        let mut hdr = l.clone();
        (hdr.video.as_mut().unwrap().pix_fmt, hdr.video.as_mut().unwrap().color) = ("yuv420p10le".into(), Some(ColorSpace::Bt2020Pq));
        let h = made(&go(&hdr, w)).clone();
        assert!(h.deep && h.work.tone.is_none() && line(&h, Encoder::Qsv).contains("color_space=bt2020:color_range=tv"));
        // CPU だけで作る
        let c = made(&go(&l, Want { vp9_cpu: true, ..w })).clone();
        assert!(!c.qsv && c.video_args(Encoder::Qsv).is_none() && c.likely_encoder() == Encoder::Cpu);
        // 大きさを決めるとき: 平均ビットレートで
        let a = made(&go(&l, Want { limits: [None, None, Some(20), None], ..w })).video_args(Encoder::Qsv).unwrap().join(" ");
        assert!(a.contains("-b:v ") && a.contains("-maxrate ") && !a.contains("-qsv_params"), "{a}");
        // もう VP9 の WebM なら要らない。AV1 は、作り直す
        assert!(ready(&go(&file("webm", "vp9", (1920, 1080), 60, &["opus"], 60.0, 30.0), w)));
        assert_eq!(made(&go(&file("webm", "av1", (1920, 1080), 60, &["opus"], 60.0, 30.0), w)).codec, Codec::Vp9);
        // カスタム
        let mut c = want(Purpose::Custom);
        (c.custom.container, c.custom.video) = (VIDEO_FORMATS.iter().position(|f| f.ext == "webm").unwrap(), VideoMode::Make(Codec::Vp9));
        let own = made(&go(&l, c)).clone();
        assert!(!own.qsv && own.cq == 15 && own.video_args(Encoder::Qsv).is_none());
    }

    #[test]
    fn webm() {
        let w = want(Purpose::Web);
        let d = go(&file("mov", "hevc", (7680, 4320), 60, &["pcm_s16le", "pcm_s16le"], 180.0, 7900.0), w);
        let m = made(&d);
        assert_eq!((m.codec, m.size, m.ext, m.cq, m.deep), (Codec::Av1, (7680, 4320), "webm", 35, false));
        assert!(d.notes.contains(&Note::OneAudio(2)) && m.args(&[], Decode::Cpu, None).join(" ").contains("-map 0:0 -map 0:1 -vf"));
        let mut l = file("mov", "hevc", (3840, 2160), 60, &["aac"], 60.0, 900.0);
        (l.video.as_mut().unwrap().pix_fmt, l.video.as_mut().unwrap().color) = ("yuv420p10le".into(), Some(ColorSpace::Bt2020Pq));
        let m = made(&go(&l, w)).clone();
        assert!(m.deep && m.work.tone.is_none());
        assert!(m.args(&m.video_args(Encoder::Nvenc).unwrap(), Decode::Cuda, None).join(" ").contains("format=p010le,setsar=1 -c:v av1_nvenc"));
        assert!(m.args(&[], Decode::Cpu, None).join(" ").contains("-color_trc smpte2084"));
        // もう WebM なら要らない。AV1 の MP4 は、入れ物と音声だけ
        assert!(ready(&go(&file("webm", "av1", (1920, 1080), 60, &["opus"], 60.0, 30.0), w)));
        let d = go(&file("mp4", "av1", (1920, 1080), 60, &["aac"], 60.0, 30.0), w);
        assert!(d.kind == Kind::Copy && d.plan.outputs[0].ext == "webm" && d.plan.outputs[0].args.contains(&"libopus".to_string()));
        // どの引数にも、同梱の ffmpeg にないものを使わない (CPU は SVT-AV1)
        assert_eq!(m.video_args(Encoder::Cpu).unwrap()[..4], ["-c:v", "libsvtav1", "-preset", "8"]);
        assert_eq!(m.video_args(Encoder::Spare), None);
    }

    /// フレームレート: 選んだ数より多いものだけを、そこまで減らす。割り切れる数を優先し、割り切れないときは知らせる
    #[test]
    fn frame_rate() {
        let r = |n: i64| Some(Rational::integer(n));
        let ntsc = |n: i64| Rational::new(n * 1000, 1001);
        assert_eq!(lower(Rational::integer(120), r(60)), r(60));
        assert_eq!((lower(ntsc(120), r(60)), lower(ntsc(120), r(30)), lower(ntsc(60), r(60)), lower(ntsc(60), r(24))), (Some(ntsc(60)), Some(ntsc(30)), None, r(24)));
        assert_eq!((lower(Rational::integer(30), r(60)), lower(Rational::integer(120), None), lower(Rational::integer(120), Some(ntsc(60)))), (None, None, Some(ntsc(60))));
        let with = |p: Purpose, f: Option<Rational>| {
            let mut w = want(p);
            *w.rate_mut().unwrap() = f;
            w
        };
        let fast = |codec: &str, ext: &str| file(ext, codec, (1920, 1080), 120, &["aac"], 60.0, 90.0);
        // どこでも再生: はじめは 60 まで。「元のまま」にすれば 120 のまま写せる
        let m = made(&go(&fast("h264", "mp4"), want(Purpose::Any))).clone();
        assert!(m.fps == 60.0 && m.work.cpu(m.size, "yuv420p", None).starts_with("fps=60/1,") && m.work.cuda(m.size, false).starts_with("fps=60/1,"));
        assert!(ready(&go(&fast("h264", "mp4"), with(Purpose::Any, None))));
        // 小さくして保存・動画サイト: はじめは元のまま。選べば減らす (AV1 でも作り直す)
        assert_eq!(made(&go(&fast("hevc", "mov"), want(Purpose::Web))).fps, 120.0);
        assert_eq!(made(&go(&fast("av1", "webm"), with(Purpose::Web, r(60)))).fps, 60.0);
        let d = go(&fast("hevc", "mov"), with(Purpose::Site, r(60)));
        assert!(made(&d).fps == 60.0 && made(&d).work.thin == r(60));
        // 大きさを決める: 60 より多いコマは、余裕があるときだけそのまま。足りなければ 30 まで減らす
        let tight = |p: Purpose, mb: u32| {
            let m = made(&go(&file("mov", "hevc", (1920, 1080), 120, &["aac"], 60.0, 900.0), Want { fps: [None; 4], limits: [Some(mb); 4], ..want(p) })).clone();
            (m.size.1, m.fps)
        };
        assert_eq!((tight(Purpose::Custom, 100), tight(Purpose::Custom, 20), tight(Purpose::Custom, 10), tight(Purpose::Custom, 4)), ((1080, 120.0), (1080, 60.0), (720, 60.0), (720, 30.0)));
        // 割り切れない
        let d = go(&file("mov", "hevc", (1920, 1080), 60, &[], 60.0, 900.0), with(Purpose::Any, r(24)));
        assert!(made(&d).fps == 24.0 && d.notes == [Note::Uneven(Rational::integer(60), Rational::integer(24))]);
    }

    /// 写して AVI にするときは、1 秒のコマの数を書く (間隔が不ぞろいなら書かない)
    #[test]
    fn avi_frame_rate() {
        let w = Want { container: format_of("avi"), ..want(Purpose::Remux) };
        let mut l = file("mkv", "mpeg4", (640, 480), 30, &["mp3"], 60.0, 9.0);
        let args = |l: &Look, w| go(l, w).plan.outputs[0].args.join(" ");
        assert!(args(&l, w).ends_with("-c copy -avoid_negative_ts disabled -r 30/1 {出力}") && !args(&l, Want { container: format_of("mov"), ..w }).contains("-r "), "{}", args(&l, w));
        l.video.as_mut().unwrap().uneven = true;
        assert!(!args(&l, w).contains("-r "));
    }

    /// どこでも再生の AVI (MPEG-4 Part 2 + MP3): 選んであった値にかかわらず、720x480 の枠・30 fps まで。幅と高さは 16 の倍数
    #[test]
    fn anywhere_avi() {
        let l = file("mov", "hevc", (7680, 4320), 60, &["pcm_s24le"], 60.0, 300.0);
        let w = Want { any_preset: Preset::Avi, ..want(Purpose::Any) };
        let args = |d: &Decision| d.plan.outputs[0].args.join(" ");
        let d = go(&l, w);
        assert_eq!((made(&d).codec, made(&d).size, made(&d).ext, made(&d).fps), (Codec::Mpeg4, (720, 400), "avi", 30.0));
        let a = args(&d);
        assert!(a.contains("-c:v mpeg4 -b:v 4854k -maxrate 4854k -bufsize 3145k -qmin 3 -g 250") && a.contains("-tag:v XVID") && a.contains("-c:a:0 libmp3lame -b:a:0 320k") && !a.contains("-bf"), "{a}");
        // 解像度・コマの数: 上限より上は上限に、下はそのまま
        for (size, fps, out) in [(Size::Original, None, ((720, 400), 30.0)), (Size::P720, Some(Rational::integer(120)), ((720, 400), 30.0)), (Size::P360, Some(Rational::integer(24)), ((624, 352), 24.0)), (Size::P240, None, ((400, 224), 30.0))] {
            let d = go(&l, Want { any_size: size, fps: [None, fps, None, None], ..w });
            assert_eq!((made(&d).size, made(&d).fps), out, "{size:?} {fps:?}");
        }
        // 縦横比・50 fps・小さい映像
        let shape = |w_h, fps| { let d = go(&file("mov", "h264", w_h, fps, &[], 60.0, 90.0), w); (made(&d).size, made(&d).fps) };
        assert_eq!((shape((1440, 1080), 50), shape((1080, 1920), 60), shape((320, 240), 24), shape((2560, 1080), 30)), (((640, 480), 25.0), ((400, 720), 30.0), ((320, 240), 24.0), ((720, 304), 30.0)));
        assert_eq!((sixteens((8, 8), (8, 8)), sixteens((640, 40), (640, 40))), ((16, 16), (512, 32)));
        assert!(Preset::Avi.over((854, 480)) && !Preset::Avi.over((720, 480)) && !Preset::Avi.over((640, 360)));
        // もう AVI の、収まる大きさのものは、そのまま。音声だけが合わなければ、映像は写す。MP4 のものは作り直す
        let old = |ext, w_h, fps, sound| go(&file(ext, "mpeg4", w_h, fps, &[sound], 60.0, 40.0), w);
        assert!(matches!(old("avi", (640, 360), 30, "mp3").kind, Kind::Ready(_)));
        let d = old("avi", (640, 360), 30, "ac3");
        assert!(d.kind == Kind::Copy && args(&d).contains("-c copy -c:a:0 libmp3lame") && args(&d).contains("-r 30/1"), "{}", args(&d));
        assert_eq!((made(&old("mp4", (640, 360), 30, "mp3")).size, made(&old("avi", (1280, 720), 30, "mp3")).size, made(&old("avi", (640, 480), 60, "mp3")).fps), ((624, 352), (720, 400), 30.0));
        // 大きさを決めるとき: 16 の倍数と、機器の上限を守る
        let d = go(&l, Want { limits: [Some(2); 4], ..w });
        let s = made(&d).size;
        assert!(s.0 % 16 == 0 && s.1 % 16 == 0 && s.1 < 400 && made(&d).cap.is_some(), "{s:?}");
        let d = go(&l, Want { limits: [Some(500); 4], ..w });
        assert!(args(&d).contains("-maxrate 4854k -bufsize 3145k -qmin 3"), "{}", args(&d));
        // カスタムの MPEG-4 Part 2 には、機器の上限をかけない
        let d = go(&l, Want { purpose: Purpose::Custom, custom: Custom { container: format_of("avi"), video: VideoMode::Make(Codec::Mpeg4), size: Size::P480, ..Want::default().custom }, ..want(Purpose::Custom) });
        assert!(made(&d).size == (854, 480) && args(&d).contains("-q:v 3"), "{}", args(&d));
    }

    /// VR の動画のメタデータ: 元のメタデータを残し、選べば付ける・替える・外す。帯は削らない。横 8192 の録画も縮めない
    #[test]
    fn vr_marks() {
        use lemonteavideo_media::letterbox::{Bars, Letterbox};
        let clip = |vr: Vr, size: (u32, u32), ext: &str| {
            let mut l = file(ext, "hevc", size, 60, &["aac"], 60.0, 60.0);
            let v = l.video.as_mut().unwrap();
            (v.vr, v.letterbox) = (vr, Some(Letterbox { bars: Bars { left: 0, right: 0, top: 138, bottom: 138 }, sample: Default::default() }));
            l
        };
        let with = |vr, p| Want { vr, ..want(p) };
        let (flat, side) = (clip(Vr::Flat, (7680, 4320), "mp4"), clip(Vr::HalfLeftRight, (7680, 4320), "mp4"));
        // 元のまま: メタデータのない動画には何もせず、ある動画には付け直す。帯は、VR の動画では削らない
        for p in [Purpose::Web, Purpose::Any, Purpose::Site, Purpose::Custom] {
            let d = go(&flat, with(None, p));
            assert!(d.vr.is_none() && d.notes.iter().any(|n| matches!(n, Note::Trimmed(_))), "{p:?} {:?}", d.notes);
            let d = go(&side, with(None, p));
            assert!(d.vr == Some(Vr::HalfLeftRight) || matches!(d.kind, Kind::Ready(_)), "{p:?} {:?}", d.kind);
            assert!(!d.notes.iter().any(|n| matches!(n, Note::Trimmed(_) | Note::VrMark(_))), "{p:?} {:?}", d.notes);
        }
        // 選んだメタデータ: そのままでよいファイルも、映像は写して付ける
        let d = go(&flat, with(Some(Vr::Full), Purpose::Site));
        assert!(d.kind == Kind::Copy && d.vr == Some(Vr::Full) && d.notes == [Note::VrMark(Vr::Full)], "{:?} {:?}", d.kind, d.notes);
        assert!(ready(&go(&side, with(Some(Vr::HalfLeftRight), Purpose::Site))));
        let d = go(&side, with(Some(Vr::Flat), Purpose::Remux));
        assert!(d.kind == Kind::Copy && d.vr == Some(Vr::Flat) && d.notes.contains(&Note::VrMark(Vr::Flat)));
        assert_eq!(go(&flat, Want { container: format_of("mkv"), ..with(Some(Vr::Half), Purpose::Remux) }).vr, Some(Vr::Half));
        // メタデータを書けない入れ物・音声だけ
        let d = go(&side, Want { any_preset: Preset::Avi, ..with(None, Purpose::Any) });
        assert!(d.vr.is_none() && d.notes.contains(&Note::VrLost) && Note::VrLost.warns());
        assert!(go(&side, with(Some(Vr::Full), Purpose::Audio)).vr.is_none());
        // 画素の縦横比の印があっても、大きさを変えない
        let mut odd = clip(Vr::HalfLeftRight, (8192, 4096), "mkv");
        odd.video.as_mut().unwrap().scan.sample_aspect = Some(Rational::new(8, 9));
        assert_eq!(made(&go(&odd, with(None, Purpose::Web))).size, (8192, 4096));
        // 8192x4096 の録画: VR なら縮めない (H.264 は 2K まで)
        let wide = clip(Vr::HalfLeftRight, (8192, 4096), "mkv");
        assert_eq!(made(&go(&wide, with(None, Purpose::Web))).size, (8192, 4096));
        assert_eq!(made(&go(&wide, Want { keep: false, ..with(None, Purpose::Custom) })).size, (8192, 4096));
        assert_eq!(made(&go(&wide, with(None, Purpose::Any))).size, (1920, 960));
        assert_eq!(made(&go(&clip(Vr::Flat, (8192, 4096), "mkv"), with(Some(Vr::Full), Purpose::Web))).size, (8192, 4096));
    }

    /// 1035i (アナログハイビジョンの世代): そのままの素材も、黒い帯を付けて 1080i に入れた素材も、16:9 の 1920x1080 にする。
    /// 1.85:1 の映画 (1038 本) と、比率を直さないことにしたときは、画素の形のまま
    #[test]
    fn hivision_becomes_16_by_9() {
        use lemonteavideo_core::source::hivision_aspect;
        use lemonteavideo_media::letterbox::{Bars, Letterbox};
        let hd = |size: (u32, u32), bars: Option<(u32, u32)>| {
            let mut l = file("mpg", "mpeg2video", size, 30, &["mp2"], 60.0, 60.0);
            let v = l.video.as_mut().unwrap();
            v.fps = Rational::new(30000, 1001);
            v.scan = lemonteavideo_media::source_fx::Detection { tag: Some(lemonteavideo_core::Scan::Interlaced(Some(lemonteavideo_core::FieldOrder::Tff))), ..Default::default() };
            v.scan.sample_aspect = hivision_aspect(size.0, size.1, true, None);
            v.letterbox = bars.map(|(top, bottom)| Letterbox { bars: Bars { top, bottom, ..Default::default() }, sample: Default::default() });
            l
        };
        let web = want(Purpose::Web);
        let plain = go(&hd((1920, 1035), None), web);
        assert_eq!((made(&plain).size, plain.notes.as_slice()), ((1920, 1080), &[Note::Deinterlaced, Note::Aspect(1920, 1080)][..]));
        for bars in [(22, 23), (22, 22), (24, 20)] {
            let l = hd((1920, 1080), Some(bars));
            let d = go(&l, web);
            let f = made(&d).work.fx.clone().unwrap();
            assert!(made(&d).size == (1920, 1080) && f.contains(",crop=1920:103") && d.notes.iter().any(|n| matches!(n, Note::Trimmed(_)) && n.text().contains("16:9")), "{bars:?} {:?} {f} {:?}", made(&d).size, d.notes);
            assert_eq!(source_size(l.video.as_ref().unwrap(), AUTO), (1920, 1080));
        }
        let film = go(&hd((1920, 1080), Some((21, 21))), web);
        assert!(made(&film).size == (1916, 1036) && film.notes.iter().any(|n| n.text().contains("1.85:1")), "{:?} {:?}", made(&film).size, film.notes);
        let l = hd((1920, 1080), Some((22, 23)));
        let raw = decide(&l, &l.first_choice(), Fix { aspect: false, ..AUTO }, &web, AacEncoder::Ffmpeg);
        assert!(made(&raw).size.1 < 1040, "{:?}", made(&raw).size);
    }

    /// レターボックス: 削って、決まった比率に合わせる。大きさ・古い形式の帯・回して見せる映像も、削ったあとの絵で決める
    #[test]
    fn trims_the_letterbox() {
        use lemonteavideo_media::letterbox::{Bars, Letterbox};
        let boxed = |(left, right, top, bottom): (u32, u32, u32, u32)| {
            let mut l = file("mp4", "h264", (1920, 1080), 60, &["aac"], 60.0, 60.0);
            l.video.as_mut().unwrap().letterbox = Some(Letterbox { bars: Bars { left, right, top, bottom }, sample: Default::default() });
            l
        };
        let scope = boxed((0, 0, 138, 138));
        let fx = |d: &Decision| made(d).work.fx.clone().unwrap_or_default();
        // 映画の上下の帯。元の大きさのまま・小さくするとき
        let d = go(&scope, want(Purpose::Web));
        assert_eq!((made(&d).size, fx(&d).as_str()), ((1920, 804), "crop=1920:804:0:138"));
        assert!(d.notes.iter().any(|n| matches!(n, Note::Trimmed(_)) && n.text().contains("2.387:1")) && !made(&d).work.on_gpu(), "{:?}", d.notes);
        assert_eq!(made(&go(&scope, Want { web_size: Size::P720, ..want(Purpose::Web) })).size, (1280, 536));
        // そのままでよいはずの映像も、帯があれば作り直す。残すことにしたら、そのまま
        let any = want(Purpose::Any);
        assert_eq!(made(&go(&scope, any)).size, (1920, 804));
        let left = decide(&scope, &scope.first_choice(), Fix { letterbox: false, ..AUTO }, &any, AacEncoder::Ffmpeg);
        assert!(matches!(left.kind, Kind::Ready(_)) && left.notes.is_empty(), "{:?}", left.kind);
        // 映像を作り直さない用途では、残ると知らせる
        assert!(go(&scope, want(Purpose::Remux)).notes.contains(&Note::BandsLeft));
        // 動画サイトに投稿するとき・DVD プレーヤー向けの AVI (16 の倍数)
        let niconico = Want { site: sites::Options { site: sites::Site::Niconico, ..Default::default() }, ..want(Purpose::Site) };
        assert_eq!((made(&go(&scope, want(Purpose::Site))).size, made(&go(&scope, niconico)).size), ((1920, 804), (1280, 536)));
        assert_eq!(made(&go(&scope, Want { any_preset: Preset::Avi, ..any })).size, (688, 288));
        // 大きさの決まった H.261: 4:3 の左右の帯を削ってから収めるので、残る帯は上下に少しだけ
        let h261 = Want { purpose: Purpose::Custom, custom: Custom { container: format_of("avi"), video: VideoMode::Make(Codec::H261), ..Want::default().custom }, ..want(Purpose::Custom) };
        let d = go(&boxed((240, 240, 0, 0)), h261);
        let m = made(&d);
        assert!((m.size, m.work.frame) == ((352, 288), Some((1440, 1080))) && m.work.cpu(m.size, "yuv420p", None).starts_with("crop=1440:1080:240:0,") && m.work.cpu(m.size, "yuv420p", None).contains("scale=w=352:h=264:"), "{:?}", m.work);
        assert!(d.notes.contains(&Note::Bars));
        // 時計回りに回して見せる映像 (スマートフォンの縦撮り): ffmpeg は回してから掛けるので、範囲も回す
        // (左の帯が 200・右が 280。90 度では左が上に、270 度では右が上に来る)
        for (turn, size, crop, ratio) in [(90, (1080, 1440), "crop=1080:1440:0:200", "3:4"), (270, (1080, 1440), "crop=1080:1440:0:280", "3:4"), (180, (1440, 1080), "crop=1440:1080:280:0", "4:3")] {
            let mut l = boxed((200, 280, 0, 0));
            l.video.as_mut().unwrap().turn = turn;
            let d = go(&l, want(Purpose::Web));
            assert_eq!((made(&d).size, fx(&d).as_str()), (size, crop), "{turn}");
            assert!(d.notes.iter().any(|n| n.text().contains(ratio)), "{:?}", d.notes);
        }
        // インターレースのまま残すなら、上下の位置は 4 の倍数。画素が正方形でない DVD
        let mut dvd = boxed((0, 0, 58, 58));
        let v = dvd.video.as_mut().unwrap();
        (v.width, v.height, v.fps) = (720, 480, Rational::new(30000, 1001));
        v.scan = lemonteavideo_media::source_fx::Detection { tag: Some(lemonteavideo_core::Scan::Interlaced(Some(lemonteavideo_core::FieldOrder::Bff))), sample_aspect: Some(Rational::new(8, 9)), ..Default::default() };
        let c = trimmed(dvd.video.as_ref().unwrap(), Fix { deinterlace: false, ..AUTO }).unwrap().crop;
        assert!(c.y % 4 == 0 && c.height % 4 == 0, "{c:?}");
        let d = go(&dvd, want(Purpose::Web));
        assert!(fx(&d).starts_with("bwdif=") && fx(&d).contains(",crop=720:360:0:60"), "{}", fx(&d));
        assert!((made(&d).size.0 as f64 / made(&d).size.1 as f64 - 16.0 / 9.0).abs() < 0.02, "{:?}", made(&d).size);
        // 選べる解像度も、削ったあとの大きさから
        assert_eq!(source_size(boxed((240, 240, 0, 0)).video.as_ref().unwrap(), AUTO), (1440, 1080));
    }

    /// どこでも再生の WebM (VP8 + Vorbis): 2K まで・コマの数はそのまま。色は BT.601 に直す。はじめの値は MP4 のまま
    #[test]
    fn anywhere_vp8() {
        assert!(Want::default().any_preset == Preset::Mp4);
        let w = Want { any_preset: Preset::Vp8, ..want(Purpose::Any) };
        let args = |d: &Decision| made(d).args(&made(d).video_args(made(d).likely_encoder()).unwrap(), Decode::Cpu, None).join(" ");
        let d = go(&file("mov", "hevc", (7680, 4320), 60, &["pcm_s16le"], 60.0, 900.0), w);
        assert!((made(&d).codec, made(&d).size, made(&d).ext, made(&d).fps) == (Codec::Vp8, (1920, 1080), "webm", 60.0) && made(&d).likely_encoder() == Encoder::Cpu, "{:?}", made(&d));
        assert!(["-c:v libvpx -crf 8 -b:v 200M", "-c:a:0 libvorbis -q:a:0 9", "out_color_matrix=bt601", "colorspace=smpte170m"].iter().all(|x| args(&d).contains(x)), "{}", args(&d));
        // 合っていれば何もしない・写すだけ。音声が Opus なら、音声だけ作り直す
        let old = |ext, video, audio| go(&file(ext, video, (1280, 720), 30, &[audio], 60.0, 20.0), w);
        assert!(ready(&old("webm", "vp8", "vorbis")) && old("mkv", "vp8", "vorbis").kind == Kind::Copy && made(&old("webm", "h264", "vorbis")).codec == Codec::Vp8);
        let d = old("webm", "vp8", "opus");
        assert!(d.kind == Kind::Copy && d.plan.outputs[0].args.join(" ").contains("libvorbis"), "{:?}", d.plan.outputs[0].args);
        // 小さくして保存の VP8: 大きさはそのまま、音声は Opus
        let w = Want { web_preset: Preset::WebVp8, ..want(Purpose::Web) };
        let d = go(&file("mov", "hevc", (3840, 2160), 60, &["pcm_s16le"], 60.0, 900.0), w);
        assert!((made(&d).codec, made(&d).size, made(&d).ext, made(&d).cq) == (Codec::Vp8, (3840, 2160), "webm", 18) && args(&d).contains("-c:v libvpx -crf 18 -b:v 200M") && args(&d).contains("-c:a:0 libopus"), "{}", args(&d));
        assert!(ready(&go(&file("webm", "vp8", (1280, 720), 30, &["opus"], 60.0, 20.0), w)) && made(&go(&file("webm", "vp9", (1280, 720), 30, &["opus"], 60.0, 20.0), w)).codec == Codec::Vp8);
    }

    /// どこでも再生の MPG (MPEG-1 + MP2): 1990 年代の機器でも再生できるように、選んであった値にかかわらず 352x240 の枠・30 fps まで
    #[test]
    fn anywhere_mpg() {
        assert_eq!((Purpose::Any.presets(), Purpose::Web.presets(), Purpose::Custom.presets()), (&[Preset::Vp8, Preset::Mp4, Preset::Avi, Preset::Mpg][..], &[Preset::Webm, Preset::Vp9, Preset::WebVp8][..], &[][..]));
        let w = Want { any_preset: Preset::Mpg, ..want(Purpose::Any) };
        let l = file("mov", "hevc", (7680, 4320), 60, &["pcm_s16le"], 60.0, 900.0);
        let args = |d: &Decision| made(d).args(&made(d).video_args(made(d).likely_encoder()).unwrap(), Decode::Cpu, None).join(" ");
        let d = go(&l, w);
        assert!((made(&d).codec, made(&d).size, made(&d).ext, made(&d).fps) == (Codec::Mpeg1, (352, 198), "mpg", 30.0) && args(&d).contains("-c:a:0 mp2 -b:a:0 384k") && args(&d).contains("-maxrate 1856k -bufsize 327680") && args(&d).ends_with("-f mpeg {出力}"), "{}", args(&d));
        for (size, fps, out) in [(Size::Original, None, 30.0), (Size::P720, Some(Rational::integer(120)), 30.0), (Size::P240, Some(Rational::integer(24)), 24.0)] {
            let d = go(&l, Want { any_size: size, fps: [None, fps, None, None], ..w });
            assert!(made(&d).size == (352, 198) && made(&d).fps == out, "{size:?} {fps:?}: {:?} {}", made(&d).size, made(&d).fps);
        }
        // 縦横比・50 fps・小さい映像
        let shape = |w_h, fps| { let d = go(&file("mov", "h264", w_h, fps, &[], 60.0, 90.0), w); (made(&d).size, made(&d).fps) };
        assert_eq!((shape((640, 480), 50), shape((1080, 1920), 60), shape((320, 180), 24)), (((320, 240), 25.0), ((198, 352), 30.0), ((320, 180), 24.0)));
        assert!(Preset::Mpg.over((640, 480)) && !Preset::Mpg.over((352, 240)) && Preset::Mp4.over((3840, 2160)) && !Preset::Mp4.over((640, 480)));
        // 合っていれば何もしない・写すだけ。H.264 は作り直す
        let mpg = |ext, video, audio| file(ext, video, (352, 240), 30, &[audio], 60.0, 9.0);
        assert!(ready(&go(&mpg("mpg", "mpeg1video", "mp2"), w)) && go(&mpg("mkv", "mpeg1video", "mp2"), w).kind == Kind::Copy);
        let d = go(&mpg("mpg", "mpeg1video", "ac3"), w);
        assert!(d.kind == Kind::Copy && d.plan.outputs[0].args.iter().any(|a| a == "mp2") && made(&go(&mpg("mp4", "h264", "aac"), w)).codec == Codec::Mpeg1);
        // 音声だけのファイル・大きさを決める
        let song = Look { streams: vec![st(0, StreamKind::Audio, "flac")], seconds: 200.0, bytes: 30_000_000, ext: "flac".into(), video: None };
        assert_eq!((go(&song, w).plan.outputs[0].ext.as_str(), go(&song, want(Purpose::Any)).plan.outputs[0].ext.as_str()), ("mp2", "m4a"));
        let d = go(&l, Want { limits: [Some(4); 4], ..w });
        assert!(made(&d).size.1 < 240 && made(&d).cap.is_some(), "{:?}", made(&d).size);
    }

    /// 大きさを決める: 長いほど解像度を下げ、上限から計算したビットレートで頭打ちにする。どのカードでも、形式はそのカードのまま
    /// 大きさを決めるときは、そのまま入れる音声も、変換して大きくなる音声も数える
    #[test]
    fn limit_counts_the_sound() {
        let with = |mut l: Look, kbps: f64| {
            l.streams.iter_mut().filter(|s| s.kind == StreamKind::Audio).for_each(|s| s.kbps = kbps);
            l
        };
        let w = |p, mb| Want { purpose: p, limits: [Some(mb); 4], ..Default::default() };
        // カスタムのはじめの値 (音声「そのまま」): 音声が大きすぎれば圧縮し直す。小さければそのまま
        for (codec, kbps, secs, mb, copied) in [("aac", 320.0, 180.0, 10, false), ("ac3", 448.0, 7200.0, 700, false), ("aac", 0.0, 300.0, 10, false), ("aac", 128.0, 60.0, 100, true), ("aac", 60.0, 600.0, 10, true)] {
            let d = go(&with(file("mov", "hevc", (1920, 1080), 60, &[codec], secs, 3000.0), kbps), w(Purpose::Custom, mb));
            let (m, a) = (made(&d), d.plan.outputs[0].args.join(" "));
            let most = m.cap.unwrap().max_bps as f64 * (secs + 2.0) / 8.0 + if copied { kbps * 125.0 } else { m.audio_rate } * secs;
            assert!(most < mb as f64 * 1e6 && a.contains("-c:a:0 aac") != copied, "{codec} {kbps} kbps {secs} 秒 {mb} MB: {:.1} MB {a}", most / 1e6);
        }
        // 映像をそのまま写せても、音声の変換で上限を超えるなら作り直す
        let opus = with(file("mkv", "h264", (1280, 720), 30, &["opus"], 180.0, 9.5), 128.0);
        assert!(made(&go(&opus, w(Purpose::Any, 10))).cap.is_some());
        assert_eq!(go(&opus, w(Purpose::Any, 20)).kind, Kind::Copy);
    }

    /// 縮めたときの、ごくわずかに横長の印は「比率が違う」とみなさない。はっきり違えば直す
    #[test]
    fn nearly_square_pixels_are_left_alone() {
        let l = |a: Rational| {
            let mut l = file("mp4", "h264", (854, 480), 30, &["aac"], 60.0, 20.0);
            l.video.as_mut().unwrap().scan.sample_aspect = Some(a);
            l
        };
        assert!(ready(&go(&l(Rational::new(1280, 1281)), want(Purpose::Any))) && ready(&go(&l(Rational::new(640, 639)), want(Purpose::Any))));
        assert_eq!(made(&go(&l(Rational::new(8, 9)), want(Purpose::Any))).size, (854, 540));
    }

    /// 動画サイト向けで映像を写すときも、可逆の音声は、サイトの決まりのとおり PCM に
    #[test]
    fn lossless_sound_stays_lossless_for_sites() {
        let mut w = want(Purpose::Site);
        w.site.site = sites::Site::YouTube;
        for a in ["flac", "alac", "pcm_s16be"] {
            let d = go(&file("mkv", "h264", (1920, 1080), 60, &[a], 60.0, 100.0), w);
            assert!(d.kind == Kind::Copy && d.plan.outputs[0].args.iter().any(|x| x.starts_with("pcm_")), "{a}: {:?}", d.plan.outputs);
        }
    }

    /// 復号の部品がない音声は、写せる所には写し、変換が要る所では外す。作り直すときも、読める音声を選ぶ
    #[test]
    fn unreadable_sound_is_left_out() {
        let mut l = file("mov", "hevc", (1920, 1080), 60, &["apple_apac", "aac"], 60.0, 100.0);
        l.streams[1].unreadable = true;
        assert_eq!(l.first_choice(), [true, false, true]);
        let to = |ext: &str| {
            let d = go(&l, Want { container: format_of(ext), ..want(Purpose::Remux) });
            assert_eq!(d.kind, Kind::Copy, "{ext}");
            d.plan.streams[1].1.clone()
        };
        assert!(matches!(to("mp4"), Action::Drop(_)) && matches!(to("mov"), Action::Drop(_) | Action::Copy));
        let d = decide(&l, &[true; 3], AUTO, &want(Purpose::Any), AacEncoder::Ffmpeg);
        assert!(!d.plan.outputs[0].args.contains(&"0:1".to_string()), "{:?}", d.plan.outputs);
    }

    /// 3D の動画を MPEG-2 の MKV にするとき: 左右・上下のメタデータは、コンテナだけに残す。CoreAudio AAC を使うと、途中の MOV でコンテナのものが
    /// 消えるので、映像の中のものを残す
    #[test]
    fn stereo_marks_are_kept_somewhere() {
        let mut l = file("mkv", "h264", (1920, 1080), 24, &["dts"], 60.0, 100.0);
        l.video.as_mut().unwrap().stereo = true;
        let w = Want { custom: Custom { container: VIDEO_FORMATS.iter().position(|f| f.ext == "mkv").unwrap(), video: VideoMode::Make(Codec::H262), audio: AudioMode::Convert(AudioFormat::Aac), ..Want::default().custom }, ..want(Purpose::Custom) };
        for (aac, inside) in [(AacEncoder::Ffmpeg, false), (AacEncoder::CoreAudio, true)] {
            let a = decide(&l, &l.first_choice(), AUTO, &w, aac).plan.outputs[0].args.clone();
            assert_eq!(!a.contains(&"-bsf:v".to_string()), inside, "{a:?}");
        }
        l.video.as_mut().unwrap().stereo = false;
        assert!(!go(&l, w).plan.outputs[0].args.contains(&"-bsf:v".to_string()));
    }

    /// Kvazaar の大きさ (8 の倍数) は、ほかの直しと同じ 1 つの -vf で合わせる。2 つ書くと、ffmpeg は後ろの 1 つしか使わない
    #[test]
    fn kvazaar_gets_a_size_it_can_open() {
        let mut l = file("avi", "dvvideo", (720, 486), 30, &[], 60.0, 200.0);
        l.video.as_mut().unwrap().scan.tag = Some(Scan::Interlaced(Some(lemonteavideo_core::FieldOrder::Bff)));
        let w = Want { custom: Custom { video: VideoMode::Raw("libkvazaar"), ..Want::default().custom }, ..want(Purpose::Custom) };
        let d = go(&l, w);
        let a = &d.plan.outputs[0].args;
        let vf: Vec<&String> = a.iter().enumerate().filter(|(i, _)| *i > 0 && a[i - 1] == "-vf").map(|(_, x)| x).collect();
        assert!(vf.len() == 1 && vf[0].contains("bwdif=") && vf[0].contains("scale=w=720:h=488:") && vf[0].ends_with("setsar=1"), "{a:?}");
        assert_eq!(d.kind, Kind::Raw("libkvazaar", (720, 488)));
        // ほかのエンコーダーの大きさは、そのまま
        let w = Want { custom: Custom { video: VideoMode::Raw("libopenh264"), ..w.custom }, ..w };
        assert_eq!(go(&l, w).kind, Kind::Raw("libopenh264", (720, 486)));
    }

    /// 切り抜きの印のある入れ物: 決めた大きさのとおりに読む指定を、入力の前に付ける
    #[test]
    fn crop_marks_are_not_applied_twice() {
        let mut l = file("mkv", "hevc", (1920, 1080), 60, &["aac"], 60.0, 100.0);
        l.video.as_mut().unwrap().crop_mark = true;
        let raw = Want { custom: Custom { video: VideoMode::Raw("libopenh264"), ..Want::default().custom }, ..want(Purpose::Custom) };
        for w in [want(Purpose::Any), want(Purpose::Web), raw] {
            let a = go(&l, w).plan.outputs[0].args.clone();
            let i = a.iter().position(|x| x == "-i").unwrap();
            assert_eq!(a[i - 2..i], ["-apply_cropping", "codec"], "{a:?}");
        }
    }

    #[test]
    fn limit() {
        let w = |p, mb| Want { purpose: p, limits: [Some(mb); 4], ..Default::default() };
        let long = |secs: f64| file("mov", "hevc", (3840, 2160), 60, &["aac"], secs, 3000.0);
        let shapes = |p| [10.0, 60.0, 180.0, 600.0, 3600.0].map(|s| made(&go(&long(s), w(p, 100))).clone()).map(|m| (m.size.1, m.fps as u32));
        // H.265・AV1 は、H.264 より高い解像度を保てる。legacy は 2K まで
        assert_eq!(shapes(Purpose::Custom), [(2160, 60), (2160, 60), (1440, 60), (720, 60), (360, 30)]);
        assert_eq!(shapes(Purpose::Web), [(2160, 60), (2160, 60), (1440, 60), (720, 60), (360, 30)]);
        assert_eq!(shapes(Purpose::Any), [(1080, 60), (1080, 60), (720, 60), (720, 60), (240, 30)]);
        // 選んだ解像度・コマの数より大きくはしない
        let d = go(&long(60.0), Want { web_size: Size::P480, fps: [None, None, Some(Rational::integer(30)), None], ..w(Purpose::Web, 100) });
        assert_eq!((made(&d).size, made(&d).fps), ((854, 480), 30.0));
        // 8K も、余裕があればそのまま
        assert_eq!(made(&go(&file("mov", "hevc", (7680, 4320), 60, &[], 60.0, 7900.0), w(Purpose::Web, 1000))).size, (7680, 4320));
        for (p, codec, enc, spare) in [(Purpose::Any, Codec::H264, "h264_nvenc", Some("libopenh264")), (Purpose::Web, Codec::Av1, "av1_nvenc", None), (Purpose::Custom, Codec::Hevc, "hevc_nvenc", Some("libkvazaar"))] {
            for (secs, mb) in [(25.0, 10), (180.0, 100), (600.0, 50), (3600.0, 500)] {
                let d = go(&long(secs), w(p, mb));
                let m = made(&d);
                let c = m.cap.unwrap();
                // 映像 (最大ビットレート × (長さ + バッファー 2 秒)) と音声を足しても、上限に収まる
                let most = c.max_bps as f64 * (secs + 2.0) / 8.0 + m.audio_rate * secs;
                assert!(m.codec == codec && most < mb as f64 * 1e6 && most > mb as f64 * 0.85e6, "{secs} 秒 {mb} MB: {:.1} MB", most / 1e6);
                let a = m.video_args(Encoder::Nvenc).unwrap().join(" ");
                assert!(a.contains(enc) && a.contains("-rc vbr -cq") && a.contains("-maxrate") && a.contains("-bufsize") && !a.contains("multipass") && !a.contains("constqp"), "{a}");
                assert_eq!(a.contains("-tag:v hvc1"), codec == Codec::Hevc);
                assert_eq!(m.video_args(Encoder::Spare).map(|a| a[1].clone()).as_deref(), spare);
                assert!(m.video_args(Encoder::Qsv).unwrap().join(" ").contains("-b:v"));
                // Kvazaar だけ、8 の倍数の大きさに
                let k = m.for_encoder(Encoder::Spare).size;
                assert!(if codec == Codec::Hevc { k.0 % 8 == 0 && k.1 % 8 == 0 && k.0.abs_diff(m.size.0) <= 4 && k.1.abs_diff(m.size.1) <= 4 } else { k == m.size });
            }
        }
        // 合った形式で、収まっていれば何もしない。大きければ作り直す
        let webm = |mb| file("webm", "vp9", (1920, 1080), 30, &["opus"], 60.0, mb);
        assert!(ready(&go(&webm(9.0), w(Purpose::Web, 10))) && made(&go(&webm(30.0), w(Purpose::Web, 10))).cap.is_some());
        assert_eq!(go(&long(36000.0), w(Purpose::Web, 10)).kind, Kind::Refused);
        // 作ったものが超えたら下げる
        let mut m = made(&go(&long(60.0), w(Purpose::Custom, 50))).clone();
        let before = m.cap.unwrap().max_bps;
        let size = m.size;
        m.shrink(60_000_000);
        assert!(m.cap.unwrap().max_bps < before * 85 / 100 && m.size == size);
        // 大きく超えたら、解像度も
        m.shrink(100_000_000);
        assert!(m.size.0 < size.0 * 7 / 10 && m.size.1 % 2 == 0, "{:?}", m.size);
    }

    /// カスタム: 選んだコンテナ・コーデックで作る。はじめの値は MP4 の H.265
    #[test]
    fn custom() {
        let c = |ext: &str, video, audio| Want { custom: Custom { container: format_of(ext), video, audio, size: Size::Original, video_args: None, audio_args: None }, ..want(Purpose::Custom) };
        let hevc = VideoMode::Make(Codec::Hevc);
        let l = file("mov", "h264", (7680, 4320), 60, &["pcm_s16le", "aac"], 60.0, 900.0);
        let all = |m: &Make| m.args(&m.video_args(Encoder::Nvenc).unwrap(), Decode::Cpu, None).join(" ");
        // はじめの値
        let d = go(&l, want(Purpose::Custom));
        let m = made(&d);
        assert_eq!((m.codec, m.ext, m.size, m.cq), (Codec::Hevc, "mp4", (7680, 4320), HEVC_CQ));
        let a = all(m);
        // MP4 に入れられない PCM は AAC に。映像の指定は、全部を写す指定より後ろ
        assert!(a.contains("-map 0:0 -map 0:1 -c copy") && a.contains("-c:a:0 aac") && a.find("-c copy").unwrap() < a.find("-c:v hevc_nvenc").unwrap() && a.contains("-tag:v hvc1") && a.ends_with("-movflags +faststart {出力}"), "{a}");
        // MOV なら PCM のまま。MKV の FLAC、WebM の AV1
        assert!(!all(made(&go(&l, c("mov", hevc, AudioMode::Keep)))).contains("-c:a:0"));
        assert!(all(made(&go(&l, c("mkv", VideoMode::Make(Codec::Av1), AudioMode::Convert(AudioFormat::Flac))))).contains("-c:a:0 flac"));
        // コンテナに入れられないコーデックを選んであったら、入れられるものに (WebM は AV1、WMV は WMV、MPG は H.262、AVI は H.263)
        const ALL: [&str; 7] = ["mp4", "mov", "mkv", "webm", "wmv", "mpg", "avi"];
        assert_eq!(VIDEO_FORMATS.iter().map(|f| f.ext).collect::<Vec<_>>(), ALL);
        assert_eq!(ALL.map(|e| c(e, hevc, AudioMode::Keep).custom.fitting().id()), ["hevc", "hevc", "hevc", "av1", "wmv3", "mpeg2video", "h263"]);
        assert_eq!(made(&go(&l, c("webm", hevc, AudioMode::Keep))).codec, Codec::Av1);
        // 一覧は、そのまま → 入れない → 見出しの順
        assert_eq!(VideoMode::ALL.map(|v| v.id()), ["copy", "none", "av1", "vp9", "vp8", "vvc", "hevc", "h264", "h263", "mpeg2video", "h261", "vc1", "wmv3", "mpeg4", "svq1", "mpeg1video", "cinepak"]);
        assert_eq!([Codec::H262, Codec::H264, Codec::Hevc, Codec::Vvc].map(Codec::label), ["H.262/MPEG-2", "H.264/AVC", "H.265/HEVC", "H.266/VVC"]);
        let mut groups: Vec<_> = Codec::ALL.iter().map(|c| c.group()).collect();
        groups.dedup();
        assert!(groups == crate::plan::Group::ORDER);
        // H.264 は 4K まで (legacy の 2K の制限は掛けない)
        let d = go(&l, c("mp4", VideoMode::Make(Codec::H264), AudioMode::Remove));
        assert!(made(&d).size == (3840, 2160) && d.notes == [Note::Most(Codec::H264, "4K")] && !all(made(&d)).contains("0:1"));
        // 同じ形式なら写す。コンテナも同じなら要らない
        let h = file("mkv", "hevc", (1920, 1080), 60, &["aac"], 60.0, 90.0);
        assert!(go(&h, want(Purpose::Custom)).kind == Kind::Copy && ready(&go(&h, c("mkv", hevc, AudioMode::Keep))));
        // 映像をそのまま・入れない (1.0.0 と同じ)
        let d = go(&l, c("mkv", VideoMode::Keep, AudioMode::Keep));
        assert_eq!(d.plan, plan::plan(&l.streams, &[], Target::Video { format: format_of("mkv"), video: true, audio: AudioMode::Keep }, AacEncoder::Ffmpeg));
        let d = go(&l, c("mkv", VideoMode::Remove, AudioMode::Keep));
        assert!(d.kind == Kind::Copy && !d.plan.outputs[0].args.contains(&"0:0".to_string()) && d.plan.outputs[0].ext == "mkv");
        // HDR は、H.265・AV1 ならそのまま、H.264 は SDR に
        let mut p = file("mov", "prores", (1920, 1080), 60, &[], 60.0, 900.0);
        (p.video.as_mut().unwrap().pix_fmt, p.video.as_mut().unwrap().color) = ("yuv422p10le".into(), Some(ColorSpace::Bt2020Pq));
        let x = |v| made(&go(&p, c("mp4", v, AudioMode::Keep))).clone();
        assert!(x(hevc).deep && x(hevc).work.tone.is_none() && !x(VideoMode::Make(Codec::H264)).deep && x(VideoMode::Make(Codec::H264)).work.tone.is_some());
        // --- ほかの形式
        let make = |l: &Look, ext: &str, codec| go(l, c(ext, VideoMode::Make(codec), AudioMode::Keep));
        // 入れられるコンテナ
        let fits = |codec| ALL.into_iter().filter(|e| VideoMode::Make(codec).fits(format_of(e))).collect::<Vec<_>>().join(" ");
        assert_eq!([Codec::Vvc, Codec::Vp9, Codec::Vp8, Codec::H263, Codec::Wmv, Codec::Vc1].map(fits), ["mp4 mkv", "mp4 mkv webm", "mkv webm", "mov mkv avi", "mkv wmv", "mkv wmv"]);
        assert_eq!([Codec::H262, Codec::Mpeg1, Codec::H261, Codec::Sorenson, Codec::Cinepak, Codec::Mpeg4].map(fits), ["mkv mpg", "mkv mpg", "mov mkv avi", "mov mkv", "mov mkv avi", "mp4 mov mkv avi"]);
        // H.266 は 10 ビットで、はじめのコマから。8K にはメモリの知らせ
        let d = make(&l, "mp4", Codec::Vvc);
        let args = |m: &Make| m.args(&m.video_args(m.likely_encoder()).unwrap(), Decode::Cpu, None).join(" ");
        assert!(made(&d).deep && d.notes.contains(&Note::Heavy) && args(made(&d)).contains("format=yuv420p10le") && args(made(&d)).contains("-c:v libvvenc -preset faster -qp 20 -vvenc-params poc0idr=1:refreshsec=4:ifp=1"), "{}", args(made(&d)));
        assert!(args(made(&make(&l, "webm", Codec::Vp9))).contains("-c:v libvpx-vp9 -crf 15 -b:v 0"));
        // H.263 は 2K までの、4 の倍数。縦長でも、高さは 1152 まで
        let sized = |w, h| {
            let d = make(&file("mov", "h264", (w, h), 60, &[], 60.0, 90.0), "avi", Codec::H263);
            (made(&d).size, d.notes.clone())
        };
        let most = vec![Note::Most(Codec::H263, "2K")];
        assert_eq!((sized(7680, 4320), sized(1080, 1920), sized(854, 480), sized(1366, 768)), (((1920, 1080), most.clone()), ((608, 1080), most), ((852, 480), vec![]), ((1364, 768), vec![])));
        let d = make(&l, "avi", Codec::H263);
        assert!(args(made(&d)).contains("-c:v h263p -q:v 3") && made(&d).work.to == ColorSpace::Bt709, "{}", args(made(&d)));
        assert!(args(made(&go(&l, c("avi", VideoMode::Make(Codec::H263), AudioMode::Convert(AudioFormat::Mp3))))).contains("-c:a:0 libmp3lame"));
        // WMV・VC-1 は OS のエンコーダーで。なければ、WMV だけ ffmpeg で
        let d = make(&l, "wmv", Codec::Wmv);
        assert!(args(made(&d)).contains("-c:v wmv3_mf -rate_control quality -quality 95 -r 60/1") && args(made(&d)).contains("wmav2"), "{}", args(made(&d)));
        assert!(made(&d).video_args(Encoder::Spare).unwrap().join(" ").starts_with("-c:v wmv2 -q:v 3") && made(&make(&l, "wmv", Codec::Vc1)).video_args(Encoder::Spare).is_none());
        // 前の版の WMV も、そのまま写す
        assert!(ready(&make(&file("wmv", "wmv2", (640, 480), 30, &["wmav2"], 60.0, 9.0), "wmv", Codec::Wmv)));
        // 色の印を書けない入れ物の形式は、小さければ BT.601 に (画素の値も)
        let small = go(&l, Want { custom: Custom { container: format_of("avi"), video: VideoMode::Make(Codec::H263), audio: AudioMode::Remove, size: Size::P480, video_args: None, audio_args: None }, ..want(Purpose::Custom) });
        let a = args(made(&small));
        assert!(made(&small).size == (852, 480) && a.contains("in_color_matrix=bt709:out_color_matrix=bt601") && a.contains("setparams=range=tv:color_primaries=bt709:color_trc=bt709:colorspace=smpte170m") && a.contains("-colorspace smpte170m"), "{a}");
        // H.262 (MPEG-2): 規格の段階ごとの最大ビットレートとバッファーで、MPG は MPEG-2 の形に。音声は MP2
        let d = make(&l, "mpg", Codec::H262);
        let a = args(made(&d));
        assert!(made(&d).size == (1920, 1080) && d.notes.contains(&Note::Most(Codec::H262, "2K")) && a.contains("-c:v mpeg2video -b:v 80000k -maxrate 80000k -bufsize 9781248 -qmin 3 -bf 2 -g 30") && a.contains("-c:a:0 mp2 -b:a:0 384k") && a.ends_with("-f vob {出力}") && a.matches("-f vob").count() == 1, "{a}");
        let dvd = go(&l, Want { custom: Custom { container: format_of("mpg"), video: VideoMode::Make(Codec::H262), audio: AudioMode::Keep, size: Size::P480, video_args: None, audio_args: None }, ..want(Purpose::Custom) });
        assert!(args(made(&dvd)).contains("-maxrate 60000k -bufsize 7340032") && made(&dvd).size == (854, 480), "{}", args(made(&dvd)));
        // MPEG-4: AVI では、古い機器の知っている印を付ける
        let a = args(made(&make(&l, "avi", Codec::Mpeg4)));
        assert!(a.contains("-c:v mpeg4 -q:v 3 -g 250 -mbd rd -trellis 1 -tag:v XVID") && !args(made(&make(&l, "mp4", Codec::Mpeg4))).contains("-tag:v"), "{a}");
        // MPEG-1 は、MPEG-1 の形の MPG に
        let a = args(made(&make(&l, "mpg", Codec::Mpeg1)));
        assert!(a.contains("-c:v mpeg1video -b:v 80000k") && a.ends_with("-f mpeg {出力}"), "{a}");
        // コマの数は決まった 8 つ: ほぼ同じ数・くり返し・間引き・足りる、いちばん少ない数
        let rates = |c: Codec, list: &[(i64, i64)]| list.iter().map(|(n, d)| c.rate(Rational::new(*n, *d)).to_string()).collect::<Vec<_>>().join(" ");
        assert_eq!(rates(Codec::H262, &[(60, 1), (60000, 1001), (24000, 1001), (2987, 100), (15, 1), (12, 1), (120, 1), (120000, 1001), (48, 1), (100, 1), (90, 1), (144, 1), (240, 1), (40, 1)]), rates(Codec::Av1, &[(60, 1), (60000, 1001), (24000, 1001), (30000, 1001), (30, 1), (24, 1), (60, 1), (60000, 1001), (24, 1), (50, 1), (30, 1), (60, 1), (60, 1), (50, 1)]));
        assert_eq!(rates(Codec::H261, &[(60, 1), (60000, 1001), (50, 1), (24, 1), (30, 1), (120, 1), (15, 1)]), rates(Codec::Av1, &[(30, 1), (30000, 1001), (25, 1), (24, 1), (30, 1), (30, 1), (15, 1)]));
        assert_eq!(Codec::H262.rate(Rational::integer(0)), Rational::integer(0));
        let d = make(&file("mov", "h264", (1920, 1080), 120, &[], 60.0, 90.0), "mpg", Codec::H262);
        assert!(made(&d).fps == 60.0 && d.notes == [Note::Rate(Codec::H262, Rational::integer(120), Rational::integer(60))] && args(made(&d)).contains("fps=60/1"));
        // H.261: 352x288 の 30 fps に、黒い帯を付けて収める。240 を選ぶと 176x144
        let h261 = |w, h, size| go(&file("mov", "h264", (w, h), 60, &[], 60.0, 90.0), Want { custom: Custom { container: format_of("avi"), video: VideoMode::Make(Codec::H261), audio: AudioMode::Keep, size, video_args: None, audio_args: None }, ..want(Purpose::Custom) });
        let d = h261(1920, 1080, Size::Original);
        let a = args(made(&d));
        assert!(made(&d).size == (352, 288) && made(&d).fps == 30.0 && a.contains("fps=30/1,scale=w=352:h=198") && a.contains("format=yuv420p,pad=352:288:(ow-iw)/2:(oh-ih)/2,setsar=1") && a.contains("-c:v h261 -q:v 3"), "{a}");
        assert!(d.notes == [Note::Rate(Codec::H261, Rational::integer(60), Rational::integer(30)), Note::Most(Codec::H261, "352x288"), Note::Bars], "{:?}", d.notes);
        assert!(made(&h261(1920, 1080, Size::P240)).size == (176, 144) && args(made(&h261(1080, 1920, Size::Original))).contains("scale=w=162:h=288") && !args(made(&h261(352, 288, Size::Original))).contains("pad="));
        // Cinepak・Sorenson Video: 大きさは決められない (設定してあっても使わない)
        let w = Want { limits: [Some(10); 4], custom: Custom { container: format_of("mov"), video: VideoMode::Make(Codec::Cinepak), audio: AudioMode::Keep, size: Size::P480, video_args: None, audio_args: None }, ..want(Purpose::Custom) };
        assert!(w.clone().limit_mut().is_none() && made(&go(&l, w)).cap.is_none() && made(&go(&l, w)).size == (852, 480) && args(made(&go(&l, w))).contains("-c:v cinepak -q:v 3 -g 30"));
        // MP2: いちばん高いビットレートは、チャンネルの数で決まる。サンプリング周波数は、MPEG-1 で使える 3 つに
        let mp2 = |channels, rate| plan::audio_args(AudioFormat::Mp2, AacEncoder::Ffmpeg, 0, &StreamInfo { channels, sample_rate: rate, ..Default::default() }).join(" ");
        assert_eq!([mp2(2, 48000), mp2(1, 48000), mp2(2, 22050), mp2(2, 96000), mp2(2, 0)].map(|a| a.replace("-c:a:0 mp2 -b:a:0 ", "")), ["384k", "192k", "384k -ar:a:0 44100", "384k -ar:a:0 48000", "384k"]);
        // どれも GPU では作らない
        assert!(Codec::ALL.iter().filter(|c| c.on_cpu()).all(|x| [Encoder::Nvenc, Encoder::Amf, Encoder::Qsv].iter().all(|e| made(&make(&l, "mkv", *x)).video_args(*e).is_none())));
        // 大きさを決める: 平均ビットレートで。無圧縮の音声は、そのコンテナの圧縮する形式に
        for (codec, ext, rate, sound) in [(Codec::Vvc, "mp4", "-preset faster -b:v", "aac"), (Codec::Vp9, "webm", "-crf 15 -b:v", "libopus"), (Codec::Vp8, "webm", "-crf 8 -b:v", "libopus"), (Codec::H263, "avi", "-maxrate", "libmp3lame"), (Codec::H262, "mpg", "-maxrate", "mp2"), (Codec::H261, "avi", "-maxrate", "libmp3lame"), (Codec::Mpeg4, "mp4", "-maxrate", "aac"), (Codec::Wmv, "wmv", "-rate_control cbr -b:v", "wmav2"), (Codec::Vc1, "mkv", "-rate_control cbr -b:v", "aac")] {
            let d = go(&file("mov", "hevc", (3840, 2160), 60, &["pcm_s16le"], 180.0, 3000.0), Want { limits: [Some(100); 4], ..c(ext, VideoMode::Make(codec), AudioMode::Keep) });
            let (m, a) = (made(&d), args(made(&d)));
            assert!(a.contains(rate) && a.contains(&format!("-c:a:0 {sound}")) && !a.contains("-quality"), "{a}");
            println!("{codec:?} 180 秒 100 MB: {:?} {} fps {} kbps", m.size, m.fps, m.cap.unwrap().target_bps / 1000);
            assert!(m.size.0 % codec.grid() == 0 && m.size.1 % codec.grid() == 0 && m.audio_rate < 100e6 / 180.0 * 0.13, "{:?} {}", m.size, m.audio_rate);
        }
        // 字幕は、選べば入る
        let mut s = file("mkv", "h264", (1920, 1080), 60, &["aac"], 60.0, 90.0);
        s.streams.push(st(2, StreamKind::Subtitle, "subrip"));
        let d = |keep: bool| decide(&s, &[true, true, keep], AUTO, &c("mkv", hevc, AudioMode::Keep), AacEncoder::Ffmpeg);
        assert!(all(made(&d(true))).contains("-map 0:2") && made(&d(true)).subtitles && !all(made(&d(false))).contains("-map 0:2"));
        // 大きさを決めるときの無圧縮・可逆の音声は、収まる AAC に
        let d = go(&file("mov", "h264", (1920, 1080), 60, &["pcm_s16le"], 60.0, 900.0), Want { limits: [Some(10); 4], ..c("mov", hevc, AudioMode::Keep) });
        assert!(all(made(&d)).contains("-c:a:0 aac -b:a:0 128k") && d.notes.contains(&Note::SoundRate("AAC", 128)), "{:?} {}", d.notes, all(made(&d)));
        // 余裕があれば、可逆のまま
        let d = go(&file("mov", "h264", (1920, 1080), 60, &["pcm_s16le"], 60.0, 900.0), Want { limits: [Some(500); 4], ..c("mkv", hevc, AudioMode::Convert(AudioFormat::Flac)) });
        assert!(all(made(&d)).contains("-c:a:0 flac") && d.notes.is_empty());
        // 音声だけのファイル
        let song = Look { streams: vec![st(0, StreamKind::Audio, "flac")], seconds: 60.0, bytes: 9_000_000, ext: "flac".into(), video: None };
        assert_eq!(go(&song, c("mp4", hevc, AudioMode::Convert(AudioFormat::Mp3))).plan.outputs[0].ext, "mp3");
    }

    /// 動画サイト: 上限に合うものは「そのまま投稿できる」。超えるものは、書き出しと同じ表で合わせる。長すぎれば断る
    #[test]
    fn site() {
        use sites::{Account, Options, Site};
        let w = |site, account| Want { purpose: Purpose::Site, site: Options { site, account, ..Default::default() }, ..Default::default() };
        let big = file("mov", "hevc", (7680, 4320), 60, &["pcm_s16le"], 120.0, 7900.0);
        assert!(ready(&go(&big, w(Site::YouTube, Account::Free))));
        let d = go(&big, w(Site::Niconico, Account::Free));
        let m = made(&d);
        assert_eq!((m.size, m.ext, m.limit(), d.plan.outputs[0].suffix.as_str()), ((1280, 720), "mov", Some(6_000_000_000), "_niconico"));
        let a = m.args(&m.video_args(Encoder::Nvenc).unwrap(), Decode::Cuda, None).join(" ");
        assert!(a.contains("hevc_nvenc -preset p5") && a.contains("-maxrate") && a.contains("-c:a pcm_s16le") && a.contains("-write_tmcd 0"), "{a}");
        assert_eq!(made(&go(&big, w(Site::Niconico, Account::Premium))).size, (1920, 1080));
        // 長さ・大きさの上限
        let d = go(&file("mov", "hevc", (1280, 720), 60, &["aac"], 200.0, 50.0), w(Site::X, Account::Free));
        assert!(d.plan.refused.as_deref().is_some_and(|r| r.contains("2 分 20 秒") && r.contains("この動画は")), "{:?}", d.plan.refused);
        // 映像は合っていて、入れ物や音声だけが違えば、映像は写す
        let d = go(&file("mkv", "h264", (1280, 720), 60, &["opus"], 60.0, 50.0), w(Site::Niconico, Account::Free));
        assert!(d.kind == Kind::Copy && d.plan.outputs[0].ext == "mov" && d.plan.outputs[0].suffix == "_niconico" && d.plan.outputs[0].args.iter().any(|a| a == "aac"));
        assert!(ready(&go(&file("mkv", "h264", (1280, 720), 60, &["opus"], 60.0, 50.0), w(Site::YouTube, Account::Free))));
        // HDR を出せるのは 1 つだけ
        let mut l = file("mov", "hevc", (1280, 720), 60, &["aac"], 60.0, 50.0);
        (l.video.as_mut().unwrap().pix_fmt, l.video.as_mut().unwrap().color) = ("yuv420p10le".into(), Some(ColorSpace::Bt2020Hlg));
        assert!(ready(&go(&l, w(Site::YouTube, Account::Free))));
        let d = go(&l, w(Site::X, Account::Free));
        assert!(made(&d).work.tone == Some(Trc::Hlg) && d.notes.contains(&Note::FromHdr) && !made(&d).deep);
        // 別の音声を選んだ: そのままでは 1 本目が鳴るので、選んだ音声だけにして写す
        let two = file("mov", "hevc", (1920, 1080), 60, &["aac", "aac"], 60.0, 50.0);
        assert!(ready(&go(&two, w(Site::YouTube, Account::Free))) && decide(&two, &[true, false, true], AUTO, &w(Site::YouTube, Account::Free), AacEncoder::Ffmpeg).kind == Kind::Copy);
        // 音声を入れない
        let d = go(&big, Want { no_audio: true, ..w(Site::YouTube, Account::Free) });
        assert!(d.kind == Kind::Copy && !d.plan.outputs[0].args.contains(&"0:1".to_string()));
        assert_eq!(go(&Look { streams: vec![st(0, StreamKind::Audio, "aac")], ..Default::default() }, w(Site::X, Account::Free)).kind, Kind::Refused);
    }

    /// インターレース解除と比率の反映: 自動なら直して作り直す。直さないなら、縞が残ると知らせる。形式だけ変えるときは直さない
    #[test]
    fn old_video() {
        let mut l = file("m2ts", "h264", (1440, 1080), 30, &["ac3"], 600.0, 1800.0);
        let v = l.video.as_mut().unwrap();
        (v.fps, v.scan.tag, v.scan.sample_aspect) = (Rational::new(30000, 1001), Some(Scan::Interlaced(Some(lemonteavideo_core::FieldOrder::Tff))), Some(Rational::new(4, 3)));
        let d = go(&l, want(Purpose::Any));
        let m = made(&d);
        assert_eq!((m.size, (m.fps * 1000.0) as u32), ((1920, 1080), 59940));
        assert!(d.notes == [Note::Deinterlaced, Note::Aspect(1920, 1080)], "{:?}", d.notes);
        // 選んだ大きさより小さいインターレースの素材は、元の走査線の数で呼ぶ
        assert_eq!((Note::SmallSource(720, 480, true).text().as_str(), Note::SmallSource(1280, 720, false).text().as_str()), ("元が 480i なので、大きさは変えません", "元が 720 なので、大きさは変えません"));
        let f = m.args(&[], Decode::Cpu, None).join(" ");
        assert!(f.contains("bwdif=mode=send_field:parity=tff") && f.contains("scale=w=1920:h=1080") && f.contains("setsar=1"), "{f}");
        assert!(!m.decodes(Encoder::Nvenc).contains(&Decode::Cuda));
        // 幅か高さが奇数なら、どのエンコーダーでも CPU で読む
        for (size, gpu) in [((1440, 1080), true), ((1441, 1080), false), ((1440, 1081), false)] {
            let m = Make { work: Work { source: size, ..m.work.clone() }, ..m.clone() };
            assert!([Encoder::Nvenc, Encoder::Amf].iter().all(|e| (m.decodes(*e) != [Decode::Cpu]) == gpu), "{size:?}");
        }
        // 直さない: 大きさも形式も合っているので、そのまま写す
        let keep = l.first_choice();
        let d = decide(&l, &keep, Fix { deinterlace: false, aspect: false, letterbox: true }, &want(Purpose::Any), AacEncoder::Ffmpeg);
        assert!(d.kind == Kind::Copy && d.notes == [Note::StripesLeft]);
        // 比率だけ
        let d = decide(&l, &keep, Fix { deinterlace: false, aspect: true, letterbox: true }, &want(Purpose::Any), AacEncoder::Ffmpeg);
        assert!(made(&d).size == (1920, 1080) && made(&d).work.fx.is_none() && d.notes.contains(&Note::StripesLeft));
        // 比率を直さないなら、横長の印を残したまま縮める
        let d = decide(&l, &keep, Fix { deinterlace: true, aspect: false, letterbox: true }, &want(Purpose::Any), AacEncoder::Ffmpeg);
        assert!(made(&d).size == (1440, 1080) && !made(&d).args(&[], Decode::Cpu, None).join(" ").contains("setsar"));
        assert_eq!(go(&l, Want { container: format_of("mkv"), ..want(Purpose::Remux) }).kind, Kind::Copy);
    }

    /// 回して見せる動画・フルレンジ・BT.601・HDR は、CPU のフィルターで直す
    #[test]
    fn color_and_turn() {
        let mut l = file("mov", "hevc", (3840, 2160), 60, &["aac"], 60.0, 300.0);
        l.video.as_mut().unwrap().turn = 90;
        let m = made(&go(&l, want(Purpose::Any))).clone();
        assert!(m.size == (1080, 1920) && !m.decodes(Encoder::Nvenc).contains(&Decode::Cuda));
        let v = l.video.as_mut().unwrap();
        (v.turn, v.full_range) = (0, true);
        assert!(made(&go(&l, want(Purpose::Any))).work.cpu((1920, 1080), "yuv420p", None).contains("in_range=full:out_range=limited"));
        let v = l.video.as_mut().unwrap();
        (v.full_range, v.color, v.pix_fmt) = (false, Some(ColorSpace::Bt2020Pq), "yuv420p10le".into());
        let f = made(&go(&l, want(Purpose::Any))).work.cpu((1920, 1080), "yuv420p", Some(Path::new(r"C:\t m\a.cube")));
        assert!(f.contains(r"lut3d=file='C\:/t m/a.cube'") && f.ends_with("format=yuv420p,setsar=1,setparams=range=tv:color_primaries=bt709:color_trc=bt709:colorspace=bt709"), "{f}");
        // 書かれていない色は、小さい映像なら BT.601 とみなして直す
        let mut l = file("avi", "mpeg4", (720, 480), 30, &["mp3"], 60.0, 300.0);
        l.video.as_mut().unwrap().color = None;
        assert!(made(&go(&l, want(Purpose::Any))).work.cpu((720, 480), "yuv420p", None).contains("in_color_matrix=bt601:out_color_matrix=bt709"));
    }

    /// 一括設定で、設定に合わない素材を自動で調整する
    #[test]
    fn adjusts_what_does_not_fit() {
        let on = |p| Want { adjust: true, ..want(p) };
        // 選んだコンテナに入れられない映像: 断らずに MKV に (個別設定では、理由を出して断る)
        let h264 = file("mp4", "h264", (1920, 1080), 60, &["aac"], 60.0, 90.0);
        let webm = Want { container: format_of("webm"), ..on(Purpose::Remux) };
        let d = go(&h264, webm);
        assert!(d.kind == Kind::Copy && d.plan.outputs[0].ext == "mkv" && d.notes == [Note::Instead(format_of("webm"), format_of("mkv"))]);
        assert_eq!(go(&h264, Want { adjust: false, ..webm }).kind, Kind::Refused);
        let d = go(&file("webm", "av1", (1920, 1080), 60, &["opus"], 60.0, 90.0), webm);
        assert!(d.plan.outputs[0].ext == "webm" && d.notes.is_empty());
        // 元が選んだ値より小さい・少ない
        let small = file("mov", "hevc", (1280, 720), 30, &["aac"], 60.0, 90.0);
        let d = go(&small, Want { web_size: Size::K4, fps: [None, None, Some(Rational::integer(60)), None], ..on(Purpose::Web) });
        assert!(made(&d).size == (1280, 720) && made(&d).fps == 30.0 && d.notes == [Note::SmallSource(1280, 720, false), Note::SlowSource(Rational::integer(30))], "{:?}", d.notes);
        assert!(go(&small, on(Purpose::Web)).notes.is_empty());
        // 59.94 に 60 を選んだときは、合っているとみなす
        let mut ntsc = small.clone();
        ntsc.video.as_mut().unwrap().fps = Rational::new(60000, 1001);
        assert!(go(&ntsc, Want { fps: [None, None, Some(Rational::integer(60)), None], ..on(Purpose::Web) }).notes.is_empty());
        // 大きさを決める: 音声のファイルは、収まるビットレートに
        let song = |secs: f64, mb: f64| Look { streams: vec![st(0, StreamKind::Audio, "flac")], seconds: secs, bytes: (mb * 1e6) as u64, ext: "flac".into(), video: None };
        let at = |p, secs, mb| go(&song(secs, 30.0), Want { limits: [Some(mb); 4], ..on(p) });
        let d = at(Purpose::Any, 200.0, 10);
        assert!(d.plan.outputs[0].ext == "m4a" && d.notes.is_empty(), "余裕があれば、ふつうの AAC: {:?}", d.notes);
        let d = at(Purpose::Web, 600.0, 10);
        assert!(d.notes == [Note::SoundRate("Opus", 128)] && d.plan.outputs[0].ext == "opus" && d.plan.outputs[0].args.contains(&"128k".to_string()), "{:?}", d.plan.outputs);
        assert_eq!(at(Purpose::Any, 7200.0, 10).kind, Kind::Refused);
        // 選んだ形式のまま下げるときは、その名前で知らせる。Vorbis は、上限のある形に替える
        let to = |f, secs| go(&song(secs, 30.0), Want { limits: [Some(10); 4], custom: Custom { audio: AudioMode::Convert(f), ..Want::default().custom }, ..on(Purpose::Custom) });
        assert_eq!((to(AudioFormat::Mp3, 600.0).notes, to(AudioFormat::Vorbis, 600.0).notes, to(AudioFormat::Vorbis, 200.0).notes), (vec![Note::SoundRate("MP3", 128)], vec![Note::SoundRate("Vorbis", 128)], vec![]));
        assert!(to(AudioFormat::Vorbis, 600.0).plan.outputs[0].args.join(" ").contains("-c:a:0 libvorbis -b:a:0 128k -maxrate:a:0 128k {出力}"), "{:?}", to(AudioFormat::Vorbis, 600.0).plan.outputs);
        // そのまま写して収まるなら、写す
        let d = go(&song(200.0, 5.0), Want { limits: [Some(10); 4], ..on(Purpose::Custom) });
        assert!(d.kind == Kind::Copy && d.plan.outputs[0].ext == "flac" && d.notes.is_empty());
        // 可逆は、余裕があればそのまま、なければ AAC に
        let wav = |secs| go(&song(secs, 300.0), Want { limits: [Some(100); 4], custom: Custom { audio: AudioMode::Convert(AudioFormat::Wav), ..Want::default().custom }, ..on(Purpose::Custom) });
        assert!(wav(60.0).plan.outputs[0].ext == "wav" && wav(60.0).notes.is_empty());
        assert!(wav(3000.0).plan.outputs[0].ext == "m4a" && wav(3000.0).notes == [Note::SoundRate("AAC", 256)], "{:?}", wav(3000.0).notes);
    }

    /// 形式だけ・音声だけは、今までの計画のまま
    #[test]
    fn without_making() {
        let l = file("mov", "hevc", (3840, 2160), 60, &["pcm_s24le", "aac"], 60.0, 300.0);
        let d = go(&l, Want { container: format_of("mp4"), ..want(Purpose::Remux) });
        assert_eq!(d.plan, plan::plan(&l.streams, &[], Target::Video { format: format_of("mp4"), video: true, audio: AudioMode::Keep }, AacEncoder::Ffmpeg));
        assert_eq!(go(&l, want(Purpose::Audio)).plan.outputs.len(), 2);
        assert_eq!(go(&l, Want { sound: Some(AudioFormat::Flac), ..want(Purpose::Audio) }).plan.outputs[1].ext, "flac");
        // 音声のファイル: 用途に合う音声の形式に
        let a = Look { streams: vec![st(0, StreamKind::Audio, "flac")], seconds: 60.0, bytes: 9_000_000, ext: "flac".into(), video: None };
        assert_eq!((go(&a, want(Purpose::Any)).plan.outputs[0].ext.as_str(), go(&a, want(Purpose::Web)).plan.outputs[0].ext.as_str()), ("m4a", "opus"));
    }

    /// 自分で決めた音声のエンコーダーと引数は、音声だけのファイルでもそのまま使う (拡張子はエンコーダーの形式で決める)
    #[test]
    fn own_sound_settings_work_for_audio_files() {
        let mut l = file("wav", "none", (0, 0), 1, &["pcm_s16le"], 60.0, 10.0);
        (l.video, l.streams) = (None, vec![st(0, StreamKind::Audio, "pcm_s16le")]);
        for (raw, args, ext) in [("libmp3lame", Some("-b:a 128k"), "mp3"), ("ac3", None, "ac3"), ("flac", Some("-compression_level 8"), "flac")] {
            let w = Want { purpose: Purpose::Custom, custom: Custom { audio: AudioMode::Raw(raw), audio_args: args, ..Want::default().custom }, ..Default::default() };
            let d = go(&l, w);
            let o = &d.plan.outputs[0];
            assert!(o.ext == ext && o.args.windows(2).any(|x| x[0] == "-c:a" && x[1] == raw), "{o:?}");
            if let Some(a) = args {
                assert!(o.args.join(" ").contains(a), "{o:?}");
            }
        }
    }

    /// ffmpeg のエンコーダーを選んだときも、画素の縦横比の直しが掛かる (知らせた大きさで書く)
    #[test]
    fn raw_encoders_get_square_pixels() {
        let mut l = file("mkv", "mpeg2video", (720, 480), 30, &["ac3"], 60.0, 50.0);
        l.video.as_mut().unwrap().scan.sample_aspect = Some(Rational::new(32, 27));
        let w = Want { purpose: Purpose::Custom, custom: Custom { video: VideoMode::Raw("ffv1"), container: format_of("mkv"), ..Want::default().custom }, ..Default::default() };
        let d = go(&l, w);
        assert_eq!(d.kind, Kind::Raw("ffv1", (854, 480)));
        let vf = d.plan.outputs[0].args.windows(2).find(|x| x[0] == "-vf").unwrap()[1].clone();
        assert!(vf.contains("scale=w=854:h=480") && vf.ends_with("setsar=1"), "{vf}");
        // 始める前に、選んだエンコーダーでその大きさに作れるかを確かめる引数: 自分で書いたものまで
        let w = Want { custom: Custom { video: VideoMode::Raw("av1_amf"), video_args: Some("-qp_p 90 -s 640x360"), ..w.custom }, multipass: true, ..w };
        let (a, size) = go(&l, w).chosen().unwrap();
        assert_eq!((a.join(" ").as_str(), size), ("-c:v av1_amf -qp_p 90 -s 640x360", (854, 480)));
        assert!(go(&l, Want::default()).chosen().is_none());
    }

    /// 大きさを決めても、余裕があれば VR の 8192x4096・正方形の録画は縮めない。余裕がなければ下げる
    #[test]
    fn roomy_limits_keep_vr_sizes() {
        for size in [(8192, 4096), (5760, 5760)] {
            let at = |mb: u64| within(mb * 1_000_000, 60.0, Codec::Hevc, size, Rational::integer(60), 0, 0).unwrap().size;
            assert_eq!(at(20_000), size);
            assert!(at(50).0 < size.0);
        }
        // 枠に入る大きさは、今までどおり
        assert_eq!(within(20_000_000_000, 60.0, Codec::Hevc, (7680, 4320), Rational::integer(60), 0, 0).unwrap().size, (7680, 4320));
    }

    /// 作り直しで小さくなって、色の行列の決まりが変わる大きさになったら、行列も変える
    #[test]
    fn shrinking_updates_the_color_matrix() {
        let l = file("mov", "h264", (1280, 720), 30, &[], 60.0, 500.0);
        let w = Want { purpose: Purpose::Custom, limits: [Some(20); 4], custom: Custom { video: VideoMode::Make(Codec::Mpeg4), container: format_of("avi"), ..Want::default().custom }, ..Default::default() };
        let mut m = made(&go(&l, w)).clone();
        (m.size, m.work.to) = ((1280, 720), m.codec.color(m.work.from, (1280, 720)));
        let limit = m.limit().unwrap();
        m.shrink(limit * 3);
        assert!(m.size.0 < 1024);
        assert_eq!(m.work.to, m.codec.color(m.work.from, m.size));
        assert_eq!(m.work.to, ColorSpace::Bt601);
    }

    /// 5.1 の長い動画をサイト向けにするとき、5.1 のままの PCM では収まらなければ、ステレオにまとめる (収まるなら PCM、だめなら AAC)。
    /// 見積もりと表示もそれに合わせる
    #[test]
    fn long_surround_for_sites_is_stereo() {
        let w = Want { purpose: Purpose::Site, site: sites::Options { site: sites::Site::Niconico, account: sites::Account::Free, ..Default::default() }, ..Default::default() };
        for (hours, stereo, aac) in [(0.1, false, false), (2.0, true, false), (5.0, true, true)] {
            let mut l = file("mkv", "mpeg4", (1280, 720), 30, &["ac3"], hours * 3600.0, 3000.0);
            l.streams[1].channels = 6;
            let m = made(&go(&l, w)).clone();
            let p = m.site.clone().unwrap();
            assert_eq!((m.audio.ends_with(&["-ac".to_string(), "2".to_string()]), matches!(p.audio, sites::Audio::Aac(_))), (stereo, aac), "{hours} 時間: {:?}", p.audio);
            assert!(!p.audio_label().contains("960"), "{}", p.audio_label());
            assert_eq!(m.args(&[], Decode::Cpu, None).windows(2).any(|x| x[0] == "-ac" && x[1] == "2"), stereo);
        }
    }

    /// 鏡写しの印のある動画では、切り抜く範囲も左右を入れ替える
    #[test]
    fn trimming_follows_mirrored_pictures() {
        let c = Crop { x: 10, y: 20, width: 300, height: 200 };
        let size = (640, 360);
        assert_eq!(turned(c, size, 0, true), Crop { x: 330, ..c });
        assert_eq!(turned(c, size, 180, true), Crop { y: 140, ..c });
        assert_eq!(turned(c, size, 180, false), Crop { x: 330, y: 140, ..c });
    }
}
