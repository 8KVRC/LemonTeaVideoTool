// exe にアプリのアイコン（assets/icon/lemontea.ico）を埋め込む
fn main() {
    println!("cargo:rerun-if-changed=../../assets/icon/app.rc");
    println!("cargo:rerun-if-changed=../../assets/icon/lemontea.ico");
    embed_resource::compile("../../assets/icon/app.rc", embed_resource::NONE).manifest_optional().unwrap();

    // 文字起こしの Vulkan のローダー (vulkan-1.dll) を遅延読み込みにする。GPU のドライバーがない PC でも起動できるように
    // (読めなければ lemonteavideo_transcribe::device のフックが Vulkan を使えないことにする)
    // この crate の機能 vulkan は見ない: 一緒に作るほかの crate が有効にすると、機能はまとめられて、ここにも Vulkan がつながる
    // (使わないビルドでは何も起きない。リンカーの「使われていない」の知らせ LNK4199 は出さない)
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg-bins=/DELAYLOAD:vulkan-1.dll");
        println!("cargo:rustc-link-arg-bins=delayimp.lib");
        println!("cargo:rustc-link-arg-bins=/IGNORE:4199");
    }
}
