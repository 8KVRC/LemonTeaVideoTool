//! 「変換」と、動画編集の書き出しで共通の、映像の形式 (`Codec`): 名前と説明・作れる大きさとコマの数・色・エンコーダーの引数。
//! GPU で作る形式 (H.264・H.265・AV1) の引数は `presets`、そのほか (古い形式と、VP9・H.266) は `CpuJob`。VP9 は、web だけ QSV でも作る (`presets`)。

use crate::formats::Group;
use crate::presets;
use crate::still::Trc;
use crate::wmv_encoder;
use lemonteavideo_core::{ColorSpace, Rational};
use std::path::Path;

/// 色の印のない映像の色 (再生するソフトと同じように、大きさから決める)
pub fn untagged(w: u32, h: u32) -> ColorSpace {
    if w.max(h) <= 1024 && w.min(h) <= 576 { ColorSpace::Bt601 } else { ColorSpace::Bt709 }
}

/// 画質
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Quality {
    Fine,
    Standard,
    Small,
}

impl Quality {
    pub const ALL: [Quality; 3] = [Quality::Fine, Quality::Standard, Quality::Small];

    pub fn label(self) -> &'static str {
        match self {
            Quality::Fine => tr!("きれい"),
            Quality::Standard => tr!("標準"),
            Quality::Small => tr!("小さめ"),
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Quality::Fine => "fine",
            Quality::Standard => "standard",
            Quality::Small => "small",
        }
    }
}

/// 映像の形式
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Codec {
    H264,
    Hevc,
    Av1,
    /// H.266
    Vvc,
    Vp9,
    /// VP8 (WebM の最初の形式)
    Vp8,
    /// H.263+ (H.263 そのままでは、決まった 5 つの大きさしか書けない)
    H263,
    /// MPEG-2
    H262,
    H261,
    /// WMV 9 (OS に入っているエンコーダーで。なければ ffmpeg の WMV 8)
    Wmv,
    Vc1,
    /// MPEG-4 Part 2 (H.264 の前の世代)
    Mpeg4,
    /// 初代の Sorenson Video (SVQ1)
    Sorenson,
    Mpeg1,
    Cinepak,
}

impl Codec {
    /// 画面に並べる順 (見出しごとに、新しいものから。H.26x は先にまとめて、番号の順)
    pub const ALL: [Codec; 15] = [Codec::Av1, Codec::Vp9, Codec::Vp8, Codec::Vvc, Codec::Hevc, Codec::H264, Codec::H263, Codec::H262, Codec::H261, Codec::Vc1, Codec::Wmv, Codec::Mpeg4, Codec::Sorenson, Codec::Mpeg1, Codec::Cinepak];

    /// 設定ファイル・コマンドラインでの名前。ffprobe の名前と同じ
    pub fn id(self) -> &'static str {
        match self {
            Codec::H264 => "h264",
            Codec::Hevc => "hevc",
            Codec::Av1 => "av1",
            Codec::Vvc => "vvc",
            Codec::Vp9 => "vp9",
            Codec::Vp8 => "vp8",
            Codec::H263 => "h263",
            Codec::H262 => "mpeg2video",
            Codec::H261 => "h261",
            Codec::Wmv => "wmv3",
            Codec::Vc1 => "vc1",
            Codec::Mpeg4 => "mpeg4",
            Codec::Sorenson => "svq1",
            Codec::Mpeg1 => "mpeg1video",
            Codec::Cinepak => "cinepak",
        }
    }

    /// ffprobe の名前 `codec` の映像が、この形式か (WMV は、前の版の 7・8 も)
    pub fn is(self, codec: &str) -> bool {
        codec == self.id() || self == Codec::Wmv && matches!(codec, "wmv1" | "wmv2")
    }

    /// ffmpeg のエンコーダーの名前 (OS のエンコーダーの、このアプリでの名前も) から
    pub fn from_encoder(name: &str) -> Option<Codec> {
        if let Some(k) = wmv_encoder::Kind::from_encoder(name) {
            return Codec::ALL.into_iter().find(|c| c.os_encoder() == Some(k));
        }
        Some(match name {
            "libvvenc" => Codec::Vvc,
            "libvpx-vp9" | "vp9_qsv" => Codec::Vp9,
            "libvpx" | "vp8_vaapi" => Codec::Vp8,
            "h263p" | "h263" => Codec::H263,
            "mpeg2video" | "mpeg2_qsv" => Codec::H262,
            "h261" => Codec::H261,
            "wmv2" | "wmv1" => Codec::Wmv,
            "mpeg4" | "libxvid" => Codec::Mpeg4,
            "svq1" => Codec::Sorenson,
            "mpeg1video" => Codec::Mpeg1,
            "cinepak" => Codec::Cinepak,
            n if n.contains("264") => Codec::H264,
            n if n.contains("265") || n.starts_with("hevc") || n.contains("kvazaar") => Codec::Hevc,
            n if n.contains("av1") => Codec::Av1,
            _ => return None,
        })
    }

    /// 一覧の見出し
    pub fn group(self) -> Group {
        match self {
            Codec::Av1 | Codec::Vp9 | Codec::Vp8 => Group::Open,
            Codec::Vvc | Codec::Hevc => Group::Common,
            _ => Group::Legacy,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Codec::H264 => "H.264/AVC",
            Codec::Hevc => "H.265/HEVC",
            Codec::Av1 => "AV1",
            Codec::Vvc => "H.266/VVC",
            Codec::Vp9 => "VP9",
            Codec::Vp8 => "VP8",
            Codec::H263 => "H.263",
            Codec::H262 => "H.262/MPEG-2",
            Codec::H261 => "H.261",
            Codec::Wmv => "WMV",
            Codec::Vc1 => "VC-1",
            Codec::Mpeg4 => "MPEG-4 Part 2",
            Codec::Sorenson => "Sorenson Video",
            Codec::Mpeg1 => "MPEG-1",
            Codec::Cinepak => "Cinepak",
        }
    }

    /// 一覧でマウスを乗せたとき・選んだときの説明
    pub fn desc(self) -> &'static str {
        match self {
            Codec::Av1 => tr!("H.265 と同じくらい小さくなる、新しい形式。最近の機器で再生できる"),
            Codec::Vp9 => tr!("AV1 の前の形式。WebM によく使われる。CPU で作るので時間がかかる"),
            Codec::Vp8 => tr!("WebM の最初の形式。昔の Web ブラウザーでも再生できる。CPU で作るので時間がかかる。同じ画質なら、大きさは H.265 の 3 倍ほど"),
            Codec::Vvc => tr!("H.265 の半分ほどの大きさになる。CPU で作るのでとても時間がかかり、再生できる機器やソフトはまだ少ない"),
            Codec::Hevc => tr!("H.264 の半分ほどの大きさになる。最近のスマートフォンや PC で再生できる"),
            Codec::H264 => tr!("ほとんどの機器で再生できる。同じ画質なら、大きさは H.265 の 2 倍ほど"),
            Codec::Vc1 => tr!("WMV をもとにした規格。古い Windows のソフトや機器向け。同じ画質なら、大きさは H.265 の 2 倍ほど"),
            Codec::Wmv => tr!("古い Windows のソフト向け。同じ画質なら、大きさは H.265 の 2 倍ほど"),
            Codec::H263 => tr!("AVI で使う、とても古い機器やソフト向けの形式。同じ画質なら、大きさは H.265 の 3 倍ほど。2K まで"),
            Codec::H262 => tr!("MPG で使う、DVD や昔のテレビ放送の形式。同じ画質なら、大きさは H.265 の 3 倍ほど。2K まで"),
            Codec::Mpeg4 => tr!("H.264 の前の世代の形式。昔の AVI や携帯電話の動画に使われた。同じ画質なら、大きさは H.265 の 2 倍ほど"),
            Codec::Sorenson => tr!("昔の MOV で使われた形式。色は粗くなる。CPU で作るので時間がかかる。2K まで"),
            Codec::Mpeg1 => tr!("MPG で使う、ビデオ CD の形式。同じ画質なら、大きさは H.265 の 3 倍ほど。2K まで"),
            Codec::Cinepak => tr!("1990 年代の AVI や MOV で使われた形式。画質は低めで、作るのにとても時間がかかる。2K まで"),
            Codec::H261 => tr!("昔のテレビ電話の形式。352x288 の 30 fps までで、余った所は黒い帯になる"),
        }
    }

    /// 同じ見た目に要るビットレートの、H.265 に対する割合。同じ録画を低いビットレートで作り、VMAF が同じになる所で比べた
    /// (AV1 は 4K の録画で、同じ SSIM のときの大きさから)
    pub fn weight(self) -> f64 {
        match self {
            Codec::H264 => 2.3,
            Codec::Hevc => 1.0,
            Codec::Av1 => 0.9,
            Codec::Vvc => 0.45,
            Codec::Vp9 => 0.9,
            // H.264 の 1.3〜1.7 倍 (録画 3 本の 2K)
            Codec::Vp8 => 3.4,
            Codec::H263 => 3.5,
            Codec::H262 | Codec::Mpeg1 => 3.2,
            Codec::H261 => 2.5,
            Codec::Mpeg4 => 2.4,
            Codec::Wmv | Codec::Vc1 => 1.8,
            // 大きさは決められない (`Codec::sizable`)
            Codec::Sorenson | Codec::Cinepak => 1.0,
        }
    }

    /// 画質の値 (エンコーダーの目盛り。WMV・VC-1 だけは、大きいほどきれい)。書き出しにもある H.264・AV1 の「標準」は、書き出しと同じ値。
    /// ほかの「標準」は、同じ録画で、H.265 の「標準」と見た目 (VMAF) がだいたい同じになる値
    pub fn quality(self, q: Quality) -> u32 {
        let around = |base: u32, more: u32| [base - 4, base, base + more];
        let [fine, standard, small] = match self {
            Codec::H264 => around(preset_cq("legacy"), 5),
            Codec::Hevc => around(HEVC_CQ, 5),
            Codec::Av1 => around(preset_cq("web"), 7),
            Codec::Vvc => [16, 20, 25],
            Codec::Vp9 => [10, 15, 23],
            // H.264 の値と、見た目 (VMAF) が同じになる値 (録画 3 本の 2K の平均。標準は、どちらも 97.0〜97.1)
            Codec::Vp8 => [4, 8, 20],
            Codec::H263 | Codec::H262 | Codec::H261 | Codec::Mpeg4 | Codec::Mpeg1 | Codec::Sorenson => [2, 3, 5],
            Codec::Cinepak => [1, 3, 8],
            Codec::Wmv | Codec::Vc1 => [98, 95, 90],
        };
        match q {
            Quality::Fine => fine,
            Quality::Standard => standard,
            Quality::Small => small,
        }
    }

    /// 作れる、いちばん大きい枠 (横長の向き) と、その呼び名。None は 8K まで (GPU のエンコーダーの上限)
    pub fn most(self) -> Option<((u32, u32), &'static str)> {
        match self {
            Codec::H264 => Some(((3840, 2160), "4K")),
            // 規格の上限は、H.263 が 2048x1152、H.262 が 1920x1152 (MPEG-1 も同じにする)。Sorenson Video は 4K でエンコーダーが落ちる。
            // Cinepak は 2K でも、とても遅い
            Codec::H263 | Codec::H262 | Codec::Mpeg1 | Codec::Sorenson | Codec::Cinepak => Some(((1920, 1080), "2K")),
            // 書けるのは 352x288 と 176x144 だけ
            Codec::H261 => Some(((352, 288), "352x288")),
            _ => None,
        }
    }

    /// 幅と高さは、この数の倍数
    pub fn grid(self) -> u32 {
        if matches!(self, Codec::H263 | Codec::Cinepak) { 4 } else { 2 }
    }

    /// 枠 `class` に、縦横比を保って収めた、この形式で作れる大きさ (`fit`)
    pub fn fit(self, class: (u32, u32), size: (u32, u32)) -> (u32, u32) {
        let g = self.grid();
        let s = fit(class, size, g);
        match self {
            // 規格の上限の枠は、縦長の映像でも横長のまま
            Codec::H263 | Codec::H262 | Codec::Mpeg1 if s.0 > 1920 || s.1 > 1152 => inside((1920, 1080), size, g),
            // 絵の大きさではなく、黒い帯も入れた大きさ (`Work::frame`)
            Codec::H261 => if class.0.min(class.1) <= 240 || size.0 <= 176 && size.1 <= 144 { (176, 144) } else { (352, 288) },
            _ => s,
        }
    }

    /// 大きさ `want` を、この形式で作れる大きさにする (縦横比はそのまま。大きくはしない)
    pub fn size(self, want: (u32, u32)) -> (u32, u32) {
        match self.most() {
            // 決まった 2 つの大きさのどちらかは、`want` で決まる
            Some((most, _)) if self != Codec::H261 => self.fit(most, want),
            _ => self.fit((want.0.max(want.1), want.0.min(want.1)), want),
        }
    }

    /// 1 秒のコマの数を、この形式で書けるものにする
    pub fn rate(self, r: Rational) -> Rational {
        self.rate_up_to(r, None)
    }

    /// `rate` を、`most` までの中で決める
    pub fn rate_up_to(self, r: Rational, most: Option<Rational>) -> Rational {
        let f = r.as_f64();
        match self {
            _ if f <= 0.0 => r,
            Codec::H261 => evenly(r, 30.01),
            // 決まった 8 つだけ
            Codec::H262 | Codec::Mpeg1 => {
                let list = [(24000, 1001), (24, 1), (25, 1), (30000, 1001), (30, 1), (50, 1), (60000, 1001), (60, 1)].map(|(n, d)| Rational::new(n, d));
                let list: Vec<Rational> = list.into_iter().filter(|x| most.is_none_or(|m| *x <= m)).collect();
                let off = |x: &Rational| (x.as_f64() / f - 1.0).abs();
                let whole = |x: Rational| x.den() == 1;
                // ほぼ同じ数 → 同じコマをくり返す (15 は 30 に) → 間引く (120 は 60 に) → 足りる、いちばん少ない数
                let near = list.iter().copied().filter(|x| off(x) < 0.01).min_by(|a, b| off(a).total_cmp(&off(b)));
                near.or_else(|| list.iter().copied().find(|x| whole(*x / r)))
                    .or_else(|| list.iter().rev().copied().find(|x| whole(r / *x) && f / x.as_f64() < 3.5))
                    // (20 は 23.976 でなく 24 に。くり返すコマの間隔がそろう)
                    .or_else(|| list.iter().copied().find(|x| x.as_f64() >= f && (whole(*x) || !whole(r))))
                    .or_else(|| list.last().copied())
                    .unwrap_or(Rational::integer(60))
            }
            _ => r,
        }
    }

    /// HDR・10 ビットを書けるか
    pub fn deep(self) -> bool {
        matches!(self, Codec::Hevc | Codec::Av1 | Codec::Vvc | Codec::Vp9)
    }

    /// できあがりの色。HDR を書けない形式は SDR に。H.263・WMV・VC-1 など古い形式は、色の印を書けない入れ物 (AVI・WMV) に入れたり、
    /// 印を見ない機器で再生したりするもので、色は大きさから決められるので、それに合わせる
    pub fn color(self, from: ColorSpace, size: (u32, u32)) -> ColorSpace {
        match self {
            c if c.deep() => from,
            Codec::H264 => ColorSpace::Bt709,
            // 規格で BT.601 と決まっている (再生する側は、コンテナの印や大きさにかかわらず、BT.601 で読む)
            Codec::Vp8 => ColorSpace::Bt601,
            _ => untagged(size.0, size.1),
        }
    }

    /// いつも CPU で作るか (時間がかかる。VP9 は、web だけ QSV でも作る)
    pub fn on_cpu(self) -> bool {
        !matches!(self, Codec::H264 | Codec::Hevc | Codec::Av1)
    }

    /// 短く区切って同時に作るか (`parts`)
    pub fn in_parts(self) -> bool {
        matches!(self, Codec::Sorenson | Codec::Cinepak)
    }

    /// できあがりの大きさを決められるか (エンコーダーに、ビットレートの指定がないものがある)
    pub fn sizable(self) -> bool {
        !matches!(self, Codec::Sorenson | Codec::Cinepak)
    }

    /// OS に入っているエンコーダー
    pub fn os_encoder(self) -> Option<wmv_encoder::Kind> {
        match self {
            Codec::Wmv => Some(wmv_encoder::Kind::Wmv9),
            Codec::Vc1 => Some(wmv_encoder::Kind::Vc1),
            _ => None,
        }
    }

    /// この PC で作れるか (VC-1 は、OS に入っているエンコーダーだけ。H.266 は、エンコーダーを入れていない版がある。ほかの形式は、作るときに確かめる)
    pub fn available(self) -> bool {
        match self {
            Codec::Vc1 => wmv_encoder::available(wmv_encoder::Kind::Vc1),
            Codec::Vvc => !lemonteavideo_core::edition::LEGACY,
            _ => true,
        }
    }

    /// キーフレームの間隔 (コマ。見込みの計算に使う)
    pub fn key_gap(self, fps: f64) -> f64 {
        match self {
            Codec::Vvc | Codec::Wmv | Codec::Vc1 => KEY_SECONDS * fps,
            Codec::H262 | Codec::Mpeg1 => (fps / 2.0).round().max(1.0),
            Codec::H261 => 120.0,
            Codec::Sorenson | Codec::Cinepak => 30.0,
            // ffmpeg の既定
            _ => 250.0,
        }
    }
}

/// キーフレームの間隔を秒で決める形式の、その長さ
pub const KEY_SECONDS: f64 = 4.0;

/// 絵に掛けること
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Work {
    /// 元の直し (インターレース解除・レターボックスの切り抜き。ffmpeg のフィルター)
    pub fx: Option<String>,
    /// 正方形の画素で書く (割り切れない大きさに縮めると、わずかに横長の印が付くので、比率を直さない映像だけ付けない)
    pub square: bool,
    /// ffmpeg が回す (縦撮りなど)
    pub turned: bool,
    /// 元の映像が 10 ビット以上か
    pub deep: bool,
    /// HDR から SDR にする (元の曲線)
    pub tone: Option<Trc>,
    pub from: ColorSpace,
    pub to: ColorSpace,
    pub full_range: bool,
    /// 元の画素が RGB（YUV にするときの行列を決める。決めないと BT.601 で計算され、BT.709 の印と合わずに色がずれる）
    pub rgb: bool,
    /// 色の印を書く (元に印がないとき・色を変えたとき。ffmpeg は、元のコマの印が「不明」だと、`-color_primaries` などを指定しても不明のまま書く)
    pub tag: bool,
    /// コマを間引いたあとの、1 秒の数
    pub thin: Option<Rational>,
    /// 元の大きさ
    pub source: (u32, u32),
    /// 決まった大きさの中に、黒い帯を付けて収める (H.261)。直したあとの、元の映像の大きさ
    pub frame: Option<(u32, u32)>,
}

/// swscale の正確な計算。色の行列を変えるとき・RGB にするときに付けないと、切り捨てが重なって、暗い所が 3 段ほど沈む
pub const EXACT: &str = "+accurate_rnd+full_chroma_int+full_chroma_inp";

/// `scale` に付ける、RGB を色空間 `to` の YUV (狭い範囲) にする指定
pub fn rgb_to_yuv(to: ColorSpace) -> String {
    let m = match to {
        ColorSpace::Bt601 => "bt601",
        ColorSpace::Bt709 => "bt709",
        _ => "bt2020",
    };
    format!(":out_color_matrix={m}:out_range=tv")
}

impl Work {
    /// できあがりの色の印 (原色・曲線・行列)。BT.601 に直したものは、行列だけが変わっている
    pub fn tags(&self) -> (&'static str, &'static str, &'static str) {
        if self.to == ColorSpace::Bt601 && self.from != self.to { ("bt709", "bt709", "smpte170m") } else { self.to.ffmpeg_tags() }
    }

    /// 絵のあとに付ける、画素の形と色の印
    pub fn marks(&self) -> Vec<String> {
        let mut v = Vec::new();
        if self.square {
            v.push("setsar=1".into());
        }
        if self.tag {
            let (p, t, m) = self.tags();
            v.push(format!("setparams=range=tv:color_primaries={p}:color_trc={t}:colorspace={m}"));
        }
        v
    }

    /// 大きさと形式を変えるだけで、GPU の上で済むか
    pub fn on_gpu(&self) -> bool {
        self.fx.is_none() && !self.turned && self.tone.is_none() && !self.full_range && !self.rgb && self.from == self.to
    }

    /// CPU で掛けるフィルター。`pix_fmt` は、できあがりの画素の形式、`lut` は `tone` のときの LUT のファイル
    pub fn cpu(&self, out: (u32, u32), pix_fmt: &str, lut: Option<&Path>) -> String {
        let (w, h) = self.frame.map_or(out, |f| inside(out, f, 2));
        let mut v: Vec<String> = self.fx.iter().cloned().collect();
        let old = self.to == ColorSpace::Bt601;
        if let Some(r) = self.thin {
            v.push(format!("fps={}/{}", r.num(), r.den()));
        }
        match (self.tone, lut) {
            // 縮めてから、RGB にして LUT を掛ける (小さいほうが速い)
            (Some(_), Some(lut)) => v.extend([
                format!("zscale=w={w}:h={h}:filter=lanczos"),
                // 行列の印のない HDR (曲線だけを書いたもの) もあるので、元の色は、読むと決めたとおりに渡す
                format!("zscale=matrixin=2020_ncl:rangein={}:matrix=gbr:range=full", if self.full_range { "full" } else { "limited" }),
                // 透過のあるコマは、透過の面も残す
                if pix_fmt.starts_with("yuva") { "format=gbrap16le" } else { "format=gbrp16le" }.into(),
                format!("lut3d=file='{}':interp=tetrahedral", lut.to_string_lossy().replace('\\', "/").replace(':', "\\:").replace('\'', "'\\\\\\''")),
                "setparams=color_primaries=bt709:color_trc=bt709:colorspace=gbr".into(),
                format!("zscale=matrix={}:range=limited", if old { "170m" } else { "709" }),
            ]),
            // SDR の広い色域: 原色も変える
            _ if self.from == ColorSpace::Bt2020 && self.to != self.from => v.push(format!("zscale=w={w}:h={h}:filter=lanczos:primariesin=2020:transferin=709:matrixin=2020_ncl:primaries=709:transfer=709:matrix={}:range=limited", if old { "170m" } else { "709" })),
            _ => {
                let mut s = format!("scale=w={w}:h={h}:flags=lanczos{}", if self.from == self.to && !self.rgb { "" } else { EXACT });
                if self.rgb {
                    s.push_str(&rgb_to_yuv(self.to));
                } else if self.from != self.to {
                    s.push_str(if old { ":in_color_matrix=bt709:out_color_matrix=bt601" } else { ":in_color_matrix=bt601:out_color_matrix=bt709" });
                }
                if self.full_range && !self.rgb {
                    s.push_str(":in_range=full:out_range=limited");
                }
                v.push(s);
            }
        }
        v.push(format!("format={pix_fmt}"));
        if (w, h) != out {
            v.push(format!("pad={}:{}:(ow-iw)/2:(oh-ih)/2", out.0, out.1));
        }
        v.extend(self.marks());
        v.join(",")
    }

    /// CUDA の上で掛けるフィルター
    pub fn cuda(&self, (w, h): (u32, u32), deep: bool) -> String {
        let mut v = Vec::new();
        if let Some(r) = self.thin {
            v.push(format!("fps={}/{}", r.num(), r.den()));
        }
        // 10 ビットの映像を 8 ビットにするとき: GPU の上で変えると端数を捨てるだけなので、縮めてから取り出して、CPU で (ディザを掛けて) 丸める
        let round = self.deep && !deep;
        v.push(crate::hw::cuda_scale(self.source.0, self.source.1, w, h, if deep || round { "p010le" } else { "yuv420p" }));
        if round {
            v.extend(["hwdownload".to_string(), "format=p010le".to_string(), "format=yuv420p".to_string()]);
        }
        v.extend(self.marks());
        v.join(",")
    }
}

/// `rate` を、割り切れる数で `most` より少なくする (60 は 30、50 は 25)
pub fn evenly(rate: Rational, most: f64) -> Rational {
    (1..).map(|n| rate / Rational::integer(n)).find(|x| x.as_f64() < most).unwrap_or(rate)
}

/// 書き出しのプリセット `id` の画質 (-cq)
pub fn preset_cq(id: &str) -> u32 {
    presets::find(id).and_then(|p| p.args.windows(2).find(|w| w[0] == "-cq").and_then(|w| w[1].parse().ok())).unwrap_or(23)
}

/// 書き出しの legacy の上限を超える大きさか (「どこでも再生」では、元のままにできない)
pub fn over_legacy((w, h): (u32, u32)) -> bool {
    presets::find("legacy").is_some_and(|p| presets::over_max(p, (w, h)))
}

pub fn even((w, h): (u32, u32)) -> (u32, u32) {
    ((w & !1).max(2), (h & !1).max(2))
}

/// 枠 `class` (横長の向き。縦長の映像なら縦にする) に、縦横比を保って収める。大きくはしない。`grid` の倍数の、いちばん近い大きさにする
pub fn fit(class: (u32, u32), (w, h): (u32, u32), grid: u32) -> (u32, u32) {
    inside(if h > w { (class.1, class.0) } else { class }, (w, h), grid)
}

/// `most` に収まる 16 の倍数の大きさ: 縦横比 `w`:`h` とのずれが 1.3% までのうち、いちばん大きいもの (なければ、ずれのいちばん小さいもの)。
/// 昔の DVD プレーヤーや画面の描き方には、16 の倍数でないと乱れるものがある (昔の AVI に 720x400 や 624x352 が多いのも、そのため)
pub fn sixteens(most: (u32, u32), (w, h): (u32, u32)) -> (u32, u32) {
    let aspect = w as f64 / h.max(1) as f64;
    let rows = |x: u32| [0, 1].map(|n| ((x as f64 / aspect / 16.0) as u32 + n) * 16);
    let all = (1..=most.0 / 16).map(|n| n * 16).flat_map(|x| rows(x).map(|y| (x, y))).filter(|s| s.1 > 0 && s.1 <= most.1);
    let score = |s: &(u32, u32)| match (s.0 as f64 / s.1 as f64 / aspect - 1.0).abs() {
        off if off <= 0.013 => (s.0 * s.1) as f64,
        off => -off,
    };
    all.max_by(|a, b| score(a).total_cmp(&score(b))).unwrap_or((16, 16))
}

/// `fit` の、枠の向きを変えないもの
pub fn inside((bw, bh): (u32, u32), (w, h): (u32, u32), grid: u32) -> (u32, u32) {
    if w <= bw && h <= bh {
        return ((w / grid * grid).max(grid), (h / grid * grid).max(grid));
    }
    let k = (bw as f64 / w as f64).min(bh as f64 / h as f64);
    let near = |v: f64, most: u32| ((v * k / grid as f64).round() as u32 * grid).clamp(grid, most / grid * grid);
    (near(w as f64, bw), near(h as f64, bh))
}

/// H.265 の、標準の画質 (-cq)。同じ録画で、legacy の H.264 の 21 と見た目 (VMAF) が同じで、4 割ほど小さい
pub const HEVC_CQ: u32 = 23;

/// CPU で作る VP9 (libvpx) の引数。`most` は、ビットレートの上限 (なければ、画質だけで決める)
pub fn vp9_args(crf: u32, most: Option<u64>) -> Vec<String> {
    let most = most.map_or("0".to_string(), |b| format!("{}k", (b / 1000).max(1)));
    ["-c:v", "libvpx-vp9", "-crf", &crf.to_string(), "-b:v", &most, "-deadline", "good", "-cpu-used", "4", "-row-mt", "1", "-tile-columns", "4", "-g", "250"].map(String::from).to_vec()
}

/// VP8 を作る速さ (`-cpu-used`)。古い PC の CPU だけで作る版は、2.5 倍ほど速い 5 (1〜2 割大きくなる)
pub const VP8_SPEED: &str = if lemonteavideo_core::edition::LEGACY { "5" } else { "2" };

/// CPU で作る VP8 (libvpx) の引数。`cap` は、大きさを決めるときの (平均, 最大) ビットレート。
/// VP8 には、画質だけで決める作り方がないので、平均をとても高くしておいて、-crf で「これよりきれいにはしない」ことで決める。
/// 速さ (`-cpu-used`) は、2 だと、5 より 1〜2 割小さくなる (時間は 2.5 倍ほど)。`-slices` は、大きくなるだけで速くならない
pub fn vp8_args(crf: u32, cap: Option<(u64, u64)>) -> Vec<String> {
    let k = |b: u64| format!("{}k", (b / 1000).max(1));
    let (mean, most) = cap.map_or(("200M".to_string(), vec![]), |(mean, max)| (k(mean), vec!["-maxrate".to_string(), k(max), "-bufsize".to_string(), k(max * 2)]));
    let v = ["-c:v", "libvpx", "-crf", &crf.to_string(), "-b:v", &mean].map(String::from);
    [&v[..], &most, &["-deadline", "good", "-cpu-used", VP8_SPEED, "-g", "250"].map(String::from)].concat()
}

/// `presets` にない形式 (`Codec::on_cpu`) の、エンコーダーの引数を決めるもの
#[derive(Clone, Debug)]
pub struct CpuJob<'a> {
    pub codec: Codec,
    /// 入れ物の拡張子
    pub ext: &'a str,
    pub size: (u32, u32),
    pub rate: Rational,
    /// 長さ (秒。大きさを決めるときに、ビットレートをならす長さを決める)
    pub seconds: f64,
    /// 画質 (`Codec::quality`)
    pub cq: u32,
    /// 昔の DVD プレーヤーなどで再生できる範囲で作る (`Combo::Avi`)
    pub player: bool,
    /// 大きさを決めるときの、映像の (平均, 最大) ビットレート
    pub cap: Option<(u64, u64)>,
}

impl CpuJob<'_> {
    /// `-c:v` からの引数。どれも CPU で作る。上限があるときは、平均ビットレートで。`spare` は、OS のエンコーダーが使えないときの代わり (WMV 8)
    pub fn args(&self, spare: bool) -> Option<Vec<String>> {
        let fps = self.rate.as_f64().max(1.0);
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<String>>();
        let k = |bps: u64| format!("{}k", (bps / 1000).max(1));
        let q = self.cq.to_string();
        // DivX 対応の DVD プレーヤーなどの、最大ビットレートと、再生する側のバッファー (ビット)。細かい絵で超えると、再生が途切れる
        // (1 秒に数コマしかない動画では、1 コマがバッファーに収まらず作れないので、決めない)
        let player = self.player.then_some((4_854_000, 3_145_728)).filter(|_| self.rate.as_f64() >= 5.0);
        // H.261〜H.263・WMV 8: `-mbd rd -trellis 1` で 1 割ほど小さくなる
        let old = |enc: &str, q: &str| {
            let rate = match (self.cap, player) {
                (None, None) => s(&["-q:v", q]),
                // 画質を固定するときも、平均を上限いっぱいにしておいて、-qmin で「これよりきれいにはしない」ことで決める (-q:v では上限が効かない)
                (cap, _) => {
                    let (most, buffer) = player.unwrap_or((u64::MAX, u64::MAX));
                    let (target, max) = cap.map_or((most, most), |(target, max)| (target.min(most), max.min(most)));
                    s(&["-b:v", &k(target), "-maxrate", &k(max), "-bufsize", &k((max * 2).min(buffer)), "-qmin", q])
                }
            };
            [s(&["-c:v", enc]), rate, s(&["-g", &(self.codec.key_gap(fps) as u32).to_string(), "-mbd", "rd", "-trellis", "1"])].concat()
        };
        if let Some(kind) = self.codec.os_encoder().filter(|_| !spare) {
            let rate = match self.cap {
                // ならす長さは 5 秒 (短い動画では、長さの 4 分の 1 まで)
                Some((target, _)) => s(&["-rate_control", "cbr", "-b:v", &k(target), "-bufsize", &k((target as f64 * (self.seconds / 4.0).clamp(1.0, 5.0)) as u64)]),
                None => s(&["-rate_control", "quality", "-quality", &q]),
            };
            return Some([s(&["-c:v", kind.encoder()]), rate, s(&["-r", &format!("{}/{}", self.rate.num(), self.rate.den())])].concat());
        }
        match (self.codec, spare) {
            // VVenC。はじめのコマをキーフレームにする (既定では、はじめのキーフレームが 0.5 秒目あたりになり、始まりがずれていると読むソフトがある)。
            // キーフレームの間隔は、既定の 1 秒より長くすると 1 割ほど小さくなる。
            // ifp=1 (1 つのコマの中も並べて進める) は、欠けを防ぐため: ないと、2 秒より短くて絵がずっと同じ動画 (真っ黒など) で、
            // 1 コマも書かれずに成功で終わることがある (はじめの 1 コマが出る前に入力が終わると、残りを取り出すのを ffmpeg がやめてしまう)
            (Codec::Vvc, false) => {
                let rate = match self.cap {
                    Some((target, _)) => s(&["-b:v", &k(target)]),
                    None => s(&["-qp", &q]),
                };
                Some([s(&["-c:v", "libvvenc", "-preset", "faster"]), rate, s(&["-vvenc-params", &format!("poc0idr=1:refreshsec={KEY_SECONDS}:ifp=1")])].concat())
            }
            // 平均は 1〜3 割超えることがあるので、少し低めに
            (Codec::Vp9, false) => Some(vp9_args(self.cq, self.cap.map(|(target, _)| target * 9 / 10))),
            (Codec::Vp8, false) => Some(vp8_args(self.cq, self.cap)),
            (Codec::H263, false) => Some(old("h263p", &q)),
            (Codec::H261, false) => Some(old("h261", &q)),
            (Codec::Mpeg4, false) => {
                // AVI の印は、ffmpeg の既定の FMP4 だと、古い機器やソフトが開けない
                let tag = if self.ext == "avi" { s(&["-tag:v", "XVID"]) } else { vec![] };
                Some([old("mpeg4", &q), tag].concat())
            }
            (Codec::H262 | Codec::Mpeg1, false) => {
                // 規格の段階 (大きさで決まる) ごとの、最大ビットレートと、再生する側のバッファー (ビット)。守らないと、MPG で機器のバッファーが足りなくなる。
                // 画質を固定するときも、平均を上限いっぱいにしておいて、-qmin で「これよりきれいにはしない」ことで決める (-q:v では上限が効かない)
                let blocks = (self.size.0.div_ceil(16) * self.size.1.div_ceil(16)) as f64;
                let (most, buffer) = match self.size {
                    // MPEG-1 には、どの機器でも再生できるように決めた範囲がある (396 マクロブロック・30 fps まで)。収まる大きさなら、それを守る
                    _ if self.codec == Codec::Mpeg1 && blocks <= 396.0 && fps <= 30.0 && blocks * fps <= 9900.0 => (1_856_000, 327_680),
                    (w, h) if w <= 720 && h <= 576 => (15_000_000, 1_835_008),
                    (w, h) if w <= 1440 && h <= 1152 => (60_000_000, 7_340_032),
                    _ => (80_000_000, 9_781_248),
                };
                let (target, max) = self.cap.map_or((most, most), |(target, max)| (target.min(most), max.min(most)));
                let gap = (self.codec.key_gap(fps) as u32).to_string();
                Some(s(&["-c:v", self.codec.id(), "-b:v", &k(target), "-maxrate", &k(max), "-bufsize", &(max * 2).min(buffer).to_string(), "-qmin", &q, "-bf", "2", "-g", &gap, "-mbd", "rd", "-trellis", "1"]))
            }
            // 短く区切って、同時に作る (`parts`)
            (Codec::Sorenson, false) => Some(s(&["-c:v", "svq1", "-q:v", &q, "-g", "30"])),
            (Codec::Cinepak, false) => Some(s(&["-c:v", "cinepak", "-q:v", &q, "-g", "30"])),
            (Codec::Wmv, true) => Some(old("wmv2", if self.cq > 96 { "2" } else if self.cq > 92 { "3" } else { "5" })),
            _ => None,
        }
    }
}
