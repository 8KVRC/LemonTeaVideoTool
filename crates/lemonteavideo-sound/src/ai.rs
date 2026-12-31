//! AI (MCP) から曲を操作する道具。音声編集の画面と、MCP サーバー（ファイルを直接編集するとき）の両方が使う。
//!
//! 編集は `lemonteavideo_song::Op` をそのまま使う。時間のかかるもの（歌を調べる・鳴らして測る・書き出す）は `Later` を返し、
//! 呼ぶ側が別のスレッドで動かしてから、返ってきたコマンドを適用する。返事は日本語。

use crate::bank::Bank;
use crate::export;
use crate::level::{self, Aim};
use crate::render::{Span, Target, render};
use crate::slicer::{self, How};
use crate::{ai_plugs, fx, synth};
use lemonteavideo_song::edit::ClipChange;
use lemonteavideo_song::limits::LAST_BAR;
use lemonteavideo_song::model::{AudioClip, Clip, Fx, Processing, Source, Track, TrackKind, Voice, VoiceNote};
use lemonteavideo_song::sing::{Part, Tune, harmony_clip, moved, part_of, tuned};
use lemonteavideo_song::slicer::{FIRST, SECS, Slice, Slicer};
use lemonteavideo_song::{Editor, Note, Op, Song, TICKS, Tick, TimeMap, backing, harmonize, place, theory, theory_names, transpose};
use serde_json::{Value, json};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

type Result<T> = std::result::Result<T, String>;

/// 別のスレッドで動かす仕事。適用するコマンドと、返事
pub type Later = Box<dyn FnOnce(&AtomicBool) -> Result<(Vec<Op>, String)> + Send>;

/// 返事の中の、作ったものの ID に置き換わる所
const CREATED: &str = "{作ったもの}";

/// `Later` の結果を曲に入れて、返事を作る
pub fn finish(editor: &mut Editor, (ops, text): (Vec<Op>, String)) -> Result<String> {
    if ops.is_empty() {
        return Ok(text);
    }
    let made = editor.apply_all(ops)?.created.join(", ");
    Ok(text.replace(CREATED, &made))
}

pub enum Work {
    Now(Result<String>),
    Later(Later),
}

/// 道具の名前（曲を開くもの・画面だけのものは除く）
pub const NAMES: [&str; 26] = ["song_guide", "song_summary", "get_song_notes", "edit_song", "write_notes", "import_audio", "slice_media", "write_chords", "make_backing", "transpose_song", "detect_tempo", "normalize_clips", "undo_song", "split_voice", "align_voice", "get_voice_notes", "tune_voice", "edit_voice", "make_harmony", "listen_song", "export_song", "export_score", ai_plugs::NAMES[0], ai_plugs::NAMES[1], ai_plugs::NAMES[2], ai_plugs::NAMES[3]];

/// 道具の一覧（MCP の形）
pub fn tools() -> Vec<Value> {
    let t = |name: &str, about: &str, props: Value, need: &[&str]| json!({"name": name, "description": about, "inputSchema": {"type": "object", "properties": props, "required": need}});
    let range = json!({"type": "integer", "description": "小節の番号 (1 から)"});
    let ids = json!({"type": "array", "items": {"type": "integer"}, "description": "音の番号 (省くと全部)"});
    vec![
        t("song_guide", "曲の編集の書き方: 編集コマンドの一覧、時刻の数え方、選べる音色とエフェクト、write_notes の書き方。作曲・ミックスを始める前に読む。", json!({}), &[]),
        t("song_summary", "開いている曲の全体: テンポ・拍子・調・場面・コード・トラック (ID、音色、音量、エフェクト、クリップ)・マスター。クリップがとても多い曲では、トラックごとに初めの方だけを出す。track_ids を渡すと、そのトラックのクリップを全部出す。", json!({"track_ids": {"type": "array", "items": {"type": "string"}}}), &[]),
        t("get_song_notes", "音符を読む。1 行に 1 つ: 番号、小節.拍、長さ (拍)、高さ、強さ、歌詞。", json!({"track_id": {"type": "string"}, "clip_id": {"type": "string", "description": "track_id の代わりに、1 つのクリップだけ"}, "from_bar": range, "to_bar": range}), &[]),
        t("edit_song", "編集コマンド (song_guide) の配列を順に適用する。1 回の呼び出しが取り消し 1 回分で、1 つでも失敗したら何も変わらない。作ったものの ID を返す。", json!({"commands": {"type": "array", "items": {"type": "object"}}}), &["commands"]),
        t(
            "write_notes",
            "メロディー・伴奏・ドラムを、短い文字で書いて入れる。例: \"C4:1 D4:0.5 E4:0.5 | [C4 E4 G4]:2 r:2\"。高さ:長さ (拍)、r は休み、[ ] は和音、! で強さ (C4:1!100)、\" \" で歌詞 (C4:1\"ら\")、| は無視。長さを省くと前と同じ。\
             ドラムは kick・snare・hat・openhat・clap・rim・tom1〜3・crash・ride の名前も使える。notes を配列にすると、同じ所から始まる何本かの線になる (ドラムのキックとハイハットなど)。\
             その場所にクリップがなければ作り、足りなければ伸ばす。",
            json!({
                "track_id": {"type": "string"},
                "bar": range,
                "beat": {"type": "number", "description": "始まりの拍 (1 から。小数でもよい。はじめは 1)"},
                "notes": {"description": "音符の文字か、その配列"},
                "velocity": {"type": "integer", "description": "強さ (1〜127。はじめは 96)"},
                "repeat": {"type": "integer", "description": "同じものを続けて入れる回数 (はじめは 1)"},
                "replace": {"type": "boolean", "description": "書く範囲に前からある音符を消してから入れる"}
            }),
            &["track_id", "bar", "notes"],
        ),
        t(
            "import_audio",
            "音声ファイル (パラの WAV・FLAC・WavPack・MP3 など) を、1 つずつ別のトラックに足す。ミックスを始めるときは、まずこれで素材を全部足してから、listen_song で測る。フォルダを渡すと、中の音声ファイルを名前の順に足す (フォルダの中のフォルダは見ない)。元のファイルは変えない。",
            json!({"paths": {"type": "array", "items": {"type": "string"}, "description": "音声ファイルかフォルダの絶対パス"}, "at": {"type": "integer", "description": "置く時刻 (tick。はじめは 0 = 曲の頭)"}}),
            &["paths"],
        ),
        t(
            "slice_media",
            "動画・音声のファイルを細かく切り分けて、鍵 (音の高さ) に 1 つずつ割り当てたトラック (スライサー) を作る。write_notes でその鍵を書くと、切り分けた音が鳴る。動画なら、映像も音符に合わせて切り替わり、曲を動画編集に読み込むと、その映像のグループができる。\
             how は onsets (はじめ: 言い始め・打つ音などで切る。detail 0〜100 で細かさ、はじめは 50)・sounding (音のある所だけ。gap 秒より短い静かな所では分けない、はじめは 0.15)・equal (count 個の同じ長さに)・beats (曲のテンポの beats 拍ごとに、はじめは 1)。from・to で、素材の中の範囲 (秒) を決められる。\
             track_id にスライサーのトラックを渡すと、そこに足す (同じ範囲を切り直すと、入れ替わる)。melody を true にすると、from〜to を 1 つの音として、鍵盤の高さに合わせて弾けるトラックを作る (もとの高さは調べて合わせる)。返事に、鍵ごとの範囲・大きさ・高さを書く。",
            json!({"path": {"type": "string", "description": "動画・音声のファイルの絶対パス"}, "media": {"type": "string", "description": "path の代わりに、曲の素材の ID"}, "track_id": {"type": "string"}, "name": {"type": "string", "description": "新しいトラックの名前"}, "from": {"type": "number"}, "to": {"type": "number"}, "how": {"type": "string", "enum": ["onsets", "sounding", "equal", "beats"]}, "detail": {"type": "number"}, "gap": {"type": "number"}, "count": {"type": "integer"}, "beats": {"type": "number"}, "melody": {"type": "boolean"}}),
            &[],
        ),
        t(
            "write_chords",
            "コードを並べる。chords は \"C G/B Am F,G\" のような文字 (1 つ 1 小節。「,」で 1 小節を分ける) か、よくある進行の ID (song_guide の一覧。曲の調に合わせて移る)。to_bar まで、くり返して並べる。前からあるコードは、その範囲だけ入れ替わる。chords の代わりに melody_track_id を渡すと、そのトラックのメロディー (音符か、split_voice で分けた歌) に合うコードを自動で付ける。from_audio を true にすると、音声 (clip_id の伴奏など。省くと曲全体を鳴らして) から、鳴っているコードと調 (途中の転調も) を聞き取る。曲のテンポと小節の頭を、先に音声に合わせておく。",
            json!({"chords": {"type": "string"}, "from_audio": {"type": "boolean"}, "clip_id": {"type": "string", "description": "from_audio で聞き取る音声のクリップ"}, "melody_track_id": {"type": "string"}, "per_bar": {"type": "integer", "enum": [1, 2], "description": "メロディーから付けるときの、1 小節のコードの数 (はじめは 1)"}, "seventh": {"type": "boolean", "description": "メロディーから付けるとき、7 の音を足したコードにする"}, "from_bar": range, "to_bar": range}),
            &[],
        ),
        t(
            "make_backing",
            "コードと場面 (イントロ・A メロ・サビなど) に合わせて、伴奏のトラックを作る。先にコードと場面を入れておく。style は song_guide の一覧。同じ役の伴奏が前にあれば、その範囲だけを作り直す (音色と音量・範囲の外・手で直したクリップはそのまま)。seed を変えると、少し違うものになる。",
            json!({"style": {"type": "string"}, "parts": {"type": "array", "items": {"type": "string", "enum": ["drums", "bass", "chords", "pad", "arp"]}}, "from_bar": range, "to_bar": range, "seed": {"type": "integer"}}),
            &["style", "parts"],
        ),
        t(
            "transpose_song",
            "トランスポーズ (キー変更): 曲全体の音符・コード・調・音声の高さを、まとめて動かす。ドラムは動かさない。track_ids を渡すと、そのトラックだけ (コードと調はそのまま)。",
            json!({"semitones": {"type": "integer", "description": "上げる半音の数 (下げるなら負)"}, "track_ids": {"type": "array", "items": {"type": "string"}}, "audio": {"type": "boolean", "description": "音声のクリップも動かす (はじめは true)"}}),
            &["semitones"],
        ),
        t(
            "detect_tempo",
            "音声クリップのテンポ (BPM) と、拍・小節の頭の位置を調べる (曲は変えない)。曲のテンポにするなら、返ってきた BPM で set_tempo を送り、クリップの at を小節の頭に合わせる。",
            json!({"clip_id": {"type": "string"}}),
            &["clip_id"],
        ),
        t(
            "normalize_clips",
            "音声のクリップの音量をそろえる (ノーマライズ)。ファイルは変えずに、クリップの音量 (gain_db) だけを決める。clip_ids か track_ids (そのトラックの全部) を渡す。to は peak (はじめ: いちばん大きい所を target dB に。はじめは -1) か loudness (聞こえる大きさを target LUFS に。はじめは -18。いちばん大きい所が -1 dB を超えるなら、そこまで)。together を true にすると、全部を同じだけ変えて、クリップの間の大きさの差を残す。",
            json!({"clip_ids": {"type": "array", "items": {"type": "string"}}, "track_ids": {"type": "array", "items": {"type": "string"}}, "to": {"type": "string", "enum": ["peak", "loudness"]}, "target": {"type": "number"}, "together": {"type": "boolean"}}),
            &[],
        ),
        t("undo_song", "曲の編集を 1 つ取り消す (redo を true にすると、やり直す)。", json!({"redo": {"type": "boolean"}}), &[]),
        t("split_voice", "歌 (1 つずつ鳴る音) の音声クリップを調べて、1 音ずつに分ける。分けたあとは get_voice_notes・tune_voice・edit_voice・make_harmony が使える。直した音は残る。", json!({"clip_id": {"type": "string"}}), &["clip_id"]),
        t(
            "align_voice",
            "歌のクリップを、伴奏 (ほかのトラックの音) の拍と和音に合う位置へ動かす。歌と伴奏を別々に渡されて、頭がそろっていないときに。いちばん合いそうな位置に置いて、候補を合い方の順に返す。8 分音符 1 つ分の違いは僅差になりやすいので、利用者に聞いてもらって、違えば pick か shift で変える (早く聞こえるか、遅く聞こえるかを尋ねると早い)。",
            json!({"clip_id": {"type": "string"}, "pick": {"type": "integer", "description": "何番目の候補に置くか (1 から。はじめは 1)"}, "shift": {"type": "number", "description": "候補を使わずに、今の位置から動かす秒 (負なら早める)"}, "range": {"type": "number", "description": "探す範囲: 前後の秒 (はじめは 8)"}}),
            &["clip_id"],
        ),
        t("get_voice_notes", "分けた歌の音を読む。1 行に 1 つ: 番号、始まり (小節.拍)、長さ (拍)、鳴る高さとセントのずれ、もとの高さ、変えた値。", json!({"clip_id": {"type": "string"}, "from_bar": range, "to_bar": range}), &["clip_id"]),
        t(
            "tune_voice",
            "歌の音程をまとめて整える。to は melody (おすすめ: 前後の流れ・調・コードから、本来歌おうとした音を推定する。自信のない音は動かし方を弱める。先に曲の調とコードを決めておくほど当たる)・scale (曲の調の音)・semitone (いちばん近い半音)。strength は 0〜1 (1 でぴったり。自然に残すなら 0.6〜0.8)。vibrato・drift は、ビブラートとゆっくりした揺れの量 (1 でもとのまま、0 でなくす)。",
            json!({"clip_id": {"type": "string"}, "ids": ids, "to": {"type": "string", "enum": ["melody", "scale", "semitone"]}, "strength": {"type": "number"}, "vibrato": {"type": "number"}, "drift": {"type": "number"}}),
            &["clip_id"],
        ),
        t(
            "edit_voice",
            "歌の音を 1 つずつ直す。set は [{id, note (\"A4\" か MIDI の番号。小数は半音の間), shift_ms (始まりのずれ), scale (長さの割合), vibrato, drift, formant (声の太さ。半音), gain_db, mute}]。書いた値だけが変わる。",
            json!({"clip_id": {"type": "string"}, "set": {"type": "array", "items": {"type": "object"}}}),
            &["clip_id", "set"],
        ),
        t(
            "make_harmony",
            "分けた歌から、曲の調・コードと、伴奏で実際に鳴っている音に合わせたハモリを、新しいトラックに作る。先に、曲の調 (set_keys) とコード (write_chords) を入れておくほど合う。伴奏とぶつかるかもしれない音があれば、番号を返す。サビだけなどに付けるときは、bars で小節の範囲を渡す (いくつでも)。",
            json!({"clip_id": {"type": "string"}, "part": {"type": "string", "enum": ["octave_up", "fifth_up", "third_up", "third_down", "fourth_down", "sixth_down", "octave_down"]}, "bars": {"type": "array", "items": {"type": "array", "items": {"type": "integer"}}, "description": "付ける範囲: [[始まりの小節, 終わりの小節], ...] (1 から。省くと全部)"}, "gain_db": {"type": "number", "description": "もとの歌に対する音量 (はじめは -12)"}, "pan": {"type": "number", "description": "左右 (-100〜100。はじめは 35)"}}),
            &["clip_id", "part"],
        ),
        t(
            "listen_song",
            "曲を鳴らして測る (音は出さない)。マスターのラウドネス・ピーク・低音 / 中音 / 高音の割合と、トラックごとの大きさを返す。ミックスの前後に比べる。",
            json!({"from_bar": range, "to_bar": range}),
            &[],
        ),
        t(
            "export_song",
            "曲を書き出す (曲で使っている素材と同じファイルには書かない)。formats は wav (32-bit float)・aiff (24-bit)・flac (24-bit)・wavpack (32-bit float)・opus・opus_small・aac・mp3 の配列 (曲を鳴らすのは 1 回)。ふつうは、全部を混ぜて 1 つにする (ミックスダウン)。stems を true にすると、代わりに、鳴っているトラックごとのファイル (パラ) を wav・aiff・flac・wavpack で作る (ソロは外して書き出す)。",
            json!({"folder": {"type": "string"}, "name": {"type": "string"}, "formats": {"type": "array", "items": {"type": "string"}}, "stems": {"type": "boolean"}, "wav_tags": {"type": "boolean", "description": "WAV にも曲の情報 (set_tags) を入れる (はじめは true。ほかの形式には、いつも入れる)"}, "overwrite": {"type": "boolean", "description": "同じ名前のファイルがあれば置き換える (はじめは false で、断る)"}}),
            &["folder", "formats"],
        ),
        t(
            "export_score",
            "曲を楽譜にして、PDF か SVG に書き出す (path の拡張子で決まる。SVG は、何ページもあればページごとのファイル)。音符のトラックと、1 音ずつに分けた歌を書く。歌詞 (音符の lyric) は五線の下に、コード名は上に入る。",
            json!({"path": {"type": "string"}, "overwrite": {"type": "boolean", "description": "すでにあるファイルを置き換える"}, "track_ids": {"type": "array", "items": {"type": "string"}, "description": "書くトラック (省くと全部)"}, "title": {"type": "string", "description": "題名 (はじめは曲の名前)"}, "author": {"type": "string"}, "lyrics": {"type": "boolean", "description": "歌詞を入れる (はじめは true)"}, "chords": {"type": "boolean", "description": "コード名を入れる (はじめは true)"}}),
            &["path"],
        ),
    ]
    .into_iter()
    .chain(ai_plugs::tools())
    .collect()
}

pub fn call(editor: &mut Editor, bank: &Bank, path: Option<&Path>, tool: &str, a: &Value) -> Work {
    if let Some(w) = ai_plugs::call(editor, bank, tool, a) {
        return w;
    }
    let song = editor.song().clone();
    let r = match tool {
        "song_guide" => Ok(guide()),
        "song_summary" => {
            let only: Option<Vec<&str>> = a["track_ids"].as_array().map(|v| v.iter().filter_map(|v| v.as_str()).collect());
            if let Some(id) = only.iter().flatten().find(|id| song.track(id).is_none()) {
                return Work::Now(Err(format!("トラック {id} がありません")));
            }
            Ok(summary(&song, path, only.as_deref()))
        }
        "get_song_notes" => song_notes(&song, a),
        "edit_song" => edit(editor, a),
        "write_notes" => write(editor, a),
        "import_audio" => import_audio(editor, a),
        "slice_media" => match slice_media(editor, bank.clone(), a) {
            Ok(f) => return Work::Later(f),
            Err(e) => Err(e),
        },
        "write_chords" if a["from_audio"].as_bool() == Some(true) => {
            let c = if a["clip_id"].is_string() { clip(&song, a).map(Some) } else { Ok(None) };
            match c {
                Ok(c) => return Work::Later(hear(song.clone(), bank.clone(), c)),
                Err(e) => Err(e),
            }
        }
        "write_chords" => chords(editor, a),
        "make_backing" => make_backing(editor, a),
        "transpose_song" => transpose_song(editor, a),
        "detect_tempo" => match clip(&song, a) {
            Ok(c) => return Work::Later(tempo_of(song.clone(), bank.clone(), c)),
            Err(e) => Err(e),
        },
        "normalize_clips" => match normalize(song.clone(), bank.clone(), a) {
            Ok(f) => return Work::Later(f),
            Err(e) => Err(e),
        },
        "undo_song" => {
            let redo = a["redo"].as_bool().unwrap_or(false);
            editor.end_live();
            Ok(match (if redo { editor.redo() } else { editor.undo() }, redo) {
                (Some(w), true) => format!("やり直しました: {w}"),
                (Some(w), false) => format!("取り消しました: {w}"),
                (None, _) => "これ以上ありません".into(),
            })
        }
        "split_voice" => match clip(&song, a) {
            Ok(c) => return Work::Later(split(song.clone(), bank.clone(), c)),
            Err(e) => Err(e),
        },
        "align_voice" => match align_voice(song.clone(), bank.clone(), a) {
            Ok(f) => return Work::Later(f),
            Err(e) => Err(e),
        },
        "get_voice_notes" => voice(&song, a).map(|(c, x, v)| voice_list(&song, &c, &x, &v, a)),
        "tune_voice" => tune(editor, a),
        "edit_voice" => edit_voice(editor, a),
        "make_harmony" => match harmony(song.clone(), bank.clone(), a) {
            Ok(f) => return Work::Later(f),
            Err(e) => Err(e),
        },
        "listen_song" => match range(&song, a) {
            Ok(r) => return Work::Later(listen(song.clone(), bank.clone(), r)),
            Err(e) => Err(e),
        },
        "export_score" => export_score(&song, a),
        "export_song" => match export_job(&song, a) {
            Ok(files) => return Work::Later(export(song.clone(), bank.clone(), files)),
            Err(e) => Err(e),
        },
        _ => Err(format!("不明な道具 {tool}")),
    };
    Work::Now(r)
}

fn text<'a>(a: &'a Value, k: &str) -> Result<&'a str> {
    a[k].as_str().ok_or_else(|| format!("{k} がありません"))
}

fn clip(song: &Song, a: &Value) -> Result<Arc<Clip>> {
    let id = text(a, "clip_id")?;
    song.clip(id).cloned().ok_or_else(|| format!("クリップ {id} がありません"))
}

/// `from_bar`〜`to_bar`（どちらも含む）の拍
/// 小節の番号（1 から）。なければ None
fn bar_no(v: &Value, key: &str) -> Result<Option<i64>> {
    match v {
        Value::Null => Ok(None),
        v => v.as_i64().filter(|b| (1..=LAST_BAR as i64).contains(b)).map(Some).ok_or_else(|| format!("{key} は、1〜{LAST_BAR} の小節の番号です")),
    }
}

fn range(song: &Song, a: &Value) -> Result<Option<(Tick, Tick)>> {
    let (f, t) = (bar_no(&a["from_bar"], "from_bar")?, bar_no(&a["to_bar"], "to_bar")?);
    if f.is_none() && t.is_none() {
        return Ok(None);
    }
    let map = song.map();
    let from = f.unwrap_or(1);
    let last = map.bar_beat((song.end(&map) - 1).max(0)).0 + 1;
    let to = t.unwrap_or(last.max(from));
    if to < from {
        return Err("from_bar は to_bar より前にしてください".into());
    }
    Ok(Some((map.bar_start(from - 1), map.bar_start(to))))
}

/// 小節.拍（どちらも 1 から）
fn place(map: &TimeMap, t: Tick) -> String {
    let (bar, _, _) = map.bar_beat(t);
    let start = map.bar_start(bar);
    format!("{}.{}", bar + 1, num((t - start) as f64 / map.meter(t).beat_len() as f64 + 1.0))
}

fn num(v: f64) -> String {
    let s = format!("{v:.3}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

fn beats(t: Tick) -> String {
    num(t as f64 / TICKS as f64)
}

fn source(s: &Source) -> String {
    match s {
        Source::Synth { preset, values } => format!("synth:{preset}{}", if values.is_empty() { String::new() } else { format!(" {}", json!(values)) }),
        Source::Gm { drums: true, .. } => "gm:ドラム".into(),
        Source::Gm { program, .. } => format!("gm:{program} ({})", theory_names::gm(*program)),
        Source::File { path, bank, program, .. } => format!("file:{path} bank {bank} program {program}"),
        Source::Plugin { plugin } => ai_plugs::brief(plugin),
        // スライスは多いので、鍵の範囲と設定だけ
        Source::Slicer { slicer: p } => {
            let keys = |f: fn(u8, u8) -> u8, i: usize| p.slices.iter().map(|s| s.keys[i]).reduce(f).unwrap_or(0);
            let mut v = json!(p.as_ref());
            v.as_object_mut().map(|m| m.remove("slices"));
            format!("slicer: {} スライス (鍵 {}〜{}) {v}", p.slices.len(), keys(u8::min, 0), keys(u8::max, 1))
        }
        s => json!(s).to_string(),
    }
}

fn inserts(v: &[lemonteavideo_song::model::Insert]) -> String {
    v.iter()
        .map(|i| {
            let f = match &i.fx {
                Fx::Builtin { kind, values } => format!("{kind}{}", if values.is_empty() { String::new() } else { json!(values).to_string() }),
                Fx::Plugin(p) => ai_plugs::brief(p),
            };
            format!("#{} {f}{}", i.id, if i.on { "" } else { " (オフ)" })
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// 曲の全体。`only` があれば、そのトラックだけを、クリップも全部
pub fn summary(song: &Song, path: Option<&Path>, only: Option<&[&str]>) -> String {
    let map = song.map();
    let mut s = String::new();
    let end = song.end(&map);
    let _ = writeln!(s, "曲「{}」 {}", song.name, path.map_or("(まだ保存していない)".into(), |p| p.display().to_string()));
    let _ = writeln!(s, "{} Hz・内部処理 {}・長さ {} 小節 ({:.1} 秒)", song.settings.sample_rate, if song.settings.audio_processing == Processing::Float64 { "64-bit float" } else { "32-bit float" }, map.bar_beat((end - 1).max(0)).0 + 1, map.secs(end as f64));
    if !song.tags.is_empty() || song.cover.is_some() {
        let _ = writeln!(s, "曲の情報: {}{}", song.tags.iter().map(|(k, v)| format!("{k} = {v}")).collect::<Vec<_>>().join("、"), song.cover.as_ref().map_or(String::new(), |c| format!(" (ジャケット: {})", c.path)));
    }
    let list = |v: Vec<String>| if v.is_empty() { "なし".to_string() } else { v.join(", ") };
    let _ = writeln!(s, "テンポ: {}", list(song.tempo.iter().map(|t| format!("{} から {}", place(&map, t.at), num(t.bpm))).collect()));
    let _ = writeln!(s, "拍子: {}", list(song.meter.iter().map(|m| format!("{} 小節から {}/{}", m.bar + 1, m.num, m.den)).collect()));
    let _ = writeln!(s, "調: {}", list(song.keys.iter().map(|k| format!("{} から {}", place(&map, k.at), k.key.label())).collect()));
    if theory::middle() != 4 {
        let _ = writeln!(s, "音の名前: 画面では真ん中のド (60) を {} と表示している。この道具では、いつも C4 と書く", theory::shown(60, false));
    }
    let _ = writeln!(s, "場面: {}", list(song.sections.iter().map(|x| format!("{} から {}", place(&map, x.at), if x.name.is_empty() { json!(x.kind).as_str().unwrap_or("").to_string() } else { x.name.clone() })).collect()));
    let _ = writeln!(s, "コード: {}", list(song.chords.iter().map(|c| format!("{} {} ({} 拍)", place(&map, c.at), c.chord.name(song.key_at(c.at).flats()), beats(c.len))).collect()));
    let _ = writeln!(s, "トラック (上から):");
    // クリップがとても多ければ、トラックごとに初めの方だけ（読む側の負担にならないように）
    let few = only.is_none() && song.tracks.iter().map(|t| t.clips.len()).sum::<usize>() > 150;
    for t in song.tracks.iter().filter(|t| only.is_none_or(|v| v.contains(&t.id.as_str()))) {
        let kind = match t.kind {
            TrackKind::Notes => "楽器",
            TrackKind::Audio => "音声",
            TrackKind::Bus => "バス",
        };
        let c = &t.channel;
        let _ = write!(s, "- {} 「{}」 {kind}", t.id, t.name);
        if t.kind == TrackKind::Notes {
            // スライサーは、名指しされたときだけ、スライスも全部
            let full = t.slicer().is_some() && only.is_some_and(|o| o.contains(&t.id.as_str()));
            let _ = write!(s, " 音色 {}", if full { json!(t.source).to_string() } else { source(&t.source) });
        }
        let _ = write!(s, " / 音量 {} dB 左右 {}", num(c.gain_db), num(c.pan));
        for (on, w) in [(c.mute, "ミュート"), (c.solo, "ソロ"), (c.cue, "自分だけ")] {
            if on {
                let _ = write!(s, " {w}");
            }
        }
        if !c.inserts.is_empty() {
            let _ = write!(s, " / エフェクト {}", inserts(&c.inserts));
        }
        if !c.sends.is_empty() {
            let _ = write!(s, " / センド {}", c.sends.iter().map(|x| format!("{} へ {} dB", x.to, num(x.gain_db))).collect::<Vec<_>>().join(", "));
        }
        if let Some(o) = &c.output {
            let _ = write!(s, " / 出力先 {o}");
        }
        if !t.lanes.is_empty() {
            let _ = write!(s, " / オートメーション {} (ある値は、つまみではなくこちらが効く)", t.lanes.iter().map(|l| format!("{} {} 点{}", l.param, l.points.len(), if l.on { "" } else { " オフ" })).collect::<Vec<_>>().join(", "));
        }
        s.push('\n');
        let shown = if few && t.clips.len() > 4 { 2 } else { t.clips.len() };
        for c in &t.clips[..shown] {
            let _ = write!(s, "  - クリップ {} {}〜{}", c.id, place(&map, c.at), place(&map, c.end(&map)));
            let _ = match (c.as_notes(), c.as_audio()) {
                (Some(n), _) => writeln!(s, " 音符 {} 個{}", n.list.len(), n.cycle.map_or(String::new(), |k| format!(" ({} 拍ごとにくり返し)", beats(k)))),
                (_, Some(a)) => writeln!(s, " 音声 {} {:.2}〜{:.2} 秒{}{}", song.media(&a.media).map_or("", |m| m.path.as_str()), a.from, a.from + a.secs, if a.pitch != 0.0 { format!(" 音程 {}", num(a.pitch)) } else { String::new() }, a.voice.as_ref().map_or(String::new(), |v| format!(" 1 音ずつに分けてある ({} 個)", v.notes.len())) + &if a.takes.len() > 1 { format!(" テイク {} を鳴らす (0〜{} の {} 個)", a.take, a.takes.len() - 1, a.takes.len()) } else { String::new() }),
                _ => writeln!(s),
            };
        }
        if let (Some(a), Some(b)) = (t.clips.get(shown), t.clips.last()) {
            let _ = writeln!(s, "  - ほか {} 個のクリップ ({}〜{})。track_ids を渡すと全部出す", t.clips.len() - shown, place(&map, a.at), place(&map, b.end(&map)));
        }
    }
    let _ = writeln!(s, "マスター: 音量 {} dB{}", num(song.master.gain_db), if song.master.inserts.is_empty() { String::new() } else { format!(" / エフェクト {}", inserts(&song.master.inserts)) });
    s
}

fn song_notes(song: &Song, a: &Value) -> Result<String> {
    let map = song.map();
    let r = range(song, a)?;
    let list: Vec<(Arc<Track>, Arc<Clip>)> = if a["clip_id"].is_string() {
        let c = clip(song, a)?;
        let (t, _) = song.find_clip(&c.id).ok_or("クリップがありません")?;
        vec![(song.tracks[t].clone(), c)]
    } else {
        let id = text(a, "track_id").map_err(|_| "track_id か clip_id を指定してください".to_string())?;
        let t = song.track(id).ok_or_else(|| format!("トラック {id} がありません"))?;
        t.clips.iter().map(|c| (t.clone(), c.clone())).collect()
    };
    let mut s = String::new();
    for (t, c) in list {
        let Some(n) = c.as_notes() else { continue };
        let flat = song.key_at(c.at).flats();
        let _ = writeln!(s, "クリップ {} ({}〜{})", c.id, place(&map, c.at), place(&map, c.end(&map)));
        for x in n.list.iter().filter(|x| r.is_none_or(|(p, q)| (p..q).contains(&(c.at + x.at)))) {
            let what = |k: u8| match t.slicer() {
                Some(p) => p.at(k).next().map(|s| s.label()),
                None => theory_names::drum(k).map(str::to_string),
            };
            let name = if t.is_drums() { what(x.key).map_or(x.key.to_string(), |d| format!("{} ({d})", x.key)) } else { theory::note_name(x.key, flat, 4) };
            let _ = writeln!(s, "{} {} {} {name} {}{}{}", x.id, place(&map, c.at + x.at), beats(x.len), x.vel, x.lyric.as_ref().map_or(String::new(), |l| format!(" \"{l}\"")), if x.mute { " (鳴らさない)" } else { "" });
        }
    }
    Ok(if s.is_empty() { "音符はありません".into() } else { format!("番号 小節.拍 長さ (拍) 高さ 強さ 歌詞\n{s}") })
}

fn edit(editor: &mut Editor, a: &Value) -> Result<String> {
    let list = a["commands"].as_array().ok_or("commands (配列) がありません")?;
    let mut ops = Vec::with_capacity(list.len());
    for (i, v) in list.iter().enumerate() {
        let mut v = v.clone();
        // クリップをまるごと編集しているプラグインを、"ara" の書き忘れで、ふつうのエフェクトに戻さない（編集した音でなくなる）
        if v["op"] == "set_inserts"
            && let Some(t) = v["track"].as_str().and_then(|t| editor.song().track(t)).cloned()
            && let Some(new) = v["inserts"].as_array_mut()
        {
            for x in new.iter_mut().filter(|x| x["plugin"].is_object() && x.get("ara").is_none()) {
                let now = t.channel.inserts.iter().any(|o| o.ara && x["id"] == o.id && matches!(&o.fx, Fx::Plugin(p) if x["plugin"]["id"] == *p.id));
                if now {
                    x["ara"] = json!(true);
                }
            }
        }
        let op = serde_json::from_value::<Op>(v).map_err(|e| format!("{} 番目のコマンドを読めません: {e} (書き方は song_guide)", i + 1))?;
        if matches!(&op, Op::SetLane { track, .. } if track == lemonteavideo_song::edit::MASTER) {
            return Err(format!("{} 番目のコマンド: マスターには、オートメーションを付けられません", i + 1));
        }
        ops.push(op);
    }
    if ops.is_empty() {
        return Err("コマンドがありません".into());
    }
    let n = ops.len();
    let o = editor.apply_all(ops)?;
    Ok(format!("{n} 個のコマンドを適用しました{}", if o.created.is_empty() { String::new() } else { format!("。作ったもの: {}", o.created.join(", ")) }))
}

/// `write_notes` の 1 つの音: (始まり, 長さ, 鍵, 強さ, 歌詞)。拍で
type Written = (f64, f64, u8, Option<u8>, Option<String>);

fn drum_key(s: &str) -> Option<u8> {
    Some(match s.to_ascii_lowercase().as_str() {
        "kick" | "bd" => 36,
        "snare" | "sd" => 38,
        "rim" => 37,
        "clap" => 39,
        "hat" | "hh" | "hihat" => 42,
        "pedalhat" => 44,
        "openhat" | "oh" => 46,
        "tom1" => 50,
        "tom2" => 47,
        "tom3" => 43,
        "crash" => 49,
        "ride" => 51,
        "tambourine" => 54,
        "cowbell" => 56,
        _ => return None,
    })
}

/// 音符の文字を読む。返すのは、音と、全体の長さ（拍）
fn parse_line(s: &str) -> Result<(Vec<Written>, f64)> {
    let mut out = Vec::new();
    let (mut at, mut last) = (0.0, 1.0);
    let mut it = s.chars().peekable();
    loop {
        while it.next_if(|c| c.is_whitespace() || matches!(c, '|' | ',')).is_some() {}
        let Some(&c) = it.peek() else { break };
        let mut keys = Vec::new();
        let mut rest = false;
        let word = |it: &mut std::iter::Peekable<std::str::Chars>, stop: &str| {
            let mut w = String::new();
            while let Some(c) = it.next_if(|c| !c.is_whitespace() && !stop.contains(*c)) {
                w.push(c);
            }
            w
        };
        let key = |w: &str| drum_key(w).or_else(|| theory::parse_note(w)).ok_or_else(|| format!("「{w}」を音の高さとして読めません (例: C4・F#3・Bb5・60・kick)"));
        if c == '[' {
            it.next();
            loop {
                while it.next_if(|c| c.is_whitespace() || *c == ',').is_some() {}
                match it.peek() {
                    Some(']') => {
                        it.next();
                        break;
                    }
                    Some(_) => keys.push(key(&word(&mut it, "],"))?),
                    None => return Err("和音の ] がありません".into()),
                }
            }
        } else {
            let w = word(&mut it, ":!\"|,");
            if matches!(w.as_str(), "r" | "R" | "-") { rest = true } else { keys.push(key(&w)?) }
        }
        let number = |it: &mut std::iter::Peekable<std::str::Chars>, w: &str| -> Result<f64> {
            let s = word(it, ":!\"|,");
            let v = match s.split_once('/') {
                Some((a, b)) => a.parse::<f64>().ok().zip(b.parse::<f64>().ok()).map(|(a, b)| a / b),
                None => s.parse().ok(),
            };
            v.filter(|v| *v > 0.0 && *v <= 1e6).ok_or_else(|| format!("{w}「{s}」を読めません"))
        };
        let (mut vel, mut lyric) = (None, None);
        loop {
            match it.peek() {
                Some(':') => {
                    it.next();
                    last = number(&mut it, "長さ")?;
                }
                Some('!') => {
                    it.next();
                    vel = Some(number(&mut it, "強さ")?.clamp(1.0, 127.0) as u8);
                }
                Some('"') => {
                    it.next();
                    let mut l = String::new();
                    loop {
                        match it.next() {
                            Some('"') => break,
                            Some(c) => l.push(c),
                            None => return Err("歌詞の \" が閉じていません".into()),
                        }
                    }
                    lyric = Some(l);
                }
                _ => break,
            }
        }
        if !rest {
            out.extend(keys.into_iter().map(|k| (at, last, k, vel, lyric.clone())));
        }
        at += last;
    }
    Ok((out, at))
}

fn write(editor: &mut Editor, a: &Value) -> Result<String> {
    let song = editor.song().clone();
    let id = text(a, "track_id")?;
    let t = song.track(id).ok_or_else(|| format!("トラック {id} がありません"))?;
    if t.kind != TrackKind::Notes {
        return Err(format!("トラック {id} は、楽器のトラックではありません"));
    }
    let map = song.map();
    let bar = bar_no(&a["bar"], "bar")?.ok_or("bar は 1 からの番号で指定してください")?;
    let first = map.bar_start(bar - 1);
    let from = first + ((a["beat"].as_f64().unwrap_or(1.0) - 1.0).clamp(0.0, 1e6) * map.meter(first).beat_len() as f64).round() as Tick;
    let vel = a["velocity"].as_i64().unwrap_or(96).clamp(1, 127) as u8;
    let lines: Vec<&str> = match &a["notes"] {
        Value::String(s) => vec![s],
        Value::Array(v) => v.iter().map(|s| s.as_str().ok_or("notes は文字か、文字の配列です")).collect::<std::result::Result<_, _>>()?,
        _ => return Err("notes がありません".into()),
    };
    let mut parsed = Vec::new();
    let mut long: f64 = 0.0;
    for l in lines {
        let (v, n) = parse_line(l)?;
        long = long.max(n);
        parsed.extend(v);
    }
    if parsed.is_empty() {
        return Err("音符が 1 つもありません".into());
    }
    let tick = |b: f64| (b * TICKS as f64).round() as Tick;
    let times = a["repeat"].as_u64().unwrap_or(1).clamp(1, 256) as Tick;
    let whole = tick(long);
    let end = from + whole * times;
    // 書く所に掛かっているクリップ。なければ作る（次のクリップの手前まで）
    let old = t.clips.iter().find(|c| c.at <= from && from < c.end(&map) && c.as_notes().is_some_and(|n| n.cycle.is_none()));
    let after = t.clips.iter().map(|c| c.at).filter(|x| *x > from).min();
    let bar_end = { let (s, e) = map.bar_of(end); if s == end { end } else { e } };
    if after.is_some_and(|x| x < end) && old.is_none_or(|c| c.end(&map) < end) {
        return Err(format!("{} から先には、別のクリップがあります。先に動かすか、そのクリップの所へ分けて書いてください", place(&map, after.unwrap_or(end))));
    }
    let stop = after.map_or(bar_end, |x| x.min(bar_end));
    let base = old.map_or(first, |c| c.at);
    let list: Vec<Note> = (0..times)
        .flat_map(|k| parsed.iter().map(move |n| (k, n)))
        .map(|(k, (at, len, key, v, l))| Note { lyric: l.as_deref().map(Into::into), ..Note::new(from - base + whole * k + tick(*at), tick(*len).max(1), *key, v.unwrap_or(vel)) })
        .collect();
    let n = list.len();
    let mut ops = Vec::new();
    match old {
        Some(c) => {
            let x = c.as_notes().ok_or("音符のクリップではありません")?;
            let gone: Vec<u32> = if a["replace"].as_bool().unwrap_or(false) { x.list.iter().filter(|m| (from..end).contains(&(c.at + m.at))).map(|m| m.id).collect() } else { vec![] };
            if stop > c.end(&map) {
                ops.push(Op::SetClips { clips: vec![ClipChange { id: c.id.clone(), len: Some(stop - c.at), ..Default::default() }] });
            }
            let next = x.last_id() + 1;
            ops.push(Op::EditNotes { clip: c.id.clone(), add: list.into_iter().enumerate().map(|(i, m)| Note { id: next + i as u32, ..m }).collect(), set: vec![], remove: gone });
        }
        None => ops.push(Op::AddClips { track: id.into(), clips: vec![Clip::notes(base, stop - base, list)] }),
    }
    let o = editor.apply_all(ops)?;
    let clip = old.map(|c| c.id.clone()).or(o.created.into_iter().next()).unwrap_or_default();
    Ok(format!("音符を {n} 個入れました (クリップ {clip}、{}〜{})", place(&map, from), place(&map, end)))
}

/// 音声として足すファイル（フォルダの中から拾うもの）
const AUDIO_EXTS: [&str; 16] = ["wav", "aif", "aiff", "flac", "wv", "mp3", "m4a", "aac", "ogg", "opus", "w64", "caf", "tta", "ape", "wma", "mka"];

fn import_audio(editor: &mut Editor, a: &Value) -> Result<String> {
    let mut files: Vec<PathBuf> = Vec::new();
    for p in a["paths"].as_array().ok_or("paths は配列です")?.iter().filter_map(|p| p.as_str()).map(PathBuf::from) {
        if p.is_dir() {
            let mut v: Vec<PathBuf> = std::fs::read_dir(&p).map_err(|e| format!("{}: {e}", p.display()))?.flatten().map(|e| e.path()).filter(|f| f.is_file() && f.extension().is_some_and(|e| AUDIO_EXTS.iter().any(|x| e.eq_ignore_ascii_case(x)))).collect();
            v.sort_by(|a, b| place::natural(&a.to_string_lossy(), &b.to_string_lossy()));
            files.extend(v);
        } else {
            files.push(p);
        }
    }
    if files.is_empty() {
        return Err("音声ファイルがありません".into());
    }
    let at = a["at"].as_i64().unwrap_or(0).max(0);
    let (mut list, mut bad) = (Vec::new(), Vec::new());
    for f in files {
        let media = match crate::bank::media(&f) {
            Ok(m) => m,
            Err(e) => {
                bad.push(e);
                continue;
            }
        };
        list.push(place::Sound { name: f.file_stem().unwrap_or_default().to_string_lossy().into_owned(), media });
    }
    let of: Vec<(u32, u32, f64)> = list.iter().map(|s| (s.media.rate, s.media.channels, s.media.secs)).collect();
    // 何本でも、1 回の取り消しで戻るように
    let (ops, made) = place::ops(editor.song(), list, None, None, at)?;
    if !ops.is_empty() {
        editor.apply_all(ops)?;
    }
    let name = |t: &str| editor.song().track(t).map(|t| t.name.clone()).unwrap_or_default();
    let lines: Vec<String> = made.iter().zip(of).map(|((t, c), (rate, ch, secs))| format!("{t} / {c} 「{}」 {rate} Hz・{ch} ch・{secs:.1} 秒", name(t))).collect();
    if lines.is_empty() {
        return Err(bad.join("\n"));
    }
    let bad = if bad.is_empty() { String::new() } else { format!("\n足せなかったもの:\n{}", bad.join("\n")) };
    Ok(format!("{} 個のトラックを足しました (トラック / クリップの ID)\n{}{bad}", lines.len(), lines.join("\n")))
}

fn chords(editor: &mut Editor, a: &Value) -> Result<String> {
    let song = editor.song().clone();
    let map = song.map();
    if let Some(id) = a["melody_track_id"].as_str() {
        song.track(id).ok_or_else(|| format!("トラック {id} がありません"))?;
        let pace = if a["per_bar"].as_i64() == Some(2) { harmonize::Pace::Half } else { harmonize::Pace::Bar };
        editor.apply_all(harmonize::ops(&song, id, range(&song, a)?, pace, a["seventh"].as_bool().unwrap_or(false))?)?;
        let song = editor.song();
        let names: Vec<String> = song.chords.iter().map(|c| c.chord.name(song.key_at(c.at).flats())).collect();
        return Ok(format!("メロディーに合わせてコードを付けました (調: {})。今のコード: {}", song.key_at(0).label(), names.join(" ")));
    }
    let s = text(a, "chords").map_err(|_| "chords か melody_track_id を渡してください".to_string())?;
    let from_bar = bar_no(&a["from_bar"], "from_bar")?.unwrap_or(1);
    let from = map.bar_start(from_bar - 1);
    let list = match theory::PROGRESSIONS.iter().find(|p| p.id == s) {
        Some(p) => p.chords(song.key_at(from)),
        None => backing::parse_chords(s)?,
    };
    if list.is_empty() {
        return Err("コードがありません".into());
    }
    let bars = list.iter().map(|c| c.1).sum::<f64>().ceil() as i64;
    let to = map.bar_start(bar_no(&a["to_bar"], "to_bar")?.unwrap_or(from_bar - 1 + bars).max(from_bar));
    let v = backing::lay_chords(&song, &list, from, to);
    let n = v.len();
    editor.apply(Op::SetChords { chords: v, from: Some(from), to: Some(to) })?;
    Ok(format!("コードを {n} 個並べました ({}〜{})", place(&map, from), place(&map, to)))
}

fn make_backing(editor: &mut Editor, a: &Value) -> Result<String> {
    let song = editor.song().clone();
    let map = song.map();
    let id = text(a, "style")?;
    let s = backing::style(id).ok_or_else(|| format!("曲の感じ「{id}」はありません ({})", backing::STYLES.iter().map(|s| s.id).collect::<Vec<_>>().join("・")))?;
    let roles: Vec<backing::Role> = serde_json::from_value(a["parts"].clone()).map_err(|_| "parts は drums・bass・chords・pad・arp の配列です".to_string())?;
    if roles.is_empty() {
        return Err("parts が空です".into());
    }
    if song.chords.is_empty() && roles.iter().any(|r| *r != backing::Role::Drums) {
        return Err("コードがありません (先に write_chords)".into());
    }
    // 範囲がなければ、コードと場面の終わりまで
    let (from, to) = match range(&song, a)? {
        Some(r) => r,
        None => (0, map.bar_of(song.chords.last().map_or(TICKS * 32, |c| c.at + c.len) - 1).1),
    };
    let kept: Vec<&str> = backing::kept(&song, &roles, from, to).into_iter().map(backing::Role::label).collect();
    let o = editor.apply_all(backing::ops(&song, s, &roles, from, to, a["seed"].as_u64().unwrap_or(0)))?;
    let mut t = format!("「{}」の伴奏を {} 個作りました ({}〜{})。作ったもの: {}", s.label, roles.len(), place(&map, from), place(&map, to), o.created.join(", "));
    if !kept.is_empty() {
        let _ = write!(t, "\n直してあるクリップ ({}) は、そのまま残しました。それも作り直すなら、先に remove_clips で消してください", kept.join("・"));
    }
    Ok(t)
}

fn transpose_song(editor: &mut Editor, a: &Value) -> Result<String> {
    let song = editor.song().clone();
    let k = a["semitones"].as_i64().filter(|k| (-48..=48).contains(k)).ok_or("semitones は -48〜48 の整数です")? as i32;
    let ids: Option<Vec<String>> = a["track_ids"].as_array().map(|v| v.iter().filter_map(|x| x.as_str().map(str::to_string)).collect());
    if let Some(x) = ids.iter().flatten().find(|x| song.track(x).is_none()) {
        return Err(format!("トラック {x} がありません"));
    }
    let ops = transpose::ops(&song, k, ids.as_deref(), a["audio"].as_bool().unwrap_or(true))?;
    if ops.is_empty() {
        return Err("動かすものがありません".into());
    }
    let stays = transpose::stays(&song, ids.as_deref());
    editor.apply_all(ops)?;
    let mut t = format!("{k:+} 半音動かしました。今の調: {}", editor.song().key_at(0).label());
    if stays > 0 {
        let _ = write!(t, "\n{stays} 個の音声クリップは、伸縮の方法が「テープ」なので動いていません (stretch を voice か music にすると動かせます)");
    }
    Ok(t)
}

/// クリップの範囲の音（素材のまま。速さや高さを変える前）のテンポを調べる
pub fn clip_tempo(song: &Song, bank: &Bank, c: &Clip, stop: &AtomicBool) -> Result<Option<crate::tempo::Beat>> {
    let a = c.as_audio().ok_or("音声のクリップではありません")?;
    let m = song.media(&a.media).ok_or("素材がありません")?;
    let pcm = crate::pcm::Pcm::load::<f32>(Path::new(&m.path), a.stream.map(|s| s as usize), 1, bank.rate(), stop, &mut |_| {})?;
    let rate = bank.rate();
    let n = ((a.secs * rate as f64) as i64).min(pcm.len() - (a.from * rate as f64) as i64).max(0) as usize;
    let mut x = vec![0f32; n];
    pcm.read(0, (a.from * rate as f64) as i64, &mut x);
    crate::tempo::detect(&[x], rate, stop)
}

fn hear(song: Arc<Song>, bank: Bank, c: Option<Arc<Clip>>) -> Later {
    Box::new(move |stop| {
        let (ops, h) = crate::listen::ops(&song, &bank, c.as_deref(), stop)?.ok_or("コードを聞き取れませんでした (音がありません)")?;
        let map = song.map();
        let keys = if matches!(ops[0], Op::SetKeys { .. }) { h.keys.iter().map(|k| format!("{} から {}", place(&map, k.at), k.key.label())).collect::<Vec<_>>().join("、") } else { "曲の設定のまま".into() };
        // 小節ごとに並べて返す
        let mut text = String::new();
        let mut bar = -1;
        for c in &h.chords {
            let (b, beat, _) = map.bar_beat(c.at);
            if b != bar {
                let _ = write!(text, "{}{}:", if text.is_empty() { "" } else { " | " }, b + 1);
                bar = b;
            }
            let _ = write!(text, " {}{}", if beat > 0 { format!("({})", beat + 1) } else { String::new() }, c.chord.name(h.keys.iter().rev().find(|k| k.at <= c.at).is_some_and(|k| k.key.flats())));
        }
        Ok((ops, format!("コードを {} 個聞き取って、並べました (確かさ {:.0}%)\n調: {keys}\n小節: コード ((3) は 3 拍めから)\n{text}", h.chords.len(), h.sure * 100.0)))
    })
}

fn tempo_of(song: Arc<Song>, bank: Bank, c: Arc<Clip>) -> Later {
    Box::new(move |stop| {
        let b = clip_tempo(&song, &bank, &c, stop)?.ok_or("拍を見つけられませんでした")?;
        let half = if b.bpm > 100.0 { format!("・{} (半分)", num(b.bpm / 2.0)) } else { format!("・{} (倍)", num(b.bpm * 2.0)) };
        Ok((vec![], format!("{} BPM (確かさ {:.0}%。数え方によっては {}のこともある)\nクリップの頭から {:.3} 秒に最初の拍、{:.3} 秒に最初の小節の頭 (4 拍子として)", num(b.bpm), b.sure * 100.0, half.trim_start_matches('・'), b.first, b.bar)))
    })
}

fn split(song: Arc<Song>, bank: Bank, c: Arc<Clip>) -> Later {
    Box::new(move |stop| {
        let a = c.as_audio().ok_or("音声のクリップではありません")?;
        let study = loop {
            if stop.load(std::sync::atomic::Ordering::Relaxed) {
                return Err("中止しました".into());
            }
            match bank.view(&song).study(&c) {
                Some(r) => break r?,
                None => std::thread::sleep(std::time::Duration::from_millis(10)),
            }
        };
        let mut v = a.voice.as_deref().cloned().unwrap_or_default();
        v.merge(Voice { notes: study.split(), ..Default::default() }.within(a.from, a.from + a.secs).notes);
        if v.notes.is_empty() {
            return Err("歌の音が見つかりませんでした (和音や打楽器には使えません)".into());
        }
        let list = voice_list(&song, &c, a, &v, &json!({}));
        Ok((vec![Op::SetVoice { clip: c.id.clone(), voice: Some(v) }], list))
    })
}

fn voice(song: &Song, a: &Value) -> Result<(Arc<Clip>, AudioClip, Arc<Voice>)> {
    let c = clip(song, a)?;
    let x = c.as_audio().cloned().ok_or("音声のクリップではありません")?;
    let v = x.voice.clone().ok_or("まだ 1 音ずつに分けていません (先に split_voice)")?;
    Ok((c, x, v))
}

fn voice_list(song: &Song, c: &Clip, a: &AudioClip, v: &Voice, args: &Value) -> String {
    let map = song.map();
    let r = range(song, args).ok().flatten();
    let mut s = String::from("番号 始まり 長さ (拍) 鳴る高さ もとの高さ 変えた値\n");
    let name = |p: f64| {
        let k = p.round();
        format!("{}{:+.0}c", theory::note_name(k.clamp(0.0, 127.0) as u8, song.key_at(c.at).flats(), 4), (p - k) * 100.0)
    };
    for n in &v.notes {
        let (x, y) = (a.tick_of(c.at, &map, n.start()), a.tick_of(c.at, &map, n.end()));
        let (x, y) = (x.min(y), x.max(y));
        if r.is_some_and(|(p, q)| x >= q as f64 || y <= p as f64) {
            continue;
        }
        let _ = write!(s, "{} {} {} {} {}", n.id, place(&map, x.round() as Tick), num((y - x) / TICKS as f64), name(n.pitch + a.pitch), name(n.found + a.pitch));
        for (on, t) in [
            (n.shift != 0.0, format!("shift_ms {}", num(n.shift * 1000.0))),
            (n.scale != 1.0, format!("scale {}", num(n.scale))),
            (n.vibrato != 1.0, format!("vibrato {}", num(n.vibrato))),
            (n.drift != 1.0, format!("drift {}", num(n.drift))),
            (n.formant != 0.0, format!("formant {}", num(n.formant))),
            (n.gain_db != 0.0, format!("gain_db {}", num(n.gain_db))),
            (n.mute, "mute".into()),
        ] {
            if on {
                let _ = write!(s, " {t}");
            }
        }
        s.push('\n');
    }
    s
}

fn chosen(v: &Voice, a: &Value) -> Vec<VoiceNote> {
    let ids: Option<Vec<u64>> = a["ids"].as_array().map(|x| x.iter().filter_map(Value::as_u64).collect());
    v.notes.iter().filter(|n| ids.as_ref().is_none_or(|x| x.contains(&(n.id as u64)))).cloned().collect()
}

fn tune(editor: &mut Editor, a: &Value) -> Result<String> {
    use lemonteavideo_song::edit::VoiceChange;
    let song = editor.song().clone();
    let (c, _, v) = voice(&song, a)?;
    let to = match a["to"].as_str() {
        None => None,
        Some("semitone") => Some(Tune::Semitone),
        Some("scale") => Some(Tune::Scale),
        Some("melody") => Some(Tune::Melody),
        Some(s) => return Err(format!("to は melody・scale・semitone のどれかです (「{s}」)")),
    };
    let strength = a["strength"].as_f64().unwrap_or(1.0).clamp(0.0, 1.0);
    let (vibrato, drift) = (a["vibrato"].as_f64(), a["drift"].as_f64());
    if to.is_none() && vibrato.is_none() && drift.is_none() {
        return Err("to・vibrato・drift のどれかを指定してください".into());
    }
    let picked: Vec<u32> = chosen(&v, a).iter().map(|n| n.id).collect();
    let goal: std::collections::HashMap<u32, f64> = to.map(|t| tuned(&song, &c, &v, &|id| picked.contains(&id), t, strength)).unwrap_or_default().into_iter().collect();
    let set: Vec<VoiceChange> = picked.iter().map(|id| VoiceChange { id: *id, pitch: goal.get(id).copied(), vibrato, drift, ..Default::default() }).collect();
    let n = set.len();
    editor.apply(Op::EditVoice { clip: c.id.clone(), set })?;
    Ok(format!("{n} 個の音を整えました"))
}

fn edit_voice(editor: &mut Editor, a: &Value) -> Result<String> {
    use lemonteavideo_song::edit::VoiceChange;
    let song = editor.song().clone();
    let (c, x, _) = voice(&song, a)?;
    let list = a["set"].as_array().ok_or("set (配列) がありません")?;
    let mut set = Vec::new();
    for v in list {
        let id = v["id"].as_u64().ok_or("set の中に、id のないものがあります")? as u32;
        let pitch = match &v["note"] {
            Value::Null => None,
            Value::Number(n) => n.as_f64(),
            Value::String(s) => Some(theory::parse_note(s).ok_or_else(|| format!("「{s}」を音の高さとして読めません"))? as f64),
            _ => return Err("note は \"A4\" か番号です".into()),
        };
        let f = |k: &str| v[k].as_f64();
        set.push(VoiceChange { id, pitch: pitch.map(|p| p - x.pitch), shift: f("shift_ms").map(|s| s / 1000.0), scale: f("scale"), drift: f("drift"), vibrato: f("vibrato"), formant: f("formant"), gain_db: f("gain_db"), mute: v["mute"].as_bool() });
    }
    let n = set.len();
    editor.apply(Op::EditVoice { clip: c.id.clone(), set })?;
    Ok(format!("{n} 個の音を変えました"))
}

/// 書き込む先の確認: 絶対パスで、曲で使っている素材ではなく、すでにあるファイルは `overwrite` のときだけ
pub fn check_target(song: &Song, out: &Path, overwrite: bool) -> Result<()> {
    if !out.is_absolute() {
        return Err(format!("{} は、ドライブ名からの絶対パスで指定してください", out.display()));
    }
    if out.is_dir() {
        return Err(format!("{} はフォルダです", out.display()));
    }
    if export::in_use(song, out) {
        return Err(format!("{} は、この曲で使っている素材です。別の名前を指定してください", out.display()));
    }
    if out.exists() && !overwrite {
        return Err(format!("{} は既にあります。別の名前にするか、置き換えてよければ overwrite=true を指定してください", out.display()));
    }
    Ok(())
}

/// 曲の保存先（`save_song` の `path`）の確認。`open` は、今開いているファイル
pub fn check_save(song: &Song, out: &Path, open: Option<&Path>, overwrite: bool) -> Result<()> {
    if !out.extension().is_some_and(|e| e.eq_ignore_ascii_case(lemonteavideo_song::io::EXT)) {
        return Err(format!("保存先は .{} にしてください: {}", lemonteavideo_song::io::EXT, out.display()));
    }
    if open.is_some_and(|o| crate::bank::same_file(o, out)) {
        return Ok(());
    }
    check_target(song, out, overwrite)
}

fn overwrite(a: &Value) -> bool {
    a["overwrite"].as_bool().unwrap_or(false)
}

fn export_score(song: &Song, a: &Value) -> Result<String> {
    let s = |k: &str| a[k].as_str().map(str::to_string);
    let tracks: Option<Vec<String>> = a["track_ids"].as_array().map(|v| v.iter().filter_map(|t| t.as_str().map(str::to_string)).collect());
    if let Some(t) = tracks.iter().flatten().find(|t| song.track(t).is_none()) {
        return Err(format!("トラック {t} がありません"));
    }
    let o = lemonteavideo_song::score::Options { tracks, title: s("title").unwrap_or_else(|| song.name.clone()), author: s("author").unwrap_or_default(), lyrics: a["lyrics"].as_bool().unwrap_or(true), chords: a["chords"].as_bool().unwrap_or(true), ..Default::default() };
    let v = crate::sheet::save_if(song, &o, Path::new(text(a, "path")?), &|p| check_target(song, p, overwrite(a)))?;
    Ok(format!("楽譜を書き出しました ({} 個のファイル)\n{}", v.len(), v.iter().map(|p| format!("- {}", p.display())).collect::<Vec<_>>().join("\n")))
}

/// 動画・音声のファイルを切り分けて、スライサーのトラックにする
fn slice_media(editor: &mut Editor, bank: Bank, a: &Value) -> Result<Later> {
    let id = match (a["media"].as_str(), a["path"].as_str()) {
        (Some(id), _) => id.to_string(),
        (None, Some(p)) => {
            let media = crate::bank::media(Path::new(p))?;
            editor.apply(Op::AddMedia { media })?.created.pop().unwrap_or_default()
        }
        _ => return Err("path か media を指定してください".into()),
    };
    let song = editor.song().clone();
    let m = song.media(&id).cloned().ok_or_else(|| format!("素材 {id} がありません"))?;
    let old = match a["track_id"].as_str() {
        None => None,
        Some(t) => Some(song.track(t).cloned().ok_or_else(|| format!("トラック {t} がありません"))?),
    };
    if let Some(t) = old.as_ref().filter(|t| t.slicer().is_none()) {
        return Err(format!("トラック {} は、スライサーではありません (track_id を省くと、新しいトラックを作ります)", t.id));
    }
    let num = |k: &str, usual: f64| a[k].as_f64().unwrap_or(usual);
    let (from, to) = (num("from", 0.0).max(0.0), num("to", m.secs).min(m.secs));
    if to - from < SECS.0 {
        return Err(format!("範囲が正しくありません (この素材は {:.2} 秒)", m.secs));
    }
    let how = match a["how"].as_str().unwrap_or("onsets") {
        "onsets" => How::Onsets(num("detail", 50.0) / 100.0),
        "sounding" => How::Sounding(num("gap", 0.15).clamp(0.02, 60.0)),
        "equal" => How::Equal(a["count"].as_u64().ok_or("equal には count が要ります")?.clamp(1, 128) as usize),
        "beats" => How::Every(60.0 / song.map().bpm(0.0) * num("beats", 1.0).clamp(0.01, 64.0)),
        k => return Err(format!("how の {k} が分かりません")),
    };
    let melody = a["melody"].as_bool() == Some(true);
    let stem = Path::new(m.name()).file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let name = a["name"].as_str().map_or(stem, str::to_string);
    Ok(Box::new(move |stop| {
        let pcm = bank.load(&m, stop)?;
        let high = |k: f64| { let n = k.round(); let c = ((k - n) * 100.0).round(); format!("{}{}", theory::note_name(n as u8, false, 4), if c == 0.0 { String::new() } else { format!("{c:+} セント") }) };
        // 聞けない代わりに、大きさと高さを
        let about = |s: &Slice, root: Option<f64>| format!("{:.3}〜{:.3} 秒 ({:.3} 秒)、大きさ {:.0} dB、高さ {}", s.from, s.end(), s.secs, slicer::loud(&pcm, s.from, s.secs), root.map_or("分からない".into(), high));
        let part = |s: &Slice| slicer::pitch(&pcm, s.from, s.secs.min(2.0));
        let (n, made) = if melody {
            let s = Slice::new(1, &m.id, from, (to - from).min(SECS.1), FIRST);
            (Slicer::melody(&s, part(&s), Default::default()), vec![1])
        } else {
            let list = slicer::cut(&pcm, how, from, to);
            if list.is_empty() {
                return Err("切る所が見つかりませんでした (detail を上げるか、ほかの how を試す)".into());
            }
            let base = old.as_ref().and_then(|t| t.slicer()).map(|p| p.as_ref().clone()).unwrap_or_default();
            let (n, made) = base.replaced(&m.id, (from, to), &list);
            if made.len() < list.len() {
                return Err(format!("{} 個に分かれて、鍵が足りません (128 まで)。from・to で範囲を分けるか、detail を下げてください", list.len()));
            }
            (n, made)
        };
        let mut s = String::new();
        for x in n.slices.iter().filter(|x| made.contains(&x.id)) {
            let key = |k: u8| format!("{} ({k})", theory::note_name(k, false, 4));
            let _ = match x.root {
                Some(r) => write!(s, "\n{}〜{}: {}", key(x.keys[0]), key(x.keys[1]), about(x, Some(r))),
                None => write!(s, "\n{}: {}", key(x.keys[0]), about(x, part(x))),
            };
        }
        let count = made.len();
        Ok(match old.filter(|_| !melody) {
            Some(t) => (vec![Op::SetTrack { id: t.id.clone(), name: None, color: None, source: Some(n.into_source()), fixed: None, index: None }], format!("トラック {} に、{count} 個のスライスを入れました。鍵ごとの中身:{s}", t.id)),
            None => (vec![Op::AddTrack { track: Track { name: place::fresh(&song, &name), source: n.into_source(), ..Default::default() }, index: None }], format!("トラック {CREATED} に、{count} 個のスライスを入れました。鍵ごとの中身:{s}")),
        })
    }))
}

fn normalize(song: Arc<Song>, bank: Bank, a: &Value) -> Result<Later> {
    let ids = |k: &str| a[k].as_array().into_iter().flatten().filter_map(|v| v.as_str()).collect::<Vec<_>>();
    let mut list: Vec<Arc<Clip>> = Vec::new();
    for id in ids("track_ids") {
        list.extend(song.track(id).ok_or_else(|| format!("トラック {id} がありません"))?.clips.iter().filter(|c| c.as_audio().is_some()).cloned());
    }
    for id in ids("clip_ids") {
        let c = song.clip(id).ok_or_else(|| format!("クリップ {id} がありません"))?;
        if c.as_audio().is_none() {
            return Err(format!("クリップ {id} は、音声のクリップではありません"));
        }
        if list.iter().all(|x| x.id != c.id) {
            list.push(c.clone());
        }
    }
    if list.is_empty() {
        return Err("clip_ids か track_ids で、音声のクリップを指定してください".into());
    }
    let target = |usual: f64| a["target"].as_f64().unwrap_or(usual);
    let aim = match a["to"].as_str().unwrap_or("peak") {
        "peak" => Aim::Peak(target(-1.0)),
        "loudness" => Aim::Loudness(target(-18.0)),
        _ => return Err("to は peak か loudness です".into()),
    };
    if !(-60.0..=0.0).contains(&match aim { Aim::Peak(v) | Aim::Loudness(v) => v }) {
        return Err("target は -60〜0 です".into());
    }
    let together = a["together"].as_bool().unwrap_or(false);
    Ok(Box::new(move |stop| {
        let now = |c: &Clip| c.as_audio().map_or(0.0, |a| a.gain_db);
        let loud: Vec<_> = list.iter().map(|c| now(c)).zip(level::measure_all(&song, &bank, &list, stop, &Default::default())?).collect();
        let (mut clips, mut s) = (Vec::new(), String::from("クリップ: ピーク・ラウドネス (音量を掛ける前) → 音量 (gain_db)"));
        for ((c, (old, l)), g) in list.iter().zip(&loud).zip(level::gains(&loud, aim, together)) {
            let _ = write!(s, "\n{} ", c.id);
            let (Some(l), Some(g)) = (l, g) else {
                s += "音がないので、そのまま";
                continue;
            };
            let _ = write!(s, "{:.1} dB・{:.1} LUFS → {old:+.1} から {:+.2} dB{}", l.peak, l.lufs, g.db, if g.limited { " (上限に当たるので、そこまで)" } else { "" });
            clips.push(ClipChange { id: c.id.clone(), gain_db: Some(g.db), ..Default::default() });
        }
        Ok((if clips.is_empty() { vec![] } else { vec![Op::SetClips { clips }] }, s))
    }))
}

fn align_voice(song: Arc<Song>, bank: Bank, a: &Value) -> Result<Later> {
    let c = clip(&song, a)?;
    let (pick, shift) = (a["pick"].as_u64().unwrap_or(1).max(1) as usize, a["shift"].as_f64());
    let range = a["range"].as_f64().unwrap_or(8.0).clamp(0.5, 120.0);
    Ok(Box::new(move |stop| {
        let to = |s: f64| moved(&song.map(), &c, s).map(|m| vec![Op::SetClips { clips: vec![m] }]).ok_or_else(|| "そこまで動かすと、歌が全部、曲の頭より前に出ます".to_string());
        if let Some(s) = shift {
            return Ok((to(s)?, format!("{s:+.3} 秒 動かしました")));
        }
        let mut list = crate::align::find(&song, &bank, &c, range, stop)?;
        list.sort_by(|a, b| b.fit.total_cmp(&a.fit));
        let p = *list.get(pick - 1).ok_or_else(|| format!("候補は {} 個です", list.len()))?;
        let mut s = format!("{pick} 番目の候補に置きました: {:+.3} 秒\n候補 (番号・今までの位置から動かす秒・合い方):", p.shift);
        for (i, p) in list.iter().take(10).enumerate() {
            let _ = write!(s, "\n{} {:+.3} {:.1}", i + 1, p.shift, p.fit);
        }
        s += "\n合い方の差が小さい候補は、どれが正しいか数字では決められません。利用者に聞いてもらってください";
        Ok((to(p.shift)?, s))
    }))
}

fn harmony(song: Arc<Song>, bank: Bank, a: &Value) -> Result<Later> {
    let (c, x, v) = voice(&song, a)?;
    let part: Part = serde_json::from_value(a["part"].clone()).map_err(|_| "part は octave_up・fifth_up・third_up・third_down・fourth_down・sixth_down・octave_down のどれかです".to_string())?;
    let (t, _) = song.find_clip(&c.id).ok_or("クリップがありません")?;
    let map = song.map();
    let mut parts: Vec<(Tick, Tick)> = Vec::new();
    for r in a["bars"].as_array().into_iter().flatten() {
        let (Some(p), Some(q)) = (bar_no(&r[0], "bars")?, bar_no(&r[1], "bars")?) else { return Err("bars は [[始まりの小節, 終わりの小節], ...] です (1 から)".into()) };
        parts.push((map.bar_start(p - 1), map.bar_start(q.max(p))));
    }
    let ranged = a["bars"].is_array();
    let from = &song.tracks[t];
    let mut track = Track { name: format!("{} {}", from.name, part.label()), kind: from.kind, channel: from.channel.clone(), ..Default::default() };
    track.channel.gain_db += a["gain_db"].as_f64().unwrap_or(-12.0);
    track.channel.pan = a["pan"].as_f64().unwrap_or(35.0).clamp(-100.0, 100.0);
    Ok(Box::new(move |stop| {
        let map = song.map();
        // 伴奏で実際に鳴っている音も見て、濁らない音を選ぶ
        let tones = crate::listen::backing(&song, &bank, (c.at, c.end(&map)), stop)?;
        let hear = |a: f64, b: f64| tones.as_ref().and_then(|t| t.at(a, b));
        let (h, doubt) = harmony_clip(&song, &c, &v, part, Some(&hear)).ok_or("ハモリを作れません")?;
        let clips: Vec<Arc<Clip>> = if ranged { parts.iter().filter_map(|(p, q)| part_of(&h, &map, *p, *q)).map(Arc::new).collect() } else { vec![Arc::new(h)] };
        if clips.is_empty() {
            return Err("その範囲に、歌の音がありません".into());
        }
        let mut s = format!("ハモリ ({}) を作りました: {CREATED}", part.label());
        // 調べても合う音がなかった所。人か AI が確かめる
        let mut list = String::new();
        for (i, k) in clips.iter().enumerate() {
            let Some(v) = k.as_audio().and_then(|a| a.voice.as_ref()) else { continue };
            for n in v.notes.iter().filter(|n| doubt.contains(&n.id)) {
                let _ = write!(list, "\n{} 個目のクリップの {} 番: {} {}", i + 1, n.id, place(&map, x.tick_of(c.at, &map, n.start()).round() as Tick), theory::note_name((n.pitch + x.pitch).round().clamp(0.0, 127.0) as u8, song.key_at(c.at).flats(), 4));
            }
        }
        if !list.is_empty() {
            let _ = write!(s, "\n伴奏とぶつかるかもしれない音 (聞いて、合わなければ edit_voice で高さを変えるか、mute にする):{list}");
        }
        Ok((vec![Op::AddTrack { track: Track { clips, ..track }, index: Some(t + 1) }], s))
    }))
}

fn listen(song: Arc<Song>, bank: Bank, r: Option<(Tick, Tick)>) -> Later {
    Box::new(move |stop| {
        let span = Span::of(&song, r);
        if span.len == 0 {
            return Err("鳴らすものがありません".into());
        }
        // 曲の終わりより先は、測らない
        let all = Span::of(&song, None);
        let span = Span { len: span.len.min((all.from + all.len).saturating_sub(span.from)), ..span };
        if span.len == 0 {
            return Err("その範囲は、曲の終わりより後ろです".into());
        }
        let mut targets = vec![Target::Master];
        targets.extend(song.tracks.iter().map(|t| Target::Track(t.id.clone())));
        let rate = song.settings.sample_rate;
        // 届いた分から測る（トラックの多い長い曲を、全部メモリーに置かないように）
        let mut gauges: Vec<Gauge> = targets.iter().map(|_| Gauge::new(rate)).collect();
        render(&song, &bank, span, &targets, stop, &mut |_| {}, &mut |i, x| {
            gauges[i].push(x);
            Ok(())
        })?;
        let mut s = String::new();
        for (t, g) in targets.iter().zip(gauges) {
            let m = g.finish();
            let name = match t {
                Target::Master => "マスター".to_string(),
                Target::Track(id) => format!("{id} 「{}」", song.track(id).map_or("", |t| &t.name)),
            };
            let _ = writeln!(s, "{name}: {m}");
        }
        Ok((vec![], format!("{:.1} 秒を鳴らして測りました (低 = 250 Hz まで、中 = 4 kHz まで、高 = その上)\n{s}", span.len as f64 / rate as f64)))
    })
}

/// 音を測ったもの
struct Measured {
    lufs: Option<f64>,
    peak: f64,
    /// 低・中・高の割合（%）
    bands: [f64; 3],
    /// 左右の偏り（右が大きければ正。dB）
    lean: f64,
}

/// 音を、届いた分から測る
struct Gauge {
    m: Option<ebur128::EbuR128>,
    /// 低い側・高い側を分けるフィルターの係数と、左右ごとの中の値（1 次のフィルターを 2 回ずつ掛けて、3 つに分ける）
    k: [f64; 2],
    z: [[f64; 4]; 2],
    e: [f64; 3],
    side: [f64; 2],
}

impl Gauge {
    fn new(rate: u32) -> Gauge {
        use ebur128::Mode;
        let k = |hz: f64| 1.0 - (-std::f64::consts::TAU * hz / rate as f64).exp();
        Gauge { m: ebur128::EbuR128::new(2, rate, Mode::I | Mode::TRUE_PEAK).ok(), k: [k(250.0), k(4000.0)], z: [[0.0; 4]; 2], e: [0.0; 3], side: [0.0; 2] }
    }

    fn push(&mut self, x: [&[f64]; 2]) {
        if let Some(m) = &mut self.m {
            m.add_frames_planar_f64(&x).ok();
        }
        let ([a, b], e) = (self.k, &mut self.e);
        for (c, d) in x.iter().enumerate() {
            let [mut l1, mut l2, mut m1, mut m2] = self.z[c];
            for v in *d {
                l1 += (v - l1) * a;
                l2 += (l1 - l2) * a;
                m1 += (v - m1) * b;
                m2 += (m1 - m2) * b;
                e[0] += l2 * l2;
                e[1] += (m2 - l2).powi(2);
                e[2] += (v - m2).powi(2);
                self.side[c] += v * v;
            }
            // 無音のあとで、とても小さい値が残って遅くならないように
            self.z[c] = [l1, l2, m1, m2].map(|v| if v.abs() < 1e-30 { 0.0 } else { v });
        }
    }

    fn finish(self) -> Measured {
        let (e, side) = (self.e, self.side);
        let lufs = self.m.as_ref().and_then(|m| m.loudness_global().ok()).filter(|v| v.is_finite());
        let peak = self.m.as_ref().and_then(|m| Some(m.true_peak(0).ok()?.max(m.true_peak(1).ok()?))).unwrap_or(0.0);
        let sum = e.iter().sum::<f64>().max(1e-30);
        Measured { lufs, peak, bands: e.map(|v| v / sum * 100.0), lean: if side[0] + side[1] > 0.0 { 10.0 * ((side[1] + 1e-12) / (side[0] + 1e-12)).log10() } else { 0.0 } }
    }
}

impl std::fmt::Display for Measured {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        if self.peak < 1e-6 {
            return write!(f, "音がありません");
        }
        match self.lufs {
            Some(l) => write!(f, "{l:.1} LUFS")?,
            None => write!(f, "とても小さい")?,
        }
        write!(f, "・ピーク {:.1} dBTP・低 {:.0}% 中 {:.0}% 高 {:.0}%", 20.0 * self.peak.log10(), self.bands[0], self.bands[1], self.bands[2])?;
        if self.lean.abs() > 1.0 {
            write!(f, "・{}に {:.1} dB 寄っている", if self.lean > 0.0 { "右" } else { "左" }, self.lean.abs())?;
        }
        Ok(())
    }
}

fn export_job(song: &Arc<Song>, a: &Value) -> Result<Vec<export::File>> {
    use export::{File, Format, Output};
    let folder = PathBuf::from(text(a, "folder")?);
    if !folder.is_absolute() {
        return Err("folder は、ドライブ名からの絶対パスで指定してください".into());
    }
    let list = a["formats"].as_array().ok_or("formats (配列) がありません")?;
    let mut outs = Vec::new();
    for f in list {
        let mut o = Output::new(match f.as_str().unwrap_or("") {
            "wav" => Format::Wav,
            "aiff" => Format::Aiff,
            "flac" => Format::Flac,
            "wavpack" => Format::Wavpack,
            "opus" | "opus_small" => Format::Opus,
            "aac" => Format::Aac,
            "mp3" => Format::Mp3,
            s => return Err(format!("形式「{s}」は選べません (wav・aiff・flac・wavpack・opus・opus_small・aac・mp3)")),
        });
        o.small = f.as_str() == Some("opus_small");
        o.bare = a["wav_tags"].as_bool() == Some(false);
        outs.push(o);
    }
    if outs.is_empty() {
        return Err("formats が空です".into());
    }
    export::choose_encoder(&mut outs, &lemonteavideo_media::ffmpeg_exe::find());
    let base = export::file_name(a["name"].as_str().filter(|s| !s.is_empty()).unwrap_or(if song.name.is_empty() { "曲" } else { &song.name }));
    let targets: Vec<(Target, String)> = if a["stems"].as_bool().unwrap_or(false) {
        if outs.iter().any(|o| !o.format.lossless()) {
            return Err("トラックごとのファイルは、wav・aiff・flac・wavpack だけです".into());
        }
        // 画面の「パラ」と同じ: 鳴っているトラックだけ
        let on = export::stem_tracks(song);
        if on.is_empty() {
            return Err("鳴っているトラックがありません".into());
        }
        song.tracks.iter().filter(|t| on.contains(&t.id)).enumerate().map(|(i, t)| (Target::Track(t.id.clone()), export::file_name(&format!("{base} {:02} {}", i + 1, t.name)))).collect()
    } else {
        vec![(Target::Master, base)]
    };
    let files: Vec<File> = targets.into_iter().flat_map(|(t, name)| export::names(&folder, &name, &outs).into_iter().zip(outs.clone()).map(move |(path, output)| File { target: t.clone(), output, path }).collect::<Vec<_>>()).collect();
    files.iter().try_for_each(|f| check_target(song, &f.path, overwrite(a)))?;
    std::fs::create_dir_all(&folder).map_err(|e| format!("{} を作れません: {e}", folder.display()))?;
    Ok(files)
}

fn export(song: Arc<Song>, bank: Bank, files: Vec<export::File>) -> Later {
    Box::new(move |stop| {
        // トラックごとのファイルは、ソロにしていても全部のトラックを鳴らして作る
        let picked: Vec<String> = files.iter().filter_map(|f| if let Target::Track(t) = &f.target { Some(t.clone()) } else { None }).collect();
        let song = if picked.is_empty() { song } else { Arc::new(export::for_stems(&song, &picked, false)) };
        let ffmpeg = lemonteavideo_media::ffmpeg_exe::find();
        let job = export::Job { song: &song, bank: &bank, ffmpeg: &ffmpeg, span: Span::of(&song, None), files, tags: crate::tags::of(&song, ""), cover: song.cover.as_ref().map(|c| c.path.clone().into()) };
        let r = export::run(&job, stop, &mut |_| {})?;
        let mut s = String::from("書き出しました\n");
        for f in &r.files {
            let _ = writeln!(s, "- {} ({:.1} MB){}", f.path.display(), f.bytes as f64 / 1048576.0, if f.clipped > 0 { format!(" 0 dB を超えて切れたサンプル {} 個", f.clipped) } else { String::new() });
        }
        if let Some(l) = r.loudness.lufs {
            let _ = writeln!(s, "マスターのラウドネス {l:.1} LUFS");
        }
        Ok((vec![], s))
    })
}

/// 書き方の説明（音色とエフェクトの一覧は、今あるものから作る）
pub fn guide() -> String {
    let mut s = String::from(GUIDE);
    let _ = writeln!(s, "\n## 伴奏の感じ (make_backing の style)");
    for x in &backing::STYLES {
        let _ = writeln!(s, "- {} {}: {} (合うテンポ {}〜{})", x.id, x.label, x.hint, x.bpm.0, x.bpm.1);
    }
    let _ = writeln!(s, "\n## よくあるコード進行 (write_chords に ID を渡せる。ハ長調で書いてある)");
    for p in &theory::PROGRESSIONS {
        let _ = writeln!(s, "- {} {}: {} ({})", p.id, p.label, p.chords, p.hint);
    }
    let _ = writeln!(s, "\n## 内蔵のシンセ (source の type が synth のときの preset。values で、つまみを変えられる)");
    let mut group = "";
    for p in synth::PRESETS {
        if p.group != group {
            group = p.group;
            let _ = write!(s, "\n{group}: ");
        }
        let _ = write!(s, "{} ({})・", p.id, p.label);
    }
    let _ = writeln!(s, "\n\nシンセのつまみ: {}", synth::PARAMS.iter().map(|p| format!("{} {} [{}〜{}]", p.key, p.label, num(p.lo), num(p.hi))).collect::<Vec<_>>().join("・"));
    let _ = writeln!(s, "\n## エフェクト (set_inserts の kind と values)");
    for k in fx::KINDS {
        let _ = writeln!(s, "- {} {}: {}", k.id, k.label, k.params.iter().map(|p| format!("{} {} [{}〜{}, はじめ {}]{}", p.key, p.label, num(p.lo), num(p.hi), num(p.default), p.unit)).collect::<Vec<_>>().join("・"));
    }
    s
}

const GUIDE: &str = r##"# 曲の編集の書き方

時刻と長さは、4 分音符 = 3840 の整数 (tick)。4/4 の 1 小節 = 15360。小節 n (1 から) の頭 = (n - 1) x 15360 (拍子が変わらないとき)。
write_notes なら、小節と拍で書ける。作曲の順の例: テンポ・調 → 場面 → コード (write_chords) → 伴奏 (make_backing) → メロディーのトラックを足して write_notes で書く → listen_song で確かめる → 音量・エフェクトを直す。

## コマンド (edit_song の commands。{"op": "名前", ...})

曲の全体:
- set_song {name?, sample_rate?, audio_processing? ("float32"・"float64"), end? (tick。null で最後の音まで), tail? (余韻の秒), tuning? (Hz)}
- set_tags {tags?: {title?, artist?, album?, album_artist?, composer?, lyricist?, genre?, date? ("2026"), track? ("1/10"), comment?}, cover? (ジャケットの画像の絶対パス。null で外す)}  書き出すファイルに書く、曲の情報。渡したものだけを変え、null で消す。title がなければ、曲の名前を書く
- set_tempo {tempo: [{at, bpm, ramp?}]}  全部を入れ替える。ramp が true なら、次の点まで少しずつ変える
- set_meter {meter: [{bar (0 から), num, den}]}
- set_keys {keys: [{at, tonic (0 = C 〜 11 = B), scale ("major"・"minor"・"harmonic_minor"・"melodic_minor"・"dorian"・"mixolydian"・"major_pentatonic"・"minor_pentatonic"・"blues"・"ryukyu"・"miyako" など)}]}
- set_chords {chords: [{at, len, chord ("Am7"・"F/A" など)}], from?, to?}
- set_sections {sections: [{at, kind ("intro"・"verse"・"pre_chorus"・"chorus"・"bridge"・"solo"・"break"・"outro"), name?}]}

トラック:
- add_track {track: {name, kind ("notes"・"audio"・"bus"), source?}, index?}  source は {"type": "synth", "preset": "soft_lead"} か {"type": "gm", "program": 0} (0〜127)。ドラムは {"type": "synth", "preset": "drums"} か {"type": "gm", "drums": true}。利用者の音色のファイル (SoundFont・SFZ・DecentSampler・multisample) は {"type": "file", "path": "絶対パス", "bank": 0, "program": 0}
- set_track {id, name?, color?, source?, index?}
- remove_tracks {ids}
- set_channel {track, gain_db?, pan? (-100〜100), mute?, solo?, width?, invert?, output? (バスの ID。null でマスター), cue? (自分だけに流す)}  track が "master" ならマスター
- set_inserts {track, inserts: [{"id": 1, "on": true, "kind": "eq", "values": {"b2_db": 2.0}}]}  エフェクトの並びを、全部入れ替える (上から順に掛かる)
- set_sends {track, sends: [{to (バスの ID), gain_db, pre?, on}]}
- set_lane {track, param, points: [[at, 値], ...], on}  オートメーション。その値の動きを全部入れ替える (空の points で消す。今あるものは get_song に出る)。動きのある値は、set_channel などで変えても音は変わらない。master には付けられない。param は "gain" (dB)・"pan" (-100〜100)・"mute" (0・1)・"send:0" (センドの番号。dB)・"fx:1:cut_hi" (エフェクトの番号と、値の名前)・"source:0" (内蔵のシンセのつまみの番号)。外部のプラグインの値は "fx:1:<番号>"・"source:<番号>" (get_song_plugin の番号と範囲)。点の 3 つ目に "hold" を書くと、次の点まで変わらない

クリップと音符:
- 音声の素材は、import_audio で足す (トラック・クリップ・素材が 1 度にできる)。同じ素材をもう 1 か所に置くなら add_clips {track, clips: [{at, "audio": {media, from (素材の中の秒), secs}}]}
- set_clips {clips: [{id, at?, len?, name?, mute?, gain_db?, fade_in?, fade_out?, speed?, pitch? (半音), stretch? ("music"・"voice"・"drums"・"tape"), reverse?, take? (鳴らすテイク。0 から)}]}
- テイク (同じ所を何度か録ったもの): gather_takes {ids}  別々のトラックに並べた同じ所の歌を、1 つのクリップにまとめる。split_clips で歌詞の切れ目に分けて、set_clips の take で、部分ごとに良いものを選ぶ。remove_takes {clip, takes: [番号]}
- remove_clips {ids}・split_clips {ids, at}・join_clips {ids}
- cut_clips {ids, from, to}  いらない所 (from〜to の tick) だけを切り取る。残りは動かない。音声の切り口には、プツッと鳴らないように、ごく短いフェードが付く
- 音声のクリップの音量をそろえるときは、normalize_clips (大きさを測ってから、gain_db を決める)
- edit_notes {clip, add: [[0, 始まり, 長さ, 高さ, 強さ, {"lyric": "ら"}]], set: [{id, at?, len?, key?, vel?, lyric?, mute?}], remove: [番号]}  始まりは、クリップの頭から
- set_control {clip, control ("bend" (-1〜1 で、上下 2 半音。もっと曲げるなら 1 を超える値)、"cc1"・"cc11"・"cc64" (ペダル。64 以上で踏む) など (0〜127)), points: [[at, 値], ...]}

## スライサー (動画・音声を切り分けて鳴らす)

slice_media で切り分けて、返ってきた鍵を write_notes で並べる (強さ 100 で、もとの音量)。声などでメロディーを弾くなら、1 音だけの範囲を from・to で渡して、melody を true に。
細かい設定は、set_track の source を {"type": "slicer", "slicer": {...}} にして入れ替える (今の中身は、song_summary に track_ids を渡すと出る):
- slices: [{media, from, secs (素材の中の秒), keys: [下の鍵, 上の鍵], root? (もとの高さ。小数も), gain_db?, name?, reverse?}]  鍵が 1 つなら、もとの高さのまま鳴る
- long: 音符がスライスより長いとき。"stop" (はじめ)・"hold" (声や楽器の伸びている所を続ける)・"repeat" (頭からくり返す)。whole: true なら、音符が短くても最後まで鳴らす
- stretch: 高さの変え方。"voice" (はじめ)・"music"・"drums"・"tape" (長さも変わる)
- flat: true なら、1 音の中の高さの揺れをなくして、鍵の高さにぴったり合わせる (stretch が voice のとき。melody で作ると true)
- film: {on?, flip? (1 音ごとに左右を入れ替える), after? ("keep" = 次の音まで最後のコマを残す・"clear")}。いくつものトラックの映像は、set_screen {screen: "newest" (新しい音を画面いっぱいに)・"split" (トラックごとに分ける)}

## 外部のプラグイン (VST3・CLAP)

find_song_plugins で探し、add_song_plugin で足し、get_song_plugin で値を読んで、set_song_plugin で決める。利用者が持っているものが使われる (ない PC では鳴らない)。内蔵のもので足りるなら、内蔵のものを使う。
set_inserts で並べ替えるときは、プラグインのエフェクトも {"id": 番号, "plugin": {...}} の形で残す必要がある (中身が長いので、並べ替えは利用者に画面で頼む方がよい)。クリップをまるごと編集しているもの ("ara": true) は、書かなければ今のまま。

## 歌

音声のクリップに split_voice → get_voice_notes で読む → tune_voice (まとめて)・edit_voice (1 つずつ) で直す → make_harmony でハモリ。
音程の推定とハモリは、曲の調とコードを使う。伴奏が音声だけの曲なら、先に detect_tempo でテンポを合わせて、write_chords の from_audio で伴奏からコードと調を聞き取っておく。
歌と伴奏を別々に渡されたら、はじめに、歌い出しの位置が伴奏と合っているかを確かめる (頭がそろっているとは限らない)。合っていなければ align_voice で動かして、利用者に聞いてもらう。
自然に聞こえるように、音程は strength 0.6〜0.8 くらいで、短い音や、わざと外した音 (しゃくり・フォール) は残すとよい。
"##;

#[cfg(test)]
mod tests {
    use super::*;

    fn now(e: &mut Editor, b: &Bank, tool: &str, a: Value) -> Result<String> {
        match call(e, b, None, tool, &a) {
            Work::Now(r) => r,
            Work::Later(f) => finish(e, f(&AtomicBool::new(false))?),
        }
    }

    /// ファイルを切り分けて、鍵に並べて、write_notes で鳴らす
    #[test]
    fn a_file_is_sliced_and_played() {
        let d = std::env::temp_dir().join(format!("ltv-ai-slice-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let f = d.join("声.wav");
        // 0.2・0.8・1.4 秒から、0.3 秒ずつ（A3・C4・E4）
        let at = [(0.2, 57.0), (0.8, 60.0), (1.4, 64.0)];
        let note = |t: f64| at.iter().find(|a| (a.0..a.0 + 0.3).contains(&t)).map(|a| a.1);
        let x = crate::sing::pitch::tests::sing(48000, 2.0, note, |t| note(t).map_or(0.0, |_| 1.0));
        let mut w = lemonteavideo_media::wav_file::WavFile::create(&f, 48000, 1, 16, false).unwrap();
        w.write(&x.iter().flat_map(|v| ((v * 30000.0) as i16).to_le_bytes()).collect::<Vec<u8>>()).unwrap();
        w.finish().unwrap();
        let (mut e, b) = (Editor::new(Song::default()), Bank::new(48000, Processing::Float32, None));
        let r = now(&mut e, &b, "slice_media", json!({"path": f, "how": "sounding"})).unwrap();
        assert!(r.contains("3 個のスライス") && r.contains("C2 (36): 0.1") && r.contains("高さ A3"), "{r}");
        let t = e.song().tracks[0].clone();
        assert!(r.contains(&format!("トラック {}", t.id)) && t.name == "声" && t.slicer().unwrap().slices.len() == 3);
        now(&mut e, &b, "write_notes", json!({"track_id": t.id, "bar": 1, "notes": "C2:1 D2:1 C#2:1"})).unwrap();
        let l = now(&mut e, &b, "listen_song", json!({})).unwrap();
        assert!(l.contains("LUFS"), "{l}");
        assert!(now(&mut e, &b, "get_song_notes", json!({"track_id": t.id})).unwrap().contains("37 (スライス 2)"));
        let s = now(&mut e, &b, "song_summary", json!({})).unwrap();
        assert!(s.contains("slicer: 3 スライス (鍵 36〜38)") && !s.contains("\"slices\""), "{s}");
        assert!(now(&mut e, &b, "song_summary", json!({"track_ids": [t.id]})).unwrap().contains("\"slices\":[{"));
        // 同じトラックの、後ろの半分だけを切り直す
        let r = now(&mut e, &b, "slice_media", json!({"media": t.slicer().unwrap().slices[0].media, "track_id": t.id, "from": 1.2, "how": "equal", "count": 2})).unwrap();
        assert!(r.contains("2 個のスライス") && e.song().tracks.len() == 1 && e.song().tracks[0].slicer().unwrap().slices.len() == 4, "{r}");
        // 1 つの音で、メロディーを弾く
        let r = now(&mut e, &b, "slice_media", json!({"path": f, "from": 0.8, "to": 1.1, "melody": true, "name": "メロディー"})).unwrap();
        let p = e.song().tracks[1].slicer().unwrap().clone();
        assert!(r.contains("高さ C4") && (p.slices[0].root.unwrap() - 60.0).abs() < 0.2 && p.slices[0].keys == [36, 84], "{r} {p:?}");
        for bad in [json!({}), json!({"path": d.join("ない.wav")}), json!({"path": f, "from": 5.0}), json!({"path": f, "how": "equal"}), json!({"path": f, "track_id": "t99"})] {
            assert!(now(&mut e, &b, "slice_media", bad.clone()).is_err(), "{bad}");
        }
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn short_text_becomes_notes() {
        let (v, n) = parse_line("C4:1 D4:0.5!100 E4 | r:2 [C3 E3 G3]:4\"あ\" kick:1/2").unwrap();
        assert_eq!(n, 8.5);
        assert_eq!(v[0], (0.0, 1.0, 60, None, None));
        assert_eq!(v[1], (1.0, 0.5, 62, Some(100), None));
        assert_eq!(v[2], (1.5, 0.5, 64, None, None));
        assert_eq!(v[3], (4.0, 4.0, 48, None, Some("あ".into())));
        assert_eq!((v.len(), v[6].0, v[6].1, v[6].2), (7, 8.0, 0.5, 36));
        for bad in ["H4", "C4:", "[C4 E4", "C4:1\"あ", "C4:-1", "C4:1e9"] {
            assert!(parse_line(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn stems_in_a_folder_become_tracks() {
        let d = std::env::temp_dir().join(format!("ltv-stems-{}", std::process::id()));
        std::fs::create_dir_all(d.join("中のフォルダ")).unwrap();
        for (n, secs) in [("02 ベース.wav", 1), ("01 ドラム.wav", 2)] {
            let mut w = lemonteavideo_media::wav_file::WavFile::create(&d.join(n), 48000, 2, 16, false).unwrap();
            w.write(&vec![1u8; 48000 * 4 * secs]).unwrap();
            w.finish().unwrap();
        }
        std::fs::write(d.join("メモ.txt"), "x").unwrap();
        std::fs::write(d.join("壊れた.wav"), "x").unwrap();
        let mut e = Editor::new(Song::default());
        let b = Bank::new(48000, Processing::Float32, None);
        let r = now(&mut e, &b, "import_audio", json!({"paths": [d]})).unwrap();
        assert!(r.starts_with("2 個") && r.contains("壊れた.wav"), "{r}");
        let s = e.song();
        assert_eq!(s.tracks.iter().map(|t| (t.name.as_str(), t.clips[0].as_audio().unwrap().secs)).collect::<Vec<_>>(), [("01 ドラム", 2.0), ("02 ベース", 1.0)]);
        // 同じファイルは、素材を増やさない
        now(&mut e, &b, "import_audio", json!({"paths": [d.join("02 ベース.wav")], "at": 3840})).unwrap();
        assert_eq!((e.song().media.len(), e.song().tracks.len(), e.song().tracks[2].clips[0].at), (2, 3, 3840));
        assert!(now(&mut e, &b, "import_audio", json!({"paths": [d.join("ない.wav")]})).is_err());
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// 音量をそろえる: それぞれ・差を残して・できない頼み方
    #[test]
    fn clips_are_made_as_loud_as_asked() {
        let d = std::env::temp_dir().join(format!("ltv-normalize-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let x = crate::clips::tests::sound(&[(1.0, 0.1), (1.0, 0.4), (1.0, 0.0)], 48000);
        let mut w = lemonteavideo_media::wav_file::WavFile::create(&d.join("歌.wav"), 48000, 1, 32, true).unwrap();
        w.write(&x.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<_>>()).unwrap();
        w.finish().unwrap();
        let mut e = Editor::new(Song::default());
        let b = Bank::new(48000, Processing::Float32, None);
        now(&mut e, &b, "import_audio", json!({"paths": [d.join("歌.wav")]})).unwrap();
        let (t, c) = (e.song().tracks[0].id.clone(), e.song().tracks[0].clips[0].id.clone());
        // 120 bpm の 2 拍 = 1 秒
        for at in [4 * TICKS, 2 * TICKS] {
            now(&mut e, &b, "edit_song", json!({"commands": [{"op": "split_clips", "ids": [c], "at": at}]})).unwrap();
        }
        let gains = |e: &Editor| e.song().tracks[0].clips.iter().map(|c| (c.as_audio().unwrap().gain_db * 10.0).round() / 10.0).collect::<Vec<_>>();
        let r = now(&mut e, &b, "normalize_clips", json!({"track_ids": [t]})).unwrap();
        assert!(gains(&e) == [19.0, 7.0, 0.0] && r.contains("音がないので") && r.contains("-20.0 dB"), "{:?} {r}", gains(&e));
        now(&mut e, &b, "undo_song", json!({})).unwrap();
        assert_eq!(gains(&e), [0.0; 3]);
        let ids: Vec<String> = e.song().tracks[0].clips.iter().map(|c| c.id.clone()).collect();
        now(&mut e, &b, "normalize_clips", json!({"clip_ids": ids, "target": -3, "together": true})).unwrap();
        assert_eq!(gains(&e), [5.0, 5.0, 0.0]);
        now(&mut e, &b, "normalize_clips", json!({"clip_ids": [ids[0]], "to": "loudness", "target": -30})).unwrap();
        assert!((-12.0..-7.0).contains(&gains(&e)[0]) && gains(&e)[1] == 5.0, "{:?}", gains(&e));
        for bad in [json!({}), json!({"clip_ids": ["x"]}), json!({"track_ids": ["x"]}), json!({"clip_ids": [ids[0]], "to": "rms"}), json!({"clip_ids": [ids[0]], "target": 3})] {
            assert!(now(&mut e, &b, "normalize_clips", bad).is_err());
        }
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_song_can_be_made_from_scratch() {
        let mut e = Editor::new(Song::default());
        let b = Bank::new(48000, Processing::Float32, None);
        let r = now(&mut e, &b, "edit_song", json!({"commands": [
            {"op": "set_song", "name": "朝の歌"},
            {"op": "set_tempo", "tempo": [{"at": 0, "bpm": 96}]},
            {"op": "set_chords", "chords": [{"at": 0, "len": 15360, "chord": "C"}, {"at": 15360, "len": 15360, "chord": "G7"}]},
            {"op": "add_track", "track": {"name": "メロディー", "kind": "notes", "source": {"type": "synth", "preset": "soft_lead"}}},
            {"op": "add_track", "track": {"name": "ドラム", "kind": "notes", "source": {"type": "synth", "preset": "drums"}}},
        ]})).unwrap();
        let ids: Vec<String> = e.song().tracks.iter().map(|t| t.id.clone()).collect();
        assert!(r.contains(&ids[0]) && r.starts_with("5 個"), "{r}");
        // とても大きな小節の番号は、断る
        for bar in [i64::MAX, i64::MIN, 0, LAST_BAR as i64 + 1] {
            assert!(now(&mut e, &b, "write_notes", json!({"track_id": ids[0], "bar": bar, "notes": "C4:1"})).unwrap_err().contains("小節の番号"));
            assert!(now(&mut e, &b, "write_chords", json!({"chords": "C", "to_bar": bar})).is_err() && now(&mut e, &b, "listen_song", json!({"from_bar": bar})).is_err());
        }
        now(&mut e, &b, "write_notes", json!({"track_id": ids[0], "bar": 1, "notes": "C5:1 E5:1 G5:2 | F5:1.5 D5:0.5 B4:2"})).unwrap();
        now(&mut e, &b, "write_notes", json!({"track_id": ids[1], "bar": 1, "repeat": 2, "notes": ["kick:1 r:1 kick:1 r:1", "r:1 snare:1 r:1 snare:1", "hat:0.5 hat hat hat hat hat hat hat"]})).unwrap();
        let c = &e.song().tracks[1].clips[0];
        assert_eq!((c.at, c.end(&e.song().map()), c.as_notes().unwrap().list.len()), (0, 30720, 24));
        // 同じ所に書き直す・後ろに続ける
        now(&mut e, &b, "write_notes", json!({"track_id": ids[0], "bar": 2, "notes": "G4:4", "replace": true})).unwrap();
        now(&mut e, &b, "write_notes", json!({"track_id": ids[0], "bar": 2, "beat": 3, "notes": "A4:4"})).unwrap();
        let n = now(&mut e, &b, "get_song_notes", json!({"track_id": ids[0], "from_bar": 2, "to_bar": 2})).unwrap();
        assert!(n.contains("2.1 4 G4 96") && n.contains("2.3 4 A4 96") && !n.contains("F5"), "{n}");
        assert_eq!(e.song().tracks[0].clips[0].end(&e.song().map()), 46080);
        let s = now(&mut e, &b, "song_summary", json!({})).unwrap();
        assert!(s.contains("朝の歌") && s.contains("1.1 から 96") && s.contains("2.1 G7 (4 拍)") && s.contains("synth:soft_lead"), "{s}");
        let l = now(&mut e, &b, "listen_song", json!({"from_bar": 1, "to_bar": 2})).unwrap();
        assert!(l.contains("マスター: -") && l.contains("LUFS") && !l.contains("音がありません"), "{l}");
        now(&mut e, &b, "undo_song", json!({})).unwrap();
        assert_eq!(e.song().tracks[0].clips[0].end(&e.song().map()), 30720);
        // 失敗したときは、何も変わらない
        let before = e.song().clone();
        assert!(now(&mut e, &b, "edit_song", json!({"commands": [{"op": "set_song", "name": "x"}, {"op": "remove_tracks", "ids": ["zz"]}]})).is_err());
        assert!(now(&mut e, &b, "write_notes", json!({"track_id": ids[0], "bar": 0, "notes": "C4"})).is_err());
        assert_eq!(*e.song(), before);
        // 消した音符の番号は、あとから書いた音符に使わない（スライサーの映像の手直しは、番号で見分ける）
        let clip = e.song().track(&ids[0]).unwrap().clips[0].clone();
        let last = clip.as_notes().unwrap().last_id();
        e.apply(Op::EditNotes { clip: clip.id.clone(), add: vec![], set: vec![], remove: vec![last] }).unwrap();
        now(&mut e, &b, "write_notes", json!({"track_id": ids[0], "bar": 1, "beat": 4, "notes": "C3:0.5"})).unwrap();
        let n = e.song().clip(&clip.id).unwrap().as_notes().unwrap().clone();
        assert_eq!((n.list.iter().find(|x| x.key == 48).map(|x| x.id), n.list.iter().any(|x| x.id == last)), (Some(last + 1), false));
    }

    #[test]
    fn chords_and_backing_are_made() {
        let mut e = Editor::new(Song::default());
        let b = Bank::new(48000, Processing::Float32, None);
        assert!(now(&mut e, &b, "make_backing", json!({"style": "pop", "parts": ["bass"]})).unwrap_err().contains("write_chords"));
        now(&mut e, &b, "write_chords", json!({"chords": "royal7", "to_bar": 8})).unwrap();
        now(&mut e, &b, "write_chords", json!({"chords": "Dm7 G7", "from_bar": 3})).unwrap();
        assert!(now(&mut e, &b, "write_chords", json!({"melody_track_id": "t9"})).is_err() && now(&mut e, &b, "write_chords", json!({})).is_err());
        let names: Vec<String> = e.song().chords.iter().map(|c| c.chord.name(false)).collect();
        assert_eq!(names, ["FM7", "G7", "Dm7", "G7", "FM7", "G7", "Em7", "Am7"]);
        let r = now(&mut e, &b, "make_backing", json!({"style": "dance", "parts": ["drums", "bass", "arp"]})).unwrap();
        assert!(r.contains("3 個") && r.contains("1.1〜9.1"), "{r}");
        assert_eq!(e.song().tracks.len(), 3);
        now(&mut e, &b, "make_backing", json!({"style": "dance", "parts": ["bass"], "seed": 4, "from_bar": 1, "to_bar": 8})).unwrap();
        assert_eq!(e.song().tracks.len(), 3);
        let l = now(&mut e, &b, "listen_song", json!({})).unwrap();
        assert!(l.lines().filter(|l| l.contains("LUFS")).count() == 4, "{l}");
    }

    #[test]
    fn singing_can_be_tuned_and_harmonized() {
        use crate::sing::pitch::tests::sing;
        let dir = std::env::temp_dir().join(format!("ltv-ai-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("v.wav");
        let note = |t: f64| if (0.1..0.9).contains(&t) { Some(64.3) } else if (1.1..1.9).contains(&t) { Some(66.8) } else { None };
        let x: Vec<f64> = sing(48000, 2.0, note, |t| note(t).map_or(0.0, |_| 1.0)).into_iter().map(|v| v as f64).collect();
        crate::bank::tests::wav(&p, &x);
        let mut e = Editor::new(Song::default());
        let b = Bank::new(48000, Processing::Float32, None);
        now(&mut e, &b, "edit_song", json!({"commands": [
            {"op": "add_media", "media": {"id": "m1", "path": p.to_string_lossy(), "secs": 2.0, "channels": 1}},
            {"op": "add_track", "track": {"name": "歌", "kind": "audio", "clips": [{"at": 0, "audio": {"media": "m1", "from": 0.0, "secs": 2.0}}]}},
            {"op": "set_chords", "chords": [{"at": 0, "len": 15360, "chord": "C"}]},
        ]})).unwrap();
        let c = e.song().tracks[0].clips[0].id.clone();
        assert!(now(&mut e, &b, "tune_voice", json!({"clip_id": c, "to": "scale"})).unwrap_err().contains("split_voice"));
        let l = now(&mut e, &b, "split_voice", json!({"clip_id": c})).unwrap();
        assert!(l.lines().count() == 3 && l.contains("E4+30c") && l.contains("G4-20c"), "{l}");
        now(&mut e, &b, "tune_voice", json!({"clip_id": c, "to": "scale", "vibrato": 0.5})).unwrap();
        now(&mut e, &b, "edit_voice", json!({"clip_id": c, "set": [{"id": 2, "note": "A4", "shift_ms": 20}]})).unwrap();
        let l = now(&mut e, &b, "get_voice_notes", json!({"clip_id": c})).unwrap();
        assert!(l.contains("E4+0c E4+30c vibrato 0.5") && l.contains("A4+0c G4-20c shift_ms 20 vibrato 0.5"), "{l}");
        let r = now(&mut e, &b, "make_harmony", json!({"clip_id": c, "part": "third_down"})).unwrap();
        assert!(r.contains(&e.song().tracks[1].id) && r.contains(&e.song().tracks[1].clips[0].id), "{r}");
        assert!(now(&mut e, &b, "make_harmony", json!({"clip_id": c, "part": "third_up", "bars": [[90, 91]]})).is_err());
        let t = &e.song().tracks[1];
        let v: Vec<f64> = t.clips[0].as_audio().unwrap().voice.as_ref().unwrap().notes.iter().map(|n| n.pitch.round()).collect();
        // C のコードで、ミ → ド。長いラには、ミの半音隣のファではなく、ミ
        assert_eq!((v, t.channel.gain_db), (vec![60.0, 64.0], -12.0));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// 書き出し・保存は、すでにあるファイルと素材を、黙って置き換えない。パラは、ソロにしていても全部鳴る
    #[test]
    fn files_are_never_replaced_silently() {
        let dir = std::env::temp_dir().join(format!("ltv-ai-files-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut e = crate::render::tests::small();
        let b = Bank::new(48000, Processing::Float32, None);
        let ids: Vec<String> = e.song().tracks.iter().map(|t| t.id.clone()).collect();
        now(&mut e, &b, "edit_song", json!({"commands": [{"op": "set_channel", "track": ids[0], "solo": true}]})).unwrap();
        let out = json!({"folder": dir, "name": "曲", "formats": ["wav"], "stems": true});
        let r = now(&mut e, &b, "export_song", out.clone()).unwrap();
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2, "{r}");
        for f in std::fs::read_dir(&dir).unwrap().flatten() {
            let p = crate::pcm::Pcm::load::<f32>(&f.path(), None, 2, 48000, &AtomicBool::new(false), &mut |_| {}).unwrap();
            let mut x = vec![0f32; 48000];
            p.read(0, 0, &mut x);
            assert!(x.iter().any(|v| v.abs() > 0.01), "{}", f.path().display());
        }
        assert!(now(&mut e, &b, "export_song", out.clone()).unwrap_err().contains("overwrite"));
        let mut again = out;
        again["overwrite"] = json!(true);
        now(&mut e, &b, "export_song", again).unwrap();
        // 素材
        let wav = std::fs::read_dir(&dir).unwrap().flatten().next().unwrap().path();
        now(&mut e, &b, "import_audio", json!({"paths": [wav]})).unwrap();
        let s = e.song();
        assert!(check_target(s, &wav, true).unwrap_err().contains("素材"));
        assert!(check_target(s, &dir, true).is_err() && check_target(s, Path::new("a.wav"), true).is_err() && check_target(s, &dir.join("新.wav"), false).is_ok());
        let f = dir.join("a.ltvsong");
        assert!(check_save(s, &dir.join("a.wav"), None, false).is_err() && check_save(s, &f, None, false).is_ok());
        std::fs::write(&f, "x").unwrap();
        assert!(check_save(s, &f, None, false).is_err() && check_save(s, &f, Some(&f), false).is_ok() && check_save(s, &f, None, true).is_ok());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn the_guide_and_the_tools_match() {
        let g = guide();
        for w in ["soft_lead", "- eq ", "write_notes", "set_chords"] {
            assert!(g.contains(w), "{w}");
        }
        let v = tools();
        assert_eq!(v.iter().map(|t| t["name"].as_str().unwrap()).collect::<Vec<_>>(), NAMES);
    }
}
