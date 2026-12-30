# 使っているほかの部品のライセンス

[LICENSE](LICENSE) (Unlicense) が効くのは、このプロジェクトのソースコードだけです。ほかの部品は、それぞれのライセンスに従います。おもなもの:

- FFmpeg: LGPL 3.0 以降 (同梱しているビルド)。手を加えていない DLL と exe のまま同梱していて、差し替えられます。ソースの入手先: <https://ffmpeg.org/download.html>
- whisper.cpp / ggml: MIT
- egui / eframe: MIT か Apache-2.0 (`vendor/egui-wgpu` は一部を直した写し)
- ほかの Rust のクレート ([Cargo.lock](Cargo.lock)): それぞれのライセンス
- 画面のフォント Noto Sans CJK: SIL Open Font License 1.1
- 音声編集の GM の音色 MuseScore_General (Frank Wen、Michael Cowgill、S. Christian Collins ほか): MIT ([全文](assets/licenses/MuseScore_General/LICENSE.md))
- 録音の「ITA コーパスの収録」の文章 [ITA コーパス](https://github.com/mmorise/ita-corpus): Unlicense ([全文](assets/licenses/ITA_corpus/LICENCE.txt))
- プラグインのホストの定義の元にした CLAP・VST3 SDK・ARA API・OpenFX のヘッダー: [assets/licenses/plugin-interfaces](assets/licenses/plugin-interfaces)
- 配布物に入れている NVIDIA CUDA と Microsoft Visual C++ の DLL: それぞれの使用許諾契約

すべての一覧と全文は、配布物の `licenses` フォルダと、アプリの「ヘルプ > ライセンスと謝辞」にあります。

## English

The license in [LICENSE](LICENSE) applies only to the source code of this project. Third-party components keep their own licenses, for example:

- FFmpeg (the bundled build: LGPL 3.0 or later), bundled as unmodified DLLs and executables. Source: <https://ffmpeg.org/download.html>
- whisper.cpp / ggml (MIT), egui / eframe (MIT or Apache-2.0), and the Rust crates listed in Cargo.lock under their respective licenses
- MuseScore_General, the bundled SoundFont (MIT): [assets/licenses/MuseScore_General](assets/licenses/MuseScore_General/LICENSE.md)
- ITA corpus, the sentences used in the recorder (Unlicense): [assets/licenses/ITA_corpus](assets/licenses/ITA_corpus/LICENCE.txt)

See the `licenses` folder in the release packages, or "Help > Licenses and credits" in the application, for the full list.
