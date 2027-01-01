"""Legacy 版の一式に入れる licenses フォルダを作る (build.ps1 -Pack が呼ぶ。手で呼ぶことはない)。

    py -I scripts/legacy/licenses.py <出力先> <target> <FFmpeg のフォルダ>

作るもの:
- README.txt             … 一覧と説明
- LemonTeaVideoTool.txt  … 本ソフトのライセンス (Unlicense)
- Rust-crates.txt        … exe に組み込まれた Rust のライブラリのライセンス全文 (本体の scripts/make_licenses.py と同じ集め方)
- Rust-std.html          … Rust (rust9x) の標準ライブラリの著作権表示
- ITA_corpus.txt         … 録音の「ITA コーパスの収録」の文章
- NotoSansCJK-OFL.txt    … 画面のフォント
- FFmpeg/                … FFmpeg と、中に組み込んだライブラリのライセンス・ソースの場所・組み立て方

環境変数 RUSTC (rust9x の rustc.exe) は、build.ps1 が入れておく。
"""

import importlib.util
import os
import shutil
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent


def main():
    sys.stdout.reconfigure(encoding="utf-8")
    out, target, ffmpeg = Path(sys.argv[1]), sys.argv[2], Path(sys.argv[3])
    rust = Path(os.environ["RUSTC"]).parent
    os.environ["PATH"] = f"{rust}{os.pathsep}{os.environ['PATH']}"

    spec = importlib.util.spec_from_file_location("make_licenses", ROOT / "scripts" / "make_licenses.py")
    main_tool = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(main_tool)
    main_tool.ROOT, main_tool.TARGET = ROOT / "legacy", target
    # crates と legacy の中のもの (source がない) は、本ソフトのもの
    every = main_tool.cargo_packages
    main_tool.cargo_packages = lambda: [p for p in every() if p["source"]]

    if out.exists():
        shutil.rmtree(out)
    shutil.copytree(ffmpeg / "licenses", out / "FFmpeg")
    # LGPL の LAME は DLL の中に入っているので、元のソースも一緒に渡す (FFmpeg のソースは大きいので、場所を書く)
    shutil.copy(ROOT / "deps" / "legacy" / "download" / "lame.tar.gz", out / "FFmpeg" / "lame-3.100.tar.gz")
    shutil.copy(ROOT / "LICENSE", out / "LemonTeaVideoTool.txt")
    n, _, missing = main_tool.rust_crates(out)
    if missing:
        sys.exit("ライセンスの文が見つからないもの: " + ", ".join(missing))
    shutil.copy(rust.parent / "share" / "doc" / "rust" / "COPYRIGHT-library.html", out / "Rust-std.html")
    shutil.copy(ROOT / "assets" / "licenses" / "ITA_corpus" / "LICENCE.txt", out / "ITA_corpus.txt")
    shutil.copy(ROOT / "assets" / "fonts" / "NotoSansCJK-LICENSE.txt", out / "NotoSansCJK-OFL.txt")
    # 外部プラグイン (画面には出さない) の定義の、元のライセンス
    shutil.copytree(ROOT / "assets" / "licenses" / "plugin-interfaces", out / "plugin-interfaces")
    with open(out / "README.txt", "w", encoding="utf-8-sig", newline="\r\n") as w:
        w.write(f"""ライセンスについて

■ 本ソフト (LemonTea Video Tool for Legacy)
ソースコードは Unlicense (パブリックドメイン) です … LemonTeaVideoTool.txt
下の部品は本ソフトのものではなく、それぞれのライセンスに従います。

■ exe に組み込まれた部品
- Rust のライブラリ {n} 個 … Rust-crates.txt
- Rust (rust9x) の標準ライブラリ … Rust-std.html
- OpenFX・CLAP・VST3・ARA の定義 (外部プラグインの規格。この版の画面には出しません) … plugin-interfaces フォルダ
- ITA コーパスの文章 (録音の「ITA コーパスの収録」): Unlicense (パブリックドメイン) … ITA_corpus.txt

■ 同梱したファイル
- FFmpeg (ffmpeg.exe、ffprobe.exe、av*.dll、sw*.dll): LGPL v2.1 … FFmpeg フォルダ
  古い Windows 向けに、ソースを何か所か直して組んだものです。元のソースの場所・直した所・組み立て方は FFmpeg/BUILD.txt と FFmpeg/build.sh。
  DLL は、同じ名前の別のビルドに置き換えて使えます
- その中の LAME (MP3): LGPL v2.0 … FFmpeg/LAME.txt。直していない元のソースは FFmpeg/lame-3.100.tar.gz
- 本ソフトの作者が配布したものについては、FFmpeg と LAME のソースを、求めに応じて提供します (配布してから少なくとも 3 年間)
- This software is based in part on the work of the Independent JPEG Group.
- fonts/NotoSansCJK-Regular.ttc (画面のフォント): SIL Open Font License 1.1 … NotoSansCJK-OFL.txt

■ 特許について
ライセンスは著作権についてのものです。H.264 などの形式には特許があり、国や使い方によっては、別に許諾が要ることがあります。
""")
    print(f"ライセンスの文: Rust のライブラリ {n} 個と FFmpeg")


if __name__ == "__main__":
    main()
