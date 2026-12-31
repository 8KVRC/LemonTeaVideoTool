//! 信頼の確認の画面（`lemonteavideo_ui::plugin_trust`。音声編集と共通）のうち、動画編集だけのもの: 協力者に渡す・返すときに、
//! AI が作ったプラグインをソースコードと一緒に入れる。自己テスト

use eframe::egui;
pub use lemonteavideo_ui::plugin_trust::open_folder;
use lemonteavideo_plugin::{Format, ai, registry, trust};
use std::collections::HashSet;
use std::path::Path;

// ---------------------------------------------------------------------------
// 協力者に渡す・返す
// ---------------------------------------------------------------------------

/// 協力者に渡す・返すもの `b` に、プロジェクト `p` で使っている AI が作った LTV プラグイン (返すときは足したものだけ) を、
/// DLL・説明・ソースコードと一緒に入れる (`Plugins/<名前>/`)。ソースコードのないものは入れない (`refused_plugins` に理由)。
/// AI が作ったものでないプラグイン (市販のもの・利用者が自分で入れたもの) は入れない
pub fn bundle_ai_plugins(b: &mut lemonteavideo_core::collab::Bundle, p: &lemonteavideo_core::Project, give_back: bool) {
    let ids: Vec<String> = if give_back { b.added_plugins.iter().map(|x| x.0.clone()).collect() } else { lemonteavideo_core::collab::used_plugins(p).into_keys().collect() };
    let mut seen = HashSet::new();
    for id in ids {
        let Some(info) = registry::find(&id) else { continue };
        if info.format != Format::Ltv {
            continue;
        }
        let Some(a) = ai::of_binary(&info.path) else { continue };
        if !seen.insert(trust::key(&a.dir)) {
            continue;
        }
        let r = ai::bundle_files(&a).and_then(|files| b.add_plugin_files(&a.manifest.name, files));
        if let Err(e) = r {
            b.refused_plugins.push(e);
        }
    }
}

// ---------------------------------------------------------------------------
// 自己テスト
// ---------------------------------------------------------------------------

type Script = Vec<(f64, Vec<egui::Event>, egui::Modifiers)>;

/// `a` で押して `b` まで動かして離す台本
fn drag(a: egui::Pos2, b: egui::Pos2) -> Script {
    let m = egui::Modifiers::NONE;
    let button = |p, pressed| egui::Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed, modifiers: m };
    // 自己テストの 1 コマは遅いことがあるので、押す・動かす・離すが同じコマにまとまらないようにゆっくり動かす
    // (2K の画面で 1 コマが 0.3 秒ほどかかることがある)
    let mut v = vec![(0.0, vec![egui::Event::PointerMoved(a)], m), (0.8, vec![button(a, true)], m)];
    for k in 1..=12 {
        v.push((1.6 + k as f64 * 0.4, vec![egui::Event::PointerMoved(a + (b - a) * (k as f32 / 12.0))], m));
    }
    v.push((7.0, vec![button(b, false)], m));
    v
}

/// 自己テスト `--autotest-plugin-trust`（`--autotest <出力.png>` と一緒に。保存しない。AI が作ったプラグインの置き場所は一時フォルダ）の 1 フレーム分。終わったら true。
/// 0: 一時フォルダに、AI が作ったプラグイン (見本の DLL + ひな形のソース)・協力者から受け取ったプラグイン (渡す ZIP の Plugins の並び)・
/// ふつうの新しいプラグイン (試験用の CLAP) を置いて探す → 1: 確認の画面を出して AI の 2 つだけ選び撮る (`_trust.png`) →
/// 2: 選んだものだけ信頼して探し直し、読み込めたかを出す。管理の窓で AI のプラグインを選んで撮る (`_manager.png`) →
/// 3: 窓の右下の角を上へドラッグして縮め (`_manager_short.png`)、下へドラッグして伸ばす (`_manager_tall.png`)。高さを出す
#[allow(clippy::too_many_arguments)]
pub fn autotest_step(ctx: &egui::Context, doc: &mut crate::state::Doc, mgr: &mut crate::plugin_ui::Manager, stage: &mut u32, memo: &mut Vec<f64>, el: f64, out: &Path, done: &std::sync::Arc<std::sync::atomic::AtomicBool>, script: &mut Option<Script>) -> bool {
    use std::sync::atomic::Ordering;
    let shot = |n: &str| {
        let p = out.with_file_name(format!("{}_{n}.png", out.file_stem().unwrap_or_default().to_string_lossy()));
        let d = done.clone();
        d.store(false, Ordering::Release);
        ctx.request_screenshot(move |img| {
            crate::save_png(&p, &img);
            d.store(true, Ordering::Release);
        });
    };
    let is_done = done.load(Ordering::Acquire);
    let tmp = std::env::temp_dir().join("lemonteavideo_autotest_trust");
    let root = tmp.join("ai_plugins");
    match *stage {
        0 => {
            doc.set_playing(false);
            mgr.unsaved = true;
            let _ = std::fs::remove_dir_all(&tmp);
            // AI が作ったプラグインの置き場所を一時フォルダにする (利用者の %LOCALAPPDATA% には書かない。調べる子のプロセスにも渡る)
            unsafe { std::env::set_var("LEMONTEAVIDEO_AI_PLUGINS", &root) };
            let exe_dir = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf)).unwrap_or_default();
            let sample = exe_dir.join(lemonteavideo_plugin::dll::file_name("ltv_samples"));
            let sdk = tmp.join("sdk");
            if let Err(e) = ai::write_sdk(&sdk) {
                println!("autotest: [信頼] SDK を写せません: {e}");
            }
            let req = |name: &str, description: &str, made_by: &str| ai::InstallRequest {
                name: name.into(),
                binary: sample.clone(),
                source: Some(sdk.join("template-rust")),
                description: description.into(),
                build: "cargo build --release".into(),
                language: "Rust".into(),
                made_by: made_by.into(),
            };
            match ai::install(&root, &req("invert_by_ai", "色を反転する映像のエフェクト (自己テスト。中身は見本の DLL)", "Claude Code (自己テスト)")) {
                Ok(p) => println!("autotest: [信頼] AI が作ったプラグインを置きました: {} (ソース {} 個)", p.binary.display(), ai::source_files(&p.dir).len()),
                Err(e) => println!("autotest: [信頼] AI が作ったプラグインを置けません: {e}"),
            }
            // 協力者の AI が作ったプラグイン: 協力者の置き場所に作り、渡す ZIP・フォルダの Plugins の並びに写す
            let theirs = tmp.join("collaborator_ai_plugins");
            match ai::install(&theirs, &req("collab_fx", "協力者の AI が作った映像のエフェクト (自己テスト)", "協力者の AI (自己テスト)")).and_then(|p| ai::bundle_files(&p)) {
                Ok(files) => {
                    for (src, rel) in files {
                        let to = tmp.join("pkg").join(ai::BUNDLE_DIR).join(&rel);
                        let _ = std::fs::create_dir_all(to.parent().unwrap());
                        let _ = std::fs::copy(src, to);
                    }
                }
                Err(e) => println!("autotest: [信頼] 協力者のプラグインを作れません: {e}"),
            }
            // ふつうの新しいプラグイン (信頼しない方を選ぶ)
            let plain = tmp.join("plain");
            let _ = std::fs::create_dir_all(&plain);
            let _ = std::fs::copy(exe_dir.join(lemonteavideo_plugin::dll::file_name("lemonteavideo_plugin_testkit")), plain.join("test_effects.clap"));
            let mut cfg = registry::catalog().config;
            cfg.folders = vec![plain];
            registry::set_config_unsaved(cfg);
            mgr.start_scan(false, false);
            *memo = vec![el];
            *stage = 1;
        }
        1 if !mgr.scanning() => {
            mgr.poll();
            mgr.trust.offer_pending();
            let n = mgr.trust.offer_packages(&tmp.join("pkg"));
            println!("autotest: [信頼] 探し終わりました ({:.1} 秒)。受け取ったプラグイン {n} 個", el - memo[0]);
            for it in mgr.trust.items.iter_mut() {
                it.trust = it.ai.is_some() && it.path.starts_with(&tmp);
                println!("autotest: [信頼]   {} {} AI {} 受け取った {} 選ぶ {}", it.title(), it.path.display(), it.ai.is_some(), it.package, it.trust);
            }
            *memo = vec![el];
            *stage = 2;
        }
        2 if el > memo[0] + 1.5 => {
            println!("autotest: [信頼] 確認の画面 {:?}", mgr.trust.rect);
            shot("trust");
            *stage = 3;
        }
        3 if is_done => {
            mgr.trust.apply(false, false);
            println!("autotest: [信頼] {}", mgr.trust.message.clone().unwrap_or_default());
            mgr.start_scan(false, false);
            *stage = 4;
        }
        4 if !mgr.scanning() => {
            mgr.poll();
            let cat = registry::catalog();
            for f in cat.cache.files.iter().filter(|f| f.path.starts_with(&tmp)) {
                let names: Vec<String> = f.plugins.iter().map(|p| format!("{} ({})", p.name, p.id)).collect();
                println!("autotest: [信頼]   {} 確認待ち {} 信頼しない {} 信頼 {} プラグイン {:?} {}", f.path.display(), f.pending, cat.config.trust.is_declined(&f.sha256), cat.config.trust.is_trusted_now(&f.path), names, f.error.clone().unwrap_or_default());
            }
            let usable: Vec<String> = cat.usable(lemonteavideo_plugin::Kind::VideoEffect).into_iter().filter(|p| p.path.starts_with(&tmp)).map(|p| p.name).collect();
            println!("autotest: [信頼] 信頼したあとに使える映像のエフェクト (一時フォルダの分): {usable:?}");
            if let Some(p) = cat.plugins().find(|p| p.path.starts_with(&root)) {
                mgr.select(&p.id);
                // 協力者に渡すもの: プロジェクトの写しのクリップに付けて、ソースコードと一緒に Plugins に入るか
                let mut proj = doc.editor.project.clone();
                if let Some(c) = proj.sequences.iter_mut().flat_map(|s| s.tracks.iter_mut()).flat_map(|t| t.clips.iter_mut()).next() {
                    c.video_plugins.push(lemonteavideo_core::PluginEffect::new(p.id.clone(), p.name.clone()));
                }
                let mut b = lemonteavideo_core::collab::handover(&proj, false);
                bundle_ai_plugins(&mut b, &proj, false);
                let rels: Vec<&str> = b.files.iter().filter(|f| f.kind == lemonteavideo_core::collab::FileKind::Plugin).map(|f| f.rel.as_str()).collect();
                println!("autotest: [信頼] 協力者に渡すもの: AI が作ったプラグイン {:?} ファイル {rels:?} 入れないもの {:?}", b.ai_plugins, b.refused_plugins);
            }
            mgr.open = true;
            *memo = vec![el];
            *stage = 5;
        }
        5 if el > memo[0] + 1.5 => {
            println!("autotest: [信頼] 管理の窓 {:?}", mgr.last_rect);
            shot("manager");
            *stage = 6;
        }
        6 if is_done => {
            // 右下の角をつかんで上へ動かし、縦に縮める
            if let Some(r) = mgr.last_rect {
                let a = r.right_bottom() - egui::vec2(3.0, 3.0);
                *script = Some(drag(a, a + egui::vec2(0.0, -230.0)));
                *memo = vec![el, r.height() as f64];
            }
            *stage = 7;
        }
        7 if el > memo[0] + 8.0 => {
            println!("autotest: [信頼] 右下の角を上へドラッグ: 高さ {:.0} → {:.0}", memo.get(1).copied().unwrap_or(0.0), mgr.last_rect.map(|r| r.height()).unwrap_or(0.0));
            shot("manager_short");
            *stage = 8;
        }
        8 if is_done => {
            // 下の辺をつかんで下へ動かし、縦に伸ばす
            if let Some(r) = mgr.last_rect {
                let a = egui::pos2(r.center().x, r.bottom() - 1.0);
                *script = Some(drag(a, a + egui::vec2(0.0, 330.0)));
                *memo = vec![el, r.height() as f64];
            }
            *stage = 9;
        }
        9 if el > memo[0] + 8.0 => {
            println!("autotest: [信頼] 下の辺を下へドラッグ: 高さ {:.0} → {:.0}", memo.get(1).copied().unwrap_or(0.0), mgr.last_rect.map(|r| r.height()).unwrap_or(0.0));
            shot("manager_tall");
            *stage = 10;
        }
        10 if is_done => {
            let _ = std::fs::remove_dir_all(&tmp);
            return true;
        }
        _ => {}
    }
    false
}
