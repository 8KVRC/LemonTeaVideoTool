// SPDX-License-Identifier: GPL-3.0-only
//! LemonTea Video Tool for ASIO: ASIO のドライバーで音を鳴らす、LemonTea Video Tool の補助のプログラム。
//!
//! ASIO SDK を GPLv3 で使うため、本体 (Unlicense) とは別のプログラムにしてある。本体は、これを起動して、
//! 標準入出力で音と簡単な言葉をやり取りする。決まりは README.md の「やり取りの決まり」。
//!
//! ASIO is a registered trademark of Steinberg Media Technologies GmbH.

#[cfg(windows)]
mod driver;
#[cfg(windows)]
mod play;
#[cfg_attr(not(windows), allow(dead_code))]
mod proto;
#[cfg_attr(not(windows), allow(dead_code))]
mod ring;
#[cfg_attr(not(windows), allow(dead_code))]
mod sample;
#[cfg(windows)]
mod window;

fn main() {
    let args: Vec<String> = std::env::args_os().skip(1).map(|a| a.to_string_lossy().into_owned()).collect();
    if args.is_empty() || args.iter().any(|a| matches!(a.as_str(), "--help" | "-h" | "help")) {
        println!("{}", proto::HELP);
        return;
    }
    let code = match proto::parse(args) {
        Ok(o) => run(&o),
        Err(e) => {
            println!("error args {e}");
            2
        }
    };
    std::process::exit(code);
}

#[cfg(not(windows))]
fn run(_: &proto::Options) -> i32 {
    println!("error system ASIO のドライバーは Windows だけのものです");
    1
}

#[cfg(windows)]
fn run(o: &proto::Options) -> i32 {
    use proto::Mode;
    use windows_sys::Win32::Foundation::{HANDLE_FLAG_INHERIT, SetHandleInformation};
    use windows_sys::Win32::System::Console::{GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE};
    use windows_sys::Win32::System::Diagnostics::Debug::{SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX, SetErrorMode};
    unsafe {
        // ドライバーが落ちたときに、Windows の知らせの窓を出さない (本体が知らせる)
        SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX);
        // 標準入出力を、ドライバーの起動する別のプログラム (設定画面など) に引き継がない (引き継ぐと、こちらが終わっても、本体からは終わったように見えない)
        for id in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
            SetHandleInformation(GetStdHandle(id), HANDLE_FLAG_INHERIT, 0);
        }
    }
    println!("lemonteavideo-for-asio {}", proto::VERSION);
    if o.mode == Mode::List {
        for e in driver::list() {
            println!("driver {}\t{}", e.key, e.name);
        }
        println!("end");
        return 0;
    }
    window::with_window(|w| play::run(o, w))
}
