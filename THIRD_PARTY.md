# 使っているほかの部品のライセンス

[LICENSE](LICENSE) (Unlicense) が効くのは、このプロジェクトのソースコード (`asio` フォルダを除く) だけです。ほかの部品は、それぞれのライセンスに従います。おもなもの:

- FFmpeg: LGPL 3.0 以降 (同梱しているビルド)。手を加えていない DLL と exe のまま同梱していて、差し替えられます。ソースの入手先: <https://ffmpeg.org/download.html>
- whisper.cpp / ggml: MIT
- egui / eframe: MIT か Apache-2.0 (`vendor/egui-wgpu` は一部を直した写し)
- ほかの Rust のクレート ([Cargo.lock](Cargo.lock)): それぞれのライセンス
- 画面のフォント Noto Sans CJK: SIL Open Font License 1.1
- 音声編集の GM の音色 MuseScore_General (Frank Wen、Michael Cowgill、S. Christian Collins ほか): MIT ([全文](assets/licenses/MuseScore_General/LICENSE.md))
- 録音の「ITA コーパスの収録」の文章 [ITA コーパス](https://github.com/mmorise/ita-corpus): Unlicense ([全文](assets/licenses/ITA_corpus/LICENCE.txt))
- プラグインのホストの定義の元にした CLAP・VST3 SDK・ARA API・OpenFX のヘッダー: [assets/licenses/plugin-interfaces](assets/licenses/plugin-interfaces)
- ASIO® SDK (Steinberg Media Technologies GmbH): GNU GPL v3 (「Steinberg ASIO License」と選べるうちの、GPL v3 の方)。使っているのは [asio](asio) フォルダの別のプログラムだけで、そのフォルダの全体が GPL v3 です
  ([全文](asio/LICENSE)・[SDK のファイル](asio/sdk/README.md)・[ロゴ](asio/logo/README.md))。
  <br><img src="asio/logo/ASIO-compatible-logo-Steinberg-TM-BW.png" alt="ASIO Compatible" width="100"> ASIO is a registered trademark of Steinberg Media Technologies GmbH.
- 配布物に入れている NVIDIA CUDA と Microsoft Visual C++ の DLL: それぞれの使用許諾契約

すべての一覧と全文は、配布物の `licenses` フォルダと、アプリの「ヘルプ > ライセンスと謝辞」にあります。

### 古い Windows 向けの版 (このブランチ。LemonTea Video Tool for Legacy)

上とは、次が違います。

- **FFmpeg は LGPL 2.1** で、ソースから組んだものです。**古い Windows 向けに、何か所か直しています**。元のソース・直した所・組み方は [legacy/ffmpeg/build.sh](legacy/ffmpeg/build.sh) に、全部あります。DLL は差し替えられます
- その DLL の中に、OpenH264 (BSD-2-Clause)・LAME (LGPL 2.0)・libopus・libvorbis・libogg (BSD-3-Clause)・libvpx (BSD-3-Clause)・libaom (BSD-2-Clause)・dav1d (BSD-2-Clause)・Kvazaar (BSD-3-Clause)・zlib (Zlib)・MinGW-w64 のランタイムが入っています
- This software is based in part on the work of the Independent JPEG Group.
- whisper.cpp / ggml・wgpu・MuseScore_General・NVIDIA CUDA・Microsoft Visual C++ の DLL・`asio` フォルダのプログラム・プラグインのホストは、入っていません

## English

The license in [LICENSE](LICENSE) applies only to the source code of this project, except the `asio` folder (GNU GPL v3). Third-party components keep their own licenses, for example:

- FFmpeg (the bundled build: LGPL 3.0 or later), bundled as unmodified DLLs and executables. Source: <https://ffmpeg.org/download.html>
- whisper.cpp / ggml (MIT), egui / eframe (MIT or Apache-2.0), and the Rust crates listed in Cargo.lock under their respective licenses
- MuseScore_General, the bundled SoundFont (MIT): [assets/licenses/MuseScore_General](assets/licenses/MuseScore_General/LICENSE.md)
- ITA corpus, the sentences used in the recorder (Unlicense): [assets/licenses/ITA_corpus](assets/licenses/ITA_corpus/LICENCE.txt)

- ASIO® SDK by Steinberg Media Technologies GmbH, used under the GNU GPL v3 only by the separate helper program in the [asio](asio) folder. That folder as a whole is licensed under the GNU GPL v3 ([asio/LICENSE](asio/LICENSE)).
  <br><img src="asio/logo/ASIO-compatible-logo-Steinberg-TM-BW.png" alt="ASIO Compatible" width="100"> ASIO is a registered trademark of Steinberg Media Technologies GmbH.

The edition for old versions of Windows (this branch) is different: its FFmpeg is **LGPL 2.1, built from modified source** (sources, changes and build steps: [legacy/ffmpeg/build.sh](legacy/ffmpeg/build.sh)), with OpenH264, LAME, libopus, libvorbis, libogg, libvpx, libaom, dav1d, Kvazaar, zlib and the MinGW-w64 runtime linked into its DLLs. This software is based in part on the work of the Independent JPEG Group.

See the `licenses` folder in the release packages, or "Help > Licenses and credits" in the application, for the full list.
