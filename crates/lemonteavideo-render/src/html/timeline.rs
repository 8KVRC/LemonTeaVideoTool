//! タイムラインを、ページに入れる形に分ける。
//!
//! - 文字とアニメーションのクリップは、ベクターのまま（`cast`・`clips`）。置き方・フェード・キーフレームは、合成と同じ計算（`TimelineView`）の結果を
//!   フレームごとに取り、まっすぐつないで変わらない所の点を減らす
//! - ほかの映像は、動画に焼き込む（`shots`）。ベクターの上に動画が重なるもの・エフェクトの付いたものなど、ページで同じに重ねられないものも
//! - 透過のある動画がベクターの上に重なるときは、その動画だけを別の透過の動画にして、間に重ねる（`Cast::floats`）
//! - 音は、形式ごとに混ぜる（`stems`）

use super::data::Builder;
use crate::bitperfect::{TrackSounds, lossless_rate, media_format};
use crate::compose::{animation_matrix, placement};
use crate::timeline::{Layer, LayerContent, TimelineView, TrackFrame, frame_media_ids};
use anyhow::{Context, Result};
use lemonteavideo_core::animation::{AnimationKind, ClipPlay};
use lemonteavideo_core::html::{Cap, HtmlSettings, HtmlSound};
use lemonteavideo_core::keyframe::Param;
use lemonteavideo_core::{Clip, ClipSource, Project, Rational, Sequence, Track, TrackKind, TransitionKind, native_ratio};
use lemonteavideo_media::pcm_reader::PcmSample;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};

/// クリップの分け方
#[derive(Default, Debug)]
pub struct Cast {
    /// ベクターのまま入れるクリップ（ID → トラックの番号）
    pub vectors: HashMap<String, usize>,
    /// ベクターの上に重なる、透過のある動画（ID → トラックの番号）。別の動画にして、間に重ねる
    pub floats: HashMap<String, usize>,
    /// 一番下の動画に焼き込む絵があるか
    pub baked: bool,
    /// 焼き込む文字・アニメーションの、理由ごとの数
    pub why: BTreeMap<&'static str, usize>,
}

/// 映像の見える範囲（切れ目のトランジションで延びる分も）
fn span(t: &Track, i: usize) -> (Rational, Rational) {
    let c = &t.clips[i];
    let half = |tr: Option<lemonteavideo_core::Transition>| tr.map_or(Rational::ZERO, |t| t.duration / Rational::integer(2));
    let joined = |a: &Clip, b: &Clip| a.end() == b.start;
    let head = if i > 0 && joined(&t.clips[i - 1], c) { half(c.transition_in) } else { Rational::ZERO };
    let tail = t.clips.get(i + 1).filter(|n| joined(c, n)).map_or(Rational::ZERO, |n| half(n.transition_in));
    (c.start - head, c.end() + tail)
}

/// クリップがベクターのまま入れられない理由（文字・アニメーションでなければ Err("")）
fn keep(p: &Project, seq: &Sequence, t: &Track, c: &Clip) -> std::result::Result<(), &'static str> {
    match &c.source {
        ClipSource::Text { style, .. } => {
            // 書式が途中で変わるもの（位置・拡大・不透明度は、書式ではなくクリップの値）。短い間だけの変化も見落とさないように、
            // キーフレームのある値と、その時刻で調べる
            let base = c.source_in.as_f64();
            let mut times: Vec<f64> = vec![base, base + c.duration.as_f64() * c.speed.as_f64()];
            for k in Param::text_params(style).filter_map(|p| c.keyframes.get(&p)) {
                times.extend(k.iter().map(|k| k.time.as_f64()));
                // 曲線は、間で行き過ぎることがある
                times.extend(k.windows(2).flat_map(|w| [0.25, 0.5, 0.75].map(|t| w[0].time.as_f64() + (w[1].time - w[0].time).as_f64() * t)));
            }
            if times.into_iter().filter_map(|t| c.text_look_at(t)).any(|s| s != *style) {
                return Err(tr!("文字の書式にキーフレームがある"));
            }
        }
        ClipSource::Animation { animation_id, .. } if p.animation(animation_id).is_some_and(|a| a.kind == AnimationKind::Animation) => {}
        _ => return Err(""),
    }
    let matte = t.matte.is_some() || seq.tracks.iter().any(|x| x.matte.as_ref().is_some_and(|m| m.track_id == t.id));
    let fade = |tr: Option<lemonteavideo_core::Transition>| tr.is_none_or(|t| t.kind == TransitionKind::CrossDissolve);
    if matte {
        Err(tr!("トラックマットを使っている"))
    } else if c.effects.iter().any(|e| !e.off) || c.video_plugins.iter().any(|e| e.enabled) || c.color.as_ref().is_some_and(|g| !g.is_identity()) || c.chroma_key.is_some() {
        Err(tr!("エフェクト・色補正・プラグインが付いている"))
    } else if !fade(c.transition_in) || !fade(c.transition_out) {
        Err(tr!("クロスディゾルブ以外のトランジションが付いている"))
    } else {
        Ok(())
    }
}

/// 透過のある動画か（それだけで、別の動画にして重ねられるもの）
fn see_through(p: &Project, seq: &Sequence, t: &Track, c: &Clip) -> bool {
    let ClipSource::Media { media_id, .. } = &c.source else { return false };
    let film = p.media(media_id).filter(|m| m.info.as_ref().and_then(|i| i.video.as_ref()).is_some_and(|v| !v.still));
    let matte = t.matte.is_some() || seq.tracks.iter().any(|x| x.matte.as_ref().is_some_and(|m| m.track_id == t.id));
    film.is_some_and(|m| m.has_alpha() || c.chroma_key.is_some()) && !matte && c.blend.is_normal()
}

/// クリップを、ベクターのまま入れるものと、動画に焼き込むものに分ける
pub fn cast(p: &Project, seq: &Sequence) -> Cast {
    struct One<'a> {
        track: usize,
        at: usize,
        id: &'a str,
        span: (Rational, Rational),
        keep: std::result::Result<(), &'static str>,
        /// 別の動画にして、間に重ねる
        float: bool,
    }
    let seen = |t: &&Track| t.kind == TrackKind::Video && !t.muted;
    let mut v: Vec<One> = Vec::new();
    for (track, t) in seq.tracks.iter().enumerate().filter(|(_, t)| seen(t)) {
        for (at, c) in t.clips.iter().enumerate().filter(|(_, c)| !c.disabled) {
            // 音声だけの素材は、絵がない
            if let ClipSource::Media { media_id, .. } = &c.source {
                if p.media(media_id).and_then(|m| m.info.as_ref()).is_some_and(|i| i.video.is_none()) {
                    continue;
                }
            }
            v.push(One { track, at, id: &c.id, span: span(t, at), keep: keep(p, seq, t, c), float: see_through(p, seq, t, c) });
        }
    }
    // 切り替わる 2 つは、同じ入れ方に。上に動画が重なるものは、動画に（上の動画に透過があって、別に重ねられるなら、そのまま）
    let hits = |a: &One, b: &One| a.span.0 < b.span.1 && b.span.0 < a.span.1;
    let mates = |a: &One, b: &One| {
        let joined = |x: usize, y: usize| {
            let c = &seq.tracks[a.track].clips;
            c[x].end() == c[y].start && c[y].transition_in.is_some()
        };
        a.track == b.track && ((a.at + 1 == b.at && joined(a.at, b.at)) || (b.at + 1 == a.at && joined(b.at, a.at)))
    };
    // 1 つ変わると、ほかも変わることがある（決まるまで）
    let mut more = true;
    while std::mem::take(&mut more) {
        for i in 0..v.len() {
            let x = &v[i];
            if x.float {
                // 別にできないものが上に重なる・それと切り替わるなら、一緒に焼き込む
                if v.iter().any(|o| !o.float && (mates(o, x) || (o.track > x.track && o.keep.is_err() && hits(o, x)))) {
                    (v[i].float, more) = (false, true);
                }
            } else if x.keep.is_ok() {
                let mate = v.iter().any(|o| o.keep.is_err() && mates(o, x));
                let over = v.iter().any(|o| o.track > x.track && o.keep.is_err() && !o.float && hits(o, x));
                if mate || over {
                    (v[i].keep, more) = (Err(if over { tr!("上に動画が重なっている") } else { tr!("動画と切り替わる") }), true);
                }
            }
        }
    }
    // 下にベクターのないものは、一番下の動画に（切り替わる相手が別なら、一緒に別へ）
    for i in 0..v.len() {
        v[i].float = v[i].float && v[..i].iter().any(|o| o.track < v[i].track && (o.keep.is_ok() || o.float) && hits(o, &v[i]));
    }
    let mut again = true;
    while std::mem::take(&mut again) {
        for i in 0..v.len() {
            if !v[i].float && v[i].keep.is_err() && see_through(p, seq, &seq.tracks[v[i].track], &seq.tracks[v[i].track].clips[v[i].at]) && v.iter().any(|o| o.float && mates(o, &v[i])) {
                (v[i].float, again) = (true, true);
            }
        }
    }
    let mut out = Cast::default();
    for o in v {
        match o.keep {
            _ if o.float => drop(out.floats.insert(o.id.to_string(), o.track)),
            Ok(()) => drop(out.vectors.insert(o.id.to_string(), o.track)),
            Err(why) => {
                out.baked = true;
                if !why.is_empty() {
                    *out.why.entry(why).or_default() += 1;
                }
            }
        }
    }
    out
}

/// タイムラインのクリップのうち、`off` に当てはまるものを無効にした写し
pub fn without(p: &Project, seq_id: &str, off: impl Fn(&Clip) -> bool) -> Project {
    let mut q = p.clone();
    if let Some(s) = q.sequences.iter_mut().find(|s| s.id == seq_id) {
        for c in s.tracks.iter_mut().flat_map(|t| &mut t.clips) {
            c.disabled |= off(c);
        }
    }
    q
}

/// 時刻と値の並びを、まっすぐつないで `tol` より大きくずれない、少ない点にする
pub fn thin(rows: &[(f64, Vec<f64>)], tol: &[f64]) -> Vec<(f64, Vec<f64>)> {
    let n = rows.len();
    if n < 3 {
        // 2 つが同じなら 1 つ
        let same = n == 2 && (0..tol.len()).all(|k| (rows[0].1[k] - rows[1].1[k]).abs() <= tol[k] * 1e-3);
        return rows[..if same { 1 } else { n }].to_vec();
    }
    let mut out = vec![rows[0].clone()];
    let mut from = 0;
    let wide = || vec![(f64::MIN, f64::MAX); tol.len()];
    let mut door = wide();
    let mut i = 1;
    while i < n {
        let dt = rows[i].0 - rows[from].0;
        // 始点から、ここまでの間の点をすべて `tol` の中に通せる傾きか
        let ok = (0..tol.len()).all(|k| {
            let s = (rows[i].1[k] - rows[from].1[k]) / dt;
            s >= door[k].0 && s <= door[k].1
        });
        if !ok {
            from = i - 1;
            out.push(rows[from].clone());
            door = wide();
            continue;
        }
        for k in 0..tol.len() {
            let d = rows[i].1[k] - rows[from].1[k];
            door[k] = (door[k].0.max((d - tol[k]) / dt), door[k].1.min((d + tol[k]) / dt));
        }
        i += 1;
    }
    out.push(rows[n - 1].clone());
    // ずっと同じ値なら 1 つ
    if out.len() == 2 && out[0].1 == out[1].1 {
        out.pop();
    }
    out
}

/// 時刻 `t` までのフレームの数（切り上げ）
fn ceil(t: Rational, fps: Rational) -> i64 {
    let f = t.to_frames_floor(fps);
    if Rational::from_frames(f, fps) < t { f + 1 } else { f }
}

fn round(v: f64, k: f64) -> f64 {
    (v * k).round() / k
}

/// ベクターのまま入れるクリップの、ページのデータ（下から描く順）
pub fn clips(p: &Project, seq: &Sequence, cast: &Cast, b: &mut Builder) -> Result<Vec<Value>> {
    let only = without(p, &seq.id, |c| !cast.vectors.contains_key(&c.id));
    let view = TimelineView::new(&only, &seq.id)?;
    let fps = seq.settings.frame_rate;
    let (w, h) = (seq.settings.width, seq.settings.height);
    // 見えるフレームだけを調べる
    let mut frames: Vec<i64> = Vec::new();
    for t in &seq.tracks {
        for i in (0..t.clips.len()).filter(|i| cast.vectors.contains_key(&t.clips[*i].id)) {
            let (a, z) = span(t, i);
            frames.extend((a.to_frames_floor(fps).max(0) - 1)..=ceil(z, fps));
        }
    }
    frames.retain(|f| *f >= 0);
    frames.sort_unstable();
    frames.dedup();
    struct Run {
        first: i64,
        last: i64,
        rows: Vec<(f64, Vec<f64>)>,
        local: Vec<(f64, Vec<f64>)>,
    }
    let mut runs: HashMap<String, Run> = HashMap::new();
    for f in frames {
        let at = Rational::from_frames(f, fps);
        for l in view.frame_at_r(at).into_iter().flat_map(|f| f.layers) {
            if !cast.vectors.contains_key(&l.clip_id) {
                continue;
            }
            let t = l.transform.as_ref();
            let m = match &l.content {
                LayerContent::Text { style, .. } => placement(t, 1.0, style.x, style.y, 1.0, w, h).matrix(0.0, 0.0),
                LayerContent::Animation { scene, .. } => animation_matrix(scene, &l, (w as f64, h as f64), 1.0, w, h),
                _ => continue,
            };
            let o = (l.weight as f64 * t.map_or(1.0, |t| t.opacity)).clamp(0.0, 1.0);
            let secs = at.as_f64();
            let r = runs.entry(l.clip_id.clone()).or_insert_with(|| Run { first: f, last: f, rows: Vec::new(), local: Vec::new() });
            r.last = f;
            r.rows.push((secs, m.into_iter().chain([o]).collect()));
            r.local.push((secs, vec![l.local]));
        }
    }
    // 位置は 0.02 画素、向きと大きさは、画面の端で 0.02 画素、不透明度は 1/1024 まで
    let far = w.max(h) as f64;
    let tol = [0.02 / far, 0.02 / far, 0.02 / far, 0.02 / far, 0.02, 0.02, 1.0 / 1024.0];
    let mut out: Vec<(usize, Rational, Value)> = Vec::new();
    for (track, t) in seq.tracks.iter().enumerate() {
        for c in &t.clips {
            let Some(r) = runs.get_mut(&c.id) else { continue };
            // 動きは、最後のフレームが終わるまで続ける
            if let [.., a, b] = &r.local[..] {
                let next = (b.0 * 2.0 - a.0, vec![b.1[0] * 2.0 - a.1[0]]);
                r.local.push(next);
            }
            let mut v = match &c.source {
                ClipSource::Text { text, style } => {
                    // 置く所は、変形の方に入っている
                    let mut item = b.words(text, &lemonteavideo_core::TextStyle { x: 0.0, y: 0.0, ..style.clone() })?;
                    item.insert("type".into(), "text".into());
                    json!({ "item": item })
                }
                ClipSource::Animation { animation_id, play, snap_frames } => {
                    let a = p.animation(animation_id).with_context(|| tr!("アニメーションがありません"))?;
                    let symbol = b.animation(a)?;
                    let local: Vec<Value> = thin(&r.local, &[1e-4]).into_iter().map(|(t, v)| json!([round(t, 1e6), round(v[0], 1e6)])).collect();
                    let mut v = json!({ "symbol": symbol, "rate": a.frame_rate.as_f64(), "cut": [a.width, a.height], "local": local });
                    if *play == ClipPlay::Once {
                        v["once"] = true.into();
                    }
                    if *snap_frames {
                        v["snap"] = true.into();
                    }
                    v
                }
                _ => continue,
            };
            let rows: Vec<Value> = thin(&r.rows, &tol)
                .into_iter()
                .map(|(t, m)| {
                    let k = [1e7, 1e7, 1e7, 1e7, 1e3, 1e3, 1e4];
                    Value::from(std::iter::once(round(t, 1e6)).chain(m.iter().zip(k).map(|(v, k)| round(*v, k))).collect::<Vec<f64>>())
                })
                .collect();
            v["from"] = json!(Rational::from_frames(r.first, fps).as_f64());
            v["to"] = json!(Rational::from_frames(r.last + 1, fps).as_f64());
            v["track"] = rows.into();
            v["lane"] = json!(track);
            if !c.blend.is_normal() {
                v["blend"] = json!(c.blend.key());
            }
            out.push((track, c.start, v));
        }
    }
    out.sort_by(|a, b| (a.0, a.1).cmp(&(b.0, b.1)));
    Ok(out.into_iter().map(|o| o.2).collect())
}

// ---- 動画 ----

/// 動画 1 本
#[derive(Clone, Debug, PartialEq)]
pub struct Shot {
    /// タイムラインのフレーム（終わりは含まない）
    pub from: i64,
    pub to: i64,
    pub size: (u32, u32),
    /// 透けて見える所がある（透過の動画にする）
    pub clear: bool,
}

/// 絵の中で一番細かいものが、タイムラインの 1 画素あたり何画素か
fn fine(frames: &[TrackFrame], (w, h): (u32, u32)) -> f64 {
    let one = |l: &Layer| {
        let shown = l.transform.as_ref().map_or(1.0, |t| t.scale * t.aspect_x.max(t.aspect_y)).max(1e-6);
        match &l.content {
            LayerContent::Media { native, .. } => native / shown,
            LayerContent::Nested { frames, width, height } => native_ratio(*width, *height, w, h) / shown * fine(frames, (*width, *height)),
            _ => 1.0,
        }
    };
    frames.iter().flat_map(|f| &f.layers).map(one).fold(0.0, f64::max)
}

/// 画面をすき間なく埋めている、透けない絵があるか（分からなければ false）
fn solid(p: &Project, frames: &[TrackFrame], (w, h): (u32, u32)) -> bool {
    let full = |l: &Layer| {
        let plain = l.region.is_none() && l.push == 0.0 && l.over.is_none() && l.reveal.is_empty() && l.key.is_none() && l.plugins.is_empty() && l.fx.is_empty() && l.blend.is_normal();
        let t = l.transform.clone().unwrap_or_else(|| lemonteavideo_core::Transform { x: 0.0, y: 0.0, scale: 1.0, rotation_deg: 0.0, opacity: 1.0, aspect_x: 1.0, aspect_y: 1.0 });
        let size = match &l.content {
            LayerContent::Media { media_id, .. } => p.media(lemonteavideo_core::plain_key(media_id)).filter(|m| !m.has_alpha()).and_then(super::image_size),
            LayerContent::Nested { frames, width, height } if solid(p, frames, (*width, *height)) => Some((*width, *height)),
            _ => None,
        };
        // 端の 1 画素の丸めは、すき間に数えない
        plain
            && t.rotation_deg == 0.0
            && t.opacity >= 1.0
            && size.is_some_and(|(mw, mh)| {
                // 変形のない素材は、画面に収まる大きさで置かれる
                let k = if l.transform.is_some() { 1.0 } else { (w as f64 / mw as f64).min(h as f64 / mh as f64) };
                let shown = |v: u32, a: f64| v as f64 * k * t.scale * a;
                shown(mw, t.aspect_x) - 2.0 * t.x.abs() >= w as f64 - 1.0 && shown(mh, t.aspect_y) - 2.0 * t.y.abs() >= h as f64 - 1.0
            })
    };
    frames.iter().any(|f| f.matte.is_none() && !f.layers.is_empty() && f.layers.iter().all(full) && f.layers.iter().map(|l| l.weight).sum::<f32>() > 0.999)
}

/// 動画に焼き込む所を、同じ上限で続く区間に分け、大きさを決める。`q` は、ベクターのまま入れるクリップを無効にした写し。
/// `float` は、間に重ねる透過の動画。`black` は、何もない所が黒か（違えば、透けて見える所のある区間は透過の動画にする）
pub fn shots(q: &Project, seq: &Sequence, set: &HtmlSettings, float: bool) -> Result<Vec<Shot>> {
    let view = TimelineView::new(q, &seq.id)?;
    let fps = seq.settings.frame_rate;
    let frame = |t: f64| (t * fps.as_f64()).round() as i64;
    let end = ceil(q.sequence_duration(seq), fps);
    let mut cuts: Vec<i64> = view.boundaries().into_iter().map(frame).chain([0, end]).filter(|f| (0..=end).contains(f)).collect();
    cuts.sort_unstable();
    cuts.dedup();
    let most = |c: Cap| if c == 0 { u32::MAX } else { c };
    let dims = (seq.settings.width, seq.settings.height);
    let whole = set.video_cap.unwrap_or(dims.0.max(dims.1));
    let black = set.black() && !float;
    // 間の空きも 1 本にまとめる長さ: 黒い絵ならいくらでも（ほとんど大きくならない）
    let gap = if black { i64::MAX } else if float { fps.as_f64().ceil() as i64 } else { 0 };
    // 「ソースに合わせる」のときの大きさの上限: 使っている素材の長い辺（小さく置いた素材を、元の細かさのまま入れようとすると、画面全体が
    // とても大きくなる）。GPU のエンコーダーとブラウザーが扱える 8192 も超えない
    let source = |id: &str| q.media(id).and_then(super::image_size).map_or(0, |(w, h)| w.max(h));
    // (始まり, 終わり, 上限, 細かさ, 透けるか, 素材の長い辺)
    let mut runs: Vec<(i64, i64, u32, f64, bool, u32)> = Vec::new();
    for w in cuts.windows(2) {
        let mut cap = None;
        let mut need: f64 = 0.0;
        let mut large = 0;
        let mut clear = float;
        // 透けるかを見るときは、間の動きも細かく
        let step = if black || float { i64::MAX } else { (fps.as_f64() / 4.0).ceil() as i64 };
        let more = (1..).map(|k| w[0].saturating_add(step.saturating_mul(k))).take_while(|f| *f < w[1] - 1);
        for f in [w[0], (w[0] + w[1]) / 2, w[1] - 1].into_iter().chain(more) {
            let v = view.frame_at_r(Rational::from_frames(f, fps));
            if v.is_empty() {
                continue;
            }
            clear |= !black && !clear && !solid(q, &v, dims);
            need = need.max(fine(&v, dims));
            let ids = frame_media_ids(&v);
            large = ids.iter().map(|id| source(lemonteavideo_core::plain_key(id))).fold(large, u32::max);
            let own = ids.iter().map(|id| most(set.videos.get(lemonteavideo_core::plain_key(id)).copied().unwrap_or(whole))).max().unwrap_or(most(whole));
            cap = Some(cap.map_or(own, |c: u32| c.max(own)));
        }
        let Some(cap) = cap else { continue };
        match runs.last_mut() {
            Some(r) if r.2 == cap && r.4 == clear && w[0] - r.1 <= gap => (r.1, r.3, r.5) = (w[1], r.3.max(need), r.5.max(large)),
            _ => runs.push((w[0], w[1], cap, need, clear, large)),
        }
    }
    let long = dims.0.max(dims.1) as f64;
    Ok(runs
        .into_iter()
        .map(|(from, to, cap, need, clear, large)| {
            let cap = if cap == u32::MAX { large.max(long as u32).min(8192) } else { cap };
            let k = (long * need).min(cap as f64).max(64.0) / long;
            let f = |v: u32| ((v as f64 * k / 2.0).round() as u32 * 2).max(2);
            Shot { from, to, size: (f(dims.0), f(dims.1)), clear }
        })
        .collect())
}

/// 動画に焼き込む素材（画像も。上限を 1 つずつ決めるため）
pub fn footage(q: &Project, seq: &Sequence) -> Result<Vec<String>> {
    let view = TimelineView::new(q, &seq.id)?;
    let mut cuts = view.boundaries();
    cuts.sort_by(f64::total_cmp);
    cuts.dedup();
    let mut out: Vec<String> = Vec::new();
    for w in cuts.windows(2) {
        for id in frame_media_ids(&view.frame_at((w[0] + w[1]) / 2.0)) {
            let id = lemonteavideo_core::plain_key(&id).to_string();
            if !out.contains(&id) {
                out.push(id);
            }
        }
    }
    Ok(out)
}

// ---- 音 ----

/// 音の形式
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Kind {
    Opus,
    Flac,
    WavPack,
}

/// 混ぜた 1 本（この名前で、素材ごとの決め方と同じように選べる。タイムライン全体に掛ける加工があるとき）
pub const MIX: &str = "mix";

/// 鳴る素材 1 つ（画面に出す）
#[derive(Clone, Debug, PartialEq)]
pub struct Sound {
    /// 素材の ID（混ぜた 1 本なら `MIX`）
    pub id: String,
    /// ロスレスにすると、どの形式になるか（できないなら None）
    pub lossless: Option<Kind>,
    /// 元がロスレスか（違えば、加工した音でも、選ばなければ Opus）
    pub original: bool,
    /// プラグインなどで加工している
    pub processed: bool,
}

/// クリップ 1 つの音
struct Voice {
    clip: String,
    track: usize,
    media: Vec<String>,
    /// 元がどれもロスレス・32 ビット以上のものがある
    lossless: bool,
    deep: bool,
    processed: bool,
}

/// タイムライン全体に掛ける加工（1 本に混ぜる）があるか
pub fn mixed(seq: &Sequence) -> bool {
    let s = &seq.settings;
    s.audio_plugins.iter().any(|p| p.enabled) || s.loudness.target_lufs.is_some() || s.loudness.peak_db.is_some()
}

fn voices(p: &Project, seq: &Sequence) -> Vec<Voice> {
    let sounds = TrackSounds::new(p, &seq.id);
    let mut known: HashMap<(String, Option<u32>), (bool, bool)> = HashMap::new();
    let mut look = |id: &str, s: Option<u32>| {
        *known.entry((id.to_string(), s)).or_insert_with(|| {
            let sample = lossless_rate(p, id, s).and_then(|r| media_format(p, id, s, r).ok()).map(|f| f.0);
            (sample.is_some(), matches!(sample, Some(PcmSample::S32 | PcmSample::F32 | PcmSample::F64)))
        })
    };
    let mut out = Vec::new();
    for (track, t) in seq.tracks.iter().enumerate().filter(|(_, t)| !t.muted) {
        for c in t.clips.iter().filter(|c| !c.disabled && !c.muted) {
            let mut v = Voice { clip: c.id.clone(), track, media: Vec::new(), lossless: true, deep: false, processed: c.audio_plugins.iter().chain(&t.audio_plugins).any(|p| p.enabled) };
            for (id, s) in sounds.between(&t.id, c.start, c.end()) {
                let (lossless, deep) = look(id, s);
                (v.lossless, v.deep) = (v.lossless && lossless, v.deep || deep);
                if !v.media.iter().any(|m| m == id) {
                    v.media.push(id.into());
                }
            }
            if !v.media.is_empty() {
                out.push(v);
            }
        }
    }
    out
}

fn kind(deep: bool) -> Kind {
    if deep { Kind::WavPack } else { Kind::Flac }
}

impl Sound {
    /// 設定 `set` のとき、どの形式になるか（FLAC は、ほかに WavPack になるものがあれば、そちらにまとめる。`stems`）
    pub fn kind(&self, set: &HtmlSettings) -> Kind {
        let base = if self.original { set.sound } else { HtmlSound::Opus };
        match set.sounds.get(&self.id).copied().unwrap_or(base) {
            HtmlSound::Lossless => self.lossless.unwrap_or(Kind::Opus),
            HtmlSound::Opus => Kind::Opus,
        }
    }
}

/// 鳴る素材の一覧
pub fn sounds(p: &Project, seq: &Sequence) -> Vec<Sound> {
    let v = voices(p, seq);
    if mixed(seq) && !v.is_empty() {
        return vec![Sound { id: MIX.into(), lossless: Some(kind(v.iter().any(|v| v.deep))), original: v.iter().all(|v| v.lossless), processed: true }];
    }
    let mut out: Vec<Sound> = Vec::new();
    for v in &v {
        let lossless = (v.lossless || v.processed).then(|| kind(v.deep));
        for m in &v.media {
            match out.iter_mut().find(|s| s.id == *m) {
                Some(s) => (s.lossless, s.original, s.processed) = (s.lossless.max(lossless), s.original || v.lossless, s.processed || v.processed),
                None => out.push(Sound { id: m.clone(), lossless, original: v.lossless, processed: v.processed }),
            }
        }
    }
    out
}

/// 形式ごとに、混ぜるクリップ（多くてもロスレス 1 本と Opus 1 本。ロスレスが先）。ロスレスにできるのは、元がロスレスの素材と、加工した音だけ
/// （加工した非可逆の素材は、選んだときだけ）。FLAC と WavPack の両方があるときは、WavPack 1 本にまとめる（24 ビットの音は 32 ビット float に
/// そのまま入る。別々に鳴らすと、わずかにずれる）
pub fn stems(p: &Project, seq: &Sequence, set: &HtmlSettings) -> Vec<(Kind, HashSet<String>)> {
    let v = voices(p, seq);
    let own = |id: &str| set.sounds.get(id).copied();
    let wants = |v: &Voice| {
        let asked = v.media.iter().all(|m| own(m).unwrap_or(set.sound) == HtmlSound::Lossless);
        let named = v.media.iter().all(|m| own(m) == Some(HtmlSound::Lossless));
        (asked && v.lossless) || (named && v.processed)
    };
    if v.is_empty() {
        return Vec::new();
    }
    if mixed(seq) {
        let yes = match own(MIX) {
            Some(s) => s == HtmlSound::Lossless,
            None => v.iter().all(|v| wants(v) && v.lossless),
        };
        let k = if yes { kind(v.iter().any(|v| v.deep)) } else { Kind::Opus };
        return vec![(k, v.into_iter().map(|v| v.clip).collect())];
    }
    let mut out: BTreeMap<Kind, HashSet<String>> = BTreeMap::new();
    for x in &v {
        // トラックのプラグインは、そのトラックの音をまとめて掛けるものなので、トラックごと同じ形式に
        let whole = seq.tracks[x.track].audio_plugins.iter().any(|p| p.enabled);
        let mates: Vec<&Voice> = if whole { v.iter().filter(|o| o.track == x.track).collect() } else { vec![x] };
        let k = if mates.iter().any(|m| wants(m)) { kind(mates.iter().any(|m| m.deep)) } else { Kind::Opus };
        out.entry(k).or_default().insert(x.clip.clone());
    }
    if let Some(deep) = out.get_mut(&Kind::WavPack).map(std::mem::take) {
        let flac = out.remove(&Kind::Flac).unwrap_or_default();
        out.insert(Kind::WavPack, deep.into_iter().chain(flac).collect());
    }
    out.into_iter().rev().collect()
}

/// `on` のクリップだけが鳴る写し
pub fn only_sounds(p: &Project, seq_id: &str, on: &HashSet<String>) -> Project {
    let mut q = p.clone();
    if let Some(s) = q.sequences.iter_mut().find(|s| s.id == seq_id) {
        for c in s.tracks.iter_mut().flat_map(|t| &mut t.clips) {
            c.muted |= !on.contains(&c.id);
        }
        // ビットパーフェクトは、素材の形式のままの 1 本にする決まりなので、分けて混ぜるときは float で
        if s.settings.audio_processing == lemonteavideo_core::AudioProcessing::BitPerfect {
            s.settings.audio_processing = lemonteavideo_core::AudioProcessing::Float32;
        }
    }
    q
}
