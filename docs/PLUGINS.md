# プラグイン (設計と実装の状況)

動画編集で外部のプラグインを使う仕組み (音声編集の音源とエフェクトは docs/DAW.md の 13 節)。プラグインの管理・OpenFX (映像のエフェクト)・CLAP / VST3 (音声のエフェクト)・
このアプリ独自の LTV プラグイン (C ABI の DLL) と、インターレース解除 高品質の VapourSynth (QTGMC)。

LTV プラグインの作り方は `docs/LTV_PLUGIN_API.md` (API の説明) と `sdk/ltv_plugin.h` (C のヘッダー)、見本は `plugins/ltv-samples`。

## 全体の形

```
lemonteavideo-plugin (新しいクレート。core・serde だけに依存。FFmpeg・GPU・画面に依存しない)
  lib.rs     形式をまたいだ「映像のエフェクト」「音声のエフェクト」の trait (VideoEffect / AudioEffect。render・mixer が使う) と共通の型
  ltv.rs     LTV のホスト (読み込み・映像・音声の出力・書き出しのあと・素材の読み込み)
  import.rs  素材の読み込みのプラグインで変換した中間ファイルを作る (ffmpeg.exe でまとめる。置き場所・作り直さない鍵)
  ltv_abi.rs LTV の C ABI の型 (sdk/ltv_plugin.h と同じ並び。ワークスペースの外のプラグインも #[path] で使える)
  clap.rs    CLAP のホスト (音声のエフェクト)。型は clap_abi.rs
  vst3.rs    VST3 のホスト (音声のエフェクト。COM の形の仮想関数表を自前で定義)。型は vst3_abi.rs
  ofx.rs     OpenFX のホスト (映像のエフェクト。プロパティ・画像エフェクト・値・メモリ・マルチスレッド・メッセージのスイート)。型は ofx_abi.rs
  scan.rs    プラグインを探す (標準のフォルダ + 利用者が足したフォルダ)・調べる (別のプロセスで)・結果の保存
  registry.rs  使えるプラグインの一覧 (有効・無効)・利用者の設定 (Config) と、エフェクトの実体 (インスタンス) を作る口
  dll.rs     DLL の読み込み。window.rs はプラグインの画面の窓、b64.rs は状態の base64
  live/      音声編集のための実体 (CLAP・VST3 の音源とエフェクト。画面と処理が同じ実体)。設計は docs/DAW.md の 13 節
```

- どの形式のバインディングも、外部のクレートを使わずに自前で書いた (`repr(C)` の構造体と関数ポインター)。
  インターフェースの定義は各 SDK のヘッダー (CLAP: MIT、VST3 3.8 以降: MIT、ARA API: Apache-2.0、OpenFX: BSD-3) に従って書いたので、
  ライセンスは謝辞 (`credits.rs`) と licenses フォルダに載せる。VST のロゴは使わない
- エフェクトの設定はクリップ・トラックに保存する (core の `PluginEffect`)。プラグインがない PC で開いても、設定は消さずに残し、
  そのエフェクトは素通しにする (インスペクターに「この PC にないプラグイン」と出す)

## 1. プラグインの管理

### 探す場所

| 形式 | 標準のフォルダ | ファイル |
|---|---|---|
| OpenFX | `%CommonProgramFiles%\OFX\Plugins` | `*.ofx.bundle\Contents\Win64\*.ofx` |
| VST3 | `%CommonProgramFiles%\VST3`、`%LOCALAPPDATA%\Programs\Common\VST3` | `*.vst3` (フォルダの形なら `Contents\x86_64-win\*.vst3`) |
| CLAP | `%CommonProgramFiles%\CLAP`、`%LOCALAPPDATA%\Programs\Common\CLAP`、環境変数 `CLAP_PATH` | `*.clap` |
| LTV | `%LOCALAPPDATA%\lemonteavideo\plugins`、exe の隣の `plugins` | `*.ltvplugin` (中身は DLL) |

上は Windows の場所。Linux・macOS の場所と、バンドルの中のフォルダの名前は、`crates/lemonteavideo-plugin/src/scan.rs` の `system_dirs` と `dll.rs` の `binary` に
あります (移植の状態は [PORTING.md](PORTING.md))。

利用者が足したフォルダ (利用者の設定 `%APPDATA%\lemonteavideo\plugins.json` の `folders`) も、上の 4 種類のファイルを探す。

### 調べ方 (落ちる・固まるプラグインからアプリを守る)

- ファイルごとに **別のプロセス** (`lemonteavideo.exe --plugin-scan <ファイル>`) で読み込んで、中のプラグインの情報
  (名前・作者・版・種類・値の一覧・入出力の数) を JSON で受け取る。45 秒 (`scan::TIMEOUT`) で終わらなければそのプロセスを止めて「応答なし」、
  落ちたら「調べている途中で終了 (コード)」とし、そのファイルは**使えない (読み込まない)** 印を付ける
- 結果はファイルの場所・大きさ・更新日時と一緒に `%LOCALAPPDATA%\lemonteavideo\plugin_cache.json` に保存し、変わっていない
  ファイルは次から調べない (「探し直す」で全部を調べ直せる)
- 有効・無効は利用者が選ぶ (利用者の設定 `%APPDATA%\lemonteavideo\plugins.json` の `disabled`。ほかに `settings` (音声の出力・書き出しのあとのプラグインの値) と `post_export` (書き出しのあとに実行するプラグイン)。無効のプラグインは一覧から足せず、付いているエフェクトは素通し)
- 使うとき (再生・書き出し) は同じプロセスに読み込む。Rust の panic は捕まえて素通しにするが、プラグインの中のアクセス違反などは
  アプリごと落ちる。**残り**: 処理も別のプロセスで行う形 (映像のフレーム・音声を共有メモリでやり取り)

### 信頼 (`trust.rs`・画面は `lemonteavideo_ui::plugin_trust`)

- 新しく見つかったファイルは、利用者が信頼するまで**調べない (読み込まない)**。調べた結果に「確認を待つ」印 (`FileEntry::pending`) と中身の SHA-256 を残す
- 探し終わったら、確認を待つファイルをまとめて 1 つの確認の画面に出す (ファイルの名前・場所・大きさ・SHA-256。AI が作ったものは説明・作った AI・ソースコードの場所)。
  1 つずつ選んで「選んだものだけ信頼する」か「すべて信頼する」。選ばなかったものは信頼しない (中身の SHA-256 を覚えて聞き直さない。プラグインの画面の「信頼するか確かめる...」で聞き直せる)。
  「あとで」・閉じるは、次に起動したときにまた聞く
- 信頼は場所・大きさ・更新日時・SHA-256 で覚える (利用者の設定 `plugins.json` の `trust`)。日時だけ変われば中身で確かめ、中身が変わったファイルは信頼していないものに戻る。
  エフェクトの実体を作るときにも確かめる (信頼したあとに入れ替わったファイルは読み込まない)。プラグインの画面の「信頼をやめる」で外せる
- 信頼の仕組みを入れる前から使っていたプラグイン (調べた結果にあって読み込めたもの) は、最初に読んだときに信頼したことにする (`Trust::migrate`)。exe の隣の `plugins` は信頼したものとして扱う
- AI (MCP) からも信頼できる (`trust_plugin`)。環境設定の「MCP からの操作」の「MCP からプラグインを信頼できる」(`trust.allow_mcp`。既定 ON) で切れる。「MCP からの操作を受け付ける」を OFF にすると、こちらも OFF になり、ON に戻すと元の状態に戻る (`trust.mcp_paused`)
- MCP サーバー (別のプロセス) が調べた結果・設定を書き換えたら、画面は 1 秒ごとに読み直して確認の画面を出す (`registry::reload_if_changed`)

### 画面

動画編集のメニュー「ファイル → プラグイン...」・音声編集の「ファイル → プラグインの管理...」で開く別の窓 (`lemonteavideo_ui::plugins`。信頼の確認は `plugin_trust`):
一覧 (名前・形式・種類・作者・版・状態。信頼していないファイルは「確認待ち」「信頼していません」)、絞り込み (形式・種類・名前)、選んだプラグインの詳しい情報 (ファイルの場所・ID・値の一覧・
調べたときのエラー・AI が作ったものの説明とソースの場所)、有効 / 無効、探すフォルダ (足す・外す)、「探し直す」(進み具合つき。調べるのは裏のスレッド)。
窓は上 (探す・絞り込み)・下 (探すフォルダ。境目を上下に動かせる)・残り (一覧と詳しい情報) に分け、縦にも大きさを変えられる。

## 2. OpenFX (映像のエフェクト)

- コンテキストは filter (入力 1・出力 1) と general (Source だけつなぐ)。画素は RGBA の 8 ビットか 32 ビット float
  (プラグインが対応するもの。float を優先)。タイル・OpenGL・CUDA・Metal の描画は使わない (プラグインに「使わない」と伝える)
- ホストが用意するスイート: Property / ImageEffect / Parameter / Memory / MultiThread (頼まれた数のスレッドを、呼んだスレッドの CPU の割り当ての中で同時に動かす) / Message
  (Interact・Progress・TimeLine は持たない。持たないスイートを求めたプラグインには NULL を返す)
- 値: Double / Integer / Boolean / Choice / RGB / RGBA / Double2D / Integer2D / String をインスペクターに出す
  (数値はスライダー、Choice は選択、色は色の選択)。Page・Group・PushButton・Custom は出さない
- キーフレーム: 数値の値 (Double・Integer・色・2D の各成分) は、値ごとに再生位置でキーフレームを打てる (インスペクターの ◆)。
  形は既存のキーフレームと同じ `Keyframe`。タイムラインの展開した行と値のグラフでも打つ・動かす・補間を変えることができる
- 掛かる場所: 素材の 1 フレーム (クリップの変形・クロマキー・色補正の前)。素材を読んだ大きさ (画面に収まる大きさ) の画像に掛ける
- 渡す画像の大きさはプレビュー (表示の大きさ) と書き出し (書き出しの解像度) で違うので、素材の元の解像度に対する倍率を伝える
  (OFX は RenderScale。プロジェクトの大きさ・Extent・クリップの範囲は素材の元の解像度。LTV は `ltv_video_frame_info::render_scale`)。
  倍率どおりに画素の単位の値を換算するプラグインは、プレビューと書き出しで同じ見た目になる
- **CPU と GPU の合成を同じ結果に**: CPU の合成でも GPU の合成でも、エフェクトの付いたクリップは「CPU で RGBA にデコード →
  エフェクト → その画像を静止画と同じ経路で重ねる」(`compose::Sources::plugin_frame`)。同じ画像になるので、差は静止画と同じ
  (CPU と GPU の合成の差の範囲)。全画面の映像 1 本だけの速い経路は、エフェクトがあると使わない
- 10 ビットのタイムラインでは、10 ビット以上の素材・16 ビットの静止画を 16 ビットで読み、float のプラグインには 16 ビットの精度のまま渡す (A100)。
  8 ビットだけのプラグインには 8 ビットにして渡す
- 色: OpenFX の色の管理 (OFX 1.5。`colour.rs`)。ホストは Core の方式まで対応する (決まった色空間の一覧 `ofx-native-v1.5_aces-v1.3_ocio-v2.3`)。
  - Basic 以上を宣言したプラグイン: GetClipPreferences で Source に頼まれた色空間 (`OfxImageClipPropPreferredColourspaces_Source`) のうち、
    変換できる最初のものに直して渡し、クリップの `OfxImageClipPropColourspace` に書く。頼まなければタイムラインに近いもの
    (SDR の BT.709 は `srgb_tx`、SDR の BT.2020 は `rec1886_rec2020_display`、PQ は `rec2100_pq_display`、HLG は `rec2100_hlg_display`。
    Basic は `ofx_display_sdr` / `ofx_display_hdr`)。出力は GetOutputColourspace で聞き、その色空間からタイムラインの信号に戻す (既定は入力と同じ)
  - 変換できる色空間: BT.709・BT.2020・Display P3 の、sRGB・ガンマ (1.8 / 2.2 / 2.4 / 2.6)・直線・PQ・HLG の組み合わせの名前と、総称・役割の名前
    (`ofx_scene_linear` はタイムラインの原色の直線、`Raw` / `ofx_raw` / `data` は変換しない)。直線は 1.0 = SDR の白 (203 nits)。
    ACES・ログ・カメラの色空間は変換できないので選ばない
  - 宣言しないプラグイン: HDR (PQ / HLG)・BT.2020 のタイムラインでは、SDR の BT.709 (sRGB の曲線、SDR の白 = 1.0) に直して渡し、
    結果をタイムラインの色に戻す (白より明るい所と BT.709 の外の色は切れる。LTV の `LTV_COLOR_HDR_AWARE` を立てないプラグインと同じ。A85)

## 3. CLAP / VST3 (音声のエフェクト)

- 付ける場所: クリップ (`Clip::audio_plugins`)・トラック (`Track::audio_plugins`)・タイムライン全体 (`SequenceSettings::audio_plugins`)。順に掛ける
- 掛かる順: クリップの音 (素材のチャンネルの割り当てのあと) → クリップのエフェクト → 音量・フェード (クリップ・トラックの音量込み)
  → トラックで足し合わせ → トラックのエフェクト → ミックス。つまりクリップのエフェクトは音量の前、トラックのエフェクトは音量の後
- グループ・マルチカメラ (`render::timeline::AudioBus`): グループのクリップのエフェクトは、中の音を足し合わせてから 1 回だけ掛け、
  そのあとでグループのクリップの音量・フェードを掛ける (中の音ごとには掛けない)。グループの中のトラックのエフェクトも、
  外のタイムラインに置いたときに同じく掛かる (グループの中で足し合わせ → 中のトラックのエフェクト → グループのクリップのエフェクト)。
  グループにするとき (`GroupClips`) は、音声トラックの音量・ミュート・エフェクトを中のトラックに写す (グループの音を鳴らす外のトラックの分は除く)
- ビットパーフェクトのタイムラインでは音声のプラグインを掛けない (ユーザーの方針。プレビューも書き出しも素材の音のまま)。
  インスペクターのエフェクトの欄・タイムラインの帯・書き出しの画面でそう知らせる (`render::bitperfect::plugin_note`)。書き出しは止めない
- 値: プラグインが公開する値 (CLAP の params、VST3 の IEditController の parameter)。インスペクターに一覧を出す (数値・オンオフ・段階。
  隠しの値は出さない。12 個を超えたら名前で絞る欄を出し、40 個まで並べる)。VST3 は正規化した値 (0〜1) のスライダー
  (**残り**: プラグインの文字の表示 (getParamStringByValue) で値を出す)。
  キーフレームは映像と同じく値ごとに打てる (タイムラインの先頭からの 256 サンプルの格子ごとに、その格子の頭の値を渡す。
  呼ぶ側の区切り方 (プレビューの 1024 サンプル・書き出しの 1 秒) によらず同じ値になる)
- 状態の保存と復元: プラグインの状態 (CLAP の state、VST3 の component と controller の state) を base64 で `PluginEffect::state` に保存する。
  開くときは 状態 → 値 の順に入れる
- レイテンシー: プラグインの遅れ (CLAP の latency、VST3 の getLatencySamples) を、ミキサーがその分だけ先の音を読んで打ち消す。
  クリップのエフェクトは素材を遅れの分だけ先から読み、トラック・グループのエフェクトはその中の音だけ遅れの分だけ先の時刻で足し合わせる。
  シーク・再生の始めにはエフェクトを初期化する (残響の尾は切れる)。クリップ・グループのクリップのエフェクトの尾はクリップの終わりで切れる。
  遅れは状態を入れたあと・プラグインが作り直しを求めたとき (CLAP の latency.changed・request_restart、VST3 の restartComponent) に
  止めて有効にし直して読み直し、変わったらミキサーが初期化して遅れの分を通し直す
- プラグインの画面: CLAP の gui 拡張 (win32)・VST3 の IPlugView を、別の OS の窓に開く (`crates/lemonteavideo-plugin/src/window.rs`)。
  画面で変えた結果は状態ごとプロジェクトに書き戻す (0.2 秒ごとに見て、変わっていたとき。窓を閉じるときにも確かめる)。対応しないプラグインは一般的な値の画面だけ
  - CLAP は有効にして無音の処理を回す (変わった値を処理のときに受け取る作りのため)。VST3 は performEdit で届いた値も値の欄に書き戻す (処理と画面が分かれた作りでは状態に入らない)
  - 書き戻す相手は並びの順番でなく `EffectUid` (起動の間だけの番号。保存しない) で見分ける。エフェクトを外す・別のプロジェクトを開くと、その画面は閉じる
- チャンネル: タイムラインが 3ch 以上 (5.1 など) のとき、プラグインがその並びに対応していれば全部のチャンネルを渡す
  (VST3 は setBusArrangements でその並びを頼み、受け付けたら。6.1 の後ろの中央は VST3 の Cs に並べ替える。
  CLAP は有効にする前に、configurable-audio-ports でメインのポートをその並び (`surround` とチャンネルの位置) にするよう頼み、
  なければ audio-ports-config の組み合わせから同じチャンネル数のものを選ぶ。メインのポートが同じチャンネル数になれば全部を渡し、
  surround 拡張でチャンネルの位置が分かればミックスの並びとの違いを並べ替える。位置が分からなければミックスの並び (L R C LFE 後ろ 横) のまま)。ステレオまでのプラグインは、エフェクトごとの「チャンネル」(`channel_mode`) で
  「前の L/R だけ」(既定。ほかのチャンネルは遅れの分だけ遅らせて揃える) か「2ch ずつ全部」(同じ設定の実体を組の数だけ作り、
  L/R・C/LFE・後ろ・横に掛ける。余った 1ch はモノラルで) を選ぶ。
  通らない 3ch 目以降 (C・LFE・サラウンド) は、ミキサーがプラグインの遅れの分だけ遅らせて L / R と揃える

## 4. LTV プラグイン (このアプリ独自)

- C ABI の DLL (拡張子 `.ltvplugin`)。どの言語でも作れる。DLL は `ltv_plugin_entry` を 1 つだけ公開し、ホストの版を受け取って
  プラグインの一覧 (`ltv_plugin_list`) を返す。**API の版**は `major.minor` (今の版は `docs/LTV_PLUGIN_API.md` の頭)。major が違えばホストは読み込まない。
  minor を上げるときの決まり (`struct_size` のある構造体と、形を変えない構造体) は `docs/LTV_PLUGIN_API.md` の「入り口と版」
- 拡張点 (種類):
  - **映像のエフェクト** (`LTV_KIND_VIDEO_EFFECT`): RGBA (8 ビット・ストレートアルファ / 32 ビット float) の画像を受け取って書き換える。値は宣言した一覧から
  - **音声の出力** (`LTV_KIND_AUDIO_OUTPUT`): 出力先の一覧を返し、開いたらプラグインのスレッドからホストのコールバックを呼んで音 (f32 のインターリーブ) をもらう。
    再生の設定の「出力の方式」に、WASAPI 共有・排他と並んで出る
  - **書き出しのあと** (`LTV_KIND_POST_EXPORT`): 書き出したファイルの場所・ffmpeg.exe の場所・長さ・解像度などを受け取り、
    設定 (値の一覧)・進み具合の報告・止める合図・作ったファイルの報告の口を使って、別の形式・解像度を作る、送るなどをする
  - **素材の読み込み** (`LTV_KIND_MEDIA_IMPORT`、1.3 から): FFmpeg で読めない形式を、読み込むときに中間ファイル (.mkv / .mka) に変換する。
    プラグインは解いた映像・音声か、FFmpeg で読めるファイルの流れ (元のファイルの映像など) を渡し、ホスト (`import.rs`) が ffmpeg.exe でまとめる。
    素材はその中間ファイルになる。変換は別のスレッドで、進み具合と中止の画面を出す。素材に元のファイル・値・曲を残し、中間ファイルがない PC では開いたときに作り直す。
    1.4 から、ファイルごとの値と曲の一覧 (「読み込み方を選ぶ」画面。`import_ui.rs`)。1 曲 = 1 素材
- 見本 (`plugins/ltv-samples`、1 つの DLL に 3 つ): 色を反転する・明るさを変える映像のエフェクト、WAV ファイルに書く音声の出力、
  ffmpeg.exe で小さい版 (720 など) を作る書き出しのあと

## 4.1 AI が作る LTV プラグイン (`ai.rs`・MCP の `plugins.rs`)

利用者の求める機能がないとき、AI エージェントが LTV プラグインを作って足せる (MCP の説明とツールで知らせる)。

```text
%LOCALAPPDATA%\lemonteavideo\ai_plugins\<名前>\plugin.json      説明 (名前・説明・DLL・ビルドの仕方・言語・作った AI・SHA-256・協力者から受け取ったか)
                                            \<名前>.ltvplugin   DLL
                                            \source\...         ソースコード (必ず置く)
%LOCALAPPDATA%\lemonteavideo\ltv_plugin_sdk\   ヘッダー・API の説明・Rust の型・見本・ひな形 (MCP の ltv_plugin_sdk が書き出す)
```

- 探すのは `<名前>\` の直下の DLL だけ (source の中のビルドの出力は探さない)。試験・自己テストは環境変数 `LEMONTEAVIDEO_AI_PLUGINS` で置き場所を変える
- MCP: `ltv_plugin_sdk` (SDK と作り方) → ソースを `ai_plugins\<名前>\source` に書いてビルド → `install_ltv_plugin` (ソースがなければ断る。置いたものは確認を待ち、画面が確認の画面を出す) →
  利用者が信頼するか `trust_plugin` (許されているとき。このサーバーの隣の `lemonteavideo.exe --plugin-scan` で調べる) → `list_plugins` に出る。`list_ai_plugins`・`get_plugin_source` で一覧とソース
- 協力者に渡す・返す (`collab.rs`・`plugin_trust_ui::bundle_ai_plugins`): プロジェクトで使っている AI が作ったプラグイン (返すときは足したもの) を `Plugins\<名前>\` (同じ並び) に
  ソースコードと一緒に入れる。ソースのないもの・AI が作ったものでないプラグインは入れない。受け取った側は開いたときに確認の画面 (「協力者の AI が作成」) で聞き、
  信頼したものだけを置き場所に写して使う (名前が同じで中身が違うものは `<名前>_2` などに置き、利用者のものを上書きしない)。AI は `list_ai_plugins` の folder・`get_plugin_source` でソースを読んで確かめられる

## 5. インターレース解除 高品質

- 方式は 2 つ: 「FFmpeg の bwdif (動き適応)」(同梱。今までどおり) と「QTGMC (VapourSynth。この PC に入っているとき)」
- 調べ方 (`lemonteavideo_media::vapoursynth::detect`): `vspipe.exe` (PATH・レジストリの VapourSynth の場所) を探し、
  `vspipe --version` と、havsfunc (QTGMC) とソースのプラグイン (L-SMASH Works / ffms2 / BestSource のどれか) を読み込む
  小さなスクリプトを実行して確かめる。結果は 1 回だけ調べて覚える
- 使い方: 素材の処理 (`SourceFx::quality_method`) に「方式」(自動・bwdif・QTGMC) を持たせる。QTGMC のときは、デコーダーが
  libavfilter の代わりに `vspipe -c y4m <スクリプト> - --start <フレーム>` の標準出力の y4m から読む (`vapoursynth::VsSource`。
  シークは開き直す。解除のあとのクロップもスクリプトで)。**プロキシは bwdif で作る** (QTGMC で読むのは元素材 = 書き出しと、
  プロキシを使わないプレビュー。**残り**: プロキシも QTGMC で作る)
- 画面: 素材の映像の確認画面で、高品質を選んだときに「高品質の方式」と「今の方式」、VapourSynth の状態、使えないときは
  「QTGMC を使うには」(入れるものと順番) を出す
- VapourSynth・QTGMC は**同梱しない** (GPL・ライセンスの無いものを含むため)。入っていなければ bwdif のまま使い、
  画面に「今の方式」と「QTGMC を使うには」の案内 (入れるもの・順番) を出す

## データの形 (プロジェクトファイル)

```jsonc
// クリップ (映像)
"video_plugins": [{ "id": "ofx:net.example.blur", "name": "ぼかし", "params": { "radius": 4.0 }, "keyframes": { "radius": [ ... ] } }],
// クリップ・トラック (音声)
"audio_plugins": [{ "id": "vst3:5653544B...", "name": "kHs Gain", "params": { "0": 0.5 }, "state": "base64...", "enabled": true }]
```

ID は `形式:プラグインの ID` (OpenFX は identifier、CLAP は id、VST3 は class ID の 16 進、LTV は id)。
値の鍵は、OpenFX・LTV は値の名前、CLAP・VST3 は値の番号 (10 進の文字列)。値はプラグインの単位 (VST3 は 0〜1 の正規化した値)。
