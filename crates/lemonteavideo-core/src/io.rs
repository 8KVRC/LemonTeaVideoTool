//! プロジェクトファイルの読み書きとスキーマのマイグレーション。
//!
//! 読み込みは「JSON → serde_json::Value → 段階的マイグレーション → 構造体」の順で行う。
//! 古い形式を直接解釈するコードは持たず、`MIGRATIONS[v]` が v → v+1 の変換だけを担う。

use crate::project::{APP_VERSION, DOWNLOAD_URL, FORMAT_ID, Media, Project, SCHEMA_VERSION};
use serde_json::Value;
use std::path::{Component, Path, PathBuf};

#[derive(Debug, thiserror::Error)]
pub enum LoadError {
    #[error("{}", tf!("ファイルを読めません: {0}", _0))]
    Io(#[from] std::io::Error),
    #[error("{}", tf!("JSON として読めません: {0}", _0))]
    Json(#[from] serde_json::Error),
    #[error("{}", tr!("lemonteavideo のプロジェクトファイルではありません"))]
    NotProject,
    #[error("{}", tf!("スキーマバージョン {0} のマイグレーションに失敗しました: {1}", _0, _1))]
    Migration(u32, String),
    /// このアプリより新しい版でないと開けないファイル（`Project::min_app_version`、なければ `Project::app_version`）。開かない
    #[error("{}", tf!("このプロジェクトは新しい版 ({file}) で保存されているため、この版 ({app}) では開けません。新しい版を {url} から入手してください"))]
    NewerApp { file: String, app: String, url: &'static str },
    /// 手書き・AI が作ったファイルの、計算できない値（速度 0・フレームレート 0 など）
    #[error("{}", tf!("プロジェクトの値が正しくありません: {0}", _0))]
    Invalid(String),
}

impl LoadError {
    /// 新しい版の入手先を案内するエラーか（画面でリンクを出す）
    pub fn download_url(&self) -> Option<&'static str> {
        match self {
            LoadError::NewerApp { url, .. } => Some(url),
            _ => None,
        }
    }
}

/// 読み込み時の付帯情報
#[derive(Debug, Clone, PartialEq)]
pub struct LoadReport {
    pub original_version: u32,
    pub migrated: bool,
    /// このアプリより新しいバージョンで保存されたファイル。上書き保存は避けるべき。
    pub newer_than_app: bool,
    /// この版が知らない値（新しい版で足したエフェクトの種類など）。外して持っておき、保存で書き戻す（`crate::unknown`。A95）
    pub kept_unknown: Vec<String>,
}

type Migration = fn(&mut Value) -> Result<(), String>;

/// `MIGRATIONS[i]` はバージョン `i + 1` → `i + 2` への変換。
/// 例: スキーマ v2 を導入したら `MIGRATIONS = &[migrate_v1_to_v2]` とする。
const MIGRATIONS: &[Migration] = &[];

const _: () = assert!(MIGRATIONS.len() as u32 + 1 == SCHEMA_VERSION);

pub fn migrate_value(v: &mut Value) -> Result<LoadReport, LoadError> {
    let obj = v.as_object().ok_or(LoadError::NotProject)?;
    if obj.get("format").and_then(Value::as_str) != Some(FORMAT_ID) {
        return Err(LoadError::NotProject);
    }
    let original = obj
        .get("schema_version")
        .and_then(Value::as_u64)
        .ok_or(LoadError::NotProject)? as u32;
    if original == 0 {
        return Err(LoadError::NotProject);
    }
    // 新しい版で保存したファイルは開かない（新しい版でだけ意味のある値を、古い版が黙って壊さないように）。
    // 比べるのは「開ける一番古い版」(min_app_version)。ない・読めないときは保存した版 (app_version)
    let saved = obj.get("app_version").and_then(Value::as_str);
    let need = obj.get("min_app_version").and_then(Value::as_str).filter(|s| crate::project::parse_app_version(s).is_some()).or(saved);
    if let Some(need) = need {
        if crate::project::is_newer_app_version(need) {
            return Err(LoadError::NewerApp { file: saved.unwrap_or(need).to_string(), app: APP_VERSION.to_string(), url: DOWNLOAD_URL });
        }
    }
    let mut cur = original;
    while cur < SCHEMA_VERSION {
        let f = MIGRATIONS[(cur - 1) as usize];
        f(v).map_err(|e| LoadError::Migration(cur, e))?;
        cur += 1;
        v["schema_version"] = Value::from(cur);
    }
    Ok(LoadReport {
        original_version: original,
        migrated: original < SCHEMA_VERSION,
        newer_than_app: original > SCHEMA_VERSION,
        kept_unknown: Vec::new(),
    })
}

pub fn load_from_str(s: &str) -> Result<(Project, LoadReport), LoadError> {
    // メモ帳の「UTF-8 (BOM 付き)」などで保存し直したファイルも読む
    let mut v: Value = serde_json::from_str(s.strip_prefix('\u{feff}').unwrap_or(s))?;
    let mut report = migrate_value(&mut v)?;
    report.kept_unknown = crate::unknown::quarantine(&mut v);
    let max_id = max_id_number(&v);
    let mut p: Project = serde_json::from_value(v)?;
    check_values(&p)?;
    if cfg!(not(windows)) {
        each_path(&mut p, &mut |s| if let Some(u) = from_windows_path(s) { *s = u });
    }
    fix_handles(&mut p);
    crate::animation::settle(&mut p);
    // 手書き・AI が作ったファイルで通し番号がない・小さいとき、もうある ID を新しいものに付けない
    p.next_id = p.next_id.max(max_id + 1);
    let converted = migrate_legacy_multicam(&mut p);
    // 音声トラックのないマルチカメラは、1.0.0 より前の形式か、利用者が音声トラックを全部消したもの。版の書いてあるファイル（1.0.0 から
    // いつも書いている）は後ろのほうなので、音声を作り直さない
    if p.app_version.trim().is_empty() || p.sequences.iter().flat_map(|s| &s.tracks).any(|t| t.legacy_audio_off) {
        split_multicam_audio(&mut p);
    }
    add_group_audio_clips(&mut p, &converted);
    // 文字のクリップの拡大は大きさに繰り入れる（前の版で拡大していた文字）
    for s in &mut p.sequences {
        for t in &mut s.tracks {
            for c in &mut t.clips {
                c.fold_text_scale();
                // 文字の表示比率は 100% まで（前の版で 100% を超えていた文字は、大きさに繰り入れて見た目を保つ）
                c.fold_text_aspect();
            }
        }
    }
    Ok((p, report))
}

/// "c12" のような ID（英小文字 1〜3 字 + 数字）の、一番大きい番号（なければ 0）
fn max_id_number(v: &Value) -> u64 {
    match v {
        Value::Array(a) => a.iter().map(max_id_number).max().unwrap_or(0),
        Value::Object(o) => {
            let own = o.get("id").and_then(Value::as_str).and_then(|s| {
                let digits = s.trim_start_matches(|c: char| c.is_ascii_lowercase());
                let ok = (1..=3).contains(&(s.len() - digits.len())) && digits.bytes().all(|b| b.is_ascii_digit());
                // 桁の多すぎるものは通し番号ではない
                digits.parse::<u64>().ok().filter(|n| ok && *n < 1 << 48)
            });
            o.values().map(max_id_number).max().unwrap_or(0).max(own.unwrap_or(0))
        }
        _ => 0,
    }
}

/// 割り算に使う値が正しいか（0 以下だと、開いたあとで落ちる）
/// ベジェのハンドルの x を 0〜1 に収める。前の版の分割・トリムは、交差したハンドルの曲線で範囲の外の値を書くことがあった
/// (その値のキーフレームを動かす・足す・消すが断られる)。使うときは 0〜1 に切っていたので、見た目は変わらない
fn fix_handles(p: &mut Project) {
    fn fix(k: &mut crate::keyframe::Keyframe) {
        if let Some(h) = &mut k.handles {
            h[0] = h[0].clamp(0.0, 1.0);
            h[2] = h[2].clamp(0.0, 1.0);
        }
    }
    for s in &mut p.sequences {
        for t in &mut s.tracks {
            for c in &mut t.clips {
                let plugins = c.video_plugins.iter_mut().chain(c.audio_plugins.iter_mut()).flat_map(|e| e.keyframes.values_mut());
                c.keyframes.values_mut().chain(plugins).flatten().for_each(fix);
            }
            t.audio_plugins.iter_mut().flat_map(|e| e.keyframes.values_mut()).flatten().for_each(fix);
        }
        s.settings.audio_plugins.iter_mut().flat_map(|e| e.keyframes.values_mut()).flatten().for_each(fix);
    }
}

fn check_values(p: &Project) -> Result<(), LoadError> {
    use crate::Rational;
    let bad = |s: String| Err(LoadError::Invalid(s));
    for s in std::iter::once((&p.settings, tr!("プロジェクトの設定").to_string())).chain(p.sequences.iter().map(|s| (&s.settings, format!("{} \"{}\"", s.id, s.name)))) {
        if s.0.frame_rate <= Rational::ZERO {
            return bad(tf!("{} のフレームレートが {} です", s.1, s.0.frame_rate));
        }
    }
    for a in &p.animations {
        if a.frame_rate <= Rational::ZERO {
            return bad(tf!("{} のフレームレートが {} です", format!("{} \"{}\"", a.id, a.name), a.frame_rate));
        }
    }
    for s in &p.sequences {
        for c in s.tracks.iter().flat_map(|t| &t.clips) {
            if c.speed <= Rational::ZERO {
                return bad(tf!("クリップ {} の速度が {} です", c.id, c.speed));
            }
        }
    }
    Ok(())
}

/// 旧形式のマルチカメラ（アングルの一覧・途中からの同期位置）を、アングルごとの映像トラックに変換する。
/// トラックの ID はアングルの ID のまま（タイムラインのクリップが参照しているため）
/// 旧形式から変換したマルチカメラを置いているタイムラインに、グループの音声のクリップ（音声トラック）を足す。
/// 新しい形式では、グループの音声は音声トラックのクリップで鳴らす（波形が見える）
fn add_group_audio_clips(p: &mut Project, groups: &[String]) {
    use crate::project::{Clip, ClipSource, MulticamAudioMode, Track, TrackKind};
    if groups.is_empty() {
        return;
    }
    for si in 0..p.sequences.len() {
        // (映像のクリップの番号, クリップ)
        let targets: Vec<Clip> = p.sequences[si]
            .tracks
            .iter()
            .filter(|t| t.kind == TrackKind::Video)
            .flat_map(|t| t.clips.iter())
            .filter(|c| matches!(&c.source, ClipSource::Sequence { timeline_id, audio_mode, .. } if groups.contains(timeline_id) && *audio_mode != MulticamAudioMode::None))
            .cloned()
            .collect();
        for v in targets {
            let link = v.link.clone().unwrap_or_else(|| format!("g{}", v.id));
            let s = &p.sequences[si];
            let free = |t: &Track| t.kind == TrackKind::Audio && !t.clips.iter().any(|c| c.start < v.end() && v.start < c.end());
            let ti = match s.tracks.iter().position(free) {
                Some(i) => i,
                None => {
                    let n = s.tracks.iter().filter(|t| t.kind == TrackKind::Audio).count() + 1;
                    let id = p.alloc_id("t");
                    p.sequences[si].tracks.push(Track::new(id, TrackKind::Audio, TrackKind::Audio.default_name(n)));
                    p.sequences[si].tracks.len() - 1
                }
            };
            let id = p.alloc_id("c");
            let mut a = Clip::new(id, v.source.clone(), v.start, v.source_in, v.duration);
            a.gain_db = v.gain_db;
            a.muted = v.muted;
            a.audio_transition_in = v.audio_transition_in;
            a.audio_transition_out = v.audio_transition_out;
            a.link = Some(link.clone());
            let s = &mut p.sequences[si];
            s.tracks[ti].clips.push(a);
            s.tracks[ti].sort_clips();
            if let Some((t, c)) = s.find_clip(&v.id) {
                s.tracks[t].clips[c].link = Some(link);
            }
        }
    }
}

/// 旧形式のマルチカメラ（アングルの音声を、映像トラックの素材からそのまま鳴らしていた頃。音声トラックがない）に、
/// アングルごとの音声トラックを足す（映像と音声のクリップはリンク）。映像のない素材（音声だけのファイル）のトラックは、
/// 音声トラック（音声だけのアングル）に変える。アングルの「ミックスに含めない」と音量は、音声トラックのミュートと音量へ移す。
/// 戻り値: 変換したマルチカメラ
pub fn split_multicam_audio(p: &mut Project) -> Vec<String> {
    use crate::project::{ClipSource, SequenceKind, TrackKind};
    let mut converted = Vec::new();
    for si in 0..p.sequences.len() {
        let s = &p.sequences[si];
        if s.kind != SequenceKind::Multicam || s.tracks.iter().any(|t| t.kind == TrackKind::Audio) {
            continue;
        }
        let old = s.tracks.clone();
        let (mut video, mut audio) = (Vec::new(), Vec::new());
        let mut changed = false;
        for t in old {
            // (映像があるか, 音声があるか)
            let kind = t.clips.iter().find_map(|c| match &c.source {
                ClipSource::Media { media_id, .. } => p.media(media_id).and_then(|m| m.info.as_ref()).map(|i| {
                    let still = i.video.as_ref().is_some_and(|v| v.still);
                    (i.video.is_some(), !still && !i.audio.is_empty())
                }),
                _ => None,
            });
            match kind {
                Some((false, true)) => {
                    let mut a = t;
                    a.kind = TrackKind::Audio;
                    a.muted = a.legacy_audio_off;
                    a.legacy_audio_off = false;
                    audio.push(a);
                    changed = true;
                }
                Some((true, true)) => {
                    let mut v = t;
                    let mut a = crate::project::Track::new(p.alloc_id("a"), TrackKind::Audio, v.name.clone());
                    a.angle = Some(v.id.clone());
                    a.muted = v.legacy_audio_off;
                    a.gain_db = v.gain_db;
                    v.gain_db = 0.0;
                    v.legacy_audio_off = false;
                    for c in &mut v.clips {
                        let link = c.link.clone().unwrap_or_else(|| format!("g{}", c.id));
                        c.link = Some(link.clone());
                        let mut ac = crate::project::Clip::new(p.alloc_id("c"), c.source.clone(), c.start, c.source_in, c.duration);
                        ac.gain_db = c.gain_db;
                        ac.muted = c.muted;
                        ac.audio_transition_in = c.audio_transition_in;
                        ac.audio_transition_out = c.audio_transition_out;
                        ac.link = Some(link);
                        a.clips.push(ac);
                    }
                    video.push(v);
                    audio.push(a);
                    changed = true;
                }
                _ => {
                    let mut t = t;
                    t.legacy_audio_off = false;
                    video.push(t);
                }
            }
        }
        if changed {
            audio.sort_by_key(|t| t.angle.is_none());
            video.extend(audio);
            p.sequences[si].tracks = video;
            converted.push(p.sequences[si].id.clone());
        }
    }
    converted
}

/// 戻り値: 変換したマルチカメラ
pub fn migrate_legacy_multicam(p: &mut Project) -> Vec<String> {
    let mut converted = Vec::new();
    use crate::project::{Clip, ClipSource, Track, TrackKind};
    use crate::time::Rational;
    for si in 0..p.sequences.len() {
        let legacy = std::mem::take(&mut p.sequences[si].legacy_angles);
        if legacy.is_empty() {
            continue;
        }
        let mut tracks = Vec::new();
        for a in legacy {
            let dur = p.media(&a.media_id).and_then(|m| m.info.as_ref()).map(|i| i.duration).unwrap_or(Rational::integer(24 * 3600));
            let mut t = Track::new(a.id.clone(), TrackKind::Video, a.name.clone());
            t.muted = !a.video_enabled;
            t.legacy_audio_off = !a.audio.enabled;
            t.gain_db = a.audio.gain_db;
            // 同期位置が一定の区間ごとに 1 クリップ
            let mut bounds: Vec<(Option<Rational>, Option<Rational>, Rational)> = Vec::new();
            let mut from = None;
            let mut off = a.offset;
            for r in &a.resyncs {
                bounds.push((from, Some(r.at), off));
                from = Some(r.at);
                off = r.offset;
            }
            bounds.push((from, None, off));
            for (from, to, off) in bounds {
                let mut start = off;
                let mut end = off + dur;
                if let Some(f) = from {
                    start = start.max(f);
                }
                if let Some(t2) = to {
                    end = end.min(t2);
                }
                if end <= start {
                    continue;
                }
                let id = p.alloc_id("c");
                t.clips.push(Clip::new(id, ClipSource::Media { media_id: a.media_id.clone(), stream_index: a.audio.stream_index }, start, start - off, end - start));
            }
            tracks.push(t);
        }
        p.sequences[si].tracks = tracks;
        converted.push(p.sequences[si].id.clone());
    }
    converted
}

pub fn load(path: &Path) -> Result<(Project, LoadReport), LoadError> {
    let s = std::fs::read_to_string(path)?;
    let (mut p, r) = load_from_str(&s)?;
    if let Some(dir) = absolute(path).parent() {
        resolve_media_paths(&mut p, dir);
    }
    Ok((p, r))
}

pub fn to_string(p: &Project) -> String {
    let mut p = p.clone();
    // 新しいバージョンのファイルを開いて保存した場合でもバージョン番号は維持する
    p.schema_version = p.schema_version.max(SCHEMA_VERSION);
    p.written_by = crate::written_by();
    p.app_version = APP_VERSION.to_string();
    p.min_app_version = APP_VERSION.to_string();
    if cfg!(not(windows)) {
        each_path(&mut p, &mut |s| if let Some(w) = to_windows_path(s) { *s = w });
    }
    let mut v = serde_json::to_value(&p).expect("Project は常に JSON 化できる");
    // この版が読めずに外しておいた値を元の場所へ戻す（A95）
    crate::unknown::restore(&mut v);
    serde_json::to_string_pretty(&v).expect("Project は常に JSON 化できる") + "\n"
}

// ---------------------------------------------------------------------------
// Linux・macOS で、Windows の絶対パスを扱う
//
// プロジェクトには素材の絶対パスも書いてある。Linux・macOS の `Path` は `\` を区切りと読まないので、`C:\素材\a.mov` は名前もフォルダも
// 取り出せない（画面に出す名前、名前で探すとき）。そこで、読んだら区切りを `/` にして持ち、保存するときに元へ戻す（Windows に
// 戻したときに、元と同じ文字になる）。Windows では何もしない。相対パスは、どの OS でも `/` で書いてある（`to_slash`）
// ---------------------------------------------------------------------------

/// Windows の絶対パス（`C:\…`・`\\サーバー\…`）なら、区切りを `/` にしたもの
pub fn from_windows_path(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let drive = b.len() > 2 && b[0].is_ascii_alphabetic() && b[1..3] == *b":\\";
    (drive || s.starts_with("\\\\")).then(|| s.replace('\\', "/"))
}

/// `from_windows_path` の逆（`C:/…`・`//サーバー/…` を `\` の区切りに）
pub fn to_windows_path(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let drive = b.len() > 2 && b[0].is_ascii_alphabetic() && b[1..3] == *b":/";
    (drive || s.starts_with("//")).then(|| s.replace('/', "\\"))
}

/// プロジェクトの中の、ファイルの絶対パスを順に（プラグインの値は、プラグインが読むものなので入らない）
fn each_path(p: &mut Project, f: &mut dyn FnMut(&mut String)) {
    for m in &mut p.media {
        f(&mut m.path);
        m.home_path.iter_mut().for_each(&mut *f);
        if let Some(Value::Object(o)) = m.extra.get_mut(IMPORTED_FROM) {
            for (k, v) in o.iter_mut() {
                match (k.as_str(), v) {
                    ("original" | "home_original", Value::String(s)) => f(s),
                    ("files", Value::Array(a)) => a.iter_mut().for_each(|x| if let Value::String(s) = x { f(s) }),
                    _ => {}
                }
            }
        }
        if let Some(px) = &mut m.proxy {
            f(&mut px.path);
            px.home_path.iter_mut().for_each(&mut *f);
        }
    }
    // スライサーの映像のグループの、曲の側の動画の場所 → 素材（`song_film::files`）
    for s in &mut p.sequences {
        if let Some(Value::Object(files)) = s.extra.get_mut(crate::song_film::GROUP).and_then(|g| g.get_mut("files")) {
            *files = std::mem::take(files)
                .into_iter()
                .map(|(mut k, v)| {
                    f(&mut k);
                    (k, v)
                })
                .collect();
        }
    }
    p.lut_paths_mut(f);
    for l in &mut p.lut_files {
        f(&mut l.path);
        l.home_path.iter_mut().for_each(&mut *f);
    }
    // 渡した人の PC での場所（別の人から受け取っていたときの記録も）
    let mut next = p.collaboration.as_mut();
    while let Some(c) = next {
        c.luts.iter_mut().for_each(&mut *f);
        next = c.received.as_mut().map(|r| {
            r.media.values_mut().chain(r.proxies.values_mut()).for_each(&mut *f);
            r.luts = std::mem::take(&mut r.luts)
                .into_iter()
                .map(|(mut k, mut v)| {
                    f(&mut k);
                    f(&mut v);
                    (k, v)
                })
                .collect();
            &mut r.record
        });
    }
}

/// 絶対パス。"proj.ltvproj" のようにファイル名だけだと `parent()` が空になり、素材の相対パスを作れない
fn absolute(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

/// 大文字と小文字だけが違う名前を、同じファイルとして扱う置き方か（Windows と macOS の、ふつうの設定）
pub const CASELESS: bool = cfg!(any(windows, target_os = "macos"));

/// 2 つのパス（や、その一部）が、文字の上で同じか。大文字と小文字の違いは、`CASELESS` の OS でだけ見逃す
pub fn same_name(a: impl AsRef<std::ffi::OsStr>, b: impl AsRef<std::ffi::OsStr>) -> bool {
    let (a, b) = (a.as_ref(), b.as_ref());
    if CASELESS { a.eq_ignore_ascii_case(b) } else { a == b }
}

/// ロックのファイルを開く（なければ作る）。持っている間は、ほかのプロセスも、このプロセスの別の所も開けない。使っているプロセスが
/// 終わったかを調べるのにも使う（落ちても、OS が放す）
pub fn lock_file(path: &Path) -> std::io::Result<std::fs::File> {
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(false);
    #[cfg(windows)]
    std::os::windows::fs::OpenOptionsExt::share_mode(&mut o, 0);
    let f = o.open(path)?;
    // Windows のほかには「ほかから開けない開き方」がないので、ロックを掛ける
    #[cfg(not(windows))]
    f.try_lock()?;
    Ok(f)
}

/// ファイル `path` を、別のファイルで置き換えられるか（ほかのソフトが、消されない開き方で開いていないか）。なければ Ok。
/// 長い書き出しの前に確かめる（終わってから失敗すると、全部がむだになる）
pub fn replaceable(path: &Path) -> std::io::Result<()> {
    if !path.exists() {
        return Ok(());
    }
    let mut o = std::fs::OpenOptions::new();
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // DELETE だけを求めて開く。ほかのソフトが「消す」を許さずに開いていれば失敗する。中身は変わらない
        o.access_mode(0x0001_0000).share_mode(7);
    }
    #[cfg(not(windows))]
    o.write(true);
    o.open(path).map(drop)
}

/// ディスクに書き終えてから置き換える。先に置き換えだけが記録されると、直後の停電・ブルースクリーンで、
/// 前の中身も新しい中身も失う
fn replace_file(path: &Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let tmp = path.with_extension("ltvproj.tmp");
    let mut f = std::fs::File::create(&tmp)?;
    f.write_all(data)?;
    f.sync_all()?;
    drop(f);
    std::fs::rename(&tmp, path)
}

/// 一時ファイルに書いてから置き換える（書き込み中のクラッシュでファイルを壊さない）。
/// 相対パスはここで更新する。
pub fn save(p: &mut Project, path: &Path) -> std::io::Result<()> {
    if let Some(dir) = absolute(path).parent() {
        update_relative_paths(p, dir);
    }
    replace_file(path, to_string(p).as_bytes())
}

// ---------------------------------------------------------------------------
// パス
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// 素材の読み込みのプラグイン（LTV）で変換した素材
// ---------------------------------------------------------------------------

/// 素材の読み込みのプラグインで変換した素材の、元のファイルとプラグイン（`Media::extra` の鍵）。値は
/// `{ "original": 元のファイル, "relative_original": プロジェクトからの相対, "home_original": 別の PC で開かれる前の元の場所, "plugin": "ltv:...", "plugin_name", "plugin_version" }`。
/// 中間ファイル（`path`）がない PC で、元のファイルから作り直すのに使う（`lemonteavideo_plugin::import::restore_missing`）
pub const IMPORTED_FROM: &str = "imported_from";

/// 中間ファイルの隣の記録（`<中間ファイル>.ltvimport.json`。`lemonteavideo_plugin::import::ORIGIN_EXT`）から、`Media::extra` に入れるもの
pub fn imported_extra(media_path: &str) -> serde_json::Map<String, Value> {
    let mut m = serde_json::Map::new();
    let side = format!("{media_path}.ltvimport.json");
    if let Some(v) = std::fs::read_to_string(&side).ok().and_then(|s| serde_json::from_str::<Value>(&s).ok()).filter(|v| v.get("original").is_some_and(Value::is_string)) {
        m.insert(IMPORTED_FROM.into(), v);
    }
    m
}

/// 素材の元のファイル（素材の読み込みのプラグインで変換したものなら）
pub fn imported_original(m: &Media) -> Option<PathBuf> {
    m.extra.get(IMPORTED_FROM)?.get("original")?.as_str().map(PathBuf::from)
}

fn update_relative_paths(p: &mut Project, project_dir: &Path) {
    // ファイルが見つからない場合（協力者の PC で元素材がないなど）は、前の相対パスを残す
    let upd = |abs: &str, rel: &mut Option<String>| {
        if Path::new(abs).exists() {
            *rel = relative_path(project_dir, Path::new(abs)).map(to_slash);
        }
    };
    for m in &mut p.media {
        upd(&m.path, &mut m.relative_path);
        if let Some(Value::Object(o)) = m.extra.get_mut(IMPORTED_FROM) {
            if let Some(orig) = o.get("original").and_then(Value::as_str).map(str::to_string) {
                let mut rel = o.get("relative_original").and_then(Value::as_str).map(str::to_string);
                upd(&orig, &mut rel);
                if let Some(r) = rel {
                    o.insert("relative_original".into(), Value::String(r));
                }
            }
        }
        if let Some(px) = &mut m.proxy {
            upd(&px.path, &mut px.relative_path);
        }
    }
    // LUT: 使っているファイルから作り直す（前の記録の相対パス・元の場所は引き継ぐ）
    let old = std::mem::take(&mut p.lut_files);
    p.lut_files = p
        .lut_paths()
        .into_iter()
        .map(|path| {
            let prev = old.iter().find(|l| l.path == path);
            let mut rel = prev.and_then(|l| l.relative_path.clone());
            upd(&path, &mut rel);
            crate::color::LutLocation { relative_path: rel, home_path: prev.and_then(|l| l.home_path.clone()), path }
        })
        .collect();
}

/// 読み込み時にファイルの場所を決める。探す順番:
/// 1. `home_path`（別の場所で開かれる前のもとの場所。見つかればそこに戻す）
/// 2. 保存時の絶対パス
/// 3. プロジェクトファイルからの相対パス
/// 4. プロキシ: 元素材の隣の `Proxies/<名前>_Proxy.mkv`（なければ以前の `.mov` / `.mp4`）、素材の隣に書けないときのフォルダ（`spare_proxy_dir`）
/// 5. プロジェクトのフォルダ・その中の `Proxies` フォルダにある同じ名前のファイル
///
/// 素材に大きさの記録（`Media::fingerprint`）があるときは、上の順で最初に見つかったものの大きさが違えば、大きさの合うものを先にする。
/// カメラは同じ名前のファイルを何度も作るので、フォルダごと移したプロジェクトの元の場所に、別の動画があることがある
///
/// 2 以外で見つかった場合は、もとのパスを `home_path` に残す（協力者が保存しても、元の PC で元の場所に戻れる）。
///
/// LUT（`Project::lut_files`）も同じ順で探す（4 の代わりにプロジェクトのフォルダの `LUTs` フォルダ）。見つけた場所に、
/// 同じパスを指すクリップ・ノード・グループ・キーフレームの LUT をすべて書き換える
///
/// 受け取ったプロジェクトをさらに別の人に渡して、戻ってきたとき（元の場所に戻った素材があるとき）は、最初に渡した人の記録と
/// 場所も元に戻す（`Collaboration::received`。最初の人に返せるように）
pub fn resolve_media_paths(p: &mut Project, project_dir: &Path) {
    let away = |p: &Project| p.media.iter().filter(|m| m.home_path.is_some()).count() + p.media.iter().filter_map(|m| m.proxy.as_ref()).filter(|x| x.home_path.is_some()).count();
    let before = away(p);
    resolve_paths(p, project_dir);
    if away(p) < before {
        back_to_receiver(p);
    }
}

fn back_to_receiver(p: &mut Project) {
    let Some(r) = p.collaboration.as_mut().and_then(|c| c.received.take()) else { return };
    for m in &mut p.media {
        // 途中の人が別のファイルに差し替えた素材は、最初の人のファイルとは中身が違う
        if m.extra.contains_key(crate::collab::REPLACED) {
            continue;
        }
        let put = |home: &mut Option<String>, path: &str, old: Option<&String>| {
            if let Some(o) = old.filter(|o| *o != path) {
                *home = Some(o.clone());
            }
        };
        put(&mut m.home_path, &m.path, r.media.get(&m.id));
        if let Some(px) = &mut m.proxy {
            put(&mut px.home_path, &px.path, r.proxies.get(&m.id));
        }
    }
    for l in &mut p.lut_files {
        if let Some(o) = r.luts.get(&l.path) {
            l.home_path = Some(o.clone());
        }
    }
    p.collaboration = Some(r.record);
}

fn resolve_paths(p: &mut Project, project_dir: &Path) {
    let mut moved: Vec<(String, String)> = Vec::new();
    for l in &mut p.lut_files {
        let before = l.path.clone();
        let luts_dir: Vec<PathBuf> = Path::new(&before).file_name().map(|n| project_dir.join("LUTs").join(n)).into_iter().collect();
        resolve_one(&mut l.path, &mut l.home_path, l.relative_path.as_deref(), project_dir, luts_dir, None);
        if l.path != before {
            moved.push((before, l.path.clone()));
        }
    }
    if !moved.is_empty() {
        p.lut_paths_mut(&mut |x| {
            if let Some((_, n)) = moved.iter().find(|(o, _)| o == x) {
                *x = n.clone();
            }
        });
    }
    for m in &mut p.media {
        let size = m.fingerprint.as_ref().map(|f| f.size);
        let other = resolve_one(&mut m.path, &mut m.home_path, m.relative_path.as_deref(), project_dir, Vec::new(), size);
        // 変換した素材の元のファイル（中間ファイルがないときに作り直す元）
        if let Some(Value::Object(o)) = m.extra.get_mut(IMPORTED_FROM) {
            if let Some(mut orig) = o.get("original").and_then(Value::as_str).map(str::to_string) {
                let rel = o.get("relative_original").and_then(Value::as_str).map(str::to_string);
                // もとの場所を残す（別の PC で保存されて戻ってきても、元の PC で作り直せるように。`home_path` と同じ）
                let mut home = o.get("home_original").and_then(Value::as_str).map(str::to_string);
                resolve_one(&mut orig, &mut home, rel.as_deref(), project_dir, Vec::new(), None);
                o.insert("original".into(), Value::String(orig));
                match home {
                    Some(h) => drop(o.insert("home_original".into(), Value::String(h))),
                    None => drop(o.shift_remove("home_original")),
                }
            }
        }
        let media_path = m.path.clone();
        // 元の場所には別の動画があった: プロキシも、そこのものは別の動画から作ったもの。選んだ素材の隣のものを使う
        if other {
            let near = m.proxy.as_ref().map(|px| match &px.source_fx {
                None => proxy_path_candidates(Path::new(&media_path)),
                sig => vec![proxy_output_path(Path::new(&media_path), sig.as_deref())],
            });
            match near.into_iter().flatten().find(|c| c.exists()) {
                Some(c) => {
                    let px = m.proxy.as_mut().unwrap();
                    (px.path, px.home_path) = (c.to_string_lossy().into_owned(), None);
                }
                None => m.proxy = None,
            }
            continue;
        }
        if let Some(px) = &mut m.proxy {
            // 映像の処理を焼き込んだプロキシは、同じ処理のものだけを代わりにする
            let mut conv = match &px.source_fx {
                None => proxy_path_candidates(Path::new(&media_path)),
                sig => vec![proxy_output_path(Path::new(&media_path), sig.as_deref())],
            };
            if !Path::new(&px.path).exists() {
                conv.extend(find_spare_proxy(Path::new(&media_path), px.source_fx.as_deref()));
            }
            resolve_one(&mut px.path, &mut px.home_path, px.relative_path.as_deref(), project_dir, conv, None);
        }
    }
}

/// `size`: 記録してある大きさ。ふつうの順で選ぶものと大きさが違い、合うものがほかにあれば、それを選んで true を返す
fn resolve_one(abs: &mut String, home: &mut Option<String>, rel: Option<&str>, dir: &Path, extra: Vec<PathBuf>, size: Option<u64>) -> bool {
    if let Some(size) = size {
        let fits = |p: &Path| std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.len() == size);
        let usual = home.as_deref().filter(|h| Path::new(h).exists()).or(Some(abs.as_str()).filter(|a| Path::new(a).exists())).map(PathBuf::from);
        let name = Path::new(abs.as_str()).file_name().map(|n| n.to_os_string());
        let near = [Some(PathBuf::from(abs.as_str())), rel.map(|r| joined(dir, r)), name.map(|n| dir.join(n))];
        // ふつうの順の最初のもの (元の場所か、相対パスか、プロジェクトのフォルダ)
        let first = usual.or_else(|| near.iter().flatten().find(|p| p.exists()).cloned());
        if let Some(other) = first.filter(|f| !fits(f)).and_then(|_| near.iter().flatten().find(|p| fits(p))) {
            // 元の場所のものは別の動画なので、もう戻らない
            *home = None;
            *abs = std::path::absolute(other).unwrap_or_else(|_| other.clone()).to_string_lossy().into_owned();
            return true;
        }
    }
    if let Some(h) = home.as_deref() {
        if Path::new(h).exists() {
            *abs = h.to_string();
            *home = None;
            return false;
        }
    }
    if Path::new(abs.as_str()).exists() {
        return false;
    }
    let name = Path::new(abs.as_str()).file_name().map(|n| n.to_os_string());
    let mut cands: Vec<PathBuf> = Vec::new();
    if let Some(rel) = rel {
        cands.push(joined(dir, rel));
    }
    cands.extend(extra);
    if let Some(n) = &name {
        cands.push(dir.join(n));
        cands.push(dir.join("Proxies").join(n));
    }
    if let Some(c) = cands.into_iter().find(|c| c.exists()) {
        if home.is_none() {
            *home = Some(abs.clone());
        }
        *abs = std::path::absolute(&c).unwrap_or(c).to_string_lossy().into_owned();
    }
    false
}

fn to_slash(p: PathBuf) -> String {
    p.to_string_lossy().replace('\\', "/")
}

/// `base` から `target` への相対パス。ドライブが異なるなど表現できない場合は None。
pub fn relative_path(base: &Path, target: &Path) -> Option<PathBuf> {
    let base = std::path::absolute(base).ok()?;
    let target = std::path::absolute(target).ok()?;
    let b: Vec<Component> = base.components().collect();
    let t: Vec<Component> = target.components().collect();
    let eq = |a: &Component, b: &Component| same_name(a, b);
    if b.is_empty() || t.is_empty() || !eq(&b[0], &t[0]) {
        return None;
    }
    let common = b.iter().zip(&t).take_while(|(x, y)| eq(x, y)).count();
    let mut out = PathBuf::new();
    for _ in common..b.len() {
        out.push("..");
    }
    for c in &t[common..] {
        out.push(c.as_os_str());
    }
    Some(out)
}

/// `relative_path` の逆: `dir` から数えた相対パス `rel` の、絶対パス。途中の `..` は、どの OS でもまとめる
/// （Linux と macOS の `std::path::absolute` は残すので、同じファイルが別の名前になってしまう）。
/// 相対にできなかった場所（別のドライブ・NAS）は、絶対パスのまま書いてある。Linux・macOS では、それも書いてあるとおりに持つ
pub fn joined(dir: &Path, rel: &str) -> PathBuf {
    if cfg!(not(windows)) && to_windows_path(rel).is_some() {
        return rel.into();
    }
    let p = absolute(&dir.join(rel));
    if cfg!(windows) {
        return p;
    }
    let short = p.components().fold(PathBuf::new(), |mut out, c| {
        match c {
            Component::ParentDir => drop(out.pop()),
            c => out.push(c),
        }
        out
    });
    // フォルダがシンボリックリンクのときは、文字の上でまとめると、違う所を指すことがある
    if short.exists() || !p.exists() { short } else { p }
}

/// 規約上のプロキシパス（映像の処理のないものを新しく作る場所）: `<元ファイルのフォルダ>/Proxies/<拡張子なしの名前>_Proxy.mkv`。
/// 同じフォルダに拡張子だけ違う同じ名前の動画があるときは、取り違えないように拡張子も入れる（`<名前>.<拡張子>_Proxy.mkv`）
pub fn conventional_proxy_path(media_path: &Path) -> PathBuf {
    proxy_output_path(media_path, None)
}

/// 新しくプロキシを作る場所。`source_fx` は焼き込む映像の処理の印（`Media::fx_signature`）: 処理のあるものは
/// `<名前>_fx<印の短い番号>_Proxy.mkv` にし、処理のないもの・別の処理のものを上書きしない（元に戻す・ほかのプロジェクトで使うため）
pub fn proxy_output_path(media_path: &Path, source_fx: Option<&str>) -> PathBuf {
    let dir = media_path.parent().unwrap_or(Path::new("."));
    let name = if has_twin(media_path) { media_path.file_name() } else { media_path.file_stem() };
    dir.join("Proxies").join(proxy_file_name(&name.map(|s| s.to_string_lossy().into_owned()).unwrap_or_default(), source_fx))
}

/// 作るプロキシのファイルの名前（`source_fx` は `proxy_output_path` と同じ）
fn proxy_file_name(name: &str, source_fx: Option<&str>) -> String {
    let fx = source_fx.map(|s| format!("_fx{:08x}", fnv32(s))).unwrap_or_default();
    format!("{name}{fx}_Proxy.{}", PROXY_EXTS[0])
}

/// FNV-1a（ファイル・フォルダの名前に使うので、Rust の版で変わらないもの）
fn fnv32(s: &str) -> u32 {
    s.bytes().fold(0x811c_9dc5u32, |h, b| (h ^ b as u32).wrapping_mul(0x0100_0193))
}

/// 素材の隣に書けないときにプロキシを作るフォルダ（環境設定。None なら作らず、探しもしない）。
/// アプリの始めと設定を変えたときに決める（`lemonteavideo_media::proxy::use_spare_dir`）
static SPARE_PROXY_DIR: std::sync::RwLock<Option<PathBuf>> = std::sync::RwLock::new(None);

pub fn set_spare_proxy_dir(dir: Option<PathBuf>) {
    *SPARE_PROXY_DIR.write().unwrap_or_else(|e| e.into_inner()) = dir;
}

pub fn spare_proxy_dir() -> Option<PathBuf> {
    SPARE_PROXY_DIR.read().unwrap_or_else(|e| e.into_inner()).clone()
}

/// 素材の名前（拡張子なし）と、`spare_proxy_dir` の中の素材ごとのフォルダの名前の頭（長い名前は 40 文字まで。パスが長くなりすぎないように）
fn spare_names(media_path: &Path) -> (String, String) {
    let stem = media_path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let head = stem.chars().take(40).collect::<String>() + "-";
    (stem, head)
}

/// 素材の隣に書けないときに、プロキシを新しく作る場所: `<決めたフォルダ>/<名前>-<中身の印>/<名前>_Proxy.mkv`。
/// カードを差し替えると同じパスでも別の動画になるので、場所ではなく素材の大きさと中身（`fingerprint`）で分ける。
/// フォルダが決まっていない・素材を読めないときは None
pub fn spare_proxy_path(media_path: &Path, source_fx: Option<&str>) -> Option<PathBuf> {
    let dir = spare_proxy_dir()?;
    let (stem, head) = spare_names(media_path);
    let f = fingerprint(media_path).ok()?;
    Some(dir.join(format!("{head}{:08x}", fnv32(&format!("{}:{}", f.size, f.sample_hash)))).join(proxy_file_name(&stem, source_fx)))
}

/// `spare_proxy_path` に作ってあるプロキシ（処理のないものは、拡張子が違っても）
pub fn find_spare_proxy(media_path: &Path, source_fx: Option<&str>) -> Option<PathBuf> {
    // 同じ名前の素材のものがなければ、素材の中身は読まない
    let head = spare_names(media_path).1.to_lowercase();
    std::fs::read_dir(spare_proxy_dir()?).ok()?.flatten().find(|e| e.file_name().to_string_lossy().to_lowercase().starts_with(&head))?;
    let p = spare_proxy_path(media_path, source_fx)?;
    match source_fx {
        Some(_) => p.is_file().then_some(p),
        None => find_named_video(p.parent()?, &p.file_stem()?.to_string_lossy()),
    }
}

/// 同じフォルダに、拡張子だけ違う同じ名前の動画があるか（a.mov と a.mp4）
fn has_twin(media_path: &Path) -> bool {
    let own = media_path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    // 大文字と小文字を区別する OS では、カメラの付ける大文字の拡張子 (IMG_1.MP4) も見る
    let there = |e: &str| media_path.with_extension(e).is_file() || cfg!(not(windows)) && media_path.with_extension(e.to_uppercase()).is_file();
    PROXY_READ_EXTS.iter().any(|e| *e != own && there(e))
}

/// 規約の場所のプロキシの拡張子（探す順）。今作るのは .mkv、.mov・.mp4 は以前に作ったもの・ほかで作ったもの（作り直さずにそのまま使う）
pub const PROXY_EXTS: [&str; 3] = ["mkv", "mov", "mp4"];

/// 規約の場所のプロキシの候補（`PROXY_EXTS` の順）
pub fn proxy_path_candidates(media_path: &Path) -> Vec<PathBuf> {
    let p = conventional_proxy_path(media_path);
    PROXY_EXTS.iter().map(|e| p.with_extension(e)).collect()
}

/// プロキシとして読む動画の拡張子（名前が規約どおり `<名前>_Proxy` なら、どれでもプロキシとして使う。小文字）
pub const PROXY_READ_EXTS: [&str; 17] = ["mkv", "mov", "mp4", "m4v", "webm", "avi", "mxf", "ts", "m2ts", "mts", "flv", "wmv", "mpg", "mpeg", "3gp", "ogv", "nut"];

/// 作ってあるプロキシを探す。元素材の隣の `Proxies` フォルダの `<名前>_Proxy.<拡張子>` (.mkv → .mov → .mp4 の順、
/// なければ `PROXY_READ_EXTS` のほかの動画の拡張子)。`Proxies` フォルダになければ、元素材と同じフォルダの `<名前>_Proxy.<拡張子>`
/// (同じ順)。名前の大文字小文字は問わない。拡張子だけ違う同じ名前の動画が隣にあるときは、どちらのものか分からない `<名前>_Proxy` は
/// 使わず、`<名前>.<拡張子>_Proxy` だけを使う。どこにもなければ、素材の隣に書けないときに作るフォルダ（`find_spare_proxy`）
pub fn find_conventional_proxy(media_path: &Path) -> Option<PathBuf> {
    let dir = media_path.parent().unwrap_or(Path::new("."));
    let stem = media_path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let full = media_path.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let find = |name: String| find_named_video(&dir.join("Proxies"), &name).or_else(|| find_named_video(dir, &name));
    find(format!("{full}_Proxy")).or_else(|| if has_twin(media_path) { None } else { find(format!("{stem}_Proxy")) }).or_else(|| find_spare_proxy(media_path, None))
}

/// フォルダ `dir` の中の、拡張子を除いた名前が `name` の動画 (`PROXY_EXTS` の順、なければ `PROXY_READ_EXTS` のほかの拡張子を名前の順で)
fn find_named_video(dir: &Path, name: &str) -> Option<PathBuf> {
    if let Some(p) = PROXY_EXTS.iter().map(|e| dir.join(format!("{name}.{e}"))).find(|p| p.is_file()) {
        return Some(p);
    }
    let want = name.to_lowercase();
    let mut found: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_stem().is_some_and(|s| s.to_string_lossy().to_lowercase() == want)
                && p.extension().is_some_and(|e| PROXY_READ_EXTS.contains(&e.to_string_lossy().to_ascii_lowercase().as_str()))
                && p.is_file()
        })
        .collect();
    found.sort();
    found.into_iter().next()
}

/// 作ってあったプロキシが元素材と合っているかの知らせ（合っていれば空）。プロキシは合っていなくても使う。
/// 長さはフレームの数で比べ、2 フレームまでの違いは合っていることにする (作り方による端の違い)。それより違えば知らせる。
/// 映像・音声のトラックの数は、違えば知らせる
pub fn proxy_mismatch(orig: &crate::project::MediaInfo, proxy: &crate::project::MediaInfo) -> Vec<String> {
    let mut out = Vec::new();
    let (od, pd) = (orig.duration.as_f64(), proxy.duration.as_f64());
    let rate = orig.video.as_ref().map(|v| v.frame_rate.as_f64()).filter(|r| *r > 0.0).unwrap_or(30.0);
    let frames = |d: f64| (d * rate).round() as i64;
    let diff = frames(pd) - frames(od);
    if diff.abs() > 2 {
        let more = if diff > 0 { tr!("長い") } else { tr!("短い") };
        out.push(tf!("長さが元素材より {:.2} 秒 ({} フレーム) {more}", (pd - od).abs(), diff.abs()));
    }
    let videos = |i: &crate::project::MediaInfo| if i.video_tracks.is_empty() { usize::from(i.video.is_some()) } else { i.video_tracks.len() };
    let (ov, pv) = (videos(orig), videos(proxy));
    if ov != pv {
        out.push(tf!("映像のトラックの数が違う (元素材 {ov}・プロキシ {pv})"));
    }
    let (oa, pa) = (orig.audio.len(), proxy.audio.len());
    if oa != pa {
        out.push(tf!("音声のトラックの数が違う (元素材 {oa}・プロキシ {pa})"));
    }
    out
}

/// アルファマット（白 = 不透明、黒 = 透明の白黒の映像）のファイルの名前: 本体の隣の `<名前>.alpha.<拡張子>`。
/// OBS のプラグイン Alpha Recorder が録画の隣に書くものと同じ規則
pub fn alpha_matte_path(video: &Path) -> PathBuf {
    let stem = video.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let ext = video.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    video.with_file_name(format!("{stem}{MATTE_SUFFIX}{ext}"))
}

/// アルファマットのファイルの、拡張子を除いた名前の最後
pub const MATTE_SUFFIX: &str = ".alpha";

/// `matte` が `video` のアルファマットか: 同じフォルダの `<本体の名前>.alpha.<拡張子>`。大文字小文字は問わない。拡張子は違ってもよい
/// （Alpha Recorder は、録画の形式によっては本体と違う拡張子で書く）
pub fn is_alpha_matte_of(matte: &Path, video: &Path) -> bool {
    let name = |p: &Path| p.file_stem().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
    let dir = |p: &Path| p.parent().map(|d| d.to_string_lossy().replace('/', "\\").to_lowercase()).unwrap_or_default();
    let v = name(video);
    !v.is_empty() && name(matte) == format!("{v}{MATTE_SUFFIX}") && dir(matte) == dir(video)
}

/// プロキシのファイルらしいか（ファイル名の最後が `_Proxy` か、そのアルファマットの `_Proxy.alpha`。大文字小文字は問わず、置き場所も問わない）。
/// プロキシのファイルを直接素材として開いたときに、間違っていないか確かめるために使う
pub fn looks_like_proxy_file(path: &Path) -> bool {
    path.file_stem().is_some_and(|s| {
        let s = s.to_string_lossy().to_ascii_lowercase();
        s.strip_suffix(MATTE_SUFFIX).unwrap_or(&s).ends_with("_proxy")
    })
}

/// メディアの同一性確認用フィンガープリント（先頭・末尾 1MiB の FNV-1a）。
pub fn fingerprint(path: &Path) -> std::io::Result<crate::project::Fingerprint> {
    use std::io::{Read, Seek, SeekFrom};
    const CHUNK: u64 = 1 << 20;
    let mut f = std::fs::File::open(path)?;
    let size = f.metadata()?.len();
    let mut h: u64 = 0xcbf29ce484222325;
    let mut feed = |buf: &[u8]| {
        for b in buf {
            h ^= *b as u64;
            h = h.wrapping_mul(0x100000001b3);
        }
    };
    let mut buf = vec![0u8; CHUNK as usize];
    let n = f.read(&mut buf)?;
    feed(&buf[..n]);
    if size > CHUNK * 2 {
        f.seek(SeekFrom::Start(size - CHUNK))?;
        let n = f.read(&mut buf)?;
        feed(&buf[..n]);
    }
    Ok(crate::project::Fingerprint { size, sample_hash: format!("{h:016x}") })
}

/// メディアの実ファイルが見つからない一覧（再リンク UI 用）
pub fn missing_media(p: &Project) -> Vec<&Media> {
    p.media.iter().filter(|m| !Path::new(&m.path).exists()).collect()
}

/// 見つからない LUT（.cube）のパス
pub fn missing_luts(p: &Project) -> Vec<String> {
    p.lut_paths().into_iter().filter(|l| !Path::new(l).is_file()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lock_is_held_by_one() {
        let p = std::env::temp_dir().join(format!("ltv-lock-{}", std::process::id()));
        let a = lock_file(&p).unwrap();
        assert!(lock_file(&p).is_err());
        drop(a);
        drop(lock_file(&p).unwrap());
        std::fs::remove_file(&p).unwrap();
    }

    /// Windows の絶対パスは、区切りだけを変えて持ち、元に戻せる。ほかのものは変えない
    #[test]
    fn windows_paths_turn_and_return() {
        for (w, u, name) in [(r"C:\素材\a b.mov", "C:/素材/a b.mov", "a b.mov"), (r"\\NAS\v\a.mov", "//NAS/v/a.mov", "a.mov"), (r"d:\x", "d:/x", "x")] {
            assert_eq!((from_windows_path(w).as_deref(), to_windows_path(u).as_deref()), (Some(u), Some(w)));
            assert_eq!(Path::new(u).file_name().and_then(|n| n.to_str()), Some(name));
        }
        for s in ["/home/a/b.mov", "../素材/a.mov", r"a\b.mov", "C:", "", "日本語"] {
            assert!(from_windows_path(s).is_none() && to_windows_path(s).is_none(), "{s}");
        }
    }

    /// 1.1.0 の見本（パスのある項目を全部使っている）の中の Windows の絶対パスが、1 つ残らず変わり、元に戻る
    #[test]
    fn every_path_in_a_project_is_turned() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/v1.1.0");
        // ir.wav は、プラグインの値の見本
        let left = |p: &Project| {
            let s = serde_json::to_string(p).unwrap();
            s.matches(r":\\").count() - s.matches("ir.wav").count()
        };
        let mut turned = 0;
        for f in std::fs::read_dir(dir).unwrap().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "ltvproj")) {
            let (mut p, _) = load_from_str(&std::fs::read_to_string(&f).unwrap()).unwrap();
            // 1.1.0 の見本にない項目（1.1.1 から）
            if let Some(s) = p.sequences.first_mut() {
                s.extra.insert(crate::song_film::GROUP.into(), serde_json::json!({ "media": "m1", "files": { (r"C:\v\a.mp4"): "m1", (r"C:\v\b.mp4"): "m2" } }));
            }
            each_path(&mut p, &mut |s| if let Some(w) = to_windows_path(s) { *s = w });
            let windows = p.clone();
            turned += left(&windows);
            each_path(&mut p, &mut |s| if let Some(u) = from_windows_path(s) { *s = u });
            assert_eq!(left(&p), 0, "{} に変わらないパスがある", f.display());
            each_path(&mut p, &mut |s| if let Some(w) = to_windows_path(s) { *s = w });
            assert!(p == windows, "{}", f.display());
        }
        assert!(turned > 10, "見本の中の Windows のパス {turned}");
    }

    #[test]
    fn proxy_file_by_name_anywhere() {
        assert!(looks_like_proxy_file(Path::new("C:/a/Proxies/cam1_Proxy.mov")));
        assert!(looks_like_proxy_file(Path::new("C:/a/cam1_proxy.MP4")));
        assert!(looks_like_proxy_file(Path::new("C:/a/Proxies/logo_Proxy.alpha.mkv")));
        assert!(!looks_like_proxy_file(Path::new("C:/a/logo.alpha.mkv")));
        // アルファマットの名前
        assert_eq!(alpha_matte_path(Path::new("C:/a/rec 1.2.mov")), Path::new("C:/a/rec 1.2.alpha.mov"));
        let pair = |m: &str, v: &str| is_alpha_matte_of(Path::new(m), Path::new(v));
        assert!(pair("C:/a/Rec.alpha.mov", "C:/a/rec.mov") && (cfg!(not(windows)) || pair("C:\\a\\rec.ALPHA.mp4", "c:/a/rec.flv")));
        assert!(!pair("C:/b/rec.alpha.mov", "C:/a/rec.mov") && !pair("C:/a/rec2.alpha.mov", "C:/a/rec.mov") && !pair("C:/a/rec.mov", "C:/a/rec.alpha.mov"));
        assert!(looks_like_proxy_file(Path::new("D:/別の場所/cam1_PROXY.mov")));
        assert!(!looks_like_proxy_file(Path::new("C:/a/Proxies/cam1.mov")));
        assert!(!looks_like_proxy_file(Path::new("C:/a/proxy_cam1.mov")));
    }

    #[test]
    fn relative() {
        let r = relative_path(Path::new("C:/a/b/proj"), Path::new("C:/a/c/x.mov")).unwrap();
        assert_eq!(to_slash(r), "../../c/x.mov");
        assert!(cfg!(not(windows)) || relative_path(Path::new("C:/a"), Path::new("D:/x.mov")).is_none());
    }

    /// ファイル名だけのパスでも、プロジェクトのフォルダが分かり、素材の相対パスを作れる
    #[test]
    fn bare_file_name_has_a_folder() {
        let dir = absolute(Path::new("p.ltvproj")).parent().unwrap().to_path_buf();
        assert_eq!(dir, std::env::current_dir().unwrap());
        let here = dir.join("Cargo.toml");
        assert_eq!(relative_path(&dir, &here).map(to_slash).as_deref(), Some("Cargo.toml"));
        // 相対パスから元に戻すと、同じ場所の、同じ書き方になる
        let (a, b) = (dir.join("a").join("b"), dir.join("c").join("x.mov"));
        let rel = relative_path(&a, &b).map(to_slash).unwrap();
        assert_eq!((rel.as_str(), joined(&a, &rel)), ("../../c/x.mov", b));
    }

    /// 手書き・AI が作ったファイル: 通し番号がなくても、もうある ID を使わない。計算できない値は開くときに断る
    #[test]
    fn hand_written_files_are_checked() {
        let mut p = Project::new("t", crate::SequenceSettings::default());
        let apply = |p: &mut Project, c: crate::command::Command| crate::command::apply(p, &c).unwrap().created[0].clone();
        let s = apply(&mut p, crate::command::Command::CreateTimeline { name: "T".into(), settings: None });
        let t = apply(&mut p, crate::command::Command::AddTrack { timeline_id: s.clone(), kind: crate::TrackKind::Video, name: "V".into() });
        let c = crate::project::Clip::new("c40".into(), crate::ClipSource::Text { text: "x".into(), style: Default::default() }, crate::Rational::ZERO, crate::Rational::ZERO, crate::Rational::ONE);
        p.sequences[0].tracks[0].clips.push(c);
        let mut v = serde_json::to_value(&p).unwrap();
        v.as_object_mut().unwrap().remove("next_id");
        let (q, _) = load_from_str(&v.to_string()).unwrap();
        assert_eq!((q.next_id, t.as_str()), (41, "t2"));
        for (at, bad) in [("/timelines/0/tracks/0/clips/0/speed", "0"), ("/timelines/0/tracks/0/clips/0/speed", "-1"), ("/timelines/0/settings/frame_rate", "0")] {
            let mut w = v.clone();
            let (parent, key) = at.rsplit_once('/').unwrap();
            w.pointer_mut(parent).unwrap()[key] = bad.into();
            assert!(matches!(load_from_str(&w.to_string()), Err(LoadError::Invalid(_))), "{at} = {bad}");
        }
    }

    #[test]
    fn proxy_convention() {
        let p = conventional_proxy_path(Path::new("D:/rec/cam1.mkv"));
        assert_eq!(to_slash(p), "D:/rec/Proxies/cam1_Proxy.mkv");
    }

    /// 規約の場所のプロキシは .mkv を先に、なければ以前の .mov・.mp4 をそのまま使う
    #[test]
    fn finds_old_proxy_formats() {
        let dir = std::env::temp_dir().join(format!("lemonteavideo-proxyext-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Proxies")).unwrap();
        let src = dir.join("cam 1.mov");
        assert_eq!(find_conventional_proxy(&src), None);
        std::fs::write(dir.join("Proxies").join("cam 1_Proxy.mp4"), b"x").unwrap();
        assert_eq!(find_conventional_proxy(&src), Some(dir.join("Proxies").join("cam 1_Proxy.mp4")));
        std::fs::write(dir.join("Proxies").join("cam 1_Proxy.mov"), b"x").unwrap();
        assert_eq!(find_conventional_proxy(&src), Some(dir.join("Proxies").join("cam 1_Proxy.mov")));
        std::fs::write(dir.join("Proxies").join("cam 1_Proxy.mkv"), b"x").unwrap();
        assert_eq!(find_conventional_proxy(&src), Some(dir.join("Proxies").join("cam 1_Proxy.mkv")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 拡張子だけ違う同じ名前の動画があるときは、プロキシを取り違えない。処理を焼き込むものは別の名前
    #[test]
    fn proxies_of_twins_and_fx() {
        let dir = std::env::temp_dir().join(format!("lemonteavideo-proxytwin-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Proxies")).unwrap();
        let (a, b) = (dir.join("IMG_1.MOV"), dir.join("IMG_1.MP4"));
        std::fs::write(&a, b"x").unwrap();
        let old = dir.join("Proxies").join("IMG_1_Proxy.mkv");
        std::fs::write(&old, b"x").unwrap();
        assert_eq!(find_conventional_proxy(&a), Some(old.clone()));
        assert_eq!(conventional_proxy_path(&a), old);
        std::fs::write(&b, b"x").unwrap();
        assert_eq!((find_conventional_proxy(&a), find_conventional_proxy(&b)), (None, None));
        assert_eq!(conventional_proxy_path(&a), dir.join("Proxies").join("IMG_1.MOV_Proxy.mkv"));
        assert_eq!(conventional_proxy_path(&b), dir.join("Proxies").join("IMG_1.MP4_Proxy.mkv"));
        std::fs::write(conventional_proxy_path(&b), b"x").unwrap();
        assert_eq!((find_conventional_proxy(&a), find_conventional_proxy(&b)), (None, Some(conventional_proxy_path(&b))));
        // 処理のあるもの: 処理ごとに別の名前で、処理のないものとしては見つからない
        let src = Path::new("D:/rec/cam1.mkv");
        let (x, y) = (proxy_output_path(src, Some("a")), proxy_output_path(src, Some("b")));
        assert!(x != y && x != conventional_proxy_path(src) && looks_like_proxy_file(&x), "{x:?} {y:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 規約の名前なら拡張子は動画のどれでも。Proxies フォルダになければ元素材と同じフォルダの「_Proxy」
    #[test]
    fn finds_proxy_any_extension_and_beside() {
        let dir = std::env::temp_dir().join(format!("lemonteavideo-proxyany-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Proxies")).unwrap();
        let src = dir.join("rec.MTS");
        std::fs::write(&src, b"x").unwrap();
        // 動画でない拡張子・名前の違うものは使わない
        std::fs::write(dir.join("Proxies").join("rec_Proxy.txt"), b"x").unwrap();
        std::fs::write(dir.join("Proxies").join("rec2_Proxy.webm"), b"x").unwrap();
        assert_eq!(find_conventional_proxy(&src), None);
        // 元素材と同じフォルダ (大文字小文字は問わない。Windows ではファイル名の大文字小文字を区別しないので、比べるときも区別しない)
        std::fs::write(dir.join("rec_proxy.MP4"), b"x").unwrap();
        let lower = |p: Option<PathBuf>| p.map(|p| p.to_string_lossy().to_lowercase());
        assert_eq!(lower(find_conventional_proxy(&src)), lower(Some(dir.join("rec_proxy.MP4"))));
        // Proxies フォルダにあればそちら (.mkv・.mov・.mp4 でなくても)
        std::fs::write(dir.join("Proxies").join("rec_Proxy.webm"), b"x").unwrap();
        assert_eq!(find_conventional_proxy(&src), Some(dir.join("Proxies").join("rec_Proxy.webm")));
        std::fs::write(dir.join("Proxies").join("rec_Proxy.mov"), b"x").unwrap();
        assert_eq!(find_conventional_proxy(&src), Some(dir.join("Proxies").join("rec_Proxy.mov")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn proxy_mismatch_messages() {
        use crate::project::{AudioInfo, MediaInfo, VideoInfo};
        use crate::time::Rational;
        let v: VideoInfo = serde_json::from_value(serde_json::json!({"stream_index": 0, "codec": "h264", "width": 1920, "height": 1080, "frame_rate": "30"})).unwrap();
        let a: AudioInfo = serde_json::from_value(serde_json::json!({"stream_index": 1, "codec": "aac", "sample_rate": 48000, "channels": 2})).unwrap();
        let orig = MediaInfo { duration: Rational::new(10, 1), video: Some(v.clone()), audio: vec![a.clone(), a.clone()], video_tracks: Vec::new() };
        // 2 フレームまでの違いは合っている
        let same = MediaInfo { duration: Rational::new(302, 30), ..orig.clone() };
        assert!(proxy_mismatch(&orig, &same).is_empty());
        let short = MediaInfo { duration: Rational::new(9, 1), audio: vec![a.clone()], ..orig.clone() };
        let m = proxy_mismatch(&orig, &short);
        assert_eq!(m.len(), 2, "{m:?}");
        assert!(m[0].contains("30 フレーム") && m[0].contains("短い"));
        assert!(m[1].contains("音声のトラックの数"));
        let two_video = MediaInfo { video_tracks: vec![v.clone(), v.clone()], ..orig.clone() };
        assert!(proxy_mismatch(&orig, &two_video)[0].contains("映像のトラックの数"));
    }

    /// 協力者の PC（元素材なし・プロキシだけ別のフォルダ）で開いて保存 → 元の PC で開くと元の場所に戻る
    #[test]
    fn collaborator_round_trip() {
        use crate::project::{ProxyOrigin, ProxyRef, SequenceSettings};
        let root = std::env::temp_dir().join(format!("lemonteavideo-collab-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let main_dir = root.join("main");
        let rec = main_dir.join("rec");
        std::fs::create_dir_all(rec.join("Proxies")).unwrap();
        std::fs::write(rec.join("cam1.mkv"), b"orig").unwrap();
        std::fs::write(rec.join("Proxies").join("cam1_Proxy.mov"), b"proxy").unwrap();
        let s = |p: PathBuf| p.to_string_lossy().into_owned();

        let mut p = Project::new("t", SequenceSettings::default());
        p.media.push(Media {
            id: "m1".into(),
            path: s(rec.join("cam1.mkv")),
            relative_path: None,
            home_path: None,
            fingerprint: None,
            info: None,
            proxy: Some(ProxyRef { path: s(rec.join("Proxies").join("cam1_Proxy.mov")), relative_path: None, home_path: None, origin: ProxyOrigin::Auto, source_fx: None, alpha: None }),
            folder: None,
            fx: None,
            vr: None,
            extra: Default::default(),
        });
        let main_proj = main_dir.join("proj").join("a.ltvproj");
        std::fs::create_dir_all(main_proj.parent().unwrap()).unwrap();
        save(&mut p, &main_proj).unwrap();

        // 協力者: プロジェクトとプロキシだけを別のフォルダへ（元素材のフォルダ構成は再現しない）
        let col = root.join("collab");
        std::fs::create_dir_all(col.join("Proxies")).unwrap();
        std::fs::write(col.join("Proxies").join("cam1_Proxy.mov"), b"proxy").unwrap();
        // 元の PC のファイルが見えない状態を作る
        std::fs::rename(&main_dir, root.join("main-hidden")).unwrap();
        let col_proj = col.join("a.ltvproj");
        std::fs::copy(root.join("main-hidden").join("proj").join("a.ltvproj"), &col_proj).unwrap();
        let (mut q, _) = load(&col_proj).unwrap();
        let px = q.media[0].proxy.as_ref().unwrap();
        assert!(Path::new(&px.path).exists(), "協力者側でプロキシが見つかる: {}", px.path);
        assert_eq!(q.media[0].path, s(rec.join("cam1.mkv")), "元素材のパスはそのまま");
        save(&mut q, &col_proj).unwrap();

        // 本体 PC に戻す（プロジェクトだけ回収して元の場所へ）
        std::fs::rename(root.join("main-hidden"), &main_dir).unwrap();
        std::fs::copy(&col_proj, &main_proj).unwrap();
        let (r, _) = load(&main_proj).unwrap();
        assert_eq!(r.media[0].path, s(rec.join("cam1.mkv")));
        let px = r.media[0].proxy.as_ref().unwrap();
        assert_eq!(px.path, s(rec.join("Proxies").join("cam1_Proxy.mov")));
        assert!(px.home_path.is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 保存すると app_version を書く。この版より新しい版で保存したファイルは開かず、入手先を案内する。同じ・古い版・版のない古いファイルは開く
    #[test]
    fn newer_app_version_is_rejected() {
        let p = Project::new("t", crate::SequenceSettings::default());
        let s = to_string(&p);
        assert!(s.contains(&format!("\"app_version\": \"{APP_VERSION}\"")), "{s}");
        assert!(load_from_str(&s).is_ok());
        assert!(s.contains(&format!("\"min_app_version\": \"{APP_VERSION}\"")), "{s}");
        // min_app_version のない (1.0.0 より前の形の) ファイルは app_version で比べる
        let legacy: String = s.lines().filter(|l| !l.contains("\"min_app_version\"")).collect::<Vec<_>>().join("\n");
        let with = |v: &str| legacy.replace(&format!("\"app_version\": \"{APP_VERSION}\""), &format!("\"app_version\": \"{v}\""));
        let (a, b, c) = crate::project::parse_app_version(APP_VERSION).unwrap();
        for newer in [format!("{}.0.0", a + 1), format!("{a}.{}.0", b + 1), format!("{a}.{b}.{}", c + 1), format!("{}.0.0-beta", a + 1)] {
            let e = load_from_str(&with(&newer)).map(|_| ()).expect_err(&newer);
            assert_eq!(e.download_url(), Some(DOWNLOAD_URL));
            let m = e.to_string();
            assert!(m.contains(&newer) && m.contains(APP_VERSION) && m.contains("https://github.com/8KVRC/LemonTeaVideoTool"), "{m}");
        }
        for older in ["0.9.9", "0.1.0", APP_VERSION, "版なし"] {
            assert!(load_from_str(&with(older)).is_ok(), "{older}");
        }
        // app_version のない古いファイル
        let old = legacy.lines().filter(|l| !l.contains("\"app_version\"")).collect::<Vec<_>>().join("\n");
        assert!(load_from_str(&old).is_ok());
    }

    /// 開ける一番古い版 (min_app_version) があれば、そちらで比べる: 新しい版で保存しても、この版で開けると書いてあれば開く。
    /// この版より新しい版でないと開けないと書いてあれば開かない (保存した版を案内に出す)。読めない値なら app_version で比べる
    #[test]
    fn min_app_version_decides() {
        let p = Project::new("t", crate::SequenceSettings::default());
        let s = to_string(&p);
        let (a, b, c) = crate::project::parse_app_version(APP_VERSION).unwrap();
        let newer = format!("{a}.{}.0", b + 1);
        let set = |saved: &str, min: &str| {
            s.replace(&format!("\"app_version\": \"{APP_VERSION}\""), &format!("\"app_version\": \"{saved}\""))
                .replace(&format!("\"min_app_version\": \"{APP_VERSION}\""), &format!("\"min_app_version\": \"{min}\""))
        };
        // 新しい版で保存したが、この版でも開ける
        let (q, _) = load_from_str(&set(&newer, APP_VERSION)).unwrap();
        assert_eq!(q.app_version, newer);
        assert!(to_string(&q).contains(&format!("\"app_version\": \"{APP_VERSION}\"")));
        assert!(load_from_str(&set(&newer, "1.0.0")).is_ok() || (a, b, c) < (1, 0, 0));
        // この版より新しい版でないと開けない
        let e = load_from_str(&set(&newer, &newer)).map(|_| ()).expect_err("newer min");
        assert!(e.to_string().contains(&newer), "{e}");
        let e = load_from_str(&set(APP_VERSION, &format!("{a}.{b}.{}", c + 1))).map(|_| ()).expect_err("newer min, same saved");
        assert!(matches!(e, LoadError::NewerApp { .. }));
        // 読めない min_app_version は app_version で比べる
        assert!(load_from_str(&set(APP_VERSION, "?")).is_ok());
        assert!(load_from_str(&set(&newer, "?")).is_err());
    }

    #[test]
    fn rejects_non_project() {
        assert!(matches!(load_from_str("{\"a\":1}"), Err(LoadError::NotProject)));
    }

    #[test]
    fn newer_version_is_flagged_and_unknown_fields_survive() {
        let s = r#"{"format":"lemonteavideo.project","schema_version":99,"settings":{"width":1920,"height":1080,"frame_rate":"60","sample_rate":48000},"future_field":{"x":1}}"#;
        let (p, r) = load_from_str(s).unwrap();
        assert!(r.newer_than_app);
        assert!(to_string(&p).contains("future_field"));
        assert!(to_string(&p).contains("\"schema_version\": 99"));
    }
}
