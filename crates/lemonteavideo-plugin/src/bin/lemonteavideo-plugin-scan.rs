//! プラグインを 1 つ調べて結果を JSON で書く（`lemonteavideo-plugin-scan --plugin-scan <ファイル>`）。
//! 動画編集は自分の exe（`lemonteavideo.exe --plugin-scan`）で同じことをする。これは試験と手での確かめ用
fn main() {
    let args: Vec<String> = std::env::args().collect();
    let Some(path) = args.iter().position(|a| a == "--plugin-scan").and_then(|i| args.get(i + 1)) else {
        eprintln!("使い方: lemonteavideo-plugin-scan --plugin-scan <ファイル>");
        std::process::exit(2);
    };
    std::process::exit(lemonteavideo_plugin::scan::child_main(std::path::Path::new(path)));
}
