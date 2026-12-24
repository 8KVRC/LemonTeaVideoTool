//! 出力コンテナの判定（チャプターを入れられるか）。

use std::path::Path;

/// 出力の形式名（ffmpeg の `-f` の名前）。引数に `-f` があればそれ、なければ拡張子から（小文字）
pub fn output_format(output: &Path, args: &[String]) -> Option<String> {
    if let Some(i) = args.iter().rposition(|a| a == "-f") {
        if let Some(f) = args.get(i + 1) {
            return Some(f.to_ascii_lowercase());
        }
    }
    output.extension().map(|e| e.to_string_lossy().to_ascii_lowercase())
}

/// チャプターを入れられる形式（ffmpeg の muxer がチャプターを書くもの）。拡張子でも `-f` の名前でもよい
const WITH_CHAPTERS: &[&str] = &["mkv", "mka", "mk3d", "matroska", "webm", "mp4", "m4v", "m4a", "mov", "3gp", "3g2", "ipod", "ismv", "f4v", "ogg", "ogv", "oga", "opus", "mp3", "wmv", "wma", "asf"];

/// チャプターを入れられないことが分かっている形式（理由を示すため）
const WITHOUT_CHAPTERS: &[&str] = &["avi", "mxf", "ts", "m2ts", "mts", "mpegts", "mpg", "mpeg", "vob", "flv", "wav", "aac", "h264", "hevc", "y4m"];

/// チャプターを入れられるなら Ok。入れられない（または分からない）ならその理由
pub fn chapters_support(output: &Path, args: &[String]) -> Result<(), String> {
    match output_format(output, args) {
        None => Err(tr!("出力先に拡張子がないため、チャプターを入れられる形式か分かりません").into()),
        Some(f) if WITH_CHAPTERS.contains(&f.as_str()) => Ok(()),
        Some(f) if WITHOUT_CHAPTERS.contains(&f.as_str()) => Err(tf!("{} の形式はチャプターを入れられません (MKV・MP4・MOV・WebM などにしてください)", f.to_ascii_uppercase())),
        Some(f) => Err(tf!("{} の形式にチャプターを入れられるか分からないため、入れません (MKV・MP4・MOV・WebM などにしてください)", f.to_ascii_uppercase())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn by_extension_and_format() {
        let none: Vec<String> = vec![];
        assert!(chapters_support(Path::new("a.MKV"), &none).is_ok());
        assert!(chapters_support(Path::new("a.mp4"), &none).is_ok());
        assert!(chapters_support(Path::new("a.mov"), &none).is_ok());
        assert!(chapters_support(Path::new("a.webm"), &none).is_ok());
        assert!(chapters_support(Path::new("a.mp3"), &none).is_ok());
        assert!(chapters_support(Path::new("a.wmv"), &none).is_ok());
        assert!(chapters_support(Path::new("a.avi"), &none).unwrap_err().contains("AVI"));
        assert!(chapters_support(Path::new("a.xyz"), &none).is_err());
        assert!(chapters_support(Path::new("a"), &none).is_err());
        // -f が拡張子より優先
        let f = vec!["-c:v".to_string(), "x".to_string(), "-f".to_string(), "mpegts".to_string()];
        assert!(chapters_support(Path::new("a.mp4"), &f).is_err());
        let f = vec!["-f".to_string(), "matroska".to_string()];
        assert!(chapters_support(Path::new("a.bin"), &f).is_ok());
    }
}
