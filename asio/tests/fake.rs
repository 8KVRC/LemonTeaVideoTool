// SPDX-License-Identifier: GPL-3.0-only
//! 本体の代わりになって、試験用の偽のドライバー (src/fake.cpp。デバッグのビルドだけに入る) で鳴らしてみる。
//! 偽のドライバーは、鳴らすはずのものをそのままファイルに書くので、1 サンプルずつ、言った遅れのところにあるかを確かめられる
#![cfg(all(windows, debug_assertions))]

use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn command(args: &[&str]) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_lemonteavideo-for-asio"));
    c.args(args);
    c
}

fn say(args: &[&str]) -> Vec<String> {
    let o = command(args).output().unwrap();
    String::from_utf8(o.stdout).unwrap().lines().map(String::from).collect()
}

/// `n` フレーム目の `ch` 番目の音 (24-bit の整数の値。フレームごと・チャンネルごとに違い、16-bit にしても 0 にはならない)
fn value(n: u64, ch: usize) -> i32 {
    ((n as i32 % 500_000 + 1000) * 8 + ch as i32) * if n % 2 == 0 { 1 } else { -1 }
}

/// 音の値から、何フレーム目かを
fn number(value: i32) -> u64 {
    value.unsigned_abs() as u64 / 8 - 1000
}

struct Host {
    child: Arc<Mutex<Child>>,
    over: Arc<AtomicBool>,
    to: Option<ChildStdin>,
    from: BufReader<ChildStdout>,
    file: PathBuf,
    /// ドライバーが呼ばれたこと
    log: PathBuf,
    /// 作った音のフレーム数
    made: u64,
    channels: usize,
    buffer: u64,
    latency: u64,
    gaps: u64,
}

impl Drop for Host {
    fn drop(&mut self) {
        self.over.store(true, Relaxed);
        let _ = self.child.lock().unwrap().kill();
        let _ = self.child.lock().unwrap().wait();
        for f in [&self.file, &self.log] {
            let _ = std::fs::remove_file(f);
        }
    }
}

impl Host {
    fn new(fake: &str, args: &[&str]) -> Host {
        Host::mode("play", fake, args)
    }

    fn mode(mode: &str, fake: &str, args: &[&str]) -> Host {
        static N: AtomicU32 = AtomicU32::new(0);
        let file = std::env::temp_dir().join(format!("lemonteavideo-for-asio-{}-{}.raw", std::process::id(), N.fetch_add(1, Relaxed)));
        let log = file.with_extension("log");
        for f in [&file, &log] {
            let _ = std::fs::remove_file(f);
        }
        let driver = format!("fake:file={};log={};{fake}", file.display(), log.display());
        let mut child = command(&[&[mode, "--driver", &driver], args].concat()).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        let (to, from) = (child.stdin.take(), BufReader::new(child.stdout.take().unwrap()));
        let (child, over) = (Arc::new(Mutex::new(child)), Arc::new(AtomicBool::new(false)));
        // 返ってこなくなったら、試験を止めたままにしない
        let (c, o) = (child.clone(), over.clone());
        std::thread::spawn(move || {
            let begin = Instant::now();
            while !o.load(Relaxed) {
                std::thread::sleep(Duration::from_millis(100));
                if begin.elapsed() > Duration::from_secs(40) {
                    let _ = c.lock().unwrap().kill();
                    return;
                }
            }
        });
        Host { child, over, to, from, file, log, made: 0, channels: 0, buffer: 0, latency: 0, gaps: 0 }
    }

    /// ドライバーが呼ばれた順
    fn log(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap_or_default().lines().collect::<Vec<_>>().join(" ")
    }

    /// 始めて、鳴り始めるまで
    fn play(fake: &str, args: &[&str]) -> Host {
        let mut h = Host::new(fake, args);
        assert_eq!(h.line().unwrap(), "lemonteavideo-for-asio 1");
        h.until(|l| l.starts_with("open ")).unwrap();
        h.send("start\n");
        h.until(|l| l == "started").unwrap();
        h
    }

    fn send(&mut self, s: &str) {
        let _ = self.to.as_mut().unwrap().write_all(s.as_bytes());
    }

    fn line(&mut self) -> Option<String> {
        let mut s = String::new();
        (self.from.read_line(&mut s).unwrap() > 0).then(|| s.trim_end().to_string())
    }

    /// 頼まれた音を渡しながら、`f` にあてはまる知らせを待つ。先に終わったら、Err (最後の知らせ)
    fn until(&mut self, mut f: impl FnMut(&str) -> bool) -> Result<String, String> {
        let mut last = String::new();
        while let Some(l) = self.line() {
            let number = |k: &str| l.split(' ').find_map(|x| x.strip_prefix(k)).map(|x| x.parse::<u64>().unwrap());
            match l.split_once(' ').unwrap_or((&l, "")) {
                ("need", n) => {
                    let n: u64 = n.parse().unwrap();
                    let mut b = format!("pcm {}\n", n as usize * self.channels * 4).into_bytes();
                    for i in 0..n {
                        for ch in 0..self.channels {
                            b.extend((value(self.made + i, ch) as f32 / 8_388_608.0).to_le_bytes());
                        }
                    }
                    self.made += n;
                    let _ = self.to.as_mut().unwrap().write_all(&b);
                }
                ("open", _) => (self.channels, self.buffer, self.latency) = (number("channels=").unwrap() as usize, number("buffer=").unwrap(), number("latency=").unwrap()),
                ("latency", n) => self.latency = n.parse().unwrap(),
                ("gaps", n) => self.gaps = n.parse().unwrap(),
                _ => {}
            }
            if f(&l) {
                return Ok(l);
            }
            if !l.starts_with("need ") {
                last = l;
            }
        }
        Err(last)
    }

    /// あと `n` フレーム作る
    fn frames(&mut self, n: u64) {
        let mut left = n as i64;
        self.until(|l| {
            left -= l.strip_prefix("need ").map_or(0, |n| n.parse::<i64>().unwrap());
            left <= 0
        })
        .unwrap();
    }

    /// 終わるのを待って、終わりの番号と、かかった秒数
    fn end(&mut self) -> (i32, f64) {
        let begin = Instant::now();
        // (終わりぎわの途切れの数も)
        while let Some(l) = self.line() {
            if let Some(n) = l.strip_prefix("gaps ") {
                self.gaps = n.parse().unwrap();
            }
        }
        (self.child.lock().unwrap().wait().unwrap().code().unwrap(), begin.elapsed().as_secs_f64())
    }

    fn quit(&mut self) -> Vec<u8> {
        self.send("quit\n");
        let (code, secs) = self.end();
        assert_eq!(code, 0);
        assert!(secs < 5.0, "{secs}");
        std::fs::read(&self.file).unwrap()
    }
}

/// 24-bit の整数 (32-bit の入れ物の上の方。`type=18`) の、フレームごとの 1 番目のチャンネル
fn heard(raw: &[u8], channels: usize) -> Vec<i32> {
    raw.chunks_exact(4 * channels).map(|f| i32::from_le_bytes(f[..4].try_into().unwrap()) >> 8).collect()
}

/// 言った遅れ (`latency`) のところから、作った順に、1 つもずれずに鳴っているか。間に合わなかった所は無音
fn in_place(v: &[i32], latency: u64, gaps: u64, buffer: u64) {
    // (終わりの無音は、終わるように言ってから止まるまでの分)
    let v = &v[..v.iter().rposition(|x| *x != 0).unwrap() + 1];
    let l = latency as usize;
    assert!(v[..l].iter().all(|x| *x == 0), "遅れより前に鳴っている");
    let wrong = v[l..].iter().enumerate().filter(|(n, x)| **x != value(*n as u64, 0) && **x != 0).count();
    let silent = v[l..].iter().filter(|x| **x == 0).count() as u64;
    assert!(wrong == 0 && silent <= gaps * buffer, "違う {wrong} / 無音 {silent} / 間に合わなかった {gaps} 回");
    assert!(v.len() as u64 > latency + silent + buffer * 4, "{} {latency} {silent}", v.len());
}

#[test]
fn every_format_is_exact() {
    // (番号, バイト数, 使うビット数, 小数か)。ビッグエンディアンのものは、番号が 16 小さい
    for (kind, bytes, bits, float) in [(16, 2, 16, false), (17, 3, 24, false), (18, 4, 32, false), (19, 4, 32, true), (20, 8, 64, true), (24, 4, 16, false), (25, 4, 18, false), (26, 4, 20, false), (27, 4, 24, false)] {
        for big in [false, true] {
            let mut h = Host::play(&format!("type={};speed=2", if big { kind - 16 } else { kind }), &["--buffer", "256", "--ahead", "10", "--steady"]);
            let (l, b) = (h.latency as usize, h.buffer);
            h.frames(8192);
            let raw = h.quit();
            let want = |n: u64, ch: usize| -> Vec<u8> {
                let k = value(n, ch);
                let mut v = match (float, bytes) {
                    (true, 4) => (k as f32 / 8_388_608.0).to_le_bytes().to_vec(),
                    (true, _) => (k as f64 / 8_388_608.0).to_le_bytes().to_vec(),
                    _ if bits < 24 => ((k as f64 / (1 << (24 - bits)) as f64).round() as i32).to_le_bytes()[..bytes].to_vec(),
                    _ => (k << (bits - 24)).to_le_bytes()[..bytes].to_vec(),
                };
                if big {
                    v.reverse();
                }
                v
            };
            let mut silent = 0;
            // (終わりの方は、終わるように言ってから止まるまでの分)
            for (i, f) in raw.chunks_exact(bytes * 2).enumerate().skip(l).take(8192) {
                if f.iter().all(|x| *x == 0) {
                    silent += 1;
                    continue;
                }
                let n = (i - l) as u64;
                assert_eq!(f, [want(n, 0), want(n, 1)].concat(), "形式 {kind} {big} の {n} フレーム目");
            }
            assert!(silent <= h.gaps * b && raw.len() / bytes / 2 > l + 4096, "形式 {kind} {big}: 無音 {silent}・間に合わなかった {} 回", h.gaps);
        }
    }
}

#[test]
fn late_sound_is_dropped_and_the_place_is_kept() {
    let mut h = Host::play("", &["--steady"]);
    let l = h.latency;
    for _ in 0..3 {
        h.frames(9600);
        std::thread::sleep(Duration::from_millis(60));
    }
    h.frames(9600);
    let raw = h.quit();
    assert!(h.gaps >= 3 && h.latency == l, "{} {}", h.gaps, h.latency);
    in_place(&heard(&raw, 2), l, h.gaps, h.buffer);
}

#[test]
fn keeps_more_when_it_is_late_again_and_again() {
    let mut h = Host::play("", &[]);
    let l = h.latency;
    for _ in 0..3 {
        h.frames(9600);
        std::thread::sleep(Duration::from_millis(60));
        // 続けて間に合わなかったものは 1 回と数えるので、間をあける
        h.frames(30_000);
    }
    let raw = h.quit();
    assert!(h.latency > l && (h.latency - l) % h.buffer == 0, "{l} → {}", h.latency);
    // もらう分を増やしても、鳴る順番と場所は変わらない
    let v = heard(&raw, 2);
    in_place(&v, l, h.gaps, h.buffer);
    // 増えた遅れの分だけ、先に作っている (終わるように言ってから止まるまでに、少し鳴る)
    let (more, ahead) = ((h.latency - l) as i64, h.made as i64 - v.len() as i64);
    assert!((-256..=1024).contains(&(more - ahead)), "{more} {ahead}");
}

#[test]
fn follows_the_wanted_rate_and_size() {
    let open = |fake: &str, args: &[&str]| Host::new(fake, args).until(|l| l.starts_with("open ")).unwrap();
    // (44.1 kHz の 4 ms は 177 フレームなので、256 が 1 つ)
    assert_eq!(open("type=17", &["--rate", "44100"]), "open rate=44100 channels=2 first=0 buffer=256 bits=24 bytes=3 float=0 latency=512");
    assert!(open("", &["--rate", "22050,96000,44100"]).starts_with("open rate=96000 "));
    // どれにもできなければ、今のまま
    assert!(open("", &["--rate", "22050,88200"]).starts_with("open rate=48000 "));
    assert!(open("", &[]).starts_with("open rate=48000 "));
    // 大きさ: 小さいバッファでも、4 ms は前もってもらう
    assert!(open("", &["--buffer", "64"]).ends_with("buffer=64 bits=32 bytes=4 float=0 latency=256"));
    assert!(open("delay=700", &["--buffer", "1000"]).ends_with("buffer=1024 bits=32 bytes=4 float=0 latency=1724"));
    // 遅れを言わないドライバー
    assert!(open("delay=0", &[]).ends_with("latency=768"));
    // 出力の選び方
    assert!(open("outs=1", &[]).contains(" channels=1 first=0 "));
    assert!(open("outs=8", &["--channels", "6", "--first", "2"]).contains(" channels=6 first=2 "));
    assert!(open("outs=4", &["--first", "9"]).contains(" channels=2 first=2 "));
}

#[test]
fn uses_other_numbers_of_outputs() {
    for (fake, args, ch) in [("outs=1", &["--steady"][..], 1), ("outs=8", &["--channels", "6", "--first", "2", "--steady"], 6)] {
        let mut h = Host::play(fake, args);
        h.frames(9600);
        let raw = h.quit();
        in_place(&heard(&raw, ch), h.latency, h.gaps, h.buffer);
        // 6 つのうちの最後のもの
        let at = (h.latency as usize * ch + ch - 1) * 4;
        assert_eq!(i32::from_le_bytes(raw[at..at + 4].try_into().unwrap()) >> 8, value(0, ch - 1));
    }
}

/// 作り直しを頼まれたとき (設定画面で、バッファの大きさを変えたなど): 続きから鳴る
#[test]
fn starts_again_when_asked() {
    for by_panel in [false, true] {
        let mut h = Host::play(if by_panel { "pref2=512" } else { "pref2=512;reset=30" }, &[]);
        assert_eq!((h.buffer, h.latency), (256, 512));
        h.frames(4800);
        if by_panel {
            h.send("panel\n");
        }
        h.until(|l| l.starts_with("open ")).unwrap();
        assert_eq!((h.buffer, h.latency), (512, 1024));
        h.frames(9600);
        let v = heard(&h.quit(), 2);
        // 鳴ったものは、作った順。抜けるのは、前のドライバーの中にあった分と、間に合わなかった分だけ
        let seen: Vec<u64> = v.iter().filter(|x| **x != 0).map(|x| number(*x)).collect();
        assert!(seen.windows(2).all(|w| w[0] < w[1]));
        let lost = seen.last().unwrap() + 1 - seen.len() as u64;
        assert!(lost <= 512 + h.gaps * 512, "{lost}");
        assert!(seen.len() > 9600, "{}", seen.len());
    }
    let mut h = Host::play("", &[]);
    h.send("panel\n");
    h.until(|l| l == "nopanel").unwrap();
}

/// 本体で大きさを選んでいても、ドライバーの設定画面で変えたら、変えた大きさに従う (変えていなければ、選んだまま)
#[test]
fn follows_the_size_set_in_the_panel() {
    let mut h = Host::play("pref2=512", &["--buffer", "128"]);
    assert_eq!(h.buffer, 128);
    h.send("panel\n");
    h.until(|l| l == "follow").unwrap();
    h.until(|l| l.starts_with("open ")).unwrap();
    assert_eq!((h.buffer, h.latency), (512, 1024));
    let mut h = Host::play("pref2=256;reset=30", &["--buffer", "128"]);
    let l = h.until(|l| l.starts_with("open ") || l == "follow").unwrap();
    assert!(l.starts_with("open ") && h.buffer == 128, "{l}");
}

/// 使うビット数が変わったら、本体に開き直してもらう (録音の伴奏では、そのまま続ける)
#[test]
fn tells_when_the_format_changes() {
    // 18 = ASIOSTInt32LSB、16 = ASIOSTInt16LSB
    let mut h = Host::play("reset=30;type=18;type2=16", &[]);
    assert_eq!(h.until(|l| l.starts_with("open ")).unwrap_err(), "error changed 48000");
    let mut h = Host::play("reset=30;type=18;type2=16", &["--steady"]);
    assert!(h.until(|l| l.starts_with("open ")).unwrap().contains("bits=16"));
}

/// 頼んでいない分まで送ってくる・音の数が合わない相手には、付き合わない
#[test]
fn refuses_a_broken_app() {
    let mut h = Host::play("", &[]);
    let _ = h.to.as_mut().unwrap().write_all(&[b"pcm 4194304\n".to_vec(), vec![0; 4_194_304]].concat());
    assert_eq!(h.until(|l| l.starts_with("error")).unwrap(), "error args sound");
    let mut h = Host::play("", &[]);
    h.send("pcm 4\n0000");
    assert_eq!(h.until(|l| l.starts_with("error")).unwrap(), "error args sound");
    let mut h = Host::play("", &[]);
    h.send("sing\n");
    assert_eq!(h.end().0, 0);
}

/// 始めに、2 つのバッファを続けて満たすドライバー・作り直すたびに、また頼んでくるドライバー
#[test]
fn copes_with_other_habits() {
    let mut h = Host::play("twice=1", &["--steady"]);
    h.frames(9600);
    let v = heard(&h.quit(), 2);
    // はじめに頼まれた 1 つ分は、ふつうは鳴らす時を過ぎてから届くので、捨てる。その先は、言った遅れのところに
    let l = h.latency as usize;
    assert!(v[..l].iter().all(|x| *x == 0));
    assert!(v[l..l + 4800].iter().enumerate().all(|(i, x)| *x == value(i as u64, 0) || *x == 0 && (i < 256 || h.gaps > 0)));
    let mut h = Host::play("reset=10;again=1", &[]);
    let mut n = 0;
    h.until(|l| {
        n += l.starts_with("open ") as u32;
        n == 5
    })
    .unwrap();
    // もう作り直さずに、鳴り続ける
    h.frames(24_000);
    h.quit();
    // 読み込むのも、動き始めるのも遅いドライバー
    let mut h = Host::play("load=1200;late=1500", &["--steady"]);
    h.frames(9600);
    let raw = h.quit();
    in_place(&heard(&raw, 2), h.latency, h.gaps, h.buffer);
}

/// どの終わり方でも、ドライバーを止めて、片付けてから離す
#[test]
fn always_stops_before_leaving() {
    const ALL: &str = "init start stop dispose release";
    // ふつうに・アプリがいなくなった・レートが変わった
    let mut h = Host::play("", &[]);
    h.quit();
    assert_eq!(h.log(), ALL);
    let mut h = Host::play("", &[]);
    h.to = None;
    assert_eq!((h.end().0, h.log().as_str()), (0, ALL));
    let mut h = Host::play("change=30", &[]);
    assert_eq!((h.end().0, h.log().as_str()), (1, ALL));
    // 閉じるまで返ってこない設定画面を、開いたまま: 閉じてから
    let mut h = Host::play("modal=1", &[]);
    h.frames(4800);
    h.send("panel\n");
    h.frames(24_000);
    let raw = h.quit();
    assert_eq!(h.log(), ALL);
    // 開いている間も鳴っている。閉じるまで返ってこなかったので、戻り値が「できない」でも、画面はあったと分かる
    in_place(&heard(&raw, 2), h.latency, h.gaps, h.buffer);
    let mut h = Host::mode("panel", "modal=1", &[]);
    std::thread::sleep(Duration::from_millis(500));
    h.send("quit\n");
    let last = h.until(|_| false).unwrap_err();
    assert_eq!((last.as_str(), h.end().0, h.log().as_str()), ("end", 0, "init release"));
    // 調べている途中でも
    let mut h = Host::mode("info", "load=700", &[]);
    h.send("quit\n");
    let last = h.until(|l| l.starts_with("outputs")).unwrap_err();
    assert_eq!((last.as_str(), h.end().0, h.log().as_str()), ("end", 0, "init release"));
}

/// ドライバーが、設定画面を別のプログラムで開いて、それが残っていても、こちらは終わったように見える
#[test]
fn the_panel_program_does_not_keep_the_pipes() {
    let mut h = Host::play("spawn=9", &[]);
    h.send("panel\n");
    h.frames(24_000);
    // (5 秒より長く掛かれば、`quit` が落ちる)
    h.quit();
    let mut h = Host::mode("panel", "spawn=9", &[]);
    let (code, secs) = h.end();
    assert!(code == 0 && secs < 6.0, "{code} {secs}");
}

/// 片付けで返ってこなくても、止まったわけは、すぐに伝わる
#[test]
fn says_why_before_cleaning_up() {
    for fake in ["change=30;hold=1", "change=30;hang=1"] {
        let mut h = Host::play(fake, &[]);
        let begin = Instant::now();
        assert_eq!(h.until(|l| l.starts_with("error ")).unwrap(), "error changed 44100");
        assert!(begin.elapsed().as_secs() < 2, "{:?}", begin.elapsed());
        h.send("quit\n");
        let (code, secs) = h.end();
        assert!(code == 3 && secs < 9.0, "{code} {secs}");
    }
}

#[test]
fn tells_what_happened() {
    let last = |fake: &str| {
        let mut h = Host::play(fake, &[]);
        let e = h.until(|_| false).unwrap_err();
        (e, h.end().0)
    };
    // レートが変わった: 本体に開き直してもらう
    assert_eq!(last("change=30;rate2=44100"), ("error changed 44100".into(), 1));
    // 落ちた
    let (e, code) = last("crash=30");
    assert!(!e.starts_with("error") && code != 0, "{e} {code}");
    // 止まった: 1 回だけ作り直してみる
    assert_eq!(last("stall=30"), ("error stalled ".trim_end().into(), 1));
    // 途中の知らせ
    let mut h = Host::play("overload=20", &[]);
    h.until(|l| l == "overload 1").unwrap();
    // 言ったレートと違う速さで動いている
    let mut h = Host::play("speed=1.1", &[]);
    let l = h.until(|l| l.starts_with("speed ")).unwrap();
    let real: f64 = l[6..].parse().unwrap();
    assert!((real - 52_800.0).abs() < 500.0, "{real}");
}

#[test]
fn tells_why_it_cannot_play() {
    let why = |fake: &str| Host::new(fake, &[]).until(|_| false).unwrap_err();
    assert_eq!(why("init=0"), "error init the fake refuses");
    assert_eq!(why("buffers=0"), "error buffers mode the fake refuses");
    assert_eq!(why("outs=0"), "error outputs none");
    assert_eq!(why("type=32"), "error format 32");
    let mut h = Host::new("start=0", &[]);
    h.until(|l| l.starts_with("open ")).unwrap();
    h.send("start\n");
    assert_eq!(h.until(|_| false).unwrap_err(), "error start malfunction the fake refuses");
    assert_eq!(h.end().0, 1);
    assert_eq!(say(&["info", "--driver", "ないドライバー"]), ["lemonteavideo-for-asio 1", "error unknown ないドライバー"]);
    assert_eq!(say(&["sing"]), ["error args unknown command: sing"]);
    // ほかのプログラムが使っている。空いたら開ける
    let name = format!("single={}", std::process::id());
    let mut first = Host::play(&name, &[]);
    assert_eq!(why(&name), "error init the fake refuses");
    first.quit();
    Host::play(&name, &[]);
}

#[test]
fn ends_with_the_app() {
    // 本体が、何も言わずにいなくなった
    let mut h = Host::play("", &[]);
    h.frames(4800);
    h.to = None;
    let (code, secs) = h.end();
    assert!(code == 0 && secs < 3.0, "{code} {secs}");
    // 始める前に
    let mut h = Host::new("", &[]);
    h.until(|l| l.starts_with("open ")).unwrap();
    h.to = None;
    assert_eq!(h.end().0, 0);
    // ドライバーが返ってこなくても、残らない
    let mut h = Host::play("hang=1", &[]);
    h.send("quit\n");
    let (code, secs) = h.end();
    assert!(code == 3 && secs < 9.0, "{code} {secs}");
}

#[test]
fn lists_and_describes() {
    let v = say(&["list"]);
    assert_eq!((v[0].as_str(), v.last().unwrap().as_str()), ("lemonteavideo-for-asio 1", "end"));
    assert!(v[1..v.len() - 1].iter().all(|l| l.starts_with("driver ") && l.contains('\t')), "{v:?}");
    let v = say(&["info", "--driver", "fake:outs=3;pref=480;min=48;max=4800;step=48"]);
    assert_eq!(v[1..], ["driver Fake Driver", "outputs 3", "output 0 Out 1", "output 1 Out 2", "output 2 Out 3", "buffers 48 4800 480 48", "rates 44100 48000 96000", "rate 48000", "end"]);
    let v = say(&["--help"]).join("\n");
    assert!(v.contains("General Public License") && v.contains("registered trademark of Steinberg Media Technologies GmbH"));
}
