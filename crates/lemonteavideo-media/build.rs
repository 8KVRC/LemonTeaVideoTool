//! FFmpeg の DLL（Linux は .so）を実行ファイルから見える場所へコピーする。
//! - OUT_DIR/ffmpeg-bin に置いて link-search に登録 → `cargo run` / `cargo test` が PATH（Linux は LD_LIBRARY_PATH）に追加する
//! - プロファイルディレクトリ（target/debug など）にも置く → exe を直接起動できる（Linux は .cargo/config.toml の rpath で、
//!   exe と同じフォルダを探す）
//!
//! macOS では何もしない（deps/ffmpeg は Homebrew の ffmpeg へのリンクで、ライブラリの中に絶対の場所が書いてある）

use std::path::{Path, PathBuf};

fn main() {
    println!("cargo:rerun-if-env-changed=FFMPEG_DIR");
    let Some(ffmpeg_dir) = std::env::var_os("FFMPEG_DIR") else { return };
    let linux = match std::env::var("CARGO_CFG_TARGET_OS").as_deref() {
        Ok("windows") => false,
        Ok("linux") => true,
        _ => return,
    };
    let bin = Path::new(&ffmpeg_dir).join(if linux { "lib" } else { "bin" });
    // 中の DLL を入れ替えたら写し直す (フォルダを指すと、中のファイルの日時も見る)
    println!("cargo:rerun-if-changed={}", bin.display());
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let local = out.join("ffmpeg-bin");
    std::fs::create_dir_all(&local).unwrap();
    let profile_dir = out.ancestors().find(|p| p.file_name().is_some_and(|n| n == "build")).and_then(Path::parent);
    let Ok(entries) = std::fs::read_dir(&bin) else { return };
    for e in entries.flatten() {
        let p = e.path();
        // Linux は、読み込むときの名前のもの（libavcodec.so.63）だけ。.so と .so.63.x.y は同じものへのリンクか、中身
        let wanted = if linux { e.file_name().to_str().and_then(|n| n.split_once(".so.")).is_some_and(|(_, v)| !v.contains('.')) } else { p.extension().is_some_and(|x| x.eq_ignore_ascii_case("dll")) };
        if wanted {
            let name = p.file_name().unwrap();
            let _ = std::fs::copy(&p, local.join(name));
            if let Some(d) = profile_dir {
                let dst = d.join(name);
                // 大きさか日時が違えば古いもの (使用中で書けないときは、そのままにして知らせる)
                if !same(&p, &dst) && std::fs::copy(&p, &dst).is_err() {
                    println!("cargo:warning={} を新しくできません (使用中なら、閉じてからもう一度ビルドしてください)", dst.display());
                }
            }
        }
    }
    println!("cargo:rustc-link-search=native={}", local.display());
}

/// 写したものが元と同じか (大きさと更新日時。写すと日時も同じになる)
fn same(a: &Path, b: &Path) -> bool {
    let f = |p: &Path| std::fs::metadata(p).ok().map(|m| (m.len(), m.modified().ok()));
    f(b).is_some() && f(a) == f(b)
}
