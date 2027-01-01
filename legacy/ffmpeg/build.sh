#!/bin/sh
# FFmpeg (本体と同じ n9.1) と、OpenH264 (H.264)・zlib (PNG など)・LAME (MP3) を、Windows 2000・XP で読み込める 32 ビットの DLL に組む。docs/LEGACY.md
#
#   sh legacy/ffmpeg/build.sh            Git Bash か MSYS2 で。できたものは deps/legacy/ffmpeg
#
# 先に置いておくもの (どれもインストールはしない。展開するだけ):
#   deps/legacy/w64devkit/w64devkit     w64devkit の x86 版 (GCC。XP 以降・SSE2 向け) https://github.com/skeeto/w64devkit/releases
#   deps/legacy/download/ffmpeg-src.tar.gz  FFmpeg のソース (本体のリリース deps-ffmpeg-n9.1-20261210 にあるもの)
#   deps/legacy/download/openh264.tar.gz    OpenH264 のソース https://github.com/cisco/openh264/archive/refs/tags/v2.7.0.tar.gz
#   deps/legacy/download/zlib.tar.gz        zlib 1.4 https://github.com/madler/zlib/releases
#   deps/legacy/download/lame.tar.gz        LAME 3.100 https://sourceforge.net/projects/lame/files/lame/3.100/
#   nasm (PATH か C:\Program Files\NASM)
#
# FFmpeg のソースは、組む前に 3 か所だけ直す (下の「直す所」)。写しは持たない。
set -eu
root=$(cd "$(dirname "$0")/../.." && pwd)
L=$root/deps/legacy
dev=$L/w64devkit/w64devkit/bin
out=$L/ffmpeg
work=$L/build/ff            # パスが長いと、ヘッダーを写す命令が途中で切れるので、短くする
jobs=${JOBS:-$(nproc 2>/dev/null || echo 4)}
# w64devkit の sh や ls より、今の端末のものを先に使う
PATH="/usr/bin:$PATH:/c/Program Files/NASM:$dev"
export PATH TMPDIR="$L/build/tmp"
die() { echo "止まりました: $*" >&2; exit 1; }

[ -x "$dev/gcc.exe" ] || die "w64devkit の x86 版がありません ($dev)"
command -v nasm >/dev/null || die "nasm がありません"
case $("$dev/gcc.exe" -dumpmachine) in i686-*) ;; *) die "32 ビット用の GCC ではありません (w64devkit の x86 版を使ってください)" ;; esac

rm -rf "$work"
mkdir -p "$work/ffmpeg" "$work/openh264" "$work/zlib" "$work/lame" "$work/ext/lib" "$work/ext/include/lame" "$TMPDIR"
tar -xzf "$L/download/ffmpeg-src.tar.gz" -C "$work/ffmpeg" --strip-components=1
tar -xzf "$L/download/openh264.tar.gz" -C "$work/openh264" --strip-components=1 --exclude='*/res/*' --exclude='*/testbin/*'

tar -xzf "$L/download/zlib.tar.gz" -C "$work/zlib" --strip-components=1
tar -xzf "$L/download/lame.tar.gz" -C "$work/lame" --strip-components=1

echo "== zlib・LAME"
cd "$work/zlib"
make -f win32/Makefile.gcc -j"$jobs" LOC=-mstackrealign libz.a > "$work/zlib.log" 2>&1 || { tail -20 "$work/zlib.log"; die "zlib"; }
cp libz.a "$work/ext/lib/" && cp zlib.h zconf.h "$work/ext/include/"
cd "$work/lame"
# configure は通さず (遅い)、要る設定だけを書く。エンコーダーだけで、アセンブリは使わない (SSE の部分は C の組み込み関数)
cat > config.h <<CFG
#define STDC_HEADERS 1
#define HAVE_ERRNO_H 1
#define HAVE_FCNTL_H 1
#define HAVE_LIMITS_H 1
#define HAVE_STDINT_H 1
#define HAVE_MEMCPY 1
#define HAVE_STRCHR 1
#define HAVE_XMMINTRIN_H 1
#define LAME_LIBRARY_BUILD 1
#define PACKAGE "lame"
#define VERSION "3.100"
#include <stdint.h>
typedef float ieee754_float32_t;
typedef double ieee754_float64_t;
typedef long double ieee854_float80_t;
CFG
mkdir -p obj
for c in libmp3lame/*.c libmp3lame/vector/*.c; do echo "$c"; done | xargs -P "$jobs" -I{} sh -c 'gcc -O3 -mstackrealign -w -DHAVE_CONFIG_H -DNDEBUG -I. -Iinclude -Impglib -Ilibmp3lame -c "$1" -o "obj/$(basename "$1" .c).o"' _ {} > "$work/lame.log" 2>&1 || { tail -20 "$work/lame.log"; die "LAME"; }
ar rcs "$work/ext/lib/libmp3lame.a" obj/*.o
cp include/lame.h "$work/ext/include/lame/"

echo "== OpenH264 (H.264 のエンコーダー)"
cd "$work/openh264"
make -j"$jobs" OS=mingw_nt ARCH=i386 CFLAGS_OPT="-O3 -mstackrealign" libopenh264.a > "$work/openh264.log" 2>&1 || { tail -20 "$work/openh264.log"; die "OpenH264"; }
mkdir -p "$work/h264/lib/pkgconfig" "$work/h264/include/wels"
cp libopenh264.a "$work/h264/lib/"
cp codec/api/wels/*.h "$work/h264/include/wels/"
win=$(cd "$work/h264" && { pwd -W 2>/dev/null || pwd; })
cat > "$work/h264/lib/pkgconfig/openh264.pc" <<PC
Name: OpenH264
Description: OpenH264
Version: 2.7.0
Libs: -L$win/lib -lopenh264 -lstdc++
Cflags: -I$win/include
PC

echo "== FFmpeg"
cd "$work/ffmpeg"
# ---- 直す所 ----
# 1. configure が Windows 7 に固定している版を、2000 まで下げる (3 か所)。新しい関数は、見出しに出なくなるので、使われない
sed -i 's/_WIN32_WINNT < 0x0601/_WIN32_WINNT < 0x0500/; s/-D_WIN32_WINNT=0x0601/-D_WIN32_WINNT=0x0500/' configure
[ "$(grep -c 'D_WIN32_WINNT=0x0500' configure)" = 3 ] || die "configure の版の指定が変わっています"
# 2. 乱数の bcrypt.dll は Vista から。「外す」と書かないと、あとの段 (avutil_suggest) で自動で戻る
sed -i '/^    check_cpp_condition bcrypt bcrypt.h/a test_cpp_condition windows.h "_WIN32_WINNT >= 0x0600" || disable bcrypt' configure
grep -q '|| disable bcrypt' configure || die "configure の bcrypt の行が変わっています"
# 3. SetDllDirectory は XP SP1 から。あるときだけ呼ぶ
sed -i 's/SetDllDirectory("");/{ BOOL (WINAPI *set)(LPCSTR) = (void *)GetProcAddress(GetModuleHandleA("kernel32.dll"), "SetDllDirectoryA"); if (set) set(""); }/' fftools/cmdutils.c
grep -q 'SetDllDirectoryA' fftools/cmdutils.c || die "cmdutils.c の SetDllDirectory が変わっています"
# ----------------
# WC_ERR_INVALID_CHARS は Vista から (2000・XP は、渡すと失敗する) なので 0 に。
# psapi は 1 版 (psapi.dll) に。スレッドは winpthreads に (w32threads は Vista の関数を使う)。
# -mstackrealign は外さない: 32 ビットの Windows では、呼ぶ側 (Rust・OS) のスタックは 4 バイト単位。GCC は 16 バイト単位のつもりで
# SSE の命令を使うので、ないと Rust から呼んだとたんに落ちる (ffmpeg.exe は動くので、気付きにくい)
PKG_CONFIG_PATH="$work/h264/lib/pkgconfig" ./configure \
    --prefix="$out" --arch=x86_32 --target-os=mingw32 --enable-shared --disable-static \
    --disable-debug --disable-doc --disable-ffplay --disable-network --disable-autodetect \
    --disable-w32threads --enable-pthreads \
    --disable-indevs --enable-indev=lavfi --disable-outdevs \
    --enable-libopenh264 --enable-zlib --enable-libmp3lame --pkg-config=pkg-config --pkg-config-flags=--static \
    --extra-ldflags="-L$(cd "$work/ext" && { pwd -W 2>/dev/null || pwd; })/lib" \
    --extra-cflags="-I$(cd "$work/ext" && { pwd -W 2>/dev/null || pwd; })/include -D_WIN32_WINNT=0x0500 -DPSAPI_VERSION=1 -DWC_ERR_INVALID_CHARS=0 -mstackrealign" \
    > "$work/configure.log" 2>&1 || { tail -20 "$work/configure.log"; die "configure (くわしくは $work/ffmpeg/ffbuild/config.log)"; }
make V=1 -j"$jobs" > "$work/make.log" 2>&1 || { grep -E 'error|\*\*\*' "$work/make.log" | head -20; die "make"; }
rm -rf "$out"
make V=1 install > "$work/install.log" 2>&1 || { tail -5 "$work/install.log"; die "make install"; }
# Rust (MSVC の形) から使う .lib。GCC の道具で作ったものは、SafeSEH の印がなくてリンクで断られるので、LLVM の道具で作り直す
llvmlib=$(command -v llvm-lib || echo "/c/Program Files/LLVM/bin/llvm-lib.exe")
[ -x "$llvmlib" ] || die "llvm-lib がありません (LLVM を入れてください。本体の組み立てにも要ります)"
rm -f "$out"/bin/*.lib
# (DLL の名前は、.def の LIBRARY の行に書く。/name: では入らず、空の名前になる)
(cd "$out/lib" && for d in *.def; do n=${d%.def}; sed -i "1i LIBRARY $n.dll" "$d"; MSYS2_ARG_CONV_EXCL='*' "$llvmlib" /nologo "/def:$d" /machine:x86 "/out:${n%-*}.lib" || exit 1; done) || die "llvm-lib"
# 配るときに一緒に入れる、ライセンスの文
mkdir -p "$out/licenses"
cp "$work/ffmpeg/COPYING.LGPLv2.1" "$out/licenses/FFmpeg.txt"
cp "$work/openh264/LICENSE" "$out/licenses/OpenH264.txt"
cp "$work/zlib/LICENSE" "$out/licenses/zlib.txt"
cp "$work/lame/COPYING" "$out/licenses/LAME.txt"
cp "$L/w64devkit/w64devkit/COPYING.MinGW-w64-runtime.txt" "$out/licenses/"
# LGPL の決まりで、使ったソースと設定が分かるようにしておく
{ echo "FFmpeg・OpenH264・zlib・LAME の組み立て (legacy/ffmpeg/build.sh)"; sha256sum "$L/download/ffmpeg-src.tar.gz" "$L/download/openh264.tar.gz" "$L/download/zlib.tar.gz" "$L/download/lame.tar.gz" | sed 's#  .*/#  #'; "$out/bin/ffmpeg.exe" -hide_banner -version | grep configuration; } > "$out/BUILD.txt"
py=$(command -v py || command -v python3 || true)
[ -z "$py" ] || "$py" "$root/scripts/legacy/check_imports.py" "$out"/bin/*.exe "$out"/bin/*.dll || die "古い Windows で読み込めないものがあります"
echo "できました: $out"
