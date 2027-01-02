# 公開前の点検 (2026-12-22)

公開 (1.0.0) のあとでは変えにくくなるもの («公開前に変えておけば良かった» になりうるもの) を一通り調べた記録です。
方針: **公開したリリース版 (公開した 1.0.0 = 正式な 1.0.0 と、それ以降に公開したすべての版) で保存したプロジェクトファイルは、この先のすべての版で読み込めるものとする**
(ユーザーの決定。2026-12-22、2026-12-23 に 1.0.0 だけでなく公開したすべての版に広げた)。

- 「直した」は、この点検で直してコミットしたもの
- 「勧め」は、公開の前に決めておくとよいもの (判断が要る・ほかの作業と重なるので、ここでは変えていない)
- 優先度: **高** = 公開の前に決める、中 = 公開の前が望ましい、低 = あとからでも直せる

## 1. プロジェクトファイル (`.ltvproj`)

もともと良い形になっていた: `format`・`schema_version` (今は 1)・段階的な変換 (`io::MIGRATIONS`)・知らない項目と知らない値の退避と書き戻し
(`unknown.rs`)・時間は秒の有理数の文字列・値と種類は名前 (文字) で持つ・ID は文字・解像度に上限なし (u32。16K・32K も入る)。

直した:

- **開ける一番古い版 `min_app_version` を足した** (84e85a6)。今までは「保存した版 (`app_version`) がこのアプリより新しければ開かない」だけで、
  1.0.0 のアプリは 1.0.1 で保存したファイルを (形式が同じでも) 永久に開けなくなるところだった。1.0.0 の読み込みの決まりは公開後に変えられないので、
  今のうちに「ファイルが自分で、開ける一番古い版を書く」形にした。保存するときは今の版を書くので、今の動き (新しい版のファイルは開かない) は同じ。
  あとの版は、古い版でも意味を変えずに開けるファイルには古い版を書ける
- `docs/PROJECT_FORMAT.md` の「開発中は自由に変える」を外し、1.0.0 から守る規則に、既定値を変えない・番号で持つ選択肢は後ろに足すだけ・
  名前と単位を変えない、を足した
- **1.0.0 の互換の試験** `crates/lemonteavideo-core/tests/compat_v1.rs` と凍結したファイル `tests/fixtures/v1.0.0/` (0324d51)。
  動画編集で保存したプロジェクト 6 つと、全部のエフェクト・キーフレームの名前・合成モード・トランジション・タイムライン設定の組み合わせ
  (16K・59.94) を入れたもの。開ける・知らない値も知らない項目もない・保存し直しても項目と値が残る・開いた中身 (省略した既定値も) が同じ・
  エフェクトの値の名前と選択肢と既定値・キーフレームの名前・文字の値の一覧が同じ意味で読める、を確かめる。
  控えを書き換えて、既定値の変更・中身の変更・読まなくなった項目で落ちることを確かめた
- 古い試験のファイル (`v1_compose`・`v1_transcript`) の開発の PC のパスを `D:\rec\` に (公開するソースに入るため)

勧め:

- **高** 凍結したファイルは公開の直前にもう一度作る (ほかの作業で形式が変わっているかもしれないため。手順は下の「公開の手順」)。
  公開したあとは書き換えない
- 中 選択肢を番号で持つ値 (`effects::KEYS` の choice。例: `shape` の 0 = 楕円・1 = 四角) は、後ろに足すことしかできない。
  名前で持つ形に変えるなら公開の前 (今なら変換なしで変えられる)。試験 (`catalog.json`) が並びの変更を止める
- 中 `written_by` は情報用で読み込みに使わない。`app_version` と `min_app_version` の 2 つで足りる (このままでよい)
- 低 ID のタイムラインの頭の文字は `s` (sequence の名残)。外に出るのは ID の文字だけで意味はないので、このままでよい

## 2. LTV プラグインの API (C ABI 1.8)

直した (c96f2e1):

- 1.4・1.5 で足した項目 (`color_flags`・曲の一覧) があるかを、構造体の**全体の大きさ**と比べていた。1.8 で後ろに項目を足すと、
  今のプラグインの `color_flags` などを「ない」と見なすところだった。その項目の終わりまであるかで比べるようにした (`ltv_host` と同じ形)
- SDK のヘッダー (`sdk/ltv_plugin.h`) の表記が API 1.6 のままだった (定義は 1.7)。`app_version` の例を 1.0.0 に
- OpenFX のホストの版 (`kOfxPropVersion`) が 0.1.0 のまま固定だった。アプリの版を渡す。CLAP のホストの url が空だったので入手先を

勧め:

- 決めた (2026-12-22): `struct_size` のない 6 つの構造体 (`ltv_value`・`ltv_values`・`ltv_image`・`ltv_audio_device`・`ltv_audio_format`・
  `ltv_import_item`) は足さず、形を変えない。項目を足すときは minor を上げて新しい構造体と新しい関数にする (決まりは `docs/LTV_PLUGIN_API.md` の
  「入り口と版」)。版は両方向に渡っている (`ltv_host`・`ltv_plugin_list` の `api_minor`) ので、それで使い分ける。今のプラグインは作り直し不要
- 直した (2026-12-22): ホストが `ltv_plugin_list`・`ltv_plugin_desc`・`ltv_param_desc` の `struct_size` を確かめる (1.0 の形に足りなければ読まない)。
  値の記述の配列は 1 つ目の `struct_size` の間隔で読む (あとの版で項目を足しても古いホストで読める)。試験 `tests/ltv_struct_size.rs`
- 中 `ltv_video_frame_info` の `sequence_width`・`sequence_height` (ほかは `timeline_name`)。C の名前を変えても配置は同じなので ABI は変わらないが、
  プラグインのソースは直しが要る。変えるなら公開の前 (ヘッダーに古い名前の別名を残す)
- 低 プラグインの ID の形 (`ltv:<id>`・`ofx:<id>`・`clap:<id>`・`vst3:<cid>`) と拡張子 `.ltvplugin` はこのままでよい

## 3. プラグインの設定・キャッシュ (`%APPDATA%\lemonteavideo\plugins.json`・`%LOCALAPPDATA%\lemonteavideo\plugin_cache.json`)

直した (c96f2e1):

- **plugins.json が読めない (壊れた・別の版の値) と、既定の設定に戻って「信頼の移行」をやり直し、調べたことのあるプラグインを聞かずに全部信頼していた**。
  読めないときは写しを `plugins.json.broken` に残し、信頼の移行は済んだことにする
- 知らない値を飛ばして読む (2026-12-24): 新しい版で種類 (`Kind`)・形式 (`Format`) を足しても、古い版で設定が既定に戻らない。plugins.json は
  読めない値だけを飛ばし、保存するときもその値を消さずに残す。キャッシュは、読めないファイルの分だけを調べ直す
  (種類を足したら `scan.rs` の `VERSION` を上げる)

## 4. 環境設定 (`%APPDATA%\lemonteavideo\settings.json`)

直した (0161615):

- 動画編集の `Prefs` は、どれか 1 項目でも型が違う・知らない列挙の値 (古い版に戻したとき・新しい版の値) だと全体を既定に戻し、
  次の保存で利用者の設定を上書きしていた。読めない項目だけを既定にするようにした (`Prefs::from_text`)。`ffmpeg_exe` の書き込みも同じコミットで直した

勧め:
- 低 版の項目はない。知らない項目は残る (`others`) ので、版の項目がなくても足すことはできる。足すなら今
- 低 窓の位置 (`window-*.ron`) は eframe の形で、eframe を上げると読めなくなることがある (位置が戻るだけ)。`layout.json` も同じ

## 5. MCP サーバー

直した (d11b461):

- **配布物に `lemonteavideo-mcp.exe` が入っていなかった** (画面と README は配布物の exe を使うよう案内していた)。package.ps1・release.yml で入れる。
  README の登録の例を開発の PC のパスから「展開したフォルダ」に
- 読むだけのツール 11 個に、読むだけの印 (`annotations.readOnlyHint`) を付けた (2026-12-24)。AI のアプリが、確認なしで動かしてよいかを決めるのに使う

決めた (2026-12-24): ツールの名前 (`edit`・`about`・`undo` など頭に何も付かない) と引数の名前は今のままにする。公開後は消したり変えたりできない (足すのはよい)。
コマンドライン版と名前が違うもの: `frame_rate` / `--fps`、`use_proxy` / `--proxy`、`language` / `--lang`、`stream_index` / `--stream`、
`create_multicam_project.files` / `add_media.paths`

勧め:

- 中 ツールに版がない。サーバーの版 (`serverInfo.version`) はアプリの版。大きく変えるときは新しい名前のツールを足し、古いものを残す決まりにする
- 低 動画編集との間の約束 (`%LOCALAPPDATA%\lemonteavideo\gui\<pid>.json` と 1 行の JSON) に版がない。同じ版の exe どうしで使うものなので、このままでよい
- 低 ツールの説明に古いプロキシの名前 (`_Proxy.mkv` 以外) が残っている所がある

## 6. コマンドライン版

決めた (2026-12-24): 引数の名前は今のままにする。公開後は消したり変えたりできない (別名で足すのはよい)。`--audio` が `multicam` と `proxy` で別の意味、
`export --from/--duration` は秒の数で `transcribe --from/--to` は時刻の文字、など

勧め:

- 中 `probe` の出力は中の `MediaInfo` の JSON そのもの。スクリプトが読むと形を変えにくくなる。「形は変わることがある」と書くか、形を決める
- 低 そのほかの出力は人が読む日本語の文。`apply`・`subtitles --format json` の JSON は今のままでよい

## 7. 名前・パス・Windows の識別

- exe の名前 (`lemonteavideo`・`-cli`・`-fast`・`-convert`・`-mcp`)、`%APPDATA%\lemonteavideo`・`%LOCALAPPDATA%\lemonteavideo` の下の名前、
  プロキシの `Proxies\<名前>_Proxy.mkv` (`<名前>_fx<番号>_Proxy.mkv`・`<名前>.<拡張子>_Proxy.mkv` も)、自動保存の `Auto Save\`、協力者に渡すときの `Proxies`・`Plugins` は、公開後は変えにくい。今の名前でよい
- 低 自動保存の未保存のプロジェクトは `ドキュメント\LemonTea Video Tool\Auto Save\` (表示名がパスに入る)。表示名を変える見込みがなければこのままでよい
- 中 AppUserModelID を設定していない・`.ltvproj` の関連付けもない (どちらもインストーラーがないため)。あとで足すと、タスクバーにピン留めした
  ものとの対応が変わることがある。足すなら公開の前に ID (例 `LemonKaju.LemonTeaVideoTool`) を決める
- 低 以前の内部名 (`lemonkajuvideo`・`mcedit`) からの設定の移行と、波形のキャッシュの頭の印 `MCPEAK02` が残っている。公開版の利用者には要らないので、
  外すなら公開の前 (外さなくても害はない)
- 低 確かめ用の環境変数 (`LEMONTEAVIDEO_HW_FAIL_AT`・`LEMONTEAVIDEO_GPU_LOSE_AT`・`LEMONTEAVIDEO_CRASH_TEST` など約 45 個) が配布のビルドでも効く。
  設定しなければ何もしない

## 8. 更新の確認

- `https://api.github.com/repos/8KVRC/LemonTeaVideoTool/releases/latest` の `tag_name` (頭の v を外す) と `html_url` を読む。
  リポジトリの場所・タグの形 `vX.Y.Z` は公開後は変えられない (変えると 1.0.0 は新しい版を見つけられない)
- 版の比べ方は `-rc1` などを無視する (1.0.1-rc1 = 1.0.1)。`releases/latest` は下書きとプレリリースを返さないので、
  release.yml は `-` の付いたタグをプレリリースにした。**`-` の付いた版をプレリリースにせずに公開しない**
- 低 GitHub の API に届かない (会社のネットワークなど) ときは何も出さない。このままでよい

## 9. ライセンス・文書

- LICENSE は Unlicense。配布物の `licenses` は `scripts/make_licenses.py` で作る (package.ps1 が呼ぶ)。`deny.toml` に今の依存のライセンスの一覧
- 直した: README の「LemonKaju が手で書いたコードはありません」を、人の PR も受け付ける書き方に (96ef0d1)。この文は、本人のことで事実なので、2027-01-02 に戻した (点検で消さない)。公開用のリポジトリに入らない
  CLAUDE.md・STATUS.md を AGENTS.md・EFFECTS_PLAN.md・COLOR_GRADING.md から指さないように。HIGH_RES_16K_32K.md から、素材のあった場所を外した
- 済み (2026-12-22): FFmpeg の LGPL のソースの控え。BtbN の元の ZIP (autobuild-2026-12-10-15-30。中身は deps/ffmpeg と 225 ファイルすべて同じ) と、
  同じ版の FFmpeg のソース (コミット 0cad0744d7) を、GitHub のリリース `deps-ffmpeg-n9.1-20261210` に添付し、`scripts/fetch_ffmpeg.ps1` の
  `$PinnedUrl`・`$PinnedSha256` を埋めた。リポジトリが Private のあいだは認証が要るので、環境変数 `GITHUB_TOKEN` / `GH_TOKEN` があれば
  それで取るようにした (2026-12-23。CI は自動で渡す)。更新の確認 (`releases/latest`) がこれをアプリの版と取り違えないよう、このリリースはプレリリースにした
- 済み (2026-12-30、1.1.0): 音声編集の GM の音色 (`deps/gm/MuseScore_General.sf3`、MIT) も、FFmpeg と同じように GitHub のリリース (プレリリース `deps-gm-musescore-general-0.2`) に添付して、
  `scripts/fetch_gm.ps1` の `$Urls` の先頭に足した (元の場所は、新しい版に替わると SHA-256 が合わなくなる)
- 済み (2026-12-23): GUI の 5 言語 (日・簡中・繁中・韓・英)。訳は AI が作ったもので、それぞれの言語を母語とする人の確認はまだ
- 済み (2027-01-01): GUI のタイ語 (`docs/THAI.md`)。これも AI の訳で、母語の人の確認はまだ
- 直した (2026-12-24): LICENSE を Unlicense の全文だけにした (GitHub が種類を判別できる)。ほかの部品の説明は THIRD_PARTY.md に移し、FFmpeg のライセンスを
  同梱のビルドに合わせた (LGPL 2.1 以降 → 3.0 以降)

## 10. ビルド・CI

- `rust-toolchain.toml` は stable のまま (版の数字で固定すると、この PC でも数百 MB のダウンロードになるので見送り)。
  **中** 固定するなら `channel = "1.100.1"` にする (CI とそろう)
- CUDA のホストのコンパイラーの指定は `%USERPROFILE%\.cargo\config.toml` に移した (docs/DEVELOPMENT.md)
- `ci.yml` と `deny.yml` は GitHub の上で動き、通っている (2026-12-23)。`release.yml` は GitHub の上ではまだ動かしていない
- GitHub の設定で要るもの: 非公開の脆弱性の報告と main の保護 (どちらも Public にしてから)・
  GPU の試験の自前のランナー (ラベル self-hosted, windows, gpu。用意したら変数 `GPU_RUNNER` を `1` に)

## 公開の手順 (この点検から)

1. ほかの作業が終わったら、凍結したファイルを作り直す:
   ```powershell
   # 元のプロジェクトを作業用のフォルダに写し、色拡張・HDR などの版を作る (testmedia には書かない)
   $src = "$env:TEMP\ltv_freeze_src"; New-Item -ItemType Directory -Force $src | Out-Null
   Copy-Item testmedia\compose_test.ltvproj, testmedia\test.ltvproj $src
   py -I scripts\radeon_test\make_variants.py $src
   $env:LTV_FREEZE_V1_SRC = $src; $env:LTV_FREEZE_V1_FORCE = '1'
   cargo test -p lemonteavideo-core --test compat_v1 freeze -- --include-ignored
   ```
   1.0.0 を公開したあとは `v1.0.0/` を作り直さない。**1.0.1 以降を公開するときは**、版 (`Cargo.toml` の version) を上げてから、
   `LTV_FREEZE_V1_FORCE` を付けずに同じ手順を行い、その版のフォルダ (`tests/fixtures/v<版>/`) を足す。
   1.1.0 からは、作曲プロジェクト (`.ltvsong`) と、内蔵のエフェクト・音色の値も一緒に凍結する (あるファイルは上書きしない):
   ```powershell
   cargo test -p lemonteavideo-song --test compat freeze -- --ignored
   cargo test -p lemonteavideo-sound --test compat freeze -- --ignored
   ```
   互換の試験 (`compat_v1`・`compat`) は、あるすべての版のフォルダを確かめる。足した項目を見本に入れ忘れると、`every_struct_can_be_frozen`・`songs_can_be_frozen` が知らせる
2. 作者とコミュニティのリンクを決める。exe に入るので、配布物を作る前に直す: `crates/lemonteavideo-core/src/about.rs` の `AUTHOR_LINKS`・
   README.md・AGENTS.md・`scripts/dist/readme_ja.txt` の 4 か所 (同じかは core の試験 `docs_list_the_same_links` が確かめる)
3. 版を決めて `Cargo.toml` の `[workspace.package] version` と CHANGELOG.md (日付も) を書き、公開用のリポジトリに写す
   (写すときに除くもの: .claude・CLAUDE.md・docs/STATUS.md・docs/INTEGRATION_AUDIT.md・docs/LICENSE_AUDIT.md と、README.md の「進捗と判断待ち事項」の行 (STATUS.md を指す)。新しく足した .github・CONTRIBUTING.md などは入れる)
4. タグ `vX.Y.Z` を push → CI が CUDA なしの 7z を作り、CHANGELOG.md から説明文を付けた下書きのリリースにする
5. 開発の PC で、同じコミットから `scripts/package.ps1 -Kind release` (CUDA 入りの 7z) と `scripts/benchmark/package.ps1` (ベンチマークの 7z) を作り、
   下書きに足す。説明文の表と添付したファイルが合っているかを確かめる
6. リポジトリを Public にし、下書きを公開する。アプリの更新の確認が「最新の版です」と出るかを確かめる

## 確かめていないこと

- GitHub の上でのリリースのワークフロー (`release.yml`) の実行と、その中で Vulkan SDK を入れる手順 (LunarG のインストーラーの引数)。
  Actions の画面から手動で動かすと、リリースを作らずに配布物まで試せる
- MCP サーバーの release の exe を入れた配布物の、まっさらな PC での起動
