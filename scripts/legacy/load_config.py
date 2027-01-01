#!/usr/bin/env python3
# 32 ビットの exe の「読み込みの設定」(Load Configuration) の大きさを、XP 以前の決まりの 64 にする (build.ps1 が、組んだあとに呼ぶ)。
#
#   py -I scripts/legacy/load_config.py a.exe b.exe ...
#
# Microsoft の資料 (IMAGE_LOAD_CONFIG_DIRECTORY) では、32 ビットの exe の表に書く大きさは、XP までの Windows のために 64 でなければならない。
# Microsoft のリンカーはそう書くが、ここで使っている rust-lld は、中身の本当の大きさ (192) を書く。
# 新しい Windows は、中身の頭に書いてある大きさの方を見るので、影響しない。
import struct
import sys

SIZE = 64


def entry(b):
    """表の「大きさ」の場所。32 ビットでないか、読み込みの設定がなければ None"""
    pe = struct.unpack_from("<I", b, 0x3C)[0]
    if b[pe:pe + 4] != b"PE\0\0" or struct.unpack_from("<H", b, pe + 24)[0] != 0x10B:
        return None
    at = pe + 24 + 96 + 8 * 10
    return at + 4 if struct.unpack_from("<I", b, at)[0] else None


def main(paths):
    for path in paths:
        with open(path, "r+b") as f:
            head = f.read(4096)
            at = entry(head)
            if at and struct.unpack_from("<I", head, at)[0] != SIZE:
                f.seek(at)
                f.write(struct.pack("<I", SIZE))


if __name__ == "__main__":
    main(sys.argv[1:])
