//! CUDA ランタイムの DLL（cudart / cublas / cublasLt）を実行ファイルの隣へ置く。
//! CUDA 13 では DLL が `bin\x64` にあり PATH に入らないため、exe を直接起動できるようにする。
//! 同じドライブならハードリンク（容量を使わない）、だめならコピー。

use std::path::{Path, PathBuf};

fn main() {
    println!("cargo:rerun-if-env-changed=CUDA_PATH");
    if std::env::var_os("CARGO_FEATURE_CUDA").is_none() {
        return;
    }
    let Some(cuda) = std::env::var_os("CUDA_PATH") else { return };
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let Some(profile_dir) = out.ancestors().find(|p| p.file_name().is_some_and(|n| n == "build")).and_then(Path::parent) else { return };
    for sub in ["bin/x64", "bin"] {
        let Ok(entries) = std::fs::read_dir(Path::new(&cuda).join(sub)) else { continue };
        for e in entries.flatten() {
            let p = e.path();
            let name = p.file_name().unwrap().to_string_lossy().to_ascii_lowercase();
            let wanted = ["cudart64_", "cublas64_", "cublaslt64_"].iter().any(|w| name.starts_with(w)) && name.ends_with(".dll");
            if !wanted {
                continue;
            }
            let dst = profile_dir.join(p.file_name().unwrap());
            let same = dst.metadata().ok().map(|m| m.len()) == p.metadata().ok().map(|m| m.len());
            if !same {
                let _ = std::fs::remove_file(&dst);
                if std::fs::hard_link(&p, &dst).is_err() {
                    let _ = std::fs::copy(&p, &dst);
                }
            }
        }
    }
}
