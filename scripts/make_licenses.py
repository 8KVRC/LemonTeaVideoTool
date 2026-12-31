"""配布物に入れる licenses フォルダを作る。

    py scripts/make_licenses.py [出力先のフォルダ]   (既定: dist/licenses)

作るもの:
- README.txt                  … 一覧と説明 (日本語)
- LemonTeaVideoTool.txt        … 本ソフトのライセンス (Unlicense)
- Rust-crates.txt              … exe に組み込まれた Rust のライブラリのライセンス全文 (cargo metadata から集める)
- Rust-std.html                … Rust の標準ライブラリの著作権表示 (ツールチェーンに入っているもの)
- FFmpeg/                      … LGPL v3・GPL v3 の全文、ソースの入手先、組み込まれたライブラリの一覧
- NVIDIA-CUDA.txt / Microsoft-VC-runtime.txt … 同梱する再頒布可能なファイルについて
- plugin-interfaces/            … プラグインのホストの定義の元にしたもの (CLAP・VST3 SDK・OpenFX のヘッダー)
- MuseScore_General.md          … 音声編集の GM の音色
- ITA_corpus.txt               … 録音の「ITA コーパスの収録」の文章

必要なもの: cargo (PATH に)、deps/ffmpeg (FFmpeg の共有ビルド)、~/.cargo/registry に依存のソース (ビルド済みならある)
"""

import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
from collections import OrderedDict
from pathlib import Path

# 同梱する FFmpeg のビルドの ZIP とソースを添付した GitHub のリリース (scripts/fetch_ffmpeg.ps1 の固定値と同じ版。版を上げたら直す)
FFMPEG_COPY_URL = "https://github.com/8KVRC/LemonTeaVideoTool/releases/tag/deps-ffmpeg-n9.1-20261210"

ROOT = Path(__file__).resolve().parent.parent
TARGET = "x86_64-pc-windows-msvc"

# ライセンスのファイル名 (パッケージの一番上の階層)
LICENSE_RE = re.compile(r"^(licen[cs]e|copying|copyright|notice|unlicense|authors)([-_.].*)?$", re.I)

# パッケージの中の、一番上以外にあるライセンス (組み込まれた C / C++ のソース・フォントなど)
EXTRA_FILES = {
    "whisper-rs-sys": ["whisper.cpp/LICENSE"],
    # BoringSSL 由来以外の、別の著作権表示のあるコード (fiat-crypto は x86_64 の asm がビルドに入る)
    "ring": [
        "third_party/fiat/LICENSE",
        "src/polyfill/once_cell/LICENSE-APACHE",
        "src/polyfill/once_cell/LICENSE-MIT",
    ],
    "epaint_default_fonts": [
        "fonts/OFL.txt",
        "fonts/UFL.txt",
        "fonts/Hack-Regular.txt",
        "fonts/emoji-icon-font-mit-license.txt",
        "fonts/egui-icons.txt",
    ],
}


MIT_BODY = """Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
"""

# ソースの中の注にだけ書かれた著作権表示 (別のファイルがないもの)。(見出し, 全文)
EXTRA_TEXTS = {
    # ggml-cpu/ops.cpp と ggml-cuda/rope.cu の YaRN の計算 (どちらもビルドに入る):
    # "YaRN algorithm based on LlamaYaRNScaledRotaryEmbedding.py from https://github.com/jquesnelle/yarn
    #  MIT licensed. Copyright (c) 2023 Jeffrey Quesnelle and Bowen Peng."
    "whisper-rs-sys": [(
        "whisper.cpp/ggml の YaRN (ggml-cpu/ops.cpp, ggml-cuda/rope.cu。https://github.com/jquesnelle/yarn)",
        "MIT License\n\nCopyright (c) 2023 Jeffrey Quesnelle and Bowen Peng\n\n" + MIT_BODY,
    )],
}


def cargo_packages():
    """exe に入る (dev 以外の) 依存のパッケージ"""
    out = subprocess.run(
        ["cargo", "metadata", "--format-version", "1", "--filter-platform", TARGET, "--locked"],
        cwd=ROOT, capture_output=True, check=True,
    ).stdout
    m = json.loads(out)
    pk = {p["id"]: p for p in m["packages"]}
    nodes = {n["id"]: n for n in m["resolve"]["nodes"]}
    ws = set(m["workspace_members"])
    seen, st = set(), list(ws)
    while st:
        i = st.pop()
        if i in seen:
            continue
        seen.add(i)
        for d in nodes[i]["deps"]:
            if any(k["kind"] != "dev" for k in d["dep_kinds"]):
                st.append(d["pkg"])
    return sorted((pk[i] for i in seen - ws), key=lambda p: (p["name"].lower(), p["version"]))


def read_text(p: Path) -> str:
    b = p.read_bytes()
    for enc in ("utf-8", "cp1252", "latin-1"):
        try:
            return b.decode(enc).replace("\r\n", "\n").strip("\n﻿") + "\n"
        except UnicodeDecodeError:
            pass
    return ""


# Rust のツールチェーンにない標準の全文
FALLBACK_TEXTS = {
    "BSL-1.0": """Boost Software License - Version 1.0 - August 17th, 2003

Permission is hereby granted, free of charge, to any person or organization
obtaining a copy of the software and accompanying documentation covered by
this license (the "Software") to use, reproduce, display, distribute,
execute, and transmit the Software, and to prepare derivative works of the
Software, and to permit third-parties to whom the Software is furnished to
do so, all subject to the following:

The copyright notices in the Software and this entire statement, including
the above license grant, this restriction and the following disclaimer,
must be included in all copies of the Software, in whole or in part, and
all derivative works of the Software, unless such copies or derivative
works are solely in the form of machine-executable object code generated by
a source language processor.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE, TITLE AND NON-INFRINGEMENT. IN NO EVENT
SHALL THE COPYRIGHT HOLDERS OR ANYONE DISTRIBUTING THE SOFTWARE BE LIABLE
FOR ANY DAMAGES OR OTHER LIABILITY, WHETHER IN CONTRACT, TORT OR OTHERWISE,
ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER
DEALINGS IN THE SOFTWARE.
""",
    "WTFPL": """            DO WHAT THE FUCK YOU WANT TO PUBLIC LICENSE
                    Version 2, December 2004

 Copyright (C) 2004 Sam Hocevar <sam@hocevar.net>

 Everyone is permitted to copy and distribute verbatim or modified
 copies of this license document, and changing it is allowed as long
 as the name is changed.

            DO WHAT THE FUCK YOU WANT TO PUBLIC LICENSE
   TERMS AND CONDITIONS FOR COPYING, DISTRIBUTION AND MODIFICATION

  0. You just DO WHAT THE FUCK YOU WANT TO.
""",
}


def std_text(spdx: str) -> str | None:
    """ライセンスのファイルを含まないパッケージ用: Rust のツールチェーンにある標準の全文"""
    if spdx in FALLBACK_TEXTS:
        return FALLBACK_TEXTS[spdx]
    sysroot = subprocess.run(["rustc", "--print", "sysroot"], capture_output=True, text=True, check=True).stdout.strip()
    p = Path(sysroot) / "share" / "doc" / "rust" / "licenses" / f"{spdx}.txt"
    return read_text(p) if p.exists() else None


def rust_crates(out: Path):
    pkgs = cargo_packages()
    texts: "OrderedDict[str, tuple[str, list[str]]]" = OrderedDict()  # ハッシュ → (全文, 使うパッケージ)
    missing = []
    for p in pkgs:
        d = Path(p["manifest_path"]).parent
        files = [f for f in sorted(d.iterdir()) if f.is_file() and LICENSE_RE.match(f.name)]
        files += [d / x for x in EXTRA_FILES.get(p["name"], []) if (d / x).exists()]
        if p.get("license_file"):
            lf = d / p["license_file"]
            if lf.exists() and lf not in files:
                files.append(lf)
        found = []
        for f in files:
            t = read_text(f)
            if t.strip():
                found.append((f.relative_to(d).as_posix(), t))
        found += EXTRA_TEXTS.get(p["name"], [])
        if not found:
            # ファイルがなければ、SPDX の式に出てくるライセンスの標準の全文を使う
            for spdx in re.findall(r"[A-Za-z0-9.\-]+", p.get("license") or ""):
                if spdx in ("OR", "AND", "WITH"):
                    continue
                t = std_text(spdx)
                if t:
                    found.append((f"{spdx} (標準の全文)", t))
        if not found:
            missing.append(f"{p['name']} {p['version']}")
        label = f"{p['name']} {p['version']}"
        for name, t in found:
            h = hashlib.sha256(t.encode()).hexdigest()
            if h not in texts:
                texts[h] = (t, [])
            texts[h][1].append(f"{label} — {name}")

    with open(out / "Rust-crates.txt", "w", encoding="utf-8", newline="\r\n") as w:
        w.write("LemonTea Video Tool の exe に組み込まれた Rust のライブラリ (crate) のライセンス\n")
        w.write("Licenses of the Rust libraries (crates) compiled into the LemonTea Video Tool executables\n\n")
        w.write(f"ライブラリの数: {len(pkgs)}\n\n")
        w.write("=" * 78 + "\n一覧 (名前 バージョン: ライセンス)\n" + "=" * 78 + "\n")
        for p in pkgs:
            url = p.get("repository") or p.get("homepage") or ""
            w.write(f"{p['name']} {p['version']}: {p.get('license') or '(ファイル)'}  {url}\n")
        w.write("\n")
        for t, users in texts.values():
            w.write("=" * 78 + "\n")
            for u in users:
                w.write(f"{u}\n")
            w.write("-" * 78 + "\n")
            w.write(t)
            w.write("\n")
    return len(pkgs), len(texts), missing


# FFmpeg の configure の --enable-* → (名前, 主なライセンス, URL)。各ライブラリの正確な条件はそれぞれのプロジェクトで確認する
FFMPEG_LIBS = {
    "iconv": ("libiconv", "LGPL-2.1-or-later", "https://www.gnu.org/software/libiconv/"),
    "zlib": ("zlib", "Zlib", "https://zlib.net/"),
    "libxml2": ("libxml2", "MIT", "https://gitlab.gnome.org/GNOME/libxml2"),
    "libvmaf": ("libvmaf", "BSD-2-Clause-Patent", "https://github.com/Netflix/vmaf"),
    "fontconfig": ("Fontconfig", "MIT 系 (HPND)", "https://www.freedesktop.org/wiki/Software/fontconfig/"),
    "libharfbuzz": ("HarfBuzz", "MIT", "https://github.com/harfbuzz/harfbuzz"),
    "libfreetype": ("FreeType", "FTL (FreeType License)", "https://freetype.org/"),
    "libfribidi": ("GNU FriBidi", "LGPL-2.1-or-later", "https://github.com/fribidi/fribidi"),
    "lcms2": ("Little CMS", "MIT", "https://www.littlecms.com/"),
    "vulkan": ("Vulkan のヘッダー・ローダー", "Apache-2.0 / MIT", "https://github.com/KhronosGroup/Vulkan-Loader"),
    "libdav1d": ("dav1d", "BSD-2-Clause", "https://code.videolan.org/videolan/dav1d"),
    "libvorbis": ("libvorbis / libogg", "BSD-3-Clause", "https://xiph.org/vorbis/"),
    "librav1e": ("rav1e", "BSD-2-Clause (+ AOM Patent License 1.0)", "https://github.com/xiph/rav1e"),
    "librsvg": ("librsvg", "LGPL-2.1-or-later", "https://gitlab.gnome.org/GNOME/librsvg"),
    "gmp": ("GNU MP", "LGPL-3.0-or-later / GPL-2.0-or-later", "https://gmplib.org/"),
    "lzma": ("XZ Utils (liblzma)", "0BSD", "https://tukaani.org/xz/"),
    "liblcevc-dec": ("LCEVC Decoder SDK", "BSD-3-Clause-Clear", "https://github.com/v-novaltd/LCEVCdec"),
    "opencl": ("OpenCL ICD Loader", "Apache-2.0", "https://github.com/KhronosGroup/OpenCL-ICD-Loader"),
    "amf": ("AMD AMF のヘッダー", "MIT", "https://github.com/GPUOpen-LibrariesAndSDKs/AMF"),
    "libaom": ("libaom", "BSD-2-Clause (+ AOM Patent License 1.0)", "https://aomedia.googlesource.com/aom/"),
    "chromaprint": ("Chromaprint", "MIT / LGPL-2.1-or-later", "https://github.com/acoustid/chromaprint"),
    "ffnvcodec": ("nv-codec-headers", "MIT", "https://github.com/FFmpeg/nv-codec-headers"),
    "libgme": ("Game_Music_Emu", "LGPL-2.1-or-later", "https://github.com/libgme/game-music-emu"),
    "libkvazaar": ("Kvazaar", "BSD-3-Clause", "https://github.com/ultravideo/kvazaar"),
    "libaribb24": ("aribb24", "LGPL-3.0-or-later", "https://github.com/nkoriyama/aribb24"),
    "libaribcaption": ("libaribcaption", "MIT", "https://github.com/xqq/libaribcaption"),
    "libass": ("libass", "ISC", "https://github.com/libass/libass"),
    "libbluray": ("libbluray", "LGPL-2.1-or-later", "https://code.videolan.org/videolan/libbluray"),
    "libcurl": ("curl", "curl (MIT 系)", "https://curl.se/"),
    "libjxl": ("libjxl", "BSD-3-Clause", "https://github.com/libjxl/libjxl"),
    "libmp3lame": ("LAME", "LGPL-2.0-or-later", "https://lame.sourceforge.io/"),
    "libopus": ("Opus", "BSD-3-Clause", "https://opus-codec.org/"),
    "libplacebo": ("libplacebo", "LGPL-2.1-or-later", "https://code.videolan.org/videolan/libplacebo"),
    "librist": ("librist", "BSD-2-Clause", "https://code.videolan.org/rist/librist"),
    "libssh": ("libssh", "LGPL-2.1", "https://www.libssh.org/"),
    "libtheora": ("libtheora", "BSD-3-Clause", "https://www.theora.org/"),
    "libvpx": ("libvpx", "BSD-3-Clause", "https://chromium.googlesource.com/webm/libvpx"),
    "libwebp": ("libwebp", "BSD-3-Clause", "https://chromium.googlesource.com/webm/libwebp"),
    "libzmq": ("ZeroMQ", "MPL-2.0", "https://zeromq.org/"),
    "lv2": ("LV2 / lilv", "ISC", "https://lv2plug.in/"),
    "libvpl": ("oneVPL dispatcher", "MIT", "https://github.com/intel/libvpl"),
    "openal": ("OpenAL Soft", "LGPL-2.0-or-later", "https://openal-soft.org/"),
    "liboapv": ("OpenAPV", "BSD-3-Clause", "https://github.com/AcademySoftwareFoundation/openapv"),
    "libopencore-amrnb": ("opencore-amr", "Apache-2.0", "https://sourceforge.net/projects/opencore-amr/"),
    "libopencore-amrwb": ("opencore-amr", "Apache-2.0", "https://sourceforge.net/projects/opencore-amr/"),
    "libopenh264": ("OpenH264 (ソースからのビルド)", "BSD-2-Clause", "https://github.com/cisco/openh264"),
    "libopenjpeg": ("OpenJPEG", "BSD-2-Clause", "https://www.openjpeg.org/"),
    "libopenmpt": ("libopenmpt", "BSD-3-Clause", "https://lib.openmpt.org/"),
    "sdl2": ("SDL2 (ffplay 用)", "Zlib", "https://www.libsdl.org/"),
    "libsnappy": ("Snappy", "BSD-3-Clause", "https://github.com/google/snappy"),
    "libsoxr": ("SoX Resampler", "LGPL-2.1-or-later", "https://sourceforge.net/projects/soxr/"),
    "libsrt": ("SRT", "MPL-2.0", "https://github.com/Haivision/srt"),
    "libsvtav1": ("SVT-AV1", "BSD-3-Clause-Clear (+ AOM Patent License 1.0)", "https://gitlab.com/AOMediaCodec/SVT-AV1"),
    "libtwolame": ("TwoLAME", "LGPL-2.1-or-later", "https://www.twolame.org/"),
    "libuavs3d": ("uavs3d", "BSD-3-Clause", "https://github.com/uavs3/uavs3d"),
    "vaapi": ("libva", "MIT", "https://github.com/intel/libva"),
    "vapoursynth": ("VapourSynth (実行時に読み込む)", "LGPL-2.1-or-later", "https://www.vapoursynth.com/"),
    "libvvenc": ("VVenC", "BSD-3-Clause-Clear", "https://github.com/fraunhoferhhi/vvenc"),
    "libzimg": ("zimg", "WTFPL", "https://github.com/sekrit-twc/zimg"),
}


def ffmpeg(out: Path):
    d = out / "FFmpeg"
    d.mkdir(parents=True, exist_ok=True)
    shutil.copy(ROOT / "assets" / "licenses" / "LGPL-3.0.txt", d / "LGPL-3.0.txt")
    shutil.copy(ROOT / "assets" / "licenses" / "GPL-3.0.txt", d / "GPL-3.0.txt")
    exe = ROOT / "deps" / "ffmpeg" / "bin" / "ffmpeg.exe"
    v = subprocess.run([str(exe), "-hide_banner", "-version"], capture_output=True, text=True, check=True).stdout
    first = v.splitlines()[0]
    config = next((l for l in v.splitlines() if l.startswith("configuration:")), "")
    version = first.split()[2] if len(first.split()) > 2 else "?"
    commit = (re.search(r"-g([0-9a-f]{7,})", version) or [None, "?"])[1]
    tag = version.split("-")[0]
    lib_versions = "\n".join(l for l in v.splitlines() if l.startswith("lib"))
    if "--enable-gpl" in config or "--enable-nonfree" in config:
        sys.exit("deps/ffmpeg が GPL / nonfree のビルドです。LGPL のビルドにしてください")
    if "--enable-version3" not in config:
        sys.exit("deps/ffmpeg が LGPL v2.1 のビルドです。このスクリプトは LGPL v3 のビルドを前提にしています")

    with open(d / "SOURCE.txt", "w", encoding="utf-8", newline="\r\n") as w:
        w.write(f"""同梱の FFmpeg (ffmpeg.exe、ffprobe.exe、av*.dll、sw*.dll) について

■ ライセンス
GNU Lesser General Public License version 3 (LGPL-3.0.txt)。
LGPL v3 は GPL v3 の条項を引用しているので、GPL v3 の全文 (GPL-3.0.txt) も同梱しています。
本ソフトの exe は FFmpeg の DLL を動的にリンクしています。DLL は同じ名前・同じ API の別のビルドに置き換えて使えます。
FFmpeg は本ソフトの作者のものではなく、FFmpeg の開発者が著作権を持っています (https://ffmpeg.org/)。

■ このビルド
{first}
{lib_versions}
{config}

■ 対応するソース
- FFmpeg 本体: https://git.ffmpeg.org/ffmpeg.git のコミット {commit} ({tag} の後)
  (同じもの: https://github.com/FFmpeg/FFmpeg/commit/{commit})
- ビルドの手順と、組み込まれたライブラリのソースの取得方法: https://github.com/BtbN/FFmpeg-Builds
  (win64 の LGPL 共有ビルド「ffmpeg-{tag}-latest-win64-lgpl-shared」。ビルド日 {version.rsplit('-', 1)[-1]})
- 控え (同梱したビルドの ZIP と、FFmpeg 本体のソース): {FFMPEG_COPY_URL}
本ソフトの作者は、上のソース一式を求めに応じて提供します (本ソフトを配布してから少なくとも 3 年間)。

■ 組み込まれたライブラリ
THIRD-PARTY.txt を見てください。
""")

    enabled = re.findall(r"--enable-([a-z0-9\-]+)", config)
    with open(d / "THIRD-PARTY.txt", "w", encoding="utf-8", newline="\r\n") as w:
        w.write("同梱の FFmpeg (av*.dll など) に組み込まれたライブラリ\n")
        w.write("(configure の --enable-* から。ライセンスは主なもので、正確な条件と著作権表示は各プロジェクトのソースにあります)\n\n")
        seen = set()
        for e in enabled:
            if e in FFMPEG_LIBS and FFMPEG_LIBS[e][0] not in seen:
                n, lic, url = FFMPEG_LIBS[e]
                seen.add(n)
                w.write(f"- {n}: {lic}  {url}\n")
        unknown = [e for e in enabled if e not in FFMPEG_LIBS and e not in (
            "version3", "shared", "pthreads", "cuda-llvm", "schannel")]
        if unknown:
            w.write("\n一覧にない --enable-* (手で確かめる): " + ", ".join(unknown) + "\n")
    return version, [e for e in enabled if e not in FFMPEG_LIBS and e not in ("version3", "shared", "pthreads", "cuda-llvm", "schannel")]


def main():
    sys.stdout.reconfigure(encoding="utf-8")
    # --no-cuda: CUDA の DLL を入れない版 (NVIDIA-CUDA.txt と一覧の行を出さない)
    cuda = "--no-cuda" not in sys.argv[1:]
    args = [a for a in sys.argv[1:] if a != "--no-cuda"]
    out = Path(args[0]) if args else ROOT / "dist" / "licenses"
    if out.exists():
        shutil.rmtree(out)
    out.mkdir(parents=True)
    shutil.copy(ROOT / "LICENSE", out / "LemonTeaVideoTool.txt")
    n, nt, missing = rust_crates(out)
    sysroot = subprocess.run(["rustc", "--print", "sysroot"], capture_output=True, text=True, check=True).stdout.strip()
    shutil.copy(Path(sysroot) / "share" / "doc" / "rust" / "COPYRIGHT-library.html", out / "Rust-std.html")
    fv, unknown = ffmpeg(out)
    # プラグインのホスト (CLAP・VST3・OpenFX) の定義の元のライセンス
    shutil.copytree(ROOT / "assets" / "licenses" / "plugin-interfaces", out / "plugin-interfaces", dirs_exist_ok=True)
    # 同梱の GUI のフォント (Noto Sans CJK、SIL OFL 1.1)
    shutil.copy(ROOT / "assets" / "fonts" / "NotoSansCJK-LICENSE.txt", out / "NotoSansCJK-OFL.txt")
    # 音声編集の GM の音色 (MIT。著作権と許諾の表示を必ず添える)
    shutil.copy(ROOT / "assets" / "licenses" / "MuseScore_General" / "LICENSE.md", out / "MuseScore_General.md")
    # 録音の「ITA コーパスの収録」の文章 (Unlicense。exe に入っている)
    shutil.copy(ROOT / "assets" / "licenses" / "ITA_corpus" / "LICENCE.txt", out / "ITA_corpus.txt")

    if cuda:
        (out / "NVIDIA-CUDA.txt").write_text("""cudart64_*.dll、cublas64_*.dll、cublasLt64_*.dll について

これらは NVIDIA CUDA Toolkit の再頒布可能なファイル (CUDA Toolkit の使用許諾契約の Attachment A に挙げられたもの) で、
自動文字起こし (whisper.cpp の GPU での処理) のために、本ソフトの exe からだけ使います。
これらのファイルは Unlicense ではなく、NVIDIA Corporation の使用許諾契約に従います:
https://docs.nvidia.com/cuda/eula/
Copyright NVIDIA Corporation. All rights reserved.
""", encoding="utf-8", newline="\r\n")
    cuda_line = "- cudart64_*.dll、cublas64_*.dll、cublasLt64_*.dll: NVIDIA の使用許諾契約 … NVIDIA-CUDA.txt\n" if cuda else ""
    with open(out / "Microsoft-VC-runtime.txt", "w", encoding="utf-8", newline="\r\n") as w:
        w.write("""msvcp140.dll、vcruntime140.dll、vcruntime140_1.dll について

これらは Microsoft Visual C++ の再頒布可能なファイルで、本ソフトの exe を動かすために同梱しています。
これらのファイルは Unlicense ではなく、Microsoft のライセンス条項に従います。
Copyright Microsoft Corporation. All rights reserved.
""")
    with open(out / "README.txt", "w", encoding="utf-8", newline="\r\n") as w:
        w.write(f"""ライセンスについて

■ 本ソフト (LemonTea Video Tool)
ソースコードは Unlicense (パブリックドメイン) です … LemonTeaVideoTool.txt (asio フォルダのプログラムだけは GNU GPL v3)
配布物に同梱した下の部品は本ソフトのものではなく、それぞれのライセンスに従います。

■ exe に組み込まれた部品
- Rust のライブラリ {n} 個 (egui、whisper-rs、ffmpeg-next など) … Rust-crates.txt
  whisper.cpp / ggml (MIT)、egui の既定のフォント (Ubuntu Font Licence、SIL OFL 1.1 ほか) もこの中にあります
- Rust の標準ライブラリ … Rust-std.html
- ITA コーパスの文章 (録音の「ITA コーパスの収録」): Unlicense (パブリックドメイン) … ITA_corpus.txt

■ 同梱したファイル
- FFmpeg (ffmpeg.exe、ffprobe.exe、av*.dll、sw*.dll): LGPL v3 … FFmpeg フォルダ
  ソースの入手先は FFmpeg/SOURCE.txt、FFmpeg に組み込まれたライブラリは FFmpeg/THIRD-PARTY.txt
{cuda_line}- msvcp140.dll、vcruntime140*.dll: Microsoft のライセンス条項 … Microsoft-VC-runtime.txt
- asio フォルダ (ASIO(R) のドライバーを動かす、別のプログラム lemonteavideo-for-asio.exe): GNU GPL v3 … asio/LICENSE.txt
  Steinberg の ASIO SDK を使っています … asio/ASIO-SDK-LICENSE.txt。ソースは asio/source.zip
  ASIO is a registered trademark of Steinberg Media Technologies GmbH.
- fonts/NotoSansCJK-Regular.ttc (画面のフォント Noto Sans CJK): SIL Open Font License 1.1 … NotoSansCJK-OFL.txt
- soundfonts/MuseScore_General.sf3 (音声編集の GM の音色): MIT … MuseScore_General.md

■ 同梱しないもの
- 自動文字起こしのモデル (OpenAI Whisper large-v3-turbo、Silero VAD。どちらも MIT): 初めて使うときにダウンロードします
- CoreAudio AAC: この PC に入っている CoreAudioToolbox.dll を使います (本ソフトは同梱・配布しません)

■ 特許について
ライセンスは著作権についてのものです。H.264 / H.265 / AAC などの形式には特許があり、
国や使い方によっては別に許諾が要ることがあります。
""")
    print(f"{out}: Rust のライブラリ {n} 個 (全文 {nt} 種類)、FFmpeg {fv}")
    if missing:
        print("ライセンスの全文が見つからないもの:", ", ".join(missing))
    if unknown:
        print("FFmpeg の一覧にない --enable-*:", ", ".join(unknown))


if __name__ == "__main__":
    main()
