# テストキットの compose_test.ltvproj から、色拡張・HDR・新しい機能を確かめる版のプロジェクトを作る (make_package.ps1 から呼ぶ)。
#   py make_variants.py <media フォルダ> [<lemonteavideo-cli.exe>]    (exe を渡したときだけ、compose_new と compose_vr も作る)
# できるもの (同じフォルダに。素材は compose_test.ltvproj と同じ相対パス):
#   compose_color.ltvproj  色拡張オン・10-bit。カメラのクリップに色補正 (GPU は Rgba32Float の合成になる)
#   compose_hdr.ltvproj    BT.2020 PQ (HDR10)・10-bit。ロゴの画像と文字 (明るさ 1000 nits) を HDR に変換して重ねる
#   layers4.ltvproj        8K のカメラ 4 本を 4 つの層に重ねる (4 分割で全部見える)。CPU の使い分けで、層の数だけデコーダーが動くときを測る
#   compose_fx.ltvproj     色拡張・編集拡張オン・10-bit。カメラのクリップに色相環・トーンカーブ・3D LUT (grade_test.cube) の色補正と、
#                          映像のエフェクト (グロー・ブラー・グラデーションマップ・色ずれ・レンズ・走査線など) を掛ける。
#                          LUT のパスは "__MEDIA__/grade_test.cube" と書いておき、run_test.ps1 が展開した場所の絶対パスに置き換える
#   compose_new.ltvproj    トランジションの全種 (自作のものも)・文字の出し方と消し方の全種・アニメーション・VR から普通の画面への切り出しを、順に並べる
#   compose_vr.ltvproj     360 度の VR のタイムライン (7680x3840)。向きを変えた VR の映像に、空間に置いた文字とトランジション
#                          (この 2 つは、360 度の試験用の動画 vr360.mp4 を使う)
import json
import subprocess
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

# 新しい機能: トランジションの全種・文字の出し方と消し方の全種・アニメーション・VR の切り出し
if len(sys.argv) < 3:
    sys.exit(0)
FIXTURES = Path(__file__).resolve().parents[2] / "crates/lemonteavideo-core/tests/fixtures/animation"
KINDS = """cross_dissolve dip_to_black dip_to_white wipe_right wipe_left wipe_down wipe_up push_left push_right glass_shatter shooting_star cat hearts
paw_prints sakura glitter bubbles fireworks ribbons snow_crystals music_notes rainbow penlights kaleidoscope magic_circle watercolor page_turn curtain
zipper puzzle lemon orange apple grapes pineapple peach cherries carrot""".split()
SHOWS = 25  # 文字の出し方・消し方の種類の数 (core の effects::TEXT_SHOWS)
STEP, CUT = 90, 100  # トランジション 1 つの長さ (1/100 秒)


def sec(n):
    return f"{n}/{CUT}"


def media_item(name, mid, **more):
    out = subprocess.run([sys.argv[2], "probe", str(media / name)], capture_output=True, encoding="utf-8", check=True).stdout
    return {"id": mid, "path": name, "relative_path": name, "info": json.loads(out)["info"], **more}


lemon = json.loads((FIXTURES / "lemon.json").read_text(encoding="utf-8"))
lemon["id"] = "an_lemon"
# 自作のトランジション: 丸い窓が広がって、次の映像になる
circle = "M -100 0 A 100 100 0 0 1 100 0 A 100 100 0 0 1 -100 0 Z"
own = {"id": "an_own", "name": "丸く開く", "kind": "transition", "width": 1920, "height": 1080, "frame_rate": "60", "root": "main", "symbols": [
    {"id": "main", "name": "main", "length": 60, "layers": [
        {"id": "from", "cels": [{"at": 0, "items": [{"type": "input", "which": "from"}]}]},
        {"id": "window", "cels": [
            {"at": 0, "tween": {"ease": "in_out"}, "items": [{"id": "w", "type": "path", "d": circle, "fill": "#000000", "x": 960, "y": 540, "scale_x": 0.01, "scale_y": 0.01}]},
            {"at": 59, "items": [{"id": "w", "type": "path", "d": circle, "fill": "#000000", "x": 960, "y": 540, "scale_x": 12, "scale_y": 12}]}]},
        {"id": "to", "mask": "window", "cels": [{"at": 0, "items": [{"type": "input", "which": "to"}]}]}]}]}
vr = media_item("vr360.mp4", "vr1", vr="360")
p = json.loads(json.dumps(src))
p["media"] = json.loads(json.dumps(cams)) + [vr]
p["animations"] = [lemon, own]
settings = {**timeline(src)["settings"], "edit_extended": True}
clips, texts, kinds = [], [], KINDS + [{"animation": "an_own"}]
for i in range(len(kinds) + 1):
    c = {"id": f"n{i}", "source": {"type": "media", "media_id": cams[i % 4]["id"]}, "start": sec(i * STEP), "source_in": sec(100 + i * 37 % 800), "duration": sec(STEP)}
    if i:
        c["transition_in"] = {"kind": kinds[i - 1], "duration": "7/10"}
    clips.append(c)
end = (len(kinds) + 1) * STEP
for i in range(SHOWS):
    fx = {"id": 1, "kind": "text_show", "values": {"show_in": i + 1.0, "show_out": i + 1.0, "in_secs": 0.6, "out_secs": 0.5}}
    texts.append({"id": f"t{i}", "source": {"type": "text", "text": f"文字 {i + 1}\nLemonTea", "style": {"size": 220.0, "color": "#FFF4A0", "outline_color": "#202060", "outline_width": 12.0, "align": "center", "x": 0.0, "y": 560.0, "line_height": 1.25}},
                  "start": sec(i * 130), "source_in": "0", "duration": sec(130), "effects": [fx]})
clips.append({"id": "vrc", "source": {"type": "media", "media_id": "vr1"}, "start": sec(end), "source_in": "0", "duration": "3", "transition_in": {"kind": "sakura", "duration": "7/10"}, "vr": {"kind": "360", "yaw": 40.0, "pitch": -12.0, "roll": 5.0, "fov": 95.0}})
anim = {"id": "anc", "source": {"type": "animation", "animation_id": "an_lemon"}, "start": "0", "source_in": "0", "duration": sec(end), "transform": {"x": -1200.0, "y": -650.0, "scale": 0.6, "rotation_deg": 0.0, "opacity": 0.95}}
p[TL] = [{"id": "ns1", "name": "新しい機能", "kind": "timeline", "settings": settings, "tracks": [
    {"id": "nt1", "kind": "video", "name": "V1", "clips": clips}, {"id": "nt2", "kind": "video", "name": "V2", "clips": [anim]}, {"id": "nt3", "kind": "video", "name": "V3", "clips": texts}], "markers": []}]
p["name"] = "compose_new"
write(p, "compose_new.ltvproj")

p = json.loads(json.dumps(src))
p["media"] = [vr]
view = {"kind": "360", "yaw": 30.0, "pitch": 8.0, "roll": -6.0}
clips = [{"id": f"v{i}", "source": {"type": "media", "media_id": "vr1"}, "start": str(2 * i), "source_in": str(2 * i), "duration": "2", "vr": {**view, "yaw": 30.0 + 80.0 * i}} for i in range(2)]
clips[1]["transition_in"] = {"kind": "hearts", "duration": "1"}
# 1 文字が約 3.5 度 (頭を向けて見える 100 度ほどの範囲の中で、読みやすい大きさ。平らに広げた全体の絵では小さく見える)
text = {"id": "vt", "source": {"type": "text", "text": "VR の文字", "style": {"size": 400.0, "color": "#FFFFFF", "outline_color": "#C03060", "outline_width": 20.0, "align": "center", "x": 0.0, "y": 0.0, "line_height": 1.25}}, "start": "0", "source_in": "0", "duration": "4",
        "vr": {"kind": "flat", "yaw": 20.0, "pitch": 5.0, "fov": 60.0, "distance": 1.5}}
p[TL] = [{"id": "vs1", "name": "VR", "kind": "timeline", "settings": {"width": 7680, "height": 3840, "frame_rate": "30", "sample_rate": 48000, "vr": "360"}, "tracks": [
    {"id": "vt1", "kind": "video", "name": "V1", "clips": clips}, {"id": "vt2", "kind": "video", "name": "V2", "clips": [text]}], "markers": []}]
p["name"] = "compose_vr"
write(p, "compose_vr.ltvproj")
print(f"compose_new.ltvproj ({end / CUT + 3:.1f} 秒) / compose_vr.ltvproj: できました")
