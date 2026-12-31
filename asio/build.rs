// SPDX-License-Identifier: GPL-3.0-only
//! ASIO SDK のヘッダーを使う C++ (src/shim.cpp) をまとめる。Windows だけ。
//! 試験用の偽のドライバー (src/fake.cpp) は、デバッグのビルドにだけ入れる。
//! 配る方は、Visual C++ のランタイム (VCRUNTIME140.dll) を exe の中に入れる (ほかの DLL がなくても動くように。UCRT は Windows のものを使う)

fn main() {
    println!("cargo:rustc-check-cfg=cfg(fake_driver)");
    for f in ["src/shim.cpp", "src/fake.cpp", "sdk", "app.rc", "../assets/icon/lemontea.ico"] {
        println!("cargo:rerun-if-changed={f}");
    }
    if std::env::var_os("CARGO_CFG_WINDOWS").is_none() {
        return;
    }
    let mut b = cc::Build::new();
    b.cpp(true).include("sdk").file("src/shim.cpp").flag_if_supported("/utf-8").flag_if_supported("/std:c++17").flag_if_supported("/EHsc");
    let debug = std::env::var("PROFILE").is_ok_and(|p| p == "debug");
    if debug {
        println!("cargo:rustc-cfg=fake_driver");
        b.define("FAKE_DRIVER", None).file("src/fake.cpp");
        println!("cargo:rustc-link-lib=winmm");
        println!("cargo:rustc-link-lib=user32");
    } else if std::env::var("CARGO_CFG_TARGET_ENV").is_ok_and(|e| e == "msvc") {
        b.static_crt(true);
        for a in ["NODEFAULTLIB:msvcrt", "NODEFAULTLIB:vcruntime", "NODEFAULTLIB:libucrt", "DEFAULTLIB:libcmt", "DEFAULTLIB:libvcruntime", "DEFAULTLIB:ucrt"] {
            println!("cargo:rustc-link-arg-bins=/{a}");
        }
    }
    b.compile("asio_shim");
    println!("cargo:rustc-link-lib=ole32");
    let v = std::env::var("CARGO_PKG_VERSION").unwrap();
    let numbers = v.split(['.', '-']).take(3).collect::<Vec<_>>().join(",");
    embed_resource::compile("app.rc", [format!("VER_NUMBERS={numbers},0"), format!("VER_TEXT=\"{v}\"")]).manifest_optional().unwrap();
}
