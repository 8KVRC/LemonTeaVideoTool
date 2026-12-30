//! 前回使った設定（すること・その設定・AAC のエンコーダー・直接入力のコマンド・保存先）を覚えて、次に開いたときに戻す。
//!
//! 全機能共通の設定ファイル（`ffmpeg_exe::settings_file`: `%APPDATA%\lemonteavideo\settings.json`）に、
//! `convert_` で始まる項目として書く。ファイルごとの値（入力ファイル・残すトラック・手動の直し方）は覚えない。
//! 読むときは、知らない値・型の違う値・今は使えないエンコーダーを既定の値に戻す（落ちない）。
//!
//! 古い映像の直しの自動・手動は、一度も変えていなければ、初めて起動したときに選んだ使い方（`lemonteavideo_ui::experience`）で決まる。
//! インターレース解除と比率の反映の自動・手動は、動画編集の環境設定（`auto_deinterlace`）と同じにして、変換で変えたら変換だけの値になる。

use crate::make::{Custom, Preset, Purpose, Quality, RAW, Size, VideoMode, Want};
use crate::plan::{AacEncoder, AudioFormat, AudioMode, VIDEO_FORMATS, intern};
use lemonteavideo_core::Rational;
use lemonteavideo_media::sites::{Account, Site};
use lemonteavideo_ui::experience::{self, Experience};
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};

/// 設定ファイルの項目
const PURPOSE: &str = "convert_purpose";
const SITE: &str = "convert_site";
const PREMIUM: &str = "convert_site_premium";
const HIGH_QUALITY: &str = "convert_high_quality";
const ANY_PRESET: &str = "convert_legacy_format";
const WEB_PRESET: &str = "convert_web_format";
const VP9_CPU: &str = "convert_web_vp9_cpu";
const ANY_SIZE: &str = "convert_legacy_size";
const WEB_SIZE: &str = "convert_web_size";
/// 1 秒のコマの数（`Want::fps` の並び）
const FPS: [&str; 4] = ["convert_site_fps", "convert_legacy_fps", "convert_web_fps", "convert_custom_fps"];
const QUALITY: &str = "convert_quality";
/// 大きさを決める (MB。0 は決めない)。`Want::limits` の番号と名前
const LIMITS: [(usize, &str); 3] = [(1, "convert_legacy_limit_mb"), (2, "convert_web_limit_mb"), (3, "convert_custom_limit_mb")];
/// カスタムのコンテナ・映像・音声・解像度
const C_CONTAINER: &str = "convert_custom_container";
const C_VIDEO: &str = "convert_custom_video";
const C_AUDIO: &str = "convert_custom_audio";
const C_SIZE: &str = "convert_custom_size";
const C_VIDEO_ARGS: &str = "convert_custom_video_args";
const C_AUDIO_ARGS: &str = "convert_custom_audio_args";
const NO_AUDIO: &str = "convert_no_audio";
const MULTIPASS: &str = "convert_multipass";
const KEEP: &str = "convert_keep";
const FIX_AUTO: &str = "convert_fix_auto";
const LETTERBOX: &str = "convert_letterbox";
/// 個別設定にするか（ファイルごとの設定は覚えない）
const EACH: &str = "convert_each";
/// 形式だけ変えるときの入れ物と音声（1.0.0 では、音声だけのときの形式も `convert_audio` に入っていた）
const CONTAINER: &str = "convert_container";
const AUDIO: &str = "convert_audio";
const SOUND: &str = "convert_sound";
const AAC: &str = "convert_aac";
const CUSTOM: &str = "convert_custom";
const CUSTOM_TEXT: &str = "convert_custom_text";
/// 保存先を選んだフォルダにするか / そのフォルダ（前からある項目）
const OUT_DIR_ON: &str = "convert_use_out_dir";
const OUT_DIR: &str = "convert_out_dir";
/// 動画編集の「インターレース素材は自動で解除」
const EDITOR_FIX_AUTO: &str = "auto_deinterlace";

/// 覚える設定
#[derive(Clone, Debug, PartialEq)]
pub struct Saved {
    pub want: Want,
    /// レターボックスを自動で削る
    pub letterbox: bool,
    /// 古い映像を自動で直す（オフなら、ファイルごとに選ぶ）
    pub fix_auto: bool,
    pub aac: AacEncoder,
    /// 個別設定にする（オフなら一括設定）
    pub each: bool,
    pub custom: bool,
    pub custom_text: String,
    pub use_out_dir: bool,
    pub out_dir: PathBuf,
}

/// 設定ファイルに書かれた使い方（まだ選んでいなければ None）
pub fn experience_of(v: &Value) -> Option<Experience> {
    [experience::KEY, experience::CONVERT_KEY].iter().find_map(|k| Experience::parse(v.get(k)?.as_str()?))
}

impl Saved {
    /// 既定の値（使い方と、`aac_choices` の最初のエンコーダー）
    pub fn defaults(aac_choices: &[AacEncoder], e: Option<Experience>) -> Saved {
        Saved {
            want: Default::default(),
            // 使い方によらず、はじめは削る (ユーザーの決定)
            letterbox: true,
            fix_auto: e != Some(Experience::Veteran),
            aac: aac_choices.first().copied().unwrap_or(AacEncoder::Ffmpeg),
            each: false,
            custom: false,
            custom_text: String::new(),
            use_out_dir: false,
            out_dir: PathBuf::new(),
        }
    }

    /// 設定ファイルの中身から読む。無い・壊れた・知らない値の項目は既定の値にする
    pub fn from_json(v: &Value, aac_choices: &[AacEncoder]) -> Saved {
        let d = Saved::defaults(aac_choices, experience_of(v));
        let s = |k: &str| v.get(k).and_then(Value::as_str);
        let b = |k: &str, d: bool| v.get(k).and_then(Value::as_bool).unwrap_or(d);
        let w = &d.want;
        let preset = |k: &str, p: Purpose, d: Preset| s(k).and_then(|x| p.presets().iter().copied().find(|z| z.id() == x)).unwrap_or(d);
        let size = |k: &str, p: Purpose, d: Size| s(k).and_then(|x| p.sizes().iter().copied().find(|z| z.id() == x)).unwrap_or(d);
        // 1.0.0 の「音声だけ」は、音声だけ取り出すときの形式に
        let audio_only = s(CONTAINER) == Some("audio");
        let container = s(CONTAINER).and_then(|e| VIDEO_FORMATS.iter().position(|f| f.ext == e)).unwrap_or(w.container);
        let format = |k: &str| s(k).and_then(|x| AudioFormat::ALL.into_iter().find(|f| audio_key(*f) == x));
        let mode = |k: &str, container: usize| match (s(k), format(k)) {
            (Some("none"), _) => AudioMode::Remove,
            // コンテナに入れられない組み合わせは「そのまま」にする（画面で選べない組み合わせ）
            (_, Some(f)) if crate::plan::audio_fits(container, f) => AudioMode::Convert(f),
            (Some(e), _) if k == C_AUDIO && e.len() > RAW.len() && e.starts_with(RAW) => AudioMode::Raw(intern(&e[RAW.len()..])),
            _ => AudioMode::Keep,
        };
        let audio = if audio_only { w.audio } else { mode(AUDIO, container) };
        let c_container = s(C_CONTAINER).and_then(|e| VIDEO_FORMATS.iter().position(|f| f.ext == e)).unwrap_or(w.custom.container);
        let custom = Custom {
            container: c_container,
            video: s(C_VIDEO).and_then(VideoMode::from_id).unwrap_or(w.custom.video),
            audio: mode(C_AUDIO, c_container),
            size: size(C_SIZE, Purpose::Custom, w.custom.size),
            video_args: s(C_VIDEO_ARGS).map(intern),
            audio_args: s(C_AUDIO_ARGS).map(intern),
        };
        let mut limits = w.limits;
        for (i, k) in LIMITS {
            limits[i] = v.get(k).and_then(Value::as_u64).filter(|n| (1..=1_000_000).contains(n)).map(|n| n as u32);
        }
        // 今は使えないエンコーダー（CoreAudio AAC が無い PC など）は既定のものにする。
        // libfdk_aac は使えるかを調べ終えるまで分からないので残す（使えなければ画面の側で既定のものに戻す）
        let aac = match s(AAC) {
            Some("coreaudio") if aac_choices.contains(&AacEncoder::CoreAudio) => AacEncoder::CoreAudio,
            Some("fdk") => AacEncoder::Fdk,
            Some("ffmpeg") if aac_choices.contains(&AacEncoder::Ffmpeg) => AacEncoder::Ffmpeg,
            _ => d.aac,
        };
        let mut site = w.site;
        site.site = s(SITE).and_then(Site::from_id).unwrap_or(site.site);
        site.account = if b(PREMIUM, false) { Account::Premium } else { Account::Free };
        site.high_quality = b(HIGH_QUALITY, site.high_quality);
        let mut fps = w.fps;
        for (k, f) in FPS.iter().zip(&mut fps) {
            *f = s(k).and_then(fps_from).unwrap_or(*f);
        }
        Saved {
            want: Want {
                purpose: s(PURPOSE).and_then(Purpose::from_id).unwrap_or(w.purpose),
                site,
                any_preset: preset(ANY_PRESET, Purpose::Any, w.any_preset),
                web_preset: preset(WEB_PRESET, Purpose::Web, w.web_preset),
                vp9_cpu: b(VP9_CPU, w.vp9_cpu),
                any_size: size(ANY_SIZE, Purpose::Any, w.any_size),
                web_size: size(WEB_SIZE, Purpose::Web, w.web_size),
                fps,
                quality: s(QUALITY).and_then(|x| Quality::ALL.into_iter().find(|q| q.id() == x)).unwrap_or(w.quality),
                limits,
                no_audio: b(NO_AUDIO, w.no_audio),
                multipass: b(MULTIPASS, w.multipass),
                keep: b(KEEP, w.keep),
                container,
                audio,
                sound: if s(SOUND).is_some() { format(SOUND) } else if audio_only { format(AUDIO) } else { w.sound },
                custom,
                vr: None,
                adjust: false,
            },
            letterbox: b(LETTERBOX, d.letterbox),
            fix_auto: b(FIX_AUTO, b(EDITOR_FIX_AUTO, d.fix_auto)),
            aac,
            each: b(EACH, d.each),
            custom: b(CUSTOM, d.custom),
            custom_text: s(CUSTOM_TEXT).map(String::from).unwrap_or(d.custom_text),
            use_out_dir: b(OUT_DIR_ON, d.use_out_dir),
            out_dir: s(OUT_DIR).map(PathBuf::from).unwrap_or(d.out_dir),
        }
    }

    /// 設定ファイルの項目と値
    fn entries(&self) -> Vec<(&'static str, Value)> {
        let w = &self.want;
        let audio_mode = |a: AudioMode| match a {
            AudioMode::Keep => "keep",
            AudioMode::Remove => "none",
            AudioMode::Convert(f) => audio_key(f),
            AudioMode::Raw(e) => intern(&format!("{RAW}{e}")),
        };
        let aac = match self.aac {
            AacEncoder::CoreAudio => "coreaudio",
            AacEncoder::Fdk => "fdk",
            AacEncoder::Ffmpeg => "ffmpeg",
        };
        let mut v: Vec<(&'static str, Value)> = vec![
            (PURPOSE, w.purpose.id().into()),
            (SITE, w.site.site.id().into()),
            (PREMIUM, (w.site.account == Account::Premium).into()),
            (HIGH_QUALITY, w.site.high_quality.into()),
            (ANY_PRESET, w.any_preset.id().into()),
            (WEB_PRESET, w.web_preset.id().into()),
            (VP9_CPU, w.vp9_cpu.into()),
            (ANY_SIZE, w.any_size.id().into()),
            (WEB_SIZE, w.web_size.id().into()),
            (QUALITY, w.quality.id().into()),
            (C_CONTAINER, VIDEO_FORMATS.get(w.custom.container).map_or("mp4", |f| f.ext).into()),
            (C_VIDEO, w.custom.video.id().into()),
            (C_AUDIO, audio_mode(w.custom.audio).into()),
            (C_SIZE, w.custom.size.id().into()),
            (C_VIDEO_ARGS, w.custom.video_args.into()),
            (C_AUDIO_ARGS, w.custom.audio_args.into()),
            (NO_AUDIO, w.no_audio.into()),
            (MULTIPASS, w.multipass.into()),
            (KEEP, w.keep.into()),
            (LETTERBOX, self.letterbox.into()),
            (FIX_AUTO, self.fix_auto.into()),
            (EACH, self.each.into()),
            (CONTAINER, VIDEO_FORMATS.get(w.container).map_or("mp4", |f| f.ext).into()),
            (AUDIO, audio_mode(w.audio).into()),
            (SOUND, w.sound.map_or("keep", audio_key).into()),
            (AAC, aac.into()),
            (CUSTOM, self.custom.into()),
            (CUSTOM_TEXT, self.custom_text.clone().into()),
            (OUT_DIR_ON, self.use_out_dir.into()),
            (OUT_DIR, self.out_dir.to_string_lossy().into_owned().into()),
        ];
        v.extend(FPS.iter().zip(&w.fps).map(|(k, f)| (*k, fps_key(*f).into())));
        v.extend(LIMITS.map(|(i, k)| (k, w.limits[i].unwrap_or(0).into())));
        v
    }
}

/// 1 秒のコマの数の、設定ファイル・コマンドラインでの書き方: original / 60 / 60000/1001
pub fn fps_key(f: Option<Rational>) -> String {
    match f {
        None => "original".into(),
        Some(r) if r.den() == 1 => r.num().to_string(),
        Some(r) => format!("{}/{}", r.num(), r.den()),
    }
}

pub fn fps_from(s: &str) -> Option<Option<Rational>> {
    if s == "original" {
        return Some(None);
    }
    let (n, d) = s.split_once('/').unwrap_or((s, "1"));
    let (n, d) = (n.parse::<i64>().ok()?, d.parse::<i64>().ok()?);
    (d > 0 && n >= d && n / d <= 1000).then(|| Some(Rational::new(n, d)))
}

/// 音声の形式の設定ファイルでの名前（コマンドラインの --audio と同じ）
pub fn audio_key(f: AudioFormat) -> &'static str {
    match f {
        AudioFormat::Opus => "opus",
        AudioFormat::Aac => "aac",
        AudioFormat::Flac => "flac",
        AudioFormat::Wav => "wav",
        AudioFormat::Vorbis => "vorbis",
        AudioFormat::Wma => "wma",
        AudioFormat::Mp3 => "mp3",
        AudioFormat::Mp2 => "mp2",
    }
}

/// 設定ファイル `path` の中身（無い・壊れたファイルなら Null）
pub fn read(path: Option<&Path>) -> Value {
    path.and_then(|p| std::fs::read_to_string(p).ok()).and_then(|s| serde_json::from_str::<Value>(&s).ok()).unwrap_or(Value::Null)
}

/// 設定ファイル `path` から読む（無い・壊れたファイルなら既定の値）
#[cfg(test)]
pub fn load_from(path: Option<&Path>, aac_choices: &[AacEncoder]) -> Saved {
    Saved::from_json(&read(path), aac_choices)
}

/// 変換で先に選んだ使い方を書く（動画編集は、次に開いたときに反映する）
pub fn save_experience(path: &Path, e: Experience) -> std::io::Result<()> {
    write_keys(path, vec![(experience::CONVERT_KEY, e.as_str().into())])
}

/// `old` から `new` で変わった項目だけを設定ファイル `path` に書く（ほかの項目・ほかの機能の設定はそのまま）。
/// 変わっていない項目は書かないので、今は使えないエンコーダーなどで既定の値に戻した項目も、ファイルには前の値が残る
pub fn save_changes(path: &Path, old: &Saved, new: &Saved) -> std::io::Result<()> {
    let mut changed: Vec<(&str, Value)> = new.entries().into_iter().zip(old.entries()).filter(|(n, o)| n.1 != o.1).map(|(n, _)| n).collect();
    if changed.is_empty() {
        return Ok(());
    }
    // 1.0.0 の「音声だけ」の形 (入れ物の項目が "audio") は、入れ物・音声・取り出す形式の 3 つで読み分けている。
    // 一部だけを書くと、次に開いたときに別の意味になるので、3 つとも今の形で書く
    let file: Option<Value> = std::fs::read_to_string(path).ok().and_then(|s| serde_json::from_str(&s).ok());
    if file.is_some_and(|v| v.get(CONTAINER).and_then(Value::as_str) == Some("audio")) {
        let more: Vec<(&str, Value)> = new.entries().into_iter().filter(|(k, _)| [CONTAINER, AUDIO, SOUND].contains(k) && !changed.iter().any(|c| c.0 == *k)).collect();
        changed.extend(more);
    }
    write_keys(path, changed)
}

fn write_keys(path: &Path, changed: Vec<(&str, Value)>) -> std::io::Result<()> {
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
pub mod tests {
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
        let new = Saved { fix_auto: !old.fix_auto, ..sample() };
        save_changes(&p, &old, &new).unwrap();
        assert_eq!(std::fs::read_to_string(p.with_file_name("settings.json.broken")).unwrap(), "{ 壊れた");
        assert!(serde_json::from_str::<Value>(&std::fs::read_to_string(&p).unwrap()).is_ok());
        let _ = std::fs::remove_dir_all(p.parent().unwrap());
    }

    fn defaults() -> Saved {
        Saved::defaults(ALL_AAC, None)
    }

    /// どの項目も既定と違う設定
    pub fn sample() -> Saved {
        Saved {
            want: Want {
                purpose: Purpose::Custom,
                site: lemonteavideo_media::sites::Options { site: Site::Niconico, account: Account::Premium, high_quality: !defaults().want.site.high_quality, ..defaults().want.site },
                any_preset: Preset::Mpg,
                web_preset: Preset::Vp9,
                vp9_cpu: true,
                any_size: Size::P720,
                web_size: Size::K4,
                fps: [Some(Rational::integer(30)), None, Some(Rational::new(60000, 1001)), Some(Rational::integer(24))],
                quality: Quality::Fine,
                limits: [None, Some(25), Some(10), Some(700)],
                no_audio: true,
                multipass: true,
                keep: false,
                container: VIDEO_FORMATS.iter().position(|f| f.ext == "mkv").unwrap(),
                audio: AudioMode::Convert(AudioFormat::Flac),
                sound: Some(AudioFormat::Opus),
                custom: Custom { container: VIDEO_FORMATS.iter().position(|f| f.ext == "mov").unwrap(), video: VideoMode::Make(crate::make::Codec::H264), audio: AudioMode::Convert(AudioFormat::Wav), size: Size::P480, video_args: Some("-b:v 9M"), audio_args: Some("") },
                vr: None,
                adjust: false,
            },
            letterbox: false,
            fix_auto: false,
            aac: AacEncoder::Ffmpeg,
            each: true,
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
        assert_eq!(first, defaults());
        save_changes(&p, &first, &sample()).unwrap();
        assert_eq!(load_from(Some(&p), ALL_AAC), sample());
        // ほかの機能の項目は残る
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(v["ffmpeg_path"], "C:\\ffmpeg.exe");
        assert_eq!(v["theme"], "dark");
        // どの項目も書かれている (既定と同じ値の項目は書かないので、全部を変えた見本で確かめる)
        let same: Vec<_> = sample().entries().into_iter().filter(|e| defaults().entries().contains(e)).map(|e| e.0).collect();
        assert_eq!(same, [""; 0]);
        assert_eq!(v.as_object().unwrap().keys().filter(|k| k.starts_with("convert_")).count(), sample().entries().len());
        let _ = std::fs::remove_dir_all(p.parent().unwrap());
    }

    #[test]
    fn missing_or_broken_file_gives_defaults() {
        let p = temp_settings("broken");
        assert_eq!(load_from(Some(&p), ALL_AAC), defaults());
        assert_eq!(load_from(None, ALL_AAC), defaults());
        std::fs::write(&p, "{ 壊れた").unwrap();
        assert_eq!(load_from(Some(&p), ALL_AAC), defaults());
        std::fs::write(&p, "[1, 2]").unwrap();
        assert_eq!(load_from(Some(&p), ALL_AAC), defaults());
        // 壊れたファイルにも書ける（壊れた中身は捨てる）
        save_changes(&p, &defaults(), &sample()).unwrap();
        assert_eq!(load_from(Some(&p), ALL_AAC), sample());
        let _ = std::fs::remove_dir_all(p.parent().unwrap());
    }

    #[test]
    fn unknown_values_fall_back_to_defaults() {
        let v = serde_json::json!({
            "convert_purpose": "burn", "convert_site": 3, "convert_legacy_size": "4k", "convert_web_fps": "0/0", "convert_legacy_fps": "速く",
            "convert_quality": null, "convert_web_limit_mb": -5, "convert_custom_limit_mb": "多め", "convert_custom_container": "flv", "convert_custom_video": "vp8", "convert_custom_audio": 1, "convert_custom_size": "huge", "convert_keep": "はい", "convert_container": "flv", "convert_audio": "dts", "convert_sound": "dts",
            "convert_aac": "qaac", "convert_custom": 1, "convert_custom_text": ["x"], "convert_use_out_dir": null, "convert_out_dir": 5,
        });
        assert_eq!(Saved::from_json(&v, ALL_AAC), defaults());
    }

    /// 初めて起動したときに選んだ使い方で、はじめの画面が変わる。自分で変えた項目は、そのまま
    #[test]
    fn follows_the_first_choice() {
        let load = |v: Value| Saved::from_json(&v, ALL_AAC);
        let (b, s, v) = (load(serde_json::json!({"experience": "beginner"})), load(serde_json::json!({"experience": "standard"})), load(serde_json::json!({"experience": "veteran"})));
        // はじめのカードは、どれも「小さくして保存」。ベテランだけ、古い映像の直しが手動
        assert_eq!((b.want.purpose, b.fix_auto), (Purpose::Web, true));
        assert_eq!((s.want.purpose, s.fix_auto), (Purpose::Web, true));
        assert_eq!((v.want.purpose, v.fix_auto), (Purpose::Web, false));
        // 変換で先に選んだもの
        assert_eq!(load(serde_json::json!({"convert_experience": "beginner"})), b);
        // 動画編集の環境設定で、自動の解除を切り替えていれば、それに合わせる。変換で変えたら、変換の値
        assert!(!load(serde_json::json!({"experience": "standard", "auto_deinterlace": false})).fix_auto);
        assert!(load(serde_json::json!({"experience": "veteran", "auto_deinterlace": false, "convert_fix_auto": true})).fix_auto);
        assert_eq!(load(serde_json::json!({"experience": "beginner", "convert_purpose": "site"})).want.purpose, Purpose::Site);
        let p = temp_settings("experience");
        std::fs::write(&p, r#"{"theme": "dark"}"#).unwrap();
        save_experience(&p, Experience::Veteran).unwrap();
        assert!(experience_of(&read(Some(&p))) == Some(Experience::Veteran) && read(Some(&p))["theme"] == "dark");
        let _ = std::fs::remove_dir_all(p.parent().unwrap());
    }

    /// 1.0.0 が書いた設定
    #[test]
    fn reads_settings_of_1_0_0() {
        let mkv = VIDEO_FORMATS.iter().position(|f| f.ext == "mkv").unwrap();
        let s = Saved::from_json(&serde_json::json!({"convert_container": "mkv", "convert_keep_video": true, "convert_audio": "flac", "convert_aac": "ffmpeg", "convert_use_out_dir": true, "convert_out_dir": "D:\\出力"}), ALL_AAC);
        assert_eq!((s.want.container, s.want.audio, s.want.sound, s.aac, s.use_out_dir), (mkv, AudioMode::Convert(AudioFormat::Flac), None, AacEncoder::Ffmpeg, true));
        let s = Saved::from_json(&serde_json::json!({"convert_container": "audio", "convert_audio": "opus"}), ALL_AAC);
        assert_eq!((s.want.container, s.want.audio, s.want.sound), (0, AudioMode::Keep, Some(AudioFormat::Opus)));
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
        let s = Saved::from_json(&serde_json::json!({ "convert_container": "mp4", "convert_audio": "wma" }), ALL_AAC);
        assert_eq!((s.want.container, s.want.audio), (mp4, AudioMode::Keep));
    }

    #[test]
    fn only_changed_keys_are_written() {
        let p = temp_settings("changed");
        // CoreAudio AAC が無い PC で読むと FFmpeg AAC になるが、ほかの項目を変えても coreaudio は消えない
        std::fs::write(&p, r#"{"convert_aac": "coreaudio"}"#).unwrap();
        let loaded = load_from(Some(&p), &[AacEncoder::Ffmpeg]);
        assert_eq!(loaded.aac, AacEncoder::Ffmpeg);
        save_changes(&p, &loaded, &Saved { want: Want { keep: false, ..loaded.want }, ..loaded.clone() }).unwrap();
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(v["convert_aac"], "coreaudio");
        assert_eq!(v["convert_keep"], false);
        assert!(v.get("convert_container").is_none());
        let _ = std::fs::remove_dir_all(p.parent().unwrap());
    }

    /// 1.0.0 の「音声だけ」が残っている設定ファイル: 一部だけを変えて保存しても、次に開いたときに同じ設定になる
    #[test]
    fn audio_only_of_1_0_0_is_rewritten_whole() {
        let p = temp_settings("audio_only");
        std::fs::write(&p, r#"{"convert_container": "audio", "convert_audio": "opus"}"#).unwrap();
        let load = || Saved::from_json(&serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap(), ALL_AAC);
        let old = load();
        assert_eq!(old.want.sound, Some(AudioFormat::Opus));
        let mut new = old.clone();
        (new.want.purpose, new.want.audio) = (Purpose::Remux, AudioMode::Convert(AudioFormat::Flac));
        save_changes(&p, &old, &new).unwrap();
        let again = load();
        assert_eq!((again.want.audio, again.want.sound, again.want.container), (new.want.audio, new.want.sound, new.want.container));
        let _ = std::fs::remove_dir_all(p.parent().unwrap());
    }
}
