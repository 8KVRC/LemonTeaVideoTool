//! 編集拡張（キーフレーム）: 補間の式・コマンド・オフにできない仕組み・保存形式

use lemonteavideo_core::keyframe::{Param, PartValue, eval, upsert};
use lemonteavideo_core::*;

fn k(t: i64, v: f64) -> Keyframe {
    Keyframe::new(Rational::integer(t), v)
}

/// 補間: リニア・停止・イーズ・ベジェ。範囲の外は端の値
#[test]
fn interpolation() {
    let mut keys = vec![k(0, 0.0), k(10, 100.0)];
    assert_eq!(eval(&keys, -1.0), Some(0.0));
    assert_eq!(eval(&keys, 20.0), Some(100.0));
    assert!((eval(&keys, 5.0).unwrap() - 50.0).abs() < 1e-9);
    assert_eq!(eval(&[], 1.0), None);
    keys[0].interp = Interp::Hold;
    assert_eq!(eval(&keys, 9.99), Some(0.0));
    assert_eq!(eval(&keys, 10.0), Some(100.0));
    // イーズイン: 前半はリニアより遅い。イーズアウト: 速い。両方: 真ん中は 50
    keys[0].interp = Interp::EaseIn;
    assert!(eval(&keys, 2.5).unwrap() < 25.0);
    keys[0].interp = Interp::EaseOut;
    assert!(eval(&keys, 2.5).unwrap() > 25.0);
    keys[0].interp = Interp::EaseInOut;
    assert!((eval(&keys, 5.0).unwrap() - 50.0).abs() < 1e-6);
    // 端はキーフレームの値
    assert!((eval(&keys, 0.0).unwrap()).abs() < 1e-9 && (eval(&keys, 10.0).unwrap() - 100.0).abs() < 1e-9);
    // ベジェ: ハンドルを省略すると直線。イーズと同じハンドルにすればイーズと同じ曲線。行き過ぎも作れる
    keys[0].interp = Interp::Bezier;
    assert!((eval(&keys, 3.0).unwrap() - 30.0).abs() < 1e-6);
    let mut e = keys.clone();
    e[0].interp = Interp::EaseInOut;
    keys[0].handles = Some(e[0].handles_for(100.0));
    for t in [1.0, 3.3, 5.0, 8.7] {
        assert!((eval(&keys, t).unwrap() - eval(&e, t).unwrap()).abs() < 1e-6, "{t}");
    }
    keys[0].handles = Some([0.5, 200.0, 0.5, 0.0]);
    assert!(eval(&keys, 4.0).unwrap() > 100.0);
    // 値は時刻に沿って連続（細かく見ても飛ばない）
    let mut prev = eval(&keys, 0.0).unwrap();
    for i in 1..=1000 {
        let v = eval(&keys, i as f64 / 100.0).unwrap();
        assert!((v - prev).abs() < 2.0, "{i}");
        prev = v;
    }
    // 置く: 同じ時刻は値だけ変える。間に入れる
    let mut keys = vec![k(0, 0.0), k(10, 100.0)];
    upsert(&mut keys, Rational::integer(10), 50.0);
    upsert(&mut keys, Rational::integer(5), 20.0);
    assert_eq!(keys.iter().map(|k| (k.time.as_f64(), k.value)).collect::<Vec<_>>(), vec![(0.0, 0.0), (5.0, 20.0), (10.0, 50.0)]);
}

struct T {
    ed: Editor,
    s: String,
    v: String,
    clip: String,
}

fn setup() -> T {
    let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
    let s = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: None }).unwrap().created[0].clone();
    let v = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Video, name: "V1".into() }).unwrap().created[0].clone();
    let text = ClipSource::Text { text: "a".into(), style: TextStyle::default() };
    let clip = ed.apply(Command::AddClip { timeline_id: s.clone(), track_id: v.clone(), source: text, start: Rational::integer(10), source_in: Rational::ZERO, duration: Rational::integer(10), link: None }).unwrap().created[0].clone();
    T { ed, s, v, clip }
}

fn settings(t: &T) -> SequenceSettings {
    t.ed.project.sequence(&t.s).unwrap().settings.clone()
}

fn clip(t: &T, id: &str) -> Clip {
    let s = t.ed.project.sequence(&t.s).unwrap();
    let (ti, ci) = s.find_clip(id).unwrap();
    s.tracks[ti].clips[ci].clone()
}

/// 編集拡張: オンのときだけキーフレームを付けられる。使っているあいだ（中のグループも）はオフにできない
#[test]
fn edit_extended_locks() {
    let mut t = setup();
    let set = |t: &mut T, id: &str, p: Param, keys: Vec<Keyframe>| t.ed.apply(Command::SetClipKeyframes { timeline_id: t.s.clone(), clip_id: id.into(), param: p, keyframes: keys });
    let c = t.clip.clone();
    let e = set(&mut t, &c, Param::X, vec![k(0, 0.0), k(5, 100.0)]).unwrap_err();
    assert!(e.to_string().contains("編集拡張"), "{e}");
    let on = SequenceSettings { edit_extended: true, ..settings(&t) };
    t.ed.apply(Command::SetTimelineSettings { timeline_id: t.s.clone(), settings: on.clone(), adjust: None }).unwrap();
    set(&mut t, &c, Param::X, vec![k(5, 100.0), k(0, 0.0)]).unwrap();
    // 時刻の順に並ぶ
    assert_eq!(clip(&t, &c).keyframes[&Param::X][0].time, Rational::ZERO);
    assert_eq!(t.ed.project.keyframe_users(&t.s), vec![c.clone()]);
    // 範囲の外、色拡張がオフのときの色補正は付けられない
    assert!(set(&mut t, &c, Param::Opacity, vec![k(0, 1.5)]).is_err());
    assert!(set(&mut t, &c, Param::Exposure, vec![k(0, 1.0)]).is_err());
    // オフにできない（ほかの設定は変えられる）
    let off = SequenceSettings { edit_extended: false, ..on.clone() };
    let e = t.ed.apply(Command::SetTimelineSettings { timeline_id: t.s.clone(), settings: off.clone(), adjust: None }).unwrap_err();
    assert!(e.to_string().contains("編集拡張"), "{e}");
    t.ed.apply(Command::SetTimelineSettings { timeline_id: t.s.clone(), settings: SequenceSettings { sample_rate: 44100, ..on.clone() }, adjust: None }).unwrap();
    // 保存して読み直しても同じ
    let (p2, _) = io::load_from_str(&io::to_string(&t.ed.project)).unwrap();
    assert_eq!(p2.sequences, t.ed.project.sequences);
    let j = serde_json::to_value(&clip(&t, &c)).unwrap();
    assert_eq!(j["keyframes"]["x"][1]["value"].as_f64(), Some(100.0));
    // 外すと、頭の値が固定の値になり、オフにできる
    set(&mut t, &c, Param::X, vec![]).unwrap();
    assert!(clip(&t, &c).keyframes.is_empty());
    let on2 = settings(&t);
    t.ed.apply(Command::SetTimelineSettings { timeline_id: t.s.clone(), settings: SequenceSettings { edit_extended: false, ..on2.clone() }, adjust: None }).unwrap();
    // グループの中で使っているとき
    t.ed.apply(Command::SetTimelineSettings { timeline_id: t.s.clone(), settings: on2.clone(), adjust: None }).unwrap();
    set(&mut t, &c, Param::Rotation, vec![k(0, 0.0), k(3, 90.0)]).unwrap();
    t.ed.apply(Command::GroupClips { timeline_id: t.s.clone(), clip_ids: vec![c.clone()], name: "g".into() }).unwrap();
    assert_eq!(t.ed.project.keyframe_users(&t.s).len(), 1);
    assert!(t.ed.apply(Command::SetTimelineSettings { timeline_id: t.s.clone(), settings: SequenceSettings { edit_extended: false, ..on2 }, adjust: None }).is_err());
}

/// 値の評価: キーフレームの時刻は素材の中の時刻。分割しても曲線は続き、頭をトリムしても中身に対する位置は変わらない
#[test]
fn values_follow_source_time() {
    let mut t = setup();
    let on = SequenceSettings { edit_extended: true, color_extended: true, ..settings(&t) };
    t.ed.apply(Command::SetTimelineSettings { timeline_id: t.s.clone(), settings: on, adjust: None }).unwrap();
    let c = t.clip.clone();
    t.ed.apply(Command::SetClipKeyframes { timeline_id: t.s.clone(), clip_id: c.clone(), param: Param::Opacity, keyframes: vec![k(0, 0.0), k(10, 1.0)] }).unwrap();
    let cl = clip(&t, &c);
    // タイムラインの 15 秒 = 素材の 5 秒
    assert!((cl.transform_at(cl.local_time(Rational::integer(15)).as_f64()).unwrap().opacity - 0.5).abs() < 1e-9);
    // 分割: 右のクリップも同じ曲線
    let o = t.ed.apply(Command::SplitClip { timeline_id: t.s.clone(), clip_id: c.clone(), at: Rational::integer(14) }).unwrap();
    let right = o.created.last().cloned().unwrap();
    let r = clip(&t, &right);
    assert!((r.transform_at(r.local_time(Rational::integer(17)).as_f64()).unwrap().opacity - 0.7).abs() < 1e-9);
    // 値を変える: キーフレームのある値はその時刻にキーフレームを置き、ない値は固定の値
    t.ed.apply(Command::SetClipValues { timeline_id: t.s.clone(), clip_id: right.clone(), at: Rational::integer(16), values: vec![(Param::Opacity, 0.2), (Param::X, 30.0)] }).unwrap();
    let r = clip(&t, &right);
    assert_eq!(r.keyframes[&Param::Opacity].len(), 3);
    assert_eq!(r.transform.as_ref().unwrap().x, 30.0);
    assert!((r.value_at(Param::Opacity, 6.0) - 0.2).abs() < 1e-9);
    // 色補正のキーフレームを付けると色補正も付く（色拡張もオフにできない）。色補正を外すとキーフレームも外れる
    t.ed.apply(Command::SetClipKeyframes { timeline_id: t.s.clone(), clip_id: right.clone(), param: Param::Saturation, keyframes: vec![k(4, -100.0), k(8, 0.0)] }).unwrap();
    assert!(clip(&t, &right).color.is_some());
    assert!((clip(&t, &right).color_at(6.0).unwrap().saturation + 50.0).abs() < 1e-9);
    t.ed.apply(Command::SetClipColor { timeline_id: t.s.clone(), clip_id: right.clone(), color: None }).unwrap();
    assert!(!clip(&t, &right).is_animated(Param::Saturation));
    // 位置・サイズを元に戻すと、変形のキーフレームも外れる
    t.ed.apply(Command::SetClipTransform { timeline_id: t.s.clone(), clip_id: right.clone(), transform: None }).unwrap();
    assert!(clip(&t, &right).keyframes.is_empty());
    let _ = &t.v;
}

/// 解像度を変えて配置を合わせると、位置・拡大のキーフレームも同じ倍率で直る
#[test]
fn layout_adjust_scales_keys() {
    let mut t = setup();
    let on = SequenceSettings { edit_extended: true, ..settings(&t) };
    t.ed.apply(Command::SetTimelineSettings { timeline_id: t.s.clone(), settings: on.clone(), adjust: None }).unwrap();
    let c = t.clip.clone();
    t.ed.apply(Command::SetClipKeyframes { timeline_id: t.s.clone(), clip_id: c.clone(), param: Param::X, keyframes: vec![k(0, 0.0), k(5, 100.0)] }).unwrap();
    let half = SequenceSettings { width: on.width / 2, height: on.height / 2, ..on.clone() };
    t.ed.apply(Command::SetTimelineSettings { timeline_id: t.s.clone(), settings: half, adjust: Some(command::LayoutAdjust::Fit) }).unwrap();
    assert!((clip(&t, &c).keyframes[&Param::X][1].value - 50.0).abs() < 1e-9);
    t.ed.apply(Command::SetTimelineSettings { timeline_id: t.s.clone(), settings: on, adjust: Some(command::LayoutAdjust::Fit) }).unwrap();
    assert!((clip(&t, &c).keyframes[&Param::X][1].value - 100.0).abs() < 1e-9);
}

/// 分割: 分割位置に端のキーフレームを両側に作り、それぞれの範囲の外を消す。見た目（どの時刻の値も）は分割の前後で変わらない。
/// キーフレームの上で分けると両側で共有する。片側にしかない値・範囲の外にはみ出した値も同じ。元に戻すと元通り
#[test]
fn split_trims_keyframes_without_changing_values() {
    let mut t = setup();
    let on = SequenceSettings { edit_extended: true, color_extended: true, ..settings(&t) };
    t.ed.apply(Command::SetTimelineSettings { timeline_id: t.s.clone(), settings: on, adjust: None }).unwrap();
    let c = t.clip.clone();
    let ki = |t: i64, v: f64, i: Interp| Keyframe { interp: i, ..k(t, v) };
    let mut bz = ki(7, -50.0, Interp::Bezier);
    bz.handles = Some([0.2, 300.0, 0.7, -50.0]);
    let sets: Vec<(Param, Vec<Keyframe>)> = vec![
        // リニア → イーズイン → ベジェ（行き過ぎあり）
        (Param::X, vec![k(0, 0.0), ki(3, 100.0, Interp::EaseIn), bz, k(10, 200.0)]),
        // 停止
        (Param::Opacity, vec![ki(2, 0.2, Interp::Hold), k(6, 0.9)]),
        // 分割位置より前だけ
        (Param::Rotation, vec![ki(1, 0.0, Interp::EaseOut), k(3, 90.0)]),
        // 後ろだけ（クリップの後ろにはみ出す）
        (Param::Scale, vec![ki(8, 1.0, Interp::EaseInOut), k(12, 2.0)]),
        // 頭の前からはみ出す
        (Param::Exposure, vec![ki(-2, -1.0, Interp::EaseInOut), k(5, 1.0)]),
        (Param::Saturation, vec![k(4, -40.0)]),
    ];
    for (p, keys) in &sets {
        t.ed.apply(Command::SetClipKeyframes { timeline_id: t.s.clone(), clip_id: c.clone(), param: *p, keyframes: keys.clone() }).unwrap();
    }
    let params: Vec<Param> = sets.iter().map(|x| x.0).collect();
    let sample = |t: &T| -> Vec<f64> {
        let s = t.ed.project.sequence(&t.s).unwrap();
        let mut out = Vec::new();
        for i in 0..400 {
            let tt = Rational::new(10 * 40 + i, 40);
            let cl = s.tracks.iter().flat_map(|tr| tr.clips.iter()).find(|c| c.start <= tt && tt < c.end()).unwrap();
            let l = cl.local_time(tt).as_f64();
            out.extend(params.iter().map(|p| cl.value_at(*p, l)));
        }
        out
    };
    let before = sample(&t);
    let seq0 = t.ed.project.sequence(&t.s).unwrap().clone();
    // キーフレームの間（イーズインの途中・停止の途中）、キーフレームの上（7 秒）で分ける
    let split = |t: &mut T, at: Rational| {
        let s = t.ed.project.sequence(&t.s).unwrap();
        let id = s.tracks.iter().flat_map(|tr| tr.clips.iter()).find(|c| c.start < at && at < c.end()).unwrap().id.clone();
        t.ed.apply(Command::SplitClip { timeline_id: t.s.clone(), clip_id: id, at }).unwrap();
    };
    split(&mut t, Rational::new(29, 2));
    split(&mut t, Rational::integer(17));
    split(&mut t, Rational::new(49, 4));
    let after = sample(&t);
    for (i, (a, b)) in before.iter().zip(&after).enumerate() {
        assert!((a - b).abs() < 1e-6, "{:?} の {} 番目の時刻: 分割前 {a} / 後 {b}", params[i % params.len()], i / params.len());
    }
    // それぞれのクリップのキーフレームは範囲の中だけ
    let s = t.ed.project.sequence(&t.s).unwrap();
    let clips: Vec<&Clip> = s.tracks.iter().flat_map(|tr| tr.clips.iter()).collect();
    assert_eq!(clips.len(), 4);
    for cl in &clips {
        for (p, keys) in &cl.keyframes {
            assert!(!keys.is_empty());
            for kf in keys {
                assert!(cl.source_in <= kf.time && kf.time <= cl.source_in + cl.duration, "{} {p:?} {}", cl.id, kf.time);
            }
        }
    }
    // 7 秒のキーフレームの上で分けたところは両側で共有する
    let by_start = |st: Rational| clips.iter().find(|c| c.start == st).unwrap();
    let (l, r) = (by_start(Rational::new(29, 2)), by_start(Rational::integer(17)));
    assert_eq!(l.keyframes[&Param::X].last().unwrap().time, Rational::integer(7));
    assert_eq!(r.keyframes[&Param::X][0].time, Rational::integer(7));
    assert_eq!(r.keyframes[&Param::X][0].value, -50.0);
    // 前だけにある値は、後ろのクリップでは端の 1 つ（最後の値）
    assert_eq!(r.keyframes[&Param::Rotation].iter().map(|k| (k.time, k.value)).collect::<Vec<_>>(), vec![(Rational::integer(7), 90.0)]);
    // 元に戻すと元通り、やり直すと分割後
    let seq3 = s.clone();
    for _ in 0..3 {
        assert!(t.ed.undo());
    }
    assert_eq!(t.ed.project.sequence(&t.s).unwrap(), &seq0);
    for _ in 0..3 {
        assert!(t.ed.redo());
    }
    assert_eq!(t.ed.project.sequence(&t.s).unwrap(), &seq3);
}

/// 範囲に収める: 端の値の作り方（区間の形を保つ・端にあれば残す・外だけなら 1 つ）
#[test]
fn trim_keeps_curve() {
    use lemonteavideo_core::keyframe::trim;
    let mut ease = vec![Keyframe { interp: Interp::EaseInOut, ..k(0, 0.0) }, k(10, 100.0)];
    let orig = ease.clone();
    trim(&mut ease, Rational::new(5, 2), Rational::integer(8));
    assert_eq!(ease.len(), 2);
    for i in 25..=80 {
        let x = i as f64 / 10.0;
        assert!((eval(&ease, x).unwrap() - eval(&orig, x).unwrap()).abs() < 1e-6, "{x}");
    }
    let mut on = vec![k(0, 0.0), k(5, 1.0), k(10, 2.0)];
    trim(&mut on, Rational::integer(5), Rational::integer(20));
    assert_eq!(on.iter().map(|k| k.time).collect::<Vec<_>>(), vec![Rational::integer(5), Rational::integer(10)]);
    let mut out = vec![k(0, 3.0), k(1, 4.0)];
    trim(&mut out, Rational::integer(5), Rational::integer(6));
    assert_eq!(out.iter().map(|k| (k.time, k.value)).collect::<Vec<_>>(), vec![(Rational::integer(5), 4.0)]);
}

/// 色の値: 割合で R・G・B・A を混ぜる。読むときは "#RRGGBB" も受け付ける。分割しても色は変わらない
#[test]
fn color_values_mix_and_split() {
    use lemonteavideo_core::keyframe::{eval_param, pack_rgba, parse_rgba, rgba_hex, split_segment_rgba, trim_param, unpack_rgba};
    let white = pack_rgba([255, 255, 255, 255]);
    let red = pack_rgba(parse_rgba("#FF000080").unwrap());
    assert_eq!(rgba_hex(unpack_rgba(red)), "#FF000080");
    assert_eq!(rgba_hex([1, 2, 3, 255]), "#010203");
    let mut keys = vec![Keyframe::new(Rational::integer(0), white), Keyframe::new(Rational::integer(10), red)];
    // 真ん中: 白と赤の半分（アルファも半分）
    assert_eq!(unpack_rgba(eval_param(Param::TextColor, &keys, 5.0).unwrap()), [255, 128, 128, 192]);
    // 停止
    keys[0].interp = Interp::Hold;
    assert_eq!(eval_param(Param::TextColor, &keys, 9.9), Some(white));
    // 数の値としては混ぜない（数のまま補間すると別の色になる）
    keys[0].interp = Interp::Linear;
    assert_ne!(eval_param(Param::TextColor, &keys, 5.0), eval_param(Param::X, &keys, 5.0));
    // イーズ・ベジェ（ハンドルは割合の差）を分けても、色は分ける前と同じ（丸めの 1 段まで）
    for (interp, h) in [(Interp::EaseInOut, None), (Interp::Bezier, Some([0.2, 0.6, 0.8, -0.1])), (Interp::Linear, None)] {
        keys[0].interp = interp;
        keys[0].handles = h;
        let (l, m) = split_segment_rgba(&keys[0], &keys[1], Rational::integer(4));
        let split = vec![l, m, keys[1]];
        for t in [1.0, 3.0, 4.0, 6.5, 9.0] {
            let (a, b) = (unpack_rgba(eval_param(Param::TextColor, &keys, t).unwrap()), unpack_rgba(eval_param(Param::TextColor, &split, t).unwrap()));
            assert!(a.iter().zip(b).all(|(x, y)| (*x as i32 - y as i32).abs() <= 1), "{interp:?} {t}: {a:?} {b:?}");
        }
        let mut tr = keys.clone();
        trim_param(Param::TextColor, &mut tr, Rational::integer(2), Rational::integer(7));
        let (a, b) = (unpack_rgba(eval_param(Param::TextColor, &keys, 5.0).unwrap()), unpack_rgba(eval_param(Param::TextColor, &tr, 5.0).unwrap()));
        assert!(a.iter().zip(b).all(|(x, y)| (*x as i32 - y as i32).abs() <= 1), "{interp:?}: {a:?} {b:?}");
    }
    // "#RRGGBB" の文字で読める（MCP から）
    let k: Keyframe = serde_json::from_value(serde_json::json!({"time": Rational::integer(1), "value": "#00FF00"})).unwrap();
    assert_eq!(unpack_rgba(k.value), [0, 255, 0, 255]);
}

/// 速度: 値の 1 秒あたりの変化。数の微分と合う。区間の端の速度はハンドルから
#[test]
fn speeds_match_derivative() {
    use lemonteavideo_core::keyframe::slope;
    let mut keys = vec![k(0, 0.0), k(10, 100.0), k(20, 50.0)];
    assert!((slope(&keys, 5.0) - 10.0).abs() < 1e-9);
    assert!((slope(&keys, 15.0) + 5.0).abs() < 1e-9);
    assert_eq!(slope(&keys, 25.0), 0.0);
    for (interp, h) in [(Interp::EaseInOut, None), (Interp::EaseIn, None), (Interp::Bezier, Some([0.3, 60.0, 0.9, -5.0]))] {
        keys[0].interp = interp;
        keys[0].handles = h;
        for t in [0.5, 2.0, 5.0, 7.7, 9.5] {
            let d = 1e-4;
            let num = (eval(&keys, t + d).unwrap() - eval(&keys, t - d).unwrap()) / (2.0 * d);
            assert!((slope(&keys, t) - num).abs() < 1e-3 * num.abs().max(1.0), "{interp:?} {t}: {} {num}", slope(&keys, t));
        }
        // 端の速度
        let (s0, s1) = keys[0].end_speeds(100.0, 10.0);
        assert!((s0 - slope(&keys, 1e-7)).abs() < 1e-2 * s0.abs().max(1.0), "{interp:?} {s0}");
        assert!((s1 - slope(&keys, 10.0 - 1e-7)).abs() < 1e-2 * s1.abs().max(1.0), "{interp:?} {s1}");
    }
    // イーズイン・アウトの端は 0
    keys[0].interp = Interp::EaseInOut;
    keys[0].handles = None;
    let (s0, s1) = keys[0].end_speeds(100.0, 10.0);
    assert!(s0.abs() < 1e-9 && s1.abs() < 1e-9);
    // クリップの速度を掛ける（2 倍速なら 2 倍）
    let mut t = setup();
    let on = SequenceSettings { edit_extended: true, ..settings(&t) };
    t.ed.apply(Command::SetTimelineSettings { timeline_id: t.s.clone(), settings: on, adjust: None }).unwrap();
    let c = t.clip.clone();
    t.ed.apply(Command::SetClipKeyframes { timeline_id: t.s.clone(), clip_id: c.clone(), param: Param::X, keyframes: vec![k(0, 0.0), k(10, 100.0)] }).unwrap();
    let mut cl = clip(&t, &c);
    assert!((cl.speed_at(Param::X, 5.0) - 10.0).abs() < 1e-9);
    cl.speed = Rational::integer(2);
    assert!((cl.speed_at(Param::X, 5.0) - 20.0).abs() < 1e-9);
    assert_eq!(cl.speed_at(Param::TextColor, 5.0), 0.0);
}

/// 文字・クロマキーの値: 使えるクリップだけ。時刻の値はスタイル・クロマキーに入る。外すと片付く
#[test]
fn text_and_key_values() {
    let mut t = setup();
    let on = SequenceSettings { edit_extended: true, ..settings(&t) };
    t.ed.apply(Command::SetTimelineSettings { timeline_id: t.s.clone(), settings: on, adjust: None }).unwrap();
    let set = |t: &mut T, p: Param, keys: Vec<Keyframe>| t.ed.apply(Command::SetClipKeyframes { timeline_id: t.s.clone(), clip_id: t.clip.clone(), param: p, keyframes: keys });
    set(&mut t, Param::TextSize, vec![k(0, 40.0), k(10, 140.0)]).unwrap();
    // 色の値は "#..." でも（JSON のコマンドで）
    let cmd: Command = serde_json::from_value(serde_json::json!({"op": "set_clip_keyframes", "timeline_id": t.s, "clip_id": t.clip, "param": "text_color", "keyframes": [{"time": Rational::ZERO, "value": "#000000"}, {"time": Rational::integer(10), "value": "#FFFFFF"}]})).unwrap();
    t.ed.apply(cmd).unwrap();
    // シャドウの値: シャドウがなければ付ける
    set(&mut t, Param::ShadowOpacity, vec![k(0, 0.0), k(10, 100.0)]).unwrap();
    let c = clip(&t, &t.clip.clone());
    let st = c.text_style_at(5.0).unwrap();
    assert!((st.size - 90.0).abs() < 1e-9);
    assert_eq!(st.color, "#808080");
    assert!((st.shadow.as_ref().unwrap().opacity - 50.0).abs() < 1e-9);
    // 固定の値は変わらない
    match &c.source {
        ClipSource::Text { style, .. } => assert_eq!(style.size, TextStyle::default().size),
        _ => panic!(),
    }
    // 値の書き込み: キーのある大きさはキーフレームに、ない縁取りは固定の値に
    t.ed.apply(Command::SetClipValues { timeline_id: t.s.clone(), clip_id: t.clip.clone(), at: Rational::integer(15), values: vec![(Param::TextSize, 200.0), (Param::OutlineWidth, 3.0)] }).unwrap();
    let c = clip(&t, &t.clip.clone());
    assert_eq!(c.keyframes[&Param::TextSize].len(), 3);
    assert_eq!(c.text_style_at(0.0).unwrap().outline_width, 3.0);
    // シャドウを外すとシャドウのキーフレームも外れる
    let mut st = match &c.source {
        ClipSource::Text { style, .. } => style.clone(),
        _ => panic!(),
    };
    st.shadow = None;
    t.ed.apply(Command::SetClipText { timeline_id: t.s.clone(), clip_id: t.clip.clone(), text: None, style: Some(st) }).unwrap();
    assert!(!clip(&t, &t.clip.clone()).is_animated(Param::ShadowOpacity));
    // 解像度を変えて配置を合わせると、大きさのキーフレームも同じ倍率
    let s0 = settings(&t);
    let before: Vec<f64> = clip(&t, &t.clip.clone()).keyframes[&Param::TextSize].iter().map(|k| k.value).collect();
    let s2 = SequenceSettings { width: s0.width * 2, height: s0.height * 2, ..s0 };
    t.ed.apply(Command::SetTimelineSettings { timeline_id: t.s.clone(), settings: s2, adjust: Some(command::LayoutAdjust::Fill) }).unwrap();
    let after: Vec<f64> = clip(&t, &t.clip.clone()).keyframes[&Param::TextSize].iter().map(|k| k.value).collect();
    assert!(before.iter().zip(&after).all(|(a, b)| (b - a * 2.0).abs() < 1e-6), "{before:?} {after:?}");
    // 文字のクリップでは、クロマキーの値は使えない。映像のクリップでも、クロマキーを付けるまでは使えない
    assert!(set(&mut t, Param::KeyTolerance, vec![k(0, 10.0)]).is_err());
}

/// 文字の要素（一部の字だけの色）: 文字を打ち替えると範囲がずれ、色には要素ごとにキーフレームを打てる。要素を外すとキーフレームも外れる
#[test]
fn text_parts_and_their_colors() {
    let mut t = setup();
    let on = SequenceSettings { edit_extended: true, ..settings(&t) };
    t.ed.apply(Command::SetTimelineSettings { timeline_id: t.s.clone(), settings: on, adjust: None }).unwrap();
    let text = |t: &mut T, text: Option<&str>, style: Option<TextStyle>| t.ed.apply(Command::SetClipText { timeline_id: t.s.clone(), clip_id: t.clip.clone(), text: text.map(Into::into), style }).map(|_| ());
    let set = |t: &mut T, id: u16, keys: Vec<Keyframe>| t.ed.apply(Command::SetClipKeyframes { timeline_id: t.s.clone(), clip_id: t.clip.clone(), param: Param::TextPart(id, PartValue::Color), keyframes: keys }).map(|_| ());
    let style = |t: &T| match clip(t, &t.clip.clone()).source {
        ClipSource::Text { style, .. } => style,
        _ => panic!(),
    };
    let part = |id: u16, color: &str, ranges: &[[usize; 2]]| TextPart { id, color: color.into(), ranges: ranges.to_vec(), ..Default::default() };
    // 番号を省いた要素には番号が付き、範囲は文字の長さに収まる
    let st = TextStyle { parts: vec![TextPart { underline: true, ..part(0, "#FF0000", &[[0, 8], [14, 15]]) }, part(0, "#00FF00", &[[15, 99]])], underline: Some(TextUnderline::for_size(100.0)), size: 100.0, ..Default::default() };
    text(&mut t, Some("https://github.com"), Some(st)).unwrap();
    assert_eq!(style(&t).parts.iter().map(|p| (p.id, p.ranges.clone(), p.underline)).collect::<Vec<_>>(), [(1, vec![[0, 8], [14, 15]], true), (2, vec![[15, 18]], false)]);
    // 文字だけを変えると、範囲がずれる
    text(&mut t, Some("https://gitlab.example.com"), None).unwrap();
    assert_eq!(style(&t).parts.iter().map(|p| p.ranges.clone()).collect::<Vec<_>>(), [vec![[0, 8], [22, 23]], vec![[23, 26]]]);
    // 色のキーフレーム: ある要素だけ。名前は part{番号}.color
    assert_eq!((Param::TextPart(2, PartValue::Color).key().as_str(), Param::from_key("part2.color")), ("part2.color", Some(Param::TextPart(2, PartValue::Color))));
    assert!(Param::from_key("part2").is_none() && Param::from_key("partx.color").is_none());
    assert!(set(&mut t, 3, vec![k(0, 0.0)]).is_err());
    let cmd = serde_json::json!({"op": "set_clip_keyframes", "timeline_id": t.s, "clip_id": t.clip, "param": "part1.color", "keyframes": [{"time": Rational::ZERO, "value": "#FF0000"}, {"time": Rational::integer(10), "value": "#0000FF"}]});
    t.ed.apply(serde_json::from_value(cmd).unwrap()).unwrap();
    set(&mut t, 2, vec![k(0, 255.0)]).unwrap();
    let c = clip(&t, &t.clip.clone());
    let colors = |at: f64| c.text_look_at(at).unwrap().parts.iter().map(|p| p.color.clone()).collect::<Vec<_>>();
    assert_eq!((colors(0.0), colors(5.0), colors(20.0)), (vec!["#FF0000".to_string(), "#000000".into()], vec!["#800080".to_string(), "#000000".into()], vec!["#0000FF".to_string(), "#000000".into()]));
    assert_eq!(style(&t).parts[0].color, "#FF0000", "固定の色は変わらない");
    // 値の書き込み: キーフレームのある要素はその時刻に
    t.ed.apply(Command::SetClipValues { timeline_id: t.s.clone(), clip_id: t.clip.clone(), at: Rational::integer(15), values: vec![(Param::TextPart(1, PartValue::Color), 0xFFFFFFFFu32 as f64)] }).unwrap();
    assert_eq!(clip(&t, &t.clip.clone()).keyframes[&Param::TextPart(1, PartValue::Color)].len(), 3);
    // 保存して読み直しても同じ
    let c = clip(&t, &t.clip.clone());
    let j = serde_json::to_value(&c).unwrap();
    assert!(j["keyframes"]["part1.color"].is_array(), "{j}");
    assert_eq!(serde_json::from_value::<Clip>(j).unwrap(), c);
    // 要素を外すと、その要素のキーフレームだけが外れる。取り消すと両方戻る
    let mut st = style(&t);
    st.parts.remove(0);
    text(&mut t, None, Some(st)).unwrap();
    let c = clip(&t, &t.clip.clone());
    assert!(!c.is_animated(Param::TextPart(1, PartValue::Color)) && c.is_animated(Param::TextPart(2, PartValue::Color)));
    t.ed.undo();
    assert!(clip(&t, &t.clip.clone()).is_animated(Param::TextPart(1, PartValue::Color)) && style(&t).parts.len() == 2);
    // キーフレームを外すと、頭の色が固定の色に残る
    set(&mut t, 2, vec![]).unwrap();
    assert_eq!(style(&t).parts[1].color, "#000000");
    // グラデーション: 2 色目と向きは、グラデーションのある要素だけに打てる。外すとその 2 つのキーフレームだけが外れる
    let grad = |t: &mut T, v: PartValue, keys: Vec<Keyframe>| t.ed.apply(Command::SetClipKeyframes { timeline_id: t.s.clone(), clip_id: t.clip.clone(), param: Param::TextPart(1, v), keyframes: keys }).map(|_| ());
    assert!(grad(&mut t, PartValue::Angle, vec![k(0, 90.0)]).is_err());
    let mut st = style(&t);
    st.parts[0].gradient = Some(TextPartGradient { color: "#00FF00".into(), ..Default::default() });
    text(&mut t, None, Some(st.clone())).unwrap();
    grad(&mut t, PartValue::Angle, vec![k(0, 0.0), k(10, 90.0)]).unwrap();
    grad(&mut t, PartValue::EndColor, vec![k(0, 0x00FF00FFu32 as f64), k(10, 0xFFFFFFFFu32 as f64)]).unwrap();
    let c = clip(&t, &t.clip.clone());
    let look = c.text_look_at(5.0).unwrap().parts[0].clone();
    // 5 秒の色は、上で書き込んだ白
    assert_eq!((look.color.as_str(), look.gradient), ("#FFFFFF", Some(TextPartGradient { color: "#80FF80".into(), angle: 45.0, ..Default::default() })));
    let j = serde_json::to_value(&c).unwrap();
    assert!(j["keyframes"]["part1.end_color"].is_array() && j["keyframes"]["part1.angle"].is_array(), "{j}");
    assert_eq!(serde_json::from_value::<Clip>(j).unwrap(), c);
    st.parts[0].gradient = None;
    text(&mut t, None, Some(st)).unwrap();
    let c = clip(&t, &t.clip.clone());
    assert_eq!(c.keyframes.keys().copied().collect::<Vec<_>>(), [Param::TextPart(1, PartValue::Color)]);
}

/// 流れるグラデーション: 進みは素材の中の時刻 × 速さ（1 回分で元に戻るので端数だけ）。くり返しか速さが 0 なら 0。ファイルには書かない
#[test]
fn flowing_gradient_moves_with_time() {
    let mut t = setup();
    let set = |t: &mut T, repeat: f64, speed: f64| {
        let gradient = Some(TextPartGradient { color: "#00FF00".into(), repeat, speed, ..Default::default() });
        let style = TextStyle { parts: vec![TextPart { id: 1, color: "#FF0000".into(), gradient, ranges: vec![[0, 1]], ..Default::default() }], ..Default::default() };
        t.ed.apply(Command::SetClipText { timeline_id: t.s.clone(), clip_id: t.clip.clone(), text: None, style: Some(style) }).unwrap();
        let c = clip(t, &t.clip.clone());
        [0.0, 1.0, 1.5, 2.0, 7.5].map(|at| c.text_look_at(at).unwrap().parts[0].gradient.clone().unwrap().shift)
    };
    assert_eq!(set(&mut t, 2.0, 0.5), [0.0, 0.5, 0.75, 0.0, 0.75]);
    assert_eq!(set(&mut t, 2.0, -0.25), [0.0, 0.75, 0.625, 0.5, 0.125]);
    assert_eq!((set(&mut t, 0.0, 0.5), set(&mut t, 2.0, 0.0)), ([0.0; 5], [0.0; 5]));
    assert_eq!(set(&mut t, 2.0, 1e308)[4], 0.0, "大きすぎる速さでも、数でないものにならない");
    set(&mut t, 2.5, 0.5);
    let c = clip(&t, &t.clip.clone());
    let j = serde_json::to_value(&c).unwrap();
    assert_eq!(j["source"]["style"]["parts"][0]["gradient"], serde_json::json!({"color": "#00FF00", "repeat": 2.5, "speed": 0.5}));
    assert_eq!(serde_json::from_value::<Clip>(j).unwrap(), c);
}

/// 下線は大きさのキーフレームに合わせて太さ・距離も変わり、キーフレームを外しても見た目が変わらない
#[test]
fn underline_follows_the_text_size() {
    let mut t = setup();
    let on = SequenceSettings { edit_extended: true, ..settings(&t) };
    t.ed.apply(Command::SetTimelineSettings { timeline_id: t.s.clone(), settings: on, adjust: None }).unwrap();
    let st = TextStyle { size: 100.0, underline: Some(TextUnderline { width: 6.0, gap: 10.0 }), ..Default::default() };
    t.ed.apply(Command::SetClipText { timeline_id: t.s.clone(), clip_id: t.clip.clone(), text: None, style: Some(st) }).unwrap();
    let look = |t: &T, at: f64| clip(t, &t.clip.clone()).text_look_at(at).unwrap();
    let line = |t: &T, at: f64| look(t, at).underline.map(|u| (u.width, u.gap)).unwrap();
    let set = |t: &mut T, keys: Vec<Keyframe>| t.ed.apply(Command::SetClipKeyframes { timeline_id: t.s.clone(), clip_id: t.clip.clone(), param: Param::TextSize, keyframes: keys }).unwrap();
    assert_eq!(line(&t, 0.0), (6.0, 10.0));
    set(&mut t, vec![k(0, 50.0), k(10, 200.0)]);
    assert_eq!((line(&t, 0.0), line(&t, 10.0)), ((3.0, 5.0), (12.0, 20.0)));
    set(&mut t, vec![]);
    assert_eq!((look(&t, 3.0).size, line(&t, 3.0)), (50.0, (3.0, 5.0)));
}

/// クロマキーの色 (割合で色を混ぜる) と手ブレ補正の強さ (0〜100%) のキーフレーム。付けるまでは使えず、外すとキーフレームも外れる
#[test]
fn key_color_and_stabilize_strength() {
    let mut t = setup();
    let on = SequenceSettings { edit_extended: true, ..settings(&t) };
    t.ed.apply(Command::SetTimelineSettings { timeline_id: t.s.clone(), settings: on, adjust: None }).unwrap();
    let c = t.clip.clone();
    let set = |t: &mut T, p: Param, keys: Vec<Keyframe>| t.ed.apply(Command::SetClipKeyframes { timeline_id: t.s.clone(), clip_id: t.clip.clone(), param: p, keyframes: keys });
    // 付けるまでは打てない
    assert!(set(&mut t, Param::KeyColor, vec![k(0, 0.0)]).unwrap_err().to_string().contains("クロマキー"));
    assert!(set(&mut t, Param::StabStrength, vec![k(0, 0.0)]).unwrap_err().to_string().contains("手ブレ補正"));
    // キーの色: 固定の値は今の色 (不透明)。"#..." でも打て、間は割合で混ぜる
    t.ed.apply(Command::SetClipChromaKey { timeline_id: t.s.clone(), clip_id: c.clone(), key: Some(ChromaKey::default()) }).unwrap();
    assert!(Param::KeyColor.is_rgba() && Param::KEY.contains(&Param::KeyColor));
    assert_eq!(Param::KeyColor.static_value(&clip(&t, &c)), keyframe::pack_rgba([0x00, 0xB1, 0x40, 0xFF]));
    let cmd: Command = serde_json::from_value(serde_json::json!({"op": "set_clip_keyframes", "timeline_id": t.s, "clip_id": c, "param": "key_color", "keyframes": [{"time": Rational::ZERO, "value": "#00FF00"}, {"time": Rational::integer(10), "value": "#0000FF"}]})).unwrap();
    t.ed.apply(cmd).unwrap();
    let cl = clip(&t, &c);
    assert_eq!(cl.chroma_key_at(5.0).unwrap().color, "#008080");
    assert_eq!(cl.chroma_key_at(20.0).unwrap().color, "#0000FF");
    assert_eq!(cl.chroma_key.as_ref().unwrap().color, ChromaKey::GREEN, "固定の値が変わった");
    assert_eq!(Param::KeyColor.format(cl.value_at(Param::KeyColor, 0.0)), "#00FF00");
    // 外すとキーの色のキーフレームも外れる
    t.ed.apply(Command::SetClipChromaKey { timeline_id: t.s.clone(), clip_id: c.clone(), key: None }).unwrap();
    assert!(!clip(&t, &c).is_animated(Param::KeyColor));
    // 手ブレ補正の強さ: 既定 100 (保存では省く)。範囲の外は断る
    assert_eq!(Stabilize::default().strength, 100.0);
    assert!(serde_json::to_value(Stabilize::default()).unwrap().get("strength").is_none());
    let old: Stabilize = serde_json::from_value(serde_json::json!({"smooth_secs": 1.0})).unwrap();
    assert_eq!(old.strength, 100.0, "強さのないファイルは今まで通り 100");
    let bad = Stabilize { strength: 150.0, ..Stabilize::default() };
    assert!(t.ed.apply(Command::SetClipStabilize { timeline_id: t.s.clone(), clip_id: c.clone(), stabilize: Some(bad) }).is_err());
    let st = Stabilize { strength: 80.0, ..Stabilize::default() };
    t.ed.apply(Command::SetClipStabilize { timeline_id: t.s.clone(), clip_id: c.clone(), stabilize: Some(st) }).unwrap();
    assert_eq!(Param::StabStrength.static_value(&clip(&t, &c)), 80.0);
    assert_eq!(clip(&t, &c).stabilize_at(3.0).unwrap().strength, 80.0);
    set(&mut t, Param::StabStrength, vec![k(0, 100.0), k(10, 0.0)]).unwrap();
    let cl = clip(&t, &c);
    assert!((cl.stabilize_at(2.5).unwrap().strength - 75.0).abs() < 1e-9);
    assert_eq!(cl.stabilize.unwrap().strength, 80.0, "固定の値が変わった");
    assert_eq!(Param::StabStrength.format(50.0), "50%");
    assert_eq!(Param::from_key("stabilize_strength"), Some(Param::StabStrength));
    // 値の書き込み: キーのある強さはキーフレームに (タイムラインの 15 秒 = 素材の 5 秒)
    t.ed.apply(Command::SetClipValues { timeline_id: t.s.clone(), clip_id: c.clone(), at: Rational::integer(15), values: vec![(Param::StabStrength, 20.0)] }).unwrap();
    assert_eq!(clip(&t, &c).keyframes[&Param::StabStrength].len(), 3);
    assert!((clip(&t, &c).stabilize_at(5.0).unwrap().strength - 20.0).abs() < 1e-9);
    // 保存して読み直しても同じ
    let (p2, _) = io::load_from_str(&io::to_string(&t.ed.project)).unwrap();
    assert_eq!(p2.sequences, t.ed.project.sequences);
    // 外すと強さのキーフレームも外れる (元に戻すと戻る)
    t.ed.apply(Command::SetClipStabilize { timeline_id: t.s.clone(), clip_id: c.clone(), stabilize: None }).unwrap();
    assert!(!clip(&t, &c).is_animated(Param::StabStrength));
    assert!(t.ed.undo());
    assert!(clip(&t, &c).is_animated(Param::StabStrength));
}

/// patch_clip_keyframes: 補間だけを変える (範囲・すべて・ベジェのハンドル・時刻と値はそのまま・元に戻す)
#[test]
fn patch_interp() {
    let mut t = setup();
    let on = SequenceSettings { edit_extended: true, ..settings(&t) };
    t.ed.apply(Command::SetTimelineSettings { timeline_id: t.s.clone(), settings: on, adjust: None }).unwrap();
    let c = t.clip.clone();
    t.ed.apply(Command::SetClipKeyframes { timeline_id: t.s.clone(), clip_id: c.clone(), param: Param::X, keyframes: vec![k(0, 0.0), k(4, 100.0), k(8, 50.0)] }).unwrap();
    let interps = |t: &T| clip(t, &c).keyframes[&Param::X].iter().map(|k| k.interp).collect::<Vec<_>>();
    let patch = |t: &mut T, v: serde_json::Value| {
        let mut j = serde_json::json!({"op": "patch_clip_keyframes", "timeline_id": t.s, "clip_id": c, "param": "x"});
        j.as_object_mut().unwrap().extend(v.as_object().unwrap().clone());
        let cmd: Command = serde_json::from_value(j).unwrap();
        t.ed.apply(cmd)
    };
    // すべての区間 (最後のキーフレームは区間がないので変えない)
    patch(&mut t, serde_json::json!({"interp": "hold"})).unwrap();
    assert_eq!(interps(&t), vec![Interp::Hold, Interp::Hold, Interp::Linear]);
    assert_eq!(clip(&t, &c).value_at(Param::X, 3.9), 0.0);
    // 範囲 (素材の中の時刻、両端を含む) の区間だけ
    patch(&mut t, serde_json::json!({"interp": "ease_in", "from": 4, "to": 4})).unwrap();
    assert_eq!(interps(&t), vec![Interp::Hold, Interp::EaseIn, Interp::Linear]);
    // ベジェにするとハンドルが付き、曲線は直線のまま。時刻と値は変わらない
    patch(&mut t, serde_json::json!({"interp": "bezier", "to": 0})).unwrap();
    let cl = clip(&t, &c);
    let ks = &cl.keyframes[&Param::X];
    assert_eq!(ks[0].interp, Interp::Bezier);
    assert!(ks[0].handles.is_some());
    assert!((cl.value_at(Param::X, 2.0) - 50.0).abs() < 1e-6);
    assert_eq!(ks.iter().map(|k| (k.time.as_f64(), k.value)).collect::<Vec<_>>(), vec![(0.0, 0.0), (4.0, 100.0), (8.0, 50.0)]);
    // ハンドルを書く
    patch(&mut t, serde_json::json!({"handles": [0.5, 200.0, 0.5, 0.0], "to": 0})).unwrap();
    assert!(clip(&t, &c).value_at(Param::X, 2.0) > 100.0);
    // 区間のない範囲・何も書かない・キーフレームのない値・ハンドルの x が範囲の外はエラー
    assert!(patch(&mut t, serde_json::json!({"interp": "linear", "from": 5, "to": 7})).is_err());
    assert!(patch(&mut t, serde_json::json!({})).is_err());
    assert!(patch(&mut t, serde_json::json!({"interp": "linear", "param": "y"})).is_err());
    assert!(patch(&mut t, serde_json::json!({"handles": [1.5, 0.0, 0.5, 0.0]})).is_err());
    // 元に戻す
    t.ed.undo();
    t.ed.undo();
    assert_eq!(interps(&t), vec![Interp::Hold, Interp::EaseIn, Interp::Linear]);
}

/// 表示比率（横・縦の倍率）: 変形の値として持ち、キーフレーム・固定の値・保存形式・範囲の確かめが他の変形の値と同じに働く
#[test]
fn aspect_values() {
    let mut t = setup();
    let c = t.clip.clone();
    // 既定は 1:1 で、保存形式に出ない
    let tf = Transform { x: 0.0, y: 0.0, scale: 1.0, rotation_deg: 0.0, opacity: 1.0, aspect_x: 1.0, aspect_y: 1.0 };
    let j = serde_json::to_value(&tf).unwrap();
    assert!(j.get("aspect_x").is_none() && j.get("aspect_y").is_none(), "{j}");
    let old: Transform = serde_json::from_str(r#"{"x":1,"y":2,"scale":0.5}"#).unwrap();
    assert_eq!((old.aspect_x, old.aspect_y), (1.0, 1.0));
    // 固定の値
    let squash = Transform { aspect_x: 0.8, aspect_y: 0.2, ..tf.clone() };
    t.ed.apply(Command::SetClipTransform { timeline_id: t.s.clone(), clip_id: c.clone(), transform: Some(squash.clone()) }).unwrap();
    assert_eq!(Param::AspectY.static_value(&clip(&t, &c)), 0.2);
    let j = serde_json::to_value(clip(&t, &c).transform.unwrap()).unwrap();
    assert_eq!((j["aspect_x"].as_f64(), j["aspect_y"].as_f64()), (Some(0.8), Some(0.2)));
    assert!(t.ed.apply(Command::SetClipTransform { timeline_id: t.s.clone(), clip_id: c.clone(), transform: Some(Transform { aspect_y: -1.0, ..tf.clone() }) }).is_err());
    // キーフレーム（鍵の名前は aspect_x / aspect_y）
    assert_eq!(Param::from_key("aspect_y"), Some(Param::AspectY));
    assert!(Param::AspectX.is_transform() && Param::ALL.contains(&Param::AspectY));
    let on = SequenceSettings { edit_extended: true, ..settings(&t) };
    t.ed.apply(Command::SetTimelineSettings { timeline_id: t.s.clone(), settings: on, adjust: None }).unwrap();
    t.ed.apply(Command::SetClipKeyframes { timeline_id: t.s.clone(), clip_id: c.clone(), param: Param::AspectY, keyframes: vec![k(0, 1.0), k(4, 0.0)] }).unwrap();
    assert!(t.ed.apply(Command::SetClipKeyframes { timeline_id: t.s.clone(), clip_id: c.clone(), param: Param::AspectX, keyframes: vec![k(0, 101.0)] }).is_err());
    let cl = clip(&t, &c);
    let at = cl.transform_at(1.0).unwrap();
    assert!((at.aspect_y - 0.75).abs() < 1e-9, "{at:?}");
    // キーフレームのない横の値は固定の値のまま
    assert_eq!(at.aspect_x, 0.8);
    assert_eq!(Param::AspectY.format(0.25), "25.0%");
    // 補間を変える（patch_clip_keyframes と同じコマンド）
    t.ed.apply(Command::PatchClipKeyframes { timeline_id: t.s.clone(), clip_id: c.clone(), param: Param::AspectY, interp: Some(Interp::EaseIn), handles: None, from: None, to: None }).unwrap();
    assert!(clip(&t, &c).transform_at(1.0).unwrap().aspect_y > 0.75);
    // 文字の拡大を大きさに繰り入れても、表示比率は変形に残る
    let mut cl = clip(&t, &c);
    cl.transform = Some(Transform { scale: 2.0, ..squash });
    cl.fold_text_scale();
    let tf2 = cl.transform.unwrap();
    assert_eq!((tf2.scale, tf2.aspect_x, tf2.aspect_y), (1.0, 0.8, 0.2));
}

/// 文字の拡大を繰り入れると、文字のエフェクトの画素の値 (2 重の縁取りの太さ・色送りのぼかし・動きの距離) とそのキーフレームも
/// 同じ倍率になる (描くときは拡大を掛けていたので、見た目が変わらない)。文字以外のエフェクト・画素でない値はそのまま
#[test]
fn text_scale_fold_scales_text_effects() {
    use lemonteavideo_core::effects::{EffectKind, VideoEffect, key_index};
    let t = setup();
    let mut cl = clip(&t, &t.clip);
    let mut border = VideoEffect::new(EffectKind::TextBorder, 1);
    border.set("border", 6.0);
    let mut kara = VideoEffect::new(EffectKind::TextKaraoke, 2);
    kara.set("feather", 4.0);
    let anim = VideoEffect::new(EffectKind::TextAnimate, 3);
    let move_y = anim.get("move_y");
    let blur = VideoEffect::new(EffectKind::Blur, 4);
    cl.effects = vec![border, kara, anim, blur];
    cl.keyframes.insert(Param::Fx(1, key_index("border").unwrap()), vec![k(0, 6.0), k(4, 10.0)]);
    cl.keyframes.insert(Param::Fx(2, key_index("progress").unwrap()), vec![k(0, 0.0), k(4, 100.0)]);
    cl.transform = Some(Transform { x: 0.0, y: 0.0, scale: 2.0, rotation_deg: 0.0, opacity: 1.0, aspect_x: 1.0, aspect_y: 1.0 });
    cl.fold_text_scale();
    let get = |id: u32, n: &str| cl.effects.iter().find(|e| e.id == id).unwrap().get(n);
    assert_eq!((get(1, "border"), get(2, "feather"), get(3, "move_y")), (12.0, 8.0, move_y * 2.0));
    // 画素でない値・文字以外のエフェクトはそのまま
    assert_eq!((get(2, "progress"), get(4, "radius")), (50.0, 10.0));
    let vals = |p: Param| cl.keyframes[&p].iter().map(|k| k.value).collect::<Vec<_>>();
    assert_eq!(vals(Param::Fx(1, key_index("border").unwrap())), vec![12.0, 20.0]);
    assert_eq!(vals(Param::Fx(2, key_index("progress").unwrap())), vec![0.0, 100.0]);
}

/// 文字の表示比率は 100% まで: 超える値（読み込んだ前の版のファイル・コマンド）は、大きさ・縁取りの太さに繰り入れて見た目を保つ。
/// キーフレームの値・ベジェの山も数える。シャドウは表示比率に関係しないのでそのまま
#[test]
fn text_aspect_capped() {
    let mut t = setup();
    let c = t.clip.clone();
    let on = SequenceSettings { edit_extended: true, ..settings(&t) };
    t.ed.apply(Command::SetTimelineSettings { timeline_id: t.s.clone(), settings: on, adjust: None }).unwrap();
    let style = TextStyle { size: 100.0, outline_width: 4.0, shadow: Some(TextShadow { blur: 6.0, distance: 3.0, ..Default::default() }), underline: Some(TextUnderline { width: 5.0, gap: 8.0 }), ..TextStyle::default() };
    t.ed.apply(Command::SetClipText { timeline_id: t.s.clone(), clip_id: c.clone(), text: None, style: Some(style) }).unwrap();
    // 見た目（字の横・縦の大きさ、縁取りの見た目の太さ、影のぼかし）。下線は字の大きさとの割合が変わらない
    let look = |cl: &Clip, at: f64| {
        let st = cl.text_look_at(at).unwrap();
        let tf = cl.transform_at(at).unwrap();
        let u = st.underline.unwrap();
        assert!((u.width / st.size - 0.05).abs() < 1e-9 && (u.gap / st.size - 0.08).abs() < 1e-9, "{at}: {u:?} {}", st.size);
        (st.size * tf.aspect_x, st.size * tf.aspect_y, st.outline_width * (tf.aspect_x * tf.aspect_y).sqrt(), st.shadow.unwrap().blur)
    };
    // 固定の値: 横 130%・縦 50%
    let tf = Transform { x: 0.0, y: 0.0, scale: 1.0, rotation_deg: 0.0, opacity: 1.0, aspect_x: 1.3, aspect_y: 0.5 };
    t.ed.apply(Command::SetClipTransform { timeline_id: t.s.clone(), clip_id: c.clone(), transform: Some(tf) }).unwrap();
    let cl = clip(&t, &c);
    let tf = cl.transform.clone().unwrap();
    assert!((tf.aspect_x - 1.0).abs() < 1e-12 && (tf.aspect_y - 0.5 / 1.3).abs() < 1e-12, "{tf:?}");
    let (w, h, ow, blur) = look(&cl, 0.0);
    assert!((w - 130.0).abs() < 1e-9 && (h - 50.0).abs() < 1e-9 && (ow - 4.0 * (1.3f64 * 0.5).sqrt()).abs() < 1e-9 && blur == 6.0, "{w} {h} {ow}");
    // キーフレーム: 横 100% → 160%（大きさにもキーフレーム）。どの時刻でも見た目は同じ
    t.ed.apply(Command::SetClipTransform { timeline_id: t.s.clone(), clip_id: c.clone(), transform: None }).unwrap();
    t.ed.apply(Command::SetClipKeyframes { timeline_id: t.s.clone(), clip_id: c.clone(), param: Param::TextSize, keyframes: vec![k(0, 100.0), k(6, 50.0)] }).unwrap();
    let before = clip(&t, &c);
    let mut raw = before.clone();
    raw.keyframes.insert(Param::AspectX, vec![k(0, 1.0), k(4, 1.6)]);
    let mut b = k(4, 1.0);
    b.interp = Interp::Bezier;
    b.handles = Some([0.3, 0.5, 0.7, 0.0]); // 1.0 → 0.8 の区間に 1.5 の山
    raw.keyframes.insert(Param::AspectY, vec![k(0, 1.0), b, k(8, 0.8)]);
    let mut fixed = raw.clone();
    assert!(fixed.fold_text_aspect());
    let max = |cl: &Clip, p: Param| (0..=100).map(|i| cl.value_at(p, i as f64 * 0.1)).fold(0.0, f64::max);
    assert!(max(&fixed, Param::AspectX) <= 1.0 + 1e-12 && max(&fixed, Param::AspectY) <= 1.0 + 1e-12);
    for i in 0..=100 {
        let at = i as f64 * 0.1;
        let (a, b) = (look(&raw, at), look(&fixed, at));
        assert!((a.0 - b.0).abs() < 1e-6 && (a.1 - b.1).abs() < 1e-6 && (a.2 - b.2).abs() < 1e-6 && a.3 == b.3, "{at}: {a:?} {b:?}");
    }
    // 2 度目は何もしない・100% 以内の文字・文字でないクリップも何もしない
    assert!(!fixed.clone().fold_text_aspect());
    assert!(!before.clone().fold_text_aspect());
    // コマンドで 100% を超えるキーフレームを置いても繰り入れる
    t.ed.apply(Command::SetClipKeyframes { timeline_id: t.s.clone(), clip_id: c.clone(), param: Param::AspectX, keyframes: vec![k(0, 1.0), k(4, 2.0)] }).unwrap();
    let cl = clip(&t, &c);
    assert!(max(&cl, Param::AspectX) <= 1.0 + 1e-12);
    assert!((cl.value_at(Param::TextSize, 0.0) - 200.0).abs() < 1e-9);
    // 範囲: 文字の表示比率だけ 100% まで
    assert_eq!(Param::AspectX.limit_for(&cl, 1.7), 1.0);
    assert_eq!(Param::Scale.limit_for(&cl, 1.7), 1.7);
    // 読み込み: 前の版のファイルの 100% を超える表示比率
    let mut p = t.ed.project.clone();
    let s = p.sequences.iter_mut().find(|s| s.id == t.s).unwrap();
    let (ti, ci) = s.find_clip(&c).unwrap();
    s.tracks[ti].clips[ci] = raw.clone();
    let json = lemonteavideo_core::io::to_string(&p);
    let (q, _) = lemonteavideo_core::io::load_from_str(&json).unwrap();
    let s = q.sequences.iter().find(|s| s.id == t.s).unwrap();
    let (ti, ci) = s.find_clip(&c).unwrap();
    let loaded = &s.tracks[ti].clips[ci];
    assert!(max(loaded, Param::AspectX) <= 1.0 + 1e-12 && max(loaded, Param::AspectY) <= 1.0 + 1e-12);
    let (a, b) = (look(&raw, 4.0), look(loaded, 4.0));
    assert!((a.0 - b.0).abs() < 1e-6 && (a.1 - b.1).abs() < 1e-6, "{a:?} {b:?}");
}

/// set_plugin_keyframes・patch_plugin_keyframes: 外部プラグインの 1 つの値のキーフレームを、列全体を送り直さずに変える
/// (キーフレームの画面の行・グラフと MCP)。インスペクターと同じ PluginEffect::keyframes を変えるので、どちらで変えても同じ。元に戻すは 1 回ずつ
#[test]
fn plugin_keyframes() {
    let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
    let s = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: None }).unwrap().created[0].clone();
    let info = MediaInfo { video_tracks: Vec::new(), duration: Rational::integer(100), video: None, audio: vec![AudioInfo { stream_index: 0, codec: "aac".into(), channels: 2, sample_rate: 48000, title: None }] };
    let m = ed.apply(Command::AddMedia { path: "a.wav".into(), info: Some(info), proxy: None, fingerprint: None }).unwrap().created[0].clone();
    let a = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Audio, name: "A1".into() }).unwrap().created[0].clone();
    let c = ed.apply(Command::AddClip { timeline_id: s.clone(), track_id: a.clone(), source: ClipSource::Media { media_id: m, stream_index: None }, start: Rational::integer(10), source_in: Rational::ZERO, duration: Rational::integer(10), link: None }).unwrap().created[0].clone();
    let mut e = PluginEffect::new("vst3:test.gain", "ゲイン");
    e.params.insert("0".into(), 0.25);
    ed.apply(Command::SetClipPlugins { timeline_id: s.clone(), clip_id: c.clone(), audio: true, effects: vec![e.clone(), e] }).unwrap();
    let plug = |ed: &Editor, i: usize| {
        let q = ed.project.sequence(&s).unwrap();
        let (ti, ci) = q.find_clip(&c).unwrap();
        q.tracks[ti].clips[ci].audio_plugins[i].clone()
    };
    let set = |ed: &mut Editor, i: usize, keys: Vec<Keyframe>| ed.apply(Command::SetPluginKeyframes { timeline_id: s.clone(), clip_id: Some(c.clone()), track_id: None, whole_timeline: false, audio: true, index: i, key: "0".into(), keyframes: keys });
    // 編集拡張がオフなら付けられない
    assert!(set(&mut ed, 1, vec![k(0, 0.0)]).is_err());
    let on = SequenceSettings { edit_extended: true, ..ed.project.sequence(&s).unwrap().settings.clone() };
    ed.apply(Command::SetTimelineSettings { timeline_id: s.clone(), settings: on, adjust: None }).unwrap();
    // 足す: 2 つ目の同じプラグインだけが変わる。インスペクターの値 (values_at) も同じ曲線
    set(&mut ed, 1, vec![k(0, 0.0), k(4, 1.0)]).unwrap();
    assert!(plug(&ed, 0).keyframes.is_empty());
    assert!((plug(&ed, 1).values_at(2.0)["0"] - 0.5).abs() < 1e-9);
    // 動かす・消す (列ごと置き換える) と、元に戻すは 1 回ずつ
    set(&mut ed, 1, vec![k(0, 0.0), k(2, 1.0)]).unwrap();
    assert!((plug(&ed, 1).values_at(1.0)["0"] - 0.5).abs() < 1e-9);
    set(&mut ed, 1, vec![k(2, 1.0)]).unwrap();
    assert_eq!(plug(&ed, 1).keyframes["0"].len(), 1);
    ed.undo();
    assert_eq!(plug(&ed, 1).keyframes["0"].len(), 2);
    // インスペクターの ◆ (SetClipPlugins で列ごと) で足したものも、こちらで変えられる
    let mut list = vec![plug(&ed, 0), plug(&ed, 1)];
    list[0].toggle_keyframes("0", Rational::integer(1), 0.0);
    ed.apply(Command::SetClipPlugins { timeline_id: s.clone(), clip_id: c.clone(), audio: true, effects: list }).unwrap();
    let mut keys = plug(&ed, 0).keyframes["0"].clone();
    lemonteavideo_core::keyframe::upsert(&mut keys, Rational::integer(5), 0.75);
    set(&mut ed, 0, keys).unwrap();
    assert!((plug(&ed, 0).values_at(5.0)["0"] - 0.75).abs() < 1e-9);
    // 補間だけを変える (JSON の書き方でも)
    let cmd: Command = serde_json::from_value(serde_json::json!({"op": "patch_plugin_keyframes", "timeline_id": s, "clip_id": c, "audio": true, "index": 1, "key": "0", "interp": "hold"})).unwrap();
    ed.apply(cmd).unwrap();
    assert_eq!(plug(&ed, 1).keyframes["0"][0].interp, Interp::Hold);
    assert_eq!(plug(&ed, 1).values_at(1.9)["0"], 0.0);
    // 外すと、最初の値が固定の値として残る
    set(&mut ed, 1, vec![]).unwrap();
    assert!(plug(&ed, 1).keyframes.is_empty());
    assert_eq!(plug(&ed, 1).params["0"], 0.0);
    // 場所の間違い: 番号の外・クリップとトラックの両方・どちらもない・数でない値
    assert!(set(&mut ed, 5, vec![k(0, 0.0)]).is_err());
    assert!(ed.apply(Command::SetPluginKeyframes { timeline_id: s.clone(), clip_id: Some(c.clone()), track_id: Some(a.clone()), whole_timeline: false, audio: true, index: 0, key: "0".into(), keyframes: vec![k(0, 0.0)] }).is_err());
    assert!(ed.apply(Command::SetPluginKeyframes { timeline_id: s.clone(), clip_id: None, track_id: None, whole_timeline: false, audio: true, index: 0, key: "0".into(), keyframes: vec![k(0, 0.0)] }).is_err());
    assert!(set(&mut ed, 0, vec![k(0, f64::NAN)]).is_err());
    // 音声トラックのプラグイン (時刻はタイムラインの時刻)
    ed.apply(Command::SetTrackPlugins { timeline_id: s.clone(), track_id: a.clone(), effects: vec![PluginEffect::new("clap:test.eq", "EQ")] }).unwrap();
    ed.apply(Command::SetPluginKeyframes { timeline_id: s.clone(), clip_id: None, track_id: Some(a.clone()), whole_timeline: false, audio: true, index: 0, key: "3".into(), keyframes: vec![k(10, 0.0), k(20, 1.0)] }).unwrap();
    let t = ed.project.sequence(&s).unwrap().track(&a).unwrap().audio_plugins[0].clone();
    assert!((t.values_at(15.0)["3"] - 0.5).abs() < 1e-9);
    // タイムライン全体のプラグイン (whole_timeline。時刻はタイムラインの時刻)。トラックと一緒には書けない
    ed.apply(Command::SetTimelinePlugins { timeline_id: s.clone(), effects: vec![PluginEffect::new("ofx:test.limiter", "リミッター")] }).unwrap();
    assert!(ed.apply(Command::SetPluginKeyframes { timeline_id: s.clone(), clip_id: None, track_id: Some(a.clone()), whole_timeline: true, audio: true, index: 0, key: "1".into(), keyframes: vec![k(0, 0.0)] }).is_err());
    let cmd: Command = serde_json::from_value(serde_json::json!({"op": "set_plugin_keyframes", "timeline_id": s, "whole_timeline": true, "index": 0, "key": "1", "keyframes": [{"time": 0, "value": 0.0}, {"time": 4, "value": 2.0}]})).unwrap();
    ed.apply(cmd).unwrap();
    let w = |ed: &Editor| ed.project.sequence(&s).unwrap().settings.audio_plugins[0].clone();
    assert!((w(&ed).values_at(1.0)["1"] - 0.5).abs() < 1e-9);
    let cmd: Command = serde_json::from_value(serde_json::json!({"op": "patch_plugin_keyframes", "timeline_id": s, "whole_timeline": true, "index": 0, "key": "1", "interp": "hold"})).unwrap();
    ed.apply(cmd).unwrap();
    assert_eq!(w(&ed).values_at(3.9)["1"], 0.0);
    ed.undo();
    assert!((w(&ed).values_at(1.0)["1"] - 0.5).abs() < 1e-9);
}

/// 進め方「クリップの長さに合わせる」: キーフレームがなくても、色送りは余白のあいだで 0 → 100%、文字のアニメーションは頭の登場の長さで
/// 100% になり、終わりの退場の長さで 0% へ戻る (キーフレームより優先。速度を変えたクリップはタイムラインの秒で数える)
#[test]
fn auto_timing_follows_clip_length() {
    use lemonteavideo_core::effects::{EffectKind, VideoEffect};
    let t = setup();
    let mut c = clip(&t, &t.clip.clone());
    c.source_in = Rational::ZERO;
    c.duration = Rational::integer(4);
    let mut kara = VideoEffect::new(EffectKind::TextKaraoke, 1);
    kara.set("timing", 1.0);
    kara.set("lead_in", 1.0);
    kara.set("lead_out", 1.0);
    let mut anim = VideoEffect::new(EffectKind::TextAnimate, 2);
    anim.set("timing", 1.0);
    anim.set("in_secs", 0.5);
    anim.set("out_secs", 1.0);
    c.effects = vec![kara, anim];
    let at = |c: &Clip, t: f64| {
        let fx = c.effects_at(t);
        (fx[0].get("progress"), fx[1].get("progress"))
    };
    let close = |a: (f64, f64), b: (f64, f64)| (a.0 - b.0).abs() < 1e-9 && (a.1 - b.1).abs() < 1e-9;
    assert!(close(at(&c, 0.5), (0.0, 100.0)), "{:?}", at(&c, 0.5));
    assert!(close(at(&c, 0.25), (0.0, 50.0)), "{:?}", at(&c, 0.25));
    assert!(close(at(&c, 2.0), (50.0, 100.0)), "{:?}", at(&c, 2.0));
    assert!(close(at(&c, 3.5), (100.0, 50.0)), "{:?}", at(&c, 3.5));
    // 2 倍速: 素材の 2 秒はタイムラインの 1 秒
    c.speed = Rational::integer(2);
    assert!(close(at(&c, 4.0), (50.0, 100.0)), "{:?}", at(&c, 4.0));
    // キーフレーム (手で決める) なら既定の値のまま
    c.speed = Rational::integer(1);
    c.effects[0].set("timing", 0.0);
    assert_eq!(c.effects_at(2.0)[0].get("progress"), 50.0);
}

/// VR の切り出し: 付ける・外すと、画面の中での大きさが変わらないように拡大が直る。向きと画角にキーフレームを打てる。解像度を変えても画面いっぱいのまま
#[test]
fn vr_view() {
    use lemonteavideo_core::vr::{Vr, VrView};
    let mut t = setup();
    let hd = SequenceSettings { width: 3840, height: 2160, edit_extended: true, ..settings(&t) };
    t.ed.apply(Command::SetTimelineSettings { timeline_id: t.s.clone(), settings: hd.clone(), adjust: None }).unwrap();
    // 8K の素材を、4K の画面いっぱい (拡大 50%) に置く
    let video = serde_json::json!({"stream_index": 0, "codec": "hevc", "width": 7680, "height": 4320, "frame_rate": Rational::integer(60)});
    let info: MediaInfo = serde_json::from_value(serde_json::json!({"duration": Rational::integer(60), "video": video})).unwrap();
    let m = t.ed.apply(Command::AddMedia { path: "a.mov".into(), info: Some(info), proxy: None, fingerprint: None }).unwrap().created[0].clone();
    let source = ClipSource::Media { media_id: m, stream_index: None };
    let half = Some(Transform { x: 0.0, y: 0.0, scale: 0.5, rotation_deg: 0.0, opacity: 0.8, aspect_x: 1.0, aspect_y: 1.0 });
    let add = Command::AddClip { timeline_id: t.s.clone(), track_id: t.v.clone(), source, start: Rational::integer(30), source_in: Rational::ZERO, duration: Rational::integer(10), link: None };
    let c = t.ed.apply(add).unwrap().created[0].clone();
    let transform = |t: &mut T, c: &str, transform: Option<Transform>| t.ed.apply(Command::SetClipTransform { timeline_id: t.s.clone(), clip_id: c.into(), transform }).unwrap();
    let set = |t: &mut T, c: &str, vr: Option<VrView>| t.ed.apply(Command::SetClipVr { timeline_id: t.s.clone(), clip_id: c.into(), vr });
    let keys = |t: &mut T, c: &str, p: Param, keyframes: Vec<Keyframe>| t.ed.apply(Command::SetClipKeyframes { timeline_id: t.s.clone(), clip_id: c.into(), param: p, keyframes });
    let place = |t: &T, c: &str| clip(t, c).transform.map(|t| (t.x, t.y, t.scale, t.opacity));
    transform(&mut t, &c, half.clone());
    // 付けるまではキーフレームを打てない。文字には付けられない。使えない値は断る
    assert!(keys(&mut t, &c, Param::VrYaw, vec![k(0, 0.0)]).unwrap_err().to_string().contains("VR の切り出し"));
    let front = VrView::front(Vr::Full);
    let text = t.clip.clone();
    assert!(set(&mut t, &text, Some(front)).is_err());
    assert!(set(&mut t, &c, Some(VrView { fov: 170.0, ..front })).unwrap_err().to_string().contains("fov"));
    // 切り出した画面は、拡大 100% で画面いっぱい。不透明度は残る。外すと元の拡大に戻る
    set(&mut t, &c, Some(front)).unwrap();
    assert_eq!(place(&t, &c), Some((0.0, 0.0, 1.0, 0.8)));
    set(&mut t, &c, None).unwrap();
    assert_eq!(place(&t, &c), Some((0.0, 0.0, 0.5, 0.8)));
    // 小さく置いていたものは、小さいまま
    transform(&mut t, &c, Some(Transform { x: 700.0, scale: 0.125, ..half.clone().unwrap() }));
    set(&mut t, &c, Some(front)).unwrap();
    assert_eq!(place(&t, &c), Some((700.0, 0.0, 0.25, 0.8)));
    // 向きと画角のキーフレーム。真上より先へは行かない。固定の値は変わらない
    keys(&mut t, &c, Param::VrYaw, vec![k(0, 350.0), k(10, 370.0)]).unwrap();
    keys(&mut t, &c, Param::VrFov, vec![k(0, 90.0), k(10, 60.0)]).unwrap();
    t.ed.apply(Command::SetClipValues { timeline_id: t.s.clone(), clip_id: c.clone(), at: Rational::integer(35), values: vec![(Param::VrPitch, 20.0)] }).unwrap();
    let v = clip(&t, &c).vr_at(5.0).unwrap();
    assert!((v.yaw - 360.0).abs() < 1e-9 && (v.fov - 75.0).abs() < 1e-9 && v.pitch == 20.0, "{v:?}");
    assert_eq!(clip(&t, &c).vr.unwrap(), VrView { pitch: 20.0, ..front });
    assert_eq!((Param::VrPitch.limit(120.0), Param::from_key("vr_fov"), Param::VrYaw.format(-26.25)), (90.0, Some(Param::VrFov), "-26.2°".to_string()));
    // 解像度と縦横比を変えて合わせても、画面いっぱいのものは画面いっぱい、小さいものは同じ割合
    let resize = |t: &mut T, w: u32, h: u32| {
        t.ed.apply(Command::SetTimelineSettings { timeline_id: t.s.clone(), settings: SequenceSettings { width: w, height: h, ..hd.clone() }, adjust: Some(lemonteavideo_core::command::LayoutAdjust::Fill) }).unwrap();
    };
    resize(&mut t, 1920, 1080);
    assert_eq!(place(&t, &c), Some((350.0, 0.0, 0.25, 0.8)));
    resize(&mut t, 3840, 2160);
    assert_eq!(place(&t, &c), Some((700.0, 0.0, 0.25, 0.8)));
    transform(&mut t, &c, None);
    resize(&mut t, 1080, 1920);
    assert_eq!(place(&t, &c).map_or(1.0, |p| p.2), 1.0);
    // 保存して読み直しても同じ。外すとキーフレームも外れ、元に戻すと戻る
    let (p2, _) = io::load_from_str(&io::to_string(&t.ed.project)).unwrap();
    assert_eq!(p2.sequences, t.ed.project.sequences);
    set(&mut t, &c, None).unwrap();
    assert!(!clip(&t, &c).is_animated(Param::VrYaw) && clip(&t, &c).vr.is_none());
    assert!(t.ed.undo());
    assert!(clip(&t, &c).is_animated(Param::VrYaw));
}

/// 素材ごとの VR の種類と、VR のタイムラインの空間に置く平らなクリップ (文字も)。保存・元に戻す・距離のキーフレーム
#[test]
fn vr_kind_of_media_and_floating_clips() {
    use lemonteavideo_core::vr::{Vr, VrView};
    let mut t = setup();
    let keys = |t: &mut T, c: &str, param: Param, keyframes: Vec<Keyframe>| t.ed.apply(Command::SetClipKeyframes { timeline_id: t.s.clone(), clip_id: c.to_string(), param, keyframes });
    let p = |t: &T| t.ed.project.clone();
    let on = SequenceSettings { edit_extended: true, ..settings(&t) };
    t.ed.apply(Command::SetTimelineSettings { timeline_id: t.s.clone(), settings: on, adjust: None }).unwrap();
    let info: MediaInfo = serde_json::from_value(serde_json::json!({"duration": "60", "video": {"stream_index": 0, "codec": "hevc", "width": 1920, "height": 1080, "frame_rate": "60"}})).unwrap();
    let m = t.ed.apply(Command::AddMedia { path: "a.mov".into(), info: Some(info), proxy: None, fingerprint: None }).unwrap().created[0].clone();
    let source = ClipSource::Media { media_id: m.clone(), stream_index: None };
    let c = t.ed.apply(Command::AddClip { timeline_id: t.s.clone(), track_id: t.v.clone(), source, start: Rational::integer(100), source_in: Rational::ZERO, duration: Rational::integer(20), link: None }).unwrap().created[0].clone();
    assert!(p(&t).media[0].vr_kind().is_flat());
    // 平らな絵の置き方は、拡大を変えない。VR でないタイムラインでは浮かばない
    let before = clip(&t, &c).transform.clone();
    let place = VrView { yaw: 20.0, distance: 1.5, ..VrView::screen() };
    let set = |t: &mut T, c: &str, vr| t.ed.apply(Command::SetClipVr { timeline_id: t.s.clone(), clip_id: c.to_string(), vr });
    set(&mut t, &c, Some(place)).unwrap();
    assert!(clip(&t, &c).transform == before && !clip(&t, &c).reframed() && !p(&t).floats(&p(&t).sequences[0], &clip(&t, &c)));
    let st = SequenceSettings { vr: Vr::HalfLeftRight, ..p(&t).sequences[0].settings.clone() };
    t.ed.apply(Command::SetTimelineSettings { timeline_id: t.s.clone(), settings: st, adjust: None }).unwrap();
    assert!(p(&t).floats(&p(&t).sequences[0], &clip(&t, &c)));
    // 距離のキーフレーム
    keys(&mut t, &c, Param::VrDistance, vec![k(0, 1.0), k(10, 3.0)]).unwrap();
    assert_eq!((clip(&t, &c).vr_at(5.0).unwrap().distance, Param::VrDistance.format(1.5), Param::from_key("vr_distance"), Param::VrDistance.limit(0.0)), (2.0, "1.50 m".to_string(), Some(Param::VrDistance), 0.3));
    // 素材を VR に決めると、浮かばない。文字は VR の種類の向きを持てない
    t.ed.apply(Command::SetMediaVr { media_id: m.clone(), vr: Some(Vr::Full) }).unwrap();
    assert!(p(&t).media[0].vr_kind() == Vr::Full && !p(&t).floats(&p(&t).sequences[0], &clip(&t, &c)));
    let track = p(&t).sequences[0].tracks[0].id.clone();
    let text = t.ed.apply(Command::AddClip { timeline_id: t.s.clone(), track_id: track, source: ClipSource::Text { text: "a".into(), style: Default::default() }, start: Rational::integer(500), source_in: Rational::ZERO, duration: Rational::integer(5), link: None }).unwrap().created[0].clone();
    assert!(set(&mut t, &text, Some(VrView::front(Vr::Full))).is_err());
    set(&mut t, &text, Some(place)).unwrap();
    assert!(set(&mut t, &text, Some(VrView { distance: 0.1, ..place })).is_err());
    let (p2, _) = io::load_from_str(&io::to_string(&t.ed.project)).unwrap();
    assert!(p2.sequences == p(&t).sequences && p2.media[0].vr == Some(Vr::Full));
    // ファイルのメタデータより手で決めたものが先。None でファイルのメタデータに戻る。中身が全部 VR のグループも VR
    t.ed.apply(Command::SetMediaVr { media_id: m, vr: None }).unwrap();
    assert!(p(&t).media[0].vr.is_none() && !io::to_string(&t.ed.project).contains("\"vr\": \"360\""));
}

/// 1 本の VR の録画を、向きの違う何台ものカメラのマルチカメラにする (アングルごとの切り出し)。音は 1 本だけ
#[test]
fn vr_angles_from_one_recording() {
    use lemonteavideo_core::vr::Vr;
    let mut t = setup();
    let info: MediaInfo = serde_json::from_value(serde_json::json!({
        "duration": Rational::integer(60),
        "video": {"stream_index": 0, "codec": "hevc", "width": 7680, "height": 4320, "frame_rate": Rational::integer(60), "vr": "360"},
        "audio": [{"stream_index": 1, "codec": "aac", "channels": 2, "sample_rate": 48000}]
    }))
    .unwrap();
    assert_eq!(info.video.as_ref().unwrap().vr, Vr::Full);
    let m = t.ed.apply(Command::AddMedia { path: "a.mov".into(), info: Some(info), proxy: None, fingerprint: None }).unwrap().created[0].clone();
    let make = |yaw: f64| serde_json::json!({"op": "create_multicam", "name": "vr", "angles": [
        {"media_id": m, "name": "正面", "vr": {"kind": "360"}},
        {"media_id": m, "name": "右", "vr": {"kind": "360", "yaw": yaw, "fov": 60.0}},
        {"media_id": m, "name": "全体"}
    ]});
    let mc = t.ed.apply(serde_json::from_value(make(90.0)).unwrap()).unwrap().created[0].clone();
    let s = t.ed.project.sequence(&mc).unwrap();
    let views: Vec<_> = s.tracks.iter().filter(|t| t.kind == TrackKind::Video).map(|t| t.clips[0].vr.map(|v| (v.yaw, v.fov))).collect();
    assert_eq!(views, [Some((0.0, 90.0)), Some((90.0, 60.0)), None]);
    // 音声のトラックは切り出しを持たず、鳴るのは 1 本目だけ
    let sound: Vec<_> = s.tracks.iter().filter(|t| t.kind == TrackKind::Audio).map(|t| (t.muted, t.clips[0].vr.is_none())).collect();
    assert_eq!(sound, [(false, true), (true, true), (true, true)]);
    // 使えない値は断り、何も作らない
    let n = t.ed.project.sequences.len();
    assert!(t.ed.apply(serde_json::from_value(make(f64::MAX)).unwrap()).unwrap_err().to_string().contains("yaw"));
    assert_eq!(t.ed.project.sequences.len(), n);
}
