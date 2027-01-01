//! lemonteavideo（動画編集）: タイムライン編集の GUI。
//!
//! 使い方: lemonteavideo [project.ltvproj]
//! 画面: 左 = 素材 / 中央 = プレビュー / 右 = インスペクター / 下 = タイムライン
//! キー: Space 再生/停止、←→ 1 フレーム (Shift で 1 秒)、Home/End、S 分割、Delete 削除、M マーカー、
//!       I/O イン・アウト、1〜9 アングル切り替え、Ctrl+T 文字、Ctrl+Z/Y、Ctrl+S 保存、Ctrl+E 書き出し

#![windows_subsystem = "windows"]

#[macro_use]
extern crate lemonteavideo_i18n;

mod ai_link;
mod animation_ui;
mod own_tr;
mod draw;
mod update_check;
mod aspect;
mod autosave;
mod temp_clean;
mod bitperfect_ui;
mod chapters_ui;
mod marker_ui;
mod silence_ui;
mod color_ui;
mod dialog_win;
mod edit_widgets;
mod effects_ui;
mod key_ui;
mod keyframe_ui;
mod export_dest;
mod export_queue;
mod export_ui;
mod queue_app;
mod file_check;
mod fps_ui;
mod fx_ui;
mod import_ui;
mod font_picker;
use lemonteavideo_core::edition;
use lemonteavideo_ui::{icons, install_ui_font, launch_sibling};
mod prefs;
mod prefs_search;
mod preview_size;
mod cache;
mod inspector;
mod labels;
mod loudness_ui;
mod launcher;
mod length_ui;
mod layout;
mod media_ui;
mod midi_ui;
mod multicam_adjust;
mod multicam_ui;
mod html_ui;
mod package_ui;
mod relink_ui;
mod song_ui;
mod pan_ui;
mod proxy_ui;
mod source_ui;
mod speed_ui;
mod stabilize_ui;
mod vr_ui;
mod session_end;
mod shortcuts;
mod state;
mod timeline_ui;
mod transcript_ui;
mod meter_ui;
mod transform_ui;
mod turn_ui;
mod grade_ui;
mod scopes_ui;
mod plugin_trust_ui;
mod plugin_ui;
mod vr_space;
mod thumbs;
mod waves;

use eframe::egui::{self, Color32, RichText};
use lemonteavideo_ui::theme::Pal;
use state::Doc;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;

const MEDIA_EXT: &[&str] = &["mov", "mp4", "mkv", "webm", "avi", "mxf", "m4v", "ts", "png", "jpg", "jpeg", "bmp", "webp", "tif", "tiff", "avif", "heic", "heif", "jxl", "exr", "hdr", "svg", "wav", "mp3", "flac", "m4a", "aac", "ogg", "opus"];

/// 素材として選べる拡張子（素材の読み込みのプラグイン (LTV) が読むものも）
fn media_extensions() -> Vec<String> {
    let mut exts: Vec<String> = MEDIA_EXT.iter().map(|s| s.to_string()).collect();
    exts.extend(lemonteavideo_plugin::import::all_extensions().into_iter().filter(|e| !MEDIA_EXT.contains(&e.as_str())));
    exts
}

/// 自己テスト: `lemonteavideo <proj> --autotest <out.png> [--at 秒]`
/// 再生 → 分割 → 文字追加 → スクリーンショット → 終了
struct AutoTest {
    out: PathBuf,
    at: f64,
    start: Option<Instant>,
    stage: u32,
    done: Arc<std::sync::atomic::AtomicBool>,
    frames: u64,
    /// 再生中のアングル切り替えを済ませたか
    live_switched: bool,
    /// 文字起こしも試す（`--autotest-transcribe`）
    transcribe: bool,
    /// 編集機能の確認（`--autotest-features --import <動画>`）
    features: Option<PathBuf>,
    /// 手ブレ補正の確認: この素材を置いて補正し、解析の結果とインスペクターを撮る (`--autotest-stabilize 素材`)
    stabilize: Option<PathBuf>,
    /// ラウドネスを揃える確認: 素材を順に並べ (`--autotest-loudness 素材...`)、音声トラックのクリップ全部に設定し、
    /// 測り終えたらインスペクターを撮る
    loudness: Option<Vec<PathBuf>>,
    /// マルチカメラの調整・音声の展開・プロキシ OFF の確認（`--autotest-adjust`）
    adjust: bool,
    /// 区間ごとのマルチカメラ音声の確認（`--autotest-audio-angle`）
    audio_angle: bool,
    /// 映像で合わせる・途中からの同期位置の確認（`--autotest-video-sync`）
    video_sync: bool,
    /// アプリ内のプロキシ作成の確認（`--autotest-proxy --import <動画>`）
    proxy: bool,
    /// 素材パネルで、空いた所からのドラッグの枠で全部を選び、2 つ目の素材の右クリックの「プロキシを作成 (n)」で作る
    /// （`--autotest-proxy-menu --import <動画>...`。メニューを `<出力>_menu.png` に撮る。ほかは `--autotest-proxy` と同じ）
    proxy_menu: bool,
    /// プレビュー上の位置・サイズの枠の確認（`--autotest-transform`）
    transform: bool,
    /// プレビューのドットバイドットの確認（`--autotest-dots`。真ん中をつかんで引き、絵の動いた分を書く）
    dots: bool,
    /// アニメーションの作画の画面の確認（`--autotest-animation`。自作のトランジションは `--autotest-own-transition`、文字の出し方は `--autotest-own-text`。`draw::auto` の台本。
    /// 途中を `<出力>_<名前>.png` に撮る）
    animation: std::collections::VecDeque<draw::auto::Step>,
    /// VR のタイムラインを見回す操作の確認（`--autotest-look`。右上で切り替え、ドラッグ・ホイール・ダブルクリック）
    look: bool,
    /// 素材のフォルダの並べ替えの確認（`--autotest-folders`。運んでいる途中と、置いたあとを撮る）
    folders: bool,
    /// VR の切り出しの確認（`--autotest-vr`。見回した向きで切り出し、ドラッグで直し、1 本の録画をマルチカメラにして切り替える）
    vr: bool,
    /// VR のタイムラインの空間に、普通の動画と文字を浮かべる（`--autotest-vr-space [普通の動画]`。最初の素材を 180 度 立体の VR と決める）
    vr_space: Option<Option<PathBuf>>,
    /// 素材の解像度が基準の拡大と、タイムラインの解像度を変えたときの配置の自動調整の確認（`--autotest-scale`）。
    /// `--at` の位置の一番上の映像のクリップを選び、そのまま・縦長 (1080x1920) に変えて合わせる・合わせない の 3 枚を撮る
    /// （出力のファイル名の後ろに _1 〜 _3。_4 は合わせたあとに OFF で変えるときの設定の画面）
    scale: bool,
    /// 音声の内部処理の確認（`--autotest-bitperfect`）。ビットパーフェクトにして（保存はしない）、タイムラインの設定の画面と
    /// 書き出せない箇所の帯（_1）、書き出しの画面（_2）を撮る
    bitperfect: bool,
    /// タイムライン設定の画面の確認（`--autotest-seq-settings`。保存も適用もしない）。_1: 比率をシネマスコープ・フレームレートを
    /// 直接入力 (48) にしたところ、_2: 4K の 4:3 (比率と解像度の両方) にして、小数の NTSC のフレームレート (29.97) を入れたところ
    /// (分数を勧める表示)、_3: 勧めのとおり 30/1.001 に直したところ (タイムコードのドロップフレーム / ノンドロップ)
    seq_dialog: bool,
    /// 色拡張と色補正の確認（`--autotest-color`）。色拡張をオンにし、再生位置の映像のクリップに色補正を付けて選び、
    /// タイムライン設定の画面（_1）とインスペクター・プレビュー（_2）・色相環から下（_3）・トーンカーブと LUT のファイルのキーフレームの間（_4。
    /// 編集拡張をオンにしてキーフレームの行を開く）を撮る。色補正があるあいだオフにできないことも確かめる
    color: bool,
    /// プラグインの管理の窓・インスペクターのエフェクトの欄の確認（`--autotest-plugins`。`plugin_ui::autotest_step`。保存しない）
    plugins: bool,
    /// プラグインの信頼の確認の画面と、管理の窓の縦の大きさの確認（`--autotest-plugin-trust`。`plugin_trust_ui::autotest_step`。保存しない）
    plugin_trust: bool,
    /// 音声のクリップのパンの確認（`--autotest-pan`。`pan_ui::autotest_step`。保存しない）
    pan: bool,
    /// クリップを選んで Shift+E で無効にし、もう一度で有効に戻す (`--autotest-disable`)
    disable: bool,
    /// 外部の LTV プラグイン（アプリに同梱しないもの）の確認（`--autotest-ltv <ファイル.ltvplugin> [--autotest-ltv-params "id=値,..."]`。
    /// `plugin_ui::autotest_ltv_step`。管理の窓で選んで撮り、再生位置の映像のクリップに付けて撮る。保存しない）
    ltv: Option<(PathBuf, String)>,
    /// 映像のエフェクト・合成モード・文字のアニメーションの確認（`--autotest-effects`。`effects_ui::autotest_step`。保存しない）
    effects: bool,
    /// 歌詞を合わせる画面の確認（`--autotest-lyrics`。`transcript_ui::TranscriptUi::autotest_lyrics_step`。保存しない）
    lyrics: bool,
    /// カラーグレーディングの確認（`--autotest-grading`。保存はしない。ギャラリーは一時フォルダ）。色拡張をオンにし、再生位置の映像のクリップに
    /// 4 つのノード（主・クオリファイア・ウィンドウ・並列のウィンドウ）の補正を付けて、カラー用のレイアウトで撮る。
    /// クリップはグループのグレード「屋外」に入れる。_1: 一次・スコープ、_2: クオリファイアとキーの表示、_3: ウィンドウと分割表示・RGB の波形・色度図、_4: 色相のカーブ、_5: ギャラリー・ワイプ・バイパス
    grading: bool,
    /// クロマキーと文字のシャドウの確認（`--autotest-key`。保存はしない）。色拡張がオフのまま、再生位置の映像のクリップにクロマキーを付け
    /// （スピル除去は付けられないことも確かめる）、一番上に文字（シャドウ付き）を足す。_1: エフェクトの一覧（色補正が出ていない）と
    /// クロマキーのインスペクター・プレビュー、_2: 文字のインスペクター（シャドウ）とプレビュー
    key: bool,
    /// 編集拡張とキーフレームの確認（`--autotest-keyframes`）。編集拡張（と色拡張）をオンにし、再生位置の映像のクリップに位置・不透明度・露出の
    /// キーフレーム（補間をいろいろ）を打って、そのトラックを展開し値のグラフを出して撮る（_1: 展開した行・値のグラフ・インスペクター、
    /// _2: タイムライン設定）。オフで付けられないこと・キーフレームがあるとオフにできないことも確かめる。
    /// 最後に分割ツールで Shift を押したままそのクリップの途中にポインターを置いて、すべてのトラックにまたがる線を撮り (_3)、
    /// そのままクリックしてすべてのトラックを切り、値が分割の前後で同じことと範囲の外のキーフレームがないことを確かめて撮り (_4)、元に戻す。
    /// 続けて、位置 X の行に曲線を出して行の中でキーフレームを上へドラッグ (値が上がる。_5)、値のグラフを速度のグラフにして頭のハンドルを
    /// 上へドラッグ (ベジェになり頭の速度が上がる。_6)、値のグラフの見出しの補間の欄を開き (_9)、2 番目のキーフレームを選んだまま
    /// 「なし (段差)」を押して (その区間だけ。_10)、選ばずに「イーズイン・アウト」を押す (すべての区間。_11)。
    /// 出どころの見出し: ブラー 2 つ・反転・トランジションと、音声のクリップに同じプラグイン 2 つを付け、インスペクターの「行で見る」と同じ頼み方で
    /// 2 つ目のブラーの見出しを開いて目立たせ (_12: 値のグラフに出どころ)、見出しの並び (_13)、音声のクリップのプラグインの行とインスペクターのエフェクトの欄 (_14)。文字のクリップを足して大きさ・色・縁取り・影の濃度にキーフレームを打ち、色の値のグラフ (_7)、
    /// グラフを閉じて展開した行 (大きさと色の行に曲線) を撮る (_8)。最後に全部元に戻す
    keyframes: bool,
    /// 速度の確認（`--autotest-speed`。保存はしない）。再生位置の映像のクリップ（とリンクした音声）を 50% にして、
    /// 長さ・後ろのクリップ・素材の時刻を出し、インスペクターとタイムラインを撮る (_1)。最後に元に戻す
    clip_speed: bool,
    /// 静止画の確認（`--autotest-freeze`。保存はしない）。再生位置の映像のクリップで「このフレームで静止画を作る」の
    /// 「間に入れる」を行い、トラックの並びと素材の時刻を出して撮る (_1)。続けて「上のトラックに置く」も試し、元に戻す
    freeze: bool,
    /// `--autotest-loudness-meter`: 右のゲージをラウドネスメーターにして撮る
    loudness_meter: bool,
    /// 初めての動画で画像が拡大されるときの確認（`--autotest-match 画像 動画`）。新しいプロジェクトに画像を置き、文字を足してから
    /// 動画を読み込み、確認の画面を撮る
    match_files: Vec<PathBuf>,
    /// SVG を大きくしても粗くならないかの確認（`--autotest-svg ファイル`）。新しいプロジェクトに置き、大きさを 4 倍にして撮る
    svg: Option<PathBuf>,
    /// 素材の映像の確認画面（`--autotest-source ファイル [--source-method quality|bob|ivtc|shift|off] [--source-order tff|bff] [--source-aspect 4:3] [--source-crop 640x480] [--source-track 2]`）。
    /// `--source-track` は映像トラックの何番目を使うか（1 から。映像が何本もあるファイル）。
    /// `--source-place all|one` は映像が何本もあるファイルをすべて置くか 1 本を選ぶか、`--source-hide-top` はいちばん上の
    /// 映像トラックを隠して下のトラックも撮る（`<出力>_bottom.png`）
    /// 読み込んで置き、確認画面（比べる映像が出来てから）を撮り、選んだ設定で反映してプレビューを `_applied.png` に撮る
    source: Option<PathBuf>,
    /// 文字起こしの一覧の順番の処理（`--autotest-queue`）
    queue: bool,
    /// 文字のフォントを選ぶ画面の確認（`--autotest-fonts`）。文字を足して游明朝にし、選ぶ画面を開いて「ゴシック」で探して撮り (`_search.png`)、
    /// 検索を消してお気に入り (自己テストだけのもの。環境設定は変えない) を上に出して撮り (出力)、
    /// この PC にないフォントにして撮る (`_missing.png`。既定のフォントで描かれ、インスペクターに注意が出る)
    fonts: bool,
    /// 協力者に渡す・協力依頼者に返すの確認（`--autotest-collab`。`package_ui::autotest_step`。保存しない）
    collab: bool,
    /// HTML への書き出しの確認（`--autotest-html [画像 ..]`。`html_ui::autotest_step`。保存しない）
    html: Option<Vec<PathBuf>>,
    /// 起動時の機能の選択の表示（`--autotest-launcher`）
    launcher: bool,
    /// 複数のシーケンス・マルチカメラを開く（`--autotest-sequences`）
    sequences: bool,
    /// 素材からマルチカメラ・グループを作る（`--autotest-groups 素材1 素材2 ...`）
    groups: Vec<PathBuf>,
    /// `--autotest-groups` で、2 つ目のアングルの音声だけを 3 フレーム後ろへずらし、マルチカメラの中を開いて撮る（`--open-multicam`）
    open_multicam: bool,
    /// 音声の出力の方式の確認 (`--autotest-audio-output`。環境設定は変えない)。排他モード → 共有モードの順に開き直して
    /// 2 秒ずつ無音で再生し、時計が進むか・途切れを数え、環境設定の「音声出力」を撮る (`_exclusive.png` と、最後の共有モードは出力のファイル)。
    /// `--audio-device 名前の一部`: この実行だけ、そのデバイスに出す (排他モードを許可しているデバイスで試す用)
    audio_output: bool,
    /// 偽の MIDI のパッドで、再生しながらアングルを切り替える確認 (`--autotest-midi`。カットの入った所と、押した時の再生位置を比べる。開発用のビルドだけ)
    #[cfg(debug_assertions)]
    midi: bool,
    audio_device: Option<String>,
    /// 「プロキシOFFの時マルチカメラのタイルのプロキシ強制を緩和」を ON にする (`--mc-full`。環境設定は保存しない)
    mc_full: bool,
    /// プレビューをプロキシ OFF で始める (`--proxy-off`)
    proxy_off: bool,
    /// 通常の自己テストで、再生中のアングルの切り替えをしない (`--no-live-switch`。最初のアングルのまま撮る)
    no_live_switch: bool,
    /// 通常の自己テストで再生する秒数 (`--play 秒`。既定 2)
    play: f64,
    /// 通常の自己テストの再生の速さ (`--speed 倍`。負で巻き戻し。既定 1)
    speed: f64,
    /// 通常の自己テストで、最後のスクリーンショットまで余分に待つ秒数 (`--settle 秒`)
    settle: f64,
    /// 開いてから再生を始めるまで待つ秒数 (`--play-after 秒`。シェーダーの準備などが済んだ、ふだんの形で測るため) と、開いた時刻
    play_after: f64,
    opened: Option<Instant>,
    /// 通常の自己テストで、タイムラインの拡大率 (`--zoom 1 秒あたりの画素数`。定規の確認用)
    zoom: Option<f64>,
    /// 通常の自己テストで、最後の再生位置にある一番上の映像のクリップを選んで撮る (`--select`。インスペクターの確認用)
    select: bool,
    /// マウス・ホイールの操作 (範囲選択・当たり判定・ホイール) とアングルの切り替えの確認 (`--autotest-input`)
    input: bool,
    /// この実行だけ、タイムラインのホイールを上下の移動・Shift+ホイールを左右の移動にする (`--wheel-vertical`。環境設定は変えない)
    wheel_vertical: bool,
    /// クリップを別のクリップの上へドラッグして、位置が入れ替わるかの確認 (`--autotest-swap`。一番下の映像トラックの 1 つ目を 2 つ目の上へ)
    swap: bool,
    /// ドラッグ中の移動量の表示の確認 (`--autotest-drag-amount`。一番下の映像トラックの 1 つ目を右へ約 1.4 秒ドラッグしたまま撮り (`_move.png`)、
    /// 戻してから右の端を左へ約 0.5 秒ドラッグしたまま撮る (`_trim.png`)。離したあとの変更は元に戻す)
    drag_amount: bool,
    /// タイムラインへのドラッグの置く所の表示と、分割ツールのリンクしたクリップの表示の確認 (`--autotest-drop-preview`。保存しない)。
    /// OS からファイルをドラッグしている状態で撮る: 映像と音声の素材を埋まっている映像の行の上 (`_dp_busy.png`)、音声だけの素材を映像の行の上
    /// (`_dp_audio.png`)、映像と音声の素材をトラックの外の空き (`_dp_new.png`)。分割ツールでリンクしたクリップの上 (`_dp_razor.png`)、
    /// クリップをトラックの外へドラッグしたまま (`_dp_move.png`。離したら新しいトラックができるかを出して元に戻す)
    drop_preview: bool,
    /// 再生中のシークの反応の確認 (`--autotest-play-seek --at 秒`。再生を始めて、目盛りを押したまま 0.4 秒待って離す。
    /// 押してから再生位置が動くまで・プレビューがその位置のフレームを出すまでの時間と、その間の画面の更新の最大の間隔を出す)
    play_seek: bool,
    /// `--autotest-play-seek` と一緒に `--autotest-resize`: 再生しているあいだ窓の大きさを何度も変える (サーフェスの設定が
    /// プレビューの合成の仕事と重なっても落ちず、設定し直して描き続けるかの確認。最後に設定の失敗の回数を出す)
    resize: bool,
    /// ドラッグして離した直後の表示の確認 (`--autotest-release`。一番下の映像トラックの最後のクリップを右へ約 1.4 秒動かして離し、
    /// 離したフレーム (`_move0.png`) と次のフレーム (`_move1.png`) でクリップが新しい位置に描かれ、元の位置に描かれていないかを確かめる。
    /// 戻してから右の端を左へ約 0.5 秒トリムして同じく (`_trim0.png` / `_trim1.png`)。離したあとの変更は元に戻す)
    release: bool,
    /// リンクした映像と音声の端を掴んでいる間、両方がそろって動くかの確認 (`--autotest-linked-trim`。映像と音声のある素材をタイムラインの最後に置き、
    /// 映像の頭を右へ 1 秒トリムして離す → 頭を左へ 3 秒 (素材の頭を越える) 掴んだまま撮る (`_head.png`。素材の頭で両方止まる) → 離して 1 回の元に戻すで
    /// 両方戻るか → 末尾を左へ 1 秒掴んだまま撮る (`_tail.png`)。描いた枠の端が映像と音声でそろっているかを毎回確かめる。最後に全部元に戻す)
    linked_trim: bool,
    /// 複数選んだクリップの長さをまとめて変える操作の確認 (`--autotest-group-trim`。映像と音声のある素材をタイムラインの最後に 3 組置いて 4 秒ずつにし、全部選んで、
    /// どれか 1 つの端を掴んだまま撮る: 末尾を縮める (`_tail.png`)・頭を縮める (`_head.png`)・隣で全部止まる (`_stop.png`)・3 組を付けて最後だけ伸ばす
    /// (はじめから動けない 2 組は置いていく。`_left.png`)・隣を削って伸ばす設定で境目を動かす (`_roll.png`・`_roll_head.png`)。描いた枠の両端、離したあとの位置、1 回の元に戻すで戻るかを毎回確かめる。最後に全部元に戻す。保存はしない)
    group_trim: bool,
    /// 「長さを指定」の画面の確認 (`--autotest-length`。接した映像のクリップが 4 つ以上並ぶトラックの、頭の 3 つを選んで Ctrl+R で開き (`_open.png`)、
    /// 2 秒と打って (`_typed.png`) Enter で決める。長さ・次のクリップの位置・1 回の「元に戻す」を確かめ、1 つだけ選んだインスペクターと
    /// 右クリックのメニューも撮る (`_menu.png`)。最後に、速度を変えて 2 秒にする (`_speed.png`。素材の範囲は同じまま))
    length: bool,
    /// 見つからない素材の場所を直す画面の確認 (`--autotest-relink <探すフォルダ>`。素材が見つからないプロジェクトで使う。開いたときに出る窓 (`_open.png`)・素材を全部選んだ右クリック (`_menu.png`)・
    /// ファイルのメニュー (`_file.png`)・フォルダから探した一覧 (`_list.png`) を撮り、まとめて直してプレビューを撮る (`_after.png`)。1 回の「元に戻す」で戻るのを
    /// 確かめて、最後に、中身の違うファイルを指定したときの窓を撮る (`_ask.png`)。保存はしない)
    relink: Option<PathBuf>,
    /// リンクしたクリップのずれの数字の確認 (`--autotest-link-offset`。映像と音声のある素材をタイムラインの最後に置き、音声だけ 5 フレーム後ろへ動かして撮る (`_frames.png`)
    /// → 編集拡張をオンにして ◆ / ◇ と重ならないか (`_ext.png`) → さらに 2.5 秒後ろへ (`_sec.png`) → 音声を右クリックして直す項目 (`_menu.png`)
    /// → 位置をそろえて数字が消えるか (`_aligned.png`)。最後に全部元に戻す。保存はしない)
    link_offset: bool,
    /// サンプル単位までの拡大の確認 (`--autotest-sample-zoom`。音声のある素材をタイムラインの最後に置き、音声をサンプル単位で動かす設定を
    /// この実行の中だけオンにして、Ctrl+ホイールと同じ拡大で上限 (1 サンプル 10 画素) まで拡大して撮る (`_samples.png`。目盛りと実サンプルの波形)
    /// → 1 サンプル 1 画素 (`_minmax.png`) → 1 秒 1500 画素 (`_detail.png`。実サンプルの最小〜最大) → マルチカメラの音声クリップを上限まで (`_multicam.png`) → 素材 1 つのグループを作って置き 1 サンプル 1 画素 (`_group.png`。どちらもミキサーで合成した波形) → 設定をオフにして上限まで戻るか (`_off.png`)。
    /// 描画にかかった時間も出す。最後に置いた素材・作ったグループを元に戻す。設定もプロジェクトも保存しない)
    sample_zoom: bool,
    /// タイムラインの映像のクリップのサムネイルの確認 (`--autotest-thumbs`。環境設定にかかわらずこの実行だけ表示し、全体を表示して出来るのを待って撮り、
    /// 一番下の映像トラックの 2 つ目のクリップのあたりを 1 秒 120 画素に拡大して撮る (`_zoom.png`)。
    /// 頭の時刻に素材のないアングルでマルチカメラ全体を 1 本のクリップとして最後に置いて撮り (`_multicam.png`)、元に戻す。保存はしない)
    thumbs: bool,
    /// リンクした映像と音声の片方をクリックして、インスペクターにそのクリップの設定が出るかの確認 (`--autotest-link-click`。
    /// プロジェクトの映像と音声のある素材をタイムラインの最後に置き、音声 → 映像の順にクリックして撮る)
    link_click: bool,
    /// クリップのコピー・貼り付け (別のタイムラインがあればそこへ) と、素材パネルでの Delete の確認 (`--autotest-paste`)
    paste: bool,
    /// 音声のクロスフェード (コンスタントパワー) の区間を再生して、音の途切れを数える (`--autotest-crossfade 秒`。その時刻から始まる音声クリップの頭に付ける)
    crossfade: Option<f64>,
    /// トランジションの操作の確認 (`--autotest-transition`。切れ目の「+」で追加、端のドラッグで長さ、Delete で削除)
    transition: bool,
    /// エフェクトの一覧とガラスが割れるトランジション (`--autotest-fx`。切れ目にガラスを置き、クリップの端の「+」でフェードアウトを足し、
    /// 種類の置き換えを確かめて、割れている途中のプレビューとエフェクトの一覧を撮る)
    fx: bool,
    /// エフェクトの一覧からタイムラインへのドラッグ&ドロップの確認 (`--autotest-fx-drop`。一覧の「クロスディゾルブ」を一番上の映像トラックの
    /// 切れ目の後ろのクリップの前半へ、「ラウドネスを揃える」を音声のクリップへドラッグして離し、置かれたかを撮って (`_transition.png` /
    /// `_effect.png`)、元に戻すで消えるかを確かめる)
    fx_drop: bool,
    /// エフェクトの一覧の「インターレース解除」のドロップの確認 (`--autotest-deint-drop`。再生位置に文字のクリップを足し、
    /// 文字のクリップの上へドラッグして止めたまま撮り (`_deint_refuse.png`)、離して画面が開かないことを見て、映像のクリップの上で
    /// 止めたまま撮り (`_deint_hover.png`)、離して素材の映像の設定の画面が開くか (`_deint_opened.png` と画面の窓) を確かめる)
    deint_drop: bool,
    /// ファイルの直接ドロップが素材パネルからのドラッグと同じになるかの確認 (`--autotest-file-drop`。プロジェクトの映像の素材を、
    /// 一番下の映像トラックの先端 (開始点の 6 画素右) とトラックの見出しの上へ、素材パネルからドラッグして止めたまま撮り (`_media_head.png` など)
    /// 離して置かれた所を見て元に戻し、同じ素材のファイルを OS からドラッグしている状態 (RawInput の hovered_files) を作って同じ所で撮り
    /// (`_file_head.png` など)、落として (dropped_files) 置かれた所を見て元に戻す。置くクリップの枠と置かれた所が同じかを比べる)
    file_drop: bool,
    /// 素材パネルからのドラッグの選択と、複数の素材をまとめて置くことの確認 (`--autotest-media-drag`。素材 A を選んだまま別の素材 B を
    /// タイムラインへドラッグして止めて撮り (`_single_drag.png`。選択の表示が B に移っているか)、離して置いたあと元に戻す。
    /// 続けて 3 つを C・A・B の順に選んで B をドラッグして撮り (`_multi_drag.png`)、離して一覧の順に並んだかを見て撮り (`_multi_placed.png`)、
    /// 1 回の「元に戻す」で全部消えるかを確かめる)
    media_drag: bool,
    /// `--autotest-file-drop`: OS からドラッグしているファイルの位置 (OS のポインターの代わり) と、入れるファイル (true なら次のフレームで落とす)
    file_pos: Option<egui::Pos2>,
    file_inject: Option<(Vec<PathBuf>, bool)>,
    /// 止めたまま `--at` の位置のプレビューが出来たら撮る (`--autotest-still`。GPU と CPU の合成の見比べ用。`--cpu-compose` で CPU)
    still: bool,
    /// `--autotest-still` で撮ったあと、`--at` から 2 秒を書き出す (`--autotest-export 出力`。書き出しの画面の今の設定で)
    export_to: Option<PathBuf>,
    /// 入力の台本: (台本の開始からの秒, 入れるイベント, その間の修飾キー)
    script: std::collections::VecDeque<(f64, Vec<egui::Event>, egui::Modifiers)>,
    script_t0: Option<Instant>,
    /// 台本の最後の時刻
    script_end: f64,
    mods: egui::Modifiers,
    /// 段階の間で覚えておく値
    memo: Vec<f64>,
    names: Vec<String>,
}

impl AutoTest {
    /// 台本を始める (前の台本は捨てる)
    fn play(&mut self, steps: Vec<(f64, Vec<egui::Event>, egui::Modifiers)>) {
        self.script_end = steps.iter().map(|s| s.0).fold(0.0, f64::max);
        self.script = steps.into();
        self.script_t0 = Some(Instant::now());
        self.start = Some(Instant::now());
    }
    /// 台本を流し終えて `wait` 秒たったか
    fn script_done(&self, wait: f64) -> bool {
        self.script.is_empty() && self.script_t0.is_none_or(|t| t.elapsed().as_secs_f64() > self.script_end + wait)
    }
}

fn ev_move(p: egui::Pos2) -> egui::Event {
    egui::Event::PointerMoved(p)
}
fn ev_button(p: egui::Pos2, pressed: bool, modifiers: egui::Modifiers) -> egui::Event {
    egui::Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed, modifiers }
}
/// ホイール 1 回 (`notches` ノッチ。正で上へ)
fn ev_wheel(notches: f32, modifiers: egui::Modifiers) -> Vec<egui::Event> {
    let w = |phase, delta| egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Line, delta, phase, source: egui::MouseWheelSource::Wheel, modifiers };
    vec![w(egui::TouchPhase::Start, egui::Vec2::ZERO), w(egui::TouchPhase::Move, egui::vec2(0.0, notches))]
}
/// クリック (押してすぐ離す) の台本
fn click_at(t: f64, p: egui::Pos2, m: egui::Modifiers) -> Vec<(f64, Vec<egui::Event>, egui::Modifiers)> {
    vec![(t, vec![ev_move(p)], m), (t + 0.05, vec![ev_button(p, true, m)], m), (t + 0.12, vec![ev_button(p, false, m)], m)]
}
/// トラック `track_id` の `t0`〜`t1` 秒の、キーフレームを打てる値すべて（0.05 秒ごと。その時刻にあるクリップの値）
fn kf_samples(doc: &Doc, track_id: &str, t0: f64, t1: f64) -> Vec<f64> {
    let Some(t) = doc.seq().track(track_id) else { return Vec::new() };
    let mut out = Vec::new();
    let mut x = t0;
    while x < t1 {
        if let Some(c) = t.clips.iter().find(|c| c.start.as_f64() <= x && x < c.end().as_f64()) {
            let l = c.local_time(lemonteavideo_core::Rational::from_seconds_f64(x, 1000)).as_f64();
            out.extend(lemonteavideo_core::keyframe::Param::ALL.iter().map(|p| c.value_at(*p, l)));
        }
        x += 0.05;
    }
    out
}
/// クリップ `clip_id` の値 `p` の `i` 番目のキーフレーム（素材の中の時刻, 値）
fn kf_key(doc: &Doc, clip_id: &str, p: lemonteavideo_core::keyframe::Param, i: usize) -> Option<(f64, f64)> {
    let (ti, ci) = doc.seq().find_clip(clip_id)?;
    let k = doc.seq().tracks[ti].clips[ci].keyframes.get(&p)?.get(i).copied()?;
    Some((k.time.as_f64(), k.value))
}
/// クリップ `clip_id` の値 `p` の区間 `i` の頭と終わりの速度（素材の 1 秒あたり）
/// 自己テスト: クリップの最初の音声のプラグインの値「0」の i 番目のキーフレーム (時刻, 値)
fn plug_key(doc: &Doc, clip_id: &str, i: usize) -> Option<(f64, f64)> {
    let (ti, ci) = doc.seq().find_clip(clip_id)?;
    let k = *doc.seq().tracks[ti].clips[ci].audio_plugins.first()?.keyframes.get("0")?.get(i)?;
    Some((k.time.as_f64(), k.value))
}

fn kf_speeds(doc: &Doc, clip_id: &str, p: lemonteavideo_core::keyframe::Param, i: usize) -> Option<(f64, f64)> {
    let (ti, ci) = doc.seq().find_clip(clip_id)?;
    let keys = doc.seq().tracks[ti].clips[ci].keyframes.get(&p)?;
    let (k, n) = (keys.get(i)?, keys.get(i + 1)?);
    Some(k.end_speeds(n.value, (n.time - k.time).as_f64()))
}
/// 右クリックの台本
fn right_click_at(t: f64, p: egui::Pos2) -> Vec<(f64, Vec<egui::Event>, egui::Modifiers)> {
    let m = egui::Modifiers::NONE;
    let b = |pressed| egui::Event::PointerButton { pos: p, button: egui::PointerButton::Secondary, pressed, modifiers: m };
    vec![(t, vec![ev_move(p)], m), (t + 0.05, vec![b(true)], m), (t + 0.12, vec![b(false)], m)]
}
/// 長押ししてからドラッグする台本 (`hold` 秒押したまま待ってから、a → b へ動かして離す)
fn long_drag(t: f64, a: egui::Pos2, b: egui::Pos2, hold: f64) -> Vec<(f64, Vec<egui::Event>, egui::Modifiers)> {
    let m = egui::Modifiers::NONE;
    let mut v = vec![(t, vec![ev_move(a)], m), (t + 0.05, vec![ev_button(a, true, m)], m)];
    for k in 1..=10 {
        let p = a + (b - a) * (k as f32 / 10.0);
        v.push((t + 0.05 + hold + k as f64 * 0.04, vec![ev_move(p)], m));
    }
    v.push((t + 0.05 + hold + 0.5, vec![ev_button(b, false, m)], m));
    v
}

/// a で押して、右へ `dx` px ドラッグして離す台本
fn drag_right(a: egui::Pos2, dx: f32) -> Vec<(f64, Vec<egui::Event>, egui::Modifiers)> {
    let m = egui::Modifiers::NONE;
    let mut v = vec![(0.0, vec![ev_move(a)], m), (0.1, vec![ev_button(a, true, m)], m)];
    for k in 1..=8 {
        v.push((0.1 + k as f64 * 0.04, vec![ev_move(a + egui::vec2(dx * k as f32 / 8.0, 0.0))], m));
    }
    v.push((0.6, vec![ev_button(a + egui::vec2(dx, 0.0), false, m)], m));
    v
}

/// マルチカメラのグループの作成（音声同期を別スレッドで）
struct Building {
    result: Arc<Mutex<Option<Result<lemonteavideo_media::builder::MulticamPlan, String>>>>,
    started: Instant,
    /// ファイル名と長さ（秒）
    files: Vec<(String, f64)>,
    /// ファイルごとの読み終えた秒数
    progress: Arc<Mutex<Vec<f64>>>,
    cancel: Arc<std::sync::atomic::AtomicBool>,
}

/// タイムライン設定の画面の配置の合わせ方
#[derive(Clone, Copy)]
struct SeqAdjust {
    on: bool,
    mode: lemonteavideo_core::command::LayoutAdjust,
    /// 環境設定と違う値を、解像度の変わり方から自動で決めた（環境設定には残さない）
    auto: bool,
    /// 手で選んだ（解像度・比率・DCP・素材に合わせるのどれかを選び直すまで自動で決め直さない）
    manual: bool,
}

impl SeqAdjust {
    /// 手で選んでいなければ、解像度 `from` → `to` の変わり方から決め直す（`aspect::auto_adjust`）
    fn refresh(&mut self, from: (u32, u32), to: (u32, u32), pref_on: bool, pref_mode: lemonteavideo_core::command::LayoutAdjust) {
        if !self.manual {
            (self.on, self.mode, self.auto) = aspect::auto_adjust(from, to, pref_on, pref_mode);
        }
    }
}

/// 画面を描いている装置。古い Windows 向けの版 (docs/LEGACY.md) は GPU で描かないので、いつもない
#[cfg(not(ltv_legacy))]
type ScreenGpu = eframe::egui_wgpu::RenderState;
#[cfg(ltv_legacy)]
type ScreenGpu = std::convert::Infallible;

#[derive(Default)]
struct App {
    /// 文字のフォントを選ぶ画面（インスペクターから開く）
    fonts: font_picker::FontPicker,
    /// OS からドラッグしているファイルを調べた結果（ファイルの一覧, 調べ終えたら置くクリップの枠の中身）
    ghost_probe: Option<(Vec<PathBuf>, Arc<Mutex<Option<timeline_ui::DropGhost>>>)>,
    doc: Option<Doc>,
    message: String,
    media: media_ui::MediaUi,
    timeline: timeline_ui::TimelineUi,
    /// タイムラインの右の音量のゲージと再生の音量
    meter: meter_ui::MeterUi,
    multicam: multicam_ui::MulticamUi,
    /// MIDI キーボードやパッドでの操作
    midi: midi_ui::MidiUi,
    mc_adjust: multicam_adjust::AdjustUi,
    waves: waves::Waves,
    transcript: transcript_ui::TranscriptUi,
    /// 画面のレイアウト（パネルの配置・別窓・ロック）
    layout: layout::Layout,
    /// 自己テストで開いてからのフレーム数 (`--layout-eject`)
    layout_frames: u32,
    /// 自己テストで別窓を描いた回数 (40 回目にその窓を撮る)
    float_frames: std::collections::HashMap<layout::Panel, u32>,
    /// 別窓で、その窓の外へ運んで離した物 (次のフレームでそこにあるタイムラインが受ける)
    cross_drop: Option<CrossDrop>,
    /// 別窓の上で OS からドラッグしているファイルと、落としたファイル (メインの窓の処理が次のフレームで受ける)
    float_files: (Vec<PathBuf>, Vec<PathBuf>),
    /// このフレームはタイムラインの名前の行をドックの後に描く (タイムラインだけの区画でタブの帯を隠したとき)
    timeline_head_defer: bool,
    /// 後で描くタイムラインの名前の行の場所と、そのパネルの切り抜き
    timeline_head: Option<(egui::Rect, egui::Rect)>,
    /// タイムラインの名前の行の高さ (前のフレームで測った値。その分をパネルを掴んで動かす所にする)
    timeline_head_h: f32,
    /// 右クリックの「別窓に出す」で選んだパネル
    eject: Option<layout::Panel>,
    /// 音量メーターの中身の幅 (パネルの幅をこれに保つ)
    meter_px: f32,
    /// 音量メーターの幅を合わせ直した回数 (自己テストで揺れていないことを確かめる)
    meter_fixes: u32,
    fx: fx_ui::FxUi,
    export: export_ui::ExportUi,
    package: package_ui::PackageUi,
    html: html_ui::HtmlUi,
    /// 見つからない素材の場所を直す画面
    relink: relink_ui::RelinkUi,
    /// 作曲プロジェクトから作った素材の見張り
    songs: song_ui::SongWatch,
    /// 曲のスライサーの映像のグループを作る
    films: song_ui::SongFilms,
    chapters: chapters_ui::ChaptersUi,
    /// マーカーの管理 (表と名前の一括適用)
    markers: marker_ui::MarkerUi,
    silence: silence_ui::SilenceUi,
    proxies: proxy_ui::ProxyUi,
    transform: transform_ui::TransformUi,
    /// カラーのパネル（ノード・一次補正など）と比べる設定
    grade: grade_ui::GradeUi,
    /// スコープのパネル
    scopes: scopes_ui::ScopesUi,
    monitor: Option<egui::TextureHandle>,
    /// GPU で合成したプレビューを貼る画面の画像の番号（一度登録して使い回す）と、いま貼っている画像
    /// （持っている間は合成に使い回されない）。CPU で合成したフレームのときは画像は None
    monitor_gpu: Option<egui::TextureId>,
    /// VR のタイムラインを、プレビューで見回す表示 (表示だけ)
    look: lemonteavideo_ui::look::Look,
    /// アニメーションの作画の画面（タブで開いている間、プレビュー・タイムライン・インスペクターが替わる）
    draw: draw::Draw,
    /// 見回している向きで切り出す確認・VR の録画からマルチカメラを作る画面
    vr_cut: Option<vr_ui::Cut>,
    /// プレビューの映像の場所 (自己テストのマウスの操作用)
    preview_place: Option<egui::Rect>,
    vr_cameras: Option<vr_ui::Cameras>,
    /// 環境設定でデコードの経路を確かめ始めたか
    #[cfg(not(ltv_legacy))]
    decode_probing: bool,
    monitor_gpu_img: Option<Arc<lemonteavideo_render::gpu::OutImage>>,
    /// 画面の描画の装置（GPU で合成した画像を貼るのに使う）と、合成に使える装置（使えない API なら None）
    wgpu: Option<ScreenGpu>,
    gpu: Option<lemonteavideo_render::gpu::Gpu>,
    /// `--cpu-compose`: プレビューも書き出しも CPU で合成する（自己テスト用。環境設定は変えない）
    cpu_compose: bool,
    shown: Option<(u64, f64, u32, u32, u64)>,
    building: Option<Building>,
    confirm_close: bool,
    /// 新規作成・開くで、保存していない変更があるときの確認を出しているか (何に替えるか)
    confirm_replace: Option<Replace>,
    allow_close: bool,
    /// 終了が決まり、中止した書き出し・プロキシの作成の後片付けを待っている (始めた時刻)
    closing: Option<Instant>,
    title: String,
    autotest: Option<AutoTest>,
    ui_fps: f64,
    last_frame: Option<Instant>,
    /// プレビューの更新回数（自己テストの計測用）
    preview_updates: u64,
    /// プレビューを合成する大きさ
    preview_fit: preview_size::Fit,
    /// ドットバイドットで見ている位置
    preview_dots: lemonteavideo_ui::dots::Dots,
    /// LEMONTEAVIDEO_DEBUG_VIEW で表示した最後のプレビューの大きさ
    debug_view: Option<(u32, u32, bool)>,
    /// プレビューの読み込み方の判定 ((表示の版, プロキシ ON) → (映像の素材すべてをプロキシで読むか, 元素材が見つからずプロキシで代わりに読む素材の数))。
    /// ファイルの有無の確認を毎フレーム繰り返さないよう、版が変わったときだけ作り直す
    proxy_state: Option<((u64, bool, u64), (bool, usize))>,
    /// 表示中のプレビューのフレームにプロキシで読んだ素材が含まれるか (「プロキシ」の印)
    shown_proxy: bool,
    prefs: prefs::Prefs,
    show_prefs: bool,
    /// 環境設定で選んでいる項目（`PREFS_PAGES` の番号）
    prefs_page: usize,
    /// 環境設定の検索の言葉と、検索の結果から選んだ項目（`prefs_search::INDEX` の番号）
    prefs_query: String,
    /// 環境設定のページを一番下まで送っておく (画面の確認用。`--prefs-bottom`)
    prefs_bottom: bool,
    prefs_hit: Option<usize>,
    /// 環境設定の画面の下書き (開いたときの値, 編集中の値, テーマ)。「適用」で反映し、閉じたら捨てる (タイムライン設定と同じ)
    prefs_draft: Option<(prefs::Prefs, prefs::Prefs, egui::ThemePreference, Option<lemonteavideo_i18n::Lang>)>,
    /// 見つかった ffmpeg.exe と情報（環境設定で表示。None なら調べていない）
    ffmpeg_list: Arc<Mutex<Option<Vec<(PathBuf, Option<lemonteavideo_media::ffmpeg_exe::Info>)>>>>,
    ffmpeg_detecting: bool,
    /// 環境設定の「キャッシュ」: 容量 (None なら測っていない・測っている途中)、測り始めたか、音声の波形も消すか、削除の確認を出しているか
    cache_sizes: Arc<Mutex<Option<cache::Sizes>>>,
    cache_measuring: bool,
    cache_with_peaks: bool,
    cache_confirm: bool,
    /// 音声の出力デバイスの一覧と既定のデバイスの名前（環境設定の「音声出力」で表示。None なら調べていない）
    audio_devices: Option<(Vec<lemonteavideo_playback::output::DeviceInfo>, Option<String>)>,
    /// プラグインの管理の窓（`plugin_ui`）
    plugins: plugin_ui::Manager,
    /// ライセンスと謝辞のウィンドウ
    show_credits: bool,
    /// キー操作の一覧のウィンドウ (F1)
    show_shortcuts: bool,
    /// 自動保存（開いているプロジェクト）
    autosaver: autosave::AutoSaver,
    /// 起動時の選択画面に出す、復元できる自動保存（None なら調べ直す）
    autosaves: Option<Vec<autosave::Entry>>,
    /// 復元できる自動保存を裏で探しているところ（つながらない共有フォルダで窓が出るのを待たせない）
    autosave_find: Option<std::sync::mpsc::Receiver<Vec<autosave::Entry>>>,
    /// 環境設定の下書きの「MCP からプラグインを信頼できる」（プラグインの設定に保存するので `prefs_draft` と別に持つ）
    prefs_ai_trust: Option<bool>,
    /// 開こうとしたプロジェクトに自動保存があったときの確認
    restore_ask: Option<(PathBuf, autosave::Entry)>,
    /// 自動保存を破棄する前の確認
    discard_ask: Option<autosave::Entry>,
    /// 前回までに書いたクラッシュレポートで、まだ知らせていないもの（起動して最初に調べる。None はまだ調べていない）
    crash_reports: Option<Vec<PathBuf>>,
    /// 新しい版の確かめ（起動時に 1 回。環境設定でオフ・自己テストでは作らない）。None はまだ始めていない
    update: Option<Option<update_check::Checker>>,
    /// 新しい版で保存したプロジェクトを開こうとしたときの案内（ファイル, 説明, 入手先）
    newer_app: Option<(PathBuf, String, &'static str)>,
    /// 環境設定で読み込みをオフにしている 16K・32K の動画・プロジェクトを読み込まなかったときの案内（理由）
    load_blocked: Option<String>,
    /// 前のフレームで編集していたシーケンス（切り替えの検出用）
    last_seq: String,
    /// ファイルの有無の覚えを古いことにした時のプロジェクト（版ごとに作り直される Arc の場所）
    last_project: usize,
    /// ホイールの入力の整え方 (滑らかにするスクロールを無効にする。どの窓にも効く。lemonteavideo_ui::scroll)
    wheel: lemonteavideo_ui::scroll::WheelSetting,
    /// 画面のサーフェスの設定に失敗したら、次のフレームで設定し直す (lemonteavideo_ui::gpu_errors)
    surface_retry: lemonteavideo_ui::gpu_errors::SurfaceRetry,
    /// GPU が止まっても、別の装置で描き続ける
    gpu_recover: lemonteavideo_ui::gpu_recover::GpuRecover,
    /// 画面の装置が切り替わった (そのあとは、プレビューを CPU で合成する)
    gpu_switched: bool,
    seq_settings: Option<lemonteavideo_core::SequenceSettings>,
    /// タイムライン設定の画面を開いたときのタイムラインの ID と、そのときの設定。「適用」では窓で変えた項目だけを、
    /// 開いたタイムラインの今の設定に重ねる (開いているあいだにカラーのパネルなどで変えた値を、開いたときの写しで戻さない)
    seq_settings_orig: Option<(String, lemonteavideo_core::SequenceSettings, String)>,
    /// タイムライン設定の画面の「解像度を変えたら配置を合わせる」。開いたときに環境設定から作り、閉じたら捨てる
    seq_adjust: Option<SeqAdjust>,
    /// タイムライン設定で VR を選んだとき、種類の分からない同じ大きさの動画は VR にしない（窓のチェックを外した）
    seq_vr_only: bool,
    /// タイムライン設定の画面のフレームレートの直接入力（入力中の文字, 読めなかった理由）。None は一覧から選ぶ
    seq_fps_input: fps_ui::Input,
    /// タイムライン設定の画面で開いている分類
    seq_cat: SeqCat,
    /// タイムライン設定の画面のタイムラインの名前 (入力中。開いたときに今の名前から作り、閉じたら捨てる)
    seq_name: Option<String>,
    /// 起動時の機能の選択を表示中
    launcher: bool,
    /// 前のフレームのマウスカーソルの形 (自己テスト用)
    last_cursor: egui::CursorIcon,
    /// 自己テスト用: 名前の変更を始める前の、素材パネルの行の位置と時刻
    rename_rects: Option<(Vec<(String, egui::Rect)>, Instant)>,
    /// プロキシのファイルが含まれていて、読み込む前に確かめている途中のファイル
    pending_import: Option<PendingImport>,
    /// 素材の映像の確認画面（インターレース解除・比率・クロップ）
    source: source_ui::SourceUi,
    /// 追加した動画で、プロキシを自動で作るのを待っているもの (素材 ID, インターレースか)。映像の設定が決まって、
    /// 作っているプロキシがなくなったら作り始める (環境設定の「追加した動画のプロキシを自動で作成する」。`auto_proxy`)
    auto_proxy: Vec<(String, bool)>,
    /// 環境設定の「初期化...」を押して、確かめているところ
    prefs_reset_ask: bool,
    /// `--show-experience` の使い方を選ぶ画面を閉じたか
    experience_shown: bool,
    /// 前のフレームで書き出しの画面を開いていたか（開いた時に環境設定の「通常」・「動画サイト向け」を選ぶ）
    export_was_open: bool,
    /// 初めての動画でタイムライン設定を合わせると画像が元の画素より大きく拡大されるので、読み込む前に確かめている途中
    pending_match: Option<PendingMatch>,
    /// 素材の読み込みのプラグイン (LTV) で変換している途中 (別のスレッド。`converting_dialog`)
    converting: Option<Converting>,
    /// プロジェクトを開く途中で、素材の中間ファイルを作り直しているもの (別のスレッド。`restoring_dialog`)
    restoring: Option<Restoring>,
    /// 裏で読んでいる、素材の VR のメタデータ（`read_vr_marks`）
    vr_marks: Option<VrMarks>,
    /// 素材の読み込みのプラグインで読むファイルの「読み込み方を選ぶ」画面 (ファイルごとの値・曲。`import_ask_dialog`)
    import_ask: Option<ImportAsk>,
    /// AI (MCP サーバー) からの操作の待ち受け（`ai_link`）
    ai: Option<lemonteavideo_mcp::link::Host>,
    /// 前のフレームでウィンドウが前面にあったか
    ai_focused: bool,
    /// 前に出ている（`follow_shared`）
    front: bool,
}

use lemonteavideo_ui::os_pointer::os_pointer_pos;

/// 環境設定の左の項目（`App::prefs_window` の番号の順）
const PREFS_PAGES: [&str; 13] = [nt!("表示"), nt!("保存"), nt!("マウスホイール"), nt!("タイムライン"), nt!("マーカー"), nt!("マルチカメラ"), nt!("MCP からの操作"), nt!("素材の読み込み"), nt!("プロキシ"), nt!("書き出し"), nt!("音声出力"), nt!("キャッシュ"), nt!("MIDI キーボード")];

/// 環境設定の「MCP からの操作」の番号
const PREFS_AI: usize = 6;

/// 自己テストで落とすファイル（egui の RawInput::dropped_files に入れる）
#[derive(Debug)]
struct AutotestFile(PathBuf);

impl egui::DroppedFile for AutotestFile {
    fn path(&self) -> &Path {
        &self.0
    }
    fn bytes(&self) -> Result<Vec<u8>, String> {
        std::fs::read(&self.0).map_err(|e| e.to_string())
    }
}

/// 置くクリップの枠の中身: 置くものはファイルの順、札の名前は 1 つ目（ほかは「他 N 件」）
fn ghost_of(items: &[state::PlaceItem]) -> timeline_ui::DropGhost {
    let mut g = timeline_ui::DropGhost::default();
    if let Some(first) = items.first() {
        g.label = if items.len() > 1 { tf!("{} ほか {} 件", first.label, items.len() - 1) } else { first.label.clone() };
        g.items = items.to_vec();
    }
    g
}

/// 素材の情報から、置いたときのクリップの数と長さ (`Doc::place_sources` と同じ値。静止画は 5 秒で音声なし。映像トラックが
/// 2 本以上ある素材はトラックごとに置く。まだ素材でないファイルは、映像を 1 本だけにする設定がない素材と同じ)。
/// `media` はプロジェクトの同じファイルの素材 (あればその設定で)
fn ghost_item(path: &Path, info: &lemonteavideo_core::MediaInfo, media: Option<&lemonteavideo_core::Media>) -> state::PlaceItem {
    let still = info.video.as_ref().is_some_and(|v| v.still);
    let label = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.display().to_string());
    let (video, audio) = match media {
        Some(m) => (m.placed_video_streams().len(), if still { 0 } else { m.placed_audio_streams().len() }),
        None => (if info.video.is_none() { 0 } else { info.video_tracks.len().max(1) }, if still { 0 } else { info.audio.len() }),
    };
    let dur = if still { lemonteavideo_core::Rational::integer(5) } else { info.duration };
    state::PlaceItem { label, video, audio, dur }
}

/// 今のプロジェクトを何に替えるか (保存していない変更の確認のあと)
#[derive(Clone)]
enum Replace {
    New,
    Open(PathBuf),
}

/// 確認のあとに何をするか
enum ImportThen {
    /// 素材として追加する
    Add,
    /// 追加してタイムラインの先頭に置く（起動時にファイルを渡されたとき）
    Place,
    /// 追加してタイムラインの時刻 `at` から順に置く（タイムラインへのドロップ。`row` はドロップした行。トラックの外なら新しいトラック）
    PlaceAt { at: f64, row: state::DropRow },
}

/// 初めての動画でタイムライン設定を合わせる前の確認（`App::match_confirm_dialog`）
struct PendingMatch {
    probed: Vec<(PathBuf, lemonteavideo_core::MediaInfo)>,
    then: ImportThen,
    plan: state::FirstMatch,
}

/// 素材の読み込みのプラグインでの変換 (別のスレッドで行い、終わったら読み込む)
struct Converting {
    then: ImportThen,
    state: Arc<Mutex<ConvertState>>,
    cancel: Arc<std::sync::atomic::AtomicBool>,
}

#[derive(Default)]
struct ConvertState {
    /// 何個目のファイルか・全部の数・名前
    index: usize,
    count: usize,
    name: String,
    /// 進み具合 (0〜1。分からなければ負) と説明
    fraction: f64,
    message: String,
    /// 終わったら: 読み込むファイル (変換したものは中間ファイル) か、エラー
    result: Option<Result<Vec<PathBuf>, String>>,
    /// 変換できなかった曲 (ほかの曲は読み込む)
    errors: Vec<String>,
}

type VrMarks = (u64, std::sync::mpsc::Receiver<(String, String, lemonteavideo_core::vr::Vr)>);

/// 1.0.1 までに保存したプロジェクトの動画の、ファイルに付いている VR のメタデータを裏で読む（その版までは書いていない）
fn read_vr_marks(d: &Doc) -> Option<VrMarks> {
    let list = lemonteavideo_media::vr::unread(&d.editor.project);
    if list.is_empty() {
        return None;
    }
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for (id, path, stream) in list {
            if let Some(vr) = lemonteavideo_media::vr::of(Path::new(&path), &[stream]).filter(|v| v.is_vr()) {
                if tx.send((id, path, vr)).is_err() {
                    return;
                }
            }
        }
    });
    Some((d.id, rx))
}

/// 開くプロジェクト (読み込んだあと、素材の中間ファイルを作り直してから開く)
enum Opening {
    File(PathBuf, lemonteavideo_core::io::LoadReport),
    /// 自動保存から (元のプロジェクトの場所)
    Autosave(PathBuf, Option<PathBuf>, lemonteavideo_core::io::LoadReport),
}

/// 素材の読み込みのプラグインで変換した素材の中間ファイルを、元のファイルから作り直しているもの
struct Restoring {
    state: Arc<Mutex<ConvertState>>,
    cancel: Arc<std::sync::atomic::AtomicBool>,
    rx: std::sync::mpsc::Receiver<(lemonteavideo_core::Project, Vec<String>)>,
    then: Opening,
}

struct ConvertProgress {
    state: Arc<Mutex<ConvertState>>,
    cancel: Arc<std::sync::atomic::AtomicBool>,
}

impl lemonteavideo_plugin::ltv::Progress for ConvertProgress {
    fn report(&mut self, fraction: f64, message: &str) {
        let mut s = self.state.lock().unwrap();
        s.fraction = fraction;
        s.message = message.to_string();
    }
    fn cancelled(&self) -> bool {
        self.cancel.load(std::sync::atomic::Ordering::Relaxed)
    }
    fn add_output(&mut self, _path: &Path) {}
}

/// 「読み込み方を選ぶ」画面で聞いている途中の読み込み
struct ImportAsk {
    then: ImportThen,
    /// 決まった仕事 (ファイルの順)
    jobs: Vec<import_ui::Job>,
    /// これから聞くファイル (先頭を聞いている)
    queue: std::collections::VecDeque<import_ui::Asking>,
    count: usize,
    /// 自己テスト: 画面を撮ったか
    shot: bool,
}

/// 素材の変換の進み具合と「中止」の画面
fn convert_modal(ctx: &egui::Context, state: &Mutex<ConvertState>, cancel: &std::sync::atomic::AtomicBool, heading: &str, about: &str) {
    let (index, count, name, fraction, message) = {
        let s = state.lock().unwrap();
        (s.index, s.count, s.name.clone(), s.fraction, s.message.clone())
    };
    egui::Modal::new(egui::Id::unique("converting_import")).show(ctx, |ui| {
        ui.set_width(480.0);
        ui.heading(heading);
        ui.add_space(4.0);
        ui.label(format!("{about} ({} / {})", index + 1, count.max(1)));
        ui.label(RichText::new(&name).monospace());
        ui.add_space(6.0);
        let bar = if fraction >= 0.0 { egui::ProgressBar::new(fraction.clamp(0.0, 1.0) as f32).show_percentage() } else { egui::ProgressBar::new(0.0).animate(true) };
        ui.add(bar);
        if !message.is_empty() {
            ui.label(RichText::new(&message).small().weak());
        }
        ui.add_space(8.0);
        let stopping = cancel.load(std::sync::atomic::Ordering::Relaxed);
        if ui.add_enabled(!stopping, egui::Button::new(if stopping { tr!("止めています...") } else { tr!("中止") }).min_size(egui::vec2(100.0, 28.0))).clicked() {
            cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    });
    ctx.request_repaint_after(std::time::Duration::from_millis(100));
}

impl Converting {
    /// 仕事を別のスレッドで行い始める (そのまま読むファイルは何もしない。プラグインの頼みは変換して、曲ごとの中間ファイルにする)
    fn start(jobs: Vec<import_ui::Job>, then: ImportThen) -> Converting {
        let state = Arc::new(Mutex::new(ConvertState { count: jobs.len(), fraction: -1.0, ..Default::default() }));
        let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (st, cn) = (state.clone(), cancel.clone());
        std::thread::spawn(move || {
            let ff = lemonteavideo_media::ffmpeg_exe::find();
            let mut out = Vec::new();
            let mut r = Ok(());
            for (i, j) in jobs.iter().enumerate() {
                let f = match j {
                    import_ui::Job::Plain(f) => f,
                    import_ui::Job::Plugin(r) => &r.file,
                };
                {
                    let mut s = st.lock().unwrap();
                    s.index = i;
                    s.name = f.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    s.fraction = -1.0;
                    s.message.clear();
                }
                let mut pr = ConvertProgress { state: st.clone(), cancel: cn.clone() };
                let got = match j {
                    import_ui::Job::Plain(f) => Ok(lemonteavideo_plugin::import::Done { files: vec![f.clone()], errors: Vec::new() }),
                    import_ui::Job::Plugin(req) => lemonteavideo_plugin::import::run_request(req, &ff, &mut pr),
                };
                match got {
                    Ok(d) => {
                        out.extend(d.files);
                        st.lock().unwrap().errors.extend(d.errors);
                    }
                    Err(e) => {
                        r = Err(e);
                        break;
                    }
                }
            }
            st.lock().unwrap().result = Some(r.map(|_| out));
        });
        Converting { then, state, cancel }
    }
}

struct PendingImport {
    files: Vec<PathBuf>,
    then: ImportThen,
    /// プロキシのファイルらしいものの名前
    names: Vec<String>,
}

/// `--autotest-time-sync` の素材: testmedia の写しに時刻の入った名前を付けて、一時フォルダに作る。
/// 基準 (16:00:00)・音声で合う cam2 (名前は 16:00:05 だが音声で 1.234 秒)・無音の音声 (16:00:12)・音声のない映像 (16:00:03)。
/// 自動同期 (音声だけ) では無音と音声のないものは 0 秒。そのあと「時刻で置く」で 12 秒・3 秒に置かれるはず
fn time_sync_files() -> Vec<PathBuf> {
    #[cfg(not(ltv_legacy))]
    let tm = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../testmedia");
    #[cfg(ltv_legacy)]
    let tm = PathBuf::from("testmedia");
    let dir = std::env::temp_dir().join(format!("ltv_autotest_time_sync_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let files = vec![
        dir.join("cam1_2026-12-12 16-00-00_live.mov"),
        dir.join("cam2_2026-12-12 16-00-05_live.mov"),
        dir.join("broken_2026-12-12 16-00-12.wav"),
        dir.join("VID_20261212_160003.mov"),
    ];
    for (src, dst) in [("Proxies/cam1_Proxy.mov", &files[0]), ("Proxies/cam2_Proxy.mov", &files[1]), ("i444.mov", &files[3])] {
        if let Err(e) = std::fs::copy(tm.join(src), dst) {
            println!("autotest: {src} を写せません: {e}");
        }
    }
    // 無音の WAV (48 kHz・モノラル・16 bit・20 秒)
    let n: u32 = 48000 * 20;
    let mut b = Vec::new();
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&(36 + n * 2).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    b.extend_from_slice(&[1, 0, 1, 0]); // PCM・モノラル
    b.extend_from_slice(&48000u32.to_le_bytes());
    b.extend_from_slice(&96000u32.to_le_bytes());
    b.extend_from_slice(&[2, 0, 16, 0]); // 2 バイト・16 bit
    b.extend_from_slice(b"data");
    b.extend_from_slice(&(n * 2).to_le_bytes());
    b.resize(44 + n as usize * 2, 0);
    if let Err(e) = std::fs::write(&files[2], b) {
        println!("autotest: 無音の WAV を作れません: {e}");
    }
    files
}

/// 数を 4 桁の欄に右寄せ（9999 を超えたら 9999 で止める。表示の欄の幅を変えないため）。1000 Hz のモニターでは、FPS が 4 桁になる
fn fixed4(v: f64) -> String {
    format!("{:>4.0}", v.clamp(0.0, 9999.0))
}

/// 1 フレームの間隔 `dt` (秒) を足した、画面の FPS の平均。間隔のほうを平均する（1 ÷ 間隔を平均すると、間隔が揺れるほど多めに出る。
/// リフレッシュレートが高いほど、揺れの割合が大きい）。描き直していなかった間（長い間隔）は数えない
fn average_fps(fps: f64, dt: f64) -> f64 {
    match dt {
        d if d <= 0.0 || d > 0.25 => fps,
        d if fps <= 0.0 => 1.0 / d,
        d => 1.0 / (0.9 / fps + 0.1 * d),
    }
}

/// プレビューの上の情報の表記: (文字, 等幅か) を小さい薄い字で 1 行に並べる。数字の欄は等幅にして、桁数が変わっても後ろが揺れないように
fn stats_job(ui: &egui::Ui, parts: &[(&str, bool)]) -> egui::text::LayoutJob {
    let size = egui::TextStyle::Small.resolve(ui.style()).size;
    let color = ui.visuals().weak_text_color();
    let mut job = egui::text::LayoutJob::default();
    for (text, mono) in parts {
        let font = if *mono { egui::FontId::monospace(size) } else { egui::FontId::proportional(size) };
        job.append(text, 0.0, egui::TextFormat::simple(font, color));
    }
    job
}

fn main() -> eframe::Result<()> {
    // 受け取ったプロジェクトのフォルダに仕込まれた DLL を読まない (どの DLL を読むよりも先に)
    lemonteavideo_media::dll_search::guard();
    lemonteavideo_ui::lang::load();
    let args: Vec<String> = std::env::args().collect();
    // プラグインを 1 つ調べる子のプロセス（`lemonteavideo_plugin::scan`。落ちる・固まるプラグインから本体を守る）
    if let Some(p) = args.iter().position(|a| a == "--plugin-scan").and_then(|i| args.get(i + 1)) {
        std::process::exit(lemonteavideo_plugin::scan::child_main(std::path::Path::new(p)));
    }
    // 落ちたとき・パニックしたときにクラッシュレポートを書く (次の起動で知らせる)
    lemonteavideo_media::crash::install(tr!("動画編集"));
    lemonteavideo_media::proxy::load_spare_dir();
    // `--queue`: 書き出しのキューの画面だけを出す (動画編集の「キューに入れる」が立ち上げる)
    if args.iter().any(|a| a == "--queue") {
        return queue_app::run();
    }
    temp_clean::start();
    let path = args.get(1).filter(|a| !a.starts_with("--")).map(PathBuf::from);
    let autotest = args.iter().position(|a| a == "--autotest").and_then(|i| args.get(i + 1)).map(|p| AutoTest {
        out: PathBuf::from(p),
        at: args.iter().position(|a| a == "--at").and_then(|i| args.get(i + 1)).and_then(|v| v.parse().ok()).unwrap_or(0.0),
        start: None,
        stage: 0,
        done: Default::default(),
        frames: 0,
        live_switched: false,
        transcribe: args.iter().any(|a| a == "--autotest-transcribe"),
        stabilize: args.iter().position(|a| a == "--autotest-stabilize").and_then(|i| args.get(i + 1)).map(PathBuf::from),
        loudness: args.iter().position(|a| a == "--autotest-loudness").map(|i| args[i + 1..].iter().take_while(|a| !a.starts_with("--")).map(PathBuf::from).collect()),
        features: args.iter().position(|a| a == "--import").and_then(|i| args.get(i + 1)).map(PathBuf::from),
        adjust: args.iter().any(|a| a == "--autotest-adjust"),
        audio_angle: args.iter().any(|a| a == "--autotest-audio-angle"),
        video_sync: args.iter().any(|a| a == "--autotest-video-sync"),
        proxy: args.iter().any(|a| a == "--autotest-proxy" || a == "--autotest-proxy-menu"),
        proxy_menu: args.iter().any(|a| a == "--autotest-proxy-menu"),
        transform: args.iter().any(|a| a == "--autotest-transform"),
        dots: args.iter().any(|a| a == "--autotest-dots"),
        look: args.iter().any(|a| a == "--autotest-look"),
        animation: if args.iter().any(|a| a == "--autotest-animation") { draw::auto::steps().into() } else if args.iter().any(|a| a == "--autotest-own-transition") { draw::auto::switch_steps().into() } else if args.iter().any(|a| a == "--autotest-own-text") { draw::auto::letter_steps().into() } else { Default::default() },
        folders: args.iter().any(|a| a == "--autotest-folders"),
        vr: args.iter().any(|a| a == "--autotest-vr"),
        vr_space: args.iter().position(|a| a == "--autotest-vr-space").map(|i| args.get(i + 1).filter(|a| !a.starts_with("--")).map(PathBuf::from)),
        scale: args.iter().any(|a| a == "--autotest-scale"),
        bitperfect: args.iter().any(|a| a == "--autotest-bitperfect"),
        seq_dialog: args.iter().any(|a| a == "--autotest-seq-settings"),
        color: args.iter().any(|a| a == "--autotest-color"),
        plugins: args.iter().any(|a| a == "--autotest-plugins"),
        plugin_trust: args.iter().any(|a| a == "--autotest-plugin-trust"),
        pan: args.iter().any(|a| a == "--autotest-pan"),
        disable: args.iter().any(|a| a == "--autotest-disable"),
        ltv: args.iter().position(|a| a == "--autotest-ltv").and_then(|i| args.get(i + 1)).map(|f| (PathBuf::from(f), args.iter().position(|a| a == "--autotest-ltv-params").and_then(|i| args.get(i + 1)).cloned().unwrap_or_default())),
        effects: args.iter().any(|a| a == "--autotest-effects"),
        lyrics: args.iter().any(|a| a == "--autotest-lyrics"),
        grading: args.iter().any(|a| a == "--autotest-grading"),
        key: args.iter().any(|a| a == "--autotest-key"),
        clip_speed: args.iter().any(|a| a == "--autotest-speed"),
        freeze: args.iter().any(|a| a == "--autotest-freeze"),
        keyframes: args.iter().any(|a| a == "--autotest-keyframes"),
        loudness_meter: args.iter().any(|a| a == "--autotest-loudness-meter"),
        svg: args.iter().position(|a| a == "--autotest-svg").and_then(|i| args.get(i + 1)).map(PathBuf::from),
        source: args.iter().position(|a| a == "--autotest-source").and_then(|i| args.get(i + 1)).map(PathBuf::from),
        match_files: args.iter().position(|a| a == "--autotest-match").map(|i| args[i + 1..].iter().take_while(|a| !a.starts_with("--")).map(PathBuf::from).collect()).unwrap_or_default(),
        queue: args.iter().any(|a| a == "--autotest-queue"),
        fonts: args.iter().any(|a| a == "--autotest-fonts"),
        collab: args.iter().any(|a| a == "--autotest-collab"),
        html: args.iter().position(|a| a == "--autotest-html").map(|i| args[i + 1..].iter().take_while(|a| !a.starts_with("--")).map(PathBuf::from).collect()),
        launcher: args.iter().any(|a| a == "--autotest-launcher"),
        sequences: args.iter().any(|a| a == "--autotest-sequences"),
        groups: if args.iter().any(|a| a == "--autotest-time-sync") {
            time_sync_files()
        } else {
            args.iter().position(|a| a == "--autotest-groups").map(|i| args[i + 1..].iter().take_while(|a| !a.starts_with("--")).map(PathBuf::from).collect()).unwrap_or_default()
        },
        open_multicam: args.iter().any(|a| a == "--open-multicam"),
        mc_full: args.iter().any(|a| a == "--mc-full"),
        proxy_off: args.iter().any(|a| a == "--proxy-off"),
        no_live_switch: args.iter().any(|a| a == "--no-live-switch"),
        play: args.iter().position(|a| a == "--play").and_then(|i| args.get(i + 1)).and_then(|v| v.parse().ok()).unwrap_or(2.0),
        speed: args.iter().position(|a| a == "--speed").and_then(|i| args.get(i + 1)).and_then(|v| v.parse().ok()).unwrap_or(1.0),
        settle: args.iter().position(|a| a == "--settle").and_then(|i| args.get(i + 1)).and_then(|v| v.parse().ok()).unwrap_or(0.0),
        play_after: args.iter().position(|a| a == "--play-after").and_then(|i| args.get(i + 1)).and_then(|v| v.parse().ok()).unwrap_or(0.0),
        opened: None,
        zoom: args.iter().position(|a| a == "--zoom").and_then(|i| args.get(i + 1)).and_then(|v| v.parse().ok()),
        select: args.iter().any(|a| a == "--select"),
        input: args.iter().any(|a| a == "--autotest-input"),
        wheel_vertical: args.iter().any(|a| a == "--wheel-vertical"),
        swap: args.iter().any(|a| a == "--autotest-swap"),
        drag_amount: args.iter().any(|a| a == "--autotest-drag-amount"),
        drop_preview: args.iter().any(|a| a == "--autotest-drop-preview"),
        play_seek: args.iter().any(|a| a == "--autotest-play-seek"),
        resize: args.iter().any(|a| a == "--autotest-resize"),
        release: args.iter().any(|a| a == "--autotest-release"),
        linked_trim: args.iter().any(|a| a == "--autotest-linked-trim"),
        group_trim: args.iter().any(|a| a == "--autotest-group-trim"),
        length: args.iter().any(|a| a == "--autotest-length"),
        relink: args.iter().position(|a| a == "--autotest-relink").and_then(|i| args.get(i + 1)).map(PathBuf::from),
        link_offset: args.iter().any(|a| a == "--autotest-link-offset"),
        sample_zoom: args.iter().any(|a| a == "--autotest-sample-zoom"),
        thumbs: args.iter().any(|a| a == "--autotest-thumbs"),
        audio_output: args.iter().any(|a| a == "--autotest-audio-output"),
        #[cfg(debug_assertions)]
        midi: args.iter().any(|a| a == "--autotest-midi"),
        audio_device: args.iter().position(|a| a == "--audio-device").and_then(|i| args.get(i + 1)).cloned(),
        link_click: args.iter().any(|a| a == "--autotest-link-click"),
        paste: args.iter().any(|a| a == "--autotest-paste"),
        crossfade: args.iter().position(|a| a == "--autotest-crossfade").and_then(|i| args.get(i + 1)).and_then(|v| v.parse().ok()),
        transition: args.iter().any(|a| a == "--autotest-transition"),
        fx: args.iter().any(|a| a == "--autotest-fx"),
        fx_drop: args.iter().any(|a| a == "--autotest-fx-drop"),
        deint_drop: args.iter().any(|a| a == "--autotest-deint-drop"),
        file_drop: args.iter().any(|a| a == "--autotest-file-drop"),
        media_drag: args.iter().any(|a| a == "--autotest-media-drag"),
        file_pos: None,
        file_inject: None,
        still: args.iter().any(|a| a == "--autotest-still"),
        export_to: args.iter().position(|a| a == "--autotest-export").and_then(|i| args.get(i + 1)).map(PathBuf::from),
        script: Default::default(),
        script_t0: None,
        script_end: 0.0,
        mods: egui::Modifiers::NONE,
        memo: Vec::new(),
        names: Vec::new(),
    });
    // `--ui-zoom 倍率`: 画面の倍率を変える (自己テスト用。Windows の表示の倍率が違う PC と同じ画素数で描く。
    // 例: 200% の PC で 0.5 にすると、100% の PC と同じ 1700x1000 画素の窓・同じ大きさのプレビューになる)
    let ui_zoom: Option<f32> = std::env::args().skip_while(|a| a != "--ui-zoom").nth(1).and_then(|v| v.parse().ok()).filter(|z: &f32| *z > 0.0);
    let z = ui_zoom.unwrap_or(1.0);
    // `--window 幅x高さ`: 窓の大きさ (自己テスト用。拡大する前のポイント)
    let size = std::env::args().skip_while(|a| a != "--window").nth(1).and_then(|v| v.split_once('x').and_then(|(w, h)| Some([w.parse::<f32>().ok()?, h.parse::<f32>().ok()?])));
    let [w, h] = size.unwrap_or([1700.0, 1000.0]);
    let mut options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_icon(std::sync::Arc::new(lemonteavideo_ui::app_icon())).with_inner_size([w * z, h * z]).with_title(lemonteavideo_ui::APP_TITLE).with_drag_and_drop(true),
        ..Default::default()
    };
    lemonteavideo_ui::remember_window(&mut options, "editor", autotest.is_some());
    lemonteavideo_ui::wgpu_backend(&mut options);
    // GPU が止まっても別の装置で描き続ける。どうしても続けられないときは、編集を自動保存に書いてから終わる
    lemonteavideo_ui::gpu_recover::enable(tr!("動画編集"), if autotest.is_none() { Some(session_end::write_now) } else { None });
    if autotest.is_none() {
        session_end::write_on_panic();
    }
    let ended = eframe::run_native(
        "lemonteavideo",
        options,
        Box::new(move |cc| {
            lemonteavideo_ui::load_window(cc.storage);
            install_ui_font(&cc.egui_ctx);
            lemonteavideo_ui::theme::load(&cc.egui_ctx);
            // Ctrl++ / Ctrl+- で GUI 全体の大きさが変わらないように (タイムラインの拡大縮小と紛れる)
            cc.egui_ctx.options_mut(|o| o.zoom_with_keyboard = false);
            if let Some(z) = ui_zoom {
                cc.egui_ctx.set_zoom_factor(z);
            }
            let c = cc.egui_ctx.clone();
            file_check::set_waker(move || c.request_repaint());
            // 文字のフォントの一覧を裏で調べ始める（フォントを選ぶ画面を開いたときに待たないように）
            lemonteavideo_render::fonts::preload();
            // `--show-prefs`: 環境設定を開いた状態で始める (自己テストの画面の確認用)
            // `--prefs-page 番号`: そのとき左の項目を選んでおく
            let show_prefs = std::env::args().any(|a| a == "--show-prefs");
            let prefs_page = std::env::args().skip_while(|a| a != "--prefs-page").nth(1).and_then(|v| v.parse().ok()).unwrap_or(0);
            // `--show-shortcuts`: キー操作の一覧を開いた状態で始める (自己テストの画面の確認用)
            let show_shortcuts = std::env::args().any(|a| a == "--show-shortcuts");
            // `--show-cache-confirm`: 環境設定の「キャッシュ」の削除の確認を開いた状態で始める (画面の確認用。削除はしない)
            let cache_confirm = std::env::args().any(|a| a == "--show-cache-confirm");
            // `--prefs-bottom`: 環境設定のページを一番下まで送っておく (画面の確認用)
            let prefs_bottom = std::env::args().any(|a| a == "--prefs-bottom");
            // `--prefs-query 言葉`: 環境設定の検索の言葉を入れて始める (画面の確認用)
            let prefs_query = std::env::args().skip_while(|a| a != "--prefs-query").nth(1).unwrap_or_default();
            // レイアウトは利用者ごとに保存したものを使う (自己テストはいつも既定のレイアウト)
            let mut layout = if autotest.is_some() { layout::Layout::default() } else { layout::Layout::load() };
            // 自己テスト用 (保存しない): `--layout-preset left|right` でタイムラインを縦長に、`--layout-preset color` でカラー用に、
            // `--layout-separate-multicam` でマルチカメラを別のパネルに、`--layout-float パネル名` でそのパネルを別窓に
            if autotest.is_some() {
                let arg = |k: &str| std::env::args().skip_while(|a| a != k).nth(1);
                if let Some(p) = arg("--layout-preset") {
                    layout.reset(if p == "color" { layout::color_dock() } else { layout::vertical_timeline_dock(p != "right") });
                }
                if std::env::args().any(|a| a == "--layout-separate-multicam") {
                    layout.separate_multicam();
                }
                for name in std::env::args().skip_while(|a| a != "--layout-float").skip(1).take_while(|a| !a.starts_with("--")) {
                    if let Some(p) = layout::Panel::from_name(&name) {
                        layout.float(p);
                    }
                }
            }
            // ダイアログの別窓の位置と大きさ (layout.json に一緒に保存する)
            dialog_win::set_places(layout.dialogs.clone());
            if let Some(at) = &autotest {
                dialog_win::set_autotest_out(at.out.clone());
            }
            let mut app = App { midi: midi_ui::MidiUi::new(autotest.is_some()), autotest, layout, draw: Default::default(), prefs: prefs::Prefs::load(), wheel: lemonteavideo_ui::scroll::install(&cc.egui_ctx), show_prefs, prefs_page, show_shortcuts, cache_confirm, prefs_query, prefs_bottom, ..Default::default() };
            // プレビューの合成に画面と同じ GPU の装置を使う（出来た画像をそのまま貼る）
            #[cfg(not(ltv_legacy))]
            if let Some(rs) = cc.wgpu_render_state.clone() {
                // 受け取り先のない GPU のエラーで落とさない (記録して続ける)。プレビューの合成は別のスレッドで同じ装置を使うので、
                // 窓の大きさが変わったときのサーフェスの設定が、合成の仕事と重なって失敗することがある
                lemonteavideo_ui::gpu_errors::watch(&rs.device, tr!("動画編集"));
                let info = rs.adapter.get_info();
                app.gpu = lemonteavideo_render::gpu::Gpu::from_existing(rs.device.clone(), rs.queue.clone(), &info);
                // `--cpu-compose`: GPU を使わない（自己テストで CPU の合成と見比べる用。環境設定は変えない）
                app.cpu_compose = std::env::args().any(|a| a == "--cpu-compose");
                let how = if app.cpu_compose {
                    tr!("CPU (--cpu-compose で CPU を指定)")
                } else if app.gpu.is_none() {
                    tr!("CPU (この API では GPU で合成しない)")
                } else if !app.prefs.gpu_compose {
                    tr!("CPU (環境設定で GPU での合成がオフ)")
                } else {
                    "GPU"
                };
                if app.cpu_compose {
                    app.gpu = None;
                }
                if let Some(g) = app.gpu.as_ref().filter(|_| app.prefs.gpu_compose) {
                    g.warm_up();
                }
                eprintln!("画面の描画: {} ({:?})、テクスチャの上限 {}。プレビューの合成: {how}", info.name, info.backend, rs.device.limits().max_texture_dimension_2d);
                lemonteavideo_media::crash::set_context(tr!("画面の描画"), tf!("{} ({:?}、ドライバー {})。プレビューの合成: {how}", info.name, info.backend, info.driver_info));
                app.wgpu = Some(rs);
            }
            // 初めて使う PC では CUDA の縮小の準備に何秒もかかるので、素材を開く前から裏で始めておく
            lemonteavideo_media::hw::warm_up_cuda();
            app.start_ai(&cc.egui_ctx);
            if app.autotest.is_none() {
                session_end::start();
            }
            // `--show-export プリセット`: 書き出しの画面を開いた状態で始める (自己テストの画面の確認用)
            if let Some(id) = std::env::args().skip_while(|a| a != "--show-export").nth(1) {
                app.export.open = true;
                app.export.select_preset(&id);
            }
            // `--export-no-audio`: 書き出しの画面の「音声なし」をオンにする (表示の確認用。--show-export の後で)
            if std::env::args().any(|a| a == "--export-no-audio") {
                app.export.set_no_audio(true);
            }
            // `--export-audio-open`: 動画サイト向けの画面の「音声の詳細」を開いておく (表示の確認用)
            app.export.site_audio_open = std::env::args().any(|a| a == "--export-audio-open");
            // `--export-list 名前`: 書き出しの画面のプルダウンを開いておく (`ExportUi::open_list`。表示の確認用)
            app.export.open_list = std::env::args().skip_while(|a| a != "--export-list").nth(1).unwrap_or_default();
            // `--export-site "サイト,premium,short,hq,noaudio"`: 書き出しの画面を動画サイト向けにして選ぶ (youtube・niconico・x。--show-export の後で。表示の確認用)
            if let Some(s) = std::env::args().skip_while(|a| a != "--export-site").nth(1) {
                app.export.open = true;
                app.export.select_site(&s);
            }
            // 起動時の引数で開いた書き出しの画面は、引数で選んだ画面のまま (環境設定で選び直さない)
            app.export_was_open = app.export.open;
            // `--show-prefs-reset`: 環境設定の「初期化...」を押した確認の状態で始める (表示の確認用。--show-prefs と一緒に)
            app.prefs_reset_ask = std::env::args().any(|a| a == "--show-prefs-reset");
            // `--look 右,上,画角[,left|right|both]`: プレビューを見回す表示にする (VR のタイムラインだけ。表示の確認用)
            if let Some(l) = std::env::args().skip_while(|a| a != "--look").nth(1) {
                app.look = lemonteavideo_ui::look::Look::from_arg(&l);
            }
            // `--seq-cat audio`: タイムライン設定の画面で開く分類 (video / audio / color / extended。表示の確認用)
            if let Some(c) = std::env::args().skip_while(|a| a != "--seq-cat").nth(1) {
                app.seq_cat = match c.as_str() {
                    "audio" => SeqCat::Audio,
                    "color" => SeqCat::Color,
                    "extended" => SeqCat::Extended,
                    _ => SeqCat::Video,
                };
            }
            // `--export-fps 30`: 書き出しの画面のフレームレート (--show-export の後で。表示と書き出しの確認用)
            if let Some(f) = std::env::args().skip_while(|a| a != "--export-fps").nth(1) {
                app.export.select_fps(&f);
            }
            // `--export-encoder 名前`: 書き出しの画面の映像のエンコーダー (例 libaom-av1。--show-export の後で。表示の確認用)
            if let Some(e) = std::env::args().skip_while(|a| a != "--export-encoder").nth(1) {
                app.export.select_encoder(&e);
            }
            // `--export-custom "コンテナ,映像,音声"`: 書き出しの形式 custom の選択 (例 "mp4,libsvtav1,libopus"。音声は pcm・none も。空の項目は初期のまま)
            if let Some(c) = std::env::args().skip_while(|a| a != "--export-custom").nth(1) {
                app.export.select_custom(&c);
            }
            // `--export-aac "引数"`: 書き出しの画面の CoreAudio AAC の設定 (例 "-aac_at_mode vbr -q:a 2"。表示の確認用)
            if let Some(a) = std::env::args().skip_while(|a| a != "--export-aac").nth(1) {
                app.export.set_aac_args(&a);
            }
            // `--export-output パス`: 書き出しの画面の出力先 (チャプターを入れられない形式の表示の確認用)
            if let Some(p) = std::env::args().skip_while(|a| a != "--export-output").nth(1) {
                app.export.set_output(&p);
            }
            // `--export-remembered-dir フォルダ`: 記憶した書き出しのフォルダの代わり (表示の確認用。設定ファイルには書かない)
            if let Some(d) = std::env::args().skip_while(|a| a != "--export-remembered-dir").nth(1) {
                app.export.dir_override = Some(d);
            }
            // `--show-markers 形式`: マーカーの保存の画面を開いた状態で始める (description / ffmetadata / xml / text / csv)
            if let Some(f) = std::env::args().skip_while(|a| a != "--show-markers").nth(1) {
                use lemonteavideo_core::chapters::MarkerFormat;
                app.chapters.open = true;
                app.chapters.format = match f.as_str() {
                    "ffmetadata" => MarkerFormat::Ffmetadata,
                    "xml" => MarkerFormat::MatroskaXml,
                    "text" => MarkerFormat::Text,
                    "csv" => MarkerFormat::Csv,
                    _ => MarkerFormat::Description,
                };
            }
            // `--show-silence`: 無音の区間をまとめて切る窓を開いて、すぐ調べる (表示の確認用)
            if std::env::args().any(|a| a == "--show-silence") {
                app.silence.open = true;
                app.silence.search_now = true;
            }
            // `--show-marker-list 色 (all ですべて) テキスト`: マーカーの管理を、一括適用の欄を埋めた状態で開く (テキストの \n は改行)
            if let Some(c) = std::env::args().skip_while(|a| a != "--show-marker-list").nth(1) {
                let t = std::env::args().skip_while(|a| a != "--show-marker-list").nth(2).unwrap_or_default();
                app.markers.open_with(&c, &t.replace("\\n", "\n"));
                // `--marker-list-apply`: 開いてすぐ一括適用を押す
                app.markers.apply_now = std::env::args().any(|a| a == "--marker-list-apply");
            }
            match path {
                // 素材ファイルを渡された場合（コマンドラインやドロップ）は、新しいプロジェクトに読み込んで置く
                Some(p) if !p.extension().is_some_and(|e| e.eq_ignore_ascii_case("ltvproj")) => {
                    app.set_doc(app.new_doc());
                    app.apply_prefs();
                    app.request_import(vec![p], ImportThen::Place);
                }
                Some(p) => app.open(&p),
                // ファイルの指定なし: 機能の選択から（自己テストは動画編集で）
                None if app.autotest.as_ref().is_none_or(|a| a.launcher) => {
                    app.launcher = true;
                    // `--autotest-recent ファイル...`: 起動時の選択画面の「最近のプロジェクト」をこれにして撮る (保存はしない)
                    if app.autotest.is_some() {
                        let a: Vec<String> = std::env::args().collect();
                        if let Some(i) = a.iter().position(|x| x == "--autotest-recent") {
                            app.prefs.recent = a[i + 1..].iter().take_while(|x| !x.starts_with("--")).cloned().collect();
                        }
                    }
                }
                None => {
                    app.set_doc(app.new_doc());
                    app.apply_prefs();
                }
            }
            Ok(Box::new(app))
        }),
    );
    // 画面の管理とのつながりが、終わる合図より先に切れると (Linux のログアウトなど)、失敗して戻ってくる
    #[cfg(not(windows))]
    if ended.is_err() {
        session_end::write_now();
    }
    ended
}

/// タイムライン `id` と、その中で使うグループ・マルチカメラ (入れ子も) の ID
fn used_sequences(p: &lemonteavideo_core::Project, id: &str) -> Vec<String> {
    let mut out = vec![id.to_string()];
    let mut i = 0;
    while i < out.len() {
        if let Some(s) = p.sequence(&out[i]) {
            for c in s.tracks.iter().flat_map(|t| t.clips.iter()) {
                if let lemonteavideo_core::ClipSource::Sequence { timeline_id, .. } = &c.source {
                    if !out.contains(timeline_id) {
                        out.push(timeline_id.clone());
                    }
                }
            }
        }
        i += 1;
    }
    out
}

fn save_png(out: &Path, img: &egui::ColorImage) {
    let [w, h] = img.resolution();
    let Ok(file) = std::fs::File::create(out) else { return };
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w as u32, h as u32);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    if let Ok(mut wr) = enc.write_header() {
        let bytes: Vec<u8> = img.pixels().iter().flat_map(|p| p.to_array()).collect();
        let _ = wr.write_image_data(&bytes);
    }
}


impl App {
    /// 音声編集を開いて、この窓を閉じる（曲のファイルを渡せば、それを開く。`--record` なら録音の画面）
    fn to_audio(&mut self, ctx: &egui::Context, arg: Option<&Path>) {
        match launch_sibling("lemonteavideo-daw", arg) {
            Ok(()) => {
                self.allow_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            Err(e) => self.message = e,
        }
    }

    /// 新しい版の確かめの結果 (はじめて呼んだときに 1 度だけ始める。環境設定でオフ・つながらない・まだ届いていないなら None)
    fn update_status(&mut self, ctx: &egui::Context) -> Option<update_check::Status> {
        if self.update.is_none() {
            // 自己テストでは問い合わせない (環境変数 LTV_UPDATE_TEST に版があれば、それが最新とみなして出す)
            let test = self.autotest.is_some();
            self.update = Some(match std::env::var("LTV_UPDATE_TEST") {
                Ok(v) if test => Some(update_check::Checker::fixed(&v)),
                _ => (edition::UPDATE_CHECK && self.prefs.update_check && !test).then(|| update_check::Checker::start(ctx)),
            });
        }
        self.update.as_ref()?.as_ref()?.get()
    }

    /// この版は、映像をいつも CPU で読む
    #[cfg(ltv_legacy)]
    fn decode_path_prefs(&mut self, _ui: &mut egui::Ui) {}

    /// 環境設定: 映像のデコードの経路。開いたときに、各経路で試験用の動画をデコードできるかを裏で確かめ、使えない経路は選べなくする
    #[cfg(not(ltv_legacy))]
    fn decode_path_prefs(&mut self, ui: &mut egui::Ui) {
        use lemonteavideo_media::hw::{self, DecodePath};
        ui.label(RichText::new(tr!("映像のデコード")).strong());
        if !self.decode_probing {
            self.decode_probing = true;
            let ctx = ui.ctx().clone();
            std::thread::spawn(move || {
                for k in hw::HwKind::ALL {
                    let _ = hw::probe(k, false);
                    ctx.request_repaint();
                }
            });
        }
        let cur = DecodePath::from_str(&self.prefs.decode_path);
        for p in DecodePath::ALL {
            let probed = p.kind().map(hw::probed);
            let (enabled, note) = match &probed {
                None => (true, String::new()),
                Some(None) => (false, tr!(" (確かめています...)").to_string()),
                Some(Some(Ok(()))) => (true, String::new()),
                Some(Some(Err(e))) => (false, tf!(" (この環境では使えません: {e})")),
            };
            if ui.add_enabled(enabled, egui::RadioButton::new(cur == p, format!("{}{note}", p.label()))).clicked() {
                self.prefs.decode_path = p.as_str().to_string();
            }
        }
        if let Some(k) = cur.kind() {
            if let Some(Err(_)) = hw::probed(k) {
                ui.label(RichText::new(tf!("選んでいる {} はこの環境では使えないため、CPU で読みます", k.label())).small().color(Color32::from_rgb(230, 160, 60)));
            }
        }
        // 画面の描画の API（起動したときの設定で決まる）
        let running = self.wgpu.as_ref().map(|rs| rs.adapter.get_info().backend);
        let want = if cur == DecodePath::Vulkan { lemonteavideo_render::gpu::wgpu::Backend::Vulkan } else { lemonteavideo_render::gpu::wgpu::Backend::Dx12 };
        let api = |b: lemonteavideo_render::gpu::wgpu::Backend| match b {
            lemonteavideo_render::gpu::wgpu::Backend::Vulkan => "Vulkan",
            lemonteavideo_render::gpu::wgpu::Backend::Dx12 => "DirectX 12",
            _ => tr!("そのほか"),
        };
        let mut text = String::from(
            tr!("GPU でデコード・縮小する方法です。自動では CUDA → DirectX 12 → Vulkan の順に使えるものを使い、どれも使えないときは CPU で読みます。DirectX 12・Vulkan は 4:2:0 の素材だけ (4:4:4 は CPU など)。途中で失敗した素材は CPU で開き直します。内蔵 GPU で画面を描いているときは、自動では DirectX 12・Vulkan を使わず CPU で読みます (使うときは DirectX 12 か Vulkan を選んでください)。表示が崩れるときは CPU を選んでください。全機能共通の設定で、次に開く素材から効きます。"),
        );
        text.push_str(&tf!("
画面の描画は Vulkan のときは Vulkan、それ以外は DirectX 12 (今: {})", running.map(api).unwrap_or("CPU")));
        if running.is_some_and(|r| r != want) {
            text.push_str(&tf!("。{} にするのは次に起動したときから", api(want)));
        }
        ui.label(RichText::new(text).small().weak());
    }

    /// 新しい空のプロジェクト（最初のタイムラインの色拡張・編集拡張は環境設定の既定）
    fn new_doc(&self) -> Doc {
        Doc::new_empty_ext(self.prefs.new_color_extended, self.prefs.new_edit_extended)
    }

    /// 開いたプロジェクトに環境設定の初期値を反映する
    fn apply_prefs(&mut self) {
        if let Some(d) = self.doc.as_mut() {
            d.new_color_extended = self.prefs.new_color_extended;
            d.new_edit_extended = self.prefs.new_edit_extended;
            d.layout_adjust = self.prefs.layout_adjust.then_some(self.prefs.layout_adjust_mode);
            d.linked = self.prefs.link_av;
            d.snapping = self.prefs.snapping;
            d.angle_cut_when_stopped = self.prefs.multicam_cut_when_stopped;
            d.marker_frames = self.prefs.marker_frames;
            d.roll_edit = self.prefs.roll_edit;
            d.roll_gap_clip = self.prefs.roll_gap_clip;
            d.roll_gap_multicam = self.prefs.roll_gap_multicam;
            d.audio_samples = self.prefs.audio_sample_edit;
        }
    }

    /// マルチカメラのクリップがあるタイムラインなら、マルチカメラ画面を開く
    fn auto_multicam(&mut self) {
        self.apply_prefs();
        self.update_multicam_open();
    }

    /// マルチカメラ（のシーケンス・クリップ）を編集中なら、マルチカメラ画面を開く
    fn update_multicam_open(&mut self) {
        if let Some(d) = &self.doc {
            self.multicam.open = d.seq().kind == lemonteavideo_core::SequenceKind::Multicam
                || d.seq().tracks.iter().flat_map(|t| t.clips.iter()).any(|c| matches!(c.source, lemonteavideo_core::ClipSource::Sequence { angle_id: Some(_), .. }));
        }
    }

    /// プロジェクトを開く。保存していない変更の自動保存があれば、どちらを開くか先に確かめる
    fn open(&mut self, path: &Path) {
        if self.autotest.is_none() {
            if let Some(e) = autosave::find_for(path) {
                self.restore_ask = Some((path.to_path_buf(), e));
                return;
            }
        }
        self.open_file(path);
    }

    /// 自動保存から復元する（元のプロジェクトの場所はそのまま。保存すると元のファイルに書く）
    fn restore(&mut self, e: &autosave::Entry) {
        match autosave::load(e) {
            Ok((p, source, r)) => {
                if self.large_allowed(&p, &e.file) {
                    self.restore_media(p, Opening::Autosave(e.file.clone(), source, r));
                }
            }
            Err(err) => {
                if let Some(url) = err.downcast_ref::<lemonteavideo_core::io::LoadError>().and_then(|le| le.download_url()) {
                    self.newer_app = Some((e.file.clone(), err.to_string(), url));
                }
                self.message = tf!("自動保存を開けません: {} ({err:#})", e.file.display());
            }
        }
    }

    /// 読み込んだプロジェクトの素材の中間ファイルがなければ、元のファイルから作り直してから開く (時間がかかるので別のスレッドで)
    fn restore_media(&mut self, mut p: lemonteavideo_core::Project, then: Opening) {
        use lemonteavideo_plugin::import;
        // 前に開こうとして作り直している途中のものは止める
        if let Some(r) = self.restoring.take() {
            r.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        if import::missing_count(&p) == 0 || self.autotest.is_some() {
            let notes = import::restore_missing(&mut p, &lemonteavideo_media::ffmpeg_exe::find());
            return self.finish_open(p, notes, then);
        }
        let state = Arc::new(Mutex::new(ConvertState { count: import::missing_count(&p), fraction: -1.0, ..Default::default() }));
        let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (tx, rx) = std::sync::mpsc::channel();
        let (st, cn) = (state.clone(), cancel.clone());
        std::thread::spawn(move || {
            let mut pr = ConvertProgress { state: st.clone(), cancel: cn };
            let notes = import::restore_missing_with(&mut p, &lemonteavideo_media::ffmpeg_exe::find(), &mut pr, &mut |i, n, name| {
                let mut s = st.lock().unwrap();
                (s.index, s.count, s.name, s.fraction) = (i, n, name.to_string(), -1.0);
                s.message.clear();
            });
            let _ = tx.send((p, notes));
        });
        self.restoring = Some(Restoring { state, cancel, rx, then });
    }

    /// 中間ファイルを作り直している間の画面。終わったら (止めたら、残りは作らずに) プロジェクトを開く
    fn restoring_dialog(&mut self, ctx: &egui::Context) {
        let Some(r) = self.restoring.as_ref() else { return };
        match r.rx.try_recv() {
            Ok((p, notes)) => {
                let r = self.restoring.take().unwrap();
                self.finish_open(p, notes, r.then);
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.restoring = None;
                self.message = tr!("開けません: 素材の変換の途中でエラーが起きました").into();
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => convert_modal(ctx, &r.state, &r.cancel, tr!("プロジェクトを開いています"), tr!("変換して読み込んだ素材の中間ファイルがないので、元のファイルから作り直しています")),
        }
    }

    fn finish_open(&mut self, p: lemonteavideo_core::Project, notes: Vec<String>, then: Opening) {
        self.release_audio();
        match then {
            Opening::File(path, r) => self.show_opened(&path, Doc::open(&path, p, r, notes)),
            Opening::Autosave(file, source, r) => {
                let mut d = Doc::loaded(p, source.clone(), r, notes);
                d.editor.dirty = true;
                if source.as_deref().is_some_and(|s| autosave::is_older_than(&file, s)) {
                    d.restored_from(std::fs::metadata(&file).and_then(|m| m.modified()).ok());
                }
                self.message = match &source {
                    Some(s) => tf!("自動保存から復元しました。保存すると {} に書きます", s.display()),
                    None => tr!("自動保存から復元しました (まだ保存していないプロジェクトです)").into(),
                };
                if let Some(s) = &source {
                    self.prefs.remember(s);
                }
                self.autosaver.adopt(file);
                self.set_doc(d);
                self.launcher = false;
                self.autosaves = None;
                self.apply_prefs();
                self.auto_multicam();
                self.ask_lost();
            }
        }
    }

    /// プロジェクトを開くダイアログ（最初は最近のプロジェクトのフォルダ、なければ既定の保存先）
    fn open_dialog(&self) -> rfd::FileDialog {
        let dir = self.prefs.recent.first().and_then(|p| Path::new(p).parent().map(Path::to_path_buf)).filter(|d| d.is_dir()).or_else(autosave::project_dir);
        let dlg = rfd::FileDialog::new().add_filter(tr!("プロジェクト (.ltvproj)"), &["ltvproj"]);
        match dir {
            Some(d) => dlg.set_directory(d),
            None => dlg,
        }
    }

    /// 自動保存の確認（開こうとしたプロジェクトに自動保存があった / 破棄の確認）
    fn autosave_dialogs(&mut self, ctx: &egui::Context) {
        let ago = |t: Option<std::time::SystemTime>| t.map(launcher::ago).unwrap_or_default();
        if let Some((path, e)) = self.restore_ask.clone() {
            let mut close = false;
            egui::Window::new(tr!("自動保存があります")).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
                ui.label(tf!("「{}」には、保存していない変更の自動保存があります。", e.name()));
                ui.label(RichText::new(tf!("自動保存: {}  /  保存したファイル: {}", ago(e.saved), ago(crate::file_check::modified(&path)))).small().weak());
                ui.label(RichText::new(tf!("自動保存のファイル: {}", e.file.display())).small().weak());
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button(tr!("自動保存から復元")).clicked() {
                        self.restore(&e);
                        close = true;
                    }
                    if ui.button(tr!("保存したファイルを開く")).on_hover_text(tr!("自動保存は残ります (起動時の選択画面から復元・削除できます)。このプロジェクトを編集すると、新しい自動保存で上書きされます")).clicked() {
                        self.open_file(&path);
                        close = true;
                    }
                    if ui.button(tr!("キャンセル")).clicked() {
                        close = true;
                    }
                });
            });
            if close {
                self.restore_ask = None;
            }
        }
        // 前回までに落ちた記録 (クラッシュレポート) があれば知らせる。自己テストでは、試験用の置き場所 (LEMONTEAVIDEO_CRASH_DIR) のときだけ
        if self.crash_reports.is_none() {
            let check = self.autotest.is_none() || std::env::var_os("LEMONTEAVIDEO_CRASH_DIR").is_some();
            self.crash_reports = Some(if check { lemonteavideo_media::crash::unseen() } else { Vec::new() });
        }
        if let Some(list) = self.crash_reports.clone().filter(|l| !l.is_empty()) {
            let mut close = false;
            egui::Window::new(tr!("クラッシュレポート")).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
                ui.set_max_width(560.0);
                ui.label(tf!("前回までに、不具合で止まった記録 (クラッシュレポート) が {} 件あります。", list.len()));
                ui.label(tr!("不具合を報告するときは、この文字のファイルを添えてください。プロジェクトや素材のパス (ユーザー名を含む) が入っていることがあるので、渡す前に中を見てください。"));
                ui.add_space(4.0);
                for p in list.iter().take(5) {
                    ui.label(RichText::new(p.display().to_string()).small().weak());
                }
                if list.len() > 5 {
                    ui.label(RichText::new(tf!("…ほか {} 件", list.len() - 5)).small().weak());
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.label(tr!("報告先:"));
                    ui.hyperlink(lemonteavideo_core::ISSUES_URL);
                });
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button(tr!("フォルダを開く")).on_hover_text(tr!("一番新しいレポートを選んだ状態でエクスプローラーを開きます")).clicked() {
                        lemonteavideo_ui::os_shell::show_file(&list[0]);
                    }
                    if ui.button(tr!("閉じる")).on_hover_text(tr!("次からはこれらのレポートを知らせません (ファイルは残ります)")).clicked() {
                        close = true;
                    }
                });
            });
            if close {
                lemonteavideo_media::crash::mark_seen();
                self.crash_reports = Some(Vec::new());
            }
        }
        if let Some((path, text, url)) = self.newer_app.clone() {
            let mut close = false;
            egui::Window::new(tr!("新しい版のプロジェクト")).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
                ui.set_max_width(520.0);
                ui.label(RichText::new(path.display().to_string()).small().weak());
                ui.add_space(4.0);
                ui.label(text);
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.label(tr!("入手先:"));
                    ui.hyperlink(url);
                });
                ui.add_space(6.0);
                if ui.button(tr!("閉じる")).clicked() {
                    close = true;
                }
            });
            if close {
                self.newer_app = None;
            }
        }
        if let Some(text) = self.load_blocked.clone() {
            let mut close = false;
            egui::Window::new(tr!("読み込みませんでした")).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
                ui.set_max_width(620.0);
                ui.label(text);
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button(tr!("環境設定を開く")).clicked() {
                        self.show_prefs = true;
                        self.prefs_page = 7;
                        close = true;
                    }
                    if ui.button(tr!("閉じる")).clicked() {
                        close = true;
                    }
                });
            });
            if close {
                self.load_blocked = None;
            }
        }
        if let Some(e) = self.discard_ask.clone() {
            let mut close = false;
            egui::Window::new(tr!("自動保存の破棄")).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
                ui.label(tf!("「{}」の自動保存 ({}) を削除します。元に戻せません。", e.name(), ago(e.saved)));
                ui.horizontal(|ui| {
                    if ui.button(tr!("削除する")).clicked() {
                        self.message = match std::fs::remove_file(&e.file) {
                            Ok(()) => tf!("自動保存を削除しました: {}", e.file.display()),
                            Err(err) => tf!("自動保存を削除できません: {err}"),
                        };
                        self.autosaves = None;
                        close = true;
                    }
                    if ui.button(tr!("キャンセル")).clicked() {
                        close = true;
                    }
                });
            });
            if close {
                self.discard_ask = None;
            }
        }
    }

    /// 裏で読んだ VR のメタデータ（`read_vr_marks`）を素材に入れる
    fn take_vr_marks(&mut self) {
        let Some((id, rx)) = &self.vr_marks else { return };
        loop {
            match rx.try_recv() {
                Ok((media, path, vr)) => {
                    if let Some(d) = self.doc.as_mut().filter(|d| d.id == *id) {
                        d.editor.register_vr(&media, &path, vr);
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => return,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => break,
            }
        }
        self.vr_marks = None;
    }

    fn show_opened(&mut self, path: &Path, d: Doc) {
        {
            {
                lemonteavideo_media::crash::set_context(tr!("プロジェクト"), path.display().to_string());
                // どちらもその場で調べて数える (`file_check` は少し前の答えを返すことがあり、つないだばかりのドライブで数が合わない)
                let po = lemonteavideo_render::proxy_only_count(&d.editor.project, |p| Path::new(p).exists());
                let missing = lemonteavideo_core::io::missing_media(&d.editor.project).len().saturating_sub(po);
                let mut note = String::new();
                if po > 0 {
                    note += &tf!(" / 元素材がない {po} 個はプロキシで編集します (書き出しは元素材のある PC で)");
                }
                if missing > 0 {
                    note += &tf!(" / 見つからない素材 {missing} 個");
                }
                let luts = lemonteavideo_core::io::missing_luts(&d.editor.project).len();
                if luts > 0 {
                    note += &tf!(" / 見つからない LUT {luts} 個 (LUT なしで描きます)");
                }
                if let Some(w) = d.audio.as_ref().and_then(|a| a.warning.as_ref()) {
                    note += &format!(" / {}", w.replace('\n', " / "));
                }
                // 協力者から受け取った (返してもらった) プロジェクトに、AI が作ったプラグインが入っていれば信頼するか聞く (`plugin_trust_ui`)
                if d.editor.project.collaboration.is_some() && let Some(dir) = path.parent() && self.plugins.trust.offer_packages(dir) > 0 {
                    note += tr!(" / 協力者の AI が作ったプラグインが入っています (確認の画面)");
                }
                self.message = tf!("開きました: {}{}{note}", path.display(), if d.audio.is_none() { tr!(" (音声デバイスなし)") } else { "" });
                self.vr_marks = read_vr_marks(&d);
                self.set_doc(d);
                self.launcher = false;
                if self.autotest.is_none() {
                    self.prefs.remember(path);
                }
                self.auto_multicam();
                self.ask_lost();
            }
        }
    }

    /// 開いたプロジェクトに見つからない素材があれば、一覧の窓を出して、移した先のフォルダから探せるようにする
    /// （協力者に渡した、素材本体のない環境は除く。`relink::lost`）。ほかの自己テストでは出さない
    fn ask_lost(&mut self) {
        if self.autotest.as_ref().is_some_and(|a| a.relink.is_none()) {
            return;
        }
        let Some(doc) = &self.doc else { return };
        let ids: Vec<String> = lemonteavideo_core::relink::lost(&doc.editor.project, &|p| Path::new(p).exists()).iter().map(|m| m.id.clone()).collect();
        self.relink.open(doc, &ids);
    }

    /// 環境設定で読み込みをオフにしている 16K・32K のものがないか。あれば案内の窓を出して false（今開いているものも、ファイル・自動保存もそのまま）
    fn large_allowed(&mut self, p: &lemonteavideo_core::Project, file: &Path) -> bool {
        match lemonteavideo_media::large::check_project(p) {
            Ok(()) => true,
            Err(e) => {
                self.message = tf!("読み込みをオフにしている解像度のため開きません: {}", file.display());
                self.load_blocked = Some(format!("{}\n{e}", file.display()));
                false
            }
        }
    }

    fn open_file(&mut self, path: &Path) {
        match lemonteavideo_core::io::load(path) {
            Ok((p, r)) => {
                if self.large_allowed(&p, path) {
                    self.restore_media(p, Opening::File(path.to_path_buf(), r));
                }
            }
            Err(e) => {
                // 新しい版で保存したプロジェクト: 入手先のリンクを出す窓で知らせる
                if let Some(url) = e.download_url() {
                    self.newer_app = Some((path.to_path_buf(), e.to_string(), url));
                }
                self.message = tf!("開けません: {} ({e})", path.display());
            }
        }
    }

    fn save_as(&mut self) {
        let Some(doc) = self.doc.as_mut() else { return };
        let name = doc.path.as_ref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| tr!("プロジェクト.ltvproj").into());
        // 最初に開く場所: 保存したことがあればそのフォルダ、なければ既定の保存先 (ドキュメント\LemonTea Video Tool)
        let dir = doc.path.as_ref().and_then(|p| p.parent().map(Path::to_path_buf)).filter(|d| d.is_dir()).or_else(autosave::project_dir);
        let mut dlg = rfd::FileDialog::new().add_filter(tr!("プロジェクト (.ltvproj)"), &["ltvproj"]).set_file_name(name);
        if let Some(d) = dir {
            dlg = dlg.set_directory(d);
        }
        if let Some(p) = dlg.save_file() {
            self.message = match doc.save_as(p.clone()) {
                Ok(()) => {
                    self.prefs.remember(&p);
                    tf!("保存しました: {}", p.display())
                }
                Err(e) => tf!("保存できません: {e:#}"),
            };
        }
    }

    fn save(&mut self) {
        let Some(doc) = self.doc.as_mut() else { return };
        if doc.path.is_none() {
            return self.save_as();
        }
        self.message = match doc.save() {
            Ok(()) => tr!("保存しました").into(),
            Err(e) => tf!("保存できません: {e:#}"),
        };
    }

    /// 素材を読み込む。プロキシのファイルらしいものがあれば、先に確かめる画面を出す（OK のときだけ読み込む）
    /// OS からドラッグしているファイルを置いたときの枠の中身。プロジェクトの素材と同じファイルはその情報で、
    /// ほかは別のスレッドで調べる（調べ終えるまでは 1 つ 5 秒、拡張子が音声なら映像なしとして出す）
    fn file_ghost(&mut self, paths: &[PathBuf], ctx: &egui::Context) -> timeline_ui::DropGhost {
        let abs = |p: &PathBuf| std::path::absolute(p).unwrap_or_else(|_| p.clone());
        let known = |p: &PathBuf| -> Option<state::PlaceItem> {
            let a = abs(p);
            let m = self.doc.as_ref()?.editor.project.media.iter().find(|m| m.info.is_some() && Path::new(&m.path) == a)?;
            Some(ghost_item(&a, m.info.as_ref()?, Some(m)))
        };
        let mut items: Vec<Option<state::PlaceItem>> = paths.iter().map(known).collect();
        if items.iter().any(|i| i.is_none()) {
            if self.ghost_probe.as_ref().is_none_or(|(k, _)| k.as_slice() != paths) {
                let slot: Arc<Mutex<Option<timeline_ui::DropGhost>>> = Default::default();
                let (files, out, c) = (paths.to_vec(), slot.clone(), ctx.clone());
                std::thread::spawn(move || {
                    // 読めないファイルは置かれないので数えない
                    let got: Vec<state::PlaceItem> = files
                        .iter()
                        .filter_map(|f| {
                            // プラグインで読むファイルは、調べるだけで変換が始まってしまうので、仮の長さで出す
                            let plain = match lemonteavideo_plugin::import::claim(f) {
                                None => true,
                                Some((_, c)) => c == lemonteavideo_plugin::import::Claim::Fallback && lemonteavideo_media::probe::readable(f),
                            };
                            if !plain {
                                return Some(ghost_unknown(f));
                            }
                            let (p, i) = Doc::probe_files(std::slice::from_ref(f)).ok()?.pop()?;
                            Some(ghost_item(&p, &i, None))
                        })
                        .collect();
                    *out.lock().unwrap() = Some(ghost_of(&got));
                    c.request_repaint();
                });
                self.ghost_probe = Some((paths.to_vec(), slot));
            }
            if let Some(g) = self.ghost_probe.as_ref().and_then(|(_, r)| r.lock().unwrap().clone()) {
                return g;
            }
            for (i, p) in items.iter_mut().zip(paths) {
                if i.is_none() {
                    *i = Some(ghost_unknown(p));
                }
            }
        }
        ghost_of(&items.into_iter().flatten().collect::<Vec<_>>())
    }

    fn request_import(&mut self, files: Vec<PathBuf>, then: ImportThen) {
        if self.doc.is_none() {
            // 開いているプロジェクトがない (開けなかった・自動保存の確認をやめた): 新しいプロジェクトに読み込む
            self.new_project();
        }
        let names: Vec<String> = files
            .iter()
            .filter(|p| lemonteavideo_core::io::looks_like_proxy_file(p))
            .map(|p| p.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default())
            .collect();
        if names.is_empty() {
            self.run_import(files, then);
        } else {
            self.pending_import = Some(PendingImport { files, then, names });
        }
    }

    /// ファイルを調べ、初めての動画でタイムライン設定を合わせると画像が元の画素より大きく拡大されるなら確かめてから読み込む
    fn run_import(&mut self, files: Vec<PathBuf>, then: ImportThen) {
        // 素材の読み込みのプラグイン (LTV) で読むファイルがあれば、値・曲を聞くもの (`import_ask_dialog`) は聞いてから、
        // 別のスレッドで変換して読み込む (`converting_dialog`)
        if self.doc.is_some() && self.converting.is_none() && self.import_ask.is_none() {
            use lemonteavideo_plugin::import::{Claim, Request, claim};
            let mut jobs = Vec::new();
            let mut queue = std::collections::VecDeque::new();
            let mut plugin_used = false;
            for f in &files {
                match claim(f) {
                    Some((p, Claim::Yes)) => match Request::unattended(f, &p) {
                        Ok(r) => {
                            plugin_used = true;
                            jobs.push(import_ui::Job::Plugin(r));
                        }
                        Err(e) => {
                            self.message = format!("{}: {e}", f.display());
                            return;
                        }
                    },
                    Some((p, Claim::Ask)) => queue.push_back(import_ui::Asking::new(f.clone(), p, false)),
                    Some((p, Claim::Fallback)) if !lemonteavideo_media::probe::readable(f) => queue.push_back(import_ui::Asking::new(f.clone(), p, true)),
                    _ => jobs.push(import_ui::Job::Plain(f.clone())),
                }
            }
            if !queue.is_empty() {
                let count = queue.len();
                self.import_ask = Some(ImportAsk { then, jobs, queue, count, shot: false });
                return;
            }
            if plugin_used {
                self.converting = Some(Converting::start(jobs, then));
                return;
            }
        }
        let Some(doc) = self.doc.as_mut() else { return };
        let probed = match Doc::probe_files(&files) {
            Ok(p) => p,
            Err(e) => {
                self.message = e;
                return;
            }
        };
        // 環境設定で読み込みをオフにしている 16K・32K の動画は外す (ほかのファイルは読み込む)
        let (probed, blocked) = lemonteavideo_media::large::Allowed { k16: self.prefs.load_16k, k32: self.prefs.load_32k }.split(probed);
        if blocked.is_some() {
            self.load_blocked = blocked;
            if probed.is_empty() {
                self.message = tr!("読み込みをオフにしている解像度の動画のため、読み込みませんでした").into();
                return;
            }
        }
        if let Some(plan) = doc.first_video_match(&probed).filter(|m| m.upscaled_images > 0) {
            self.pending_match = Some(PendingMatch { probed, then, plan });
            return;
        }
        self.finish_import(probed, then, state::MatchChoice::Adjust);
    }

    fn finish_import(&mut self, probed: Vec<(PathBuf, lemonteavideo_core::MediaInfo)>, then: ImportThen, choice: state::MatchChoice) {
        let files: Vec<PathBuf> = probed.iter().map(|p| p.0.clone()).collect();
        match then {
            ImportThen::Add => {
                let Some(doc) = self.doc.as_mut() else { return };
                match doc.import_probed(probed, choice) {
                    Ok(ids) => {
                        self.message = tf!("{} 件の素材を追加しました", ids.len());
                        self.media.select(ids.first().cloned());
                    }
                    Err(e) => self.message = e,
                }
            }
            ImportThen::PlaceAt { at, row } => {
                let Some(doc) = self.doc.as_mut() else { return };
                self.message = match doc.import_probed(probed, choice) {
                    Ok(ids) => {
                        // 落とした位置から横に並べて隙間なく置く (置くのは 1 回の「元に戻す」で戻る。素材パネルから複数をドラッグしたときと同じ)
                        let sources = ids.iter().map(|id| lemonteavideo_core::ClipSource::Media { media_id: id.clone(), stream_index: None }).collect();
                        match doc.place_many_into(sources, doc.snap(at), row.clone()) {
                            Ok((placed, Some(e))) => tf!("{placed} 個をタイムラインに置きました ({e})"),
                            Ok((placed, None)) => tf!("{placed} 個をタイムラインに置きました"),
                            Err(e) => e,
                        }
                    }
                    Err(e) => e,
                };
            }
            ImportThen::Place => {
                let Some(doc) = self.doc.as_mut() else { return };
                self.message = match doc.import_probed(probed, choice).and_then(|ids| {
                    doc.seek(0.0);
                    doc.place(lemonteavideo_core::ClipSource::Media { media_id: ids[0].clone(), stream_index: None })
                }) {
                    Ok(()) => tf!("開きました: {}", files.first().map(|p| p.display().to_string()).unwrap_or_default()),
                    Err(e) => e,
                };
            }
        }
    }

    /// プロジェクトの素材（先頭が同期の基準）から、マルチカメラのグループを作り始める（音声での同期は別スレッド）
    fn start_multicam(&mut self, ids: Vec<String>) {
        let Some(doc) = self.doc.as_ref() else { return };
        if ids.len() < 2 {
            self.message = tr!("マルチカメラには 2 つ以上の素材を選んでください").into();
            return;
        }
        if self.building.is_some() {
            self.message = tr!("別のマルチカメラを作成中です。終わるか中止してから作ってください").into();
            return;
        }
        let project = doc.editor.project.clone();
        let info: Vec<(String, f64)> = ids
            .iter()
            .map(|id| (state::media_name(&project, id), project.media(id).and_then(|m| m.info.as_ref()).map(|i| i.duration.as_f64()).unwrap_or(0.0)))
            .collect();
        let result = Arc::new(Mutex::new(None));
        let progress = Arc::new(Mutex::new(vec![0.0; ids.len()]));
        let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (r2, p2, c2) = (result.clone(), progress.clone(), cancel.clone());
        std::thread::spawn(move || {
            let r = lemonteavideo_media::builder::plan_multicam(&project, &ids, &c2, &|i, s| {
                if let Some(v) = p2.lock().unwrap().get_mut(i) {
                    *v = s;
                }
            })
            .map_err(|e| e.to_string());
            *r2.lock().unwrap() = Some(r);
        });
        self.building = Some(Building { result, started: Instant::now(), files: info, progress, cancel });
    }

    fn poll_building(&mut self, ctx: &egui::Context) {
        let Some(b) = &self.building else { return };
        let done = b.result.lock().unwrap().take();
        match done {
            None => {
                egui::Window::new(tr!("マルチカメラを作成中")).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
                    let cancelling = b.cancel.load(std::sync::atomic::Ordering::Relaxed);
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(if cancelling { tr!("中止しています...").to_string() } else { tf!("{} 本の音声で同期しています... ({:.0} 秒)", b.files.len(), b.started.elapsed().as_secs_f64()) });
                    });
                    let prog = b.progress.lock().unwrap().clone();
                    for ((name, dur), done) in b.files.iter().zip(prog) {
                        let frac = if *dur > 0.0 { (done / dur).min(1.0) as f32 } else { 0.0 };
                        ui.add(egui::ProgressBar::new(frac).desired_width(420.0).text(format!("{name}  {:.0}%", frac * 100.0)));
                    }
                    ui.add_space(4.0);
                    if ui
                        .add_enabled(!cancelling, egui::Button::new(tr!("中止して手動で合わせる")))
                        .on_hover_text(tr!("自動同期をやめ、全アングルを 0 秒に揃えて作成します。「同期と音声の調整」で波形を見ながら合わせられます"))
                        .clicked()
                    {
                        b.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
                    }
                });
                ctx.request_repaint_after(std::time::Duration::from_millis(200));
            }
            Some(Ok(plan)) => {
                self.building = None;
                let Some(doc) = self.doc.as_mut() else { return };
                let n = doc.editor.project.sequences.iter().filter(|s| s.kind == lemonteavideo_core::SequenceKind::Multicam).count() + 1;
                let name = tf!("マルチカメラ {n}");
                let mark = doc.editor.undo_mark();
                let cmd = lemonteavideo_core::command::Command::CreateMulticam { name: name.clone(), angles: plan.angles.clone(), settings: Some(plan.settings.clone()) };
                match doc.apply(cmd) {
                    Ok(o) => {
                        let mc = o.created[0].clone();
                        // 今のタイムラインが空なら、そのまま先頭に置く
                        let empty = doc.seq().tracks.iter().all(|t| t.clips.is_empty());
                        let mut placed = false;
                        let mut text = tf!("グループ「{name}」を作りました");
                        if empty {
                            let first = doc.editor.project.sequence(&mc).and_then(|s| s.angle_tracks().find(|t| t.kind == lemonteavideo_core::TrackKind::Video).map(|t| t.id.clone()));
                            doc.seek(0.0);
                            match doc.place(lemonteavideo_core::ClipSource::Sequence { timeline_id: mc, angle_id: first, audio_mode: lemonteavideo_core::MulticamAudioMode::Mixed }) {
                                Ok(()) => {
                                    placed = true;
                                    // 作るのと置くのを、1 回の「元に戻す」で
                                    doc.editor.join_undo(mark);
                                    text += tr!("。タイムラインに置きました");
                                    doc.zoom_to_fit(1200.0);
                                }
                                Err(e) => text += &tf!(" (タイムラインに置けません: {e})"),
                            }
                        } else {
                            text += tr!("。「プロジェクト」パネルの「グループ」からタイムラインへドラッグして置いてください");
                        }
                        if !plan.warnings.is_empty() {
                            text += &format!(" / {}", plan.warnings.join(" / "));
                        }
                        self.message = text;
                        // 自動同期を中止した・信頼度が低い場合は、調整の画面を開く
                        // (調整の画面は再生位置のマルチカメラを対象にするので、置いていないときに開くと別のマルチカメラを動かしてしまう)
                        if plan.sync_cancelled || plan.low_confidence {
                            if placed {
                                self.mc_adjust.open = true;
                            } else {
                                self.message += tr!(" / 置いたあと、その上に再生位置を合わせて「表示 → マルチカメラの同期と音声の調整」で同期位置を合わせてください");
                            }
                        }
                    }
                    Err(e) => self.message = tf!("作成できません: {e}"),
                }
                self.shown = None;
                self.update_multicam_open();
            }
            Some(Err(e)) => {
                self.message = tf!("作成できません: {e}");
                self.building = None;
            }
        }
    }

    fn menu(&mut self, ui: &mut egui::Ui) {
        egui::MenuBar::new().ui(ui, |ui| {
            ui.menu_button(tr!("ファイル"), |ui| {
                if ui.button(tr!("新規プロジェクト")).clicked() {
                    self.replace_doc(Replace::New);
                    ui.close();
                }
                if ui.button(tr!("開く...")).clicked() {
                    ui.close();
                    if let Some(p) = self.open_dialog().pick_file() {
                        self.replace_doc(Replace::Open(p));
                    }
                }
                if ui.button(tr!("書き出しのキューを開く")).on_hover_text(tr!("書き出しのキューの画面を別の窓で開きます。いくつものプロジェクトのタイムラインを、入れた順に書き出します")).clicked() {
                    ui.close();
                    if let Err(e) = export_queue::launch() {
                        self.message = e;
                    }
                }
                ui.separator();
                if ui.button(tr!("保存 (Ctrl+S)")).clicked() {
                    ui.close();
                    self.save();
                }
                if ui.button(tr!("名前を付けて保存...")).clicked() {
                    ui.close();
                    self.save_as();
                }
                ui.separator();
                if ui.button(tr!("素材を読み込む...")).on_hover_text(tr!("動画・音声・画像をプロジェクトに追加 (ウィンドウへのドロップでも可)")).clicked() {
                    ui.close();
                    if let Some(ps) = rfd::FileDialog::new().add_filter(tr!("素材"), &media_extensions()).add_filter(tr!("すべてのファイル"), &["*"]).pick_files() {
                        self.request_import(ps, ImportThen::Add);
                    }
                }
                // プロキシのない動画をまとめて作る (以前は素材パネルの上のボタン。個別には素材を右クリック)
                if let Some(doc) = self.doc.as_ref() {
                    // 実際に作るもの (元素材があってプロキシのファイルがない動画) と同じ数え方 (元素材が見つからない素材は作れないので数えない)
                    let need = doc.editor.project.media.iter().filter(|m| proxy_ui::needs_proxy(m)).count();
                    if ui
                        .add_enabled(need > 0, egui::Button::new(tf!("プロキシをまとめて作成 ({need})")))
                        .on_hover_text(tr!("プロキシのない動画すべてのプロキシを作る (素材のフォルダの Proxies に保存)。個別には素材を右クリック"))
                        .on_disabled_hover_text(tr!("プロキシのない動画はありません"))
                        .clicked()
                    {
                        ui.close();
                        self.message = self.proxies.start(doc, None);
                    }
                    // 移した素材をまとめて直す (選んだものだけ・1 つずつは素材を右クリック)
                    let lost = relink_ui::lost(&doc.editor.project);
                    if ui
                        .add_enabled(!lost.is_empty(), egui::Button::new(tf!("見つからない素材をフォルダから探す... ({})", lost.len())))
                        .on_hover_text(tr!("移した素材・名前の変わった素材を、選んだフォルダの中 (下のフォルダも) から探して、まとめて場所を直す。選んだものだけ・1 つずつは素材を右クリック"))
                        .on_disabled_hover_text(tr!("見つからない素材はありません"))
                        .clicked()
                    {
                        ui.close();
                        self.relink.pick_folder(ui.ctx(), doc, &lost);
                    }
                }
                if ui.add_enabled(self.doc.is_some(), egui::Button::new(tr!("書き出し... (Ctrl+E)"))).clicked() {
                    ui.close();
                    self.export.open = true;
                }
                if let Some(doc) = self.doc.as_mut() {
                    if ui.button(tr!("HTML に書き出す...")).on_hover_text(tr!("今のタイムライン (描いているときは、そのアニメーション) を、ブラウザーで見られるページのフォルダにする")).clicked() {
                        ui.close();
                        doc.open_html = Some(html_target(doc));
                    }
                }
                if ui.add_enabled(self.doc.is_some(), egui::Button::new(tr!("チャプターを書き出す..."))).on_hover_text(tr!("マーカーを、動画サイトのチャプター・FFMETADATA・Matroska チャプター XML・テキスト・CSV で保存する")).clicked() {
                    ui.close();
                    self.chapters.open = true;
                }
                if ui
                    .add_enabled(self.doc.is_some(), egui::Button::new(tr!("協力者に渡す...")))
                    .on_hover_text(tr!("プロジェクトと、プロキシのある動画はプロキシ、ほかの素材 (音声・画像など) をまとめた ZIP (無圧縮) を作る。
「プロキシがある場合でも、動画素材の本体も入れる」で、動画の元の素材も渡せる (ZIP でも、指定フォルダにコピーでも)"))
                    .clicked()
                {
                    ui.close();
                    if let Some(doc) = self.doc.as_ref() {
                        if let Some(m) = self.package.open(doc, package_ui::Which::Handover) {
                            self.message = m;
                        }
                    }
                }
                let received = self.doc.as_ref().is_some_and(|d| d.editor.project.collaboration.is_some());
                if ui
                    .add_enabled(received, egui::Button::new(tr!("協力依頼者に返す...")))
                    .on_hover_text(tr!("プロジェクトと、足した素材をまとめた無圧縮の ZIP を作る (指定フォルダにコピーも選べる)。
プラグインやフォントを足したときは、その一覧を書いたテキストも入れる"))
                    .on_disabled_hover_text(tr!("「協力者に渡す」で受け取ったプロジェクトを開いているときに使えます"))
                    .clicked()
                {
                    ui.close();
                    if let Some(doc) = self.doc.as_ref() {
                        if let Some(m) = self.package.open(doc, package_ui::Which::GiveBack) {
                            self.message = m;
                        }
                    }
                }
                ui.separator();
                if ui.button(tr!("タイムライン設定...")).clicked() {
                    ui.close();
                    self.seq_settings = self.doc.as_ref().map(|d| d.seq().settings.clone());
                }
                if ui.button(tr!("環境設定...")).clicked() {
                    ui.close();
                    self.show_prefs = true;
                }
                if edition::PLUGINS && ui.button(tr!("プラグイン...")).on_hover_text(tr!("OpenFX・CLAP・VST3・LTV のプラグインの一覧・有効 / 無効・探すフォルダ")).clicked() {
                    ui.close();
                    self.plugins.open = true;
                }
            });
            ui.menu_button(tr!("編集"), |ui| {
                let Some(doc) = self.doc.as_mut() else { return };
                if ui.add_enabled(doc.editor.can_undo(), egui::Button::new(tr!("元に戻す (Ctrl+Z)"))).clicked() {
                    doc.undo();
                    ui.close();
                }
                if ui.add_enabled(doc.editor.can_redo(), egui::Button::new(tr!("やり直し (Ctrl+Y)"))).clicked() {
                    doc.redo();
                    ui.close();
                }
                // アニメーションを描いている間は、見えていないタイムラインを変えるものを出さない
                if self.draw.is_open() {
                    return;
                }
                ui.separator();
                if ui.button(tr!("再生位置で分割 (S)")).clicked() {
                    let _ = doc.split_at_playhead();
                    ui.close();
                }
                if ui.button(tr!("選択したクリップを削除 (Delete)")).clicked() {
                    let _ = doc.delete_selected();
                    ui.close();
                }
                if ui.button(tr!("削除して詰める (Shift+Delete)")).clicked() {
                    let _ = doc.ripple_delete_selected();
                    ui.close();
                }
                if ui.button(tr!("無音の区間をまとめて切る...")).on_hover_text(tr!("タイムラインの音声から決めた長さ以上の無音を探して一覧にし、選んだ区間を切って詰める")).clicked() {
                    self.silence.open = true;
                    ui.close();
                }
                if ui.button(tr!("文字を追加 (Ctrl+T)")).clicked() {
                    let _ = doc.add_text();
                    ui.close();
                }
                if ui.button(tr!("マーカーを追加 (M)")).clicked() {
                    let _ = doc.add_marker();
                    ui.close();
                }
                if ui.button(tr!("マーカーの管理...")).on_hover_text(tr!("マーカーを表で一覧して名前・色を変える。貼り付けたセトリなどの行を、ある色のマーカーへ時刻順に名前として付ける")).clicked() {
                    self.markers.open = true;
                    ui.close();
                }
                ui.separator();
                if ui.button(tr!("映像トラックを追加")).clicked() {
                    let _ = timeline_ui::add_track(doc, lemonteavideo_core::TrackKind::Video);
                    ui.close();
                }
                if ui.button(tr!("音声トラックを追加")).clicked() {
                    let _ = timeline_ui::add_track(doc, lemonteavideo_core::TrackKind::Audio);
                    ui.close();
                }
                ui.separator();
                ui.checkbox(&mut doc.snapping, tr!("スナップ (Alt で一時的に無効)"));
            });
            ui.menu_button(tr!("表示"), |ui| {
                ui.checkbox(&mut self.multicam.open, tr!("マルチカメラ画面 (F2)"));
                ui.checkbox(&mut self.mc_adjust.open, tr!("マルチカメラの同期と音声の調整"));
                ui.menu_button(tr!("レイアウト"), |ui| self.layout_menu(ui));
                if ui
                    .checkbox(&mut self.prefs.timeline_thumbs, tr!("タイムラインのクリップにサムネイルを表示"))
                    .on_hover_text(tr!("映像トラックのクリップに素材のフレームを並べて表示します (プロキシがあればプロキシから作ります)"))
                    .changed()
                {
                    self.prefs.save();
                }
                if ui.checkbox(&mut self.prefs.preview_dots, tr!("プレビューをドットバイドットで表示")).changed() {
                    self.preview_dots = Default::default();
                    self.prefs.save();
                }
                let Some(doc) = self.doc.as_mut() else { return };
                if doc.editor.project.media.iter().any(|m| m.proxy.is_some()) && ui.checkbox(&mut doc.use_proxy, tr!("プレビューをプロキシで表示")).on_hover_text(tr!("プレビューの下の「プロキシ ON / OFF」のボタンと同じです (起動のたびに ON に戻ります)")).changed() {
                    doc.dots_proxy.picked(doc.use_proxy);
                    self.shown = None;
                }
                if ui.button(tr!("タイムライン全体を表示")).clicked() {
                    doc.zoom_to_fit(self.timeline.area_w.max(400.0) as f64);
                    ui.close();
                }
                let tls: Vec<(String, String)> = doc.editor.project.sequences.iter().filter(|s| s.kind == lemonteavideo_core::SequenceKind::Timeline).map(|s| (s.id.clone(), s.name.clone())).collect();
                if tls.len() > 1 {
                    ui.separator();
                    for (id, name) in tls {
                        if ui.selectable_label(doc.seq_id == id, tf!("タイムライン: {name}")).clicked() {
                            doc.switch_seq(&id);
                            self.shown = None;
                            ui.close();
                        }
                    }
                }
            });
            ui.menu_button(tr!("ヘルプ"), |ui| {
                if ui.button(tr!("キー操作の一覧 (F1)")).clicked() {
                    ui.close();
                    self.show_shortcuts = true;
                }
                if ui.button(tr!("ライセンスと謝辞...")).clicked() {
                    ui.close();
                    self.show_credits = true;
                }
            });
        });
    }

    /// 表示 > レイアウト
    fn layout_menu(&mut self, ui: &mut egui::Ui) {
        use layout::Panel;
        let l = &mut self.layout;
        ui.checkbox(&mut l.locked, tr!("レイアウトをロック")).on_hover_text(tr!("ロック中はパネルを動かしたり別窓に出したりできません (境目のドラッグで大きさは変えられます)
外すと、パネルの名前のタブをドラッグして画面の端やほかのパネルの横へ動かせます。タブの右クリックで別窓に出せます"));
        ui.separator();
        if ui.button(tr!("既定のレイアウトに戻す")).clicked() {
            l.reset(layout::default_dock());
            ui.close();
        }
        if ui.button(tr!("タイムラインを左に縦長に置く")).clicked() {
            l.reset(layout::vertical_timeline_dock(true));
            ui.close();
        }
        if ui.button(tr!("タイムラインを右に縦長に置く")).clicked() {
            l.reset(layout::vertical_timeline_dock(false));
            ui.close();
        }
        if ui.button(tr!("カラー用 (プレビュー・スコープ・カラー)")).on_hover_text(tr!("色の調整に向いた配置にします (上にプレビューとスコープ、下にカラーのパネル)")).clicked() {
            l.reset(layout::color_dock());
            ui.close();
        }
        ui.separator();
        for (p, show, hide) in [(Panel::Scopes, tr!("スコープを出す"), tr!("スコープをしまう")), (Panel::Color, tr!("カラーのパネルを出す"), tr!("カラーのパネルをしまう"))] {
            if l.contains(p) {
                if ui.button(hide).clicked() {
                    l.hide(p);
                    ui.close();
                }
            } else if ui.button(show).clicked() {
                l.show(p);
                ui.close();
            }
        }
        ui.separator();
        if l.contains(Panel::Multicam) {
            if ui.button(tr!("マルチカメラ画面をプレビューの横に戻す")).clicked() {
                l.merge_multicam();
                ui.close();
            }
        } else if ui.button(tr!("マルチカメラ画面を別のパネルにする")).on_hover_text(tr!("プレビューと別のパネルにして、別の場所や別窓に置けるようにします")).clicked() {
            l.separate_multicam();
            ui.close();
        }
        if ui.add_enabled(!l.floats.is_empty(), egui::Button::new(tr!("別窓をすべてメインの窓に戻す"))).clicked() {
            l.unfloat_all();
            ui.close();
        }
    }

    /// 確認の画面 (終了・新規・開く・自動保存) や、後ろを隠す画面 (「ようこそ」など) が出ている。その間は、後ろの編集をしない
    fn asking(&self, ctx: &egui::Context) -> bool {
        self.confirm_close || self.closing.is_some() || self.confirm_replace.is_some() || self.restore_ask.is_some() || self.discard_ask.is_some() || ctx.memory(|m| m.top_modal_layer().is_some())
            || self.pending_import.is_some() || self.pending_match.is_some() || self.converting.is_some() || self.restoring.is_some() || self.import_ask.is_some()
    }

    /// MIDI キーボードやパッドで押されたもの
    fn midi_keys(&mut self, ctx: &egui::Context) {
        // （起動画面では、機器を開かない。このあと開く音声編集などのもの。環境設定を開いている間は、押して決められるように）
        if self.launcher {
            if self.show_prefs {
                self.midi.tick(ctx, false, false, true);
            } else {
                self.midi.release();
            }
            return;
        }
        if !self.show_prefs {
            self.midi.close();
        }
        let free = !dialog_win::in_use(ctx) && !self.draw.is_open() && !self.asking(ctx);
        let playing = self.doc.as_ref().is_some_and(|d| d.playing);
        for (t, at) in self.midi.tick(ctx, free, playing, self.show_prefs) {
            let Some(doc) = self.doc.as_mut() else { continue };
            // （押してからの時間は、1 つずつ数える。前のものの編集にかかった分も入るように）
            if let Some(m) = self.midi.play(doc, t, midi_ui::ago(at)) {
                self.message = m;
            }
        }
        if let Some(m) = self.midi.window(ctx) {
            self.message = m;
        }
        self.multicam.keys = self.midi.names(self.multicam.angle_count());
    }

    fn keyboard(&mut self, ctx: &egui::Context) {
        if self.asking(ctx) || ctx.egui_wants_keyboard_input() {
            return;
        }
        if ctx.input(|i| i.key_pressed(egui::Key::F1)) {
            self.show_shortcuts = !self.show_shortcuts;
        }
        let Some(doc) = self.doc.as_mut() else { return };
        let mut msg: Option<String> = None;
        let mods = ctx.input(lemonteavideo_ui::key_modifiers);
        let (ctrl, shift, alt) = (mods.command, mods.shift, mods.alt);
        let pressed = |k: egui::Key| ctx.input(|i| i.key_pressed(k));
        // アニメーションを描いている間は、保存と書き出しのほかは、作画のキー
        if self.draw.keys(ctx, doc, &mut self.prefs.draw) {
            if ctrl && pressed(egui::Key::S) {
                if shift { self.save_as() } else { self.save() }
            }
            if ctrl && pressed(egui::Key::E) {
                self.export.open = true;
            }
            return;
        }
        if pressed(egui::Key::Space) {
            let p = !doc.playing;
            doc.set_playing(p);
        }
        // J: 巻き戻し再生 / K: 停止 / L: 再生。続けて押すと 2 倍・4 倍・8 倍と速くなる
        if !ctrl && pressed(egui::Key::L) {
            let sp = if doc.playing && doc.speed >= 1.0 { (doc.speed * 2.0).min(8.0) } else { 1.0 };
            doc.set_speed(sp);
            doc.set_playing(true);
        }
        if !ctrl && pressed(egui::Key::J) {
            let sp = if doc.playing && doc.speed <= -1.0 { (doc.speed * 2.0).max(-8.0) } else { -1.0 };
            doc.set_speed(sp);
            doc.set_playing(true);
        }
        if !ctrl && pressed(egui::Key::K) {
            doc.set_playing(false);
            doc.set_speed(1.0);
        }
        // ← / →: 1 フレーム、Shift+← / →: 1 秒。押しっぱなしの繰り返しも 1 回ずつ数える
        // (1 フレームの間に何回届いても取りこぼさない。再生中なら止めずにその位置から続ける)
        let count = |k: egui::Key| ctx.input(|i| i.events.iter().filter(|e| matches!(e, egui::Event::Key { key, pressed: true, .. } if *key == k)).count() as i64);
        let steps = count(egui::Key::ArrowRight) - count(egui::Key::ArrowLeft);
        if steps != 0 {
            if alt && doc.audio_samples {
                // 音声トラックのクリップをサンプル単位で動かす設定: Alt+← / → で選んだ音声クリップを 1 サンプル (Shift で 10 サンプル)
                if let Err(e) = doc.nudge_samples(steps * if shift { 10 } else { 1 }) {
                    msg = Some(e);
                }
            } else if shift {
                let t = doc.position() + steps as f64;
                doc.seek(t);
            } else {
                doc.step_frames(steps);
            }
        }
        if pressed(egui::Key::Home) {
            doc.seek(0.0);
        }
        if pressed(egui::Key::End) {
            let d = doc.duration();
            doc.seek(d);
        }
        if !ctrl && pressed(egui::Key::S) {
            msg = Some(match doc.split_at_playhead() {
                Ok(0) => tr!("再生位置にクリップがありません").into(),
                Ok(n) => tf!("{n} 個のクリップを分割しました"),
                Err(e) => e,
            });
        }
        // Windows では、Shift+Delete は「切り取り」のイベントで届く（Delete のキーとしては届かない）
        let shift_delete = ctx.input(|i| {
            let held = |f: &dyn Fn(&egui::Modifiers) -> bool| f(&i.modifiers) || i.events.iter().any(|e| matches!(e, egui::Event::ModifiersChanged(m) if f(m)));
            i.events.iter().any(|e| matches!(e, egui::Event::Cut)) && held(&|m| m.shift) && !held(&|m| m.command)
        });
        let ripple = shift_delete || ctx.input(lemonteavideo_ui::key_modifiers).shift;
        if (pressed(egui::Key::Delete) || pressed(egui::Key::Backspace) || shift_delete) && ripple && !(self.media.active && !self.media.selected().is_empty()) {
            // Shift+Delete: 削除して詰める
            if let Err(e) = doc.ripple_delete_selected() {
                msg = Some(e);
            }
        } else if pressed(egui::Key::Delete) || pressed(egui::Key::Backspace) {
            // 最後にクリックしたのが素材パネルなら、選んでいる素材を削除する
            let r = if self.media.active && !self.media.selected().is_empty() { self.media.delete_selected(doc) } else { doc.delete_selected().map(|_| String::new()) };
            match r {
                Ok(m) if !m.is_empty() => msg = Some(m),
                Ok(_) => {}
                Err(e) => msg = Some(e),
            }
        }
        // Ctrl+C / Ctrl+X / Ctrl+V: クリップのコピー・切り取り・貼り付け（別のタイムラインへも）。
        // Ctrl+C・Ctrl+V は文字の入力欄のためのイベントとして届く。Ctrl+V は OS のクリップボードに文字がないと届かないので、
        // コピーしたときに OS のクリップボードにも説明の文字を入れておく
        let (copy, cut, paste) = ctx.input(|i| {
            let has = |f: &dyn Fn(&egui::Event) -> bool| i.events.iter().any(f);
            (has(&|e| matches!(e, egui::Event::Copy)), has(&|e| matches!(e, egui::Event::Cut)), has(&|e| matches!(e, egui::Event::Paste(_) | egui::Event::PasteImage(_))))
        });
        if (copy || (cut && !shift_delete)) && !self.media.active {
            let n = doc.copy_selected();
            if n > 0 {
                ctx.copy_text(tf!("タイムラインのクリップ {n} 個"));
                if cut {
                    match doc.delete_selected() {
                        Ok(_) => msg = Some(tf!("{n} 個のクリップを切り取りました")),
                        Err(e) => msg = Some(e),
                    }
                } else {
                    msg = Some(tf!("{n} 個のクリップをコピーしました"));
                }
            }
        }
        if paste && !self.media.active {
            msg = Some(match doc.paste() {
                Ok(n) => tf!("{n} 個のクリップを貼り付けました"),
                Err(e) => e,
            });
        }
        if !ctrl && pressed(egui::Key::M) {
            let _ = doc.add_marker();
        }
        if !ctrl && pressed(egui::Key::V) {
            doc.tool = state::Tool::Select;
        }
        if !ctrl && pressed(egui::Key::C) {
            doc.tool = state::Tool::Razor;
        }
        if pressed(egui::Key::Escape) {
            doc.tool = state::Tool::Select;
        }
        if !ctrl && pressed(egui::Key::I) {
            doc.in_point = Some(doc.position());
        }
        if !ctrl && pressed(egui::Key::O) {
            doc.mark_out();
        }
        if ctrl && pressed(egui::Key::R) {
            doc.open_length = true;
        }
        if ctrl && pressed(egui::Key::T) {
            if let Err(e) = doc.add_text() {
                msg = Some(e);
            }
        }
        let nums = [egui::Key::Num1, egui::Key::Num2, egui::Key::Num3, egui::Key::Num4, egui::Key::Num5, egui::Key::Num6, egui::Key::Num7, egui::Key::Num8, egui::Key::Num9];
        for (i, k) in nums.into_iter().enumerate() {
            if !ctrl && !shift && pressed(k) {
                msg = Some(doc.switch_angle(i).unwrap_or_else(|e| e));
            }
        }
        // Shift+1〜9: 音声だけをそのアングルに（イン点・アウト点があればその区間だけ）、Shift+0: ミックスに戻す。
        // Shift+数字は配列によって記号のキーになるので、物理キーで判定する
        if shift && !ctrl {
            let phys: Vec<egui::Key> = ctx.input(|i| {
                i.events
                    .iter()
                    .filter_map(|e| match e {
                        egui::Event::Key { physical_key: Some(k), pressed: true, repeat: false, .. } => Some(*k),
                        _ => None,
                    })
                    .collect()
            });
            let in_out = doc.in_point.is_some() && doc.out_point.is_some();
            for k in phys {
                let mode = if k == egui::Key::Num0 {
                    Some(lemonteavideo_core::MulticamAudioMode::Mixed)
                } else {
                    nums.iter().position(|n| *n == k).and_then(|i| doc.multicam_clip_at(doc.position()).and_then(|(_, c)| match &c.source {
                        lemonteavideo_core::ClipSource::Sequence { timeline_id, .. } => doc.editor.project.sequence(timeline_id).and_then(|m| m.angles().into_iter().nth(i)).map(|a| lemonteavideo_core::MulticamAudioMode::Angle(a.id.clone())),
                        _ => None,
                    }))
                };
                if let Some(m) = mode {
                    msg = Some(doc.set_multicam_audio(m, in_out).unwrap_or_else(|e| e));
                } else if nums.contains(&k) {
                    msg = Some(tr!("再生位置にマルチカメラのクリップ (またはそのアングル) がありません").into());
                }
            }
        }
        if ctrl && pressed(egui::Key::Z) {
            doc.undo();
        }
        if ctrl && pressed(egui::Key::Y) {
            doc.redo();
        }
        // Shift+E: 選んでいるクリップの有効 / 無効を切り替える
        if shift && !ctrl && pressed(egui::Key::E) {
            let ids = doc.selected.clone();
            msg = Some(crate::state::Doc::disabled_message(doc.toggle_clips_disabled(&ids)));
        }
        // + / -: 拡大縮小 (再生中は再生位置を中心に、止めているときは表示の真ん中を中心に)
        let area_w = self.timeline.area_w.max(100.0) as f64;
        if !ctrl && (pressed(egui::Key::Plus) || pressed(egui::Key::Equals)) {
            doc.zoom_view(1.5, area_w, None);
        }
        if !ctrl && pressed(egui::Key::Minus) {
            doc.zoom_view(1.0 / 1.5, area_w, None);
        }
        if let Some(m) = msg {
            self.message = m;
        }
        if ctrl && pressed(egui::Key::S) {
            if shift { self.save_as() } else { self.save() }
        }
        if ctrl && pressed(egui::Key::E) {
            self.export.open = true;
        }
        if pressed(egui::Key::F2) {
            self.multicam.open = !self.multicam.open;
        }
    }

    /// プレビューモニター
    /// レイアウトの 1 つのパネルの中身（メインの窓のドックと別窓の両方から呼ぶ）
    fn panel_ui(&mut self, ui: &mut egui::Ui, panel: layout::Panel, msg: &mut Option<String>, make_multicam: &mut Option<Vec<String>>, mc_separate: bool) {
        use layout::Panel;
        if self.doc.is_none() {
            return;
        }
        match panel {
            Panel::Timeline => {
                if std::mem::take(&mut self.timeline_head_defer) {
                    // タブの帯を隠した区画: 名前の行の場所だけ空けて、ドックを描いた後に上に描く
                    // (ドックの「掴んで動かす所」より後に描くと、名前のクリックは名前に、ドラッグはドックに届く)
                    let h = self.timeline_head_h.max(18.0);
                    let (row, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), h), egui::Sense::hover());
                    self.timeline_head = Some((row, ui.clip_rect()));
                } else {
                    self.seq_tabs(ui);
                }
                if self.draw.is_open() {
                    self.timeline.geom = None;
                    let doc = self.doc.as_mut().unwrap();
                    self.draw.sheet(ui, doc, &mut self.prefs.draw, self.prefs.wheel_vertical);
                    return;
                }
                self.toolbox(ui, msg);
                let doc = self.doc.as_mut().unwrap();
                self.timeline.zoom_step = self.prefs.wheel_zoom_step;
                // タイムコードの表記・入力のドロップフレーム (今のタイムラインの設定)
                timeline_ui::set_drop_frame(doc.seq().settings.drop_frame());
                self.timeline.wheel_vertical = self.prefs.wheel_vertical || self.autotest.as_ref().is_some_and(|a| a.wheel_vertical);
                self.timeline.show_thumbs = self.prefs.timeline_thumbs || self.autotest.as_ref().is_some_and(|a| a.thumbs);
                doc.default_video_tr = self.prefs.default_video_transition;
                if doc.default_video_tr.own().is_some() {
                    // 登録した自作のトランジションの名前と長さを、読んでおく
                    own_tr::rev();
                }
                doc.default_audio_tr = self.prefs.default_audio_transition;
                bitperfect_ui::banner(ui, doc);
                // 読み込んだインターレースの素材の確認 (開いている間・後にした素材があるとき)
                self.source.banner(ui, doc);
                // 別の窓 (メインの窓・別窓) から運んでいる素材・エフェクトを、この窓のタイムラインでも受ける
                let views: Vec<egui::ViewportId> = std::iter::once(egui::ViewportId::ROOT).chain(self.layout.floats.iter().map(|f| float_viewport(f.panel))).collect();
                // 別窓で離した物 (egui は離したフレームの終わりに運んでいる物を消すので、預かっておいた物) がこの窓の上なら、ここで受ける
                let here = ui.ctx().viewport_id();
                let landed = self.cross_drop.as_ref().filter(|d| d.ready).and_then(|d| cross_landing(ui.ctx(), here, &views, d.at).map(|p| (p, d.set.clone())));
                let took = landed.is_some();
                if let Some((p, set)) = landed {
                    self.cross_drop = None;
                    set(ui.ctx());
                    self.timeline.ext_drag = Some((p, true));
                } else {
                    self.timeline.ext_drag = cross_drag(ui.ctx(), here, &views);
                }
                self.timeline.ui(ui, doc, msg, &self.waves);
                // 受けなかった (置けない所だった) ときは、戻した物を消す (運んでいるままにしない)
                if took {
                    egui::DragAndDrop::clear_payload(ui.ctx());
                }
                // 「インターレース解除」をクリップへドロップした: その素材の映像の設定を開く
                if let Some(id) = self.timeline.open_source.take() {
                    if let Err(e) = self.source.open_for(ui.ctx(), doc, &id) {
                        *msg = Some(e);
                    }
                }
            }
            Panel::Effects => {
                let doc = self.doc.as_mut().unwrap();
                if self.fx.ui(ui, &mut self.prefs, doc, msg) {
                    self.prefs.save();
                }
            }
            Panel::Project => {
                let doc = self.doc.as_mut().unwrap();
                self.media.sort = self.prefs.panel_sort;
                let act = self.media.ui(ui, doc, msg);
                if self.media.sort != self.prefs.panel_sort {
                    self.prefs.panel_sort = self.media.sort;
                    self.prefs.save();
                }
                match act {
                    media_ui::MediaAction::MakeProxies(ids) => *msg = Some(self.proxies.start(doc, ids.as_deref())),
                    media_ui::MediaAction::RemakeProxies(ids) => *msg = Some(self.proxies.remake(doc, &ids)),
                    media_ui::MediaAction::SourceFx(id) => {
                        if let Err(e) = self.source.open_for(ui.ctx(), doc, &id) {
                            *msg = Some(e);
                        }
                    }
                    media_ui::MediaAction::PickProxy(id) => {
                        if let Some(m) = proxy_ui::pick_proxy(doc, &id) {
                            *msg = Some(m);
                        }
                    }
                    media_ui::MediaAction::PickFile(id) => {
                        if let Some(m) = self.relink.pick_file(doc, &id) {
                            *msg = Some(m);
                        }
                    }
                    media_ui::MediaAction::FindInFolder(ids) => self.relink.pick_folder(ui.ctx(), doc, &ids),
                    media_ui::MediaAction::MakeMulticam(ids) => *make_multicam = Some(ids),
                    media_ui::MediaAction::SongFilm(id) => doc.songs.push((id, true)),
                    media_ui::MediaAction::VrCameras(id) => self.vr_cameras = vr_ui::Cameras::new(doc, &id),
                    media_ui::MediaAction::SetVr(ids, vr) => *msg = Some(vr_space::set_kind(doc, &ids, vr).unwrap_or_else(|e| e)),
                    media_ui::MediaAction::Turn(ids, act) => *msg = Some(turn_ui::apply(doc, &ids, act).unwrap_or_else(|e| e)),
                    media_ui::MediaAction::MakeGroup(ids) => {
                        // タイムラインの設定は最初の映像素材に合わせる
                        let p = &doc.editor.project;
                        let mattes = lemonteavideo_core::command::matte_pairs(p, &ids);
                        let settings = ids.iter().filter(|id| !mattes.iter().any(|(_, m)| m == *id)).find_map(|id| p.media(id).filter(|m| m.video_out().is_some_and(|v| !v.still)).and_then(lemonteavideo_media::builder::settings_for_media));
                        let n = p.sequences.iter().filter(|s| s.kind == lemonteavideo_core::SequenceKind::Group).count() + 1;
                        let name = tf!("グループ {n}");
                        *msg = Some(match doc.apply(lemonteavideo_core::command::Command::CreateGroup { name: name.clone(), media_ids: ids, settings }) {
                            Ok(_) if !mattes.is_empty() => tf!("グループ「{name}」を作り、アルファマットを設定しました。タイムラインへドラッグして置けます (ダブルクリックで中を開く)"),
                            Ok(_) => tf!("グループ「{name}」を作りました。タイムラインへドラッグして置けます (ダブルクリックで中を開く)"),
                            Err(e) => e,
                        });
                    }
                    media_ui::MediaAction::Export => self.export.open = true,
                    media_ui::MediaAction::NewAnimation(kind) => {
                        if let Err(e) = animation_ui::create(doc, kind) {
                            *msg = Some(e);
                        }
                    }
                    media_ui::MediaAction::ImportAnimation => {
                        let d = rfd::FileDialog::new().set_title(lemonteavideo_i18n::flat(tr!("アニメーションに取り込むファイル")));
                        if let Some(files) = d.add_filter(tr!("SVG・アニメーション・トランジション"), &animation_ui::FILES).pick_files() {
                            *msg = Some(match animation_ui::import(&files, doc.fps(), &doc.seq_id).and_then(|(c, say)| doc.apply_batch(c).map(|_| say)) {
                                Ok(say) | Err(say) => say,
                            });
                        }
                    }
                    media_ui::MediaAction::SaveAnimation(id) => {
                        if let Some(m) = doc.editor.project.animation(&id).and_then(animation_ui::save) {
                            *msg = Some(m);
                        }
                    }
                    media_ui::MediaAction::None => {}
                }
            }
            Panel::Transcript => {
                let doc = self.doc.as_mut().unwrap();
                self.transcript.take_prefs(&self.prefs);
                self.transcript.ui(ui, doc, self.timeline.area_w);
                if self.transcript.from_original != self.prefs.transcribe_from_original || self.transcript.language != self.prefs.transcribe_language {
                    self.prefs.transcribe_from_original = self.transcript.from_original;
                    self.prefs.transcribe_language.clone_from(&self.transcript.language);
                    self.prefs.save();
                }
            }
            Panel::Inspector if self.draw.is_open() => {
                let doc = self.doc.as_mut().unwrap();
                self.draw.side(ui, doc, &mut self.prefs.draw);
            }
            Panel::Inspector => {
                let doc = self.doc.as_mut().unwrap();
                inspector::ui(ui, doc, msg, &mut self.fonts, &mut self.prefs);
            }
            Panel::Preview if self.draw.is_open() => self.paper(ui),
            Panel::Preview if self.multicam.open && !mc_separate => {
                // 左: プログラム（書き出し結果と同じ）、右: 全アングル。境界はドラッグで動かせる（ダブルクリックで元に戻す）
                let r = ui.available_rect_before_wrap();
                let frac = self.prefs.monitor_split.clamp(0.15, 0.85);
                let split = r.left() + r.width() * frac;
                // 境界のつまみは見た目 (線) より広く、左右 7 画素でつかめる
                let bar = egui::Rect::from_min_max(egui::pos2(split - 7.0, r.top()), egui::pos2(split + 7.0, r.bottom()));
                let resp = ui.interact(bar, egui::Id::unique("monitor-split"), egui::Sense::click_and_drag());
                let active = resp.hovered() || resp.dragged();
                if active {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                }
                if resp.dragged() {
                    self.prefs.monitor_split = (frac + resp.drag_delta().x / r.width()).clamp(0.15, 0.85);
                }
                if resp.double_clicked() {
                    self.prefs.monitor_split = 0.48;
                }
                if resp.drag_stopped() || resp.double_clicked() {
                    self.prefs.save();
                }
                ui.painter().line_segment(
                    [egui::pos2(split, r.top() + 4.0), egui::pos2(split, r.bottom() - 4.0)],
                    egui::Stroke::new(if active { 3.0 } else { 1.0 }, if active { Pal::of(ui).accent() } else { Pal::of(ui).gray(60) }),
                );
                let resp = resp.on_hover_text(tr!("ドラッグでプレビューとマルチカメラ画面の大きさを変える (ダブルクリックで元に戻す)"));
                let _ = resp;
                let left = egui::Rect::from_min_max(r.min, egui::pos2(split - 4.0, r.bottom()));
                let right = egui::Rect::from_min_max(egui::pos2(split + 4.0, r.top()), r.max);
                ui.scope_builder(egui::UiBuilder::new().max_rect(left), |ui| self.monitor(ui));
                self.multicam.full_quality = self.prefs.multicam_full_quality || self.autotest.as_ref().is_some_and(|a| a.mc_full);
                ui.scope_builder(egui::UiBuilder::new().max_rect(right), |ui| {
                    let doc = self.doc.as_mut().unwrap();
                    self.multicam.ui(ui, doc, msg);
                });
            }
            Panel::Preview => self.monitor(ui),
            Panel::Meter => {
                // 音量のゲージと再生の音量（自己テストは無音のままにする）
                let doc = self.doc.as_mut().unwrap();
                let apply_volume = self.autotest.is_none();
                // `--autotest-loudness-meter` はラウドネスメーターで撮る (環境設定は変えない)
                let force_loud = self.autotest.as_ref().is_some_and(|a| a.loudness_meter);
                let mut loud = self.prefs.meter_loudness || force_loud;
                let saved = self.meter.ui(ui, doc, &mut self.prefs.monitor_volume_db, &mut loud, apply_volume);
                if !force_loud {
                    self.prefs.meter_loudness = loud;
                }
                if saved && !force_loud {
                    self.prefs.save();
                }
                self.meter_px = meter_ui::width(doc, loud);
            }
            Panel::Scopes => {
                let doc = self.doc.as_mut().unwrap();
                self.scopes.ui(ui, doc);
            }
            Panel::Color => {
                let doc = self.doc.as_mut().unwrap();
                self.grade.ui(ui, doc, msg);
            }
            Panel::Multicam => {
                if self.multicam.open {
                    self.multicam.full_quality = self.prefs.multicam_full_quality || self.autotest.as_ref().is_some_and(|a| a.mc_full);
                    let doc = self.doc.as_mut().unwrap();
                    self.multicam.ui(ui, doc, msg);
                } else {
                    ui.centered_and_justified(|ui| {
                        ui.label(RichText::new(tr!("マルチカメラのグループを開くと、ここに全アングルが出ます (F2)")).color(Pal::of(ui).gray(140)));
                    });
                }
            }
        }
    }

    /// 別窓に出したパネルを OS の窓で出す。窓を閉じたらメインの窓に戻す
    fn show_floats(&mut self, ctx: &egui::Context, msg: &mut Option<String>, make_multicam: &mut Option<Vec<String>>) {
        static ICON: std::sync::OnceLock<Arc<egui::IconData>> = std::sync::OnceLock::new();
        let icon = ICON.get_or_init(|| Arc::new(lemonteavideo_ui::app_icon())).clone();
        let mc_separate = self.layout.contains(layout::Panel::Multicam);
        let mut close: Vec<layout::Panel> = Vec::new();
        self.float_files.0.clear();
        for i in 0..self.layout.floats.len() {
            let f = &mut self.layout.floats[i];
            let panel = f.panel;
            // 外したモニターの位置に出すと見えないので、そのときはメインの窓の中央に出す
            let (pos, size) = match f.born {
                Some(b) => b,
                None => {
                    let pos = f.pos.and_then(|p| if dialog_win::on_screen(ctx, p, f.size) { Some(p) } else { dialog_win::main_center(ctx, f.size) });
                    *f.born.insert((pos, f.size))
                }
            };
            let mut b = egui::ViewportBuilder::default().with_title(format!("{} - {}", panel.title(), lemonteavideo_ui::APP_TITLE)).with_inner_size(size).with_icon(icon.clone()).with_drag_and_drop(true);
            if let Some(p) = pos {
                b = b.with_position(p);
            }
            ctx.show_viewport_immediate(float_viewport(panel), b, |ui, _class| {
                let vctx = ui.ctx().clone();
                let (closing, outer, inner, focused) = vctx.input(|i| (i.viewport().close_requested(), i.viewport().outer_rect, i.viewport().inner_rect, i.viewport().focused == Some(true)));
                if closing {
                    close.push(panel);
                }
                if let Some(f) = self.layout.floats.get_mut(i) {
                    if let Some(o) = outer {
                        f.pos = Some([o.min.x, o.min.y]);
                    }
                    if let Some(r) = inner {
                        f.size = [r.width(), r.height()];
                    }
                }
                // 文字を打っている途中か（Enter で決めると、描いたあとには欄から外れているので、先に見ておく）
                let typing = vctx.egui_wants_keyboard_input();
                egui::CentralPanel::default().show(ui, |ui| self.panel_ui(ui, panel, msg, make_multicam, mc_separate));
                dialog_win::note_release(&vctx);
                // 自己テスト: 別窓も `<出力>_float_<パネル>.png` に撮る
                if let Some(at) = &self.autotest {
                    let n = self.float_frames.entry(panel).or_insert(0);
                    *n += 1;
                    if *n == 40 {
                        let stem = at.out.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                        let out = at.out.with_file_name(format!("{stem}_float_{}.png", format!("{panel:?}").to_lowercase()));
                        vctx.request_screenshot(move |img| save_png(&out, &img));
                        // 本当に OS の窓になっているか: このプロセスの見えている窓を数える (egui の中の窓は数に入らない)
                        let titles = os_window_titles();
                        let embedded = matches!(_class, egui::ViewportClass::EmbeddedWindow);
                        println!("autotest: [別窓] {} を撮る (メインの窓の中に埋め込み: {embedded}、内側 {:?})。このプロセスの OS の窓 {} 個: {:?}", panel.title(), inner.map(|r| r.size()), titles.len(), titles);
                    }
                    vctx.request_repaint();
                }
                // OS からこの窓の上にドラッグしている・落としたファイルを、メインの窓の処理へ預ける
                let (hov, drop): (Vec<PathBuf>, Vec<PathBuf>) = vctx.input(|i| {
                    (i.raw.hovered_files.iter().filter_map(|f| f.path.clone()).collect(), i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).filter(|p| !p.as_os_str().is_empty()).collect())
                });
                if !hov.is_empty() || !drop.is_empty() {
                    self.float_files.0.extend(hov);
                    self.float_files.1.extend(drop);
                    vctx.request_repaint_of(egui::ViewportId::ROOT);
                }
                // この窓の外へ運んで離した物を預かる (別の窓のタイムラインが次のフレームで受ける)
                if let Some(d) = CrossDrop::grab(&vctx) {
                    self.cross_drop = Some(d);
                    vctx.request_repaint_of(egui::ViewportId::ROOT);
                }
                // 別窓を前に出しているときも、再生・切り替えなどのキー操作を効かせる
                // 素材パネル以外の窓を押したら、Delete・コピー・貼り付けは素材向きでなくする (素材パネルの印は自分の窓の押した所しか見ない)
                if panel != layout::Panel::Project && vctx.input(|i| i.pointer.any_pressed()) {
                    self.media.active = false;
                }
                if focused && !typing {
                    self.keyboard(&vctx);
                }
            });
        }
        for p in close {
            self.layout.unfloat(p);
        }
    }

    /// 作画の紙（アニメーションを開いている間の、プレビューの区画）
    fn paper(&mut self, ui: &mut egui::Ui) {
        let under = self.under(ui);
        let Some(doc) = self.doc.as_mut() else { return };
        self.draw.paper(ui, doc, &mut self.prefs.draw, under);
    }

    /// 紙に敷く映像: いつものプレビューの合成に、開いているクリップより下のトラックだけを頼む
    fn under(&mut self, ui: &egui::Ui) -> Option<draw::Under> {
        let doc = self.doc.as_mut()?;
        let b = self.draw.below(doc, &self.prefs.draw)?;
        let s = doc.seq().settings.clone();
        // 画面に出る大きさで合成する（タイムラインの解像度まで）
        let w = ((b.width as u32).clamp(64, 3840)) & !1;
        let shown = (w, ((w as f64 * s.height as f64 / s.width.max(1) as f64) as u32).max(2) & !1);
        let (size, more) = self.preview_fit.size(shown, preview_size::cap(s.width, false, u32::MAX), (s.width, s.height), ui.input(|i| i.time), doc.playing);
        if more {
            ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(preview_size::REST));
        }
        if !doc.preview.has_waker() {
            let c = ui.ctx().clone();
            doc.preview.set_waker(std::sync::Arc::new(move || c.request_repaint()));
        }
        doc.preview.set_gpu(if self.prefs.gpu_compose { self.gpu.as_ref() } else { None });
        doc.preview.set_readback(false);
        doc.preview.set_view(Default::default());
        doc.preview.set_live(doc.playing && doc.speed > 0.0);
        let sid = doc.seq_id.clone();
        doc.preview.request(&b.project, b.revision, &sid, b.t, size.0, size.1, doc.use_proxy);
        self.take_preview(ui.ctx());
        // 開いた直後など、いつものプレビューの絵がまだ残っている間は敷かない
        self.shown.filter(|k| draw::is_below(k.0))?;
        Some(draw::Under { tex: self.preview_tex()?, size: [s.width as f64, s.height as f64], m: b.m })
    }

    /// 合成のできた絵を、画面に貼る絵にする
    fn take_preview(&mut self, ctx: &egui::Context) {
        let Some(f) = self.doc.as_ref().and_then(|d| d.preview.latest()) else { return };
        let key = (f.revision, f.t, f.w, f.h, f.serial);
        // 装置が切り替わる前に、前の装置で合成したフレームは貼れない (CPU で合成し直したものを待つ)
        let old = f.gpu.is_some() && (self.gpu.is_none() || self.gpu_recover.stale());
        if self.shown == Some(key) || old {
            return;
        }
        match (&f.gpu, &self.wgpu) {
            // GPU で合成した画像は、GPU に置いたまま画面に貼る
            #[cfg(not(ltv_legacy))]
            (Some(img), Some(rs)) => {
                let mut r = rs.renderer.write();
                let filter = lemonteavideo_render::gpu::wgpu::FilterMode::Linear;
                match self.monitor_gpu {
                    Some(id) => r.update_egui_texture_from_wgpu_texture(&rs.device, &img.view, filter, id),
                    None => self.monitor_gpu = Some(r.register_native_texture(&rs.device, &img.view, filter)),
                }
                self.monitor_gpu_img = Some(img.clone());
            }
            _ => {
                let img = egui::ColorImage::from_rgba_premultiplied([f.w as usize, f.h as usize], &f.rgba);
                match &mut self.monitor {
                    Some(t) => t.set(img, egui::TextureOptions::LINEAR),
                    None => self.monitor = Some(ctx.load_texture("monitor", img, egui::TextureOptions::LINEAR)),
                }
                self.monitor_gpu_img = None;
            }
        }
        self.shown = Some(key);
        self.shown_proxy = f.proxy;
        self.preview_updates += 1;
    }

    /// 画面に貼る、プレビューの絵
    fn preview_tex(&self) -> Option<egui::TextureId> {
        if self.monitor_gpu_img.is_some() { self.monitor_gpu } else { self.monitor.as_ref().map(|t| t.id()) }
    }

    fn monitor(&mut self, ui: &mut egui::Ui) {
        let Some(doc) = self.doc.as_mut() else { return };
        let avail = ui.available_rect_before_wrap();
        let ctrl_h = 30.0;
        let area = egui::Rect::from_min_max(avail.min, egui::pos2(avail.right(), avail.bottom() - ctrl_h));
        let s = doc.seq().settings.clone();
        let aspect = s.width as f32 / s.height.max(1) as f32;
        let ppp = ui.ctx().pixels_per_point();
        // 見回す表示は、タイムラインの縦横比によらず、空いている所いっぱいに描く。ふつうの表示は、画面の画素にぴったり合わせて置く
        let look = self.look.active(s.vr);
        // ドットバイドット: 動画の 1 画素をモニターの 1 画素に。はみ出す分は、ドラッグかホイールで動かして見る
        let dots = self.prefs.preview_dots && !look;
        let free = self.prefs.dots_unlimited.then(|| ui.input(|i| i.max_texture_side));
        let (whole, by) = lemonteavideo_ui::dots::Dots::size((s.width, s.height), free);
        // その間は、プロキシを使わない (やめたら元に戻す)。大きな素材があると 32 ビット版ではメモリが足りずに終わるので、そのときは自動では OFF にしない
        let heavy = doc.editor.project.media.iter().filter_map(|m| m.info.as_ref()?.video.as_ref()).any(|v| !v.still && lemonteavideo_ui::dots::too_big(v.width.max(v.height)));
        let use_proxy = doc.dots_proxy.update(dots && !heavy, doc.use_proxy);
        if use_proxy != doc.use_proxy {
            doc.use_proxy = use_proxy;
            self.shown = None;
        }
        // はみ出している間は、ドラッグを見る位置に使う
        let moving = dots && lemonteavideo_ui::dots::Dots::is_over(area, whole, ppp);
        if moving {
            self.preview_dots.hands(ui, area, whole);
        }
        let (pic, shown) = if look {
            (area, (0, 0))
        } else if dots {
            (self.preview_dots.place(area, whole, ppp), whole)
        } else {
            preview_size::place(area, aspect, ppp)
        };
        self.preview_place = Some(pic);
        // はみ出した絵が、ほかの所に重ならないように（下の操作バーの前に戻す）
        let clip = ui.clip_rect();
        if dots {
            ui.set_clip_rect(clip.intersect(area));
        }
        let seen = pic.intersect(area);
        let painter = ui.painter().clone();
        // 映像の外の帯: テーマに合わせる (ダークは黒に近く、ライトは白に近く)
        painter.rect_filled(area, 0.0, Pal::of(ui).gray(12));
        // 画面に表示する大きさとちょうど同じ画素数で合成する (`preview_size`)。上限はタイムライン設定の解像度で、環境設定でそれを超えられる。
        // プロキシで見ているときも、文字などは細かいまま。内蔵 GPU と CPU で合成するときだけは、再生が遅れないように抑える
        // (映像の素材すべてを実際にプロキシで読むとき。プロキシのない素材は ON でも元素材で読むので、抑えると粗くなる)。
        // 元素材が見つからずプロキシで代わりに読む素材 (プロキシだけを受け取った PC) は、OFF でもプロキシとして数える
        let media = &doc.editor.project.media;
        let has_proxy = media.iter().any(|m| m.proxy.is_some());
        let pkey = (doc.revision(), doc.use_proxy, file_check::changes());
        let (proxy_view, proxy_only) = match self.proxy_state {
            Some((k, v)) if k == pkey => v,
            _ => {
                let p = &doc.editor.project;
                let videos: Vec<&lemonteavideo_core::Media> = media.iter().filter(|m| m.info.as_ref().and_then(|i| i.video.as_ref()).is_some_and(|v| !v.still)).collect();
                let all = !videos.is_empty() && videos.iter().all(|m| lemonteavideo_render::media_uses_proxy_with(p, &m.id, doc.use_proxy, |x| file_check::exists(x)));
                let v = (all, lemonteavideo_render::proxy_only_count(p, |x| file_check::exists(x)));
                self.proxy_state = Some((pkey, v));
                v
            }
        };
        let over = self.prefs.preview_over_timeline;
        let fast = self.prefs.gpu_compose && self.gpu.is_some() && doc.preview.gpu_error().is_none() && !lemonteavideo_media::hw::integrated_gpu();
        let limit = if proxy_view { preview_size::proxy_limit(fast) } else { u32::MAX };
        let (rw, rh) = if look {
            // 見回す表示では絵の一部を広げて見るので、その分だけ大きく合成する
            // (16K・32K のタイムラインでも、1 枚の合成が重くなりすぎない 8K まで。プロキシで見ているときは 4K まで。
            // 大きさが変わると開き直すので、512 画素ごと)
            let cap = preview_size::cap(s.width, over, if proxy_view { limit.min(4096) } else { limit }) as f32;
            let want = self.look.need_width(s.vr, pic.size() * ppp).min(8192.0).min(cap).max(160.0);
            let rw = (((want / 512.0).ceil() * 512.0).min(cap) as u32) & !1;
            (rw, ((rw as f32 / aspect) as u32).max(2) & !1)
        } else if dots {
            whole
        } else {
            let (size, more) = self.preview_fit.size(shown, preview_size::cap(s.width, over, limit), (s.width, s.height), ui.input(|i| i.time), doc.playing);
            if more {
                ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(preview_size::REST));
            }
            size
        };
        if std::env::var_os("LEMONTEAVIDEO_DEBUG_VIEW").is_some() && self.debug_view != Some((rw, rh, proxy_view)) {
            self.debug_view = Some((rw, rh, proxy_view));
            eprintln!("preview {rw}x{rh} (表示 {:.0}x{:.0} 画素, ppp {ppp}) proxy_view={proxy_view} use_proxy={} has_proxy={has_proxy}", pic.width() * ppp, pic.height() * ppp, doc.use_proxy);
        }
        let pos = doc.preview_time();
        let rev = doc.revision();
        let arc = doc.arc.clone();
        let sid = doc.seq_id.clone();
        if !doc.preview.has_waker() {
            // 合成が出来たら描き直す（止めている間は、出来るまで描き直さない）
            let c = ui.ctx().clone();
            doc.preview.set_waker(std::sync::Arc::new(move || c.request_repaint()));
        }
        // 制限をなくした大きな絵で GPU の合成に失敗していたら、ふつうの大きさに戻ったあとで、1 回だけもう一度 GPU で試す (失敗は、遅れて分かることがある)
        if rw.max(rh) > 8192 {
            doc.big_preview = true;
        } else if doc.big_preview && doc.preview.gpu_error().is_some() {
            doc.big_preview = false;
            doc.preview.set_gpu(None);
        }
        doc.preview.set_gpu(if self.prefs.gpu_compose { self.gpu.as_ref() } else { None });
        // カラー・スコープのパネル: 見えている間だけ読み戻しを頼み、比べる設定（バイパスなど）をプレビューに渡す
        let nr = ui.ctx().cumulative_frame_nr();
        let grading = nr <= self.grade.drawn_frame + 2;
        if nr > self.scopes.drawn_frame + 2 && !grading {
            doc.preview.set_readback(false);
        }
        let view = self.grade.preview_view(grading, doc);
        doc.preview.set_view(view);
        doc.preview.set_live(doc.playing && doc.speed > 0.0);
        doc.preview.request(&arc, rev, &sid, pos, rw, rh, doc.use_proxy);
        if let Some(a) = &doc.audio {
            // 音の読み先: 環境設定（既定はプロキシの ON / OFF に合わせる）
            a.set_proxy_audio(lemonteavideo_playback::audio::PreviewAudioSource::from_str(&self.prefs.preview_audio_source).use_proxy(doc.use_proxy));
        }
        self.take_preview(ui.ctx());
        let Some(doc) = self.doc.as_mut() else { return };
        // 透明な所の背景 (環境設定)。黒は書き出しと同じ見え方
        if if doc.seq().kind == lemonteavideo_core::SequenceKind::Timeline { self.prefs.checker_timeline } else { self.prefs.checker_group } {
            lemonteavideo_ui::paint_checker(ui, pic);
        } else {
            painter.rect_filled(pic, 0.0, Color32::BLACK);
        }
        // 作画の画面から戻った直後は、紙に敷いていた映像がまだ残っているので出さない
        let shown_tex = self.preview_tex().filter(|_| self.shown.is_none_or(|k| !draw::is_below(k.0)));
        let doc = self.doc.as_mut().expect("開いているプロジェクト");
        if look {
            let size = self.shown.map_or([rw as usize, rh as usize], |(_, _, w, h, _)| [w as usize, h as usize]);
            self.look.show(ui, pic, s.vr, shown_tex.map(|id| (id, size)));
        } else if let Some(id) = shown_tex {
            painter.image(id, pic, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE);
        }
        if let Some(e) = doc.preview.error() {
            lemonteavideo_ui::paint_error(&painter, seen, &e);
        }
        // 「プロキシ」の印: 表示中のフレームの合成に、プロキシで読んだ素材が 1 つでも含まれるときだけ (元素材が見つからず
        // プロキシで代わりに表示しているものも含む)。元素材だけで表示しているときは何も出さない
        if shown_tex.is_some() && self.shown_proxy {
            let font = egui::FontId::proportional(13.0);
            let galley = painter.layout_no_wrap(tr!("プロキシ").into(), font, Color32::WHITE);
            let badge = egui::Rect::from_min_size(seen.left_top() + egui::vec2(8.0, 8.0), galley.size() + egui::vec2(16.0, 6.0));
            painter.rect_filled(badge, 4.0, Color32::from_rgba_unmultiplied(30, 100, 190, 220));
            painter.galley(badge.min + egui::vec2(8.0, 3.0), galley, Color32::WHITE);
            let tip = if !doc.use_proxy && proxy_only > 0 {
                tf!("この画面はプロキシで表示しています (元素材が見つからない素材が {proxy_only} 個あり、プロキシで代わりに表示しています)")
            } else {
                tr!("この画面はプロキシで表示しています (書き出しは元素材で行います)").to_string()
            };
            ui.interact(badge, egui::Id::unique("proxy-badge"), egui::Sense::hover()).on_hover_text(tip);
        }
        if dots {
            let note = if heavy && doc.use_proxy { tr!("長い辺が 4096 を超える動画があるので、メモリが足りなくならないように、プロキシのままにしています") } else { lemonteavideo_ui::dots::hint(by, false, free.is_some()) };
            lemonteavideo_ui::dots::badge(ui, seen, (s.width, s.height), by, s.vr.is_vr(), note);
        }
        // 選択中のクリップの位置・サイズ（ドラッグで調整）。ドットバイドットで絵がはみ出している間は、ドラッグは見る位置を動かすのに使うので、出さない
        let mut tmsg = None;
        // 見回している向き（インスペクターの「見ている向きに置く」）
        vr_space::note_look(ui.ctx(), look.then_some((self.look.yaw, self.look.pitch)));
        // VR のタイムラインの空間に置いた平らな絵は、見回していても動かせる
        let floating = moving || vr_space::overlay(ui, pic, Some(&self.look).filter(|_| look), doc, &mut self.transform, &mut tmsg);
        // (ほかはどちらも平らな絵の上の位置で動かすので、見回している間は出さない)
        if !look {
            // VR から切り出したクリップを選んでいれば、ドラッグは向きを変える
            if !moving && !floating && !vr_ui::overlay(ui, pic, doc, &mut tmsg) {
                self.transform.overlay(ui, pic, doc, &mut tmsg);
            }
            // カラー: 分割表示の境・ワイプ・ウィンドウの形
            self.grade.overlay(ui, pic, doc, grading);
        }
        if let Some(m) = tmsg {
            self.message = m;
        }
        // 文字起こしの字幕（プレビューだけの表示。書き出しには入らない）
        let sub = self.transcript.overlay_text(doc, pos);
        if !sub.is_empty() {
            let font = egui::FontId::proportional((seen.height() * 0.05).clamp(12.0, 36.0));
            let galley = painter.layout(sub, font, Color32::from_rgb(255, 255, 180), seen.width() * 0.9);
            let at = egui::pos2(seen.center().x - galley.size().x / 2.0, seen.bottom() - galley.size().y - seen.height() * 0.13);
            painter.rect_filled(egui::Rect::from_min_size(at, galley.size()).expand(5.0), 4.0, Color32::from_black_alpha(150));
            painter.galley(at, galley, Color32::WHITE);
        }
        if s.vr.is_vr() && self.look.choice(ui, area, s.vr, Some(tr!("この向きで普通の画面に切り出す..."))) {
            self.vr_cut = Some(vr_ui::Cut::new(doc, &self.look));
        }
        ui.set_clip_rect(clip);
        // 操作バー
        let bar = egui::Rect::from_min_max(egui::pos2(avail.left(), avail.bottom() - ctrl_h), avail.max);
        ui.scope_builder(egui::UiBuilder::new().max_rect(bar), |ui| {
            ui.horizontal_centered(|ui| {
                // 再生まわりのボタンは共通のアイコン (高速編集と同じ形・色)
                use icons::{Icon, button_narrow as button};
                ui.spacing_mut().item_spacing.x = 2.0;
                if button(ui, Icon::ToStart, false, tr!("先頭へ (Home)")).clicked() {
                    doc.seek(0.0);
                }
                if button(ui, Icon::StepBack, false, tr!("1 フレーム戻る (←)")).clicked() {
                    let t = doc.position() - doc.frame_dur();
                    doc.seek(t);
                }
                let rev = doc.playing && doc.speed < 0.0;
                if button(ui, Icon::Rewind, rev, tr!("巻き戻し再生 (J。続けて押すと 2 倍・4 倍・8 倍)\nK で停止")).clicked() {
                    if rev {
                        doc.set_playing(false);
                    } else {
                        let sp = if doc.speed < 0.0 { doc.speed } else { -1.0 };
                        doc.set_speed(sp);
                        doc.set_playing(true);
                    }
                }
                let (play_icon, play_text) = if doc.playing { (Icon::Pause, tr!("停止")) } else { (Icon::Play, tr!("再生")) };
                if icons::button_text(ui, play_icon, play_text, doc.playing && doc.speed > 0.0, tr!("Space (L で再生、続けて押すと 2 倍・4 倍・8 倍。K で停止)")).clicked() {
                    let p = !doc.playing;
                    doc.set_playing(p);
                }
                if button(ui, Icon::StepForward, false, tr!("1 フレーム進む (→)")).clicked() {
                    let t = doc.position() + doc.frame_dur();
                    doc.seek(t);
                }
                if button(ui, Icon::ToEnd, false, tr!("末尾へ (End)")).clicked() {
                    let d = doc.duration();
                    doc.seek(d);
                }
                // 再生の速さ（プレビューだけ。書き出しには影響しない）
                let mut sp = doc.speed;
                // 巻き戻しは「巻き戻し」のアイコン (操作バーのボタンと同じ) と倍率
                let speed_text = |r: f64| -> egui::Atoms<'static> {
                    use egui::IntoAtoms;
                    if r == 1.0 {
                        tr!("等倍").into_atoms()
                    } else if r > 0.0 {
                        tf!("{r}倍").into_atoms()
                    } else {
                        (icons::atom(icons::Icon::Rewind), tf!("{}倍", -r)).into_atoms()
                    }
                };
                let cr = egui::ComboBox::from_id_salt("play_speed").width(56.0).selected_text(speed_text(sp)).show_ui(ui, |ui| {
                    for r in [0.25, 0.5, 1.0, 1.5, 2.0, 4.0, 8.0, -1.0, -2.0, -4.0, -8.0] {
                        ui.selectable_value(&mut sp, r, speed_text(r));
                    }
                });
                cr.response.on_hover_text(tr!("プレビューの再生の速さ (書き出しには影響しません)\n巻き戻しの印が付いたものは逆向きの再生。素材によっては映像が間引かれます\nJ: 巻き戻し / K: 停止 / L: 再生 (続けて押すと速くなる)"));
                if sp != doc.speed {
                    doc.set_speed(sp);
                }
                let tip = tr!("ドットバイドット: 動画の 1 画素を、モニターの 1 画素で表示します (Windows の表示の倍率によりません)\nはみ出した所は、ドラッグかホイールで動かして見られます\nこの表示の間は、プロキシを OFF にします (やめると、元に戻します)");
                let tip = format!("{tip}\n{}", tr!("絵がはみ出している間は、クリップを動かす枠は出ません"));
                if button(ui, Icon::Dots, self.prefs.preview_dots, &tip).clicked() {
                    self.prefs.preview_dots = !self.prefs.preview_dots;
                    self.preview_dots = Default::default();
                    self.prefs.save();
                }
                // プロキシがないときは押せない「プロキシ OFF」(元素材で表示している)
                let on = doc.use_proxy && has_proxy;
                let label = if on { tr!("プロキシ ON") } else { tr!("プロキシ OFF") };
                if ui
                    .add_enabled(has_proxy, egui::Button::new(label).selected(on))
                    .on_disabled_hover_text(tr!("プロキシがないので元素材で表示しています (表示の大きさに合わせて読み込みます)"))
                    .on_hover_text(if proxy_only > 0 {
                        tf!("OFF にするとプレビューを元素材で表示します (オリジナル画質の確認用。重くなります)\n元素材が見つからない素材 ({proxy_only} 個) は、OFF でもプロキシで表示します\n起動のたびに ON に戻ります")
                    } else {
                        tr!("OFF にするとプレビューを元素材で表示します (オリジナル画質の確認用。重くなります)\n元素材が見つからない素材は、OFF でもプロキシで表示します\n起動のたびに ON に戻ります").to_string()
                    })
                    .clicked()
                {
                    doc.use_proxy = !doc.use_proxy;
                    doc.dots_proxy.picked(doc.use_proxy);
                    self.shown = None;
                }
                ui.separator();
                let fps = s.frame_rate.as_f64();
                ui.monospace(format!("{} / {}", timeline_ui::fmt_tc(pos, fps), timeline_ui::fmt_tc(doc.duration(), fps)));
                // 数字は等幅の字で、決まった桁数の欄に右寄せ (桁数が変わっても後ろの表記の位置が動かない)
                let stats = stats_job(ui, &[(tr!("プレビュー "), false), (&format!("{:>9}", format!("{rw}x{rh}")), true), (tr!("  合成 "), false), (&fixed4(doc.preview.last_ms()), true), (" ms  UI ", false), (&fixed4(self.ui_fps), true), (" fps", false)]);
                // 幅が足りないとき (マルチカメラ画面を並べたときなど) は、確認用の数字を出さない (ボタンと時刻を先に)
                let g = ui.painter().layout_job(stats);
                if g.size().x + 16.0 <= ui.available_width() {
                    ui.separator();
                    ui.label(g);
                }
            });
        });
    }

    /// 次のプロジェクトを作る前に、今のプロジェクトの音声の出力を閉じる（排他モードでは、開いたままだと次のものが同じ機器を開けない）
    fn release_audio(&mut self) {
        if let Some(d) = self.doc.as_mut() {
            d.set_playing(false);
            d.audio = None;
        }
    }

    /// 開いているプロジェクトを `d` に替える。`self.doc` を替えるのは必ずここを通す (前のプロジェクトのものを片付けてから替える)
    fn set_doc(&mut self, d: Doc) {
        if self.doc.is_some() {
            self.leave_project();
        }
        self.last_seq = d.seq_id.clone();
        self.doc = Some(d);
        self.shown = None;
        // 素材・プロキシのファイルの有無を確かめ直す
        file_check::invalidate();
    }

    /// 前のプロジェクトの裏の作業・開いている画面・覚えを片付ける。素材・クリップ・タイムラインの ID はどのプロジェクトでも 1 から
    /// 順の番号なので、残すと、違う映像のプロキシ・文字起こし・設定が次に開いたプロジェクトの同じ番号のものに入る。
    /// 書き出しと受け渡しのファイルの作成は写しを使うので続ける
    fn leave_project(&mut self) {
        // 結果が素材・タイムラインに入る裏の作業
        self.proxies.cancel();
        self.transcript.leave_project();
        if let Some(b) = self.building.take() {
            b.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        if let Some(c) = self.converting.take() {
            c.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        self.source.leave_project();
        self.auto_proxy.clear();
        self.silence.leave_project();
        self.mc_adjust.leave_project();
        // 答えを待っている読み込み
        self.pending_import = None;
        self.pending_match = None;
        self.import_ask = None;
        // 前のプロジェクトの写し・ID を持っている画面
        (self.vr_cut, self.vr_cameras) = (None, None);
        self.package.leave_project();
        self.html.leave_project();
        self.relink.leave_project();
        self.export.leave_project();
        self.seq_settings = None;
        self.seq_settings_orig = None;
        self.seq_adjust = None;
        self.seq_fps_input = None;
        self.seq_name = None;
        self.media = Default::default();
        self.multicam.leave_project();
        self.timeline.leave_project();
        self.grade.leave_project();
        self.transform.leave_project();
        self.draw.leave_project();
        self.meter = Default::default();
        self.cross_drop = None;
        self.ghost_probe = None;
        self.proxy_state = None;
    }

    /// 今のプロジェクトのための裏の作業のうち、別のプロジェクトを開くと中止になるもの
    fn project_jobs(&self) -> Vec<&'static str> {
        let mut v = Vec::new();
        if self.proxies.busy() {
            v.push(tr!("プロキシを作成中です"));
        }
        if self.transcript.working() {
            v.push(tr!("文字起こし中です"));
        }
        if self.building.is_some() {
            v.push(tr!("マルチカメラを作成中です"));
        }
        if self.converting.is_some() {
            v.push(tr!("素材を変換中です"));
        }
        v
    }

    /// 新しい空のプロジェクトに替える (保存していない変更は確かめてから: `replace_doc`)
    fn new_project(&mut self) {
        self.release_audio();
        self.set_doc(self.new_doc());
        self.apply_prefs();
        self.update_multicam_open();
        self.message = tr!("新しいプロジェクトを作りました").into();
    }

    /// 今のプロジェクトを新規・別のファイルに替える。保存していない変更・中止になる裏の作業があれば先に確かめる (`replace_dialog`)
    fn replace_doc(&mut self, r: Replace) {
        if self.doc.as_ref().is_some_and(|d| d.editor.dirty) || !self.project_jobs().is_empty() {
            self.confirm_replace = Some(r);
        } else {
            self.do_replace(r);
        }
    }

    fn do_replace(&mut self, r: Replace) {
        match r {
            Replace::New => self.new_project(),
            Replace::Open(p) => self.open(&p),
        }
    }

    /// 新規作成・開くで、保存していない変更・中止になる裏の作業があるときの確認
    fn replace_dialog(&mut self, ctx: &egui::Context) {
        let Some(r) = self.confirm_replace.clone() else { return };
        let (title, verb) = match &r {
            Replace::New => (tr!("新規作成の確認"), tr!("新規作成")),
            Replace::Open(_) => (tr!("開く前の確認"), tr!("開く")),
        };
        let dirty = self.doc.as_ref().is_some_and(|d| d.editor.dirty);
        let jobs = self.project_jobs();
        let mut answer = None;
        egui::Window::new(title).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
            for j in &jobs {
                ui.label(tf!("{j}。{}と中止されます。", if verb == tr!("開く") { tr!("開く") } else { tr!("新規作成する") }));
            }
            if dirty {
                ui.label(tr!("保存していない変更があります。"));
            }
            if let Replace::Open(p) = &r {
                ui.label(RichText::new(tf!("開くファイル: {}", p.display())).small().weak());
            }
            ui.horizontal(|ui| {
                if dirty {
                    if ui.button(tf!("保存して{verb}")).clicked() {
                        answer = Some(true);
                    }
                    if ui.button(tf!("保存せずに{verb}")).clicked() {
                        answer = Some(false);
                    }
                } else if ui.button(if jobs.is_empty() { verb.to_string() } else { tf!("中止して{verb}") }).clicked() {
                    answer = Some(false);
                }
                if ui.button(tr!("キャンセル")).clicked() {
                    self.confirm_replace = None;
                }
            });
        });
        let Some(save) = answer else { return };
        self.confirm_replace = None;
        if save {
            self.save();
            // 保存できたとき (名前を付ける画面でキャンセルしていない) だけ
            if self.doc.as_ref().is_some_and(|d| d.editor.dirty) {
                return;
            }
        }
        // 保存した・保存しないと決めたので、替わったら自動保存を消す (残すと、次の起動で「保存していない作業」として古い中身が出る)。
        // 開けなかった・やめたときは、保存していない作業がそのまま残るので消さない
        if let Some(d) = &self.doc {
            self.autosaver.discard_on_leave(d);
        }
        self.do_replace(r);
    }

    /// 閉じるよう頼まれたとき、保存していない変更や動いている作業があれば、閉じるのをやめて確認を出す。
    /// 最小化している間は画面を描かない (`ui` が呼ばれない) ので、`logic` から呼ぶ。最小化していたら窓を元に戻して確認を見せる
    /// 閉じると途中で終わってしまう裏の作業があるか
    fn jobs_busy(&self) -> bool {
        self.export.busy() || self.proxies.busy() || self.package.busy() || self.html.busy() || self.transcript.busy()
    }

    fn guard_close(&mut self, ctx: &egui::Context) {
        let (asked, minimized) = ctx.input(|i| (i.viewport().close_requested(), i.viewport().minimized == Some(true)));
        if self.allow_close {
            return;
        }
        if let Some(t) = self.closing {
            if !self.jobs_busy() || t.elapsed() > lemonteavideo_ui::close_guard::WAIT {
                self.allow_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            } else {
                if asked {
                    ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                }
                ctx.request_repaint_after(std::time::Duration::from_millis(50));
            }
            return;
        }
        if !asked {
            return;
        }
        if self.doc.as_ref().is_some_and(|d| d.editor.dirty) || self.jobs_busy() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.confirm_close = true;
            if minimized {
                ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            }
            ctx.request_repaint();
        }
    }

    /// 自動保存（自己テストではしない）
    fn autosave_tick(&mut self) {
        // 終了が決まったあとは書かない (「保存せずに終了」で消した自動保存を、閉じるまでの間にもう一度書かないように)
        if self.autotest.is_some() || self.allow_close || self.closing.is_some() {
            return;
        }
        if let Some(d) = &self.doc {
            let minutes = if self.prefs.autosave { self.prefs.autosave_minutes.max(1) } else { 0 };
            self.autosaver.tick(d, minutes);
        }
        self.autosaver.arm_session_end(self.doc.as_ref());
        if let Some(e) = self.autosaver.error.take() {
            self.message = e;
        }
    }

    /// 終了が決まった: 動いている作業を中止し、途中のファイルが片付くのを待ってから閉じる (`guard_close`)
    fn leave(&mut self, ctx: &egui::Context) {
        self.stop_jobs();
        self.closing = Some(Instant::now());
        ctx.request_repaint();
    }

    /// 動いている作業を中止する（途中のファイルは、それぞれのスレッドが片付ける）
    fn stop_jobs(&mut self) {
        self.export.cancel();
        self.proxies.cancel();
        self.package.cancel();
        self.html.cancel();
        self.transcript.cancel_all();
    }

    /// ほかのモーダル (「ようこそ」・変換中など) の後ろに隠れないように、これもモーダルで、最後に出す
    fn close_dialog(&mut self, ctx: &egui::Context) {
        if self.closing.is_some() {
            egui::Modal::new(egui::Id::unique("close-confirm")).show(ctx, |ui| {
                ui.heading(tr!("終了の確認"));
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(tr!("中止して、途中のファイルを片付けています..."));
                });
            });
            return;
        }
        if !self.confirm_close {
            return;
        }
        egui::Modal::new(egui::Id::unique("close-confirm")).show(ctx, |ui| {
            ui.heading(tr!("終了の確認"));
            if self.export.busy() || self.html.busy() {
                ui.label(tr!("書き出し中です。終了すると書き出しは中止されます。"));
            }
            if self.proxies.busy() {
                ui.label(tr!("プロキシを作成中です。終了すると作成中のものは中止されます。"));
            }
            if self.package.busy() {
                ui.label(tr!("受け渡しのファイルを作成中です。終了すると作成は中止されます。"));
            }
            if self.transcript.busy() {
                ui.label(tr!("文字起こし (またはモデルのダウンロード) の途中です。終了すると中止されます。"));
            }
            if self.doc.as_ref().is_some_and(|d| d.editor.dirty) {
                ui.label(tr!("保存していない変更があります。"));
            }
            ui.horizontal(|ui| {
                if ui.button(tr!("保存して終了")).clicked() {
                    self.save();
                    if !self.doc.as_ref().is_some_and(|d| d.editor.dirty) {
                        self.autosaver.discard();
                        self.leave(ctx);
                    }
                    self.confirm_close = false;
                }
                if ui.button(tr!("保存せずに終了")).clicked() {
                    // 保存しないと決めたので、自動保存も消す
                    self.autosaver.discard();
                    self.leave(ctx);
                }
                if ui.button(tr!("キャンセル")).clicked() {
                    self.confirm_close = false;
                }
            });
        });
    }

    fn run_autotest(&mut self, ctx: &egui::Context) {
        let Some(at) = self.autotest.as_mut() else { return };
        let Some(doc) = self.doc.as_mut() else {
            // 新しい版のプロジェクトの案内の窓が出ていれば、撮ってから閉じる
            if (self.newer_app.is_some() || self.load_blocked.is_some()) && at.frames < 300 {
                at.frames += 1;
                if at.frames == 20 {
                    eprintln!("autotest: 開けませんでした: {}", self.message);
                    let (out, done) = (at.out.clone(), at.done.clone());
                    ctx.request_screenshot(move |img| {
                        save_png(&out, &img);
                        done.store(true, std::sync::atomic::Ordering::Release);
                    });
                }
                if !at.done.load(std::sync::atomic::Ordering::Acquire) {
                    ctx.request_repaint();
                    return;
                }
            }
            eprintln!("autotest: 開けませんでした: {}", self.message);
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        };
        if at.start.is_none() && at.opened.get_or_insert_with(Instant::now).elapsed().as_secs_f64() < at.play_after {
            ctx.request_repaint();
            return;
        }
        at.frames += 1;
        let start = *at.start.get_or_insert_with(|| {
            if let Some(a) = &doc.audio {
                a.set_sample_volume(0.0); // 自己テストは無音 (ミキサーのアプリの音量は変えない)
            }
            doc.seek(at.at);
            if let Some(z) = at.zoom {
                doc.px_per_sec = z;
                doc.view_start = (at.at - 200.0 / z).max(0.0);
            }
            doc.set_speed(at.speed);
            doc.set_playing(true);
            if at.proxy_off {
                doc.use_proxy = false;
            }
            Instant::now()
        });
        let el = start.elapsed().as_secs_f64();
        if at.still {
            match at.stage {
                0 => {
                    doc.set_playing(false);
                    doc.seek(at.at);
                    at.stage = 1;
                }
                1 => {
                    // 今の位置・版のフレームが表示されてから少し待つ
                    let ready = self.shown.is_some_and(|k| k.0 == doc.revision() && k.1 == doc.position());
                    if ready {
                        at.stage = 2;
                        at.start = Some(Instant::now());
                    } else if el > 60.0 {
                        println!("autotest: プレビューが出来ません: {:?}", doc.preview.error());
                        at.stage = 2;
                    }
                }
                // マルチカメラのタイルは別に読むので、遅い PC では後から出る
                2 if el > 2.0 => {
                    at.stage = 3;
                    println!("autotest: 合成 {} {:.1} ms, エラー {:?}, GPU の失敗 {:?}", if doc.preview.used_gpu() { "GPU" } else { "CPU" }, doc.preview.last_ms(), doc.preview.error(), doc.preview.gpu_error());
                    let out = at.out.clone();
                    let done = at.done.clone();
                    let export = at.export_to.is_some();
                    ctx.request_screenshot(move |img| {
                        save_png(&out, &img);
                        if !export {
                            done.store(true, std::sync::atomic::Ordering::Release);
                        }
                    });
                    if let Some(p) = at.export_to.clone() {
                        doc.in_point = Some(at.at);
                        doc.out_point = Some(at.at + 2.0);
                        self.export.use_gpu = self.prefs.gpu_compose && !self.cpu_compose;
                        if std::env::args().any(|a| a == "--autotest-export-queue") {
                            self.export.queue_test(doc, &p);
                        } else {
                            self.export.start_test(doc, &p);
                        }
                        // 書き出し中のタイムラインは編集できない (キューに送ったものは写しなので編集できる)
                        doc.export_lock = self.export.exporting_timeline(doc.id).map(|t| used_sequences(&doc.editor.project, &t)).unwrap_or_default();
                        let t = doc.position();
                        let r = doc.apply(lemonteavideo_core::command::Command::AddMarker { timeline_id: doc.seq_id.clone(), time: lemonteavideo_core::Rational::from_seconds_f64(t, 1000), name: "lock".into(), comment: String::new() });
                        println!("autotest: [書き出し中の編集] 書き出し中 {:?} → マーカーを足す {:?}", doc.export_lock, r.as_ref().map(|_| ()));
                        if r.is_ok() {
                            doc.undo();
                        }
                        at.stage = 4;
                        at.start = Some(Instant::now());
                    }
                }
                4 => {
                    // 書き出し中の画面も 1 回撮る (プロジェクトのタブの「書き出し中」の印の確認用。`<出力>_exporting.png`)
                    static SHOT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
                    if self.export.busy() && !SHOT.swap(true, std::sync::atomic::Ordering::Relaxed) {
                        let stem = at.out.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                        let p = at.out.with_file_name(format!("{stem}_exporting.png"));
                        ctx.request_screenshot(move |img| save_png(&p, &img));
                    }
                    self.export.poll();
                    if !self.export.busy() {
                        println!("autotest: {} ({:.1} 秒)", self.export.last_message.clone().unwrap_or_default(), el);
                        at.done.store(true, std::sync::atomic::Ordering::Release);
                        at.stage = 5;
                    } else if el > 300.0 {
                        println!("autotest: 書き出しが終わりません");
                        at.done.store(true, std::sync::atomic::Ordering::Release);
                        at.stage = 5;
                    }
                }
                _ => {}
            }
            if at.done.load(std::sync::atomic::Ordering::Acquire) {
                self.allow_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(50));
            return;
        }
        if at.adjust {
            match at.stage {
                0 => {
                    doc.set_playing(false);
                    self.mc_adjust.open = true;
                    at.stage = 1;
                }
                1 => {
                    // 全アングルの波形が揃うまで待つ（初回は解析に時間がかかる）
                    let p = &doc.editor.project;
                    let mc = p.sequences.iter().find(|s| s.kind == lemonteavideo_core::SequenceKind::Multicam).cloned();
                    let ready = mc.map(|m| m.angles().iter().all(|a| waves::wave_source(p, &a.media_id, a.audio.stream_index).is_some_and(|(wp, ws)| self.waves.get(ctx, &wp, ws).is_some()))).unwrap_or(true);
                    if ready || el > 600.0 {
                        println!("autotest: 波形 {} ({:.0} 秒)", if ready { "準備完了" } else { "時間切れ" }, el);
                        let mc_id = doc.editor.project.sequences.iter().find(|s| s.kind == lemonteavideo_core::SequenceKind::Multicam).map(|s| s.id.clone()).unwrap();
                        match doc.expand_multicam_audio(&mc_id) {
                            Ok(n) => println!("autotest: 音声を展開 {n} 個"),
                            Err(e) => println!("autotest: 展開できません {e}"),
                        }
                        for t in doc.seq().tracks.iter().filter(|t| t.kind == lemonteavideo_core::TrackKind::Audio) {
                            for c in &t.clips {
                                println!("autotest:   {} {:.3}〜{:.3} in {:.3} link={:?}", t.name, c.start.as_f64(), c.end().as_f64(), c.source_in.as_f64(), c.link);
                            }
                        }
                        doc.use_proxy = false;
                        let t = at.at;
                        doc.seek(t);
                        doc.view_start = t - 30.0;
                        doc.px_per_sec = 20.0;
                        at.stage = 2;
                        at.start = Some(Instant::now());
                    }
                }
                2 if el > 4.0 => {
                    at.stage = 3;
                    println!("autotest: プロキシ OFF の合成 {:.0} ms, エラー {:?}", doc.preview.last_ms(), doc.preview.error());
                    let out = at.out.clone();
                    let done = at.done.clone();
                    ctx.request_screenshot(move |img| {
                        save_png(&out, &img);
                        done.store(true, std::sync::atomic::Ordering::Release);
                    });
                }
                _ => {}
            }
            if at.done.load(std::sync::atomic::Ordering::Acquire) {
                self.allow_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
            return;
        }
        if let (true, Some(_)) = (at.proxy, at.features.clone()) {
            // `--import` の後ろのファイルを全部読み込み、同時に作る。作っている途中（3 秒後）の画面を撮る（早く終われば終わったあと）
            let shot = |at: &AutoTest, ctx: &egui::Context| {
                let (out, done) = (at.out.clone(), at.done.clone());
                ctx.request_screenshot(move |img| {
                    save_png(&out, &img);
                    done.store(true, std::sync::atomic::Ordering::Release);
                });
            };
            match at.stage {
                0 => {
                    doc.set_playing(false);
                    let files: Vec<PathBuf> = std::env::args().skip_while(|a| a != "--import").skip(1).take_while(|a| !a.starts_with("--")).map(PathBuf::from).collect();
                    match doc.import(&files) {
                        Ok(ids) => {
                            // 読み込み時に見つかったプロキシは外して、作るところから確かめる（規約の場所にあれば、作らずにそれを使う）
                            for id in &ids {
                                let _ = doc.apply(lemonteavideo_core::command::Command::SetProxy { media_id: id.clone(), proxy: None });
                            }
                            if !at.proxy_menu {
                                println!("autotest: {}", self.proxies.start(doc, Some(&ids)));
                            }
                        }
                        Err(e) => println!("autotest: 読み込めません {e}"),
                    }
                    at.stage = if at.proxy_menu { 10 } else { 1 };
                    at.start = Some(Instant::now());
                }
                10 if el > 0.8 => {
                    // 一覧の下の空いた所から 1 つ目の素材の行までドラッグ (枠で全部を選ぶ)。下に空きがなければ行の左の余白から
                    let rows: Vec<(String, egui::Rect)> = self.media.last_rects.iter().filter(|(id, _)| doc.editor.project.media(id).is_some()).cloned().collect();
                    let view = self.media.last_view.unwrap_or(egui::Rect::NOTHING);
                    let below = rows.last().map(|r| r.1.bottom() + 15.0).unwrap_or(0.0);
                    if rows.len() < 2 {
                        println!("autotest: 素材が 2 つ未満");
                        at.stage = 3;
                        at.done.store(true, std::sync::atomic::Ordering::Release);
                    } else {
                        let r0 = rows[0].1;
                        if below < view.bottom() - 2.0 {
                            at.play(long_drag(0.0, egui::pos2(r0.right() - 30.0, below), egui::pos2(r0.left() + 60.0, r0.center().y), 0.05));
                        } else {
                            let r9 = rows.last().unwrap().1;
                            at.play(long_drag(0.0, egui::pos2(r0.left() - 8.0, r0.center().y), egui::pos2(r9.left() - 8.0, r9.center().y), 0.05));
                        }
                        at.stage = 11;
                    }
                }
                11 if at.script_done(0.4) => {
                    println!("autotest: [枠で選択] {} 個 {:?}", self.media.selected().len(), self.media.selected());
                    let rows: Vec<(String, egui::Rect)> = self.media.last_rects.iter().filter(|(id, _)| doc.editor.project.media(id).is_some()).cloned().collect();
                    at.play(right_click_at(0.0, rows[1].1.center()));
                    at.stage = 12;
                }
                12 if at.script_done(0.5) => {
                    match self.media.last_proxy_button {
                        Some(b) => {
                            let out = at.out.with_file_name(format!("{}_menu.png", at.out.file_stem().unwrap_or_default().to_string_lossy()));
                            ctx.request_screenshot(move |img| save_png(&out, &img));
                            let mut v = click_at(0.3, b.center(), egui::Modifiers::NONE);
                            v.push((0.5, vec![], egui::Modifiers::NONE));
                            at.play(v);
                            at.stage = 13;
                        }
                        None => {
                            println!("autotest: 右クリックのメニューに「プロキシを作成」がない");
                            at.stage = 3;
                            at.done.store(true, std::sync::atomic::Ordering::Release);
                        }
                    }
                }
                13 if at.script_done(0.3) => {
                    println!("autotest: [メニューの「プロキシを作成」] {} (作成中 {})", self.message, self.proxies.busy());
                    at.start = Some(Instant::now());
                    at.stage = 1;
                }
                1 | 2 if !self.proxies.busy() => {
                    println!("autotest: {} ({:.1} 秒)", self.message, el);
                    for m in &doc.editor.project.media {
                        println!("autotest:   {} proxy={:?}", m.path, m.proxy.as_ref().map(|p| (&p.path, p.origin)));
                    }
                    if at.stage == 1 {
                        shot(at, ctx);
                    }
                    at.stage = 3;
                }
                1 if el > 3.0 => {
                    shot(at, ctx);
                    at.stage = 2;
                }
                3 if at.done.load(std::sync::atomic::Ordering::Acquire) => {
                    self.allow_close = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                _ => {}
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
            return;
        }
        if at.fonts {
            let shot_as = |at: &AutoTest, suffix: &str, last: bool| {
                let out = if suffix.is_empty() { at.out.clone() } else { at.out.with_file_name(format!("{}_{suffix}.png", at.out.file_stem().unwrap_or_default().to_string_lossy())) };
                let done = at.done.clone();
                ctx.request_screenshot(move |img| {
                    save_png(&out, &img);
                    if last {
                        done.store(true, std::sync::atomic::Ordering::Release);
                    }
                });
            };
            let set_font = |doc: &mut Doc, spec: &str| {
                let id = doc.selected.first().cloned().unwrap_or_default();
                let Some((ti, ci)) = doc.seq().find_clip(&id) else { return Err("文字のクリップがない".to_string()) };
                let lemonteavideo_core::ClipSource::Text { style, .. } = &doc.seq().tracks[ti].clips[ci].source else { return Err("文字のクリップでない".into()) };
                let st = lemonteavideo_core::TextStyle { font: spec.to_string(), size: doc.seq().settings.height as f64 / 8.0, ..style.clone() };
                doc.apply(lemonteavideo_core::command::Command::SetClipText { timeline_id: doc.seq_id.clone(), clip_id: id, text: Some("フォントの見本 Aa 123".into()), style: Some(st) }).map(|_| ())
            };
            match at.stage {
                0 => {
                    doc.set_playing(false);
                    doc.seek(at.at);
                    let t = Instant::now();
                    let list = lemonteavideo_render::fonts::list();
                    println!("autotest: [フォント] 一覧 {} ファミリー {} 書体 (待ち {:.0} ms)", list.len(), list.iter().map(|f| f.faces.len()).sum::<usize>(), t.elapsed().as_secs_f64() * 1000.0);
                    for q in ["ゴシック", "yu gothic", "游", "meiryo", "ｺﾞｼｯｸ"] {
                        let hits: Vec<&str> = list.iter().filter(|f| f.matches(q)).map(|f| f.name.as_str()).collect();
                        println!("autotest: [フォント] 「{q}」 {} 件: {}", hits.len(), hits.iter().take(12).cloned().collect::<Vec<_>>().join(" / "));
                    }
                    let r = doc.add_text();
                    doc.focus_text = false;
                    let mincho = list.iter().find(|f| f.key == "Yu Mincho").map(|f| f.regular().spec.clone()).unwrap_or_default();
                    let r2 = set_font(doc, &mincho);
                    println!("autotest: [フォント] 文字 {r:?} 游明朝 ({mincho}) {r2:?}");
                    self.fonts.test_favorites = Some(vec!["Yu Mincho".into(), "Meiryo".into(), "Noto Sans JP".into(), "HGSoeiKakupoptai".into()]);
                    self.fonts.open = true;
                    self.fonts.search = "ゴシック".into();
                    at.stage = 1;
                    at.start = Some(Instant::now());
                }
                1 if el > 3.0 => {
                    println!("autotest: [フォント] 見本 {} 個", self.fonts.preview_count());
                    shot_as(at, "search", false);
                    at.stage = 2;
                }
                2 if el > 3.5 => {
                    self.fonts.search.clear();
                    self.fonts.show_current();
                    at.stage = 3;
                }
                3 if el > 6.5 => {
                    println!("autotest: [フォント] 見本 {} 個", self.fonts.preview_count());
                    shot_as(at, "", false);
                    at.stage = 4;
                }
                4 if el > 7.0 => {
                    self.fonts.open = false;
                    let r = set_font(doc, "NoSuchFont-Bold.ttf");
                    println!("autotest: [フォント] ないフォント {r:?} ある? {}", lemonteavideo_render::text::font_available("NoSuchFont-Bold.ttf"));
                    at.stage = 5;
                }
                5 if el > 10.0 => {
                    shot_as(at, "missing", true);
                    at.stage = 6;
                }
                _ => {}
            }
            if at.done.load(std::sync::atomic::Ordering::Acquire) {
                self.allow_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
            return;
        }
        if at.transform {
            match at.stage {
                0 => {
                    doc.set_playing(false);
                    doc.seek(at.at);
                    let r = doc.add_text();
                    let id = doc.selected.first().cloned().unwrap_or_default();
                    let tf = lemonteavideo_core::Transform { x: 500.0, y: -300.0, scale: 1.5, rotation_deg: 10.0, opacity: 1.0, aspect_x: 1.0, aspect_y: 1.0 };
                    let r2 = doc.apply(lemonteavideo_core::command::Command::SetClipTransform { timeline_id: doc.seq_id.clone(), clip_id: id.clone(), transform: Some(tf) });
                    println!("autotest: 文字 {r:?} {id} 変形 {:?}", r2.map(|_| ()));
                    // 文字は拡大を使わない: 拡大 1.5 は大きさ 96 → 144 に繰り入れる
                    if let Some((ti, ci)) = doc.seq().find_clip(&id) {
                        let c = &doc.seq().tracks[ti].clips[ci];
                        if let lemonteavideo_core::ClipSource::Text { style, .. } = &c.source {
                            println!("autotest: [文字の拡大] 大きさ {} 縁取り {} 変形 {:?}", style.size, style.outline_width, c.transform);
                        }
                    }
                    // 「上」「下」の位置: 大きさに合わせて端から離す
                    let h = doc.seq().settings.height as f64;
                    for size in [96.0, 300.0, 600.0] {
                        let st = lemonteavideo_core::TextStyle { size, ..Default::default() };
                        let (t, b) = (inspector::preset_y("テキスト", &st, 1.0, h, inspector::Edge::Top), inspector::preset_y("テキスト", &st, 1.0, h, inspector::Edge::Bottom));
                        println!("autotest: [文字の位置] 画面の高さ {h} 大きさ {size}: 上 {t} 下 {b}");
                    }
                    at.stage = 1;
                    at.start = Some(Instant::now());
                }
                1 if el > 3.0 => {
                    at.stage = 2;
                    let out = at.out.clone();
                    let done = at.done.clone();
                    ctx.request_screenshot(move |img| {
                        save_png(&out, &img);
                        done.store(true, std::sync::atomic::Ordering::Release);
                    });
                }
                _ => {}
            }
            if at.done.load(std::sync::atomic::Ordering::Acquire) {
                self.allow_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
            return;
        }
        if at.folders {
            use lemonteavideo_core::command::Command as C;
            let m = egui::Modifiers::NONE;
            let shown = at.done.load(std::sync::atomic::Ordering::Acquire);
            let shot = |at: &AutoTest, ctx: &egui::Context, out: PathBuf| {
                let done = at.done.clone();
                done.store(false, std::sync::atomic::Ordering::Release);
                ctx.request_screenshot(move |img| {
                    save_png(&out, &img);
                    done.store(true, std::sync::atomic::Ordering::Release);
                });
            };
            let names = |doc: &Doc| doc.editor.project.folders.iter().map(|f| f.name.clone()).collect::<Vec<_>>();
            match at.stage {
                0 if el > 1.0 => {
                    let ids: Vec<String> = doc.editor.project.media.iter().map(|m| m.id.clone()).collect();
                    for (i, n) in ["ライブ", "インタビュー", "BGM"].iter().enumerate() {
                        let f = doc.apply(C::AddFolder { name: n.to_string(), parent: None }).unwrap().created[0].clone();
                        let _ = doc.apply(C::MoveToFolder { media_ids: ids.iter().skip(i).step_by(4).cloned().collect(), folder_ids: vec![], folder: Some(f) });
                    }
                    self.layout.pending_focus = Some(layout::Panel::Project);
                    at.start = Some(Instant::now());
                    at.stage = 1;
                }
                1 if el > 1.0 => {
                    println!("autotest: [フォルダ] 始め {:?}", names(doc));
                    // 最後のフォルダを、最初のフォルダの上の端へ (離さない)
                    if let (Some(a), Some(b)) = (self.media.folder_rects.first(), self.media.folder_rects.last()) {
                        let (from, to) = (b.1.left_center() + egui::vec2(60.0, 0.0), a.1.left_top() + egui::vec2(80.0, 3.0));
                        let mut s = vec![(0.1, vec![ev_move(from)], m), (0.2, vec![ev_button(from, true, m)], m)];
                        s.extend((1..=10).map(|i| (0.2 + i as f64 * 0.04, vec![ev_move(from + (to - from) * (i as f32 / 10.0))], m)));
                        at.play(s);
                    }
                    at.stage = 2;
                }
                2 if at.script_done(0.3) => {
                    shot(at, ctx, at.out.with_file_name(format!("{}_drag.png", at.out.file_stem().unwrap_or_default().to_string_lossy())));
                    at.stage = 3;
                }
                3 if shown => {
                    let to = self.media.folder_rects.first().map_or(egui::Pos2::ZERO, |r| r.1.left_top() + egui::vec2(80.0, 3.0));
                    at.play(vec![(0.0, vec![ev_button(to, false, m)], m)]);
                    at.stage = 4;
                }
                4 if at.script_done(0.4) => {
                    println!("autotest: [フォルダ] 最後のものを先頭へ {:?}", names(doc));
                    shot(at, ctx, at.out.clone());
                    at.stage = 5;
                }
                5 if shown => {
                    self.allow_close = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    at.stage = 6;
                }
                _ => {}
            }
            ctx.request_repaint();
            return;
        }
        // VR のタイムラインに、普通の動画 (`--autotest-vr-space 動画`) と文字を浮かべる: メタデータのない録画を VR と決める → 置く → 見回しながらドラッグ
        if let Some(flat) = at.vr_space.clone() {
            use crate::state::MatchChoice;
            use lemonteavideo_core::command::Command;
            use lemonteavideo_core::ClipSource;
            use lemonteavideo_core::vr::Vr;
            let m = egui::Modifiers::NONE;
            let shot = |at: &AutoTest, ctx: &egui::Context, tail: &str| {
                let (out, done) = (if tail.is_empty() { at.out.clone() } else { at.out.with_file_name(format!("{}_{tail}.png", at.out.file_stem().unwrap_or_default().to_string_lossy())) }, at.done.clone());
                done.store(false, std::sync::atomic::Ordering::Release);
                ctx.request_screenshot(move |img| {
                    save_png(&out, &img);
                    done.store(true, std::sync::atomic::Ordering::Release);
                });
            };
            let shown = at.done.load(std::sync::atomic::Ordering::Acquire);
            let floating = |doc: &Doc| doc.seq().tracks.iter().flat_map(|t| &t.clips).find(|c| doc.selected.contains(&c.id)).cloned();
            match at.stage {
                0 if el > 1.5 => {
                    doc.set_playing(false);
                    let Some(first) = doc.editor.project.media.first().map(|m| m.id.clone()) else { return };
                    println!("autotest: [VR の空間] 種類を決める → {:?}、タイムライン {:?}", vr_space::set_kind(doc, std::slice::from_ref(&first), Some(Vr::HalfLeftRight)), doc.seq().settings.vr);
                    let sid = doc.seq_id.clone();
                    let len = lemonteavideo_core::Rational::integer(8);
                    let put = |doc: &mut Doc, name: &str, source: ClipSource| {
                        let t = doc.apply(Command::AddTrack { timeline_id: sid.clone(), kind: lemonteavideo_core::TrackKind::Video, name: name.into() }).ok()?.created[0].clone();
                        Some(doc.apply(Command::AddClip { timeline_id: sid.clone(), track_id: t, source, start: lemonteavideo_core::Rational::ZERO, source_in: lemonteavideo_core::Rational::ZERO, duration: len, link: None }).ok()?.created[0].clone())
                    };
                    if doc.seq().tracks.iter().all(|t| t.clips.is_empty()) {
                        put(doc, "VR", ClipSource::Media { media_id: first, stream_index: None });
                    }
                    if let Some(p) = &flat {
                        let r = lemonteavideo_media::probe::probe(p).map_err(|e| e.to_string()).and_then(|i| doc.import_probed(vec![(p.clone(), i)], MatchChoice::Keep));
                        println!("autotest: [VR の空間] 普通の動画 {r:?}");
                        if let Ok([id, ..]) = r.as_deref() {
                            let c = put(doc, "普通の動画", ClipSource::Media { media_id: id.clone(), stream_index: None });
                            doc.selected = c.into_iter().collect();
                        }
                    }
                    let h = doc.seq().settings.height as f64;
                    let style = lemonteavideo_core::TextStyle { size: h * 0.09, y: h * 0.4, outline_width: h * 0.006, ..Default::default() };
                    put(doc, "文字", ClipSource::Text { text: "VR に文字".into(), style });
                    doc.seek(at.at);
                    self.look = lemonteavideo_ui::look::Look::from_arg("10,-3,90");
                    at.start = Some(Instant::now());
                    at.stage = 1;
                }
                // 初めて使う PC では、GPU で縮める準備に時間がかかる。絵が出るまで待つ (長くて 15 秒)
                1 if el > 3.0 && (el > 15.0 || doc.preview.latest().is_some_and(|f| f.revision == doc.revision())) => {
                    shot(at, ctx, "look");
                    at.stage = 2;
                }
                2 if shown => {
                    // 見回しながら、枠の中をつかんで右上へ
                    if let Some(p) = floating(doc).and_then(|c| vr_space::center_in_preview(doc, self.preview_place?, Some(&self.look), &c)) {
                        let d = egui::vec2(150.0, -70.0);
                        let mut s = vec![(0.1, vec![ev_move(p)], m), (0.4, vec![ev_button(p, true, m)], m)];
                        s.extend((1..=8).map(|i| (0.4 + i as f64 * 0.04, vec![ev_move(p + d * (i as f32 / 8.0))], m)));
                        s.push((0.9, vec![ev_button(p + d, false, m)], m));
                        at.play(s);
                    }
                    at.start = Some(Instant::now());
                    at.stage = 3;
                }
                3 if at.script_done(2.0) => {
                    println!("autotest: [VR の空間] 右へ 150・上へ 70 ドラッグ → {:?}、見回す向き {} {}、プレビュー {} {:.1} ms, エラー {:?}, GPU の失敗 {:?}", floating(doc).map(|c| c.vr), self.look.yaw, self.look.pitch, if doc.preview.used_gpu() { "GPU" } else { "CPU" }, doc.preview.last_ms(), doc.preview.error(), doc.preview.gpu_error());
                    shot(at, ctx, "moved");
                    at.stage = 4;
                }
                4 if shown => {
                    self.look.on = false;
                    at.start = Some(Instant::now());
                    at.stage = 5;
                }
                5 if el > 2.0 => {
                    shot(at, ctx, "");
                    at.stage = 6;
                }
                6 if shown => {
                    // 素材の右クリックの「VR の種類」を開いて撮る
                    if let Some(r) = self.media.last_rects.iter().find(|(id, _)| doc.editor.project.media(id).is_some()).map(|r| r.1) {
                        at.play(right_click_at(0.0, r.center()));
                    }
                    at.start = Some(Instant::now());
                    at.stage = 7;
                }
                7 if at.script_done(0.5) => {
                    match vr_space::menu_rect(ctx) {
                        Some(r) => at.play(click_at(0.0, r.center(), m)),
                        None => println!("autotest: [VR の空間] 右クリックのメニューに「VR の種類」がない"),
                    }
                    at.start = Some(Instant::now());
                    at.stage = 8;
                }
                8 if at.script_done(0.6) => {
                    shot(at, ctx, "menu");
                    at.stage = 9;
                }
                // VR の映像のクリップを縮めて選ぶ: 枠は両目に出る。右目の側をつかんで動かす
                9 if shown => {
                    egui::Popup::close_all(ctx);
                    if let Some(id) = doc.seq().tracks.first().and_then(|t| t.clips.first()).map(|c| c.id.clone()) {
                        let tf = lemonteavideo_core::Transform { x: 0.0, y: 0.0, scale: 0.6, rotation_deg: 0.0, opacity: 1.0, aspect_x: 1.0, aspect_y: 1.0 };
                        let _ = doc.apply(Command::SetClipTransform { timeline_id: doc.seq_id.clone(), clip_id: id.clone(), transform: Some(tf) });
                        doc.selected = vec![id];
                    }
                    at.start = Some(Instant::now());
                    at.stage = 10;
                }
                10 if el > 1.5 => {
                    if let Some(r) = self.preview_place {
                        let (p, d) = (egui::pos2(r.left() + r.width() * 0.75, r.center().y + 20.0), egui::vec2(60.0, 40.0));
                        let mut s = vec![(0.1, vec![ev_move(p)], m), (0.4, vec![ev_button(p, true, m)], m)];
                        s.extend((1..=8).map(|i| (0.4 + i as f64 * 0.04, vec![ev_move(p + d * (i as f32 / 8.0))], m)));
                        s.push((0.9, vec![ev_button(p + d, false, m)], m));
                        at.play(s);
                    }
                    at.start = Some(Instant::now());
                    at.stage = 11;
                }
                11 if at.script_done(1.5) => {
                    println!("autotest: [VR の空間] 右目の側をつかんで右へ 60・下へ 40 → {:?}", floating(doc).and_then(|c| c.transform));
                    shot(at, ctx, "eyes");
                    at.stage = 12;
                }
                // 動きを見せるトランジションを選ぶ: 欄に、見える範囲の説明と瞳孔間距離が出る
                12 if shown => {
                    if let Some(clip) = doc.selected.first().cloned() {
                        let (s, second) = (state::TrSel { clip, audio: false, head: true }, lemonteavideo_core::Rational::integer(1));
                        let r = doc.set_transition(&s, Some(lemonteavideo_core::Transition { kind: lemonteavideo_core::TransitionKind::Hearts, duration: second }), None);
                        println!("autotest: [VR の空間] ハートのトランジションを付けて選ぶ → {r:?}");
                        doc.selected.clear();
                        doc.selected_transitions = vec![s];
                    }
                    at.start = Some(Instant::now());
                    at.stage = 13;
                }
                13 if el > 1.5 => {
                    shot(at, ctx, "transition");
                    at.stage = 14;
                }
                14 if shown => {
                    self.allow_close = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    at.stage = 15;
                }
                _ => {}
            }
            ctx.request_repaint();
            return;
        }
        if at.vr {
            let m = egui::Modifiers::NONE;
            // 押したまま `d` だけ動かして離す台本
            let drag = |t: f64, p: egui::Pos2, d: egui::Vec2| {
                let mut s = vec![(t, vec![ev_move(p)], m), (t + 0.1, vec![ev_button(p, true, m)], m)];
                s.extend((1..=8).map(|i| (t + 0.1 + i as f64 * 0.04, vec![ev_move(p + d * (i as f32 / 8.0))], m)));
                s.push((t + 0.6, vec![ev_button(p + d, false, m)], m));
                s
            };
            let shot = |at: &AutoTest, ctx: &egui::Context, tail: &str| {
                let (out, done) = (if tail.is_empty() { at.out.clone() } else { at.out.with_file_name(format!("{}_{tail}.png", at.out.file_stem().unwrap_or_default().to_string_lossy())) }, at.done.clone());
                done.store(false, std::sync::atomic::Ordering::Release);
                ctx.request_screenshot(move |img| {
                    save_png(&out, &img);
                    done.store(true, std::sync::atomic::Ordering::Release);
                });
            };
            let shown = at.done.load(std::sync::atomic::Ordering::Acquire);
            let say = |doc: &Doc, what: &str| {
                let s = &doc.seq().settings;
                let c = doc.seq().tracks.iter().flat_map(|t| &t.clips).find_map(|c| c.vr_at(0.0));
                println!("autotest: [VR] {what}: {}x{} {:?}, クリップ {:?}, プレビュー {} {:.1} ms, エラー {:?}, GPU の失敗 {:?}", s.width, s.height, s.vr, c.map(|v| (v.kind, v.yaw, v.pitch, v.fov)), if doc.preview.used_gpu() { "GPU" } else { "CPU" }, doc.preview.last_ms(), doc.preview.error(), doc.preview.gpu_error());
            };
            match at.stage {
                0 if el > 1.5 => {
                    doc.set_playing(false);
                    doc.seek(at.at);
                    self.look = lemonteavideo_ui::look::Look::from_arg("25,-5,80");
                    self.vr_cut = Some(vr_ui::Cut::new(doc, &self.look));
                    at.start = Some(Instant::now());
                    at.stage = 1;
                }
                1 if el > 1.5 => {
                    shot(at, ctx, "cut");
                    at.stage = 2;
                }
                2 if shown => {
                    let r = self.vr_cut.take().map(|c| c.apply(doc));
                    println!("autotest: [VR] 切り出し {r:?}");
                    at.start = Some(Instant::now());
                    at.stage = 3;
                }
                3 if el > 2.5 => {
                    say(doc, "切り出したあと");
                    let mut s = drag(0.1, self.preview_place.map_or(egui::Pos2::ZERO, |r| r.center()), egui::vec2(-80.0, 30.0));
                    s.push((1.0, ev_wheel(2.0, m), m));
                    at.play(s);
                    at.stage = 4;
                }
                4 if at.script_done(1.5) => {
                    say(doc, "プレビューを左へ 80・下へ 30 ドラッグ、ホイールを前へ 2");
                    shot(at, ctx, "one");
                    at.stage = 5;
                }
                5 if shown => {
                    let id = doc.editor.project.media.first().map(|m| m.id.clone()).unwrap_or_default();
                    self.vr_cameras = vr_ui::Cameras::new(doc, &id);
                    at.start = Some(Instant::now());
                    at.stage = 6;
                }
                6 if el > 0.5 => {
                    shot(at, ctx, "cameras");
                    at.stage = 7;
                }
                7 if shown => {
                    println!("autotest: [VR] マルチカメラ {:?}", self.vr_cameras.take().map(|c| c.make(doc)));
                    at.start = Some(Instant::now());
                    at.stage = 8;
                }
                8 if el > 3.0 => {
                    doc.seek(at.at);
                    let t = self.multicam.tile_places.clone();
                    println!("autotest: [VR] タイル {} 枚、{}", t.len(), self.multicam.tile_summary());
                    // 2 枚目を回し、3 枚目に切り替える
                    if let (Some(a), Some(b)) = (t.get(1), t.get(2)) {
                        let mut s = drag(0.3, a.center(), egui::vec2(40.0, 0.0));
                        s.extend(click_at(1.3, b.center(), m));
                        at.play(s);
                    }
                    at.stage = 9;
                }
                9 if at.script_done(1.5) => {
                    let views: Vec<_> = doc.editor.project.sequences.iter().filter(|s| s.kind == lemonteavideo_core::SequenceKind::Multicam).flat_map(|s| &s.tracks).flat_map(|t| &t.clips).filter_map(|c| c.vr.map(|v| (v.yaw, v.pitch, v.fov))).collect();
                    let angle = doc.multicam_clip_at(doc.position()).map(|(_, c)| c.source);
                    println!("autotest: [VR] 2 枚目を右へ 40 ドラッグ、3 枚目をクリック: {views:?}、今のアングル {angle:?}");
                    say(doc, "マルチカメラ");
                    shot(at, ctx, "");
                    at.stage = 10;
                }
                10 if shown => {
                    doc.seek(0.0);
                    doc.set_playing(true);
                    (self.preview_updates, self.multicam.tile_updates) = (0, 0);
                    at.start = Some(Instant::now());
                    at.stage = 11;
                }
                11 if el > at.play => {
                    println!("autotest: [VR] 再生 {el:.1} 秒: プレビュー {:.1} fps、タイル {:.1} fps (デコードしているタイルの分)", self.preview_updates as f64 / el, self.multicam.tile_updates as f64 / el);
                    self.allow_close = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    at.stage = 12;
                }
                _ => {}
            }
            ctx.request_repaint();
            return;
        }
        if !at.animation.is_empty() || at.stage == 900 {
            use draw::auto::Step;
            if at.stage == 0 {
                doc.set_playing(false);
                doc.seek(at.at);
                // 空の台本: 始めから、人が動かしたマウスとキーを受け付けない
                at.play(Vec::new());
                at.stage = 1;
            } else if at.stage == 900 {
                // 最後の画面を撮り終えた
                if at.done.load(std::sync::atomic::Ordering::Acquire) {
                    self.allow_close = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            } else if el > at.memo.first().copied().unwrap_or(1.0) && at.script_done(0.12) && self.draw.auto_ready() && (at.stage != 2 || at.done.swap(false, std::sync::atomic::Ordering::AcqRel)) {
                at.memo = vec![0.0];
                at.stage = 1;
                if let Some(s) = at.animation.pop_front() {
                    match &s {
                        Step::Do(f) => f(&mut self.draw, doc, &mut self.prefs.draw),
                        Step::Panel(p) => self.layout.pending_focus = Some(*p),
                        Step::Reveal(name) => self.fx.reveal = Some(*name),
                        Step::Wait(t) => {
                            at.memo = vec![*t];
                            at.start = Some(Instant::now());
                        }
                        Step::Shot(name) => {
                            println!("autotest: [作画] {name}: {} / 画面 {:.0} fps", self.draw.auto_say(doc), self.ui_fps);
                            let out = if name.is_empty() { at.out.clone() } else { at.out.with_file_name(format!("{}_{name}.png", at.out.file_stem().unwrap_or_default().to_string_lossy())) };
                            let done = at.done.clone();
                            ctx.request_screenshot(move |img| {
                                save_png(&out, &img);
                                done.store(true, std::sync::atomic::Ordering::Release);
                            });
                            at.stage = if at.animation.is_empty() { 900 } else { 2 };
                        }
                        s => {
                            let t = self.draw.auto_input(doc, s);
                            at.play(t);
                        }
                    }
                }
            }
            ctx.request_repaint();
            return;
        }
        if at.dots {
            match at.stage {
                0 if el > 2.0 => {
                    self.prefs.preview_dots = true;
                    at.start = Some(Instant::now());
                    at.stage = 1;
                }
                1 if el > 2.0 => {
                    let p = self.preview_place.map_or(egui::Pos2::ZERO, |r| r.center());
                    println!("autotest: [ドットバイドット] 絵の場所 {:?} (拡大率 {})", self.preview_place, ctx.pixels_per_point());
                    at.play(long_drag(0.0, p, p - egui::vec2(150.0, 60.0), 0.0));
                    at.start = Some(Instant::now());
                    at.stage = 2;
                }
                2 if at.script_done(0.6) => {
                    println!("autotest: [ドットバイドット] 左へ 150・上へ 60 ドラッグ → {:?}", self.preview_place);
                    println!("autotest: [ドットバイドット] の間のプロキシ: {}", if doc.use_proxy { "ON" } else { "OFF" });
                    self.prefs.preview_dots = false;
                    at.start = Some(Instant::now());
                    at.stage = 3;
                }
                3 if el > 1.0 => {
                    println!("autotest: [ドットバイドット] をやめたあとのプロキシ: {}", if doc.use_proxy { "ON" } else { "OFF" });
                    self.allow_close = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    at.stage = 4;
                }
                _ => {}
            }
            return;
        }
        if at.look {
            let m = egui::Modifiers::NONE;
            let say = |l: &lemonteavideo_ui::look::Look, what: &str| println!("autotest: [見回し] {what}: {} {:?} 右 {:.1} 上 {:.1} 画角 {:.1}", if l.on { "見回す" } else { "平面" }, l.eye, l.yaw, l.pitch, l.fov);
            let [view, button] = self.look.places;
            match at.stage {
                0 if el > 1.5 => {
                    doc.set_playing(false);
                    doc.seek(at.at);
                    say(&self.look, "始め");
                    // 切り替えを開いて、上から 2 つ目を選ぶ
                    let mut s = click_at(0.1, button.center(), m);
                    s.extend(click_at(0.6, button.left_bottom() + egui::vec2(30.0, 42.0), m));
                    at.play(s);
                    at.stage = 1;
                }
                1 if at.script_done(0.6) => {
                    say(&self.look, "選んだあと");
                    let c = view.center();
                    let mut s = vec![(0.1, vec![ev_move(c)], m), (0.2, vec![ev_button(c, true, m)], m)];
                    s.extend((1..=10).map(|i| (0.2 + i as f64 * 0.04, vec![ev_move(c + egui::vec2(-12.0, 4.0) * i as f32)], m)));
                    s.push((0.8, vec![ev_button(c + egui::vec2(-120.0, 40.0), false, m)], m));
                    at.play(s);
                    at.stage = 2;
                }
                2 if at.script_done(0.3) => {
                    say(&self.look, "左へ 120・下へ 40 ドラッグ");
                    at.play(vec![(0.1, ev_wheel(3.0, m), m)]);
                    at.stage = 3;
                }
                3 if at.script_done(1.2) => {
                    say(&self.look, "ホイールを前へ 3");
                    println!("autotest: [見回し] プレビューの大きさ {:?}, クリップ {:?}", self.shown.map(|k| (k.2, k.3)), doc.selected);
                    let (out, done) = (at.out.clone(), at.done.clone());
                    ctx.request_screenshot(move |img| {
                        save_png(&out, &img);
                        done.store(true, std::sync::atomic::Ordering::Release);
                    });
                    at.stage = 4;
                }
                4 if at.done.load(std::sync::atomic::Ordering::Acquire) => {
                    let mut s = click_at(0.1, view.center(), m);
                    s.extend(click_at(0.3, view.center(), m));
                    at.play(s);
                    at.stage = 5;
                }
                5 if at.script_done(0.4) => {
                    say(&self.look, "ダブルクリック");
                    self.allow_close = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    at.stage = 6;
                }
                _ => {}
            }
            ctx.request_repaint();
            return;
        }
        if let Some(src) = at.source.clone() {
            let arg = |k: &str| {
                let a: Vec<String> = std::env::args().collect();
                a.iter().position(|x| x == k).and_then(|i| a.get(i + 1)).cloned()
            };
            let shot = |at: &AutoTest, ctx: &egui::Context, out: PathBuf| {
                let done = at.done.clone();
                done.store(false, std::sync::atomic::Ordering::Release);
                ctx.request_screenshot(move |img| {
                    save_png(&out, &img);
                    done.store(true, std::sync::atomic::Ordering::Release);
                });
            };
            static AFTER_SEEK: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
            // 反映したあとのプレビューの失敗を、出たときにすぐ書く（すぐ消える失敗も見逃さない）
            if at.stage >= 3 {
                static LAST: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);
                let e = doc.preview.error();
                let mut last = LAST.lock().unwrap();
                if *last != e {
                    println!("autotest: [映像の確認] 段階 {} {:.2} 秒 プレビュー エラー {e:?}", at.stage, el);
                    *last = e;
                }
                // 音の大きさ（ゲージの一番大きかった値）も、大きくなったら書く
                static LOUD: std::sync::Mutex<f32> = std::sync::Mutex::new(-200.0);
                if let Some(m) = self.meter.max_db() {
                    let mut l = LOUD.lock().unwrap();
                    if m > *l + 1.0 {
                        println!("autotest: [映像の確認] 段階 {} {:.2} 秒 再生位置 {:.2} 音の一番大きい値 {m:+.1} dBTP", at.stage, el, doc.position());
                        *l = m;
                    }
                }
            }
            match at.stage {
                0 => {
                    doc.set_playing(false);
                    at.stage = 1;
                    at.start = Some(Instant::now());
                    // --source-via: place (既定。読み込んで置く) / add (メニューの「素材を追加」・素材パネルへのドロップと同じ経路) /
                    // manual (add で読み込み、自動で出なければ素材の右クリックの「映像の設定」と同じく手で開く)
                    // --source-also ファイル: 同じ形の素材をもう 1 つ一緒に読み込む (同じ答えを使う、の確認)
                    let mut files = vec![src.clone()];
                    files.extend(arg("--source-also").map(PathBuf::from));
                    match arg("--source-via").as_deref() {
                        Some("add") | Some("manual") => self.request_import(files, ImportThen::Add),
                        _ => self.run_import(files, ImportThen::Place),
                    }
                    println!("autotest: [映像の確認] 読み込み ({}) {}", arg("--source-via").unwrap_or("place".into()), self.message);
                }
                1 if arg("--source-via").as_deref() == Some("manual") && self.source.open.is_none() && el > 3.0 => {
                    let doc = self.doc.as_ref().unwrap();
                    let id = doc.editor.project.media.last().map(|m| m.id.clone()).unwrap_or_default();
                    let r = self.source.open_for(ctx, doc, &id);
                    println!("autotest: [映像の確認] 手で開く {id} → {r:?}");
                    at.start = Some(Instant::now());
                }
                1 => {
                    // 映像トラックを選ぶ（一覧が出来てから 1 回）
                    if let (Some(n), Some(r)) = (arg("--source-track").and_then(|n| n.parse::<usize>().ok()), self.source.open.as_mut()) {
                        if let Some(want) = r.tracks.get(n.saturating_sub(1)).map(|v| v.stream_index) {
                            if r.track() != Some(want) {
                                println!("autotest: [映像の確認] 映像トラック {:?} から {n} 番目 (#{want}) を選ぶ", r.tracks.iter().map(|v| (v.stream_index, v.width, v.height)).collect::<Vec<_>>());
                                r.set_track(ctx, want);
                                at.start = Some(Instant::now());
                            }
                        }
                    }
                    // --source-tiles 2x2 (下へ並べるなら 2x2d): 映像トラックを 1 枚につなぐ
                    if let (Some(g), Some(r)) = (arg("--source-tiles"), self.source.open.as_mut().filter(|r| r.fx.tiles.is_none() && r.tracks_ready())) {
                        let down = g.ends_with('d');
                        if let Some((c, w)) = g.trim_end_matches('d').split_once('x').and_then(|(a, b)| Some((a.parse().ok()?, b.parse().ok()?))) {
                            r.set_tiles(ctx, Some(lemonteavideo_core::source::TileGrid { cols: c, rows: w, down }));
                            println!("autotest: [映像の確認] つなげる並び {:?} → {:?}", r.grids.iter().map(|g| g.1.label()).collect::<Vec<_>>(), r.fx.tiles);
                            at.start = Some(Instant::now());
                        }
                    }
                    // 見比べる映像の位置を移す（--source-seek 秒。シークバーと同じ。作り直してから撮る）
                    if let (Some(t), Some(r)) = (arg("--source-seek").and_then(|n| n.parse::<f64>().ok()), self.source.open.as_mut()) {
                        if r.compare_ready() && (r.compare_start() - t).abs() > 1e-3 {
                            r.seek_compare(t);
                            println!("autotest: [映像の確認] 見比べる映像を {:.2} 秒から作り直す", r.compare_start());
                            at.start = Some(Instant::now());
                        }
                    }
                    let r = self.source.open.as_ref();
                    let ready = r.is_some_and(|r| r.detected() && r.tracks_ready() && r.tiles_ready() && (r.compare_ready() || !r.wants_compare()));
                    if (ready && el > 2.0) || el > 30.0 {
                        println!("autotest: [映像の確認] 画面 {} 調べた {:?} 比べる映像 {:?}", r.is_some(), r.map(|r| r.detected()), r.map(|r| r.compare_ready()));
                        shot(at, ctx, at.out.clone());
                        at.stage = 2;
                    }
                }
                // --source-later: 「後で決める」にして、タイムラインの上の帯を撮る (_applied.png)
                2 if at.done.load(std::sync::atomic::Ordering::Acquire) && std::env::args().any(|a| a == "--source-later") => {
                    self.source.defer_open(self.doc.as_ref().unwrap());
                    println!("autotest: [映像の確認] 後で決める → 後にした素材 {} 個", self.source.deferred_len());
                    at.stage = 3;
                    at.start = Some(Instant::now());
                }
                2 if at.done.load(std::sync::atomic::Ordering::Acquire) => {
                    let Some(r) = self.source.open.take() else {
                        println!("autotest: [映像の確認] 確認画面が出ませんでした");
                        self.allow_close = true;
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        return;
                    };
                    let doc = self.doc.as_mut().unwrap();
                    let mut fx = r.fx.clone();
                    if let Some(m) = arg("--source-method") {
                        fx.deinterlace = match m.as_str() {
                            "bob" => lemonteavideo_core::Deinterlace::Bob,
                            "ivtc" => lemonteavideo_core::Deinterlace::Ivtc,
                            "shift" => lemonteavideo_core::Deinterlace::FieldShift,
                            "off" => lemonteavideo_core::Deinterlace::Off,
                            _ => lemonteavideo_core::Deinterlace::Quality,
                        };
                    }
                    // --source-place all|one: 映像が何本もあるファイルを、すべて置く / 1 本を選ぶ
                    match arg("--source-place").as_deref() {
                        Some("one") => fx.one_video_track = true,
                        Some("all") => fx.one_video_track = false,
                        _ => {}
                    }
                    match arg("--source-order").as_deref() {
                        Some("tff") => fx.field_order = Some(lemonteavideo_core::FieldOrder::Tff),
                        Some("bff") => fx.field_order = Some(lemonteavideo_core::FieldOrder::Bff),
                        _ => {}
                    }
                    let v = doc.editor.project.media(&r.media_id).and_then(|m| m.info.as_ref()?.video.clone());
                    if let (Some(a), Some(v)) = (arg("--source-aspect"), v.as_ref()) {
                        if let Some((w, h)) = a.split_once(':').and_then(|(w, h)| Some((w.parse::<i64>().ok()?, h.parse::<i64>().ok()?))) {
                            fx.pixel_aspect = Some(lemonteavideo_core::SourceFx::pixel_aspect_for(v.width, v.height, lemonteavideo_core::Rational::new(w, h)));
                        }
                    }
                    if let (Some(c), Some(v)) = (arg("--source-crop"), v.as_ref()) {
                        if let Some((w, h)) = c.split_once('x').and_then(|(w, h)| Some((w.parse::<u32>().ok()?, h.parse::<u32>().ok()?))) {
                            fx.crop = Some(lemonteavideo_core::Crop::centered(v.width, v.height, w, h));
                        }
                    }
                    // --source-as-shown: タイムライン設定を合わせるかは画面の既定のまま (ほかは合わせる)
                    let timeline = if std::env::args().any(|a| a == "--source-as-shown") { r.match_timeline } else { true };
                    println!("autotest: [映像の確認] タイムライン設定も合わせる (画面の既定) {} → {timeline}", r.match_timeline);
                    let res = source_ui::apply(doc, &r.media_id, fx.clone(), timeline);
                    lemonteavideo_media::source_fx::sync_project(&doc.editor.project);
                    let out = doc.editor.project.media(&r.media_id).and_then(|m| m.video_out());
                    let s = &doc.seq().settings;
                    println!(
                        "autotest: [映像の確認] 反映 {fx:?} → {res:?} 出す映像 {:?} タイムライン {}x{} {}",
                        out.map(|v| (v.width, v.height, v.frame_rate)),
                        s.width,
                        s.height,
                        s.frame_rate
                    );
                    // 置いたクリップ（タイムラインの長さ・ずれの確認）
                    for t in &doc.seq().tracks {
                        for c in &t.clips {
                            println!("autotest: [映像の確認] クリップ {} {:?} 開始 {} 長さ {}", t.name, c.source, c.start, c.duration);
                        }
                    }
                    doc.seek(1.0);
                    // --source-switch one|all: 反映したあとで確認画面を開き直し、置き方を替えて反映し直す（実機で「すべて置く」→「1 本を選ぶ」）
                    at.stage = if arg("--source-switch").is_some() { 7 } else { 3 };
                    at.start = Some(Instant::now());
                }
                7 if el > 4.0 => {
                    let out = at.out.with_file_name(format!("{}_before_switch.png", at.out.file_stem().unwrap_or_default().to_string_lossy()));
                    println!("autotest: [映像の確認] 替える前 プレビュー エラー {:?}", doc.preview.error());
                    shot(at, ctx, out);
                    at.stage = 8;
                }
                8 if at.done.load(std::sync::atomic::Ordering::Acquire) => {
                    // --source-mute-others: 替える前に、上の映像トラックを隠し、2 本目からの音声トラックをミュートする
                    if std::env::args().any(|a| a == "--source-mute-others") {
                        let doc = self.doc.as_mut().unwrap();
                        let mut seen = std::collections::HashSet::new();
                        let others: Vec<String> = doc.seq().tracks.iter().filter(|t| !seen.insert(t.kind == lemonteavideo_core::TrackKind::Video)).map(|t| t.id.clone()).collect();
                        for t in others {
                            let r = doc.apply(lemonteavideo_core::command::Command::SetTrack { timeline_id: doc.seq_id.clone(), track_id: t.clone(), name: None, muted: Some(true), gain_db: None });
                            println!("autotest: [映像の確認] トラック {t} を隠す・ミュート {:?}", r.map(|_| ()));
                        }
                    }
                    let doc = self.doc.as_ref().unwrap();
                    let id = doc.editor.project.media.last().map(|m| m.id.clone()).unwrap_or_default();
                    let r = self.source.open_for(ctx, doc, &id);
                    println!("autotest: [映像の確認] 開き直す {id} → {r:?}");
                    // --source-switch-at 秒: その位置で替える、--source-switch-play: 再生しながら替える
                    let doc = self.doc.as_mut().unwrap();
                    if let Some(t) = arg("--source-switch-at").and_then(|t| t.parse::<f64>().ok()) {
                        doc.seek(t);
                    }
                    if std::env::args().any(|a| a == "--source-switch-play") {
                        doc.set_playing(true);
                    }
                    at.stage = 9;
                    at.start = Some(Instant::now());
                }
                9 => {
                    let r = self.source.open.as_ref();
                    let ready = r.is_some_and(|r| r.detected() && r.tracks_ready());
                    if (ready && el > 2.0) || el > 30.0 {
                        let Some(r) = self.source.open.take() else { return };
                        let doc = self.doc.as_mut().unwrap();
                        let mut fx = r.fx.clone();
                        fx.one_video_track = arg("--source-switch").as_deref() == Some("one");
                        let res = source_ui::apply(doc, &r.media_id, fx.clone(), r.match_timeline);
                        lemonteavideo_media::source_fx::sync_project(&doc.editor.project);
                        println!("autotest: [映像の確認] 置き方を替えて反映 {fx:?} → {res:?}");
                        for t in &doc.seq().tracks {
                            for c in &t.clips {
                                println!("autotest: [映像の確認] クリップ {} {:?} 開始 {} 長さ {}", t.name, c.source, c.start, c.duration);
                            }
                        }
                        if arg("--source-switch-at").is_none() && !std::env::args().any(|a| a == "--source-switch-play") {
                            doc.seek(1.0);
                        }
                        at.stage = 3;
                        at.start = Some(Instant::now());
                    }
                }
                // --source-after-seek 秒: 反映したあとで遠くへシークして再生する（実機で失敗が出た手順）
                // （--source-back-to-zero なら、遠くへシークしてから 0 に戻して再生する）
                3 if el > 2.0 && arg("--source-after-seek").is_some() && AFTER_SEEK.load(std::sync::atomic::Ordering::Relaxed) == 0 => {
                    AFTER_SEEK.store(1, std::sync::atomic::Ordering::Relaxed);
                    let t = arg("--source-after-seek").and_then(|t| t.parse::<f64>().ok()).unwrap_or(1800.0);
                    doc.seek(t);
                    if std::env::args().any(|a| a == "--source-back-to-zero") {
                        println!("autotest: [映像の確認] {t} 秒へシーク");
                    } else {
                        doc.set_playing(true);
                        println!("autotest: [映像の確認] {t} 秒へシークして再生");
                    }
                }
                3 if el > 4.0 && std::env::args().any(|a| a == "--source-back-to-zero") && AFTER_SEEK.load(std::sync::atomic::Ordering::Relaxed) == 1 => {
                    AFTER_SEEK.store(2, std::sync::atomic::Ordering::Relaxed);
                    doc.seek(0.0);
                    doc.set_playing(true);
                    println!("autotest: [映像の確認] 0 秒に戻して再生");
                }
                3 if el > if arg("--source-after-seek").is_some() { 12.0 } else { 4.0 } => {
                    let out = at.out.with_file_name(format!("{}_applied.png", at.out.file_stem().unwrap_or_default().to_string_lossy()));
                    println!("autotest: [映像の確認] プレビュー エラー {:?}", doc.preview.error());
                    shot(at, ctx, out);
                    at.stage = 4;
                }
                // --source-hide-top: いちばん上の映像トラックを隠して、下のトラック（映像が何本もあるファイルの、番号の小さい映像トラック）を撮る
                4 if at.done.load(std::sync::atomic::Ordering::Acquire) && std::env::args().any(|a| a == "--source-hide-top") => {
                    let top = doc.seq().tracks.iter().rfind(|t| t.kind == lemonteavideo_core::TrackKind::Video && !t.clips.is_empty()).map(|t| t.id.clone());
                    if let Some(t) = top {
                        let r = doc.apply(lemonteavideo_core::command::Command::SetTrack { timeline_id: doc.seq_id.clone(), track_id: t.clone(), name: None, muted: Some(true), gain_db: None });
                        println!("autotest: [映像の確認] いちばん上の映像トラック {t} を隠す {:?}", r.map(|_| ()));
                    }
                    at.stage = 5;
                    at.start = Some(Instant::now());
                }
                4 if at.done.load(std::sync::atomic::Ordering::Acquire) => {
                    self.allow_close = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                5 if el > 4.0 => {
                    let out = at.out.with_file_name(format!("{}_bottom.png", at.out.file_stem().unwrap_or_default().to_string_lossy()));
                    println!("autotest: [映像の確認] 下のトラック プレビュー エラー {:?}", doc.preview.error());
                    shot(at, ctx, out);
                    at.stage = 6;
                }
                6 if at.done.load(std::sync::atomic::Ordering::Acquire) => {
                    self.allow_close = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                _ => {}
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
            return;
        }
        if let Some(svg) = at.svg.clone() {
            match at.stage {
                0 => {
                    doc.set_playing(false);
                    let r = doc.import(std::slice::from_ref(&svg)).and_then(|ids| {
                        doc.seek(0.0);
                        doc.place(lemonteavideo_core::ClipSource::Media { media_id: ids[0].clone(), stream_index: None })
                    });
                    let id = doc.selected.first().cloned().unwrap_or_default();
                    let tf = lemonteavideo_core::Transform { x: 0.0, y: 0.0, scale: 4.0, rotation_deg: 0.0, opacity: 1.0, aspect_x: 1.0, aspect_y: 1.0 };
                    let r2 = doc.apply(lemonteavideo_core::command::Command::SetClipTransform { timeline_id: doc.seq_id.clone(), clip_id: id, transform: Some(tf) });
                    println!("autotest: [SVG] 置く {r:?} 4 倍 {:?} タイムライン {}x{}", r2.map(|_| ()), doc.seq().settings.width, doc.seq().settings.height);
                    doc.seek(1.0);
                    at.stage = 1;
                }
                1 if el > 3.0 => {
                    at.stage = 2;
                    let out = at.out.clone();
                    let done = at.done.clone();
                    ctx.request_screenshot(move |img| {
                        save_png(&out, &img);
                        done.store(true, std::sync::atomic::Ordering::Release);
                    });
                }
                _ => {}
            }
            if at.done.load(std::sync::atomic::Ordering::Acquire) {
                self.allow_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
            return;
        }
        if at.match_files.len() == 2 {
            let mut to_import = None;
            match at.stage {
                0 => {
                    doc.set_playing(false);
                    let r = doc.import(&at.match_files[..1]).and_then(|ids| {
                        doc.seek(0.0);
                        doc.place(lemonteavideo_core::ClipSource::Media { media_id: ids[0].clone(), stream_index: None })
                    });
                    let r2 = doc.add_text();
                    println!("autotest: [確認] 画像 {r:?} 文字 {r2:?}");
                    to_import = Some(vec![at.match_files[1].clone()]);
                    at.stage = 1;
                }
                1 if el > 3.0 => {
                    at.stage = 2;
                    let out = at.out.clone();
                    let done = at.done.clone();
                    ctx.request_screenshot(move |img| {
                        save_png(&out, &img);
                        done.store(true, std::sync::atomic::Ordering::Release);
                    });
                }
                _ => {}
            }
            let finished = at.done.load(std::sync::atomic::Ordering::Acquire);
            if let Some(video) = to_import {
                self.run_import(video, ImportThen::Add);
                println!("autotest: [確認] 確認の画面 {}", self.pending_match.as_ref().map(|p| format!("あり: 画像 {} 個 最大 {:.0}%", p.plan.upscaled_images, p.plan.max_scale * 100.0)).unwrap_or("なし".into()));
            }
            if finished {
                self.allow_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
            return;
        }
        if at.keyframes {
            use lemonteavideo_core::command::Command;
            use lemonteavideo_core::keyframe::Param;
            use lemonteavideo_core::{Interp, Keyframe, Rational};
            let shot = |at: &mut AutoTest, ctx: &egui::Context, n: u32| {
                let out = at.out.with_file_name(format!("{}_{n}.png", at.out.file_stem().unwrap_or_default().to_string_lossy()));
                let done = at.done.clone();
                done.store(false, std::sync::atomic::Ordering::Release);
                ctx.request_screenshot(move |img| {
                    save_png(&out, &img);
                    done.store(true, std::sync::atomic::Ordering::Release);
                });
            };
            let done = at.done.load(std::sync::atomic::Ordering::Acquire);
            match at.stage {
                0 => {
                    doc.set_playing(false);
                    doc.seek(at.at);
                    let sid = doc.seq_id.clone();
                    let found = doc
                        .seq()
                        .tracks
                        .iter()
                        .filter(|t| t.kind == lemonteavideo_core::TrackKind::Video)
                        .flat_map(|t| t.clips.iter().map(move |c| (t.id.clone(), c)))
                        .find(|(_, c)| c.start.as_f64() <= at.at && at.at < c.end().as_f64())
                        .map(|(t, c)| (t, c.id.clone(), c.start, c.source_in, c.duration));
                    if let Some((track_id, id, start, source_in, dur)) = found {
                        // クリップの頭から 4 秒（短ければクリップの長さ）のあいだに打つ
                        let len = dur.as_f64().min(4.0);
                        let local = |k: f64| source_in + Rational::from_seconds_f64((at.at - start.as_f64() - len / 2.0).max(0.0) + len * k, 1000);
                        let key = |k: f64, v: f64, i: Interp| Keyframe { time: local(k), value: v, interp: i, handles: None };
                        let mut bez = key(0.5, 0.0, Interp::Bezier);
                        bez.handles = Some([0.3, 300.0, 0.7, -100.0]);
                        let sets = [
                            (Param::X, vec![key(0.0, -400.0, Interp::EaseInOut), bez, key(1.0, 400.0, Interp::Linear)]),
                            (Param::Opacity, vec![key(0.0, 0.2, Interp::Linear), key(0.6, 1.0, Interp::Hold), key(1.0, 0.5, Interp::Linear)]),
                            (Param::Exposure, vec![key(0.0, -1.0, Interp::EaseOut), key(1.0, 1.0, Interp::Linear)]),
                        ];
                        let r = doc.apply(Command::SetClipKeyframes { timeline_id: sid.clone(), clip_id: id.clone(), param: Param::X, keyframes: sets[0].1.clone() });
                        println!("autotest: [編集拡張] オフでキーフレームを打つ → {:?}", r.map(|_| ()));
                        let mut st = doc.seq().settings.clone();
                        st.edit_extended = true;
                        st.color_extended = true;
                        let r = doc.apply(Command::SetTimelineSettings { timeline_id: sid.clone(), settings: st.clone(), adjust: None });
                        println!("autotest: [編集拡張] オンにする → {:?}", r.map(|_| ()));
                        for (p, keys) in sets {
                            let r = doc.apply(Command::SetClipKeyframes { timeline_id: sid.clone(), clip_id: id.clone(), param: p, keyframes: keys });
                            println!("autotest: [編集拡張] {} のキーフレーム → {:?}", p.label(), r.map(|_| ()));
                        }
                        let off = lemonteavideo_core::SequenceSettings { edit_extended: false, ..st.clone() };
                        let r = doc.apply(Command::SetTimelineSettings { timeline_id: sid.clone(), settings: off, adjust: None });
                        println!("autotest: [編集拡張] キーフレームがあるのにオフにする → {:?}", r.map(|_| ()));
                        println!("autotest: [編集拡張] キーフレームを使っているクリップ {:?}", doc.editor.project.keyframe_users(&sid));
                        at.names = vec![track_id, id.clone()];
                        self.timeline.kf.graph = Some((id.clone(), Param::X.into()));
                        doc.selected = vec![id.clone()];
                        doc.selected_transitions.clear();
                        // 値の確認: 再生位置の値
                        if let Some((ti, ci)) = doc.seq().find_clip(&id) {
                            let c = &doc.seq().tracks[ti].clips[ci];
                            let l = c.local_time(Rational::from_seconds_f64(at.at, 1000)).as_f64();
                            println!("autotest: [編集拡張] 再生位置の値: 位置 X {:.1} / 不透明度 {:.2} / 露出 {:+.2}", c.value_at(Param::X, l), c.value_at(Param::Opacity, l), c.value_at(Param::Exposure, l));
                        }
                    } else {
                        println!("autotest: [編集拡張] 再生位置に映像のクリップがありません");
                    }
                    at.memo = vec![el];
                    at.stage = 10;
                }
                // クリップの ◆ をクリックして、そのクリップを展開する（画面の操作で確かめる）
                10 if el > at.memo[0] + 2.0 => {
                    let badge = at.names.get(1).and_then(|id| self.timeline.kf.badges.iter().find(|b| &b.0 == id)).map(|b| b.1);
                    match badge {
                        Some(r) => at.play(click_at(0.0, r.center(), egui::Modifiers::NONE)),
                        None => println!("autotest: [編集拡張] クリップの ◆ が見つかりません"),
                    }
                    at.stage = 11;
                }
                11 if at.script_done(0.5) => {
                    let open = at.names.get(1).is_some_and(|id| self.timeline.kf.is_expanded(id));
                    // 読み込み直後で配置が動いていてクリックが外れたときは、位置を取り直して 1 回だけ押し直す
                    if !open && at.memo.len() == 1 {
                        println!("autotest: [編集拡張] ◆ のクリックが外れたので押し直す");
                        at.memo.push(el);
                        at.stage = 10;
                        ctx.request_repaint();
                        return;
                    }
                    let others = self.timeline.kf.expanded.len();
                    println!("autotest: [編集拡張] クリップの ◆ をクリックして展開 → {} (開いているクリップ {others} 個)", if open { "展開した" } else { "展開しない (失敗)" });
                    // リンクしたクリップ (マルチカメラの映像) を右クリックしてメニューを撮る (_0)
                    let g = self.timeline.geom.clone().unwrap_or_default();
                    let target = at.names.get(1).and_then(|id| doc.seq().find_clip(id).map(|(ti, ci)| (doc.seq().tracks[ti].id.clone(), doc.seq().tracks[ti].clips[ci].clone())));
                    match target.and_then(|(tid, c)| g.rows.iter().find(|r| r.0 == tid).map(|r| (c, r.1, r.2))) {
                        Some((c, y, h)) => {
                            println!("autotest: [編集拡張] 右クリックするクリップのリンク: {:?}", c.link);
                            let x = g.area_left + ((c.start.as_f64() + c.duration.as_f64() * 0.3 - g.view_start) * g.px_per_sec) as f32;
                            at.play(right_click_at(0.0, egui::pos2(x, y + h * 0.6)));
                        }
                        None => println!("autotest: [編集拡張] 右クリックするクリップが見つかりません"),
                    }
                    at.stage = 12;
                }
                12 if at.script_done(0.8) => {
                    shot(at, ctx, 0);
                    at.stage = 13;
                }
                13 if done => {
                    let esc = |pressed| egui::Event::Key { key: egui::Key::Escape, physical_key: None, pressed, repeat: false, modifiers: egui::Modifiers::NONE };
                    at.play(vec![(0.0, vec![esc(true)], egui::Modifiers::NONE), (0.05, vec![esc(false)], egui::Modifiers::NONE)]);
                    at.stage = 14;
                }
                // キーフレームのないクリップにも ◇ が出ていて、押すとそれが開き、同じトラックの前のクリップは閉じる
                14 if at.script_done(0.5) => {
                    let seq = doc.seq();
                    let keyless: Vec<&lemonteavideo_core::Clip> = seq.tracks.iter().flat_map(|t| t.clips.iter()).filter(|c| c.keyframes.is_empty()).collect();
                    let with_badge = keyless.iter().filter(|c| self.timeline.kf.badges.iter().any(|b| b.0 == c.id)).count();
                    println!("autotest: [編集拡張] キーフレームのないクリップ {} 個のうち ◇ が出ているもの {with_badge} 個 (見えている所)", keyless.len());
                    let same_track = at.names.get(1).and_then(|id| seq.find_clip(id)).and_then(|(ti, _)| seq.tracks[ti].clips.iter().find(|c| c.keyframes.is_empty() && self.timeline.kf.badges.iter().any(|b| b.0 == c.id)).map(|c| c.id.clone()));
                    match same_track.as_ref().and_then(|id| self.timeline.kf.badges.iter().find(|b| &b.0 == id)) {
                        Some((_, r)) => at.play(click_at(0.0, r.center(), egui::Modifiers::NONE)),
                        None => println!("autotest: [編集拡張] 同じトラックのキーフレームのないクリップの ◇ が見つかりません"),
                    }
                    at.names.push(same_track.unwrap_or_default());
                    at.stage = 15;
                }
                15 if at.script_done(0.5) => {
                    let kf = &self.timeline.kf;
                    let (a, b) = (at.names.get(1).is_some_and(|id| kf.is_expanded(id)), at.names.get(2).is_some_and(|id| kf.is_expanded(id)));
                    println!("autotest: [編集拡張] キーフレームのないクリップの ◇ を押す → 押したもの {}・前のもの {} (開いているクリップ {} 個)", if b { "開いた" } else { "開かない (失敗)" }, if a { "開いたまま (失敗)" } else { "閉じた" }, kf.expanded.len());
                    // 画面写真はキーフレームのあるクリップを開いた状態で撮る
                    if let Some(id) = at.names.get(1).cloned() {
                        let seq = doc.seq().clone();
                        self.timeline.kf.toggle(&seq, &id);
                    }
                    at.memo = vec![el];
                    at.stage = 1;
                }
                1 if el > at.memo[0] + 4.0 => {
                    println!("autotest: [編集拡張] プレビューの合成: {} {:.1} ms, エラー {:?}, GPU の失敗 {:?}", if doc.preview.used_gpu() { "GPU" } else { "CPU" }, doc.preview.last_ms(), doc.preview.error(), doc.preview.gpu_error());
                    shot(at, ctx, 1);
                    at.stage = 2;
                }
                2 if done => {
                    self.seq_settings = Some(doc.seq().settings.clone());
                    at.memo = vec![el];
                    at.stage = 3;
                }
                3 if el > at.memo[0] + 3.0 => {
                    shot(at, ctx, 2);
                    at.stage = 4;
                }
                // 分割ツールの Shift+クリックで、キーフレームのあるクリップの途中ですべてのトラックを切る。値は分割の前後で同じ
                4 if done => {
                    self.seq_settings = None;
                    let g = self.timeline.geom.clone().unwrap_or_default();
                    let target = at.names.get(1).and_then(|id| doc.seq().find_clip(id).map(|(ti, ci)| (doc.seq().tracks[ti].id.clone(), doc.seq().tracks[ti].clips[ci].clone())));
                    match target.and_then(|(tid, c)| g.rows.iter().find(|r| r.0 == tid).map(|r| (c, r.1, r.2))) {
                        Some((c, y, h)) => {
                            // キーフレームを打った区間（クリップの頭から最大 4 秒）の 3 割の所 = 最初の 2 つのキーフレームの間
                            let ts = c.start.as_f64() + c.duration.as_f64().min(4.0) * 0.3;
                            let x = g.area_left + ((ts - g.view_start) * g.px_per_sec) as f32;
                            doc.tool = state::Tool::Razor;
                            let n = doc.seq().tracks.iter().map(|t| t.clips.len()).sum::<usize>();
                            let py = y + h * 0.5;
                            at.memo = vec![el, n as f64, c.start.as_f64(), c.end().as_f64(), x as f64, py as f64];
                            at.memo.extend(kf_samples(doc, &at.names[0], c.start.as_f64(), c.end().as_f64()));
                            // まず Shift を押したままポインターを置く（すべてのトラックにまたがる線が出る）
                            at.play(vec![(0.3, vec![ev_move(egui::pos2(x, py))], egui::Modifiers::SHIFT)]);
                        }
                        None => println!("autotest: [編集拡張] Shift+クリックで切るクリップが見つかりません"),
                    }
                    at.stage = 5;
                }
                // Shift を押している間の線を撮って (`_3`)、そのままクリック
                5 if at.script_done(0.6) => {
                    if at.memo.len() > 6 {
                        shot(at, ctx, 3);
                        let p = egui::pos2(at.memo[4] as f32, at.memo[5] as f32);
                        at.play(click_at(0.1, p, egui::Modifiers::SHIFT));
                    }
                    at.stage = 51;
                }
                51 if at.script_done(0.8) => {
                    if at.memo.len() > 6 {
                        let n = doc.seq().tracks.iter().map(|t| t.clips.len()).sum::<usize>();
                        let after = kf_samples(doc, &at.names[0], at.memo[2], at.memo[3]);
                        let diff = at.memo[6..].iter().zip(&after).map(|(a, b)| (a - b).abs()).fold(0.0f64, f64::max);
                        let outside = doc.seq().tracks.iter().flat_map(|t| t.clips.iter()).flat_map(|c| c.keyframes.values().flatten().map(move |k| (c, k))).filter(|(c, k)| k.time < c.source_in || k.time > c.source_in + c.duration).count();
                        println!("autotest: [編集拡張] 分割ツールで Shift+クリック → クリップ {} → {n} 個 / 分割前後の値の差の最大 {diff:.2e} / 範囲の外のキーフレーム {outside} 個 / {:?}", at.memo[1], self.message);
                    }
                    shot(at, ctx, 4);
                    at.stage = 6;
                }
                6 if done => {
                    doc.undo();
                    doc.tool = state::Tool::Select;
                    println!("autotest: [編集拡張] 元に戻す → クリップ {} 個", doc.seq().tracks.iter().map(|t| t.clips.len()).sum::<usize>());
                    // 行の中に曲線を出す（位置 X）。値のグラフも位置 X
                    if let Some(id) = at.names.get(1).cloned() {
                        if !self.timeline.kf.is_expanded(&id) {
                            let seq = doc.seq().clone();
                            self.timeline.kf.toggle(&seq, &id);
                        }
                        self.timeline.kf.toggle_tall(&id, Param::X);
                        self.timeline.kf.graph = Some((id, Param::X.into()));
                        self.timeline.kf.graph_speed = false;
                    }
                    at.memo = vec![el];
                    at.stage = 70;
                }
                // 行の中の曲線で、2 番目のキーフレーム (ベジェ) を上へ 20 px ドラッグする: 値が増える (時刻は同じ)
                70 if el > at.memo[0] + 1.5 => {
                    let id = at.names.get(1).cloned().unwrap_or_default();
                    let spot = self.timeline.kf.spots.iter().find(|s| s.0 == format!("lane:{id}:x") && s.1 == 0 && s.2 == 1).map(|s| s.3);
                    let before = kf_key(doc, &id, Param::X, 1);
                    match spot {
                        Some(p) => {
                            println!("autotest: [編集拡張] 行の中の曲線: 位置 X の 2 番目のキーフレーム {before:?} を上へドラッグ");
                            at.play(long_drag(0.0, p, p - egui::vec2(0.0, 20.0), 0.0));
                        }
                        None => println!("autotest: [編集拡張] 行の中の曲線のキーフレームが見つかりません (失敗)"),
                    }
                    at.memo = vec![el, before.map(|k| k.1).unwrap_or(f64::NAN), before.map(|k| k.0).unwrap_or(f64::NAN)];
                    at.stage = 71;
                }
                71 if at.script_done(0.5) => {
                    let id = at.names.get(1).cloned().unwrap_or_default();
                    let after = kf_key(doc, &id, Param::X, 1);
                    let ok = after.is_some_and(|(t, v)| v > at.memo[1] && (t - at.memo[2]).abs() < 1e-6);
                    println!("autotest: [編集拡張] 行の中の曲線のドラッグ → {after:?} ({})", if ok { "値が上がり時刻は同じ" } else { "変わらない (失敗)" });
                    shot(at, ctx, 5);
                    at.stage = 72;
                }
                72 if done => {
                    self.timeline.kf.graph_speed = true;
                    at.memo = vec![el];
                    at.stage = 73;
                }
                // 速度のグラフ: 最初の区間 (イーズイン・アウト) の頭のハンドルを上へドラッグ → ベジェになり、頭の速度が変わる
                73 if el > at.memo[0] + 1.5 => {
                    let id = at.names.get(1).cloned().unwrap_or_default();
                    let spot = self.timeline.kf.spots.iter().find(|s| s.0 == "graph:speed" && s.1 == 1 && s.2 == 0).map(|s| s.3);
                    let before = kf_speeds(doc, &id, Param::X, 0);
                    match spot {
                        Some(p) => {
                            println!("autotest: [編集拡張] 速度のグラフ: 最初の区間の速度 {before:?} の頭のハンドルを上へドラッグ");
                            at.play(long_drag(0.0, p, p - egui::vec2(0.0, 25.0), 0.0));
                        }
                        None => println!("autotest: [編集拡張] 速度のグラフのハンドルが見つかりません (失敗)"),
                    }
                    at.memo = vec![el, before.map(|s| s.0).unwrap_or(f64::NAN)];
                    at.stage = 74;
                }
                74 if at.script_done(0.5) => {
                    let id = at.names.get(1).cloned().unwrap_or_default();
                    let after = kf_speeds(doc, &id, Param::X, 0);
                    let interp = doc.seq().find_clip(&id).and_then(|(ti, ci)| doc.seq().tracks[ti].clips[ci].keyframes.get(&Param::X).and_then(|k| k.first()).map(|k| k.interp));
                    let ok = after.is_some_and(|s| s.0 > at.memo[1] + 1e-6) && interp == Some(Interp::Bezier);
                    println!("autotest: [編集拡張] 速度のハンドルのドラッグ → 速度 {after:?}・変わり方 {interp:?} ({})", if ok { "頭の速度が上がった" } else { "変わらない (失敗)" });
                    shot(at, ctx, 6);
                    at.stage = 741;
                }
                // 値のグラフの見出しの補間: 2 番目のキーフレームを選び、選ぶ欄を開いて「なし (段差)」をクリック → その区間だけ段差になる
                741 if done => {
                    self.timeline.kf.graph_speed = false;
                    let id = at.names.get(1).cloned().unwrap_or_default();
                    let t1 = doc.seq().find_clip(&id).and_then(|(ti, ci)| doc.seq().tracks[ti].clips[ci].keyframes.get(&Param::X).and_then(|k| k.get(1)).map(|k| k.time));
                    self.timeline.kf.sel = t1.map(|t| (id.clone(), Param::X.into(), t));
                    at.memo = vec![el];
                    at.stage = 742;
                }
                742 if el > at.memo[0] + 1.0 => {
                    match self.timeline.kf.interp_spots.iter().find(|s| s.0 == "box").map(|s| s.1) {
                        Some(p) => at.play(click_at(0.0, p, egui::Modifiers::NONE)),
                        None => println!("autotest: [編集拡張] 値のグラフの補間の欄が見つかりません (失敗)"),
                    }
                    at.stage = 743;
                }
                743 if at.script_done(0.6) => {
                    shot(at, ctx, 9);
                    at.memo = vec![el];
                    at.stage = 744;
                }
                // 開いた一覧が落ち着いてから押す
                744 if done && el > at.memo[0] + 0.5 => {
                    match self.timeline.kf.interp_spots.iter().find(|s| s.0 == "hold").map(|s| s.1) {
                        Some(p) => at.play(click_at(0.0, p, egui::Modifiers::NONE)),
                        None => println!("autotest: [編集拡張] 補間の一覧が開いていません (失敗)"),
                    }
                    at.stage = 745;
                }
                745 if at.script_done(0.5) => {
                    let id = at.names.get(1).cloned().unwrap_or_default();
                    let interps = |doc: &Doc| doc.seq().find_clip(&id).and_then(|(ti, ci)| doc.seq().tracks[ti].clips[ci].keyframes.get(&Param::X).map(|k| k.iter().map(|k| k.interp).collect::<Vec<_>>())).unwrap_or_default();
                    let v = interps(doc);
                    let ok = v.get(1) == Some(&Interp::Hold) && v.first() != Some(&Interp::Hold);
                    println!("autotest: [編集拡張] 補間を「なし (段差)」に (選んだ区間) → {v:?} ({})", if ok { "その区間だけ段差" } else { "違う (失敗)" });
                    shot(at, ctx, 10);
                    // キーフレームを選ばずに選ぶ欄を開き「イーズイン・アウト」→ すべての区間
                    self.timeline.kf.sel = None;
                    at.memo = vec![el];
                    at.stage = 746;
                }
                746 if done && el > at.memo[0] + 1.0 => {
                    match self.timeline.kf.interp_spots.iter().find(|s| s.0 == "box").map(|s| s.1) {
                        Some(p) => at.play(click_at(0.0, p, egui::Modifiers::NONE)),
                        None => println!("autotest: [編集拡張] 値のグラフの補間の欄が見つかりません (失敗)"),
                    }
                    at.stage = 747;
                }
                747 if at.script_done(1.0) => {
                    match self.timeline.kf.interp_spots.iter().find(|s| s.0 == "ease_in_out").map(|s| s.1) {
                        Some(p) => at.play(click_at(0.0, p, egui::Modifiers::NONE)),
                        None => println!("autotest: [編集拡張] 補間の一覧が開いていません (失敗)"),
                    }
                    at.stage = 748;
                }
                748 if at.script_done(0.5) => {
                    let id = at.names.get(1).cloned().unwrap_or_default();
                    let v = doc.seq().find_clip(&id).and_then(|(ti, ci)| doc.seq().tracks[ti].clips[ci].keyframes.get(&Param::X).map(|k| k.iter().map(|k| k.interp).collect::<Vec<_>>())).unwrap_or_default();
                    let ok = v.len() >= 2 && v[..v.len() - 1].iter().all(|i| *i == Interp::EaseInOut);
                    println!("autotest: [編集拡張] 補間を「イーズイン・アウト」に (すべての区間) → {v:?} ({})", if ok { "すべての区間が変わった" } else { "違う (失敗)" });
                    shot(at, ctx, 11);
                    at.stage = 749;
                }
                749 if done => {
                    doc.undo();
                    doc.undo();
                    at.stage = 7500;
                }
                // 出どころの見出し: 同じ種類のエフェクト 2 つ (ブラー) と別の種類・プラグイン 2 つ (同じもの)・トランジションを付け、
                // 2 つ目のブラーの値にキーフレームを打つ。インスペクターの「行で見る」と同じ頼み方で、2 つ目のブラーの見出しを開いて目立たせる
                7500 if done => {
                    use lemonteavideo_core::effects::{EffectKind, VideoEffect, key_index};
                    use crate::keyframe_ui::Source;
                    let id = at.names.get(1).cloned().unwrap_or_default();
                    let sid = doc.seq_id.clone();
                    let mut undo = 0usize;
                    let xs = doc.seq().find_clip(&id).and_then(|(ti, ci)| doc.seq().tracks[ti].clips[ci].keyframes.get(&Param::X).cloned()).unwrap_or_default();
                    let (t0, t1) = (xs.first().map(|k| k.time).unwrap_or(Rational::ZERO), xs.last().map(|k| k.time).unwrap_or(Rational::integer(2)));
                    let effects = vec![VideoEffect::new(EffectKind::Blur, 1), VideoEffect::new(EffectKind::Invert, 2), VideoEffect::new(EffectKind::Blur, 3)];
                    let r = doc.apply(Command::SetClipEffects { timeline_id: sid.clone(), clip_id: id.clone(), effects });
                    undo += r.is_ok() as usize;
                    let radius = Param::Fx(3, key_index("radius").unwrap_or(0));
                    let key = |t: Rational, v: f64| Keyframe { time: t, value: v, interp: Interp::EaseInOut, handles: None };
                    let r2 = doc.apply(Command::SetClipKeyframes { timeline_id: sid.clone(), clip_id: id.clone(), param: radius, keyframes: vec![key(t0, 0.0), key(t1, 40.0)] });
                    undo += r2.is_ok() as usize;
                    // 映像のプラグインは素材のクリップだけなので、プラグインは音声のクリップに (同じもの 2 つ)
                    let aclip = doc.seq().tracks.iter().filter(|t| t.kind == lemonteavideo_core::TrackKind::Audio).flat_map(|t| t.clips.iter()).find(|c| c.start.as_f64() <= at.at && at.at < c.end().as_f64()).map(|c| (c.id.clone(), c.local_time(Rational::from_seconds_f64(at.at, 1000))));
                    let r3 = match &aclip {
                        Some((aid, lt)) => {
                            // 自己テストの VST3 (登録だけ。値は 0〜1 に正規化): 打てる値「ゲイン」、自動化できない値、段階のある値
                            {
                                use lemonteavideo_plugin::{ParamInfo, ParamKind, PluginInfo};
                                let p = |key: &str, name: &str, kind: ParamKind, animates: bool| ParamInfo { kind, animates, normalized: true, choices: if kind == ParamKind::Choice { vec!["A".into(), "B".into()] } else { vec![] }, ..ParamInfo::float(key, name, 0.0, 1.0, 0.5) };
                                if let Ok(mut info) = serde_json::from_value::<PluginInfo>(serde_json::json!({"id": "vst3:autotest.gain", "format": "vst3", "kind": "audio_effect", "name": "自己テストのゲイン", "path": ""})) {
                                    info.params = vec![p("0", "ゲイン", ParamKind::Float, true), p("1", "内部の倍率", ParamKind::Float, false), p("2", "種類", ParamKind::Choice, true)];
                                    lemonteavideo_plugin::registry::register(vec![info]);
                                }
                            }
                            let mut pe = lemonteavideo_core::PluginEffect::new("vst3:autotest.gain", "自己テストのゲイン");
                            pe.keyframes.insert("0".into(), vec![key(*lt - Rational::integer(1), 0.0), key(*lt + Rational::integer(1), 1.0)]);
                            let r = doc.apply(Command::SetClipPlugins { timeline_id: sid.clone(), clip_id: aid.clone(), audio: true, effects: vec![pe.clone(), lemonteavideo_core::PluginEffect { keyframes: Default::default(), ..pe }] });
                            if r.is_ok() {
                                let seq = doc.seq().clone();
                                self.timeline.kf.toggle(&seq, aid);
                            }
                            r.map(|_| ())
                        }
                        None => Err("音声のクリップがありません".to_string()),
                    };
                    undo += r3.is_ok() as usize;
                    let tr = lemonteavideo_core::Transition { kind: lemonteavideo_core::TransitionKind::CrossDissolve, duration: Rational::integer(1) };
                    let r4 = doc.apply(Command::SetClipTransition { timeline_id: sid.clone(), clip_id: id.clone(), edge: lemonteavideo_core::command::TransitionEdge::In, audio: false, transition: Some(tr) });
                    undo += r4.is_ok() as usize;
                    println!("autotest: [編集拡張] 出どころ: エフェクト {:?} / キーフレーム {:?} / プラグイン (音声) {:?} / トランジション {:?}", r.map(|_| ()), r2.map(|_| ()), r3, r4.map(|_| ()));
                    at.names.push(aclip.map(|a| a.0).unwrap_or_default());
                    self.timeline.kf.graph = Some((id.clone(), radius.into()));
                    self.timeline.kf.graph_speed = false;
                    self.timeline.kf.sel = None;
                    self.timeline.kf.set_fold(&id, Source::Color, true);
                    crate::keyframe_ui::request_show(&id, Source::Fx(3));
                    at.memo = vec![el, undo as f64];
                    at.stage = 7501;
                }
                7501 if el > at.memo[0] + 1.0 => {
                    let id = at.names.get(1).cloned().unwrap_or_default();
                    if let Some((ti, ci)) = doc.seq().find_clip(&id) {
                        let seq = doc.seq().clone();
                        let c = &seq.tracks[ti].clips[ci];
                        let heads: Vec<String> = self.timeline.kf.lanes_for(&seq, ti, c).iter().filter_map(|l| match l {
                            crate::keyframe_ui::Lane::Head(s) => Some(format!("{}{}", s.label(c), if self.timeline.kf.is_folded(c, *s) { " (たたむ)" } else { "" })),
                            _ => None,
                        }).collect();
                        let rows = self.timeline.kf.lanes_for(&seq, ti, c).len();
                        let flash = self.timeline.kf.flash.as_ref().map(|f| f.1.label(c));
                        println!("autotest: [編集拡張] 見出し {heads:?} / 行 {rows} / 目立たせた見出し {flash:?}");
                    }
                    let aid = at.names.last().cloned().unwrap_or_default();
                    if let Some((ti, ci)) = doc.seq().find_clip(&aid) {
                        let seq = doc.seq().clone();
                        let c = &seq.tracks[ti].clips[ci];
                        let lanes: Vec<String> = self.timeline.kf.lanes_for(&seq, ti, c).iter().map(|l| match l {
                            crate::keyframe_ui::Lane::Head(s) => format!("[{}]", s.label(c)),
                            crate::keyframe_ui::Lane::Value(p) => p.label(c),
                            crate::keyframe_ui::Lane::Note(_, t, _) => format!("({t})"),
                        }).collect();
                        println!("autotest: [編集拡張] 音声のクリップの行 {lanes:?}");
                    }
                    shot(at, ctx, 12);
                    at.stage = 7502;
                }
                // 値のグラフを閉じ、映像の区画を広げて見出しの並びを撮る
                7502 if done => {
                    self.timeline.kf.graph = None;
                    let id = at.names.get(1).cloned().unwrap_or_default();
                    self.timeline.kf.set_fold(&id, crate::keyframe_ui::Source::Transform, true);
                    at.memo.push(self.timeline.split as f64);
                    self.timeline.split = 0.9;
                    let id = at.names.get(1).cloned().unwrap_or_default();
                    if let Some(tid) = doc.seq().find_clip(&id).map(|(ti, _)| doc.seq().tracks[ti].id.clone()) {
                        self.timeline.kf.reveal = Some(tid);
                    }
                    at.memo[0] = el;
                    at.stage = 7503;
                }
                7503 if el > at.memo[0] + 1.5 => {
                    shot(at, ctx, 13);
                    at.stage = 7505;
                }
                // 音声の区画を広げて、音声のクリップのプラグインの行を撮る。インスペクターはエフェクトの欄へ (番号と色の印・行で見る)
                7505 if done => {
                    self.timeline.split = 0.12;
                    crate::effects_ui::SCROLL_HERE.store(true, std::sync::atomic::Ordering::Relaxed);
                    at.memo[0] = el;
                    at.stage = 7506;
                }
                7506 if el > at.memo[0] + 1.5 => {
                    shot(at, ctx, 14);
                    at.stage = 7507;
                }
                // 外部プラグインの値を値のグラフに出し、行も曲線にする。2 番目のキーフレームを上へドラッグ → 値が上がる (インスペクターと同じ値)
                7507 if done => {
                    let aid = at.names.last().cloned().unwrap_or_default();
                    let t = crate::keyframe_ui::Target::Plugin(true, 0, "0".into());
                    self.timeline.kf.graph = Some((aid.clone(), t.clone()));
                    self.timeline.kf.graph_speed = false;
                    self.timeline.kf.toggle_tall(&aid, t);
                    at.memo[0] = el;
                    at.stage = 7508;
                }
                7508 if el > at.memo[0] + 1.2 => {
                    let spot = self.timeline.kf.spots.iter().find(|s| s.0 == "graph:value" && s.1 == 0 && s.2 == 1).map(|s| s.3);
                    let before = plug_key(doc, at.names.last().map(String::as_str).unwrap_or(""), 1);
                    match spot {
                        Some(p) => {
                            println!("autotest: [編集拡張] プラグインの値のグラフ: 2 番目のキーフレーム {before:?} を下へドラッグ");
                            at.play(long_drag(0.0, p, p + egui::vec2(0.0, 30.0), 0.0));
                        }
                        None => println!("autotest: [編集拡張] プラグインの値のグラフのキーフレームが見つかりません (失敗)"),
                    }
                    at.memo[0] = before.map(|k| k.1).unwrap_or(f64::NAN);
                    at.stage = 7509;
                }
                7509 if at.script_done(0.5) => {
                    let aid = at.names.last().cloned().unwrap_or_default();
                    let after = plug_key(doc, &aid, 1);
                    let ok = after.is_some_and(|k| k.1 < at.memo[0] && k.1 >= 0.0);
                    println!("autotest: [編集拡張] プラグインの値のドラッグ → {after:?} ({})", if ok { "値が下がった (0〜1 の中)" } else { "変わらない (失敗)" });
                    // 1 番目と 2 番目のあいだをダブルクリック → キーフレームが足される
                    let k0 = self.timeline.kf.spots.iter().find(|s| s.0 == "graph:value" && s.1 == 0 && s.2 == 0).map(|s| s.3);
                    let k1 = self.timeline.kf.spots.iter().find(|s| s.0 == "graph:value" && s.1 == 0 && s.2 == 1).map(|s| s.3);
                    if let (Some(a), Some(b)) = (k0, k1) {
                        let p = egui::pos2((a.x + b.x) / 2.0, a.y.min(b.y) - 6.0);
                        let mut steps = click_at(0.0, p, egui::Modifiers::NONE);
                        steps.extend(click_at(0.2, p, egui::Modifiers::NONE));
                        at.play(steps);
                    }
                    at.stage = 7510;
                }
                7510 if at.script_done(0.6) => {
                    let aid = at.names.last().cloned().unwrap_or_default();
                    let n = doc.seq().find_clip(&aid).and_then(|(ti, ci)| doc.seq().tracks[ti].clips[ci].audio_plugins.first().and_then(|e| e.keyframes.get("0").map(|k| k.len())));
                    println!("autotest: [編集拡張] プラグインの値のグラフでダブルクリック → キーフレーム {n:?} 個 ({})", if n == Some(3) { "足された" } else { "違う (失敗)" });
                    shot(at, ctx, 15);
                    at.stage = 7511;
                }
                7511 if done => {
                    // ドラッグ (1 回) とダブルクリック (1 回) を元に戻す
                    doc.undo();
                    doc.undo();
                    let aid = at.names.last().cloned().unwrap_or_default();
                    println!("autotest: [編集拡張] プラグインの値を元に戻す → {:?}", plug_key(doc, &aid, 1));
                    self.timeline.kf.graph = None;
                    at.stage = 7520;
                }
                // トラック・タイムライン全体のプラグイン: 行は出さず (タイムラインとトラックのヘッダーは変わらない)、インスペクターの [グラフ] から値のグラフを開く。
                // 音声のクリップの行を閉じ、音声トラックを選んで、トラックとタイムライン全体に自己テストの VST3 を付ける
                7520 if done => {
                    let aid = at.names.last().cloned().unwrap_or_default();
                    self.timeline.kf.expanded.remove(&aid);
                    let tid = doc.seq().find_clip(&aid).map(|(ti, _)| doc.seq().tracks[ti].id.clone()).unwrap_or_default();
                    let sid = doc.seq_id.clone();
                    let key = |t: f64, v: f64| Keyframe { time: Rational::from_seconds_f64(t.max(0.0), 1000).snap_to_frame(doc.fps()), value: v, interp: Interp::EaseInOut, handles: None };
                    let mut pe = lemonteavideo_core::PluginEffect::new("vst3:autotest.gain", "自己テストのゲイン");
                    pe.keyframes.insert("0".into(), vec![key(at.at - 1.0, 0.2), key(at.at + 1.0, 0.8)]);
                    let r1 = doc.apply(Command::SetTrackPlugins { timeline_id: sid.clone(), track_id: tid.clone(), effects: vec![pe.clone()] });
                    let r2 = doc.apply(Command::SetTimelinePlugins { timeline_id: sid.clone(), effects: vec![pe] });
                    println!("autotest: [編集拡張] トラック・タイムライン全体のプラグイン: 付ける {:?} / {:?}", r1.as_ref().map(|_| ()), r2.as_ref().map(|_| ()));
                    at.memo.push((r1.is_ok() as usize + r2.is_ok() as usize) as f64);
                    at.names.push(doc.selected.join("\n"));
                    doc.selected.clear();
                    doc.selected_track = Some(tid.clone());
                    at.names.push(tid);
                    at.memo[0] = el;
                    at.stage = 7521;
                }
                // トラックの値の [グラフ] を押す
                7521 if el > at.memo[0] + 1.2 => {
                    let tid = at.names.last().cloned().unwrap_or_default();
                    let want = (crate::keyframe_ui::bus_key(Some(&tid)), crate::keyframe_ui::Target::Plugin(true, 0, "0".into()));
                    let b = crate::keyframe_ui::GRAPH_BUTTONS.lock().ok().and_then(|s| s.iter().find(|(w, _)| *w == want).map(|x| x.1));
                    match b {
                        Some(r) => at.play(click_at(0.0, r.center(), egui::Modifiers::NONE)),
                        None => println!("autotest: [編集拡張] トラックのプラグインの [グラフ] が見つかりません (失敗)"),
                    }
                    at.stage = 7522;
                }
                7522 if at.script_done(0.8) => {
                    let tid = at.names.last().cloned().unwrap_or_default();
                    let want = (crate::keyframe_ui::bus_key(Some(&tid)), crate::keyframe_ui::Target::Plugin(true, 0, "0".into()));
                    let ok = self.timeline.kf.graph.as_ref() == Some(&want);
                    let lanes = self.timeline.kf.expanded.len();
                    println!("autotest: [編集拡張] トラックの [グラフ] → 値のグラフ {} / 展開しているクリップ {lanes} 個 (増えない。トラックの行は出さない)", if ok { "トラックのプラグインの値を出した" } else { "違う (失敗)" });
                    let spot = self.timeline.kf.spots.iter().find(|s| s.0 == "graph:value" && s.1 == 0 && s.2 == 1).map(|s| s.3);
                    let before = doc.seq().track(&tid).and_then(|t| t.audio_plugins.first()).and_then(|e| e.keyframes.get("0")).and_then(|k| k.get(1)).map(|k| k.value);
                    match spot {
                        Some(p) => at.play(long_drag(0.0, p, p + egui::vec2(0.0, 30.0), 0.0)),
                        None => println!("autotest: [編集拡張] トラックの値のグラフのキーフレームが見つかりません (失敗)"),
                    }
                    at.memo[0] = before.unwrap_or(f64::NAN);
                    at.stage = 7523;
                }
                7523 if at.script_done(0.6) => {
                    let tid = at.names.last().cloned().unwrap_or_default();
                    let after = doc.seq().track(&tid).and_then(|t| t.audio_plugins.first()).and_then(|e| e.keyframes.get("0")).and_then(|k| k.get(1)).map(|k| (k.time.as_f64(), k.value));
                    let ok = after.is_some_and(|k| k.1 < at.memo[0] && k.1 >= 0.0);
                    println!("autotest: [編集拡張] トラックのプラグインの値のドラッグ {} → {after:?} ({})", at.memo[0], if ok { "値が下がった (タイムラインの時刻)" } else { "変わらない (失敗)" });
                    shot(at, ctx, 16);
                    at.stage = 7524;
                }
                // タイムライン全体のプラグインの [グラフ] (インスペクターの下のほうで見えなければ、同じ頼み方で開く)
                7524 if done => {
                    let want = (crate::keyframe_ui::bus_key(None), crate::keyframe_ui::Target::Plugin(true, 0, "0".into()));
                    let b = crate::keyframe_ui::GRAPH_BUTTONS.lock().ok().and_then(|s| s.iter().find(|(w, _)| *w == want).map(|x| x.1));
                    match b {
                        Some(r) if ctx.content_rect().contains(r.center()) => at.play(click_at(0.0, r.center(), egui::Modifiers::NONE)),
                        _ => {
                            println!("autotest: [編集拡張] タイムライン全体の [グラフ] は画面の外。頼み方で開く");
                            self.timeline.kf.graph = Some(want);
                        }
                    }
                    at.stage = 7525;
                }
                7525 if at.script_done(0.8) => {
                    let ok = self.timeline.kf.graph.as_ref().is_some_and(|g| g.0 == crate::keyframe_ui::bus_key(None));
                    println!("autotest: [編集拡張] タイムライン全体の値のグラフ {}", if ok { "を出した" } else { "が出ない (失敗)" });
                    let spot = self.timeline.kf.spots.iter().find(|s| s.0 == "graph:value" && s.1 == 0 && s.2 == 1).map(|s| s.3);
                    let before = doc.seq().settings.audio_plugins.first().and_then(|e| e.keyframes.get("0")).and_then(|k| k.get(1)).map(|k| k.value);
                    if let Some(p) = spot {
                        at.play(long_drag(0.0, p, p + egui::vec2(0.0, 30.0), 0.0));
                    }
                    at.memo[0] = before.unwrap_or(f64::NAN);
                    at.stage = 7526;
                }
                7526 if at.script_done(0.6) => {
                    let after = doc.seq().settings.audio_plugins.first().and_then(|e| e.keyframes.get("0")).and_then(|k| k.get(1)).map(|k| (k.time.as_f64(), k.value));
                    let ok = after.is_some_and(|k| k.1 < at.memo[0] && k.1 >= 0.0);
                    println!("autotest: [編集拡張] タイムライン全体のプラグインの値のドラッグ {} → {after:?} ({})", at.memo[0], if ok { "値が下がった" } else { "変わらない (失敗)" });
                    shot(at, ctx, 17);
                    at.stage = 7527;
                }
                // ドラッグ 2 回とプラグインを付けたのを元に戻し、選択を戻す
                7527 if done => {
                    let n = 2 + at.memo.pop().unwrap_or(0.0) as usize;
                    for _ in 0..n {
                        doc.undo();
                    }
                    self.timeline.kf.graph = None;
                    at.names.pop();
                    let prev = at.names.pop().unwrap_or_default();
                    doc.selected_track = None;
                    doc.selected = prev.split('\n').filter(|s| !s.is_empty()).map(str::to_string).collect();
                    let left = doc.seq().settings.audio_plugins.len() + doc.seq().tracks.iter().map(|t| t.audio_plugins.len()).sum::<usize>();
                    println!("autotest: [編集拡張] トラック・タイムライン全体のプラグインを元に戻す → 残り {left} 個");
                    at.stage = 7504;
                }
                7504 if done => {
                    crate::effects_ui::SCROLL_HERE.store(false, std::sync::atomic::Ordering::Relaxed);
                    self.timeline.split = at.memo.get(2).copied().unwrap_or(0.0) as f32;
                    if let Some(aid) = at.names.pop() {
                        self.timeline.kf.expanded.remove(&aid);
                    }
                    for _ in 0..at.memo[1] as usize {
                        doc.undo();
                    }
                    at.stage = 7530;
                }
                // クロマキーの色と手ブレ補正の強さ: 映像のクリップにクロマキーと手ブレ補正を付け、キーの色 (緑 → 青) と強さ (100 → 0%) に
                // キーフレームを打つ。展開した行に「手ブレ補正」「クロマキー」の見出しと値が出て、値のグラフにキーの色 (割合の曲線) を出す
                7530 if done => {
                    use crate::keyframe_ui::Source;
                    let id = at.names.get(1).cloned().unwrap_or_default();
                    let sid = doc.seq_id.clone();
                    let mut undo = 0usize;
                    let t = doc.seq().find_clip(&id).map(|(ti, ci)| doc.seq().tracks[ti].clips[ci].local_time(Rational::from_seconds_f64(at.at, 1000))).unwrap_or(Rational::ZERO);
                    let key = |t: Rational, v: f64| Keyframe { time: t, value: v, interp: Interp::EaseInOut, handles: None };
                    let col = |s: &str| lemonteavideo_core::keyframe::pack_rgba(lemonteavideo_core::keyframe::parse_rgba(s).unwrap_or([255; 4]));
                    let (t0, t1) = ((t - Rational::integer(1)).max(Rational::ZERO), t + Rational::integer(1));
                    let rs = [
                        doc.apply(Command::SetClipChromaKey { timeline_id: sid.clone(), clip_id: id.clone(), key: Some(Default::default()) }).map(|_| ()),
                        doc.apply(Command::SetClipStabilize { timeline_id: sid.clone(), clip_id: id.clone(), stabilize: Some(Default::default()) }).map(|_| ()),
                        doc.apply(Command::SetClipKeyframes { timeline_id: sid.clone(), clip_id: id.clone(), param: Param::KeyColor, keyframes: vec![key(t0, col(lemonteavideo_core::ChromaKey::GREEN)), key(t1, col(lemonteavideo_core::ChromaKey::BLUE))] }).map(|_| ()),
                        doc.apply(Command::SetClipKeyframes { timeline_id: sid.clone(), clip_id: id.clone(), param: Param::StabStrength, keyframes: vec![key(t0, 100.0), key(t1, 0.0)] }).map(|_| ()),
                    ];
                    undo += rs.iter().filter(|r| r.is_ok()).count();
                    println!("autotest: [編集拡張] クロマキー・手ブレ補正を付け、キーの色と強さのキーフレーム → {rs:?}");
                    if let Some((ti, ci)) = doc.seq().find_clip(&id) {
                        let c = &doc.seq().tracks[ti].clips[ci];
                        let l = t.as_f64();
                        let k = c.chroma_key_at(l).map(|k| k.color).unwrap_or_default();
                        let st = c.stabilize_at(l).map(|s| s.strength).unwrap_or(f64::NAN);
                        let ok = k != lemonteavideo_core::ChromaKey::GREEN && k != lemonteavideo_core::ChromaKey::BLUE && (st - 50.0).abs() < 1.0;
                        println!("autotest: [編集拡張] 再生位置の値: キーの色 {k} / 手ブレ補正の強さ {st:.1}% ({})", if ok { "間の値" } else { "違う (失敗)" });
                    }
                    let seq = doc.seq().clone();
                    if !self.timeline.kf.expanded.contains(&id) {
                        self.timeline.kf.toggle(&seq, &id);
                    }
                    for s in [Source::Transform, Source::Color, Source::Fx(1), Source::Fx(2), Source::Fx(3)] {
                        self.timeline.kf.set_fold(&id, s, true);
                    }
                    self.timeline.kf.set_fold(&id, Source::Key, false);
                    self.timeline.kf.set_fold(&id, Source::Stab, false);
                    self.timeline.kf.toggle_tall(&id, Param::StabStrength);
                    self.timeline.kf.graph = Some((id.clone(), Param::KeyColor.into()));
                    self.timeline.kf.graph_speed = false;
                    doc.selected = vec![id.clone()];
                    doc.selected_track = None;
                    doc.selected_transitions.clear();
                    at.memo = vec![el, undo as f64];
                    at.stage = 7531;
                }
                7531 if el > at.memo[0] + 2.0 => {
                    let id = at.names.get(1).cloned().unwrap_or_default();
                    if let Some((ti, ci)) = doc.seq().find_clip(&id) {
                        let seq = doc.seq().clone();
                        let c = &seq.tracks[ti].clips[ci];
                        let lanes: Vec<String> = self.timeline.kf.lanes_for(&seq, ti, c).iter().filter_map(|l| match l {
                            crate::keyframe_ui::Lane::Head(s) => Some(format!("[{}]", s.label(c))),
                            crate::keyframe_ui::Lane::Value(p) if matches!(p, crate::keyframe_ui::Target::Param(q) if *q == Param::KeyColor || *q == Param::StabStrength || q.is_key()) => Some(p.label(c)),
                            _ => None,
                        }).collect();
                        let ok = lanes.iter().any(|l| l == "[手ブレ補正]") && lanes.iter().any(|l| l.contains("キーの色")) && lanes.iter().any(|l| l.contains("手ブレ補正の強さ"));
                        println!("autotest: [編集拡張] 展開した行 {lanes:?} ({})", if ok { "キーの色・強さの行がある" } else { "ない (失敗)" });
                    }
                    println!("autotest: [編集拡張] 値のグラフ {:?}", self.timeline.kf.graph.as_ref().map(|g| g.1.clone()));
                    shot(at, ctx, 18);
                    at.stage = 7533;
                }
                // 値のグラフを閉じ、映像の区画を広げて、手ブレ補正・クロマキーの行を撮る
                7533 if done => {
                    self.timeline.kf.graph = None;
                    at.memo.push(self.timeline.split as f64);
                    self.timeline.split = 0.9;
                    let id = at.names.get(1).cloned().unwrap_or_default();
                    if let Some(tid) = doc.seq().find_clip(&id).map(|(ti, _)| doc.seq().tracks[ti].id.clone()) {
                        self.timeline.kf.reveal = Some(tid);
                    }
                    at.memo[0] = el;
                    at.stage = 7534;
                }
                7534 if el > at.memo[0] + 1.5 => {
                    shot(at, ctx, 19);
                    at.stage = 7532;
                }
                7532 if done => {
                    self.timeline.kf.graph = None;
                    if let Some(sp) = at.memo.get(2).copied() {
                        self.timeline.split = sp as f32;
                    }
                    let id = at.names.get(1).cloned().unwrap_or_default();
                    self.timeline.kf.toggle_tall(&id, Param::StabStrength);
                    for _ in 0..at.memo[1] as usize {
                        doc.undo();
                    }
                    let c = doc.seq().find_clip(&id).map(|(ti, ci)| doc.seq().tracks[ti].clips[ci].clone());
                    println!("autotest: [編集拡張] クロマキー・手ブレ補正を元に戻す → {}", if c.is_some_and(|c| c.chroma_key.is_none() && c.stabilize.is_none() && c.keyframes.keys().all(|p| !p.is_key() && *p != Param::StabStrength)) { "外れた" } else { "残った (失敗)" });
                    at.stage = 75;
                }
                // 文字のクリップ: 大きさ・色・縁取り・影の濃度にキーフレームを打ち、色と大きさの行に曲線を出す
                75 if done => {
                    doc.undo();
                    doc.undo();
                    let sid = doc.seq_id.clone();
                    let r = doc.apply(Command::AddTrack { timeline_id: sid.clone(), kind: lemonteavideo_core::TrackKind::Video, name: "文字".into() });
                    let mut undo = r.is_ok() as usize;
                    let start = Rational::from_seconds_f64((at.at - 1.0).max(0.0), 1000).snap_to_frame(doc.seq().settings.frame_rate);
                    let text = r.ok().and_then(|o| o.created.first().cloned()).and_then(|tid| {
                        let h = doc.seq().settings.height as f64;
                        let style = lemonteavideo_core::TextStyle { size: (h * 0.08).round(), y: -h * 0.25, shadow: Some(Default::default()), ..Default::default() };
                        let src = lemonteavideo_core::ClipSource::Text { text: "文字のキーフレーム".into(), style };
                        doc.apply(Command::AddClip { timeline_id: sid.clone(), track_id: tid, source: src, start, source_in: Rational::ZERO, duration: Rational::integer(4), link: None }).ok().and_then(|o| o.created.first().cloned())
                    });
                    if let Some(id) = &text {
                        undo += 1;
                        let h = doc.seq().settings.height as f64;
                        let key = |t: f64, v: f64, i: Interp| Keyframe { time: Rational::from_seconds_f64(t, 1000), value: v, interp: i, handles: None };
                        let col = |s: &str| lemonteavideo_core::keyframe::pack_rgba(lemonteavideo_core::keyframe::parse_rgba(s).unwrap_or([255; 4]));
                        let sets = [
                            (Param::TextSize, vec![key(0.0, (h * 0.04).round(), Interp::EaseOut), key(2.0, (h * 0.1).round(), Interp::Linear)]),
                            (Param::TextColor, vec![key(0.0, col("#FFFFFF"), Interp::Linear), key(1.5, col("#FFD800"), Interp::EaseInOut), key(3.0, col("#20C0FF"), Interp::Linear)]),
                            (Param::OutlineWidth, vec![key(0.0, 2.0, Interp::Linear), key(3.0, 12.0, Interp::Linear)]),
                            (Param::ShadowOpacity, vec![key(0.0, 0.0, Interp::Hold), key(1.0, 90.0, Interp::Linear)]),
                        ];
                        for (p, keys) in sets {
                            let r = doc.apply(Command::SetClipKeyframes { timeline_id: sid.clone(), clip_id: id.clone(), param: p, keyframes: keys });
                            undo += r.is_ok() as usize;
                            println!("autotest: [編集拡張] 文字の {} のキーフレーム → {:?}", p.label(), r.map(|_| ()));
                        }
                        if let Some((ti, ci)) = doc.seq().find_clip(id) {
                            let c = &doc.seq().tracks[ti].clips[ci];
                            let l = c.local_time(Rational::from_seconds_f64(at.at, 1000)).as_f64();
                            let st = c.text_style_at(l).unwrap_or_default();
                            println!("autotest: [編集拡張] 文字の再生位置の値: 大きさ {:.1} / 色 {} / 縁取り {:.1} / 影の濃度 {:.0}", st.size, st.color, st.outline_width, st.shadow.map(|s| s.opacity).unwrap_or(0.0));
                        }
                        let seq = doc.seq().clone();
                        self.timeline.kf.toggle(&seq, id);
                        self.timeline.kf.toggle_tall(id, Param::TextColor);
                        self.timeline.kf.toggle_tall(id, Param::TextSize);
                        self.timeline.kf.graph = Some((id.clone(), Param::TextColor.into()));
                        self.timeline.kf.graph_speed = false;
                        doc.selected = vec![id.clone()];
                        doc.selected_transitions.clear();
                    }
                    println!("autotest: [編集拡張] 文字のクリップ {text:?}");
                    at.memo = vec![el, undo as f64];
                    at.stage = 76;
                }
                76 if el > at.memo[0] + 4.0 => {
                    println!("autotest: [編集拡張] プレビューの合成 (文字): {} {:.1} ms, エラー {:?}", if doc.preview.used_gpu() { "GPU" } else { "CPU" }, doc.preview.last_ms(), doc.preview.error());
                    shot(at, ctx, 7);
                    at.stage = 761;
                }
                // 値のグラフを閉じ、映像の区画を広げて、文字のクリップの展開した行 (曲線の行と色の帯) を撮る
                761 if done => {
                    self.timeline.kf.graph = None;
                    at.memo.push(self.timeline.split as f64);
                    self.timeline.split = 0.9;
                    if let Some(tid) = doc.selected.first().and_then(|id| doc.seq().find_clip(id)).map(|(ti, _)| doc.seq().tracks[ti].id.clone()) {
                        self.timeline.kf.reveal = Some(tid);
                    }
                    at.memo[0] = el;
                    at.stage = 762;
                }
                762 if el > at.memo[0] + 1.5 => {
                    shot(at, ctx, 8);
                    at.stage = 77;
                }
                77 if done => {
                    self.timeline.split = at.memo.get(2).copied().unwrap_or(0.0) as f32;
                    for _ in 0..at.memo[1] as usize {
                        doc.undo();
                    }
                    println!("autotest: [編集拡張] 元に戻す → トラック {} 本", doc.seq().tracks.len());
                    at.stage = 78;
                    self.allow_close = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                _ => {}
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
            return;
        }
        if at.freeze {
            use lemonteavideo_core::command::FreezePlacement;
            let shot = |at: &mut AutoTest, ctx: &egui::Context, n: u32| {
                let out = at.out.with_file_name(format!("{}_{n}.png", at.out.file_stem().unwrap_or_default().to_string_lossy()));
                let done = at.done.clone();
                done.store(false, std::sync::atomic::Ordering::Release);
                ctx.request_screenshot(move |img| {
                    save_png(&out, &img);
                    done.store(true, std::sync::atomic::Ordering::Release);
                });
            };
            let done = at.done.load(std::sync::atomic::Ordering::Acquire);
            let dump = |doc: &Doc, what: &str| {
                for t in &doc.seq().tracks {
                    let v: Vec<String> = t.clips.iter().filter(|c| c.end().as_f64() > at.at - 1.0 && c.start.as_f64() < at.at + 4.0).map(|c| format!("{:.2}〜{:.2}{}", c.start.as_f64(), c.end().as_f64(), if c.freeze { format!(" 静止画 (素材 {:.3})", c.source_in.as_f64()) } else { String::new() })).collect();
                    println!("autotest: [静止画] {what} {}: {}", t.name, v.join(" / "));
                }
            };
            match at.stage {
                0 => {
                    doc.set_playing(false);
                    doc.seek(at.at);
                    let found = doc.seq().tracks.iter().filter(|t| t.kind == lemonteavideo_core::TrackKind::Video).flat_map(|t| t.clips.iter()).find(|c| c.start.as_f64() <= at.at && at.at < c.end().as_f64()).map(|c| c.id.clone());
                    match found {
                        Some(id) => {
                            dump(doc, "前");
                            let r = doc.freeze_frame(&id, FreezePlacement::Insert);
                            println!("autotest: [静止画] 間に入れる → {r:?}");
                            dump(doc, "後");
                            let v = lemonteavideo_render::timeline::TimelineView::new(&doc.editor.project, &doc.seq_id).unwrap();
                            println!("autotest: [静止画] 映す素材の時刻: {:?} / 静止画の間の音 {} 個", [at.at, at.at + 1.0, at.at + 1.9].map(|t| v.video_at(t).map(|x| (x.1 * 1000.0).round() / 1000.0)), v.audio_at(at.at + 1.0).len());
                            at.names = vec![id];
                        }
                        None => println!("autotest: [静止画] 再生位置に映像のクリップがありません"),
                    }
                    at.memo = vec![el];
                    at.stage = 1;
                }
                1 if el > at.memo[0] + 4.0 => {
                    shot(at, ctx, 1);
                    at.stage = 2;
                }
                2 if done => {
                    doc.undo();
                    if let Some(id) = at.names.first().cloned() {
                        let r = doc.freeze_frame(&id, FreezePlacement::Above);
                        println!("autotest: [静止画] 上のトラックに置く → {r:?}");
                        dump(doc, "上に置いた後");
                        doc.undo();
                    }
                    println!("autotest: [静止画] 元に戻す → トラック {} 本", doc.seq().tracks.len());
                    at.stage = 3;
                    self.allow_close = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                _ => {}
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
            return;
        }
        if at.clip_speed {
            let shot = |at: &mut AutoTest, ctx: &egui::Context, n: u32| {
                let out = at.out.with_file_name(format!("{}_{n}.png", at.out.file_stem().unwrap_or_default().to_string_lossy()));
                let done = at.done.clone();
                done.store(false, std::sync::atomic::Ordering::Release);
                ctx.request_screenshot(move |img| {
                    save_png(&out, &img);
                    done.store(true, std::sync::atomic::Ordering::Release);
                });
            };
            let done = at.done.load(std::sync::atomic::Ordering::Acquire);
            match at.stage {
                0 => {
                    doc.set_playing(false);
                    doc.seek(at.at);
                    let found = doc
                        .seq()
                        .tracks
                        .iter()
                        .filter(|t| t.kind == lemonteavideo_core::TrackKind::Video)
                        .flat_map(|t| t.clips.iter())
                        .find(|c| c.start.as_f64() <= at.at && at.at < c.end().as_f64())
                        .map(|c| c.id.clone());
                    match found {
                        Some(id) => {
                            let desc = |doc: &Doc, id: &str| {
                                let s = doc.seq();
                                let (ti, ci) = s.find_clip(id).unwrap();
                                let c = &s.tracks[ti].clips[ci];
                                let next = s.tracks[ti].clips.get(ci + 1).map(|n| format!("{:.3}", n.start.as_f64())).unwrap_or_else(|| "なし".into());
                                format!("{} {}〜{} 秒 (長さ {:.3}、素材 {:.3}〜{:.3}、速度 {}) 後ろのクリップの頭 {next}", id, c.start.as_f64(), c.end().as_f64(), c.duration.as_f64(), c.source_in.as_f64(), c.source_end().as_f64(), speed_ui::percent_label(c.speed))
                            };
                            let linked = doc.linked_with(&id);
                            println!("autotest: [速度] 変える前: {} / リンク {:?}", desc(doc, &id), linked);
                            let r = speed_ui::set_speed(doc, &id, speed_ui::speed_of_percent(50.0), false, true);
                            println!("autotest: [速度] 50% (後ろをずらす) → {r:?}");
                            for l in &linked {
                                println!("autotest: [速度]   {}", desc(doc, l));
                            }
                            let c = doc.seq().find_clip(&id).map(|(t, i)| doc.seq().tracks[t].clips[i].clone()).unwrap();
                            let tt = c.start.as_f64() + 1.0;
                            println!("autotest: [速度] クリップの頭から 1 秒の素材の時刻 {:.3} (頭 + 0.5 秒のはず)", c.local_time_f64(tt));
                            doc.selected = vec![id.clone()];
                            doc.selected_transitions.clear();
                        }
                        None => println!("autotest: [速度] 再生位置に映像のクリップがありません"),
                    }
                    at.memo = vec![el];
                    at.stage = 1;
                }
                1 if el > at.memo[0] + 4.0 => {
                    shot(at, ctx, 1);
                    at.stage = 2;
                }
                2 if done => {
                    doc.undo();
                    println!("autotest: [速度] 元に戻す → 長さ {:?}", doc.selected.first().and_then(|id| doc.seq().find_clip(id).map(|(t, i)| doc.seq().tracks[t].clips[i].duration.as_f64())));
                    at.stage = 3;
                    self.allow_close = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                _ => {}
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
            return;
        }
        if at.key {
            use lemonteavideo_core::command::Command;
            let shot = |at: &mut AutoTest, ctx: &egui::Context, n: u32| {
                let out = at.out.with_file_name(format!("{}_{n}.png", at.out.file_stem().unwrap_or_default().to_string_lossy()));
                let done = at.done.clone();
                done.store(false, std::sync::atomic::Ordering::Release);
                ctx.request_screenshot(move |img| {
                    save_png(&out, &img);
                    done.store(true, std::sync::atomic::Ordering::Release);
                });
            };
            let done = at.done.load(std::sync::atomic::Ordering::Acquire);
            let preview = |doc: &Doc| format!("{} {:.1} ms, エラー {:?}, GPU の失敗 {:?}", if doc.preview.used_gpu() { "GPU" } else { "CPU" }, doc.preview.last_ms(), doc.preview.error(), doc.preview.gpu_error());
            match at.stage {
                0 => {
                    doc.set_playing(false);
                    doc.seek(at.at);
                    let sid = doc.seq_id.clone();
                    let ext = doc.seq().settings.color_extended;
                    let shown: Vec<&str> = fx_ui::flat(ext).into_iter().filter(|(f, u)| *u && !matches!(f, fx_ui::Fx::Transition(_))).map(|(f, _)| f.label()).collect();
                    println!("autotest: [クロマキー] 色拡張 {ext} / 一覧のエフェクト {shown:?}");
                    let clip = doc
                        .seq()
                        .tracks
                        .iter()
                        .filter(|t| t.kind == lemonteavideo_core::TrackKind::Video)
                        .flat_map(|t| t.clips.iter())
                        .find(|c| c.start.as_f64() <= at.at && at.at < c.end().as_f64() && !matches!(c.source, lemonteavideo_core::ClipSource::Text { .. }))
                        .map(|c| c.id.clone());
                    if let Some(id) = &clip {
                        // 素材の 1 色を「任意の色」として抜く（テスト用の素材に緑の背景はないので、よくある色を選ぶ）
                        let key = lemonteavideo_core::ChromaKey { color: "#808080".into(), tolerance: 18.0, softness: 12.0, spill: 0.0 };
                        let r = doc.apply(Command::SetClipChromaKey { timeline_id: sid.clone(), clip_id: id.clone(), key: Some(key.clone()) });
                        println!("autotest: [クロマキー] クリップ {id} に付ける → {:?}", r.map(|_| ()));
                        let r = doc.apply(Command::SetClipChromaKey { timeline_id: sid.clone(), clip_id: id.clone(), key: Some(lemonteavideo_core::ChromaKey { spill: 50.0, ..key }) });
                        println!("autotest: [クロマキー] 色拡張がオフでスピル除去 → {:?}", r.map(|_| ()));
                        println!("autotest: [クロマキー] 色を変えるエフェクトのクリップ {:?} / 32-bit float で処理 {}", doc.editor.project.color_users(&sid), doc.editor.project.color_extended(&sid));
                        doc.selected = vec![id.clone()];
                        doc.selected_transitions.clear();
                    } else {
                        println!("autotest: [クロマキー] 再生位置に映像のクリップがありません");
                    }
                    // 一番上に映像トラックを足し、シャドウ付きの文字を置く
                    let r = doc.apply(Command::AddTrack { timeline_id: sid.clone(), kind: lemonteavideo_core::TrackKind::Video, name: "文字".into() });
                    let text = r.ok().and_then(|o| o.created.first().cloned()).and_then(|tid| {
                        let h = doc.seq().settings.height as f64;
                        let style = lemonteavideo_core::TextStyle {
                            size: (h * 0.09).round(),
                            outline_width: 0.0,
                            y: h * 0.3,
                            shadow: Some(lemonteavideo_core::TextShadow { blur: (h * 0.012).round(), opacity: 85.0, distance: (h * 0.008).round(), ..Default::default() }),
                            ..Default::default()
                        };
                        let src = lemonteavideo_core::ClipSource::Text { text: "シャドウの確認".into(), style };
                        let start = lemonteavideo_core::Rational::from_seconds_f64((at.at - 1.0).max(0.0), 1000).snap_to_frame(doc.seq().settings.frame_rate);
                        doc.apply(Command::AddClip { timeline_id: sid.clone(), track_id: tid, source: src, start, source_in: lemonteavideo_core::Rational::ZERO, duration: lemonteavideo_core::Rational::integer(5), link: None }).ok().and_then(|o| o.created.first().cloned())
                    });
                    println!("autotest: [シャドウ] 文字のクリップ {text:?}");
                    at.names = text.into_iter().collect();
                    self.layout.pending_focus = Some(layout::Panel::Effects);
                    at.memo = vec![el];
                    at.stage = 1;
                }
                1 if el > at.memo[0] + 5.0 => {
                    println!("autotest: [クロマキー] プレビューの合成: {}", preview(doc));
                    shot(at, ctx, 1);
                    at.stage = 2;
                }
                2 if done => {
                    if let Some(t) = at.names.first() {
                        doc.selected = vec![t.clone()];
                    }
                    at.memo = vec![el];
                    at.stage = 3;
                }
                3 if el > at.memo[0] + 4.0 => {
                    println!("autotest: [シャドウ] プレビューの合成: {}", preview(doc));
                    shot(at, ctx, 2);
                    at.stage = 4;
                }
                4 if done => {
                    self.allow_close = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                _ => {}
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
            return;
        }
        if at.grading {
            use lemonteavideo_core::color::*;
            use lemonteavideo_core::command::Command;
            let shot = |at: &mut AutoTest, ctx: &egui::Context, n: u32| {
                let out = at.out.with_file_name(format!("{}_{n}.png", at.out.file_stem().unwrap_or_default().to_string_lossy()));
                let done = at.done.clone();
                done.store(false, std::sync::atomic::Ordering::Release);
                ctx.request_screenshot(move |img| {
                    save_png(&out, &img);
                    done.store(true, std::sync::atomic::Ordering::Release);
                });
            };
            let log = |doc: &state::Doc, what: &str| {
                println!("autotest: [カラー] {what}: プレビュー {} {:.1} ms, エラー {:?}, GPU の失敗 {:?}", if doc.preview.used_gpu() { "GPU" } else { "CPU" }, doc.preview.last_ms(), doc.preview.error(), doc.preview.gpu_error());
            };
            let done = at.done.load(std::sync::atomic::Ordering::Acquire);
            let wait = |at: &AutoTest, s: f64| el > at.memo.first().copied().unwrap_or(0.0) + s;
            let knob = std::env::args().skip_while(|a| a != "--autotest-knob").nth(1).and_then(|v| v.split_once(',').and_then(|(x, y)| Some(egui::pos2(x.parse().ok()?, y.parse().ok()?))));
            // 選んでいるクリップの補正の値（輪の明るさと露出など）・履歴の段の数・画面の下の知らせ
            let knob_state = |doc: &state::Doc, msg: &str| {
                let c = doc.seq().tracks.iter().flat_map(|t| &t.clips).find(|c| doc.selected.contains(&c.id)).and_then(|c| c.color.clone()).unwrap_or_default();
                let w = &c.wheels;
                format!("リフト {} ガンマ {} ゲイン {} オフセット {} 露出 {} コントラスト {} / {} 段 / {msg}", w.lift.luma, w.gamma.luma, w.gain.luma, c.offset.luma, c.exposure, c.contrast, doc.editor.undo_len())
            };
            match at.stage {
                0 => {
                    let gdir = std::env::temp_dir().join(format!("lemonteavideo_autotest_gallery_{}", std::process::id()));
                    let _ = grade_ui::GALLERY_OVERRIDE.set(gdir);
                    doc.set_playing(false);
                    doc.seek(at.at);
                    let sid = doc.seq_id.clone();
                    let mut st = doc.seq().settings.clone();
                    st.color_extended = true;
                    st.color_groups = vec![ColorGroup { id: "g1".into(), name: "屋外".into(), pre: Default::default(), post: lemonteavideo_core::ColorCorrection { contrast: 8.0, saturation: -5.0, ..Default::default() } }];
                    let r = doc.apply(Command::SetTimelineSettings { timeline_id: sid.clone(), settings: st, adjust: None });
                    println!("autotest: [カラー] 色拡張をオン・グループのグレード「屋外」 → {:?}", r.map(|_| ()));
                    let clip = grade_ui::target_clip(doc);
                    let warm = Wheel { cb: -18.0, cr: 14.0, luma: 0.0 };
                    let grade = lemonteavideo_core::ColorCorrection {
                        contrast: 12.0,
                        saturation: 10.0,
                        offset: Wheel { cb: 4.0, cr: -3.0, luma: 0.0 },
                        wheels: ColorWheels { lift: Wheel { cb: 12.0, cr: -6.0, luma: -4.0 }, gamma: warm, gain: Wheel { cb: -6.0, cr: 8.0, luma: 4.0 } },
                        log: LogWheels { shadow: Wheel { cb: 20.0, cr: -5.0, luma: 0.0 }, ..Default::default() },
                        hue_curves: HueCurves { hue_sat: vec![[0.0, 0.5], [0.35, 0.8], [0.7, 0.4]], ..Default::default() },
                        nodes: vec![
                            lemonteavideo_core::ColorCorrection { label: "肌".into(), saturation: -40.0, qualifier: Some(Qualifier::default()), ..Default::default() },
                            lemonteavideo_core::ColorCorrection { label: "周辺".into(), mode: NodeMode::Serial, offset: Wheel { cb: 0.0, cr: 0.0, luma: -25.0 }, windows: vec![Window { w: 0.6, h: 0.7, softness: 0.12, invert: true, ..Default::default() }], ..Default::default() },
                            lemonteavideo_core::ColorCorrection { label: "空".into(), mode: NodeMode::Parallel, offset: Wheel { cb: 25.0, cr: -10.0, luma: 0.0 }, windows: vec![Window { shape: WindowShape::Polygon, points: vec![[0.05, 0.05], [0.95, 0.05], [0.9, 0.35], [0.1, 0.4]], softness: 0.05, ..Default::default() }], mix: 60.0, ..Default::default() },
                        ],
                        grain: Some(Grain { amount: 15.0, size: 1.5, color: 20.0 }),
                        group: "g1".into(),
                        ..Default::default()
                    };
                    if let Some(c) = &clip {
                        let r = doc.apply(Command::SetClipColor { timeline_id: sid.clone(), clip_id: c.id.clone(), color: Some(grade) });
                        println!("autotest: [カラー] クリップ {} に 4 つのノードの補正 → {:?}", c.id, r.map(|_| ()));
                        doc.selected = vec![c.id.clone()];
                        doc.selected_transitions.clear();
                    } else {
                        println!("autotest: [カラー] 再生位置に映像のクリップがありません");
                    }
                    self.layout.reset(layout::color_dock());
                    self.grade.tab = grade_ui::Tab::Primary;
                    self.grade.node = 0;
                    at.memo = vec![el];
                    at.stage = 1;
                }
                1 if wait(at, 6.0) => {
                    log(doc, "一次・スコープ (波形・パレード・ベクトルスコープ・ヒストグラム)");
                    shot(at, ctx, 1);
                    at.stage = 2;
                }
                2 if done => {
                    self.grade.tab = grade_ui::Tab::Qualifier;
                    self.grade.node = 1;
                    self.grade.show_key = true;
                    at.memo = vec![el];
                    at.stage = 3;
                }
                3 if wait(at, 4.0) => {
                    log(doc, "クオリファイア・キーの表示");
                    shot(at, ctx, 2);
                    at.stage = 4;
                }
                4 if done => {
                    self.grade.show_key = false;
                    self.grade.tab = grade_ui::Tab::Window;
                    self.grade.node = 2;
                    self.grade.split = true;
                    self.grade.split_pos = 0.35;
                    self.scopes.kinds = vec![lemonteavideo_render::scopes::ScopeKind::WaveRgb, lemonteavideo_render::scopes::ScopeKind::Vector, lemonteavideo_render::scopes::ScopeKind::Cie, lemonteavideo_render::scopes::ScopeKind::Histogram];
                    at.memo = vec![el];
                    at.stage = 5;
                }
                5 if wait(at, 4.0) => {
                    log(doc, "ウィンドウ・分割表示・スコープ (RGB の波形・色度図)");
                    shot(at, ctx, 3);
                    at.stage = 6;
                }
                6 if done => {
                    self.grade.split = false;
                    self.grade.tab = grade_ui::Tab::Hue;
                    self.grade.hue_ch = 1;
                    self.grade.node = 0;
                    at.memo = vec![el];
                    at.stage = 7;
                }
                7 if wait(at, 3.0) => {
                    // ギャラリーに保存して、ワイプで比べる（ギャラリーは一時フォルダ）
                    if let Some(c) = grade_ui::target_clip(doc) {
                        let m = self.grade.save_still(doc, &c, "自己テスト");
                        println!("autotest: [カラー] {m}");
                    }
                    log(doc, "色相のカーブ");
                    shot(at, ctx, 4);
                    at.stage = 8;
                }
                8 if done => {
                    self.grade.tab = grade_ui::Tab::Gallery;
                    self.grade.wipe = (!self.grade.gallery.is_empty()).then_some(self.grade.gallery.len() - 1);
                    self.grade.wipe_pos = 0.5;
                    self.grade.bypass = true;
                    at.memo = vec![el];
                    at.stage = 9;
                }
                9 if wait(at, 4.0) => {
                    log(doc, "ギャラリー・ワイプ・バイパス");
                    shot(at, ctx, 5);
                    at.stage = 10;
                }
                // `--autotest-knob x,y`: 「一次」の画面の点 (x, y) にあるつまみをダブルクリックして撮り (`_6`)、Ctrl+Z を押して撮る (`_7`)
                10 if done && knob.is_some() => {
                    (self.grade.tab, self.grade.bypass, self.grade.wipe) = (grade_ui::Tab::Primary, false, None);
                    at.memo = vec![el];
                    at.stage = 11;
                }
                11 if wait(at, 2.0) => {
                    println!("autotest: [つまみ] 前: {}", knob_state(doc, &self.message));
                    let (p, m) = (knob.unwrap(), egui::Modifiers::NONE);
                    let press = |t: f64, down: bool| (t, vec![ev_button(p, down, m)], m);
                    at.play(vec![(0.0, vec![ev_move(p)], m), press(0.3, true), press(0.36, false), press(0.44, true), press(0.5, false)]);
                    at.stage = 12;
                }
                12 if at.script_done(0.5) => {
                    println!("autotest: [つまみ] ダブルクリックのあと: {}", knob_state(doc, &self.message));
                    shot(at, ctx, 6);
                    at.stage = 13;
                }
                13 if done => {
                    let k = |pressed| egui::Event::Key { key: egui::Key::Z, physical_key: Some(egui::Key::Z), pressed, repeat: false, modifiers: egui::Modifiers::COMMAND };
                    at.play(vec![(0.0, vec![k(true)], egui::Modifiers::COMMAND), (0.05, vec![k(false)], egui::Modifiers::COMMAND), (0.1, vec![], egui::Modifiers::NONE)]);
                    at.stage = 14;
                }
                14 if at.script_done(0.5) => {
                    println!("autotest: [つまみ] 元に戻したあと: {}", knob_state(doc, &self.message));
                    shot(at, ctx, 7);
                    at.stage = 15;
                }
                10 | 15 if done => {
                    self.allow_close = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                _ => {}
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
            return;
        }
        if at.lyrics {
            if self.transcript.autotest_lyrics_step(ctx, doc, &mut at.stage, &mut at.memo, el, at.at, &at.out, &at.done, &mut self.layout.pending_focus) {
                self.allow_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            return;
        }
        if at.effects {
            if effects_ui::autotest_step(ctx, doc, &mut at.stage, &mut at.memo, &mut at.names, el, at.at, &at.out, &at.done, &mut self.layout.pending_focus) {
                self.allow_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            return;
        }
        if let Some((file, params)) = at.ltv.clone() {
            if plugin_ui::autotest_ltv_step(ctx, doc, &mut self.plugins, &mut at.stage, &mut at.memo, el, &at.out, &at.done, &file, &params) {
                self.allow_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            return;
        }
        if at.collab {
            if package_ui::autotest_step(ctx, doc, &mut self.package, &mut at.stage, &mut at.memo, el, &at.out, &at.done) {
                self.allow_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            return;
        }
        if let Some(pictures) = &at.html {
            if html_ui::autotest_step(ctx, doc, &mut self.html, &mut at.stage, &mut at.memo, el, &at.out, &at.done, pictures) {
                self.allow_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            return;
        }
        if at.disable {
            use egui::{Modifiers, pos2};
            let g = self.timeline.geom.clone().unwrap_or_default();
            let Some(vt) = doc.seq().tracks.iter().find(|t| t.kind == lemonteavideo_core::TrackKind::Video && !t.clips.is_empty()).cloned() else {
                println!("autotest: 映像のクリップがありません");
                at.done.store(true, std::sync::atomic::Ordering::Release);
                self.allow_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                return;
            };
            let c0 = vt.clips[0].clone();
            let mid = (c0.start.as_f64() + c0.end().as_f64()) / 2.0;
            let layers = |doc: &Doc| lemonteavideo_render::timeline::TimelineView::new(&doc.editor.project, &doc.seq_id).map(|v| v.frame_at(mid).iter().filter(|f| f.track_id == vt.id).map(|f| f.layers.len()).sum::<usize>()).unwrap_or(0);
            let state = |doc: &Doc| doc.seq().tracks.iter().flat_map(|t| t.clips.iter()).filter(|c| doc.selected.contains(&c.id)).map(|c| (c.id.clone(), c.disabled)).collect::<Vec<_>>();
            let shift_e = |t: f64| {
                let k = |pressed| egui::Event::Key { key: egui::Key::E, physical_key: Some(egui::Key::E), pressed, repeat: false, modifiers: Modifiers::SHIFT };
                vec![(t, vec![k(true)], Modifiers::SHIFT), (t + 0.05, vec![k(false)], Modifiers::SHIFT), (t + 0.1, vec![], Modifiers::NONE)]
            };
            match at.stage {
                0 => {
                    doc.set_playing(false);
                    doc.seek(mid);
                    doc.selected.clear();
                    at.stage = 1;
                    at.start = Some(Instant::now());
                }
                1 if el > 1.0 => {
                    doc.zoom_to_fit(self.timeline.area_w as f64);
                    at.stage = 2;
                    at.start = Some(Instant::now());
                }
                2 if el > 0.5 => {
                    println!("autotest: [前] {} のレイヤー {} 個", c0.id, layers(doc));
                    let y = g.row_y(&vt.id).unwrap_or(0.0) + 12.0;
                    let mut v = click_at(0.0, pos2(g.x_of(mid), y), Modifiers::NONE);
                    v.extend(shift_e(0.4));
                    at.play(v);
                    at.stage = 3;
                }
                3 if at.script_done(0.5) => {
                    println!("autotest: [Shift+E] 選択と無効 {:?}、{} のレイヤー {} 個 (期待 0)、知らせ {:?}", state(doc), c0.id, layers(doc), self.message);
                    at.stage = 4;
                    at.start = Some(Instant::now());
                }
                4 if el > 1.0 => {
                    let out = at.out.clone();
                    ctx.request_screenshot(move |img| save_png(&out, &img));
                    at.stage = 5;
                    at.start = Some(Instant::now());
                }
                5 if el > 0.8 => {
                    at.play(shift_e(0.0));
                    at.stage = 6;
                }
                6 if at.script_done(0.5) => {
                    println!("autotest: [もう一度 Shift+E] 選択と無効 {:?}、{} のレイヤー {} 個 (期待 1 以上)、知らせ {:?}", state(doc), c0.id, layers(doc), self.message);
                    at.done.store(true, std::sync::atomic::Ordering::Release);
                    self.allow_close = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                _ => {}
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(16));
            return;
        }
        if at.pan {
            if pan_ui::autotest_step(ctx, doc, &mut at.stage, &mut at.memo, el, &at.out, &at.done) {
                self.allow_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            return;
        }
        if at.plugin_trust {
            let mut script = None;
            let fin = plugin_trust_ui::autotest_step(ctx, doc, &mut self.plugins, &mut at.stage, &mut at.memo, el, &at.out, &at.done, &mut script);
            if let Some(s) = script {
                at.play(s);
            }
            if fin {
                self.allow_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            return;
        }
        if at.plugins {
            if plugin_ui::autotest_step(ctx, doc, &mut self.plugins, &mut at.stage, &mut at.memo, el, &at.out, &at.done) {
                self.allow_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            return;
        }
        if at.color {
            use lemonteavideo_core::command::Command;
            let shot = |at: &mut AutoTest, ctx: &egui::Context, n: u32| {
                let out = at.out.with_file_name(format!("{}_{n}.png", at.out.file_stem().unwrap_or_default().to_string_lossy()));
                let done = at.done.clone();
                done.store(false, std::sync::atomic::Ordering::Release);
                ctx.request_screenshot(move |img| {
                    save_png(&out, &img);
                    done.store(true, std::sync::atomic::Ordering::Release);
                });
            };
            let done = at.done.load(std::sync::atomic::Ordering::Acquire);
            match at.stage {
                0 => {
                    doc.set_playing(false);
                    doc.seek(at.at);
                    let sid = doc.seq_id.clone();
                    // 色拡張がオフでは付けられない
                    let clip = doc
                        .seq()
                        .tracks
                        .iter()
                        .filter(|t| t.kind == lemonteavideo_core::TrackKind::Video)
                        .flat_map(|t| t.clips.iter())
                        .find(|c| c.start.as_f64() <= at.at && at.at < c.end().as_f64())
                        .or_else(|| doc.seq().tracks.iter().filter(|t| t.kind == lemonteavideo_core::TrackKind::Video).flat_map(|t| t.clips.iter()).next())
                        .map(|c| c.id.clone());
                    // 色相環・トーンカーブ・LUT も（LUT は一時フォルダに作る: 暖色に寄せて黒を持ち上げる 17 段）
                    let lut_path = std::env::temp_dir().join("lemonteavideo_autotest_warm.cube");
                    let mut cube = String::from("TITLE \"autotest warm\"\nLUT_3D_SIZE 17\n");
                    for b in 0..17 {
                        for g in 0..17 {
                            for r in 0..17 {
                                let (r, g, b) = (r as f64 / 16.0, g as f64 / 16.0, b as f64 / 16.0);
                                cube += &format!("{:.5} {:.5} {:.5}\n", 0.05 + r * 0.95, 0.03 + g * 0.9, 0.02 + b * 0.75);
                            }
                        }
                    }
                    let _ = std::fs::write(&lut_path, cube);
                    use lemonteavideo_core::color::{ColorWheels, LutRef, ToneCurves, Wheel};
                    let grade = lemonteavideo_core::ColorCorrection {
                        exposure: 0.5,
                        contrast: 25.0,
                        saturation: 35.0,
                        temperature: 40.0,
                        tint: -10.0,
                        wheels: ColorWheels { lift: Wheel { cb: 40.0, cr: -20.0, luma: 5.0 }, gamma: Wheel { cb: -10.0, cr: 15.0, luma: 10.0 }, gain: Wheel { cb: -25.0, cr: 30.0, luma: -10.0 } },
                        curves: ToneCurves { luma: vec![[0.0, 0.0], [0.25, 0.18], [0.75, 0.84], [1.0, 1.0]], blue: vec![[0.0, 0.08], [1.0, 0.92]], ..Default::default() },
                        lut: Some(LutRef { path: lut_path.to_string_lossy().into_owned(), strength: 60.0 }),
                        ..Default::default()
                    };
                    if let Some(id) = &clip {
                        let r = doc.apply(Command::SetClipColor { timeline_id: sid.clone(), clip_id: id.clone(), color: Some(grade.clone()) });
                        println!("autotest: [色拡張] オフで色補正を付ける → {:?}", r.map(|_| ()));
                    }
                    let mut st = doc.seq().settings.clone();
                    st.color_extended = true;
                    let r = doc.apply(Command::SetTimelineSettings { timeline_id: sid.clone(), settings: st.clone(), adjust: None });
                    println!("autotest: [色拡張] オンにする → {:?}", r.map(|_| ()));
                    if let Some(id) = &clip {
                        let r = doc.apply(Command::SetClipColor { timeline_id: sid.clone(), clip_id: id.clone(), color: Some(grade.clone()) });
                        println!("autotest: [色拡張] クリップ {id} に色補正 (基本補正・色相環・トーンカーブ・LUT) → {:?}", r.map(|_| ()));
                        let bad = lemonteavideo_core::ColorCorrection { lut: Some(LutRef { path: std::env::temp_dir().join("lemonteavideo_autotest_missing.cube").to_string_lossy().into_owned(), strength: 100.0 }), ..grade.clone() };
                        let r = doc.apply(Command::SetClipColor { timeline_id: sid.clone(), clip_id: id.clone(), color: Some(bad) });
                        println!("autotest: [色拡張] ない LUT を指定 → {:?}", r.map(|_| ()));
                        doc.selected = vec![id.clone()];
                        doc.selected_transitions.clear();
                    }
                    let off = lemonteavideo_core::SequenceSettings { color_extended: false, ..st.clone() };
                    let r = doc.apply(Command::SetTimelineSettings { timeline_id: sid.clone(), settings: off, adjust: None });
                    println!("autotest: [色拡張] 色補正があるのにオフにする → {:?}", r.map(|_| ()));
                    println!("autotest: [色拡張] 色を変えるエフェクトを使っているクリップ {:?} / 32-bit float で処理 {}", doc.editor.project.color_users(&sid), doc.editor.project.color_extended(&sid));
                    self.seq_settings = Some(doc.seq().settings.clone());
                    at.memo = vec![el];
                    at.stage = 1;
                }
                1 if el > at.memo[0] + 5.0 => {
                    shot(at, ctx, 1);
                    at.stage = 2;
                }
                2 if done => {
                    self.seq_settings = None;
                    at.memo = vec![el];
                    at.stage = 3;
                }
                3 if el > at.memo[0] + 4.0 => {
                    println!("autotest: [色拡張] プレビューの合成: {} {:.1} ms, エラー {:?}, GPU の失敗 {:?}", if doc.preview.used_gpu() { "GPU" } else { "CPU" }, doc.preview.last_ms(), doc.preview.error(), doc.preview.gpu_error());
                    shot(at, ctx, 2);
                    at.stage = 4;
                }
                // インスペクターを色相環まで送って、色相環・トーンカーブ・LUT を撮る
                4 if done => {
                    crate::color_ui::SCROLL_TO_WHEELS.store(true, std::sync::atomic::Ordering::Relaxed);
                    at.memo = vec![el];
                    at.stage = 5;
                }
                5 if el > at.memo[0] + 2.0 => {
                    shot(at, ctx, 3);
                    at.stage = 6;
                }
                // トーンカーブ・LUT のファイルのキーフレーム: 編集拡張をオンにし、クリップの頭と 2 秒後に形を打って 2 つ目を変え
                // (カーブは明るく、LUT は「LUT なし」)、キーフレームの行を開いて真ん中 (前後を混ぜる所) を撮る (_4)
                6 if done => {
                    use lemonteavideo_core::keyframe::{Param, NEW_SHAPE};
                    let sid = doc.seq_id.clone();
                    let mut st = doc.seq().settings.clone();
                    st.edit_extended = true;
                    let r = doc.apply(Command::SetTimelineSettings { timeline_id: sid.clone(), settings: st, adjust: None });
                    println!("autotest: [色拡張] 編集拡張をオンにする → {:?}", r.map(|_| ()));
                    if let Some(c) = doc.selected.first().and_then(|id| doc.seq().find_clip(id).map(|(ti, ci)| doc.seq().tracks[ti].clips[ci].clone())) {
                        let t0 = c.local_time(c.start);
                        let t1 = t0 + lemonteavideo_core::Rational::integer(2);
                        let k = |t| lemonteavideo_core::Keyframe { time: t, value: NEW_SHAPE, interp: Default::default(), handles: None };
                        for p in [Param::Curves, Param::LutFile] {
                            let r = doc.apply(Command::SetClipKeyframes { timeline_id: sid.clone(), clip_id: c.id.clone(), param: p, keyframes: vec![k(t0), k(t1)] });
                            println!("autotest: [色拡張] {} のキーフレーム → {:?}", p.label(), r.map(|_| ()));
                        }
                        if let Some(mut cc) = doc.seq().find_clip(&c.id).and_then(|(ti, ci)| doc.seq().tracks[ti].clips[ci].color.clone()) {
                            if cc.curve_keys.len() == 2 && cc.lut_keys.len() == 2 {
                                cc.curve_keys[1] = lemonteavideo_core::color::ToneCurves { luma: vec![[0.0, 0.1], [0.5, 0.75], [1.0, 1.0]], ..Default::default() };
                                cc.lut_keys[1] = String::new();
                            }
                            let r = doc.apply(Command::SetClipColor { timeline_id: sid.clone(), clip_id: c.id.clone(), color: Some(cc) });
                            println!("autotest: [色拡張] 2 つ目の形 (明るいカーブ・LUT なし) → {:?}", r.map(|_| ()));
                        }
                        let mid = c.start.as_f64() + 1.0;
                        doc.seek(mid);
                        let c = doc.seq().find_clip(&c.id).map(|(ti, ci)| doc.seq().tracks[ti].clips[ci].clone()).unwrap();
                        let cc = c.color_at(c.local_time(lemonteavideo_core::Rational::from_seconds_f64(mid, 1_000_000)).as_f64());
                        let anim = cc.as_ref().and_then(|x| x.anim.as_ref());
                        println!(
                            "autotest: [色拡張] {mid:.1} 秒 (キーフレームの間): カーブの割合 {:?} / LUT {:?}",
                            anim.and_then(|a| a.curves.as_ref()).map(|x| x.1),
                            anim.and_then(|a| a.lut.as_ref()).map(|l| (l.a.as_deref().map(|p| std::path::Path::new(p).file_name().map(|n| n.to_string_lossy().into_owned())), l.b.clone(), l.s, l.strength))
                        );
                        let seq = doc.seq().clone();
                        if !self.timeline.kf.is_expanded(&c.id) {
                            self.timeline.kf.toggle(&seq, &c.id);
                        }
                        // 行を色補正の見出しまで送る
                        self.timeline.kf.scroll_to = Some((c.id.clone(), crate::keyframe_ui::Source::Color));
                    }
                    at.memo = vec![el];
                    at.stage = 7;
                }
                7 if el > at.memo[0] + 4.0 => {
                    println!("autotest: [色拡張] キーフレームの間のプレビュー: {} {:.1} ms, エラー {:?}", if doc.preview.used_gpu() { "GPU" } else { "CPU" }, doc.preview.last_ms(), doc.preview.error());
                    shot(at, ctx, 4);
                    at.stage = 8;
                }
                8 if done => {
                    self.allow_close = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                _ => {}
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
            return;
        }
        if at.seq_dialog {
            let shot = |at: &mut AutoTest, ctx: &egui::Context, n: u32| {
                let out = at.out.with_file_name(format!("{}_{n}.png", at.out.file_stem().unwrap_or_default().to_string_lossy()));
                // タイムライン設定は別窓なので、その窓も撮る (`<出力>_<番号>_dialog.png`)
                dialog_win::request_shot(at.out.with_file_name(format!("{}_{n}_dialog.png", at.out.file_stem().unwrap_or_default().to_string_lossy())));
                let done = at.done.clone();
                done.store(false, std::sync::atomic::Ordering::Release);
                ctx.request_screenshot(move |img| {
                    save_png(&out, &img);
                    done.store(true, std::sync::atomic::Ordering::Release);
                });
            };
            let done = at.done.load(std::sync::atomic::Ordering::Acquire);
            let st = doc.seq().settings.clone();
            let from = (st.width, st.height);
            let base = aspect::detect(st.width, st.height).map(|f| f.2).unwrap_or_else(|| aspect::base_of(st.width, st.height));
            let (pon, pmode) = (self.prefs.layout_adjust, self.prefs.layout_adjust_mode);
            match at.stage {
                0 => {
                    doc.set_playing(false);
                    let mut s = st.clone();
                    (s.width, s.height) = aspect::Aspect::Scope.size(base, false);
                    let text = "48".to_string();
                    s.frame_rate = labels::parse_fps(&text).unwrap();
                    println!("autotest: [タイムライン設定] {from:?} → {}x{} {} 配置 {:?}", s.width, s.height, s.frame_rate, aspect::auto_adjust(from, (s.width, s.height), pon, pmode));
                    self.seq_settings = Some(s);
                    self.seq_adjust = None;
                    self.seq_fps_input = Some((text, None));
                    at.memo = vec![el];
                    at.stage = 1;
                }
                1 if el > at.memo[0] + 3.0 => {
                    shot(at, ctx, 1);
                    at.stage = 2;
                }
                2 if done => {
                    // 比率と解像度の両方 (4K の 4:3)。手で選んだ配置は解像度を選び直すと自動の値に戻る
                    if let Some(s) = self.seq_settings.as_mut() {
                        (s.width, s.height) = aspect::Aspect::Old.size((3840, 2160), false);
                        println!("autotest: [タイムライン設定] {from:?} → {}x{} 配置 {:?}", s.width, s.height, aspect::auto_adjust(from, (s.width, s.height), pon, pmode));
                    }
                    if let Some(a) = self.seq_adjust.as_mut() {
                        a.manual = false;
                    }
                    let dec = "29.97".to_string();
                    let r = labels::parse_fps(&dec);
                    println!("autotest: [タイムライン設定] フレームレート {dec:?} → {r:?} 勧める分数 {:?}", r.as_ref().ok().and_then(|r| labels::ntsc_hint(*r)));
                    if let (Some(s), Ok(r)) = (self.seq_settings.as_mut(), &r) {
                        s.frame_rate = *r;
                    }
                    self.seq_fps_input = Some((dec, r.err()));
                    at.memo = vec![el];
                    at.stage = 3;
                }
                3 if el > at.memo[0] + 2.0 => {
                    shot(at, ctx, 2);
                    at.stage = 4;
                }
                4 if done => {
                    // 「30/1.001 にする」を押したのと同じ
                    if let Some(s) = self.seq_settings.as_mut() {
                        if let Some(f) = labels::ntsc_hint(s.frame_rate) {
                            s.frame_rate = f;
                            self.seq_fps_input = Some((labels::fps_text(f), None));
                        }
                        println!("autotest: [タイムライン設定] フレームレート {} ドロップフレーム {}", labels::fps_label(s.frame_rate), s.drop_frame());
                    }
                    at.memo = vec![el];
                    at.stage = 5;
                }
                5 if el > at.memo[0] + 2.0 => {
                    shot(at, ctx, 3);
                    at.stage = 6;
                }
                6 if done => {
                    self.seq_settings = None;
                    self.allow_close = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                _ => {}
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
            return;
        }
        if at.bitperfect {
            let shot = |at: &mut AutoTest, ctx: &egui::Context, n: u32| {
                let out = at.out.with_file_name(format!("{}_{n}.png", at.out.file_stem().unwrap_or_default().to_string_lossy()));
                dialog_win::request_shot(at.out.with_file_name(format!("{}_{n}_dialog.png", at.out.file_stem().unwrap_or_default().to_string_lossy())));
                let done = at.done.clone();
                done.store(false, std::sync::atomic::Ordering::Release);
                ctx.request_screenshot(move |img| {
                    save_png(&out, &img);
                    done.store(true, std::sync::atomic::Ordering::Release);
                });
            };
            let done = at.done.load(std::sync::atomic::Ordering::Acquire);
            match at.stage {
                0 => {
                    doc.set_playing(false);
                    doc.seek(at.at);
                    let mut st = doc.seq().settings.clone();
                    st.audio_processing = lemonteavideo_core::AudioProcessing::BitPerfect;
                    let r = doc.apply(lemonteavideo_core::command::Command::SetTimelineSettings { timeline_id: doc.seq_id.clone(), settings: st.clone(), adjust: None });
                    println!("autotest: [音声の内部処理] ビットパーフェクトにする {:?}", r.map(|_| ()));
                    match lemonteavideo_render::bitperfect::check(&doc.editor.project, &doc.seq_id) {
                        Ok(p) => println!("autotest: [音声の内部処理] 書き出せる: {} / {} Hz / {}ch、{} 区間", p.sample.label(), p.rate, p.channels, p.segments.len()),
                        Err(ps) => {
                            for p in ps.iter().take(8) {
                                println!("autotest: [音声の内部処理] 違反: {}", p.label());
                            }
                        }
                    }
                    // 最初の使える音声ファイルを、優先する音声ファイルに選んだところ (適用はしない)
                    let p = &doc.editor.project;
                    if let Some((m, rate)) = p.media.iter().filter(|m| state::is_audio_file(p, &m.id)).find_map(|m| Some((m.id.clone(), state::bp_file_format(p, &m.id).ok()?.1))) {
                        println!("autotest: [音声の内部処理] 優先する音声ファイル {m} {rate} Hz、無効になる音声 {:?}", doc.bp_priority_conflicts(&m, rate));
                        (st.audio_priority, st.sample_rate) = (Some(m), rate);
                    }
                    self.seq_settings = Some(st);
                    at.memo = vec![el];
                    at.stage = 1;
                }
                1 if el > at.memo[0] + 4.0 => {
                    shot(at, ctx, 1);
                    at.stage = 2;
                }
                2 if done => {
                    self.seq_settings = None;
                    self.export.open = true;
                    at.memo = vec![el];
                    at.stage = 3;
                }
                3 if el > at.memo[0] + 3.0 => {
                    shot(at, ctx, 2);
                    at.stage = 4;
                }
                4 if done => {
                    self.allow_close = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                _ => {}
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
            return;
        }
        if at.scale {
            use lemonteavideo_core::command::{Command, LayoutAdjust};
            let shot = |at: &mut AutoTest, ctx: &egui::Context, n: u32| {
                let out = at.out.with_file_name(format!("{}_{n}.png", at.out.file_stem().unwrap_or_default().to_string_lossy()));
                let done = at.done.clone();
                done.store(false, std::sync::atomic::Ordering::Release);
                ctx.request_screenshot(move |img| {
                    save_png(&out, &img);
                    done.store(true, std::sync::atomic::Ordering::Release);
                });
            };
            let report = |doc: &state::Doc, label: &str| {
                let st = &doc.seq().settings;
                for id in &doc.selected {
                    if let Some((ti, ci)) = doc.seq().find_clip(id) {
                        let c = &doc.seq().tracks[ti].clips[ci];
                        let size = transform_ui::source_size(&doc.editor.project, c, c.start);
                        println!("autotest: [拡大] {label}: タイムライン {}x{} 素材 {size:?} 変形 {:?}", st.width, st.height, c.transform);
                    }
                }
            };
            let done = at.done.load(std::sync::atomic::Ordering::Acquire);
            match at.stage {
                0 => {
                    doc.set_playing(false);
                    doc.seek(at.at);
                    let t = lemonteavideo_core::Rational::from_seconds_f64(at.at, 1_000_000);
                    let hit = doc.seq().tracks.iter().rev().filter(|t| t.kind == lemonteavideo_core::TrackKind::Video).find_map(|tr| tr.clips.iter().find(|c| c.start <= t && t < c.end() && !matches!(c.source, lemonteavideo_core::ClipSource::Text { .. })).map(|c| c.id.clone()));
                    doc.selected = hit.into_iter().collect();
                    report(doc, "そのまま (100% は素材の解像度どおり)");
                    at.stage = 1;
                }
                1 if el > 4.0 => {
                    shot(at, ctx, 1);
                    at.stage = 2;
                }
                2 if done => {
                    let st = doc.seq().settings.clone();
                    let v = lemonteavideo_core::SequenceSettings { width: 1080, height: 1920, ..st.clone() };
                    let r = doc.apply(Command::SetTimelineSettings { timeline_id: doc.seq_id.clone(), settings: v, adjust: Some(LayoutAdjust::Fill) });
                    println!("autotest: [拡大] 縦長に変えて合わせる (画面を埋める) {:?}", r.map(|_| ()));
                    report(doc, "合わせた");
                    // 横長に戻すときの設定の画面を開いておく
                    self.seq_settings = Some(st);
                    at.stage = 3;
                    at.memo = vec![el];
                }
                3 if el > at.memo[0] + 4.0 => {
                    shot(at, ctx, 2);
                    at.stage = 4;
                }
                // 同じ画面を OFF にして、前に合わせたクリップの説明を撮る（環境設定のファイルには保存しない）
                4 if done => {
                    if let Some(a) = self.seq_adjust.as_mut() {
                        a.on = false;
                        a.manual = true;
                    }
                    at.memo = vec![el];
                    at.stage = 7;
                }
                7 if el > at.memo[0] + 2.0 => {
                    shot(at, ctx, 4);
                    at.stage = 8;
                }
                8 if done => {
                    doc.undo();
                    self.seq_settings = None;
                    let st = doc.seq().settings.clone();
                    let v = lemonteavideo_core::SequenceSettings { width: 1080, height: 1920, ..st };
                    let r = doc.apply(Command::SetTimelineSettings { timeline_id: doc.seq_id.clone(), settings: v, adjust: None });
                    println!("autotest: [拡大] 縦長に変えて合わせない {:?}", r.map(|_| ()));
                    report(doc, "合わせない");
                    at.memo = vec![el];
                    at.stage = 5;
                }
                5 if el > at.memo[0] + 4.0 => {
                    shot(at, ctx, 3);
                    at.stage = 6;
                }
                6 if done => {
                    self.allow_close = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                _ => {}
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
            return;
        }
        if at.video_sync {
            match at.stage {
                0 => {
                    doc.set_playing(false);
                    doc.seek(at.at);
                    self.mc_adjust.open = true;
                    at.stage = 1;
                }
                1 => {
                    println!("autotest: 映像の解析を開始 {}", self.mc_adjust.start_video_at_playhead(doc));
                    at.stage = 2;
                    at.start = Some(Instant::now());
                }
                2 if self.mc_adjust.video_ready() && el > 0.5 => {
                    println!("autotest: 映像の解析 {:.1} 秒", el);
                    at.stage = 3;
                }
                3 => {
                    let fd = doc.frame_dur();
                    for (i, m) in self.mc_adjust.last_matches.iter().enumerate() {
                        println!("autotest:   アングル {} {:?}", i + 1, m.map(|m| format!("{:+.1}F 一致度 {:.2}", -m.shift / fd, m.score)));
                    }
                    // 途中からの同期位置: アングル 2 を再生位置から先だけ +1 秒
                    let (mc_id, nest) = doc.nest_at_playhead().unwrap();
                    let a = doc.editor.project.sequence(&mc_id).unwrap().angles()[1].clone();
                    println!("autotest: 分ける {:?}", multicam_ui::add_resync(doc, &mc_id, &a.id));
                    let mc = doc.editor.project.sequence(&mc_id).unwrap().clone();
                    let cmd = state::offset_cmd(&mc, &a.id, nest, mc.angle_offset(&a.id, nest).as_f64() + 1.0);
                    println!("autotest: 区間の同期位置 {:?}", doc.apply(cmd).map(|_| ()));
                    let mc = doc.editor.project.sequence(&mc_id).unwrap().clone();
                    println!(
                        "autotest:   最初 {:.4} / 前 {:.4} / 後 {:.4} / 切れ目 {:?}",
                        mc.angles()[1].offset.as_f64(),
                        mc.angle_offset(&a.id, nest - lemonteavideo_core::Rational::integer(1)).as_f64(),
                        mc.angle_offset(&a.id, nest + lemonteavideo_core::Rational::integer(1)).as_f64(),
                        mc.angle_cuts(&a.id).iter().map(|r| r.as_f64()).collect::<Vec<_>>()
                    );
                    at.stage = 4;
                    at.start = Some(Instant::now());
                }
                4 if el > 3.0 => {
                    at.stage = 5;
                    let out = at.out.clone();
                    let done = at.done.clone();
                    ctx.request_screenshot(move |img| {
                        save_png(&out, &img);
                        done.store(true, std::sync::atomic::Ordering::Release);
                    });
                }
                _ => {}
            }
            if at.done.load(std::sync::atomic::Ordering::Acquire) {
                self.allow_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
            return;
        }
        if at.audio_angle {
            match at.stage {
                0 => {
                    doc.set_playing(false);
                    let t = at.at;
                    let r1 = doc.set_multicam_audio(lemonteavideo_core::MulticamAudioMode::Mixed, false);
                    let a2 = doc.multicam_clip_at(t).and_then(|(_, c)| match c.source {
                        lemonteavideo_core::ClipSource::Sequence { timeline_id, .. } => doc.editor.project.sequence(&timeline_id).and_then(|m| m.angles().into_iter().nth(1)).map(|a| a.id.clone()),
                        _ => None,
                    });
                    println!("autotest: ミックス {r1:?}");
                    if let Some(a2) = a2 {
                        doc.in_point = Some(t + 10.0);
                        doc.out_point = Some(t + 40.0);
                        println!("autotest: 区間 {:?}", doc.set_multicam_audio(lemonteavideo_core::MulticamAudioMode::Angle(a2), true));
                    }
                    for tr in doc.seq().tracks.iter().filter(|t| t.kind == lemonteavideo_core::TrackKind::Video) {
                        for c in tr.clips.iter().filter(|c| c.end().as_f64() > t - 5.0 && c.start.as_f64() < t + 60.0) {
                            if let lemonteavideo_core::ClipSource::Sequence { timeline_id, audio_mode, .. } = &c.source {
                                println!("autotest:   {:.2}〜{:.2} {}", c.start.as_f64(), c.end().as_f64(), state::audio_mode_label(&doc.editor.project, timeline_id, audio_mode));
                            }
                        }
                    }
                    let v = lemonteavideo_render::timeline::TimelineView::new(&doc.editor.project, &doc.seq_id).unwrap();
                    for x in [t + 5.0, t + 20.0, t + 45.0] {
                        let a: Vec<String> = v.audio_at(x).iter().map(|c| format!("{}@{:.2}", c.media_id, c.media_time)).collect();
                        println!("autotest:   音声 {:.1} 秒: {a:?}", x);
                    }
                    doc.seek(t + 20.0);
                    doc.view_start = t - 10.0;
                    doc.px_per_sec = 12.0;
                    at.stage = 1;
                    at.start = Some(Instant::now());
                }
                1 if el > 4.0 => {
                    at.stage = 2;
                    let out = at.out.clone();
                    let done = at.done.clone();
                    ctx.request_screenshot(move |img| {
                        save_png(&out, &img);
                        done.store(true, std::sync::atomic::Ordering::Release);
                    });
                }
                _ => {}
            }
            if at.done.load(std::sync::atomic::Ordering::Acquire) {
                self.allow_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
            return;
        }
        if let Some(files) = at.loudness.clone() {
            let audio_clips = |doc: &state::Doc| -> Vec<(String, String)> {
                doc.seq().tracks.iter().filter(|t| t.kind == lemonteavideo_core::TrackKind::Audio).flat_map(|t| t.clips.iter().map(|c| (c.id.clone(), state::clip_label(&doc.editor.project, &c.source)))).collect()
            };
            match at.stage {
                0 => {
                    at.stage = 1;
                    doc.set_playing(false);
                    for f in files {
                        let end = doc.duration();
                        doc.seek(end);
                        let r = doc.import(&[f.clone()]).and_then(|ids| doc.place(lemonteavideo_core::ClipSource::Media { media_id: ids[0].clone(), stream_index: None }));
                        println!("autotest: 配置 {} {r:?}", f.display());
                    }
                    let clips = audio_clips(doc);
                    let sid = doc.seq_id.clone();
                    let cmds = clips.iter().map(|(id, _)| lemonteavideo_core::command::Command::SetClipLoudness { timeline_id: sid.clone(), clip_id: id.clone(), target: Some(loudness_ui::DEFAULT_TARGET) }).collect();
                    println!("autotest: 音声のクリップ {} 個に設定 {:?}", clips.len(), doc.apply_batch(cmds).map(|_| ()));
                    if let Some((id, _)) = clips.first() {
                        doc.selected = vec![id.clone()];
                        if let Some((ti, ci)) = doc.seq().find_clip(id) {
                            let t = doc.seq().tracks[ti].clips[ci].start.as_f64() + 1.0;
                            doc.seek(t);
                        }
                    }
                    at.start = Some(std::time::Instant::now());
                }
                1 if lemonteavideo_render::loudness::pending(&doc.arc).is_empty() || el > 120.0 => {
                    at.stage = 2;
                    println!("autotest: 測り終えるまで {el:.1} 秒");
                    at.start = Some(std::time::Instant::now());
                }
                2 if el > 0.5 => {
                    at.stage = 3;
                    for (id, name) in audio_clips(doc) {
                        let st = lemonteavideo_render::loudness::status(&doc.arc, &doc.seq_id, &id);
                        let m = st.and_then(|s| s.1).map(|m| format!("{:.1} LUFS ピーク {:.1} dB", m.lufs, m.peak_db)).unwrap_or_else(|| "未測定".into());
                        println!("autotest:   {id} {name}: {m} → {:+.1} dB", doc.loud.gain(&id).unwrap_or(0.0));
                    }
                    at.start = Some(std::time::Instant::now());
                }
                3 if el > 1.0 => {
                    at.stage = 4;
                    let out = at.out.clone();
                    let done = at.done.clone();
                    ctx.request_screenshot(move |img| {
                        save_png(&out, &img);
                        done.store(true, std::sync::atomic::Ordering::Release);
                    });
                }
                _ => {}
            }
            if at.done.load(std::sync::atomic::Ordering::Acquire) {
                self.allow_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
            return;
        }
        if let Some(file) = at.stabilize.clone() {
            match at.stage {
                0 => {
                    at.stage = 1;
                    doc.set_playing(false);
                    let r = doc.import(&[file]).and_then(|ids| {
                        doc.seek(0.0);
                        doc.place(lemonteavideo_core::ClipSource::Media { media_id: ids[0].clone(), stream_index: None })
                    });
                    println!("autotest: 配置 {r:?}");
                    let v = doc.seq().tracks.iter().find(|t| t.kind == lemonteavideo_core::TrackKind::Video).and_then(|t| t.clips.first()).cloned();
                    if let Some(c) = v {
                        let sid = doc.seq_id.clone();
                        let r = doc.apply(lemonteavideo_core::command::Command::SetClipStabilize { timeline_id: sid, clip_id: c.id.clone(), stabilize: Some(Default::default()) });
                        println!("autotest: 手ブレ補正を設定 {:?}", r.map(|_| ()));
                        let c = doc.seq().find_clip(&c.id).map(|(ti, ci)| doc.seq().tracks[ti].clips[ci].clone()).unwrap();
                        println!("autotest: {}", stabilize_ui::autotest_analyze(&doc.editor.project, &c));
                        doc.selected = vec![c.id.clone()];
                        doc.seek(3.0);
                        // 書き出して確かめるために保存する (`--save 先`)
                        if let Some(p) = std::env::args().skip_while(|a| a != "--save").nth(1) {
                            println!("autotest: 保存 {:?}", doc.save_as(PathBuf::from(p)).map_err(|e| e.to_string()));
                        }
                    }
                    at.start = Some(std::time::Instant::now());
                }
                1 if el > 2.5 => {
                    at.stage = 2;
                    let out = at.out.clone();
                    let done = at.done.clone();
                    ctx.request_screenshot(move |img| {
                        save_png(&out, &img);
                        done.store(true, std::sync::atomic::Ordering::Release);
                    });
                }
                _ => {}
            }
            if at.done.load(std::sync::atomic::Ordering::Acquire) {
                self.allow_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
            return;
        }
        if let Some(file) = at.features.clone() {
            if at.stage == 0 {
                at.stage = 1;
                doc.set_playing(false);
                let dump = |doc: &Doc, label: &str| {
                    let s = doc.seq();
                    println!("autotest: [{label}] シーケンス {}x{} {} fps {}", s.settings.width, s.settings.height, s.settings.frame_rate.as_f64(), s.settings.color_space.label());
                    for t in &s.tracks {
                        for c in &t.clips {
                            println!("autotest:   {} {} {:.2}〜{:.2} {} link={:?}", t.name, c.id, c.start.as_f64(), c.end().as_f64(), state::clip_label(&doc.editor.project, &c.source), c.link);
                        }
                    }
                };
                match doc.import(&[file]) {
                    Ok(ids) => {
                        let id = ids[0].clone();
                        doc.seek(0.0);
                        let r = doc.place(lemonteavideo_core::ClipSource::Media { media_id: id, stream_index: None });
                        println!("autotest: 配置 {r:?} / {}", doc.last_notice.clone().unwrap_or_default());
                        dump(doc, "配置");
                        let undo_steps = doc.editor.can_undo();
                        // 映像を 2 秒後ろへ（リンクした音声も一緒に）
                        let v = doc.seq().tracks.iter().find(|t| t.kind == lemonteavideo_core::TrackKind::Video).and_then(|t| t.clips.first()).map(|c| c.id.clone()).unwrap();
                        let r = doc.move_clip(&v, doc.snap(2.0), None);
                        println!("autotest: リンクして移動 {r:?}");
                        dump(doc, "移動");
                        // リンクを切って音声 1 だけ 1 秒後ろへ
                        doc.linked = false;
                        let a = doc.seq().tracks.iter().find(|t| t.kind == lemonteavideo_core::TrackKind::Audio).and_then(|t| t.clips.first()).map(|c| c.id.clone()).unwrap();
                        let r = doc.move_clip(&a, doc.snap(3.0), None);
                        println!("autotest: リンクなしで音声だけ移動 {r:?}");
                        dump(doc, "単独移動");
                        doc.undo();
                        doc.linked = true;
                        // ハサミで 6 秒の位置を分割（リンクしているクリップも）
                        let r = doc.split_clip_at(&v, doc.snap(6.0));
                        println!("autotest: 分割 {r:?}");
                        dump(doc, "分割");
                        // マーカーを追加して名前と色を変更
                        doc.seek(8.0);
                        let _ = doc.add_marker();
                        let mid = doc.seq().markers.last().map(|m| m.id.clone()).unwrap();
                        let r = doc.apply(lemonteavideo_core::command::Command::EditMarker { timeline_id: doc.seq_id.clone(), marker_id: mid.clone(), name: Some("サビ".into()), comment: None, color: Some("red".into()), time: None, chapter: None, duration: Some(lemonteavideo_core::Rational::integer(2)) });
                        println!("autotest: マーカー編集 {r:?} {:?}", doc.seq().markers.last().map(|m| (&m.name, &m.color)));
                        doc.selected_markers = vec![mid];
                        doc.seek(7.0);
                        println!("autotest: 元に戻せる {undo_steps}");
                    }
                    Err(e) => println!("autotest: 読み込めません {e}"),
                }
                at.start = Some(Instant::now());
            } else if at.stage == 1 && el > 1.5 {
                at.stage = 2;
                let out = at.out.clone();
                let done = at.done.clone();
                ctx.request_screenshot(move |img| {
                    save_png(&out, &img);
                    done.store(true, std::sync::atomic::Ordering::Release);
                });
            }
            if at.done.load(std::sync::atomic::Ordering::Acquire) {
                self.allow_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            ctx.request_repaint();
            return;
        }
        if !at.groups.is_empty() {
            let mut start_mc: Option<Vec<String>> = None;
            match at.stage {
                0 => {
                    doc.set_playing(false);
                    let files = at.groups.clone();
                    match doc.import(&files) {
                        Ok(ids) => {
                            println!("autotest: 読み込み {} 個", ids.len());
                            at.stage = 1;
                            start_mc = Some(ids);
                        }
                        Err(e) => {
                            println!("autotest: 読み込めません {e}");
                            at.stage = 9;
                        }
                    }
                }
                1 if self.building.is_none() => {
                    println!("autotest: {}", self.message);
                    let doc = self.doc.as_mut().unwrap();
                    for t in &doc.seq().tracks {
                        for c in &t.clips {
                            println!("autotest:   {:?} {} {:.2}〜{:.2} {} link={:?}", t.kind, t.name, c.start.as_f64(), c.end().as_f64(), state::clip_label(&doc.editor.project, &c.source), c.link);
                        }
                    }
                    let v = lemonteavideo_render::timeline::TimelineView::new(&doc.editor.project, &doc.seq_id).unwrap();
                    println!("autotest:   5 秒の音声 {} 個 (作成時は最初の動画の音声だけなので 1 個)", v.audio_at(5.0).len());
                    // アングルごとの音声の初期選択（最初の動画だけ有効）と同期位置・時刻での仮の配置
                    if let Some(mc) = doc.editor.project.sequences.iter().find(|s| s.kind == lemonteavideo_core::SequenceKind::Multicam) {
                        for a in mc.angles() {
                            let prov = self.mc_adjust.provisional.iter().find(|p| p.mc_id == mc.id && p.angle_id == a.id).map(|p| format!(" 時刻で仮に配置 ({})", p.source.label())).unwrap_or_default();
                            println!("autotest:   アングル {} 音声 {} 同期位置 {:.4}{prov}", a.name, if a.audio.enabled { "有効" } else { "無効" }, a.offset.as_f64());
                        }
                    }
                    // `--autotest-time-sync`: 音声で合わなかったアングル (先頭に揃えたもの) を「時刻で置く」で置き直す
                    if std::env::args().any(|a| a == "--autotest-time-sync") {
                        if let Some(mc) = doc.editor.project.sequences.iter().find(|s| s.kind == lemonteavideo_core::SequenceKind::Multicam).cloned() {
                            for a in mc.angles().iter().filter(|a| a.name.starts_with("broken_") || a.name.starts_with("VID_")) {
                                println!("autotest: 時刻で置く {:?}", self.mc_adjust.place_by_time(doc, &mc.id, &a.id));
                            }
                            for a in doc.editor.project.sequence(&mc.id).unwrap().angles() {
                                let prov = self.mc_adjust.provisional.iter().find(|p| p.mc_id == mc.id && p.angle_id == a.id).map(|p| format!(" 時刻で仮に配置 ({})", p.source.label())).unwrap_or_default();
                                println!("autotest:   アングル {} 同期位置 {:.4}{prov}", a.name, a.offset.as_f64());
                            }
                        }
                    }
                    self.mc_adjust.open = true;
                    if at.open_multicam {
                        // 2 つ目のアングルの音声だけを 3 フレーム後ろへ（リンクを外して動かす）し、マルチカメラの中を開く
                        let mc = doc.editor.project.sequences.iter().find(|s| s.kind == lemonteavideo_core::SequenceKind::Multicam).cloned().unwrap();
                        let a = mc.angles().into_iter().filter(|a| a.has_video).nth(1).unwrap();
                        let at_id = a.audio_track.clone().unwrap();
                        let ac = mc.track(&at_id).unwrap().clips[0].clone();
                        let fps = doc.fps();
                        let shift = lemonteavideo_core::Rational::new(3 * fps.den(), fps.num());
                        let cmds = vec![
                            lemonteavideo_core::command::Command::SetClipLink { timeline_id: mc.id.clone(), clip_ids: vec![ac.id.clone()], link: None },
                            lemonteavideo_core::command::Command::MoveClip { timeline_id: mc.id.clone(), clip_id: ac.id.clone(), start: ac.start + shift, track_id: None },
                        ];
                        println!("autotest: {} の音声だけずらす {:?}", a.name, doc.apply_batch(cmds).map(|_| ()));
                        let mc = doc.editor.project.sequence(&mc.id).unwrap().clone();
                        for a in mc.angles() {
                            let t = lemonteavideo_core::Rational::integer(5);
                            let (v, au) = (mc.angle_offset(&a.id, t), mc.angle_audio_offset_at(&a.id, t));
                            println!("autotest:   {} 映像 {:.4} 音声 {:?} 音声トラック {:?}", a.name, v.as_f64(), au.map(|x| x.as_f64()), a.audio_track);
                        }
                        let mc_id = mc.id.clone();
                        doc.switch_seq(&mc_id);
                        doc.seek(5.0);
                        doc.view_start = 0.0;
                        doc.px_per_sec = 40.0;
                        self.mc_adjust.open = false;
                        for tr in &doc.seq().tracks {
                            println!("autotest:   {:?} {} angle={:?} muted={} クリップ {} link={:?}", tr.kind, tr.name, tr.angle, tr.muted, tr.clips.len(), tr.clips.first().and_then(|c| c.link.clone()));
                        }
                        let v = lemonteavideo_render::timeline::TimelineView::new(&doc.editor.project, &mc_id).unwrap();
                        println!("autotest:   中で 5 秒に鳴る音声 {:?}", v.audio_at(5.0).iter().map(|x| (state::media_name(&doc.editor.project, &x.media_id), (x.media_time * 1000.0).round() / 1000.0)).collect::<Vec<_>>());
                    }
                    // 素材 2 つでグループ
                    let ids: Vec<String> = doc.editor.project.media.iter().take(2).map(|m| m.id.clone()).collect();
                    let r = doc.apply(lemonteavideo_core::command::Command::CreateGroup { name: "グループ 1".into(), media_ids: ids, settings: None });
                    println!("autotest: グループ {:?}", r.map(|o| o.created));
                    let ids: Vec<String> = doc.editor.project.media.iter().map(|m| m.id.clone()).collect();
                    self.media.select(ids.get(1).cloned());
                    doc.seek(5.0);
                    at.stage = 2;
                    at.start = Some(Instant::now());
                }
                2 if el > 4.0 => {
                    at.stage = 3;
                    let out = at.out.clone();
                    let done = at.done.clone();
                    ctx.request_screenshot(move |img| {
                        save_png(&out, &img);
                        done.store(true, std::sync::atomic::Ordering::Release);
                    });
                }
                9 => at.done.store(true, std::sync::atomic::Ordering::Release),
                _ => {}
            }
            if at.done.load(std::sync::atomic::Ordering::Acquire) {
                self.allow_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
            if let Some(ids) = start_mc {
                self.start_multicam(ids);
            }
            return;
        }
        if at.sequences {
            match at.stage {
                0 => {
                    doc.set_playing(false);
                    doc.seek(at.at);
                    // 途中で分けたアングルを作ってから、マルチカメラのシーケンスを開く
                    let (mc_id, _) = doc.nest_at_playhead().unwrap();
                    let a2 = doc.editor.project.sequence(&mc_id).unwrap().angles()[1].id.clone();
                    println!("autotest: 分ける {:?}", multicam_ui::add_resync(doc, &mc_id, &a2));
                    doc.switch_seq(&mc_id);
                    let t = at.at;
                    doc.seek(t);
                    doc.view_start = t - 60.0;
                    doc.px_per_sec = 6.0;
                    self.shown = None;
                    for tr in &doc.seq().tracks {
                        println!("autotest:   {} {} クリップ {}", tr.id, tr.name, tr.clips.len());
                    }
                    println!("autotest: タブ {:?}", doc.open_seqs);
                    at.stage = 1;
                    at.start = Some(Instant::now());
                }
                1 if el > 3.0 => {
                    at.stage = 2;
                    let out = at.out.clone();
                    let done = at.done.clone();
                    ctx.request_screenshot(move |img| {
                        save_png(&out, &img);
                        done.store(true, std::sync::atomic::Ordering::Release);
                    });
                }
                _ => {}
            }
            if at.done.load(std::sync::atomic::Ordering::Acquire) {
                self.allow_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
            return;
        }
        if at.queue {
            match at.stage {
                0 => {
                    doc.set_playing(false);
                    self.layout.pending_focus = Some(layout::Panel::Transcript);
                    self.transcript.take_prefs(&self.prefs);
                    self.transcript.test_queue(doc, &[(at.at, at.at + 20.0), (at.at + 60.0, at.at + 80.0)]);
                    println!("autotest: {}", self.transcript.status);
                    at.stage = 1;
                }
                1 if !self.transcript.busy() && !self.transcript.queue_running() => {
                    println!("autotest: {} ({:.1} 秒)", self.transcript.status, el);
                    for q in self.transcript.queue_summary() {
                        println!("autotest:   {q}");
                    }
                    println!("autotest: 文字起こし {} 件", doc.editor.project.transcripts.len());
                    at.stage = 2;
                    at.start = Some(Instant::now());
                }
                2 if el > 1.0 => {
                    at.stage = 3;
                    let out = at.out.clone();
                    let done = at.done.clone();
                    ctx.request_screenshot(move |img| {
                        save_png(&out, &img);
                        done.store(true, std::sync::atomic::Ordering::Release);
                    });
                }
                _ => {}
            }
            if at.done.load(std::sync::atomic::Ordering::Acquire) {
                self.allow_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
            return;
        }
        if at.transcribe {
            // 文字起こし → 字幕クリップ → スクリーンショット
            match at.stage {
                0 => {
                    doc.set_playing(false);
                    let r = (at.at, at.at + 30.0);
                    self.layout.pending_focus = Some(layout::Panel::Transcript);
                    self.transcript.take_prefs(&self.prefs);
                    self.transcript.test_start(doc, r);
                    println!("autotest: 文字起こし開始 {}", self.transcript.status);
                    at.stage = 1;
                }
                1 if !self.transcript.busy() => {
                    println!("autotest: {}", self.transcript.status);
                    let r = self.transcript.test_subtitles(doc, (at.at, at.at + 30.0));
                    println!("autotest: 字幕クリップ {r:?}");
                    // 最初の字幕クリップの途中へ
                    let first = doc.seq().tracks.last().and_then(|t| t.clips.get(2).or(t.clips.first())).map(|c| c.start.as_f64() + 0.3).unwrap_or(at.at);
                    doc.seek(first);
                    at.stage = 2;
                    at.start = Some(Instant::now());
                }
                2 if el > 1.5 => {
                    at.stage = 3;
                    let out = at.out.clone();
                    let done = at.done.clone();
                    ctx.request_screenshot(move |img| {
                        save_png(&out, &img);
                        done.store(true, std::sync::atomic::Ordering::Release);
                    });
                }
                _ => {}
            }
            if at.done.load(std::sync::atomic::Ordering::Acquire) {
                self.allow_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            ctx.request_repaint();
            return;
        }
        if let Some(cut) = at.crossfade {
            let starved = doc.audio.as_ref().map(|a| a.starved_samples()).unwrap_or(0) as f64;
            let busy = doc.audio.as_ref().map(|a| a.render_secs()).unwrap_or(0.0);
            let sr = doc.audio.as_ref().map(|a| a.sample_rate()).unwrap_or(48000) as f64;
            match at.stage {
                0 => {
                    doc.set_playing(false);
                    let at_r = doc.snap(cut);
                    // その時刻から始まる音声クリップがなければ、そこで分割する（同じ素材が切れ目の前後で続く）
                    let starts = |doc: &Doc| doc.seq().tracks.iter().filter(|t| t.kind == lemonteavideo_core::TrackKind::Audio).flat_map(|t| t.clips.iter()).any(|c| c.start == at_r);
                    if !starts(doc) {
                        doc.seek(cut);
                        doc.selected.clear();
                        println!("autotest: {cut} 秒で分割 {:?}", doc.split_at_playhead());
                    }
                    let target = doc.seq().tracks.iter().filter(|t| t.kind == lemonteavideo_core::TrackKind::Audio).flat_map(|t| t.clips.iter()).find(|c| c.start == at_r).map(|c| c.id.clone());
                    let Some(clip_id) = target else {
                        println!("autotest: {cut} 秒から始まる音声クリップがありません");
                        at.done.store(true, std::sync::atomic::Ordering::Release);
                        return;
                    };
                    let tr = lemonteavideo_core::Transition { kind: lemonteavideo_core::TransitionKind::ConstantPower, duration: lemonteavideo_core::Rational::integer(1) };
                    let r = doc.apply(lemonteavideo_core::command::Command::SetClipTransition { timeline_id: doc.seq_id.clone(), clip_id: clip_id.clone(), edge: lemonteavideo_core::command::TransitionEdge::In, audio: true, transition: Some(tr) });
                    let v = lemonteavideo_render::timeline::TimelineView::new(&doc.editor.project, &doc.seq_id).unwrap();
                    let a: Vec<String> = v.audio_at(cut).iter().map(|c| format!("{}@{:.2}", c.media_id, c.media_time)).collect();
                    println!("autotest: {clip_id} の頭にコンスタントパワー 1 秒 {:?}、{cut} 秒の音声 {a:?}", r.map(|_| ()));
                    doc.seek(cut - 2.0);
                    doc.set_playing(true);
                    at.stage = 1;
                }
                1 if doc.position() >= cut - 1.0 => {
                    at.memo = vec![starved, doc.position(), busy];
                    at.stage = 2;
                }
                2 if doc.position() >= cut + 1.0 => {
                    println!(
                        "autotest: クロスフェードを含む {:.2}〜{:.2} 秒の再生で、音を作るのにかかった時間 {:.0} ms、間に合わなかった音 {:.0} サンプル ({:.1} ms)、プレビュー 合成 {:.0} ms",
                        at.memo[1],
                        doc.position(),
                        (busy - at.memo[2]) * 1000.0,
                        starved - at.memo[0],
                        (starved - at.memo[0]) / sr * 1000.0,
                        doc.preview.last_ms()
                    );
                    doc.set_playing(false);
                    at.stage = 3;
                    at.done.store(true, std::sync::atomic::Ordering::Release);
                }
                _ => {}
            }
            if at.done.load(std::sync::atomic::Ordering::Acquire) {
                self.allow_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            ctx.request_repaint();
            return;
        }
        if at.fx {
            use egui::{Modifiers, pos2};
            use lemonteavideo_core::TransitionKind;
            let g = self.timeline.geom.clone().unwrap_or_default();
            let el = at.start.map(|s| s.elapsed().as_secs_f64()).unwrap_or(0.0);
            let doc = self.doc.as_mut().unwrap();
            let top = |doc: &Doc| doc.seq().tracks.iter().rev().find(|t| t.kind == lemonteavideo_core::TrackKind::Video && !t.clips.is_empty()).cloned();
            let shot = |at: &AutoTest, name: &str| {
                let out = at.out.with_file_name(format!("{}_{name}.png", at.out.file_stem().unwrap_or_default().to_string_lossy()));
                ctx.request_screenshot(move |img| save_png(&out, &img));
            };
            match at.stage {
                0 => {
                    doc.set_playing(false);
                    self.layout.pending_focus = Some(layout::Panel::Effects);
                    let Some(t) = top(doc) else {
                        println!("autotest: 映像のクリップがありません");
                        at.done.store(true, std::sync::atomic::Ordering::Release);
                        at.stage = 99;
                        return;
                    };
                    // 前後とも 2.5 秒以上ある最初の切れ目にガラス (2 秒)
                    if let Some(w) = t.clips.windows(2).find(|w| w[0].end() == w[1].start && w[0].duration.as_f64() >= 2.5 && w[1].duration.as_f64() >= 2.5) {
                        let r = doc.place_transition(&w[1].id, false, true, Some(TransitionKind::GlassShatter));
                        let s = state::TrSel { clip: w[1].id.clone(), audio: false, head: true };
                        let r = r.and_then(|_| doc.set_transition(&s, Some(lemonteavideo_core::Transition { kind: TransitionKind::GlassShatter, duration: lemonteavideo_core::Rational::integer(2) }), None));
                        println!("autotest: [切れ目 {:.3} 秒にガラス] {:?} → {:?}", w[1].start.as_f64(), r, doc.transition_of(&s));
                        at.memo = vec![w[1].start.as_f64()];
                    }
                    let last = t.clips.last().unwrap().clone();
                    doc.view_start = (last.end().as_f64() - 4.0).max(0.0);
                    at.names = vec![t.id.clone(), last.id.clone()];
                    at.memo.push(last.end().as_f64());
                    at.stage = 1;
                    at.start = Some(Instant::now());
                }
                1 if el > 1.0 => {
                    let end = *at.memo.last().unwrap();
                    let y = g.rows.iter().find(|r| r.0 == at.names[0]).map(|r| r.1).unwrap_or(0.0) + 11.0;
                    let x = g.x_of(end) - 12.0;
                    println!("autotest: 端 {end:.3} 秒 → x {x:.1} y {y:.1} (表示 {:.3} 秒から、1 秒 {:.1} 画素、右端 {:.1})", g.view_start, g.px_per_sec, g.right);
                    let mut v = vec![(0.0, vec![ev_move(pos2(x - 3.0, y + 3.0))], Modifiers::NONE)];
                    v.extend(click_at(1.2, pos2(x, y), Modifiers::NONE));
                    at.play(v);
                    at.stage = 2;
                }
                2 if at.script_done(0.4) => {
                    let last = at.names[1].clone();
                    let s = state::TrSel { clip: last.clone(), audio: false, head: false };
                    let got = doc.transition_of(&s);
                    println!("autotest: [端の + をクリック] 末尾 {:?} (期待 {:?} のフェードアウト)、選択 {:?}", got, doc.default_video_tr, doc.selected_transitions);
                    // 同じ所へ別の種類を置く (ドロップと同じ処理) → 種類だけ変わり、長さは同じ
                    let r = doc.place_transition(&last, false, false, Some(TransitionKind::DipToBlack));
                    println!("autotest: [黒を経由で置き換え] {:?} → {:?} (期待 dip_to_black、長さは同じ)", r, doc.transition_of(&s));
                    // 割れている途中 (65%) を写す
                    if let Some(cut) = at.memo.first().copied().filter(|_| at.memo.len() > 1) {
                        doc.seek(cut + 0.3);
                        doc.view_start = (cut - 4.0).max(0.0);
                    }
                    at.stage = 3;
                    at.start = Some(Instant::now());
                }
                3 if el > 2.5 => {
                    let out = at.out.clone();
                    ctx.request_screenshot(move |img| save_png(&out, &img));
                    // クリックする見出しが見える所まで送っておく (画面が小さいと下に隠れる)
                    self.fx.reveal = Some(tr!("質感"));
                    at.stage = 4;
                    at.start = Some(Instant::now());
                }
                // エフェクトの一覧の入れ子: ビデオエフェクトの中の分類「質感」は最初は閉じている。見出しをクリックすると次のフレームで開ききる (アニメーションなし)
                4 if el > 1.0 => {
                    let has = |rows: &[(fx_ui::Fx, egui::Rect)], k| rows.iter().any(|r| r.0 == fx_ui::Fx::Video(k));
                    println!(
                        "autotest: [一覧] 見出し {:?} / 質感のノイズ {} (期待 false)・色補正 {} (期待 true)",
                        self.fx.headers.iter().map(|h| h.0).collect::<Vec<_>>(),
                        has(&self.fx.rows, lemonteavideo_core::effects::EffectKind::Noise),
                        self.fx.rows.iter().any(|r| r.0 == fx_ui::Fx::Color)
                    );
                    // 下の分類「ブラー・光」の見出しの高さを覚えておき、開いたぶんだけ下がるのを測る
                    at.memo = self.fx.headers.iter().filter(|h| h.0 == "ブラー・光").map(|h| h.1.top() as f64).collect();
                    match self.fx.headers.iter().find(|h| h.0 == "質感") {
                        Some(h) => at.play(click_at(0.1, h.1.left_center() + egui::vec2(6.0, 0.0), Modifiers::NONE)),
                        None => println!("autotest: [一覧] 分類「質感」が見えません"),
                    }
                    at.stage = 5;
                    at.start = Some(Instant::now());
                }
                // クリックから 0.05 秒 (アニメーションがあれば 0.2 秒かかる所): 下の見出しがもう開ききった所まで下がっているか
                5 if at.script_done(0.05) => {
                    let y = self.fx.headers.iter().find(|h| h.0 == "ブラー・光").map(|h| h.1.top() as f64);
                    at.memo.extend(y);
                    at.stage = 6;
                    at.start = Some(Instant::now());
                }
                6 if el > 0.5 => {
                    let y = self.fx.headers.iter().find(|h| h.0 == "ブラー・光").map(|h| h.1.top() as f64);
                    let m = &at.memo;
                    match (m.first(), m.get(1), y) {
                        (Some(a), Some(b), Some(c)) => println!("autotest: [一覧] 質感を開いて下の見出しが下がった量: 直後 {:.1} / 0.5 秒後 {:.1} (同じなら即反映)", b - a, c - a),
                        _ => println!("autotest: [一覧] 見出しの位置が測れません {m:?} {y:?}"),
                    }
                    shot(at, "fx_open");
                    at.stage = 7;
                    at.start = Some(Instant::now());
                }
                7 if el > 0.5 => {
                    // 探すと、閉じている分類も開いて当てはまるものが見える
                    self.fx.search = "ぼかし".into();
                    at.stage = 8;
                    at.start = Some(Instant::now());
                }
                8 if el > 0.8 => {
                    let shown: Vec<&str> = self.fx.rows.iter().map(|r| r.0.label()).collect();
                    println!("autotest: [一覧] 「ぼかし」で探す → 見出し {:?} 行 {shown:?}", self.fx.headers.iter().map(|h| h.0).collect::<Vec<_>>());
                    shot(at, "fx_search");
                    at.stage = 9;
                    at.start = Some(Instant::now());
                }
                9 if el > 0.8 => {
                    // 探す言葉を消すと、絞る前の開閉 (質感だけ開いている) に戻る
                    self.fx.search.clear();
                    self.fx.reveal = Some(tr!("飾り (流れ星・猫・ハートなど)"));
                    at.stage = 10;
                    at.start = Some(Instant::now());
                }
                10 if el > 0.5 => {
                    let has = |k| self.fx.rows.iter().any(|r| r.0 == fx_ui::Fx::Video(k));
                    use lemonteavideo_core::effects::EffectKind as K;
                    println!("autotest: [一覧] 探す言葉を消した → 質感のノイズ {} (期待 true)・ブラーのぼかし {} (期待 false)", has(K::Noise), has(K::Blur));
                    // 飾りのあるトランジション: 一覧の「飾り」を開く (ビデオトランジションの中。最初は閉じている)
                    let decor = tr!("飾り (流れ星・猫・ハートなど)");
                    match self.fx.headers.iter().find(|h| h.0 == decor) {
                        Some(h) => at.play(click_at(0.1, h.1.left_center() + egui::vec2(6.0, 0.0), Modifiers::NONE)),
                        None => println!("autotest: [一覧] 分類「{decor}」が見えません"),
                    }
                    at.stage = 11;
                }
                11 if at.script_done(0.3) => {
                    println!("autotest: [一覧] 飾りを開いた → 猫 {} (期待 true)", self.fx.rows.iter().any(|r| r.0 == fx_ui::Fx::Transition(TransitionKind::Cat)));
                    at.stage = 12;
                }
                // 切れ目のガラスを順に置き換え (長さは 2 秒のまま)、途中を 1 枚ずつ撮る
                s if s >= 12 && s % 2 == 0 && el > 0.5 => {
                    let i = (s as usize - 12) / 2;
                    let cut = doc.transitions().into_iter().find(|p| !p.sel.audio && p.sel.head && p.prev.is_some());
                    let (Some(k), Some(cut)) = (TransitionKind::DECOR.into_iter().chain(TransitionKind::STAGE).chain(TransitionKind::FRUIT).nth(i), cut) else {
                        at.done.store(true, std::sync::atomic::Ordering::Release);
                        at.stage = 99;
                        return;
                    };
                    let r = doc.place_transition(&cut.sel.clip, false, true, Some(k));
                    println!("autotest: [飾り] {k:?} → {r:?} {:?} プレビュー {} {:.1} ms, エラー {:?}, GPU の失敗 {:?}", doc.transition_of(&cut.sel), if doc.preview.used_gpu() { "GPU" } else { "CPU" }, doc.preview.last_ms(), doc.preview.error(), doc.preview.gpu_error());
                    // 形がはっきり見える所
                    doc.seek(cut.anchor + if matches!(k, TransitionKind::Cat | TransitionKind::ShootingStar) { -0.2 } else { 0.1 });
                    at.stage += 1;
                    at.start = Some(Instant::now());
                }
                s if s >= 13 && s % 2 == 1 && el > 1.5 => {
                    shot(at, &format!("decor_{}", (s - 13) / 2 + 1));
                    at.stage += 1;
                    at.start = Some(Instant::now());
                }
                _ => {}
            }
            if at.done.load(std::sync::atomic::Ordering::Acquire) {
                self.allow_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            ctx.request_repaint();
            return;
        }
        if at.transition {
            use egui::{Modifiers, pos2};
            let g = self.timeline.geom.clone().unwrap_or_default();
            // 一番上の映像トラックで、前後とも 2.5 秒以上あってトランジションのない最初の切れ目
            let find = |doc: &Doc| -> Option<(String, String, f64)> {
                let t = doc.seq().tracks.iter().rev().find(|t| t.kind == lemonteavideo_core::TrackKind::Video && !t.clips.is_empty())?;
                let w = t.clips.windows(2).find(|w| w[0].end() == w[1].start && w[1].transition_in.is_none() && w[0].duration.as_f64() >= 2.5 && w[1].duration.as_f64() >= 2.5)?;
                Some((t.id.clone(), w[1].id.clone(), w[1].start.as_f64()))
            };
            let sel = |clip: &str| state::TrSel { clip: clip.to_string(), audio: false, head: true };
            let row = |tid: &str| g.rows.iter().find(|r| r.0 == tid).map(|r| r.1).unwrap_or(0.0);
            let dur = |doc: &Doc, clip: &str| doc.transition_of(&sel(clip)).map(|t| t.duration.as_f64());
            match at.stage {
                0 => {
                    doc.set_playing(false);
                    let Some((_, _, cut)) = find(doc) else {
                        println!("autotest: 切れ目がありません");
                        at.done.store(true, std::sync::atomic::Ordering::Release);
                        self.allow_close = true;
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        return;
                    };
                    // 表示は --at / --zoom で (切れ目が見えるように)
                    if g.x_of(cut) < g.area_left + 20.0 || g.x_of(cut) > g.right - 20.0 {
                        doc.view_start = cut - 3.0;
                    }
                    at.memo = vec![cut];
                    at.stage = 1;
                    at.start = Some(Instant::now());
                }
                1 if el > 1.0 => {
                    let (tid, clip, cut) = find(doc).unwrap();
                    let (x, y) = (g.x_of(cut), row(&tid) + 11.0);
                    println!("autotest: 切れ目 {cut:.3} 秒 (後ろのクリップ {clip})");
                    let mut v = vec![(0.0, vec![ev_move(pos2(x + 8.0, y + 10.0))], Modifiers::NONE)];
                    v.extend(click_at(0.3, pos2(x, y), Modifiers::NONE));
                    at.play(v);
                    at.memo = vec![cut, x as f64, y as f64];
                    at.names = vec![tid, clip];
                    at.stage = 2;
                }
                2 if at.script_done(0.4) => {
                    let (cut, y) = (at.memo[0], at.memo[2] as f32);
                    let clip = at.names[1].clone();
                    let d = dur(doc, &clip);
                    println!("autotest: [+ をクリック] トランジション {d:?} 秒 (期待 0.5 秒)、選択 {:?}", doc.selected_transitions);
                    // 右の端を切れ目 + 1 秒までドラッグ → 2 秒 (左右に 1 秒ずつ)
                    let d = d.unwrap_or(0.5);
                    at.play(long_drag(0.0, pos2(g.x_of(cut + d / 2.0) - 2.0, y), pos2(g.x_of(cut + 1.0), y), 0.0));
                    at.stage = 3;
                }
                3 if at.script_done(0.4) => {
                    let (cut, y) = (at.memo[0], at.memo[2] as f32);
                    let clip = at.names[1].clone();
                    let d = dur(doc, &clip);
                    println!("autotest: [右の端をドラッグ] {d:?} 秒 (期待 2 秒)");
                    // 左の端を切れ目 - 0.75 秒までドラッグ → 1.5 秒
                    let d = d.unwrap_or(2.0);
                    at.play(long_drag(0.0, pos2(g.x_of(cut - d / 2.0) + 2.0, y), pos2(g.x_of(cut - 0.75), y), 0.0));
                    at.stage = 4;
                }
                4 if at.script_done(0.4) => {
                    let clip = at.names[1].clone();
                    let (cut, y) = (at.memo[0], at.memo[2] as f32);
                    println!("autotest: [左の端をドラッグ] {:?} 秒 (期待 1.5 秒)", dur(doc, &clip));
                    // 次の切れ目の近くにポインターを置いて「+」も写す
                    let next = doc.seq().tracks.iter().find(|t| t.id == at.names[0]).and_then(|t| t.clips.windows(2).find(|w| w[0].end() == w[1].start && w[1].start.as_f64() > cut + 0.5).map(|w| w[1].start.as_f64()));
                    if let Some(n) = next {
                        at.play(vec![(0.0, vec![ev_move(pos2(g.x_of(n) + 6.0, y + 8.0))], Modifiers::NONE)]);
                    }
                    at.stage = 5;
                    at.start = Some(Instant::now());
                }
                5 if el > 0.8 => {
                    let out = at.out.clone();
                    ctx.request_screenshot(move |img| save_png(&out, &img));
                    at.stage = 50;
                    at.start = Some(Instant::now());
                }
                // 複数の選択: ほかの切れ目にも足し、このトラックのものを全部選んで、1 つ目の右の端をドラッグ (全部が同じ長さになる)
                50 if el > 0.8 => {
                    let t = doc.seq().tracks.iter().find(|t| t.id == at.names[0]).unwrap().clone();
                    let mut added = 0;
                    for w in t.clips.windows(2).filter(|w| w[0].end() == w[1].start && w[1].transition_in.is_none()) {
                        added += doc.add_transition(&w[1].id, false, true).is_ok() as usize;
                    }
                    let ti = doc.seq().tracks.iter().position(|t| t.id == at.names[0]);
                    let v: Vec<state::TrSel> = doc.transitions().into_iter().filter(|t| Some(t.ti) == ti).map(|t| t.sel).collect();
                    println!("autotest: [複数の選択] {added} 個足して {} 個を選択", v.len());
                    doc.select_transitions(v);
                    at.memo.push(added as f64);
                    at.stage = 51;
                    at.start = Some(Instant::now());
                }
                51 if el > 0.8 => {
                    let (cut, y) = (at.memo[0], at.memo[2] as f32);
                    let out = at.out.with_file_name(format!("{}_multi.png", at.out.file_stem().unwrap_or_default().to_string_lossy()));
                    ctx.request_screenshot(move |img| save_png(&out, &img));
                    let d = dur(doc, &at.names[1]).unwrap_or(1.5);
                    at.play(long_drag(0.5, pos2(g.x_of(cut + d / 2.0) - 2.0, y), pos2(g.x_of(cut + 0.5), y), 0.0));
                    at.stage = 52;
                }
                52 if at.script_done(0.4) => {
                    let lens: Vec<f64> = doc.selected_transitions.iter().filter_map(|s| doc.transition_of(s)).map(|t| t.duration.as_f64()).collect();
                    println!("autotest: [複数の端をドラッグ] {lens:?} 秒 (期待 どれも 1 秒。短いクリップは入る長さ)");
                    // 元へ戻して、1 つだけの選択に
                    for _ in 0..=at.memo.pop().unwrap_or(0.0) as usize {
                        doc.undo();
                    }
                    doc.select_transition(sel(&at.names[1]));
                    println!("autotest: [元に戻す] {:?} 秒 (期待 1.5 秒)、トランジション {} 個", dur(doc, &at.names[1]), doc.transitions().len());
                    at.stage = 6;
                    at.start = Some(Instant::now());
                }
                6 if el > 0.8 => {
                    let k = |pressed| egui::Event::Key { key: egui::Key::Delete, physical_key: Some(egui::Key::Delete), pressed, repeat: false, modifiers: Modifiers::NONE };
                    let clips = doc.seq().tracks.iter().map(|t| t.clips.len()).sum::<usize>();
                    at.memo.push(clips as f64);
                    at.play(vec![(0.0, vec![k(true)], Modifiers::NONE), (0.05, vec![k(false)], Modifiers::NONE)]);
                    at.stage = 7;
                }
                7 if at.script_done(0.4) => {
                    let clip = at.names[1].clone();
                    let clips = doc.seq().tracks.iter().map(|t| t.clips.len()).sum::<usize>();
                    println!("autotest: [Delete] トランジション {:?} (期待 None)、クリップの数 {} → {clips} (変わらないこと)", dur(doc, &clip), at.memo[3]);
                    // 最後の 2 つのクリップ (後ろが空いている) の切れ目にトランジションを付け、2 つを選んでまとめて動かす
                    let t = doc.seq().tracks.iter().find(|t| t.id == at.names[0]).unwrap().clone();
                    let n = t.clips.len();
                    let (a, b) = (t.clips[n - 2].clone(), t.clips[n - 1].clone());
                    println!("autotest: 最後の切れ目 {:.3} 秒 ({} / {}) 接している {}", b.start.as_f64(), a.id, b.id, a.end() == b.start);
                    let _ = doc.add_transition(&b.id, false, true);
                    doc.view_start = b.start.as_f64() - 3.0;
                    at.names = vec![at.names[0].clone(), a.id.clone(), b.id.clone()];
                    at.memo = vec![a.start.as_f64(), b.start.as_f64()];
                    at.stage = 8;
                    at.start = Some(Instant::now());
                }
                8 if el > 0.8 => {
                    let t = doc.seq().tracks.iter().find(|t| t.id == at.names[0]).unwrap().clone();
                    let y = g.row_y(&t.id).unwrap_or(0.0) + 12.0;
                    let (a, b) = (at.memo[0], at.memo[1]);
                    let xa = g.x_of((b - 2.0).max(a + 0.2));
                    let xb = g.x_of(b + 1.5);
                    let mut v = click_at(0.0, pos2(xa, y), Modifiers::NONE);
                    v.extend(click_at(0.4, pos2(xb, y), Modifiers::COMMAND));
                    v.extend(long_drag(0.9, pos2(xa, y), pos2(g.x_of((b - 2.0).max(a + 0.2) + 1.0), y), 0.0));
                    at.play(v);
                    at.stage = 9;
                }
                9 if at.script_done(0.5) => {
                    let pos = |id: &str| doc.seq().find_clip(id).map(|(ti, ci)| doc.seq().tracks[ti].clips[ci].start.as_f64());
                    let (pa, pb) = (pos(&at.names[1]).unwrap_or(-1.0), pos(&at.names[2]).unwrap_or(-1.0));
                    println!(
                        "autotest: [2 つ選んでドラッグ] 選択 {:?}、{:.3} → {pa:.3} / {:.3} → {pb:.3} (期待 どちらも +1 秒)、間のトランジション {:?} (期待 残る)、知らせ {:?}",
                        doc.selected, at.memo[0], at.memo[1], dur(doc, &at.names[2]), self.message
                    );
                    // マーカーを 1 つ足し (秒の区切り)、Ctrl+クリックで選択に加えて、クリップを 1.3 秒ドラッグ → クリップも一緒なのでフレーム単位 (近くの端に吸い付く)
                    let tm = pb.ceil() + 1.0;
                    let r = doc.apply(lemonteavideo_core::command::Command::AddMarker { timeline_id: doc.seq_id.clone(), time: lemonteavideo_core::Rational::integer(tm as i64), name: "テスト".into(), comment: String::new() });
                    let mid = r.map(|o| o.created[0].clone()).unwrap_or_default();
                    at.names.push(mid);
                    at.memo = vec![pa, pb, tm];
                    at.stage = 10;
                    at.start = Some(Instant::now());
                }
                10 if el > 0.6 => {
                    let t = doc.seq().tracks.iter().find(|t| t.id == at.names[0]).unwrap().clone();
                    let y = g.row_y(&t.id).unwrap_or(0.0) + 12.0;
                    let (pa, pb, tm) = (at.memo[0], at.memo[1], at.memo[2]);
                    let xa = g.x_of((pb - 2.0).max(pa + 0.2));
                    let mut v = click_at(0.0, pos2(g.x_of(tm), g.ruler_y()), Modifiers::COMMAND);
                    v.extend(long_drag(0.5, pos2(xa, y), pos2(xa + (1.3 * g.px_per_sec) as f32, y), 0.0));
                    at.play(v);
                    at.stage = 11;
                }
                11 if at.script_done(0.5) => {
                    let pos = |id: &str| doc.seq().find_clip(id).map(|(ti, ci)| doc.seq().tracks[ti].clips[ci].start.as_f64()).unwrap_or(-1.0);
                    let mt = |doc: &Doc, id: &str| doc.seq().markers.iter().find(|m| m.id == id).map(|m| m.time.as_f64()).unwrap_or(-1.0);
                    let (pa, pb, tm) = (at.memo[0], at.memo[1], at.memo[2]);
                    println!(
                        "autotest: [クリップ 2 つ + マーカーを 1.3 秒ドラッグ] 選択 {:?} {:?}、クリップ +{:.3} / +{:.3}、マーカー +{:.3} (期待 どれも同じで約 +1.3。近くの端に吸い付けばそこまで)",
                        doc.selected,
                        doc.selected_markers,
                        pos(&at.names[1]) - pa,
                        pos(&at.names[2]) - pb,
                        mt(doc, &at.names[3]) - tm
                    );
                    // 今度はマーカーを掴んで 2.4 秒
                    let m = mt(doc, &at.names[3]);
                    at.memo = vec![pos(&at.names[1]), pos(&at.names[2]), m];
                    let x = g.x_of(m);
                    at.play(long_drag(0.0, pos2(x, g.ruler_y()), pos2(x + (2.4 * g.px_per_sec) as f32, g.ruler_y()), 0.0));
                    at.stage = 12;
                }
                12 if at.script_done(0.5) => {
                    let pos = |id: &str| doc.seq().find_clip(id).map(|(ti, ci)| doc.seq().tracks[ti].clips[ci].start.as_f64()).unwrap_or(-1.0);
                    let m = doc.seq().markers.iter().find(|m| m.id == at.names[3]).map(|m| m.time.as_f64()).unwrap_or(-1.0);
                    println!(
                        "autotest: [マーカーを掴んで 2.4 秒ドラッグ] クリップ +{:.3} / +{:.3}、マーカー +{:.3} (期待 どれも同じで約 +2.4)、選択 {:?} {:?}",
                        pos(&at.names[1]) - at.memo[0],
                        pos(&at.names[2]) - at.memo[1],
                        m - at.memo[2],
                        doc.selected,
                        doc.selected_markers
                    );
                    let m = doc.seq().markers.iter().find(|m| m.id == at.names[3]).map(|m| m.time.as_f64()).unwrap_or(0.0);
                    doc.view_start = m - 3.0;
                    // 何もない所からの範囲選択のために、2 本目の映像トラックがなければ足す
                    if doc.seq().tracks.iter().filter(|t| t.kind == lemonteavideo_core::TrackKind::Video).count() < 2 {
                        let _ = doc.apply(lemonteavideo_core::command::Command::AddTrack { timeline_id: doc.seq_id.clone(), kind: lemonteavideo_core::TrackKind::Video, name: "V2".into() });
                    }
                    at.stage = 15;
                    at.start = Some(Instant::now());
                }
                15 if el > 0.6 => {
                    // 範囲選択: 何もない所 (V2) から目盛りまで、マーカーの左右を囲む → マーカーだけ選ばれる (V2 は空)。
                    // 次に目盛りまで届かない枠 → マーカーは選ばれない
                    let m = doc.seq().markers.iter().find(|m| m.id == at.names[3]).map(|m| m.time.as_f64()).unwrap_or(0.0);
                    let v2 = doc.seq().tracks.iter().find(|t| t.kind == lemonteavideo_core::TrackKind::Video && t.id != at.names[0]).map(|t| t.id.clone());
                    let y2 = v2.and_then(|id| g.row_y(&id)).unwrap_or(0.0);
                    let (xa, xb) = (g.x_of(m - 0.5), g.x_of(m + 0.5));
                    let mut v = long_drag(0.0, pos2(xa, y2), pos2(xb, g.ruler_y()), 0.0);
                    v.push((0.8, vec![], Modifiers::NONE));
                    at.play(v);
                    at.stage = 13;
                }
                13 if at.script_done(0.3) => {
                    println!("autotest: [範囲選択を目盛りまで] クリップ {:?} マーカー {:?} (期待 クリップなし・マーカー 1 つ)", doc.selected, doc.selected_markers);
                    let m = doc.seq().markers.iter().find(|m| m.id == at.names[3]).map(|m| m.time.as_f64()).unwrap_or(0.0);
                    let v2 = doc.seq().tracks.iter().find(|t| t.kind == lemonteavideo_core::TrackKind::Video && t.id != at.names[0]).map(|t| t.id.clone());
                    let y2 = v2.and_then(|id| g.row_y(&id)).unwrap_or(0.0);
                    let y1 = g.row_y(&at.names[0]).unwrap_or(0.0);
                    at.play(long_drag(0.0, pos2(g.x_of(m - 0.5), y2), pos2(g.x_of(m + 0.5), y1), 0.0));
                    at.stage = 14;
                }
                14 if at.script_done(0.3) => {
                    println!("autotest: [範囲選択をトラックだけ] クリップ {:?} マーカー {:?} (期待 マーカーなし)", doc.selected, doc.selected_markers);
                    at.done.store(true, std::sync::atomic::Ordering::Release);
                }
                _ => {}
            }
            if at.done.load(std::sync::atomic::Ordering::Acquire) {
                self.allow_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(50));
            return;
        }
        if at.paste {
            let n0 = egui::Modifiers::NONE;
            let show = |doc: &Doc| {
                for id in &doc.selected {
                    if let Some((ti, ci)) = doc.seq().find_clip(id) {
                        let t = &doc.seq().tracks[ti];
                        let c = &t.clips[ci];
                        println!("autotest:   {} {} {:.2}〜{:.2} link={:?}", t.name, c.id, c.start.as_f64(), c.end().as_f64(), c.link);
                    }
                }
            };
            let finish = |at: &mut AutoTest, this: &mut bool| {
                at.done.store(true, std::sync::atomic::Ordering::Release);
                *this = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            };
            match at.stage {
                0 => {
                    doc.set_playing(false);
                    let first = doc.seq().tracks.iter().find(|t| t.kind == lemonteavideo_core::TrackKind::Video && !t.clips.is_empty()).map(|t| t.clips[0].id.clone());
                    let Some(first) = first else {
                        println!("autotest: [コピー] 映像のクリップがありません");
                        finish(at, &mut self.allow_close);
                        return;
                    };
                    doc.select_clip(&first, false);
                    self.media.active = false;
                    println!("autotest: [コピー] 選択 ({})", doc.seq().name);
                    show(doc);
                    at.play(vec![(0.2, vec![egui::Event::Copy], n0)]);
                    at.stage = 1;
                }
                1 if at.script_done(0.3) => {
                    println!("autotest: [コピー] {} (クリップボード {} 個)", self.message, doc.clipboard.len());
                    let cur = doc.seq_id.clone();
                    let other = doc.editor.project.sequences.iter().find(|s| s.kind == lemonteavideo_core::SequenceKind::Timeline && s.id != cur).map(|s| s.id.clone());
                    match other {
                        Some(id) => doc.switch_seq(&id),
                        None => println!("autotest: [貼り付け] 別のタイムラインがないので同じタイムラインへ"),
                    }
                    doc.seek(1.0);
                    println!("autotest: [貼り付け] 先: {} (トラック {} 本)", doc.seq().name, doc.seq().tracks.len());
                    at.play(vec![(0.5, vec![egui::Event::Paste("x".into())], n0)]);
                    at.stage = 2;
                }
                2 if at.script_done(0.5) => {
                    println!("autotest: [貼り付け] {} (トラック {} 本)", self.message, doc.seq().tracks.len());
                    show(doc);
                    let out = at.out.clone();
                    ctx.request_screenshot(move |img| save_png(&out, &img));
                    at.stage = 3;
                    at.start = Some(Instant::now());
                }
                3 if el > 1.0 => {
                    doc.undo();
                    println!("autotest: [貼り付け] 元に戻した (トラック {} 本)", doc.seq().tracks.len());
                    // 素材パネルで素材を選んで Delete
                    let m = doc.editor.project.media.first().map(|m| m.id.clone());
                    self.media.select(m.clone());
                    self.media.active = true;
                    println!("autotest: [素材の Delete] {:?}", m);
                    let k = |pressed| egui::Event::Key { key: egui::Key::Delete, physical_key: Some(egui::Key::Delete), pressed, repeat: false, modifiers: n0 };
                    at.memo = vec![doc.editor.project.media.len() as f64];
                    at.play(vec![(0.2, vec![k(true)], n0), (0.3, vec![k(false)], n0)]);
                    at.stage = 4;
                }
                4 if at.script_done(0.5) => {
                    let n = doc.editor.project.media.len();
                    println!("autotest: [素材の Delete] {} (素材 {} → {} 個)", self.message, at.memo[0], n);
                    if (n as f64) < at.memo[0] {
                        doc.undo();
                    }
                    finish(at, &mut self.allow_close);
                }
                _ => {}
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(16));
            return;
        }
        if at.link_click {
            use egui::{Modifiers, pos2};
            let g = self.timeline.geom.clone().unwrap_or_default();
            let close = |at: &mut AutoTest, this: &mut bool| {
                at.done.store(true, std::sync::atomic::Ordering::Release);
                *this = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            };
            // 置いたクリップ (リンクした組): (トラック, クリップ)
            let placed = |doc: &Doc, names: &[String]| -> Vec<(String, lemonteavideo_core::Clip, lemonteavideo_core::TrackKind)> {
                let s = doc.seq();
                names.iter().filter_map(|id| s.find_clip(id).map(|(ti, ci)| (s.tracks[ti].id.clone(), s.tracks[ti].clips[ci].clone(), s.tracks[ti].kind))).collect()
            };
            let report = |doc: &Doc, label: &str| {
                let shown = doc.inspector_clip();
                let kind = shown.as_ref().and_then(|id| doc.seq().find_clip(id).map(|(ti, _)| doc.seq().tracks[ti].name.clone()));
                println!("autotest: [{label}] 選択 {} 個 {:?} / インスペクター {:?} ({})", doc.selected.len(), doc.selected, shown, kind.unwrap_or_default());
            };
            match at.stage {
                0 => {
                    doc.set_playing(false);
                    doc.linked = true;
                    doc.selected.clear();
                    // 見えている所にリンクした組があればそれを使う (なければ素材を最後に置く)
                    let pair = doc.seq().tracks.iter().filter(|t| t.kind == lemonteavideo_core::TrackKind::Audio).flat_map(|t| t.clips.iter()).find(|c| c.link.is_some() && doc.linked_with(&c.id).len() >= 2).map(|c| c.id.clone());
                    if let Some(a) = pair {
                        at.names = doc.linked_with(&a);
                        println!("autotest: [リンクのクリック] リンクした組 {:?}", at.names);
                        doc.seek(doc.seq().find_clip(&a).map(|(ti, ci)| doc.seq().tracks[ti].clips[ci].start.as_f64()).unwrap_or(0.0));
                        at.stage = 1;
                        at.start = Some(Instant::now());
                        ctx.request_repaint();
                        return;
                    }
                    let p = &doc.editor.project;
                    let m = p.media.iter().find(|m| m.info.as_ref().is_some_and(|i| i.video.as_ref().is_some_and(|v| !v.still) && i.audio.len() == 1)).map(|m| m.id.clone());
                    let Some(m) = m else {
                        println!("autotest: [リンクのクリック] 映像と音声のある素材がありません");
                        return close(at, &mut self.allow_close);
                    };
                    let end = doc.seq().tracks.iter().flat_map(|t| t.clips.iter()).map(|c| c.end()).max().unwrap_or(lemonteavideo_core::Rational::ZERO);
                    let before: Vec<String> = doc.seq().tracks.iter().flat_map(|t| t.clips.iter()).map(|c| c.id.clone()).collect();
                    let r = doc.place_at(lemonteavideo_core::ClipSource::Media { media_id: m, stream_index: None }, doc.snap(end.as_f64() + 1.0), None);
                    at.names = doc.seq().tracks.iter().flat_map(|t| t.clips.iter()).filter(|c| !before.contains(&c.id)).map(|c| c.id.clone()).collect();
                    println!("autotest: [リンクのクリック] 素材を置く {r:?} → {:?}", at.names);
                    let t = doc.snap(end.as_f64() + 1.0).as_f64();
                    doc.seek(t);
                    doc.view_start = t - 1.0;
                    at.stage = 1;
                    at.start = Some(Instant::now());
                }
                1 if el > 1.0 => {
                    let Some((tid, c, _)) = placed(doc, &at.names).into_iter().find(|p| p.2 == lemonteavideo_core::TrackKind::Audio) else {
                        println!("autotest: [リンクのクリック] 音声のクリップがありません");
                        return close(at, &mut self.allow_close);
                    };
                    let y = g.row_y(&tid).unwrap_or(0.0);
                    let mut v = click_at(0.0, pos2(g.x_of((c.start.as_f64() + c.end().as_f64()) / 2.0), y), Modifiers::NONE);
                    v.push((0.3, vec![], Modifiers::NONE));
                    at.play(v);
                    at.stage = 2;
                }
                2 if at.script_done(0.6) => {
                    report(doc, "音声をクリック");
                    let out = at.out.with_file_name(format!("{}_audio.png", at.out.file_stem().unwrap_or_default().to_string_lossy()));
                    ctx.request_screenshot(move |img| save_png(&out, &img));
                    at.stage = 3;
                    at.start = Some(Instant::now());
                }
                3 if el > 0.5 => {
                    let Some((tid, c, _)) = placed(doc, &at.names).into_iter().find(|p| p.2 == lemonteavideo_core::TrackKind::Video) else {
                        return close(at, &mut self.allow_close);
                    };
                    let y = g.row_y(&tid).unwrap_or(0.0);
                    let mut v = click_at(0.0, pos2(g.x_of((c.start.as_f64() + c.end().as_f64()) / 2.0), y), Modifiers::NONE);
                    v.push((0.3, vec![], Modifiers::NONE));
                    at.play(v);
                    at.stage = 4;
                }
                4 if at.script_done(0.6) => {
                    report(doc, "映像をクリック");
                    let out = at.out.clone();
                    let done = at.done.clone();
                    ctx.request_screenshot(move |img| {
                        save_png(&out, &img);
                        done.store(true, std::sync::atomic::Ordering::Release);
                    });
                    at.stage = 5;
                }
                _ => {}
            }
            if at.done.load(std::sync::atomic::Ordering::Acquire) {
                self.allow_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(16));
            return;
        }
        if at.media_drag {
            use lemonteavideo_core::TrackKind;
            let g = self.timeline.geom.clone().unwrap_or_default();
            let counts = |doc: &Doc| (doc.seq().tracks.len(), doc.seq().tracks.iter().map(|t| t.clips.len()).sum::<usize>());
            let shot = |at: &AutoTest, name: &str| {
                let out = at.out.with_file_name(format!("{}_{name}.png", at.out.file_stem().unwrap_or_default().to_string_lossy()));
                ctx.request_screenshot(move |img| save_png(&out, &img));
            };
            // 置いたクリップ: (トラック 始まり〜終わり 名前) を始まり → トラックの順に
            let placed = |doc: &Doc| {
                let s = doc.seq();
                let mut v: Vec<(f64, String)> = doc
                    .selected
                    .iter()
                    .filter_map(|c| s.find_clip(c))
                    .map(|(ti, ci)| {
                        let c = &s.tracks[ti].clips[ci];
                        (c.start.as_f64(), format!("{} {:.2}〜{:.2} {}", s.tracks[ti].name, c.start.as_f64(), c.end().as_f64(), crate::state::clip_label(&doc.editor.project, &c.source)))
                    })
                    .collect();
                v.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
                v.into_iter().map(|x| x.1).collect::<Vec<_>>().join(" / ")
            };
            let row = |ui: &media_ui::MediaUi, id: &str| ui.last_rects.iter().find(|r| r.0 == id).map(|r| r.1.center());
            // 落とす所: 一番下の映像トラックの、見えている範囲の左から 1/4
            let dst = |doc: &Doc| {
                let t = doc.seq().tracks.iter().find(|t| t.kind == TrackKind::Video)?;
                let y = g.row_y(&t.id)?;
                let r = g.rect?;
                Some(egui::pos2(g.area_left + (r.right() - g.area_left) * 0.25, y))
            };
            let finish = |at: &mut AutoTest| {
                at.done.store(true, std::sync::atomic::Ordering::Release);
                at.stage = 99;
            };
            match at.stage {
                0 => {
                    doc.set_playing(false);
                    doc.seek(0.0);
                    doc.selected.clear();
                    self.layout.pending_focus = Some(layout::Panel::Project);
                    at.stage = 1;
                    at.start = Some(Instant::now());
                }
                1 if el > 1.0 => {
                    // 一覧に見えている素材を 3 つ (一覧の並び順)
                    let p = &doc.editor.project;
                    let ids: Vec<String> = self.media.last_rects.iter().filter(|r| p.media(&r.0).is_some()).map(|r| r.0.clone()).take(3).collect();
                    let (Some(b), Some(d), 3) = (ids.get(1).and_then(|b| row(&self.media, b)), dst(doc), ids.len()) else {
                        println!("autotest: [素材のドラッグ] 素材が 3 つ見えないか、映像トラックがありません");
                        finish(at);
                        return;
                    };
                    println!("autotest: [素材のドラッグ] 一覧の順: {}", ids.iter().map(|id| crate::state::media_name(p, id)).collect::<Vec<_>>().join(" → "));
                    // A を選んだまま、B をドラッグ
                    self.media.select(Some(ids[0].clone()));
                    at.names = ids;
                    let mut v = long_drag(0.3, b, d, 0.0);
                    let rel = v.pop().unwrap();
                    let c = counts(doc);
                    at.memo = vec![rel.0 + 0.6, c.0 as f64, c.1 as f64];
                    v.push((rel.0 + 1.2, rel.1, rel.2));
                    at.play(v);
                    at.stage = 2;
                }
                2 if at.script.len() == 1 && at.script_t0.is_some_and(|t| t.elapsed().as_secs_f64() > at.memo[0]) => {
                    let sel = self.media.selected().to_vec();
                    println!("autotest: [素材のドラッグ] 1 つ: A を選んで B をドラッグ中の選択 {:?} ({})", sel, if sel == [at.names[1].clone()] { "B に移った OK" } else { "NG" });
                    shot(at, "single_drag");
                    at.stage = 3;
                }
                3 if at.script_done(0.5) => {
                    println!("autotest: [素材のドラッグ] 1 つ: 置いた所 [{}] ({})", placed(doc), self.message);
                    doc.undo();
                    let c = counts(doc);
                    println!("autotest: [素材のドラッグ] 1 つ: 元に戻した {}", if (c.0 as f64, c.1 as f64) == (at.memo[1], at.memo[2]) { "OK" } else { "NG" });
                    // 3 つを C・A・B の順に選んで、B をドラッグ
                    let n = &at.names;
                    let sel = vec![n[2].clone(), n[0].clone(), n[1].clone()];
                    self.media.select_many(sel);
                    let (Some(b), Some(d)) = (row(&self.media, &n[1]), dst(doc)) else {
                        finish(at);
                        return;
                    };
                    let mut v = long_drag(0.3, b, d, 0.0);
                    let rel = v.pop().unwrap();
                    at.memo[0] = rel.0 + 0.6;
                    v.push((rel.0 + 1.2, rel.1, rel.2));
                    at.play(v);
                    at.stage = 4;
                }
                4 if at.script.len() == 1 && at.script_t0.is_some_and(|t| t.elapsed().as_secs_f64() > at.memo[0]) => {
                    let sel = self.media.selected().to_vec();
                    println!("autotest: [素材のドラッグ] 3 つ: ドラッグ中の選択 {:?} ({})", sel, if sel.len() == 3 { "そのまま OK" } else { "NG" });
                    shot(at, "multi_drag");
                    at.stage = 5;
                }
                5 if at.script_done(0.5) => {
                    println!("autotest: [素材のドラッグ] 3 つ: 置いた所 [{}] ({})", placed(doc), self.message);
                    at.stage = 6;
                    at.start = Some(Instant::now());
                }
                6 if el > 0.5 => {
                    shot(at, "multi_placed");
                    at.stage = 7;
                    at.start = Some(Instant::now());
                }
                7 if el > 0.5 => {
                    doc.undo();
                    let c = counts(doc);
                    println!("autotest: [素材のドラッグ] 3 つ: 1 回の元に戻すで {}", if (c.0 as f64, c.1 as f64) == (at.memo[1], at.memo[2]) { "全部消えた OK" } else { "残った NG" });
                    let out = at.out.clone();
                    ctx.request_screenshot(move |img| save_png(&out, &img));
                    at.stage = 8;
                    at.start = Some(Instant::now());
                }
                8 if el > 0.5 => finish(at),
                _ => {}
            }
            if at.done.load(std::sync::atomic::Ordering::Acquire) {
                self.allow_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(16));
            return;
        }
        if at.file_drop {
            use egui::pos2;
            use lemonteavideo_core::TrackKind;
            let g = self.timeline.geom.clone().unwrap_or_default();
            const CASES: [&str; 2] = ["head", "header"];
            let counts = |doc: &Doc| (doc.seq().tracks.iter().map(|t| t.clips.len()).sum::<usize>(), doc.editor.project.media.len());
            // 置いたもの: 選ばれたクリップの (トラックの名前, 頭の時刻) を並べた文字列
            let placed = |doc: &Doc| {
                let s = doc.seq();
                let mut v: Vec<String> = doc.selected.iter().filter_map(|c| s.find_clip(c)).map(|(ti, ci)| format!("{} {:.4}", s.tracks[ti].name, s.tracks[ti].clips[ci].start.as_f64())).collect();
                v.sort();
                v.join(" / ")
            };
            let rect_str = |r: Option<egui::Rect>| r.map(|r| format!("({:.1}, {:.1})-({:.1}, {:.1})", r.min.x, r.min.y, r.max.x, r.max.y)).unwrap_or_else(|| "なし".into());
            let shot = |at: &AutoTest, name: &str| {
                let out = at.out.with_file_name(format!("{}_{name}.png", at.out.file_stem().unwrap_or_default().to_string_lossy()));
                ctx.request_screenshot(move |img| save_png(&out, &img));
            };
            // 置いて増えたもの (読み込んだ素材・クリップ) を元に戻す
            let restore = |doc: &mut Doc, before: (usize, usize)| {
                for _ in 0..4 {
                    let now = counts(doc);
                    if now.0 <= before.0 && now.1 <= before.1 {
                        break;
                    }
                    doc.undo();
                }
                counts(doc) == before
            };
            let k = (at.stage.saturating_sub(1) / 10) as usize;
            let step = at.stage.saturating_sub(1) % 10;
            let dst = |names: &[String]| {
                let y = g.row_y(&names[2]).unwrap_or(0.0);
                if CASES[k.min(1)] == "head" { pos2(g.area_left + 6.0, y) } else { pos2(g.rect.map_or(0.0, |r| r.left()) + 4.0, y) }
            };
            match (at.stage, step) {
                (0, _) => {
                    doc.set_playing(false);
                    doc.seek(8.0);
                    doc.selected.clear();
                    doc.view_start = 0.0;
                    self.layout.pending_focus = Some(layout::Panel::Project);
                    let p = &doc.editor.project;
                    let m = p.media.iter().find(|m| m.info.as_ref().is_some_and(|i| i.video.as_ref().is_some_and(|v| !v.still)));
                    let t = doc.seq().tracks.iter().rev().find(|t| t.kind == TrackKind::Video);
                    let (Some(m), Some(t)) = (m, t) else {
                        println!("autotest: [ファイル] 映像の素材か映像トラックがありません");
                        at.done.store(true, std::sync::atomic::Ordering::Release);
                        return;
                    };
                    at.names = vec![m.id.clone(), m.path.clone(), t.id.clone()];
                    println!("autotest: [ファイル] 素材 {} ({})、トラック {}、再生位置 8 秒", m.id, m.path, t.name);
                    at.stage = 1;
                    at.start = Some(Instant::now());
                }
                (_, 0) if el > 1.0 => {
                    // 素材パネルからドラッグして、離す前に止めて撮る
                    let Some(a) = self.media.last_rects.iter().find(|r| r.0 == at.names[0]).map(|r| r.1.center()) else {
                        println!("autotest: [ファイル] 素材パネルに {} が見えません", at.names[0]);
                        at.done.store(true, std::sync::atomic::Ordering::Release);
                        return;
                    };
                    let b = dst(&at.names);
                    let mut v = long_drag(0.0, a, b, 0.0);
                    let rel = v.pop().unwrap();
                    let t = rel.0 + 0.6;
                    v.push((rel.0 + 1.2, rel.1, rel.2));
                    at.play(v);
                    let c = counts(doc);
                    at.memo = vec![t, c.0 as f64, c.1 as f64];
                    println!("autotest: [ファイル] {}: 素材パネル {a:?} → {b:?}", CASES[k]);
                    at.stage += 1;
                }
                (_, 1) if at.script.len() == 1 && at.script_t0.is_some_and(|t| t.elapsed().as_secs_f64() > at.memo[0]) => {
                    at.names.truncate(3);
                    at.names.push(rect_str(self.timeline.ghost_rect));
                    shot(at, &format!("media_{}", CASES[k]));
                    at.stage += 1;
                }
                (_, 2) if at.script_done(0.5) => {
                    at.names.push(placed(doc));
                    let back = restore(doc, (at.memo[1] as usize, at.memo[2] as usize));
                    println!("autotest: [ファイル] {}: 素材パネル 枠 {} → 置いた所 [{}] (元に戻した {back})", CASES[k], at.names[3], at.names[4]);
                    at.stage += 1;
                    at.start = Some(Instant::now());
                }
                (_, 3) if el > 0.5 => {
                    // 同じ素材のファイルを OS からドラッグしている状態にする
                    let b = dst(&at.names);
                    at.file_pos = Some(b);
                    at.file_inject = Some((vec![PathBuf::from(&at.names[1])], false));
                    let c = counts(doc);
                    at.memo = vec![0.0, c.0 as f64, c.1 as f64];
                    at.stage += 1;
                    at.start = Some(Instant::now());
                }
                (_, 4) if el > 1.0 => {
                    at.names.push(rect_str(self.timeline.ghost_rect));
                    shot(at, &format!("file_{}", CASES[k]));
                    at.stage += 1;
                    at.start = Some(Instant::now());
                }
                (_, 5) if el > 0.3 => {
                    // 落とす
                    if let Some(f) = at.file_inject.as_mut() {
                        f.1 = true;
                    }
                    at.stage += 1;
                    at.start = Some(Instant::now());
                }
                (_, 6) if el > 0.8 => {
                    let got = placed(doc);
                    let back = restore(doc, (at.memo[1] as usize, at.memo[2] as usize));
                    at.file_pos = None;
                    at.file_inject = None;
                    let (mg, mp, fg) = (at.names[3].clone(), at.names[4].clone(), at.names[5].clone());
                    println!("autotest: [ファイル] {}: ファイル 枠 {fg} → 置いた所 [{got}] (元に戻した {back}、{})", CASES[k], self.message);
                    println!(
                        "autotest: [ファイル] {}: 枠 {}、置いた所 {}",
                        CASES[k],
                        if mg == fg && mg != "なし" { "同じ OK" } else { "違う NG" },
                        if mp == got && !got.is_empty() { "同じ OK" } else { "違う NG" }
                    );
                    if k + 1 < CASES.len() {
                        at.stage = 1 + (k as u32 + 1) * 10;
                        at.start = Some(Instant::now());
                    } else {
                        at.done.store(true, std::sync::atomic::Ordering::Release);
                        at.stage = 99;
                    }
                }
                _ => {}
            }
            if at.done.load(std::sync::atomic::Ordering::Acquire) {
                self.allow_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(16));
            return;
        }
        if at.deint_drop {
            use lemonteavideo_core::{ClipSource, TrackKind};
            let g = self.timeline.geom.clone().unwrap_or_default();
            let src = self.fx.rows.iter().find(|r| r.0 == fx_ui::Fx::Deinterlace).map(|r| r.1.center());
            let shot = |at: &AutoTest, name: &str| {
                let out = at.out.with_file_name(format!("{}_{name}.png", at.out.file_stem().unwrap_or_default().to_string_lossy()));
                ctx.request_screenshot(move |img| save_png(&out, &img));
            };
            // 映像のトラックで、見えていて、再生位置を含むクリップ (0: 文字、1: グループ、2: 動画の素材)
            let find = |doc: &Doc, kind: u8| {
                let t0 = doc.position();
                // 動画の素材は下のトラック (V1) から探す (上のトラックは縦にスクロールして隠れていることがある)
                let mut tracks: Vec<_> = doc.seq().tracks.iter().filter(|t| t.kind == TrackKind::Video && g.row_y(&t.id).is_some()).collect();
                if kind != 2 {
                    tracks.reverse();
                }
                tracks.into_iter().find_map(|t| {
                    let c = t.clips.iter().find(|c| {
                        c.start.as_f64() <= t0 + 0.2
                            && t0 + 0.2 < c.end().as_f64()
                            && match kind {
                                0 => matches!(c.source, ClipSource::Text { .. }),
                                1 => matches!(c.source, ClipSource::Sequence { .. }),
                                _ => fx_ui::deinterlace_media(&doc.editor.project, c).is_ok(),
                            }
                    })?;
                    Some((t.id.clone(), c.id.clone()))
                })
            };
            // 押して運び、離さずに止める台本 (止めたまま撮ってから離す)
            let hold = |a: egui::Pos2, b: egui::Pos2| {
                let m = egui::Modifiers::NONE;
                let mut v = vec![(0.0, vec![ev_move(a)], m), (0.05, vec![ev_button(a, true, m)], m)];
                for k in 1..=10 {
                    v.push((0.05 + k as f64 * 0.04, vec![ev_move(a + (b - a) * (k as f32 / 10.0))], m));
                }
                v
            };
            match at.stage {
                0 => {
                    doc.set_playing(false);
                    doc.seek(2.0);
                    let r = doc.add_text();
                    doc.focus_text = false;
                    self.layout.pending_focus = Some(layout::Panel::Effects);
                    self.fx.search = "インターレース".into();
                    println!("autotest: [解除のドロップ] 文字のクリップを足す {r:?}");
                    at.stage = 1;
                    at.start = Some(Instant::now());
                }
                1 if el > 1.5 => match (find(doc, 0), src) {
                    (Some((tid, cid)), Some(a)) => {
                        let dst = egui::pos2(g.x_of(doc.position() + 0.2), g.row_y(&tid).unwrap_or(0.0));
                        println!("autotest: [解除のドロップ] 文字のクリップ {cid} へ {a:?} → {dst:?}");
                        at.play(hold(a, dst));
                        at.memo = vec![dst.x as f64, dst.y as f64];
                        at.stage = 2;
                    }
                    (c, a) => {
                        println!("autotest: [解除のドロップ] 文字のクリップ {c:?} か一覧の「インターレース解除」 {a:?} が見えません");
                        at.done.store(true, std::sync::atomic::Ordering::Release);
                    }
                },
                2 if at.script_done(0.5) => {
                    shot(at, "deint_refuse");
                    let p = egui::pos2(at.memo[0] as f32, at.memo[1] as f32);
                    at.play(vec![(0.3, vec![ev_button(p, false, egui::Modifiers::NONE)], egui::Modifiers::NONE)]);
                    at.stage = 3;
                }
                3 if at.script_done(0.5) => {
                    println!("autotest: [解除のドロップ] 文字のクリップで離した → 画面 {} (期待 なし)、{}", if self.source.open.is_some() { "あり" } else { "なし" }, self.message);
                    // グループのクリップへも離してみる (使えない)
                    match (find(doc, 1), src) {
                        (Some((tid, cid)), Some(a)) => {
                            let dst = egui::pos2(g.x_of(doc.position() + 0.2), g.row_y(&tid).unwrap_or(0.0));
                            println!("autotest: [解除のドロップ] グループのクリップ {cid} へ {a:?} → {dst:?}");
                            at.play(long_drag(0.0, a, dst, 0.0));
                        }
                        (c, _) => println!("autotest: [解除のドロップ] グループのクリップ {c:?} がありません"),
                    }
                    at.stage = 10;
                }
                10 if at.script_done(0.5) => {
                    println!("autotest: [解除のドロップ] グループのクリップで離した → 画面 {} (期待 なし)、{}", if self.source.open.is_some() { "あり" } else { "なし" }, self.message);
                    // 動画の素材のクリップがなければ、ほかのタイムライン (マルチカメラの元など) に移る
                    if find(doc, 2).is_none() {
                        if let Some(id) = doc.editor.project.sequences.iter().find(|s| s.tracks.iter().any(|t| t.kind == TrackKind::Video && t.clips.iter().any(|c| fx_ui::deinterlace_media(&doc.editor.project, c).is_ok()))).map(|s| s.id.clone()) {
                            doc.switch_seq(&id);
                            doc.seek(2.0);
                            println!("autotest: [解除のドロップ] タイムライン {id} に移る");
                        }
                    }
                    at.stage = 11;
                    at.start = Some(Instant::now());
                }
                11 if el > 1.5 => {
                    match (find(doc, 2), src) {
                        (Some((tid, cid)), Some(a)) => {
                            let dst = egui::pos2(g.x_of(doc.position() + 0.2), g.row_y(&tid).unwrap_or(0.0));
                            println!("autotest: [解除のドロップ] 映像のクリップ {cid} へ {a:?} → {dst:?}");
                            at.play(hold(a, dst));
                            at.memo = vec![dst.x as f64, dst.y as f64];
                            at.stage = 4;
                        }
                        (c, a) => {
                            println!("autotest: [解除のドロップ] 映像のクリップ {c:?} か一覧 {a:?} が見えません");
                            at.done.store(true, std::sync::atomic::Ordering::Release);
                        }
                    }
                }
                4 if at.script_done(0.5) => {
                    shot(at, "deint_hover");
                    let p = egui::pos2(at.memo[0] as f32, at.memo[1] as f32);
                    at.play(vec![(0.3, vec![ev_button(p, false, egui::Modifiers::NONE)], egui::Modifiers::NONE)]);
                    at.stage = 5;
                }
                5 if at.script_done(0.5) => {
                    println!("autotest: [解除のドロップ] 映像のクリップで離した → 画面 {:?}、エフェクト {:?}", self.source.open.as_ref().map(|r| r.media_id.clone()), doc.selected.first().and_then(|id| doc.seq().find_clip(id)).map(|(ti, ci)| doc.seq().tracks[ti].clips[ci].effects.len()));
                    at.stage = 6;
                    at.start = Some(Instant::now());
                }
                6 if el > 4.0 || self.source.open.as_ref().is_some_and(|r| r.detected() && r.tracks_ready() && el > 2.0) => {
                    let out = at.out.with_file_name(format!("{}_deint_dialog.png", at.out.file_stem().unwrap_or_default().to_string_lossy()));
                    dialog_win::request_shot(out);
                    shot(at, "deint_opened");
                    at.stage = 7;
                    at.start = Some(Instant::now());
                }
                7 if el > 2.0 => {
                    at.done.store(true, std::sync::atomic::Ordering::Release);
                }
                _ => {}
            }
            if at.done.load(std::sync::atomic::Ordering::Acquire) {
                self.allow_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(16));
            return;
        }
        if at.fx_drop {
            use egui::pos2;
            use lemonteavideo_core::{TrackKind, TransitionKind};
            let g = self.timeline.geom.clone().unwrap_or_default();
            let s = doc.seq().clone();
            // 一番上の映像トラックで、前後とも 2 秒以上あってトランジションのない最初の切れ目 (トラック, 後ろのクリップ, 切れ目の時刻)
            // 最初のフレームで決めて覚えておく (置いたあとは別の切れ目が当てはまるので、探し直さない)
            if at.names.len() < 2 {
                let cut = s.tracks.iter().rev().filter(|t| t.kind == TrackKind::Video).find_map(|t| {
                    let w = t.clips.windows(2).find(|w| w[0].end() == w[1].start && w[1].transition_in.is_none() && w[0].duration.as_f64() >= 2.0 && w[1].duration.as_f64() >= 2.0)?;
                    Some((t.id.clone(), w[1].id.clone(), w[1].start.as_f64()))
                });
                if let Some((tid, clip, t_cut)) = cut {
                    at.names = vec![tid, clip];
                    at.memo = vec![t_cut, 0.0];
                }
            }
            let Some((tid, clip, t_cut)) = (at.names.len() >= 2).then(|| (at.names[0].clone(), at.names[1].clone(), at.memo[0])) else {
                println!("autotest: [ドロップ] 切れ目のある映像トラックがありません");
                at.done.store(true, std::sync::atomic::Ordering::Release);
                self.allow_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                return;
            };
            let sel = state::TrSel { clip: clip.clone(), audio: false, head: true };
            let src = |fx: fx_ui::Fx| self.fx.rows.iter().find(|r| r.0 == fx).map(|r| r.1.center());
            // タイムラインを別窓に出しているとき (`--layout-float Timeline`): タイムラインの位置をメインの窓の座標に直す。
            // 台本の入力はメインの窓に入るので、押した窓がマウスをつかんだまま別窓の上で離すのと同じになる
            let tl_float = self.layout.floats.iter().any(|f| f.panel == layout::Panel::Timeline);
            // エフェクトの一覧を別窓に出しているとき (`--layout-float エフェクト`): 台本の入力はメインの窓にしか入らないので、
            // OS のマウスを本当に動かして、別窓から運ぶ (本物のマウスを使う。押した窓がマウスをつかむのも本物と同じ)
            let fx_float = self.layout.floats.iter().any(|f| f.panel == layout::Panel::Effects);
            let tl_view = if tl_float { float_viewport(layout::Panel::Timeline) } else { egui::ViewportId::ROOT };
            let screen = |v: egui::ViewportId, p: egui::Pos2| ctx.input_for(v, |i| i.viewport().inner_rect.map(|r| (r.min + p.to_vec2()) * i.pixels_per_point)).unwrap_or_default();
            let drag = |at: &mut AutoTest, a: egui::Pos2, dst: egui::Pos2| {
                if fx_float {
                    let (a, b) = (screen(float_viewport(layout::Panel::Effects), a), screen(tl_view, dst));
                    println!("autotest: [ドロップ] OS のマウスで画面の {a:?} → {b:?} (物理画素)");
                    os_drag((a.x as i32, a.y as i32), (b.x as i32, b.y as i32));
                    at.start = Some(Instant::now());
                } else {
                    at.play(long_drag(0.0, a, dst, 0.0));
                }
            };
            let released = |at: &AutoTest, el: f64| if fx_float { el > 2.0 } else { at.script_done(0.6) };
            let off = if tl_float && !fx_float {
                let r = |v| ctx.input_for(v, |i| i.viewport().inner_rect.map(|r| r.min.to_vec2()).unwrap_or_default());
                r(float_viewport(layout::Panel::Timeline)) - r(egui::ViewportId::ROOT)
            } else {
                egui::Vec2::ZERO
            };
            let shot = |at: &AutoTest, name: &str| {
                let out = at.out.with_file_name(format!("{}_{name}.png", at.out.file_stem().unwrap_or_default().to_string_lossy()));
                ctx.request_screenshot(move |img| save_png(&out, &img));
            };
            match at.stage {
                0 => {
                    doc.set_playing(false);
                    doc.seek(t_cut - 1.0);
                    doc.selected.clear();
                    self.layout.pending_focus = Some(layout::Panel::Effects);
                    doc.view_start = (t_cut - 3.0).max(0.0);
                    // OS のマウスで運ぶときは、エフェクトの一覧とタイムラインの窓を重ならない所に並べる (重なると押した所が別の窓になる)
                    if fx_float {
                        ctx.send_viewport_cmd_to(float_viewport(layout::Panel::Effects), egui::ViewportCommand::OuterPosition(pos2(20.0, 80.0)));
                        if tl_float {
                            ctx.send_viewport_cmd_to(float_viewport(layout::Panel::Timeline), egui::ViewportCommand::OuterPosition(pos2(440.0, 80.0)));
                        }
                        // メインの窓は別窓と重ならない所へ (重なると、運ぶ途中や離す所がメインの窓になる)。
                        // タイムラインが別窓なら画面の下の方へ、メインの窓にあればエフェクトの一覧の右へ
                        ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(if tl_float { pos2(20.0, 800.0) } else { pos2(440.0, 80.0) }));
                    }
                    at.stage = 1;
                    at.start = Some(Instant::now());
                }
                1 if el > if fx_float { 2.5 } else { 1.0 } => {
                    let fx = fx_ui::Fx::Transition(TransitionKind::CrossDissolve);
                    // 後ろのクリップの頭から 0.3 秒 (前半なので頭の側 = 切れ目)
                    let dst = pos2(g.x_of(t_cut + 0.3), g.row_y(&tid).unwrap_or(0.0)) + off;
                    let Some(a) = src(fx) else {
                        println!("autotest: [ドロップ] 一覧に「{}」が見えません", fx.label());
                        at.done.store(true, std::sync::atomic::Ordering::Release);
                        return;
                    };
                    println!("autotest: [ドロップ] 「{}」 {a:?} → 切れ目 {t_cut:.3} 秒 (後ろのクリップ {clip}) {dst:?}。置く前 {:?}", fx.label(), doc.transition_of(&sel));
                    drag(at, a, dst);
                    at.memo[1] = doc.revision() as f64;
                    at.stage = 2;
                }
                2 if released(at, el) => {
                    // OS からのファイルのドロップと同じ計算で、離した所 (OS のマウスの位置) をタイムラインの窓の座標に直す
                    if fx_float {
                        let want = pos2(g.x_of(t_cut + 0.3), g.row_y(&tid).unwrap_or(0.0));
                        println!("autotest: [ドロップ] OS のマウスの位置をタイムラインの窓の座標にすると {:?} (狙った所 {want:?})", os_pointer_pos(ctx, tl_view));
                    }
                    let got = doc.transition_of(&sel);
                    let ok = got.is_some_and(|t| t.kind == TransitionKind::CrossDissolve);
                    println!("autotest: [ドロップ] 離したあと {got:?} → {} (変更 {}、{})", if ok { "置かれた" } else { "置かれない" }, if doc.revision() as f64 != at.memo[1] { "あり" } else { "なし" }, self.message);
                    shot(at, "transition");
                    // 「ラウドネスを揃える」は一覧の下の方で隠れていることがあるので、名前で探して上に出す (探している間の一覧からもドラッグできるか)
                    self.fx.search = "ラウドネス".into();
                    at.stage = 3;
                    at.start = Some(Instant::now());
                }
                3 if el > 0.8 => {
                    if doc.revision() as f64 != at.memo[1] {
                        doc.undo();
                    }
                    println!("autotest: [ドロップ] 元に戻したあと {:?} (期待 None)", doc.transition_of(&sel));
                    // 見えている音声のトラックで、切れ目の 1 秒前を含み、ラウドネスの設定のないクリップ
                    let t0 = t_cut - 1.0;
                    let target = s.tracks.iter().filter(|t| t.kind == TrackKind::Audio && g.row_y(&t.id).is_some()).find_map(|t| {
                        let c = t.clips.iter().find(|c| c.start.as_f64() <= t0 && t0 < c.end().as_f64() && c.loudness.is_none())?;
                        Some((t.id.clone(), c.id.clone()))
                    });
                    let fx = fx_ui::Fx::Loudness;
                    match (target, src(fx)) {
                        (Some((atid, aclip)), Some(a)) => {
                            let dst = pos2(g.x_of(t0), g.row_y(&atid).unwrap_or(0.0)) + off;
                            println!("autotest: [ドロップ] 「{}」 {a:?} → 音声のクリップ {aclip} {dst:?}", fx.label());
                            drag(at, a, dst);
                            at.names.push(aclip);
                            at.memo[1] = doc.revision() as f64;
                            at.stage = 4;
                        }
                        (t, a) => {
                            println!("autotest: [ドロップ] 音声のクリップ {t:?} か一覧の「{}」 {a:?} が見えません", fx.label());
                            at.done.store(true, std::sync::atomic::Ordering::Release);
                        }
                    }
                }
                4 if released(at, el) => {
                    let lou = |doc: &Doc, id: &str| doc.seq().find_clip(id).map(|(ti, ci)| doc.seq().tracks[ti].clips[ci].loudness);
                    let got = lou(doc, &at.names[2]);
                    println!("autotest: [ドロップ] 離したあとのラウドネス {got:?} → {} (変更 {}、{})", if matches!(got, Some(Some(_))) { "付いた" } else { "付かない" }, if doc.revision() as f64 != at.memo[1] { "あり" } else { "なし" }, self.message);
                    shot(at, "effect");
                    at.stage = 5;
                    at.start = Some(Instant::now());
                }
                5 if el > 0.8 => {
                    if doc.revision() as f64 != at.memo[1] {
                        doc.undo();
                    }
                    let got = doc.seq().find_clip(&at.names[2]).map(|(ti, ci)| doc.seq().tracks[ti].clips[ci].loudness);
                    println!("autotest: [ドロップ] 元に戻したあとのラウドネス {got:?} (期待 Some(None))");
                    at.done.store(true, std::sync::atomic::Ordering::Release);
                    at.stage = 6;
                }
                _ => {}
            }
            if at.done.load(std::sync::atomic::Ordering::Acquire) {
                self.allow_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(16));
            return;
        }
        if at.play_seek {
            use egui::pos2;
            let g = self.timeline.geom.clone().unwrap_or_default();
            let since = |t: Option<Instant>| t.map_or(0.0, |t| t.elapsed().as_secs_f64() * 1000.0);
            // `--autotest-resize`: 再生中 (目盛りを押すまでと、離したあと) に、2 フレームごとに窓の大きさを変える
            if at.resize && at.stage >= 1 && at.stage < 3 && ctx.cumulative_frame_nr() % 2 == 0 {
                let k = (ctx.cumulative_frame_nr() / 2 % 8) as f32;
                ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(1500.0 + 25.0 * k, 900.0 + 12.0 * k)));
            }
            match at.stage {
                0 => {
                    doc.seek(at.at);
                    doc.set_playing(true);
                    at.stage = 1;
                    at.start = Some(Instant::now());
                }
                1 if el > 2.0 => {
                    // 見えている範囲の 7 割の所の目盛りを押す (再生位置より先)
                    // (`--autotest-seek-to 秒` があればその時刻)
                    let to = std::env::args().skip_while(|a| a != "--autotest-seek-to").nth(1).and_then(|v| v.parse::<f64>().ok());
                    let x = to.map_or(g.area_left + (g.right - g.area_left) * 0.7, |t| g.area_left + ((t - g.view_start) * g.px_per_sec) as f32);
                    let target = g.view_start + (x - g.area_left) as f64 / g.px_per_sec;
                    let p = pos2(x, g.ruler_y());
                    let m = egui::Modifiers::NONE;
                    at.play(vec![(0.0, vec![ev_move(p)], m), (0.05, vec![ev_button(p, true, m)], m), (0.45, vec![ev_button(p, false, m)], m)]);
                    // [目標の時刻, 押した時刻 (台本の始まりからの ms), 位置が動いた ms, プレビューが追いついた ms, 画面の更新の最大の間隔 ms, 前の更新]
                    at.memo = vec![target, 50.0, -1.0, -1.0, 0.0, 0.0];
                    println!("autotest: [再生中のシーク] 再生位置 {:.2} 秒から、目盛りの {target:.2} 秒を押す", doc.position());
                    at.stage = 2;
                }
                2 => {
                    let now = since(at.script_t0);
                    if at.memo[5] > 0.0 {
                        at.memo[4] = at.memo[4].max(now - at.memo[5]);
                    }
                    at.memo[5] = now;
                    let target = at.memo[0];
                    let pos = doc.position();
                    if at.memo[2] < 0.0 && now >= at.memo[1] && (pos - target).abs() < 0.5 {
                        at.memo[2] = now - at.memo[1];
                    }
                    if at.memo[3] < 0.0 && at.memo[2] >= 0.0 && doc.preview.latest().is_some_and(|f| (f.t - target).abs() < 0.5) && self.shown.is_some_and(|k| (k.1 - target).abs() < 0.5) {
                        at.memo[3] = now - at.memo[1];
                    }
                    if now > 3000.0 {
                        let f = |v: f64| if v < 0.0 { "来ない".to_string() } else { format!("{v:.0} ms") };
                        println!(
                            "autotest: [再生中のシーク] 押してから再生位置が動くまで {}、プレビューが追いつくまで {}、画面の更新の最大の間隔 {:.0} ms、今の位置 {:.2} 秒、再生中 {}",
                            f(at.memo[2]),
                            f(at.memo[3]),
                            at.memo[4],
                            pos,
                            doc.playing
                        );
                        println!(
                            "autotest: [サーフェス] 設定の失敗 {} 回、GPU のエラー (失敗を含む) {} 回、UI {} フレーム",
                            lemonteavideo_ui::gpu_errors::surface_failures(),
                            lemonteavideo_ui::gpu_errors::error_count(),
                            ctx.cumulative_frame_nr()
                        );
                        doc.set_playing(false);
                        let out = at.out.clone();
                        let done = at.done.clone();
                        ctx.request_screenshot(move |img| {
                            save_png(&out, &img);
                            done.store(true, std::sync::atomic::Ordering::Release);
                        });
                        at.stage = 3;
                    }
                }
                _ => {}
            }
            if at.done.load(std::sync::atomic::Ordering::Acquire) {
                self.allow_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            ctx.request_repaint();
            return;
        }
        if at.drop_preview {
            use egui::pos2;
            use lemonteavideo_core::TrackKind;
            let g = self.timeline.geom.clone().unwrap_or_default();
            let s = doc.seq().clone();
            let p = &doc.editor.project;
            let shot = |name: &str| {
                let out = at.out.with_file_name(format!("{}_dp_{name}.png", at.out.file_stem().unwrap_or_default().to_string_lossy()));
                ctx.request_screenshot(move |img| save_png(&out, &img));
            };
            // 映像と音声のある素材・音声だけの素材 (プロジェクトの素材から)
            let av = p.media.iter().find(|m| m.info.as_ref().is_some_and(|i| i.video.as_ref().is_some_and(|v| !v.still) && !i.audio.is_empty())).map(|m| m.path.clone());
            let ao = p.media.iter().find(|m| m.info.as_ref().is_some_and(|i| i.video.is_none() && !i.audio.is_empty())).map(|m| m.path.clone());
            let v1 = s.tracks.iter().find(|t| t.kind == TrackKind::Video && !t.clips.is_empty()).cloned();
            let finish = |at: &mut AutoTest| at.done.store(true, std::sync::atomic::Ordering::Release);
            let (Some(av), Some(v1)) = (av, v1) else {
                println!("autotest: [置く所] 映像と音声の素材か、クリップのある映像トラックがありません");
                finish(at);
                self.allow_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                return;
            };
            let c = v1.clips[0].clone();
            let mid = (c.start.as_f64() + c.end().as_f64()) / 2.0;
            let vy = g.row_y(&v1.id).unwrap_or(0.0);
            let empty_v = g.empty.iter().find(|e| e.0 == TrackKind::Video).map(|e| (e.1 + e.2) / 2.0);
            let report = |tl: &timeline_ui::TimelineUi, what: &str| println!("autotest: [置く所] {what}: {:?}", tl.ghost_rects.iter().map(|(k, r)| format!("{k} y={:.0}..{:.0}", r.top(), r.bottom())).collect::<Vec<_>>());
            match at.stage {
                0 => {
                    doc.set_playing(false);
                    doc.selected.clear();
                    doc.view_start = (c.start.as_f64() - 2.0).max(0.0);
                    println!("autotest: [置く所] 映像トラック {} のクリップ {} {:.2}〜{:.2}、トラックの外の空き {:?}", v1.name, c.id, c.start.as_f64(), c.end().as_f64(), g.empty);
                    at.stage = 1;
                    at.start = Some(Instant::now());
                }
                // 撮るのは次に描くフレームなので、撮ったあと少し待ってから次の状態にする
                1 if el > 1.0 => {
                    at.file_pos = Some(pos2(g.x_of(mid), vy));
                    at.file_inject = Some((vec![PathBuf::from(&av)], false));
                    at.stage = 2;
                    at.start = Some(Instant::now());
                }
                2 if el > 1.0 => {
                    report(&self.timeline, "映像と音声の素材を埋まっている映像の行へ");
                    shot("busy");
                    at.stage = 3;
                    at.start = Some(Instant::now());
                }
                3 if el > 0.5 => {
                    match &ao {
                        Some(a) => at.file_inject = Some((vec![PathBuf::from(a)], false)),
                        None => println!("autotest: [置く所] 音声だけの素材がありません"),
                    }
                    at.stage = 4;
                    at.start = Some(Instant::now());
                }
                4 if el > 1.0 => {
                    if ao.is_some() {
                        report(&self.timeline, "音声だけの素材を映像の行へ");
                        shot("audio");
                    }
                    at.stage = 5;
                    at.start = Some(Instant::now());
                }
                5 if el > 0.5 => {
                    match empty_v {
                        Some(y) => {
                            at.file_pos = Some(pos2(g.x_of(mid), y));
                            at.file_inject = Some((vec![PathBuf::from(&av)], false));
                        }
                        None => println!("autotest: [置く所] 映像の区画にトラックの外の空きがありません"),
                    }
                    at.stage = 6;
                    at.start = Some(Instant::now());
                }
                6 if el > 1.0 => {
                    if empty_v.is_some() {
                        report(&self.timeline, "トラックの外の空き");
                        shot("new");
                    }
                    at.stage = 61;
                    at.start = Some(Instant::now());
                }
                61 if el > 0.5 => {
                    at.file_pos = None;
                    at.file_inject = None;
                    // 分割ツール: リンクしているクリップの上 (リンクがオン)
                    doc.tool = state::Tool::Razor;
                    doc.linked = true;
                    let linked = s.tracks.iter().filter(|t| t.kind == TrackKind::Video).flat_map(|t| t.clips.iter().map(move |c| (t.id.clone(), c.clone()))).find(|(_, c)| c.link.is_some());
                    if let Some((tid, lc)) = linked {
                        let t = (lc.start.as_f64() + lc.end().as_f64()) / 2.0;
                        at.names = vec![tid, lc.id.clone()];
                        at.memo = vec![t];
                        println!("autotest: [置く所] 分割ツール: リンクしたクリップ {} → 切れるもの {:?}", lc.id, doc.split_targets(&lc.id, doc.snap(t)));
                    }
                    at.stage = 62;
                    at.start = Some(Instant::now());
                }
                62 if el > 0.6 => {
                    if at.names.len() >= 2 {
                        let pt = pos2(g.x_of(at.memo[0]), g.row_y(&at.names[0]).unwrap_or(0.0));
                        at.play(vec![(0.0, vec![ev_move(pt)], egui::Modifiers::NONE)]);
                    }
                    at.stage = 63;
                    at.start = Some(Instant::now());
                }
                63 if el > 0.8 => {
                    shot("razor");
                    at.stage = 64;
                    at.start = Some(Instant::now());
                }
                64 if el > 0.5 => {
                    doc.tool = state::Tool::Select;
                    at.stage = 7;
                    at.start = Some(Instant::now());
                }
                7 if el > 0.6 => {
                    match empty_v {
                        Some(y) => {
                            // クリップをトラックの外へドラッグして、離す前に止める
                            let a = pos2(g.x_of(mid), vy);
                            let mut v = long_drag(0.0, a, pos2(a.x + 30.0, y), 0.0);
                            let rel = v.pop().unwrap();
                            v.push((rel.0 + 1.0, rel.1, rel.2));
                            at.memo = vec![rel.0 + 0.5, doc.revision() as f64, s.tracks.len() as f64];
                            at.names = vec![c.id.clone()];
                            at.play(v);
                            at.stage = 8;
                        }
                        None => at.stage = 10,
                    }
                }
                8 if at.script.len() == 1 && at.script_t0.is_some_and(|t| t.elapsed().as_secs_f64() > at.memo[0]) => {
                    shot("move");
                    at.stage = 9;
                }
                9 if at.script_done(0.5) => {
                    let s2 = doc.seq();
                    let moved = at.names.first().cloned().unwrap_or_default();
                    let now = s2.find_clip(&moved).map(|(ti, _)| s2.tracks[ti].name.clone());
                    println!("autotest: [置く所] 離したあと: トラック {} → {} 本、クリップ {moved} は {now:?} ({})", at.memo[2], s2.tracks.len(), self.message);
                    if doc.revision() as f64 != at.memo[1] {
                        doc.undo();
                        println!("autotest: [置く所] 元に戻したあと {} 本", doc.seq().tracks.len());
                    }
                    at.stage = 10;
                    at.start = Some(Instant::now());
                }
                10 if el > 0.5 => {
                    finish(at);
                    self.allow_close = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                _ => {}
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(16));
            return;
        }
        if at.drag_amount {
            use egui::{pos2, vec2};
            let g = self.timeline.geom.clone().unwrap_or_default();
            let s = doc.seq().clone();
            let Some(vt) = s.tracks.iter().rev().find(|t| t.kind == lemonteavideo_core::TrackKind::Video && !t.clips.is_empty()).cloned() else {
                println!("autotest: [移動量] 映像のクリップがありません");
                at.done.store(true, std::sync::atomic::Ordering::Release);
                self.allow_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                return;
            };
            let c = vt.clips[0].clone();
            let vy = g.row_y(&vt.id).unwrap_or(0.0);
            // 押して動かし、離す前に少し止める台本 (止めている間に撮る)
            let held = |a: egui::Pos2, b: egui::Pos2| {
                let mut v = long_drag(0.0, a, b, 0.0);
                let rel = v.pop().unwrap();
                let t = rel.0 + 0.5;
                v.push((rel.0 + 1.0, rel.1, rel.2));
                (v, t)
            };
            match at.stage {
                0 => {
                    doc.set_playing(false);
                    doc.seek(0.0);
                    doc.selected.clear();
                    at.stage = 1;
                    at.start = Some(Instant::now());
                }
                1 if el > 1.0 => {
                    println!("autotest: [移動量] {} {} {:.3}〜{:.3}", vt.name, c.id, c.start.as_f64(), c.end().as_f64());
                    let pa = pos2(g.x_of((c.start.as_f64() + c.end().as_f64()) / 2.0), vy);
                    let (v, t) = held(pa, pa + vec2((1.4 * g.px_per_sec) as f32, 0.0));
                    at.play(v);
                    at.memo = vec![t, doc.revision() as f64];
                    at.stage = 2;
                }
                2 if at.script.len() == 1 && at.script_t0.is_some_and(|t| t.elapsed().as_secs_f64() > at.memo[0]) => {
                    let out = at.out.with_file_name(format!("{}_move.png", at.out.file_stem().unwrap_or_default().to_string_lossy()));
                    ctx.request_screenshot(move |img| save_png(&out, &img));
                    at.stage = 3;
                }
                3 if at.script_done(0.5) => {
                    let now = doc.seq().find_clip(&c.id).map(|(ti, ci)| doc.seq().tracks[ti].clips[ci].start.as_f64());
                    println!("autotest: [移動量] 離したあとの頭 {now:?} ({})", self.message);
                    if doc.revision() as f64 != at.memo[1] {
                        doc.undo();
                    }
                    at.stage = 4;
                    at.start = Some(Instant::now());
                }
                4 if el > 0.5 => {
                    let pa = pos2(g.x_of(c.end().as_f64()) - 3.0, vy);
                    let (v, t) = held(pa, pa - vec2((0.5 * g.px_per_sec) as f32, 0.0));
                    at.play(v);
                    at.memo = vec![t, doc.revision() as f64];
                    at.stage = 5;
                }
                5 if at.script.len() == 1 && at.script_t0.is_some_and(|t| t.elapsed().as_secs_f64() > at.memo[0]) => {
                    let out = at.out.with_file_name(format!("{}_trim.png", at.out.file_stem().unwrap_or_default().to_string_lossy()));
                    ctx.request_screenshot(move |img| save_png(&out, &img));
                    at.stage = 6;
                }
                6 if at.script_done(0.5) => {
                    let now = doc.seq().find_clip(&c.id).map(|(ti, ci)| doc.seq().tracks[ti].clips[ci].end().as_f64());
                    println!("autotest: [移動量] 離したあとの終わり {now:?} ({})", self.message);
                    if doc.revision() as f64 != at.memo[1] {
                        doc.undo();
                    }
                    at.stage = 7;
                    at.start = Some(Instant::now());
                }
                // 上の行から下の行へつかんで動かしている間も、クリップが見えるか (後に描く下の行の地で隠れていた)。
                // 1 つ目のクリップを新しい映像トラック (上の行) へ移し、元のトラック (下の行) へドラッグしたまま撮る (`_row.png`)
                7 if el > 0.5 => {
                    at.memo = vec![doc.revision() as f64];
                    let r = doc.move_clip_to_new_track(&c.id, c.start, lemonteavideo_core::TrackKind::Video, true);
                    println!("autotest: [移動量] {} を新しい映像トラックへ: {r:?}", c.id);
                    at.names = vec![c.id.clone(), vt.id.clone()];
                    at.stage = 8;
                    at.start = Some(Instant::now());
                }
                8 if el > 0.8 => {
                    let from = doc.seq().find_clip(&at.names[0]).map(|(ti, _)| doc.seq().tracks[ti].id.clone()).unwrap_or_default();
                    let (y0, y1) = (g.row_y(&from).unwrap_or(0.0), g.row_y(&at.names[1]).unwrap_or(0.0));
                    let pa = pos2(g.x_of((c.start.as_f64() + c.end().as_f64()) / 2.0), y0);
                    println!("autotest: [移動量] 上の行 {from} (y {y0:.0}) から下の行 {} (y {y1:.0}) へつかんで動かす", at.names[1]);
                    let (v, t) = held(pa, pos2(pa.x + (0.5 * g.px_per_sec) as f32, y1));
                    at.play(v);
                    at.memo.push(t);
                    at.stage = 9;
                }
                9 if at.script.len() == 1 && at.script_t0.is_some_and(|t| t.elapsed().as_secs_f64() > at.memo[1]) => {
                    let out = at.out.with_file_name(format!("{}_row.png", at.out.file_stem().unwrap_or_default().to_string_lossy()));
                    ctx.request_screenshot(move |img| save_png(&out, &img));
                    at.stage = 10;
                }
                10 if at.script_done(0.5) => {
                    let back = |doc: &Doc, at: &AutoTest| doc.seq().find_clip(&at.names[0]).is_some_and(|(ti, _)| doc.seq().tracks[ti].id == at.names[1]) && doc.seq().tracks.iter().filter(|t| t.kind == lemonteavideo_core::TrackKind::Video).count() == 1;
                    for _ in 0..4 {
                        if back(doc, at) {
                            break;
                        }
                        doc.undo();
                    }
                    println!("autotest: [移動量] 元に戻したあと 元のトラックに戻り、足したトラックも消えた: {}", back(doc, at));
                    // 鍵のボタンの左寄り (中央より 5 左) を押す (名前の所のクリックが重なり、右端しか押せなかった)
                    if let Some(&(_, ry, _)) = g.rows.iter().find(|r| r.0 == at.names[1]) {
                        let p = pos2(g.area_left - 1.0 - 58.0 - 13.0 - 5.0, ry + 13.0);
                        println!("autotest: [鍵] {} の鍵の左寄り {p:?} を押す", at.names[1]);
                        at.play(click_at(0.0, p, egui::Modifiers::NONE));
                    }
                    at.stage = 11;
                    at.start = Some(Instant::now());
                }
                11 if at.script_done(0.4) => {
                    let locked = doc.seq().tracks.iter().find(|t| t.id == at.names[1]).is_some_and(|t| t.locked);
                    println!("autotest: [鍵] 押したあと ロック: {locked} (期待 true)");
                    if locked {
                        doc.undo();
                    }
                    at.stage = 12;
                    at.start = Some(Instant::now());
                }
                12 if el > 0.5 => {
                    at.done.store(true, std::sync::atomic::Ordering::Release);
                    self.allow_close = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                _ => {}
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(16));
            return;
        }
        #[cfg(debug_assertions)]
        if at.midi {
            use lemonteavideo_media::midi::{plug, send};
            const PADS: &str = "USB MIDI Pads";
            match at.stage {
                0 => {
                    plug(PADS);
                    self.midi.open(ctx);
                    self.multicam.open = true;
                    doc.seek(1.0);
                    at.stage = 1;
                }
                // 初めて押すと、使うかを聞く
                1 if el > 1.5 => {
                    send(PADS, [0x99, 36, 100]);
                    at.stage = 10;
                }
                10 if el > 0.5 => {
                    let out = at.out.with_file_name(format!("{}_ask.png", at.out.file_stem().unwrap_or_default().to_string_lossy()));
                    ctx.request_screenshot(move |img| save_png(&out, &img));
                    at.stage = 11;
                }
                11 if el > 0.5 => {
                    println!("autotest: [MIDI] 使うと答える: {:?}", self.midi.answer(true));
                    doc.set_playing(true);
                    at.stage = 2;
                }
                // パッドの 1 番目 (アングル 1)・3 番目・2 番目。押した時の再生位置を覚えておく
                k @ 2..=4 if el > 0.7 => {
                    at.memo.push(doc.position());
                    println!("autotest: [MIDI] パッドを押す {}", send(PADS, [0x99, [36, 38, 37][k as usize - 2], 100]));
                    at.stage += 1;
                }
                5 if el > 0.7 => {
                    doc.set_playing(false);
                    let clip = |t: f64| doc.multicam_clip_at(t).map(|(_, c)| (c.start.as_f64(), match &c.source { lemonteavideo_core::ClipSource::Sequence { angle_id, .. } => angle_id.clone().unwrap_or_default(), _ => String::new() }));
                    for t in &at.memo {
                        println!("autotest: [MIDI] 押した時 {t:.3} → カット {:?}", clip(t + 0.3));
                    }
                    println!("autotest: [MIDI] 鍵 {:?} / {}", self.midi.map, self.message);
                    let out = at.out.clone();
                    ctx.request_screenshot(move |img| save_png(&out, &img));
                    at.stage = 6;
                }
                6 if el > 0.6 => {
                    self.show_prefs = true;
                    self.prefs_page = 12;
                    at.stage = 7;
                }
                7 if el > 1.5 => {
                    at.done.store(true, std::sync::atomic::Ordering::Release);
                    self.allow_close = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    at.stage = 8;
                }
                _ => {
                    ctx.request_repaint_after(std::time::Duration::from_millis(16));
                    return;
                }
            }
            at.start = Some(Instant::now());
            ctx.request_repaint_after(std::time::Duration::from_millis(16));
            return;
        }
        if at.audio_output {
            use lemonteavideo_playback::output::{OutputMode, OutputSettings};
            let shot = |ctx: &egui::Context, at: &AutoTest, tag: &str| {
                let out = if tag.is_empty() { at.out.clone() } else { at.out.with_file_name(format!("{}_{tag}.png", at.out.file_stem().unwrap_or_default().to_string_lossy())) };
                ctx.request_screenshot(move |img| save_png(&out, &img));
            };
            let device = match &at.audio_device {
                Some(n) => lemonteavideo_playback::output::list_devices().into_iter().find(|d| d.name.contains(n.as_str())).map(|d| d.id).unwrap_or_default(),
                // (途中では、画面の選択を試す方式のものに替えてある)
                None => at.names.get(1).unwrap_or(&self.prefs.audio_output_device).clone(),
            };
            // 開き直して無音で再生を始める
            let start = |doc: &mut Doc, at: &mut AutoTest, mode: OutputMode, device: &str| {
                doc.set_playing(false);
                doc.reopen_audio(&OutputSettings { mode, device: device.into() });
                match &doc.audio {
                    Some(a) => {
                        a.set_sample_volume(0.0);
                        println!("autotest: [音声出力] {}: {} / {} / {} / 警告 {}", mode.label(), a.device_name, a.mode.label(), a.format, a.warning.as_deref().unwrap_or("なし"));
                    }
                    None => println!("autotest: [音声出力] {}: 開けませんでした", mode.label()),
                }
                let p0 = doc.position();
                doc.set_playing(true);
                at.memo = vec![p0, doc.audio.as_ref().map(|a| a.starved_samples()).unwrap_or(0) as f64];
                at.start = Some(Instant::now());
            };
            // 2 秒再生した結果: 時計の進み・途切れ
            let report = |doc: &mut Doc, at: &AutoTest, label: &str, el: f64| {
                let adv = doc.position() - at.memo[0];
                let (starved, sr) = doc.audio.as_ref().map(|a| (a.starved_samples() as f64 - at.memo[1], a.sample_rate() as f64)).unwrap_or((0.0, 48000.0));
                doc.set_playing(false);
                // 始めの溜め直しの分 (0.2 秒まで) は途切れに数えない
                let ok = (adv - el).abs() < 0.25 && starved / sr < 0.2;
                println!("autotest: [音声出力] {label}: {el:.2} 秒で {adv:.3} 秒進んだ / 無音で埋めた {:.3} 秒 → {}", starved / sr, if ok { "OK" } else { "NG" });
            };
            // 段階 2k で k 番目の方式を開いて再生を始め、2k+1 で 2 秒後に結果を出して撮る
            let mut modes = vec![(OutputMode::Exclusive, "exclusive", device.clone()), (OutputMode::Shared, "", device.clone())];
            // ASIO の、試験用の偽のドライバー (`asio/src/fake.cpp`) が渡されていれば、それも
            if let Some((key, _)) = lemonteavideo_media::asio::drivers().iter().find(|d| d.0.starts_with("fake:")) {
                modes.insert(0, (OutputMode::Asio, "asio", lemonteavideo_media::asio::device(key)));
            }
            let end = modes.len() as u32 * 2;
            match at.stage {
                k if k < end && k % 2 == 0 && (k == 0 || el > 0.5) => {
                    self.show_prefs = true;
                    self.prefs_page = 10;
                    let (mode, _, device) = &modes[k as usize / 2];
                    // 画面の選択もこの方式に (この実行だけ。最後に元に戻す)
                    if k == 0 {
                        at.names = vec![self.prefs.audio_output_mode.clone(), self.prefs.audio_output_device.clone()];
                    }
                    for p in [Some(&mut self.prefs), self.prefs_draft.as_mut().map(|d| &mut d.1)].into_iter().flatten() {
                        (p.audio_output_mode, p.audio_output_device) = (mode.as_str().to_string(), device.clone());
                    }
                    start(doc, at, *mode, device);
                    at.stage += 1;
                }
                k if k < end && k % 2 == 1 && el > 2.0 => {
                    let (mode, tag, _) = modes[k as usize / 2].clone();
                    report(doc, at, mode.label(), el);
                    shot(ctx, at, tag);
                    at.stage += 1;
                    at.start = Some(Instant::now());
                }
                k if k == end && el > 0.5 => {
                    // 環境設定の方式に戻す
                    self.prefs.audio_output_mode = at.names.first().cloned().unwrap_or_default();
                    self.prefs.audio_output_device = at.names.get(1).cloned().unwrap_or_default();
                    let mode = OutputMode::from_str(&self.prefs.audio_output_mode);
                    doc.reopen_audio(&OutputSettings { mode, device: self.prefs.audio_output_device.clone() });
                    at.done.store(true, std::sync::atomic::Ordering::Release);
                    self.allow_close = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                _ => {}
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(16));
            return;
        }
        if at.thumbs {
            let shot = |ctx: &egui::Context, at: &AutoTest, tag: &str| {
                let out = if tag.is_empty() { at.out.clone() } else { at.out.with_file_name(format!("{}_{tag}.png", at.out.file_stem().unwrap_or_default().to_string_lossy())) };
                ctx.request_screenshot(move |img| save_png(&out, &img));
            };
            // 出来たか: 見えている映像のクリップのサムネイルが全部その時刻のもので描けた
            let report = |tl: &crate::timeline_ui::TimelineUi, label: &str, el: f64| -> bool {
                let th = &tl.thumbs;
                let ok = th.drawn > 0 && th.missing == 0;
                println!(
                    "autotest: [サムネイル] {label}: その時刻のもの {} 枚 / 近くの時刻で代わり {} 枚 / 待ち {} 枚 / {el:.1} 秒 / 描画 {:.2} ms → {}",
                    th.drawn,
                    th.stand_in,
                    th.missing,
                    tl.ui_secs * 1000.0,
                    if ok { "OK" } else { "NG" }
                );
                ok
            };
            match at.stage {
                0 => {
                    doc.set_playing(false);
                    doc.selected.clear();
                    doc.zoom_to_fit(self.timeline.area_w.max(400.0) as f64);
                    at.stage = 1;
                    at.start = Some(Instant::now());
                }
                // 全体を表示: 出来るのを待って撮る
                1 | 3 => {
                    let th = &self.timeline.thumbs;
                    if (el > 0.5 && th.drawn > 0 && th.missing == 0) || el > 60.0 {
                        report(&self.timeline, if at.stage == 1 { "全体" } else { "拡大" }, el);
                        shot(ctx, at, if at.stage == 1 { "" } else { "zoom" });
                        at.stage += 1;
                        at.start = Some(Instant::now());
                    }
                }
                // マルチカメラ全体を、頭の時刻に素材のないアングルで 1 本のクリップとしてタイムラインの最後に置く (撮ったら元に戻す)
                4 if el > 0.5 => {
                    let p = &doc.editor.project;
                    let found = p.sequences.iter().find(|s| s.kind == lemonteavideo_core::SequenceKind::Multicam).and_then(|mc| {
                        let a = mc.angles().into_iter().find(|a| a.has_video && mc.angle_at(&a.id, lemonteavideo_core::Rational::ZERO).is_none())?;
                        let dur = mc.tracks.iter().flat_map(|t| t.clips.iter()).map(|c| c.end().as_f64()).fold(0.0, f64::max);
                        Some((mc.id.clone(), a.id, dur))
                    });
                    let Some((mc, angle, dur)) = found else {
                        println!("autotest: [サムネイル] 頭の時刻に素材のないアングルがありません");
                        at.stage = 6;
                        return;
                    };
                    let end = doc.seq().tracks.iter().flat_map(|t| t.clips.iter()).map(|c| c.end()).max().unwrap_or(lemonteavideo_core::Rational::ZERO);
                    let t = doc.snap(end.as_f64() + 2.0);
                    let r = doc.place_at(lemonteavideo_core::ClipSource::Sequence { timeline_id: mc, angle_id: Some(angle), audio_mode: Default::default() }, t, None);
                    at.memo = vec![r.is_ok() as u8 as f64];
                    if let Err(e) = r {
                        println!("autotest: [サムネイル] マルチカメラを置けません: {e}");
                        at.stage = 6;
                        return;
                    }
                    let t = t.as_f64();
                    doc.px_per_sec = self.timeline.area_w as f64 / (dur + 4.0);
                    doc.view_start = (t - 2.0).max(0.0);
                    doc.seek(t);
                    at.stage = 5;
                    at.start = Some(Instant::now());
                }
                5 => {
                    let th = &self.timeline.thumbs;
                    if (el > 0.5 && th.drawn > 0 && th.missing == 0) || el > 60.0 {
                        report(&self.timeline, "頭に素材のないアングルのマルチカメラ", el);
                        shot(ctx, at, "multicam");
                        at.stage = 6;
                        at.start = Some(Instant::now());
                    }
                }
                // 一番下の映像トラックの 2 つ目のクリップの切れ目のあたりを、1 秒 120 画素に拡大
                2 if el > 0.5 => {
                    let s = doc.seq();
                    let t = s.tracks.iter().find(|t| t.kind == lemonteavideo_core::TrackKind::Video).and_then(|t| t.clips.get(1).or(t.clips.first())).map(|c| c.start.as_f64()).unwrap_or(0.0);
                    doc.px_per_sec = 120.0;
                    doc.view_start = (t - 2.0).max(0.0);
                    doc.seek(t);
                    at.stage = 3;
                    at.start = Some(Instant::now());
                }
                6 if el > 0.5 => {
                    if at.memo.first().is_some_and(|v| *v > 0.5) {
                        doc.undo();
                    }
                    at.stage = 7;
                    at.start = Some(Instant::now());
                }
                7 if el > 0.3 => {
                    at.done.store(true, std::sync::atomic::Ordering::Release);
                    self.allow_close = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                _ => {}
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(16));
            return;
        }
        if at.sample_zoom {
            let close = |at: &mut AutoTest, this: &mut bool| {
                at.done.store(true, std::sync::atomic::Ordering::Release);
                *this = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            };
            let shot = |ctx: &egui::Context, at: &AutoTest, tag: &str| {
                let out = at.out.with_file_name(format!("{}_{tag}.png", at.out.file_stem().unwrap_or_default().to_string_lossy()));
                ctx.request_screenshot(move |img| save_png(&out, &img));
            };
            let area_w = self.timeline.area_w as f64;
            // 置いた音声のクリップを画面に出し、再生位置を中央に
            let frame_clip = |doc: &mut Doc, id: &str, pps: f64| {
                if let Some((ti, ci)) = doc.seq().find_clip(id) {
                    let c = &doc.seq().tracks[ti].clips[ci];
                    let t = c.start.as_f64() + 1.0 + 0.5 / doc.fps().as_f64();
                    doc.seek(t);
                    doc.px_per_sec = pps;
                    doc.view_start = (doc.position() - area_w * 0.5 / pps).max(0.0);
                }
            };
            let frame_on = |doc: &mut Doc, at: &AutoTest, pps: f64| {
                if let Some(id) = at.names.first().cloned() {
                    frame_clip(doc, &id, pps);
                }
            };
            // 描画の時間 (この段階の平均) と、実サンプルで描いたクリップの数
            let report = |tl: &crate::timeline_ui::TimelineUi, doc: &Doc, at: &AutoTest, label: &str| -> bool {
                let ms = at.memo.get(2).copied().unwrap_or(0.0) / at.memo.get(3).copied().unwrap_or(1.0).max(1.0) * 1000.0;
                let ok = tl.probe_detail > 0;
                println!(
                    "autotest: [サンプル単位の拡大] {label}: 1 秒 {:.0} 画素 (1 サンプル {:.2} 画素、1 フレーム {:.0} 画素) / 実サンプルの波形 {} クリップ / 描画 {ms:.1} ms → {}",
                    doc.px_per_sec,
                    doc.px_per_sec / doc.sample_rate() as f64,
                    doc.px_per_sec / doc.fps().as_f64(),
                    tl.probe_detail,
                    if ok { "OK" } else { "NG" }
                );
                ok
            };
            // memo: [元に戻す回数, NG の数, 描画の時間の合計, フレーム数]
            if at.memo.len() >= 4 {
                at.memo[2] += self.timeline.ui_secs;
                at.memo[3] += 1.0;
            }
            let reset_time = |at: &mut AutoTest| {
                at.memo[2] = 0.0;
                at.memo[3] = 0.0;
            };
            doc.audio_samples = at.stage < 7 || at.stage > 50;
            match at.stage {
                0 => {
                    doc.set_playing(false);
                    doc.selected.clear();
                    let p = &doc.editor.project;
                    let m = p.media.iter().find(|m| m.info.as_ref().is_some_and(|i| i.video.is_none() && !i.audio.is_empty())).or_else(|| p.media.iter().find(|m| m.info.as_ref().is_some_and(|i| !i.audio.is_empty()))).map(|m| m.id.clone());
                    let Some(m) = m else {
                        println!("autotest: [サンプル単位の拡大] 音声のある素材がありません");
                        return close(at, &mut self.allow_close);
                    };
                    let end = doc.seq().tracks.iter().flat_map(|t| t.clips.iter()).map(|c| c.end()).max().unwrap_or(lemonteavideo_core::Rational::ZERO);
                    let before: Vec<String> = doc.seq().tracks.iter().flat_map(|t| t.clips.iter()).map(|c| c.id.clone()).collect();
                    let t = doc.snap(end.as_f64() + 2.0);
                    let r = doc.place_at(lemonteavideo_core::ClipSource::Media { media_id: m, stream_index: None }, t, None);
                    let s = doc.seq();
                    at.names = s.tracks.iter().filter(|t| t.kind == lemonteavideo_core::TrackKind::Audio).flat_map(|t| t.clips.iter()).filter(|c| !before.contains(&c.id)).map(|c| c.id.clone()).collect();
                    at.memo = vec![r.is_ok() as u8 as f64, 0.0, 0.0, 0.0];
                    if at.names.is_empty() {
                        println!("autotest: [サンプル単位の拡大] 音声トラックに置けませんでした ({r:?})");
                        return close(at, &mut self.allow_close);
                    }
                    // Ctrl+ホイールと同じ拡大を、上限で止まるまで
                    frame_on(doc, at, 100.0);
                    for _ in 0..40 {
                        doc.zoom_around_playhead(1.5, area_w);
                    }
                    let want = doc.sample_rate() as f64 * crate::state::SAMPLE_ZOOM_PX;
                    let ok = (doc.px_per_sec - want).abs() < 1e-6;
                    println!("autotest: [サンプル単位の拡大] 上限まで拡大 → 1 秒 {:.0} 画素 (期待 {want:.0}) → {}", doc.px_per_sec, if ok { "OK" } else { "NG" });
                    at.memo[1] += !ok as u8 as f64;
                    let pps = doc.px_per_sec;
                    frame_on(doc, at, pps);
                    at.stage = 1;
                    at.start = Some(Instant::now());
                }
                // 実サンプルを読み終えるのを待って撮る
                1 if el > 2.5 => {
                    at.memo[1] += !report(&self.timeline, doc, at, "上限 (1 サンプル 10 画素)") as u8 as f64;
                    shot(ctx, at, "samples");
                    at.stage = 2;
                    at.start = Some(Instant::now());
                }
                2 if el > 0.4 => {
                    let pps = doc.sample_rate() as f64;
                    frame_on(doc, at, pps);
                    reset_time(at);
                    at.stage = 3;
                    at.start = Some(Instant::now());
                }
                3 if el > 2.0 => {
                    at.memo[1] += !report(&self.timeline, doc, at, "1 サンプル 1 画素") as u8 as f64;
                    shot(ctx, at, "minmax");
                    at.stage = 4;
                    at.start = Some(Instant::now());
                }
                4 if el > 0.4 => {
                    frame_on(doc, at, 1500.0);
                    reset_time(at);
                    at.stage = 5;
                    at.start = Some(Instant::now());
                }
                5 if el > 2.0 => {
                    at.memo[1] += !report(&self.timeline, doc, at, "1 秒 1500 画素") as u8 as f64;
                    shot(ctx, at, "detail");
                    at.stage = 51;
                    at.start = Some(Instant::now());
                }
                // マルチカメラの音声クリップ (タイムラインにあれば) を上限まで拡大: 再生・書き出しと同じミキサーで合成した波形
                51 if el > 0.4 => {
                    let s = doc.seq();
                    let mc = s.tracks.iter().filter(|t| t.kind == lemonteavideo_core::TrackKind::Audio).flat_map(|t| t.clips.iter()).find(|c| matches!(&c.source, lemonteavideo_core::ClipSource::Sequence { timeline_id, .. } if doc.editor.project.sequence(timeline_id).is_some_and(|q| q.kind == lemonteavideo_core::SequenceKind::Multicam))).map(|c| c.id.clone());
                    match mc {
                        Some(id) => {
                            let pps = doc.sample_rate() as f64 * crate::state::SAMPLE_ZOOM_PX;
                            frame_clip(doc, &id, pps);
                            reset_time(at);
                            at.stage = 52;
                        }
                        None => {
                            println!("autotest: [サンプル単位の拡大] 音声トラックにマルチカメラのクリップがないので飛ばす");
                            at.stage = 53;
                        }
                    }
                    at.start = Some(Instant::now());
                }
                52 if el > 3.0 => {
                    at.memo[1] += !report(&self.timeline, doc, at, "マルチカメラの音声クリップ (上限)") as u8 as f64;
                    shot(ctx, at, "multicam");
                    at.stage = 53;
                    at.start = Some(Instant::now());
                }
                // 素材 1 つのグループを作って最後に置き、1 サンプル 1 画素で
                53 if el > 0.4 => {
                    let media = doc.editor.project.media.iter().find(|m| m.info.as_ref().is_some_and(|i| !i.audio.is_empty())).map(|m| m.id.clone());
                    let g = media.and_then(|m| doc.apply(lemonteavideo_core::command::Command::CreateGroup { name: "波形の確認".into(), media_ids: vec![m], settings: None }).ok()).and_then(|o| o.created.first().cloned());
                    let Some(g) = g else {
                        println!("autotest: [サンプル単位の拡大] グループを作れませんでした");
                        at.memo[1] += 1.0;
                        at.stage = 6;
                        return;
                    };
                    at.memo[0] += 1.0;
                    let end = doc.seq().tracks.iter().flat_map(|t| t.clips.iter()).map(|c| c.end()).max().unwrap_or(lemonteavideo_core::Rational::ZERO);
                    let before: Vec<String> = doc.seq().tracks.iter().flat_map(|t| t.clips.iter()).map(|c| c.id.clone()).collect();
                    let t = doc.snap(end.as_f64() + 2.0);
                    let r = doc.place_at(lemonteavideo_core::ClipSource::Sequence { timeline_id: g, angle_id: None, audio_mode: lemonteavideo_core::MulticamAudioMode::Mixed }, t, None);
                    at.memo[0] += r.is_ok() as u8 as f64;
                    let s = doc.seq();
                    let ga = s.tracks.iter().filter(|t| t.kind == lemonteavideo_core::TrackKind::Audio).flat_map(|t| t.clips.iter()).find(|c| !before.contains(&c.id)).map(|c| c.id.clone());
                    match ga {
                        Some(id) => {
                            let pps = doc.sample_rate() as f64;
                            frame_clip(doc, &id, pps);
                            reset_time(at);
                            at.stage = 54;
                        }
                        None => {
                            println!("autotest: [サンプル単位の拡大] グループを音声トラックに置けませんでした ({r:?})");
                            at.memo[1] += 1.0;
                            at.stage = 6;
                        }
                    }
                    at.start = Some(Instant::now());
                }
                54 if el > 3.0 => {
                    at.memo[1] += !report(&self.timeline, doc, at, "グループの音声クリップ (1 サンプル 1 画素)") as u8 as f64;
                    shot(ctx, at, "group");
                    at.stage = 6;
                    at.start = Some(Instant::now());
                }
                // 上限まで拡大してから設定をオフに (次のフレームの描画で上限まで戻る)
                6 if el > 0.4 => {
                    let pps = doc.sample_rate() as f64 * crate::state::SAMPLE_ZOOM_PX;
                    frame_on(doc, at, pps);
                    at.memo.push(doc.position() - doc.view_start);
                    at.stage = 7;
                    at.start = Some(Instant::now());
                }
                7 if el > 0.5 => {
                    let hi = doc.zoom_max(area_w);
                    let x = (doc.position() - doc.view_start) * doc.px_per_sec;
                    let x0 = at.memo.get(4).copied().unwrap_or(0.0) * doc.sample_rate() as f64 * crate::state::SAMPLE_ZOOM_PX;
                    let ok = (doc.px_per_sec - hi).abs() < 1e-6 && hi < doc.sample_rate() as f64 && (x - x0).abs() < 1.0;
                    println!("autotest: [サンプル単位の拡大] 設定をオフ → 1 秒 {:.0} 画素 (上限 {hi:.0})、再生位置の画面の位置 {x:.1} (前 {x0:.1}) → {}", doc.px_per_sec, if ok { "OK" } else { "NG" });
                    at.memo[1] += !ok as u8 as f64;
                    shot(ctx, at, "off");
                    at.stage = 8;
                    at.start = Some(Instant::now());
                }
                8 if el > 0.4 => {
                    for _ in 0..at.memo[0] as usize {
                        doc.undo();
                    }
                    println!("autotest: [サンプル単位の拡大] NG {} 件", at.memo[1]);
                    at.stage = 9;
                    return close(at, &mut self.allow_close);
                }
                _ => {}
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(16));
            return;
        }
        if at.link_offset {
            let close = |at: &mut AutoTest, this: &mut bool| {
                at.done.store(true, std::sync::atomic::Ordering::Release);
                *this = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            };
            let shot = |ctx: &egui::Context, at: &AutoTest, tag: &str| {
                let out = at.out.with_file_name(format!("{}_{tag}.png", at.out.file_stem().unwrap_or_default().to_string_lossy()));
                ctx.request_screenshot(move |img| save_png(&out, &img));
            };
            // 置いた組の音声のクリップ (ID, 開始)
            let audio = |doc: &Doc, names: &[String]| {
                let s = doc.seq();
                names.iter().find_map(|id| s.find_clip(id).filter(|(ti, _)| s.tracks[*ti].kind == lemonteavideo_core::TrackKind::Audio).map(|(ti, ci)| (id.clone(), s.tracks[ti].clips[ci].start)))
            };
            // 描いた数字が置いたクリップ全部にあるか (`want`)、なければ 1 つもないか。編集拡張の ◆ / ◇ と名前の場所 (左上) と重ならないか
            let check = |tl: &crate::timeline_ui::TimelineUi, doc: &Doc, names: &[String], want: bool, label: &str| -> bool {
                let offs = crate::state::link_offsets(doc.seq());
                let labels: Vec<String> = names.iter().map(|id| offs.get(id).and_then(|o| crate::state::offset_label(*o, doc.fps())).unwrap_or_else(|| "なし".into())).collect();
                let drawn: Vec<&(String, egui::Rect)> = tl.probe_offsets.iter().filter(|(id, _)| names.contains(id)).collect();
                let overlap = drawn.iter().any(|(id, r)| tl.kf.badges.iter().any(|(b, br)| b == id && br.intersects(*r)));
                let clip_ok = drawn.iter().all(|(id, r)| tl.probe_rects.iter().any(|(c, cr)| c == id && cr.contains_rect(*r) && r.left() > cr.left() + 40.0));
                let ok = if want { drawn.len() == names.len() && !overlap && clip_ok } else { drawn.is_empty() };
                println!("autotest: [リンクのずれ] {label}: ずれ {labels:?} / 描いた数字 {} 個 / ◆ と重なる {overlap} / クリップの中の右寄り {clip_ok} → {}", drawn.len(), if ok { "OK" } else { "NG" });
                ok
            };
            let sid = doc.seq_id.clone();
            let fps = doc.fps();
            // memo: [元に戻す回数, NG の数]
            match at.stage {
                0 => {
                    doc.set_playing(false);
                    doc.linked = true;
                    doc.selected.clear();
                    let p = &doc.editor.project;
                    let m = p.media.iter().find(|m| m.info.as_ref().is_some_and(|i| i.video.as_ref().is_some_and(|v| !v.still) && i.audio.len() == 1)).map(|m| m.id.clone());
                    let Some(m) = m else {
                        println!("autotest: [リンクのずれ] 映像と音声のある素材がありません");
                        return close(at, &mut self.allow_close);
                    };
                    let end = doc.seq().tracks.iter().flat_map(|t| t.clips.iter()).map(|c| c.end()).max().unwrap_or(lemonteavideo_core::Rational::ZERO);
                    let before: Vec<String> = doc.seq().tracks.iter().flat_map(|t| t.clips.iter()).map(|c| c.id.clone()).collect();
                    let t = doc.snap(end.as_f64() + 2.0);
                    let r = doc.place_at(lemonteavideo_core::ClipSource::Media { media_id: m, stream_index: None }, t, None);
                    at.names = doc.seq().tracks.iter().flat_map(|t| t.clips.iter()).filter(|c| !before.contains(&c.id)).map(|c| c.id.clone()).collect();
                    at.memo = vec![1.0, 0.0];
                    let Some((aid, astart)) = audio(doc, &at.names).filter(|_| at.names.len() >= 2 && r.is_ok()) else {
                        println!("autotest: [リンクのずれ] リンクした映像と音声になりませんでした ({r:?})");
                        return close(at, &mut self.allow_close);
                    };
                    // 音声だけ 5 フレーム後ろへ
                    let r = doc.apply(lemonteavideo_core::command::Command::MoveClip { timeline_id: sid.clone(), clip_id: aid, start: astart + lemonteavideo_core::Rational::from_frames(5, fps), track_id: None });
                    println!("autotest: [リンクのずれ] 音声を 5 フレーム後ろへ → {r:?}");
                    at.memo[0] += r.is_ok() as u8 as f64;
                    self.timeline.probe_ids = at.names.clone();
                    doc.seek(t.as_f64() + 0.5);
                    doc.view_start = t.as_f64() - 2.0;
                    at.stage = 1;
                    at.start = Some(Instant::now());
                }
                1 if el > 1.0 => {
                    at.memo[1] += !check(&self.timeline, doc, &at.names, true, "5 フレーム") as u8 as f64;
                    shot(ctx, at, "frames");
                    at.stage = 11;
                    at.start = Some(Instant::now());
                }
                // 撮ったあと (撮るのは次のフレーム) で、編集拡張をオンにして ◆ / ◇ と重ならないか
                11 if el > 0.4 => {
                    if !doc.seq().settings.edit_extended {
                        let mut st = doc.seq().settings.clone();
                        st.edit_extended = true;
                        let r = doc.apply(lemonteavideo_core::command::Command::SetTimelineSettings { timeline_id: sid.clone(), settings: st, adjust: None });
                        at.memo[0] += r.is_ok() as u8 as f64;
                    }
                    at.stage = 2;
                    at.start = Some(Instant::now());
                }
                2 if el > 0.8 => {
                    at.memo[1] += !check(&self.timeline, doc, &at.names, true, "編集拡張がオン") as u8 as f64;
                    shot(ctx, at, "ext");
                    at.stage = 21;
                    at.start = Some(Instant::now());
                }
                // さらに 2.5 秒後ろへ (秒で出る)
                21 if el > 0.4 => {
                    if let Some((aid, astart)) = audio(doc, &at.names) {
                        let r = doc.apply(lemonteavideo_core::command::Command::MoveClip { timeline_id: sid.clone(), clip_id: aid, start: astart + lemonteavideo_core::Rational::new(5, 2), track_id: None });
                        at.memo[0] += r.is_ok() as u8 as f64;
                    }
                    at.stage = 3;
                    at.start = Some(Instant::now());
                }
                3 if el > 0.8 => {
                    at.memo[1] += !check(&self.timeline, doc, &at.names, true, "2.5 秒と 5 フレーム") as u8 as f64;
                    shot(ctx, at, "sec");
                    // 音声のクリップを右クリックして、直す項目を撮る
                    let a = audio(doc, &at.names).map(|a| a.0);
                    if let Some(r) = self.timeline.probe_rects.iter().find(|(id, _)| Some(id) == a.as_ref()).map(|x| x.1) {
                        at.play(right_click_at(0.0, egui::pos2(r.left() + 30.0, r.center().y)));
                    }
                    at.stage = 4;
                }
                4 if at.script_done(0.6) => {
                    shot(ctx, at, "menu");
                    at.stage = 5;
                    at.start = Some(Instant::now());
                }
                5 if el > 0.5 => {
                    let esc = |pressed| egui::Event::Key { key: egui::Key::Escape, physical_key: None, pressed, repeat: false, modifiers: egui::Modifiers::NONE };
                    at.play(vec![(0.0, vec![esc(true)], egui::Modifiers::NONE), (0.05, vec![esc(false)], egui::Modifiers::NONE)]);
                    at.stage = 6;
                }
                6 if at.script_done(0.3) => {
                    // 位置をそろえる (右クリックの項目と同じ操作)
                    let r = audio(doc, &at.names).map(|a| doc.align_link(&a.0, false));
                    println!("autotest: [リンクのずれ] 位置をそろえる → {r:?}");
                    at.memo[0] += r.is_some_and(|r| r.is_ok()) as u8 as f64;
                    at.stage = 7;
                    at.start = Some(Instant::now());
                }
                7 if el > 0.8 => {
                    at.memo[1] += !check(&self.timeline, doc, &at.names, false, "そろえたあと") as u8 as f64;
                    shot(ctx, at, "aligned");
                    // 全部元に戻す (保存はしない)
                    for _ in 0..at.memo[0] as usize {
                        doc.undo();
                    }
                    println!("autotest: [リンクのずれ] NG {} 件", at.memo[1]);
                    self.timeline.probe_ids.clear();
                    at.stage = 8;
                    at.start = Some(Instant::now());
                }
                8 if el > 0.3 => close(at, &mut self.allow_close),
                _ => {}
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(16));
            return;
        }
        if at.linked_trim {
            use egui::{pos2, vec2};
            let g = self.timeline.geom.clone().unwrap_or_default();
            let close = |at: &mut AutoTest, this: &mut bool| {
                at.done.store(true, std::sync::atomic::Ordering::Release);
                *this = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            };
            // 置いた組の (ID, トラック ID, 開始, 終わり, 映像か)
            let spans = |doc: &Doc, names: &[String]| -> Vec<(String, String, f64, f64, bool)> {
                let s = doc.seq();
                names
                    .iter()
                    .filter_map(|id| s.find_clip(id).map(|(ti, ci)| {
                        let c = &s.tracks[ti].clips[ci];
                        (id.clone(), s.tracks[ti].id.clone(), c.start.as_f64(), c.end().as_f64(), s.tracks[ti].kind == lemonteavideo_core::TrackKind::Video)
                    }))
                    .collect()
            };
            // 掴んで動かし、離す前に止める台本 (止めている間に撮る)。戻り値は撮る時刻
            let held = |a: egui::Pos2, b: egui::Pos2| {
                let mut v = long_drag(0.0, a, b, 0.0);
                let rel = v.pop().unwrap();
                let t = rel.0 + 0.6;
                v.push((rel.0 + 1.2, rel.1, rel.2));
                (v, t)
            };
            // 描いた枠の左端 (`head`) か右端が全部のクリップでそろい、`want` 秒の位置にあるか
            let check_drawn = |rects: &[(String, egui::Rect)], names: &[String], head: bool, want: f64, tol: f32, label: &str| -> bool {
                let xs: Vec<(String, f32)> = rects.iter().filter(|(id, _)| names.contains(id)).map(|(id, r)| (id.clone(), if head { r.left() } else { r.right() })).collect();
                let wx = g.x_of(want);
                // 全部のクリップの端が 1 px 以内でそろい、期待の位置から `tol` px 以内
                let ok = xs.len() == names.len() && xs.iter().all(|(_, x)| (x - xs[0].1).abs() < 1.0 && (x - wx).abs() < tol);
                println!(
                    "autotest: [リンクのトリム] {label}: 描いた{} {:?} / 期待 {wx:.1} → {}",
                    if head { "左端" } else { "右端" },
                    xs.iter().map(|(id, x)| format!("{id}:{:.1}", x)).collect::<Vec<_>>(),
                    if ok { "OK" } else { "NG" }
                );
                ok
            };
            let shot = |ctx: &egui::Context, at: &AutoTest, tag: &str| {
                let out = at.out.with_file_name(format!("{}_{tag}.png", at.out.file_stem().unwrap_or_default().to_string_lossy()));
                ctx.request_screenshot(move |img| save_png(&out, &img));
            };
            // memo: [元の頭, 元の終わり, 撮る時刻, NG の数]
            match at.stage {
                0 => {
                    doc.set_playing(false);
                    doc.linked = true;
                    doc.roll_edit = false;
                    doc.selected.clear();
                    let p = &doc.editor.project;
                    let m = p.media.iter().find(|m| m.info.as_ref().is_some_and(|i| i.video.as_ref().is_some_and(|v| !v.still) && i.audio.len() == 1)).map(|m| m.id.clone());
                    let Some(m) = m else {
                        println!("autotest: [リンクのトリム] 映像と音声のある素材がありません");
                        return close(at, &mut self.allow_close);
                    };
                    let end = doc.seq().tracks.iter().flat_map(|t| t.clips.iter()).map(|c| c.end()).max().unwrap_or(lemonteavideo_core::Rational::ZERO);
                    let before: Vec<String> = doc.seq().tracks.iter().flat_map(|t| t.clips.iter()).map(|c| c.id.clone()).collect();
                    let t = doc.snap(end.as_f64() + 2.0);
                    let r = doc.place_at(lemonteavideo_core::ClipSource::Media { media_id: m, stream_index: None }, t, None);
                    at.names = doc.seq().tracks.iter().flat_map(|t| t.clips.iter()).filter(|c| !before.contains(&c.id)).map(|c| c.id.clone()).collect();
                    let sp = spans(doc, &at.names);
                    println!("autotest: [リンクのトリム] 素材を置く {r:?} → {sp:?}");
                    if sp.len() < 2 || !sp.iter().any(|s| s.4) {
                        println!("autotest: [リンクのトリム] リンクした映像と音声になりませんでした");
                        return close(at, &mut self.allow_close);
                    }
                    self.timeline.probe_ids = at.names.clone();
                    at.memo = vec![sp[0].2, sp[0].3, 0.0, 0.0];
                    doc.seek(t.as_f64() + 0.5);
                    doc.view_start = t.as_f64() - 4.0;
                    at.stage = 1;
                    at.start = Some(Instant::now());
                }
                // 映像の頭を右へ 1 秒トリムして離す (素材の頭を 1 秒残す)
                1 if el > 1.0 => {
                    let sp = spans(doc, &at.names);
                    let v = sp.iter().find(|s| s.4).unwrap();
                    let y = g.row_y(&v.1).unwrap_or(0.0) + 12.0;
                    let a = pos2(g.x_of(v.2) + 3.0, y);
                    let mut s = long_drag(0.0, a, a + vec2(g.px_per_sec as f32, 0.0), 0.0);
                    s.push((s.last().unwrap().0 + 0.3, vec![], egui::Modifiers::NONE));
                    at.play(s);
                    at.stage = 2;
                }
                2 if at.script_done(0.5) => {
                    let sp = spans(doc, &at.names);
                    let same = sp.iter().all(|s| (s.2 - sp[0].2).abs() < 1e-9);
                    println!("autotest: [リンクのトリム] 頭を右へ 1 秒: {:?} ({}) → {}", sp.iter().map(|s| (s.2, s.3)).collect::<Vec<_>>(), self.message, if same && sp[0].2 > at.memo[0] + 0.5 { "OK" } else { "NG" });
                    if !(same && sp[0].2 > at.memo[0] + 0.5) {
                        at.memo[3] += 1.0;
                    }
                    // 頭を左へ 3 秒 (素材の頭は 1 秒前) 掴んだまま止める
                    let v = sp.iter().find(|s| s.4).unwrap();
                    let y = g.row_y(&v.1).unwrap_or(0.0) + 12.0;
                    let a = pos2(g.x_of(v.2) + 3.0, y);
                    let (s, t) = held(a, a - vec2(3.0 * g.px_per_sec as f32, 0.0));
                    at.play(s);
                    at.memo[2] = t;
                    at.stage = 3;
                }
                3 if at.script.len() == 1 && at.script_t0.is_some_and(|t| t.elapsed().as_secs_f64() > at.memo[2]) => {
                    if !check_drawn(&self.timeline.probe_rects, &at.names, true, at.memo[0], 1.5, "頭を左へ 3 秒 (掴んだまま。素材の頭で両方止まる)") {
                        at.memo[3] += 1.0;
                    }
                    shot(ctx, at, "head");
                    at.stage = 4;
                }
                4 if at.script_done(0.5) => {
                    let sp = spans(doc, &at.names);
                    let ok = sp.iter().all(|s| (s.2 - at.memo[0]).abs() < 1e-6);
                    println!("autotest: [リンクのトリム] 離したあとの頭 {:?} ({}) → {}", sp.iter().map(|s| s.2).collect::<Vec<_>>(), self.message, if ok { "OK" } else { "NG" });
                    doc.undo();
                    let sp = spans(doc, &at.names);
                    let ok2 = sp.iter().all(|s| (s.2 - sp[0].2).abs() < 1e-9) && sp[0].2 > at.memo[0] + 0.5;
                    println!("autotest: [リンクのトリム] 1 回の元に戻す: {:?} → {}", sp.iter().map(|s| s.2).collect::<Vec<_>>(), if ok2 { "OK" } else { "NG" });
                    at.memo[3] += (!ok) as u8 as f64 + (!ok2) as u8 as f64;
                    doc.undo();
                    at.stage = 5;
                    at.start = Some(Instant::now());
                }
                // 末尾を左へ 1 秒掴んだまま止める
                5 if el > 0.5 => {
                    let sp = spans(doc, &at.names);
                    let v = sp.iter().find(|s| s.4).unwrap();
                    let y = g.row_y(&v.1).unwrap_or(0.0) + 12.0;
                    let a = pos2(g.x_of(v.3) - 3.0, y);
                    let (s, t) = held(a, a - vec2(g.px_per_sec as f32, 0.0));
                    at.play(s);
                    at.memo[2] = t;
                    at.stage = 6;
                }
                6 if at.script.len() == 1 && at.script_t0.is_some_and(|t| t.elapsed().as_secs_f64() > at.memo[2]) => {
                    if !check_drawn(&self.timeline.probe_rects, &at.names, false, at.memo[1] - 1.0, (0.1 * g.px_per_sec) as f32 + 2.0, "末尾を左へ 1 秒 (掴んだまま)") {
                        at.memo[3] += 1.0;
                    }
                    shot(ctx, at, "tail");
                    at.stage = 7;
                }
                7 if at.script_done(0.5) => {
                    let sp = spans(doc, &at.names);
                    let ok = sp.iter().all(|s| (s.3 - sp[0].3).abs() < 1e-9) && sp[0].3 < at.memo[1] - 0.5;
                    println!("autotest: [リンクのトリム] 離したあとの終わり {:?} ({}) → {}", sp.iter().map(|s| s.3).collect::<Vec<_>>(), self.message, if ok { "OK" } else { "NG" });
                    at.memo[3] += (!ok) as u8 as f64;
                    doc.undo();
                    // 置いたのも戻す (保存はしない)
                    doc.undo();
                    println!("autotest: [リンクのトリム] NG {} 件", at.memo[3]);
                    self.timeline.probe_ids.clear();
                    at.stage = 8;
                    at.start = Some(Instant::now());
                }
                8 if el > 0.3 => close(at, &mut self.allow_close),
                _ => {}
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(16));
            return;
        }
        if at.length {
            use egui::Modifiers;
            use lemonteavideo_core::TrackKind;
            let key = |key: egui::Key, modifiers: Modifiers| vec![egui::Event::Key { key, physical_key: Some(key), pressed: true, repeat: false, modifiers }];
            let spans = |doc: &Doc, names: &[String]| -> Vec<(f64, f64)> {
                let s = doc.seq();
                names.iter().filter_map(|id| s.find_clip(id)).map(|(t, c)| (s.tracks[t].clips[c].start.as_f64(), s.tracks[t].clips[c].end().as_f64())).collect()
            };
            let shot = |at: &AutoTest, tag: &str| {
                let out = at.out.with_file_name(format!("{}_{tag}.png", at.out.file_stem().unwrap_or_default().to_string_lossy()));
                ctx.request_screenshot(move |img| save_png(&out, &img));
            };
            match at.stage {
                0 if el > 1.0 => {
                    doc.set_playing(false);
                    let row = doc.seq().tracks.iter().filter(|t| t.kind == TrackKind::Video).find(|t| t.clips.len() > 3 && t.clips[..4].windows(2).all(|w| w[0].end() == w[1].start));
                    at.names = row.map(|t| t.clips[..4].iter().map(|c| c.id.clone()).collect()).unwrap_or_default();
                    let Some(pick) = at.names.get(..3) else {
                        println!("autotest: [長さを指定] 接した映像のクリップが 4 つ並ぶトラックがありません → NG");
                        at.stage = 9;
                        return;
                    };
                    let sel: Vec<String> = pick.iter().flat_map(|id| doc.linked_with(id)).collect();
                    doc.selected = sel;
                    at.memo = spans(doc, &at.names).into_iter().flat_map(|s| [s.0, s.1]).collect();
                    at.play(vec![(0.3, key(egui::Key::R, Modifiers::COMMAND), Modifiers::COMMAND), (0.4, vec![], Modifiers::NONE)]);
                    at.stage = 1;
                }
                1 if at.script_done(0.6) => {
                    shot(at, "open");
                    at.play(vec![(0.3, vec![egui::Event::Text("00:00:02:00".into())], Modifiers::NONE)]);
                    at.stage = 2;
                }
                2 if at.script_done(0.6) => {
                    shot(at, "typed");
                    at.play(vec![(0.3, key(egui::Key::Enter, Modifiers::NONE), Modifiers::NONE)]);
                    at.stage = 3;
                }
                3 if at.script_done(0.6) => {
                    let (was, now) = (at.memo.clone(), spans(doc, &at.names));
                    let multicam = doc.seq().find_clip(&at.names[0]).is_some_and(|(t, c)| doc.is_multicam_clip(&doc.seq().tracks[t].clips[c]));
                    let near = |a: f64, b: f64| (a - b).abs() < 1e-6;
                    // マルチカメラのカットは境目だけ (4 つ目の終わりは同じ)、ほかは後ろがずれる (4 つ目の長さは同じ)
                    let last = if multicam { was[7] } else { was[0] + 6.0 + was[7] - was[6] };
                    let ok = now.len() == 4 && (0..3).all(|k| near(now[k].0, was[0] + 2.0 * k as f64) && near(now[k].1 - now[k].0, 2.0)) && near(now[3].0, was[0] + 6.0) && near(now[3].1, last);
                    println!("autotest: [長さを指定] {} {was:?} → {now:?} ({}) → {}", if multicam { "境目だけ" } else { "ずらす" }, self.message, if ok { "OK" } else { "NG" });
                    doc.undo();
                    let back = spans(doc, &at.names).into_iter().flat_map(|s| [s.0, s.1]).collect::<Vec<_>>() == was;
                    println!("autotest: [長さを指定] 1 回の元に戻す → {}", if back { "OK" } else { "NG" });
                    at.stage = 4;
                    at.start = Some(Instant::now());
                }
                4 if el > 0.5 => {
                    let g = self.timeline.geom.clone().unwrap_or_default();
                    let s = spans(doc, &at.names[1..2])[0];
                    let row = doc.seq().find_clip(&at.names[1]).and_then(|(t, _)| g.row_y(&doc.seq().tracks[t].id)).unwrap_or(0.0);
                    let p = egui::pos2(g.x_of((s.0 + s.1) / 2.0), row + 12.0);
                    let press = |pressed| egui::Event::PointerButton { pos: p, button: egui::PointerButton::Secondary, pressed, modifiers: Modifiers::NONE };
                    doc.selected.clear();
                    at.play(vec![(0.1, vec![ev_move(p)], Modifiers::NONE), (0.3, vec![press(true)], Modifiers::NONE), (0.4, vec![press(false)], Modifiers::NONE)]);
                    at.stage = 5;
                }
                5 if at.script_done(0.6) => {
                    shot(at, "menu");
                    println!("autotest: [長さを指定] 右クリックで選んだもの {:?}", doc.selected);
                    // メニューを閉じてから、3 つを選んで、速度を変えて合わせる画面を開く
                    at.play(vec![(0.4, key(egui::Key::Escape, Modifiers::NONE), Modifiers::NONE), (0.5, vec![], Modifiers::NONE)]);
                    at.stage = 6;
                }
                6 if at.script_done(0.5) => {
                    doc.selected = at.names[..3].iter().flat_map(|id| doc.linked_with(id)).collect();
                    (doc.open_length, doc.open_length_fit) = (true, true);
                    at.play(vec![(0.4, vec![egui::Event::Text("2".into())], Modifiers::NONE)]);
                    at.stage = 7;
                }
                7 if at.script_done(0.6) => {
                    shot(at, "speed");
                    at.play(vec![(0.3, key(egui::Key::Enter, Modifiers::NONE), Modifiers::NONE)]);
                    at.stage = 8;
                }
                8 if at.script_done(0.6) => {
                    let clips = |doc: &Doc| at.names[..3].iter().filter_map(|id| doc.seq().find_clip(id)).map(|(t, c)| doc.seq().tracks[t].clips[c].clone()).collect::<Vec<_>>();
                    let now = clips(doc);
                    doc.undo();
                    let was = clips(doc);
                    let two = lemonteavideo_core::Rational::integer(2);
                    let ok = now.len() == 3 && now.iter().zip(&was).all(|(a, b)| a.duration == two && (a.source_in, a.source_duration()) == (b.source_in, b.source_duration()));
                    let speeds = now.iter().map(|c| speed_ui::percent_label(c.speed)).collect::<Vec<_>>();
                    println!("autotest: [長さを指定] 速度を変えて 2 秒に {speeds:?} ({}) → {}", self.message, if ok { "OK" } else { "NG" });
                    at.stage = 9;
                }
                9 => {
                    at.done.store(true, std::sync::atomic::Ordering::Release);
                    self.allow_close = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    at.stage = 10;
                }
                _ => {}
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(16));
            return;
        }
        if let Some(dir) = at.relink.clone() {
            use egui::Modifiers;
            let shot = |at: &AutoTest, tag: &str| {
                let out = at.out.with_file_name(format!("{}_{tag}.png", at.out.file_stem().unwrap_or_default().to_string_lossy()));
                ctx.request_screenshot(move |img| save_png(&out, &img));
            };
            let press = |p: egui::Pos2, button, pressed| vec![egui::Event::PointerButton { pos: p, button, pressed, modifiers: Modifiers::NONE }];
            let esc = || vec![egui::Event::Key { key: egui::Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE }];
            match at.stage {
                0 if el > 1.5 => {
                    doc.set_playing(false);
                    at.names = relink_ui::lost(&doc.editor.project);
                    println!("autotest: [場所を直す] 見つからない素材 {} 個、開いたときの窓 {} ({})", at.names.len(), self.relink.is_open(), self.message);
                    shot(at, "open");
                    at.stage = 11;
                    at.start = Some(Instant::now());
                }
                11 if el > 0.5 => {
                    self.relink.leave_project();
                    let row = at.names.first().and_then(|id| self.media.last_rects.iter().find(|r| r.0 == *id)).map(|r| r.1.center());
                    let Some(p) = row else {
                        println!("autotest: [場所を直す] 見つからない素材が一覧に見えません → NG");
                        at.stage = 9;
                        return;
                    };
                    self.media.select_many(at.names.clone());
                    let right = egui::PointerButton::Secondary;
                    at.play(vec![(0.1, vec![ev_move(p)], Modifiers::NONE), (0.3, press(p, right, true), Modifiers::NONE), (0.4, press(p, right, false), Modifiers::NONE)]);
                    at.stage = 1;
                }
                1 if at.script_done(0.6) => {
                    shot(at, "menu");
                    let (p, left) = (egui::pos2(24.0, 14.0), egui::PointerButton::Primary);
                    at.play(vec![(0.4, esc(), Modifiers::NONE), (0.6, vec![ev_move(p)], Modifiers::NONE), (0.8, press(p, left, true), Modifiers::NONE), (0.9, press(p, left, false), Modifiers::NONE)]);
                    at.stage = 2;
                }
                2 if at.script_done(0.6) => {
                    shot(at, "file");
                    at.play(vec![(0.4, esc(), Modifiers::NONE)]);
                    at.stage = 3;
                }
                3 if at.script_done(0.4) => {
                    self.relink.start(ctx, doc, &at.names, dir);
                    at.stage = 4;
                    at.start = Some(Instant::now());
                }
                4 if el > 0.8 && self.relink.found_counts().is_some() => {
                    println!("autotest: [場所を直す] 探した結果 (素材, 見つかった, チェック) {:?}", self.relink.found_counts());
                    shot(at, "list");
                    at.stage = 5;
                    at.start = Some(Instant::now());
                }
                5 if el > 0.5 => {
                    self.message = self.relink.fix(doc).unwrap_or_default();
                    self.relink.leave_project();
                    at.stage = 6;
                    at.start = Some(Instant::now());
                }
                6 if el > 2.0 => {
                    let left = relink_ui::lost(&doc.editor.project).len();
                    println!("autotest: [場所を直す] {} → 見つからない素材 {left} 個 → {}", self.message, if left < at.names.len() { "OK" } else { "NG" });
                    shot(at, "after");
                    // 2 つ目の素材の新しいファイルを、最後に 1 つ目の素材に指定する (中身の違うファイル)
                    let other = at.names.get(1).and_then(|id| doc.editor.project.media(id)).map(|m| m.path.clone());
                    at.names.push(other.unwrap_or_default());
                    at.stage = 7;
                    at.start = Some(Instant::now());
                }
                7 if el > 0.5 => {
                    doc.undo();
                    let other = at.names.pop().unwrap_or_default();
                    let back = relink_ui::lost(&doc.editor.project) == at.names;
                    println!("autotest: [場所を直す] 1 回の元に戻す → {}", if back { "OK" } else { "NG" });
                    if !other.is_empty() {
                        let r = self.relink.use_file(doc, &at.names[0], Path::new(&other));
                        println!("autotest: [場所を直す] 違うファイル {other} → {r:?}");
                    }
                    at.stage = 8;
                    at.start = Some(Instant::now());
                }
                8 if el > 0.6 => {
                    shot(at, "ask");
                    at.stage = 9;
                    at.start = Some(Instant::now());
                }
                9 if el > 0.5 => {
                    at.done.store(true, std::sync::atomic::Ordering::Release);
                    self.allow_close = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    at.stage = 10;
                }
                _ => {}
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(16));
            return;
        }
        if at.group_trim {
            use egui::{pos2, vec2};
            use lemonteavideo_core::{ClipSource, Rational, TrackKind};
            use lemonteavideo_core::command::{ClipTrim, Command};
            // (掴む映像 (何組目か), 頭か, ドラッグする秒, それぞれの組の (頭, 末尾) が動くはずの秒, 名前)
            const STEPS: [(usize, bool, f64, [(f64, f64); 3], &str); 6] = [
                (1, false, -1.5, [(0.0, -1.5); 3], "tail"),
                (0, true, 1.5, [(1.5, 0.0); 3], "head"),
                (0, false, 5.0, [(0.0, 2.0); 3], "stop"),
                // ここから、3 組を付ける
                (2, false, 1.5, [(0.0, 0.0), (0.0, 0.0), (0.0, 1.5)], "left"),
                // ここから、隣を削って伸ばす設定をオン
                (0, false, 1.5, [(0.0, 1.5), (1.5, 1.5), (1.5, 0.0)], "roll"),
                (2, true, -1.5, [(0.0, -1.5), (-1.5, -1.5), (-1.5, 0.0)], "roll_head"),
            ];
            let g = self.timeline.geom.clone().unwrap_or_default();
            // 置いた 6 つ (組ごとに映像・音声) の (トラック ID, 頭, 末尾)
            let spans = |doc: &Doc, names: &[String]| -> Vec<(String, f64, f64)> {
                let s = doc.seq();
                names.iter().filter_map(|id| s.find_clip(id)).map(|(t, c)| (s.tracks[t].id.clone(), s.tracks[t].clips[c].start.as_f64(), s.tracks[t].clips[c].end().as_f64())).collect()
            };
            let secs = |v: &[(String, f64, f64)]| v.iter().map(|s| format!("{:.3}〜{:.3}", s.1, s.2)).collect::<Vec<_>>().join(" / ");
            // memo: [今の操作, 撮る時刻, NG の数, それぞれの組の頭 (3 つ)]
            let step = at.memo.first().copied().unwrap_or(0.0) as usize;
            match at.stage {
                0 => {
                    doc.set_playing(false);
                    (doc.linked, doc.snapping, doc.roll_edit) = (true, false, false);
                    doc.selected.clear();
                    let long = |m: &&lemonteavideo_core::Media| m.info.as_ref().is_some_and(|i| i.duration >= Rational::integer(12) && i.video.as_ref().is_some_and(|v| !v.still) && i.audio.len() == 1);
                    let m = doc.editor.project.media.iter().find(long).map(|m| m.id.clone());
                    let end = doc.seq().tracks.iter().flat_map(|t| t.clips.iter()).map(|c| c.end()).max().unwrap_or(Rational::ZERO);
                    let t = doc.snap(end.as_f64() + 2.0);
                    let sid = doc.seq_id.clone();
                    at.names.clear();
                    // 4 秒ずつ、2 秒空けて。素材は 2 秒の所から
                    for at0 in [0, 6, 12].map(|d| t + Rational::integer(d)) {
                        let before: Vec<String> = doc.seq().tracks.iter().flat_map(|t| t.clips.iter()).map(|c| c.id.clone()).collect();
                        let r = m.clone().ok_or_else(|| "12 秒より長い、映像と音声のある素材がありません".to_string()).and_then(|m| doc.place_at(ClipSource::Media { media_id: m, stream_index: None }, at0, None).map(|_| ()));
                        let s = doc.seq().clone();
                        let mut new: Vec<(TrackKind, String)> = s.tracks.iter().flat_map(|t| t.clips.iter().map(|c| (t.kind, c.id.clone()))).filter(|x| !before.contains(&x.1)).collect();
                        new.sort_by_key(|x| x.0 != TrackKind::Video);
                        let trims = new.iter().map(|x| ClipTrim { clip_id: x.1.clone(), start: Some(at0), source_in: Some(Rational::integer(2)), duration: Some(Rational::integer(4)) }).collect();
                        let r = r.and_then(|_| doc.apply(Command::TrimClips { timeline_id: sid.clone(), trims }).map(|_| ()));
                        if r.is_err() || new.len() != 2 {
                            println!("autotest: [複数のトリム] 素材を置けません: {r:?} {new:?} → NG");
                            at.done.store(true, std::sync::atomic::Ordering::Release);
                            self.allow_close = true;
                            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                            return;
                        }
                        at.names.extend(new.into_iter().map(|x| x.1));
                    }
                    self.timeline.probe_ids = at.names.clone();
                    at.memo = vec![0.0, 0.0, 0.0, t.as_f64(), t.as_f64() + 6.0, t.as_f64() + 12.0];
                    doc.px_per_sec = 60.0;
                    doc.view_start = t.as_f64() - 3.0;
                    doc.seek(t.as_f64() + 0.5);
                    at.stage = 1;
                    at.start = Some(Instant::now());
                }
                1 if el > 0.7 && step < STEPS.len() => {
                    let (k, head, d, _, tag) = STEPS[step];
                    if tag == "left" {
                        let trims = (2..6)
                            .map(|n| {
                                at.memo[3 + n / 2] = at.memo[3] + (n / 2) as f64 * 4.0;
                                ClipTrim { clip_id: at.names[n].clone(), start: Some(doc.snap(at.memo[3 + n / 2])), source_in: None, duration: None }
                            })
                            .collect();
                        let sid = doc.seq_id.clone();
                        println!("autotest: [複数のトリム] 3 組を付ける {:?}", doc.apply(Command::TrimClips { timeline_id: sid, trims }).map(|_| ()));
                    }
                    doc.roll_edit = tag.starts_with("roll");
                    doc.selected = at.names.clone();
                    let s = &spans(doc, &at.names)[k * 2];
                    let a = pos2(if head { g.x_of(s.1) + 3.0 } else { g.x_of(s.2) - 3.0 }, g.row_y(&s.0).unwrap_or(0.0) + 12.0);
                    let mut v = long_drag(0.0, a, a + vec2((d * g.px_per_sec) as f32, 0.0), 0.0);
                    let rel = v.pop().unwrap();
                    at.memo[1] = rel.0 + 0.6;
                    v.push((rel.0 + 1.2, rel.1, rel.2));
                    at.play(v);
                    at.stage = 2;
                }
                // 掴んだまま: 描いた枠の両端が、動くはずの所にあるか
                2 if at.script.len() == 1 && at.script_t0.is_some_and(|t| t.elapsed().as_secs_f64() > at.memo[1]) => {
                    let (.., want, tag) = STEPS[step];
                    let base = spans(doc, &at.names);
                    let bad: Vec<String> = at
                        .names
                        .iter()
                        .enumerate()
                        .filter_map(|(k, id)| {
                            let r = self.timeline.probe_rects.iter().find(|(x, _)| x == id).map(|x| (x.1.left(), x.1.right()));
                            let w = (g.x_of(base[k].1 + want[k / 2].0), g.x_of(base[k].2 + want[k / 2].1));
                            r.is_none_or(|r| (r.0 - w.0).abs() > 1.5 || (r.1 - w.1).abs() > 1.5).then(|| format!("{k}: 描いた {r:?} / 期待 {w:?}"))
                        })
                        .collect();
                    println!("autotest: [複数のトリム] {tag}: 掴んでいる間の枠 → {}", if bad.is_empty() { "OK".to_string() } else { format!("NG {bad:?}") });
                    at.memo[2] += (!bad.is_empty()) as u8 as f64;
                    let out = at.out.with_file_name(format!("{}_{tag}.png", at.out.file_stem().unwrap_or_default().to_string_lossy()));
                    ctx.request_screenshot(move |img| save_png(&out, &img));
                    at.stage = 3;
                }
                // 離したあと: 動くはずの所にあるか、1 回の元に戻すで全部戻るか
                3 if at.script_done(0.4) => {
                    let (.., want, tag) = STEPS[step];
                    let after = spans(doc, &at.names);
                    doc.undo();
                    let base = spans(doc, &at.names);
                    let near = |a: f64, b: f64| (a - b).abs() < 1e-6;
                    let ok = after.len() == 6 && (0..6).all(|k| near(after[k].1 - base[k].1, want[k / 2].0) && near(after[k].2 - base[k].2, want[k / 2].1));
                    let back = base.len() == 6 && (0..6).all(|k| near(base[k].1, at.memo[3 + k / 2]) && near(base[k].2 - base[k].1, 4.0));
                    println!("autotest: [複数のトリム] {tag}: 離したあと {} ({}) → {} / 1 回の元に戻す {} → {}", secs(&after), self.message, if ok { "OK" } else { "NG" }, secs(&base), if back { "OK" } else { "NG" });
                    at.memo[2] += (!ok) as u8 as f64 + (!back) as u8 as f64;
                    at.memo[0] += 1.0;
                    at.stage = 1;
                    at.start = Some(Instant::now());
                }
                1 if el > 0.7 => {
                    // 付けた分と、置いて長さを決めた 3 組を戻す (保存はしない)
                    for _ in 0..7 {
                        doc.undo();
                    }
                    println!("autotest: [複数のトリム] 残ったクリップ {} 個、NG {} 件", spans(doc, &at.names).len(), at.memo[2]);
                    self.timeline.probe_ids.clear();
                    at.done.store(true, std::sync::atomic::Ordering::Release);
                    self.allow_close = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    at.stage = 9;
                }
                _ => {}
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(16));
            return;
        }
        if at.release {
            use egui::{pos2, vec2};
            let g = self.timeline.geom.clone().unwrap_or_default();
            let s = doc.seq().clone();
            let Some(vt) = s.tracks.iter().rev().find(|t| t.kind == lemonteavideo_core::TrackKind::Video && !t.clips.is_empty()).cloned() else {
                println!("autotest: [離した直後] 映像のクリップがありません");
                at.done.store(true, std::sync::atomic::Ordering::Release);
                self.allow_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                return;
            };
            let vy = g.row_y(&vt.id).unwrap_or(0.0) + 10.0;
            // memo: [段 (0 = 移動 / 1 = トリム), 離す前の確定の回数, 離す前の版, 元の頭, 元の終わり, 狂った数]
            let shot = |ctx: &egui::Context, at: &AutoTest, tag: &str| {
                let out = at.out.with_file_name(format!("{}_{tag}.png", at.out.file_stem().unwrap_or_default().to_string_lossy()));
                ctx.request_screenshot(move |img| save_png(&out, &img));
            };
            // 前のフレームで描いた枠を、元の位置・新しい位置と比べる (k: 離したフレームから何フレーム目)
            let check = |doc: &Doc, at: &AutoTest, rect: Option<egui::Rect>, k: u32| -> bool {
                let trim = at.memo[0] >= 1.0;
                let now = at.names.first().and_then(|id| doc.seq().find_clip(id)).map(|(ti, ci)| {
                    let c = &doc.seq().tracks[ti].clips[ci];
                    (c.start.as_f64(), c.end().as_f64())
                });
                let Some((ns, ne)) = now else {
                    println!("autotest: [離した直後] クリップが見つかりません");
                    return false;
                };
                let (want, old, got) = if trim { (g.x_of(ne), g.x_of(at.memo[4]), rect.map(|r| r.right())) } else { (g.x_of(ns), g.x_of(at.memo[3]), rect.map(|r| r.left())) };
                let ok = got.is_some_and(|x| (x - want).abs() < 1.5 && (x - old).abs() > 5.0);
                println!(
                    "autotest: [離した直後] {} {k} フレーム目: 描いた{} {:?} / 新しい位置 {want:.1} / 元の位置 {old:.1} → {}",
                    if trim { "トリム" } else { "移動" },
                    if trim { "右端" } else { "左端" },
                    got.map(|x| (x * 10.0).round() / 10.0),
                    if ok { "OK" } else { "元の位置に描かれた (NG)" }
                );
                ok
            };
            match at.stage {
                0 => {
                    doc.set_playing(false);
                    doc.seek(0.0);
                    doc.selected.clear();
                    at.stage = 1;
                    at.memo = vec![0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
                    at.start = Some(Instant::now());
                }
                1 if el > 1.0 => {
                    // 後ろが空いている最後のクリップ (前のクリップと接していると、右へ動かすと重なって断られる)
                    let c = vt.clips.iter().max_by_key(|c| c.start).unwrap();
                    let trim = at.memo[0] >= 1.0;
                    println!("autotest: [離した直後] {} {} {:.3}〜{:.3}", vt.name, c.id, c.start.as_f64(), c.end().as_f64());
                    let v = if trim {
                        let pa = pos2(g.x_of(c.end().as_f64()) - 3.0, vy);
                        long_drag(0.0, pa, pa - vec2((0.5 * g.px_per_sec) as f32, 0.0), 0.0)
                    } else {
                        let pa = pos2(g.x_of((c.start.as_f64() + c.end().as_f64()) / 2.0), vy);
                        long_drag(0.0, pa, pa + vec2((1.4 * g.px_per_sec) as f32, 0.0), 0.0)
                    };
                    at.play(v);
                    at.names = vec![c.id.clone()];
                    self.timeline.probe = Some(c.id.clone());
                    at.memo[1] = self.timeline.releases as f64;
                    at.memo[2] = doc.revision() as f64;
                    at.memo[3] = c.start.as_f64();
                    at.memo[4] = c.end().as_f64();
                    at.stage = 2;
                }
                // 離すイベントはこのフレームの入力に入った (このフレームのタイムラインが確定する): このフレームを撮る
                2 if at.script.is_empty() => {
                    shot(ctx, at, if at.memo[0] >= 1.0 { "trim0" } else { "move0" });
                    at.stage = 3;
                }
                3 => {
                    if self.timeline.releases as f64 != at.memo[1] + 1.0 {
                        println!("autotest: [離した直後] 前のフレームで離していません (確定 {} 回)", self.timeline.releases as f64 - at.memo[1]);
                        at.memo[5] += 1.0;
                    }
                    if doc.revision() as f64 == at.memo[2] {
                        println!("autotest: [離した直後] 変更されていません ({})", self.message);
                        at.memo[5] += 1.0;
                    }
                    if !check(doc, at, self.timeline.probe_rect, 0) {
                        at.memo[5] += 1.0;
                    }
                    shot(ctx, at, if at.memo[0] >= 1.0 { "trim1" } else { "move1" });
                    at.stage = 4;
                }
                4 => {
                    if !check(doc, at, self.timeline.probe_rect, 1) {
                        at.memo[5] += 1.0;
                    }
                    at.stage = 5;
                    at.start = Some(Instant::now());
                }
                5 if el > 0.5 => {
                    if doc.revision() as f64 != at.memo[2] {
                        doc.undo();
                    }
                    if at.memo[0] < 1.0 {
                        at.memo[0] = 1.0;
                        at.stage = 1;
                        at.start = Some(Instant::now());
                    } else {
                        println!("autotest: [離した直後] {}", if at.memo[5] == 0.0 { "すべて OK".to_string() } else { format!("NG {} 件", at.memo[5]) });
                        self.timeline.probe = None;
                        at.stage = 6;
                        at.done.store(true, std::sync::atomic::Ordering::Release);
                        self.allow_close = true;
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                }
                _ => {}
            }
            ctx.request_repaint();
            return;
        }
        if at.swap {
            use egui::pos2;
            let g = self.timeline.geom.clone().unwrap_or_default();
            let s = doc.seq().clone();
            let vt = s.tracks.iter().find(|t| t.kind == lemonteavideo_core::TrackKind::Video && t.clips.len() >= 2).cloned();
            let Some(vt) = vt else {
                println!("autotest: [入れ替え] クリップが 2 つ以上ある映像トラックがありません");
                at.done.store(true, std::sync::atomic::Ordering::Release);
                self.allow_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                return;
            };
            let show = |doc: &Doc, ids: &[String]| {
                for id in ids {
                    if let Some((ti, ci)) = doc.seq().find_clip(id) {
                        let t = &doc.seq().tracks[ti];
                        let c = &t.clips[ci];
                        let src = match &c.source {
                            lemonteavideo_core::ClipSource::Sequence { angle_id, .. } => format!("アングル {angle_id:?}"),
                            lemonteavideo_core::ClipSource::Media { media_id, .. } => format!("素材 {media_id}"),
                            _ => String::new(),
                        };
                        println!("autotest:   {} {} {:.2}〜{:.2} 素材の頭 {:.3} {src} 表示 {}", t.name, c.id, c.start.as_f64(), c.end().as_f64(), c.source_in.as_f64(), crate::state::clip_label(&doc.editor.project, &c.source));
                    }
                }
            };
            match at.stage {
                0 => {
                    doc.set_playing(false);
                    doc.seek(0.0);
                    doc.selected.clear();
                    at.stage = 1;
                    at.start = Some(Instant::now());
                }
                1 if el > 1.0 => {
                    let (a, b) = (&vt.clips[0], &vt.clips[1]);
                    let mut ids = doc.linked_with(&a.id);
                    ids.extend(doc.linked_with(&b.id));
                    println!("autotest: [入れ替え] 前");
                    show(doc, &ids);
                    at.names = ids;
                    let vy = g.row_y(&vt.id).unwrap_or(0.0);
                    let pa = pos2(g.x_of((a.start.as_f64() + a.end().as_f64()) / 2.0), vy);
                    let pb = pos2(g.x_of((b.start.as_f64() + b.end().as_f64()) / 2.0), vy);
                    // 相手の上で少し止めてから離す (止めている間に画面を撮る)
                    let mut v = long_drag(0.0, pa, pb, 0.0);
                    let rel = v.pop().unwrap();
                    v.push((rel.0 + 1.0, rel.1, rel.2));
                    at.play(v);
                    at.memo = vec![rel.0 + 0.5];
                    at.stage = 2;
                }
                2 if at.script.len() == 1 && at.script_t0.is_some_and(|t| t.elapsed().as_secs_f64() > at.memo[0]) => {
                    // 離す直前に画面を撮る (入れ替える相手の枠)
                    let out = at.out.with_file_name(format!("{}_drag.png", at.out.file_stem().unwrap_or_default().to_string_lossy()));
                    ctx.request_screenshot(move |img| save_png(&out, &img));
                    at.stage = 3;
                }
                3 if at.script_done(0.5) => {
                    println!("autotest: [入れ替え] 後 ({})", self.message);
                    show(doc, &at.names);
                    at.stage = 4;
                    at.start = Some(Instant::now());
                }
                4 if el > 0.5 => {
                    let out = at.out.clone();
                    ctx.request_screenshot(move |img| save_png(&out, &img));
                    at.stage = 5;
                    at.start = Some(Instant::now());
                }
                5 if el > 1.0 => {
                    // 入れ替えを戻し、1 つ目を 2 つ目の後ろ半分へ Ctrl を押しながらドラッグ: 2 つ目の後ろにぴったり付く
                    doc.undo();
                    doc.selected.clear();
                    let s = doc.seq().clone();
                    let vt = s.tracks.iter().find(|t| t.id == vt.id).unwrap();
                    // 相手: 2 つ目 (後ろが空いていなければ重なるので置かない)。--autotest-swap-other なら別の映像トラックの最初のクリップ
                    let other = s.tracks.iter().find(|t| t.kind == lemonteavideo_core::TrackKind::Video && t.id != vt.id && !t.clips.is_empty() && std::env::args().any(|a| a == "--autotest-swap-other"));
                    let (a, b) = (&vt.clips[0], other.map(|t| &t.clips[0]).unwrap_or(&vt.clips[1]));
                    let by = g.row_y(&other.map(|t| t.id.clone()).unwrap_or(vt.id.clone())).unwrap_or(0.0);
                    println!("autotest: [くっつける] 前 (相手 {} {:.2}〜{:.2})", b.id, b.start.as_f64(), b.end().as_f64());
                    show(doc, &at.names);
                    let vy = g.row_y(&vt.id).unwrap_or(0.0);
                    let pa = pos2(g.x_of((a.start.as_f64() + a.end().as_f64()) / 2.0), vy);
                    let pb = pos2(g.x_of(b.start.as_f64() + (b.end().as_f64() - b.start.as_f64()) * 0.8), by);
                    let mut v = long_drag(0.0, pa, pb, 0.0);
                    // 押すときは何も押さず、動かし始めてから Ctrl
                    for e in v.iter_mut().skip(2) {
                        e.2 = egui::Modifiers::CTRL;
                    }
                    // --autotest-swap-alt: Alt を押しながら掴んで、リンクしている音声を置いたまま映像だけ動かす
                    if std::env::args().any(|a| a == "--autotest-swap-alt") {
                        // 掴んだと判定されるのは少し動かしてからなので、動かし始めも Alt のまま
                        for e in v.iter_mut().skip(1).take(4) {
                            e.2 = egui::Modifiers::ALT;
                        }
                    }
                    let rel = v.pop().unwrap();
                    v.push((rel.0 + 1.0, rel.1, rel.2));
                    at.play(v);
                    at.memo = vec![rel.0 + 0.5];
                    at.stage = 6;
                }
                6 if at.script.len() == 1 && at.script_t0.is_some_and(|t| t.elapsed().as_secs_f64() > at.memo[0]) => {
                    let out = at.out.with_file_name(format!("{}_attach.png", at.out.file_stem().unwrap_or_default().to_string_lossy()));
                    ctx.request_screenshot(move |img| save_png(&out, &img));
                    at.stage = 7;
                }
                7 if at.script_done(0.5) => {
                    println!("autotest: [くっつける] 後 ({})", self.message);
                    show(doc, &at.names);
                    doc.undo();
                    at.stage = 8;
                    at.start = Some(Instant::now());
                }
                8 if el > 1.0 => {
                    at.done.store(true, std::sync::atomic::Ordering::Release);
                    self.allow_close = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                _ => {}
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(16));
            return;
        }
        if at.input {
            use egui::{Modifiers, pos2};
            let g = self.timeline.geom.clone().unwrap_or_default();
            let s = doc.seq().clone();
            let vt = s.tracks.iter().rev().find(|t| t.kind == lemonteavideo_core::TrackKind::Video && !t.clips.is_empty()).cloned();
            let bottom = s.tracks.iter().rev().filter(|t| !t.clips.is_empty()).find(|t| t.kind == lemonteavideo_core::TrackKind::Audio).or(vt.as_ref()).cloned();
            let (Some(vt), Some(bottom)) = (vt, bottom) else {
                println!("autotest: 映像のクリップがありません");
                at.done.store(true, std::sync::atomic::Ordering::Release);
                self.allow_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                return;
            };
            let vy = g.row_y(&vt.id).unwrap_or(0.0);
            let by = g.row_y(&bottom.id).unwrap_or(0.0);
            let here = vt.clips.iter().find(|c| c.start.as_f64() <= 8.0 && 8.0 < c.end().as_f64()).unwrap_or(&vt.clips[0]);
            let mid = |c: &lemonteavideo_core::Clip| (c.start.as_f64() + c.end().as_f64()) / 2.0;
            let count = |doc: &Doc| doc.seq().tracks.iter().map(|t| t.clips.len()).sum::<usize>();
            let shift = Modifiers::SHIFT;
            let ctrl = Modifiers::COMMAND;
            match at.stage {
                0 => {
                    doc.set_playing(false);
                    doc.seek(8.0);
                    doc.selected.clear();
                    at.stage = 1;
                    at.start = Some(Instant::now());
                }
                1 if el > 1.0 => {
                    for t in &s.tracks {
                        for c in &t.clips {
                            println!("autotest:   {} {} {:.2}〜{:.2} {}", t.name, c.id, c.start.as_f64(), c.end().as_f64(), state::clip_label(&doc.editor.project, &c.source));
                        }
                    }
                    // ホイール (何も押さない): 横に移動
                    at.memo = vec![g.view_start, g.px_per_sec];
                    let p = pos2(g.x_of(8.0), vy);
                    at.play(vec![(0.0, vec![ev_move(p)], Modifiers::NONE), (0.3, ev_wheel(-1.0, Modifiers::NONE), Modifiers::NONE)]);
                    at.stage = 2;
                }
                2 if at.script_done(0.4) => {
                    let w = self.timeline.area_w as f64;
                    println!(
                        "autotest: [ホイール] 左端 {:.3} → {:.3} 秒 (期待 +{:.3})、拡大 {:.2} → {:.2} (変わらないこと)",
                        at.memo[0],
                        g.view_start,
                        w * 0.1 / at.memo[1],
                        at.memo[1],
                        g.px_per_sec
                    );
                    // Ctrl+ホイール: 再生位置 (8 秒) を中心に拡大
                    at.memo = vec![g.x_of(doc.position()) as f64, g.px_per_sec];
                    let ctrl = Modifiers { ctrl: true, command: true, ..Modifiers::NONE };
                    at.play(vec![(0.0, ev_wheel(1.0, ctrl), ctrl), (0.1, vec![], Modifiers::NONE)]);
                    at.stage = 3;
                }
                3 if at.script_done(0.4) => {
                    println!(
                        "autotest: [Ctrl+ホイール] 拡大 {:.2} → {:.2} (期待 x{:.2})、再生位置の画面の x {:.1} → {:.1} (変わらないこと)",
                        at.memo[1],
                        g.px_per_sec,
                        self.prefs.wheel_zoom_step,
                        at.memo[0],
                        g.x_of(doc.position())
                    );
                    // キーフレームの行の上でのホイール: 再生位置 (8 秒) の映像のクリップの行を開き、映像の区画を広げる
                    let mut st = s.settings.clone();
                    st.edit_extended = true;
                    let r = doc.apply(lemonteavideo_core::Command::SetTimelineSettings { timeline_id: doc.seq_id.clone(), settings: st, adjust: None }).map(|_| ());
                    self.timeline.kf.toggle(&s, &here.id);
                    self.timeline.kf.reveal = Some(vt.id.clone());
                    at.memo = vec![self.timeline.split as f64, 0.0];
                    self.timeline.split = 0.85;
                    println!("autotest: 編集拡張を ON {r:?}");
                    at.stage = 200;
                    at.start = Some(Instant::now());
                }
                // 200・202: 行・値のグラフの上でホイールを回す / 201・203: 結果を出して撮る
                200 | 202 if el > 0.5 => {
                    let row = g.rows.iter().find(|r| r.0 == vt.id).cloned().unwrap_or_default();
                    let y = if at.stage == 200 { row.1 + row.2 + keyframe_ui::HEAD_H + keyframe_ui::LANE_H / 2.0 } else { g.bottom + 80.0 };
                    let seen = at.stage == 202 || g.sections.first().is_some_and(|s| y < s.1);
                    println!("autotest: [ホイール: {}] 見えている {seen} (true になること)", if at.stage == 200 { "値の行" } else { "値のグラフ" });
                    let p = pos2(g.x_of(8.0), y);
                    at.memo[1] = g.view_start;
                    at.play(vec![(0.0, vec![ev_move(p)], Modifiers::NONE), (0.3, ev_wheel(-1.0, Modifiers::NONE), Modifiers::NONE)]);
                    at.stage += 1;
                }
                201 | 203 if at.script_done(0.4) => {
                    let lane = at.stage == 201;
                    println!("autotest: [ホイール: {}] 左端 {:.3} → {:.3} 秒 (進むこと)", if lane { "値の行" } else { "値のグラフ" }, at.memo[1], g.view_start);
                    let out = at.out.with_file_name(format!("{}_wheel_{}.png", at.out.file_stem().unwrap_or_default().to_string_lossy(), if lane { "lane" } else { "graph" }));
                    ctx.request_screenshot(move |img| save_png(&out, &img));
                    at.stage = if lane { 204 } else { 205 };
                    at.start = Some(Instant::now());
                }
                204 if el > 0.5 => {
                    self.timeline.kf.graph = Some((here.id.clone(), lemonteavideo_core::keyframe::Param::X.into()));
                    at.stage = 202;
                    at.start = Some(Instant::now());
                }
                205 if el > 0.5 => {
                    self.timeline.kf = Default::default();
                    self.timeline.split = at.memo[0] as f32;
                    doc.undo();
                    doc.zoom_to_fit(self.timeline.area_w as f64);
                    at.stage = 4;
                    at.start = Some(Instant::now());
                }
                4 if el > 0.4 => {
                    // クリック → Shift+クリック (別のトラック): 範囲
                    let a = &vt.clips[0];
                    let b = &bottom.clips[bottom.clips.len().min(3) - 1];
                    let mut v = click_at(0.0, pos2(g.x_of(mid(a)), vy), Modifiers::NONE);
                    v.extend(click_at(0.4, pos2(g.x_of(mid(b)), by), shift));
                    v.push((0.6, vec![], Modifiers::NONE));
                    at.play(v);
                    at.stage = 5;
                }
                5 if at.script_done(0.4) => {
                    println!("autotest: [Shift+クリック] {} 個を選択 {:?}", doc.selected.len(), doc.selected);
                    // Ctrl+クリック: 追加
                    let c = vt.clips.last().unwrap();
                    at.memo = vec![doc.selected.len() as f64];
                    let mut v = click_at(0.0, pos2(g.x_of(mid(c).min(g.view_start + self.timeline.area_w as f64 / g.px_per_sec - 1.0)), vy), ctrl);
                    v.push((0.2, vec![], Modifiers::NONE));
                    at.play(v);
                    at.stage = 6;
                }
                6 if at.script_done(0.4) => {
                    println!("autotest: [Ctrl+クリック] {} → {} 個", at.memo[0], doc.selected.len());
                    // 長押ししてからドラッグ: 待った長さに関係なくクリップを動かす (範囲選択にしない)。
                    // 前の手順で選んだものを外して、掴んだクリップだけを動かす (3 つ目のクリップの上で離すので、位置が入れ替わる)
                    doc.selected.clear();
                    let a = &vt.clips[0];
                    let c = &vt.clips[vt.clips.len().min(3) - 1];
                    at.memo = vec![a.start.as_f64(), count(doc) as f64];
                    at.play(long_drag(0.0, pos2(g.x_of(a.start.as_f64() + 0.5), vy - 8.0), pos2(g.x_of(mid(c)), vy + 8.0), 0.7));
                    at.stage = 7;
                }
                7 if at.script.len() == 1 && at.memo.len() == 2 => {
                    // 離す直前に画面を撮る (動かしている所。枠は出ない)
                    let out = at.out.with_file_name(format!("{}_long_drag.png", at.out.file_stem().unwrap_or_default().to_string_lossy()));
                    ctx.request_screenshot(move |img| save_png(&out, &img));
                    at.memo.push(1.0);
                }
                7 if at.script_done(0.4) => {
                    // 掴んだクリップ (選択に入っている) の位置で見る (入れ替わると、トラックの 1 つ目は別のクリップになる)
                    let grabbed = doc.selected.iter().find_map(|id| vt.clips.iter().find(|c| c.id == *id)).map(|c| c.start.as_f64());
                    let moved = grabbed.is_some_and(|t| t != at.memo[0]) && count(doc) as f64 == at.memo[1];
                    println!("autotest: [長押しからドラッグ] {} 個を選択 {:?}、クリップが動いた {moved} (動けば正しい)", doc.selected.len(), doc.selected);
                    if moved {
                        doc.undo();
                    }
                    // 当たり判定: クリップの頭から 8 画素内側 (前は 7 画素までが端だった)
                    let c = &vt.clips[1];
                    at.memo = vec![];
                    at.play(vec![(0.0, vec![ev_move(pos2(g.x_of(c.start.as_f64()) + 8.0, vy))], Modifiers::NONE), (0.2, vec![], Modifiers::NONE)]);
                    at.stage = 8;
                }
                8 if at.script_done(0.3) => {
                    println!("autotest: [当たり判定] クリップの頭から 8 画素内側のカーソル {:?} (ResizeHorizontal なら端)", self.last_cursor);
                    // 細いクリップ: 中央は移動 (端と取り合わない)
                    let c = &vt.clips[1];
                    let w = (c.duration.as_f64() * g.px_per_sec) as f32;
                    println!("autotest:   クリップの幅 {w:.0} 画素");
                    // マーカー: 9 画素離れた所をクリック (前は 7 画素まで)
                    doc.seek(17.0);
                    let _ = doc.add_marker();
                    doc.seek(8.0);
                    doc.selected_markers.clear();
                    let mut v = click_at(0.0, pos2(g.x_of(17.0) + 9.0, g.ruler_y()), Modifiers::NONE);
                    v.push((0.2, vec![], Modifiers::NONE));
                    at.play(v);
                    at.stage = 9;
                }
                9 if at.script_done(0.4) => {
                    println!("autotest: [当たり判定] マーカーから 9 画素の所のクリックでマーカーを選択 {:?}、再生位置 {:.2} (8.00 のままならマーカーを優先)", doc.selected_markers, doc.position());
                    // アングルの切り替え (停止中): クリップ全体、カットは入らない
                    let n0 = count(doc);
                    let c = &vt.clips[1];
                    doc.seek(mid(c));
                    let r = doc.switch_angle(2);
                    let after = doc.seq().track(&vt.id).map(|t| t.clips[1].clone()).unwrap();
                    println!("autotest: [停止中の切り替え] {r:?} クリップ {n0} → {}、{:.2}〜{:.2} {}", count(doc), after.start.as_f64(), after.end().as_f64(), state::clip_label(&doc.editor.project, &after.source));
                    // 環境設定で前の動き: 停止中もカットを入れる
                    doc.angle_cut_when_stopped = true;
                    let c = &vt.clips[2];
                    doc.seek(mid(c));
                    let n1 = count(doc);
                    let r = doc.switch_angle(0);
                    println!("autotest: [停止中の切り替え・カットを入れる設定] {r:?} クリップ {n1} → {}", count(doc));
                    doc.angle_cut_when_stopped = self.prefs.multicam_cut_when_stopped;
                    // 再生中: カットを入れる
                    let c = &vt.clips[0];
                    doc.seek(mid(c));
                    doc.set_playing(true);
                    let n2 = count(doc);
                    let r = doc.switch_angle(1);
                    doc.set_playing(false);
                    println!("autotest: [再生中の切り替え] {r:?} クリップ {n2} → {}", count(doc));
                    // 素材パネル: 左の余白で長く押してからドラッグ (範囲選択)。乗せた所で画面を撮る
                    let rows: Vec<(String, egui::Rect)> = self.media.last_rects.iter().filter(|(id, _)| doc.editor.project.media(id).is_some()).cloned().collect();
                    if rows.len() >= 3 {
                        at.memo = vec![];
                        let at_margin = |r: egui::Rect| pos2(r.left() - 8.0, r.center().y);
                        let mut v = vec![(0.0, vec![ev_move(at_margin(rows[0].1))], Modifiers::NONE)];
                        v.extend(long_drag(1.2, at_margin(rows[0].1), at_margin(rows[2].1), 0.7));
                        at.play(v);
                    } else {
                        println!("autotest: 素材が 3 つ未満");
                    }
                    at.stage = 10;
                }
                10 if at.memo.is_empty() && el > 0.9 && !at.script_done(0.0) => {
                    let out = at.out.with_file_name(format!("{}_media_margin.png", at.out.file_stem().unwrap_or_default().to_string_lossy()));
                    ctx.request_screenshot(move |img| save_png(&out, &img));
                    at.memo.push(1.0);
                }
                10 if at.script_done(0.4) => {
                    println!("autotest: [素材パネル 左の余白からドラッグ] {:?} (3 個になること)", self.media.selected());
                    let rows: Vec<(String, egui::Rect)> = self.media.last_rects.iter().filter(|(id, _)| doc.editor.project.media(id).is_some()).cloned().collect();
                    let all = self.media.last_rects.clone();
                    // クリック → Shift+クリック (タイムラインの行から最後の素材まで)
                    let mut v = click_at(0.0, all[0].1.center(), Modifiers::NONE);
                    v.extend(click_at(0.4, rows.last().unwrap().1.center(), shift));
                    v.extend(click_at(0.8, rows[1].1.center(), ctrl));
                    v.push((1.0, vec![], Modifiers::NONE));
                    at.play(v);
                    at.stage = 11;
                }
                11 if at.script_done(0.4) => {
                    println!("autotest: [素材パネル クリック → Shift+クリック → Ctrl+クリック] {:?}", self.media.selected());
                    // すぐにドラッグ (長押しなし): 今までどおりクリップを動かす
                    let c = vt.clips.last().unwrap();
                    let a = pos2(g.x_of(c.start.as_f64() + 2.0), vy);
                    at.memo = vec![c.start.as_f64()];
                    at.play(long_drag(0.0, a, a + egui::vec2(60.0, 0.0), 0.05));
                    at.stage = 12;
                }
                12 if at.script_done(0.4) => {
                    let c = doc.seq().track(&vt.id).and_then(|t| t.clips.last()).map(|c| c.start.as_f64()).unwrap_or(0.0);
                    println!("autotest: [すぐにドラッグ] クリップの頭 {:.2} → {:.2} 秒 (動けば今までどおり)", at.memo[0], c);
                    doc.undo();
                    // 空いた所 (映像の区画の上の方) からのドラッグ: 長押しなしで範囲選択
                    doc.selected.clear();
                    let c = &vt.clips[vt.clips.len().min(3) - 1];
                    let from = pos2(g.x_of(vt.clips[0].start.as_f64() + 0.5), g.sections[0].0 + 3.0);
                    at.memo = vec![doc.position()];
                    at.play(long_drag(0.0, from, pos2(g.x_of(mid(c)), by), 0.05));
                    at.stage = 13;
                }
                13 if at.script.len() == 1 && at.memo.len() == 1 => {
                    let out = at.out.with_file_name(format!("{}_drag_select.png", at.out.file_stem().unwrap_or_default().to_string_lossy()));
                    ctx.request_screenshot(move |img| save_png(&out, &img));
                    at.memo.push(1.0);
                }
                13 if at.script_done(0.4) => {
                    println!("autotest: [空いた所からドラッグ] {} 個を選択、再生位置 {:.2} → {:.2} (動かないこと)", doc.selected.len(), at.memo[0], doc.position());
                    // 音声の区画の縦スクロールバー: つまみの下端を 60 画素上へ → 音声のトラックが高くなる
                    let x = g.right + 7.0;
                    let (a0, a1) = g.sections[1];
                    let ah = g.rows.iter().find(|r| r.0 == bottom.id).map(|r| r.2).unwrap_or(0.0);
                    at.memo = vec![ah as f64, g.px_per_sec];
                    let _ = a0;
                    at.play(long_drag(0.0, pos2(x, a1 - 3.0), pos2(x, a1 - 63.0), 0.05));
                    at.stage = 14;
                }
                14 if at.script_done(0.4) => {
                    let ah = g.rows.iter().find(|r| r.0 == bottom.id).map(|r| r.2).unwrap_or(0.0);
                    println!("autotest: [縦のスクロールバーの端] 音声のトラックの高さ {:.0} → {:.0}", at.memo[0], ah);
                    // 横のスクロールバー: つまみの右端を 200 画素左へ → 拡大
                    let y = g.bottom + 7.0;
                    // つまみの右端（スクロールバーの中の位置: 全体の長さに対する表示の終わり）
                    let view_end = g.view_start + self.timeline.area_w as f64 / g.px_per_sec;
                    let total = (doc.duration().max(view_end) * 1.05).max(10.0);
                    let x1 = g.area_left + (view_end / total) as f32 * (g.right - g.area_left) - 2.0;
                    at.memo = vec![g.px_per_sec, g.view_start, (doc.position() - g.view_start) * g.px_per_sec];
                    at.play(long_drag(0.0, pos2(x1, y), pos2(x1 - 200.0, y), 0.05));
                    at.stage = 15;
                }
                15 if at.script_done(0.4) => {
                    println!(
                        "autotest: [横のスクロールバーの端] 拡大 {:.2} → {:.2}、左端 {:.2} → {:.2}、再生位置の画面上の位置 {:.0} → {:.0} (動かないこと)",
                        at.memo[0],
                        g.px_per_sec,
                        at.memo[1],
                        g.view_start,
                        at.memo[2],
                        (doc.position() - g.view_start) * g.px_per_sec
                    );
                    // 素材パネル: 一覧の下の空いた所から、2 つ目の素材の行までドラッグ (長押しなし) → 枠に掛かる行を選ぶ
                    let rows: Vec<(String, egui::Rect)> = self.media.last_rects.iter().filter(|(id, _)| doc.editor.project.media(id).is_some()).cloned().collect();
                    let view = self.media.last_view.unwrap_or(egui::Rect::NOTHING);
                    let below = rows.last().map(|r| r.1.bottom() + 15.0).unwrap_or(0.0);
                    if rows.len() >= 2 && below < view.bottom() - 2.0 {
                        let r0 = rows[0].1;
                        at.play(long_drag(0.0, pos2(r0.right() - 30.0, below), pos2(r0.left() + 60.0, rows[1].1.center().y), 0.05));
                    } else {
                        println!("autotest: 素材パネルの下に空いた所がない ({below:.0} / {:.0})", view.bottom());
                    }
                    at.memo = vec![rows.len() as f64];
                    at.stage = 30;
                }
                30 if at.script.len() == 1 && at.memo.len() == 1 => {
                    let out = at.out.with_file_name(format!("{}_media_drag_select.png", at.out.file_stem().unwrap_or_default().to_string_lossy()));
                    ctx.request_screenshot(move |img| save_png(&out, &img));
                    at.memo.push(1.0);
                }
                30 if at.script_done(0.4) => {
                    println!("autotest: [素材パネル 空いた所からドラッグ] {} 個を選択 (素材 {} 個のうち、2 つ目から最後まで): {:?}", self.media.selected().len(), at.memo[0], self.media.selected());
                    // 空いた所のクリックで選択を外す
                    let view = self.media.last_view.unwrap_or(egui::Rect::NOTHING);
                    let below = self.media.last_rects.last().map(|r| r.1.bottom() + 15.0).unwrap_or(0.0);
                    at.play(click_at(0.0, pos2(view.center().x, below), Modifiers::NONE));
                    at.stage = 31;
                }
                31 if at.script_done(0.4) => {
                    println!("autotest: [素材パネル 空いた所をクリック] 選択 {} 個 (0 になること)", self.media.selected().len());
                    // 素材のフォルダ: 作って 1 つ目の素材を入れ、その中にもう 1 つ
                    let m0 = doc.editor.project.media[0].id.clone();
                    let f1 = doc.apply(lemonteavideo_core::command::Command::AddFolder { name: "撮影 1 日目".into(), parent: None }).map(|o| o.created[0].clone());
                    if let Ok(f1) = f1 {
                        let r = doc.apply(lemonteavideo_core::command::Command::MoveToFolder { media_ids: vec![m0], folder_ids: vec![], folder: Some(f1.clone()) });
                        let r2 = doc.apply(lemonteavideo_core::command::Command::AddFolder { name: "音声".into(), parent: Some(f1) });
                        println!("autotest: [フォルダ] {:?} {:?}", r.map(|_| ()), r2.map(|o| o.created));
                    }
                    // 範囲のあるマーカーを置き、目盛りの上でアウトを右へ 80 px ドラッグして長さを変える。
                    // まず秒単位 (既定) で、次にフレーム単位で (マーカーの置き方の設定に合わせて丸めること)
                    let orig_mode = if doc.marker_frames { 1.0 } else { 0.0 };
                    doc.marker_frames = false;
                    let t0 = lemonteavideo_core::Rational::integer((g.view_start + 120.0 / g.px_per_sec).ceil() as i64);
                    let dur = lemonteavideo_core::Rational::integer(2);
                    let mk = doc.apply(lemonteavideo_core::command::Command::AddMarker { timeline_id: doc.seq_id.clone(), time: t0, name: "範囲".into(), comment: String::new() });
                    let mk = mk.map(|o| o.created[0].clone()).unwrap_or_default();
                    let _ = doc.apply(lemonteavideo_core::command::Command::EditMarker { timeline_id: doc.seq_id.clone(), marker_id: mk.clone(), name: None, comment: None, color: Some("green".into()), time: None, chapter: None, duration: Some(dur) });
                    let end = (t0 + dur).as_f64();
                    at.memo = vec![orig_mode, dur.as_f64(), (end + 80.0 / g.px_per_sec).round() - t0.as_f64()];
                    at.names = vec![mk];
                    at.play(drag_right(pos2(g.x_of(end), g.top + 26.0 - 3.0), 80.0));
                    at.stage = 40;
                    // 名前の変更: 行の位置が変わらないこと (開いているタイムラインの行で。画面も撮る)
                    let rects = self.media.last_rects.clone();
                    self.media.start_rename(doc.seq_id.clone(), doc.seq().name.clone());
                    self.rename_rects = Some((rects, Instant::now()));
                }
                40 if self.rename_rects.as_ref().is_some_and(|r| r.1.elapsed().as_secs_f64() > 0.05) && self.media.last_rects.len() > 1 => {
                    let (before, _) = self.rename_rects.take().unwrap();
                    // 直前にフォルダを足しているので、名前を変える行の後ろのうち、フォルダより前 (タイムライン・グループ) だけを比べる
                    let same = before.iter().filter(|r| doc.editor.project.sequence(&r.0).is_some()).all(|r| self.media.last_rects.contains(r));
                    println!("autotest: [名前の変更中] タイムライン・グループの行の位置が同じ {same} (true になること)");
                    let out = at.out.with_file_name(format!("{}_rename.png", at.out.file_stem().unwrap_or_default().to_string_lossy()));
                    ctx.request_screenshot(move |img| save_png(&out, &img));
                }
                40 if at.script_done(0.4) => {
                    let m = doc.seq().markers.iter().find(|m| Some(&m.id) == at.names.first()).cloned().unwrap();
                    let fps = doc.fps().as_f64();
                    println!("autotest: [マーカーのアウトをドラッグ 秒単位] 長さ {:.3} → {:.4} 秒 (期待 {:.3}、整数の秒)", at.memo[1], m.duration.as_f64(), at.memo[2]);
                    doc.marker_frames = true;
                    let end = m.end().as_f64();
                    at.memo.truncate(1);
                    at.memo.extend([m.duration.as_f64(), ((end + 80.0 / g.px_per_sec) * fps).round() / fps - m.time.as_f64()]);
                    at.play(drag_right(pos2(g.x_of(end), g.top + 26.0 - 3.0), 80.0));
                    at.stage = 41;
                }
                41 if at.script_done(0.4) => {
                    let m = doc.seq().markers.iter().find(|m| Some(&m.id) == at.names.first()).cloned().unwrap();
                    let fps = doc.fps();
                    println!(
                        "autotest: [マーカーのアウトをドラッグ フレーム単位] 長さ {:.3} → {:.4} 秒 (期待 約 {:.4}、スナップがあればずれる)、フレームの区切り {}、選択 {}",
                        at.memo[1],
                        m.duration.as_f64(),
                        at.memo[2],
                        lemonteavideo_core::Rational::from_frames(m.end().to_frames_round(fps), fps) == m.end(),
                        doc.selected_markers.len()
                    );
                    doc.marker_frames = at.memo[0] > 0.5;
                    let out = at.out.with_file_name(format!("{}_marker_range.png", at.out.file_stem().unwrap_or_default().to_string_lossy()));
                    ctx.request_screenshot(move |img| save_png(&out, &img));
                    at.stage = 16;
                    at.start = Some(Instant::now());
                }
                16 if el > 0.8 => {
                    at.stage = 17;
                    let out = at.out.clone();
                    let done = at.done.clone();
                    ctx.request_screenshot(move |img| {
                        save_png(&out, &img);
                        done.store(true, std::sync::atomic::Ordering::Release);
                    });
                }
                _ => {}
            }
            if at.done.load(std::sync::atomic::Ordering::Acquire) {
                self.allow_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            ctx.request_repaint();
            return;
        }
        if !at.live_switched && el > 1.0 && !at.no_live_switch {
            // 再生中のライブ切り替え（マルチカメラのタイルのクリックと同じ処理）
            at.live_switched = true;
            match doc.switch_angle(2) {
                Ok(n) => println!("autotest: 再生中: {n} (位置 {:.3})", doc.position()),
                Err(e) => println!("autotest: 再生中の切り替えなし: {e}"),
            }
        }
        if at.stage == 0 && el > at.play {
            at.stage = 1;
            println!("autotest: 速さ {} / 開始 {:.3} → 今 {:.3} (再生 {:.2} 秒)", doc.speed, at.at, doc.position(), el);
            println!("autotest: 再生中のプレビュー更新 {} 回 / {:.0} 秒 ({:.1} fps)", self.preview_updates, at.play, self.preview_updates as f64 / el);
            println!(
                "autotest: 再生中のマルチカメラのタイル更新 {} 回 / {:.0} 秒 ({} アングル, 1 アングルあたり {:.1} fps)",
                self.multicam.tile_updates,
                at.play,
                self.multicam.angle_count(),
                self.multicam.tile_updates as f64 / el / self.multicam.angle_count().max(1) as f64
            );
            println!("autotest: タイルのうちプレビューのフレームを使った更新 {} 回 / タイルのデコーダーがデコードしたフレーム {}", self.multicam.shared_updates, self.multicam.decoded_total());
            doc.set_playing(false);
            // 再生位置のクリップを選択し、文字を追加
            let t = doc.snap(doc.position());
            if let Some(c) = doc.seq().tracks.iter().flat_map(|t| t.clips.iter()).find(|c| c.start <= t && t < c.end()) {
                doc.selected = vec![c.id.clone()];
            }
            match doc.add_text() {
                Ok(()) => println!("autotest: 文字を追加 {:?}", doc.selected),
                Err(e) => println!("autotest: 文字を追加できません: {e}"),
            }
            // 分割とアングル切り替え
            let before: usize = doc.seq().tracks.iter().map(|t| t.clips.len()).sum();
            doc.selected.clear();
            let t = doc.position() + 1.0;
            doc.seek(t);
            match doc.split_at_playhead() {
                Ok(n) => println!("autotest: {n} 個を分割 (クリップ {before} → {})", doc.seq().tracks.iter().map(|t| t.clips.len()).sum::<usize>()),
                Err(e) => println!("autotest: 分割できません: {e}"),
            }
            match doc.switch_angle(1) {
                Ok(n) => println!("autotest: 停止中: {n}"),
                Err(e) => println!("autotest: 切り替えできません: {e}"),
            }
            let undo_ok = doc.undo() && doc.undo();
            println!("autotest: 2 回元に戻す {undo_ok}、クリップ {}", doc.seq().tracks.iter().map(|t| t.clips.len()).sum::<usize>());
            if at.select {
                let t = doc.position();
                let hit = doc.seq().tracks.iter().rev().filter(|t| t.kind == lemonteavideo_core::TrackKind::Video).flat_map(|t| &t.clips).find(|c| c.start.as_f64() <= t && t < c.end().as_f64());
                doc.selected = hit.map(|c| c.id.clone()).into_iter().collect();
            }
        }
        if at.stage == 1 && el > at.play + 1.0 + at.settle {
            at.stage = 2;
            let out = at.out.clone();
            let done = at.done.clone();
            ctx.request_screenshot(move |img| {
                save_png(&out, &img);
                done.store(true, std::sync::atomic::Ordering::Release);
            });
            println!("autotest: 経過 {el:.2} s, 位置 {:.3}, UI {} フレーム, 合成 {:.1} ms, 音声 {}", doc.position(), at.frames, doc.preview.last_ms(), doc.audio.as_ref().map(|a| a.device_name.clone()).unwrap_or("なし".into()));
            // プレビューの合成の通し番号（起動からの合成の数。再生中に間に合っているかの目安。16K の素材など）
            println!("autotest: プレビューの合成 {} 枚 (GPU {})", doc.preview.latest().map_or(0, |f| f.serial), doc.preview.used_gpu());
            println!("autotest: Undo 可能 {}", doc.editor.can_undo());
            println!(
                "autotest: プレビュー プロキシ {} / 「プロキシ」の印 {} / 音の読み先 {} (設定 {})",
                if doc.use_proxy { "ON" } else { "OFF" },
                if self.shown_proxy { "あり" } else { "なし" },
                match doc.audio.as_ref().map(|a| a.proxy_audio()) {
                    Some(true) => "プロキシ",
                    Some(false) => "元素材",
                    None => "なし",
                },
                self.prefs.preview_audio_source
            );
            println!("autotest: マルチカメラのタイル {}", self.multicam.tile_summary());
        }
        if at.done.load(std::sync::atomic::Ordering::Acquire) {
            // 自己テストの変更は保存せずに終了する
            self.allow_close = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        ctx.request_repaint();
    }
}

impl App {
    /// タイムラインの上のツールボックス
    /// 開いているシーケンスのタブ
    fn seq_tabs(&mut self, ui: &mut egui::Ui) {
        let Some(doc) = self.doc.as_mut() else { return };
        let mut switch: Option<String> = None;
        let mut close: Option<String> = None;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let n = doc.open_seqs.len();
            for id in doc.open_seqs.clone() {
                let Some(sq) = doc.editor.project.sequence(&id) else { continue };
                let icon = match sq.kind {
                    lemonteavideo_core::SequenceKind::Multicam => icons::Icon::Multicam,
                    lemonteavideo_core::SequenceKind::Group => icons::Icon::Group,
                    lemonteavideo_core::SequenceKind::Timeline => icons::Icon::Timeline,
                };
                let current = id == doc.seq_id && !self.draw.is_open();
                let text = RichText::new(&sq.name);
                let r = ui.selectable_label(current, (icons::atom(icon), if current { text.strong() } else { text })).on_hover_text(tr!("開いているタイムライン・グループを切り替える (中クリックで閉じる)"));
                if r.clicked() {
                    switch = Some(id.clone());
                }
                if r.middle_clicked() && n > 1 {
                    close = Some(id.clone());
                }
                if n > 1 && ui.small_button(icons::atom_sized(icons::Icon::Close, 10.0, None)).on_hover_text(tr!("タブを閉じる (タイムラインは消えません)")).clicked() {
                    close = Some(id.clone());
                }
                ui.separator();
            }
            match self.draw.tabs(ui, doc) {
                Some(draw::TabAct::Open(id)) => self.draw.open(doc, &id, None),
                Some(draw::TabAct::Close(id)) => self.draw.close(doc, &id),
                None => {}
            }
        });
        if let Some(id) = switch {
            self.draw.to_timeline(doc);
            doc.switch_seq(&id);
        }
        if let Some(id) = close {
            if let Some(d) = self.doc.as_mut() {
                d.close_seq_tab(&id);
            }
            self.shown = None;
        }
    }

    fn toolbox(&mut self, ui: &mut egui::Ui, msg: &mut Option<String>) {
        use icons::{Icon, button};
        let Some(doc) = self.doc.as_mut() else { return };
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            if button(ui, Icon::Select, doc.tool == state::Tool::Select, tr!("選択ツール (V)\nクリックで選択、ドラッグで移動、端のドラッグで長さを変更")).clicked() {
                doc.tool = state::Tool::Select;
            }
            if button(ui, Icon::Razor, doc.tool == state::Tool::Razor, tr!("分割ツール (C)\nクリップをクリックした位置で分割\nShift を押している間はすべてのトラックにまたがる線が出て、\nクリックでその位置のすべてのトラックのクリップをまとめて分割\n(Esc で選択ツールへ)")).clicked() {
                doc.tool = state::Tool::Razor;
            }
            ui.separator();
            if button(ui, Icon::SplitHere, false, tr!("再生位置で分割 (S)")).clicked() {
                *msg = Some(match doc.split_at_playhead() {
                    Ok(0) => tr!("再生位置にクリップがありません").into(),
                    Ok(n) => tf!("{n} 個のクリップを分割しました"),
                    Err(e) => e,
                });
            }
            if button(ui, Icon::Text, false, tr!("文字を追加 (Ctrl+T)")).clicked() {
                if let Err(e) = doc.add_text() {
                    *msg = Some(e);
                }
            }
            if button(ui, Icon::Marker, false, tr!("マーカーを追加 (M)")).clicked() {
                let _ = doc.add_marker();
            }
            // イン・アウト: 再生位置に置く (I / O と同じ)。置いてあるときは押した見た目にして、時刻を説明に出す
            let fps = doc.fps().as_f64();
            let tc = |t: Option<f64>| t.map(|t| tf!("\n今: {}", timeline_ui::fmt_tc(t, fps))).unwrap_or_default();
            if button(ui, Icon::MarkIn, doc.in_point.is_some(), &tf!("イン点を再生位置に置く (I){}", tc(doc.in_point))).clicked() {
                doc.in_point = Some(doc.position());
            }
            if button(ui, Icon::MarkOut, doc.out_point.is_some(), &tf!("アウト点を再生位置に置く (O)\n今見えているフレームまでが範囲に入ります{}", tc(doc.out_frame()))).clicked() {
                doc.mark_out();
            }
            let has_range = doc.in_point.is_some() || doc.out_point.is_some();
            if ui.add_enabled_ui(has_range, |ui| button(ui, Icon::Close, false, tr!("イン点・アウト点を消す"))).inner.clicked() {
                doc.in_point = None;
                doc.out_point = None;
            }
            ui.separator();
            if button(ui, Icon::Link, doc.linked, tr!("リンク: 同じ素材の映像と音声を一緒に選択・移動\n(オフにすると別々に動かせる。Alt を押しながらでも 1 つだけ選べる)")).clicked() {
                doc.linked = !doc.linked;
            }
            if button(ui, Icon::Snap, doc.snapping, tr!("スナップ: クリップの端・再生位置・マーカーに吸着 (Alt で一時的に無効)")).clicked() {
                doc.snapping = !doc.snapping;
            }
            ui.separator();
            if button(ui, Icon::Undo, false, tr!("元に戻す (Ctrl+Z)")).clicked() {
                doc.undo();
            }
            if button(ui, Icon::Redo, false, tr!("やり直し (Ctrl+Y)")).clicked() {
                doc.redo();
            }
            ui.separator();
            if button(ui, Icon::ZoomFit, false, tr!("タイムライン全体を表示")).clicked() {
                let w = self.timeline.area_w.max(400.0) as f64;
                doc.zoom_to_fit(w);
            }
            if button(ui, Icon::Multicam, self.multicam.open, tr!("マルチカメラ画面 (F2)")).clicked() {
                self.multicam.open = !self.multicam.open;
            }
            if button(ui, Icon::Settings, self.show_prefs, tr!("環境設定")).clicked() {
                self.show_prefs = !self.show_prefs;
            }
        });
    }

    /// 素材の読み込みのプラグインの「読み込み方を選ぶ」画面 (ファイルごとに 1 回)。全部決まったら変換を始める
    fn import_ask_dialog(&mut self, ctx: &egui::Context) {
        let Some(ask) = self.import_ask.as_mut() else { return };
        let index = ask.count - ask.queue.len();
        let Some(cur) = ask.queue.front_mut() else { return };
        let mut answer = import_ui::show(ctx, cur, index, ask.count);
        // 自己テスト: 値を入れて、画面を撮ってから読み込む
        if let Some(at) = self.autotest.as_ref() {
            let el = cur.shown.elapsed().as_secs_f64();
            if !ask.shot {
                if let Some(v) = plugin_ui::AUTOTEST_ASK_VALUES.lock().unwrap().as_deref() {
                    cur.apply_text(v);
                }
                if el > 1.5 {
                    ask.shot = true;
                    let out = at.out.with_file_name(format!("{}_ask{index}.png", at.out.file_stem().unwrap_or_default().to_string_lossy()));
                    ctx.request_screenshot(move |img| save_png(&out, &img));
                }
            } else if el > 3.0 && answer.is_none() {
                println!("autotest: [読み込み方] {} を {} 個の曲 (値 {:?}) で読み込む", cur.file.display(), cur.selected(), cur.values);
                answer = cur.request().map(import_ui::Answer::Import).or(Some(import_ui::Answer::Skip));
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
        let Some(answer) = answer else { return };
        match answer {
            import_ui::Answer::Cancel => {
                self.import_ask = None;
                self.message = tr!("読み込みを取り消しました").into();
                return;
            }
            import_ui::Answer::Skip => {
                ask.queue.pop_front();
            }
            import_ui::Answer::Import(r) => {
                // 次に聞くときの初めの値にする (自己テストではプラグインの設定のファイルに書かない)
                if self.autotest.is_none() {
                    lemonteavideo_plugin::import::remember_values(&r.plugin, &r.values);
                }
                ask.queue.pop_front();
                ask.jobs.push(import_ui::Job::Plugin(r));
            }
        }
        ask.shot = false;
        if let Some(n) = ask.queue.front_mut() {
            n.shown = std::time::Instant::now();
        }
        if ask.queue.is_empty() {
            let a = self.import_ask.take().unwrap();
            if !a.jobs.is_empty() {
                self.converting = Some(Converting::start(a.jobs, a.then));
            }
        }
    }

    /// 素材の読み込みのプラグインでの変換の進み具合と「中止」。終わったら読み込みを続ける
    fn converting_dialog(&mut self, ctx: &egui::Context) {
        let Some(c) = self.converting.as_ref() else { return };
        let done = c.state.lock().unwrap().result.take();
        if let Some(r) = done {
            let c = self.converting.take().unwrap();
            let errors = std::mem::take(&mut c.state.lock().unwrap().errors);
            match r {
                Ok(files) => {
                    self.run_import(files, c.then);
                    if !errors.is_empty() {
                        if self.autotest.is_some() {
                            println!("autotest: [変換] 読み込めなかった曲 {} 個: {}", errors.len(), errors.join(" / "));
                        }
                        self.message = tf!("{} (読み込めなかった曲 {} 個: {})", self.message, errors.len(), errors.join(" / "));
                    }
                }
                Err(e) if c.cancel.load(std::sync::atomic::Ordering::Relaxed) => self.message = tf!("素材の変換を止めました ({e})"),
                Err(e) => self.message = tf!("素材を変換できません: {e}"),
            }
            return;
        }
        if self.autotest.is_some() {
            let (index, count, name, fraction, message) = {
                let s = c.state.lock().unwrap();
                (s.index, s.count, s.name.clone(), s.fraction, s.message.clone())
            };
            // 自己テスト: 出ている間の様子を、説明が変わったときだけ書く
            static LAST: Mutex<String> = Mutex::new(String::new());
            let line = format!("{} / {} {name} {message}", index + 1, count);
            if *LAST.lock().unwrap() != line {
                println!("autotest: [変換] 変換の画面: {line} ({:.0}%)", fraction.max(0.0) * 100.0);
                *LAST.lock().unwrap() = line;
            }
        }
        convert_modal(ctx, &c.state, &c.cancel, tr!("素材を変換しています"), tr!("素材の読み込みのプラグインで読む形式です"));
    }

    /// プロキシのファイルを読み込もうとしたときの確認（間違って選んでいないか）。OK のときだけ読み込む
    fn proxy_notice_dialog(&mut self, ctx: &egui::Context) {
        let Some(pending) = self.pending_import.as_ref() else { return };
        let names = pending.names.clone();
        let mut answer: Option<bool> = None;
        let modal = egui::Modal::new(egui::Id::unique("proxy_notice")).show(ctx, |ui| {
            ui.set_width(520.0);
            ui.heading(RichText::new(tr!("プロキシのファイルが選ばれています")).color(Pal::of(ui).warn()));
            ui.add_space(4.0);
            ui.label(RichText::new(tr!("間違って選んでいませんか?")).size(17.0).strong());
            ui.add_space(6.0);
            for n in names.iter().take(8) {
                ui.label(RichText::new(n).monospace());
            }
            if names.len() > 8 {
                ui.label(tf!("ほか {} ファイル", names.len() - 8));
            }
            ui.add_space(6.0);
            ui.label(tr!("ファイル名の最後が _Proxy の、プレビュー用の低画質のファイル (プロキシ) のようです。ふつうは元素材のファイルを追加します (プロキシは自動で使われます)。"));
            ui.label(tr!("このまま追加すると普通の素材として扱うので、書き出しもこのファイルの画質 (低画質) になります。"));
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if ui.add(egui::Button::new(RichText::new(tr!("キャンセル")).size(15.0)).min_size(egui::vec2(120.0, 30.0))).clicked() {
                    answer = Some(false);
                }
                if ui.add(egui::Button::new(tr!("OK (このまま追加する)")).min_size(egui::vec2(0.0, 30.0))).clicked() {
                    answer = Some(true);
                }
            });
        });
        if modal.should_close() && answer.is_none() {
            answer = Some(false);
        }
        if let Some(ok) = answer {
            let p = self.pending_import.take().unwrap();
            if ok {
                self.run_import(p.files, p.then);
            } else {
                self.message = tr!("読み込みを取り消しました").into();
            }
        }
    }

    /// 素材の映像の処理を登録し（デコーダーが引く）、読み込んだ素材を調べ、確認画面を出す（`source_ui`）
    fn source_dialog(&mut self, ctx: &egui::Context) {
        let Some(doc) = self.doc.as_mut() else { return };
        lemonteavideo_media::source_fx::sync_project(&doc.editor.project);
        if !doc.imported.is_empty() {
            let ids = std::mem::take(&mut doc.imported);
            self.source.queue_check(&ids);
        }
        // 自己テストでは自動で解除しない (確認画面の自己テストのため。`--source-auto` のときだけ環境設定に従う)
        self.source.auto_deinterlace = self.prefs.auto_deinterlace && (self.autotest.is_none() || std::env::args().any(|a| a == "--source-auto"));
        self.source.poll(ctx, doc);
        self.auto_proxy.extend(self.source.take_checked());
        if self.pending_match.is_some() || self.pending_import.is_some() || self.converting.is_some() || self.restoring.is_some() || self.import_ask.is_some() {
            return;
        }
        // 環境設定の「インターレース素材は自動で解除」: 確認画面を出さずにおすすめの設定にする
        let auto = self.source.take_auto(doc);
        if !auto.is_empty() {
            let mut done = Vec::new();
            let mut errs = Vec::new();
            let mark = doc.editor.undo_mark();
            for (id, fx, timeline) in auto {
                // タイムライン設定を合わせるのは 1 つ目だけ (確認画面で同じ形の素材をまとめたときと同じ)
                match source_ui::apply(doc, &id, fx, timeline && done.is_empty()) {
                    Ok(_) => done.push(id),
                    Err(e) => errs.push(e),
                }
            }
            doc.editor.join_undo(mark);
            lemonteavideo_media::source_fx::sync_project(&doc.editor.project);
            self.message = match (done.first(), errs.first()) {
                (_, Some(e)) => e.clone(),
                (Some(id), None) => {
                    let name = state::media_name(&doc.editor.project, id);
                    let rest = if done.len() > 1 { tf!(" ほか {} 個", done.len() - 1) } else { String::new() };
                    tf!("インターレースの素材「{name}」{rest}を自動で解除しました (高品質。素材の右クリックの「映像の設定」で変えられます)")
                }
                _ => String::new(),
            };
        }
        match self.source.show(ctx, doc) {
            Some(source_ui::Answer::Apply(ids, fx, timeline)) => {
                // 1 つ目 (画面の素材) でタイムライン設定を合わせ、同じ形の残りには同じ設定だけを
                let mut res = Vec::new();
                let mark = doc.editor.undo_mark();
                for (i, id) in ids.iter().enumerate() {
                    res.push(source_ui::apply(doc, id, fx.clone(), timeline && i == 0));
                }
                doc.editor.join_undo(mark);
                let errs: Vec<String> = res.iter().filter_map(|r| r.as_ref().err().cloned()).collect();
                self.message = match (res.first(), errs.first()) {
                    (_, Some(e)) => e.clone(),
                    (Some(Ok(m)), None) if ids.len() > 1 => tf!("{m} ({} 個の素材)", ids.len()),
                    (Some(Ok(m)), None) => m.clone(),
                    _ => String::new(),
                };
                lemonteavideo_media::source_fx::sync_project(&doc.editor.project);
            }
            Some(source_ui::Answer::Skip(n)) => self.message = if n > 1 { tf!("映像の設定はそのままにしました ({n} 個の素材)") } else { tr!("映像の設定はそのままにしました").into() },
            Some(source_ui::Answer::Later) | None => {}
        }
    }

    /// 初めて起動したとき (環境設定の初期化のあとも): 使い方 (初心者・一般・ベテラン) を選ぶ画面。選ぶまで閉じない。
    /// 自己テストでは出さない (`--show-experience` のときだけ出す。選んでも保存しない)
    fn experience_dialog(&mut self, ctx: &egui::Context) {
        let forced = std::env::args().any(|a| a == "--show-experience");
        if !(forced || (self.prefs.experience.is_empty() && self.autotest.is_none())) {
            return;
        }
        if forced && self.experience_shown {
            return;
        }
        // 変換で先に選んでいれば、聞き直さない
        let before = if forced { None } else { self.prefs.take_convert_experience() };
        let asked = before.is_none();
        let chosen = before.or_else(|| lemonteavideo_ui::experience::dialog(ctx));
        let Some(e) = chosen else { return };
        self.experience_shown = true;
        if forced && self.autotest.is_some() {
            return;
        }
        // 日本語の画面なら、初心者は「やさしい日本語」に (変換で先に選んだときは、そのときに替えてある)
        if asked {
            lemonteavideo_ui::lang::follow_experience(ctx, e);
        }
        self.prefs.apply_experience(e);
        if e == prefs::Experience::Veteran {
            self.layout.locked = false;
            self.layout.show(layout::Panel::Scopes);
            self.layout.show(layout::Panel::Color);
        } else {
            // 初心者・一般: スコープとカラーのパネルはしまう (要るときは「表示」から出せる)
            self.layout.hide(layout::Panel::Scopes);
            self.layout.hide(layout::Panel::Color);
        }
        self.prefs.save();
        // プロジェクトのない画面からほかの機能へ移っても残るように、すぐに書く
        if self.autotest.is_none() {
            self.layout.save();
        }
        if let Some(d) = self.doc.as_mut() {
            d.audio_samples = self.prefs.audio_sample_edit;
            d.new_color_extended = self.prefs.new_color_extended;
            d.new_edit_extended = self.prefs.new_edit_extended;
        }
        self.message = tf!("はじめの設定を「{}」にしました (環境設定でいつでも変えられます)", e.label());
    }

    /// 追加した動画のプロキシを自動で作る (環境設定の「追加した動画のプロキシを自動で作成する」)。映像の設定 (インターレース解除など) が
    /// 決まってから、作っているプロキシがなければ待っているものをまとめて作り始める。使えるプロキシがあるもの (読み込んだときに
    /// 見つけたもの) は作らない。インターレースの素材は「インターレースの素材も作る」のときだけ
    fn auto_proxy_step(&mut self) {
        let Some(doc) = self.doc.as_mut() else { return };
        // 自己テストでは作らない (testmedia に書かないように。LEMONTEAVIDEO_AUTOTEST_AUTO_PROXY=1 のときだけ作る)
        let autotest_off = self.autotest.is_some() && std::env::var_os("LEMONTEAVIDEO_AUTOTEST_AUTO_PROXY").is_none();
        if !self.prefs.auto_proxy || autotest_off {
            self.auto_proxy.clear();
            return;
        }
        if self.auto_proxy.is_empty() || self.proxies.busy() {
            return;
        }
        let p = &doc.editor.project;
        let source = &self.source;
        let interlaced_ok = self.prefs.auto_proxy_interlaced;
        let mut ready = Vec::new();
        self.auto_proxy.retain(|(id, interlaced)| {
            let Some(m) = p.media(id) else { return false };
            if *interlaced && !interlaced_ok {
                return false;
            }
            if source.is_waiting(id) {
                return true;
            }
            if proxy_ui::needs_proxy(m) {
                ready.push(id.clone());
            }
            false
        });
        if !ready.is_empty() {
            self.message = tf!("自動で{}", self.proxies.start(doc, Some(&ready)));
        }
    }

    /// 初めての動画でタイムライン設定を合わせると、画像のクリップが元の画素より大きく拡大されるときの確認
    /// （文字はきれいに描き直せるので確かめない）
    fn match_confirm_dialog(&mut self, ctx: &egui::Context) {
        let Some(pm) = self.pending_match.as_ref() else { return };
        let (s, n, max) = (pm.plan.settings.clone(), pm.plan.upscaled_images, pm.plan.max_scale);
        let cur = self.doc.as_ref().map(|d| d.seq().settings.clone());
        let mut answer: Option<Option<state::MatchChoice>> = None;
        let modal = egui::Modal::new(egui::Id::unique("match_confirm")).show(ctx, |ui| {
            ui.set_width(560.0);
            ui.heading(RichText::new(tr!("画像が拡大されます")).color(Pal::of(ui).warn()));
            ui.add_space(4.0);
            let from = cur.map(|c| format!("{} ({}x{})", labels::resolution_label(c.width, c.height), c.width, c.height)).unwrap_or_default();
            ui.label(tf!(
                "初めての動画なので、タイムライン設定をこの動画 ({} ({}x{}) {}) に合わせます。今は {from} です。",
                labels::resolution_label(s.width, s.height),
                s.width,
                s.height,
                labels::fps_label(s.frame_rate)
            ));
            ui.label(RichText::new(tf!("配置も合わせると、画像のクリップ {n} 個が元の画素より大きく拡大されます (最大 {:.0}%)。粗く見えることがあります", max * 100.0)).strong());
            ui.label(RichText::new(tr!("文字はきれいに描き直されるので、そのまま合わせます。")).small().weak());
            ui.add_space(10.0);
            ui.horizontal_wrapped(|ui| {
                if ui.add(egui::Button::new(tr!("配置も合わせる")).min_size(egui::vec2(0.0, 30.0))).on_hover_text(tr!("画像・文字の大きさと位置を解像度の比で直す")).clicked() {
                    answer = Some(Some(state::MatchChoice::Adjust));
                }
                if ui.add(egui::Button::new(tr!("設定だけ合わせる (配置はそのまま)")).min_size(egui::vec2(0.0, 30.0))).on_hover_text(tr!("画像・文字の拡大と位置を変えない (画面に対しての大きさは変わる)")).clicked() {
                    answer = Some(Some(state::MatchChoice::SettingsOnly));
                }
                if ui.add(egui::Button::new(tr!("タイムライン設定を変えない")).min_size(egui::vec2(0.0, 30.0))).clicked() {
                    answer = Some(Some(state::MatchChoice::Keep));
                }
                if ui.add(egui::Button::new(tr!("読み込みをやめる")).min_size(egui::vec2(0.0, 30.0))).clicked() {
                    answer = Some(None);
                }
            });
        });
        if modal.should_close() && answer.is_none() {
            answer = Some(None);
        }
        if let Some(a) = answer {
            let pm = self.pending_match.take().unwrap();
            match a {
                Some(choice) => self.finish_import(pm.probed, pm.then, choice),
                None => self.message = tr!("読み込みを取り消しました").into(),
            }
        }
    }

    /// 音声編集で変えた、共通の設定（音声の出力・MCP）に合わせる。前に出てきたときと、環境設定を開いたときに
    fn follow_shared(&mut self) {
        let before = self.output_settings();
        self.prefs.take_shared();
        let now = self.output_settings();
        if let Some(d) = self.doc.as_mut().filter(|_| now != before) {
            d.reopen_audio(&now);
            if let Some(w) = d.audio.as_ref().and_then(|a| a.warning.as_ref()) {
                self.message = w.replace('\n', " / ");
            }
        }
    }

    /// 環境設定の音声の出力（方式とデバイス）
    fn output_settings(&self) -> lemonteavideo_playback::output::OutputSettings {
        use lemonteavideo_playback::output::{OutputMode, OutputSettings};
        OutputSettings { mode: OutputMode::from_str(&self.prefs.audio_output_mode), device: self.prefs.audio_output_device.clone() }
    }

    /// 環境設定の「キャッシュ」の項目: 場所と容量、「場所を開く」と「キャッシュを削除」(確認してからすぐ消す。「適用」は待たない)
    fn cache_prefs(&mut self, ui: &mut egui::Ui) {
        let note = |ui: &mut egui::Ui, t: &str| {
            ui.label(RichText::new(t).small().weak());
        };
        let Some(base) = cache::local_app_data() else {
            ui.colored_label(ui.visuals().warn_fg_color, tr!("キャッシュの場所 (LOCALAPPDATA) が分かりません"));
            return;
        };
        let dir = cache::main_dir(&base);
        ui.label(RichText::new(tr!("場所")).strong());
        ui.horizontal(|ui| {
            ui.label(RichText::new(dir.display().to_string()).monospace());
            if ui.small_button(tr!("場所を開く")).clicked() {
                let _ = std::fs::create_dir_all(&dir);
                lemonteavideo_ui::os_shell::open_folder(&dir);
            }
        });
        ui.add_space(8.0);
        ui.label(RichText::new(tr!("容量")).strong());
        let sizes = *self.cache_sizes.lock().unwrap();
        if sizes.is_none() && !self.cache_measuring {
            self.cache_measuring = true;
            let (slot, b, ctx) = (self.cache_sizes.clone(), base.clone(), ui.ctx().clone());
            std::thread::spawn(move || {
                *slot.lock().unwrap() = Some(cache::sizes(&b));
                ctx.request_repaint();
            });
        }
        match sizes {
            None => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(tr!("容量を調べています..."));
                });
            }
            Some(s) => {
                egui::Grid::new("cache-sizes").num_columns(2).spacing([16.0, 4.0]).show(ui, |ui| {
                    ui.label(tr!("サムネイル・ラウドネス・手ブレ補正の解析など"));
                    ui.label(cache::size_label(s.regular));
                    ui.end_row();
                    ui.label(tr!("音声の波形"));
                    ui.label(cache::size_label(s.peaks));
                    ui.end_row();
                    ui.label(RichText::new(tr!("合計")).strong());
                    ui.label(RichText::new(cache::size_label(s.regular + s.peaks)).strong());
                    ui.end_row();
                });
                ui.horizontal(|ui| {
                    if ui.small_button(tr!("容量を調べ直す")).clicked() {
                        *self.cache_sizes.lock().unwrap() = None;
                        self.cache_measuring = false;
                    }
                });
            }
        }
        ui.add_space(8.0);
        ui.checkbox(&mut self.cache_with_peaks, tr!("音声の波形のキャッシュも削除する")).on_hover_text(
            tr!("音声の波形は、長い素材では作り直すのに数十秒かかります。オフ (既定) なら残します"),
        );
        if ui.add_enabled(sizes.is_some_and(|s| s.to_delete(self.cache_with_peaks) > 0), egui::Button::new(tr!("キャッシュを削除..."))).clicked() {
            self.cache_confirm = true;
        }
        note(
            ui,
            tr!("サムネイル・ラウドネスの測定・手ブレ補正の解析・デコードの経路を試す動画を消します (以前の名前のフォルダのものも)。どれも次に使うときに作り直します。削除は「適用」を待たずにすぐ行います。\n文字起こしのモデル・設定と、プロキシ (素材のフォルダの「Proxies」) は消しません"),
        );
        if self.cache_confirm {
            let total = sizes.map(|s| s.to_delete(self.cache_with_peaks)).unwrap_or(0);
            let mut go = false;
            let mut keep = true;
            egui::Window::new(tr!("キャッシュを削除")).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).order(egui::Order::Foreground).show(ui.ctx(), |ui| {
                ui.label(tf!("{} のキャッシュを削除します。", cache::size_label(total)));
                ui.label(if self.cache_with_peaks { tr!("音声の波形のキャッシュも削除します。") } else { tr!("音声の波形のキャッシュは残します。") });
                ui.label(RichText::new(tr!("消したものは、次に使うときに作り直します (しばらく表示が遅くなることがあります)")).small().weak());
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button(tr!("削除")).clicked() {
                        go = true;
                    }
                    if ui.button(tr!("キャンセル")).clicked() {
                        keep = false;
                    }
                });
            });
            if go {
                let with_peaks = self.cache_with_peaks;
                // サムネイルを作るスレッドに読み書きさせない間に消し、目次を捨てる
                let (freed, failed) = self.timeline.thumbs.while_clearing_disk(|| cache::delete(&base, with_peaks));
                self.message = if failed == 0 {
                    tf!("キャッシュを削除しました ({})", cache::size_label(freed))
                } else {
                    tf!("キャッシュを削除しました ({})。使用中で消せなかったファイルが {failed} 個あります", cache::size_label(freed))
                };
                *self.cache_sizes.lock().unwrap() = None;
                self.cache_measuring = false;
                keep = false;
            }
            self.cache_confirm = keep;
        }
    }

    /// 環境設定の「音声出力」の項目
    fn audio_output_prefs(&mut self, ui: &mut egui::Ui) {
        use lemonteavideo_playback::output::{self, OutputMode};
        let note = |ui: &mut egui::Ui, t: &str| {
            ui.label(RichText::new(t).small().weak());
        };
        ui.label(RichText::new(tr!("出力の方式")).strong());
        let mut m = OutputMode::from_str(&self.prefs.audio_output_mode);
        ui.radio_value(&mut m, OutputMode::Shared, OutputMode::Shared.label());
        note(ui, tr!("Windows のミキサーを通して鳴らします。ほかのアプリの音も同時に鳴ります。サンプリングレートは Windows のサウンドの設定のままで、タイムラインと違えば変換して鳴らします"));
        if edition::EXCLUSIVE_AUDIO {
            ui.radio_value(&mut m, OutputMode::Exclusive, OutputMode::Exclusive.label());
            note(
                ui,
                tr!("デバイスを占有し、Windows のミキサーを通さずに鳴らします。使っている間は、ほかのアプリの音はこのデバイスから鳴りません。
サンプリングレートはタイムラインのものに合わせます (デバイスが対応していなければ Windows の設定のレートなど)。形式は 32-bit float・32-bit・24-bit・16-bit のうち、デバイスが受け付けるものにします。
開けないとき (ほかのアプリが占有している・デバイスが排他モードを許可していないなど) は、共有モードで鳴らして理由を出します"),
            );
        }
        // ASIO: 選んだら、下にドライバーと値
        if lemonteavideo_ui::asio::available() || m == OutputMode::Asio {
            ui.radio_value(&mut m, OutputMode::Asio, OutputMode::Asio.label());
            note(ui, output::asio_note());
            if m == OutputMode::Asio {
                plugin_ui::normalize_output_device(m, &mut self.prefs.audio_output_device);
                let changed = ui.indent("output-asio", |ui| lemonteavideo_ui::asio::settings(ui, &self.prefs.audio_output_device, 360.0)).inner;
                note(ui, tr!("使う出力・バッファの大きさなどの値は、すぐに保存して使います (「適用」は要りません)"));
                if let Some(c) = changed {
                    if let lemonteavideo_ui::asio::Change::Driver(d) = c {
                        self.prefs.audio_output_device = d;
                    }
                    // 今使っているドライバーの値を変えた (もう保存してある)・同じドライバーを選び直した (開けなかったものを、もう一度試す):
                    // 「適用」を待たずに、開き直す
                    let saved = output::OutputSettings::load();
                    if let Some(d) = self.doc.as_mut().filter(|_| saved.mode == OutputMode::Asio && saved.device == self.prefs.audio_output_device) {
                        d.reopen_audio(&saved);
                    }
                }
            }
        }
        // 出力のプラグイン: プラグインが決めた方式の名前を並べる。選んだものの下に出力先と値
        if edition::PLUGINS {
            plugin_ui::output_methods(ui, &mut m, &mut self.prefs.audio_output_device);
        }
        plugin_ui::normalize_output_device(m, &mut self.prefs.audio_output_device);
        self.prefs.audio_output_mode = m.as_str().to_string();
        if OutputMode::ALL.contains(&m) {
        ui.add_space(12.0);
        ui.label(RichText::new(tr!("出力デバイス")).strong());
        if self.audio_devices.is_none() {
            self.audio_devices = Some((output::list_devices(), output::default_device_name()));
        }
        let (devs, def_name) = self.audio_devices.clone().unwrap_or_default();
        let def_label = match &def_name {
            Some(n) => tf!("Windows の既定のデバイス ({n})"),
            None => tr!("Windows の既定のデバイス").to_string(),
        };
        let cur = &self.prefs.audio_output_device;
        let cur_label = if cur.is_empty() {
            def_label.clone()
        } else {
            devs.iter().find(|d| &d.id == cur).map(|d| d.name.clone()).unwrap_or_else(|| tr!("見つからないデバイス (既定のデバイスで鳴らします)").to_string())
        };
        let mut sel = cur.clone();
        ui.horizontal(|ui| {
            egui::ComboBox::from_id_salt("audio-output-device").width(360.0).selected_text(cur_label).show_ui(ui, |ui| {
                ui.selectable_value(&mut sel, String::new(), def_label.clone());
                for d in &devs {
                    ui.selectable_value(&mut sel, d.id.clone(), d.name.clone());
                }
            });
            if ui.button(tr!("一覧を更新")).on_hover_text(tr!("つないだ・外したデバイスを一覧に反映します")).clicked() {
                self.audio_devices = None;
            }
        });
        self.prefs.audio_output_device = sel;
        note(ui, tr!("「Windows の既定のデバイス」は、Windows のサウンドの設定で選んでいるデバイスです"));
        }
        ui.add_space(12.0);
        ui.label(RichText::new(tr!("今の出力")).strong());
        match self.doc.as_ref().map(|d| d.audio.as_ref()) {
            None => note(ui, tr!("プロジェクトを開くと、ここに鳴らしているデバイスと形式を出します")),
            Some(None) => {
                ui.colored_label(ui.visuals().warn_fg_color, tr!("音声デバイスを開けませんでした (音なしで再生します)"));
            }
            Some(Some(a)) => {
                ui.label(format!("{} / {} / {}", a.device_name, a.mode.label(), a.format));
                if let Some(w) = &a.warning {
                    ui.colored_label(ui.visuals().warn_fg_color, w);
                }
            }
        }
    }

    fn prefs_window(&mut self, ctx: &egui::Context) {
        if !self.show_prefs {
            self.prefs_draft = None;
            self.prefs_ai_trust = None;
            self.cache_confirm = false;
            if !self.cache_measuring || self.cache_sizes.lock().unwrap().is_some() {
                *self.cache_sizes.lock().unwrap() = None;
                self.cache_measuring = false;
            }
            return;
        }
        if self.prefs_draft.is_none() && self.autotest.is_none() {
            self.follow_shared();
        }
        // 画面では下書きを変え、「適用」を押すまで反映しない。閉じたら下書きを捨てる (タイムライン設定と同じ)。
        // 描く間だけ下書きを self.prefs に入れる (項目を描く関数がそのまま下書きを変えるように)
        let (base, draft, mut theme, mut language) = self.prefs_draft.take().unwrap_or_else(|| (self.prefs.clone(), self.prefs.clone(), ctx.options(|o| o.theme_preference), lemonteavideo_ui::lang::current(ctx)));
        let live = std::mem::replace(&mut self.prefs, draft);
        let ai_trust_before = lemonteavideo_plugin::registry::catalog().config.trust.mcp_choice();
        let mut ai_trust = self.prefs_ai_trust.unwrap_or(ai_trust_before);
        let theme_before = ctx.options(|o| o.theme_preference);
        let language_before = lemonteavideo_ui::lang::current(ctx);
        let mut apply = false;
        let mut open = true;
        crate::dialog_win::show(ctx, "prefs", tr!("環境設定"), [700.0, 600.0], true, &mut open, |ui| {
            // 項目の部分の高さを決める (縦の区切り線が使える高さいっぱいに伸びて、下の「適用」が画面の外に出ないように)
            ui.set_max_height(520.0);
            ui.horizontal_top(|ui| {
                // 左: 項目の一覧
                ui.vertical(|ui| {
                    ui.set_width(150.0);
                    // 検索: 項目の名前・説明で絞り込み、選ぶとその項目のあるページへ移る
                    ui.add(egui::TextEdit::singleline(&mut self.prefs_query).hint_text(tr!("設定を検索")).desired_width(150.0)).on_hover_text(tr!("項目の名前・説明で絞り込みます (空白で区切るとすべてを含むもの)"));
                    ui.add_space(4.0);
                    if self.prefs_query.trim().is_empty() {
                        for (i, name) in PREFS_PAGES.iter().enumerate().filter(|(i, _)| *i != PREFS_AI || edition::AI_CONTROL) {
                            if ui.add_sized([150.0, 26.0], egui::Button::selectable(self.prefs_page == i, lemonteavideo_i18n::tr(name))).clicked() {
                                self.prefs_page = i;
                                self.prefs_hit = None;
                            }
                        }
                    } else {
                        let hits = prefs_search::search(&self.prefs_query, &PREFS_PAGES);
                        if hits.is_empty() {
                            ui.label(RichText::new(tr!("見つかりません")).weak());
                        }
                        egui::ScrollArea::vertical().id_salt("prefs-hits").max_height(400.0).show(ui, |ui| {
                            for i in hits {
                                let (page, name, _) = prefs_search::INDEX[i];
                                let name = lemonteavideo_i18n::tr(name);
                                let text = egui::RichText::new(format!("{name}\n{}", lemonteavideo_i18n::tr(PREFS_PAGES[page]))).small();
                                ui.set_max_width(150.0);
                                if ui.add(egui::Button::selectable(self.prefs_hit == Some(i), text).wrap_mode(egui::TextWrapMode::Wrap).min_size(egui::vec2(150.0, 0.0))).on_hover_text(name).clicked() {
                                    self.prefs_page = page;
                                    self.prefs_hit = Some(i);
                                }
                            }
                        });
                    }
                });
                ui.separator();
                // 右: 選んだ項目の設定
                egui::ScrollArea::vertical().id_salt("prefs-page").auto_shrink([false, false]).max_height(520.0).stick_to_bottom(self.prefs_bottom).show(ui, |ui| ui.vertical(|ui| {
                    ui.set_width(520.0);
                    ui.label(RichText::new(lemonteavideo_i18n::tr(PREFS_PAGES[self.prefs_page.min(PREFS_PAGES.len() - 1)])).heading());
                    // 検索の結果から移ったとき: どの項目かを示す
                    if let Some(&(page, name, _)) = self.prefs_hit.and_then(|i| prefs_search::INDEX.get(i)) {
                        let name = lemonteavideo_i18n::tr(name);
                        if page == self.prefs_page {
                            ui.colored_label(ui.visuals().warn_fg_color, tf!("検索: 「{name}」はこのページにあります"));
                        }
                    }
                    ui.add_space(4.0);
                    match self.prefs_page {
                    0 => {
                        ui.horizontal(|ui| {
                            // 読めない言語になっていても見つけられるように、英語を添える
                            ui.label(if lemonteavideo_i18n::lang() == lemonteavideo_i18n::Lang::En { "Language".to_string() } else { format!("{} (Language)", tr!("言語")) });
                            lemonteavideo_ui::lang::combo(ui, "prefs-language", &mut language);
                        });
                        ui.label(RichText::new(tr!("画面の言語。高速編集・変換も同じ設定を使います (起動時の選択画面の右上でも変えられます)")).small().weak());
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            ui.label(tr!("テーマ"));
                            egui::ComboBox::from_id_salt("prefs-theme").selected_text(lemonteavideo_ui::theme::label(theme)).show_ui(ui, |ui| {
                                for t in [egui::ThemePreference::System, egui::ThemePreference::Light, egui::ThemePreference::Dark] {
                                    ui.selectable_value(&mut theme, t, lemonteavideo_ui::theme::label(t));
                                }
                            });
                        });
                        ui.label(RichText::new(tr!("ライト・ダークの配色。高速編集・変換も同じ設定を使います (起動時の選択画面の右上でも変えられます)")).small().weak());
                        ui.add_space(8.0);
                        ui.label(RichText::new(tr!("プレビューの背景")).strong());
                        egui::Grid::new("prefs-preview-bg").num_columns(2).spacing([12.0, 4.0]).show(ui, |ui| {
                            for (name, v) in [(tr!("タイムライン"), &mut self.prefs.checker_timeline), (tr!("グループ / マルチカメラ"), &mut self.prefs.checker_group)] {
                                ui.label(name);
                                ui.horizontal(|ui| {
                                    ui.radio_value(v, false, tr!("黒色"));
                                    ui.radio_value(v, true, tr!("市松模様"));
                                });
                                ui.end_row();
                            }
                        });
                        ui.label(RichText::new(tr!("透明な所とクリップのない所の見え方です (プレビューだけ。書き出しでは黒になります)")).small().weak());
                        ui.add_space(8.0);
                        ui.checkbox(&mut self.prefs.preview_over_timeline, tr!("プレビューを、タイムライン設定を超えた高解像度で表示する"));
                        ui.label(RichText::new(tr!("プレビューをタイムライン設定の解像度より大きく表示しているときも、表示の大きさに合わせて描きます。文字などの輪郭がくっきりしますが、書き出した動画より細かく見えることがあり、大きく表示するほど重くなります。オフのときは、タイムライン設定の解像度までで描きます (書き出した動画と同じ細かさ)。書き出しには影響しません")).small().weak());
                        ui.add_space(8.0);
                        ui.checkbox(&mut self.prefs.dots_unlimited, tr!("ドットバイドット表示の、解像度の制限をなくす"));
                        let about = if cfg!(target_pointer_width = "32") {
                            tr!("ふだんは、なめらかに動くように、横か縦が 2048 を超える動画は縦横 1/2 か 1/4 で、高速編集の再生中は粗めに表示します。オンにすると、長い辺 4096 までは、動画の画素のとおりに表示します。メモリを多く使うので、再生が遅くなったり、メモリが足りずにアプリが終わったりすることがあります。高速編集では、次にファイルを開いたときから効きます")
                        } else {
                            tr!("ふだんは、なめらかに動くように、横か縦が 8192 を超える動画を縦横 1/2 か 1/4 で、高速編集の再生中は粗めに表示します。オンにすると、いつも動画の画素のとおりに表示します。メモリを多く使い、再生が遅くなることがあります。GPU が扱える大きさ (多くは 16384) を超える動画は、オンでも縮めます。高速編集では、次にファイルを開いたときから効きます")
                        };
                        ui.label(RichText::new(about).small().weak());
                        ui.add_space(8.0);
                        if edition::UPDATE_CHECK {
                            ui.checkbox(&mut self.prefs.update_check, tr!("起動時に新しい版を確かめる"));
                            ui.label(RichText::new(tr!("起動したときに入手先のページへ最新の版を問い合わせ、起動時の選択画面と、編集の画面の下の行の右端に結果を出します (6 時間に 1 回まで。つながらないときは何も出しません)。送るのはこのアプリの版だけです")).small().weak());
                        }
                        if edition::GPU {
                            ui.add_space(8.0);
                            ui.add_enabled(self.gpu.is_some(), egui::Checkbox::new(&mut self.prefs.gpu_compose, tr!("プレビューと書き出しを GPU で合成する")));
                            let state = match (&self.gpu, self.doc.as_ref().and_then(|d| d.preview.gpu_error())) {
                                (None, _) if self.gpu_switched => tr!("GPU が止まったため、CPU で合成しています (ソフトを開き直すと GPU に戻ります)").to_string(),
                                (None, _) => tr!("この環境では GPU で合成できないため、CPU で合成しています").to_string(),
                                (Some(_), _) if !self.prefs.gpu_compose => tr!("CPU で合成しています").to_string(),
                                (Some(_), Some(e)) => tf!("GPU での合成に失敗したため、CPU で合成しています: {e}"),
                                (Some(g), None) => tf!("使う GPU: {}", g.name),
                            };
                            ui.label(
                                RichText::new(tf!("文字・トランジション・グループなどの重ね合わせと色の変換を GPU で行います。GPU で合成できないとき・途中で失敗したときは自動で CPU で合成します (書き出しの結果に、何で合成したかを出します)\n{state}"))
                                    .small()
                                    .weak(),
                            );
                        }
                    }
                    1 => {
                        ui.horizontal(|ui| {
                            ui.label(tr!("プロジェクトの既定の保存先"));
                            let dir = autosave::documents_dir().map(|d| d.join(lemonteavideo_ui::APP_NAME));
                            ui.label(RichText::new(dir.as_ref().map(|d| d.display().to_string()).unwrap_or_else(|| tr!("(ドキュメントのフォルダが見つかりません)").into())).monospace());
                            if ui.small_button(tr!("フォルダを開く")).clicked() {
                                if let Some(d) = autosave::project_dir() {
                                    lemonteavideo_ui::os_shell::open_folder(&d);
                                }
                            }
                        });
                        ui.label(RichText::new(tr!("まだ保存していないプロジェクトを「名前を付けて保存」するときに、最初に開く場所です")).small().weak());
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            ui.checkbox(&mut self.prefs.autosave, tr!("自動保存する"));
                            ui.add_enabled(self.prefs.autosave, crate::edit_widgets::value(&mut self.prefs.autosave_minutes, 1..=60).suffix(tr!(" 分ごと")));
                        });
                        ui.label(
                            RichText::new(tf!(
                                "保存していない変更があるとき、プロジェクトのフォルダの中の「{0}」フォルダに書きます (元のプロジェクトのファイルは書き換えません)。まだ保存していないプロジェクトは、既定の保存先の「{0}」に書きます。\n保存したとき・「保存せずに終了」したときは消えます。異常終了したときは、次にそのプロジェクトを開くとき (起動時の選択画面からも) 復元できます",
                                autosave::DIR_NAME
                            ))
                            .small()
                            .weak(),
                        );
                    }
                    2 => {
                        ui.checkbox(&mut self.prefs.fine_wheel, tr!("無段階ホイールの細かい回転に対応する")).on_hover_text(
                            tr!("オン: 無段階 (高解像度) ホイールを少し回した分だけ細かく動く\nオフ: 1 ノッチ分回るまで動かない (普通のホイールと同じ動き)"),
                        );
                        ui.horizontal(|ui| {
                            ui.label(tr!("拡大縮小の速さ (Ctrl+ホイール 1 ノッチあたり)"));
                            ui.add(crate::edit_widgets::value(&mut self.prefs.wheel_zoom_step, 1.05..=2.0).speed(0.01).suffix(tr!(" 倍")));
                        });
                        ui.add_space(8.0);
                        ui.label(RichText::new(tr!("タイムライン・グループの画面での移動")).strong());
                        ui.radio_value(&mut self.prefs.wheel_vertical, false, tr!("ホイールで左右、Shift+ホイールで上下に移動"));
                        ui.radio_value(&mut self.prefs.wheel_vertical, true, tr!("ホイールで上下、Shift+ホイールで左右に移動"));
                        ui.label(
                            RichText::new(tr!("Alt+ホイールは Shift+ホイールと同じです。Ctrl+ホイールは、再生中は再生位置、止めているときはポインターの位置を中心に拡大縮小します"))
                                .small()
                                .weak(),
                        );
                        ui.label(RichText::new(tr!("スムーズスクロールは使いません (回した分だけすぐに動きます)")).small().weak());
                    }
                    3 => {
                        ui.label(RichText::new(tr!("新しいタイムラインの初期値")).small().weak());
                        ui.checkbox(&mut self.prefs.new_color_extended, tr!("新しいタイムラインの色拡張を ON にする")).on_hover_text(
                            tr!("新しいプロジェクトの最初のタイムラインと、「プロジェクト」パネルの「+ 新規」で作るタイムラインの色拡張 (色補正・32-bit float での処理) をオンにします。作ったあとはタイムライン設定で変えられます"),
                        );
                        ui.checkbox(&mut self.prefs.new_edit_extended, tr!("新しいタイムラインの編集拡張を ON にする")).on_hover_text(
                            tr!("新しいプロジェクトの最初のタイムラインと、「プロジェクト」パネルの「+ 新規」で作るタイムラインの編集拡張 (クリップを展開して値にキーフレームを打つ) をオンにします。作ったあとはタイムライン設定で変えられます"),
                        );
                        ui.separator();
                        ui.label(RichText::new(tr!("新しく開いたプロジェクトの初期値")).small().weak());
                        ui.checkbox(&mut self.prefs.link_av, tr!("同じ素材の映像と音声をリンクして一緒に動かす"));
                        ui.checkbox(&mut self.prefs.snapping, tr!("スナップ"));
                        ui.separator();
                        ui.checkbox(&mut self.prefs.roll_edit, tr!("クリップを伸ばすとき、接している隣のクリップを削って伸ばす")).on_hover_text(
                            tr!("オフ (既定): クリップの端を伸ばすと、接している隣のクリップの手前で止まります
オン: 隣のクリップに接しているとき、伸ばした分だけ隣のクリップを削って伸ばします (境目が動き、2 つの合計の長さは変わりません)
  マルチカメラのカット同士でも同じです。境目はどちら側を掴んでも、ドラッグした向きへ動きます (縮める向きなら隣が伸びます)
  縮める向きで隣を伸ばさずに離すこともできます (下の設定。通常のクリップとマルチカメラのカットで別々)
  隣と間が空いているクリップの端は今までどおりです
  動かせるのは、伸びるクリップの素材の残りまでと、削られるクリップが 1 フレーム残るまでです
  複数のクリップを選んでいるときは、選んだクリップの境目がまとめて同じだけ動きます
  リンクした映像と音声は一緒に動きます。スナップ (Alt で一時的に無効) は今までどおり効きます"),
                        );
                        ui.add_enabled_ui(self.prefs.roll_edit, |ui| {
                            ui.indent("roll_gap", |ui| {
                                ui.label(tr!("縮める向きにドラッグしたとき、隣を伸ばさずに離す (間を空ける)")).on_hover_text(
                                    tr!("オフ (既定): 接している境目を縮める向きにドラッグすると、境目が動いて隣のクリップが伸びます
オン: 隣のクリップは伸びず、掴んだクリップだけが縮んで間が空きます (伸ばす向きは、オフでも隣を削ります)"),
                                );
                                ui.checkbox(&mut self.prefs.roll_gap_clip, tr!("通常のクリップ"));
                                ui.checkbox(&mut self.prefs.roll_gap_multicam, tr!("マルチカメラのカット"));
                            });
                        });
                        ui.checkbox(&mut self.prefs.audio_sample_edit, tr!("音声トラックのクリップをサンプル単位で動かす")).on_hover_text(
                            tr!("オフ (既定): クリップはフレーム単位で動きます
オン: 音声トラックのクリップだけ、タイムラインのサンプリングレートの 1 サンプル単位で動かせます (映像トラックはフレーム単位のまま)
  ドラッグ: フレームに丸めずに置きます。リンクした映像も一緒に動くときはフレーム単位です (Alt を押しながらドラッグすると音声だけ)
  Alt+← / →: 選んだ音声クリップを 1 サンプル、Alt+Shift+← / →: 10 サンプル動かします
すでに置いてあるクリップの位置は変わりません"),
                        );
                    }
                    4 => {
                        ui.checkbox(&mut self.prefs.marker_frames, tr!("マーカーをフレーム単位で置く")).on_hover_text(
                            tr!("オフ (既定): マーカーは秒の区切り (00:01:23:00 など) に置きます。再生位置が秒の途中なら、その秒の頭に置きます。ドラッグでの移動や範囲のアウトも 1 秒単位です
オン: 再生位置のフレームにそのまま置きます。ドラッグでの移動や範囲のアウトもフレーム単位です
すでに置いてあるマーカーの位置は変わりません"),
                        );
                    }
                    5 => {
                        ui.checkbox(&mut self.prefs.multicam_full_quality, tr!("プロキシOFFの時マルチカメラのタイルのプロキシ強制を緩和")).on_hover_text(
                            tr!("プレビューがプロキシ OFF のとき (プロキシが 1 つもないときも) だけ効きます。プロキシ ON のときは、この設定にかかわらずタイルはプロキシで表示します
オン: タイルが大きいときは、表示の大きさ (2K まで) で元素材から読み込みます (GPU でデコード)。
  タイルが 640 以下の大きさのときと、元素材が見つからないときはプロキシのままです
オフ: タイルは常にプロキシ (プロキシがない素材は元素材を 640x360) で表示します (軽い)
プロキシで表示しているタイルには、アングル名の横に (プロキシ) と出ます"),
                        );
                        ui.label(RichText::new(tr!("オンにすると重くなります (アングルの数だけ元素材を大きく読み込みます)")).small().weak());
                        ui.checkbox(&mut self.prefs.multicam_cut_when_stopped, tr!("再生していないときも、アングルの切り替えでカットを入れる")).on_hover_text(
                            tr!("マルチカメラ画面のクリックと 1〜9 キーでのアングルの切り替え方
オフ (既定): 再生していないときは、カットを入れずに、再生位置にあるクリップ (カットで分かれた区間) 全体をそのアングルにします
オン: 再生していないときも、再生位置でカットを入れて、そこから次のカットまでをそのアングルにします (前の動き)
再生中は、どちらでもその位置でカットを入れて切り替えます"),
                        );
                    }
                    6 => {
                        ui.checkbox(&mut self.prefs.allow_ai, tr!("MCP からの操作を受け付ける (この PC の中だけ)")).on_hover_text(
                            tr!("オン (既定): AI (MCP サーバー lemonteavideo-mcp) が、この画面で開いているプロジェクトを直接編集・再生できます
AI の編集は画面にすぐ反映され、Ctrl+Z で取り消せます。保存は AI が保存を頼まれたときか、自分で保存したときだけです
つなげるのは同じ PC の同じ利用者の AI だけです (接続先と合言葉は利用者のフォルダに書きます)
オフ: 受け付けません (つながっている AI も切断します)"),
                        );
                        plugin_ui::mcp_trust_pref(ui, self.prefs.allow_ai, &mut ai_trust);
                    }
                    7 => {
                        // ---- 読み込み ----
                        ui.checkbox(&mut self.prefs.auto_deinterlace, tr!("インターレース素材は自動で解除")).on_hover_text(
                            tr!("オン (既定): インターレースの素材を読み込んだら、確認画面を出さずに、おすすめの設定 (高品質で解除・ファイルの画素の縦横比) にします
  フィールドの順はファイルの情報、なければ調べた目安 (それもなければトップファースト) を使います
  映像トラックが何本もある素材は、今までどおり確認画面を出します
オフ: 読み込んだときに確認画面を出します (トップファースト・ボトムファーストを見比べて選べます)
どちらでも、素材の右クリックの「映像の設定」からあとで変えられます"),
                        );
                        ui.add_space(12.0);
                        ui.label(RichText::new(tr!("高解像度の動画 (ベータ)")).strong());
                        let (mut k16, mut k32) = (self.prefs.load_16k, self.prefs.load_32k);
                        let r16 = ui.checkbox(&mut k16, tr!("16K動画読み込み(ベータ)")).on_hover_text(
                            tr!("オフ (既定): 長辺が 8192 を超えて 16384 までの動画 (10K・12K・16K) と、その解像度の動画・タイムラインがあるプロジェクトを読み込みません
オン: 読み込みます。タイムライン設定で 16K を選べます
オフにすると、32K もオフになります"),
                        );
                        let r32 = ui.checkbox(&mut k32, tr!("32K動画読み込み(ベータ)")).on_hover_text(
                            tr!("オフ (既定): 長辺が 16384 を超える動画と、その解像度の動画・タイムラインがあるプロジェクトを読み込みません
オン: 読み込みます。タイムライン設定で 32K を選べます
オンにすると、16K もオンになります"),
                        );
                        if r16.changed() {
                            self.prefs.set_load_16k(k16);
                        }
                        if r32.changed() {
                            self.prefs.set_load_32k(k32);
                        }
                        ui.label(RichText::new(tr!("GPU のメモリを多く使います (32K の書き出しは 32 GB ほど)。静止画は対象外です。
32K をオンにすると 16K もオンに、16K をオフにすると 32K もオフになります。
動画編集・高速編集・変換・MCP からの操作で共通です。開いているプロジェクトは、オフにしても閉じるまでそのままです")).small().weak());
                        ui.add_space(12.0);
                        ui.label(RichText::new(tr!("解析などで素材を読むとき")).strong());
                        {
                            use lemonteavideo_media::drive_queue::{self, ReadMode};
                            let mut m = ReadMode::from_str(&self.prefs.read_mode);
                            for k in ReadMode::ALL {
                                ui.radio_value(&mut m, k, k.label());
                            }
                            self.prefs.read_mode = m.as_str().to_string();
                            ui.label(
                                RichText::new(tr!("波形・音声での同期・ラウドネスの測定・文字起こしのように、素材を最後まで読む処理の読み方です。
HDD は複数のファイルを同時に読むとヘッドが行き来して何倍も遅くなるので、同じドライブのファイルは順番に読みます
(8K の素材などは 1 つずつ。プロキシや音声ファイルは、デコードを同時に進めて、大きな塊ごとに順番に読みます)。
再生・サムネイル・書き出し・プロキシの作成・手ブレ補正の解析は、この設定にかかわらず同時に読みます"))
                                    .small()
                                    .weak(),
                            );
                            // 開いているプロジェクトの素材のドライブの種類
                            if let Some(d) = &self.doc {
                                let mut roots: Vec<(std::path::PathBuf, std::path::PathBuf)> = Vec::new();
                                for md in &d.editor.project.media {
                                    let p = std::path::PathBuf::from(&md.path);
                                    let root = p.components().next().map(|c| std::path::PathBuf::from(c.as_os_str())).unwrap_or_default();
                                    if !roots.iter().any(|r| r.0 == root) {
                                        roots.push((root, p));
                                    }
                                }
                                let list: Vec<String> = roots
                                    .iter()
                                    .map(|(r, p)| {
                                        let kind = match drive_queue::is_hdd(p) {
                                            Some(true) => "HDD",
                                            Some(false) => "SSD",
                                            None => tr!("種類が分からないドライブ"),
                                        };
                                        format!("{} {kind}", r.display())
                                    })
                                    .collect();
                                if !list.is_empty() {
                                    ui.label(RichText::new(tf!("このプロジェクトの素材のドライブ: {}", list.join(tr!("、")))).small().weak());
                                }
                            }
                        }
                        ui.add_space(12.0);
                        self.decode_path_prefs(ui);
                        ui.add_space(12.0);
                        ui.label(RichText::new(tr!("プレビューの音の読み先")).strong());
                        {
                            use lemonteavideo_playback::audio::PreviewAudioSource;
                            let mut m = PreviewAudioSource::from_str(&self.prefs.preview_audio_source);
                            for k in PreviewAudioSource::ALL {
                                ui.radio_value(&mut m, k, k.label());
                            }
                            self.prefs.preview_audio_source = m.as_str().to_string();
                            ui.label(
                                RichText::new(tr!("動画編集と高速編集のプレビューで、音を元素材とプロキシのどちらから読むかです。
「常に元素材から」でも、元素材が見つからない素材はプロキシの音を鳴らします (プロキシだけで編集するときなど)。
元素材が戻ると、次に再生・シークしたときから元素材の音に戻ります (高速編集では、次にファイルを開いたときから)。
プロキシの音は圧縮しているので、元素材より少し劣ります。書き出しには影響しません。
高速編集では、設定を変えると次にファイルを開いたときから変わります"))
                                    .small()
                                    .weak(),
                            );
                        }
                    }
                    8 => {
                        // ---- プロキシ ----
                        use lemonteavideo_media::proxy::{ProxyAudio, ProxyResolution};
                        let note = |ui: &mut egui::Ui, t: &str| {
                            ui.label(RichText::new(t).small().weak());
                        };
                        ui.label(RichText::new(tr!("解像度")).strong());
                        let mut r = ProxyResolution::from_str(&self.prefs.proxy_resolution);
                        for k in ProxyResolution::ALL {
                            let def = if k == ProxyResolution::default() { tr!(" (既定)") } else { "" };
                            ui.radio_value(&mut r, k, tf!("{}{def}: 長辺 {} px", k.as_str(), k.long_side()));
                        }
                        self.prefs.proxy_resolution = r.as_str().to_string();
                        note(ui, tr!("短辺は縦横比に合わせます (16:9 なら 426x240 / 640x360 / 854x480 / 1280x720)。縦長の素材も長辺で決めます。元より大きくはしません"));
                        ui.add_space(12.0);
                        ui.label(RichText::new(tr!("音声")).strong());
                        let mut a = ProxyAudio::from_str(&self.prefs.proxy_audio);
                        ui.radio_value(&mut a, ProxyAudio::Compressed, tr!("圧縮 (既定)"));
                        note(ui, tr!("元の音声が非圧縮・可逆圧縮なら Opus 192 kbps にします。非可逆圧縮ならそのまま写します"));
                        ui.radio_value(&mut a, ProxyAudio::Lossless, tr!("ロスレス"));
                        note(ui, tr!("元の音声が非圧縮・可逆圧縮なら、同じビット深度・サンプリングレートの FLAC (float なら WavPack) にします。非可逆圧縮ならそのまま写します"));
                        self.prefs.proxy_audio = a.as_str().to_string();
                        ui.add_space(12.0);
                        ui.label(RichText::new(tr!("自動で作成")).strong());
                        ui.checkbox(&mut self.prefs.auto_proxy, tr!("追加した動画のプロキシを自動で作成する (既定)")).on_hover_text(
                            tr!("動画の素材を追加したとき、使えるプロキシ (Proxies フォルダなどに作ってあるもの) がなければ、すぐにプロキシを作り始めます
いくつも追加したときは、まとめて作ります。MCP から追加した動画も同じです。作っている間も編集を続けられます。作成の画面の「中止」で止められます
動画編集だけです。高速編集では作りません"),
                        );
                        ui.add_enabled_ui(self.prefs.auto_proxy, |ui| {
                            ui.indent("auto_proxy_interlaced", |ui| {
                                ui.checkbox(&mut self.prefs.auto_proxy_interlaced, tr!("インターレースの素材も自動で作成する")).on_hover_text(
                                    tr!("オフ (既定): インターレースの素材は自動では作りません (右クリックの「プロキシを作成」で作れます)
オン: インターレース解除の設定が決まってから (確認画面で反映・何もしないを選んだとき、自動で解除したとき) 作り始めます
プロキシは解除した映像で作るので、あとで解除の設定を変えたら作り直しになります"),
                                );
                            });
                        });
                        note(ui, tr!("手動では、素材の右クリックの「プロキシを作成」か「ファイル > プロキシをまとめて作成」で作れます"));
                        ui.add_space(12.0);
                        ui.label(RichText::new(tr!("素材の隣に書けないとき")).strong());
                        ui.checkbox(&mut self.prefs.proxy_spare, tr!("別のフォルダに作る (既定)")).on_hover_text(
                            tr!("素材の隣の Proxies フォルダに書けないとき (読み取り専用のカードやディスク、許可のない共有フォルダ、空きの足りないドライブなど) だけ使います
オフ: 作らずに、作れなかったことを知らせます"),
                        );
                        ui.add_enabled_ui(self.prefs.proxy_spare, |ui| {
                            ui.indent("proxy_spare", |ui| {
                                let own = !self.prefs.proxy_spare_dir.trim().is_empty();
                                let dir = if own { Some(PathBuf::from(self.prefs.proxy_spare_dir.trim())) } else { lemonteavideo_media::proxy::default_spare_dir() }.unwrap_or_default();
                                let name = dir.display().to_string();
                                ui.add(egui::Label::new(RichText::new(&name).monospace().small()).truncate()).on_hover_text(&name);
                                ui.horizontal(|ui| {
                                    if ui.button(tr!("フォルダを選ぶ...")).clicked() {
                                        let mut dlg = rfd::FileDialog::new().set_title(lemonteavideo_i18n::flat(tr!("プロキシを作るフォルダ")));
                                        if dir.is_dir() {
                                            dlg = dlg.set_directory(&dir);
                                        }
                                        if let Some(d) = dlg.pick_folder() {
                                            self.prefs.proxy_spare_dir = d.to_string_lossy().into_owned();
                                        }
                                    }
                                    if ui.add_enabled(own, egui::Button::new(tr!("既定に戻す"))).clicked() {
                                        self.prefs.proxy_spare_dir.clear();
                                    }
                                    if ui.add_enabled(dir.is_dir(), egui::Button::new(tr!("フォルダを開く"))).on_disabled_hover_text(tr!("まだ何も作っていないので、フォルダがありません")).clicked() {
                                        lemonteavideo_ui::os_shell::open_folder(&dir);
                                    }
                                });
                            });
                        });
                        note(ui, tr!("素材の中身で見分けるので、カードを差し替えて同じ名前の別の動画になっても、前のプロキシを間違えて使いません。いらなくなったものは、フォルダを開いて消せます"));
                        ui.add_space(12.0);
                        ui.label(RichText::new(tr!("作り方")).strong());
                        let codec = if edition::LEGACY { lemonteavideo_media::proxy::CODEC } else { "H.265" };
                        let how = tf!("映像は {codec}、ファイルは素材の隣の Proxies フォルダの「<名前>_Proxy.mkv」です。音声のトラックは全部残します。
いくつも作るときは、GPU 1 台につき 1 つずつ同時に作ります (NVIDIA は NVENC、Intel は QSV、AMD は AMF で。内蔵 GPU も使います)。重い素材ではエンコードよりデコード (元の映像を読むこと) が詰まるので、デコーダーを複数持つ GPU だけ、その数まで同時に作る数を増やします。GPU でデコードできない形式 (ProRes など) や内蔵 GPU では CPU でデコードし、CPU でデコードするものは全体で同時に 1 つまでにします (その間もほかの GPU は作り続けます)。GPU のエンコーダーがなければ CPU で 1 つずつ作ります。
この設定は、これから作るプロキシに使います。作ってあるプロキシ (以前の .mov なども) は、設定を変えてもそのまま使います");
                        // 2 行目からは GPU でいくつも作る話なので、GPU を使わない版では 1 行目だけ
                        note(ui, if edition::GPU { how.as_str() } else { how.lines().next().unwrap_or_default() });
                    }
                    10 => {
                        // ---- 音声出力 ----
                        self.audio_output_prefs(ui);
                    }
                    11 => {
                        // ---- キャッシュ ----
                        self.cache_prefs(ui);
                    }
                    12 => self.midi.prefs(ui),
                    _ => {
                        // ---- 書き出し ----
                        ui.label(RichText::new(tr!("書き出しの画面を開いたとき")).strong());
                        ui.radio_value(&mut self.prefs.export_site_first, false, tr!("通常の画面 (既定)"));
                        ui.radio_value(&mut self.prefs.export_site_first, true, tr!("動画サイト向けの画面"));
                        ui.label(RichText::new(tr!("「書き出し」で開いたときに最初に出す画面です。開いたあとは、画面の中の切り替えのボタンでいつでも切り替えられます")).small().weak());
                        ui.add_space(12.0);
                        // ---- FFmpeg ----
                        ui.label(RichText::new(tr!("書き出しに使う FFmpeg")).strong());
                        ui.label(
                            RichText::new(tr!("書き出し・プロキシ作成・高速編集の切り出しに使う ffmpeg.exe。読み込み (再生) は常に同梱の LGPL 版を使います。\n別途インストールした GPL 版を選ぶと、H.264 / H.265 を CPU (x264 / x265) でも書き出せます。"))
                                .small()
                                .weak(),
                        );
                        let list = self.ffmpeg_list.lock().unwrap().clone();
                        match list {
                            None => {
                                if !self.ffmpeg_detecting {
                                    self.ffmpeg_detecting = true;
                                    let l = self.ffmpeg_list.clone();
                                    std::thread::spawn(move || {
                                        let v = lemonteavideo_media::ffmpeg_exe::candidates().into_iter().map(|p| {
                                            let i = lemonteavideo_media::ffmpeg_exe::describe(&p);
                                            (p, i)
                                        }).collect();
                                        *l.lock().unwrap() = Some(v);
                                    });
                                }
                                ui.horizontal(|ui| {
                                    ui.spinner();
                                    ui.label(tr!("ffmpeg を探しています..."));
                                });
                                ctx.request_repaint_after(std::time::Duration::from_millis(200));
                            }
                            Some(list) => {
                                let bundled = lemonteavideo_media::ffmpeg_exe::bundled();
                                ui.radio_value(&mut self.prefs.ffmpeg_path, String::new(), tr!("自動 (同梱のもの、なければ PATH のもの)"));
                                for (p, info) in &list {
                                    let ps = p.display().to_string();
                                    let tag = if bundled.as_deref() == Some(p.as_path()) { tr!("同梱") } else { tr!("インストール済み") };
                                    let label = format!("{tag}: {}", info.as_ref().map(|i| i.label()).unwrap_or_else(|| tr!("実行できません").into()));
                                    ui.radio_value(&mut self.prefs.ffmpeg_path, ps.clone(), label).on_hover_text(ps);
                                }
                                if !self.prefs.ffmpeg_path.is_empty() && !list.iter().any(|(p, _)| p.display().to_string() == self.prefs.ffmpeg_path) {
                                    let cur = self.prefs.ffmpeg_path.clone();
                                    ui.radio_value(&mut self.prefs.ffmpeg_path, cur.clone(), tf!("指定: {cur}"));
                                }
                                ui.horizontal(|ui| {
                                    if ui.button(tr!("参照...")).clicked() {
                                        let d = rfd::FileDialog::new();
                                        if let Some(p) = if cfg!(windows) { d.add_filter("ffmpeg.exe", &["exe"]) } else { d }.pick_file() {
                                            self.prefs.ffmpeg_path = p.display().to_string();
                                        }
                                    }
                                    if ui.button(tr!("再検出")).clicked() {
                                        *self.ffmpeg_list.lock().unwrap() = None;
                                        self.ffmpeg_detecting = false;
                                    }
                                    if cfg!(windows) && !list.iter().any(|(_, i)| i.as_ref().is_some_and(|i| i.gpl)) {
                                        if ui
                                            .button(tf!("winget で GPL 版をインストール ({})...", lemonteavideo_media::ffmpeg_exe::WINGET_ID))
                                            .on_hover_text(tf!(
                                                "コマンドプロンプトを開いて「winget install --id {} -e」を実行します。\nGPL 版はこのアプリには同梱せず、利用者の PC に直接入ります。終わったら「再検出」を押してください",
                                                lemonteavideo_media::ffmpeg_exe::WINGET_ID
                                            ))
                                            .clicked()
                                        {
                                            if let Err(e) = lemonteavideo_media::ffmpeg_exe::winget_install() {
                                                self.message = tf!("winget を起動できません: {e}");
                                            }
                                        }
                                    }
                                });
                            }
                        }
                    }
                    }
                }));
            });
            ui.separator();
            let changed = self.prefs != base || theme != theme_before || language != language_before || ai_trust != ai_trust_before;
            ui.horizontal(|ui| {
                if ui.add_enabled(changed, lemonteavideo_ui::theme::primary_button(ui, tr!("適用"))).clicked() {
                    apply = true;
                }
                if changed {
                    ui.label(RichText::new(tr!("適用していない変更があります (適用せずに閉じると捨てます)")).small().weak());
                }
                // 環境設定の初期化: すべての項目を既定に戻し、使い方 (初心者・一般・ベテラン) を選ぶ画面をもう一度出す
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if self.prefs_reset_ask {
                        if ui.button(tr!("やめる")).clicked() {
                            self.prefs_reset_ask = false;
                        }
                        if ui.button(RichText::new(tr!("初期化する")).color(ui.visuals().warn_fg_color)).clicked() {
                            self.prefs = live.initialized();
                            theme = egui::ThemePreference::System;
                            language = None;
                            ai_trust = true;
                            // レイアウトも既定に戻す (別窓もしまい、ロックする。スコープ・カラーはベテランを選んだときだけ出す)
                            self.layout.reset(layout::default_dock());
                            self.layout.locked = true;
                            self.midi.reset(ctx);
                            self.prefs_reset_ask = false;
                            apply = true;
                        }
                        ui.label(RichText::new(tr!("すべての項目とレイアウトを既定に戻します (最近のプロジェクトは残します)")).small());
                    } else if ui.button(tr!("初期化...")).on_hover_text(tr!("環境設定のすべての項目とレイアウトを既定に戻し、はじめの設定 (初心者・一般・ベテラン) を選ぶ画面をもう一度出します")).clicked() {
                        self.prefs_reset_ask = true;
                    }
                });
            });
        });
        let draft = std::mem::replace(&mut self.prefs, live);
        if !apply {
            if !open {
                self.prefs_reset_ask = false;
            }
            self.show_prefs = open;
            self.prefs_draft = open.then_some((base, draft, theme, language));
            self.prefs_ai_trust = open.then_some(ai_trust);
            return;
        }
        // ---- 適用: 画面で変えた項目だけを今の設定に写して保存し、反映して閉じる (タイムライン設定と同じ) ----
        if theme != theme_before {
            lemonteavideo_ui::theme::set(ctx, theme);
        }
        if language != language_before {
            lemonteavideo_ui::lang::set(ctx, language);
        }
        self.show_prefs = false;
        self.prefs_draft = None;
        self.prefs_ai_trust = None;
        // 画面を開いている間に、音声編集で共通の設定を変えていれば、そちらに合わせてから（触っていないものを、古い値で書き戻さないように）
        if self.autotest.is_none() {
            self.follow_shared();
        }
        let before = self.prefs.clone();
        self.prefs.merge_changes(&base, &draft);
        plugin_ui::save_mcp_trust(self.prefs.allow_ai, Some(ai_trust));
        if self.prefs != before {
            self.prefs.save();
            self.prefs.save_shared(&before);
            lemonteavideo_media::drive_queue::set_mode(lemonteavideo_media::drive_queue::ReadMode::from_str(&self.prefs.read_mode));
            lemonteavideo_media::hw::set_path(lemonteavideo_media::hw::DecodePath::from_str(&self.prefs.decode_path));
            lemonteavideo_media::proxy::use_spare_dir(self.prefs.proxy_spare, &self.prefs.proxy_spare_dir);
            if self.prefs.audio_output_mode != before.audio_output_mode || self.prefs.audio_output_device != before.audio_output_device {
                // 保存した設定で開き直す
                let st = self.output_settings();
                if let Some(d) = self.doc.as_mut() {
                    d.reopen_audio(&st);
                    self.message = match &d.audio {
                        None => tr!("音声デバイスを開けませんでした (音なしで再生します)").to_string(),
                        Some(a) => match &a.warning {
                            Some(w) => w.replace('\n', " / "),
                            None => tf!("音声の出力: {} / {} / {}", a.device_name, a.mode.label(), a.format),
                        },
                    };
                }
            }
            if self.prefs.ffmpeg_path != before.ffmpeg_path {
                // 書き出し画面のエンコーダーの確認をやり直す
                self.export.reset_detect();
            }
            if let Some(d) = self.doc.as_mut() {
                if self.prefs.link_av != before.link_av {
                    d.linked = self.prefs.link_av;
                }
                if self.prefs.snapping != before.snapping {
                    d.snapping = self.prefs.snapping;
                }
                d.angle_cut_when_stopped = self.prefs.multicam_cut_when_stopped;
                d.marker_frames = self.prefs.marker_frames;
                d.roll_edit = self.prefs.roll_edit;
                d.roll_gap_clip = self.prefs.roll_gap_clip;
                d.roll_gap_multicam = self.prefs.roll_gap_multicam;
                d.audio_samples = self.prefs.audio_sample_edit;
                d.new_color_extended = self.prefs.new_color_extended;
                d.new_edit_extended = self.prefs.new_edit_extended;
            }
        }
    }

    fn seq_settings_window(&mut self, ctx: &egui::Context, msg: &mut Option<String>) {
        let Some(mut s) = self.seq_settings.clone() else {
            self.seq_adjust = None;
            self.seq_fps_input = None;
            self.seq_name = None;
            self.seq_settings_orig = None;
            return;
        };
        let Some(doc) = self.doc.as_mut() else { return };
        let (orig_sid, orig, orig_name) = self.seq_settings_orig.get_or_insert_with(|| (doc.seq_id.clone(), doc.seq().settings.clone(), doc.seq().name.clone())).clone();
        if orig_sid != doc.seq_id {
            // 開いたまま別のタイムラインに切り替えた: 写しは開いたタイムラインのものなので、閉じる (別のタイムラインに当てない)
            self.seq_settings = None;
            self.seq_settings_orig = None;
            self.seq_adjust = None;
            self.seq_fps_input = None;
            self.seq_name = None;
            *msg = Some(tr!("タイムラインを切り替えたので、タイムライン設定の画面を閉じました (変えた値は適用していません)").into());
            return;
        }
        let mut seq_name = self.seq_name.take().unwrap_or_else(|| doc.seq().name.clone());
        let (pref_on, pref_mode) = (self.prefs.layout_adjust, self.prefs.layout_adjust_mode);
        let mut vr_media = !self.seq_vr_only;
        let mut adj = self.seq_adjust.unwrap_or(SeqAdjust { on: pref_on, mode: pref_mode, auto: false, manual: false });
        let from = (doc.seq().settings.width, doc.seq().settings.height);
        // 読み込みをオフにしている 16K・32K には変えられない (変えると、保存したあと開けなくなる)。今の解像度のままなら止めない
        let large_ok = lemonteavideo_media::large::Allowed { k16: self.prefs.load_16k, k32: self.prefs.load_32k };
        let large_off = |s: &lemonteavideo_core::SequenceSettings| large_ok.blocks(s.width, s.height).filter(|_| (s.width, s.height) != from);
        // フレームレートの直接入力の欄 (入力中の文字, 読めなかった理由)
        let mut fps_input = self.seq_fps_input.take();
        let fps_input = &mut fps_input;
        let mut open = true;
        let mut apply = false;
        let mut cat = self.seq_cat;
        crate::dialog_win::show(ctx, "seq_settings", tr!("タイムライン設定"), [560.0, 420.0], true, &mut open, |ui| {
            // 名前 (いつも上に)。その下は 左: 分類 / 中: 選んだ分類の項目 / 右: 変更のまとめ・素材に合わせる・適用
            ui.horizontal(|ui| {
                ui.label(tr!("名前"));
                ui.add(egui::TextEdit::singleline(&mut seq_name).desired_width(320.0)).on_hover_text(tr!("タイムラインの名前 (タブ・「プロジェクト」パネル・書き出しのファイル名の既定に使う)"));
            });
            ui.separator();
            let changes = seq_changes(&orig, &s, &doc.editor.project);
            ui.horizontal_top(|ui| {
            ui.vertical(|ui| {
                ui.set_width(96.0);
                for c in SeqCat::ALL {
                    // 変えた項目のある分類には印
                    let mark = if changes.iter().any(|x| x.0 == c) { " •" } else { "" };
                    ui.selectable_value(&mut cat, c, format!("{}{mark}", c.label()));
                }
            });
            ui.separator();
            ui.vertical(|ui| {
            ui.set_min_width(600.0);
            ui.set_min_height(360.0);
            egui::Grid::new("seq-settings").num_columns(2).min_col_width(110.0).spacing([12.0, 8.0]).show(ui, |ui| {
                // 今の解像度の比率・DCP と、16:9 の基準の大きさ
                use aspect::Aspect;
                use lemonteavideo_core::command::LayoutAdjust;
                let found = aspect::detect(s.width, s.height);
                let base = found.map(|f| f.2).unwrap_or_else(|| aspect::base_of(s.width, s.height));
                let cur = found.map(|f| f.0);
                let dcp = found.is_some_and(|f| f.1);
                if cat == SeqCat::Video {
                ui.label(tr!("解像度"));
                ui.horizontal(|ui| {
                    let mut large = false;
                    for (w, h) in aspect::PRESETS {
                        // 16K 以上は扱いが違う (タイルに分ける) ので、8K 以下と縦線で分ける
                        if aspect::tiled((w, h)) && !large {
                            large = true;
                            ui.separator();
                        }
                        let off = large_ok.blocks(w, h);
                        let r = ui.add_enabled(off.is_none(), egui::Button::selectable(found.is_some() && base == (w, h), labels::resolution_label(w, h))).on_hover_text(aspect::preset_hint((w, h)));
                        if r.on_disabled_hover_text(off.map(|t| t.enable_hint()).unwrap_or_default()).clicked() {
                            // 比率がどれにも当たらない (手で入れた) 解像度は、縦長なら 9:16、横長なら 16:9 にする
                            let a = cur.unwrap_or(if s.width < s.height { Aspect::Vertical } else { Aspect::Tv });
                            (s.width, s.height) = a.size((w, h), dcp);
                            adj.manual = false;
                        }
                    }
                });
                ui.end_row();
                ui.label("");
                ui.horizontal(|ui| {
                    ui.add(crate::edit_widgets::value(&mut s.width, 16..=32768).speed(2.0));
                    ui.label("x");
                    ui.add(crate::edit_widgets::value(&mut s.height, 16..=32768).speed(2.0));
                });
                ui.end_row();
                if let Some(t) = large_off(&s) {
                    ui.label("");
                    ui.colored_label(ui.visuals().warn_fg_color, tf!("{} の解像度です。{}", t.label(), t.enable_hint()));
                    ui.end_row();
                }
                ui.label(tr!("比率"));
                ui.horizontal(|ui| {
                    let text = cur.map(|a| a.label().to_string()).unwrap_or_else(|| tf!("そのほか ({:.3}:1)", s.width as f64 / s.height.max(1) as f64));
                    egui::ComboBox::from_id_salt("aspect").width(220.0).selected_text(text).show_ui(ui, |ui| {
                        for a in Aspect::ALL {
                            if ui.selectable_label(cur == Some(a), a.label()).clicked() && cur != Some(a) {
                                (s.width, s.height) = a.size(base, dcp && a.cinema());
                                adj.manual = false;
                            }
                        }
                    })
                    .response
                    .on_hover_text(tr!("16:9 より横長の比率は幅を保って上下を、縦長寄りの比率は高さを保って左右を削った解像度にします"));
                    let mut d = dcp;
                    let cinema = cur.is_some_and(|a| a.cinema());
                    let r = ui
                        .add_enabled(cinema, egui::Checkbox::new(&mut d, tr!("DCP 解像度に合わせる")))
                        .on_hover_text(tr!("2K・4K は DCP の解像度 (4K のシネマスコープなら 4096x1716)、ほかの解像度は 2K の DCP を等倍で拡大・縮小した大きさにします"))
                        .on_disabled_hover_text(tr!("シネマスコープ・フルサイズ・アメリカンビスタのときに選べます"));
                    if r.changed() {
                        if let Some(a) = cur {
                            (s.width, s.height) = a.size(base, d);
                            adj.manual = false;
                        }
                    }
                });
                ui.end_row();
                // 解像度を変えたときの配置の自動調整 (手で選んでいなければ、今のタイムラインからの変わり方で決める)
                adj.refresh(from, (s.width, s.height), pref_on, pref_mode);
                let resized = from != (s.width, s.height);
                ui.label(tr!("配置"));
                ui.vertical(|ui| {
                    ui.add_enabled_ui(resized, |ui| {
                        if ui
                            .checkbox(&mut adj.on, tr!("解像度を変えたら配置を合わせる"))
                            .on_hover_text(
                                tr!("クリップの拡大・位置 (文字は大きさ・位置も) を、解像度の比で直します。オフなら素材の解像度どおりの大きさのまま (拡大の % は変えない)。\n\
                                 比率を変えるときは、はじめは「16:9 の枠に合わせる」(比率だけなら 100% のままで、はみ出した所が切れる。解像度も変えるなら基準の大きさの比)、縦横を入れ替えるときは環境設定の合わせ方にします。\n\
                                 解像度・比率を選び直すと、はじめの値に戻ります"),
                            )
                            .changed()
                        {
                            adj.auto = false;
                            adj.manual = true;
                        }
                        let same_aspect = from.0 as u64 * s.height as u64 == from.1 as u64 * s.width as u64;
                        ui.add_enabled_ui(adj.on && !same_aspect, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(tr!("縦横比が変わるとき"));
                                for m in lemonteavideo_core::command::LayoutAdjust::ALL {
                                    let k = m.ratio(from, (s.width, s.height));
                                    let tip = match m {
                                        LayoutAdjust::Frame => tf!("{:.0}% にします。16:9 (縦長は 9:16) の素材が画面を埋める大きさを保ちます (比率だけ変えるなら 100%)", k * 100.0),
                                        _ => tf!("{:.0}% にします", k * 100.0),
                                    };
                                    if ui.radio_value(&mut adj.mode, m, m.label()).on_hover_text(tip).changed() {
                                        adj.auto = false;
                                        adj.manual = true;
                                    }
                                }
                            });
                        });
                        if resized && adj.on {
                            let mode = if same_aspect { lemonteavideo_core::command::LayoutAdjust::Fill } else { adj.mode };
                            ui.label(RichText::new(tf!("拡大・位置を {:.1}% にします (調整前の値から計算するので、何度変えても誤差はたまりません)", mode.ratio(from, (s.width, s.height)) * 100.0)).small().weak());
                        }
                        // 前に合わせたクリップがあるのに OFF で変えるとき: 調整前の値は使わなくなる
                        let based = doc.seq().tracks.iter().flat_map(|t| t.clips.iter()).filter(|c| c.layout_base.is_some()).count();
                        if resized && !adj.on && based > 0 {
                            ui.label(RichText::new(tf!("前に配置を合わせた {based} 個のクリップは今の値のままになり、次に合わせるときはその値が基準になります")).small().weak());
                        }
                    });
                });
                ui.end_row();
                ui.label(tr!("フレームレート"));
                let rate_before = s.frame_rate;
                ui.vertical(|ui| {
                    ui.horizontal(|ui| fps_ui::pick(ui, "fps", &mut s.frame_rate, fps_input, &labels::fps_presets(), 200.0, ""));
                    fps_ui::notes(ui, &mut s.frame_rate, fps_input, true);
                });
                ui.end_row();
                // レートを変えたら、タイムコードは既定 (ドロップフレームが定義されたレートならドロップフレーム) に戻す
                if s.frame_rate != rate_before {
                    s.non_drop_frame = false;
                }
                ui.label(tr!("タイムコード"));
                if lemonteavideo_core::time::drop_frame_rate(s.frame_rate) {
                    ui.horizontal(|ui| {
                        let mut df = !s.non_drop_frame;
                        ui.radio_value(&mut df, true, tr!("ドロップフレーム (DF)")).on_hover_text(tr!("時計の時刻とずれないよう、10 の倍数でない分の頭でフレームの番号を飛ばします (00:01:00;02 のように「;」で表します)"));
                        ui.radio_value(&mut df, false, tr!("ノンドロップ (NDF)")).on_hover_text(tr!("フレームの番号を飛ばさずに数えます。1 時間で約 3.6 秒、時計の時刻より遅れます"));
                        s.non_drop_frame = !df;
                    });
                } else {
                    ui.add_enabled(false, egui::RadioButton::new(true, tr!("ノンドロップ (NDF)")))
                        .on_disabled_hover_text(tr!("ドロップフレームは 29.97 (30/1.001)・59.94 (60/1.001) のフレームレートだけで定義されています"));
                }
                ui.end_row();
                ui.label("VR");
                ui.vertical(|ui| {
                    // 長い説明で窓が横に広がらないように、折り返す
                    ui.set_max_width(480.0);
                    egui::ComboBox::from_id_salt("timeline-vr").width(180.0).selected_text(s.vr.label()).show_ui(ui, |ui| {
                        for v in lemonteavideo_core::vr::Vr::ALL {
                            ui.selectable_value(&mut s.vr, v, v.label());
                        }
                    });
                    if s.vr.eyes() != lemonteavideo_core::vr::Eyes::One {
                        ui.horizontal(|ui| {
                            ui.label(tr!("瞳孔間距離")).on_hover_text(vr_space::ipd_tip());
                            vr_space::ipd_value(ui, &mut s.vr_ipd);
                        });
                    }
                    let n = if s.vr.is_vr() { vr_space::undecided(&doc.editor.project, doc.seq(), &s).len() } else { 0 };
                    if n > 0 {
                        ui.checkbox(&mut vr_media, tf!("種類の分からない、同じ大きさの動画 {n} 本も、同じ VR の動画にする")).on_hover_text(tr!("録画ソフトで録ったままの動画には、VR のメタデータがありません。VR の録画ならオンのままに、普通の動画ならオフにしてください (あとから、素材の右クリックの「VR の種類」でも変えられます)"));
                    }
                    ui.label(RichText::new(tr!("VR の映像は全体に貼り、文字・画像・普通の動画は、空間に浮かぶ画面として置きます。書き出した動画には、サイトや再生ソフトが VR の動画と見分けるためのメタデータを付けます。プレビューは、右上で見回す表示に切り替えられます")).small().weak());
                });
                ui.end_row();
                }
                if cat == SeqCat::Audio {
                ui.label(tr!("サンプリングレート"));
                egui::ComboBox::from_id_salt("sr").selected_text(format!("{} Hz", s.sample_rate)).show_ui(ui, |ui| {
                    for r in [44100, 48000, 88200, 96000, 176400, 192000] {
                        ui.selectable_value(&mut s.sample_rate, r, format!("{r} Hz"));
                    }
                })
                .response
                .on_hover_text(tr!("書き出しの音声のサンプリングレート"));
                ui.end_row();
                ui.label(tr!("音声の内部処理"));
                ui.vertical(|ui| {
                    use lemonteavideo_core::AudioProcessing as Ap;
                    let tip = |p: Ap| match p {
                                Ap::BitPerfect => tr!("非圧縮・可逆圧縮の素材のサンプルを、変換も加工もせずにそのまま書き出す。カットを横に並べるだけで、重ねる・音量・フェード・ラウドネスは使えない。素材の深度・チャンネル数はすべて同じ、サンプリングレートはタイムラインと同じものだけ"),
                                Ap::Float32 => tr!("素材を 32-bit float にしてからミックス・音量・フェード・ラウドネス・リミッターを計算する (既定)"),
                                Ap::Float64 => tr!("素材を 64-bit float にしてからミックス・音量・フェード・ラウドネス・リミッターを計算する。AAC・Opus で書き出すときは符号化の前に 32-bit float になる"),
                    };
                    egui::ComboBox::from_id_salt("audio-processing")
                        .width(200.0)
                        .selected_text(s.audio_processing.label())
                        .show_ui(ui, |ui| {
                            for p in Ap::ALL {
                                ui.selectable_value(&mut s.audio_processing, p, p.label()).on_hover_text(tip(p));
                            }
                        })
                        .response
                        .on_hover_text(tip(s.audio_processing));
                    if s.audio_processing == lemonteavideo_core::AudioProcessing::BitPerfect {
                        ui.label(RichText::new(tr!("書き出しの音声は素材と同じ深度の PCM・FLAC・WavPack のどれかになります (PCM は MP4・WebM 以外、FLAC は MKV・MP4・FLAC など、WavPack は MKV・MKA・WV)。プレビューは機器に合わせて変換して鳴らします")).small().weak());
                        if s.audio_priority.is_none() {
                            if let Some(r) = crate::bitperfect_ui::rate_hint(ui, doc, s.sample_rate, "") {
                                s.sample_rate = r;
                            }
                        }
                    }
                });
                ui.end_row();
                if s.audio_processing == lemonteavideo_core::AudioProcessing::BitPerfect {
                    ui.label(tr!("優先する音声ファイル"));
                    crate::bitperfect_ui::priority_picker(ui, doc, &mut s);
                    ui.end_row();
                }
                ui.label(tr!("チャンネル"));
                let bp = s.audio_processing == lemonteavideo_core::AudioProcessing::BitPerfect;
                ui.add_enabled_ui(!bp, |ui| {
                    ui.horizontal(|ui| {
                        egui::ComboBox::from_id_salt("audio-layout").selected_text(s.audio_layout.label()).show_ui(ui, |ui| {
                            for l in lemonteavideo_core::AudioLayout::ALL {
                                ui.selectable_value(&mut s.audio_layout, l, format!("{}  ({}ch: {})", l.label(), l.channels(), l.channel_names().join(" ")));
                            }
                        })
                        .response
                        .on_hover_text(tr!("ミックス・プレビュー・書き出しの音声のチャンネルの並び。素材は、クリップの「チャンネルの割り当て」(インスペクター) でこの並びにして使います"))
                        .on_disabled_hover_text(tr!("ビットパーフェクトでは素材のチャンネルのまま書き出します"));
                        if !bp && s.audio_layout.channels() > 2 {
                            ui.label(RichText::new(tr!("機器のスピーカーが足りなければ、プレビューはステレオに混ぜて鳴らします")).small().weak());
                        }
                    });
                });
                ui.end_row();
                }
                if cat == SeqCat::Color {
                ui.label(tr!("色差"));
                egui::ComboBox::from_id_salt("chroma").selected_text(s.chroma.short()).show_ui(ui, |ui| {
                    for c in lemonteavideo_core::Chroma::ALL {
                        ui.selectable_value(&mut s.chroma, c, c.short()).on_hover_text(labels::chroma_hint(c));
                    }
                })
                .response
                .on_hover_text(labels::chroma_hint(s.chroma));
                ui.end_row();
                ui.label(tr!("ビット深度"));
                egui::ComboBox::from_id_salt("depth").selected_text(s.bit_depth.label()).show_ui(ui, |ui| {
                    for d in lemonteavideo_core::BitDepth::ALL {
                        ui.selectable_value(&mut s.bit_depth, d, d.label()).on_hover_text(labels::depth_hint(d));
                    }
                })
                .response
                .on_hover_text(labels::depth_hint(s.bit_depth));
                ui.end_row();
                ui.label(tr!("色空間"));
                let cs_before = s.color_space;
                egui::ComboBox::from_id_salt("cs").selected_text(s.color_space.label()).show_ui(ui, |ui| {
                    use lemonteavideo_core::ColorSpace::*;
                    for c in [Bt709, Bt601, Bt2020, Bt2020Pq, Bt2020Hlg] {
                        ui.selectable_value(&mut s.color_space, c, c.label());
                    }
                });
                // HDR を選んだら 10 ビットにする (8 ビットの PQ / HLG は暗い所・空に段が出て、受け付けない再生機・投稿先も多い。A87)
                if s.color_space != cs_before && s.color_space.is_hdr() && s.bit_depth == lemonteavideo_core::BitDepth::Eight {
                    s.bit_depth = lemonteavideo_core::BitDepth::Ten;
                }
                ui.end_row();
                if s.color_space.is_hdr() && s.bit_depth == lemonteavideo_core::BitDepth::Eight {
                    ui.label("");
                    ui.label(egui::RichText::new(lemonteavideo_i18n::tr(crate::labels::HDR_8BIT_NOTE)).small().color(egui::Color32::from_rgb(240, 170, 50)));
                    ui.end_row();
                }
                // PQ の書き出しに付けるマスタリングの情報 (ST 2086・MaxCLL / MaxFALL。A87)
                if s.color_space == lemonteavideo_core::ColorSpace::Bt2020Pq {
                    ui.label(tr!("マスタリングの情報")).on_hover_text(tr!("PQ (HDR) の書き出しに付ける、マスタリングのディスプレイと明るさの情報。再生機が明るさを合わせるのに使います"));
                    let hdr_media: Vec<(String, lemonteavideo_core::HdrMastering)> = doc
                        .editor
                        .project
                        .media
                        .iter()
                        .filter_map(|m| m.info.as_ref().and_then(|i| i.video.as_ref()).and_then(|v| v.hdr).map(|h| (state::media_name(&doc.editor.project, &m.id), h)))
                        .collect();
                    mastering_ui(ui, &mut s, &hdr_media);
                    ui.end_row();
                }
                }
                if cat == SeqCat::Extended {
                ui.label(tr!("拡張機能"));
                ui.vertical(|ui| {
                    // 色を変えるエフェクト（色補正・スピル除去など）を使っているクリップ（中のグループで使っているものも）があるあいだはオフにできない
                    let users = doc.editor.project.color_users(&doc.seq_id);
                    if !users.is_empty() {
                        s.color_extended = true;
                    }
                    ui.add_enabled(users.is_empty(), egui::Checkbox::new(&mut s.color_extended, tr!("色拡張 (色補正を使う)")))
                        .on_disabled_hover_text(tr!("色を変えるエフェクト (色補正など) を使っているクリップがあるのでオフにできません"));
                    // 今の状態 (オフ / オン) の説明
                    ui.label(RichText::new(labels::color_extended_hint(s.color_extended)).small().weak());
                    if !users.is_empty() {
                        ui.label(RichText::new(tf!("色を変えるエフェクト (色補正・スピル除去など) を使っているクリップが {} 個あるので、オフにできません (クリップのインスペクターで外せます)", users.len())).small().weak());
                    }
                });
                ui.end_row();
                ui.label("");
                ui.vertical(|ui| {
                    // キーフレームを使っているクリップ（中のグループで使っているものも）があるあいだはオフにできない
                    let users = doc.editor.project.keyframe_users(&doc.seq_id);
                    if !users.is_empty() {
                        s.edit_extended = true;
                    }
                    ui.add_enabled(users.is_empty(), egui::Checkbox::new(&mut s.edit_extended, tr!("編集拡張 (クリップを展開して、値にキーフレームを打つ)")))
                        .on_hover_text(lemonteavideo_i18n::tr(crate::keyframe_ui::EXTENDED_HINT))
                        .on_disabled_hover_text(tr!("キーフレームを使っているクリップがあるのでオフにできません"));
                    if !users.is_empty() {
                        ui.label(RichText::new(tf!("キーフレームを使っているクリップが {} 個あるので、オフにできません (展開した行のキーフレームの印を右クリックするか、値のグラフで外せます)", users.len())).small().weak());
                    }
                });
                ui.end_row();
                }
            });
            if cat == SeqCat::Color {
                ui.label(RichText::new(tr!("HDR (PQ / HLG) は色情報のタグを付けて書き出します。文字・画像などの合成は SDR と同じ計算です")).small().weak());
            }
            });
            ui.separator();
            ui.vertical(|ui| {
            ui.set_width(280.0);
            ui.label(RichText::new(tr!("変更")).strong().size(15.0));
            ui.separator();
            if changes.is_empty() {
                ui.label(RichText::new(tr!("まだ変えていません")).weak());
            } else {
                egui::Grid::new("seq-changes").num_columns(2).spacing([8.0, 6.0]).show(ui, |ui| {
                    for (_, k, a, b) in &changes {
                        ui.label(RichText::new(*k).weak());
                        ui.label(format!("{a}\n→ {b}"));
                        ui.end_row();
                    }
                });
            }
            ui.add_space(8.0);
            // 素材に合わせる
            let videos: Vec<(String, lemonteavideo_core::VideoInfo, lemonteavideo_core::vr::Vr)> = doc
                .editor
                .project
                .media
                .iter()
                .filter_map(|m| m.video_out().filter(|v| !v.still).map(|v| (state::media_name(&doc.editor.project, &m.id), v, m.vr_kind())))
                .collect();
            if !videos.is_empty() {
                ui.menu_button(tr!("素材に合わせる"), |ui| {
                    for (name, v, vr) in &videos {
                        let label = format!(
                            "{name}  ({} {} {} {} {})",
                            labels::resolution_label(v.width, v.height),
                            labels::fps_label(v.frame_rate),
                            lemonteavideo_core::Chroma::from_pix_fmt(&v.pix_fmt).label(),
                            lemonteavideo_core::BitDepth::from_pix_fmt(&v.pix_fmt).label(),
                            lemonteavideo_media::builder::settings_for(v).color_space.label()
                        );
                        if ui.button(label).clicked() {
                            // 素材から決まる項目 (解像度・フレームレート・色空間・色差・深度) だけを合わせる
                            s = s.with_source(&lemonteavideo_core::SequenceSettings { vr: *vr, ..lemonteavideo_media::builder::settings_for(v) });
                            adj.manual = false;
                            ui.close();
                        }
                    }
                });
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let off = large_off(&s);
                let r = ui.add_enabled(off.is_none(), lemonteavideo_ui::theme::primary_button(ui, tr!("適用")));
                if r.on_disabled_hover_text(off.map(|t| t.enable_hint()).unwrap_or_default()).clicked() {
                    apply = true;
                }
            });
            });
            });
        });
        self.seq_cat = cat;
        self.seq_vr_only = !vr_media;
        adj.refresh(from, (s.width, s.height), pref_on, pref_mode);
        if apply {
            let sid = doc.seq_id.clone();
            let adjust = adj.on.then_some(adj.mode);
            // 比率・DCP で自動で決めたものは環境設定に残さない
            if !adj.auto {
                self.prefs.layout_adjust = adj.on;
                self.prefs.layout_adjust_mode = adj.mode;
                self.prefs.save();
            }
            doc.layout_adjust = self.prefs.layout_adjust.then_some(self.prefs.layout_adjust_mode);
            // 窓で変えた項目だけを今の設定に重ねる (色の管理・グループのグレードなど窓にない項目と、開いたあとにほかの所で変えた項目は今のまま)
            let patch = lemonteavideo_core::SequenceSettingsPatch::diff(&orig, &s);
            // 何も変えていなければ何もしない (空の「元に戻す」を増やさない)。設定と名前は 1 回の「元に戻す」で戻る
            let mut cmds = Vec::new();
            if patch != Default::default() {
                cmds.push(lemonteavideo_core::command::Command::PatchTimelineSettings { timeline_id: sid.clone(), settings: patch, adjust });
            }
            // 名前 (空なら変えない)。開いてからこの窓で変えたときだけ (別の所で変えた名前を戻さない)
            let name = seq_name.trim().to_string();
            if !name.is_empty() && name != orig_name && name != doc.seq().name {
                cmds.push(lemonteavideo_core::command::Command::RenameTimeline { timeline_id: sid, name });
            }
            // 種類の分からない、同じ大きさの動画も、同じ VR の動画に（窓のチェック）
            if s.vr.is_vr() && vr_media {
                cmds.extend(vr_space::undecided(&doc.editor.project, doc.seq(), &s).into_iter().map(|media_id| lemonteavideo_core::command::Command::SetMediaVr { media_id, vr: Some(s.vr) }));
            }
            let before = doc.shared();
            match doc.apply_batch(cmds) {
                Ok(r) if r.is_empty() => {
                    *msg = Some(tr!("タイムライン設定に変更はありません").into());
                    open = false;
                }
                Ok(_) => {
                    let s = doc.seq().settings.clone();
                    *msg = Some(tf!(
                        "タイムライン設定: {} {} {} {} {}{}{}{}",
                        labels::resolution_label(s.width, s.height),
                        labels::fps_label(s.frame_rate),
                        s.chroma.label(),
                        s.bit_depth.label(),
                        s.color_space.label(),
                        if s.color_extended { tr!(" 色拡張 (32-bit float)") } else { "" },
                        if s.edit_extended { tr!(" 編集拡張") } else { "" },
                        if !lemonteavideo_core::time::drop_frame_rate(s.frame_rate) { "" } else if s.drop_frame() { " DF" } else { " NDF" }
                    ));
                    // 同期しているアニメーションも、一緒に変わった
                    let n = doc.editor.project.animations.iter().filter(|a| a.follows() == Some(doc.seq_id.as_str())).count();
                    if n > 0 && (s.width, s.height, s.frame_rate) != (orig.width, orig.height, orig.frame_rate) {
                        msg.get_or_insert_default().push_str(&tf!("。同期しているアニメーション {n} 個も合わせました"));
                    }
                    if let Some(m) = animation_ui::slowed(&before, &doc.editor.project) {
                        msg.get_or_insert_default().push_str(&format!(" / {m}"));
                    }
                    self.shown = None;
                    open = false;
                }
                Err(e) => *msg = Some(e),
            }
        }
        self.seq_settings = open.then_some(s);
        if !open {
            self.seq_settings_orig = None;
        }
        self.seq_adjust = open.then_some(adj);
        self.seq_fps_input = if open { fps_input.take() } else { None };
        self.seq_name = open.then_some(seq_name);
    }
}

impl App {
    /// 落とした、保存したアニメーション（`.ltvanim`。プロジェクトへ）と、自作のトランジション・文字の出し方（`.ltvtrans`・`.ltvtext`。エフェクトの一覧へ）を取り込む
    fn drop_animations(&mut self, files: &[PathBuf]) {
        let Some(doc) = self.doc.as_mut() else { return };
        let (own, rest): (Vec<PathBuf>, Vec<PathBuf>) = files.iter().cloned().partition(|p| own_tr::Sort::ALL.iter().any(|s| p.extension().is_some_and(|e| e.eq_ignore_ascii_case(s.extension()))));
        let mut say = Vec::new();
        if !own.is_empty() {
            say.push(fx_ui::import(&own).unwrap_or_else(|e| e));
            self.layout.pending_focus = Some(layout::Panel::Effects);
        }
        if !rest.is_empty() {
            say.push(animation_ui::import(&rest, doc.fps(), &doc.seq_id).and_then(|(c, say)| doc.apply_batch(c).map(|_| say)).unwrap_or_else(|e| e));
        }
        self.message = say.join(" / ");
    }
}

/// HTML に書き出すもの: 作画の画面を出しているときは、そのアニメーション（自作のトランジション・文字の出し方は、それだけでは動かないので除く）。ほかは今のタイムライン
fn html_target(doc: &Doc) -> lemonteavideo_render::html::HtmlTarget {
    use lemonteavideo_core::animation::AnimationKind;
    use lemonteavideo_render::html::HtmlTarget;
    let p = &doc.editor.project;
    match doc.drawing.as_ref().filter(|id| p.animation(id).is_some_and(|a| a.kind == AnimationKind::Animation)) {
        Some(id) => HtmlTarget::Animation(id.clone()),
        None => HtmlTarget::Timeline(doc.seq_id.clone()),
    }
}

/// まだ調べていない・調べられないファイルを置いたときの仮の枠: 音声の拡張子なら音声 1 本、ほかは映像と音声 1 本ずつ (5 秒)
fn ghost_unknown(p: &Path) -> state::PlaceItem {
    const AUDIO: [&str; 9] = ["wav", "mp3", "aac", "m4a", "flac", "ogg", "opus", "aif", "aiff"];
    let audio = p.extension().is_some_and(|e| AUDIO.iter().any(|a| e.eq_ignore_ascii_case(a)));
    let label = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    state::PlaceItem { label, video: (!audio) as usize, audio: 1, dur: lemonteavideo_core::Rational::integer(5) }
}

/// 別窓に出したパネルの egui のビューポート
fn float_viewport(panel: layout::Panel) -> egui::ViewportId {
    egui::ViewportId::from_hash_of(("ltv-float", panel))
}

/// 別の窓 (`views` のうち `here` 以外) で運んでいる物 (素材・エフェクト) の、窓 `here` の中での位置と、離したか。
/// Windows では押した窓がマウスをつかむ (SetCapture) ので、ポインターの動きも離したことも、運び始めた窓にしか届かない。
/// その窓の座標を画面の座標に直して、`here` の中なら渡す
fn cross_drag(ctx: &egui::Context, here: egui::ViewportId, views: &[egui::ViewportId]) -> Option<(egui::Pos2, bool)> {
    if !egui::DragAndDrop::has_any_payload(ctx) {
        return None;
    }
    let (dst, dst_ppp) = ctx.input_for(here, |i| (i.viewport().inner_rect, i.pixels_per_point));
    let dst = dst?;
    views.iter().filter(|v| **v != here).find_map(|&v| {
        let (pos, down, released, inner, ppp) = ctx.input_for(v, |i| (i.pointer.latest_pos(), i.pointer.primary_down(), i.pointer.primary_released(), i.viewport().inner_rect, i.pixels_per_point));
        if !(down || released) {
            return None;
        }
        timeline_ui::map_cross(inner?, ppp, pos?, dst, dst_ppp, v != egui::ViewportId::ROOT).map(|p| (p, released))
    })
}

/// 自己テスト: OS のマウスを画面の `a` から `b` (物理画素) へ動かしてドラッグし、離す (別窓から別窓へのドラッグの確認)。
/// 本物のマウスを動かすので、終わるまで (約 1 秒) 触らない
#[cfg(windows)]
fn os_drag(a: (i32, i32), b: (i32, i32)) {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEINPUT, SendInput};
    use windows_sys::Win32::UI::WindowsAndMessaging::SetCursorPos;
    fn button(flags: u32) {
        let i = INPUT { r#type: INPUT_MOUSE, Anonymous: INPUT_0 { mi: MOUSEINPUT { dx: 0, dy: 0, mouseData: 0, dwFlags: flags, time: 0, dwExtraInfo: 0 } } };
        // SAFETY: i は 1 個の正しい INPUT
        unsafe { SendInput(1, &i, std::mem::size_of::<INPUT>() as i32) };
    }
    let wait = |ms| std::thread::sleep(std::time::Duration::from_millis(ms));
    // その所の一番手前の窓の題名 (押す所・離す所が思った窓かを出す)
    fn top_at(p: (i32, i32)) -> String {
        use windows_sys::Win32::Foundation::POINT;
        use windows_sys::Win32::UI::WindowsAndMessaging::{GA_ROOT, GetAncestor, GetWindowTextW, WindowFromPoint};
        let mut buf = [0u16; 256];
        // SAFETY: 座標と、長さを渡した領域だけ
        let n = unsafe { GetWindowTextW(GetAncestor(WindowFromPoint(POINT { x: p.0, y: p.1 }), GA_ROOT), buf.as_mut_ptr(), buf.len() as i32) };
        String::from_utf16_lossy(&buf[..n.max(0) as usize])
    }
    std::thread::spawn(move || {
        // SAFETY: 引数は座標だけ
        unsafe { SetCursorPos(a.0, a.1) };
        wait(150);
        println!("autotest: [OS のマウス] 押す所の窓「{}」、離す所の窓「{}」", top_at(a), top_at(b));
        button(MOUSEEVENTF_LEFTDOWN);
        wait(150);
        for k in 1..=20 {
            let t = k as f32 / 20.0;
            unsafe { SetCursorPos(a.0 + ((b.0 - a.0) as f32 * t) as i32, a.1 + ((b.1 - a.1) as f32 * t) as i32) };
            wait(30);
        }
        wait(250);
        button(MOUSEEVENTF_LEFTUP);
    });
}

#[cfg(not(windows))]
fn os_drag(_a: (i32, i32), _b: (i32, i32)) {}

/// 別窓で、その窓の外へ運んで離した物
struct CrossDrop {
    /// 離した所 (画面の上の位置。物理画素)
    at: egui::Pos2,
    /// 運んでいた物を egui に戻す
    set: Arc<dyn Fn(&egui::Context) + Send + Sync>,
    /// 離したフレームが終わった (このフレームで受ける)
    ready: bool,
}

impl CrossDrop {
    /// この窓で、窓の外で離したなら、運んでいた物 (タイムラインが受ける物) を預かる。
    /// egui は離したフレームの終わりに運んでいる物を消すので、窓の終わりの前に呼ぶ
    fn grab(ctx: &egui::Context) -> Option<CrossDrop> {
        let (released, pos, inner, ppp) = ctx.input(|i| (i.pointer.primary_released(), i.pointer.latest_pos(), i.viewport().inner_rect, i.pixels_per_point));
        let (pos, inner) = (pos?, inner?);
        if !released || egui::Rect::from_min_size(egui::Pos2::ZERO, inner.size()).contains(pos) {
            return None;
        }
        let set: Arc<dyn Fn(&egui::Context) + Send + Sync> = if let Some(p) = egui::DragAndDrop::payload::<media_ui::MediaDrag>(ctx) {
            Arc::new(move |c| egui::DragAndDrop::set_payload(c, (*p).clone()))
        } else if let Some(p) = egui::DragAndDrop::payload::<fx_ui::FxDrag>(ctx) {
            let p = *p;
            Arc::new(move |c| egui::DragAndDrop::set_payload(c, p))
        } else {
            return None;
        };
        Some(CrossDrop { at: (inner.min + pos.to_vec2()) * ppp, set, ready: false })
    }
}

/// 画面の上の位置 `at` (物理画素。窓ごとに表示スケールが違うことがある) が窓 `here` の上なら、その窓の座標での位置。
/// メインの窓は、別窓 (メインの窓の上に出る) に隠れている所を除く
fn cross_landing(ctx: &egui::Context, here: egui::ViewportId, views: &[egui::ViewportId], at: egui::Pos2) -> Option<egui::Pos2> {
    let rect = |v| ctx.input_for(v, |i| i.viewport().inner_rect.map(|r| r * i.pixels_per_point));
    let r = rect(here)?;
    if !r.contains(at) {
        return None;
    }
    if here == egui::ViewportId::ROOT && views.iter().any(|&v| v != here && rect(v).is_some_and(|f| f.contains(at))) {
        return None;
    }
    Some(((at - r.min) / ctx.input_for(here, |i| i.pixels_per_point)).to_pos2())
}

/// このプロセスの見えている OS の窓の題名 (自己テストで別窓が本当に OS の窓になったかを確かめる)
#[cfg(windows)]
fn os_window_titles() -> Vec<String> {
    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::UI::WindowsAndMessaging::{EnumWindows, GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible};
    unsafe extern "system" fn each(h: HWND, l: LPARAM) -> windows_sys::core::BOOL {
        // SAFETY: l は下の EnumWindows に渡した Vec へのポインター (呼び出しの間だけ使う)
        let v = unsafe { &mut *(l as *mut Vec<String>) };
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(h, &mut pid) };
        if pid == std::process::id() && unsafe { IsWindowVisible(h) } != 0 {
            let mut buf = [0u16; 256];
            let n = unsafe { GetWindowTextW(h, buf.as_mut_ptr(), buf.len() as i32) };
            if n > 0 {
                v.push(String::from_utf16_lossy(&buf[..n as usize]));
            }
        }
        1
    }
    let mut v: Vec<String> = Vec::new();
    unsafe { EnumWindows(Some(each), &mut v as *mut Vec<String> as LPARAM) };
    v
}

#[cfg(not(windows))]
fn os_window_titles() -> Vec<String> {
    Vec::new()
}

/// ドックのタブ (パネル) を描く
struct PanelViewer<'a> {
    app: &'a mut App,
    msg: &'a mut Option<String>,
    make_multicam: &'a mut Option<Vec<String>>,
    mc_separate: bool,
}

impl egui_dock::TabViewer for PanelViewer<'_> {
    type Tab = layout::Panel;

    fn id(&mut self, tab: &mut Self::Tab) -> egui::Id {
        egui::Id::unique(("ltv-panel", *tab))
    }

    fn title(&mut self, tab: &mut Self::Tab) -> egui::WidgetText {
        let t = if *tab == layout::Panel::Transcript && self.app.transcript.busy() { tr!("文字起こし (実行中)") } else { tab.title() };
        RichText::new(t).strong().into()
    }

    fn ui(&mut self, ui: &mut egui::Ui, tab: &mut Self::Tab) {
        self.app.panel_ui(ui, *tab, self.msg, self.make_multicam, self.mc_separate);
    }

    fn is_closeable(&self, _tab: &Self::Tab) -> bool {
        false
    }

    fn scroll_bars(&self, _tab: &Self::Tab) -> [bool; 2] {
        [false, false]
    }

    /// タブの右クリック: 「別窓に出す」だけ (egui_dock が続けて足す「タブの帯を隠す」は、タブの帯をこちらで決めるので出さない)
    fn context_menu(&mut self, ui: &mut egui::Ui, tab: &mut Self::Tab, path: egui_dock::NodePath) {
        if path.surface.is_main() && ui.button(tr!("別窓に出す")).clicked() {
            self.app.eject = Some(*tab);
            ui.close();
        }
        hide_rest_of_menu(ui);
    }
}

/// メニューのこの後に足されるボタンを見えなく・押せなくし、場所もほとんどとらないようにする
fn hide_rest_of_menu(ui: &mut egui::Ui) {
    ui.set_invisible();
    let sp = ui.spacing_mut();
    sp.item_spacing = egui::Vec2::ZERO;
    sp.button_padding = egui::Vec2::ZERO;
    sp.interact_size = egui::Vec2::ZERO;
    ui.style_mut().override_font_id = Some(egui::FontId::proportional(1.0));
}

impl eframe::App for App {
    /// 画面の中の状態 (スクロールなど) は覚えない。ウィンドウの位置・大きさだけ覚える (`remember_window`)
    fn persist_egui_memory(&self) -> bool {
        false
    }

    /// 最小化しているときの窓の大きさを覚えない
    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        lemonteavideo_ui::save_window(storage);
    }

    /// macOS の Cmd+Q・Dock の「終了」・ログアウトは、閉じてよいかを聞かずにここへ来る。保存していない編集を、自動保存に書いてから終わる
    #[cfg(not(windows))]
    fn on_exit(&mut self) {
        if self.autotest.is_none() && !self.allow_close && self.closing.is_none() {
            self.autosaver.arm_session_end(self.doc.as_ref());
            session_end::write_now();
            // 動いている作業を中止して、書き出しの途中のファイルが片付くのを待つ
            self.stop_jobs();
            let t = Instant::now();
            while self.export.busy() && t.elapsed() < lemonteavideo_ui::close_guard::WAIT {
                self.export.poll();
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        }
    }

    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw: &mut egui::RawInput) {
        // ホイールの入力そのものは、このあと lemonteavideo_ui::scroll のプラグインが、どの窓でも同じように整える
        self.wheel.set_fine(self.prefs.fine_wheel);
        // 自己テストの入力の台本
        if let Some(at) = self.autotest.as_mut() {
            if let Some(t0) = at.script_t0 {
                // 人が動かしたマウス・キーは捨てる (台本で押している間に混ざると、別の所へドラッグしたことになる)
                raw.events.retain(|e| {
                    use egui::Event::*;
                    !matches!(e, PointerMoved(_) | MouseMoved(_) | PointerButton { .. } | PointerGone | MouseWheel { .. } | Key { .. } | Text(_) | ModifiersChanged(_))
                });
                let el = t0.elapsed().as_secs_f64();
                while at.script.front().is_some_and(|s| s.0 <= el) {
                    let (_, evs, mods) = at.script.pop_front().unwrap();
                    if mods != at.mods {
                        raw.events.push(egui::Event::ModifiersChanged(mods));
                        at.mods = mods;
                    }
                    raw.events.extend(evs);
                }
            }
            // OS からのファイルのドラッグ・ドロップ (`--autotest-file-drop`)
            if let Some((paths, drop)) = at.file_inject.take() {
                if drop {
                    raw.hovered_files.clear();
                    raw.dropped_files = paths.iter().map(|p| Arc::new(AutotestFile(p.clone())) as egui::DroppedFileHandle).collect();
                } else {
                    raw.hovered_files = paths.iter().map(|p| egui::HoveredFile { path: Some(p.clone()), ..Default::default() }).collect();
                    at.file_inject = Some((paths, false));
                }
            }
        }
    }

    /// `ui` の前に毎回呼ばれる。窓を最小化している間は `ui` が呼ばれず、これだけが呼ばれるので、
    /// 画面を描かなくても続けること (閉じる確認・自動保存・AI の操作・文字起こしの続き・書き出しの終わり) はここで進める
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.guard_close(ctx);
        let front = ctx.input(|i| i.viewport().focused).unwrap_or(false);
        if front && !std::mem::replace(&mut self.front, front) && self.autotest.is_none() {
            self.follow_shared();
        }
        self.front = front;
        self.poll_ai(ctx);
        lemonteavideo_ui::playing(self.doc.as_ref().is_some_and(|d| d.playing));
        // 素材の映像の処理（向き・クロップなど）は、サムネイルなどを読み始める前に登録する（開いてすぐの 1 つ目が、処理なしの絵で残らないように）
        if let Some(d) = self.doc.as_ref() {
            lemonteavideo_media::source_fx::sync_project(&d.editor.project);
        }
        self.autosave_tick();
        if let Some(d) = self.doc.as_mut() {
            self.transcript.poll(d);
        }
        plugin_ui::poll_windows(ctx, self.doc.as_mut());
        self.export.poll();
        if ctx.input(|i| i.viewport().minimized == Some(true)) {
            ctx.request_repaint_after(std::time::Duration::from_secs(1));
        }
    }

    fn ui(&mut self, root: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = &root.ctx().clone();
        edit_widgets::begin(self.doc.as_ref());
        self.surface_retry.tick(ctx, frame);
        #[cfg(not(ltv_legacy))]
        if let Some(rs) = self.gpu_recover.tick(ctx, frame) {
            // 前の装置に置いたプレビューの絵は、もうない。同じ重さでまた止まらないよう、合成は CPU にする
            self.wgpu = Some(rs);
            self.gpu = None;
            self.gpu_switched = true;
            self.monitor_gpu = None;
            self.monitor_gpu_img = None;
            self.shown = None;
        }
        let now = Instant::now();
        if let Some(l) = self.last_frame {
            self.ui_fps = average_fps(self.ui_fps, now.duration_since(l).as_secs_f64());
        }
        self.last_frame = Some(now);
        // 別窓で離した物は、離したフレームの次の 1 フレームだけ受け付ける
        match &mut self.cross_drop {
            Some(d) if d.ready => self.cross_drop = None,
            Some(d) => d.ready = true,
            None => {}
        }
        self.experience_dialog(ctx);
        if self.launcher {
            let dropped = |ext: &str| ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).find(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case(ext))));
            if let Some(p) = dropped("ltvproj") {
                self.open(&p);
            } else if let Some(p) = dropped("ltvsong") {
                self.to_audio(ctx, Some(&p));
            }
            if self.autosaves.is_none() {
                // 自己テストでは探さない (環境変数 LTV_AUTOSAVE_TEST_DIR があればそこだけ見る)
                let test_dir = std::env::var_os("LTV_AUTOSAVE_TEST_DIR").map(PathBuf::from);
                match (self.autotest.is_some(), test_dir) {
                    (true, Some(d)) => self.autosaves = Some(autosave::list(&[d])),
                    (true, None) => self.autosaves = Some(Vec::new()),
                    (false, _) => {
                        let recent = &self.prefs.recent;
                        let rx = self.autosave_find.get_or_insert_with(|| {
                            let (tx, rx) = std::sync::mpsc::channel();
                            let (recent, ctx) = (recent.clone(), ctx.clone());
                            std::thread::spawn(move || {
                                let _ = tx.send(autosave::list(&autosave::search_dirs(&recent)));
                                ctx.request_repaint();
                            });
                            rx
                        });
                        match rx.try_recv() {
                            Ok(v) => {
                                self.autosaves = Some(v);
                                self.autosave_find = None;
                            }
                            // 探すスレッドが止まった: ないものとして進む
                            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                                self.autosaves = Some(Vec::new());
                                self.autosave_find = None;
                            }
                            Err(std::sync::mpsc::TryRecvError::Empty) => {}
                        }
                    }
                }
            }
            let autosaves = self.autosaves.clone().unwrap_or_default();
            let update = self.update_status(ctx);
            match launcher::show(root, &self.prefs.recent, &autosaves, &self.message, update.as_ref()) {
                launcher::Action::Restore(i) => {
                    if let Some(e) = autosaves.get(i) {
                        self.restore(e);
                    }
                }
                launcher::Action::Discard(i) => self.discard_ask = autosaves.get(i).cloned(),
                launcher::Action::Audio => self.to_audio(ctx, None),
                launcher::Action::Record => self.to_audio(ctx, Some(Path::new("--record"))),
                launcher::Action::Fast => match launch_sibling("lemonteavideo-fast", None) {
                    Ok(()) => {
                        self.allow_close = true;
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                    Err(e) => self.message = e,
                },
                launcher::Action::Convert => match launch_sibling("lemonteavideo-convert", None) {
                    Ok(()) => {
                        self.allow_close = true;
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                    Err(e) => self.message = e,
                },
                launcher::Action::Queue => match export_queue::launch() {
                    Ok(()) => {
                        self.allow_close = true;
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                    Err(e) => self.message = e,
                },
                launcher::Action::Edit => {
                    self.release_audio();
                    self.set_doc(self.new_doc());
                    self.launcher = false;
                    self.apply_prefs();
                }
                launcher::Action::OpenDialog => {
                    if let Some(p) = self.open_dialog().pick_file() {
                        self.open(&p);
                    }
                }
                launcher::Action::Open(p) => self.open(&p),
                launcher::Action::Credits => self.show_credits = true,
                launcher::Action::None => {}
            }
            lemonteavideo_ui::credits::window(ctx, &mut self.show_credits);
            self.autosave_dialogs(ctx);
            // 読み込まなかったときの案内から開く
            self.midi_keys(ctx);
            self.prefs_window(ctx);
            if let Some(at) = self.autotest.as_mut() {
                at.frames += 1;
                if at.frames == 20 {
                    let (out, done) = (at.out.clone(), at.done.clone());
                    ctx.request_screenshot(move |img| {
                        save_png(&out, &img);
                        done.store(true, std::sync::atomic::Ordering::Release);
                    });
                }
                if at.done.load(std::sync::atomic::Ordering::Acquire) {
                    self.allow_close = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                ctx.request_repaint();
            }
            return;
        }
        if self.autotest.is_some() {
            self.run_autotest(ctx);
        }
        // ドロップ: プロジェクトなら開く、素材なら読み込む（タイムラインの上に落としたら、その位置に置く）。
        // ファイルをドラッグしている間はポインターの位置がウィンドウに届かないので、OS から取る
        // 別窓の上でドラッグしている・落としたファイルも受ける (別窓が前のフレームで預けた物)。
        // 位置はタイムラインのある窓 (別窓に出していればその窓) の座標で取る (メインの窓の座標のままだと、別窓のタイムラインで大きくずれる)
        let mut hovered: Vec<PathBuf> = ctx.input(|i| i.raw.hovered_files.iter().filter_map(|f| f.path.clone()).collect());
        hovered.extend(self.float_files.0.iter().cloned());
        let mut dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).filter(|p| !p.as_os_str().is_empty()).collect());
        dropped.append(&mut self.float_files.1);
        let tl_view = if self.layout.floats.iter().any(|f| f.panel == layout::Panel::Timeline) { float_viewport(layout::Panel::Timeline) } else { egui::ViewportId::ROOT };
        let file_pos = if !hovered.is_empty() || !dropped.is_empty() {
            self.autotest.as_ref().and_then(|a| a.file_pos).or_else(|| os_pointer_pos(ctx, tl_view))
        } else {
            None
        };
        // ドラッグ中は素材パネルからのドラッグと同じく、置くクリップの長さの枠を出す（プロジェクトのファイルは落とすと開くので出さない）
        let is_proj = |p: &PathBuf| p.extension().is_some_and(|e| ["ltvproj", "ltvanim", "ltvtrans", "ltvtext"].iter().any(|x| e.eq_ignore_ascii_case(x)));
        self.timeline.file_hover = file_pos.filter(|_| !hovered.is_empty() && !hovered.iter().any(is_proj));
        if self.timeline.file_hover.is_some() {
            self.timeline.file_ghost = Some(self.file_ghost(&hovered, ctx));
            ctx.request_repaint_after(std::time::Duration::from_millis(30));
        } else {
            self.timeline.file_ghost = None;
            self.ghost_probe = None;
        }
        if !dropped.is_empty() {
            if let Some(p) = dropped.iter().find(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("ltvproj"))) {
                self.replace_doc(Replace::Open(p.clone()));
            } else if dropped.iter().all(is_proj) {
                self.drop_animations(&dropped);
            } else {
                let target = file_pos.and_then(|p| self.timeline.geom.as_ref().and_then(|g| g.drop_at(p)));
                match target {
                    Some((at, row)) if self.doc.is_some() => self.request_import(dropped, ImportThen::PlaceAt { at, row }),
                    _ => self.request_import(dropped, ImportThen::Add),
                }
            }
        }
        // 素材パネルを別窓に出しているとき、メインの窓を押したら素材パネルの操作ではない
        if self.media.active && self.layout.floats.iter().any(|f| f.panel == layout::Panel::Project) && ctx.input(|i| i.pointer.any_pressed()) {
            self.media.active = false;
        }
        self.poll_building(ctx);
        self.take_vr_marks();
        // プロジェクトが変わったら（素材・プロキシの登録が変わりうる）、ファイルの有無を確かめ直す
        let pk = self.doc.as_ref().map(|d| Arc::as_ptr(&d.arc) as usize).unwrap_or(0);
        if pk != self.last_project {
            self.last_project = pk;
            file_check::invalidate();
        }
        if let Some(doc) = self.doc.as_mut() {
            if let Some((id, clip)) = doc.open_animation.take() {
                self.draw.open(doc, &id, clip.as_deref());
            }
            self.draw.tick(ctx, doc);
        }
        self.midi_keys(ctx);
        self.keyboard(ctx);
        if let Some(m) = self.draw.take_message() {
            self.message = m;
        }
        if self.draw.take_changed(ctx) && self.autotest.is_none() {
            self.prefs.save();
        }
        // シーケンスを切り替えたら（タブ・素材パネル・クリップから）、マルチカメラ画面の表示を合わせる
        if let Some(id) = self.doc.as_ref().map(|d| d.seq_id.clone()) {
            if id != self.last_seq {
                if !self.last_seq.is_empty() {
                    self.update_multicam_open();
                    self.shown = None;
                }
                self.last_seq = id;
            }
        }
        if let Some(d) = self.doc.as_mut() {
            d.tick();
            if d.stab.busy() {
                // 手ブレの解析の終わりを取り込むため
                ctx.request_repaint_after(std::time::Duration::from_millis(300));
            }
            let t = d.title();
            if t != self.title {
                ctx.send_viewport_cmd(egui::ViewportCommand::Title(format!("{t} - {}", lemonteavideo_ui::APP_TITLE)));
                self.title = t;
            }
        }
        let mut msg: Option<String> = None;

        egui::Panel::top("menu").show(root, |ui| self.menu(ui));
        let update = self.update_status(ctx);
        egui::Panel::bottom("status").show(root, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(&self.message).small());
                if let Some(m) = &self.export.last_message {
                    ui.separator();
                    ui.label(RichText::new(m).small());
                }
                let ai = self.ai_clients() > 0;
                if ai || update.is_some() {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        // 新しい版の確かめの結果 (右端。つながらなければ何も出さない)
                        if let Some(s) = &update {
                            update_check::show(ui, s, egui::TextStyle::Small.resolve(ui.style()).size);
                        }
                        if ai {
                            if update.is_some() {
                                ui.separator();
                            }
                            ui.label(RichText::new(tr!("MCP が接続中")).small().color(Pal::of(ui).info()))
                                .on_hover_text(tr!("AI (MCP) がこの画面で開いているプロジェクトを操作できる状態です。AI の編集も Ctrl+Z で取り消せます\n環境設定の「MCP からの操作を受け付ける」をオフにすると切断します"));
                        }
                    });
                }
            });
        });
        let Some(_) = self.doc.as_ref() else {
            egui::CentralPanel::default().show(root, |ui| {
                ui.label(tr!("ファイル > 開く でプロジェクトを開いてください"));
            });
            // 開けなかったときの案内 (新しい版のプロジェクト) と自動保存の確認は、プロジェクトがなくても出す
            self.autosave_dialogs(ctx);
            self.restoring_dialog(ctx);
            self.prefs_window(ctx);
            self.plugins.window(ctx);
            if let Some(e) = self.plugins.save_error() {
                self.message = e;
            }
            lemonteavideo_ui::credits::window(ctx, &mut self.show_credits);
            shortcuts::window(ctx, &mut self.show_shortcuts);
            self.export.open = false;
            return;
        };
        let mut make_multicam: Option<Vec<String>> = None;
        // パネルはドックに並べる (タブのドラッグで移動・境目のドラッグで大きさ。ロック中は移動できない)
        self.layout.apply_focus();
        let mut dock = std::mem::replace(&mut self.layout.dock, egui_dock::DockState::new(Vec::new()));
        let locked = self.layout.locked;
        let mc_separate = self.layout.contains(layout::Panel::Multicam);
        // タイムラインだけの区画はタブの帯を出さず、名前の行を掴んで動かす
        layout::Layout::update_tab_bars(&mut dock);
        self.timeline_head_defer = dock.find_main_surface_tab(&layout::Panel::Timeline).and_then(|(n, _)| dock.main_surface().leaf(n).ok()).is_some_and(|l| l.tab_bar_hidden);
        let mut body_margin = egui::Margin::ZERO;
        let mut sep_w = 0.0;
        let mut min_w = 0.0;
        egui::CentralPanel::default().frame(egui::Frame::NONE).show(root, |ui| {
            let mut style = egui_dock::Style::from_egui(ui.style());
            body_margin = style.tab.tab_body.inner_margin;
            // 境目のドラッグで区画を細くできる限界 (既定の 175 ではメーターが中身の幅まで細くならない)
            style.separator.extra = 40.0;
            sep_w = style.separator.width;
            min_w = style.separator.extra;
            // 隠したタブの帯の代わりに掴む所: 区画の上から名前の行の下まで (中身は下にずらさない)
            style.tab.tab_body.hidden_tab_bar_drag_height = Some(body_margin.top as f32 + self.timeline_head_h);
            // タブの帯を出し直す三角は出さない (タブの帯はこちらで決める)
            style.buttons.show_tab_bar_size = 0.0;
            style.buttons.show_tab_bar_hover_expand = 0.0;
            let mut viewer = PanelViewer { app: self, msg: &mut msg, make_multicam: &mut make_multicam, mc_separate };
            egui_dock::DockArea::new(&mut dock)
                .id(egui::Id::unique("ltv-dock"))
                .style(style)
                .show_close_buttons(false)
                .show_leaf_close_all_buttons(false)
                .show_leaf_collapse_buttons(false)
                .hidable_tab_bars(true)
                .draggable_tabs(!locked)
                .tab_context_menus(!locked)
                .show_inside(ui, &mut viewer);
            // タイムラインの名前の行 (ドックの掴む所より後に描くので、クリックは名前に、ドラッグはドックに届く)
            if let Some((row, clip)) = self.timeline_head.take() {
                let mut head = ui.new_child(egui::UiBuilder::new().max_rect(row).layout(egui::Layout::left_to_right(egui::Align::Center)));
                head.set_clip_rect(clip.intersect(row));
                // 名前のない所の右クリック (ドラッグは下のドックに通す)
                let bg = head.interact(row, egui::Id::unique("ltv-timeline-head"), egui::Sense::click());
                if !locked {
                    bg.context_menu(|ui| {
                        if ui.button(tr!("別窓に出す")).clicked() {
                            self.eject = Some(layout::Panel::Timeline);
                            ui.close();
                        }
                    });
                }
                self.seq_tabs(&mut head);
                self.timeline_head_h = head.min_rect().height().max(18.0);
            }
        });
        self.timeline_head_defer = false;
        self.layout.dock = dock;
        // タブを外へドラッグした・「別窓に出す」を選んだパネルは OS の別窓にする
        // 位置: タブを離した・右クリックした所 (メインの窓の中の座標 + 窓の左上の画面の座標)
        let at = ctx.input(|i| Some(i.viewport().inner_rect?.min + i.pointer.interact_pos().or(i.pointer.latest_pos())?.to_vec2()));
        // 自己テスト `--layout-eject パネル名...`: 開いて 30 フレーム目に、タブの右クリックの「別窓に出す」と同じ処理
        // (egui_dock の detach_tab) でパネルを切り離し、上と同じ経路で OS の別窓にする
        if let Some(at) = self.autotest.as_ref() {
            self.layout_frames += 1;
            if self.layout_frames == 30 {
                let _ = at;
                for name in std::env::args().skip_while(|a| a != "--layout-eject").skip(1).take_while(|a| !a.starts_with("--")) {
                    if let Some(path) = layout::Panel::from_name(&name).and_then(|p| self.layout.dock.find_tab(&p)) {
                        let r = self.layout.dock.leaf(egui_dock::NodePath { surface: path.surface, node: path.node }).map(|l| l.rect).unwrap_or(egui::Rect::ZERO);
                        self.layout.dock.detach_tab(path, r);
                        println!("autotest: [別窓] {name} を切り離した (egui_dock の窓 {} 個)", self.layout.dock.iter_surfaces().filter(|s| matches!(s, egui_dock::Surface::Window(..))).count());
                    }
                }
            }
        }
        self.layout.windows_to_floats(at);
        if let Some(p) = self.eject.take() {
            self.layout.float_at(p, at);
        }
        // 音量メーターの幅を中身に合わせる (タイムラインの横などに左右に並べたとき)
        if self.meter_px > 0.0 && self.layout.keep_width(layout::Panel::Meter, self.meter_px + (body_margin.left + body_margin.right) as f32, sep_w, min_w) {
            ctx.request_repaint();
            self.meter_fixes += 1;
        }
        // 自己テスト: メーターの幅を合わせ直した回数 (揺れていれば毎フレーム増える)
        if self.autotest.is_some() && self.layout_frames == 60 {
            println!("autotest: [メーター] 60 フレームで幅を合わせた回数 {}", self.meter_fixes);
        }
        self.show_floats(ctx, &mut msg, &mut make_multicam);
        // 音量メーターが隠れていても、再生の音量と「ピークを抑える」は効かせる
        if let (Some(d), None) = (&self.doc, &self.autotest) {
            self.meter.apply_hidden(d, self.prefs.monitor_volume_db, ctx.cumulative_frame_nr());
        }
        self.fonts.end_frame();
        if let Some(ids) = make_multicam {
            self.start_multicam(ids);
        }
        if self.autotest.is_none() {
            self.layout.dialogs = dialog_win::places();
            self.layout.save_if_changed(ctx);
        }

        let mut need = Vec::new();
        if let Some(doc) = self.doc.as_mut() {
            // 書き出し中のタイムラインは編集できない (次のフレームの編集から)。断ったら下の欄に知らせる
            doc.export_lock = self.export.exporting_timeline(doc.id).map(|t| used_sequences(&doc.editor.project, &t)).unwrap_or_default();
            // `--show-bp-audio-ask`: 開いたら、音声ファイルを優先するかの確認を出す (表示の確認用。答えても何も変えない)
            static BP_ASK_SHOWN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
            if !BP_ASK_SHOWN.swap(true, std::sync::atomic::Ordering::Relaxed) && std::env::args().any(|a| a == "--show-bp-audio-ask") {
                doc.bp_audio_ask = Some(state::BpAudioAsk { timeline_id: String::new(), from: 48000, rate: 44100, format: "24-bit / 44100 Hz / 2ch".into(), clip_ids: Vec::new(), names: vec![tr!("見本の曲.flac").into()], others: 3, off: vec![String::new()] });
            }
            crate::bitperfect_ui::audio_ask_dialog(ctx, doc);
            if let Some(m) = doc.lock_notice.take() {
                self.message = m;
            }
            self.export.use_gpu = self.prefs.gpu_compose && !self.cpu_compose;
            self.export.export_dir = self.prefs.export_dir.clone();
            // 開いた時: 環境設定で選んだ画面 (通常・動画サイト向け) を出す
            if self.export.open && !self.export_was_open {
                self.export.set_site_mode(self.prefs.export_site_first);
            }
            self.export.show(ctx, doc);
            self.export_was_open = self.export.open;
            if let Some(d) = self.export.remember.take() {
                // 保存先を変えて書き出したフォルダを記憶する (空ならビデオフォルダに戻したので記憶を消す)
                self.prefs.export_dir = d;
                self.prefs.save();
            }
            self.package.show(ctx, &mut self.message);
            (self.html.use_gpu, self.html.export_dir) = (self.export.use_gpu, self.export.export_dir.clone());
            if let Some(m) = doc.open_html.take().and_then(|t| self.html.open(doc, t)) {
                self.message = m;
            }
            self.html.show(ctx, doc, &mut self.message);
            self.relink.show(ctx, doc, &mut self.message);
            if self.autotest.is_none() {
                self.songs.show(ctx, doc, &mut self.relink, &mut self.message);
            }
            // 読み込みや確認の画面が出ている間・読み込んだ動画の大きさを調べている間（インターレースの解除などで変わる）は、待つ
            let busy = !doc.imported.is_empty() || self.source.waiting() || self.pending_match.is_some() || self.pending_import.is_some() || self.converting.is_some() || self.restoring.is_some() || self.import_ask.is_some() || self.relink.converting();
            need = self.films.step(ctx, doc, busy, &mut self.message);
            self.chapters.show(ctx, doc, &mut self.message);
            self.markers.show(ctx, doc, &mut self.message);
            self.silence.show(ctx, doc, &mut self.message);
            self.proxies.show(ctx, doc, &mut self.message);
            if doc.show_seq_settings {
                doc.show_seq_settings = false;
                self.seq_settings = Some(doc.seq().settings.clone());
            }
            if let Some(n) = doc.last_notice.take() {
                msg = Some(n);
            }
        }
        if !need.is_empty() {
            self.run_import(need, ImportThen::Add);
        }
        self.prefs_window(ctx);
        // 自己テスト (`--autotest-ltv`) から頼まれた読み込み: タイムラインに落としたときと同じく、時刻 0 から並べる
        let asked = plugin_ui::AUTOTEST_IMPORT.lock().unwrap().take();
        if let Some(files) = asked {
            self.run_import(files, ImportThen::PlaceAt { at: 0.0, row: state::DropRow::Any });
        }
        self.import_ask_dialog(ctx);
        self.converting_dialog(ctx);
        self.restoring_dialog(ctx);
        self.proxy_notice_dialog(ctx);
        self.match_confirm_dialog(ctx);
        if let Some(d) = self.doc.as_mut() {
            if self.vr_cut.as_mut().is_some_and(|c| c.ui(ctx, d, &mut self.message)) {
                self.vr_cut = None;
            }
            if self.vr_cameras.as_mut().is_some_and(|c| c.ui(ctx, d, &mut self.message)) {
                self.vr_cameras = None;
            }
        }
        self.source_dialog(ctx);
        self.auto_proxy_step();
        // プラグイン: 起動のあと一度だけ変わったファイルを探す（自己テストでは探さない）
        self.plugins.prepare = Some(lemonteavideo_render::init_threads);
        if self.autotest.is_none() && edition::PLUGINS {
            self.plugins.start_once();
        }
        self.plugins.window(ctx);
        if let Some(e) = self.plugins.save_error() {
            self.message = e;
        }
        lemonteavideo_ui::credits::window(ctx, &mut self.show_credits);
        if self.multicam.open_adjust {
            self.multicam.open_adjust = false;
            self.mc_adjust.open = true;
        }
        if let Some(doc) = self.doc.as_mut() {
            self.mc_adjust.show(ctx, doc, &self.waves, &mut msg);
        }
        self.seq_settings_window(ctx, &mut msg);
        // 値の欄のドラッグ・入力が終わったら、次の操作は別の Undo にする (同じクリップの違う値・オン / オフが 1 つにまとまらないように)
        let reset = self.doc.as_mut().and_then(edit_widgets::finish);
        let released = dialog_win::take_released();
        if released || ctx.input(|i| i.pointer.any_released() || i.key_pressed(egui::Key::Enter) || i.key_pressed(egui::Key::Tab)) {
            if let Some(d) = self.doc.as_mut() {
                d.editor.end_merge();
            }
        }
        self.last_cursor = ctx.output(|o| o.cursor_icon);
        self.close_dialog(ctx);
        self.replace_dialog(ctx);
        self.autosave_dialogs(ctx);
        shortcuts::window(ctx, &mut self.show_shortcuts);
        if let Some(m) = msg {
            self.message = m;
        }
        if let Some(name) = reset {
            self.message = tf!("「{name}」を標準に戻しました (元に戻す: Ctrl+Z)");
        }
        // 再描画: 再生中は毎フレーム。進み具合を出す処理の間は時々。
        // それ以外は描き直さない（プレビューの合成・タイル・波形・サムネイルなどは、出来たときに別スレッドから描き直しを頼む）。
        // 頼み忘れがあっても止まったままにならないよう、1 秒ごとには描き直す
        if self.doc.as_ref().is_some_and(|d| d.playing) {
            ctx.request_repaint();
        } else if self.export.busy() || self.building.is_some() || self.transcript.busy() || self.doc.as_ref().is_some_and(|d| d.loud.busy()) {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        } else {
            ctx.request_repaint_after(std::time::Duration::from_secs(1));
        }
    }
}

/// タイムライン設定の「マスタリングの情報」(PQ の書き出しに付ける。`SequenceSettings::hdr_mastering`。A87)。
/// 決めていなければ自動 (最大は HDR のピーク)。値を変えると決めた値になる。`hdr_media` は情報が書かれた素材
fn mastering_ui(ui: &mut egui::Ui, s: &mut lemonteavideo_core::SequenceSettings, hdr_media: &[(String, lemonteavideo_core::HdrMastering)]) {
    use lemonteavideo_core::{HdrMastering, MasteringPrimaries};
    let mut m = s.mastering();
    let before = m;
    ui.vertical(|ui| {
        ui.horizontal(|ui| {
            ui.label(tr!("色域"));
            egui::ComboBox::from_id_salt("mastering primaries").selected_text(m.primaries.label()).show_ui(ui, |ui| {
                for p in MasteringPrimaries::ALL {
                    ui.selectable_value(&mut m.primaries, p, p.label());
                }
            });
            ui.label(tr!("最大"));
            ui.add(crate::edit_widgets::value(&mut m.max_nits, 100.0..=10000.0).speed(10.0).suffix(" nits"));
            ui.label(tr!("最小"));
            ui.add(crate::edit_widgets::value(&mut m.min_nits, 0.0..=10.0).speed(0.0005).max_decimals(4).suffix(" nits"));
        });
        ui.horizontal(|ui| {
            ui.label("MaxCLL").on_hover_text(tr!("一番明るい画素の明るさ (0 は不明)"));
            ui.add(crate::edit_widgets::value(&mut m.max_cll, 0..=10000).suffix(" nits"));
            ui.label("MaxFALL").on_hover_text(tr!("フレームの平均の明るさの最大 (0 は不明)"));
            ui.add(crate::edit_widgets::value(&mut m.max_fall, 0..=10000).suffix(" nits"));
            if !hdr_media.is_empty() {
                ui.menu_button(tr!("素材から"), |ui| {
                    for (name, h) in hdr_media {
                        let cl = if h.max_cll > 0 || h.max_fall > 0 { tf!("、MaxCLL {} / MaxFALL {}", h.max_cll, h.max_fall) } else { String::new() };
                        if ui.button(tf!("{name}  ({}、最大 {:.0} nits{cl})", h.primaries.label(), h.max_nits)).clicked() {
                            m = *h;
                            ui.close();
                        }
                    }
                });
            }
            if s.hdr_mastering.is_some() && ui.button(tr!("自動に戻す")).on_hover_text(tr!("Display P3、最大は HDR のピーク、MaxCLL / MaxFALL は不明")).clicked() {
                s.hdr_mastering = None;
                // 下の「変えたら固定の値にする」に当たらないように、元の値に戻しておく (次のフレームから自動の値が出る)
                m = before;
            }
        });
        let note = if s.hdr_mastering.is_none() { tf!("自動 (最大は HDR のピーク {:.0} nits)。MaxCLL / MaxFALL の 0 は「不明」として書きます", s.color_hdr_peak) } else { tr!("MaxCLL / MaxFALL の 0 は「不明」として書きます").to_string() };
        ui.label(RichText::new(note).small().weak());
    });
    if m != before {
        s.hdr_mastering = Some(HdrMastering { min_nits: m.min_nits.min(m.max_nits), ..m });
    }
}

/// タイムライン設定の画面の分類
#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum SeqCat {
    #[default]
    Video,
    Audio,
    Color,
    Extended,
}

impl SeqCat {
    const ALL: [SeqCat; 4] = [SeqCat::Video, SeqCat::Audio, SeqCat::Color, SeqCat::Extended];
    fn label(self) -> &'static str {
        match self {
            SeqCat::Video => tr!("映像"),
            SeqCat::Audio => tr!("音声"),
            SeqCat::Color => tr!("色"),
            SeqCat::Extended => tr!("拡張機能"),
        }
    }
}

/// タイムライン設定の画面で変えた項目 (分類, 項目, 前, 後)。右の「変更」と分類の印に使う
fn seq_changes(a: &lemonteavideo_core::SequenceSettings, b: &lemonteavideo_core::SequenceSettings, p: &lemonteavideo_core::Project) -> Vec<(SeqCat, &'static str, String, String)> {
    let onoff = |v: bool| if v { tr!("オン") } else { tr!("オフ") }.to_string();
    let tc = |s: &lemonteavideo_core::SequenceSettings| if s.drop_frame() { tr!("ドロップフレーム") } else { tr!("ノンドロップ") }.to_string();
    let mut v = Vec::new();
    let mut add = |c: SeqCat, k: &'static str, x: String, y: String| {
        if x != y {
            v.push((c, k, x, y));
        }
    };
    add(SeqCat::Video, tr!("解像度"), labels::resolution_detail(a.width, a.height), labels::resolution_detail(b.width, b.height));
    add(SeqCat::Video, tr!("フレームレート"), labels::fps_label(a.frame_rate), labels::fps_label(b.frame_rate));
    add(SeqCat::Video, tr!("タイムコード"), tc(a), tc(b));
    add(SeqCat::Video, "VR", a.vr.label().to_string(), b.vr.label().to_string());
    add(SeqCat::Video, tr!("瞳孔間距離"), format!("{} mm", a.vr_ipd), format!("{} mm", b.vr_ipd));
    add(SeqCat::Audio, tr!("サンプリングレート"), format!("{} Hz", a.sample_rate), format!("{} Hz", b.sample_rate));
    add(SeqCat::Audio, tr!("音声の内部処理"), a.audio_processing.label().to_string(), b.audio_processing.label().to_string());
    let file = |s: &lemonteavideo_core::SequenceSettings| s.audio_priority.as_deref().map(|m| state::media_name(p, m)).unwrap_or_else(|| tr!("自動").into());
    add(SeqCat::Audio, tr!("優先する音声ファイル"), file(a), file(b));
    add(SeqCat::Audio, tr!("チャンネル"), a.audio_layout.label().to_string(), b.audio_layout.label().to_string());
    add(SeqCat::Color, tr!("色差"), a.chroma.label().to_string(), b.chroma.label().to_string());
    add(SeqCat::Color, tr!("ビット深度"), a.bit_depth.label().to_string(), b.bit_depth.label().to_string());
    add(SeqCat::Color, tr!("色空間"), a.color_space.label().to_string(), b.color_space.label().to_string());
    if a.hdr_mastering != b.hdr_mastering {
        add(SeqCat::Color, tr!("マスタリングの情報"), tr!("前の値").into(), tr!("変更あり").into());
    }
    add(SeqCat::Extended, tr!("色拡張"), onoff(a.color_extended), onoff(b.color_extended));
    add(SeqCat::Extended, tr!("編集拡張"), onoff(a.edit_extended), onoff(b.edit_extended));
    v
}

/// 別のプロジェクトに替えたとき、前のプロジェクトの裏の作業の結果・画面が混ざらないか
#[cfg(test)]
mod stats_tests {
    use super::*;

    /// 欄の幅は、いつも 4 桁。1000 Hz のモニターの FPS もそのまま出る
    #[test]
    fn four_digits_fit() {
        assert_eq!([0.0, 9.6, 60.0, 144.2, 999.4, 1000.0, 9999.0, 12345.0, -1.0].map(fixed4), ["   0", "  10", "  60", " 144", " 999", "1000", "9999", "9999", "   0"]);
    }

    /// 間隔が揺れても、平均は実際のリフレッシュレート
    #[test]
    fn fps_is_not_inflated_by_jitter() {
        for hz in [60.0, 144.0, 1000.0] {
            let mut fps = 0.0;
            for i in 0..400 {
                fps = average_fps(fps, (1.0 + if i % 2 == 0 { 0.4 } else { -0.4 }) / hz);
            }
            assert!((fps / hz - 1.0).abs() < 0.05, "{hz} Hz: {fps:.1}");
            // 止めている間 (描き直さない間) を挟んでも変わらない
            assert_eq!(average_fps(fps, 5.0), fps);
        }
    }
}

#[cfg(test)]
mod project_switch_tests {
    use super::*;
    use lemonteavideo_core::{ClipSource, Rational};

    /// 動画 1 つを先頭に置いたプロジェクト。素材・クリップ・タイムラインの ID はどれも同じになる
    fn doc(name: &str) -> (Doc, String) {
        let info = state::roll_tests::info(20);
        let mut d = Doc::new_empty();
        let ids = d.import_probed(vec![(PathBuf::from(format!("C:/ltv_test/{name}.mp4")), info)], state::MatchChoice::Keep).unwrap();
        d.place_at(ClipSource::Media { media_id: ids[0].clone(), stream_index: None }, Rational::ZERO, None).unwrap();
        d.sync();
        d.editor.dirty = false;
        (d, ids[0].clone())
    }

    fn show_proxies(app: &mut App) {
        let ctx = egui::Context::default();
        let out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let App { proxies, doc, message, .. } = &mut *app;
            proxies.show(ui.ctx(), doc.as_mut().unwrap(), message);
        });
        out.drop_without_applying_deltas();
    }

    #[test]
    fn results_of_the_previous_project_are_dropped() {
        let ((a, id), (b, id_b)) = (doc("a"), doc("b"));
        assert_eq!((&id, &a.seq_id), (&id_b, &b.seq_id), "試験の前提: 別のプロジェクトでも ID が同じ");
        let made = PathBuf::from("C:/ltv_test/Proxies/a_Proxy.mkv");
        // 替えなければ、できたものが入る
        let mut app = App::default();
        app.set_doc(a);
        let (done, _) = app.proxies.test_job(app.doc.as_ref().unwrap(), &id, made.clone());
        done();
        let done = app.transcript.test_job(app.doc.as_ref().unwrap(), &id);
        done();
        show_proxies(&mut app);
        app.transcript.poll(app.doc.as_mut().unwrap());
        let p = &app.doc.as_ref().unwrap().editor.project;
        assert_eq!((p.media[0].proxy.as_ref().map(|x| x.path.clone()), p.transcripts.len()), (Some(made.to_string_lossy().into_owned()), 1));

        // 途中で替えると、中止して、入れない
        let mut app = App::default();
        app.set_doc(doc("a").0);
        let (proxy_done, cancelled) = app.proxies.test_job(app.doc.as_ref().unwrap(), &id, made);
        let tr_done = app.transcript.test_job(app.doc.as_ref().unwrap(), &id);
        app.auto_proxy.push((id.clone(), false));
        app.source.queue_check(&[id.clone()]);
        app.seq_settings = Some(app.doc.as_ref().unwrap().seq().settings.clone());
        app.media.select(Some(id.clone()));
        app.timeline.kf.expanded.insert(id.clone());
        let plan_cancel: Arc<std::sync::atomic::AtomicBool> = Default::default();
        app.building = Some(Building { result: Default::default(), started: Instant::now(), files: Vec::new(), progress: Default::default(), cancel: plan_cancel.clone() });
        app.set_doc(b);
        assert!(cancelled.load(std::sync::atomic::Ordering::Relaxed) && plan_cancel.load(std::sync::atomic::Ordering::Relaxed), "中止していない");
        assert!(app.building.is_none() && app.auto_proxy.is_empty() && !app.source.is_waiting(&id) && app.seq_settings.is_none() && app.timeline.kf.expanded.is_empty());
        // 片付くまでは新しく始めない
        assert!(app.proxies.busy() && app.proxies.start(app.doc.as_ref().unwrap(), None).contains("前のプロジェクト"));
        assert_eq!(app.transcript.overlay_text(app.doc.as_ref().unwrap(), 1.0), "", "前のプロジェクトの途中の字幕が出た");
        proxy_done();
        tr_done();
        show_proxies(&mut app);
        app.transcript.poll(app.doc.as_mut().unwrap());
        assert!(!app.proxies.busy() && !app.transcript.working(), "片付いていない");
        let d = app.doc.as_ref().unwrap();
        assert!(d.editor.project.media[0].proxy.is_none(), "前のプロジェクトのプロキシが入った");
        assert!(d.editor.project.transcripts.is_empty(), "前のプロジェクトの文字起こしが入った");
        assert!(!d.editor.dirty);
    }

    /// 保存済みでも、中止になる作業があれば確かめてから替える
    #[test]
    fn asks_before_stopping_jobs() {
        let mut app = App::default();
        let (a, id) = doc("a");
        app.set_doc(a);
        let first = app.doc.as_ref().unwrap().id;
        let (_done, cancelled) = app.proxies.test_job(app.doc.as_ref().unwrap(), &id, PathBuf::from("x"));
        app.replace_doc(Replace::New);
        assert!(matches!(app.confirm_replace, Some(Replace::New)) && app.doc.as_ref().unwrap().id == first);
        assert!(!cancelled.load(std::sync::atomic::Ordering::Relaxed), "確かめる前に中止した");
        // 作業も変更もなければそのまま替える
        let mut app = App::default();
        app.set_doc(doc("a").0);
        app.replace_doc(Replace::New);
        assert!(app.confirm_replace.is_none() && app.doc.as_ref().unwrap().editor.project.media.is_empty());
    }

    /// 確認の画面の文とボタンの名前（描いた文字を集める）
    fn dialog_texts(app: &mut App) -> Vec<String> {
        fn collect(s: &egui::Shape, out: &mut Vec<String>) {
            match s {
                egui::Shape::Text(t) => out.push(t.galley.text().to_string()),
                egui::Shape::Vec(v) => v.iter().for_each(|s| collect(s, out)),
                _ => {}
            }
        }
        let ctx = egui::Context::default();
        let mut texts = Vec::new();
        // 窓は大きさを測るフレームの次から描かれる
        for _ in 0..3 {
            let out = ctx.run_ui(egui::RawInput::default(), |ui| app.replace_dialog(ui.ctx()));
            texts.clear();
            out.shapes.iter().for_each(|s| collect(&s.shape, &mut texts));
            out.drop_without_applying_deltas();
        }
        texts
    }

    /// 確認の画面: 中止になる作業と保存していない変更のうち、あるものだけを知らせ、それに合うボタンを出す
    #[test]
    fn dialog_names_what_stops() {
        let mut app = App::default();
        let (a, id) = doc("a");
        app.set_doc(a);
        let (_done, _) = app.proxies.test_job(app.doc.as_ref().unwrap(), &id, PathBuf::from("x"));
        let has = |t: &[String], w: &str| t.iter().any(|x| x.contains(w));
        app.confirm_replace = Some(Replace::New);
        let t = dialog_texts(&mut app);
        assert!(has(&t, "プロキシを作成中です。新規作成すると中止されます。") && has(&t, "中止して新規作成") && has(&t, "キャンセル"), "{t:?}");
        assert!(!has(&t, "保存"), "{t:?}");
        app.doc.as_mut().unwrap().editor.dirty = true;
        app.confirm_replace = Some(Replace::Open(PathBuf::from("C:/ltv_test/b.ltvproj")));
        let t = dialog_texts(&mut app);
        assert!(has(&t, "プロキシを作成中です。開くと中止されます。") && has(&t, "保存していない変更があります。") && has(&t, "保存して開く") && has(&t, "保存せずに開く"), "{t:?}");
        assert!(!has(&t, "中止して開く"), "{t:?}");
    }

    /// 版の番号は別のプロジェクトと重ならない (同じ番号だと、プレビュー・波形などの覚えが前のプロジェクトのまま出る)
    #[test]
    fn revisions_differ_between_projects() {
        let ((mut a, _), (mut b, _)) = (doc("a"), doc("b"));
        let mut seen = std::collections::HashSet::new();
        for d in [&mut a, &mut b] {
            for _ in 0..4 {
                assert!(seen.insert(d.revision()), "同じ番号になった");
                d.apply(lemonteavideo_core::command::Command::CreateTimeline { name: "x".into(), settings: None }).unwrap();
                d.sync();
            }
        }
    }
}
