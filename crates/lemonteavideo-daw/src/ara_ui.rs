//! クリップをまるごと編集するプラグイン（ARA2）の、画面の側: 編集を曲に書き戻す・選んでいるクリップを伝える・プラグインの画面の再生ボタンに応える・
//! クリップのメニューと欄。曲の渡し方は `lemonteavideo_sound::ara`

use crate::doc::track_name;
use crate::view::Cx;
use eframe::egui::{self, RichText};
use lemonteavideo_i18n::{tf, tr};
use lemonteavideo_plugin::live::Key;
use lemonteavideo_plugin::live::ara::{AraNews, Ask, Selection};
use lemonteavideo_plugin::registry;
use lemonteavideo_song::edit::AraChange;
use lemonteavideo_song::model::{AudioClip, Fx, Insert, Track, TrackKind, ara_media};
use lemonteavideo_song::{Clip, Note, Op, Song, Tick};
use lemonteavideo_sound::ara;
use lemonteavideo_sound::plug::{self, PluginEffect};
use lemonteavideo_ui::theme::Pal;
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Default)]
pub struct Look {
    /// 最後に書き戻した編集（クリップ, 時刻, そのときの曲の版）。続けて変えたものは、取り消しの 1 段にまとめる
    last: Option<(Vec<String>, Instant, u64)>,
    /// 最後に曲を渡したときの、置き場の版（素材を読み終わったら、渡し直す）
    seen: u64,
}

/// 続けて変えたとみなす間隔
const SAME: Duration = Duration::from_millis(2500);

/// クリップのあるトラックと、そこに付けた ARA2 のプラグイン
pub fn of<'a>(song: &'a Song, clip: &str) -> Option<(&'a Arc<Track>, Key, &'a PluginEffect)> {
    let t = &song.tracks[song.find_clip(clip)?.0];
    let (i, p) = ara::insert_of(t)?;
    Some((t, plug::key(&t.id, Some(i.id)), p))
}

/// このプラグインを、クリップをまるごと渡す形で足せるか（音声のトラックで、まだほかにないとき）
pub fn wants(song: &Song, track: &str, info: &lemonteavideo_plugin::PluginInfo) -> bool {
    info.ara && free(song, track)
}

/// クリップをまるごと編集するプラグインを、まだ足せるトラックか
pub fn free(song: &Song, track: &str) -> bool {
    song.track(track).is_some_and(|t| t.kind == TrackKind::Audio && !t.channel.inserts.iter().any(|i| i.ara))
}

fn stretches(cx: &Cx, p: &PluginEffect) -> bool {
    cx.player.bank().rack().and_then(|r| r.stretches(&p.id)).unwrap_or(false)
}

/// クリップを、プラグインの画面で開く。ARA2 のプラグインのないトラックなら false
pub fn open_clip(cx: &mut Cx, song: &Song, clip: &str) -> bool {
    let Some((_, k, _)) = of(song, clip) else { return false };
    cx.doc.show_clip(clip);
    select(cx);
    crate::plugs::open(cx, &k);
    true
}

/// 選んでいるクリップを伝える（開いているものを先頭に）
fn select(cx: &Cx) {
    let Some(r) = cx.player.bank().rack() else { return };
    let first = cx.doc.open.iter().filter(|c| cx.doc.clips.contains(*c));
    let rest = cx.doc.clips.iter().filter(|c| Some(*c) != cx.doc.open.as_ref());
    r.select(Selection { clips: first.chain(rest).cloned().collect(), range: None });
}

/// 毎フレーム
pub fn poll(ctx: &egui::Context, cx: &mut Cx) {
    let song = cx.doc.song().clone();
    if !ara::used(&song) {
        return;
    }
    let bank = cx.player.bank().clone();
    let v = bank.version();
    if cx.view.ara.seen != v && !cx.taping() {
        cx.view.ara.seen = v;
        bank.sync(&song);
    }
    let Some(r) = bank.rack() else { return };
    let map = cx.doc.map();
    for a in r.asks() {
        // 録っている間は、位置を動かさない
        if cx.taping() {
            continue;
        }
        let at = |s: f64| map.tick(s.max(0.0));
        match a {
            Ask::Play if !cx.player.playing() => cx.play(true),
            Ask::Stop if cx.player.playing() => cx.play(false),
            Ask::Seek(s) => cx.seek(at(s)),
            Ask::Cycle(a, b) if b > a => cx.view.cycle = Some((at(a).round() as Tick, at(b).round() as Tick)),
            Ask::CycleOn(on) => cx.view.cycle_on = on && cx.view.cycle.is_some(),
            _ => {}
        }
    }
    select(cx);
    // プラグインの画面のボタンに、すぐ応えられるように
    if r.units().iter().any(|u| u.info().ara && u.is_open()) {
        ctx.request_repaint_after(Duration::from_millis(50));
    } else if r.studying().is_some() {
        ctx.request_repaint_after(Duration::from_millis(200));
    }
}

/// プラグインの画面で変わった編集を、曲に入れる
pub fn write_back(cx: &mut Cx, list: Vec<AraNews>) {
    for n in list {
        let song = cx.doc.song().clone();
        // 書き戻す前に消えたものは、入れない
        let clips: Vec<AraChange> = n.clips.iter().filter(|(id, _)| song.clip(id).is_some_and(|c| c.as_audio().is_some())).map(|(id, e)| AraChange { clip: id.clone(), edit: Some(e.clone()) }).collect();
        let data: Vec<_> = n.data.iter().filter(|d| d.source.is_empty() || song.media(ara_media(&d.source)).is_some()).cloned().collect();
        if clips.is_empty() && data.is_empty() {
            continue;
        }
        let ids: Vec<String> = clips.iter().map(|c| c.clip.clone()).collect();
        let again = cx.view.ara.last.as_ref().is_some_and(|l| l.0 == ids && l.1.elapsed() < SAME && l.2 == cx.doc.editor.revision());
        let op = vec![Op::SetAra { clips, data }];
        if n.quiet {
            // 調べ終わっただけ: 取り消しの段にも、「保存していない」にもしない
            cx.doc.quiet(op);
            continue;
        }
        if again { cx.doc.amend(op) } else { cx.doc.apply_all(op) };
        cx.view.ara.last = Some((ids, Instant::now(), cx.doc.editor.revision()));
    }
}

/// クリップの中身を、プラグインでの編集の前に戻すコマンド（編集のあるものだけ）
fn cleared(song: &Song, clips: &[String]) -> Vec<Op> {
    let clips: Vec<AraChange> = clips.iter().filter(|id| song.clip(id).and_then(|c| c.as_audio()).is_some_and(|a| a.ara.is_some())).map(|id| AraChange { clip: id.clone(), edit: None }).collect();
    if clips.is_empty() { vec![] } else { vec![Op::SetAra { clips, data: vec![] }] }
}

/// クリップのメニューの項目。押したら true
pub fn clip_menu(ui: &mut egui::Ui, cx: &mut Cx, song: &Song, c: &Clip) -> bool {
    let Some((t, _, p)) = of(song, &c.id) else { return false };
    let mut done = false;
    if ui.button(tf!("「{}」で編集", registry::name_of(p))).on_hover_text(tr!("プラグインの画面に、このクリップを出します (ダブルクリックでも)")).clicked() {
        open_clip(cx, song, &c.id);
        done = true;
    }
    if ui.button(tr!("プラグインの音符を、楽器のトラックに写す")).on_hover_text(tr!("プラグインが見つけた音 (編集したあとの高さと長さ) で、音符のトラックを作ります")).clicked() {
        take_notes(cx, t, c);
        done = true;
    }
    let ids: Vec<String> = cx.doc.clips.iter().cloned().collect();
    let ops = cleared(song, &ids);
    if ui.add_enabled(!ops.is_empty(), egui::Button::new(tr!("プラグインでの編集を消す"))).clicked() {
        cx.doc.apply_all(ops);
        done = true;
    }
    done
}

/// プラグインの見つけた音を、音符のトラックにする
fn take_notes(cx: &mut Cx, t: &Track, c: &Clip) {
    let Some(v) = cx.player.bank().rack().and_then(|r| r.notes(&c.id)) else {
        cx.say(tr!("プラグインが、まだ音符を調べていません。少し待ってから、もう一度試してください"));
        return;
    };
    let map = cx.doc.map();
    let end = c.end(&map);
    let at = |s: f64| (map.tick(s).round() as Tick).clamp(c.at, end);
    let list: Vec<Note> = v
        .iter()
        .filter_map(|n| {
            let (key, cents) = n.pitch?;
            let (a, b) = (at(n.at), at(n.at + n.len));
            (b > a).then(|| Note { cents, ..Note::new(a - c.at, b - a, key, (1.0 + n.volume * 126.0).round() as u8) })
        })
        .collect();
    if list.is_empty() {
        cx.say(tr!("高さのある音が、見つかりませんでした"));
        return;
    }
    let source = lemonteavideo_song::Source::Synth { preset: "soft_lead".into(), values: Default::default() };
    let name = cx.doc.fresh_name(&tf!("{} の音符", track_name(t)));
    if cx.doc.add_track(Track { name, source, clips: vec![Arc::new(Clip::notes(c.at, end - c.at, list))], ..Default::default() }).is_some() {
        cx.say(tr!("歌を、音符のトラックにしました"));
    }
}

/// クリップが、プラグインを通らずに、そのまま鳴る理由（通るなら None）
fn why_not(cx: &Cx, p: &PluginEffect, a: &AudioClip) -> Option<&'static str> {
    if ara::fits(a, stretches(cx, p)) {
        return None;
    }
    Some(if ara::fits(a, true) { tr!("このプラグインは、長さの変わるクリップに対応していないので、そのまま鳴らしています") } else { tr!("音程・逆再生・1 音ずつの編集・「テープ」の速さのあるクリップは、プラグインに渡せないので、そのまま鳴らしています") })
}

/// 右の欄の、クリップの所
pub fn clip_row(ui: &mut egui::Ui, cx: &mut Cx, song: &Arc<Song>, c: &Clip, a: &AudioClip) {
    let Some((_, _, p)) = of(song, &c.id) else { return };
    ui.add_space(4.0);
    if let Some(why) = why_not(cx, p, a) {
        ui.add(egui::Label::new(RichText::new(why).small().color(Pal::of(ui).warn())).wrap());
        return;
    }
    ui.horizontal_wrapped(|ui| {
        if ui.button(tf!("「{}」で編集", registry::name_of(p))).clicked() {
            open_clip(cx, song, &c.id);
        }
        if a.ara.is_some() && ui.button(tr!("プラグインでの編集を消す")).clicked() {
            cx.doc.apply_all(cleared(song, std::slice::from_ref(&c.id)));
        }
    });
}

/// 下の画面（音単位の編集）の、いちばん上に出す知らせ
pub fn banner(ui: &mut egui::Ui, cx: &mut Cx, song: &Arc<Song>, c: &Clip, a: &AudioClip) {
    let Some((_, _, p)) = of(song, &c.id) else { return };
    let through = why_not(cx, p, a).is_none();
    ui.horizontal(|ui| {
        ui.add_space(6.0);
        let name = registry::name_of(p);
        if ui.button(tf!("「{}」で編集", name)).clicked() {
            open_clip(cx, song, &c.id);
        }
        let t = if through { tf!("このクリップは「{name}」が鳴らしています。ここで音を直すと、プラグインの代わりに、ここの編集で鳴らします") } else { tf!("このクリップは、ここの編集で鳴らしています (「{name}」は通りません)") };
        ui.add(egui::Label::new(RichText::new(t).small().weak()).truncate()).on_hover_text(tr!("ここでの編集をすべて元に戻すと、プラグインが鳴らすように戻ります"));
    });
}

/// クリップをまるごと渡すかの切り替え（右の欄の、エフェクトの所）
pub fn switch(ui: &mut egui::Ui, cx: &mut Cx, song: &Arc<Song>, k: &Key, p: &PluginEffect) {
    let Some(t) = song.track(&k.track).filter(|t| t.kind == TrackKind::Audio) else { return };
    let Some(i) = t.channel.inserts.iter().find(|i| Some(i.id) == k.insert) else { return };
    if !i.ara && !registry::find(&p.id).is_some_and(|x| x.ara) {
        return;
    }
    let mut on = i.ara;
    // ARA2 専用のものは、オフにはできない
    let fixed = on && registry::find(&p.id).is_some_and(|x| x.ara_only());
    // 先頭の ARA2 専用のものは、ふつうのエフェクトにはできないので、入れ替えられない
    let first = t.channel.inserts.iter().filter(|x| x.ara && x.id != i.id).find_map(|x| if let Fx::Plugin(p) = &x.fx { registry::find(&p.id).filter(|x| x.ara_only()) } else { None });
    let why = first.as_ref().map_or_else(|| lemonteavideo_plugin::live::only_ara().to_string(), |x| tf!("先頭の「{}」は ARA2 専用なので、入れ替えられません。先に、それを消してください", x.name));
    let r = ui.add_enabled(!fixed && first.is_none(), egui::Checkbox::new(&mut on, tr!("クリップをまるごと編集する (ARA2)"))).on_disabled_hover_text(why).on_hover_text(tr!("クリップの音声を先に全部渡して、クリップごとに編集できるようにします。トラックに 1 つだけ使えて、いつもエフェクトの先頭になります。オフにすると、流れてきた音に掛ける、ふつうのエフェクトとして使います"));
    if r.changed() {
        let inserts = t.channel.inserts.iter().map(|x| Insert { ara: if x.id == i.id { on } else { x.ara && !on }, ..x.clone() }).collect();
        cx.doc.apply(Op::SetInserts { track: t.id.clone(), inserts });
    }
    if !on {
        return;
    }
    if let Some((name, v)) = cx.player.bank().rack().and_then(|r| r.studying()) {
        ui.add(egui::ProgressBar::new(v).desired_width(220.0).text(RichText::new(tf!("「{name}」を調べています")).small()));
    }
    let rest = t.clips.iter().filter_map(|c| c.as_audio()).filter(|a| why_not(cx, p, a).is_some()).count();
    if rest > 0 {
        ui.add(egui::Label::new(RichText::new(tf!("そのまま鳴らしているクリップ: {rest} 個 (音程・逆再生・1 音ずつの編集・「テープ」の速さのあるものなど)")).small().weak()).wrap());
    }
}

/// トラックの画面の、クリップの名前の前に付ける印（* は、プラグインでの編集があるもの）
pub fn tag(cx: &Cx, song: &Song, t: &Track, c: &Clip) -> &'static str {
    match (ara::insert_of(t), c.as_audio()) {
        (Some((i, p)), Some(a)) if i.on && why_not(cx, p, a).is_none() && song.media(&a.media).is_some() => {
            if a.ara.is_some() { "ARA2* " } else { "ARA2 " }
        }
        _ => "",
    }
}
