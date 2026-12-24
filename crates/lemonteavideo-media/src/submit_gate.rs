//! 画面のサーフェスを設定する間、ほかのスレッドが同じ GPU の装置に仕事を出すのを待たせる。
//!
//! wgpu は設定の前に装置の仕事が全部終わるのを待ち、待つ間に新しい仕事が出ていると失敗にする。遅い GPU（UHD 630 など）で
//! プレビューの合成が続いていると、設定し直しても何度も失敗し、開いたばかりの窓なら次に描くところで落ちた。
//! 画面の部品（`vendor/egui-wgpu`）が設定するときに `exclusive` を通し（`lemonteavideo_ui::wgpu_backend` でつなぐ）、
//! 合成は `submitting` の中で仕事を出す

use std::sync::RwLock;

static GATE: RwLock<()> = RwLock::new(());

/// GPU に仕事を出す（サーフェスの設定中なら、終わるまで待つ）。中で待ち合わせや設定をしないこと
pub fn submitting<R>(f: impl FnOnce() -> R) -> R {
    let _g = GATE.read().unwrap_or_else(|e| e.into_inner());
    f()
}

/// サーフェスを設定する（その間、`submitting` を待たせる）
pub fn exclusive(f: &mut dyn FnMut()) {
    let _g = GATE.write().unwrap_or_else(|e| e.into_inner());
    f()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    /// 設定の間は仕事が出ず、終わると出る
    #[test]
    fn submits_wait_for_configure() {
        static DONE: AtomicBool = AtomicBool::new(false);
        let mut h = None;
        exclusive(&mut || {
            h = Some(std::thread::spawn(|| submitting(|| DONE.store(true, Ordering::Release))));
            std::thread::sleep(Duration::from_millis(80));
            assert!(!DONE.load(Ordering::Acquire));
        });
        h.unwrap().join().unwrap();
        assert!(DONE.load(Ordering::Acquire));
    }
}
