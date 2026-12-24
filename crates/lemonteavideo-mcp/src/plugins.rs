//! AI が作る LTV プラグインのツール: SDK と作り方 (`ltv_plugin_sdk`)・置く (`install_ltv_plugin`)・信頼する (`trust_plugin`)・
//! 一覧 (`list_ai_plugins`)・ソースコードを読む (`get_plugin_source`)。置き場所と信頼の仕組みは `lemonteavideo_plugin::{ai, trust}`。
//!
//! - 置いたプラグインは信頼していない。調べた結果 (`plugin_cache.json`) に「確認を待つ」印で足すので、動画編集の画面が起動していれば
//!   (1 秒ごとに読み直して) 利用者に確認の画面を出す
//! - 信頼は、利用者が環境設定の「MCP からプラグインを信頼できる」をオンにしているときだけ (`Trust::allow_mcp`)。
//!   信頼したファイルはこのプロセスから `lemonteavideo.exe --plugin-scan` で調べ、結果を書く (画面も読み直す)

use anyhow::{Context, Result, anyhow, bail};
use lemonteavideo_plugin::{ai, registry, scan, trust};
use serde_json::{Value, json};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

pub const TOOL_NAMES: &[&str] = &["ltv_plugin_sdk", "install_ltv_plugin", "trust_plugin", "list_ai_plugins", "get_plugin_source"];

/// ツールの定義（`tools::list` に足す）
pub fn list() -> Vec<Value> {
    vec![
        json!({
            "name": "ltv_plugin_sdk",
            "description": "利用者の求める機能が LemonTea Video Tool に (edit のコマンド・list_effects・list_plugins に) ないとき、AI エージェントが LTV プラグイン (C ABI の DLL。映像のエフェクト・音声の出力・書き出しのあと・素材の読み込み) を作って足せる。このツールは SDK (C のヘッダー・API の説明・Rust の型・見本・そのままビルドできるひな形) を %LOCALAPPDATA%\\lemonteavideo\\ltv_plugin_sdk に書き出し、作り方・置き場所・ソースコードの保管・信頼の手順を返す。作る前に呼ぶ。",
            "inputSchema": {"type": "object", "properties": {}}
        }),
        json!({
            "name": "install_ltv_plugin",
            "description": "AI が作ってビルドした LTV プラグインを、ソースコードと一緒に %LOCALAPPDATA%\\lemonteavideo\\ai_plugins\\<name> に置く (DLL は <name>.ltvplugin、ソースは source\\、説明は plugin.json)。ソースコードがなければ断る (協力者に渡すときもソースと一緒に渡すため)。置いただけでは使えない: 利用者が動画編集の画面の確認で信頼するか、trust: true (または trust_plugin。利用者が環境設定で許しているときだけ) で信頼すると読み込む。同じ name で置き直すと前の版を置き換える。",
            "inputSchema": {"type": "object", "properties": {
                "name": {"type": "string", "description": "プラグインの名前 (英数字・-・_。フォルダの名前になる)"},
                "binary": {"type": "string", "description": "ビルドした DLL (.dll か .ltvplugin) の絶対パス"},
                "source_dir": {"type": "string", "description": "ソースコードのフォルダの絶対パス (target・.git・ビルドの出力は写さない)。省略は ai_plugins\\<name>\\source (そこで作ってビルドしたとき)"},
                "description": {"type": "string", "description": "何をするプラグインか (利用者の確認の画面に出る)"},
                "build": {"type": "string", "description": "ビルドの仕方 (例 \"cargo build --release\")"},
                "language": {"type": "string", "description": "言語 (Rust・C など)"},
                "made_by": {"type": "string", "description": "作った AI (エージェントの名前)"},
                "trust": {"type": "boolean", "description": "置いたあとに信頼して読み込む (利用者が環境設定で AI からの信頼を許しているときだけ。既定 false = 利用者の確認を待つ)"}
            }, "required": ["name", "binary", "description"]}
        }),
        json!({
            "name": "trust_plugin",
            "description": "プラグインのファイルを信頼して読み込む (trust: false で信頼しない・やめる)。信頼できるのは、利用者が動画編集の環境設定「MCP からプラグインを信頼できる」をオンにしているときだけ (既定オン。オフなら利用者に画面の確認で信頼してもらう)。name は AI が作ったプラグイン (list_ai_plugins の名前)、path はプラグインのファイル (.ltvplugin・.clap・.vst3・.ofx) か、協力者から受け取った ZIP・フォルダの Plugins\\<名前> のフォルダ (信頼すると ai_plugins に写して使う)。受け取ったものは、先に get_plugin_source でソースコードを読み、安全か確かめてから信頼すること。",
            "inputSchema": {"type": "object", "properties": {
                "name": {"type": "string"}, "path": {"type": "string"},
                "trust": {"type": "boolean", "description": "既定 true"}
            }}
        }),
        json!({
            "name": "list_ai_plugins",
            "description": "AI が作った LTV プラグインの一覧 (%LOCALAPPDATA%\\lemonteavideo\\ai_plugins): 名前・説明・作った AI・DLL・ソースコードの場所とファイルの数・信頼しているか・中のプラグインの ID (信頼して調べたもの。edit の set_clip_plugins などの id)。folder に協力者から受け取ったプロジェクトのフォルダを渡すと、その Plugins\\ にある受け取ったプラグインも出す。AI からの信頼が許されているかも出す。",
            "inputSchema": {"type": "object", "properties": {
                "folder": {"type": "string", "description": "協力者から受け取ったプロジェクト (.ltvproj) のあるフォルダ"}
            }}
        }),
        json!({
            "name": "get_plugin_source",
            "description": "AI が作ったプラグインのソースコードを読む (安全か確かめるため。協力者の AI が作ったものを信頼する前など)。file を省くとファイルの一覧と plugin.json、file (source\\ の中の相対パス) を渡すとその中身 (1 MB まで)。name は list_ai_plugins の名前、path はプラグインのフォルダ (受け取った ZIP・フォルダの Plugins\\<名前> も)。",
            "inputSchema": {"type": "object", "properties": {
                "name": {"type": "string"}, "path": {"type": "string"},
                "file": {"type": "string"}
            }}
        }),
    ]
}

fn root() -> Result<PathBuf> {
    ai::root().context("%LOCALAPPDATA% が分かりません")
}

fn opt<'a>(a: &'a Value, k: &str) -> Option<&'a str> {
    a.get(k).and_then(Value::as_str).filter(|s| !s.is_empty())
}

pub fn call(name: &str, a: &Value) -> Result<String> {
    // 画面が書き換えた結果・設定を読み直す
    registry::reload_if_changed();
    match name {
        "ltv_plugin_sdk" => sdk(),
        "install_ltv_plugin" => install(a),
        "trust_plugin" => trust_plugin(a),
        "list_ai_plugins" => list_ai(a),
        "get_plugin_source" => source(a),
        _ => bail!("不明なツール {name}"),
    }
}

fn allow_text(allow: bool) -> &'static str {
    if allow {
        "AI からの信頼: 許されている (trust_plugin・install_ltv_plugin の trust: true で信頼できる)"
    } else {
        "AI からの信頼: 利用者が環境設定で切っている (信頼は利用者が動画編集の画面の確認で行う)"
    }
}

fn sdk() -> Result<String> {
    let dir = ai::sdk_dir().context("%LOCALAPPDATA% が分かりません")?;
    let files = ai::write_sdk(&dir).map_err(|e| anyhow!(e))?;
    let root = root()?;
    let allow = registry::catalog().config.trust.allow_mcp;
    let mut t = format!("LTV プラグインの SDK を書き出しました: {}\n", dir.display());
    for f in &files {
        let _ = writeln!(t, "- {}", f.display());
    }
    let _ = write!(
        t,
        "\n作り方:\n\
         1. LTV_PLUGIN_API.md を読み、種類 (映像のエフェクト LTV_KIND_VIDEO_EFFECT・音声の出力・書き出しのあと・素材の読み込み) を決める。型の正本は ltv_plugin.h (Rust なら ltv_abi.rs を src に写して mod で使う)\n\
         2. ソースは {root}\\<名前>\\source に置いて作る (template-rust をそこへ写すのが早い。Cargo.toml の name、src/lib.rs の ID (重ならない「作者.名前」)・名前・値・render を書き換える)。ソースはそこに残す (利用者が見られ、協力者にもソースと一緒に渡すため)\n\
         3. そのフォルダで cargo build --release (Windows x64 の DLL。C なら cl /LD で ltv_plugin_entry を公開する)\n\
         4. install_ltv_plugin {{name, binary: <DLL>, description, build, language, made_by}} で置く (source_dir を省くと {root}\\<名前>\\source のまま)\n\
         5. 信頼: 利用者が動画編集の画面の確認で信頼するか、許されていれば trust_plugin {{name}} (install_ltv_plugin の trust: true でも)\n\
         6. list_plugins に ltv:<ID> が出たら、edit の set_clip_plugins (映像) などで使う。値の鍵は宣言した id\n\
         注意: panic・C++ の例外を DLL の外へ出さない。DLL は読み込んだら解放されないので、置き直した版は画面を起動し直すと使われる。\n\
         {}\n",
        allow_text(allow),
        root = root.display()
    );
    Ok(t)
}

/// 信頼してよいか（利用者の設定）
fn ensure_allowed() -> Result<()> {
    if !registry::catalog().config.trust.allow_mcp {
        bail!("利用者が環境設定で「MCP からプラグインを信頼できる」を切っています。動画編集の画面のプラグインの確認で信頼するよう、利用者に頼んでください");
    }
    Ok(())
}

/// 調べる exe（このサーバーの隣の lemonteavideo.exe）
fn scanner() -> Option<PathBuf> {
    let p = std::env::current_exe().ok()?.parent()?.join(if cfg!(windows) { "lemonteavideo.exe" } else { "lemonteavideo" });
    p.is_file().then_some(p)
}

/// 信頼して調べ、調べた結果に書く。中のプラグインの説明を返す
fn trust_and_scan(path: &Path) -> Result<String> {
    registry::trust_files(&[path.to_path_buf()], true).map_err(|e| anyhow!(e))?;
    let Some(exe) = scanner() else {
        registry::merge_entries(vec![scan::pending_entry(path, &scan::Cache::default())], true);
        return Ok(format!("{} を信頼しました。調べる lemonteavideo.exe が見つからないので、動画編集の画面を起動したとき (または「探し直す」) に読み込みます", path.display()));
    };
    let e = scan::inspect_out_of_process(&exe, path, scan::TIMEOUT);
    let mut t = format!("{} を信頼しました。", path.display());
    match &e.error {
        Some(err) => {
            let _ = write!(t, "調べたら使えませんでした: {err}");
        }
        None if e.plugins.is_empty() => t += "中にプラグインがありません (ltv_plugin_entry が一覧を返すか確かめてください)",
        None => {
            t += "中のプラグイン:";
            for p in &e.plugins {
                let _ = write!(t, "\n- {} \"{}\" ({}・値 {} 個)", p.id, p.name, p.kind.label(), p.params.len());
            }
            t += "\nlist_plugins で値の一覧を見られます";
        }
    }
    registry::merge_entries(vec![e], true);
    Ok(t)
}

fn install(a: &Value) -> Result<String> {
    let root = root()?;
    let name = opt(a, "name").context("name を指定してください")?;
    let req = ai::InstallRequest {
        name: name.to_string(),
        binary: PathBuf::from(opt(a, "binary").context("binary (ビルドした DLL) を指定してください")?),
        source: opt(a, "source_dir").map(PathBuf::from),
        description: opt(a, "description").unwrap_or_default().to_string(),
        build: opt(a, "build").unwrap_or_default().to_string(),
        language: opt(a, "language").unwrap_or_default().to_string(),
        made_by: opt(a, "made_by").unwrap_or_default().to_string(),
    };
    let want_trust = a.get("trust").and_then(Value::as_bool).unwrap_or(false);
    if want_trust {
        ensure_allowed()?;
    }
    let p = ai::install(&root, &req).map_err(|e| anyhow!(e))?;
    let n = ai::source_files(&p.dir).len();
    let mut t = format!("置きました: {}\nDLL: {}\nソースコード: {} ({n} 個のファイル)\n", p.dir.display(), p.binary.display(), p.source_dir().display());
    if want_trust {
        t += &trust_and_scan(&p.binary)?;
    } else {
        // 確認を待つ印で調べた結果に足す (画面が起動していれば確認の画面を出す)
        registry::merge_entries(vec![scan::pending_entry(&p.binary, &scan::Cache::default())], true);
        let _ = write!(
            t,
            "まだ信頼していないので使えません。利用者が動画編集の画面の確認で信頼すると読み込みます (画面が起動していれば確認の画面が出ます)。{}",
            allow_text(registry::catalog().config.trust.allow_mcp)
        );
    }
    Ok(t)
}

/// name・path から、AI が作ったプラグイン（置いたもの・受け取ったもの）か、ふつうのファイル
enum Target {
    Ai(ai::AiPlugin),
    File(PathBuf),
}

fn target(a: &Value) -> Result<Target> {
    if let Some(n) = opt(a, "name") {
        let dir = root()?.join(ai::sanitize_name(n));
        return ai::open(&dir).map(Target::Ai).with_context(|| format!("AI が作ったプラグイン {n} がありません ({} 。list_ai_plugins で名前を確かめてください)", dir.display()));
    }
    let p = PathBuf::from(opt(a, "path").context("name か path を指定してください")?);
    if p.is_dir()
        && let Some(x) = ai::open(&p)
    {
        return Ok(Target::Ai(x));
    }
    if let Some(x) = ai::of_binary(&p) {
        return Ok(Target::Ai(x));
    }
    if p.exists() {
        return Ok(Target::File(p));
    }
    bail!("{} がありません", p.display())
}

fn inside(p: &Path, dir: &Path) -> bool {
    trust::key(p).starts_with(&(trust::key(dir) + "\\"))
}

fn trust_plugin(a: &Value) -> Result<String> {
    let yes = a.get("trust").and_then(Value::as_bool).unwrap_or(true);
    let root = root()?;
    let t = target(a)?;
    let file = match &t {
        Target::Ai(p) => p.binary.clone(),
        Target::File(f) => f.clone(),
    };
    if !yes {
        let sha = trust::sha256_file(&file).unwrap_or_default();
        if inside(&file, &root) || !matches!(t, Target::Ai(_)) {
            registry::decline_files(&[(file.clone(), sha)], true);
        } else {
            // 受け取ったもの (置いていない): 中身を覚えて聞き直さない
            let mut c = registry::catalog().config;
            c.trust.declined.insert(sha);
            registry::set_config(c);
        }
        return Ok(format!("{} を信頼しません (読み込みません。利用者は画面のプラグインの一覧から信頼し直せます)", file.display()));
    }
    ensure_allowed()?;
    match t {
        // 協力者から受け取ったもの: 置き場所に写してから信頼する (ソースがなければ断る)
        Target::Ai(p) if !inside(&p.binary, &root) => {
            let x = ai::install_package(&root, &p).map_err(|e| anyhow!(e))?;
            Ok(format!("受け取ったプラグインを {} に置きました。{}", x.dir.display(), trust_and_scan(&x.binary)?))
        }
        Target::Ai(p) => trust_and_scan(&p.binary),
        Target::File(f) => trust_and_scan(&f),
    }
}

fn describe(t: &mut String, p: &ai::AiPlugin, cat: &registry::Catalog) {
    let m = &p.manifest;
    let n = ai::source_files(&p.dir).len();
    let entry = cat.cache.files.iter().find(|f| trust::key(&f.path) == trust::key(&p.binary));
    let state = if cat.config.trust.is_trusted_now(&p.binary) {
        "信頼している"
    } else if trust::sha256_file(&p.binary).is_some_and(|h| cat.config.trust.is_declined(&h)) {
        "信頼しないと決めた"
    } else {
        "まだ信頼していない (確認を待つ)"
    };
    let _ = writeln!(t, "- {} {}{}", m.name, state, if m.from_collaborator { " (協力者から受け取った)" } else { "" });
    if !m.description.is_empty() {
        let _ = writeln!(t, "    説明: {}", m.description);
    }
    if !m.made_by.is_empty() {
        let _ = writeln!(t, "    作った AI: {}", m.made_by);
    }
    let _ = writeln!(t, "    DLL: {}", p.binary.display());
    let _ = writeln!(t, "    ソースコード: {} ({n} 個のファイル){}", p.source_dir().display(), if n == 0 { " ソースがありません" } else { "" });
    if !m.build.is_empty() {
        let _ = writeln!(t, "    ビルド: {}", m.build);
    }
    if let Some(e) = entry {
        if let Some(err) = &e.error {
            let _ = writeln!(t, "    調べた結果: 使えません ({err})");
        }
        for x in &e.plugins {
            let _ = writeln!(t, "    プラグイン: {} \"{}\" ({})", x.id, x.name, x.kind.label());
        }
    }
}

fn list_ai(a: &Value) -> Result<String> {
    let root = root()?;
    let cat = registry::catalog();
    let mut t = format!("AI が作ったプラグインの置き場所: {}\n{}\n", root.display(), allow_text(cat.config.trust.allow_mcp));
    let list = ai::list(&root);
    if list.is_empty() {
        t += "(まだありません。作り方は ltv_plugin_sdk)\n";
    }
    for p in &list {
        describe(&mut t, p, &cat);
    }
    if let Some(f) = opt(a, "folder") {
        let dir = Path::new(f).join(ai::BUNDLE_DIR);
        let pkgs = ai::list(&dir);
        let _ = writeln!(t, "\n受け取ったプラグイン ({}): {} 個", dir.display(), pkgs.len());
        for p in &pkgs {
            let sha = trust::sha256_file(&p.binary).unwrap_or_default();
            let installed = list.iter().find(|i| trust::sha256_file(&i.binary).as_deref() == Some(sha.as_str()));
            describe(&mut t, p, &cat);
            match installed {
                Some(i) => {
                    let _ = writeln!(t, "    同じ中身のものを置いてある: {}", i.dir.display());
                }
                None => t += "    まだ置いていない (get_plugin_source でソースを確かめてから trust_plugin {path: このフォルダ} で置いて使う)\n",
            }
        }
    }
    Ok(t)
}

fn source(a: &Value) -> Result<String> {
    let Target::Ai(p) = target(a)? else { bail!("AI が作ったプラグイン (plugin.json のあるフォルダ) を指定してください") };
    match opt(a, "file") {
        Some(f) => ai::read_source(&p.dir, f).map_err(|e| anyhow!(e)),
        None => {
            let files = ai::source_files(&p.dir);
            let mut t = format!("{} のソースコード ({}): {} 個のファイル\n", p.manifest.name, p.source_dir().display(), files.len());
            for (rel, size) in &files {
                let _ = writeln!(t, "- {rel} ({size} バイト)");
            }
            let _ = write!(t, "plugin.json: {}\n読むには file に上の相対パスを渡す", serde_json::to_string_pretty(&p.manifest).unwrap_or_default());
            Ok(t)
        }
    }
}
