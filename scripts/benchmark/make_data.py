"""ベンチマークの素材 (data フォルダ) を、4 台分の元の映像から作る。

    py -I -X utf8 scripts/benchmark/make_data.py <元の映像のフォルダ> [--out target/bench_data] [--start 秒] [--length 20] [--version 1] [--credit 文] [--provisional]

- 元の映像は cam1〜cam4 (.mov .mkv .mp4)。条件は docs/BENCHMARK_FOOTAGE.md
- 4 本の録画の開始のずれは音声で調べる (lemonteavideo-cli sync)。--start は 4 本に共通の時間軸で使い始める時刻 (省略: 全部がそろった所)
- 2K・2.5K・4K・8K に縮めて、HEVC 8-bit 4:2:0・BT.709・リミテッドレンジ・60 fps、音声は Opus 192 kbps の .mkv にする (元がフルレンジ・4:4:4 でもよい)
- 同期のテストのため、できたファイルの開始はカメラごとに少しずらす (LEAD)
- プロキシは 8K から lemonteavideo-cli proxy で作る (どのモードでも同じものを使う)
- 出力先に data.json があるときは止まる (上書きしない)
"""

import argparse
import json
import re
import shutil
import subprocess
import sys
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
FF = ROOT / "deps/ffmpeg/bin"
CLI = ROOT / "target/release/lemonteavideo-cli.exe"
# 解像度と映像のビットレート (Mbps)。4 本 20 秒で全部合わせて約 1.5 GB (GitHub のリリースの 1 ファイルの上限 2 GB に収める)
MODES = {"2K": (1920, 1080, 12), "2.5K": (2560, 1440, 18), "4K": (3840, 2160, 35), "8K": (7680, 4320, 80)}
# 共通の開始から、それぞれのカメラの録画が始まるまで (秒。60 fps の目盛り)
LEAD = [0.0, 0.7, 1.4, 0.35]
# 切り出しを始める位置を早める秒数。同期のずれの端数で開始がコマの時刻をわずかに過ぎると、先頭の 1 コマが欠ける。4 台とも同じだけ早めるので、ずれは変わらない
EARLY = 0.002


def run(args, **kw):
    r = subprocess.run([str(a) for a in args], capture_output=True, text=True, encoding="utf-8", errors="replace", **kw)
    if r.returncode != 0:
        sys.exit(f"失敗 ({r.returncode}): {' '.join(map(str, args))}\n{r.stdout[-2000:]}\n{r.stderr[-4000:]}")
    return r.stdout


def probe(p):
    s = json.loads(run([FF / "ffprobe.exe", "-v", "error", "-show_streams", "-show_format", "-of", "json", p]))
    v = next(x for x in s["streams"] if x["codec_type"] == "video")
    return v, any(x["codec_type"] == "audio" for x in s["streams"]), float(s["format"]["duration"])


def main():
    a = argparse.ArgumentParser()
    a.add_argument("src", type=Path)
    a.add_argument("--out", type=Path, default=ROOT / "target/bench_data")
    a.add_argument("--start", type=float)
    a.add_argument("--length", type=float, default=20.0)
    a.add_argument("--version", default="1")
    a.add_argument("--credit", default="")
    a.add_argument("--provisional", action="store_true")
    a = a.parse_args()
    if (a.out / "data.json").exists():
        sys.exit(f"もうあります (上書きしません): {a.out}")
    cams = []
    for i in range(1, 5):
        f = [p for e in ("mov", "mkv", "mp4") if (p := a.src / f"cam{i}.{e}").exists()]
        if not f:
            sys.exit(f"cam{i} がありません: {a.src}")
        cams.append(f[0])
    info = [probe(c) for c in cams]
    for c, (v, audio, dur) in zip(cams, info):
        full = v.get("color_range") == "pc"
        print(f"{c.name}: {v['codec_name']} {v['width']}x{v['height']} {v['r_frame_rate']} {v['pix_fmt']} {'フル' if full else 'リミテッド'}レンジ {dur:.2f} 秒", flush=True)
        if not audio:
            sys.exit(f"{c.name} に音声がありません (同期に使います)")
        if v["width"] * 9 != v["height"] * 16:
            sys.exit(f"{c.name} が 16:9 ではありません")
        if v["width"] < 7680:
            print("  注意: 8K より小さいので、8K の素材は引き伸ばしになります")
        if v["r_frame_rate"] not in ("60/1", "60000/1001"):
            print("  注意: 60 fps ではありません")
        if "color_range" not in v:
            print("  注意: レンジの情報がありません (リミテッドとして扱います)")
    off = [float(x) for x in re.findall(r"^\s*(-?[\d.]+) s\s+confidence", run([CLI, "sync", *cams]), re.M)]
    if len(off) != 4:
        sys.exit("音声で同期できません")
    print("ずれ:", off)
    # カメラ i のファイルの t 秒は、共通の時間軸の off[i] + t
    start = a.start if a.start is not None else max(o - l for o, l in zip(off, LEAD))
    for c, o, l, (_, _, dur) in zip(cams, off, LEAD, info):
        ss = start + l - o
        if ss < -0.001 or ss + a.length > dur + 0.02:
            sys.exit(f"{c.name}: 範囲の外 ({ss:.2f}〜{ss + a.length:.2f} 秒 / {dur:.2f} 秒)。--start か --length を変えてください")

    for m in MODES:
        (a.out / m).mkdir(parents=True, exist_ok=True)

    def convert(i, c, o, l):
        ss = max(0.0, start + l - o - EARLY)
        n = len(MODES)
        # 1 回デコードして 4 つの解像度に縮める
        fc = f"[0:v:0]fps=60,split={n}" + "".join(f"[s{k}]" for k in range(n))
        outs = []
        for k, (m, (w, h, mbps)) in enumerate(MODES.items()):
            fc += f";[s{k}]scale={w}:{h}:flags=lanczos+accurate_rnd:out_color_matrix=bt709:out_range=tv,format=yuv420p,setparams=range=tv:color_primaries=bt709:color_trc=bt709:colorspace=bt709[v{k}]"
            outs += ["-map", f"[v{k}]", "-map", "0:a:0", "-t", a.length, "-c:v", "hevc_nvenc", "-preset", "p7", "-tune", "hq", "-profile:v", "main", "-rc", "vbr", "-multipass", "fullres",
                     "-b:v", f"{mbps}M", "-maxrate", f"{mbps * 3 // 2}M", "-bufsize", f"{mbps * 2}M", "-g", "60", "-bf", "3", "-spatial-aq", "1",
                     "-c:a", "libopus", "-b:a", "192k", "-ar", "48000", "-ac", "2", "-map_metadata", "-1", "-map_chapters", "-1", a.out / m / f"cam{i + 1}.mkv"]
        print(f"cam{i + 1} を変換しています (開始 {ss:.3f} 秒)", flush=True)
        run([FF / "ffmpeg.exe", "-v", "error", "-y", "-ss", f"{ss:.6f}", "-i", c, "-filter_complex", fc, *outs])

    # 2 台ずつ同時に (NVENC は 1 台で 4 本、合わせて 8 本まで)
    with ThreadPoolExecutor(2) as ex:
        list(ex.map(convert, range(4), cams, off, LEAD))
    print("プロキシを作っています", flush=True)
    run([CLI, "proxy", "--force", "--resolution", "720", "--audio", "compressed", *[a.out / "8K" / f"cam{i}.mkv" for i in range(1, 5)]])
    (a.out / "proxies").mkdir(exist_ok=True)
    for i in range(1, 5):
        shutil.move(a.out / "8K/Proxies" / f"cam{i}_Proxy.mkv", a.out / "proxies" / f"cam{i}_Proxy.mkv")
    (a.out / "8K/Proxies").rmdir()

    # できたものを確かめる
    for m, (w, h, _) in MODES.items():
        for i in range(1, 5):
            v, audio, dur = probe(a.out / m / f"cam{i}.mkv")
            got = (v["width"], v["height"], v["pix_fmt"], v["r_frame_rate"], v.get("color_range"), v.get("color_space"), audio)
            if got != (w, h, "yuv420p", "60/1", "tv", "bt709", True) or abs(dur - a.length) > 0.1:
                sys.exit(f"{m}/cam{i}.mkv が思った形ではありません: {got} {dur}")
            n = int(run([FF / "ffprobe.exe", "-v", "error", "-select_streams", "v:0", "-count_packets", "-show_entries", "stream=nb_read_packets", "-of", "csv=p=0", a.out / m / f"cam{i}.mkv"]).strip().strip(","))
            if n != round(a.length * 60) or abs(float(v["start_time"])) > 0.001:
                sys.exit(f"{m}/cam{i}.mkv のコマが足りません: {n} コマ、開始 {v['start_time']} 秒")
    data = {"version": a.version, "provisional": a.provisional, "credit": a.credit, "duration": a.length,
            "cams": [{"file": f"cam{i + 1}.mkv", "proxy": f"cam{i + 1}_Proxy.mkv", "offset": LEAD[i]} for i in range(4)]}
    (a.out / "data.json").write_text(json.dumps(data, ensure_ascii=False, indent=2) + "\n", encoding="utf-8", newline="\n")
    size = sum(p.stat().st_size for p in a.out.rglob("*") if p.is_file())
    print(f"できました: {a.out} ({size / 1e6:.0f} MB)")


main()
