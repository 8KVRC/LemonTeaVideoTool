# Windows 2000・XP 向けの手引き (LemonTea Video Tool for Legacy)

LemonTea Video Tool (Windows 11 用) を、Windows 2000 と XP でも動かすための、**実験的なブランチ**です。本体とは別の枠で、本体の動きは変えません。

作者の手元には、Windows 2000・XP の環境がありません。**このブランチで作るのは「この PC で組めて、試験が通る」ところまでで、実機での確かめと仕上げは、協力してくださる方にお願いします。**

- 手伝ってくださる方へ: 下の「[協力者への引き継ぎ](#協力者への引き継ぎ)」から、1 つ選んでください。コードを書かなくてもできるものが、いちばん助かります
- PR の決まり: [CONTRIBUTING.md](../CONTRIBUTING.md)。設計の全体: [ARCHITECTURE.md](ARCHITECTURE.md)。OS ごとの違いをまとめた部品: [PORTING.md](PORTING.md)

書いてあることの確かさは、次の 3 つで分けています。

- **確かめた**: この PC (Windows 11) で、実際に組んで・動かして・測って確かめた
- **資料**: 公式の資料・ソース・配布元の説明で確かめた (下の「[資料](#資料)」)
- **未確認**: まだ誰も確かめていない。見込みや、覚えている範囲のこと

## いまの状態 (2027-01-01)

調査が終わり、最初の版に入れる範囲を決めるところです。アプリはまだできていません。

| 確かめたこと | 結果 |
|---|---|
| Rust (rust9x 1.100.1) で、32 ビットの exe を作る | **できた**。2024 edition・スレッド・パニックのアンワインド・子のプロセスが、この PC で動く |
| その exe が、Windows 2000・XP で読み込めるか (インポートテーブルの検査) | **読み込めるはず**。古い Windows にない関数は 9 つで、70 行ほどの互換レイヤーで埋めた。実機では未確認 |
| 本体のクレート core・i18n・sync・song | 直さずに組めた。32 ビットで、**単体試験 514 件が全部通る** |
| egui の画面を、CPU だけで描く | **できた**。動画編集に似せた 1024x768 の画面が、この PC の 1 コアで 1 枚 約 5 ms (下の「[画面の速さ](#画面の速さ)」) |
| FFmpeg n9.1 (本体と同じ版) を、XP 向けに組む | **組めた**。`ffmpeg.exe`・`ffprobe.exe` と 7 つの DLL が、全部「2000・XP・XP x64 で読み込めるはず」。この PC で、H.264 (OpenH264) と MPEG-2 の動画を作れて、H.265 の読み込みは本体と 1 ビットも違わない |
| 映像を扱うクレート (media・render・playback など) と、変換・高速編集のアプリ | **組めた**。直したのは、型の書き方の 2 か所だけ。480 の素材を 32 ビットで読んで合成できる (下の「[合成と書き出しの速さ](#合成と書き出しの速さ)」)。画面の部品は今のもののままなので、アプリは XP ではまだ始まらない |

## 対象

| | 対象 | 備考 |
|---|---|---|
| Windows 2000 | Professional SP4、32 ビット (x86) | 64 ビット版はない |
| Windows XP | SP3、32 ビット (x86) | |
| Windows XP x64 | SP2 (中身は Windows Server 2003 と同じ NT 5.2) | はじめは 32 ビットの exe を、そのまま動かす (WOW64)。64 ビットの exe は、後の項目 |
| CPU | SSE2 のあるもの (Pentium 4・Athlon 64 以降) | SSE2 のない CPU (Pentium III・Athlon XP など) は対象にしない。rust9x の i686 が SSE2 を使うため |
| DirectX | 9.0c | Windows 2000 で使える再頒布の版は、2010 年 2 月のものが最後 (資料)。6 月のものは XP SP2 から |
| 拡張カーネル | **なくても動く**ことを基本にする | 入っていれば使えるものを増やす (下の「[拡張カーネル](#拡張カーネル)」) |

32 ビットの exe を 1 つ作れば、2000・XP・XP x64 のどれでも動かせます (Windows 11 でも動くので、手元で試せます)。はじめは、この 1 つに絞ります。

## 分かったことと、決めたこと

### 1. Rust は、本家の rust9x を使う

- 要望にあった fork (`LonghronShen/rust9x`) は、2022-04 の Rust 1.61 のままで止まっています (資料)。このリポジトリは 2024 edition なので、1.85 より前の Rust では組めません
- 本家の [`rust9x/rust`](https://github.com/rust9x/rust) は、2026-11-28 に **1.100.1** を出していて、本体と同じ版です。Windows 用の組み立て済み (152 MB) を展開するだけで使えます (確かめた)
- target は `i686-rust9x-windows-msvc` (SSE2)。ほかに i586・i486 と、XP x64 用の `x86_64-rust9x-windows-msvc` があります。x64 のものは、rust9x の側でも「ほとんど試していない」とあります (資料)
- 標準ライブラリーの制限で、関わりそうなもの (資料): `canonicalize` は、ないファイルでも失敗せず、`\\?\` の形にもしない / シンボリックリンクは作れない / 名前の解決は、2000 では IPv4 だけ

### 2. C ランタイムは新しいものを使い、足りない関数は互換レイヤーで埋める

- Visual Studio 2026 には、XP 用のツールセット (v141_xp) の部品がもうありません (この PC のインストーラーのカタログで確かめた)
- 代わりに、本体と同じ新しいツールセットの C ランタイムを静的に入れて、そこから呼ばれる、古い Windows にない関数だけを自前で用意します。2000 で 9 つ、XP で 5 つでした (`FlsAlloc`・`InitializeCriticalSectionEx` など。確かめた)
- やり方: リンカーが `kernel32.lib` へ取りに行く前に、同じ名前 (`__imp__関数@大きさ`) を自分で定義しておきます。**依存しているクレートが使う関数にも効きます** (`windows-sys` の `SHGetKnownFolderPath` を `SHGetFolderPathW` に替えられた。確かめた)。
  本体や依存のソースを直さなくてよいので、本体の更新を取り込みやすくなります
- 作ったものが読み込めるかは、`scripts/legacy/check_imports.py` がインポートテーブルを調べて答えます (下の「[確かめ方](#確かめ方)」)

### 3. 画面は egui を残し、窓だけを自前にする

- 今の窓の部品 (winit) と描画 (wgpu) は、XP にない DLL と関数 (`dwmapi.dll`・`dxgi.dll`・`RegisterTouchWindow` など) を必ず読み込むので、起動もできません (今の exe のインポートテーブルで確かめた)
- egui は OS に触らない部品なので、そのまま使えます (確かめた)。egui と OS をつなぐ層 (eframe) を、**同じ呼び方の別の実装**に差し替えます。アプリが eframe から使っているのは、`run_native`・`App`・`Frame`・`NativeOptions`・`Storage` など、わずかです
- 中は 3 つに分けます (「[作りの分け方](#作りの分け方)」)。窓と入力は Win32 API、画面の描画は CPU と GDI から始めて、Direct3D 9 を足します

比べてやめたもの:

| 案 | やめた理由 |
|---|---|
| winit を改造する | 直す所が多く、本家の更新を追い続けることになる |
| ほかの GUI の部品 (FLTK など) | 動画編集だけで約 67,000 行ある画面を、全部書き直すことになる |
| OpenGL (egui_glow) | OpenGL 2.0 以上が要る。当時の内蔵 GPU には、Direct3D 9 は動いても OpenGL 2.0 のないものがある (未確認) |

### 4. 合成は CPU で行う

- CPU の合成は、もう本体にあります。GPU の装置がなければ、プレビューも書き出しも自動で CPU になる作りなので、足すものはありません (コードで確かめた)
- GPU の合成 (wgpu) は、DirectX 12 と Vulkan にだけ対応しているので、組み立てから外します

### 5. FFmpeg は、版を下げずに n9.1 を XP 向けに組む

- FFmpeg が XP に公式に対応していたのは **3.4 まで**です。2017-12〜2018-04 に、4.0 に向けて対応が外されました。2026-08 からは、Windows 7 が最低です (資料)
- 3.4 に下げると、`ffmpeg.exe` に渡している引数と、`ffmpeg-next` で使っている API (`AVChannelLayout` など) の両方を書き直すことになり、AV1 などの新しい動画も読めません
- n9.1 を見ると、新しい Windows の関数を使うのは、スレッド・乱数・ネットワークと、GPU の部分だけでした。スレッドは GCC の winpthreads に替え、乱数とネットワークと GPU を外せば足ります。`configure` が Windows の版を Windows 7 に固定している所 (3 か所) を、2000 に下げます。実際に組んで、全部の DLL が 2000 で読み込める形になることを確かめました (組み立て方は `legacy/ffmpeg/build.sh`。この PC で 3 分半)
- 直すのはほかに、`ffmpeg.exe` が起動のときに呼ぶ `SetDllDirectory` (2000 にない) と、Vista からの指定 `WC_ERR_INVALID_CHARS` (XP では、渡すと文字の変換に失敗する)
- MPEG-2 の読み込みだけは、32 ビット用の速い計算の丸めで、本体の絵とごくわずかに違います (平均 100 dB。見て分からない大きさ。`-idct simple` なら同じ)
- **まだ入れていないもの**: zlib (PNG と、当時の画面録画の TSCC・ZMBV などに要る)、LAME (MP3)、Opus、zimg (HDR)、dav1d (AV1 の読み込み)。最初の版では zlib と LAME を足す案です
- **組むときは `-mstackrealign` を外さないでください。** 32 ビットの Windows は、関数を呼ぶときのスタックが 4 バイト単位ですが、GCC は 16 バイト単位のつもりで SSE の命令を使います。ないと、`ffmpeg.exe` は動くのに、アプリ (Rust) から呼んだとたんに落ちます (確かめた)。ほかの GCC の DLL を足すときも同じです
- これで、コマンドの構文は本体と同じままです (20 年前の構文の違いを気にしなくて済みます)
- コンパイラーは [w64devkit](https://github.com/skeeto/w64devkit) の x86 版 (GCC 16、64 MB)。「Windows XP 以降・SSE2」を対象にしていて、XP の上でもそのまま動きます (資料)

### 6. 音は DirectSound で鳴らす

- 今の `cpal` は WASAPI (Vista から) だけです。`cpal` と同じ呼び方で、中が DirectSound のものに差し替えます
- DirectSound は Windows 11 でも動くので、手元で作って試せます (未確認。最初の版で確かめる)
- 排他モードと、`asio` フォルダのプログラムは外します

### 7. 映像のデコードは CPU から。DXVA は引き継ぎ

- Microsoft の資料では、**DXVA 2 は Windows Vista から**です。XP までの DXVA 1 は、映像のレンダラー (オーバーレイ・VMR-7・VMR-9) を通してしか使えません。FFmpeg の `dxva2` は DXVA 2 のものなので、XP の DXVA には使えません (資料)
- つまり DXVA 1 は、DirectShow のグラフの中で、`IAMVideoAccelerator` に自分で渡す作りになります。大きな仕事なので、独立した項目にしました (「引き継ぎ」の D4)
- 480 の MPEG-2 と H.264 なら、CPU だけでも動く見込みです (未確認)

### 8. 既定値

| | 本体 | この版 |
|---|---|---|
| 新しいタイムラインの解像度 | 4K | **480** (854x480) |
| 書き出しの master の映像 | H.265 (NVENC など) | **H.264** (CPU) |
| プロキシの映像 | H.265 | **H.262 (MPEG-2)**。シークが速いように、キーフレームは 0.5 秒ごと |
| プロキシの解像度 | 360 | **240** |

プロジェクトファイルの形式は変えません。この版で作ったものは本体で開け、本体で作ったものもこの版で開けます (使っている機能が外してあれば、その部分は出ません)。

## 置き換えの対応表

| 本体 | この版 | 状態 |
|---|---|---|
| Rust 1.100.1 (x86_64-pc-windows-msvc) | rust9x 1.100.1 (i686-rust9x-windows-msvc) | 確かめた |
| winit + eframe | Win32 API の窓 (`CreateWindowExW`・`WM_*`・IMM32) | 最初の版で作る |
| wgpu で画面を描く | CPU + GDI → Direct3D 9 | CPU は試作で確かめた |
| wgpu で合成 | CPU で合成 (本体にあるもの) | コードで確かめた |
| プレビューの映像 (wgpu の画像) | 画面の中に描く → オーバーレイ・VMR7・VMR9・Direct3D 9 | 引き継ぎ |
| CUDA・D3D12VA・Vulkan のデコード | CPU → DXVA 1 | 引き継ぎ |
| NVENC・QSV・AMF | CPU のエンコーダー | |
| H.265 の書き出し・プロキシ | H.264 (OpenH264)・MPEG-2 (FFmpeg の中のもの) | H.264 と MPEG-2 を作れることは確かめた |
| WASAPI (cpal) | DirectSound | 最初の版で作る |
| ファイルを選ぶ窓 (rfd。`IFileDialog`) | `GetOpenFileNameW`・`GetSaveFileNameW`・`SHBrowseForFolderW` | 最初の版で作る |
| `SHGetKnownFolderPath` | `SHGetFolderPathW` | 確かめた |
| `%LOCALAPPDATA%` | `SHGetFolderPathW` の `CSIDL_LOCAL_APPDATA` (2000・XP には、この環境変数がない。未確認) | 最初の版で直す |
| 使う言語 (sys-locale) | `GetUserDefaultUILanguage` | 最初の版で作る |
| 乱数 (`ProcessPrng`) | 使うクレートを外す | |
| DirectWrite のフォントの一覧 | 使わない (同梱の Noto Sans CJK を読む) | |
| 文字起こし (whisper.cpp。AVX2) | 外す | |
| CoreAudio の AAC | 当時の QuickTime に入っているもの | 引き継ぎ |

## 作りの分け方

本体のソースは、なるべく変えません。この版だけのものは、`legacy` フォルダの**別のワークスペース**に置きます。本体の `Cargo.toml`・`Cargo.lock` とは別なので、本体の組み立てと試験には影響しません。

```
crates/                      本体 (そのまま使う。外す機能は Cargo の feature で)
legacy/
  Cargo.toml                 組むアプリと、差し替えるクレート ([patch.crates-io])
  .cargo/config.toml         target とリンクの指定
  compat/                    互換レイヤー: 古い Windows にない関数の代わり
  frame/                     eframe と同じ呼び方の入り口。下の 3 つを組み合わせる
  window/                    部品 1: 窓と入力 (Win32 API)
  paint/                     部品 2: 画面の描画 (CPU + GDI、Direct3D 9)
  video/                     部品 3: 映像の表示 (画面の中・オーバーレイ・VMR)
  dialogs/                   ファイルを選ぶ窓 (rfd と同じ呼び方)
  sound/                     DirectSound (cpal と同じ呼び方)
  check/                     PC の様子を調べて、テキストに書くプログラム
  ffmpeg/                    FFmpeg の組み立て (できている)
scripts/legacy/              インポートテーブルの検査 (できている)
```

**窓と入力・画面の描画・映像の表示は、1 つずつ独立したクレートにします。** 本体にも 1 つずつ差し込めるようにするためで、Windows 11 の 64 ビットでも組めて動くようにし、今の本体と並べて測れるようにします (起動の時間・メモリ・待機中の負荷・再生のコマ落ち)。

| 部品 | 受け取るもの | 返すもの | 差し替えの例 |
|---|---|---|---|
| 窓と入力 | 窓の大きさ・題名などの指示 | 操作の記録 (egui の `RawInput`) と、窓のハンドル | 本体では、この窓の上に wgpu で描くこともできる |
| 画面の描画 | 三角形の列 (egui の `ClippedPrimitive`) と窓のハンドル | なし | CPU + GDI / Direct3D 9 / (本体) wgpu |
| 映像の表示 | 映像の 1 枚と、出す場所 | 下に塗っておく色 (オーバーレイのカラーキー) | 画面の中に描く / オーバーレイ / VMR |

- 3 つをつなぐのは `frame` だけで、部品どうしは互いを知りません
- 分けきれないのは、オーバーレイの 1 か所です。画面の側が、映像の場所を決まった色 (カラーキー) で塗っておく必要があるので、「塗っておく色」だけを映像の表示から受け取ります
- **優先するのは、Windows 2000・XP で動くことと、手伝いやすいことです。** 分けると複雑になりすぎる所は分けずに、ここに理由を書きます
- 部品は、ふつうの Rust (`x86_64-pc-windows-msvc`) でも組めるようにします。古い Windows にだけあるもの (オーバーレイなど) と、新しい Windows にだけあるものは、**あるかどうかを調べてから使う**ようにし、なければ使わずに動くようにします
- 本体のための機能 (DirectComposition での表示など) は、ここでは作りません

本体に取り入れるかは、Windows 11 で今の本体と並べて測って決めます (速くならなければ、取り入れません)。いちばん期待しているのは、映像の表示です。測れる形になったら、本体の側で次のものを測ります。測り方は、本体の `--autotest` に合わせます。

- 起動してから、最初の絵が出るまでの時間
- メモリ
- 何もしないときの、CPU と GPU の使用率
- 再生のコマ落ちと、遅れ

## 最初の版 (案)

**まだ決まっていません。** 作者に確かめてから始めます。

入れるもの:

- 動画編集・変換・高速編集と、コマンドライン版
- 窓と入力 (Win32)、CPU + GDI の描画、画面の中の映像の表示
- DirectSound での再生、CPU のデコードと合成、H.264 と MPEG-2 の書き出し
- 既定値の変更 (480・H.264・H.262 の 240)
- XP 向けの FFmpeg、PC の様子を調べるプログラム (`legacy-check.exe`)、インポートテーブルの検査

外すもの (コードは残し、組み立てのときに外す):

- GPU での合成・デコード・書き出し、8K より大きいものの部品
- 自動文字起こし、AI からの操作 (MCP)、外部プラグイン
- 音声編集と録音 (WASAPI の録音とプラグインに頼る所が多い。次の段階で)
- 排他モード、`asio` フォルダのプログラム、ベンチマーク、新しい版のお知らせ、WMV・VC-1 の書き出し (Media Foundation)

できたと言える条件:

1. この PC (Windows 11) で、32 ビットの 4 つのアプリが動く。素材の読み込み → マルチカメラの切り替え → 再生 → 書き出しまで通る
2. インポートテーブルの検査で、全部の exe と DLL が「2000・XP で読み込めるはず」になる
3. 本体の全部の試験が、今までどおり通る

## 組み立て方

(最初の版ができたら、ここに書きます。要るものの見込み)

| 要るもの | 大きさ | 入手元 |
|---|---|---|
| Visual Studio 2022 か 2026 の「C++ によるデスクトップ開発」(x86 のライブラリーを含む) | 数 GB | Microsoft |
| rust9x 1.100.1-v1 (組み立て済み。`deps/legacy/rust9x` に展開するだけ。`rustup` の設定は要らない) | 152 MB (展開すると約 1 GB) | [rust9x/rust](https://github.com/rust9x/rust/releases/tag/rust9x-1.100.1-v1) |
| LLVM (bindgen の libclang) | | 本体と同じ |
| XP 向けの FFmpeg | | 自分で組む (w64devkit x86 と NASM)。組み立て済みを配るかは、決めていない |

組むのは Windows 11 の PC で、できたものを古い PC に写します (rust9x のコンパイラーは、古い Windows の上では動きません)。

## 確かめ方

```powershell
py scripts/legacy/check_imports.py legacy\target\i686-rust9x-windows-msvc\release\lemonteavideo.exe
```

古い Windows は、exe や DLL が使う関数のうち 1 つでも足りないと、始めもしません (「プロシージャ エントリ ポイントが見つかりません」)。この道具は、exe と DLL のインポートテーブル (使っている関数の表) を読んで、2000・XP・XP x64 のそれぞれで足りないものを並べます。

- 分かるのは、**読み込めるかどうかだけ**です。動くかどうかは、実機で確かめます
- 関数の一覧は `scripts/legacy/api_since.txt`。kernel32・advapi32 は Geoff Chappell 氏の一覧、msvcrt は mingw-w64 の定義、ほかは Windows SDK のヘッダーの版の指定から、「どの版で入ったか」だけを表にしたものです。サービスパックごとの違いは入っていません
- 実機で「読み込めるはず」と違う結果になったら、そのまま知らせてください。表を直します

## 協力者への引き継ぎ

番号を選んで、[issue](https://github.com/8KVRC/LemonTeaVideoTool/issues) で「これをやります」と知らせてください。重ならないようにするためです。

報告には、いつも次のことを書いてください: Windows の版とサービスパック、CPU、メモリ、GPU とドライバーの版、音の機器、拡張カーネルと非公式の更新パックの有無と版。**エラーの文は、そのまま** (写真でもかまいません)。

### T. 試す (コードは書かなくてよい)

| 番号 | すること | 試し方 | 報告してほしいこと |
|---|---|---|---|
| T1 | **PC の様子を調べる** | `legacy-check.exe` を動かす。同じフォルダに `legacy-check.txt` ができる | そのテキスト。Direct3D 9・オーバーレイ・DirectSound の能力と、使える関数が分かり、下の D・S の設計が決まる |
| T2 | コマンドライン版が動くか | `lemonteavideo-cli --version`、`probe 動画`、`export 作品.ltvproj -o 出力.mov --duration 10` | 動いたか、かかった時間、できた動画が再生できるか |
| T3 | 画面が出るか | `lemonteavideo.exe` を開き、動画編集を選ぶ | 窓が出るか、文字が化けないか、マウス・ホイール・日本語入力・ファイルを選ぶ窓・ドラッグ & ドロップが動くか |
| T4 | 再生 | 480 の動画を 4 本読み込み、マルチカメラにして、プロキシを作り、10 分再生する | コマ落ちの割合、音と映像のずれ、CPU の使用率 |
| T5 | 長い書き出し | 1 時間のタイムラインを、H.264 の 480 で書き出す | 最後まで終わるか、かかった時間、メモリの使用量 |
| T6 | QuickTime の AAC | QuickTime 7 を入れた PC で、書き出しの音声に「CoreAudio AAC」が出るか | 出るか、できた音が正しいか、QuickTime の版、`CoreAudioToolbox.dll` の場所 |

T1 がすべての始まりです。**まず T1 だけでも、とても助かります。**

### D. 映像 (表示とデコード)

| 番号 | すること | 大きさ | 触る所 |
|---|---|---|---|
| D1 | 画面を Direct3D 9 で描く | 中 | `legacy/paint` |
| D2 | オーバーレイ (メイン画面だけ) | 中 | `legacy/video` |
| D3 | VMR7・VMR9、または Direct3D 9 の `StretchRect` | 中〜大 | `legacy/video` |
| D4 | DXVA 1 のデコード | 大 | `legacy/video` と、media の `hw.rs` にならった新しい経路 |
| D5 | DXVA 2・D3D11VA (拡張カーネル) | 中 | media の `hw.rs` |

**D1 Direct3D 9 の描画**
- 受け取るのは、頂点 (位置・画像の座標・色) と番号の列と、切り抜く四角だけです。`DrawIndexedPrimitiveUP` と `SetScissorRect` で描けます
- 色は、アルファを乗算済み (`D3DBLEND_ONE` と `D3DBLEND_INVSRCALPHA`)。頂点の番号が 65,535 を超えるときは `Mesh::split_to_u16` で分けます。画像の大きさの上限は `MaxTextureWidth` を `max_texture_side` に入れます
- Windows 11 でも動くので、手元で作れます。できた条件: CPU の描画と並べて、同じ絵になる。画面をロック・解像度を変えた後 (`D3DERR_DEVICELOST`) も戻る
- 報告: T1 の PC で、窓を最大にしたときの 1 秒あたりの描画の数 (CPU の描画と比べて)

**D2 オーバーレイ**
- DirectShow を使わず、DirectDraw 7 を直に使うのが近道です: `DDSCAPS_OVERLAY` のサーフェスを、映像の形式 (YUY2・UYVY・YV12・NV12) で作り、`UpdateOverlay` で場所を決めます
- オーバーレイは**同時に 1 つ**という制約があるので、メイン画面のプレビューだけに使います。マルチカメラの選択画面は、画面の中に描きます。作れなければ (ほかのアプリが使っている・カードが対応していない)、黙って画面の中に描く方に戻します
  - 同時に出せる数は、DirectX の決まりではなくカードの上限で、`DDCAPS` の `dwMaxVisibleOverlays` に入ります (資料)。ふつうのカードが 1 かどうかは未確認です。T1 で実際の値を集めて、**2 以上のカードが確認できたときだけ**、増やすかどうかを作者に相談します
- 大きさの変え方に制限があります (`dwMinOverlayStretch`・`dwMaxOverlayStretch`・`dwAlignSizeDest` など)。足りない分は、CPU で先に縮めます
- Windows Vista から後の、デスクトップの合成が有効な環境では使えないので、**手元では試せません**。T1 の結果をもとに作り、実機で確かめます

**D3 VMR7・VMR9**
- フレームを渡すには、DirectShow のグラフと、自作の元のフィルターが要ります。映像を大きさを変えて出すだけなら、Direct3D 9 の `CreateOffscreenPlainSurface` (YUY2 など) と `StretchRect` で同じことができます。まず、そちらを試すのをすすめます
- VMR7 は XP から (2000 にはない)、VMR9 は DirectX 9 の入った 2000 と XP (資料)

**D4 DXVA 1**
- レンダラーの入力ピンの `IAMVideoAccelerator` に、GPU が受け取る形 (`DXVA_PictureParameters` など) で渡します。データの構造は DXVA 2 と同じ (資料) なので、FFmpeg の `dxva2_mpeg2.c`・`dxva2_h264.c` が手がかりになります (写すとライセンスが変わるので、仕様の資料から書いてください)
- まず MPEG-2 (仕様が小さく、対応する GPU が多い)、次に H.264

**D5 DXVA 2・D3D11VA**
- 「[拡張カーネル](#拡張カーネル)」の表の DLL が、動画のデコードまでできるかは、誰も確かめていません。まず DXVA Checker などで、対応するプロファイルが出るかを見てください
- 出るなら、FFmpeg を `dxva2`・`d3d11va` を入れて組み、`-hwaccel dxva2` で試します

### S. 音

| 番号 | すること | 大きさ | 触る所 |
|---|---|---|---|
| S1 | DirectSound の遅れを測って、映像とそろえる | 小 | `legacy/sound`。既定の長さで音が切れないか、音と映像がずれないか |
| S2 | 録音 (`DirectSoundCapture`) | 中 | 音声編集を入れるときに |

### W. OS の違い

| 番号 | すること | 大きさ |
|---|---|---|
| W1 | Windows 2000 だけで出る問題 (インポートテーブルの検査を通っても動かないもの) を直す | 中 |
| W2 | XP x64 の 64 ビット版 (`x86_64-rust9x-windows-msvc` と、64 ビットの FFmpeg) | 中 |
| W3 | メモリの少ない PC (512 MB〜1 GB) で動くように、ためておく量を減らす | 中 |
| W4 | 1 コアの CPU で、再生と画面の描画が取り合わないようにする | 中 |
| W5 | 古い QuickTime (`CoreAudioToolbox.dll` のない版) の AAC を、QuickTime の API で使う | 中 |

### F. 外したものを戻す

音声編集 (DirectSound の録音・32 ビットのプラグイン)、外部プラグイン、AI からの操作。動画編集が実機で動いてから、相談させてください。

## 拡張カーネル

なくても動くことを基本にします。入っている PC では、次のものが使えるかもしれません。**動画のデコードまで動くかは、どれも未確認です** (D5)。

| | Windows 2000: 黒翼猫氏の拡張カーネル | XP・XP x64: One-Core-API |
|---|---|---|
| 版 | 3.1l (2023-12)。2.9i は、2026-09 に公開し直し | 4.0.10 (2026-08) |
| DirectX 10・11 | 2.8 から、一部が動く。GPU のドライバーが DirectX 10・11 に対応していることが条件。配布元の 2016 年の試験では、DirectX 10 の見本 34 個のうち、完全に動いたのは 10 個 | `d3d10.dll`・`d3d11.dll`・`dxgi.dll` が入っている。既定はソフトウェアの描画で、GPU を使うには wined3d の DLL をアプリのフォルダに写す |
| DXVA 2 (`dxva2.dll`) | 配布元のブログを検索しても、DXVA 2 の記事は出てこない | `dxva2.dll`・`evr.dll` が入っている |
| WASAPI (`mmdevapi.dll`) | 分からない | 入っている |
| AVX | 配布元のブログには、対応の記事がない | **XP SP3 の 32 ビットだけ**、AVX 対応の版がある |

**AVX について**: AM4 の PC で Windows 2000 を動かす方法は、黒翼猫氏の記事があります (資料)。ただし、CPU に AVX があっても、OS が AVX のレジスターを保存しないと使えません。素の 2000・XP はしないので、AVX が使えるのは上の版を入れたときだけです。
アプリの側は、Rust も FFmpeg も、OS が対応しているかを調べてから使うので (`is_x86_feature_detected!`・`xgetbv`)、**SSE2 で組んでおけば、使える PC では自動で AVX2 を使います**。特別な版は要りません。

XP x64 (NT 5.2) で、32 ビットの XP より増える関数のうち、関わるもの (資料): `FlsAlloc`・`RegGetValueW`・`GetThreadId`・`SetThreadStackGuarantee`・`GetCurrentProcessorNumber`。どれも代わりを用意するので、無理に使い分けません。いちばんの利点は、64 ビットのメモリの広さです。

## ほかに要る修正

要望になかったもので、調べて分かったものです。

| 所 | 何が違うか | どうするか |
|---|---|---|
| メモリ | 32 ビットのアプリが使えるのは 2 GB (`/LARGEADDRESSAWARE` で、XP x64 と 11 では 4 GB)。本体は、取り消しの記録だけで 1 GB まで使う (`UNDO_BYTES`) | 上限を 32 ビットでは小さくする |
| exe の版の印 | exe の「サブシステムの版」が 6.0 だと、XP は「有効な Win32 アプリケーションではありません」と断る | 5.0 にする (リンカーは rust-lld。確かめた) |
| DLL の静的な TLS | Vista より前は、あとから読み込む DLL の中の静的な TLS が動かない | rust9x は使わない設定 (資料)。FFmpeg は、起動のときに読み込む |
| ファイルの圧縮と展開 | 「プロジェクトをまとめる」の展開の確かめで、Windows 10 からの `tar.exe` を使っている | 試験だけなので、飛ばす |
| 新しい版のお知らせ | Windows の `curl.exe` を使う (XP にはない) | 外す |
| 終わったらシャットダウン | `shutdown.exe` は、2000 には入っていない (未確認) | `ExitWindowsEx` を使う |
| 子のプロセスを一緒に終わらせる | ジョブの「閉じたら終わらせる」が、2000 でも使えるか (未確認) | 使えなければ、終わるときに止める |
| コアの種類・電源の設定 | `GetLogicalProcessorInformationEx`・`SetThreadSelectedCpuSets` などがない | 「分からない」と答える (本体は、分からなければ何もしない作り) |
| CPU の数 | Windows 2000 Professional は、コア 1 つを CPU 1 つと数えて、2 つまでしか使わない (未確認) | 1〜2 コアでも動くようにする |
| 時計 | 当時のマルチコアの PC では、`QueryPerformanceCounter` がコアごとにずれることがある (未確認) | 戻ったら無視する。音の位置を基準にする |
| 高い DPI | 2000・XP の画面は 96 dpi が前提で、窓ごとの拡大率はない | いつも 1 倍。文字の大きさは、環境設定の拡大率で |
| フォント | 同梱の Noto Sans CJK は、OS を通さずに読むので使える (確かめた)。大きさは約 19 MB | そのまま。メモリの少ない PC 向けに MS ゴシックも選べるようにする案 (W3) |
| 署名の確かめ | SHA-256 の署名を、古い Windows は確かめられないことがある。CoreAudio の DLL を使う前に、署名を見ている | T6 で確かめる |
| 大きなファイル | FAT32 は 1 ファイル 4 GB まで | 書き出しの前に、空きと一緒に知らせる案 |
| コンソール | 文字コードは 932。`AttachConsole` は 2000 にない | 日本語は `WriteConsoleW` で出す (rust9x の標準のまま) |

## 画面の速さ

![CPU だけで描いた試作の画面](images/legacy_cpu_paint.png)

試作 (CPU だけ、1 コア、32 ビット・SSE2、最適化はまだ) で、動画編集に似せた 1024x768 の画面 (文字 1,132 個、三角形 11,278 個、640x480 の映像 1 枚) を描いた時間です。

| | この PC (Core i9-14900K) |
|---|---|
| 画面の計算 (egui) | 約 1 ms |
| 描画 | 約 4〜5 ms (縁のぼかしを入れると約 8 ms) |

当時の CPU が、1 コアで 7〜10 倍遅いとすると、1 枚 40〜60 ms (1 秒に 15〜25 枚) の見込みです (**見積もりで、未確認**)。操作していないときは描き直さないので、止まっているときの負荷はありません。
遅ければ、変わった所だけ描き直す・Direct3D 9 (D1)・映像だけオーバーレイ (D2) の順に効くはずです。

## 合成と書き出しの速さ

本体の合成をそのまま 32 ビット (SSE2 の Rust と、XP 向けの FFmpeg) で組み、**この PC の 1 コアだけ**で測りました。素材は 854x480・30 FPS の MPEG-2 です。

| | 1 枚 |
|---|---|
| 854x480 で合成: カットだけ | 6.6 ms |
| 854x480 で合成: 映像 2 枚 (1 枚は半透明の小窓) と文字 | 14.7 ms |
| プレビュー (240 のプロキシ、約 426x240): カットだけ | 5.4 ms |
| プレビュー (同じ): 映像 2 枚と文字 | 7.7 ms |
| 書き出し: H.264 の 854x480 (OpenH264。読み込みも含む) | 1.3 ms |
| プロキシの作成: MPEG-2 の 240 (縮小と読み込みも含む) | 0.9 ms |

- 30 FPS の再生には、1 枚 33 ms までに収める必要があります。当時の CPU が 7〜10 倍遅いとすると、プレビューは 1 枚 40〜80 ms です。画面の描画も重なるので、**1 コアの CPU では、そのままではコマ落ちする見込み**です (見積もりで、未確認)。2 コアあれば、合成と画面を分けられます
- 余地はあります: プレビューをプロキシと同じ大きさにして伸び縮みを省く (今は 426x238 に縮めていて、ここに時間がかかっている)、変わった所だけ描き直す、映像だけオーバーレイで出す (W4・D1・D2)
- 書き出しとプロキシの作成は、当時の CPU でも、動画の長さより短く終わる見込みです (未確認)

## 資料

- rust9x: [本家](https://github.com/rust9x/rust)・[説明](https://github.com/rust9x/docs)・[制限](https://github.com/rust9x/docs/blob/main/limitations.md)、要望にあった fork: [LonghronShen/rust9x](https://github.com/LonghronShen/rust9x) (最後の更新 2022-04-20)
- FFmpeg の古い Windows: [XP の対応を外した変更](https://github.com/FFmpeg/FFmpeg/commit/9b121dfc32)・[残りを外した変更](https://github.com/FFmpeg/FFmpeg/commit/8f144d9e3d)・[最低を Windows 7 にした変更](https://github.com/FFmpeg/FFmpeg/commit/a72b9465cd)
- w64devkit: [説明](https://github.com/skeeto/w64devkit#readme) (x86 版の対象は、XP 以降・SSE2)
- オーバーレイ: [DDCAPS](https://learn.microsoft.com/en-us/windows/win32/api/ddraw/ns-ddraw-ddcaps_dx7) (`dwMaxVisibleOverlays`・伸び縮みの制限)
- DXVA: [About DXVA 2.0](https://learn.microsoft.com/en-us/windows/win32/medfound/about-dxva-2-0) (要る OS と、使えるレンダラー)・[VMR-7](https://learn.microsoft.com/en-us/windows/win32/directshow/video-mixing-renderer-filter-7) (XP から)・[VMR-9](https://learn.microsoft.com/en-us/windows/win32/directshow/video-mixing-renderer-filter-9)
- DirectX の再頒布版: [2010 年 6 月版の説明](https://www.microsoft.com/en-us/download/details.aspx?id=8109)・[Not So Direct Setup](https://walbourn.github.io/not-so-direct-setup) (2000 で使えるのは 2010 年 2 月版まで)
- 黒翼猫氏: [Windows 2000 の拡張カーネル](https://win2k.org/blog/2010/12/02/1299806/)・[DirectX 10/11 に一部対応した 2.8](https://win2k.org/blog/2016/03/31/1925666/)・[DirectX 10 の試験の表](https://win2k.org/blog/2016/06/20/1930816/)・[AM4 に Windows 2000 を入れる実験](https://win2k.org/blog/2020/12/10/2004918/)
- 環境づくり: [Windows 2000 の更新パックと、インストール用の ISO に組み込む道具](https://x.com/WindowsXPChan/status/2138369207557628071) (2026-12-30 の投稿)
- One-Core-API: [配布と説明](https://github.com/shorthorn-project/One-Core-API-Binaries)
- 関数がどの版で入ったか: [Geoff Chappell 氏の KERNEL32 の一覧](https://www.geoffchappell.com/studies/windows/win32/kernel32/api/index.htm)・[mingw-w64 の msvcrt.def.in](https://github.com/mingw-w64/mingw-w64/blob/master/mingw-w64-crt/lib-common/msvcrt.def.in)
