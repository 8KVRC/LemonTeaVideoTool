//! 素材の絵の向き（素材の右クリックの「向き」。`SourceFx::turn`）。
//!
//! スマートフォンで縦に撮った写真・動画は、読み込むと、ファイルに書かれた向きのとおりに立てて見せる（`Command::AddMedia`）。
//! 前の版で読み込んだ素材（見え方を変えないように、寝たまま）と、メタデータの間違った素材は、ここで直す。

use crate::state::{Doc, media_name};
use eframe::egui;
use lemonteavideo_core::command::Command;
use lemonteavideo_core::source::{SourceFx, Turn};
use std::path::Path;

/// 今見えている絵からの変え方
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Act {
    /// ファイルに書かれた向き
    File,
    Right,
    Left,
    Mirror,
    /// 元の絵のまま
    Plain,
}

impl Act {
    fn label(self) -> &'static str {
        match self {
            Act::File => tr!("ファイルのメタデータに合わせる"),
            Act::Right => tr!("右に 90 度回す"),
            Act::Left => tr!("左に 90 度回す"),
            Act::Mirror => tr!("左右を反転"),
            Act::Plain => tr!("元の絵のまま (回さない)"),
        }
    }
}

/// 右クリックのメニューの「向き」。選んだら Some
pub fn menu(ui: &mut egui::Ui) -> Option<Act> {
    let mut out = None;
    let r = ui.menu_button(tr!("向き"), |ui| {
        for a in [Act::File, Act::Right, Act::Left, Act::Mirror, Act::Plain] {
            if ui.button(a.label()).clicked() {
                out = Some(a);
            }
        }
    });
    r.response.on_hover_text(tr!("横に寝ている写真・動画を立てます。スマートフォンで縦に撮ったものは、読み込むと自動で立ちます (前の版で読み込んだものは、ここで直せます)"));
    out
}

/// 素材 `ids` の向きを変える。知らせる文を返す
pub fn apply(doc: &mut Doc, ids: &[String], act: Act) -> Result<String, String> {
    let p = &doc.editor.project;
    // 同じファイルの素材は一緒に（処理はファイルごとに 1 つ。`source_fx`）
    let picked = |m: &lemonteavideo_core::Media| ids.iter().any(|id| *id == m.id || p.media(id).is_some_and(|x| x.path == m.path));
    let list: Vec<_> = p.media.iter().filter(|m| picked(m) && m.info.as_ref().is_some_and(|i| i.video.is_some())).collect();
    let Some(one) = list.first() else { return Err(tr!("映像のない素材の向きは変えられません").into()) };
    let (mut cmds, mut stale, mut tiled, mut svg) = (Vec::new(), false, false, false);
    for m in &list {
        let old = m.fx.clone().unwrap_or_default();
        let turn = match act {
            Act::File => lemonteavideo_media::turn::of_file(Path::new(&m.path)),
            Act::Right => old.turn.turned(90),
            Act::Left => old.turn.turned(-90),
            Act::Mirror => old.turn.mirrored(),
            Act::Plain => Turn::NONE,
        };
        if turn == old.turn {
            continue;
        }
        if !turn.is_none() && lemonteavideo_media::svg::is_svg_path(Path::new(&m.path)) {
            svg = true;
            continue;
        }
        // 映像トラックに分けたタイルは 1 枚につないで読むので、絵を作り変えられない（`source_ui::apply` と同じ）
        if !turn.is_none() && old.video_stream.is_none() && (old.tiles.is_some() || lemonteavideo_media::tiles::layout(Path::new(&m.path)).is_some()) {
            tiled = true;
            continue;
        }
        let fx = SourceFx { turn, ..old };
        stale |= m.proxy_matches_fx() && m.fx_signature() != fx.signature();
        cmds.push(Command::SetMediaFx { media_id: m.id.clone(), fx, video: None });
    }
    let mut text = match cmds.len() {
        0 if tiled => return Err(tr!("この素材は映像がタイルに分かれているため、向きは変えられません").into()),
        0 if svg => return Err(tr!("SVG の向きは変えられません。置いたクリップを回転してください").into()),
        0 if act == Act::File => return Ok(tr!("今の向きは、ファイルのメタデータと同じです").into()),
        0 => return Ok(tr!("向きは変わりませんでした").into()),
        1 => tf!("「{}」の向きを変えました", media_name(p, cmds.first().map_or(&one.id, |c| if let Command::SetMediaFx { media_id, .. } = c { media_id } else { &one.id }))),
        n => tf!("{n} 個の素材の向きを変えました"),
    };
    if stale {
        text += tr!("。プロキシは前の設定のものなので使いません (作り直してください)");
    }
    doc.apply_batch(cmds)?;
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use lemonteavideo_core::{MediaInfo, Rational, VideoInfo};

    fn info(turn: Turn) -> MediaInfo {
        let v = VideoInfo { stream_index: 0, audio_streams: vec![], codec: "mjpeg".into(), width: 4000, height: 3000, frame_rate: Rational::integer(25), pix_fmt: "yuvj420p".into(), vfr_suspected: false, alpha: None, still: true, color_space: None, scan: None, sample_aspect: None, hdr: None, vr: Default::default(), turn, fill: None };
        MediaInfo { duration: Rational::integer(5), video: Some(v), audio: vec![], video_tracks: vec![] }
    }

    /// はじめに読み込んだ動画が縦なら、タイムラインも縦に合わせる（あとの確認画面でも、この素材に合わせたタイムラインとみなす）
    #[test]
    fn first_tall_video_makes_a_tall_timeline() {
        let mut d = Doc::new_empty();
        let mut i = info(Turn { degrees: 90, mirror: false });
        let v = i.video.as_mut().unwrap();
        (v.still, v.width, v.height, v.frame_rate) = (false, 3840, 2160, Rational::integer(30));
        let v = v.clone();
        d.import_probed(vec![("phone.mov".into(), i)], crate::state::MatchChoice::Adjust).unwrap();
        let s = d.seq().settings.clone();
        assert_eq!((s.width, s.height), (2160, 3840));
        assert!(crate::source_ui::timeline_from(&s, &v));
    }

    /// 新しく読み込んだ縦の写真は立って見え、前の版の素材はそのまま。同じファイルを読み込み直しても、前からある素材と同じ向き。手で直せる
    #[test]
    fn photos_stand_up() {
        let mut d = Doc::new_empty();
        let add = |d: &mut Doc, path: &str, turn: Turn| d.apply(Command::AddMedia { path: path.into(), info: Some(info(turn)), proxy: None, fingerprint: None }).unwrap().created[0].clone();
        let size = |d: &Doc, id: &str| d.editor.project.media(id).unwrap().video_out().map(|v| (v.width, v.height)).unwrap();
        let cw = Turn { degrees: 90, mirror: false };
        let (new, flat) = (add(&mut d, "new.jpg", cw), add(&mut d, "flat.jpg", Turn::NONE));
        assert_eq!((size(&d, &new), size(&d, &flat)), ((3000, 4000), (4000, 3000)));
        // 前の版で読み込んだもの: 情報に向きがなく、処理もない
        let old = add(&mut d, "old.jpg", Turn::NONE);
        let again = add(&mut d, "old.jpg", cw);
        assert_eq!(size(&d, &again), (4000, 3000), "前からある素材と同じ向き");
        apply(&mut d, std::slice::from_ref(&old), Act::Right).unwrap();
        assert_eq!((size(&d, &old), size(&d, &again)), ((3000, 4000), (3000, 4000)), "同じファイルの素材は一緒に");
        apply(&mut d, &[new.clone(), flat.clone()], Act::Left).unwrap();
        assert_eq!((size(&d, &new), size(&d, &flat)), ((4000, 3000), (3000, 4000)));
        assert!(d.editor.project.media(&new).unwrap().fx.is_none(), "元の向きに戻ったら、処理なし");
        apply(&mut d, std::slice::from_ref(&flat), Act::Plain).unwrap();
        assert_eq!(size(&d, &flat), (4000, 3000));
        // 元に戻す (1 回で)
        d.undo();
        assert_eq!(size(&d, &flat), (3000, 4000));
    }
}
