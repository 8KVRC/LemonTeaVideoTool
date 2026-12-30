//! 手ブレ補正を合成に効かせる: 素材の動きの解析結果（`lemonteavideo_media::stabilize`）から補正量を求め、
//! クリップの位置・回転・拡大率に足し込む。解析結果と補正量はメモリにも持っておく（フレームごとに読み直さない）。

use lemonteavideo_core::{Clip, ClipSource, Media, Project, Rational, Stabilize, Transform};
use lemonteavideo_media::stabilize::{self as ms, Motion};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

/// 素材のファイルを見分ける文字列。指紋があれば指紋（場所が変わっても同じ）、なければパス。
/// 映像の処理は入れない（音声のラウドネスの鍵など、映像の処理に関係のないものに使う。A104）
pub fn source_key(m: &Media) -> String {
    match &m.fingerprint {
        Some(f) => format!("fp:{}:{}", f.size, f.sample_hash),
        None => format!("path:{}", m.path),
    }
}

/// 素材の映像を見分ける文字列（解析結果の保存先を決める）。`source_key` に映像の処理の印を足したもの
pub fn media_key(m: &Media) -> String {
    let base = source_key(m);
    // 映像の処理（インターレース解除など）が違えばフレームも違うので、解析も別にする
    match m.fx_signature() {
        Some(s) => format!("{base}:fx:{:016x}", fnv(&s)),
        None => base,
    }
}

fn fnv(s: &str) -> u64 {
    s.bytes().fold(0xcbf29ce484222325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100000001b3))
}

/// 補正量（フレームごと）と拡大率
pub struct Corrections {
    pub fps: f64,
    pub corr: Vec<[f32; 3]>,
    /// 解析した区間ごとの自動の拡大率（幅 / 高さ = aspect のとき。`ms::auto_zooms`）
    pub auto_zooms: Vec<(usize, usize, f64)>,
}

/// 保存ファイルの印（`ms::stamp`）
type Stamp = Option<(std::time::SystemTime, u64)>;

#[derive(Default)]
struct Cache {
    /// 解析結果と、読んだときの保存ファイルの印
    motion: HashMap<String, (Stamp, Option<Arc<Motion>>)>,
    corr: HashMap<(String, u64, u64), Arc<Corrections>>,
}

fn cache() -> &'static Mutex<Cache> {
    static C: OnceLock<Mutex<Cache>> = OnceLock::new();
    C.get_or_init(Default::default)
}

/// 解析結果（保存してあるもの。なければ None）。保存ファイルが変わっていたら（解析が進んだ・別のプロセスで解析した・
/// キャッシュを消した）読み直す。覚えたままにすると、画面で解析している間に一度読んだプロセス（MCP からの操作など）が、
/// 「無し」や途中の結果をプロセスが終わるまで使い続けていた
pub fn motion(key: &str) -> Option<Arc<Motion>> {
    let now = ms::stamp(key);
    let mut c = cache().lock().unwrap();
    if let Some((st, m)) = c.motion.get(key) {
        if *st == now {
            return m.clone();
        }
    }
    let m = now.and_then(|_| ms::load(key)).map(Arc::new);
    c.motion.insert(key.to_string(), (now, m.clone()));
    c.corr.retain(|k, _| k.0 != key);
    m
}

/// 解析し直したときに、メモリの結果を差し替える
pub fn set_motion(key: &str, m: Motion) {
    let st = ms::stamp(key);
    let mut c = cache().lock().unwrap();
    c.motion.insert(key.to_string(), (st, Some(Arc::new(m))));
    c.corr.retain(|k, _| k.0 != key);
}

fn corrections(key: &str, smooth_secs: f64, aspect: f64) -> Option<Arc<Corrections>> {
    // 先に解析結果を確かめる（変わっていれば、前の結果から作った補正量も捨てる）
    let m = motion(key)?;
    let ck = (key.to_string(), smooth_secs.to_bits(), aspect.to_bits());
    if let Some(c) = cache().lock().unwrap().corr.get(&ck) {
        return Some(c.clone());
    }
    let corr = ms::corrections(&m, smooth_secs);
    let auto_zooms = ms::auto_zooms(&m, &corr, aspect);
    let c = Arc::new(Corrections { fps: m.fps, corr, auto_zooms });
    cache().lock().unwrap().corr.insert(ck, c.clone());
    Some(c)
}

/// 素材の時刻 `media_time` で手ブレ補正が掛ける拡大率（設定の値か、解析から求めた自動の値）。解析がなければ None（合成でも補正しない）。
/// プレビューの変形の枠（editor `transform_ui`）も、これを掛けて実際の絵の大きさに合わせる（A105）
pub fn zoom(project: &Project, media_id: &str, media_time: f64, st: &Stabilize) -> Option<f64> {
    let m = project.media(media_id)?;
    let v = m.video_out()?;
    if v.still || v.width == 0 || v.height == 0 {
        return None;
    }
    let c = corrections(&media_key(m), st.smooth_secs, v.width as f64 / v.height as f64)?;
    Some(st.zoom.unwrap_or_else(|| ms::zoom_at(&c.auto_zooms, frame_index(media_time, c.fps))))
}

/// 素材の時刻のフレームの番号（合成が映すフレームと同じ選び方。`FRAME_EPS`）
fn frame_index(media_time: f64, fps: f64) -> usize {
    ((media_time + lemonteavideo_media::cursor::eps(1.0 / fps.max(1e-6))) * fps).floor().max(0.0) as usize
}

/// 素材 `media_id` の時刻 `media_time` に手ブレ補正を掛けた変形。`seq_w` / `seq_h` はシーケンスの大きさ。
/// 解析結果がまったくないときは None（補正も拡大もしない。書き出しの前に `missing` で知らせる）。
/// 一部だけ解析したときは、解析していないフレームは補正なしで拡大だけする
pub fn apply(project: &Project, media_id: &str, media_time: f64, st: &Stabilize, user: Option<&Transform>, seq_w: f64, seq_h: f64) -> Option<Transform> {
    let m = project.media(media_id)?;
    let v = m.video_out()?;
    if v.still || v.width == 0 || v.height == 0 {
        return user.cloned();
    }
    let aspect = v.width as f64 / v.height as f64;
    // 画面に収めたときの幅（シーケンスの画素）
    let fit_w = seq_w.min(seq_h * aspect);
    let c = corrections(&media_key(m), st.smooth_secs, aspect)?;
    let i = frame_index(media_time, c.fps);
    // 強さ（0〜100%）: 打ち消す揺れの割合。拡大率はそのまま（強さを時間で変えても画面の大きさが動かない）
    let w = (st.strength / 100.0).clamp(0.0, 1.0) as f32;
    let k = c.corr.get(i).copied().unwrap_or_default().map(|v| v * w);
    let zoom = st.zoom.unwrap_or_else(|| ms::zoom_at(&c.auto_zooms, i));
    let u = user.cloned().unwrap_or(Transform { x: 0.0, y: 0.0, scale: 1.0, rotation_deg: 0.0, opacity: 1.0, aspect_x: 1.0, aspect_y: 1.0 });
    // 補正（素材の中で ずらす・回す → 拡大）を先に、ユーザーの変形を後に掛ける。拡大すると揺れも拡大されるので、ずらす量も拡大率倍
    let (ox, oy) = (k[0] as f64 * fit_w * zoom, k[1] as f64 * fit_w * zoom);
    let (s, cs) = u.rotation_deg.to_radians().sin_cos();
    Some(Transform {
        x: u.x + u.scale * (ox * cs - oy * s),
        y: u.y + u.scale * (ox * s + oy * cs),
        scale: u.scale * zoom,
        rotation_deg: u.rotation_deg + (k[2] as f64).to_degrees(),
        opacity: u.opacity,
        aspect_x: u.aspect_x,
        aspect_y: u.aspect_y,
    })
}

/// クリップの前後も少し解析する（なめらかにするときに使う）
pub const MARGIN: f64 = 2.0;

/// 解析する素材と範囲
pub struct Target {
    pub media_id: String,
    pub key: String,
    pub name: String,
    pub fps: f64,
    pub from: f64,
    pub to: f64,
}

/// クリップが映す素材と、その範囲（マルチカメラは、クリップの範囲で選ばれているアングルの素材）
pub fn targets(project: &Project, clip: &Clip) -> Vec<Target> {
    let mut spans: Vec<(String, f64, f64)> = Vec::new();
    let mut add = |id: &str, t: f64| match spans.iter_mut().find(|s| s.0 == id) {
        Some(s) => {
            s.1 = s.1.min(t);
            s.2 = s.2.max(t);
        }
        None => spans.push((id.to_string(), t, t)),
    };
    match &clip.source {
        // 解析するのは素材の映像トラックだけ。別の映像トラック（映像が何本もあるファイルの）のクリップは合成でも補正しない（A103）
        ClipSource::Media { media_id, stream_index } if project.media(media_id).is_some_and(|m| m.other_video_stream(*stream_index).is_some()) => return vec![],
        ClipSource::Media { media_id, .. } => {
            add(media_id, clip.source_in.as_f64());
            add(media_id, clip.source_end().as_f64());
        }
        ClipSource::Sequence { timeline_id, angle_id: Some(angle), .. } => {
            let Some(mc) = project.sequence(timeline_id) else { return vec![] };
            // アングルのトラックのクリップごとに、使っている範囲を過不足なく（素材の切れ目の前後も漏らさない）
            let (from, to) = (clip.source_in, clip.source_end());
            for c in mc.track(angle).into_iter().flat_map(|t| t.clips.iter()).filter(|c| !c.disabled) {
                let ClipSource::Media { media_id, stream_index } = &c.source else { continue };
                let (a, b) = (c.start.max(from), c.end().min(to));
                if a >= b || project.media(media_id).is_some_and(|m| m.other_video_stream(*stream_index).is_some()) {
                    continue;
                }
                let at = |t: Rational| if c.reverse && !c.freeze { (c.source_in + (c.end() - t) * c.speed).as_f64() } else { c.local_time(t).as_f64() };
                add(media_id, at(a));
                add(media_id, at(b));
            }
        }
        _ => {}
    }
    spans
        .into_iter()
        .filter_map(|(id, a, b)| {
            let m = project.media(&id)?;
            // 映像の処理（インターレース解除）のあとのフレームレートで解析する
            let v = m.video_out()?;
            if v.still {
                return None;
            }
            let name = std::path::Path::new(&m.path).file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            let dur = m.info.as_ref().map(|i| i.duration.as_f64()).unwrap_or(b + MARGIN);
            Some(Target { key: media_key(m), media_id: id, name, fps: v.frame_rate.as_f64().max(1.0), from: (a - MARGIN).max(0.0), to: (b + MARGIN).min(dur) })
        })
        .collect()
}

/// 解析済みの割合（0〜1）
pub fn coverage(t: &Target) -> f64 {
    motion(&t.key).map(|m| if (m.fps - t.fps).abs() < 1e-6 { m.coverage(t.from, t.to) } else { 0.0 }).unwrap_or(0.0)
}

/// 書き出す前の確かめ: タイムライン `seq_id`（中のグループも）で手ブレ補正を付けたクリップのうち、動きの解析が足りない素材
/// （素材の名前, 解析済みの割合）。解析が無い素材は補正なしで、途中までの素材は解析していない所だけ補正なしで書き出される
pub fn missing(project: &Project, seq_id: &str) -> Vec<(String, f64)> {
    let mut out: Vec<(String, f64)> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    // (シーケンス, そのトラックだけ): マルチカメラは、外のクリップが選んでいるアングルのトラックの中のクリップ
    // (中のクリップの手ブレ補正もアングルの映像に効く。`timeline::TimelineView::angle_content`)
    let mut stack: Vec<(String, Option<String>)> = vec![(seq_id.to_string(), None)];
    while let Some((id, only)) = stack.pop() {
        if !seen.insert((id.clone(), only.clone())) {
            continue;
        }
        let Some(seq) = project.sequence(&id) else { continue };
        for clip in seq.tracks.iter().filter(|t| only.as_ref().is_none_or(|o| *o == t.id)).flat_map(|t| t.clips.iter()) {
            if let ClipSource::Sequence { timeline_id, angle_id, .. } = &clip.source {
                stack.push((timeline_id.clone(), angle_id.clone()));
            }
            if clip.stabilize.is_none() {
                continue;
            }
            for t in targets(project, clip) {
                let c = coverage(&t);
                if c < 0.95 && !out.iter().any(|o| o.0 == t.name) {
                    out.push((t.name, c));
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 別の映像トラックのクリップは解析の対象にしない (合成でも補正しない。A103)。
    /// ラウドネスの鍵に使う source_key は映像の処理で変わらない (A104)
    #[test]
    fn other_video_stream_and_source_key() {
        use lemonteavideo_core::command::{Command, Editor};
        use lemonteavideo_core::{Deinterlace, MediaInfo, SequenceSettings, SourceFx, TrackKind, VideoInfo};
        let r = Rational::integer;
        let vi = |idx: u32| VideoInfo { stream_index: idx, audio_streams: Vec::new(), codec: "h264".into(), width: 1440, height: 1080, frame_rate: r(30), pix_fmt: "yuv420p".into(), vfr_suspected: false, alpha: None, still: false, color_space: None, scan: None, sample_aspect: None, hdr: None, vr: Default::default(), turn: Default::default(), fill: None };
        let info = MediaInfo { video_tracks: vec![vi(0), vi(1)], duration: r(100), video: Some(vi(0)), audio: vec![] };
        let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
        let m = ed.apply(Command::AddMedia { path: "rec.ts".into(), info: Some(info), proxy: None, fingerprint: None }).unwrap().created[0].clone();
        let seq = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: None }).unwrap().created[0].clone();
        let v = ed.apply(Command::AddTrack { timeline_id: seq.clone(), kind: TrackKind::Video, name: "V1".into() }).unwrap().created[0].clone();
        let mut add = |stream: Option<u32>, start: i64| {
            let src = ClipSource::Media { media_id: m.clone(), stream_index: stream };
            let id = ed.apply(Command::AddClip { timeline_id: seq.clone(), track_id: v.clone(), source: src, start: r(start), source_in: r(0), duration: r(2), link: None }).unwrap().created[0].clone();
            id
        };
        let (main, other) = (add(None, 0), add(Some(1), 5));
        let clip = |id: &str| {
            let s = ed.project.sequence(&seq).unwrap();
            let (ti, ci) = s.find_clip(id).unwrap();
            s.tracks[ti].clips[ci].clone()
        };
        assert_eq!(targets(&ed.project, &clip(&main)).len(), 1);
        assert!(targets(&ed.project, &clip(&other)).is_empty(), "別の映像トラックは解析しない");
        let before = (source_key(ed.project.media(&m).unwrap()), media_key(ed.project.media(&m).unwrap()));
        let fx = SourceFx { deinterlace: Deinterlace::Quality, ..Default::default() };
        ed.project.media.iter_mut().find(|x| x.id == m).unwrap().fx = Some(fx);
        let after = (source_key(ed.project.media(&m).unwrap()), media_key(ed.project.media(&m).unwrap()));
        assert_eq!(before.0, after.0, "映像の処理でラウドネスの鍵が変わる");
        assert_ne!(before.1, after.1, "手ブレの解析は映像の処理ごと");
    }

    /// 変形の枠に使う拡大率は、合成の apply と同じ (設定の値か自動の値。解析がなければ None。A105)
    #[test]
    fn zoom_matches_apply() {
        use lemonteavideo_core::command::{Command, Editor};
        use lemonteavideo_core::{MediaInfo, SequenceSettings, VideoInfo};
        let r = Rational::integer;
        let vi = VideoInfo { stream_index: 0, audio_streams: Vec::new(), codec: "h264".into(), width: 1920, height: 1080, frame_rate: r(30), pix_fmt: "yuv420p".into(), vfr_suspected: false, alpha: None, still: false, color_space: None, scan: None, sample_aspect: None, hdr: None, vr: Default::default(), turn: Default::default(), fill: None };
        let path = format!("zoom-test-{}-{:?}.mov", std::process::id(), std::time::SystemTime::now());
        let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
        let m = ed.apply(Command::AddMedia { path, info: Some(MediaInfo { video_tracks: vec![], duration: r(10), video: Some(vi), audio: vec![] }), proxy: None, fingerprint: None }).unwrap().created[0].clone();
        let st = Stabilize::default();
        assert!(zoom(&ed.project, &m, 0.5, &st).is_none(), "解析がないのに拡大する");
        let key = media_key(ed.project.media(&m).unwrap());
        ms::save(&key, &Motion { fps: 30.0, frames: (0..60).map(|i| Some([0.02 * ((i % 7) as f32 - 3.0) / 3.0, 0.01, 0.0])).collect() });
        let z = zoom(&ed.project, &m, 0.5, &st).unwrap();
        let tf = apply(&ed.project, &m, 0.5, &st, None, 1920.0, 1080.0).unwrap();
        assert!((tf.scale - z).abs() < 1e-9 && z > 1.0, "{z} / {}", tf.scale);
        let fixed = Stabilize { zoom: Some(1.25), ..Stabilize::default() };
        assert_eq!(zoom(&ed.project, &m, 0.5, &fixed), Some(1.25));
        // 強さ: 打ち消す揺れの割合 (0 で手持ちのまま、50 で半分)。拡大率は強さによらない
        let at = |strength: f64| apply(&ed.project, &m, 0.5, &Stabilize { strength, ..st }, None, 1920.0, 1080.0).unwrap();
        let (full, half, none) = (at(100.0), at(50.0), at(0.0));
        assert!(full.x.abs() > 1.0, "揺れの補正がない {}", full.x);
        assert!((half.x - full.x / 2.0).abs() < 1e-3 && (half.y - full.y / 2.0).abs() < 1e-3, "{half:?} / {full:?}");
        assert!(none.x.abs() < 1e-9 && none.y.abs() < 1e-9 && none.rotation_deg.abs() < 1e-9, "{none:?}");
        assert!((none.scale - z).abs() < 1e-9 && (half.scale - z).abs() < 1e-9);
        if let Some(p) = ms::cache_file(&key) {
            let _ = std::fs::remove_file(p);
        }
    }

    /// 一度「無し」と読んだ解析結果でも、あとで保存されたら読み直す。途中の保存も、続きが保存されたら新しい方を使う（A61）
    #[test]
    fn motion_follows_saved_file() {
        let key = format!("test:stabilize-cache:{}:{:?}", std::process::id(), std::time::SystemTime::now());
        assert!(motion(&key).is_none());
        let part = Motion { fps: 30.0, frames: vec![None, Some([0.01, 0.0, 0.0])] };
        ms::save(&key, &part);
        assert_eq!(motion(&key).as_deref(), Some(&part), "保存したのに無しのまま");
        let c1 = corrections(&key, 1.0, 16.0 / 9.0).unwrap();
        assert_eq!(c1.corr.len(), 2);
        // 続きを解析して保存し直す（大きさが変わる）
        let full = Motion { fps: 30.0, frames: vec![None, Some([0.01, 0.0, 0.0]), Some([0.02, 0.0, 0.0]), Some([-0.01, 0.0, 0.0])] };
        ms::save(&key, &full);
        assert_eq!(motion(&key).as_deref(), Some(&full), "途中の結果のまま");
        assert_eq!(corrections(&key, 1.0, 16.0 / 9.0).unwrap().corr.len(), 4, "前の補正量のまま");
        // 後始末（キャッシュのフォルダの、この試験のファイルだけ）
        if let Some(p) = ms::cache_file(&key) {
            let _ = std::fs::remove_file(p);
        }
        assert!(motion(&key).is_none(), "消したのに残っている");
    }

    /// 手ブレ補正を付けたクリップの素材の解析が無いと、書き出しの前に知らせる（グループの中も。A60）
    #[test]
    fn missing_analysis_is_reported() {
        use lemonteavideo_core::command::{Command, Editor};
        use lemonteavideo_core::{SequenceSettings, TrackKind};
        let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testmedia/cam2.mov");
        if !p.is_file() {
            return;
        }
        let Ok(info) = lemonteavideo_media::probe::probe(&p) else { return };
        let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
        let m = ed.apply(Command::AddMedia { path: p.to_string_lossy().into(), info: Some(info), proxy: None, fingerprint: None }).unwrap().created[0].clone();
        let seq = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: None }).unwrap().created[0].clone();
        let v = ed.apply(Command::AddTrack { timeline_id: seq.clone(), kind: TrackKind::Video, name: "V1".into() }).unwrap().created[0].clone();
        let src = ClipSource::Media { media_id: m.clone(), stream_index: None };
        let c = ed.apply(Command::AddClip { timeline_id: seq.clone(), track_id: v, source: src, start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::integer(1), link: None }).unwrap().created[0].clone();
        assert!(missing(&ed.project, &seq).is_empty(), "手ブレ補正を付けていないのに知らせる");
        ed.apply(Command::SetClipStabilize { timeline_id: seq.clone(), clip_id: c, stabilize: Some(Stabilize::default()) }).unwrap();
        // この PC のキャッシュに、この素材の解析がすでにあれば知らせないのが正しいので、無いときだけ確かめる
        let key = media_key(ed.project.media(&m).unwrap());
        let had = ms::cache_file(&key).is_some();
        let got = missing(&ed.project, &seq);
        if !had {
            assert_eq!(got.len(), 1, "{got:?}");
            assert!(got[0].0.contains("cam2"));
            assert!(crate::stabilize_note(&ed.project, &seq).unwrap().contains("cam2"));
        }
    }
}
