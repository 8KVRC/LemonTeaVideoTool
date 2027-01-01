//! GPU が止まって (リセット・取り外し・ドライバーの入れ替え・メモリ不足など) 画面の描画の装置を失っても、落ちずに描き続ける。
//!
//! 装置を失うと、そこに置いたテクスチャもパイプラインも全部使えなくなる。前は、次の描画で egui-wgpu がパニックして落ちていた。
//! 今は `vendor/egui-wgpu` が別の装置を開き直す。順は、描画に選ぶ GPU の順 (`wgpu_backend`) で、本当に止まった GPU は、
//! このプロセスのほかの所がまだ持っていると開けないので、ほかの GPU か、Windows のソフトウェアの描画 (WARP) になる。
//! 窓・文字・サムネイルなどの画像は、そのまま新しい装置に作り直される。アプリが自分で登録したテクスチャ (プレビューの合成の結果) は
//! なくなるので、`tick` が返したときに捨てる。
//!
//! - `enable`: 画面を作る前に呼ぶ (呼ばないアプリは、今までどおり落ちる)
//! - `GpuRecover::tick`: 毎フレーム呼ぶ。切り替わったら新しい描画の状態を返し、お知らせを出す

use crate::gpu_errors;
use eframe::egui;
use eframe::egui_wgpu::{DEVICE_RECOVERY, DeviceRecovery, RenderState};
use eframe::wgpu;
use lemonteavideo_media::crash;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

/// アプリの名前と、続けられずに終わる前にすること (編集を自動保存に書くなど)
static APP: OnceLock<(&'static str, Option<fn()>)> = OnceLock::new();
/// 開き直した回数と、いちばん新しい描画の状態
static GENERATION: AtomicU64 = AtomicU64::new(0);
static NEW: Mutex<Option<RenderState>> = Mutex::new(None);

/// 装置を失ったら開き直すようにする。`before_exit`: どの装置も開けずに終わる前にすること
pub fn enable(app: &'static str, before_exit: Option<fn()>) {
    let _ = APP.set((app, before_exit));
    let _ = DEVICE_RECOVERY.set(DeviceRecovery { on_new_device, on_failure });
}

/// 装置を開き直した回数 (起動してから)
pub fn generation() -> u64 {
    GENERATION.load(Ordering::Acquire)
}

/// 描いているもの (お知らせ用)
fn painter_name(info: &wgpu::AdapterInfo) -> String {
    if info.device_type == wgpu::DeviceType::Cpu { tr!("CPU での描画").to_string() } else { info.name.clone() }
}

fn on_new_device(rs: &RenderState) {
    let app = APP.get().map_or("", |a| a.0);
    gpu_errors::watch(&rs.device, app);
    let info = rs.adapter.get_info();
    gpu_errors::log(&tf!("{app}: GPU が止まったため、画面の描画を切り替えました: {} ({:?})", info.name, info.backend));
    crash::set_context("画面の描画の切り替え", format!("{} 回目: {} ({:?})", generation() + 1, info.name, info.backend));
    *NEW.lock().unwrap_or_else(|e| e.into_inner()) = Some(rs.clone());
    GENERATION.fetch_add(1, Ordering::AcqRel);
}

/// どの装置も開けない: 描けないので、知らせて終わる
fn on_failure(err: &str) {
    let before_exit = APP.get().and_then(|a| a.1);
    if let Some(f) = before_exit {
        f();
    }
    let report = crash::write_report("GPU が止まり、画面を描く装置を開き直せません", err);
    let mut text = tr!("GPU が止まり、画面を描けなくなりました。ソフトを終了します。").to_string();
    if before_exit.is_some() {
        text += &format!("\n{}", tr!("保存していない編集は、自動保存に書きました。次に起動したときに復元できます。"));
    }
    if let Some(p) = report {
        text += &format!("\n\n{}", tf!("記録: {}", p.display()));
    }
    eprintln!("{text}");
    if std::env::args().all(|a| a != "--autotest") {
        rfd::MessageDialog::new().set_level(rfd::MessageLevel::Error).set_title(crate::APP_TITLE).set_description(lemonteavideo_i18n::flat(&text)).show();
    }
    std::process::exit(1)
}

/// 画面ごとの状態: 知っている切り替えの回数と、出しているお知らせ
#[derive(Default)]
pub struct GpuRecover {
    seen: u64,
    note: Option<String>,
}

impl GpuRecover {
    /// 毎フレーム、画面を作る前に呼ぶ。装置が切り替わっていたら、新しい描画の状態を返す
    /// (前の装置で作って自分で登録したテクスチャは、もうないので捨てる)
    pub fn tick(&mut self, ctx: &egui::Context, frame: &eframe::Frame) -> Option<RenderState> {
        lose_for_test(ctx, frame);
        let n = generation();
        let new = if n == self.seen { None } else { NEW.lock().unwrap_or_else(|e| e.into_inner()).clone() };
        if let Some(rs) = &new {
            self.seen = n;
            let name = painter_name(&rs.adapter.get_info());
            self.note = Some(tf!("GPU が止まったため、画面の描画を切り替えました (今は {name})。\n作業はこのまま続けられます。動きが遅いときは、きりの良い所でソフトを開き直してください (元の速さに戻ります)。"));
        }
        self.show_note(ctx);
        new
    }

    /// `tick` で受け取ったあとに、また切り替わったか (別窓の描画の途中で切り替わることがある)
    pub fn stale(&self) -> bool {
        self.seen != generation()
    }

    fn show_note(&mut self, ctx: &egui::Context) {
        let Some(text) = &self.note else { return };
        let mut close = false;
        egui::Area::new(egui::Id::unique("gpu-recover-note")).order(egui::Order::Foreground).anchor(egui::Align2::CENTER_TOP, [0.0, 40.0]).show(ctx, |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(text);
                    close = ui.button(tr!("閉じる")).clicked();
                });
            });
        });
        if close {
            self.note = None;
        }
    }
}

/// 試験用: 起動してから、環境変数の秒数がたったら画面の装置を失わせる (1 回だけ)。GPU そのものは止めない
/// - `LEMONTEAVIDEO_SCREEN_LOSE_AT`: wgpu の装置だけを無効にする (同じ GPU で開き直せる)
/// - `LEMONTEAVIDEO_SCREEN_REMOVE_AT`: このプロセスの DirectX 12 の装置を「取り外された」ことにする
///   (`ID3D12Device5::RemoveDevice`。本当に GPU が止まったときと同じく、同じ GPU では開き直せない)
///
/// `LEMONTEAVIDEO_SCREEN_REFUSE` に GPU の名前の一部 (「,」で区切る。`*` は全部) を入れると、失ったあと、その GPU は開けないことにする
fn lose_for_test(ctx: &egui::Context, frame: &eframe::Frame) {
    static AT: OnceLock<Option<(std::time::Instant, f64, bool)>> = OnceLock::new();
    static DONE: AtomicU64 = AtomicU64::new(0);
    let var = |k: &str| std::env::var(k).ok().and_then(|v| v.parse::<f64>().ok());
    let at = AT.get_or_init(|| {
        let now = std::time::Instant::now();
        var("LEMONTEAVIDEO_SCREEN_LOSE_AT").map(|s| (now, s, false)).or_else(|| var("LEMONTEAVIDEO_SCREEN_REMOVE_AT").map(|s| (now, s, true)))
    });
    let Some((t0, secs, remove)) = at else { return };
    if t0.elapsed().as_secs_f64() < *secs {
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
        return;
    }
    if DONE.swap(1, Ordering::AcqRel) != 0 {
        return;
    }
    LOST_FOR_TEST.store(true, Ordering::Release);
    let Some(rs) = frame.wgpu_render_state() else { return };
    eprintln!("試験用: 画面の装置を失わせます ({})", if *remove { "RemoveDevice" } else { "destroy" });
    if *remove {
        #[cfg(windows)]
        remove_device(&rs.device);
    } else {
        rs.device.destroy();
    }
}

static LOST_FOR_TEST: AtomicBool = AtomicBool::new(false);

/// 試験用: 失わせたあとで、開けないことにする GPU か
pub(crate) fn refused_for_test(a: &wgpu::Adapter) -> bool {
    LOST_FOR_TEST.load(Ordering::Acquire)
        && std::env::var("LEMONTEAVIDEO_SCREEN_REFUSE").is_ok_and(|v| {
            let name = a.get_info().name.to_lowercase();
            v.split(',').map(|n| n.trim().to_lowercase()).any(|n| n == "*" || (!n.is_empty() && name.contains(&n)))
        })
}

#[cfg(windows)]
fn remove_device(device: &wgpu::Device) {
    use windows::Win32::Graphics::Direct3D12::ID3D12Device5;
    use windows::core::Interface;
    // SAFETY: 装置の DX12 の ID3D12Device に、取り外されたことにする公開の関数を呼ぶだけ
    unsafe {
        if let Some(hal) = device.as_hal::<wgpu::hal::api::Dx12>() {
            if let Ok(d) = hal.raw_device().cast::<ID3D12Device5>() {
                d.RemoveDevice();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 別の装置に切り替わったら 1 回だけ返し、別窓の途中で切り替わったことも分かる
    #[test]
    fn new_state_is_handed_over_once() {
        let mut g = GpuRecover::default();
        assert!(!g.stale());
        GENERATION.fetch_add(1, Ordering::AcqRel);
        assert!(g.stale());
        g.seen = generation();
        assert!(!g.stale());
    }
}
