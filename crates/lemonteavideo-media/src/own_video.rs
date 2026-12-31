//! 映像だけを、このアプリが受け取って作る変換:
//! - ffmpeg にないエンコーダー: OS に入っている WMV 9・VC-1 (`crate::wmv_encoder`)
//! - ffmpeg にあるが、CPU のコアを 1 つしか使えないもの: Cinepak・Sorenson Video (`parts`。短く区切って同時に作る)
//!
//! ほかの形式と同じように ffmpeg の引数の形で書いておき (`-c:v vc1_mf` など)、動かすときに、ここで 2 つに分ける:
//! 1. ffmpeg に元の映像を読ませ (大きさ・色などのフィルターも)、圧縮しないコマをパイプで受け取って、映像だけのファイルにする
//! 2. それと、元の音声・字幕などを、ffmpeg でまとめる
//!
//! 「変換」の中で OS のエンコーダーを触るのは、ここと、`make` の「使えるか」だけ。Linux・Mac などに対応するときは `wmv_encoder` の中身を
//! 替えればよい (使えない OS では、VC-1 は選べず、WMV は ffmpeg の WMV 8 になる)。

use crate::parts;
use lemonteavideo_core::{ColorSpace, Rational};
use crate::cut::{self, StreamKind, WorkDir};
use crate::proxy;
use crate::wmv_encoder::{self, Kind, Rate, Settings};
use std::io::{BufRead, BufReader, Read};
use std::path::Path;
use std::sync::atomic::AtomicBool;

/// 映像の作り方
#[derive(Clone, Debug, PartialEq)]
enum Way {
    /// OS に入っているエンコーダー
    Os(Kind, Rate),
    /// 区切って同時に作る (`-c:v` からの引数)
    Parts(Vec<String>),
}

/// 分けた引数
#[derive(Debug, PartialEq)]
struct Split {
    way: Way,
    /// 色の行列と、原色・曲線（小さい映像は、行列だけが BT.601 のことがある: `codecs::Work::tags`）
    color: ColorSpace,
    primaries: ColorSpace,
    /// 入力まで (`-i` の値も)
    inputs: Vec<String>,
    /// 入力の数
    count: usize,
    /// 映像を読むための引数 (`-vf`・`-r`)
    picture: Vec<String>,
    /// `-map` の値
    maps: Vec<String>,
    /// 残り (音声の形式など)
    rest: Vec<String>,
    output: String,
}

/// 映像のエンコーダー
fn encoder(args: &[String]) -> Option<&str> {
    args.windows(2).find(|w| matches!(w[0].as_str(), "-c:v" | "-codec:v" | "-vcodec" | "-c:v:0")).map(|w| w[1].as_str())
}

/// 映像のエンコーダーが OS のものか
fn kind_of(args: &[String]) -> Option<Kind> {
    encoder(args).and_then(Kind::from_encoder)
}

/// OS のエンコーダーを使う引数か
pub fn uses(args: &[String]) -> bool {
    kind_of(args).is_some()
}

/// 区切って同時に作る引数か
pub fn in_parts(args: &[String]) -> bool {
    encoder(args).is_some_and(|e| parts::ENCODERS.contains(&e))
}

fn kbps(v: &str) -> Option<u32> {
    let (n, k) = v.strip_suffix(['k', 'K']).map_or((v, 1.0), |n| (n, 1e3));
    let (n, k) = n.strip_suffix(['m', 'M']).map_or((n, k), |n| (n, 1e6));
    n.parse::<f64>().ok().map(|n| (n * k) as u32)
}

/// このアプリで映像を作る引数を分ける (ffmpeg に任せるなら None)
fn split(args: &[String]) -> Option<Split> {
    let kind = kind_of(args);
    if kind.is_none() && !in_parts(args) {
        return None;
    }
    let mut options = vec!["-c:v".to_string(), encoder(args)?.to_string()];
    let last_input = args.iter().rposition(|a| a == "-i")? + 1;
    let (mut picture, mut maps, mut rest) = (Vec::new(), Vec::new(), Vec::new());
    let (mut quality, mut bps, mut buffer, mut average, mut color) = (95, None, None, None, ColorSpace::Bt709);
    let (mut primaries, mut fixed) = (None, false);
    let sd = |v: &str| if v == "smpte170m" || v == "bt470bg" { ColorSpace::Bt601 } else { ColorSpace::Bt709 };
    let mut i = last_input + 1;
    while i + 1 < args.len() {
        let (k, v) = (args[i].as_str(), args[i + 1].as_str());
        let pair = [args[i].clone(), args[i + 1].clone()];
        i += 2;
        match k {
            "-map" => maps.push(v.to_string()),
            // 区切って同時に作るエンコーダーの引数は、そのまま渡す
            "-q:v" | "-g" | "-motion_est" | "-max_strips" | "-min_strips" | "-skip_empty_cb" | "-max_extra_cb_iterations" | "-strip_number_adaptivity" if kind.is_none() => options.extend(pair),
            "-vf" | "-filter:v" | "-r" | "-r:v" => picture.extend(pair),
            "-c:v" | "-codec:v" | "-vcodec" | "-c:v:0" => {}
            "-rate_control" => average = Some(v != "quality"),
            "-quality" | "-q:v" => (quality, fixed) = (v.parse().unwrap_or(quality), true),
            "-b:v" => bps = kbps(v),
            "-bufsize" => buffer = kbps(v),
            "-colorspace" => color = sd(v),
            "-color_primaries" => primaries = Some(sd(v)),
            "-color_trc" | "-color_range" | "-maxrate" | "-g" | "-pix_fmt" | "-fps_mode" | "-profile:v" | "-preset" => {}
            // 値のない引数
            _ if v.starts_with('-') && v.parse::<f64>().is_err() || i > args.len() - 1 => {
                rest.push(args[i - 2].clone());
                i -= 1;
            }
            _ => rest.extend(pair),
        }
    }
    // 「-b:v 5M」だけを書いたときも、ほかのエンコーダーと同じく、そのビットレートで作る
    let average = average.unwrap_or(!fixed);
    let way = |kind: Kind| Way::Os(kind, match bps.filter(|_| average) {
        Some(b) => Rate::Average { bps: b.max(1000), buffer_ms: buffer.map_or(5000, |x| (x as u64 * 1000 / b.max(1) as u64).clamp(500, 20_000) as u32) },
        None => Rate::Quality(quality),
    });
    let way = kind.map_or_else(|| Way::Parts(options), way);
    let inputs = args[..=last_input].to_vec();
    Some(Split { way, color, primaries: primaries.unwrap_or(color), count: inputs.iter().filter(|a| *a == "-i").count(), inputs, picture, maps, rest, output: args.last()?.clone() })
}

/// OS のエンコーダーの設定
fn settings(kind: Kind, rate: Rate, s: &Split, (width, height): (u32, u32), fps: Rational) -> Settings {
    Settings { kind, width, height, fps, rate, key_seconds: crate::codecs::KEY_SECONDS, color: s.color, primaries: s.primaries }
}

impl Way {
    /// 映像だけのファイルの名前。WMV・VC-1 は、行き先 (WMV・MKV) の時刻も 1/1000 秒の単位なので MKV でよい。区切って作るものは、AVI・MOV に
    /// 正確な時刻で書けるように MOV
    fn picture_name(&self) -> &'static str {
        if matches!(self, Way::Os(..)) { "picture.mkv" } else { "picture.mov" }
    }
}

impl Split {
    /// 映像を選んでいる `-map` の位置。`video` は、入力の番号と中の番号から、映像かを答える
    fn picture_map(&self, video: impl Fn(usize, usize) -> bool) -> Option<usize> {
        self.maps.iter().position(|m| {
            let m = m.trim_end_matches('?');
            let Some((file, s)) = m.split_once(':') else { return false };
            s == "v" || s.starts_with("v:") || s == "V" || matches!((file.parse(), s.parse()), (Ok(f), Ok(n)) if video(f, n))
        })
    }

    /// 1. 映像を読む引数 (Y4M をパイプへ)
    fn read(&self, map: &str) -> Vec<String> {
        let mut a = self.inputs.clone();
        a.extend(["-map".to_string(), map.to_string()]);
        a.extend(self.picture.iter().cloned());
        a.extend(["-fps_mode", "cfr", "-an", "-sn", "-dn", "-pix_fmt", "yuv420p", "-strict", "-1", "-f", "yuv4mpegpipe", "pipe:1"].map(String::from));
        if self.restarts() {
            a.extend(["-map", "0:a?", "-c", "copy", "-f", "null", "-"].map(String::from));
        }
        a
    }

    /// 元が TS・PS か (`probe::restarts_clock`)。映像を読む回とまとめる回で、同じトラックを選んでおく
    fn restarts(&self) -> bool {
        self.inputs.iter().position(|x| x == "-i").and_then(|i| self.inputs.get(i + 1)).is_some_and(|p| crate::probe::restarts_clock(Path::new(p)))
    }

    /// 2. できた映像 `made` (1 秒に `fps` コマ) と、残りをまとめる引数。`at` は、映像の `-map` の位置
    fn join(&self, made: &str, fps: Rational, at: Option<usize>) -> Vec<String> {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<String>>();
        // 映像だけのときも、題名・チャプターなどは元から引き継ぐ (ffmpeg は、はじめの入力のものを写す)
        let mut a = without_decoding(&self.inputs);
        a.extend(s(&["-i", made]));
        let mine = format!("{}:0", self.count);
        match at {
            Some(at) => self.maps.iter().enumerate().for_each(|(i, m)| a.extend(["-map".to_string(), if i == at { mine.clone() } else { m.clone() }])),
            // 選んでいなければ、ffmpeg が選ぶのと同じように、映像 1 本と音声 1 本
            None => a.extend(s(&["-map", &mine, "-map", "0:a:0?"])),
        }
        a.extend(self.rest.iter().cloned());
        // コマの数は、書かないと、AVI では時刻の単位から決まってしまう (`make::avi_rate`)
        a.extend(s(&["-c:v", "copy", "-r", &format!("{}/{}", fps.num(), fps.den()), &self.output]));
        if self.restarts() {
            a.extend(s(&["-map", "0:v", "-map", "0:a?", "-c", "copy", "-f", "null", "-"]));
        }
        a
    }
}

/// 入力の引数から、映像を読むためのものを除く (まとめるときは、映像を読まない)。使わない映像にビットストリームフィルター
/// (`probe::PictureFlags::input_args`) を付けると、ffmpeg 9.1 は落ちる
fn without_decoding(inputs: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < inputs.len() {
        if ["-hwaccel", "-init_hw_device", "-apply_cropping", "-bsf:", "-flags:"].iter().any(|k| inputs[i].starts_with(k)) {
            i += 2;
        } else {
            out.push(inputs[i].clone());
            i += 1;
        }
    }
    out
}

/// Y4M のはじめの行から、大きさと 1 秒のコマの数を読む
fn header(line: &str) -> Option<((u32, u32), Rational)> {
    let rest = line.strip_prefix("YUV4MPEG2 ")?;
    let of = |c: char| rest.split_whitespace().find_map(|t| t.strip_prefix(c));
    let (n, d) = of('F')?.split_once(':')?;
    let (n, d): (i64, i64) = (n.parse().ok()?, d.parse().ok()?);
    (n > 0 && d > 0).then_some(())?;
    Some(((of('W')?.parse().ok()?, of('H')?.parse().ok()?), Rational::new(n, d)))
}

/// 引数の映像が OS のエンコーダーなら、この大きさ・コマの数で使えるか (ほかのエンコーダーなら None)
pub fn works(args: &[String], size: (u32, u32), rate: Rational) -> Option<bool> {
    let mut a = vec!["-i".to_string(), String::new()];
    a.extend(args.iter().cloned());
    a.push(String::new());
    kind_of(args)?;
    Some(split(&a).is_some_and(|s| matches!(s.way, Way::Os(k, r) if wmv_encoder::works(&settings(k, r, &s, size, rate)))))
}

/// このアプリで映像を作る引数なら、それで作る (ffmpeg に任せるなら None)
pub fn run(exe: &Path, args: &[String], total: f64, cancel: &AtomicBool, progress: &mut dyn FnMut(f64)) -> Option<Result<(), String>> {
    let s = split(args)?;
    Some(run_split(exe, &s, total, cancel, progress))
}

/// 区切って作る形式の見込みのために、1 組だけ作ってみる。`args` は `Make::sample_args` のもの (映像だけ)、`out` は途中のファイル。
/// 返すのは、映像のパケットと、エンコーダーが 1 コマにかけた時間 (秒)
pub fn try_part(exe: &Path, args: &[String], out: &Path, cancel: &AtomicBool) -> Option<(Vec<(bool, u64)>, f64)> {
    let s = split(args)?;
    let Way::Parts(encoder) = &s.way else { return None };
    let (mut data, mut shape) = (Vec::new(), None);
    proxy::run_piped(exe, &s.read(s.maps.first().map_or("0:v:0", |m| m.as_str())), cancel, &mut |o| {
        let mut r = BufReader::with_capacity(4 << 20, o);
        let mut line = String::new();
        r.read_line(&mut line).map_err(|e| e.to_string())?;
        let (size, fps) = header(&line).ok_or_else(|| tr!("映像が来ません").to_string())?;
        let one = size.0 as usize * size.1 as usize * 3 / 2;
        loop {
            line.clear();
            if r.read_line(&mut line).map_err(|e| e.to_string())? == 0 {
                break;
            }
            let at = data.len();
            data.resize(at + one, 0);
            r.read_exact(&mut data[at..]).map_err(|e| e.to_string())?;
        }
        shape = Some((size, fps, one));
        Ok(())
    })
    .ok()?;
    let (size, fps, one) = shape?;
    let frames = data.len() / one.max(1);
    let t = std::time::Instant::now();
    parts::part(exe, size, fps, encoder, rgb_from(encoder, s.color), data, out, cancel).ok()?;
    let took = t.elapsed().as_secs_f64();
    let packets = crate::probe::packet_sizes(out, 0).ok().filter(|p| !p.is_empty())?;
    Some((packets, took / frames.max(1) as f64))
}

/// 映像を標準入力から受け取る引数 (動画編集の書き出し) を、分けたもの。呼んだ側が 1. の ffmpeg にコマを流し、その標準出力を `encode` に渡して、
/// 終わったら `join_args` でまとめる
pub struct Fed {
    split: Split,
    /// 標準入力の、次の入力から
    others: Vec<String>,
}

impl Fed {
    /// 映像の入力 (標準入力) が、はじめの入力になっていること。ffmpeg に任せる形式なら None
    pub fn new(args: &[String]) -> Option<Fed> {
        let mut split = split(args)?;
        let at = split.inputs.windows(2).position(|w| w[0] == "-i").filter(|i| split.inputs[i + 1] == "-")? + 2;
        let others = split.inputs.split_off(at);
        Some(Fed { split, others })
    }

    /// 標準入力のコマを整えて、圧縮しないコマを標準出力に書く ffmpeg の引数
    pub fn read_args(&self) -> Vec<String> {
        self.split.read("0:v")
    }

    /// 映像だけのファイルの名前
    pub fn picture_name(&self) -> &'static str {
        self.split.way.picture_name()
    }

    /// `read_args` の ffmpeg の標準出力 `out` から受け取って、映像だけのファイル `made` にする。`frames` は、だいたいのコマの数。
    /// 返すのは、1 秒のコマの数
    pub fn encode(&self, exe: &Path, out: impl Read, frames: u64, made: &Path, cancel: &AtomicBool, on_frame: &mut dyn FnMut(u64)) -> Result<Rational, String> {
        encode(exe, &self.split, out, &mut |_| frames, made, cancel, &mut |n, _| on_frame(n))
    }

    /// できた映像 `made` と、残りの入力をまとめる引数。映像の入力を差し替えるだけなので、入力の番号は変わらない
    pub fn join_args(&self, made: &str, fps: Rational) -> Vec<String> {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<String>>();
        let maps: Vec<String> = self.split.maps.iter().flat_map(|m| ["-map".to_string(), m.clone()]).collect();
        let copy = s(&["-c:v", "copy", "-r", &format!("{}/{}", fps.num(), fps.den()), &self.split.output]);
        [s(&["-hide_banner", "-y", "-progress", "pipe:1", "-nostats", "-i", made]), self.others.clone(), maps, self.split.rest.clone(), copy].concat()
    }
}

/// エンコーダーが受け取るのが RGB のとき (Cinepak) の、元の色の行列
fn rgb_from(encoder: &[String], color: ColorSpace) -> Option<&'static str> {
    (encoder[1] == "cinepak").then_some(if color == ColorSpace::Bt601 { "bt601" } else { "bt709" })
}

/// 圧縮しないコマ (Y4M) を `out` から受け取って、映像だけのファイル `made` を作る。`frames` は、1 秒のコマの数から、だいたいのコマの数を答える。
/// 返すのは、1 秒のコマの数
fn encode(exe: &Path, s: &Split, out: impl Read, frames: &mut dyn FnMut(Rational) -> u64, made: &Path, cancel: &AtomicBool, on_frame: &mut dyn FnMut(u64, Rational)) -> Result<Rational, String> {
    let mut r = BufReader::with_capacity(4 << 20, out);
    let mut line = String::new();
    r.read_line(&mut line).map_err(|e| e.to_string())?;
    // ffmpeg が読めなければ、何も来ない (理由は ffmpeg の知らせに)
    let (size, fps) = header(&line).ok_or_else(|| tr!("映像が来ません").to_string())?;
    let mut next = |frame: &mut [u8]| -> std::io::Result<bool> {
        let mut mark = Vec::new();
        if r.read_until(b'\n', &mut mark)? == 0 {
            return Ok(false);
        }
        r.read_exact(frame).map(|_| true)
    };
    let mut on_frame = |n: u64| on_frame(n, fps);
    match &s.way {
        Way::Os(k, r) => wmv_encoder::encode(&mut next, &settings(*k, *r, s, size, fps), made, cancel, &mut on_frame).map(|_| ())?,
        Way::Parts(a) => parts::encode(exe, &mut next, size, fps, a, rgb_from(a, s.color), frames(fps), made, cancel, &mut on_frame)?,
    }
    Ok(fps)
}

fn run_split(exe: &Path, s: &Split, total: f64, cancel: &AtomicBool, progress: &mut dyn FnMut(f64)) -> Result<(), String> {
    // まとめるのは、写すだけなのですぐ終わる
    const REST: f64 = 0.97;
    let files: Vec<&String> = s.inputs.windows(2).filter(|w| w[0] == "-i").map(|w| &w[1]).collect();
    let streams: Vec<_> = files.iter().map(|f| cut::streams(Path::new(f)).unwrap_or_default()).collect();
    let at = s.picture_map(|f, n| streams.get(f).is_some_and(|v| v.iter().any(|x| x.index == n && x.kind == StreamKind::Video)));
    if at.is_none() && !s.maps.is_empty() {
        let name = match &s.way {
            Way::Os(k, _) => k.encoder(),
            Way::Parts(a) => &a[1],
        };
        return Err(tf!("{} を使うときは、映像を -map で選んでください", name));
    }
    let work = WorkDir::beside(Path::new(&s.output)).map_err(|e| tf!("途中のファイルを置けません: {e}"))?;
    let made = work.file(s.way.picture_name());
    let (total, mut rate) = (total.max(0.001), Rational::integer(30));
    proxy::run_piped(exe, &s.read(at.map_or("0:v:0", |i| s.maps[i].as_str())), cancel, &mut |out| {
        rate = encode(exe, s, out, &mut |fps| (total * fps.as_f64()) as u64, &made, cancel, &mut |n, fps| progress((n as f64 / fps.as_f64() / total).min(1.0) * REST))?;
        Ok(())
    })?;
    proxy::run(exe, &[["-progress", "pipe:1", "-nostats"].map(String::from).to_vec(), s.join(&made.to_string_lossy(), rate, at)].concat(), total, cancel, &mut |p| progress(REST + p * (1.0 - REST)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> Vec<String> {
        s.split(' ').map(String::from).collect()
    }

    #[test]
    fn splits_the_arguments() {
        let a = v("-hide_banner -y -hwaccel cuda -i in.mov -map 0:0 -map 0:2 -c copy -c:a:0 wmav2 -b:a:0 320k -vf scale=w=640:h=360,format=yuv420p -c:v wmv3_mf -rate_control quality -quality 95 -r 60/1 -color_primaries bt709 -color_trc bt709 -colorspace smpte170m -color_range tv out.wmv");
        let s = split(&a).unwrap();
        assert_eq!((s.way.clone(), s.color, s.count), (Way::Os(Kind::Wmv9, Rate::Quality(95)), ColorSpace::Bt601, 1));
        let at = s.picture_map(|f, n| (f, n) == (0, 0));
        assert_eq!(at, Some(0));
        assert_eq!(s.read("0:0").join(" "), "-hide_banner -y -hwaccel cuda -i in.mov -map 0:0 -vf scale=w=640:h=360,format=yuv420p -r 60/1 -fps_mode cfr -an -sn -dn -pix_fmt yuv420p -strict -1 -f yuv4mpegpipe pipe:1");
        let sixty = Rational::integer(60);
        assert_eq!(s.join("p.mkv", sixty, at).join(" "), "-hide_banner -y -i in.mov -i p.mkv -map 1:0 -map 0:2 -c copy -c:a:0 wmav2 -b:a:0 320k -c:v copy -r 60/1 out.wmv");
        // 映像だけ・平均ビットレート・値のない引数
        let s = split(&v("-ss 1.5 -t 1 -i in.mov -map 0:v -an -c:v vc1_mf -rate_control cbr -b:v 2M -bufsize 6000k -movflags +faststart out.mkv")).unwrap();
        assert_eq!(s.way, Way::Os(Kind::Vc1, Rate::Average { bps: 2_000_000, buffer_ms: 3000 }));
        assert_eq!(s.join("p.mkv", sixty, s.picture_map(|_, _| false)).join(" "), "-ss 1.5 -t 1 -i in.mov -i p.mkv -map 1:0 -an -movflags +faststart -c:v copy -r 60/1 out.mkv");
        // 別に作った音声も入力にあるとき・選んでいないとき
        let s = split(&v("-i in.mov -itsoffset -0.04 -i a.aac -map 0:1 -map 1:0 -c copy -c:v vc1_mf out.mkv")).unwrap();
        assert_eq!(s.join("p.mkv", sixty, s.picture_map(|f, n| (f, n) == (0, 1))).join(" "), "-i in.mov -itsoffset -0.04 -i a.aac -i p.mkv -map 2:0 -map 1:0 -c copy -c:v copy -r 60/1 out.mkv");
        assert_eq!(split(&v("-i in.mov -c:v vc1_mf out.mkv")).unwrap().join("p.mkv", sixty, None).join(" "), "-i in.mov -i p.mkv -map 1:0 -map 0:a:0? -c:v copy -r 60/1 out.mkv");
        // 区切って同時に作るもの
        let s = split(&v("-i in.mov -map 0:0 -map 0:1 -c copy -vf scale=640:480 -c:v cinepak -q:v 3 -g 30 -colorspace bt709 out.avi")).unwrap();
        assert_eq!((s.way.clone(), s.color), (Way::Parts(v("-c:v cinepak -q:v 3 -g 30")), ColorSpace::Bt709));
        assert_eq!(s.join("p.mov", sixty, Some(0)).join(" "), "-i in.mov -i p.mov -map 1:0 -map 0:1 -c copy -c:v copy -r 60/1 out.avi");
        // ビットレートだけを書いたら、そのビットレートで。画質も書いてあれば画質で
        let way = |x: &str| split(&v(&format!("-i in.mov -c:v vc1_mf {x} out.mkv"))).unwrap().way;
        assert_eq!(way("-b:v 5M"), Way::Os(Kind::Vc1, Rate::Average { bps: 5_000_000, buffer_ms: 5000 }));
        assert_eq!(way("-quality 80 -b:v 5M"), Way::Os(Kind::Vc1, Rate::Quality(80)));
        assert_eq!(way("-rate_control quality -b:v 5M"), Way::Os(Kind::Vc1, Rate::Quality(95)));
        // 小さい映像は、行列だけが BT.601 (原色は元のまま)
        let s = split(&v("-i in.mov -c:v vc1_mf -color_primaries bt709 -color_trc bt709 -colorspace smpte170m out.mkv")).unwrap();
        assert_eq!((s.color, s.primaries), (ColorSpace::Bt601, ColorSpace::Bt709));
        // ほかのエンコーダー
        assert_eq!(split(&v("-i in.mov -c:v libx264 out.mkv")), None);
        assert_eq!(works(&v("-c:v libx264"), (640, 360), Rational::integer(30)), None);
    }

    /// 動画編集の書き出し: 映像の入力 (標準入力) を、できた映像に差し替える (番号は変わらない)
    #[test]
    fn splits_the_export() {
        let a = v("-hide_banner -y -loglevel error -f rawvideo -pix_fmt yuv420p10le -s 640x360 -framerate 30 -color_range tv -i - -f f32le -ar 48000 -ac 2 -i a.pcm -f ffmetadata -i c.txt -map 0:v -map 1:a -map_chapters 2 -vf scale=640:352 -c:v wmv3_mf -rate_control quality -quality 95 -c:a wmav2 -b:a 320k -f asf -colorspace smpte170m out.wmv");
        let f = Fed::new(&a).unwrap();
        assert_eq!((f.split.way.clone(), f.split.color, f.picture_name()), (Way::Os(Kind::Wmv9, Rate::Quality(95)), ColorSpace::Bt601, "picture.mkv"));
        assert_eq!(f.read_args().join(" "), "-hide_banner -y -loglevel error -f rawvideo -pix_fmt yuv420p10le -s 640x360 -framerate 30 -color_range tv -i - -map 0:v -vf scale=640:352 -fps_mode cfr -an -sn -dn -pix_fmt yuv420p -strict -1 -f yuv4mpegpipe pipe:1");
        assert_eq!(f.join_args("p.mkv", Rational::integer(30)).join(" "), "-hide_banner -y -progress pipe:1 -nostats -i p.mkv -f f32le -ar 48000 -ac 2 -i a.pcm -f ffmetadata -i c.txt -map 0:v -map 1:a -map_chapters 2 -c:a wmav2 -b:a 320k -f asf -c:v copy -r 30/1 out.wmv");
        // ffmpeg に任せる形式と、標準入力でないもの
        assert!(Fed::new(&v("-f rawvideo -i - -i a.pcm -map 0:v -c:v mpeg4 out.avi")).is_none());
        assert!(Fed::new(&v("-i in.mov -map 0:v -c:v cinepak out.avi")).is_none());
    }

    #[test]
    fn reads_the_header() {
        assert_eq!(header("YUV4MPEG2 W1920 H1080 F60000:1001 Ip A1:1 C420mpeg2 XYSCSS=420MPEG2\n"), Some(((1920, 1080), Rational::new(60000, 1001))));
        assert_eq!(header(""), None);
    }
}
