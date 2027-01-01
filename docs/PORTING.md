# Linux・macOS への移植の手引き

LemonTea Video Tool は Windows 11 用のソフトです。Linux と macOS では、**組み立てられて、試験が走り、画面が開くところまで**を GitHub の自動の確かめ
(`.github/workflows/unix.yml`) で見ています。ふだん使える状態ではありません。足りないものの一覧と、足すときに触るファイルをここにまとめます。

作者の手元には Linux と Mac の実機がありません。実機での開発と確かめは、協力してくださる方にお願いしています。

- はじめの 1 歩: 下の「組み立てて動かす」
- 何をすればよいか: 下の「機能ごとの今の状態」。上から順に大事です
- PR の決まり: [CONTRIBUTING.md](../CONTRIBUTING.md)。設計の全体: [ARCHITECTURE.md](ARCHITECTURE.md)

## 組み立てて動かす

自動の確かめと同じ環境は、Ubuntu 24.04 (x86_64) と macOS 15 (Apple シリコン) です。ほかの版でも動くかもしれませんが、確かめていません。

### Linux

```bash
git clone https://github.com/8KVRC/LemonTeaVideoTool.git && cd LemonTeaVideoTool
sudo apt-get install $(bash scripts/setup_unix.sh --packages)   # Ubuntu・Debian。Fedora・Arch の名前も出せる
bash scripts/setup_unix.sh                                      # 足りないものの確認と、FFmpeg (deps/ffmpeg) の用意
cargo build --workspace --no-default-features
cargo run -p lemonteavideo-editor --no-default-features
```

### macOS

```bash
git clone https://github.com/8KVRC/LemonTeaVideoTool.git && cd LemonTeaVideoTool
brew install $(bash scripts/setup_unix.sh --packages)
bash scripts/setup_unix.sh
cargo build --workspace --no-default-features
cargo run -p lemonteavideo-editor --no-default-features
```

- Rust は [rustup](https://rustup.rs) で入れます。`rust-toolchain.toml` の指定で、入っている stable が使われます。1.99 以降が要るので、古ければ `rustup update stable`
- `--no-default-features` は、文字起こしを CPU だけにする指定です (付けないと CUDA Toolkit と Vulkan SDK が要ります)
- アプリは 5 つの実行ファイルに分かれています: `lemonteavideo` (動画編集と起動の画面)・`lemonteavideo-daw` (音声編集)・`lemonteavideo-convert` (変換)・
  `lemonteavideo-fast` (高速編集)・`lemonteavideo-benchmark`。起動の画面のボタンは、同じフォルダの実行ファイルを開きます
- 音声編集の GM の音色は、`pwsh scripts/fetch_gm.ps1` で `deps/gm` に置きます (約 38 MB)。なければ、macOS は OS に入っている音色で鳴り、Linux では GM の音色は鳴りません
  (内蔵のシンセとドラムは鳴ります)
- 設定と作業用のデータの場所は `crates/lemonteavideo-core/src/dirs.rs` に書いてあります (Linux は `~/.config` と `~/.local/share`、macOS は
  `~/Library/Application Support`)。環境変数 `APPDATA` と `LOCALAPPDATA` を設定すると、どの OS でもそちらを使うので、試すときに分けられます

### 試験

```bash
pwsh scripts/gen_testmedia.ps1 -Small        # 試験用の動画を作る (なければ、使う試験は飛ばす)
cargo test --workspace --no-default-features
```

- `scripts/gen_testmedia.ps1` は PowerShell (`pwsh`) で動きます。macOS は `brew install powershell`、Linux は Microsoft の案内のとおりに入れます
- 画面の確かめは、各アプリの `--autotest <画像.png>` で行います (画面を開いて画像に撮り、閉じる)。例は `.github/workflows/unix.yml` の「画面の写真」
- GPU での合成の試験は、GPU がなければ飛ばします。CPU で動く Vulkan (Mesa の lavapipe) で走らせるには、環境変数 `LEMONTEAVIDEO_SOFTWARE_GPU` に `1` を入れます
- 音の試験で、使っている機器を鳴らしたくないときは、環境変数 `LEMONTEAVIDEO_AUDIO_DEVICE` に別の機器の名前を入れます

### 実機で、最初に確かめてほしいこと

GitHub の環境には、画面・音の機器・GPU がない (か、代わりのもの) ので、次のことは実機でしか分かりません。コードを書かなくても、結果を
[issue](https://github.com/8KVRC/LemonTeaVideoTool/issues) で知らせていただけるだけで、とても助かります。OS の版・GPU・(Linux なら) デスクトップの種類と、X11 か Wayland かも書いてください。

- 5 つのアプリが開くか。文字の大きさ・窓の大きさ・拡大率 (150 % など) が合っているか
- 動画を読み込んで再生できるか。**音が鳴るか**。10 分ほど再生して、映像と音がずれないか
- (MIDI キーボードがあれば) つないで、音声編集で楽器のトラックを選んで弾くと鳴るか。抜いて、つなぎ直しても鳴るか。弾いてから聞こえるまでが遅くないか
- 書き出しとプロキシの作成ができるか (CPU と、あれば GPU のエンコーダー)
- 日本語入力 (IME) で、文字のクリップやファイルの名前を打てるか
- ファイルを選ぶ窓・ファイルのドラッグ & ドロップ
- ダイアログや別窓が、メインの窓の後ろに隠れて困らないか
- 「フォルダを開く」「場所を開く」、登録した自作のトランジションを消したときに、ごみ箱に入るか

## 決まっていること

1. **Windows の動きを変えない。** 公開している版は Windows 用です。共通の部品を変えるときは、Windows の試験 (`ci.yml`) も通してください
2. **OS に頼る実装は、機能ごとに 1 つのファイルか 1 つのモジュールにまとめる。** 外に見せるのは「使えるか」と「使う」だけにし、使う側に
   `#[cfg(windows)]` を散らさない。見本は `crates/lemonteavideo-media/src/wmv_encoder/` (`windows.rs` と、何もしない `none.rs`)
3. **ない OS での動きを決めておく。** ボタンを出さない・CPU で代わりに行う・理由を出して断る、のどれか。黙って失敗したり、代わりに危ないことをしたり
   しない (たとえば、ごみ箱へ移せないときに、消してしまわない)
4. **プロジェクトのファイルは、どの OS でも同じ。** 相対パスは `/` で書く。絶対パスは、保存した PC のもののまま書く (Windows の `C:\…` を
   ほかの OS で開いたときの扱いは `crates/lemonteavideo-core/src/io.rs` の `from_windows_path`)。VST3 の ID のように、OS で並びの違うものは
   Windows の形で書く。決まりは [PROJECT_FORMAT.md](PROJECT_FORMAT.md)
5. **macOS では、FFmpeg の AAC を選べないようにする。** macOS には CoreAudio の AAC がいつもあり、そちらの音がよいため。選ぶ所は
   `lemonteavideo_media::formats::AacEncoder` と `lemonteavideo_sound::export::aac_encoders`。macOS の FFmpeg なら `aac_at` で使える
6. **配る FFmpeg は LGPL のもの。** Homebrew の ffmpeg-full は GPL なので、開発だけに使う
7. **画面の文は日本語が元で、4 つの言語の訳を付ける。** 書き方は ARCHITECTURE.md の「画面の言語」。訳が足りないと試験が落ちます
8. OS の機能を呼ぶための部品は、Windows は `windows-sys`・`windows`、Linux と macOS は `libc` を使っています (Linux の MIDI は `alsa`)。ほかの部品を足すときは、
   使う OS だけの依存にし (`[target.'cfg(…)'.dependencies]`)、`crates/lemonteavideo-ui/src/credits.rs` の一覧にも足す

## もうある部品

OS ごとの違いは、次の部品の中に入れてあります。同じことをするときは、これを使ってください (OS の機能やコマンドを、その場で呼ばない)。

| したいこと | 部品 |
|---|---|
| 設定・作業用のデータの場所、同梱のフォントの場所 | `lemonteavideo_core::dirs` |
| 画面と楽譜のタイ文字のフォント (同梱のフォントにないので、OS のもの) | `lemonteavideo_core::dirs::thai_font` |
| ビデオ・ミュージック・ドキュメントの場所、ドライブの空き | `lemonteavideo_media::folders` |
| 今の日時 (現地の時刻)、世界標準時との差、音と MIDI の位置を突き合わせる時計 (`ticks`) | `lemonteavideo_media::clock` |
| つながっている MIDI の機器と、その入力 | `lemonteavideo_media::midi` |
| ffmpeg の実行ファイル (名前・探し方) | `lemonteavideo_media::ffmpeg_exe` |
| 子のプロセスを、別のスレッドから止める・アプリと一緒に終わらせる・メモリと時間の上限を付けて試す (メモリの上限は Windows だけ) | `lemonteavideo_media::child` |
| 書き出しの間、スリープを止める | `lemonteavideo_media::awake` |
| ほかから開けないロックのファイル | `lemonteavideo_core::io::lock_file` |
| ほかのプロセスが動いているか・いつ始まったか | `lemonteavideo_link::process` |
| フォルダを開く・ファイルの場所を開く・ごみ箱へ移す | `lemonteavideo_ui::os_shell` |
| 同じフォルダの別のアプリを開く | `lemonteavideo_ui::launch_sibling` |
| 文字のフォントを名前で探す | `lemonteavideo_render::fonts::locate` |
| プラグインのファイル (DLL・.so・.dylib) を読む | `lemonteavideo_plugin::dll` |

## 機能ごとの今の状態

記号: ○ 動く (自動の試験で確かめている) / △ 代わりの動き・一部だけ / × まだ / ― いらない。
表の中の `media/src/…` などは、`crates/lemonteavideo-media/src/…` のことです。

「○」も、実機で人が使って確かめたものではありません。

### 1. まず要るもの

| 機能 | Linux | macOS | 触る所と、足すもの |
|---|---|---|---|
| 組み立て・試験・画面が開く | ○ | ○ | `.github/workflows/unix.yml`。どちらも 1,900 を超える試験が通る。起動の画面と、動画編集・音声編集・変換・高速編集の画面の写真は、実行のページの Artifacts にある |
| 動画の読み込み・CPU のデコード・CPU の書き出し | ○ | ○ | 共通の実装 (FFmpeg) |
| GPU での合成・プレビュー | ○ | ○ | 共通の実装 (wgpu)。Linux は Vulkan (CI では、CPU で動く Mesa の lavapipe)、macOS は Metal (CI では、仮想の GPU)。CPU の合成と同じ絵になることを、50 あまりの試験で見ている |
| 音声の出力 (共有モード) | △ | △ | `playback/src/output.rs`。cpal で鳴らす作りは共通だが、**実際の機器で鳴るかは確かめていない** (GitHub の環境には機器がない)。Linux は今 ALSA で、同じ機器がいくつもの名前で一覧に並ぶ。PipeWire にするなら cpal の機能 `pipewire`。方式の名前の「WASAPI 共有モード」などの文も、OS に合わせて変える |
| 録音と、伴奏を流しながらの録音 | × | × | `playback/src/input.rs` と `speaker.rs` の、それぞれの `mod wasapi` (Windows のほかは「まだ使えません」を返すだけ)。下の「録音」 |
| MIDI キーボードの入力 | ○ | ○ | `media/src/midi/alsa.rs` (ALSA のシーケンサー)・`coremidi.rs` (CoreMIDI)。見つける・開く・受け取る・抜くを、OS の仮の機器で試験している (`midi::tests::a_virtual_device_of_the_os`。GitHub の Linux の環境のカーネルには音の部品がなくて飛ばすので、Linux は 2026-12-31 に、Ubuntu 24.04 の仮想マシンで通した)。本物の機器では確かめていない。弾いて録った音符の位置は、出力の遅れ (cpal の答える値) が合っているかによる。動画編集と音声編集が、鍵を取り合わないようにする仕組み (`ui/src/midi.rs` の `Sign`・`front`) は Windows だけで、ほかの OS では両方が受け取る |
| GPU でのデコード | △ | × | `media/src/hw.rs` の `HwKind`。下の「GPU のデコード」 |
| GPU での書き出し | △ | × | `media/src/presets.rs` の `Backend`。下の「GPU の書き出し」 |
| 配布物 (パッケージ) | × | × | 下の「配るとき」 |

### 2. 使い勝手

| 機能 | Linux | macOS | 触る所と、足すもの |
|---|---|---|---|
| キーの割り当て | ○ | △ | 操作は Command キーで動く (egui の `Modifiers::command`)。画面の文は「Ctrl+S」のままなので、macOS では「⌘S」と出したい。`Modifiers::ctrl` を直に見ている所が数か所ある (`keyframe_ui.rs`・`timeline_ui.rs`・`transform_ui.rs`) |
| 別窓 (ダイアログ・パネル) | △ | △ | `editor/src/dialog_win.rs`。Windows では、ダイアログの持ち主をメインの窓にして、いつも前に出している。ほかの OS では、後ろに隠れることがある。Wayland では、窓の位置を読むことも決めることもできない (覚えた位置に出す・窓から窓へ運ぶ操作が動かない) |
| OS に聞くマウスの位置 | △ | △ | `ui/src/os_pointer.rs`。ほかのアプリからファイルを運んでくる間、窓にポインターの動きが届かないときに使う。ない OS では egui の位置で代わりにする |
| ペン (筆圧) | × | × | マウスと同じ描き方はできる。今使っている winit 0.30 は、Linux (X11) と macOS では筆圧を渡さない (`Touch::force` がいつも空)。winit の側が先に要る。受ける側は ARCHITECTURE.md の「ペン」。`editor/src/draw/pen.rs` は Windows の合図を消すだけで、ほかの OS では要らない |
| フォルダを開く・ファイルの場所を開く・ごみ箱へ移す | △ | △ | `ui/src/os_shell.rs`。書いてあるが、実機では確かめていない (`xdg-open`・`gio trash` / `open`・Finder) |
| 文字のフォント | ○ | ○ | `render/src/fonts.rs`。既定は、Linux は Noto Sans CJK Bold (なければ同梱の Regular)、macOS はヒラギノ角ゴシック W6。Windows のフォントを使ったプロジェクトは、既定のフォントで描く。タイ文字と、アクセントの付いたギリシャ文字は、同梱のフォントにない (字幕では、タイ文字は OS のフォントを探して使う。ギリシャ文字は、まだ探さない) |
| スリープを止める | △ | △ | `media/src/awake.rs`。Linux は `systemd-inhibit` (GNOME では `gnome-session-inhibit` も)、macOS は `caffeinate` |
| 終わったら PC をシャットダウン | △ | △ | `editor/src/queue_app.rs` の `shutdown_command`。実際に切って確かめてはいない |
| ログアウトのときの自動保存 | △ | △ | `editor/src/session_end.rs`。終わる合図 (SIGTERM など) を受けて書く |
| macOS の Cmd+Q・Dock の「終了」 | ― | △ | **閉じてよいかを聞く窓を出せず、保存していない編集は自動保存に書いて終わる** (`on_exit`。次に開いたときに戻せる)。変換・高速編集・動画編集の書き出しは、中止して、途中のファイルを片付けてから終わる (動画編集の、HTML・協力者に渡す・プロキシの途中のものは、仮の名前で残ることがある)。winit 0.30 の作るメニューの「Quit」が、窓に知らせずに終わらせるため。自前のメニューにして、窓を閉じるのと同じ流れにしたい |
| 落ちたときの報告 | ○ | ○ | `media/src/crash.rs`。パニックと、ほかの部品が落ちたとき (SIGSEGV・SIGBUS・SIGILL・SIGFPE・SIGABRT・SIGTRAP) に、報告を書く。本当に落とす試験 (`media/tests/crash.rs`) がある。動いている所 (ディストリビューション・カーネル・glibc・X11 / Wayland、macOS の版・機種・Rosetta、CPU・メモリ) は `media/src/platform.rs`。スタックの使い過ぎは書けず、Rust の標準ライブラリーの知らせ (「has overflowed its stack」) も出なくなる。メモリを管理する所そのものが壊れたときも、書けないことがある |
| 子のプロセスを一緒に終わらせる | △ | △ | `media/src/child.rs` の `tie`。ふつうに終わるときだけ。下の「子のプロセス」 |
| 新しい版のお知らせ | △ | △ | `editor/src/update_check.rs`。`curl` で GitHub に聞く。配るときに、行き先を OS に合わせる |

### 3. 速さと、GPU の細かい所 (なくても使える)

| 機能 | Linux | macOS | 触る所と、足すもの |
|---|---|---|---|
| デコードした映像を GPU の上のまま合成へ渡す | × | × | `media/src/gpu_share.rs` (渡す側) と `render/src/share.rs` (受ける側)。Windows は CUDA と DirectX 12。Linux の NVIDIA なら CUDA と Vulkan の外部メモリ。macOS は VideoToolbox の CVPixelBuffer と Metal のテクスチャ。ない間は CPU のメモリを通すだけで、結果は同じ |
| 操作してから画面に出るまでの遅れを減らす | × | × | `ui/src/pace.rs`。Windows の DirectX 12 だけ。ほかの OS では eframe の順のまま描くので、動きは正しいが、更新 1 回分ほど遅れて見える。画面の空きを先に待つ方法が、Vulkan と Metal では違う |
| GPU のメモリの空き | × | × | `media/src/vram.rs`。分からないときは、控えめに使う |
| 8K より大きい書き出し (タイル) | △ | × | `render/src/tile_pipes.rs`。パイプは作ってある。使う NVENC が Linux で動くかは確かめていない |
| CPU の構成 (コアの種類) の読み取り | × | × | `media/src/cpu.rs`。測るための機能で、既定では載せ分けをしない。スレッドの優先度 (`set_priority`) もここ |
| HDD を速く読む・順番に読む | × | × | `media/src/bulk_io.rs`・`fast_io.rs`・`drive_queue.rs`。ない間は、ふつうの読み書き |
| 大きな一時ファイルの置き場所 | △ | ○ | 書き出しの音声・長い曲の音・変換の途中のものを、`std::env::temp_dir()` に書く (`render/src/lib.rs`・`sound/src/far.rs`・`convert/src/exec.rs`)。Linux の `/tmp` は、メモリの上にあることが多い (Fedora・Debian 13 など)。何 GB にもなるものは `/var/tmp` にしたい |
| 文字起こしを GPU で | × | × | `crates/lemonteavideo-transcribe`。Linux の CUDA・Vulkan は `Cargo.toml` の機能がそのまま使えるはず (確かめていない)。macOS は whisper-rs の `metal` を足す |

### 4. 特別な機能

| 機能 | Linux | macOS | 触る所と、足すもの |
|---|---|---|---|
| プラグインの読み込みと音・映像の処理 (OpenFX・CLAP・VST3・LTV) | ○ | ○ | `plugin/src/dll.rs`・`scan.rs`・`vst3.rs`・`ofx.rs`。試験用のプラグインで確かめている。**市販のプラグインでは確かめていない** |
| プラグインの画面 | × | × | `plugin/src/window.rs` (動画編集) と `plugin/src/live/pane.rs` (音声編集。ほかの OS は `pane_none.rs`)。下の「プラグインの画面」 |
| CoreAudio の AAC | ― | × | macOS では FFmpeg の `aac_at` を使う。Windows の `media/src/coreaudio_aac.rs` は、DLL を直に呼ぶもの。上の「決まっていること」の 5 |
| WMV・VC-1 の書き出し | ― | ― | `media/src/wmv_encoder/`。OS のエンコーダーを使うので Windows だけ。画面には出ない |
| 排他モード (ビットパーフェクト) | × | × | `playback/src/output.rs` の `mod exclusive`。Linux は ALSA の `hw:`、macOS は CoreAudio の hog mode |
| ASIO® での出力 | ― | ― | `asio/` と `media/src/asio.rs`。Windows だけのもので、ほかの OS では選択肢に出ない (`asio::program` がいつも None)。<br><img src="../asio/logo/ASIO-compatible-logo-Steinberg-TM-BW.png" alt="ASIO Compatible" width="100"><br>ASIO is a registered trademark of Steinberg Media Technologies GmbH. |
| VapourSynth のスクリプト | × | × | `media/src/vapoursynth.rs` の `find_vspipe` (PATH からは探す) |
| ベンチマーク | × | × | 組み立てられるだけで、開くかは確かめていない。PC の情報の読み取りは `bench/src/pc.rs`。点の付け方は変えない |

## 大きなものの進め方

### 録音

`Input::open` (`playback/src/input.rs`) は、望む形式 (`Want`) を受け取り、開いた形式 (`Info`) を返し、音のまとまり (`Packet`) を音声のスレッドから
`Sink` に渡します。使う側 (音声編集) は、この 3 つだけを見ています。

- `Packet::at` は、最初のフレームを録った時刻です (100 ナノ秒の単位)。伴奏と声をそろえるのに使うので、`lemonteavideo_media::clock::ticks` と**同じ時計**にします
- Windows の「自動」は、機器の上限のビット深度と 48 kHz を排他モードで開きます。ほかの OS では、まず cpal の共有の入力だけでも十分です
  (`Info::exclusive` を false にし、上限の形式で開けなければ `note` に理由を入れる)
- 伴奏 (`Speaker`。`playback/src/speaker.rs`) は、「音の 0 フレーム目が鳴った時刻」を答える必要があります。cpal の `OutputCallbackInfo` の時刻が使えます
- macOS では、マイクを使う許しを利用者に求める必要があります (アプリの `Info.plist` の `NSMicrophoneUsageDescription`)

### GPU のデコード

`media/src/hw.rs` は、装置を作る → デコードする → GPU の上で縮小する → 取り出す、を 1 つの流れ (`HwPipe`) にしています。経路は `HwKind` で、今は
CUDA・DirectX 12・Vulkan の 3 つです。

- Linux の NVIDIA は CUDA、ほかは Vulkan がそのまま動くはずですが、実機では確かめていません。`cargo run -p lemonteavideo-media --example hw_check` で、
  それぞれの経路を試せます。VAAPI を足すなら、縮小は `scale_vaapi` です
- macOS は VideoToolbox (`AV_HWDEVICE_TYPE_VIDEOTOOLBOX`) を足します。縮小は `scale_vt`
- 足した経路は、`DecodePath` (設定。試す順は `order`)・環境設定の画面 (editor の `main.rs`) にも出します。設定の値の名前は、一度公開したら変えられません

### GPU の書き出し

`media/src/presets.rs` の `Backend` が、NVENC・AMF・Quick Sync・CPU を表します。試しに 1 コマ書いて、使えるものだけを画面に出す作りです。

- Linux の NVENC と Quick Sync は、FFmpeg のエンコーダーの名前が同じなので、そのまま使えるはずです (確かめていません)。AMD は VAAPI (`h264_vaapi` など) を足します
- macOS は VideoToolbox (`h264_videotoolbox`・`hevc_videotoolbox`・`prores_videotoolbox`)
- 画質の値の対応 (`cq` を、それぞれのエンコーダーの指定に直す所) は、同じ絵で大きさと画質を測って決めています。`presets.rs` のそれぞれの値の説明に、
  測った結果があります。エンコーダーが設定を受け付けないときに、どれから外すかは `step_down` です

### 子のプロセス

ffmpeg などは、アプリが終わったあとに残さないようにします。Windows は、親が終わると中のプロセスも終わる「ジョブ」に入れています。Linux と macOS は、
アプリが終わるときに (`atexit`) 止めます。

- アプリが**落ちた**・強制終了された・(動画編集のほかで) 終わる合図を受けたときは、まだ残ります。標準入力で受け取る ffmpeg は、パイプが閉じて自分で終わるので、最後まで動くのは、ファイルから
  ファイルへ写すものだけです
- Linux の `prctl(PR_SET_PDEATHSIG)` は、親の**スレッド**が終わったときに効きます。作業用のスレッドから起動しているので、そのまま使うと、
  途中で ffmpeg が止まります

### プラグインの画面

- CLAP と VST3 の画面は、ホストの窓に貼り付ける形です。Linux は X11 の窓 (CLAP の `x11`・VST3 の `X11EmbedWindowID`)、macOS は NSView (CLAP の `cocoa`・
  VST3 の `NSView`) を渡します
- Windows では、プラグインの「メインのスレッド」を専用に 1 本作っています (`plugin/src/live/desk.rs`)。**macOS の画面は、プロセスの最初のスレッドでしか
  扱えません。** そこは winit が使っているので、`desk` の仕事を winit のスレッドで回す作りに変える必要があります
- Linux の VST3 は、ホストが `IRunLoop` (ファイルの見張りとタイマー) を渡す必要があります
- 画面がなくても、値はアプリの側の欄で変えられます

### 配るとき

まだ決めていません。始めるときに相談させてください。

- 対象にする OS の版と CPU
- パッケージの形 (Linux: AppImage・Flatpak・tar / macOS: `.app` を入れた dmg)。同梱するものは、`scripts/package.ps1` を見ると分かります
  (FFmpeg・`fonts`・音色・ライセンスの文)
- FFmpeg の LGPL ビルドの用意 (macOS は配られているものがないので、自分で作る。`--enable-gpl` と `--enable-nonfree` を付けない)。
  入れておきたい外の部品: zimg (HDR の変換 `zscale`)・librsvg (SVG の画像)・OpenH264・Kvazaar・SVT-AV1・libaom・libvpx・libvvenc・dav1d・libwebp・libjxl・
  Opus・Vorbis・Theora・LAME・TwoLAME・freetype と harfbuzz (`drawtext`)。VideoToolbox と AudioToolbox は、macOS では付けなくても入る。
  Windows で使っているものの設定は、`deps/ffmpeg/bin/ffmpeg -version` の `configuration` で見られる
- 同梱するライセンスの文 (`scripts/make_licenses.py` は、今は Windows の依存だけを集める。`TARGET`)
- macOS の署名と公証 (Apple の開発者の登録が要る)

## 組み立ての、細かい話

- リンクのときに止まるものは、`cargo check` では見つかりません (`#[link(name = "kernel32")]` など)。`cfg(windows)` の中に置いてください
- Linux の FFmpeg の `.so` は、組み立てのときに `target/debug` などへ写し、実行ファイルと同じフォルダを探すようにしています (`.cargo/config.toml` の rpath)。
  Windows の DLL と同じ置き方です
- 試験の素材を作るときのエンコーダーは、`lemonteavideo_core::testsupport::encoder_here`・`args_here` で選びます (LGPL の OpenH264・Kvazaar がない ffmpeg では、x264・x265)
- Apple シリコンでは、音声を 16-bit にするときの平均が、半分の目盛りだけ低くなります (FFmpeg の ARM の変換が切り捨てるため。-96 dB より小さい、いつも同じずれ)。
  気になるときは、変換を自前で行います
- whisper.cpp は CMake と Ninja で作ります (`.cargo/config.toml` の `CMAKE_GENERATOR`)
- 「開いているファイルは、消せない・上書きできない」のは Windows だけです。それに頼った排他や、使っているかの確かめを書かないでください (`io::lock_file` を使う)
- ファイル名の大文字と小文字: Windows と macOS のふつうの設定では区別せず、Linux では区別します。パスどうしを比べるときは `lemonteavideo_core::io::same_name` を使います
- macOS のファイル名は、濁点が分かれた形 (NFD) のことがあります。Windows から来た名前と比べて一致しないときは、これを疑ってください (まだ何もしていません)
- Windows でだけ使う部品が余って「使っていない」と言われるので、media・playback・plugin では、ほかの OS のときだけ、その警告を消しています
  (`src/lib.rs` の先頭)
