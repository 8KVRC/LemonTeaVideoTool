// exe にアプリのアイコン（assets/icon/lemontea.ico）を埋め込む
fn main() {
    println!("cargo:rerun-if-changed=../../assets/icon/app.rc");
    println!("cargo:rerun-if-changed=../../assets/icon/lemontea.ico");
    embed_resource::compile("../../assets/icon/app.rc", embed_resource::NONE).manifest_optional().unwrap();
}
