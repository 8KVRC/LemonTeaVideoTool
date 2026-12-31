//! 素材を調べる: 何をするかを決める (`make`) のに要ることの全部。ファイルを読み、少しデコードもするので、画面とは別のスレッドで。

use lemonteavideo_core::{ColorSpace, Rational};
use lemonteavideo_core::vr::Vr;
use lemonteavideo_media::cut::{self, StreamInfo, StreamKind};
use lemonteavideo_media::letterbox::{self, Letterbox};
use lemonteavideo_media::source_fx::{self, Detection};
use std::path::Path;

/// 調べた素材
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Look {
    pub streams: Vec<StreamInfo>,
    pub seconds: f64,
    pub bytes: u64,
    /// 拡張子 (小文字)
    pub ext: String,
    /// いちばん良い映像 (なければ音声のファイル)
    pub video: Option<Picture>,
}

/// 映像
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Picture {
    /// 同じ番組の音声のストリーム（番組が何本もある TS で、別の番組の音声を付けないように。分からなければ空）
    pub mates: Vec<usize>,
    /// ファイルの中のストリームの番号
    pub stream: usize,
    pub codec: String,
    /// ファイルに書かれた大きさ (回す前)
    pub width: u32,
    pub height: u32,
    pub fps: Rational,
    /// コマの間隔が不ぞろいかもしれない
    pub uneven: bool,
    pub pix_fmt: String,
    /// 色 (書かれていなければ None)
    pub color: Option<ColorSpace>,
    /// 時計回りに回して見せる角度
    pub turn: i32,
    /// `turn` だけ回したあとに、左右を反転して見せる
    pub mirror: bool,
    pub full_range: bool,
    /// 入れ物に切り抜きのメタデータがある
    pub crop_mark: bool,
    /// 立体 (3D・VR) のメタデータがある・それが映像の中にもあるときに掛けるフィルター (`PictureFlags::stereo_twice`)
    pub stereo: bool,
    pub stereo_twice: Option<&'static str>,
    /// インターレースか・画素の縦横比
    pub scan: Detection,
    /// 映像に焼き付いた帯 (回す前の向き)。調べるのに少しかかるので、`look` では調べず、あとで `bands` で調べて入れる
    pub letterbox: Option<Letterbox>,
    /// 帯を調べ終わったか
    pub bands_known: bool,
    /// VR の動画のメタデータ (平らな動画なら、メタデータがないのと同じ)
    pub vr: Vr,
    /// 大きすぎて ffmpeg.exe では作り直せない (32K・タイルに分けた録画)
    pub big: bool,
}

impl Look {
    pub fn is_video(&self) -> bool {
        self.video.is_some()
    }

    /// 音声の (一覧の中の番号, 情報)
    pub fn audio(&self) -> impl Iterator<Item = (usize, &StreamInfo)> {
        self.streams.iter().enumerate().filter(|(_, s)| s.kind == StreamKind::Audio)
    }

    /// 映像を作り直すときに、はじめに残すもの: いちばん良い映像と、1 本目の音声 (何本も入れると、2 本目からは鳴らないソフトが多い)
    pub fn first_choice(&self) -> Vec<bool> {
        // (FFmpeg に復号の部品がない音声は、作り直した動画に入れられない)
        let mates = self.video.as_ref().map_or(&[][..], |v| &v.mates);
        let usable = || self.audio().filter(|a| !a.1.unreadable);
        let audio = usable().find(|a| mates.contains(&a.1.index)).or_else(|| usable().next()).map(|a| a.0);
        self.streams.iter().enumerate().map(|(i, s)| audio == Some(i) || self.video.as_ref().is_some_and(|v| v.stream == s.index)).collect()
    }
}

impl Picture {
    /// インターレースか
    pub fn interlaced(&self) -> bool {
        self.scan.interlaced()
    }

    /// 画素が正方形でない。割り切れない大きさに縮めたときの、わずかなずれ (854x480 の 1280:1281 など) は数えない
    pub fn stretched(&self) -> bool {
        self.scan.sample_aspect.is_some_and(|a| (a.as_f64() - 1.0).abs() > 0.005)
    }

    /// 画素が RGB か
    pub fn rgb(&self) -> bool {
        lemonteavideo_media::probe::is_rgb(&self.pix_fmt)
    }

    /// ffmpeg.exe に渡す、入力の前に置く引数
    pub fn input_args(&self) -> Vec<String> {
        let mut a = vec![];
        // 切り抜きの印のとおりに切り抜かせない (大きさ・位置は、切り抜く前の絵で決める)
        if self.crop_mark {
            a.extend(["-apply_cropping", "codec"].map(String::from));
        }
        if let Some(f) = self.stereo_twice {
            a.extend([format!("-bsf:{}", self.stream), f.to_string()]);
        }
        a
    }

    /// `encoder` で作って `ext` のファイルに書くとき、立体のメタデータをコマから外すか。映像の中とコンテナの 2 か所に書くと、できたファイルを
    /// ffmpeg で読めなくなる。コンテナに書かれない形式では、映像の中のものだけが頼りなので残す (VR なら、いつもコンテナに書く)
    pub fn drops_stereo(&self, encoder: &str, ext: &str) -> bool {
        self.stereo && lemonteavideo_media::probe::writes_stereo(encoder) && (self.vr.is_vr() || matches!(ext, "mkv" | "webm" | "mov"))
    }

    /// 8 ビットの 4:2:0 か (いちばん広く再生できる)
    pub fn plain(&self) -> bool {
        matches!(self.pix_fmt.as_str(), "yuv420p" | "yuvj420p" | "nv12")
    }

    /// 10 ビット以上か
    pub fn deep(&self) -> bool {
        lemonteavideo_core::BitDepth::from_pix_fmt(&self.pix_fmt) == lemonteavideo_core::BitDepth::Ten
    }

    /// 色 (書かれていなければ、大きさから: 小さければ BT.601、ほかは BT.709)
    pub fn color_space(&self) -> ColorSpace {
        self.color.unwrap_or(lemonteavideo_media::codecs::untagged(self.width, self.height))
    }
}

/// 映像 (`stream` はファイルの中の番号) に焼き付いた帯を調べる。長さは `seconds`。読めなければ、ないものとする
pub fn bands(path: &Path, stream: usize, seconds: f64) -> Option<Letterbox> {
    letterbox::detect(path, Some(stream as u32), seconds).ok().flatten()
}

impl Look {
    /// 帯を調べて入れる
    #[cfg(test)]
    pub fn with_bands(mut self, path: &Path) -> Look {
        let seconds = self.seconds;
        if let Some(v) = self.video.as_mut().filter(|v| !v.bands_known) {
            (v.letterbox, v.bands_known) = (bands(path, v.stream, seconds), true);
        }
        self
    }
}

/// `path` を調べる
pub fn look(path: &Path) -> Result<Look, String> {
    let info = lemonteavideo_media::probe::probe(path).map_err(|e| e.to_string())?;
    // 環境設定で読み込みをオフにしている 16K・32K の動画は、読めないファイルと同じ扱い (理由を出す)
    lemonteavideo_media::large::check_media(path, &info).map_err(|e| e.to_string())?;
    let streams = cut::streams(path).map_err(|e| e.to_string())?;
    let video = info.video.as_ref().filter(|v| !v.still && streams.iter().any(|s| s.index == v.stream_index as usize && s.kind == StreamKind::Video)).map(|v| {
        let stream = v.stream_index as usize;
        let flags = lemonteavideo_media::probe::picture_flags(path, stream).unwrap_or_default();
        // 映像を何枚かに分けて入れた 16K・32K の録画も、ffmpeg.exe では 1 枚につなげない
        let big = lemonteavideo_media::remux::big_video(path).is_some() || lemonteavideo_media::tiles::layout(path).is_some();
        let vr = lemonteavideo_media::vr::of(path, &[stream]).unwrap_or_default();
        let scan = if big { None } else { source_fx::detect_stream(path, Some(v.stream_index), 60, false).ok() };
        Picture {
            stream,
            codec: v.codec.clone(),
            width: v.width,
            height: v.height,
            // 間隔が不ぞろいなら、動いている所に足りる数
            fps: Some(v.frame_rate).filter(|_| v.vfr_suspected).and_then(|r| lemonteavideo_media::probe::peak_rate(path, stream).filter(|p| *p > r)).unwrap_or(v.frame_rate),
            mates: v.audio_streams.iter().map(|i| *i as usize).collect(),
            uneven: v.vfr_suspected,
            pix_fmt: v.pix_fmt.clone(),
            color: v.color_space,
            turn: flags.turn,
            mirror: flags.mirror,
            full_range: flags.full_range,
            crop_mark: flags.crop,
            stereo: flags.stereo,
            stereo_twice: flags.stereo_twice,
            scan: scan.unwrap_or_default(),
            letterbox: None,
            // VR の動画の、絵のない所 (180 度の外など) を帯とみなして削ると、向きの決まりが崩れる
            bands_known: big || vr.is_vr(),
            vr,
            big,
        }
    });
    Ok(Look {
        streams,
        seconds: info.duration.as_f64(),
        bytes: std::fs::metadata(path).map(|m| m.len()).unwrap_or(0),
        ext: path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default(),
        video,
    })
}
