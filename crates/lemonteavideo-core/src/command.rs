//! 編集コマンド。
//!
//! GUI の操作・CLI・MCP（AI 操作。`lemonteavideo-mcp`）はすべてこの `Command` を経由してプロジェクトを変更する。
//! コマンドは JSON でシリアライズでき、`{"op": "split_clip", ...}` の形式で外部から送れる。
//! Undo/Redo はプロジェクト全体のスナップショットで実現する（プロジェクトは小さいため十分に軽い）。

use crate::history::Snap;
use crate::project::*;
use crate::time::Rational;
use serde::{Deserialize, Serialize};
use serde_json::Map;
use std::collections::HashMap;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Command {
    /// メディアを登録する。`info` はプローブ結果（CLI/GUI が事前に取得して渡す）。
    AddMedia {
        path: String,
        #[serde(default)]
        info: Option<MediaInfo>,
        #[serde(default)]
        proxy: Option<ProxyRef>,
        #[serde(default)]
        fingerprint: Option<Fingerprint>,
    },
    SetProxy {
        media_id: String,
        proxy: Option<ProxyRef>,
    },
    /// 素材の VR の映像の種類を手で決める（メタデータのない録画など）。`flat` は「VR ではない」、None はファイルのメタデータのとおりに戻す
    SetMediaVr {
        media_id: String,
        vr: Option<crate::vr::Vr>,
    },
    /// 素材の映像の処理（インターレース解除・クロップ・画素の縦横比など）を設定する。何もしない設定なら外す。
    /// 処理が変わると、前の処理で作ったプロキシは使わなくなる（`Media::proxy_matches_fx`。作り直す）
    SetMediaFx {
        media_id: String,
        fx: crate::source::SourceFx,
        /// 映像トラックを変えたとき、そのトラックの情報（`Media::info` の映像をこれに替える）
        #[serde(default, skip_serializing_if = "Option::is_none")]
        video: Option<crate::project::VideoInfo>,
    },
    /// 素材のファイルの場所を変える（移した素材のつなぎ直し）。クリップ・同期・文字起こしはそのまま。`info`・`fingerprint`・`proxy` は
    /// 新しいファイルを調べた結果で、GUI・MCP が渡す（`lemonteavideo_media::relink`。省略は今のまま）。並びの違うファイルなら、
    /// クリップの使うストリームを「何本目の映像・音声か」で合わせる。種類（動画・画像・音声）の違うもの・使っている音声や映像のないものは断る
    RelinkMedia {
        media_id: String,
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        info: Option<MediaInfo>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fingerprint: Option<Fingerprint>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        proxy: Option<ProxyRef>,
        /// 今のプロキシを外す（中身の違うファイルに変えたとき）
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        clear_proxy: bool,
    },
    /// 素材をプロジェクトから外す（ファイルは消さない）。その素材の文字起こしも消す。
    /// どこかのタイムライン・グループ・マルチカメラに置かれている素材があれば、何も外さずに断る
    RemoveMedia {
        media_ids: Vec<String>,
    },
    /// 素材のフォルダを作る（`parent` の中に。None は一番上）。created: [フォルダ]
    AddFolder {
        name: String,
        #[serde(default)]
        parent: Option<String>,
    },
    RenameFolder {
        folder_id: String,
        name: String,
    },
    /// フォルダを消す。`contents` が true なら中の素材とフォルダもいっしょに消す（素材は remove_media と同じで、
    /// 置かれている素材があれば何も消さずに断る）。false なら中身はひとつ上へ出す
    RemoveFolder {
        folder_id: String,
        #[serde(default)]
        contents: bool,
    },
    /// 素材の一覧の並びを変える: `media_ids` をこの順に、素材 `before` の前（None は最後）へ
    ReorderMedia {
        media_ids: Vec<String>,
        #[serde(default)]
        before: Option<String>,
    },
    /// フォルダの一覧の並びを変える: `folder_ids` をこの順に、フォルダ `before` の前（None は最後）へ。入っている所は変えない（`MoveToFolder`）
    ReorderFolders {
        folder_ids: Vec<String>,
        #[serde(default)]
        before: Option<String>,
    },
    /// タイムライン・グループの一覧の並びを変える: `timeline_ids` をこの順に、`before` の前（None は最後）へ
    ReorderTimelines {
        timeline_ids: Vec<String>,
        #[serde(default)]
        before: Option<String>,
    },
    /// 素材とフォルダを、フォルダ `folder`（None は一番上）へ移す
    MoveToFolder {
        #[serde(default)]
        media_ids: Vec<String>,
        #[serde(default)]
        folder_ids: Vec<String>,
        folder: Option<String>,
    },
    /// HTML への書き出しの設定（`crate::html::HtmlSettings`）を丸ごと替える。None ははじめの設定に戻す
    SetHtmlSettings {
        settings: Option<Box<crate::html::HtmlSettings>>,
    },
    /// アニメーション（ベクター。`crate::animation`）を作る。`symbols` がなければ、レイヤー 1 枚・`length` フレーム（省略は 48）の空のステージだけ。
    /// 大きさ・フレームレートの省略は 1920x1080・24。`root` はステージにするシンボル（省略は `symbols` の最初のもの）。`kind` を transition に
    /// すると、自作のトランジション（`set_clip_transition` の kind を {"animation": ID} にして使う）。created: [アニメーション]
    CreateAnimation {
        name: String,
        #[serde(default)]
        kind: Option<crate::animation::AnimationKind>,
        #[serde(default)]
        width: Option<u32>,
        #[serde(default)]
        height: Option<u32>,
        #[serde(default)]
        frame_rate: Option<Rational>,
        #[serde(default)]
        length: Option<u32>,
        #[serde(default)]
        root: Option<String>,
        #[serde(default)]
        symbols: Vec<crate::animation::Symbol>,
        /// 大きさとフレームレートを同期するタイムライン。渡した中身を、その設定に合わせて直す（`SetAnimation` と同じ）。空の文字なら同期しない。
        /// 省略すると、同じ大きさ・フレームレートのタイムラインがあれば、それと同期する
        #[serde(default)]
        timeline_id: Option<String>,
    },
    /// アニメーションの名前・大きさ・フレームレート・ステージを変える（書いた項目だけ）。`timeline_id` を渡すと、大きさとフレームレートを
    /// そのタイムラインの設定と同期する（空の文字でやめる）。絵の見た目と動きの速さは変わらない。同期しているときに、大きさか
    /// フレームレートを渡すと、同期をやめる
    SetAnimation {
        animation_id: String,
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        kind: Option<crate::animation::AnimationKind>,
        #[serde(default)]
        width: Option<u32>,
        #[serde(default)]
        height: Option<u32>,
        #[serde(default)]
        frame_rate: Option<Rational>,
        #[serde(default)]
        root: Option<String>,
        #[serde(default)]
        timeline_id: Option<String>,
    },
    /// アニメーションを写す（元のもののすぐ後ろに）。created: [新しいアニメーション]
    DuplicateAnimation {
        animation_id: String,
        name: String,
    },
    /// アニメーションを消す。どこかのタイムライン・グループに置かれていれば断る
    RemoveAnimation {
        animation_id: String,
    },
    /// シンボル（部品）を作る・変える（書いた項目だけ。`layers` は中身を丸ごと替える）。`symbol_id` のものがなければ作る（省略なら名前を付ける）。
    /// created: 作ったときだけ [シンボル]
    SetSymbol {
        animation_id: String,
        #[serde(default)]
        symbol_id: Option<String>,
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        length: Option<u32>,
        #[serde(default)]
        layers: Option<Vec<crate::animation::AnimLayer>>,
    },
    /// シンボルを消す（ステージと、ほかのシンボルに置かれているものは消せない）
    RemoveSymbol {
        animation_id: String,
        symbol_id: String,
    },
    /// シンボル `symbol_id`（省略はステージ）のレイヤーを作る・変える（書いた項目だけ。`cels` は絵を丸ごと替える）。`layer_id` のものがなければ
    /// 作る（一番上に）。`mask` は切り抜く形のレイヤー（"" で外す）、`below` はこのレイヤーのすぐ下へ移す（"" で一番上へ）。
    /// created: 作ったときだけ [レイヤー]
    SetLayer {
        animation_id: String,
        #[serde(default)]
        symbol_id: Option<String>,
        #[serde(default)]
        layer_id: Option<String>,
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        cels: Option<Vec<crate::animation::Cel>>,
        #[serde(default)]
        opacity: Option<f64>,
        #[serde(default)]
        blend: Option<crate::effects::BlendMode>,
        #[serde(default)]
        mask: Option<String>,
        #[serde(default)]
        mask_invert: Option<bool>,
        #[serde(default)]
        hidden: Option<bool>,
        #[serde(default)]
        locked: Option<bool>,
        #[serde(default)]
        below: Option<String>,
    },
    RemoveLayer {
        animation_id: String,
        #[serde(default)]
        symbol_id: Option<String>,
        layer_id: String,
    },
    /// フレーム `at` から始まる絵を作る・変える（書いた項目だけ。`tween` は null で外す）。前の絵は `at` で終わる
    SetCel {
        animation_id: String,
        #[serde(default)]
        symbol_id: Option<String>,
        layer_id: String,
        at: u32,
        #[serde(default)]
        items: Option<crate::animation::Items>,
        #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::project::present")]
        tween: Option<Option<crate::animation::Tween>>,
    },
    /// フレーム `at` から始まる絵を消す（前の絵が、次の絵の手前まで続く）
    RemoveCel {
        animation_id: String,
        #[serde(default)]
        symbol_id: Option<String>,
        layer_id: String,
        at: u32,
    },
    /// フレーム `at` に見えている絵の中のものを、足す・変える・消す。`set` のそれぞれは、`id` か `index`（0 が一番下）のものに、書いた項目だけを
    /// 重ねる（null の項目は消す。`type` が違えば丸ごと替える）。どちらもないか、その `id` のものがなければ、新しく足す（`below` のもののすぐ下。
    /// 省略は一番上）。番号は、どれも変える前の並びのもの
    EditItems {
        animation_id: String,
        #[serde(default)]
        symbol_id: Option<String>,
        layer_id: String,
        at: u32,
        #[serde(default)]
        set: Vec<Map<String, serde_json::Value>>,
        #[serde(default)]
        remove: Vec<crate::animation::ItemRef>,
        #[serde(default)]
        below: Option<crate::animation::ItemRef>,
    },
    /// 置いたアニメーションのクリップの、使うアニメーションと動かし方を変える（書いた項目だけ）
    SetClipAnimation {
        timeline_id: String,
        clip_id: String,
        #[serde(default)]
        animation_id: Option<String>,
        #[serde(default)]
        play: Option<crate::animation::ClipPlay>,
        #[serde(default)]
        snap_frames: Option<bool>,
    },
    /// マルチカメラ用のシーケンスを作成する。アングルごとに映像トラックと音声トラックを 1 本ずつ作り、素材を同期位置に置く
    /// （映像と音声のクリップはリンク。音声トラックの `angle` が映像トラックの ID）。音声だけの素材は音声トラックだけ（音声だけのアングル）、
    /// 静止画は映像トラックだけ。トラックは映像をすべて並べたあと、音声をアングルの順（音声だけのアングルは最後）で並べる。
    /// 同期位置は最小値が 0 になるよう正規化される。
    /// 音声（ミックスに含める = 音声トラックのミュートの逆）は、最初の動画で音声のあるアングル 1 つだけを有効にする
    /// （なければ音声のある最初のアングル。ほかは「同期と音声の調整」で有効にできる）。
    CreateMulticam {
        name: String,
        angles: Vec<NewAngle>,
        #[serde(default)]
        settings: Option<SequenceSettings>,
    },
    /// アングル全体の同期位置: 最初のクリップの同期位置が `offset` になるよう、アングルの映像トラックと組の音声トラックの
    /// クリップをすべて同じだけずらす（音声だけを映像からずらしていれば、そのずれは保つ）
    SetAngleOffset {
        timeline_id: String,
        angle_id: String,
        offset: Rational,
    },
    /// アングルの、ネスト内の時刻 `at` のクリップだけ同期位置を変える（頭の位置はそのまま、素材の中身をずらす）。
    /// 組の音声トラックの同じ区間のクリップも同じだけずらす（音声のクリップが区間の端をまたいでいれば、そこで分ける）。
    /// 途中から大きくずれたアングルを、分割したあとその部分だけ合わせ直すときに使う
    SetAngleOffsetAt {
        timeline_id: String,
        angle_id: String,
        at: Rational,
        offset: Rational,
    },
    /// アングルの音声（組の音声トラック）: ミックスに含めるか（トラックのミュートの逆）・音量（トラックの音量）・音声ストリーム
    SetAngleAudio {
        timeline_id: String,
        angle_id: String,
        audio: AngleAudio,
    },
    /// クリップを直前の隣接するクリップ（同じ素材）とつなげて 1 つにする。右側は左側の同期位置に合わせる。
    /// マルチカメラのアングルの映像のクリップなら、組の音声トラックの同じ切れ目もつなげる
    JoinClips {
        timeline_id: String,
        clip_id: String,
    },
    /// 素材をまとめてグループを作る（選んだ順に前から並べる。映像は Video 1、音声は Audio 1〜 にリンクして置く）。
    /// アルファマットの素材（`<本体の名前>.alpha.<拡張子>`。`io::is_alpha_matte_of`）が本体と一緒にあれば、並べずに本体と同じ時刻の
    /// 別のトラックに置き、本体のトラックのトラックマット（黒背景の録画の明るさ）にする。created: [グループ]
    CreateGroup {
        name: String,
        media_ids: Vec<String>,
        #[serde(default)]
        settings: Option<SequenceSettings>,
    },
    /// 作曲プロジェクトの素材 `media_id` の、スライサーの映像のグループを作る（曲の音も、同じグループに置く）か、
    /// 前に作ったグループ `timeline_id` の中身を、今の曲に合わせる（`song_film`）。`tracks` の ID は付け直す。created: [グループ]
    SetSongFilm {
        media_id: String,
        #[serde(default)]
        timeline_id: Option<String>,
        name: String,
        /// 新しく作るときの設定（None なら、プロジェクトの設定）
        #[serde(default)]
        settings: Option<SequenceSettings>,
        /// 曲の側の動画の場所 → 素材の ID
        #[serde(default)]
        files: std::collections::BTreeMap<String, String>,
        /// 曲の側で鳴らしていないトラックは `muted`。動画が見つからないクリップは、素材の ID を空に
        tracks: Vec<Track>,
    },
    /// シーケンスの名前を変える
    RenameTimeline {
        timeline_id: String,
        name: String,
    },
    /// シーケンスを複製する（トラック・クリップの ID は新しくなる）
    DuplicateTimeline {
        timeline_id: String,
        name: String,
    },
    /// シーケンスを削除する（ほかのシーケンスにクリップとして置かれている場合はできない）
    DeleteTimeline {
        timeline_id: String,
    },
    /// クリップをまとめて新しいシーケンスにし、元の場所にはそのシーケンスのクリップ（ネスト）を置く。
    /// created: [新しいシーケンス, ネストのクリップ]
    GroupClips {
        timeline_id: String,
        clip_ids: Vec<String>,
        name: String,
    },
    /// シーケンスのクリップ（ネスト）を、マルチカメラとして使う（映像トラック 1 本だけを表示）か、普通のネスト（全体を合成）にするか
    SetClipMulticam {
        timeline_id: String,
        clip_id: String,
        multicam: bool,
    },
    /// マルチカメラのネスト全体を1クリップとして載せたタイムラインを作成する。
    CreateMulticamTimeline {
        name: String,
        multicam_id: String,
        #[serde(default)]
        audio_mode: MulticamAudioMode,
    },
    CreateTimeline {
        name: String,
        #[serde(default)]
        settings: Option<SequenceSettings>,
    },
    AddTrack {
        timeline_id: String,
        kind: TrackKind,
        #[serde(default)]
        name: String,
    },
    /// トラックを削除する（上のクリップも一緒に消える）。このトラックをマットにしている設定は解除する。
    /// マルチカメラの映像トラック（アングル）と、タイムラインで「このアングルの音声だけ」に使われている音声だけのアングルは消せない
    RemoveTrack {
        timeline_id: String,
        track_id: String,
    },
    AddClip {
        timeline_id: String,
        track_id: String,
        source: ClipSource,
        start: Rational,
        source_in: Rational,
        duration: Rational,
        /// リンク（同じ値のクリップは一緒に扱われる）
        #[serde(default, skip_serializing_if = "Option::is_none")]
        link: Option<String>,
    },
    DeleteClip {
        timeline_id: String,
        clip_id: String,
    },
    /// クリップを移動する。`track_id` を指定すると同じ種類（映像 / 音声）の別トラックへ移す。
    MoveClip {
        timeline_id: String,
        clip_id: String,
        start: Rational,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        track_id: Option<String>,
    },
    /// 複数のクリップ（とマーカー）を同じ時間 `offset` だけまとめて動かす（トラックはそのまま）。
    /// 1 つずつ動かすのと違い、一緒に動くクリップ同士の切れ目（とそのトランジション）は保たれる
    MoveClips {
        timeline_id: String,
        clip_ids: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        marker_ids: Vec<String>,
        offset: Rational,
    },
    /// 2 つのクリップ（同じ種類）の位置を入れ替える。`swap_plan` を参照。
    /// `linked` ならリンクしているクリップも一緒に動かす（重なるときはリンクしているクリップは動かさない）
    SwapClips {
        timeline_id: String,
        clip_a: String,
        clip_b: String,
        #[serde(default = "yes")]
        linked: bool,
    },
    /// コピーしたクリップを貼り付ける。`clips` の start は `at` からのずれ、`track` は同じ種類のトラックの中の番号（0 = V1 / A1）。
    /// 重なるときは、映像・音声それぞれ、まとめて 1 本ずつ上のトラックへずらして置ける所を探す（足りないトラックは作る）。
    /// ID とリンクは新しくする（貼り付けたクリップどうしのリンクは保つ）。マルチカメラの中には貼り付けない。
    /// created: 貼り付けたクリップ
    PasteClips {
        timeline_id: String,
        at: Rational,
        clips: Vec<PastedClip>,
    },
    /// タイムライン時刻 `at` でクリップを分割する。
    SplitClip {
        timeline_id: String,
        clip_id: String,
        at: Rational,
    },
    SetClipAngle {
        timeline_id: String,
        clip_id: String,
        angle_id: String,
    },
    /// マルチカメラ切り替え: トラック上の時刻 `at` で分割し、`at` 以降（次のカットまで）のアングルを変更する。
    /// 再生中にアングルをクリックしたときの操作。
    SwitchAngleAt {
        timeline_id: String,
        track_id: String,
        at: Rational,
        angle_id: String,
    },
    /// マルチカメラの音声を区間ごとに切り替える: トラックの [start, end) で分割し、その区間のマルチカメラのクリップの
    /// 音声の扱いを `audio_mode` にする（`{"angle": "a2"}` で 1 つのアングルの音声だけ）。
    /// `end` を省略すると、start から「同じ音声の扱いのクリップが続く間」（次に音声を切り替えた所まで）。
    SetMulticamAudioRange {
        timeline_id: String,
        track_id: String,
        start: Rational,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        end: Option<Rational>,
        audio_mode: MulticamAudioMode,
    },
    /// クリップの音声をミュートする / 戻す（複数可）
    SetClipMute {
        timeline_id: String,
        clip_ids: Vec<String>,
        muted: bool,
    },
    /// クリップを無効にする / 有効に戻す（複数可。無効のクリップは映像も音声も出さない）
    SetClipDisabled {
        timeline_id: String,
        clip_ids: Vec<String>,
        disabled: bool,
    },
    SetClipGain {
        timeline_id: String,
        clip_id: String,
        gain_db: f64,
    },
    /// 映像のクリップ `clip_id` の、タイムライン時刻 `at` のフレームを止めた静止画のクリップ（`Clip::freeze`）を `duration` の長さで作る。
    /// 静止画は元のクリップの写し（変形・色補正・クロマキーなど。キーフレームはその時刻の値で一定、音なし、トランジションなし）。
    /// - `insert`: すべてのトラックを `at` で切り、`at` より後ろ（マーカーも）を `duration` だけずらして、空いた所に置く
    /// - `above`: 元のクリップのトラックのすぐ上の映像トラックに置く（重なるクリップがあれば、その上に新しいトラックを作る）。
    ///   元のクリップと音はそのまま続く
    /// created: 静止画のクリップ（`above` で作ったトラックはその後ろ）
    InsertFreezeFrame {
        timeline_id: String,
        clip_id: String,
        at: Rational,
        duration: Rational,
        placement: FreezePlacement,
    },
    /// クリップの速度（倍率。`SPEED_MIN`〜`SPEED_MAX`）と、音程も変えるか（`change_pitch`。false = 音程を保つ）を変える。
    /// 素材の中で使う範囲はそのままで、タイムライン上の長さが `元の長さ × 元の速度 / 新しい速度` に変わる（フレームに丸める）。
    /// `clip_ids` はまとめて変えるクリップ（リンクした映像と音声など）。リンクした映像と音声の頭がずれていれば（J カットなど）、映像の頭は
    /// 動かさずに、音声を映像と合う位置に置く。
    /// 長くなって同じトラックの後ろのクリップに重なるとき: `ripple` なら同じトラックの後ろのクリップを長さの差だけずらす
    /// （短くなったときは詰める。`linked` なら、リンクした映像と音声はほかのトラックでも一緒に）。そうでなければ後ろのクリップの
    /// 手前までで切る（素材の終わりの側を使わなくなる）。計算は `lengths::speed_plan`。
    /// `keep_duration` なら長さ・位置は変えず、速度だけ変える（素材の中で使う範囲が変わる。置いたクリップに速度を付けるとき）
    SetClipSpeed {
        timeline_id: String,
        clip_ids: Vec<String>,
        speed: Rational,
        #[serde(default)]
        change_pitch: bool,
        #[serde(default)]
        ripple: bool,
        #[serde(default)]
        keep_duration: bool,
        #[serde(default = "yes")]
        linked: bool,
    },
    /// クリップの長さを値で決める（頭と速度はそのままで終わりを動かす。フレームに丸める）。計算は `lengths::plan`。`fit_speed` なら、
    /// 素材の範囲はそのままで速度を変えて長さを合わせる（文字・静止画など速度のないものは終わりを動かす。`follow` の `roll` は使えない）。
    /// `duration` は長さ（`relative` なら、今の長さに足す長さ。負なら短く）。素材の終わりなどで決めた長さにできないクリップは、できる所まで。
    /// 映像のクリップがあれば映像の長さを決め、音声は映像と終わりがそろっているものだけ一緒に変える（`linked` ならリンクした相手も。
    /// `clip_ids` に入れなくてよい）。`follow` は後ろのクリップの扱い（省略はマルチカメラのカットだけなら `roll`、ほかは `ripple`）
    SetClipDuration {
        timeline_id: String,
        clip_ids: Vec<String>,
        duration: Rational,
        #[serde(default)]
        relative: bool,
        #[serde(default)]
        follow: Option<crate::lengths::LengthFollow>,
        #[serde(default = "yes")]
        linked: bool,
        #[serde(default)]
        fit_speed: bool,
    },
    /// 逆再生（映像トラックの素材のクリップだけ。静止画 (freeze) は不可）。素材の範囲・長さは変えない
    SetClipReverse {
        timeline_id: String,
        clip_ids: Vec<String>,
        reverse: bool,
    },
    /// クリップの音声のチャンネルの割り当て（複数可）
    SetClipChannelMap {
        timeline_id: String,
        clip_ids: Vec<String>,
        channel_map: ChannelMap,
    },
    /// パン（定位）を付ける・外す（None で外して、今まで通り `channel_map` で割り当てる。外すと左右・前後のキーフレームも外れる）。
    /// 音声トラックの素材のクリップだけ（複数可）。素材を 1 本にまとめてから置く（`Clip::pan`）
    SetClipPan {
        timeline_id: String,
        clip_ids: Vec<String>,
        pan: Option<Pan>,
    },
    AddMarker {
        timeline_id: String,
        time: Rational,
        name: String,
        #[serde(default)]
        comment: String,
    },
    RemoveMarker {
        timeline_id: String,
        marker_id: String,
    },
    /// 色 `color` のマーカー（省略するとすべてのマーカー）に、時刻順に `names` の名前を付ける（1 番目の名前 → 時刻がいちばん早いマーカー …）。
    /// 名前がマーカーより多ければ余りは使わず、少なければ残りのマーカーはそのまま
    RenameMarkersByColor {
        timeline_id: String,
        #[serde(default)]
        color: Option<String>,
        names: Vec<String>,
    },
    /// マーカーの名前・コメント・色・時刻・チャプター扱いを変更する（指定した項目だけ）。色は "" で既定に戻す
    EditMarker {
        timeline_id: String,
        marker_id: String,
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        comment: Option<String>,
        #[serde(default)]
        color: Option<String>,
        #[serde(default)]
        time: Option<Rational>,
        #[serde(default)]
        chapter: Option<bool>,
        /// 範囲の長さ（0 で時点だけのマーカーに戻す）
        #[serde(default)]
        duration: Option<Rational>,
    },
    /// マルチカメラクリップの音声の扱い（mixed / follow_video / none）を変更する
    SetClipAudioMode {
        timeline_id: String,
        clip_id: String,
        audio_mode: MulticamAudioMode,
    },
    /// クリップをリンクする（同じ `link` のクリップは一緒に扱われる）。None でリンク解除
    SetClipLink {
        timeline_id: String,
        clip_ids: Vec<String>,
        link: Option<String>,
    },
    /// シーケンスの解像度・フレームレート・サンプルレート・色空間を変更する。
    /// `adjust` を指定すると、解像度が変わったときに配置が崩れないよう、このタイムラインのクリップの拡大・位置
    /// （文字は大きさ・位置も）を同じ倍率で直す。このタイムラインを使うグループのクリップは、見た目の大きさが変わらないよう拡大を直す
    SetTimelineSettings {
        timeline_id: String,
        settings: SequenceSettings,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        adjust: Option<LayoutAdjust>,
    },
    /// シーケンスの設定のうち、`settings` に書いた項目だけを変える (書かなかった項目は今の値のまま)。
    /// 確かめることと `adjust` は `SetTimelineSettings` と同じ
    PatchTimelineSettings {
        timeline_id: String,
        settings: crate::project::SequenceSettingsPatch,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        adjust: Option<LayoutAdjust>,
    },
    /// 文字起こし結果を登録する。同じ素材・同じ音声ストリームの既存の文字起こしのうち、
    /// 新しい範囲と重なる行は置き換えられる（範囲を指定した再文字起こし）。
    AddTranscript {
        media_id: String,
        #[serde(default)]
        stream_index: Option<u32>,
        range_start: Rational,
        range_end: Rational,
        #[serde(default)]
        language: String,
        #[serde(default)]
        model: String,
        segments: Vec<TranscriptSegment>,
    },
    RemoveTranscript {
        transcript_id: String,
    },
    /// クリップの位置・拡大率・回転・不透明度（None で既定 = 素材の解像度どおりの大きさ（拡大 1）で中央）
    SetClipTransform {
        timeline_id: String,
        clip_id: String,
        transform: Option<Transform>,
    },
    /// 手ブレ補正を設定・解除する（None で解除）。補正には素材の動きの解析が必要（GUI の「手ブレ補正」）
    SetClipStabilize {
        timeline_id: String,
        clip_id: String,
        stabilize: Option<Stabilize>,
    },
    /// クリップの VR での向き（`VrView`）を設定・解除する（None で解除）。映像のトラックのクリップだけ。`kind` が VR の種類なら、VR の映像を普通の
    /// 画面に切り出す（VR のタイムラインでは、正面と水平を直す）。`kind` が `flat` なら、VR のタイムラインの空間に置く向き・大きさ・距離。
    /// 切り出しを付ける・外すときは、画面の中での大きさが変わらないように拡大を直す
    SetClipVr {
        timeline_id: String,
        clip_id: String,
        vr: Option<crate::vr::VrView>,
    },
    /// 色補正（基本補正・色相環・トーンカーブ・LUT）を設定・解除する（None で解除）。映像のクリップだけ。タイムラインの「色拡張」がオンのときだけ設定できる
    SetClipColor {
        timeline_id: String,
        clip_id: String,
        color: Option<ColorCorrection>,
    },
    /// クロマキーを設定・解除する（None で解除）。映像のクリップだけ。色拡張がオフでも使えるが、
    /// スピル除去（`spill` が 0 より大きい）を付ける・変えるのは色拡張がオンのときだけ
    SetClipChromaKey {
        timeline_id: String,
        clip_id: String,
        key: Option<ChromaKey>,
    },
    /// 値 `param` のキーフレームの列を置き換える（空で外す）。足す・動かす・消す・補間を変える・ハンドルを動かすはすべてこれで行う。
    /// 時刻はクリップの素材の中の時刻（`source_in` と同じ基準）。タイムラインの「編集拡張」がオンのときだけ付けられる
    SetClipKeyframes {
        timeline_id: String,
        clip_id: String,
        param: crate::keyframe::Param,
        keyframes: Vec<crate::keyframe::Keyframe>,
    },
    /// 外部プラグインの値 `key` のキーフレームの列を置き換える（空で外す。外すと最初の値が固定の値として残る）。
    /// プラグインはクリップ（`clip_id`、`audio` で映像 / 音声の列）かトラック（`track_id`。音声トラック）か
    /// タイムライン全体（`whole_timeline: true`。`SequenceSettings::audio_plugins`）の列の `index` 番目。3 つのどれか 1 つを書く。
    /// 時刻はクリップなら素材の中の時刻、トラック・タイムライン全体ならタイムラインの時刻（`PluginEffect::keyframes` と同じ）。編集拡張がオンのときだけ付けられる。
    /// 値はプラグインの単位（VST3 は 0〜1 に正規化した値）。自動化できない値・段階のある値かどうかはプラグインの情報で GUI・MCP が確かめる
    SetPluginKeyframes {
        timeline_id: String,
        #[serde(default)]
        clip_id: Option<String>,
        #[serde(default)]
        track_id: Option<String>,
        #[serde(default)]
        whole_timeline: bool,
        #[serde(default)]
        audio: bool,
        index: usize,
        key: String,
        keyframes: Vec<crate::keyframe::Keyframe>,
    },
    /// 外部プラグインの値 `key` のキーフレームの、書いた項目だけを変える（`PatchClipKeyframes` と同じ。場所は `SetPluginKeyframes` と同じ）
    PatchPluginKeyframes {
        timeline_id: String,
        #[serde(default)]
        clip_id: Option<String>,
        #[serde(default)]
        track_id: Option<String>,
        #[serde(default)]
        whole_timeline: bool,
        #[serde(default)]
        audio: bool,
        index: usize,
        key: String,
        #[serde(default)]
        interp: Option<crate::keyframe::Interp>,
        #[serde(default)]
        handles: Option<[f64; 4]>,
        #[serde(default)]
        from: Option<Rational>,
        #[serde(default)]
        to: Option<Rational>,
    },
    /// クリップの値を変える。キーフレームのある値は、タイムラインの時刻 `at` にキーフレームを置く（あれば値を変える）。
    /// ない値は固定の値（`transform` / `gain_db` / `color`）を変える
    SetClipValues {
        timeline_id: String,
        clip_id: String,
        at: Rational,
        values: Vec<(crate::keyframe::Param, f64)>,
    },
    /// 値 `param` のキーフレームの、書いた項目だけを変える（時刻と値はそのまま。列を送り直さずに補間を変える）。
    /// 変えるのは、素材の中の時刻 `from`〜`to`（両端を含む。省くと端まで）にあるキーフレームから始まる区間（最後のキーフレームは区間がないので変えない）。
    /// `interp` は次のキーフレームまでの変わり方。ベジェにしてハンドルがないときは、今の直線に沿うハンドルを付ける。
    /// `handles` を書くとハンドルも置き換える（ベジェの区間で使う）
    PatchClipKeyframes {
        timeline_id: String,
        clip_id: String,
        param: crate::keyframe::Param,
        #[serde(default)]
        interp: Option<crate::keyframe::Interp>,
        #[serde(default)]
        handles: Option<[f64; 4]>,
        #[serde(default)]
        from: Option<Rational>,
        #[serde(default)]
        to: Option<Rational>,
    },
    /// トランジションを設定・解除する。edge: in（頭）/ out（末尾）。
    /// 映像（cross_dissolve / dip_to_black / glass_shatter など）と音声（constant_power / constant_gain）は別々に持つ。
    /// 自作のトランジション（種類が transition のアニメーション）は、kind を {"animation": アニメーションの ID} に。
    SetClipTransition {
        timeline_id: String,
        clip_id: String,
        edge: TransitionEdge,
        #[serde(default)]
        audio: bool,
        transition: Option<Transition>,
    },
    /// 文字クリップの内容・スタイルを変更する
    SetClipText {
        timeline_id: String,
        clip_id: String,
        #[serde(default)]
        text: Option<String>,
        #[serde(default)]
        style: Option<TextStyle>,
    },
    /// クリップの開始位置・ソースの開始位置・長さを変更する（トリム）。指定した項目だけ変わる。
    TrimClip {
        timeline_id: String,
        clip_id: String,
        #[serde(default)]
        start: Option<Rational>,
        #[serde(default)]
        source_in: Option<Rational>,
        #[serde(default)]
        duration: Option<Rational>,
    },
    /// 複数のクリップをまとめてトリムする（隣り合うクリップの境目を動かすときなど）。すべて変えてから重なりを確かめるので、
    /// 片方を伸ばしてもう片方を同じだけ削る組み合わせを 1 回でできる。境目に付いたトランジションは、切れ目が残れば残る
    TrimClips {
        timeline_id: String,
        trims: Vec<ClipTrim>,
    },
    /// トラックの名前・ミュート（非表示）・音量
    SetTrack {
        timeline_id: String,
        track_id: String,
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        muted: Option<bool>,
        #[serde(default)]
        gain_db: Option<f64>,
    },
    /// トラックのロック（`Track::locked`）
    SetTrackLock {
        timeline_id: String,
        track_id: String,
        locked: bool,
    },
    /// クリップを削除して、空いた時間を詰める（削除した範囲より後ろのクリップ・マーカーを前へ動かす）。
    /// 動かすのはロックしていないトラックだけ。ほかのトラックのクリップがその時間にかかっていれば、かからない分だけ詰める
    RippleDelete {
        timeline_id: String,
        clip_ids: Vec<String>,
    },
    /// トラック `track_id` の時刻 `at` の隙間（前のクリップの終わりから次のクリップの頭まで）を詰める。
    /// 動かし方は `RippleDelete` と同じ（ロックしていない全トラックの後ろのクリップ・マーカーを前へ）
    CloseGap {
        timeline_id: String,
        track_id: String,
        at: Rational,
    },
    /// 時間の範囲 `ranges`（[頭, 終わり)）を切り取って詰める（無音の区間をまとめて切るなど）。ロックしていないトラックだけ:
    /// 範囲にかかるクリップを範囲の境で分割して中を消し、後ろのクリップ・マーカーを前へ動かす。範囲の中のマーカーは範囲の頭へ。
    /// 範囲は重なっていてもよい（まとめる）。1 回の取り消しで戻る
    CutRanges {
        timeline_id: String,
        ranges: Vec<(Rational, Rational)>,
    },
    /// トラックマットの設定・解除
    SetTrackMatte {
        timeline_id: String,
        track_id: String,
        matte: Option<TrackMatte>,
    },
    /// クリップの外部プラグインのエフェクトの列を置き換える（空で外す）。`audio` が false なら映像（OpenFX・LTV。映像のクリップ）、
    /// true なら音声（CLAP・VST3。音声のクリップ）。足す・外す・並べ替える・値を変えるはすべてこれで行う
    SetClipPlugins {
        timeline_id: String,
        clip_id: String,
        #[serde(default)]
        audio: bool,
        effects: Vec<crate::plugin::PluginEffect>,
    },
    /// クリップの映像のエフェクトの列を置き換える（空で外す）。足す・外す・並べ替える・止める・値を変えるはすべてこれで行う。
    /// 映像のクリップだけ。文字のアニメーション・文字のパスは文字のクリップだけ。`id` はクリップの中で一意（1〜65535。0 なら付け直す）。
    /// 外したエフェクトのキーフレームも外す（キーフレームはエフェクトの `id` に付く）
    SetClipEffects {
        timeline_id: String,
        clip_id: String,
        effects: Vec<crate::effects::VideoEffect>,
    },
    /// クリップの合成モード（このクリップのトラックの絵を下に重ねるときの混ぜ方）
    SetClipBlend {
        timeline_id: String,
        clip_id: String,
        blend: crate::effects::BlendMode,
    },
    /// トラック（音声トラック）の外部プラグインのエフェクトの列を置き換える（空で外す）
    SetTrackPlugins {
        timeline_id: String,
        track_id: String,
        effects: Vec<crate::plugin::PluginEffect>,
    },
    /// タイムライン全体の音声のプラグインのエフェクト (`SequenceSettings::audio_plugins`) の列を置き換える（空で外す）。
    /// 全部のトラックを混ぜた後、書き出しの音量の仕上げの前に上から順に掛かる。キーフレームの時刻はタイムラインの時刻
    SetTimelinePlugins {
        timeline_id: String,
        effects: Vec<crate::plugin::PluginEffect>,
    },
    /// クリップ（音声トラック）のラウドネスを揃える設定・解除
    SetClipLoudness {
        timeline_id: String,
        clip_id: String,
        target: Option<LoudnessTarget>,
    },
    /// 文字起こしの 1 行を修正する（指定した項目だけ変更）。
    EditTranscriptSegment {
        transcript_id: String,
        index: usize,
        #[serde(default)]
        text: Option<String>,
        #[serde(default)]
        start: Option<Rational>,
        #[serde(default)]
        end: Option<Rational>,
        #[serde(default)]
        hidden: Option<bool>,
    },
}

/// タイムラインの解像度を変えたときの配置の合わせ方（縦横比が変わるときの倍率の決め方）。
/// 縦横比が同じならどれも解像度の比
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum LayoutAdjust {
    /// 画面を埋める（幅の比と高さの比の大きい方。はみ出した所は切れる）
    #[default]
    Fill,
    /// 画面に収める（小さい方。元の画面全体が収まる）
    Fit,
    /// 幅に合わせる（幅の比）
    Width,
    /// 16:9 の枠に合わせる: 16:9（縦長は 9:16）の素材が画面を埋めるときの大きさの比。
    /// 比率を変える（16:9 の基準から上下・左右を削る）ときは 1 倍で、はみ出した所が切れる。
    /// 比率と解像度を一緒に変えても、基準の大きさの比になる
    Frame,
}

impl LayoutAdjust {
    pub const ALL: [LayoutAdjust; 4] = [LayoutAdjust::Fill, LayoutAdjust::Fit, LayoutAdjust::Width, LayoutAdjust::Frame];

    pub fn label(self) -> &'static str {
        match self {
            LayoutAdjust::Fill => tr!("画面を埋める"),
            LayoutAdjust::Fit => tr!("画面に収める"),
            LayoutAdjust::Width => tr!("幅に合わせる"),
            LayoutAdjust::Frame => tr!("16:9 の枠に合わせる"),
        }
    }

    /// 解像度 `from` → `to` の倍率
    pub fn ratio(self, from: (u32, u32), to: (u32, u32)) -> f64 {
        let kw = to.0 as f64 / from.0.max(1) as f64;
        let kh = to.1 as f64 / from.1.max(1) as f64;
        match self {
            LayoutAdjust::Fill => kw.max(kh),
            LayoutAdjust::Fit => kw.min(kh),
            LayoutAdjust::Width => kw,
            LayoutAdjust::Frame => frame_len(to) / frame_len(from),
        }
    }
}

/// 解像度を囲む 16:9（縦長は 9:16）の枠の長い辺
fn frame_len((w, h): (u32, u32)) -> f64 {
    let (long, short) = if w >= h { (w, h) } else { (h, w) };
    (long as f64).max(short as f64 * 16.0 / 9.0).max(1.0)
}

/// 縦横比が同じか
pub(crate) fn same_aspect(a: (u32, u32), b: (u32, u32)) -> bool {
    a.0 as u64 * b.1 as u64 == a.1 as u64 * b.0 as u64
}

/// 前の倍率 `prev`（`base` → `from`）から、縦横比の同じ `to` への倍率。`base` と `to` の縦横比も同じなら合わせ方の倍率
/// （どの合わせ方でも同じ）、違えば前の倍率に解像度の比を掛ける（合わせ方を `base` から測り直すと、前に別の合わせ方で
/// 決めた倍率と合わず、解像度だけ変えたのに大きさが変わる）
pub(crate) fn same_aspect_ratio(mode: LayoutAdjust, base: (u32, u32), from: (u32, u32), to: (u32, u32), prev: f64) -> f64 {
    if same_aspect(base, to) {
        return mode.ratio(base, to);
    }
    let k = prev * to.0 as f64 / from.0.max(1) as f64;
    // 元の値に戻ったときに丸めの誤差で 1 からずれないように
    if (k - 1.0).abs() < 1e-12 { 1.0 } else { k }
}

/// タイムライン `timeline_id` の解像度が `from` → `to` に変わったときに配置を合わせる（`Command::SetTimelineSettings` の `adjust`）。
/// `mode` が None（合わせない）なら値はそのままで、調整前の値（`Clip::layout_base`）を捨てる。
///
/// - このタイムラインのクリップ: 位置・拡大（文字は大きさ・位置も）を倍率で直す
/// - このタイムラインをグループとして使うクリップ: 中身を倍率で直したので、拡大を倍率で割って見た目の大きさを保つ
///
/// 倍率は毎回、調整前の値のときの解像度から今の解像度への比で求め、調整前の値に掛ける（前の結果に掛けると、
/// 何度も変えたときに誤差がたまり、縦横比を変えて戻したときに元に戻らない）
fn adjust_layout(p: &mut Project, timeline_id: &str, from: (u32, u32), to: (u32, u32), mode: Option<LayoutAdjust>) {
    if from == to {
        return;
    }
    let (from, to) = ([from.0, from.1], [to.0, to.1]);
    if let Some(s) = p.sequences.iter_mut().find(|s| s.id == timeline_id) {
        crate::song_film::resized_group(s, (from[0], from[1]), (to[0], to[1]), mode);
    }
    let sizes: std::collections::HashMap<String, [u32; 2]> = p.sequences.iter().map(|s| (s.id.clone(), [s.settings.width, s.settings.height])).collect();
    // VR の空間に浮かべた画面は、枠に収めた大きさが 100% なので、拡大は変えない
    let floating: std::collections::HashSet<String> = p.sequence(timeline_id).filter(|s| s.settings.vr.is_vr()).into_iter().flat_map(|s| s.tracks.iter().flat_map(|t| &t.clips).filter(|c| p.floats(s, c))).map(|c| c.id.clone()).collect();
    for s in p.sequences.iter_mut() {
        let own = s.id == timeline_id;
        let size = [s.settings.width, s.settings.height];
        for t in s.tracks.iter_mut().filter(|t| t.kind == TrackKind::Video) {
            for c in &mut t.clips {
                // マルチカメラのクリップも、中 (アングルのトラック) をマルチカメラの解像度の画面で合成するのでグループと同じに直す
                let group = match &c.source {
                    ClipSource::Sequence { timeline_id: g, .. } => Some(g.clone()),
                    _ => None,
                };
                let in_group = group.as_deref() == Some(timeline_id);
                if !own && !in_group {
                    continue;
                }
                let Some(mode) = mode else {
                    c.layout_base = None;
                    continue;
                };
                let (r0, g0) = c.layout_base.as_ref().map(|b| (b.ratio, b.group_ratio)).unwrap_or((1.0, 1.0));
                let mut b = c.layout_base.take().unwrap_or_else(|| {
                    let g = group.as_ref().map(|g| if in_group { from } else { sizes.get(g).copied().unwrap_or(from) });
                    LayoutBase::of(c, if own { from } else { size }, g)
                });
                // 前に合わせたあとで変えた・足したエフェクトの値は、今の値を元にする
                b.sync_effects(c);
                // 縦横比が変わらない（解像度だけ変える）ときは合わせ方によらず解像度の比
                let keep = same_aspect((from[0], from[1]), (to[0], to[1]));
                if own {
                    let base = (b.width, b.height);
                    b.ratio = if keep { same_aspect_ratio(mode, base, (from[0], from[1]), (to[0], to[1]), r0) } else { mode.ratio(base, (to[0], to[1])) };
                }
                // VR から切り出した画面は、いつもタイムラインと同じ大きさなので、拡大は変えない（位置だけを直す）
                let vr = c.reframed() || own && floating.contains(&c.id);
                if vr {
                    b.group_ratio = b.ratio;
                }
                if let (true, Some(g)) = (in_group && !vr, b.group) {
                    let base = (g[0], g[1]);
                    b.group_ratio = if keep { same_aspect_ratio(mode, base, (from[0], from[1]), (to[0], to[1]), g0) } else { mode.ratio(base, (to[0], to[1])) };
                }
                b.apply_to(c);
                // キーフレーム（編集拡張）の位置・拡大も、前の倍率からの変化の分だけ直す
                let (kr, kg) = (b.ratio / r0, b.group_ratio / g0);
                if own && !vr {
                    crate::song_film::resized(c, kr);
                }
                let text = matches!(c.source, ClipSource::Text { .. });
                for (param, keys) in c.keyframes.iter_mut() {
                    let k = match param {
                        crate::keyframe::Param::X | crate::keyframe::Param::Y => kr,
                        crate::keyframe::Param::Scale if !text => kr / kg,
                        // 文字の大きさ・縁取りの太さ・影の範囲と距離（配置の自動調整で文字の大きさと同じ倍率）
                        crate::keyframe::Param::TextSize | crate::keyframe::Param::OutlineWidth | crate::keyframe::Param::ShadowBlur | crate::keyframe::Param::ShadowDistance if text => kr,
                        // 映像のエフェクトの画素の値（マスクの位置・大きさ、ぼかしの半径など）
                        crate::keyframe::Param::Fx(..) if param.fx().is_some_and(|(_, s)| s.unit.starts_with("px")) => kr,
                        _ => continue,
                    };
                    if k != 1.0 {
                        for key in keys.iter_mut() {
                            key.value = param.limit(key.value * k);
                            if let Some(h) = &mut key.handles {
                                h[1] *= k;
                                h[3] *= k;
                            }
                        }
                    }
                }
                // 元の解像度に戻ったなら元の値そのものなので、覚えておく必要はない（別の縦横比で倍率が 1 になっただけなら、覚えておく。
                // 忘れると、そこから元の縦横比に戻したときに、元に戻らない）
                let home = (!own || [b.width, b.height] == to) && (!in_group || b.group.is_none_or(|g| g == to));
                c.layout_base = (!(home && b.is_identity())).then_some(b);
            }
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TransitionEdge {
    In,
    Out,
}

/// `TrimClips` の 1 つのクリップの変更（指定した項目だけ変わる。`TrimClip` と同じ）
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ClipTrim {
    pub clip_id: String,
    #[serde(default)]
    pub start: Option<Rational>,
    #[serde(default)]
    pub source_in: Option<Rational>,
    #[serde(default)]
    pub duration: Option<Rational>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct NewAngle {
    pub media_id: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub offset: Rational,
    /// VR の映像なら、このアングルに切り出す向きと画角（`Clip::vr`）。1 本の録画を、向きの違う何台ものカメラにするとき
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vr: Option<crate::vr::VrView>,
}

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum CommandError {
    #[error("{}", tf!("見つかりません: {0}", _0))]
    NotFound(String),
    #[error("{}", tf!("不正な操作: {0}", _0))]
    Invalid(String),
}

type CResult<T> = Result<T, CommandError>;

/// コマンド適用の結果。新しく作られたオブジェクトの ID を返す。
#[derive(Debug, Default, Clone, PartialEq, Serialize)]
pub struct Outcome {
    pub created: Vec<String>,
    /// 何も変えなかった（もうその状態だった）。元に戻す履歴に足さない
    #[serde(skip)]
    pub unchanged: bool,
}

/// ロックしたトラック（`Track::locked`）のクリップを動かす・消す・トリム・分割するコマンドと、ロックしたトラックへ足すコマンドを断る
fn check_locked(p: &Project, cmd: &Command) -> CResult<()> {
    let (tl, clips, track): (&str, Vec<&str>, Option<&str>) = match cmd {
        Command::DeleteClip { timeline_id, clip_id } | Command::SplitClip { timeline_id, clip_id, .. } | Command::TrimClip { timeline_id, clip_id, .. } => (timeline_id, vec![clip_id], None),
        Command::JoinClips { timeline_id, clip_id } | Command::SetClipAngle { timeline_id, clip_id, .. } | Command::InsertFreezeFrame { timeline_id, clip_id, .. } => (timeline_id, vec![clip_id], None),
        Command::MoveClip { timeline_id, clip_id, track_id, .. } => (timeline_id, vec![clip_id], track_id.as_deref()),
        Command::MoveClips { timeline_id, clip_ids, .. } | Command::RippleDelete { timeline_id, clip_ids } | Command::SetClipDuration { timeline_id, clip_ids, .. } | Command::SetClipSpeed { timeline_id, clip_ids, .. } => (timeline_id, clip_ids.iter().map(|s| s.as_str()).collect(), None),
        Command::TrimClips { timeline_id, trims } => (timeline_id, trims.iter().map(|t| t.clip_id.as_str()).collect(), None),
        Command::SwapClips { timeline_id, clip_a, clip_b, .. } => (timeline_id, vec![clip_a, clip_b], None),
        Command::AddClip { timeline_id, track_id, .. } | Command::CloseGap { timeline_id, track_id, .. } | Command::SwitchAngleAt { timeline_id, track_id, .. } | Command::SetMulticamAudioRange { timeline_id, track_id, .. } => (timeline_id, Vec::new(), Some(track_id)),
        Command::SetAngleOffsetAt { timeline_id, angle_id, .. } => (timeline_id, Vec::new(), Some(angle_id)),
        _ => return Ok(()),
    };
    let Some(s) = p.sequence(tl) else { return Ok(()) };
    let locked = |t: &Track| -> CResult<()> {
        if t.locked {
            let name = if t.name.is_empty() { t.id.clone() } else { t.name.clone() };
            return Err(CommandError::Invalid(tf!("トラック {name} はロックしています (トラックの見出しの鍵で外せます)")));
        }
        Ok(())
    };
    for id in clips {
        if let Some((ti, _)) = s.find_clip(id) {
            locked(&s.tracks[ti])?;
        }
    }
    if let Some(t) = track.and_then(|id| s.tracks.iter().find(|t| t.id == id)) {
        locked(t)?;
    }
    Ok(())
}

/// 時間 `a`〜`b` を詰める: ロックしていないトラックの、`b` 以降に始まるクリップと `b` 以降のマーカーを前へ動かす。
/// 詰める（取り除く）時間は `b` の直前の `d` で、ロックしていないどのトラックでも空いていなければならない
/// （`b` より前に始まるクリップがそこにかかれば、かからない分だけ）。`d` は `b - a` まで。詰めた量を返す（詰められなければ 0）
fn close_span(p: &mut Project, timeline_id: &str, a: Rational, b: Rational) -> CResult<Rational> {
    let s = p.sequence(timeline_id).ok_or_else(|| nf("timeline", timeline_id))?;
    let mut d = b - a;
    let mut ids = Vec::new();
    for t in s.tracks.iter().filter(|t| !t.locked) {
        if let Some(stay_end) = t.clips.iter().filter(|c| c.start < b).map(|c| c.end()).max() {
            d = d.min(b - stay_end);
        }
        ids.extend(t.clips.iter().filter(|c| c.start >= b).map(|c| c.id.clone()));
    }
    if d <= Rational::ZERO {
        return Ok(Rational::ZERO);
    }
    let markers: Vec<String> = s.markers.iter().filter(|m| m.time >= b).map(|m| m.id.clone()).collect();
    if ids.is_empty() && markers.is_empty() {
        return Ok(Rational::ZERO);
    }
    apply_cmd(p, &Command::MoveClips { timeline_id: timeline_id.to_string(), clip_ids: ids, marker_ids: markers, offset: -d })?;
    // トラック・タイムライン全体のエフェクトのキーフレームはタイムラインの時刻なので、音と一緒に詰める
    let s = seq_mut(p, timeline_id)?;
    for e in s.tracks.iter_mut().filter(|t| !t.locked).flat_map(|t| t.audio_plugins.iter_mut()).chain(s.settings.audio_plugins.iter_mut()) {
        for keys in e.keyframes.values_mut() {
            close_keys(keys, b - d, b);
        }
    }
    Ok(d)
}

/// 時刻 [a, b) を抜いて、後ろのキーフレームを詰める。抜く所にキーフレームがあれば、`b` の値を `a` に残す（詰めた後ろの音の値が変わらないように）
fn close_keys(keys: &mut Vec<crate::keyframe::Keyframe>, a: Rational, b: Rational) {
    let inside = |k: &crate::keyframe::Keyframe| k.time >= a && k.time < b;
    if keys.iter().any(inside) && !keys.iter().any(|k| k.time == b) {
        let v = crate::keyframe::eval(keys, b.as_f64()).unwrap_or_default();
        let i = keys.iter().rposition(inside).unwrap();
        // 最後のものの曲がり方を残して、`b` に置く
        let mut k = keys[i].clone();
        (k.time, k.value) = (b, v);
        keys.insert(i + 1, k);
    }
    keys.retain(|k| !inside(k));
    for k in keys.iter_mut().filter(|k| k.time >= b) {
        k.time = k.time - (b - a);
    }
}

/// 素材 `ids` の中の、本体とアルファマットの組: (本体, マット)。名前の規則は `io::is_alpha_matte_of`。1 本のマットは 1 つの本体だけに使い、
/// 本体の候補が 2 つ（拡張子だけ違う）あれば、拡張子が同じものを選ぶ
pub fn matte_pairs(p: &Project, ids: &[String]) -> Vec<(String, String)> {
    let path = |id: &String| p.media(id).filter(|m| m.info.as_ref().is_some_and(|i| i.video.is_some())).map(|m| std::path::Path::new(&m.path));
    let ext = |p: &std::path::Path| p.extension().map(|e| e.to_string_lossy().to_lowercase());
    let mut out: Vec<(String, String)> = Vec::new();
    for m in ids {
        let Some(mp) = path(m) else { continue };
        let video = ids
            .iter()
            .filter(|v| !out.iter().any(|(o, n)| o == *v || n == m))
            .filter_map(|v| path(v).filter(|vp| crate::io::is_alpha_matte_of(mp, vp)).map(|vp| (v, ext(vp) != ext(mp))))
            .min_by_key(|x| x.1);
        if let Some((v, _)) = video {
            out.push((v.clone(), m.clone()));
        }
    }
    out
}

/// 本体の素材 `ids` を、組のアルファマットで切り抜くときの方式。録画の組なら、黒い背景と混ざった色を戻す方式。このアプリが書き出した組なら、
/// 本体の色の持ち方 (`VideoInfo::fill`) に合うもの（1 つのトラックに違うものが並ぶときは、録画の組と同じに）
fn pair_mode<'a>(p: &Project, ids: impl IntoIterator<Item = &'a String>) -> MatteMode {
    let fills: Vec<Option<AlphaMode>> = ids.into_iter().map(|id| p.media(id)?.info.as_ref()?.video.as_ref()?.fill).collect();
    match fills.first() {
        Some(Some(AlphaMode::Straight)) if fills.iter().all(|f| *f == fills[0]) => MatteMode::Luma,
        Some(Some(AlphaMode::Premultiplied)) if fills.iter().all(|f| *f == fills[0]) => MatteMode::LumaPremultiplied,
        _ => MatteMode::LumaOnBlack,
    }
}

/// 長さ `video` の本体に付ける、長さ `len` のアルファマットのクリップの長さ。Alpha Recorder の録画は、マットだけ最後の 1 フレームほど
/// 短いことがある。そのままだと終わりで本体が消えるので、数フレームまでの不足は本体に合わせて延ばす（最後のマットが続く）
fn matte_len(len: Rational, video: Rational, fps: Rational) -> Rational {
    const FRAMES: i64 = 5;
    if len < video && (video - len) * fps > Rational::integer(FRAMES) { len } else { video }
}

/// まとめるクリップ（元のトラックの番号, クリップ）の中の、本体のトラックとアルファマットのトラックの組。
/// 本体のトラックのクリップがすべて、時刻の重なる自分のマットをマットのトラックに持ち、マットのトラックにほかのクリップがないときだけ
fn matte_tracks(p: &Project, picked: &[(usize, Clip)]) -> Vec<(usize, usize)> {
    fn media(c: &Clip) -> Option<&String> {
        match &c.source {
            ClipSource::Media { media_id, .. } => Some(media_id),
            _ => None,
        }
    }
    let mut ids: Vec<String> = Vec::new();
    for id in picked.iter().filter_map(|x| media(&x.1)) {
        if !ids.contains(id) {
            ids.push(id.clone());
        }
    }
    let pairs = matte_pairs(p, &ids);
    let on = |t: usize| picked.iter().filter(move |x| x.0 == t).map(|x| &x.1);
    let fits = |v: &Clip, m: &Clip| media(v).zip(media(m)).is_some_and(|(v, m)| pairs.iter().any(|(a, b)| a == v && b == m)) && v.start < m.end() && m.start < v.end();
    let mut tracks: Vec<usize> = picked.iter().map(|x| x.0).collect();
    tracks.sort();
    tracks.dedup();
    let mut out = Vec::new();
    for &v in &tracks {
        let matte = tracks.iter().copied().find(|&m| m != v && on(v).all(|c| on(m).any(|k| fits(c, k))) && on(m).all(|k| on(v).any(|c| fits(c, k))));
        out.extend(matte.map(|m| (v, m)));
    }
    out
}

fn nf(what: &str, id: &str) -> CommandError {
    CommandError::NotFound(format!("{what} {id}"))
}

fn seq_mut<'a>(p: &'a mut Project, id: &str) -> CResult<&'a mut Sequence> {
    p.sequence_mut(id).ok_or_else(|| nf("timeline", id))
}


/// 値 `param` をクリップ `clip_id` で使えるか（キーフレーム・値の書き込み）。音量はどのクリップでも、パンは音声トラックの素材のクリップ、ほかは映像のクリップ。
/// 文字の値は文字のクリップ、クロマキーの値はクロマキーを付けたクリップ、色補正とスピル除去は色拡張がオンのとき
fn param_allowed(s: &Sequence, clip_id: &str, param: crate::keyframe::Param) -> Result<(), CommandError> {
    use crate::keyframe::Param;
    let (ti, ci) = s.find_clip(clip_id).ok_or_else(|| nf("clip", clip_id))?;
    let c = &s.tracks[ti].clips[ci];
    if param.is_pan() {
        return pan_allowed(s, clip_id);
    }
    if param != Param::Volume && s.tracks[ti].kind != TrackKind::Video {
        return Err(CommandError::Invalid(tf!("{} は映像のクリップにだけ使えます", param.label())));
    }
    if param.is_text() && !matches!(c.source, ClipSource::Text { .. }) {
        return Err(CommandError::Invalid(tf!("{} は文字のクリップにだけ使えます", param.label())));
    }
    if let (Param::TextPart(id, _), ClipSource::Text { style, .. }) = (param, &c.source) {
        if style.parts.iter().all(|p| p.id != id) {
            return Err(CommandError::Invalid(tf!("文字に要素 {id} がありません")));
        }
        if !param.in_style(style) {
            return Err(CommandError::Invalid(tf!("文字の要素 {id} にグラデーションがありません")));
        }
    }
    if let Some((id, spec)) = param.fx() {
        let Some(e) = c.effects.iter().find(|e| e.id == id as u32) else {
            return Err(CommandError::Invalid(tf!("エフェクト {id} がクリップにありません")));
        };
        if !e.kind.value_names().any(|n| n == spec.name) {
            return Err(CommandError::Invalid(tf!("{} に値 {} はありません", e.kind.label(), spec.name)));
        }
    }
    if param.is_key() && c.chroma_key.is_none() {
        return Err(CommandError::Invalid(tf!("{} を使うには、先にクロマキーを付けてください", param.label())));
    }
    if param == Param::StabStrength && c.stabilize.is_none() {
        return Err(CommandError::Invalid(tf!("{} を使うには、先に手ブレ補正を付けてください", param.label())));
    }
    if param.is_vr() && c.vr.is_none() {
        return Err(CommandError::Invalid(tf!("{} を使うには、先に VR の切り出しを付けてください", param.label())));
    }
    if (param.is_color() || param == Param::KeySpill) && !s.settings.color_extended {
        return Err(CommandError::Invalid(tf!("{} は色を変えるので、タイムライン設定で「色拡張」をオンにしてください", param.label())));
    }
    Ok(())
}

/// パン（`SetClipPan`・`Param::PanX` / `PanY`）を使えるか: 音声トラックの素材のクリップだけ
fn pan_allowed(s: &Sequence, clip_id: &str) -> Result<(), CommandError> {
    let (ti, ci) = s.find_clip(clip_id).ok_or_else(|| nf("clip", clip_id))?;
    if s.tracks[ti].kind != TrackKind::Audio || !matches!(s.tracks[ti].clips[ci].source, ClipSource::Media { .. }) {
        return Err(CommandError::Invalid(tr!("パンは音声トラックの素材のクリップにだけ使えます").into()));
    }
    Ok(())
}

fn bad_vr(n: &str) -> CommandError {
    CommandError::Invalid(tf!("VR の向きの {n} が使えない値です (kind は 180_lr・180・360・360_tb・360_lr・flat、pitch は -90〜90、fov は 10〜150、distance は 0.3〜100)"))
}

fn clip_mut<'a>(p: &'a mut Project, seq_id: &str, clip_id: &str) -> CResult<&'a mut Clip> {
    let s = seq_mut(p, seq_id)?;
    let (ti, ci) = s.find_clip(clip_id).ok_or_else(|| nf("clip", clip_id))?;
    Ok(&mut s.tracks[ti].clips[ci])
}

/// 素材を外す（置かれている素材があれば何も外さずに断る）。その素材の文字起こしも消す
fn remove_media(p: &mut Project, media_ids: &[String]) -> CResult<()> {
    for id in media_ids {
        p.media.iter().find(|m| &m.id == id).ok_or_else(|| nf("media", id))?;
    }
    for s in &p.sequences {
        let used = s.tracks.iter().flat_map(|t| t.clips.iter()).find_map(|c| match &c.source {
            ClipSource::Media { media_id, .. } if media_ids.contains(media_id) => Some(media_id),
            _ => None,
        });
        if let Some(m) = used {
            let name = p.media.iter().find(|x| &x.id == m).map(|x| std::path::Path::new(&x.path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| x.path.clone())).unwrap_or_default();
            return Err(CommandError::Invalid(tf!("「{name}」は「{}」に置かれているため削除できません", s.name)));
        }
    }
    if let Some((m, a)) = media_ids.iter().find_map(|m| Some((m, crate::animation::uses_media(p, m)?))) {
        let name = p.media(m).and_then(|x| std::path::Path::new(&x.path).file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        return Err(CommandError::Invalid(tf!("「{name}」は「{}」に置かれているため削除できません", a.name)));
    }
    p.media.retain(|m| !media_ids.contains(&m.id));
    // 優先する音声ファイル (ビットパーフェクト) に選んであれば、自動に戻す
    for st in p.sequences.iter_mut().map(|s| &mut s.settings).chain(std::iter::once(&mut p.settings)) {
        st.audio_priority.take_if(|m| media_ids.contains(m));
    }
    p.transcripts.retain(|t| !media_ids.contains(&t.media_id));
    Ok(())
}

/// プロジェクトにコマンドを適用する。失敗時はプロジェクトを変更しない（呼び出し側でスナップショットから戻す）。
/// 適用のあと、分割・トリム・速度の変更・移動などでクリップより長くなったトランジションを上限に詰める（`fit_transitions`）
pub fn apply(p: &mut Project, cmd: &Command) -> CResult<Outcome> {
    check_locked(p, cmd)?;
    let out = apply_cmd(p, cmd)?;
    fit_transitions(p);
    Ok(out)
}

/// `v` の中の `ids` をこの順に、`before`（None は最後）の前へ移す。ほかの並びは変えない
fn reorder<T>(v: &mut Vec<T>, id: impl Fn(&T) -> &str, ids: &[String], before: Option<&str>, what: &str) -> CResult<()> {
    for x in ids.iter().map(|s| s.as_str()).chain(before) {
        if !v.iter().any(|t| id(t) == x) {
            return Err(nf(what, x));
        }
    }
    if before.is_some_and(|b| ids.iter().any(|x| x == b)) {
        return Err(CommandError::Invalid(tr!("before には、動かさないものを指定してください").into()));
    }
    let (mut moved, mut rest): (Vec<T>, Vec<T>) = v.drain(..).partition(|t| ids.iter().any(|x| x == id(t)));
    moved.sort_by_key(|t| ids.iter().position(|x| x == id(t)));
    let at = before.and_then(|b| rest.iter().position(|t| id(t) == b)).unwrap_or(rest.len());
    rest.splice(at..at, moved);
    *v = rest;
    Ok(())
}

/// トランジションの長さの上限: クリップの長さ。直前に接するクリップとの切れ目のもの（頭の `transition_in`）は、前後の短い方のクリップの長さ。
/// 画面（トランジションの長さの欄）と、コマンドの確かめ・後片付け（`fit_transitions`）で同じものを使う
pub fn transition_limit(t: &Track, ci: usize, head: bool) -> Rational {
    let c = &t.clips[ci];
    match (head && ci > 0).then(|| &t.clips[ci - 1]).filter(|p| p.end() == c.start) {
        Some(p) => c.duration.min(p.duration),
        None => c.duration,
    }
}

/// どのクリップのトランジション（映像・音声の頭と末尾）も上限（`transition_limit`）を超えないように詰める（上限が 0 なら外す）。
/// 分割・トリム・速度の変更で短くなったクリップに長いトランジションが残ると、切れ目の前後で重みの合計が 1 を超え、絵が明るくなり音が重なる
fn fit_transitions(p: &mut Project) {
    for s in &mut p.sequences {
        for t in &mut s.tracks {
            for i in 0..t.clips.len() {
                let (head, tail) = (transition_limit(t, i, true), transition_limit(t, i, false));
                let c = &mut t.clips[i];
                for (slot, lim) in [(&mut c.transition_in, head), (&mut c.audio_transition_in, head), (&mut c.transition_out, tail), (&mut c.audio_transition_out, tail)] {
                    if slot.is_some_and(|x| x.duration > lim) {
                        *slot = (lim > Rational::ZERO).then(|| Transition { duration: lim, ..slot.unwrap() });
                    }
                }
            }
        }
    }
}

fn apply_cmd(p: &mut Project, cmd: &Command) -> CResult<Outcome> {
    let mut out = Outcome::default();
    match cmd {
        Command::AddMedia { path, info, proxy, fingerprint } => {
            let id = p.alloc_id("m");
            // ファイルに書かれた向きのとおりに見せる。同じファイルの素材がもうあれば、それと同じ向き（処理はファイルごとに 1 つなので、
            // 別の向きにすると、前からあるクリップの見え方まで変わる）
            let turn = match p.media.iter().find(|m| m.path == *path) {
                Some(m) => m.fx.as_ref().map(|f| f.turn).unwrap_or_default(),
                None => info.as_ref().and_then(|i| i.video.as_ref()).map(|v| v.turn).unwrap_or_default(),
            };
            p.media.push(Media {
                id: id.clone(),
                path: path.clone(),
                relative_path: None,
                home_path: None,
                fingerprint: fingerprint.clone(),
                info: info.clone(),
                proxy: proxy.clone(),
                folder: None,
                fx: (!turn.is_none() && turn.is_valid()).then(|| crate::source::SourceFx { turn, ..Default::default() }),
                vr: None,
                // 素材の読み込みのプラグインで変換した中間ファイルなら、元のファイルとプラグインを残す
                extra: crate::io::imported_extra(path),
            });
            out.created.push(id);
        }
        Command::CreateAnimation { .. }
        | Command::SetAnimation { .. }
        | Command::DuplicateAnimation { .. }
        | Command::RemoveAnimation { .. }
        | Command::SetSymbol { .. }
        | Command::RemoveSymbol { .. }
        | Command::SetLayer { .. }
        | Command::RemoveLayer { .. }
        | Command::SetCel { .. }
        | Command::RemoveCel { .. }
        | Command::EditItems { .. }
        | Command::SetClipAnimation { .. } => crate::animation::apply(p, cmd, &mut out)?,
        Command::SetProxy { media_id, proxy } => {
            let m = p.media.iter_mut().find(|m| &m.id == media_id).ok_or_else(|| nf("media", media_id))?;
            m.proxy = proxy.clone();
        }
        Command::SetMediaVr { media_id, vr } => {
            let m = p.media.iter_mut().find(|m| &m.id == media_id).ok_or_else(|| nf("media", media_id))?;
            if m.info.as_ref().is_some_and(|i| i.video.is_none()) {
                return Err(CommandError::Invalid(tr!("映像のない素材に、VR の種類は付けられません").into()));
            }
            m.vr = *vr;
        }
        Command::SetMediaFx { media_id, fx, video } => {
            let m = p.media.iter_mut().find(|m| &m.id == media_id).ok_or_else(|| nf("media", media_id))?;
            if let Some(v) = video {
                if fx.video_stream.is_some_and(|s| s != v.stream_index) {
                    return Err(CommandError::Invalid(tr!("映像トラックの情報が、選んだトラックと違います").into()));
                }
            }
            if let Some(c) = fx.crop {
                let v = video.as_ref().or(m.info.as_ref().and_then(|i| i.video.as_ref()));
                if v.is_some_and(|v| !c.fits(v.width, v.height)) {
                    return Err(CommandError::Invalid(tr!("クロップが映像からはみ出しています").into()));
                }
            }
            // SVG は、図形から描き直すので、向きを直す所を通らない
            if !fx.turn.is_none() && std::path::Path::new(&m.path).extension().is_some_and(|e| e.eq_ignore_ascii_case("svg") || e.eq_ignore_ascii_case("svgz")) {
                return Err(CommandError::Invalid(tr!("SVG の向きは変えられません。置いたクリップを回転してください").into()));
            }
            if !fx.turn.is_valid() {
                return Err(CommandError::Invalid(tr!("絵の向きは 0・90・180・270 度のどれかです").into()));
            }
            if fx.pixel_aspect.is_some_and(|a| a <= Rational::ZERO) {
                return Err(CommandError::Invalid(tr!("画素の縦横比が 0 以下です").into()));
            }
            if fx.tiles.is_some() && (fx.changes_picture() || fx.video_stream.is_some()) {
                return Err(CommandError::Invalid(tr!("タイルを 1 枚につなぐ素材では、クロップ・インターレース解除・画素の縦横比・プラグイン・映像トラックの指定は使えません").into()));
            }
            m.fx = (!fx.is_identity()).then(|| fx.clone());
            if let (Some(v), Some(info)) = (video, m.info.as_mut()) {
                info.video = Some(v.clone());
            }
            // 映像トラックを 1 本だけにしたら、置いてある映像（と音声）のクリップもその 1 本に: 別の映像トラックのクリップは消し、
            // 選んだ映像トラックのクリップは素材の映像トラックに従うもの（None）にする（読み込んですぐ置いたものを、確認画面で直すとき）
            // タイルとして 1 枚につなぐ設定にしたときも同じ（1 枚目のタイルのクリップが、つないだ映像のクリップになる）
            let tiled = fx.tiles.is_some() && m.info.as_ref().is_some_and(|i| i.video_tracks.len() > 1);
            if tiled || (fx.one_video_track && m.video_tracks().len() > 1) {
                let main = m.main_video_stream();
                // 音声も 1 本に（`Media::placed_audio_streams`）: ほかの音声のクリップは消す。
                // マルチカメラの中は片付けない（アングルの組の音声トラックが空になり、アングルの音声・同期位置が取れなくなる）
                if let [Some(keep)] = m.placed_audio_streams()[..] {
                    for t in p.sequences.iter_mut().filter(|s| s.kind != SequenceKind::Multicam).flat_map(|s| s.tracks.iter_mut()).filter(|t| t.kind == TrackKind::Audio) {
                        t.clips.retain(|c| !matches!(&c.source, ClipSource::Media { media_id: id, stream_index: Some(s) } if id == media_id && *s != keep));
                    }
                }
                for t in p.sequences.iter_mut().filter(|s| s.kind != SequenceKind::Multicam).flat_map(|s| s.tracks.iter_mut()).filter(|t| t.kind == TrackKind::Video) {
                    t.clips.retain(|c| !matches!(&c.source, ClipSource::Media { media_id: id, stream_index: Some(s) } if id == media_id && Some(*s) != main));
                    for c in &mut t.clips {
                        if let ClipSource::Media { media_id: id, stream_index } = &mut c.source {
                            if id == media_id && stream_index.is_some() {
                                *stream_index = None;
                            }
                        }
                    }
                }
            }
        }
        Command::RelinkMedia { media_id, path, info, fingerprint, proxy, clear_proxy } => {
            let at = p.media.iter().position(|m| &m.id == media_id).ok_or_else(|| nf("media", media_id))?;
            out.unchanged = !crate::relink::apply(p, at, path, info.as_ref(), fingerprint.as_ref(), proxy.as_ref(), *clear_proxy).map_err(CommandError::Invalid)?;
        }
        Command::RemoveMedia { media_ids } => remove_media(p, media_ids)?,
        Command::SetHtmlSettings { settings } => {
            if let Some(s) = settings {
                s.check().map_err(CommandError::Invalid)?;
            }
            // はじめの設定と同じなら、持たない
            // (はじめの設定が違う版では、いつもの設定と同じでも書いておく。書かないと、次に開いたときに、はじめの設定に戻る)
            p.html = settings.clone().filter(|s| crate::edition::LEGACY || **s != crate::html::HtmlSettings::default());
        }
        Command::AddFolder { name, parent } => {
            if name.trim().is_empty() {
                return Err(CommandError::Invalid(tr!("フォルダの名前が空です").into()));
            }
            if let Some(pa) = parent {
                p.folder(pa).ok_or_else(|| nf("folder", pa))?;
            }
            let id = p.alloc_id("f");
            p.folders.push(Folder { id: id.clone(), name: name.trim().to_string(), parent: parent.clone() });
            out.created.push(id);
        }
        Command::RenameFolder { folder_id, name } => {
            if name.trim().is_empty() {
                return Err(CommandError::Invalid(tr!("フォルダの名前が空です").into()));
            }
            let f = p.folders.iter_mut().find(|f| &f.id == folder_id).ok_or_else(|| nf("folder", folder_id))?;
            f.name = name.trim().to_string();
        }
        Command::RemoveFolder { folder_id, contents: true } => {
            p.folder(folder_id).ok_or_else(|| nf("folder", folder_id))?;
            let inside: Vec<String> = p.folders.iter().filter(|f| p.folder_within(&f.id, folder_id)).map(|f| f.id.clone()).collect();
            let media: Vec<String> = p.media.iter().filter(|m| m.folder.as_ref().is_some_and(|f| inside.contains(f))).map(|m| m.id.clone()).collect();
            remove_media(p, &media)?;
            p.folders.retain(|f| !inside.contains(&f.id));
        }
        Command::RemoveFolder { folder_id, contents: false } => {
            let i = p.folders.iter().position(|f| &f.id == folder_id).ok_or_else(|| nf("folder", folder_id))?;
            let parent = p.folders.remove(i).parent;
            for f in p.folders.iter_mut().filter(|f| f.parent.as_ref() == Some(folder_id)) {
                f.parent = parent.clone();
            }
            for m in p.media.iter_mut().filter(|m| m.folder.as_ref() == Some(folder_id)) {
                m.folder = parent.clone();
            }
        }
        Command::ReorderMedia { media_ids, before } => reorder(&mut p.media, |m| m.id.as_str(), media_ids, before.as_deref(), "media")?,
        Command::ReorderFolders { folder_ids, before } => reorder(&mut p.folders, |f| f.id.as_str(), folder_ids, before.as_deref(), "folder")?,
        Command::ReorderTimelines { timeline_ids, before } => reorder(&mut p.sequences, |s| s.id.as_str(), timeline_ids, before.as_deref(), "timeline")?,
        Command::MoveToFolder { media_ids, folder_ids, folder } => {
            if let Some(dest) = folder {
                p.folder(dest).ok_or_else(|| nf("folder", dest))?;
                if folder_ids.iter().any(|f| p.folder_within(dest, f)) {
                    return Err(CommandError::Invalid(tr!("フォルダを自分の中へは移せません").into()));
                }
            }
            for id in media_ids {
                p.media.iter_mut().find(|m| &m.id == id).ok_or_else(|| nf("media", id))?.folder = folder.clone();
            }
            for id in folder_ids {
                p.folders.iter_mut().find(|f| &f.id == id).ok_or_else(|| nf("folder", id))?.parent = folder.clone();
            }
        }
        Command::CreateMulticam { name, angles, settings } => {
            if angles.is_empty() {
                return Err(CommandError::Invalid(tr!("アングルが空です").into()));
            }
            let mut durs = Vec::new();
            for a in angles {
                let m = p.media(&a.media_id).ok_or_else(|| nf("media", &a.media_id))?;
                let d = m.info.as_ref().map(|i| i.duration).filter(|d| *d > Rational::ZERO);
                durs.push(d.ok_or_else(|| CommandError::Invalid(tf!("{} の長さが分かりません (メディア情報が未取得)", a.media_id)))?);
            }
            if let Some(n) = angles.iter().find_map(|a| a.vr.and_then(|v| if v.kind.is_flat() { Some("kind") } else { v.invalid() })) {
                return Err(bad_vr(n));
            }
            let min_off = angles.iter().map(|a| a.offset).min().unwrap();
            let settings = settings.clone().unwrap_or_else(|| p.settings.clone());
            check_settings(&settings)?;
            // アングルごとの (映像があるか, 動画か（静止画でない）, 音声があるか)
            let kinds: Vec<(bool, bool, bool)> = angles
                .iter()
                .map(|a| {
                    let info = p.media(&a.media_id).and_then(|m| m.info.as_ref());
                    let video = info.and_then(|i| i.video.as_ref());
                    let still = video.is_some_and(|v| v.still);
                    let audio = !still && info.is_some_and(|i| !i.audio.is_empty());
                    // 映像も音声も分からない素材は、映像のアングルとして置く
                    let video = video.is_some() || !audio;
                    (video, video && !still, audio)
                })
                .collect();
            // アングルごとの音声ストリーム。複数ある素材（ボイスとワールドを分けた録画など）は 1 本ずつ音声トラックにする
            let streams: Vec<Vec<Option<u32>>> = angles
                .iter()
                .zip(&kinds)
                // 置く音声はタイムラインに置くときと同じ（`Media::placed_audio_streams`。映像トラックを 1 本にした素材は音声も 1 本）
                .map(|(a, k)| match p.media(&a.media_id) {
                    _ if !k.2 => vec![],
                    Some(m) if m.info.as_ref().is_some_and(|i| i.audio.len() > 1) => m.placed_audio_streams(),
                    _ => vec![None],
                })
                .collect();
            // 最初に選ばれている音声は、最初の動画（音声だけのファイル・静止画は除く）で音声のあるアングル 1 つだけ。
            // なければ音声のある最初のアングル
            let audio_angle = kinds.iter().position(|k| k.1 && k.2).or_else(|| kinds.iter().position(|k| k.2));
            let seq_id = p.alloc_id("s");
            let (mut video, mut audio) = (Vec::new(), Vec::new());
            for (i, (a, d)) in angles.iter().zip(durs).enumerate() {
                let (has_video, _, has_audio) = kinds[i];
                let name = a.name.clone().unwrap_or_else(|| format!("Cam {}", i + 1));
                let src = ClipSource::Media { media_id: a.media_id.clone(), stream_index: None };
                let start = a.offset - min_off;
                let link = (has_video && has_audio).then(|| format!("g{seq_id}-{}", p.next_id));
                let mut video_id = None;
                if has_video {
                    let mut t = Track::new(p.alloc_id("a"), TrackKind::Video, name.clone());
                    let mut c = Clip::new(p.alloc_id("c"), src.clone(), start, Rational::ZERO, d);
                    c.link = link.clone();
                    c.vr = a.vr;
                    t.clips.push(c);
                    video_id = Some(t.id.clone());
                    video.push(t);
                }
                if has_audio {
                    // 音声だけのアングルは、1 本目の音声トラックがアングル。2 本目からはそれに組にする
                    let mut owner = video_id;
                    let n = streams[i].len();
                    // 同じアングルのクリップは組にする（音声だけのアングルで音声が複数あるときも）
                    let link = link.or_else(|| (n > 1).then(|| format!("g{seq_id}-{}", p.next_id)));
                    for (k, si) in streams[i].iter().enumerate() {
                        // 音声だけのアングルの 1 本目はアングルそのものなので、アングルの名前のまま
                        let tname = if n > 1 && owner.is_some() { tf!("{name} 音声 {}", k + 1) } else { name.clone() };
                        let mut t = Track::new(p.alloc_id("a"), TrackKind::Audio, tname);
                        t.angle = owner.clone();
                        t.muted = audio_angle != Some(i);
                        let src = ClipSource::Media { media_id: a.media_id.clone(), stream_index: *si };
                        let mut c = Clip::new(p.alloc_id("c"), src, start, Rational::ZERO, d);
                        c.link = link.clone();
                        t.clips.push(c);
                        if owner.is_none() {
                            owner = Some(t.id.clone());
                        }
                        audio.push(t);
                    }
                }
            }
            // 音声トラックはアングルの順（組の音声、続いて音声だけのアングルとその 2 本目から）
            let video_ids: Vec<String> = video.iter().map(|t: &Track| t.id.clone()).collect();
            audio.sort_by_key(|t: &Track| !t.angle.as_ref().is_some_and(|a| video_ids.contains(a)));
            let mut tracks = video;
            tracks.extend(audio);
            p.sequences.push(Sequence {
                id: seq_id.clone(),
                name: name.clone(),
                kind: SequenceKind::Multicam,
                settings,
                tracks,
                legacy_angles: Vec::new(),
                markers: Vec::new(),
                extra: Map::new(),
            });
            out.created.push(seq_id);
        }
        Command::SetAngleOffset { timeline_id, angle_id, offset } => {
            let s = seq_mut(p, timeline_id)?;
            let main = angle_track_index(s, angle_id)?;
            let cur = s.tracks[main].clips.first().map(|c| c.start - c.source_in).ok_or_else(|| CommandError::Invalid(tr!("アングルにクリップがありません").into()))?;
            let d = *offset - cur;
            for ti in s.angle_track_indices(angle_id) {
                for c in &mut s.tracks[ti].clips {
                    c.start = c.start + d;
                }
            }
        }
        Command::SetAngleOffsetAt { timeline_id, angle_id, at, offset } => {
            let durs = media_durations(p);
            let s = p.sequence(timeline_id).ok_or_else(|| nf("timeline", timeline_id))?;
            let ti = angle_track_index(s, angle_id)?;
            let t = &s.tracks[ti];
            let ci = t.clip_index_at(*at).or_else(|| t.clips.iter().rposition(|c| c.start <= *at)).ok_or_else(|| CommandError::Invalid(tf!("時刻 {at} にクリップがありません")))?;
            let (vs, ve) = (t.clips[ci].start, t.clips[ci].end());
            let delta = *offset - (t.clips[ci].start - t.clips[ci].source_in);
            // 組の音声トラック（音声だけのアングルの 2 本目からも）: 区間 [vs, ve) の端をまたぐクリップはそこで分ける
            let audio: Vec<usize> = s.angle_track_indices(angle_id).into_iter().filter(|&i| i != ti).collect();
            let splits: Vec<(usize, Rational)> = audio
                .iter()
                .flat_map(|&ai| [vs, ve].into_iter().filter(move |x| s.tracks[ai].clip_index_at(*x).is_some_and(|k| s.tracks[ai].clips[k].start < *x)).map(move |x| (ai, x)))
                .collect();
            let ids: Vec<String> = splits.iter().map(|_| p.alloc_id("c")).collect();
            let s = seq_mut(p, timeline_id)?;
            reoffset(&mut s.tracks[ti], ci, delta, &durs)?;
            for ((ai, x), id) in splits.into_iter().zip(ids) {
                let k = s.tracks[ai].clip_index_at(x).unwrap();
                split(&mut s.tracks[ai], k, x, id.clone())?;
                out.created.push(id);
            }
            for ai in audio {
                let t = &mut s.tracks[ai];
                for k in (0..t.clips.len()).filter(|&k| t.clips[k].start >= vs && t.clips[k].end() <= ve).collect::<Vec<_>>() {
                    reoffset(t, k, delta, &durs)?;
                }
                t.sort_clips();
            }
        }
        Command::SetAngleAudio { timeline_id, angle_id, audio } => {
            check_track_gain(audio.gain_db)?;
            let s = seq_mut(p, timeline_id)?;
            angle_track_index(s, angle_id)?;
            let idx: Vec<usize> = (0..s.tracks.len()).filter(|&i| s.audio_angle_of(&s.tracks[i]) == Some(angle_id.as_str())).collect();
            if idx.is_empty() && audio.enabled {
                return Err(CommandError::Invalid(tr!("このアングルには音声がありません").into()));
            }
            // 音声トラックが複数あるアングル（音声ストリームごとのトラック）は、使う音声を変えない（トラックごとに決まっている）
            let single = idx.len() == 1;
            for i in idx {
                let t = &mut s.tracks[i];
                t.muted = !audio.enabled;
                t.gain_db = audio.gain_db;
                if !single {
                    continue;
                }
                for c in &mut t.clips {
                    if let ClipSource::Media { stream_index, .. } = &mut c.source {
                        *stream_index = audio.stream_index;
                    }
                }
            }
        }
        Command::JoinClips { timeline_id, clip_id } => {
            let durs = media_durations(p);
            let s = seq_mut(p, timeline_id)?;
            let (ti, ci) = s.find_clip(clip_id).ok_or_else(|| nf("clip", clip_id))?;
            let at = s.tracks[ti].clips[ci].start;
            let multicam = s.kind == SequenceKind::Multicam;
            join(&mut s.tracks[ti], ci, &durs, multicam)?;
            // マルチカメラのアングル: 組の音声トラックの同じ切れ目もつなげる（つなげられるものだけ）
            if s.kind == SequenceKind::Multicam && s.tracks[ti].angle.is_none() {
                let angle = s.tracks[ti].id.clone();
                for ai in s.angle_track_indices(&angle).into_iter().filter(|&i| i != ti) {
                    if let Some(k) = s.tracks[ai].clips.iter().position(|c| c.start == at) {
                        let _ = join(&mut s.tracks[ai], k, &durs, true);
                    }
                }
            }
        }
        Command::CreateGroup { name, media_ids, settings } => {
            if media_ids.is_empty() {
                return Err(CommandError::Invalid(tr!("素材を選んでください").into()));
            }
            let settings = settings.clone().unwrap_or_else(|| p.settings.clone());
            check_settings(&settings)?;
            let fps = settings.frame_rate;
            // アルファマットと本体の組。マットの素材は並べない
            let mattes = matte_pairs(p, media_ids);
            // (素材, 長さ, 映像トラック, 音声ストリーム)。並びはタイムラインに置くときと同じ（`Media::placed_video_streams` /
            // `placed_audio_streams`。映像が何本もあるファイルは映像ごとのトラック、1 本にした素材は映像も音声も 1 本）
            let mut items = Vec::new();
            let length = |id: &String| -> Result<(Rational, bool), CommandError> {
                let m = p.media(id).ok_or_else(|| nf("media", id))?;
                let info = m.info.as_ref().ok_or_else(|| CommandError::Invalid(tf!("{id} の情報がありません")))?;
                let still = info.video.as_ref().is_some_and(|v| v.still);
                Ok((if still { Rational::integer(5) } else { info.duration.snap_to_frame(fps) }, still))
            };
            // 本体 → (マットの素材, 長さ)
            let mut matte_of: HashMap<String, (String, Rational)> = HashMap::new();
            for (video, matte) in &mattes {
                matte_of.insert(video.clone(), (matte.clone(), length(matte)?.0));
            }
            for id in media_ids.iter().filter(|id| !mattes.iter().any(|(_, m)| m == *id)) {
                let (dur, still) = length(id)?;
                let m = p.media(id).ok_or_else(|| nf("media", id))?;
                let streams: Vec<Option<u32>> = if still { vec![] } else { m.placed_audio_streams() };
                items.push((id.clone(), dur, m.placed_video_streams(), streams));
            }
            let n_audio = items.iter().map(|x| x.3.len()).max().unwrap_or(0);
            let n_video = items.iter().map(|x| x.2.len()).max().unwrap_or(0).max(1);
            let seq_id = p.alloc_id("s");
            let mut videos: Vec<Track> = (0..n_video).map(|k| Track::new(String::new(), TrackKind::Video, TrackKind::Video.default_name(k + 1))).collect();
            for t in &mut videos {
                t.id = p.alloc_id("t");
            }
            let mut audio: Vec<Track> = (0..n_audio.max(1)).map(|k| Track::new(String::new(), TrackKind::Audio, TrackKind::Audio.default_name(k + 1))).collect();
            for t in &mut audio {
                t.id = p.alloc_id("t");
            }
            // マットのある素材の映像を置くトラック（切り抜く側）と、マットのトラック。マットのない素材が切り抜かれて消えないように、
            // 混ざっているときは別のトラックにする（どれかにマットがあるときだけ）
            let (cut, matte_track) = if matte_of.is_empty() {
                (0, None)
            } else {
                let mut add = |p: &mut Project, name: String| {
                    videos.push(Track::new(p.alloc_id("t"), TrackKind::Video, name));
                    videos.len() - 1
                };
                let all = items.iter().all(|x| x.2.is_empty() || matte_of.contains_key(&x.0));
                let cut = if all { 0 } else { add(p, TrackKind::Video.default_name(n_video + 1)) };
                (cut, Some(add(p, tr!("アルファマット").to_string())))
            };
            let mut at = Rational::ZERO;
            for (id, dur, vstreams, streams) in items {
                let matte = matte_of.get(&id).cloned().zip(matte_track);
                let n = vstreams.len() + streams.len() + usize::from(matte.is_some());
                let link = (n > 1).then(|| format!("g{}-{}", seq_id, p.next_id));
                for (k, si) in vstreams.iter().enumerate() {
                    let mut c = Clip::new(p.alloc_id("c"), ClipSource::Media { media_id: id.clone(), stream_index: *si }, at, Rational::ZERO, dur);
                    c.link = link.clone();
                    videos[if k == 0 && matte.is_some() { cut } else { k }].clips.push(c);
                }
                if let Some(((m, len), k)) = matte {
                    let mut c = Clip::new(p.alloc_id("c"), ClipSource::Media { media_id: m, stream_index: None }, at, Rational::ZERO, matte_len(len, dur, fps));
                    c.link = link.clone();
                    videos[k].clips.push(c);
                }
                for (k, si) in streams.iter().enumerate() {
                    let mut c = Clip::new(p.alloc_id("c"), ClipSource::Media { media_id: id.clone(), stream_index: *si }, at, Rational::ZERO, dur);
                    c.link = link.clone();
                    audio[k].clips.push(c);
                }
                at = at + dur;
            }
            if let Some(k) = matte_track {
                videos[cut].matte = Some(TrackMatte { track_id: videos[k].id.clone(), mode: pair_mode(p, matte_of.keys()) });
            }
            let mut tracks = videos;
            tracks.extend(audio);
            p.sequences.push(Sequence { id: seq_id.clone(), name: name.clone(), kind: SequenceKind::Group, settings, tracks, legacy_angles: vec![], markers: vec![], extra: Map::new() });
            out.created.push(seq_id);
        }
        Command::SetSongFilm { media_id, timeline_id, name, settings, files, tracks } => {
            if let Some(s) = settings {
                check_settings(s)?;
            }
            out.created.push(crate::song_film::set(p, media_id, timeline_id.as_deref(), name, settings.as_ref(), files, tracks)?);
        }
        Command::RenameTimeline { timeline_id, name } => {
            seq_mut(p, timeline_id)?.name = name.clone();
        }
        Command::DuplicateTimeline { timeline_id, name } => {
            let mut s = p.sequence(timeline_id).cloned().ok_or_else(|| nf("timeline", timeline_id))?;
            s.id = p.alloc_id("s");
            s.name = name.clone();
            let multicam = s.kind == SequenceKind::Multicam;
            for t in &mut s.tracks {
                // マルチカメラのアングルの ID は "a" で始める（どちらでも動くが見分けやすい）
                t.id = p.alloc_id(if multicam { "a" } else { "t" });
                for c in &mut t.clips {
                    c.id = p.alloc_id("c");
                }
            }
            for m in &mut s.markers {
                m.id = p.alloc_id("k");
            }
            // トラックマットの参照は複製の中で付け直す
            let old: Vec<String> = p.sequence(timeline_id).unwrap().tracks.iter().map(|t| t.id.clone()).collect();
            let new: Vec<String> = s.tracks.iter().map(|t| t.id.clone()).collect();
            for t in &mut s.tracks {
                if let Some(m) = &mut t.matte {
                    if let Some(i) = old.iter().position(|o| *o == m.track_id) {
                        m.track_id = new[i].clone();
                    }
                }
                // マルチカメラの音声トラックの組も
                if let Some(a) = &mut t.angle {
                    if let Some(i) = old.iter().position(|o| o == a) {
                        *a = new[i].clone();
                    }
                }
            }
            out.created.push(s.id.clone());
            p.sequences.push(s);
        }
        Command::DeleteTimeline { timeline_id } => {
            if let Some(user) = p.sequences.iter().find(|s| s.tracks.iter().flat_map(|t| t.clips.iter()).any(|c| matches!(&c.source, ClipSource::Sequence { timeline_id: r, .. } if r == timeline_id))) {
                return Err(CommandError::Invalid(tf!("「{}」に置かれているため削除できません", user.name)));
            }
            let i = p.sequences.iter().position(|s| &s.id == timeline_id).ok_or_else(|| nf("timeline", timeline_id))?;
            p.sequences.remove(i);
            crate::animation::timeline_gone(p, timeline_id);
        }
        Command::GroupClips { timeline_id, clip_ids, name } => {
            let s = p.sequence(timeline_id).ok_or_else(|| nf("timeline", timeline_id))?;
            // (元のトラックの番号, クリップ)
            let mut picked: Vec<(usize, Clip)> = Vec::new();
            for id in clip_ids {
                let (ti, ci) = s.find_clip(id).ok_or_else(|| nf("clip", id))?;
                let cs = &s.tracks[ti].clips;
                let mut c = cs[ci].clone();
                // まとめない隣のクリップとの切れ目のトランジションは外す（残すと、グループの中でフェードイン・フェードアウトに変わる）
                if ci > 0 && cs[ci - 1].end() == c.start && !clip_ids.contains(&cs[ci - 1].id) {
                    (c.transition_in, c.audio_transition_in) = (None, None);
                }
                if cs.get(ci + 1).is_some_and(|n| n.start == c.end() && !clip_ids.contains(&n.id)) {
                    (c.transition_out, c.audio_transition_out) = (None, None);
                }
                picked.push((ti, c));
            }
            if picked.is_empty() {
                return Err(CommandError::Invalid(tr!("まとめるクリップがありません").into()));
            }
            let t0 = picked.iter().map(|x| x.1.start).min().unwrap();
            let t1 = picked.iter().map(|x| x.1.end()).max().unwrap();
            // タイムライン全体のエフェクトは外のタイムラインに残る (グループの中に写すと、グループを開いて鳴らしたときだけ二重に掛かる)
            let settings = SequenceSettings { audio_plugins: Vec::new(), ..s.settings.clone() };
            let mut used: Vec<usize> = picked.iter().map(|x| x.0).collect();
            used.sort();
            used.dedup();
            let src_tracks: Vec<(TrackKind, String)> = used.iter().map(|i| (s.tracks[*i].kind, s.tracks[*i].name.clone())).collect();
            // トラックマット: 切り抜くトラックとマットのトラックの両方をまとめたときは、グループの中でも同じ組にする
            let old_ids: Vec<String> = used.iter().map(|i| s.tracks[*i].id.clone()).collect();
            let mattes: Vec<Option<TrackMatte>> = used.iter().map(|i| s.tracks[*i].matte.clone()).collect();
            // 置く場所: まとめた中で一番下の映像トラック（なければ一番下のトラック）
            // 非表示のトラックは、表示しているものをほかにまとめているなら、置く先に選ばない（全部が見えなくなる）
            let videos = || used.iter().copied().filter(|i| s.tracks[*i].kind == TrackKind::Video);
            let some_shown = videos().any(|i| !s.tracks[i].muted);
            let mut target_ti = videos().find(|i| !some_shown || !s.tracks[*i].muted).unwrap_or(used[0]);
            // 音声トラックの音量・ミュート・エフェクトは、グループの中のトラックに写す（グループにしても鳴り方が変わらないように）。
            // ただしグループの音を鳴らす外のトラック（グループの音声のクリップを置くトラック）の分は、外で掛かるので写さない（二重になる）
            let free = |i: usize| !s.tracks[i].clips.iter().any(|c| !clip_ids.contains(&c.id) && c.start < t1 && t0 < c.end());
            let has_video_src = used.iter().any(|i| s.tracks[*i].kind == TrackKind::Video);
            let first_audio = used.iter().copied().find(|i| s.tracks[*i].kind == TrackKind::Audio);
            // 音声トラックを 2 本以上まとめると、グループの音は 1 つのクリップから一緒に鳴る。置くトラックに音量・ミュート・エフェクトがあると、
            // ほかのトラックの音にも掛かるので、そのときは全部を中に写し、何も掛けていない音声トラック（空いていなければ新しいもの）に置く
            let plain = |i: usize| s.tracks[i].gain_db == 0.0 && !s.tracks[i].muted && s.tracks[i].audio_plugins.is_empty();
            let is_audio = |i: &usize| s.tracks[*i].kind == TrackKind::Audio;
            let mixed = used.iter().filter(|i| is_audio(i)).count() >= 2 && first_audio.is_some_and(|i| !plain(i));
            let home = if mixed { used.iter().copied().chain(0..s.tracks.len()).filter(is_audio).find(|i| plain(*i) && free(*i) && !s.tracks[*i].locked) } else { None };
            // 新しい音声トラックを差し込む所（まとめた音声トラックのすぐ下）と、その名前
            let fresh = (mixed && home.is_none()).then(|| (used.iter().copied().filter(is_audio).max().unwrap_or(0) + 1, TrackKind::Audio.next_default_name(&s.tracks)));
            let carrier = if mixed { None } else if has_video_src { first_audio.filter(|i| free(*i)) } else { Some(target_ti) };
            let audio_settings: Vec<Option<(f64, bool, Vec<crate::plugin::PluginEffect>)>> = used
                .iter()
                .map(|i| {
                    let t = &s.tracks[*i];
                    match t.kind {
                        TrackKind::Audio => (carrier != Some(*i)).then(|| (t.gain_db, t.muted, t.audio_plugins.clone())),
                        // 全部が非表示なら、外のトラックで隠れているので写さない
                        TrackKind::Video => some_shown.then(|| (t.gain_db, t.muted, Vec::new())),
                    }
                })
                .collect();
            let new_id = p.alloc_id("s");
            let mut tracks = Vec::new();
            for ((kind, tname), audio) in src_tracks.iter().zip(&audio_settings) {
                let mut t = Track::new(p.alloc_id("t"), *kind, tname.clone());
                if let Some((gain_db, muted, fx)) = audio {
                    (t.gain_db, t.muted, t.audio_plugins) = (*gain_db, *muted, fx.clone());
                }
                tracks.push(t);
            }
            for k in 0..tracks.len() {
                if let Some(m) = &mattes[k] {
                    if let Some(j) = old_ids.iter().position(|o| *o == m.track_id) {
                        tracks[k].matte = Some(TrackMatte { track_id: tracks[j].id.clone(), mode: m.mode });
                    }
                }
            }
            // 本体とアルファマットの素材（`matte_pairs`）を別々の映像トラックに重ねてまとめたときは、トラックマットにする
            // （マットを自分で設定してあれば、そのまま）
            for (cut, matte) in matte_tracks(p, &picked) {
                let at = |ti: usize| used.iter().position(|u| *u == ti).unwrap();
                if mattes.iter().all(|m| m.is_none()) && tracks[at(cut)].kind == TrackKind::Video && tracks[at(matte)].kind == TrackKind::Video {
                    let bodies = picked.iter().filter(|x| x.0 == cut).filter_map(|x| if let ClipSource::Media { media_id, .. } = &x.1.source { Some(media_id) } else { None });
                    tracks[at(cut)].matte = Some(TrackMatte { track_id: tracks[at(matte)].id.clone(), mode: pair_mode(p, bodies) });
                }
            }
            for (ti, mut c) in picked.iter().cloned() {
                let k = used.iter().position(|u| *u == ti).unwrap();
                c.start = c.start - t0;
                tracks[k].clips.push(c);
            }
            for t in &mut tracks {
                t.sort_clips();
            }
            // 本体より少しだけ短いマットは延ばす（`matte_len`）
            for (cut, matte) in tracks.iter().enumerate().filter_map(|(k, t)| Some((k, t.matte.as_ref().filter(|m| m.mode == MatteMode::LumaOnBlack)?.track_id.clone()))).collect::<Vec<_>>() {
                let ends: Vec<(Rational, Rational)> = tracks[cut].clips.iter().map(|c| (c.start, c.end())).collect();
                let Some(t) = tracks.iter_mut().find(|t| t.id == matte) else { continue };
                for i in 0..t.clips.len() {
                    let next = t.clips.get(i + 1).map(|c| c.start);
                    let c = &mut t.clips[i];
                    if let Some((_, end)) = ends.iter().find(|(s, e)| *s < c.end() && c.end() < *e).filter(|(_, e)| next.is_none_or(|n| *e <= n)) {
                        c.duration = matte_len(c.duration, *end - c.start, settings.frame_rate);
                    }
                }
            }
            let nest_clip = p.alloc_id("c");
            // 映像と音声の両方をまとめた場合は、音声トラックにもグループの音声のクリップを置く（波形が見える。映像とリンク）
            let mut audio_ti = used.iter().copied().find(|i| s_kind_of(&src_tracks, &used, *i) == Some(TrackKind::Audio));
            if mixed {
                audio_ti = home.or(fresh.as_ref().map(|f| f.0));
            }
            let fresh = fresh.map(|(at, name)| (at, Track::new(p.alloc_id("t"), TrackKind::Audio, name)));
            let has_video = used.iter().any(|i| s_kind_of(&src_tracks, &used, *i) == Some(TrackKind::Video));
            // 音声のクリップを置くトラックに、まとめないクリップがかかっていれば置かない（新しく足すトラックは空いている）
            let audio_free = audio_ti.is_some_and(|i| fresh.as_ref().is_some_and(|f| f.0 == i) || p.sequence(timeline_id).is_some_and(|s| !s.tracks[i].clips.iter().any(|c| !clip_ids.contains(&c.id) && c.start < t1 && t0 < c.end())));
            let audio_clip = (has_video && audio_free).then(|| p.alloc_id("c"));
            let link = audio_clip.as_ref().map(|c| format!("g{c}"));
            p.sequences.push(Sequence {
                id: new_id.clone(),
                name: name.clone(),
                kind: SequenceKind::Group,
                settings,
                tracks,
                legacy_angles: Vec::new(),
                markers: Vec::new(),
                extra: Map::new(),
            });
            let s = seq_mut(p, timeline_id)?;
            let mut cuts = cut_transitions(s);
            for t in &mut s.tracks {
                t.clips.retain(|c| !clip_ids.contains(&c.id));
            }
            let new_track = fresh.as_ref().map(|f| f.1.id.clone());
            if let Some((at, t)) = fresh {
                s.tracks.insert(at, t);
                target_ti += (target_ti >= at) as usize;
            }
            // 音声だけのグループも、音の置き場所に合わせる
            if let Some(i) = audio_ti.filter(|_| mixed && !has_video) {
                target_ti = i;
            }
            let t = &mut s.tracks[target_ti];
            if t.clips.iter().any(|c| c.start < t1 && t0 < c.end()) {
                return Err(CommandError::Invalid(tr!("グループを置く場所に別のクリップがあります").into()));
            }
            let src = ClipSource::Sequence { timeline_id: new_id.clone(), angle_id: None, audio_mode: MulticamAudioMode::Mixed };
            let mut vc = Clip::new(nest_clip.clone(), src.clone(), t0, Rational::ZERO, t1 - t0);
            vc.link = link.clone();
            t.clips.push(vc);
            t.sort_clips();
            if let (Some(ac), Some(ati)) = (&audio_clip, audio_ti) {
                let at = &mut s.tracks[ati];
                let mut c = Clip::new(ac.clone(), src, t0, Rational::ZERO, t1 - t0);
                c.link = link;
                at.clips.push(c);
                at.sort_clips();
            }
            // まとめたクリップのすぐ後ろのクリップの、切れ目のトランジション: グループのクリップが代わりに接している所だけ残す
            // （ほかのトラックでは切れ目がなくなり、残すと頭のフェードインに変わる）
            for (next, prev) in cuts.iter_mut().filter(|x| clip_ids.contains(&x.1)) {
                let before = s.find_clip(next).filter(|x| x.1 > 0).map(|(ti, ci)| &s.tracks[ti].clips[ci - 1].id);
                if let Some(id) = before.filter(|id| **id == nest_clip || Some(*id) == audio_clip.as_ref()) {
                    *prev = id.clone();
                }
            }
            drop_broken_cuts(s, &cuts);
            out.created.push(new_id);
            out.created.push(nest_clip);
            out.created.extend(audio_clip);
            out.created.extend(new_track);
        }
        Command::SetClipMulticam { timeline_id, clip_id, multicam } => {
            let target = match &p.sequence(timeline_id).and_then(|s| s.find_clip(clip_id).map(|(ti, ci)| s.tracks[ti].clips[ci].source.clone())) {
                Some(ClipSource::Sequence { timeline_id, .. }) => timeline_id.clone(),
                Some(_) => return Err(CommandError::Invalid(tf!("{clip_id} はグループのクリップではありません"))),
                None => return Err(nf("clip", clip_id)),
            };
            let first = p.sequence(&target).and_then(|s| s.tracks.iter().find(|t| t.kind == TrackKind::Video).map(|t| t.id.clone()));
            if *multicam && first.is_none() {
                return Err(CommandError::Invalid(tr!("映像トラックがないのでマルチカメラにできません").into()));
            }
            if let ClipSource::Sequence { angle_id, .. } = &mut clip_mut(p, timeline_id, clip_id)?.source {
                if *multicam {
                    if angle_id.is_none() {
                        *angle_id = first;
                    }
                } else {
                    *angle_id = None;
                }
            }
        }
        Command::CreateMulticamTimeline { name, multicam_id, audio_mode } => {
            let mc = p.sequence(multicam_id).ok_or_else(|| nf("timeline", multicam_id))?;
            let settings = mc.settings.clone();
            let first_angle = mc.angles().into_iter().find(|a| a.has_video).map(|a| a.id);
            let dur = p.sequence_duration(mc).snap_to_frame(settings.frame_rate);
            if dur <= Rational::ZERO {
                return Err(CommandError::Invalid(tr!("マルチカメラの長さが 0 です (メディア情報が未取得の可能性)").into()));
            }
            let seq_id = p.alloc_id("s");
            let vt = p.alloc_id("t");
            let clip_id = p.alloc_id("c");
            let mut v1 = Track::new(vt.clone(), TrackKind::Video, TrackKind::Video.default_name(1));
            v1.clips.push(Clip::new(
                clip_id,
                ClipSource::Sequence { timeline_id: multicam_id.clone(), angle_id: first_angle, audio_mode: audio_mode.clone() },
                Rational::ZERO,
                Rational::ZERO,
                dur,
            ));
            let at = p.alloc_id("t");
            let audio_clip = p.alloc_id("c");
            // 音声は音声トラックのクリップ（波形が見える）。映像のクリップとリンク
            let link = format!("g{audio_clip}");
            v1.clips[0].link = Some(link.clone());
            let mut a1 = Track::new(at, TrackKind::Audio, TrackKind::Audio.default_name(1));
            let mut ac = Clip::new(audio_clip, v1.clips[0].source.clone(), Rational::ZERO, Rational::ZERO, dur);
            ac.link = Some(link);
            a1.clips.push(ac);
            let tracks = vec![v1, a1];
            p.sequences.push(Sequence {
                id: seq_id.clone(),
                name: name.clone(),
                kind: SequenceKind::Timeline,
                settings,
                tracks,
                legacy_angles: vec![],
                markers: vec![],
                extra: Map::new(),
            });
            out.created.push(seq_id);
            out.created.push(vt);
        }
        Command::CreateTimeline { name, settings } => {
            let settings = settings.clone().unwrap_or_else(|| p.settings.clone());
            check_settings(&settings)?;
            let seq_id = p.alloc_id("s");
            p.sequences.push(Sequence {
                id: seq_id.clone(),
                name: name.clone(),
                kind: SequenceKind::Timeline,
                settings,
                tracks: vec![],
                legacy_angles: vec![],
                markers: vec![],
                extra: Map::new(),
            });
            out.created.push(seq_id);
        }
        Command::AddTrack { timeline_id, kind, name } => {
            let id = p.alloc_id("t");
            let s = seq_mut(p, timeline_id)?;
            s.tracks.push(Track::new(id.clone(), *kind, name.clone()));
            out.created.push(id);
        }
        Command::RemoveTrack { timeline_id, track_id } => {
            let s = p.sequence(timeline_id).ok_or_else(|| nf("timeline", timeline_id))?;
            if s.kind == SequenceKind::Multicam {
                if s.track(track_id).is_some_and(|t| t.kind == TrackKind::Video) {
                    return Err(CommandError::Invalid(tr!("マルチカメラのアングルの映像トラックは削除できません").into()));
                }
                let used = p.sequences.iter().flat_map(|q| q.tracks.iter().flat_map(|t| t.clips.iter())).any(|c| {
                    matches!(&c.source, ClipSource::Sequence { timeline_id: m, audio_mode: MulticamAudioMode::Angle(a), .. } if m == timeline_id && a == track_id)
                });
                if used {
                    return Err(CommandError::Invalid(tr!("タイムラインで「このアングルの音声だけ」に使われているため削除できません").into()));
                }
            }
            let s = seq_mut(p, timeline_id)?;
            let i = s.tracks.iter().position(|t| &t.id == track_id).ok_or_else(|| nf("track", track_id))?;
            s.tracks.remove(i);
            for t in &mut s.tracks {
                if t.matte.as_ref().is_some_and(|m| &m.track_id == track_id) {
                    t.matte = None;
                }
            }
        }
        Command::AddClip { timeline_id, track_id, source, start, source_in, duration, link } => {
            if *duration <= Rational::ZERO {
                return Err(CommandError::Invalid(tr!("duration は正である必要があります").into()));
            }
            if start.is_negative() {
                return Err(CommandError::Invalid(tr!("0 秒より前には置けません").into()));
            }
            // 参照先が存在すること
            match source {
                ClipSource::Media { media_id, .. } => {
                    if p.media(media_id).is_none() {
                        return Err(nf("media", media_id));
                    }
                }
                ClipSource::Sequence { timeline_id: sid, angle_id, .. } => {
                    let s = p.sequence(sid).ok_or_else(|| nf("timeline", sid))?;
                    if sid == timeline_id {
                        return Err(CommandError::Invalid(tr!("タイムライン・グループを自分自身に入れることはできません").into()));
                    }
                    if contains_sequence(p, sid, timeline_id, 0) {
                        return Err(CommandError::Invalid(tr!("その中にこのタイムライン・グループが入っているため、置けません (入れ子が循環します)").into()));
                    }
                    if let Some(a) = angle_id {
                        if s.angle(a).is_none() {
                            return Err(nf("angle", a));
                        }
                    }
                }
                ClipSource::Animation { animation_id, .. } => {
                    p.animation(animation_id).ok_or_else(|| nf("animation", animation_id))?;
                    if p.sequence(timeline_id).and_then(|s| s.track(track_id)).is_some_and(|t| t.kind != TrackKind::Video) {
                        return Err(CommandError::Invalid(tr!("アニメーションは映像トラックに置いてください").into()));
                    }
                }
                ClipSource::Text { .. } => {}
            }
            let id = p.alloc_id("c");
            let s = seq_mut(p, timeline_id)?;
            let t = s.tracks.iter_mut().find(|t| &t.id == track_id).ok_or_else(|| nf("track", track_id))?;
            let end = *start + *duration;
            if t.clips.iter().any(|c| c.start < end && *start < c.end()) {
                return Err(CommandError::Invalid(tr!("既存のクリップと重なります").into()));
            }
            let mut clip = Clip::new(id.clone(), source.clone(), *start, *source_in, *duration);
            clip.link = link.clone();
            if let ClipSource::Text { text, style } = &mut clip.source {
                crate::text_parts::normalize(&mut style.parts, text.chars().count());
            }
            t.clips.push(clip);
            t.sort_clips();
            out.created.push(id);
        }
        Command::DeleteClip { timeline_id, clip_id } => {
            let s = seq_mut(p, timeline_id)?;
            let (ti, ci) = s.find_clip(clip_id).ok_or_else(|| nf("clip", clip_id))?;
            s.tracks[ti].clips.remove(ci);
        }
        Command::MoveClip { timeline_id, clip_id, start, track_id } => {
            if start.is_negative() {
                return Err(CommandError::Invalid(tr!("0 秒より前には置けません").into()));
            }
            let s = seq_mut(p, timeline_id)?;
            let cuts = cut_transitions(s);
            let (ti, ci) = s.find_clip(clip_id).ok_or_else(|| nf("clip", clip_id))?;
            let dest = match track_id {
                Some(tid) => s.tracks.iter().position(|t| &t.id == tid).ok_or_else(|| nf("track", tid))?,
                None => ti,
            };
            if s.tracks[dest].kind != s.tracks[ti].kind {
                return Err(CommandError::Invalid(tr!("映像のクリップは映像トラックへ、音声のクリップは音声トラックへ移動してください").into()));
            }
            let dur = s.tracks[ti].clips[ci].duration;
            let end = *start + dur;
            if s.tracks[dest].clips.iter().any(|c| c.id != *clip_id && c.start < end && *start < c.end()) {
                return Err(CommandError::Invalid(tr!("移動先が既存のクリップと重なります").into()));
            }
            let mut clip = s.tracks[ti].clips.remove(ci);
            clip.start = *start;
            s.tracks[dest].clips.push(clip);
            s.tracks[dest].sort_clips();
            drop_broken_cuts(s, &cuts);
        }
        Command::MoveClips { timeline_id, clip_ids, marker_ids, offset } => {
            let s = seq_mut(p, timeline_id)?;
            let cuts = cut_transitions(s);
            for id in marker_ids {
                let m = s.markers.iter_mut().find(|m| m.id == *id).ok_or_else(|| nf("marker", id))?;
                m.time = m.time + *offset;
                if m.time.is_negative() {
                    return Err(CommandError::Invalid(tr!("0 秒より前には置けません").into()));
                }
            }
            for id in clip_ids {
                let (ti, ci) = s.find_clip(id).ok_or_else(|| nf("clip", id))?;
                if (s.tracks[ti].clips[ci].start + *offset).is_negative() {
                    return Err(CommandError::Invalid(tr!("0 秒より前には置けません").into()));
                }
            }
            for t in &mut s.tracks {
                let (moved, rest): (Vec<Clip>, Vec<Clip>) = std::mem::take(&mut t.clips).into_iter().partition(|c| clip_ids.contains(&c.id));
                t.clips = rest;
                for mut c in moved {
                    c.start = c.start + *offset;
                    if t.clips.iter().any(|o| o.start < c.end() && c.start < o.end()) {
                        return Err(CommandError::Invalid(tr!("移動先が既存のクリップと重なります").into()));
                    }
                    t.clips.push(c);
                }
                t.sort_clips();
            }
            drop_broken_cuts(s, &cuts);
        }
        Command::SwapClips { timeline_id, clip_a, clip_b, linked } => {
            let s = seq_mut(p, timeline_id)?;
            let plan = swap_plan(s, clip_a, clip_b, *linked)?;
            let cuts = cut_transitions(s);
            for (id, dest, start) in &plan.moves {
                let (ti, ci) = s.find_clip(id).ok_or_else(|| nf("clip", id))?;
                let mut c = s.tracks[ti].clips.remove(ci);
                c.start = *start;
                s.tracks[*dest].clips.push(c);
            }
            for t in &mut s.tracks {
                t.sort_clips();
            }
            drop_broken_cuts(s, &cuts);
        }
        Command::PasteClips { timeline_id, at, clips } => {
            if at.is_negative() {
                return Err(CommandError::Invalid(tr!("0 秒より前には貼り付けられません").into()));
            }
            let dest = p.sequence(timeline_id).ok_or_else(|| nf("timeline", timeline_id))?;
            if dest.kind == SequenceKind::Multicam {
                return Err(CommandError::Invalid(tr!("マルチカメラの中には貼り付けられません").into()));
            }
            if clips.is_empty() {
                return Err(CommandError::Invalid(tr!("貼り付けるクリップがありません").into()));
            }
            for c in clips {
                // トラックは、番号の所まで作るので、とても大きな番号は断る
                if c.clip.duration <= Rational::ZERO || (*at + c.clip.start).is_negative() || c.track > 10_000 {
                    return Err(CommandError::Invalid(tr!("クリップの位置か長さが正しくありません").into()));
                }
                if !c.clip.freeze {
                    check_speed(c.clip.speed)?;
                }
                match &c.clip.source {
                    ClipSource::Media { media_id, .. } => {
                        if p.media(media_id).is_none() {
                            return Err(CommandError::Invalid(tr!("コピーした素材がプロジェクトから削除されています").into()));
                        }
                    }
                    ClipSource::Sequence { timeline_id: sid, .. } => {
                        if p.sequence(sid).is_none() {
                            return Err(CommandError::Invalid(tr!("コピーしたタイムライン・グループが削除されています").into()));
                        }
                        if sid == timeline_id {
                            return Err(CommandError::Invalid(tr!("タイムライン・グループを自分自身に入れることはできません").into()));
                        }
                        if contains_sequence(p, sid, timeline_id, 0) {
                            return Err(CommandError::Invalid(tr!("その中にこのタイムライン・グループが入っているため、貼り付けられません (入れ子が循環します)").into()));
                        }
                    }
                    ClipSource::Animation { animation_id, .. } => {
                        if p.animation(animation_id).is_none() {
                            return Err(CommandError::Invalid(tr!("コピーしたアニメーションが削除されています").into()));
                        }
                    }
                    ClipSource::Text { .. } => {}
                }
            }
            // 貼り付けるクリップどうしが重ならないこと
            for (i, a) in clips.iter().enumerate() {
                for b in &clips[i + 1..] {
                    if a.kind == b.kind && a.track == b.track && a.clip.start < b.clip.end() && b.clip.start < a.clip.end() {
                        return Err(CommandError::Invalid(tr!("貼り付けるクリップどうしが重なっています").into()));
                    }
                }
            }
            let shift = |k: TrackKind| paste_shift(dest, k, *at, clips);
            let (sv, sa) = (shift(TrackKind::Video), shift(TrackKind::Audio));
            // 足りないトラックを作る
            for (kind, sh) in [(TrackKind::Video, sv), (TrackKind::Audio, sa)] {
                let need = clips.iter().filter(|c| c.kind == kind).map(|c| c.track + sh + 1).max().unwrap_or(0);
                loop {
                    let s = p.sequence(timeline_id).ok_or_else(|| nf("timeline", timeline_id))?;
                    let have = s.tracks.iter().filter(|t| t.kind == kind).count();
                    if have >= need {
                        break;
                    }
                    let name = kind.next_default_name(&s.tracks);
                    let id = p.alloc_id("t");
                    seq_mut(p, timeline_id)?.tracks.push(Track::new(id, kind, name));
                }
            }
            let mut links: std::collections::HashMap<String, String> = std::collections::HashMap::new();
            let mut pasted: Vec<String> = Vec::new();
            for c in clips {
                let id = p.alloc_id("c");
                pasted.push(id.clone());
                let mut clip = c.clip.clone();
                clip.link = clip.link.as_ref().map(|l| links.entry(l.clone()).or_insert_with(|| format!("p{id}")).clone());
                clip.id = id.clone();
                clip.start = *at + c.clip.start;
                crate::song_film::cut_loose(&mut clip);
                let sh = if c.kind == TrackKind::Video { sv } else { sa };
                // 自作のトランジション: 消したアニメーションのもの・VR のタイムラインでは外す
                let vr = p.sequence(timeline_id).is_some_and(|s| s.settings.vr.is_vr());
                for slot in [&mut clip.transition_in, &mut clip.transition_out] {
                    slot.take_if(|t| t.kind.own().is_some_and(|id| vr || p.animation(id).is_none()));
                }
                // 自作の文字の出し方・消し方も、消したアニメーションのものは外す
                for slot in clip.effects.iter_mut().flat_map(|e| &mut e.own) {
                    slot.take_if(|id| p.animation(id.as_str()).is_none());
                }
                paste_color_group(p, timeline_id, &mut clip, c.color_group.as_ref())?;
                let s = seq_mut(p, timeline_id)?;
                // 配置の自動調整の元の値は、解像度の違うタイムラインでは使えない（今の値を元の値にする）
                if clip.layout_base.as_ref().is_some_and(|b| (b.width, b.height) != (s.settings.width, s.settings.height)) {
                    clip.layout_base = None;
                }
                let t = s.tracks.iter_mut().filter(|t| t.kind == c.kind).nth(c.track + sh).ok_or_else(|| nf("track", &format!("{}", c.track + sh)))?;
                t.clips.push(clip);
                t.sort_clips();
                out.created.push(id);
            }
            // 色拡張・編集拡張がオフのタイムラインに、色補正・キーフレームのあるクリップ (中のグループも) を貼ったら、その拡張をオンにする
            // (A77・A88)。オフのままだと、貼ったものは効くのに画面では見えず・変えられない (SetClipColor・SetClipKeyframes はオフだと断る)。
            // 断らずにオンにするのは、コピーした内容をそのまま持ち込むのが貼り付けの意味で、タイムライン設定の窓も使用中ならオンにするため
            let has = |users: Vec<String>| users.iter().any(|u| pasted.contains(u));
            let need_color = has(p.color_users(timeline_id));
            let need_edit = has(p.keyframe_users(timeline_id));
            let st = &mut seq_mut(p, timeline_id)?.settings;
            if need_color && !st.color_extended {
                st.color_extended = true;
            }
            if need_edit && !st.edit_extended {
                st.edit_extended = true;
            }
        }
        Command::SetClipReverse { timeline_id, clip_ids, reverse } => {
            let s = seq_mut(p, timeline_id)?;
            for id in clip_ids {
                let (ti, ci) = s.find_clip(id).ok_or_else(|| nf("clip", id))?;
                let video = s.tracks[ti].kind == TrackKind::Video;
                let c = &mut s.tracks[ti].clips[ci];
                if *reverse && (!video || c.freeze || !matches!(c.source, ClipSource::Media { .. })) {
                    return Err(CommandError::Invalid(tf!("逆再生にできるのは映像トラックの素材のクリップだけです ({id})")));
                }
                c.reverse = *reverse;
            }
        }
        Command::SplitClip { timeline_id, clip_id, at } => {
            let new_id = p.alloc_id("c");
            let s = seq_mut(p, timeline_id)?;
            let (ti, ci) = s.find_clip(clip_id).ok_or_else(|| nf("clip", clip_id))?;
            split_in(s, ti, ci, *at, new_id.clone())?;
            out.created.push(new_id);
        }
        Command::SetClipAngle { timeline_id, clip_id, angle_id } => {
            if let Some(ClipSource::Sequence { timeline_id: mc, .. }) = p.sequence(timeline_id).and_then(|s| s.find_clip(clip_id).map(|(t, c)| &s.tracks[t].clips[c].source)) {
                video_angle_ok(p, mc, angle_id)?;
            }
            let s = seq_mut(p, timeline_id)?;
            let (ti, ci) = s.find_clip(clip_id).ok_or_else(|| nf("clip", clip_id))?;
            set_angle(&mut s.tracks[ti].clips[ci], angle_id)?;
        }
        Command::SwitchAngleAt { timeline_id, track_id, at, angle_id } => {
            let mc = p.sequence(timeline_id).and_then(|s| s.track(track_id)).and_then(|t| t.clip_index_at(*at).map(|i| t.clips[i].source.clone()));
            if let Some(ClipSource::Sequence { timeline_id: mc, .. }) = mc {
                video_angle_ok(p, &mc, angle_id)?;
            }
            let new_id = p.alloc_id("c");
            let s = seq_mut(p, timeline_id)?;
            let ti = s.tracks.iter().position(|t| &t.id == track_id).ok_or_else(|| nf("track", track_id))?;
            let t = &s.tracks[ti];
            let ci = t.clip_index_at(*at).ok_or_else(|| CommandError::Invalid(tf!("時刻 {at} にクリップがありません")))?;
            // 既に同じアングルなら何もしない（無駄な分割を作らない）
            if matches!(&t.clips[ci].source, ClipSource::Sequence { angle_id: Some(a), .. } if a == angle_id) {
                out.unchanged = true;
                return Ok(out);
            }
            let target = if t.clips[ci].start == *at {
                ci
            } else {
                split_in(s, ti, ci, *at, new_id.clone())?;
                out.created.push(new_id);
                ci + 1
            };
            set_angle(&mut s.tracks[ti].clips[target], angle_id)?;
        }
        Command::SetMulticamAudioRange { timeline_id, track_id, start, end, audio_mode } => {
            let (mc_id, run_end, old_mode, split_start, split_end) = {
                let s = p.sequence(timeline_id).ok_or_else(|| nf("timeline", timeline_id))?;
                let t = s.tracks.iter().find(|t| &t.id == track_id).ok_or_else(|| nf("track", track_id))?;
                let ci = t.clip_index_at(*start).ok_or_else(|| CommandError::Invalid(tf!("時刻 {start} にクリップがありません")))?;
                let ClipSource::Sequence { timeline_id: mc_id, audio_mode: old, .. } = &t.clips[ci].source else {
                    return Err(CommandError::Invalid(tf!("時刻 {start} のクリップはマルチカメラではありません")));
                };
                // 終わり: 指定がなければ、同じマルチカメラ・同じ音声の扱いで隙間なく続くクリップの終わりまで
                let run_end = match end {
                    Some(e) => {
                        if *e <= *start {
                            return Err(CommandError::Invalid(tr!("終わりは始まりより後にしてください").into()));
                        }
                        *e
                    }
                    None => {
                        let mut e = t.clips[ci].end();
                        for c in &t.clips[ci + 1..] {
                            match &c.source {
                                ClipSource::Sequence { timeline_id: m, audio_mode: am, .. } if c.start == e && m == mc_id && am == old => e = c.end(),
                                _ => break,
                            }
                        }
                        e
                    }
                };
                let split_start = t.clips[ci].start < *start;
                let split_end = t.clip_index_at(run_end).is_some_and(|k| t.clips[k].start < run_end);
                (mc_id.clone(), run_end, old.clone(), split_start, split_end)
            };
            if end.is_none() && old_mode == *audio_mode {
                out.unchanged = true;
                return Ok(out);
            }
            if let MulticamAudioMode::Angle(aid) = audio_mode {
                if p.sequence(&mc_id).and_then(|m| m.angle(aid)).is_none() {
                    return Err(nf("angle", aid));
                }
            }
            let id1 = split_start.then(|| p.alloc_id("c"));
            let id2 = split_end.then(|| p.alloc_id("c"));
            let s = seq_mut(p, timeline_id)?;
            let ti = s.tracks.iter().position(|t| &t.id == track_id).ok_or_else(|| nf("track", track_id))?;
            if let Some(id) = id1 {
                let ci = s.tracks[ti].clip_index_at(*start).unwrap();
                split_in(s, ti, ci, *start, id.clone())?;
                out.created.push(id);
            }
            if let Some(id) = id2 {
                let ci = s.tracks[ti].clip_index_at(run_end).unwrap();
                split_in(s, ti, ci, run_end, id.clone())?;
                out.created.push(id);
            }
            for c in s.tracks[ti].clips.iter_mut().filter(|c| c.start >= *start && c.end() <= run_end) {
                if let ClipSource::Sequence { timeline_id: m, audio_mode: am, .. } = &mut c.source {
                    if *m == mc_id {
                        *am = audio_mode.clone();
                    }
                }
            }
        }
        Command::SetClipMute { timeline_id, clip_ids, muted } => {
            for id in clip_ids {
                clip_mut(p, timeline_id, id)?.muted = *muted;
            }
        }
        Command::SetClipDisabled { timeline_id, clip_ids, disabled } => {
            for id in clip_ids {
                clip_mut(p, timeline_id, id)?.disabled = *disabled;
            }
        }
        Command::SetClipChannelMap { timeline_id, clip_ids, channel_map } => {
            for id in clip_ids {
                clip_mut(p, timeline_id, id)?.channel_map = *channel_map;
            }
        }
        Command::SetClipPan { timeline_id, clip_ids, pan } => {
            if pan.is_some_and(|v| !v.valid()) {
                return Err(CommandError::Invalid(tr!("パンの x・y は -100〜100 にしてください").into()));
            }
            let s = p.sequence(timeline_id).ok_or_else(|| nf("timeline", timeline_id))?;
            for id in clip_ids {
                pan_allowed(s, id)?;
            }
            for id in clip_ids {
                let c = clip_mut(p, timeline_id, id)?;
                c.pan = *pan;
                if pan.is_none() {
                    c.keyframes.retain(|k, _| !k.is_pan());
                }
            }
        }
        Command::SetClipGain { timeline_id, clip_id, gain_db } => {
            let s = seq_mut(p, timeline_id)?;
            let (ti, ci) = s.find_clip(clip_id).ok_or_else(|| nf("clip", clip_id))?;
            s.tracks[ti].clips[ci].gain_db = *gain_db;
        }
        Command::InsertFreezeFrame { timeline_id, clip_id, at, duration, placement } => {
            if *duration <= Rational::ZERO {
                return Err(CommandError::Invalid(tr!("静止画の長さは正にしてください").into()));
            }
            let (ti, src) = {
                let s = p.sequence(timeline_id).ok_or_else(|| nf("timeline", timeline_id))?;
                let (ti, ci) = s.find_clip(clip_id).ok_or_else(|| nf("clip", clip_id))?;
                let c = &s.tracks[ti].clips[ci];
                if s.tracks[ti].kind != TrackKind::Video || matches!(c.source, ClipSource::Text { .. }) {
                    return Err(CommandError::Invalid(tr!("静止画を作れるのは映像のクリップだけです").into()));
                }
                if !(c.start <= *at && *at < c.end()) {
                    return Err(CommandError::Invalid(tf!("時刻 {at} はクリップ {clip_id} の範囲の外です")));
                }
                (ti, c.clone())
            };
            let frame = p.sequence(timeline_id).map_or(0.0, |s| s.settings.frame_secs());
            // 静止画のクリップ: その時刻の素材のフレーム、キーフレームはその時刻の値で一定
            let id = p.alloc_id("c");
            let mut fc = src.clone();
            fc.id = id.clone();
            // 逆再生のクリップからは、その時刻に映っている (後ろから読んだ) フレーム
            fc.source_in = if src.reverse { Rational::from_seconds_f64(src.media_time_f64(at.as_f64(), frame), 1_000_000) } else { src.local_time(*at) };
            // キーフレームは前向きの素材の時刻 (`Clip::reverse`) なので、`at` の時刻の値が静止画の時刻に来るようにずらす
            fc.shift_keyframes(fc.source_in - src.local_time(*at));
            fc.reverse = false;
            fc.start = *at;
            fc.duration = *duration;
            fc.speed = Rational::ONE;
            fc.change_pitch = false;
            fc.freeze = true;
            fc.muted = true;
            fc.link = None;
            fc.loudness = None;
            fc.stabilize = src.stabilize.clone();
            fc.transition_in = None;
            fc.transition_out = None;
            fc.audio_transition_in = None;
            fc.audio_transition_out = None;
            crate::song_film::cut_loose(&mut fc);
            fc.trim_keyframes();
            match placement {
                FreezePlacement::Insert => {
                    let n_split: usize = p.sequence(timeline_id).unwrap().tracks.iter().filter(|t| !t.locked).map(|t| t.clips.iter().filter(|c| c.start < *at && *at < c.end()).count()).sum();
                    let ids: Vec<String> = (0..n_split).map(|_| p.alloc_id("c")).collect();
                    let s = seq_mut(p, timeline_id)?;
                    let mut ids = ids.into_iter();
                    for ti in (0..s.tracks.len()).filter(|&i| !s.tracks[i].locked).collect::<Vec<_>>() {
                        while let Some(ci) = s.tracks[ti].clips.iter().position(|c| c.start < *at && *at < c.end()) {
                            // とても細かい時刻では、割り切れずに、分けた後もまたぐことがある: 数えた分だけにする
                            let Some(id) = ids.next() else { break };
                            split_in(s, ti, ci, *at, id)?;
                        }
                    }
                    // 切れ目は分割の後で数える (分割した右側は新しい ID なので、前に数えると次の切れ目のトランジションが外れる)
                    let cuts = cut_transitions(s);
                    for t in s.tracks.iter_mut().filter(|t| !t.locked) {
                        for c in t.clips.iter_mut().filter(|c| c.start >= *at) {
                            c.start = c.start + *duration;
                        }
                    }
                    for m in s.markers.iter_mut().filter(|m| m.time >= *at) {
                        m.time = m.time + *duration;
                    }
                    // トラック・タイムライン全体のエフェクトのキーフレームはタイムラインの時刻なので、マーカーと同じくずらす (A78)
                    for e in s.tracks.iter_mut().filter(|t| !t.locked).flat_map(|t| t.audio_plugins.iter_mut()).chain(s.settings.audio_plugins.iter_mut()) {
                        for k in e.keyframes.values_mut().flatten().filter(|k| k.time >= *at) {
                            k.time = k.time + *duration;
                        }
                    }
                    s.tracks[ti].clips.push(fc);
                    s.tracks[ti].sort_clips();
                    drop_broken_cuts(s, &cuts);
                    out.created.push(id);
                }
                FreezePlacement::Above => {
                    let new_track = p.alloc_id("t");
                    let s = seq_mut(p, timeline_id)?;
                    let end = *at + *duration;
                    let free = |t: &Track| t.kind == TrackKind::Video && !t.locked && !t.clips.iter().any(|c| c.start < end && *at < c.end());
                    let next_video = (ti + 1..s.tracks.len()).find(|&i| s.tracks[i].kind == TrackKind::Video);
                    let dest = match next_video.filter(|&i| free(&s.tracks[i])) {
                        Some(i) => i,
                        None => {
                            let name = TrackKind::Video.next_default_name(&s.tracks);
                            s.tracks.insert(ti + 1, Track::new(new_track.clone(), TrackKind::Video, name));
                            ti + 1
                        }
                    };
                    let created_track = s.tracks[dest].id == new_track;
                    s.tracks[dest].clips.push(fc);
                    s.tracks[dest].sort_clips();
                    out.created.push(id);
                    if created_track {
                        out.created.push(new_track);
                    }
                }
            }
        }
        Command::SetClipSpeed { timeline_id, clip_ids, speed, change_pitch, ripple, keep_duration, linked } => {
            check_speed(*speed)?;
            let s = p.sequence(timeline_id).ok_or_else(|| nf("timeline", timeline_id))?;
            for id in clip_ids {
                let (ti, ci) = s.find_clip(id).ok_or_else(|| nf("clip", id))?;
                if s.tracks[ti].clips[ci].freeze {
                    return Err(CommandError::Invalid(tr!("静止画のクリップの速度は変えられません (長さはトリムで変えます)").into()));
                }
            }
            if !*keep_duration {
                let plan = crate::lengths::speed_plan(p, timeline_id, clip_ids, *speed, *ripple, *linked).ok_or_else(|| nf("timeline", timeline_id))?;
                apply_length_plan(seq_mut(p, timeline_id)?, &plan)?;
            }
            let s = seq_mut(p, timeline_id)?;
            for id in clip_ids {
                let (ti, ci) = s.find_clip(id).ok_or_else(|| nf("clip", id))?;
                let c = &mut s.tracks[ti].clips[ci];
                if *keep_duration && c.reverse && c.speed != *speed {
                    // 逆再生は範囲の後ろから映すので、頭に映る所 (範囲の終わり) を変えずに、範囲の頭を合わせる
                    let si = (c.source_end() - c.duration * *speed).max(Rational::ZERO);
                    c.shift_keyframes(si - c.source_in);
                    c.source_in = si;
                }
                c.speed = *speed;
                c.change_pitch = *change_pitch;
            }
        }
        Command::SetClipDuration { timeline_id, clip_ids, duration, relative, follow, linked, fit_speed } => {
            use crate::lengths::{self, LengthBy, LengthFollow};
            let s = p.sequence(timeline_id).ok_or_else(|| nf("timeline", timeline_id))?;
            if let Some(id) = clip_ids.iter().find(|id| s.find_clip(id).is_none()) {
                return Err(nf("clip", id));
            }
            if !relative && *duration <= Rational::ZERO {
                return Err(CommandError::Invalid(tr!("長さは正、開始位置は 0 以上にしてください").into()));
            }
            let by = if *relative { LengthBy::Add(*duration) } else { LengthBy::To(*duration) };
            if *fit_speed && *follow == Some(LengthFollow::Roll) {
                return Err(CommandError::Invalid(tr!("速度を変えて長さを合わせるときは、境目だけを動かすこと (roll) はできません").into()));
            }
            let follow = follow.unwrap_or_else(|| if *fit_speed { LengthFollow::Ripple } else { lengths::default_follow(p, timeline_id, clip_ids) });
            let plan = lengths::plan(p, timeline_id, clip_ids, by, follow, *linked, *fit_speed).ok_or_else(|| nf("timeline", timeline_id))?;
            if plan.moves.is_empty() {
                out.unchanged = true;
                return Ok(out);
            }
            apply_length_plan(seq_mut(p, timeline_id)?, &plan)?;
        }
        Command::AddMarker { timeline_id, time, name, comment } => {
            let id = p.alloc_id("k");
            let s = seq_mut(p, timeline_id)?;
            s.markers.push(Marker { id: id.clone(), time: *time, name: name.clone(), comment: comment.clone(), chapter: true, color: None, duration: Rational::ZERO });
            s.markers.sort_by(|a, b| a.time.cmp(&b.time));
            out.created.push(id);
        }
        Command::EditMarker { timeline_id, marker_id, name, comment, color, time, chapter, duration } => {
            if let Some(c) = color {
                if !c.is_empty() && !MARKER_COLORS.iter().any(|(n, _)| n == c) {
                    return Err(CommandError::Invalid(tf!("マーカーの色は {} のいずれかです", MARKER_COLORS.iter().map(|c| c.0).collect::<Vec<_>>().join(" / "))));
                }
            }
            if time.is_some_and(|t| t.is_negative()) {
                return Err(CommandError::Invalid(tr!("時刻は 0 以上にしてください").into()));
            }
            if duration.is_some_and(|t| t.is_negative()) {
                return Err(CommandError::Invalid(tr!("マーカーの長さは 0 以上にしてください").into()));
            }
            let s = seq_mut(p, timeline_id)?;
            let m = s.markers.iter_mut().find(|m| &m.id == marker_id).ok_or_else(|| nf("marker", marker_id))?;
            if let Some(x) = name {
                m.name = x.clone();
            }
            if let Some(x) = comment {
                m.comment = x.clone();
            }
            if let Some(x) = color {
                m.color = (!x.is_empty()).then(|| x.clone());
            }
            if let Some(x) = time {
                m.time = *x;
            }
            if let Some(x) = chapter {
                m.chapter = *x;
            }
            if let Some(x) = duration {
                m.duration = *x;
            }
            s.markers.sort_by(|a, b| a.time.cmp(&b.time));
        }
        Command::SetClipAudioMode { timeline_id, clip_id, audio_mode } => {
            let mc_id = match &clip_mut(p, timeline_id, clip_id)?.source {
                ClipSource::Sequence { timeline_id, .. } => timeline_id.clone(),
                _ => return Err(CommandError::Invalid(tf!("{clip_id} はマルチカメラのクリップではありません"))),
            };
            if let MulticamAudioMode::Angle(aid) = audio_mode {
                if p.sequence(&mc_id).and_then(|m| m.angle(aid)).is_none() {
                    return Err(nf("angle", aid));
                }
            }
            if let ClipSource::Sequence { audio_mode: m, .. } = &mut clip_mut(p, timeline_id, clip_id)?.source {
                *m = audio_mode.clone();
            }
        }
        Command::SetClipLink { timeline_id, clip_ids, link } => {
            let s = seq_mut(p, timeline_id)?;
            for id in clip_ids {
                let (ti, ci) = s.find_clip(id).ok_or_else(|| nf("clip", id))?;
                s.tracks[ti].clips[ci].link = link.clone();
            }
        }
        Command::SetTimelineSettings { timeline_id, settings, adjust } => out.created.extend(set_timeline_settings(p, timeline_id, settings, *adjust)?),
        Command::PatchTimelineSettings { timeline_id, settings, adjust } => {
            let cur = p.sequence(timeline_id).ok_or_else(|| nf("timeline", timeline_id))?.settings.clone();
            out.created.extend(set_timeline_settings(p, timeline_id, &settings.apply(&cur), *adjust)?);
        }
        Command::RenameMarkersByColor { timeline_id, color, names } => {
            if color.as_ref().is_some_and(|c| !MARKER_COLORS.iter().any(|(n, _)| n == c)) {
                return Err(CommandError::Invalid(tf!("マーカーの色は {} のいずれかです", MARKER_COLORS.iter().map(|c| c.0).collect::<Vec<_>>().join(" / "))));
            }
            let s = seq_mut(p, timeline_id)?;
            let ids: Vec<String> = crate::project::bulk_targets(&s.markers, color.as_deref()).iter().map(|m| m.id.clone()).collect();
            for (id, name) in ids.iter().zip(names) {
                if let Some(m) = s.markers.iter_mut().find(|m| &m.id == id) {
                    m.name = name.clone();
                }
            }
        }
        Command::RemoveMarker { timeline_id, marker_id } => {
            let s = seq_mut(p, timeline_id)?;
            let i = s.markers.iter().position(|m| &m.id == marker_id).ok_or_else(|| nf("marker", marker_id))?;
            s.markers.remove(i);
        }
        Command::AddTranscript { media_id, stream_index, range_start, range_end, language, model, segments } => {
            if p.media(media_id).is_none() {
                return Err(nf("media", media_id));
            }
            if range_start >= range_end {
                return Err(CommandError::Invalid(tr!("文字起こしの範囲が空です").into()));
            }
            // 既存の文字起こしから、新しい範囲と重なる行を取り除く
            for t in p.transcripts.iter_mut().filter(|t| &t.media_id == media_id && &t.stream_index == stream_index) {
                t.segments.retain(|s| s.end <= *range_start || s.start >= *range_end);
            }
            p.transcripts.retain(|t| !(t.segments.is_empty() && &t.media_id == media_id && &t.stream_index == stream_index && *range_start <= t.range_start && t.range_end <= *range_end));
            let id = p.alloc_id("tr");
            let mut segs = segments.clone();
            segs.sort_by(|a, b| a.start.cmp(&b.start));
            p.transcripts.push(Transcript {
                id: id.clone(),
                media_id: media_id.clone(),
                stream_index: *stream_index,
                range_start: *range_start,
                range_end: *range_end,
                language: language.clone(),
                model: model.clone(),
                segments: segs,
                extra: Map::new(),
            });
            out.created.push(id);
        }
        Command::RemoveTranscript { transcript_id } => {
            let i = p.transcripts.iter().position(|t| &t.id == transcript_id).ok_or_else(|| nf("transcript", transcript_id))?;
            p.transcripts.remove(i);
        }
        Command::SetClipTransform { timeline_id, clip_id, transform } => {
            if let Some(t) = transform {
                if !(t.scale > 0.0) || !(0.0..=1.0).contains(&t.opacity) {
                    return Err(CommandError::Invalid(tr!("scale は正、opacity は 0〜1 にしてください").into()));
                }
                if !(0.0..=100.0).contains(&t.aspect_x) || !(0.0..=100.0).contains(&t.aspect_y) {
                    return Err(CommandError::Invalid(tr!("aspect_x・aspect_y (表示比率) は 0〜100 にしてください").into()));
                }
            }
            let c = clip_mut(p, timeline_id, clip_id)?;
            c.transform = transform.clone();
            // 元に戻す（None）ときは、位置・拡大・回転・不透明度のキーフレームも外す
            if transform.is_none() {
                c.keyframes.retain(|k, _| !k.is_transform());
            }
            // 文字は拡大を大きさに繰り入れる（ぼやけないように）。表示比率は 100% まで（超えた分は大きさに繰り入れる）
            c.fold_text_scale();
            c.fold_text_aspect();
            // 手で変えた値が新しい元の値（配置の自動調整）
            c.layout_base = None;
        }
        Command::SetClipStabilize { timeline_id, clip_id, stabilize } => {
            if let Some(st) = stabilize {
                if !(0.05..=30.0).contains(&st.smooth_secs) || st.zoom.is_some_and(|z| !(1.0..=3.0).contains(&z)) || !(0.0..=100.0).contains(&st.strength) {
                    return Err(CommandError::Invalid(tr!("smooth_secs は 0.05〜30 秒、zoom は 1〜3、strength は 0〜100 にしてください").into()));
                }
            }
            let c = clip_mut(p, timeline_id, clip_id)?;
            c.stabilize = *stabilize;
            // 手ブレ補正を外したら、強さのキーフレームも外す
            if stabilize.is_none() {
                c.keyframes.remove(&crate::keyframe::Param::StabStrength);
            }
        }
        Command::SetClipVr { timeline_id, clip_id, vr } => {
            if let Some(n) = vr.and_then(|v| v.invalid()) {
                return Err(bad_vr(n));
            }
            let s = p.sequence(timeline_id).ok_or_else(|| nf("timeline", timeline_id))?;
            let (ti, ci) = s.find_clip(clip_id).ok_or_else(|| nf("clip", clip_id))?;
            let text = matches!(s.tracks[ti].clips[ci].source, ClipSource::Text { .. } | ClipSource::Animation { .. });
            if s.tracks[ti].kind != TrackKind::Video || (text && vr.is_some_and(|v| v.kind.is_vr())) {
                return Err(CommandError::Invalid(tr!("VR の切り出しは映像のクリップにだけ使えます").into()));
            }
            // 拡大 100% の大きさが、素材の大きさ ⇔ タイムラインの大きさと変わる分
            let k = s.tracks[ti].clips[ci].picture_size(p).map_or(1.0, |(w, h)| crate::native_ratio(w, h, s.settings.width, s.settings.height));
            let c = clip_mut(p, timeline_id, clip_id)?;
            let cut = vr.is_some_and(|v| v.kind.is_vr());
            if c.reframed() != cut {
                c.rescale_picture(if cut { k } else { 1.0 / k }, cut);
                c.layout_base = None;
            }
            c.vr = *vr;
            if vr.is_none() {
                c.keyframes.retain(|k, _| !k.is_vr());
            }
        }
        Command::SetClipChromaKey { timeline_id, clip_id, key } => {
            if let Some(k) = key {
                if let Some(n) = k.invalid() {
                    return Err(CommandError::Invalid(if n == "color" {
                        tf!("クロマキーの色 {:?} が読めません (#RRGGBB で指定してください)", k.color)
                    } else {
                        tf!("クロマキーの {n} が範囲の外です (0〜100)")
                    }));
                }
            }
            let s = p.sequence(timeline_id).ok_or_else(|| nf("timeline", timeline_id))?;
            let (ti, ci) = s.find_clip(clip_id).ok_or_else(|| nf("clip", clip_id))?;
            if let Some(k) = key {
                if s.tracks[ti].kind != TrackKind::Video {
                    return Err(CommandError::Invalid(tr!("クロマキーは映像のクリップにだけ付けられます").into()));
                }
                // スピル除去は色を変えるので、色拡張がオンのときだけ。オフのタイムラインにすでに付いている値は、変えなければそのまま
                let cur = s.tracks[ti].clips[ci].chroma_key.as_ref().map(|k| k.spill).unwrap_or(0.0);
                if k.spill > 0.0 && k.spill != cur && !s.settings.color_extended {
                    return Err(CommandError::Invalid(tr!("スピル除去は色を変えるので、タイムライン設定で「色拡張」をオンにしてください").into()));
                }
            }
            let c = clip_mut(p, timeline_id, clip_id)?;
            c.chroma_key = key.clone();
            // クロマキーを外したら、クロマキーのキーフレームも外す
            if key.is_none() {
                c.keyframes.retain(|k, _| !k.is_key());
            }
        }
        Command::SetClipColor { timeline_id, clip_id, color } => {
            if let Some(c) = color {
                if let Some(e) = c.invalid() {
                    return Err(CommandError::Invalid(e));
                }
            }
            let s = p.sequence(timeline_id).ok_or_else(|| nf("timeline", timeline_id))?;
            let (ti, ci) = s.find_clip(clip_id).ok_or_else(|| nf("clip", clip_id))?;
            if let Some(c) = color {
                // LUT を新しく指定したときは読めるか確かめる（前と同じファイルなら確かめない。開いたプロジェクトの LUT がない PC でも、ほかの値は変えられるように）
                let old = s.tracks[ti].clips[ci].color.as_ref();
                let before = old.and_then(|c| c.lut.as_ref()).map(|l| l.path.as_str());
                if let Some(l) = c.lut.as_ref().filter(|l| Some(l.path.as_str()) != before) {
                    crate::color::load_lut(std::path::Path::new(&l.path)).map_err(CommandError::Invalid)?;
                }
                // キーフレームの LUT のファイルも、新しく指定したものは読めるか確かめる
                for f in c.lut_keys.iter().filter(|f| !f.is_empty() && !old.is_some_and(|o| o.lut_keys.contains(f))) {
                    crate::color::load_lut(std::path::Path::new(f)).map_err(CommandError::Invalid)?;
                }
                // 形の値のキーフレームが指す形が並びにあるか
                let clip = &s.tracks[ti].clips[ci];
                for (p, n) in [(crate::keyframe::Param::Curves, c.curve_keys.len()), (crate::keyframe::Param::LutFile, c.lut_keys.len())] {
                    if clip.keyframes.get(&p).is_some_and(|k| k.iter().any(|k| k.value as usize >= n)) {
                        return Err(CommandError::Invalid(tf!("{} のキーフレームが指す形がありません (curve_keys / lut_keys の数が足りません)", p.label())));
                    }
                }
                if s.tracks[ti].kind != TrackKind::Video {
                    return Err(CommandError::Invalid(tr!("色補正は映像のクリップにだけ付けられます").into()));
                }
                if !s.settings.color_extended {
                    return Err(CommandError::Invalid(tr!("色補正を使うには、タイムライン設定で「色拡張」をオンにしてください").into()));
                }
            }
            let c = clip_mut(p, timeline_id, clip_id)?;
            // キーフレームの間の途中（`color_at` が入れるもの）は持たない
            c.color = color.clone().map(|mut x| {
                x.anim = None;
                x
            });
            // 色補正を外したら、色補正のキーフレームも外す
            if color.is_none() {
                c.keyframes.retain(|k, _| !k.is_color());
            }
        }
        Command::SetClipKeyframes { timeline_id, clip_id, param, keyframes } => {
            use crate::keyframe::Param;
            let mut keys = keyframes.clone();
            crate::keyframe::normalize(&mut keys);
            let (lo, hi) = param.range();
            if let Some(k) = keys.iter().find(|k| !(k.value >= lo && k.value <= hi)) {
                return Err(CommandError::Invalid(tf!("{} の値 {} が範囲の外です ({lo}〜{hi})", param.label(), k.value)));
            }
            if keys.iter().any(|k| k.handles.is_some_and(|h| h.iter().any(|v| !v.is_finite()) || !(0.0..=1.0).contains(&h[0]) || !(0.0..=1.0).contains(&h[2]))) {
                return Err(CommandError::Invalid(tr!("ベジェのハンドルの x は 0〜1 にしてください").into()));
            }
            if param.is_rgba() {
                for k in keys.iter_mut() {
                    k.value = k.value.round();
                }
            }
            if param.is_shape() && keys.iter().any(|k| k.value != k.value.round()) {
                return Err(CommandError::Invalid(tf!("{} の値は形の番号 (0 から。-1 で今の形を写す) にしてください", param.label())));
            }
            let s = p.sequence(timeline_id).ok_or_else(|| nf("timeline", timeline_id))?;
            if !keys.is_empty() {
                if !s.settings.edit_extended {
                    return Err(CommandError::Invalid(tr!("キーフレームを使うには、タイムライン設定で「編集拡張」をオンにしてください").into()));
                }
                param_allowed(s, clip_id, *param)?;
            }
            let c = clip_mut(p, timeline_id, clip_id)?;
            if param.is_shape() {
                // 形の値: 番号を形の並びに合わせて整える（新しい形を写す・同じ形を指すものを分ける・使わない形を消す）
                if keys.is_empty() {
                    c.remove_shape_keys(*param);
                } else {
                    let mut nc = c.clone();
                    let before = nc.keyframes.get(param).cloned().unwrap_or_default();
                    nc.color.get_or_insert_with(ColorCorrection::default);
                    nc.keyframes.insert(*param, keys);
                    nc.normalize_shape_keys(*param, &before).map_err(CommandError::Invalid)?;
                    *c = nc;
                }
            } else if keys.is_empty() {
                // 外すときは、外す前の頭の値を固定の値として残す（急に値が変わらないように）
                if let Some(first) = c.keyframes.get(param).and_then(|k| k.first()).copied() {
                    // 下線は大きさのキーフレームに合わせて描いている（`Clip::text_look_at`）ので、残す大きさでの太さ・距離にする
                    if let (Param::TextSize, ClipSource::Text { style, .. }) = (param, &mut c.source) {
                        style.scale_underline(param.limit(first.value) / style.size.max(0.1));
                    }
                    c.keyframes.remove(param);
                    c.set_static(*param, param.limit(first.value));
                    // 手で変えた値なので、配置の自動調整の前の値は捨てる（次の調整で、前の値に戻さないように）
                    if param.is_transform() || param.is_text() {
                        c.layout_base = None;
                    }
                }
            } else {
                if param.is_color() && c.color.is_none() {
                    c.color = Some(ColorCorrection::default());
                }
                // パンの値にキーフレームを打つときは、パンを付ける（素材を 1 本にまとめて置く）
                if param.is_pan() {
                    c.pan.get_or_insert_with(Default::default);
                }
                // シャドウの値にキーフレームを打つときは、シャドウを付ける
                if Param::SHADOW.contains(param) {
                    if let ClipSource::Text { style, .. } = &mut c.source {
                        style.shadow.get_or_insert_with(Default::default);
                    }
                }
                c.keyframes.insert(*param, keys);
                // 文字の表示比率は 100% まで（超えた分は大きさに繰り入れる）
                if matches!(param, Param::AspectX | Param::AspectY) {
                    c.fold_text_aspect();
                }
            }
        }
        Command::PatchClipKeyframes { timeline_id, clip_id, param, interp, handles, from, to } => {
            check_patch(interp, handles)?;
            let c = clip_mut(p, timeline_id, clip_id)?;
            let keys = c.keyframes.get_mut(param).filter(|k| !k.is_empty()).ok_or_else(|| CommandError::Invalid(tf!("{} にキーフレームがありません", param.label())))?;
            if patch_segments(keys, *interp, *handles, *from, *to, |k, v1| k.handles_for_param(*param, v1)) == 0 {
                return Err(CommandError::Invalid(tf!("{} のその範囲に、次のキーフレームまでの区間がありません", param.label())));
            }
            // ベジェの山で表示比率が 100% を超える文字は、超えた分を大きさに繰り入れる
            if matches!(param, crate::keyframe::Param::AspectX | crate::keyframe::Param::AspectY) {
                c.fold_text_aspect();
            }
        }
        Command::SetPluginKeyframes { timeline_id, clip_id, track_id, whole_timeline, audio, index, key, keyframes } => {
            let mut keys = keyframes.clone();
            crate::keyframe::normalize(&mut keys);
            if keys.iter().any(|k| !k.value.is_finite()) {
                return Err(CommandError::Invalid(tf!("{key} の値が数ではありません")));
            }
            if keys.iter().any(|k| k.handles.is_some_and(|h| h.iter().any(|v| !v.is_finite()) || !(0.0..=1.0).contains(&h[0]) || !(0.0..=1.0).contains(&h[2]))) {
                return Err(CommandError::Invalid(tr!("ベジェのハンドルの x は 0〜1 にしてください").into()));
            }
            let ext = p.sequence(timeline_id).ok_or_else(|| nf("timeline", timeline_id))?.settings.edit_extended;
            if !keys.is_empty() && !ext {
                return Err(CommandError::Invalid(tr!("キーフレームを使うには、タイムライン設定で「編集拡張」をオンにしてください").into()));
            }
            let e = plugin_mut(p, timeline_id, clip_id.as_deref(), track_id.as_deref(), *whole_timeline, *audio, *index)?;
            if keys.is_empty() {
                // 外すときは、外す前の頭の値を固定の値として残す
                if let Some(first) = e.keyframes.remove(key).and_then(|k| k.first().copied()) {
                    e.params.insert(key.clone(), first.value);
                }
            } else {
                e.keyframes.insert(key.clone(), keys);
            }
        }
        Command::PatchPluginKeyframes { timeline_id, clip_id, track_id, whole_timeline, audio, index, key, interp, handles, from, to } => {
            check_patch(interp, handles)?;
            let e = plugin_mut(p, timeline_id, clip_id.as_deref(), track_id.as_deref(), *whole_timeline, *audio, *index)?;
            let keys = e.keyframes.get_mut(key).filter(|k| !k.is_empty()).ok_or_else(|| CommandError::Invalid(tf!("{key} にキーフレームがありません")))?;
            if patch_segments(keys, *interp, *handles, *from, *to, |k, v1| k.handles_for(v1)) == 0 {
                return Err(CommandError::Invalid(tf!("{key} のその範囲に、次のキーフレームまでの区間がありません")));
            }
        }
        Command::SetClipValues { timeline_id, clip_id, at, values } => {
            for (param, v) in values {
                let (lo, hi) = param.range();
                if !(*v >= lo && *v <= hi) {
                    return Err(CommandError::Invalid(tf!("{} の値 {v} が範囲の外です ({lo}〜{hi})", param.label())));
                }
            }
            let s = p.sequence(timeline_id).ok_or_else(|| nf("timeline", timeline_id))?;
            for (param, _) in values {
                param_allowed(s, clip_id, *param)?;
            }
            let c = clip_mut(p, timeline_id, clip_id)?;
            let local = c.local_time(*at);
            let mut touched_tf = false;
            for (param, v) in values {
                if c.is_animated(*param) {
                    if let Some(keys) = c.keyframes.get_mut(param) {
                        crate::keyframe::upsert(keys, local, *v);
                    }
                } else {
                    c.set_static(*param, *v);
                    touched_tf |= param.is_transform();
                    if param.is_text() {
                        c.layout_base = None;
                    }
                }
            }
            if touched_tf {
                c.fold_text_scale();
                c.layout_base = None;
            }
            // 文字の表示比率は 100% まで（キーフレームに置いた値も。超えた分は大きさに繰り入れる）
            c.fold_text_aspect();
        }
        Command::SetClipTransition { timeline_id, clip_id, edge, audio, transition } => {
            if let Some(tr) = transition {
                if tr.duration <= Rational::ZERO {
                    return Err(CommandError::Invalid(tr!("トランジションの長さは正にしてください").into()));
                }
                if tr.kind.is_video() == *audio {
                    return Err(CommandError::Invalid(if *audio {
                        tr!("音声のトランジションは constant_power / constant_gain です").into()
                    } else {
                        tr!("映像のトランジションは cross_dissolve / dip_to_black / glass_shatter などです").into()
                    }));
                }
                if let TransitionKind::Animation(id) = tr.kind {
                    let a = p.animation(id.as_str()).ok_or_else(|| nf("animation", id.as_str()))?;
                    if a.kind != crate::animation::AnimationKind::Transition {
                        return Err(CommandError::Invalid(tf!("アニメーション「{}」は、トランジションではありません", a.name)));
                    }
                    if p.sequence(timeline_id).is_some_and(|s| s.settings.vr.is_vr()) {
                        return Err(CommandError::Invalid(tr!("自作のトランジションは、VR のタイムラインでは使えません").into()));
                    }
                }
                if tr.kind.changes_color() && !p.sequence(timeline_id).is_some_and(|s| s.settings.color_extended) {
                    return Err(CommandError::Invalid(tf!("「{}」は色を変えるトランジションなので、タイムライン設定で「色拡張」をオンにしてください", tr.kind.label())));
                }
            }
            // 後ろにクリップが接している所の末尾 (out) は使われない (合成は切れ目では次のクリップの頭を使う) ので、
            // GUI の place_transition と同じく、次のクリップの頭 (in) にする。外すとき (None) は書いたとおりの所を外す
            // (使われずに残った out を消せるように。GUI の「トランジションをすべて外す」が隣のクリップの頭を消さないように)
            let mut clip_id = clip_id.clone();
            let mut edge = *edge;
            if let Some(s) = p.sequence(timeline_id) {
                if let Some((ti, ci)) = s.find_clip(&clip_id) {
                    let t = &s.tracks[ti];
                    let mut ci = ci;
                    if edge == TransitionEdge::Out && transition.is_some() {
                        if let Some(n) = t.clips.get(ci + 1).filter(|n| n.start == t.clips[ci].end()) {
                            clip_id = n.id.clone();
                            edge = TransitionEdge::In;
                            ci += 1;
                        }
                    }
                    if let Some(tr) = transition {
                        if tr.duration > transition_limit(t, ci, edge == TransitionEdge::In) {
                            return Err(CommandError::Invalid(tr!("トランジションがクリップ (切れ目では前後の短い方のクリップ) より長くなっています").into()));
                        }
                    }
                }
            }
            let c = clip_mut(p, timeline_id, &clip_id)?;
            let slot = match (edge, audio) {
                (TransitionEdge::In, false) => &mut c.transition_in,
                (TransitionEdge::Out, false) => &mut c.transition_out,
                (TransitionEdge::In, true) => &mut c.audio_transition_in,
                (TransitionEdge::Out, true) => &mut c.audio_transition_out,
            };
            *slot = *transition;
        }
        Command::SetClipText { timeline_id, clip_id, text, style } => {
            let c = clip_mut(p, timeline_id, clip_id)?;
            match &mut c.source {
                ClipSource::Text { text: t, style: s } => {
                    if let Some(x) = text {
                        // 文字だけを変えるときは、要素の範囲を新しい文字に合わせてずらす
                        if style.is_none() {
                            s.parts = crate::text_parts::follow(&s.parts, t, x);
                        }
                        *t = x.clone();
                    }
                    if let Some(x) = style {
                        *s = x.clone();
                        c.layout_base = None;
                        // シャドウを外したら、シャドウのキーフレームも外す
                        if x.shadow.is_none() {
                            c.keyframes.retain(|k, _| !crate::keyframe::Param::SHADOW.contains(k));
                        }
                    }
                    crate::text_parts::normalize(&mut s.parts, t.chars().count());
                    // なくした要素・グラデーションのキーフレームも外す
                    c.keyframes.retain(|k, _| k.in_style(s));
                }
                _ => return Err(CommandError::Invalid(tf!("{clip_id} は文字クリップではありません"))),
            }
        }
        Command::TrimClip { timeline_id, clip_id, start, source_in, duration } => {
            let s = seq_mut(p, timeline_id)?;
            let cuts = cut_transitions(s);
            let (ti, ci) = s.find_clip(clip_id).ok_or_else(|| nf("clip", clip_id))?;
            let t = &mut s.tracks[ti];
            let c = &t.clips[ci];
            let (ns, ni, nd) = (start.unwrap_or(c.start), source_in.unwrap_or(c.source_in), duration.unwrap_or(c.duration));
            if nd <= Rational::ZERO || ni.is_negative() || ns.is_negative() {
                return Err(CommandError::Invalid(tr!("長さは正、開始位置は 0 以上にしてください").into()));
            }
            let end = ns + nd;
            if t.clips.iter().enumerate().any(|(k, o)| k != ci && o.start < end && ns < o.end()) {
                return Err(CommandError::Invalid(tr!("隣のクリップと重なります").into()));
            }
            set_range(&mut t.clips[ci], ns, ni, nd);
            t.sort_clips();
            drop_broken_cuts(s, &cuts);
        }
        Command::TrimClips { timeline_id, trims } => {
            let s = seq_mut(p, timeline_id)?;
            let cuts = cut_transitions(s);
            let mut touched = Vec::new();
            for tr in trims {
                let (ti, ci) = s.find_clip(&tr.clip_id).ok_or_else(|| nf("clip", &tr.clip_id))?;
                let c = &mut s.tracks[ti].clips[ci];
                let (ns, ni, nd) = (tr.start.unwrap_or(c.start), tr.source_in.unwrap_or(c.source_in), tr.duration.unwrap_or(c.duration));
                if nd <= Rational::ZERO || ni.is_negative() || ns.is_negative() {
                    return Err(CommandError::Invalid(tr!("長さは正、開始位置は 0 以上にしてください").into()));
                }
                set_range(c, ns, ni, nd);
                if !touched.contains(&ti) {
                    touched.push(ti);
                }
            }
            for ti in touched {
                let t = &mut s.tracks[ti];
                t.sort_clips();
                if t.clips.windows(2).any(|w| w[1].start < w[0].end()) {
                    return Err(CommandError::Invalid(tr!("隣のクリップと重なります").into()));
                }
            }
            drop_broken_cuts(s, &cuts);
        }
        Command::SetTrackLock { timeline_id, track_id, locked } => {
            let s = seq_mut(p, timeline_id)?;
            let t = s.tracks.iter_mut().find(|t| &t.id == track_id).ok_or_else(|| nf("track", track_id))?;
            t.locked = *locked;
        }
        Command::RippleDelete { timeline_id, clip_ids } => {
            // 消すクリップの時間の範囲（重なり・接するものはまとめる）
            let s = p.sequence(timeline_id).ok_or_else(|| nf("timeline", timeline_id))?;
            let mut spans: Vec<(Rational, Rational)> = Vec::new();
            for id in clip_ids {
                let (ti, ci) = s.find_clip(id).ok_or_else(|| nf("clip", id))?;
                let c = &s.tracks[ti].clips[ci];
                spans.push((c.start, c.end()));
            }
            spans.sort();
            let mut merged: Vec<(Rational, Rational)> = Vec::new();
            for (a, b) in spans {
                match merged.last_mut() {
                    Some(m) if a <= m.1 => m.1 = m.1.max(b),
                    _ => merged.push((a, b)),
                }
            }
            for id in clip_ids {
                apply_cmd(p, &Command::DeleteClip { timeline_id: timeline_id.clone(), clip_id: id.clone() })?;
            }
            // 後ろの範囲から詰める（前の範囲の位置は変わらない）。少しも詰められなければ断る（消すだけなら DeleteClip）
            let mut closed = Rational::ZERO;
            // 後ろに動かすものがなければ (最後のクリップ・後ろがロックしたトラックだけ)、詰める所はないので消すだけ
            let last = merged.last().map_or(Rational::ZERO, |m| m.1);
            let first = merged.first().map_or(last, |m| m.1);
            let later = |p: &Project| p.sequence(timeline_id).is_some_and(|s| s.tracks.iter().filter(|t| !t.locked).flat_map(|t| &t.clips).any(|c| c.start >= first) || s.markers.iter().any(|m| m.time >= first));
            let any_later = later(p);
            for (a, b) in merged.into_iter().rev() {
                closed = closed + close_span(p, timeline_id, a, b)?;
            }
            if closed == Rational::ZERO && any_later {
                return Err(CommandError::Invalid(tr!("ほかのトラックのクリップがこの時間にかかっているので詰められません (動かさないトラックはロックしてください)").into()));
            }
        }
        Command::CutRanges { timeline_id, ranges } => {
            let mut spans: Vec<(Rational, Rational)> = ranges.iter().copied().filter(|(a, b)| a < b).collect();
            spans.sort();
            let mut merged: Vec<(Rational, Rational)> = Vec::new();
            for (a, b) in spans {
                match merged.last_mut() {
                    Some(m) if a <= m.1 => m.1 = m.1.max(b),
                    _ => merged.push((a.max(Rational::ZERO), b)),
                }
            }
            if merged.is_empty() {
                return Err(CommandError::Invalid(tr!("切る範囲がありません").into()));
            }
            // 後ろの範囲から切る（前の範囲の位置は変わらない）
            for (a, b) in merged.into_iter().rev() {
                // 境で分割する（ロックしていないトラックの、境をまたぐクリップ）
                for at in [b, a] {
                    let s = p.sequence(timeline_id).ok_or_else(|| nf("timeline", timeline_id))?;
                    let cross: Vec<String> = s.tracks.iter().filter(|t| !t.locked).flat_map(|t| t.clips.iter()).filter(|c| c.start < at && at < c.end()).map(|c| c.id.clone()).collect();
                    for id in cross {
                        let new_id = p.alloc_id("c");
                        let s = seq_mut(p, timeline_id)?;
                        let (ti, ci) = s.find_clip(&id).ok_or_else(|| nf("clip", &id))?;
                        split_in(s, ti, ci, at, new_id)?;
                    }
                }
                // 中のクリップを消し、中のマーカーを頭へ寄せてから詰める
                let s = seq_mut(p, timeline_id)?;
                for t in s.tracks.iter_mut().filter(|t| !t.locked) {
                    t.clips.retain(|c| !(c.start >= a && c.end() <= b));
                }
                for m in s.markers.iter_mut().filter(|m| m.time > a && m.time < b) {
                    m.time = a;
                }
                close_span(p, timeline_id, a, b)?;
            }
        }
        Command::CloseGap { timeline_id, track_id, at } => {
            let s = p.sequence(timeline_id).ok_or_else(|| nf("timeline", timeline_id))?;
            let t = s.tracks.iter().find(|t| &t.id == track_id).ok_or_else(|| nf("track", track_id))?;
            if t.clips.iter().any(|c| c.start <= *at && *at < c.end()) {
                return Err(CommandError::Invalid(tr!("ここはクリップの上で、隙間ではありません").into()));
            }
            let a = t.clips.iter().map(|c| c.end()).filter(|e| *e <= *at).max().unwrap_or(Rational::ZERO);
            let b = t.clips.iter().map(|c| c.start).filter(|x| *x > *at).min().ok_or_else(|| CommandError::Invalid(tr!("後ろにクリップがないので、詰める隙間がありません").into()))?;
            if close_span(p, timeline_id, a, b)? == Rational::ZERO {
                return Err(CommandError::Invalid(tr!("ほかのトラックのクリップがこの時間にかかっているので詰められません (動かさないトラックはロックしてください)").into()));
            }
        }
        Command::SetTrack { timeline_id, track_id, name, muted, gain_db } => {
            let s = seq_mut(p, timeline_id)?;
            let t = s.tracks.iter_mut().find(|t| &t.id == track_id).ok_or_else(|| nf("track", track_id))?;
            if let Some(x) = name {
                t.name = x.clone();
            }
            if let Some(x) = muted {
                t.muted = *x;
            }
            if let Some(x) = gain_db {
                check_track_gain(*x)?;
                t.gain_db = *x;
            }
        }
        Command::SetTrackMatte { timeline_id, track_id, matte } => {
            let s = seq_mut(p, timeline_id)?;
            if let Some(m) = matte {
                if &m.track_id == track_id {
                    return Err(CommandError::Invalid(tr!("自分自身をマットにはできません").into()));
                }
                let mt = s.track(&m.track_id).ok_or_else(|| nf("track", &m.track_id))?;
                if mt.kind != TrackKind::Video {
                    return Err(CommandError::Invalid(tr!("マットには映像トラックを指定してください").into()));
                }
            }
            let t = s.tracks.iter_mut().find(|t| &t.id == track_id).ok_or_else(|| nf("track", track_id))?;
            if t.kind != TrackKind::Video {
                return Err(CommandError::Invalid(tr!("トラックマットは映像トラックに設定します").into()));
            }
            t.matte = matte.clone();
        }
        Command::SetClipPlugins { timeline_id, clip_id, audio, effects } => {
            if effects.iter().any(|e| e.id.split_once(':').is_none_or(|(f, i)| f.is_empty() || i.is_empty())) {
                return Err(CommandError::Invalid(tr!("プラグインの ID は「形式:ID」の形にしてください").into()));
            }
            let s = seq_mut(p, timeline_id)?;
            let (ti, ci) = s.find_clip(clip_id).ok_or_else(|| nf("clip", clip_id))?;
            let video = s.tracks[ti].kind != TrackKind::Audio;
            if *audio == video && !effects.is_empty() {
                return Err(CommandError::Invalid(if *audio { tr!("音声のエフェクトは音声トラックのクリップに付けます").into() } else { tr!("映像のエフェクトは映像トラックのクリップに付けます").into() }));
            }
            // 映像のプラグインは素材のクリップだけ (合成は文字・グループ・マルチカメラのクリップの video_plugins を使わない。GUI も素材のクリップにだけ出す)
            if !*audio && !effects.is_empty() && !matches!(s.tracks[ti].clips[ci].source, ClipSource::Media { .. }) {
                return Err(CommandError::Invalid(tr!("映像のプラグインのエフェクトは素材のクリップにだけ付けられます (文字・グループ・マルチカメラのクリップには掛かりません)").into()));
            }
            // 映像の外部プラグインは色を変えうるので、色拡張がオンのときだけ新しく付けられる。オフのタイムラインにすでに付いているもの
            // (同じ ID) はそのまま (色拡張がオフでも 32-bit float で効く。`Project::color_extended`)
            if !*audio && !s.settings.color_extended {
                let before = &s.tracks[ti].clips[ci].video_plugins;
                if let Some(e) = effects.iter().find(|e| !before.iter().any(|b| b.id == e.id)) {
                    return Err(CommandError::Invalid(tf!("映像の外部プラグイン ({}) を使うには、タイムライン設定で「色拡張」をオンにしてください", e.id)));
                }
            }
            let c = &mut s.tracks[ti].clips[ci];
            if !s.settings.edit_extended {
                new_plugin_keyframes_ok(if *audio { &c.audio_plugins } else { &c.video_plugins }, effects)?;
            }
            let c = &mut s.tracks[ti].clips[ci];
            let list = if *audio { &mut c.audio_plugins } else { &mut c.video_plugins };
            let mut effects = effects.clone();
            crate::plugin::keep_uids(list, &mut effects);
            *list = effects;
        }
        Command::SetClipEffects { timeline_id, clip_id, effects } => {
            let mut list = effects.clone();
            // もとから付いているエフェクトの、変えていない値は確かめない (新しい版で足した値・広げた範囲の値が入っていることがある)
            let had: Vec<crate::effects::VideoEffect> = p.sequence(timeline_id).and_then(|s| s.find_clip(clip_id).map(|(t, c)| s.tracks[t].clips[c].effects.clone())).unwrap_or_default();
            for e in &list {
                let mut changed = e.clone();
                if let Some(o) = had.iter().find(|o| o.id == e.id && o.kind == e.kind) {
                    changed.values.retain(|n, v| o.values.get(n) != Some(v));
                }
                if let Some(n) = changed.invalid() {
                    let v = e.values.get(&n).copied().unwrap_or(0.0);
                    return Err(CommandError::Invalid(match crate::effects::key_spec(&n) {
                        Some(k) if e.kind.value_names().any(|x| x == n) => tf!("{} の {} の値 {v} が範囲の外です ({}〜{})", e.kind.label(), lemonteavideo_i18n::tr(k.label), k.lo, k.hi),
                        _ => tf!("{} に値 {n} はありません", e.kind.label()),
                    }));
                }
            }
            for id in list.iter().flat_map(|e| e.own).flatten() {
                let a = p.animation(id.as_str()).ok_or_else(|| nf("animation", id.as_str()))?;
                if !a.kind.is_text() {
                    return Err(CommandError::Invalid(tf!("アニメーション「{}」は、文字の出し方・消し方ではありません", a.name)));
                }
            }
            // id を付け直す（0・重なり・大きすぎるもの）
            let mut next = list.iter().map(|e| e.id).filter(|i| *i < 65536).max().unwrap_or(0) + 1;
            let mut seen = std::collections::HashSet::new();
            for e in list.iter_mut() {
                if e.id == 0 || e.id >= 65536 || !seen.insert(e.id) {
                    if next >= 65536 {
                        return Err(CommandError::Invalid(tr!("エフェクトの id は 65535 までです").into()));
                    }
                    e.id = next;
                    next += 1;
                    seen.insert(e.id);
                }
            }
            let s = seq_mut(p, timeline_id)?;
            let (ti, ci) = s.find_clip(clip_id).ok_or_else(|| nf("clip", clip_id))?;
            if !list.is_empty() && s.tracks[ti].kind != TrackKind::Video {
                return Err(CommandError::Invalid(tr!("映像のエフェクトは映像のクリップにだけ付けられます").into()));
            }
            let c = &mut s.tracks[ti].clips[ci];
            if let Some(e) = list.iter().find(|e| e.kind.is_text()) {
                if !matches!(c.source, ClipSource::Text { .. }) {
                    return Err(CommandError::Invalid(tf!("{} は文字のクリップにだけ付けられます", e.kind.label())));
                }
            }
            // 色を変えるエフェクトは、色拡張がオンのときだけ新しく付けられる。オフのタイムラインにすでに付いているもの (同じ id・種類) は
            // そのまま (色拡張がオフでも 32-bit float で効く。`Project::color_extended`)
            if !s.settings.color_extended {
                if let Some(e) = list.iter().find(|e| e.kind.changes_color() && !c.effects.iter().any(|b| b.id == e.id && b.kind == e.kind)) {
                    return Err(CommandError::Invalid(tf!("{} は色を変えるので、タイムライン設定で「色拡張」をオンにしてください", e.kind.label())));
                }
            }
            // 外したエフェクト・種類を変えたエフェクトのキーフレームを外す
            let keep: Vec<(u32, crate::effects::EffectKind)> = list.iter().map(|e| (e.id, e.kind)).collect();
            let before: Vec<(u32, crate::effects::EffectKind)> = c.effects.iter().map(|e| (e.id, e.kind)).collect();
            c.keyframes.retain(|k, _| match k.fx() {
                Some((id, spec)) => keep.iter().any(|(i, kind)| *i == id as u32 && before.contains(&(*i, *kind)) && kind.value_names().any(|n| n == spec.name)),
                None => true,
            });
            c.effects = list;
        }
        Command::SetClipBlend { timeline_id, clip_id, blend } => {
            let s = seq_mut(p, timeline_id)?;
            let (ti, ci) = s.find_clip(clip_id).ok_or_else(|| nf("clip", clip_id))?;
            if !blend.is_normal() && s.tracks[ti].kind != TrackKind::Video {
                return Err(CommandError::Invalid(tr!("合成モードは映像のクリップにだけ使えます").into()));
            }
            s.tracks[ti].clips[ci].blend = *blend;
        }
        Command::SetTrackPlugins { timeline_id, track_id, effects } => {
            let s = seq_mut(p, timeline_id)?;
            let t = s.tracks.iter_mut().find(|t| t.id == *track_id).ok_or_else(|| nf("track", track_id))?;
            if t.kind != TrackKind::Audio && !effects.is_empty() {
                return Err(CommandError::Invalid(tr!("トラックのエフェクトは音声トラックに付けます").into()));
            }
            if !s.settings.edit_extended {
                let t = s.tracks.iter().find(|t| t.id == *track_id).unwrap();
                new_plugin_keyframes_ok(&t.audio_plugins, effects)?;
            }
            let t = s.tracks.iter_mut().find(|t| t.id == *track_id).unwrap();
            let mut effects = effects.clone();
            crate::plugin::keep_uids(&t.audio_plugins, &mut effects);
            t.audio_plugins = effects;
        }
        Command::SetTimelinePlugins { timeline_id, effects } => {
            let settings = SequenceSettings { audio_plugins: effects.clone(), ..seq_mut(p, timeline_id)?.settings.clone() };
            set_timeline_settings(p, timeline_id, &settings, None)?;
        }
        Command::SetClipLoudness { timeline_id, clip_id, target } => {
            if target.is_some_and(|t| !(-70.0..=0.0).contains(&t.integrated_lufs)) {
                return Err(CommandError::Invalid(tr!("目標は -70〜0 LUFS にしてください").into()));
            }
            let s = seq_mut(p, timeline_id)?;
            let (ti, ci) = s.find_clip(clip_id).ok_or_else(|| nf("clip", clip_id))?;
            if s.tracks[ti].kind != TrackKind::Audio {
                return Err(CommandError::Invalid(tr!("ラウドネスを揃える設定は音声トラックのクリップにします").into()));
            }
            let had = s.has_clip_loudness();
            s.tracks[ti].clips[ci].loudness = *target;
            // 書き出しのピークは、ラウドネスを揃えたクリップがあるときだけ抑える:
            // 最初の 1 つを設定したらオン (-1 dB)、最後の 1 つを外したらオフにする（その間に利用者が変えた設定はそのまま）
            match (had, s.has_clip_loudness()) {
                (false, true) if s.settings.loudness.peak_db.is_none() => s.settings.loudness.peak_db = Some(DEFAULT_PEAK_DB),
                (true, false) => s.settings.loudness.peak_db = None,
                _ => {}
            }
        }
        Command::EditTranscriptSegment { transcript_id, index, text, start, end, hidden } => {
            let t = p.transcripts.iter_mut().find(|t| &t.id == transcript_id).ok_or_else(|| nf("transcript", transcript_id))?;
            let s = t.segments.get_mut(*index).ok_or_else(|| nf("segment", &index.to_string()))?;
            let (ns, ne) = (start.unwrap_or(s.start), end.unwrap_or(s.end));
            if ns >= ne {
                return Err(CommandError::Invalid(tr!("行の開始が終了より後です").into()));
            }
            if let Some(x) = text {
                s.text = x.clone();
            }
            if let Some(h) = hidden {
                s.hidden = *h;
            }
            s.start = ns;
            s.end = ne;
            if start.is_some() {
                t.segments.sort_by(|a, b| a.start.cmp(&b.start));
            }
        }
    }
    Ok(out)
}

/// 貼り付けるクリップ（`Command::PasteClips`）
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct PastedClip {
    pub kind: TrackKind,
    /// 同じ種類のトラックの中の番号（0 = V1 / A1）
    pub track: usize,
    pub clip: Clip,
    /// クリップが入っていたグループのグレード（コピーしたタイムラインの `color_groups` の、`clip.color.group` のもの）。
    /// 貼り付け先に同じ id で同じ中身のグループがなければ、貼り付け先に足して付け替える（なければグループから外す）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color_group: Option<crate::color::ColorGroup>,
}

/// 貼り付けるクリップのグループのグレード（`color.group`。タイムラインごとの `color_groups` の id）を貼り付け先に合わせる:
/// 貼り付け先に同じ id・同じ中身のグループがあればそのまま。なければコピー元のグループ `def` を貼り付け先に足して付け替える
/// （同じ id の別のグループがあれば新しい id で足す）。`def` がなければグループから外す（別のグループの補正が黙って掛からないように）
fn paste_color_group(p: &mut Project, timeline_id: &str, clip: &mut Clip, def: Option<&crate::color::ColorGroup>) -> CResult<()> {
    let Some(id) = clip.color.as_ref().map(|c| c.group.clone()).filter(|g| !g.is_empty()) else { return Ok(()) };
    let dest = p.sequence(timeline_id).ok_or_else(|| nf("timeline", timeline_id))?;
    let same = |g: &crate::color::ColorGroup| def.is_none_or(|d| d.pre == g.pre && d.post == g.post);
    let new_id = match (dest.settings.color_groups.iter().find(|g| g.id == id), def.filter(|d| d.id == id)) {
        (Some(g), _) if same(g) => return Ok(()),
        // 中身が同じグループがすでにある（前に貼り付けたもの）
        (_, Some(d)) if let Some(g) = dest.settings.color_groups.iter().find(|g| g.pre == d.pre && g.post == d.post && g.name == d.name) => g.id.clone(),
        (None, Some(d)) => {
            seq_mut(p, timeline_id)?.settings.color_groups.push(d.clone());
            id.clone()
        }
        (Some(_), Some(d)) => {
            let nid = p.new_color_group_id();
            seq_mut(p, timeline_id)?.settings.color_groups.push(crate::color::ColorGroup { id: nid.clone(), ..d.clone() });
            nid
        }
        (_, None) => String::new(),
    };
    if let Some(c) = clip.color.as_mut() {
        c.group = new_id;
    }
    Ok(())
}

/// 貼り付け: 種類ごとに、何本上へずらせば重ならずに置けるか
fn paste_shift(s: &Sequence, kind: TrackKind, at: Rational, clips: &[PastedClip]) -> usize {
    let tracks: Vec<&Track> = s.tracks.iter().filter(|t| t.kind == kind).collect();
    let mine: Vec<&PastedClip> = clips.iter().filter(|c| c.kind == kind).collect();
    (0..).find(|k| {
        mine.iter().all(|c| {
            let (st, en) = (at + c.clip.start, at + c.clip.start + c.clip.duration);
            !tracks.get(c.track + k).is_some_and(|t| t.locked || t.clips.iter().any(|o| o.start < en && st < o.end()))
        })
    })
    .unwrap_or(0)
}

/// クリップの入れ替えの結果
#[derive(Debug, Clone)]
pub struct SwapPlan {
    /// (クリップ ID, 移す先のトラックの番号, 新しい開始時刻)
    pub moves: Vec<(String, usize, Rational)>,
    /// リンクしているクリップがあったが、重なるので動かさない
    pub partners_kept: bool,
}

/// 2 つのクリップ（同じ種類）の位置の入れ替えを求める。
/// - 別のトラック: トラックだけを入れ替える。A は B のトラックへ、B は A のトラックへ、置かれている時刻はそれぞれそのまま
/// - 同じトラック: 2 つの外側の範囲を保つ（前にあった方の開始位置に後ろのクリップを、後ろにあった方の終わりに前のクリップの終わりを合わせる）。
///   長さが違っても、2 つの間の隙間と外側のクリップの位置は変わらない
/// - `linked` なら、リンクしている（同じ link の）クリップも動かす: 同じトラックなら同じだけずらす（トラックはそのまま）、
///   別のトラックなら A 側と B 側のリンクしたクリップのトラックを種類ごとに入れ替える（時刻はそのまま）
///
/// ほかのクリップと重なるなら入れ替えない（Err）。リンクしているクリップだけが重なるときは、それらは動かさない（`partners_kept`）
pub fn swap_plan(s: &Sequence, clip_a: &str, clip_b: &str, linked: bool) -> CResult<SwapPlan> {
    if clip_a == clip_b {
        return Err(CommandError::Invalid(tr!("同じクリップは入れ替えられません").into()));
    }
    let (ta, ca) = s.find_clip(clip_a).ok_or_else(|| nf("clip", clip_a))?;
    let (tb, cb) = s.find_clip(clip_b).ok_or_else(|| nf("clip", clip_b))?;
    if s.tracks[ta].kind != s.tracks[tb].kind {
        return Err(CommandError::Invalid(tr!("映像と音声のクリップは入れ替えられません").into()));
    }
    let (a, b) = (&s.tracks[ta].clips[ca], &s.tracks[tb].clips[cb]);
    let (na, nb) = if ta == tb {
        if a.start < b.start {
            (b.end() - a.duration, a.start)
        } else {
            (b.start, a.end() - b.duration)
        }
    } else {
        // 別のトラック: トラックだけ入れ替え、置かれている時刻はそれぞれそのまま（マルチカメラのアングルなどで同期がずれないように）
        (a.start, b.start)
    };
    if na.is_negative() || nb.is_negative() {
        return Err(CommandError::Invalid(tr!("0 秒より前には置けません").into()));
    }
    let main = vec![(clip_a.to_string(), tb, na), (clip_b.to_string(), ta, nb)];
    // リンクしているクリップ: 同じトラックなら A・B と同じだけ動かす。
    // 別のトラックなら、A のリンクしたクリップと B のリンクしたクリップのトラックを入れ替える（時刻はそのまま）。
    // 種類（映像・音声）ごとに、トラックの順に 1 つずつ組にする。相手のない分は動かさない
    let mut partners = Vec::new();
    let linked_of = |c: &Clip| -> Vec<(usize, &Clip)> {
        let Some(l) = &c.link else { return Vec::new() };
        s.tracks
            .iter()
            .enumerate()
            .flat_map(|(ti, t)| t.clips.iter().map(move |x| (ti, x)))
            .filter(|(_, x)| x.link.as_deref() == Some(l.as_str()) && x.id != clip_a && x.id != clip_b)
            .collect()
    };
    if linked && ta != tb {
        let (pa, pb) = (linked_of(a), linked_of(b));
        for kind in [TrackKind::Video, TrackKind::Audio] {
            let ka: Vec<_> = pa.iter().filter(|(ti, _)| s.tracks[*ti].kind == kind).collect();
            let kb: Vec<_> = pb.iter().filter(|(ti, _)| s.tracks[*ti].kind == kind).collect();
            for (&&(tx, x), &&(ty, y)) in ka.iter().zip(kb.iter()) {
                if tx != ty {
                    partners.push((x.id.clone(), ty, x.start));
                    partners.push((y.id.clone(), tx, y.start));
                }
            }
        }
    }
    if linked && ta == tb {
        for (c, delta) in [(a, na - a.start), (b, nb - b.start)] {
            let Some(l) = &c.link else { continue };
            for (ti, t) in s.tracks.iter().enumerate() {
                for x in t.clips.iter().filter(|x| x.link.as_deref() == Some(l.as_str()) && x.id != clip_a && x.id != clip_b) {
                    if delta != Rational::ZERO && !partners.iter().any(|(id, _, _): &(String, usize, Rational)| *id == x.id) {
                        partners.push((x.id.clone(), ti, x.start + delta));
                    }
                }
            }
        }
    }
    // 動かした後に重ならないか
    let fits = |moves: &[(String, usize, Rational)]| -> bool {
        let mut spans: Vec<Vec<(Rational, Rational)>> = vec![Vec::new(); s.tracks.len()];
        for (ti, t) in s.tracks.iter().enumerate() {
            for c in &t.clips {
                match moves.iter().find(|m| m.0 == c.id) {
                    Some((_, dest, st)) => spans[*dest].push((*st, *st + c.duration)),
                    None => spans[ti].push((c.start, c.end())),
                }
            }
        }
        moves.iter().all(|m| !m.2.is_negative())
            && spans.iter_mut().all(|v| {
                v.sort();
                v.windows(2).all(|w| w[0].1 <= w[1].0)
            })
    };
    if !fits(&main) {
        return Err(CommandError::Invalid(tr!("入れ替えるとほかのクリップと重なるため、入れ替えません").into()));
    }
    if partners.is_empty() {
        return Ok(SwapPlan { moves: main, partners_kept: false });
    }
    // ロックしたトラックのクリップ・ロックしたトラックへは動かさない
    let locked = partners.iter().any(|(id, dest, _)| s.tracks[*dest].locked || s.find_clip(id).is_some_and(|(t, _)| s.tracks[t].locked));
    let all: Vec<_> = main.iter().cloned().chain(partners).collect();
    if !locked && fits(&all) {
        Ok(SwapPlan { moves: all, partners_kept: false })
    } else {
        Ok(SwapPlan { moves: main, partners_kept: true })
    }
}

/// 編集拡張がオフのタイムラインで、外部プラグインのエフェクトの列を `old` → `new` にしてよいか: 新しいキーフレームは断る
/// (`SetClipKeyframes` と同じ)。もとからあるキーフレーム (オフにする前に打ったもの) を残す・外すのはよい
/// `PatchClipKeyframes`・`PatchPluginKeyframes` の書いた項目を確かめる
fn check_patch(interp: &Option<crate::keyframe::Interp>, handles: &Option<[f64; 4]>) -> CResult<()> {
    if interp.is_none() && handles.is_none() {
        return Err(CommandError::Invalid(tr!("interp か handles を書いてください").into()));
    }
    if handles.is_some_and(|h| h.iter().any(|v| !v.is_finite()) || !(0.0..=1.0).contains(&h[0]) || !(0.0..=1.0).contains(&h[2])) {
        return Err(CommandError::Invalid(tr!("ベジェのハンドルの x は 0〜1 にしてください").into()));
    }
    Ok(())
}

/// 素材の中の時刻 `from`〜`to`（両端を含む）にあるキーフレームから始まる区間の補間・ハンドルを変える。変えた区間の数を返す。
/// ベジェにしてハンドルがない区間には `handles_for`（直線に沿うハンドル）を付ける
fn patch_segments(keys: &mut [crate::keyframe::Keyframe], interp: Option<crate::keyframe::Interp>, handles: Option<[f64; 4]>, from: Option<Rational>, to: Option<Rational>, handles_for: impl Fn(&crate::keyframe::Keyframe, f64) -> [f64; 4]) -> usize {
    let mut hit = 0;
    for i in 0..keys.len().saturating_sub(1) {
        let t = keys[i].time;
        if from.is_some_and(|f| t < f) || to.is_some_and(|e| t > e) {
            continue;
        }
        let next = keys[i + 1].value;
        if let Some(it) = interp {
            if it == crate::keyframe::Interp::Bezier && keys[i].handles.is_none() && handles.is_none() {
                keys[i].handles = Some(handles_for(&keys[i], next));
            }
            keys[i].interp = it;
        }
        if let Some(h) = handles {
            keys[i].handles = Some(h);
        }
        hit += 1;
    }
    hit
}

/// 外部プラグインの列の 1 つ（クリップの映像 / 音声の列か、音声トラックの列か、タイムライン全体の音声の列）
fn plugin_mut<'a>(p: &'a mut Project, timeline_id: &str, clip_id: Option<&str>, track_id: Option<&str>, whole_timeline: bool, audio: bool, index: usize) -> CResult<&'a mut crate::plugin::PluginEffect> {
    let list = match (clip_id, track_id, whole_timeline) {
        (Some(cid), None, false) => {
            let c = clip_mut(p, timeline_id, cid)?;
            if audio { &mut c.audio_plugins } else { &mut c.video_plugins }
        }
        (None, Some(tid), false) => {
            let s = seq_mut(p, timeline_id)?;
            &mut s.tracks.iter_mut().find(|t| t.id == tid).ok_or_else(|| nf("track", tid))?.audio_plugins
        }
        (None, None, true) => &mut seq_mut(p, timeline_id)?.settings.audio_plugins,
        _ => return Err(CommandError::Invalid(tr!("clip_id・track_id・whole_timeline のどれか 1 つを書いてください").into())),
    };
    let n = list.len();
    list.get_mut(index).ok_or_else(|| CommandError::Invalid(tf!("{index} 番目のプラグインはありません ({n} 個)")))
}

fn new_plugin_keyframes_ok(old: &[crate::plugin::PluginEffect], new: &[crate::plugin::PluginEffect]) -> CResult<()> {
    let had = |id: &str, key: &str, keys: &Vec<crate::keyframe::Keyframe>| old.iter().any(|e| e.id == id && e.keyframes.get(key) == Some(keys));
    if new.iter().any(|e| e.keyframes.iter().any(|(k, keys)| !keys.is_empty() && !had(&e.id, k, keys))) {
        return Err(CommandError::Invalid(tr!("キーフレームを使うには、タイムライン設定で「編集拡張」をオンにしてください").into()));
    }
    Ok(())
}

/// タイムラインの設定の、0 で割るなどで落ちる値を断る
fn check_settings(settings: &SequenceSettings) -> CResult<()> {
    if settings.width == 0 || settings.height == 0 || settings.width % 2 != 0 || settings.height % 2 != 0 {
        return Err(CommandError::Invalid(tr!("解像度は 2 以上の偶数にしてください").into()));
    }
    if settings.frame_rate <= Rational::ZERO || settings.sample_rate == 0 {
        return Err(CommandError::Invalid(tr!("フレームレートとサンプリングレートは正にしてください").into()));
    }
    let (lo, hi) = crate::vr::VrView::IPD;
    if !(lo..=hi).contains(&settings.vr_ipd) {
        return Err(CommandError::Invalid(tf!("瞳孔間距離は {lo}〜{hi} mm にしてください")));
    }
    Ok(())
}

fn check_track_gain(db: f64) -> CResult<()> {
    let (lo, hi) = crate::project::TRACK_GAIN_DB;
    if !(lo..=hi).contains(&db) {
        return Err(CommandError::Invalid(tf!("トラックの音量は {lo}〜{hi} dB にしてください")));
    }
    Ok(())
}

fn check_speed(speed: Rational) -> CResult<()> {
    if speed < SPEED_MIN || speed > SPEED_MAX {
        return Err(CommandError::Invalid(tf!("速度は {}%〜{}% にしてください", SPEED_MIN.as_f64() * 100.0, SPEED_MAX.as_f64() * 100.0)));
    }
    Ok(())
}

/// 長さ・速度の見込み（`lengths::plan`・`lengths::speed_plan`）のとおりに、クリップとトラックのエフェクトのキーフレームを変える
fn apply_length_plan(s: &mut Sequence, plan: &crate::lengths::LengthPlan) -> CResult<()> {
    if !plan.hidden.is_empty() {
        return Err(CommandError::Invalid(tf!("リンクした音声 {} 個が、前後の音にすべて隠れてしまいます。前後の音を短くするか、「リンク」をオフにしてから変えてください", plan.hidden.len())));
    }
    let cuts = cut_transitions(s);
    let mut touched = std::collections::BTreeSet::new();
    // 速度だけを先に変える（素材の範囲は同じなので、キーフレームは中身と一緒に伸び縮みする）
    for x in &plan.speeds {
        let (ti, ci) = s.find_clip(&x.clip_id).ok_or_else(|| nf("clip", &x.clip_id))?;
        let c = &mut s.tracks[ti].clips[ci];
        if x.source_in != c.source_in {
            // 逆再生で、長さをフレームに丸めた分
            c.shift_keyframes(x.source_in - c.source_in);
        }
        (c.speed, c.start, c.source_in, c.duration) = (x.speed, x.start, x.source_in, x.duration);
    }
    for m in &plan.moves {
        let (ti, ci) = s.find_clip(&m.clip_id).ok_or_else(|| nf("clip", &m.clip_id))?;
        let c = &mut s.tracks[ti].clips[ci];
        // 頭の移動は、前のクリップの長さが変わってずれた分（トリムではない）。先に動かしてから、終わりを切る・伸ばす
        // （まとめて `set_range` に渡すと、逆再生のクリップのキーフレームが、ずれた分だけ中身から離れる）
        c.start = m.start.unwrap_or(c.start);
        let (ns, ni, nd) = (c.start, m.source_in.unwrap_or(c.source_in), m.duration.unwrap_or(c.duration));
        set_range(c, ns, ni, nd);
        touched.insert(ti);
    }
    for ti in touched {
        let t = &mut s.tracks[ti];
        t.sort_clips();
        if t.clips.iter().any(|c| c.start.is_negative() || c.duration <= Rational::ZERO) || t.clips.windows(2).any(|w| w[1].start < w[0].end()) {
            return Err(CommandError::Invalid(tr!("隣のクリップと重なります").into()));
        }
    }
    // トラックのエフェクトのキーフレームはタイムラインの時刻なので、音と一緒にずらす（後ろから。前の時刻は変わらない）
    for (id, events) in &plan.shifts {
        let Some(t) = s.tracks.iter_mut().find(|t| &t.id == id) else { continue };
        for keys in t.audio_plugins.iter_mut().flat_map(|e| e.keyframes.values_mut()) {
            for e in events.iter().rev() {
                match e.scaled_from {
                    None if e.by.is_negative() => close_keys(keys, e.at + e.by, e.at),
                    from => {
                        let (still, ratio) = e.scale.unwrap_or((e.at, Rational::ONE));
                        for k in keys.iter_mut() {
                            if k.time >= e.at {
                                k.time = k.time + e.by;
                            } else if from.is_some_and(|a| k.time >= a) {
                                // 速度を変えたクリップの上のものは、中身と同じだけ縮む・伸びる
                                k.time = still + (k.time - still) * ratio;
                            }
                        }
                        // 映像とずれた音声では、前後の音に隠れる所のキーフレームが、となりのものを越えることがある
                        crate::keyframe::normalize(keys);
                    }
                }
            }
        }
    }
    drop_broken_cuts(s, &cuts);
    Ok(())
}

/// シーケンスの設定を `settings` にする (`Command::SetTimelineSettings` / `PatchTimelineSettings`)。
/// 値の範囲・拡張機能をオフにできるか・グループのグレードを確かめてから置き換え、`adjust` があれば配置を合わせる。
/// 返すのは、ほかのタイムラインの見た目が変わらないように分けた、アニメーションの写しの ID
fn set_timeline_settings(p: &mut Project, timeline_id: &str, settings: &SequenceSettings, adjust: Option<LayoutAdjust>) -> CResult<Vec<String>> {
    check_settings(settings)?;
    let l = settings.loudness;
    if l.target_lufs.is_some_and(|v| !crate::TARGET_LUFS_RANGE.contains(&v)) || l.peak_db.is_some_and(|v| !crate::PEAK_DB_RANGE.contains(&v)) {
        return Err(CommandError::Invalid(tr!("書き出しの目標は -70〜0 LUFS、ピークは -30〜0 dB にしてください").into()));
    }
    for g in &settings.color_groups {
        if g.id.is_empty() || settings.color_groups.iter().filter(|x| x.id == g.id).count() > 1 {
            return Err(CommandError::Invalid(tr!("グループのグレードの id が空か重なっています").into()));
        }
        if let Some(e) = g.pre.invalid().or_else(|| g.post.invalid()) {
            return Err(CommandError::Invalid(tf!("グループのグレード「{}」: {e}", g.name)));
        }
    }
    if !settings.color_extended && p.sequence(timeline_id).is_some_and(|s| s.settings.color_extended) {
        let users = p.color_users(timeline_id);
        if !users.is_empty() {
            return Err(CommandError::Invalid(tf!("色を変えるエフェクト (色補正など) を使っているクリップが {} 個あるので、色拡張をオフにできません (先に外してください)", users.len())));
        }
    }
    if let Some(m) = settings.audio_priority.as_ref().filter(|m| p.media(m).is_none()) {
        // 前からの値 (素材のないファイルを開いた) なら断らない
        if p.sequence(timeline_id).is_none_or(|s| s.settings.audio_priority.as_ref() != Some(m)) {
            return Err(nf("media", m));
        }
    }
    if settings.audio_plugins.iter().any(|e| e.id.split_once(':').is_none_or(|(f, i)| f.is_empty() || i.is_empty())) {
        return Err(CommandError::Invalid(tr!("プラグインの ID は「形式:ID」の形にしてください").into()));
    }
    if !settings.edit_extended {
        // タイムライン全体のエフェクトは、この変更の後の列で数える (同じ変更でキーフレームを外してオフにできる)
        let old = p.sequence(timeline_id).map(|s| s.settings.audio_plugins.clone()).unwrap_or_default();
        new_plugin_keyframes_ok(&old, &settings.audio_plugins)?;
    }
    if !settings.edit_extended && p.sequence(timeline_id).is_some_and(|s| s.settings.edit_extended) {
        let mut users = p.keyframe_users(timeline_id);
        users.retain(|u| u != timeline_id);
        if crate::keyframe::plugins_have_keyframes(&settings.audio_plugins) {
            users.push(timeline_id.to_string());
        }
        if !users.is_empty() {
            return Err(CommandError::Invalid(tf!("キーフレームを使っているクリップが {} 個あるので、編集拡張をオフにできません (先にキーフレームを外してください)", users.len())));
        }
    }
    // クリップが使っているグループのグレード (color.group) を消す変更は断る (グループの補正が黙って外れる)。
    // もとから見つからない id を指しているクリップは、この変更のせいではないので問わない
    if let Some(s) = p.sequence(timeline_id) {
        let had = |id: &str| s.settings.color_groups.iter().any(|g| g.id == id);
        let keeps = |id: &str| settings.color_groups.iter().any(|g| g.id == id);
        let lost: Vec<&str> = s.tracks.iter().flat_map(|t| t.clips.iter()).filter_map(|c| c.color.as_ref()).map(|c| c.group.as_str()).filter(|g| !g.is_empty() && had(g) && !keeps(g)).collect();
        if let Some(g) = lost.first() {
            let name = s.settings.color_groups.iter().find(|x| x.id == *g).map(|x| x.name.clone()).unwrap_or_default();
            return Err(CommandError::Invalid(tf!("グループのグレード「{name}」({g}) はクリップ {} 個が使っているので消せません (先にクリップをグループから外してください)", lost.iter().filter(|x| *x == g).count())));
        }
    }
    let s = seq_mut(p, timeline_id)?;
    let from = (s.settings.width, s.settings.height);
    let mut settings = settings.clone();
    crate::plugin::keep_uids(&s.settings.audio_plugins, &mut settings.audio_plugins);
    s.settings = settings.clone();
    adjust_layout(p, timeline_id, from, (settings.width, settings.height), adjust);
    Ok(crate::animation::settings_changed(p, timeline_id, adjust))
}

/// クリップの置く所・素材の範囲の頭・長さを変える (トリム)。逆再生のクリップのキーフレームはタイムラインの同じ時刻に残す
/// (前向きの素材の時刻なので、範囲の頭が動くとずれる。前向きのクリップは素材の時刻のままで合う)
pub(crate) fn set_range(c: &mut Clip, start: Rational, source_in: Rational, duration: Rational) {
    if c.reverse && !c.freeze {
        // 両端を同じだけ動かした (境目をまとめて動かすとき。長さは同じで、残る所の絵もタイムラインの同じ時刻のまま) ときも同じ
        let (src, tl) = (source_in - c.source_in, (start - c.start) * c.speed);
        let both = tl != Rational::ZERO && src + tl == Rational::ZERO;
        if duration != c.duration || both {
            c.shift_keyframes(src - tl);
        }
    }
    c.start = start;
    c.source_in = source_in;
    c.duration = duration;
}

/// 切れ目（接している 2 つのクリップの間）にかかっているトランジション: (後ろのクリップ, 前のクリップ)
pub(crate) fn cut_transitions(s: &Sequence) -> Vec<(String, String)> {
    s.tracks
        .iter()
        .flat_map(|t| t.clips.windows(2))
        .filter(|w| w[0].end() == w[1].start && (w[1].transition_in.is_some() || w[1].audio_transition_in.is_some()))
        .map(|w| (w[1].id.clone(), w[0].id.clone()))
        .collect()
}

/// 移動・トリムで切れ目が離れた（または前に接するクリップが変わった）トランジションを外す。
/// そのままだと、離れたクリップの頭のフェードインに変わってしまうため
pub(crate) fn drop_broken_cuts(s: &mut Sequence, before: &[(String, String)]) {
    for t in &mut s.tracks {
        for i in 0..t.clips.len() {
            let Some((_, prev)) = before.iter().find(|(c, _)| *c == t.clips[i].id) else { continue };
            let still = i > 0 && t.clips[i - 1].id == *prev && t.clips[i - 1].end() == t.clips[i].start;
            if !still {
                t.clips[i].transition_in = None;
                t.clips[i].audio_transition_in = None;
            }
        }
    }
}

/// 分割した右側のリンク。元のリンクと位置から決まる短い名前 (位置を足していくと、前から順に切るほど長くなり、ファイルもメモリも膨らむ)
fn split_link(link: &str, at: Rational) -> String {
    // FNV-1a (128 ビット)。版・PC が違っても同じになるように、標準のハッシュは使わない
    let mut h: u128 = 0x6c62272e07bb014262b821756295c58d;
    for b in format!("{link}@{at}").bytes() {
        h = (h ^ b as u128).wrapping_mul(0x0000000001000000000000000000013b);
    }
    format!("L{h:032x}")
}

/// `split_link` の名前を、分ける相手（同じ時刻で分けた、リンクした映像と音声）だけで使うように決める。
/// 前に同じ時刻で分けて、離しておいたクリップが同じ名前を使っていれば、別の名前にする（使い回すと、離れたクリップまで
/// 一緒に動く・消える）
fn split_link_in(s: &Sequence, link: &str, at: Rational) -> String {
    // その名前を使っているのは、いま同じ所で分けたばかりの右側だけか（すぐ左に、元のリンクのクリップが接している）
    let ours = |t: &Track, i: usize| t.clips[i].start == at && i > 0 && t.clips[i - 1].end() == at && t.clips[i - 1].link.as_deref() == Some(link);
    let free = |name: &str| s.tracks.iter().all(|t| (0..t.clips.len()).all(|i| t.clips[i].link.as_deref() != Some(name) || ours(t, i)));
    let name = |k: usize| if k == 0 { split_link(link, at) } else { split_link(&format!("{link}#{k}"), at) };
    (0..1000).map(name).find(|n| free(n)).unwrap_or_else(|| name(1000))
}

/// トラック `ti` のクリップ `ci` を `at` で分ける（`split`。リンクの名前は `split_link_in`）
fn split_in(s: &mut Sequence, ti: usize, ci: usize, at: Rational, new_id: String) -> CResult<()> {
    let link = s.tracks[ti].clips[ci].link.as_deref().map(|l| split_link_in(s, l, at));
    split(&mut s.tracks[ti], ci, at, new_id)?;
    s.tracks[ti].clips[ci + 1].link = link;
    Ok(())
}

fn split(t: &mut Track, ci: usize, at: Rational, new_id: String) -> CResult<()> {
    let c = &t.clips[ci];
    if !(c.start < at && at < c.end()) {
        return Err(CommandError::Invalid(tf!("分割位置 {at} がクリップ {} の範囲外です", c.id)));
    }
    let left_dur = at - c.start;
    let mut right = c.clone();
    right.id = new_id;
    right.start = at;
    right.source_in = c.local_time(at);
    right.duration = c.duration - left_dur;
    // 頭のトランジションは左側、末尾のトランジションは右側に残す
    right.transition_in = None;
    right.audio_transition_in = None;
    // リンクは分割位置から決まる新しい値にする（同じ位置で分割した映像と音声の右側どうしが再びリンクされる）
    right.link = c.link.as_ref().map(|l| split_link(l, at));
    if c.reverse && !c.freeze {
        // 逆再生: 左（前の時刻）は素材の後ろの範囲、右は前の範囲を映す（分割しても見た目は変わらない）。
        // キーフレームは前向きの素材の時刻なので、素材の範囲を入れ替えた分だけずらす
        let (src_in, speed, end) = (c.source_in, c.speed, c.end());
        right.source_in = src_in;
        right.shift_keyframes(Rational::ZERO - left_dur * speed);
        let left = &mut t.clips[ci];
        left.source_in = src_in + (end - at) * speed;
        left.shift_keyframes((end - at) * speed);
    }
    let left = &mut t.clips[ci];
    left.duration = left_dur;
    left.transition_out = None;
    left.audio_transition_out = None;
    // キーフレーム（編集拡張）: 分割位置に端のキーフレームを両側に作り、それぞれの範囲の外を消す（見た目は変わらない）
    left.trim_keyframes();
    right.trim_keyframes();
    t.clips.insert(ci + 1, right);
    Ok(())
}

/// シーケンス `outer` の中に（入れ子も含めて）`target` が置かれているか
pub(crate) fn contains_sequence(p: &Project, outer: &str, target: &str, depth: u32) -> bool {
    if depth > 16 {
        return true;
    }
    let Some(s) = p.sequence(outer) else { return false };
    s.tracks.iter().flat_map(|t| t.clips.iter()).any(|c| match &c.source {
        ClipSource::Sequence { timeline_id, .. } => timeline_id == target || contains_sequence(p, timeline_id, target, depth + 1),
        _ => false,
    })
}

/// ネスト化で使う: まとめたトラック `i` の種類
fn s_kind_of(src_tracks: &[(TrackKind, String)], used: &[usize], i: usize) -> Option<TrackKind> {
    used.iter().position(|u| *u == i).map(|k| src_tracks[k].0)
}

/// アングル `angle_id` の映像トラック（音声だけのアングルは音声トラック）の番号
fn angle_track_index(s: &Sequence, angle_id: &str) -> CResult<usize> {
    if !s.angle_tracks().any(|t| t.id == angle_id) {
        return Err(nf("angle", angle_id));
    }
    Ok(s.tracks.iter().position(|t| t.id == angle_id).unwrap())
}

/// 映像に使えるアングルか（音声だけのアングルは使えない）
fn video_angle_ok(p: &Project, mc_id: &str, angle_id: &str) -> CResult<()> {
    let Some(s) = p.sequence(mc_id) else { return Ok(()) };
    match s.track(angle_id) {
        Some(t) if t.kind == TrackKind::Audio => Err(CommandError::Invalid(tr!("音声だけのアングルは映像には使えません").into())),
        Some(_) => Ok(()),
        None => Err(nf("angle", angle_id)),
    }
}

/// 素材の長さ（素材 ID ごと）
fn media_durations(p: &Project) -> std::collections::HashMap<String, Rational> {
    p.media.iter().filter_map(|m| m.info.as_ref().map(|i| (m.id.clone(), i.duration))).collect()
}

fn media_duration_of(durs: &std::collections::HashMap<String, Rational>, c: &Clip) -> Option<Rational> {
    match &c.source {
        ClipSource::Media { media_id, .. } => durs.get(media_id).copied(),
        _ => None,
    }
}

/// クリップの同期位置（`start - source_in`）を `offset` にする。頭の位置はそのまま素材の中身をずらし、素材の範囲を出る分は詰める
///
/// 素材の端まで使っている側は、素材の端に付いて動く（隣のクリップは越えない）。ずらしすぎて素材の外に出た分が削れても、
/// 戻せば長さも元に戻るように（波形のドラッグは、途中の位置を 1 つずつ当てていく）
fn reoffset(t: &mut Track, ci: usize, delta: Rational, durs: &std::collections::HashMap<String, Rational>) -> CResult<()> {
    let (lo, hi) = (ci.checked_sub(1).map(|i| t.clips[i].end()), t.clips.get(ci + 1).map(|c| c.start));
    let c = &mut t.clips[ci];
    let md = media_duration_of(durs, c);
    let offset = c.start - c.source_in + delta;
    let (mut start, mut end) = (c.start, c.end());
    if c.source_in == Rational::ZERO {
        start = offset.max(lo.unwrap_or_else(|| start.min(Rational::ZERO)));
    }
    if let Some(md) = md {
        if c.source_in + c.duration == md {
            end = hi.map_or(offset + md, |h| h.min(offset + md));
        }
        end = end.min(offset + md);
    }
    start = start.max(offset);
    if end <= start {
        return Err(CommandError::Invalid(tr!("この同期位置ではクリップの範囲に素材がありません").into()));
    }
    (c.start, c.source_in, c.duration) = (start, start - offset, end - start);
    Ok(())
}

/// トラックのクリップ `ci` を直前の隣接するクリップ（同じ素材）とつなげる。右側は左側の同期位置に合わせる。
/// `whole`（マルチカメラのアングル）なら、右側が素材の終わりまで使っていれば、つなげたあとも素材の終わりまで（次のクリップの手前まで）
fn join(t: &mut Track, ci: usize, durs: &std::collections::HashMap<String, Rational>, whole: bool) -> CResult<()> {
    if ci == 0 || t.clips[ci - 1].end() != t.clips[ci].start || t.clips[ci - 1].source != t.clips[ci].source || t.clips[ci - 1].speed != t.clips[ci].speed {
        return Err(CommandError::Invalid(tr!("直前に隣接する同じ素材のクリップがありません").into()));
    }
    let (l, r) = (&t.clips[ci - 1], &t.clips[ci]);
    if l.freeze != r.freeze || (l.freeze && l.source_in != r.source_in) {
        return Err(CommandError::Invalid(tr!("静止画のクリップは、同じフレームの静止画とだけつなげられます").into()));
    }
    if l.reverse != r.reverse {
        return Err(CommandError::Invalid(tr!("逆再生のクリップと逆再生でないクリップはつなげられません").into()));
    }
    let md = media_duration_of(durs, &t.clips[ci]).filter(|_| !t.clips[ci].freeze);
    let right = t.clips.remove(ci);
    let next = t.clips.get(ci).map(|c| c.start);
    let left = &mut t.clips[ci - 1];
    if left.reverse && !left.freeze {
        // 逆再生: 右側は左側の範囲の手前 (前の時刻) に続く。左側の頭に映る所を変えずに、範囲を手前へ広げる
        let top = left.source_end();
        let si = (left.source_in - right.duration * right.speed).max(Rational::ZERO);
        let dur = (left.duration + right.duration).min((top - si) / left.speed);
        left.shift_keyframes(si - left.source_in);
        left.source_in = si;
        join_keyframes(left, &right);
        left.duration = dur;
        left.transition_out = right.transition_out;
        left.audio_transition_out = right.audio_transition_out;
        return Ok(());
    }
    // キーフレーム（素材の中の時刻）: 右側の列を左側の時刻に直して、つなぎ目から後ろに足す（分割の前の動きに戻る）
    join_keyframes(left, &right);
    let mut dur = left.duration + right.duration;
    if let Some(md) = md {
        let all = (md - left.source_in) / left.speed;
        if whole && right.source_end() == md {
            dur = dur.max(next.map_or(all, |n| all.min(n - left.start)));
        }
        dur = dur.min(all);
    }
    left.duration = dur;
    left.transition_out = right.transition_out;
    left.audio_transition_out = right.audio_transition_out;
    Ok(())
}

/// つなぐ 2 つのクリップ（`left` の直後に `right`）の、1 つの値のキーフレームの列をつなぐ。`b` はつなぎ目（左側の素材の時刻）、
/// `shift` は右側の時刻を左側の時刻に直す差。片方にしか列がなければ、もう片方は固定の値（`l_static` / `r_static`）のキーフレームにする。
/// つなぎ目のキーフレームは右側のものを残す（分割で両側に作った端のキーフレームは同じ値）
fn join_keys(l: Option<&Vec<crate::keyframe::Keyframe>>, r: Option<&Vec<crate::keyframe::Keyframe>>, a: Rational, b: Rational, shift: Rational, l_static: f64, r_static: f64) -> Vec<crate::keyframe::Keyframe> {
    use crate::keyframe::{Interp, Keyframe};
    let mut out: Vec<Keyframe> = match l {
        Some(k) => k.iter().filter(|k| k.time < b).copied().collect(),
        None => vec![Keyframe { interp: Interp::Hold, ..Keyframe::new(a, l_static) }],
    };
    // 左側の最後のキーフレームから後ろは、つなぎ目まで同じ値のまま（右側の頭のキーフレームへ動き出さない）
    if let (Some(last), true) = (out.last_mut(), l.is_some_and(|k| !k.iter().any(|k| k.time == b))) {
        last.interp = Interp::Hold;
        last.handles = None;
    }
    let mut rr: Vec<Keyframe> = match r {
        Some(k) => k.iter().map(|k| Keyframe { time: k.time + shift, ..*k }).filter(|k| k.time >= b).collect(),
        None => vec![Keyframe::new(b, r_static)],
    };
    // 右側の頭のキーフレームより前は、その値のまま
    if rr.first().is_some_and(|k| k.time > b) {
        rr.insert(0, Keyframe { interp: Interp::Hold, ..Keyframe::new(b, rr[0].value) });
    }
    out.extend(rr);
    crate::keyframe::normalize(&mut out);
    out
}

/// `join` のキーフレーム: クリップの値と、外部プラグインのエフェクトの値（左右で同じエフェクトが同じ順に並んでいるとき）
fn join_keyframes(left: &mut Clip, right: &Clip) {
    if left.keyframes.is_empty() && right.keyframes.is_empty() && !crate::keyframe::plugins_have_keyframes(&left.video_plugins) && !crate::keyframe::plugins_have_keyframes(&left.audio_plugins) && !right.has_keyframes() {
        return;
    }
    let (a, b) = (left.source_in, left.source_end());
    let shift = b - right.source_in;
    let params: std::collections::BTreeSet<crate::keyframe::Param> = left.keyframes.keys().chain(right.keyframes.keys()).copied().collect();
    let mut keys = crate::keyframe::Keyframes::new();
    // 形の値: 右側の形を左側の形の後ろに足し、番号をずらす。片方にしか列がなければ、もう片方の固定の形を足してその番号にする
    let mut shapes: Vec<(crate::keyframe::Param, Vec<crate::color::ToneCurves>, Vec<String>)> = Vec::new();
    for p in params {
        let (l, r) = (left.keyframes.get(&p).filter(|k| !k.is_empty()), right.keyframes.get(&p).filter(|k| !k.is_empty()));
        if l.is_none() && r.is_none() {
            continue;
        }
        if p.is_shape() {
            let (lc, rc) = (left.color.clone().unwrap_or_default(), right.color.clone().unwrap_or_default());
            let (mut curves, mut files) = (lc.curve_keys.clone(), lc.lut_keys.clone());
            let off = if p == crate::keyframe::Param::Curves { curves.len() } else { files.len() };
            curves.extend(rc.curve_keys.iter().cloned());
            files.extend(rc.lut_keys.iter().cloned());
            let r_shift: Option<Vec<crate::keyframe::Keyframe>> = r.map(|k| k.iter().map(|k| crate::keyframe::Keyframe { value: k.value + off as f64, ..*k }).collect());
            let n = if p == crate::keyframe::Param::Curves { curves.len() } else { files.len() };
            curves.extend([lc.curves.clone(), rc.curves.clone()]);
            let path = |c: &ColorCorrection| c.lut.as_ref().map(|l| l.path.clone()).unwrap_or_default();
            files.extend([path(&lc), path(&rc)]);
            // 分割で外に残したキーフレーム（左の b より後・右の b より前）があれば、両側は同じ列の写しなので、そのままつなぐ
            let split_pair = l.is_some_and(|k| k.iter().any(|k| k.time >= b)) || r_shift.as_ref().is_some_and(|k| k.iter().any(|k| k.time < b));
            let joined = match (l, &r_shift) {
                (Some(lk), Some(rk)) if split_pair => {
                    let mut out: Vec<crate::keyframe::Keyframe> = lk.iter().filter(|k| k.time < b).copied().collect();
                    out.extend(rk.iter().filter(|k| k.time >= b).copied());
                    out
                }
                _ => join_keys(l, r_shift.as_ref(), a, b, shift, n as f64, n as f64 + 1.0),
            };
            keys.insert(p, joined);
            shapes.push((p, curves, files));
            continue;
        }
        keys.insert(p, join_keys(l, r, a, b, shift, p.static_value(left), p.static_value(right)));
    }
    left.keyframes = keys;
    for (p, curves, files) in shapes {
        let cc = left.color.get_or_insert_with(ColorCorrection::default);
        if p == crate::keyframe::Param::Curves {
            cc.curve_keys = curves;
        } else {
            cc.lut_keys = files;
        }
        let _ = left.normalize_shape_keys(p, &[]);
    }
    for (lp, rp) in [(&mut left.video_plugins, &right.video_plugins), (&mut left.audio_plugins, &right.audio_plugins)] {
        if lp.len() != rp.len() || lp.iter().zip(rp.iter()).any(|(x, y)| x.id != y.id) {
            continue;
        }
        for (le, re) in lp.iter_mut().zip(rp.iter()) {
            let names: std::collections::BTreeSet<String> = le.keyframes.keys().chain(re.keyframes.keys()).cloned().collect();
            let mut out = std::collections::BTreeMap::new();
            for n in names {
                let (l, r) = (le.keyframes.get(&n).filter(|k| !k.is_empty()), re.keyframes.get(&n).filter(|k| !k.is_empty()));
                if l.is_none() && r.is_none() {
                    continue;
                }
                let (ls, rs) = (le.params.get(&n).copied().unwrap_or(0.0), re.params.get(&n).copied().unwrap_or(0.0));
                out.insert(n, join_keys(l, r, a, b, shift, ls, rs));
            }
            le.keyframes = out;
        }
    }
}

fn set_angle(c: &mut Clip, angle: &str) -> CResult<()> {
    match &mut c.source {
        ClipSource::Sequence { angle_id, .. } => {
            *angle_id = Some(angle.to_string());
            Ok(())
        }
        _ => Err(CommandError::Invalid(tf!("クリップ {} はマルチカメラではありません", c.id))),
    }
}

/// 静止画を置く所（`Command::InsertFreezeFrame`）
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum FreezePlacement {
    /// 元のクリップを切って間に入れ、後ろ（すべてのトラック）をずらす
    #[default]
    Insert,
    /// すぐ上の映像トラックに重ねる（元のクリップと音は続く）
    Above,
}

/// クリップの速度の下限（10%）
pub const SPEED_MIN: Rational = Rational::new_const(1, 10);
/// クリップの速度の上限（1000%）
pub const SPEED_MAX: Rational = Rational::new_const(10, 1);

/// 「元に戻す」の段の数と、大きさの目安の上限 (32 ビットの版は、アプリ全体で 2 GB ほどしか使えない)
const UNDO_MAX: usize = 500;
const UNDO_BYTES: usize = if cfg!(target_pointer_width = "32") { 1 << 27 } else { 1 << 30 };

/// Undo/Redo 付きの編集セッション。
pub struct Editor {
    pub project: Project,
    undo: Vec<Snap>,
    redo: Vec<Snap>,
    /// `undo` の大きさの目安 (バイト)
    undo_bytes: usize,
    pub dirty: bool,
    /// 変更のたびに増える番号（Undo/Redo を含む）。再生エンジンなどが変更を検出するのに使う
    pub revision: u64,
    /// 履歴に積んだ段の数（消した分も数える。`undo_mark`）
    pushes: u64,
    /// 直前の操作のまとめキー（`apply_merged`）
    merge_key: Option<String>,
}

impl Editor {
    pub fn new(project: Project) -> Self {
        Editor { project, undo: vec![], redo: vec![], undo_bytes: 0, pushes: 0, dirty: false, revision: 0, merge_key: None }
    }

    pub fn apply(&mut self, cmd: Command) -> CResult<Outcome> {
        self.merge_key = None;
        self.apply_inner(cmd, true)
    }

    /// 連続した操作（数値のドラッグなど）を 1 回の Undo にまとめて適用する。
    /// 直前の操作と `key` が同じなら、Undo の履歴を増やさない。
    pub fn apply_merged(&mut self, cmd: Command, key: &str) -> CResult<Outcome> {
        let same = self.merge_key.as_deref() == Some(key);
        let before = self.revision;
        let r = self.apply_inner(cmd, !same);
        // 何も変わらなかったら、段を足していない。まとめ始めると、次の変更が 1 つ前の別の操作に入ってしまう
        if r.is_ok() && (same || self.revision != before) {
            self.merge_key = Some(key.to_string());
            if !same && let Some(s) = self.undo.last_mut() {
                s.merged = true;
            }
        }
        r
    }

    /// 複数のコマンドを 1 回の Undo で戻せる 1 操作として適用する。1 つでも失敗したら何も変更しない。
    pub fn apply_batch(&mut self, cmds: Vec<Command>) -> CResult<Vec<Outcome>> {
        self.merge_key = None;
        self.batch_inner(cmds, true)
    }

    /// `apply_batch` を `apply_merged` と同じようにまとめる: 直前の操作と `key` が同じなら Undo の履歴を増やさない。
    /// 1 回の操作が複数のコマンドになるもの（カラーのパネルの「形」と値など）を、ドラッグ中も 1 回の Undo にする
    pub fn apply_batch_merged(&mut self, cmds: Vec<Command>, key: &str) -> CResult<Vec<Outcome>> {
        if cmds.is_empty() {
            return Ok(Vec::new());
        }
        let same = self.merge_key.as_deref() == Some(key);
        let before = self.revision;
        let r = self.batch_inner(cmds, !same);
        if r.is_ok() && (same || self.revision != before) {
            self.merge_key = Some(key.to_string());
            if !same && let Some(s) = self.undo.last_mut() {
                s.merged = true;
            }
        }
        r
    }

    fn batch_inner(&mut self, cmds: Vec<Command>, new_undo: bool) -> CResult<Vec<Outcome>> {
        let snapshot = self.project.clone();
        let mut outs = Vec::new();
        for c in &cmds {
            match apply(&mut self.project, c) {
                Ok(o) => outs.push(o),
                Err(e) => {
                    self.project = snapshot;
                    return Err(e);
                }
            }
        }
        // 何も変わらない操作は履歴に足さない（`apply_inner` と同じ。掴んだだけで「やり直し」が消えないように）
        if self.project == snapshot {
            return Ok(outs);
        }
        if new_undo {
            self.push_undo(snapshot);
        } else {
            self.redo.clear();
            self.dirty = true;
            self.revision += 1;
        }
        Ok(outs)
    }

    /// 裏で読んだ、ファイルに付いている VR のメタデータを、素材 `media_id` に入れる（`register_proxy` と同じく、ユーザーの操作ではない）。
    /// ファイルから読み直せるものなので、「保存していない」にもしない
    pub fn register_vr(&mut self, media_id: &str, path: &str, vr: crate::vr::Vr) {
        let mut made = HashMap::new();
        for s in self.undo.iter_mut().chain(&mut self.redo) {
            s.set_vr(media_id, path, vr, &mut made);
        }
        if let Some(v) = self.project.media.iter_mut().find(|m| m.id == media_id && m.path == path).and_then(|m| m.info.as_mut()?.video.as_mut()) {
            v.vr = vr;
            self.revision += 1;
        }
    }

    /// 裏で作ったプロキシを、素材 `media_id` に登録する（`path` は、作り始めたときの元のファイル）。ユーザーの操作ではないので、履歴に載せない:
    /// 「元に戻す」は増えず、やり直しも消えない。履歴の中の同じ素材にも付けるので、元に戻しても外れない。
    /// どこにもその素材がない・別のファイルに替わっていたら、何もせずに false
    pub fn register_proxy(&mut self, media_id: &str, path: &str, proxy: &ProxyRef) -> bool {
        let mut made = HashMap::new();
        let mut found = false;
        for s in self.undo.iter_mut().chain(&mut self.redo) {
            found |= s.set_proxy(media_id, path, proxy, &mut made);
        }
        if let Some(m) = self.project.media.iter_mut().find(|m| m.id == media_id && m.path == path) {
            m.proxy = Some(proxy.clone());
            self.dirty = true;
            self.revision += 1;
            found = true;
        }
        found
    }

    /// 履歴の段の数（`cancel_to`）
    /// ここまでに履歴に積んだ段の数（`join_undo` に渡す）
    pub fn undo_mark(&self) -> u64 {
        self.pushes
    }

    /// `mark`（`undo_mark`）のあとの操作を、1 回の「元に戻す」にまとめる（1 つのボタンで、いくつかの操作を続けて当てたとき）
    pub fn join_undo(&mut self, mark: u64) {
        while self.pushes > mark + 1 {
            self.pushes -= 1;
            if let Some(s) = self.undo.pop() {
                self.undo_bytes -= s.bytes;
            }
        }
    }

    pub fn undo_len(&self) -> usize {
        self.undo.len()
    }

    /// 断った編集を取り消す: プロジェクトを、編集の前の `before` に戻し、`len` より後ろに増えた段を捨てる。続けて動かしている途中の、
    /// 前の分（1 段にまとめているもの）は残る
    pub fn cancel_to(&mut self, mut before: Project, len: usize) {
        while self.undo.len() > len {
            if let Some(s) = self.undo.pop() {
                self.undo_bytes -= s.bytes;
            }
        }
        before.next_id = before.next_id.max(self.project.next_id);
        self.project = before;
        self.merge_key = None;
        self.revision += 1;
    }

    /// 直前の操作に足して適用する（Undo の履歴を増やさない。取り消すと直前の操作と一緒に戻る）。
    /// 操作に続けて自動でする変更（ビットパーフェクトのタイムラインに置いた、条件に合わない音声のクリップを無効にするなど）に使う
    pub fn apply_amend(&mut self, cmd: Command) -> CResult<Outcome> {
        if self.undo.is_empty() {
            return self.apply(cmd);
        }
        self.apply_inner(cmd, false)
    }

    /// まとめ中の操作を区切る（次の `apply_merged` は新しい Undo になる）
    pub fn end_merge(&mut self) {
        self.merge_key = None;
    }

    fn push_undo(&mut self, snapshot: Project) {
        let mut snap = Snap::new(snapshot, self.undo.last());
        self.undo_bytes += snap.bytes;
        self.pushes += 1;
        snap.mark = self.pushes;
        self.undo.push(snap);
        // 段の数と、大きさの目安の両方で切る (多くのクリップを何度も動かすと、1 段でも大きい)。少なくとも 20 段は残す
        while self.undo.len() > UNDO_MAX || (self.undo_bytes > UNDO_BYTES && self.undo.len() > 20) {
            self.undo_bytes -= self.undo.remove(0).bytes;
        }
        self.redo.clear();
        self.dirty = true;
        self.revision += 1;
    }

    fn apply_inner(&mut self, cmd: Command, new_undo: bool) -> CResult<Outcome> {
        let snapshot = self.project.clone();
        match apply(&mut self.project, &cmd) {
            // 何も変わらない操作は履歴に足さない（空の「元に戻す」が増えて、やり直しの履歴が消えるため）。まとめている途中の
            // 同じ値の繰り返し（掴んだまま止めているときなど）も、版を進めない（進めるとプレビューを作り直し続ける）
            Ok(o) if o.unchanged || self.project == snapshot => {
                self.project = snapshot;
                Ok(o)
            }
            Ok(o) => {
                if new_undo {
                    self.push_undo(snapshot);
                } else {
                    self.redo.clear();
                    self.dirty = true;
                    self.revision += 1;
                }
                Ok(o)
            }
            Err(e) => {
                self.project = snapshot;
                Err(e)
            }
        }
    }

    /// 元に戻す。ID の通し番号 (`Project::next_id`) は戻さない（今までの最大を保つ）: 戻すと、元に戻したあとに足した素材などが
    /// 消えたものと同じ ID になり、ID で覚えている再生の読み込み口・波形・サムネイルなどが前のもののまま使われる
    /// 直前の操作を取り消し、やり直しには残さない（適用したあとで、してはいけない変更だったと分かったとき）
    pub fn rollback(&mut self) -> bool {
        self.merge_key = None;
        match self.undo.pop() {
            Some(prev) => {
                self.undo_bytes -= prev.bytes;
                let mut prev = prev.into_project();
                prev.next_id = prev.next_id.max(self.project.next_id);
                self.project = prev;
                self.revision += 1;
                true
            }
            None => false,
        }
    }

    /// `mark` (`undo_mark`) のあとに、続けて動かす操作 (`apply_merged`) で積んだ段を取り消し、やり直しには残さない。`dirty` は、
    /// `mark` を取ったときの「保存していない」。ダブルクリックの 1 回目で動いた値を、押す前に戻すのに使う。
    /// ほかの操作 (ボタン・AI の編集など) の段が混ざっていたら、それまで消さないように何もしない (false)
    pub fn rollback_to(&mut self, mark: u64, dirty: bool) -> bool {
        let n = self.undo.iter().rev().take_while(|s| s.mark > mark).count();
        if n == 0 || self.undo[self.undo.len() - n..].iter().any(|s| !s.merged) {
            return false;
        }
        for _ in 0..n {
            self.rollback();
        }
        self.dirty = dirty;
        true
    }

    pub fn undo(&mut self) -> bool {
        self.merge_key = None;
        match self.undo.pop() {
            Some(prev) => {
                self.undo_bytes -= prev.bytes;
                let now = Snap::new(std::mem::replace(&mut self.project, Project::new("", SequenceSettings::default())), Some(&prev));
                let mut prev = prev.into_project();
                prev.next_id = prev.next_id.max(now.next_id());
                self.project = prev;
                self.redo.push(now);
                self.dirty = true;
                self.revision += 1;
                true
            }
            None => false,
        }
    }

    pub fn redo(&mut self) -> bool {
        self.merge_key = None;
        match self.redo.pop() {
            Some(next) => {
                let now = Snap::new(std::mem::replace(&mut self.project, Project::new("", SequenceSettings::default())), Some(&next));
                let mut next = next.into_project();
                // ID の通し番号は戻さない（`undo` と同じ）
                next.next_id = next.next_id.max(now.next_id());
                self.project = next;
                self.undo_bytes += now.bytes;
                self.undo.push(now);
                self.dirty = true;
                self.revision += 1;
                true
            }
            None => false,
        }
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }
}

fn yes() -> bool {
    true
}

#[cfg(test)]
mod close_keys_tests {
    use super::*;
    use crate::keyframe::{Keyframe, eval};

    /// 隙間を詰めると、後ろの音に掛かるトラックのエフェクトの値は変わらない（抜いた所のキーフレームは消える）
    #[test]
    fn later_values_stay_with_the_sound() {
        let r = Rational::integer;
        let keys = |v: &[(i64, f64)]| v.iter().map(|&(t, x)| Keyframe::new(r(t), x)).collect::<Vec<_>>();
        for v in [&[(0, 0.0), (4, 4.0), (10, 10.0)][..], &[(3, 1.0), (4, 9.0)], &[(6, 2.0), (8, 5.0)], &[(0, 1.0), (2, 3.0)]] {
            let before = keys(v);
            let mut after = before.clone();
            close_keys(&mut after, r(3), r(5));
            for t in [5, 6, 7, 9, 12] {
                let (a, b) = (eval(&before, t as f64).unwrap(), eval(&after, (t - 2) as f64).unwrap());
                assert!((a - b).abs() < 1e-9 || before.iter().all(|k| k.time < r(3) || k.time >= r(5)), "{v:?} {t}: {a} {b}");
            }
            assert!(after.windows(2).all(|w| w[0].time < w[1].time), "{after:?}");
        }
    }
}
