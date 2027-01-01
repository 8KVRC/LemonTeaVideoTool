//! 画面の描画 (wgpu) の装置で、エラースコープで受けなかったエラーを記録する (落とさない)。
//!
//! wgpu の既定では、受け取り先のないエラーはパニックになって、アプリが落ちる。
//! 画面のサーフェスの設定 (`Surface::configure`) は、窓の大きさが変わるたびに描画のスレッドで行われ、その前に装置の仕事が
//! 全部終わるのを待つ。待っているあいだに別のスレッド (プレビューの合成) が同じ装置に仕事を出すと「待ち終えたのに仕事が
//! 残っている」(GpuWaitTimeout) のエラーになり、落ちていた (遅い内蔵 GPU で、再生中に窓の大きさが変わったとき)。
//!
//! 今は、設定の間は合成のスレッドに仕事を出させない (`lemonteavideo_media::submit_gate`)。下の 2 つは、それでも失敗したときの備え。
//!
//! - `watch`: エラーを標準エラー出力と記録のファイル (`%APPDATA%\lemonteavideo\gpu-errors.log`) に書く
//! - `SurfaceRetry`: サーフェスの設定に失敗したら、次のフレームでもう一度設定させる (失敗のあいだは前の設定のまま描く)

use eframe::egui;
use eframe::egui_wgpu::{SurfaceConfig, wgpu};
use std::sync::atomic::{AtomicU64, Ordering};

/// サーフェスの設定に失敗した回数 (起動してから)
static SURFACE_FAILS: AtomicU64 = AtomicU64::new(0);
/// それ以外のエラーの回数
static OTHER_ERRORS: AtomicU64 = AtomicU64::new(0);

/// 続けて失敗したときに設定し直す回数の上限 (それを超えたら記録だけ残して、窓の大きさが変わるのを待つ)
const MAX_TRIES: u32 = 30;

/// 起動してからサーフェスの設定に失敗した回数
pub fn surface_failures() -> u64 {
    SURFACE_FAILS.load(Ordering::Acquire)
}

/// 起動してから記録したエラーの回数 (サーフェスの設定の失敗を含む)
pub fn error_count() -> u64 {
    SURFACE_FAILS.load(Ordering::Acquire) + OTHER_ERRORS.load(Ordering::Acquire)
}

/// `device` の受け取り先のないエラーを、落とさずに記録するようにする。`app` は記録に付ける機能の名前
pub fn watch(device: &wgpu::Device, app: &'static str) {
    device.on_uncaptured_error(std::sync::Arc::new(move |e: wgpu::Error| record(app, &e)));
}

fn record(app: &str, e: &wgpu::Error) {
    let text = full_text(e);
    let surface = text.contains("Surface::configure");
    let n = if surface { SURFACE_FAILS.fetch_add(1, Ordering::AcqRel) } else { OTHER_ERRORS.fetch_add(1, Ordering::AcqRel) } + 1;
    // 同じことが続くときに記録を埋めないよう、最初の 10 回と、そのあとは 100 回ごとに書く
    if n <= 10 || n % 100 == 0 {
        let what = if surface { tr!("画面のサーフェスの設定に失敗 (次のフレームで設定し直す)") } else { tr!("画面の描画の GPU のエラー") };
        log(&tf!("{app}: {what} ({n} 回目): {text}"));
        if !surface {
            lemonteavideo_media::crash::set_context("画面の GPU のエラー", format!("{n} 回目: {text}"));
        }
    }
}

/// エラーの文と、その元になったエラーの文 (まだ含まれていないものだけ) をつなげる
fn full_text(e: &wgpu::Error) -> String {
    let mut s = e.to_string();
    let mut src = std::error::Error::source(e);
    while let Some(x) = src {
        let t = x.to_string();
        if !s.contains(&t) {
            s.push_str(" / ");
            s.push_str(&t);
        }
        src = x.source();
    }
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// 標準エラー出力と記録のファイルに 1 行書く (ファイルが 1 MB を超えたら作り直す)
pub fn log(line: &str) {
    eprintln!("{line}");
    // テストでは利用者のフォルダに書かない
    if cfg!(test) {
        return;
    }
    let Some(p) = lemonteavideo_media::ffmpeg_exe::settings_file().and_then(|f| f.parent().map(|d| d.join("gpu-errors.log"))) else { return };
    let _ = std::fs::create_dir_all(p.parent().unwrap());
    let big = std::fs::metadata(&p).is_ok_and(|m| m.len() > 1 << 20);
    let file = std::fs::OpenOptions::new().create(true).write(true).append(!big).truncate(big).open(&p);
    if let Ok(mut f) = file {
        use std::io::Write;
        let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let _ = writeln!(f, "[{secs}] {line}");
    }
}

/// サーフェスの設定に失敗したら、次のフレームでもう一度設定させる。毎フレーム `tick` を呼ぶ。
///
/// egui の描画側は、サーフェスの設定が変わると次の描画の前に設定し直すので、いったん表示のしかたの書き方を変えて
/// 設定させ (DirectX 12 では、どちらも同じ動き)、その次のフレームで元に戻す (元の設定でもう一度設定する)。
/// 遅延のフレーム数は変えない: DirectX 12 では、増やすと画面の空きが 1 つ増え、戻しても減らないので、遅れが増えたままになる
#[derive(Default)]
pub struct SurfaceRetry {
    seen: u64,
    restore: Option<SurfaceConfig>,
    tries: u32,
    quiet: u32,
    gave_up: bool,
}

impl SurfaceRetry {
    pub fn tick(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        if let Some(c) = self.restore.take() {
            frame.set_wgpu_surface_config(c);
            ctx.request_repaint();
            return;
        }
        let n = surface_failures();
        if n == self.seen {
            // しばらく失敗しなければ、数え直す
            self.quiet = self.quiet.saturating_add(1);
            if self.quiet > 120 {
                self.tries = 0;
                self.gave_up = false;
            }
            return;
        }
        self.seen = n;
        self.quiet = 0;
        if self.tries >= MAX_TRIES {
            if !self.gave_up {
                self.gave_up = true;
                log(&tf!("画面のサーフェスの設定に {MAX_TRIES} 回続けて失敗しました。窓の大きさが変わったときにまた設定します"));
            }
            return;
        }
        self.tries += 1;
        let Some(cur) = frame.wgpu_surface_config() else { return };
        let mut nudged = cur;
        nudged.present_mode = if cur.present_mode == wgpu::PresentMode::Fifo { wgpu::PresentMode::AutoVsync } else { wgpu::PresentMode::Fifo };
        frame.set_wgpu_surface_config(nudged);
        self.restore = Some(cur);
        ctx.request_repaint();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 受け取り先のないエラーで落ちず、サーフェスの設定の失敗とそれ以外を数え分ける
    #[test]
    fn uncaptured_errors_are_recorded_not_fatal() {
        let surf = |d: &str| wgpu::Error::Validation { source: Box::new(std::io::Error::other(d.to_string())), description: d.to_string() };
        let (s0, e0) = (surface_failures(), error_count());
        record("テスト", &surf("Validation Error\n\nCaused by:\n  In Surface::configure\n    Failed to wait for GPU to come idle before reconfiguring the Surface"));
        assert_eq!(surface_failures(), s0 + 1);
        record("テスト", &surf("Validation Error: In Device::create_buffer"));
        assert_eq!(surface_failures(), s0 + 1);
        assert!(error_count() >= e0 + 2);

        // 実際の装置: スコープの外で検証のエラーを起こしても落ちない
        let instance = wgpu::Instance::default();
        let Ok(adapter) = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())) else {
            eprintln!("GPU がないので装置の確認は飛ばす");
            return;
        };
        let (device, _queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).unwrap();
        watch(&device, "テスト");
        let before = error_count();
        let _bad = device.create_buffer(&wgpu::BufferDescriptor { label: None, size: 16, usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::MAP_WRITE, mapped_at_creation: false });
        assert!(error_count() > before, "検証のエラーが記録されていない");
    }

    #[test]
    fn full_text_is_one_line() {
        let e = wgpu::Error::Validation { source: Box::new(std::io::Error::other("元のエラー")), description: "Validation Error\n\nCaused by:\n  In Surface::configure".into() };
        let t = full_text(&e);
        assert!(!t.contains('\n'));
        assert!(t.contains("Surface::configure") && t.contains("元のエラー"), "{t}");
    }
}
