//! 動画サイト向けの書き出し（書き出しの画面の「動画サイト向け」）: サイト・アカウントごとの上限と形式の表（`PROFILES`）と、
//! 上限を超えない設定の決め方（`plan`）・書き出し（`export`）。
//!
//! サイトの名前（YouTube・niconico・X）を画面に出すのは、この書き出しの画面だけ（ユーザーの指示）。
//!
//! 形式はどのサイトも MOV・H.265/HEVC（`-tag:v hvc1`）・4:2:0。音声は PCM か AAC。
//!
//! 色: 一般的な色形式にそろえる。SDR は 8-bit・BT.709（BT.601・BT.2020 (SDR)・HDR のタイムラインも、タイムラインの色空間を BT.709 に
//! した写しを書き出して変換する。素材の色は合成で BT.709 に合わせ、HDR の素材は SDR のタイムラインに置いたときと同じトーンマッピングで
//! SDR にする (`crate::hdr`)。ffmpeg の zscale がない ffmpeg でも使えるように、ffmpeg では変換しない）。HDR は YouTube だけで、タイムラインが HDR に適した設定（BT.2020 PQ / HLG かつ 10 bpc）のとき、
//! 10-bit の HDR のまま書き出す（PQ には一般的な値のマスタリングディスプレイの情報を付ける）。色の項目は画面に出さない。
//!
//! 大きさの決め方: 画質を固定（NVENC の `-cq`・x265 の `-crf`）したうえで、上限と尺から計算した最大ビットレート
//! （VBV の `-maxrate`・`-bufsize`）で頭打ちにする。VBV では全体のビット数が「最大ビットレート × 尺 + バッファー」を超えないので、
//! 1 回の書き出しで上限に収まる（上限が大きいときは画質固定のまま）。上限には 3% の余裕を取る。
//! 書き出したあとに大きさを確かめ、超えていたら最大ビットレートを下げて書き直す（2 回まで）。
//!
//! 音声: niconico・X の PCM は 16-bit。YouTube はいつも PCM 32-bit float (投稿したあと Opus に変換され、Opus が受けるのは 16-bit 整数か 32-bit float のため。
//! タイムラインの中の float のまま入れる)。niconico・X は「高音質」なら PCM、そうでなければ容量から自動で決める
//! （PCM にしても映像に十分なビットレート (`enough_bps`) が残るなら PCM、足りなければ AAC 320kbps → 256kbps → 192kbps の順に、映像に十分なビットレートが残るもの。どれでも足りなければ 192kbps）。
//! X は PCM で投稿しても AAC 128kbps (16 kHz より上が削られる) に変換されるので、「高音質」は選べない (いつもオフの表記)。
//! 音声の内部処理がビットパーフェクトのタイムラインは、素材と同じ形式の PCM で書き出す（niconico は「高音質」と同じ扱い。
//! X は 16-bit・24-bit・32-bit float・64-bit float で 96 kHz 以下の素材だけ (176.4・192 kHz は投稿に失敗する)。
//! niconico は 64-bit float の素材を断る (投稿に失敗する。YouTube・X は 64-bit float でも投稿できることを確かめた)）。

use crate::{ExportReport, ExportSpec, Progress};
use anyhow::{bail, Context, Result};
use lemonteavideo_core::{AudioProcessing, BitDepth, Chroma, ColorSpace, Project, Rational};
use lemonteavideo_media::pcm_reader::PcmSample;

const GB: u64 = 1_000_000_000;
const MB: u64 = 1_000_000;

/// 上限に取る余裕（%）
pub const MARGIN_PERCENT: u64 = 3;
/// VBV のバッファーの長さ（最大ビットレートの何秒分か）
const VBV_SECONDS: f64 = 2.0;
/// 最大ビットレートの上限（H.265 の Level 6.2 High tier の 800 Mbps）
const MAX_VIDEO_BPS: u64 = 800_000_000;
/// これより低い最大ビットレートしか取れないときは書き出さない（上限に収まらない）
const MIN_VIDEO_BPS: u64 = 200_000;
/// AAC のビットレート（2ch。3ch 以上はチャンネル数に合わせて増やす: `adapt_audio_for_channels` と同じ）
pub const AAC_BPS: u64 = 320_000;
/// 容量が足りないときの AAC のビットレートの段階（kbps。2ch）
const AAC_STEPS: [u32; 3] = [320, 256, 192];
/// X にビットパーフェクトで投稿できるサンプリングレートの上限 (176.4・192 kHz は投稿に失敗する)
pub const X_BIT_PERFECT_MAX_RATE: u32 = 96000;

/// ビットパーフェクトのタイムラインを書き出せないサイトでの案内
const BIT_PERFECT_HINT: &str = nt!("タイムライン設定の「音声の内部処理」をビットパーフェクト以外 (32-bit float など) にすると書き出せます");
/// 書き出したあとに上限を超えていたときに書き直す回数
const RETRIES: u32 = 2;

/// 動画サイト
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Site {
    YouTube,
    Niconico,
    X,
}

impl Site {
    pub const ALL: [Site; 3] = [Site::YouTube, Site::Niconico, Site::X];

    /// 画面に出す名前
    pub fn label(self) -> &'static str {
        match self {
            Site::YouTube => "YouTube",
            Site::Niconico => "niconico",
            Site::X => "X (Twitter)",
        }
    }

    /// 書き出しのファイル名の最後に付ける名前 (「タイムライン_YouTube.mov」)
    pub fn file_tag(self) -> &'static str {
        match self {
            Site::YouTube => "YouTube",
            Site::Niconico => "niconico",
            Site::X => "X",
        }
    }

    /// 自己テストの引数などで使う名前
    pub fn id(self) -> &'static str {
        match self {
            Site::YouTube => "youtube",
            Site::Niconico => "niconico",
            Site::X => "x",
        }
    }

    pub fn from_id(s: &str) -> Option<Site> {
        Site::ALL.into_iter().find(|x| x.id().eq_ignore_ascii_case(s.trim()))
    }

    /// 無料・プレミアムで上限が違うか
    pub fn has_accounts(self) -> bool {
        PROFILES.iter().any(|p| p.site == self && p.account == Account::Premium)
    }

    /// ショート投稿（尺の上限が短い）があるか
    pub fn has_short(self) -> bool {
        PROFILES.iter().any(|p| p.site == self && p.short_seconds.is_some())
    }

    /// ビットパーフェクトのタイムライン（音声を素材と同じ形式の PCM にする）を書き出せるか。
    /// 書き出せないときは、音声の内部処理をビットパーフェクト以外にするよう案内する (通常の画面で書き出しても同じ形式の PCM になるため)。
    /// X は PCM 16-bit・24-bit・32-bit float・64-bit float の 96 kHz 以下だけ（32-bit float・96 kHz まで、64-bit float も投稿できることを確かめた。
    /// 176.4・192 kHz は投稿に失敗する。8-bit・32-bit 整数は確かめていないので出さない）。
    /// niconico は 64-bit float を断る（投稿に失敗する。YouTube は投稿できる）。書き出せなければその理由
    pub fn bit_perfect_ok(self, sample: PcmSample, rate: u32) -> Result<(), String> {
        let hint = lemonteavideo_i18n::tr(BIT_PERFECT_HINT);
        if self == Site::Niconico && sample == PcmSample::F64 {
            return Err(tf!(
                "{} は 64-bit float の PCM を受け付けません。{hint}",
                self.label()
            ));
        }
        if self != Site::X {
            return Ok(());
        }
        if !matches!(sample, PcmSample::S16 | PcmSample::S24 | PcmSample::F32 | PcmSample::F64) {
            return Err(tf!(
                "{} 向けのビットパーフェクトは 16-bit・24-bit・32-bit float・64-bit float の素材だけです (このタイムラインの素材は {})。{hint}",
                self.label(),
                sample.label()
            ));
        }
        if rate > X_BIT_PERFECT_MAX_RATE {
            return Err(tf!(
                "{} 向けのビットパーフェクトは 96 kHz 以下だけです (このタイムラインは {} Hz)。{hint}",
                self.label(),
                rate
            ));
        }
        Ok(())
    }

    /// 「高音質」（音声を必ず PCM にする）を選べるか（いつも PCM のサイトでは出さない）
    pub fn has_high_quality(self) -> bool {
        PROFILES.iter().any(|p| p.site == self && p.audio == AudioRule::PcmOrAac)
    }
}

/// アカウントの種類
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum Account {
    #[default]
    Free,
    Premium,
}

impl Account {
    pub const ALL: [Account; 2] = [Account::Free, Account::Premium];

    pub fn label(self) -> &'static str {
        match self {
            Account::Free => tr!("無料"),
            Account::Premium => tr!("プレミアム"),
        }
    }
}

/// 音声の決め方
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioRule {
    /// いつも PCM（`Profile::pcm` の形式で統一。小さい形式に下げない）
    Pcm,
    /// 「高音質」なら PCM。そうでなければ容量から自動（PCM で映像に十分なビットレートが残るなら PCM、足りなければ AAC）
    PcmOrAac,
    /// 容量から自動（PCM で映像に十分なビットレートが残るなら PCM、足りなければ AAC）。「高音質」は選べない
    /// （X: PCM で投稿しても AAC 128kbps に変換され、16 kHz より上が削られるので、高音質にならない）
    Auto,
}

/// サイト・アカウントごとの上限と形式
#[derive(Clone, Debug, PartialEq)]
pub struct Profile {
    pub site: Site,
    /// アカウントの種類（アカウントで上限が変わらないサイトは Free の 1 つだけ）
    pub account: Account,
    /// 1 ファイルの大きさの上限（バイト。1 GB = 10^9 バイト）
    pub max_bytes: u64,
    /// 尺の上限（秒）
    pub max_seconds: f64,
    /// ショート投稿の尺の上限（秒。ショート投稿がなければ None）
    pub short_seconds: Option<f64>,
    /// 解像度の上限（横長の向き。縦長のタイムラインでは縦横を入れ替えた枠）
    pub max_size: (u32, u32),
    /// PCM にするときの形式（X は 16-bit だけ）
    pub pcm: &'static str,
    pub audio: AudioRule,
    /// HDR で書き出してよいか（タイムラインが BT.2020 PQ / HLG かつ 10 bpc のとき。それ以外・false なら SDR の 8-bit BT.709）
    pub hdr: bool,
    /// 画質（NVENC の -cq。x265 の -crf はこれより 2 低い）
    pub cq: u32,
}

/// サイト・アカウントごとの上限と形式の表（変えるときはここだけ）
pub const PROFILES: &[Profile] = &[
    // YouTube: 256 GB・12 時間 (ショートは 3 分)・7680x4320 まで。H.265 + PCM 32-bit float + MOV
    Profile {
        site: Site::YouTube,
        account: Account::Free,
        max_bytes: 256 * GB,
        max_seconds: 12.0 * 3600.0,
        short_seconds: Some(180.0),
        max_size: (7680, 4320),
        pcm: "pcm_f32le",
        audio: AudioRule::Pcm,
        hdr: true,
        cq: 16,
    },
    // niconico (無料): 6 GB・6 時間 (ショートは 3 分)・1280x720 まで。H.265 + PCM 16-bit / AAC + MOV
    // (投稿したあとの AAC は FDK-AAC (受けるのは 16-bit だけ) とみられ、24-bit 以上にしても良くならない。
    // 16-bit ならこちらでディザを掛けられ、6 GB の上限で PCM の尺も長くなる)
    Profile {
        site: Site::Niconico,
        account: Account::Free,
        max_bytes: 6 * GB,
        max_seconds: 6.0 * 3600.0,
        short_seconds: Some(180.0),
        max_size: (1280, 720),
        pcm: "pcm_s16le",
        audio: AudioRule::PcmOrAac,
        hdr: false,
        cq: 18,
    },
    // niconico (プレミアム): 解像度だけ 1920x1080 まで
    Profile {
        site: Site::Niconico,
        account: Account::Premium,
        max_bytes: 6 * GB,
        max_seconds: 6.0 * 3600.0,
        short_seconds: Some(180.0),
        max_size: (1920, 1080),
        pcm: "pcm_s16le",
        audio: AudioRule::PcmOrAac,
        hdr: false,
        cq: 18,
    },
    // X (無料): 512 MB・2 分 20 秒・1280x720 まで。H.265 + PCM 16-bit (X の PCM は 16-bit だけ) / AAC + MOV
    Profile {
        site: Site::X,
        account: Account::Free,
        max_bytes: 512 * MB,
        max_seconds: 140.0,
        short_seconds: None,
        max_size: (1280, 720),
        pcm: "pcm_s16le",
        audio: AudioRule::Auto,
        hdr: false,
        cq: 18,
    },
    // X (プレミアム): 16 GB・4 時間・3840x2160 まで (上限が大きいぶん PCM の範囲も広がる)
    Profile {
        site: Site::X,
        account: Account::Premium,
        max_bytes: 16 * GB,
        max_seconds: 4.0 * 3600.0,
        short_seconds: None,
        max_size: (3840, 2160),
        pcm: "pcm_s16le",
        audio: AudioRule::Auto,
        hdr: false,
        cq: 18,
    },
];

/// サイトとアカウントの上限と形式（アカウントで変わらないサイトはアカウントを見ない）
pub fn profile(site: Site, account: Account) -> &'static Profile {
    PROFILES
        .iter()
        .find(|p| p.site == site && p.account == account)
        .or_else(|| PROFILES.iter().find(|p| p.site == site))
        .expect("どのサイトも表にある")
}

/// 画面で選ぶもの
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Options {
    pub site: Site,
    pub account: Account,
    /// ショート投稿（尺の上限が短い）
    pub short: bool,
    /// 高音質（音声を必ず PCM にする）
    pub high_quality: bool,
    /// 音声のディザ（None は自動。整数の PCM で書き出すときだけ効く。`crate::set_dither`）
    pub dither: Option<bool>,
    /// 音声なし（映像だけを書き出す。高音質・ディザは使わない）。どのサイトも音声トラックのない動画を投稿できる（2026-12-24 に利用者が確かめた）
    pub no_audio: bool,
}

impl Default for Options {
    fn default() -> Self {
        Options { site: Site::YouTube, account: Account::Free, short: false, high_quality: false, dither: None, no_audio: false }
    }
}

impl Options {
    /// 自己テストの引数から: 「サイト,premium,short,hq,dither / nodither,noaudio」（サイトのあとは順不同・省略可）
    pub fn parse(spec: &str) -> Option<Options> {
        let mut it = spec.split(',').map(str::trim);
        let site = Site::from_id(it.next()?)?;
        let mut o = Options { site, ..Default::default() };
        for w in it {
            match w.to_ascii_lowercase().as_str() {
                "premium" => o.account = Account::Premium,
                "free" => o.account = Account::Free,
                "short" => o.short = true,
                "hq" => o.high_quality = true,
                "dither" => o.dither = Some(true),
                "nodither" => o.dither = Some(false),
                "noaudio" => o.no_audio = true,
                _ => {}
            }
        }
        Some(o)
    }

    pub fn profile(&self) -> &'static Profile {
        profile(self.site, self.account)
    }
}

/// 書き出すタイムラインの情報
#[derive(Clone, Debug, PartialEq)]
pub struct Source {
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub seconds: f64,
    pub channels: u32,
    pub sample_rate: u32,
    pub bit_depth: BitDepth,
    pub color_space: ColorSpace,
    /// 音声の内部処理がビットパーフェクトなら、素材の音声の形式（書き出せない箇所があれば、その理由）
    pub bit_perfect: Option<Result<PcmSample, String>>,
}

impl Source {
    pub fn of(project: &Project, timeline_id: &str) -> Option<Source> {
        Self::of_checked(project, timeline_id, None)
    }

    /// `of` の、ビットパーフェクトを調べた結果 (`bitperfect::check`) を渡す版（画面では調べた結果を使い回す）。
    /// ビットパーフェクトのタイムラインで `checked` が None なら、ここで調べる
    pub fn of_checked(
        project: &Project,
        timeline_id: &str,
        checked: Option<&std::result::Result<crate::bitperfect::Plan, Vec<crate::bitperfect::Problem>>>,
    ) -> Option<Source> {
        let seq = project.sequence(timeline_id)?;
        let s = &seq.settings;
        let mut channels = crate::mixer::mix_layout(project, timeline_id).channels() as u32;
        let own;
        let checked = match checked {
            Some(c) => Some(c),
            None if s.audio_processing == AudioProcessing::BitPerfect => {
                own = crate::bitperfect::check(project, timeline_id);
                Some(&own)
            }
            None => None,
        };
        let bit_perfect = checked.filter(|_| s.audio_processing == AudioProcessing::BitPerfect).map(|c| match c {
            Ok(bp) => {
                channels = bp.channels.max(1);
                Ok(bp.sample)
            }
            Err(ps) => Err(tf!("ビットパーフェクトで書き出せない箇所が {} 件あります (タイムラインの上に一覧)", ps.len())),
        });
        // 尺は書き出しと同じく、フレームに切り捨てた長さ（`crate::export`）
        let fps = s.frame_rate;
        let frames = project.sequence_duration(seq).to_frames_floor(fps);
        Some(Source {
            width: s.width,
            height: s.height,
            fps: fps.as_f64(),
            seconds: Rational::from_frames(frames, fps).as_f64(),
            channels,
            sample_rate: s.sample_rate.max(1),
            bit_depth: s.bit_depth,
            color_space: s.color_space,
            bit_perfect,
        })
    }
}

/// 音声の形式
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Audio {
    /// PCM（ffmpeg のエンコーダーの名前: pcm_s16le / pcm_s24le）
    Pcm(&'static str),
    /// AAC（kbps。2ch の値で、ふつうは 320、容量が足りないときは 256・192。CoreAudio AAC があればそれ、なければ FFmpeg の AAC）
    Aac(u32),
    /// 音声なし
    None,
}

impl Audio {
    pub fn label(self) -> &'static str {
        match self {
            Audio::Pcm("pcm_s16le") => "PCM 16-bit",
            Audio::Pcm("pcm_s24le") => "PCM 24-bit",
            Audio::Pcm("pcm_s32le") => "PCM 32-bit",
            Audio::Pcm("pcm_f32le") => "PCM 32-bit float",
            Audio::Pcm("pcm_f64le") => "PCM 64-bit float",
            Audio::Pcm("pcm_u8") => "PCM 8-bit",
            Audio::Pcm(_) => "PCM",
            Audio::Aac(256) => "AAC 256kbps",
            Audio::Aac(192) => "AAC 192kbps",
            Audio::Aac(_) => "AAC 320kbps",
            Audio::None => tr!("音声なし"),
        }
    }
}

/// 書き出しの設定（`plan` で決める）
#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    /// 書き出す大きさ
    pub size: (u32, u32),
    /// 上限に合わせて縮めたか（縮めないときはタイムラインの大きさのまま）
    pub scaled: bool,
    pub audio: Audio,
    /// 音声のビットレート（見積もり。bps）
    pub audio_bps: u64,
    /// 映像の最大ビットレート（VBV。bps）
    pub video_max_bps: u64,
    /// 画質を固定できないエンコーダー（QSV・AMF・kvazaar）で使う平均ビットレート（bps）
    pub video_target_bps: u64,
    /// 書き出すビット深度（SDR は 8-bit、HDR は 10-bit）
    pub bit_depth: BitDepth,
    /// タイムラインの色空間と、書き出す色空間（SDR は BT.709。HDR はタイムラインのまま）
    pub color_in: ColorSpace,
    pub color_out: ColorSpace,
    /// タイムラインのサンプリングレート（AAC は 48 kHz より高ければ 48 kHz にする）
    pub sample_rate: u32,
    /// 大きさの上限（バイト）
    pub limit_bytes: u64,
    /// 尺の上限（秒）
    pub max_seconds: f64,
    /// 尺（秒）
    pub seconds: f64,
    /// 容器の大きさの見積もり（バイト）
    pub overhead_bytes: u64,
}

/// ショート投稿は縦型・正方形のタイムラインだけ（横長では選べない）
pub fn short_allowed(w: u32, h: u32) -> bool {
    h >= w
}

/// ショート投稿に向いたタイムラインか: 縦型・正方形で、尺がショートの上限以内（画面で自動でチェックを入れる）
pub fn short_fits(p: &Profile, s: &Source) -> bool {
    p.short_seconds.is_some_and(|m| short_allowed(s.width, s.height) && s.seconds > 0.0 && s.seconds <= m + 1e-6)
}

/// ショート投稿を選べない理由（横長のタイムライン）
pub const SHORT_NEEDS_PORTRAIT: &str = nt!("縦型か正方形のタイムラインのときに選べます");

/// 上限の枠（横長の向き）に、タイムラインの向き（縦長なら枠も縦）で収める。正方形は枠の短い辺の正方形。収まっていればそのまま。縮めたら true
pub fn fit_size(max: (u32, u32), w: u32, h: u32) -> ((u32, u32), bool) {
    let (bw, bh) = if h > w { (max.0.min(max.1), max.0.max(max.1)) } else { (max.0.max(max.1), max.0.min(max.1)) };
    if w <= bw && h <= bh {
        return ((w, h), false);
    }
    (crate::presets::fit_to_timeline(max, (w, h)), true)
}

/// 映像に十分なビットレート（bps）: 1 画素あたり 0.1 ビット（1080 60 fps で約 12 Mbps、720 30 fps で約 2.8 Mbps）。2 Mbps より下げない
pub fn enough_bps(w: u32, h: u32, fps: f64) -> u64 {
    ((w as f64 * h as f64 * fps.max(1.0) * 0.1) as u64).max(2_000_000)
}

/// PCM のビットレート（bps）
fn pcm_bps(codec: &str, rate: u32, channels: u32) -> u64 {
    let bits = if codec.contains("u8") { 8 } else if codec.contains("16") { 16 } else if codec.contains("24") { 24 } else if codec.contains("64") { 64 } else { 32 };
    rate as u64 * channels.max(1) as u64 * bits
}

/// AAC のビットレートの見積もり（bps。3ch 以上はチャンネル数に合わせて増やす。符号化のばらつきに 5% 足す）
fn aac_bps(kbps: u32, channels: u32) -> u64 {
    kbps as u64 * 1000 * channels.max(2) as u64 / 2 * 105 / 100
}

/// 容器（MOV）の大きさの見積もり（バイト）: 2 MB と、フレームごと 64 バイト・1 秒ごと 256 バイト
fn overhead(seconds: f64, fps: f64) -> u64 {
    2 * MB + (seconds * fps.max(1.0)) as u64 * 64 + seconds as u64 * 256
}

/// 映像の最大ビットレート（bps）: 上限から余裕・容器・音声を引いた残りを、尺とバッファーの分で割る
fn video_max(limit: u64, seconds: f64, overhead: u64, audio_bps: u64) -> u64 {
    let usable = limit as f64 * (100 - MARGIN_PERCENT) as f64 / 100.0 - overhead as f64 - audio_bps as f64 * seconds / 8.0;
    if usable <= 0.0 {
        return 0;
    }
    ((usable * 8.0 / (seconds + VBV_SECONDS)) as u64).min(MAX_VIDEO_BPS)
}

/// 大きさの表記（512 MB・6 GB・1.5 GB）
pub fn bytes_label(b: u64) -> String {
    if b >= GB {
        let g = b as f64 / GB as f64;
        if (g - g.round()).abs() < 0.05 { format!("{:.0} GB", g) } else { format!("{g:.1} GB") }
    } else {
        format!("{:.0} MB", (b as f64 / MB as f64).max(if b > 0 { 1.0 } else { 0.0 }))
    }
}

/// 尺の表記（12 時間・2 分 20 秒・3 分・45 秒）
pub fn duration_label(secs: f64) -> String {
    let s = secs.round().max(0.0) as u64;
    let (h, m, s) = (s / 3600, s / 60 % 60, s % 60);
    let mut v = Vec::new();
    if h > 0 {
        v.push(tf!("{h} 時間"));
    }
    if m > 0 {
        v.push(tf!("{m} 分"));
    }
    if s > 0 || v.is_empty() {
        v.push(tf!("{s} 秒"));
    }
    v.join(" ")
}

/// サイト・アカウント・選択とタイムラインから、書き出しの設定を決める。書き出せないときはその理由
pub fn plan(p: &Profile, o: &Options, s: &Source) -> Result<Plan, String> {
    // ビットパーフェクト: 素材と同じ形式の PCM（書き出せるサイトだけ）。音声なしなら関係ない
    let bit_perfect = match &s.bit_perfect {
        _ if o.no_audio => None,
        None => None,
        Some(Err(e)) => return Err(e.clone()),
        Some(Ok(sample)) => {
            p.site.bit_perfect_ok(*sample, s.sample_rate)?;
            Some(sample.pcm_codec())
        }
    };
    if s.seconds <= 0.0 {
        return Err(tr!("タイムラインが空です").into());
    }
    if o.short && p.short_seconds.is_some() && !short_allowed(s.width, s.height) {
        return Err(lemonteavideo_i18n::tr(SHORT_NEEDS_PORTRAIT).into());
    }
    let short = o.short && p.short_seconds.is_some();
    let max_seconds = if short { p.short_seconds.unwrap_or(p.max_seconds) } else { p.max_seconds };
    // 尺は書き出すフレームの長さ（1 フレームでも超えれば止める。表記は秒に丸めるので、超えた量が小さいときは小数で）
    if s.seconds > max_seconds + 1e-6 {
        let what = if short { tr!("ショート投稿の尺") } else { tr!("尺") };
        let now = if s.seconds.round() <= max_seconds { tf!("{:.2} 秒", s.seconds) } else { duration_label(s.seconds) };
        return Err(tf!("{what}の上限 ({}) を超えています (タイムラインは {now})。タイムラインを短くしてください", duration_label(max_seconds)));
    }
    let (size, scaled) = fit_size(p.max_size, s.width, s.height);
    let over = overhead(s.seconds, s.fps);
    let enough = enough_bps(size.0, size.1, s.fps);
    // PCM の候補: サイトの形式 (24-bit など) → 16-bit。映像に十分なビットレートが残る最初のもの (いつも PCM のサイトは形式を変えない)
    let mut pcms = vec![p.pcm];
    if p.pcm != "pcm_s16le" && p.audio != AudioRule::Pcm {
        pcms.push("pcm_s16le");
    }
    let rate_of = |c: &'static str| pcm_bps(c, s.sample_rate, s.channels);
    let fits = pcms.iter().copied().find(|c| video_max(p.max_bytes, s.seconds, over, rate_of(c)) >= enough);
    let (audio, audio_bps) = match (p.audio, fits) {
        _ if o.no_audio => (Audio::None, 0),
        _ if bit_perfect.is_some() => {
            let c = bit_perfect.unwrap_or("pcm_s24le");
            (Audio::Pcm(c), rate_of(c))
        }
        (_, Some(c)) => (Audio::Pcm(c), rate_of(c)),
        // いつも PCM: 十分に残らなくてもサイトの形式のまま。「高音質」: 十分に残るものがなければ、いちばん小さい 16-bit
        (AudioRule::Pcm, None) => (Audio::Pcm(p.pcm), rate_of(p.pcm)),
        (AudioRule::PcmOrAac, None) if o.high_quality => (Audio::Pcm("pcm_s16le"), rate_of("pcm_s16le")),
        // AAC: 320 → 256 → 192kbps の順に、映像に十分なビットレートが残る最初のもの (どれでも足りなければ 192kbps)
        (AudioRule::PcmOrAac | AudioRule::Auto, None) => {
            let k = AAC_STEPS.into_iter().find(|&k| video_max(p.max_bytes, s.seconds, over, aac_bps(k, s.channels)) >= enough).unwrap_or(192);
            (Audio::Aac(k), aac_bps(k, s.channels))
        }
    };
    let vmax = video_max(p.max_bytes, s.seconds, over, audio_bps);
    if vmax < MIN_VIDEO_BPS {
        let hint = if bit_perfect.is_some() {
            tr!("。ビットパーフェクトの音声 (素材のままの PCM) のぶん、映像に回せる大きさが足りません")
        } else if matches!(audio, Audio::Pcm(_)) && p.audio == AudioRule::PcmOrAac {
            tr!("。「高音質」を外すと収まることがあります")
        } else {
            ""
        };
        return Err(tf!("大きさの上限 ({}) に収まりません (尺が長すぎます){hint}", bytes_label(p.max_bytes)));
    }
    // 色: HDR は HDR に適したタイムライン (BT.2020 PQ / HLG・10 bpc) で、HDR を出せるサイトだけ。ほかは SDR の BT.709 8-bit
    let hdr = p.hdr && s.color_space.is_hdr() && s.bit_depth == BitDepth::Ten;
    let color_out = if hdr { s.color_space } else { ColorSpace::Bt709 };
    let bit_depth = if hdr { BitDepth::Ten } else { BitDepth::Eight };

    Ok(Plan {
        size,
        scaled,
        audio,
        audio_bps,
        video_max_bps: vmax,
        video_target_bps: vmax.min(enough * 2),
        bit_depth,
        color_in: s.color_space,
        color_out,
        sample_rate: s.sample_rate,
        limit_bytes: p.max_bytes,
        max_seconds,
        seconds: s.seconds,
        overhead_bytes: over,
    })
}

/// 映像のエンコーダー（どれも H.265/HEVC）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Encoder {
    Nvenc,
    Qsv,
    Amf,
    /// CPU の x265（入っている ffmpeg だけ）
    X265,
    /// CPU の kvazaar（同梱の ffmpeg。最大ビットレートで頭打ちにできないので平均ビットレート）
    Kvazaar,
}

impl Encoder {
    /// 試す順（GPU があれば GPU、なければ CPU）
    pub const ORDER: [Encoder; 5] = [Encoder::Nvenc, Encoder::Qsv, Encoder::Amf, Encoder::X265, Encoder::Kvazaar];

    pub fn name(self) -> &'static str {
        match self {
            Encoder::Nvenc => "hevc_nvenc",
            Encoder::Qsv => "hevc_qsv",
            Encoder::Amf => "hevc_amf",
            Encoder::X265 => "libx265",
            Encoder::Kvazaar => "libkvazaar",
        }
    }
}

fn kbps(bps: u64) -> String {
    format!("{}k", (bps / 1000).max(1))
}

/// 映像・音声のエンコーダーの引数（`-c:v` 以降。`ExportSpec::encoder_args` に入れる）
pub fn encoder_args(e: Encoder, plan: &Plan, cq: u32) -> Vec<String> {
    let (max, buf, target) = (kbps(plan.video_max_bps), kbps((plan.video_max_bps as f64 * VBV_SECONDS) as u64), kbps(plan.video_target_bps));
    let cq = cq.to_string();
    let crf = cq.parse::<u32>().unwrap_or(18).saturating_sub(2).to_string();
    let v: Vec<&str> = match e {
        // 基本の設定 (master。docs/PLAN.md) から。上限のビットレートを守るため、固定 QP ではなく画質の目標 (-cq) + VBV の最大ビットレート
        Encoder::Nvenc => vec![
            "-c:v", "hevc_nvenc", "-preset", "p7", "-tune", "hq", "-rc", "vbr", "-cq", &cq, "-b:v", "0", "-maxrate", &max, "-bufsize", &buf,
            "-multipass", "fullres", "-rc-lookahead", "29", "-spatial-aq", "1", "-temporal-aq", "1", "-bf", "2",
        ],
        // QSV の画質固定 (ICQ) は最大ビットレートを見ないので、平均ビットレート + 最大ビットレート (VBR)
        Encoder::Qsv => vec!["-c:v", "hevc_qsv", "-preset", "veryslow", "-b:v", &target, "-maxrate", &max, "-bufsize", &buf],
        Encoder::Amf => vec!["-c:v", "hevc_amf", "-quality", "high_quality", "-rc", "vbr_peak", "-b:v", &target, "-maxrate", &max, "-bufsize", &buf],
        // 画質固定 (-crf) + VBV
        Encoder::X265 => vec!["-c:v", "libx265", "-preset", "slow", "-crf", &crf, "-maxrate", &max, "-bufsize", &buf],
        // kvazaar は平均ビットレートだけ (書き出したあとの確かめで、超えていれば下げて書き直す)
        Encoder::Kvazaar => vec!["-c:v", "libkvazaar", "-b:v", &target],
    };
    let mut a: Vec<String> = v.into_iter().map(String::from).collect();
    // タイムコードのトラック (tmcd) は入れない (投稿には要らない。書き出しが付ける -timecode を MOV に書かない)
    a.extend(["-tag:v", "hvc1", "-write_tmcd", "0"].map(String::from));
    a.extend(color_args(plan));
    match plan.audio {
        Audio::None => a.push("-an".to_string()),
        Audio::Pcm(c) => a.extend(["-c:a".to_string(), c.to_string()]),
        // CoreAudio AAC があればそれ (固定ビットレート)、なければ FFmpeg の AAC (twoloop)。
        // 48 kHz より高いレート (176.4・192 kHz など) は AAC にできないので、FFmpeg の AAC で 48 kHz にする
        Audio::Aac(k) if plan.sample_rate <= 48000 && lemonteavideo_media::coreaudio_aac::available() => a.extend(["-c:a".to_string(), "aac_at".to_string(), "-b:a".to_string(), format!("{k}k")]),
        Audio::Aac(k) => {
            a.extend(["-c:a".to_string(), "aac".to_string(), "-b:a".to_string(), format!("{k}k"), "-aac_coder".to_string(), "twoloop".to_string()]);
            if plan.sample_rate > 48000 {
                a.extend(["-ar", "48000"].map(String::from));
            }
        }
    }
    a
}

/// 書き出す色の情報 (色の情報のタグ)。色の変換は合成でする (`export_profile`。タイムラインの色空間を
/// 書き出す色空間にした写しを書き出すので、書き出しがタイムラインから付けるタグとも同じ値になる)
pub fn color_args(plan: &Plan) -> Vec<String> {
    let mut a = Vec::new();
    let (pri, trc, mat) = plan.color_out.ffmpeg_tags();
    a.extend(["-color_primaries", pri, "-color_trc", trc, "-colorspace", mat, "-color_range", "tv"].map(String::from));
    // PQ のマスタリングの情報は、書き出し (`crate::export`) がタイムラインの設定から付ける (A87)
    a
}

/// 書き出す色の表記 (SDR (BT.709) 8 bpc・HDR (PQ) 10-bit。HDR から変換したときはそう書く)
pub fn color_label(plan: &Plan) -> String {
    let bits = if plan.bit_depth == BitDepth::Ten { 10 } else { 8 };
    match plan.color_out {
        ColorSpace::Bt2020Pq => format!("HDR (PQ) {bits} bpc"),
        ColorSpace::Bt2020Hlg => format!("HDR (HLG) {bits} bpc"),
        _ if plan.color_in.is_hdr() => tr!("SDR (BT.709) 8 bpc (HDR から変換)").to_string(),
        _ => "SDR (BT.709) 8 bpc".to_string(),
    }
}

/// この PC で使える H.265 のエンコーダー（`Encoder::ORDER` の順に、書き出す大きさで 2 フレームを実際に符号化して確かめる）
pub fn pick_encoder(ffmpeg: &std::path::Path, plan: &Plan, cq: u32) -> Option<Encoder> {
    let pix_fmt = Chroma::Yuv420.pix_fmt_depth(plan.bit_depth);
    // AMF の画質の段階を下げれば使えるときも含める（書き出しの `ensure_encoder` が同じように下げる）
    Encoder::ORDER.into_iter().find(|e| {
        let works = |a: &[String]| crate::presets::encoder_works(ffmpeg, a, plan.size.0, plan.size.1, pix_fmt);
        crate::presets::working_args(encoder_args(*e, plan, cq), works).is_some()
    })
}

/// 書き出したら上限を超えていたとき: 映像の最大ビットレート（と平均）を、超えた割合より 10% 多く下げる
fn shrink(plan: &mut Plan, bytes: u64) {
    let audio = plan.audio_bps as f64 * plan.seconds / 8.0;
    let want = plan.limit_bytes as f64 * (100 - MARGIN_PERCENT) as f64 / 100.0 - plan.overhead_bytes as f64 - audio;
    let got = bytes as f64 - plan.overhead_bytes as f64 - audio;
    let k = if want > 0.0 && got > want { want / got * 0.9 } else { 0.5 };
    plan.video_max_bps = ((plan.video_max_bps as f64 * k) as u64).max(1000);
    plan.video_target_bps = ((plan.video_target_bps as f64 * k) as u64).max(1000).min(plan.video_max_bps);
}

impl Plan {
    /// 音声の形式（AAC は実際のビットレート。3ch 以上は 2ch の値 × チャンネル数 / 2）
    pub fn audio_label(&self) -> String {
        match self.audio {
            Audio::Aac(_) => format!("AAC {}kbps", (self.audio_bps as f64 / 1050.0).round() as u64),
            a => a.label().to_string(),
        }
    }
}

/// 動画サイト向けの書き出しの結果
#[derive(Debug, Clone)]
pub struct SiteReport {
    pub report: ExportReport,
    pub plan: Plan,
    pub encoder: Encoder,
    /// 書き出したファイルの大きさ（バイト）
    pub bytes: u64,
    /// 書き出した回数（上限を超えて書き直したら 2 以上）
    pub attempts: u32,
}

impl SiteReport {
    /// 結果の文（「動画サイト向け: 1920x1080・H.265 (hevc_nvenc)・SDR (BT.709) 8 bpc・PCM 24-bit・123 MB (上限 256 GB)」）。
    /// メインの窓の下の欄にも出るので、サイトの名前は入れない
    pub fn summary(&self) -> String {
        let redo = if self.attempts > 1 { tf!("・大きさが上限を超えたので {} 回書き直しました", self.attempts - 1) } else { String::new() };
        tf!(
            "動画サイト向け: {}x{}・H.265 ({})・{}・{}・{} (上限 {}){redo}",
            self.plan.size.0,
            self.plan.size.1,
            self.encoder.name(),
            color_label(&self.plan),
            self.plan.audio_label(),
            bytes_label(self.bytes),
            bytes_label(self.plan.limit_bytes)
        )
    }
}

/// 動画サイト向けに書き出す。`spec` からは timeline_id・output・ffmpeg・hw・cancel・gpu を使い、ほか（エンコーダーの引数・大きさ・
/// 色差・ビット深度・範囲 (全体)・プロキシ (使わない)・チャプター (入れない)）はここで決める
pub fn export(project: &Project, spec: &ExportSpec, o: &Options, progress: impl FnMut(&Progress)) -> Result<SiteReport> {
    export_profile(project, spec, o.profile(), o, progress)
}

/// `export` の、上限と形式を指定する版（確かめ用に小さな上限でも試せるように）
pub fn export_profile(project: &Project, spec: &ExportSpec, p: &Profile, o: &Options, mut progress: impl FnMut(&Progress)) -> Result<SiteReport> {
    let src = Source::of(project, &spec.timeline_id).context(tr!("書き出すタイムラインがありません"))?;
    let mut plan = plan(p, o, &src).map_err(anyhow::Error::msg)?;
    let Some(enc) = pick_encoder(&spec.ffmpeg, &plan, p.cq) else {
        bail!(tf!("この PC で使える H.265/HEVC のエンコーダーがありません ({} を試しました)", Encoder::ORDER.map(|e| e.name()).join(tr!("・"))));
    };
    // 色を変換するとき: タイムラインの色空間を書き出す色空間にした写しを書き出す (素材の色は合成で合わせる)
    let converted;
    let project = if plan.color_out != plan.color_in {
        let mut pj = project.clone();
        if let Some(seq) = pj.sequence_mut(&spec.timeline_id) {
            seq.settings.color_space = plan.color_out;
        }
        converted = pj;
        &converted
    } else {
        project
    };
    let mut attempt = 1;
    loop {
        let mut args = encoder_args(enc, &plan, p.cq);
        // ビットパーフェクトは素材のサンプルのまま
        if src.bit_perfect.is_none() {
            crate::set_dither(&mut args, o.dither);
        }
        let s = ExportSpec {
            encoder_args: args,
            range: None,
            size: plan.scaled.then_some(plan.size),
            use_proxy: false,
            chroma: Some(Chroma::Yuv420),
            bit_depth: Some(plan.bit_depth),
            chapters: false,
            ..spec.clone_light()
        };
        let report = crate::export(project, &s, |pr| {
            if attempt > 1 && pr.phase == tr!("映像") {
                progress(&Progress { phase: tr!("映像 (大きさを下げて書き直し)"), ..pr.clone() });
            } else {
                progress(pr);
            }
        })?;
        // 書き出しのときにエンコーダーが使えず、ほかのもの (最大ビットレートの指定がない) に差し替わったら、上限を守れないので止める
        if report.video_encoder != enc.name() {
            let _ = std::fs::remove_file(&spec.output);
            bail!(
                tf!("映像のエンコーダー {} が書き出しのときに使えなくなりました (ほかの書き出しが GPU を使っているなど)。大きさの上限を守れないため、書き出したファイルを消しました。もう一度書き出してください",
                enc.name())
            );
        }
        let bytes = std::fs::metadata(&spec.output).with_context(|| spec.output.display().to_string())?.len();
        if bytes <= plan.limit_bytes {
            // 10 bpc を書けないエンコーダー (GPU のエンコーダーがない PC) では 8 bpc で書き出しているので、結果もそう伝える (理由は `encoder_note`)
            if !crate::presets::keeps_depth(&spec.ffmpeg, enc.name(), Chroma::Yuv420.pix_fmt_depth(plan.bit_depth)) {
                plan.bit_depth = BitDepth::Eight;
            }
            return Ok(SiteReport { report, plan, encoder: enc, bytes, attempts: attempt });
        }
        if attempt > RETRIES {
            // 上限を超えたファイルは投稿できないので残さない
            let _ = std::fs::remove_file(&spec.output);
            bail!(
                tf!("書き出したファイル ({}) が大きさの上限 ({}) を超えました。{} 回書き直しても収まらなかったので、ファイルを消しました",
                bytes_label(bytes),
                bytes_label(plan.limit_bytes),
                RETRIES)
            );
        }
        eprintln!("動画サイト向け: {} が上限 {} を超えたので、映像のビットレートを下げて書き直します", bytes_label(bytes), bytes_label(plan.limit_bytes));
        shrink(&mut plan, bytes);
        attempt += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn src(w: u32, h: u32, fps: f64, seconds: f64) -> Source {
        Source { width: w, height: h, fps, seconds, channels: 2, sample_rate: 48000, bit_depth: BitDepth::Ten, color_space: ColorSpace::Bt709, bit_perfect: None }
    }

    fn opts(site: Site, account: Account) -> Options {
        Options { site, account, ..Default::default() }
    }

    /// 表: ユーザーの指示どおりの上限
    #[test]
    fn profile_table() {
        let y = profile(Site::YouTube, Account::Premium);
        assert_eq!((y.max_bytes, y.max_seconds, y.short_seconds, y.max_size), (256 * GB, 43200.0, Some(180.0), (7680, 4320)));
        assert_eq!(y.audio, AudioRule::Pcm);
        let nf = profile(Site::Niconico, Account::Free);
        let np = profile(Site::Niconico, Account::Premium);
        assert_eq!((nf.max_bytes, nf.max_seconds, nf.short_seconds, nf.max_size), (6 * GB, 21600.0, Some(180.0), (1280, 720)));
        assert_eq!((np.max_bytes, np.max_seconds, np.max_size), (6 * GB, 21600.0, (1920, 1080)));
        let xf = profile(Site::X, Account::Free);
        let xp = profile(Site::X, Account::Premium);
        assert_eq!((xf.max_bytes, xf.max_seconds, xf.short_seconds, xf.max_size, xf.pcm), (512 * MB, 140.0, None, (1280, 720), "pcm_s16le"));
        assert_eq!((xp.max_bytes, xp.max_seconds, xp.max_size, xp.pcm), (16 * GB, 14400.0, (3840, 2160), "pcm_s16le"));
        assert!(!Site::YouTube.has_accounts() && Site::Niconico.has_accounts() && Site::X.has_accounts());
        assert!(Site::YouTube.has_short() && Site::Niconico.has_short() && !Site::X.has_short());
        assert!(!Site::YouTube.has_high_quality() && Site::Niconico.has_high_quality() && !Site::X.has_high_quality());
    }

    /// 解像度: 上限を超えるときだけ縮める。縦長は縦の枠
    #[test]
    fn fit_sizes() {
        assert_eq!(fit_size((1280, 720), 3840, 2160), ((1280, 720), true));
        assert_eq!(fit_size((1280, 720), 2160, 3840), ((720, 1280), true));
        assert_eq!(fit_size((1280, 720), 1280, 720), ((1280, 720), false));
        assert_eq!(fit_size((1280, 720), 640, 360), ((640, 360), false));
        // 縦長は縦の枠に収まればそのまま (横長の枠なら縮めていた)
        assert_eq!(fit_size((1920, 1080), 1080, 1920), ((1080, 1920), false));
        // 正方形は横長の枠の短い辺に
        assert_eq!(fit_size((1280, 720), 1080, 1080), ((720, 720), true));
        // 8K VR (2:1) は 7680x4320 の枠に収める
        assert_eq!(fit_size((7680, 4320), 8192, 4096), ((7680, 3840), true));
    }

    /// 自動でショートにする条件: 縦型・正方形で 3 分以内 (ショートのないサイトでは入れない)
    #[test]
    fn short_auto_condition() {
        let y = profile(Site::YouTube, Account::Free);
        assert!(short_fits(y, &src(1080, 1920, 30.0, 180.0)));
        assert!(short_fits(y, &src(1080, 1080, 30.0, 59.0)));
        assert!(!short_fits(y, &src(1080, 1920, 30.0, 180.1)));
        assert!(!short_fits(y, &src(1920, 1080, 30.0, 30.0)));
        assert!(!short_fits(y, &src(1080, 1920, 30.0, 0.0)));
        assert!(short_fits(profile(Site::Niconico, Account::Premium), &src(720, 1280, 30.0, 60.0)));
        assert!(!short_fits(profile(Site::X, Account::Free), &src(720, 1280, 30.0, 60.0)));
    }

    /// ショートの解像度の上限: 縦型は縦向きの枠 (niconico 無料 720x1280)、正方形は枠の短い辺の正方形
    #[test]
    fn short_sizes() {
        for (acc, portrait, square) in [(Account::Free, (720, 1280), (720, 720)), (Account::Premium, (1080, 1920), (1080, 1080))] {
            let o = Options { short: true, ..opts(Site::Niconico, acc) };
            let p = profile(Site::Niconico, acc);
            assert_eq!(plan(p, &o, &src(2160, 3840, 30.0, 60.0)).unwrap().size, portrait, "{acc:?}");
            assert_eq!(plan(p, &o, &src(2160, 2160, 30.0, 60.0)).unwrap().size, square, "{acc:?}");
        }
        let o = Options { short: true, ..opts(Site::YouTube, Account::Free) };
        let y = profile(Site::YouTube, Account::Free);
        assert_eq!(plan(y, &o, &src(8640, 8640, 30.0, 60.0)).unwrap().size, (4320, 4320));
        assert_eq!(plan(y, &o, &src(2160, 3840, 30.0, 60.0)).unwrap().size, (2160, 3840));
    }

    /// 尺の上限: 超えたら書き出さない。ショートは 3 分
    #[test]
    fn duration_limits() {
        let x = profile(Site::X, Account::Free);
        assert!(plan(x, &opts(Site::X, Account::Free), &src(1920, 1080, 30.0, 140.0)).is_ok());
        let e = plan(x, &opts(Site::X, Account::Free), &src(1920, 1080, 30.0, 141.0)).unwrap_err();
        assert!(e.contains("2 分 20 秒"), "{e}");
        // サイトの名前は入れない (メインの窓の下の欄にも出るため)
        assert!(!e.contains("X (Twitter)"), "{e}");
        // NTSC: 1 フレームでも超えたら止める (180.013 秒)
        let short_ntsc = Options { short: true, ..opts(Site::Niconico, Account::Free) };
        let nf = profile(Site::Niconico, Account::Free);
        let e = plan(nf, &short_ntsc, &src(720, 1280, 30000.0 / 1001.0, 5395.0 * 1001.0 / 30000.0)).unwrap_err();
        assert!(e.contains("180.01 秒"), "{e}");
        assert!(plan(nf, &short_ntsc, &src(720, 1280, 30000.0 / 1001.0, 5394.0 * 1001.0 / 30000.0)).is_ok());
        let y = profile(Site::YouTube, Account::Free);
        let short = Options { short: true, ..opts(Site::YouTube, Account::Free) };
        assert!(plan(y, &short, &src(1080, 1920, 60.0, 180.0)).is_ok());
        // ショートは縦型・正方形だけ (横長は理由を出して止める)
        assert_eq!(plan(y, &short, &src(1920, 1080, 60.0, 30.0)).unwrap_err(), SHORT_NEEDS_PORTRAIT);
        assert!(plan(y, &short, &src(1080, 1080, 60.0, 30.0)).is_ok());
        assert!(short_allowed(1080, 1920) && short_allowed(1080, 1080) && !short_allowed(1920, 1080));
        let e = plan(y, &short, &src(1080, 1920, 60.0, 181.0)).unwrap_err();
        assert!(e.contains("ショート投稿") && e.contains("3 分"), "{e}");
        assert!(plan(y, &opts(Site::YouTube, Account::Free), &src(1080, 1920, 60.0, 181.0)).is_ok());
        // ビットパーフェクト: YouTube・niconico は素材と同じ形式の PCM (niconico は「高音質」に関わらず。64-bit float は断る)
        let bp = |s: PcmSample| Source { bit_perfect: Some(Ok(s)), ..src(1920, 1080, 30.0, 600.0) };
        assert_eq!(plan(y, &opts(Site::YouTube, Account::Free), &bp(PcmSample::S16)).unwrap().audio, Audio::Pcm("pcm_s16le"));
        assert_eq!(plan(y, &opts(Site::YouTube, Account::Free), &bp(PcmSample::F32)).unwrap().audio, Audio::Pcm("pcm_f32le"));
        assert_eq!(plan(y, &opts(Site::YouTube, Account::Free), &bp(PcmSample::F64)).unwrap().audio, Audio::Pcm("pcm_f64le"));
        let n = profile(Site::Niconico, Account::Free);
        for s in [PcmSample::S16, PcmSample::S24] {
            let pl = plan(n, &opts(Site::Niconico, Account::Free), &bp(s)).unwrap();
            assert_eq!((pl.audio, pl.audio_bps), (Audio::Pcm(s.pcm_codec()), 48000 * 2 * s.bytes() as u64 * 8));
        }
        // niconico は 64-bit float を断る (無料・プレミアムとも)
        for a in [Account::Free, Account::Premium] {
            let e = plan(profile(Site::Niconico, a), &opts(Site::Niconico, a), &bp(PcmSample::F64)).unwrap_err();
            assert!(e.contains("64-bit float"), "{e}");
        }
        assert!(plan(n, &opts(Site::Niconico, Account::Free), &bp(PcmSample::F32)).is_ok());
        // 6 時間で PCM 24-bit でも AAC にしない
        let long = Source { seconds: 6.0 * 3600.0, ..bp(PcmSample::S24) };
        assert!(plan(n, &opts(Site::Niconico, Account::Free), &long).map(|pl| pl.audio == Audio::Pcm("pcm_s24le")).unwrap_or_else(|e| e.contains("ビットパーフェクト")));
        // X は 16-bit・24-bit・32-bit float・64-bit float の 96 kHz 以下だけ
        let (xf, ox) = (profile(Site::X, Account::Free), opts(Site::X, Account::Free));
        let short_bp = |s: PcmSample, rate: u32| Source { seconds: 140.0, sample_rate: rate, ..bp(s) };
        assert_eq!(plan(xf, &ox, &short_bp(PcmSample::S16, 96000)).unwrap().audio, Audio::Pcm("pcm_s16le"));
        assert_eq!(plan(xf, &ox, &short_bp(PcmSample::S16, 44100)).unwrap().audio, Audio::Pcm("pcm_s16le"));
        assert_eq!(plan(xf, &ox, &short_bp(PcmSample::S24, 48000)).unwrap().audio, Audio::Pcm("pcm_s24le"));
        assert_eq!(plan(xf, &ox, &short_bp(PcmSample::F32, 96000)).unwrap().audio, Audio::Pcm("pcm_f32le"));
        assert_eq!(plan(xf, &ox, &short_bp(PcmSample::F64, 48000)).unwrap().audio, Audio::Pcm("pcm_f64le"));
        for s in [PcmSample::U8, PcmSample::S32] {
            assert!(plan(xf, &ox, &short_bp(s, 48000)).unwrap_err().contains("16-bit"), "{s:?}");
        }
        assert!(plan(xf, &ox, &short_bp(PcmSample::F32, 192000)).unwrap_err().contains("96 kHz"));
        for r in [176400, 192000] {
            assert!(plan(xf, &ox, &short_bp(PcmSample::S16, r)).unwrap_err().contains("96 kHz"));
        }
        let ng = Source { bit_perfect: Some(Err("書き出せない箇所".into())), ..src(1920, 1080, 30.0, 10.0) };
        assert_eq!(plan(y, &opts(Site::YouTube, Account::Free), &ng).unwrap_err(), "書き出せない箇所");
    }

    /// どの尺でも、見積もりの大きさ (映像の最大 × (尺 + バッファー) + 音声 + 容器) が上限の 97% 以下
    #[test]
    fn worst_case_fits_limit() {
        for p in PROFILES {
            for secs in [1.0, 10.0, 60.0, 139.0, 600.0, 3600.0, 4.0 * 3600.0, 6.0 * 3600.0, 12.0 * 3600.0] {
                if secs > p.max_seconds {
                    continue;
                }
                for hq in [false, true] {
                    let o = Options { site: p.site, account: p.account, high_quality: hq, ..Default::default() };
                    let pl = plan(p, &o, &src(3840, 2160, 60.0, secs)).unwrap_or_else(|e| panic!("{:?} {secs}: {e}", p.site));
                    let worst = pl.video_max_bps as f64 * (secs + VBV_SECONDS) / 8.0 + pl.audio_bps as f64 * secs / 8.0 + pl.overhead_bytes as f64;
                    assert!(worst <= p.max_bytes as f64 * 0.97 + 1.0, "{:?} {:?} {secs}: {worst}", p.site, p.account);
                    assert!(pl.video_max_bps <= MAX_VIDEO_BPS && pl.video_target_bps <= pl.video_max_bps);
                }
            }
        }
    }

    /// 音声: YouTube はいつも PCM。niconico・X は短ければ PCM、長ければ AAC、「高音質」なら PCM。プレミアムは PCM の範囲が広い
    #[test]
    fn audio_choice() {
        let y = profile(Site::YouTube, Account::Free);
        // YouTube はいつも 32-bit float (12 時間の 8K でも下げない)
        assert_eq!(plan(y, &opts(Site::YouTube, Account::Free), &src(7680, 4320, 60.0, 600.0)).unwrap().audio, Audio::Pcm("pcm_f32le"));
        assert_eq!(plan(y, &opts(Site::YouTube, Account::Free), &src(7680, 4320, 60.0, 12.0 * 3600.0)).unwrap().audio, Audio::Pcm("pcm_f32le"));
        // 12ch・192 kHz の 12 時間: 32-bit float では 256 GB に収まらないので書き出さない
        let many = Source { channels: 12, sample_rate: 192000, ..src(1920, 1080, 30.0, 12.0 * 3600.0) };
        assert!(plan(y, &opts(Site::YouTube, Account::Free), &many).unwrap_err().contains("256 GB"));
        let nf = profile(Site::Niconico, Account::Free);
        let o = opts(Site::Niconico, Account::Free);
        assert_eq!(plan(nf, &o, &src(1920, 1080, 30.0, 600.0)).unwrap().audio, Audio::Pcm("pcm_s16le"));
        // 6 時間の 1080 は AAC のどれでも映像に十分に残らないので 192kbps。4 時間 11 分の 720 は 256kbps で残る
        assert_eq!(plan(nf, &o, &src(1920, 1080, 30.0, 6.0 * 3600.0)).unwrap().audio, Audio::Aac(192));
        assert_eq!(plan(nf, &o, &src(1280, 720, 30.0, 4.0 * 3600.0 + 660.0)).unwrap().audio, Audio::Aac(256));
        // 「高音質」: 6 時間でも PCM 16-bit (AAC にしない)
        let hq = Options { high_quality: true, ..o };
        assert_eq!(plan(nf, &hq, &src(1920, 1080, 30.0, 6.0 * 3600.0)).unwrap().audio, Audio::Pcm("pcm_s16le"));
        assert_eq!(plan(nf, &hq, &src(1920, 1080, 30.0, 600.0)).unwrap().audio, Audio::Pcm("pcm_s16le"));
        // X (無料) の 2 分 20 秒は PCM 16-bit
        let xf = profile(Site::X, Account::Free);
        assert_eq!(plan(xf, &opts(Site::X, Account::Free), &src(1920, 1080, 60.0, 140.0)).unwrap().audio, Audio::Pcm("pcm_s16le"));
        // X: 4K 1 時間は、無料の上限では書けない尺だが、プレミアムでは PCM、4 時間なら AAC
        let xp = profile(Site::X, Account::Premium);
        let op = opts(Site::X, Account::Premium);
        assert_eq!(plan(xp, &op, &src(3840, 2160, 30.0, 3600.0)).unwrap().audio, Audio::Pcm("pcm_s16le"));
        assert_eq!(plan(xp, &op, &src(3840, 2160, 30.0, 4.0 * 3600.0)).unwrap().audio, Audio::Aac(192));
        // 境目は容量から: PCM 16-bit → AAC 320kbps → AAC 256kbps の順に、映像に十分なビットレートが残るか。尺が長いほど小さい形式になる
        let rank = |a: Audio| match a {
            Audio::Pcm(_) => 0,
            Audio::Aac(320) => 1,
            Audio::Aac(256) => 2,
            Audio::Aac(_) => 3,
            Audio::None => unreachable!("音声なしは選んでいない"),
        };
        let mut last = 0;
        let mut seen = [false; 4];
        for secs in (60..=6 * 3600).step_by(60) {
            let pl = plan(nf, &o, &src(1280, 720, 30.0, secs as f64)).unwrap();
            let enough = enough_bps(1280, 720, 30.0);
            let vm = |c| video_max(nf.max_bytes, secs as f64, pl.overhead_bytes, pcm_bps(c, 48000, 2));
            let va = |k| video_max(nf.max_bytes, secs as f64, pl.overhead_bytes, aac_bps(k, 2)) >= enough;
            let want = if vm("pcm_s16le") >= enough { 0 } else if va(320) { 1 } else if va(256) { 2 } else { 3 };
            assert_eq!(rank(pl.audio), want, "{secs}");
            assert!(rank(pl.audio) >= last, "{secs}");
            last = rank(pl.audio);
            seen[last] = true;
        }
        assert_eq!(seen, [true, true, true, true]);
    }

    /// 音声なし: 音声のぶんの大きさを使わず、ビットパーフェクトの決まり (サイトが受け取れない形式・書き出せない箇所) も関係ない
    #[test]
    fn no_audio() {
        for site in Site::ALL {
            for account in Account::ALL {
                let p = profile(site, account);
                let on = opts(site, account);
                let off = Options { no_audio: true, high_quality: true, dither: Some(true), ..on };
                let s = src(1280, 720, 30.0, 120.0);
                let (a, b) = (plan(p, &on, &s).unwrap(), plan(p, &off, &s).unwrap());
                assert_eq!((b.audio, b.audio_bps, b.audio_label().as_str()), (Audio::None, 0, "音声なし"));
                assert!(b.video_max_bps >= a.video_max_bps && b.size == a.size);
                let mut args = encoder_args(Encoder::Nvenc, &b, p.cq);
                crate::set_dither(&mut args, off.dither);
                assert_eq!(args.last().map(String::as_str), Some("-an"), "{args:?}");
                assert!(!args.iter().any(|x| x == "-c:a" || x == "-af"));
                for bp in [Err("書き出せない箇所".to_string()), Ok(PcmSample::F64)] {
                    assert_eq!(plan(p, &off, &Source { bit_perfect: Some(bp), sample_rate: 192000, ..s.clone() }).unwrap().audio, Audio::None);
                }
            }
        }
    }

    /// 色: SDR はどのサイトも 8-bit BT.709。HDR は YouTube で BT.2020 PQ / HLG・10 bpc のときだけ
    #[test]
    fn colors() {
        let cs = |c: ColorSpace, d: BitDepth| Source { color_space: c, bit_depth: d, ..src(1920, 1080, 30.0, 60.0) };
        let pl = |site: Site, s: &Source| plan(profile(site, Account::Free), &opts(site, Account::Free), s).unwrap();
        let shape = |p: &Plan| (p.color_out, p.bit_depth, p.color_in != p.color_out);
        use BitDepth::*;
        use ColorSpace::*;
        // SDR の 10 bpc はどのサイトも 8-bit (色空間はそのまま)
        for site in Site::ALL {
            assert_eq!(shape(&pl(site, &cs(Bt709, Ten))), (Bt709, Eight, false), "{site:?}");
        }
        // YouTube の HDR
        assert_eq!(shape(&pl(Site::YouTube, &cs(Bt2020Pq, Ten))), (Bt2020Pq, Ten, false));
        assert_eq!(shape(&pl(Site::YouTube, &cs(Bt2020Hlg, Ten))), (Bt2020Hlg, Ten, false));
        // 8 bpc の HDR は HDR に適さない → SDR に変換
        assert_eq!(shape(&pl(Site::YouTube, &cs(Bt2020Pq, Eight))), (Bt709, Eight, true));
        // niconico・X は HDR でも SDR に変換
        assert_eq!(shape(&pl(Site::Niconico, &cs(Bt2020Pq, Ten))), (Bt709, Eight, true));
        assert_eq!(shape(&pl(Site::X, &cs(Bt2020Hlg, Ten))), (Bt709, Eight, true));
        // BT.601・BT.2020 (SDR) も BT.709 に
        assert_eq!(shape(&pl(Site::YouTube, &cs(Bt601, Eight))), (Bt709, Eight, true));
        assert_eq!(shape(&pl(Site::YouTube, &cs(Bt2020, Ten))), (Bt709, Eight, true));
        // 引数: 色の情報・PQ のマスタリングディスプレイ (変換は合成でするので -vf は付けない)
        let has = |a: &[String], k: &str, v: &str| a.windows(2).any(|w| w[0] == k && w[1] == v);
        let a = color_args(&pl(Site::YouTube, &cs(Bt709, Eight)));
        assert!(!a.iter().any(|x| x == "-vf") && has(&a, "-color_trc", "bt709") && !a.iter().any(|x| x == "-mastering_display"), "{a:?}");
        let a = color_args(&pl(Site::YouTube, &cs(Bt2020Pq, Ten)));
        assert!(!a.iter().any(|x| x == "-vf") && has(&a, "-color_trc", "smpte2084") && has(&a, "-colorspace", "bt2020nc"), "{a:?}");
        let a = color_args(&pl(Site::YouTube, &cs(Bt2020Hlg, Ten)));
        assert!(has(&a, "-color_trc", "arib-std-b67") && !a.iter().any(|x| x == "-mastering_display"), "{a:?}");
        for c in [Bt2020Pq, Bt601, Bt2020] {
            let a = color_args(&pl(Site::Niconico, &cs(c, Ten)));
            assert!(!a.iter().any(|x| x == "-vf") && has(&a, "-color_primaries", "bt709") && has(&a, "-color_trc", "bt709") && has(&a, "-colorspace", "bt709"), "{a:?}");
        }
    }

    #[test]
    fn encoder_arg_shapes() {
        let pl = plan(profile(Site::X, Account::Free), &opts(Site::X, Account::Free), &src(1280, 720, 30.0, 60.0)).unwrap();
        let has = |a: &[String], k: &str, v: &str| a.windows(2).any(|w| w[0] == k && w[1] == v);
        let max = format!("{}k", pl.video_max_bps / 1000);
        let n = encoder_args(Encoder::Nvenc, &pl, 18);
        assert!(has(&n, "-c:v", "hevc_nvenc") && has(&n, "-cq", "18") && has(&n, "-maxrate", &max) && has(&n, "-tag:v", "hvc1") && has(&n, "-write_tmcd", "0") && has(&n, "-c:a", "pcm_s16le"), "{n:?}");
        let x = encoder_args(Encoder::X265, &pl, 18);
        assert!(has(&x, "-crf", "16") && has(&x, "-maxrate", &max), "{x:?}");
        let k = encoder_args(Encoder::Kvazaar, &pl, 18);
        assert!(has(&k, "-b:v", &format!("{}k", pl.video_target_bps / 1000)) && !k.iter().any(|a| a == "-maxrate"), "{k:?}");
        let aac = Plan { audio: Audio::Aac(320), ..pl.clone() };
        let a = encoder_args(Encoder::Qsv, &aac, 18);
        assert!(a.windows(2).any(|w| w[0] == "-c:a" && (w[1] == "aac" || w[1] == "aac_at")) && has(&a, "-b:a", "320k") && !a.iter().any(|x| x == "-ar"), "{a:?}");
        let low = Plan { audio: Audio::Aac(256), ..pl.clone() };
        assert!(has(&encoder_args(Encoder::Nvenc, &low, 18), "-b:a", "256k"));
        assert_eq!(Audio::Aac(256).label(), "AAC 256kbps");
        assert_eq!(Audio::Aac(192).label(), "AAC 192kbps");
        assert!(has(&encoder_args(Encoder::Nvenc, &Plan { audio: Audio::Aac(192), ..pl.clone() }, 18), "-b:a", "192k"));
        // 192 kHz の AAC は FFmpeg の AAC で 48 kHz に
        let hi = Plan { audio: Audio::Aac(320), sample_rate: 192000, ..pl };
        let a = encoder_args(Encoder::Nvenc, &hi, 18);
        assert!(has(&a, "-c:a", "aac") && has(&a, "-ar", "48000"), "{a:?}");
    }

    #[test]
    fn shrink_lowers_enough() {
        let mut pl = plan(profile(Site::X, Account::Free), &opts(Site::X, Account::Free), &src(1280, 720, 30.0, 100.0)).unwrap();
        let before = pl.video_max_bps;
        let over = pl.limit_bytes * 12 / 10;
        shrink(&mut pl, over);
        assert!(pl.video_max_bps < before * 10 / 12, "{before} → {}", pl.video_max_bps);
        assert!(pl.video_target_bps <= pl.video_max_bps);
    }

    #[test]
    fn labels_and_parse() {
        assert_eq!(bytes_label(512 * MB), "512 MB");
        assert_eq!(bytes_label(6 * GB), "6 GB");
        assert_eq!(bytes_label(256 * GB), "256 GB");
        assert_eq!(bytes_label(1_500_000_000), "1.5 GB");
        assert_eq!(duration_label(140.0), "2 分 20 秒");
        assert_eq!(duration_label(43200.0), "12 時間");
        assert_eq!(duration_label(180.0), "3 分");
        let o = Options::parse("niconico,premium,short,hq").unwrap();
        assert_eq!(o, Options { site: Site::Niconico, account: Account::Premium, short: true, high_quality: true, dither: None, no_audio: false });
        assert!(Options::parse("x,noaudio").unwrap().no_audio);
        assert_eq!(Options::parse("x,nodither").unwrap().dither, Some(false));
        assert_eq!(Options::parse("x,free,dither").unwrap().dither, Some(true));
        assert_eq!(Options::parse("x").unwrap(), opts(Site::X, Account::Free));
        assert!(Options::parse("nothing").is_none());
    }

    /// 実際に書き出す: 2560x1440 30 fps 2 秒の文字のタイムラインを、各サイトの設定で。形式・解像度・音声・大きさを確かめる。
    /// 小さな上限 (書き直しが要る) でも上限に収まるか。H.265 のエンコーダーがなければ飛ばす
    #[test]
    fn export_each_profile() {
        use lemonteavideo_core::command::Command;
        use lemonteavideo_core::Rational;
        let ff = lemonteavideo_media::builder::find_ffmpeg();
        if !ff.exists() {
            eprintln!("ffmpeg がないので飛ばす");
            return;
        }
        let st = lemonteavideo_core::SequenceSettings { width: 2560, height: 1440, frame_rate: Rational::integer(30), ..Default::default() };
        let mut ed = lemonteavideo_core::Editor::new(Project::new("t", st.clone()));
        let s = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: Some(st) }).unwrap().created[0].clone();
        let v = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: lemonteavideo_core::TrackKind::Video, name: "V1".into() }).unwrap().created[0].clone();
        let text = lemonteavideo_core::ClipSource::Text { text: "動画サイト".into(), style: Default::default() };
        ed.apply(Command::AddClip { timeline_id: s.clone(), track_id: v, source: text, start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::integer(2), link: None }).unwrap();
        let src = Source::of(&ed.project, &s).unwrap();
        let probe_plan = plan(profile(Site::X, Account::Free), &opts(Site::X, Account::Free), &src).unwrap();
        if pick_encoder(&ff, &probe_plan, 18).is_none() {
            eprintln!("H.265 のエンコーダーがないので飛ばす");
            return;
        }
        let out = std::env::temp_dir().join(format!("lemonteavideo-test-site-{}.mov", std::process::id()));
        let spec = ExportSpec {
            timeline_id: s.clone(),
            output: out.clone(),
            ffmpeg: ff.clone(),
            encoder_args: Vec::new(),
            range: None,
            size: None,
            use_proxy: false,
            decode: lemonteavideo_media::vram::DecodeMode::Cpu,
            cancel: None,
            chroma: None,
            bit_depth: None,
            chapters: false,
            gpu: None,
            frame_rate: None,
        };
        let cases = [
            (opts(Site::YouTube, Account::Free), (2560, 1440), "pcm_f32le"),
            (opts(Site::Niconico, Account::Free), (1280, 720), "pcm_s16le"),
            (opts(Site::Niconico, Account::Premium), (1920, 1080), "pcm_s16le"),
            (opts(Site::X, Account::Free), (1280, 720), "pcm_s16le"),
            (opts(Site::X, Account::Premium), (2560, 1440), "pcm_s16le"),
        ];
        for (o, size, pcm) in cases {
            let r = export(&ed.project, &spec, &o, |_| {}).unwrap_or_else(|e| panic!("{:?}: {e:#}", o));
            eprintln!("{}", r.summary());
            let info = lemonteavideo_media::probe::probe(&out).unwrap();
            let vi = info.video.unwrap();
            assert_eq!((vi.width, vi.height), size, "{o:?}");
            assert_eq!(vi.codec, "hevc", "{o:?}");
            assert_eq!(r.plan.audio, Audio::Pcm(pcm), "{o:?}");
            assert_eq!(info.audio.first().map(|a| a.codec.as_str()), Some(pcm), "{o:?}");
            // 映像と音声の 2 本だけ (タイムコードのトラックを入れない)
            let n = std::process::Command::new(ff.with_file_name("ffprobe.exe")).args(["-v", "error", "-show_entries", "stream=index", "-of", "csv=p=0"]).arg(&out).output();
            if let Ok(n) = n {
                assert_eq!(String::from_utf8_lossy(&n.stdout).lines().count(), 2, "{o:?}");
            }
            assert_eq!(std::fs::metadata(&out).unwrap().len(), r.bytes);
            assert!(r.bytes <= o.profile().max_bytes);
            assert_eq!(r.attempts, 1);
        }
        // 音声なし: 映像の 1 本だけ
        let r = export(&ed.project, &spec, &Options { no_audio: true, ..opts(Site::X, Account::Free) }, |_| {}).unwrap();
        eprintln!("{}", r.summary());
        assert!(r.summary().contains("音声なし") && r.report.no_audio);
        let info = lemonteavideo_media::probe::probe(&out).unwrap();
        assert!(info.audio.is_empty() && info.video.is_some_and(|v| v.codec == "hevc"));
        // HDR (BT.2020 PQ / HLG・10 bpc) のタイムライン: YouTube は HDR のまま (PQ はマスタリングディスプレイの情報も)、niconico は SDR に変換
        let probe_exe = ff.with_file_name("ffprobe.exe");
        for (cs, site, want) in [
            (ColorSpace::Bt2020Pq, Site::YouTube, ("bt2020", "smpte2084", "bt2020nc", "yuv420p10le")),
            (ColorSpace::Bt2020Hlg, Site::YouTube, ("bt2020", "arib-std-b67", "bt2020nc", "yuv420p10le")),
            (ColorSpace::Bt2020Pq, Site::Niconico, ("bt709", "bt709", "bt709", "yuv420p")),
        ] {
            let mut st = ed.project.sequence(&s).unwrap().settings.clone();
            st.color_space = cs;
            st.bit_depth = BitDepth::Ten;
            let mut e2 = lemonteavideo_core::Editor::new(ed.project.clone());
            e2.apply(Command::SetTimelineSettings { timeline_id: s.clone(), settings: st, adjust: None }).unwrap();
            let o = opts(site, Account::Free);
            let r = export(&e2.project, &spec, &o, |_| {}).unwrap_or_else(|e| panic!("{cs:?} {site:?}: {e:#}"));
            eprintln!("{}", r.summary());
            // 10 bpc を書けないエンコーダーでは 8 bpc になり、結果の文とお知らせがそう伝える
            let deep = r.plan.bit_depth == BitDepth::Ten;
            let hdr = want.3 != "yuv420p";
            assert_eq!(r.summary().contains("10 bpc"), hdr && deep, "{}", r.summary());
            if hdr {
                assert_eq!(r.report.encoder_note.as_deref().is_some_and(|n| n.contains("8 bpc")), !deep, "{:?}", r.report.encoder_note);
            }
            let pix = if deep { want.3 } else { "yuv420p" };
            if !probe_exe.exists() {
                continue;
            }
            let q = |entries: &str| {
                let o = std::process::Command::new(&probe_exe).args(["-v", "error", "-select_streams", "v:0", "-show_entries", entries, "-of", "default=nw=1:nk=1"]).arg(&out).output().unwrap();
                String::from_utf8_lossy(&o.stdout).lines().map(str::to_string).collect::<Vec<_>>()
            };
            assert_eq!(q("stream=color_primaries,color_transfer,color_space,pix_fmt"), {
                // ffprobe の並びは pix_fmt・color_space・color_transfer・color_primaries
                vec![pix.to_string(), want.2.to_string(), want.1.to_string(), want.0.to_string()]
            }, "{cs:?} {site:?}");
            let side = q("stream_side_data=side_data_type");
            assert_eq!(side.iter().any(|l| l.contains("Mastering display")), cs == ColorSpace::Bt2020Pq && site == Site::YouTube, "{cs:?} {site:?}: {side:?}");
        }
        // 小さな上限 (2 秒で 3 MB。容器の見積もりが 2 MB あるので、映像は 1.6 Mbps ほど・音声は AAC になる): 上限に収まる
        let tiny = Profile { max_bytes: 3 * MB, ..profile(Site::X, Account::Free).clone() };
        let o = Options { high_quality: false, ..opts(Site::X, Account::Free) };
        match export_profile(&ed.project, &spec, &tiny, &o, |_| {}) {
            Ok(r) => {
                eprintln!("小さな上限: {}", r.summary());
                assert!(matches!(r.plan.audio, Audio::Aac(_)), "{:?}", r.plan.audio);
                assert!(r.bytes <= 3 * MB);
            }
            Err(e) => {
                // 文字だけの画面は小さく収まるはずだが、収まらなければ理由を知らせる
                assert!(format!("{e:#}").contains("超えました"), "{e:#}");
            }
        }
        let _ = std::fs::remove_file(&out);
    }
}
