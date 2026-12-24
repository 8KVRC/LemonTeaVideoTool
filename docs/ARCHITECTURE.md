# アーキテクチャ設計 (v0 草案)

製品名: **LemonTea Video Tool**。コード上の名前 (クレート・exe) は **lemonteavideo**

## 前提

| 項目 | 決定 |
|---|---|
| 対象 OS | Windows 11 (第一対象)。将来の他 OS は排除しない設計 |
| GPU | NVIDIA 優先。ただしデコード・描画はベンダー非依存の API を使い、他 GPU 対応の余地を残す |
| 主素材 | OBS で録画した VRChat 映像。7680x4320、3〜12 カメラ、CFR。I444 素材あり |
| 配布 | 組織内配布 → 将来は公開配布 |

## 言語・主要ライブラリ

| 層 | 採用 | 理由 |
|---|---|---|
| 言語 | Rust (stable, MSVC) | 並行処理の安全性、Cargo、AI 支援開発との相性 |
| デコード/エンコード | FFmpeg 9.1 **LGPL 共有ビルド** + `ffmpeg-next` | 配布可能なライセンス。DLL 差し替えで LGPL 義務を満たせる |
| ハードウェアデコード | `cuda`・`d3d12va`・`vulkan` (設定で選ぶ。自動はこの順) | どれも GPU の中で縮小して取り出す。d3d11va は使わない (GPU で縮小できない) |
| 描画 | wgpu (D3D12 / Vulkan) | ベンダー非依存 |
| UI | egui (eframe) | タイムラインなど自前描画 UI に向く。即時モードで実装量が少ない |
| 音声出力 | cpal (WASAPI) | |
| 音声同期 | rustfft による相互相関 | |
| 文字起こし | whisper.cpp (`whisper-rs` 0.16, CUDA) + Silero VAD | 既定モデル large-v3-turbo。`vulkan` 機能で他 GPU 用にもビルド可能 |
| シリアライズ | serde + JSON | AI が読みやすく、diff が取りやすい |

### エンコードと FFmpeg ライセンスの扱い

- アプリ同梱の FFmpeg は **LGPL ビルド** (NVENC / AMF / QSV のハードウェアエンコードは LGPL ビルドでも利用可能)。
- x264 / x265 / fdk-aac などの GPL / nonfree エンコーダーは同梱しない。代わりに **「外部 ffmpeg.exe のパス」設定**を用意し、ユーザーが自前ビルド (例: `C:\ffmpeg\bin\ffmpeg.exe`) を指定すれば書き出しに使えるようにする。
- 書き出しは「アプリが合成したフレームを ffmpeg プロセスの標準入力に流し込む」方式を基本とする。これで上級者向けの ffmpeg コマンド直接入力と自然に両立する。

## クレート構成 (Cargo workspace)

```
crates/
  lemonteavideo-core    プロジェクトモデル、有理数時間、編集コマンド (Undo/Redo)、
                 スキーマバージョンとマイグレーション。FFmpeg 非依存。
  lemonteavideo-media   FFmpeg ラッパー: probe、デコード、音声抽出、プロキシ作成コマンド生成
  lemonteavideo-sync    音声波形の相互相関によるオフセット推定
  lemonteavideo-cli     ヘッドレス CLI: probe / proxy / sync / validate / apply / export / cut / transcribe など (一覧は `--help`、`src/main.rs` の `Cmd`)
  lemonteavideo-render  書き出し: タイムライン評価・音声ミックス・ffmpeg へ生フレーム送出・プリセット
  lemonteavideo-playback 再生エンジン (アングルごとの映像デコード、タイムライン再生、音声出力)。editor / fast 共通
  lemonteavideo-fast    高速編集 GUI (無劣化カット)
  lemonteavideo-transcribe 文字起こし (whisper.cpp + 音声区間検出)。範囲を限定して素材から直接読む
  lemonteavideo-mcp     MCP サーバー (stdio / JSON-RPC 2.0)。core の Command をそのまま公開
  lemonteavideo-editor  動画編集 GUI (実行ファイル lemonteavideo.exe)。素材・プレビュー・インスペクター・タイムライン
  lemonteavideo-convert 変換 GUI (形式の変換)
  lemonteavideo-bench   ベンチマーク (実行ファイル lemonteavideo-benchmark.exe。動画編集とは別に配る。docs/DEVELOPMENT.md)
  lemonteavideo-ui      機能共通の画面部品 (アイコン・謝辞・フォント・APP_NAME・wgpu の API の選択)
  lemonteavideo-i18n    画面の言語 (`tr!`・`tf!`・`nt!` と訳の表 `lang/*.json`)。`lemonteavideo-i18n-macros` は `tf!` の中身
  lemonteavideo-plugin  外部プラグインの読み込みと実行 (OpenFX・CLAP・VST3・LTV)。調べる (scan)・利用者の設定 (registry)。
                 render・playback・editor・mcp が使う共通のクレート (docs/PLUGINS.md)
  lemonteavideo-plugin-testkit 試験用のプラグイン (plugin の試験だけが使う)
plugins/
  ltv-samples           LTV の見本のプラグイン (ワークスペースの中)
```

### 画面の言語

日本語・簡体字中国語・繁体字中国語・韓国語・英語。環境設定の「表示」か起動時の選択画面で選び、既定は OS の表示言語に合わせる
(5 つにない言語は英語)。設定は `settings.json` の `language` (3 つの機能で共通。`lemonteavideo_ui::lang`)。

- ソースには日本語をそのまま書き、それを訳の表 (`crates/lemonteavideo-i18n/lang/{en,zh-Hans,zh-Hant,ko}.json`。日本語 → 訳) の鍵にする
  - `tr!("文")`: 差し込みのない文。`tf!("{n} 個", 値…)`: 差し込みのある文 (`format!` と同じ書き方。訳の差し込みの間違いはコンパイルエラー)
  - `nt!("文")`: 定数の表に置く文の印。出す所で `lemonteavideo_i18n::tr(…)` に通す
- 文を足したり変えたりしたら 4 つの表にも足す。足りない文は `lemonteavideo-i18n` の試験 `every_text_is_translated` が一覧にして落ちる
  (訳がなければ英語、英語もなければ日本語で出る)
- 訳の語順が違うときは `{0}` `{1}` で番号を付ける。保存するもの (プロジェクトファイル・設定の値・ID) に訳した文を使わない
- コマンドライン版・MCP サーバー・クラッシュレポートの中身は日本語のまま (言語を選ばないので `tr!` は日本語を返す)
- フォントは同梱の Noto Sans CJK の中から、言語に合う漢字の字形を選ぶ (`ui_font_face`)
- 確認用の環境変数: `LTV_LANG=en` (その言語で起動。設定には書かない)、`LTV_LANG_CHECK=ファイル` (画面に残った日本語・はみ出した文字・
  省かれた文字をファイルに書く)

### 合成 (書き出しとプレビュー共通)

`lemonteavideo-render` の 2 段構成:

1. **評価** `timeline::TimelineView::frame_at(t)` / `audio_at(t)`: 時刻 t に各トラックで何をどの重みで出すか (トランジション・
   フェード・トラックマット・マルチカメラの解決込み)。I/O のない純粋な計算で、テストしやすい。
2. **合成** `compose::Compositor`: レイヤーをデコード・描画して重ねる。`render_yuv` (書き出し) と `render_rgba` (GUI のプレビュー)。
   - 内部はプリマルチプライド RGBA の f32。トラック内は重みの足し合わせ (クロスディゾルブが正しく混ざる)、トラック間は over。
   - 全画面の映像 1 本だけの場面 (マルチカメラ編集の大半) は合成せず、デコーダーの YUV をそのまま使う高速経路。
   - 色の行列・原色・伝達関数はタイムラインの色空間 (`ColorSpace`: BT.709 / BT.601 / BT.2020 / BT.2020 PQ / BT.2020 HLG) に合わせる
     (RGB へのデコードは `Matrix::of`、合成後の YUV 変換と書き出しの色のタグも同じ。HDR の静止画・文字は `hdr.rs` で直す)。
   - 位置・文字サイズはシーケンス解像度の単位で、出力解像度に合わせて縮める。
   - 透過付きの映像はアルファを保つためソフトウェアデコード。
   - 合成とエンコーダーへの書き込みは別スレッドで並行。
3. **GPU での合成** `gpu::GpuCompositor` (プレビューと書き出しで使う。`render_to` (画面に貼る RGBA8) / `render_yuv` (書き出し) / `render_rgba` (読み戻し、テスト用)): CPU の合成と同じ流れ・同じ式 (`gpu.wgsl`) を wgpu で行う。
   - 素材の読み込み (デコーダー・静止画・文字の画像) は CPU の合成と共通 (`compose::Sources`)。
   - 動画は YUV のまま送り (`VideoDecoder::open_gpu`。4:2:0 / 4:4:4、透過付きは RGBA)、RGB への変換も GPU で行う。4:2:0 の色差は双線形で補間する
     (CPU の swscale は 2x2 画素で同じ色差なので、色の境目だけ少し違う)。デコーダーでは拡大せず (縮小だけ)、画面に収まる大きさへの拡大は
     GPU で swscale と同じバイキュービック (B = 0、C = 0.6) で行う (`fs_scale`)。
   - 送った素材を「変換」でプリマルチプライドの Rgba16Float にし、配置 (拡大・回転・移動、双線形補間) して重ねる。1 フレームの描画を命令の列に集めて送る。
     仕事の量が多いフレームは何回かに分けて送る (`split_ops`。大きな描画は横の帯に分ける。結果は同じ)。Windows は 1 回の仕事が約 2 秒を超えると GPU をリセットし、
     画面と同じ装置を失うため (内蔵 GPU で 8K のエフェクト)。
   - 装置は外から渡す (`gpu::Gpu`)。プレビューは画面 (egui) と同じ装置で合成し、出来た RGBA8 の画像をそのまま画面に貼る (読み戻さない)。
   - 書き出しは YUV への変換も GPU で行って読み戻す (全画面の映像 1 本だけの場面は CPU と同じ高速経路 `compose::fast_yuv`)。`ExportSpec::gpu` で装置を渡す (editor は画面と同じ装置、CLI・MCP は画面なしで作る)。
   - GPU そのものの失敗 (`GpuFailure`: 装置・大きさの上限・描画の誤り・メモリ不足・パニック) では CPU の合成に切り替える (書き出しはそのフレームから)。OpenGL の環境では GPU で合成しない。
   - CPU の合成との一致はテストで確かめる (`gpu.rs` の tests。単色・文字・配置・マット・グループ・静止画・透過動画は差が最大 1、4:2:0 の動画は同じ式の参照と最大 1)。
   - 速さの比較: `cargo run --release -p lemonteavideo-render --example compose_bench -- <proj> [幅] [開始秒] [秒数] [proxy|original]`

速度 (RTX 5090、8K 素材から 4K、文字・画像・トランジションあり): CPU の合成で約 18fps。デコード (RGBA 変換) と CPU 合成が主な負荷。
プレビューと書き出しは GPU で合成する (compose_test の 4K: プロキシ 26.6 → 357 fps、元素材 18.4 → 41 fps。GPU が失敗したらそのフレームから CPU)。合成のない区間は従来どおり高速。

### 動画編集の再生

- 音声: `lemonteavideo_render::mixer::Mixer` (書き出しと同じミキサー) で作った音を cpal で鳴らし、再生したサンプル数を時計にする。
- 映像: `lemonteavideo_playback::timeline::PreviewRenderer` が合成エンジンを別スレッドで動かし、UI は最新のフレームを表示する。
  素材はプロキシを優先 (`media_uses_proxy_with`)。編集のたびに `Editor::revision` が増え、再生エンジンへ新しいプロジェクトを渡す。
- 数値のドラッグなど連続した操作は `Editor::apply_merged` で 1 回の「元に戻す」にまとめる。
  複数のクリップに対する操作 (分割・削除・映像と音声の配置) は `apply_batch` で 1 操作。

### 文字起こしの流れ

1. 素材の指定範囲を 16kHz モノラルで読み出す (`AudioReader`)。長い範囲は約 5 分ごとに区切り、境目は静かな位置を選ぶ。
2. Silero VAD で発話区間だけを取り出してつなげ、Whisper に渡す (無音・BGM での幻覚を防ぎ、速くなる)。
   whisper-rs の `WhisperState::full` は whisper.cpp 内部の VAD を通らないため、自前で区間の切り出しと時刻の対応付けをしている。
   歌声は VAD が拾わないため、歌詞も必要なときは VAD を切る (`--vad 0`、GUI の「歌や BGM 付きの声も文字起こしする」)。
3. 長い区間に短い一言だけ、前後 20 秒に何もない短い一言、などの典型的な幻覚を除く。
4. 結果は素材内の時刻で `Project::transcripts` に保存。シーケンス上の時刻へは表示時に変換する。

速度 (RTX 5090、large-v3-turbo): 会話中心の 10 分を約 10 秒 (実時間の約 50〜60 倍)。

ハードウェアデコード: `lemonteavideo-media/src/hw.rs`。経路は CUDA (NVDEC + scale_cuda)・D3D12VA (+ scale_d3d12)・Vulkan (+ scale_vulkan)。
全機能共通の設定 `decode_path` (自動・各経路・CPU。環境変数 `LEMONTEAVIDEO_DECODE_PATH` で上書き)。自動は CUDA → D3D12VA → Vulkan の順に、
素材ごとに装置を作れた経路を使う。D3D12VA・Vulkan は 4:2:0 (8〜10 ビット) だけ (縮小した nv12 / p010 のまま取り出して、出力の形式へは CPU で)。
CPU へ戻すのは 3 段: `hw::probe` (同梱の ffmpeg で作った試験用の動画を各経路でデコード。使えない経路は選べなくし、自動でも飛ばす)、
開くとき (装置を作れない・扱えない形式なら次の経路)、読んでいる途中 (失敗したら `VideoDecoder` が CPU で開き直して続きから)。
画面の描画 (wgpu) の API もこれにそろえる (Vulkan を選んだときは Vulkan、ほかは DirectX 12。`lemonteavideo_ui::wgpu_backend`、書き出し用の `gpu::Gpu::headless` も同じ)。

scale_cuda は、その PC で初めて使うとき、ドライバーの翻訳に 7 秒ほどかかる (結果は `%APPDATA%\NVIDIA\ComputeCache` に残る)。動画編集・高速編集は起動のときに裏で済ませる (`hw::warm_up_cuda`)。済む前に開いたプレビューのデコーダー (`hw::with_quick_start`・`quick_start_thread`) は、済むまで CPU で縮める。書き出しと 16K・32K のタイルは、縮め方が途中で変わらないように、または GPU の上でつなぐために、準備を待つ。

実行ファイルの依存:
- `lemonteavideo-fast` (高速編集): core・media・playback・ui (GPU 合成なし)
- `lemonteavideo-convert` (変換): media・ui
- `lemonteavideo-bench` (ベンチマーク): core・media・render・ui (文字起こしを使わないので CUDA の DLL は要らない)
- `lemonteavideo-editor` (動画編集本体)・`lemonteavideo-mcp` (MCP サーバー。core のコマンドをそのまま公開): render・playback・plugin ほか

## 各機能の実現方法

起動時間・メモリを左右するのは「起動時に何を初期化するか」なので、**実行ファイルを分ける**方式にする。

- 高速編集 `lemonteavideo-fast.exe`: GPU の合成と Whisper を使わない (描画は wgpu)。`-c copy` 中心の切り出し。
- 動画編集 `lemonteavideo.exe`: Whisper などの重い機能は使用時に遅延ロード。

## 素材の映像の処理 (インターレース解除・比率・クロップ) と外部プラグインの土台

- 設定は素材ごと (core `source::SourceFx`、`Media::fx`)。処理のあとの大きさ・フレームレートは `SourceFx::output` / `Media::video_out` で、
  core だけで計算できる (FFmpeg に依存しない)。素材の時刻 (秒) は変えないので、クリップ・速度・文字起こし・同期の時刻の対応はそのまま。
- デコード: media `source_fx` に、素材の場所 → 処理を登録する (`sync_project`。動画編集は毎フレーム、プレビューの合成と書き出しは要求ごとに)。
  `VideoDecoder` は開くときに登録を引き、解除・クロップ・プラグインを libavfilter のグラフ (`lavfi_chain` → `FilterPipe`) でデコードした
  フレームに掛ける (そのときは CPU でデコード)。画素の縦横比はフィルタにせず、出す大きさ (`width` / `height`) で反映する (縮小と同時)。
  登録が変わると `generation` が進み、合成のデコーダー・マルチカメラのタイル・サムネイルは開き直す。
- 高品質 = bwdif (send_field)、Bob = setfield + separatefields、IVTC = fieldmatch + decimate + bwdif (interlaced のみ)、
  フィールドをずらす = separatefields → 最初の 1 フィールドを捨てる → weave。
- 高品質の方式 (`SourceFx::quality_method`: 自動 / bwdif / QTGMC): QTGMC は同梱しない (GPL を含む)。利用者がこの PC に入れた
  VapourSynth と havsfunc があれば、`media::vapoursynth` が素材ごとのスクリプトを書いて `vspipe -c y4m` の標準出力を読む
  (`FilterPipe` は通らない。デコーダーが y4m を読む別の経路)。1 フレームも読めなければ、その素材は bwdif で読む。プロキシは方式によらず bwdif で作る。
- 透過付きの素材のプロキシ (media `matte`): 色と音声の `<名前>_Proxy.mkv` と、透明 (アルファマット) の `<名前>_Proxy.alpha.mkv` の 2 つの
  H.265 にする。透過付きの形式 (ProRes 4444・PNG・アニメーション) は GPU で読めないものが多く、H.265 には透明を入れられないため。
  素材のデコードは 1 回 (ffmpeg の中で色とマットに分け、同時にエンコードする)。色はアルファを掛けたもの (縮小・圧縮で隠れた色が縁に
  にじまない) で、色のファイルのタグで見分ける。`VideoDecoder` を RGBA で開くとマットも一緒に読み、ストレートアルファの 1 枚に戻すので、
  合成・サムネイル・マルチカメラは元素材の RGBA と同じに扱える。持ち方は `ProxyRef::alpha`。アルファマットがなければ使わず、元素材で
  表示する (`Media::proxy_ready`)
- アルファマットの名前 `<本体の名前>.alpha.<拡張子>` (core `io::alpha_matte_path`) は、OBS のプラグイン Alpha Recorder と同じ規則。
  録画の本体とマットは別々の素材として読み、グループにするとき (`CreateGroup`・`GroupClips`) にトラックマットを設定する
  (`command::matte_pairs`)。方式は `MatteMode::LumaOnBlack`: OBS の録画の本体は黒い背景に重ねた絵なので、半透明の縁の色はすでに黒と
  混ざっている (直線の光で混ぜるので、信号の値はおよそ アルファ^(1/2.2) 倍。実際の録画で確認)。普通の明るさのマットだとアルファが
  2 回掛かって縁が暗くなるので、混ざる前の色に戻してから重ねる (`hdr::Target::on_black_power`)。マットだけ最後の 1 フレームほど短い録画が
  あるので、5 フレームまでの不足は本体の長さに延ばし、最後のマットを続ける。逆に本体の最後のフレームが「表示しない」印で読めない録画も
  あり、そこは `FrameCursor` が最後に読めたフレームを出す (0.1 秒まで。再生でも、そこへ直接シークしても同じ)
- プロキシは処理を焼き込んで作る (ffmpeg.exe の -vf に同じフィルタの文字列。`ProxyRef::source_fx` に処理の印)。処理が違うプロキシは使わない。
- 読み込み時の確認 (editor `source_ui`): ファイルの情報 (field_order・画素の縦横比) → フレームの印 → idet で調べ、インターレースの素材は、
  既定では自動で解除する (環境設定の「インターレース素材は自動で解除」。オフなら確認画面)。画素が正方形でないプログレッシブの素材と、映像トラックが
  2 本以上あるプログレッシブのファイルは確認画面を出す。「プログレッシブ」と書かれた素材は idet で覆さない (細かい絵で誤る。8K の録画が TFF と出た)。
  フィールドの順の情報がなければ、TFF・BFF で解除した映像を左右に並べてコマ送りで見せる。
- 素材の外部プラグイン (`SourceFx::plugins`、`SourcePlugin` trait と `register_plugin`): 形だけで、中身のプラグインはない (使っていない)。
- クリップ・トラックの外部プラグインのエフェクト (OpenFX・CLAP・VST3・LTV) は別の仕組み: `lemonteavideo-plugin` クレートが DLL を読み、
  合成 (映像。`compose::Sources::plugin_frame`) とミキサー (音声) が掛ける。保存は `Clip::video_plugins` / `audio_plugins`、
  `Track::audio_plugins`。詳しくは `docs/PLUGINS.md`。

## 8K × 最大12カメラへの対応方針

- 8K を12本同時にリアルタイムでデコードするのは非現実的 (RTX 5090 の NVDEC でも 8K60 は数本が限界)。**マルチカメラ表示はプロキシ必須**とする。
- プロキシは2段階を用意する:
  - グリッド表示用: 短辺 360px (計画書のコマンド相当)
  - プログラムモニター用 (任意): 短辺 1080px など、選択中アングルだけ高解像度で表示
- **プロキシの GOP を短くする** (`-g` を fps/2 程度)。長い GOP はシーク・スクラブの反応を大きく悪化させるため。
- 書き出し時だけ元の 8K をデコードする。

## I444 素材

- NVDEC は **HEVC 4:4:4 のデコードに対応**するが、**H.264 4:4:4 には非対応** (CPU デコードになる)。OBS で I444 を録る場合は HEVC を推奨。
- 内部の合成パイプラインは RGBA 16bit float で処理し、4:4:4 の情報を書き出しまで保持する。

## AI 操作

1. すべての編集操作を `Command` (シリアライズ可能な enum) で表現し、Undo/Redo と共通にする。
2. プロジェクトファイルは整形済み JSON。スキーマを `docs/PROJECT_FORMAT.md` に記載する。
3. CLI で validate / apply-commands / render をヘッドレスで実行可能にする。
4. MCP サーバー (`lemonteavideo-mcp`) は 1 のコマンド群を `edit` ツールでそのまま公開する薄い層。
   - プロジェクトはメモリ上で編集し、`save_project` で保存する。開いた後に別アプリ (プレイヤー) が保存していたら上書きしない (プレイヤー側も同様に確認する)。
   - 1 回の `edit` で送られたコマンドはまとめて成功するか、まとめて取り消される。
   - 時刻は `"601/60"` のほか、AI が書きやすい `12.5` や `"1:02:03.5"` も受け付ける (保存形式は常に分数)。
   - 結果は AI が読みやすい日本語のテキスト (ID 付き) で返す。
   - ツールの中身は `lemonteavideo_mcp::ops` (ライブラリ) にあり、動画編集の画面も同じものを使う。
   - 起動中の動画編集の画面への接続は `lemonteavideo_mcp::link`: 画面が 127.0.0.1 で待ち受け、接続先と合言葉を `%LOCALAPPDATA%\lemonteavideo\gui\<pid>.json` に書く。
     MCP サーバーはツールの呼び出しをそのまま画面に送り、画面は更新の合間 (マウスを押していない間) に自分の `Editor` で実行する (`editor/src/ai_link.rs`)。
     時間のかかるもの (文字起こし・書き出し・`get_frame`) は、MCP サーバーがプロジェクトの写し (`snapshot`) で実行し、文字起こしの結果だけを `edit` で画面に足す。

## 開発フェーズ

| フェーズ | 内容 | 状態 |
|---|---|---|
| 0 | 環境構築・設計・プロジェクト形式・音声同期・多画面再生の試作 | 着手 |
| 1 | 高速編集 (切り出し) | |
| 2 | マルチカメラ MVP (ネスト、自動同期、切り替え、分割、書き出し) | |
| 3 | 音量・ラウドネス、トランジション、マーカーとチャプター、画像と位置調整 | 基盤・動画編集 GUI の第 1 版 |
| 4 | 文字起こしと字幕 | 着手 (CLI・プレイヤーの範囲指定文字起こし、字幕書き出し) |
| 5 | MCP | 着手 (起動中の動画編集の画面も操作できる。一覧は `crates/lemonteavideo-mcp/src/tools.rs` の `list`) |
