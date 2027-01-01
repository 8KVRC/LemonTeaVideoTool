//! 古い Windows 向けの版 (docs/LEGACY.md) の録音: DirectSound。`input` の `wasapi` の代わりに入る。
//!
//! 排他モードはないので、いつもほかのアプリと一緒に使う形になる。Windows のミキサーが、頼んだ形式に直して渡す
//! (機器がその形式で録れるときは、そのままのビット)。
use super::*;
use cpal::{Capture, guid_of, raise_priority};
use std::sync::mpsc::Sender;
use std::time::Duration;

/// 試す形式 (上のものから)。2000・XP のミキサーは、96 kHz・24-bit まで扱える
const TRY: [(u32, u16); 6] = [(96000, 24), (48000, 24), (44100, 24), (96000, 16), (48000, 16), (44100, 16)];

/// 機器の番号 (None は既定の機器)。試験のときは、環境変数で決めた機器だけにする (`output::usual`)。知らない番号を、既定の機器にはしない
fn device(id: &str) -> Result<Option<[u8; 16]>, String> {
    match crate::output::usual(id, true) {
        "" => Ok(None),
        d => guid_of(d).map(Some).ok_or_else(|| tr!("入力デバイスがありません").into()),
    }
}

fn open(id: &str, f: Format) -> Result<Capture, String> {
    Capture::open(device(id)?, f.rate, f.channels, f.bits, f.float)
}

pub fn support(id: &str) -> Result<Support, String> {
    let (mut list, mut last) = (Vec::new(), String::new());
    for channels in [2, 1] {
        for (rate, bits) in TRY {
            let f = Format { rate, channels, bits, float: false };
            match open(id, f) {
                Ok(_) => list.push(f),
                Err(e) => last = e,
            }
        }
    }
    if list.is_empty() {
        return Err(last);
    }
    sort(&mut list, 2);
    let usual = Format { rate: 48000, channels: 2, bits: 16, float: false };
    Ok(Support { shared: if list.contains(&usual) { usual } else { list[0] }, list, refused: None })
}

pub fn run(id: &str, want: Want, mut sink: Sink, state: &State, tx: &Sender<Result<Info, String>>) {
    let opened = support(id).and_then(|s| {
        let mut order = match want {
            Want::Auto => vec![],
            Want::Top => s.list.clone(),
            Want::Shared => vec![s.shared],
            Want::Exact(f) => vec![f],
        };
        order.extend(s.usual());
        let mut note = None;
        for f in order {
            match open(id, f).and_then(|mut c| c.start().map(|_| c)) {
                Ok(c) => return Ok((c, Info { format: f, exclusive: false, note })),
                Err(e) => note = Some(e),
            }
        }
        Err(note.unwrap_or_default())
    });
    let (mut c, info) = match opened {
        Ok(o) => o,
        Err(e) => {
            let _ = tx.send(Err(e));
            return;
        }
    };
    let _ = tx.send(Ok(info));
    raise_priority();
    let mut heard = std::time::Instant::now();
    while !state.quit.load(Ordering::Acquire) {
        std::thread::sleep(Duration::from_millis(10));
        let now = lemonteavideo_media::clock::ticks();
        let r = c.read(&mut |g| {
            heard = std::time::Instant::now();
            if g.gap {
                state.gaps.fetch_add(1, Ordering::Relaxed);
            }
            sink(Packet { data: g.data, gap: g.gap, at: (now - (g.ago * 1e7) as i64).max(0) as u64 });
        });
        // 機器を外すと、エラーにならずに、位置が止まるだけのことがある
        if r.is_err() || heard.elapsed() > Duration::from_secs(2) {
            state.dead.store(true, Ordering::Relaxed);
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 試験で、本物の機器を開かない (`LEMONTEAVIDEO_AUDIO_DEVICE`)
    #[test]
    fn unknown_devices_are_refused() {
        assert!(device("none").is_err() && device("0123").is_err());
        assert!(device(&"0f".repeat(16)).unwrap().is_some());
        if std::env::var("LEMONTEAVIDEO_AUDIO_DEVICE").is_ok() {
            assert!(!matches!(device(""), Ok(None)));
        }
    }
}
