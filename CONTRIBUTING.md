# 貢献のしかた

LemonTea Video Tool への issue・PR を歓迎します。作り方・試験のしかたは [docs/DEVELOPMENT.md](docs/DEVELOPMENT.md) にあります。

## Windows 2000・XP 向けの版 (このブランチ)

`legacy-win2000-xp` は、Windows 2000 SP4・XP SP3・XP x64 でも動かすための、実験的なブランチです。作者の手元には実機がないので、手伝っていただけると助かります。

1. **はじめに読むもの**: [docs/LEGACY.md](docs/LEGACY.md) の「いまの状態」と「協力者への引き継ぎ」。全部を読む必要はありません
2. **実機のある方** (コードは書かなくてよい): 引き継ぎの **T1** から。`legacy-check.exe` を動かして、できた 2 つのテキストを issue に付けてください。次に T2〜T9。exe の一式は、[このブランチ](https://github.com/8KVRC/LemonTeaVideoTool/tree/legacy-win2000-xp) と一緒に GitHub で公開します (自分で組むには Windows 11 の PC が要ります)
3. **コードを書く方**: 「組み立て方」のとおり、Windows 11 の PC で `pwsh scripts/legacy/build.ps1` を動かすと、32 ビットの exe ができます。Windows 11 でもそのまま動くので、実機がなくても始められます
4. **選び方**: D (映像)・S (音)・W (OS の違い) の表から 1 つ選び、issue で「D1 をやります」のように知らせてください。迷ったら、手元で確かめられる **D1** (Direct3D 9 での描画) をすすめます
5. **PR の向き先は、`main` ではなく `legacy-win2000-xp`** です。本体にも役立つ直しは、そう書いてもらえれば、作者が `main` に移します

本体のソース (`crates`) は、なるべく変えません。この版だけのものは `legacy` フォルダに置き、どうしても要る所だけ `#[cfg(ltv_legacy)]` か `lemonteavideo_core::edition` の値で分けます。`crates` を変えたら、下の「ビルドと試験」の、本体の試験も流してください。

## 決まっている方針

| | 方針 |
|---|---|
| 正のリポジトリ | 今は作者の手元の開発用のリポジトリが正で、GitHub のリポジトリはそこから写したもの。受け入れた PR は手元に取り込んでから、次に写すときに GitHub に反映する (将来は GitHub を正にする予定) |
| コミットと main への反映 | 1 つの目的で 1 つのコミットにし、まとめずにそのまま反映する。反映の前に必ず、全体の試験 (CI では動かせない GPU の試験は作者の PC で) と、書いたときとは別の目でのレビューをする |
| 書式 | `rustfmt` は CI で強制しない。ファイル全体に `cargo fmt` をかけない (差分が読めなくなる)。変えた所だけ周りに合わせる |
| PR | AI が書いたコードも、人が書いたコードも受け付ける。どちらも下の「ライセンスへの同意」が要る |
| リリースのビルド | CUDA 入りの配布物は作者の PC で作る。CI は CPU のビルドと試験・包む作業を確かめる |

## ビルドと試験

```powershell
pwsh scripts/setup_dev.ps1                       # 足りないものを確かめる
pwsh scripts/fetch_ffmpeg.ps1                    # FFmpeg (deps/ffmpeg)
pwsh scripts/fetch_gm.ps1                        # 音声編集の GM の音色 (deps/gm。なくてもよい)
cargo build --workspace --no-default-features    # 最小のビルド (文字起こしは CPU。CUDA・Vulkan なし)
cargo test --workspace --no-default-features --exclude lemonteavideo-mcp
```

配布と同じビルド (CUDA・Vulkan の文字起こし付き) と試験の素材の作り方は [docs/DEVELOPMENT.md](docs/DEVELOPMENT.md)。
Linux と macOS での作り方と、移植で足りないものは [docs/PORTING.md](docs/PORTING.md)。
PR の前に、変えたクレートの試験を流してください。共通のクレート (core・media・render・playback・plugin・ui) を変えたら全体の試験を流してください。

## ライセンスへの同意

このソフトは [Unlicense](LICENSE) (パブリックドメイン) で配っています。PR を出すと、その変更を Unlicense で
パブリックドメインに捧げることに同意したことになります (PR のひな形のチェック欄で確かめます)。

- `asio` フォルダ (ASIO® のドライバーを動かす、別のプログラム) への変更だけは、[GNU GPL v3](asio/LICENSE) で出すことに同意したことになります。ほかのクレートから `asio` のコードを使わないでください。
  <br><img src="asio/logo/ASIO-compatible-logo-Steinberg-TM-BW.png" alt="ASIO Compatible" width="100"> ASIO is a registered trademark of Steinberg Media Technologies GmbH.
- 自分で書いたもの (または AI に書かせたもの) で、Unlicense で出してよいものだけを入れてください
- ほかのソフトのコードを写さないでください。ライブラリを足すときは、ライセンスが `deny.toml` の許可の一覧に入っているか確かめ、
  `crates/lemonteavideo-ui/src/credits.rs` (アプリの「ライセンスと謝辞」) にも足してください

## 書き方の決まり

- 文書・コードのコメント・コミットメッセージは日本語で書く
- 画面の表記:
  - 英語由来の記号 `( ) : + / ! ? %` は半角。英字の語のあとに空白を入れる
  - 解像度に「p」を付けない (720)。1080 以上は K (2K / 2.5K / 4K / 8K)。インターレースの素材だけは、走査線の数に「i」を付ける (480i・1080i)
  - 画面の用語は「タイムライン」(シーケンスではない)、「グループ」(ネストではない)、「キュー」。ファイル・編集コマンド・MCP・コマンドライン版など外に出る名前は timeline (timeline_id など)
  - ほかのサービス名・製品名を画面に出さない (「動画サイトへの投稿用」などと言い換える)。形式・コーデック・エンコーダーの名前と、書き出しの動画サイト向けと、変換の「動画サイトに投稿」の欄のサイトの名前 (YouTube・niconico・X) はよい
- プロジェクトファイル (`.ltvproj`) は 1.0.0 から、作曲プロジェクト (`.ltvsong`) は 1.1.0 から、この先の版でも読めるようにする。形式を変えるときは [docs/PROJECT_FORMAT.md](docs/PROJECT_FORMAT.md) の「互換性のルール」に従い、
  `crates/lemonteavideo-core/tests/compat_v1.rs` と、`lemonteavideo-song`・`lemonteavideo-sound` の `tests/compat.rs` の試験が通ることを確かめる
- 新しい依存を足したら `crates/lemonteavideo-ui/src/credits.rs` にも足す
- OS に頼る処理は、機能ごとに 1 つのファイルかモジュールにまとめる。設定の場所・フォルダを開く・今の日時・子のプロセスを止めるなどは、もうある共通の部品を使う
  ([docs/PORTING.md](docs/PORTING.md) の「決まっていること」と「もうある部品」)

## issue

- 不具合: 版 (起動時の選択画面か `lemonteavideo-cli --version`)、OS の版、GPU、再現の手順を書いてください
- 脆弱性は issue に書かず、[SECURITY.md](SECURITY.md) の方法で知らせてください
