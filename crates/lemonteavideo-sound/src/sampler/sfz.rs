//! SFZ（`.sfz`）: 文字で書いた、鍵盤と音声ファイルの対応。
//!
//! 見出し（`<global>`・`<master>`・`<group>`・`<region>`）ごとに「名前=値」を並べ、下の見出しは上の値を引き継ぐ。`#include` と `#define` も読む。
//! 知らない名前は無視する（音源のソフトごとに足されたものがあるため）

use super::files::{Loaded, Place};
use super::{By, Curve, Env, FilterKind, From, Inst, Lfo, LoopMode, Mod, To, Trigger, Zone};
use crate::Result;
use lemonteavideo_song::theory::parse_note;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

type Ops = BTreeMap<String, String>;

/// 動きの時間は、この dB まで下がる長さで書いてある
const FALL: f32 = 78.0;
/// `#include` の深さと、読む文字の量の上限（自分を読み込むファイルで止まらないように）
const DEEP: usize = 16;
const MOST: usize = 64 << 20;

/// 読み込みの途中
struct Reader {
    root: PathBuf,
    defines: Vec<(String, String)>,
    control: Ops,
    /// global・master・group の値
    levels: [Ops; 3],
    regions: Vec<(Ops, Ops)>,
    here: Head,
    read: usize,
}

#[derive(Clone, Copy, PartialEq)]
enum Head {
    None,
    Control,
    Level(usize),
    Region,
    Other,
}

pub fn load(path: &Path) -> Result<Arc<Inst>> {
    let root = path.parent().unwrap_or(Path::new("")).to_path_buf();
    let mut r = Reader { root: root.clone(), defines: Vec::new(), control: Ops::new(), levels: Default::default(), regions: Vec::new(), here: Head::None, read: 0 };
    r.file(path, 0)?;
    let name = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    build(&name, &Place::Folder(root), &r.control, r.regions)
}

/// 注釈を外す
fn bare(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('/') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        if rest.starts_with("//") {
            rest = &rest[rest.find(['\n', '\r']).unwrap_or(rest.len())..];
        } else if rest.starts_with("/*") {
            rest = rest[2..].find("*/").map_or("", |k| &rest[k + 4..]);
        } else {
            out.push('/');
            rest = &rest[1..];
        }
    }
    out.push_str(rest);
    out
}

fn is_name(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '$' | '#')
}

/// 値の終わり: 次の「名前=」か見出しの手前
fn value_end(s: &str) -> usize {
    let mut at = 0;
    while let Some(i) = s[at..].find([' ', '\t', '<']) {
        let p = at + i;
        if s[p..].starts_with('<') {
            return p;
        }
        let word = s[p..].trim_start();
        let n = word.find(|c| !is_name(c)).unwrap_or(word.len());
        if n > 0 && word[n..].starts_with('=') || word.starts_with('<') {
            return p;
        }
        at = s.len() - word.len();
    }
    s.len()
}

/// 名前の別の書き方を、1 つにそろえる
fn common(k: &str) -> String {
    let k = k.to_ascii_lowercase();
    let k = match k.as_str() {
        "loopmode" => "loop_mode",
        "loopstart" => "loop_start",
        "loopend" => "loop_end",
        "offby" => "off_by",
        "pitch" => "tune",
        "filtype" => "fil_type",
        "bendup" => "bend_up",
        "benddown" => "bend_down",
        "polyphony_group" => "group",
        "ampeg_sustain_level" => "ampeg_sustain",
        _ => &k,
    };
    // 「cutoff_cc74」と「cutoff_oncc74」は同じ。gain_cc は volume_oncc
    for (a, b) in [("gain_cc", "volume_oncc"), ("gain_oncc", "volume_oncc"), ("pitch_oncc", "tune_oncc"), ("pitch_cc", "tune_oncc")] {
        if let Some(n) = k.strip_prefix(a) {
            return format!("{b}{n}");
        }
    }
    match k.split_once("_cc") {
        Some((a, n)) if !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit()) && !["set", "label", "locc", "hicc"].contains(&a) => format!("{a}_oncc{n}"),
        _ => k.to_string(),
    }
}

impl Reader {
    fn file(&mut self, p: &Path, deep: usize) -> Result<()> {
        let b = std::fs::read(p).map_err(|e| tf!("{} を開けません: {e}", p.display()))?;
        self.read += b.len();
        if deep > DEEP || self.read > MOST {
            return Err(tr!("音色のファイルが壊れているか、違う形式です").into());
        }
        // 頭の BOM は、1 行目の見出しを読めなくする
        let s = bare(lemonteavideo_song::midi::text(&b).trim_start_matches('\u{feff}'));
        for line in s.lines() {
            self.line(line.trim(), deep)?;
        }
        Ok(())
    }

    fn expand(&self, s: &str) -> String {
        let mut s = s.to_string();
        if s.contains('$') {
            // 長い名前から（$KEY と $KEYS を間違えないように）
            for (k, v) in &self.defines {
                s = s.replace(k, v);
                // 定義を重ねて、際限なく長くするもの
                if s.len() > 1 << 20 {
                    return String::new();
                }
            }
        }
        s
    }

    fn line(&mut self, line: &str, deep: usize) -> Result<()> {
        if let Some(x) = line.strip_prefix("#define") {
            let mut it = x.split_whitespace();
            if let (Some(k), Some(v)) = (it.next(), it.next()) {
                let v = self.expand(v);
                self.defines.retain(|d| d.0 != k);
                self.defines.push((k.into(), v));
                self.defines.sort_by_key(|d| std::cmp::Reverse(d.0.len()));
                // 同じ行に、続けて書いてあることがある
                let rest = &x[x.find(k).unwrap_or(0) + k.len()..];
                let rest = rest.trim_start().split_once(char::is_whitespace).map_or("", |r| r.1).trim();
                return if rest.is_empty() { Ok(()) } else { self.line(rest, deep) };
            }
            return Ok(());
        }
        if let Some(x) = line.strip_prefix("#include") {
            let mut it = x.split('"');
            if let Some(n) = it.nth(1) {
                let n = self.expand(n).replace('\\', "/");
                self.file(&self.root.join(n), deep + 1)?;
            }
            return Ok(());
        }
        let line = self.expand(line);
        let mut s = line.trim();
        while !s.is_empty() {
            if let Some(x) = s.strip_prefix('<') {
                let (h, rest) = x.split_once('>').unwrap_or((x, ""));
                self.head(h.trim());
                s = rest.trim_start();
                continue;
            }
            let Some(eq) = s.find('=') else { break };
            let name = s[..eq].trim_end();
            // 前に、読めない言葉が混ざっていても、名前だけを使う
            let name = &name[name.rfind(|c| !is_name(c)).map_or(0, |i| i + name[i..].chars().next().map_or(1, char::len_utf8))..];
            let v = &s[eq + 1..];
            let end = value_end(v);
            self.put(&common(name), v[..end].trim());
            s = v[end..].trim_start();
        }
        Ok(())
    }

    fn head(&mut self, h: &str) {
        self.here = match h.to_ascii_lowercase().as_str() {
            "control" => Head::Control,
            "global" => Head::Level(0),
            "master" => Head::Level(1),
            "group" => Head::Level(2),
            "region" => Head::Region,
            _ => Head::Other,
        };
        match self.here {
            // 新しい見出しでは、それより下の値を忘れる
            Head::Level(n) => self.levels[n..].iter_mut().for_each(Ops::clear),
            Head::Region => {
                let mut all = self.levels[0].clone();
                all.extend(self.levels[1].clone());
                all.extend(self.levels[2].clone());
                self.regions.push((all, self.control.clone()));
            }
            _ => {}
        }
    }

    fn put(&mut self, k: &str, v: &str) {
        // 「key」は、鍵の範囲と、もとの高さをまとめて決めるもの（上の見出しの値も、これで置き換わる）
        if k == "key" {
            return ["lokey", "hikey", "pitch_keycenter"].iter().for_each(|k| self.put(k, v));
        }
        match self.here {
            Head::Control => drop(self.control.insert(k.into(), v.into())),
            Head::Level(n) => drop(self.levels[n].insert(k.into(), v.into())),
            Head::Region => {
                if let Some(r) = self.regions.last_mut() {
                    r.0.insert(k.into(), v.into());
                }
            }
            _ => {}
        }
    }
}

/// 値を読む
struct Get<'a>(&'a Ops);

impl Get<'_> {
    fn text(&self, k: &str) -> Option<&str> {
        self.0.get(k).map(String::as_str)
    }
    fn num(&self, k: &str) -> Option<f32> {
        self.text(k)?.trim().parse::<f32>().ok().filter(|v| v.is_finite())
    }
    fn or(&self, k: &str, d: f32) -> f32 {
        self.num(k).unwrap_or(d)
    }
    /// 鍵（音の名前か番号。-1 は、鍵盤では鳴らさない）
    fn key(&self, k: &str, shift: i32) -> Option<i32> {
        let t = self.text(k)?.trim();
        let n = t.parse::<i32>().ok().or_else(|| parse_note(t).map(i32::from))?;
        Some(if n < 0 { -1 } else { (n + shift).clamp(-1, 127) })
    }
    fn byte(&self, k: &str, d: u8) -> u8 {
        self.num(k).map_or(d, |v| v.clamp(0.0, 127.0) as u8)
    }
    /// `head` で始まり、コントロールの番号で終わるもの
    fn ccs<'b>(&'b self, head: &'b str) -> impl Iterator<Item = (u16, &'b str)> + 'b {
        self.0.range(head.to_string()..).take_while(move |(k, _)| k.starts_with(head)).filter_map(move |(k, v)| Some((k[head.len()..].parse().ok()?, v.as_str())))
    }
}

/// 音の組み（読んだ値から、鳴らせる形に）
fn build(name: &str, place: &Place, control: &Ops, regions: Vec<(Ops, Ops)>) -> Result<Arc<Inst>> {
    let file = |o: &Ops, c: &Ops| -> Option<String> {
        let s = o.get("sample")?.trim();
        // 決まった波形（*sine など）は、読む音声がない
        (!s.is_empty() && !s.starts_with('*')).then(|| format!("{}{s}", c.get("default_path").map_or("", |p| p.trim())))
    };
    let names: Vec<String> = regions.iter().filter_map(|(o, c)| file(o, c)).collect();
    if names.is_empty() {
        return Err(tr!("音の出る音色が入っていません").into());
    }
    let (sounds, bad) = place.load(&names)?;
    // 止め合う組は、大きな番号でも書けるので、詰め直す
    let mut groups: HashMap<String, u32> = HashMap::new();
    let mut zones = Vec::new();
    for (o, c) in &regions {
        let Some(l) = file(o, c).and_then(|n| sounds.get(&n)?.clone()) else { continue };
        let mut id = |k: &str| -> u32 {
            let Some(g) = o.get(k).map(|g| g.trim().to_string()).filter(|g| g != "0" && !g.is_empty()) else { return 0 };
            let n = groups.len() as u32 + 1;
            *groups.entry(g).or_insert(n)
        };
        let (group, off_by) = (id("group"), id("off_by"));
        if let Some(mut z) = zone(&Get(o), &Get(c), &l) {
            // どこからも止められないものには、使わない番号を
            (z.group, z.off_by) = (group, if off_by == 0 { u32::MAX } else { off_by });
            zones.push(z);
        }
    }
    if zones.is_empty() {
        return Err(bad.unwrap_or_else(|| tr!("音の出る音色が入っていません").into()));
    }
    let mut inst = Inst::new(name, zones);
    let all = || regions.iter().map(|(o, c)| (Get(o), Get(c)));
    if let Some((g, _)) = all().find(|(g, _)| g.num("bend_up").is_some() || g.num("bend_down").is_some()) {
        inst.bend = (g.or("bend_up", 200.0), -g.or("bend_down", -200.0));
    }
    let shift = |c: &Get| (c.or("note_offset", 0.0) + c.or("octave_offset", 0.0) * 12.0) as i32;
    if let Some((g, c)) = all().find(|(g, _)| g.text("sw_lokey").is_some() || g.text("sw_last").is_some()) {
        // 切り替えの鍵の範囲が書いていなければ、使っている切り替えの鍵の全部
        let keys: Vec<i32> = all().flat_map(|(g, c)| [g.key("sw_last", shift(&c)), g.key("sw_lolast", shift(&c)), g.key("sw_hilast", shift(&c))]).flatten().filter(|k| *k >= 0).collect();
        let s = shift(&c);
        let lo = g.key("sw_lokey", s).or(keys.iter().min().copied()).unwrap_or(0).max(0) as u8;
        let hi = g.key("sw_hikey", s).or(keys.iter().max().copied()).unwrap_or(127).max(0) as u8;
        inst.switches = Some((lo, hi));
        inst.first_switch = all().find_map(|(g, c)| g.key("sw_default", shift(&c))).filter(|k| *k >= 0).map(|k| k as u8);
    }
    let c = Get(control);
    for (head, top) in [("set_cc", 127.0), ("set_hdcc", 1.0)] {
        for (n, v) in c.ccs(head).filter(|x| x.0 < 128) {
            if let Ok(v) = v.trim().parse::<f32>() {
                inst.first_cc.push((n as u8, (v / top).clamp(0.0, 1.0)));
            }
        }
    }
    Ok(Arc::new(inst))
}

fn zone(g: &Get, c: &Get, l: &Loaded) -> Option<Zone> {
    let shift = (c.or("note_offset", 0.0) + c.or("octave_offset", 0.0) * 12.0) as i32;
    let mut z = Zone::new(l.sample.clone());
    let len = l.sample.len;
    // 鍵と強さ
    let lo = g.key("lokey", shift).unwrap_or(0);
    let hi = g.key("hikey", shift).unwrap_or(127);
    // コントロールを動かしたときに鳴らすもの（鍵では鳴らない）は、使わない
    if hi < 0 || lo > hi || g.num("end").is_some_and(|e| e < 0.0) || g.ccs("on_locc").next().is_some() || g.ccs("on_hicc").next().is_some() {
        return None;
    }
    z.keys = (lo.max(0) as u8, hi as u8);
    z.vels = (g.byte("lovel", 0), g.byte("hivel", 127));
    z.root = match g.text("pitch_keycenter").map(str::trim) {
        Some("sample") => l.root.unwrap_or(60.0),
        Some(_) => g.key("pitch_keycenter", shift).unwrap_or(60) as f32,
        None => 60.0,
    };
    z.track = g.or("pitch_keytrack", 100.0);
    z.tune = g.or("transpose", 0.0) * 100.0 + g.or("tune", 0.0);
    // 範囲とくり返し
    let at = |k: &str| g.num(k).filter(|v| *v >= 0.0).map(|_| g.text(k).unwrap_or("").trim().parse::<f64>().unwrap_or(0.0) as usize);
    z.start = at("offset").unwrap_or(0).min(len);
    z.end = at("end").map_or(len, |e| (e + 1).min(len)).max(z.start);
    let mode = g.text("loop_mode").map(|m| m.trim().to_ascii_lowercase());
    z.looped = match mode.as_deref() {
        Some("no_loop") => LoopMode::None,
        Some("one_shot") => LoopMode::OneShot,
        Some("loop_continuous") => LoopMode::Forward,
        Some("loop_sustain") => LoopMode::Sustain,
        // 書いていなければ、音声ファイルにくり返しがあるときだけ
        _ => if l.looped.is_some() { LoopMode::Forward } else { LoopMode::None },
    };
    let own = l.looped.unwrap_or((0, z.end));
    z.loop_start = at("loop_start").unwrap_or(own.0).min(len);
    z.loop_end = at("loop_end").map_or(own.1, |e| e + 1).min(len);
    z.wait = g.or("delay", 0.0).max(0.0);
    z.trigger = match g.text("trigger").map(str::trim) {
        Some("release" | "release_key") => Trigger::Release,
        Some("first") => Trigger::First,
        Some("legato") => Trigger::Legato,
        _ => Trigger::Attack,
    };
    z.fade_held = g.or("rt_decay", 0.0);
    // 音量と左右
    z.attenuation = -["volume", "group_volume", "master_volume", "global_volume"].iter().map(|k| g.or(k, 0.0)).sum::<f32>();
    let gain = ["amplitude", "group_amplitude", "master_amplitude", "global_amplitude"].iter().map(|k| g.or(k, 100.0) / 100.0).product::<f32>();
    z.pan = (g.or("pan", 0.0) / 100.0).clamp(-1.0, 1.0);
    z.key_gain = (g.or("amp_keytrack", 0.0), g.key("amp_keycenter", shift).unwrap_or(60) as f32);
    z.vel_gain = Some(velocity(g, gain));
    z.random = [g.or("pitch_random", 0.0), g.or("amp_random", 0.0), g.or("fil_random", 0.0)];
    let env = |h: &str| Env {
        delay: g.or(&format!("{h}_delay"), 0.0).max(0.0),
        attack: g.or(&format!("{h}_attack"), 0.0).max(0.0),
        hold: g.or(&format!("{h}_hold"), 0.0).max(0.0),
        decay: g.or(&format!("{h}_decay"), 0.0).max(0.0),
        sustain: (g.or(&format!("{h}_sustain"), 100.0) / 100.0).clamp(0.0, 1.0),
        release: g.or(&format!("{h}_release"), 0.001).max(0.0),
        ..Default::default()
    };
    (z.amp, z.fall_db) = (env("ampeg"), FALL);
    // 決めた形の動きは 1 つだけなので、音程とフィルターのうち、使っている方（両方なら、音程の形で）
    let (pd, fd) = (g.or("pitcheg_depth", 0.0), g.or("fileg_depth", 0.0));
    z.env = env(if pd != 0.0 { "pitcheg" } else { "fileg" });
    (z.env_pitch, z.env_cutoff) = (pd, fd);
    let lfo = |h: &str| Lfo { delay: g.or(&format!("{h}_delay"), 0.0).max(0.0), fade: g.or(&format!("{h}_fade"), 0.0).max(0.0), hz: g.or(&format!("{h}_freq"), 0.0).clamp(0.0, 1000.0) };
    (z.vibrato, z.vibrato_depth) = (lfo("pitchlfo"), g.or("pitchlfo_depth", 0.0));
    let (ad, fl) = (g.or("amplfo_depth", 0.0), g.or("fillfo_depth", 0.0));
    z.lfo = lfo(if ad != 0.0 || g.ccs("amplfo_depth_oncc").next().is_some() { "amplfo" } else { "fillfo" });
    (z.lfo_gain, z.lfo_cutoff) = (ad, fl);
    // フィルター
    z.level_peak = false;
    z.cutoff = g.num("cutoff").map(|c| c.clamp(1.0, 40000.0));
    z.resonance = g.or("resonance", 0.0);
    z.cutoff_track = g.or("fil_keytrack", 0.0);
    // 真ん中の鍵がドでないとき
    if let (Some(c), Some(k)) = (z.cutoff.as_mut(), g.key("fil_keycenter", shift)) {
        *c *= 2f32.powf((60 - k) as f32 * z.cutoff_track / 1200.0);
    }
    (z.filter, z.poles) = match g.text("fil_type").map(str::trim).unwrap_or("lpf_2p") {
        "hpf_1p" | "hpf_2p" => (FilterKind::High, 1),
        "hpf_4p" => (FilterKind::High, 2),
        "hpf_6p" => (FilterKind::High, 3),
        "bpf_1p" | "bpf_2p" | "bpf_2p_sv" => (FilterKind::Band, 1),
        "brf_1p" | "brf_2p" => (FilterKind::Notch, 1),
        "lpf_4p" => (FilterKind::Low, 2),
        "lpf_6p" => (FilterKind::Low, 3),
        _ => (FilterKind::Low, 1),
    };
    // 演奏で動かすもの
    let mut m = |from: From, to: To, amount: f32, curve: Curve, flip: bool, both: bool| if amount != 0.0 { z.mods.push(Mod { from, curve, flip, both, by: By::ONE, to, amount }) };
    m(From::Vel, To::Pitch, g.or("pitch_veltrack", 0.0), Curve::Linear, false, false);
    m(From::Vel, To::Cutoff, g.or("fil_veltrack", 0.0), Curve::Linear, false, false);
    m(From::Vel, To::Pan, g.or("pan_veltrack", 0.0) / 100.0, Curve::Linear, false, true);
    m(From::Pressure, To::Cutoff, g.or("cutoff_chanaft", 0.0), Curve::Linear, false, false);
    m(From::Pressure, To::VibratoDepth, g.or("pitchlfo_depthchanaft", 0.0), Curve::Linear, false, false);
    for (head, to, by) in [("volume_oncc", To::Attenuation, -1.0), ("tune_oncc", To::Pitch, 1.0), ("cutoff_oncc", To::Cutoff, 1.0), ("resonance_oncc", To::Resonance, 1.0), ("pan_oncc", To::Pan, 0.01), ("amplitude_oncc", To::Amp, 0.01), ("pitchlfo_depth_oncc", To::VibratoDepth, 1.0), ("pitchlfo_depthcc", To::VibratoDepth, 1.0), ("fillfo_depth_oncc", To::LfoCutoff, 1.0), ("amplfo_depth_oncc", To::LfoGain, 1.0)] {
        for (n, v) in g.ccs(head).filter(|x| x.0 < 128) {
            let Ok(v) = v.trim().parse::<f32>() else { continue };
            // 動き方の番号: 1 = 真ん中が 0、2 = 逆、3 = 逆で真ん中が 0、4 = 2 乗
            let kind = g.num(&format!("{}_curvecc{n}", head.trim_end_matches("_oncc").trim_end_matches("cc"))).unwrap_or(if to == To::Pan { 1.0 } else { 0.0 }) as i32;
            m(From::Cc(n as u8), to, v * by, Curve::Linear, matches!(kind, 2 | 3), matches!(kind, 1 | 3));
        }
    }
    // 音量・左右・表情のつまみは、書いていなくても効く
    let used = |n: u16| ["volume_oncc", "amplitude_oncc", "pan_oncc"].iter().any(|h| g.ccs(h).any(|x| x.0 == n)) || g.ccs("xfin_locc").chain(g.ccs("xfout_locc")).chain(g.ccs("locc")).any(|x| x.0 == n);
    for n in [7u16, 11] {
        if !used(n) {
            m(From::Cc(n as u8), To::Attenuation, 96.0, Curve::Concave, true, false);
        }
    }
    if !used(10) {
        m(From::Cc(10), To::Pan, 1.0, Curve::Linear, false, true);
    }
    // 選び方
    z.chance = (g.or("lorand", 0.0), g.or("hirand", 1.0));
    (z.turns, z.turn) = (g.or("seq_length", 1.0).clamp(1.0, 1000.0) as u32, g.or("seq_position", 1.0).clamp(1.0, 1000.0) as u32);
    let sw = |k: &str| g.key(k, shift).filter(|k| *k >= 0).map(|k| k as u8);
    z.switch = sw("sw_last").map(|k| (k, k)).or_else(|| Some((sw("sw_lolast")?, sw("sw_hilast")?)));
    (z.down, z.up) = (sw("sw_down"), sw("sw_up"));
    z.off_secs = match g.text("off_mode").map(str::trim) {
        Some("normal") => None,
        Some("time") => Some(g.or("off_time", 0.006).max(0.0)),
        _ => Some(0.006),
    };
    let mut limits: BTreeMap<u16, (u8, u8)> = BTreeMap::new();
    let byte = |v: &str| v.trim().parse::<f32>().map(|v| v.clamp(0.0, 127.0) as u8).ok();
    g.ccs("locc").filter_map(|(n, v)| Some((n, byte(v)?))).for_each(|(n, v)| limits.entry(n).or_insert((0, 127)).0 = v);
    g.ccs("hicc").filter_map(|(n, v)| Some((n, byte(v)?))).for_each(|(n, v)| limits.entry(n).or_insert((0, 127)).1 = v);
    z.cc = limits.into_iter().filter(|(n, l)| *n < 128 && *l != (0, 127)).map(|(n, (a, b))| (n as u8, a, b)).collect();
    // 少しずつの入れ替え
    let fade = |a: Option<u8>, b: Option<u8>, c: Option<u8>, d: Option<u8>| (a.is_some() || b.is_some() || c.is_some() || d.is_some()).then(|| [a.unwrap_or(0), b.or(a).unwrap_or(0), c.or(d).unwrap_or(127), d.unwrap_or(127)]);
    let n = |k: &str| g.num(k).map(|v| v.clamp(0.0, 127.0) as u8);
    z.vel_fade = fade(n("xfin_lovel"), n("xfin_hivel"), n("xfout_lovel"), n("xfout_hivel"));
    z.key_fade = fade(sw("xfin_lokey"), sw("xfin_hikey"), sw("xfout_lokey"), sw("xfout_hikey"));
    let mut cross: BTreeMap<u16, [Option<u8>; 4]> = BTreeMap::new();
    for (i, h) in ["xfin_locc", "xfin_hicc", "xfout_locc", "xfout_hicc"].into_iter().enumerate() {
        g.ccs(h).filter_map(|(n, v)| Some((n, byte(v)?))).for_each(|(n, v)| cross.entry(n).or_default()[i] = Some(v));
    }
    z.cc_fade = cross.into_iter().filter(|c| c.0 < 128).filter_map(|(n, [a, b, c, d])| Some((n as u8, fade(a, b, c, d)?))).collect();
    Some(z)
}

/// 強さごとの音量: ふつうは 2 乗。`amp_velcurve_N` があれば、その点を結ぶ。`amp_veltrack` は、強さで変わる割合
fn velocity(g: &Get, gain: f32) -> Arc<[f32; 128]> {
    let track = (g.or("amp_veltrack", 100.0) / 100.0).clamp(-1.0, 1.0);
    let mut points: Vec<(u16, f32)> = g.ccs("amp_velcurve_").filter_map(|(n, v)| Some((n.min(127), v.trim().parse::<f32>().ok()?.clamp(0.0, 1.0)))).collect();
    points.sort_by_key(|p| p.0);
    if !points.is_empty() {
        if points[0].0 > 0 {
            points.insert(0, (0, 0.0));
        }
        if points[points.len() - 1].0 < 127 {
            points.push((127, 1.0));
        }
    }
    Arc::new(std::array::from_fn(|v| {
        let base = match points.iter().position(|p| p.0 as usize >= v) {
            Some(0) => points[0].1,
            Some(i) => {
                let (a, b) = (points[i - 1], points[i]);
                a.1 + (b.1 - a.1) * (v as f32 - a.0 as f32) / (b.0 as f32 - a.0 as f32).max(1.0)
            }
            None => (v as f32 / 127.0).powi(2),
        };
        gain * if track >= 0.0 { 1.0 - track * (1.0 - base) } else { 1.0 + track * base }
    }))
}

#[cfg(test)]
mod tests {
    use super::super::files::tests::wav16;
    use super::super::voice::tests::{RATE, off, on, pitch, play};
    use super::*;
    use crate::event::Kind;
    use crate::sampler::Sampler;

    fn sine(hz: f64, secs: f64) -> Vec<f32> {
        (0..(secs * 48000.0) as usize).map(|i| (std::f64::consts::TAU * hz * i as f64 / 48000.0).sin() as f32 * 0.5).collect()
    }

    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Folder {
            let d = std::env::temp_dir().join(format!("ltv-sfz-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&d);
            std::fs::create_dir_all(d.join("Samples")).unwrap();
            // 音の高さで、どれが鳴ったか分かるように
            for (n, hz) in [("low", 200.0), ("mid", 400.0), ("high", 800.0), ("off", 1600.0)] {
                std::fs::write(d.join("Samples").join(format!("{n} note.wav")), wav16(48000, &[sine(hz, 1.0)], None, 60)).unwrap();
            }
            std::fs::write(d.join("Samples/loop.wav"), wav16(48000, &[sine(480.0, 0.1)], Some((1000, 1999)), 71)).unwrap();
            Folder(d)
        }

        fn inst(&self, text: &str) -> Arc<Inst> {
            let p = self.0.join("t.sfz");
            std::fs::write(&p, text).unwrap();
            super::super::load(&p, 0, 0).unwrap()
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn run(i: &Arc<Inst>, ev: &[(f64, Kind)]) -> Vec<f64> {
        play(&mut Sampler::new(i.clone(), RATE), ev, 1.0)[0].clone()
    }

    /// 見出しの引き継ぎ・別の書き方・空白の入ったファイル名・`#define`・`#include`・注釈
    #[test]
    fn headers_defines_and_includes() {
        let f = Folder::new("a");
        std::fs::write(f.0.join("part.txt"), "<region> key=c5 sample=$FILE note.wav pitch_keycenter=c5 // 注釈\n").unwrap();
        let i = f.inst(
            "/* はじめの\n注釈 */ <control> default_path=Samples\\ note_offset=0\n#define $FILE mid\n#define $VOL -6\n<global> ampeg_release=0.01 volume=$VOL\n<group> lokey=c4 hikey=b4 pitch_keycenter=60\n<region> sample=low note.wav hivel=63 loopmode=one_shot <region> lovel=64 sample=high note.wav\n#include \"part.txt\"\n<group>\n<region> key=36 sample=*sine\n<region> key=37 sample=no such.wav",
        );
        assert_eq!(i.zones.len(), 3);
        let (a, b, c) = (&i.zones[0], &i.zones[1], &i.zones[2]);
        assert_eq!((a.keys, a.vels, a.root, a.looped, a.attenuation), ((60, 71), (0, 63), 60.0, LoopMode::OneShot, 6.0));
        assert_eq!((b.vels, b.looped, b.attenuation), ((64, 127), LoopMode::None, 6.0));
        // `<group>` を変えなければ、読み込んだファイルの中も同じ組。鍵は自分のもの
        assert_eq!((c.keys, c.root, c.sample.name.as_str()), ((72, 72), 72.0, "Samples\\mid note.wav"));
        for (key, vel, hz) in [(60, 0.3, 200.0), (60, 1.0, 800.0), (72, 1.0, 400.0)] {
            let got = pitch(&run(&i, &[(0.0, on(key, vel))])[4800..24000]).0;
            assert!((got - hz).abs() < 1.0, "{key} {vel}: {got}");
        }
    }

    /// 頭に BOM のあるファイル・際限なく長くなる定義・離したときの音のくり返し・鳴り始める前に離した音
    #[test]
    fn awkward_files_are_handled() {
        let f = Folder::new("bom");
        std::fs::write(f.0.join("part.txt"), "\u{feff}<region> key=62 sample=mid note.wav").unwrap();
        let i = f.inst("\u{feff}<control> default_path=Samples\\\n<region> key=60 sample=low note.wav\n#include \"part.txt\"");
        assert_eq!(i.zones.iter().map(|z| z.keys.0).collect::<Vec<_>>(), [60, 62]);
        // 2 倍ずつ長くなる定義を 40 回重ねても、すぐに終わる
        let mut s = "#define $A0 xxxxxxxx\n".to_string();
        (1..40).for_each(|k| s += &format!("#define $A{k} $A{}$A{}\n", k - 1, k - 1));
        let i = f.inst(&format!("{s}<control> default_path=Samples\\\n<region> key=60 sample=low note.wav\n<region> key=61 sample=$A39"));
        assert_eq!(i.zones.len(), 1);
        // 離したときの音は、くり返しのある音声ファイルでも、1 回で終わる
        let i = f.inst("<control> default_path=Samples\\\n<region> key=60 sample=low note.wav ampeg_release=0.01 <region> key=60 trigger=release sample=loop.wav pitch_keycenter=60");
        let x = run(&i, &[(0.0, on(60, 1.0)), (0.3, off(60))]);
        assert!(pitch(&x[(0.33 * RATE) as usize..(0.38 * RATE) as usize]).1 > 0.1 && x[(0.5 * RATE) as usize..].iter().all(|v| v.abs() < 1e-6));
        // 遅れて鳴る音を、鳴る前に離す
        let i = f.inst("<control> default_path=Samples\\\n<region> key=60 delay=0.2 sample=low note.wav");
        assert!(run(&i, &[(0.0, on(60, 1.0)), (0.1, off(60))]).iter().all(|v| *v == 0.0));
        assert!(pitch(&run(&i, &[(0.0, on(60, 1.0))])[24000..40000]).1 > 0.1);
    }

    /// 音の高さ・強さの曲線・くり返し（終わりのサンプルも入る）・フィルター・ベンドの幅
    #[test]
    fn values_change_the_sound() {
        let f = Folder::new("b");
        let one = |s: &str| f.inst(&format!("<control> default_path=Samples/\n<region> {s}"));
        let hz = |i: &Arc<Inst>, ev: &[(f64, Kind)]| pitch(&run(i, ev)[9600..36000]);
        // 音声ファイルのくり返しを使う（1000〜1999 の 1000 サンプル = 480 Hz の 10 周期）ので、0.1 秒の素材が鳴り続ける
        let l = one("sample=loop.wav pitch_keycenter=sample lokey=0 hikey=127");
        assert_eq!((l.zones[0].loop_start, l.zones[0].loop_end, l.zones[0].root), (1000, 2000, 71.0));
        let (h, loud) = hz(&l, &[(0.0, on(71, 1.0))]);
        assert!((h - 480.0).abs() < 0.2 && (loud - 0.25).abs() < 0.005, "{h} {loud}");
        assert!((hz(&l, &[(0.0, on(83, 1.0))]).0 - 960.0).abs() < 0.5);
        assert!(pitch(&run(&one("sample=loop.wav loop_mode=no_loop"), &[(0.0, on(60, 1.0))])[9600..]).1 < 1e-6);
        // 強さ: 2 乗・半分だけ効く・点で決める
        for (s, want) in [("", 0.25), (" amp_veltrack=0", 1.0), (" amp_veltrack=50", 0.625), (" amp_velcurve_64=0.8", 0.8), (" amplitude=50", 0.125)] {
            let i = one(&format!("sample=loop.wav{s}"));
            let r = hz(&i, &[(0.0, on(60, 64.0 / 127.0))]).1 / 0.25;
            assert!((r - want).abs() < 0.012, "{s}: {r}");
        }
        let i = one("sample=loop.wav pitch_keycenter=60 transpose=12 tune=-100 bend_up=1200 bend_down=-1200 pitch_keytrack=0");
        assert!((hz(&i, &[(0.0, on(40, 1.0))]).0 - 480.0 * 2f64.powf(11.0 / 12.0)).abs() < 0.5);
        assert!((hz(&i, &[(0.0, on(40, 1.0)), (0.0, Kind::Bend(-1.0))]).0 - 240.0 * 2f64.powf(11.0 / 12.0)).abs() < 0.5);
        // 480 Hz の音を、120 Hz のローパスで: 12 dB/oct なら約 -24 dB、24 dB/oct なら約 -48 dB
        for (t, want) in [("lpf_2p", -24.0), ("lpf_4p", -48.0)] {
            let r = hz(&one(&format!("sample=loop.wav cutoff=120 fil_type={t}")), &[(0.0, on(60, 1.0))]).1 / 0.25;
            assert!((20.0 * r.log10() - want).abs() < 1.5, "{t}: {}", 20.0 * r.log10());
        }
        // コントロールで動かす: 音量に掛ける・フィルター
        let i = one("sample=loop.wav amplitude_oncc1=100 cutoff=120 cutoff_cc74=4800");
        let cc = |cc: u8, value: f32| (0.0, Kind::Cc { cc, value });
        assert!(hz(&i, &[(0.0, on(60, 1.0))]).1 < 1e-6);
        assert!((hz(&i, &[cc(1, 0.5), cc(74, 1.0), (0.0, on(60, 1.0))]).1 - 0.125).abs() < 0.01);
    }

    /// 順番・切り替えの鍵・コントロールの条件と入れ替え・離したときの音・止め合い・待ち
    #[test]
    fn regions_are_chosen_by_the_rules() {
        let f = Folder::new("c");
        let make = |s: &str| f.inst(&format!("<control> default_path=Samples/ set_cc20=127\n{s}"));
        let at = |x: &[f64], a: f64, b: f64| pitch(&x[(a * RATE) as usize..(b * RATE) as usize]);
        let near = |x: &[f64], a: f64, b: f64, hz: f64| (at(x, a, b).0 - hz).abs() < 2.0;
        let seq = make("<group> key=60 seq_length=2 ampeg_release=0.01\n<region> sample=low note.wav seq_position=1\n<region> sample=mid note.wav seq_position=2");
        let x = run(&seq, &[(0.0, on(60, 1.0)), (0.2, off(60)), (0.3, on(60, 1.0)), (0.5, off(60)), (0.6, on(60, 1.0))]);
        assert!(near(&x, 0.05, 0.2, 200.0) && near(&x, 0.35, 0.5, 400.0) && near(&x, 0.65, 0.9, 200.0));
        // 切り替えの鍵は、それ自体は鳴らない
        let sw = make("<global> sw_lokey=24 sw_hikey=25 sw_default=24 lokey=60 hikey=72\n<region> sample=low note.wav sw_last=24\n<region> sample=high note.wav sw_last=25");
        assert_eq!((sw.switches, sw.first_switch), (Some((24, 25)), Some(24)));
        let x = run(&sw, &[(0.0, on(60, 1.0)), (0.2, off(60)), (0.25, on(25, 1.0)), (0.3, off(25)), (0.4, on(60, 1.0))]);
        assert!(near(&x, 0.05, 0.2, 200.0) && at(&x, 0.27, 0.38).1 < 1e-3 && near(&x, 0.45, 0.9, 800.0));
        // はじめの値（set_cc20=127）で、上の段が鳴る。真ん中では、両方が混ざる
        let cc = make("<global> key=60\n<region> sample=low note.wav xfout_locc20=0 xfout_hicc20=127\n<region> sample=high note.wav xfin_locc20=0 xfin_hicc20=127\n<region> sample=mid note.wav locc21=64");
        assert!(near(&run(&cc, &[(0.0, on(60, 1.0))]), 0.1, 0.9, 800.0) && near(&run(&cc, &[(0.0, Kind::Cc { cc: 20, value: 0.0 }), (0.0, on(60, 1.0))]), 0.1, 0.9, 200.0));
        // 離したときの音: 押していた時間だけ小さくなる。ペダルを踏んでいれば、上げたとき
        let rel = make("<region> key=60 sample=low note.wav ampeg_release=0.01\n<region> key=60 trigger=release sample=off note.wav rt_decay=20 pitch_keycenter=60");
        let x = run(&rel, &[(0.0, on(60, 1.0)), (0.5, off(60))]);
        let (hz, loud) = at(&x, 0.55, 0.95);
        assert!(near(&x, 0.05, 0.45, 200.0) && (hz - 1600.0).abs() < 2.0 && (20.0 * (loud / 0.25).log10() + 10.0).abs() < 0.3, "{hz} {loud}");
        let x = run(&rel, &[(0.0, Kind::Cc { cc: 64, value: 1.0 }), (0.0, on(60, 1.0)), (0.1, off(60)), (0.5, Kind::Cc { cc: 64, value: 0.0 })]);
        assert!(near(&x, 0.2, 0.45, 200.0) && near(&x, 0.55, 0.95, 1600.0));
        // 止め合い（大きな番号でも）と、待ち
        let hat = make("<region> key=42 sample=low note.wav group=9999999999 off_by=9999999999\n<region> key=46 sample=high note.wav group=9999999999 off_by=9999999999 delay=0.1\n<region> key=50 sample=mid note.wav");
        let x = run(&hat, &[(0.0, on(42, 1.0)), (0.3, on(46, 1.0))]);
        assert!(near(&x, 0.05, 0.28, 200.0) && at(&x, 0.33, 0.39).1 < 1e-3 && near(&x, 0.42, 0.9, 800.0));
        let x = run(&hat, &[(0.0, on(50, 1.0)), (0.3, on(42, 1.0)), (0.3, off(42))]);
        assert!(at(&x, 0.5, 0.9).1 > 0.1, "組に入っていない音は止まらない");
    }

    #[test]
    fn broken_files_are_refused() {
        let f = Folder::new("d");
        let p = f.0.join("t.sfz");
        for s in ["", "<region>", "<region> sample=none.wav", "#include \"t.sfz\"", "=====<<<>>>=", "<region> sample=low note.wav key=300 lokey=-5", "<control>\n#define\n#include\n<region sample=<"] {
            std::fs::write(&p, s).unwrap();
            assert!(load(&p).is_err(), "{s}");
        }
        // でたらめな数でも、落ちずに鳴らせる
        let i = f.inst("<region> sample=Samples/low note.wav offset=99999999999999999999 end=1e300 loop_start=5 loop_end=2 loop_mode=loop_continuous seq_length=-4 cutoff=nan resonance=inf ampeg_attack=-1 lovel=900 hivel=-2 tune=1e30 delay=1e30");
        run(&i, &[(0.0, on(60, 1.0))]);
        let i = f.inst("<region> sample=Samples/low note.wav tune=1e30 pitch_random=1e30 amp_random=1e9 volume=1e9 cutoff=1e-30 fil_random=1e30");
        assert!(run(&i, &[(0.0, on(60, 1.0)), (0.1, on(127, 0.1))]).len() == 48000);
    }
}
