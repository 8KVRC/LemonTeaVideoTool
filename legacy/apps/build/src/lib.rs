//! アプリの build.rs で共通の仕事: アイコンを入れる・exe に「Windows 5.0 から動く」と書く

/// `gui`: 窓のアプリか (false ならコンソール)
pub fn app(gui: bool) {
    let rc = "../../../assets/icon/app.rc";
    println!("cargo:rerun-if-changed={rc}");
    println!("cargo:rerun-if-changed=../../../assets/icon/lemontea.ico");
    embed_resource::compile(rc, embed_resource::NONE).manifest_optional().unwrap();
    link(gui);
}

/// サブシステムの版を 5.0 (64 ビット版は、XP x64 の 5.2) にする。これより新しいと、Windows 2000 は「有効な Win32 アプリケーションではありません」と断る
pub fn link(gui: bool) {
    if std::env::var("CARGO_CFG_TARGET_FAMILY").is_ok_and(|f| f.split(',').any(|x| x == "rust9x")) {
        let version = if std::env::var("CARGO_CFG_TARGET_ARCH").is_ok_and(|a| a == "x86_64") { "5.2" } else { "5.0" };
        println!("cargo:rustc-link-arg-bins=/SUBSYSTEM:{},{version}", if gui { "WINDOWS" } else { "CONSOLE" });
    }
}
