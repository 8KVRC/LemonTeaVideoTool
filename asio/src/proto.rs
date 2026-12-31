// SPDX-License-Identifier: GPL-3.0-only
//! 本体とのやり取り: コマンドラインの引数と、標準入力から来るもの。決まりは README.md の「やり取りの決まり」

use std::io::{self, BufRead, ErrorKind, Read};

/// やり取りの決まりの版。意味を変えたら増やす (本体は、違えば使わない)
pub const VERSION: u32 = 1;

/// 1 回に受け取る音の、いちばん大きなもの (バイト)
const LARGEST: usize = 1 << 22;

pub const HELP: &str = "LemonTea Video Tool for ASIO® — ASIO のドライバーで音を鳴らす、LemonTea Video Tool の補助のプログラム

  lemonteavideo-for-asio list                      ドライバーの一覧
  lemonteavideo-for-asio info  --driver <名前>     ドライバーの出力・バッファの大きさ・サンプリングレート
  lemonteavideo-for-asio panel --driver <名前>     ドライバーの設定画面を開く
  lemonteavideo-for-asio play  --driver <名前> [--rate 48000,44100] [--buffer 256] [--first 0] [--channels 2] [--ahead 4] [--steady]
                                                   標準入力から来る音を鳴らす (決まりは asio/README.md)

このプログラムは無保証で、GNU General Public License version 3 で配布しています。ソースコード: https://github.com/8KVRC/LemonTeaVideoTool (asio フォルダ)
ASIO is a registered trademark of Steinberg Media Technologies GmbH.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    List,
    Info,
    Panel,
    Play,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Options {
    pub mode: Mode,
    /// ドライバーの名前 (`list` が出すもの)
    pub driver: String,
    /// 望むサンプリングレート。先のものから試して、どれにもできなければ、ドライバーの今のまま
    pub rates: Vec<u32>,
    /// バッファの大きさ (フレーム)。0 なら、ドライバーが勧めるもの
    pub buffer: u32,
    /// 使う出力の、最初の番号 (0 から)
    pub first: u32,
    /// 使う出力の数
    pub channels: u32,
    /// 前もってもらっておく長さ (ミリ秒)
    pub ahead: f64,
    /// 途切れが続いても、前もってもらう長さを増やさない (録音のときなど、遅れを変えたくないとき)
    pub steady: bool,
}

pub fn parse(args: impl IntoIterator<Item = String>) -> Result<Options, String> {
    let mut args = args.into_iter();
    let mode = match args.next().as_deref() {
        Some("list") => Mode::List,
        Some("info") => Mode::Info,
        Some("panel") => Mode::Panel,
        Some("play") => Mode::Play,
        Some(x) => return Err(format!("unknown command: {x}")),
        None => return Err("no command".into()),
    };
    let mut o = Options { mode, driver: String::new(), rates: Vec::new(), buffer: 0, first: 0, channels: 2, ahead: 4.0, steady: false };
    while let Some(k) = args.next() {
        if k == "--steady" {
            o.steady = true;
            continue;
        }
        let v = args.next().ok_or_else(|| format!("no value: {k}"))?;
        let number = |v: &str| v.parse::<u32>().ok().filter(|n| *n <= 1_000_000).ok_or_else(|| format!("bad value: {k} {v}"));
        match k.as_str() {
            "--driver" => o.driver = v,
            "--rate" => o.rates = v.split(',').map(number).collect::<Result<_, _>>()?,
            "--buffer" => o.buffer = number(&v)?,
            "--first" => o.first = number(&v)?,
            "--channels" => o.channels = number(&v)?.clamp(1, 8),
            "--ahead" => o.ahead = v.parse().ok().filter(|x| (0.0..=100.0).contains(x)).ok_or_else(|| format!("bad value: {k} {v}"))?,
            _ => return Err(format!("unknown option: {k}")),
        }
    }
    if mode != Mode::List && o.driver.is_empty() {
        return Err("no --driver".into());
    }
    Ok(o)
}

/// 本体から来るもの
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Order {
    /// 音 (`read` の `sound` に入る)
    Sound,
    Start,
    Panel,
    Quit,
}

/// 標準入力から、次のものを 1 つ読む。本体がなくなった (閉じた) なら None
pub fn read(from: &mut impl BufRead, bytes: &mut Vec<u8>, sound: &mut Vec<f32>) -> io::Result<Option<Order>> {
    let mut line = String::new();
    if from.by_ref().take(64).read_line(&mut line)? == 0 {
        return Ok(None);
    }
    let bad = || io::Error::new(ErrorKind::InvalidData, "order");
    let line = line.strip_suffix('\n').ok_or_else(bad)?;
    Ok(Some(match line.split_once(' ').unwrap_or((line, "")) {
        ("pcm", n) => {
            let n: usize = n.parse().ok().filter(|n| *n <= LARGEST && n % 4 == 0).ok_or_else(bad)?;
            bytes.resize(n, 0);
            from.read_exact(bytes)?;
            sound.clear();
            sound.extend(bytes.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])));
            Order::Sound
        }
        ("start", _) => Order::Start,
        ("panel", _) => Order::Panel,
        ("quit", _) => Order::Quit,
        _ => return Err(bad()),
    }))
}

/// 1 行に収める (ドライバーの言う文には、改行などが入っていることがある)
pub fn clean(s: &str) -> String {
    let t: String = s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    t.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// 使うバッファの大きさ。`want` は望むもの (0 なら勧めるもの)、`sizes` はドライバーの言う (最小, 最大, 勧めるもの, 刻み)
pub fn pick_buffer(want: u32, sizes: (i32, i32, i32, i32)) -> i32 {
    let (min, max, preferred, step) = sizes;
    let want = want as i32;
    if want == 0 || want == preferred || min >= max {
        return if preferred > 0 { preferred } else { min };
    }
    let w = want.clamp(min, max);
    match step {
        // 2 の累乗だけ (最小の 2 倍、4 倍...)
        -1 => std::iter::successors(Some(min.max(1)), |n| n.checked_mul(2)).take_while(|n| *n <= max).min_by_key(|n| n.abs_diff(w)).unwrap_or(preferred),
        // 刻みの倍数 (最小から数えるようにも読めるが、最小 4・刻み 64・勧めるもの 480 のように言うドライバーもあり、ほかのホストも倍数で数える)
        s if s > 0 => ((w + s / 2) / s * s).max(s),
        // 選べない
        _ => preferred,
    }
    .clamp(min, max)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(s: &str) -> Result<Options, String> {
        parse(s.split('|').map(String::from))
    }

    #[test]
    fn arguments() {
        let o = args("play|--driver|名前 の 例|--rate|48000,44100|--buffer|256|--first|2|--channels|6|--ahead|10|--steady").unwrap();
        assert_eq!(o, Options { mode: Mode::Play, driver: "名前 の 例".into(), rates: vec![48000, 44100], buffer: 256, first: 2, channels: 6, ahead: 10.0, steady: true });
        assert_eq!(args("list").unwrap().mode, Mode::List);
        for bad in ["", "sing", "play", "play|--driver", "info|--driver|a|--rate|x", "play|--driver|a|--ahead|-1", "play|--driver|a|--loud|1"] {
            assert!(args(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn orders() {
        let mut b = b"start\npcm 8\n".to_vec();
        b.extend([0.5f32, -1.0].iter().flat_map(|x| x.to_le_bytes()));
        b.extend(b"panel\nquit\n");
        let (mut from, mut bytes, mut sound) = (&b[..], Vec::new(), Vec::new());
        let mut next = || read(&mut from, &mut bytes, &mut sound).unwrap();
        assert_eq!([next(), next()], [Some(Order::Start), Some(Order::Sound)]);
        assert_eq!([next(), next(), next()], [Some(Order::Panel), Some(Order::Quit), None]);
        assert_eq!(sound, [0.5, -1.0]);
        // 途中で切れたもの・決まりにないもの
        for bad in ["pcm 8\n1234", "pcm 7\n1234567", "pcm 99999999999\n", "pcm\n", "sing\n", "star"] {
            assert!(read(&mut bad.as_bytes(), &mut Vec::new(), &mut Vec::new()).is_err(), "{bad}");
        }
        assert!(read(&mut "x".repeat(200).as_bytes(), &mut Vec::new(), &mut Vec::new()).is_err());
    }

    #[test]
    fn one_line() {
        assert_eq!(clean("  a\r\n b\tc\0 "), "a b c");
    }

    #[test]
    fn buffer_sizes() {
        // 2 の累乗だけ
        for (want, got) in [(0, 256), (256, 256), (64, 64), (1, 64), (100, 128), (1024, 1024), (9999, 2048)] {
            assert_eq!(pick_buffer(want, (64, 2048, 256, -1)), got, "{want}");
        }
        // 最小が 2 の累乗でないもの
        assert_eq!(pick_buffer(190, (48, 1536, 192, -1)), 192);
        // 刻みの倍数 (本物のドライバーの言う値)
        for (want, got) in [(256, 256), (4, 64), (240, 256), (500, 512), (480, 480), (0, 480), (99999, 15360)] {
            assert_eq!(pick_buffer(want, (4, 15360, 480, 64)), got, "{want}");
        }
        assert_eq!(pick_buffer(240, (48, 4800, 480, 48)), 240);
        // 1 つだけ・選べないもの
        assert_eq!(pick_buffer(128, (512, 512, 512, 0)), 512);
        assert_eq!(pick_buffer(128, (64, 2048, 256, 0)), 256);
        assert_eq!(pick_buffer(0, (512, 512, 0, 0)), 512);
    }
}
