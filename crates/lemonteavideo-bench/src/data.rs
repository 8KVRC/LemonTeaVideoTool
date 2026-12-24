//! ベンチマークの素材（`data` フォルダ）と、テストごとのプロジェクト。
//!
//! 素材は 4 台のカメラ x 4 つの解像度で、`scripts/benchmark/make_data.py` が作る。`data.json` に、カメラごとの
//! 録画の開始のずれ（`offset`。4 本に共通の時間軸で、そのファイルの 0 秒が置かれる時刻）が入っている

use anyhow::{Context, Result, bail};
use lemonteavideo_core::Project;
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// 解像度のモード
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    K2,
    K2_5,
    K4,
    K8,
}

impl Mode {
    pub const ALL: [Mode; 4] = [Mode::K2, Mode::K2_5, Mode::K4, Mode::K8];

    /// 画面の表記。素材のフォルダの名前も同じ
    pub fn label(self) -> &'static str {
        ["2K", "2.5K", "4K", "8K"][self as usize]
    }

    pub fn size(self) -> (u32, u32) {
        [(1920, 1080), (2560, 1440), (3840, 2160), (7680, 4320)][self as usize]
    }
}

#[derive(Deserialize, Clone, Debug)]
pub struct Cam {
    pub file: String,
    pub proxy: String,
    pub offset: f64,
}

#[derive(Deserialize, Clone, Debug)]
pub struct Manifest {
    /// 素材の版（素材を替えたら変える。点数は同じ版どうしで比べる）
    pub version: String,
    /// 仮の素材（点数は参考）
    #[serde(default)]
    pub provisional: bool,
    /// 画面に出すクレジット（日本語。出すときは `credit()`）
    #[serde(default)]
    credit: String,
    pub duration: f64,
    pub cams: Vec<Cam>,
}

impl Manifest {
    /// 画面と結果カードに出すクレジット。「見出し: 名前」を空白 2 つでつないだもので、見出しだけを今の言語にする（名前は元の表記のまま）
    pub fn credit(&self) -> String {
        /// 素材の版 1 の見出しのうち、訳すもの (BGM はどの言語でもそのまま)
        const _LABEL: &str = nt!("アバター");
        let part = |p: &str| match p.split_once(": ") {
            Some((label, name)) => format!("{}: {name}", lemonteavideo_i18n::tr(label)),
            None => p.to_string(),
        };
        self.credit.split("  ").map(part).collect::<Vec<_>>().join("  ")
    }
}

#[derive(Clone, Debug)]
pub struct Data {
    pub dir: PathBuf,
    pub manifest: Manifest,
}

impl Data {
    /// exe と同じ場所の `data`。開発中はリポジトリの `target/bench_data`
    pub fn find() -> Result<Data> {
        let exe = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join("data")));
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/bench_data");
        let env = std::env::var_os("LEMONTEAVIDEO_BENCH_DATA").map(PathBuf::from);
        let dir = env.into_iter().chain(exe).chain([repo]).find(|d| d.join("data.json").is_file()).context(tr!("素材のフォルダ (data) が見つかりません。7z をすべて展開してから起動してください"))?;
        let dir = std::path::absolute(&dir)?;
        let manifest: Manifest = serde_json::from_str(&std::fs::read_to_string(dir.join("data.json"))?).context("data.json")?;
        if manifest.cams.len() != 4 {
            bail!("data.json: cams");
        }
        Ok(Data { dir, manifest })
    }

    pub fn video(&self, m: Mode, cam: usize) -> PathBuf {
        self.dir.join(m.label()).join(&self.manifest.cams[cam].file)
    }

    pub fn proxy(&self, cam: usize) -> PathBuf {
        self.dir.join("proxies").join(&self.manifest.cams[cam].proxy)
    }

    /// そのモードに要るファイルで、ないもの
    pub fn missing(&self, m: Mode) -> Vec<PathBuf> {
        (0..4).flat_map(|c| [self.video(m, c), self.proxy(c)]).filter(|p| !p.is_file()).collect()
    }

    /// 4 台がそろって映っている区間（共通の時間軸の、始まりと長さ）
    pub fn common(&self) -> (f64, f64) {
        let o = self.manifest.cams.iter().map(|c| c.offset);
        let from = o.clone().fold(f64::MIN, f64::max);
        let to = o.fold(f64::MAX, f64::min) + self.manifest.duration;
        (from, (to - from).max(0.0))
    }
}

/// 秒を、プロジェクトファイルの分数の表記に（1/60 秒の目盛りにそろえる）
fn sec(t: f64) -> String {
    let n = (t * 60.0).round() as i64;
    let g = gcd(n.unsigned_abs(), 60) as i64;
    if 60 / g == 1 { format!("{}", n / g) } else { format!("{}/{}", n / g, 60 / g) }
}

fn gcd(a: u64, b: u64) -> u64 {
    if b == 0 { a } else { gcd(b, a % b) }
}

/// テストのタイムライン 1 本
pub struct Scene {
    pub project: Arc<Project>,
    pub seq: String,
    /// タイムラインの長さ（秒）
    pub len: f64,
}

struct Builder<'a> {
    data: &'a Data,
    mode: Mode,
    media: Vec<Value>,
    next: u64,
}

impl<'a> Builder<'a> {
    fn new(data: &'a Data, mode: Mode) -> Result<Self> {
        let mut media = Vec::new();
        for c in 0..4 {
            let path = data.video(mode, c);
            let info = lemonteavideo_media::probe::probe(&path).with_context(|| path.display().to_string())?;
            media.push(json!({"id": format!("m{c}"), "path": path, "info": info, "proxy": {"path": data.proxy(c), "origin": "auto"}}));
        }
        Ok(Builder { data, mode, media, next: 100 })
    }

    /// カメラ `cam` のクリップ。`at` はタイムラインの時刻、`from` は共通の区間の先頭からの秒
    fn clip(&mut self, cam: usize, at: f64, from: f64, dur: f64) -> Value {
        self.next += 1;
        let src = self.data.common().0 + from - self.data.manifest.cams[cam].offset;
        json!({"id": format!("c{}", self.next), "source": {"type": "media", "media_id": format!("m{cam}")}, "start": sec(at), "source_in": sec(src), "duration": sec(dur)})
    }

    fn text(&mut self, text: &str, at: f64, dur: f64) -> Value {
        self.next += 1;
        let h = self.mode.size().1 as f64;
        json!({"id": format!("c{}", self.next), "source": {"type": "text", "text": text, "style": {"size": h * 0.06, "color": "#FFFFFF", "outline_color": "#20304A", "outline_width": h * 0.005,
            "align": "center", "x": 0.0, "y": h * 0.23, "line_height": 1.25}}, "start": sec(at), "source_in": "0", "duration": sec(dur),
            "transition_in": {"kind": "cross_dissolve", "duration": "1/2"}, "transition_out": {"kind": "cross_dissolve", "duration": "1/2"}})
    }

    fn track(&mut self, kind: &str, clips: Vec<Value>) -> Value {
        self.next += 1;
        json!({"id": format!("t{}", self.next), "kind": kind, "name": format!("{}{}", if kind == "video" { "V" } else { "A" }, self.next), "clips": clips})
    }

    fn finish(self, tracks: Vec<Value>, len: f64) -> Result<Scene> {
        let (w, h) = self.mode.size();
        let settings = json!({"width": w, "height": h, "frame_rate": "60", "sample_rate": 48000});
        let p = json!({"format": "lemonteavideo.project", "schema_version": 1, "written_by": "", "name": "benchmark", "next_id": self.next + 1, "settings": settings, "media": self.media,
            "sequences": [{"id": "s1", "name": "benchmark", "kind": "timeline", "settings": settings, "tracks": tracks}]});
        let project = lemonteavideo_core::io::load_from_str(&p.to_string()).map_err(|e| anyhow::anyhow!("{e}"))?.0;
        Ok(Scene { project: Arc::new(project), seq: "s1".into(), len })
    }
}

/// カメラを切り替えながら並べる。`each` 秒ごとに次のカメラ
fn cuts(b: &mut Builder, len: f64, each: f64, mut f: impl FnMut(usize, &mut Value)) -> Vec<Value> {
    let room = b.data.common().1;
    // 切り替え効果の余白（前後 1 秒）を素材の中に残す
    let span = (room - each - 2.0).max(0.0);
    let n = (len / each).floor() as usize;
    (0..n)
        .map(|i| {
            let from = 1.0 + if span > 0.0 { (i as f64 * each) % span } else { 0.0 };
            let mut c = b.clip(i % 4, i as f64 * each, from, each);
            f(i, &mut c);
            c
        })
        .collect()
}

/// 1 本の映像（カメラの切り替えだけ）
pub fn playback(data: &Data, mode: Mode) -> Result<Scene> {
    let mut b = Builder::new(data, mode)?;
    let len = 600.0;
    let v = cuts(&mut b, len, 5.0, |_, _| {});
    let t = b.track("video", v);
    b.finish(vec![t], len)
}

/// 4 アングルを同時に（4 分割。プロキシで読む）
pub fn multicam(data: &Data, mode: Mode) -> Result<Scene> {
    let mut b = Builder::new(data, mode)?;
    let (w, h) = mode.size();
    let room = (data.common().1 * 60.0).floor() / 60.0;
    let n = (600.0 / room).floor() as usize;
    let mut tracks = Vec::new();
    for cam in 0..4 {
        let (x, y) = ([-0.25, 0.25][cam % 2] * w as f64, [-0.25, 0.25][cam / 2] * h as f64);
        let clips = (0..n)
            .map(|i| {
                let mut c = b.clip(cam, i as f64 * room, 0.0, room);
                c["transform"] = json!({"x": x, "y": y, "scale": 0.5, "rotation_deg": 0.0, "opacity": 1.0});
                c
            })
            .collect();
        tracks.push(b.track("video", clips));
    }
    b.finish(tracks, n as f64 * room)
}

fn grade(i: usize) -> Value {
    [
        json!({"exposure": -0.1, "contrast": 10.0, "saturation": 15.0, "temperature": 10.0}),
        json!({"exposure": -0.1, "contrast": 12.0, "saturation": 10.0, "wheels": {"lift": {"cb": 12.0, "cr": -6.0, "luma": -4.0}, "gamma": {"cb": -4.0, "cr": 3.0}, "gain": {"cb": -8.0, "cr": 6.0, "luma": 5.0}},
            "curves": {"luma": [[0.0, 0.03], [0.25, 0.2], [0.75, 0.82], [1.0, 0.97]]}}),
    ][i % 2]
        .clone()
}

/// 切り替え効果・色補正・映像のエフェクト・小窓・文字を重ねる
pub fn effects(data: &Data, mode: Mode) -> Result<Scene> {
    let mut b = Builder::new(data, mode)?;
    let len = 600.0;
    let (w, h) = mode.size();
    let kinds = ["cross_dissolve", "wipe_right", "push_left", "dip_to_white"];
    let px = h as f64 / 2160.0;
    // 光らせる強さは、素材の明るい衣装が白く飛ばない程度に（強さを変えても、処理の量は同じ）
    let fx = [
        json!([{"id": 1, "kind": "glow", "values": {"threshold": 80.0, "radius": 24.0 * px, "intensity": 25.0}}]),
        json!([{"id": 1, "kind": "rgb_split", "values": {"length": 6.0 * px, "angle": 30.0}}, {"id": 2, "kind": "sharpen", "values": {"amount": 40.0, "radius": 2.0}}]),
        json!([{"id": 1, "kind": "lens", "values": {"strength": 18.0}}]),
        json!([{"id": 1, "kind": "directional_blur", "values": {"length": 12.0 * px, "angle": 20.0}}]),
    ];
    let main = cuts(&mut b, len, 4.0, |i, c| {
        c["color"] = grade(i);
        c["effects"] = fx[i % 4].clone();
        if i > 0 {
            c["transition_in"] = json!({"kind": kinds[i % 4], "duration": "1"});
        }
    });
    // 小窓は、主の映像と違うカメラ。画面の右上の fps の表示の下に置く
    let mut pip = cuts(&mut b, len, 4.0, |_, c| {
        c["transform"] = json!({"x": w as f64 * 0.33, "y": h as f64 * -0.16, "scale": 0.28, "rotation_deg": 0.0, "opacity": 0.95});
    });
    for (i, c) in pip.iter_mut().enumerate() {
        let from = 1.0 + (i as f64 * 4.0) % (data.common().1 - 6.0).max(0.1);
        let mut o = b.clip((i + 2) % 4, i as f64 * 4.0, from, 4.0);
        o["transform"] = c["transform"].take();
        *c = o;
    }
    let texts = (0..(len / 8.0) as usize).map(|i| b.text("LemonTea Video Tool\nBenchmark", i as f64 * 8.0 + 1.0, 6.0)).collect();
    let tracks = vec![b.track("video", main), b.track("video", pip), b.track("video", texts)];
    b.finish(tracks, len)
}

/// 書き出し: カメラの切り替え・色補正・文字（よくある編集の内容）
pub fn export(data: &Data, mode: Mode) -> Result<Scene> {
    let mut b = Builder::new(data, mode)?;
    let len = 300.0;
    let main = cuts(&mut b, len, 5.0, |i, c| {
        c["color"] = grade(0);
        if i % 4 == 0 && i > 0 {
            c["transition_in"] = json!({"kind": "cross_dissolve", "duration": "1/2"});
        }
    });
    let texts = (0..(len / 10.0) as usize).map(|i| b.text("LemonTea Video Tool", i as f64 * 10.0, 10.0)).collect();
    let tracks = vec![b.track("video", main), b.track("video", texts)];
    b.finish(tracks, len)
}

/// 音声: 4 台分の音を重ねる
pub fn audio(data: &Data, mode: Mode) -> Result<Scene> {
    let mut b = Builder::new(data, mode)?;
    let room = (data.common().1 * 60.0).floor() / 60.0;
    let tracks = (0..4)
        .map(|cam| {
            let c = b.clip(cam, 0.0, 0.0, room);
            b.track("audio", vec![c])
        })
        .collect();
    b.finish(tracks, room)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seconds_are_on_the_frame_grid() {
        assert_eq!(sec(5.0), "5");
        assert_eq!(sec(0.5), "1/2");
        assert_eq!(sec(0.0), "0");
        assert_eq!(sec(1.234), "37/30");
    }
}
