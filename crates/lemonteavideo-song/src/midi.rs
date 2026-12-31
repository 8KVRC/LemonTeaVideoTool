//! MIDI ファイル（SMF）の読み書き。
//!
//! - 読む: 形式 0（1 本にまとまったもの。チャンネルごとのトラックに分ける）・1・2。テンポ・拍子・調・マーカー・歌詞（`.kar` の書き方も）
//! - 書く: 形式 1。くり返しは広げる。ドラムはチャンネル 10
//! - ピッチベンドの幅（RPN 0）は、読むときに値に掛ける（曲のデータでは、いつも 1 = 2 半音）。書くときは、大きく曲げるトラックだけ幅を付ける

use crate::model::*;
use crate::theory::{Scale, Tonality};
use crate::time::{Meter, TICKS, Tempo, Tick, TimeMap};
use crate::Result;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

/// 読んだもの
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Imported {
    pub name: String,
    pub tempo: Vec<Tempo>,
    pub meter: Vec<Meter>,
    pub keys: Vec<KeyAt>,
    pub markers: Vec<Marker>,
    pub tracks: Vec<Track>,
}

/// 書くときの細かさ（4 分音符あたり）
const PPQ: i64 = 960;
/// 歌詞の時刻と、歌う音の出だしのずれを許す幅
const NEAR: Tick = TICKS / 8;

struct Bytes<'a> {
    d: &'a [u8],
    i: usize,
}

impl<'a> Bytes<'a> {
    fn u8(&mut self) -> Option<u8> {
        let v = *self.d.get(self.i)?;
        self.i += 1;
        Some(v)
    }
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let v = self.d.get(self.i..self.i.checked_add(n)?)?;
        self.i += n;
        Some(v)
    }
    fn be(&mut self, n: usize) -> Option<u32> {
        Some(self.take(n)?.iter().fold(0, |a, b| a << 8 | *b as u32))
    }
    /// 可変長の数
    fn var(&mut self) -> Option<u32> {
        let mut v = 0u32;
        for _ in 0..4 {
            let b = self.u8()?;
            v = v << 7 | (b & 0x7f) as u32;
            if b & 0x80 == 0 {
                return Some(v);
            }
        }
        Some(v)
    }
}

/// 文字（UTF-8。違えば Shift_JIS）
pub fn text(b: &[u8]) -> String {
    let b = b.split(|c| *c == 0).next().unwrap_or(b);
    match std::str::from_utf8(b) {
        Ok(s) => s.to_string(),
        Err(_) => sjis(b).unwrap_or_else(|| b.iter().map(|c| *c as char).collect()),
    }
}

#[cfg(windows)]
fn sjis(b: &[u8]) -> Option<String> {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn MultiByteToWideChar(cp: u32, flags: u32, s: *const u8, n: i32, w: *mut u16, wn: i32) -> i32;
    }
    const STRICT: u32 = 8;
    // SAFETY: 長さを渡して、はじめに要る大きさを聞き、その大きさの場所に書いてもらう
    unsafe {
        let n = MultiByteToWideChar(932, STRICT, b.as_ptr(), b.len() as i32, std::ptr::null_mut(), 0);
        if n <= 0 {
            return None;
        }
        let mut w = vec![0u16; n as usize];
        MultiByteToWideChar(932, STRICT, b.as_ptr(), b.len() as i32, w.as_mut_ptr(), n);
        Some(String::from_utf16_lossy(&w))
    }
}

/// C の標準ライブラリーの iconv で
#[cfg(unix)]
#[allow(deprecated)] // libc クレートは 1.0 で iconv の定義をやめる予定（関数そのものは、OS にずっとある）
fn sjis(b: &[u8]) -> Option<String> {
    // SAFETY: 名前は 0 で終わる。渡す長さは、それぞれの場所の大きさ。開いたものは閉じる
    unsafe {
        let cd = libc::iconv_open(c"UTF-8".as_ptr(), c"CP932".as_ptr());
        if cd as isize == -1 {
            return None;
        }
        // 1 バイトの字（半角カナ）は UTF-8 で 3 バイトになる
        let mut out = vec![0u8; b.len() * 3 + 4];
        let (mut from, mut left) = (b.as_ptr() as *mut libc::c_char, b.len());
        let (mut to, mut room) = (out.as_mut_ptr() as *mut libc::c_char, out.len());
        let r = libc::iconv(cd, &mut from, &mut left, &mut to, &mut room);
        libc::iconv_close(cd);
        if r == usize::MAX || left > 0 {
            return None;
        }
        out.truncate(out.len() - room);
        String::from_utf8(out).ok()
    }
}

#[derive(Default)]
struct Raw {
    name: String,
    /// チャンネルごとの音符
    notes: BTreeMap<u8, Vec<Note>>,
    controls: BTreeMap<(u8, String), Vec<Point>>,
    program: HashMap<u8, (u16, u8)>,
    lyrics: Vec<(Tick, String)>,
    /// 文字のイベント（`.kar` では、歌詞をここに書く）
    texts: Vec<(Tick, String)>,
}

pub fn read(data: &[u8]) -> Result<Imported> {
    let bad = || tr!("MIDI ファイルではありません").to_string();
    let mut b = Bytes { d: data, i: 0 };
    // RIFF に入ったもの (.rmi)
    if data.starts_with(b"RIFF") {
        b.i = data.windows(4).position(|w| w == b"MThd").ok_or_else(bad)?;
    }
    if b.take(4) != Some(b"MThd") {
        return Err(bad());
    }
    let len = b.be(4).ok_or_else(bad)? as usize;
    let format = b.be(2).ok_or_else(bad)?;
    let count = b.be(2).ok_or_else(bad)?;
    let division = b.be(2).ok_or_else(bad)?;
    b.take(len.saturating_sub(6)).ok_or_else(bad)?;
    // 秒で数える形式（1 秒のコマ数 x コマの分け方）は、120 bpm の拍として読む
    let ppq = if division & 0x8000 != 0 { (256 - (division >> 8)) as f64 * (division & 0xff) as f64 / 2.0 } else { division.max(1) as f64 };
    let tick = |t: u64| ((t as f64 * TICKS as f64 / ppq).round() as Tick).clamp(0, crate::limits::LAST);
    let mut out = Imported::default();
    let mut meters: Vec<(Tick, u8, u8)> = Vec::new();
    let mut raws = Vec::new();
    for k in 0..count {
        let Some(head) = b.take(4) else { break };
        let n = b.be(4).unwrap_or(0) as usize;
        let d = b.take(n.min(data.len() - b.i)).unwrap_or(&[]);
        if head != b"MTrk" {
            continue;
        }
        let r = track(d, &tick, &mut out, &mut meters);
        if k == 0 && !r.name.is_empty() {
            out.name = r.name.clone();
        }
        raws.push(r);
    }
    // 拍子は小節の番号に直す
    meters.sort_by_key(|m| m.0);
    for (at, num, den) in meters {
        let bar = TimeMap::new(&[], &out.meter).bar_beat(at).0.max(0) as u32;
        out.meter.retain(|m| m.bar != bar);
        out.meter.push(Meter { bar, num, den });
    }
    out.tempo.sort_by_key(|t| t.at);
    out.tempo.dedup_by(|b, a| if a.at == b.at { *a = *b; true } else { false });
    out.keys.sort_by_key(|k| k.at);
    out.markers.sort_by_key(|m| m.at);
    let map = TimeMap::new(&out.tempo, &out.meter);
    let many = format == 0 || raws.len() == 1;
    sing(&mut raws);
    for r in raws {
        let chans: Vec<u8> = r.notes.keys().copied().collect();
        for ch in chans {
            out.tracks.push(build(&r, ch, many, &map));
        }
    }
    Ok(out)
}

/// 歌詞を、歌うパート（出だしがいちばん合うチャンネル）の音符に付ける
fn sing(raws: &mut [Raw]) {
    // `.kar`: 文字のイベントに、1 音ずつ書く。「@」で始まるものは曲の説明、頭の「\」「/」は改行
    if raws.iter().all(|r| r.lyrics.is_empty()) && raws.iter().flat_map(|r| &r.texts).any(|t| t.1.starts_with('@')) {
        for r in raws.iter_mut() {
            r.lyrics = r.texts.iter().filter(|t| !t.1.starts_with('@')).map(|(t, s)| (*t, s.trim_start_matches(['\\', '/']).to_string())).collect();
        }
    }
    for i in 0..raws.len() {
        let words: Vec<(Tick, String)> = std::mem::take(&mut raws[i].lyrics).into_iter().map(|(t, s)| (t, s.trim().to_string())).filter(|w| !w.1.is_empty()).collect();
        if words.is_empty() {
            continue;
        }
        // 歌詞と同じ所に音符があれば、その中から。なければ、曲の全部から
        let from: Vec<usize> = if raws[i].notes.is_empty() { (0..raws.len()).collect() } else { vec![i] };
        let mut best: Option<((usize, bool, std::cmp::Reverse<usize>), usize, u8)> = None;
        for &k in &from {
            for (ch, v) in &raws[k].notes {
                let mut on: Vec<Tick> = v.iter().map(|n| n.at).collect();
                on.sort_unstable();
                on.dedup();
                let hit = words.iter().filter(|w| near(&on, w.0).is_some()).count();
                let rank = (hit, *ch != 9, std::cmp::Reverse(on.len()));
                if hit > 0 && best.as_ref().is_none_or(|b| rank > b.0) {
                    best = Some((rank, k, *ch));
                }
            }
        }
        let Some(notes) = best.and_then(|(_, k, ch)| raws[k].notes.get_mut(&ch)) else { continue };
        let mut on: Vec<Tick> = notes.iter().map(|n| n.at).collect();
        on.sort_unstable();
        on.dedup();
        for (t, w) in words {
            // 同じ時刻の、いちばん高い音に。同じ音に 2 つ届いたら、つなげる
            let Some(at) = near(&on, t) else { continue };
            if let Some(n) = notes.iter_mut().filter(|n| n.at == at).max_by_key(|n| n.key) {
                n.lyric = Some(n.lyric.as_deref().map_or(w.clone(), |l| format!("{l}{w}")).into());
            }
        }
    }
}

/// 並び（時刻の順）の中の、`t` にいちばん近い時刻
fn near(on: &[Tick], t: Tick) -> Option<Tick> {
    let i = on.partition_point(|x| *x < t);
    [i.checked_sub(1).and_then(|i| on.get(i)), on.get(i)].into_iter().flatten().copied().min_by_key(|x| (x - t).abs()).filter(|x| (x - t).abs() <= NEAR)
}

fn track(d: &[u8], tick: &dyn Fn(u64) -> Tick, out: &mut Imported, meters: &mut Vec<(Tick, u8, u8)>) -> Raw {
    let mut b = Bytes { d, i: 0 };
    let mut r = Raw::default();
    let mut at = 0u64;
    let mut run = 0u8;
    // ピッチベンドの幅（半音）と、CC 6・38 で変える値の番号（RPN。0 ならピッチベンドの幅）
    let mut width = [2f64; 16];
    let mut rpn = [(127u8, 127u8); 16];
    // 鳴っている音（チャンネル, 高さ）→ 始まりと強さ（同じ高さが重なれば、先に鳴ったものから止める）
    let mut on: HashMap<(u8, u8), std::collections::VecDeque<(Tick, u8)>> = HashMap::new();
    let close = |r: &mut Raw, on: &mut HashMap<(u8, u8), std::collections::VecDeque<(Tick, u8)>>, k: (u8, u8), t: Tick| {
        if let Some((s, v)) = on.get_mut(&k).and_then(|q| q.pop_front()) {
            r.notes.entry(k.0).or_default().push(Note::new(s, (t - s).max(1), k.1, v));
        }
    };
    loop {
        let Some(dt) = b.var() else { break };
        at += dt as u64;
        let t = tick(at);
        let Some(mut s) = b.u8() else { break };
        if s < 0x80 {
            // 前と同じ種類（ランニングステータス）
            b.i -= 1;
            s = run;
            if s < 0x80 {
                break;
            }
        } else if s < 0xf0 {
            run = s;
        }
        let ch = s & 15;
        match s >> 4 {
            8 | 9 => {
                let (Some(k), Some(v)) = (b.u8(), b.u8()) else { break };
                let k = k & 127;
                if s >> 4 == 9 && v > 0 {
                    on.entry((ch, k)).or_default().push_back((t, v & 127));
                } else {
                    close(&mut r, &mut on, (ch, k), t);
                }
            }
            10 => drop(b.take(2)),
            11 => {
                let (Some(c), Some(v)) = (b.u8(), b.u8()) else { break };
                match c {
                    0 => r.program.entry(ch).or_default().0 = v as u16,
                    101 => rpn[ch as usize].0 = v,
                    100 => rpn[ch as usize].1 = v,
                    98 | 99 => rpn[ch as usize] = (127, 127),
                    6 if rpn[ch as usize] == (0, 0) => width[ch as usize] = v.min(48) as f64,
                    38 if rpn[ch as usize] == (0, 0) => width[ch as usize] = width[ch as usize].floor() + v.min(99) as f64 / 100.0,
                    // 番号を選んでから値を送る組は、順番が要るので、値の動きとしては持てない
                    6 | 38 | 96 | 97 | 32 | 120..=127 => {}
                    _ => push_step(r.controls.entry((ch, format!("cc{c}"))).or_default(), t, v as f64),
                }
            }
            12 => {
                let Some(p) = b.u8() else { break };
                r.program.entry(ch).or_default().1 = p & 127;
            }
            13 => {
                let Some(v) = b.u8() else { break };
                push_step(r.controls.entry((ch, "pressure".into())).or_default(), t, v as f64);
            }
            14 => {
                let (Some(l), Some(h)) = (b.u8(), b.u8()) else { break };
                let v = ((h as i32) << 7 | l as i32) - 8192;
                push_step(r.controls.entry((ch, "bend".into())).or_default(), t, v as f64 / 8192.0 * width[ch as usize] / 2.0);
            }
            _ if s == 0xff => {
                let (Some(kind), Some(n)) = (b.u8(), b.var()) else { break };
                let Some(m) = b.take(n as usize) else { break };
                match (kind, m.len()) {
                    (0x03, _) if r.name.is_empty() => r.name = text(m).trim().to_string(),
                    (0x05, _) => r.lyrics.push((t, text(m))),
                    (0x01, _) => r.texts.push((t, text(m))),
                    (0x06, _) => out.markers.push(Marker { at: t, name: text(m).trim().to_string() }),
                    (0x51, 3) => {
                        let us = (m[0] as u32) << 16 | (m[1] as u32) << 8 | m[2] as u32;
                        out.tempo.push(Tempo { at: t, bpm: (60e6 / us.max(1) as f64).clamp(crate::time::MIN_BPM, crate::time::MAX_BPM), ramp: false });
                    }
                    (0x58, 4) if m[0] > 0 && m[1] <= 6 => meters.push((t, m[0], 1 << m[1])),
                    (0x59, 2) => {
                        let sf = m[0] as i8 as i32;
                        let minor = m[1] == 1;
                        let tonic = (sf * 7 + if minor { 9 } else { 0 }).rem_euclid(12) as u8;
                        out.keys.push(KeyAt { at: t, key: Tonality::new(tonic, if minor { Scale::Minor } else { Scale::Major }) });
                    }
                    (0x2f, _) => break,
                    _ => {}
                }
            }
            _ => {
                // システムエクスクルーシブ
                let Some(n) = b.var() else { break };
                if b.take(n as usize).is_none() {
                    break;
                }
            }
        }
    }
    // 止まらなかった音は、最後まで
    let end = tick(at);
    let open: Vec<((u8, u8), usize)> = on.iter().map(|(k, q)| (*k, q.len())).collect();
    for (k, n) in open {
        for _ in 0..n {
            close(&mut r, &mut on, k, end);
        }
    }
    r
}

fn push_step(v: &mut Vec<Point>, at: Tick, value: f64) {
    if v.last().is_some_and(|p| p.at == at) {
        v.pop();
    }
    v.push(Point { at, value, shape: Shape::Hold });
}

fn build(r: &Raw, ch: u8, many: bool, map: &TimeMap) -> Track {
    let mut notes = r.notes.get(&ch).cloned().unwrap_or_default();
    notes.sort_by_key(|n| (n.at, n.key));
    let start = notes.first().map_or(0, |n| map.bar_of(n.at).0);
    let end = notes.iter().map(Note::end).max().map_or(0, |e| map.bar_of(e - 1).1);
    let mut c = Clip::notes(start, end - start, notes.into_iter().map(|n| Note { at: n.at - start, ..n }).collect());
    if let Body::Notes(n) = &mut c.body {
        for ((_, name), p) in r.controls.iter().filter(|((c, _), _)| *c == ch) {
            n.controls.insert(name.clone(), Arc::new(p.iter().map(|p| Point { at: p.at - start, ..*p }).collect()));
        }
    }
    let drums = ch == 9;
    let (bank, program) = r.program.get(&ch).copied().unwrap_or_default();
    let name = match (r.name.is_empty() || many, drums) {
        (false, _) => r.name.clone(),
        (true, true) => tr!("ドラム").to_string(),
        (true, false) => crate::theory_names::gm(program).to_string(),
    };
    c.name = name.clone();
    Track { name, source: Source::Gm { program, bank, drums }, clips: vec![Arc::new(c)], ..Default::default() }
}

/// 曲を MIDI ファイルにする。`only` があれば、そのトラックだけ
pub fn write(song: &Song, only: Option<&[String]>) -> Vec<u8> {
    let map = song.map();
    let t = |x: Tick| (x.max(0) * PPQ / TICKS) as u32;
    let mut tracks: Vec<Vec<u8>> = Vec::new();
    // 1 本目: テンポ・拍子・調・マーカー
    let mut head: Vec<(u32, u8, Vec<u8>)> = vec![(0, 0, meta(3, song.name.as_bytes()))];
    for (i, x) in song.tempo.iter().enumerate() {
        // 少しずつ変わるテンポは、16 分音符ごとに（それぞれの長さが、曲と同じになるテンポで）
        let end = song.tempo.get(i + 1).filter(|_| x.ramp).map_or(x.at + 1, |n| n.at);
        let mut at = x.at;
        while at < end {
            let next = (at + TICKS / 4).min(end);
            let us = if x.ramp { (map.secs(next as f64) - map.secs(at as f64)) * 1e6 * TICKS as f64 / (next - at) as f64 } else { 60e6 / map.bpm(at as f64) };
            head.push((t(at), 1, meta(0x51, &(us.round() as u32).to_be_bytes()[1..])));
            at = next;
        }
    }
    for m in &song.meter {
        head.push((t(map.bar_start(m.bar as i64)), 1, meta(0x58, &[m.num, m.den.trailing_zeros() as u8, 24, 8])));
    }
    for k in &song.keys {
        let minor = k.key.scale.is_minor();
        let major = if minor { (k.key.tonic + 3) % 12 } else { k.key.tonic };
        // 五度圏: シャープの数（-5〜6）
        let sf = (-5i32..=6).find(|s| (s * 7).rem_euclid(12) as u8 == major).unwrap_or(0) as i8;
        head.push((t(k.at), 1, meta(0x59, &[sf as u8, minor as u8])));
    }
    for m in &song.markers {
        head.push((t(m.at), 1, meta(6, m.name.as_bytes())));
    }
    tracks.push(chunk(head));
    let mut next = 0u8;
    for tr in song.tracks.iter().filter(|t| t.kind == TrackKind::Notes && only.is_none_or(|o| o.contains(&t.id))) {
        let ch = if tr.is_drums() {
            9
        } else {
            let c = next % 16;
            next = if c == 8 { 10 } else { (c + 1) % 16 };
            c
        };
        let mut v: Vec<(u32, u8, Vec<u8>)> = vec![(0, 0, meta(3, tr.name.as_bytes()))];
        if let Source::Gm { program, bank, .. } = &tr.source {
            if *bank > 0 {
                v.push((0, 1, vec![0xb0 | ch, 0, *bank as u8 & 127]));
            }
            v.push((0, 2, vec![0xc0 | ch, *program & 127]));
        }
        // 2 半音より大きく曲げるトラックは、ピッチベンドの幅（半音）を先に送る
        let most = tr.clips.iter().filter(|c| !c.mute).filter_map(|c| c.as_notes()?.controls.get("bend")).flat_map(|p| p.iter()).map(|p| p.value.abs()).fold(1.0, f64::max);
        let width = (most * 2.0).ceil().min(48.0);
        if width > 2.0 {
            v.extend([(101, 0), (100, 0), (6, width as u8), (38, 0), (101, 127), (100, 127)].map(|(c, x)| (0, 1, vec![0xb0 | ch, c, x])));
        }
        for c in tr.clips.iter().filter(|c| !c.mute) {
            let Some(n) = c.as_notes() else { continue };
            for (at, len, x) in n.played() {
                let (a, b) = (t(c.at + at), t(c.at + at + len).max(t(c.at + at) + 1));
                if let Some(l) = &x.lyric {
                    v.push((a, 3, meta(5, l.as_bytes())));
                }
                v.push((a, 5, vec![0x90 | ch, x.key, x.vel]));
                v.push((b, 4, vec![0x80 | ch, x.key, 64]));
            }
            for (name, p) in &n.controls {
                for q in steps(&n.moves(p), n.len) {
                    let at = t(c.at + q.0);
                    let e = match name.as_str() {
                        "bend" => {
                            let b = ((q.1 * 2.0 / width * 8192.0).round() + 8192.0).clamp(0.0, 16383.0) as u16;
                            vec![0xe0 | ch, (b & 127) as u8, (b >> 7) as u8]
                        }
                        "pressure" => vec![0xd0 | ch, q.1.round().clamp(0.0, 127.0) as u8],
                        s => match s.strip_prefix("cc").and_then(|n| n.parse::<u8>().ok()).filter(|n| *n < 120) {
                            Some(cc) => vec![0xb0 | ch, cc, q.1.round().clamp(0.0, 127.0) as u8],
                            None => continue,
                        },
                    };
                    v.push((at, 3, e));
                }
            }
        }
        tracks.push(chunk(v));
    }
    let mut out = b"MThd".to_vec();
    out.extend(6u32.to_be_bytes());
    out.extend(1u16.to_be_bytes());
    out.extend((tracks.len() as u16).to_be_bytes());
    out.extend((PPQ as u16).to_be_bytes());
    out.extend(tracks.concat());
    out
}

/// 値の動きを、段にする（間が線なら、細かい段に）
fn steps(p: &[Point], len: Tick) -> Vec<(Tick, f64)> {
    let mut v = Vec::new();
    for (i, a) in p.iter().enumerate().filter(|(_, a)| a.at < len) {
        v.push((a.at.max(0), a.value));
        let Some(b) = p.get(i + 1).filter(|b| a.shape != Shape::Hold && b.value != a.value) else { continue };
        let mut at = a.at + TICKS / 32;
        while at < b.at.min(len) {
            v.push((at, value_at(p, at as f64).unwrap_or(a.value)));
            at += TICKS / 32;
        }
    }
    v
}

fn var(mut v: u32, out: &mut Vec<u8>) {
    let mut b = [0u8; 5];
    let mut i = 4;
    b[4] = (v & 127) as u8;
    v >>= 7;
    while v > 0 {
        i -= 1;
        b[i] = (v & 127) as u8 | 128;
        v >>= 7;
    }
    out.extend(&b[i..]);
}

fn meta(kind: u8, d: &[u8]) -> Vec<u8> {
    let mut v = vec![0xff, kind];
    var(d.len() as u32, &mut v);
    v.extend(d);
    v
}

/// (時刻, 同じ時刻での順, 中身) を、1 本のトラックに
fn chunk(mut v: Vec<(u32, u8, Vec<u8>)>) -> Vec<u8> {
    v.sort_by_key(|e| (e.0, e.1));
    let mut d = Vec::new();
    let mut last = 0;
    for (t, _, e) in v {
        var(t - last, &mut d);
        last = t;
        d.extend(e);
    }
    d.extend([0, 0xff, 0x2f, 0]);
    let mut out = b"MTrk".to_vec();
    out.extend((d.len() as u32).to_be_bytes());
    out.extend(d);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn songs_go_through_midi_files() {
        let mut n = NotesClip { len: 8 * TICKS, cycle: Some(4 * TICKS), ..Default::default() };
        n.set(vec![Note { lyric: Some("さ".into()), ..Note::new(0, TICKS, 60, 100) }, Note::new(TICKS, TICKS / 2, 64, 80), Note::new(TICKS, TICKS / 2, 67, 70)]);
        n.controls.insert("cc64".into(), Arc::new(vec![Point { at: 0, value: 127.0, shape: Shape::Hold }]));
        n.controls.insert("bend".into(), Arc::new(vec![Point { at: 0, value: -1.0, shape: Shape::Hold }]));
        let clip = Clip { body: Body::Notes(n), ..Clip::notes(3 * TICKS, 1, vec![]) };
        let song = Song {
            name: "ためし".into(),
            tempo: vec![Tempo { at: 0, bpm: 125.0, ramp: false }, Tempo { at: 3 * TICKS, bpm: 80.0, ramp: false }],
            meter: vec![Meter { bar: 0, num: 3, den: 4 }],
            keys: vec![KeyAt { at: 0, key: Tonality::new(4, Scale::Minor) }],
            markers: vec![Marker { at: 6 * TICKS, name: "サビ".into() }],
            tracks: vec![
                Arc::new(Track { name: "歌".into(), source: Source::Gm { program: 52, bank: 0, drums: false }, clips: vec![Arc::new(clip.clone())], ..Default::default() }),
                Arc::new(Track { name: "太鼓".into(), source: Source::Gm { program: 0, bank: 0, drums: true }, clips: vec![Arc::new(clip)], ..Default::default() }),
            ],
            ..Default::default()
        };
        let m = read(&write(&song, None)).unwrap();
        assert_eq!((m.name.as_str(), &m.tempo, &m.meter, &m.keys, &m.markers), ("ためし", &song.tempo, &song.meter, &song.keys, &song.markers));
        assert_eq!(m.tracks.iter().map(|t| (t.name.as_str(), t.source.clone())).collect::<Vec<_>>(), [("歌", Source::Gm { program: 52, bank: 0, drums: false }), ("太鼓", Source::Gm { program: 0, bank: 0, drums: true })]);
        let c = &m.tracks[0].clips[0];
        let n = c.as_notes().unwrap();
        // 3 拍子の 2 小節目から。くり返しは広がる
        assert_eq!((c.at, n.len), (3 * TICKS, 6 * TICKS));
        assert_eq!(n.list.iter().map(|n| (n.at / 1920, n.len / 1920, n.key, n.vel)).collect::<Vec<_>>(), [(0, 2, 60, 100), (2, 1, 64, 80), (2, 1, 67, 70), (8, 2, 60, 100), (10, 1, 64, 80), (10, 1, 67, 70)]);
        assert_eq!((n.list[0].lyric.as_deref(), n.controls["cc64"][0].value, n.controls["bend"][0].value), (Some("さ"), 127.0, -1.0));
        assert!(read(b"nope").is_err());
        // 壊れていても落ちない
        let whole = write(&song, None);
        for n in 0..whole.len() {
            let _ = read(&whole[..n]);
        }
    }

    /// 形式 0（1 本に全部のチャンネル。ランニングステータスと、強さ 0 の「鳴らし終わり」）
    #[test]
    fn one_track_files_are_split_by_channel() {
        let ev: &[u8] = &[0, 0xc0, 40, 0, 0x90, 60, 100, 96, 60, 0, 0, 0x99, 36, 127, 48, 36, 0, 0, 0xff, 0x05, 3, 0x82, 0xb7, 0, 0, 0xff, 0x2f, 0];
        let mut d = b"MThd\0\0\0\x06\0\0\0\x01\0\x60MTrk\0\0\0".to_vec();
        d.push(ev.len() as u8);
        d.extend(ev);
        let m = read(&d).unwrap();
        assert_eq!(m.tracks.len(), 2);
        let n = |i: usize| { let c = m.tracks[i].clips[0].clone(); let n = c.as_notes().unwrap().list[0].clone(); (c.at + n.at, n.len, n.key) };
        assert_eq!((n(0), n(1)), ((0, TICKS, 60), (TICKS, TICKS / 2, 36)));
        assert!(matches!(m.tracks[0].source, Source::Gm { program: 40, .. }) && m.tracks[1].is_drums());
        #[cfg(windows)]
        assert_eq!(text(&[0x82, 0xb7]), "す");
    }

    fn file(tracks: &[&[u8]]) -> Vec<u8> {
        let mut d = b"MThd\0\0\0\x06\0\x01\0".to_vec();
        d.extend([tracks.len() as u8, 0, 96]);
        for t in tracks {
            d.extend(b"MTrk");
            d.extend((t.len() as u32 + 4).to_be_bytes());
            d.extend(*t);
            d.extend([0, 0xff, 0x2f, 0]);
        }
        d
    }

    /// 歌詞が別のトラックにあるファイル（ふつうの歌詞のイベントと、`.kar` の文字のイベント）
    #[test]
    fn lyrics_go_to_the_part_that_sings_them() {
        let bass: &[u8] = &[0, 0x91, 40, 90, 96, 40, 0, 0, 38, 90, 96, 38, 0];
        let song: &[u8] = &[0, 0x90, 64, 90, 48, 64, 0, 0, 65, 90, 48, 65, 0, 0, 67, 90, 48, 67, 0];
        let words = |kind: u8, v: &[(u8, &str)]| -> Vec<u8> { v.iter().flat_map(|(d, s)| [vec![*d, 0xff, kind, s.len() as u8], s.as_bytes().to_vec()].concat()).collect() };
        for w in [words(5, &[(0, "la"), (48, "lu"), (50, "li")]), words(1, &[(0, "@KMIDI KARAOKE FILE"), (0, "@Tsong"), (0, "\\la"), (48, "lu"), (50, "/li")])] {
            let m = read(&file(&[&w, bass, song])).unwrap();
            let l = |i: usize| m.tracks[i].clips[0].as_notes().unwrap().list.iter().filter_map(|n| n.lyric.as_deref().map(str::to_string)).collect::<Vec<_>>();
            assert_eq!((m.tracks.len(), l(0), l(1)), (2, vec![], vec!["la".to_string(), "lu".into(), "li".into()]));
        }
        // 「@」のない文字のイベントは、歌詞ではない
        let m = read(&file(&[&words(1, &[(0, "memo")]), song])).unwrap();
        assert!(m.tracks[0].clips[0].as_notes().unwrap().list.iter().all(|n| n.lyric.is_none()));
    }

    /// ピッチベンドの幅を読んで、書いて、同じ高さに戻る
    #[test]
    fn wide_bends_keep_their_pitch() {
        let d = file(&[&[0, 0xb0, 101, 0, 0, 100, 0, 0, 6, 12, 0, 101, 127, 0, 0xe0, 0, 96, 0, 0x90, 60, 90, 96, 60, 0]]);
        let m = read(&d).unwrap();
        let n = m.tracks[0].clips[0].as_notes().unwrap().clone();
        // 12 半音の幅の、上へ半分 = 6 半音
        assert_eq!((n.controls["bend"][0].value, n.controls.len()), (3.0, 1));
        let s = Song { tracks: m.tracks.into_iter().map(Arc::new).collect(), ..Default::default() };
        let back = read(&write(&s, None)).unwrap().tracks[0].clips[0].as_notes().unwrap().controls["bend"][0].value;
        assert!((back - 3.0).abs() < 0.001, "{back}");
    }

    /// 少しずつ変わるテンポでも、書き出したファイルの長さが曲と同じ。くり返しの値の動きも残る
    #[test]
    fn ramps_and_looped_controls_are_written_out() {
        let mut n = NotesClip { len: 8 * TICKS, cycle: Some(2 * TICKS), ..Default::default() };
        n.set(vec![Note::new(0, TICKS, 60, 100)]);
        let step = |at, value| Point { at, value, shape: Shape::Hold };
        n.controls.insert("cc64".into(), Arc::new(vec![step(0, 127.0), step(TICKS, 0.0)]));
        let s = Song {
            tempo: vec![Tempo { at: 0, bpm: 120.0, ramp: true }, Tempo { at: 4 * TICKS, bpm: 60.0, ramp: false }],
            tracks: vec![Arc::new(Track { clips: vec![Arc::new(Clip { body: Body::Notes(n), ..Clip::notes(0, 1, vec![]) })], ..Default::default() })],
            ..Default::default()
        };
        let m = read(&write(&s, None)).unwrap();
        let (a, b) = (s.map(), TimeMap::new(&m.tempo, &m.meter));
        for t in [TICKS, 2 * TICKS, 4 * TICKS, 8 * TICKS] {
            assert!((a.secs(t as f64) - b.secs(t as f64)).abs() < 1e-4, "{t}: {} {}", a.secs(t as f64), b.secs(t as f64));
        }
        assert_eq!(m.tracks[0].clips[0].as_notes().unwrap().controls["cc64"].iter().map(|p| (p.at / TICKS, p.value)).collect::<Vec<_>>(), (0..8).map(|i| (i, if i % 2 == 0 { 127.0 } else { 0.0 })).collect::<Vec<_>>());
    }
}
