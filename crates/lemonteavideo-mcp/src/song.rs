//! 音声編集 (作曲とミックス) の道具。中身は `lemonteavideo_sound::ai` で、ここは操作する相手の振り分け:
//! 起動中の音声編集の画面か、このサーバーの中で開いた作曲プロジェクト (`.ltvsong`)。

use anyhow::{Result, anyhow, bail};
use lemonteavideo_link::link::{self, Client, Kind};
use lemonteavideo_plugin::gm;
use lemonteavideo_song::{Editor, Song, io};
use lemonteavideo_sound::ai::{self, Work};
use lemonteavideo_sound::bank::Bank;
use serde_json::{Value, json};
use std::path::PathBuf;

const OWN: [&str; 5] = ["connect_song", "open_song", "create_song", "save_song", "play_song"];

pub const READ_ONLY: [&str; 8] = ["find_song_plugins", "get_song_plugin", "song_guide", "song_summary", "get_song_notes", "get_voice_notes", "listen_song", "detect_tempo"];

pub fn has(name: &str) -> bool {
    OWN.contains(&name) || ai::NAMES.contains(&name)
}

pub fn list() -> Vec<Value> {
    let t = |name: &str, about: &str, props: Value, need: &[&str]| json!({"name": name, "description": about, "inputSchema": {"type": "object", "properties": props, "required": need}});
    let mut v = vec![
        t("connect_song", "起動中の音声編集の画面につなぎ、開いている曲を直接操作する (編集は画面にすぐ反映され、Ctrl+Z で戻せる)。ほかの曲の道具を先に呼んだときも、画面が起動していれば自動でつながる。", json!({"pid": {"type": "integer", "description": "いくつも起動しているときの、画面のプロセス ID"}, "discard_changes": {"type": "boolean"}}), &[]),
        t("open_song", "作曲プロジェクト (.ltvsong) を、画面を使わずにこのサーバーの中で開く。変更は save_song まで書かれない。", json!({"path": {"type": "string"}, "discard_changes": {"type": "boolean"}}), &["path"]),
        t("create_song", "新しい曲を、画面を使わずにこのサーバーの中で作る。save_song に path を渡すとファイルになる。", json!({"name": {"type": "string"}, "bpm": {"type": "number"}, "sample_rate": {"type": "integer", "description": "はじめは 48000"}, "discard_changes": {"type": "boolean"}}), &[]),
        t("save_song", "曲を保存する。", json!({"path": {"type": "string", "description": ".ltvsong の絶対パス。省くと、開いたファイルへ"}, "overwrite": {"type": "boolean", "description": "すでにある別のファイルや、開いたあとでほかの画面が保存したファイルを置き換える"}}), &[]),
        t("play_song", "音声編集の画面で、再生・停止する (画面につないだときだけ)。利用者に聞いてもらうとき。", json!({"playing": {"type": "boolean"}, "bar": {"type": "integer", "description": "この小節 (1 から) へ移ってから"}}), &[]),
    ];
    v.extend(ai::tools());
    v
}

struct Open {
    editor: Editor,
    bank: Bank,
    path: Option<PathBuf>,
    saved: u64,
    /// 開いた・保存したときの、ファイルの更新日時（画面などで保存されたら変わる）
    stamp: Option<std::time::SystemTime>,
}

fn mtime(p: &std::path::Path) -> Option<std::time::SystemTime> {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
}

impl Open {
    fn new(song: Song, path: Option<PathBuf>) -> Open {
        let bank = bank(&song);
        let editor = Editor::new(song);
        Open { saved: editor.revision(), editor, bank, stamp: path.as_deref().and_then(mtime), path }
    }

    fn call(&mut self, tool: &str, a: &Value) -> Result<String> {
        let s = self.editor.song().settings.clone();
        if (self.bank.rate(), self.bank.processing()) != (s.sample_rate, s.audio_processing) {
            self.bank = bank(self.editor.song());
        }
        let r = match ai::call(&mut self.editor, &self.bank, self.path.as_deref(), tool, a) {
            Work::Now(r) => r.map_err(|e| anyhow!(e)),
            Work::Later(f) => f(&Default::default()).and_then(|r| ai::finish(&mut self.editor, r)).map_err(|e| anyhow!(e)),
        };
        // もう使っていない波形・音色を片付ける
        self.bank.tidy(self.editor.song());
        r
    }
}

/// 音色は、音声編集の環境設定で選んだ GM のファイルで
fn bank(song: &Song) -> Bank {
    let gm = gm::chosen(lemonteavideo_media::ffmpeg_exe::read_setting(gm::KEY).as_ref().and_then(|v| v.as_str()));
    Bank::new(song.settings.sample_rate, song.settings.audio_processing, gm)
}

#[derive(Default)]
pub struct Songs {
    gui: Option<Client>,
    file: Option<Box<Open>>,
    /// 接続が切れた画面（プロセス ID, 開いていた曲）。同じ画面以外には、知らせずにつながない
    lost: Option<(u64, String)>,
}

impl Songs {
    pub fn call(&mut self, name: &str, a: &Value) -> Result<String> {
        match name {
            "connect_song" => {
                self.keep(a)?;
                self.gui = Some(Client::connect(Kind::Song, a["pid"].as_u64())?);
                (self.file, self.lost) = (None, None);
                let pid = self.gui.as_ref().map_or(0, |c| c.pid());
                let others: Vec<String> = link::running(Kind::Song).iter().filter(|i| i["pid"].as_u64() != Some(pid)).map(|i| format!("pid {} \"{}\"", i["pid"], i["title"].as_str().unwrap_or(""))).collect();
                let s = self.ask("song_summary", &json!({}))?;
                return Ok(format!("音声編集の画面 (pid {pid}) につなぎました\n\n{s}{}", if others.is_empty() { String::new() } else { format!("\nほかに起動中の画面: {}", others.join(", ")) }));
            }
            "open_song" => {
                self.keep(a)?;
                let p = PathBuf::from(a["path"].as_str().ok_or_else(|| anyhow!("path がありません"))?);
                let song = io::load(&p).map_err(|e| anyhow!(e))?;
                (self.gui, self.lost) = (None, None);
                let mut o = Open::new(song, Some(p));
                let s = o.call("song_summary", &json!({}))?;
                self.file = Some(Box::new(o));
                return Ok(s);
            }
            "create_song" => {
                self.keep(a)?;
                let mut song = Song { name: a["name"].as_str().unwrap_or_default().into(), ..Default::default() };
                if let Some(r) = a["sample_rate"].as_u64() {
                    if ![44100, 48000, 88200, 96000, 176400, 192000].contains(&r) {
                        bail!("sample_rate は 44100・48000・88200・96000・176400・192000 のどれかです");
                    }
                    song.settings.sample_rate = r as u32;
                }
                if let Some(b) = a["bpm"].as_f64() {
                    song.tempo = vec![lemonteavideo_song::Tempo { at: 0, bpm: b.clamp(10.0, 999.0), ramp: false }];
                }
                (self.gui, self.lost) = (None, None);
                let mut o = Open::new(song, None);
                o.saved = u64::MAX;
                self.file = Some(Box::new(o));
                return Ok("新しい曲を作りました。次は song_guide で書き方を確かめて、edit_song でテンポ・調・コード・トラックを入れてください".into());
            }
            _ => {}
        }
        if self.file.is_none() && self.gui.is_none() {
            if let Some((pid, title)) = &self.lost {
                match Client::connect(Kind::Song, Some(*pid)) {
                    Ok(c) => self.gui = Some(c),
                    Err(_) => bail!("操作していた音声編集の画面 (pid {pid} \"{title}\") との接続が切れています。{name} は実行していません。別の画面・ファイルの曲に掛けないように、connect_song か open_song で相手を選び直し、song_summary で中身を確かめてください"),
                }
                self.lost = None;
                return self.ask(name, a);
            }
            let c = Client::connect(Kind::Song, None).map_err(|e| anyhow!("{e:#}\n画面を使わないなら、open_song か create_song を先に呼んでください"))?;
            self.gui = Some(c);
        }
        self.ask(name, a)
    }

    /// 保存していない変更を、黙って捨てない
    fn keep(&self, a: &Value) -> Result<()> {
        if self.file.as_ref().is_some_and(|o| o.editor.revision() != o.saved) && !a["discard_changes"].as_bool().unwrap_or(false) {
            bail!("開いている曲に、保存していない変更があります。save_song で保存するか、discard_changes=true を指定してください");
        }
        Ok(())
    }

    fn ask(&mut self, name: &str, a: &Value) -> Result<String> {
        if let Some(o) = &mut self.file {
            return match name {
                "save_song" => {
                    let p = a["path"].as_str().map(PathBuf::from).or(o.path.clone()).ok_or_else(|| anyhow!("まだ保存していない曲です。path を指定してください"))?;
                    let over = a["overwrite"].as_bool().unwrap_or(false);
                    ai::check_save(o.editor.song(), &p, o.path.as_deref(), over).map_err(|e| anyhow!(e))?;
                    if !over && o.path.as_deref() == Some(p.as_path()) && o.stamp.is_some() && mtime(&p).is_some_and(|t| Some(t) != o.stamp) {
                        bail!("{} は、開いたあとで、ほかの画面かソフトが保存しています。その変更を消してよければ overwrite=true を、残すなら別の path を指定してください", p.display());
                    }
                    io::save(o.editor.song(), &p).map_err(|e| anyhow!(e))?;
                    let s = format!("保存しました: {}", p.display());
                    o.stamp = mtime(&p);
                    (o.path, o.saved) = (Some(p), o.editor.revision());
                    Ok(s)
                }
                "play_song" => bail!("play_song は、音声編集の画面につないだときだけ使えます (connect_song)"),
                _ => o.call(name, a),
            };
        }
        let c = self.gui.as_mut().ok_or_else(|| anyhow!("曲が開かれていません"))?;
        match c.call(name, a) {
            Ok(v) => Ok(v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string())),
            Err(e) => {
                // 画面が閉じられた: 次に呼ばれたときに、つなぎ直す
                if e.to_string().contains("接続が切れました") || e.downcast_ref::<std::io::Error>().is_some() {
                    self.lost = self.gui.take().map(|c| (c.pid(), c.info["title"].as_str().unwrap_or("").to_string()));
                }
                Err(e)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_song_is_made_and_saved_without_a_window() {
        let dir = std::env::temp_dir().join(format!("ltv-mcp-song-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut s = Songs::default();
        let mut go = |n: &str, a: Value| s.call(n, &a);
        go("create_song", json!({"name": "試し", "bpm": 100})).unwrap();
        go("edit_song", json!({"commands": [{"op": "add_track", "track": {"name": "ピアノ", "kind": "notes", "source": {"type": "synth", "preset": "soft_lead"}}}]})).unwrap();
        go("write_notes", json!({"track_id": "t1", "bar": 1, "notes": "[C4 E4 G4]:4"})).unwrap();
        assert!(go("save_song", json!({})).is_err());
        // 保存していない変更は、黙って捨てない
        assert!(go("create_song", json!({})).unwrap_err().to_string().contains("discard_changes"));
        let p = dir.join("a.ltvsong");
        go("save_song", json!({"path": p.to_string_lossy()})).unwrap();
        go("create_song", json!({})).unwrap();
        let t = go("open_song", json!({"path": p.to_string_lossy(), "discard_changes": true})).unwrap();
        assert!(t.contains("試し") && t.contains("音符 3 個") && t.contains("100"), "{t}");
        assert!(go("play_song", json!({})).is_err());
        // すでにある別のファイル・開いたあとでほかの画面が保存したファイルは、黙って置き換えない
        let q = dir.join("b.ltvsong");
        std::fs::write(&q, "x").unwrap();
        assert!(go("save_song", json!({"path": q.to_string_lossy()})).unwrap_err().to_string().contains("overwrite"));
        assert!(go("save_song", json!({"path": dir.join("a.wav").to_string_lossy()})).is_err());
        go("save_song", json!({})).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(30));
        let text = std::fs::read(&p).unwrap();
        std::fs::write(&p, text).unwrap();
        assert!(go("save_song", json!({})).unwrap_err().to_string().contains("ほかの画面"));
        go("save_song", json!({"overwrite": true})).unwrap();
        go("save_song", json!({})).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        // 名前が、動画編集の道具とぶつからない
        let v = list();
        assert!(v.iter().all(|t| has(t["name"].as_str().unwrap())) && v.len() == OWN.len() + ai::NAMES.len());
    }
}
