#!/bin/sh
# FFmpeg (本体と同じ n9.1) と、OpenH264 (H.264)・zlib (PNG など)・LAME (MP3)・Opus・Vorbis・VP8・VP9・AV1・H.265 を、Windows 2000・XP で読み込める 32 ビットの DLL に組む。docs/LEGACY.md
#
#   sh legacy/ffmpeg/build.sh            Git Bash か MSYS2 で。できたものは deps/legacy/ffmpeg
#   sh legacy/ffmpeg/build.sh x64        XP x64 向けの 64 ビット版。できたものは deps/legacy/ffmpeg-x64。w64devkit の x64 版を deps/legacy/w64devkit-x64 に
#
# 先に置いておくもの (どれもインストールはしない。展開するだけ):
#   deps/legacy/w64devkit/w64devkit     w64devkit の x86 版 (GCC。XP 以降・SSE2 向け) https://github.com/skeeto/w64devkit/releases
#   deps/legacy/download/ffmpeg-src.tar.gz  FFmpeg のソース (本体のリリース deps-ffmpeg-n9.1-20261210 にあるもの)
#   deps/legacy/download/openh264.tar.gz    OpenH264 のソース https://github.com/cisco/openh264/archive/refs/tags/v2.7.0.tar.gz
#   deps/legacy/download/zlib.tar.gz        zlib 1.4 https://github.com/madler/zlib/releases
#   deps/legacy/download/lame.tar.gz        LAME 3.100 https://sourceforge.net/projects/lame/files/lame/3.100/
#   deps/legacy/download/opus.tar.gz        libopus 1.6.1 https://downloads.xiph.org/releases/opus/opus-1.6.1.tar.gz
#   deps/legacy/download/vorbis.tar.gz      libvorbis 1.3.7 https://downloads.xiph.org/releases/vorbis/libvorbis-1.3.7.tar.gz
#   deps/legacy/download/ogg.tar.gz         libogg 1.3.6 (Vorbis が使う) https://downloads.xiph.org/releases/ogg/libogg-1.3.6.tar.gz
#   deps/legacy/download/dav1d.tar.xz       dav1d 1.6.0 (AV1 の読み込み) https://downloads.videolan.org/pub/videolan/dav1d/1.6.0/dav1d-1.6.0.tar.xz
#   deps/legacy/download/libaom.tar.gz      libaom 3.15.3 (AV1 の書き出し) https://storage.googleapis.com/aom-releases/libaom-3.15.3.tar.gz
#   deps/legacy/download/kvazaar.tar.gz     Kvazaar 2.3.2 (H.265 の書き出し) https://github.com/ultravideo/kvazaar/releases/download/v2.3.2/kvazaar-2.3.2.tar.gz
#   deps/legacy/download/libvpx.tar.gz      libvpx 1.17.0 (VP8・VP9 の書き出し) https://github.com/webmproject/libvpx/archive/refs/tags/v1.17.0.tar.gz
#   nasm (PATH か C:\Program Files\NASM)、perl (Git Bash に入っている)、cmake と ninja (本体の組み立てにも要る)
#
# FFmpeg のソースは、組む前に 4 か所だけ直す (下の「直す所」)。写しは持たない。
set -eu
die() { echo "止まりました: $*" >&2; exit 1; }
root=$(cd "$(dirname "$0")/../.." && pwd)
L=$root/deps/legacy
# (work のパスが長いと、ヘッダーを写す命令が途中で切れるので、短くする)
case "${1:-x86}" in
    # -mstackrealign を外せないわけは、下の FFmpeg の所に。
    # 64 ビットの Windows の GCC は、AVX の命令を使うときにスタックを 32 バイトにそろえない (GCC の不具合 54412)。そのまま組むと、
    # Kvazaar などの AVX2 の部分が、対応している CPU で落ちる (手元の Windows 11 で確かめた)。そろっていなくてもよい命令に置き換える
    x86) dev=$L/w64devkit/w64devkit/bin out=$L/ffmpeg work=$L/build/ff machine=i686 bits=32 realign=-mstackrealign ;;
    x64) dev=$L/w64devkit-x64/w64devkit/bin out=$L/ffmpeg-x64 work=$L/build/ff64 machine=x86_64 bits=64 realign=-Wa,-muse-unaligned-vector-move ;;
    *) die "使えるのは x86 (何も付けないとき) か x64 です: $1" ;;
esac
export bits realign
jobs=${JOBS:-$(nproc 2>/dev/null || echo 4)}
# sh や ls は今の端末のものを、GCC と make は、ほかに入っていても w64devkit のものを使う
PATH="/usr/bin:$dev:$PATH:/c/Program Files/NASM"
export PATH TMPDIR="$L/build/tmp"

# 長い組み立ての前に、要るものがそろっているかを見る
case $root in *[!A-Za-z0-9/._:-]*) die "フォルダの場所に、空白や日本語などがあります ($root)。C:\\src\\ltv のような短い場所に置いてください" ;; esac
[ -x "$dev/gcc.exe" ] || die "w64devkit の $bits ビット版がありません ($dev)"
[ "$(gcc -dumpmachine)" = "$machine-w64-mingw32" ] || die "$bits ビット用の GCC ではありません: $(command -v gcc)"
for c in nasm perl cmake ninja; do command -v $c >/dev/null || die "$c がありません"; done
llvmlib=$(command -v llvm-lib || echo "/c/Program Files/LLVM/bin/llvm-lib.exe")
[ -x "$llvmlib" ] || die "llvm-lib がありません (LLVM を入れてください。本体の組み立てにも要ります)"
py=$(command -v py || command -v python3) || die "Python 3 がありません (できたものが古い Windows で読み込めるかを調べるのに使います)"
# 使うソース (SHA-256)。版を上げたら、ここも直す
sums="016b251a0f3190525296cef9df16171361258fd33e7a165480e00043036134ba  ffmpeg-src.tar.gz
5178775c8b440073e70920e97d195efff721c0e56d0a78cc82c919e95d54924d  openh264.tar.gz
02dd159783677a749c04adbdd02b55b8a2bcc7e054f51b76b549199a916ad584  zlib.tar.gz
ddfe36cab873794038ae2c1210557ad34857a4b6bdc515785d1da9e175b1da1e  lame.tar.gz
6ffcb593207be92584df15b32466ed64bbec99109f007c82205f0194572411a1  opus.tar.gz
0e982409a9c3fc82ee06e08205b1355e5c6aa4c36bca58146ef399621b0ce5ab  vorbis.tar.gz
83e6704730683d004d20e21b8f7f55dcb3383cdf84c0daedf30bde175f774638  ogg.tar.gz
bf6e056c1260cd0de03bacc41a49c738809750c7c3544ec2629070dc512562b7  dav1d.tar.xz
1020f184046187baa2985dbde38e0691f49c44088bca7a1842b0236c6081dc0a  libvpx.tar.gz
12c01dc731ed7b5a999e28120b45bf58a002ba3435a4ba2cfbc1e084a27c9c04  libaom.tar.gz
b95d2e20f2b0d8d7ed320055740be2e7a730abe28b153b5a788cfca371cc38b2  kvazaar.tar.gz"
(cd "$L/download" && echo "$sums" | sha256sum -c --quiet -) || die "ソースがないか、確かめた版と違います (上の入手元から取り直してください)"

rm -rf "$work"
mkdir -p "$work/ffmpeg" "$work/openh264" "$work/zlib" "$work/lame" "$work/opus" "$work/vorbis" "$work/ogg" "$work/dav1d" "$work/libaom" "$work/libvpx" "$work/kvazaar" "$work/ext/lib" "$work/ext/include/lame" "$TMPDIR"
tar -xzf "$L/download/ffmpeg-src.tar.gz" -C "$work/ffmpeg" --strip-components=1
tar -xzf "$L/download/openh264.tar.gz" -C "$work/openh264" --strip-components=1 --exclude='*/res/*' --exclude='*/testbin/*'

tar -xzf "$L/download/zlib.tar.gz" -C "$work/zlib" --strip-components=1
tar -xzf "$L/download/lame.tar.gz" -C "$work/lame" --strip-components=1
for n in opus vorbis ogg libaom libvpx kvazaar; do tar -xzf "$L/download/$n.tar.gz" -C "$work/$n" --strip-components=1; done
tar -xJf "$L/download/dav1d.tar.xz" -C "$work/dav1d" --strip-components=1

# C のソース (標準入力に 1 行ずつ) を obj に組む。$1 はできるファイルの名前の頭、残りは gcc への指定
compile() {
    pre=$1
    shift
    xargs -P "$jobs" -I{} sh -c 'p=$1; f=$2; shift 2; exec gcc -O3 $realign -w "$@" -c "$f" -o "obj/$p$(echo "$f" | tr / _).o"' _ "$pre" {} "$@"
}
# 全部組んで、ライブラリー $1 にまとめる
library() {
    lib=$1
    shift
    rm -rf obj && mkdir obj && compile "" "$@" && ar rcs "$lib" obj/*.o
}
# FFmpeg の configure に、ライブラリーの場所を教えるファイル: 名前・版・リンクするもの・ヘッダーのフォルダ
package() {
    dir=$(cd "$work/ext" && { pwd -W 2>/dev/null || pwd; })
    mkdir -p "$work/h264/lib/pkgconfig"
    printf 'Name: %s\nDescription: %s\nVersion: %s\nLibs: -L%s/lib %s\nCflags: -I%s/include%s\n' "$1" "$1" "$2" "$dir" "$3" "$dir" "$4" > "$work/h264/lib/pkgconfig/$1.pc"
}

echo "== zlib・LAME"
cd "$work/zlib"
make -f win32/Makefile.gcc -j"$jobs" LOC="$realign" libz.a > "$work/zlib.log" 2>&1 || { tail -20 "$work/zlib.log"; die "zlib"; }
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
for c in libmp3lame/*.c libmp3lame/vector/*.c; do echo "$c"; done | xargs -P "$jobs" -I{} sh -c 'gcc -O3 $realign -w -DHAVE_CONFIG_H -DNDEBUG -I. -Iinclude -Impglib -Ilibmp3lame -c "$1" -o "obj/$(basename "$1" .c).o"' _ {} > "$work/lame.log" 2>&1 || { tail -20 "$work/lame.log"; die "LAME"; }
ar rcs "$work/ext/lib/libmp3lame.a" obj/*.o
cp include/lame.h "$work/ext/include/lame/"

echo "== Opus・Vorbis"
# どれも configure は通さず (遅い)、要るソースだけを組む
cd "$work/ogg"
printf '%s\n' src/bitwise.c src/framing.c | library ../ext/lib/libogg.a -Iinclude || die "libogg"
cp -r include/ogg ../ext/include/
cd "$work/vorbis"
ls lib/*.c | grep -vE '/(barkmel|tone|psytune|vorbisfile)\.c' | library ../ext/lib/libvorbis.a -Iinclude -Ilib -I../ext/include || die "libvorbis"
cp -r include/vorbis ../ext/include/
package vorbis 1.3.7 "-lvorbis -logg" ""
package vorbisenc 1.3.7 "-lvorbis -logg" ""
cd "$work/opus"
# SSE2 はいつもあるので、CPU を調べて切り替える仕組みは入れない (AVX は、OS が対応しているかを見ないで使うことがある)
cat > config.h <<CFG
#define OPUS_BUILD 1
#define VAR_ARRAYS 1
#define HAVE_LRINT 1
#define HAVE_LRINTF 1
#define HAVE_STDINT_H 1
#define PACKAGE_VERSION "1.6.1"
#define OPUS_X86_MAY_HAVE_SSE 1
#define OPUS_X86_PRESUME_SSE 1
#define OPUS_X86_MAY_HAVE_SSE2 1
#define OPUS_X86_PRESUME_SSE2 1
CFG
awk -v want=" CELT_SOURCES CELT_SOURCES_SSE CELT_SOURCES_SSE2 SILK_SOURCES SILK_SOURCES_FLOAT OPUS_SOURCES OPUS_SOURCES_FLOAT " '/=/ { on = index(want, " " $1 " ") } on' ./*_sources.mk \
    | grep -oE '[a-zA-Z0-9_/]+\.c' | library ../ext/lib/libopus.a -DHAVE_CONFIG_H -I. -Iinclude -Icelt -Isilk -Isilk/float -Idnn || die "libopus"
mkdir -p ../ext/include/opus && cp include/*.h ../ext/include/opus/
package opus 1.6.1 -lopus /opus

echo "== dav1d (AV1 の読み込み)"
cd "$work/dav1d"
# スレッドは winpthreads に (本家の Windows 用は Vista からの関数を使う)。CPU の数は FFmpeg が渡すので、数える所 (Windows 7 からの関数) は外す。
# msvcrt.dll の _aligned_malloc は XP からなので、MinGW の中のものに
sed -i 's/^#if defined(_WIN32)$/#if 0/' src/thread.h
sed -i 's/^#ifdef _WIN32$/#if 0/' src/cpu.c
sed -i 's/\b_aligned_malloc\b/__mingw_aligned_malloc/; s/\b_aligned_free\b/__mingw_aligned_free/' src/mem.h
[ "$(grep -c '^#if 0$' src/thread.h src/cpu.c | tr '\n' ' ')" = "src/thread.h:1 src/cpu.c:2 " ] || die "dav1d のソースが変わっています"
rm -rf obj gen && mkdir obj gen
cat > gen/config.h <<CFG
#define CONFIG_8BPC 1
#define CONFIG_16BPC 1
#define CONFIG_LOG 1
#define HAVE_ASM 1
#define HAVE_SYS_TYPES_H 1
#define HAVE_UNISTD_H 1
#define HAVE_IO_H 1
#define HAVE_C11_GENERIC 1
#define ARCH_X86 1
#define ARCH_X86_$bits 1
#define __USE_MINGW_ANSI_STDIO 1
CFG
printf '%%define private_prefix dav1d\n%%define ARCH_X86_32 %s\n%%define ARCH_X86_64 %s\n%%define PIC 1\n%%define STACK_ALIGNMENT %s\n%%define FORCE_VEX_ENCODING 0\n' $((bits == 32)) $((bits == 64)) $((bits == 32 ? 4 : 16)) > gen/config.asm
# (32 ビットの Windows では、関数の名前の頭に _ が付く)
[ "$bits" = 64 ] || { echo '#define PREFIX 1' >> gen/config.h; echo '%define PREFIX 1' >> gen/config.asm; }
echo '#define DAV1D_VERSION "1.6.0"' > gen/vcs_version.h
inc="-Igen -I. -Iinclude -Iinclude/dav1d -Isrc"
{ ls src/*.c | grep -v '_tmpl\.c$'; echo src/x86/cpu.c; } | compile "" $inc || die "dav1d"
for b in 8 16; do ls src/*_tmpl.c | compile "${b}_" $inc -DBITDEPTH=$b || die "dav1d ($b bit)"; done
grep -l "config.asm" src/x86/*.asm | xargs -P "$jobs" -I{} sh -c 'exec nasm -f win$bits -Igen/ -Isrc/ -I./ "$1" -o "obj/$(basename "$1").o"' _ {} || die "dav1d (アセンブリ)"
ar rcs ../ext/lib/libdav1d.a obj/*.o
mkdir -p ../ext/include/dav1d && cp include/dav1d/*.h ../ext/include/dav1d/
package dav1d 1.6.0 -ldav1d ""

echo "== libvpx (VP8・VP9 の書き出し)"
cd "$work/libvpx"
# ソースの場所を「/c/...」で覚えると、w64devkit の make が読めないので、今のフォルダにする
sed -i 's/^SRC_PATH="$source_path_mk"$/SRC_PATH="."/; s/^SRC_PATH_BARE=$source_path_mk$/SRC_PATH_BARE=./' build/make/configure.sh
[ "$(grep -cE '^SRC_PATH(_BARE)?=("\."|\.)$' build/make/configure.sh)" = 2 ] || die "libvpx の configure が変わっています"
CC=gcc CXX=g++ AR=ar LD=gcc NM=nm STRIP=strip AS=nasm sh ./configure --target="$([ "$bits" = 32 ] && echo x86-win32-gcc || echo x86_64-win64-gcc)" --as=nasm --extra-cflags="-O3 $realign" --enable-static --disable-shared \
    --disable-examples --disable-tools --disable-docs --disable-unit-tests --disable-vp8-decoder --disable-vp9-decoder --disable-avx512 > "$work/libvpx.log" 2>&1 || { tail -20 "$work/libvpx.log"; die "libvpx の configure"; }
grep -q 'define HAVE_PTHREAD_H 1' vpx_config.h || die "libvpx が winpthreads を見つけていません"
make -j"$jobs" libvpx.a >> "$work/libvpx.log" 2>&1 || { grep -E 'rror|\*\*\*' "$work/libvpx.log" | head; die "libvpx"; }
cp libvpx.a ../ext/lib/ && mkdir -p ../ext/include/vpx && cp vpx/*.h ../ext/include/vpx/
package vpx 1.17.0 -lvpx ""

echo "== libaom (AV1 の書き出し)"
cd "$work/libaom"
# 1 度だけ動かす所も winpthreads に (Windows 用は Vista からの関数)
sed -i 's/^#if CONFIG_MULTITHREAD && defined(_WIN32)$/#if CONFIG_MULTITHREAD \&\& defined(_WIN32) \&\& !HAVE_PTHREAD_H/' aom_ports/aom_once.h
grep -q 'defined(_WIN32) && !HAVE_PTHREAD_H' aom_ports/aom_once.h || die "libaom のソースが変わっています"
cmake -S . -B b -G Ninja -DCMAKE_BUILD_TYPE=Release -DCMAKE_SYSTEM_NAME=Windows -DCMAKE_SYSTEM_PROCESSOR=$machine -DCMAKE_C_COMPILER=gcc -DCMAKE_CXX_COMPILER=g++ -DCMAKE_AR="$(cd "$dev" && { pwd -W 2>/dev/null || pwd; })/ar.exe" \
    -DAOM_TARGET_CPU="$([ "$bits" = 32 ] && echo x86 || echo x86_64)" -DCMAKE_C_FLAGS="$realign -D_WIN32_WINNT=0x0600" -DCMAKE_CXX_FLAGS="$realign -D_WIN32_WINNT=0x0600" -DCONFIG_AV1_DECODER=0 -DCONFIG_WEBM_IO=0 \
    -DENABLE_DOCS=0 -DENABLE_EXAMPLES=0 -DENABLE_TESTDATA=0 -DENABLE_TESTS=0 -DENABLE_TOOLS=0 > "$work/libaom.log" 2>&1 || { tail -20 "$work/libaom.log"; die "libaom の cmake"; }
grep -q 'define HAVE_PTHREAD_H 1' b/config/aom_config.h || die "libaom が winpthreads を見つけていません"
cmake --build b --target aom -j "$jobs" >> "$work/libaom.log" 2>&1 || { grep -E 'rror' "$work/libaom.log" | head; die "libaom"; }
cp b/libaom.a ../ext/lib/ && mkdir -p ../ext/include/aom && cp aom/*.h ../ext/include/aom/
package aom 3.15.3 -laom ""

echo "== Kvazaar (H.265 の書き出し)"
cd "$work/kvazaar"
# XSAVE のある CPU なら、OS が使っているかを見ずに xgetbv を実行するので、素の 2000・XP では落ちる。OS が使っているとき (OSXSAVE) だけにする
sed -i 's/cpuid1\.ecx & (CPUID1_ECX_XSAVE | CPUID1_ECX_OSXSAVE)/cpuid1.ecx \& CPUID1_ECX_OSXSAVE/' src/strategyselector.c
grep -q 'if (cpuid1.ecx & CPUID1_ECX_OSXSAVE) {' src/strategyselector.c || die "Kvazaar の CPU の調べ方が変わっています"
# configure は通さず、ライブラリーのソースだけを組む。AVX2・SSE4.1 の部分は、CPU と OS が対応しているときだけ使われる
k="-std=gnu99 -DKVZ_DLL_EXPORTS -Isrc -Isrc/extras"
{ ls src/*.c | grep -vE '/(encmain|cli|yuv_io)\.c$'; find src/strategies -name '*.c'; echo src/extras/libmd5.c; } > sources
rm -rf obj && mkdir obj
grep -vE '/(avx2|sse41)/' sources | compile "" $k || die "Kvazaar"
grep '/sse41/' sources | compile "" $k -msse4.1 || die "Kvazaar (SSE4.1)"
grep '/avx2/' sources | compile "" $k -mavx2 -mbmi -mbmi2 -mpopcnt -mlzcnt || die "Kvazaar (AVX2)"
ar rcs ../ext/lib/libkvazaar.a obj/*.o
cp src/kvazaar.h ../ext/include/
package kvazaar 2.3.2 -lkvazaar " -DKVZ_STATIC_LIB"

echo "== OpenH264 (H.264 のエンコーダー)"
cd "$work/openh264"
make -j"$jobs" OS=mingw_nt ARCH="$([ "$bits" = 32 ] && echo i386 || echo x86_64)" CFLAGS_OPT="-O3 $realign" libopenh264.a > "$work/openh264.log" 2>&1 || { tail -20 "$work/openh264.log"; die "OpenH264"; }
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
# 1. configure が Windows 7 に固定している版を、2000 まで下げる (3 か所)。新しい関数は、ヘッダーに出なくなるので、使われない
sed -i 's/_WIN32_WINNT < 0x0601/_WIN32_WINNT < 0x0500/; s/-D_WIN32_WINNT=0x0601/-D_WIN32_WINNT=0x0500/' configure
[ "$(grep -c 'D_WIN32_WINNT=0x0500' configure)" = 3 ] || die "configure の版の指定が変わっています"
# 2. 乱数の bcrypt.dll は Vista から。「外す」と書かないと、あとの段 (avutil_suggest) で自動で戻る
sed -i '/^    check_cpp_condition bcrypt bcrypt.h/a test_cpp_condition windows.h "_WIN32_WINNT >= 0x0600" || disable bcrypt' configure
grep -q '|| disable bcrypt' configure || die "configure の bcrypt の行が変わっています"
# 3. SetDllDirectory は XP SP1 から。あるときだけ呼ぶ
sed -i 's/SetDllDirectory("");/{ BOOL (WINAPI *set)(LPCSTR) = (void *)GetProcAddress(GetModuleHandleA("kernel32.dll"), "SetDllDirectoryA"); if (set) set(""); }/' fftools/cmdutils.c
grep -q 'SetDllDirectoryA' fftools/cmdutils.c || die "cmdutils.c の SetDllDirectory が変わっています"
# 4. (64 ビット版だけ) MinGW の mkstemp は、XP x64 の msvcrt.dll にない _time32 を使う。ないことにすると、FFmpeg は tempnam を使う
[ "$bits" = 32 ] || { sed -i '/^check_func *mkstemp$/d' configure; ! grep -q '^check_func *mkstemp' configure || die "configure の mkstemp の行が変わっています"; }
# ----------------
# WC_ERR_INVALID_CHARS は Vista から (2000・XP は、渡すと失敗する) なので 0 に。
# psapi は 1 版 (psapi.dll) に。スレッドは winpthreads に (w32threads は Vista の関数を使う)。
# 設定の文は、できた DLL の中に残る。組んだ PC のフォルダの場所 (ユーザー名を含むことがある) が入らないように、--prefix は仮の名前、ライブラリーは相対の場所にする。
# -mstackrealign は外さない: 32 ビットの Windows では、呼ぶ側 (Rust・OS) のスタックは 4 バイト単位。GCC は 16 バイト単位のつもりで
# SSE の命令を使うので、ないと Rust から呼んだとたんに落ちる (ffmpeg.exe は動くので、気付きにくい)
PKG_CONFIG_PATH="$work/h264/lib/pkgconfig" ./configure \
    --prefix=/ffmpeg --arch=x86_$bits --target-os=mingw$bits --enable-shared --disable-static \
    --disable-debug --disable-doc --disable-ffplay --disable-network --disable-autodetect \
    --disable-w32threads --enable-pthreads \
    --disable-indevs --enable-indev=lavfi --disable-outdevs \
    --enable-libopenh264 --enable-zlib --enable-libmp3lame --enable-libopus --enable-libvorbis --enable-libdav1d --enable-libvpx --enable-libaom --enable-libkvazaar --disable-decoder=libaom_av1 --pkg-config=pkg-config --pkg-config-flags=--static \
    --extra-ldflags=-L../ext/lib \
    --extra-cflags="-I../ext/include -D_WIN32_WINNT=0x0500 -DPSAPI_VERSION=1 -DWC_ERR_INVALID_CHARS=0 $realign" \
    > "$work/configure.log" 2>&1 || { tail -20 "$work/configure.log"; die "configure (くわしくは $work/ffmpeg/ffbuild/config.log)"; }
make V=1 -j"$jobs" > "$work/make.log" 2>&1 || { grep -E 'error|\*\*\*' "$work/make.log" | head -20; die "make"; }
# 確かめ終わるまでは、前に組んだものを残しておく
new=$work/done/ffmpeg
make V=1 install DESTDIR="$work/done" > "$work/install.log" 2>&1 || { tail -5 "$work/install.log"; die "make install"; }
# Rust (MSVC の形) から使う .lib。GCC の道具で作ったものは、SafeSEH の印がなくてリンクで断られるので、LLVM の道具で作り直す
rm -f "$new"/bin/*.lib
# (DLL の名前は、.def の LIBRARY の行に書く。/name: では入らず、空の名前になる)
(cd "$new/lib" && for d in *.def; do n=${d%.def}; sed -i "1i LIBRARY $n.dll" "$d"; MSYS2_ARG_CONV_EXCL='*' "$llvmlib" /nologo "/def:$d" /machine:"$([ "$bits" = 32 ] && echo x86 || echo x64)" "/out:${n%-*}.lib" || exit 1; done) || die "llvm-lib"
# 配るときに一緒に入れる、ライセンスの文
mkdir -p "$new/licenses"
cp "$work/ffmpeg/LICENSE.md" "$new/licenses/FFmpeg-LICENSE.md"
cp "$work/ffmpeg/COPYING.LGPLv2.1" "$new/licenses/FFmpeg.txt"
cp "$work/openh264/LICENSE" "$new/licenses/OpenH264.txt"
cp "$work/zlib/LICENSE" "$new/licenses/zlib.txt"
cp "$work/lame/COPYING" "$new/licenses/LAME.txt"
cp "$work/opus/COPYING" "$new/licenses/Opus.txt"
cp "$work/vorbis/COPYING" "$new/licenses/Vorbis.txt"
cp "$work/ogg/COPYING" "$new/licenses/Ogg.txt"
cp "$work/dav1d/COPYING" "$new/licenses/dav1d.txt"
cp "$work/kvazaar/LICENSE" "$new/licenses/Kvazaar.txt"
# libvpx と libaom は、中に含むほかの人の部品 (fastfeat・vector・x86inc など) の文も一緒に
cat "$work/libvpx/LICENSE" "$work/libvpx/PATENTS" > "$new/licenses/libvpx.txt"
cat "$work/libaom/LICENSE" "$work/libaom/PATENTS" > "$new/licenses/libaom.txt"
for n in libvpx libaom; do
    for f in "$work/$n"/third_party/*/LICENSE*; do [ -f "$f" ] && { echo; echo "======== third_party/$(basename "$(dirname "$f")")"; cat "$f"; } >> "$new/licenses/$n.txt"; done
done
grep -q 'third_party/fastfeat' "$new/licenses/libaom.txt" && grep -q 'third_party/x86inc' "$new/licenses/libvpx.txt" || die "libaom・libvpx の部品のライセンスの文が見つかりません"
cp "$dev/../COPYING.MinGW-w64-runtime.txt" "$new/licenses/"
# LGPL の決まりで、使ったソースと、直した所と、設定が分かるようにしておく
cp "$root/legacy/ffmpeg/build.sh" "$new/licenses/build.sh"
{
    echo "FFmpeg と、中に組み込んだライブラリーの、ソースと組み立て方"
    echo
    echo "ソースの場所: FFmpeg は https://github.com/8KVRC/LemonTeaVideoTool/releases/tag/deps-ffmpeg-n9.1-20261210、ほかは build.sh の初めに書いてあります"
    echo "直した所と組み方: build.sh (このフォルダのものか、https://github.com/8KVRC/LemonTeaVideoTool/blob/legacy-win2000-xp/legacy/ffmpeg/build.sh)。元のソースから変えたのは、その中の sed の行だけです"
    echo
    echo "使ったソース (SHA-256):"
    echo "$sums"
    echo
    echo "コンパイラー: $(gcc --version | head -1)"
    "$new/bin/ffmpeg.exe" -hide_banner -version | grep configuration
} > "$new/licenses/BUILD.txt"
"$py" "$root/scripts/legacy/check_imports.py" $([ "$bits" = 32 ] || echo --os XPx64) "$new"/bin/*.exe "$new"/bin/*.dll || die "古い Windows で読み込めないものがあります"
rm -rf "$out"
mv "$new" "$out"
echo "できました: $out"
