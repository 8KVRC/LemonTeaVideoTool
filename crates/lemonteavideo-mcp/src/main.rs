//! lemonteavideo-mcp: AI から lemonteavideo を操作する MCP サーバー（標準入出力・JSON-RPC 2.0）。
//!
//! 使い方（Claude Code の例）:
//!   claude mcp add lemonteavideo -- C:\path\to\lemonteavideo-mcp.exe
//!
//! 編集は `lemonteavideo_core::Command` をそのまま使う（GUI・CLI と同じ操作）。
//! 操作する相手は 2 通り:
//! - 起動中の動画編集の画面（`connect_editor`。`lemonteavideo_mcp::link` で画面に要求を送り、画面のプロジェクトを直接編集する）
//! - プロジェクトファイル（`open_project`。このプロセスの中で開いて編集し、`save_project` で保存する）
//! 標準出力はプロトコル専用。ログは標準エラーへ出す。

mod plugins;
mod song;
mod tools;

use serde_json::{Value, json};
use std::io::{BufRead, Write};

const SUPPORTED_VERSIONS: &[&str] = &["2025-06-18", "2025-03-26", "2024-11-05"];

const INSTRUCTIONS: &str = "lemonteavideo (LemonTea Video Tool) はマルチカメラ動画編集ソフトです。\
動画編集の画面が起動していれば、connect_editor (またはほかのツールを呼ぶと自動で) 画面で開いているプロジェクトを直接操作できます。編集は画面にすぐ反映されます。\
画面を使わずにファイルを編集するなら open_project か create_multicam_project で開きます。まず project_summary で構造を確認してください。\
編集は edit ツールに編集コマンド (JSON) の配列を渡します。変更は save_project で保存するまでファイルに書かれません。\
get_frame で映像の 1 フレームを画像で見られます (カメラの構図の確認など)。\
キャラクターや図解などのベクターのアニメーションは、データだけで作れます (書き方は animation_guide、絵を見るのは view_animation)。\
曲を作る・ミックスする・歌を 1 音ずつ直すときは、音声編集の道具 (connect_song・open_song・create_song から。書き方は song_guide) を使います。曲と動画は別のファイルです。\
時刻は秒の数値 (12.5)、\"h:mm:ss.fff\"、または分数文字列 (\"601/60\") で指定できます。\
文字起こし (get_transcript) を読めば、内容に基づいてマーカー・カット・アングル切り替えを提案・実行できます。\
利用者の求める機能が edit のコマンド・list_effects・list_plugins にないときは、あきらめずに LTV プラグイン (C ABI の DLL。映像のエフェクト・音声の出力・書き出しのあと・素材の読み込み) を作って足せます: \
ltv_plugin_sdk で SDK (ヘッダー・API の説明・見本・ビルドできるひな形) と作り方を受け取り、%LOCALAPPDATA%\\lemonteavideo\\ai_plugins\\<名前>\\source でソースを書いてビルドし、install_ltv_plugin でソースコードと一緒に置きます (ソースは必ず残す)。\
置いたプラグインは利用者が画面の確認で信頼すると使えます (利用者が環境設定で許していれば trust_plugin でも信頼できます)。\
協力者から受け取ったプロジェクトに協力者の AI が作ったプラグインが入っていたら、list_ai_plugins (folder) と get_plugin_source でソースコードを読んで安全か確かめてから信頼してください。";

fn main() {
    // 受け取ったプロジェクトのフォルダに仕込まれた DLL を読まない (どの DLL を読むよりも先に)
    lemonteavideo_media::dll_search::guard();
    // 落ちたとき・パニックしたときにクラッシュレポートを書く (標準出力には何も出さない)
    lemonteavideo_media::crash::install("MCP サーバー");
    lemonteavideo_media::proxy::load_spare_dir();
    let stdin = std::io::stdin();
    let mut stdout = protocol_out();
    let mut server = tools::Server::default();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let msg: Value = match serde_json::from_str(&line) {
            Ok(v) => v,
            Err(e) => {
                write(&mut stdout, &json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": format!("JSON を解析できません: {e}")}}));
                continue;
            }
        };
        if let Some(r) = reply(&mut server, msg) {
            write(&mut stdout, &r);
        }
    }
    // 音声編集の外部のプラグインを使っていれば、片付けてから終える（DLL の後始末で落ちるものがある）
    drop(server);
    lemonteavideo_media::child::end_all();
    lemonteavideo_plugin::live::quit(0, std::time::Duration::from_secs(5));
}

/// 1 行の要求への返事。まとめた要求（配列）には配列で返す（通知だけなら返さない）
fn reply(server: &mut tools::Server, msg: Value) -> Option<Value> {
    let invalid = || json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32600, "message": "要求の形が正しくありません"}});
    match msg {
        Value::Array(v) if v.is_empty() => Some(invalid()),
        Value::Array(v) => {
            let r: Vec<Value> = v.into_iter().filter_map(|m| if m.is_object() { handle(server, m) } else { Some(invalid()) }).collect();
            (!r.is_empty()).then_some(Value::Array(r))
        }
        m if m.is_object() => handle(server, m),
        _ => Some(invalid()),
    }
}

/// プロトコルに使う標準出力。このプロセスの標準出力は標準エラーに付け替える（中で動くプラグインや子のプロセスが標準出力に
/// 文字を出しても、AI との通信に混ざらないように）。付け替えられなければ、標準出力をそのまま使う
fn protocol_out() -> Box<dyn Write> {
    #[cfg(windows)]
    unsafe {
        use std::os::windows::io::{AsHandle, AsRawHandle};
        unsafe extern "system" {
            fn SetStdHandle(which: u32, h: *mut std::ffi::c_void) -> i32;
        }
        unsafe extern "C" {
            fn _dup2(from: i32, to: i32) -> i32;
        }
        const STD_OUTPUT_HANDLE: u32 = -11i32 as u32;
        if let Ok(h) = std::io::stdout().as_handle().try_clone_to_owned() {
            // C の標準出力 (1) を標準エラー (2) に。1 を閉じるときに元のハンドルも閉じるので、写しを取ってから
            _dup2(2, 1);
            SetStdHandle(STD_OUTPUT_HANDLE, std::io::stderr().as_raw_handle());
            return Box::new(std::fs::File::from(h));
        }
    }
    Box::new(std::io::stdout())
}

fn write(out: &mut impl Write, v: &Value) {
    let _ = writeln!(out, "{}", serde_json::to_string(v).unwrap());
    let _ = out.flush();
}

fn handle(server: &mut tools::Server, msg: Value) -> Option<Value> {
    let id = msg.get("id").cloned();
    let method = msg.get("method").and_then(Value::as_str).unwrap_or("").to_string();
    let params = msg.get("params").cloned().unwrap_or(Value::Null);
    // 通知（id なし）には返信しない
    let id = id?;
    let result: Result<Value, (i64, String)> = match method.as_str() {
        "initialize" => {
            let requested = params.get("protocolVersion").and_then(Value::as_str).unwrap_or(SUPPORTED_VERSIONS[0]);
            let version = if SUPPORTED_VERSIONS.contains(&requested) { requested } else { SUPPORTED_VERSIONS[0] };
            Ok(json!({
                "protocolVersion": version,
                "capabilities": { "tools": { "listChanged": false } },
                "serverInfo": { "name": "lemonteavideo", "title": "LemonTea Video Tool (lemonteavideo)", "version": env!("CARGO_PKG_VERSION") },
                "instructions": format!("{INSTRUCTIONS}\n\n{}", lemonteavideo_core::about::agent_note()),
            }))
        }
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": tools::list() })),
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or(json!({}));
            if !tools::list().iter().any(|t| t["name"] == name) {
                Err((-32602, format!("不明なツール: {name}")))
            } else {
                // ツールの失敗はプロトコルエラーではなく isError で返す（AI が読んで修正できるように）
                Ok(match server.call(name, &args) {
                    Ok(r) => {
                        let mut content = vec![json!({ "type": "text", "text": r.text })];
                        if let Some(png) = r.png {
                            content.push(json!({ "type": "image", "data": lemonteavideo_mcp::ops::base64(&png), "mimeType": "image/png" }));
                        }
                        json!({ "content": content, "isError": false })
                    }
                    Err(e) => json!({ "content": [{ "type": "text", "text": format!("エラー: {e:#}") }], "isError": true }),
                })
            }
        }
        "resources/list" => Ok(json!({ "resources": [] })),
        "prompts/list" => Ok(json!({ "prompts": [] })),
        _ => Err((-32601, format!("未対応のメソッド: {method}"))),
    };
    Some(match result {
        Ok(r) => json!({ "jsonrpc": "2.0", "id": id, "result": r }),
        Err((code, message)) => json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } }),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 読むだけの印は、変えるツールには付かない（付いていると、確かめずに動かす AI のアプリがある）
    #[test]
    fn read_only_tools_are_marked() {
        let r = reply(&mut tools::Server::default(), json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"})).unwrap();
        let (mut read, mut write) = (Vec::new(), Vec::new());
        for t in r["result"]["tools"].as_array().unwrap() {
            let v = if t["annotations"]["readOnlyHint"] == true { &mut read } else { &mut write };
            v.push(t["name"].as_str().unwrap().to_string());
        }
        read.sort();
        write.sort();
        assert_eq!(
            read,
            ["about", "animation_guide", "detect_tempo", "editor_state", "export_chapters", "find_song_plugins", "get_animation", "get_frame", "get_plugin_source", "get_song_notes", "get_song_plugin", "get_timeline", "get_transcript", "get_voice_notes", "list_ai_plugins", "list_effects", "list_plugins", "listen_song", "project_summary", "song_guide", "song_summary", "view_animation"]
        );
        assert_eq!(
            write,
            [
                "add_media",
                "add_song_plugin",
                "align_voice",
                "connect_editor",
                "connect_song",
                "create_multicam_project",
                "create_song",
                "edit",
                "edit_song",
                "edit_voice",
                "export_html",
                "export_score",
                "export_song",
                "export_subtitles",
                "export_video",
                "import_audio",
                "import_svg",
                "install_ltv_plugin",
                "ltv_plugin_sdk",
                "make_backing",
                "make_harmony",
                "normalize_clips",
                "open_project",
                "open_song",
                "play_song",
                "playback",
                "redo",
                "save_project",
                "save_song",
                "seek",
                "select_clips",
                "set_song_plugin",
                "slice_media",
                "split_voice",
                "transcribe",
                "transpose_song",
                "trust_plugin",
                "tune_voice",
                "undo",
                "undo_song",
                "write_chords",
                "write_notes",
            ]
        );
    }

    /// まとめた要求には配列 1 つで返す。通知だけなら返さない。形の正しくないものはエラー
    #[test]
    fn batch_replies() {
        let mut s = tools::Server::default();
        let ping = |id: i32| json!({"jsonrpc": "2.0", "id": id, "method": "ping"});
        let note = json!({"jsonrpc": "2.0", "method": "notifications/initialized"});
        let r = reply(&mut s, json!([ping(1), note, ping(2), 5])).unwrap();
        assert_eq!(r.as_array().unwrap().iter().map(|x| x["id"].clone()).collect::<Vec<_>>(), [json!(1), json!(2), Value::Null]);
        assert_eq!(r[2]["error"]["code"], -32600);
        assert_eq!(reply(&mut s, json!([note])), None);
        assert_eq!(reply(&mut s, json!([])).unwrap()["error"]["code"], -32600);
        assert_eq!(reply(&mut s, ping(3)).unwrap()["id"], 3);
    }
}
