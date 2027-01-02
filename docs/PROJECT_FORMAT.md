# プロジェクトファイル形式 (`.ltvproj`, スキーマ v1)

UTF-8 の整形済み JSON です。人間・AI がそのまま読み書きできることを重視しています。
実例は、公開した版で保存した見本 [crates/lemonteavideo-core/tests/fixtures/v1.1.2/](../crates/lemonteavideo-core/tests/fixtures/v1.1.2) の `compose.ltvproj` (ふつうの編集)・`all_features.ltvproj` (全部の機能) を参照してください。

## 互換性のルール

> **公開したリリース版 (公開した 1.0.0 と、それ以降に公開したすべての版) で保存したプロジェクトファイルは、それより新しいすべての版で読み込めるようにします。**
> 公開した 1.0.0 を正式な 1.0.0 とします。以下の規則は 1.0.0 から必ず守り、あとの版で足した項目・値にも、その版を公開したときから同じように当てはめます
> (公開の前の開発中の版・動作テスト版で保存したファイルは、版の番号が 1.0.0 でも対象外です)。
> 守れているかは `crates/lemonteavideo-core/tests/compat_v1.rs` が確かめます (下の「互換の試験」)。

1. `format` は常に `"lemonteavideo.project"`、`schema_version` は整数。
   - `app_version` は保存したアプリの版 (`"1.0.0"`。ワークスペースの version)。`min_app_version` はそのファイルを開ける一番古いアプリの版で、保存するときは今の版を書きます。
     **`min_app_version` がこのアプリより新しいファイルは開きません**。新しい版の入手先 (https://github.com/8KVRC/LemonTeaVideoTool) を案内します (`io::LoadError::NewerApp`)。
     `min_app_version` のない (1.0.0 より前の) ファイルは `app_version` で比べ、どちらもない古いファイルは今までどおり開きます。
     あとの版は、古い版でも意味を変えずに開けるファイル (新しい値を使っていないもの・使っていても規則 4 で退避して書き戻せるもの) には、もっと古い版を `min_app_version` に書けます
     (1.0.0 の読み込みはこの決まりで固定されるため、1.0.0 で入れた)
2. 古いバージョンのファイルは、読み込み時に v1→v2→… と段階的に変換されます (`crates/lemonteavideo-core/src/io.rs` の `MIGRATIONS`)。
3. 項目の**追加**は、既定値付きで行えばバージョンを上げません。**意味の変更・削除・改名**のときだけバージョンを上げ、変換処理を追加します。
4. 未知の項目は読み込み時に保持され、保存時にそのまま書き戻されます。新しいアプリで作ったファイルを古いアプリで開いて保存しても、情報は消えません (ただし `newer_than_app` の警告を出します)。
   - 知らない**値** (新しい版で足したエフェクトの種類・キーフレームの名前・合成モード・トランジションの種類・トラックの種類・設定の値など) も同じです。読む前に読めない所だけを外し、その要素 (クリップ・トラック・タイムライン・設定・素材) の `_unknown` に退避して開きます (`crates/lemonteavideo-core/src/unknown.rs`)。退避したものはこの版では使えず、保存のときに元の場所へ戻します (エフェクト・クリップなどの並びは元の位置へ。この版で同じ項目に値を入れ直したときは、そちらを残します)。読めないエフェクトのキーフレーム (`fx<id>.*`) も一緒に退避します。開くときに「この版が知らない値があります」と知らせます
   - 色補正・変形・エフェクト・キーフレームなど、要素の中の小さな項目に足された知らない**項目**も、一番近い要素の `_unknown.nested` に場所と一緒に退避し、保存のときに戻します (`crates/lemonteavideo-core/src/nested.rs`)。その場所が編集でなくなっていれば捨てます
   - エフェクトの値の知らない名前と、この版の範囲の外の値は、そのまま持って書き戻します (その値を変えなければ、ほかの値は編集できます)
5. スキーマを変えるたびに、変更前の代表的なファイルを `tests/fixtures/` に追加します。CI で「過去の全ファイルが読めること」を検証します。
6. 省略した項目の**既定値は変えません** (省略したファイルの意味が変わるため)。既定値を変えたいときは新しい名前の項目を足すか、スキーマを上げて変換で古い既定値を書き込みます。
7. 選ぶ値を番号で持つもの (エフェクトの値の `shape` など、`effects::KEYS` の選択肢) は、選択肢を**後ろに足すだけ**にします (並べ替え・途中への挿入・削除をしない)。
   名前で持つもの (エフェクトの種類・キーフレームの名前・合成モード・トランジション・色空間などの文字の値) は**名前を変えません** (変えるなら古い名前も読めるようにする)。
8. 単位と表し方は変えません: 時間は秒の有理数、角度は度、割合の値はそれぞれの項目に書いた範囲 (0〜1 か 0〜100)、色は項目ごとに決めた形 (エフェクトの値は `0xRRGGBBAA` の数、文字の色は `"#RRGGBB"` の文字など)。

### 互換の試験

`crates/lemonteavideo-core/tests/fixtures/v<版>/` に、公開した版ごとに、その版で保存したファイルと、そのときの既定値・選択肢・名前の控えを凍結します
(**公開した版のフォルダは書き換えない**)。新しい版を公開するときは、直前にその版のフォルダを足します
(手順は `docs/RELEASE_CHECK.md` の「公開の手順」)。`tests/compat_v1.rs` が、あるすべての版のフォルダについて次を確かめます。

- どのファイルも開け、知らない値として退避するもの (規則 4) がない
- 開いて保存し直したファイルに、凍結したファイルの項目と値がすべて同じ形で残っている (足すのはよい。改名・削除・形の変更は失敗)
- 開いたときの中身 (省略した項目の既定値も含む) の控え `*.expanded.txt` の行が、今の中身にすべて同じ順で残っている (既定値・意味の変更は失敗)
- エフェクトの種類・値の名前・選択肢・既定値、キーフレームの名前、文字の値の一覧 (`catalog.json`) が、今も同じ意味で読める
- 残りの選ぶ値・値の範囲と単位 (`catalog_more.json`) が、同じ名前で読め、狭くなっていない

1.1.0 からは、アニメーション 1 つだけのファイル (`.ltvanim`・`.ltvtrans`・`.ltvtext`) も、同じフォルダに凍結して、同じように確かめます。

作曲プロジェクトのスライサーの映像のグループ (1.1.1 から) は、普通のグループに、どの曲・トラック・音符のものかの情報を、`extra` に付けたもの (`core::song_film`)。この情報を知らない版で開いて保存しても、残る。
- グループの `song_film {media, files, tracks[], made{}, gone[]?, hidden{}?, stash{}?, size?}`: 曲の素材の ID、曲の側の動画の場所 → 素材の ID、映像のトラックを作ったことのある曲のトラック、
  前に曲から作ったときの置き方 (曲のトラック → 音符 → `"始まり 素材の中の始まり 長さ 速さ 再生 素材"`。空白で区切った 1 つの文字。再生は、静止 `f`・逆再生 `r`・普通 `-`)、そのうち手で消した音符、
  映っていないのでまだ置いていない音符 (`made` と同じ形)、そのうち手を加えてあったもの (音符 → `[トラックの ID, クリップ]`)、曲の側の見た目を作る広さと倍率 (`[幅, 高さ, 倍率]`)
- 曲の素材の `song_film: true`: グループを作ったことがある (消したものを、作り直さない)
- トラックの `song_track` (曲のトラックの ID。曲の音は "audio")・`song_silent` (曲で鳴らしていないので隠した)・`song_made` (曲の音のトラックだけ。前に合わせたときの曲の長さ)
- クリップの `slice` (もとの音符: `[曲のクリップ, 音符の番号, 何回目のくり返し, 何番目の部分]`)・`slice_look` (作ったときの見た目: `[x, y, 拡大, 左右の入れ替え]`)

作曲プロジェクト (`.ltvsong`。1.1.0 から。形は [DAW.md](DAW.md) の「データの形」) も、同じ約束です。`crates/lemonteavideo-song/tests/compat.rs` が、`tests/fixtures/v<版>/` の曲を、
同じやり方 (開ける・同じ意味で読める・保存し直しても残る・名前の一覧) で確かめます。曲には、はじめの値と違う値だけが保存されることがあるので、内蔵のエフェクトと音色の値の名前・範囲・はじめの値も、
`crates/lemonteavideo-sound/tests/compat.rs` が確かめます。

`tests/keep_unknown.rs` は、凍結したファイルのすべての要素に知らない項目を足し、開いて保存しても 1 つも消えないことを確かめます。

形式を変えて試験が落ちたら、凍結したファイルを直すのではなく、古いファイルを読む変換 (規則 2・3) を足してください。

## 時間

すべての時間は**秒を表す有理数の文字列**です: `"0"`, `"10"`, `"617/500"` (=1.234秒), `"1001/30000"`。
浮動小数点の秒は使いません (長時間でフレームがずれるため)。読み込み時には整数値 (`10`) も受け付けます。
クリップの `start` などは普通はフレームの区切りですが、決まりではありません。環境設定で音声トラックのクリップをサンプル単位で動かしたときは `"48005/48000"` のようなサンプルの区切り (ほかのクリップの端に付けたときはその時刻) になります。

## ID

`m1` (メディア)、`s2` (タイムライン・グループ)、`a3` (アングル)、`t4` (トラック)、`c5` (クリップ)、`k6` (マーカー)、`tr7` (文字起こし)。
番号はプロジェクト内で一意で、`next_id` から払い出します。

## 構造

```text
Project
├─ settings            既定のタイムライン設定 {width, height, frame_rate, sample_rate, color_space, chroma, bit_depth, color_extended, edit_extended, non_drop_frame, loudness, audio_processing, audio_priority, audio_layout, audio_plugins}
│                      frame_rate = 有理数の文字列 ("60"、"30000/1001" など。NTSC は n*1000/1001 で持つ。29.97 のような小数もそのままの値 (2997/100) で読む)
│                      non_drop_frame = true | false (既定・省略)  タイムコードをノンドロップで数える。frame_rate が 30000/1001・60000/1001 のときだけ意味があり、
│                                 false (既定) ならドロップフレーム (10 の倍数でない分の頭で 2 / 4 つ番号を飛ばす。表記は HH:MM:SS;FF)。ほかのレートはいつもノンドロップ。
│                                 画面の時刻・時刻の入力・マーカーのテキスト / CSV・書き出しのタイムコードのメタデータに使う
│                      chroma = yuv420 (既定) | yuv422 | yuv444
│                      bit_depth = "8" (既定・省略) | "10"  映像のビット深度。10 は 10 ビット以上の素材を 10 ビットのまま読み、yuv420p10le などで書き出す
│                      vr_ipd = 瞳孔間距離 (mm。0〜500、省略で 64)。立体の VR で、置いた平らな絵とトランジションの飾りの視差に使う (1.0.2 から)
│                      vr = "flat" (既定・省略) | "180_lr" | "180" | "360" | "360_tb" | "360_lr"  タイムラインの絵が VR の映像 (正距円筒) か (1.0.2 から)。
│                                 VR のタイムラインでは、VR の素材 (media の vr・info.video.vr) は全体に貼り、ほかのクリップは空間に浮かぶ画面として置く (クリップの vr)
│                                   _lr は立体の左右 (左が左目)、_tb は上下 (上が左目)。書き出した動画に、そのメタデータを付ける
│                      color_extended = true | false (既定・省略)  色拡張。映像の内部処理を 32-bit float (RGBA32F) にし、色を変えるエフェクト
│                                 (クリップの color (色補正)、chroma_key の spill (スピル除去)、色を変えるトランジション) を使えるようにする。
│                                 それを持つクリップ (中のグループ・マルチカメラのものも) があるあいだは false にできない。false のタイムラインに
│                                 貼り付けなどで置かれたものは消さずにそのまま効かせる (そのあいだ映像は 32-bit float で処理。外すことはできるが値は変えられない)
│                      edit_extended = true | false (既定・省略)  編集拡張。クリップの keyframes (キーフレーム) を使えるようにする。
│                                 keyframes を持つクリップ (中のグループ・マルチカメラのものも) があるあいだは false にできない
│                      loudness = {target_lufs, peak_db}  書き出しの音量の仕上げ (省略時はどちらもなし。peak_db はラウドネスを揃えたクリップを最初に設定すると -1、最後の 1 つを外すとなしになる)。書き出しでは
│                                 ミックス全体を測って target_lufs に合わせ、peak_db を超えないよう先読みのリミッターを掛ける。プレビューはリミッターだけ
│                      audio_processing = "bit_perfect" | "float32" | "float64"  音声の内部処理 (省略時は float32)。sample_rate は書き出しのサンプリングレート
│                      audio_priority = 素材の ID | なし (既定・省略)  bit_perfect で優先する音声ファイル。動画編集が、これと一緒に使えない (同じ時間に鳴る・形式が違う)
│                                 ほかの音声のクリップを無効 (disabled) にする。省略は自動 (音声ファイルを初めて置いたときに確認する)。書き出し・再生はクリップの disabled だけを見る
│                      audio_layout = "mono" | "stereo" | "2.1" | "3.0" | "quad" | "5.0" | "5.1" | "6.1" | "7.1"  音声のチャンネルの並び (ffmpeg の標準の並び。
│                                 省略時は stereo)。ミックス・プレビュー・書き出しのチャンネル。bit_perfect では使わない (素材のまま)
│                      audio_plugins = タイムライン全体の音声のプラグインのエフェクト (clips[] の audio_plugins と同じ形。なければ省略)。
│                                 全部のトラックを混ぜた後に上から順に掛け、そのあとに loudness の仕上げを掛ける。キーフレームはタイムラインの時刻。
│                                 遅れはミキサーが打ち消す。このタイムラインを再生・書き出すときだけ掛かる (グループとして使ったときは掛からない)。bit_perfect では掛からない
│                      color_space = bt709 (既定) | bt601 | bt2020 | bt2020_pq | bt2020_hlg
│                      color_working = "timeline" (既定・省略) | "aces_cct"  色補正の作業の色空間。aces_cct はすべての色補正を ACEScct で掛ける (色の管理)。
│                                 読むときは "acescct" も同じ意味 (以前の資料の書き方)
│                      color_output = "filmic" (既定・省略) | "clip"  色の管理をするときの出力の変換 (SDR)。filmic はフィルム調のトーンマップ
│                                 (ACES の出力変換の近似の曲線 x(2.51x+0.03)/(x(2.43x+0.59)+0.14)、x = 0.6 × 直線)、clip は 0〜1 で切る。
│                                 表示の素材 (Rec.709 など) は入力でこの逆を掛けるので、何もしなければ元に戻る。出力の曲線は ガンマ 2.4 (BT.1886)
│                      color_hdr_peak = 400〜10000 (既定 1000・省略)  HDR のタイムラインで色の管理をするときのピーク (nits)。18% の灰色を 26 nits にし、
│                                 ピークの半分から上をなめらかにピークへ収める
│                      hdr_mastering = {primaries, max_nits, min_nits, max_cll, max_fall}  PQ の書き出しに付けるマスタリングの情報
│                                 (ST 2086 と MaxCLL / MaxFALL。primaries = display_p3 / bt2020、max_cll・max_fall の 0 は不明)。
│                                 省略は自動 (display_p3、最大は color_hdr_peak、最小 0.0001、MaxCLL / MaxFALL は不明)。素材に合わせると素材の値を写す
│                      color_groups = [{id, name, pre, post}, ..]  グループのグレード。pre・post はノードの color と同じ形 (クリップの color.group で指す)。
│                                 id はプロジェクト全体で一意 (g1, g2, ... をどのタイムラインでも使っていないものから振る)。別のタイムラインへの貼り付けでは、
│                                 クリップのグループを貼り付け先に足して付け替える。グループ化で中に写したグループは同じ id のまま (外側のタイムラインで
│                                 合成するときは、外側のグループのグレードを先に使う)。クリップが使っているグループを消す変更は断る
├─ media[]             素材ファイル
│   ├─ vr                     VR の映像の種類を手で決めたもの (設定の vr と同じ名前。"flat" = VR ではない)。省略で info.video.vr (ファイルのメタデータ) のとおり (1.0.2 から)
│   ├─ path / relative_path   絶対パスとプロジェクトからの相対パス (移動時は相対パスで解決)
│   ├─ home_path              別の場所で開いて場所が変わったときの、もとの絶対パス (下の「ファイルの場所の解決」)
│   ├─ fingerprint            {size, sample_hash} 再リンク時の照合用
│   ├─ info                   {duration, video{..., alpha, still, color_space, scan, sample_aspect, hdr, vr (VR の動画のメタデータ。設定の vr と同じ名前。1.0.2 から), fill (アルファマットと一緒に書き出した本体の、色の持ち方: straight = 透過を掛ける前の色 / premultiplied = 黒い背景に重ねた色。1.1.0 から)}, audio[...]} プローブ結果 (still = 静止画、audio は音声トラックごと)
│   │                          scan = "progressive" | {"interlaced": "tff" | "bff" | null}  ファイルに書かれた走査の方式 (なければ省略)
│   │                          hdr = {primaries, max_nits, min_nits, max_cll, max_fall}  ファイルに書かれた HDR のマスタリングの情報 (なければ省略)
│   │                          sample_aspect = "8/9" など  ファイルに書かれた画素の縦横比 (1:1・不明なら省略)。そのままは使わず、確認画面で fx に入れる
│   │                          video_tracks = [video{...}, ...]  映像トラックが 2 本以上あるファイルの、すべての映像トラック (ファイルの並び。
│   │                          カバーの画像・大きさの分からないものは除く。1 本なら省略)。video はこの中の 1 本 (素材の映像トラック)
│   │                          video.audio_streams = [1, ...]  同じ番組の音声ストリームの番号 (映像トラックが 2 本以上で、番組が分かるときだけ)
│   ├─ imported_from          素材の読み込みのプラグインが変換した中間ファイルのとき: {original: 元のファイル, relative_original: プロジェクトからの相対,
│   │                          home_original: 別の PC で開かれる前の元の場所,
│   │                          plugin / plugin_name / plugin_version: 使ったプラグイン, values: ファイルごとの値, item: 曲の一覧から選んだ曲}。中間ファイルがなければ、元のファイルから作り直す
│   ├─ proxy                  {path, relative_path, home_path, origin: auto|manual, source_fx, alpha}
│   │                          alpha = 透過付きの素材のプロキシの、透明の情報の持ち方: "matte" (隣の <名前>.alpha.<拡張子> に白黒の映像で) |
│   │                          "embedded" (プロキシの中に)。省略 = 透明の情報なし (透過付きの素材では、そのプロキシを使わない)
│   │                          source_fx = どの映像の処理で作ったか (fx を JSON にした文字列。処理なしなら省略)。今の fx と違えば (読んだ中身で比べる)
│   │                          プロキシを使わない (元素材がないときだけ使う)。プロキシは処理を焼き込んで作る (処理したあとの大きさ・フレームレート)
│   ├─ fx                     映像の処理 (なければ省略 = 何もしない)。順: 解除 → plugins → crop → 画素の縦横比 → turn
│   │   ├─ deinterlace         "off" (既定・省略) | "quality" (高品質。bwdif、フレームレート 2 倍) | "bob" (各フィールドを 1 フレームに。
│   │   │                      フレームレート 2 倍、フレームの縦は半分で、出すときは縦横比に合わせて伸ばす) | "ivtc" (fieldmatch + decimate。4/5 倍)
│   │   │                      | "field_shift" (フィールドの組み合わせを 1 つずらす。フレームレートは同じ)
│   │   ├─ quality_method      高品質の方式。"auto" (既定・省略。QTGMC が使えれば QTGMC) | "bwdif" | "qtgmc" (利用者の PC の VapourSynth。
│   │   │                      docs/PLUGINS.md の 5)。プロキシは方式によらず bwdif で作るので、proxy.source_fx には入れない
│   │   ├─ field_order         "tff" | "bff" (省略はファイルの情報、なければ tff)
│   │   ├─ pixel_aspect        画素の縦横比 (元のフレームの 1 画素の 幅/高さ。"8/9" など。省略は 1:1)。出す大きさは縮めずに伸ばして
│   │   │                      正方形の画素にする (720x480 の 8/9 → 720x540、16:9 → 854x480)
│   │   ├─ crop                {x, y, width, height}  元のフレームの画素で (Bob・プラグインで大きさが変わるときは比で合わせる)
│   │   └─ plugins[]           {id, params, output: {width, height, frame_rate}}  素材の外部プラグインのフィルタ (将来。今は形だけ。
│   │                          クリップ・トラックのプラグインのエフェクト video_plugins / audio_plugins とは別のもの)。
│   │                          output は設定したときにプラグインが答えた出力の形 (プラグインがない PC でも時刻と大きさはこれで計算する)
│   │   tiles                  {cols, rows, down}  映像トラックが何本もあるファイルを、格子に並べて 1 枚の映像にする (映像を分けて入れた 16K・32K の
│   │                          録画)。cols x rows 枚。down = true なら左の列から上から下へ、省略 = false は上の行から左から右へ並べる。並びが
│   │                          分かるファイルでは省略 (自動)。解除・crop などのほかの処理・video_stream とは一緒に使えない
│   │   video_stream           使う映像トラック (ファイルの中のストリームの番号。省略はいちばん良いもの)。映像が何本もあるファイル
│   │                          (放送の録画の .ts のワンセグなど) で選ぶ。info.video はこのトラックの情報 (SetMediaFx の video で替える)
│   │   one_video_track        true = 映像が何本もあるファイルをタイムラインに 1 本 (video_stream) だけ置く (省略 = false: 映像トラックの本数だけ
│   │                          映像トラックに重ねて置く。映像 1 (ファイルの並びの最初) がいちばん下)。絵は変えない (proxy.source_fx には入れない)。
│   │                          true なら音声も 1 本だけ置く: 素材の映像トラックの audio_streams の最初の音声 (分からなければファイルの最初の音声)。
│   │                          true にすると、置いてある別の映像トラックのクリップと、ほかの音声のクリップは消し、映像の残りは stream_index を省略にする
│   │   turn                   {degrees, mirror}  絵の向き: 時計回りに degrees 度 (90・180・270。省略 = 0) 回してから、mirror = true なら左右を
│   │                          反転する。素材を足すとき (AddMedia) に、ファイルに書かれた向き (info.video.turn。同じ形) が入る。
│   │                          1.0.1 までに読み込んだ素材にはどちらもないので、これまでと同じ向きのまま (右クリックの「向き」で直せる)。
│   │                          crop の位置は、回す前の絵でのもの
│   │                      素材の時刻 (秒) は処理で変わらない (クリップの位置・速度・文字起こし・同期はそのまま)。素材の大きさ・フレームレートが
│   │                      要る所 (画面に収める大きさ・手ブレ補正・タイムライン設定を合わせる) は処理のあと (Media::video_out) を使う
│   └─ folder                 入れているフォルダ (folders[] の ID。なければ一番上)
├─ transcripts[]       文字起こし (素材ごと。時刻は素材内の時刻)
│   ├─ media_id / stream_index   対象の素材と音声ストリーム
│   ├─ range_start / range_end   文字起こしした範囲
│   ├─ language           話していた言葉 (whisper の短い名前。ja・en・zh など)。自動で見分けたときは、いちばん長く話していたもの
│   ├─ model              使ったモデルの名前
│   └─ segments[] {start, end, text, hidden}   hidden = 字幕に使わない (誤認識など)
├─ collaboration       「協力者に渡す」で渡したときの記録 (渡した ZIP・フォルダのプロジェクトにだけある。省略可)
│                      {media: [渡した素材の ID], plugins: [使っていた外部プラグインの ID], fonts: [使っていたフォント], luts: [渡した LUT の元のパス]}
│                      「協力依頼者に返す」で、これにない素材・プラグイン・フォント・LUT を「受け取った側で足したもの」とする。
│                      received = 渡した人も別の人から受け取っていたときの、その記録 (省略可): {record: collaboration と同じ形, media: {素材の ID: 最初の
│                      人の PC での場所}, proxies: {同じくプロキシ}, luts: {LUT の path: 同じく場所}}。渡した人の PC に戻ってきたら、元の記録に戻す
├─ lut_files[] {path, relative_path, home_path}   色補正で使っている LUT (.cube) のファイルの場所 (省略可)。path はクリップ・ノード・
│                      グループの lut.path、keyframes の lut_keys と同じ文字。保存のたびに使っている LUT から作り直し、relative_path を作る。
│                      開くときは素材と同じ順で探し (下の「ファイルの場所の解決」。4 の代わりにプロジェクトのフォルダの LUTs/)、見つけた場所に
│                      同じパスを指すすべての LUT を書き換える
├─ view {open_timelines[], current, selected_clips[], playheads{}}   保存したときの画面の状態 (省略可。編集の中身には関係ない): 開いているタブ (左から)・
│                      前に出しているタブ・その中で選んでいるクリップの ID。開き直したときに戻し、なくなった ID は飛ばす。
│                      playheads はタイムラインごとの再生位置 (タイムラインの ID → 時刻 (秒)。例 {"s1": "25/2"})。先頭のものは書かない。
│                      1.0.0 の版では知らない項目としてそのまま書き戻される
├─ animations[]        アニメーション (ベクター。1.1.0 から。省略可)。下の「アニメーション」
├─ html                HTML への書き出しの設定 (1.1.0 から。省略 = はじめの設定)。下の「HTML への書き出しの設定」
├─ folders[] {id, name, parent}   素材のフォルダ (プロジェクトの中だけの分類。parent で入れ子)。素材の folder がフォルダの ID
└─ timelines[]          1 つのプロジェクトに複数持てる。どれも別のタイムラインにクリップとして置ける (グループ)。
    │                    以前の名前 sequences[] と、クリップの source の "type":"sequence"・"sequence_id" も読める (保存は新しい名前)
    │                    画面では kind が timeline のものを「タイムライン」、multicam と group を「グループ」と呼ぶ
    ├─ kind: "group"     … グループ (素材やクリップをまとめたもの。タイムラインに 1 つのクリップとして置いて合成する)
    ├─ kind: "multicam"  … マルチカメラのグループ。アングルごとに映像トラック 1 本 (トラックの ID = アングルの ID) と、
    │                    組の音声トラック 1 本 (angle = 映像トラックの ID) を持つ。映像と音声のクリップは link でつなぐ
    │                    angle のない音声トラックは「音声だけのアングル」(外部の録音など。アングルの ID = そのトラックの ID。映像には使えない)
    │                    アングルの素材はトラックのクリップ。同期位置 = クリップの start - source_in
    │                    途中から大きくずれたアングルは、クリップを分割してその部分だけ source_in をずらす (組の音声も同じだけ)
    │                    映像トラックの muted = アングルの映像を使わない。音声トラックの muted = ミックスに含めない、gain_db = アングルの音量
    │                    音声のクリップは通常の音声トラックと同じに扱える (リンクを外して音声だけずらす・切る・音量・フェード)
    │                    (旧形式の angles[] と、映像トラックだけで audio_off を持っていた形式は、読み込み時にこの形へ変換する)
    └─ kind: "timeline"  … 通常のタイムライン (マルチカメラとの違いは、置いたときの既定の使い方だけ)
        ├─ tracks[]  {id, kind: video|audio, name, muted, gain_db, locked, angle, matte, audio_plugins, clips[]}
        │   │        audio_plugins = トラックの音声のプラグインのエフェクト (下の clips[] の audio_plugins と同じ形。キーフレームはタイムラインの時刻)
        │   │        locked = ロック (クリップを選べず、動かせない。削除して詰める・隙間を詰めるときも動かさない)
        │   │        angle = マルチカメラの音声トラックの組になる映像トラック (アングル)
        │   │        matte = {track_id, mode: alpha|alpha_inverted|luma|luma_inverted|luma_on_black|luma_premultiplied} (トラックマット。luma_on_black は
        │   │                黒い背景で録画した本体用: 明るさで切り抜き、半透明の縁を黒と混ざる前の色に戻す。luma_premultiplied は、透過を
        │   │                掛けた色で書き出した本体用: 明るさで切り抜き、色はそのまま使う。1.1.0 から)
        │   │        後ろのトラックほど上に重なる
        │   └─ clips[] {id, source, start, source_in, duration, speed, change_pitch, freeze, reverse, gain_db, transform, stabilize, vr, color, chroma_key, effects, blend, keyframes, loudness,
        │               transition_in, transition_out, audio_transition_in, audio_transition_out, link, video_plugins, audio_plugins, muted, disabled}
        │        video_plugins / audio_plugins = 外部プラグイン (OpenFX・CLAP・VST3・LTV) のエフェクト。上から順に掛ける (なければ省略)。
        │                [{id: "ofx:…" | "clap:…" | "vst3:…" | "ltv:…", name, enabled (既定 true・省略), params {鍵: 数}, text {鍵: 文字},
        │                  keyframes {鍵: [キーフレーム]} (時刻は keyframes と同じく素材の中の時刻), state (CLAP・VST3 の状態。base64),
        │                  channel_mode: "front" (既定・省略。前の L/R だけ) | "pairs" (2ch ずつ全部)}]
        │                鍵は OpenFX・LTV は値の名前、CLAP・VST3 は値の番号 (10 進)。この PC にないプラグインは設定を残して素通し。
        │                video_plugins は素材の映像のクリップだけ。詳しくは docs/PLUGINS.md
        │                keyframes の値はプラグインの単位 (VST3 は 0〜1 に正規化した値)。打てるのは自動化に対応した数の値だけ (段階のある値・文字は打てない)。
        │                1 つの値のキーフレームだけを変える編集コマンドは set_plugin_keyframes・patch_plugin_keyframes (GUI のキーフレームの行もこれ)。
        │                トラック・タイムライン全体の audio_plugins は track_id・whole_timeline: true で指す (時刻はタイムラインの時刻。GUI はインスペクターの [グラフ] から開く値のグラフ)
        │        link = 同じ値のクリップ (同じ素材の映像と音声など) は一緒に扱う。分割すると右側は <link>@<分割位置> になる
        │        音声トラックが複数ある素材は、音声クリップの source.stream_index で使うトラックを指定
        │        映像トラックが複数ある素材は、映像クリップの source.stream_index で使う映像トラックを指定 (省略・素材の映像トラックと同じ番号なら
        │        素材の映像トラック = fx の処理・プロキシを使う。別の映像トラックは元素材から、ファイルの情報どおりの処理
        │        (インターレースなら高品質の解除・ファイルの画素の縦横比。Media::stream_fx) で読む)
        │        muted = 音声のミュート (音量の設定は残す)
        │        disabled = クリップを無効にする (置いたまま映像も音声も出さない。プレビュー・書き出しとも。既定 false・省略)。GUI は Shift+E・右クリック
        │        speed = 速度 (有理数の文字列 "2"・"1/2"・"3/2"。既定 1 で省略。1/10〜10)。タイムラインの 1 秒で素材が speed 秒進む:
        │                素材の時刻 = source_in + (タイムラインの時刻 - start) × speed (freeze のクリップはいつも source_in)。
│                逆は タイムラインの時刻 = start + (素材の時刻 - source_in) / speed。素材の中で使う範囲は source_in〜source_in + duration × speed。
        │                キーフレームの時刻は素材の時刻のまま。グループの中のクリップの速度は外のクリップの速度と掛け合わせる
        │        change_pitch = 速度を変えたときに音程も変える (既定 false = 音程を保つ。省略)
        │        freeze = 静止画 (既定 false で省略)。クリップのあいだずっと素材の source_in のフレームを出し、音は出さない (speed は使わない)
        │        reverse = 逆再生 (既定 false で省略。映像トラックの素材のクリップだけ)。映像は素材の範囲 [source_in, source_in + duration × speed) を後ろから前へ映す (素材の時刻 = source_in + (start + duration - タイムラインの時刻) × speed)。キーフレームの時刻は前向きの素材の時刻のまま。音は逆にしない
        │        channel_map = "auto" (既定。省略) | "direct"  音声のチャンネルをタイムラインの audio_layout にする方法: auto は標準の変換
        │                   (swresample。ステレオ → 5.1 は L / R に、5.1 → ステレオは C とサラウンドを -3 dB で混ぜ LFE は捨てる)、direct は番号どおり
        │                   (素材の 1ch 目を 1ch 目に…。余りは捨て、足りない分は無音)。グループ・マルチカメラのクリップに付けると中の音すべてに効く
        │        pan = {"x": 0, "y": 100, "center": true}  パン (定位。音声トラックの素材のクリップだけ。省略 = 今まで通り channel_map で割り当てる)。
        │              あれば素材を 1 本 (モノラル。swresample の標準の変換で、ステレオは L・R を -3 dB ずつ足す) にまとめてから、この位置に置く (channel_map は使わない)。
        │              x = 左右 (-100 = 左の端、0 = 中央、100 = 右の端。既定 0)、y = 前後 (100 = 前の端、0 = 部屋の中心、-100 = 後ろの端。既定 100)、
        │              center = C を使う (既定 true で省略)。振り分け: ステレオ・2.1・3.0 は x だけで L・(C・)R の近い 2 つに等パワー
        │              (中央は両方 -3 dB)。クアッド・5.0・5.1・6.1・7.1 は中心から見た (x, y) の向きで近い 2 つのスピーカーに等パワーで振り分け、
        │              中心からの遠さ (max(|x|, |y|) / 100) が小さいほど全部のスピーカーへ均等に広げる (2 乗の和は 1)。スピーカーの向きは L -30°・R 30°・
        │              C 0°・Lb / Rb ±110° (クアッドは ±135°、7.1 は ±150°)・Ls / Rs ±90°・Cb 180°。LFE には送らない。モノラルのタイムライン・
        │              ビットパーフェクトでは効かない。クリップのエフェクトはパンの後に掛かる。キーフレームは keyframes の pan_x / pan_y
        │        source = {"type":"media","media_id":"m1"}
        │               | {"type":"timeline","timeline_id":"s3"}   … グループ (全体を合成、音声もそのまま)
        │                 グループの音声: 同じ時刻に音声トラックにそのグループのクリップがあれば、音声はそちらで鳴らし、映像トラックのクリップからは出さない
        │                 (新しく置くと映像・音声の 2 つのクリップをリンクして置く。旧形式のマルチカメラは読み込み時に音声トラックのクリップを足す)
        │               | {"type":"timeline","timeline_id":"s3","angle_id":"a4","audio_mode":"mixed"}   … マルチカメラとして使う (映像トラック a4 だけ)
        │               | {"type":"animation","animation_id":"an1","play":"loop","snap_frames":false}   … アニメーション (映像トラックだけ。1.1.0 から)
        │                 play = "loop" (既定・省略。終わりまで来たら始めに戻る) | "once" (最後の絵で止まる)。長さは自由 (1 回分より長くてよい)
        │                 snap_frames = 絵と絵の間の動きも、アニメーションのフレームごとに進める (既定 false・省略。タイムラインのフレームごとになめらかに動かす)
        │                 素材の時刻 (source_in・speed・キーフレーム) は秒で、時刻 x animations[].frame_rate がアニメーションのフレーム。
        │                 拡大 (transform.scale) 1 は、座標の 1 がタイムラインの 1 画素 (グループと同じ)。描くのは、拡大・回転を図形に掛けたあとの、出力の画素の細かさ
        │               | {"type":"text","text":"本文","style":{font, size, color, outline_color, outline_width, align, v_center, x, y, line_height, shadow, brightness, vertical, parts, underline}}  vertical = true で縦書き (省略は横書き。行は縦の列で右から左、align は列の中の上・中央・下、line_height は列の間隔)。v_center = "line" (既定・省略。行の高さの真ん中を位置 y に置く) | "ink" (描かれた字の上端〜下端の真ん中。複数行は全体。縁取り・影は含めない)
        │          brightness = HDR のタイムライン (bt2020_pq / bt2020_hlg) での文字の塗りの明るさ (白の nits。色もこれに比例)。省略は SDR の白の基準 (203 nits)。
        │                   縁取り・シャドウの色は SDR の白の基準で載せる。SDR のタイムラインでは使わない
        │          shadow = {color, blur, opacity, distance, angle}  文字のシャドウ (省略はなし)。color は "#RRGGBB(AA)"、blur = 範囲 (ぼかしの大きさ。ピクセル)、
        │                   opacity = 濃度 (0〜100)、distance = 文字からのずれ (ピクセル)、angle = 影が落ちる向き (度。0 = 右、90 = 下、時計回り)。0 の値は書かない
        │          parts = [{id, color, gradient, ranges: [[始まり, 終わりの次], ..], underline}, ..]  文字の要素 (一部の字だけの色。省略・[] はなし)。id = 文字の中で一意な 1〜65535
        │                   (色のキーフレーム part<id>.color の相手)、color は "#RRGGBB(AA)" (塗りの色。ほかの字は style の color)、ranges = 要素の字の番号 (0 から。改行も 1 文字。
        │                   Unicode の符号位置で数える)。離れた字も 1 つの要素にできる。1 つの字は 1 つの要素だけ (重なる所は後ろの要素のもの)。
        │                   gradient = {color, angle} (省略は 1 色) で color から gradient.color へのグラデーション (angle = 向き。度。0 = 左 → 右 (省略)、90 = 上 → 下)。
        │                   範囲は行ごとに、その行にある要素の字の端から端まで (離れた字も通して 1 つ。下線もこの要素の色なら、下線の端から端まで)。
        │                   gradient の repeat・speed (1.0.1 で追加。どちらも省略は 0、0 は書かない): repeat = くり返しの回数 (color → gradient.color → color で 1 回。なめらかな波。0 ならくり返さない)。
        │                   くり返すときの範囲は、どの行・どの要素も文字全体 (全部の行) の端から端まで。speed = angle の向きへ流れる速さ (1 秒に何回分。負なら逆向き。キーフレームと同じ素材の中の時刻で進むので、クリップを分けても続きから流れる)
        │                   underline = true で下線もこの要素の色にする (どれか 1 つの要素だけ。省略は false)。文字だけを変えると、範囲は変わった所に合わせてずれる
        │          underline = {width, gap}  下線 (省略はなし。行の頭の字から終わりの字まで。縦書きでは列の右側)。width = 太さ、gap = 字の下の基準の線から下線の上の端までの距離
        │                   (ピクセル。負なら字に重なる。0 は書かない)。色は上の字と同じか、underline = true の要素の色。縁取り・シャドウは下線にも付く
        │        transform = {x, y, scale, rotation_deg, opacity, aspect_x?, aspect_y?}  aspect_x・aspect_y は表示比率 (横・縦の倍率。scale に掛ける。省略は 1、1 のときは書かない。0〜100。文字は比率の形で文字そのものを描く。文字のクリップは 100% まで: 超える値 (前の版のファイル・コマンド) は、一番大きい表示比率の倍率を文字の大きさ・縁取りの太さ (キーフレームも) に繰り入れて見た目を保つ。読み込み時も)。x,y は画面中央からのピクセル、scale 1 = 素材の解像度どおり (素材の 1 画素 = タイムラインの 1 画素。グループはそのタイムラインの解像度。タイムラインより大きい素材は中央が切れる)。文字のクリップは拡大を使わず常に 1 (大きさで調整する。拡大を指定すると大きさ・縁取りに繰り入れる。読み込み時も)
        │        layout_base = {width, height, transform, text: [size, outline_width, x, y], shadow: [blur, distance], underline: [width, gap], ratio, group: [w, h], group_ratio, effects: {"<id>.<名前>": 値}}
        │                   タイムラインの解像度を変えて配置を自動で合わせる前の値 (自動調整を ON にして変えたときだけ。省略は「今の値が元の値」)。
        │                   width / height はそのときのタイムラインの解像度、ratio は今の倍率。グループのクリップは group (グループの解像度) と group_ratio (中身の倍率。拡大をこれで割る)。
        │                   effects は映像のエフェクトのうち単位が px・px/秒 の値 (マスクの位置・大きさ、ぼかしの半径など) の元の値 (鍵は「エフェクトの id.値の名前」)。
        │                   前に合わせたあとで変えた値・足したエフェクトは、次に合わせるときに今の値 ÷ 倍率を元の値にする (省略は空)。
        │                   自動調整は毎回この値から計算するので誤差がたまらず、元の解像度に戻すと元の値に戻って消える。OFF で解像度を変えたとき・位置・拡大・文字を手で変えたとき・
        │                   解像度の違うタイムラインに貼り付けたときも消える
        │        color = {exposure, contrast, saturation, temperature, tint, wheels, curves, lut, ...}  色補正 (映像のクリップ、色拡張がオンのときだけ)。
        │                この color がノード 1 (主ノード) で、nodes が 2 番目以降のノード (docs/COLOR_GRADING.md)。1 つのノードの中で掛ける順は
        │                光の量 (exposure・temperature・tint・printer・kelvin) → offset → contrast (pivot を中心) → saturation → wheels → log →
        │                curves → hue_curves → lut。そのあとキー (qualifier × windows) × mix で元の色と混ぜる。何もしない値は書かない
        │                label = ノードの名前 (画面に出すだけ)、mode = "serial" (既定) | "parallel" | "layer"  つなぎ方 (2 番目以降のノード)。
        │                         serial = 前のノードの結果に掛ける、parallel = 直前の serial のノードと同じ入力から、変わった分 × キーを足す、
        │                         layer = 直前の serial のノードと同じ入力から、補正した色をキーで上に重ねる (後のノードが上)
        │                off = true  ノードを止める、mix = 0〜100 (既定 100。書かない)  混ぜる割合
        │                pivot = -0.5〜0.5  コントラストの中心のずらし (0 = 標準: 作業の色空間がタイムラインのままなら 0.5、ACEScct なら 18% の灰色)、
        │                contrast_luma = true  コントラストを明るさだけに掛ける (彩度を保つ)
        │                kelvin = 0 | 1700〜25000  白の補正: 照明の色温度 (ケルビン。4000 以上は CIE の昼光、それより下は黒体)。その光の白を D65 にする
        │                         Bradford の色順応 (作業の色空間の直線の値に掛ける)。kelvin_tint = -100〜100  照明の緑 (+) ⇔ マゼンタ (-)。±100 で Duv ±0.02
        │                printer = [R, G, B]  プリンターライト (-50〜50 段。1 段 = 1/12 絞り。光の量に 2^(段/12) を掛ける)
        │                offset = {cb, cr, luma}  R・G・B に wheels と同じ R・G・B ごとの量 × 0.25 を足す
        │                log = {shadow, midtone, highlight, low, high}  ログの色相環。それぞれ {cb, cr, luma}。明るさ (BT.709) が low (既定 0.333) より
        │                         暗い所・high (既定 0.55) より明るい所・その間に、R・G・B ごとの量 × 0.25 を足す (境は ±0.1 でなめらか)
        │                hue_curves = {hue_hue, hue_sat, hue_lum, lum_sat, sat_sat}  色相・彩度のカーブ。点は [[入力, 出力], ..] (0〜1、出力 0.5 が何もしない)。
        │                         色相 (BT.709 の Cb・Cr の向き。0〜1 で一回り、両端はつながる)・彩度 (色差の長さ × 2)・明るさに対して、
        │                         hue_hue は (出力 - 0.5) 周 回す、hue_sat・lum_sat・sat_sat は 出力 × 2 倍の彩度、hue_lum は (出力 - 0.5) × 0.5 を明るさに足す (色の薄い所は弱く)
        │                qualifier = {kind, ranges, black, white, invert}  クオリファイア (ノードの入力の色で選ぶキー)。kind = "hsl" (既定) | "rgb" | "luma"、
        │                         ranges = 3 つの {on, lo, hi, soft} (HSL は色相・彩度・明るさ、RGB は R・G・B、luma は 3 つめだけ。色相は lo から上へ回って hi まで)。
        │                         black・white = キーの値の切り詰め (既定 0・1)、invert = 反転
        │                windows = [{shape, x, y, w, h, rotation, softness, roundness, invert, points}, ..]  ウィンドウ (4 つまで。どれかの中なら中)。
        │                         shape = "ellipse" (既定) | "rect" | "polygon"。座標はタイムラインの画面の割合 (左上 0)。x・y = 中心、w・h = 幅・高さ、
        │                         rotation = 度、softness = 外へぼかす幅 (画面の高さの割合)、roundness = 四角の角の丸み (0〜1)、points = 多角形の点 (3〜16 個)
        │                nodes = [color, ..]  2 番目以降のノード (中の nodes・input・grain・group は使わない。主ノードと合わせて 16 個まで)
        │                input = "timeline" (既定) | "rec709" | "srgb" | "rec2020" | "p3_d65" | "rec2100_pq" | "rec2100_hlg" | "slog3_sgamut3_cine" |
        │                         "slog3_sgamut3" | "log_c3" | "log_c4" | "vlog" | "flog" | "aces_cct" | "aces_cg" | "linear_rec709"  素材の色空間 (主ノードだけ)。
        │                         撮影時の対数・直線の素材 (slog3〜linear_rec709) か、タイムラインの color_working が acescct なら色の管理をする:
        │                         素材の曲線 → 直線 → AP1 → ACEScct で全ノードを掛け → 直線 → タイムラインの原色 → トーンマップ → タイムラインの曲線
        │                grain = {amount, size, color}  フィルムの粒子 (主ノードだけ。最後に掛ける)。amount 0〜100、size 1〜10 (1080 の高さでの画素)、color 0〜100
        │                group = タイムラインの color_groups の id (主ノードだけ)。ノードの並びは グループの pre → このクリップ → グループの post
        │                exposure = 段 (-4〜4)、ほかは -100〜100。0 の値は書かない (省略は 0)
        │                wheels = {lift, gamma, gain}  リフト / ガンマ / ゲイン (色相環)。それぞれ {cb, cr, luma} (-100〜100。0 は書かない)。
        │                         cb = 色の向きの横 (+ で青、- で黄)、cr = 縦 (+ で赤、- でシアン)、luma = 明るさ。色の向きは明るさを変えない色差 (BT.709)。
        │                         R・G・B ごとに v = luma/100 + 色差 として、lift = 0.25v、gain = 2^v、ガンマの指数 = 2^(-v)、出力 = (lift + (gain - lift)·x)^指数
        │                curves = {luma, red, green, blue}  トーンカーブ。それぞれ [[入力, 出力], ..] (0〜1、入力の小さい順に 2〜16 個。空・省略は直線)。
        │                         点を通る単調な 3 次補間 (Fritsch–Carlson)。最初の点より左・最後の点より右は端の出力。luma (R・G・B 全体) → 各色の順。
        │                         合成では合わせた表 (1024 段、線形補間) にし、0〜1 の外の入力は端の値に外れた分を足す
        │                lut = {path, strength}  .cube の 3D LUT (LUT_3D_SIZE 2〜256、DOMAIN_MIN / DOMAIN_MAX に対応。1D は不可) のパスと強さ (0〜100%。元の色と混ぜる)。
        │                         3 次元の線形補間、範囲の外は端に収める。ファイルが読めないときは LUT なしで描く (インスペクターに理由)。
        │                         パスの相対パス・元の場所はプロジェクトの lut_files に持つ (素材と同じく場所を解決し、協力者に渡す ZIP・フォルダの LUTs/ に入れる)
        │                curve_keys = [curves と同じ形, ..]  トーンカーブのキーフレーム (keyframes の curves) の形。キーフレームの値がこの番号 (主ノードだけ)
        │                lut_keys = [".cube のパス" か "", ..]  LUT のファイルのキーフレーム (keyframes の lut_file) のファイル。"" は LUT なし。強さは lut.strength
        │                         (lut_strength)。どちらもキーフレームを打つ・動かす・消すたびに、キーフレームの時刻の順に並べ直し、使わないものは消す (1 つのキーフレームに 1 つ)
        │        chroma_key = {color, tolerance, softness, spill}  クロマキー (映像のクリップ。指定の色を透明にする。色拡張がオフでも使える)。
        │                color = キーの色 "#RRGGBB" (緑 #00B140・青 #0047BB など)、tolerance = 許容の幅、softness = 境界のぼかし、spill = スピル除去
        │                (すべて 0〜100。softness・spill の 0 は書かない)。色の近さは BT.709 の色差 (Cb, Cr) の距離で、tolerance / 100 × 0.5 以内は透明、
        │                そこから softness / 100 × 0.5 の幅で不透明へ。spill は色を変えるので、付ける・変えるのは色拡張がオンのときだけ。色補正より先に掛ける
        │        effects = [{id, kind, off, values: {<値の名前>: 数 | "#RRGGBB(AA)"}}, ..]  映像のエフェクト (映像のクリップ。省略・[] はなし)。上から順に、
        │                クリップを描いた絵 (画面の座標。位置・拡大・回転のあと。クロマキー・色補正のあと) に掛ける。id = クリップの中で一意な 1〜65535
        │                (キーフレームはこの id に付く)、off = true で掛けない (省略は false)。kind と値の名前・範囲・既定の値は core の `effects::KINDS`・`KEYS`
        │                (MCP からの操作の list_effects で一覧を出せる)。省いた値は種類の既定の値。色の値は "#RRGGBB" / "#RRGGBBAA" (中では 0xRRGGBBAA の数)。
        │                位置・大きさの値 (radius・x・y・width・height・size・spacing など、単位 px) はタイムラインの画素 (x・y は画面中央が 0)。
        │                kind: invert / threshold / posterize / gradient_map / fill / noise / block_noise / scanlines / blur / directional_blur / radial_blur /
        │                glow / sharpen / light_rays / mask / outline / transform_3d / tile / lens / ripple / wave / mosaic / rgb_split / edges /
        │                text_animate・text_path (文字のクリップだけ。文字の並べ方を変える)・text_karaoke・text_gradient・text_border (文字のクリップだけ。文字を描くときの色・形を変える。下の映像を読まない)・
        │                text_show (文字のクリップだけ。登場と退場の動き。下の「文字の出し方・消し方」。1.0.2 から)。ここまでの文字のエフェクトは色拡張がオフでも使える。
        │                text_backdrop (文字のクリップだけ。文字の形で下の映像を変えるので、色拡張がオンのときだけ)
        │        blend = normal (既定・省略) | add | screen | multiply | overlay | difference | lighten | darken  合成モード。このクリップのトラックの絵を
        │                下のトラックに重ねるときの色の混ぜ方 (トランジションの途中は重みの大きいほうのクリップのもの。トラックの中の足し合わせは今までどおり)
        │        keyframes = {<値>: [{time, value, interp, handles}, ..], ..}  キーフレーム (編集拡張がオンのときだけ)。値 (キー) は
        │                x / y / scale / rotation / opacity / aspect_x / aspect_y (transform の値)、volume (gain_db)、exposure / contrast / saturation / temperature / tint、
        │                lift_cb / lift_cr / lift_luma / gamma_cb / gamma_cr / gamma_luma / gain_cb / gain_cr / gain_luma (color.wheels の値)、lut_strength (color.lut.strength。
        │                LUT がないときは効かない)、curves / lut_file (形の値: value は color.curve_keys / color.lut_keys の番号。区間は変わり方の割合で前後の
        │                トーンカーブの表・LUT を混ぜる (LUT なしとの間は強さを割合ぶん弱める。段数・範囲の違う LUT は両方を含む格子で混ぜる)。編集コマンドで
        │                -1 を送ると、その時刻の形 (キーフレームがなければ固定の curves / lut) を写した新しい形になる。外すと頭の形が固定の値に残る。分割では
        │                範囲の外の一番近いキーフレームを残す (途中の形を作れないため)) (色拡張もオンのとき。付けると color も付く)、
        │                text_size / text_color / outline_width / outline_color / line_height (文字のクリップの source.style の size・color・outline_width・
        │                outline_color・line_height)、part<id>.color / part<id>.end_color / part<id>.angle (style.parts の id の要素の
        │                color・gradient.color・gradient.angle。その要素・グラデーションがあるときだけ)、shadow_color / shadow_opacity / shadow_blur / shadow_distance / shadow_angle (style.shadow の値。付けると
        │                shadow も付く)、key_color / key_tolerance / key_softness / key_spill (chroma_key の値。chroma_key があるときだけ。key_color は色の値で
        │                不透明度は使わない。key_spill は色拡張もオンのとき)、stabilize_strength (stabilize.strength。stabilize があるときだけ)、
        │                vr_yaw・vr_pitch・vr_roll・vr_fov・vr_distance (vr の値。vr があるときだけ。1.0.2 から)、
        │                pan_x / pan_y (pan.x・pan.y。音声トラックの素材のクリップだけ。打つと pan も付く)、
        │                fx<id>.<値の名前> (effects の id のエフェクトの値。例 "fx1.radius"・"fx2.progress"。色の値は 0xRRGGBBAA の数。選ぶ値・オン / オフの値にも
        │                打てるが、途中の値は丸める)。
        │                volume・pan_x・pan_y 以外は映像のクリップだけ。文字の位置は x / y (transform) で動かす (style.x / style.y・フォント・揃えにはキーフレームはない。変えるところで切って別の設定にする)。
        │                色の値 (text_color / part<id>.color / part<id>.end_color / outline_color / shadow_color / key_color) の value は 0xRRGGBBAA の数 (例 #FFD800 = 4292346111。読むときは "#RRGGBB" /
        │                "#RRGGBBAA" の文字も受け付ける)。色の区間は、変わり方の曲線で 0〜1 の割合を出し、その割合で R・G・B・A をそれぞれ混ぜる。
        │                色の値の handles の dy は値の差ではなく割合の差 (0 → 1 の区間として)
        │                time = クリップの素材の中の時刻 (source_in と同じ基準。クリップを動かすと一緒に動き、頭をトリムしても中身に対する位置は変わらない。
        │                分割すると両方が同じ列を持つ)。列は time の順で同じ time は 1 つ。キーフレームのある値は固定の値 (transform / gain_db / color) の
        │                代わりにこの曲線を使う (最初より前は最初の値、最後より後は最後の値)。
        │                interp = 次のキーフレームまでの変わり方 (補間) linear (既定・省略) | ease_in | ease_out | ease_in_out | bezier | hold (補間なし。次まで値を保ち、段差で切り替わる)。補間だけを変える編集コマンドは patch_clip_keyframes。
        │                handles = [x1, dy1, x2, dy2] (bezier のとき。省略で直線): x1 / x2 は区間の長さに対する割合 (0〜1)、dy1 はこのキーフレームの値からの差、
        │                dy2 は次のキーフレームの値からの差。イーズは CSS と同じ制御点 (ease_in = 0.42,0,1,1 / ease_out = 0,0,0.58,1 / ease_in_out = 0.42,0,0.58,1)。
        │                列を空にすると消え、最初の値が固定の値として残る。transform を null にすると x〜opacity の、color を null にすると色補正の、
        │                chroma_key を null にするとクロマキーの、style.shadow を null にするとシャドウの、style.parts から要素・gradient を外すとその値の keyframes も消える。effects からエフェクトを外すと
        │                その id の keyframes も消える (並べ替えでは消えない)。
        │                下線 (style.underline) の太さ・距離は、text_size のキーフレームで大きさが変わると、style.size との割合で一緒に変わる。
        │                配置の自動調整 (解像度の変更) では x / y / scale (文字は text_size / outline_width / shadow_blur / shadow_distance) と、
        │                エフェクトの単位が px・px/秒 の値 (fx<id>.x など) の値も同じ倍率で直す
        │        vr = {kind, right_eye, yaw, pitch, roll, fov, distance}  VR での向き (1.0.2 から)。yaw (右が正)・pitch (上が正、-90〜90)・roll (絵を時計回り) は度。
        │                    kind が VR の種類 (設定の vr と同じ名前。素材の種類が分かっていれば、そちらを使う) で、普通のタイムラインにあるとき: VR の映像を
        │                    普通の画面に切り出す。right_eye = 立体の右目の絵を使う (省略で左目)、fov = 画面の長い方の辺の画角 (10〜150 度、省略で 90)。
        │                    拡大 100% は、クリップのあるタイムラインの画面いっぱい。
        │                    kind が VR の種類で、VR のタイムラインにあるとき: 球をまるごと回して、この向きを正面にする (fov は使わない)。
        │                    kind が "flat" で、VR のタイムラインにあるとき: 平らな絵 (文字・画像・普通の動画) を、空間のこの向きに置く。fov = タイムラインに
        │                    収まる最大の 16:9 の枠の幅が何度に見えるか、distance = 枠までの距離 (メートル。0.3〜100、省略で 2。両目の視差)。拡大 100% は、
        │                    枠に収めた大きさ (文字の大きさ・位置は、枠の中のタイムラインの画素)。vr を省略した平らな絵は、yaw・pitch・roll が 0、
        │                    fov が 60、distance が 2。普通のタイムラインでは何もしない
        │        stabilize = {smooth_secs, zoom, strength}  手ブレ補正。smooth_secs = なめらかさ (秒)、zoom = 拡大率 (省略で自動)、
        │                    strength = 強さ (0〜100%。解析した揺れを打ち消す割合。省略で 100。拡大率は強さによらない)。
        │                    動きの解析結果はプロジェクトには入れず、素材ごとに %LOCALAPPDATA%\lemonteavideo\stabilize に保存する (素材の指紋で見分ける)
        │        loudness = {integrated_lufs}  ラウドネスを揃える (音声トラックのクリップ)。クリップの音 (音量・フェードの前) を測り、
        │                   目標との差をゲインとして掛ける (上げるのは +24 dB まで)。プレビューと書き出しで同じ。ピークはタイムラインの settings.loudness で全体をまとめて抑える。
        │                   測った値はプロジェクトには入れず、クリップの音の中身から作った鍵で %LOCALAPPDATA%\lemonteavideo\loudness に保存する
        │        transition = {kind: cross_dissolve|dip_to_black|dip_to_white|wipe_right|wipe_left|wipe_down|wipe_up|push_left|push_right|glass_shatter|
        │                      shooting_star|cat|hearts|paw_prints|sakura|glitter|bubbles|fireworks|ribbons|snow_crystals|music_notes|rainbow|penlights|
        │                      kaleidoscope|magic_circle|watercolor|page_turn|curtain|zipper|puzzle|
        │                      lemon|orange|apple|grapes|pineapple|peach|cherries|carrot (shooting_star からここまでの 28 種は 1.0.2 から)|
        │                      {animation: "an1"} (自作のトランジション。1.1.0 から。下の「アニメーション」)|
        │                      constant_power|constant_gain, duration}
        └─ markers[] {id, time, duration, name, comment, chapter, color}  duration = 範囲の長さ (省略は 0 = 時点だけ)。  color = yellow (既定) / green / red / purple / orange / blue / cyan / white
```

### マルチカメラの音声 (`audio_mode`)

| 値 | 意味 |
|---|---|
| `mixed` | ミュートしていない音声トラック (「音声」が有効なアングル) をそのままミックス (まとめる) |
| `follow_video` | 映像と同じアングルの音声トラックに切り替わる |
| `{"angle": "a4"}` | 映像のアングルに関係なく、そのアングルの音声トラックだけ (音声だけのアングルも指定できる)。クリップごとに持つので区間ごとに変えられる (`set_multicam_audio_range`) |
| `none` | このクリップは音声を出さない。各アングルの音声は別の音声トラックで個別に扱う (まとめない) |

### ファイルの場所の解決 (協力者とのやり取り)

読み込み時、素材とプロキシは次の順に探します。

1. `home_path` (見つかればそこに戻し、`home_path` を消す)
2. `path` (保存時の絶対パス)
3. `relative_path` (プロジェクトファイルからの相対パス)
4. プロキシのみ: 元素材の隣の `Proxies/<名前>_Proxy.mkv` (以前の `.mov`・`.mp4` も。映像の処理を焼き込んだものは `<名前>_fx<番号>_Proxy.mkv`、
   同じフォルダに拡張子だけ違う同じ名前の動画があるときは `<名前>.<拡張子>_Proxy.mkv`)
   どちらにもなければ、素材の隣に書けないときのフォルダ (環境設定。既定は `%LOCALAPPDATA%\lemonteavideo\proxies`) の `<名前>-<素材の中身の印>/<名前>_Proxy.mkv` (1.0.1 から)
5. プロジェクトのフォルダ、その中の `Proxies` にある同じ名前のファイル

利用者がファイルを選び直したとき (`Command::RelinkMedia`。「ファイルを指定し直す」「フォルダから探す」・MCP の `relink_media`) は、`path` を新しい場所に
書き換え、`fingerprint` と (中身が違えば) `info` も新しいファイルのものにします。`home_path` と `relative_path` は消します (前の場所に同じ名前の別のファイルが
できても、そちらへ戻らないように)。協力者とやり取りしているプロジェクト (`collaboration`) では、元の PC で開いたときに元の場所へ戻れるように、
もとの `path` を `home_path` に残します。

LUT (`lut_files`) も同じ順で、4 の代わりにプロジェクトのフォルダの `LUTs` にある同じ名前のファイルを探します。

絶対パス (`path`・`home_path` など) は、保存した PC の形のまま書きます (Windows なら `C:\…`)。Linux・macOS で開いたときは、区切りだけを `/` にして扱い、
保存するときに元の形へ戻します。相対パスは、どの OS でも `/` で書きます。

2 以外で見つかったときは、もとの `path` を `home_path` に残します。保存時の `relative_path` は、ファイルが見つかる場合だけ作り直します。
これで「プロキシとプロジェクトだけを協力者に渡す → 協力者が保存 → プロジェクトだけを戻す」と、元の PC では元素材と元のプロキシの場所に戻ります。

「協力者に渡す」「協力依頼者に返す」の ZIP (無圧縮。4 GB 以上は ZIP64。名前は UTF-8)・フォルダの中の並べ方:

| 場所 | 中身 |
|---|---|
| `<プロジェクト>.ltvproj` | プロジェクト (一番上) |
| `Proxies/` | 渡すとき: プロキシのある素材のプロキシ |
| `Media/` | 渡すとき: プロキシのない素材 (音声・画像など)。「プロキシがある場合でも、動画素材の本体も入れる」なら動画の元の素材も (ZIP でもフォルダでも) |
| `LUTs/` | 渡すとき: 色補正で使っている LUT (.cube。キーフレームのものも)。`lut_files` の `relative_path` をここへ向ける |
| `Added/`、`Added/Proxies/`、`Added/LUTs/` | 返すとき: 受け取った側で足した素材と、そのプロキシ・LUT |
| `Plugins/` | 使っている (返すときは足した) AI が作ったプラグインと、そのソースコード |
| `Transitions/` | 選んで入れた、登録した自作のトランジション (`.ltvtrans`) と文字の出し方・消し方 (`.ltvtext`)。1.1.0 から。開いたプロジェクトの隣にあれば、エフェクトの一覧に出す |
| `追加したプラグインとフォント.txt` | 返すとき: 足したプラグイン・フォントがあれば、その一覧 |

入れた素材の `relative_path` をこの場所に向け、絶対パスは元の PC のまま残します。展開したフォルダで開けば相対パスで見つかり、
返ってきたプロジェクトを元の PC で開けば、渡した素材は `home_path` で元の場所に、足した素材は展開したフォルダの中に見つかります。
同じ名前のファイルは `_2`・`_3` を付けて分けます。
元素材が見つからない素材は、プレビューも書き出しもプロキシで代用します。

### HDR のタイムラインの色 (静止画・文字・単色)

合成はタイムラインの信号の値 (PQ・HLG・SDR の曲線がかかった値) のまま行います。静止画・文字・単色 (黒・白を経由するトランジションなど) は、
合成の前にタイムラインの色に変換します (`lemonteavideo_render::hdr`)。

- SDR の素材 (sRGB の画像・SVG・文字の色) は、白を SDR の白の基準 (203 nits。ITU-R BT.2408) にして BT.2020 に載せます (PQ の 0.58、HLG の 0.75)
- HDR の静止画 (PQ / HLG のタグ付きの PNG・AVIF・HEIF・JPEG XL、直線の OpenEXR・Radiance HDR (1.0 = SDR の白)) は明るさ (nits) を保って載せます
- SDR の BT.709 / BT.601 のタイムラインでは、SDR の素材は今までどおり何もしません。HDR の静止画は SDR の白を 1.0 にし、それより明るい所をなめらかに抑えます
- HLG はディスプレイの明るさ 1000 nits (システムガンマ 1.2) として変換します。原色は BT.709・BT.2020・Display P3 の間で変換します
- 動画の素材は変換しません (SDR の動画を HDR のタイムラインに置いても、値はそのまま)

### 位置・大きさの単位

`transform.x / y` と文字の `size / x / y / outline_width`、シャドウの `blur / distance`、下線の `width / gap` は**タイムラインの解像度のピクセル**です。
4K のタイムラインを 1080p で書き出したり、小さくプレビューしたりするときは、同じ見た目になるよう縮めて描きます。

### トランジション

- `transition_in` (頭): 直前のクリップと隣接していれば、切れ目を中心に `duration` の区間で切り替えます
  (前のクリップは素材を `duration/2` だけ延長して使います)。隣接していなければフェードインです。
- `transition_out` (末尾): 直後に隣接するクリップがないときのフェードアウトです。
- 映像のフェードイン・フェードアウト (クロスディゾルブと、黒・白を経由) は、端の 1 フレームで消えきります: 最初のフレームと最後のフレームの
  クリップの重みは 0 で (下に何もなければ完全な黒。白を経由は白)、N フレームのフェードの重みは内側へ 1/N ずつ増えます (前後対称)。
  1 フレームは、書き出すフレームレート (プレビューではタイムラインのフレームレート) の 1 枚です。グループの中でも同じです。
- 飾りのあるもの (`shooting_star` 流れ星・`cat` 猫・`hearts` ハート・`paw_prints` 肉球・`sakura` 桜吹雪・`glitter` きらめき・`bubbles` シャボン玉・`fireworks` 花火・
  `ribbons` リボン・`snow_crystals` 雪の結晶・`music_notes` 音符・`rainbow` にじ・`penlights` ペンライト・`kaleidoscope` 万華鏡・`magic_circle` 魔法陣・`watercolor` 水彩・`lemon` レモン・`orange` オレンジ・`apple` りんご・`grapes` ぶどう・`pineapple` パイナップル・`peach` 桃・`cherries` さくらんぼ・`carrot` にんじん。1.0.2 から) は、重みではなく形で切り替えます: 次の映像の見える割合を画素ごとに
  決め (前の映像は 1 からその割合を引いたもの)、上に光と粒を重ねます。絵は区間の進み具合だけで決まります (散り方の値は持ちません)。クリップの端でも同じ形で現れ・消えます。
- しかけのあるもの (`page_turn` ページめくり・`curtain` カーテン・`zipper` ファスナー・`puzzle` パズル。1.0.2 から) は、`glass_shatter` と同じく、前の映像を形にして次の映像の上に重ねます。
  クリップの端 (前後に接するクリップがない所) では、黒い画面 (フェードイン) か、そのクリップの映像 (フェードアウト) が形になります。
- 映像 (`transition_*`) と音声 (`audio_transition_*`) は別々に設定します。マルチカメラのクリップは映像トラックにあり、
  その音声には `audio_transition_*` が効きます。
- 長さの上限はクリップの長さ (切れ目の `transition_in` は前後の短い方のクリップの長さ) です。分割・トリム・速度の変更・移動などで
  クリップが短くなると、上限まで詰めます (`command::transition_limit`)。
- 切れ目のクロスディゾルブで素材の外にはみ出す所 (のりしろ) は、素材・グループ・マルチカメラのどのクリップも、端のフレームで止めて使います。

### 文字の出し方・消し方 (`text_show`。1.0.2 から)

文字のクリップの映像のエフェクト (`effects`) の 1 つで、値は次のとおりです。

| 値 | 意味 |
|---|---|
| `show_in`・`show_out` | 登場・退場の種類。0 なし / 1 星くず / 2 流れ星 / 3 光でなぞる / 4 ぷるん / 5 花びら / 6 にじみ / 7 きらめき / 8 ネオン / 9 水面 / 10 シャボン玉 / 11 音符 / 12 線から / 13 グリッチ / 14 折り紙 / 15 歩く猫 / 16 手書き / 17 タイプライター / 18 レモン / 19 オレンジ / 20 りんご / 21 ぶどう / 22 パイナップル / 23 桃 / 24 さくらんぼ / 25 にんじん (番号は変えない。増やすときは後ろに足す) |
| `in_secs`・`out_secs` | 登場・退場の長さ (秒)。合わせてクリップより長いときは、同じ割合で縮めて使う |
| `unit` | まとまり (`text_animate` と同じ。0 = 1 文字 / 1 = 単語 / 2 = 行)。手書きは、いつも 1 文字ずつ |
| `intensity` | 光と粒の強さ (%。100 がふつう) |
| `palette`・`color` | 飾りの色。0 = 種類ごとの色、1 = `color` の色にそろえる |
| `seed` | 粒の散り方 |
| `timing` | 1 (既定) = クリップの頭と終わりに合わせて動く。0 = `progress`・`leave` で動かす (キーフレームを打てる) |
| `progress`・`leave` | 登場の進み・退場の進み (%)。登場は 100 でいつもの文字、退場は 0 でいつもの文字・100 で消える |
| `order` | 自作のもの (下) の、まとまりの動く順番。0 = 前から / 1 = 後ろから / 2 = 真ん中から / 3 = ばらばら (`seed` で決まる)。1.1.0 から |
| `spread` | 自作のものの、となりのまとまりとの重なり (%。既定 70)。0 = 1 つずつ順に、100 = 一斉に。1.1.0 から |

**自作のもの** (1.1.0 から): 値と並べて、`own_in` (登場)・`own_out` (退場) に、`animations` の中の、`kind` が `text_in` か `text_out` のアニメーションの id を書きます
(`{"kind": "text_show", "id": 1, "own_in": "an1", "own_out": "an1", "values": {…}}`)。書いた側は、`show_in`・`show_out` の種類の代わりに、それを使います。描き方は、下の「アニメーション」にあります。

### アニメーション (`animations`。1.1.0 から)

線と塗りの絵 (ベクター) を動かすデータです。設計は [`VECTOR_ANIMATION.md`](VECTOR_ANIMATION.md)、型は `crates/lemonteavideo-core/src/animation/` にあります。

```text
animations[] {id: "an1", name, kind, width, height, frame_rate, timeline_id, root, symbols[]}
│   kind = 使い道。省略で、クリップとして置くもの (animation)。transition = 自作のトランジション、text_in・text_out = 自作の文字の出し方・消し方 (下)
│   width・height = 座標の広さ (左上が 0,0。1〜32768)。絵の細かさではない。広さの外は表示しない
│   timeline_id = 解像度とフレームレートを同期しているタイムライン (グループも) の id。"" = 同期しない。kind が animation のものだけ。
│                 そのタイムラインの設定を変えると、編集コマンドが、見た目を変えずに width・height・frame_rate と中の座標・太さ・at・length を直す
│                 (だから、描くときには見なくてよい)。省略・もうない id なら、開いたときに、同じ解像度・フレームレートのタイムラインがあれば、
│                 それと同期する (いくつもあれば、置いてあるものを先に)
│   sync_base? = [幅, 高さ, 倍率, 今の幅, 今の高さ]。縦横比を変えて配置を合わせている間の、合わせ始める前の広さと、今の倍率 (1.1.1 から)。
│                 今の広さが width・height と違えば、この項目を知らない版で直したものなので、使わない
│   root = ステージ (一番外側のシンボル) の id
└─ symbols[] {id, name, length, layers[]}   部品。ステージも。id は、このアニメーションの中で重ならない名前。length = 長さ (フレーム。1 以上)
    └─ layers[] {id, name, cels[], opacity, blend, mask, mask_invert, hidden, locked}   後ろのものほど上に重なる。id は、このシンボルの中で重ならない名前
        │   opacity = 0〜1 (省略で 1。レイヤーの絵をまとめてから薄くする)、blend = クリップの blend と同じ名前 (省略で normal。下のレイヤーとの混ぜ方)
        │   mask = 切り抜く形に使うレイヤーの id (その絵の不透明な所だけを残す。mask_invert なら逆)。マスクに使うレイヤーは、自分では表示されない
        │   hidden = 表示しない (書き出しでも)、locked = 画面で編集しない
        └─ cels[] {at, tween, items[]}   絵。at (フレーム。小さい順) から、次の絵の at まで続く (最後の絵は、シンボルの終わりまで)。最初の絵より前は何もない
            │   tween = {ease, spin}  次の絵の、同じ id のものまで動かす (次の絵にないものは、この絵の間そのまま)。
            │           ease = "linear" (既定) | "in" (t²) | "out" (1-(1-t)²) | "in_out" | [x1, y1, x2, y2] (CSS の cubic-bezier)。spin = 途中で回す回数 (時計回り)
            │           位置・大きさ・回転・origin・不透明度・太さ・色 (8 ビットの値と不透明度を別々に) を直線で混ぜる。stroke は点の数、path は命令の並びが
            │           同じなら形も。グラデーションは、種類と色の数が同じなら。文字は大きさ・色・縁取り・位置
            └─ items[]   置いたもの。後ろのものほど上に重なる。空なら白紙
                共通 = {id, x, y, scale_x, scale_y, rotation, origin, opacity, parent, erase}  どれも省略可 (0・0・1・1・0・[0,0]・1・なし・false)
                    id = 補間のつなぎ先と parent の相手に使う名前 (同じ絵の中で重ならない)
                    動き = 移動 (x + origin) → 回転 (時計回りの度) → 拡大 → 移動 (-origin)。parent = 同じシンボルの、同じ時刻に見えているものの id
                    (その動きを先に掛ける。不透明度は引き継がない)。erase = 描く代わりに、同じ絵の下のものを消す
                {"type":"stroke", points, size, color}   手描きの線。点を通るなめらかな曲線 (間隔が違っても輪を作らない Catmull-Rom) で、場所ごとの太さ = size x 点の太さの割合。
                    端と角は丸い。points = ファイルでは詰めた文字列 (下)、読むときは数の並び [x, y, 太さ, x, y, 太さ, …] と [[x, y, 太さ], …] も
                {"type":"path", d, fill, line, rule}   図形。d = SVG の path と同じ (読むときはどの命令も。書くときは M・L・Q・C・Z の絶対座標、小数 2 桁)。
                    fill = 色 | {type: "linear"|"radial", from, to, stops: [[0〜1, 色], …]} (radial は from が中心、to までの距離が半径。間の色は、sRGB の値と
                    不透明度を別々に混ぜる)、line = {color, width} (端と角の丸い縁)、rule = "evenodd" (省略で nonzero)
                {"type":"symbol", symbol, play, frame, speed}   部品を置く。play = "loop" (既定・省略。部品のフレーム = 外側の時間 x speed + frame を、長さでくり返す。
                    外側がくり返しても戻らない) | "once" (現れたフレームから 1 回。前の絵にも同じ id で置いてあれば、そこから続き) | "still" (frame 番目の絵のまま)
                {"type":"text", text, style}   文字。style は文字のクリップと同じ。文字のブロックの真ん中が原点
                {"type":"image", media_id, width, height}   画像の素材。真ん中が原点。width・height の省略は、画像の画素の数 (片方だけなら縦横比を保つ)
                {"type":"input", which}   自作のトランジションの、前の映像 (which = "from")・次の映像 ("to")。広さいっぱいに置いたもので、左上が原点。
                    kind が transition でないアニメーションでは、何も描かない。
                    which = "text" は、自作の文字の出し方・消し方の、文字のまとまり 1 つ (真ん中が原点)。kind が text_in・text_out のものだけで使う
```

色は `"#rrggbb"` か `"#rrggbbaa"` です。シンボルの中のシンボルと `parent` は 16 段までで、自分の中に自分は入れられません。

**`points` の詰めた形**: 点ごとに x (1/100)・y (1/100)・太さの割合 (1/1000) を整数にして、前の点との差 (最初の点は 0 との差) を並べます。1 つの数は、
絶対値を 1 ビット左にずらして、負なら 1 を足し、下から 5 ビットずつ、続きがあれば 32 を足して、`A-Z a-z 0-9 + /` の 64 文字の 1 文字にします (ソースマップの VLQ と同じ)。
詰めた形と数の並びは、行き来しても値が変わりません。MCP の `get_animation` は数の並びで返します。

この版が知らない種類の `items` は、描かずに、そのまま書き戻します。

**自作のトランジション** (`kind` が `transition` のアニメーション): クリップの `transition_in`・`transition_out` の `kind` を `{"animation": "an1"}` にして使います。

- 区間の進み具合 (0〜1) x ステージの長さが、見せるフレームです (くり返さず、終わりは `at` = 長さ の絵。なければ最後の絵のまま)。間の動きは、いつもなめらかに動かします
- 前・次の映像には、クリップの置き方・エフェクト・色補正まで掛けたものが入ります。`input` の動き・不透明度・レイヤーのマスク・混ぜ方が、そのまま掛かります
  (部品の中に置いた映像には、その部品の中のマスクと混ぜ方は掛かりません。拡大の負の値は、裏返しにはなりません)
- 絵を何も描いていない所は、下のトラックが見えます。接するクリップのない端では、ない方の映像は何も描きません
- アニメーションの縦横の割合がタイムラインと違うときは、画面を埋める大きさにして、はみ出した所は切れます
- VR のタイムラインでは使えません (付けようとすると断り、あとから VR にしたものはクロスディゾルブになります)。使っているアニメーションは削除できません

**自作の文字の出し方・消し方** (`kind` が `text_in`・`text_out` のアニメーション): 文字のクリップのエフェクト `text_show` の `own_in`・`own_out` に id を書いて使います。

- ステージに描くのは、文字のまとまり (`unit`。1 文字・単語・行) 1 つ分です。ステージの真ん中が、まとまりの真ん中 (行の高さの真ん中) に重なり、ステージの短い辺の半分が、文字の大きさ
  (`size`) になるように伸び縮みします (表示比率・拡大・回転も掛かります)。ステージの外にはみ出した絵も切りません
- `text_in` は、最後 (`at` = 長さ の絵。なければ最後の絵のまま) がいつもの字、`text_out` は、始めがいつもの字です。`text_in` を退場に、`text_out` を登場に使うと、逆に動きます
- まとまり 1 つの動く長さを 1 として、`order` の順に、1 - `spread` / 100 ずつ遅れて始まります。全部が動き終わるまでが `in_secs`・`out_secs` です
- 動きの前のまとまり (登場) と、終わったまとまり (退場) は、何も描きません。登場が終わって退場が始まるまでは、いつもの文字です
- ステージのレイヤーごとに、全部のまとまりを描いてから、次のレイヤーを描きます。文字の置いたものの動き・不透明度・レイヤーのマスクは、そのまま掛かります。混ぜ方 (`blend`) は、この文字のクリップの中の絵にだけ掛かります
- 使っているアニメーションは、削除も、`kind` を変えることもできません

**アニメーション 1 つだけのファイル** (`.ltvtrans` = 自作のトランジション、`.ltvtext` = 自作の文字の出し方・消し方、`.ltvanim` = ふつうのアニメーション): ほかの人に渡すための JSON です。

```text
{format: "lemonteavideo.transition" | "lemonteavideo.text_in" | "lemonteavideo.text_out" | "lemonteavideo.animation", version: 1, app_version, animation: {animations[] の 1 つと同じ。id・kind・timeline_id は書かない。sync: true = タイムライン設定と同期していたもの}}
```

`sync` が true のものは、取り込んだ先の、今開いているタイムラインと同期します。省略・false なら、ファイルの大きさとフレームレートのままです。

`points` は、読める数の並びで書きます。`version` がこのアプリの知っているものより新しければ、読みません。画像の素材 (`image`) を使ったものは、書き出せません (画像のファイルが別に要るため)。

### HTML への書き出しの設定 (`html`。1.1.0 から)

アニメーション・タイムラインをブラウザーで見られるページにするときの設定です。書き出し直すときに同じ設定を使うためのもので、編集の中身には関係ありません。どの項目も省略できます。

```text
html {
  limit_fps: false        動きの細かさ。false = 見る人の画面の更新に合わせる、true = 設定の FPS に制限する
  repeat                  終わりまで来たらくり返すか (true / false)。省略 = アニメーションならくり返し、タイムラインなら止まる
  paper: "#ffffff"        アニメーションの紙の色。null = 透明 (タイムラインでは使わない)
  around: "#111111"       絵のまわりの色。null = 透明
  empty: "#000000"        タイムラインの、何も置いていない所の色 (透過のある素材の後ろにも見える)。null = 透明 (アニメーションでは使わない)
  image_cap               画像の長い辺の上限 (画素。0 = 元の大きさのまま)。省略 = タイムライン設定 (アニメーションならその) 解像度まで
  images {素材の ID: {format: "auto" | "avif" | "webp_lossless" | "jxl" | "jxl_lossless", cap}}   1 枚ずつの決め方。cap の省略 = 全体と同じ
  video: "av1" | "vp9"    動画の形式 (WebM)
                          透過の動画 (文字などの上に重なるもの・何もない所が黒以外で透けて見えるもの) は、どちらでも VP9 になる
  video_cap               動画の長い辺の上限 (0 = ソースに合わせる)。省略 = タイムライン設定の解像度まで
  videos {素材の ID: 上限}
  opus_kbps: 128
  sound: "opus" | "lossless"   lossless = ロスレスの素材だけロスレスのまま (24 ビット整数までは FLAC、32 ビット以上は WavPack)
  sounds {素材の ID: "opus" | "lossless"}   タイムライン全体に掛ける音の加工があって 1 本に混ぜるときは、ID の代わりに "mix"
}
```

### 文字起こしとタイムラインの時刻

文字起こしは素材内の時刻で保存し、表示や字幕書き出しのときにタイムラインの時刻へ変換します
(`crates/lemonteavideo-core/src/transcript.rs`)。そのため、アングルの同期位置を調整したり、
クリップを分割・移動したりしても、文字起こしをやり直す必要はありません。

- クリップの `start` / `source_in` / `duration` / `speed` で変換し、クリップの外は表示しない。マルチカメラも同じ (アングルは 1 本のトラックで、
  同期位置はそのクリップの `start` - `source_in`。途中から同期位置を変えた所はクリップが分かれている)
- 同じ範囲を文字起こしし直すと (`add_transcript`)、その範囲の古い行は置き換わる

## 編集コマンド (AI 操作の入口)

プロジェクトの変更は、すべて `Command` を経由します。JSON 形式の例:

```json
{"op": "switch_angle_at", "timeline_id": "s6", "track_id": "t7", "at": "601/60", "angle_id": "a5"}
{"op": "split_clip", "timeline_id": "s6", "clip_id": "c8", "at": "5"}
{"op": "add_marker", "timeline_id": "s6", "time": "90", "name": "2曲目"}
{"op": "edit_transcript_segment", "transcript_id": "tr12", "index": 3, "text": "修正した文"}
{"op": "set_angle_offset", "timeline_id": "s5", "angle_id": "a7", "offset": "8214/100"}
{"op": "set_cel", "animation_id": "an1", "symbol_id": "sy2", "layer_id": "la1", "at": 12, "items": [], "tween": null}
```

コマンドの一覧は `crates/lemonteavideo-core/src/command.rs` の `enum Command` を参照してください。
MCP からの操作 (MCP サーバー `lemonteavideo-mcp`) の `edit` ツールは、このコマンドをそのまま受け付けます。それに加えて、今の値に一部だけを重ねる
`patch_clip_color`・`patch_clip_text` (MCP だけの書き方。`crates/lemonteavideo-mcp/src/ops.rs` の `resolve_op` で core のコマンドに直す) があります。
