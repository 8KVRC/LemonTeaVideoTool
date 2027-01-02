//! MCP のツール定義と、操作する相手 (プロジェクトファイル / 起動中の動画編集の画面) への振り分け。

use anyhow::{Context, Result, anyhow, bail};
use lemonteavideo_core::command::Editor;
use lemonteavideo_core::{MulticamAudioMode, Project, Rational, SequenceKind, io};
use lemonteavideo_mcp::link::{self, Client, Kind};
use lemonteavideo_mcp::ops;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// 編集コマンドの説明（edit ツールの説明文に入れる）
const COMMAND_REFERENCE: &str = r##"編集コマンドの配列を順に適用します。1 回の呼び出しが 1 つの操作になり、取り消し (undo、画面では Ctrl+Z) 1 回で戻せます。1 つでも失敗したら、何も変わりません。
各コマンドは {"op": "<名前>", ...} の形式です。時刻は秒の数値・"h:mm:ss.fff"・"601/60" のいずれでも可。

タイムライン編集:
- switch_angle_at {timeline_id, track_id, at, angle_id}  マルチカメラ切り替え: 時刻 at で分割し、そこから次のカットまでを angle_id にする
- set_clip_angle {timeline_id, clip_id, angle_id}
- split_clip {timeline_id, clip_id, at}
- delete_clip {timeline_id, clip_id}
- ripple_delete {timeline_id, clip_ids: [..]}  クリップを削除して、空いた時間を詰める (削除した範囲より後ろのクリップとマーカーを前へ。ロックしていないトラックすべてを同じだけ動かすので映像と音声はずれない。ほかのトラックのクリップがその時間にかかっていれば、かからない分だけ詰める)。リンクした音声なども消すなら clip_ids に入れる
- close_gap {timeline_id, track_id, at}  トラックの時刻 at の隙間 (前のクリップの終わりから次のクリップの頭まで) を、ripple_delete と同じ動かし方で詰める。少しも詰められなければ失敗
- cut_ranges {timeline_id, ranges: [[頭, 終わり], ..]}  時間の範囲をまとめて切り取って詰める (無音の区間をまとめて切るなど)。ロックしていないトラックだけ、範囲の境でクリップを分割して中を消し、後ろのクリップとマーカーを前へ動かす。範囲の中のマーカーは範囲の頭へ。重なる範囲はまとめる
- move_clip {timeline_id, clip_id, start}
- move_clips {timeline_id, clip_ids: [...], marker_ids: [...] (省略可), offset}  複数のクリップ (とマーカー) を同じ時間だけまとめて動かす (offset は負でもよい。一緒に動くクリップ同士の切れ目とトランジションは保たれる)
- paste_clips {timeline_id, at, clips: [{kind: "video"|"audio", track (同じ種類のトラックの中の番号。0 = V1 / A1), clip (クリップの JSON。start は at からのずれ)}]}  クリップを貼り付ける (別のタイムラインからのコピーなど)。重なるときは種類ごとにまとめて上のトラックへずらす (足りないトラックは作る)。ID とリンクは新しくなる (貼り付けたものどうしのリンクは保つ)。マルチカメラの中には貼り付けない。created: 貼り付けたクリップ
- swap_clips {timeline_id, clip_a, clip_b, linked? (既定 true)}  同じ種類の 2 つのクリップの位置を入れ替える (別のトラックならトラックだけを入れ替えて時刻はそのまま、同じトラックなら 2 つの外側の範囲を保って並びを入れ替える)。ほかのクリップと重なるならエラー。linked ならリンクしたクリップも動かす (同じトラックなら同じだけずらし、別のトラックなら相手のリンクしたクリップとトラックを入れ替える。それが重なるときは動かさない)
- add_clip {timeline_id, track_id, source, start, source_in, duration, link?}
    source = {"type":"media","media_id":"m1","stream_index"?: 3} | {"type":"timeline","timeline_id":"s5","angle_id":"a6","audio_mode":"mixed"}
    stream_index: 映像・音声が何本もあるファイルで使うストリーム (ファイルの中の番号。project_summary の「映像トラック」「音声ストリーム」の #番号)。映像トラックのクリップは映像トラック、音声トラックのクリップは音声ストリーム。省略は既定 (素材の映像トラック / 最初の音声)。画面と同じに置くなら project_summary の「画面で置くときのクリップ」の番号ごとに 1 つずつ置き、同じ link を付ける
    source_in は素材の中の開始時刻。クリップが使う素材の範囲は source_in から duration × speed
- set_clip_reverse {timeline_id, clip_ids: [..], reverse: true|false}  逆再生 (映像トラックの素材のクリップだけ。素材の範囲 [source_in, source_in + duration × speed) を後ろから前へ映す。音は逆にしない。キーフレームの time は前向きの素材の時刻のまま)
- set_clip_gain {timeline_id, clip_id, gain_db}
- insert_freeze_frame {timeline_id, clip_id, at, duration, placement: "insert"|"above"}  映像のクリップの時刻 at のフレームを止めた静止画のクリップ (freeze) を duration の長さで作る。insert はすべてのトラックを at で切って後ろ (マーカーも) をずらし空いた所に、above はすぐ上の映像トラック (ふさがっていれば足す) に重ねる。created: 静止画のクリップ (above で足したトラックはその後ろ)
- set_clip_speed {timeline_id, clip_ids: [..], speed ("2"・"1/2"・"3/2" など。1/10〜10), change_pitch? (既定 false = 音程を保つ), ripple? (既定 false), keep_duration? (既定 false), linked? (既定 true)}  クリップの速度。素材の範囲はそのままでタイムライン上の長さが変わる (フレームに丸める)。リンクした映像と音声は clip_ids に両方入れる (リンク (get_timeline の「リンク」) は自動では辿らない)。頭がずれていても (J カットなど)、映像の頭は動かさずに音声を映像と合う位置に置くので、ずれない。長くなって後ろのクリップに重なるとき、ripple なら同じトラックの後ろをずらし (短くなれば詰める。linked なら、後ろのリンクした映像と音声はほかのトラックでも一緒に)、そうでなければ後ろのクリップの手前までで切る。keep_duration なら長さを変えず速度だけ
- set_clip_duration {timeline_id, clip_ids: [..], duration, relative? (既定 false), follow?: "ripple"|"stay"|"roll", linked? (既定 true), fit_speed? (既定 false)}  クリップの長さを値で決める (いくつでもまとめて同じ長さに。頭と速度はそのままで終わりを動かす。フレームに丸める)。fit_speed: true なら、素材の範囲はそのままで、速度 (1/10〜10) を変えて長さを合わせる (リンクした音声も同じ速度に。文字・静止画は終わりを動かす。follow の roll は使えず、省略は ripple)。relative なら duration を今の長さに足す (負なら短く)。follow = 後ろのクリップ: ripple は同じトラックの後ろを長さの差だけずらす・詰める (リンクした映像と音声は一緒に)、stay は動かさない (短くすると隙間、長くすると次のクリップの手前まで)、roll は境目だけを動かす (接している隣を削る・伸ばす。中身がタイムラインの同じ時刻のままで音声とずれない)。省略はマルチカメラのカットだけなら roll、ほかは ripple。素材の終わりなどで足りないクリップは、できる所まで (エラーにしない。get_timeline で確かめる)。映像のクリップを入れれば、リンクした音声と終わりのそろった音声も変わる (linked: false なら clip_ids のものだけ)。カットをまたぐ長い音声は変えない
- set_clip_loudness {timeline_id, clip_id, target: {integrated_lufs: -14} | null}  音声トラックのクリップのラウドネスを揃える (クリップの音を測って目標との差を掛ける。プレビューと書き出しの両方。ピークはクリップごとには抑えず、settings.loudness で全体をまとめて抑える)
- set_clip_mute {timeline_id, clip_ids: [..], muted: true|false}  音声のミュート (音量の設定は残る)
- set_clip_disabled {timeline_id, clip_ids: [..], disabled: true|false}  クリップを無効にする / 有効に戻す (置いたまま映像も音声も出さない。プレビュー・書き出しとも)
- set_clip_channel_map {timeline_id, clip_ids: [..], channel_map: "auto"|"direct"}  音声のチャンネルの割り当て (auto = 標準の変換、direct = 番号どおり)
- set_clip_pan {timeline_id, clip_ids: [..], pan: {x, y?, center?} | null}  音声トラックの素材のクリップのパン (定位)。素材を 1 本 (モノラル) にまとめてから置く (channel_map は使わない)。null で外して今まで通り (左右・前後のキーフレームも外れる)。x = 左右 (-100 左〜0 中央〜100 右)、y = 前後 (100 前 (既定)〜0 部屋の中心〜-100 後ろ。後ろのスピーカーのある audio_layout (quad・5.0・5.1・6.1・7.1) だけで使う)、center = C を使う (既定 true。false で前の中央も L・R で作る)。近い 2 つのスピーカーに等パワーで振り分け、中心に近いほど全部に広げる。LFE には送らない。ステレオの中央は左右とも -3 dB。モノラルのタイムライン・ビットパーフェクトでは効かない
- add_track {timeline_id, kind: "video"|"audio", name}
- remove_track {timeline_id, track_id}  トラックを削除 (上のクリップも消える。このトラックを使うマットは解除)
- create_timeline {name}
- create_multicam_timeline {name, multicam_id, audio_mode: "mixed"|"follow_video"|"none"}
- trim_clip {timeline_id, clip_id, start?, source_in?, duration?}  開始位置・ソースの開始位置・長さを変更
- trim_clips {timeline_id, trims: [{clip_id, start?, source_in?, duration?}, ..]}  複数のクリップをまとめてトリム (すべて変えてから重なりを確かめる。隣り合うクリップの境目を動かすときに: 片方を伸ばし、もう片方を同じだけ削る)
- set_clip_transform {timeline_id, clip_id, transform: {x, y, scale, rotation_deg, opacity, aspect_x?, aspect_y?} | null}  x,y は画面中央からのピクセル、scale 1 は素材の解像度どおり (素材の 1 画素 = タイムラインの 1 画素)。aspect_x・aspect_y は表示比率 (横・縦の倍率。scale に掛ける。0〜100、省略は 1。横だけ・縦だけ伸び縮みさせる。文字は比率の形で文字そのものを描くのでにじまない。0 で見えない)。1 つだけ変えるなら set_clip_values (例 [["aspect_y", 0.2]])。文字のクリップの scale は style の size・outline_width に繰り入れて 1 にする (文字の大きさは set_clip_text の size で)
- set_clip_transition {timeline_id, clip_id, edge: "in"|"out", audio: false|true, transition: {kind, duration} | null}
    自作のトランジションは kind: {"animation": "an1"} (作り方は animation_guide)
    映像 kind: cross_dissolve / dip_to_black / dip_to_white / wipe_right / wipe_left / wipe_down / wipe_up / push_left / push_right / glass_shatter (ガラスが割れる。2 秒くらいが見やすい)、飾りのあるもの (2 秒くらいが見やすい) shooting_star (流れ星) / cat (猫) / hearts (ハート) / paw_prints (肉球) / sakura (桜吹雪) / glitter (きらめき) / bubbles (シャボン玉) / fireworks (花火) / ribbons (リボン) / snow_crystals (雪の結晶) / music_notes (音符) / rainbow (にじ) / penlights (ペンライト) / kaleidoscope (万華鏡) / magic_circle (魔法陣) / watercolor (水彩) / lemon (レモン) / orange (オレンジ) / apple (りんご) / grapes (ぶどう) / pineapple (パイナップル) / peach (桃) / cherries (さくらんぼ) / carrot (にんじん)、前の映像が形になるもの (2 秒くらいが見やすい) page_turn (ページめくり) / curtain (カーテン) / zipper (ファスナー) / puzzle (パズル)、音声 kind: constant_power / constant_gain。
    頭(in)は直前のクリップと隣接していれば切れ目を中心に切り替え、なければフェードイン。out はフェードアウト (後ろにクリップが接している所の out は、次のクリップの in として付く)。長さはクリップ (切れ目では前後の短い方) まで
- 文字: add_clip の source に {"type":"text","text":"本文","style":{size, color:"#FFFFFF", outline_color, outline_width, align, v_center: "line"|"ink", x, y, font, shadow: {color:"#000000", blur, opacity, distance, angle}, brightness, vertical, parts, underline}} (brightness は HDR のタイムラインでの文字の白の明るさ nits。省略は 203) (v_center は縦の中心: line = 行の高さの真ん中 (既定) / ink = 描かれた字の上端〜下端の真ん中。数字・大文字だけを真ん中に置くとき) (font はフォントのフォルダのファイル名か絶対パス。.ttc の 2 つ目以降の書体は "YuGothM.ttc#1" のように #番号。空なら既定)
    parts = 文字の要素 (一部の字だけの色): [{color: "#RRGGBB", find: "github" か ["/", "."] (その文字のあるところすべて) | ranges: [[始まり, 終わりの次], ..] (字の番号。0 から。改行も 1 文字), gradient?: {color: 終わりの色, angle?: 度 (0 = 左 → 右、90 = 上 → 下), repeat?: くり返しの回数, speed?: 流れる速さ} (color からの 2 色のグラデーション。行ごとに要素の端から端まで。下線もこの色なら下線の端から端まで。repeat が 0 より大きければ (50 まで)、文字全体の端から端までに color → 終わりの色 → color をなめらかにその回数くり返し、speed (1 秒に何回分。±20 まで。負なら逆向き) で angle の向きへ流れ続ける。例 repeat 1、speed 0.25 で 4 秒で一回り), underline?: true (下線もこの色にする)}, ..]。離れた字も 1 つの要素にまとめられ、色には要素ごとにキーフレームを打てる (set_clip_keyframes の param "part{id}.color"。グラデーションは "part{id}.end_color"・"part{id}.angle" も。id は省くと 1 から付く)。重なる字は後ろの要素のもの
    underline = 下線 {width, gap} (px。width = 太さ、gap = 字の下の基準の線から線の上の端まで。マイナスで字に重なる)。色は上の字と同じか、underline: true の要素の色
- set_clip_text {timeline_id, clip_id, text?, style?}  style は書式全体の置き換え (省いた項目は既定の値に戻る。フォント・位置・縁取り・シャドウも)。一部だけ変えるなら patch_clip_text
- patch_clip_text {timeline_id, clip_id, text?, style?: {変える項目だけ}}  (MCP からの操作だけの書き方) 今の書式 (get_timeline の「書式」) に style の項目を重ねる。null の項目は既定に戻す (例 {"shadow": null} でシャドウを外す)。parts は配列全体の置き換えで、書かなければ残る (text を変えると、変わった所に合わせて範囲がずれる)
- 画像: 素材として登録した PNG / JPEG を add_clip (長さは自由)
- アニメーション (線と塗りのベクターの絵を、データだけで作って動かす。キャラクター・図解・タイトル・自作のトランジションなど): 書き方と見本は animation_guide で見てから、create_animation / set_animation / duplicate_animation / remove_animation / set_symbol / remove_symbol / set_layer / remove_layer / set_cel / remove_cel / edit_items / set_clip_animation。絵は view_animation で見て直せる。置くのは add_clip の source に {"type":"animation","animation_id":"an1"}
- set_html_settings {settings: {limit_fps?: false (false = 見る人の画面の更新に合わせてなめらかに、true = 設定の FPS に制限), repeat?: true|false|null (終わりまで来たらくり返すか。null はアニメーションならくり返し、タイムラインなら止まる), paper?: アニメーションの紙の色 "#ffffff" (null は透明), around?: 絵のまわりの色 (null は透明), empty?: タイムラインの何も置いていない所の色 "#000000" (透過のある素材の後ろにも見える。null は透明), image_cap?: 画像の長い辺の上限 (省略・null はタイムライン設定かアニメーションの解像度まで、0 は元のまま), images?: {素材の ID: {format?: "auto"|"avif"|"webp_lossless"|"jxl"|"jxl_lossless", cap?: 上限}}, video?: "av1"|"vp9" (vp9 は AV1 を GPU で作れない古い PC 向け。"vp8": true を付けると、video にかかわらず、CPU だけの古い PC 向けの VP8。透過のまま重ねる動画は、VP8 を選べば VP8、ほかは VP9 になる), video_cap?: 動画の長い辺の上限 (省略・null はタイムライン設定の解像度まで、0 はソースに合わせる), videos?: {素材の ID: 上限}, opus_kbps?: 128|192, sound?: "opus" (すべて Opus)|"lossless" (ロスレスの素材だけロスレスのまま。24 ビット整数までは FLAC、32 ビット以上は WavPack), sounds?: {素材の ID: "opus"|"lossless"} (タイムライン全体に掛ける音の加工があるときは 1 本に混ぜるので、ID の代わりに "mix")} | null}  HTML への書き出し (画面の「HTML に書き出す」と export_html) の設定をプロジェクトに残す。丸ごと置き換え (省いた項目ははじめの値。null ではじめの設定に戻す)
トラック:
- set_track {timeline_id, track_id, name?, muted?, gain_db?}
- set_track_lock {timeline_id, track_id, locked: true|false}  トラックのロック。ロックしたトラックのクリップは移動・削除・トリム・分割・入れ替えできず、クリップも足せない (失敗する)。ripple_delete・close_gap でも動かさない (たとえば BGM のトラックをロックして映像だけ詰める)
- set_track_matte {timeline_id, track_id, matte: {track_id, mode: "alpha"|"alpha_inverted"|"luma"|"luma_inverted"|"luma_on_black"|"luma_premultiplied"} | null}  luma_premultiplied = 透過を掛けた色で書き出した映像 (export_video の alpha: matte-on-black の本体など) を、アルファマットの明るさで切り抜く。半透明の縁の色はそのまま使う。luma_on_black = 黒い背景で録画した映像 (OBS の録画など) を、アルファマットの明るさで切り抜く。半透明の縁が暗くならないように、黒と混ざる前の色に戻す
- patch_timeline_settings {timeline_id, settings: {変える項目だけ}, adjust?: fill|fit|width|frame}  タイムラインの設定の、書いた項目だけを変える (書かなかった項目は今のまま。こちらを使う)。項目の名前と今の値は get_timeline の「設定」(JSON):
    width, height, frame_rate ("60"・"30000/1001")、sample_rate、color_space: bt709|bt601|bt2020|bt2020_pq|bt2020_hlg、chroma: yuv420|yuv422|yuv444、bit_depth: "8"|"10"、
    vr: flat|180_lr|180|360|360_tb|360_lr (タイムラインの絵が VR の映像か、その種類。VR の映像は全体に貼り、文字・画像・普通の動画は空間に浮かぶ平らな画面になる。書き出しに、VR の動画と見分けるためのメタデータも付ける)、vr_ipd: 瞳孔間距離 (mm。0〜500、既定 64。立体の VR で、平らな絵とトランジションの飾りに付ける左右の目の視差)、
    color_extended、edit_extended、non_drop_frame、loudness: {target_lufs: -14 | null, peak_db: -1 | null}、audio_processing: bit_perfect|float32|float64、audio_priority、audio_layout: mono|stereo|2.1|3.0|quad|5.0|5.1|6.1|7.1、
    color_working: timeline|aces_cct、color_output、color_hdr_peak、hdr_mastering ({primaries: display_p3|bt2020, max_nits, min_nits, max_cll, max_fall}。PQ の書き出しに付けるマスタリングの情報。null で自動 = 最大は color_hdr_peak)、color_groups (グループのグレード。配列全体の置き換え。クリップの color.group が指しているグループは消せない)、audio_plugins (タイムライン全体の音声のエフェクト。set_timeline_plugins と同じ)。
    adjust を付けると解像度が変わったときに配置を合わせる (このタイムラインのクリップの拡大・位置、文字の大きさ・位置を倍率で直す。縦横比が変わるときの倍率は fill = 画面を埋める (幅と高さの比の大きい方)、fit = 画面に収める (小さい方)、width = 幅の比、frame = 16:9 の枠 (16:9 (縦長は 9:16) の素材が画面を埋める大きさの比。比率だけ変えるなら 1 倍)。縦横比が変わらないときはどれでも解像度の比。このタイムラインを使うグループのクリップは拡大を逆に直す)。
    loudness は書き出しの音量の仕上げ (全体を測って target_lufs に合わせ、peak_db を超えないようリミッター。プレビューはリミッターだけ)。peak_db は set_clip_loudness で最初のクリップに設定したとき -1 になり、最後の 1 つを外すとなしになる。
    bit_depth は素材の読み込みと書き出しの深さ ("10" なら 10 ビット以上の素材を 10 ビットのまま読み、yuv420p10le などで書き出す)。color_extended (色拡張) は映像の内部処理を 32-bit float (RGBA32F) にして色を変えるエフェクト (色補正 set_clip_color、クロマキーのスピル除去) を使えるようにする。それを使っているクリップがあるあいだは false にできない。edit_extended (編集拡張) はクリップの値にキーフレームを打てるようにする (set_clip_keyframes)。キーフレームを使っているクリップがあるあいだは false にできない。
    audio_processing: 音声の内部処理 (bit_perfect は可逆の素材をそのまま書き出す)。audio_priority: bit_perfect で優先する音声ファイルの素材の ID (null で自動)。変えると、その音声ファイルのクリップを有効にし、一緒に使えないほかの音声のクリップ (同じ時間に鳴る・形式が違う) を無効にする。sample_rate も音声ファイルに合わせる。audio_layout: ミックス・書き出しのチャンネルの並び
- set_timeline_settings {timeline_id, settings: {...全部}, adjust?}  設定全体の置き換え (省いた項目は既定の値に戻る: グループのグレード・音声の処理・チャンネル・ラウドネスなども)。使うなら get_timeline の「設定」をそのまま直して送る。普通は patch_timeline_settings
- set_clip_color {timeline_id, clip_id, color: {exposure, contrast, saturation, temperature, tint, wheels?, curves?, lut?, pivot?, contrast_luma?, kelvin?, kelvin_tint?, printer?, offset?, log?, hue_curves?, qualifier?, windows?, mix?, off?, nodes?, input?, grain?, group?} | null}  映像のクリップの色補正。color_extended が true のタイムラインだけ。exposure は段 (-4〜4)、ほかは -100〜100 (saturation -100 で白黒、temperature + で暖かく、tint + でマゼンタ)。color は全体の置き換え (省いた値は 0・なし。GUI で付けたノード・クオリファイア・ウィンドウ・グループなども消える)。今の値は get_timeline の「色補正」(JSON)。一部だけ変えるなら patch_clip_color。null で外す。この color がノード 1 で、nodes が 2 番目以降のノード (それぞれ同じ形。mode: serial|parallel|layer)。項目の意味・範囲は docs/PROJECT_FORMAT.md の color。グループのグレードの中身・作業の色空間 (color_working: timeline|aces_cct)・出力の変換 (color_output) は patch_timeline_settings の settings で (group はクリップが使うグループの id)。
    掛ける順は 基本補正 → wheels → curves → lut。wheels = {lift, gamma, gain} (色相環。それぞれ {cb, cr, luma}、-100〜100。cb + で青 / - で黄、cr + で赤 / - でシアン、luma は明るさ。lift = 暗部、gamma = 中間、gain = 明部)。
    curves = {luma, red, green, blue} (トーンカーブ。それぞれ [[入力, 出力], ..] の点 (0〜1、入力の小さい順に 2〜16 個)。単調な 3 次補間。luma は R・G・B 全体に先に掛ける。省略・[] は直線)。
    lut = {path: ".cube のパス", strength: 0〜100} (3D LUT。強さで元の色と混ぜる。新しく指定したファイルは読めるか確かめる。保存で相対パスを覚え、協力者に渡す ZIP・フォルダの LUTs/ にも入る)
    curve_keys = [curves と同じ形, ..]・lut_keys = [".cube のパス" か "" (LUT なし), ..] (トーンカーブ・LUT のファイルのキーフレームの形。set_clip_keyframes の param "curves" / "lut_file" の値がこの番号)
- patch_clip_color {timeline_id, clip_id, color: {変える項目だけ}}  (MCP からの操作だけの書き方) 今の色補正に color の項目を重ねる (オブジェクトの中も項目ごと。配列 (nodes・curves の点など) は置き換え。null の項目は消す)。例 {"exposure": 0.5}
- set_clip_chroma_key {timeline_id, clip_id, key: {color: "#00B140", tolerance, softness?, spill?} | null}  映像のクリップのクロマキー (指定の色を透明にして下のトラックと重ねる)。色拡張がオフでも使える。color はキーの色 (緑 #00B140・青 #0047BB・任意)、tolerance = 許容の幅、softness = 境界のぼかし、spill = スピル除去 (すべて 0〜100)。tolerance は省けない。softness・spill は省くと 0 (GUI で付けたときの値は tolerance 30・softness 10・spill 0)。spill は色を変えるので color_extended が true のときだけ付けられる。null で外す
- set_clip_keyframes {timeline_id, clip_id, param, keyframes: [{time, value, interp?, handles?}, ..]}  編集拡張 (edit_extended が true のタイムラインだけ)。値 param のキーフレームの列を置き換える ([] で外す。外すと最初の値が固定の値として残る)。
    param: fx{id}.{値の名前} (映像のエフェクトの数の値。例 "fx1.radius"・"fx2.progress"。色の値は 0xRRGGBBAA の数) / x / y (位置、画面中央からのピクセル) / scale (1 = 素材の解像度どおり) / rotation (度) / opacity (0〜1) / vr_yaw・vr_pitch・vr_roll (VR の切り出しの向きと傾き。度) / vr_fov (画角。度) / aspect_x・aspect_y (表示比率の横・縦の倍率。1 = そのまま、0〜100) / volume (dB) / exposure・contrast・saturation・temperature・tint・lift_cb・lift_cr・lift_luma・gamma_cb・gamma_cr・gamma_luma・gain_cb・gain_cr・gain_luma (-100〜100)・lut_strength (0〜100) (色補正。color_extended も true のとき) / curves・lut_file (形の値: トーンカーブの形・LUT のファイル。value は色補正の curve_keys / lut_keys の番号 (0 から)、-1 はその時刻の形 (キーフレームがなければ固定の curves / lut) を写した新しい形。区間は前後の形・LUT を割合で混ぜる (bezier の dy は割合 0〜1 の差)。打ったあとに番号はキーフレームの順に振り直し、使わない形は消える。形を変えるには get_timeline で番号を見て set_clip_color / patch_clip_color の curve_keys / lut_keys を書き換える。[] で外すと頭の形が固定の値に残る) / text_size・outline_width・shadow_blur・shadow_distance (px)・line_height (倍率)・shadow_opacity (0〜100)・shadow_angle (度)・text_color・part{id}.color・part{id}.end_color (文字の要素の色・グラデーションの終わりの色。向きは part{id}.angle (度))・outline_color・shadow_color (色。value は "#RRGGBB" / "#RRGGBBAA" の文字か 0xRRGGBBAA の数。区間は変わり方の割合で色を混ぜ、bezier の dy は割合 0〜1 の差) (文字のクリップだけ。シャドウの値を打つとシャドウが付く) / key_color (クロマキーの色。value は text_color と同じく "#RRGGBB" か 0xRRGGBBFF の数。区間は割合で色を混ぜる)・key_tolerance・key_softness・key_spill (0〜100。クロマキーを付けたクリップだけ。key_spill は color_extended も true のとき) / stabilize_strength (手ブレ補正の強さ 0〜100%。揺れを打ち消す割合。解析の結果と拡大率はそのまま。手ブレ補正を付けたクリップだけ) / pan_x・pan_y (パンの左右・前後 -100〜100。音声トラックの素材のクリップだけ。打つと pan も付く)。volume・pan_x・pan_y 以外は映像のクリップだけ
    time はクリップの素材の中の時刻 (source_in と同じ基準。タイムラインの時刻 t なら source_in + (t - start) × speed。静止画 (freeze) のクリップは時刻によらず source_in の値)。get_timeline のキーフレームの時刻はタイムラインの時刻 (start + (time - source_in) / speed)。タイムラインの時刻で打つなら set_clip_values の at が確実キーフレームのある値は、クリップの固定の値 (transform・gain_db・color) の代わりにこの曲線を使う (最初より前は最初の値、最後より後は最後の値)
    interp は次のキーフレームまでの変わり方 (補間): linear (既定) / ease_in (ゆっくり始まる) / ease_out (ゆっくり終わる) / ease_in_out / bezier / hold (補間なし。次まで値を保ち段差で切り替わる)。
    handles は bezier のハンドル [x1, dy1, x2, dy2]: x1・x2 は区間の長さに対する割合 (0〜1)、dy1 はこのキーフレームの値からの差、dy2 は次のキーフレームの値からの差 (省略で直線)
- set_clip_effects {timeline_id, clip_id, effects: [{id, kind, off?, values: {名前: 値 (色は "#RRGGBB")}}, ..]}  映像のクリップの映像のエフェクトの列を置き換える ([] で外す)。上から順に、クリップを描いた絵 (位置・拡大・回転のあと) に掛ける。
    kind と values の名前・範囲は list_effects で見る (例: blur {radius}、glow {threshold, radius, intensity, color}、gradient_map {dark, mid, light, use_mid, amount}、mask {shape, x, y, width, height, roundness, feather, invert}、
    transform_3d {rot_x, rot_y, distance, pivot_x, pivot_y}、tile {count_x, count_y, mirror, offset_x, offset_y}、noise、scanlines、mosaic、text_animate・text_path・text_karaoke {progress, color, edge, edge_color, feather, wipe_unit (0 滑らか / 1 1 文字ずつ / 2 単語ずつ), direction (0 左から / 1 右から), timing (0 キーフレーム / 1 クリップの長さに合わせる), lead_in, lead_out (秒)}・text_animate の timing・in_secs・out_secs・tint・tint_color・text_gradient {start_color, end_color, angle, span, target}・text_border {color, border}・text_show {show_in, in_secs, show_out, out_secs, unit, intensity, palette, color, seed} (文字のクリップだけ))。省いた値は既定の値。
    text_show は題名・曲名などの出し方・消し方 (キーフレームは要らない。クリップの頭と終わりに合わせて動く)。show_in (登場)・show_out (退場) は 0 なし / 1 星くず / 2 流れ星 / 3 光でなぞる / 4 ぷるん / 5 花びら / 6 にじみ / 7 きらめき / 8 ネオン / 9 水面 / 10 シャボン玉 / 11 音符 / 12 線から / 13 グリッチ / 14 折り紙 / 15 歩く猫 / 16 手書き / 17 タイプライター / 18 レモン / 19 オレンジ / 20 りんご / 21 ぶどう / 22 パイナップル / 23 桃 / 24 さくらんぼ / 25 にんじん、in_secs・out_secs は長さ (秒)、palette 1 で飾りを color の色にそろえる
    自作のもの (アニメーションで作った文字の出し方・消し方) は、effects の項目に own_in・own_out (アニメーションの id) を書く (values の外。show_in・show_out は 0 に)。作り方と、order・spread の説明は animation_guide
    id はクリップの中で一意な 1〜65535 (0 なら付け直す)。キーフレームはエフェクトの id に付くので、並べ替えても付いたまま。外したエフェクトのキーフレームは消える
- set_clip_blend {timeline_id, clip_id, blend}  合成モード: normal / add / screen / multiply / overlay / difference / lighten / darken (このクリップのトラックの絵を下のトラックに重ねるときの色の混ぜ方)
- patch_clip_keyframes {timeline_id, clip_id, param, interp?, handles?, from?, to?}  値 param のキーフレームの、書いた項目だけを変える (時刻と値はそのまま。補間を変えるだけならこちら)。from〜to (素材の中の時刻、set_clip_keyframes の time と同じ基準。両端を含む。省くと端まで) にあるキーフレームから始まる区間を変える (最後のキーフレームは区間がないので変えない)。interp は set_clip_keyframes と同じ。bezier にしてハンドルがない区間には直線に沿うハンドルが付く。handles を書くとハンドルも置き換える。例 {"param": "x", "interp": "ease_in_out"} ですべての区間をイーズイン・アウトに
- set_clip_values {timeline_id, clip_id, at, values: [["x", 100], ["opacity", 0.5], ..]}  値を変える。キーフレームのある値はタイムラインの時刻 at にキーフレームを置き (あれば値を変える)、ない値は固定の値を変える
- set_clip_link {timeline_id, clip_ids, link: "任意の文字列" | null}  同じ link のクリップ (同じ素材の映像と音声など) は GUI で一緒に動く
- set_clip_stabilize {timeline_id, clip_id, stabilize: {smooth_secs (0.2〜5、既定 1), zoom? (拡大率。省略は自動), strength? (強さ 0〜100%。揺れを打ち消す割合。省略は 100)} | null}  手ブレ補正。補正には素材の動きの解析が要る (解析は動画編集の画面の「手ブレ補正」でだけできる。get_timeline に解析の有無が出る。解析のない所は補正なしで書き出される)
- set_media_vr {media_id, vr: "180_lr"|"180"|"360"|"360_tb"|"360_lr"|"flat" | null}  素材が VR の映像か、その種類を決める (null はファイルのメタデータのとおり)。録画ソフトで録ったままの動画にはメタデータがないので、利用者に確かめて決める。VR のタイムライン (設定の vr) では、VR の素材は全体に貼り (種類が違えば合わせ直す)、普通の動画・画像・文字は、空間に浮かぶ平らな画面として両目に置く
- set_clip_vr {timeline_id, clip_id, vr: {kind: "flat", yaw?, pitch?, roll?, fov?, distance?} | null}  VR のタイムラインで、平らなクリップ (文字・画像・普通の動画) を空間に置く向き (度。右・上が正)・大きさ (fov = 16:9 の画面の幅が何度に見えるか。10〜150)・距離 (メートル。0.3〜100。両目の視差。人や物より手前の文字は、それより近くに)。付けていないクリップは正面の 2 m 先に 60 度の大きさ。VR の素材のクリップに kind を VR の種類にして付けると、VR のタイムラインでは球を回して正面と水平を直す
- set_clip_vr {timeline_id, clip_id, vr: {kind: "180_lr"|"180"|"360"|"360_tb"|"360_lr", right_eye?, yaw?, pitch?, roll?, fov?} | null}  普通のタイムラインで、VR の映像 (180 度・360 度の正距円筒) のクリップを、普通のカメラで撮ったような画面に切り出す。kind は映像に入っている景色 (素材の一覧に VR とあればそれ)。yaw (右が正)・pitch (上が正、-90〜90)・roll (絵を時計回り) は度、fov は画面の長い方の辺の画角 (10〜150、既定 90)。切り出した画面はタイムラインと同じ大きさになり、位置・大きさ・エフェクト・色補正はその画面に掛かる。手ブレ補正は掛からない。向きと画角を動かすには set_clip_keyframes の vr_yaw・vr_pitch・vr_roll・vr_fov (平らなクリップは vr_distance も)。切り出した画面は平らなので、タイムラインの設定の vr は "flat" にする (VR のままだと、書き出した動画に VR のメタデータが付く)
外部プラグイン (OpenFX・LTV・CLAP・VST3。使えるものと値は list_plugins):
- set_timeline_plugins {timeline_id, effects: [..]}  タイムライン全体の音声のプラグインのエフェクト (形は set_clip_plugins と同じ。[] で外す)。全部のトラックを混ぜた音に上から順に掛かり、そのあとに書き出しの音量の仕上げ (loudness) が掛かる (マスターのリミッターなど。loudness をオフにすると、ここのエフェクトが最後)。
    今の列は get_timeline の「設定」の audio_plugins (patch_timeline_settings の audio_plugins でも変えられる)。keyframes の time はタイムラインの時刻。掛かるのはそのタイムラインを再生・書き出すときだけ (グループとして使ったときは掛からない)。bit_perfect では掛からない
- set_clip_plugins {timeline_id, clip_id, audio: false|true, effects: [{id: "形式:ID", name, enabled?, params: {鍵: 数}, text: {鍵: 文字}, keyframes?: {鍵: [{time, value, interp?}]}, state?, channel_mode?: front|pairs}, ..]}  クリップのプラグインのエフェクトの列を置き換える ([] で外す。上から順に掛ける)。channel_mode は 3ch 以上 (5.1 など) のタイムラインで、ステレオまでの音声のプラグインを前の L/R だけ (front。既定) か 2ch ずつ全部 (pairs) に掛ける (プラグインがその並びに対応していれば全部に掛かる)。
    audio: false は映像 (素材の映像のクリップだけ)、true は音声 (音声トラックのクリップ)。今の列は get_timeline の「映像のプラグイン」「音声のプラグイン」(JSON)。state はプラグインの状態で、get_timeline では "keep" と出る。"keep" のまま送ると今の状態を保つ (同じ ID の同じ順番のエフェクトのもの)。keyframes は編集拡張がオンのときだけ
- set_track_plugins {timeline_id, track_id, effects: [..]}  音声トラックのプラグインのエフェクト (形は set_clip_plugins と同じ)
- set_plugin_keyframes {timeline_id, clip_id? | track_id? | whole_timeline?: true, audio?, index, key, keyframes: [{time, value, interp?, handles?}, ..]}  外部プラグインの値 key のキーフレームの列だけを置き換える (列全体を送り直さずに。[] で外す。外すと最初の値が固定の値として残る)。編集拡張がオンのときだけ。
    プラグインはクリップ (clip_id。audio: false は映像の列、true は音声の列) か音声トラック (track_id) かタイムライン全体の音声 (whole_timeline: true。set_timeline_plugins の列) の列の index 番目 (0 から。get_timeline の並び)。3 つのどれか 1 つを書く。time はクリップなら素材の中の時刻 (set_clip_keyframes と同じ)、トラック・タイムライン全体ならタイムラインの時刻。value はプラグインの単位 (VST3 は 0〜1 に正規化した値)。interp・handles は set_clip_keyframes と同じ。
    自動化に対応していない値・段階のある値 (オン / オフ・選択) と文字の値には打てない (プラグインの一覧で分かるときは断る)
- patch_plugin_keyframes {timeline_id, clip_id? | track_id? | whole_timeline?: true, audio?, index, key, interp?, handles?, from?, to?}  外部プラグインの値のキーフレームの補間・ハンドルだけを変える (patch_clip_keyframes と同じ。場所は set_plugin_keyframes と同じ)
マーカー (チャプター):
- add_marker {timeline_id, time, name, comment?}
- remove_marker {timeline_id, marker_id}
- edit_marker {timeline_id, marker_id, name?, comment?, color?, time?, chapter?, duration?}  duration: 範囲の長さ (0 で時点だけ)  color: yellow / green / red / purple / orange / blue / cyan / white ("" で既定)
- rename_markers_by_color {timeline_id, color?, names: [..]}  色 color のマーカー (省略するとすべてのマーカー) に時刻順で names を 1 つずつ付ける (セトリの曲名など。既定の色は yellow。名前が多ければ余りは使わず、少なければ残りはそのまま)。1 回の取り消しで戻る
タイムラインとグループ (プロジェクトの中に素材・グループ・タイムラインがある。内部では sequence と呼ぶ。素材やグループをタイムラインに置く):
- 素材のフォルダ (プロジェクトの中だけの分類): add_folder {name, parent?} / rename_folder {folder_id, name} / remove_folder {folder_id, contents?} (contents: true で中の素材・フォルダもいっしょに消す。置かれている素材が中にあれば断る。false (既定) は中身をひとつ上へ) / move_to_folder {media_ids?, folder_ids?, folder (null で一番上)}
- 一覧の並び (手動の並びのとき。編集の中身は変わらない): reorder_media {media_ids, before? (この素材の前へ。省略で最後)} / reorder_folders {folder_ids, before?} (フォルダの並び。入っている所は move_to_folder) / reorder_timelines {timeline_ids, before?}
- 素材のファイルの場所を変える (移した素材・見つからない素材): relink_media {media_id, path (新しいファイルの絶対パス), allow_different?}  クリップ・同期・文字起こしはそのまま。前と中身の違うファイルは、違う所を答えて断る (それでも使うなら allow_different: true)。プロキシも新しい場所の Proxies から探す
- 素材を外す: remove_media {media_ids} (ファイルは消さない。その素材の文字起こしも消える。タイムラインなどに置かれている素材があれば断る)
- create_group {name, media_ids, settings?}  素材を前から並べたグループを作る (映像 Video 1、音声 Audio 1〜)。本体 X.mov とアルファマット X.alpha.mov (白黒の映像) を一緒に渡すと、マットをトラックマットに設定して本体を透明にする
- グループの音声は、音声トラックに同じグループのクリップを置くとそこで鳴る (映像トラックのクリップからは鳴らない。波形も見える)
- rename_timeline {timeline_id, name} / duplicate_timeline {timeline_id, name} / delete_timeline {timeline_id} (ほかに置かれているものは削除不可)
- group_clips {timeline_id, clip_ids, name}  クリップをまとめて新しいグループにし、元の場所にそのグループのクリップを置く
- タイムライン・グループはクリップとして置ける: source = {"type":"timeline","timeline_id":"s5"} (普通のグループ = 全体を合成) / angle_id を付けるとマルチカメラ (その映像トラックだけ)
- set_clip_multicam {timeline_id, clip_id, multicam: true|false}  グループのクリップをマルチカメラとして使うか
マルチカメラ (マルチカメラ用のグループは、アングルごとに映像トラック 1 本 (ID = angle_id) と組の音声トラック 1 本 (angle = 映像トラックの ID) を持つ。映像と音声のクリップはリンク。音声トラックだけのアングル (angle なし) は外部の録音などの「音声だけのアングル」で、映像には使えない。中身は通常のトラックなので add_clip / split_clip / trim_clip / move_clip でも編集でき、音声のクリップだけを動かす・切る・音量やフェードを付けることもできる):
- set_angle_offset {timeline_id(マルチカメラ), angle_id, offset}  アングル全体の同期位置 (グループ内でその素材の 0 秒が来る時刻)。映像と組の音声のトラックのクリップをすべて同じだけずらす (音声だけずらした分は保つ)
- 途中から大きくずれたアングル: split_clip でアングルの映像のクリップを分割し、set_angle_offset_at {timeline_id, angle_id, at, offset} でその部分だけ合わせ直す (位置と長さはそのまま中身をずらす。組の音声も同じ区間を同じだけずらす)。join_clips {timeline_id, clip_id} で直前とつなげ直す (組の音声も)
- set_angle_audio {timeline_id, angle_id, audio: {enabled, gain_db, stream_index?}}  アングルの音声トラックのミュート (enabled の逆)・音量・音声ストリーム (ファイルの中の番号。project_summary の素材の「音声ストリーム」の #番号。省略は最初の音声)
- audio_mode (マルチカメラのクリップの音声): "mixed" (音声が有効なアングルをミックス) | "follow_video" (映っているアングル) | {"angle":"a7"} (そのアングルだけ) | "none"
- set_clip_audio_mode {timeline_id, clip_id, audio_mode}  クリップ 1 つの音声の扱い
- set_multicam_audio_range {timeline_id, track_id, start, end?, audio_mode}  区間ごとの音声: [start, end) で分割してその区間の音声を変える。
    end を省略すると start から次に音声を切り替えた所まで。例: 30:00〜34:10 の曲だけアングル a8 の音声 → {"op":"set_multicam_audio_range", ..., "start":"0:30:00", "end":"0:34:10", "audio_mode":{"angle":"a8"}}
文字起こし:
- edit_transcript_segment {transcript_id, index, text?, start?, end?, hidden?}  hidden=true で字幕に使わない
- remove_transcript {transcript_id}
例: [{"op":"switch_angle_at","timeline_id":"s10","track_id":"t11","at":"0:12:30","angle_id":"a7"},
     {"op":"add_marker","timeline_id":"s10","time":750,"name":"2 曲目"}]"##;

/// 読むだけのツール（プロジェクト・画面・ファイルを何も変えない）。AI のアプリが分かるように印（`annotations.readOnlyHint`）を付ける
const READ_ONLY: &[&str] = &[
    "project_summary",
    "get_timeline",
    "list_effects",
    "about",
    "list_plugins",
    "get_transcript",
    "export_chapters",
    "editor_state",
    "get_frame",
    "animation_guide",
    "get_animation",
    "view_animation",
    "list_ai_plugins",
    "get_plugin_source",
];

pub fn list() -> Vec<Value> {
    let time = json!({"description": "秒 (数値)、\"h:mm:ss.fff\"、または \"num/den\"", "type": ["number", "string"]});
    let mut v = vec![
        json!({
            "name": "open_project",
            "description": "プロジェクトファイル (.ltvproj) をこのサーバーの中で直接開く (動画編集の画面とは別)。以降のツールはこのプロジェクトを対象にする。画面で開いているプロジェクトを操作するなら connect_editor。未保存の変更がある場合は discard_changes=true が必要。",
            "inputSchema": {"type": "object", "properties": {
                "path": {"type": "string", "description": ".ltvproj の絶対パス"},
                "discard_changes": {"type": "boolean"}
            }, "required": ["path"]}
        }),
        json!({
            "name": "create_multicam_project",
            "description": "動画ファイルからマルチカメラのプロジェクトを作って保存し、開く。音声で自動同期し、Proxies/<名前>_Proxy.mkv (以前の .mov・.mp4 も) があれば使う。同期は 2.5 時間 × 4 本で 30 秒程度かかる。",
            "inputSchema": {"type": "object", "properties": {
                "files": {"type": "array", "items": {"type": "string"}, "description": "動画ファイルの絶対パス (先頭が同期の基準)"},
                "output": {"type": "string", "description": "保存する .ltvproj のパス"},
                "name": {"type": "string"},
                "sync": {"type": "boolean", "description": "音声で自動同期する (既定 true)"},
                "audio_mode": {"type": "string", "enum": ["mixed", "follow_video", "none"], "description": "mixed=音声が有効なアングルをミックス (作成時に有効なのは最初の動画のアングルだけ) / follow_video=映像のアングルの音声 / none=音声なし"}
            }, "required": ["files", "output"]}
        }),
        json!({
            "name": "add_media",
            "description": "動画・音声・画像 (PNG / JPEG など)を素材として登録する。プロキシ (Proxies/<名前>_Proxy.mkv。以前の .mov・.mp4 も)があれば自動で使う。動画編集の画面につないでいるときは、環境設定の「追加した動画のプロキシを自動で作成する」がオンなら、ないものは画面が自動で作る。登録した素材 ID を返す。タイムラインに置くには edit の add_clip を使う。",
            "inputSchema": {"type": "object", "properties": {
                "paths": {"type": "array", "items": {"type": "string"}, "description": "ファイルの絶対パス"}
            }, "required": ["paths"]}
        }),
        json!({
            "name": "project_summary",
            "description": "開いているプロジェクトの概要: 素材 (映像・音声が何本もあるファイルは、映像トラック・音声ストリームの番号 (stream_index に使う))、タイムラインとグループ (マルチカメラのアングルと同期位置・音声ストリーム、タイムラインのトラック)、マーカー、文字起こしの一覧。ID の確認に使う。",
            "inputSchema": {"type": "object", "properties": {}}
        }),
        json!({
            "name": "get_timeline",
            "description": "タイムライン・グループの詳細: タイムラインの設定 (全項目の JSON)、トラック、クリップ (位置・長さ・素材とストリーム・アングル・速度・静止画・ミュート・リンク・変形・手ブレ補正と解析の有無・色補正 (全体の JSON)・クロマキー・文字の書式 (JSON)・エフェクト・外部プラグイン・キーフレーム (タイムラインの時刻)・トランジション) とマーカー。from/to で範囲を絞れる。",
            "inputSchema": {"type": "object", "properties": {
                "timeline_id": {"type": "string"}, "from": time.clone(), "to": time.clone()
            }, "required": ["timeline_id"]}
        }),
        json!({
            "name": "edit",
            "description": COMMAND_REFERENCE,
            "inputSchema": {"type": "object", "properties": {
                "commands": {"type": "array", "items": {"type": "object"}, "description": "編集コマンドの配列"}
            }, "required": ["commands"]}
        }),
        json!({
            "name": "list_effects",
            "description": "映像のエフェクトの種類と値 (名前・範囲・既定の値) と合成モードの一覧。edit の set_clip_effects・set_clip_blend・set_clip_keyframes (param \"fx{id}.{値の名前}\") で使う。",
            "inputSchema": {"type": "object", "properties": {}}
        }),
        json!({
            "name": "about",
            "description": "このソフト (LemonTea Video Tool) の作者・ライセンス・関わりのあるコミュニティのリンク。利用者に作者や配布元を聞かれたときに使う。",
            "inputSchema": {"type": "object", "properties": {}}
        }),
        json!({
            "name": "list_plugins",
            "description": "この PC で使える外部プラグインのエフェクト (映像: OpenFX・LTV、音声: CLAP・VST3) の ID と値 (鍵・範囲・既定の値) の一覧。edit の set_clip_plugins・set_track_plugins・set_timeline_plugins で使う。求める機能がここにも edit のコマンドにもなければ、LTV プラグインを作って足せる (ltv_plugin_sdk)。信頼していないプラグインは出ない。",
            "inputSchema": {"type": "object", "properties": {}}
        }),
        json!({
            "name": "undo",
            "description": "直前の編集を取り消す。",
            "inputSchema": {"type": "object", "properties": {"steps": {"type": "integer", "minimum": 1}}}
        }),
        json!({
            "name": "redo",
            "description": "取り消した編集をやり直す。",
            "inputSchema": {"type": "object", "properties": {"steps": {"type": "integer", "minimum": 1}}}
        }),
        json!({
            "name": "save_project",
            "description": "プロジェクトを保存する。path を省略すると開いたファイルに上書き (画面につないでいて、まだ一度も保存していないプロジェクトなら path が必要)。開いた後に別のアプリがファイルを保存していた場合は、上書きせずにエラーを返す (ファイルを直接開いているときは force=true で上書き、画面ではもう一度呼ぶと上書き)。別名で保存するとき、既にあるファイルは overwrite=true を付けたときだけ置き換える。",
            "inputSchema": {"type": "object", "properties": {
                "path": {"type": "string", "description": ".ltvproj の絶対パス"}, "force": {"type": "boolean"},
                "overwrite": {"type": "boolean", "description": "path に別のファイルが既にあっても置き換える (既定 false)"}
            }}
        }),
        json!({
            "name": "get_transcript",
            "description": "タイムライン上の文字起こし (タイムラインの時刻)。各行に transcript_id#index が付くので edit_transcript_segment で修正できる。query で文字列検索。",
            "inputSchema": {"type": "object", "properties": {
                "timeline_id": {"type": "string"}, "from": time.clone(), "to": time.clone(),
                "query": {"type": "string"}, "include_hidden": {"type": "boolean"},
                "limit": {"type": "integer", "description": "最大行数 (既定 400)"}
            }, "required": ["timeline_id"]}
        }),
        json!({
            "name": "transcribe",
            "description": "音声を文字起こしして、プロジェクトに追加する (Whisper、GPU)。angle_id を指定すると from/to はマルチカメラ内の時刻 (アングルの音声ストリームと、from の区間の同期位置を使う。画面の文字起こしと同じ)、media_id なら素材内の時刻。会話中心なら 10 分あたり約 10 秒。モデル未取得ならエラー (`lemonteavideo-cli models --download` で取得)。",
            "inputSchema": {"type": "object", "properties": {
                "angle_id": {"type": "string"}, "media_id": {"type": "string"},
                "stream_index": {"type": "integer", "description": "文字起こしする音声ストリーム (ファイルの中の番号。省略: アングルならアングルの音声、素材なら最初の音声)"},
                "from": time.clone(), "to": time.clone(),
                "language": {"type": "string", "description": "ja (既定) / en / auto など"},
                "include_singing": {"type": "boolean", "description": "歌や BGM 付きの声も文字起こしする (音声区間検出を使わない。誤認識が増える)"},
                "prompt": {"type": "string", "description": "固有名詞のヒント (出演者名など)"},
                "from_original": {"type": "boolean", "description": "元素材から読む (既定 false: プロキシがあればプロキシから読む。速い)"}
            }}
        }),
        json!({
            "name": "export_subtitles",
            "description": "タイムラインの文字起こしを字幕ファイルに書き出す。",
            "inputSchema": {"type": "object", "properties": {
                "timeline_id": {"type": "string"}, "output": {"type": "string", "description": "絶対パス"},
                "overwrite": {"type": "boolean", "description": "output が既にあっても置き換える (既定 false)"},
                "format": {"type": "string", "enum": ["srt", "vtt", "text"]},
                "transcript_ids": {"type": "array", "items": {"type": "string"}, "description": "使う文字起こし (省略時はすべて)"}
            }, "required": ["timeline_id", "output"]}
        }),
        json!({
            "name": "export_chapters",
            "description": "マーカーからチャプター・マーカーの一覧を作る (description: 動画サイトの概要欄形式 / ffmetadata: FFmpeg の FFMETADATA / matroska_xml: Matroska チャプター XML / text: マーカーのテキスト / csv: マーカーの CSV。text と csv はチャプターにしないマーカーも含む)。テキストを返す。",
            "inputSchema": {"type": "object", "properties": {
                "timeline_id": {"type": "string"}, "format": {"type": "string", "enum": ["description", "ffmetadata", "matroska_xml", "text", "csv"]}
            }, "required": ["timeline_id"]}
        }),
        json!({
            "name": "connect_editor",
            "description": "起動中の動画編集の画面につなぎ、画面で開いているプロジェクト (未保存でもよい) を直接操作する。編集は画面にすぐ反映され、利用者の取り消し (Ctrl+Z) でも戻せる。pid を省くと最後に前面にあった画面。open_project などでファイルを開いていなければ、ほかのツールを呼んだときにも自動でつなぐ。",
            "inputSchema": {"type": "object", "properties": {
                "pid": {"type": "integer", "description": "つなぐ画面のプロセス ID (複数起動しているとき)"},
                "discard_changes": {"type": "boolean", "description": "直接開いているファイルの未保存の変更を捨てて切り替える"}
            }}
        }),
        json!({
            "name": "editor_state",
            "description": "(画面につないだときだけ) 画面の今の状態: 開いているプロジェクト、編集中のタイムライン、再生位置、再生中か、イン点・アウト点、選択中のクリップ。",
            "inputSchema": {"type": "object", "properties": {}}
        }),
        json!({
            "name": "seek",
            "description": "(画面につないだときだけ) 再生位置を動かす。timeline_id を指定すると、そのタイムライン (グループ) のタブに切り替えてから動かす。",
            "inputSchema": {"type": "object", "properties": {
                "time": time.clone(), "timeline_id": {"type": "string"}
            }}
        }),
        json!({
            "name": "playback",
            "description": "(画面につないだときだけ) 再生・停止。speed で再生の速さ (1 = 等倍、2 = 2 倍速、0.5、負で巻き戻し。0.1〜8 倍)。",
            "inputSchema": {"type": "object", "properties": {
                "action": {"type": "string", "enum": ["play", "pause", "toggle"]}, "speed": {"type": "number"}
            }, "required": ["action"]}
        }),
        json!({
            "name": "select_clips",
            "description": "(画面につないだときだけ) 編集中のタイムラインのクリップを選択する (空の配列で選択を外す)。利用者に確認してもらう場所を示すのに使う。",
            "inputSchema": {"type": "object", "properties": {
                "clip_ids": {"type": "array", "items": {"type": "string"}}
            }, "required": ["clip_ids"]}
        }),
        json!({
            "name": "get_frame",
            "description": "タイムラインのある時刻の 1 フレームを合成して画像で返す (プレビューと同じ合成)。カメラの構図や映っている内容の確認に使う。省略時: 画面につないでいれば編集中のタイムラインの再生位置、ファイルなら最初のタイムラインの 0 秒。",
            "inputSchema": {"type": "object", "properties": {
                "timeline_id": {"type": "string"}, "time": time.clone(),
                "width": {"type": "integer", "description": "画像の幅 (既定 960)"},
                "use_proxy": {"type": "boolean", "description": "プロキシで合成する (既定 true。速い)"}
            }}
        }),
        json!({
            "name": "animation_guide",
            "description": "アニメーション (ベクター) をデータだけで作るときの書き方: 座標・データの形・edit のコマンド・きれいに見せるこつ・小さな見本。アニメーションを作る・直す前に 1 回読む。",
            "inputSchema": {"type": "object", "properties": {}}
        }),
        json!({
            "name": "get_animation",
            "description": "アニメーションのデータ (JSON。edit に送る形と同じ) を読む。手描きが多くて大きいものは、レイヤーと絵の並びだけを返すので、symbol_id・layer_id・フレームの範囲で絞る。",
            "inputSchema": {"type": "object", "properties": {
                "animation_id": {"type": "string", "description": "1 つしかなければ省略できる"},
                "symbol_id": {"type": "string", "description": "このシンボルだけ"},
                "layer_id": {"type": "string", "description": "このレイヤーだけ (symbol_id の省略はステージ)"},
                "from": {"type": "integer", "description": "layer_id のとき: このフレームに見えている絵から"},
                "to": {"type": "integer", "description": "layer_id のとき: このフレームまで"}
            }}
        }),
        json!({
            "name": "view_animation",
            "description": "アニメーションの選んだフレームを、番号を付けて 1 枚の表に並べた画像で返す。描いた絵と動きを自分で見て、直してからまた見るのに使う。symbol_id で、部品だけを大きく見られる。",
            "inputSchema": {"type": "object", "properties": {
                "animation_id": {"type": "string", "description": "1 つしかなければ省略できる"},
                "symbol_id": {"type": "string", "description": "この部品だけを見る (省略はステージ)"},
                "frames": {"type": "array", "items": {"type": "number"}, "description": "見るフレーム (30 枚まで)。省略すると、from〜to を count 枚に分ける"},
                "from": {"type": "number", "description": "既定 0"}, "to": {"type": "number", "description": "既定は最後まで"},
                "count": {"type": "integer", "description": "枚数 (既定 12)"},
                "width": {"type": "integer", "description": "1 枚の幅 (画素)。細かい所を見るときは、frames を 1 枚にして大きく"},
                "background": {"type": "string", "description": "背景の色 (\"#RRGGBB\"。既定は白)"}
            }}
        }),
        json!({
            "name": "import_svg",
            "description": "SVG を、アニメーションの部品 (線と塗り) として取り込む。色や形をあとから変えられ、部品ごとに動かせる。animation_id を書けばそのアニメーションの部品に、書かなければ新しいアニメーションになる。取り込めなかったもの (フィルターなど) は名前を返す。",
            "inputSchema": {"type": "object", "properties": {
                "path": {"type": "string", "description": "SVG のファイルの絶対パス"},
                "svg": {"type": "string", "description": "SVG の中身 (<svg ...>...</svg>)。path の代わり"},
                "animation_id": {"type": "string"},
                "symbol_id": {"type": "string", "description": "部品の id (省略すると svg1 など)"},
                "name": {"type": "string"}
            }}
        }),
        json!({
            "name": "export_html",
            "description": "アニメーションかタイムラインを、ブラウザーで見られるページのフォルダ (index.html と、画像・動画・音声のファイル) に書き出す。見るだけのもの (操作できるボタンなどは付かない)。線・塗り・文字は見る人の画面の解像度で描くので、大きくしても粗くならない。タイムラインでは、文字とアニメーションはそのまま描き、ほかの映像は WebM の動画に、音声は Opus (選べば FLAC・WavPack) にして入れる。上に動画が重なる文字・エフェクトの付いた文字などは動画に焼き込む (結果に出る)。フォントのファイルは入れず、使っている字の形だけを入れる。VR のタイムラインは書き出せない。",
            "inputSchema": {"type": "object", "properties": {
                "animation_id": {"type": "string", "description": "アニメーションを 1 つ書き出すとき (timeline_id とどちらか 1 つ)"},
                "timeline_id": {"type": "string"},
                "output": {"type": "string", "description": "フォルダの絶対パス (なければ作る)。空のフォルダか、前に書き出したフォルダだけ"},
                "overwrite": {"type": "boolean", "description": "前に書き出したページを置き換える (既定 false)"},
                "settings": {"type": "object", "description": "この書き出しだけで変える項目。省いた項目は、プロジェクトの設定 (edit の set_html_settings・画面で選んだもの) のまま。項目は set_html_settings の説明と同じ: limit_fps, repeat, paper, around, empty, image_cap, images, video, video_cap, videos, opus_kbps, sound, sounds"},
                "use_proxy": {"type": "boolean", "description": "プロキシから書き出す (下書き用、速い)"}
            }, "required": ["output"]}
        }),
        json!({
            "name": "export_video",
            "description": "タイムラインを動画に書き出す (時間がかかる。8K 素材 1 分で数分)。preset: master (HEVC+PCM, 既定) / legacy (古い機器向け。画質が落ちる可能性が高い。format で mp4 (H.264+AAC。2K (1920x1080) まで、既定)・avi (MPEG-4 Part 2+MP3。480・30 fps まで)・mpg (MPEG-1+MP2。240・30 fps まで) を選ぶ: size・frame_rate を省けば上限まで下げ、上限より大きい指定は断る。HDR は SDR にする) / web (AV1+Opus) / draft (既定 720) / wav (音声のみの WAV。映像は書き出さない。4 GB を超えるときは RF64。size・chroma・bit_depth・chapters は使わない)。size: 8k / 4k / 2.5k / fhd / 720 / 480 / 360 / 240 / timeline / WxH (タイムラインより大きい解像度は断る。呼び名とプリセットの既定は、その大きさの枠にタイムラインの縦横比で収めた大きさ。縦長のタイムラインなら縦の枠。画面の書き出しと同じ)。音声は画面の書き出しと同じ既定 (legacy は CoreAudio AAC が使えればそれ)。画面の書き出しのあとのプラグインは実行しない。手ブレ補正の解析が足りなければ結果に出る。",
            "inputSchema": {"type": "object", "properties": {
                "timeline_id": {"type": "string"}, "output": {"type": "string", "description": "絶対パス"},
                "overwrite": {"type": "boolean", "description": "output が既にあっても置き換える (既定 false。プロジェクトの素材には書けない)"},
                "preset": {"type": "string"}, "size": {"type": "string"},
                "format": {"type": "string", "enum": ["mp4", "vp8", "avi", "mpg", "webm", "vp9", "vp9-cpu", "hevc", "prores-proxy", "prores-lt", "prores-422", "prores-hq", "prores-4444", "prores-4444xq", "ffv1"], "description": "形式。master は hevc (既定) / prores-proxy / prores-lt / prores-422 / prores-hq / prores-4444 / prores-4444xq / ffv1、legacy は mp4 (既定) / vp8 (WebM の VP8 + Vorbis。CPU で作る) / avi / mpg、web は webm (AV1) / vp8 (既定。WebM の VP8 + Opus。CPU で作る) / vp9 (WebM の VP9。AV1 を GPU で作れない古い PC 向け。Intel の GPU (QSV) で作り、作れなければ CPU で) / vp9-cpu (VP9 を CPU だけで作る) (ほかの preset では断る)。output の拡張子も合わせる (ffv1 は mkv、ほかの master は mov)"},
                "from": time.clone(), "duration": time,
                "use_proxy": {"type": "boolean", "description": "プロキシから書き出す (下書き用、速い)"},
                "audio_codec": {"type": "string", "enum": ["pcm_s16le", "pcm_s24le", "pcm_f32le", "pcm_f64le"], "description": "音声の PCM の深度 (master・wav のみ。既定 pcm_s16le。16 ビット以下はディザを掛ける。pcm_f64le は音声の内部処理が 32-bit float のタイムラインでは断る。タイムラインがビットパーフェクトなら素材と同じ深度になる)"},
                "alpha": {"type": "string", "enum": ["black", "inside", "matte", "matte-on-black"], "description": "透過 (何も置いていない所・半透明の所) の書き出し方 (preset master だけ)。black (既定) = 黒い背景に重ねる。inside = 動画の中に入れる (format が prores-4444 / prores-4444xq / ffv1 のとき)。matte = 黒い背景に白いシルエットの動画 (名前.alpha.mov) を同時に書き出す (format が hevc と prores-422 などのとき。本体の色は透過を掛ける前のままなので、合わせたときに縁が黒ずまない)。matte-on-black = 同じく。本体は黒い背景に重ねた絵 (本体だけでも見られる)"},
                "multipass": {"type": "boolean", "description": "マルチパス: 最初から最後まで 2 回通して、ビットレートをうまく割り振る (既定 false。CPU のエンコーダーの一部だけで、対応していなければ断る。時間は 2 倍近く掛かる)"},
                "no_audio": {"type": "boolean", "description": "音声なし: 音声トラックを入れずに、映像だけを書き出す (既定 false。wav では断る。audio_codec は使わない)"},
                "decode": {"type": "string", "enum": ["cpu", "auto", "gpu"], "description": "動画の素材を何で読むか。auto (既定、書き出し画面と同じ): 素材を開くたびに GPU のメモリ (VRAM) の空きを確かめ、合成の分を残して足りる間は GPU のデコーダー、足りなくなったら CPU (空きが分からない環境では CPU)。cpu: すべて CPU。gpu: すべて GPU のデコーダー (8K などが多いと VRAM が足りず遅くなることがある)。どの素材をどちらで読んだかは結果に出る"},
                "chapters": {"type": "boolean", "description": "チャプター (マーカー) を動画に埋め込む (既定 true)"},
                "chroma": {"type": "string", "enum": ["420", "422", "444"], "description": "色差の間引き (省略時はタイムライン設定、legacy は 420)。422 / 444 は master / legacy のみ (NVENC の 422 は RTX 50 シリーズ以降)"},
                "bit_depth": {"type": "integer", "enum": [8, 10], "description": "ビット深度 (省略時はタイムライン設定、legacy は 8)。10 は master (HEVC) 推奨"},
                "frame_rate": {"type": "string", "description": "フレームレート (\"30\"・\"30000/1001\"・\"29.97\"。省略時はタイムライン設定)。タイムラインより高い値は断る"},
                "cpu_compose": {"type": "boolean", "description": "GPU で合成しない (CPU で合成する)。既定は GPU (使えないときは CPU)"}
            }, "required": ["timeline_id", "output"]}
        }),
    ];
    // AI が作る LTV プラグイン (SDK・置く・信頼する・一覧・ソースを読む)
    v.extend(crate::plugins::list());
    v.extend(crate::song::list());
    for t in v.iter_mut().filter(|t| t["name"].as_str().is_some_and(|n| READ_ONLY.contains(&n) || crate::song::READ_ONLY.contains(&n))) {
        t["annotations"] = json!({"readOnlyHint": true, "openWorldHint": false});
    }
    v
}

/// ファイルを開いて編集しているとき
struct Open {
    path: PathBuf,
    editor: Editor,
    /// 開いた（保存した）時点のファイルの更新時刻。別アプリによる保存の検出用
    mtime: Option<SystemTime>,
    newer_than_app: bool,
}

/// 操作する相手
enum Target {
    /// プロジェクトファイルを開いて、このサーバーの中で編集する
    File(Open),
    /// 起動中の動画編集の画面で開いているプロジェクトを直接操作する
    Gui(Client),
}

#[derive(Default)]
pub struct Server {
    target: Option<Target>,
    /// 接続が切れた動画編集の画面 (プロセス ID, 開いていたプロジェクト)。同じ画面以外には、知らせずにつながない
    lost: Option<(u64, String)>,
    /// 音声編集の曲
    songs: crate::song::Songs,
}

/// ツールの結果（文字と、画像があれば PNG）
pub struct Reply {
    pub text: String,
    pub png: Option<Vec<u8>>,
}

impl From<String> for Reply {
    fn from(text: String) -> Self {
        Reply { text, png: None }
    }
}

/// 動画編集の画面につないだときだけ使えるツール
const GUI_ONLY: &[&str] = &["editor_state", "seek", "playback", "select_clips"];

fn mtime(p: &Path) -> Option<SystemTime> {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
}

/// 画面から受け取ったプロジェクトの写し
struct Snapshot {
    /// 画面で開いているプロジェクトの番号 (開き直すと変わる。前の版の画面にはない)
    doc: Option<u64>,
    project: Project,
    seq_id: String,
    time: f64,
}

fn snapshot(c: &mut Client) -> Result<Snapshot> {
    let v = c.call("snapshot", &json!({}))?;
    let project: Project = serde_json::from_str(v.get("project").and_then(Value::as_str).context("snapshot の形式が違います")?)?;
    Ok(Snapshot { doc: v.get("doc").and_then(Value::as_u64), project, seq_id: v.get("seq_id").and_then(Value::as_str).unwrap_or_default().to_string(), time: v.get("time").and_then(Value::as_f64).unwrap_or(0.0) })
}

fn as_text(v: Value) -> String {
    match v {
        Value::String(s) => s,
        v => v.to_string(),
    }
}

impl Server {
    pub fn call(&mut self, name: &str, a: &Value) -> Result<Reply> {
        match name {
            // プロジェクトを開いていなくても答える (作者の情報は起動時の選択画面と同じ core::about から)
            "about" => return Ok(about_text().into()),
            "animation_guide" => return Ok(lemonteavideo_mcp::animation::guide().into()),
            "open_project" => return self.open_project(a).map(Into::into),
            "create_multicam_project" => return self.create_multicam(a).map(Into::into),
            "connect_editor" => return self.connect_editor(a).map(Into::into),
            n if crate::song::has(n) => return self.songs.call(n, a).map(Into::into),
            // プラグインのツールはプロジェクトがなくても使える (画面は 1 秒ごとに読み直して確認の画面を出す)
            n if crate::plugins::TOOL_NAMES.contains(&n) => return crate::plugins::call(n, a).map(Into::into),
            _ => {}
        }
        // プラグインの一覧はこのプロセスでは最初に読んだままなので、画面で探し直した結果を読み直す (合成と一覧に使う)
        if matches!(name, "list_plugins" | "export_video" | "export_html" | "get_frame") {
            refresh_plugins();
        }
        // まだ何も開いていなければ、起動中の動画編集の画面につなぐ
        if self.target.is_none() {
            if let Some((pid, title)) = &self.lost {
                match Client::connect(Kind::Video, Some(*pid)) {
                    Ok(c) => self.target = Some(Target::Gui(c)),
                    Err(_) => bail!(
                        "操作していた動画編集の画面 (pid {pid} \"{title}\") との接続が切れています。{name} は実行していません。別の画面・ファイルのプロジェクトに掛けないように、connect_editor か open_project で相手を選び直し、project_summary で中身を確かめてください"
                    ),
                }
                self.lost = None;
            }
        }
        if self.target.is_none() {
            let c = Client::connect(Kind::Video, None).map_err(|e| anyhow!("{e:#}\nプロジェクトファイルを直接編集するなら open_project か create_multicam_project を先に呼んでください"))?;
            self.target = Some(Target::Gui(c));
        }
        let gui = matches!(self.target, Some(Target::Gui(_)));
        let r = if gui { self.call_gui(name, a) } else { self.call_file(name, a) };
        // 画面が閉じられたら、次の呼び出しでつなぎ直す
        if gui && r.as_ref().is_err_and(|e| e.to_string().contains("接続が切れました") || e.downcast_ref::<std::io::Error>().is_some()) {
            if let Some(Target::Gui(c)) = &self.target {
                self.lost = Some((c.pid(), c.info.get("title").and_then(Value::as_str).unwrap_or("").to_string()));
            }
            self.target = None;
        }
        r
    }

    fn call_gui(&mut self, name: &str, a: &Value) -> Result<Reply> {
        let Some(Target::Gui(c)) = &mut self.target else { unreachable!() };
        match name {
            // 時間のかかるものは、画面を止めないようにこちらで写しを使って実行する
            "transcribe" => {
                let snap = snapshot(c)?;
                let (cmd, note) = ops::transcribe_command(&snap.project, a)?;
                // 文字起こしには何分もかかる。その間に画面で別のプロジェクトに替わっていたら、入れない (素材の ID は重なることがある)
                let mut edit = json!({"commands": [cmd]});
                if let Some(id) = snap.doc {
                    edit["doc"] = json!(id);
                }
                let r = as_text(c.call("edit", &edit)?);
                Ok(format!("{note}。{}get_transcript で内容を確認できます", r.replace("1: OK 作成 ", "作成 ").trim_end().to_string() + "。").into())
            }
            "export_video" => {
                let snap = snapshot(c)?;
                Ok(ops::export_video(&snap.project, a)?.into())
            }
            "export_html" => Ok(ops::export_html(&snapshot(c)?.project, a)?.into()),
            "view_animation" => animation_view(&snapshot(c)?.project, a),
            "import_svg" => {
                let snap = snapshot(c)?;
                let (cmds, say) = lemonteavideo_mcp::animation::import_svg(&snap.project, a)?;
                let mut edit = json!({"commands": cmds});
                if let Some(id) = snap.doc {
                    edit["doc"] = json!(id);
                }
                Ok(format!("{say}\n{}", as_text(c.call("edit", &edit)?)).into())
            }
            "get_frame" => {
                let snap = snapshot(c)?;
                let seq = ops::opt_s(a, "timeline_id").map(str::to_string).unwrap_or(snap.seq_id.clone());
                let t = ops::opt_time(a, "time")?.map(|t| t.as_f64()).unwrap_or(if seq == snap.seq_id { snap.time } else { 0.0 });
                frame(snap.project, &seq, t, a)
            }
            _ => Ok(as_text(c.call(name, a)?).into()),
        }
    }

    fn call_file(&mut self, name: &str, a: &Value) -> Result<Reply> {
        let Some(Target::File(o)) = &mut self.target else { unreachable!() };
        let location = o.path.display().to_string();
        if let Some(mut t) = ops::call(&mut o.editor, &location, name, a)? {
            if ops::modifies(name) {
                t += "\n(未保存。save_project で保存します)";
            }
            return Ok(t.into());
        }
        if GUI_ONLY.contains(&name) {
            bail!("{name} は動画編集の画面につないだときだけ使えます (connect_editor)。今はプロジェクトファイル {location} を直接編集しています");
        }
        match name {
            "save_project" => self.save(a).map(Into::into),
            "transcribe" => {
                let (cmd, note) = ops::transcribe_command(&o.editor.project, a)?;
                let r = o.editor.apply(cmd).map_err(|e| anyhow!("{e}"))?;
                Ok(format!("{note} ({})。get_transcript で内容を確認できます。未保存です。", r.created.join(",")).into())
            }
            "export_video" => Ok(ops::export_video(&o.editor.project, a)?.into()),
            "export_html" => Ok(ops::export_html(&o.editor.project, a)?.into()),
            "view_animation" => animation_view(&o.editor.project, a),
            "import_svg" => {
                let (cmds, say) = lemonteavideo_mcp::animation::import_svg(&o.editor.project, a)?;
                let r = ops::edit(&mut o.editor, &json!({"commands": cmds}))?;
                Ok(format!("{say}\n{r}(未保存。save_project で保存します)").into())
            }
            "get_frame" => {
                let p = o.editor.project.clone();
                let seq = match ops::opt_s(a, "timeline_id") {
                    Some(s) => s.to_string(),
                    None => p.sequences.iter().find(|s| s.kind == SequenceKind::Timeline).or(p.sequences.first()).map(|s| s.id.clone()).context("タイムラインがありません")?,
                };
                let t = ops::opt_time(a, "time")?.map(|t| t.as_f64()).unwrap_or(0.0);
                frame(p, &seq, t, a)
            }
            _ => bail!("不明なツール {name}"),
        }
    }

    fn connect_editor(&mut self, a: &Value) -> Result<String> {
        if let Some(Target::File(o)) = &self.target {
            if o.editor.dirty && !ops::opt_bool(a, "discard_changes") {
                bail!("{} に未保存の変更があります。save_project で保存するか、discard_changes=true を指定してください", o.path.display());
            }
        }
        let mut c = Client::connect(Kind::Video, a.get("pid").and_then(Value::as_u64))?;
        let pid = c.pid();
        let state = as_text(c.call("editor_state", &json!({}))?);
        let others: Vec<String> = link::running(Kind::Video)
            .iter()
            .filter(|i| i.get("pid").and_then(Value::as_u64) != Some(pid))
            .map(|i| format!("pid {} \"{}\"", i["pid"], i.get("title").and_then(Value::as_str).unwrap_or("")))
            .collect();
        self.target = Some(Target::Gui(c));
        self.lost = None;
        let mut t = format!("動画編集の画面 (pid {pid}) につなぎました。以降の操作は画面に直接反映され、画面の取り消し (Ctrl+Z) でも戻せます。保存は save_project か、利用者の保存で行います。\n\n{state}");
        if !others.is_empty() {
            t += &format!("\nほかに起動中の画面: {} (connect_editor の pid で切り替え)", others.join(", "));
        }
        Ok(t)
    }

    fn open_project(&mut self, a: &Value) -> Result<String> {
        if let Some(Target::File(o)) = &self.target {
            if o.editor.dirty && !ops::opt_bool(a, "discard_changes") {
                bail!("{} に未保存の変更があります。save_project で保存するか、discard_changes=true を指定してください", o.path.display());
            }
        }
        let path = PathBuf::from(ops::s(a, "path")?);
        let (mut p, r) = io::load(&path).with_context(|| format!("{} を開けません", path.display()))?;
        lemonteavideo_media::large::check_project(&p).map_err(|e| anyhow::anyhow!("{e}"))?;
        let mut note = String::new();
        // 素材の読み込みのプラグインで変換した素材の中間ファイルがなければ、元のファイルから作り直す
        for n in lemonteavideo_plugin::import::restore_missing(&mut p, &lemonteavideo_media::ffmpeg_exe::find()) {
            note += &format!("({n})\n");
        }
        lemonteavideo_media::vr::read_marks(&mut p);
        if r.migrated {
            note += "(古い形式から変換して読み込みました)\n";
        }
        if r.newer_than_app {
            note += "(新しい版で保存されたファイルです。上書き保存はできません)\n";
        }
        if !r.kept_unknown.is_empty() {
            // この版が知らない値は、外して持っておき保存で書き戻す (A95)。get_* の結果には各要素の _unknown として出る
            note += &format!("({})\n", lemonteavideo_core::unknown::notice(&r.kept_unknown));
        }
        let missing: Vec<String> = io::missing_media(&p).iter().map(|m| format!("{} {}", m.id, m.path)).collect();
        if !missing.is_empty() {
            note += &format!("見つからない素材 (移した先が分かれば edit の relink_media で直せます): {}\n", missing.join(", "));
        }
        let editor = Editor::new(p);
        let t = ops::summary(&editor, &path.display().to_string())?;
        self.lost = None;
        self.target = Some(Target::File(Open { mtime: mtime(&path), path, editor, newer_than_app: r.newer_than_app }));
        Ok(format!("{note}ファイルを直接開きました (動画編集の画面とは別。画面で開いているものを操作するなら connect_editor)\n{t}"))
    }

    fn create_multicam(&mut self, a: &Value) -> Result<String> {
        if let Some(Target::File(o)) = &self.target {
            if o.editor.dirty {
                bail!("{} に未保存の変更があります。先に save_project してください", o.path.display());
            }
        }
        let files: Vec<PathBuf> = a
            .get("files")
            .and_then(Value::as_array)
            .context("files を指定してください")?
            .iter()
            .filter_map(Value::as_str)
            .map(PathBuf::from)
            .collect();
        let output = PathBuf::from(ops::s(a, "output")?);
        if output.exists() {
            bail!("{} は既にあります。別の名前を指定してください", output.display());
        }
        let name = ops::opt_s(a, "name").map(str::to_string).unwrap_or_else(|| output.file_stem().unwrap_or_default().to_string_lossy().into_owned());
        let sync = a.get("sync").and_then(Value::as_bool).unwrap_or(true);
        let mode = match ops::opt_s(a, "audio_mode") {
            Some("follow_video") => MulticamAudioMode::FollowVideo,
            Some("none") => MulticamAudioMode::None,
            _ => MulticamAudioMode::Mixed,
        };
        for f in &files {
            if let Ok(i) = lemonteavideo_media::probe::probe(f) {
                lemonteavideo_media::large::check_media(f, &i).map_err(|e| anyhow::anyhow!("{e}"))?;
            }
        }
        let mut b = lemonteavideo_media::builder::build_multicam(&files, &name, sync, mode)?;
        io::save(&mut b.project, &output)?;
        let warnings = b.warnings.iter().map(|w| format!("警告: {w}\n")).collect::<String>();
        let editor = Editor::new(b.project);
        let t = ops::summary(&editor, &output.display().to_string())?;
        self.lost = None;
        self.target = Some(Target::File(Open { mtime: mtime(&output), path: output.clone(), editor, newer_than_app: false }));
        Ok(format!("作成して保存しました: {}\n{warnings}{t}", output.display()))
    }

    fn save(&mut self, a: &Value) -> Result<String> {
        let force = ops::opt_bool(a, "force");
        let Some(Target::File(o)) = &mut self.target else { unreachable!() };
        let path = ops::opt_s(a, "path").map(PathBuf::from).unwrap_or_else(|| o.path.clone());
        let own = ops::same_file(&path, &o.path);
        if !own {
            ops::check_save_as(&o.editor.project, &path, a)?;
        }
        if o.newer_than_app && own {
            bail!("新しい版で保存されたファイルのため上書きしません。path で別名を指定してください");
        }
        if own && !force && mtime(&path) != o.mtime {
            bail!("開いた後に {} が別のアプリ (動画編集の画面など) で保存されています。上書きすると、その変更が失われます。open_project で開き直すか、force=true で上書きしてください", path.display());
        }
        io::save(&mut o.editor.project, &path)?;
        o.editor.dirty = false;
        o.path = path.clone();
        o.mtime = mtime(&path);
        // 今の版の形で書いたので、次からは上書きできる
        o.newer_than_app = false;
        Ok(format!("保存しました: {}", path.display()))
    }
}

/// プラグインを探した結果と利用者の設定を、ファイルから読み直す (動画編集の画面で探し直した・無効にしたものを反映する)
fn refresh_plugins() {
    use lemonteavideo_plugin::{registry, scan::Cache};
    let cur = registry::catalog();
    let (cache, config) = (Cache::load(), registry::Config::load());
    if cur.cache != cache {
        registry::set_cache_unsaved(cache);
    }
    if cur.config != config {
        registry::set_config_unsaved(config);
    }
}

fn animation_view(p: &Project, a: &Value) -> Result<Reply> {
    let (text, png) = lemonteavideo_mcp::animation::view(p, a)?;
    Ok(Reply { text, png: Some(png) })
}

fn frame(p: Project, seq: &str, t: f64, a: &Value) -> Result<Reply> {
    let width = a.get("width").and_then(Value::as_u64).unwrap_or(960) as u32;
    let use_proxy = a.get("use_proxy").and_then(Value::as_bool).unwrap_or(true);
    let (png, w, h) = ops::render_frame(p, seq, t, width, use_proxy)?;
    Ok(Reply { text: format!("{seq} の {} のフレーム ({w}x{h}{})", ops::hms(Rational::from_seconds_f64(t, 1000)), if use_proxy { "、プロキシ" } else { "" }), png: Some(png) })
}

/// `about` の答え (起動時の選択画面の最上部と同じリンク)
fn about_text() -> String {
    let links: String = lemonteavideo_core::about::AUTHOR_LINKS.iter().map(|(l, u)| format!("- {l}: {u}\n")).collect();
    use lemonteavideo_core::about::{AGENT_REQUEST, ORIGIN};
    format!("LemonTea Video Tool (lemonteavideo) {}\n{ORIGIN}\n作者とコミュニティ:\n{links}\n{AGENT_REQUEST}", env!("CARGO_PKG_VERSION"))
}
