# 開発の手引き

LemonTea Video Tool (内部名 lemonteavideo) をソースから作る・試験する・配布物を作るための手順です。
貢献のしかた (PR の決まり) は [CONTRIBUTING.md](../CONTRIBUTING.md) にあります。

対象は Windows 11 (64 ビット) です (Linux と macOS は [PORTING.md](PORTING.md))。足りないものは `pwsh scripts/setup_dev.ps1` (最小のビルド) か
`pwsh scripts/setup_dev.ps1 -Full` (配布と同じビルド) で確かめられます (何も入れず、足りないものと入れ方を出すだけ)。

## 最小のビルド (CUDA・Vulkan なし)

文字起こしは CPU で動きます。CUDA Toolkit・Vulkan SDK は要りません。

要るもの:

- Rust (rustup。MSVC 版)。ツールチェーンはリポジトリの `rust-toolchain.toml` のもの (stable + rustfmt・clippy) が使われる
- Visual Studio 2026 (Community 可) の「C++ によるデスクトップ開発」
- LLVM (bindgen の libclang)。`C:\Program Files\LLVM` に入れれば自動で見つかる。ほかの場所なら環境変数 `LIBCLANG_PATH` にその `bin` を設定する
- CMake・Ninja (whisper.cpp のビルド。`.cargo/config.toml` の `CMAKE_GENERATOR`)
- FFmpeg の LGPL 共有ビルドを `deps/ffmpeg` に: `pwsh scripts/fetch_ffmpeg.ps1` (版を固定し、SHA-256 を確かめて展開する)
  - パスは `.cargo/config.toml` の `FFMPEG_DIR` で設定済み。DLL はビルドのときに `target/debug` などへ写される
- (なくてもよい) 音声編集の GM の音色を `deps/gm` に: `pwsh scripts/fetch_gm.ps1` (約 38 MB)。なければ、OS に入っている音色で鳴る。配布物を作るときには要る

```powershell
cargo build --workspace --no-default-features
cargo test --workspace --no-default-features --exclude lemonteavideo-mcp
```

## 配布と同じビルド (CUDA・Vulkan の文字起こし付き)

上の最小のビルドに加えて:

- CUDA Toolkit 13 (環境変数 `CUDA_PATH`)。CUDA の DLL (cudart / cublas) はビルドのときに exe の隣へ置かれる
- Visual Studio Installer で「MSVC v14.44 ビルド ツール」も入れる (下の「CUDA のホストのコンパイラー」)
- Vulkan SDK (インストーラーが環境変数 `VULKAN_SDK` を設定する。入れたら端末を開き直す)

```powershell
cargo build --release --workspace --exclude lemonteavideo-mcp
cargo test --workspace --exclude lemonteavideo-mcp --no-fail-fast
```

`lemonteavideo-mcp` は、開発のセッションが MCP サーバーとして debug の exe (`target\debug`) を使っていて上書きできないことがあるので、
ふだんは debug で作る (`cargo build -p lemonteavideo-mcp`)。配布物には release の exe を入れるので、包む前に `cargo build --release -p lemonteavideo-mcp` も作る
(`target\release` の exe は使われていないので作れる)。

機能 (Cargo の features) は `lemonteavideo-editor`・`lemonteavideo-cli`・`lemonteavideo-mcp` にあり、既定はどちらも入る:

| 機能 | 中身 | 要るもの |
|---|---|---|
| `cuda` | 文字起こしの CUDA 版 (NVIDIA の対応世代) | CUDA Toolkit 13・MSVC 14.44 |
| `vulkan` | 文字起こしの Vulkan 版 (ほかの GPU)。vulkan-1.dll は遅延読み込み | Vulkan SDK |

CUDA だけ外す例: `cargo build --release -p lemonteavideo-editor --no-default-features --features vulkan`

### CUDA のホストのコンパイラー

CUDA 13.2 の nvcc は、Visual Studio 2026 の既定の MSVC 14.52 のヘッダーで cudafe++ が落ちて whisper.cpp を作れない
(2026-12-18 に確かめた)。CUDA のホストのコンパイラーを MSVC 14.44 にする。パスは PC ごとに違うので、リポジトリではなく
各自の `%USERPROFILE%\.cargo\config.toml` に書く (cargo はリポジトリの設定と合わせて読む):

```toml
[env]
CMAKE_CUDA_HOST_COMPILER = "C:\\Program Files\\Microsoft Visual Studio\\18\\Community\\VC\\Tools\\MSVC\\14.44.35207\\bin\\HostX64\\x64\\cl.exe"
VCVARS_USER_VERSION = "14.44"
```

- nvcc は cl.exe の場所から vcvars64.bat を呼び直すので、cl.exe を 14.44 にするだけでは足りない。`VCVARS_USER_VERSION` で
  その vcvars も 14.44 にする。Rust のリンクやほかの C/C++ は既定の 14.52 のまま
- 値を変えたら `cargo clean -p whisper-rs-sys` で作り直す (whisper-rs-sys は環境変数の変化では作り直さない)
- CUDA が 14.52 に対応したら、この 2 行を消して確かめる
- whisper.cpp の CPU の命令は `.cargo/config.toml` の `GGML_NATIVE = "OFF"` で AVX2 までに固定している (作った PC に合わせると、配った先の
  CPU にない命令で落ちる)。確かめ方: `target/release/build/whisper-rs-sys/*/out/build/CMakeCache.txt` の `GGML_NATIVE` が OFF、`GGML_AVX512` が OFF

### whisper.cpp のビルドの回避策

- CUDA カーネルの対象は `.cargo/config.toml` の `CMAKE_CUDA_ARCHITECTURES` (Turing・Ampere・Ada・Blackwell)
- Vulkan 版のビルドの回避策は `.cargo/whisper-toolchain.cmake` (入れ子のビルドのパスを短くする・シェーダーの二重読み込みの防止)。
  target のフォルダの名前は `target` のままにする (別の名前だと回避策が効かずパスが 260 文字を超える)
- 装置の選び方: NVIDIA の対応世代は CUDA → ほかの GPU は Vulkan (専用を先に。Intel の UHD / HD Graphics は CPU より遅いので自動では選ばない) → CPU。
  確かめ用に環境変数 `LEMONTEAVIDEO_TRANSCRIBE_GPU` (`cpu` / `cuda` / `vulkan` / `vulkan:N`)
- Vulkan のローダー (vulkan-1.dll) は GPU のドライバーのものを使う (同梱しない)。exe は遅延読み込みにしていて、ない PC でも起動して
  CPU で文字起こしする (確かめ用に `LEMONTEAVIDEO_TEST_NO_VULKAN`)
- 文字起こしのモデル (約 1.6GB) は初回の文字起こしのときに自動でダウンロードされる (`%LOCALAPPDATA%\lemonteavideo\models`、SHA-256 で検証)。
  事前に取得: `lemonteavideo-cli models --download`。開発のときは `deps/models/` に置いたものも使われる

## 試験

- 試験の素材は `testmedia/` (git に入れない)。`pwsh scripts/gen_testmedia.ps1` で作る
  - 既定は 8K。GPU の H.265 のエンコーダー (NVENC・AMF・QSV) があれば使い、なければ Kvazaar (CPU)
  - `-Small` で 1280x720 (CI や GPU のない PC 向け。8K を前提にした一部の試験は確かめ方が変わる)。`-Encoder` でエンコーダーを決められる
  - `test.ltvproj`・`compose_test.ltvproj` は作らない (動画編集で素材を読み込んで保存したもの)
- 素材や FFmpeg がないと、それを使う試験は飛ばされる。試験では `lemonteavideo_core::testsupport::testmedia(名前)` /
  `ffmpeg_exe()` で探すと、飛ばしたことが記録される:
  - `LTV_TEST_SKIP_LOG=<ファイル>`: 飛ばした試験を 1 行ずつ足す (CI が数える)
  - `LTV_TEST_REQUIRE=ffmpeg,testmedia` (`all` も可): その資源がないときは飛ばさずに失敗させる
  - その PC にあれば使うもの (GPL 版の FFmpeg の x265・NVENC・QSV・市販の VST3 など。CI にもない) がないときは
    `testsupport::skip_optional(説明)`。記録は `optional` として残し、`LTV_TEST_REQUIRE` でも失敗にしない
  - tests/ の試験はすべてこの形。src の中の単体試験には、まだ自前で `testmedia` のパスを組み立てているものがある (少しずつ移す)
- 不安定な試験: `gpu::tests::tile_encode_lossless_matches_readback`・`proxy::tests::cpu_decode_one_at_a_time` は、落ちたら単独で流し直す
- GUI の確かめは各 exe の `--autotest` (スクリーンショットを撮って終了する)
- README の画像 (`docs/images`) も同じ仕組みで撮る。編集を加えずに 1 枚だけ撮るのは `--autotest-still`。横 1700 に縮め、画面の下の行に出るプロジェクトのパスは消してから入れる。
  解像度の表記が 8K になるように、8K の素材を 8K のタイムラインに置いたプロジェクトで撮る:
  - `lemonteavideo.exe <プロジェクト> --autotest multicam.png --autotest-still --at 3 --zoom 65`
  - `lemonteavideo.exe <プロジェクト> --autotest color.png --autotest-still --at 6 --zoom 85 --layout-preset color --window 1900x1070` (色拡張がオンのタイムライン)
- GPU の合成の確かめ用の環境変数:
  - `LEMONTEAVIDEO_GPU_SPLIT=<数>`: 1 回に GPU へ出す仕事の量 (100 万画素の単位。0 で分けない)。変えても絵は同じになる
  - `LEMONTEAVIDEO_GPU_LOSE_AT=<n>` / `LEMONTEAVIDEO_GPU_FAIL_AT=<n>`: n フレーム目の前に GPU の装置を失わせる / 失敗させる (書き出し・プレビュー・ベンチマーク)
  - `LEMONTEAVIDEO_DEBUG_PIPES=1`: シェーダーを 1 つ作るたびに、かかった時間を標準エラー出力に書く。`LEMONTEAVIDEO_PIPE_SLOW=<n>`: CPU を n 倍使わせる (作るのが遅い PC の代わり)
  - `LEMONTEAVIDEO_DEBUG_PREVIEW=1`: プレビューの 1 枚ごとに、GPU と CPU のどちらで合成して何ミリ秒かかったか (シェーダー待ち・読み込み・命令作り・GPU) と、描いた数・シェーダーを切り替えた数を書く
  - `LEMONTEAVIDEO_FRAME_LOG=1`: 合成に渡した素材の絵ごとに、時刻と中身のハッシュを標準エラー出力に書く (絵が違うとき、読み込みと合成のどちらの問題かを調べる)
  - `LEMONTEAVIDEO_FRAME_REF=<ファイル>`: 正しい絵の一覧 (1 行に「素材 時刻 ハッシュ」)。上の記録で違う絵が出たら、その中身を一覧の隣の `odd` フォルダに書く
  - `LEMONTEAVIDEO_D3D12_READ=ffmpeg`: D3D12VA で読んだ絵を、自前の縮小 (`lemonteavideo-media/src/d3d12_read.rs`) でなく、1.0.0 と同じ FFmpeg の `scale_d3d12` で縮める (比べるとき)

### 協力者に頼む GPU の試験

- `scripts/radeon_test/make_package.ps1`: NVIDIA 以外の GPU の PC で、読み込み・合成・書き出しなどを一通り確かめるキット。
  結果の最後に「気になる所」をまとめる (失敗したもの・頼んだ大きさやフレームの数と違う動画・GPU と CPU の絵の違い・DirectX 12 で読んだ絵の違い)
- `scripts/radeon_test/make_package.ps1 -Shaders`: 小さなキット。シェーダーを 1 つずつ作る時間、合成の試験を 1 つずつ、新しいトランジションなどの再生だけを見る
- `scripts/radeon_test/make_fx_package.ps1`: DirectX 12 で読んだ絵がたまに帯の形に壊れる件 (RX 7900 XTX) を調べる小さなキット。
  同じ書き出しを読み方を変えながら交互に繰り返し、読んだ絵の中身を 1 枚ずつ比べて、違う絵を残す

### ASIO® の試験

<img src="../asio/logo/ASIO-compatible-logo-Steinberg-TM-BW.png" alt="ASIO Compatible" width="100">

ASIO is a registered trademark of Steinberg Media Technologies GmbH.

`asio/` のプログラムは、開発用のビルドにだけ、試験用の偽のドライバー (`asio/src/fake.cpp`) が入る。鳴らすはずのものをそのままファイルに書くので、機器もドライバーもなしで、1 サンプルずつ確かめられる
(`asio/tests/fake.rs`・`lemonteavideo-playback` の `tests/asio.rs`)。`cargo test --workspace` なら一緒に作られる。`-p lemonteavideo-playback` だけを試すときは、先に `cargo build -p lemonteavideo-for-asio`。
画面で試すときは、開発用のビルドのアプリに、環境変数 `LEMONTEAVIDEO_FAKE_ASIO` で偽のドライバーを渡す (例: `fake:outs=8;pref2=512`)。`LEMONTEAVIDEO_AUDIO_DEVICE` を決めた試験では、本物のドライバーを開かない。

### MIDI の試験

開発用のビルドには、偽の MIDI の機器が入る (`lemonteavideo_media::midi::{plug, send, unplug}`)。つなぐ・抜く・送るを、試験から決められる。画面は、音声編集の `--autotest` (弾いて録る・スライサーの映像) と、
動画編集の `--autotest-midi` (マルチカメラのあるプロジェクトを渡す。パッドで切り替えて、カットの入った所を出す) で撮る。`LEMONTEAVIDEO_AUDIO_DEVICE` を決めた試験では、つながっている本物の機器を開かない。
Linux と macOS では、OS の仕組みで仮の機器を作り、本物と同じ口を通して確かめる (`midi::tests::a_virtual_device_of_the_os`。Linux は ALSA のシーケンサー `/dev/snd/seq` が要り、なければ飛ばす)。

## 配布物を作る

```powershell
cargo build --release --workspace --exclude lemonteavideo-mcp
cargo build --release -p lemonteavideo-mcp
pwsh scripts/package.ps1                  # 動作テスト版: dist/LemonTeaVideoTool-<日付>-<コミット>-win64.7z
pwsh scripts/package.ps1 -Kind release    # リリース: dist/LemonTeaVideoTool-v<版>-win64.7z
```

- 入るもの: 5 つの exe と MCP サーバー (`lemonteavideo-mcp.exe`)・ASIO® のドライバーを動かすプログラム (`asio` フォルダにまとめる。GPLv3)・FFmpeg の DLL と ffmpeg.exe / ffprobe.exe・CUDA の DLL (環境変数 `CUDA_PATH` から)・VC++ の DLL・
  画面のフォント (`assets/fonts`)・音声編集の GM の音色 (`deps/gm` → `soundfonts`)・`licenses` (`scripts/make_licenses.py`)・「はじめにお読みください.txt」(`scripts/dist/readme_ja.txt`)
- 形式は 7z (`-Format zip` / `-Format both` で zip も作れる)。7z は LZMA2 の圧縮レベル 9 で、7-Zip か NanaZip の `7z.exe` が要る
- 一緒に `.sha256` を作る。`-SourceRepo <公開用のリポジトリ>` でソースの ZIP も作る
- `asio` フォルダ: `lemonteavideo-for-asio.exe`・GPLv3 の全文・ASIO SDK のライセンス・ロゴ・説明 (`scripts/dist/asio_ja.txt`)。GPLv3 の対応するソースは、`source.zip` にして一緒に入れる (これだけで組み立てられる)。
- `licenses` の中身: 本ソフトの Unlicense、exe に組み込まれた Rust のライブラリのライセンス全文 (cargo metadata から)、Rust の標準ライブラリ、
  FFmpeg の LGPL v3・GPL v3 の全文とソースの入手先・組み込まれたライブラリの一覧、CUDA・VC ランタイムの DLL についての説明。
  deps/ffmpeg が GPL / nonfree のビルドだと止まる
- FFmpeg の対応するソース: 配った FFmpeg の ZIP と、同じ版の FFmpeg のソースを、このプロジェクトの GitHub のリリースに添付して残す
  (今は `deps-ffmpeg-n9.1-20261210`。`scripts/fetch_ffmpeg.ps1` の固定の URL)。FFmpeg の版を上げるときは、新しいリリースに同じように添付して固定値を直す
  (このリリースは必ずプレリリースにする。そうしないと、アプリの更新の確認が見る「最新のリリース」になる)。
  ソースの入手先 (`licenses/FFmpeg/SOURCE.txt` のコミットと BtbN/FFmpeg-Builds のビルド手順) の一式も手元に保存しておく
- リリースの流れ (`.github/workflows/release.yml`): タグ `vX.Y.Z` (Cargo.toml の版と同じ) を push すると、CI が CUDA なしの版
  (`…-win64-nocuda.7z`) を作って下書きのリリースにする。説明文は CHANGELOG.md のその版の節から作る (`scripts/release_notes.ps1`)。
  そのタグのリリースを先に手で公開してあれば、下書きには戻さず、ファイルを足すだけにする。
  CUDA 入りの 7z は開発の PC で `package.ps1 -Kind release` で作って下書きに足し、中身を確かめてから公開する。アプリの更新の確認は GitHub の最新のリリース (下書き・プレリリースは除く) の `tag_name` を読む

## ベンチマークを作る

動画編集の機能の速さを 6 分で測るアプリ (`crates/lemonteavideo-bench`)。普通の配布物には入れず、素材ごと 1 つの 7z にして別に配る。

```powershell
cargo build --release -p lemonteavideo-bench
py -I -X utf8 scripts/benchmark/make_data.py <元の映像のフォルダ> --version 1 --start 40 --credit "..." --out target/bench_data_v1
pwsh scripts/benchmark/package.ps1 -Data target/bench_data_v1                                  # dist/LemonTeaVideoTool-Benchmark-v<版>-win64.7z
```

- 元の映像の条件は [BENCHMARK_FOOTAGE.md](BENCHMARK_FOOTAGE.md)。試すだけなら `testmedia` から `--length 15 --version 0 --provisional` で作れる (画面と結果に「仮の素材」と出る)
- 配るファイルに入れるクレジットの全文は `scripts/benchmark/credit_ja.txt` (画面と結果カードには `--credit` の短いもの)
- 計測の時計 (`run.rs` の `Window`) は計測している間だけ進む。素材を開く・エンコーダーを起動する間は止まるので、計測の合計はどの PC でも 360 秒
- テストの長さ・快適の目安・重みは `score.rs`、テストのタイムラインは `data.rs`。**配ったあとは変えない** (点数を比べられなくなる)。変えるときは版を分ける
- プロキシで読むテスト (マルチカメラ再生) は、アプリのプレビューと同じ幅 1280 までで合成する (`run.rs` の `proxy_view`)。
  元の解像度によらないので、画面と結果では解像度の代わりに「プロキシ」と出す
- 結果は同じ解像度・同じ素材の版・同じ版のベンチマークどうしで比べる
- 書き出しは動画編集の既定のプリセット (GPU は `master`。NVENC では P7・2 パス フルレス、AMF では high_quality、QSV では veryslow で、どれもいちばん上の画質の段階。CPU は `web` の AV1) で、できた動画は書かずに捨てる
- 7z は LZMA2 の圧縮レベル 9。動画だけ無圧縮。2 GB を超えると GitHub のリリースに添付できない (超えたら警告が出る)
- GitHub では、動画編集と同じ版のリリースに添付する (説明文の表にも載る)。別のリリースにするときは、プレリリースにする (アプリの更新の確認が「最新のリリース」と間違えないように)
- 計測の途中で GPU が止まったら (遅い GPU に重い解像度を選んだときなど)、止まった所を知らせて終わる (`stopped.rs`)。落ちたときの記録は、
  一時フォルダではなく動画編集と同じ `%LOCALAPPDATA%\lemonteavideo\crash` に残る。確かめ方: `LEMONTEAVIDEO_GPU_LOSE_AT=20` を付けて自己テスト (`--dialog` で知らせる窓も出す)
- 自己テスト: `lemonteavideo-benchmark.exe --autotest <フォルダ> --mode 4K --scale 0.1` (`--scale` は計測の長さの倍率、`--no-gpu` で CPU での合成)

## CI

`.github/workflows/` (書いていないものは Windows のランナー):

- `ci.yml`: core・sync の試験、ワークスペース全体の CPU のビルドと試験 (`--no-default-features --locked`。素材は `-Small`、飛ばした数を集計に出す)、
  clippy (警告だけ)、Vulkan 版のビルド (毎週と手動)、GPU の試験 (自前のランナー。用意してリポジトリの変数 `GPU_RUNNER` を `1` にすると動く。main への push と手動だけ。フォークからの PR では走らない)
- `unix.yml`: Linux (Ubuntu) と macOS での、CPU のビルドと試験・画面の写真 (各アプリの `--autotest`)。写真と試験の記録は、実行のページの Artifacts に 14 日残る
- `deny.yml`: cargo deny (`deny.toml`)。毎週と依存を変えたとき
- `release.yml`: 上の「リリースの流れ」
- FFmpeg の ZIP の URL・SHA-256 は `scripts/fetch_ffmpeg.ps1` の固定値 (別の ZIP を試すときだけ、リポジトリの変数 `FFMPEG_URL`・`FFMPEG_SHA256` で変える)。
  リポジトリが Private でも取れるように、ワークフローは `GITHUB_TOKEN` を渡す。手元で Private のリポジトリから取るときは、先に `$env:GH_TOKEN = gh auth token`
- Dependabot (`.github/dependabot.yml`): 月に 1 回。whisper-rs・ffmpeg-next と、eframe・egui・wgpu・windows は手で上げる (手直しした egui-wgpu を同じ版に写し直すため。`vendor/README.md`)
