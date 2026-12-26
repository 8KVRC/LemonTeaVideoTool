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
  lemonteavideo-convert 変換 GUI (動画サイト向け・どこでも再生などに作り直す、形式だけ変える)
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
     (CPU の合成が素材を RGB で読むときも、同じ位置から補間する正確な計算を使う: `media::exact_rgb`。swscale の既定の速い計算では 1〜2 段暗くなり、
     16 ビットの RGB では白が 0.4% 低くなる。CPU と GPU の明るさは同じで、色の境目だけ補間の仕方がわずかに違う)。デコーダーでは拡大せず (縮小だけ)、画面に収まる大きさへの拡大は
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

ハードウェアデコード: `lemonteavideo-media/src/hw.rs`。経路は CUDA (NVDEC + scale_cuda)・D3D12VA (+ `d3d12_read.rs`)・Vulkan (+ scale_vulkan)。
全機能共通の設定 `decode_path` (自動・各経路・CPU。環境変数 `LEMONTEAVIDEO_DECODE_PATH` で上書き)。自動は CUDA → D3D12VA → Vulkan の順に、
素材ごとに装置を作れた経路を使う (合成の GPU が AMD なら、Vulkan を D3D12VA より先に。`hw::auto_order`)。D3D12VA・Vulkan は 4:2:0 (8〜10 ビット) だけ (縮小した nv12 / p010 のまま取り出して、出力の形式へは CPU で)。
D3D12VA の縮小は、FFmpeg の `scale_d3d12` (D3D12 のビデオプロセッサー = ドライバーの縮小) を使わず、`d3d12_read.rs` の計算シェーダーで行う (横と縦に分けた
Lanczos。CPU・CUDA と同じ縮め方)。ドライバーの縮小は、RX 7900 XTX で絵がたまに帯の形に暗く・明るくなり (縦横 64 に割った境目で、同時に読んだ別の素材にも
同じ位置に出る)、UHD 630 でたまに空の絵を返し、NVIDIA では BT.2020 の印のある映像が全部 0 になった。`LEMONTEAVIDEO_D3D12_READ=ffmpeg` で前の読み方に戻せる (比べるとき)。
Vulkan の縮小は双線形しか選べないので、一度に半分より小さくせず、半分ずつ重ねる (`hw::vulkan_scale`)。
CPU へ戻すのは 3 段: `hw::probe` (同梱の ffmpeg で作った試験用の動画を各経路でデコード。使えない経路は選べなくし、自動でも飛ばす)、
開くとき (装置を作れない・扱えない形式なら次の経路)、読んでいる途中 (失敗したら `VideoDecoder` が CPU で開き直して続きから。Vulkan がその形式に
対応していないだけなら、残りの経路を先に試す)。
画面の描画 (wgpu) の API もこれにそろえる (Vulkan を選んだときは Vulkan、ほかは DirectX 12。`lemonteavideo_ui::wgpu_backend`、書き出し用の `gpu::Gpu::headless` も同じ)。

scale_cuda は、その PC で初めて使うとき、ドライバーの翻訳に 7 秒ほどかかる (結果は `%APPDATA%\NVIDIA\ComputeCache` に残る)。動画編集・高速編集は起動のときに裏で済ませる (`hw::warm_up_cuda`)。済む前に開いたプレビューのデコーダー (`hw::with_quick_start`・`quick_start_thread`) は、済むまで CPU で縮める。書き出しと 16K・32K のタイルは、縮め方が途中で変わらないように、または GPU の上でつなぐために、準備を待つ。

実行ファイルの依存:
- `lemonteavideo-fast` (高速編集): core・media・playback・ui (GPU 合成なし)
- `lemonteavideo-convert` (変換): core・media・ui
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
- 「協力者に渡す」「協力依頼者に返す」の写し方 (core の `copy`): 元と書き込み先が同じ HDD (media の `drive_queue::same_hdd`。物理ディスクの番号と、
  シークの遅れの有無で見分ける) なら、256 MB 読み終えてからまとめて書くのを繰り返す。どちらも OS のキャッシュを通さない (通すと、書き込みが後から
  次の読み込みと重なる)。測った値と、塊の大きさを決めた理由は `copy.rs` の頭にある。測り直すには `tests/package_speed.rs` (リリース版で)
- HDD にある動画の無劣化カット・結合・変換 (media の `remux`・`fast_io`): ffmpeg.exe の `-c copy` は映像の 1 コマずつ読むので、細切れに並んだファイル
  (何本も同時に録画した HDD など) では、HDD の速さの 3 分の 1 ほどしか出ない。そこで FFmpeg のライブラリを使って、アプリの中で写す (`cut::in_app`・
  `cut::join_in_app`、convert の `fast_job`)。`BigReader` は OS のキャッシュを通さずに 16 MB ずつ、次の分を裏で先に読み、`Sink` は同じ HDD なら 256 MB ずつ
  交互に、違うドライブなら裏のスレッドで 16 MB ずつ書く (core の `copy`)。`copy`・`concat` の時刻・印などの決まりは FFmpeg の fftools に合わせてあり、
  できるファイルは ffmpeg.exe と 1 バイトも違わない (`tests/remux.rs`)。高速編集は、下の `join` をまず使う。
  違うのは、MP4・MOV の目次を先頭に置くとき (変換) だけ: ffmpeg.exe は書き終えてから全体を書き直すが、ここでは場所を先に空けておく (余りは free の箱。
  元の大きさの 2% を超えるなら、ffmpeg.exe と同じく書き直す)。確かめた形式 (`proven_input`・`proven_output`) だけで使い、つまずいたら ffmpeg.exe でやり直す
- 高速編集の切り出しと結合 (media の `cut::join_at_once`・`remux::join`): 1 区間でも、いくつかの結合でも、元から 1 回で書く。ffmpeg.exe の `-ss`・`-to`・
  `-c copy` は復号の順の時刻で切るので、B フレームのある映像では、終わりのコマの手前が抜ける・映像が音声より遅れて始まる。`join` は表示の順で切る。端と
  つなぎ目の決め方は `join` の説明にある (映像は、範囲の中のコマが全部入るいちばん手前で切り、前の GOP がないと復号できないコマは入れない。つなぎ目から
  始まる HEVC の CRA は、NAL の種類だけを BLA に替える。MOV・MP4 の PCM は 1 サンプルずつ切り、ほかの音声は、頭では「鳴らさない」印で合わせ、つなぎ目では
  パケットが途切れずに続く所を選ぶ)。結合は、読み書きが半分で済み、途中のファイルの分の空きも要らない。確かめた入れ物で、どの範囲も同じ形式 (復号に要る
  SPS などまで同じ。`remux::joinable`) のときだけ使い、ほかは区間ごとに切り出してからつなぐ (`cut::copy_segment` か ffmpeg.exe と、`cut::join_files`)。
  タイムコードと章のトラックは写さない (`remux::remade`。`cut::streams` の一覧からも除く): 中身が頭から終わりまで続く 1 つのものなので、途中から切り出すと、
  その前の分の空白が頭に付く。入れ物の書き手が、題名などの情報の「timecode」と章から作り直すので、「timecode」を最初に映るコマの値に進め、章を範囲の中だけに
  切って渡す。ffmpeg.exe の concat は、MOV・MP4 の PCM の音声をつなぎ目のたびに前へずらす (隙間のある時刻のまま渡すが、この入れ物の PCM は隙間を書けず、
  詰まる。60 fps の録画で 1 か所 0〜25 ミリ秒、積み重なる)。後からつなぐときも、隙間は無音で埋める (`remux::Options::fill`)。`tests/remux.rs` の `joins_at_once`・`once_with_…` は、できたファイルを元のファイルと、
  復号した絵・音のサンプル・時刻まで比べる。実際の録画で確かめるには `joins_real_files`
- 変換 (convert) は「調べる (`look`) → 計画 (`make`) → 実行 (`exec`)」に分かれ、計画は実際のファイルなしで試験できる。画面で選んだこと (`Want`) と調べたこと (`Look`) から、ファイルごとに
  「要らない (`Kind::Ready`)・映像は写す (`Copy`)・作り直す (`Make`)・できない (`Refused`)」を決める。
  - 形式の決まりは、動画編集の書き出しと共通 (media の `codecs`・`formats`。**どちらか片方だけを変えない**): 映像の形式 (`Codec`。名前・説明・書ける大きさとコマの数・色・エンコーダーの引数 `CpuJob`)、
    コンテナと音声の形式 (`VIDEO_FORMATS`・`AudioFormat`・`audio_args`)、決まった組み合わせ (`Combo`。「小さくして保存」「どこでも再生」と、書き出しの web・legacy の「種類」)
  - 映像の設定は書き出しと共通: 画質は `presets` の legacy (H.264)・web (AV1) の値、動画サイト向けは `sites::plan`・`encoder_args`。変換では `presets::faster` で 1 段軽くする (NVENC の p7・2 パス →
    p5・先読みだけ。大きさも SSIM もほぼ同じで 3 倍速い)。大きさを決めるとき (`make::within`) は、画質を固定したうえで、上限から計算した最大ビットレート (VBV) で頭打ちにし、超えたら下げて作り直す (2 回まで)。
    解像度とコマの数は、選んだ値から始めて、足りなければ下げる。目安 (`LADDER_60`・`LADDER_30`) は、8K の録画 4 本を H.265 で大きさ・コマの数・ビットレートを変えて作り、VMAF で比べて決めた
  - エンコーダーは NVENC → AMF → QSV → CPU (x264・x265・SVT-AV1 など) → OpenH264・Kvazaar の順に、その大きさで 2 コマ書けるかを確かめて選ぶ (`exec::encoder_for`。1 度確かめたら覚える)
  - カスタムには、GPU で作らない形式もある (`codecs::CpuJob`)。画質の「標準」は、同じ録画で H.265 の標準と VMAF が同じになる値
    - H.266 (libvvenc。`faster`): `poc0idr=1` ではじめのコマをキーフレームにし、間隔は 4 秒。`ifp=1` は外さない: ないと、2 秒より短くて絵がずっと同じ動画で、1 コマも書かれずに成功で終わることがある
      (はじめの 1 コマが出る前に入力が終わると、残りの取り出しを ffmpeg がやめる)。10 ビットでしか書けない。大きさを決めるときは平均ビットレートで (画質の固定 + 最大ビットレートは 2 倍近く超えた)
    - VP9 (libvpx。`good` の 4): Intel の GPU にもエンコーダーはあるが、画質がずっと低く、速くもなかったので使わない
    - H.263 (ffmpeg の h263p): 2048x1152 までの、4 の倍数だけ。主に AVI 用 (MP4 には入れられない)
    - H.262/MPEG-2・MPEG-1: MPG 用。1 秒のコマの数は決まった 8 つだけなので、近いもの・割り切れるものに合わせる (`Codec::rate`)。規格の段階ごとの最大ビットレートとバッファーを守る
      (守らないと、MPG を書くときにバッファーが足りなくなる)。`-q:v` では上限が効かないので、平均を上限いっぱいにして `-qmin` で画質を決める。MPG は、映像に合わせて MPEG-2 (`-f vob`) か MPEG-1 (`-f mpeg`) の形で書く (`formats::muxer_args`)
      MPEG-1 で小さいもの (396 マクロブロック・30 fps まで) は、どの機器でも再生できるように決められた範囲 (1.856 Mbps・バッファー 40 KB) に収める。「どこでも再生」の MPG は、いつもこの範囲 (352x240 の枠・30 fps まで。`Combo`) で作る
    - H.261: 352x288 と 176x144 だけ、30 fps まで。縦横比を保って縮め、余った所は黒い帯にする (`Work::frame`)
    - AVI: 1 秒のコマの数を `-r` で書く (`make::avi_rate`・`own_video`)。書かないと、写した映像では時刻の単位から決まり、MKV からなら 1000、MOV からなら 600 になる。
      音声の時刻を書く所がなく、頭から続けて鳴るので、遅れて始まる分と抜けを無音で埋め、MP3・MP2 のエンコーダーが頭に足す分 (1105・481 サンプル) を先に削る (`formats::audio_args_in`)。削らないと、音がその分遅れ、
      ffmpeg が頭を 0 秒にそろえようとして映像にも空のコマを入れる (`-avoid_negative_ts disabled` でも止める)
    - MPEG-4 Part 2: AVI では印を XVID にする (ffmpeg の既定の FMP4 は、古い機器が知らない)。「どこでも再生」の AVI は、DivX 対応の DVD プレーヤーなどで決められていた範囲 (720x480 の枠・30 fps・4.854 Mbps・
      バッファー 384 KB。`Make::player`) で作り、幅と高さを 16 の倍数にする (`codecs::sixteens`。16:9 なら 720x400。16 の倍数でないと乱れる機器がある)
    - Cinepak・Sorenson Video (SVQ1): エンコーダーが CPU のコアを 1 つしか使えず、とても遅い (2K の Cinepak は 1 コマに 3 秒)。`parts` が 30 コマずつに区切って、ffmpeg をいくつも同時に動かし、あとでつなぐ。
      ビットレートを指定できないので、大きさは決められない (`Codec::sizable`)。見込みは、3 か所で 1 組ずつ同時に作り (`parts::trial`。遅いものは 12 秒ほどで済むコマ数)、エンコーダーの時間だけを測って、同時に作る数から計算する
    - WMV・VC-1: ffmpeg で作れるのは WMV 8 までなので、OS に入っているエンコーダーを使う (media の `wmv_encoder`。Windows では Media Foundation)。ffmpeg の引数の形 (`-c:v wmv3_mf`・`vc1_mf`) で書いておき、
      動かすときに media の `own_video` が 2 つに分ける: ffmpeg から圧縮しないコマを受け取って映像だけの MKV を作り、元の音声などと ffmpeg でまとめる (Cinepak・Sorenson Video も同じ)。
      **Linux・Mac に対応するとき**は `wmv_encoder` の中の `imp` (今は `windows.rs` と、何もしない `none.rs`) を替えるだけでよい。使えない OS では、VC-1 は選べず、WMV は WMV 8 になる
    - H.264 より古い形式は、色の印を書けない入れ物 (AVI・WMV) に入れたり、印を見ない機器で再生したりする。色は大きさから決められるので、小さい映像は BT.601 に直して書く (`Codec::color`)。
      `scale` で色の行列を変えるとき・RGB にするときは、必ず正確な計算 (`codecs::EXACT`) を付ける: ないと切り捨てが重なって、暗い所が 3 段ほど沈む (`exec` の `dark_colors_stay` が、色の値まで確かめる)
  - カスタムの欄は、書き出しの「custom」と同じ部品: 一覧 (検索欄つき) と引数の欄は ui の `codec_list`、ffmpeg のエンコーダーの一覧と標準の引数は media の `encoders`。
    よく使う形式の引数だけを書き換えたときは、いつもの作り直し (`Make::own`)。ffmpeg のエンコーダーを名前で選んだとき (`VideoMode::Raw`・`Kind::Raw`) は、直し・大きさ・コマの数だけをこちらで決めて、ffmpeg を 1 回動かす
    (見込みは出さない。コンテナに入れられるかは ffmpeg に任せる)
  - レターボックス (media の `letterbox`): 一覧へ出したあとに、裏で 1 本ずつ調べる (`App::look_for_bands`。調べ終わるまで、そのファイルは変換を始めない)。キーフレームだけを全体から 16 コマ読み (キーフレームの少ない動画は、間のコマも)、
    コマごとに 4 つの端で、端の色と違う所が始まるまでの深さを測る (`edges`)。端まで絵のあるコマが見つかれば、そこでやめる。帯がありそうなら、80 コマまで足して確かめる。
    誤って絵を削るのがいちばん困るので、「端がずっと黒い」だけでは帯とみなさない (暗いライブの録画では、よくある): 全部のコマの中でいちばん浅い所に、まっすぐな境目が何コマも見えていて、帯の中が一様なときだけ (`decide`)。
    片側だけの帯・黒でない帯は、もっとはっきりしているときだけ。帯の中に字幕などが映るなら、向かいの帯も残す。
    - 切り抜く範囲 (`trim`) は、偶数の位置へ内側にそろえ、決まった比率 (`RATIOS`。1.85・1.90・2.39 は DCP の画素数の比) に 3% まで近ければ、絵を両側から同じだけ削って合わせる。比率は、画素の縦横比を掛けた、見せるときのもの
    - 範囲は元の画素 (回す前の向き) で持ち、ffmpeg に渡すときだけ回す (`make::turned`。ffmpeg は、回してからフィルターを掛ける)。ほかの直しと同じ `SourceFx` に入れるので、できあがりの大きさ・選べる解像度・古い形式の大きさの決まりは、削ったあとの絵で決まる。
      大きさの決まった H.261 では、削ってから収めるので、残る帯がいちばん細くなる
    - 切り抜きは CPU のフィルターで行う。CUDA の上でもできるが (n9.1 の `scale_cuda` は `crop` の範囲を読む)、8K でも 2〜3% しか速くならず、範囲を読まない版の ffmpeg では絵がつぶれるので使わない
    - 直したときは、実際の録画でも確かめる: `LTV_LETTERBOX_FILES` にファイルの一覧 (改行区切り) を入れて、ignored の `letterbox::tests::real_files` (189 本で、見つけたのは本当に帯のある 2 本だけだった)
  - 音声 (`formats::audio_args`): Vorbis は品質で作る (`-q:a 9`。ビットレートの指定は 44.1・48 kHz の、チャンネルの数ごとに決まった範囲でしか使えない)。大きさを決めるときだけ、ビットレートの上限のある形
    (`vorbis_within`) に替える。Opus・Vorbis は 3 チャンネルからの並びが決まっている (`LAYOUTS`。AC-3 の 5.1 は後ろの 2 つが「横」で、そのままでは Opus が作れない)。WMA は 48 kHz のステレオまで。
    `exec` の `makes_every_sound` が、チャンネルの数・並びと周波数の違う音声から全部の形式を作り、鳴る場所まで確かめる
  - 読み方は速い順に試す (`Make::decodes`): 大きさと形式を変えるだけなら、デコード・縮小・エンコードを CUDA の上で。インターレース解除・回して見せる動画・HDR・フルレンジ・BT.601 は CPU のフィルターで。
    HDR → SDR は、動画編集と同じ計算 (`media::tone`) を 65 段の LUT (.cube) にして掛ける
  - AAC に CoreAudio AAC を使うときは、映像と PCM の音声を 1 つのファイルに作ってから、その音声だけを AAC にする (元を 2 回読まない)
  - 見込み (`estimate`): 元のキーフレームから、真ん中を 3 秒、ほかの 4 か所を 1 秒ずつ、実際と同じ設定で作って測る。大きさは、短く作った分だけ多いキーフレームの分を直し、時間は、長さの違うものどうしの差から起動の分を除く。
    裏で 1 つずつ測り、変換を始めるときは動いている 1 か所を待ってから始める (GPU のエンコードを重ねない)
  - 初めて起動したときに選ぶ使い方 (`ui::experience`) で、古い映像の直しが変わる (ベテランだけ、インターレース解除・比率の反映が手動。はじめのカードは、どれも「小さくして保存」)。変換だけを先に開いて選んだときは `convert_experience` に書き、
    動画編集は次に開いたとき、聞き直さずに反映する。WebM (AV2) を足すときは、`formats::Combo` と `codecs::Codec`、書き出しの web のための `presets` (`variant`) に足す
- 書き出しで、GPU で作らない古い形式を作るとき (render の `finish`): 合成したコマを、その形式で書ける大きさ・コマの数・色にしてから ffmpeg に渡す。決まりは変換と同じ `codecs`
  - `finish::plan` が、引数の `-c:v` から形式を見分けて決める (コマンドライン版の `--args`・引数の直接指定・キューのどれでも同じになる)。合成する大きさ (`canvas`) と、できあがりの大きさ (`out`) は別: 16 の倍数などに丸めて縦横比が
    少し変わるときは、タイムラインの縦横比の 2 倍ほどの大きさで合成し、縮めるときに合わせる (そのまま合成すると、細い帯が付く)。フィルターを掛けるときは、丸めの誤差が重ならないように、合成したコマを 10 ビットで渡す
  - legacy は、HDR・広い色域のタイムラインを SDR にする (`ExportSpec::sdr`)
  - WMV・VC-1・Cinepak・Sorenson Video は、ffmpeg にはコマを整えるところまでを任せ、その標準出力から受け取って映像だけのファイルにし、最後に音声とまとめる (`own_video::Fed`)
  - 音声 (`finish::fit_audio`): MP3・MP2・WMA は 48 kHz のステレオまでなので、混ぜて・周波数を変えて書く。AVI の、頭に足される分を先に削るのも変換と同じ
  - 全部の形式で、大きさ・コマの数・色・映像と音声の時刻を確かめるのは、render の `tests/old_formats.rs`
- 変換で音声も変えるときは、先に音声だけを別のファイルに作ってから、映像と一緒に写す (convert の `run_copy`)。別に作った音声は、元の映像の頭を 0 とする時刻のまま
  使う (`remux::Input::zero`。音声の頭にそろえ直すと、遅れて始まる音声がずれる)。元を 2 回読むので、SSD に書くときは ffmpeg.exe に任せる (470 と 290 MB/s)。
  CoreAudio AAC は生の PCM を渡すので、遅れて始まる分と途中の抜けを無音で埋めておく (`sound_stays_in_place`)。
  速さを測り直すには `tests/remux.rs` の `remux_speed` と、convert の `convert_speed` (リリース版で)
- 見つからない素材の場所を直す: プロジェクトを開いたとき、見つからない素材 (core の `relink::lost`。協力者に渡した、素材本体のない環境の素材は、渡した記録
  `collaboration` とプロキシの `home_path` で見分けて除く) があれば一覧の窓を出す (editor の `App::ask_lost`)。フォルダの中から探すのは core の `relink::search` (名前か大きさが同じファイルだけを読み、指紋 `Fingerprint` で比べる)、
  選んだファイルを調べて命令 (`Command::RelinkMedia`) を作るのは media の `relink`、画面は `relink_ui`。クリップ・文字起こしは素材の ID で指しているので
  変わらず、ストリームの番号だけを「何本目の映像・音声か」で新しいファイルに合わせる。再生は、素材の場所が変わったら開いたファイルを開き直す
  (playback の `preview_worker`)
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
