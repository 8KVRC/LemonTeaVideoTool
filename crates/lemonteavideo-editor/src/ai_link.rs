//! AI (MCP サーバー) からの操作を受け付ける。
//!
//! つなぎ方は `lemonteavideo_mcp::link`。届いた要求は画面の更新の合間に 1 つずつ処理し、
//! 開いているプロジェクトを直接編集する（利用者の編集と同じ取り消しの履歴に入る）。
//! 利用者がマウスを押している間（ドラッグの途中など）は、離すまで待たせる。
//! 時間のかかる処理（文字起こし・書き出し・フレームの合成）は、MCP サーバーがプロジェクトの写し (`snapshot`) を使って行う。

use crate::App;
use crate::state::Doc;
use eframe::egui;
use lemonteavideo_core::Rational;
use lemonteavideo_mcp::ops;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::PathBuf;

fn hms(t: f64) -> String {
    ops::hms(Rational::from_seconds_f64(t.max(0.0), 1000))
}

/// MCP からの操作を受け付けるか（音声編集の環境設定と共通の設定）
fn allowed() -> bool {
    lemonteavideo_media::ffmpeg_exe::read_setting("allow_ai").and_then(|v| v.as_bool()).unwrap_or(true)
}

impl App {
    /// 待ち受けを始める（自己テストのときは始めない）
    pub(crate) fn start_ai(&mut self, ctx: &egui::Context) {
        if self.autotest.is_some() || !lemonteavideo_core::edition::AI_CONTROL {
            return;
        }
        crate::plugin_ui::save_mcp_trust(self.prefs.allow_ai, None);
        let c = ctx.clone();
        match lemonteavideo_mcp::link::Host::start(lemonteavideo_mcp::link::Kind::Video, move || c.request_repaint()) {
            Ok(mut h) => {
                h.set_enabled(self.prefs.allow_ai);
                h.ask_first(allowed);
                self.ai = Some(h);
            }
            Err(e) => self.message = tf!("MCP からの操作を受け付けられません: {e}"),
        }
    }

    /// つながっている AI の数（ステータスバーの表示用）
    pub(crate) fn ai_clients(&self) -> usize {
        self.ai.as_ref().filter(|h| h.enabled()).map(|h| h.clients()).unwrap_or(0)
    }

    /// 届いた要求を処理する（毎フレーム。最小化している間も `App::logic` から呼ばれる）
    pub(crate) fn poll_ai(&mut self, ctx: &egui::Context) {
        let Some(host) = self.ai.as_mut() else { return };
        // 音声編集の環境設定で、受け付けないことにしたかもしれない
        if self.prefs.allow_ai && !host.enabled() {
            self.prefs.allow_ai = allowed();
        }
        if host.enabled() != self.prefs.allow_ai {
            host.set_enabled(self.prefs.allow_ai);
        }
        // 前面に来たら接続先のファイルを更新する（AI は最後に前面にあった画面につなぐ）
        let focused = ctx.input(|i| i.viewport().focused).unwrap_or(false);
        let activated = focused && !self.ai_focused;
        self.ai_focused = focused;
        let title = self.doc.as_ref().map(|d| d.title()).unwrap_or_default();
        host.update(&title, self.doc.as_ref().and_then(|d| d.path.as_deref()), activated);
        // 利用者がマウスを押している間は待たせる（ドラッグの途中でプロジェクトが変わらないように）
        // 最小化している間の入力は最後に描いたときのものなので見ない
        // 別窓のパネル・確認の窓は、窓ごとに入力が分かれている
        let windows: Vec<egui::ViewportId> = ctx.input(|i| i.raw.viewports.keys().copied().collect());
        if windows.into_iter().any(|w| ctx.input_for(w, |i| i.pointer.any_down() && i.viewport().minimized != Some(true))) {
            return;
        }
        for _ in 0..16 {
            let Some(req) = self.ai.as_mut().and_then(|h| h.try_recv()) else { return };
            let r = self.ai_run(&req.tool, &req.args);
            // 折り返すための空白（タイ語）は、返事には要らない
            let plain = |s: String| lemonteavideo_i18n::flat(&s).into_owned();
            req.reply(r.map(|v| if let Value::String(s) = v { Value::String(plain(s)) } else { v }).map_err(plain));
        }
        ctx.request_repaint();
    }

    fn ai_run(&mut self, tool: &str, a: &Value) -> Result<Value, String> {
        let Some(doc) = self.doc.as_mut() else {
            return Err(tr!("動画編集の画面でプロジェクトが開かれていません (起動時の機能の選択の画面です。利用者に「動画編集」を選ぶか、プロジェクトを開くよう依頼してください)").into());
        };
        let location = match &doc.path {
            Some(p) => p.display().to_string(),
            None => tr!("まだ保存していない新しいプロジェクト").into(),
        };
        let err = |e: anyhow::Error| format!("{e:#}");
        // 写しを取ってから時間のかかった操作 (文字起こし): その間に別のプロジェクトに替わっていたら、当てない
        if a.get("doc").and_then(Value::as_u64).is_some_and(|id| id != doc.id) {
            return Err(tr!("作業の途中で、動画編集の画面が別のプロジェクトに替わったので、登録していません").into());
        }
        let r = match tool {
            "snapshot" => {
                let project = serde_json::to_string(&doc.editor.project).map_err(|e| e.to_string())?;
                return Ok(json!({"project": project, "doc": doc.id, "seq_id": doc.seq_id, "time": doc.position()}));
            }
            "editor_state" => state_text(doc, &location),
            "seek" => {
                if let Some(id) = ops::opt_s(a, "timeline_id") {
                    if doc.editor.project.sequence(id).is_none() {
                        return Err(tf!("タイムライン・グループ {id} がありません"));
                    }
                    doc.switch_seq(id);
                }
                if let Some(t) = ops::opt_time(a, "time").map_err(err)? {
                    doc.seek(t.as_f64());
                }
                tf!("再生位置: {} ({} \"{}\")", hms(doc.position()), doc.seq_id, doc.seq().name)
            }
            "playback" => {
                if let Some(s) = a.get("speed").and_then(Value::as_f64) {
                    // 画面の J・L と同じ範囲
                    if !(0.1..=8.0).contains(&s.abs()) {
                        return Err(tr!("speed は 0.1〜8 倍 (巻き戻しは -0.1〜-8) にしてください").into());
                    }
                    doc.set_speed(s);
                }
                match ops::opt_s(a, "action").unwrap_or("toggle") {
                    "play" => doc.set_playing(true),
                    "pause" | "stop" => doc.set_playing(false),
                    "toggle" => doc.set_playing(!doc.playing),
                    x => return Err(tf!("action は play / pause / toggle です ({x})")),
                }
                tf!("{} 再生位置 {}", if doc.playing { tf!("再生中 ({} 倍)", doc.speed) } else { tr!("停止中").into() }, hms(doc.position()))
            }
            "select_clips" => {
                let ids: Vec<String> = a.get("clip_ids").and_then(Value::as_array).ok_or(tr!("clip_ids (配列) を指定してください"))?.iter().filter_map(Value::as_str).map(str::to_string).collect();
                let have: Vec<&str> = doc.seq().tracks.iter().flat_map(|t| t.clips.iter().map(|c| c.id.as_str())).collect();
                if let Some(x) = ids.iter().find(|x| !have.contains(&x.as_str())) {
                    return Err(tf!("クリップ {x} は編集中のタイムライン {} にありません", doc.seq_id));
                }
                doc.select_clips(ids);
                tf!("{} 個のクリップを選択しました", doc.selected.len())
            }
            "save_project" => {
                // 今のファイルと同じ場所を path で指定したときは、普通の保存と同じ確かめ (新しいバージョンのファイル・ほかのアプリの保存) を通す
                let same = |p: &PathBuf| doc.path.as_ref().is_some_and(|d| d == p || std::fs::canonicalize(d).ok().is_some_and(|d| std::fs::canonicalize(p).ok() == Some(d)));
                let r = match ops::opt_s(a, "path").map(PathBuf::from) {
                    Some(p) if same(&p) => doc.save().map(|_| p),
                    Some(p) => ops::check_save_as(&doc.editor.project, &p, a).and_then(|_| doc.save_as(p.clone())).map(|_| p),
                    None if doc.path.is_none() => return Err(tr!("まだ一度も保存していないプロジェクトです。path (保存先の .ltvproj の絶対パス) を指定してください").into()),
                    None => doc.save().map(|_| doc.path.clone().unwrap_or_default()),
                };
                let p = r.map_err(err)?;
                self.prefs.remember(&p);
                self.message = tf!("AI が保存しました: {}", p.display());
                tf!("保存しました: {}", p.display())
            }
            _ => {
                let bp_before = doc.bp_before();
                let media_before: HashMap<String, Option<lemonteavideo_core::Fingerprint>> = doc.editor.project.media.iter().map(|m| (m.id.clone(), m.fingerprint.clone())).collect();
                // 編集は画面の操作と同じ道を通す (書き出し中のタイムラインを変えない・ビットパーフェクトの制限)
                doc.lock_notice = None;
                let mut t = match tool {
                    "edit" => ai_edit(doc, a).map_err(err)?,
                    "undo" | "redo" => {
                        let redo = tool == "redo";
                        ops::undo_redo_with(redo, a, || if redo { doc.redo() } else { doc.undo() })
                    }
                    _ => match ops::call(&mut doc.editor, &location, tool, a).map_err(err)? {
                        Some(t) => t,
                        None => return Err(tf!("{tool} は動画編集の画面では使えません")),
                    },
                };
                // ビットパーフェクトのタイムラインに置いた、条件に合わない音声のクリップは無効にする (画面の操作と同じ。取り消しは AI の操作と一緒)
                // (`ai_edit` の中で済んでいる)。断った・無効にした理由は AI にも伝える
                if tool == "add_media" {
                    doc.bp_after(&bp_before);
                }
                if let Some(n) = doc.lock_notice.clone() {
                    t += &format!("\n{n}");
                }
                doc.sync();
                // 新しく登録した素材は、画面から追加したときと同じに扱う (映像の確認・インターレースの自動の解除・プロキシの自動作成。`source_dialog`)
                if matches!(tool, "add_media" | "edit") {
                    let new = added_media(&media_before, &doc.editor.project);
                    doc.imported.extend(new);
                }
                if ops::modifies(tool) {
                    t += tr!("\n(動画編集の画面に反映しました。未保存)");
                    doc.last_notice = Some(match tool {
                        "undo" => tr!("AI が取り消しました").into(),
                        "redo" => tr!("AI がやり直しました").into(),
                        "add_media" => tr!("AI が素材を追加しました").into(),
                        _ => tf!("AI が編集しました ({} 個の操作。Ctrl+Z でまとめて取り消せます)", a.get("commands").and_then(Value::as_array).map(|v| v.len()).unwrap_or(0)),
                    });
                }
                t
            }
        };
        Ok(Value::String(r))
    }
}

/// `ops::edit` と同じことを、画面の編集と同じ道 (`Doc::apply_batch`) でする
fn ai_edit(doc: &mut Doc, a: &Value) -> anyhow::Result<String> {
    let cmds = ops::parse_edit(&doc.editor.project, a)?;
    let before = doc.editor.project.clone();
    let songs = crate::relink_ui::relinked_songs(doc, &cmds);
    let mut r = doc.apply_batch(cmds.clone());
    if r.is_ok() && !cmds.is_empty() {
        if let Some(e) = ops::refused(&before, &doc.editor.project) {
            doc.editor.rollback();
            doc.sync();
            r = Err(e);
        }
    }
    if r.is_ok() {
        doc.songs.extend(songs);
    }
    ops::edit_result(&doc.editor.project, &cmds, r)
}

/// `before`（素材の ID → 指紋）になかった素材と、中身の違うファイルに替わった素材（画面で替えたときと同じく、映像の確認と
/// プロキシの自動作成をする）
fn added_media(before: &HashMap<String, Option<lemonteavideo_core::Fingerprint>>, p: &lemonteavideo_core::Project) -> Vec<String> {
    let new = |m: &lemonteavideo_core::Media| before.get(&m.id).is_none_or(|f| m.fingerprint.is_some() && *f != m.fingerprint);
    p.media.iter().filter(|m| new(m)).map(|m| m.id.clone()).collect()
}

/// 画面の今の状態
fn state_text(doc: &Doc, location: &str) -> String {
    let p = &doc.editor.project;
    let sq = doc.seq();
    let mut t = String::new();
    let _ = writeln!(t, "{}", tf!("プロジェクト: {} ({}){}", p.name, location, if doc.editor.dirty { tr!(" ※未保存の変更あり") } else { "" }));
    let _ = writeln!(t, "{}", tf!("編集中: {} {} \"{}\" 長さ {}", sq.id, ops::kind(sq), sq.name, hms(doc.duration())));
    let tabs: Vec<String> = doc.open_seqs.iter().filter_map(|id| p.sequence(id)).map(|s| format!("{} \"{}\"", s.id, s.name)).collect();
    let _ = writeln!(t, "{}", tf!("開いているタブ: {}", tabs.join(", ")));
    let _ = writeln!(t, "{}", tf!("再生位置: {} ({})", hms(doc.position()), if doc.playing { tf!("再生中 {} 倍", doc.speed) } else { tr!("停止中").into() }));
    if doc.in_point.is_some() || doc.out_point.is_some() {
        let _ = writeln!(t, "{}", tf!("イン点: {} / アウト点: {}", doc.in_point.map(hms).unwrap_or("-".into()), doc.out_frame().map(|t| tf!("{} (このフレームを含む)", hms(t))).unwrap_or("-".into())));
    }
    let _ = writeln!(t, "{}", tf!("選択中のクリップ: {}", if doc.selected.is_empty() { tr!("なし").into() } else { doc.selected.join(", ") }));
    if let Some(tr) = &doc.selected_track {
        let _ = writeln!(t, "{}", tf!("選択中のトラック: {tr}"));
    }
    if !doc.selected_markers.is_empty() {
        let _ = writeln!(t, "{}", tf!("選択中のマーカー: {}", doc.selected_markers.join(", ")));
    }
    for s in &doc.selected_transitions {
        let _ = writeln!(t, "{}", tf!("選択中のトランジション: クリップ {} の{} ({})", s.clip, if s.head { tr!("頭") } else { tr!("末尾") }, if s.audio { tr!("音声") } else { tr!("映像") }));
    }
    t
}

#[cfg(test)]
mod tests {
    use super::*;
    use lemonteavideo_core::{ClipSource, SequenceKind, command::Command};

    /// AI の編集・取り消しも、書き出し中のタイムラインは変えない。最後のタイムラインは消せない
    #[test]
    fn ai_follows_the_same_rules_as_the_screen() {
        let mut d = Doc::new_empty();
        let (sid, track) = (d.seq_id.clone(), d.seq().tracks[0].id.clone());
        let marker = json!({"commands": [{"op": "add_marker", "timeline_id": sid, "time": 1, "name": "x"}]});
        ai_edit(&mut d, &marker).unwrap();
        assert_eq!(d.seq().markers.len(), 1);
        d.export_lock = vec![sid.clone()];
        assert!(ai_edit(&mut d, &marker).is_err());
        assert!(!d.undo());
        assert_eq!(d.seq().markers.len(), 1);
        d.export_lock.clear();
        // 時刻が大きすぎる編集は、画面にも残らない
        assert!(ai_edit(&mut d, &json!({"commands": [{"op": "add_marker", "timeline_id": sid, "time": 9300000000000000i64, "name": "x"}]})).is_err());
        assert_eq!((d.seq().markers.len(), d.shared().sequence(&sid).unwrap().markers.len()), (1, 1));
        let e = ai_edit(&mut d, &json!({"commands": [{"op": "delete_timeline", "timeline_id": sid}]})).unwrap_err().to_string();
        assert!(e.contains("最後のタイムライン"), "{e}");
        assert_eq!(d.seq().tracks[0].id, track);
    }

    /// タイムラインがなく、空のマルチカメラだけのプロジェクトも開ける
    #[test]
    fn project_with_only_an_empty_multicam_opens() {
        let mut d = Doc::new_empty();
        let info = crate::state::roll_tests::info(20);
        let ids = d.import_probed(vec![(PathBuf::from("C:/ltv_test/a.mp4"), info)], crate::state::MatchChoice::Keep).unwrap();
        d.place_at(ClipSource::Media { media_id: ids[0].clone(), stream_index: None }, Rational::ZERO, None).unwrap();
        d.apply(Command::CreateMulticam { name: "mc".into(), angles: vec![lemonteavideo_core::command::NewAngle { media_id: ids[0].clone(), name: None, offset: Rational::ZERO, vr: None }], settings: None }).unwrap();
        let mut p = d.editor.project.clone();
        p.sequences.retain(|s| s.kind == SequenceKind::Multicam);
        assert_eq!(p.sequences.len(), 1);
        p.sequences[0].tracks.iter_mut().for_each(|t| t.clips.clear());
        let d = Doc::from_project(p, None, false);
        assert_eq!(d.seq().kind, SequenceKind::Timeline);
        assert!(!d.seq().tracks.is_empty());
    }
}
