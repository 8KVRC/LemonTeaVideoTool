//! クリップの速度: 長さ・素材の時刻の対応・後ろのクリップ・リンク・分割・キーフレーム・元に戻す・保存形式

use lemonteavideo_core::command::{Command, Editor};
use lemonteavideo_core::keyframe::Param;
use lemonteavideo_core::*;

fn r(n: i64) -> Rational {
    Rational::integer(n)
}

struct T {
    ed: Editor,
    s: String,
    v1: String,
    v2: String,
}

fn setup() -> T {
    let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
    let s = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: None }).unwrap().created[0].clone();
    let v1 = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Video, name: "V1".into() }).unwrap().created[0].clone();
    let v2 = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Video, name: "V2".into() }).unwrap().created[0].clone();
    T { ed, s, v1, v2 }
}

fn add(t: &mut T, track: &str, start: i64, src_in: i64, dur: i64, link: Option<&str>) -> String {
    let text = ClipSource::Text { text: "a".into(), style: TextStyle::default() };
    t.ed.apply(Command::AddClip { timeline_id: t.s.clone(), track_id: track.into(), source: text, start: r(start), source_in: r(src_in), duration: r(dur), link: link.map(String::from) }).unwrap().created[0].clone()
}

fn clip(t: &T, id: &str) -> Clip {
    let s = t.ed.project.sequence(&t.s).unwrap();
    let (ti, ci) = s.find_clip(id).unwrap();
    s.tracks[ti].clips[ci].clone()
}

fn speed(t: &mut T, ids: &[&str], sp: Rational, ripple: bool) -> Result<(), command::CommandError> {
    t.ed.apply(Command::SetClipSpeed { timeline_id: t.s.clone(), clip_ids: ids.iter().map(|x| x.to_string()).collect(), speed: sp, change_pitch: false, ripple, keep_duration: false }).map(|_| ())
}

/// 速度を変えると、素材の中で使う範囲はそのままでタイムライン上の長さが変わる。素材の時刻は 頭 + 経過 × 速度
#[test]
fn speed_changes_length_and_mapping() {
    let mut t = setup();
    let v1 = t.v1.clone();
    let a = add(&mut t, &v1, 10, 4, 10, None);
    speed(&mut t, &[&a], r(2), false).unwrap();
    let c = clip(&t, &a);
    assert_eq!((c.start, c.source_in, c.duration, c.source_duration()), (r(10), r(4), r(5), r(10)));
    assert_eq!(c.local_time(r(12)), r(8));
    assert_eq!(c.timeline_time(r(8)), r(12));
    assert!((c.local_time_f64(12.5) - 9.0).abs() < 1e-12);
    // 1/3 倍: 30 秒（フレームに丸める）。戻すと元の長さ
    speed(&mut t, &[&a], Rational::new(1, 3), false).unwrap();
    assert_eq!(clip(&t, &a).duration, r(30));
    speed(&mut t, &[&a], Rational::ONE, false).unwrap();
    assert_eq!(clip(&t, &a).duration, r(10));
    // 範囲の外は断る
    assert!(speed(&mut t, &[&a], Rational::new(1, 20), false).is_err());
    assert!(speed(&mut t, &[&a], r(11), false).is_err());
}

/// 後ろのクリップ: ずらさないときはその手前までで切り、ずらすときは長さの差だけずらす（短くなれば詰める）
#[test]
fn following_clips() {
    let mut t = setup();
    let v1 = t.v1.clone();
    let a = add(&mut t, &v1, 0, 0, 10, None);
    let b = add(&mut t, &v1, 12, 0, 5, None);
    speed(&mut t, &[&a], Rational::new(1, 2), false).unwrap();
    assert_eq!(clip(&t, &a).duration, r(12));
    assert_eq!(clip(&t, &b).start, r(12));
    assert!(t.ed.undo());
    speed(&mut t, &[&a], Rational::new(1, 2), true).unwrap();
    assert_eq!(clip(&t, &a).duration, r(20));
    assert_eq!(clip(&t, &b).start, r(22));
    // 速くすると詰める
    speed(&mut t, &[&a], r(2), true).unwrap();
    assert_eq!(clip(&t, &a).duration, r(5));
    assert_eq!(clip(&t, &b).start, r(7));
    // 元に戻すと元通り
    assert!(t.ed.undo());
    assert!(t.ed.undo());
    assert_eq!((clip(&t, &a).duration, clip(&t, &a).speed, clip(&t, &b).start), (r(10), Rational::ONE, r(12)));
}

/// リンクしたクリップ（ほかのトラック）もまとめて同じ速度になり、ずらすときはそれぞれのトラックで
#[test]
fn linked_clips_follow() {
    let mut t = setup();
    let (v1, v2) = (t.v1.clone(), t.v2.clone());
    let a = add(&mut t, &v1, 0, 0, 10, Some("L"));
    let b = add(&mut t, &v2, 0, 0, 10, Some("L"));
    let n = add(&mut t, &v2, 10, 0, 4, None);
    speed(&mut t, &[&a, &b], Rational::new(1, 2), true).unwrap();
    for id in [&a, &b] {
        assert_eq!((clip(&t, id).duration, clip(&t, id).speed), (r(20), Rational::new(1, 2)));
    }
    assert_eq!(clip(&t, &n).start, r(20));
}

/// 分割: 右側の頭は分割位置の素材の時刻。キーフレームの値は分割の前後で同じ
#[test]
fn split_with_speed_keeps_values() {
    let mut t = setup();
    let st = SequenceSettings { edit_extended: true, ..t.ed.project.sequence(&t.s).unwrap().settings.clone() };
    t.ed.apply(Command::SetTimelineSettings { timeline_id: t.s.clone(), settings: st, adjust: None }).unwrap();
    let v1 = t.v1.clone();
    let a = add(&mut t, &v1, 10, 0, 10, None);
    t.ed.apply(Command::SetClipKeyframes { timeline_id: t.s.clone(), clip_id: a.clone(), param: Param::Opacity, keyframes: vec![Keyframe::new(r(0), 0.0), Keyframe::new(r(10), 1.0)] }).unwrap();
    speed(&mut t, &[&a], r(2), false).unwrap();
    let sample = |t: &T| -> Vec<f64> {
        let s = t.ed.project.sequence(&t.s).unwrap();
        (0..50)
            .map(|i| {
                let tt = Rational::new(100 + i, 10);
                let c = s.tracks.iter().flat_map(|x| x.clips.iter()).find(|c| c.start <= tt && tt < c.end()).unwrap();
                c.value_at(Param::Opacity, c.local_time(tt).as_f64())
            })
            .collect()
    };
    let before = sample(&t);
    // 2 倍速: タイムラインの 12.5 秒 = 素材の 5 秒 = 不透明度 0.5
    assert!((before[25] - 0.5).abs() < 1e-9);
    let right = t.ed.apply(Command::SplitClip { timeline_id: t.s.clone(), clip_id: a.clone(), at: Rational::new(25, 2) }).unwrap().created[0].clone();
    let rc = clip(&t, &right);
    assert_eq!((rc.start, rc.source_in, rc.duration, rc.speed), (Rational::new(25, 2), r(5), Rational::new(5, 2), r(2)));
    assert_eq!(clip(&t, &a).source_end(), r(5));
    // キーフレームはそれぞれの範囲（素材の 0〜5 / 5〜10）
    assert_eq!(clip(&t, &a).keyframes[&Param::Opacity].last().unwrap().time, r(5));
    assert_eq!(rc.keyframes[&Param::Opacity][0].time, r(5));
    for (x, y) in before.iter().zip(sample(&t)) {
        assert!((x - y).abs() < 1e-9);
    }
}

/// 長さを変えずに速度だけ変える（置いたクリップに速度を付けるとき）。保存形式: 等倍は書かない
#[test]
fn keep_duration_and_format() {
    let mut t = setup();
    let v1 = t.v1.clone();
    let a = add(&mut t, &v1, 0, 0, 10, None);
    let j = serde_json::to_value(clip(&t, &a)).unwrap();
    assert!(j.get("speed").is_none() && j.get("change_pitch").is_none());
    t.ed.apply(Command::SetClipSpeed { timeline_id: t.s.clone(), clip_ids: vec![a.clone()], speed: Rational::new(3, 2), change_pitch: true, ripple: false, keep_duration: true }).unwrap();
    let c = clip(&t, &a);
    assert_eq!((c.duration, c.source_duration(), c.change_pitch), (r(10), r(15), true));
    let (p2, _) = io::load_from_str(&io::to_string(&t.ed.project)).unwrap();
    assert_eq!(p2.sequences, t.ed.project.sequences);
    let j = serde_json::to_value(&c).unwrap();
    assert_eq!(j["speed"], serde_json::json!("3/2"));
}
