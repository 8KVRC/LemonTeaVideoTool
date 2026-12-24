//! 前回使った設定（出力の形式・AAC のエンコーダー・直接入力のコマンド・保存先）を覚えて、次に開いたときに戻す。
//!
//! 全機能共通の設定ファイル（`ffmpeg_exe::settings_file`: `%APPDATA%\lemonteavideo\settings.json`）に、
//! `convert_` で始まる項目として書く。ファイルごとの値（入力ファイル・残すトラック）は覚えない。
//! 読むときは、知らない値・型の違う値・今は使えないエンコーダーを既定の値に戻す（落ちない）。

use crate::plan::{AacEncoder, AudioFormat, AudioMode, VIDEO_FORMATS};
use crate::Container;
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};

/// 設定ファイルの項目
const CONTAINER: &str = "convert_container";
const KEEP_VIDEO: &str = "convert_keep_video";
const AUDIO: &str = "convert_audio";
const AAC: &str = "convert_aac";
const CUSTOM: &str = "convert_custom";
const CUSTOM_TEXT: &str = "convert_custom_text";
/// 保存先を選んだフォルダにするか / そのフォルダ（前からある項目）
const OUT_DIR_ON: &str = "convert_use_out_dir";
const OUT_DIR: &str = "convert_out_dir";

/// 覚える設定
#[derive(Clone, Debug, PartialEq)]
pub struct Saved {
    pub container: Container,
    pub keep_video: bool,
    pub audio: AudioMode,
    pub aac: AacEncoder,
    pub custom: bool,
    pub custom_text: String,
    pub use_out_dir: bool,
    pub out_dir: PathBuf,
}

impl Saved {
    /// 既定の値（`aac_choices` の最初のエンコーダー）
    pub fn defaults(aac_choices: &[AacEncoder]) -> Saved {
        Saved {
            container: Container::Video(0),
            keep_video: true,
            audio: AudioMode::Keep,
            aac: aac_choices.first().copied().unwrap_or(AacEncoder::Ffmpeg),
            custom: false,
            custom_text: String::new(),
            use_out_dir: false,
            out_dir: PathBuf::new(),
        }
    }

    /// 設定ファイルの中身から読む。無い・壊れた・知らない値の項目は既定の値にする
    pub fn from_json(v: &Value, aac_choices: &[AacEncoder]) -> Saved {
        let d = Saved::defaults(aac_choices);
        let s = |k: &str| v.get(k).and_then(Value::as_str);
        let b = |k: &str| v.get(k).and_then(Value::as_bool);
        let container = match s(CONTAINER) {
            Some("audio") => Container::AudioOnly,
            Some(e) => VIDEO_FORMATS.iter().position(|f| f.ext == e).map(Container::Video).unwrap_or(d.container),
            None => d.container,
        };
        let audio = match s(AUDIO) {
            Some("keep") => AudioMode::Keep,
            Some("none") => AudioMode::Remove,
            Some(k) => AudioFormat::ALL.into_iter().find(|f| audio_key(*f) == k).map(AudioMode::Convert).unwrap_or(d.audio),
            None => d.audio,
        };
        // コンテナに入れられない組み合わせは「そのまま」にする（画面で選べない組み合わせ）
        let audio = match (container, audio) {
            (Container::Video(i), AudioMode::Convert(f)) if !crate::plan::audio_fits(i, f) => AudioMode::Keep,
            (Container::AudioOnly, AudioMode::Remove) => AudioMode::Keep,
            (_, a) => a,
        };
        // 今は使えないエンコーダー（CoreAudio AAC が無い PC など）は既定のものにする。
        // libfdk_aac は使えるかを調べ終えるまで分からないので残す（使えなければ画面の側で既定のものに戻す）
        let aac = match s(AAC) {
            Some("coreaudio") if aac_choices.contains(&AacEncoder::CoreAudio) => AacEncoder::CoreAudio,
            Some("fdk") => AacEncoder::Fdk,
            Some("ffmpeg") if aac_choices.contains(&AacEncoder::Ffmpeg) => AacEncoder::Ffmpeg,
            _ => d.aac,
        };
        Saved {
            container,
            keep_video: b(KEEP_VIDEO).unwrap_or(d.keep_video),
            audio,
            aac,
            custom: b(CUSTOM).unwrap_or(d.custom),
            custom_text: s(CUSTOM_TEXT).map(String::from).unwrap_or(d.custom_text),
            use_out_dir: b(OUT_DIR_ON).unwrap_or(d.use_out_dir),
            out_dir: s(OUT_DIR).map(PathBuf::from).unwrap_or(d.out_dir),
        }
    }

    /// 設定ファイルの項目と値
    fn entries(&self) -> [(&'static str, Value); 8] {
        let container = match self.container {
            Container::Video(i) => VIDEO_FORMATS.get(i).map(|f| f.ext).unwrap_or("mp4"),
            Container::AudioOnly => "audio",
        };
        let audio = match self.audio {
            AudioMode::Keep => "keep",
            AudioMode::Remove => "none",
            AudioMode::Convert(f) => audio_key(f),
        };
        let aac = match self.aac {
            AacEncoder::CoreAudio => "coreaudio",
            AacEncoder::Fdk => "fdk",
            AacEncoder::Ffmpeg => "ffmpeg",
        };
        [
            (CONTAINER, container.into()),
            (KEEP_VIDEO, self.keep_video.into()),
            (AUDIO, audio.into()),
            (AAC, aac.into()),
            (CUSTOM, self.custom.into()),
            (CUSTOM_TEXT, self.custom_text.clone().into()),
            (OUT_DIR_ON, self.use_out_dir.into()),
            (OUT_DIR, self.out_dir.to_string_lossy().into_owned().into()),
        ]
    }
}

/// 音声の形式の設定ファイルでの名前（コマンドラインの --audio と同じ）
fn audio_key(f: AudioFormat) -> &'static str {
    match f {
        AudioFormat::Opus => "opus",
        AudioFormat::Aac => "aac",
        AudioFormat::Flac => "flac",
        AudioFormat::Wav => "wav",
        AudioFormat::Wma => "wma",
        AudioFormat::Mp3 => "mp3",
    }
}

/// 設定ファイル `path` から読む（無い・壊れたファイルなら既定の値）
pub fn load_from(path: Option<&Path>, aac_choices: &[AacEncoder]) -> Saved {
    let v = path.and_then(|p| std::fs::read_to_string(p).ok()).and_then(|s| serde_json::from_str::<Value>(&s).ok()).unwrap_or(Value::Null);
    Saved::from_json(&v, aac_choices)
}

/// `old` から `new` で変わった項目だけを設定ファイル `path` に書く（ほかの項目・ほかの機能の設定はそのまま）。
/// 変わっていない項目は書かないので、今は使えないエンコーダーなどで既定の値に戻した項目も、ファイルには前の値が残る
pub fn save_changes(path: &Path, old: &Saved, new: &Saved) -> std::io::Result<()> {
    let changed: Vec<(&str, Value)> = new.entries().into_iter().zip(old.entries()).filter(|(n, o)| n.1 != o.1).map(|(n, _)| n).collect();
    if changed.is_empty() {
        return Ok(());
    }
    let text = std::fs::read_to_string(path).ok();
    let read = text.as_deref().and_then(|s| serde_json::from_str::<Map<String, Value>>(s).ok());
    if read.is_none() && text.as_deref().is_some_and(|s| !s.trim().is_empty()) {
        // 読めない設定ファイルは、置き換える前に写しを残す (全機能の設定が入っているため)
        lemonteavideo_media::ffmpeg_exe::keep_broken(path);
    }
    let mut all = read.unwrap_or_default();
    for (k, v) in changed {
        all.insert(k.to_string(), v);
    }
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    lemonteavideo_media::ffmpeg_exe::write_whole(path, &serde_json::to_string_pretty(&all).unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL_AAC: &[AacEncoder] = &[AacEncoder::CoreAudio, AacEncoder::Ffmpeg];

    /// 一時フォルダの設定ファイル（本物の設定ファイルには触らない）
    fn temp_settings(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ltv_convert_settings_{}_{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d.join("settings.json")
    }

    /// 読めない設定ファイルは、置き換える前に写しを残す
    #[test]
    fn broken_file_is_kept() {
        let p = temp_settings("broken_kept");
        std::fs::write(&p, "{ 壊れた").unwrap();
        let old = sample();
        let new = Saved { keep_video: !old.keep_video, ..sample() };
        save_changes(&p, &old, &new).unwrap();
        assert_eq!(std::fs::read_to_string(p.with_file_name("settings.json.broken")).unwrap(), "{ 壊れた");
        assert!(serde_json::from_str::<Value>(&std::fs::read_to_string(&p).unwrap()).is_ok());
        let _ = std::fs::remove_dir_all(p.parent().unwrap());
    }

    fn sample() -> Saved {
        Saved {
            container: Container::Video(VIDEO_FORMATS.iter().position(|f| f.ext == "mkv").unwrap()),
            keep_video: false,
            audio: AudioMode::Convert(AudioFormat::Flac),
            aac: AacEncoder::Ffmpeg,
            custom: true,
            custom_text: "-i {in} -c copy {out}.mkv".into(),
            use_out_dir: true,
            out_dir: PathBuf::from(r"D:\出力"),
        }
    }

    #[test]
    fn round_trip_keeps_other_settings() {
        let p = temp_settings("round_trip");
        std::fs::write(&p, r#"{"ffmpeg_path": "C:\\ffmpeg.exe", "theme": "dark"}"#).unwrap();
        let first = load_from(Some(&p), ALL_AAC);
        assert_eq!(first, Saved::defaults(ALL_AAC));
        save_changes(&p, &first, &sample()).unwrap();
        assert_eq!(load_from(Some(&p), ALL_AAC), sample());
        // ほかの機能の項目は残る
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(v["ffmpeg_path"], "C:\\ffmpeg.exe");
        assert_eq!(v["theme"], "dark");
        // 音声だけ
        let audio_only = Saved { container: Container::AudioOnly, audio: AudioMode::Convert(AudioFormat::Aac), aac: AacEncoder::CoreAudio, ..sample() };
        save_changes(&p, &sample(), &audio_only).unwrap();
        assert_eq!(load_from(Some(&p), ALL_AAC), audio_only);
        let _ = std::fs::remove_dir_all(p.parent().unwrap());
    }

    #[test]
    fn missing_or_broken_file_gives_defaults() {
        let p = temp_settings("broken");
        assert_eq!(load_from(Some(&p), ALL_AAC), Saved::defaults(ALL_AAC));
        assert_eq!(load_from(None, ALL_AAC), Saved::defaults(ALL_AAC));
        std::fs::write(&p, "{ 壊れた").unwrap();
        assert_eq!(load_from(Some(&p), ALL_AAC), Saved::defaults(ALL_AAC));
        std::fs::write(&p, "[1, 2]").unwrap();
        assert_eq!(load_from(Some(&p), ALL_AAC), Saved::defaults(ALL_AAC));
        // 壊れたファイルにも書ける（壊れた中身は捨てる）
        save_changes(&p, &Saved::defaults(ALL_AAC), &sample()).unwrap();
        assert_eq!(load_from(Some(&p), ALL_AAC), sample());
        let _ = std::fs::remove_dir_all(p.parent().unwrap());
    }

    #[test]
    fn unknown_values_fall_back_to_defaults() {
        let v = serde_json::json!({
            "convert_container": "flv",
            "convert_keep_video": "はい",
            "convert_audio": "dts",
            "convert_aac": "qaac",
            "convert_custom": 1,
            "convert_custom_text": ["x"],
            "convert_use_out_dir": null,
            "convert_out_dir": 5,
        });
        assert_eq!(Saved::from_json(&v, ALL_AAC), Saved::defaults(ALL_AAC));
    }

    #[test]
    fn unavailable_encoder_falls_back() {
        let v = serde_json::json!({ "convert_aac": "coreaudio" });
        // CoreAudio AAC が無い PC では FFmpeg AAC
        assert_eq!(Saved::from_json(&v, &[AacEncoder::Ffmpeg]).aac, AacEncoder::Ffmpeg);
        assert_eq!(Saved::from_json(&v, ALL_AAC).aac, AacEncoder::CoreAudio);
        // libfdk_aac は調べ終えてから画面の側で判断するので残す
        assert_eq!(Saved::from_json(&serde_json::json!({ "convert_aac": "fdk" }), &[AacEncoder::Ffmpeg]).aac, AacEncoder::Fdk);
    }

    #[test]
    fn audio_that_does_not_fit_becomes_keep() {
        // WMA は MP4 に入れられない
        let mp4 = VIDEO_FORMATS.iter().position(|f| f.ext == "mp4").unwrap();
        assert!(!crate::plan::audio_fits(mp4, AudioFormat::Wma));
        let v = serde_json::json!({ "convert_container": "mp4", "convert_audio": "wma" });
        let s = Saved::from_json(&v, ALL_AAC);
        assert_eq!((s.container, s.audio), (Container::Video(mp4), AudioMode::Keep));
        // 音声だけで「入れない」は選べない
        let v = serde_json::json!({ "convert_container": "audio", "convert_audio": "none" });
        assert_eq!(Saved::from_json(&v, ALL_AAC).audio, AudioMode::Keep);
    }

    #[test]
    fn only_changed_keys_are_written() {
        let p = temp_settings("changed");
        // CoreAudio AAC が無い PC で読むと FFmpeg AAC になるが、ほかの項目を変えても coreaudio は消えない
        std::fs::write(&p, r#"{"convert_aac": "coreaudio"}"#).unwrap();
        let loaded = load_from(Some(&p), &[AacEncoder::Ffmpeg]);
        assert_eq!(loaded.aac, AacEncoder::Ffmpeg);
        save_changes(&p, &loaded, &Saved { keep_video: false, ..loaded.clone() }).unwrap();
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(v["convert_aac"], "coreaudio");
        assert_eq!(v["convert_keep_video"], false);
        assert!(v.get("convert_container").is_none());
        let _ = std::fs::remove_dir_all(p.parent().unwrap());
    }
}
