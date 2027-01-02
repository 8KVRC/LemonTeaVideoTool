//! アニメーション・タイムラインを、ブラウザーで見られるページのフォルダに書き出す（docs/VECTOR_ANIMATION.md の 7）。
//!
//! 出すもの: `index.html`・`player.js`（描く部分。どの書き出しでも同じ）・`data.js`（絵と動き）と、使ったものがあれば `img/`（画像）・`video/`（動画。WebM）・
//! `audio/`（音。Opus・FLAC・WavPack）。線と塗りと文字は、見る人の画面の実際の画素の数で描くので、大きく見せても粗くならない。
//! フォルダの `index.html` を直接開いても動くように、プログラムからほかのファイルを読む方法（`fetch` など）は使わない。

mod data;
mod images;
mod timeline;

pub use images::{ImagePlan, plan as image_plan, plan_media};
pub use timeline::{Kind as SoundKind, MIX, Sound};

use crate::{ExportSpec, presets};
use anyhow::{Context, Result, bail};
use lemonteavideo_core::animation::Rgba;
use lemonteavideo_core::html::{HtmlSettings, HtmlVideo};
use lemonteavideo_core::{Media, Project};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

const PLAYER: &str = include_str!("player.js");
/// WavPack を読む部分（使うときだけ入れる）
const WAVPACK: &str = include_str!("wavpack.js");
/// 書き出したページの印（同じフォルダに書き出し直してよいかを、これで見分ける）
const MARK: &str = "LemonTea Video Tool";

/// 書き出すもの
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HtmlTarget {
    Animation(String),
    Timeline(String),
}

/// 書き出し方
#[derive(Clone)]
pub struct HtmlSpec {
    pub target: HtmlTarget,
    /// 出すフォルダ（空か、前に書き出したもの）
    pub dir: PathBuf,
    pub ffmpeg: PathBuf,
    pub settings: HtmlSettings,
    /// ページの言語（`<html lang>`）
    pub lang: String,
    pub cancel: Option<Arc<AtomicBool>>,
    /// 動画の合成に使う GPU と、素材の読み方・プロキシを使うか（`ExportSpec` と同じ）
    pub gpu: Option<crate::gpu::Gpu>,
    pub decode: lemonteavideo_media::vram::DecodeMode,
    pub use_proxy: bool,
}

impl HtmlReport {
    /// AI・コマンドライン版への答え
    pub fn summary(&self, dir: &Path, secs: f64) -> String {
        let mut t = format!("書き出しました: {} ({secs:.0} 秒、ファイル {} 個、{:.1} MB)。ブラウザーで index.html を開くと見られます", dir.display(), self.files, self.bytes as f64 / 1e6);
        if !self.fonts.is_empty() {
            t += &format!("\n使っているフォント (形だけを線にして入れました。フォントによっては許されていないことがあるので、使用許諾を確かめてください): {}", self.fonts.join("、"));
        }
        for n in &self.notes {
            t += &format!("\n注意: {n}");
        }
        t
    }
}

impl HtmlSpec {
    pub fn new(target: HtmlTarget, dir: PathBuf, ffmpeg: PathBuf, settings: HtmlSettings) -> HtmlSpec {
        HtmlSpec { target, dir, ffmpeg, settings, lang: lemonteavideo_i18n::lang().base().code().into(), cancel: None, gpu: None, decode: Default::default(), use_proxy: false }
    }
}

/// 書き出したもの
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HtmlReport {
    pub files: usize,
    pub bytes: u64,
    /// 線にして入れた文字のフォントの名前
    pub fonts: Vec<String>,
    /// そのままでは入れられなかったものなど
    pub notes: Vec<String>,
}

/// 書き出す前に、画面に出すもの
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HtmlSurvey {
    /// 画像にして入れる素材（SVG で、線と塗りだけで表せるものは入らない）
    pub images: Vec<String>,
    pub fonts: Vec<String>,
    /// 動画に焼き込む素材
    pub videos: Vec<String>,
    /// そのうち、文字・アニメーションの上に重なるので、透過の動画（VP9 か VP8）にするもの
    pub floats: Vec<String>,
    /// そのうち、何もない所に透けて見えるもの（何もない所が黒でなければ、透過の動画にする）
    pub open: Vec<String>,
    /// 動画に焼き込む絵があるか（文字だけを焼き込むこともある）
    pub baked: bool,
    pub sounds: Vec<Sound>,
    pub notes: Vec<String>,
}

/// フォントの指定 → 画面に出す名前
fn font_names(specs: &std::collections::BTreeSet<String>) -> Vec<String> {
    let mut v: Vec<String> = specs
        .iter()
        .map(|s| match crate::fonts::find(s) {
            Some((family, _)) => family.name.clone(),
            None if s.is_empty() => tr!("既定のフォント").into(),
            None => s.clone(),
        })
        .collect();
    v.dedup();
    v
}

/// 動画に焼き込む文字・アニメーションの知らせ
fn cast_notes(c: &timeline::Cast) -> Option<String> {
    let n: usize = c.why.values().sum();
    let why: Vec<String> = c.why.iter().map(|(w, n)| tf!("{w}: {n} 個", w = w)).collect();
    (n > 0).then(|| tf!("文字・アニメーションのクリップ {n} 個は、動画に焼き込みます ({})", why.join(tr!("、"))))
}

fn sequence<'a>(p: &'a Project, id: &str) -> Result<&'a lemonteavideo_core::Sequence> {
    let s = p.sequence(id).with_context(|| tr!("タイムラインがありません"))?;
    if s.settings.vr.is_vr() {
        bail!(tr!("VR のタイムラインは、HTML に書き出せません"));
    }
    Ok(s)
}

/// 設定の項目
const KEYS: [&str; 14] = ["limit_fps", "repeat", "paper", "around", "empty", "image_cap", "images", "video", "video_cap", "videos", "opus_kbps", "sound", "sounds", "vp8"];

/// 設定 `base` に、`change` の項目だけを重ねる（AI とコマンドライン版の書き出し）。`images`・`videos`・`sounds` は素材ごと（null で外す）。
/// 知らない項目・ない素材は断る（書き間違いに気付けるように）
pub fn merge_settings(p: &Project, base: &HtmlSettings, change: &Value) -> Result<HtmlSettings> {
    let mut v = serde_json::to_value(base)?;
    let change = change.as_object().context("settings は {項目: 値} の形で指定してください")?;
    for (k, x) in change {
        if !KEYS.contains(&k.as_str()) {
            bail!("settings に {k} という項目はありません ({})", KEYS.join(" / "));
        }
        if k == "vp8" && !x.is_boolean() {
            bail!("vp8 は true か false で指定してください");
        }
        if k == "video" {
            // 「vp8」は、この版だけの選択肢（`HtmlSettings::is_vp8`。`"vp8": true` と書いても同じ）
            let vp8 = x == "vp8";
            v[k] = if vp8 { json!("av1") } else { x.clone() };
            if !change.contains_key("vp8") {
                v["vp8"] = vp8.into();
            }
            continue;
        }
        if !matches!(k.as_str(), "images" | "videos" | "sounds") {
            v[k] = x.clone();
            continue;
        }
        let list = x.as_object().with_context(|| format!("{k} は {{素材の ID: 決め方}} の形で指定してください"))?;
        for (id, x) in list {
            if p.media(id).is_none() && !(k == "sounds" && id == MIX) {
                bail!("{k}: 素材 {id} がありません");
            }
            if v[k].is_null() {
                v[k] = json!({});
            }
            match x {
                Value::Null => drop(v[k].as_object_mut().and_then(|m| m.remove(id))),
                x => v[k][id] = x.clone(),
            }
        }
    }
    if v["vp8"] != true {
        v.as_object_mut().map(|m| m.remove("vp8"));
    }
    let s: HtmlSettings = serde_json::from_value(v).context("settings の値を読めません")?;
    s.check().map_err(anyhow::Error::msg)?;
    Ok(s)
}

/// 使っている画像・動画・音・フォントと、書き出すと変わる所
pub fn survey(p: &Project, target: &HtmlTarget) -> Result<HtmlSurvey> {
    let mut b = data::Builder::new(p);
    let mut out = HtmlSurvey::default();
    match target {
        HtmlTarget::Animation(id) => drop(b.animation(stage(p, id)?)?),
        HtmlTarget::Timeline(id) => {
            let s = sequence(p, id)?;
            let cast = timeline::cast(p, s);
            timeline::clips(p, s, &cast, &mut b)?;
            out.baked = cast.baked;
            let below = timeline::without(p, id, |c| cast.vectors.contains_key(&c.id) || cast.floats.contains_key(&c.id));
            if cast.baked {
                out.videos = timeline::footage(&below, s)?;
                // 何もない所が透明だとしたら、透過の動画になる区間のもの
                let set = HtmlSettings { empty: None, ..Default::default() };
                let fps = s.settings.frame_rate;
                let at = |f: i64| lemonteavideo_core::Rational::from_frames(f, fps);
                for x in timeline::shots(&below, s, &set, false)?.iter().filter(|x| x.clear) {
                    let q = timeline::without(&below, id, |c| c.end() <= at(x.from) || c.start >= at(x.to));
                    out.open.extend(timeline::footage(&q, s)?);
                }
                out.open.sort();
                out.open.dedup();
            }
            if !cast.floats.is_empty() {
                out.floats = timeline::footage(&timeline::without(p, id, |c| !cast.floats.contains_key(&c.id)), s)?;
                let new: Vec<String> = out.floats.iter().filter(|f| !out.videos.contains(f)).cloned().collect();
                out.videos.extend(new);
            }
            out.sounds = timeline::sounds(p, s);
            out.notes.extend(cast_notes(&cast));
        }
    }
    out.notes.extend(b.notes);
    Ok(HtmlSurvey { images: b.images, fonts: font_names(&b.fonts), ..out })
}

/// 書き出すものの大きさ（画像と動画の、はじめの上限になる）
pub fn target_size(p: &Project, target: &HtmlTarget) -> Option<(u32, u32)> {
    match target {
        HtmlTarget::Animation(id) => p.animation(id).map(|a| (a.width, a.height)),
        HtmlTarget::Timeline(id) => p.sequence(id).map(|s| (s.settings.width, s.settings.height)),
    }
}

/// 素材の画像の大きさ
pub fn image_size(m: &Media) -> Option<(u32, u32)> {
    m.stream_out(None).map(|v| (v.width, v.height))
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn page(title: &str, lang: &str, around: Option<Rgba>, wavpack: bool) -> String {
    let back = around.map_or("transparent".into(), |c| c.to_string());
    let more = if wavpack { "<script src=\"wavpack.js\"></script>\n" } else { "" };
    format!(
        r##"<!DOCTYPE html>
<html lang="{}">
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<meta name="generator" content="{MARK} {}">
<title>{}</title>
<style>
html, body {{ margin: 0; height: 100%; background: {back}; }}
canvas {{ position: fixed; inset: 0; width: 100%; height: 100%; }}
.play {{ position: fixed; left: 50%; top: 50%; width: 96px; height: 96px; margin: -48px; border: 0; border-radius: 50%; background: rgba(0, 0, 0, .55); cursor: pointer; }}
.play:hover {{ background: rgba(0, 0, 0, .75); }}
.play::before {{ content: ""; position: absolute; left: 38px; top: 28px; border: solid transparent; border-width: 20px 0 20px 32px; border-left-color: #fff; }}
.play[hidden] {{ display: none; }}
video {{ position: fixed; object-fit: fill; background: #000; visibility: hidden; }}
.note {{ position: fixed; left: 0; right: 0; bottom: 0; padding: 12px; background: rgba(0, 0, 0, .75); color: #fff; font: 16px sans-serif; text-align: center; }}
</style>
<canvas id="stage"></canvas>
<script src="data.js"></script>
{more}<script src="player.js"></script>
<script>Player.start(DATA, document.getElementById('stage'));</script>
</html>
"##,
        escape(lang),
        lemonteavideo_core::APP_VERSION,
        escape(title)
    )
}

/// `data.js` の 1 行目: 書き出したファイルの一覧（書き出し直すときに、使わなくなったものを片付ける）
const LIST: &str = "// files: ";

/// 前に書き出したフォルダか
pub fn is_ours(dir: &Path) -> bool {
    std::fs::read_to_string(dir.join("index.html")).is_ok_and(|t| t.contains(&format!("<meta name=\"generator\" content=\"{MARK}")))
}

/// 書き出し中のファイルを置くフォルダ（出すフォルダの中。できあがってから、本当の場所へ移す）
const WRITING: &str = ".lemonteavideo-writing";

/// ないか、空のフォルダか
pub fn is_empty(dir: &Path) -> bool {
    std::fs::read_dir(dir).map_or(!dir.exists(), |l| l.flatten().all(|e| e.file_name() == WRITING))
}

/// 前に書き出したフォルダなら、そのときのファイルの一覧。空のフォルダ・ないフォルダは空の一覧。ほかのものが入っていれば断る
fn before(dir: &Path) -> Result<Vec<String>> {
    if is_empty(dir) {
        return Ok(Vec::new());
    }
    if !is_ours(dir) {
        bail!(tf!("フォルダにほかのファイルがあります: {}。空のフォルダか、前に書き出したフォルダを選んでください", dir.display()));
    }
    let data = std::fs::read_to_string(dir.join("data.js")).unwrap_or_default();
    let line = data.lines().next().and_then(|l| l.strip_prefix(LIST)).unwrap_or("[]");
    let v: Vec<String> = serde_json::from_str(line).unwrap_or_default();
    // フォルダの中の決まった場所のものだけ
    Ok(v.into_iter().filter(|f| ["img/", "video/", "audio/"].iter().any(|d| f.strip_prefix(d).is_some_and(|n| !n.is_empty() && !n.contains(['/', '\\', ':']) && n != ".."))).collect())
}

/// 書き出しの途中のもの
struct Work<'a> {
    p: &'a Project,
    spec: &'a HtmlSpec,
    /// 書き出し中のファイルを置くフォルダ
    dir: &'a Path,
    /// 作ったファイル（フォルダの中の場所）
    made: Vec<String>,
    notes: Vec<String>,
    progress: &'a mut dyn FnMut(f64, &str),
}

impl Work<'_> {
    fn stop(&self) -> Result<()> {
        if self.spec.cancel.as_ref().is_some_and(|c| c.load(Ordering::Relaxed)) {
            bail!(tr!("中止しました"));
        }
        Ok(())
    }

    /// 新しいファイル `rel` を書く場所（フォルダも作る）
    fn file(&mut self, rel: String) -> Result<PathBuf> {
        let out = self.dir.join(&rel);
        if let Some(d) = out.parent() {
            std::fs::create_dir_all(d).with_context(|| d.display().to_string())?;
        }
        self.made.push(rel);
        Ok(out)
    }

    /// 画像。全体の `from`〜`to` の分
    fn images(&mut self, list: &[String], from: f64, to: f64) -> Result<Vec<String>> {
        let set = &self.spec.settings;
        let long = target_size(self.p, &self.spec.target).map_or(0, |(w, h)| w.max(h));
        let cap = set.image_cap.unwrap_or(long);
        let mut out = Vec::new();
        for (i, id) in list.iter().enumerate() {
            self.stop()?;
            (self.progress)(from + (to - from) * i as f64 / list.len() as f64, &tf!("画像 {} / {}", i + 1, list.len()));
            let m = self.p.media(id).with_context(|| tf!("素材 {id} がありません"))?;
            let path = Path::new(&m.path);
            let plan = images::plan_media(m, set.images.get(id).copied().unwrap_or_default(), cap, long);
            let rel = format!("img/{}.{}", i + 1, plan.ext);
            let file = self.file(rel.clone())?;
            if crate::svg::is_svg_path(path) {
                // 線と塗りだけで表せない SVG は、入れる大きさで描いた画像に
                let img = crate::svg::render(&crate::svg::load(path)?, plan.size.0, plan.size.1);
                let deep: Vec<u8> = img.data.iter().flat_map(|v| [*v, *v]).collect();
                images::encode(&self.spec.ffmpeg, &deep, (img.w, img.h), true, plan.format, &file)?;
            } else {
                images::write(&self.spec.ffmpeg, path, &plan, &file)?;
            }
            out.push(rel);
        }
        Ok(out)
    }

    /// 書き出しを 1 回。全体の `from`〜`to` の分
    #[allow(clippy::too_many_arguments)]
    fn export(&mut self, q: &Project, id: &str, output: PathBuf, args: Vec<String>, range: Option<(f64, f64)>, size: Option<(u32, u32)>, clear: bool, (from, to, what): (f64, f64, &str)) -> Result<()> {
        let s = self.spec;
        let e = ExportSpec {
            timeline_id: id.into(),
            output,
            ffmpeg: s.ffmpeg.clone(),
            encoder_args: args,
            range,
            size,
            use_proxy: s.use_proxy,
            decode: s.decode,
            cancel: s.cancel.clone(),
            chroma: Some(lemonteavideo_core::Chroma::Yuv420),
            // VP9 の 10 ビットは、GPU で再生できない PC が多い（AV1 の 10 ビットは、どの GPU でも再生できる）。VP8 は 8 ビットだけ
            bit_depth: (clear || s.settings.is_vp8() || s.settings.video == HtmlVideo::Vp9).then_some(lemonteavideo_core::BitDepth::Eight),
            chapters: false,
            gpu: s.gpu.clone(),
            frame_rate: None,
            // 見る人の画面が HDR とは限らないので、SDR で
            sdr: true,
            alpha: if clear { lemonteavideo_media::master::Alpha::Inside } else { Default::default() },
        };
        let r = crate::export(q, &e, |x| {
            let k = if x.total_frames > 0 { (x.frame as f64 / x.total_frames as f64).min(1.0) } else { 0.0 };
            (self.progress)(from + (to - from) * k, what);
        })?;
        for w in r.warnings.into_iter().chain(r.encoder_note) {
            if !self.notes.contains(&w) {
                self.notes.push(w);
            }
        }
        Ok(())
    }

    /// 動画。一番下のもの（`videos`）と、文字・アニメーションの間に重ねる透過のもの（`floats`）
    fn videos(&mut self, id: &str, cast: &timeline::Cast, from: f64, to: f64) -> Result<(Vec<Value>, Vec<Value>)> {
        let seq = sequence(self.p, id)?;
        let set = &self.spec.settings;
        // (トラックの番号, 使うクリップだけの写し, 区間)
        let mut list: Vec<(Option<usize>, Project, Vec<timeline::Shot>)> = Vec::new();
        if cast.baked {
            let q = timeline::without(self.p, id, |c| cast.vectors.contains_key(&c.id) || cast.floats.contains_key(&c.id));
            let s = timeline::shots(&q, seq, set, false)?;
            list.push((None, q, s));
        }
        let mut lanes: Vec<usize> = cast.floats.values().copied().collect();
        lanes.sort_unstable();
        lanes.dedup();
        for lane in lanes {
            let q = timeline::without(self.p, id, |c| cast.floats.get(&c.id) != Some(&lane));
            let s = timeline::shots(&q, seq, set, true)?;
            list.push((Some(lane), q, s));
        }
        let all = list.iter().flat_map(|l| &l.2);
        let (count, clear) = (all.clone().count(), all.clone().any(|s| s.clear));
        let plain = all.clone().any(|s| !s.clear);
        let web = presets::find("web").context("web")?;
        // AV1 には透過を入れられないので、透けるものは VP9 で（VP8 を選んでいれば VP8 で。透過は CPU のエンコーダーだけ）
        let mut through = presets::build_with(presets::variant_by_name(web, if set.is_vp8() { "vp8" } else { "vp9-cpu" }).map_err(anyhow::Error::msg)?, lemonteavideo_media::presets::Backend::Cpu, None, None, &[]);
        presets::drop_audio(&mut through);
        through.extend(["-colorspace", "smpte170m"].map(String::from));
        let web = match set.video {
            _ if set.is_vp8() => presets::variant(web, lemonteavideo_media::formats::Combo::WebVp8),
            HtmlVideo::Av1 => web,
            HtmlVideo::Vp9 => presets::variant(web, lemonteavideo_media::formats::Combo::Vp9),
        };
        let mut args = Vec::new();
        if plain {
            (self.progress)(from, tr!("使えるエンコーダーを確かめています"));
            let backend = *presets::available(&self.spec.ffmpeg, web).first().with_context(|| tr!("この PC で使える、WebM のエンコーダーがありません"))?;
            args = presets::build_with(web, backend, None, None, &[]);
            presets::drop_audio(&mut args);
        }
        if clear && set.video == HtmlVideo::Av1 && !set.is_vp8() {
            self.notes.push(tr!("透過のある動画は、AV1 では透けないので、VP9 で作りました").into());
        }
        let fps = seq.settings.frame_rate.as_f64();
        let (mut out, mut floats) = (Vec::new(), Vec::new());
        let mut i = 0;
        for (lane, q, shots) in &list {
            for s in shots {
                self.stop()?;
                let rel = format!("video/{}.webm", i + 1);
                let file = self.file(rel.clone())?;
                let span = (s.from as f64 / fps, s.to as f64 / fps);
                let k = |i: usize| from + (to - from) * i as f64 / count as f64;
                let what = if count > 1 { tf!("動画 {} / {}", i + 1, count) } else { tr!("動画").into() };
                self.export(q, id, file, if s.clear { through.clone() } else { args.clone() }, Some(span), Some(s.size), s.clear, (k(i), k(i + 1), &what))?;
                let mut v = json!({ "src": rel, "from": span.0, "to": span.1 });
                if s.clear {
                    v["clear"] = true.into();
                }
                match lane {
                    Some(l) => {
                        v["lane"] = json!(l);
                        floats.push(v);
                    }
                    None => out.push(v),
                }
                i += 1;
            }
        }
        Ok((out, floats))
    }

    /// 音
    fn sounds(&mut self, id: &str, from: f64, to: f64) -> Result<Vec<Value>> {
        let seq = sequence(self.p, id)?;
        let stems = timeline::stems(self.p, seq, &self.spec.settings);
        if timeline::mixed(seq) && !stems.is_empty() {
            self.notes.push(tr!("タイムライン全体に掛ける音の加工 (プラグイン・ラウドネス・リミッター) があるので、音は 1 本に混ぜました").into());
        }
        let many = crate::mixer::mix_layout(self.p, id).channels() > 2;
        let rate = seq.settings.sample_rate;
        let count = (self.p.sequence_duration(seq).as_f64() * rate as f64).round() as u64;
        // 短い音は、くり返しの継ぎ目が出ないように・2 本の音がずれないように、波形に戻して並べる（長いものは、メモリを使いすぎるので、読みながら鳴らす）
        let laid = count <= 180 * 48_000 && (self.spec.settings.repeat == Some(true) || stems.len() > 1);
        let mut out = Vec::new();
        for (i, (kind, on)) in stems.iter().enumerate() {
            self.stop()?;
            let q = timeline::only_sounds(self.p, id, on);
            let own = |s: &str| s.split(' ').map(String::from).collect::<Vec<String>>();
            let (ext, mut args) = match kind {
                SoundKind::Opus => ("opus", own(&format!("-vn -c:a libopus -b:a {}k", self.spec.settings.opus_kbps))),
                SoundKind::Flac => ("flac", own("-vn -c:a flac -sample_fmt s32 -bits_per_raw_sample 24 -compression_level 8")),
                SoundKind::WavPack => ("wv", own("-vn -c:a wavpack -sample_fmt fltp")),
            };
            if many {
                args.extend(own("-ac 2"));
            }
            let k = |i: usize| from + (to - from) * i as f64 / stems.len() as f64;
            let name = format!("audio/{}.{ext}", i + 1);
            let file = self.file(name.clone())?;
            self.export(&q, id, file.clone(), args, None, None, false, (k(i), k(i + 1), tr!("音声")))?;
            if !laid && *kind != SoundKind::WavPack {
                out.push(json!({ "src": name }));
                continue;
            }
            // ページのプログラムが読めるように、文字にする（WavPack は、数秒ずつに分ける）
            let bytes = std::fs::read(&file)?;
            std::fs::remove_file(&file)?;
            self.made.pop();
            let parts = if *kind == SoundKind::WavPack { wavpack_parts(&bytes)? } else { vec![Part { bytes: 0..bytes.len(), first: 0, count }] };
            let mut files = Vec::new();
            for (n, part) in parts.into_iter().enumerate() {
                let rel = format!("audio/{}-{}.js", i + 1, n + 1);
                let out = self.file(rel.clone())?;
                std::fs::write(&out, format!("SOUND(\"{}\");\n", base64(&bytes[part.bytes.clone()]))).with_context(|| tf!("{} に書けません", out.display()))?;
                files.push(json!([rel, part.first, part.count]));
            }
            let mut v = json!({ "rate": rate, "files": files });
            if *kind == SoundKind::WavPack {
                v["wavpack"] = true.into();
            }
            out.push(v);
        }
        Ok(out)
    }
}

/// WavPack の、いくつかのかたまりをまとめたもの
struct Part {
    bytes: std::ops::Range<usize>,
    /// 始まりのサンプルと数
    first: u64,
    count: u64,
}

/// WavPack のファイルを、かたまり（ブロック）の境目で、1 MB くらいずつに分ける
fn wavpack_parts(b: &[u8]) -> Result<Vec<Part>> {
    let u32_at = |p: usize| b.get(p..p + 4).map(|v| u32::from_le_bytes([v[0], v[1], v[2], v[3]]) as u64);
    let mut out: Vec<Part> = Vec::new();
    let mut at = 0;
    while b.get(at..at + 4) == Some(b"wvpk") {
        let (Some(size), Some(first), Some(count)) = (u32_at(at + 4), u32_at(at + 16), u32_at(at + 20)) else { break };
        let end = (at + 8 + size as usize).min(b.len());
        match out.last_mut().filter(|p| p.bytes.len() < 1 << 20) {
            Some(p) => (p.bytes.end, p.count) = (end, p.count + count),
            None => out.push(Part { bytes: at..end, first, count }),
        }
        at = end;
    }
    if out.is_empty() {
        bail!(tr!("音声を作れません (WavPack の中身がありません)"));
    }
    Ok(out)
}

fn base64(b: &[u8]) -> String {
    const C: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::with_capacity(b.len().div_ceil(3) * 4);
    for c in b.chunks(3) {
        let n = (c[0] as u32) << 16 | (c.get(1).copied().unwrap_or(0) as u32) << 8 | c.get(2).copied().unwrap_or(0) as u32;
        for k in 0..4 {
            s.push(if k <= c.len() { C[(n >> (18 - 6 * k) & 63) as usize] as char } else { '=' });
        }
    }
    s
}

/// ページにできるアニメーションか（自作のトランジションと、文字の出し方・消し方は、映像や文字を差し込んで使うもの）
fn stage<'a>(p: &'a Project, id: &str) -> Result<&'a lemonteavideo_core::animation::Animation> {
    let a = p.animation(id).with_context(|| tr!("アニメーションがありません"))?;
    if a.kind != lemonteavideo_core::animation::AnimationKind::Animation {
        bail!(tf!("「{}」は、自作のトランジションか文字の出し方なので、それだけではページにできません。クリップに付けて、タイムラインを書き出してください", a.name));
    }
    Ok(a)
}

/// 書き出す。`progress(済んだ割合 0〜1, していること)`。途中で止めても・失敗しても、前に書き出したものはそのまま残る
pub fn export_html(p: &Project, spec: &HtmlSpec, progress: &mut dyn FnMut(f64, &str)) -> Result<HtmlReport> {
    spec.settings.check().map_err(anyhow::Error::msg)?;
    let old = before(&spec.dir)?;
    let fresh = !spec.dir.exists();
    let tmp = spec.dir.join(WRITING);
    // 前の書き出しが途中で終わったときの残り
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).with_context(|| tmp.display().to_string())?;
    // 素材の処理（向き・クロップなど）は、このプロジェクトのもので（コマンドライン版と MCP では、どこにも登録していない）
    let fx = std::sync::Arc::new(lemonteavideo_media::source_fx::Table::of(p));
    let r = lemonteavideo_media::source_fx::scoped(Some(&fx), || write_all(p, spec, &tmp, &old, progress));
    // 前のページを戻せなかったときは、どけた所に残しておく
    if r.is_ok() || !has_files(&tmp.join(ASIDE)) {
        let _ = std::fs::remove_dir_all(&tmp);
    }
    if r.is_err() && fresh {
        // 作ったフォルダは、空のまま残さない（ほかのものが入っていれば消えない）
        let _ = std::fs::remove_dir(&spec.dir);
    }
    r
}

fn has_files(dir: &Path) -> bool {
    std::fs::read_dir(dir).is_ok_and(|l| l.flatten().any(|e| if e.path().is_dir() { has_files(&e.path()) } else { true }))
}

/// ウイルス対策や同期のソフトが、できたばかりのファイルをつかんでいることがあるので、少し待って何度か試す
fn move_file(from: &Path, to: &Path) -> std::io::Result<()> {
    if let Some(d) = to.parent() {
        std::fs::create_dir_all(d)?;
    }
    let mut n = 0;
    loop {
        match std::fs::rename(from, to) {
            Err(e) if n < 8 && e.kind() == std::io::ErrorKind::PermissionDenied => std::thread::sleep(std::time::Duration::from_millis(60)),
            r => return r,
        }
        n += 1;
    }
}

/// 前に書き出したものを、いったんどける所（`WRITING` の中）
const ASIDE: &str = "old";

/// 全部できたので、`tmp` の `files` を、本当の場所 `dir` へ移す。前に書き出したもの（使わなくなった `old` も）は、いったん `tmp` の中へどける。
/// ブラウザーで開いているなどで、どけられない・置けないものがあれば、元に戻してやめる
fn swap(dir: &Path, tmp: &Path, files: &[String], old: &[String]) -> Result<()> {
    let aside = tmp.join(ASIDE);
    let mut moved: Vec<&str> = Vec::new();
    for f in files.iter().chain(old).map(String::as_str).chain(["wavpack.js"]) {
        let from = dir.join(f);
        if moved.contains(&f) || !from.exists() {
            continue;
        }
        if let Err(e) = move_file(&from, &aside.join(f)) {
            back(dir, &aside, &moved);
            return Err(e).with_context(|| tf!("前に書き出した {} を置き換えられません。ブラウザーで開いていれば、閉じてからもう一度書き出してください", from.display()));
        }
        moved.push(f);
    }
    for (i, f) in files.iter().enumerate() {
        let to = dir.join(f);
        if let Err(e) = move_file(&tmp.join(f), &to) {
            for g in &files[..i] {
                let _ = std::fs::remove_file(dir.join(g));
            }
            let left = back(dir, &aside, &moved);
            let e = anyhow::Error::from(e).context(tf!("{} に書けません", to.display()));
            return Err(if left { e.context(tf!("前に書き出したページは、{} に残っています", aside.display())) } else { e });
        }
    }
    Ok(())
}

/// どけたものを戻す。戻せないものがあれば true
fn back(dir: &Path, aside: &Path, moved: &[&str]) -> bool {
    moved.iter().filter(|g| move_file(&aside.join(g), &dir.join(g)).is_err()).count() > 0
}

fn write_all(p: &Project, spec: &HtmlSpec, tmp: &Path, old: &[String], progress: &mut dyn FnMut(f64, &str)) -> Result<HtmlReport> {
    let set = &spec.settings;
    // 中の段階が変わっても、戻らないように
    let mut top = 0.0;
    let progress = &mut |k: f64, what: &str| {
        top = f64::max(top, k);
        progress(top, what)
    };
    progress(0.0, tr!("絵と動き"));
    let mut b = data::Builder::new(p);
    let mut w = Work { p, spec, dir: tmp, made: Vec::new(), notes: Vec::new(), progress };
    let (mut d, name) = match &spec.target {
        HtmlTarget::Animation(id) => {
            let a = stage(p, id)?;
            let mut clip = json!({ "from": 0, "symbol": b.animation(a)?, "rate": a.frame_rate.as_f64() });
            let once = set.repeat == Some(false);
            if once {
                clip["once"] = true.into();
            }
            let images = w.images(&b.images, 0.0, 1.0)?;
            let mut d = json!({ "width": a.width, "height": a.height, "fps": a.frame_rate.as_f64(), "clips": [clip], "images": images });
            if once {
                d["end"] = json!(a.length() as f64 / a.frame_rate.as_f64());
            }
            if let Some(c) = set.paper {
                d["paper"] = Value::from(c.to_string());
            }
            (d, a.name.clone())
        }
        HtmlTarget::Timeline(id) => {
            let s = sequence(p, id)?;
            let cast = timeline::cast(p, s);
            let clips = timeline::clips(p, s, &cast, &mut b)?;
            w.notes.extend(cast_notes(&cast));
            let images = w.images(&b.images, 0.0, 0.05)?;
            let films = cast.baked || !cast.floats.is_empty();
            let sounds = w.sounds(id, 0.05, if films { 0.2 } else { 1.0 })?;
            let (videos, floats) = if films { w.videos(id, &cast, 0.2, 1.0)? } else { Default::default() };
            let end = p.sequence_duration(s).as_f64();
            if !(end > 0.0) {
                bail!(tr!("タイムラインに何も置いてありません"));
            }
            let mut d = json!({ "width": s.settings.width, "height": s.settings.height, "fps": s.settings.frame_rate.as_f64(), "end": end, "solid": true, "label": tr!("再生"), "clips": clips, "images": images, "videos": videos, "sounds": sounds });
            // 何もない所は、はじめは黒（動画の書き出しと同じ）
            if let Some(c) = set.empty {
                d["paper"] = Value::from(c.to_string());
            }
            if !floats.is_empty() {
                d["floats"] = floats.into();
            }
            if set.repeat == Some(true) {
                d["loop"] = true.into();
            }
            if films {
                d["failed"] = lemonteavideo_i18n::flat(tr!("このブラウザーでは、動画を表示できません")).into();
            }
            (d, s.name.clone())
        }
    };
    w.stop()?;
    d["symbols"] = b.symbols.into();
    if set.limit_fps {
        d["limit"] = true.into();
    }
    let Work { made, mut notes, progress, .. } = w;
    notes.splice(0..0, b.notes);
    let wavpack = d["sounds"].as_array().is_some_and(|v| v.iter().any(|s| s["wavpack"] == true));
    let list = serde_json::to_string(&made)?;
    // 中の文字が、ページのプログラムとして読まれない形に
    let text = format!("{LIST}{list}\nconst DATA = {};\n", d.to_string().replace('<', "\\u003c"));
    let html = page(&name, &spec.lang, set.around, wavpack);
    let mut files = made;
    for (name, text) in [("data.js", text.as_str()), ("player.js", PLAYER), ("wavpack.js", if wavpack { WAVPACK } else { "" }), ("index.html", &html)] {
        if !text.is_empty() {
            let path = tmp.join(name);
            std::fs::write(&path, text).with_context(|| tf!("{} に書けません", path.display()))?;
            files.push(name.into());
        }
    }
    swap(&spec.dir, tmp, &files, old)?;
    for d in ["img", "video", "audio"] {
        // 空になったフォルダだけが消える
        let _ = std::fs::remove_dir(spec.dir.join(d));
    }
    progress(1.0, "");
    let bytes = files.iter().filter_map(|f| std::fs::metadata(spec.dir.join(f)).ok()).map(|m| m.len()).sum();
    Ok(HtmlReport { files: files.len(), bytes, fonts: font_names(&b.fonts), notes })
}

#[cfg(test)]
mod tests;
