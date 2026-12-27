//! 最初から最後まで 2 回通すエンコード（古典的なマルチパス。ffmpeg の `-pass 1` と `-pass 2`）。
//!
//! 1 回目で動画全体の動きと細かさを調べて記録し、2 回目でその記録をもとにビットレートを割り振る。決めた大きさに収まりやすく、
//! 同じ大きさならきれいになるが、時間は 2 倍近く掛かる。NVENC の `-multipass`（1 コマの中で 2 回見るもの）とは別のもの。
//!
//! 引数の中の `-pass 2`（記録の場所 `-passlogfile` のないもの）を「2 回通す」の印にする。動かす側（書き出し・変換）が `split` で
//! 1 回目と 2 回目の引数に分ける。2026-12-28 に、同梱の ffmpeg で 1 つずつ確かめた。

use std::path::{Path, PathBuf};

/// 2 回通せるか
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fit {
    Yes,
    /// ビットレートを決めて作るときだけ（画質を固定する設定では、2 回目を始められない）
    NeedsBitrate,
    /// エンコーダーが対応していない（GPU のエンコーダー・OpenH264・Kvazaar・rav1e など。引数を付けても何も変わらない）
    No,
}

impl Fit {
    /// 選べない理由（選べるなら None）
    pub fn why_not(self) -> Option<&'static str> {
        match self {
            Fit::Yes => None,
            Fit::NeedsBitrate => Some(tr!("今の設定では使えません。画質を固定せずに、ビットレート (-b:v) や大きさを決めて作るときに使えます")),
            Fit::No => Some(tr!("このエンコーダーは対応していません。CPU で作る VP9・AV1 (libaom-av1)・MPEG などで使えます")),
        }
    }
}

/// 画面の選択肢の文と、その説明
pub fn label() -> &'static str {
    tr!("2 回通して、ビットレートをうまく割り振る")
}

pub fn hint() -> &'static str {
    tr!("1 回目で動画全体の動きと細かさを調べ、2 回目でビットレートを割り振ります。決めた大きさに収まりやすく、同じ大きさならきれいになりますが、時間は 2 倍近く掛かります")
}

/// 映像の引数 `args`（`-c:v` を含む）で、2 回通せるか
pub fn fit(args: &[String]) -> Fit {
    let get = |names: &[&str]| args.windows(2).rev().find(|a| names.contains(&a[0].as_str())).map(|a| a[1].as_str());
    let Some(enc) = get(&["-c:v", "-vcodec", "-codec:v", "-c:v:0"]) else { return Fit::No };
    let bitrate = get(&["-b:v", "-b", "-b:v:0"]).is_some_and(|v| v.trim_start_matches(['0', '.']).starts_with(|c: char| c.is_ascii_digit()));
    let fixed = get(&["-crf", "-qp", "-q:v", "-q", "-qscale", "-qscale:v"]).is_some();
    match enc {
        // 画質を固定するときも、1 回目の結果でコマの種類と画質の振り分けを決める
        "libvpx" | "libvpx-vp9" | "libaom-av1" => Fit::Yes,
        // 可逆: 1 回目で数えた値の出やすさで、小さくなる
        "huffyuv" | "ffvhuff" if get(&["-context"]) != Some("1") => Fit::Yes,
        "ffv1" if get(&["-coder"]).is_some_and(|c| c != "0" && c != "rice") => Fit::Yes,
        "libsvtav1" | "libvvenc" | "libtheora" | "mpeg1video" | "mpeg2video" | "mpeg4" | "msmpeg4v2" | "msmpeg4" | "wmv1" | "wmv2" | "flv" | "h261" | "h263" | "h263p" | "rv10" | "rv20" | "snow"
        | "libx264" | "libx264rgb" | "libxvid" => {
            if bitrate && !fixed { Fit::Yes } else { Fit::NeedsBitrate }
        }
        _ => Fit::No,
    }
}

/// 2 回通す印が付いているか（記録の場所まで自分で書いたものは、そのまま 1 回で動かす）
pub fn wanted(args: &[String]) -> bool {
    args.windows(2).any(|a| a[0] == "-pass" && a[1] == "2") && !args.iter().any(|a| a == "-passlogfile")
}

/// 印を外す
pub fn strip(args: &[String]) -> Vec<String> {
    let mut v = args.to_vec();
    if let Some(i) = v.iter().position(|a| a == "-pass").filter(|i| i + 1 < v.len()) {
        v.drain(i..i + 2);
    }
    v
}

/// できるなら印を付ける
pub fn add(args: &mut Vec<String>) {
    if fit(args) == Fit::Yes && !args.iter().any(|a| a == "-pass") {
        args.extend(["-pass", "2"].map(String::from));
    }
}

/// `args`（最後が出力のファイル）を、1 回目（映像だけを調べて、何も書かない）と 2 回目の引数に分ける
pub fn split(args: &[String], log: &Log) -> [Vec<String>; 2] {
    let of = |n: &str| {
        let mut v = args.to_vec();
        if let Some(i) = v.iter().position(|a| a == "-pass").filter(|i| i + 1 < v.len()) {
            v.splice(i..i + 2, ["-pass", n, "-passlogfile", &log.prefix()].map(String::from));
        }
        // コマを補うか (MPG などは、抜けた所を前のコマで埋める) は、書き手の形式で決まる。1 回目は書き手が違うので、同じ決まりを書いておく
        // (コマの数が違うと、2 回目が「記録より長い」と失敗する)
        if !v.iter().any(|a| a == "-fps_mode" || a == "-vsync") {
            let ext = Path::new(args.last().map_or("", |a| a)).extension().unwrap_or_default().to_string_lossy().to_ascii_lowercase();
            let fixed = ["mpg", "mpeg", "vob", "m1v", "m2v", "dv", "wmv", "asf", "mxf"].contains(&ext.as_str());
            let at = v.len().saturating_sub(1);
            v.splice(at..at, ["-fps_mode", if fixed { "cfr" } else { "vfr" }].map(String::from));
        }
        v
    };
    let mut first = of("1");
    first.pop();
    first.extend(["-an", "-sn", "-dn", "-f", "null", "-"].map(String::from));
    [first, of("2")]
}

/// 1 回目の記録の置き場（落とすと消える）
pub struct Log(PathBuf);

impl Log {
    /// `name` は一時フォルダの中の名前の頭（うしろにプロセスの番号が付く）
    pub fn new(name: &str) -> std::io::Result<Log> {
        static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let d = std::env::temp_dir().join(format!("{name}{}-pass{}", std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
        std::fs::create_dir_all(&d)?;
        Ok(Log(d))
    }

    pub fn dir(&self) -> &Path {
        &self.0
    }

    fn prefix(&self) -> String {
        self.0.join("log").to_string_lossy().into_owned()
    }
}

impl Drop for Log {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> Vec<String> {
        s.split(' ').map(String::from).collect()
    }

    #[test]
    fn knows_which_encoders_can() {
        for (a, want) in [
            ("-c:v libvpx-vp9 -crf 33 -b:v 0", Fit::Yes),
            ("-c:v libaom-av1 -crf 30 -b:v 20M", Fit::Yes),
            ("-c:v libsvtav1 -crf 30", Fit::NeedsBitrate),
            ("-c:v libsvtav1 -b:v 4M", Fit::Yes),
            ("-c:v libsvtav1 -b:v 0", Fit::NeedsBitrate),
            ("-c:v mpeg2video -b:v 8000k -maxrate 8000k -qmin 3", Fit::Yes),
            ("-c:v mpeg4 -q:v 4", Fit::NeedsBitrate),
            ("-c:v ffv1 -level 3", Fit::No),
            ("-c:v ffv1 -level 3 -coder 1", Fit::Yes),
            ("-c:v ffvhuff", Fit::Yes),
            ("-c:v hevc_nvenc -b:v 40M -multipass fullres", Fit::No),
            ("-c:v libopenh264 -b:v 4M", Fit::No),
            ("-c:v copy", Fit::No),
            ("-c:a aac", Fit::No),
        ] {
            assert_eq!(fit(&v(a)), want, "{a}");
            let mut b = v(a);
            add(&mut b);
            assert_eq!(wanted(&b), want == Fit::Yes, "{a}");
            assert_eq!(strip(&b), v(a));
        }
        // 自分で記録の場所まで書いたものは、そのまま
        assert!(!wanted(&v("-c:v mpeg4 -b:v 1M -pass 2 -passlogfile x")));
    }

    #[test]
    fn splits_into_two_runs() {
        let log = Log::new("lemonteavideo-test-").unwrap();
        let dir = log.dir().to_path_buf();
        assert!(dir.is_dir());
        let [a, b] = split(&v("-y -i in.mkv -map 0:v -map 0:a -c:v mpeg4 -b:v 1M -c:a aac -pass 2 -movflags +faststart out.mp4"), &log);
        let p = log.prefix();
        assert_eq!(a.join(" "), format!("-y -i in.mkv -map 0:v -map 0:a -c:v mpeg4 -b:v 1M -c:a aac -pass 1 -passlogfile {p} -movflags +faststart -fps_mode vfr -an -sn -dn -f null -"));
        assert_eq!(b.join(" "), format!("-y -i in.mkv -map 0:v -map 0:a -c:v mpeg4 -b:v 1M -c:a aac -pass 2 -passlogfile {p} -movflags +faststart -fps_mode vfr out.mp4"));
        drop(log);
        assert!(!dir.exists());
    }
}
