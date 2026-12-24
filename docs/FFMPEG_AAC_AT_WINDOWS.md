# Windows 版 FFmpeg で aac_at (Apple の AAC エンコーダー) を使う方法

この資料は、Windows 版の FFmpeg で Apple の AAC エンコーダー (`-c:a aac_at`) を使う方法をまとめたものです。ほかの人や AI に渡して参考にしてもらう前提で書いています。

- 調べた日: 2026-12-16
- 調べ方: 公開されている情報を読んだ。ビルドの手順は、各プロジェクトの README からの引用と要約。
- 確かめた範囲:
  - 「方法 C」(ffmpeg を作り直さずに DLL を直接呼ぶ) は、LemonTea Video Tool で実際に使っていて、動作を確かめた。
  - 方法 A と方法 B は、この資料を書いた時点では手元で作っていない。

---

## 1. 前提: なぜ標準の Windows 版にはないのか

- `aac_at` は、FFmpeg の `libavcodec/audiotoolboxenc.c` にあるエンコーダーです。macOS の AudioToolbox フレームワークを呼びます。
- FFmpeg の `configure` は、Apple のプラットフォームでしか `--enable-audiotoolbox` を有効にしません。そのため、配られている Windows 版のビルドには入っていません。
- ただし、Apple は Windows 向けにも同じ CoreAudio の符号化器を DLL として出しています。`CoreAudioToolbox.dll` とその仲間で、Windows 版 iTunes (と、以前の QuickTime) が入れます。
- そこで、この DLL を FFmpeg から呼べるようにすれば、Windows でも `aac_at` が使えます。そのための仕組みが「ラッパー」です。

### 必要な DLL (8 個)

iTunes を入れると、次のどちらかのフォルダに置かれます。

- `C:\Program Files\iTunes\`
- `C:\Program Files\Common Files\Apple\Apple Application Support\`

```
CoreAudioToolbox.dll  CoreFoundation.dll  ASL.dll  objc.dll
libdispatch.dll  libicuin.dll  libicuuc.dll  icudt62.dll
```

- **ビット数を合わせる:** 64 ビットの ffmpeg には 64 ビットの DLL、32 ビットの ffmpeg には 32 ビットの DLL が要ります。
- **iTunes の版:** Microsoft Store 版の iTunes では、うまく動かないという報告があります。Apple のサイトから入れる、デスクトップ版のインストーラーを使ってください。
- **「QTfiles」:** iTunes を入れずに DLL だけを集めたものを「QTfiles」と呼ぶことがあります。ffmpeg.exe の隣の `QTfiles64` フォルダ (32 ビットなら `QTfiles`) に置いて使います。ただし、これは Apple の DLL を再配布したものです。**入手と利用は自己責任で、ライセンスの点で問題がありえます** (7. を参照)。

---

## 2. 方法 A: ラッパーを使って FFmpeg を自分でビルドする (MSYS2)

元になるのは [dantmnf/AudioToolboxWrapper](https://github.com/dantmnf/AudioToolboxWrapper) です。README の手順をそのまま載せます。

```sh
# MSYS2 の MinGW シェルで (CMake と make を入れておく)
cd path/to/AudioToolboxWrapper
mkdir build
cd build
prefix="$PWD/install-prefix"
cmake -G "Unix Makefiles" -DCMAKE_INSTALL_PREFIX="$prefix" ..
make install
# ラッパーが使えるかを確かめる (落ちなければよい)
./testapp

mkdir ffmpeg
cd ffmpeg
export CFLAGS="-I${prefix}/include" LDFLAGS="-L${prefix}/lib"
path/to/ffmpeg/source/tree/configure --enable-audiotoolbox   # ほかの --enable-... もここに足す
make LD="${prefix}/bin/atw_ldwrapper"

# ffmpeg が aac_at を使えるかを確かめる
./ffmpeg -f lavfi -i sine=1000 -c aac_at -f mp4 -y NUL
```

### 仕組み

- `atw_ldwrapper` は、リンクのときの引数を書き換えます。FFmpeg のソースが `-framework AudioToolbox` などを求める所を、ラッパーのライブラリに差し替えます。そのため、FFmpeg のソースを書き換える必要がありません。
- `include/` には、AudioToolbox のヘッダーが入っています。[nu774/qaac](https://github.com/nu774/qaac) のヘッダーに少し手を加えたものです。
- ラッパーは、実行するときに `CoreAudioToolbox.dll` を `LoadLibrary` で読みます。

### DLL を探す場所 (フォークで違う)

- **dantmnf 版:**
  - README には探す場所の説明がありません。
  - 報告では `Program Files\Common Files\Apple\Apple Application Support` を見ます。
- **[maz-1 のフォーク](https://github.com/maz-1/AudioToolboxWrapper):** 次の順に探します。
  1. Windows の普通の DLL の探し方 (PATH など)
  2. 実行ファイルの隣の `QTfiles64` (32 ビットのビルドなら `QTfiles`)
  3. `Program Files\Common Files\Apple\Apple Application Support`
  4. `Program Files\iTunes` (最近の iTunes のインストーラーはここに入れる)

  同じビット数の iTunes を普通の場所に入れていれば、PATH に足す必要はありません。
- **cynagenautes のフォーク:** 報告では `Program Files\iTunes` を見ます。

→ **今の iTunes に合わせるなら、maz-1 のフォークを使うのが無難です。**

### ほかの注意

- ラッパーのコード (`bin`・`src`) のライセンスは WTFPL です。qaac 由来のヘッダーのライセンスは、README に書かれていません。
- [media-autobuild_suite](https://github.com/m-ab-s/media-autobuild_suite) (MSYS2 で FFmpeg を自動で作る仕組み) には、組み込まれていません ([issue #2834](https://github.com/m-ab-s/media-autobuild_suite/issues/2834))。
  - 利用者が作ったパッチはありますが、まだ取り込まれていません。
  - パッチは `media-suite_compile.sh` を書き換えて、ラッパー用の CFLAGS・LDFLAGS・LD を渡します。
  - `--enable-audiotoolbox` だけでは失敗した、という報告があります。

---

## 3. 方法 B: Docker でビルドしてくれるフォークを使う

[BtbN/FFmpeg-Builds](https://github.com/BtbN/FFmpeg-Builds) に AudioToolbox を足したフォークがあります。どれも Linux の Docker から Windows 向けに作ります (クロスコンパイル)。

- [chrdev/FFmpeg-Builds-AT](https://github.com/chrdev/FFmpeg-Builds-AT): win64 と win32 を作れます。
- [MartinEesmaa/FFmpeg-Builds](https://github.com/MartinEesmaa/FFmpeg-Builds): win64・win32・winarm64 を作れます。「Apple AAC AudioToolbox encoder support (Windows only, requires iTunes or 8 dll files)」と書かれています。

```sh
# 要るもの: bash と docker
./makeimage.sh win64 gpl      # 3 つ目の引数は gpl / lgpl / nonfree。aac_at はどれでも入る
./build.sh win64 gpl
# artifacts/ にできる
```

- **DLL の置き方:** 1. の 8 個を `ffmpeg.exe` の隣の `QTfiles64\` に置きます。または、デスクトップ版の iTunes を入れます。
- **出来上がったバイナリ:** 公開している人もいます (例: [HyperRamzey/ffmpeg-releases](https://github.com/HyperRamzey/ffmpeg-releases))。ただし、作者自身が「NON-REDISTRIBUTABLE binaries - personal use only」(再配布できない、個人で使うためのもの) と書いています。

---

## 4. 使い方 (ビルドできたあと)

```sh
ffmpeg -h encoder=aac_at                          # 使えるオプションを見る (ビルドによって違うので、まずこれ)

ffmpeg -i in.mov -c:a aac_at -b:a 320k out.m4a    # ビットレートで指定
ffmpeg -i in.mov -c:a aac_at -q:a 4 out.m4a       # 品質で指定 (VBR)。0 が最高、14 が最小
ffmpeg -i in.mov -c:a aac_at -profile:a 4 -b:a 64k out.m4a   # HE-AAC (aac_he)
```

### 品質の目安

`-q:a` の値と、ステレオでのビットレートの目安です ([Hydrogenaudio の Apple AAC の表](https://wiki.hydrogenaudio.org/index.php?title=Apple_AAC) より)。

| `-q:a` | 0 | 2 | 4 | 5 | 6 | 7 | 9 |
|---|---|---|---|---|---|---|---|
| kbps の目安 | 320 | 256 | 192 | 160 | 144 | 128 | 96 |

- **品質の値の換算:** FFmpeg の 0〜14 は、Apple の 0〜127 の品質に `q = 127 - q * 9` で直されます。これは macOS 版の説明で、Windows のラッパーでも同じかは確かめていません。
- **HE-AAC:** 品質で指定する VBR (TVBR) は使えません。`-profile:a 4` には `-b:a` を付けてください。
- **プロファイル:** FFmpeg が Apple の符号化器で使えるのは LC・LD・ELD・HE・HEv2 です。

### モードと符号化の品質

FFmpeg のソース (`audiotoolboxenc.c`) には、次の 2 つのオプションがあります。

- `-aac_at_mode`: `auto` / `cbr` / `abr` / `cvbr` / `vbr`
- `-aac_at_quality`: 0〜2 (符号化の手間)

ラッパーで作ったビルドで使えるかは、`ffmpeg -h encoder=aac_at` で確かめてください。

---

## 5. 方法 C: FFmpeg を作り直さない (DLL を直接呼んで、FFmpeg ではまとめるだけ)

FFmpeg を自分でビルドしたくない場合や、FFmpeg を配布物に入れる場合は、符号化だけを FFmpeg の外で行います。LemonTea Video Tool はこの方法です (`crates/lemonteavideo-media/src/coreaudio_aac.rs`)。

1. FFmpeg で音声を PCM に取り出す。例: 32-bit float の一時ファイル。
2. `CoreAudioToolbox.dll` を `LoadLibraryExW` で読み、`AudioConverterNew`・`AudioConverterSetProperty`・`AudioConverterFillComplexBuffer` などを呼んで、AAC の ADTS ストリームを作る。
   - DLL の場所: レジストリ `HKLM\SOFTWARE\Apple Inc.\Apple Application Support` の `InstallDir` を読む。
   - 構造体 (`AudioStreamBasicDescription` など) は、公開されている CoreAudio の API の形をそのまま写す。
   - ビットレート・モード (CBR / ABR / 制約付き VBR / VBR)・品質は、`kAudioCodecPropertyBitRateControlMode` などのプロパティで渡す。
3. FFmpeg で映像と `-c:a copy` で多重化する。このとき、次の 2 つに注意すると、元の音とずれず、長さもサンプル単位で合います。
   - **先頭の遅延 (priming):** 2112 サンプルあります (DLL から取れる値を優先)。多重化のときに `-itsoffset -2112/サンプリングレート` を付けると、先頭がずれません。
   - **末尾の余り:** 最後のパケットの埋め草で、最大 1023 サンプルあります。MP4 / MOV では `-movie_timescale <サンプリングレート>` で多重化し、音声トラックの `elst` の長さを元のサンプル数に書き換えます。

**結果** (LemonTea Video Tool での確認):
- 10 秒の書き出しで 480000 サンプル、10.000000 秒ちょうどになった。
- PCM と比べて、ずれは 0 サンプル、相関は 1.0。

**もっと簡単な代わり:** [qaac](https://github.com/nu774/qaac) に PCM をパイプで渡して m4a / ADTS を作り、FFmpeg でまとめる方法もあります。

```sh
ffmpeg -i in.mov -f wav - | qaac --tvbr 91 - -o out.m4a
```

**利点:**
- FFmpeg のビルドに手を入れないので、FFmpeg のライセンスの区分 (GPL / LGPL) に影響しません。
- Apple の DLL も同梱せず、利用者の PC にあるときだけ使えます。

---

## 6. どれを選ぶか

| 目的 | おすすめ |
|---|---|
| 自分の PC で `ffmpeg -c:a aac_at` を使いたい | 方法 B (Docker でビルド)。MSYS2 に慣れていれば方法 A |
| 作ったソフトに FFmpeg を同梱して配る | 方法 C (DLL を直接呼ぶ。DLL は同梱しない) |
| 手軽に試したい | qaac にパイプで渡す |

---

## 7. ライセンスと配布の注意 (法律の助言ではありません)

- **Apple の DLL:** iTunes の一部で、Apple の使用許諾契約に従います。**再配布してよいという文書は見つかりませんでした。**
  - DLL を同梱したり、QTfiles を配ったりするのは避けてください。
  - 利用者が自分で iTunes を入れる形にするのが安全です。
- **FFmpeg とのリンク:** GPL のビルドを、配布してよいか分からない独自の DLL とリンク (読み込み) して配布すると、GPL と衝突するおそれがあります。
  - macOS では AudioToolbox が OS の一部なので、GPL の「システムライブラリの例外」に当たります。Windows の iTunes の DLL は OS の一部ではありません。
  - そのため、aac_at 入りのビルドを公開している人の多くは、「個人で使うためのもの」「再配布しない」としています。
- **自分で使うだけ**のビルドなら、ここまでの話は問題になりにくいです。**配る場合**は、方法 C のように FFmpeg と DLL を分けて、DLL は同梱しない形がおすすめです。

---

## 参考にしたもの

- [dantmnf/AudioToolboxWrapper](https://github.com/dantmnf/AudioToolboxWrapper)
- [maz-1/AudioToolboxWrapper](https://github.com/maz-1/AudioToolboxWrapper) (DLL を探す順番)
- [chrdev/FFmpeg-Builds-AT](https://github.com/chrdev/FFmpeg-Builds-AT)
- [MartinEesmaa/FFmpeg-Builds](https://github.com/MartinEesmaa/FFmpeg-Builds)
- [HyperRamzey/ffmpeg-releases](https://github.com/HyperRamzey/ffmpeg-releases)
- [Hydrogenaudio Knowledgebase: Apple AAC](https://wiki.hydrogenaudio.org/index.php?title=Apple_AAC)
- [media-autobuild_suite issue #2834](https://github.com/m-ab-s/media-autobuild_suite/issues/2834)
- [nu774/qaac](https://github.com/nu774/qaac)
- LemonTea Video Tool: `crates/lemonteavideo-media/src/coreaudio_aac.rs`
