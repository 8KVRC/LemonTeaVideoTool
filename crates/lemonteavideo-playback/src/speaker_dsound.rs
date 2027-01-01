//! 古い Windows 向けの版 (docs/LEGACY.md) の、時計の分かる再生: DirectSound。`speaker` の `wasapi` の代わりに入る
use super::*;
use cpal::{Buffer, guid_of, raise_priority};
use std::sync::mpsc::Sender;
use std::time::Duration;

const RATE: u32 = 48_000;
const CHANNELS: u16 = 2;
/// 輪の長さと、先に書いておく長さ (フレーム)。遅れは時計で差し引くが、鍵盤で弾くときのために短くする
const RING: u32 = RATE / 5;
const AHEAD: u32 = RATE * 60 / 1000;

pub fn rate(_: &str) -> Result<u32, String> {
    Ok(RATE)
}

/// 機器の番号 (None は既定の機器)。`input_dsound` の `device` と同じ
fn device(id: &str) -> Result<Option<[u8; 16]>, String> {
    match crate::output::usual(id, false) {
        "" => Ok(None),
        d => guid_of(d).map(Some).ok_or_else(|| tr!("出力デバイスがありません").into()),
    }
}

pub fn run(id: &str, source: Source, state: &Arc<State>, tx: &Sender<Result<u32, String>>) {
    let (from, len) = if let Source::Sound(s, f, _) = &source { (*f, s.len() as f64) } else { (0, f64::INFINITY) };
    let frame = CHANNELS as u32 * 2;
    let opened = giver(source, RATE, CHANNELS as usize, state.clone()).and_then(|g| Ok((g, Buffer::open(device(id)?, CHANNELS, RATE, RING * frame)?)));
    let (mut give, out) = match opened {
        Ok(o) => o,
        Err(e) => {
            let _ = tx.send(Err(e));
            return;
        }
    };
    raise_priority();
    let mut buf: Vec<f32> = Vec::new();
    // 書いたフレームの数と、鳴ったフレームの数 (輪の位置から、一回りを数えて)、追い越されて空いた数
    let mut shift = 0u64;
    let (mut written, mut played, mut last, mut zero) = (0u64, 0u64, 0u32, Zero::default());
    let mut near: std::collections::VecDeque<(i64, i64)> = Default::default();
    let mut moved = std::time::Instant::now();
    let mut told = Some(tx);
    while !state.quit.load(Acquire) {
        let at = lemonteavideo_media::clock::ticks();
        let pos = if told.is_some() { Ok((0, 0)) } else { out.position() };
        let Ok((pos, safe)) = pos else {
            state.dead.store(true, Relaxed);
            break;
        };
        let (pos, safe) = (pos / frame, safe / frame);
        let step = (pos + RING - last) % RING;
        if step > 0 {
            moved = std::time::Instant::now();
        } else if moved.elapsed() > Duration::from_secs(2) {
            // 機器を外すと、エラーにならずに、位置が止まるだけのことがある
            state.dead.store(true, Relaxed);
            break;
        }
        played += step as u64;
        last = pos;
        // 遅れて追い越されたら、書ける所 (鳴っている所の少し先) から書き直す。その分だけ、音は後ろにずれる
        if played > written {
            let next = played + ((safe + RING - pos) % RING) as u64;
            shift += next - written;
            written = next;
            near.clear();
        }
        let want = AHEAD as u64 - (written - played).min(AHEAD as u64);
        if want >= RATE as u64 / 200 {
            buf.clear();
            buf.resize(want as usize * CHANNELS as usize, 0.0);
            give(&mut buf);
            let r = out.write((written % RING as u64) as u32 * frame, want as u32 * frame, |i| (buf[i].clamp(-1.0, 1.0) * 32767.0).round() as i16);
            written += want;
            if r.is_err() {
                state.dead.store(true, Relaxed);
                break;
            }
        }
        if let Some(tx) = told.take() {
            if let Err(e) = out.play() {
                let _ = tx.send(Err(e));
                return;
            }
            let _ = tx.send(Ok(RATE));
        } else if played > 0 {
            let f = played as f64 - shift as f64 + from as f64;
            // 鳴っている位置は、機器によっては 10 ms ごとにしか進まない。遅れて見えることはあっても、先に見えることはないので、
            // この 0.5 秒でいちばん早いものを使う
            near.push_back((at, at - (f / RATE as f64 * 1e7).round() as i64));
            while near.front().is_some_and(|x| x.0 < at - 5_000_000) {
                near.pop_front();
            }
            if let Some(z) = near.iter().map(|x| x.1).min() {
                tell(state, &mut zero, z);
            }
            if f >= len {
                state.done.store(true, Relaxed);
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}
