//! プロジェクトへの操作 (ツールの中身)。MCP サーバー (ファイルを開いて編集する) と、
//! 動画編集の画面 (開いているプロジェクトを直接編集する) の両方が使う。

use anyhow::{Context, Result, anyhow, bail};
use lemonteavideo_core::command::{Command, Editor};
use lemonteavideo_core::time::format_hms_millis;
use lemonteavideo_core::transcript::{self, Filter};
use lemonteavideo_core::{ClipSource, Project, Rational, Sequence, SequenceKind, TranscriptSegment, io};
use serde_json::Value;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

pub fn s<'a>(a: &'a Value, k: &str) -> Result<&'a str> {
    a.get(k).and_then(Value::as_str).with_context(|| format!("{k} を指定してください"))
}
pub fn opt_s<'a>(a: &'a Value, k: &str) -> Option<&'a str> {
    a.get(k).and_then(Value::as_str)
}
pub fn opt_time(a: &Value, k: &str) -> Result<Option<Rational>> {
    match a.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => {
            let t: Rational = serde_json::from_value(v.clone()).map_err(|e| anyhow!("{k} の時刻の形式が不正です: {e}"))?;
            if !time_ok(t) {
                bail!("{k} の時刻 {t} が大きすぎます (秒で指定してください)");
            }
            Ok(Some(t))
        }
    }
}

/// 時刻・長さとして扱う大きさ (約 115 日まで)。これを超えるものは、単位の間違いなどとみなして断る
const MAX_TIME: i64 = 10_000_000;

fn time_ok(t: Rational) -> bool {
    t <= Rational::integer(MAX_TIME) && t >= Rational::integer(-MAX_TIME)
}

/// 大きすぎる時刻を持つクリップ・マーカーがあれば、その説明
pub fn bad_time(p: &Project) -> Option<String> {
    for s in &p.sequences {
        for c in s.tracks.iter().flat_map(|t| &t.clips) {
            if !(time_ok(c.start) && time_ok(c.duration) && time_ok(c.source_in)) {
                return Some(format!("クリップ {} の時刻が大きすぎます (秒で指定してください)", c.id));
            }
        }
        if let Some(m) = s.markers.iter().find(|m| !(time_ok(m.time) && time_ok(m.duration))) {
            return Some(format!("マーカー {} の時刻が大きすぎます (秒で指定してください)", m.id));
        }
    }
    None
}

/// 編集の結果を受け付けない理由 (時刻が大きすぎる・環境設定で読み込みをオフにしている 16K・32K の解像度になる)
pub fn refused(before: &Project, after: &Project) -> Option<String> {
    bad_time(after).or_else(|| lemonteavideo_media::large::check_edit(before, after).err())
}

/// 同じファイルか (書き方の違うパス・大文字小文字の違いも)
pub fn same_file(a: &Path, b: &Path) -> bool {
    a == b || std::fs::canonicalize(a).ok().is_some_and(|x| std::fs::canonicalize(b).ok() == Some(x))
}

/// 書き出し・保存の先を確かめる。プロジェクトで使っている素材・プロキシには書かない。ほかの既にあるファイルは
/// overwrite=true のときだけ置き換える
fn check_target(p: &Project, out: &Path, overwrite: bool) -> Result<()> {
    if !out.is_absolute() {
        bail!("{} は絶対パスで指定してください", out.display());
    }
    if !out.exists() {
        return Ok(());
    }
    if out.is_dir() {
        bail!("{} はフォルダです", out.display());
    }
    for m in &p.media {
        let orig = io::imported_original(m);
        let proxy = m.proxy_files();
        if [Some(Path::new(&m.path)), orig.as_deref()].into_iter().flatten().chain(proxy.iter().map(Path::new)).any(|f| same_file(f, out)) {
            bail!("{} はプロジェクトで使っている素材 ({}) です。別の名前を指定してください", out.display(), m.id);
        }
    }
    if !overwrite {
        bail!("{} は既にあります。別の名前にするか、置き換えてよければ overwrite=true を指定してください", out.display());
    }
    Ok(())
}

fn is_project_file(p: &Path) -> bool {
    p.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("ltvproj"))
}

/// 動画・字幕の書き出し先
fn export_target(p: &Project, a: &Value) -> Result<PathBuf> {
    let out = PathBuf::from(s(a, "output")?);
    if is_project_file(&out) {
        bail!("{} はプロジェクトファイルの名前です。別の拡張子にしてください", out.display());
    }
    check_target(p, &out, opt_bool(a, "overwrite"))?;
    Ok(out)
}

/// プロジェクトの別名での保存先 (`path`)
pub fn check_save_as(p: &Project, path: &Path, a: &Value) -> Result<()> {
    if !is_project_file(path) {
        bail!("保存先は .ltvproj にしてください: {}", path.display());
    }
    check_target(p, path, opt_bool(a, "overwrite"))
}
pub fn opt_bool(a: &Value, k: &str) -> bool {
    a.get(k).and_then(Value::as_bool).unwrap_or(false)
}
pub fn hms(t: Rational) -> String {
    format_hms_millis(t)
}

pub fn kind(s: &Sequence) -> &'static str {
    match s.kind {
        SequenceKind::Multicam => "グループ (マルチカメラ)",
        SequenceKind::Group => "グループ",
        SequenceKind::Timeline => "タイムライン",
    }
}

/// どちらの側でも同じに動くツール。該当しない名前なら None
pub fn call(editor: &mut Editor, location: &str, name: &str, a: &Value) -> Result<Option<String>> {
    Ok(Some(match name {
        "project_summary" => summary(editor, location)?,
        "get_timeline" => get_timeline(&editor.project, a)?,
        "edit" => edit(editor, a)?,
        "undo" | "redo" => undo_redo(editor, name == "redo", a),
        "add_media" => add_media(editor, a)?,
        "get_transcript" => get_transcript(&editor.project, a)?,
        "export_subtitles" => export_subtitles(&editor.project, a)?,
        "export_chapters" => export_chapters(&editor.project, a)?,
        "list_effects" => list_effects(),
        "list_plugins" => list_plugins(),
        "get_animation" => crate::animation::get(&editor.project, a)?,
        _ => return Ok(None),
    }))
}

/// 編集を変えるツールか (画面側で通知を出すため)
pub fn modifies(name: &str) -> bool {
    matches!(name, "edit" | "undo" | "redo" | "add_media")
}

/// 映像のエフェクトの一覧（種類・値の名前・範囲・既定の値）
pub fn list_effects() -> String {
    use lemonteavideo_core::effects::{BlendMode, KINDS, ValueKind, key_spec};
    let mut t = String::from("映像のエフェクト (set_clip_effects の kind と values)。数の値はキーフレームを打てる (set_clip_keyframes の param は \"fx{エフェクトの id}.{値の名前}\")。\n");
    let mut group = "";
    for k in KINDS {
        if k.group != group {
            group = k.group;
            t += &format!("[{group}]\n");
        }
        let vals: Vec<String> = k
            .values
            .iter()
            .map(|(n, d)| {
                let s = key_spec(n).unwrap();
                match s.kind {
                    ValueKind::Color => format!("{n} (色 \"#RRGGBB\", 既定 {})", lemonteavideo_core::keyframe::rgba_hex(lemonteavideo_core::keyframe::unpack_rgba(*d))),
                    ValueKind::Toggle => format!("{n} (0 / 1, 既定 {d})"),
                    ValueKind::Choice(items) => format!("{n} ({}, 既定 {d})", items.iter().enumerate().map(|(i, x)| format!("{i}={x}")).collect::<Vec<_>>().join(" ")),
                    ValueKind::Num => format!("{n} ({}〜{}{}, 既定 {d})", s.lo, s.hi, if s.unit.is_empty() { String::new() } else { format!(" {}", s.unit) }),
                }
            })
            .collect();
        t += &format!("- {} \"{}\"{}: {}\n", k.key, k.label, if k.text_only { " (文字のクリップだけ)" } else { "" }, vals.join(", "));
    }
    t += &format!("合成モード (set_clip_blend の blend): {}\n", BlendMode::ALL.iter().map(|(m, n)| format!("{} ({n})", m.key())).collect::<Vec<_>>().join(" / "));
    t += "位置・大きさ (px) はタイムラインの画素 (中心 X・Y は画面中央が 0)。3D 回転の中心はクリップの位置 (文字は文字の位置) + pivot_x/pivot_y。";
    t
}

/// この PC で使える外部プラグインのエフェクト (映像・音声) と値の一覧
pub fn list_plugins() -> String {
    use lemonteavideo_plugin::{Kind, ParamKind, registry};
    let cat = registry::catalog();
    let mut t = String::from(
        "外部プラグインのエフェクト (set_clip_plugins・set_track_plugins・set_timeline_plugins の effects: [{id, name, enabled?, params: {鍵: 数}, text: {鍵: 文字}, keyframes?: {鍵: [キーフレーム]}}])。\n\
         params の数の単位はプラグインの単位。キーフレーム (keyframes) は編集拡張がオンのタイムラインだけ。time はクリップなら素材の中の時刻 (set_clip_keyframes と同じ)、トラック・タイムライン全体ならタイムラインの時刻。\n",
    );
    for (kind, head) in [
        (Kind::VideoEffect, "[映像のエフェクト] 素材の映像のクリップだけ (set_clip_plugins の audio: false。文字・グループ・マルチカメラのクリップには付けられない)"),
        (Kind::AudioEffect, "[音声のエフェクト] 音声トラックのクリップ (set_clip_plugins の audio: true)、音声トラック (set_track_plugins)、タイムライン全体 (set_timeline_plugins。全部のトラックを混ぜた後、書き出しの音量の仕上げの前に掛かる。マスターのリミッターなど)"),
    ] {
        t += head;
        t += "\n";
        let list = cat.usable(kind);
        if list.is_empty() {
            t += "  (なし)\n";
        }
        for p in list {
            let vendor = if p.vendor.is_empty() { String::new() } else { format!(" {}", p.vendor) };
            t += &format!("- {} \"{}\"{vendor}\n", p.id, p.name);
            for q in p.params.iter().filter(|q| !q.hidden) {
                let anim = if q.animates || q.kind.is_text() { "" } else { ", キーフレーム不可" };
                let range = match q.kind {
                    ParamKind::Bool => format!("0 / 1, 既定 {}", q.default),
                    ParamKind::Choice => format!("{}, 既定 {}", q.choices.iter().enumerate().map(|(i, c)| format!("{i}={c}")).collect::<Vec<_>>().join(" "), q.default),
                    ParamKind::Text | ParamKind::Path | ParamKind::Folder => format!("文字 (text の値), 既定 \"{}\"", q.default_text),
                    ParamKind::Float | ParamKind::Int => format!("{}〜{}{}, 既定 {}", q.min, q.max, if q.unit.is_empty() { String::new() } else { format!(" {}", q.unit) }, match q.frac {
                        0 => q.default.to_string(),
                        f => format!("素材の{}の {} 倍 (値は画素)", if f == 1 { "幅" } else { "高さ" }, q.default),
                    }),
                };
                t += &format!("    {} \"{}\" ({range}{anim})\n", q.key, q.name);
            }
        }
    }
    t += "書き出しのあとのプラグイン (動画編集の画面の書き出しで実行するもの) は、AI からの書き出し (export_video) では実行しない。\n";
    t += "この一覧はプラグインを探した結果 (動画編集の画面の「プラグイン」で探し直す) から作る。";
    t
}

pub fn undo_redo(editor: &mut Editor, redo: bool, a: &Value) -> String {
    undo_redo_with(redo, a, || if redo { editor.redo() } else { editor.undo() })
}

/// `undo_redo` の、1 回分の動かし方を渡すもの (動画編集の画面は、書き出し中のタイムラインを変えないか確かめる)
pub fn undo_redo_with(redo: bool, a: &Value, mut step: impl FnMut() -> bool) -> String {
    let n = a.get("steps").and_then(Value::as_u64).unwrap_or(1);
    let mut done = 0;
    for _ in 0..n {
        if !step() {
            break;
        }
        done += 1;
    }
    format!("{done} 件{}しました", if redo { "やり直" } else { "取り消" })
}

pub fn add_media(editor: &mut Editor, a: &Value) -> Result<String> {
    let paths: Vec<PathBuf> = a.get("paths").and_then(Value::as_array).context("paths を指定してください")?.iter().filter_map(Value::as_str).map(PathBuf::from).collect();
    let mut t = String::new();
    // 素材の読み込みのプラグイン (LTV) で読む形式は、変換した中間ファイル (曲ごと) を素材にする。値を聞くプラグインは前に使った値と曲のすべて
    let ff = lemonteavideo_media::ffmpeg_exe::find();
    let mut files = Vec::new();
    for p in paths {
        let d = lemonteavideo_plugin::import::prepare(&p, &ff, &|f: &std::path::Path| lemonteavideo_media::probe::readable(f)).map_err(|e| anyhow!("{e}"))?;
        for e in d.errors {
            writeln!(t, "(読み込めなかった曲: {e})")?;
        }
        files.extend(d.files);
    }
    // 途中のファイルで失敗したときに前のものだけ残らないように、全部調べてから 1 回でまとめて足す
    let mut cmds = Vec::new();
    let mut lines = Vec::new();
    for p in files {
        let info = lemonteavideo_media::probe::probe(&p).with_context(|| format!("{} を読めません (どのファイルも登録していません)", p.display()))?;
        lemonteavideo_media::large::check_media(&p, &info).map_err(|e| anyhow!("{e} (どのファイルも登録していません)"))?;
        let proxy = io::find_conventional_proxy(&p).map(|px| lemonteavideo_core::ProxyRef { path: px.to_string_lossy().into_owned(), relative_path: None, home_path: None, origin: lemonteavideo_core::ProxyOrigin::Auto, source_fx: None, alpha: lemonteavideo_media::proxy::carries_alpha(Some(&info), &px) });
        let desc = match &info.video {
            Some(v) if v.still => format!("画像 {}x{}{}", v.upright().width, v.upright().height, if v.alpha.is_some() { " 透過あり" } else { "" }),
            Some(v) => format!("動画 {}x{} 長さ {}", v.upright().width, v.upright().height, hms(info.duration)),
            None => format!("音声 長さ {}", hms(info.duration)),
        };
        cmds.push(Command::AddMedia { path: p.to_string_lossy().into_owned(), info: Some(info), proxy, fingerprint: io::fingerprint(&p).ok() });
        lines.push(format!("{} ({desc})", p.display()));
    }
    let n = cmds.len();
    let mut made = Vec::new();
    if n > 0 {
        for (r, l) in editor.apply_batch(cmds).map_err(|e| anyhow!("{e}"))?.iter().zip(lines) {
            writeln!(t, "{} {l}", r.created[0])?;
            made.push(r.created[0].clone());
        }
    }
    t += &format!("{n} 件を登録しました");
    // 作曲プロジェクトに、動画を切り分けて鳴らすトラック（スライサー）があれば、映像と音をまとめたグループも作る
    for id in made {
        match song_film(editor, &id) {
            Ok(Some(g)) => write!(t, "\n{id} にはスライサーの映像があるので、映像と音をまとめたグループ {g} を作りました (タイムラインに置くときは、曲の代わりにこのグループを add_clip で)")?,
            Ok(None) => {}
            Err(e) => write!(t, "\n{id} のスライサーの映像は、グループにできませんでした: {e}")?,
        }
    }
    Ok(t)
}

/// 作曲プロジェクトから作った素材 `id` に、スライサーの映像があれば、使っている動画を素材に足して、映像のグループを作る（もうあれば作り直す）。
/// グループの ID を返す（映像がなければ None）
pub fn song_film(editor: &mut Editor, id: &str) -> Result<Option<String>> {
    use lemonteavideo_song::film;
    let Some(file) = editor.project.media(id).and_then(lemonteavideo_plugin::song::original).filter(|f| f.is_file()) else { return Ok(None) };
    let song = lemonteavideo_song::io::load(&file).map_err(|e| anyhow!("{e}"))?;
    let mut cmds = Vec::new();
    for f in film::needs(&song, &editor.project, id) {
        let p = Path::new(&f);
        // 見つからない動画は、映さない
        if !p.is_file() {
            continue;
        }
        let info = lemonteavideo_media::probe::probe(p).with_context(|| format!("{f} を読めません"))?;
        lemonteavideo_media::large::check_media(p, &info).map_err(|e| anyhow!("{e}"))?;
        cmds.push(Command::AddMedia { path: f.clone(), info: Some(info), proxy: None, fingerprint: io::fingerprint(p).ok() });
    }
    let mark = editor.undo_mark();
    if !cmds.is_empty() {
        editor.apply_batch(cmds).map_err(|e| anyhow!("{e}"))?;
    }
    let name = file.file_stem().unwrap_or_default().to_string_lossy();
    // 置く先のタイムラインに合わせる（まだなければ、プロジェクトの既定）
    let settings = editor.project.sequences.iter().find(|s| s.kind == lemonteavideo_core::SequenceKind::Timeline).map_or(&editor.project.settings, |s| &s.settings).clone();
    let plan = film::plan(&song, &editor.project, id, &format!("{name} (映像)"), &settings);
    if plan.commands.is_empty() && !plan.lost.is_empty() {
        bail!("動画が見つかりません: {}", plan.lost.join("、"));
    }
    let made = if plan.commands.is_empty() { None } else { editor.apply_batch(plan.commands).map_err(|e| anyhow!("{e}"))?.into_iter().flat_map(|o| o.created).next() };
    editor.join_undo(mark);
    Ok(made)
}

pub fn summary(editor: &Editor, location: &str) -> Result<String> {
    let p = &editor.project;
    let mut t = String::new();
    writeln!(t, "プロジェクト: {} ({}){}", p.name, location, if editor.dirty { " ※未保存の変更あり" } else { "" })?;
    writeln!(t, "既定の設定: {}x{} {} fps", p.settings.width, p.settings.height, p.settings.frame_rate.as_f64())?;
    writeln!(t, "\n素材:")?;
    for m in &p.media {
        let info = m.info.as_ref();
        let dur = info.map(|i| hms(i.duration)).unwrap_or_default();
        // VR の映像の種類 (手で決めたもの、なければファイルのメタデータ。set_clip_vr の kind・タイムラインの設定の vr と同じ名前)
        let vr = if m.vr_kind().is_vr() { format!(" VR {}", m.vr_kind().id()) } else { String::new() };
        // 映像の処理（向き・クロップなど）をしたあとの大きさが違えば、それも（クリップの位置・大きさはこちらが基準）
        let out = m.video_out().map(|o| (o.width, o.height));
        let shown = |v: &lemonteavideo_core::VideoInfo| out.filter(|o| *o != (v.width, v.height)).map(|(w, h)| format!(" (見せる大きさ {w}x{h})")).unwrap_or_default();
        let v = info.and_then(|i| i.video.as_ref()).map(|v| format!("{}x{}{} {} {}{vr}", v.width, v.height, shown(v), v.codec, v.pix_fmt)).unwrap_or_default();
        let au = info.map(|i| i.audio.len()).unwrap_or(0);
        writeln!(t, "  {} {} 長さ {} {} 音声 {} 本 プロキシ {}", m.id, m.path, dur, v, au, if m.proxy.is_some() { "あり" } else { "なし" })?;
        write!(t, "{}", media_streams(m))?;
    }
    writeln!(t, "\nタイムラインとグループ:")?;
    for sq in &p.sequences {
        writeln!(t, "  {} {} \"{}\" 長さ {} ({}x{})", sq.id, kind(sq), sq.name, hms(p.sequence_duration(sq)), sq.settings.width, sq.settings.height)?;
        for an in sq.angles().iter().filter(|_| sq.kind == SequenceKind::Multicam) {
            writeln!(
                t,
                "    アングル {} \"{}\"{} 素材 {} 同期位置 {:.3} 秒 音声 {}{}{}{}",
                an.id,
                an.name,
                if an.has_video { "" } else { " (音声だけ)" },
                an.media_id,
                an.offset.as_f64(),
                match &an.audio_track {
                    Some(_) if an.audio.enabled => "有効",
                    Some(_) => "無効",
                    None => "なし",
                },
                if an.audio.gain_db != 0.0 { format!(" {:+.1} dB", an.audio.gain_db) } else { String::new() },
                an.audio.stream_index.map(|s| format!(" 音声ストリーム #{s}")).unwrap_or_default(),
                an.audio_track.as_ref().filter(|_| an.has_video).map(|a| format!(" 音声トラック {a}")).unwrap_or_default()
            )?;
        }
        for tr in &sq.tracks {
            writeln!(t, "    トラック {} {:?} \"{}\" クリップ {} 個", tr.id, tr.kind, tr.name, tr.clips.len())?;
        }
        if !sq.markers.is_empty() {
            writeln!(t, "    マーカー {} 個", sq.markers.len())?;
        }
    }
    if !p.animations.is_empty() {
        writeln!(t, "\nアニメーション (ベクター。中身は get_animation、絵は view_animation):")?;
        for an in &p.animations {
            writeln!(t, "  {}", crate::animation::summary(an))?;
        }
    }
    if !p.transcripts.is_empty() {
        writeln!(t, "\n文字起こし:")?;
        for tr in &p.transcripts {
            writeln!(
                t,
                "  {} 素材 {}{} 範囲 {}〜{} {} 行 ({}, {})",
                tr.id,
                tr.media_id,
                tr.stream_index.map(|s| format!(" 音声ストリーム #{s}")).unwrap_or_default(),
                hms(tr.range_start),
                hms(tr.range_end),
                tr.segments.len(),
                tr.language,
                tr.model
            )?;
        }
    }
    Ok(t)
}

/// 素材の映像トラック・音声ストリーム (2 本以上あるときだけ。番号は add_clip の source の stream_index に使う)
pub fn media_streams(m: &lemonteavideo_core::Media) -> String {
    let Some(i) = m.info.as_ref() else { return String::new() };
    let mut t = String::new();
    if let Some(g) = m.fx.as_ref().and_then(|f| f.tiles) {
        let _ = writeln!(t, "    タイル: 映像トラックを {}x{} に並べて 1 枚の映像にする設定", g.cols, g.rows);
    }
    let tracks = m.video_tracks();
    if tracks.len() > 1 {
        let main = m.main_video_stream();
        let list: Vec<String> = tracks
            .iter()
            .map(|v| {
                let prog = if v.audio_streams.is_empty() { String::new() } else { format!(" 同じ番組の音声 {}", v.audio_streams.iter().map(|s| format!("#{s}")).collect::<Vec<_>>().join(",")) };
                format!("#{} {}x{} {}{}{}", v.stream_index, v.width, v.height, v.codec, if Some(v.stream_index) == main { " (素材の映像トラック)" } else { "" }, prog)
            })
            .collect();
        let _ = writeln!(t, "    映像トラック: {}", list.join(" / "));
    }
    if i.audio.len() > 1 {
        let list: Vec<String> =
            i.audio.iter().map(|a| format!("#{} {} {}ch {} Hz{}", a.stream_index, a.codec, a.channels, a.sample_rate, a.title.as_deref().map(|x| format!(" \"{x}\"")).unwrap_or_default())).collect();
        let _ = writeln!(t, "    音声ストリーム: {}", list.join(" / "));
    }
    if tracks.len() > 1 || i.audio.len() > 1 {
        let fmt = |v: Vec<Option<u32>>| v.iter().map(|s| s.map(|s| format!("#{s}")).unwrap_or_else(|| "既定".into())).collect::<Vec<_>>().join(", ");
        let _ = writeln!(
            t,
            "    画面で置くときのクリップ: 映像 [{}] 音声 [{}]{} (add_clip の source の stream_index にこの番号を入れる。省略は既定のストリーム)",
            fmt(m.placed_video_streams()),
            fmt(m.placed_audio_streams()),
            if m.one_video_track() { " ※映像トラックを 1 本だけ置く設定" } else { "" }
        );
    }
    t
}

/// プラグインのエフェクトの状態 (`state`) を get_timeline で省いた印。set_clip_plugins・set_track_plugins・set_timeline_plugins
/// (と、タイムラインの設定の audio_plugins) でこの値を送ると、今の状態を保つ
pub const KEEP_STATE: &str = "keep";

/// プラグインのエフェクトの列 (JSON。状態は長いので "keep" にする) と、この PC で使えないもの
fn plugins_text(list: &[lemonteavideo_core::PluginEffect]) -> String {
    let v: Vec<Value> = list
        .iter()
        .map(|e| {
            let mut j = serde_json::to_value(e).unwrap_or_default();
            if e.state.is_some() {
                j["state"] = Value::String(KEEP_STATE.into());
            }
            j
        })
        .collect();
    let missing: Vec<&str> = list.iter().filter(|e| lemonteavideo_plugin::registry::usable(&e.id).is_none()).map(|e| e.id.as_str()).collect();
    format!("{}{}", serde_json::to_string(&v).unwrap_or_default(), if missing.is_empty() { String::new() } else { format!(" (この PC で使えない: {})", missing.join(", ")) })
}

/// トランジションの種類の名前 (入力と同じ snake_case)
fn transition_key(k: lemonteavideo_core::TransitionKind) -> String {
    if let Some(id) = k.own() {
        return format!("自作 {id}");
    }
    serde_json::to_value(k).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_else(|| format!("{k:?}"))
}

pub fn get_timeline(p: &Project, a: &Value) -> Result<String> {
    let (from, to) = (opt_time(a, "from")?, opt_time(a, "to")?);
    let id = s(a, "timeline_id")?;
    let sq = p.sequence(id).with_context(|| format!("タイムライン・グループ {id} がありません"))?;
    let in_range = |st: Rational, en: Rational| from.is_none_or(|f| en > f) && to.is_none_or(|t| st < t);
    let st = &sq.settings;
    let mut t = format!(
        "{} {} \"{}\" 長さ {} {} fps {}x{} {} {}{}{}\n",
        sq.id,
        kind(sq),
        sq.name,
        hms(p.sequence_duration(sq)),
        st.frame_rate.as_f64(),
        st.width,
        st.height,
        st.chroma.short(),
        st.bit_depth.label(),
        if st.color_extended { " 色拡張 (32-bit float)" } else { "" },
        if st.edit_extended { " 編集拡張" } else { "" }
    );
    // 設定はすべての項目を JSON で (patch_timeline_settings で変える項目だけ送る。set_timeline_settings は全体の置き換え)。
    // タイムライン全体の音声のエフェクト (audio_plugins) の状態は長いので "keep" にする (送り返すと今の状態を保つ)
    let mut sj = serde_json::to_value(st)?;
    if let Some(list) = sj.get_mut("audio_plugins").and_then(Value::as_array_mut) {
        for (j, e) in list.iter_mut().zip(&st.audio_plugins) {
            if e.state.is_some() {
                j["state"] = Value::String(KEEP_STATE.into());
            }
        }
    }
    writeln!(t, "設定 {}", serde_json::to_string(&sj)?)?;
    if !st.audio_plugins.is_empty() {
        let missing: Vec<&str> = st.audio_plugins.iter().filter(|e| lemonteavideo_plugin::registry::usable(&e.id).is_none()).map(|e| e.id.as_str()).collect();
        if !missing.is_empty() {
            writeln!(t, "タイムライン全体のプラグイン (音声) のうち、この PC で使えないもの: {}", missing.join(", "))?;
        }
    }
    for an in sq.angles().iter().filter(|_| sq.kind == SequenceKind::Multicam) {
        let audio = match (&an.audio_track, an.has_video) {
            (_, false) => " (音声だけ)".to_string(),
            (Some(a), true) => format!(" 音声トラック {a}"),
            (None, true) => " 音声なし".to_string(),
        };
        let stream = an.audio.stream_index.map(|s| format!(" 音声ストリーム #{s}")).unwrap_or_default();
        writeln!(t, "アングル {} \"{}\" 同期位置 {:.3} 秒{audio}{stream}", an.id, an.name, an.offset.as_f64())?;
    }
    for tr in &sq.tracks {
        let mut info = String::new();
        if tr.muted {
            info += " ミュート/非表示";
        }
        if tr.locked {
            info += " ロック";
        }
        if tr.gain_db != 0.0 {
            info += &format!(" {:+.1} dB", tr.gain_db);
        }
        if let Some(m) = &tr.matte {
            info += &format!(" トラックマット {} ({})", m.track_id, serde_json::to_value(m.mode).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default());
        }
        if let Some(a) = &tr.angle {
            info += &format!(" アングル {a} の音声");
        } else if sq.kind == SequenceKind::Multicam && tr.kind == lemonteavideo_core::TrackKind::Audio {
            info += " 音声だけのアングル";
        }
        if !tr.audio_plugins.is_empty() {
            info += &format!(" プラグイン {}", plugins_text(&tr.audio_plugins));
        }
        writeln!(t, "トラック {} {:?} \"{}\"{}:", tr.id, tr.kind, tr.name, info)?;
        for (ci, c) in tr.clips.iter().enumerate().filter(|(_, c)| in_range(c.start, c.end())) {
            let src = match &c.source {
                ClipSource::Media { media_id, stream_index } => format!("素材 {media_id}{}", stream_index.map(|s| format!(" ストリーム #{s}")).unwrap_or_default()),
                ClipSource::Sequence { timeline_id, angle_id, audio_mode } => {
                    let an = angle_id.as_deref().and_then(|aid| p.sequence(timeline_id).and_then(|m| m.angle(aid)));
                    format!("{timeline_id} アングル {} \"{}\" 音声 {}", angle_id.as_deref().unwrap_or("-"), an.map(|x| x.name).unwrap_or_default(), serde_json::to_string(audio_mode)?)
                }
                ClipSource::Animation { animation_id, play, snap_frames } => format!(
                    "アニメーション {animation_id} \"{}\" play {}{}",
                    p.animation(animation_id).map_or("", |a| a.name.as_str()),
                    if play.is_loop() { "loop" } else { "once" },
                    if *snap_frames { " snap_frames" } else { "" }
                ),
                ClipSource::Text { text, style } => format!("文字 \"{}\" 書式 {}", text.replace('\n', " / "), serde_json::to_string(style)?),
            };
            let mut extra = String::new();
            if c.speed != Rational::integer(1) {
                extra += &format!(" 速度 {}{}", c.speed, if c.change_pitch { " (音程も変える)" } else { "" });
            }
            if c.freeze {
                extra += " 静止画 (素材の source_in のフレーム)";
            }
            if c.muted {
                extra += " ミュート";
            }
            if c.disabled {
                extra += " 無効 (映像も音声も出さない)";
            }
            if let Some(l) = &c.link {
                extra += &format!(" リンク {l}");
            }
            if !c.channel_map.is_default() {
                extra += &format!(" チャンネル {}", serde_json::to_string(&c.channel_map)?);
            }
            if let Some(pan) = &c.pan {
                extra += &format!(" パン {}", serde_json::to_string(pan)?);
            }
            if let Some(l) = &c.loudness {
                extra += &format!(" ラウドネスを揃える {} LUFS", l.integrated_lufs);
            }
            if let Some(tf) = &c.transform {
                extra += &format!(" 位置 ({:.0}, {:.0}) 拡大 {:.2} 回転 {:.1} 不透明度 {:.2}", tf.x, tf.y, tf.scale, tf.rotation_deg, tf.opacity);
                if tf.has_aspect() {
                    extra += &format!(" 表示比率 (横 {:.3}, 縦 {:.3})", tf.aspect_x, tf.aspect_y);
                }
            }
            if let Some(sb) = &c.stabilize {
                let targets = lemonteavideo_render::stabilize::targets(p, c);
                let cov = targets.iter().map(lemonteavideo_render::stabilize::coverage).fold(f64::INFINITY, f64::min);
                let analysis = if targets.is_empty() {
                    "解析の対象なし".to_string()
                } else if cov >= 0.999 {
                    "解析済み".to_string()
                } else if cov <= 0.0 {
                    "解析なし (動画編集の画面で解析するまで補正されない)".to_string()
                } else {
                    format!("解析 {:.0}% (残りは補正されない)", cov * 100.0)
                };
                extra += &format!(" 手ブレ補正 {} ({analysis})", serde_json::to_string(sb)?);
            }
            if let Some(v) = &c.vr {
                extra += &format!(" {} {}", if v.kind.is_vr() { "VR の切り出し" } else { "VR の置き方" }, serde_json::to_string(v)?);
            }
            if let Some(g) = &c.color {
                // 色補正は全体を JSON で (patch_clip_color で一部だけ変えるか、これを直して set_clip_color で送る)
                extra += &format!(" 色補正 {}", serde_json::to_string(g)?);
                if let Some(e) = g.lut_error() {
                    extra += &format!(" (LUT を読めない: {e})");
                }
            }
            if let Some(k) = &c.chroma_key {
                extra += &format!(" クロマキー {}", serde_json::to_string(k)?);
            }
            if !c.blend.is_normal() {
                extra += &format!(" 合成モード {}", c.blend.key());
            }
            for e in &c.effects {
                let vals: Vec<String> = e
                    .kind
                    .value_names()
                    .filter(|n| e.uses(n))
                    .map(|n| match lemonteavideo_core::effects::key_spec(n).map(|k| k.kind) {
                        Some(lemonteavideo_core::effects::ValueKind::Color) => format!("{n}={}", e.hex(n)),
                        _ => format!("{n}={}", e.get(n)),
                    })
                    .chain(["own_in", "own_out"].iter().zip(e.own).filter_map(|(k, o)| Some(format!("{k}={}", o?.as_str()))))
                    .collect();
                extra += &format!(" エフェクト #{} {}{} ({})", e.id, e.kind.key(), if e.off { " (止めている)" } else { "" }, vals.join(" "));
            }
            if !c.video_plugins.is_empty() {
                extra += &format!(" 映像のプラグイン {}", plugins_text(&c.video_plugins));
            }
            if !c.audio_plugins.is_empty() {
                extra += &format!(" 音声のプラグイン {}", plugins_text(&c.audio_plugins));
            }
            // 編集拡張: キーフレーム (時刻はタイムラインの時刻で出す。速度・静止画は core と同じ換算)
            for (p, keys) in &c.keyframes {
                let list: Vec<String> = keys
                    .iter()
                    .map(|k| {
                        let it = if k.interp == lemonteavideo_core::Interp::Linear { String::new() } else { format!(" {}", k.interp.key()) };
                        // 色は 0xRRGGBBAA の数のままだと読めないので、書くときと同じ "#RRGGBB" で
                        let v = if p.is_rgba() { lemonteavideo_core::keyframe::rgba_hex(lemonteavideo_core::keyframe::unpack_rgba(k.value)) } else { k.value.to_string() };
                        format!("{:.3}秒={v}{it}", c.timeline_time(k.time).as_f64())
                    })
                    .collect();
                extra += &format!(" キーフレーム {} [{}]", p.key(), list.join(", "));
            }
            // 後ろにクリップが接している末尾のトランジションは使われない (切れ目は次のクリップの頭のもの)
            let next_touches = tr.clips.get(ci + 1).is_some_and(|n| n.start == c.end());
            for (label, x, unused) in [("頭", c.transition_in, false), ("末尾", c.transition_out, next_touches), ("音声頭", c.audio_transition_in, false), ("音声末尾", c.audio_transition_out, next_touches)] {
                if let Some(x) = x {
                    extra += &format!(" {label}:{} {:.2}秒{}", transition_key(x.kind), x.duration.as_f64(), if unused { " (後ろのクリップと接しているので使われない)" } else { "" });
                }
            }
            writeln!(t, "  {} [{} - {}] {}{}{}", c.id, hms(c.start), hms(c.end()), src, if c.gain_db != 0.0 { format!(" {:+.1} dB", c.gain_db) } else { String::new() }, extra)?;
        }
    }
    if !sq.markers.is_empty() {
        writeln!(t, "マーカー:")?;
        for m in sq.markers.iter().filter(|m| in_range(m.time, (m.time + m.duration).max(m.time + Rational::new(1, 1000)))) {
            let mut extra = String::new();
            if m.duration > Rational::ZERO {
                extra += &format!(" 長さ {:.3} 秒", m.duration.as_f64());
            }
            if let Some(c) = &m.color {
                extra += &format!(" 色 {c}");
            }
            if !m.chapter {
                extra += " チャプターにしない";
            }
            if !m.comment.is_empty() {
                extra += &format!(" ({})", m.comment);
            }
            writeln!(t, "  {} {} \"{}\"{extra}", m.id, hms(m.time), m.name)?;
        }
    }
    Ok(t)
}

/// JSON の重ね合わせ (RFC 7396 の merge patch): オブジェクトは項目ごとに重ね、null の項目は消す (既定の値に戻る)、ほかは置き換える
pub fn merge_patch(base: &mut Value, patch: &Value) {
    match (base, patch) {
        (Value::Object(b), Value::Object(p)) => {
            for (k, v) in p {
                if v.is_null() {
                    b.remove(k);
                } else {
                    merge_patch(b.entry(k.clone()).or_insert(Value::Null), v);
                }
            }
        }
        (b, p) => *b = p.clone(),
    }
}

/// 文字の書式 (JSON) の要素 (parts) の "find" を ranges に直す: `text` の中の、その文字のあるところすべて
fn resolve_parts(style: &mut Value, text: &str) -> Result<()> {
    let Some(parts) = style.get_mut("parts").and_then(Value::as_array_mut) else { return Ok(()) };
    for p in parts.iter_mut().filter_map(Value::as_object_mut) {
        let Some(find) = p.remove("find") else { continue };
        let words = match &find {
            Value::Array(a) => a.iter().map(Value::as_str).collect::<Option<Vec<_>>>(),
            v => v.as_str().map(|s| vec![s]),
        };
        let words = words.filter(|w| !w.is_empty() && w.iter().all(|s| !s.is_empty())).context("要素 (parts) の find は \"文字\" か [\"文字\", ..] にしてください")?;
        let mut ranges = p.get("ranges").and_then(Value::as_array).cloned().unwrap_or_default();
        for w in words {
            let mut hits = text.match_indices(w).peekable();
            if hits.peek().is_none() {
                bail!("文字の中に「{w}」がありません: {text}");
            }
            for (at, _) in hits {
                let start = text[..at].chars().count();
                ranges.push(vec![start, start + w.chars().count()].into());
            }
        }
        p.insert("ranges".into(), ranges.into());
    }
    Ok(())
}

/// 文字の要素の "find" (`resolve_parts`) を使っているか
fn wants_find(style: &Value) -> bool {
    style["parts"].as_array().is_some_and(|v| v.iter().any(|p| p.get("find").is_some()))
}

fn find_clip<'a>(p: &'a Project, c: &Value) -> Result<(&'a lemonteavideo_core::Track, &'a lemonteavideo_core::Clip)> {
    let sid = s(c, "timeline_id")?;
    let cid = s(c, "clip_id")?;
    let sq = p.sequence(sid).with_context(|| format!("タイムライン・グループ {sid} がありません"))?;
    let (ti, ci) = sq.find_clip(cid).with_context(|| format!("クリップ {cid} がありません"))?;
    Ok((&sq.tracks[ti], &sq.tracks[ti].clips[ci]))
}

/// MCP だけの書き方を core のコマンドに直す (今のプロジェクト `p` の値を使う)。
/// - patch_clip_color: 色補正の書いた項目だけを変える (今の color に重ねて set_clip_color にする)
/// - patch_clip_text: 文字の書式の書いた項目だけを変える (今の style に重ねて set_clip_text にする)
/// - add_clip・set_clip_text・patch_clip_text の文字の要素 (style.parts) の "find": その文字のあるところの ranges に直す
/// - relink_media: ファイルを調べて、情報・指紋・プロキシを付ける。前と中身の違うファイルは、"allow_different": true のときだけ
/// - set_clip_plugins・set_track_plugins・set_timeline_plugins (とタイムラインの設定の audio_plugins) の "state": "keep": 今のエフェクト (同じ ID の同じ順番のもの) の状態を保つ
pub fn resolve_op(p: &Project, c: &Value) -> Result<Value> {
    let mut c = c.clone();
    match c.get("op").and_then(Value::as_str) {
        Some("patch_clip_color") => {
            let (_, clip) = find_clip(p, &c)?;
            let patch = c.get("color").filter(|v| v.is_object()).context("patch_clip_color の color は変える項目のオブジェクトにしてください (外すなら set_clip_color で null)")?.clone();
            let mut color = serde_json::to_value(clip.color.clone().unwrap_or_default())?;
            merge_patch(&mut color, &patch);
            c["op"] = "set_clip_color".into();
            c["color"] = color;
        }
        Some("patch_clip_text") => {
            let (_, clip) = find_clip(p, &c)?;
            let ClipSource::Text { style, text: old } = &clip.source else { bail!("クリップ {} は文字のクリップではありません", clip.id) };
            if let Some(mut patch) = c.get("style").filter(|v| !v.is_null()).cloned() {
                let text = c.get("text").and_then(Value::as_str).unwrap_or(old);
                resolve_parts(&mut patch, text)?;
                // 書かなかった要素は、文字も変えるなら範囲を新しい文字に合わせてずらす
                let style = lemonteavideo_core::TextStyle { parts: lemonteavideo_core::text_parts::follow(&style.parts, old, text), ..style.clone() };
                let mut st = serde_json::to_value(style)?;
                merge_patch(&mut st, &patch);
                c["style"] = st;
            }
            c["op"] = "set_clip_text".into();
        }
        Some("set_clip_text") if wants_find(&c["style"]) => {
            let (_, clip) = find_clip(p, &c)?;
            let ClipSource::Text { text: old, .. } = &clip.source else { bail!("クリップ {} は文字のクリップではありません", clip.id) };
            let text = c.get("text").and_then(Value::as_str).unwrap_or(old).to_string();
            resolve_parts(&mut c["style"], &text)?;
        }
        Some("add_clip") if wants_find(&c["source"]["style"]) => {
            let text = c["source"]["text"].as_str().unwrap_or("").to_string();
            resolve_parts(&mut c["source"]["style"], &text)?;
        }
        Some("relink_media") => {
            let id = s(&c, "media_id")?;
            let m = p.media(id).with_context(|| format!("素材 {id} がありません"))?;
            let ff = lemonteavideo_media::ffmpeg_exe::find();
            let file = lemonteavideo_plugin::import::prepare_for(m, Path::new(s(&c, "path")?), &ff, &|f: &Path| lemonteavideo_media::probe::readable(f)).map_err(|e| anyhow!("{e}"))?;
            let checked = lemonteavideo_media::relink::check(m, &file).map_err(|e| anyhow!("{e}"))?;
            if !checked.matches() && !opt_bool(&c, "allow_different") {
                let d = if checked.differences.is_empty() { "長さ・映像の大きさ・音声の数などは同じ".into() } else { checked.differences.join("、") };
                bail!("{} は、素材 {id} の前のファイルと中身が違います ({d})。それでも使うなら allow_different: true を付けてください", file.display());
            }
            c = serde_json::to_value(lemonteavideo_media::relink::command(m, &checked))?;
        }
        Some("set_plugin_keyframes" | "patch_plugin_keyframes") => {
            // プラグインの一覧で、キーフレームを打てない値を断る (一覧にないプラグインは確かめられないので通す)
            let index = c.get("index").and_then(Value::as_u64).context("index (0 からの番号) を指定してください")? as usize;
            let key = s(&c, "key")?.to_string();
            let sid = s(&c, "timeline_id")?;
            let whole = c.get("whole_timeline").and_then(Value::as_bool).unwrap_or(false);
            let list = match (c.get("clip_id").and_then(Value::as_str), c.get("track_id").and_then(Value::as_str), whole) {
                (Some(_), None, false) => {
                    let (_, clip) = find_clip(p, &c)?;
                    if c.get("audio").and_then(Value::as_bool).unwrap_or(false) { clip.audio_plugins.clone() } else { clip.video_plugins.clone() }
                }
                (None, Some(tid), false) => p.sequence(sid).and_then(|q| q.track(tid)).with_context(|| format!("トラック {tid} がありません"))?.audio_plugins.clone(),
                (None, None, true) => p.sequence(sid).with_context(|| format!("タイムライン {sid} がありません"))?.settings.audio_plugins.clone(),
                _ => bail!("clip_id・track_id・whole_timeline のどれか 1 つを書いてください"),
            };
            let e = list.get(index).with_context(|| format!("{index} 番目のプラグインはありません ({} 個)", list.len()))?;
            if let Some(info) = lemonteavideo_plugin::registry::find(&e.id) {
                let x = info.params.iter().find(|x| x.key == key).with_context(|| format!("プラグイン {} に値 {key} はありません", info.name))?;
                if !matches!(x.kind, lemonteavideo_plugin::ParamKind::Float | lemonteavideo_plugin::ParamKind::Int) {
                    bail!("{} の「{}」はキーフレームを打てません (段階のある値・文字の値)", info.name, x.name);
                }
                if !x.animates {
                    bail!("{} の「{}」はキーフレームを打てません (プラグインが自動化に対応していない値)", info.name, x.name);
                }
            }
        }
        Some(op @ ("set_clip_plugins" | "set_track_plugins" | "set_timeline_plugins")) => {
            if wants_keep(&c["effects"]) {
                let current: Vec<lemonteavideo_core::PluginEffect> = if op == "set_track_plugins" {
                    let sid = s(&c, "timeline_id")?;
                    let tid = s(&c, "track_id")?;
                    p.sequence(sid).and_then(|q| q.track(tid)).with_context(|| format!("トラック {tid} がありません"))?.audio_plugins.clone()
                } else if op == "set_timeline_plugins" {
                    timeline_plugins(p, &c)?
                } else {
                    let (_, clip) = find_clip(p, &c)?;
                    if c.get("audio").and_then(Value::as_bool).unwrap_or(false) { clip.audio_plugins.clone() } else { clip.video_plugins.clone() }
                };
                keep_states(&mut c["effects"], &current)?;
            }
        }
        // get_timeline の「設定」をそのまま直して送ったとき: タイムライン全体のエフェクトの "state": "keep" は今の状態にする
        Some("set_timeline_settings" | "patch_timeline_settings") => {
            if wants_keep(&c["settings"]["audio_plugins"]) {
                let current = timeline_plugins(p, &c)?;
                keep_states(&mut c["settings"]["audio_plugins"], &current)?;
            }
        }
        _ => {}
    }
    Ok(c)
}

/// エフェクトの列 (JSON) に "state": "keep" があるか
fn wants_keep(effects: &Value) -> bool {
    effects.as_array().is_some_and(|v| v.iter().any(|e| e.get("state").and_then(Value::as_str) == Some(KEEP_STATE)))
}

/// コマンドの timeline_id のタイムライン全体の音声のエフェクトの今の列
fn timeline_plugins(p: &Project, c: &Value) -> Result<Vec<lemonteavideo_core::PluginEffect>> {
    let sid = s(c, "timeline_id")?;
    Ok(p.sequence(sid).with_context(|| format!("タイムライン {sid} がありません"))?.settings.audio_plugins.clone())
}

/// エフェクトの列 (JSON) の "state": "keep" を、今の列 `current` の同じ ID の同じ順番のエフェクトの状態にする
fn keep_states(effects: &mut Value, current: &[lemonteavideo_core::PluginEffect]) -> Result<()> {
    let mut seen: std::collections::HashMap<String, usize> = Default::default();
    for e in effects.as_array_mut().into_iter().flatten() {
        let id = e.get("id").and_then(Value::as_str).unwrap_or("").to_string();
        let n = seen.entry(id.clone()).or_default();
        let cur = current.iter().filter(|x| x.id == id).nth(*n);
        *n += 1;
        if e.get("state").and_then(Value::as_str) == Some(KEEP_STATE) {
            match cur.and_then(|x| x.state.clone()) {
                Some(st) => e["state"] = st.into(),
                None => bail!("プラグイン {id} の今の状態がないので \"state\": \"keep\" は使えません (state を省いてください)"),
            }
        }
    }
    Ok(())
}

/// 編集コマンドの配列を、1 回の取り消しで戻せる 1 つの操作として適用する（1 つでも失敗したら何も変えない）
pub fn edit(editor: &mut Editor, a: &Value) -> Result<String> {
    let parsed = parse_edit(&editor.project, a)?;
    let before = editor.project.clone();
    let mark = editor.undo_mark();
    let mut r = editor.apply_batch(parsed.clone()).map_err(|e| e.to_string());
    if r.is_ok() && !parsed.is_empty() {
        if let Some(e) = refused(&before, &editor.project) {
            editor.rollback();
            r = Err(e);
        }
    }
    let mut out = edit_result(&editor.project, &parsed, r)?;
    // 曲を替えたら、スライサーの映像のグループも、新しい曲に合わせる
    for id in parsed.iter().filter_map(|c| if let Command::RelinkMedia { media_id, .. } = c { Some(media_id) } else { None }) {
        if editor.project.song_film(id).is_some() {
            match song_film(editor, id) {
                Ok(Some(g)) => write!(out, "\n{id} のスライサーの映像のグループ {g} も、新しい曲に合わせました")?,
                Ok(None) => {}
                Err(e) => write!(out, "\n{id} のスライサーの映像は、合わせられませんでした: {e}")?,
            }
        }
    }
    editor.join_undo(mark);
    Ok(out)
}

/// `edit` の commands を、編集コマンドとして読む
pub fn parse_edit(project: &Project, a: &Value) -> Result<Vec<Command>> {
    let cmds = a.get("commands").and_then(Value::as_array).context("commands (配列) を指定してください")?;
    // MCP だけの書き方 (patch_clip_color など) は、それより前のコマンドを当てた後の値に重ねる
    let needs = |c: &Value| matches!(c.get("op").and_then(Value::as_str), Some("patch_clip_color" | "patch_clip_text" | "set_clip_text" | "set_clip_plugins" | "set_track_plugins" | "set_timeline_plugins" | "set_plugin_keyframes" | "patch_plugin_keyframes" | "set_timeline_settings" | "patch_timeline_settings"));
    let later_needs = |i: usize| cmds.iter().skip(i + 1).any(needs);
    // 写しは最初から作る (途中から作ると、それより前のコマンドが入らない)
    let mut scratch: Option<Project> = later_needs(0).then(|| project.clone());
    let mut parsed: Vec<Command> = Vec::with_capacity(cmds.len());
    for (i, c) in cmds.iter().enumerate() {
        let base = scratch.as_ref().unwrap_or(project);
        let c = resolve_op(base, c).map_err(|e| anyhow!("コマンド {} を解釈できません: {e}\n{c}", i + 1))?;
        let cmd: Command = serde_json::from_value(c.clone()).map_err(|e| anyhow!("コマンド {} を解釈できません: {e}\n{c}", i + 1))?;
        if let Some(s) = scratch.as_mut().filter(|_| later_needs(i)) {
            // 後ろのコマンドのための写し (失敗は下の apply_batch で知らせる)
            let _ = lemonteavideo_core::command::apply(s, &cmd);
        }
        parsed.push(cmd);
    }
    Ok(parsed)
}

/// `parse_edit` のコマンドを適用した結果の答え。失敗していれば、`project` は適用する前の (変わっていない) もの
pub fn edit_result(project: &Project, parsed: &[Command], r: std::result::Result<Vec<lemonteavideo_core::command::Outcome>, String>) -> Result<String> {
    match r {
        Ok(outs) => {
            let mut out = String::new();
            for (i, r) in outs.iter().enumerate() {
                if r.created.is_empty() {
                    writeln!(out, "{}: OK", i + 1)?;
                } else {
                    writeln!(out, "{}: OK 作成 {}", i + 1, r.created.join(", "))?;
                }
            }
            out += crate::animation::edited_notes(project, parsed, &outs).trim_start();
            Ok(out)
        }
        Err(e) => {
            // どのコマンドで失敗したかを調べる（プロジェクトは変わっていない）
            let mut p = project.clone();
            match parsed.iter().position(|c| lemonteavideo_core::command::apply(&mut p, c).is_err()) {
                Some(i) => bail!("コマンド {} が失敗したため、この呼び出しの変更はすべて取り消しました: {e}", i + 1),
                // コマンドとしては正しいが、画面の決まり (書き出し中など) で断ったもの
                None => bail!("この呼び出しの変更はすべて取り消しました: {e}"),
            }
        }
    }
}

pub fn get_transcript(p: &Project, a: &Value) -> Result<String> {
    let (from, to) = (opt_time(a, "from")?, opt_time(a, "to")?);
    let id = s(a, "timeline_id")?;
    let sq = p.sequence(id).with_context(|| format!("タイムライン・グループ {id} がありません"))?;
    let include_hidden = opt_bool(a, "include_hidden");
    let segs = transcript::placed_segments(p, sq, &Filter { transcript_ids: vec![], include_hidden });
    let q = opt_s(a, "query").unwrap_or("");
    let limit = a.get("limit").and_then(Value::as_u64).unwrap_or(400) as usize;
    // 素材 → アングル名
    let angle_name = |media_id: &str| -> String {
        p.sequences.iter().flat_map(|x| x.angles()).find(|an| an.media_id == media_id).map(|an| an.name.clone()).unwrap_or_else(|| media_id.to_string())
    };
    let hits: Vec<_> = segs
        .iter()
        .filter(|g| from.is_none_or(|f| g.end > f) && to.is_none_or(|t| g.start < t))
        .filter(|g| q.is_empty() || transcript::matches(&g.text, q))
        .collect();
    if hits.is_empty() {
        return Ok(if p.transcripts.is_empty() { "文字起こしがありません。transcribe で作成してください".into() } else { "該当する行はありません".into() });
    }
    let mut t = String::new();
    for g in hits.iter().take(limit) {
        writeln!(t, "[{}-{}] {}#{} ({}) {}", hms(g.start), hms(g.end), g.transcript_id, g.index, angle_name(&g.media_id), g.text)?;
    }
    if hits.len() > limit {
        writeln!(t, "…ほか {} 行 (from/to か limit で続きを取得)", hits.len() - limit)?;
    }
    Ok(t)
}

pub fn export_chapters(p: &Project, a: &Value) -> Result<String> {
    let id = s(a, "timeline_id")?;
    let seq = p.sequence(id).with_context(|| format!("タイムライン・グループ {id} がありません"))?;
    let dur = p.sequence_duration(seq);
    use lemonteavideo_core::chapters::MarkerFormat;
    let f = match opt_s(a, "format") {
        Some("ffmetadata") => MarkerFormat::Ffmetadata,
        Some("matroska_xml") => MarkerFormat::MatroskaXml,
        Some("text") => MarkerFormat::Text,
        Some("csv") => MarkerFormat::Csv,
        _ => MarkerFormat::Description,
    };
    let e = f.export(&seq.markers, dur, &seq.name, seq.settings.frame_rate, seq.settings.drop_frame());
    let mut t = e.text;
    for w in e.warnings {
        t += &format!("\n警告: {w}");
    }
    Ok(t)
}

pub fn export_subtitles(p: &Project, a: &Value) -> Result<String> {
    let id = s(a, "timeline_id")?;
    let sq = p.sequence(id).with_context(|| format!("タイムライン・グループ {id} がありません"))?;
    let ids = a.get("transcript_ids").and_then(Value::as_array).map(|v| v.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default();
    let segs = transcript::placed_segments(p, sq, &Filter { transcript_ids: ids, include_hidden: false });
    let text = match opt_s(a, "format").unwrap_or("srt") {
        "vtt" => transcript::to_vtt(&segs),
        "text" => transcript::to_text(&segs),
        _ => transcript::to_srt(&segs),
    };
    let out = export_target(p, a)?;
    std::fs::write(&out, text)?;
    Ok(format!("{} 行を書き出しました: {}", segs.len(), out.display()))
}

/// 文字起こしする音声: 素材・音声ストリーム・素材の中の範囲・同期位置 (マルチカメラの時刻 - 素材の時刻)
#[derive(Debug, PartialEq)]
pub struct TranscribeTarget {
    pub media_id: String,
    pub stream_index: Option<u32>,
    pub src_from: f64,
    pub src_to: f64,
    pub shift: f64,
}

/// 文字起こしの対象を決める。アングルならアングルの音声ストリーム (set_angle_audio の stream_index。GUI の文字起こしと同じ) と、
/// from の区間の同期位置 (set_angle_offset_at で合わせ直した区間)。stream_index を指定すればそれを使う
pub fn transcribe_target(p: &Project, a: &Value) -> Result<TranscribeTarget> {
    let (from, to) = (opt_time(a, "from")?, opt_time(a, "to")?);
    let stream_arg = a.get("stream_index").and_then(Value::as_u64).map(|s| s as u32);
    let (media_id, stream_index, shift) = match (opt_s(a, "angle_id"), opt_s(a, "media_id")) {
        (Some(an), _) => {
            let (m, st, off) = p.angle_audio_source(an, from).with_context(|| format!("アングル {an} がありません"))?;
            (m, stream_arg.or(st), off.as_f64())
        }
        (None, Some(m)) => (m.to_string(), stream_arg, 0.0),
        _ => bail!("angle_id か media_id を指定してください"),
    };
    let m = p.media(&media_id).with_context(|| format!("素材 {media_id} がありません"))?;
    if let (Some(s), Some(i)) = (stream_index, m.info.as_ref()) {
        if !i.audio.iter().any(|x| x.stream_index == s) {
            bail!("素材 {media_id} に音声ストリーム #{s} はありません (project_summary で番号を確かめてください)");
        }
    }
    let dur = m.info.as_ref().map(|i| i.duration.as_f64()).unwrap_or(f64::MAX);
    let src_from = (from.map(|f| f.as_f64()).unwrap_or(shift) - shift).max(0.0);
    let src_to = to.map(|t| t.as_f64() - shift).unwrap_or(dur).min(dur);
    Ok(TranscribeTarget { media_id, stream_index, src_from, src_to, shift })
}

/// 文字起こしを実行して、プロジェクトに足すコマンドを作る（時間がかかる。プロジェクトは変えない）
pub fn transcribe_command(p: &Project, a: &Value) -> Result<(Command, String)> {
    let TranscribeTarget { media_id, stream_index, src_from, src_to, .. } = transcribe_target(p, a)?;
    let m = p.media(&media_id).with_context(|| format!("素材 {media_id} がありません"))?;
    if src_to - src_from < 0.5 {
        bail!("範囲にこの素材の収録がありません (素材内 {src_from:.1}〜{src_to:.1} 秒)");
    }
    // 既定はプロキシから、from_original なら元素材から（どちらもなければ断る）
    let path = lemonteavideo_media::proxy::audio_source(m, stream_index, opt_bool(a, "from_original"), |x| Path::new(x).exists());
    if !path.exists() {
        bail!("素材ファイルがありません: {}", m.path);
    }
    let model = lemonteavideo_transcribe::find_default_model()
        .context("文字起こしモデルがありません。利用者に `lemonteavideo-cli models --download` (約 1.6GB) の実行を依頼するか、プレイヤーの文字起こしパネルからダウンロードしてもらってください")?;
    let engine = lemonteavideo_transcribe::Transcriber::load(&model, true).or_else(|_| lemonteavideo_transcribe::Transcriber::load(&model, false))?;
    let lang = opt_s(a, "language").unwrap_or("ja");
    let opts = lemonteavideo_transcribe::Options {
        language: if lang == "auto" { None } else { Some(lang.to_string()) },
        initial_prompt: opt_s(a, "prompt").map(str::to_string),
        vad_threshold: if opt_bool(a, "include_singing") { 0.0 } else { 0.5 },
        ..Default::default()
    };
    let t0 = std::time::Instant::now();
    let out = engine.transcribe_file(&path, stream_index.map(|s| s as usize), src_from, src_to, &opts, &mut |_: f64, _: f64, _: &[lemonteavideo_transcribe::Segment]| true)?;
    let n = out.segments.len();
    let segments = out
        .segments
        .iter()
        .map(|g| TranscriptSegment { start: Rational::from_seconds_f64(g.start, 100), end: Rational::from_seconds_f64(g.end, 100), text: g.text.clone(), hidden: false })
        .collect();
    let cmd = Command::AddTranscript {
        media_id,
        stream_index,
        range_start: Rational::from_seconds_f64(src_from, 1000),
        range_end: Rational::from_seconds_f64(src_to, 1000),
        language: out.language,
        model: engine.model_name.clone(),
        segments,
    };
    Ok((cmd, format!("{n} 行を文字起こししました ({:.1} 秒)", t0.elapsed().as_secs_f64())))
}

/// 書き出しの大きさ (GUI・CLI の書き出しと同じ `presets::parse_size`)
pub fn export_size(pr: &lemonteavideo_render::presets::Preset, size: Option<&str>, seq_size: (u32, u32)) -> Result<Option<(u32, u32)>> {
    lemonteavideo_render::presets::parse_size(Some(pr), size, seq_size).map_err(|e| anyhow::anyhow!("size: {e}"))
}

/// 書き出しのエンコーダーの引数 (音声は GUI・CLI の書き出しと同じ既定: legacy は CoreAudio AAC が使えればそちら)
pub fn export_encoder_args(pr: &lemonteavideo_render::presets::Preset) -> Vec<String> {
    use lemonteavideo_render::presets;
    match presets::audio_options(pr).first() {
        Some((_, ac, extra)) => presets::build_with(pr, presets::Backend::Nvenc, None, Some(*ac), extra),
        None => presets::build(pr, None, None),
    }
}

pub fn export_video(p: &Project, a: &Value) -> Result<String> {
    let (from, duration) = (opt_time(a, "from")?, opt_time(a, "duration")?);
    let preset = opt_s(a, "preset").unwrap_or("master");
    let pr = lemonteavideo_render::presets::find(preset).with_context(|| format!("プリセット {preset} がありません (master / legacy / web / draft / wav)"))?;
    // 形式 (画面の「種類」)
    let master = opt_s(a, "format").filter(|_| preset == "master").map(lemonteavideo_media::master::Master::by_id).transpose().map_err(|e| anyhow::anyhow!("format: {e}"))?;
    let pr = opt_s(a, "format").filter(|_| master.is_none()).map_or(Ok(pr), |f| lemonteavideo_render::presets::variant_by_name(pr, f)).map_err(|e| anyhow::anyhow!("format: {e}"))?;
    use lemonteavideo_media::master::Alpha;
    let alpha = opt_s(a, "alpha").map_or(Ok(Alpha::Black), Alpha::by_id).map_err(|e| anyhow::anyhow!("alpha: {e}"))?;
    if alpha != Alpha::Black && preset != "master" {
        bail!("alpha は preset master だけで使えます");
    }
    let mut encoder_args = export_encoder_args(pr);
    // 音声の PCM の深度 (master・wav。画面の「音声」と同じ選択肢)
    if let Some(ac) = opt_s(a, "audio_codec") {
        let opts = lemonteavideo_render::presets::audio_options(pr);
        let (_, c, extra) = opts.iter().find(|o| o.1 == ac).copied().with_context(|| {
            format!("audio_codec {ac} はプリセット {preset} では選べません ({})", opts.iter().map(|o| o.1).collect::<Vec<_>>().join(" / "))
        })?;
        encoder_args = lemonteavideo_render::presets::build_with(pr, lemonteavideo_render::presets::Backend::Nvenc, None, Some(c), extra);
    }
    if let Some(m) = master {
        encoder_args = m.apply(&encoder_args, alpha == Alpha::Inside);
    }
    let audio_only = lemonteavideo_render::presets::is_audio_only(pr);
    // 音声なし (画面の「音声なし」と同じ)
    if opt_bool(a, "no_audio") {
        if audio_only {
            bail!("no_audio は音声だけのプリセット ({preset}) では使えません");
        }
        lemonteavideo_render::presets::drop_audio(&mut encoder_args);
    }
    // マルチパス (画面の「マルチパス」と同じ)
    if opt_bool(a, "multipass") {
        if let Some(why) = lemonteavideo_media::passes::fit(&encoder_args).why_not() {
            bail!("multipass: {why}");
        }
        lemonteavideo_media::passes::add(&mut encoder_args);
    }
    let seq_id = s(a, "timeline_id")?;
    let seq_size = p.sequence(seq_id).map(|s| (s.settings.width, s.settings.height)).with_context(|| format!("タイムライン・グループ {seq_id} がありません"))?;
    let size = export_size(pr, opt_s(a, "size"), seq_size)?;
    let range = match (from, duration) {
        (None, None) => None,
        (f, d) => {
            let f = f.map(|x| x.as_f64()).unwrap_or(0.0);
            Some((f, f + d.map(|x| x.as_f64()).unwrap_or(f64::MAX / 4.0)))
        }
    };
    // フレームレート (タイムラインより高い値は断る)
    let seq_fps = p.sequence(seq_id).unwrap().settings.frame_rate;
    let frame_rate = opt_s(a, "frame_rate").map_or(Ok(None), |f| lemonteavideo_render::parse_out_frame_rate(f, seq_fps));
    let frame_rate = frame_rate.and_then(|r| lemonteavideo_render::finish::limit_rate(Some(pr), r, seq_fps)).map_err(|e| anyhow::anyhow!("frame_rate: {e}"))?;
    let chroma = match opt_s(a, "chroma") {
        Some("444") => Some(lemonteavideo_core::Chroma::Yuv444),
        Some("422") => Some(lemonteavideo_core::Chroma::Yuv422),
        Some("420") => Some(lemonteavideo_core::Chroma::Yuv420),
        _ => None,
    };
    let bit_depth = a.get("bit_depth").and_then(Value::as_u64).and_then(|b| lemonteavideo_core::BitDepth::from_bits(b as u32));
    let (chroma, bit_depth) = lemonteavideo_render::finish::default_color(Some(pr), chroma, bit_depth);
    let output = export_target(p, a)?;
    if alpha.is_matte() {
        // 一緒に作るアルファマットも、黙って上書きしない
        check_target(p, &io::alpha_matte_path(&output), opt_bool(a, "overwrite"))?;
    }
    let spec = lemonteavideo_render::ExportSpec {
        timeline_id: seq_id.to_string(),
        output: output.clone(),
        ffmpeg: lemonteavideo_media::builder::find_ffmpeg(),
        encoder_args,
        range,
        size,
        use_proxy: opt_bool(a, "use_proxy"),
        // 動画の素材を何で読むか (既定は auto。書き出し画面と同じ。8K の素材が多いと GPU のデコーダーが
        // GPU のメモリを使い切って遅くなるため、auto は VRAM の空きで素材ごとに GPU と CPU に振り分ける)
        decode: match opt_s(a, "decode") {
            None => lemonteavideo_media::vram::DecodeMode::Auto,
            Some(d) => lemonteavideo_media::vram::DecodeMode::parse(d).with_context(|| format!("decode は cpu / auto / gpu のどれかです: {d}"))?,
        },
        cancel: None,
        chapters: a.get("chapters").and_then(Value::as_bool).unwrap_or(true),
        chroma,
        bit_depth,
        // GPU で合成する（使えなければ CPU）。画面とは別に装置を作る
        // (音声だけの書き出しは合成しないので装置を作らない)
        gpu: if opt_bool(a, "cpu_compose") || audio_only { None } else { lemonteavideo_render::gpu::Gpu::headless().ok() },
        frame_rate,
        sdr: pr.id == "legacy",
        alpha,
    };
    let t0 = std::time::Instant::now();
    let r = lemonteavideo_render::export(p, &spec, |_| {})?;
    Ok(r.summary(&output, t0.elapsed().as_secs_f64()))
}

/// アニメーション・タイムラインを、ブラウザーで見られるページのフォルダに書き出す
pub fn export_html(p: &Project, a: &Value) -> Result<String> {
    use lemonteavideo_core::animation::AnimationKind;
    use lemonteavideo_render::html::{HtmlSpec, HtmlTarget, export_html, is_ours, merge_settings};
    let target = match (opt_s(a, "animation_id"), opt_s(a, "timeline_id")) {
        (Some(id), None) => {
            let an = p.animation(id).with_context(|| format!("アニメーション {id} がありません"))?;
            if an.kind != AnimationKind::Animation {
                bail!("{id} は自作のトランジションか文字の出し方なので、それだけでは書き出せません。クリップに付けて、timeline_id で書き出してください");
            }
            HtmlTarget::Animation(id.into())
        }
        (None, Some(id)) => {
            p.sequence(id).with_context(|| format!("タイムライン・グループ {id} がありません"))?;
            HtmlTarget::Timeline(id.into())
        }
        _ => bail!("animation_id か timeline_id のどちらか 1 つを指定してください"),
    };
    let dir = PathBuf::from(s(a, "output")?);
    if !dir.is_absolute() {
        bail!("{} は絶対パスで指定してください", dir.display());
    }
    if dir.is_file() {
        bail!("{} はファイルです。output にはフォルダを指定してください", dir.display());
    }
    if is_ours(&dir) && !opt_bool(a, "overwrite") {
        bail!("{} には、前に書き出したページがあります。別のフォルダにするか、置き換えてよければ overwrite=true を指定してください", dir.display());
    }
    let base = p.html.as_deref().cloned().unwrap_or_else(lemonteavideo_core::html::HtmlSettings::fresh);
    let set = a.get("settings").map_or(Ok(base.clone()), |c| merge_settings(p, &base, c))?;
    let mut spec = HtmlSpec::new(target, dir.clone(), lemonteavideo_media::builder::find_ffmpeg(), set);
    spec.use_proxy = opt_bool(a, "use_proxy");
    if matches!(spec.target, HtmlTarget::Timeline(_)) {
        spec.gpu = lemonteavideo_render::gpu::Gpu::headless().ok();
    }
    let t0 = std::time::Instant::now();
    let r = export_html(p, &spec, &mut |_, _| {})?;
    Ok(r.summary(&dir, t0.elapsed().as_secs_f64()))
}

/// シーケンスの時刻 t の 1 フレームを合成して PNG にする（プレビューと同じ合成）
pub fn render_frame(p: Project, seq_id: &str, t: f64, width: u32, use_proxy: bool) -> Result<(Vec<u8>, u32, u32)> {
    let sq = p.sequence(seq_id).with_context(|| format!("タイムライン・グループ {seq_id} がありません"))?;
    let (sw, sh) = (sq.settings.width.max(1), sq.settings.height.max(1));
    let w = width.clamp(64, sw.max(64)) & !1;
    let h = ((w as u64 * sh as u64 / sw as u64) as u32).max(2) & !1;
    // どの GPU で読むか・内蔵 GPU の決まりを、最初に読む前に決める (画面がないので、ほかに知らせる所がない)
    static GPU: std::sync::Once = std::sync::Once::new();
    GPU.call_once(lemonteavideo_render::gpu::Gpu::note_integrated);
    let arc = std::sync::Arc::new(p);
    let mut r = lemonteavideo_playback::timeline::PreviewRenderer::new();
    r.request(&arc, 1, seq_id, t, w, h, use_proxy);
    let t0 = std::time::Instant::now();
    let f = loop {
        if let Some(f) = r.latest().filter(|f| f.revision == 1 && f.t == t) {
            break f;
        }
        if let Some(e) = r.error() {
            bail!("合成できません: {e}");
        }
        if t0.elapsed().as_secs() > 90 {
            bail!("合成が 90 秒で終わりませんでした");
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    let mut png_bytes = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut png_bytes, f.w, f.h);
        // 何も置いていない所はプレビュー・書き出しと同じ黒にする（透明のまま渡すと、見る側で白くなることがある）
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        let mut wr = enc.write_header()?;
        wr.write_image_data(&f.rgba.as_chunks::<4>().0.iter().flat_map(|c| [c[0], c[1], c[2]]).collect::<Vec<u8>>())?;
    }
    Ok((png_bytes, f.w, f.h))
}

/// Base64（MCP で画像を返すため）
pub fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        s.push(T[(n >> 18) as usize & 63] as char);
        s.push(T[(n >> 12) as usize & 63] as char);
        s.push(if c.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        s.push(if c.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use lemonteavideo_core::*;
    use serde_json::json;

    fn commands(e: &mut Editor, c: Value) -> Result<String> {
        edit(e, &json!({"commands": c}))
    }

    /// 項目の省略・null・極端な値・負の時刻で落ちたり、黙って違う結果になったりしない
    #[test]
    fn odd_values_from_ai() {
        let mut e = Editor::new(Project::new("t", SequenceSettings::default()));
        for p in ["C:/x/a.mp4", "C:/x/b.mp4"] {
            e.apply(Command::AddMedia { path: p.into(), info: Some(info()), proxy: None, fingerprint: None }).unwrap();
        }
        commands(&mut e, json!([{"op": "create_multicam", "name": "mc", "angles": [{"media_id": "m1"}, {"media_id": "m2"}]}])).unwrap();
        commands(&mut e, json!([{"op": "create_timeline", "name": "T"}])).unwrap();
        let tl = e.project.sequences.iter().find(|s| s.kind == SequenceKind::Timeline).unwrap().id.clone();

        // null で自動に戻る。書かなければ変わらない
        let mut st = e.project.sequence(&tl).unwrap().settings.clone();
        st.hdr_mastering = Some(HdrMastering::auto(1000.0));
        e.apply(Command::SetTimelineSettings { timeline_id: tl.clone(), settings: st, adjust: Default::default() }).unwrap();
        commands(&mut e, json!([{"op": "patch_timeline_settings", "timeline_id": tl, "settings": {"width": 1920}}])).unwrap();
        assert!(e.project.sequence(&tl).unwrap().settings.hdr_mastering.is_some());
        commands(&mut e, json!([{"op": "patch_timeline_settings", "timeline_id": tl, "settings": {"hdr_mastering": null}}])).unwrap();
        assert!(e.project.sequence(&tl).unwrap().settings.hdr_mastering.is_none());

        // 大きすぎる時刻は、何も変えずに断る
        let before = e.project.clone();
        for t in [json!(9300000000000000i64), json!("9223372036854775807"), json!("20000000")] {
            let r = commands(&mut e, json!([{"op": "add_marker", "timeline_id": tl, "time": t, "name": "x"}]));
            assert!(r.is_err(), "{r:?}");
            assert_eq!(e.project.sequence(&tl), before.sequence(&tl));
        }
        assert!(opt_time(&json!({"t": 1e12}), "t").is_err());
        assert_eq!(opt_time(&json!({"t": "-0:00:02.000"}), "t").unwrap(), Some(r(-2)));
        get_timeline(&e.project, &json!({"timeline_id": tl})).unwrap();
    }

    /// 本物の音声編集の exe で: 動画を切り分けた曲を作って、動画編集の素材にして、絵と音を書き出す。
    /// `LEMONTEAVIDEO_DAW` に音声編集の exe、`LTV_E2E_FILM` に音の入った動画、`LTV_E2E_OUT` に絵を置くフォルダ
    #[test]
    #[ignore]
    fn a_sliced_song_comes_in_with_its_pictures() {
        use lemonteavideo_sound::ai::{Work, call, finish};
        let var = |k: &str| std::env::var_os(k).map(PathBuf::from);
        let (Some(video), Some(out)) = (var("LTV_E2E_FILM"), var("LTV_E2E_OUT")) else { return };
        let bank = lemonteavideo_sound::bank::Bank::new(48000, Default::default(), None);
        let mut song = lemonteavideo_song::Editor::new(lemonteavideo_song::Song::default());
        let mut go = |tool: &str, a: Value| match call(&mut song, &bank, None, tool, &a) {
            Work::Now(r) => r.unwrap(),
            Work::Later(f) => f(&Default::default()).and_then(|r| finish(&mut song, r)).unwrap(),
        };
        println!("{}", go("slice_media", json!({"path": video, "how": "onsets", "name": "声"})));
        go("write_notes", json!({"track_id": "t2", "bar": 1, "notes": "C2:0.5 C2:0.5 C#2:1 F2:1 F#2:1"}));
        println!("{}", go("slice_media", json!({"path": video, "from": 0.54, "to": 0.66, "melody": true, "name": "メロディー"})));
        let id = |s: &lemonteavideo_song::Editor, n: usize| s.song().tracks[n].id.clone();
        let (a, b) = (id(&song, 0), id(&song, 1));
        let mut go = |tool: &str, a: Value| match call(&mut song, &bank, None, tool, &a) {
            Work::Now(r) => r.unwrap(),
            Work::Later(f) => f(&Default::default()).and_then(|r| finish(&mut song, r)).unwrap(),
        };
        go("write_notes", json!({"track_id": b, "bar": 2, "notes": "C4:1 D4:1 E4:1 G4:1"}));
        go("edit_song", json!({"commands": [{"op": "set_screen", "screen": "split"}]}));
        println!("{} {}", a, go("song_summary", json!({})));
        let file = out.join("切り分けた曲.ltvsong");
        lemonteavideo_song::io::save(song.song(), &file).unwrap();
        let mut e = Editor::new(Project::new("t", SequenceSettings { width: 1920, height: 1080, ..Default::default() }));
        println!("{}", add_media(&mut e, &json!({"paths": [file]})).unwrap());
        let m = e.project.media[0].id.clone();
        let g = e.project.song_film(&m).expect("グループ").clone();
        for t in &g.tracks {
            println!("{:?} {} クリップ {}", t.kind, t.name, t.clips.len());
        }
        for (i, t) in [0.1, 0.35, 0.7, 1.2, 2.2, 2.9].into_iter().enumerate() {
            let (png, ..) = render_frame(e.project.clone(), &g.id, t, 640, false).unwrap();
            std::fs::write(out.join(format!("e2e_{i}.png")), png).unwrap();
        }
        println!("{}", export_video(&e.project, &json!({"timeline_id": g.id, "output": out.join("e2e.mp4"), "overwrite": true})).unwrap());
        // 画面で見る用に、グループを置いたタイムラインも作って保存する
        let tl = e.apply(Command::CreateTimeline { name: "編集".into(), settings: None }).unwrap().created[0].clone();
        let long = e.project.sequence_duration(&g);
        for kind in [TrackKind::Video, TrackKind::Audio] {
            let track_id = e.apply(Command::AddTrack { timeline_id: tl.clone(), kind, name: "1".into() }).unwrap().created[0].clone();
            let (source, zero) = (ClipSource::Sequence { timeline_id: g.id.clone(), angle_id: None, audio_mode: Default::default() }, Rational::ZERO);
            e.apply(Command::AddClip { timeline_id: tl.clone(), track_id, source, start: zero, source_in: zero, duration: long, link: Some("s".into()) }).unwrap();
        }
        lemonteavideo_core::io::save(&mut e.project.clone(), &out.join("e2e.ltvproj")).unwrap();
    }

    /// 書き出し・保存の先: 使っている素材には書かない。既にあるファイルは overwrite=true のときだけ
    #[test]
    fn outputs_do_not_replace_files() {
        let dir = std::env::temp_dir().join(format!("ltv_mcp_out_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (cam, srt, proj) = (dir.join("cam.mov"), dir.join("a.srt"), dir.join("other.ltvproj"));
        for f in [&cam, &srt, &proj] {
            std::fs::write(f, b"keep").unwrap();
        }
        let mut e = Editor::new(Project::new("t", SequenceSettings::default()));
        e.apply(Command::AddMedia { path: cam.to_string_lossy().into_owned(), info: Some(info()), proxy: None, fingerprint: None }).unwrap();
        let tl = e.apply(Command::CreateTimeline { name: "T".into(), settings: None }).unwrap().created[0].clone();
        let sub = |out: &Path, over: bool| export_subtitles(&e.project, &json!({"timeline_id": tl, "output": out, "overwrite": over}));
        assert!(sub(&srt, false).unwrap_err().to_string().contains("overwrite=true"));
        for over in [false, true] {
            assert!(sub(&cam, over).unwrap_err().to_string().contains("素材"));
            // 大文字と小文字を区別しない置き方なら、同じファイル
            let same = dir.join("CAM.MOV");
            assert!(!same.exists() || sub(&same, over).is_err());
            assert!(sub(&proj, over).is_err());
            assert!(sub(Path::new("rel.srt"), over).is_err());
            assert!(export_video(&e.project, &json!({"timeline_id": tl, "output": cam, "overwrite": over})).unwrap_err().to_string().contains("素材"));
            assert!(check_save_as(&e.project, &cam, &json!({"overwrite": over})).is_err());
        }
        assert!(check_save_as(&e.project, &proj, &json!({})).is_err());
        check_save_as(&e.project, &proj, &json!({"overwrite": true})).unwrap();
        check_save_as(&e.project, &dir.join("new.ltvproj"), &json!({})).unwrap();
        assert!([&cam, &srt, &proj].iter().all(|f| std::fs::read(f).unwrap() == b"keep"));
        sub(&srt, true).unwrap();
        assert_ne!(std::fs::read(&srt).unwrap(), b"keep");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// relink_media: 中身が同じファイルならそのまま、違えば allow_different のときだけ。クリップは変わらず、取り消しで戻る
    #[test]
    fn relinks_moved_media() {
        let dir = std::env::temp_dir().join(format!("ltv_mcp_relink_{}", std::process::id()));
        std::fs::create_dir_all(dir.join("移した先")).unwrap();
        // 16 ビット・モノラル・8000 Hz の WAV
        let wav = |name: &str, secs: u32, v: i16| {
            let p = dir.join(name);
            let data: Vec<u8> = (0..secs * 8000).flat_map(|_| v.to_le_bytes()).collect();
            let head: Vec<u8> = [&b"RIFF"[..], &(36 + data.len() as u32).to_le_bytes(), b"WAVEfmt ", &16u32.to_le_bytes(), &[1, 0, 1, 0], &8000u32.to_le_bytes(), &16000u32.to_le_bytes(), &[2, 0, 16, 0], b"data", &(data.len() as u32).to_le_bytes()].concat();
            std::fs::write(&p, [head, data].concat()).unwrap();
            p
        };
        let (old, other) = (wav("a.wav", 2, 5), wav("別の曲.wav", 4, 9));
        let mut e = Editor::new(Project::new("t", SequenceSettings::default()));
        add_media(&mut e, &json!({"paths": [old]})).unwrap();
        let id = e.project.media[0].id.clone();
        let tl = e.apply(Command::CreateTimeline { name: "T".into(), settings: None }).unwrap().created[0].clone();
        let track = e.apply(Command::AddTrack { timeline_id: tl.clone(), kind: TrackKind::Audio, name: "A".into() }).unwrap().created[0].clone();
        commands(&mut e, json!([{"op": "add_clip", "timeline_id": tl, "track_id": track, "source": {"type": "media", "media_id": id}, "start": 0, "source_in": 0, "duration": 2}])).unwrap();
        let clips = e.project.sequence(&tl).unwrap().tracks.clone();
        let new = dir.join("移した先").join("曲.wav");
        std::fs::rename(&old, &new).unwrap();
        // 違うファイル: 違う所を答えて、何も変えない
        let before = e.project.clone();
        let m = commands(&mut e, json!([{"op": "relink_media", "media_id": id, "path": other}])).unwrap_err().to_string();
        assert!(m.contains("allow_different") && m.contains("0:00:02.00 → 0:00:04.00"), "{m}");
        for c in [json!({"op": "relink_media", "media_id": "m99", "path": new}), json!({"op": "relink_media", "media_id": id, "path": dir.join("ない.wav")}), json!({"op": "relink_media", "media_id": id})] {
            assert!(commands(&mut e, json!([c])).is_err());
        }
        assert_eq!(e.project, before);
        // 中身の同じファイル (名前が違っていても) と、決めて使う違うファイル
        commands(&mut e, json!([{"op": "relink_media", "media_id": id, "path": new}])).unwrap();
        assert_eq!((Path::new(&e.project.media[0].path), &e.project.media[0].info), (new.as_path(), &before.media[0].info));
        commands(&mut e, json!([{"op": "relink_media", "media_id": id, "path": other, "allow_different": true}])).unwrap();
        assert_eq!((Path::new(&e.project.media[0].path), e.project.media[0].info.as_ref().unwrap().duration), (other.as_path(), r(4)));
        assert_eq!(e.project.sequence(&tl).unwrap().tracks, clips);
        e.undo();
        e.undo();
        assert_eq!(e.project, before);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn base64_matches_reference() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }

    // 以下は全体のかみ合わせの調査 (docs/INTEGRATION_AUDIT.md) の MCP の項目の試験。番号は調査の番号。
    // ツールと同じ道 (ops::call の "edit" / "get_timeline" など) で呼ぶ

    fn r(n: i64) -> Rational {
        Rational::integer(n)
    }

    fn audio(i: u32) -> AudioInfo {
        AudioInfo { stream_index: i, codec: "aac".into(), channels: 2, sample_rate: 48000, title: Some(format!("音声 {i}")) }
    }

    fn info() -> MediaInfo {
        let v = VideoInfo {
            stream_index: 0,
            audio_streams: Vec::new(),
            codec: "hevc".into(),
            width: 1920,
            height: 1080,
            frame_rate: r(30),
            pix_fmt: "yuv420p".into(),
            vfr_suspected: false,
            alpha: None,
            still: false,
            color_space: None,
            scan: None,
            sample_aspect: None, hdr: None,
            vr: Default::default(), turn: Default::default(), fill: None,
        };
        MediaInfo { duration: r(100), video: Some(v), audio: vec![audio(1), audio(2)], video_tracks: vec![] }
    }

    struct T {
        ed: Editor,
        s: String,
        v: String,
        a: String,
        m: String,
    }

    fn setup() -> T {
        let st = SequenceSettings {
            width: 1920,
            height: 1080,
            frame_rate: r(30),
            edit_extended: true,
            color_extended: true,
            audio_layout: AudioLayout::L5_1,
            audio_processing: AudioProcessing::Float64,
            non_drop_frame: true,
            ..Default::default()
        };
        let mut ed = Editor::new(Project::new("t", st.clone()));
        let m = ed.apply(Command::AddMedia { path: "a.mov".into(), info: Some(info()), proxy: None, fingerprint: None }).unwrap().created[0].clone();
        let s = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: Some(st) }).unwrap().created[0].clone();
        let v = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Video, name: "V1".into() }).unwrap().created[0].clone();
        let a = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Audio, name: "A1".into() }).unwrap().created[0].clone();
        T { ed, s, v, a, m }
    }

    impl T {
        fn edit(&mut self, cmds: Value) -> Result<String> {
            call(&mut self.ed, "test", "edit", &json!({ "commands": cmds })).map(Option::unwrap)
        }
        fn get(&mut self) -> String {
            call(&mut self.ed, "test", "get_timeline", &json!({ "timeline_id": self.s })).unwrap().unwrap()
        }
        fn clip(&mut self, track: &str, start: i64, dur: i64, source: Value) -> String {
            let out = self.edit(json!([{"op": "add_clip", "timeline_id": self.s, "track_id": track, "source": source, "start": start, "source_in": 0, "duration": dur}])).unwrap();
            out.trim().rsplit(' ').next().unwrap().to_string()
        }
        fn media_clip(&mut self, start: i64, dur: i64) -> String {
            let (v, m) = (self.v.clone(), self.m.clone());
            self.clip(&v, start, dur, json!({"type": "media", "media_id": m}))
        }
        fn c(&self, id: &str) -> Clip {
            let s = self.ed.project.sequence(&self.s).unwrap();
            let (ti, ci) = s.find_clip(id).unwrap();
            s.tracks[ti].clips[ci].clone()
        }
    }

    /// get_frame の画像は透明を持たない（何もない所は黒。透明のまま渡すと、見る側で白くなる）
    #[test]
    fn frame_image_is_opaque() {
        let mut t = setup();
        let v = t.v.clone();
        t.clip(&v, 0, 5, json!({"type": "text", "text": "■", "style": {"size": 400, "color": "#FF0000"}}));
        let (png, w, h) = render_frame(t.ed.project.clone(), &t.s, 1.0, 192, false).unwrap();
        let mut r = png::Decoder::new(std::io::Cursor::new(png)).read_info().unwrap();
        let mut buf = vec![0; r.output_buffer_size().unwrap()];
        let info = r.next_frame(&mut buf).unwrap();
        assert_eq!((info.color_type, info.width, info.height, w, h), (png::ColorType::Rgb, 192, 108, 192, 108));
        assert_eq!(buf[..3], [0, 0, 0]);
        assert!(buf.as_chunks::<3>().0.iter().any(|c| c[0] > 200 && c[1] < 60 && c[2] < 60), "文字の色");
    }

    /// A6・A14・A43: 設定は全項目が見え、patch_timeline_settings は書いた項目だけ変える。作業の色空間は "acescct" も読む
    #[test]
    fn a6_a14_a43_settings_visible_and_patched() {
        let mut t = setup();
        let g = t.get();
        assert!(g.contains("\"audio_layout\":\"5.1\""), "{g}");
        assert!(g.contains("\"audio_processing\":\"float64\""), "{g}");
        assert!(g.contains("\"non_drop_frame\":true"), "{g}");
        t.edit(json!([{"op": "patch_timeline_settings", "timeline_id": t.s, "settings": {"width": 3840, "height": 2160, "color_working": "acescct"}}])).unwrap();
        let st = t.ed.project.sequence(&t.s).unwrap().settings.clone();
        assert_eq!((st.width, st.height), (3840, 2160));
        assert_eq!(st.color_working, color::WorkingSpace::AcesCct);
        assert_eq!((st.audio_layout, st.audio_processing, st.non_drop_frame), (AudioLayout::L5_1, AudioProcessing::Float64, true));
        assert!(t.get().contains("\"color_working\":\"aces_cct\""));
        // 説明の COMMAND_REFERENCE にある名前 "aces_cct" も読める
        t.edit(json!([{"op": "patch_timeline_settings", "timeline_id": t.s, "settings": {"color_working": "timeline"}}, {"op": "patch_timeline_settings", "timeline_id": t.s, "settings": {"color_working": "aces_cct"}}])).unwrap();
    }

    /// クリップの長さを値で決める: 数でも分数の文字でも。relative なら今の長さに足す・引く。知らない follow は断る
    #[test]
    fn set_clip_duration_from_ai() {
        let mut t = setup();
        let c = t.media_clip(10, 10);
        let set = |t: &mut T, v: Value| {
            let mut cmd = json!({"op": "set_clip_duration", "timeline_id": t.s, "clip_ids": [c]});
            cmd.as_object_mut().unwrap().extend(v.as_object().unwrap().clone());
            t.edit(json!([cmd])).map(|_| t.c(&c).duration)
        };
        assert_eq!(set(&mut t, json!({"duration": 1.5})).unwrap(), Rational::new(3, 2));
        assert_eq!(set(&mut t, json!({"duration": "-1/2", "relative": true, "follow": "stay", "linked": false})).unwrap(), Rational::ONE);
        assert_eq!(set(&mut t, json!({"duration": 4, "follow": "roll"})).unwrap(), r(4));
        assert!(set(&mut t, json!({"duration": 1, "follow": "nai"})).is_err());
        assert!(set(&mut t, json!({"duration": 0})).is_err());
        // 速度を変えて合わせる: 素材の範囲はそのまま
        assert_eq!(set(&mut t, json!({"duration": 10, "fit_speed": true})).unwrap(), r(10));
        assert_eq!((t.c(&c).speed, t.c(&c).source_duration()), (Rational::new(2, 5), r(4)));
        assert!(set(&mut t, json!({"duration": 2, "fit_speed": true, "follow": "roll"})).is_err());
    }

    /// A20・A35・A37: キーフレームの時刻は速度・静止画を考えてタイムラインの時刻で出す
    #[test]
    fn a37_keyframe_times_follow_speed_and_freeze() {
        let mut t = setup();
        let c = t.media_clip(10, 10);
        t.edit(json!([{"op": "set_clip_speed", "timeline_id": t.s, "clip_ids": [c], "speed": "2", "keep_duration": true}])).unwrap();
        // 素材の 4 秒 = タイムラインの 10 + 4 / 2 = 12 秒
        t.edit(json!([{"op": "set_clip_keyframes", "timeline_id": t.s, "clip_id": c, "param": "opacity", "keyframes": [{"time": 0, "value": 1}, {"time": 4, "value": 0}]}])).unwrap();
        let g = t.get();
        assert!(g.contains("12.000秒=0"), "{g}");
        assert!(g.contains("速度 2"), "{g}");
        assert_eq!(t.c(&c).timeline_time(r(4)), r(12));
    }

    /// A38: get_timeline は色補正・文字の書式を全部出し、patch_clip_color・patch_clip_text は書いた項目だけ変える
    #[test]
    fn a38_patch_color_and_text_keep_the_rest() {
        let mut t = setup();
        let c = t.media_clip(0, 10);
        let color = json!({"saturation": 20, "nodes": [{"contrast": 10, "mode": "serial"}], "input": "slog3_sgamut3_cine"});
        t.edit(json!([{"op": "set_clip_color", "timeline_id": t.s, "clip_id": c, "color": color}])).unwrap();
        let g = t.get();
        assert!(g.contains("\"nodes\":[{\"contrast\":10.0}]") && g.contains("slog3_sgamut3_cine"), "ノード・素材の色空間も見える: {g}");
        t.edit(json!([{"op": "patch_clip_color", "timeline_id": t.s, "clip_id": c, "color": {"exposure": 0.5}}])).unwrap();
        let col = t.c(&c).color.unwrap();
        assert_eq!((col.exposure, col.saturation, col.nodes.len()), (0.5, 20.0, 1));
        assert_eq!(col.nodes[0].contrast, 10.0);
        // 文字
        let v = t.v.clone();
        let tx = t.clip(&v, 20, 5, json!({"type": "text", "text": "題", "style": {"size": 80, "color": "#FFFFFF", "font": "YuGothB.ttc", "x": 100, "y": -50, "shadow": {"color": "#000000", "opacity": 50}}}));
        assert!(t.get().contains("YuGothB.ttc"));
        t.edit(json!([{"op": "patch_clip_text", "timeline_id": t.s, "clip_id": tx, "style": {"size": 120}}])).unwrap();
        let ClipSource::Text { style, text } = t.c(&tx).source else { panic!() };
        assert_eq!((style.size, style.font.as_str(), style.x, style.y, text.as_str()), (120.0, "YuGothB.ttc", 100.0, -50.0, "題"));
        assert!(style.shadow.is_some());
        t.edit(json!([{"op": "patch_clip_text", "timeline_id": t.s, "clip_id": tx, "style": {"shadow": null}}])).unwrap();
        let ClipSource::Text { style, .. } = t.c(&tx).source else { panic!() };
        assert!(style.shadow.is_none() && style.size == 120.0);
        // 同じ呼び出しの前のコマンドの結果に重ねる
        t.edit(json!([
            {"op": "patch_clip_color", "timeline_id": t.s, "clip_id": c, "color": {"tint": 5}},
            {"op": "patch_clip_color", "timeline_id": t.s, "clip_id": c, "color": {"temperature": 7}}
        ]))
        .unwrap();
        let col = t.c(&c).color.unwrap();
        assert_eq!((col.tint, col.temperature, col.exposure), (5.0, 7.0, 0.5));
    }

    /// 文字の要素 (一部の字だけの色): find で字を探して作れ、文字を変えると範囲がずれ、要素ごとの色にキーフレームを打てる
    #[test]
    fn text_parts_by_find() {
        let mut t = setup();
        let v = t.v.clone();
        let url = "https://github.com/8KVRC/LemonTeaVideoTool";
        let parts = json!([{"color": "#FFD800", "find": ["https://", "/", "."], "underline": true}, {"color": "#20C0FF", "find": ["github", "com"]}, {"color": "#FF8080", "ranges": [[19, 24]], "gradient": {"color": "#FFFFFF", "angle": 90}}]);
        let tx = t.clip(&v, 20, 5, json!({"type": "text", "text": url, "style": {"size": 80, "color": "#FFFFFF", "parts": parts, "underline": {"width": 4, "gap": 6}}}));
        let ranges = |t: &T| {
            let ClipSource::Text { style, .. } = t.c(&tx).source else { panic!() };
            style.parts.iter().map(|p| (p.id, p.ranges.clone())).collect::<Vec<_>>()
        };
        assert_eq!(ranges(&t), [(1, vec![[0, 8], [14, 15], [18, 19], [24, 25]]), (2, vec![[8, 14], [15, 18]]), (3, vec![[19, 24]])]);
        // 書式だけ・文字だけ・文字と書式を変えても、書かなかった要素は残る
        t.edit(json!([{"op": "patch_clip_text", "timeline_id": t.s, "clip_id": tx, "style": {"size": 90}}])).unwrap();
        t.edit(json!([{"op": "patch_clip_text", "timeline_id": t.s, "clip_id": tx, "text": "https://github.com/8K/LemonTeaVideoTool", "style": {"size": 100}}])).unwrap();
        assert_eq!(ranges(&t)[0].1, [[0, 8], [14, 15], [18, 19], [21, 22]]);
        assert_eq!(ranges(&t)[2].1, [[19, 21]]);
        t.edit(json!([{"op": "patch_clip_text", "timeline_id": t.s, "clip_id": tx, "text": url}])).unwrap();
        assert_eq!(ranges(&t)[2].1, [[19, 24]]);
        // set_clip_text は書式全体の置き換え。同じ呼び出しで変えた文字から探す
        t.edit(json!([
            {"op": "set_clip_text", "timeline_id": t.s, "clip_id": tx, "text": "赤と青と赤"},
            {"op": "set_clip_text", "timeline_id": t.s, "clip_id": tx, "style": {"size": 80, "color": "#FFFFFF", "parts": [{"color": "#FF0000", "find": "赤"}]}},
            {"op": "set_clip_keyframes", "timeline_id": t.s, "clip_id": tx, "param": "part1.color", "keyframes": [{"time": 0, "value": "#FF0000"}, {"time": 2, "value": "#0000FF"}]}
        ]))
        .unwrap();
        assert_eq!(ranges(&t), [(1, vec![[0, 1], [4, 5]])]);
        assert!(t.get().contains("part1.color"), "{}", t.get());
        // 2 色目のキーフレームは、グラデーションのある要素だけ
        let end = json!({"op": "set_clip_keyframes", "timeline_id": t.s, "clip_id": tx, "param": "part1.end_color", "keyframes": [{"time": 0, "value": "#FFFFFF"}]});
        assert!(t.edit(json!([end])).is_err());
        t.edit(json!([{"op": "patch_clip_text", "timeline_id": t.s, "clip_id": tx, "style": {"parts": [{"id": 1, "color": "#FF0000", "find": "赤", "gradient": {"color": "#00FF00"}}]}}, end])).unwrap();
        assert!(t.get().contains("part1.end_color") && t.get().contains("part1.color"), "{}", t.get());
        // 色のキーフレームは、書くときと同じ形で読める
        assert!(t.get().contains("秒=#FF0000, ") && t.get().contains("秒=#0000FF]") && t.get().contains("秒=#FFFFFF]"), "{}", t.get());
        // 見つからない文字・空の文字は断る
        for find in [json!("緑"), json!(""), json!([]), json!(3)] {
            assert!(t.edit(json!([{"op": "patch_clip_text", "timeline_id": t.s, "clip_id": tx, "style": {"parts": [{"color": "#FF0000", "find": find}]}}])).is_err(), "{find}");
        }
    }

    /// A39・A40: リンク・速度・ミュート・クロマキー・ストリーム・静止画を出す。素材の音声ストリームの番号を出す
    #[test]
    fn a39_a40_clip_details_and_streams() {
        let mut t = setup();
        let (a, m) = (t.a.clone(), t.m.clone());
        let ac = t.clip(&a, 0, 10, json!({"type": "media", "media_id": m, "stream_index": 2}));
        let vc = t.media_clip(0, 10);
        t.edit(json!([
            {"op": "set_clip_link", "timeline_id": t.s, "clip_ids": [vc, ac], "link": "L1"},
            {"op": "set_clip_mute", "timeline_id": t.s, "clip_ids": [ac], "muted": true},
            {"op": "set_clip_chroma_key", "timeline_id": t.s, "clip_id": vc, "key": {"color": "#00B140", "tolerance": 30}},
            {"op": "insert_freeze_frame", "timeline_id": t.s, "clip_id": vc, "at": 5, "duration": 1, "placement": "above"}
        ]))
        .unwrap();
        let g = t.get();
        for want in ["リンク L1", "ミュート", "クロマキー {\"color\":\"#00B140\"", "ストリーム #2", "静止画"] {
            assert!(g.contains(want), "{want} がない: {g}");
        }
        let sum = call(&mut t.ed, "test", "project_summary", &json!({})).unwrap().unwrap();
        assert!(sum.contains("音声ストリーム: #1") && sum.contains("#2 aac 2ch"), "{sum}");
        assert!(sum.contains("画面で置くときのクリップ: 映像 [既定] 音声 [#1, #2]"), "{sum}");
    }

    /// 削除して詰める・隙間を詰める・トラックのロック (コアのコマンドをそのまま使う。get_timeline にロックを出す)
    #[test]
    fn ripple_delete_close_gap_and_lock() {
        let mut t = setup();
        let (a, m) = (t.a.clone(), t.m.clone());
        let v1 = t.media_clip(0, 10);
        let v2 = t.media_clip(10, 5);
        let v3 = t.media_clip(20, 5);
        let bgm = t.clip(&a, 0, 30, json!({"type": "media", "media_id": m}));
        // BGM がかかっているので詰められない → ロックすれば映像だけ詰まる
        assert!(t.edit(json!([{"op": "ripple_delete", "timeline_id": t.s, "clip_ids": [v2]}])).is_err());
        t.edit(json!([{"op": "set_track_lock", "timeline_id": t.s, "track_id": a, "locked": true}])).unwrap();
        assert!(t.get().contains("ロック"), "{}", t.get());
        t.edit(json!([{"op": "ripple_delete", "timeline_id": t.s, "clip_ids": [v2]}])).unwrap();
        assert_eq!((t.c(&v3).start, t.c(&bgm).start), (r(15), r(0)));
        t.edit(json!([{"op": "close_gap", "timeline_id": t.s, "track_id": t.v, "at": 12}])).unwrap();
        assert_eq!(t.c(&v3).start, r(10));
        assert!(t.edit(json!([{"op": "delete_clip", "timeline_id": t.s, "clip_id": bgm}])).is_err());
        let _ = v1;
        // 範囲をまとめて切って詰める (時刻は秒・"h:mm:ss.fff" のどちらでも)
        t.edit(json!([{"op": "cut_ranges", "timeline_id": t.s, "ranges": [[2, 4], ["0:00:06.000", 8]]}])).unwrap();
        assert_eq!(t.c(&v3).start, r(6));
    }

    /// A41: アングルの文字起こしは、アングルの音声ストリームと from の区間の同期位置を使う
    #[test]
    fn a41_transcribe_target_uses_angle_stream() {
        let mut t = setup();
        // 音声ストリームが #2 だけの素材 (同期位置 5 秒) と、もう 1 つの素材 (0 秒)
        let mut one = info();
        one.audio = vec![audio(2)];
        let m2 = t.ed.apply(Command::AddMedia { path: "b.mov".into(), info: Some(one), proxy: None, fingerprint: None }).unwrap().created[0].clone();
        let angle = |m: &str, o: i64| command::NewAngle { media_id: m.into(), name: None, offset: r(o), vr: None };
        let mc = t.ed.apply(Command::CreateMulticam { name: "mc".into(), angles: vec![angle(&m2, 5), angle(&t.m, 0)], settings: None }).unwrap().created[0].clone();
        let an = t.ed.project.sequence(&mc).unwrap().angles()[0].id.clone();
        t.edit(json!([{"op": "set_angle_audio", "timeline_id": mc, "angle_id": an, "audio": {"enabled": true, "gain_db": 0, "stream_index": 2}}])).unwrap();
        let x = transcribe_target(&t.ed.project, &json!({"angle_id": an, "from": 15, "to": 25})).unwrap();
        assert_eq!((x.media_id.as_str(), x.stream_index, x.shift, x.src_from, x.src_to), (m2.as_str(), Some(2), 5.0, 10.0, 20.0));
        let x = transcribe_target(&t.ed.project, &json!({"media_id": t.m, "stream_index": 1})).unwrap();
        assert_eq!(x.stream_index, Some(1));
        assert!(transcribe_target(&t.ed.project, &json!({"media_id": t.m, "stream_index": 9})).is_err());
    }

    /// A42・A98: プラグインは get_timeline に出て、状態は "keep" で保てる。映像のプラグインは素材のクリップだけ
    #[test]
    fn a42_plugins_visible_and_state_kept() {
        let mut t = setup();
        let c = t.media_clip(0, 10);
        let fx = json!({"id": "ofx:test.blur", "name": "ぼかし", "params": {"radius": 3}, "state": "QUJD"});
        t.edit(json!([{"op": "set_clip_plugins", "timeline_id": t.s, "clip_id": c, "audio": false, "effects": [fx]}])).unwrap();
        let g = t.get();
        assert!(g.contains("映像のプラグイン [{\"id\":\"ofx:test.blur\"") && g.contains("\"state\":\"keep\"") && g.contains("この PC で使えない"), "{g}");
        // get_timeline の JSON を直して送る (状態は keep のまま)
        t.edit(json!([{"op": "set_clip_plugins", "timeline_id": t.s, "clip_id": c, "audio": false, "effects": [{"id": "ofx:test.blur", "name": "ぼかし", "params": {"radius": 9}, "state": "keep"}]}])).unwrap();
        let p = &t.c(&c).video_plugins[0];
        assert_eq!((p.params["radius"], p.state.as_deref()), (9.0, Some("QUJD")));
        // 文字のクリップには映像のプラグインを付けられない (合成で使われない)
        let v = t.v.clone();
        let tx = t.clip(&v, 20, 5, json!({"type": "text", "text": "x"}));
        assert!(t.edit(json!([{"op": "set_clip_plugins", "timeline_id": t.s, "clip_id": tx, "audio": false, "effects": [{"id": "ofx:test.blur", "name": "b"}]}])).is_err());
        assert!(call(&mut t.ed, "test", "list_plugins", &json!({})).unwrap().unwrap().contains("映像のエフェクト"));
    }

    /// タイムライン全体の音声のエフェクト: set_timeline_plugins で付けて get_timeline の「設定」に出し (状態は "keep")、
    /// set_timeline_plugins・patch_timeline_settings・set_timeline_settings に "keep" のまま送ると今の状態を保つ
    #[test]
    fn timeline_plugins_visible_and_state_kept() {
        let mut t = setup();
        let fx = json!({"id": "vst3:0123456789ABCDEF", "name": "リミッター", "params": {"0": 0.5}, "state": "QUJD"});
        t.edit(json!([{"op": "set_timeline_plugins", "timeline_id": t.s, "effects": [fx]}])).unwrap();
        let g = t.get();
        assert!(g.contains("\"audio_plugins\":[{\"id\":\"vst3:0123456789ABCDEF\"") && g.contains("\"state\":\"keep\"") && !g.contains("QUJD") && g.contains("この PC で使えないもの"), "{g}");
        let st = |t: &T| t.ed.project.sequence(&t.s).unwrap().settings.audio_plugins.clone();
        let keep = json!({"id": "vst3:0123456789ABCDEF", "name": "リミッター", "params": {"0": 0.7}, "state": "keep"});
        t.edit(json!([{"op": "set_timeline_plugins", "timeline_id": t.s, "effects": [keep.clone()]}])).unwrap();
        assert_eq!((st(&t)[0].params["0"], st(&t)[0].state.as_deref()), (0.7, Some("QUJD")));
        t.edit(json!([{"op": "patch_timeline_settings", "timeline_id": t.s, "settings": {"audio_plugins": [keep]}}])).unwrap();
        assert_eq!(st(&t)[0].state.as_deref(), Some("QUJD"));
        // get_timeline の「設定」をそのまま送り返しても状態は変わらない
        let line = g.lines().find_map(|l| l.strip_prefix("設定 ")).unwrap().to_string();
        let settings: Value = serde_json::from_str(&line).unwrap();
        t.edit(json!([{"op": "set_timeline_settings", "timeline_id": t.s, "settings": settings}])).unwrap();
        assert_eq!(st(&t)[0].state.as_deref(), Some("QUJD"));
        assert_eq!(st(&t)[0].params["0"], 0.5);
        assert!(call(&mut t.ed, "test", "list_plugins", &json!({})).unwrap().unwrap().contains("set_timeline_plugins"));
    }

    /// A61: 手ブレ補正と解析の有無を出す
    #[test]
    fn a61_stabilize_visible() {
        let mut t = setup();
        let c = t.media_clip(0, 10);
        t.edit(json!([{"op": "set_clip_stabilize", "timeline_id": t.s, "clip_id": c, "stabilize": {"smooth_secs": 2}}])).unwrap();
        let g = t.get();
        assert!(g.contains("手ブレ補正 {\"smooth_secs\":2.0}") && g.contains("解析"), "{g}");
    }

    /// VR の切り出しを付けられ、get_timeline に出る
    #[test]
    fn vr_view_visible() {
        let mut t = setup();
        let c = t.media_clip(0, 10);
        t.edit(json!([
            {"op": "set_clip_vr", "timeline_id": t.s, "clip_id": c, "vr": {"kind": "360", "yaw": 30}},
            {"op": "set_clip_keyframes", "timeline_id": t.s, "clip_id": c, "param": "vr_fov", "keyframes": [{"time": 0, "value": 90}, {"time": 5, "value": 60}]}
        ]))
        .unwrap();
        let g = t.get();
        assert!(g.contains("VR の切り出し {\"kind\":\"360\",\"yaw\":30.0") && g.contains("vr_fov"), "{g}");
    }

    /// A108: 後ろにクリップが接している所の out は次のクリップの in になり、種類は入力と同じ名前で出す
    #[test]
    fn a108_out_at_cut_becomes_next_in() {
        let mut t = setup();
        let c1 = t.media_clip(0, 10);
        let c2 = t.media_clip(10, 10);
        t.edit(json!([{"op": "set_clip_transition", "timeline_id": t.s, "clip_id": c1, "edge": "out", "transition": {"kind": "cross_dissolve", "duration": 1}}])).unwrap();
        assert!(t.c(&c1).transition_out.is_none());
        assert!(t.c(&c2).transition_in.is_some());
        assert!(t.get().contains("頭:cross_dissolve 1.00秒"));
    }

    /// 書き出しの大きさの呼び名はタイムラインの縦横比で枠に収める (GUI・CLI と同じ)。音声は GUI と同じ既定 (A91)
    #[test]
    fn export_size_fits_timeline_and_audio_matches_gui() {
        use lemonteavideo_render::presets;
        let master = presets::find("master").unwrap();
        assert_eq!(export_size(master, Some("4k"), (2160, 3840)).unwrap(), Some((2160, 3840)));
        assert_eq!(export_size(master, Some("fhd"), (2160, 3840)).unwrap(), Some((1080, 1920)));
        assert_eq!(export_size(master, Some("fhd"), (1440, 1080)).unwrap(), Some((1440, 1080)));
        assert_eq!(export_size(master, Some("1000x500"), (1080, 1920)).unwrap(), Some((1000, 500)));
        assert_eq!(export_size(master, Some("timeline"), (1080, 1920)).unwrap(), None);
        // タイムラインより大きい指定は断る。プリセットの既定 (draft の 720) が大きければタイムラインの大きさ
        assert!(export_size(master, Some("8k"), (3840, 2160)).is_err());
        assert!(export_size(master, Some("4000x2000"), (3840, 2160)).is_err());
        assert_eq!(export_size(master, Some("4k"), (3840, 2160)).unwrap(), Some((3840, 2160)));
        assert_eq!(export_size(presets::find("draft").unwrap(), None, (640, 360)).unwrap(), None);
        let draft = presets::find("draft").unwrap();
        assert_eq!(export_size(draft, None, (1080, 1920)).unwrap(), Some((720, 1280)));
        // legacy は 2K まで: 省けば縮め (小さいタイムラインはそのまま)、大きい指定は断る
        let legacy = presets::find("legacy").unwrap();
        assert_eq!((export_size(legacy, None, (3840, 2160)).unwrap(), export_size(legacy, None, (1280, 720)).unwrap()), (Some((1920, 1080)), None));
        assert!(presets::max_error(legacy, (3840, 2160)).is_some_and(|e| e.contains("1920x1080")) && presets::max_error(legacy, (1080, 1920)).is_none() && presets::max_error(master, (7680, 4320)).is_none());
        let legacy = presets::find("legacy").unwrap();
        let ac = presets::audio_options(legacy)[0].1;
        let args = export_encoder_args(legacy);
        let i = args.iter().position(|a| a == "-c:a").unwrap();
        assert_eq!(args[i + 1], ac);
    }
}
