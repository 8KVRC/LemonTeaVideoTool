# テストキットの音声編集の試験に使う、100 トラックの曲を作る (make_package.ps1 から呼ぶ)。
#   py make_song.py <media フォルダ>
# できるもの: song_100.ltvsong  音声のトラック 50 本 (master.wav) と楽器のトラック 50 本 (GM の音色と内蔵のシンセ)、バス 4 本。1 分。
# 全部のトラックにイコライザーとコンプレッサーを掛ける。計算の重さを見るためのもので、マスターは音が聞こえない大きさまで下げておく。
import json
import sys
from pathlib import Path

media = Path(sys.argv[1])
TICKS = 3840  # 四分音符
BARS = 30  # 120 BPM・4/4 で 60 秒
SYNTHS = ["soft_lead", "super_saw"]
buses = [("t1", "リズム"), ("t2", "楽器"), ("t3", "歌"), ("t4", "リバーブ")]


def fx(i, kind, **values):
    return {"id": i, "kind": kind, **({"values": values} if values else {})}


def channel(i, inserts):
    return {"gain_db": -14.0, "pan": (i % 9) * 20.0 - 80.0, "inserts": inserts, "sends": [{"to": "t4", "gain_db": -18.0}], "output": buses[i % 3][0]}


tracks = [{"id": b, "name": f"{n} (バス)", "kind": "bus", "channel": {"inserts": [fx(1, "reverb", mix=100.0)] if b == "t4" else [fx(1, "eq"), fx(2, "comp")]}} for b, n in buses]
n = 100
for i in range(100):
    inserts = [fx(1, "eq", cut_lo=60.0, b2_db=2.0, hi_db=1.0), fx(2, "comp")]
    tid = f"t{n}"
    n += 1
    if i % 2 == 0:
        clips = []
        for k in range(2):
            clips.append({"id": f"c{n}", "at": k * 60 * TICKS, "audio": {"media": "m1", "from": 0.0, "secs": 30.0, "stretch": "music"}})
            n += 1
        tracks.append({"id": tid, "name": f"{i + 1:03} 音声", "kind": "audio", "clips": clips, "channel": channel(i, inserts)})
        continue
    drums = i % 16 == 3
    if i % 4 == 1:
        source = {"type": "synth", "preset": SYNTHS[i // 4 % len(SYNTHS)]}
    else:
        source = {"type": "gm", "program": 0 if drums else i * 11 % 120, **({"drums": True} if drums else {})}
    notes = []
    for k in range(BARS * 8):
        at = k * TICKS // 2
        notes.append([k + 1, at, TICKS // 4, [36, 42, 38, 42][k % 4], 100] if drums else [k + 1, at, TICKS * 3 // 8, 40 + (i * 3 + k * 5) % 36, 80])
    tracks.append({"id": tid, "name": f"{i + 1:03} 音源", "kind": "notes", "source": source, "clips": [{"id": f"c{n}", "at": 0, "notes": {"len": BARS * 4 * TICKS, "list": notes}}], "channel": channel(i, inserts)})
    n += 1
song = {
    "format": "lemonteavideo.song", "schema_version": 1, "app_version": "1.0.3", "name": "song_100", "next_id": n,
    "settings": {"sample_rate": 48000, "tail": 2.0, "tuning": 440.0},
    "tempo": [{"at": 0, "bpm": 120.0}], "meter": [{"bar": 0, "num": 4, "den": 4}], "keys": [{"at": 0, "tonic": 0, "scale": "major"}],
    "media": [{"id": "m1", "path": "master.wav", "relative_path": "master.wav", "secs": 30.0, "rate": 48000, "channels": 1}],
    "tracks": tracks, "master": {"gain_db": -96.0, "inserts": [fx(1, "limiter")]},
    "cue": {"gain_db": 0.0, "click": {"on": False, "gain_db": -6.0, "accent": True, "count_in": 1, "divide": 1}},
}
(media / "song_100.ltvsong").write_text(json.dumps(song, ensure_ascii=False), encoding="utf-8")
print("song_100.ltvsong: できました")
