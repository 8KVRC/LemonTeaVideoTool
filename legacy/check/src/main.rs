//! PC の様子を調べるプログラム (`legacy-check.exe`)。docs/LEGACY.md の T1。
//!
//! 動かすと、exe の隣に 2 つのテキストを書く:
//! - `legacy-check.txt`: Windows の版・CPU・メモリ・画面・DirectDraw (オーバーレイ)・Direct3D 9・音・DLL の版・足りない関数・画面に描く速さ
//! - `legacy-exports.txt`: OS の DLL が持っている関数の名前。`scripts/legacy/check_imports.py --exports` が、実機の本物の一覧として使う
//!
//! 項目ごとに自分をもう 1 つ動かして調べるので、ドライバーのせいで途中で落ちたり固まったりしても、ほかの項目は残る。
//! ユーザー名・PC の名前・ファイルの場所は書かない。
//! `legacy-check --no-sound` で、音の機器を開かない

mod com;
mod exports;
mod parts;

use legacy_compat as _;
use std::io::Read;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// (名前, 調べる関数, 待つ秒数)
type Part = (&'static str, fn(&mut Vec<String>), u64);
const PARTS: &[Part] = &[
    ("Windows", parts::windows, 20),
    ("CPU・メモリ", parts::cpu, 20),
    ("時計", parts::clock, 30),
    ("画面", parts::display, 20),
    ("DirectDraw・オーバーレイ", com::ddraw, 30),
    ("Direct3D 9", com::d3d9, 30),
    ("動画の再生支援 (DXVA 1)", com::dxva1, 30),
    ("音 (DirectSound)", com::dsound, 30),
    ("WMV 9・VC-1 のエンコーダー", com::wmv, 20),
    ("DLL の版", parts::dlls, 30),
    ("新しい Windows の関数 (互換レイヤーが代わりをするものと、あれば使いたいもの)", parts::functions, 20),
    ("フォント", parts::fonts, 20),
    ("画面に描く速さ (GDI)", parts::speed, 60),
];

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(i) = args.iter().position(|a| a == "--part").and_then(|i| args.get(i + 1)?.parse::<usize>().ok()) {
        let mut out = Vec::new();
        PARTS[i].1(&mut out);
        println!("{}", out.join("\n"));
        return;
    }
    let sound = !args.iter().any(|a| a == "--no-sound");
    let exe = std::env::current_exe().expect("自分の場所");
    println!("LemonTea legacy-check {} - PC の様子を調べています (1 分ほど)", env!("CARGO_PKG_VERSION"));
    let mut text = format!("LemonTea legacy-check {} ({})\n", env!("CARGO_PKG_VERSION"), if cfg!(target_pointer_width = "32") { "32-bit" } else { "64-bit" });
    for (i, (name, _, wait)) in PARTS.iter().enumerate() {
        println!("  {name}");
        text += &format!("\n== {name}\n");
        text += &if i == 7 && !sound { "(--no-sound のため、調べていません)\n".into() } else { run(&exe, i, *wait) };
    }
    let save = |name: &str, text: String| {
        // メモ帳 (2000 のものも) で読めるように、UTF-8 の印と CR LF
        let body = format!("\u{feff}{}", text.replace('\n', "\r\n"));
        match std::fs::write(exe.with_file_name(name), &body).or_else(|_| std::fs::write(name, &body)) {
            Ok(()) => println!("書きました: {name}"),
            Err(e) => println!("書けませんでした: {name} ({e})"),
        }
    };
    save("legacy-check.txt", text);
    save("legacy-exports.txt", exports::all());
    println!("この 2 つのファイルを送ってください。Enter で終わります");
    if !args.iter().any(|a| a == "--no-wait") {
        let _ = std::io::stdin().read_line(&mut String::new());
    }
}

/// 1 つの項目を、別のプロセスで調べる
fn run(exe: &std::path::Path, part: usize, wait: u64) -> String {
    let child = Command::new(exe).args(["--part", &part.to_string()]).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn();
    let mut child = match child {
        Ok(c) => c,
        Err(e) => return format!("(調べるプロセスを動かせません: {e})\n"),
    };
    let mut pipe = child.stdout.take().expect("出力");
    let reader = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = pipe.read_to_end(&mut b);
        String::from_utf8_lossy(&b).into_owned()
    });
    let t0 = Instant::now();
    let end = loop {
        match child.try_wait() {
            Ok(Some(s)) if s.success() => break String::new(),
            Ok(Some(s)) => break format!("(途中で落ちました: {:#010x})\n", s.code().unwrap_or(-1)),
            Ok(None) if t0.elapsed() > Duration::from_secs(wait) => {
                let _ = child.kill();
                let _ = child.wait();
                break format!("({wait} 秒待っても終わらないので、止めました)\n");
            }
            _ => std::thread::sleep(Duration::from_millis(30)),
        }
    };
    let text = reader.join().unwrap_or_default().replace("\r\n", "\n");
    format!("{}\n{end}", text.trim_end())
}
