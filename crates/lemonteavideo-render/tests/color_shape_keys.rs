//! トーンカーブ・LUT のファイルのキーフレーム（形の値）の合成: キーフレームの間は前後の形の表・LUT を CPU で混ぜてから
//! グレードのプログラムに入れるので、GPU の合成も CPU と同じ絵になる。プレビューと書き出しは同じ合成（`TimelineView` → `Compositor`）。
//! 段数・範囲の違う 2 つの LUT（混ぜた格子を作り直す）、LUT なしとの間（強さを割合ぶん弱める）も確かめる

use lemonteavideo_core::color::{LutRef, ToneCurves};
use lemonteavideo_core::command::{Command, Editor};
use lemonteavideo_core::keyframe::{Param, NEW_SHAPE};
use lemonteavideo_core::*;
use lemonteavideo_render::compose::Compositor;
use lemonteavideo_render::timeline::TimelineView;

fn info(w: u32, h: u32) -> MediaInfo {
    MediaInfo {
        video_tracks: Vec::new(),
        duration: Rational::integer(100),
        video: Some(VideoInfo {
            stream_index: 0,
            audio_streams: Vec::new(),
            codec: "hevc".into(),
            width: w,
            height: h,
            frame_rate: Rational::integer(30),
            pix_fmt: "yuv420p".into(),
            vfr_suspected: false,
            alpha: None,
            still: false,
            color_space: None,
            scan: None,
            sample_aspect: None,
            hdr: None,
            vr: Default::default(), turn: Default::default(), fill: None,
        }),
        audio: Vec::new(),
    }
}

/// `n` 段の .cube を書く（`f` は 0〜1 の入力 → 出力。範囲は `lo`〜`hi`）
fn cube(dir: &std::path::Path, name: &str, n: usize, lo: f32, hi: f32, f: &dyn Fn([f32; 3]) -> [f32; 3]) -> String {
    let mut t = format!("LUT_3D_SIZE {n}\nDOMAIN_MIN {lo} {lo} {lo}\nDOMAIN_MAX {hi} {hi} {hi}\n");
    let at = |i: usize| lo + (hi - lo) * i as f32 / (n - 1) as f32;
    for b in 0..n {
        for g in 0..n {
            for r in 0..n {
                let o = f([at(r), at(g), at(b)]);
                t += &format!("{:.6} {:.6} {:.6}\n", o[0], o[1], o[2]);
            }
        }
    }
    let p = dir.join(name);
    std::fs::write(&p, t).unwrap();
    p.to_string_lossy().into_owned()
}

fn diff(a: &[u8], b: &[u8]) -> (u8, f64) {
    let max = a.iter().zip(b).map(|(x, y)| x.abs_diff(*y)).max().unwrap_or(0);
    (max, a.iter().zip(b).map(|(x, y)| x.abs_diff(*y) as f64).sum::<f64>() / a.len().max(1) as f64)
}

#[test]
fn shape_keyframes_cpu_and_gpu() {
    let Some(media) = lemonteavideo_core::testsupport::testmedia("Proxies/cam1_Proxy.mov") else { return };
    let dir = std::env::temp_dir().join(format!("ltv_shape_keys_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // 段数・範囲の違う 2 つの LUT
    let warm = cube(&dir, "warm.cube", 9, 0.0, 1.0, &|c| [(c[0] * 1.15 + 0.03).min(1.0), c[1].powf(0.9), c[2] * 0.75]);
    let teal = cube(&dir, "teal.cube", 17, -0.1, 1.2, &|c| [c[0] * 0.8, (c[1] * 1.05).min(1.2), c[2].max(0.0).powf(0.8)]);

    let (w, h) = (640, 360);
    let st = SequenceSettings { width: w, height: h, frame_rate: Rational::integer(30), edit_extended: true, color_extended: true, ..Default::default() };
    let mut ed = Editor::new(Project::new("t", st.clone()));
    let m = ed.apply(Command::AddMedia { path: "a".into(), info: Some(info(640, 360)), proxy: None, fingerprint: None }).unwrap().created[0].clone();
    let tl = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: Some(st) }).unwrap().created[0].clone();
    let vt = ed.apply(Command::AddTrack { timeline_id: tl.clone(), kind: TrackKind::Video, name: "V1".into() }).unwrap().created[0].clone();
    let c = ed.apply(Command::AddClip { timeline_id: tl.clone(), track_id: vt, source: ClipSource::Media { media_id: m, stream_index: None }, start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::integer(10), link: None }).unwrap().created[0].clone();
    let s_curve = ToneCurves { luma: vec![[0.0, 0.0], [0.25, 0.15], [0.75, 0.88], [1.0, 1.0]], ..Default::default() };
    let red_lift = ToneCurves { red: vec![[0.0, 0.1], [0.5, 0.62], [1.0, 1.0]], blue: vec![[0.0, 0.0], [1.0, 0.85]], ..Default::default() };
    ed.apply(Command::SetClipColor { timeline_id: tl.clone(), clip_id: c.clone(), color: Some(ColorCorrection { curves: s_curve.clone(), lut: Some(LutRef { path: warm.clone(), strength: 90.0 }), ..Default::default() }) }).unwrap();
    let k = |t: i64| Keyframe { time: Rational::integer(t), value: NEW_SHAPE, interp: Default::default(), handles: None };
    for p in [Param::Curves, Param::LutFile] {
        ed.apply(Command::SetClipKeyframes { timeline_id: tl.clone(), clip_id: c.clone(), param: p, keyframes: vec![k(0), k(4), k(8)] }).unwrap();
    }
    let mut cc = ed.project.sequence(&tl).unwrap().tracks[0].clips[0].color.clone().unwrap();
    cc.curve_keys[1] = red_lift.clone();
    cc.lut_keys[1] = teal.clone();
    cc.lut_keys[2] = String::new();
    ed.apply(Command::SetClipColor { timeline_id: tl.clone(), clip_id: c.clone(), color: Some(cc) }).unwrap();

    let resolve = move |_: &str| Some(media.clone());
    let frames_at = |t: f64| TimelineView::new(&ed.project, &tl).unwrap().frame_at(t);
    let mut cpu = Compositor::new(w, h, 640, false, Box::new(resolve.clone()));
    let render = |cpu: &mut Compositor, t: f64| {
        let mut a = Vec::new();
        cpu.render_rgba(&frames_at(t), &mut a).unwrap();
        a
    };
    // 1 秒: 区間の途中（前後の形・LUT を混ぜる）、4 秒: キーフレームちょうど、6 秒: teal → LUT なし
    let times = [1.0, 2.0, 4.0, 6.0, 9.0];
    let pics: Vec<Vec<u8>> = times.iter().map(|t| render(&mut cpu, *t)).collect();
    // 途中の絵はキーフレームの絵と違い、時刻で変わり続ける
    assert!(diff(&pics[0], &pics[2]).1 > 1.0 && diff(&pics[0], &pics[1]).1 > 0.3, "途中で変わっていない");
    // 9 秒（LUT なし・カーブは最後の形）: 同じ形を固定の値で付けた絵と同じ
    {
        let mut e2 = Editor::new(ed.project.clone());
        let tl2 = tl.clone();
        for p in [Param::Curves, Param::LutFile] {
            e2.apply(Command::SetClipKeyframes { timeline_id: tl2.clone(), clip_id: c.clone(), param: p, keyframes: Vec::new() }).unwrap();
        }
        // 外すと頭（0 秒）の形が残るので、最後の形を固定の値にし直す
        e2.apply(Command::SetClipColor { timeline_id: tl2.clone(), clip_id: c.clone(), color: Some(ColorCorrection { curves: s_curve.clone(), lut: None, ..Default::default() }) }).unwrap();
        let f = TimelineView::new(&e2.project, &tl2).unwrap().frame_at(9.0);
        let mut b = Vec::new();
        cpu.render_rgba(&f, &mut b).unwrap();
        let (max, mean) = diff(&pics[4], &b);
        assert!(max <= 1, "最後のキーフレームより後: max {max} mean {mean}");
    }
    // GPU（色拡張の 32-bit float が使えるときはそれで、使えなければ 16-bit float）でも同じ絵
    let g = match lemonteavideo_render::gpu::Gpu::headless() {
        Ok(g) => g,
        Err(e) => {
            eprintln!("GPU がないので飛ばす: {e:#}");
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }
    };
    let ext = g.supports_float32();
    let mut gc = lemonteavideo_render::gpu::GpuCompositor::new(g, w, h, 640, false, Box::new(resolve)).unwrap().with_extended(ext).unwrap();
    // 動画の色差の補間は CPU と GPU で少し違う（`gpu::tests::matches_cpu_video_420`）。時刻ごとに、補正なしで両方の差が 1 以下の画素だけを比べる
    for (t, a) in times.iter().zip(&pics) {
        let plain: Vec<_> = frames_at(*t)
            .into_iter()
            .map(|mut f| {
                for l in &mut f.layers {
                    l.color = None;
                }
                f
            })
            .collect();
        let (mut pa, mut pb) = (Vec::new(), Vec::new());
        cpu.render_rgba(&plain, &mut pa).unwrap();
        gc.render_rgba(&plain, &mut pb).unwrap();
        let same: Vec<bool> = pa.chunks(4).zip(pb.chunks(4)).map(|(x, y)| x.iter().zip(y).all(|(p, q)| p.abs_diff(*q) <= 1)).collect();
        let n_same = same.iter().filter(|s| **s).count();
        assert!(n_same > same.len() / 4, "比べられる画素が少なすぎる ({n_same})");
        let mut b = Vec::new();
        gc.render_rgba(&frames_at(*t), &mut b).unwrap();
        let (all_max, all_mean) = diff(a, &b);
        let max = a.chunks(4).zip(b.chunks(4)).zip(&same).filter(|(_, s)| **s).map(|((x, y), _)| x.iter().zip(y).map(|(p, q)| p.abs_diff(*q)).max().unwrap_or(0)).max().unwrap_or(0);
        eprintln!("{t} 秒: CPU と GPU (色拡張 {ext}) 比べた画素 {n_same} の中で max {max} / 全体 max {all_max} mean {all_mean:.4}");
        // 入力の差 1 がカーブ・LUT の急な所で 2〜3 倍になる分だけ
        assert!(max <= 4, "{t} 秒: max {max}");
        assert!(all_mean < 2.0, "{t} 秒: mean {all_mean}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}
