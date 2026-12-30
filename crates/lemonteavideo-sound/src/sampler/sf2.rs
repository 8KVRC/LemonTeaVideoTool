//! SoundFont 2（`.sf2`）と 3（`.sf3`。サンプルが Ogg Vorbis のもの）。

use super::{By, Curve, Env, From, Inst, Lfo, LoopMode, Mod, Preset, Sample, To, Zone, secs};
use crate::Result;
use rayon::prelude::*;
use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::{Arc, Mutex};

/// RIFF のかたまり: 中身の場所と長さ
type Span = (u64, u64);

pub struct File {
    f: Mutex<std::fs::File>,
    smpl: Span,
    /// 24 ビットの下の 8 ビット
    sm24: Option<Span>,
    phdr: Vec<Phdr>,
    pbag: Vec<(u16, u16)>,
    pmod: Vec<RawMod>,
    pgen: Vec<(u16, u16)>,
    inst: Vec<u16>,
    ibag: Vec<(u16, u16)>,
    imod: Vec<RawMod>,
    igen: Vec<(u16, u16)>,
    shdr: Vec<Shdr>,
}

struct Phdr {
    name: String,
    preset: u16,
    bank: u16,
    bag: u16,
}

#[derive(Clone, Copy, PartialEq, Debug)]
struct RawMod {
    src: u16,
    dest: u16,
    amount: i16,
    by: u16,
    trans: u16,
}

struct Shdr {
    name: String,
    start: u32,
    end: u32,
    loop_start: u32,
    loop_end: u32,
    rate: u32,
    key: u8,
    cents: i8,
    kind: u16,
}

/// 値の番号（SoundFont の generator）
mod g {
    pub const START: usize = 0;
    pub const END: usize = 1;
    pub const LOOP_START: usize = 2;
    pub const LOOP_END: usize = 3;
    pub const START_COARSE: usize = 4;
    pub const LFO_PITCH: usize = 5;
    pub const VIB_PITCH: usize = 6;
    pub const ENV_PITCH: usize = 7;
    pub const CUTOFF: usize = 8;
    pub const Q: usize = 9;
    pub const LFO_CUTOFF: usize = 10;
    pub const ENV_CUTOFF: usize = 11;
    pub const END_COARSE: usize = 12;
    pub const LFO_GAIN: usize = 13;
    pub const PAN: usize = 17;
    pub const LFO_DELAY: usize = 21;
    pub const LFO_HZ: usize = 22;
    pub const VIB_DELAY: usize = 23;
    pub const VIB_HZ: usize = 24;
    pub const ENV: usize = 25;
    pub const AMP: usize = 33;
    pub const INSTRUMENT: u16 = 41;
    pub const KEYS: u16 = 43;
    pub const VELS: u16 = 44;
    pub const LOOP_START_COARSE: usize = 45;
    pub const KEYNUM: usize = 46;
    pub const ATTENUATION: usize = 48;
    pub const LOOP_END_COARSE: usize = 50;
    pub const COARSE: usize = 51;
    pub const FINE: usize = 52;
    pub const SAMPLE: u16 = 53;
    pub const MODES: usize = 54;
    pub const SCALE: usize = 56;
    pub const CLASS: usize = 57;
    pub const ROOT: usize = 58;
    pub const COUNT: usize = 61;
}

fn text(b: &[u8]) -> String {
    let b = b.split(|c| *c == 0).next().unwrap_or(b);
    String::from_utf8_lossy(b).trim().to_string()
}

fn u16s(b: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([b[i], b[i + 1]])
}
fn u32s(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]])
}

/// RIFF の中のかたまりを順に: (名前, 場所, 長さ)
pub(super) fn chunks(f: &mut std::fs::File, at: u64, end: u64) -> Result<Vec<([u8; 4], u64, u64)>> {
    let mut v = Vec::new();
    let mut p = at;
    while p + 8 <= end {
        let mut h = [0u8; 8];
        f.seek(SeekFrom::Start(p)).and_then(|_| f.read_exact(&mut h)).map_err(|e| e.to_string())?;
        let len = u32s(&h, 4) as u64;
        let len = len.min(end - p - 8);
        v.push(([h[0], h[1], h[2], h[3]], p + 8, len));
        p += 8 + len + (len & 1);
    }
    Ok(v)
}

pub(super) fn bytes(f: &mut std::fs::File, s: Span) -> Result<Vec<u8>> {
    let mut b = vec![0u8; s.1 as usize];
    f.seek(SeekFrom::Start(s.0)).and_then(|_| f.read_exact(&mut b)).map_err(|e| e.to_string())?;
    Ok(b)
}

/// RIFF の全体（種類の 4 文字を確かめて、中の範囲を返す）
pub(super) fn riff(f: &mut std::fs::File, kind: &[u8; 4]) -> Result<Span> {
    let mut h = [0u8; 12];
    let bad = || tr!("音色のファイルが壊れているか、違う形式です").to_string();
    f.seek(SeekFrom::Start(0)).and_then(|_| f.read_exact(&mut h)).map_err(|_| bad())?;
    if &h[..4] != b"RIFF" || &h[8..] != kind {
        return Err(bad());
    }
    let size = f.metadata().map(|m| m.len()).unwrap_or(0);
    Ok((12, size.min(8 + u32s(&h, 4) as u64).max(12)))
}

impl File {
    pub fn open(path: &Path) -> Result<File> {
        let mut f = std::fs::File::open(path).map_err(|e| tf!("{} を開けません: {e}", path.display()))?;
        let (at, end) = riff(&mut f, b"sfbk")?;
        let mut smpl = None;
        let mut sm24 = None;
        let mut p: HashMap<[u8; 4], Vec<u8>> = HashMap::new();
        for (id, a, n) in chunks(&mut f, at, end)? {
            if &id != b"LIST" || n < 4 {
                continue;
            }
            let kind = bytes(&mut f, (a, 4))?;
            for (id, x, m) in chunks(&mut f, a + 4, a + n)? {
                match (kind.as_slice(), &id) {
                    (b"sdta", b"smpl") => smpl = Some((x, m)),
                    (b"sdta", b"sm24") => sm24 = Some((x, m)),
                    (b"pdta", _) => drop(p.insert(id, bytes(&mut f, (x, m))?)),
                    _ => {}
                }
            }
        }
        let bad = || tr!("音色のファイルが壊れているか、違う形式です").to_string();
        let smpl = smpl.ok_or_else(bad)?;
        let mut take = |id: &[u8; 4], n: usize| -> Result<Vec<Vec<u8>>> { Ok(p.remove(id).ok_or_else(bad)?.chunks_exact(n).map(<[u8]>::to_vec).collect()) };
        let pair = |v: Vec<Vec<u8>>| v.iter().map(|b| (u16s(b, 0), u16s(b, 2))).collect::<Vec<_>>();
        let mods = |v: Vec<Vec<u8>>| v.iter().map(|b| RawMod { src: u16s(b, 0), dest: u16s(b, 2), amount: u16s(b, 4) as i16, by: u16s(b, 6), trans: u16s(b, 8) }).collect::<Vec<_>>();
        Ok(File {
            smpl,
            // 24 ビットは、長さが 16 ビットの側と合うときだけ
            sm24: sm24.filter(|s| s.1 >= smpl.1 / 2),
            phdr: take(b"phdr", 38)?.iter().map(|b| Phdr { name: text(&b[..20]), preset: u16s(b, 20), bank: u16s(b, 22), bag: u16s(b, 24) }).collect(),
            pbag: pair(take(b"pbag", 4)?),
            pmod: mods(take(b"pmod", 10)?),
            pgen: pair(take(b"pgen", 4)?),
            inst: take(b"inst", 22)?.iter().map(|b| u16s(b, 20)).collect(),
            ibag: pair(take(b"ibag", 4)?),
            imod: mods(take(b"imod", 10)?),
            igen: pair(take(b"igen", 4)?),
            shdr: take(b"shdr", 46)?
                .iter()
                .map(|b| Shdr { name: text(&b[..20]), start: u32s(b, 20), end: u32s(b, 24), loop_start: u32s(b, 28), loop_end: u32s(b, 32), rate: u32s(b, 36), key: b[40], cents: b[41] as i8, kind: u16s(b, 44) })
                .collect(),
            f: Mutex::new(f),
        })
    }

    pub fn presets(&self) -> Vec<Preset> {
        // 最後の 1 つは、終わりの印
        let mut v: Vec<Preset> = self.phdr[..self.phdr.len().saturating_sub(1)].iter().map(|p| Preset { bank: p.bank, program: p.preset, name: p.name.clone(), drums: p.bank == 128 }).collect();
        v.sort_by_key(|p| (p.drums, p.bank, p.program));
        v
    }

    /// `bags` の `a`〜`b` 番目を、(値, 演奏で動かす決まり, 相手の番号) に。はじめの全体の設定も足し込む
    fn bags(&self, bags: &[(u16, u16)], gens: &[(u16, u16)], mods: &[RawMod], a: usize, b: usize, link: u16) -> Vec<(Gens, Vec<RawMod>, usize)> {
        let mut global: Option<(Gens, Vec<RawMod>)> = None;
        let mut out = Vec::new();
        for i in a..b.min(bags.len().saturating_sub(1)) {
            let (Some(gs), Some(ms)) = (gens.get(bags[i].0 as usize..bags[i + 1].0 as usize), mods.get(bags[i].1 as usize..bags[i + 1].1 as usize)) else { continue };
            let (mut set, mut own) = global.clone().unwrap_or_default();
            let mut to = None;
            for &(id, v) in gs {
                match id {
                    g::KEYS => set.keys = ((v & 255) as u8, (v >> 8) as u8),
                    g::VELS => set.vels = ((v & 255) as u8, (v >> 8) as u8),
                    x if x == link => to = Some(v as usize),
                    x if (x as usize) < g::COUNT => set.v[x as usize] = Some(v as i16),
                    _ => {}
                }
            }
            for m in ms {
                match own.iter_mut().find(|o| (o.src, o.dest, o.by, o.trans) == (m.src, m.dest, m.by, m.trans)) {
                    Some(o) => o.amount = m.amount,
                    None => own.push(*m),
                }
            }
            match to {
                Some(t) => out.push((set, own, t)),
                None if i == a => global = Some((set, own)),
                None => {}
            }
        }
        out
    }

    pub fn inst(&self, bank: u16, program: u16) -> Result<Arc<Inst>> {
        let n = self.phdr.len().saturating_sub(1);
        let find = |b: u16, p: u16| self.phdr[..n].iter().position(|x| x.bank == b && x.preset == p);
        // なければ、同じ番号の標準の音色・ドラムの 0 番
        let i = find(bank, program).or_else(|| if bank == 128 { find(128, 0) } else { find(0, program) }).ok_or_else(|| tf!("音色 {bank}:{program} が、ファイルの中にありません"))?;
        let mut parts = Vec::new();
        for (pg, pm, inst) in self.bags(&self.pbag, &self.pgen, &self.pmod, self.phdr[i].bag as usize, self.phdr[i + 1].bag as usize, g::INSTRUMENT) {
            let (Some(a), Some(b)) = (self.inst.get(inst), self.inst.get(inst + 1)) else { continue };
            for (ig, im, s) in self.bags(&self.ibag, &self.igen, &self.imod, *a as usize, *b as usize, g::SAMPLE) {
                let keys = (pg.keys.0.max(ig.keys.0), pg.keys.1.min(ig.keys.1));
                let vels = (pg.vels.0.max(ig.vels.0), pg.vels.1.min(ig.vels.1));
                if keys.0 <= keys.1 && vels.0 <= vels.1 {
                    parts.push((pg.clone(), pm.clone(), ig, im, s, keys, vels));
                }
            }
        }
        // 要るサンプルを、並べて読む（SF3 は、ほどくのに時間が掛かる）
        let mut need: Vec<usize> = parts.iter().map(|p| p.4).collect();
        need.sort_unstable();
        need.dedup();
        let bad: Mutex<Option<String>> = Mutex::new(None);
        // 読めないサンプルがあっても、ほかの鍵は鳴らす
        let read: HashMap<usize, Arc<Sample>> = need.par_iter().filter_map(|s| self.sample(*s).unwrap_or_else(|e| { bad.lock().unwrap().get_or_insert(e); None }).map(|x| (*s, Arc::new(x)))).collect();
        let zones: Vec<Zone> = parts.iter().filter_map(|(pg, pm, ig, im, s, keys, vels)| Some(self.zone(pg, pm, ig, im, self.shdr.get(*s)?, read.get(s)?.clone(), *keys, *vels))).collect();
        if let Some(e) = bad.into_inner().unwrap().filter(|_| zones.is_empty()) {
            return Err(e);
        }
        Ok(Arc::new(Inst::new(&self.phdr[i].name, zones)))
    }

    /// サンプルを読む（ROM のものなど、ファイルにないものは None）
    fn sample(&self, i: usize) -> Result<Option<Sample>> {
        let Some(h) = self.shdr.get(i).filter(|h| h.kind & 0x8000 == 0 && h.end > h.start) else { return Ok(None) };
        if h.kind & 0x10 != 0 {
            // SF3: 番号はバイトの場所
            let b = bytes(&mut self.f.lock().unwrap(), (self.smpl.0 + h.start as u64, ((h.end - h.start) as u64).min(self.smpl.1.saturating_sub(h.start as u64))))?;
            let (rate, ch) = lemonteavideo_media::audio::decode_memory(&b).map_err(|e| e.to_string())?;
            return Ok(Some(Sample::new(&h.name, if h.rate > 0 { h.rate as f64 } else { rate as f64 }, ch.into_iter().take(1).collect())));
        }
        let f = &mut *self.f.lock().unwrap();
        let n = ((h.end - h.start) as u64).min((self.smpl.1 / 2).saturating_sub(h.start as u64));
        let b = bytes(f, (self.smpl.0 + h.start as u64 * 2, n * 2))?;
        let mut d: Vec<f32> = b.chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0).collect();
        if let Some(s) = self.sm24 {
            let low = bytes(f, (s.0 + h.start as u64, n))?;
            d.iter_mut().zip(low).for_each(|(v, l)| *v += l as f32 / 8_388_608.0);
        }
        Ok(Some(Sample::new(&h.name, h.rate.max(1) as f64, vec![d])))
    }

    #[allow(clippy::too_many_arguments)]
    fn zone(&self, pg: &Gens, pm: &[RawMod], ig: &Gens, im: &[RawMod], h: &Shdr, sample: Arc<Sample>, keys: (u8, u8), vels: (u8, u8)) -> Zone {
        // 楽器の値（なければ決まりの値）+ 音色の値（足す）
        let val = |i: usize| ig.v[i].unwrap_or(default(i)) as f32 + pg.v[i].unwrap_or(0) as f32;
        let only = |i: usize| ig.v[i].unwrap_or(default(i)) as i64;
        let len = sample.len as i64;
        let packed = h.kind & 0x10 != 0;
        let (base, end) = if packed { (0, len) } else { (h.start as i64, h.end as i64) };
        let at = |abs: i64, fine: usize, coarse: usize| (abs - base + only(fine) + only(coarse) * 32768).clamp(0, len) as usize;
        let start = at(base, g::START, g::START_COARSE);
        let stop = at(end, g::END, g::END_COARSE);
        let (ls, le) = (at(h.loop_start as i64, g::LOOP_START, g::LOOP_START_COARSE), at(h.loop_end as i64, g::LOOP_END, g::LOOP_END_COARSE));
        let env = |b: usize| Env {
            delay: secs(val(b)),
            attack: secs(val(b + 1)),
            hold: secs(val(b + 2)),
            decay: secs(val(b + 3)),
            // 音量は cB で下げる量、ほかは 0.1% ずつ
            sustain: if b == g::AMP { 10f32.powf(-val(b + 4).clamp(0.0, 1440.0) / 200.0) } else { 1.0 - val(b + 4).clamp(0.0, 1000.0) / 1000.0 },
            release: secs(val(b + 5)),
            key_hold: 2f32.powf(-val(b + 6) / 1200.0),
            key_decay: 2f32.powf(-val(b + 7) / 1200.0),
        };
        let mut z = Zone::new(sample);
        (z.keys, z.vels, z.start, z.end) = (keys, vels, start, stop.max(start));
        z.looped = match only(g::MODES) & 3 {
            1 => LoopMode::Forward,
            3 => LoopMode::Sustain,
            _ => LoopMode::None,
        };
        (z.loop_start, z.loop_end) = (ls, le);
        let root = only(g::ROOT);
        z.root = if (0..128).contains(&root) { root as f32 } else if h.key < 128 { h.key as f32 } else { 60.0 };
        z.tune = val(g::COARSE) * 100.0 + val(g::FINE) + h.cents as f32;
        z.track = val(g::SCALE);
        // この値だけは、音源の機械が 0.4 倍で効かせていたので、それに合わせて作られている
        z.attenuation = val(g::ATTENUATION) / 10.0 * 0.4;
        z.pan = (val(g::PAN) / 500.0).clamp(-1.0, 1.0);
        z.amp = env(g::AMP);
        z.env = env(g::ENV);
        (z.env_pitch, z.env_cutoff) = (val(g::ENV_PITCH), val(g::ENV_CUTOFF));
        z.vibrato = Lfo { delay: secs(val(g::VIB_DELAY)), fade: 0.0, hz: hz(val(g::VIB_HZ)) };
        z.vibrato_depth = val(g::VIB_PITCH);
        z.lfo = Lfo { delay: secs(val(g::LFO_DELAY)), fade: 0.0, hz: hz(val(g::LFO_HZ)) };
        (z.lfo_pitch, z.lfo_cutoff, z.lfo_gain) = (val(g::LFO_PITCH), val(g::LFO_CUTOFF), val(g::LFO_GAIN) / 10.0);
        let fc = val(g::CUTOFF);
        z.resonance = val(g::Q) / 10.0;
        z.group = only(g::CLASS).max(0) as u32;
        // 決まりの動かし方。ファイルに同じ組のものがあれば、そちらの量に
        let mut mods: Vec<RawMod> = DEFAULTS.to_vec();
        for m in im {
            match mods.iter_mut().find(|o| (o.src, o.dest, o.by, o.trans) == (m.src, m.dest, m.by, m.trans)) {
                Some(o) => o.amount = m.amount,
                None => mods.push(*m),
            }
        }
        for m in pm {
            match mods.iter_mut().find(|o| (o.src, o.dest, o.by, o.trans) == (m.src, m.dest, m.by, m.trans)) {
                Some(o) => o.amount = o.amount.saturating_add(m.amount),
                None => mods.push(*m),
            }
        }
        z.mods = mods.iter().filter_map(convert).filter(|m| m.amount != 0.0).collect();
        if z.mods.iter().any(|m| matches!(m.to, To::Time(..))) {
            z.times = Some(Box::new([g::AMP, g::ENV].map(|b| std::array::from_fn(|i| val(b + if i == 4 { 5 } else { i })))));
        }
        z.env_convex = true;
        let moves = z.mods.iter().any(|m| matches!(m.to, To::Cutoff | To::EnvCutoff)) || z.env_cutoff != 0.0 || z.lfo_cutoff != 0.0;
        z.cutoff = (fc < 13500.0 || moves).then(|| hz(fc.clamp(1500.0, 13500.0)));
        z
    }
}

#[derive(Clone)]
struct Gens {
    v: [Option<i16>; g::COUNT],
    keys: (u8, u8),
    vels: (u8, u8),
}

impl Default for Gens {
    fn default() -> Self {
        Gens { v: [None; g::COUNT], keys: (0, 127), vels: (0, 127) }
    }
}

fn default(i: usize) -> i16 {
    match i {
        g::CUTOFF => 13500,
        g::LFO_DELAY | g::VIB_DELAY => -12000,
        i if (g::ENV..g::ENV + 4).contains(&i) || i == g::ENV + 5 => -12000,
        i if (g::AMP..g::AMP + 4).contains(&i) || i == g::AMP + 5 => -12000,
        g::KEYNUM => -1,
        g::SCALE => 100,
        g::ROOT => -1,
        _ => 0,
    }
}

/// 絶対のセント → Hz
fn hz(c: f32) -> f32 {
    8.1758 * 2f32.powf(c / 1200.0)
}

const fn m(src: u16, dest: u16, amount: i16, by: u16) -> RawMod {
    RawMod { src, dest, amount, by, trans: 0 }
}

/// 規格の、決まりの動かし方（響き・コーラスへの送りは、トラックのエフェクトで足すので入れない）
const DEFAULTS: [RawMod; 7] = [
    // 強さ → 音量
    m(0x0502, g::ATTENUATION as u16, 960, 0),
    // 強さ → フィルター
    m(0x0102, g::CUTOFF as u16, -2400, 0),
    // プレッシャー・モジュレーション → ビブラート
    m(0x000d, g::VIB_PITCH as u16, 50, 0),
    m(0x0081, g::VIB_PITCH as u16, 50, 0),
    // 音量・左右・表情
    m(0x0587, g::ATTENUATION as u16, 960, 0),
    m(0x028a, g::PAN as u16, 1000, 0),
    m(0x058b, g::ATTENUATION as u16, 960, 0),
];

fn source(s: u16) -> Option<From> {
    let i = (s & 127) as u8;
    if s & 0x80 != 0 {
        return Some(From::Cc(i));
    }
    Some(match i {
        0 => From::One,
        2 => From::Vel,
        3 => From::Key,
        10 | 13 => From::Pressure,
        14 => From::Bend,
        _ => return None,
    })
}

fn convert(m: &RawMod) -> Option<Mod> {
    let from = source(m.src)?;
    // ピッチベンドの幅で動かすもの（ベンド → 音程）は、ボイスの側で掛ける
    if from == From::Bend && m.by & 127 == 16 {
        return None;
    }
    let curve = |s: u16| match s >> 10 & 63 {
        1 => Curve::Concave,
        2 => Curve::Convex,
        3 => Curve::Switch,
        _ => Curve::Linear,
    };
    let by = if m.by == 0 { By::ONE } else { By { from: source(m.by)?, curve: curve(m.by), flip: m.by & 0x100 != 0, both: m.by & 0x200 != 0 } };
    let a = m.amount as f32;
    let time = |base: usize| (base..base + 6).position(|i| i == m.dest as usize && i != base + 4).map(|i| i.min(4) as u8);
    let (to, amount) = match m.dest as usize {
        g::ATTENUATION => (To::Attenuation, a / 10.0),
        g::CUTOFF => (To::Cutoff, a),
        g::PAN => (To::Pan, a / 1000.0),
        g::VIB_PITCH => (To::VibratoDepth, a),
        g::LFO_CUTOFF => (To::LfoCutoff, a),
        g::LFO_GAIN => (To::LfoGain, a / 10.0),
        g::Q => (To::Resonance, a / 10.0),
        g::FINE => (To::Pitch, a),
        g::COARSE => (To::Pitch, a * 100.0),
        g::ENV_CUTOFF => (To::EnvCutoff, a),
        g::ENV_PITCH => (To::EnvPitch, a),
        g::START => (To::Start, a),
        g::START_COARSE => (To::Start, a * 32768.0),
        _ => match (time(g::AMP), time(g::ENV)) {
            (Some(i), _) => (To::Time(0, i), a),
            (_, Some(i)) => (To::Time(1, i), a),
            _ => return None,
        },
    };
    Some(Mod { from, curve: curve(m.src), flip: m.src & 0x100 != 0, both: m.src & 0x200 != 0, by, to, amount })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::super::voice::tests::{RATE, off, on, pitch, play};
    use super::*;
    use crate::event::Kind;
    use crate::sampler::Sampler;

    fn chunk(id: &[u8; 4], d: Vec<u8>) -> Vec<u8> {
        let mut v = id.to_vec();
        v.extend((d.len() as u32).to_le_bytes());
        v.extend(&d);
        if d.len() % 2 == 1 {
            v.push(0);
        }
        v
    }

    fn name(s: &str) -> Vec<u8> {
        let mut v = s.as_bytes().to_vec();
        v.resize(20, 0);
        v
    }

    fn words(v: &[u16]) -> Vec<u8> {
        v.iter().flat_map(|x| x.to_le_bytes()).collect()
    }

    /// 小さな SoundFont: 1 つの音色（440 Hz のくり返しの波。下の半分は左、上は右で、上には音量の動き）と、ドラム
    pub(crate) fn small(packed: Option<Vec<u8>>) -> Vec<u8> {
        let wave: Vec<u8> = (0..1000 + 46).flat_map(|i| (((2.0 * std::f64::consts::PI * i as f64 / 100.0).sin() * 16000.0) as i16).to_le_bytes()).collect();
        let (smpl, end, ls, le, kind) = match packed {
            Some(v) => { let n = v.len() as u32; (v, n, 100u32, 900u32, 0x11u16) }
            None => (wave, 1000, 100, 900, 1),
        };
        let shdr = |n: &str| {
            let mut v = name(n);
            for x in [0u32, end, ls, le, 44000] {
                v.extend(x.to_le_bytes());
            }
            v.extend([69u8, 0]);
            v.extend(words(&[0, kind]));
            v
        };
        let head = |n: &str, preset: u16, bank: u16, bag: u16| {
            let mut v = name(n);
            v.extend(words(&[preset, bank, bag]));
            v.extend([0; 12]);
            v
        };
        let inst = |n: &str, bag: u16| [name(n), words(&[bag])].concat();
        let range = |a: u16, b: u16| a | b << 8;
        // 楽器 0: 全体（減る時間）+ 2 つの範囲。楽器 1: ドラム（くり返さない）
        let igen: Vec<u16> = [
            [38, (-2400i16) as u16],
            [43, range(0, 63)], [17, (-500i16) as u16], [54, 1], [53, 0],
            [43, range(64, 127)], [17, 500], [54, 1], [48, 100], [53, 0],
            [58, 60], [53, 0],
            [0, 0],
        ]
        .concat();
        let pdta = [
            chunk(b"phdr", [head("Test", 5, 0, 0), head("Kit", 0, 128, 1), head("EOP", 0, 0, 2)].concat()),
            chunk(b"pbag", words(&[0, 0, 2, 0, 3, 0])),
            chunk(b"pmod", vec![0; 10]),
            // 音色 5: 半音 12 上げる（楽器の値に足される）
            chunk(b"pgen", words(&[51, 12, 41, 0, 41, 1, 0, 0])),
            chunk(b"inst", [inst("i0", 0), inst("i1", 3), inst("EOI", 4)].concat()),
            chunk(b"ibag", words(&[0, 0, 1, 0, 5, 0, 10, 0, 12, 0])),
            chunk(b"imod", vec![0; 10]),
            chunk(b"igen", words(&igen)),
            chunk(b"shdr", [shdr("s"), shdr("EOS")].concat()),
        ]
        .concat();
        let list = |k: &[u8; 4], d: Vec<u8>| chunk(b"LIST", [k.to_vec(), d].concat());
        chunk(b"RIFF", [b"sfbk".to_vec(), list(b"INFO", vec![]), list(b"sdta", chunk(b"smpl", smpl)), list(b"pdta", pdta)].concat())
    }

    #[test]
    fn soundfonts_are_read_and_played() {
        let p = std::env::temp_dir().join(format!("ltv-sf2-{}.sf2", std::process::id()));
        std::fs::write(&p, small(None)).unwrap();
        let v = super::super::presets(&p).unwrap();
        assert_eq!(v.iter().map(|x| (x.bank, x.program, x.name.as_str(), x.drums)).collect::<Vec<_>>(), [(0, 5, "Test", false), (128, 0, "Kit", true)]);
        let i = super::super::load(&p, 0, 5).unwrap();
        assert_eq!((i.zones.len(), i.zones[0].keys, i.zones[1].keys, i.zones[0].pan, i.zones[0].tune), (2, (0, 63), (64, 127), -1.0, 1200.0));
        assert!((i.zones[0].amp.release - 0.25).abs() < 1e-6 && (i.zones[1].attenuation - 4.0).abs() < 1e-6);
        // 音色が 1 オクターブ上げるので、A3 を弾くと 440 Hz。左だけから
        let out = play(&mut Sampler::new(i.clone(), RATE), &[(0.0, on(57, 1.0)), (0.5, off(57))], 1.0);
        let (hz, rms) = pitch(&out[0][4800..20000]);
        assert!((hz - 440.0).abs() < 0.1 && (rms - 0.3453).abs() < 0.003, "{hz} {rms}");
        assert!(pitch(&out[1][4800..20000]).1 < 1e-9);
        // 弱く弾くと、音は小さく、フィルターで丸くなる
        let soft = play(&mut Sampler::new(i, RATE), &[(0.0, on(57, 0.5)), (0.0, Kind::Cc { cc: 1, value: 0.0 })], 0.5);
        assert!((rms / pitch(&soft[0][4800..20000]).1 - 4.0).abs() < 0.1);
        // ドラム: 番号がなければ 0 番
        let k = super::super::load(&p, 128, 40).unwrap();
        assert_eq!((k.name.as_str(), k.zones[0].looped, k.zones[0].root), ("Kit", LoopMode::None, 60.0));
        assert!(super::super::load(&p, 0, 99).is_err());
        // 壊れていても落ちない
        let whole = small(None);
        for n in (0..whole.len()).step_by(37) {
            std::fs::write(&p, &whole[..n]).unwrap();
            if let Ok(f) = File::open(&p) {
                let _ = f.presets();
                let _ = f.inst(0, 5);
            }
        }
        let _ = std::fs::remove_file(&p);
    }

    /// ファイルに書いてある、弾き方で動かす決まり: 強さでフィルターの動きの深さと、離したあとの長さを変える
    #[test]
    fn modulators_shape_the_filter_and_the_times() {
        let p = std::env::temp_dir().join(format!("ltv-sf2-mod-{}.sf2", std::process::id()));
        std::fs::write(&p, small(None)).unwrap();
        let mut f = File::open(&p).unwrap();
        // 楽器の全体の設定に: フィルターは 82 Hz。決まりの「強さ → 音量・フィルター」は切る
        f.igen[0] = (g::CUTOFF as u16, 4000);
        f.imod = vec![m(0x0502, g::ATTENUATION as u16, 0, 0), m(0x0102, g::CUTOFF as u16, 0, 0), m(0x0002, g::ENV_CUTOFF as u16, 5000, 0), m(0x0002, g::AMP as u16 + 5, 24000, 0x0203), m(0x0002, g::ENV as u16 + 5, 24000, 0x0203)];
        f.ibag.iter_mut().skip(1).for_each(|b| b.1 = 5);
        let i = f.inst(0, 5).unwrap();
        let z = &i.zones[0];
        assert!(z.mods.iter().all(|m| !m.still()) && z.still.iter().any(|m| m.to == To::Time(0, 4)) && z.cutoff.is_some());
        let level = |vel: f32| pitch(&play(&mut Sampler::new(i.clone(), RATE), &[(0.0, on(57, vel))], 0.5)[0][4800..20000]).1;
        let (soft, loud) = (level(0.1), level(1.0));
        assert!((loud - 0.345).abs() < 0.02 && soft < loud * 0.1, "{soft} {loud}");
        // 離したあと（音量と、フィルターの動きの両方）: 24000 x 強さ x 鍵 (-1〜1) が、決まりの -12000 に足される。真ん中より低い鍵では短く、高い鍵では長くなる
        let rest = |key: u8| { let o = play(&mut Sampler::new(i.clone(), RATE), &[(0.0, on(key, 1.0)), (0.25, off(key))], 0.6); o.iter().map(|c| pitch(&c[16800..19200]).1).fold(0.0, f64::max) };
        assert!(rest(57) < 1e-6 && rest(95) > 1e-3, "{} {}", rest(57), rest(95));
        let _ = std::fs::remove_file(&p);
    }

    /// SF3: サンプルが Ogg Vorbis
    #[test]
    fn packed_soundfonts_are_read() {
        let d = std::env::temp_dir();
        let (o, p) = (d.join(format!("ltv-sf3-{}.ogg", std::process::id())), d.join(format!("ltv-sf3-{}.sf3", std::process::id())));
        let ok = std::process::Command::new(lemonteavideo_media::builder::find_ffmpeg()).args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i", "aevalsrc=0.5*sin(2*PI*440*t):s=44000:d=0.05", "-c:a", "libvorbis", "-q:a", "8"]).arg(&o).status().unwrap().success();
        assert!(ok);
        std::fs::write(&p, small(Some(std::fs::read(&o).unwrap()))).unwrap();
        let i = super::super::load(&p, 0, 5).unwrap();
        // 頭はずれない（くり返す所の番号が合わなくなる）
        let s = &i.zones[0].sample;
        assert!(s.len >= 2000 && (s.data[0][super::super::PAD + 425] - 0.5).abs() < 0.01, "{} {}", s.len, s.data[0][super::super::PAD + 425]);
        let out = play(&mut Sampler::new(i, RATE), &[(0.0, on(57, 1.0))], 0.5);
        let hz = pitch(&out[0][4800..20000]).0;
        assert!((hz - 440.0).abs() < 0.5, "{hz}");
        let _ = (std::fs::remove_file(&o), std::fs::remove_file(&p));
    }
}
