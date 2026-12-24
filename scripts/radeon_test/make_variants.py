# テストキットの compose_test.ltvproj から、色拡張・HDR を確かめる版のプロジェクトを作る (make_package.ps1 から呼ぶ)。
#   py make_variants.py <media フォルダ>
# できるもの (同じフォルダに。素材は compose_test.ltvproj と同じ相対パス):
#   compose_color.ltvproj  色拡張オン・10-bit。カメラのクリップに色補正 (GPU は Rgba32Float の合成になる)
#   compose_hdr.ltvproj    BT.2020 PQ (HDR10)・10-bit。ロゴの画像と文字 (明るさ 1000 nits) を HDR に変換して重ねる
#   layers4.ltvproj        8K のカメラ 4 本を 4 つの層に重ねる (4 分割で全部見える)。CPU の使い分けで、層の数だけデコーダーが動くときを測る
#   compose_fx.ltvproj     色拡張・編集拡張オン・10-bit。カメラのクリップに色相環・トーンカーブ・3D LUT (grade_test.cube) の色補正と、
#                          映像のエフェクト (グロー・ブラー・グラデーションマップ・色ずれ・レンズ・走査線など) を掛ける。
#                          LUT のパスは "__MEDIA__/grade_test.cube" と書いておき、run_test.ps1 が展開した場所の絶対パスに置き換える
import json
import sys
from pathlib import Path

media = Path(sys.argv[1])
src = json.loads((media / "compose_test.ltvproj").read_text(encoding="utf-8"))
# タイムラインの一覧の鍵 (以前のファイルは "sequences"。アプリはどちらも読み、"timelines" で保存する)
TL = "timelines" if "timelines" in src else "sequences"


def timeline(p):
    return next(s for s in p[TL] if s["kind"] == "timeline")


def write(p, name):
    (media / name).write_text(json.dumps(p, ensure_ascii=False, indent=2), encoding="utf-8")


# 色拡張 + 10-bit + 色補正
p = json.loads(json.dumps(src))
t = timeline(p)
t["settings"]["color_extended"] = True
t["settings"]["bit_depth"] = "10"
grades = [
    {"exposure": 0.5, "contrast": 20.0, "saturation": 30.0, "temperature": 25.0, "tint": -10.0},
    {"exposure": -0.3, "contrast": -15.0, "saturation": -40.0, "temperature": -30.0, "tint": 15.0},
]
n = 0
for tr in t["tracks"]:
    if tr["kind"] != "video":
        continue
    for c in tr["clips"]:
        if c["source"].get("type") in ("timeline", "sequence"):
            c["color"] = grades[n % len(grades)]
            n += 1
if n == 0:
    sys.exit("色補正を付けるクリップがありません")
p["name"] = "compose_color"
write(p, "compose_color.ltvproj")

# HDR (PQ) + 10-bit、文字の明るさ 1000 nits
p = json.loads(json.dumps(src))
t = timeline(p)
t["settings"]["color_space"] = "bt2020_pq"
t["settings"]["bit_depth"] = "10"
texts = 0
for tr in t["tracks"]:
    for c in tr["clips"]:
        if c["source"].get("type") == "text":
            c["source"]["style"]["brightness"] = 1000.0
            texts += 1
if texts == 0:
    sys.exit("文字のクリップがありません")
p["name"] = "compose_hdr"
write(p, "compose_hdr.ltvproj")
# 8K のカメラ 4 本を 4 つの層に (それぞれ 1/4 の大きさで 4 分割に置く)。0〜10 秒
cams = [m for m in src["media"] if (m.get("info") or {}).get("video", {}).get("width", 0) >= 7680][:4]
if len(cams) < 4:
    sys.exit("8K のカメラの素材が 4 本ありません")
p = json.loads(json.dumps(src))
p["media"] = json.loads(json.dumps(cams))
pos = [(-960, -540), (960, -540), (-960, 540), (960, 540)]
tracks = []
for i, m in enumerate(cams):
    x, y = pos[i]
    tracks.append({"id": f"lt{i}", "kind": "video", "name": f"V{i + 1}", "clips": [{"id": f"lc{i}", "source": {"type": "media", "media_id": m["id"]}, "start": "0", "source_in": "0", "duration": "10", "transform": {"x": float(x), "y": float(y), "scale": 0.25, "rotation_deg": 0.0, "opacity": 1.0}}]})
p[TL] = [{"id": "ls1", "name": "4 層", "kind": "timeline", "settings": timeline(src)["settings"], "tracks": tracks, "markers": []}]
p["name"] = "layers4"
write(p, "layers4.ltvproj")
print("compose_color.ltvproj / compose_hdr.ltvproj / layers4.ltvproj: できました")

# 色補正 (色相環・トーンカーブ・3D LUT) + 映像のエフェクト。色拡張・編集拡張オン、10-bit
cube = media / "grade_test.cube"
N = 17
lines = ["TITLE \"grade_test\"", f"LUT_3D_SIZE {N}"]
for b in range(N):
    for g in range(N):
        for r in range(N):
            R, G, B = r / (N - 1), g / (N - 1), b / (N - 1)
            # 暖色寄り・影を青に (ティール・オレンジ風)。0〜1 に収める
            lines.append(f"{min(1.0, R * 1.05 + 0.02):.6f} {G * 0.98 + 0.01:.6f} {min(1.0, B * 0.85 + 0.08 * (1 - G)):.6f}")
cube.write_text("\n".join(lines) + "\n", encoding="ascii")
p = json.loads(json.dumps(src))
t = timeline(p)
t["settings"]["color_extended"] = True
t["settings"]["edit_extended"] = True
t["settings"]["bit_depth"] = "10"
fx_sets = [
    [{"id": 1, "kind": "glow", "values": {"threshold": 55.0, "radius": 24.0, "intensity": 80.0}},
     {"id": 2, "kind": "rgb_split", "values": {"length": 6.0, "angle": 30.0}},
     {"id": 3, "kind": "scanlines", "values": {"spacing": 6.0, "thickness": 40.0, "amount": 35.0}}],
    [{"id": 1, "kind": "gradient_map", "values": {"amount": 45.0}},
     {"id": 2, "kind": "lens", "values": {"strength": 18.0}},
     {"id": 3, "kind": "directional_blur", "values": {"length": 12.0, "angle": 20.0}}],
    [{"id": 1, "kind": "blur", "values": {"radius": 4.0}},
     {"id": 2, "kind": "posterize", "values": {"levels": 6.0}},
     {"id": 3, "kind": "sharpen", "values": {"amount": 40.0, "radius": 2.0}}],
]
grade = {
    "exposure": 0.2, "contrast": 10.0, "saturation": 15.0,
    "wheels": {"lift": {"cb": 12.0, "cr": -6.0, "luma": -4.0}, "gamma": {"cb": -4.0, "cr": 3.0}, "gain": {"cb": -8.0, "cr": 6.0, "luma": 5.0}},
    "curves": {"luma": [[0.0, 0.03], [0.25, 0.2], [0.75, 0.82], [1.0, 0.97]], "red": [[0.0, 0.0], [0.5, 0.54], [1.0, 1.0]]},
    "lut": {"path": "__MEDIA__/grade_test.cube", "strength": 70.0},
}
n = 0
for tr in t["tracks"]:
    if tr["kind"] != "video":
        continue
    for c in tr["clips"]:
        if c["source"].get("type") in ("timeline", "sequence", "media"):
            c["color"] = grade
            c["effects"] = fx_sets[n % len(fx_sets)]
            n += 1
if n == 0:
    sys.exit("エフェクトを付けるクリップがありません")
p["name"] = "compose_fx"
write(p, "compose_fx.ltvproj")
print("compose_fx.ltvproj / grade_test.cube: できました")
