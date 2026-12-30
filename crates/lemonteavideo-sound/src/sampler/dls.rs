//! DLS（`.dls`）。Windows に入っている音源のデータ（`gm.dls`）もこの形式。

use super::sf2::{bytes, chunks, riff};
use super::{By, Curve, From, Inst, Lfo, LoopMode, Mod, Preset, Sample, To, Zone};
use crate::Result;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

pub struct File {
    f: Mutex<std::fs::File>,
    insts: Vec<Instrument>,
    /// 波形の場所（`ptbl` の順）
    waves: Vec<(u64, u64)>,
}

struct Instrument {
    name: String,
    bank: u16,
    program: u16,
    drums: bool,
    regions: Vec<Region>,
    /// 全部の範囲に効く動き
    art: Vec<Connection>,
}

struct Region {
    keys: (u8, u8),
    vels: (u8, u8),
    group: u32,
    sample: Option<Wsmp>,
    wave: usize,
    art: Vec<Connection>,
}

/// 高さとくり返しの設定
#[derive(Clone, Copy, Debug)]
struct Wsmp {
    key: u16,
    cents: i16,
    /// 小さくする量（1/655360 dB）
    gain: i32,
    looped: Option<(u32, u32, u32)>,
}

#[derive(Clone, Copy, Debug)]
struct Connection {
    source: u16,
    control: u16,
    dest: u16,
    transform: u16,
    scale: i32,
}

fn u16s(b: &[u8], i: usize) -> u16 {
    b.get(i..i + 2).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]))
}
fn u32s(b: &[u8], i: usize) -> u32 {
    b.get(i..i + 4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn wsmp(b: &[u8]) -> Wsmp {
    let head = u32s(b, 0).max(20) as usize;
    let looped = (u32s(b, 16) > 0 && b.len() >= head + 16).then(|| (u32s(b, head + 4), u32s(b, head + 8), u32s(b, head + 12)));
    Wsmp { key: u16s(b, 4), cents: u16s(b, 6) as i16, gain: u32s(b, 8) as i32, looped }
}

fn art(b: &[u8]) -> Vec<Connection> {
    let head = u32s(b, 0).max(8) as usize;
    let n = u32s(b, 4) as usize;
    b.get(head..).unwrap_or(&[]).chunks_exact(12).take(n).map(|c| Connection { source: u16s(c, 0), control: u16s(c, 2), dest: u16s(c, 4), transform: u16s(c, 6), scale: u32s(c, 8) as i32 }).collect()
}

impl File {
    pub fn open(path: &Path) -> Result<File> {
        let mut f = std::fs::File::open(path).map_err(|e| tf!("{} を開けません: {e}", path.display()))?;
        let (at, end) = riff(&mut f, b"DLS ")?;
        let mut insts = Vec::new();
        let mut table = Vec::new();
        let mut pool = None;
        for (id, a, n) in chunks(&mut f, at, end)? {
            match &id {
                b"ptbl" => {
                    let b = bytes(&mut f, (a, n))?;
                    let head = u32s(&b, 0).max(8) as usize;
                    table = b.get(head..).unwrap_or(&[]).chunks_exact(4).take(u32s(&b, 4) as usize).map(|c| u32s(c, 0) as u64).collect::<Vec<_>>();
                }
                b"LIST" if n >= 4 => match bytes(&mut f, (a, 4))?.as_slice() {
                    b"lins" => {
                        for (id, x, m) in chunks(&mut f, a + 4, a + n)? {
                            if &id == b"LIST" && m >= 4 && bytes(&mut f, (x, 4))? == b"ins " {
                                insts.push(instrument(&mut f, x + 4, x + m)?);
                            }
                        }
                    }
                    b"wvpl" => pool = Some((a + 4, a + n)),
                    _ => {}
                },
                _ => {}
            }
        }
        let (pa, pe) = pool.ok_or(tr!("音色のファイルが壊れているか、違う形式です"))?;
        let mut waves = Vec::new();
        for off in table {
            let mut h = bytes(&mut f, (pa + off.min(pe - pa), 8.min(pe - pa - off.min(pe - pa))))?;
            h.resize(8, 0);
            waves.push((pa + off + 8, (u32s(&h, 4) as u64).min(pe.saturating_sub(pa + off + 8))));
        }
        Ok(File { f: Mutex::new(f), insts, waves })
    }

    pub fn presets(&self) -> Vec<Preset> {
        let mut v: Vec<Preset> = self.insts.iter().map(|i| Preset { bank: if i.drums { 128 } else { i.bank }, program: i.program, name: i.name.clone(), drums: i.drums }).collect();
        v.sort_by_key(|p| (p.drums, p.bank, p.program));
        v
    }

    pub fn inst(&self, bank: u16, program: u16) -> Result<Arc<Inst>> {
        let drums = bank == 128;
        let find = |b: u16, p: u16| self.insts.iter().find(|i| i.drums == drums && (drums || i.bank == b) && i.program == p);
        let i = find(bank, program).or_else(|| find(0, if drums { 0 } else { program })).ok_or_else(|| tf!("音色 {bank}:{program} が、ファイルの中にありません"))?;
        let mut zones = Vec::new();
        let mut cache: HashMap<usize, Option<(Arc<Sample>, Option<Wsmp>)>> = HashMap::new();
        for r in &i.regions {
            let w = match cache.get(&r.wave) {
                Some(w) => w.clone(),
                None => {
                    let w = self.wave(r.wave)?;
                    cache.insert(r.wave, w.clone());
                    w
                }
            };
            let Some((sample, own)) = w else { continue };
            zones.push(zone(i, r, sample, r.sample.or(own)));
        }
        Ok(Arc::new(Inst::new(&i.name, zones)))
    }

    fn wave(&self, i: usize) -> Result<Option<(Arc<Sample>, Option<Wsmp>)>> {
        let Some(&(a, n)) = self.waves.get(i).filter(|w| w.1 >= 4) else { return Ok(None) };
        let f = &mut *self.f.lock().unwrap();
        let (mut fmt, mut data, mut ws, mut name) = (Vec::new(), None, None, String::new());
        for (id, x, m) in chunks(f, a + 4, a + n)? {
            match &id {
                b"fmt " => fmt = bytes(f, (x, m))?,
                b"data" => data = Some((x, m)),
                b"wsmp" => ws = Some(wsmp(&bytes(f, (x, m))?)),
                b"LIST" => name = info_name(f, x, m)?.unwrap_or(name),
                _ => {}
            }
        }
        let Some(d) = data else { return Ok(None) };
        let (ch, rate, bits) = (u16s(&fmt, 2).max(1) as usize, u32s(&fmt, 4).max(1), u16s(&fmt, 14));
        let raw = bytes(f, d)?;
        let v: Vec<f32> = match bits {
            8 => raw.iter().map(|b| (*b as f32 - 128.0) / 128.0).collect(),
            16 => raw.chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0).collect(),
            24 => raw.chunks_exact(3).map(|c| (i32::from_le_bytes([0, c[0], c[1], c[2]]) >> 8) as f32 / 8_388_608.0).collect(),
            _ => return Ok(None),
        };
        let channels = (0..ch.min(2)).map(|c| v.iter().skip(c).step_by(ch).copied().collect()).collect();
        Ok(Some((Arc::new(Sample::new(&name, rate as f64, channels)), ws)))
    }
}

/// 情報のかたまり（INFO）の中の名前
fn info_name(f: &mut std::fs::File, a: u64, n: u64) -> Result<Option<String>> {
    if n < 4 || bytes(f, (a, 4))? != b"INFO" {
        return Ok(None);
    }
    for (id, x, m) in chunks(f, a + 4, a + n)? {
        if &id == b"INAM" {
            let b = bytes(f, (x, m.min(256)))?;
            return Ok(Some(String::from_utf8_lossy(b.split(|c| *c == 0).next().unwrap_or(&[])).trim().to_string()));
        }
    }
    Ok(None)
}

fn instrument(f: &mut std::fs::File, a: u64, end: u64) -> Result<Instrument> {
    let mut i = Instrument { name: String::new(), bank: 0, program: 0, drums: false, regions: Vec::new(), art: Vec::new() };
    for (id, x, m) in chunks(f, a, end)? {
        match &id {
            b"insh" => {
                let b = bytes(f, (x, m))?;
                let bank = u32s(&b, 4);
                i.drums = bank & 0x8000_0000 != 0;
                // 上の番号（CC0）を主に
                i.bank = (bank >> 8 & 127) as u16 | ((bank & 127) as u16) << 8;
                i.program = (u32s(&b, 8) & 127) as u16;
            }
            b"LIST" if m >= 4 => match bytes(f, (x, 4))?.as_slice() {
                b"lrgn" => {
                    for (id, y, k) in chunks(f, x + 4, x + m)? {
                        if &id == b"LIST" && k >= 4 && [b"rgn ", b"rgn2"].iter().any(|t| bytes(f, (y, 4)).is_ok_and(|b| b == *t)) {
                            i.regions.push(region(f, y + 4, y + k)?);
                        }
                    }
                }
                b"lart" | b"lar2" => i.art.extend(articulation(f, x + 4, x + m)?),
                b"INFO" => i.name = info_name(f, x, m)?.unwrap_or_default(),
                _ => {}
            },
            _ => {}
        }
    }
    Ok(i)
}

fn articulation(f: &mut std::fs::File, a: u64, end: u64) -> Result<Vec<Connection>> {
    let mut v = Vec::new();
    for (id, x, m) in chunks(f, a, end)? {
        if &id == b"art1" || &id == b"art2" {
            v.extend(art(&bytes(f, (x, m))?));
        }
    }
    Ok(v)
}

fn region(f: &mut std::fs::File, a: u64, end: u64) -> Result<Region> {
    let mut r = Region { keys: (0, 127), vels: (0, 127), group: 0, sample: None, wave: usize::MAX, art: Vec::new() };
    for (id, x, m) in chunks(f, a, end)? {
        match &id {
            b"rgnh" => {
                let b = bytes(f, (x, m))?;
                r.keys = (u16s(&b, 0).min(127) as u8, u16s(&b, 2).min(127) as u8);
                r.vels = (u16s(&b, 4).min(127) as u8, u16s(&b, 6).min(127) as u8);
                // 0〜0 は、決めていないものとして全部に
                if r.vels == (0, 0) {
                    r.vels = (0, 127);
                }
                r.group = u16s(&b, 10) as u32;
            }
            b"wsmp" => r.sample = Some(wsmp(&bytes(f, (x, m))?)),
            b"wlnk" => r.wave = u32s(&bytes(f, (x, m))?, 8) as usize,
            b"LIST" if m >= 4 && [&b"lart"[..], b"lar2"].contains(&bytes(f, (x, 4))?.as_slice()) => r.art = articulation(f, x + 4, x + m)?,
            _ => {}
        }
    }
    Ok(r)
}

fn zone(i: &Instrument, r: &Region, sample: Arc<Sample>, ws: Option<Wsmp>) -> Zone {
    let mut z = Zone::new(sample);
    (z.keys, z.vels) = (r.keys, r.vels);
    if let Some(w) = ws {
        z.root = w.key.min(127) as f32;
        z.tune = w.cents as f32;
        z.attenuation = -(w.gain as f32 / 655_360.0);
        if let Some((kind, start, len)) = w.looped.filter(|l| l.2 > 1 && (l.1 + l.2) as usize <= z.sample.len) {
            z.looped = if kind == 1 { LoopMode::Sustain } else { LoopMode::Forward };
            (z.loop_start, z.loop_end) = (start as usize, (start + len) as usize);
        }
    }
    // 楽器の中の同じ組だけで止め合う
    z.group = r.group;
    // DLS の決まり: 強さは 2 乗、ビブラートは CC1 で
    z.fall_db = 96.0;
    z.mods.push(Mod { from: From::Vel, curve: Curve::Concave, flip: true, both: false, by: By::ONE, to: To::Attenuation, amount: 96.0 });
    z.mods.push(Mod { from: From::Cc(7), curve: Curve::Concave, flip: true, both: false, by: By::ONE, to: To::Attenuation, amount: 96.0 });
    z.mods.push(Mod { from: From::Cc(11), curve: Curve::Concave, flip: true, both: false, by: By::ONE, to: To::Attenuation, amount: 96.0 });
    z.mods.push(Mod { from: From::Cc(10), curve: Curve::Linear, flip: false, both: true, by: By::ONE, to: To::Pan, amount: 1.0 });
    z.lfo = Lfo { delay: 0.01, fade: 0.0, hz: 5.0 };
    z.vibrato = z.lfo;
    let own = if r.art.is_empty() { &i.art } else { &r.art };
    let mut cutoff = None;
    // 時間は 65536 x タイムセント（最小の値は 0 秒）
    let time = |s: i32| if s == i32::MIN { 0.0 } else { 2f32.powf(s as f32 / 65536.0 / 1200.0).min(200.0) };
    let cents = |s: i32| s as f32 / 65536.0;
    for c in own {
        // 上の桁は、元の値を逆さ・両側にする印（DLS2）
        let flip = c.transform & 0x8000 != 0;
        let both = c.transform & 0x4000 != 0;
        let from = match c.source {
            0 => Some(From::One),
            2 => Some(From::Vel),
            3 => Some(From::Key),
            6 => Some(From::Bend),
            7 | 8 => Some(From::Pressure),
            x @ 0x80..=0xff => Some(From::Cc((x - 0x80) as u8)),
            _ => None,
        };
        let plain = c.source == 0 && c.control == 0;
        match (c.source, c.dest) {
            // 音量の動き（EG1）
            (0, 0x206) => z.amp.attack = time(c.scale),
            (0, 0x207) => z.amp.decay = time(c.scale),
            (0, 0x209) => z.amp.release = time(c.scale),
            (0, 0x20a) => z.amp.sustain = sustain(c.scale, true),
            (0, 0x20b) => z.amp.delay = time(c.scale),
            (0, 0x20c) => z.amp.hold = time(c.scale),
            // 鍵が高いほど早く減る（鍵 128 個分での動き）
            (3, 0x207) => z.amp.key_decay = 2f32.powf(cents(c.scale) / 1200.0 / 128.0),
            (3, 0x20c) => z.amp.key_hold = 2f32.powf(cents(c.scale) / 1200.0 / 128.0),
            // もう 1 つの動き（EG2）
            (0, 0x30a) => z.env.attack = time(c.scale),
            (0, 0x30b) => z.env.decay = time(c.scale),
            (0, 0x30d) => z.env.release = time(c.scale),
            (0, 0x30e) => z.env.sustain = sustain(c.scale, false),
            (0, 0x30f) => z.env.delay = time(c.scale),
            (0, 0x310) => z.env.hold = time(c.scale),
            (3, 0x30b) => z.env.key_decay = 2f32.powf(cents(c.scale) / 1200.0 / 128.0),
            // LFO（周波数は、絶対のセント）
            (0, 0x104) => z.lfo.hz = 8.1758 * 2f32.powf((cents(c.scale)) / 1200.0),
            (0, 0x105) => z.lfo.delay = time(c.scale),
            (0, 0x114) => z.vibrato.hz = 8.1758 * 2f32.powf((cents(c.scale)) / 1200.0),
            (0, 0x115) => z.vibrato.delay = time(c.scale),
            // 音程・音量・左右・フィルター
            (0, 0x3) if plain => z.tune += cents(c.scale),
            (0, 0x4) if plain => z.pan = (c.scale as f32 / 65536.0 / 500.0).clamp(-1.0, 1.0),
            (0, 0x1) if plain => z.attenuation -= c.scale as f32 / 655_360.0,
            (0, 0x500) if plain => cutoff = Some(cents(c.scale)),
            (0, 0x501) if plain => z.resonance = c.scale as f32 / 655_360.0,
            (3, 0x3) => z.track = cents(c.scale) / 128.0,
            (5, 0x3) => z.env_pitch = cents(c.scale),
            (5, 0x500) => z.env_cutoff = cents(c.scale),
            (1, 0x3) if c.control == 0 => z.lfo_pitch = cents(c.scale),
            (1, 0x1) if c.control == 0 => z.lfo_gain = c.scale as f32 / 655_360.0,
            (1, 0x500) if c.control == 0 => z.lfo_cutoff = cents(c.scale),
            (9, 0x3) if c.control == 0 => z.vibrato_depth = cents(c.scale),
            // CC1・プレッシャーで深くなるビブラート
            (1 | 9, 0x3) => {
                let by = match c.control {
                    7 | 8 => From::Pressure,
                    x @ 0x80..=0xff => From::Cc((x - 0x80) as u8),
                    _ => continue,
                };
                if c.source == 1 {
                    z.vibrato = z.lfo;
                }
                z.mods.push(Mod { from: by, curve: Curve::Linear, flip: false, both: false, by: By::ONE, to: To::VibratoDepth, amount: cents(c.scale) });
            }
            // 強さ → フィルターなど。決まりの動かし方と同じものは、足さない
            (_, 0x500) => {
                if let Some(from) = from {
                    z.mods.push(Mod { from, curve: Curve::Linear, flip, both, by: By::ONE, to: To::Cutoff, amount: cents(c.scale) });
                }
            }
            _ => {}
        }
    }
    // 鍵ごとの長さは、DLS では鍵 0 から、ここでは鍵 60 から数える
    for e in [&mut z.amp, &mut z.env] {
        e.decay *= e.key_decay.powf(60.0);
        e.hold *= e.key_hold.powf(60.0);
    }
    let moves = z.env_cutoff != 0.0 || z.lfo_cutoff != 0.0 || z.mods.iter().any(|m| m.to == To::Cutoff);
    z.cutoff = cutoff.or(moves.then_some(13500.0)).filter(|c| *c < 13500.0 || moves).map(|c| 8.1758 * 2f32.powf(c.clamp(1500.0, 13500.0) / 1200.0));
    z
}

/// 保つ高さ（65536 x 0.1%）。音量の側は、割合を dB の下がり方にして読む
fn sustain(s: i32, loud: bool) -> f32 {
    let p = (s as f32 / 65536.0 / 1000.0).clamp(0.0, 1.0);
    if loud { if p <= 0.0 { 0.0 } else { 10f32.powf(-96.0 * (1.0 - p) / 20.0) } } else { p }
}

#[cfg(test)]
mod tests {
    use super::super::voice::tests::{RATE, off, on, pitch, play};
    use super::*;
    use crate::sampler::Sampler;

    /// OS の音源のデータ（あるときだけ）: 全部の音色が読めて、音階が合っている
    #[test]
    fn the_sounds_of_the_system_are_in_tune() {
        let Some(p) = lemonteavideo_plugin::gm::system() else { return };
        let f = File::open(&p).unwrap();
        let v = f.presets();
        assert!(v.iter().filter(|x| x.bank == 0).count() >= 128 && v.iter().any(|x| x.drums), "{}", v.len());
        // 笛・クラリネット・オルガン・ノコギリ波: 高さが分かりやすいもの
        for (program, name) in [(73, "flute"), (71, "clarinet"), (81, "saw"), (52, "choir")] {
            let i = f.inst(0, program).unwrap();
            assert!(!i.zones.is_empty(), "{name}");
            for key in [57, 69] {
                let out = play(&mut Sampler::new(i.clone(), RATE), &[(0.0, on(key, 0.9)), (1.4, off(key))], 1.5);
                let x = &out[0][14400..62400];
                let hz = autocorrelation(x);
                let want = 440.0 * 2f64.powf((key as f64 - 69.0) / 12.0);
                let cents = 1200.0 * (hz / want).log2();
                assert!(cents.abs() < 25.0 && pitch(x).1 > 0.005, "{} {key}: {hz} Hz ({cents} セント)", i.name);
            }
        }
        // ドラム: 鍵ごとに鳴って、消える
        let d = f.inst(128, 0).unwrap();
        let mut s = Sampler::new(d, RATE);
        let out = play(&mut s, &[(0.0, on(36, 1.0)), (0.1, off(36)), (0.5, on(42, 1.0)), (0.6, off(42))], 3.0);
        assert!(pitch(&out[0][..9600]).1 > 0.01 && pitch(&out[0][24000..28000]).1 > 0.001 && pitch(&out[0][130_000..]).1 < 1e-4);
    }

    /// 一番よく似る周期から、高さ
    fn autocorrelation(x: &[f64]) -> f64 {
        let n = 8192.min(x.len() / 2);
        let score = |lag: usize| (0..n).map(|i| x[i] * x[i + lag]).sum::<f64>() / ((0..n).map(|i| x[i] * x[i]).sum::<f64>() * (0..n).map(|i| x[i + lag] * x[i + lag]).sum::<f64>()).sqrt();
        let (a, b) = ((RATE / 1000.0) as usize, (RATE / 100.0) as usize);
        let v: Vec<f64> = (a..=b).map(score).collect();
        let top = v.iter().copied().fold(f64::MIN, f64::max);
        // 倍の周期ではなく、はじめの山
        let i = (1..v.len() - 1).find(|i| v[*i] > top - 0.03 && v[*i] >= v[i - 1] && v[*i] >= v[i + 1]).unwrap_or(1);
        let d = (v[i - 1] - v[i + 1]) / (2.0 * (v[i - 1] - 2.0 * v[i] + v[i + 1]));
        RATE / (a as f64 + i as f64 + d)
    }
}
