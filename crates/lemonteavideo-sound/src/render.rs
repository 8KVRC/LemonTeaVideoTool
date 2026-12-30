//! 曲を、聞かずにできるだけ速く音にする（書き出し・動画編集への受け渡し）。

use crate::Result;
use crate::bank::Bank;
use crate::engine::{BLOCK, Engine, What};
use crate::{ara, plug};
use lemonteavideo_song::model::Processing;
use lemonteavideo_song::{Song, Tick};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// 取り出す音
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Target {
    Master,
    /// トラック・バスの ID
    Track(String),
}

/// 音にする範囲（サンプル）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    pub from: u64,
    pub len: u64,
}

impl Span {
    /// 曲の範囲から。`None` なら、曲の頭から終わりと余韻まで
    pub fn of(song: &Song, range: Option<(Tick, Tick)>) -> Span {
        let map = song.map();
        let rate = song.settings.sample_rate as f64;
        let at = |t: Tick| (map.secs(t as f64) * rate).round().max(0.0) as u64;
        match range {
            Some((a, b)) => Span { from: at(a), len: at(b).saturating_sub(at(a)) },
            None => Span { from: 0, len: at(song.end(&map)) + (song.settings.tail.max(0.0) * rate).round() as u64 },
        }
    }
}

/// 1 回に作る長さ。センドの量と音源のつまみのオートメーションは、1 回ごとに 1 つの値なので、あれば短く区切る
fn step(song: &Song) -> usize {
    let fine = |l: &lemonteavideo_song::model::Lane| l.on && (l.param.starts_with("send:") || l.param.starts_with("source:"));
    if song.tracks.iter().flat_map(|t| &t.lanes).any(fine) { 512 } else { BLOCK }
}

/// `targets` の音を、同じ長さで作る。どれも遅れを取り除いてあり、`sink` には、番号と、続きの音（左, 右）が届く
pub fn render(song: &Arc<Song>, bank: &Bank, span: Span, targets: &[Target], stop: &AtomicBool, progress: &mut dyn FnMut(f64), sink: &mut dyn FnMut(usize, [&[f64]; 2]) -> Result<()>) -> Result<()> {
    let (rate, processing) = (song.settings.sample_rate, song.settings.audio_processing);
    // 曲の設定を変えた直後などで、置き場が前の設定のままなら、曲に合うものを作る（違うまま鳴らすと、速さと高さが変わる）
    let own = ((bank.rate(), bank.processing()) != (rate, processing)).then(|| bank.like(rate, processing));
    let bank = own.as_ref().unwrap_or(bank);
    // 外部のプラグインは、聞いているものとは別の実体で（同じ設定から作る。聞きながらでも書き出せる）
    let list = plug::heard(song);
    let rack = (!list.is_empty()).then(|| plug::Rack::new(rate, BLOCK, processing == Processing::Float64, true, || {}));
    if let Some(r) = &rack {
        // ARA2 のプラグインには、素材を全部読み終わってから渡す。長さを変えたクリップを渡せるかは、プラグインができてから分かる
        bank.wait_whole(song, stop)?;
        let scores = |r: &plug::Rack| ara::scores(song, bank, &|id| r.stretches(id).unwrap_or(false));
        r.want_with(&list, scores(r));
        r.wait(stop);
        r.want_with(&list, scores(r));
        r.wait(stop);
        r.calm(stop);
        if stop.load(Ordering::Relaxed) {
            return Err(tr!("中止しました").into());
        }
        if let Some((k, _, why)) = r.failed().into_iter().next() {
            let name = list.iter().find(|l| l.0 == k).map_or("", |l| &l.1.name);
            return Err(tf!("プラグイン「{name}」が使えないので、曲の音にできません ({why})"));
        }
        // 編集の抜けた音を、黙って作らない
        if let Some(e) = r.errors().into_iter().next() {
            return Err(e);
        }
        for (id, s) in scores(r) {
            for c in s.clips.iter().filter(|c| c.lane.is_some() && c.edit.is_some() && list.iter().any(|l| l.0 == c.track)) {
                if r.ara(&c.track, &id).is_none_or(|a| !a.1.contains_key(&c.id)) {
                    let name = list.iter().find(|l| l.0 == c.track).map_or("", |l| &l.1.name);
                    return Err(tf!("クリップ「{}」をプラグイン「{name}」に渡せないので、編集した音にできません", c.name));
                }
            }
        }
    }
    let mut e = Engine::new(rate as f64, processing);
    // 渡す間に、画面の側の片付けで外されることがあるので、そろったのを確かめる
    for _ in 0..8 {
        let bad = bank.wait(song, stop)?;
        if let Some((p, e)) = bad.first() {
            return Err(tf!("読めないファイルがあります: {} ({e})", p.display()));
        }
        e.set_song(song, &bank.view_with(song, rack.as_ref()));
        if bank.complete(song) {
            break;
        }
    }
    let fars = bank.fars(song);
    let lost = || match fars.iter().find(|f| f.1.stale()) {
        Some((p, _)) => Err(tf!("途中で、ファイルが書き換えられたか、読めなくなりました: {}", p.display())),
        None => Ok(()),
    };
    e.reset();
    e.play(true);
    let lags = e.lags();
    let lag: Vec<u64> = targets
        .iter()
        .map(|t| match t {
            Target::Master => e.latency() as u64,
            Target::Track(id) => lags.iter().find(|l| l.track == *id).map_or(0, |l| l.total as u64),
        })
        .collect();
    let end = span.from + span.len;
    let total = end + lag.iter().max().copied().unwrap_or(0);
    let mut buf = [vec![0f64; BLOCK], vec![0f64; BLOCK]];
    let mut pos = 0u64;
    let step = step(song) as u64;
    while pos < total {
        if stop.load(Ordering::Relaxed) {
            return Err(tr!("中止しました").into());
        }
        let n = (total - pos).min(step);
        e.block(n as usize);
        for (i, t) in targets.iter().enumerate() {
            // このブロックのうち、範囲に入る所
            let (a, b) = ((span.from + lag[i]).max(pos), (end + lag[i]).min(pos + n));
            if a >= b {
                continue;
            }
            let [l, r] = &mut buf;
            let what = match t {
                Target::Master => What::Master,
                Target::Track(id) => What::Track(id),
            };
            if !e.read(what, [&mut l[..n as usize], &mut r[..n as usize]]) {
                return Err(tr!("書き出すトラックが見つかりません").into());
            }
            let (a, b) = ((a - pos) as usize, (b - pos) as usize);
            sink(i, [&l[a..b], &r[a..b]])?;
        }
        pos += n;
        lost()?;
        progress(pos as f64 / total as f64);
    }
    Ok(())
}

/// 全部をメモリーに作る（短いもの・試験）
pub fn collect(song: &Arc<Song>, bank: &Bank, span: Span, targets: &[Target], stop: &AtomicBool) -> Result<Vec<[Vec<f64>; 2]>> {
    let mut out = vec![[Vec::new(), Vec::new()]; targets.len()];
    render(song, bank, span, targets, stop, &mut |_| {}, &mut |i, [l, r]| {
        out[i][0].extend_from_slice(l);
        out[i][1].extend_from_slice(r);
        Ok(())
    })?;
    Ok(out)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use lemonteavideo_song::model::{Fx, Insert, Processing, Source, Track};
    use lemonteavideo_song::{Clip, Editor, Note, Op, TICKS};

    /// 内蔵の音源だけの、短い曲（2 トラック。片方には、遅れのあるリミッター）
    pub(crate) fn small() -> Editor {
        let part = |preset: &str, keys: &[u8], step: Tick| Track {
            name: preset.into(),
            source: Source::Synth { preset: preset.into(), values: Default::default() },
            clips: vec![Arc::new(Clip::notes(0, TICKS * 4, keys.iter().enumerate().map(|(i, k)| Note::new(i as Tick * step, step, *k, 100)).collect()))],
            ..Default::default()
        };
        let mut e = Editor::new(Song::default());
        e.apply(Op::AddTrack { track: part("saw_lead", &[60, 64, 67, 72], TICKS), index: None }).unwrap();
        let id = e.apply(Op::AddTrack { track: part("drums", &[36, 42, 38, 42, 36, 42, 38, 42], TICKS / 2), index: None }).unwrap().created[0].clone();
        e.apply(Op::SetInserts { track: id, inserts: vec![Insert { id: 0, on: true, ara: false, fx: Fx::Builtin { kind: "limiter".into(), values: [("ceiling".to_string(), -6.0)].into() } }] }).unwrap();
        e
    }

    #[test]
    fn stems_add_up_to_the_master() {
        let mut e = small();
        for p in Processing::ALL {
            let mut s = (**e.song()).clone();
            s.settings.audio_processing = p;
            e = Editor::new(s);
            let song = e.song();
            let bank = Bank::new(48000, p, None);
            let stop = AtomicBool::new(false);
            let all = Span::of(song, None);
            assert_eq!(all, Span { from: 0, len: 96000 + 96000 });
            let targets = [Target::Master, Target::Track(song.tracks[0].id.clone()), Target::Track(song.tracks[1].id.clone())];
            let v = collect(song, &bank, all, &targets, &stop).unwrap();
            assert!(v.iter().flatten().all(|c| c.len() == 192000));
            let far = (0..192000).fold(0f64, |m, i| m.max((v[0][0][i] - v[1][0][i] - v[2][0][i]).abs()));
            assert!(far < if p == Processing::Float32 { 2e-7 } else { 1e-15 }, "{p:?} {far:e}");
            // リミッターの遅れは取り除かれている: 打つ音は、頭から
            let first = v[2][0].iter().position(|x| x.abs() > 0.01).unwrap();
            assert!(first < 60, "{first}");
            assert!(v[2].iter().flatten().all(|x| x.abs() <= 10f64.powf(-6.0 / 20.0) + 1e-6));
            // 範囲だけを作っても、全体から切り出したものと同じ
            let part = collect(song, &bank, Span::of(song, Some((TICKS, TICKS * 3))), &targets[..1], &stop).unwrap();
            assert!(part[0][0][..] == v[0][0][24000..72000]);
        }
    }
}
