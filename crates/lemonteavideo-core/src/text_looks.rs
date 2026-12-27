//! 歌詞のスタイル: 文字の書式と文字のエフェクト（アニメーション・色送り・グラデーション・2 重の縁取り）を組み合わせた、
//! 1 回で当てる見た目（初心者向け）。
//!
//! - 大きさに関わる値（縁取りの太さ・影・動きの量・境のぼかし）は文字の大きさ S に対する割合で決める（どの解像度でも同じ見た目）
//! - キーフレームは使わない（進め方「クリップの長さに合わせる」）ので、編集拡張がオフでも当てられる
//! - どれも文字だけを塗り、下の映像を読まないので、色拡張がオフでも使える
//! - 当てるときは、文字の色・縁取り・影だけを変え（フォント・大きさ・位置・揃え・行間はそのまま）、文字のエフェクトを入れ替える
//!   （文字のパスと文字以外のエフェクトは残す）。1 回の取り消しで戻る（`commands` を `apply_batch` で）

use crate::command::Command;
use crate::effects::{EffectKind, VideoEffect, next_id};
use crate::keyframe::{Param, pack_rgba};
use crate::{ClipSource, Project, TextShadow, TextStyle};

/// 歌詞のスタイル
pub struct TextLook {
    pub id: &'static str,
    pub label: &'static str,
    /// どんな見た目か（一覧の説明）
    pub hint: &'static str,
}

pub const LOOKS: &[TextLook] = &[
    TextLook { id: "simple", label: nt!("シンプル"), hint: nt!("白い文字に細い縁取りと影。行ごとに下からふわっと出て消える") },
    TextLook { id: "karaoke", label: nt!("カラオケ (なめらか)"), hint: nt!("白い文字がクリップの長さに合わせて左から青く塗り替わる (縁取りは紺から白へ)") },
    TextLook { id: "karaoke_steps", label: nt!("カラオケ (1 文字ずつ)"), hint: nt!("カラオケと同じ色で、1 文字ずつ塗り替わる") },
    TextLook { id: "soft", label: nt!("ふわっと 1 文字ずつ"), hint: nt!("1 文字ずつ下から浮かんで出る。白から淡い青へのグラデーション") },
    TextLook { id: "typewriter", label: nt!("タイプライター"), hint: nt!("1 文字ずつ順に現れる") },
    TextLook { id: "pop", label: nt!("ポップ (弾む)"), hint: nt!("1 文字ずつ弾んで出る。出るときは黄色、ピンクからオレンジのグラデーションと 2 重の縁取り") },
    TextLook { id: "double", label: nt!("袋文字 (2 重の縁取り)"), hint: nt!("黄色からオレンジのグラデーションに、濃い赤と白の 2 重の縁取り。1 文字ずつ縮んで出る") },
    TextLook { id: "slide", label: nt!("単語スライド"), hint: nt!("単語ごとに右から滑り込む") },
];

pub fn find(id: &str) -> Option<&'static TextLook> {
    LOOKS.iter().find(|l| l.id == id)
}

/// 文字の書式の変え方（色・縁取り・影。大きさの割合は S に掛ける）
struct Look {
    color: &'static str,
    outline: &'static str,
    outline_k: f64,
    /// 影: (色, ぼかしの割合, 濃度, 距離の割合, 向き)
    shadow: Option<(&'static str, f64, f64, f64, f64)>,
    /// 文字のエフェクト: (種類, 値。大きさの値は S の割合で、`px` に名前を並べたものだけ S を掛ける)
    fx: Vec<(EffectKind, Vec<(&'static str, f64)>)>,
}

const PX: &[&str] = &["move_x", "move_y", "feather", "border"];

fn rgb(c: u32) -> f64 {
    pack_rgba([(c >> 16) as u8, (c >> 8) as u8, c as u8, 255])
}

fn look(id: &str) -> Option<Look> {
    use EffectKind::*;
    // 行ごとに出て消える（色送りの見た目に重ねる）
    let line_fade = |inn: f64, out: f64| (TextAnimate, vec![("unit", 2.0), ("spread", 0.0), ("ease", 1.0), ("move_y", 0.0), ("opacity", 0.0), ("timing", 1.0), ("in_secs", inn), ("out_secs", out)]);
    let karaoke = |steps: bool| {
        vec![
            (TextKaraoke, vec![("color", rgb(0x2E7DFF)), ("edge", 1.0), ("edge_color", rgb(0xFFFFFF)), ("feather", 0.05), ("wipe_unit", if steps { 1.0 } else { 0.0 }), ("timing", 1.0), ("lead_in", 0.4), ("lead_out", 0.4)]),
            line_fade(0.2, 0.2),
        ]
    };
    Some(match id {
        "simple" => Look {
            color: "#F5F5F5",
            outline: "#101820",
            outline_k: 0.06,
            shadow: Some(("#000000", 0.0, 60.0, 0.03, 45.0)),
            fx: vec![(TextAnimate, vec![("unit", 2.0), ("spread", 0.0), ("ease", 1.0), ("move_y", 0.15), ("opacity", 0.0), ("timing", 1.0), ("in_secs", 0.25), ("out_secs", 0.2)])],
        },
        "karaoke" => Look { color: "#FFFFFF", outline: "#0A1A40", outline_k: 0.07, shadow: None, fx: karaoke(false) },
        "karaoke_steps" => Look { color: "#FFFFFF", outline: "#0A1A40", outline_k: 0.07, shadow: None, fx: karaoke(true) },
        "soft" => Look {
            color: "#FFFFFF",
            outline: "#102040CC",
            outline_k: 0.04,
            shadow: Some(("#000000", 0.08, 40.0, 0.0, 90.0)),
            fx: vec![
                (TextAnimate, vec![("unit", 0.0), ("spread", 75.0), ("ease", 1.0), ("move_y", 0.25), ("opacity", 0.0), ("timing", 1.0), ("in_secs", 1.0), ("out_secs", 0.4)]),
                (TextGradient, vec![("start_color", rgb(0xFFFFFF)), ("end_color", rgb(0xCDE4FF)), ("angle", 90.0), ("span", 1.0), ("target", 0.0)]),
            ],
        },
        "typewriter" => Look {
            color: "#FFFFFF",
            outline: "#000000",
            outline_k: 0.05,
            shadow: Some(("#000000", 0.0, 60.0, 0.03, 45.0)),
            fx: vec![(TextAnimate, vec![("unit", 0.0), ("spread", 0.0), ("ease", 0.0), ("move_y", 0.0), ("opacity", 0.0), ("timing", 1.0), ("in_secs", 1.0), ("out_secs", 0.0)])],
        },
        "pop" => Look {
            color: "#FFFFFF",
            outline: "#FFFFFF",
            outline_k: 0.09,
            shadow: Some(("#5A1A6E", 0.0, 100.0, 0.05, 45.0)),
            fx: vec![
                (TextAnimate, vec![("unit", 0.0), ("spread", 60.0), ("ease", 4.0), ("move_y", 0.0), ("scale", 0.0), ("rotation", -12.0), ("opacity", 0.0), ("timing", 1.0), ("in_secs", 0.8), ("out_secs", 0.3), ("tint", 1.0), ("tint_color", rgb(0xFFE14D))]),
                (TextGradient, vec![("start_color", rgb(0xFF6FB5)), ("end_color", rgb(0xFFA040)), ("angle", 90.0), ("span", 1.0), ("target", 0.0)]),
                (TextBorder, vec![("color", rgb(0x5A1A6E)), ("border", 0.06)]),
            ],
        },
        "double" => Look {
            color: "#FFFFFF",
            outline: "#7A0010",
            outline_k: 0.08,
            shadow: Some(("#7A0010", 0.0, 100.0, 0.06, 90.0)),
            fx: vec![
                (TextAnimate, vec![("unit", 0.0), ("spread", 60.0), ("ease", 1.0), ("move_y", 0.0), ("scale", 140.0), ("opacity", 0.0), ("timing", 1.0), ("in_secs", 0.6), ("out_secs", 0.2)]),
                (TextGradient, vec![("start_color", rgb(0xFFE600)), ("end_color", rgb(0xFF8A00)), ("angle", 90.0), ("span", 1.0), ("target", 0.0)]),
                (TextBorder, vec![("color", rgb(0xFFFFFF)), ("border", 0.06)]),
            ],
        },
        "slide" => Look {
            color: "#FFFFFF",
            outline: "#303030",
            outline_k: 0.05,
            shadow: Some(("#000000", 0.06, 50.0, 0.0, 90.0)),
            fx: vec![(TextAnimate, vec![("unit", 1.0), ("spread", 50.0), ("ease", 1.0), ("move_x", 0.5), ("move_y", 0.0), ("opacity", 0.0), ("timing", 1.0), ("in_secs", 0.8), ("out_secs", 0.3)])],
        },
        _ => return None,
    })
}

/// 歌詞のスタイルで変わる文字のエフェクト（入れ替える種類。文字のパスは残す）。文字の出し方・消し方も、登場と退場の動きが重ならないように外す
const REPLACED: &[EffectKind] = &[EffectKind::TextAnimate, EffectKind::TextShow, EffectKind::TextKaraoke, EffectKind::TextGradient, EffectKind::TextBorder];

/// 文字のクリップに歌詞のスタイル `id` を当てるコマンド（`apply_batch` で 1 回の取り消しにする）。
/// 書式の色・縁取り・影のキーフレームは外す（残すとスタイルの色を上書きする）
pub fn commands(project: &Project, timeline_id: &str, clip_id: &str, id: &str) -> Result<Vec<Command>, String> {
    let lk = look(id).ok_or_else(|| tf!("歌詞のスタイル {id} はありません"))?;
    let seq = project.sequence(timeline_id).ok_or(tr!("タイムラインがありません"))?;
    let (ti, ci) = seq.find_clip(clip_id).ok_or(tr!("クリップがありません"))?;
    let c = &seq.tracks[ti].clips[ci];
    let ClipSource::Text { style, .. } = &c.source else { return Err(tr!("歌詞のスタイルは文字のクリップに当ててください").into()) };
    let s = style.size.max(1.0);
    let style = TextStyle {
        color: lk.color.into(),
        outline_color: lk.outline.into(),
        outline_width: (lk.outline_k * s * 10.0).round() / 10.0,
        shadow: lk.shadow.map(|(color, blur, opacity, distance, angle)| TextShadow { color: color.into(), blur: (blur * s * 10.0).round() / 10.0, opacity, distance: (distance * s * 10.0).round() / 10.0, angle }),
        ..style.clone()
    };
    // エフェクト: `REPLACED` の種類を入れ替える（同じ種類があれば番号を引き継ぐ）
    let mut list: Vec<VideoEffect> = c.effects.iter().filter(|e| !REPLACED.contains(&e.kind)).cloned().collect();
    for (kind, vals) in &lk.fx {
        // (値にキーフレームのあるものの番号は使わない。同じ番号だとキーフレームが残り、スタイルの値より優先される)
        let id = c.effects.iter().find(|e| e.kind == *kind && !c.keyframes.keys().any(|k| k.fx().is_some_and(|(id, _)| id as u32 == e.id))).map(|e| e.id).unwrap_or_else(|| next_id(&list).max(next_id(&c.effects)));
        let mut e = VideoEffect::new(*kind, id);
        for (n, v) in vals {
            e.set(n, if PX.contains(n) { v * s } else { *v });
        }
        list.push(e);
    }
    let looks = [
        Command::SetClipText { timeline_id: timeline_id.into(), clip_id: clip_id.into(), text: None, style: Some(style) },
        Command::SetClipEffects { timeline_id: timeline_id.into(), clip_id: clip_id.into(), effects: list },
    ];
    // キーフレームを先に外す（外すと頭のキーフレームの値が固定の値に残るので、あとに外すと、スタイルの色が前の色に戻る）
    let mut out = Vec::new();
    for p in [Param::TextColor, Param::OutlineColor, Param::OutlineWidth, Param::ShadowColor, Param::ShadowOpacity, Param::ShadowBlur, Param::ShadowDistance, Param::ShadowAngle] {
        if c.keyframes.contains_key(&p) {
            out.push(Command::SetClipKeyframes { timeline_id: timeline_id.into(), clip_id: clip_id.into(), param: p, keyframes: Vec::new() });
        }
    }
    out.extend(looks);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::Editor;
    use crate::{Rational, SequenceSettings, TrackKind};

    /// 色や文字のエフェクトの値にキーフレームがある文字に当てても、スタイルの色になる（前の色に戻らない・前のキーフレームが残らない）
    #[test]
    fn looks_replace_keyframed_values() {
        use crate::keyframe::Keyframe;
        let mut e = Editor::new(Project::new("p", SequenceSettings { edit_extended: true, ..Default::default() }));
        let s = e.apply(Command::CreateTimeline { name: "t".into(), settings: Some(SequenceSettings { edit_extended: true, ..Default::default() }) }).unwrap().created[0].clone();
        let t = e.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Video, name: "V".into() }).unwrap().created[0].clone();
        let source = ClipSource::Text { text: "歌詞".into(), style: TextStyle::default() };
        let c = e.apply(Command::AddClip { timeline_id: s.clone(), track_id: t, source, start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::integer(4), link: None }).unwrap().created[0].clone();
        for look in LOOKS {
            let mut ed = Editor::new(e.project.clone());
            let keys = |v: f64| vec![Keyframe::new(Rational::ZERO, v), Keyframe::new(Rational::integer(2), v)];
            let green = crate::keyframe::pack_rgba([0, 255, 0, 255]);
            ed.apply(Command::SetClipKeyframes { timeline_id: s.clone(), clip_id: c.clone(), param: Param::TextColor, keyframes: keys(green) }).unwrap();
            ed.apply_batch(commands(&ed.project, &s, &c, look.id).unwrap()).unwrap();
            let clip = &ed.project.sequence(&s).unwrap().tracks[0].clips[0];
            let ClipSource::Text { style, .. } = &clip.source else { panic!() };
            assert!(!clip.keyframes.contains_key(&Param::TextColor) && !style.color.eq_ignore_ascii_case("#00FF00"), "{}: {}", look.id, style.color);
        }
    }

    /// どのスタイルにも中身があり、値の名前はすべて種類の値（打ち間違いがない）
    #[test]
    fn looks_are_complete() {
        for l in LOOKS {
            let lk = look(l.id).unwrap_or_else(|| panic!("{}", l.id));
            for (kind, vals) in &lk.fx {
                for (n, _) in vals {
                    assert!(kind.value_names().any(|m| m == *n), "{} の {:?} に {n} はない", l.id, kind);
                }
                assert!(!kind.changes_color(), "{} は色拡張がオフでも使える", l.id);
            }
            assert!(crate::effects::key_spec("timing").is_some());
        }
        assert!(find("karaoke").is_some() && find("nothing").is_none());
    }

    /// 色拡張・編集拡張がオフのタイムラインでも当てられ、1 回の取り消しで戻る。大きさは文字の大きさの割合、
    /// フォント・大きさ・位置はそのまま、文字以外のエフェクトと文字のパスは残り、同じ種類の番号は引き継ぐ。色のキーフレームは外す
    #[test]
    fn applies_as_one_step_without_extensions() {
        use crate::command::Editor;
        use crate::{Rational, SequenceSettings, TrackKind};
        let st = SequenceSettings { width: 1920, height: 1080, frame_rate: Rational::integer(30), ..Default::default() };
        let mut ed = Editor::new(Project::new("t", st.clone()));
        let s = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: Some(st) }).unwrap().created[0].clone();
        let v = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Video, name: "V1".into() }).unwrap().created[0].clone();
        let style = TextStyle { size: 100.0, x: 30.0, font: "meiryo.ttc".into(), ..Default::default() };
        let src = ClipSource::Text { text: "歌詞".into(), style };
        let c = ed.apply(Command::AddClip { timeline_id: s.clone(), track_id: v, source: src, start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::integer(4), link: None }).unwrap().created[0].clone();
        let blur = VideoEffect::new(EffectKind::Blur, 3);
        let path = VideoEffect::new(EffectKind::TextPath, 5);
        let anim = VideoEffect::new(EffectKind::TextAnimate, 7);
        ed.apply(Command::SetClipEffects { timeline_id: s.clone(), clip_id: c.clone(), effects: vec![blur, path, anim] }).unwrap();
        let before = ed.project.clone();
        ed.apply_batch(commands(&ed.project, &s, &c, "pop").unwrap()).unwrap();
        let seq = ed.project.sequence(&s).unwrap();
        let (ti, ci) = seq.find_clip(&c).unwrap();
        let clip = &seq.tracks[ti].clips[ci];
        let ClipSource::Text { style, .. } = &clip.source else { panic!() };
        assert_eq!((style.size, style.x, style.font.as_str()), (100.0, 30.0, "meiryo.ttc"));
        assert_eq!(style.outline_width, 9.0);
        assert_eq!(style.shadow.as_ref().unwrap().distance, 5.0);
        let kinds: Vec<(EffectKind, u32)> = clip.effects.iter().map(|e| (e.kind, e.id)).collect();
        assert!(kinds.contains(&(EffectKind::Blur, 3)) && kinds.contains(&(EffectKind::TextPath, 5)) && kinds.contains(&(EffectKind::TextAnimate, 7)), "{kinds:?}");
        assert!(kinds.iter().any(|k| k.0 == EffectKind::TextBorder) && kinds.iter().any(|k| k.0 == EffectKind::TextGradient));
        let border = clip.effects.iter().find(|e| e.kind == EffectKind::TextBorder).unwrap();
        assert!((border.get("border") - 6.0).abs() < 1e-9);
        assert_eq!(clip.effects.iter().find(|e| e.kind == EffectKind::TextAnimate).unwrap().get("timing"), 1.0);
        // 別のスタイルに替えると、そのスタイルにない色の変え方は外れる
        ed.apply_batch(commands(&ed.project, &s, &c, "simple").unwrap()).unwrap();
        let seq = ed.project.sequence(&s).unwrap();
        let (ti, ci) = seq.find_clip(&c).unwrap();
        assert!(!seq.tracks[ti].clips[ci].effects.iter().any(|e| matches!(e.kind, EffectKind::TextBorder | EffectKind::TextGradient)));
        // 2 回の取り消しで元どおり
        assert!(ed.undo() && ed.undo());
        assert_eq!(ed.project.sequence(&s), before.sequence(&s));
        // 文字以外のクリップには当てられない
        assert!(commands(&ed.project, &s, "none", "pop").is_err());
    }
}
