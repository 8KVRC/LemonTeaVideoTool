#!/usr/bin/env bash
# Linux と macOS で、ビルドに要るものがそろっているかを確かめて、FFmpeg を deps/ffmpeg に用意する。
# (Windows は setup_dev.ps1 と fetch_ffmpeg.ps1)
#
#   bash scripts/setup_unix.sh              確かめて、FFmpeg を用意する。足りないものは入れずに、入れるコマンドを出して止まる
#   bash scripts/setup_unix.sh --packages   要るパッケージの名前だけを出す (CI で使う)
#   bash scripts/setup_unix.sh --force      deps/ffmpeg があっても用意し直す
#
# FFmpeg は、Windows と同じ 9.1 の系列 (libavcodec 63) を使う。違う系列では、組み立てられないか、動きが変わる。
# - Linux: BtbN/FFmpeg-Builds の LGPL の共有ビルド。月の終わりのものは長く残るので、それを固定で使う
# - macOS: Homebrew の ffmpeg-full へのリンク (ふつうの ffmpeg には、色の変換の zscale などがない)。GPL 版 (x264・x265 入り) なので、
#   開発だけに使う。配るときは LGPL で作り直す (docs/PORTING.md)
set -euo pipefail
cd "$(dirname "$0")/.."

TAG=autobuild-2026-11-30-12-45
VERSION=n9.1-7-gb19b76de55
SHA_X86_64=aa4a7da5ba80ffa819dd4eed785a40a5b3e28b513d72e48670208ec8f2afbbfc
SHA_AARCH64=db3966c106193787308e1fcbdd3d5357f837c1fc51c3d48c2275fcc912ea9f59
CODEC_MAJOR=63

OS=$(uname -s)
APT="build-essential clang libclang-dev cmake ninja-build pkg-config libasound2-dev libfontconfig1-dev curl xz-utils"
case $OS in
Linux)
    if command -v apt-get > /dev/null; then
        PACKAGES=$APT INSTALL="sudo apt-get install"
    elif command -v dnf > /dev/null; then
        PACKAGES="gcc-c++ clang clang-devel cmake ninja-build pkgconf-pkg-config alsa-lib-devel fontconfig-devel curl xz" INSTALL="sudo dnf install"
    elif command -v pacman > /dev/null; then
        PACKAGES="base-devel clang cmake ninja pkgconf alsa-lib fontconfig curl xz" INSTALL="sudo pacman -S --needed"
    else
        PACKAGES=$APT INSTALL="(パッケージの名前は Ubuntu のもの)"
    fi ;;
Darwin) PACKAGES="ffmpeg-full cmake ninja" INSTALL="brew install" ;;
*) echo "この OS では使えません: $OS (Windows は scripts/setup_dev.ps1)" >&2; exit 1 ;;
esac
if [ "${1:-}" = --packages ]; then echo "$PACKAGES"; exit 0; fi

missing=()
need() { command -v "$1" > /dev/null || missing+=("$1"); }
for c in cargo clang cmake ninja; do need "$c"; done
if [ "$OS" = Linux ]; then
    for c in pkg-config curl xz; do need "$c"; done
    if command -v pkg-config > /dev/null; then
        for l in alsa fontconfig; do pkg-config --exists "$l" || missing+=("$l (開発用のファイル)"); done
    fi
else
    need brew
fi
# C の可変長引数の関数 (OpenFX) に、1.99 からの書き方を使っている
if command -v rustc > /dev/null; then
    minor=$(rustc --version | sed -n 's/^rustc 1\.\([0-9]*\).*/\1/p')
    [ "${minor:-99}" -ge 99 ] || missing+=("Rust 1.99 以降 (今は $(rustc --version | cut -d' ' -f2)。rustup update stable で上がる)")
fi
if [ ${#missing[@]} -gt 0 ]; then
    printf '足りないもの: %s\n' "${missing[@]}" >&2
    echo "入れるコマンド: $INSTALL $PACKAGES" >&2
    echo "Rust (cargo) は https://rustup.rs から" >&2
    exit 1
fi

D=deps/ffmpeg
if [ "${1:-}" = --force ]; then rm -rf "$D"; fi
if [ ! -e "$D/include/libavcodec/version_major.h" ]; then
    mkdir -p deps
    rm -rf "$D"
    if [ "$OS" = Linux ]; then
        case $(uname -m) in
        x86_64) arch=linux64 sha=$SHA_X86_64 ;;
        aarch64) arch=linuxarm64 sha=$SHA_AARCH64 ;;
        *) echo "この CPU 用の FFmpeg は決まっていません: $(uname -m)" >&2; exit 1 ;;
        esac
        name=ffmpeg-$VERSION-$arch-lgpl-shared-9.1
        work=$(mktemp -d)
        trap 'rm -rf "$work"' EXIT
        echo "ダウンロード: $name"
        curl -fL --retry 3 -sS -o "$work/ffmpeg.tar.xz" "https://github.com/BtbN/FFmpeg-Builds/releases/download/$TAG/$name.tar.xz"
        echo "$sha  $work/ffmpeg.tar.xz" | sha256sum -c --quiet - || { echo "SHA-256 が違います。中身が変わったか、途中で壊れています" >&2; exit 1; }
        tar -xJf "$work/ffmpeg.tar.xz" -C "$work"
        mv "$work/$name" "$D"
    else
        p=$(brew --prefix ffmpeg-full)
        [ -e "$p/include/libavcodec/version_major.h" ] || { echo "Homebrew の ffmpeg-full がありません: brew install ffmpeg-full" >&2; exit 1; }
        ln -s "$p" "$D"
    fi
fi
major=$(sed -n 's/^#define LIBAVCODEC_VERSION_MAJOR *//p' "$D/include/libavcodec/version_major.h")
[ "$major" = "$CODEC_MAJOR" ] || { echo "FFmpeg の系列が違います: libavcodec $major (使うのは $CODEC_MAJOR = FFmpeg 9.1)" >&2; exit 1; }
"$D/bin/ffmpeg" -hide_banner -version | head -1
echo "用意できました。次は:"
echo "  cargo build --workspace --no-default-features"
echo "  cargo test --workspace --no-default-features"
