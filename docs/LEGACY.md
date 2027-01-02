# Windows 2000・XP 向けの手引き (LemonTea Video Tool for Legacy)

LemonTea Video Tool (Windows 11 用) を、Windows 2000 と XP でも動かすための、**実験的なブランチ**です。本体とは別の枠で、本体の動きは変えません。

作者の手元には、Windows 2000・XP の環境がありません。**このブランチで作るのは「Windows 11 で組めて、試験が通る」ところまでで、実機での確かめと仕上げは、協力してくださる方にお願いします。**

- 手伝ってくださる方へ: 下の「[協力者への引き継ぎ](#協力者への引き継ぎ)」から、1 つ選んでください。コードを書かなくてもできるものが、いちばん助かります
- PR の決まり: [CONTRIBUTING.md](../CONTRIBUTING.md)。設計の全体: [ARCHITECTURE.md](ARCHITECTURE.md)。OS ごとの違いをまとめた部品: [PORTING.md](PORTING.md)

書いてあることの確かさは、次の 3 つで分けています。

- **確かめた**: 作者の PC (Windows 11) で、実際に組んで・動かして・測って確かめた
- **資料**: 公式の資料・ソース・配布元の説明で確かめた (下の「[資料](#資料)」)
- **未確認**: まだ誰も確かめていない。見込みや、覚えている範囲のこと

## いまの状態 (2027-01-02)

**最初の版ができました。** 32 ビット版 (2000・XP・XP x64 用) と、64 ビット版 (XP x64 用) があり、作者の PC (Windows 11) では、どちらも 5 つのアプリと、PC の様子を調べるプログラムが動きます。**Windows 2000・XP の実機では、まだ誰も動かしていません。**

| 確かめたこと (作者の PC で、32 ビット版と 64 ビット版の両方) | 結果 |
|---|---|
| 動画編集 (`lemonteavideo.exe`) | 4 台のマルチカメラのプロジェクトを開き、再生しながらアングルを切り替え、文字を足し、分割と取り消しができた。音は DirectSound で鳴る |
| 書き出しとプロキシ (`lemonteavideo-cli.exe`) | H.264 の 480 の MOV、VP9 と AV1 の WebM、HTML のフォルダ、MPEG-2 の 240 のプロキシができた。AV1 と H.265 (10-bit も) の動画も読めた |
| 変換 (`lemonteavideo-convert.exe`) | MPG を、H.264・H.265・VP9・AV1・WMV 9・VC-1 の動画と、Opus・Vorbis・AAC・MP3・MP2・FLAC の音声にできた |
| 高速編集 (`lemonteavideo-fast.exe`) | 区間を選んで、無劣化で切り出せた |
| 音声編集 (`lemonteavideo-daw.exe`) | 曲を開いて鳴らせた。ミキサー・ピアノロール・スライサー・楽譜などの画面も出る。GM の音色は、Windows に昔から入っている `gm.dls` を使う |
| 録音 (同じ exe の `--record`) | 仮想の音声ケーブルを通して、24-bit・48 kHz の WAV に録れた。伴奏との位置は、いつも 70〜90 ms ずれる (Windows 11 の DirectSound の遅れ。音声編集の「遅れ」の測定で直せる) |
| ファイルを選ぶ窓 | 1 つ・いくつも・保存・フォルダの 4 つとも、選んだ場所が返る |
| PC の様子を調べる (`legacy-check.exe`) | 2 つのテキストができた |
| 2000・XP のロックの待ち方 (新しい Windows の関数を「ない」ことにして動かす) | 5 つのアプリの自己テストが、どれも落ちずに終わった |
| 古い Windows で読み込めるか (インポートテーブルの検査) | 6 つの exe と FFmpeg の全部が「読み込めるはず」 (32 ビット版は 2000・XP・XP x64、64 ビット版は XP x64) |

## 対象

| | 対象 | 備考 |
|---|---|---|
| Windows 2000 | Professional SP4、32 ビット (x86) | 64 ビット版はない |
| Windows XP | SP3、32 ビット (x86) | |
| Windows XP x64 | SP2 (中身は Windows Server 2003 と同じ NT 5.2) | 32 ビット版も 64 ビット版も動かせる見込み。2 つの違いは下に |
| CPU | SSE2 のあるもの (Pentium 4・Athlon 64 以降) | SSE2 のない CPU (Pentium III・Athlon XP など) は対象にしない。rust9x の i686 が SSE2 を使うため |
| DirectX | 9.0c | Windows 2000 で使える再頒布の版は、2010 年 2 月のものが最後 (資料)。6 月のものは XP SP2 から |
| 拡張カーネル | **なくても動く**ことを基本にする | 入っていれば使えるものを増やす (下の「[拡張カーネル](#拡張カーネル)」) |

- **32 ビット版**は、2000・XP・XP x64 のどれでも動く見込みです (実機では未確認)。Windows 11 では動くので、手元で試せます (確かめた)。迷ったら、こちらです
- **64 ビット版**は、XP x64 のためのものです (実機では未確認。Windows 11 では動く)。使えるメモリが 4 GB を超え、書き出しも少し速くなります (「[合成と書き出しの速さ](#合成と書き出しの速さ)」)。できることは 32 ビット版と同じです。部品 (rust9x・MinGW) の側でも XP x64 はあまり試されていないので、実機で動かなければ、32 ビット版を使ってください
- 64 ビットのアプリは、OS の部品も 64 ビットのものだけを使います。WMV・VC-1 の書き出しには 64 ビットの Windows Media のエンコーダーが要ります。XP x64 に初めから入っているかは分かりませんが、XP x64 向けの Windows Media Encoder 9 Series x64 Edition が 2005 年に出ていたので (資料)、入れれば使えるかもしれません (未確認。T9)。AAC の「CoreAudio AAC」に要る 64 ビットの QuickTime の部品は、XP 向けにはない見込みです (未確認)

## 分かったことと、決めたこと

### 1. Rust は、rust9x を使う

- [`rust9x/rust`](https://github.com/rust9x/rust) は、2026-11-28 に **1.100.1** を出していて、本体と同じ版です。Windows 用の組み立て済み (152 MB) を展開するだけで使えます (確かめた)。このリポジトリは 2024 edition なので、Rust は 1.85 以降が要ります
- target は `i686-rust9x-windows-msvc` (SSE2)。XP x64 用の 64 ビット版は `x86_64-rust9x-windows-msvc` です。こちらは、rust9x の側でも「ほとんど試していない」とあります (資料)
- 標準ライブラリーの制限で、関わりそうなもの (資料): `canonicalize` は、ないファイルでも失敗せず、`\\?\` の形にもしない / シンボリックリンクは作れない / 名前の解決は、2000 では IPv4 だけ

### 2. C ランタイムは新しいものを使い、足りない関数は互換レイヤーで埋める

- Visual Studio 2026 には、XP 用のツールセット (v141_xp) の部品がもうありません (作者の PC のインストーラーのカタログで確かめた)
- 代わりに、本体と同じ新しいツールセットの C ランタイムを静的に入れて、そこから呼ばれる、古い Windows にない関数だけを自前で用意します。2000 で 9 つ、XP で 5 つでした (`FlsAlloc`・`InitializeCriticalSectionEx` など。確かめた)
- やり方: リンカーが `kernel32.lib` へ取りに行く前に、同じ名前 (`__imp__関数@大きさ`) を自分で定義しておきます。**依存しているクレートが使う関数にも効きます** (`windows-sys` の `SHGetKnownFolderPath` を `SHGetFolderPathW` に替えられた。確かめた)。
  本体や依存のソースを直さなくてよいので、本体の更新を取り込みやすくなります
- 作ったものが読み込めるかは、`scripts/legacy/check_imports.py` がインポートテーブルを調べて答えます (下の「[確かめ方](#確かめ方)」)
- **注意**: exe を作るクレートの中に `#[link(name = "user32")]` と直に書くと、リンカーがそちらを先に見て、互換レイヤーが丸ごと効かなくなります (動画編集で起きた)。Windows の関数は `windows-sys` から使ってください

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
- n9.1 を見ると、新しい Windows の関数を使うのは、スレッド・乱数・ネットワークと、GPU の部分だけでした。スレッドは GCC の winpthreads に替え、乱数とネットワークと GPU を外せば足ります。`configure` が Windows の版を Windows 7 に固定している所 (3 か所) を、2000 に下げます。実際に組んで、全部の DLL が 2000 で読み込める形になることを確かめました (組み立て方は `legacy/ffmpeg/build.sh`)
- 直すのはほかに、`ffmpeg.exe` が起動のときに呼ぶ `SetDllDirectory` (2000 にない) と、Vista からの指定 `WC_ERR_INVALID_CHARS` (XP では、渡すと文字の変換に失敗する)
- MPEG-2 の読み込みだけは、32 ビット用の速い計算の丸めで、本体の絵とごくわずかに違います (平均 100 dB。見て分からない大きさ。`-idct simple` なら同じ)
- 一緒に組むもの: OpenH264 2.7.0 (H.264 の書き出し)・zlib 1.4 (PNG と、当時の画面録画の TSCC・ZMBV など)・LAME 3.100 (MP3)・libopus 1.6.1 (Opus)・libvorbis 1.3.7 と libogg 1.3.6 (Vorbis)・libvpx 1.17.0 (VP8・VP9 の書き出し)・libaom 3.15.3 (AV1 の書き出し)・dav1d 1.6.0 (AV1 の読み込み)・Kvazaar 2.3.2 (H.265 の書き出し)。どれもスレッドは winpthreads を使うように組みます (Windows 用のものは、Vista からの関数を使うため)
- **入れていないもの**: zimg (HDR)、H.266 のエンコーダー、SVT-AV1 (64 ビットだけ)、libwebp・libjxl (HTML の画像の WebP・JPEG XL。AVIF は使える)
- **32 ビットで組むときは `-mstackrealign` を外さないでください。** 32 ビットの Windows は、関数を呼ぶときのスタックが 4 バイト単位ですが、GCC は 16 バイト単位のつもりで SSE の命令を使います。ないと、`ffmpeg.exe` は動くのに、アプリ (Rust) から呼んだとたんに落ちます (確かめた)。ほかの GCC の DLL を足すときも同じです
- **H.265 (Kvazaar) は、幅と高さが 8 の倍数の動画だけ**を受け取ります。854x480 などでは、いちばん近い 856x480 にするフィルターを、標準の引数に付けます (変換も、自動で合わせます)
- これで、コマンドの構文は本体と同じままです (20 年前の構文の違いを気にしなくて済みます)
- コンパイラーは [w64devkit](https://github.com/skeeto/w64devkit) の x86 版 (GCC 16、64 MB)。「Windows XP 以降・SSE2」を対象にしていて、XP の上でもそのまま動きます (資料)
- 64 ビット版は、同じ手順 (`build.sh x64`) で、w64devkit の x64 版 (68 MB) で組みます。64 ビットだけで変えたのは 2 つです。1 つは、MinGW の `mkstemp` が、XP x64 の `msvcrt.dll` にない `_time32` を使うので、FFmpeg の別の道 (`tempnam`) に替えました。もう 1 つは、そろっていないスタックでも落ちない命令で組むこと (`-Wa,-muse-unaligned-vector-move`) です。64 ビットの Windows の GCC には、AVX の命令のためにスタックをそろえない不具合 (54412) があり、ないと、AVX2 のある CPU で H.265 の書き出しが落ちます (確かめた)。w64devkit の説明では、x64 版の対象は Windows 7 以降ですが、できたものの関数の一覧では、XP x64 で読み込める形になっています (確かめた。動くかは未確認)

### 6. 音は DirectSound で鳴らす

- 今の `cpal` は WASAPI (Vista から) だけです。`cpal` と同じ呼び方で、中が DirectSound のものに差し替えます
- 16-bit・48 kHz・2ch で、200 ms のリングバッファに、今鳴っている所の 100 ms 先まで書き続けます。Windows 11 でも動くので、手元で試せます (確かめた)
- 録音は `DirectSoundCapture` です。排他モードはないので、Windows のミキサーが、頼んだ形式 (96・48・44.1 kHz、24-bit・16-bit) に直して渡します。機器がその形式で録れるときは、そのままのビットです
- 試験では、環境変数 `LEMONTEAVIDEO_AUDIO_DEVICE` に機器の名前の一部 (仮想の音声ケーブルなら `CABLE`) を入れると、その機器だけを使います
- 音声編集で鳴らすときは、先に書いておくのを 60 ms に縮めて、遅れを時計で差し引きます (録音と伴奏の位置合わせのため)
- 排他モードと、`asio` フォルダのプログラムは外します

### 7. 映像のデコードは CPU から。DXVA は引き継ぎ

- Microsoft の資料では、**DXVA 2 は Windows Vista から**です。XP までの GPU のデコードは DXVA 1 で、映像のレンダラー (オーバーレイ・VMR-7・VMR-9) を通してしか使えません。FFmpeg の `dxva2` は DXVA 2 のものなので、DXVA 1 には使えません (資料)
- つまり DXVA 1 は、DirectShow のグラフの中で、`IAMVideoAccelerator` に自分で渡す作りになります。大きな仕事なので、独立した項目にしました (「引き継ぎ」の D4)
- **DXVA 1 は、見込みのある道です。** 作者は、XP で MPC-HC (動画の再生ソフト) を使っていて、窓の下の状態の表示に「DXVA」と出ていたのを覚えています。XP の MPC-HC は、DXVA 1 を VMR などのレンダラーと組み合わせていたはずです (未確認)。XP でも GPU のデコードが実際に使われていたことになります
- **EVR (Enhanced Video Renderer) と DXVA 2** が、拡張カーネルなしの XP SP3 でも使えるかは、資料だけでは決められません。最後の更新まで入れて .NET Framework 3.5 SP1 も入れた状態を、実機で確かめる項目にしました (「引き継ぎ」の T7)
  - 使えそうな話: .NET を入れた XP に `evr.dll` が入る、という書き込みがあります (資料)
  - 使えなさそうな話: Microsoft の担当者のブログには、EVR は XP では公式には対応していない、という返事があります (資料)
  - 分からないこと: XP の形のドライバーでは、DXVA 2 の呼び出しが DXVA 1 に置き換えられる、と Microsoft の資料にあります。Vista からの話なので、XP の `dxva2.dll` でも同じになるかは分かりません
- Windows 2000 には、拡張カーネルなしでは、EVR も DXVA 2 もない見込みです (未確認)。.NET Framework は、3.0 から XP SP2 以降が要ります
- コードで使うときは、`dxva2.dll`・`evr.dll` を実行時に探し、なければ今の方法 (DXVA 1・VMR・CPU) にします。インポートテーブルには載せません (載せると、その DLL のない PC では起動もしなくなります)
- 480 の MPEG-2 と H.264 なら、CPU だけでも動く見込みです (未確認)

### 8. 既定値

元になる値は、`crates/lemonteavideo-core/src/edition.rs` にあります。使う側で分けている所 (書き出しの形式と引数・変換の初めの選択・画面の割り付けなど) もあるので、変えるときは、`crates` を `edition::LEGACY` と `ltv_legacy` で検索してください。

| | 本体 | この版 |
|---|---|---|
| 新しいタイムライン | 4K (16:9)・60 fps | **480 の 4:3 (640x480)**・60 fps |
| 書き出しの master の映像 | H.265 (NVENC など) | **H.264** (CPU)。「種類」で H.265 (Kvazaar。とても遅い)・ProRes・FFV1 も選べる |
| 書き出しの draft (確認用の下書き) | H.265・720 | **H.264・240** |
| プロキシの映像 | H.265 | **H.262 (MPEG-2)**。シークが速いように、キーフレームは 0.5 秒ごと |
| プロキシの解像度 | 360 | **240** (4:3 の素材は 320x240) |
| ドットバイドットで、縮めずに出す大きさ | 8192 まで (高速編集の再生中は 3072)。環境設定で制限を緩和すると 16384 まで | 32 ビット版は 2048 まで、制限を緩和すると 4096 まで。高速編集の再生中は、どちらの版も 1024。32 ビット版の動画編集では、4096 を超える動画があるときは、プロキシを自動では OFF にしない |
| 書き出しの web、HTML の動画、変換の「小さくして保存」 | AV1 | **VP8** (この版だけの選択肢。同じくらいの画質で、大きさは VP9 の 2 倍ほど。VP9・AV1 も選べるが、作るのに時間がかかる) |
| HTML の、透過の動画 | VP9 | VP8 を選んでいれば **VP8** (VP9・AV1 を選んだときは VP9) |
| 変換で、はじめに選ばれているもの | 小さくして保存 | どこでも再生 |
| 変換の「どこでも再生」の大きさ | 2K | **480** |
| 設定などを置くフォルダ | `lemonteavideo` | `lemonteavideo-legacy` の中 (同じ PC で本体と両方動かしても、設定を取り合わない) |

プロジェクトファイルの形式は変えません。この版で作ったものは本体で開け、本体で作ったものもこの版で開けます (使っている機能が外してあれば、その部分は出ません)。HTML の動画の「VP8」は本体にない選択肢なので、本体では、はじめの値の AV1 になります (ほかの HTML の設定は、そのまま残ります)。本体で VP9 などに変えて保存していても、この版で開き直すと、VP8 に戻ります。

## 置き換えの対応表

| 本体 | この版 | 状態 |
|---|---|---|
| Rust 1.100.1 (x86_64-pc-windows-msvc) | rust9x 1.100.1 (i686-rust9x-windows-msvc と、XP x64 用の x86_64-rust9x-windows-msvc) | 確かめた |
| winit + eframe | Win32 API の窓 (`CreateWindowExW`・`WM_*`・IMM32) | できた |
| wgpu で画面を描く | CPU + GDI → Direct3D 9 | CPU + GDI ができた。Direct3D 9 は引き継ぎ |
| wgpu で合成 | CPU で合成 (本体にあるもの) | できた |
| プレビューの映像 (wgpu の画像) | 画面の中に描く → オーバーレイ・VMR7・VMR9・Direct3D 9 | 画面の中に描くものができた。ほかは引き継ぎ (D2・D3) |
| CUDA・D3D12VA・Vulkan のデコード | CPU → DXVA 1 (使える PC では DXVA 2 も。T7・D5) | CPU ができた。DXVA は引き継ぎ (D4・D5) |
| NVENC・QSV・AMF | CPU のエンコーダー | できた |
| WMV 9・VC-1 の書き出し (Media Foundation) | 同じエンコーダーを、DMO として使う (Windows Media Player 9 以降と一緒に入る) | できた。XP の実機では未確認 |
| H.265 の書き出し・プロキシ | 主な形式は H.264 (OpenH264)・MPEG-2 (FFmpeg の中のもの)。H.265 (Kvazaar) は、master の「種類」と「カスタム」で選べる | できた |
| WASAPI (cpal) | DirectSound (再生と録音) | できた |
| ファイルを選ぶ窓 (rfd。`IFileDialog`) | `GetOpenFileNameW`・`GetSaveFileNameW`・`SHBrowseForFolderW` | できた |
| `SHGetKnownFolderPath` | `SHGetFolderPathW` | 確かめた |
| `%LOCALAPPDATA%` | `SHGetFolderPathW` の `CSIDL_LOCAL_APPDATA` (2000・XP には、この環境変数がない。未確認) | 直した |
| 使う言語 (sys-locale) | `GetUserDefaultUILanguage` | できた |
| タイ文字のフォント (Leelawadee UI) | Tahoma (2000・XP に入っている) | できた (作者の PC では Leelawadee UI で確かめた。Tahoma は未確認) |
| 乱数 (`ProcessPrng`) | 使うクレートを外す | 外した (確かめた) |
| フォント | OS を通さない (画面は、同梱の Noto Sans CJK。文字を入れるときの一覧は、本体と同じで、フォントのフォルダを読む) | できた |
| 文字起こし (whisper.cpp。AVX2) | 外す | 外した |
| CoreAudio の AAC | 当時の QuickTime に入っているもの | 引き継ぎ (T6・W5)。なければ、FFmpeg の AAC を使う |

## 作りの分け方

本体のソースは、なるべく変えません。この版だけのものは、`legacy` フォルダの**別のワークスペース**に置きます。本体の `Cargo.toml`・`Cargo.lock` とは別なので、本体の組み立てと試験には影響しません。

```
crates/                      本体 (そのまま使う。この版の分かれ道は、cfg のフラグ ltv_legacy と core の edition.rs)
legacy/
  Cargo.toml                 組むアプリと、差し替えるクレート ([patch.crates-io])
  .cargo/config.toml         target とリンクの指定、フラグ ltv_legacy
  apps/                      アプリごとの Cargo.toml (ソースは crates/ の main.rs をそのまま使い、依存だけを替える)
  compat/                    互換レイヤー: 古い Windows にない関数の代わり
  frame/                     eframe と同じ呼び方の入り口。下の 2 つを組み合わせる
  window/                    部品 1: 窓と入力 (Win32 API)
  paint/                     部品 2: 画面の描画 (CPU + GDI)。Direct3D 9 もここに足す
  dialogs/                   ファイルを選ぶ窓 (rfd と同じ呼び方)
  sound/                     DirectSound (cpal と同じ呼び方)
  locale/                    表示の言語 (sys-locale と同じ呼び方)
  transcribe/                文字起こしの代わり (いつも「この版では使えません」と答える)
  mcp/                       本体の MCP の部品を、文字起こしなしで組む (自動保存の持ち主の確かめなどに使う)
  check/                     PC の様子を調べて、テキストに書くプログラム
  units/                     本体のクレート (playback・media) の試験を、この版の設定で流すためのもの
  ffmpeg/                    FFmpeg の組み立て
scripts/legacy/              組み立て (build.ps1) と、インポートテーブルの検査
```

**窓と入力・画面の描画・映像の表示は、1 つずつ独立したクレートにします。** 本体にも 1 つずつ差し込めるようにするためで、Windows 11 の 64 ビットでも組めて動くようにし、今の本体と並べて測れるようにします (起動の時間・メモリ・待機中の負荷・再生のコマ落ち)。

| 部品 | 受け取るもの | 返すもの | 差し替えの例 |
|---|---|---|---|
| 窓と入力 | 窓の大きさ・題名などの指示 | 操作の記録 (egui の `RawInput`) と、窓のハンドル | 本体では、この窓の上に wgpu で描くこともできる |
| 画面の描画 | 三角形の列 (egui の `ClippedPrimitive`) と窓のハンドル | なし | CPU + GDI / Direct3D 9 / (本体) wgpu |
| 映像の表示 | 映像の 1 枚と、出す場所 | 下に塗っておく色 (オーバーレイのカラーキー) | 画面の中に描く / オーバーレイ / VMR |

- **できているのは、窓と入力・画面の描画の 2 つです。** 映像の表示は、まだ部品にしていません。今は映像も、画面の絵の 1 枚 (egui のテクスチャー) として描いていて、分けるものがないためです。オーバーレイ (D2) を作る人が `legacy/video` を始めてください。手を入れる所は 2 つです: 合成のできた絵を受け取る `App::take_preview` (`crates/lemonteavideo-editor/src/main.rs`) と、窓のハンドルを持つ `legacy/frame`
- つなぐのは `frame` だけで、部品どうしは互いを知りません
- 分けきれないのは、オーバーレイの 1 か所です。画面の側が、映像の場所を決まった色 (カラーキー) で塗っておく必要があるので、「塗っておく色」だけを映像の表示から受け取ります
- **優先するのは、Windows 2000・XP で動くことと、手伝いやすいことです。** 分けると複雑になりすぎる所は分けずに、ここに理由を書きます
- 部品は、ふつうの Rust (`x86_64-pc-windows-msvc`) でも組めます。古い Windows にだけあるもの (オーバーレイなど) と、新しい Windows にだけあるものは、**あるかどうかを調べてから使う**ようにし、なければ使わずに動くようにします
- 本体のための機能 (DirectComposition での表示など) は、ここでは作りません

本体に取り入れるかは、Windows 11 で今の本体と並べて測って決めます (速くならなければ、取り入れません)。いちばん期待しているのは、映像の表示です。測れる形になったら、本体の側で次のものを測ります。測り方は、本体の `--autotest` に合わせます。

- 起動してから、最初の絵が出るまでの時間
- メモリ
- 何もしないときの、CPU と GPU の使用率
- 再生のコマ落ちと、遅れ

## 最初の版

入れたもの:

- 動画編集・変換・高速編集・音声編集・録音と、コマンドライン版
- 窓と入力 (Win32)、CPU + GDI の描画、画面の中の映像の表示
- DirectSound での再生と録音、CPU のデコードと合成
- H.264・H.265・VP9・AV1・WMV 9・VC-1・MPEG-2 などの書き出し、HTML への書き出し。読み込みは H.265 (10-bit も)・AV1・VP9 なども
- 既定値の変更 (「[既定値](#8-既定値)」)
- XP 向けの FFmpeg、PC の様子を調べるプログラム (`legacy-check.exe`)、インポートテーブルの検査

外したもの (コードは残し、組み立てのときに外す):

- GPU での合成・デコード・書き出し、8K より大きいものの部品
- 自動文字起こし、AI からの操作 (MCP)、外部プラグイン
- 排他モード、`asio` フォルダのプログラム、ベンチマーク、新しい版のお知らせ
- H.266 の書き出し (エンコーダーを入れていない。読み込みはできる)。形式を選ぶ一覧には、「この PC では作れません」と出る

できないこと:

- アニメーションの作画での、ペンの筆圧 (マウスと同じ扱いになる)
- 10-bit・HDR の H.264・H.265・VP9 の書き出し (この版のエンコーダーが 8-bit だけ)。10-bit は ProRes・FFV1・AV1 で
- Windows 2000 で、書き出しのあとに自動でシャットダウンする (使っている `shutdown.exe` が、2000 には入っていない見込み。W1)
- MIDI の鍵盤を抜いたことに、自動で気付く (知らせを受け取る関数が Windows 8 から。弾く・録るには影響しない。S4)

外した所は、ソースの中の `#[cfg(ltv_legacy)]` と `lemonteavideo_core::edition` の値 (`TRANSCRIBE`・`PLUGINS` など) で分けています。戻すときは、そこから探してください。

## 組み立て方

Windows 11 の PC で組んで、できたものを古い PC に写します (rust9x のコンパイラーは、古い Windows の上では動きません)。

**0. ソースを取ってくる**。場所は、`C:\src\ltv` のような短い所にしてください (空白や日本語の入った場所では、FFmpeg の組み立てが止まります):

```powershell
git clone -b legacy-win2000-xp https://github.com/8KVRC/LemonTeaVideoTool.git C:\src\ltv
```

先に置いておくもの (rust9x と w64devkit は、フォルダに展開するだけです。PATH や `rustup` の設定は変えません):

| 要るもの | 大きさ | 入手元 | 置き場所 |
|---|---|---|---|
| Visual Studio 2026 の「C++ によるデスクトップ開発」 (2022 は未確認) | 数 GB | Microsoft | インストール |
| LLVM (bindgen の libclang) | | 本体と同じ ([DEVELOPMENT.md](DEVELOPMENT.md)) | インストール |
| Python 3 (`py`) | | python.org | インストール |
| PowerShell 7 (`pwsh`) | | Microsoft Store か [GitHub](https://github.com/PowerShell/PowerShell/releases) | インストール (Windows に初めから入っている 5.1 では動かない) |
| rust9x 1.100.1-v1 (組み立て済み) | 152 MB (展開すると約 1 GB) | [rust9x/rust](https://github.com/rust9x/rust/releases/tag/rust9x-1.100.1-v1) | `deps\legacy\rust9x` |
| w64devkit 2.12.1 (FFmpeg を組む GCC。x86 版。64 ビット版も組むなら、x64 版も) | 展開すると約 600 MB (x64 版は約 750 MB) | [skeeto/w64devkit](https://github.com/skeeto/w64devkit/releases) | `deps\legacy\w64devkit` (x64 版は `deps\legacy\w64devkit-x64`) |
| XP 向けの FFmpeg | 約 60 MB | 下の手順で、1 回だけ組む | `deps\legacy\ffmpeg` (64 ビット版は `deps\legacy\ffmpeg-x64`) |

展開したあとの形 (この場所に、この exe がある):

```
deps\legacy\rust9x\rust9x-1.100.1-v1-x86_64-pc-windows-msvc\bin\rustc.exe
deps\legacy\w64devkit\w64devkit\bin\gcc.exe
deps\legacy\w64devkit-x64\w64devkit\bin\gcc.exe       (64 ビット版を組むときだけ)
deps\legacy\download\ffmpeg-src.tar.gz ほか            (FFmpeg などのソース。展開しない)
```

**PC の様子を調べるプログラム (T1) だけなら、FFmpeg と w64devkit は要りません**:

```powershell
pwsh scripts/legacy/build.ps1 -Package check
```

できるのは `legacy\target\i686-rust9x-windows-msvc\release\legacy-check.exe` です。これ 1 つを古い PC に写せば、動かせます。

**1. FFmpeg を組む** (作者の PC で、約 8 分)。要るソースの入手元・置く名前と、ほかの道具 (NASM・CMake・Ninja) は、[legacy/ffmpeg/build.sh](../legacy/ffmpeg/build.sh) の初めに書いてあります (ソースは、確かめた版と同じかを SHA-256 で調べてから使います)。Git Bash で:

```sh
sh legacy/ffmpeg/build.sh
```

**2. アプリを組む** (初めは約 3 分)。終わりに、できた exe と FFmpeg が古い Windows で読み込めるかも調べます:

```powershell
pwsh scripts/legacy/build.ps1
```

できたものは `legacy\target\i686-rust9x-windows-msvc\release` にあり、Windows 11 なら、その場所のままで動きます (FFmpeg と画面のフォントも隣に置きます)。

**3. 古い PC へ写す一式をまとめる** (`dist\legacy` にできる。インストールは要らず、フォルダごと写して使います):

```powershell
pwsh scripts/legacy/build.ps1 -Pack
```

**64 ビット版 (XP x64 用)** は、FFmpeg とアプリの手順に、それぞれ 1 つずつ足すだけです。一式は `dist\legacy-x64` にできます:

```sh
sh legacy/ffmpeg/build.sh x64
```

```powershell
pwsh scripts/legacy/build.ps1 -XpX64 -Pack
```

**依存のクレートを足したり変えたりしたとき**は、`Cargo.lock` が合わなくなって組み立てが止まります (知らないうちに版が変わらないようにするため)。1 回だけ `-Unlock` を付けて、できた `legacy/Cargo.lock` も一緒に PR に入れてください。足したクレートは、謝辞の一覧 (`crates/lemonteavideo-ui/src/credits.rs` の `LEGACY_ONLY`) にも書きます:

```powershell
pwsh scripts/legacy/build.ps1 -Unlock
```

## 確かめ方

- **読み込めるか**: 古い Windows は、exe や DLL が使う関数のうち 1 つでも足りないと、始めもしません (「プロシージャ エントリ ポイントが見つかりません」)。`build.ps1` の終わりに、`check_imports.py` がインポートテーブル (使っている関数の表) を読んで、2000・XP・XP x64 のそれぞれで足りないものを出します。分かるのは**読み込めるかどうかだけ**で、動くかどうかは実機で確かめます
- **クレートを足したら、実行時の探し方も見る**: 動いている途中で `GetProcAddress` で探す関数は、上の検査に出ません。足したクレートのソースを `GetProcAddress` で検索して、見つからないときに止まる作りなら、`legacy/compat` に代わりを足してください (egui が使うロックが、そうでした。「[ほかに要る修正](#ほかに要る修正)」)
- **実機の一覧と比べる**: `legacy-check.exe` が書いた `legacy-exports.txt` があれば、その PC の本物の関数の一覧と比べられます

```powershell
py -I scripts\legacy\check_imports.py --exports legacy-exports.txt legacy\target\i686-rust9x-windows-msvc\release\lemonteavideo.exe
```

- **部品の試験**: `pwsh scripts/legacy/build.ps1 -Test` (互換レイヤー・窓・描画・音・ダイアログと、WMV・VC-1 の書き出し)。64 ビット版は `-XpX64 -Test`
- **本体と並べて測る**: `pwsh scripts/legacy/build.ps1 -X64`。XP x64 向けのもの (`-XpX64`) とは別で、同じ窓と描画のまま、本体用の Rust と FFmpeg (`pwsh scripts/fetch_ffmpeg.ps1` で `deps\ffmpeg` に入る。[DEVELOPMENT.md](DEVELOPMENT.md)) で組みます。Windows 11 で、今の本体と並べて測るためのものです。できたものは `legacy\target\x86_64-pc-windows-msvc\release`
- **2000・XP の待ち方を、Windows 11 で試す**: ロックの待ち方は、OS にある関数で変わります (「[ほかに要る修正](#ほかに要る修正)」)。環境変数 `LEMONTEAVIDEO_WAIT` を `2000` か `xp` にしてアプリを動かすと、その Windows にない関数を「ない」ことにして動きます

```powershell
$env:LEMONTEAVIDEO_WAIT = '2000'; .\lemonteavideo.exe
```

- **画面の自己テスト**: 本体と同じ `--autotest` が使えます。マルチカメラのプロジェクトを開いて、再生・切り替え・文字・分割・取り消しをして、画面の絵を撮って終わります

```powershell
.\lemonteavideo.exe 作品.ltvproj --autotest 画面.png --window 1024x768
```

- **本体の試験**: 共通のクレート (`crates/`) を直したら、本体の試験も全部通してください ([CONTRIBUTING.md](../CONTRIBUTING.md))

関数の一覧は `scripts/legacy/api_since.txt` です。「どの版で入ったか」だけを表にしたもので、kernel32・advapi32 は Geoff Chappell 氏の一覧、msvcrt は mingw-w64 の定義、ほかは Windows SDK のヘッダーの版の指定から作りました。この表で見落とさないように、検査のたびに、その PC の SDK の全部のヘッダーとも突き合わせます。どちらにもない関数と、番号だけで指す関数は「未確認」と出して、組み立てを止めます (資料で確かめて、表に足してください)。 番号だけで指す関数は、`@135` のように書きます。
サービスパックごとの違いまでは分からないので、実機で「読み込めるはず」と違う結果になったら、そのまま知らせてください。表を直します。

## 協力者への引き継ぎ

番号を選んで、[issue](https://github.com/8KVRC/LemonTeaVideoTool/issues) で「これをやります」と知らせてください。重ならないようにするためです。

**exe がほしいとき**: 組み立て済みのものは、まだ GitHub に置いていません。自分で組むか (Windows 11 の PC が要ります。「[組み立て方](#組み立て方)」)、issue で相談してください (渡せるかは、そのときに決めます)。

報告には、いつも次のことを書いてください: Windows の版とサービスパック、CPU、メモリ、GPU とドライバーの版、音の機器、拡張カーネルと非公式の更新パックの有無と版。**エラーの文は、そのまま** (写真でもかまいません)。アプリが落ちたときは、クラッシュレポート (ユーザーのフォルダの `Local Settings\Application Data\lemonteavideo-legacy\lemonteavideo\crash` にできるテキスト) も付けてください。**クラッシュレポートには、ファイルの場所が入ることがあり、そこにユーザー名やファイルの名前が含まれます。付ける前に中を見て、見せたくない所は消してください** (`legacy-check.exe` のテキストには、入りません)。

### T. 試す (コードは書かなくてよい)

| 番号 | すること | 試し方 | 報告してほしいこと |
|---|---|---|---|
| T1 | **PC の様子を調べる** | `legacy-check.exe` を動かす (1 分ほど)。同じフォルダに `legacy-check.txt` と `legacy-exports.txt` ができる | その 2 つのテキスト。オーバーレイ・Direct3D 9・DirectSound の能力、WMV 9・VC-1 のエンコーダーがあるか、画面に描く速さ、OS が持つ関数の本物の一覧が分かり、下の D・S の設計が決まる。ユーザー名・PC の名前・ファイルの場所は書かない |
| T2 | コマンドライン版が動くか | `lemonteavideo-cli --version`、`probe 動画`、`multicam 動画1 動画2 -o 作品.ltvproj` (プロジェクトを作る)、`export 作品.ltvproj -o 出力.mov --duration 10` | 動いたか、かかった時間、できた動画が再生できるか |
| T3 | 画面が出るか | `lemonteavideo.exe` を開き、動画編集を選ぶ | 窓が出るか、文字が化けないか、マウス・ホイール・日本語入力・ファイルを選ぶ窓・ドラッグ & ドロップが動くか |
| T4 | 再生 | 480 の動画を 4 本読み込み、マルチカメラにして、プロキシを作り、10 分再生する | プレビューの上に出る「合成 ○ ms・UI ○ fps」の数字、映像がかくつくか、音と映像のずれ、CPU の使用率 |
| T5 | 長い書き出し | 1 時間のタイムラインを、H.264 の 480 で書き出す | 最後まで終わるか、かかった時間、メモリの使用量 |
| T6 | QuickTime の AAC | QuickTime 7 を入れた PC で、書き出しの音声に「CoreAudio AAC」が出るか | 出るか、できた音が正しいか、QuickTime の版、`CoreAudioToolbox.dll` の場所 |
| T7 | **EVR と DXVA 2 が使えるか** (拡張カーネルを入れていない PC で) | XP: 最後の更新まで入れて、.NET Framework 3.5 SP1 も入れた状態で、T1 を動かす。次に、MPC-HC などで動画を再生し、レンダラーを VMR・EVR と替えてみて、DXVA Checker でも調べる。2000: 最後の更新まで入れた状態で、T1 だけ | `evr.dll`・`dxva2.dll` があるか (`legacy-check.txt` の「DLL の版」に出る)。XP は、レンダラーごとに、映像が出るか・状態の表示に DXVA と出るかと、DXVA Checker に出るデコーダーの名前 (DXVA 1 か 2 か) も。GPU とドライバーの版 (ドライバーごとに違うはず) |
| T8 | WMV・VC-1 の書き出し | 変換の「カスタム」で、WMV と VC-1 を選ぶ。Windows Media Player が 9・10・11 のどれでも (古いものは、中の作りが違う) | 選べるか、できた動画が再生できるか、Windows Media Player の版 (WMV 9 は 9 から、VC-1 は 11 の頃から使える見込み) |
| T9 | **XP x64 の 64 ビット版** | 64 ビット版の一式 (`legacy-x64`) で、T1・T2・T3・T8 を同じように。そのあと 32 ビット版でも | 64 ビット版の `legacy-check.exe` が作る 2 つのテキスト (64 ビットの DLL の関数の一覧は、32 ビット版では調べられない)。WMV・VC-1 が選べるか (選べなければ、Windows Media Encoder 9 Series x64 Edition を入れたあとにも)。どこまで動くか、32 ビット版との速さの違い |

T1 がすべての始まりです。**まず T1 だけでも、とても助かります。**

### D. 映像 (表示とデコード)

| 番号 | すること | 大きさ | 触る所 |
|---|---|---|---|
| D1 | 画面を Direct3D 9 で描く | 中 | `legacy/paint` |
| D2 | オーバーレイ (メイン画面だけ) | 中 | `legacy/video` |
| D3 | VMR7・VMR9、または Direct3D 9 の `StretchRect` | 中〜大 | `legacy/video` |
| D4 | DXVA 1 のデコード | 大 | `legacy/video` と、media の `hw.rs` にならった新しい経路 |
| D5 | DXVA 2 (XP の最後の更新か、拡張カーネル)・D3D11VA (拡張カーネル) | 中 | media の `hw.rs` |

**D1 Direct3D 9 の描画**
- 受け取るのは、頂点 (位置・画像の座標・色) とインデックスと、切り抜く四角だけです。`DrawIndexedPrimitiveUP` と `SetScissorRect` で描けます
- 色は、アルファを乗算済み (`D3DBLEND_ONE` と `D3DBLEND_INVSRCALPHA`)。インデックスが 65,535 を超えるときは `Mesh::split_to_u16` で分けます。画像の大きさの上限は `MaxTextureWidth` を `max_texture_side` に入れます
- **DirectX 9 Ex**: Microsoft の資料では、`Direct3DCreate9Ex` は Windows Vista からです (資料)。ただ作者には、XP で「DirectX 9 Ex」を選べるゲーム (PHANTASY STAR ONLINE 2 の後期) を動かした経験があります。T1 の `legacy-check.txt` の「新しい Windows の関数」に、`Direct3DCreate9Ex` があるかが出ます。あれば使えるときだけ使う形 (実行時に探す) で候補に入れ、なければふつうの Direct3D 9 だけにします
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
- XP では、EVR も使えるかもしれません (T7)。使うなら `evr.dll` を実行時に探し、なければ VMR か `StretchRect` にします

**D4 DXVA 1**
- レンダラーの入力ピンの `IAMVideoAccelerator` に、GPU が受け取る形 (`DXVA_PictureParameters` など) で渡します。データの構造は DXVA 2 と同じ (資料) なので、FFmpeg の `dxva2_mpeg2.c`・`dxva2_h264.c` が手がかりになります (写すとライセンスが変わるので、仕様の資料から書いてください)
- まず MPEG-2 (仕様が小さく、対応する GPU が多い)、次に H.264

**D5 DXVA 2・D3D11VA**
- まず T7 の結果を見てください。拡張カーネルなしの XP でも、DXVA 2 のデコーダーが出るかもしれません。EVR で映像が出ることと、GPU でデコードできることは別なので、両方を確かめます
- 「[拡張カーネル](#拡張カーネル)」の表の DLL が、動画のデコードまでできるかは、誰も確かめていません。まず DXVA Checker などで、対応するプロファイルが出るかを見てください
- 出るなら、FFmpeg を `dxva2`・`d3d11va` を入れて組み、`-hwaccel dxva2` で試します (今の FFmpeg は、どちらも外して組んでいます)
- アプリから使うときは、DLL を実行時に探し、なければ今の方法 (DXVA 1・VMR・CPU) にします

### S. 音

| 番号 | すること | 大きさ | 触る所 |
|---|---|---|---|
| S1 | DirectSound の遅れを測って、映像とそろえる | 小 | `legacy/sound`。既定の長さで音が切れないか、音と映像がずれないか |
| S2 | 録音を実機で確かめる | 小 | 録音の窓で、形式ごと (24-bit・16-bit、48・96 kHz) に録れるか、音が抜けないか、伴奏と録音の位置が合うか。直すなら `legacy/sound` の `Capture` と playback の `input_dsound.rs` |
| S3 | 鍵盤で弾いたときの遅れを減らす | 中 | playback の `speaker_dsound.rs`。今は、先に 60 ms 分を書いている。ドライバーによって、どこまで縮められるか |
| S4 | MIDI の鍵盤 | 小 | 鍵盤がつながるか、弾けるか、使っている途中で抜いても止まらないか。抜いた知らせの関数 (`CM_Register_Notification`) は Windows 8 からなので、今は受け取っていない。足すなら `RegisterDeviceNotificationW` で、場所は `legacy/compat` |

### W. OS の違い

| 番号 | すること | 大きさ |
|---|---|---|
| W1 | Windows 2000 だけで出る問題 (インポートテーブルの検査を通っても動かないもの) を直す。見つかっているもの: 書き出しのあとのシャットダウン、子のプロセスを一緒に終わらせること (「[ほかに要る修正](#ほかに要る修正)」) | 中 |
| W2 | XP x64 の 64 ビット版を、実機で動くようにする (T9 の結果から。組み立てと、Windows 11 での確かめは済み) | 中 |
| W3 | メモリの少ない PC (512 MB〜1 GB) で動くように、ためておく量を減らす。32 ビット版では、8K の素材を 4 本、プロキシなしで読むと、メモリが足りずにアプリが終わる (Windows 11 で確かめた)。高速編集で 8K を開いて止めたときも、2 GB の PC では足りないかもしれない (未確認)。今は、32 ビットなら PC のメモリに関わらず決まった上限: 取り消しの記録 128 MB (core の `UNDO_BYTES`)、逆再生のフレーム 192 MB と先読み 96 MB (media の `cursor.rs`。動画 1 本ごと)、文字の絵 128 MB (render の `TEXT_CACHE_BYTES`)、楽器の音 128 MB (sound の `bank.rs`) など | 中 |
| W4 | 1 コアの CPU で、再生と画面の描画が取り合わないようにする (Windows 11 で CPU を 1 つに制限すると、動画編集は動いたが、録音の自己テストで、流している曲が 1〜2 回途切れた) | 中 |
| W5 | 古い QuickTime (`CoreAudioToolbox.dll` のない版) の AAC を、QuickTime の API で使う | 中 |

### F. 外したものを戻す

外部プラグイン (32 ビットの VST3・CLAP など)、AI からの操作、文字起こし。動画編集が実機で動いてから、相談させてください。

## 拡張カーネル

なくても動くことを基本にします。入っている PC では、次のものが使えるかもしれません。**動画のデコードまで動くかは、どれも未確認です** (D5)。EVR と DXVA 2 は、拡張カーネルなしの XP でも使えるかもしれません (T7)。

| | Windows 2000: 黒翼猫氏の拡張カーネル | XP・XP x64: One-Core-API |
|---|---|---|
| 版 | 3.1l (2023-12)。2.9i は、2026-09 に公開し直し | 4.0.10 (2026-08) |
| DirectX 10・11 | 2.8 から、一部が動く。GPU のドライバーが DirectX 10・11 に対応していることが条件。配布元の 2016 年の試験では、DirectX 10 の見本 34 個のうち、完全に動いたのは 10 個 | `d3d10.dll`・`d3d11.dll`・`dxgi.dll` が入っている。既定はソフトウェアの描画で、GPU を使うには wined3d の DLL をアプリのフォルダに写す |
| DXVA 2 (`dxva2.dll`) | 配布元のブログを検索しても、DXVA 2 の記事は出てこない | `dxva2.dll`・`evr.dll` が入っている |
| WASAPI (`mmdevapi.dll`) | 分からない | 入っている |
| AVX | 配布元のブログには、対応の記事がない | **XP SP3 の 32 ビットだけ**、AVX 対応の版がある |

**AVX について**: AM4 の PC で Windows 2000 を動かす方法は、黒翼猫氏の記事があります (資料)。ただし、CPU に AVX があっても、OS が AVX のレジスターを保存しないと使えません。素の 2000・XP はしないので、AVX が使えるのは上の版を入れたときだけです。
アプリの側は、Rust も FFmpeg と一緒に組むものも、OS が AVX を使える状態にしているか (CPUID の OSXSAVE) を調べてから使うので、**SSE2 で組んでおけば、使える PC では自動で AVX2 を使います**。特別な版は要りません。ただ、Kvazaar だけは、OS を見ずに `xgetbv` を実行する作りで、XSAVE のある CPU (AM4 など) の素の 2000・XP では、H.265 の書き出しで落ちるはずでした。組むときに直しています (`legacy/ffmpeg/build.sh`)。

XP x64 (NT 5.2) で、32 ビットの XP より増える関数のうち、関わるもの (資料): `FlsAlloc`・`RegGetValueW`・`GetThreadId`・`SetThreadStackGuarantee`・`GetCurrentProcessorNumber`。どれも代わりを用意するので、無理に使い分けません。いちばんの利点は、64 ビットのメモリの広さです。

## ほかに要る修正

要望になかったもので、調べて分かったものです。

| 所 | 何が違うか | どうするか | 状態 |
|---|---|---|---|
| ロックの待ち方 | egui が使うロック (`parking_lot_core`) は、待つときに、Windows 8 からの `WaitOnAddress` か、XP からの `NtWaitForKeyedEvent` などを使う。2000 にはどちらもなく、画面と裏のスレッドがロックを取り合った所で落ちる | 同じ決まりのものを作って (`legacy/compat/src/keyed.rs`)、関数を探されたときに渡す。XP・Vista・7 でも、本物ではなくこちらを渡す (本物の「起こす」は、相手が待ちに入るまで戻らない。条件変数が、ごくまれに、まだ待っていない自分を起こそうとして、そこで止まるため) | 済み (Windows 11 で、新しい関数をないことにして確かめた。「[確かめ方](#確かめ方)」) |
| メモリ | 32 ビットのアプリが使えるのは 2 GB (`/LARGEADDRESSAWARE` で、XP x64 と 11 では 4 GB)。本体は、取り消しの記録だけで 1 GB まで使う (`UNDO_BYTES`) | 32 ビットでは 128 MB までにした | 済み |
| exe のサブシステムのバージョン | これが 6.0 だと、XP は「有効な Win32 アプリケーションではありません」と断る | 5.0 にした (リンカーは rust-lld。確かめた) | 済み |
| exe の Load Configuration の大きさ | 32 ビットの exe では、XP までの Windows のために 64 と決まっている (資料)。Microsoft のリンカーはそう書くが、rust-lld は中身の本当の大きさ (192) を書く | 組んだあとに 64 に直す (`scripts/legacy/load_config.py`。`build.ps1` が呼ぶ)。検査でも見る | 済み |
| DLL の静的な TLS | Vista より前は、あとから読み込む DLL の中の静的な TLS が動かない | rust9x は使わない設定 (資料)。FFmpeg は、起動のときに読み込む | 済み |
| ファイルの圧縮と展開 | 「プロジェクトをまとめる」の展開の確かめで、Windows 10 からの `tar.exe` を使っている | 試験だけなので、飛ばす | 済み |
| 新しい版のお知らせ | Windows の `curl.exe` を使う (XP にはない) | 外した | 済み |
| 終わったらシャットダウン | `shutdown.exe` は、2000 には入っていない (未確認) | `ExitWindowsEx` を使う | **まだ** (W1)。今は、どの Windows でも `shutdown.exe` を呼ぶ |
| 子のプロセスを一緒に終わらせる | ジョブの「閉じたら終わらせる」が、2000 でも使えるか (未確認) | 使えなければ、終わるときに止める | **まだ** (W1)。使えないと、作業中にアプリを閉じたときと落ちたときに、裏で動いている FFmpeg が残る |
| コアの種類・電源の設定 | `GetLogicalProcessorInformationEx`・`SetThreadSelectedCpuSets` などがない | 「分からない」と答える (本体は、分からなければ何もしない作り) | 済み |
| CPU の数 | Windows 2000 Professional は、コア 1 つを CPU 1 つと数えて、2 つまでしか使わない (未確認) | 1〜2 コアでも動くようにする | 1 コアでは、音が途切れることがある (W4) |
| 時計 | 当時のマルチコアの PC では、`QueryPerformanceCounter` がコアごとにずれることがある (未確認) | 戻ったら無視する。音の位置を基準にする | 済み (Rust の標準の決まり) |
| 高い DPI | 2000・XP の画面は 96 dpi が前提で、窓ごとの拡大率はない | いつも 1 倍。文字の大きさは、環境設定の拡大率で | 済み |
| フォント | 同梱の Noto Sans CJK は、OS を通さずに読むので使える (確かめた)。大きさは約 19 MB | そのまま。メモリの少ない PC 向けに MS ゴシックも選べるようにする案 (W3) | 済み。MS ゴシックは、まだ (W3) |
| 署名の確かめ | SHA-256 の署名を、古い Windows は確かめられないことがある。CoreAudio の DLL を使う前に、署名を見ている | T6 で確かめる | **まだ** (T6) |
| 大きなファイル | FAT32 は 1 ファイル 4 GB まで | 書き出しの前に、空きと一緒に知らせる案 | **まだ** (案) |
| コンソール | 文字コードは 932。`AttachConsole` は 2000 にない | 日本語は `WriteConsoleW` で出す (rust9x の標準のまま) | 済み |

## 画面の速さ

![CPU だけで描いた試作の画面](images/legacy_cpu_paint.png)

試作 (CPU だけ、1 コア、32 ビット・SSE2、最適化はまだ) で、動画編集に似せた 1024x768 の画面 (文字 1,132 個、三角形 11,278 個、640x480 の映像 1 枚) を描いた時間です。

| | 作者の PC (Core i9-14900K) |
|---|---|
| 画面の計算 (egui) | 約 1 ms |
| 描画 | 約 4〜5 ms (縁のぼかしを入れると約 8 ms) |

当時の CPU が、1 コアで 7〜10 倍遅いとすると、1 枚 40〜60 ms (1 秒に 15〜25 枚) の見込みです (**見積もりで、未確認**)。操作していないときは描き直さないので、止まっているときの負荷はありません。
遅ければ、変わった所だけ描き直す・Direct3D 9 (D1)・映像だけオーバーレイ (D2) の順に効くはずです。

## 合成と書き出しの速さ

本体の合成をそのまま 32 ビット (SSE2 の Rust と、XP 向けの FFmpeg) で組み、**作者の PC の 1 コアだけ**で測りました。素材は 854x480・30 FPS の MPEG-2 です。

| | 1 枚 |
|---|---|
| 854x480 で合成: カットだけ | 6.6 ms |
| 854x480 で合成: 映像 2 枚 (1 枚は半透明の小窓) と文字 | 14.7 ms |
| プレビュー (240 のプロキシ、約 426x240): カットだけ | 5.4 ms |
| プレビュー (同じ): 映像 2 枚と文字 | 7.7 ms |
| 書き出し: H.264 の 854x480 (OpenH264。読み込みも含む) | 1.3 ms |
| プロキシの作成: MPEG-2 の 240 (縮小と読み込みも含む) | 0.9 ms |

- 30 FPS の再生には、1 枚 33 ms までに収める必要があります。当時の CPU が 7〜10 倍遅いとすると、プレビューは 1 枚 40〜80 ms です。画面の描画も重なるので、**1 コアの CPU では、そのままではコマ落ちする見込み**です (見積もりで、未確認)。2 コアあれば、合成と画面を分けられます
- **プレビューのドットバイドット表示** (動画の 1 画素を、画面の 1 画素に。はみ出す分はドラッグで動かす) は、低い解像度の画面で細かい所を見るのに向きます。このときは、タイムラインの大きさで合成します。既定の 640x480 なら負荷はあまり変わりませんが、2K などの大きなタイムラインでは、再生はかくつく見込みです (未確認)。止めて見る分には困りません。高速編集にも同じ表示があり、横が 1024 を超える動画は、再生中だけ粗く読んで、止めると画素どおりに出します (32 ビット版は、ふだんは 2048 まで) (本体は 3072 まで)
- 余地はあります: プレビューをプロキシと同じ大きさにして伸び縮みを省く (今は 426x238 に縮めていて、ここに時間がかかっている)、変わった所だけ描き直す、映像だけオーバーレイで出す (W4・D1・D2)
- H.264 の書き出しとプロキシの作成は、当時の CPU でも、動画の長さより短く終わる見込みです (未確認)

書き出しの形式ごとの速さも、同じように 1 コアだけで測りました。素材は、カメラで撮った映像を 640x480・30 FPS に縮めたものです。**古い CPU にない命令 (SSE3 から AVX2 まで) は使わないように制限しています** (H.264 と、AV1 の読み込みだけは、制限できていません)。

| 640x480 | 書き出し 1 枚 | 当時の CPU で、1 分の動画に (見積もり) | 読み込み 1 枚 |
|---|---|---|---|
| H.264 (OpenH264) | 約 1 ms | 10〜20 秒 | 0.4 ms |
| VP8 (web・HTML・「小さくして保存」の標準) | 約 3 ms | 40 秒〜1 分 | 0.7 ms |
| VP9 | 約 26 ms | 5〜8 分 | 0.7 ms |
| H.265 (Kvazaar) | 約 75 ms | 15〜25 分 | 1.2 ms |
| AV1 (libaom) | 約 160 ms | 35〜50 分 | 0.8 ms |

- VP8 は、あとから足したので、別の映像で VP9 と並べて測った比 (書き出しは約 8 倍速く、読み込みはほぼ同じ) から出した値です
- 新しい命令も使うと、VP9 で 1.4 倍、H.265 で 1.6 倍、AV1 で 2 倍ほど速くなります。SSSE3 や SSE4.1 のある CPU (Core 2 など) では、この間になる見込みです (未確認)
- 64 ビット版との差は、命令をそろえると 1 割ほどでした (新しい命令も使うと、H.265 は 2 倍)
- 読み込みは、どれも 1 枚 1 ms ほどです。当時の CPU でも、480 なら再生できる見込みです (未確認)

## 資料

- rust9x: [リポジトリ](https://github.com/rust9x/rust)・[説明](https://github.com/rust9x/docs)・[制限](https://github.com/rust9x/docs/blob/main/limitations.md)
- FFmpeg の古い Windows: [XP の対応を外した変更](https://github.com/FFmpeg/FFmpeg/commit/9b121dfc32)・[残りを外した変更](https://github.com/FFmpeg/FFmpeg/commit/8f144d9e3d)・[最低を Windows 7 にした変更](https://github.com/FFmpeg/FFmpeg/commit/a72b9465cd)
- w64devkit: [説明](https://github.com/skeeto/w64devkit#readme) (x86 版の対象は、XP 以降・SSE2)
- オーバーレイ: [DDCAPS](https://learn.microsoft.com/en-us/windows/win32/api/ddraw/ns-ddraw-ddcaps_dx7) (`dwMaxVisibleOverlays`・伸び縮みの制限)
- DXVA: [About DXVA 2.0](https://learn.microsoft.com/en-us/windows/win32/medfound/about-dxva-2-0) (要る OS と、使えるレンダラー、XP の形のドライバーでの動き)・[VMR-7](https://learn.microsoft.com/en-us/windows/win32/directshow/video-mixing-renderer-filter-7) (XP から)・[VMR-9](https://learn.microsoft.com/en-us/windows/win32/directshow/video-mixing-renderer-filter-9)
- exe の形: [IMAGE_LOAD_CONFIG_DIRECTORY](https://learn.microsoft.com/en-us/windows/win32/api/winnt/ns-winnt-image_load_config_directory64) (32 ビットでは、大きさを 64 に)
- DirectX 9 Ex: [Direct3DCreate9Ex](https://learn.microsoft.com/en-us/windows/win32/api/d3d9/nf-d3d9-direct3dcreate9ex) (Vista から)
- EVR と XP: [Media Foundation の資料についての、Microsoft の担当者のブログ](https://learn.microsoft.com/en-us/archive/blogs/mikewasson/recent-updates-to-media-foundation-documentation) のコメント (2008-04。XP には公式には対応していない・.NET で `evr.dll` が入る)
- DirectX の再頒布版: [2010 年 6 月版の説明](https://www.microsoft.com/en-us/download/details.aspx?id=8109)・[Not So Direct Setup](https://walbourn.github.io/not-so-direct-setup) (2000 で使えるのは 2010 年 2 月版まで)
- XP x64 の 64 ビットの WMV のエンコーダー: [Windows Media Encoder 9 Series x64 Edition の記事](https://forest.watch.impress.co.jp/article/2005/11/18/wme9x64.html) (2005-11)・[その部品の一覧のある、Microsoft の更新の資料](https://learn.microsoft.com/en-us/security-updates/securitybulletins/2010/ms10-094) (XP x64 SP2 向けの x64 の部品がある)
- 黒翼猫氏: [Windows 2000 の拡張カーネル](https://win2k.org/blog/2010/12/02/1299806/)・[DirectX 10/11 に一部対応した 2.8](https://win2k.org/blog/2016/03/31/1925666/)・[DirectX 10 の試験の表](https://win2k.org/blog/2016/06/20/1930816/)・[AM4 に Windows 2000 を入れる実験](https://win2k.org/blog/2020/12/10/2004918/)
- One-Core-API: [配布と説明](https://github.com/shorthorn-project/One-Core-API-Binaries)
- 関数がどの版で入ったか: [Geoff Chappell 氏の KERNEL32 の一覧](https://www.geoffchappell.com/studies/windows/win32/kernel32/api/index.htm)・[mingw-w64 の msvcrt.def.in](https://github.com/mingw-w64/mingw-w64/blob/master/mingw-w64-crt/lib-common/msvcrt.def.in)
