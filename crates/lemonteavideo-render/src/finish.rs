//! 書き出しの、映像の仕上げ: 合成したコマを、その形式で書ける大きさ・コマの数・色にする。
//!
//! 要るのは、古い形式 (書ける大きさ・コマの数・色が決まっているもの) と、HDR・広い色域のタイムラインを SDR にするとき (legacy)。ほかの形式には、
//! 合成したコマをそのまま渡す。形式ごとの決まりは「変換」と共通 (`lemonteavideo_media::codecs`)

use crate::compose;
use lemonteavideo_core::{BitDepth, Chroma, ColorSpace, Rational, SequenceSettings};
use lemonteavideo_media::codecs::{self, Codec, CpuJob, Work};
use lemonteavideo_media::cut::StreamInfo;
use lemonteavideo_media::formats::{self, AacEncoder, AudioFormat};
use lemonteavideo_media::own_video;
use lemonteavideo_media::presets;
use lemonteavideo_media::still::Trc;
use std::path::Path;

/// 仕上げ方
#[derive(Clone, Debug)]
pub struct Finish {
    /// 古い形式 (SDR にするだけなら None)
    pub codec: Option<Codec>,
    /// できあがりの大きさ (黒い帯も入れて)
    pub out: (u32, u32),
    /// 合成する大きさ
    pub canvas: (u32, u32),
    /// 合成する、1 秒のコマの数
    pub fps: Rational,
    /// できあがりの、1 秒のコマの数 (`fps` より多いときは、同じコマをくり返す)
    pub rate: Rational,
    work: Work,
}

/// 引数の値
pub(crate) fn value<'a>(args: &'a [String], names: &[&str]) -> Option<&'a str> {
    args.windows(2).find(|w| names.contains(&w[0].as_str())).map(|w| w[1].as_str())
}

pub(crate) const VIDEO: &[&str] = &["-c:v", "-codec:v", "-vcodec"];
const SOUND: &[&str] = &["-c:a", "-codec:a", "-acodec"];

/// 引数の映像の形式が、書ける大きさ・コマの数・色の決まっている、古い形式か
pub fn old_codec(args: &[String]) -> Option<Codec> {
    value(args, VIDEO).and_then(Codec::from_encoder).filter(|c| !c.deep() && *c != Codec::H264)
}

/// 引数 `args` で書くときの、色差とビット深度（`asked` は選んだもの）。古い形式は 4:2:0 の 8 bpc だけ。MPEG-2 は 4:2:2 も書ける
/// （放送用の MXF など）ので、4:2:0 でないものは 4:2:2 にする
pub fn colors(args: &[String], asked: (Chroma, BitDepth)) -> (Chroma, BitDepth) {
    if let Some(c) = lemonteavideo_media::master::fixed_colors(args) {
        return c;
    }
    match old_codec(args) {
        None => asked,
        Some(Codec::H262) if asked.0 != Chroma::Yuv420 => (Chroma::Yuv422, BitDepth::Eight),
        Some(_) => (Chroma::Yuv420, BitDepth::Eight),
    }
}

/// 書き出しの引数 `args` で、大きさ `want`・1 秒 `fps` コマの映像を書くときの、仕上げ方。`sdr` は、HDR・広い色域のタイムラインを SDR にするか (legacy)。
/// そのまま渡せばよいなら None
pub fn plan(args: &[String], want: (u32, u32), fps: Rational, st: &SequenceSettings, sdr: bool) -> Option<Finish> {
    let codec = old_codec(args);
    let from = st.color_space;
    let out = codec.map_or(want, |c| c.size(want));
    let to = match codec {
        Some(c) => c.color(from, out),
        // ページに入れる透過の動画（Firefox は、透過のある VP9 の色を、印を見ずに BT.601 で読む）
        None if sdr && from != ColorSpace::Bt601 && value(args, &["-colorspace"]) == Some("smpte170m") => ColorSpace::Bt601,
        None if sdr && from.is_bt2020() => ColorSpace::Bt709,
        // 動画サイト向け: 書く色の印が BT.709 なら、BT.601 のタイムラインも直す
        None if sdr && from != ColorSpace::Bt709 && value(args, &["-colorspace"]) == Some("bt709") => ColorSpace::Bt709,
        None => return None,
    };
    let rate = codec.map_or(fps, |c| c.rate(fps));
    let seq = (st.width.max(1), st.height.max(1));
    // H.261: 決まった大きさの中に、黒い帯を付けて収める
    let frame = (codec == Some(Codec::H261)).then_some(seq);
    let canvas = canvas(frame.map_or(out, |f| codecs::inside(out, f, 2)), seq);
    let work = Work {
        fx: None,
        square: true,
        turned: false,
        deep: false,
        tone: (from.is_hdr() && !to.is_hdr()).then_some(if from == ColorSpace::Bt2020Hlg { Trc::Hlg } else { Trc::Pq }),
        from,
        to,
        full_range: false,
        rgb: false,
        tag: true,
        thin: None,
        source: canvas,
        frame,
    };
    Some(Finish { codec, out, canvas, fps: if rate < fps { rate } else { fps }, rate, work })
}

/// 合成する大きさ。ふつうは、できあがりと同じ。16 の倍数などに丸めて、縦横比がタイムラインと少しだけ違うときは、タイムラインの縦横比で 2 倍ほどの
/// 大きさに合成して、縮めるときに合わせる (そのまま合成すると、細い帯が付く)。大きく違うとき (大きさを自分で指定した) は、合成の側で帯を付けて収める
fn canvas(out: (u32, u32), seq: (u32, u32)) -> (u32, u32) {
    let (w, h, sw, sh) = (out.0 as f64, out.1 as f64, seq.0 as f64, seq.1 as f64);
    let fit = compose::seq_box(out.0, out.1, w / sw, seq.1).1;
    let filled = (fit.0 - w).abs() < 0.7 && (fit.1 - h).abs() < 0.7;
    if filled || ((w / h) / (sw / sh) - 1.0).abs() > 0.02 {
        return out;
    }
    let least = (w / sw).max(h / sh);
    let k = (least * 2.0).min(1.0).max(least);
    codecs::even(((sw * k).round() as u32, (sh * k).round() as u32))
}

impl Finish {
    /// 合成したコマに、フィルターを掛けるか (大きさも色も同じなら、そのまま渡す)
    pub fn filtered(&self) -> bool {
        self.canvas != self.out || self.work.from != self.work.to
    }

    /// その形式の上限に合わせて、選んだ大きさ `want`・コマの数 `fps` を変えたときの、知らせ
    pub fn limited(&self, want: (u32, u32), fps: Rational) -> Option<String> {
        let c = self.codec?;
        // 割り切れる大きさ・ほぼ同じ数にそろえただけなら、知らせない
        let size = self.out.0 + c.grid() <= want.0 || self.out.1 + c.grid() <= want.1 || c == Codec::H261;
        let rate = (self.rate.as_f64() / fps.as_f64() - 1.0).abs() > 0.01;
        let what = match (size, rate) {
            (false, false) => return None,
            (true, false) => format!("{}x{}", self.out.0, self.out.1),
            (false, true) => fps_text(self.rate),
            (true, true) => format!("{}x{}・{}", self.out.0, self.out.1, fps_text(self.rate)),
        };
        Some(tf!("{} で書ける範囲に合わせて、{what} で書き出しました", c.label()))
    }

    /// できあがりが SDR になるか (HDR・広い色域から)
    pub fn to_sdr(&self) -> bool {
        self.work.from.is_bt2020() && !self.work.to.is_bt2020()
    }

    /// 色の表 (LUT) が要るときの、元の曲線
    pub fn tone(&self) -> Option<Trc> {
        self.work.tone
    }

    /// できあがりの色の印 (原色・曲線・行列)
    pub fn tags(&self) -> (&'static str, &'static str, &'static str) {
        self.work.tags()
    }

    /// エンコーダーの引数に、フィルターと、コマの数の指定を足す。`pix_fmt` は、できあがりの画素の形式、`lut` は色の表のファイル (`tone`)
    pub fn add_args(&self, args: &mut Vec<String>, pix_fmt: &str, lut: Option<&Path>) {
        if self.filtered() {
            let ours = self.work.cpu(self.out, pix_fmt, lut);
            match args.iter().position(|a| matches!(a.as_str(), "-vf" | "-filter:v")).filter(|i| i + 1 < args.len()) {
                // 自分で指定したものは、そのあとに掛ける
                Some(i) => args[i + 1] = format!("{ours},{}", args[i + 1]),
                None => drop(args.splice(0..0, ["-vf".to_string(), ours])),
            }
        }
        if self.rate != self.fps && value(args, &["-r", "-r:v"]).is_none() {
            args.splice(0..0, ["-r".to_string(), format!("{}/{}", self.rate.num(), self.rate.den())]);
        }
    }
}

fn fps_text(r: Rational) -> String {
    let v = format!("{:.3}", r.as_f64());
    format!("{} fps", v.trim_end_matches('0').trim_end_matches('.'))
}

/// OS に入っているエンコーダー (WMV・VC-1) を使う引数なら、この PC で使えるか確かめ、使えなければ代わり (WMV は ffmpeg の WMV 8) にする。
/// 返すのは、引数と、替えたときの知らせ。ほかのエンコーダーなら None
pub fn os_encoder(args: &[String], out: (u32, u32), rate: Rational) -> Option<Result<(Vec<String>, Option<String>), String>> {
    if !own_video::uses(args) {
        return None;
    }
    if own_video::works(args, out, rate) == Some(true) {
        return Some(Ok((args.to_vec(), None)));
    }
    if old_codec(args) != Some(Codec::Wmv) {
        return Some(Err(tr!("この PC では VC-1 を作れません (OS に入っているエンコーダーが使えません)").into()));
    }
    let cq = value(args, &["-quality"]).and_then(|v| v.parse().ok()).unwrap_or(95);
    let job = CpuJob { codec: Codec::Wmv, ext: "wmv", size: out, rate, seconds: 0.0, cq, player: false, cap: None };
    let end = args.iter().position(|a| SOUND.contains(&a.as_str()) || a == "-an").unwrap_or(args.len());
    let mut a = job.args(true)?;
    a.extend(args[end..].iter().cloned());
    Some(Ok((a, Some(tr!("OS に入っている WMV のエンコーダーがこの PC では使えないので、ひとつ前の版 (WMV 8) で書き出しました").into()))))
}

/// 音声の形式で書けるように、チャンネルの数・サンプリング周波数の指定を足す (自分で指定してあれば変えない): MP3・MP2・WMA は 48 kHz のステレオまで。
/// AVI には音声の時刻を書く所がないので、エンコーダーが頭に足す分も先に削る。ステレオに混ぜたときは、その知らせ
pub fn fit_audio(args: &mut Vec<String>, output: &Path, channels: u32, rate: u32) -> Option<String> {
    let ext = lemonteavideo_media::container::output_format(output, args).unwrap_or_default();
    if ext == "avi" && !args.iter().any(|a| a == "-avoid_negative_ts") {
        // 映像まで後ろへずらさない (空のコマが入る)
        args.extend(formats::muxer_args("avi", "").iter().map(|a| a.to_string()));
    }
    let format = match value(args, SOUND)? {
        "libmp3lame" | "mp3_mf" | "libshine" => AudioFormat::Mp3,
        "mp2" | "mp2fixed" | "libtwolame" => AudioFormat::Mp2,
        "wmav2" | "wmav1" => AudioFormat::Wma,
        _ => return None,
    };
    let asked = |args: &[String], names: &[&str]| value(args, names).map(str::to_string);
    let mut src = StreamInfo { channels, sample_rate: rate, ..Default::default() };
    if let Some(r) = asked(args, &["-ar", "-ar:a"]).and_then(|r| r.parse().ok()) {
        src.sample_rate = r;
    }
    let usual = formats::audio_args_in(&ext, format, AacEncoder::Ffmpeg, 0, &src);
    let of = |name: &str| usual.windows(2).find(|w| w[0] == name).map(|w| w[1].clone());
    if let Some(r) = of("-ar:a:0") {
        args.extend(["-ar".to_string(), r]);
    }
    if let Some(f) = of("-filter:a:0").filter(|_| ext == "avi") {
        match args.iter().position(|a| matches!(a.as_str(), "-af" | "-filter:a")).filter(|i| i + 1 < args.len()) {
            Some(i) => args[i + 1] = format!("{},{f}", args[i + 1]),
            None => args.extend(["-af".to_string(), f]),
        }
    }
    // MP2 のモノラルは 192 kbps まで
    if format == AudioFormat::Mp2 && channels == 1 {
        if let Some(i) = args.iter().position(|a| matches!(a.as_str(), "-b:a" | "-ab")).filter(|i| args.get(i + 1).and_then(|v| v.strip_suffix('k')?.parse::<u32>().ok()).is_some_and(|k| k > 192)) {
            args[i + 1] = "192k".into();
        }
    }
    if channels > 2 && asked(args, &["-ac", "-ac:a"]).is_none() {
        args.extend(["-ac".to_string(), "2".to_string()]);
        return Some(tf!("{} は 2ch までなので、音声をステレオに混ぜて書き出しました", format.name()));
    }
    None
}

/// 書き出しの引数の映像の形式で、大きさ `want`・1 秒 `fps` コマにしたときの、できあがりの (大きさ, 1 秒のコマの数) (画面の「まとめ」など)
pub fn result(args: &[String], want: (u32, u32), fps: Rational, st: &SequenceSettings) -> ((u32, u32), Rational) {
    plan(args, want, fps, st, false).map_or((want, fps), |f| (f.out, f.rate))
}

/// プリセット `p` (legacy の、MP4 のほかのもの) で書ける、1 秒のコマの数 (ほかのプリセットは None)
pub fn preset_rate(p: &presets::Preset, fps: Rational) -> Option<Rational> {
    presets::old_combo(p).map(|c| c.rate(fps))
}

/// コマンドライン・MCP の、1 秒のコマの数の指定 `want` (None は、タイムラインの `seq` のまま) を、プリセット `p` の上限に合わせる (省けば減らし、
/// 上限より多い指定は断る)
pub fn limit_rate(p: Option<&presets::Preset>, want: Option<Rational>, seq: Rational) -> Result<Option<Rational>, String> {
    let Some(c) = p.and_then(presets::old_combo) else { return Ok(want) };
    match (want, c.most_fps()) {
        (Some(w), Some(most)) if w > most => Err(format!("{} ({}) は {} までです。フレームレートを省けば、上限に合わせて減らします", p.map_or("", |p| p.id), c.id(), fps_text(most))),
        _ => Ok(Some(c.rate(want.unwrap_or(seq))).filter(|r| *r < seq)),
    }
}

/// コマンドライン・MCP の、色差・ビット深度を省いたときの既定 (書き出しの画面と同じ): legacy は、古い機器で再生できる 4:2:0 の 8 bpc。ほかは
/// タイムラインのまま (None)
pub fn default_color(p: Option<&presets::Preset>, chroma: Option<Chroma>, depth: Option<BitDepth>) -> (Option<Chroma>, Option<BitDepth>) {
    if p.is_some_and(|p| p.id == "legacy") { (chroma.or(Some(Chroma::Yuv420)), depth.or(Some(BitDepth::Eight))) } else { (chroma, depth) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> Vec<String> {
        s.split_whitespace().map(String::from).collect()
    }

    fn timeline(width: u32, height: u32, color_space: ColorSpace) -> SequenceSettings {
        SequenceSettings { width, height, color_space, ..Default::default() }
    }

    /// 大きさ・コマの数・色: 形式ごとの決まりに合わせ、細い帯を付けない
    #[test]
    fn plans_the_picture() {
        let (sixty, thirty) = (Rational::integer(60), Rational::integer(30));
        let st = timeline(7680, 4320, ColorSpace::Bt709);
        // legacy の AVI: 16 の倍数で、縦横比が少し違う。2 倍の大きさで合成して、縮めるときに合わせる
        let f = plan(&v("-c:v mpeg4"), (720, 400), thirty, &st, true).unwrap();
        assert_eq!((f.codec, f.out, f.canvas, f.fps, f.rate, f.filtered(), f.to_sdr()), (Some(Codec::Mpeg4), (720, 400), (1440, 810), thirty, thirty, true, false));
        let mut a = v("-c:v mpeg4 -q:v 3");
        f.add_args(&mut a, "yuv420p", None);
        assert!(a[0] == "-vf" && a[1].starts_with("scale=w=720:h=400:") && a[1].contains("in_color_matrix=bt709:out_color_matrix=bt601") && a[1].contains("format=yuv420p,setsar=1") && a[2] == "-c:v", "{a:?}");
        assert!(f.limited((720, 400), thirty).is_none());
        // 自分で指定したフィルターは、そのあとに
        let mut a = v("-vf hqdn3d -c:v mpeg4");
        f.add_args(&mut a, "yuv420p", None);
        assert!(a.len() == 4 && a[1].starts_with("scale=") && a[1].ends_with(",hqdn3d"), "{a:?}");
        // legacy の MPG: 縦横比はそのまま
        let f = plan(&v("-c:v mpeg1video"), (352, 198), thirty, &st, true).unwrap();
        assert_eq!((f.out, f.canvas, f.filtered(), f.tags().2), ((352, 198), (352, 198), true, "smpte170m"));
        // 大きな映像は BT.709 のまま。何も掛けない
        let f = plan(&v("-c:v mpeg4"), (1280, 720), sixty, &st, false).unwrap();
        assert_eq!((f.filtered(), f.tags()), (false, ("bt709", "bt709", "bt709")));
        let mut a = v("-c:v mpeg4");
        f.add_args(&mut a, "yuv420p", None);
        assert_eq!(a, v("-c:v mpeg4"));
        // 形式の上限・決まったコマの数
        let f = plan(&v("-c:v mpeg2video"), (7680, 4320), Rational::integer(120), &st, false).unwrap();
        assert_eq!((f.out, f.fps, f.rate), ((1920, 1080), sixty, sixty));
        assert!(f.limited((7680, 4320), Rational::integer(120)).is_some_and(|n| n.contains("1920x1080・60 fps")));
        let f = plan(&v("-c:v mpeg2video"), (1280, 720), Rational::integer(15), &st, false).unwrap();
        let mut a = v("-c:v mpeg2video");
        f.add_args(&mut a, "yuv420p", None);
        assert_eq!(((f.fps, f.rate), a), ((Rational::integer(15), thirty), v("-r 30/1 -c:v mpeg2video")));
        // H.261: 黒い帯を付けて収める
        let f = plan(&v("-c:v h261"), (1920, 1080), sixty, &st, false).unwrap();
        assert_eq!((f.out, f.canvas, f.fps), ((352, 288), (352, 198), thirty));
        let mut a = v("-c:v h261");
        f.add_args(&mut a, "yuv420p", None);
        assert!(a[1].contains("pad=352:288:"), "{a:?}");
        // 縦横比の違う大きさを自分で指定したとき: 合成の側で帯を付けて収める
        assert_eq!(plan(&v("-c:v mpeg4"), (640, 480), thirty, &st, false).unwrap().canvas, (640, 480));
        // 小さいタイムライン・縦長
        assert_eq!(plan(&v("-c:v mpeg4"), (720, 400), thirty, &timeline(854, 480, ColorSpace::Bt709), false).unwrap().canvas, (854, 480));
        assert_eq!(plan(&v("-c:v mpeg4"), (400, 720), thirty, &timeline(1080, 1920, ColorSpace::Bt709), false).unwrap().canvas, (810, 1440));
        // ほかの形式はそのまま。legacy の H.264 は、HDR・広い色域だけ SDR に
        let hdr = timeline(3840, 2160, ColorSpace::Bt2020Pq);
        for a in ["-c:v hevc_nvenc", "-c:v libvpx-vp9", "-c:v libvvenc", "-c:v ffv1", "-vn -c:a pcm_s16le"] {
            assert!(plan(&v(a), (1920, 1080), sixty, &st, true).is_none() && plan(&v(a), (1920, 1080), sixty, &hdr, false).is_none(), "{a}");
        }
        assert!(plan(&v("-c:v h264_nvenc"), (1920, 1080), sixty, &st, true).is_none() && plan(&v("-c:v h264_nvenc"), (1920, 1080), sixty, &hdr, false).is_none());
        let f = plan(&v("-c:v h264_nvenc"), (1920, 1080), sixty, &hdr, true).unwrap();
        assert_eq!((f.codec, f.canvas, f.tone(), f.to_sdr(), f.tags().0), (None, (1920, 1080), Some(Trc::Pq), true, "bt709"));
    }

    /// コマンドライン・MCP の既定: legacy の AVI・MPG は 30 fps まで、legacy は 4:2:0 の 8 bpc
    #[test]
    fn limits_the_defaults() {
        let legacy = presets::find("legacy").unwrap();
        let avi = presets::variant(legacy, formats::Combo::Avi);
        let r = Rational::integer;
        assert_eq!((limit_rate(Some(avi), None, r(60)), limit_rate(Some(avi), None, r(24)), limit_rate(Some(avi), Some(r(25)), r(50))), (Ok(Some(r(30))), Ok(None), Ok(Some(r(25)))));
        assert!(limit_rate(Some(avi), Some(r(50)), r(60)).is_err_and(|e| e.contains("30 fps")));
        assert_eq!((limit_rate(Some(legacy), None, r(60)), limit_rate(None, Some(r(50)), r(60))), (Ok(None), Ok(Some(r(50)))));
        assert_eq!(default_color(Some(avi), None, None), (Some(Chroma::Yuv420), Some(BitDepth::Eight)));
        assert_eq!(default_color(Some(legacy), Some(Chroma::Yuv444), None), (Some(Chroma::Yuv444), Some(BitDepth::Eight)));
        assert_eq!((default_color(presets::find("web"), None, None), default_color(None, None, Some(BitDepth::Ten))), ((None, None), (None, Some(BitDepth::Ten))));
    }

    /// 音声: 書けるチャンネルの数・サンプリング周波数に。AVI は、エンコーダーが頭に足す分を先に削る
    #[test]
    fn fits_the_sound() {
        let go = |args: &str, out: &str, channels, rate| {
            let mut a = v(args);
            let n = fit_audio(&mut a, Path::new(out), channels, rate);
            (a.join(" "), n.is_some())
        };
        assert_eq!(go("-c:a libmp3lame -b:a 320k", "a.avi", 2, 48000).0, "-c:a libmp3lame -b:a 320k -avoid_negative_ts disabled -af aresample=async=1:first_pts=0,atrim=start=0.023021");
        assert_eq!(go("-c:a libmp3lame -b:a 320k", "a.mkv", 6, 96000), ("-c:a libmp3lame -b:a 320k -ar 48000 -ac 2".into(), true));
        assert_eq!(go("-c:a libmp3lame -b:a 320k -ac 1 -ar 44100", "a.mkv", 6, 96000), ("-c:a libmp3lame -b:a 320k -ac 1 -ar 44100".into(), false));
        assert_eq!(go("-c:a mp2 -b:a 384k", "a.mpg", 1, 88200).0, "-c:a mp2 -b:a 192k -ar 44100");
        assert_eq!(go("-c:a wmav2 -b:a 320k", "a.wmv", 8, 48000), ("-c:a wmav2 -b:a 320k -ac 2".into(), true));
        // ほかの形式・音声なし
        assert_eq!(go("-c:a pcm_s16le", "a.avi", 6, 48000), ("-c:a pcm_s16le -avoid_negative_ts disabled".into(), false));
        assert_eq!((go("-c:a libopus", "a.webm", 6, 48000).0, go("-an", "a.mov", 6, 48000).0), ("-c:a libopus".into(), "-an".into()));
    }
}
