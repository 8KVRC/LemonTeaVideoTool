//! 計測の途中で GPU が止まったとき・落ちたときに、黙って消えずに、止まった所を知らせて終わる。
//!
//! 合成は画面と同じ GPU の装置を使う（動画編集のプレビューと同じ作り）。遅い GPU に重い解像度を選ぶと、Windows が GPU を
//! リセットして装置を失うことがあり、画面も描けなくなる。前は、次の描画でパニックして、後始末が記録ごと消していた。
//! 記録は動画編集と同じ場所（`crash::dir`）に残す

use crate::data::Mode;
use crate::score::Kind;
use lemonteavideo_media::crash;
use lemonteavideo_ui::gpu_errors;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

static LOST: AtomicBool = AtomicBool::new(false);
/// 今測っている解像度とテスト
static NOW: Mutex<Option<(Mode, Kind)>> = Mutex::new(None);
static SETUP: OnceLock<(PathBuf, bool)> = OnceLock::new();
static DEVICE: OnceLock<eframe::wgpu::Device> = OnceLock::new();

/// 画面のスレッドが落ちたら、知らせてから終わるようにする（`crash::install` のあとに呼ぶ）。`work`: 消す一時フォルダ、
/// `dialog`: 知らせる窓を出す（自己テストでは出さない）
pub fn install(work: PathBuf, dialog: bool) {
    let _ = SETUP.set((work, dialog));
    let main = std::thread::current().id();
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |p| {
        prev(p);
        // 計測のスレッドのパニックは、そのテストだけの失敗にして続ける（`run`）
        if std::thread::current().id() == main {
            finish(newest(crash::dir().as_deref()));
        }
    }));
}

/// `device` を失ったら分かるようにする
pub fn watch(device: &eframe::wgpu::Device) {
    device.set_device_lost_callback(|reason, text| {
        crash::set_context("GPU の装置", format!("{reason:?} {text}"));
        LOST.store(true, Ordering::Release);
    });
    let _ = DEVICE.set(device.clone());
}

/// 装置を失っていないかを、もう一度確かめる。失ったことは、次に装置の様子を見るまで知らされないことがある。
/// 落ちた所が装置の鍵を持ったままかもしれないので、別のスレッドで見て、1 秒だけ待つ
fn check_device() {
    let Some(d) = DEVICE.get().cloned() else { return };
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = d.poll(eframe::wgpu::PollType::Poll);
        let _ = tx.send(());
    });
    let _ = rx.recv_timeout(std::time::Duration::from_secs(1));
}

pub fn lost() -> bool {
    LOST.load(Ordering::Acquire)
}

/// 今測っているもの（終わったら None）
pub fn set_now(now: Option<(Mode, Kind)>) {
    if let Some((m, k)) = now {
        crash::set_context("計測", format!("{} {k:?}", m.label()));
    }
    *NOW.lock().unwrap_or_else(|e| e.into_inner()) = now;
}

/// このプロセスが書いた、いちばん新しい記録
fn newest(dir: Option<&Path>) -> Option<PathBuf> {
    let pid = format!("-{}", std::process::id());
    let own = |p: &PathBuf| p.file_stem().is_some_and(|s| s.to_string_lossy().contains(&pid));
    std::fs::read_dir(dir?).ok()?.flatten().map(|e| e.path()).filter(own).max_by_key(|p| p.metadata().and_then(|m| m.modified()).ok())
}

/// 止まった所の説明
fn message(gpu: bool, now: Option<(Mode, Kind)>, report: Option<&Path>) -> String {
    let mut s = if gpu { tr!("GPU が止まったため、計測を続けられませんでした。") } else { tr!("問題が起きたため、計測を続けられませんでした。") }.to_string();
    if let Some((m, k)) = now {
        s += &format!("\n\n{}", tf!("止まった所: {} の「{}」", m.label(), k.name()));
        // いちばん低い解像度なら、下げようがない
        if gpu && m != Mode::ALL[0] {
            s += &format!("\n{}", tr!("この PC の GPU には重すぎた可能性があります。もっと低い解像度を選んでください。"));
        }
    }
    if let Some(p) = report {
        s += &format!("\n\n{}", tf!("記録: {}", p.display()));
    }
    s
}

/// 知らせて終わる。`report`: もう書いてある記録（なければ書く）
pub fn finish(report: Option<PathBuf>) -> ! {
    static ONCE: AtomicBool = AtomicBool::new(false);
    let (work, dialog) = SETUP.get().cloned().unwrap_or_default();
    // 知らせる窓を出している間に、また呼ばれた（窓の中の処理でもう一度落ちたなど）
    if !ONCE.swap(true, Ordering::SeqCst) {
        if !lost() {
            check_device();
        }
        let gpu = lost() || gpu_errors::error_count() > gpu_errors::surface_failures();
        let now = *NOW.lock().unwrap_or_else(|e| e.into_inner());
        let report = report.or_else(|| crash::write_report("GPU が止まりました (計測を続けられません)", ""));
        let text = message(gpu, now, report.as_deref());
        eprintln!("{text}");
        if dialog {
            rfd::MessageDialog::new().set_level(rfd::MessageLevel::Error).set_title(lemonteavideo_ui::APP_TITLE).set_description(lemonteavideo_i18n::flat(&text)).show();
        }
        clean(&work);
    }
    std::process::exit(1)
}

/// 一時フォルダの中を消す（使用中のもの（lock など）は、次に起動したときに消える）
fn clean(work: &Path) {
    if work.as_os_str().is_empty() {
        return;
    }
    for p in std::fs::read_dir(work).into_iter().flatten().flatten().map(|e| e.path()) {
        let _ = if p.is_dir() { std::fs::remove_dir_all(&p) } else { std::fs::remove_file(&p) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn message_says_where_it_stopped() {
        let now = Some((Mode::K8, Kind::Effects));
        let a = message(true, now, Some(Path::new("C:/x/crash-1.txt")));
        assert!(a.contains("8K") && a.contains(Kind::Effects.name()) && a.contains("crash-1.txt") && a.contains("GPU"), "{a}");
        // GPU のせいでなければ、解像度を下げるようには言わない
        let b = message(false, now, None);
        assert!(b.contains("8K") && b.lines().count() < a.lines().count(), "{b}");
        // いちばん低い解像度で止まったら、下げるようには言わない
        assert_eq!(message(true, Some((Mode::K2, Kind::Effects)), None).lines().count(), b.lines().count());
        assert!(!message(true, None, None).contains('\n'));
    }

    #[test]
    fn cleans_only_the_work_folder() {
        let root = std::env::temp_dir().join(format!("ltv-bench-clean-{}", std::process::id()));
        let work = root.join("work");
        std::fs::create_dir_all(work.join("a/b")).unwrap();
        std::fs::write(work.join("a/b/c.txt"), "x").unwrap();
        std::fs::write(work.join("d.txt"), "x").unwrap();
        std::fs::write(root.join("keep.txt"), "x").unwrap();
        clean(&work);
        clean(Path::new(""));
        assert_eq!(std::fs::read_dir(&work).unwrap().count(), 0);
        assert!(root.join("keep.txt").exists());
        std::fs::remove_dir_all(&root).unwrap();
    }
}
