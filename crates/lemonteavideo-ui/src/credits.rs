//! 使わせてもらっているコンポーネントの一覧と、謝辞。
//!
//! 起動時の選択画面と、動画編集の「ヘルプ > ライセンスと謝辞」に表示する。
//! 依存を増やしたら、ここにも追加すること。

use crate::theme::Pal;
use eframe::egui::{self, RichText};
use lemonteavideo_core::edition;

pub struct Component {
    pub name: &'static str,
    /// 何に使っているか
    pub role: &'static str,
    pub license: &'static str,
    pub url: &'static str,
}

/// 欠かせないもの（選択画面に大きく出す）
pub const ESSENTIAL: &[Component] = &[
    Component {
        name: "FFmpeg",
        role: nt!("動画・音声の読み込み (デコード)、書き出し (エンコード)、プロキシ作成、無劣化カット"),
        license: if edition::LEGACY { nt!("LGPL 2.1 (同梱版)") } else { nt!("LGPL 3.0 (同梱版)") },
        url: "https://ffmpeg.org/",
    },
    Component {
        name: "whisper.cpp / ggml",
        role: nt!("自動文字起こし (GPU で高速に)"),
        license: "MIT",
        url: "https://github.com/ggml-org/whisper.cpp",
    },
    Component {
        name: "egui / eframe",
        role: nt!("画面 (GUI) 全体"),
        license: "MIT / Apache-2.0",
        url: "https://github.com/emilk/egui",
    },
    Component {
        name: "Rust",
        role: nt!("プログラミング言語・ツール"),
        license: "MIT / Apache-2.0",
        url: "https://www.rust-lang.org/",
    },
];

/// 古い Windows 向けの版 (docs/LEGACY.md) にだけ入っているもの
const LEGACY_ONLY: &[Component] = &[
    Component { name: "rust9x", role: nt!("古い Windows 向けの Rust"), license: "MIT / Apache-2.0", url: "https://github.com/rust9x/rust" },
    Component { name: "OpenH264", role: nt!("H.264 の書き出し"), license: "BSD-2-Clause", url: "https://github.com/cisco/openh264" },
    Component { name: "Kvazaar", role: nt!("H.265 の書き出し"), license: "BSD-3-Clause", url: "https://github.com/ultravideo/kvazaar" },
    Component { name: "LAME", role: nt!("MP3 の書き出し"), license: "LGPL-2.0", url: "https://lame.sourceforge.io/" },
    Component { name: "libopus / libvorbis / libogg", role: nt!("Opus と Vorbis の書き出し"), license: "BSD-3-Clause", url: "https://xiph.org/" },
    Component { name: "libvpx", role: nt!("VP9 の書き出し"), license: "BSD-3-Clause", url: "https://github.com/webmproject/libvpx" },
    Component { name: "libaom", role: nt!("AV1 の書き出し"), license: "BSD-2-Clause", url: "https://aomedia.googlesource.com/aom" },
    Component { name: "dav1d", role: nt!("AV1 の読み込み"), license: "BSD-2-Clause", url: "https://code.videolan.org/videolan/dav1d" },
    Component { name: "zlib", role: nt!("PNG などの圧縮と展開"), license: "Zlib", url: "https://zlib.net/" },
    Component { name: "MinGW-w64", role: nt!("FFmpeg の中のスレッドと C の部品"), license: "MIT / BSD", url: "https://www.mingw-w64.org/" },
];

/// その版には入っていないもの (GPU・文字起こし・外部プラグインなどのため。音声編集の GM の音色は、Windows の gm.dls を使う)
const NOT_IN_LEGACY: &[&str] = &[
    "whisper.cpp / ggml", "OpenAI Whisper (large-v3-turbo モデル)", "Silero VAD", "whisper-rs", "wgpu", "winit", "pollster", "cpal", "windows", "alsa", "libc", "MuseScore_General (SoundFont)", "rfd", "ureq / sha2", "ron",
    "OpenFX (ヘッダーの定義)", "CLAP (ヘッダーの定義)", "VST3 SDK pluginterfaces (定義)", "ARA API (ヘッダーの定義)", "rustls / ring / webpki-roots", "SVT-AV1 ほか FFmpeg に組み込まれたライブラリ", "NVIDIA CUDA / NVENC / NVDEC",
    "Vulkan-Headers / Vulkan-Hpp (Khronos)", "Microsoft Visual C++ ランタイム", "ASIO® SDK (Steinberg)", "egui の既定のフォント (Ubuntu、Hack、Noto Emoji ほか)",
];

/// この版で使っているもの
fn used(list: &'static [Component]) -> impl Iterator<Item = &'static Component> {
    list.iter().filter(|c| !edition::LEGACY || !NOT_IN_LEGACY.contains(&c.name))
}

/// そのほか使わせてもらっているもの
pub const OTHERS: &[Component] = &[
    Component { name: nt!("OpenAI Whisper (large-v3-turbo モデル)"), role: nt!("文字起こしのモデル"), license: "MIT", url: "https://github.com/openai/whisper" },
    Component { name: "Silero VAD", role: nt!("文字起こしの音声区間の検出"), license: "MIT", url: "https://github.com/snakers4/silero-vad" },
    Component { name: "whisper-rs", role: nt!("whisper.cpp を Rust から使う"), license: "Unlicense", url: "https://github.com/tazz4843/whisper-rs" },
    Component { name: "ffmpeg-next", role: nt!("FFmpeg を Rust から使う"), license: "WTFPL", url: "https://github.com/zmwangx/rust-ffmpeg" },
    Component { name: "wgpu", role: nt!("画面の描画 (eframe 経由)、プレビューの GPU での合成"), license: "MIT / Apache-2.0", url: "https://wgpu.rs/" },
    Component { name: "winit", role: nt!("ウィンドウと、マウス・キーボード・ペンの入力 (eframe 経由)"), license: "Apache-2.0", url: "https://github.com/rust-windowing/winit" },
    Component { name: "pollster", role: nt!("GPU の準備・確認の完了を待つ"), license: "MIT / Apache-2.0", url: "https://github.com/zesterer/pollster" },
    Component { name: "cpal", role: nt!("音声の再生 (WASAPI 共有モード)"), license: "Apache-2.0", url: "https://github.com/RustAudio/cpal" },
    #[cfg(windows)]
    Component { name: "ASIO® SDK (Steinberg)", role: nt!("ASIO のドライバーでの出力 (asio フォルダの、別のプログラムだけで使う)"), license: "GPL 3.0", url: "https://github.com/audiosdk/asio" },
    Component { name: "rustfft", role: nt!("音声での自動同期 (相互相関)、手ブレ補正の動きの解析"), license: "MIT / Apache-2.0", url: "https://github.com/ejmahler/RustFFT" },
    Component { name: "windows-sys", role: nt!("CPU の構成 (コアの種類・キャッシュの共有範囲) の読み取り・ビデオフォルダの場所の読み取り・MIDI キーボードの入力"), license: "MIT / Apache-2.0", url: "https://github.com/microsoft/windows-rs" },
    Component { name: "windows", role: nt!("音声の WASAPI 排他モードでの再生・GPU のメモリ (VRAM) の空きの読み取り (DXGI)・デコードした映像を GPU の上で合成に渡す (DirectX 12 の共有テクスチャ)"), license: "MIT / Apache-2.0", url: "https://github.com/microsoft/windows-rs" },
    #[cfg(not(windows))]
    Component { name: "libc", role: nt!("OS の機能を使う (Windows のほか)"), license: "MIT / Apache-2.0", url: "https://github.com/rust-lang/libc" },
    #[cfg(target_os = "linux")]
    Component { name: "alsa", role: nt!("MIDI キーボードの入力 (Linux)"), license: "MIT / Apache-2.0", url: "https://github.com/diwic/alsa-rs" },
    Component { name: "ebur128", role: nt!("ラウドネスの測定 (EBU R128)"), license: "MIT", url: "https://github.com/sdroege/ebur128" },
    Component { name: "rayon", role: nt!("並列処理 (合成の高速化)"), license: "MIT / Apache-2.0", url: "https://github.com/rayon-rs/rayon" },
    Component { name: "Noto Sans CJK", role: nt!("画面のフォント (日本語・中国語・韓国語・英数字。同梱)"), license: "SIL OFL 1.1", url: "https://github.com/notofonts/noto-cjk" },
    Component { name: "MuseScore_General (SoundFont)", role: nt!("音声編集の GM の音色 (同梱)。Frank Wen、Michael Cowgill、S. Christian Collins ほか"), license: "MIT", url: "https://ftp.osuosl.org/pub/musescore/soundfont/MuseScore_General/" },
    Component { name: nt!("ITA コーパス"), role: nt!("録音の「ITA コーパスの収録」の文章 (同梱)"), license: nt!("Unlicense (パブリックドメイン)"), url: "https://github.com/mmorise/ita-corpus" },
    Component { name: "ab_glyph", role: nt!("文字 (テロップ・字幕) の描画"), license: "Apache-2.0", url: "https://github.com/alexheretic/ab-glyph" },
    Component { name: "HarfRust", role: nt!("タイ文字の形づくり (声調・母音の記号を正しい位置に付ける)"), license: "MIT", url: "https://github.com/harfbuzz/harfrust" },
    Component { name: "resvg", role: nt!("SVG の描画 (表示する大きさで描き直す)"), license: "Apache-2.0 / MIT", url: "https://github.com/linebender/resvg" },
    Component { name: "tiny-skia", role: nt!("楽譜を絵にする"), license: "BSD-3-Clause", url: "https://github.com/linebender/tiny-skia" },
    Component { name: "fontdb / ttf-parser", role: nt!("PC のフォントの一覧と名前 (日本語・英語) の読み取り"), license: nt!("MIT (fontdb) / MIT・Apache-2.0 (ttf-parser)"), url: "https://github.com/RazrFalcon/fontdb" },
    Component { name: "egui_dock", role: nt!("動画編集の画面のパネルの配置 (ドッキング)"), license: "MIT", url: "https://github.com/anhosh/egui_dock" },
    Component { name: "rfd", role: nt!("ファイルを開く・保存のダイアログ"), license: "MIT", url: "https://github.com/PolyMeilex/rfd" },
    Component { name: "serde / serde_json", role: nt!("プロジェクトファイルの読み書き"), license: "MIT / Apache-2.0", url: "https://serde.rs/" },
    Component { name: "roxmltree / flate2", role: nt!("音声編集のサンプラーの音色のファイル (XML・ZIP) の読み取り"), license: "MIT / Apache-2.0", url: "https://github.com/RazrFalcon/roxmltree" },
    Component { name: "crc32fast", role: nt!("ZIP の検査の値 (CRC-32) の計算"), license: "MIT / Apache-2.0", url: "https://github.com/srijs/rust-crc32fast" },
    Component { name: "anyhow / thiserror", role: nt!("エラーの扱い"), license: "MIT / Apache-2.0", url: "https://github.com/dtolnay/anyhow" },
    Component { name: "sys-locale / syn / proc-macro2", role: nt!("画面の言語 (OS の表示言語の読み取り、訳した文の組み立て)"), license: "MIT / Apache-2.0", url: "https://github.com/1Password/sys-locale" },
    Component { name: "clap", role: nt!("コマンドライン版の引数"), license: "MIT / Apache-2.0", url: "https://github.com/clap-rs/clap" },
    Component { name: "ureq / sha2", role: nt!("モデルのダウンロードと検証"), license: "MIT / Apache-2.0", url: "https://github.com/algesten/ureq" },
    Component { name: "png", role: nt!("画像の保存、アイコンの読み込み"), license: "MIT / Apache-2.0", url: "https://github.com/image-rs/image-png" },
    Component { name: "bytemuck", role: nt!("映像のフレームを画面へ速く渡す"), license: "Zlib / Apache-2.0 / MIT", url: "https://github.com/Lokathor/bytemuck" },
    Component { name: nt!("OpenFX (ヘッダーの定義)"), role: nt!("映像のエフェクトのプラグイン (OpenFX) のホスト"), license: "BSD-3-Clause", url: "https://github.com/AcademySoftwareFoundation/openfx" },
    Component { name: nt!("CLAP (ヘッダーの定義)"), role: nt!("音声のエフェクトのプラグイン (CLAP) のホスト"), license: "MIT", url: "https://github.com/free-audio/clap" },
    Component { name: nt!("VST3 SDK pluginterfaces (定義)"), role: nt!("音声のエフェクトのプラグイン (VST3) のホスト"), license: "MIT", url: "https://github.com/steinbergmedia/vst3_pluginterfaces" },
    Component { name: nt!("ARA API (ヘッダーの定義)"), role: nt!("クリップをまるごと編集するプラグイン (ARA2) のホスト"), license: "Apache-2.0", url: "https://github.com/Celemony/ARA_API" },
    Component { name: "ron", role: nt!("ウィンドウの位置・大きさの保存 (eframe 経由)"), license: "MIT / Apache-2.0", url: "https://github.com/ron-rs/ron" },
    Component { name: nt!("egui の既定のフォント (Ubuntu、Hack、Noto Emoji ほか)"), role: nt!("画面の英数字・記号・絵文字"), license: "Ubuntu Font Licence / SIL OFL 1.1 / MIT", url: "https://github.com/emilk/egui/tree/main/crates/epaint_default_fonts" },
    Component { name: "rustls / ring / webpki-roots", role: nt!("モデルのダウンロードの暗号化通信"), license: "Apache-2.0 / ISC / CDLA-Permissive-2.0", url: "https://github.com/rustls/rustls" },
    Component { name: "embed-resource", role: nt!("exe へのアイコンの埋め込み (ビルド時)"), license: "MIT", url: "https://github.com/nabijaczleweli/rust-embed-resource" },
    Component { name: nt!("SVT-AV1 ほか FFmpeg に組み込まれたライブラリ"), role: nt!("AV1 の CPU エンコードなど"), license: nt!("各ライブラリのライセンス"), url: "https://gitlab.com/AOMediaCodec/SVT-AV1" },
    Component { name: "CoreAudio (CoreAudioToolbox)", role: nt!("AAC の書き出し (CoreAudio AAC)。この PC に入っている場合だけ使う (同梱しない)"), license: nt!("提供元のライセンス (同梱しない)"), url: "https://developer.apple.com/documentation/audiotoolbox" },
    Component { name: "NVIDIA CUDA / NVENC / NVDEC", role: nt!("GPU でのデコード・エンコード・文字起こし"), license: nt!("NVIDIA の使用許諾契約 (CUDA の DLL。CUDA 入りの版だけに同梱)"), url: "https://docs.nvidia.com/cuda/eula/" },
    Component { name: "Vulkan-Headers / Vulkan-Hpp (Khronos)", role: nt!("NVIDIA 以外の GPU での文字起こし (Vulkan)。Vulkan のローダー (vulkan-1.dll) は GPU のドライバーのものを使う (同梱しない)"), license: "Apache-2.0 / MIT (Vulkan-Headers), Apache-2.0 (Vulkan-Hpp)", url: "https://github.com/KhronosGroup/Vulkan-Hpp" },
    Component { name: nt!("Microsoft Visual C++ ランタイム"), role: nt!("exe を動かすための DLL (同梱)"), license: nt!("Microsoft のライセンス条項"), url: "https://learn.microsoft.com/cpp/windows/latest-supported-vc-redist" },
];

/// 選択画面に出す短い謝辞（欠かせないものだけ）
pub fn thanks_short(ui: &mut egui::Ui) {
    ui.label(RichText::new(tr!("このソフトは、次のオープンソースのおかげで動いています。ありがとうございます。")).color(Pal::of(ui).gray(190)));
    ui.add_space(4.0);
    for c in used(ESSENTIAL) {
        ui.horizontal_wrapped(|ui| {
            ui.hyperlink_to(RichText::new(lemonteavideo_i18n::tr(c.name)).strong(), c.url);
            ui.label(RichText::new(lemonteavideo_i18n::tr(c.role)).small().color(Pal::of(ui).text_weak()));
        });
    }
}

/// すべてのコンポーネントの一覧（ライセンス付き）
pub fn full_list(ui: &mut egui::Ui) {
    let own = if edition::LEGACY { LEGACY_ONLY } else { &[] };
    for (title, list, own) in [(tr!("欠かせないもの"), ESSENTIAL, &[][..]), (tr!("そのほか"), OTHERS, own)] {
        ui.label(RichText::new(title).strong());
        egui::Grid::new(("credits", title)).num_columns(3).striped(true).spacing([12.0, 4.0]).show(ui, |ui| {
            for c in used(list).chain(own) {
                ui.hyperlink_to(lemonteavideo_i18n::tr(c.name), c.url);
                ui.label(RichText::new(lemonteavideo_i18n::tr(c.role)).small());
                ui.label(RichText::new(lemonteavideo_i18n::tr(c.license)).small().color(Pal::of(ui).text_weak()));
                ui.end_row();
            }
        });
        ui.add_space(8.0);
    }
    ui.label(
        RichText::new(tf!("{} 自体は Unlicense (パブリックドメイン) です。上のコンポーネントは、それぞれのライセンスに従います。ここに載せていないものも含め、ライセンスの全文は配布物の licenses フォルダにあります。", crate::APP_NAME))
            .small()
            .color(Pal::of(ui).gray(200)),
    );
    ui.label(
        RichText::new(if edition::LEGACY { tr!("FFmpeg は LGPL 2.1 版を DLL のまま同梱しています (差し替え可能)。使ったソースと組み立て方は licenses フォルダの FFmpeg/BUILD.txt にあります") } else { tr!("FFmpeg は LGPL 3.0 版を DLL のまま同梱しています (差し替え可能)。対応するソースコードの入手先は licenses/FFmpeg/SOURCE.txt にあります。別途インストールした FFmpeg (GPL 版など) を書き出しに使うこともできます (環境設定)。") })
            .small()
            .color(Pal::of(ui).text_weak()),
    );
    if !edition::LEGACY {
        asio(ui);
    }
}

/// ASIO のロゴと商標の文（使えるときだけ）
fn asio(ui: &mut egui::Ui) {
    if crate::asio::available() {
        ui.add_space(8.0);
        ui.label(RichText::new(tr!("ASIO のドライバーで鳴らすプログラム (asio フォルダ) は、GPL 3.0 です。ソースコードと全文は、そのフォルダにあります。")).small().color(Pal::of(ui).gray(200)));
        crate::asio::mark(ui);
    }
}

/// 「ライセンスと謝辞」のウィンドウ
pub fn window(ctx: &egui::Context, open: &mut bool) {
    egui::Window::new(tr!("ライセンスと謝辞")).open(open).default_width(820.0).resizable(true).show(ctx, |ui| {
        egui::ScrollArea::vertical().max_height(560.0).show(ui, |ui| {
            thanks_short(ui);
            ui.separator();
            full_list(ui);
        });
    });
}
