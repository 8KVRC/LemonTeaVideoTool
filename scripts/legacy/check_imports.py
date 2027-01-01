#!/usr/bin/env python3
# exe・DLL が、Windows 2000 / XP / XP x64 で読み込めるかを、インポートテーブル (どの DLL のどの関数を使うか) から調べる。
#
#   py scripts/legacy/check_imports.py target/.../lemonteavideo-cli.exe [もっと...]
#   py scripts/legacy/check_imports.py --os 2000 *.dll        # 1 つの OS だけ
#   py scripts/legacy/check_imports.py --list a.exe           # 使っている関数を全部出す
#   py scripts/legacy/check_imports.py --exports legacy-exports.txt a.exe   # 実機の本物の一覧 (legacy-check.exe が書く) と比べる
#
# 関数がどの版で入ったかは、api_since.txt と、この PC の Windows SDK の全部のヘッダー (版の指定に囲まれているか) の、両方から調べる
# (一覧にない DLL の関数を見落とさないため。SDK がなければ、一覧だけ。--no-sdk で飛ばす)
#
# exe の形の決まり (サブシステムの版・32 ビットの読み込みの設定の大きさ) も一緒に見る。
#
# 古い Windows は、インポートテーブルに「ない関数」が 1 つでもあると、プログラムを始めもしない
# (「プロシージャ エントリ ポイント ... が見つかりません」)。動かす前に、ここで見つける。
# 分かるのは読み込めるかどうかだけで、動くかどうかは実機で確かめる。
import glob
import os
import re
import struct
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
OSES = {"2000": 500, "XP": 510, "XPx64": 520}

# その OS に、はじめからはない DLL (値は、最初に入った版)
DLLS = {
    "bcrypt": 600, "bcryptprimitives": 610, "ncrypt": 600, "dwmapi": 600, "avrt": 600, "mf": 600, "mfplat": 600,
    "mfreadwrite": 610, "dxgi": 600, "d3d10": 600, "d3d10_1": 600, "d3d11": 610, "d3d12": 1000, "d2d1": 610, "dwrite": 610,
    "propsys": 600, "shcore": 630, "combase": 620, "uiautomationcore": 600, "uxtheme": 510, "vulkan-1": 1000, "dcomp": 620,
    "cfgmgr32": 500, "ucrtbase": 1000, "winhttp": 500, "synchronization": 620, "normaliz": 600, "wevtapi": 600, "dxva2": 600, "evr": 600,
}
# 2000 からある DLL (uxtheme のように XP からのものは上の表)
OLD = set("""kernel32 user32 gdi32 advapi32 shell32 ole32 oleaut32 comctl32 comdlg32 ws2_32 winmm version msvcrt ntdll setupapi opengl32 glu32 imm32
shlwapi psapi iphlpapi winspool mpr crypt32 wintrust secur32 userenv powrprof rpcrt4 msimg32 wtsapi32 netapi32 wininet dbghelp quartz avifil32 msacm32
msvfw32 hid cfgmgr32 ddraw dsound dinput8 urlmon""".split())
DIRECTX9 = {"d3d9", "d3dx9_43"}  # DirectX 9.0c を入れると入る (2000 も)
WHOLE = {"kernel32", "advapi32", "msvcrt"}  # api_since.txt が、全部の版の一覧から作ったもの
REDIST = {"vcruntime140", "vcruntime140_1", "msvcp140", "ucrtbase"}  # 14.27 までの再頒布パッケージなら XP SP3 でも入る。2000 には入らない
WINSOCK = {*range(1, 24), *range(51, 58), *range(101, 117), 151}  # ws2_32.dll の、昔から決まっている番号 (間の番号は、Windows の版で変わる)


def load_since():
    """{(DLL, 関数): 入った版} と、節のある DLL の集まり"""
    since, sections, key = {}, set(), None
    with open(os.path.join(HERE, "api_since.txt"), encoding="utf-8") as f:
        for line in f:
            line = line.strip()
            if not line or line.startswith("#"):
                continue
            if line.startswith("["):
                dll, v = line[1:-1].split()
                key = (dll, int(v))
                sections.add(dll)
            else:
                # 番号だけで指す関数は、表では @135、ここでは #135 (表の # は、コメント)
                since[(key[0], "#" + line[1:] if line.startswith("@") else line)] = key[1]
    return since, sections


VERSIONS = {"WIN2K": 500, "WINXP": 510, "WS03": 520, "VISTA": 600, "WS08": 600, "LONGHORN": 600, "WIN6": 600, "WIN7": 610, "WIN8": 620, "WINBLUE": 630}


def guard(s):
    """ヘッダーの「_WIN32_WINNT >= ...」の値を、500 (2000)・510 (XP) のような数に"""
    s = s.strip("() ")
    if s.lower().startswith("0x"):
        v = int(s, 16)
        v = v >> 16 if v > 0xFFFF else v
        return (v >> 8) * 100 + (v & 0xFF) * 10
    m = re.match(r"(?:_WIN32_WINNT|NTDDI)_(WIN10|WIN11|WINTHRESHOLD|[A-Z]+[0-9]?K?[0-9]?)", s)
    if not m:
        return 0
    return 1000 if m[1] in ("WIN10", "WIN11", "WINTHRESHOLD") else VERSIONS.get(m[1], VERSIONS.get(re.sub(r"SP?[0-9]?$", "", m[1]), 0))


def sdk_since(wanted):
    """使っている関数 (名前の集まり) が、SDK のヘッダーで、どの版の指定に囲まれているか。どこかで囲まれていなければ、古くからある"""
    roots = sorted(glob.glob(os.path.join(os.environ.get("ProgramFiles(x86)", ""), "Windows Kits", "10", "Include", "10.*")))
    found = {}
    version = re.compile(r"(?:WINVER|_WIN32_WINNT|NTDDI_VERSION)\s*>=\s*\(?\s*(0x[0-9a-fA-F]+|[A-Z0-9_]+)")
    # 「名前 (」か、名前だけの行 (引数は次の行から)
    call = re.compile(r"\b([A-Za-z_]\w{3,})\s*(?:\(|$)")
    for h in glob.glob(roots[-1] + "/um/*.h") + glob.glob(roots[-1] + "/shared/*.h") if roots else []:
        with open(h, encoding="latin-1") as f:
            text = f.read()
        if wanted.isdisjoint(re.findall(r"\w+", text)):
            continue
        stack = []
        for line in text.split("\n"):
            s = line.strip()
            if s.startswith("#"):
                s = s[1:].lstrip()
                if s.startswith("if"):
                    stack.append(max([guard(v) for v in version.findall(s)] or [0]))
                elif s.startswith("el"):
                    stack[-1:] = [0] if stack else []
                elif s.startswith("endif"):
                    stack[-1:] = []
            elif s:
                for fn in call.findall(s):
                    if fn in wanted:
                        found[fn] = min(found.get(fn, 9999), max(stack or [0]))
    return found


def load_exports(path):
    """legacy-check.exe が書いた一覧: {DLL: 関数の名前}"""
    have, now = {}, None
    with open(path, encoding="utf-8-sig") as f:
        for line in f:
            line = line.strip()
            if line.startswith("["):
                now = have.setdefault(line[1:-1].split()[0].lower(), set())
            elif line and not line.startswith("#") and now is not None:
                now.add(line)
    return have


class Pe:
    def __init__(self, path):
        self.b = b = open(path, "rb").read()
        pe = struct.unpack_from("<I", b, 0x3C)[0]
        if b[pe:pe + 4] != b"PE\0\0":
            raise ValueError("PE ではありません")
        self.machine, n, _, _, _, opt, _ = struct.unpack_from("<HHIIIHH", b, pe + 4)
        o = pe + 24
        self.plus = struct.unpack_from("<H", b, o)[0] == 0x20B
        self.os = struct.unpack_from("<HH", b, o + 40)
        self.subsystem = struct.unpack_from("<HH", b, o + 48)
        self.kind = struct.unpack_from("<H", b, o + 68)[0]
        self.dirs = o + (112 if self.plus else 96)
        self.sects = [struct.unpack_from("<8sIIII", b, o + opt + 40 * i) for i in range(n)]

    def off(self, rva):
        for _, vs, va, rs, raw in self.sects:
            if va <= rva < va + max(vs, rs):
                return raw + rva - va
        return None

    def text(self, rva):
        o = self.off(rva)
        return self.b[o:self.b.index(b"\0", o)].decode("latin-1")

    def directory(self, i):
        return struct.unpack_from("<II", self.b, self.dirs + 8 * i)

    def thunks(self, rva):
        o, size, top = self.off(rva), 8 if self.plus else 4, 1 << (63 if self.plus else 31)
        while True:
            v = int.from_bytes(self.b[o:o + size], "little")
            if not v:
                return
            yield "#%d" % (v & 0xFFFF) if v & top else self.text((v & 0x7FFFFFFF) + 2)
            o += size

    def imports(self, delayed=False):
        rva, size = self.directory(13 if delayed else 1)
        if not rva:
            return
        o, step = self.off(rva), 32 if delayed else 20
        while True:
            e = struct.unpack_from("<8I" if delayed else "<5I", self.b, o)
            name, names = (e[1], e[4]) if delayed else (e[3], e[0] or e[4])
            if not name:
                return
            yield self.text(name).lower(), list(self.thunks(names))
            o += step


def stem(dll):
    return dll[:-4] if dll.endswith((".dll", ".drv", ".exe")) else dll


def verdict(dll, fn, v, since, mine, sdk):
    """読めない理由。読めるなら None"""
    s = stem(dll)
    if dll in mine:
        return None
    if s.startswith(("api-ms-win-crt-",)) or s in REDIST:
        return None if v >= 510 else "再頒布パッケージが入らない OS"
    if s.startswith(("api-ms-", "ext-ms-")):
        return "DLL がない"
    if s in DLLS and DLLS[s] > v:
        return "DLL がない"
    if s not in DLLS and s not in OLD and s not in DIRECTX9:
        return "調べていない DLL" if s else "DLL の名前が空 (.lib の作り方の間違い)"
    return "関数がない" if max(since.get((s, fn), 0), sdk.get(fn, 0)) > v else None


def main(argv):
    args = [a for a in argv if not a.startswith("--")]
    listing, want = "--list" in argv, list(OSES)
    if "--os" in argv:
        want = [argv[argv.index("--os") + 1]]
        args.remove(want[0])
    have = None
    if "--exports" in argv:
        e = argv[argv.index("--exports") + 1]
        args.remove(e)
        have, want = load_exports(e), ["実機"]
    if not args:
        print("使い方: check_imports.py [--os 2000|XP|XPx64] [--exports legacy-exports.txt] [--list] <exe か DLL>...")
        return 2
    (since, sections), bad = load_since(), 0
    wanted = set()
    for path in args if have is None and "--no-sdk" not in argv else []:
        try:
            wanted |= {f for late in (False, True) for d, fs in Pe(path).imports(late) for f in fs if not f.startswith("#") and stem(d) not in ("msvcrt",)}
        except (OSError, ValueError, struct.error):
            pass
    sdk = sdk_since(wanted) if wanted else {}
    for path in args:
        try:
            pe = Pe(path)
        except (ValueError, struct.error) as e:
            print(f"{path}: 読めません ({e})")
            bad += 1
            continue
        here = {n.lower() for n in os.listdir(os.path.dirname(os.path.abspath(path)))}
        bits = {0x14C: "32 ビット", 0x8664: "64 ビット"}.get(pe.machine, hex(pe.machine))
        print(f"{os.path.basename(path)}: {bits}・サブシステム {pe.subsystem[0]}.{pe.subsystem[1]}・OS {pe.os[0]}.{pe.os[1]}")
        pairs = [(d, f, late) for late in (False, True) for d, fs in pe.imports(late) for f in fs]
        if listing:
            for d, f, late in pairs:
                print(f"    {d} {f}{' (遅延)' if late else ''}")
        # 番号だけで指す関数は、名前が分からない
        numbered = sorted({f"{d} {f}" for d, f, _ in pairs if d not in here and f.startswith("#") and (stem(d), f) not in since and not (stem(d) == "ws2_32" and int(f[1:]) in WINSOCK)})
        # 遅延読み込みは、呼ぶまで探さないので、足りなくても始まる。呼んだ所で落ちるので、知らせておく
        lazy = sorted({f"{d} {f}" for d, f, late in pairs if late and have is None and any(verdict(d, f, OSES[o], since, here, sdk) for o in want)})
        if lazy:
            print(f"  遅延読み込みで、ない OS があるもの (呼ぶと落ちる): {', '.join(lazy[:12])}{' ...' if len(lazy) > 12 else ''}")
        # 全部の歴史が分かっている DLL のほかは、表にも SDK のヘッダーにもない関数があれば、そう言う (SDK がなければ、表に節のない DLL だけ)
        known = WHOLE if sdk else WHOLE | sections
        unknown = sorted({f"{d} {f}" for d, f, _ in pairs if have is None and d not in here and stem(d) not in known and (stem(d), f) not in since and f not in sdk and not f.startswith("#")})
        unknown += numbered
        if unknown:
            print(f"  未確認 (どの版からあるか分からない。資料で確かめて、api_since.txt に足す): {', '.join(unknown[:12])}{' ...' if len(unknown) > 12 else ''}")
            bad += 1
        for name in want:
            v, why = OSES.get(name, 9999), []
            if pe.machine == 0x8664 and name not in ("XPx64", "実機"):
                why.append("64 ビットのプログラムは動かない")
            # XP までの Windows のための決まり (load_config.py)
            if pe.machine == 0x14C and name != "実機" and pe.directory(10)[0] and pe.directory(10)[1] != 64:
                why.append(f"Load Configuration の大きさが 64 でない ({pe.directory(10)[1]}。load_config.py で直す)")
            # 「5.01」は (5, 1) で入っている
            if pe.subsystem[0] * 100 + pe.subsystem[1] * 10 > v:
                why.append(f"サブシステムのバージョンが新しい ({pe.subsystem[0]}.{pe.subsystem[1]})")
            missing = {}
            for d, f, late in pairs:
                if have is None:
                    r = verdict(d, f, v, since, here, sdk)
                elif d in here or d in have and (f in have[d] or f.startswith("#")):
                    r = None
                else:
                    r = "関数がない" if d in have else "DLL がない"
                if r and not late:
                    missing.setdefault((d, r), []).append(f)
            for (d, r), fs in sorted(missing.items()):
                why.append(f"{d}: {r} ({len(fs)}): {', '.join(sorted(fs)[:12])}{' ...' if len(fs) > 12 else ''}")
            print(f"  {name}: {'読み込めない' if why else '読み込めるはず (未確認のものを除く)' if unknown else '読み込めるはず'}")
            for w in why:
                print(f"    - {w}")
            bad += bool(why)
    return 1 if bad else 0


if __name__ == "__main__":
    sys.stdout.reconfigure(encoding="utf-8")
    sys.exit(main(sys.argv[1:]))
