//! 開いているプロジェクトの状態: 編集（Undo/Redo）、再生、表示、選択。

use lemonteavideo_core::command::{Command, Editor, Outcome, TransitionEdge};
use lemonteavideo_core::lengths::{edge_trim, ends_trim, source_limit};
use lemonteavideo_core::{Clip, ClipSource, MulticamAudioMode, Project, ProxyOrigin, ProxyRef, Rational, Sequence, SequenceKind, SequenceSettings, TrackKind, Transition, TransitionKind, io};
use lemonteavideo_playback::timeline::{PreviewRenderer, TimelineAudio};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Instant, SystemTime};

/// 「このフレームで静止画を作る」で作る静止画の長さ（秒。あとでトリムで変えられる）
pub const FREEZE_SECS: i64 = 2;

/// 隣のカットを削って伸ばす（境目を動かす）ときに動く端と、伸ばせる限り
#[derive(Clone, Debug, PartialEq)]
pub struct RollPlan {
    /// 掴んだ端の今の時刻
    pub edge: Rational,
    /// 伸ばせる限りの時刻（末尾なら一番後ろ、頭なら一番前。フレームの頭）
    pub limit: Rational,
    /// 端を動かすクリップ（掴んだクリップと、リンクしていて同じ位置に端があるクリップ）
    pub own: Vec<String>,
    /// 削られるクリップ（同じトラックでその端に接しているクリップと、それにリンクしていて同じ位置に端があるクリップ）
    pub neighbors: Vec<String>,
    /// 反対の向き（縮める向き）に動かすとき: 掴んだクリップと同じトラックで接している隣のクリップと、境目を動かせる限りの時刻
    /// （隣のクリップを伸ばす）。掴んだクリップのトラックでは接していないときは None（縮める向きは今までどおりのトリム）
    pub back: Option<(String, Rational)>,
}

/// 隣のカットを削らないトリムで端が一緒に動くクリップと、端を動かせる範囲（全部のクリップで同じ所で止まる）
#[derive(Clone, Debug, PartialEq)]
pub struct TrimPlan {
    /// 掴んだ端の今の時刻
    pub edge: Rational,
    /// 端を動かすクリップ（掴んだクリップと、リンクしていて同じ位置に端があるクリップ）
    pub own: Vec<String>,
    /// 伸ばせる限りの時刻（頭なら一番前、末尾なら一番後ろ。None は限りなし）。どれかのクリップの素材の頭・終わり、
    /// 同じトラックの隣のクリップ、0 秒のうち一番近いもの。フレームの頭（伸ばせる範囲の内側）
    pub grow: Option<Rational>,
    /// 縮められる限りの時刻: どのクリップも 1 フレームは残す。フレームの頭（縮められる範囲の内側）
    pub shrink: Rational,
}

impl TrimPlan {
    /// `t` を動かせる範囲に収める
    pub fn clamp(&self, head: bool, t: Rational) -> Rational {
        if head {
            let t = t.min(self.shrink);
            self.grow.map_or(t, |g| t.max(g))
        } else {
            let t = t.max(self.shrink);
            self.grow.map_or(t, |g| t.min(g))
        }
    }
}

/// まとめて選んだクリップの端が、それ以上動かない理由
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrimStop {
    /// 端が動かない隣のクリップに当たる
    Neighbor,
    /// 素材の頭・終わり
    Source,
    /// 1 フレームより短くなる
    OneFrame,
    /// タイムラインの頭（0 秒）
    Zero,
}

/// まとめて選んだクリップの端を全部止めているクリップ
#[derive(Clone, Debug, PartialEq)]
pub struct GroupStop {
    /// ここまで動かせるフレーム数（0 以上）
    pub frames: i64,
    pub clip: String,
    /// 止まる端が頭か
    pub head: bool,
    pub why: TrimStop,
}

/// まとめて選んだクリップの端を、片方の向きへ動かすとき
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GroupEnds {
    /// 端が動くクリップ（頭が動くか, 末尾が動くか）。境目を動かすときは向こう側のクリップも
    pub ends: std::collections::HashMap<String, (bool, bool)>,
    /// 端を動かすクリップの数（リンクして一緒に動くものも。境目の向こう側は数えない）
    pub count: usize,
    /// そのうち、はじめから動けないので置いていくもの
    pub stuck: std::collections::HashSet<String>,
    /// 全部が止まる所（None は限りなし）
    pub stop: Option<GroupStop>,
}

/// 選んでいるクリップの端をまとめて動かす計画: 掴んだ端と同じ側の端が、どのクリップも同じ時間だけ動き、どれかが動けなくなる所で全部止まる。
/// はじめから動けないクリップは置いていく（掴んだクリップが動けなければ、全部動かない）。
/// - 音声の端は映像の端（映像は音声の端）を掴んだとき、位置がそろっているものだけ動く（マルチカメラのカットは分かれていて、音声は 1 本のことが多い）
/// - 隣を削って伸ばす設定（`Doc::roll_edit`）なら、接している隣のクリップの端も一緒に動く（境目が動く）。選んだもの同士の境目を掴んだら
///   境目だけが動き、選んだ並びの先頭と最後の端は動かない。隣のない端を掴んだら、選んだもの同士の境目は動かない
#[derive(Clone, Debug, PartialEq)]
pub struct GroupTrim {
    /// 掴んだ端の今の時刻
    pub edge: Rational,
    /// 後ろへ・前へ動かすとき
    pub later: GroupEnds,
    pub earlier: GroupEnds,
}

impl GroupTrim {
    /// `frames` フレーム（+ は後ろへ）動かす向き
    pub fn toward(&self, frames: i64) -> &GroupEnds {
        if frames > 0 { &self.later } else { &self.earlier }
    }

    /// `frames` を動かせる範囲に収める
    pub fn clamp(&self, frames: i64) -> i64 {
        let room = |e: &GroupEnds| e.stop.as_ref().map_or(i64::MAX, |s| s.frames);
        frames.min(room(&self.later)).max(-room(&self.earlier))
    }
}

/// タイムライン設定を変えるコマンドか
fn sets(c: &Command) -> bool {
    matches!(c, Command::SetTimelineSettings { .. } | Command::PatchTimelineSettings { .. })
}

/// 書き出し中のシーケンスと素材の中身（編集の前後で比べる）
type LockedSnapshot = (Vec<(String, Option<lemonteavideo_core::Sequence>)>, Vec<(String, Option<lemonteavideo_core::Media>)>);

/// 音声の出力を開かない（書き出しキューの画面。鳴らさないのに、排他モードの機器を占有しないように）
pub static NO_AUDIO: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// ビットパーフェクトのタイムラインに音声ファイルを初めて置いたとき、その音声ファイルを優先するかの確認
#[derive(Clone, Debug)]
pub struct BpAudioAsk {
    pub timeline_id: String,
    /// 今のタイムラインのレート
    pub from: u32,
    /// 置いた音声ファイルのレート (優先するとタイムラインもこのレートになる)
    pub rate: u32,
    /// 置いた音声ファイルの形式 (表示用。「優先しない」と答えた形式の目印にも使う)
    pub format: String,
    /// 優先する音声ファイルのクリップ
    pub clip_ids: Vec<String>,
    /// 置いた音声ファイルの名前 (表示用)
    pub names: Vec<String>,
    /// 優先すると無効にする、ほかの音声のクリップの数 (表示用。答えたときに数え直す)
    pub others: usize,
    /// 今の条件に合わず、答えるまで無効にしてあるクリップの理由。空なら、優先しなくても有効のまま残る
    pub off: Vec<String>,
}

/// 音声の形式 (深度、チャンネル数、チャンネルの並び)
type BpFormat = (lemonteavideo_media::pcm_reader::PcmSample, u32, Option<String>);

/// 形式 `f` の音が、ほかの音 `r` と一緒に使えなければその理由
fn bp_format_differs(f: &BpFormat, r: &BpFormat) -> Option<String> {
    if f.0 != r.0 || f.1 != r.1 {
        let (ch, rch) = (f.1, r.1);
        return Some(tf!("{} / {ch}ch がほかの音 ({} / {rch}ch) と違います", f.0.label(), r.0.label()));
    }
    match (&f.2, &r.2) {
        (Some(l), Some(rl)) if l != rl => Some(tf!("チャンネルの並び ({l}) がほかの音 ({rl}) と違います")),
        _ => None,
    }
}

/// 形式の表示 (「優先しない」と答えた形式の目印にも使う)
fn bp_format_label(f: &BpFormat, rate: u32) -> String {
    format!("{} / {rate} Hz / {}ch", f.0.label(), f.1)
}

/// 編集の前の、ビットパーフェクトのタイムラインの様子 (`Doc::bp_before`)
pub(crate) struct BpBefore {
    clips: Vec<(String, BpClips)>,
    /// 選んである優先する音声ファイルとサンプリングレート (`Doc::bp_priorities`)
    priority: Vec<(String, String, u32)>,
}

/// 優先する音声ファイルと一緒に使えない音声のクリップ (`Doc::bp_conflicts`)
struct BpConflict {
    id: String,
    /// 素材・グループの名前と理由
    note: String,
}

/// 音声だけの素材 (音声ファイル) か。動画の素材の音声は、PCM・可逆圧縮でも音声ファイルに数えない
pub fn is_audio_file(p: &Project, media_id: &str) -> bool {
    p.media(media_id).and_then(|m| m.info.as_ref()).is_some_and(|i| i.video.is_none() && !i.audio.is_empty())
}

/// ビットパーフェクトで使える音声ファイルの形式の表示とサンプリングレート。使えなければその理由
pub fn bp_file_format(p: &Project, media_id: &str) -> Result<(String, u32), String> {
    use lemonteavideo_render::bitperfect::{lossless_rate, media_format};
    let rate = lossless_rate(p, media_id, None).unwrap_or(1);
    media_format(p, media_id, None, rate).map(|f| (bp_format_label(&f, rate), rate))
}

/// ビットパーフェクトのタイムラインのクリップ (ID → 音声のクリップなら (素材かグループ, ストリーム, 使う範囲))
type BpClips = std::collections::HashMap<String, Option<(String, Option<u32>, Rational, Rational)>>;

/// 書き出し中のタイムラインを編集しようとしたときの文
pub const EXPORT_LOCK_MSG: &str = nt!("書き出し中のタイムライン (と、その中で使うグループ・マルチカメラ・素材) は編集できません (書き出しが終わるか中止すると編集できます。キューに入れた書き出しなら、そのまま編集できます)");

pub struct Doc {
    /// 開いたプロジェクトごとの番号（自動保存で、別のプロジェクトに替わったかを見分ける）
    pub id: u64,
    pub path: Option<PathBuf>,
    pub editor: Editor,
    /// 編集中のタイムライン
    pub seq_id: String,
    /// 書き出し中で編集できないシーケンス（動画編集の「書き出す」の間の、書き出すタイムラインと、その中で使うグループ・
    /// マルチカメラ (入れ子も)。キューに送ったものは写しなので入れない）
    pub export_lock: Vec<String>,
    /// 書き出し中のタイムラインを編集しようとして断ったとき・ビットパーフェクトの条件に合わないクリップを無効にしたときの知らせ（画面の下の欄に出す）
    pub lock_notice: Option<String>,
    /// ビットパーフェクトのタイムラインに音声ファイルを初めて置いたとき、優先するかの確認 (画面が聞く。
    /// 今の条件に合わない音声ファイルのクリップは、答えるまで無効)
    pub bp_audio_ask: Option<BpAudioAsk>,
    /// 「優先しない」と答えた (タイムライン, 音声ファイルの形式)。同じものは聞き直さない
    bp_audio_declined: std::collections::HashSet<(String, String)>,
    pub newer_file: bool,
    file_mtime: Option<SystemTime>,
    overwrite_confirmed: bool,
    /// 再生エンジンに渡しているプロジェクト（編集のたびに作り直す）
    pub arc: Arc<Project>,
    arc_rev: u64,
    pub audio: Option<TimelineAudio>,
    pub preview: PreviewRenderer,
    pub playing: bool,
    /// 再生の速さ（1 = 等倍、2 = 2 倍速、0.5 = スロー、負 = 巻き戻し）
    pub speed: f64,
    /// 手ブレ補正の動きの解析（実行中のもの）
    pub stab: crate::stabilize_ui::Jobs,
    /// ラウドネスを揃えるクリップのゲインと測定
    pub loud: crate::loudness_ui::Loudness,
    /// 合成の結果がプロジェクト以外の理由で変わった回数（手ブレの解析が終わったときなど。プレビューを作り直す）
    render_gen: u64,
    paused_pos: f64,
    /// 再生中に最後に出したコマの番号（`playing_frame`）
    shown_frame: Option<i64>,
    wall: Option<(Instant, f64)>,
    /// `back_by` の間だけ: 再生位置を、この秒数だけ前の時刻で答える
    ago: f64,
    /// 終わりまで再生して自動で止まった時刻と、そのときの位置（そのあと動かしていなければ）
    ended: Option<(i64, f64)>,
    /// タイムライン表示: 左端の時刻と 1 秒あたりのピクセル数
    pub view_start: f64,
    pub px_per_sec: f64,
    pub selected: Vec<String>,
    pub selected_track: Option<String>,
    pub in_point: Option<f64>,
    pub out_point: Option<f64>,
    pub snapping: bool,
    /// 文字クリップを追加した直後など、インスペクターで文字の入力欄に移す
    pub focus_text: bool,
    /// リンク（同じ素材の映像と音声などを一緒に選択・移動・トリム・削除する）
    pub linked: bool,
    pub tool: Tool,
    /// 選択中のマーカー（Ctrl / Shift+クリックで複数。クリップと一緒に選べる）
    pub selected_markers: Vec<String>,
    /// 選択中のトランジション（Ctrl / Shift+クリックで複数。クリップ・マーカーとは一緒に選ばない）
    pub selected_transitions: Vec<TrSel>,
    /// 「+」・右クリックで足すトランジションの種類（環境設定の既定。画面が毎フレーム写す）
    pub default_video_tr: TransitionKind,
    pub default_audio_tr: TransitionKind,
    /// Shift+クリックで範囲を選ぶときの起点のクリップ
    pub anchor_clip: Option<String>,
    /// 最後にクリックしたクリップ。リンクした組を選んでいるとき、インスペクターにはこれを出す（`inspector_clip`）
    pub focus_clip: Option<String>,
    /// 再生していないときのアングルの切り替えでもカットを入れる（環境設定。オフなら再生位置のクリップ全体を切り替える）
    pub angle_cut_when_stopped: bool,
    /// マーカーをフレーム単位で置く（環境設定。オフなら秒の区切りに置く）
    pub marker_frames: bool,
    /// 音声トラックのクリップをサンプル単位で動かす（環境設定。オフならフレーム単位）
    pub audio_samples: bool,
    /// クリップの端を伸ばして接している隣のクリップにぶつかったら、伸ばした分だけ隣を削る（環境設定。オフなら隣の手前で止まる）
    pub roll_edit: bool,
    /// `roll_edit` のとき、接している境目で縮める向きにドラッグしたら隣を伸ばさずに離す（環境設定。通常のクリップ / マルチカメラのカット）
    pub roll_gap_clip: bool,
    pub roll_gap_multicam: bool,
    /// 「長さを指定」の画面を開く印（右クリックのメニュー・インスペクター・Ctrl+R から。`length_ui::LengthUi` が読んで消す）
    pub open_length: bool,
    /// `open_length` で開くとき、「速度を変えて合わせる」をオンにする印
    pub open_length_fit: bool,
    /// 新しく作るタイムラインの色拡張・編集拡張（環境設定。ほかの設定は今のタイムラインのもの）
    pub new_color_extended: bool,
    pub new_edit_extended: bool,
    /// 解像度を変えたら配置を合わせる（タイムライン設定の画面の ON/OFF と合わせ方。None は合わせない）。
    /// 最初の動画を読み込んでタイムライン設定を素材に合わせるときに使う
    pub layout_adjust: Option<lemonteavideo_core::command::LayoutAdjust>,
    /// 利用者に知らせること（ステータスバーへ表示して消す）
    pub last_notice: Option<String>,
    /// 出力に望む形式を前に確かめたときの版（`revision`。編集・タイムラインの切り替えで変わったら確かめ直す）
    audio_pref_rev: u64,
    /// 音声の出力先が使えなくなって開き直した回数と、最後に開き直した時刻（`recover_audio`）
    audio_retry: (u32, Option<Instant>),
    /// 読み込んだ素材（映像の確認画面で調べる。`source_ui`。画面が受け取ったら空にする）
    pub imported: Vec<String>,
    /// 読み込んだ・入れ替えた作曲プロジェクトの素材（スライサーの映像のグループを作る。`song_ui::SongFilms` が受け取ったら空にする）と、
    /// 利用者が頼んだものか
    pub songs: Vec<(String, bool)>,
    /// シーケンス設定の画面を開く要求
    pub show_seq_settings: bool,
    /// アニメーションを作画の画面で開く要求（アニメーション、開いたタイムラインのクリップ）
    pub open_animation: Option<(String, Option<String>)>,
    /// 「HTML に書き出す」の画面を開く要求
    pub open_html: Option<lemonteavideo_render::html::HtmlTarget>,
    /// 作画の画面で前に出しているアニメーション（一覧に「編集中」と出す）
    pub drawing: Option<String>,
    /// プレビューにプロキシを使う（オフでオリジナル画質を確認。起動のたびにオンに戻る）
    pub use_proxy: bool,
    /// ドットバイドットの間だけ、プロキシを OFF にする
    pub dots_proxy: lemonteavideo_ui::dots::NoProxy,
    /// ドットバイドットで、8192 を超える大きさを合成した（GPU で失敗していたら、ふつうの大きさで試し直す）
    pub big_preview: bool,
    /// コピーしたクリップ（Ctrl+C。別のタイムラインへも Ctrl+V で貼り付けられる）
    pub clipboard: Vec<lemonteavideo_core::command::PastedClip>,
    /// タブで開いているシーケンス（並び順）
    pub open_seqs: Vec<String>,
    /// シーケンスごとの表示（左端の時刻, 1 秒あたりのピクセル数, 再生位置, イン点, アウト点）
    seq_views: std::collections::HashMap<String, SeqView>,
    /// 直前に見ていたタイムライン（今のものが取り消しで消えたときに戻る先）
    last_seq: Option<String>,
    /// 保存されていた再生位置（タイムラインの ID → 秒）。開いてからまだ見ていないタイムラインの分に使う
    saved_pos: std::collections::HashMap<String, f64>,
    /// シーケンスを切り替えた回数（プレビューの作り直し用）
    seq_gen: u64,
}

/// Ctrl+ホイール・キーで拡大できる上限（1 秒あたりの画素数。音声をサンプル単位で動かす設定がオフのとき）
pub const ZOOM_MAX_PPS: f64 = 3000.0;
/// 音声をサンプル単位で動かす設定がオンのとき、一番拡大して 1 サンプルを何画素にするか
pub const SAMPLE_ZOOM_PX: f64 = 10.0;

/// 拡大の上限（1 秒あたりの画素数）。音声をサンプル単位で動かす設定 (`samples`) がオンなら、タイムラインのサンプリングレート `sr` の
/// 1 サンプルが SAMPLE_ZOOM_PX 画素になるまで。オフなら今までどおり: Ctrl+ホイールの上限 ZOOM_MAX_PPS か、
/// 横のスクロールバーのつまみで縮められる 10 フレームが幅 `area_w` いっぱいになる拡大の、大きいほう
pub fn zoom_max_pps(samples: bool, sr: u32, fps: f64, area_w: f64) -> f64 {
    let frames = area_w.max(1.0) * fps.max(1.0) / 10.0;
    let off = ZOOM_MAX_PPS.max(frames);
    if samples { off.max(sr.max(1) as f64 * SAMPLE_ZOOM_PX) } else { off }
}

#[derive(Clone, Copy, Debug)]
struct SeqView {
    view_start: f64,
    px_per_sec: f64,
    pos: f64,
    in_point: Option<f64>,
    out_point: Option<f64>,
}

/// トランジションの画面での名前
pub fn tr_name(audio: bool) -> &'static str {
    if audio { tr!("オーディオトランジション") } else { tr!("ビデオトランジション") }
}

/// トランジションの場所: クリップの頭 (`head`) か末尾か、映像か音声か。
/// 前のクリップと接している頭のトランジションは、その切れ目を中心にかかる
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrSel {
    pub clip: String,
    pub audio: bool,
    pub head: bool,
}

/// 足すトランジションの長さの既定（秒）: カットとカットの間
pub const CUT_TRANSITION_SECS: f64 = 0.5;
/// 同じく、前後に接するクリップのない端（フェードイン・フェードアウト）
pub const FADE_SECS: f64 = 1.0;

/// タイムラインの上のトランジション 1 つ（`Doc::transitions`）
#[derive(Clone, Debug, PartialEq)]
pub struct TrPlace {
    pub sel: TrSel,
    /// トラックの番号
    pub ti: usize,
    /// 切れ目のものなら、前のクリップの ID
    pub prev: Option<String>,
    /// 切れ目（フェードならクリップの端）の時刻・長さ・長さの上限（秒）
    pub anchor: f64,
    pub dur: f64,
    pub max: f64,
}

/// タイムラインのツール
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Tool {
    /// 選択・移動・トリム
    #[default]
    Select,
    /// クリックした位置でクリップを分割（ハサミ）
    Razor,
}

/// リンク用の新しい値
/// （時刻だけでは、続けて作ると同じ値になることがある。まとめて置くときに別々のリンクになるよう、数も足す）
pub fn new_link_id() -> String {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let k = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    format!("l{:x}{k:x}", n)
}

fn mtime(p: &Path) -> Option<SystemTime> {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
}

/// 素材を落とした所の行 (`Geom::drop_target`)
#[derive(Clone, Debug, Default, PartialEq)]
pub enum DropRow {
    /// 行の上ではない (目盛りの上など): 空いているトラックへ
    #[default]
    Any,
    /// このトラックの行の上
    Track(String),
    /// トラックの外 (映像の区画の一番上の映像トラックより上の空き・音声の区画の一番下の音声トラックより下の空き):
    /// その種類のクリップは新しく足したトラックに置く
    New(TrackKind),
}

/// 置くもの 1 つ: 名前・映像のクリップの数 (映像 1 から。下のトラックから積む)・音声のクリップの数・長さ
#[derive(Clone, Debug, PartialEq)]
pub struct PlaceItem {
    pub label: String,
    pub video: usize,
    pub audio: usize,
    pub dur: Rational,
}

/// 置くもの 1 つの置き場所: 映像のトラック (映像 1 から)・音声のトラック・始まり・長さ
#[derive(Clone, Debug, PartialEq)]
pub struct ItemPlan {
    pub label: String,
    pub video: Vec<String>,
    pub audio: Vec<String>,
    pub start: Rational,
    pub dur: Rational,
}

/// 置く所の計画 (`plan_placement`)。新しく足すトラックは (ID, 種類, 名前) を足す順に
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PlacePlan {
    pub items: Vec<ItemPlan>,
    pub new_tracks: Vec<(String, TrackKind, String)>,
}

/// 素材を `at` から並べて置くときの、トラックの決め方 (置くときもドラッグ中の表示も、これ 1 つで決める)。
/// 1 つずつ、映像のクリップ (映像 1 から) と音声のクリップを、ほかのクリップ・前に置くものと重ならないトラックへ:
/// 前の素材と同じトラック (1 列に並べる) → 落としたトラック (`row`。同じ種類なら) とその先 (映像は上、音声は下) →
/// ほかの空いているトラック (一覧の順) → 足したトラック → 新しく足す。ロックしたトラックには置かない。
/// `row` がトラックの外 (`DropRow::New`) なら、その種類のクリップは足したトラックだけに置く (なければ足す)。
/// 映像は決めたトラックを下から映像 1・映像 2 … の順に使う。新しいトラックの ID は `next_id` から順に払い出す (足す順)
pub fn plan_placement(s: &Sequence, items: &[PlaceItem], at: Rational, row: &DropRow, next_id: u64) -> PlacePlan {
    let mut plan = PlacePlan::default();
    let mut next_id = next_id;
    // 前の素材で埋めた所（トラック, 始まり, 終わり）
    let mut planned: Vec<(String, Rational, Rational)> = Vec::new();
    // 前の素材を置いた映像・音声のトラック。空いていれば次の素材も同じトラックに続けて、1 列に並べる
    let (mut prev_v, mut prev_a): (Vec<String>, Vec<String>) = (Vec::new(), Vec::new());
    let prefer = match row {
        DropRow::Track(id) => s.track(id).map(|t| t.id.clone()),
        _ => None,
    };
    let force_new = match row {
        DropRow::New(k) => Some(*k),
        _ => None,
    };
    // 種類ごとの候補の順: 落としたトラックから先 (一覧の順)、残りはその後に
    let order = |kind: TrackKind| -> Vec<&lemonteavideo_core::Track> {
        let all: Vec<&lemonteavideo_core::Track> = s.tracks.iter().filter(|t| t.kind == kind).collect();
        match prefer.as_ref().and_then(|p| all.iter().position(|t| &t.id == p)) {
            Some(k) => all[k..].iter().chain(all[..k].iter()).copied().collect(),
            None => all,
        }
    };
    let (video_order, audio_order) = (order(TrackKind::Video), order(TrackKind::Audio));
    let mut at = at;
    for it in items {
        let end = at + it.dur;
        let mut used: Vec<String> = Vec::new();
        let mut pick = |kind: TrackKind, sticky: Option<&String>, planned: &[(String, Rational, Rational)], new_tracks: &mut Vec<(String, TrackKind, String)>, next_id: &mut u64| -> String {
            let free = |id: &str, clips: &[Clip]| !used.iter().any(|u| u == id) && !clips.iter().any(|c| c.start < end && at < c.end()) && !planned.iter().any(|(t, a, b)| t == id && *a < end && at < *b);
            let new_free = |n: &(String, TrackKind, String)| n.1 == kind && free(&n.0, &[]);
            let only_new = force_new == Some(kind);
            let sticky = sticky.filter(|id| match s.track(id) {
                Some(t) => !only_new && !t.locked && free(&t.id, &t.clips),
                None => new_tracks.iter().any(|n| &n.0 == *id && new_free(n)),
            });
            let cands = if kind == TrackKind::Video { &video_order } else { &audio_order };
            let found = sticky
                .cloned()
                .or_else(|| (!only_new).then(|| cands.iter().find(|t| !t.locked && free(&t.id, &t.clips)).map(|t| t.id.clone())).flatten())
                .or_else(|| new_tracks.iter().find(|n| new_free(n)).map(|n| n.0.clone()));
            let id = found.unwrap_or_else(|| {
                let n = s.tracks.iter().filter(|t| t.kind == kind).count() + new_tracks.iter().filter(|t| t.1 == kind).count() + 1;
                let id = format!("t{next_id}");
                *next_id += 1;
                new_tracks.push((id.clone(), kind, kind.default_name(n)));
                id
            });
            used.push(id.clone());
            id
        };
        let mut vtracks: Vec<String> = (0..it.video).map(|i| pick(TrackKind::Video, prev_v.get(i), &planned, &mut plan.new_tracks, &mut next_id)).collect();
        // 映像トラックを先に全部決めてから、下のトラックから映像 1・映像 2 … の順に置く（置く先に選んだトラックが上にあっても）
        let pos = |id: &String| s.tracks.iter().position(|t| &t.id == id).unwrap_or_else(|| s.tracks.len() + plan.new_tracks.iter().position(|t| &t.0 == id).unwrap_or(0));
        vtracks.sort_by_key(|id| pos(id));
        let atracks: Vec<String> = (0..it.audio).map(|i| pick(TrackKind::Audio, prev_a.get(i), &planned, &mut plan.new_tracks, &mut next_id)).collect();
        planned.extend(vtracks.iter().chain(&atracks).map(|t| (t.clone(), at, end)));
        // 音声だけ・映像だけの素材を挟んでも、もう片方の並びは前のトラックに続ける
        if !vtracks.is_empty() {
            prev_v = vtracks.clone();
        }
        if !atracks.is_empty() {
            prev_a = atracks.clone();
        }
        plan.items.push(ItemPlan { label: it.label.clone(), video: vtracks, audio: atracks, start: at, dur: it.dur });
        at = end;
    }
    plan
}

/// 新しいタイムライン (新しいプロジェクトの最初のタイムライン・「+ 新規」) のトラック: 映像 3 本・音声 3 本
pub const NEW_TIMELINE_TRACKS: [(TrackKind, usize); 6] = [(TrackKind::Video, 1), (TrackKind::Video, 2), (TrackKind::Video, 3), (TrackKind::Audio, 1), (TrackKind::Audio, 2), (TrackKind::Audio, 3)];

impl Doc {
    pub fn from_project(mut project: Project, path: Option<PathBuf>, newer_file: bool) -> Self {
        // タイムラインがなければ作る（マルチカメラだけのプロジェクトなど）
        if !project.sequences.iter().any(|s| s.kind == SequenceKind::Timeline) {
            let mc = project.sequences.iter().find(|s| s.kind == SequenceKind::Multicam).map(|s| s.id.clone());
            let cmd = match mc {
                Some(m) => Command::CreateMulticamTimeline { name: tr!("編集").into(), multicam_id: m, audio_mode: Default::default() },
                None => Command::CreateTimeline { name: tr!("タイムライン 1").into(), settings: None },
            };
            let first = !matches!(cmd, Command::CreateMulticamTimeline { .. });
            let made = lemonteavideo_core::command::apply(&mut project, &cmd).or_else(|e| {
                // 空のマルチカメラからは作れない: ふつうのタイムラインを作る (1 つもないと開けない)
                if first { Err(e) } else { lemonteavideo_core::command::apply(&mut project, &Command::CreateTimeline { name: tr!("タイムライン 1").into(), settings: None }) }
            });
            if let Ok(o) = made {
                if o.created.len() == 1 {
                    let s = o.created[0].clone();
                    for (k, n) in NEW_TIMELINE_TRACKS {
                        let _ = lemonteavideo_core::command::apply(&mut project, &Command::AddTrack { timeline_id: s.clone(), kind: k, name: k.default_name(n) });
                    }
                }
            }
        }
        // 保存したときに開いていたタブと、前に出していたタブ・選んでいたクリップ・再生位置 (なくなったものは飛ばす)
        let view = project.view.clone().unwrap_or_default();
        let first = project.sequences.iter().find(|s| s.kind == SequenceKind::Timeline).map(|s| s.id.clone()).unwrap_or_default();
        let seq_id = Some(view.current).filter(|id| project.sequence(id).is_some()).unwrap_or(first);
        let mut open_seqs: Vec<String> = Vec::new();
        for id in view.open_timelines {
            if project.sequence(&id).is_some() && !open_seqs.contains(&id) {
                open_seqs.push(id);
            }
        }
        if !open_seqs.contains(&seq_id) {
            open_seqs.push(seq_id.clone());
        }
        let selected: Vec<String> = view.selected_clips.into_iter().filter(|c| project.sequence(&seq_id).is_some_and(|s| s.find_clip(c).is_some())).collect();
        let arc = Arc::new(project.clone());
        let audio = if NO_AUDIO.load(std::sync::atomic::Ordering::Relaxed) { None } else { TimelineAudio::new(arc.clone(), &seq_id) };
        let file_mtime = path.as_deref().and_then(mtime);
        crate::own_tr::note(&project);
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let mut d = Doc {
            id: NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            path,
            editor: Editor::new(project),
            seq_id,
            export_lock: Vec::new(),
            lock_notice: None,
            bp_audio_ask: None,
            bp_audio_declined: Default::default(),
            newer_file,
            file_mtime,
            overwrite_confirmed: false,
            arc,
            arc_rev: 0,
            audio,
            preview: PreviewRenderer::new(),
            playing: false,
            speed: 1.0,
            stab: Default::default(),
            loud: Default::default(),
            render_gen: 0,
            paused_pos: 0.0,
            shown_frame: None,
            wall: None,
            ago: 0.0,
            ended: None,
            view_start: 0.0,
            px_per_sec: 20.0,
            selected,
            clipboard: Vec::new(),
            selected_track: None,
            in_point: None,
            out_point: None,
            snapping: true,
            focus_text: false,
            linked: true,
            tool: Tool::Select,
            selected_markers: Vec::new(),
            selected_transitions: Vec::new(),
            default_video_tr: TransitionKind::CrossDissolve,
            default_audio_tr: TransitionKind::ConstantPower,
            anchor_clip: None,
            focus_clip: None,
            angle_cut_when_stopped: false,
            marker_frames: false,
            audio_samples: false,
            roll_edit: false,
            roll_gap_clip: false,
            roll_gap_multicam: false,
            open_length: false,
            open_length_fit: false,
            new_color_extended: false,
            new_edit_extended: false,
            layout_adjust: Some(Default::default()),
            last_notice: None,
            audio_pref_rev: 0,
            audio_retry: (0, None),
            imported: Vec::new(),
            songs: Vec::new(),
            show_seq_settings: false,
            open_animation: None,
            open_html: None,
            drawing: None,
            use_proxy: true,
            dots_proxy: Default::default(),
            big_preview: false,
            open_seqs,
            seq_views: Default::default(),
            last_seq: None,
            saved_pos: view.playheads.into_iter().map(|(id, t)| (id, t.as_f64())).collect(),
            seq_gen: 0,
        };
        d.audio_pref_rev = d.revision();
        d.zoom_to_fit(1200.0);
        if let Some(t) = d.saved_pos.get(&d.seq_id).copied() {
            d.seek(t);
        }
        d
    }

    /// 読み込んだプロジェクト `p`（`io::load`）を開く。`notes` は開くときの知らせ（中間ファイルを作り直した素材など）
    pub fn open(path: &Path, p: Project, r: io::LoadReport, notes: Vec<String>) -> Self {
        // 絶対パスで持つ (コマンドラインからファイル名だけで開いても、素材の相対パスを正しく作れる)
        Self::loaded(p, Some(std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())), r, notes)
    }

    /// ファイルから読んだプロジェクト (保存先 `path`。自動保存から復元したときは、もとのプロジェクトの場所)
    pub fn loaded(p: Project, path: Option<PathBuf>, r: io::LoadReport, mut notes: Vec<String>) -> Self {
        // この版が知らない値（新しい版で作ったプロジェクト）は外して持っておき、保存で書き戻す（A95）
        if !r.kept_unknown.is_empty() {
            notes.push(lemonteavideo_core::unknown::notice(&r.kept_unknown));
        }
        let mut d = Self::from_project(p, path, r.newer_than_app);
        if !notes.is_empty() {
            d.last_notice = Some(notes.join(" / "));
        }
        d
    }

    /// 新しい空のプロジェクト（4K 60fps、Video 1〜3 / Audio 1〜3。テスト用。画面は環境設定の既定を使う `new_empty_ext`）
    #[cfg(test)]
    pub fn new_empty() -> Self {
        Self::new_empty_ext(false, false)
    }

    /// 新しい空のプロジェクト。最初のタイムラインの色拡張・編集拡張を指定する（環境設定の新しいタイムラインの既定）
    pub fn new_empty_ext(color_extended: bool, edit_extended: bool) -> Self {
        let p = Project::new(tr!("新しいプロジェクト"), SequenceSettings { color_extended, edit_extended, ..SequenceSettings::default() });
        let mut d = Self::from_project(p, None, false);
        d.new_color_extended = color_extended;
        d.new_edit_extended = edit_extended;
        d
    }

    pub fn title(&self) -> String {
        let name = self.path.as_ref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| tr!("無題").into());
        format!("{}{}", name, if self.editor.dirty { " *" } else { "" })
    }

    /// 今のプロジェクトの写し（複製せずに持てる。編集のたびに `sync` で作り直している）。
    /// 画面を描く間、`doc` を変えながら編集前の内容を見るときに使う（毎フレーム丸ごと複製しないように）
    pub fn shared(&self) -> Arc<Project> {
        if self.arc_rev == self.editor.revision {
            self.arc.clone()
        } else {
            Arc::new(self.editor.project.clone())
        }
    }

    pub fn seq(&self) -> &Sequence {
        self.editor.project.sequence(&self.seq_id).expect("タイムライン")
    }

    pub fn fps(&self) -> Rational {
        self.seq().settings.frame_rate
    }

    pub fn frame_dur(&self) -> f64 {
        1.0 / self.fps().as_f64()
    }

    pub fn duration(&self) -> f64 {
        self.editor.project.sequence_duration(self.seq()).as_f64()
    }

    /// 秒 → フレーム境界にそろえた有理数（そのフレームの中の時刻なら、そのフレームの頭）。
    /// フレームの頭の時刻を f64 にしたもの（わずかに手前になることがある）も、同じフレームになる
    pub fn snap(&self, t: f64) -> Rational {
        Rational::from_frames(self.frame_index(t), self.fps())
    }

    /// 時刻のフレーム番号（f64 の誤差でフレームの頭がひとつ前のフレームにならないよう、少しの余裕を持たせて切り捨てる）
    pub fn frame_index(&self, t: f64) -> i64 {
        frame_of(t, self.fps().as_f64())
    }

    /// 範囲の終わり `end`（境目の時刻）の手前の、最後のフレームの頭。端がフレームの途中 (音声をサンプル単位で動かしたとき) なら、その途中のフレーム
    pub fn last_frame_before(&self, end: f64) -> f64 {
        let f = ((end.max(0.0) * self.fps().as_f64() - 1e-3).ceil() as i64 - 1).max(0);
        Rational::from_frames(f, self.fps()).as_f64()
    }

    /// アウト点を、今見えているフレームまで (そのフレームを含む) にする。`out_point` は範囲の終わりの境目の時刻なので、次のフレームの頭になる。
    /// 末尾より後ろ (End キーで移った所など、フレームのない所) なら末尾
    pub fn mark_out(&mut self) {
        let f = self.frame_index(self.position());
        let next = Rational::from_frames(f + 1, self.fps()).as_f64();
        let (dur, pos) = (self.duration(), Rational::from_frames(f, self.fps()).as_f64());
        self.out_point = Some(if dur > 0.0 && next > dur && pos < dur + self.frame_dur() * 0.5 { dur } else { next });
    }

    /// 再生が止まる時刻。範囲の最後のフレーム (まで) から再生を始めたときは、アウト点では止めずに末尾まで
    fn play_end(&self) -> f64 {
        let half = self.frame_dur() * 0.5;
        self.out_point.filter(|o| self.last_frame_before(*o) > self.paused_pos + half).unwrap_or(self.duration())
    }

    /// 巻き戻しが止まる時刻。イン点 (なければ先頭)
    fn play_start(&self) -> f64 {
        self.in_point.filter(|i| *i < self.paused_pos).unwrap_or(0.0)
    }

    /// プレビューに出す時刻。再生中は、書き出しと同じフレームの頭 (音の時計のままだと、書き出しにない途中の絵が出る)。
    /// 再生位置がフレームの境目に重なっても、わずかな揺れでコマが飛ばないようにする (`steady_frame`)
    pub fn preview_time(&mut self) -> f64 {
        let pos = self.position();
        if !self.playing {
            self.shown_frame = None;
            return pos;
        }
        let range = if self.speed < 0.0 { self.frame_index(self.play_start())..=i64::MAX } else { 0..=self.frame_index(self.last_frame_before(self.play_end())) };
        let f = lemonteavideo_playback::clock::steady_frame(pos, self.fps().as_f64(), self.speed, self.shown_frame, range);
        self.shown_frame = Some(f);
        Rational::from_frames(f, self.fps()).as_f64()
    }

    /// アウト点のフレーム (範囲の最後のフレーム) の頭。表示用
    pub fn out_frame(&self) -> Option<f64> {
        self.out_point.map(|o| self.last_frame_before(o))
    }

    /// 再生位置を n フレーム動かす（矢印キー）。今のフレーム番号から数えるので、何度押しても 1 フレームずつ進む
    pub fn step_frames(&mut self, n: i64) {
        let f = (self.frame_index(self.position()) + n).max(0);
        self.seek(Rational::from_frames(f, self.fps()).as_f64());
    }

    /// マーカーを置く時刻: 秒の区切り（環境設定でフレーム単位にしたときはフレームの頭）
    pub fn marker_time(&self, t: f64) -> Rational {
        if self.marker_frames {
            self.snap(t)
        } else {
            Rational::new((t.max(0.0) + 1e-6).floor() as i64, 1)
        }
    }

    /// タイムラインのサンプリングレート（音声クリップをサンプル単位で動かすときの 1 サンプル）
    pub fn sample_rate(&self) -> u32 {
        self.seq().settings.sample_rate.max(1)
    }

    /// 秒 → 最も近いサンプルの頭（タイムラインのサンプリングレート）
    pub fn snap_sample(&self, t: f64) -> Rational {
        let sr = self.sample_rate() as i64;
        Rational::new((t.max(0.0) * sr as f64).round() as i64, sr)
    }

    /// サンプル単位で動かすクリップ (長さ `dur`) の新しい頭。ドラッグで出た時刻 `t` が、ほかのクリップの頭・終わりやマーカーに
    /// 頭か終わりで吸い付いたものなら、その時刻ちょうど (サンプルの区切りでなくても。サンプルに丸めると隣のクリップとわずかに重なるため)。
    /// それ以外は最も近いサンプルの頭
    pub fn sample_start(&self, t: f64, dur: Rational) -> Rational {
        let s = self.seq();
        let edges = s.tracks.iter().flat_map(|tr| tr.clips.iter()).flat_map(|c| [c.start, c.end()]).chain(s.markers.iter().map(|m| m.time));
        for e in edges {
            if (e.as_f64() - t).abs() < 1e-7 {
                return e;
            }
            if (e - dur).as_f64() >= 0.0 && ((e - dur).as_f64() - t).abs() < 1e-7 {
                return e - dur;
            }
        }
        self.snap_sample(t)
    }

    /// クリップをサンプル単位で動かせるか: 環境設定がオンで、どれも音声トラックのクリップ
    /// （リンクした映像も一緒に動くときはフレーム単位のまま。映像がフレームの途中に置かれないように）
    pub fn sample_movable(&self, clip_ids: &[String]) -> bool {
        let s = self.seq();
        self.audio_samples && !clip_ids.is_empty() && clip_ids.iter().all(|id| s.find_clip(id).is_some_and(|(ti, _)| s.tracks[ti].kind == TrackKind::Audio))
    }

    /// 選んだ音声クリップを `n` サンプル動かす（Alt+← / →。環境設定でサンプル単位にしたとき）。0 秒より前には出さない
    pub fn nudge_samples(&mut self, n: i64) -> Result<(), String> {
        if self.selected.is_empty() {
            return Err(tr!("動かす音声クリップを選んでください").into());
        }
        if !self.sample_movable(&self.selected) {
            return Err(tr!("サンプル単位で動かせるのは音声トラックのクリップだけです (リンクした映像も選んでいるときは、Alt+クリックで音声だけを選んでください)").into());
        }
        let s = self.seq();
        let first = self.selected.iter().filter_map(|id| s.find_clip(id).map(|(ti, ci)| s.tracks[ti].clips[ci].start)).min().unwrap_or(Rational::ZERO);
        let off = Rational::new(n, self.sample_rate() as i64).max(-first);
        self.move_clips(self.selected.clone(), off)
    }

    // ---- 編集 ----

    /// 書き出し中のシーケンスで使う素材の ID（プロジェクトのタブの「書き出し中」の印と、編集を止めるのに使う）
    pub fn export_media(&self) -> std::collections::HashSet<String> {
        self.export_lock
            .iter()
            .filter_map(|id| self.editor.project.sequence(id))
            .flat_map(|s| s.tracks.iter())
            .flat_map(|t| t.clips.iter())
            .filter_map(|c| match &c.source {
                lemonteavideo_core::ClipSource::Media { media_id, .. } => Some(media_id.clone()),
                _ => None,
            })
            .collect()
    }

    /// 書き出し中のシーケンスと、その素材の今の中身
    fn locked_snapshot(&self) -> LockedSnapshot {
        let p = &self.editor.project;
        let seqs = self.export_lock.iter().map(|id| (id.clone(), p.sequence(id).cloned())).collect();
        let media = self.export_media().into_iter().map(|id| (p.media(&id).cloned(), id)).map(|(m, id)| (id, m)).collect();
        (seqs, media)
    }

    /// 書き出し中のシーケンス・素材のどれかが変わったか（消えたのも変わったうち）
    fn locked_changed(&self, before: &LockedSnapshot) -> bool {
        let p = &self.editor.project;
        before.0.iter().any(|(id, b)| p.sequence(id) != b.as_ref()) || before.1.iter().any(|(id, b)| p.media(id) != b.as_ref())
    }

    /// 書き出し中のタイムライン（`export_lock`）を変えないか見ながら編集する。変えてしまったら取り消して断る
    fn guarded<T>(&mut self, f: impl FnOnce(&mut Editor) -> Result<T, String>) -> Result<T, String> {
        let before = self.locked_snapshot();
        // 書き出し中: 断るときに、編集の前に戻す（前に続けて動かした分（1 回の「元に戻す」にまとめたもの）までは戻さない）
        let whole = (!before.0.is_empty()).then(|| (self.editor.project.clone(), self.editor.undo_len()));
        let bp_before = self.bp_before();
        let r = f(&mut self.editor);
        if r.is_ok() && !before.0.is_empty() {
            if self.locked_changed(&before) {
                match whole {
                    Some((p, n)) => self.editor.cancel_to(p, n),
                    None => drop(self.editor.rollback()),
                }
                self.sync();
                self.lock_notice = Some(lemonteavideo_i18n::tr(EXPORT_LOCK_MSG).to_string());
                return Err(lemonteavideo_i18n::tr(EXPORT_LOCK_MSG).to_string());
            }
        }
        // 開くものが 1 つもない状態にはしない
        if r.is_ok() && self.editor.project.sequences.is_empty() {
            self.editor.rollback();
            self.sync();
            return Err(tr!("最後のタイムラインは削除できません").into());
        }
        if r.is_ok() {
            self.bp_after(&bp_before);
        }
        self.sync();
        r
    }

    pub fn apply(&mut self, cmd: Command) -> Result<Outcome, String> {
        let cmd = self.bp_filter(cmd)?;
        let set = sets(&cmd);
        let r = self.guarded(|e| e.apply(cmd).map_err(|e| e.to_string()));
        self.note_split(set && r.as_ref().is_ok_and(|o| !o.created.is_empty()));
        r
    }

    /// タイムライン設定の縦横比を変えて、ほかのタイムラインのアニメーションが写しに分かれたら、知らせる
    fn note_split(&mut self, split: bool) {
        if split {
            self.last_notice = Some(tr!("ほかのタイムラインでも使っているアニメーションは、そちらの見た目が変わらないように、写しに分けました").into());
        }
    }

    pub fn apply_merged(&mut self, cmd: Command, key: &str) -> Result<Outcome, String> {
        let cmd = self.bp_filter(cmd)?;
        self.guarded(|e| e.apply_merged(cmd, key).map_err(|e| e.to_string()))
    }

    pub fn apply_batch(&mut self, cmds: Vec<Command>) -> Result<Vec<Outcome>, String> {
        if cmds.is_empty() {
            return Ok(vec![]);
        }
        let cmds = cmds.into_iter().map(|c| self.bp_filter(c)).collect::<Result<Vec<_>, _>>()?;
        let set: Vec<bool> = cmds.iter().map(sets).collect();
        let r = self.guarded(|e| e.apply_batch(cmds).map_err(|e| e.to_string()));
        self.note_split(r.as_ref().is_ok_and(|v| set.iter().zip(v).any(|(s, o)| *s && !o.created.is_empty())));
        r
    }

    /// `Editor::apply_batch_merged`
    pub fn apply_batch_merged(&mut self, cmds: Vec<Command>, key: &str) -> Result<Vec<Outcome>, String> {
        let cmds = cmds.into_iter().map(|c| self.bp_filter(c)).collect::<Result<Vec<_>, _>>()?;
        self.guarded(|e| e.apply_batch_merged(cmds, key).map_err(|e| e.to_string()))
    }

    /// タイムラインがビットパーフェクトか
    pub fn is_bitperfect(&self, timeline_id: &str) -> bool {
        self.editor.project.sequence(timeline_id).is_some_and(|s| s.settings.audio_processing == lemonteavideo_core::AudioProcessing::BitPerfect)
    }

    /// ビットパーフェクトのタイムラインと、そのクリップ (ID → 音声のクリップなら (素材かグループ, ストリーム, 使う範囲))。
    /// 操作のあとに、新しく置いたクリップと、切った・削ったクリップの残り (同じ素材で、元のクリップの範囲が変わったもの) を見分ける
    pub(crate) fn bp_before(&self) -> BpBefore {
        let clips = self
            .editor
            .project
            .sequences
            .iter()
            .filter(|s| s.settings.audio_processing == lemonteavideo_core::AudioProcessing::BitPerfect)
            .map(|s| {
                let clips = s
                    .tracks
                    .iter()
                    .flat_map(|t| t.clips.iter().map(move |c| (t, c)))
                    .map(|(t, c)| {
                        let src = match &c.source {
                            ClipSource::Media { media_id, stream_index } if t.kind == TrackKind::Audio => Some((media_id.clone(), *stream_index, c.source_in, c.duration)),
                            ClipSource::Sequence { timeline_id, .. } if t.kind == TrackKind::Audio => Some((timeline_id.clone(), None, c.source_in, c.duration)),
                            _ => None,
                        };
                        (c.id.clone(), src)
                    })
                    .collect();
                (s.id.clone(), clips)
            })
            .collect();
        BpBefore { clips, priority: self.bp_priorities() }
    }

    /// ビットパーフェクトのタイムラインで選んである、優先する音声ファイル: (タイムライン, 素材, サンプリングレート)
    fn bp_priorities(&self) -> Vec<(String, String, u32)> {
        let p = &self.editor.project;
        p.sequences
            .iter()
            .filter(|s| s.settings.audio_processing == lemonteavideo_core::AudioProcessing::BitPerfect)
            .filter_map(|s| Some((s.id.clone(), s.settings.audio_priority.clone().filter(|m| p.media(m).is_some())?, s.settings.sample_rate.max(1))))
            .collect()
    }

    /// 編集のあと、ビットパーフェクトのタイムラインの音声のクリップを条件に合わせる（直前の操作に足すので、取り消すと一緒に戻る）
    pub(crate) fn bp_after(&mut self, before: &BpBefore) {
        // 優先する音声ファイルを選んだ (選んだままレートを変えた・ビットパーフェクトにしたときも)
        for (sid, media, rate) in self.bp_priorities() {
            if !before.priority.contains(&(sid.clone(), media.clone(), rate)) {
                self.bp_apply_priority(&sid, &media, rate);
            }
        }
        self.bp_disable_placed(&before.clips);
    }

    /// ビットパーフェクトのタイムライン `sid` で、音声ファイル `media` を優先する: そのクリップを有効にし、一緒に使えないほかの音声のクリップを無効にする
    fn bp_apply_priority(&mut self, sid: &str, media: &str, rate: u32) {
        use lemonteavideo_render::bitperfect::media_format;
        let p = &self.editor.project;
        if let Err(e) = media_format(p, media, None, rate) {
            self.lock_notice = Some(tf!("優先する音声ファイルを使えません: {}", format!("{}: {e}", media_name(p, media))));
            return;
        }
        let on = self.bp_clips_of(sid, media);
        let off: Vec<String> = self.bp_conflicts(sid, rate, &on, media_format(p, media, None, rate).ok().as_ref()).into_iter().map(|c| c.id).collect();
        let n = off.len();
        for (clip_ids, disabled) in [(off, true), (on, false)] {
            if !clip_ids.is_empty() && self.editor.apply_amend(Command::SetClipDisabled { timeline_id: sid.to_string(), clip_ids, disabled }).is_err() {
                return;
            }
        }
        if n > 0 {
            self.lock_notice = Some(tf!("音声ファイルを優先し、一緒に使えないほかの音声のクリップを {n} 個無効にしました (映像はそのまま)"));
        }
    }

    /// タイムライン `sid` の音声トラックにある、素材 `media` のクリップ
    fn bp_clips_of(&self, sid: &str, media: &str) -> Vec<String> {
        let Some(seq) = self.editor.project.sequence(sid) else { return Vec::new() };
        let audio = seq.tracks.iter().filter(|t| t.kind == TrackKind::Audio).flat_map(|t| t.clips.iter());
        audio.filter(|c| matches!(&c.source, ClipSource::Media { media_id, .. } if media_id == media)).map(|c| c.id.clone()).collect()
    }

    /// 編集中のタイムラインを、サンプリングレート `rate` で音声ファイル `media` を優先するようにすると無効になる、ほかの音声のクリップの数。
    /// 音声ファイルを使えなければその理由
    pub fn bp_priority_conflicts(&self, media: &str, rate: u32) -> Result<usize, String> {
        let f = lemonteavideo_render::bitperfect::media_format(&self.editor.project, media, None, rate)?;
        Ok(self.bp_conflicts(&self.seq_id, rate, &self.bp_clips_of(&self.seq_id, media), Some(&f)).len())
    }

    /// ビットパーフェクトのタイムラインに新しく置いた音声のクリップのうち、条件 (非圧縮・可逆圧縮、サンプリングレートがタイムラインと同じ、
    /// 深度・チャンネル数がほかの音と同じ) に合わないものを無効にする（直前の操作に足すので、取り消すと一緒に戻る）。
    /// 動画の素材なら音声のクリップだけを無効にする（映像はそのまま）。
    /// ビットパーフェクトにする前から置いてあるクリップと、同じ素材を切った・写したクリップは変えない（今まで通り警告だけ）。
    /// 音声ファイルを初めて置いて、ほかの音声かタイムラインのレートとぶつかるときは、音声ファイルを優先するか聞く (`bp_audio_ask`)。
    /// 優先する音声ファイルを選んであるか、音声ファイルがもうあるタイムラインでは、聞かずに音声ファイルを優先する (`bp_placed_conflicts`)
    fn bp_disable_placed(&mut self, before: &[(String, BpClips)]) {
        use lemonteavideo_render::bitperfect::media_format;
        let mut notes = Vec::new();
        let mut count = 0;
        for (sid, ids) in before {
            if !self.is_bitperfect(sid) {
                continue;
            }
            let p = &self.editor.project;
            let seq = p.sequence(sid).unwrap();
            let rate = seq.settings.sample_rate.max(1);
            let mut placed = Vec::new();
            let mut placed_groups = Vec::new();
            let mut existing = Vec::new();
            for t in seq.tracks.iter().filter(|t| t.kind == TrackKind::Audio) {
                for c in &t.clips {
                    if c.disabled {
                        continue;
                    }
                    let new = !ids.contains_key(&c.id);
                    match &c.source {
                        ClipSource::Media { media_id, stream_index } if new => placed.push((c.start, c.id.clone(), media_id.clone(), *stream_index)),
                        ClipSource::Media { media_id, stream_index } => existing.push((media_id.clone(), *stream_index)),
                        ClipSource::Sequence { timeline_id, .. } if new => placed_groups.push((c.id.clone(), timeline_id.clone())),
                        _ => {}
                    }
                }
            }
            if placed.is_empty() && placed_groups.is_empty() {
                continue;
            }
            // 切った・削った元のクリップ (この操作で消えたか範囲が変わった) の素材: その残りのクリップは前からのものとして変えない
            let now: std::collections::HashMap<&str, (Rational, Rational)> = seq.tracks.iter().flat_map(|t| t.clips.iter()).map(|c| (c.id.as_str(), (c.source_in, c.duration))).collect();
            let cut_from: Vec<(String, Option<u32>)> = ids
                .iter()
                .filter_map(|(id, src)| src.as_ref().map(|s| (id, s)))
                .filter(|(id, (_, _, si, d))| now.get(id.as_str()) != Some(&(*si, *d)))
                .map(|(_, (m, st, _, _))| (m.clone(), *st))
                .collect();
            // 新しく置いたクリップ (切った残りを除く)
            let fresh: Vec<String> = placed
                .iter()
                .filter(|(_, _, m, st)| !cut_from.contains(&(m.clone(), *st)))
                .map(|(_, id, ..)| id.clone())
                .chain(placed_groups.iter().filter(|(_, g)| !cut_from.contains(&(g.clone(), None))).map(|(id, _)| id.clone()))
                .collect();
            // タイムライン設定で選んだ、優先する音声ファイルとその形式 (使えないものは、選んでいないのと同じに扱う)
            let priority: Option<(String, BpFormat)> = seq.settings.audio_priority.as_ref().and_then(|m| Some((m.clone(), media_format(p, m, None, rate).ok()?)));
            // 音声ファイルがまだないタイムラインに初めて置いた、非圧縮・可逆圧縮の音声ファイルのレートと形式 (いくつかあれば、
            // タイムラインのレートに合うもの、なければ最初のもの)。動画の素材の音声は、PCM・可逆圧縮でも音声ファイルに数えない
            let audio_file = |m: &str| is_audio_file(p, m);
            placed.sort_by(|a, b| a.0.cmp(&b.0));
            let first: Option<(u32, BpFormat)> = if priority.is_some() || existing.iter().any(|(m, _)| audio_file(m)) {
                None
            } else {
                let usable: Vec<(u32, BpFormat)> = placed
                    .iter()
                    .filter(|(_, _, m, st)| audio_file(m) && !cut_from.contains(&(m.clone(), *st)))
                    .filter_map(|(_, _, m, st)| {
                        let r = lemonteavideo_render::bitperfect::lossless_rate(p, m, *st)?;
                        Some((r, media_format(p, m, *st, r).ok()?))
                    })
                    .collect();
                usable.iter().find(|(r, _)| *r == rate).or(usable.first()).cloned()
            };
            // 動画などと一緒に置いたときは、ほかの音声を先に調べる (優先しないと答えたら、ほかの音声が残るように)
            if first.is_some() {
                placed.sort_by_key(|(_, _, m, _)| audio_file(m));
            }
            // 優先するか聞く音声ファイルのクリップ・名前と、そのうち今の条件に合わないものの理由
            let mut keep = Vec::new();
            let mut names = Vec::new();
            let mut keep_off = Vec::new();
            // 基準の形式: 優先する音声ファイルか、前から置いてある、条件に合う音
            let mut reference = priority.as_ref().map(|x| x.1.clone()).or_else(|| existing.iter().find_map(|(m, st)| media_format(p, m, *st, rate).ok()));
            let mut off = Vec::new();
            for (_, id, m, st) in placed {
                if cut_from.contains(&(m.clone(), st)) {
                    continue;
                }
                let why = match (media_format(p, &m, st, rate), &reference) {
                    (Err(e), _) => Some(e),
                    (Ok(f), Some(r)) => bp_format_differs(&f, r),
                    (Ok(f), None) => {
                        reference = Some(f);
                        None
                    }
                };
                let name = media_name(p, &m);
                let asked = first.as_ref().is_some_and(|(r, f)| audio_file(&m) && media_format(p, &m, st, *r).is_ok_and(|x| bp_format_differs(&x, f).is_none()));
                if asked {
                    keep.push(id.clone());
                    if !names.contains(&name) {
                        names.push(name.clone());
                    }
                }
                if let Some(w) = why {
                    if asked { &mut keep_off } else { &mut notes }.push(format!("{name}: {w}"));
                    off.push(id);
                }
            }
            if first.is_none() {
                notes.extend(self.bp_placed_conflicts(sid, rate, priority.as_ref(), &fresh, &mut off));
            }
            if !off.is_empty() {
                let n = off.len() - keep_off.len();
                if self.editor.apply_amend(Command::SetClipDisabled { timeline_id: sid.clone(), clip_ids: off, disabled: true }).is_err() {
                    notes.truncate(notes.len() - n);
                    continue;
                }
                count += n;
            }
            let Some((r, f)) = first else { continue };
            let format = bp_format_label(&f, r);
            let others = self.bp_conflicts(sid, r, &keep, None).len();
            if (r != rate || others > 0) && !self.bp_audio_declined.contains(&(sid.clone(), format.clone())) {
                self.bp_audio_ask = Some(BpAudioAsk { timeline_id: sid.clone(), from: rate, rate: r, format, clip_ids: keep, names, others, off: keep_off });
            } else {
                count += keep_off.len();
                notes.append(&mut keep_off);
            }
        }
        self.bp_note_disabled(count, notes);
    }

    /// ビットパーフェクトのタイムライン `sid` にクリップ `fresh` を新しく置いたとき、音声ファイルを優先して無効にするクリップを `off`
    /// (条件に合わず無効にするクリップ) に足し、その理由を返す:
    /// - タイムライン設定で選んだ音声ファイル (`priority`) を置いた: それと一緒に使えないほかの音声すべて
    /// - ほかのものを置いた: 選んだ音声ファイルと一緒に使えないものと、動画・グループ・マルチカメラの音声で、音声ファイルと同じ時間に鳴るもの
    ///   か形式が違うもの (「優先しない」と答えた形式の音声ファイルは数えない)
    fn bp_placed_conflicts(&self, sid: &str, rate: u32, priority: Option<&(String, BpFormat)>, fresh: &[String], off: &mut Vec<String>) -> Vec<String> {
        let p = &self.editor.project;
        let Some(seq) = p.sequence(sid) else { return Vec::new() };
        let mut notes = Vec::new();
        let mut add = |c: BpConflict, off: &mut Vec<String>| {
            if !off.contains(&c.id) {
                notes.push(c.note);
                off.push(c.id);
            }
        };
        let enabled: Vec<(&Clip, &String, Option<u32>)> = seq
            .tracks
            .iter()
            .filter(|t| t.kind == TrackKind::Audio)
            .flat_map(|t| t.clips.iter())
            .filter(|c| !c.disabled)
            .filter_map(|c| match &c.source {
                ClipSource::Media { media_id, stream_index } => Some((c, media_id, *stream_index)),
                _ => None,
            })
            .collect();
        if let Some((media, format)) = priority {
            let keep: Vec<String> = enabled.iter().filter(|(_, m, _)| *m == media).map(|(c, ..)| c.id.clone()).collect();
            let placed = keep.iter().any(|id| fresh.contains(id));
            self.bp_conflicts(sid, rate, &keep, Some(format)).into_iter().filter(|c| placed || fresh.contains(&c.id)).for_each(|c| add(c, off));
        }
        let usable = |m: &str, st: Option<u32>| {
            lemonteavideo_render::bitperfect::media_format(p, m, st, rate).is_ok_and(|f| !self.bp_audio_declined.contains(&(sid.to_string(), bp_format_label(&f, rate))))
        };
        let files: Vec<&(&Clip, &String, Option<u32>)> = enabled.iter().filter(|(_, m, _)| is_audio_file(p, m)).collect();
        let keep: Vec<String> = files.iter().filter(|(c, m, st)| !off.contains(&c.id) && usable(m, *st)).map(|(c, ..)| c.id.clone()).collect();
        if !keep.is_empty() {
            let file = |id: &String| files.iter().any(|(c, ..)| &c.id == id);
            self.bp_conflicts(sid, rate, &keep, None).into_iter().filter(|c| fresh.contains(&c.id) && !file(&c.id)).for_each(|c| add(c, off));
        }
        notes
    }

    /// 条件に合わない音声のクリップを `count` 個無効にしたことと、その理由を下の欄に知らせる
    fn bp_note_disabled(&mut self, count: usize, mut notes: Vec<String>) {
        if !notes.is_empty() {
            notes.dedup();
            self.lock_notice = Some(tf!(
                "ビットパーフェクトの条件に合わない音声のクリップを {} 個無効にしました (映像はそのまま): {}",
                count,
                notes.iter().take(3).cloned().collect::<Vec<_>>().join(tr!("、")) + if notes.len() > 3 { tr!(" ほか") } else { "" }
            ));
        }
    }

    /// 音声ファイルを優先するかの確認 (`bp_audio_ask`) に答える。優先するなら、タイムラインのレートを音声ファイルに合わせ、
    /// 一緒に使えないほかの音声のクリップを無効にして、音声ファイルのクリップを有効にする (1 つの取り消しで戻る)。
    /// 優先しないなら置いたときのまま (条件に合わない音声ファイルのクリップは無効) で、同じ形式は聞き直さない
    pub fn answer_bp_audio(&mut self, accept: bool) -> Result<(), String> {
        let r = self.answer_bp_audio_inner(accept);
        // クリップの有効・無効は取り消しの同じ 1 段に足している（`apply_amend`）ので、再生・表示の側にも渡す
        self.sync();
        r
    }

    fn answer_bp_audio_inner(&mut self, accept: bool) -> Result<(), String> {
        let Some(a) = self.bp_audio_ask.take() else { return Ok(()) };
        if !accept {
            self.bp_note_disabled(a.off.len(), a.off);
            self.bp_audio_declined.insert((a.timeline_id, a.format));
            return Ok(());
        }
        let Some(seq) = self.editor.project.sequence(&a.timeline_id) else { return Ok(()) };
        // まだある (消されていない) クリップだけ
        let ids: Vec<String> = a.clip_ids.into_iter().filter(|id| seq.find_clip(id).is_some()).collect();
        if ids.is_empty() {
            return Ok(());
        }
        let others: Vec<String> = self.bp_conflicts(&a.timeline_id, a.rate, &ids, None).into_iter().map(|c| c.id).collect();
        let n = others.len();
        let rate_changed = seq.settings.sample_rate != a.rate;
        if !rate_changed && n == 0 {
            return Ok(());
        }
        // タイムライン設定の「優先する音声ファイル」にも選ぶ (いくつかのファイルを一緒に置いたときは自動のまま)
        let mut files: Vec<&String> = ids
            .iter()
            .filter_map(|id| seq.find_clip(id))
            .filter_map(|(ti, ci)| match &seq.tracks[ti].clips[ci].source {
                ClipSource::Media { media_id, .. } => Some(media_id),
                _ => None,
            })
            .collect();
        files.dedup();
        let mut st = seq.settings.clone();
        st.sample_rate = a.rate;
        if let [m] = files[..] {
            st.audio_priority = Some(m.clone());
        }
        let mut cmds = Vec::new();
        if st != seq.settings {
            cmds.push(Command::SetTimelineSettings { timeline_id: a.timeline_id.clone(), settings: st, adjust: None });
        }
        if n > 0 {
            cmds.push(Command::SetClipDisabled { timeline_id: a.timeline_id.clone(), clip_ids: others, disabled: true });
        }
        self.apply_batch(cmds)?;
        self.editor.apply_amend(Command::SetClipDisabled { timeline_id: a.timeline_id, clip_ids: ids, disabled: false }).map_err(|e| e.to_string())?;
        self.lock_notice = Some(match (rate_changed, n) {
            (true, 0) => tf!("サンプリングレートを {} Hz にしました", a.rate),
            (true, _) => tf!("サンプリングレートを {} Hz にし、一緒に使えないほかの音声のクリップを {n} 個無効にしました (映像はそのまま)", a.rate),
            (false, _) => tf!("音声ファイルを優先し、一緒に使えないほかの音声のクリップを {n} 個無効にしました (映像はそのまま)"),
        });
        Ok(())
    }

    /// ビットパーフェクトのタイムライン `sid` をレート `rate` にして `keep` の音声を優先するとき、一緒に使えない有効な音声のクリップ
    /// (`keep` を除く): 形式 (基準は `format`。なければ `keep` の最初の音声) が合わないものと、`keep` と同じ時間に鳴るもの。
    /// グループ・マルチカメラは中で実際に鳴る素材を調べる。重なりでは、ミュートしたトラック・クリップは鳴らないので数えない
    fn bp_conflicts(&self, sid: &str, rate: u32, keep: &[String], format: Option<&BpFormat>) -> Vec<BpConflict> {
        use lemonteavideo_render::bitperfect::media_format;
        let p = &self.editor.project;
        let Some(seq) = p.sequence(sid) else { return Vec::new() };
        let audio = || seq.tracks.iter().filter(|t| t.kind == TrackKind::Audio).flat_map(|t| t.clips.iter().map(move |c| (t, c)));
        // グループの中で鳴る素材 (グループがあるときだけ、タイムラインを 1 回調べる)
        let sounds = std::cell::OnceCell::new();
        let inner = |t: &lemonteavideo_core::Track, from: Rational, to: Rational| -> Vec<(String, Option<u32>)> {
            let sounds = sounds.get_or_init(|| lemonteavideo_render::bitperfect::TrackSounds::new(p, sid));
            let mut v: Vec<_> = sounds.between(&t.id, from, to).map(|(m, st)| (m.to_string(), st)).collect();
            v.sort();
            v.dedup();
            v
        };
        let kept = || audio().filter(|(_, c)| keep.contains(&c.id));
        let reference = format.cloned().or_else(|| {
            kept().find_map(|(_, c)| match &c.source {
                ClipSource::Media { media_id, stream_index } => media_format(p, media_id, *stream_index, rate).ok(),
                _ => None,
            })
        });
        let spans: Vec<(Rational, Rational)> = kept().filter(|(t, c)| !t.muted && !c.muted).map(|(_, c)| (c.start, c.end())).collect();
        audio()
            .filter(|(_, c)| !c.disabled && !keep.contains(&c.id))
            .filter_map(|(t, c)| {
                let (name, group) = match &c.source {
                    ClipSource::Media { media_id, .. } => (media_name(p, media_id), false),
                    ClipSource::Sequence { timeline_id, .. } => (p.sequence(timeline_id)?.name.clone(), true),
                    _ => return None,
                };
                let overlaps = !t.muted
                    && !c.muted
                    && spans.iter().any(|(a, b)| {
                        let (from, to) = (c.start.max(*a), c.end().min(*b));
                        from < to && (!group || !inner(t, from, to).is_empty())
                    });
                if overlaps {
                    return Some(BpConflict { id: c.id.clone(), note: tf!("{name}: 音声ファイルと同じ時間に鳴ります (音声ファイルを優先)") });
                }
                let sources = match &c.source {
                    ClipSource::Media { media_id, stream_index } => vec![(media_id.clone(), *stream_index)],
                    _ => inner(t, c.start, c.end()),
                };
                let why = sources.iter().find_map(|(m, st)| match media_format(p, m, *st, rate) {
                    Err(e) => Some(e),
                    Ok(f) => bp_format_differs(&f, reference.as_ref()?),
                })?;
                Some(BpConflict { id: c.id.clone(), note: format!("{name}: {why}") })
            })
            .collect()
    }

    /// ビットパーフェクトのタイムラインで、音を変える操作（音量・フェード・トランジション・速度・パン・ラウドネス・音声のプラグインを足す）を断る。
    /// 外す・0 dB に戻すなど、素材の音のままに近づける操作はできる。条件に合わない音声のクリップは有効にしない（ほかのクリップだけ有効にする）
    fn bp_filter(&mut self, cmd: Command) -> Result<Command, String> {
        let why = tr!("ビットパーフェクトのタイムラインでは");
        let tid = match &cmd {
            Command::SetClipGain { timeline_id, .. }
            | Command::SetClipTransition { timeline_id, .. }
            | Command::SetClipSpeed { timeline_id, .. }
            | Command::SetClipDuration { timeline_id, fit_speed: true, .. }
            | Command::SetClipPan { timeline_id, .. }
            | Command::SetClipLoudness { timeline_id, .. }
            | Command::SetClipPlugins { timeline_id, .. }
            | Command::SetTrackPlugins { timeline_id, .. }
            | Command::SetTimelinePlugins { timeline_id, .. }
            | Command::SetTrack { timeline_id, .. }
            | Command::SetClipDisabled { timeline_id, .. }
            | Command::SetTimelineSettings { timeline_id, .. } => timeline_id.clone(),
            _ => return Ok(cmd),
        };
        if !self.is_bitperfect(&tid) {
            return Ok(cmd);
        }
        let p = &self.editor.project;
        let seq = p.sequence(&tid).unwrap();
        let audio_clip = |id: &str| seq.find_clip(id).is_some_and(|(ti, _)| seq.tracks[ti].kind == TrackKind::Audio);
        let enabled = |l: &[lemonteavideo_core::plugin::PluginEffect]| l.iter().filter(|e| e.enabled).count();
        let more = |old: &[lemonteavideo_core::plugin::PluginEffect], new: &[lemonteavideo_core::plugin::PluginEffect]| new.len() > old.len() || enabled(new) > enabled(old);
        let refuse = match &cmd {
            Command::SetClipGain { gain_db, .. } if *gain_db != 0.0 => Some(tr!("音量を変えられません (0 dB のまま)")),
            Command::SetTrack { gain_db: Some(g), .. } if *g != 0.0 => Some(tr!("トラックの音量を変えられません (0 dB のまま)")),
            Command::SetClipTransition { audio: true, transition: Some(_), .. } => Some(tr!("音声のフェード・トランジションは付けられません")),
            Command::SetClipSpeed { clip_ids, speed, .. } if *speed != Rational::integer(1) && clip_ids.iter().any(|c| audio_clip(c)) => Some(tr!("音声のクリップの速度は変えられません (100% のまま)")),
            Command::SetClipDuration { clip_ids, duration, relative, follow, linked, .. } => {
                use lemonteavideo_core::lengths::{self, LengthBy, LengthFollow};
                let by = if *relative { LengthBy::Add(*duration) } else { LengthBy::To(*duration) };
                let plan = lengths::plan(p, &tid, clip_ids, by, follow.unwrap_or(LengthFollow::Ripple), *linked, true);
                plan.is_some_and(|x| x.speeds.iter().any(|s| audio_clip(&s.clip_id))).then(|| tr!("音声のクリップの速度は変えられません (100% のまま)"))
            }
            Command::SetClipPan { pan: Some(_), .. } => Some(tr!("パンは使えません (素材のチャンネルのまま)")),
            Command::SetClipLoudness { target: Some(_), .. } => Some(tr!("ラウドネスを揃える設定は使えません (音量が変わります)")),
            Command::SetClipPlugins { audio: true, clip_id, effects, .. } if seq.find_clip(clip_id).is_none_or(|(ti, ci)| more(&seq.tracks[ti].clips[ci].audio_plugins, effects)) => {
                Some(tr!("音声のプラグインのエフェクトは足せません (外すことはできます)"))
            }
            Command::SetTrackPlugins { track_id, effects, .. } if seq.tracks.iter().find(|t| &t.id == track_id).is_none_or(|t| more(&t.audio_plugins, effects)) => {
                Some(tr!("音声のプラグインのエフェクトは足せません (外すことはできます)"))
            }
            Command::SetTimelinePlugins { effects, .. } if more(&seq.settings.audio_plugins, effects) => Some(tr!("音声のプラグインのエフェクトは足せません (外すことはできます)")),
            // ビットパーフェクトのまま、全体のラウドネス・ピークを抑えるを入れる
            Command::SetTimelineSettings { settings, .. }
                if settings.audio_processing == lemonteavideo_core::AudioProcessing::BitPerfect
                    && ((settings.loudness.target_lufs.is_some() && seq.settings.loudness.target_lufs.is_none()) || (settings.loudness.peak_db.is_some() && seq.settings.loudness.peak_db.is_none())) =>
            {
                Some(tr!("全体のラウドネスを揃える・ピークを抑えるは使えません (音が変わります)"))
            }
            _ => None,
        };
        if let Some(r) = refuse {
            return Err(format!("{why}{r}"));
        }
        // 条件に合わない音声のクリップは有効にしない
        if let Command::SetClipDisabled { timeline_id, clip_ids, disabled: false } = &cmd {
            let rate = seq.settings.sample_rate.max(1);
            let mut keep = Vec::new();
            let mut bad = Vec::new();
            for id in clip_ids {
                let src = seq.find_clip(id).map(|(ti, ci)| (&seq.tracks[ti], &seq.tracks[ti].clips[ci]));
                match src {
                    Some((t, c)) if t.kind == TrackKind::Audio => match &c.source {
                        ClipSource::Media { media_id, stream_index } => match lemonteavideo_render::bitperfect::media_format(p, media_id, *stream_index, rate) {
                            Ok(_) => keep.push(id.clone()),
                            Err(e) => bad.push(format!("{}: {e}", media_name(p, media_id))),
                        },
                        _ => keep.push(id.clone()),
                    },
                    _ => keep.push(id.clone()),
                }
            }
            if !bad.is_empty() {
                bad.dedup();
                let msg = tf!("{why}条件に合わない音声のクリップは有効にできません: {}", bad.join(tr!("、")));
                if keep.is_empty() {
                    return Err(msg);
                }
                self.lock_notice = Some(msg);
                return Ok(Command::SetClipDisabled { timeline_id: timeline_id.clone(), clip_ids: keep, disabled: false });
            }
        }
        Ok(cmd)
    }

    /// 取り消し・やり直しが書き出し中のタイムラインを変えるなら、戻して断る
    fn guarded_step(&mut self, undo: bool) -> bool {
        let before = self.locked_snapshot();
        let r = if undo { self.editor.undo() } else { self.editor.redo() };
        if r && !before.0.is_empty() {
            if self.locked_changed(&before) {
                if undo {
                    self.editor.redo();
                } else {
                    self.editor.undo();
                }
                self.sync();
                self.lock_notice = Some(lemonteavideo_i18n::tr(EXPORT_LOCK_MSG).to_string());
                return false;
            }
        }
        self.sync();
        r
    }

    pub fn undo(&mut self) -> bool {
        self.guarded_step(true)
    }

    pub fn redo(&mut self) -> bool {
        self.guarded_step(false)
    }

    /// 編集を再生エンジンへ反映する
    pub fn sync(&mut self) {
        if self.editor.revision == self.arc_rev {
            return;
        }
        self.arc_rev = self.editor.revision;
        let mut back = None;
        crate::own_tr::note(&self.editor.project);
        // 消えたシーケンスのタブを閉じる
        let p = &self.editor.project;
        self.open_seqs.retain(|id| p.sequence(id).is_some());
        if p.sequence(&self.seq_id).is_none() {
            // 新しく作ったタイムラインを取り消したなど: 直前に見ていたタブへ戻り、再生位置・表示・イン点とアウト点も戻す
            let last = self.last_seq.take().filter(|id| p.sequence(id).is_some());
            if let Some(s) = last.or_else(|| self.open_seqs.first().cloned()).or_else(|| p.sequences.first().map(|s| s.id.clone())) {
                self.seq_id = s;
                self.seq_gen += 1;
                self.selected_markers.clear();
                self.selected_transitions.clear();
                back = self.seq_views.get(&self.seq_id).copied();
            }
        }
        if !self.open_seqs.contains(&self.seq_id) {
            self.open_seqs.push(self.seq_id.clone());
        }
        // 消えたクリップの選択を外す
        if !self.selected.is_empty() {
            let ids: std::collections::HashSet<String> = self.seq().tracks.iter().flat_map(|t| t.clips.iter().map(|c| c.id.clone())).collect();
            self.selected.retain(|c| ids.contains(c));
        }
        self.arc = Arc::new(self.editor.project.clone());
        if let Some(a) = &self.audio {
            a.set_project(self.arc.clone(), &self.seq_id);
        }
        if let Some(v) = back {
            self.view_start = v.view_start;
            self.px_per_sec = v.px_per_sec;
            self.in_point = v.in_point;
            self.out_point = v.out_point;
            self.seek(v.pos);
        }
    }

    /// 表示の版（編集した・シーケンスを切り替えたら変わる）
    pub fn revision(&self) -> u64 {
        // プロジェクトごとに違う値から始める (0 からだと、別のプロジェクトを開いたときに前のプロジェクトの同じ番号の
        // 覚え (プレビュー・波形・無音の区間など) を使ってしまう)
        (self.id << 28).wrapping_add(self.arc_rev).wrapping_add(self.seq_gen << 40).wrapping_add(self.render_gen << 52)
    }

    /// 編集するシーケンスを切り替える（タブを開く）。表示位置・再生位置はシーケンスごとに覚えておく
    pub fn switch_seq(&mut self, id: &str) {
        if id == self.seq_id || self.editor.project.sequence(id).is_none() {
            return;
        }
        self.set_playing(false);
        let cur = SeqView { view_start: self.view_start, px_per_sec: self.px_per_sec, pos: self.position(), in_point: self.in_point, out_point: self.out_point };
        self.seq_views.insert(self.seq_id.clone(), cur);
        self.last_seq = Some(std::mem::replace(&mut self.seq_id, id.to_string()));
        if !self.open_seqs.iter().any(|s| s == id) {
            self.open_seqs.push(id.to_string());
        }
        self.selected.clear();
        self.selected_track = None;
        self.selected_markers.clear();
        self.selected_transitions.clear();
        self.seq_gen += 1;
        // 再生エンジンに新しいシーケンスを渡す
        self.arc_rev = u64::MAX;
        self.sync();
        match self.seq_views.get(id).copied() {
            Some(v) => {
                self.view_start = v.view_start;
                self.px_per_sec = v.px_per_sec;
                self.in_point = v.in_point;
                self.out_point = v.out_point;
                self.seek(v.pos);
            }
            None => {
                self.in_point = None;
                self.out_point = None;
                self.zoom_to_fit(1200.0);
                self.seek(self.saved_pos.get(id).copied().unwrap_or(0.0));
            }
        }
    }

    /// シーケンスのタブを閉じる（シーケンスは消さない。最後の 1 つは閉じない）
    pub fn close_seq_tab(&mut self, id: &str) {
        if self.open_seqs.len() <= 1 {
            return;
        }
        let i = self.open_seqs.iter().position(|s| s == id);
        if let Some(i) = i {
            if self.seq_id == id {
                let next = self.open_seqs[if i > 0 { i - 1 } else { 1 }].clone();
                self.switch_seq(&next);
            }
            self.open_seqs.retain(|s| s != id);
        }
    }

    /// 新しいシーケンスを作って開く（今のシーケンスと同じ設定 (色拡張・編集拡張は環境設定の既定)、Video 1〜3 / Audio 1〜3。`NEW_TIMELINE_TRACKS`）
    pub fn new_sequence(&mut self) -> Result<String, String> {
        let n = self.editor.project.sequences.len() + 1;
        let mut settings = self.seq().settings.clone();
        settings.color_extended = self.new_color_extended;
        settings.edit_extended = self.new_edit_extended;
        // 優先する音声ファイルは、このタイムラインの曲の選択なので引き継がない
        settings.audio_priority = None;
        // 元に戻すのが 1 回で済むように、トラックも同じ操作で足す (番号は次に付くもの)
        let id = format!("s{}", self.editor.project.next_id);
        let mut cmds = vec![Command::CreateTimeline { name: tf!("タイムライン {n}"), settings: Some(settings) }];
        for (k, n) in NEW_TIMELINE_TRACKS {
            cmds.push(Command::AddTrack { timeline_id: id.clone(), kind: k, name: k.default_name(n) });
        }
        let id = self.apply_batch(cmds)?[0].created[0].clone();
        self.switch_seq(&id);
        Ok(id)
    }

    /// 選択中のクリップ（リンクしたものも）をネストにまとめる
    pub fn nest_selected(&mut self) -> Result<String, String> {
        let mut ids: Vec<String> = Vec::new();
        for c in self.selected.clone() {
            for l in self.linked_with(&c) {
                if !ids.contains(&l) {
                    ids.push(l);
                }
            }
        }
        if ids.is_empty() {
            return Err(tr!("グループにまとめるクリップを選んでください").into());
        }
        let n = self.editor.project.sequences.iter().filter(|s| s.name.starts_with(tr!("グループ"))).count() + 1;
        let name = tf!("グループ {n}");
        let o = self.apply(Command::GroupClips { timeline_id: self.seq_id.clone(), clip_ids: ids.clone(), name: name.clone() })?;
        // 映像と音声のグループのクリップ (リンクしている) を両方選ぶ
        self.select_clips(self.linked_with(&o.created[1]));
        Ok(tf!("{} 個のクリップをグループ「{name}」にまとめました (「プロジェクト」パネルのグループをダブルクリックで中を開く)", ids.len()))
    }

    /// 今の画面の状態 (開いているタブ・選んでいるクリップ・再生位置) をプロジェクトに入れる (保存・自動保存の直前に)
    pub fn store_view(&mut self) {
        self.editor.project.view = Some(self.view_state());
    }

    /// 今の画面の状態
    pub fn view_state(&self) -> lemonteavideo_core::project::ViewState {
        // 再生位置: 前に出しているタブは今の位置、ほかは最後に見ていた位置 (まだ見ていなければ保存されていた位置)
        let playheads = self.editor.project.sequences.iter().filter_map(|s| {
            let t = if s.id == self.seq_id { self.position() } else { self.seq_views.get(&s.id).map(|v| v.pos).or_else(|| self.saved_pos.get(&s.id).copied())? };
            let fps = s.settings.frame_rate;
            let f = frame_of(t, fps.as_f64());
            (f > 0).then(|| (s.id.clone(), Rational::from_frames(f, fps)))
        });
        lemonteavideo_core::project::ViewState {
            open_timelines: self.open_seqs.clone(),
            current: self.seq_id.clone(),
            selected_clips: self.selected.clone(),
            playheads: playheads.collect(),
            extra: self.editor.project.view.as_ref().map(|v| v.extra.clone()).unwrap_or_default(),
        }
    }

    /// ファイルの日時（最後に開いた・保存したとき）
    pub fn saved_at(&self) -> Option<SystemTime> {
        self.file_mtime
    }

    /// 自動保存 (日時 `at`) から復元した。その後に保存されたファイルなら、上書きの前に確かめる
    pub fn restored_from(&mut self, at: Option<SystemTime>) {
        if at.is_some() {
            self.file_mtime = at;
        }
    }

    pub fn save(&mut self) -> anyhow::Result<()> {
        let Some(path) = self.path.clone() else { anyhow::bail!(tr!("保存先が決まっていません (名前を付けて保存してください)")) };
        if self.newer_file {
            anyhow::bail!(tr!("新しい版で作られたファイルのため上書き保存しません。名前を付けて保存してください"));
        }
        if self.file_mtime.is_some() && !path.exists() {
            let dir = path.parent().filter(|d| d.as_os_str().is_empty() || d.is_dir());
            if dir.is_none() {
                anyhow::bail!(tf!("保存先のフォルダが見つかりません (ドライブが外れているか、移動・削除されています): {}。「名前を付けて保存」で別の場所に保存してください", path.display()));
            }
        } else if mtime(&path) != self.file_mtime && self.file_mtime.is_some() && !self.overwrite_confirmed {
            self.overwrite_confirmed = true;
            anyhow::bail!(tr!("開いた後に別のアプリ (AI 操作など) がこのファイルを保存しています。上書きするともう一方の変更は失われます。上書きするなら、もう一度保存してください"));
        }
        self.store_view();
        io::save(&mut self.editor.project, &path)?;
        self.editor.dirty = false;
        self.file_mtime = mtime(&path);
        self.overwrite_confirmed = false;
        Ok(())
    }

    pub fn save_as(&mut self, path: PathBuf) -> anyhow::Result<()> {
        self.store_view();
        io::save(&mut self.editor.project, &path)?;
        self.path = Some(path.clone());
        self.editor.dirty = false;
        self.newer_file = false;
        self.file_mtime = mtime(&path);
        self.overwrite_confirmed = false;
        Ok(())
    }

    // ---- 再生 ----

    pub fn position(&self) -> f64 {
        if !self.playing {
            return self.paused_pos;
        }
        match (&self.audio, &self.wall) {
            (Some(a), _) => a.position_ago(self.ago),
            (None, Some((t0, p0))) => (p0 + (t0.elapsed().as_secs_f64() - self.ago).max(0.0) * self.speed).max(0.0),
            _ => self.paused_pos,
        }
    }

    /// `ago` 秒前にしたこととして、`f` をする（再生中の再生位置が、そのときのものになる。MIDI キーボードのように、押した時刻が分かるものに）
    pub fn back_by<R>(&mut self, ago: f64, f: impl FnOnce(&mut Doc) -> R) -> R {
        self.ago = ago;
        let r = f(self);
        self.ago = 0.0;
        r
    }

    pub fn seek(&mut self, t: f64) {
        let t = self.snap(t.clamp(0.0, self.duration().max(0.0) + 3600.0)).as_f64();
        self.paused_pos = t;
        self.ended = None;
        if let Some(a) = &self.audio {
            a.seek(t);
        }
        if self.playing {
            self.wall = Some((Instant::now(), t));
        }
    }

    pub fn set_playing(&mut self, play: bool) {
        if play == self.playing {
            return;
        }
        self.ended = None;
        // 出力先がなくなって音なしになっていれば、再生を始めるときにもう一度試す
        if play && self.audio.is_none() && self.audio_retry.0 > 0 {
            self.reopen_audio(&lemonteavideo_playback::output::OutputSettings::load());
        }
        let pos = self.position();
        self.playing = play;
        self.paused_pos = pos;
        if let Some(a) = &self.audio {
            a.seek(pos);
            a.set_playing(play);
        }
        self.wall = play.then(|| (Instant::now(), pos));
        if !play {
            self.seek(pos);
        }
    }

    /// 音声の出力先が使えなくなっていたら（機器を外した・Windows の音の設定を変えた）開き直す。続けて使えなくなるときは 3 回まで
    fn recover_audio(&mut self) {
        let (n, at) = self.audio_retry;
        let since = at.map(|t| t.elapsed().as_secs_f64());
        let lost = self.audio.as_ref().is_some_and(|a| a.device_lost());
        if !(lost || (self.audio.is_none() && (1..3).contains(&n))) || since.is_some_and(|s| s < 2.0) {
            return;
        }
        let n = if since.is_some_and(|s| s > 60.0) { 0 } else { n };
        self.audio_retry = (n + 1, Some(Instant::now()));
        // （ASIO は、何度も止まれば、開く方 (`asio::Stream::open`) が断って、共有モードに替わる。設定画面でレートやビット数を何度か変えただけで、音なしにしない）
        if n < 3 || self.audio.as_ref().is_some_and(|a| a.mode == lemonteavideo_playback::output::OutputMode::Asio) {
            self.reopen_audio(&lemonteavideo_playback::output::OutputSettings::load());
        } else {
            let pos = self.position();
            self.audio = None;
            self.wall = self.playing.then(|| (Instant::now(), pos));
        }
        self.last_notice = Some(match &self.audio {
            // (ほかの方式に替わったときは、そのわけも)
            Some(a) => std::iter::once(tf!("音声の出力先が使えなくなったので、開き直しました: {}", a.device_name)).chain(a.warning.as_ref().map(|w| w.replace('\n', " / "))).collect::<Vec<_>>().join(" / "),
            None => tr!("音声の出力先が使えなくなりました (音なしで再生します。機器をつないで再生し直すと、また鳴ります)").into(),
        });
    }

    /// 音声の出力を設定どおりに開き直す（方式・デバイスを変えたとき）。再生中ならその位置から続ける
    pub fn reopen_audio(&mut self, settings: &lemonteavideo_playback::output::OutputSettings) {
        let pos = self.position();
        // 先に閉じる（排他モードでは、開いたままだと同じデバイスを開き直せない）
        self.audio = None;
        self.audio = TimelineAudio::with_output(self.arc.clone(), &self.seq_id, settings);
        if let Some(a) = &self.audio {
            if self.speed != 1.0 {
                a.set_rate(self.speed);
            }
            a.seek(pos);
            if self.playing {
                a.set_playing(true);
            }
        }
        if self.playing {
            self.wall = Some((Instant::now(), pos));
        }
        // 開けなければ、少しして・再生を始めるときに、もう一度試す
        if self.audio.is_none() && self.audio_retry.0 == 0 {
            self.audio_retry = (1, Some(Instant::now()));
        }
    }

    /// 再生の速さを変える（再生中ならその位置から続ける）
    pub fn set_speed(&mut self, speed: f64) {
        if speed == self.speed {
            return;
        }
        let pos = self.position();
        self.speed = speed;
        if let Some(a) = &self.audio {
            a.set_rate(speed);
        }
        if self.playing {
            self.wall = Some((Instant::now(), pos));
        }
    }

    /// 再生の終端処理（毎フレーム）
    pub fn tick(&mut self) {
        if let Some(m) = self.stab.poll() {
            self.render_gen += 1;
            self.last_notice = Some(m);
        }
        let (changed, m) = self.loud.tick(&self.arc);
        if changed {
            self.render_gen += 1;
        }
        if let Some(m) = m {
            self.last_notice = Some(m);
        }
        self.recover_audio();
        // 出力に望む形式（タイムラインのレート、ビットパーフェクトなら素材の深度・レート）が変わったら、出力を開き直す
        let rev = self.revision();
        if rev != self.audio_pref_rev {
            self.audio_pref_rev = rev;
            let want = self.audio.as_ref().map(|a| (a.preference, lemonteavideo_playback::timeline::output_preference(&self.arc, &self.seq_id)));
            if let Some((had, want)) = want {
                if had != want {
                    self.reopen_audio(&lemonteavideo_playback::output::OutputSettings::load());
                    if let Some(w) = self.audio.as_ref().and_then(|a| a.warning.clone()) {
                        self.last_notice = Some(w.replace('\n', " / "));
                    }
                }
            }
        }
        if self.playing && self.speed < 0.0 {
            // 巻き戻し: イン点（なければ先頭）で止める
            let start = self.play_start();
            if self.position() <= start {
                self.set_playing(false);
                self.seek(start);
                self.ended = Some((lemonteavideo_media::clock::ticks(), start));
            }
            return;
        }
        if self.playing {
            let end = self.play_end();
            if self.position() >= end && end > 0.0 {
                // 最後のフレームを出し終えたら、そのフレームで止める (終わりの境目には映すフレームがない)
                self.set_playing(false);
                self.seek(self.last_frame_before(end));
                self.ended = Some((lemonteavideo_media::clock::ticks(), end));
            }
        }
    }

    /// 再生位置を中心に拡大縮小する（`k` 倍）。再生位置が見えていれば画面上の位置を保ち、見えていなければ中央に出す。
    /// `area_w` はクリップを並べる部分の幅（ピクセル）
    pub fn zoom_around_playhead(&mut self, k: f64, area_w: f64) {
        let pos = self.position();
        let x = (pos - self.view_start) * self.px_per_sec;
        let x = if (0.0..=area_w).contains(&x) { x } else { area_w * 0.5 };
        let hi = if self.audio_samples { self.zoom_max(area_w) } else { ZOOM_MAX_PPS };
        self.px_per_sec = (self.px_per_sec * k).clamp(0.002, hi);
        self.view_start = (pos - x / self.px_per_sec).max(0.0);
    }

    /// 拡大縮小の操作 (ホイール・+ / -・ボタン)。再生中は再生位置を中心に (`zoom_around_playhead`)、
    /// 止めているときは再生位置を追わず、`at_x` (クリップを並べる部分の左端からの画素。ポインターの位置) の時刻を画面の同じ所に保つ。
    /// `at_x` がなければ表示の真ん中
    pub fn zoom_view(&mut self, k: f64, area_w: f64, at_x: Option<f64>) {
        if self.playing {
            self.zoom_around_playhead(k, area_w);
            return;
        }
        let x = at_x.filter(|x| (0.0..=area_w).contains(x)).unwrap_or(area_w * 0.5);
        let t = self.view_start + x / self.px_per_sec;
        let hi = if self.audio_samples { self.zoom_max(area_w) } else { ZOOM_MAX_PPS };
        self.px_per_sec = (self.px_per_sec * k).clamp(0.002, hi);
        self.view_start = (t - x / self.px_per_sec).max(0.0);
    }

    /// 拡大の上限（1 秒あたりの画素数。`zoom_max_pps`）
    pub fn zoom_max(&self, area_w: f64) -> f64 {
        zoom_max_pps(self.audio_samples, self.sample_rate(), self.fps().as_f64(), area_w)
    }

    /// 拡大の上限を超えていたら上限まで戻す（再生位置を画面の同じ所に保つ。音声をサンプル単位で動かす設定をオフにしたときなど）
    pub fn clamp_zoom(&mut self, area_w: f64) {
        let hi = self.zoom_max(area_w);
        if self.px_per_sec > hi {
            let pos = self.position();
            let x = (pos - self.view_start) * self.px_per_sec;
            let x = if (0.0..=area_w).contains(&x) { x } else { area_w * 0.5 };
            self.px_per_sec = hi;
            self.view_start = (pos - x / hi).max(0.0);
        }
    }

    pub fn zoom_to_fit(&mut self, width_px: f64) {
        let d = self.duration().max(10.0);
        self.px_per_sec = (width_px / (d * 1.05)).clamp(0.002, 2000.0);
        self.view_start = 0.0;
    }

    // ---- 素材 ----

    /// ファイルを素材として登録する（プローブ・プロキシ検出）。登録した素材 ID を返す。
    /// 初めて動画を読み込んだときはタイムライン設定をその動画に合わせる（`import_probed`。画像の拡大の確認はしない）
    pub fn import(&mut self, paths: &[PathBuf]) -> Result<Vec<String>, String> {
        let probed = Self::probe_files(paths)?;
        self.import_probed(probed, MatchChoice::Adjust)
    }

    /// 読み込む前にファイルを調べる（絶対パスと素材の情報）。素材の読み込みのプラグイン（LTV）で読む形式は、
    /// 変換した中間ファイル（`lemonteavideo_plugin::import`）を素材にする
    pub fn probe_files(paths: &[PathBuf]) -> Result<Vec<(PathBuf, lemonteavideo_core::MediaInfo)>, String> {
        let ff = lemonteavideo_media::ffmpeg_exe::find();
        let reads = |p: &Path| lemonteavideo_media::probe::readable(p);
        let mut out = Vec::new();
        for p in paths {
            let abs = std::path::absolute(p).unwrap_or_else(|_| p.clone());
            // 値を聞くプラグインは前に使った値と曲の一覧のすべて (画面の読み込みは `App::run_import` で聞いてから変換する)
            for abs in lemonteavideo_plugin::import::prepare(&abs, &ff, &reads)?.files {
                let info = lemonteavideo_media::probe::probe(&abs).map_err(|e| tf!("{} を読めません: {e}", abs.display()))?;
                out.push((abs, info));
            }
        }
        Ok(out)
    }

    /// 動画を読み込んでも、タイムライン設定を自動では変えないか。アニメーションは、作ったときのタイムライン設定（解像度・フレームレート）に合わせて
    /// 描くので、あとから入れた動画に合わせて変えると、ずれてしまう。ほかのタイムラインだけのアニメーションなら、今のタイムラインは
    /// ふだんどおり合わせる。自作のトランジションと文字の出し方・消し方は、どの設定のタイムラインにも付けるものなので、数えない
    pub fn keeps_settings(&self) -> bool {
        let p = &self.editor.project;
        p.animations.iter().any(|a| a.kind == lemonteavideo_core::animation::AnimationKind::Animation && a.concerns(p, &self.seq_id))
    }

    /// プロジェクトに動画の素材がまだなく、読み込むものに動画があれば、今のタイムラインの設定をその中の最初の動画に合わせたもの。
    /// 設定が変わらなければ None
    fn first_video_settings(&self, probed: &[(PathBuf, lemonteavideo_core::MediaInfo)]) -> Option<SequenceSettings> {
        let had_video = self.editor.project.media.iter().any(|m| m.info.as_ref().and_then(|i| i.video.as_ref()).is_some_and(|v| !v.still));
        if had_video {
            return None;
        }
        let v = probed.iter().find_map(|(_, i)| i.video.as_ref().filter(|v| !v.still))?.upright();
        let cur = &self.seq().settings;
        // 素材から決まる項目 (解像度・フレームレート・色空間・色差・深度) だけを合わせる。色の管理・グループのグレード・音声・拡張機能などは今のまま
        Some(cur.with_source(&lemonteavideo_media::builder::settings_for(&v))).filter(|s| s != cur)
    }

    /// 読み込む素材でタイムライン設定を合わせるか（`first_video_settings`）。アニメーションがあれば、合わせない（`keeps_settings`）
    pub fn first_video_match(&self, probed: &[(PathBuf, lemonteavideo_core::MediaInfo)]) -> Option<FirstMatch> {
        let s = self.first_video_settings(probed).filter(|_| !self.keeps_settings())?;
        let cur = &self.seq().settings;
        // 配置を合わせると、画像のクリップが元の画素より大きく拡大されるか（文字はきれいに描き直せるので数えない）
        let (mut images, mut max_scale) = (0, 0.0f64);
        if let (Some(mode), true) = (self.layout_adjust, (s.width, s.height) != (cur.width, cur.height)) {
            let k = mode.ratio((cur.width, cur.height), (s.width, s.height));
            if k > 1.0 {
                for e in raster_scales(&self.editor.project, self.seq(), 1.0, 0) {
                    let after = e * k;
                    if after > 1.0 + 1e-6 {
                        images += 1;
                        max_scale = max_scale.max(after);
                    }
                }
            }
        }
        Some(FirstMatch { settings: s, upscaled_images: images, max_scale })
    }

    /// 調べた素材を登録する。`choice` は初めての動画でタイムライン設定を合わせるかどうか（`first_video_match`）。
    /// 合わせるときは素材の追加と同じ 1 回の Undo
    pub fn import_probed(&mut self, probed: Vec<(PathBuf, lemonteavideo_core::MediaInfo)>, choice: MatchChoice) -> Result<Vec<String>, String> {
        let matched = if choice == MatchChoice::Keep { None } else { self.first_video_match(&probed) };
        // いつもなら合わせるところを、アニメーションがあるので合わせなかった
        let kept = choice != MatchChoice::Keep && self.keeps_settings() && self.first_video_settings(&probed).is_some();
        let mut cmds = Vec::new();
        // 作ってあったプロキシが元素材と合っていないもの (長さ・トラックの数。使うが知らせる)
        let mut mismatched = Vec::new();
        for (p, info) in probed {
            let found = io::find_conventional_proxy(&p);
            if let Some(px) = &found {
                if let Ok(pi) = lemonteavideo_media::probe::probe(px) {
                    let m = io::proxy_mismatch(&info, &pi);
                    if !m.is_empty() {
                        let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                        mismatched.push(tf!("「{name}」のプロキシ ({}): {}", px.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(), m.join(tr!("、"))));
                    }
                }
            }
            let proxy = found.map(|px| ProxyRef { path: px.to_string_lossy().into_owned(), relative_path: None, home_path: None, origin: ProxyOrigin::Auto, source_fx: None, alpha: lemonteavideo_media::proxy::carries_alpha(Some(&info), &px) });
            cmds.push(Command::AddMedia { path: p.to_string_lossy().into_owned(), info: Some(info), proxy, fingerprint: io::fingerprint(&p).ok() });
        }
        if let Some(m) = &matched {
            let adjust = if choice == MatchChoice::Adjust { self.layout_adjust } else { None };
            cmds.push(Command::SetTimelineSettings { timeline_id: self.seq_id.clone(), settings: m.settings.clone(), adjust });
        }
        let outs = self.apply_batch(cmds)?;
        let created: Vec<String> = outs.iter().flat_map(|o| o.created.iter().cloned()).collect();
        self.songs.extend(created.iter().filter(|id| self.editor.project.media(id).is_some_and(|m| lemonteavideo_plugin::song::original(m).is_some())).map(|id| (id.clone(), false)));
        self.imported.extend(created);
        if let Some(m) = matched {
            let s = m.settings;
            self.last_notice = Some(tf!(
                "タイムライン設定を最初の動画に合わせました: {} {} {} {} {}{}",
                crate::labels::resolution_label(s.width, s.height),
                crate::labels::fps_label(s.frame_rate),
                s.chroma.label(),
                s.bit_depth.label(),
                s.color_space.label(),
                if choice == MatchChoice::SettingsOnly { tr!(" (配置はそのまま)") } else { "" }
            ));
        }
        if kept {
            self.last_notice = Some(tr!("アニメーションがあるので、タイムライン設定は変えていません (動画に合わせるときは、タイムライン設定の「素材に合わせる」)").into());
        }
        if !mismatched.is_empty() {
            let more = if mismatched.len() > 1 { tf!(" ほか {} 個", mismatched.len() - 1) } else { String::new() };
            for m in &mismatched {
                eprintln!("プロキシが元素材と合っていません: {m}");
            }
            let note = tf!("{}{more}。プロキシはそのまま使います (合わなければ右クリックの「プロキシを作り直す」で作り直せます)", mismatched[0]);
            self.last_notice = Some(match self.last_notice.take() {
                Some(prev) => format!("{prev} / {note}"),
                None => note,
            });
        }
        Ok(outs.into_iter().flat_map(|o| o.created).collect())
    }

    /// 素材（またはマルチカメラ）を再生位置に置く
    pub fn place(&mut self, source: ClipSource) -> Result<(), String> {
        let at = self.snap(self.position());
        self.place_at(source, at, None)
    }

    /// 素材を時刻 `at` に置く。映像と音声の両方がある素材は両方のトラックに置き、リンクする。
    /// 音声トラックが複数ある素材は、トラックごとに別の音声トラックへ置く。映像トラックが複数ある素材も、
    /// 1 本だけにしていなければ（`SourceFx::one_video_track`）映像トラックごとに別の映像トラックへ重ねて置く
    /// （映像 1 がいちばん下。`Media::placed_video_streams`）。1 本だけにしていれば音声も 1 本（`Media::placed_audio_streams`）。
    /// タイムライン設定は変えない（素材に合わせるのは最初の動画を読み込んだときだけ。`import`）。
    pub fn place_at(&mut self, source: ClipSource, at: Rational, prefer_track: Option<String>) -> Result<(), String> {
        match self.place_many_at(vec![source], at, prefer_track)? {
            (_, Some(e)) => Err(e),
            _ => Ok(()),
        }
    }

    /// 素材・グループを `at` から並べて、隙間なく続けて置く（1 回の「元に戻す」で全部戻る）。`prefer_track` は落としたトラック。
    /// 置き方は `place_many_into`
    pub fn place_many_at(&mut self, sources: Vec<ClipSource>, at: Rational, prefer_track: Option<String>) -> Result<(usize, Option<String>), String> {
        self.place_many_into(sources, at, prefer_track.map(DropRow::Track).unwrap_or_default())
    }

    /// 素材・グループを `at` から並べて、隙間なく続けて置く（1 回の「元に戻す」で全部戻る）。
    /// 1 つずつの置き方は `place_at` と同じ（トラックの決め方・リンク・マルチカメラやグループの扱い）。
    /// どのトラックに置くかは `plan_placement`（タイムラインへドラッグしている間の表示も同じ計算）。
    /// 置けない素材（情報がない・長さが 0 など）は飛ばし、次の素材はその分を詰めて置く。
    /// 戻り値は（置いた数, 飛ばした素材の最初の理由）。1 つも置けなければ Err
    pub fn place_many_into(&mut self, sources: Vec<ClipSource>, at: Rational, row: DropRow) -> Result<(usize, Option<String>), String> {
        let (items, skipped) = self.place_sources(&sources);
        if items.is_empty() {
            return Err(skipped.unwrap_or_else(|| tr!("置く素材がありません").into()));
        }
        let counts: Vec<PlaceItem> = items.iter().map(|i| i.0.clone()).collect();
        let next_id = self.editor.project.next_id;
        let plan = plan_placement(self.seq(), &counts, at, &row, next_id);
        let sid = self.seq_id.clone();
        // 1 回の操作（1 回の「元に戻す」）にするため、新しいトラックを先に足す（ID は next_id から順に払い出されるので、計画の ID と一致する）
        let mut cmds: Vec<Command> = plan.new_tracks.iter().map(|(_, kind, name)| Command::AddTrack { timeline_id: sid.clone(), kind: *kind, name: name.clone() }).collect();
        // アニメーションは、画面に収まる大きさで置く（1920x1080 は座標の物差しで、絵の大きさではないので。VR の空間に置くときは、枠に収めた大きさが 100%）
        let (sw, sh, flat) = (self.seq().settings.width, self.seq().settings.height, self.seq().settings.vr.is_flat());
        let scale = |p: &Project, src: &ClipSource| match src {
            ClipSource::Animation { animation_id, .. } if flat => p.animation(animation_id).map(|a| crate::animation_ui::fit(a, sw, sh)).filter(|k| *k != 1.0),
            _ => None,
        };
        let mut clip_no = next_id + plan.new_tracks.len() as u64;
        for ((item, video, audio), ip) in items.into_iter().zip(&plan.items) {
            let link = (video.len() + audio.len() > 1).then(new_link_id);
            for (src, t) in video.into_iter().zip(&ip.video).chain(audio.into_iter().zip(&ip.audio)) {
                let k = scale(&self.editor.project, &src);
                cmds.push(Command::AddClip { timeline_id: sid.clone(), track_id: t.clone(), source: src, start: ip.start, source_in: Rational::ZERO, duration: item.dur, link: link.clone() });
                if let Some(scale) = k {
                    let transform = Some(lemonteavideo_core::Transform { x: 0.0, y: 0.0, scale, rotation_deg: 0.0, opacity: 1.0, aspect_x: 1.0, aspect_y: 1.0 });
                    cmds.push(Command::SetClipTransform { timeline_id: sid.clone(), clip_id: format!("c{clip_no}"), transform });
                }
                clip_no += 1;
            }
        }
        let placed = plan.items.len();
        let outs = self.apply_batch(cmds)?;
        self.select_clips(outs.iter().flat_map(|o| o.created.clone()).filter(|id| id.starts_with('c')).collect());
        Ok((placed, skipped))
    }

    /// クリップだけを選ぶ。選んでいたトランジション・マーカーは外す（残すと、インスペクターにはそちらが出たままで、Delete でもそちらが消える）
    pub fn select_clips(&mut self, ids: Vec<String>) {
        self.selected = ids;
        self.selected_markers.clear();
        self.selected_transitions.clear();
    }

    /// 置く素材・グループを、置くもの 1 つずつ (映像・音声のクリップの数と長さ `PlaceItem`、映像のクリップの中身 (下のトラックから)、
    /// 音声のクリップの中身) に分ける。置けないもの (情報がない・長さが 0 など) は飛ばし、最初の理由を返す
    pub fn place_sources(&self, sources: &[ClipSource]) -> (Vec<(PlaceItem, Vec<ClipSource>, Vec<ClipSource>)>, Option<String>) {
        let fps = self.fps();
        let p = &self.editor.project;
        let many = sources.len() > 1;
        let mut skipped: Option<String> = None;
        let mut out = Vec::new();
        for source in sources {
            // 映像トラックに置くもの（下から）、音声トラックに置くもの、長さ
            let plan: Result<(Vec<ClipSource>, Vec<ClipSource>, Rational), String> = match source {
                ClipSource::Media { media_id, stream_index } => (|| {
                    let m = p.media(media_id).ok_or(tr!("素材がありません"))?;
                    let info = m.info.as_ref().ok_or(tr!("素材の情報がありません"))?;
                    let still = info.video.as_ref().is_some_and(|v| v.still);
                    let dur = if still { Rational::integer(5) } else { info.duration.snap_to_frame(fps) };
                    // 映像を 1 本だけ置くときは音声も 1 本（`Media::placed_audio_streams`）
                    let streams = if still { vec![] } else { m.placed_audio_streams() };
                    // 映像トラックを指定して置くときはそれだけ
                    let video = match stream_index {
                        Some(_) if m.video_tracks().iter().any(|v| Some(v.stream_index) == *stream_index) => vec![*stream_index],
                        _ => m.placed_video_streams(),
                    };
                    let src = |si: Option<u32>| ClipSource::Media { media_id: media_id.clone(), stream_index: si };
                    Ok((video.into_iter().map(src).collect(), streams.into_iter().map(src).collect(), dur))
                })(),
                ClipSource::Sequence { timeline_id, .. } => match p.sequence(timeline_id) {
                    Some(g) => {
                        // グループの音声は音声トラックに 1 つのクリップとして置く（波形が見える）
                        let has_video = g.tracks.iter().any(|t| t.kind == TrackKind::Video && !t.clips.is_empty());
                        let audio = if group_has_audio(p, g, 0) { vec![source.clone()] } else { vec![] };
                        Ok((if has_video { vec![source.clone()] } else { vec![] }, audio, p.sequence_duration(g).snap_to_frame(fps)))
                    }
                    None => Err(tr!("グループがありません").to_string()),
                },
                ClipSource::Text { .. } => Ok((vec![source.clone()], vec![], Rational::integer(5))),
                // 1 回分の長さ（あとから伸ばせる。くり返すか、最後の絵で止まる）
                ClipSource::Animation { animation_id, .. } => match p.animation(animation_id) {
                    Some(a) => Ok((vec![source.clone()], vec![], a.duration().snap_to_frame(fps))),
                    None => Err(tr!("アニメーションがありません").to_string()),
                },
            };
            let plan = plan.and_then(|(v, a, d)| {
                if d <= Rational::ZERO {
                    Err(tr!("長さが 0 の素材です").to_string())
                } else if v.is_empty() && a.is_empty() {
                    Err(tr!("映像も音声もない素材です").to_string())
                } else {
                    Ok((v, a, d))
                }
            });
            match plan {
                Ok((v, a, dur)) => out.push((PlaceItem { label: clip_label(p, source), video: v.len(), audio: a.len(), dur }, v, a)),
                Err(e) => {
                    // 複数のときは、どの素材かを添えて飛ばす
                    let e = match (source, many) {
                        (ClipSource::Media { media_id, .. }, true) => format!("{}: {e}", media_name(p, media_id)),
                        (ClipSource::Sequence { timeline_id, .. }, true) => format!("{}: {e}", p.sequence(timeline_id).map(|g| g.name.as_str()).unwrap_or(timeline_id)),
                        _ => e,
                    };
                    skipped.get_or_insert(e);
                }
            }
        }
        (out, skipped)
    }

    /// クリップとリンクしているクリップ（自分を含む）。リンクが無効なら自分だけ
    /// ロックしたトラックの相手は動かせないので入れない (`clip_id` 自身は入れる)
    pub fn linked_with(&self, clip_id: &str) -> Vec<String> {
        let s = self.seq();
        let mut v = self.linked_all(clip_id);
        if v.len() > 1 && s.tracks.iter().any(|t| t.locked) {
            v.retain(|id| id == clip_id || s.find_clip(id).is_none_or(|(t, _)| !s.tracks[t].locked));
        }
        v
    }

    /// `linked_with` に、ロックしたトラックの相手も入れたもの
    pub fn linked_all(&self, clip_id: &str) -> Vec<String> {
        let s = self.seq();
        let link = s.tracks.iter().flat_map(|t| t.clips.iter()).find(|c| c.id == clip_id).and_then(|c| c.link.clone());
        match (self.linked, link) {
            (true, Some(l)) => s.tracks.iter().flat_map(|t| t.clips.iter()).filter(|c| c.link.as_deref() == Some(l.as_str())).map(|c| c.id.clone()).collect(),
            _ => vec![clip_id.to_string()],
        }
    }

    /// クリップの有効 / 無効を切り替える（Shift+E・右クリックの「有効 / 無効を切り替え」）。
    /// 1 つでも有効なクリップがあればすべて無効に、すべて無効なら有効に戻す。ロックしたトラックのクリップは変えない。
    /// 変えた数と、無効にしたか (true) を返す
    pub fn toggle_clips_disabled(&mut self, ids: &[String]) -> Result<(usize, bool), String> {
        let s = self.seq();
        let clips: Vec<&Clip> = s.tracks.iter().filter(|t| !t.locked).flat_map(|t| t.clips.iter()).filter(|c| ids.contains(&c.id)).collect();
        if clips.is_empty() {
            return Ok((0, false));
        }
        let disabled = clips.iter().any(|c| !c.disabled);
        let clip_ids: Vec<String> = clips.iter().map(|c| c.id.clone()).collect();
        let n = clip_ids.len();
        self.apply(Command::SetClipDisabled { timeline_id: self.seq_id.clone(), clip_ids: clip_ids.clone(), disabled })?;
        // ビットパーフェクトのタイムラインでは、条件に合わないクリップは有効にできない (`bp_filter`)。実際に変わった数を返す
        let s = self.seq();
        let n = clip_ids.iter().filter(|id| s.find_clip(id).is_some_and(|(t, c)| s.tracks[t].clips[c].disabled == disabled)).count().min(n);
        Ok((n, disabled))
    }

    /// `toggle_clips_disabled` の結果の知らせ
    pub fn disabled_message(r: Result<(usize, bool), String>) -> String {
        match r {
            Ok((0, _)) => tr!("有効 / 無効を切り替えるクリップを選んでください (ロックしたトラックのクリップは変えません)").into(),
            Ok((n, true)) => tf!("{n} 個のクリップを無効にしました"),
            Ok((n, false)) => tf!("{n} 個のクリップを有効に戻しました"),
            Err(e) => e,
        }
    }

    /// クリップを選択する（リンクしているクリップも）。`add` なら選択に追加 / 外す
    pub fn select_clip(&mut self, clip_id: &str, add: bool) {
        let group = self.linked_with(clip_id);
        if add {
            if self.selected.iter().any(|c| c == clip_id) {
                self.selected.retain(|c| !group.contains(c));
            } else {
                self.selected.extend(group);
            }
        } else {
            self.selected = group;
            self.selected_markers.clear();
        }
        self.focus_clip = self.selected.iter().any(|c| c == clip_id).then(|| clip_id.to_string());
        self.selected_transitions.clear();
    }

    /// インスペクターに設定を出すクリップ。1 つだけ選んでいればそれ。
    /// リンクが有効で、リンクした 1 組（同じ素材の映像と音声など）だけを選んでいれば、クリックしたほう（なければ最初のもの）。
    /// それ以外（別々のクリップをまとめて選んだとき）は None（複数選択の表示）
    pub fn inspector_clip(&self) -> Option<String> {
        match self.selected.as_slice() {
            [] => None,
            [one] => Some(one.clone()),
            sel => {
                if !self.linked {
                    return None;
                }
                let s = self.seq();
                let link = |id: &str| s.find_clip(id).and_then(|(t, c)| s.tracks[t].clips[c].link.clone());
                let l = link(&sel[0])?;
                if !sel.iter().all(|id| link(id).as_deref() == Some(l.as_str())) {
                    return None;
                }
                Some(self.focus_clip.as_ref().filter(|f| sel.contains(f)).unwrap_or(&sel[0]).clone())
            }
        }
    }

    /// クリップ（とリンクしているクリップ）を移動する。`track_id` は掴んだクリップの移動先トラック
    pub fn move_clip(&mut self, clip_id: &str, start: Rational, track_id: Option<String>) -> Result<(), String> {
        let s = self.seq();
        let Some((ti, ci)) = s.find_clip(clip_id) else { return Ok(()) };
        let delta = start - s.tracks[ti].clips[ci].start;
        // トラックを変えないなら 1 つの命令でまとめて動かす（一緒に動くクリップ同士の切れ目が途中で離れないように）
        if track_id.as_ref().is_none_or(|t| *t == s.tracks[ti].id) {
            return self.move_clips(self.linked_with(clip_id), delta);
        }
        let cmds = self.move_clip_cmds(clip_id, start, track_id)?;
        self.apply_batch(cmds).map(|_| ())
    }

    /// クリップを新しく足したトラック (`kind` の種類の一番上 / 一番下) へ動かす (トラックの外へドラッグして離したとき)。
    /// リンクしているクリップは同じだけ時間をずらす (トラックはそのまま)。トラックを足すのも含めて 1 回の「元に戻す」で戻る
    /// `linked` が false (Alt を押しながらのドラッグ) なら、掴んだクリップだけを動かす
    pub fn move_clip_to_new_track(&mut self, clip_id: &str, start: Rational, kind: TrackKind, linked: bool) -> Result<(), String> {
        let id = format!("t{}", self.editor.project.next_id);
        let n = self.seq().tracks.iter().filter(|t| t.kind == kind).count() + 1;
        let mut cmds = vec![Command::AddTrack { timeline_id: self.seq_id.clone(), kind, name: kind.default_name(n) }];
        if linked {
            cmds.extend(self.move_clip_cmds(clip_id, start, Some(id))?);
        } else {
            cmds.push(Command::MoveClip { timeline_id: self.seq_id.clone(), clip_id: clip_id.into(), start, track_id: Some(id) });
        }
        self.apply_batch(cmds).map(|_| ())
    }

    /// `move_clip` でトラックを変えるときの命令 (掴んだクリップは `track_id` へ、リンクしているクリップは同じだけ時間をずらす)
    fn move_clip_cmds(&self, clip_id: &str, start: Rational, track_id: Option<String>) -> Result<Vec<Command>, String> {
        let s = self.seq();
        let Some((ti, ci)) = s.find_clip(clip_id) else { return Ok(vec![]) };
        let delta = start - s.tracks[ti].clips[ci].start;
        let mut cmds = Vec::new();
        for id in self.linked_with(clip_id) {
            let Some((t2, c2)) = s.find_clip(&id) else { continue };
            let c = &s.tracks[t2].clips[c2];
            let new_start = c.start + delta;
            if new_start.is_negative() {
                return Err(tr!("0 秒より前には動かせません").into());
            }
            let tr = if id == clip_id { track_id.clone() } else { None };
            cmds.push(Command::MoveClip { timeline_id: self.seq_id.clone(), clip_id: id, start: new_start, track_id: tr });
        }
        // 同じトラック内で互いに追い越す場合に備え、移動方向の先頭から順に動かす
        if delta > Rational::ZERO {
            cmds.reverse();
        }
        Ok(cmds)
    }

    /// 複数のクリップを同じ時間だけまとめて動かす（トラックはそのまま）
    pub fn move_clips(&mut self, clip_ids: Vec<String>, offset: Rational) -> Result<(), String> {
        self.move_group(clip_ids, vec![], offset)
    }

    /// 複数のクリップとマーカーを同じ時間だけまとめて動かす
    pub fn move_group(&mut self, clip_ids: Vec<String>, marker_ids: Vec<String>, offset: Rational) -> Result<(), String> {
        if offset == Rational::ZERO {
            return Ok(());
        }
        self.apply(Command::MoveClips { timeline_id: self.seq_id.clone(), clip_ids, marker_ids, offset }).map(|_| ())
    }

    /// マーカーだけを 1 つ選んでいるとき、そのマーカー（インスペクターで編集する）
    pub fn single_marker(&self) -> Option<String> {
        (self.selected_markers.len() == 1 && self.selected.is_empty()).then(|| self.selected_markers[0].clone())
    }

    /// クリップの頭（`head`）または末尾を `t` に合わせてトリムする（リンクしていて同じ位置に端があるクリップも）。
    /// どれかのクリップがそれ以上動かせない所（素材の端・隣のクリップ・1 フレーム）では、全部そこで止まる（`trim_plan`）
    pub fn trim_clip(&mut self, clip_id: &str, head: bool, t: Rational) -> Result<(), String> {
        let Some(plan) = self.trim_plan(clip_id, head) else { return Ok(()) };
        let t = plan.clamp(head, t);
        if t == plan.edge {
            return Ok(());
        }
        let s = self.seq();
        let mut trims = Vec::new();
        for id in &plan.own {
            let Some((t2, c2)) = s.find_clip(id) else { continue };
            let c = &s.tracks[t2].clips[c2];
            trims.push(edge_trim(c, head, t));
        }
        self.apply(Command::TrimClips { timeline_id: self.seq_id.clone(), trims }).map(|_| ())
    }

    /// 掴んだ端（頭 `head` か末尾）と一緒に動く端を持つクリップ: 掴んだクリップと、リンクしていて同じ位置に端があるクリップ
    fn edge_partners(&self, clip_id: &str, head: bool) -> Vec<String> {
        let s = self.seq();
        let Some((ti, ci)) = s.find_clip(clip_id) else { return vec![] };
        let me = &s.tracks[ti].clips[ci];
        let edge = if head { me.start } else { me.end() };
        self.linked_with(clip_id)
            .into_iter()
            .filter(|id| id == clip_id || s.find_clip(id).map(|(t, c)| &s.tracks[t].clips[c]).is_some_and(|c| if head { c.start == edge } else { c.end() == edge }))
            .collect()
    }

    /// 隣のカットを削らないトリムの計画（一緒に動くクリップと、全部のクリップがそろって止まる範囲）
    pub fn trim_plan(&self, clip_id: &str, head: bool) -> Option<TrimPlan> {
        let s = self.seq();
        let (ti, ci) = s.find_clip(clip_id)?;
        let me = &s.tracks[ti].clips[ci];
        let edge = if head { me.start } else { me.end() };
        let own = self.edge_partners(clip_id, head);
        let fps = self.fps();
        let frame = Rational::from_frames(1, fps);
        let mut grow: Option<Rational> = head.then_some(Rational::ZERO);
        let mut shrink: Option<Rational> = None;
        for id in &own {
            let Some((t, c)) = s.find_clip(id) else { continue };
            let x = &s.tracks[t].clips[c];
            let mut lims = Vec::new();
            // 素材の頭・終わりまで
            if let Some(len) = self.clip_source_len(x) {
                lims.push(source_limit(x, head, len));
            }
            // 同じトラックの隣のクリップの手前まで
            let others = s.tracks[t].clips.iter().filter(|o| !own.contains(&o.id));
            let gap = if head { others.filter(|o| o.end() <= x.start).map(|o| o.end()).max() } else { others.filter(|o| o.start >= x.end()).map(|o| o.start).min() };
            lims.extend(gap);
            for v in lims {
                grow = Some(grow.map_or(v, |g| if head { g.max(v) } else { g.min(v) }));
            }
            // 1 フレームは残す
            let v = if head { x.end() - frame } else { x.start + frame };
            shrink = Some(shrink.map_or(v, |m| if head { m.min(v) } else { m.max(v) }));
        }
        let up = |v: Rational| Rational::from_frames(-(Rational::ZERO - v).to_frames_floor(fps), fps);
        let down = |v: Rational| Rational::from_frames(v.to_frames_floor(fps), fps);
        // フレームの頭にそろえる（動かせる範囲の内側へ）。今の端より内側・外側にはしない
        let (grow, shrink) = if head {
            (grow.map(|g| up(g).min(edge)), down(shrink?).max(edge))
        } else {
            (grow.map(|g| down(g).max(edge)), up(shrink?).min(edge))
        };
        Some(TrimPlan { edge, own, grow, shrink })
    }

    /// 選んでいるクリップの端をまとめて動かす計画。`clip_id` は掴んだクリップ、`head` は頭を掴んだか。
    /// 掴んだクリップを選んでいないときと、動くのが掴んだクリップとリンクした相手だけのときは None（`trim_clip`・`roll_trim` で動かす）
    pub fn group_trim_plan(&self, clip_id: &str, head: bool) -> Option<GroupTrim> {
        let sel: std::collections::HashSet<&str> = self.selected.iter().map(|x| x.as_str()).collect();
        if !sel.contains(clip_id) {
            return None;
        }
        let plan = self.group_ends(&sel, clip_id, head)?;
        let linked = self.linked_with(clip_id);
        let alone = |e: &GroupEnds| e.ends.iter().filter(|(_, m)| if head { m.0 } else { m.1 }).map(|x| x.0).chain(&e.stuck).all(|x| linked.contains(x));
        (!alone(&plan.later) || !alone(&plan.earlier)).then_some(plan)
    }

    /// `group_trim_plan` の中身: `sel` のクリップの端を、掴んだクリップ `clip_id`（`sel` に入っているもの）の端と一緒に動かす計画。
    /// ロックしたトラックのクリップは動かさない（掴んだクリップがロックしたトラックなら None）
    fn group_ends(&self, sel: &std::collections::HashSet<&str>, clip_id: &str, head: bool) -> Option<GroupTrim> {
        use std::collections::{BTreeSet, HashMap, HashSet};
        /// クリップ（`tracks` の番号, その中の番号）
        type K = (usize, usize);
        fn root(up: &[usize], mut g: usize) -> usize {
            while up[g] != g {
                g = up[g];
            }
            g
        }
        let fps = self.fps();
        let frame = Rational::from_frames(1, fps);
        // ロックしていないトラックのクリップ（時刻の順）と、リンクの印 → クリップ（クリップが数千個でも重くならないように）
        let tracks: Vec<(TrackKind, Vec<&Clip>)> = self
            .seq()
            .tracks
            .iter()
            .filter(|t| !t.locked)
            .map(|t| {
                let mut v: Vec<&Clip> = t.clips.iter().collect();
                v.sort_by(|a, b| a.start.cmp(&b.start));
                (t.kind, v)
            })
            .collect();
        let clip = |k: K| tracks[k.0].1[k.1];
        let keys: Vec<K> = tracks.iter().enumerate().flat_map(|(t, v)| (0..v.1.len()).map(move |i| (t, i))).collect();
        let mut links: HashMap<&str, Vec<K>> = HashMap::new();
        for &k in keys.iter().filter(|_| self.linked) {
            if let Some(l) = &clip(k).link {
                links.entry(l).or_default().push(k);
            }
        }
        let at = |k: K, h: bool| if h { clip(k).start } else { clip(k).end() };
        // `k` と、リンクしていて同じ位置に端があるクリップ
        let partners = |k: K, h: bool| -> Vec<K> {
            match clip(k).link.as_deref().and_then(|l| links.get(l)) {
                Some(v) => v.iter().copied().filter(|&x| at(x, h) == at(k, h)).collect(),
                None => vec![k],
            }
        };
        // 同じトラックの隣（`h` なら前）
        let beside = |k: K, h: bool| -> Option<K> {
            let i = if h { k.1.checked_sub(1)? } else { k.1 + 1 };
            (i < tracks[k.0].1.len()).then_some((k.0, i))
        };
        let selected = |k: K| sel.contains(clip(k).id.as_str());
        let grab = keys.iter().copied().find(|&k| clip(k).id == clip_id)?;
        let edge = at(grab, head);
        let plan = |later: bool| -> GroupEnds {
            // 境目が動くときの、向こう側のクリップ。縮める向きは、離す（間を空ける）設定なら動かない（マルチカメラのカットと通常のクリップで別々）
            let across = |k: K| {
                beside(k, head).filter(|&n| self.roll_edit && at(n, !head) == at(k, head)).filter(|_| {
                    let gap = if self.is_multicam_clip(clip(k)) { self.roll_gap_multicam } else { self.roll_gap_clip };
                    later != head || !gap
                })
            };
            let inner = |k: K| across(k).is_some_and(selected);
            let lead = |k: K| match across(grab) {
                Some(n) if selected(n) => across(k).is_some(),
                Some(_) => true,
                None => !inner(k),
            };
            // 掴んだ端と同じ種類（映像・音声）のトラックの端と、それと位置がそろっている端
            let same = |k: K| tracks[k.0].0 == tracks[grab.0].0;
            let times: BTreeSet<Rational> = keys.iter().copied().filter(|&k| selected(k) && same(k) && lead(k)).map(|k| at(k, head)).collect();
            let mut own: Vec<K> = keys.iter().copied().filter(|&k| selected(k) && times.contains(&at(k, head))).collect();
            own.sort_by_key(|&k| !same(k));
            // 必ず一緒に動く端の組: リンクして同じ位置に端があるものと、境目の向こう側（とそのリンクした相手）。どれかが動けなければ、組ごと動けない。
            // リンクした相手の境目は、掴んだ端と同じ種類のほうに合わせる（縮める向きは、そちらが接していなければ動かない。`roll_trim` と同じ）
            let mut up: Vec<usize> = Vec::new();
            let mut set: HashMap<(K, bool), usize> = HashMap::new();
            for k in own {
                if !same(k) && set.contains_key(&(k, head)) {
                    continue;
                }
                let g = up.len();
                up.push(g);
                let rolls = later != head || across(k).is_some();
                for p in partners(k, head) {
                    let far = across(p).filter(|_| rolls).map(|n| partners(n, !head)).unwrap_or_default();
                    for e in std::iter::once((p, head)).chain(far.into_iter().map(|x| (x, !head))) {
                        let o = *set.entry(e).or_insert(g);
                        let (a, b) = (root(&up, g), root(&up, o));
                        up[a.max(b)] = a.min(b);
                    }
                }
            }
            for g in set.values_mut() {
                *g = root(&up, *g);
            }
            let mine = set[&(grab, head)];
            let mut left: HashSet<usize> = HashSet::new();
            let stop = loop {
                let moves = |k: K, h: bool| set.get(&(k, h)).is_some_and(|g| !left.contains(g));
                // 組ごとに、一番先に止まる端
                let mut rooms: HashMap<usize, (i64, Rational, K, bool, TrimStop)> = HashMap::new();
                let mut room = |k: K, h: bool, v: Rational, why: TrimStop| {
                    let frames = v.max(Rational::ZERO).to_frames_floor(fps);
                    let g = set[&(k, h)];
                    if rooms.get(&g).is_none_or(|r| frames < r.0) {
                        rooms.insert(g, (frames, (at(k, h) - edge).max(edge - at(k, h)), k, h, why));
                    }
                };
                for &k in &keys {
                    let c = clip(k);
                    match (later, moves(k, true), moves(k, false)) {
                        (_, false, false) => {}
                        // 末尾が後ろへ: 素材の終わりと、後ろのクリップ（その頭も一緒に動くなら当たらない）まで
                        (true, _, true) => {
                            if let Some(len) = self.clip_source_len(c) {
                                room(k, false, source_limit(c, false, len) - c.end(), TrimStop::Source);
                            }
                            if let Some(n) = beside(k, false).filter(|&n| !moves(n, true)) {
                                room(k, false, at(n, true) - c.end(), TrimStop::Neighbor);
                            }
                        }
                        // 頭が前へ: 0 秒・素材の頭と、前のクリップまで
                        (false, true, _) => {
                            room(k, true, c.start, TrimStop::Zero);
                            if let Some(len) = self.clip_source_len(c) {
                                room(k, true, c.start - source_limit(c, true, len), TrimStop::Source);
                            }
                            if let Some(n) = beside(k, true).filter(|&n| !moves(n, false)) {
                                room(k, true, c.start - at(n, false), TrimStop::Neighbor);
                            }
                        }
                        // 縮むだけ: 1 フレームは残す
                        (_, h, _) => room(k, h, c.duration - frame, TrimStop::OneFrame),
                    }
                }
                // はじめから動けない組は置いていって、残りの限りを求め直す（置いていくと、その隣が当たるようになることがある）
                let n = left.len();
                left.extend(rooms.iter().filter(|(g, r)| **g != mine && r.0 == 0).map(|x| *x.0));
                if left.len() == n {
                    // 一番先に止まるもの（同じなら掴んだ端に近いもの）
                    break rooms.into_values().min_by_key(|r| (r.0, r.1, r.2)).map(|(frames, _, k, head, why)| GroupStop { frames, clip: clip(k).id.clone(), head, why });
                }
            };
            let mut out = GroupEnds { count: set.keys().filter(|e| e.1 == head).count(), stop, ..Default::default() };
            for (&(k, h), g) in &set {
                let id = clip(k).id.clone();
                if !left.contains(g) {
                    let e = out.ends.entry(id).or_default();
                    *(if h { &mut e.0 } else { &mut e.1 }) = true;
                } else if h == head {
                    out.stuck.insert(id);
                }
            }
            out
        };
        Some(GroupTrim { edge, later: plan(true), earlier: plan(false) })
    }

    /// 選んでいるクリップの端をまとめて `frames` フレーム動かす（+ は後ろへ。`group_trim_plan` の限りで止まる）。1 回の「元に戻す」で戻る
    pub fn group_trim(&mut self, clip_id: &str, head: bool, frames: i64) -> Result<(), String> {
        let Some(plan) = self.group_trim_plan(clip_id, head) else { return Ok(()) };
        let frames = plan.clamp(frames);
        if frames == 0 {
            return Ok(());
        }
        let d = Rational::from_frames(frames, self.fps());
        let ends = &plan.toward(frames).ends;
        let trims = self.seq().tracks.iter().flat_map(|t| t.clips.iter()).filter_map(|c| ends.get(&c.id).map(|&(h, t)| ends_trim(c, h.then_some(d), t.then_some(d)))).collect();
        self.apply(Command::TrimClips { timeline_id: self.seq_id.clone(), trims }).map(|_| ())
    }

    /// リンクしたクリップのずれを、このクリップを動かして (`slip` なら位置はそのままで中身をずらして) なくす
    pub fn align_link(&mut self, clip_id: &str, slip: bool) -> Result<(), String> {
        let off = *link_offsets(self.seq()).get(clip_id).ok_or(tr!("ずれていません"))?;
        let (ti, ci) = self.seq().find_clip(clip_id).ok_or(tr!("クリップがありません"))?;
        let c = self.seq().tracks[ti].clips[ci].clone();
        let sid = self.seq_id.clone();
        if slip {
            let ni = c.source_in + off * c.speed;
            if ni.is_negative() || self.clip_source_len(&c).is_some_and(|len| ni + c.source_duration() > len) {
                return Err(tr!("素材の範囲を越えるため、中身をずらしてそろえられません").into());
            }
            self.apply(Command::TrimClip { timeline_id: sid, clip_id: clip_id.into(), start: None, source_in: Some(ni), duration: None })?;
        } else {
            self.apply(Command::MoveClip { timeline_id: sid, clip_id: clip_id.into(), start: c.start - off, track_id: None })?;
        }
        Ok(())
    }

    /// 素材の長さ（静止画・文字は None = 長さの制限なし）
    pub fn clip_source_len(&self, c: &Clip) -> Option<Rational> {
        self.editor.project.clip_source_len(c)
    }

    /// 隣のカットを削って伸ばす（境目を動かす）ときの計画。掴んだ端（頭 `head` か末尾）に接している隣のクリップが
    /// どのトラックにもなければ None（今までどおりのトリム）。
    /// 掴んだクリップのトラックで接していれば、反対の向き（縮める向き）にも境目を動かせる（`back`。隣のクリップが伸びる）
    pub fn roll_plan(&self, clip_id: &str, head: bool) -> Option<RollPlan> {
        let mut plan = self.roll_ext(clip_id, head)?;
        let s = self.seq();
        let (ti, _) = s.find_clip(clip_id)?;
        let edge = plan.edge;
        let partner = s.tracks[ti].clips.iter().find(|n| n.id != clip_id && if head { n.end() == edge } else { n.start == edge }).map(|n| n.id.clone());
        plan.back = partner.and_then(|p| self.roll_ext(&p, !head).map(|b| (p, b.limit)));
        // 縮める向きは離す（間を空ける）設定: マルチカメラのカットと通常のクリップで別々
        let me = s.find_clip(clip_id).map(|(t, c)| &s.tracks[t].clips[c])?;
        if if self.is_multicam_clip(me) { self.roll_gap_multicam } else { self.roll_gap_clip } {
            plan.back = None;
        }
        Some(plan)
    }

    /// マルチカメラのクリップ（マルチカメラを使うクリップ。映像・音声のトラックとも）
    pub fn is_multicam_clip(&self, c: &Clip) -> bool {
        matches!(&c.source, ClipSource::Sequence { timeline_id, .. } if self.editor.project.sequence(timeline_id).is_some_and(|s| s.kind == SequenceKind::Multicam))
    }

    /// 掴んだ端を伸ばす向きだけの計画（`roll_plan` の `back` は None）
    fn roll_ext(&self, clip_id: &str, head: bool) -> Option<RollPlan> {
        let s = self.seq();
        let (ti, ci) = s.find_clip(clip_id)?;
        let me = &s.tracks[ti].clips[ci];
        let edge = if head { me.start } else { me.end() };
        let at_edge = |c: &Clip, h: bool| if h { c.start == edge } else { c.end() == edge };
        let clip = |id: &str| s.find_clip(id).map(|(t, c)| &s.tracks[t].clips[c]);
        let own = self.edge_partners(clip_id, head);
        let mut neighbors: Vec<String> = Vec::new();
        for id in &own {
            let Some((t, _)) = s.find_clip(id) else { continue };
            let Some(n) = s.tracks[t].clips.iter().find(|n| n.id != *id && at_edge(n, !head)) else { continue };
            for l in self.linked_with(&n.id) {
                if !own.contains(&l) && !neighbors.contains(&l) && clip(&l).is_some_and(|c| at_edge(c, !head)) {
                    neighbors.push(l);
                }
            }
        }
        if neighbors.is_empty() {
            return None;
        }
        let fps = self.fps();
        let frame = Rational::from_frames(1, fps);
        let mut lim: Option<Rational> = None;
        let mut push = |v: Rational| lim = Some(lim.map_or(v, |l| if head { l.max(v) } else { l.min(v) }));
        if head {
            push(Rational::ZERO);
        }
        for id in &own {
            let Some((t, c)) = s.find_clip(id) else { continue };
            let x = &s.tracks[t].clips[c];
            // 素材の頭・終わりまで
            if let Some(len) = self.clip_source_len(x) {
                push(source_limit(x, head, len));
            }
            // 間の空いた隣のクリップの手前まで
            let others = s.tracks[t].clips.iter().filter(|o| o.id != *id && !neighbors.contains(&o.id));
            let gap = if head { others.filter(|o| o.end() <= x.start).map(|o| o.end()).max() } else { others.filter(|o| o.start >= x.end()).map(|o| o.start).min() };
            if let Some(g) = gap {
                push(g);
            }
        }
        // 削られる側は 1 フレームより短くしない
        for id in &neighbors {
            if let Some(n) = clip(id) {
                push(if head { n.start + frame } else { n.end() - frame });
            }
        }
        let lim = lim?;
        // フレームの頭にそろえる（伸ばせる範囲の内側へ）。今の端より内側にはしない
        let limit = if head {
            Rational::from_frames(-(Rational::ZERO - lim).to_frames_floor(fps), fps).min(edge)
        } else {
            Rational::from_frames(lim.to_frames_floor(fps), fps).max(edge)
        };
        Some(RollPlan { edge, limit, own, neighbors, back: None })
    }

    /// クリップの頭（`head`）か末尾を `t` に合わせる。接している隣のクリップがあれば境目を動かす
    /// （伸ばす向きなら伸ばした分だけ隣を削り、縮める向きなら隣を同じだけ伸ばす。1 回の操作として元に戻せる）。
    /// 接している隣がないときと、掴んだクリップのトラックでは接していないときの縮める向きは `trim_clip` と同じ
    pub fn roll_trim(&mut self, clip_id: &str, head: bool, t: Rational) -> Result<(), String> {
        let Some(plan) = self.roll_plan(clip_id, head) else { return self.trim_clip(clip_id, head, t) };
        if t == plan.edge {
            return Ok(());
        }
        if (head && t > plan.edge) || (!head && t < plan.edge) {
            // 縮める向き: 隣のクリップの端を伸ばすのと同じ
            return match plan.back.and_then(|(p, _)| self.roll_ext(&p, !head).map(|b| (b, p))) {
                Some((b, _)) => self.roll_apply(b, !head, t),
                None => self.trim_clip(clip_id, head, t),
            };
        }
        self.roll_apply(plan, head, t)
    }

    /// 計画どおりに端を `t` へ伸ばし（限りまで）、隣を同じだけ削る
    fn roll_apply(&mut self, plan: RollPlan, head: bool, t: Rational) -> Result<(), String> {
        let t = if head { t.max(plan.limit) } else { t.min(plan.limit) };
        if t == plan.edge {
            return Ok(());
        }
        let s = self.seq();
        let mut trims = Vec::new();
        for (id, grows) in plan.own.iter().map(|x| (x, true)).chain(plan.neighbors.iter().map(|x| (x, false))) {
            let Some((a, b)) = s.find_clip(id) else { continue };
            let c = &s.tracks[a].clips[b];
            // 伸びる側は掴んだ端、削られる側は反対の端が t へ動く
            let moves_head = head == grows;
            trims.push(edge_trim(c, moves_head, t));
        }
        self.apply(Command::TrimClips { timeline_id: self.seq_id.clone(), trims }).map(|_| ())
    }

    /// 時刻 `at` でクリップ（とリンクしているクリップ）を分割する
    pub fn split_clip_at(&mut self, clip_id: &str, at: Rational) -> Result<usize, String> {
        let ids = self.split_targets(clip_id, at);
        if ids.is_empty() {
            return Err(tr!("クリップの端では分割できません").into());
        }
        let n = ids.len();
        let cmds = ids.into_iter().map(|clip_id| Command::SplitClip { timeline_id: self.seq_id.clone(), clip_id, at }).collect();
        self.apply_batch(cmds)?;
        Ok(n)
    }

    /// 分割ツールで `clip_id` を時刻 `at` で切るときに切れるクリップ (リンクがオンならリンクしているクリップも。`at` を中に含むものだけ)。
    /// 切る位置の表示 (オンマウスの赤い線) と `split_clip_at` で同じものを使う
    pub fn split_targets(&self, clip_id: &str, at: Rational) -> Vec<String> {
        let s = self.seq();
        self.linked_with(clip_id).into_iter().filter(|id| s.find_clip(id).map(|(t, c)| &s.tracks[t].clips[c]).is_some_and(|c| c.start < at && at < c.end())).collect()
    }

    /// 映像のクリップ `clip_id` の再生位置のフレームで静止画のクリップ（`FREEZE_SECS` 秒）を作る（`Command::InsertFreezeFrame`）。
    /// 作った静止画を選ぶ
    pub fn freeze_frame(&mut self, clip_id: &str, placement: lemonteavideo_core::command::FreezePlacement) -> Result<String, String> {
        let at = self.snap(self.position());
        let fps = self.fps();
        let duration = Rational::from_frames(Rational::integer(FREEZE_SECS).to_frames_round(fps), fps);
        let out = self.apply(Command::InsertFreezeFrame { timeline_id: self.seq_id.clone(), clip_id: clip_id.into(), at, duration, placement })?;
        let id = out.created.first().cloned().ok_or(tr!("静止画を作れませんでした"))?;
        self.select_clips(vec![id.clone()]);
        Ok(id)
    }

    /// 時刻 `at` で、すべてのトラックのクリップをまとめて分割する（分割ツールの Shift+クリック）。
    /// その時刻にまたがるクリップだけを切る（リンクしているクリップも同じ位置にあれば一緒に切れる。選択は見ない）。1 回で元に戻せる
    pub fn split_all_at(&mut self, at: Rational) -> Result<usize, String> {
        let s = self.seq();
        let at_here = |t: &lemonteavideo_core::Track| t.clips.iter().filter(|c| c.start < at && at < c.end()).map(|c| c.id.clone()).collect::<Vec<_>>();
        // ロックしたトラックは切らない (入れると、まとめて全部断られる)
        let ids: Vec<String> = s.tracks.iter().filter(|t| !t.locked).flat_map(at_here).collect();
        if ids.is_empty() {
            return Err(if s.tracks.iter().any(|t| !at_here(t).is_empty()) { tr!("この位置のクリップは、すべてロックしたトラックにあります") } else { tr!("この位置にクリップがありません") }.into());
        }
        let n = ids.len();
        let cmds = ids.into_iter().map(|clip_id| Command::SplitClip { timeline_id: self.seq_id.clone(), clip_id, at }).collect();
        self.apply_batch(cmds)?;
        Ok(n)
    }
    // ---- タイムライン操作 ----

    /// マルチカメラの音声を、アングルごとの通常の音声トラックに展開する。
    /// タイムライン上で続いているマルチカメラのクリップ（同じずれのもの）をひとまとまりとして、
    /// まとまりごと・アングルの音声トラックのクリップごとに音声クリップを置く（同じまとまりのクリップはリンク）。
    /// アングルの音量はトラックの音量に、音声トラックの選択と、クリップの音量はクリップに引き継ぐ。
    /// マルチカメラのクリップの音声は「なし」にする。
    pub fn expand_multicam_audio(&mut self, mc_id: &str) -> Result<usize, String> {
        let s = self.seq().clone();
        let p = &self.editor.project;
        let mc = p.sequence(mc_id).cloned().ok_or(tr!("マルチカメラがありません"))?;
        let of = |k: TrackKind| -> Vec<&lemonteavideo_core::Clip> {
            s.tracks.iter().filter(|t| t.kind == k).flat_map(|t| t.clips.iter()).filter(|c| matches!(&c.source, ClipSource::Sequence { timeline_id, .. } if timeline_id == mc_id)).collect()
        };
        // 音声トラックにこのマルチカメラのクリップがあれば、鳴っているのはそちら (映像のクリップからは鳴らない)
        let (vids, auds) = (of(TrackKind::Video), of(TrackKind::Audio));
        let silenced: Vec<String> = vids.iter().chain(&auds).map(|c| c.id.clone()).collect();
        let mut clips = if auds.is_empty() { vids } else { auds };
        if clips.is_empty() {
            return Err(tr!("タイムラインにこのマルチカメラのクリップがありません").into());
        }
        clips.retain(|c| !c.muted && !c.disabled && !c.freeze);
        clips.sort_by(|a, b| a.start.cmp(&b.start));
        // 続いているクリップをまとめる: (開始, 終了, ネスト時刻 = base + タイムライン時刻 × 速度 の base, 速度, 音程も変えるか)
        let mut runs: Vec<(Rational, Rational, Rational, Rational, bool)> = Vec::new();
        for c in &clips {
            let base = c.source_in - c.start * c.speed;
            match runs.last_mut() {
                Some(r) if r.1 == c.start && r.2 == base && r.3 == c.speed => r.1 = c.end(),
                _ => runs.push((c.start, c.end(), base, c.speed, c.change_pitch)),
            }
        }
        let mut next_id = p.next_id;
        let mut alloc = |prefix: &str| {
            let id = format!("{prefix}{next_id}");
            next_id += 1;
            id
        };
        let sid = self.seq_id.clone();
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        let mut cmds = Vec::new();
        let mut n = 0;
        for (a, at) in mc.angles().iter().filter(|a| a.audio.enabled).flat_map(|a| mc.angle_audio_tracks(&a.id).filter(|t| !t.muted).map(move |t| (a, t))) {
            let track_id = alloc("t");
            cmds.push(Command::AddTrack { timeline_id: sid.clone(), kind: TrackKind::Audio, name: format!("{}{}", TrackKind::Audio.name_prefix(), a.name) });
            if at.gain_db != 0.0 {
                cmds.push(Command::SetTrack { timeline_id: sid.clone(), track_id: track_id.clone(), name: None, muted: None, gain_db: Some(at.gain_db) });
            }
            for (ri, (rs, re, base, speed, pitch)) in runs.iter().enumerate() {
                // アングルの音声トラックのクリップごと（途中で分けて合わせ直したアングルは、そこでクリップを分ける）
                for ac in at.clips.iter().filter(|c| !c.muted) {
                    let ClipSource::Media { media_id, stream_index } = &ac.source else { continue };
                    // ネスト時刻 n のタイムライン時刻 = (n - base) / 速度
                    let tl = |n: Rational| (n - *base) / *speed;
                    let t0 = (*rs).max(tl(ac.start));
                    let t1 = (*re).min(tl(ac.end()));
                    if t1 <= t0 {
                        continue;
                    }
                    let clip_id = alloc("c");
                    let gain = (ac.gain_db != 0.0).then(|| Command::SetClipGain { timeline_id: sid.clone(), clip_id: clip_id.clone(), gain_db: ac.gain_db });
                    cmds.push(Command::AddClip {
                        timeline_id: sid.clone(),
                        track_id: track_id.clone(),
                        source: ClipSource::Media { media_id: media_id.clone(), stream_index: *stream_index },
                        start: t0,
                        source_in: ac.local_time(*base + t0 * *speed),
                        duration: t1 - t0,
                        link: Some(format!("mca{stamp:x}-{ri}")),
                    });
                    // 速度を変えたマルチカメラのクリップの音は、同じ速度で（長さはそのまま）
                    let sp = *speed * ac.speed;
                    if sp != Rational::ONE {
                        cmds.push(Command::SetClipSpeed { timeline_id: sid.clone(), clip_ids: vec![clip_id], speed: sp, change_pitch: *pitch, ripple: false, keep_duration: true, linked: true });
                    }
                    cmds.extend(gain);
                    n += 1;
                }
            }
        }
        if n == 0 {
            return Err(tr!("展開できる音声がありません (アングルの「音声」がすべてオフか、素材に音声がありません)").into());
        }
        // 元の音は止める (映像と音声のクリップの両方。片方でも残すと同じ音が二重に鳴る)
        for clip_id in silenced {
            cmds.push(Command::SetClipAudioMode { timeline_id: sid.clone(), clip_id, audio_mode: lemonteavideo_core::MulticamAudioMode::None });
        }
        self.apply_batch(cmds)?;
        Ok(n)
    }
    /// 再生位置で分割（選択中のクリップ、なければ再生位置にあるすべてのクリップ）
    pub fn split_at_playhead(&mut self) -> Result<usize, String> {
        let at = self.snap(self.position());
        let s = self.seq();
        let here = |t: &lemonteavideo_core::Track| t.clips.iter().filter(|c| c.start < at && at < c.end() && (self.selected.is_empty() || self.selected.contains(&c.id))).map(|c| c.id.clone()).collect::<Vec<_>>();
        // ロックしたトラックは切らない (入れると、まとめて全部断られる)
        let targets: Vec<String> = s.tracks.iter().filter(|t| !t.locked).flat_map(here).collect();
        if targets.is_empty() && s.tracks.iter().any(|t| !here(t).is_empty()) {
            return Err(tr!("再生位置のクリップは、すべてロックしたトラックにあります").into());
        }
        let n = targets.len();
        let cmds = targets.into_iter().map(|clip_id| Command::SplitClip { timeline_id: self.seq_id.clone(), clip_id, at }).collect();
        self.apply_batch(cmds)?;
        Ok(n)
    }

    /// 選択中のクリップをコピーする。コピーした数
    pub fn copy_selected(&mut self) -> usize {
        use lemonteavideo_core::command::PastedClip;
        let s = self.seq();
        let mut out: Vec<PastedClip> = Vec::new();
        for kind in [TrackKind::Video, TrackKind::Audio] {
            let tracks: Vec<&lemonteavideo_core::Track> = s.tracks.iter().filter(|t| t.kind == kind).collect();
            let mut mine = Vec::new();
            for (n, t) in tracks.iter().enumerate() {
                for (i, c) in t.clips.iter().enumerate() {
                    if !self.selected.contains(&c.id) {
                        continue;
                    }
                    let mut c = c.clone();
                    // 隣のクリップとの切れ目のトランジションは、隣もコピーしたときだけ残す
                    // (残すと貼り付けた先で頭のフェードイン・末尾のフェードアウトに変わるため)
                    let prev = (i > 0).then(|| &t.clips[i - 1]).filter(|p| p.end() == c.start);
                    if prev.is_some_and(|p| !self.selected.contains(&p.id)) {
                        c.transition_in = None;
                        c.audio_transition_in = None;
                    }
                    let next = t.clips.get(i + 1).filter(|q| q.start == c.end());
                    if next.is_some_and(|q| !self.selected.contains(&q.id)) {
                        c.transition_out = None;
                        c.audio_transition_out = None;
                    }
                    // 入っているグループのグレードも一緒に運ぶ (貼り付け先のタイムラインに足して付け替える)
                    let color_group = c.color.as_ref().and_then(|g| s.settings.color_groups.iter().find(|x| !g.group.is_empty() && x.id == g.group)).cloned();
                    mine.push(PastedClip { kind, track: n, clip: c, color_group });
                }
            }
            // 一番下のトラックを V1 / A1 に詰める（貼り付け先で重なれば上へずらす）
            let low = mine.iter().map(|c| c.track).min().unwrap_or(0);
            for c in &mut mine {
                c.track -= low;
            }
            out.extend(mine);
        }
        let t0 = out.iter().map(|c| c.clip.start).min().unwrap_or(Rational::ZERO);
        for c in &mut out {
            c.clip.start = c.clip.start - t0;
        }
        let n = out.len();
        if n > 0 {
            self.clipboard = out;
        }
        n
    }

    /// コピーしたクリップを、今のタイムラインの再生位置に貼り付ける（貼り付けたクリップを選ぶ）。貼り付けた数
    pub fn paste(&mut self) -> Result<usize, String> {
        if self.clipboard.is_empty() {
            return Err(tr!("コピーしたクリップがありません (クリップを選んで Ctrl+C)").into());
        }
        let at = self.snap(self.position());
        let out = self.apply(Command::PasteClips { timeline_id: self.seq_id.clone(), at, clips: self.clipboard.clone() })?;
        self.selected = out.created.clone();
        self.selected_markers.clear();
        self.selected_transitions.clear();
        Ok(out.created.len())
    }

    /// ロックしたトラックのクリップを選択から外す
    pub fn drop_locked_selection(&mut self) {
        if self.selected.is_empty() {
            return;
        }
        let s = self.seq();
        let locked: std::collections::HashSet<String> = s.tracks.iter().filter(|t| t.locked).flat_map(|t| t.clips.iter()).map(|c| c.id.clone()).collect();
        if !locked.is_empty() {
            self.selected.retain(|c| !locked.contains(c));
        }
    }

    /// 選んでいるクリップを削除して、後ろのクリップ・マーカーを前へ詰める（`Command::RippleDelete`。選んでいるマーカーは消すだけ）
    pub fn ripple_delete_selected(&mut self) -> Result<usize, String> {
        if !self.selected_transitions.is_empty() {
            return self.delete_selected();
        }
        self.drop_locked_selection();
        if self.selected.is_empty() {
            return self.delete_selected();
        }
        let mut cmds = vec![Command::RippleDelete { timeline_id: self.seq_id.clone(), clip_ids: self.selected.clone() }];
        cmds.extend(self.selected_markers.iter().filter(|m| self.seq().markers.iter().any(|x| x.id == **m)).map(|m| Command::RemoveMarker { timeline_id: self.seq_id.clone(), marker_id: m.clone() }));
        let n = self.selected.len();
        self.apply_batch(cmds)?;
        self.selected.clear();
        self.selected_markers.clear();
        Ok(n)
    }

    /// トラック `track_id` の時刻 `at` の隙間を詰める（`Command::CloseGap`）
    pub fn close_gap(&mut self, track_id: &str, at: f64) -> Result<(), String> {
        let at = self.snap(at);
        self.apply(Command::CloseGap { timeline_id: self.seq_id.clone(), track_id: track_id.to_string(), at }).map(|_| ())
    }

    pub fn delete_selected(&mut self) -> Result<usize, String> {
        if !self.selected_transitions.is_empty() {
            let sels = self.selected_transitions.clone();
            let n = self.edit_transitions(&sels, |_, _| None, None)?;
            self.selected_transitions.clear();
            return Ok(n);
        }
        let mut cmds: Vec<Command> = self.selected.iter().map(|c| Command::DeleteClip { timeline_id: self.seq_id.clone(), clip_id: c.clone() }).collect();
        cmds.extend(self.selected_markers.iter().filter(|m| self.seq().markers.iter().any(|x| x.id == **m)).map(|m| Command::RemoveMarker { timeline_id: self.seq_id.clone(), marker_id: m.clone() }));
        let n = cmds.len();
        self.apply_batch(cmds)?;
        self.selected.clear();
        self.selected_markers.clear();
        Ok(n)
    }

    // ---- トランジション ----

    /// トランジションの今の値
    pub fn transition_of(&self, s: &TrSel) -> Option<Transition> {
        let (ti, ci) = self.seq().find_clip(&s.clip)?;
        let c = &self.seq().tracks[ti].clips[ci];
        match (s.head, s.audio) {
            (true, false) => c.transition_in,
            (false, false) => c.transition_out,
            (true, true) => c.audio_transition_in,
            (false, true) => c.audio_transition_out,
        }
    }

    /// トランジションの長さの上限（秒）。切れ目にかかるものは前後の短い方のクリップの長さまで
    pub fn transition_limit(&self, s: &TrSel) -> f64 {
        let Some((ti, ci)) = self.seq().find_clip(&s.clip) else { return 0.0 };
        // core と同じ上限 (分割・トリムのあとの後片付けでもこれに詰める)
        lemonteavideo_core::command::transition_limit(&self.seq().tracks[ti], ci, s.head).as_f64()
    }

    /// トランジションを設定・解除する。`merge` があれば同じ値の続けての変更を 1 回の取り消しにまとめる
    pub fn set_transition(&mut self, s: &TrSel, tr: Option<Transition>, merge: Option<&str>) -> Result<(), String> {
        let cmd = self.transition_command(s, tr);
        match merge {
            Some(k) => self.apply_merged(cmd, k),
            None => self.apply(cmd),
        }
        .map(|_| ())
    }

    fn transition_command(&self, s: &TrSel, transition: Option<Transition>) -> Command {
        Command::SetClipTransition {
            timeline_id: self.seq_id.clone(),
            clip_id: s.clip.clone(),
            edge: if s.head { TransitionEdge::In } else { TransitionEdge::Out },
            audio: s.audio,
            transition,
        }
    }

    /// トランジションの長さの上限（フレーム。1 以上）
    pub fn transition_max_frames(&self, s: &TrSel) -> i64 {
        ((self.transition_limit(s) * self.fps().as_f64() + 1e-6).floor() as i64).max(1)
    }

    /// 複数のトランジションをまとめて変える（1 回の「元に戻す」で戻る）。`f` は今の値から新しい値を返す（None は外す）。
    /// 長さは、それぞれの上限（前後のクリップの長さ）までに詰める。返すのは変えた数
    pub fn edit_transitions(&mut self, sels: &[TrSel], f: impl Fn(&TrSel, Transition) -> Option<Transition>, merge: Option<&str>) -> Result<usize, String> {
        let fps = self.fps();
        let cmds: Vec<Command> = sels
            .iter()
            .filter_map(|s| {
                let cur = self.transition_of(s)?;
                let new = f(s, cur).map(|t| Transition { duration: if t.duration == cur.duration { cur.duration } else { t.duration.min(Rational::from_frames(self.transition_max_frames(s), fps)) }, ..t });
                (new != Some(cur)).then(|| self.transition_command(s, new))
            })
            .collect();
        let n = cmds.len();
        if n > 0 {
            match merge {
                Some(k) => self.apply_batch_merged(cmds, k)?,
                None => self.apply_batch(cmds)?,
            };
        }
        Ok(n)
    }

    /// 今のタイムラインの、効いているトランジションすべて（トラックの順、時刻の順）
    pub fn transitions(&self) -> Vec<TrPlace> {
        let mut v = Vec::new();
        for (ti, t) in self.seq().tracks.iter().enumerate() {
            let audio = t.kind == TrackKind::Audio;
            for (ci, c) in t.clips.iter().enumerate() {
                let (tin, tout) = if audio { (c.audio_transition_in, c.audio_transition_out) } else { (c.transition_in, c.transition_out) };
                let place = |head: bool, tr: Transition, prev: Option<String>| TrPlace {
                    sel: TrSel { clip: c.id.clone(), audio, head },
                    ti,
                    prev,
                    anchor: if head { c.start } else { c.end() }.as_f64(),
                    dur: tr.duration.as_f64(),
                    max: lemonteavideo_core::command::transition_limit(t, ci, head).as_f64(),
                };
                if let Some(tr) = tin {
                    let prev = (ci > 0).then(|| &t.clips[ci - 1]).filter(|p| p.end() == c.start).map(|p| p.id.clone());
                    v.push(place(true, tr, prev));
                }
                // 末尾は、後ろに接するクリップがないときだけ効く（フェードアウト）
                if let Some(tr) = tout.filter(|_| t.clips.get(ci + 1).is_none_or(|n| n.start != c.end())) {
                    v.push(place(false, tr, None));
                }
            }
        }
        v
    }

    /// 選んでいるクリップに付いているトランジション（切れ目のものは、前後のクリップを両方選んでいるときだけ。ロックしたトラックは除く）
    pub fn transitions_of_selected_clips(&self) -> Vec<TrSel> {
        let picked: std::collections::HashSet<&String> = self.selected.iter().collect();
        let on = |t: &TrPlace| !self.seq().tracks[t.ti].locked && picked.contains(&t.sel.clip) && t.prev.as_ref().is_none_or(|p| picked.contains(p));
        self.transitions().into_iter().filter(on).map(|t| t.sel).collect()
    }

    pub fn select_transition(&mut self, s: TrSel) {
        self.select_transitions(vec![s]);
    }

    pub fn select_transitions(&mut self, v: Vec<TrSel>) {
        self.selected.clear();
        self.selected_markers.clear();
        self.selected_transitions = v;
    }

    /// Ctrl+クリック: トランジションを今の選択に足す・外す（クリップ・マーカーの選択は外す）
    pub fn toggle_transition(&mut self, s: TrSel) {
        let mut v = std::mem::take(&mut self.selected_transitions);
        match v.iter().position(|x| *x == s) {
            Some(i) => drop(v.remove(i)),
            None => v.push(s),
        }
        self.select_transitions(v);
    }

    /// トランジションを新しく置くときの長さ: カットとカットの間は 0.5 秒、フェードイン・フェードアウトは 1 秒、飾りのあるもの（流れ星・猫など）と
    /// ガラスが割れるは、動きが見えるように 2 秒、自作のものは、アニメーションの長さ。クリップが短ければ短く。1 フレームも入らなければ None
    pub fn new_transition_length(&self, s: &TrSel, kind: TransitionKind) -> Option<Rational> {
        let fps = self.fps();
        let frame = 1.0 / fps.as_f64();
        let limit = self.transition_limit(s);
        if limit < frame {
            return None;
        }
        let at_cut = s.head && self.seq().find_clip(&s.clip).is_some_and(|(ti, ci)| ci > 0 && self.seq().tracks[ti].clips[ci - 1].end() == self.seq().tracks[ti].clips[ci].start);
        let length = self.kind_secs(kind).unwrap_or(if at_cut { CUT_TRANSITION_SECS } else { FADE_SECS });
        Some(Rational::from_seconds_f64((limit - frame * 0.5).min(length), 1000).snap_to_frame(fps).max(Rational::new(fps.den(), fps.num())))
    }

    /// `s` にあるトランジション `cur` の種類を変えたもの。長さはそのまま。ただし、動きを見せるもの（飾り・ガラス）とほかのものの間で変えるとき、
    /// 長さが置いたときのままなら、新しい種類の長さにする（0.5 秒のままの猫は、何が起きたか分からない）
    pub fn with_kind(&self, s: &TrSel, cur: Transition, kind: TransitionKind) -> Transition {
        let untouched = self.kind_secs(kind) != self.kind_secs(cur.kind) && self.new_transition_length(s, cur.kind) == Some(cur.duration);
        Transition { kind, duration: self.new_transition_length(s, kind).filter(|_| untouched).unwrap_or(cur.duration) }
    }

    /// クリップの頭か末尾にトランジションを足して選択する（長さは `new_transition_length`）。
    /// 末尾の先に接しているクリップがあれば、その切れ目（次のクリップの頭）に足す
    pub fn add_transition(&mut self, clip_id: &str, audio: bool, head: bool) -> Result<(), String> {
        self.place_transition(clip_id, audio, head, None)
    }

    /// `add_transition` の種類を指定する版（None は既定）。その場所にもうトランジションがあれば種類を変える（`with_kind`）
    pub fn place_transition(&mut self, clip_id: &str, audio: bool, head: bool, kind: Option<TransitionKind>) -> Result<(), String> {
        let (ti, ci) = self.seq().find_clip(clip_id).ok_or(tr!("クリップがありません"))?;
        let t = &self.seq().tracks[ti];
        let c = &t.clips[ci];
        let s = match t.clips.get(ci + 1).filter(|n| !head && n.start == c.end()) {
            Some(n) => TrSel { clip: n.id.clone(), audio, head: true },
            None => TrSel { clip: clip_id.to_string(), audio, head },
        };
        let vr = self.seq().settings.vr.is_vr();
        let kind = match kind {
            Some(k) => k,
            None if audio => self.default_audio_tr,
            // 既定にした自作のトランジションが、一覧にない・VR のタイムラインで使えないときは、クロスディゾルブ
            None if self.default_video_tr.own().is_some() && (vr || self.kind_secs(self.default_video_tr).is_none()) => TransitionKind::CrossDissolve,
            None => self.default_video_tr,
        };
        if let Some(cur) = self.transition_of(&s) {
            if cur.kind != kind {
                self.change_kind(std::slice::from_ref(&s), kind)?;
            }
            self.select_transition(s);
            return Ok(());
        }
        if vr && kind.own().is_some() {
            return Err(tr!("自作のトランジションは、VR のタイムラインでは使えません").into());
        }
        let duration = self.new_transition_length(&s, kind).ok_or(tr!("クリップが短すぎてトランジションを付けられません"))?;
        let mark = self.editor.undo_mark();
        let kind = self.adopt_kind(kind)?;
        let r = self.set_transition(&s, Some(Transition { kind, duration }), None);
        self.editor.join_undo(mark);
        r?;
        self.select_transition(s);
        Ok(())
    }

    /// 再生位置のマルチカメラクリップのアングルを切り替える。返すのは利用者への知らせ。
    /// - 再生中（または環境設定でカットを入れる設定のとき）: 再生位置でカットを入れ、そこから先（次のカットまで）を切り替える
    /// - 再生していないとき: カットを入れず、再生位置にあるクリップ（カットで分かれた区間）全体を切り替える
    ///
    /// 終わりまで再生して自動で止まったすぐあとは、再生中のつもりで押したものなので、最後のカットから後ろを全部替えてしまわないように、
    /// 止まる前に押したものは、そのときの所でカットを入れ、止まってから押したものでは、何もしない
    pub fn switch_angle(&mut self, idx: usize) -> Result<String, String> {
        /// 止まってから、これだけの間（秒）
        const LATE: f64 = 0.7;
        let (mut cut, mut pos) = (self.playing || self.angle_cut_when_stopped, self.position());
        if let Some((at, end)) = self.ended.filter(|_| !self.playing) {
            let since = (lemonteavideo_media::clock::ticks() - at) as f64 / 1e7;
            if self.ago > since {
                (cut, pos) = (true, (end - (self.ago - since) * self.speed).max(0.0));
            } else if since < LATE {
                return Err(tr!("再生が終わったところなので、切り替えていません").into());
            }
        }
        let at = self.snap(pos);
        // タイルに出しているマルチカメラと同じクリップを切り替える (マルチカメラとして使っていないグループは対象にしない)
        if let Some((track_id, clip)) = self.multicam_clip_at(pos) {
            if let ClipSource::Sequence { timeline_id, .. } = &clip.source {
                let mc = self.editor.project.sequence(timeline_id).ok_or(tr!("マルチカメラがありません"))?;
                let a = mc.angles().into_iter().nth(idx).ok_or(tf!("アングル {} はありません", idx + 1))?;
                let (angle_id, name) = (a.id.clone(), a.name.clone());
                if cut {
                    self.apply(Command::SwitchAngleAt { timeline_id: self.seq_id.clone(), track_id, at, angle_id })?;
                    return Ok(tf!("アングル {} ({name}) に切り替え", idx + 1));
                }
                let fps = self.fps().as_f64();
                let range = tf!("{}〜{}", crate::timeline_ui::fmt_tc(clip.start.as_f64(), fps), crate::timeline_ui::fmt_tc(clip.end().as_f64(), fps));
                if !matches!(&clip.source, ClipSource::Sequence { angle_id: Some(cur), .. } if *cur == angle_id) {
                    let clip_id = clip.id.clone();
                    self.apply(Command::SetClipAngle { timeline_id: self.seq_id.clone(), clip_id, angle_id })?;
                }
                return Ok(tf!("{range} のクリップをアングル {} ({name}) に切り替え", idx + 1));
            }
        }
        Err(tr!("再生位置にマルチカメラのクリップがありません").into())
    }

    /// 再生位置のマルチカメラのクリップ: (トラック ID, クリップ)。選択中のトラックを優先し、なければ上のトラックから
    pub fn multicam_clip_at(&self, t: f64) -> Option<(String, Clip)> {
        let at = Rational::from_seconds_on_grid(t, self.fps());
        let s = self.seq();
        let order: Vec<&lemonteavideo_core::Track> = match &self.selected_track {
            Some(id) => s.tracks.iter().filter(|t| &t.id == id).chain(s.tracks.iter().rev().filter(|t| &t.id != id)).collect(),
            None => s.tracks.iter().rev().collect(),
        };
        for tr in order.into_iter().filter(|t| t.kind == TrackKind::Video) {
            let Some(i) = tr.clip_index_at(at) else { continue };
            let c = &tr.clips[i];
            if let ClipSource::Sequence { timeline_id, angle_id: Some(_), .. } = &c.source {
                if self.editor.project.sequence(timeline_id).is_some() {
                    return Some((tr.id.clone(), c.clone()));
                }
            }
        }
        None
    }

    /// 再生位置のマルチカメラのネスト内の時刻（フレーム単位）: (マルチカメラ ID, 時刻)
    pub fn nest_at_playhead(&self) -> Option<(String, Rational)> {
        let pos = self.position();
        let (_, c) = self.multicam_clip_at(pos)?;
        let ClipSource::Sequence { timeline_id, .. } = &c.source else { return None };
        Some((timeline_id.clone(), c.local_time(self.snap(pos))))
    }

    /// マルチカメラの音声の扱いを変える。
    /// `in_out` が true でイン点・アウト点があれば、その区間だけ（「この曲だけ別のカメラの音声」）。
    /// それ以外は再生位置から、次に音声を切り替えた所まで。
    pub fn set_multicam_audio(&mut self, mode: MulticamAudioMode, in_out: bool) -> Result<String, String> {
        let range = match (in_out, self.in_point, self.out_point) {
            (true, Some(i), Some(o)) if o > i => Some((i, o)),
            (true, _, _) => return Err(tr!("イン点 (I) とアウト点 (O) を先に設定してください").into()),
            _ => None,
        };
        let start_t = range.map(|r| r.0).unwrap_or_else(|| self.position());
        let (video_track, clip) = self.multicam_clip_at(start_t).ok_or(tr!("その位置にマルチカメラのクリップがありません"))?;
        let ClipSource::Sequence { timeline_id: mc_id, .. } = &clip.source else { unreachable!() };
        // 音声トラックに同じグループのクリップがあれば、音声はそちらで変える
        // (フレームの区切りにそろえる。丸めでクリップの頭より手前になると、音声トラックのクリップが見つからない)
        let at_r = Rational::from_seconds_on_grid(start_t, self.fps());
        let track_id = self
            .seq()
            .tracks
            .iter()
            .filter(|t| t.kind == TrackKind::Audio)
            .find(|t| t.clip_index_at(at_r).is_some_and(|i| matches!(&t.clips[i].source, ClipSource::Sequence { timeline_id, .. } if timeline_id == mc_id)))
            .map(|t| t.id.clone())
            .unwrap_or(video_track);
        let label = audio_mode_label(&self.editor.project, mc_id, &mode);
        let (start, end) = match range {
            Some((i, o)) => (self.snap(i), Some(self.snap(o))),
            None => (self.snap(start_t), None),
        };
        self.apply(Command::SetMulticamAudioRange { timeline_id: self.seq_id.clone(), track_id, start, end, audio_mode: mode })?;
        let fps = self.fps().as_f64();
        Ok(match end {
            Some(e) => tf!("{}〜{} の音声: {label}", crate::timeline_ui::fmt_tc(start.as_f64(), fps), crate::timeline_ui::fmt_tc(e.as_f64(), fps)),
            None => tf!("{} から先の音声: {label}", crate::timeline_ui::fmt_tc(start.as_f64(), fps)),
        })
    }

    /// 文字クリップを再生位置に追加
    pub fn add_text(&mut self) -> Result<(), String> {
        // 大きさと縁取りは、1080 の高さで 96 px / 6 px になる割合 (8K でも読める大きさ)
        let k = self.seq().settings.flat_frame().1 as f64 / 1080.0;
        let d = lemonteavideo_core::TextStyle::default();
        let style = lemonteavideo_core::TextStyle { size: (d.size * k).round().max(1.0), outline_width: (d.outline_width * k * 10.0).round() / 10.0, font: lemonteavideo_render::fonts::new_text_spec(), ..d };
        self.place(ClipSource::Text { text: tr!("テキスト").into(), style })?;
        self.focus_text = true;
        Ok(())
    }

    pub fn add_marker(&mut self) -> Result<(), String> {
        self.add_marker_at(self.position())
    }

    /// 時刻 `t` (秒) にマーカーを付ける
    pub fn add_marker_at(&mut self, t: f64) -> Result<(), String> {
        let t = self.marker_time(t);
        let n = self.seq().markers.len() + 1;
        self.apply(Command::AddMarker { timeline_id: self.seq_id.clone(), time: t, name: tf!("マーカー {n}"), comment: String::new() })?;
        Ok(())
    }
}

/// 時刻 t (秒) のフレーム番号。フレームの頭の時刻を f64 にした値が少し手前にずれても、そのフレームにする
pub fn frame_of(t: f64, fps: f64) -> i64 {
    (t.max(0.0) * fps + 1e-3).floor() as i64
}

/// リンクしたクリップのずれ（秒。0 でないものだけ）。
/// リンクしたクリップは、素材の同じ時刻がタイムラインの同じ位置に来る（`start - source_in` が等しい）のが本来の形で、
/// その差がずれ。+ は相手より後ろ (遅れて出る)、- は前 (早く出る)。
/// 比べるのは同じリンクで同じ素材のもの（映像と音声、同じ素材の別の音声、グループ・マルチカメラの映像と音声）だけ。
/// 別の素材同士（手でリンクした別の録音など）は、そろっている形が分からないので出さない。
/// 3 つ以上なら、いちばん多い値（同じ数なら上の映像トラックのもの）を基準にして、それと違うクリップに差を出す。
/// 基準のクリップには、時間が重なっている違うクリップが 1 つの値だけのとき、その反対の値を出す（2 つなら両方に ±）
pub fn link_offsets(s: &Sequence) -> std::collections::HashMap<String, Rational> {
    use std::collections::HashMap;
    // (リンク, 素材) → (トラックの順, 映像トラックか, クリップ)
    let mut groups: HashMap<(&str, &str), Vec<(usize, bool, &Clip)>> = HashMap::new();
    for (ti, t) in s.tracks.iter().enumerate() {
        for c in &t.clips {
            let Some(link) = c.link.as_deref() else { continue };
            let src = match &c.source {
                ClipSource::Media { media_id, .. } => media_id.as_str(),
                ClipSource::Sequence { timeline_id, .. } => timeline_id.as_str(),
                ClipSource::Text { .. } | ClipSource::Animation { .. } => continue,
            };
            groups.entry((link, src)).or_default().push((ti, t.kind == TrackKind::Video, c));
        }
    }
    let mut out = HashMap::new();
    for clips in groups.values() {
        if clips.len() < 2 {
            continue;
        }
        // 素材の 0 秒が来るタイムラインの時刻（速度を変えたクリップも）
        let d = |c: &Clip| c.timeline_time(Rational::ZERO);
        if clips.iter().all(|x| d(x.2) == d(clips[0].2)) {
            continue;
        }
        // 基準: いちばん多い値。同じ数なら上の映像トラック（トラックの順で先）のもの
        let first = clips.iter().min_by_key(|x| (!x.1, x.0)).map(|x| d(x.2)).unwrap_or_default();
        let mut counts: Vec<(Rational, usize)> = Vec::new();
        for x in clips {
            match counts.iter_mut().find(|(v, _)| *v == d(x.2)) {
                Some(e) => e.1 += 1,
                None => counts.push((d(x.2), 1)),
            }
        }
        let max = counts.iter().map(|e| e.1).max().unwrap_or(0);
        let base = if counts.iter().any(|e| e.0 == first && e.1 == max) { first } else { counts.iter().find(|e| e.1 == max).map(|e| e.0).unwrap_or(first) };
        for x in clips {
            let dx = d(x.2);
            if dx != base {
                out.insert(x.2.id.clone(), dx - base);
                continue;
            }
            // 基準のクリップ: 時間が重なっている違うクリップの値が 1 つだけなら、その反対
            let mut vals = clips.iter().filter(|o| d(o.2) != base && o.2.start < x.2.end() && x.2.start < o.2.end()).map(|o| d(o.2));
            if let Some(v) = vals.next() {
                if vals.all(|w| w == v) {
                    out.insert(x.2.id.clone(), base - v);
                }
            }
        }
    }
    out
}

/// ずれの表示（クリップの上の数字）。1 秒より小さければフレーム数 (+12f)、1 分より小さければ秒とフレーム (+2秒05f)、それ以上は分と秒 (+1分02秒)。
/// フレームの途中のずれ (サンプル単位) は小数 1 桁のフレーム (+0.5f)。0 なら None
pub fn offset_label(off: Rational, fps: Rational) -> Option<String> {
    let fps_f = fps.as_f64();
    let frames = off.as_f64() * fps_f;
    if frames.abs() < 0.05 {
        return None;
    }
    let sign = if frames < 0.0 { '-' } else { '+' };
    let a = frames.abs();
    let per_sec = fps_f.round().max(1.0);
    if (a - a.round()).abs() > 0.05 && a < per_sec {
        return Some(format!("{sign}{a:.1}f"));
    }
    let n = a.round() as i64;
    let ps = per_sec as i64;
    let secs = off.as_f64().abs();
    Some(if n < ps {
        format!("{sign}{n}f")
    } else if secs < 60.0 {
        tf!("{sign}{}秒{:02}f", n / ps, n % ps)
    } else {
        tf!("{sign}{}分{:02}秒", (secs / 60.0) as i64, (secs % 60.0) as i64)
    })
}

/// 素材の表示名
pub fn media_name(p: &Project, media_id: &str) -> String {
    let Some(m) = p.media(media_id) else { return media_id.to_string() };
    // 作曲プロジェクトから作った素材は、もとの曲の名前で
    let song = lemonteavideo_plugin::song::original(m);
    song.as_deref().unwrap_or(Path::new(&m.path)).file_name().map_or_else(|| m.path.clone(), |n| n.to_string_lossy().into_owned())
}

/// 同期位置を変えるコマンド: ネスト時刻 `nest` が途中からの同期位置の区間なら、その区間の同期位置を変える
/// アングルの同期位置を変えるコマンド: クリップが 1 つならアングル全体をずらし、
/// 途中で分けてある（クリップが 2 つ以上）なら時刻 `nest` のクリップだけを合わせ直す
pub fn offset_cmd(mc: &Sequence, angle_id: &str, nest: Rational, off: f64) -> Command {
    let offset = Rational::from_seconds_f64(off, 48000);
    let n = mc.track(angle_id).map(|t| t.clips.len()).unwrap_or(0);
    if n > 1 {
        Command::SetAngleOffsetAt { timeline_id: mc.id.clone(), angle_id: angle_id.to_string(), at: nest, offset }
    } else {
        Command::SetAngleOffset { timeline_id: mc.id.clone(), angle_id: angle_id.to_string(), offset }
    }
}

/// アングルの途中で分けた区間（時刻 `at` から始まるクリップ）を、直前とつなげ直すコマンド
pub fn join_cmd(mc: &Sequence, angle_id: &str, at: Rational) -> Option<Command> {
    let hit = mc.angle_at(angle_id, at)?;
    Some(Command::JoinClips { timeline_id: mc.id.clone(), clip_id: hit.clip_id })
}

/// アングルを時刻 `at` で分けるコマンド（途中から大きくずれたアングル用）。映像と組の音声のクリップを同じ位置で分ける
pub fn split_angle_cmd(mc: &Sequence, angle_id: &str, at: Rational) -> Option<Vec<Command>> {
    let hit = mc.angle_at(angle_id, at)?;
    let c = mc.track(angle_id)?.clips.iter().find(|c| c.id == hit.clip_id)?;
    if c.start >= at {
        return None;
    }
    let mut cmds = vec![Command::SplitClip { timeline_id: mc.id.clone(), clip_id: hit.clip_id, at }];
    for t in mc.angle_audio_tracks(angle_id).filter(|t| t.id != angle_id) {
        if let Some(i) = t.clip_index_at(at).filter(|&i| t.clips[i].start < at) {
            cmds.push(Command::SplitClip { timeline_id: mc.id.clone(), clip_id: t.clips[i].id.clone(), at });
        }
    }
    Some(cmds)
}

/// グループに音声があるか（素材の音声、中のグループの音声）
pub fn group_has_audio(p: &Project, s: &Sequence, depth: u32) -> bool {
    if depth > 8 {
        return false;
    }
    s.tracks.iter().flat_map(|t| t.clips.iter().map(move |c| (t.kind, c))).any(|(kind, c)| match &c.source {
        ClipSource::Media { media_id, .. } => {
            let has = p.media(media_id).and_then(|m| m.info.as_ref()).is_some_and(|i| !i.audio.is_empty());
            has && kind == TrackKind::Audio
        }
        ClipSource::Sequence { timeline_id, .. } => p.sequence(timeline_id).is_some_and(|inner| group_has_audio(p, inner, depth + 1)),
        ClipSource::Text { .. } | ClipSource::Animation { .. } => false,
    })
}

/// マルチカメラの音声の扱いの表示名
pub fn audio_mode_label(p: &Project, mc_id: &str, m: &MulticamAudioMode) -> String {
    match m {
        MulticamAudioMode::Mixed => tr!("ミックス").into(),
        MulticamAudioMode::FollowVideo => tr!("映像に合わせる").into(),
        MulticamAudioMode::None => tr!("なし").into(),
        MulticamAudioMode::Angle(id) => {
            let mc = p.sequence(mc_id);
            let i = mc.and_then(|s| s.angles().iter().position(|a| &a.id == id));
            match (mc, i) {
                (Some(s), Some(i)) => tf!("{} {} のみ", i + 1, s.angles()[i].name),
                _ => tf!("{id} のみ"),
            }
        }
    }
}

/// 音声の扱いの選択肢: ミックス / 映像に合わせる / 各アングルのみ / なし
pub fn audio_mode_choices(p: &Project, mc_id: &str) -> Vec<(String, MulticamAudioMode)> {
    let mut v = vec![MulticamAudioMode::Mixed, MulticamAudioMode::FollowVideo];
    if let Some(s) = p.sequence(mc_id) {
        v.extend(s.angles().iter().map(|a| MulticamAudioMode::Angle(a.id.clone())));
    }
    v.push(MulticamAudioMode::None);
    v.into_iter().map(|m| (audio_mode_label(p, mc_id, &m), m)).collect()
}

/// クリップの表示名
pub fn clip_label(p: &Project, src: &ClipSource) -> String {
    match src {
        ClipSource::Media { media_id, stream_index: Some(si) } => {
            // 音声トラックが複数ある素材は何番目の音声か、映像トラックが複数ある素材は何番目の映像かを付ける
            let m = p.media(media_id);
            let audio = m.and_then(|m| m.info.as_ref()).and_then(|i| i.audio.iter().position(|a| a.stream_index == *si)).map(|k| k + 1);
            let video = m.filter(|m| m.video_tracks().len() > 1).and_then(|m| m.video_tracks().iter().position(|v| v.stream_index == *si)).map(|k| k + 1);
            match (audio, video) {
                (Some(n), _) => tf!("{} [音声 {n}]", media_name(p, media_id)),
                (None, Some(n)) => tf!("{} [映像 {n}]", media_name(p, media_id)),
                _ => media_name(p, media_id),
            }
        }
        ClipSource::Media { media_id, .. } => media_name(p, media_id),
        ClipSource::Sequence { timeline_id, angle_id, .. } => {
            let s = p.sequence(timeline_id);
            let a = angle_id.as_deref().and_then(|a| s.and_then(|s| s.angle(a)));
            match (s, a) {
                (Some(s), Some(a)) => format!("{} / {}", a.name, s.name),
                (Some(s), None) => s.name.clone(),
                _ => timeline_id.clone(),
            }
        }
        ClipSource::Text { text, .. } => format!("T {}", text.replace('\n', " ")),
        ClipSource::Animation { animation_id, .. } => p.animation(animation_id).map_or_else(|| animation_id.clone(), |a| a.name.clone()),
    }
}

/// クリップの名前の頭に付けるアイコン: タイムライン・グループを丸ごと置いたクリップ（アングルを選んだものは付けない）
pub fn clip_icon(p: &Project, src: &ClipSource) -> Option<lemonteavideo_ui::icons::Icon> {
    use lemonteavideo_ui::icons::Icon;
    match src {
        ClipSource::Sequence { timeline_id, angle_id: None, .. } => p.sequence(timeline_id).map(|s| match s.kind {
            lemonteavideo_core::SequenceKind::Multicam => Icon::Multicam,
            lemonteavideo_core::SequenceKind::Group => Icon::Group,
            lemonteavideo_core::SequenceKind::Timeline => Icon::Timeline,
        }),
        ClipSource::Animation { .. } => Some(Icon::Animation),
        _ => None,
    }
}

#[cfg(test)]
mod frame_tests {
    use super::frame_of;
    use lemonteavideo_core::Rational;

    /// 矢印キーで 1 フレームずつ進めたとき、どのフレームでも止まらず、飛ばさない
    #[test]
    fn step_one_frame_never_sticks() {
        for fps in [Rational::new(60, 1), Rational::new(30000, 1001), Rational::new(60000, 1001), Rational::new(24, 1), Rational::new(25, 1)] {
            let f = fps.as_f64();
            for n in 0..20000i64 {
                let t = Rational::from_frames(n, fps).as_f64();
                assert_eq!(frame_of(t, f), n, "fps {f} フレーム {n}");
                // 前の方式 (マイクロ秒に丸めて切り捨て) で起きていたずれも、同じフレームになる
                let us = Rational::from_seconds_f64(t, 1_000_000).as_f64();
                assert_eq!(frame_of(us, f), n, "fps {f} フレーム {n} (マイクロ秒)");
            }
        }
    }
}

/// 初めて動画を読み込んだときのタイムライン設定の合わせ方
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MatchChoice {
    /// 設定を合わせ、解像度が変わるときは配置も合わせる（`Doc::layout_adjust` に従う）
    Adjust,
    /// 設定だけ合わせる（配置はそのまま）
    SettingsOnly,
    /// 合わせない
    Keep,
}

/// 初めて動画を読み込んだときに合わせるタイムライン設定と、配置を合わせると元の画素より大きく拡大される画像のクリップ
#[derive(Clone, Debug)]
pub struct FirstMatch {
    pub settings: SequenceSettings,
    /// 拡大される画像のクリップの数（グループの中も含む）
    pub upscaled_images: usize,
    /// そのうち一番大きい拡大（1 = 元の画素どおり）
    pub max_scale: f64,
}

/// 拡大すると粗くなる素材（画像ファイル。SVG のように描き直せる形式は除く）
pub fn is_raster_image(m: &lemonteavideo_core::Media) -> bool {
    !is_vector_image(m) && m.info.as_ref().and_then(|i| i.video.as_ref()).is_some_and(|v| v.still)
}

/// 表示する大きさで描き直せる画像（SVG）。拡大の代わりに大きさ (画素) で調整する
pub fn is_vector_image(m: &lemonteavideo_core::Media) -> bool {
    lemonteavideo_render::svg::is_svg_path(std::path::Path::new(&m.path))
}

/// タイムライン `s` の映像トラックの画像のクリップの、元の画素に対する拡大（グループの中はグループのクリップの拡大を掛ける）
fn raster_scales(p: &Project, s: &Sequence, outer: f64, depth: u32) -> Vec<f64> {
    let mut out = Vec::new();
    if depth > 8 {
        return out;
    }
    for t in s.tracks.iter().filter(|t| t.kind == TrackKind::Video) {
        for c in &t.clips {
            let k = outer * c.transform.as_ref().map(|t| t.scale).unwrap_or(1.0);
            match &c.source {
                ClipSource::Media { media_id, .. } if p.media(media_id).is_some_and(is_raster_image) => out.push(k),
                ClipSource::Sequence { timeline_id, angle_id: None, .. } => {
                    if let Some(g) = p.sequence(timeline_id) {
                        out.extend(raster_scales(p, g, k, depth + 1));
                    }
                }
                _ => {}
            }
        }
    }
    out
}

/// タイムライン設定を素材に合わせるのは、プロジェクトに初めて動画を読み込んだときだけ
#[cfg(test)]
mod import_tests {
    use super::*;

    fn media(name: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../testmedia").join(name)
    }

    /// 8K の素材か。小さい素材 (gen_testmedia.ps1 -Small。CI) では、8K を前提にした試験を飛ばす
    fn is_8k(p: &PathBuf) -> bool {
        let w = Doc::probe_files(std::slice::from_ref(p)).unwrap()[0].1.video.as_ref().map(|v| v.width);
        if w != Some(7680) {
            lemonteavideo_core::testsupport::skip_optional("8K の testmedia/cam1.mov");
        }
        w == Some(7680)
    }

    #[test]
    fn first_video_import_matches_timeline() {
        let (cam1, cam2, wav) = (media("cam1.mov"), media("cam2.mov"), media("master.wav"));
        if !cam1.exists() || !wav.exists() {
            eprintln!("testmedia がないので飛ばす");
            return;
        }
        if !is_8k(&cam1) {
            return;
        }
        let mut doc = Doc::new_empty();
        let st0 = doc.seq().settings.clone();
        let v1 = doc.seq().tracks.iter().find(|t| t.kind == TrackKind::Video).map(|t| t.id.clone());
        // 文字のクリップを先に置いておく（4K のタイムラインで位置 x 100）
        let vt = match v1 {
            Some(v) => v,
            None => doc.apply(Command::AddTrack { timeline_id: doc.seq_id.clone(), kind: TrackKind::Video, name: "V1".into() }).unwrap().created[0].clone(),
        };
        let style = lemonteavideo_core::TextStyle { size: 100.0, x: 100.0, ..Default::default() };
        doc.apply(Command::AddClip { timeline_id: doc.seq_id.clone(), track_id: vt, source: ClipSource::Text { text: "a".into(), style }, start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::integer(5), link: None }).unwrap();
        // 音声だけ: 合わせない
        doc.import(std::slice::from_ref(&wav)).unwrap();
        assert_eq!(doc.seq().settings, st0);
        // 初めての動画 (8K): 合わせる。文字の配置も 2 倍に (自動調整 ON)。素材の追加と 1 回の Undo
        let ids = doc.import(std::slice::from_ref(&cam1)).unwrap();
        assert_eq!(ids.len(), 1);
        assert_eq!((doc.seq().settings.width, doc.seq().settings.height), (7680, 4320));
        let text_x = |doc: &Doc| doc.seq().tracks.iter().flat_map(|t| t.clips.iter()).find_map(|c| match &c.source {
            ClipSource::Text { style, .. } => Some(style.x),
            _ => None,
        });
        assert_eq!(text_x(&doc), Some(200.0));
        assert!(doc.undo());
        assert_eq!((doc.seq().settings.clone(), text_x(&doc), doc.editor.project.media.len()), (st0.clone(), Some(100.0), 1));
        assert!(doc.redo());
        // 2 つ目からの動画では合わせない（手で 4K に戻しても変わらない）
        doc.apply(Command::SetTimelineSettings { timeline_id: doc.seq_id.clone(), settings: st0.clone(), adjust: None }).unwrap();
        doc.import(std::slice::from_ref(&cam2)).unwrap();
        assert_eq!(doc.seq().settings, st0);
        // 空のタイムラインに置いても合わせない
        let tl = doc.apply(Command::CreateTimeline { name: "tl2".into(), settings: Some(lemonteavideo_core::SequenceSettings { width: 1920, height: 1080, ..st0.clone() }) }).unwrap().created[0].clone();
        doc.seq_id = tl.clone();
        doc.place_at(ClipSource::Media { media_id: ids[0].clone(), stream_index: None }, Rational::ZERO, None).unwrap();
        assert_eq!((doc.seq().settings.width, doc.seq().settings.height), (1920, 1080));
    }

    /// アニメーションがあるときは、初めての動画でもタイムライン設定を変えずに、そう知らせる。自作のトランジションや文字の出し方だけなら、いつもどおり合わせる
    #[test]
    fn animations_keep_the_timeline_settings() {
        use lemonteavideo_core::animation::AnimationKind;
        let add = |kind: Option<AnimationKind>, choice: MatchChoice| {
            let mut d = Doc::new_empty();
            let before = d.seq().settings.clone();
            if let Some(k) = kind {
                crate::animation_ui::create(&mut d, k).unwrap();
            }
            let probed = vec![(PathBuf::from("C:/ltv_test/a.mp4"), super::roll_tests::info(10))];
            assert_eq!(d.first_video_match(&probed).is_some(), kind != Some(AnimationKind::Animation), "{kind:?}");
            let ids = d.import_probed(probed, choice).unwrap();
            assert_eq!(ids.len(), 1);
            let kept = d.seq().settings == before;
            // 走査のある素材を自動で直すとき・確認の画面のはじめの値も、同じ決まりで
            let video = d.editor.project.media(&ids[0]).unwrap().info.as_ref().unwrap().video.clone().unwrap();
            let det = lemonteavideo_media::source_fx::Detection { tag: Some(lemonteavideo_core::Scan::Interlaced(Some(lemonteavideo_core::FieldOrder::Tff))), frames: 1, flagged: 1, flagged_tff: 1, idet: None, sample_aspect: Some(Rational::new(4, 3)), width: video.width, height: video.height, frame_rate: video.frame_rate, video_tracks: 1 };
            (kept, d.last_notice.take(), crate::source_ui::auto_fx(&d, &ids[0], &det).1)
        };
        for k in [None, Some(AnimationKind::Transition), Some(AnimationKind::TextIn), Some(AnimationKind::TextOut)] {
            let (kept, notice, auto) = add(k, MatchChoice::Adjust);
            assert!(!kept && notice.is_some_and(|n| n.contains("最初の動画")) && auto, "{k:?}");
        }
        let (kept, notice, auto) = add(Some(AnimationKind::Animation), MatchChoice::Adjust);
        assert!(kept && notice.is_some_and(|n| n.contains("アニメーション")) && !auto);
        // 合わせないと決めているときは、知らせない
        assert_eq!(add(Some(AnimationKind::Animation), MatchChoice::Keep).1, None);
    }

    /// タイムラインがいくつもあるとき: ほかのタイムラインだけのアニメーションなら、今のタイムラインはふだんどおり最初の動画に合わせる。
    /// 置いてあれば（グループの中でも）合わせない
    #[test]
    fn only_the_animations_of_this_timeline_keep_its_settings() {
        let add = |place: u32| {
            let mut d = Doc::new_empty();
            crate::animation_ui::create(&mut d, lemonteavideo_core::animation::AnimationKind::Animation).unwrap();
            let (first, before) = (d.seq_id.clone(), d.seq().settings.clone());
            let id = d.editor.project.animations[0].id.clone();
            let second = d.apply(Command::CreateTimeline { name: "2".into(), settings: None }).unwrap().created[0].clone();
            d.switch_seq(&second);
            if place > 0 {
                d.place(ClipSource::Animation { animation_id: id, play: Default::default(), snap_frames: false }).unwrap();
            }
            if place > 1 {
                let clip_ids = d.selected.clone();
                d.apply(Command::GroupClips { timeline_id: second.clone(), clip_ids, name: "g".into() }).unwrap();
            }
            let start = d.seq().settings.clone();
            d.import_probed(vec![(PathBuf::from("C:/ltv_test/a.mp4"), super::roll_tests::info(10))], MatchChoice::Adjust).unwrap();
            let a = &d.editor.project.animations[0];
            assert_eq!((a.follows(), a.width, &d.editor.project.sequence(&first).unwrap().settings), (Some(first.as_str()), before.width, &before));
            d.seq().settings != start
        };
        assert_eq!([0, 1, 2].map(add), [true, false, false]);
    }

    /// 配置を合わせると画像が元の画素より大きく拡大されるときは確かめる（`first_video_match` の数）。文字は数えない。
    /// 確認の答え: 配置も合わせる / 設定だけ合わせる / 合わせない
    #[test]
    fn upscaled_images_need_confirmation() {
        let (cam1, logo) = (media("cam1.mov"), media("logo.png"));
        if !cam1.exists() || !logo.exists() {
            eprintln!("testmedia がないので飛ばす");
            return;
        }
        if !is_8k(&cam1) {
            return;
        }
        let setup = |scale: f64| {
            let mut doc = Doc::new_empty();
            let ids = doc.import(std::slice::from_ref(&logo)).unwrap();
            doc.seek(0.0);
            doc.place(ClipSource::Media { media_id: ids[0].clone(), stream_index: None }).unwrap();
            let c = doc.selected[0].clone();
            doc.apply(Command::SetClipTransform { timeline_id: doc.seq_id.clone(), clip_id: c.clone(), transform: Some(lemonteavideo_core::Transform { x: 10.0, y: 0.0, scale, rotation_deg: 0.0, opacity: 1.0, aspect_x: 1.0, aspect_y: 1.0 }) }).unwrap();
            doc.add_text().unwrap();
            (doc, c)
        };
        let probed = Doc::probe_files(std::slice::from_ref(&cam1)).unwrap();
        let scale_of = |doc: &Doc, c: &str| {
            let (ti, ci) = doc.seq().find_clip(c).unwrap();
            doc.seq().tracks[ti].clips[ci].transform.as_ref().map(|t| t.scale)
        };
        // 4K → 8K で 2 倍: 100% の画像は 200% になるので確かめる。文字は数えない
        let (doc, _) = setup(1.0);
        let m = doc.first_video_match(&probed).unwrap();
        assert_eq!((m.settings.width, m.upscaled_images, m.max_scale), (7680, 1, 2.0));
        // 40% の画像は 80% で元の画素より小さいので確かめない
        let (doc, _) = setup(0.4);
        assert_eq!(doc.first_video_match(&probed).unwrap().upscaled_images, 0);
        // 自動調整 OFF なら拡大しないので確かめない
        let (mut doc, _) = setup(1.0);
        doc.layout_adjust = None;
        assert_eq!(doc.first_video_match(&probed).unwrap().upscaled_images, 0);
        // グループの中の画像も、グループのクリップの拡大を掛けて数える
        let (mut doc, _) = setup(0.7);
        let inner = doc.seq_id.clone();
        let outer = doc.apply(Command::CreateTimeline { name: "outer".into(), settings: None }).unwrap().created[0].clone();
        let vt = doc.apply(Command::AddTrack { timeline_id: outer.clone(), kind: TrackKind::Video, name: "V1".into() }).unwrap().created[0].clone();
        doc.apply(Command::AddClip { timeline_id: outer.clone(), track_id: vt, source: ClipSource::Sequence { timeline_id: inner, angle_id: None, audio_mode: Default::default() }, start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::integer(5), link: None }).unwrap();
        let g = doc.editor.project.sequence(&outer).unwrap().tracks[0].clips[0].id.clone();
        doc.apply(Command::SetClipTransform { timeline_id: outer.clone(), clip_id: g, transform: Some(lemonteavideo_core::Transform { x: 0.0, y: 0.0, scale: 1.0, rotation_deg: 0.0, opacity: 1.0, aspect_x: 1.0, aspect_y: 1.0 }) }).unwrap();
        doc.seq_id = outer;
        let m = doc.first_video_match(&probed).unwrap();
        assert_eq!(m.upscaled_images, 1);
        assert!((m.max_scale - 1.4).abs() < 1e-9);

        // 答え: 配置も合わせる
        let (mut doc, c) = setup(1.0);
        doc.import_probed(probed.clone(), MatchChoice::Adjust).unwrap();
        assert_eq!((doc.seq().settings.width, scale_of(&doc, &c)), (7680, Some(2.0)));
        // 設定だけ合わせる
        let (mut doc, c) = setup(1.0);
        doc.import_probed(probed.clone(), MatchChoice::SettingsOnly).unwrap();
        assert_eq!((doc.seq().settings.width, scale_of(&doc, &c)), (7680, Some(1.0)));
        // 合わせない（素材は追加する）
        let (mut doc, c) = setup(1.0);
        let n = doc.editor.project.media.len();
        doc.import_probed(probed.clone(), MatchChoice::Keep).unwrap();
        assert_eq!((doc.seq().settings.width, scale_of(&doc, &c), doc.editor.project.media.len()), (3840, Some(1.0), n + 1));
    }

    /// 拡大縮小: 再生中は再生位置を画面の同じ所に保ち、止めているときは再生位置を追わずポインターの位置 (なければ真ん中) を保つ
    #[test]
    fn zoom_view_follows_playhead_only_while_playing() {
        let mut doc = Doc::new_empty();
        doc.seek(150.0);
        doc.view_start = 100.0;
        doc.px_per_sec = 10.0;
        // 止めている: ポインター (左端から 200 画素 = 120 秒) が同じ所に残る
        doc.zoom_view(2.0, 1000.0, Some(200.0));
        assert_eq!(doc.px_per_sec, 20.0);
        assert!((doc.view_start + 200.0 / doc.px_per_sec - 120.0).abs() < 1e-9);
        // ポインターがなければ表示の真ん中 (500 画素)
        let mid = doc.view_start + 500.0 / doc.px_per_sec;
        doc.zoom_view(0.5, 1000.0, None);
        assert!((doc.view_start + 500.0 / doc.px_per_sec - mid).abs() < 1e-9);
        // 再生中: 再生位置 (150 秒) が画面の同じ所に残る (ポインターは使わない)
        doc.playing = true;
        let x = (doc.position() - doc.view_start) * doc.px_per_sec;
        doc.zoom_view(2.0, 1000.0, Some(10.0));
        assert!(((doc.position() - doc.view_start) * doc.px_per_sec - x).abs() < 1e-6);
    }

    /// 拡大の上限: 音声をサンプル単位で動かす設定がオンなら 1 サンプルが SAMPLE_ZOOM_PX 画素まで、オフなら今までどおり。
    /// オンからオフにすると、超えていた分を上限まで戻す (再生位置は画面の同じ所)
    #[test]
    fn zoom_max_reaches_samples_only_when_enabled() {
        // オフ: Ctrl+ホイールの 3000 か、スクロールバーで縮められる 10 フレームが幅いっぱい (1500 画素 / 60 フレームで 9000) の大きいほう
        assert_eq!(zoom_max_pps(false, 48000, 30.0, 800.0), ZOOM_MAX_PPS);
        assert_eq!(zoom_max_pps(false, 48000, 60.0, 1500.0), 9000.0);
        // オン: 48kHz で 1 秒 480000 画素 (1 サンプル 10 画素)、44.1kHz で 441000
        assert_eq!(zoom_max_pps(true, 48000, 60.0, 1500.0), 480000.0);
        assert_eq!(zoom_max_pps(true, 44100, 30.0, 800.0) / 44100.0, SAMPLE_ZOOM_PX);
        let mut doc = Doc::new_empty();
        doc.seek(2.0);
        doc.view_start = 1.0;
        doc.px_per_sec = 1000.0;
        // オフ: Ctrl+ホイールは 3000 で止まる
        doc.zoom_around_playhead(100.0, 1000.0);
        assert_eq!(doc.px_per_sec, ZOOM_MAX_PPS);
        // オン: サンプル単位まで
        doc.audio_samples = true;
        let sr = doc.sample_rate() as f64;
        for _ in 0..20 {
            doc.zoom_around_playhead(5.0, 1000.0);
        }
        assert_eq!(doc.px_per_sec, sr * SAMPLE_ZOOM_PX);
        let x = (doc.position() - doc.view_start) * doc.px_per_sec;
        doc.clamp_zoom(1000.0);
        assert_eq!(doc.px_per_sec, sr * SAMPLE_ZOOM_PX);
        // オフにしたら上限まで戻し、再生位置の画面の位置は保つ
        doc.audio_samples = false;
        doc.clamp_zoom(1000.0);
        assert_eq!(doc.px_per_sec, doc.zoom_max(1000.0));
        assert!(doc.px_per_sec < sr);
        assert!(((doc.position() - doc.view_start) * doc.px_per_sec - x).abs() < 1e-6);
    }

    /// 環境設定で音声をサンプル単位にしたときだけ、選んだ音声クリップを 1 サンプルずつ動かせる。
    /// 映像 (リンクした映像を含む) はサンプル単位では動かさない。吸い付いた先がサンプルの区切りでなくても、その時刻ちょうどに置く
    #[test]
    fn audio_clips_move_by_samples_only_when_enabled() {
        let (cam1, wav) = (media("cam1.mov"), media("master.wav"));
        if !cam1.exists() || !wav.exists() {
            eprintln!("testmedia がないので飛ばす");
            return;
        }
        let mut doc = Doc::new_empty();
        let ids = doc.import(std::slice::from_ref(&wav)).unwrap();
        doc.place_at(ClipSource::Media { media_id: ids[0].clone(), stream_index: None }, Rational::integer(1), None).unwrap();
        let a = doc.seq().tracks.iter().find(|t| t.kind == TrackKind::Audio).and_then(|t| t.clips.first()).unwrap().id.clone();
        let start = |doc: &Doc, id: &str| doc.seq().find_clip(id).map(|(ti, ci)| doc.seq().tracks[ti].clips[ci].start).unwrap();
        doc.selected = vec![a.clone()];
        // オフ (既定): サンプル単位では動かさない
        assert!(!doc.sample_movable(&doc.selected));
        assert!(doc.nudge_samples(1).is_err());
        assert_eq!(start(&doc, &a), Rational::integer(1));
        // オン: 1 サンプル・10 サンプル。1 回ずつ元に戻せる
        doc.audio_samples = true;
        let sr = doc.sample_rate() as i64;
        assert_eq!(sr, 48000);
        doc.nudge_samples(1).unwrap();
        assert_eq!(start(&doc, &a), Rational::integer(1) + Rational::new(1, sr));
        doc.nudge_samples(-10).unwrap();
        assert_eq!(start(&doc, &a), Rational::integer(1) - Rational::new(9, sr));
        assert!(doc.undo());
        assert_eq!(start(&doc, &a), Rational::integer(1) + Rational::new(1, sr));
        // 0 秒より前には出さない
        doc.nudge_samples(-10 * sr).unwrap();
        assert_eq!(start(&doc, &a), Rational::ZERO);
        // ドラッグで出た時刻: 最も近いサンプルへ。ほかのクリップの端に吸い付いたものは、その時刻ちょうど (29.97 のフレームの頭など)
        let dur = Rational::integer(2);
        assert_eq!(doc.sample_start(1.0 + 1.4 / 48000.0, dur), Rational::integer(1) + Rational::new(1, sr));
        let v = doc.import(std::slice::from_ref(&cam1)).unwrap();
        let edge = Rational::new(2 * 1001, 30000) + Rational::integer(10);
        doc.place_at(ClipSource::Media { media_id: v[0].clone(), stream_index: None }, edge, None).unwrap();
        let placed = doc.seq().tracks.iter().flat_map(|t| t.clips.iter()).find(|c| c.source == ClipSource::Media { media_id: v[0].clone(), stream_index: None }).map(|c| c.start).unwrap();
        assert_eq!(doc.sample_start(placed.as_f64(), dur), placed);
        assert_eq!(doc.sample_start((placed - dur).as_f64(), dur), placed - dur);
        // 映像のクリップが混ざるとフレーム単位
        let vc: Vec<String> = doc.seq().tracks.iter().filter(|t| t.kind == TrackKind::Video).flat_map(|t| t.clips.iter()).map(|c| c.id.clone()).collect();
        assert!(!vc.is_empty());
        let mut both = vc.clone();
        both.push(a.clone());
        assert!(!doc.sample_movable(&both));
        doc.selected = both;
        assert!(doc.nudge_samples(1).is_err());
    }
}

#[cfg(test)]
pub(crate) mod roll_tests {
    use super::*;
    use lemonteavideo_core::command::ClipTrim;
    use lemonteavideo_core::{AudioInfo, MediaInfo, VideoInfo};

    pub(crate) fn info(secs: i64) -> MediaInfo {
        MediaInfo { video_tracks: Vec::new(),
            duration: Rational::integer(secs),
            video: Some(VideoInfo {
                stream_index: 0,
                audio_streams: Vec::new(),
                codec: "h264".into(),
                width: 1920,
                height: 1080,
                frame_rate: Rational::integer(30),
                pix_fmt: "yuv420p".into(),
                vfr_suspected: false,
                alpha: None,
                still: false,
                color_space: None, scan: None, sample_aspect: None, hdr: None,
                vr: Default::default(), turn: Default::default(), fill: None,
            }),
            audio: vec![AudioInfo { stream_index: 1, codec: "aac".into(), channels: 2, sample_rate: 48000, title: None }],
        }
    }

    /// 書き出している間も、続けて動かした分は 1 回の「元に戻す」にまとまる。書き出し中のタイムラインの編集は断り、前に続けて動かした分は残る
    #[test]
    fn edits_during_an_export_stay_grouped() {
        let (mut doc, [a, ..]) = setup();
        let first = doc.seq_id.clone();
        let other = doc.apply(Command::CreateTimeline { name: "書き出すもの".into(), settings: None }).unwrap().created[0].clone();
        doc.export_lock = vec![other.clone()];
        let n = doc.editor.undo_len();
        let mv = |tl: &str, x: i64| Command::MoveClip { timeline_id: tl.into(), clip_id: a.clone(), start: Rational::integer(x), track_id: None };
        for x in 9..20 {
            doc.apply_merged(mv(&first, x), "drag").unwrap();
        }
        assert_eq!(doc.editor.undo_len(), n + 1);
        let refused = doc.apply_merged(Command::RenameTimeline { timeline_id: other, name: "x".into() }, "drag");
        assert!(refused.is_err());
        let start = |doc: &Doc| doc.seq().find_clip(&a).map(|(t, c)| doc.seq().tracks[t].clips[c].start).unwrap();
        assert_eq!((start(&doc), doc.editor.undo_len()), (Rational::integer(19), n + 1));
        assert!(doc.undo());
        assert_eq!(start(&doc), Rational::ZERO);
    }

    /// 新しく作ったタイムラインを取り消すと、直前に見ていたタブに、再生位置・イン点・アウト点ごと戻る
    #[test]
    fn undoing_a_new_timeline_returns_to_the_last_tab() {
        let (mut doc, [a, b, ..]) = setup();
        let first = doc.seq_id.clone();
        let second = doc.apply(Command::CreateTimeline { name: "2".into(), settings: None }).unwrap().created[0].clone();
        doc.switch_seq(&second);
        doc.switch_seq(&first);
        doc.seek(3.0);
        (doc.in_point, doc.out_point) = (Some(1.0), Some(2.0));
        let made = doc.apply(Command::CreateTimeline { name: "3".into(), settings: None }).unwrap().created[0].clone();
        doc.open_seqs = vec![second, first.clone()];
        doc.switch_seq(&made);
        assert!(doc.undo());
        assert_eq!((doc.seq_id.as_str(), doc.in_point, doc.out_point), (first.as_str(), Some(1.0), Some(2.0)));
        assert!((doc.position() - 3.0).abs() < 0.05, "{}", doc.position());
        // クリップを選ぶと、選んでいたトランジションとマーカーは外れる
        doc.selected_markers = vec!["mk1".into()];
        doc.selected_transitions = vec![TrSel { clip: a, audio: false, head: true }];
        doc.select_clips(vec![b.clone()]);
        assert!(doc.selected == [b] && doc.selected_markers.is_empty() && doc.selected_transitions.is_empty());
    }

    /// A [0, 4) と B [4, 8)（B は素材の 5 秒から）を映像と音声に置く（映像と音声はリンク）。素材は 20 秒。
    /// 戻り値: (doc, [A, B, A の音声, B の音声])
    fn setup() -> (Doc, [String; 4]) {
        let mut doc = Doc::new_empty();
        let sid = doc.seq_id.clone();
        let m = doc.apply(Command::AddMedia { path: "x.mov".into(), info: Some(info(20)), proxy: None, fingerprint: None }).unwrap().created[0].clone();
        let v = doc.apply(Command::AddTrack { timeline_id: sid.clone(), kind: TrackKind::Video, name: "V".into() }).unwrap().created[0].clone();
        let a = doc.apply(Command::AddTrack { timeline_id: sid.clone(), kind: TrackKind::Audio, name: "A".into() }).unwrap().created[0].clone();
        let mut ids = Vec::new();
        for (t, src_in, link) in [(0, 0, "l1"), (4, 5, "l2")] {
            for tr in [&v, &a] {
                let src = ClipSource::Media { media_id: m.clone(), stream_index: None };
                let c = Command::AddClip { timeline_id: sid.clone(), track_id: tr.clone(), source: src, start: Rational::integer(t), source_in: Rational::integer(src_in), duration: Rational::integer(4), link: Some(link.into()) };
                ids.push(doc.apply(c).unwrap().created[0].clone());
            }
        }
        doc.linked = true;
        (doc, [ids[0].clone(), ids[2].clone(), ids[1].clone(), ids[3].clone()])
    }

    /// (開始, 素材の開始, 長さ)
    fn span(doc: &Doc, id: &str) -> (Rational, Rational, Rational) {
        let (ti, ci) = doc.seq().find_clip(id).unwrap();
        let c = &doc.seq().tracks[ti].clips[ci];
        (c.start, c.source_in, c.duration)
    }

    fn r(n: i64) -> Rational {
        Rational::integer(n)
    }

    /// 逆再生のクリップのトリム・境目の移動: 残る所の絵は変わらず、素材の範囲までで止まる
    #[test]
    fn reversed_clips_trim_and_roll_in_place() {
        let (mut doc, [a, b, _, _]) = setup();
        let sid = doc.seq_id.clone();
        // A (0〜4 秒) は素材の 2〜6 秒、B (4〜8 秒) は素材の 5〜9 秒を後ろから
        doc.apply(Command::TrimClips { timeline_id: sid.clone(), trims: vec![ClipTrim { clip_id: a.clone(), start: None, source_in: Some(r(2)), duration: None }] }).unwrap();
        doc.apply(Command::SetClipReverse { timeline_id: sid, clip_ids: vec![a.clone(), b.clone()], reverse: true }).unwrap();
        let at = |doc: &Doc, id: &str, t: f64| {
            let (ti, ci) = doc.seq().find_clip(id).unwrap();
            doc.seq().tracks[ti].clips[ci].media_time_f64(t, 0.0)
        };
        let (a0, b0) = (at(&doc, &a, 3.0), at(&doc, &b, 7.0));
        doc.trim_clip(&a, true, r(1)).unwrap();
        assert!((at(&doc, &a, 3.0) - a0).abs() < 1e-3, "頭");
        doc.undo();
        doc.trim_clip(&a, false, Rational::new(7, 2)).unwrap();
        assert!((at(&doc, &a, 3.0) - a0).abs() < 1e-3, "末尾");
        doc.undo();
        // 境目を後ろへ: A は素材の頭 (2 秒ぶん) までしか伸びない
        assert_eq!(doc.roll_plan(&a, false).unwrap().limit, r(6));
        doc.roll_trim(&a, false, r(100)).unwrap();
        assert_eq!((span(&doc, &a), span(&doc, &b).0), ((r(0), r(0), r(6)), r(6)));
        assert!((at(&doc, &a, 3.0) - a0).abs() < 1e-3 && (at(&doc, &b, 7.0) - b0).abs() < 1e-3, "境目");
    }

    /// ロックしたトラックのリンク相手は、操作の対象に入れない（掴んだクリップだけが動く）
    #[test]
    fn locked_partner_stays() {
        let (mut doc, [_, b, _, ba]) = setup();
        assert_eq!(doc.linked_with(&b).len(), 2);
        let sid = doc.seq_id.clone();
        let (ti, _) = doc.seq().find_clip(&ba).unwrap();
        let track_id = doc.seq().tracks[ti].id.clone();
        doc.apply(Command::SetTrackLock { timeline_id: sid, track_id, locked: true }).unwrap();
        assert_eq!(doc.linked_with(&b), vec![b.clone()]);
        assert_eq!(doc.linked_all(&b).len(), 2);
    }

    /// 新しいタイムラインは 1 回の「元に戻す」で消える
    #[test]
    fn new_sequence_is_one_undo() {
        let mut doc = Doc::new_empty();
        let n = doc.editor.project.sequences.len();
        let id = doc.new_sequence().unwrap();
        assert_eq!(doc.seq_id, id);
        assert_eq!(doc.seq().tracks.len(), NEW_TIMELINE_TRACKS.len());
        doc.undo();
        assert_eq!(doc.editor.project.sequences.len(), n);
    }

    /// 新しいトラックへのドラッグ: Alt (リンクを外して) なら掴んだクリップだけが動く
    #[test]
    fn new_track_drag_can_leave_partners() {
        for linked in [true, false] {
            let (mut doc, [_, b, _, ba]) = setup();
            let from = span(&doc, &ba).0;
            doc.move_clip_to_new_track(&b, r(20), TrackKind::Video, linked).unwrap();
            assert_eq!(span(&doc, &b).0, r(20));
            assert_eq!(span(&doc, &ba).0, if linked { r(20) } else { from });
        }
    }

    /// 末尾を伸ばすと、接している後ろのクリップを同じだけ削る（リンクした音声も）。合計の長さは変わらず、1 回で元に戻る
    #[test]
    fn extending_tail_eats_next_clip() {
        let (mut doc, [a, b, aa, ba]) = setup();
        let plan = doc.roll_plan(&a, false).unwrap();
        assert_eq!((plan.edge, plan.own.len(), plan.neighbors.len()), (r(4), 2, 2));
        // 削られる B は 1 フレーム残る
        assert_eq!(plan.limit, r(8) - Rational::from_frames(1, doc.fps()));
        doc.roll_trim(&a, false, r(6)).unwrap();
        for (x, xa) in [(&a, &aa), (&b, &ba)] {
            assert_eq!(span(&doc, x), span(&doc, xa), "音声も同じだけ動く");
        }
        assert_eq!(span(&doc, &a), (r(0), r(0), r(6)));
        assert_eq!(span(&doc, &b), (r(6), r(7), r(2)), "B は頭が削られ、素材の同じ所で終わる");
        assert!(doc.undo());
        assert_eq!(span(&doc, &a), (r(0), r(0), r(4)));
        assert_eq!(span(&doc, &b), (r(4), r(5), r(4)));
        assert_eq!(span(&doc, &ba), (r(4), r(5), r(4)));
        assert!(doc.redo());
        assert_eq!(span(&doc, &b), (r(6), r(7), r(2)));
        // 限りより先は限りで止まる
        doc.undo();
        doc.roll_trim(&a, false, r(100)).unwrap();
        assert_eq!(span(&doc, &b).2, Rational::from_frames(1, doc.fps()));
        assert_eq!(span(&doc, &a).2 + span(&doc, &b).2, r(8));
    }

    /// 頭を伸ばすと前のクリップを削る。伸ばす側の素材の頭より前には伸ばせない
    #[test]
    fn extending_head_eats_previous_clip_within_source() {
        let (mut doc, [a, b, _, _]) = setup();
        doc.roll_trim(&b, true, r(2)).unwrap();
        assert_eq!(span(&doc, &a), (r(0), r(0), r(2)));
        assert_eq!(span(&doc, &b), (r(2), r(3), r(6)));
        // B の素材の頭は 2 - 3 = -1 秒、A は 1 フレーム残すので、A の 1 フレーム後ろまで
        let f = Rational::from_frames(1, doc.fps());
        assert_eq!(doc.roll_plan(&b, true).unwrap().limit, f);
        doc.roll_trim(&b, true, r(0)).unwrap();
        assert_eq!(span(&doc, &a).2, f);
        assert_eq!(span(&doc, &b), (f, r(3) - (r(2) - f), r(8) - f));
        // 素材の頭が先に来る場合: B が素材の 1 秒からなら 3 秒までしか伸ばせない
        let (mut doc, [a, b, _, _]) = setup();
        doc.apply(Command::TrimClips { timeline_id: doc.seq_id.clone(), trims: vec![ClipTrim { clip_id: b.clone(), start: None, source_in: Some(r(1)), duration: None }] }).unwrap();
        assert_eq!(doc.roll_plan(&b, true).unwrap().limit, r(3));
        doc.roll_trim(&b, true, r(1)).unwrap();
        assert_eq!(span(&doc, &b), (r(3), r(0), r(5)));
        assert_eq!(span(&doc, &a), (r(0), r(0), r(3)));
        // 末尾を伸ばす側も素材の終わりまで: A は素材 20 秒なのでここでは B の 1 フレーム前が先
        assert!(doc.roll_plan(&a, false).unwrap().limit < r(8));
    }

    /// 接している境目では、縮める向きにも境目が動く（隣のクリップが同じだけ伸びる。隣の素材の頭まで、掴んだ側は 1 フレーム残る）。
    /// 境目の真上を掴むと右のクリップの頭になるので、どちら側を掴んでも境目をドラッグした向きへ動かせる。
    /// 間が空いていれば今までどおり（隣は動かない）
    #[test]
    fn shrinking_at_boundary_extends_neighbor() {
        let (mut doc, [a, b, aa, ba]) = setup();
        let plan = doc.roll_plan(&a, false).unwrap();
        assert_eq!(plan.back, Some((b.clone(), Rational::from_frames(1, doc.fps()))));
        doc.roll_trim(&a, false, r(3)).unwrap();
        assert_eq!(span(&doc, &a), (r(0), r(0), r(3)));
        assert_eq!(span(&doc, &b), (r(3), r(4), r(5)));
        assert_eq!((span(&doc, &aa), span(&doc, &ba)), (span(&doc, &a), span(&doc, &b)), "リンクした音声も");
        assert!(doc.undo());
        // 右のクリップの頭を掴んで右へ: 縮める向き → 左のクリップが伸びる
        doc.roll_trim(&b, true, r(6)).unwrap();
        assert_eq!(span(&doc, &a), (r(0), r(0), r(6)));
        assert_eq!(span(&doc, &b), (r(6), r(7), r(2)));
        assert!(doc.undo());
        // B の頭の後ろへの限り: B は 1 フレーム残る。A の末尾の前への限り: B の素材の頭 (4 - 5 = -1 秒) より A の 1 フレームが先
        assert_eq!(doc.roll_plan(&b, true).unwrap().back.map(|x| x.1), Some(r(8) - Rational::from_frames(1, doc.fps())));
        // 間が空いていれば今までどおり伸び縮みし、隣は動かない
        doc.trim_clip(&a, false, r(3)).unwrap();
        assert!(doc.roll_plan(&a, false).is_none(), "間が空いたら境目ではない");
        doc.roll_trim(&a, false, r(2)).unwrap();
        assert_eq!((span(&doc, &a).2, span(&doc, &b).0), (r(2), r(4)));
        doc.roll_trim(&a, false, r(4)).unwrap();
        assert_eq!(span(&doc, &a).2, r(4));
        assert!(doc.roll_plan(&b, false).is_none(), "最後のクリップの末尾には隣がない");
    }

    /// 縮める向きは離す設定（通常のクリップ）: 隣は伸びず間が空く。伸ばす向きは隣を削る。マルチカメラの設定は効かない
    #[test]
    fn shrinking_leaves_gap_when_set() {
        let (mut doc, [a, b, _, ba]) = setup();
        doc.roll_gap_multicam = true;
        assert!(doc.roll_plan(&a, false).unwrap().back.is_some());
        doc.roll_gap_multicam = false;
        doc.roll_gap_clip = true;
        assert_eq!(doc.roll_plan(&b, true).unwrap().back, None);
        // 右のクリップの頭を右へ: 縮むだけ
        doc.roll_trim(&b, true, r(6)).unwrap();
        assert_eq!((span(&doc, &a).2, span(&doc, &b).0, span(&doc, &ba).0), (r(4), r(6), r(6)));
        assert!(doc.undo());
        // 伸ばす向きは今までどおり隣を削る
        doc.roll_trim(&a, false, r(6)).unwrap();
        assert_eq!((span(&doc, &a).2, span(&doc, &b).0), (r(6), r(6)));
    }

    /// 掴んだトラックでは間が空いていて、リンクした音声だけが接しているとき: 伸ばす向きは音声の隣を削り、縮める向きは今までどおり
    #[test]
    fn only_linked_partner_touching() {
        let (mut doc, [a, b, aa, ba]) = setup();
        doc.linked = false;
        doc.trim_clip(&b, true, r(5)).unwrap();
        doc.linked = true;
        let plan = doc.roll_plan(&a, false).unwrap();
        assert_eq!((plan.neighbors.clone(), plan.back.clone()), (vec![ba.clone()], None));
        doc.roll_trim(&a, false, r(3)).unwrap();
        assert_eq!((span(&doc, &a).2, span(&doc, &aa).2, span(&doc, &ba).0), (r(3), r(3), r(4)));
        assert!(doc.undo());
        doc.roll_trim(&a, false, r(5)).unwrap();
        assert_eq!((span(&doc, &a).2, span(&doc, &aa).2, span(&doc, &ba).0, span(&doc, &b).0), (r(5), r(5), r(5), r(5)));
    }

    /// リンクを切っているときは掴んだクリップと、同じトラックの隣だけ
    #[test]
    fn unlinked_moves_only_grabbed_track() {
        let (mut doc, [a, b, aa, ba]) = setup();
        doc.linked = false;
        doc.roll_trim(&a, false, r(5)).unwrap();
        assert_eq!((span(&doc, &a).2, span(&doc, &b).0), (r(5), r(5)));
        assert_eq!((span(&doc, &aa).2, span(&doc, &ba).0), (r(4), r(4)));
    }

    /// 隣を削らないトリム: リンクして同じ位置に端があるクリップは、どれかがそれ以上動かせない所（隣のクリップ・素材の頭・1 フレーム）で
    /// 全部そろって止まる（前は掴んだクリップの限りだけで決め、リンク先がぶつかると確定できなかった）。1 回で全部元に戻る
    #[test]
    fn linked_trim_stops_together() {
        let (mut doc, [a, b, aa, ba]) = setup();
        let sid = doc.seq_id.clone();
        let f = Rational::from_frames(1, doc.fps());
        // 音声のトラックだけ、B の後ろ 9 秒に別のクリップを置く
        let (at, _) = doc.seq().find_clip(&ba).unwrap();
        let atid = doc.seq().tracks[at].id.clone();
        let m = match &doc.seq().tracks[at].clips[0].source { ClipSource::Media { media_id, .. } => media_id.clone(), _ => unreachable!() };
        doc.apply(Command::AddClip { timeline_id: sid.clone(), track_id: atid, source: ClipSource::Media { media_id: m, stream_index: None }, start: r(9), source_in: r(0), duration: r(2), link: None }).unwrap();
        let plan = doc.trim_plan(&b, false).unwrap();
        assert_eq!((plan.own.len(), plan.grow, plan.shrink), (2, Some(r(9)), r(4) + f), "映像は素材の終わりまで伸ばせるが、音声の隣で止まる");
        doc.trim_clip(&b, false, r(12)).unwrap();
        assert_eq!((span(&doc, &b), span(&doc, &ba)), ((r(4), r(5), r(5)), (r(4), r(5), r(5))));
        assert!(doc.undo());
        assert_eq!((span(&doc, &b).2, span(&doc, &ba).2), (r(4), r(4)), "1 回で両方戻る");
        // 頭を伸ばす: 音声の素材の頭 (4 - 1 = 3 秒) が、映像の素材の頭 (-1 秒) と前のクリップの末尾 (2 秒) より先
        doc.trim_clip(&a, false, r(2)).unwrap();
        doc.apply(Command::TrimClips { timeline_id: sid.clone(), trims: vec![ClipTrim { clip_id: ba.clone(), start: None, source_in: Some(r(1)), duration: None }] }).unwrap();
        assert_eq!(doc.trim_plan(&b, true).unwrap().grow, Some(r(3)));
        doc.trim_clip(&b, true, r(0)).unwrap();
        assert_eq!((span(&doc, &b), span(&doc, &ba)), ((r(3), r(4), r(5)), (r(3), r(0), r(5))), "映像と音声がずれない");
        assert_eq!(span(&doc, &aa).2, r(2));
        // 縮める: 端が同じでも長さが違えば、短いほうが 1 フレーム残る所で両方止まる
        doc.apply(Command::TrimClips { timeline_id: sid.clone(), trims: vec![ClipTrim { clip_id: ba.clone(), start: None, source_in: None, duration: Some(r(2)) }] }).unwrap();
        assert_eq!(doc.trim_plan(&b, true).unwrap().shrink, r(5) - f);
        doc.trim_clip(&b, true, r(7)).unwrap();
        assert_eq!((span(&doc, &b).0, span(&doc, &ba)), (r(5) - f, (r(5) - f, r(2) - f, f)));
        // リンクを切っていれば掴んだクリップだけで、音声の限りは効かない
        doc.linked = false;
        let plan = doc.trim_plan(&b, true).unwrap();
        assert_eq!((plan.own, plan.shrink), (vec![b.clone()], r(8) - f));
    }

    /// `secs` 秒のフレーム数
    fn fr(doc: &Doc, secs: i64) -> i64 {
        r(secs).to_frames_round(doc.fps())
    }

    fn move_to(doc: &mut Doc, ids: &[&String], start: i64) {
        let sid = doc.seq_id.clone();
        let trims = ids.iter().map(|id| ClipTrim { clip_id: id.to_string(), start: Some(r(start)), source_in: None, duration: None }).collect();
        doc.apply(Command::TrimClips { timeline_id: sid, trims }).unwrap();
    }

    /// 複数選択の端: 選んでいるクリップの同じ側の端が全部同じだけ動き、どれかが動けなくなる所で全部止まる。1 回で全部元に戻る
    #[test]
    fn group_trim_moves_every_selected_edge() {
        let (mut doc, [a, b, aa, ba]) = setup();
        let all = [a.clone(), b.clone(), aa.clone(), ba.clone()];
        // A [0, 4)、B [6, 10)
        move_to(&mut doc, &[&b, &ba], 6);
        let ends = |doc: &Doc| all.iter().map(|id| { let s = span(doc, id); (s.0, s.0 + s.2) }).collect::<Vec<_>>();
        // 1 つだけ・リンクした 1 組だけの選択、選んでいないクリップの端は、今までどおりのトリム
        doc.selected = vec![a.clone(), aa.clone()];
        assert!(doc.group_trim_plan(&a, false).is_none());
        assert!(doc.group_trim_plan(&b, false).is_none());
        doc.selected = all.to_vec();
        let plan = doc.group_trim_plan(&b, false).unwrap();
        assert_eq!((plan.edge, plan.later.count, plan.earlier.count), (r(10), 4, 4));
        // 後ろへは A が B に当たる 2 秒まで、前へは 1 フレーム残る所まで
        let stop = |e: &GroupEnds| e.stop.clone().map(|s| (s.frames, s.head, s.why)).unwrap();
        assert_eq!(stop(&plan.later), (fr(&doc, 2), false, TrimStop::Neighbor));
        assert_eq!(stop(&plan.earlier), (fr(&doc, 4) - 1, false, TrimStop::OneFrame));
        assert_eq!((plan.clamp(fr(&doc, 9)), plan.clamp(-fr(&doc, 9)), plan.clamp(5)), (fr(&doc, 2), 1 - fr(&doc, 4), 5));
        let one = fr(&doc, 1);
        doc.group_trim(&b, false, one).unwrap();
        assert_eq!(ends(&doc), [(r(0), r(5)), (r(6), r(11)), (r(0), r(5)), (r(6), r(11))]);
        doc.group_trim(&a, false, 100 * one).unwrap();
        assert_eq!(ends(&doc), [(r(0), r(6)), (r(6), r(12)), (r(0), r(6)), (r(6), r(12))], "限りより先は限りで止まる");
        assert!(doc.undo());
        assert!(doc.undo());
        assert_eq!(ends(&doc), [(r(0), r(4)), (r(6), r(10)), (r(0), r(4)), (r(6), r(10))], "1 回ずつで全部戻る");
        // 頭を前へ: 0 秒にある A は、はじめから動けないので置いていく。A を掴めば全部動かない
        let plan = doc.group_trim_plan(&b, true).unwrap();
        assert_eq!((plan.earlier.count, plan.earlier.stuck.clone()), (4, [a.clone(), aa.clone()].into()));
        assert_eq!(stop(&plan.earlier), (fr(&doc, 2), true, TrimStop::Neighbor));
        assert_eq!(stop(&doc.group_trim_plan(&a, true).unwrap().earlier), (0, true, TrimStop::Zero));
        doc.group_trim(&a, true, -one).unwrap();
        assert_eq!(span(&doc, &b), (r(6), r(5), r(4)));
        doc.group_trim(&b, true, -one).unwrap();
        assert_eq!((span(&doc, &a), span(&doc, &b)), ((r(0), r(0), r(4)), (r(5), r(4), r(5))));
        doc.undo();
        // 後ろへは全部縮む (素材の頭も同じだけ進む)
        doc.group_trim(&b, true, one).unwrap();
        assert_eq!((span(&doc, &a), span(&doc, &b)), ((r(1), r(1), r(3)), (r(7), r(6), r(3))));
        assert_eq!((span(&doc, &aa), span(&doc, &ba)), (span(&doc, &a), span(&doc, &b)));
    }

    /// 接しているカットをまとめて選んだとき: 隣を削らない設定では、縮めると間が空き、伸ばせるのは後ろが空いているものだけ。
    /// 削る設定では境目がまとめて動き、並びの先頭と最後はそのまま
    #[test]
    fn group_trim_on_touching_cuts() {
        let (mut doc, [a, b, aa, ba]) = setup();
        let one = fr(&doc, 1);
        doc.selected = vec![a.clone(), b.clone(), aa.clone(), ba.clone()];
        // A を掴むと B に当たって伸ばせない。B を掴めば、A を置いて B だけ伸びる
        let stop = doc.group_trim_plan(&a, false).unwrap().later.stop.unwrap();
        assert_eq!((stop.frames, stop.clip, stop.why), (0, a.clone(), TrimStop::Neighbor));
        assert_eq!(doc.group_trim_plan(&b, false).unwrap().later.stuck, [a.clone(), aa.clone()].into());
        doc.group_trim(&b, false, one).unwrap();
        assert_eq!((span(&doc, &a), span(&doc, &b), span(&doc, &ba)), ((r(0), r(0), r(4)), (r(4), r(5), r(5)), (r(4), r(5), r(5))));
        doc.undo();
        doc.group_trim(&b, false, -one).unwrap();
        assert_eq!((span(&doc, &a), span(&doc, &b)), ((r(0), r(0), r(3)), (r(4), r(5), r(3))));
        doc.undo();
        // 隣を削って伸ばす設定: 選んだもの同士の境目を掴むと、境目だけが動く。B の末尾を掴むと B の末尾だけ（1 つのときと同じ）
        doc.roll_edit = true;
        assert!(doc.group_trim_plan(&b, false).is_none());
        assert!(doc.group_trim_plan(&a, false).is_none(), "動くのは A と B の境目だけ: 1 つのときと同じ");
        // 後ろに C [8, 12) を足して、A と B だけを選ぶ: A|B と B|C の境目が動き、B の長さと絵はそのまま、C が削られる
        let sid = doc.seq_id.clone();
        let (vt, src) = { let s = doc.seq(); let (ti, ci) = s.find_clip(&a).unwrap(); (s.tracks[ti].id.clone(), s.tracks[ti].clips[ci].source.clone()) };
        let c = doc.apply(Command::AddClip { timeline_id: sid, track_id: vt, source: src, start: r(8), source_in: r(1), duration: r(4), link: None }).unwrap().created[0].clone();
        let v = |doc: &Doc| [&a, &b, &c].map(|x| span(doc, x));
        for grab in [&a, &b] {
            doc.group_trim(grab, false, one).unwrap();
            assert_eq!(v(&doc), [(r(0), r(0), r(5)), (r(5), r(6), r(4)), (r(9), r(2), r(3))]);
            assert_eq!((span(&doc, &aa), span(&doc, &ba)), (span(&doc, &a), span(&doc, &b)), "リンクした音声も");
            doc.undo();
        }
        // C が 1 フレーム残る所・C の素材の頭 (1 秒前) で全部止まる
        let f = Rational::from_frames(1, doc.fps());
        doc.group_trim(&a, false, 100 * one).unwrap();
        assert_eq!(v(&doc), [(r(0), r(0), r(8) - f), (r(8) - f, r(9) - f, r(4)), (r(12) - f, r(5) - f, f)]);
        doc.undo();
        doc.group_trim(&b, false, -100 * one).unwrap();
        assert_eq!(v(&doc), [(r(0), r(0), r(3)), (r(3), r(4), r(4)), (r(7), r(0), r(5))]);
        doc.undo();
        // 全部選んで境目を掴む: 境目が 2 つとも動き、C の末尾はそのまま。頭の側から掴んでも同じ
        doc.selected.push(c.clone());
        for (grab, head) in [(&a, false), (&b, false), (&b, true), (&c, true)] {
            for (n, want) in [(one, [(r(0), r(0), r(5)), (r(5), r(6), r(4)), (r(9), r(2), r(3))]), (-one, [(r(0), r(0), r(3)), (r(3), r(4), r(4)), (r(7), r(0), r(5))])] {
                doc.group_trim(grab, head, n).unwrap();
                assert_eq!(v(&doc), want);
                doc.undo();
            }
        }
        // C の末尾を掴むと、C の末尾だけ (1 つのときと同じ)
        assert!(doc.group_trim_plan(&c, false).is_none());
        // 縮める向きは離す設定: 全部縮んで間が空く。伸ばす向きは境目が動く
        doc.roll_gap_clip = true;
        doc.group_trim(&a, false, -one).unwrap();
        assert_eq!(v(&doc), [(r(0), r(0), r(3)), (r(4), r(5), r(3)), (r(8), r(1), r(3))]);
        doc.undo();
        doc.group_trim(&a, false, one).unwrap();
        assert_eq!(v(&doc), [(r(0), r(0), r(5)), (r(5), r(6), r(4)), (r(9), r(2), r(3))]);
    }

    /// マルチカメラのタイムライン: カットは分かれていて、音声は 1 本のまま。カットを全部選んで (最初のカットとリンクした音声も選ばれる)
    /// 境目を 1 つ動かすと、切り替えの位置だけが全部同じだけずれ、始まりと終わり・音声はそのまま
    #[test]
    fn group_trim_shifts_every_multicam_cut() {
        let mut doc = Doc::new_empty();
        let ms: Vec<String> = (0..2).map(|i| doc.apply(Command::AddMedia { path: format!("c{i}.mov"), info: Some(info(20)), proxy: None, fingerprint: None }).unwrap().created[0].clone()).collect();
        let angles = ms.iter().map(|m| lemonteavideo_core::command::NewAngle { media_id: m.clone(), name: None, offset: Rational::ZERO, vr: None }).collect();
        let mc = doc.apply(Command::CreateMulticam { name: "mc".into(), angles, settings: None }).unwrap().created[0].clone();
        let out = doc.apply(Command::CreateMulticamTimeline { name: "tl".into(), multicam_id: mc.clone(), audio_mode: Default::default() }).unwrap();
        doc.switch_seq(&out.created[0]);
        let vt = out.created[1].clone();
        let an: Vec<String> = doc.editor.project.sequence(&mc).unwrap().angles().iter().map(|a| a.id.clone()).collect();
        for (k, t) in [4, 8, 12].into_iter().enumerate() {
            doc.apply(Command::SwitchAngleAt { timeline_id: doc.seq_id.clone(), track_id: vt.clone(), at: r(t), angle_id: an[(k + 1) % 2].clone() }).unwrap();
        }
        doc.linked = true;
        let cuts: Vec<String> = doc.seq().track(&vt).unwrap().clips.iter().map(|c| c.id.clone()).collect();
        let audio: Vec<String> = doc.seq().tracks.iter().filter(|t| t.kind == TrackKind::Audio).flat_map(|t| t.clips.iter().map(|c| c.id.clone())).collect();
        assert_eq!((cuts.len(), audio.len()), (4, 1));
        let starts = |doc: &Doc| cuts.iter().map(|c| span(doc, c).0).collect::<Vec<_>>();
        let end = |doc: &Doc, id: &str| { let s = span(doc, id); s.0 + s.2 };
        doc.select_clip(&cuts[0], false);
        assert!(doc.selected.contains(&audio[0]), "最初のカットは音声とリンクしている");
        for c in &cuts[1..] {
            doc.select_clip(c, true);
        }
        doc.roll_edit = true;
        let one = fr(&doc, 1);
        for (grab, head) in [(0, false), (1, false), (1, true), (3, true)] {
            for n in [one, -one] {
                doc.group_trim(&cuts[grab], head, n).unwrap();
                assert_eq!(starts(&doc), [r(0), r(4) + r(n / one), r(8) + r(n / one), r(12) + r(n / one)]);
                assert_eq!((end(&doc, &cuts[3]), span(&doc, &audio[0])), (r(20), (r(0), r(0), r(20))), "終わりと音声はそのまま");
                doc.undo();
            }
        }
        // 終わりを掴むと、終わりだけ (選んでいて位置がそろっている音声の終わりも)
        doc.group_trim(&cuts[3], false, -one).unwrap();
        assert_eq!((starts(&doc), end(&doc, &cuts[3]), end(&doc, &audio[0])), (vec![r(0), r(4), r(8), r(12)], r(19), r(19)));
        doc.undo();
        // 隣を削らない設定: 縮めると全部に間が空く。終わりがそろっていない音声は、カットの末尾を掴んでも止める理由にならない
        doc.roll_edit = false;
        doc.selected.retain(|x| *x != cuts[3]);
        doc.group_trim(&cuts[1], false, -one).unwrap();
        assert_eq!((starts(&doc), end(&doc, &cuts[0]), end(&doc, &cuts[1]), end(&doc, &cuts[2])), (vec![r(0), r(4), r(8), r(12)], r(3), r(7), r(11)));
        assert_eq!(span(&doc, &audio[0]), (r(0), r(0), r(20)));
    }

    /// 動くのが掴んだクリップ (とリンクした相手) だけのときは、1 つのクリップのトリム・境目の移動と同じ結果になる
    #[test]
    fn group_trim_of_one_matches_single_trim() {
        let mut rnd = Rnd(0x9E37_79B9_7F4A_7C15);
        let mut moved = 0;
        for case in 0..80 {
            let (mut doc, ids) = arrangement(&mut rnd);
            for _ in 0..6 {
                let grab = ids[rnd.to(ids.len() as i64) as usize].clone();
                let head = rnd.to(2) == 0;
                doc.selected = doc.linked_with(&grab);
                let sel: std::collections::HashSet<&str> = [grab.as_str()].into();
                let Some(plan) = doc.group_ends(&sel, &grab, head) else { continue };
                let before = doc.seq().clone();
                for n in [1, 7, 40, 5000, -1, -7, -40, -5000] {
                    let m = plan.clamp(n);
                    let d = |n: i64| if n < 0 { Rational::ZERO - Rational::from_frames(-n, doc.fps()) } else { Rational::from_frames(n, doc.fps()) };
                    let ends = &plan.toward(m).ends;
                    let trims: Vec<ClipTrim> = before.tracks.iter().flat_map(|t| &t.clips).filter_map(|c| ends.get(&c.id).filter(|_| m != 0).map(|&(h, t)| ends_trim(c, h.then_some(d(m)), t.then_some(d(m))))).collect();
                    let to = (plan.edge + d(n)).max(Rational::ZERO);
                    let sid = doc.seq_id.clone();
                    if !trims.is_empty() {
                        doc.apply(Command::TrimClips { timeline_id: sid, trims }).unwrap();
                    }
                    let group = doc.seq().clone();
                    if !trims_same(&group, &before) {
                        doc.undo();
                        moved += 1;
                    }
                    let _ = if doc.roll_edit { doc.roll_trim(&grab, head, to) } else { doc.trim_clip(&grab, head, to) };
                    assert!(trims_same(&group, doc.seq()), "{case}: {grab} head={head} {n} → {m} (roll {}, gap {}, linked {})", doc.roll_edit, doc.roll_gap_clip, doc.linked);
                    if !trims_same(doc.seq(), &before) {
                        doc.undo();
                    }
                    assert!(trims_same(doc.seq(), &before));
                }
            }
        }
        assert!(moved > 500, "試した数が少ない: {moved}");
    }

    /// 選んでいないリンク相手も、同じ位置に端があれば一緒に動く（1 つのトリムと同じ）。ロックしたトラックのクリップは動かさない
    #[test]
    fn group_trim_follows_links_and_locks() {
        let (mut doc, [a, b, aa, ba]) = setup();
        move_to(&mut doc, &[&b, &ba], 6);
        let one = fr(&doc, 1);
        doc.selected = vec![a.clone(), b.clone()];
        doc.group_trim(&a, false, -one).unwrap();
        assert_eq!([&a, &b, &aa, &ba].map(|x| span(&doc, x).2), [r(3); 4]);
        doc.undo();
        doc.linked = false;
        doc.group_trim(&a, false, -one).unwrap();
        assert_eq!([&a, &b, &aa, &ba].map(|x| span(&doc, x).2), [r(3), r(3), r(4), r(4)], "リンクがオフなら選んだものだけ");
        doc.undo();
        doc.linked = true;
        let sid = doc.seq_id.clone();
        let track_id = doc.seq().tracks[doc.seq().find_clip(&ba).unwrap().0].id.clone();
        doc.selected = vec![a.clone(), b.clone(), aa.clone(), ba.clone()];
        doc.apply(Command::SetTrackLock { timeline_id: sid, track_id, locked: true }).unwrap();
        doc.group_trim(&a, false, -one).unwrap();
        assert_eq!([&a, &b, &aa, &ba].map(|x| span(&doc, x).2), [r(3), r(3), r(4), r(4)], "ロックした音声はそのまま");
    }

    /// 決まった並びの乱数
    struct Rnd(u64);
    impl Rnd {
        /// 0 以上 `n` 未満
        fn to(&mut self, n: i64) -> i64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 % n as u64) as i64
        }
    }

    /// クリップの位置・素材の範囲が同じか
    fn trims_same(a: &Sequence, b: &Sequence) -> bool {
        let v = |s: &Sequence| s.tracks.iter().flat_map(|t| t.clips.iter().map(|c| (c.id.clone(), c.start, c.source_in, c.duration))).collect::<Vec<_>>();
        v(a) == v(b)
    }

    /// 映像と音声 2 組ずつのトラックに、接したもの・間の空いたもの・逆再生・音声だけ短いものを混ぜて並べる (設定・ロックもでたらめ)
    fn arrangement(rnd: &mut Rnd) -> (Doc, Vec<String>) {
        let mut doc = Doc::new_empty();
        let sid = doc.seq_id.clone();
        let f = doc.fps();
        let at = |n: i64| Rational::from_frames(n, f);
        let len = fr(&doc, 20);
        let m = doc.apply(Command::AddMedia { path: "x.mov".into(), info: Some(info(20)), proxy: None, fingerprint: None }).unwrap().created[0].clone();
        let mut tracks = Vec::new();
        for kind in [TrackKind::Video, TrackKind::Audio, TrackKind::Video, TrackKind::Audio] {
            tracks.push(doc.apply(Command::AddTrack { timeline_id: sid.clone(), kind, name: "T".into() }).unwrap().created[0].clone());
        }
        let mut ids = Vec::new();
        for pair in 0..2 {
            let mut pos = rnd.to(3) * 10;
            for k in 0..4 + rnd.to(4) {
                let dur = 2 + rnd.to(90);
                let src = rnd.to(3) * rnd.to(len - dur) / 2;
                let link = Some(format!("l{pair}_{k}"));
                let add = |doc: &mut Doc, t: &str, dur: i64| {
                    let source = ClipSource::Media { media_id: m.clone(), stream_index: None };
                    doc.apply(Command::AddClip { timeline_id: sid.clone(), track_id: t.into(), source, start: at(pos), source_in: at(src), duration: at(dur), link: link.clone() }).unwrap().created[0].clone()
                };
                let v = add(&mut doc, &tracks[pair * 2], dur);
                if rnd.to(5) == 0 {
                    doc.apply(Command::SetClipReverse { timeline_id: sid.clone(), clip_ids: vec![v.clone()], reverse: true }).unwrap();
                }
                ids.push(v);
                // 音声: ない・同じ長さ・末尾だけ短い
                match rnd.to(6) {
                    0 => {}
                    1 => ids.push(add(&mut doc, &tracks[pair * 2 + 1], 1 + rnd.to(dur))),
                    _ => ids.push(add(&mut doc, &tracks[pair * 2 + 1], dur)),
                }
                pos += dur + if rnd.to(5) < 3 { 0 } else { rnd.to(60) };
            }
        }
        if rnd.to(6) == 0 {
            doc.apply(Command::SetTrackLock { timeline_id: sid.clone(), track_id: tracks[rnd.to(4) as usize].clone(), locked: true }).unwrap();
        }
        doc.linked = rnd.to(4) != 0;
        doc.roll_edit = rnd.to(2) == 0;
        doc.roll_gap_clip = rnd.to(3) == 0;
        (doc, ids)
    }

    /// でたらめに並べたクリップで: 動く端は決まりどおりのものだけで、全部同じだけ動き、限りまで必ず動かせる。ほかのクリップと残る所の絵は変わらない。
    /// 限りより 1 フレーム先と、置いていったものを 1 フレーム動かすのは、必ずどこかが成り立たない（早く止まりすぎ・置いていきすぎていない）
    #[test]
    fn group_trim_holds_for_any_arrangement() {
        use std::collections::HashSet;
        type Ends = HashSet<(String, bool)>;
        let mut rnd = Rnd(0x2545_F491_4F6C_DD1D);
        let (mut moved, mut rolled, mut blocked, mut left) = (0, 0, 0, 0);
        for case in 0..150 {
            let (mut doc, ids) = arrangement(&mut rnd);
            let sid = doc.seq_id.clone();
            let f = doc.fps();
            let time = |n: i64| if n < 0 { Rational::ZERO - Rational::from_frames(-n, f) } else { Rational::from_frames(n, f) };
            for _ in 0..4 {
                doc.selected = ids.iter().filter(|_| rnd.to(3) != 0).cloned().collect();
                let Some(grab) = doc.selected.get(rnd.to(doc.selected.len().max(1) as i64) as usize).cloned() else { continue };
                let head = rnd.to(2) == 0;
                let Some(plan) = doc.group_trim_plan(&grab, head) else { continue };
                let before = doc.seq().clone();
                let (sel, linked, roll, gap) = (doc.selected.clone(), doc.linked, doc.roll_edit, doc.roll_gap_clip);
                let clip = |s: &Sequence, id: &str| s.find_clip(id).map(|(t, c)| s.tracks[t].clips[c].clone()).unwrap();
                let track = |id: &str| before.tracks[before.find_clip(id).unwrap().0].clone();
                let edge = |id: &str, h: bool| { let c = clip(&before, id); if h { c.start } else { c.end() } };
                let free: Vec<&String> = ids.iter().filter(|x| !track(x).locked).collect();
                // ---- 決まりを、そのまま (遅いやり方で) 書いたもの
                let partners = |id: &str, h: bool| -> Vec<String> { free.iter().filter(|x| **x == id || (linked && clip(&before, x).link == clip(&before, id).link && edge(x, h) == edge(id, h))).map(|x| x.to_string()).collect() };
                let rule = |later: bool| -> (Ends, Vec<Ends>) {
                    let across = |id: &str| -> Option<String> {
                        if !roll || (gap && later == head) {
                            return None;
                        }
                        track(id).clips.iter().find(|o| o.id != id && edge(&o.id, !head) == edge(id, head)).map(|o| o.id.clone())
                    };
                    let picked = |id: &String| sel.contains(id);
                    let lead = |id: &str| match across(&grab) {
                        Some(n) if picked(&n) => across(id).is_some(),
                        Some(_) => true,
                        None => !across(id).is_some_and(|n| picked(&n)),
                    };
                    let times: Vec<Rational> = free.iter().filter(|x| picked(x) && track(x).kind == track(&grab).kind && lead(x)).map(|x| edge(x, head)).collect();
                    let mut sets: Vec<Ends> = Vec::new();
                    let same = |x: &str| track(x).kind == track(&grab).kind;
                    let own = free.iter().filter(|x| picked(x) && times.contains(&edge(x, head)));
                    for x in own.clone().filter(|x| same(x)).chain(own.filter(|x| !same(x))) {
                        if !same(x) && sets.iter().any(|s| s.contains(&(x.to_string(), head))) {
                            continue;
                        }
                        let rolls = later != head || across(x).is_some();
                        let mut s: Ends = HashSet::new();
                        for p in partners(x, head) {
                            s.extend(across(&p).iter().filter(|_| rolls).flat_map(|n| partners(n, !head)).map(|q| (q, !head)));
                            s.insert((p, head));
                        }
                        // 重なる組は 1 つに
                        while let Some(i) = sets.iter().position(|o| !o.is_disjoint(&s)) {
                            s.extend(sets.remove(i));
                        }
                        sets.push(s);
                    }
                    (sets.iter().flatten().filter(|e| e.1 == head).cloned().collect(), sets)
                };
                // `moves` の端を `n` フレーム動かしたものが成り立つか (素材の範囲と、クリップの重なり)
                let try_move = |doc: &mut Doc, moves: &Ends, n: i64| -> bool {
                    let has = |id: &str, h: bool| moves.contains(&(id.to_string(), h)).then(|| time(n));
                    let trims: Vec<ClipTrim> = before.tracks.iter().flat_map(|t| &t.clips).filter(|c| has(&c.id, true).or(has(&c.id, false)).is_some()).map(|c| ends_trim(c, has(&c.id, true), has(&c.id, false))).collect();
                    let ok = trims.iter().all(|t| {
                        let (b, start, src, dur) = (clip(&before, &t.clip_id), t.start.unwrap(), t.source_in.unwrap(), t.duration.unwrap());
                        // 残る所の絵がその場にあるか (素材の頭より前へは伸びずにずれる)
                        let in_place = src - b.source_in == if b.reverse { b.end() - (start + dur) } else { start - b.start };
                        in_place && dur >= time(1) && !start.is_negative() && !src.is_negative() && src + dur <= r(20)
                    });
                    if !ok || doc.apply(Command::TrimClips { timeline_id: sid.clone(), trims }).is_err() {
                        return false;
                    }
                    doc.undo();
                    true
                };
                for (e, sign) in [(&plan.later, 1), (&plan.earlier, -1)] {
                    let (own, sets) = rule(sign > 0);
                    let moves: Ends = e.ends.iter().flat_map(|(id, m)| [(id.clone(), true, m.0), (id.clone(), false, m.1)]).filter(|x| x.2).map(|x| (x.0, x.1)).collect();
                    // 動く端・置いていく端が決まりどおりか
                    let mine: Ends = moves.iter().filter(|x| x.1 == head).cloned().chain(e.stuck.iter().map(|x| (x.clone(), head))).collect();
                    assert_eq!((mine, e.count), (own.clone(), own.len()), "{case}: roll {roll}");
                    assert_eq!(moves, sets.iter().filter(|s| !s.iter().any(|x| x.1 == head && e.stuck.contains(&x.0))).flatten().cloned().collect::<Ends>(), "{case}: 組ごとに動く");
                    let grabbed = sets.iter().find(|s| s.contains(&(grab.clone(), head))).unwrap();
                    assert!(grabbed.is_subset(&moves), "掴んだ端は置いていかない");
                    let room = e.stop.as_ref().map(|s| s.frames);
                    for n in [room.unwrap_or(500), room.unwrap_or(500) / 2] {
                        doc.group_trim(&grab, head, sign * n).unwrap_or_else(|x| panic!("{case}: {n} フレーム動かせない: {x}"));
                        let after = doc.seq().clone();
                        for id in &ids {
                            let (b, a) = (clip(&before, id), clip(&after, id));
                            let want = |h: bool| if moves.contains(&(id.clone(), h)) { time(sign * n) } else { Rational::ZERO };
                            assert_eq!((a.start - b.start, a.end() - b.end()), (want(true), want(false)), "{case}: {id}");
                            assert!(a.duration >= time(1) && !a.source_in.is_negative() && a.source_end() <= r(20), "{case}: {id} が範囲の外 {a:?}");
                            // 残る所の絵はその場
                            let (t0, t1) = (a.start.max(b.start), a.end().min(b.end()));
                            assert!(t0 >= t1 || (a.media_time_f64(t0.as_f64(), 0.0) - b.media_time_f64(t0.as_f64(), 0.0)).abs() < 1e-6, "{case}: {id} の絵がずれた");
                        }
                        if n > 0 {
                            moved += 1;
                            rolled += roll as i32;
                            doc.undo();
                            assert_eq!(doc.seq(), &before, "{case}: 1 回で戻る");
                        }
                    }
                    if let Some(n) = room {
                        blocked += (n == 0) as i32;
                        assert!(!try_move(&mut doc, &moves, sign * (n + 1)), "{case}: {} フレームまで動かせるのに {n} で止まる {:?}", n + 1, e.stop);
                    }
                    for s in sets.iter().filter(|s| s.iter().any(|x| x.1 == head && e.stuck.contains(&x.0))) {
                        left += 1;
                        assert!(!try_move(&mut doc, &moves.union(s).cloned().collect(), sign), "{case}: 動けるのに置いていった {s:?}");
                    }
                }
            }
        }
        assert!(moved > 400 && rolled > 150 && blocked > 50 && left > 100, "試した数が少ない: {moved} {rolled} {blocked} {left}");
    }

    /// マルチカメラのタイムラインで、アングルを切り替えて入れたカットの境目を動かす
    #[test]
    fn multicam_cut_roll() {
        let mut doc = Doc::new_empty();
        let mut ms = Vec::new();
        for i in 0..2 {
            ms.push(doc.apply(Command::AddMedia { path: format!("c{i}.mov"), info: Some(info(20)), proxy: None, fingerprint: None }).unwrap().created[0].clone());
        }
        let angles = ms.iter().map(|m| lemonteavideo_core::command::NewAngle { media_id: m.clone(), name: None, offset: Rational::ZERO, vr: None }).collect();
        let mc = doc.apply(Command::CreateMulticam { name: "mc".into(), angles, settings: None }).unwrap().created[0].clone();
        let out = doc.apply(Command::CreateMulticamTimeline { name: "tl".into(), multicam_id: mc.clone(), audio_mode: Default::default() }).unwrap();
        doc.switch_seq(&out.created[0]);
        let vt = out.created[1].clone();
        let a2 = doc.editor.project.sequence(&mc).unwrap().angles()[1].id.clone();
        doc.apply(Command::SwitchAngleAt { timeline_id: doc.seq_id.clone(), track_id: vt.clone(), at: r(4), angle_id: a2 }).unwrap();
        let ids: Vec<String> = doc.seq().track(&vt).unwrap().clips.iter().map(|c| c.id.clone()).collect();
        assert_eq!(ids.len(), 2);
        let plan = doc.roll_plan(&ids[0], false).expect("カットの境目");
        assert!(plan.limit > r(4), "{plan:?}");
        doc.roll_trim(&ids[0], false, r(6)).unwrap();
        assert_eq!(span(&doc, &ids[0]).2, r(6));
        assert_eq!(span(&doc, &ids[1]).0, r(6));
        let plan = doc.roll_plan(&ids[1], true).expect("頭からも");
        assert!(plan.limit < r(6), "{plan:?}");
        // 縮める向きは離す設定: マルチカメラのカットの設定だけが効く（通常のクリップの設定は効かない）
        assert!(doc.roll_plan(&ids[0], false).unwrap().back.is_some());
        doc.roll_gap_clip = true;
        assert!(doc.roll_plan(&ids[0], false).unwrap().back.is_some());
        doc.roll_gap_clip = false;
        doc.roll_gap_multicam = true;
        assert!(doc.roll_plan(&ids[0], false).unwrap().back.is_none());
        doc.roll_trim(&ids[0], false, r(5)).unwrap();
        assert_eq!((span(&doc, &ids[0]).2, span(&doc, &ids[1]).0), (r(5), r(6)), "間が空く");
    }

    /// リンクしたクリップのずれ: + は相手より後ろ。片方だけトリムしたのはずれではない。別の素材同士は出さない。
    /// 3 つ以上は多い値が基準で、基準のクリップには重なっている相手の反対の値
    #[test]
    fn link_offsets_sign_and_base() {
        let mut doc = Doc::new_empty();
        let sid = doc.seq_id.clone();
        let m = doc.apply(Command::AddMedia { path: "x.mov".into(), info: Some(info(20)), proxy: None, fingerprint: None }).unwrap().created[0].clone();
        let m2 = doc.apply(Command::AddMedia { path: "y.wav".into(), info: Some(info(20)), proxy: None, fingerprint: None }).unwrap().created[0].clone();
        let v = doc.apply(Command::AddTrack { timeline_id: sid.clone(), kind: TrackKind::Video, name: "V".into() }).unwrap().created[0].clone();
        let a1 = doc.apply(Command::AddTrack { timeline_id: sid.clone(), kind: TrackKind::Audio, name: "A1".into() }).unwrap().created[0].clone();
        let a2 = doc.apply(Command::AddTrack { timeline_id: sid.clone(), kind: TrackKind::Audio, name: "A2".into() }).unwrap().created[0].clone();
        let add = |doc: &mut Doc, tr: &str, media: &str, si: Option<u32>, t: Rational, src_in: Rational, d: i64, link: &str| {
            let source = ClipSource::Media { media_id: media.into(), stream_index: si };
            doc.apply(Command::AddClip { timeline_id: sid.clone(), track_id: tr.into(), source, start: t, source_in: src_in, duration: r(d), link: Some(link.into()) }).unwrap().created[0].clone()
        };
        let f = |n: i64| Rational::new(n, 30);
        let fps = Rational::integer(30);
        let vc = add(&mut doc, &v, &m, None, r(2), r(0), 4, "L");
        let ac = add(&mut doc, &a1, &m, Some(1), r(2), r(0), 4, "L");
        assert!(link_offsets(doc.seq()).is_empty(), "そろっている");
        // 音声を 5 フレーム後ろへ
        doc.apply(Command::MoveClip { timeline_id: sid.clone(), clip_id: ac.clone(), start: r(2) + f(5), track_id: None }).unwrap();
        let o = link_offsets(doc.seq());
        assert_eq!((o.get(&ac).copied(), o.get(&vc).copied()), (Some(f(5)), Some(f(-5))));
        assert_eq!((offset_label(o[&ac], fps).as_deref(), offset_label(o[&vc], fps).as_deref()), (Some("+5f"), Some("-5f")));
        // 位置をそろえる (動かす) と 0 に
        doc.align_link(&ac, false).unwrap();
        assert!(link_offsets(doc.seq()).is_empty());
        // 片方だけトリム (頭を詰める) はずれではない
        doc.apply(Command::TrimClip { timeline_id: sid.clone(), clip_id: ac.clone(), start: Some(r(3)), source_in: Some(r(1)), duration: Some(r(3)) }).unwrap();
        assert!(link_offsets(doc.seq()).is_empty(), "片方だけトリム");
        // 中身をずらす (スリップ) とずれる。中身をずらしてそろえると 0 に
        doc.apply(Command::TrimClip { timeline_id: sid.clone(), clip_id: vc.clone(), start: None, source_in: Some(f(3)), duration: None }).unwrap();
        let o = link_offsets(doc.seq());
        assert_eq!((o.get(&vc).copied(), o.get(&ac).copied()), (Some(f(-3)), Some(f(3))), "映像が 3 フレーム早く出る");
        doc.align_link(&vc, true).unwrap();
        assert!(link_offsets(doc.seq()).is_empty());
        // 別の素材のリンクは出さない
        add(&mut doc, &a2, &m2, None, r(30), r(0), 4, "L");
        assert!(link_offsets(doc.seq()).is_empty(), "別の素材");
        // 3 つ: 映像・音声 2 つ (同じ素材) のうち 1 つを 2 秒後ろへ → それに +2 秒、ほかの 2 つに -2 秒
        let v2 = add(&mut doc, &v, &m, None, r(10), r(0), 4, "M");
        let b1 = add(&mut doc, &a1, &m, Some(1), r(10), r(0), 4, "M");
        let b2 = add(&mut doc, &a2, &m, Some(1), r(16), r(0), 4, "M");
        doc.apply(Command::MoveClip { timeline_id: sid.clone(), clip_id: b2.clone(), start: r(12), track_id: None }).unwrap();
        let o = link_offsets(doc.seq());
        assert_eq!((o.get(&b2).copied(), o.get(&v2).copied(), o.get(&b1).copied()), (Some(r(2)), Some(r(-2)), Some(r(-2))));
        assert_eq!(offset_label(r(2), fps).as_deref(), Some("+2秒00f"));
        // 分けた映像の片方だけずれたら、重なっていない基準のクリップには出さない
        let x1 = add(&mut doc, &v, &m, None, r(0), r(0), 1, "N");
        let x2 = add(&mut doc, &v, &m, None, r(1), r(1), 1, "N");
        let xa = add(&mut doc, &a1, &m, Some(1), r(0), r(0), 2, "N");
        doc.apply(Command::TrimClip { timeline_id: sid.clone(), clip_id: x2.clone(), start: None, source_in: Some(r(1) + f(1)), duration: None }).unwrap();
        let o = link_offsets(doc.seq());
        assert_eq!((o.get(&x2).copied(), o.get(&xa).copied(), o.get(&x1).copied()), (Some(f(-1)), Some(f(1)), None));
        // 表示
        assert_eq!(offset_label(Rational::ZERO, fps), None);
        assert_eq!(offset_label(Rational::new(-1, 60), fps).as_deref(), Some("-0.5f"));
        assert_eq!(offset_label(r(1) + f(5), fps).as_deref(), Some("+1秒05f"));
        assert_eq!(offset_label(r(-62), fps).as_deref(), Some("-1分02秒"));
    }

    /// 同じリンクのクリップが続く（マルチカメラの音声を展開したときのように、音声がカットをまたいでいる）ときは、
    /// 境目にない音声は動かさない。境目のトランジションは残る
    #[test]
    fn spanning_linked_audio_stays_and_transition_kept() {
        let mut doc = Doc::new_empty();
        let sid = doc.seq_id.clone();
        let m = doc.apply(Command::AddMedia { path: "x.mov".into(), info: Some(info(20)), proxy: None, fingerprint: None }).unwrap().created[0].clone();
        let v = doc.apply(Command::AddTrack { timeline_id: sid.clone(), kind: TrackKind::Video, name: "V".into() }).unwrap().created[0].clone();
        let at = doc.apply(Command::AddTrack { timeline_id: sid.clone(), kind: TrackKind::Audio, name: "A".into() }).unwrap().created[0].clone();
        let src = ClipSource::Media { media_id: m.clone(), stream_index: None };
        let add = |doc: &mut Doc, tr: &str, t: i64, d: i64| doc.apply(Command::AddClip { timeline_id: sid.clone(), track_id: tr.into(), source: src.clone(), start: r(t), source_in: r(t), duration: r(d), link: Some("run".into()) }).unwrap().created[0].clone();
        let m1 = add(&mut doc, &v, 0, 4);
        let m2 = add(&mut doc, &v, 4, 4);
        let au = add(&mut doc, &at, 0, 8);
        doc.linked = true;
        let tr = Transition { kind: TransitionKind::CrossDissolve, duration: Rational::new(1, 2) };
        doc.apply(Command::SetClipTransition { timeline_id: sid.clone(), clip_id: m2.clone(), edge: TransitionEdge::In, audio: false, transition: Some(tr.clone()) }).unwrap();
        let plan = doc.roll_plan(&m1, false).unwrap();
        assert_eq!((plan.own.clone(), plan.neighbors.clone()), (vec![m1.clone()], vec![m2.clone()]));
        doc.roll_trim(&m1, false, r(5)).unwrap();
        assert_eq!(span(&doc, &m1), (r(0), r(0), r(5)));
        assert_eq!(span(&doc, &m2), (r(5), r(5), r(3)));
        assert_eq!(span(&doc, &au), (r(0), r(0), r(8)));
        let (ti, ci) = doc.seq().find_clip(&m2).unwrap();
        assert_eq!(doc.seq().tracks[ti].clips[ci].transition_in, Some(tr));
    }

    /// 飾りのあるトランジション（猫など）とガラスが割れるは、動きが見えるように 2 秒で置く。長さを変えていなければ、ほかの種類との間で変えたときに
    /// それぞれの長さになる。変えてあれば、そのまま
    #[test]
    fn decor_transitions_get_their_own_length() {
        let mut doc = Doc::new_empty();
        let sid = doc.seq_id.clone();
        let v = doc.seq().tracks.iter().find(|t| t.kind == TrackKind::Video).unwrap().id.clone();
        let mut add = |t: i64, d: i64| {
            let source = ClipSource::Text { text: "a".into(), style: Default::default() };
            doc.apply(Command::AddClip { timeline_id: sid.clone(), track_id: v.clone(), source, start: r(t), source_in: r(0), duration: r(d), link: None }).unwrap().created[0].clone()
        };
        let (_a, b, c) = (add(0, 5), add(5, 5), add(10, 1));
        let s = |id: &str, head: bool| TrSel { clip: id.into(), audio: false, head };
        let len = |doc: &Doc, s: &TrSel| doc.transition_of(s).map(|t| (t.kind, t.duration));
        doc.place_transition(&b, false, true, Some(TransitionKind::Cat)).unwrap();
        assert_eq!(len(&doc, &s(&b, true)), Some((TransitionKind::Cat, r(2))));
        // 置いたときの長さのまま → 種類に合わせて変わる
        doc.place_transition(&b, false, true, Some(TransitionKind::WipeLeft)).unwrap();
        assert_eq!(len(&doc, &s(&b, true)), Some((TransitionKind::WipeLeft, Rational::new(1, 2))));
        // ガラスが割れるも、動きが見えるように 2 秒
        doc.place_transition(&b, false, true, Some(TransitionKind::GlassShatter)).unwrap();
        assert_eq!(len(&doc, &s(&b, true)), Some((TransitionKind::GlassShatter, r(2))));
        doc.place_transition(&b, false, true, Some(TransitionKind::Hearts)).unwrap();
        doc.place_transition(&b, false, true, Some(TransitionKind::Sakura)).unwrap();
        assert_eq!(len(&doc, &s(&b, true)), Some((TransitionKind::Sakura, r(2))));
        // 長さを変えてあれば、そのまま
        doc.set_transition(&s(&b, true), Some(Transition { kind: TransitionKind::Sakura, duration: r(3) }), None).unwrap();
        doc.place_transition(&b, false, true, Some(TransitionKind::CrossDissolve)).unwrap();
        assert_eq!(len(&doc, &s(&b, true)), Some((TransitionKind::CrossDissolve, r(3))));
        // クリップが短ければ、入る長さまで（1 秒のクリップの切れ目と末尾）
        for head in [true, false] {
            doc.place_transition(&c, false, head, Some(TransitionKind::Rainbow)).unwrap();
            let (k, d) = len(&doc, &s(&c, head)).unwrap();
            assert!(k == TransitionKind::Rainbow && d <= r(1) && d.as_f64() > 0.9, "{head} {d:?}");
        }
    }

    /// リンクが有効でも、リンクした組の片方をクリックしたらインスペクターにはそのクリップ。
    /// 選択は組の両方のまま。別の組も選ぶ・リンクが無効なら複数選択の表示
    #[test]
    fn inspector_shows_clicked_clip_of_linked_pair() {
        let (mut doc, [a, b, aa, ba]) = setup();
        doc.select_clip(&aa, false);
        assert_eq!(doc.selected.len(), 2, "選択は映像と音声の両方");
        assert!(doc.selected.contains(&a));
        assert_eq!(doc.inspector_clip().as_deref(), Some(aa.as_str()), "音声をクリック → 音声の設定");
        doc.select_clip(&a, false);
        assert_eq!(doc.inspector_clip().as_deref(), Some(a.as_str()), "映像をクリック → 映像の設定");
        // Ctrl+クリックで別の組も選ぶと複数選択
        doc.select_clip(&ba, true);
        assert_eq!(doc.selected.len(), 4);
        assert_eq!(doc.inspector_clip(), None);
        // その組を外すと、また最初の組（最後にクリックしたのは外したクリップなので、組の最初）
        doc.select_clip(&ba, true);
        assert_eq!(doc.selected.len(), 2);
        assert_eq!(doc.inspector_clip().as_deref(), Some(a.as_str()));
        // 矩形選択などでクリックせずに組を選んだら、組の最初
        doc.focus_clip = None;
        doc.selected = vec![b.clone(), ba.clone()];
        assert_eq!(doc.inspector_clip().as_deref(), Some(b.as_str()));
        // リンクが無効なら、両方を選んだのは意図した複数選択
        doc.linked = false;
        assert_eq!(doc.inspector_clip(), None);
        doc.select_clip(&ba, false);
        assert_eq!(doc.inspector_clip().as_deref(), Some(ba.as_str()));
    }
    /// 映像トラックが 2 本ある素材を置くと、映像トラックに重ねて置く（下が別の映像トラック、上が素材の映像トラック）。
    /// 音声と一緒にリンク。名前に何番目の映像かを付ける。1 本だけにすると素材の映像トラックだけ。置く先のトラックが下でも上は素材の映像トラック
    #[test]
    fn place_stacks_video_tracks() {
        let mut i = info(20);
        // 番組が 2 本: 映像 0 と音声 1、映像 5 と音声 7
        let mut main = i.video.clone().unwrap();
        main.audio_streams = vec![1];
        i.video = Some(main.clone());
        let one = VideoInfo { stream_index: 5, width: 320, height: 180, frame_rate: Rational::new(15000, 1001), audio_streams: vec![7], ..main.clone() };
        i.video_tracks = vec![main.clone(), one.clone()];
        i.audio.push(AudioInfo { stream_index: 7, codec: "aac".into(), channels: 2, sample_rate: 48000, title: None });
        let mut doc = Doc::new_empty();
        let m = doc.apply(Command::AddMedia { path: "番組.ts".into(), info: Some(i), proxy: None, fingerprint: None }).unwrap().created[0].clone();
        doc.place_at(ClipSource::Media { media_id: m.clone(), stream_index: None }, Rational::ZERO, None).unwrap();
        let p = &doc.editor.project;
        let video: Vec<(usize, Option<u32>, Option<String>)> = doc
            .seq()
            .tracks
            .iter()
            .enumerate()
            .filter(|(_, t)| t.kind == TrackKind::Video)
            .flat_map(|(k, t)| t.clips.iter().map(move |c| (k, c)))
            .map(|(k, c)| match &c.source {
                ClipSource::Media { stream_index, .. } => (k, *stream_index, c.link.clone()),
                _ => unreachable!(),
            })
            .collect();
        assert_eq!(video.iter().map(|v| v.1).collect::<Vec<_>>(), vec![Some(0), Some(5)], "映像 1 が下、映像 2 が上 (番号どおり)");
        assert!(video[0].0 < video[1].0);
        let audio: Vec<&lemonteavideo_core::Clip> = doc.seq().tracks.iter().filter(|t| t.kind == TrackKind::Audio).flat_map(|t| t.clips.iter()).collect();
        assert_eq!(audio.len(), 2);
        assert!(video.iter().all(|v| v.2.is_some() && v.2 == audio[0].link && v.2 == audio[1].link), "映像 2 本と音声 2 本はリンク");
        assert_eq!(doc.selected.len(), 4);
        assert_eq!(clip_label(p, &ClipSource::Media { media_id: m.clone(), stream_index: Some(5) }), "番組.ts [映像 2]");
        assert_eq!(clip_label(p, &ClipSource::Media { media_id: m.clone(), stream_index: Some(1) }), "番組.ts [音声 1]");
        // 別の映像トラックの大きさで画面に収める
        assert_eq!(p.media(&m).unwrap().stream_out(Some(5)).map(|v| v.width), Some(320));
        assert_eq!(p.media(&m).unwrap().stream_out(Some(0)).map(|v| v.width), Some(1920));
        assert_eq!(lemonteavideo_core::video_key(p, &m, Some(0)), m);
        // 置く先に上のトラックを選んでも、番号どおりに積む
        let top = doc.seq().tracks.iter().filter(|t| t.kind == TrackKind::Video).last().unwrap().id.clone();
        doc.place_at(ClipSource::Media { media_id: m.clone(), stream_index: None }, Rational::integer(30), Some(top.clone())).unwrap();
        let at30: Vec<Option<u32>> = doc
            .seq()
            .tracks
            .iter()
            .filter(|t| t.kind == TrackKind::Video)
            .flat_map(|t| t.clips.iter().filter(|c| c.start == Rational::integer(30)))
            .map(|c| match &c.source {
                ClipSource::Media { stream_index, .. } => *stream_index,
                _ => unreachable!(),
            })
            .collect();
        assert_eq!(at30, vec![Some(0), Some(5)]);
        // 1 本だけ置く
        doc.apply(Command::SetMediaFx { media_id: m.clone(), fx: lemonteavideo_core::SourceFx { one_video_track: true, ..Default::default() }, video: None }).unwrap();
        doc.place_at(ClipSource::Media { media_id: m.clone(), stream_index: None }, Rational::integer(60), None).unwrap();
        let n = doc.seq().tracks.iter().filter(|t| t.kind == TrackKind::Video).flat_map(|t| t.clips.iter()).filter(|c| c.start == Rational::integer(60)).count();
        assert_eq!(n, 1);
        // 音声も 1 本: 素材の映像トラック (映像 0) と同じ番組の音声 1。置いてあった音声 7 のクリップも消える
        let audio: Vec<(Rational, Option<u32>)> = doc
            .seq()
            .tracks
            .iter()
            .filter(|t| t.kind == TrackKind::Audio)
            .flat_map(|t| t.clips.iter())
            .map(|c| match &c.source {
                ClipSource::Media { stream_index, .. } => (c.start, *stream_index),
                _ => unreachable!(),
            })
            .collect();
        assert_eq!(audio.len(), 3, "{audio:?}");
        assert!(audio.iter().all(|c| c.1 == Some(1)), "{audio:?}");
        // 置いてあった別の映像トラックのクリップは消え、残りは素材の映像トラックに従う
        let all: Vec<(Rational, Option<u32>)> = doc
            .seq()
            .tracks
            .iter()
            .filter(|t| t.kind == TrackKind::Video)
            .flat_map(|t| t.clips.iter())
            .map(|c| match &c.source {
                ClipSource::Media { stream_index, .. } => (c.start, *stream_index),
                _ => unreachable!(),
            })
            .collect();
        assert_eq!(all.len(), 3, "{all:?}");
        assert!(all.iter().all(|c| c.1.is_none()), "{all:?}");
        // 元に戻すと 2 本ずつに
        assert!(doc.undo() && doc.undo());
        assert_eq!(doc.seq().tracks.iter().filter(|t| t.kind == TrackKind::Video).flat_map(|t| t.clips.iter()).count(), 4);
        assert_eq!(doc.seq().tracks.iter().filter(|t| t.kind == TrackKind::Audio).flat_map(|t| t.clips.iter()).count(), 4);
        // 選んだ映像を映像 5 にして 1 本にすると、音声はその番組の音声 7
        let mut m5 = doc.editor.project.media(&m).unwrap().clone();
        m5.info.as_mut().unwrap().video = Some(one.clone());
        m5.fx = Some(lemonteavideo_core::SourceFx { one_video_track: true, video_stream: Some(5), ..Default::default() });
        assert_eq!(m5.placed_audio_streams(), vec![Some(7)]);
        assert_eq!(m5.placed_video_streams(), vec![None]);
        // タイルとして 1 枚につなぐ: 映像は 1 枚目のタイルのクリップだけが残って素材の映像に従い、音声はそのまま。置くのも 1 本
        let tiles = lemonteavideo_core::SourceFx { tiles: Some(lemonteavideo_core::source::TileGrid { cols: 2, rows: 1, down: false }), ..Default::default() };
        let whole = lemonteavideo_core::VideoInfo { width: main.width * 2, ..main.clone() };
        let bad = lemonteavideo_core::SourceFx { crop: Some(lemonteavideo_core::Crop::centered(main.width, main.height, 64, 64)), ..tiles.clone() };
        assert!(doc.apply(Command::SetMediaFx { media_id: m.clone(), fx: bad, video: Some(whole.clone()) }).is_err());
        doc.apply(Command::SetMediaFx { media_id: m.clone(), fx: tiles, video: Some(whole) }).unwrap();
        let of = |k| {
            doc.seq().tracks.iter().filter(|t| t.kind == k).flat_map(|t| t.clips.iter()).map(|c| if let ClipSource::Media { stream_index, .. } = &c.source { *stream_index } else { unreachable!() }).collect::<Vec<_>>()
        };
        assert_eq!(of(TrackKind::Video), vec![None, None]);
        assert_eq!(of(TrackKind::Audio).len(), 4);
        let md = doc.editor.project.media(&m).unwrap();
        assert_eq!((md.placed_video_streams(), md.placed_audio_streams().len(), md.video_tracks().len()), (vec![None], 2, 1));
        assert_eq!(md.video_out().map(|v| v.width), Some(main.width * 2));
    }

    /// 置く所の予測 (`plan_placement`): ドラッグ中の表示と、離したときに実際に置く所が同じになる。
    /// 落とした行の種類に合わないクリップ (音声だけの素材を映像の行へ) は合う種類のトラックへ、埋まっていれば空いたトラックか新しいトラック、
    /// トラックの外に落とせば新しいトラック、ロックしたトラックには置かない
    #[test]
    fn plan_placement_matches_placing() {
        let r = Rational::integer;
        let mut doc = Doc::new_empty();
        let sid = doc.seq_id.clone();
        let ids = |doc: &Doc, k: TrackKind| doc.seq().tracks.iter().filter(|t| t.kind == k).map(|t| t.id.clone()).collect::<Vec<_>>();
        let (vs, aus) = (ids(&doc, TrackKind::Video), ids(&doc, TrackKind::Audio));
        assert_eq!((vs.len(), aus.len()), (3, 3), "新しいタイムラインは映像 3・音声 3");
        let item = |v: usize, a: usize, d: i64| PlaceItem { label: "x".into(), video: v, audio: a, dur: r(d) };
        let plan = |doc: &Doc, items: &[PlaceItem], at: i64, row: DropRow| plan_placement(doc.seq(), items, r(at), &row, doc.editor.project.next_id);
        // 空いている V1 に映像と音声: V1 と A1
        let p = plan(&doc, &[item(1, 1, 4)], 0, DropRow::Track(vs[0].clone()));
        assert_eq!((p.items[0].video.clone(), p.items[0].audio.clone(), p.new_tracks.len()), (vec![vs[0].clone()], vec![aus[0].clone()], 0));
        // 音声だけの素材を映像の行 (V2) へ: 音声のトラック (A1) にだけ
        let p = plan(&doc, &[item(0, 1, 4)], 0, DropRow::Track(vs[1].clone()));
        assert_eq!((p.items[0].video.len(), p.items[0].audio.clone()), (0, vec![aus[0].clone()]));
        // 音声 2 本の素材を A2 へ: A2 とその下の A3 (以前は映像を先に決めると、落とした音声のトラックを使わなかった)
        let p = plan(&doc, &[item(1, 2, 4)], 0, DropRow::Track(aus[1].clone()));
        assert_eq!(p.items[0].audio, vec![aus[1].clone(), aus[2].clone()]);
        // V2 に落としたが埋まっている: その上の V3
        let src = ClipSource::Text { text: "a".into(), style: Default::default() };
        let add = |doc: &mut Doc, t: &String, at: i64, d: i64| doc.apply(Command::AddClip { timeline_id: sid.clone(), track_id: t.clone(), source: src.clone(), start: r(at), source_in: Rational::ZERO, duration: r(d), link: None }).unwrap();
        add(&mut doc, &vs[1], 0, 10);
        let p = plan(&doc, &[item(1, 0, 4)], 2, DropRow::Track(vs[1].clone()));
        assert_eq!(p.items[0].video, vec![vs[2].clone()]);
        // どの映像トラックも埋まっている: 新しい映像トラック (Video 4) を足すと予測し、置くとその ID・名前のトラックに置かれる
        add(&mut doc, &vs[0], 0, 10);
        add(&mut doc, &vs[2], 0, 10);
        let p = plan(&doc, &[item(1, 1, 4)], 2, DropRow::Track(vs[0].clone()));
        assert_eq!(p.new_tracks.len(), 1);
        assert_eq!((p.new_tracks[0].1, p.new_tracks[0].2.as_str()), (TrackKind::Video, "Video 4"));
        assert_eq!(p.items[0].video, vec![p.new_tracks[0].0.clone()]);
        let m = doc.apply(Command::AddMedia { path: "a.mov".into(), info: Some(info(4)), proxy: None, fingerprint: None }).unwrap().created[0].clone();
        let media = ClipSource::Media { media_id: m.clone(), stream_index: None };
        let (items, _) = doc.place_sources(std::slice::from_ref(&media));
        assert_eq!((items[0].0.video, items[0].0.audio), (1, 1));
        let p = plan(&doc, &[items[0].0.clone()], 2, DropRow::Track(vs[0].clone()));
        doc.place_many_into(vec![media.clone()], r(2), DropRow::Track(vs[0].clone())).unwrap();
        let placed: Vec<String> = doc.selected.iter().map(|c| doc.seq().find_clip(c).map(|(ti, _)| doc.seq().tracks[ti].id.clone()).unwrap()).collect();
        assert_eq!(placed, vec![p.items[0].video[0].clone(), p.items[0].audio[0].clone()], "表示した所に置かれる");
        assert_eq!(doc.seq().track(&p.new_tracks[0].0).map(|t| t.name.as_str()), Some("Video 4"));
        assert!(doc.undo());
        // トラックの外 (映像の区画の上) に落とした: V1 が空いている時刻でも、新しい映像トラックに置く。続く素材も同じトラックに並べる
        let p = plan(&doc, &[item(1, 1, 4), item(1, 0, 2)], 20, DropRow::New(TrackKind::Video));
        assert_eq!(p.new_tracks.iter().map(|n| n.1).collect::<Vec<_>>(), vec![TrackKind::Video]);
        assert_eq!(p.items[0].video, p.items[1].video);
        assert_eq!(p.items[0].audio, vec![aus[0].clone()], "音声は今までどおり空いている音声のトラックへ");
        assert_eq!(p.items[1].start, r(24));
        // 音声の区画の下に落とした: 音声は新しいトラック (Audio 4)
        let p = plan(&doc, &[item(1, 2, 4)], 20, DropRow::New(TrackKind::Audio));
        assert_eq!(p.new_tracks.iter().map(|n| n.2.as_str()).collect::<Vec<_>>(), vec!["Audio 4", "Audio 5"]);
        assert_eq!(p.items[0].video, vec![vs[0].clone()]);
        doc.place_many_into(vec![media.clone()], r(20), DropRow::New(TrackKind::Audio)).unwrap();
        assert_eq!(ids(&doc, TrackKind::Audio).len(), 4, "音声 1 本の素材は 1 本だけ足す");
        assert!(doc.undo());
        // ロックしたトラックには置かない
        doc.apply(Command::SetTrackLock { timeline_id: sid.clone(), track_id: aus[0].clone(), locked: true }).unwrap();
        let p = plan(&doc, &[item(0, 1, 4)], 20, DropRow::Track(aus[0].clone()));
        assert_eq!(p.items[0].audio, vec![aus[1].clone()]);
    }

    /// 複数の素材をまとめて置く: 落とした位置から一覧の順に隙間なく並べる。1 つずつの置き方 (映像と音声のリンク・
    /// 音声だけの素材は音声トラックだけ) は 1 本のときと同じで、ほかのクリップと重なる所は空いたトラック (なければ足す) へ。
    /// 置けない素材は飛ばして詰める。1 回の「元に戻す」で、足したトラックも含めて全部戻る
    #[test]
    fn place_many_lays_out_in_a_row() {
        let r = Rational::integer;
        let mut doc = Doc::new_empty();
        let sid = doc.seq_id.clone();
        let add = |doc: &mut Doc, name: &str, info: Option<MediaInfo>| doc.apply(Command::AddMedia { path: name.into(), info, proxy: None, fingerprint: None }).unwrap().created[0].clone();
        let a = add(&mut doc, "a.mov", Some(info(4)));
        let b = add(&mut doc, "b.wav", Some(MediaInfo { video: None, ..info(3) }));
        let broken = add(&mut doc, "broken.mov", None);
        let c = add(&mut doc, "c.mov", Some(info(2)));
        let d = add(&mut doc, "d.mov", Some(info(2)));
        let v1 = doc.seq().tracks.iter().find(|t| t.kind == TrackKind::Video).map(|t| t.id.clone()).unwrap();
        // どの映像トラックも [8, 9) に別のクリップ (c を置く [7, 9) と重なる。d を置く [9, 11) とは重ならない)
        let src = |m: &String| ClipSource::Media { media_id: m.clone(), stream_index: None };
        let vts: Vec<String> = doc.seq().tracks.iter().filter(|t| t.kind == TrackKind::Video).map(|t| t.id.clone()).collect();
        for t in &vts {
            doc.apply(Command::AddClip { timeline_id: sid.clone(), track_id: t.clone(), source: src(&a), start: r(8), source_in: Rational::ZERO, duration: r(1), link: None }).unwrap();
        }
        let tracks0 = doc.seq().tracks.len();
        let (n, skipped) = doc.place_many_at(vec![src(&a), src(&b), src(&broken), src(&c), src(&d)], Rational::ZERO, Some(v1.clone())).unwrap();
        assert_eq!(n, 4);
        assert!(skipped.is_some_and(|e| e.contains("broken.mov")), "置けない素材は名前を添えて飛ばす");
        let s = doc.seq();
        let clips: Vec<(&lemonteavideo_core::Track, &lemonteavideo_core::Clip)> = s.tracks.iter().flat_map(|t| t.clips.iter().map(move |c| (t, c))).filter(|(_, c)| doc.selected.contains(&c.id)).collect();
        let of = |m: &String| -> Vec<(TrackKind, String, Rational, Rational, Option<String>)> {
            let mut v = clips.iter().filter(|(_, c)| matches!(&c.source, ClipSource::Media { media_id, .. } if media_id == m)).map(|(t, c)| (t.kind, t.id.clone(), c.start, c.duration, c.link.clone())).collect::<Vec<_>>();
            // 映像 → 音声の順に
            v.sort_by_key(|x| x.0 != TrackKind::Video);
            v
        };
        let (ca, cb, cc, cd) = (of(&a), of(&b), of(&c), of(&d));
        assert_eq!(ca.iter().map(|x| (x.0, x.2, x.3)).collect::<Vec<_>>(), vec![(TrackKind::Video, r(0), r(4)), (TrackKind::Audio, r(0), r(4))]);
        assert_eq!(ca[0].1, v1, "落としたトラックに置く");
        assert_eq!(cb.iter().map(|x| (x.0, x.2, x.3)).collect::<Vec<_>>(), vec![(TrackKind::Audio, r(4), r(3))], "音声だけの素材は音声トラックだけ、a のすぐ後ろ");
        assert_eq!(cb[0].4, None);
        assert_eq!(cc.iter().map(|x| (x.0, x.2, x.3)).collect::<Vec<_>>(), vec![(TrackKind::Video, r(7), r(2)), (TrackKind::Audio, r(7), r(2))], "飛ばした素材の分は詰める");
        assert!(!vts.contains(&cc[0].1), "どの映像トラックも [8, 9) が埋まっているので、新しい映像トラック");
        assert_eq!(cd.iter().map(|x| (x.0, x.2)).collect::<Vec<_>>(), vec![(TrackKind::Video, r(9)), (TrackKind::Audio, r(9))]);
        assert_eq!(cd[0].1, cc[0].1, "映像 1 も空いているが、前の素材と同じトラックに続ける (1 列に並ぶ)");
        assert_eq!(cd[1].1, cc[1].1);
        assert_eq!(ca[1].1, cb[0].1, "音声は空いていれば同じトラックに続ける");
        assert!(ca[0].4.is_some() && ca[0].4 == ca[1].4 && cc[0].4.is_some() && cc[0].4 == cc[1].4, "素材ごとに映像と音声をリンク");
        assert_ne!(ca[0].4, cc[0].4, "別の素材とはリンクしない");
        assert_eq!(doc.seq().tracks.len(), tracks0 + 1, "映像トラックを 1 本足した");
        // 1 回の「元に戻す」で全部戻る
        assert!(doc.undo());
        assert_eq!(doc.seq().tracks.len(), tracks0);
        assert_eq!(doc.seq().tracks.iter().map(|t| t.clips.len()).sum::<usize>(), vts.len());
        // 1 つも置けなければエラー
        assert!(doc.place_many_at(vec![src(&broken)], Rational::ZERO, None).is_err());
        assert!(doc.place_at(src(&broken), Rational::ZERO, None).is_err());
    }
}

#[cfg(test)]
mod bitperfect_place_tests {
    use super::*;

    /// テスト用の WAV（PCM 整数、無音でない値）
    fn write_wav(path: &Path, bits: u16, rate: u32, channels: u16, frames: usize) {
        let bps = bits as usize / 8;
        let data: Vec<u8> = (0..frames * channels as usize * bps).map(|i| (i * 7 + 3) as u8).collect();
        let mut b = Vec::new();
        b.extend_from_slice(b"RIFF");
        b.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
        b.extend_from_slice(b"WAVEfmt ");
        b.extend_from_slice(&16u32.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&channels.to_le_bytes());
        b.extend_from_slice(&rate.to_le_bytes());
        b.extend_from_slice(&(rate * channels as u32 * bps as u32).to_le_bytes());
        b.extend_from_slice(&(channels * bits / 8).to_le_bytes());
        b.extend_from_slice(&bits.to_le_bytes());
        b.extend_from_slice(b"data");
        b.extend_from_slice(&(data.len() as u32).to_le_bytes());
        b.extend_from_slice(&data);
        std::fs::write(path, b).unwrap();
    }

    /// ビットパーフェクトのタイムラインに置いた、条件に合わない音声のクリップは無効になる (取り消すと置く前に戻る)。
    /// 合うものはそのまま。ビットパーフェクトにする前から置いてあるものは変えない。音を変える操作は断る
    #[test]
    fn placing_mismatched_audio_disables_it() {
        if !lemonteavideo_media::builder::find_ffmpeg().exists() {
            eprintln!("ffmpeg がないので飛ばす");
            return;
        }
        let dir = std::env::temp_dir().join(format!("ltv-bp-place-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (ok, rate, depth) = (dir.join("ok48k24.wav"), dir.join("rate44k24.wav"), dir.join("depth48k16.wav"));
        write_wav(&ok, 24, 48000, 2, 48000);
        write_wav(&rate, 24, 44100, 2, 44100);
        write_wav(&depth, 16, 48000, 2, 48000);
        let mut doc = Doc::new_empty();
        let ids = doc.import(&[ok.clone(), rate.clone(), depth.clone()]).unwrap();
        let src = |i: usize| ClipSource::Media { media_id: ids[i].clone(), stream_index: None };
        let sid = doc.seq_id.clone();
        // ビットパーフェクトにする前に置いた、レートの違う音 (前からのデータ): 変えない
        doc.place_at(src(1), Rational::integer(20), None).unwrap();
        let mut st = doc.seq().settings.clone();
        st.audio_processing = lemonteavideo_core::AudioProcessing::BitPerfect;
        st.sample_rate = 48000;
        doc.apply(Command::SetTimelineSettings { timeline_id: sid.clone(), settings: st, adjust: None }).unwrap();
        let state = |doc: &Doc| -> Vec<(String, bool)> {
            let mut v: Vec<(Rational, String, bool)> = doc.seq().tracks.iter().filter(|t| t.kind == TrackKind::Audio).flat_map(|t| t.clips.iter()).filter_map(|c| match &c.source {
                ClipSource::Media { media_id, .. } => Some((c.start, media_name(&doc.editor.project, media_id), c.disabled)),
                _ => None,
            }).collect();
            v.sort_by(|a, b| a.0.cmp(&b.0));
            v.into_iter().map(|(_, n, d)| (n, d)).collect()
        };
        assert_eq!(state(&doc), [("rate44k24.wav".to_string(), false)]);
        // 合う音: そのまま
        doc.place_at(src(0), Rational::ZERO, None).unwrap();
        // レートの違う音・深度の違う音: 無効になる
        doc.place_at(src(1), Rational::integer(5), None).unwrap();
        assert!(doc.lock_notice.take().is_some_and(|m| m.contains("サンプリングレート")));
        doc.place_at(src(2), Rational::integer(10), None).unwrap();
        assert!(doc.lock_notice.take().is_some_and(|m| m.contains("16")));
        assert_eq!(
            state(&doc),
            [("ok48k24.wav".to_string(), false), ("rate44k24.wav".to_string(), true), ("depth48k16.wav".to_string(), true), ("rate44k24.wav".to_string(), false)]
        );
        // 取り消すと、無効にしたのも置いたのも一緒に戻る
        assert!(doc.undo());
        assert_eq!(state(&doc).len(), 3);
        assert!(doc.redo());
        // 条件に合わないクリップは有効にできない
        let bad = doc.seq().tracks.iter().flat_map(|t| t.clips.iter()).find(|c| c.disabled).unwrap().id.clone();
        assert!(doc.apply(Command::SetClipDisabled { timeline_id: sid.clone(), clip_ids: vec![bad.clone()], disabled: false }).is_err());
        // 音を変える操作は断る (0 dB に戻すのはできる)
        let good = doc.seq().tracks.iter().flat_map(|t| t.clips.iter()).find(|c| !c.disabled && c.start == Rational::ZERO && matches!(c.source, ClipSource::Media { .. })).unwrap().id.clone();
        assert!(doc.apply(Command::SetClipGain { timeline_id: sid.clone(), clip_id: good.clone(), gain_db: -3.0 }).is_err());
        assert!(doc.apply(Command::SetClipGain { timeline_id: sid.clone(), clip_id: good.clone(), gain_db: 0.0 }).is_ok());
        let fade = lemonteavideo_core::Transition { kind: TransitionKind::ConstantPower, duration: Rational::new(1, 2) };
        assert!(doc.apply(Command::SetClipTransition { timeline_id: sid.clone(), clip_id: good.clone(), edge: TransitionEdge::In, audio: true, transition: Some(fade) }).is_err());
        // 前から置いてある合わない音を切っても、残りは無効にしない (前からのデータのまま)
        let legacy = doc.seq().tracks.iter().flat_map(|t| t.clips.iter()).find(|c| c.start == Rational::integer(20) && matches!(c.source, ClipSource::Media { .. })).unwrap().id.clone();
        doc.apply(Command::SplitClip { timeline_id: sid.clone(), clip_id: legacy, at: Rational::new(41, 2) }).unwrap();
        assert_eq!(state(&doc).iter().filter(|(n, d)| n == "rate44k24.wav" && !d).count(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// ほかに音のないビットパーフェクトのタイムラインに、レートだけが違う音声を初めて置いたら、レートを合わせるか聞く。
    /// 合わせるとレートが変わってクリップが有効になり、1 回の取り消しで戻る。合わせないと無効のままで、同じレートは聞き直さない
    #[test]
    fn placing_other_rate_first_asks_to_match() {
        if !lemonteavideo_media::builder::find_ffmpeg().exists() {
            eprintln!("ffmpeg がないので飛ばす");
            return;
        }
        let dir = std::env::temp_dir().join(format!("ltv-bp-ask-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (ok, rate, lossy) = (dir.join("ok48k24.wav"), dir.join("rate44k24.wav"), dir.join("lossy44k.mp3"));
        write_wav(&ok, 24, 48000, 2, 48000);
        write_wav(&rate, 24, 44100, 2, 44100);
        let made = std::process::Command::new(lemonteavideo_media::builder::find_ffmpeg())
            .args(["-hide_banner", "-loglevel", "error", "-y", "-i"])
            .arg(&rate)
            .args(["-c:a", "libmp3lame"])
            .arg(&lossy)
            .status()
            .is_ok_and(|s| s.success());
        let files = if made { vec![ok.clone(), rate.clone(), lossy.clone()] } else { vec![ok.clone(), rate.clone()] };
        let mut doc = Doc::new_empty();
        let ids = doc.import(&files).unwrap();
        let src = |i: usize| ClipSource::Media { media_id: ids[i].clone(), stream_index: None };
        let sid = doc.seq_id.clone();
        let mut st = doc.seq().settings.clone();
        st.audio_processing = lemonteavideo_core::AudioProcessing::BitPerfect;
        st.sample_rate = 48000;
        doc.apply(Command::SetTimelineSettings { timeline_id: sid.clone(), settings: st, adjust: None }).unwrap();
        let disabled = |doc: &Doc| -> Vec<bool> { doc.seq().tracks.iter().filter(|t| t.kind == TrackKind::Audio).flat_map(|t| t.clips.iter()).map(|c| c.disabled).collect() };
        // 圧縮の音声はレートを合わせても使えないので聞かない
        if made {
            doc.place_at(src(2), Rational::integer(30), None).unwrap();
            assert!(doc.bp_audio_ask.is_none());
            assert!(doc.lock_notice.take().is_some());
            assert!(doc.undo());
        }
        // 動画の音声は PCM でも数えない: 置いても聞かず、置いたあとでも音声ファイルは「初めて」として聞く。
        // 合わせると、新しいレートに合わなくなるほかの音声 (ここでは 48000 Hz の動画の音声) を無効にする (1 回の取り消しで戻る)
        let video = dir.join("video48k.mkv");
        let made_video = std::process::Command::new(lemonteavideo_media::builder::find_ffmpeg())
            .args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i", "testsrc=size=320x240:rate=30:duration=1", "-f", "lavfi", "-i", "sine=sample_rate=48000:duration=1"])
            .args(["-c:v", "ffv1", "-c:a", "pcm_s24le", "-ac", "2", "-shortest"])
            .arg(&video)
            .status()
            .is_ok_and(|s| s.success());
        assert!(made_video, "見本の動画を作れない");
        let vid = doc.import(&[video.clone()]).unwrap()[0].clone();
        doc.place_at(ClipSource::Media { media_id: vid, stream_index: None }, Rational::integer(40), None).unwrap();
        assert!(doc.bp_audio_ask.is_none(), "動画の音声で聞いた");
        assert_eq!(disabled(&doc), [false]);
        doc.place_at(src(1), Rational::ZERO, None).unwrap();
        let ask = doc.bp_audio_ask.clone().expect("動画があると音声ファイルで聞かなかった");
        assert_eq!((ask.rate, ask.others), (44100, 1));
        doc.answer_bp_audio(true).unwrap();
        assert_eq!(doc.seq().settings.sample_rate, 44100);
        assert!(*doc.arc == doc.editor.project, "再生の側に渡っていない");
        assert_eq!(disabled(&doc), [false, true], "合わなくなった動画の音声を無効にしていない");
        assert!(doc.lock_notice.take().is_some_and(|m| m.contains("1 個")));
        assert!(doc.undo());
        assert_eq!(doc.seq().settings.sample_rate, 48000);
        assert_eq!(disabled(&doc), [true, false]);
        assert!(doc.undo());
        assert!(doc.undo());
        assert!(disabled(&doc).is_empty());
        // 48000 → 44100 のほかのレートでも聞く (96000 Hz の音声ファイル)
        let hi = dir.join("hi96k24.wav");
        write_wav(&hi, 24, 96000, 2, 9600);
        let hid = doc.import(&[hi.clone()]).unwrap()[0].clone();
        doc.place_at(ClipSource::Media { media_id: hid, stream_index: None }, Rational::ZERO, None).unwrap();
        assert_eq!(doc.bp_audio_ask.take().map(|a| (a.from, a.rate)), Some((48000, 96000)));
        assert!(doc.undo());
        // 初めて置いた、レートだけが違う音: 聞く (答えるまで無効)
        doc.place_at(src(1), Rational::ZERO, None).unwrap();
        let ask = doc.bp_audio_ask.clone().expect("聞いていない");
        assert_eq!((ask.from, ask.rate, ask.clip_ids.len()), (48000, 44100, 1));
        assert_eq!(disabled(&doc), [true]);
        // 合わせる: レートが変わって有効になる。1 回の取り消しで両方戻る
        doc.answer_bp_audio(true).unwrap();
        assert_eq!(doc.seq().settings.sample_rate, 44100);
        assert_eq!(disabled(&doc), [false]);
        assert!(doc.undo());
        assert_eq!(doc.seq().settings.sample_rate, 48000);
        assert_eq!(disabled(&doc), [true]);
        assert!(doc.undo());
        assert!(disabled(&doc).is_empty());
        // 合わせない: 無効のまま。同じレートの音を置き直しても聞かない
        doc.place_at(src(1), Rational::ZERO, None).unwrap();
        assert!(doc.bp_audio_ask.is_some());
        doc.answer_bp_audio(false).unwrap();
        assert!(doc.lock_notice.take().is_some_and(|m| m.contains("44100")));
        assert_eq!(doc.seq().settings.sample_rate, 48000);
        doc.place_at(src(1), Rational::integer(5), None).unwrap();
        assert!(doc.bp_audio_ask.is_none());
        assert_eq!(disabled(&doc), [true, true]);
        // ほかに合う音があれば聞かない (別のタイムラインの状態を作り直す代わりに、合う音を先に置く)
        assert!(doc.undo());
        assert!(doc.undo());
        doc.bp_audio_declined.clear();
        doc.place_at(src(0), Rational::integer(10), None).unwrap();
        doc.place_at(src(1), Rational::ZERO, None).unwrap();
        assert!(doc.bp_audio_ask.is_none());
        assert!(doc.lock_notice.take().is_some_and(|m| m.contains("サンプリングレート")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 音声ファイルを初めて置いたときは、レートが同じでも、ほかの音声とぶつかれば (深度が違う・同じ時間に鳴る) 優先するか聞く。
    /// 優先すると、一緒に使えないほかの音声だけが無効になる (1 回の取り消しで戻る)。ぶつからなければ聞かない
    #[test]
    fn placing_audio_file_first_asks_to_prioritize() {
        let ffmpeg = lemonteavideo_media::builder::find_ffmpeg();
        if !ffmpeg.exists() {
            eprintln!("ffmpeg がないので飛ばす");
            return;
        }
        let dir = std::env::temp_dir().join(format!("ltv-bp-first-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let song = dir.join("song48k24.wav");
        write_wav(&song, 24, 48000, 2, 48000);
        let video = |name: &str, codec: &str| {
            let out = dir.join(name);
            let made = std::process::Command::new(&ffmpeg)
                .args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i", "testsrc=size=320x240:rate=30:duration=1", "-f", "lavfi", "-i", "sine=sample_rate=48000:duration=1"])
                .args(["-c:v", "ffv1", "-c:a", codec, "-ac", "2", "-shortest"])
                .arg(&out)
                .status()
                .is_ok_and(|s| s.success());
            assert!(made, "見本の動画を作れない");
            out
        };
        let files = [song.clone(), video("cam24.mkv", "pcm_s24le"), video("cam16.mkv", "pcm_s16le")];
        // 見本を読み込んだ、ビットパーフェクトの 48000 Hz の空のタイムライン
        let fresh = || {
            let mut doc = Doc::new_empty();
            let src: Vec<ClipSource> = doc.import(&files).unwrap().into_iter().map(|m| ClipSource::Media { media_id: m, stream_index: None }).collect();
            let mut st = doc.seq().settings.clone();
            st.audio_processing = lemonteavideo_core::AudioProcessing::BitPerfect;
            st.sample_rate = 48000;
            let sid = doc.seq_id.clone();
            doc.apply(Command::SetTimelineSettings { timeline_id: sid, settings: st, adjust: None }).unwrap();
            (doc, src[0].clone(), src[1].clone(), src[2].clone())
        };
        // (音声ファイルのクリップが有効か, ほかの音声のクリップが有効か)
        let on = |doc: &Doc, song: &ClipSource| {
            let clips: Vec<&Clip> = doc.seq().tracks.iter().filter(|t| t.kind == TrackKind::Audio).flat_map(|t| t.clips.iter()).collect();
            let pick = |is_song: bool| clips.iter().filter(|c| (&c.source == song) == is_song).map(|c| !c.disabled).collect::<Vec<_>>();
            (pick(true), pick(false))
        };
        let ok = |doc: &Doc| lemonteavideo_render::bitperfect::check(&doc.editor.project, &doc.seq_id).is_ok();
        let zero = Rational::ZERO;

        // ほかに音がなく、レートも同じ: 何も変わらないので聞かない
        let (mut doc, a, cam24, cam16) = fresh();
        doc.place_at(a.clone(), zero, None).unwrap();
        assert!(doc.bp_audio_ask.is_none());
        assert_eq!(on(&doc, &a), (vec![true], vec![]));
        assert!(doc.undo());

        // ビット深度だけが違う: 聞く。優先すると動画の音声が無効になり、1 回の取り消しで戻る
        doc.place_at(cam16.clone(), zero, None).unwrap();
        assert!(doc.bp_audio_ask.is_none(), "動画で聞いた");
        doc.place_at(a.clone(), Rational::integer(5), None).unwrap();
        let ask = doc.bp_audio_ask.clone().expect("深度の違いで聞いていない");
        assert_eq!((ask.from, ask.rate, ask.others, ask.off.len(), ask.format.as_str()), (48000, 48000, 1, 1, "24-bit / 48000 Hz / 2ch"));
        assert_eq!(on(&doc, &a), (vec![false], vec![true]));
        assert!(doc.lock_notice.is_none(), "答える前に知らせた");
        doc.answer_bp_audio(true).unwrap();
        assert_eq!(on(&doc, &a), (vec![true], vec![false]));
        assert!(ok(&doc));
        assert!(*doc.arc == doc.editor.project, "再生の側に渡っていない");
        assert!(doc.lock_notice.take().is_some_and(|m| m.contains("1 個")));
        assert!(doc.seq().tracks.iter().filter(|t| t.kind == TrackKind::Video).all(|t| t.clips.iter().all(|c| !c.disabled)), "映像まで無効にした");
        assert!(doc.undo());
        assert_eq!(on(&doc, &a), (vec![false], vec![true]));
        assert!(doc.undo());
        assert_eq!(on(&doc, &a), (vec![], vec![true]));
        // 優先しない: 音声ファイルが無効のまま。同じ形式は聞き直さない
        doc.place_at(a.clone(), Rational::integer(5), None).unwrap();
        doc.answer_bp_audio(false).unwrap();
        assert_eq!(on(&doc, &a), (vec![false], vec![true]));
        assert!(doc.lock_notice.take().is_some_and(|m| m.contains("song48k24.wav") && m.contains("16-bit")));
        doc.place_at(a.clone(), Rational::integer(9), None).unwrap();
        assert!(doc.bp_audio_ask.is_none());
        assert!(doc.lock_notice.take().is_some());

        // 深度もレートも同じで、同じ時間に鳴る: 聞く。答えるまでどちらも有効。重ならない動画の音声は残る
        let (mut doc, a, cam24b, _) = fresh();
        doc.place_at(cam24b.clone(), zero, None).unwrap();
        doc.place_at(cam24b.clone(), Rational::integer(5), None).unwrap();
        doc.place_at(a.clone(), Rational::new(1, 2), None).unwrap();
        let ask = doc.bp_audio_ask.clone().expect("同じ形式で聞いていない");
        assert_eq!((ask.others, ask.off.len()), (1, 0));
        assert_eq!(on(&doc, &a), (vec![true], vec![true, true]));
        assert!(!ok(&doc));
        doc.answer_bp_audio(true).unwrap();
        assert_eq!(on(&doc, &a), (vec![true], vec![false, true]));
        assert!(ok(&doc));
        assert!(doc.undo());
        assert_eq!(on(&doc, &a), (vec![true], vec![true, true]));
        assert!(doc.undo());
        // 優先しない: どちらも残る
        doc.place_at(a.clone(), Rational::new(1, 2), None).unwrap();
        doc.lock_notice = None;
        doc.answer_bp_audio(false).unwrap();
        assert_eq!(on(&doc, &a), (vec![true], vec![true, true]));
        assert!(doc.lock_notice.is_none());

        // 同じ形式で重ならない・重なる相手のトラックがミュート: 聞かない
        let (mut doc, a, cam, _) = fresh();
        doc.place_at(cam.clone(), zero, None).unwrap();
        doc.place_at(a.clone(), Rational::integer(3), None).unwrap();
        assert!(doc.bp_audio_ask.is_none());
        assert!(doc.undo());
        let (sid, tid) = (doc.seq_id.clone(), doc.seq().tracks.iter().find(|t| t.kind == TrackKind::Audio && !t.clips.is_empty()).unwrap().id.clone());
        doc.apply(Command::SetTrack { timeline_id: sid, track_id: tid, name: None, muted: Some(true), gain_db: None }).unwrap();
        doc.place_at(a.clone(), zero, None).unwrap();
        assert!(doc.bp_audio_ask.is_none());
        assert_eq!(on(&doc, &a), (vec![true], vec![true]));

        // 動画と一緒に置く: どちらが先でも同じように聞く (答えるまでは動画の音声が残る)
        for order in [[cam16.clone(), a.clone()], [a.clone(), cam16.clone()]] {
            let (mut doc, a, ..) = fresh();
            doc.place_many_at(order.to_vec(), zero, None).unwrap();
            let ask = doc.bp_audio_ask.clone().expect("一緒に置くと聞いていない");
            assert_eq!((ask.others, ask.off.len()), (1, 1));
            assert_eq!(on(&doc, &a), (vec![false], vec![true]));
            doc.answer_bp_audio(true).unwrap();
            assert_eq!(on(&doc, &a), (vec![true], vec![false]));
            assert!(ok(&doc));
        }

        // グループ (マルチカメラも同じ) の音声と同じ時間に鳴る: 聞く。優先するとグループの音声のクリップが無効になる
        let (mut doc, a, ..) = fresh();
        let main = doc.seq_id.clone();
        doc.new_sequence().unwrap();
        doc.place_at(cam24.clone(), zero, None).unwrap();
        let inner = doc.seq_id.clone();
        doc.seq_id = main;
        doc.place_at(ClipSource::Sequence { timeline_id: inner, angle_id: None, audio_mode: Default::default() }, zero, None).unwrap();
        assert_eq!(on(&doc, &a), (vec![], vec![true]), "グループの音声のクリップができていない");
        doc.place_at(a.clone(), zero, None).unwrap();
        assert_eq!(doc.bp_audio_ask.as_ref().map(|q| q.others), Some(1));
        doc.answer_bp_audio(true).unwrap();
        assert_eq!(on(&doc, &a), (vec![true], vec![false]));
        assert!(ok(&doc));

        // 音声ファイルのあとに置いた、同じ形式の動画の音声: 同じ時間に鳴るものだけ聞かずに無効にする (置いた操作と一緒に戻る)
        let (mut doc, a, cam, _) = fresh();
        doc.place_at(a.clone(), zero, None).unwrap();
        doc.place_at(cam.clone(), Rational::new(1, 2), None).unwrap();
        assert!(doc.bp_audio_ask.is_none());
        assert_eq!(on(&doc, &a), (vec![true], vec![false]));
        assert!(doc.lock_notice.take().is_some_and(|m| m.contains("cam24.mkv") && m.contains("同じ時間")));
        assert!(doc.seq().tracks.iter().filter(|t| t.kind == TrackKind::Video).all(|t| t.clips.iter().all(|c| !c.disabled)), "映像まで無効にした");
        assert!(ok(&doc));
        doc.place_at(cam.clone(), Rational::integer(5), None).unwrap();
        assert!(doc.lock_notice.is_none());
        assert_eq!(on(&doc, &a).1.iter().filter(|x| **x).count(), 1);
        assert!(ok(&doc));
        // 手で有効に戻した音声は、切っても無効にしない
        let (sid, id) = (doc.seq_id.clone(), doc.seq().tracks.iter().flat_map(|t| t.clips.iter()).find(|c| c.disabled).unwrap().id.clone());
        doc.apply(Command::SetClipDisabled { timeline_id: sid.clone(), clip_ids: vec![id.clone()], disabled: false }).unwrap();
        doc.apply(Command::SplitClip { timeline_id: sid, clip_id: id, at: Rational::new(3, 4) }).unwrap();
        assert_eq!(on(&doc, &a), (vec![true], vec![true, true, true]));
        assert!(doc.undo() && doc.undo() && doc.undo() && doc.undo());
        assert_eq!(on(&doc, &a), (vec![true], vec![]));
        // あとから置いたグループ: 中の音が鳴るときだけ無効にする
        let main = doc.seq_id.clone();
        for inner_off in [false, true] {
            doc.new_sequence().unwrap();
            doc.place_at(cam.clone(), zero, None).unwrap();
            let inner = doc.seq_id.clone();
            if inner_off {
                let ids = doc.seq().tracks.iter().filter(|t| t.kind == TrackKind::Audio).flat_map(|t| t.clips.iter()).map(|c| c.id.clone()).collect();
                doc.apply(Command::SetClipDisabled { timeline_id: inner.clone(), clip_ids: ids, disabled: true }).unwrap();
            }
            doc.seq_id = main.clone();
            doc.lock_notice = None;
            doc.place_at(ClipSource::Sequence { timeline_id: inner, angle_id: None, audio_mode: Default::default() }, zero, None).unwrap();
            assert_eq!(on(&doc, &a), (vec![true], vec![inner_off]));
            assert_eq!(doc.lock_notice.is_some(), !inner_off);
            assert!(ok(&doc));
            assert!(doc.undo());
        }
        // 「優先しない」と答えたタイムラインでは、あとから置いた動画の音声も残す
        let (mut doc, a, cam, _) = fresh();
        doc.place_at(cam.clone(), zero, None).unwrap();
        doc.place_at(a.clone(), zero, None).unwrap();
        doc.answer_bp_audio(false).unwrap();
        doc.place_at(cam.clone(), Rational::new(1, 2), None).unwrap();
        assert_eq!(on(&doc, &a), (vec![true], vec![true, true]));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// タイムライン設定で優先する音声ファイルを選ぶと、そのクリップが有効になり、一緒に使えないほかの音声が無効になる (1 回の取り消しで戻る)。
    /// 選んだ音声ファイルは、置いたときに聞かず、ほかの音声ファイルよりも優先する
    #[test]
    fn priority_audio_file_is_chosen_in_settings() {
        let ffmpeg = lemonteavideo_media::builder::find_ffmpeg();
        if !ffmpeg.exists() {
            eprintln!("ffmpeg がないので飛ばす");
            return;
        }
        let dir = std::env::temp_dir().join(format!("ltv-bp-prio-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (song, other, song44, cam24, cam16) = (dir.join("song.wav"), dir.join("other.wav"), dir.join("song44.wav"), dir.join("cam24.mkv"), dir.join("cam16.mkv"));
        write_wav(&song, 24, 48000, 2, 48000);
        write_wav(&other, 24, 48000, 2, 47000);
        write_wav(&song44, 24, 44100, 2, 44100);
        for (out, codec) in [(&cam24, "pcm_s24le"), (&cam16, "pcm_s16le")] {
            let made = std::process::Command::new(&ffmpeg)
                .args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i", "testsrc=size=320x240:rate=30:duration=1", "-f", "lavfi", "-i", "sine=sample_rate=48000:duration=1"])
                .args(["-c:v", "ffv1", "-c:a", codec, "-ac", "2", "-shortest"])
                .arg(out)
                .status()
                .is_ok_and(|s| s.success());
            assert!(made, "見本の動画を作れない");
        }
        let files = [song, other, song44, cam24, cam16];
        let fresh = || {
            let mut doc = Doc::new_empty();
            let ids = doc.import(&files).unwrap();
            let mut st = doc.seq().settings.clone();
            st.audio_processing = lemonteavideo_core::AudioProcessing::BitPerfect;
            st.sample_rate = 48000;
            let sid = doc.seq_id.clone();
            doc.apply(Command::SetTimelineSettings { timeline_id: sid, settings: st, adjust: None }).unwrap();
            (doc, ids)
        };
        let choose = |doc: &mut Doc, media: Option<&str>, rate: u32| {
            let settings = lemonteavideo_core::SequenceSettingsPatch { audio_priority: Some(media.map(Into::into)), sample_rate: Some(rate), ..Default::default() };
            doc.apply(Command::PatchTimelineSettings { timeline_id: doc.seq_id.clone(), settings, adjust: None })
        };
        let place = |doc: &mut Doc, media: &str, at: Rational| {
            doc.lock_notice = None;
            doc.place_at(ClipSource::Media { media_id: media.into(), stream_index: None }, at, None).unwrap();
        };
        // 音声のクリップ (名前, 有効か)。名前の順
        let state = |doc: &Doc| -> Vec<(String, bool)> {
            let mut v: Vec<(String, bool)> = doc.seq().tracks.iter().filter(|t| t.kind == TrackKind::Audio).flat_map(|t| t.clips.iter()).filter_map(|c| match &c.source {
                ClipSource::Media { media_id, .. } => Some((media_name(&doc.editor.project, media_id), !c.disabled)),
                _ => None,
            }).collect();
            v.sort();
            v
        };
        let is = |v: &[(&str, bool)]| -> Vec<(String, bool)> { v.iter().map(|(n, e)| (n.to_string(), *e)).collect() };
        let ok = |doc: &Doc| lemonteavideo_render::bitperfect::check(&doc.editor.project, &doc.seq_id).is_ok();
        let zero = Rational::ZERO;

        // 「優先しない」と答えたあとでも、設定で選ぶと優先する。1 回の取り消しで戻る
        let (mut doc, ids) = fresh();
        let [song, other, song44, cam24, cam16] = &ids[..] else { panic!("読み込めない") };
        place(&mut doc, cam16, zero);
        place(&mut doc, song, zero);
        doc.answer_bp_audio(false).unwrap();
        assert_eq!(state(&doc), is(&[("cam16.mkv", true), ("song.wav", false)]));
        assert_eq!(doc.bp_priority_conflicts(song, 48000), Ok(1));
        assert!(doc.bp_priority_conflicts(song44, 48000).is_err());
        doc.lock_notice = None;
        choose(&mut doc, Some(song), 48000).unwrap();
        assert_eq!(state(&doc), is(&[("cam16.mkv", false), ("song.wav", true)]));
        assert!(doc.lock_notice.take().is_some_and(|m| m.contains("1 個")));
        assert!(ok(&doc));
        assert!(doc.undo());
        assert_eq!(state(&doc), is(&[("cam16.mkv", true), ("song.wav", false)]));
        assert_eq!(doc.seq().settings.audio_priority, None);

        // 確認で優先すると答えると、設定にも入る
        let (mut doc, _) = fresh();
        place(&mut doc, cam16, zero);
        place(&mut doc, song, zero);
        doc.answer_bp_audio(true).unwrap();
        assert_eq!(doc.seq().settings.audio_priority.as_ref(), Some(song));
        assert_eq!(state(&doc), is(&[("cam16.mkv", false), ("song.wav", true)]));
        assert!(doc.undo());
        assert_eq!((state(&doc), doc.seq().settings.audio_priority.clone()), (is(&[("cam16.mkv", true), ("song.wav", false)]), None));

        // 置く前に選ぶ: 形式の違う音声は無効になり、選んだ音声ファイルは聞かずに置ける
        let (mut doc, _) = fresh();
        choose(&mut doc, Some(song44), 44100).unwrap();
        place(&mut doc, cam24, zero);
        assert_eq!(state(&doc), is(&[("cam24.mkv", false)]));
        place(&mut doc, song44, zero);
        assert!(doc.bp_audio_ask.is_none());
        assert_eq!(state(&doc), is(&[("cam24.mkv", false), ("song44.wav", true)]));
        assert!(ok(&doc));

        // 選んだ音声ファイルは、ほかの音声ファイルよりも優先する (前から置いてあっても、あとから置いても)
        let (mut doc, _) = fresh();
        choose(&mut doc, Some(song), 48000).unwrap();
        place(&mut doc, cam24, zero);
        place(&mut doc, other, zero);
        assert!(doc.bp_audio_ask.is_none());
        assert_eq!(state(&doc), is(&[("cam24.mkv", true), ("other.wav", true)]));
        place(&mut doc, song, zero);
        assert!(doc.bp_audio_ask.is_none());
        assert_eq!(state(&doc), is(&[("cam24.mkv", false), ("other.wav", false), ("song.wav", true)]));
        assert!(ok(&doc));
        assert!(doc.undo());
        assert_eq!(state(&doc), is(&[("cam24.mkv", true), ("other.wav", true)]));
        assert!(doc.undo() && doc.undo());
        place(&mut doc, song, zero);
        place(&mut doc, other, Rational::new(1, 2));
        place(&mut doc, other, Rational::integer(5));
        assert_eq!(state(&doc), is(&[("other.wav", false), ("other.wav", true), ("song.wav", true)]));
        assert!(ok(&doc));

        // グループの中で鳴る音の形式も調べる: 選んだ音声ファイルをまだ置いていなくても、形式が違えば無効にする。同じ形式なら重なるまで残す
        for (cam, same) in [(cam16, false), (cam24, true)] {
            let (mut doc, _) = fresh();
            let main = doc.seq_id.clone();
            doc.new_sequence().unwrap();
            place(&mut doc, cam, zero);
            let group = ClipSource::Sequence { timeline_id: std::mem::replace(&mut doc.seq_id, main), angle_id: None, audio_mode: Default::default() };
            let on = |doc: &Doc| -> Vec<bool> {
                doc.seq().tracks.iter().filter(|t| t.kind == TrackKind::Audio).flat_map(|t| t.clips.iter()).filter(|c| matches!(c.source, ClipSource::Sequence { .. })).map(|c| !c.disabled).collect()
            };
            // 前から置いてあるグループ
            doc.place_at(group.clone(), zero, None).unwrap();
            assert_eq!(doc.bp_priority_conflicts(song, 48000), Ok(usize::from(!same)));
            choose(&mut doc, Some(song), 48000).unwrap();
            assert_eq!(on(&doc), vec![same]);
            // あとから置いたグループ
            doc.place_at(group.clone(), Rational::integer(5), None).unwrap();
            assert_eq!(on(&doc), vec![same, same]);
            place(&mut doc, song, zero);
            assert_eq!(on(&doc), vec![false, same]);
            assert!(ok(&doc));
        }

        // 新しいタイムラインには引き継がない。素材を外すと自動に戻る。ない素材は選べない
        let main = doc.seq_id.clone();
        doc.new_sequence().unwrap();
        assert_eq!(doc.seq().settings.audio_priority, None);
        doc.seq_id = main;
        choose(&mut doc, Some(cam16), 48000).unwrap();
        doc.apply(Command::RemoveMedia { media_ids: vec![cam16.clone()] }).unwrap();
        assert_eq!(doc.seq().settings.audio_priority, None);
        assert!(doc.undo());
        assert_eq!(doc.seq().settings.audio_priority.as_ref(), Some(cam16));
        assert!(choose(&mut doc, Some("m999"), 48000).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod edit_fix_tests {
    use super::*;
    use lemonteavideo_core::{AudioInfo, MediaInfo, MulticamAudioMode, VideoInfo};

    fn add(d: &mut Doc, c: Command) -> Vec<String> {
        d.apply(c).unwrap().created
    }

    fn media(d: &mut Doc, secs: i64) -> String {
        let v = VideoInfo { stream_index: 0, audio_streams: vec![], codec: "h264".into(), width: 1920, height: 1080, frame_rate: Rational::integer(30), pix_fmt: "yuv420p".into(), vfr_suspected: false, alpha: None, still: false, color_space: None, scan: None, sample_aspect: None, hdr: None, vr: Default::default(), turn: Default::default(), fill: None };
        let info = MediaInfo { video_tracks: vec![], duration: Rational::integer(secs), video: Some(v), audio: vec![AudioInfo { stream_index: 1, codec: "aac".into(), channels: 2, sample_rate: 48000, title: None }] };
        add(d, Command::AddMedia { path: "a.mp4".into(), info: Some(info), proxy: None, fingerprint: None })[0].clone()
    }

    fn track(d: &mut Doc, kind: TrackKind) -> String {
        let sid = d.seq_id.clone();
        add(d, Command::AddTrack { timeline_id: sid, kind, name: "t".into() })[0].clone()
    }

    fn clip(d: &mut Doc, t: &str, m: &str, start: i64, dur: i64) -> String {
        let sid = d.seq_id.clone();
        add(d, Command::AddClip { timeline_id: sid, track_id: t.into(), source: ClipSource::Media { media_id: m.into(), stream_index: None }, start: Rational::integer(start), source_in: Rational::ZERO, duration: Rational::integer(dur), link: None })[0].clone()
    }

    fn count(d: &Doc, t: &str) -> usize {
        d.seq().track(t).unwrap().clips.len()
    }

    /// 保存したときのタブ・前のタブ・選択を、開き直したときに戻す。なくなったものは飛ばす
    #[test]
    fn view_is_restored() {
        let mut d = Doc::new_empty();
        let m = media(&mut d, 60);
        let first = d.seq_id.clone();
        d.new_sequence().unwrap();
        let second = d.seq_id.clone();
        assert_ne!(first, second);
        let v = track(&mut d, TrackKind::Video);
        let c = clip(&mut d, &v, &m, 0, 5);
        d.selected = vec![c.clone()];
        d.store_view();
        let mut p = d.editor.project.clone();
        let e = Doc::from_project(p.clone(), None, false);
        assert_eq!((e.open_seqs.clone(), e.seq_id.clone(), e.selected.clone()), (vec![first.clone(), second.clone()], second.clone(), vec![c]));
        // 前に出していたタブがなくなっていたら、最初のタイムライン
        p.sequences.retain(|s| s.id != second);
        let e = Doc::from_project(p, None, false);
        assert_eq!((e.open_seqs.clone(), e.seq_id.clone(), e.selected.len()), (vec![first.clone()], first, 0));
    }

    /// 再生位置はタイムラインごとに保存し、開き直したときに戻す。見ていないタイムラインの分も、保存を繰り返しても残る
    #[test]
    fn playheads_are_restored_for_each_timeline() {
        let dir = std::env::temp_dir().join(format!("ltv_playheads_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("p.ltvproj");
        let mut d = Doc::new_empty();
        let m = media(&mut d, 60);
        let first = d.seq_id.clone();
        let v = track(&mut d, TrackKind::Video);
        clip(&mut d, &v, &m, 0, 30);
        d.seek(12.5);
        d.new_sequence().unwrap();
        let second = d.seq_id.clone();
        // 29.97 fps でも同じフレームに戻る
        let sid = second.clone();
        let settings = SequenceSettings { frame_rate: Rational::new(30000, 1001), ..d.seq().settings.clone() };
        d.apply(Command::SetTimelineSettings { timeline_id: sid, settings, adjust: Default::default() }).unwrap();
        let v = track(&mut d, TrackKind::Video);
        clip(&mut d, &v, &m, 0, 30);
        d.seek(7.3);
        let (at2, f2) = (d.position(), d.frame_index(d.position()));
        d.new_sequence().unwrap();
        let third = d.seq_id.clone();
        d.save_as(path.clone()).unwrap();
        let reopen = || {
            let (p, r) = io::load(&path).unwrap();
            Doc::open(&path, p, r, vec![])
        };
        // 先頭にあるものは書かない
        let mut e = reopen();
        assert_eq!(e.editor.project.view.as_ref().unwrap().playheads.keys().cloned().collect::<Vec<_>>(), [first.clone(), second.clone()]);
        assert_eq!((e.seq_id.clone(), e.position(), e.editor.dirty), (third.clone(), 0.0, false));
        // ほかのタブを見ずに保存し直しても残る
        e.seek(0.0);
        e.save().unwrap();
        let mut e = reopen();
        e.switch_seq(&second);
        assert_eq!((e.position(), e.frame_index(e.position())), (at2, f2));
        // 前に出して保存したタブは、開いたときからその位置
        e.save().unwrap();
        let mut e = reopen();
        assert_eq!((e.seq_id.clone(), e.position()), (second.clone(), at2));
        e.switch_seq(&first);
        assert_eq!(e.position(), 12.5);
        // 先頭へ戻して保存したら先頭。消したタイムラインの分は書かない
        e.seek(0.0);
        e.apply(Command::DeleteTimeline { timeline_id: second.clone() }).unwrap();
        e.save().unwrap();
        let e = reopen();
        assert_eq!((e.seq_id.clone(), e.position()), (first, 0.0));
        assert!(e.editor.project.view.as_ref().unwrap().playheads.is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }

    /// アウト点は今見えているフレームまで (境目は次のフレームの頭)。末尾を越えない
    #[test]
    fn mark_out_includes_the_shown_frame() {
        let mut d = Doc::new_empty();
        let m = media(&mut d, 60);
        let v = track(&mut d, TrackKind::Video);
        clip(&mut d, &v, &m, 0, 10);
        let f = d.frame_dur();
        d.seek(4.0);
        d.in_point = Some(d.position());
        d.mark_out();
        assert!((d.out_point.unwrap() - (4.0 + f)).abs() < 1e-6, "同じ所の I と O は 1 フレーム");
        assert!((d.out_frame().unwrap() - 4.0).abs() < 1e-6);
        // 最後のフレームなら末尾まで
        let last = d.last_frame_before(d.duration());
        assert!((last - (10.0 - f)).abs() < 1e-6);
        d.seek(last);
        d.mark_out();
        assert!((d.out_point.unwrap() - 10.0).abs() < 1e-6);
        // 末尾の境目 (End キー) でも末尾まで
        d.seek(d.duration());
        d.mark_out();
        assert!((d.out_point.unwrap() - 10.0).abs() < 1e-6);
    }

    #[test]
    fn split_skips_locked_tracks() {
        let mut d = Doc::new_empty();
        let m = media(&mut d, 60);
        let (v, a) = (track(&mut d, TrackKind::Video), track(&mut d, TrackKind::Audio));
        clip(&mut d, &v, &m, 0, 10);
        clip(&mut d, &a, &m, 0, 10);
        d.editor.project.sequence_mut(&d.seq_id.clone()).unwrap().tracks.iter_mut().find(|t| t.id == a).unwrap().locked = true;
        d.selected.clear();
        d.seek(4.0);
        assert_eq!(d.split_at_playhead(), Ok(1));
        assert_eq!(d.split_all_at(Rational::integer(6)), Ok(1));
        assert_eq!((count(&d, &v), count(&d, &a)), (3, 1));
        d.editor.project.sequence_mut(&d.seq_id.clone()).unwrap().tracks.iter_mut().find(|t| t.id == v).unwrap().locked = true;
        assert!(d.split_at_playhead().is_err() || count(&d, &v) == 3);
        d.seek(5.0);
        assert!(d.split_at_playhead().unwrap_err().contains("ロック"));
    }

    #[test]
    fn freeze_clip_can_grow() {
        let mut d = Doc::new_empty();
        let m = media(&mut d, 5);
        let v = track(&mut d, TrackKind::Video);
        let c = clip(&mut d, &v, &m, 0, 5);
        d.seek(2.0);
        let f = d.freeze_frame(&c, lemonteavideo_core::command::FreezePlacement::Above).unwrap();
        let end = d.seq().find_clip(&f).map(|(t, i)| d.seq().tracks[t].clips[i].end()).unwrap();
        // 末尾は限りなし、頭は 0 まで伸ばせる
        let p = d.trim_plan(&f, false).unwrap();
        assert!(p.grow.is_none_or(|g| g > end), "{:?}", p.grow);
        assert_eq!(d.trim_plan(&f, true).unwrap().grow, Some(Rational::ZERO));
    }

    #[test]
    fn paste_lands_on_playhead() {
        let mut d = Doc::new_empty();
        let m = media(&mut d, 600);
        let v = track(&mut d, TrackKind::Video);
        let c = clip(&mut d, &v, &m, 0, 1);
        d.selected = vec![c];
        d.copy_selected();
        for f in [61i64, 62, 64, 100, 101] {
            let t = Rational::from_frames(f * 10, d.fps());
            d.seek(t.as_f64());
            d.paste().unwrap();
            let id = d.selected[0].clone();
            let (ti, ci) = d.seq().find_clip(&id).unwrap();
            assert_eq!(d.seq().tracks[ti].clips[ci].start, t);
        }
    }

    /// マルチカメラ (2 アングル) を 1 本と、その上に重ねたふつうのグループ
    fn multicam(d: &mut Doc) -> String {
        let (a, b) = (media(d, 20), media(d, 20));
        let angle = |m: &str| lemonteavideo_core::command::NewAngle { media_id: m.into(), name: Some(m.into()), offset: Rational::ZERO, vr: None };
        add(d, Command::CreateMulticam { name: "mc".into(), settings: None, angles: vec![angle(&a), angle(&b)] })[0].clone()
    }

    #[test]
    fn expanding_multicam_audio_silences_the_original() {
        let mut d = Doc::new_empty();
        let mc = multicam(&mut d);
        let sid = add(&mut d, Command::CreateMulticamTimeline { name: "e".into(), multicam_id: mc.clone(), audio_mode: MulticamAudioMode::Mixed })[0].clone();
        d.switch_seq(&sid);
        assert!(d.expand_multicam_audio(&mc).unwrap() >= 1);
        let modes: Vec<_> = d.seq().tracks.iter().flat_map(|t| t.clips.iter()).filter_map(|c| match &c.source { ClipSource::Sequence { audio_mode, .. } => Some(audio_mode.clone()), _ => None }).collect();
        assert!(modes.len() == 2 && modes.iter().all(|m| *m == MulticamAudioMode::None), "{modes:?}");
    }

    /// 押した時刻の所で切り替わる。再生を始めた所より前には、カットを入れない
    #[test]
    fn angles_switch_where_the_key_was_pressed() {
        let mut d = Doc::new_empty();
        let mc = multicam(&mut d);
        let sid = add(&mut d, Command::CreateMulticamTimeline { name: "e".into(), multicam_id: mc, audio_mode: MulticamAudioMode::Mixed })[0].clone();
        d.switch_seq(&sid);
        let cuts = |d: &Doc| d.seq().tracks.iter().find(|t| t.kind == TrackKind::Video).unwrap().clips.iter().map(|c| c.start.as_f64()).collect::<Vec<_>>();
        let play = |d: &mut Doc, from: f64, secs: f64| {
            (d.audio, d.playing) = (None, true);
            d.wall = Some((Instant::now() - std::time::Duration::from_secs_f64(secs), from));
        };
        play(&mut d, 1.0, 4.0);
        d.back_by(0.5, |d| d.switch_angle(1)).unwrap();
        let c = cuts(&d);
        assert!(c.len() == 2 && (c[1] - 4.5).abs() < 0.1, "{c:?}");
        assert!((d.position() - 5.0).abs() < 0.2);
        // 始めてすぐに押した
        play(&mut d, 7.0, 0.01);
        d.back_by(0.03, |d| d.switch_angle(0)).unwrap();
        assert_eq!(cuts(&d)[2], 7.0);
        // 終わりまで再生して自動で止まった: 止まる前に押したものは、そのときの所で。すぐあとのものでは、最後のカットから後ろを替えない
        let end = d.play_end();
        play(&mut d, end - 1.0, 1.5);
        d.tick();
        assert!(!d.playing && d.ended.is_some());
        let at = |ago: f64| Some((lemonteavideo_media::clock::ticks() - (ago * 1e7) as i64, end));
        d.ended = at(0.1);
        d.back_by(0.5, |d| d.switch_angle(1)).unwrap();
        let c = cuts(&d);
        assert!(c.len() == 4 && (c[3] - (end - 0.4)).abs() < 0.1, "{c:?} {end}");
        d.ended = at(0.1);
        assert!(d.switch_angle(0).is_err() && cuts(&d) == c);
        // しばらくしてからなら、いつもどおり（カットを入れずに、そのクリップを替える）
        d.ended = at(1.0);
        assert!(d.switch_angle(0).is_ok() && cuts(&d) == c);
        // 止まっていれば、時刻は関係ない
        d.playing = false;
        d.seek(9.0);
        d.back_by(0.5, |d| d.add_marker()).unwrap();
        assert_eq!(d.seq().markers[0].time.as_f64(), 9.0);
    }

    #[test]
    fn angle_keys_ignore_plain_groups_above() {
        let mut d = Doc::new_empty();
        let mc = multicam(&mut d);
        let sid = add(&mut d, Command::CreateMulticamTimeline { name: "e".into(), multicam_id: mc, audio_mode: MulticamAudioMode::Mixed })[0].clone();
        d.switch_seq(&sid);
        let m = media(&mut d, 20);
        let v2 = track(&mut d, TrackKind::Video);
        let c = clip(&mut d, &v2, &m, 0, 10);
        add(&mut d, Command::GroupClips { timeline_id: sid, clip_ids: vec![c], name: "g".into() });
        d.selected_track = None;
        d.seek(3.0);
        d.switch_angle(1).unwrap();
        let angle_of = |t: usize| match &d.seq().tracks.iter().filter(|t| t.kind == TrackKind::Video).nth(t).unwrap().clips[0].source { ClipSource::Sequence { angle_id, .. } => angle_id.clone(), _ => panic!() };
        assert_eq!(angle_of(1), None, "上のグループは変わらない");
        let second = d.editor.project.sequence(match &d.seq().tracks[0].clips[0].source { ClipSource::Sequence { timeline_id, .. } => timeline_id, _ => panic!() }).unwrap().angles()[1].id.clone();
        assert_eq!(angle_of(0), Some(second));
    }
}
