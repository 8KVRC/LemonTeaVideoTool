//! AI が作った LTV プラグインの置き場所（ソースコードと一緒に置く）。
//!
//! ```text
//! %LOCALAPPDATA%\lemonteavideo\ai_plugins\        (`root`。環境変数 LEMONTEAVIDEO_AI_PLUGINS で変えられる: 試験・自己テスト)
//!   <名前>\plugin.json                            説明（`Manifest`）
//!   <名前>\<名前>.ltvplugin                       DLL（manifest の binary）
//!   <名前>\source\...                             ソースコード（必ず置く。協力者に渡すときも一緒に入れる）
//! %LOCALAPPDATA%\lemonteavideo\ltv_plugin_sdk\    (`sdk_dir`) ヘッダー・API の説明・見本・ひな形（`write_sdk`。MCP が書く）
//! ```
//!
//! - 探すのは `<名前>\` の直下の DLL だけ（`binaries`。source の中のビルドの出力は探さない）
//! - 協力者に渡す ZIP・フォルダの `Plugins\` も同じ並び（`bundle_files` / `list` / `install_package`）
//! - 置いただけでは使わない。利用者が確認の画面で信頼するか、AI (MCP) が信頼したら読み込む（`trust`）

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// 説明のファイルの名前
pub const MANIFEST: &str = "plugin.json";
/// ソースコードのフォルダの名前
pub const SOURCE_DIR: &str = "source";
/// 協力者に渡す ZIP・フォルダの中の、AI が作ったプラグインのフォルダ
pub const BUNDLE_DIR: &str = "Plugins";

/// ソースコードとして写さないフォルダ（ビルドの出力など）
const SKIP_DIRS: &[&str] = &["target", ".git", ".vs", "node_modules", "__pycache__", ".idea"];
/// ソースコードとして写さないファイル（ビルドの出力）
const SKIP_EXTS: &[&str] = &["ltvplugin", "dll", "exe", "obj", "o", "pdb", "lib", "exp", "ilk", "rlib", "rmeta", "a", "so", "dylib"];
/// ソースコードの上限（ファイルの数・合計の大きさ）
const MAX_SOURCE_FILES: usize = 4000;
const MAX_SOURCE_BYTES: u64 = 64 << 20;
/// 読ませる 1 ファイルの上限
pub const MAX_READ_BYTES: u64 = 1 << 20;

/// AI が作ったプラグインの説明（`plugin.json`）
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Manifest {
    /// 名前（フォルダの名前と同じ）
    pub name: String,
    /// 何をするプラグインか
    #[serde(default)]
    pub description: String,
    /// DLL のファイルの名前（このフォルダの中）
    #[serde(default)]
    pub binary: String,
    /// ビルドの仕方（「cargo build --release」など）
    #[serde(default)]
    pub build: String,
    /// 言語（Rust・C など）
    #[serde(default)]
    pub language: String,
    /// 作った AI（エージェントの名前など）
    #[serde(default)]
    pub made_by: String,
    /// 作った・置き直した日時（UNIX 時刻の秒）
    #[serde(default)]
    pub created: u64,
    #[serde(default)]
    pub updated: u64,
    /// DLL の中身の SHA-256
    #[serde(default)]
    pub sha256: String,
    /// 協力者（協力依頼者）から受け取ったもの
    #[serde(default)]
    pub from_collaborator: bool,
}

/// 置いてある AI が作ったプラグイン 1 つ
#[derive(Clone, Debug, PartialEq)]
pub struct AiPlugin {
    pub dir: PathBuf,
    pub manifest: Manifest,
    pub binary: PathBuf,
}

impl AiPlugin {
    pub fn source_dir(&self) -> PathBuf {
        self.dir.join(SOURCE_DIR)
    }

    pub fn has_source(&self) -> bool {
        has_source(&self.dir)
    }
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// 置き場所（`%LOCALAPPDATA%\lemonteavideo\ai_plugins`）
pub fn root() -> Option<PathBuf> {
    if let Some(d) = std::env::var_os("LEMONTEAVIDEO_AI_PLUGINS").filter(|d| !d.is_empty()) {
        return Some(PathBuf::from(d));
    }
    Some(lemonteavideo_core::dirs::local()?.join("lemonteavideo").join("ai_plugins"))
}

/// SDK の写しの置き場所（`%LOCALAPPDATA%\lemonteavideo\ltv_plugin_sdk`）
pub fn sdk_dir() -> Option<PathBuf> {
    root().and_then(|r| r.parent().map(|p| p.join("ltv_plugin_sdk")))
}

/// 名前をフォルダ・ファイルの名前に使える形にする（英数字・`-`・`_` だけ。ほかは `_`）。日本語などを含む名前は、違う名前が
/// 同じフォルダにならないように（あとから入れたものが前のものを上書きする）、元の名前から作る番号を後ろに付ける
pub fn sanitize_name(name: &str) -> String {
    use sha2::Digest;
    let name = name.trim();
    let s: String = name.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).take(64).collect();
    let s = s.trim_matches(|c| c == '_' || c == '-').to_string();
    let s = if s.is_empty() { "plugin".to_string() } else { s };
    if name.is_ascii() {
        return s;
    }
    let h: String = sha2::Sha256::digest(name.as_bytes()).iter().take(4).map(|b| format!("{b:02x}")).collect();
    format!("{s}-{h}")
}

fn read_manifest(dir: &Path) -> Option<Manifest> {
    serde_json::from_str(&std::fs::read_to_string(dir.join(MANIFEST)).ok()?).ok()
}

fn write_manifest(dir: &Path, m: &Manifest) -> Result<(), String> {
    std::fs::write(dir.join(MANIFEST), serde_json::to_string_pretty(m).unwrap_or_default()).map_err(|e| format!("{}: {e}", dir.join(MANIFEST).display()))
}

/// フォルダ `dir`（`plugin.json` のあるフォルダ）のプラグイン
pub fn open(dir: &Path) -> Option<AiPlugin> {
    let manifest = read_manifest(dir)?;
    let named = (!manifest.binary.is_empty()).then(|| dir.join(&manifest.binary)).filter(|p| p.is_file());
    let binary = named.or_else(|| {
        let mut v: Vec<PathBuf> = std::fs::read_dir(dir).ok()?.flatten().map(|e| e.path()).filter(|p| p.is_file() && p.extension().is_some_and(|e| e.eq_ignore_ascii_case("ltvplugin"))).collect();
        v.sort();
        v.into_iter().next()
    })?;
    Some(AiPlugin { dir: dir.to_path_buf(), manifest, binary })
}

/// `root`（置き場所か、協力者に渡す ZIP・フォルダの `Plugins`）の中のプラグイン（名前の順）
pub fn list(root: &Path) -> Vec<AiPlugin> {
    let Ok(rd) = std::fs::read_dir(root) else { return Vec::new() };
    let mut v: Vec<AiPlugin> = rd.flatten().map(|e| e.path()).filter(|p| p.is_dir()).filter_map(|d| open(&d)).collect();
    v.sort_by(|a, b| a.dir.cmp(&b.dir));
    v
}

/// 探す DLL（各プラグインのフォルダの直下のものだけ）
pub fn binaries(root: &Path) -> Vec<PathBuf> {
    list(root).into_iter().map(|p| p.binary).collect()
}

/// DLL `binary` が AI が作ったプラグイン（隣に `plugin.json` がある）なら、そのプラグイン
pub fn of_binary(binary: &Path) -> Option<AiPlugin> {
    let dir = binary.parent()?;
    let p = open(dir)?;
    (crate::trust::key(&p.binary) == crate::trust::key(binary)).then_some(p)
}

fn skip_dir(name: &str) -> bool {
    SKIP_DIRS.iter().any(|d| d.eq_ignore_ascii_case(name))
}

fn skip_file(p: &Path) -> bool {
    p.extension().is_some_and(|e| SKIP_EXTS.iter().any(|x| e.eq_ignore_ascii_case(x)))
}

/// ソースコードのファイル（`dir\source` の中。(中の場所 `/` 区切り, 大きさ)。ビルドの出力は除く）
pub fn source_files(dir: &Path) -> Vec<(String, u64)> {
    fn walk(base: &Path, d: &Path, depth: usize, out: &mut Vec<(String, u64)>) {
        if depth > 16 || out.len() >= MAX_SOURCE_FILES {
            return;
        }
        let Ok(rd) = std::fs::read_dir(d) else { return };
        let mut es: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
        es.sort();
        for p in es {
            let name = p.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            // シンボリックリンク・ジャンクションは辿らない (置き場所の外を写さない)
            let Ok(m) = std::fs::symlink_metadata(&p) else { continue };
            if m.file_type().is_symlink() {
                continue;
            }
            if m.is_dir() {
                if !skip_dir(&name) {
                    walk(base, &p, depth + 1, out);
                }
            } else if m.is_file() && !skip_file(&p) {
                let rel = p.strip_prefix(base).unwrap_or(&p).to_string_lossy().replace('\\', "/");
                out.push((rel, m.len()));
            }
        }
    }
    let mut out = Vec::new();
    let base = dir.join(SOURCE_DIR);
    walk(&base, &base, 0, &mut out);
    out
}

/// ソースコードがある
pub fn has_source(dir: &Path) -> bool {
    !source_files(dir).is_empty()
}

/// 中の場所 `rel` が `..`・絶対パスを含まない
fn safe_rel(rel: &str) -> bool {
    let p = Path::new(rel);
    !rel.is_empty() && p.components().all(|c| matches!(c, std::path::Component::Normal(_)))
}

/// ソースコードの 1 ファイルを読む（AI が安全か確かめるため。`MAX_READ_BYTES` まで。文字として）
pub fn read_source(dir: &Path, rel: &str) -> Result<String, String> {
    if !safe_rel(rel) {
        return Err(tf!("{rel}: source の中の場所 (相対パス) を指定してください"));
    }
    let p = dir.join(SOURCE_DIR).join(rel);
    let m = std::fs::metadata(&p).map_err(|e| format!("{}: {e}", p.display()))?;
    if !m.is_file() {
        return Err(tf!("{} はファイルではありません", p.display()));
    }
    let mut b = Vec::new();
    use std::io::Read;
    std::fs::File::open(&p).and_then(|f| f.take(MAX_READ_BYTES).read_to_end(&mut b)).map_err(|e| format!("{}: {e}", p.display()))?;
    let mut s = String::from_utf8_lossy(&b).into_owned();
    if m.len() > MAX_READ_BYTES {
        s += &tf!("\n... (長いので {} バイトのうち先頭 {} バイトだけ)", m.len(), MAX_READ_BYTES);
    }
    Ok(s)
}

/// フォルダ `src` のソースコードを `dst` に写す（ビルドの出力は写さない。数・大きさの上限を超えたら、途中までは写さずにエラー）
fn copy_source(src: &Path, dst: &Path) -> Result<usize, String> {
    // source_files は `<dir>\source` を見るので、`src` をそのまま見るために親を渡せる形にする
    fn walk(base: &Path, d: &Path, depth: usize, out: &mut Vec<(PathBuf, String, u64)>) {
        // 上限を超えたことが分かるように、1 つ多くまで数える
        if depth > 16 || out.len() > MAX_SOURCE_FILES {
            return;
        }
        let Ok(rd) = std::fs::read_dir(d) else { return };
        for p in rd.flatten().map(|e| e.path()) {
            let name = p.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            let Ok(m) = std::fs::symlink_metadata(&p) else { continue };
            if m.file_type().is_symlink() {
                continue;
            }
            if m.is_dir() {
                if !skip_dir(&name) {
                    walk(base, &p, depth + 1, out);
                }
            } else if m.is_file() && !skip_file(&p) {
                out.push((p.clone(), p.strip_prefix(base).unwrap_or(&p).to_string_lossy().into_owned(), m.len()));
            }
        }
    }
    let mut files = Vec::new();
    walk(src, src, 0, &mut files);
    if files.len() > MAX_SOURCE_FILES {
        return Err(tf!("ソースコードのファイルが多すぎます (上限 {MAX_SOURCE_FILES} 個。ビルドの出力・素材・外部のライブラリーを除いてください)"));
    }
    let total: u64 = files.iter().map(|f| f.2).sum();
    if total > MAX_SOURCE_BYTES {
        return Err(tf!("ソースコードが大きすぎます ({} MB。上限 {} MB。ビルドの出力・素材を除いてください)", total >> 20, MAX_SOURCE_BYTES >> 20));
    }
    for (p, rel, _) in &files {
        let to = dst.join(rel);
        if let Some(d) = to.parent() {
            std::fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
        }
        std::fs::copy(p, &to).map_err(|e| format!("{}: {e}", p.display()))?;
    }
    Ok(files.len())
}

/// AI が作ったプラグインを置く頼み
#[derive(Clone, Debug, Default)]
pub struct InstallRequest {
    pub name: String,
    /// ビルドした DLL（.ltvplugin か .dll）
    pub binary: PathBuf,
    /// ソースコードのフォルダ。None なら置き場所の `<名前>\source` に既にあるもの（そこでビルドしたとき）
    pub source: Option<PathBuf>,
    pub description: String,
    pub build: String,
    pub language: String,
    pub made_by: String,
}

fn same_dir(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => crate::trust::key(a) == crate::trust::key(b),
    }
}

/// この OS の DLL か（先頭の文字で。Windows の PE は MZ、Linux の ELF、macOS の Mach-O は、1 つの CPU 用と、いくつもの CPU 用）
fn looks_like_dll(p: &Path) -> bool {
    use std::io::Read;
    let mut b = Vec::new();
    std::fs::File::open(p).and_then(|f| f.take(4).read_to_end(&mut b)).is_ok() && DLL_HEADS.iter().any(|h| b.starts_with(h))
}

const DLL_HEADS: &[&[u8]] = if cfg!(windows) {
    &[b"MZ"]
} else if cfg!(target_os = "macos") {
    &[&[0xcf, 0xfa, 0xed, 0xfe], &[0xca, 0xfe, 0xba, 0xbe]]
} else {
    &[b"\x7fELF"]
};

/// DLL を `dir` に写す。前の DLL が使われていて上書きできなければ、別の名前で置く（前のものはあとで消す）
fn place_binary(src: &Path, dir: &Path, name: &str) -> Result<String, String> {
    let is_dll = |p: &Path| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("ltvplugin"));
    let mut file = format!("{name}.ltvplugin");
    let target = dir.join(&file);
    // Windows のほかでは、使われているものにも上書きできてしまい、使っている側が落ちる。一度使った名前に戻しても、読み込んだことのある
    // アプリでは前の中身が動く。なので、置くのが 2 回目からなら、いつも新しい名前にする
    let again = || cfg!(not(windows)) && (crate::dll::Library::loaded(&target) || std::fs::read_dir(dir).is_ok_and(|mut d| d.any(|e| e.is_ok_and(|e| is_dll(&e.path())))));
    if !same_dir(src, &target) && (again() || std::fs::copy(src, &target).is_err()) {
        file = (now()..).map(|t| format!("{name}-{t}.ltvplugin")).find(|f| cfg!(windows) || !dir.join(f).exists()).unwrap();
        std::fs::copy(src, dir.join(&file)).map_err(|e| format!("{}: {e}", src.display()))?;
    }
    // 使わなくなった DLL は消してみる (読み込まれているものは消せないので、そのまま)
    if let Ok(rd) = std::fs::read_dir(dir) {
        for p in rd.flatten().map(|e| e.path()) {
            let n = p.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            if n != file && is_dll(&p) {
                let _ = std::fs::remove_file(&p);
            }
        }
    }
    Ok(file)
}

/// 置く前に写しておく仮のフォルダ（捨てるときに消す）
struct Stage {
    dir: PathBuf,
}

impl Stage {
    fn new(dir: &Path) -> Stage {
        Stage { dir: dir.join(format!(".new-{}-{}", std::process::id(), now())) }
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// AI が作ったプラグインを置き場所 `root` に置く（ソースコードと一緒に。ソースコードがなければ断る）。
/// 置いただけでは信頼していない（`trust`）
pub fn install(root: &Path, r: &InstallRequest) -> Result<AiPlugin, String> {
    let name = sanitize_name(&r.name);
    if !r.binary.is_file() {
        return Err(tf!("{} がありません (ビルドした DLL を指定してください)", r.binary.display()));
    }
    if !looks_like_dll(&r.binary) {
        return Err(tf!("{} は DLL ではありません", r.binary.display()));
    }
    let dir = root.join(&name);
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let src_dst = dir.join(SOURCE_DIR);
    // 新しいソースと DLL は、先に置き場所の中の仮の名前に写し、そろってから入れ替える（途中で失敗しても、前のソース・DLL を失わない。
    // DLL は前のソースの中（`source\\target\\release`）でビルドしたものかもしれない）
    let stage = Stage::new(&dir);
    let staged_bin = stage.dir.join("new.dll");
    let mut new_source = false;
    if let Some(src) = &r.source {
        if !src.is_dir() {
            return Err(tf!("ソースコードのフォルダ {} がありません", src.display()));
        }
        if !same_dir(src, &src_dst) {
            if std::fs::canonicalize(src).ok().zip(std::fs::canonicalize(&dir).ok()).is_some_and(|(s, d)| d.starts_with(&s) || s.starts_with(&d)) {
                return Err(tf!("ソースコードのフォルダ {} が置き場所 {} と重なっています。{} に置くか、別のフォルダを指定してください", src.display(), dir.display(), src_dst.display()));
            }
            copy_source(src, &stage.dir.join(SOURCE_DIR))?;
            new_source = true;
        }
    }
    if !has_source(if new_source { &stage.dir } else { &dir }) {
        return Err(tf!(
            "ソースコードがありません。AI が作ったプラグインはソースコードと一緒に置きます ({} にソースを置くか、source にソースのフォルダを指定してください)",
            src_dst.display()
        ));
    }
    std::fs::create_dir_all(&stage.dir).and_then(|_| std::fs::copy(&r.binary, &staged_bin)).map_err(|e| format!("{}: {e}", r.binary.display()))?;
    // 前の版のソースは置き換える (このアプリが作った写しだけ)。前のものは DLL を置き終えるまで残す
    let old_source = stage.dir.join("old-source");
    if new_source {
        if src_dst.is_dir() {
            std::fs::rename(&src_dst, &old_source).map_err(|e| format!("{}: {e}", src_dst.display()))?;
        }
        if let Err(e) = std::fs::rename(stage.dir.join(SOURCE_DIR), &src_dst) {
            let _ = std::fs::rename(&old_source, &src_dst);
            return Err(format!("{}: {e}", src_dst.display()));
        }
    }
    let file = place_binary(&staged_bin, &dir, &name).inspect_err(|_| {
        if old_source.is_dir() && std::fs::rename(&src_dst, stage.dir.join("failed-source")).is_ok() {
            let _ = std::fs::rename(&old_source, &src_dst);
        }
    })?;
    drop(stage);
    let sha256 = crate::trust::sha256_file(&dir.join(&file)).unwrap_or_default();
    let old = read_manifest(&dir);
    let m = Manifest {
        name: name.clone(),
        description: r.description.clone(),
        binary: file,
        build: r.build.clone(),
        language: r.language.clone(),
        made_by: r.made_by.clone(),
        created: old.as_ref().map(|o| o.created).filter(|c| *c > 0).unwrap_or_else(now),
        updated: now(),
        sha256,
        from_collaborator: false,
    };
    write_manifest(&dir, &m)?;
    open(&dir).ok_or_else(|| tf!("{} を置けませんでした", dir.display()))
}

/// 協力者に渡す ZIP・フォルダに入れるファイル: (元の場所, `Plugins/` の中の場所 `/` 区切り)。ソースコードがなければ Err（入れない）
pub fn bundle_files(p: &AiPlugin) -> Result<Vec<(PathBuf, String)>, String> {
    let name = p.dir.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| sanitize_name(&p.manifest.name));
    let src = source_files(&p.dir);
    if src.is_empty() {
        return Err(tf!("{}: ソースコードがないので入れません (AI が作ったプラグインはソースコードと一緒に渡します)", p.manifest.name));
    }
    let bin = p.binary.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let mut v = vec![(p.dir.join(MANIFEST), format!("{name}/{MANIFEST}")), (p.binary.clone(), format!("{name}/{bin}"))];
    v.extend(src.into_iter().map(|(rel, _)| (p.dir.join(SOURCE_DIR).join(&rel), format!("{name}/{SOURCE_DIR}/{rel}"))));
    Ok(v)
}

/// 協力者から受け取ったプラグイン（`Plugins\<名前>`）を置き場所 `root` に写す。同じ中身のものが置いてあればそれを返す。
/// 名前が同じで中身が違うものがあれば、`<名前>_2` などに置く（利用者のプラグインを上書きしない）
pub fn install_package(root: &Path, pkg: &AiPlugin) -> Result<AiPlugin, String> {
    if !pkg.has_source() {
        return Err(tf!("{}: ソースコードがないので使いません", pkg.manifest.name));
    }
    let sha = crate::trust::sha256_file(&pkg.binary).ok_or_else(|| tf!("{} を読めません", pkg.binary.display()))?;
    let base = sanitize_name(&pkg.manifest.name);
    for k in 1..100 {
        let name = if k == 1 { base.clone() } else { format!("{base}_{k}") };
        let dir = root.join(&name);
        if let Some(have) = open(&dir) {
            if crate::trust::sha256_file(&have.binary).as_deref() == Some(sha.as_str()) {
                return Ok(have);
            }
            continue;
        }
        if dir.exists() {
            continue;
        }
        std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        copy_source(&pkg.source_dir(), &dir.join(SOURCE_DIR))?;
        let file = format!("{name}.ltvplugin");
        std::fs::copy(&pkg.binary, dir.join(&file)).map_err(|e| format!("{}: {e}", pkg.binary.display()))?;
        let m = Manifest { name: name.clone(), binary: file, sha256: sha.clone(), from_collaborator: true, updated: now(), ..pkg.manifest.clone() };
        write_manifest(&dir, &m)?;
        return open(&dir).ok_or_else(|| tf!("{} を置けませんでした", dir.display()));
    }
    Err(tf!("{}: 置く名前を決められません", pkg.manifest.name))
}

// ---------------------------------------------------------------------------
// SDK の写し（AI がプラグインを作るときに読む）
// ---------------------------------------------------------------------------

/// 写すファイル: (SDK の中の場所, 中身)
const SDK_FILES: &[(&str, &str)] = &[
    ("ltv_plugin.h", include_str!("../../../sdk/ltv_plugin.h")),
    ("LTV_PLUGIN_API.md", include_str!("../../../docs/LTV_PLUGIN_API.md")),
    ("ltv_abi.rs", include_str!("ltv_abi.rs")),
    ("ltv_lang.rs", include_str!("ltv_lang.rs")),
    ("samples/lib.rs", include_str!("../../../plugins/ltv-samples/src/lib.rs")),
    ("samples/video.rs", include_str!("../../../plugins/ltv-samples/src/video.rs")),
    ("samples/wav_output.rs", include_str!("../../../plugins/ltv-samples/src/wav_output.rs")),
    ("samples/post_export.rs", include_str!("../../../plugins/ltv-samples/src/post_export.rs")),
    ("template-rust/Cargo.toml", TEMPLATE_CARGO),
    ("template-rust/src/lib.rs", TEMPLATE_LIB),
    ("template-rust/src/ltv_abi.rs", include_str!("ltv_abi.rs")),
    ("template-rust/src/ltv_lang.rs", include_str!("ltv_lang.rs")),
    ("README.md", SDK_README),
];

const TEMPLATE_CARGO: &str = r#"[package]
name = "my_ltv_effect"
version = "0.1.0"
edition = "2024"

[lib]
crate-type = ["cdylib"]

# 単独でビルドする (親のフォルダのワークスペースに入らない)
[workspace]

[profile.release]
opt-level = 3
"#;

const TEMPLATE_LIB: &str = r##"//! LTV プラグインのひな形 (映像のエフェクト 1 つ)。名前・ID・値・render の中身を書き換えて使う。
//! ビルド: cargo build --release → target/release/my_ltv_effect.dll (MCP の install_ltv_plugin の binary に渡す)

mod ltv_abi;
mod ltv_lang;
use ltv_abi::*;
use std::ffi::c_void;

/// 画面に出す文の訳: [日本語 (原文), 英語, 簡体中国語, 繁体中国語, 韓国語]。名前・説明・値の名前・選択肢を変えたらここも直す。
/// エラーなどの文は ltv_lang::tr("…")・ltv_lang::tf!("{path} を開けません", path = …) で書き、同じように足す
static TEXTS: &[ltv_lang::Row] = &[
    ["わたしのエフェクト", "My effect", "我的效果", "我的效果", "나의 효과"],
    ["AI が作った映像のエフェクトのひな形", "Template for an AI-made video effect", "AI 制作的视频效果模板", "AI 製作的視訊效果範本", "AI가 만든 영상 효과 템플릿"],
    ["強さ", "Strength", "强度", "強度", "강도"],
];

const PARAM_COUNT: usize = 1;
static PARAMS: [ltv_param_desc; PARAM_COUNT] = [ltv_param_desc {
    struct_size: std::mem::size_of::<ltv_param_desc>() as u32,
    id: c"amount".as_ptr(),
    name: c"強さ".as_ptr(),
    ty: LTV_PARAM_FLOAT,
    min_value: 0.0,
    max_value: 1.0,
    default_value: 0.5,
    choices: std::ptr::null(),
    choice_count: 0,
    default_text: std::ptr::null(),
    unit: std::ptr::null(),
}];

fn number(v: *const ltv_values, id: &str, def: f64) -> f64 {
    let Some(v) = (unsafe { v.as_ref() }) else { return def };
    (0..v.count as usize).map(|i| unsafe { &*v.items.add(i) }).find(|x| unsafe { cstr(x.id) } == id).map(|x| x.number).unwrap_or(def)
}

struct Inst;

unsafe extern "C" fn create(_host: *const ltv_host) -> *mut c_void {
    Box::into_raw(Box::new(Inst)) as *mut c_void
}

unsafe extern "C" fn destroy(i: *mut c_void) {
    if !i.is_null() {
        drop(unsafe { Box::from_raw(i as *mut Inst) });
    }
}

/// 1 フレームを書き換える (RGBA。8 ビットか 32 ビット float。ストレートアルファ)。panic は外へ出さない
unsafe extern "C" fn render(_i: *mut c_void, _info: *const ltv_video_frame_info, params: *const ltv_values, image: *mut ltv_image) -> i32 {
    let r = std::panic::catch_unwind(|| {
        let Some(img) = (unsafe { image.as_mut() }) else { return LTV_ERROR };
        let amount = number(params, "amount", 0.5) as f32;
        for y in 0..img.height as usize {
            let row = unsafe { (img.data as *mut u8).add(y * img.stride as usize) };
            for x in 0..img.width as usize {
                match img.format {
                    LTV_PIXEL_RGBA8 => {
                        let p = unsafe { std::slice::from_raw_parts_mut(row.add(x * 4), 4) };
                        // 例: 白黒に近づける
                        let l = 0.2126 * p[0] as f32 + 0.7152 * p[1] as f32 + 0.0722 * p[2] as f32;
                        for c in p.iter_mut().take(3) {
                            *c = (*c as f32 + (l - *c as f32) * amount).round().clamp(0.0, 255.0) as u8;
                        }
                    }
                    LTV_PIXEL_RGBA32F => {
                        let p = unsafe { std::slice::from_raw_parts_mut((row as *mut f32).add(x * 4), 4) };
                        let l = 0.2126 * p[0] + 0.7152 * p[1] + 0.0722 * p[2];
                        for c in p.iter_mut().take(3) {
                            *c += (l - *c) * amount;
                        }
                    }
                    _ => return LTV_ERROR,
                }
            }
        }
        LTV_OK
    });
    r.unwrap_or(LTV_ERROR)
}

struct Api(ltv_video_effect);
unsafe impl Sync for Api {}
static API: Api = Api(ltv_video_effect {
    struct_size: std::mem::size_of::<ltv_video_effect>() as u32,
    pixel_formats: (1 << LTV_PIXEL_RGBA8) | (1 << LTV_PIXEL_RGBA32F),
    create: Some(create),
    destroy: Some(destroy),
    render: Some(render),
    color_flags: 0,
});

struct Desc(ltv_plugin_desc);
unsafe impl Sync for Desc {}
static DESC: Desc = Desc(ltv_plugin_desc {
    struct_size: std::mem::size_of::<ltv_plugin_desc>() as u32,
    kind: LTV_KIND_VIDEO_EFFECT,
    // 重ならない ID (「作者.名前」など)。プロジェクトに "ltv:<id>" で保存される
    id: c"ai.example.my_effect".as_ptr(),
    name: c"わたしのエフェクト".as_ptr(),
    vendor: c"AI".as_ptr(),
    version: c"0.1.0".as_ptr(),
    description: c"AI が作った映像のエフェクトのひな形".as_ptr(),
    params: &PARAMS as *const [ltv_param_desc; PARAM_COUNT] as *const ltv_param_desc,
    param_count: PARAM_COUNT as u32,
    api: &API.0 as *const ltv_video_effect as *const c_void,
});

struct Ptrs([*const ltv_plugin_desc; 1]);
unsafe impl Sync for Ptrs {}
static PTRS: Ptrs = Ptrs([&DESC.0]);
struct List(ltv_plugin_list);
unsafe impl Sync for List {}
static LIST: List = List(ltv_plugin_list {
    struct_size: std::mem::size_of::<ltv_plugin_list>() as u32,
    api_major: LTV_API_MAJOR,
    api_minor: LTV_API_MINOR,
    plugins: &PTRS.0 as *const [*const ltv_plugin_desc; 1] as *const *const ltv_plugin_desc,
    count: 1,
    language: ltv_lang::SOURCE,
    translate: Some(ltv_lang::translate),
});

/// DLL が公開する唯一の関数
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ltv_plugin_entry(host: *const ltv_host) -> *const ltv_plugin_list {
    if host.is_null() || unsafe { (*host).api_major } != LTV_API_MAJOR {
        return std::ptr::null();
    }
    ltv_lang::init(host, TEXTS);
    &LIST.0
}
"##;

const SDK_README: &str = r#"# LTV プラグインの SDK (LemonTea Video Tool)

AI エージェントが、利用者の求める機能が LemonTea Video Tool にないときに、LTV プラグイン (C ABI の DLL) を作って足すための資料です。

- ltv_plugin.h          C のヘッダー (API の型の正本)
- LTV_PLUGIN_API.md     API の説明 (種類: 映像のエフェクト・音声の出力・書き出しのあと・素材の読み込み)
- ltv_abi.rs            Rust で使う同じ型 (std だけに依存。mod で取り込める)
- ltv_lang.rs           Rust で文を 5 つの言語 (日本語・英語・簡体中国語・繁体中国語・韓国語) にする道具
- samples/              見本 (Rust。映像のエフェクト・WAV に書く音声の出力・書き出しのあと)
- template-rust/        ひな形 (映像のエフェクト 1 つ。そのままビルドできる)

## 作り方 (Rust の例)

1. template-rust を %LOCALAPPDATA%\lemonteavideo\ai_plugins\<名前>\source に写す (ソースはここに置いたままにする)
2. Cargo.toml の name、src/lib.rs の ID・名前・値・render を書き換える。画面に出す文は TEXTS に 5 言語の訳を書く (少なくとも英語)
3. そのフォルダで cargo build --release (x64 の Windows 向け。DLL は target\release\<name>.dll)
4. MCP の install_ltv_plugin に name・binary (DLL)・description を渡す。ソースはそのフォルダのまま残る
5. 利用者が画面の確認で信頼すると使える (環境設定で許されていれば MCP の trust_plugin でも信頼できる)
6. list_plugins に ltv:<ID> が出たら、edit の set_clip_plugins などで使う

C で作るなら ltv_plugin.h を取り込み、ltv_plugin_entry を __declspec(dllexport) で公開する DLL を作る (cl /LD など)。
"#;

/// SDK を `dir` に写す（同じ中身のファイルは書き直さない）。写したファイルの場所を返す
pub fn write_sdk(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let mut out = Vec::new();
    for (rel, text) in SDK_FILES {
        let p = dir.join(rel);
        if let Some(d) = p.parent() {
            std::fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
        }
        if std::fs::read_to_string(&p).ok().as_deref() != Some(*text) {
            std::fs::write(&p, text).map_err(|e| format!("{}: {e}", p.display()))?;
        }
        out.push(p);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ltv_ai_test_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn fake_dll(p: &Path, body: &[u8]) {
        let mut b = DLL_HEADS[0].to_vec();
        b.extend_from_slice(body);
        std::fs::write(p, b).unwrap();
    }

    #[test]
    fn install_requires_source_and_bundles_it() {
        let t = tmp("install");
        let root = t.join("ai_plugins");
        let work = t.join("work");
        std::fs::create_dir_all(work.join("src")).unwrap();
        std::fs::create_dir_all(work.join("target").join("release")).unwrap();
        std::fs::write(work.join("Cargo.toml"), "[package]").unwrap();
        std::fs::write(work.join("src").join("lib.rs"), "// hi").unwrap();
        let dll = work.join("target").join("release").join("x.dll");
        fake_dll(&dll, b"one");
        // ソースがないと断る
        let r = install(&root, &InstallRequest { name: "My Fx!".into(), binary: dll.clone(), ..Default::default() });
        assert!(r.is_err(), "{r:?}");
        // DLL でないものは断る
        std::fs::write(t.join("not.dll"), "text").unwrap();
        assert!(install(&root, &InstallRequest { name: "a".into(), binary: t.join("not.dll"), source: Some(work.clone()), ..Default::default() }).is_err());
        // ソースと一緒なら置ける (target・DLL は写さない)
        let p = install(&root, &InstallRequest { name: "My Fx!".into(), binary: dll.clone(), source: Some(work.clone()), description: "d".into(), ..Default::default() }).unwrap();
        assert_eq!(p.manifest.name, "My_Fx");
        assert_eq!(p.binary, root.join("My_Fx").join("My_Fx.ltvplugin"));
        let files: Vec<String> = source_files(&p.dir).into_iter().map(|f| f.0).collect();
        assert_eq!(files, vec!["Cargo.toml".to_string(), "src/lib.rs".to_string()]);
        assert_eq!(binaries(&root), vec![p.binary.clone()]);
        assert_eq!(of_binary(&p.binary).map(|x| x.manifest.name), Some("My_Fx".into()));
        assert!(!p.manifest.sha256.is_empty());
        // 読む: 中の場所だけ (.. は断る)
        assert_eq!(read_source(&p.dir, "src/lib.rs").unwrap(), "// hi");
        assert!(read_source(&p.dir, "../plugin.json").is_err());
        // 渡す: manifest・DLL・ソース
        let b = bundle_files(&p).unwrap();
        let rels: Vec<&str> = b.iter().map(|x| x.1.as_str()).collect();
        assert_eq!(rels, vec!["My_Fx/plugin.json", "My_Fx/My_Fx.ltvplugin", "My_Fx/source/Cargo.toml", "My_Fx/source/src/lib.rs"]);
        // 受け取った側: 同じ並びの Plugins から置く。同じ中身なら同じもの、違う中身なら別の名前
        let pkg_root = t.join("pkg").join(BUNDLE_DIR);
        for (src, rel) in &b {
            let to = pkg_root.join(rel);
            std::fs::create_dir_all(to.parent().unwrap()).unwrap();
            std::fs::copy(src, to).unwrap();
        }
        let pkgs = list(&pkg_root);
        assert_eq!(pkgs.len(), 1);
        let other = t.join("other_root");
        let a = install_package(&other, &pkgs[0]).unwrap();
        assert!(a.manifest.from_collaborator);
        assert_eq!(install_package(&other, &pkgs[0]).unwrap().dir, a.dir);
        fake_dll(&pkgs[0].binary, b"changed");
        let c = install_package(&other, &pkgs[0]).unwrap();
        assert_eq!(c.dir, other.join("My_Fx_2"));
        // ソースのない受け取ったものは使わない
        std::fs::remove_dir_all(pkgs[0].source_dir()).unwrap();
        assert!(install_package(&other, &pkgs[0]).is_err());
        assert!(bundle_files(&pkgs[0]).is_err());
        let _ = std::fs::remove_dir_all(&t);
    }

    #[test]
    fn install_in_place_and_sdk() {
        let t = tmp("inplace");
        let root = t.join("ai_plugins");
        // 置き場所の source でビルドしたとき (source を指定しない)
        let src = root.join("fx").join(SOURCE_DIR);
        std::fs::create_dir_all(src.join("src")).unwrap();
        std::fs::write(src.join("src").join("lib.rs"), "//").unwrap();
        let dll = t.join("fx.dll");
        fake_dll(&dll, b"1");
        let p = install(&root, &InstallRequest { name: "fx".into(), binary: dll.clone(), ..Default::default() }).unwrap();
        assert!(p.has_source());
        // 置き直し: 前の DLL は残らない
        fake_dll(&dll, b"2");
        let p2 = install(&root, &InstallRequest { name: "fx".into(), binary: dll, ..Default::default() }).unwrap();
        assert_ne!(p2.manifest.sha256, p.manifest.sha256);
        assert_eq!(binaries(&root).len(), 1);
        // SDK
        let files = write_sdk(&t.join("sdk")).unwrap();
        assert!(files.iter().any(|f| f.ends_with("ltv_plugin.h")));
        assert!(t.join("sdk").join("template-rust").join("src").join("ltv_abi.rs").is_file());
        assert_eq!(sanitize_name("  "), "plugin");
        // 日本語の名前: 違う名前は違うフォルダに、同じ名前は同じフォルダに。できた名前はもう変わらない
        let (a, b) = (sanitize_name("白黒"), sanitize_name("セピア"));
        assert!(a.starts_with("plugin-") && a != b, "{a} {b}");
        assert_eq!(a, sanitize_name(" 白黒 "));
        assert_eq!(a, sanitize_name(&a));
        assert_ne!(sanitize_name("fx-白黒"), sanitize_name("fx-ぼかし"));
        assert_eq!(sanitize_name("my fx"), "my_fx");
        let _ = std::fs::remove_dir_all(&t);
    }
}
