//! 操作してから画面に出るまでの時間を測る (GPU の確かめのキット用。Windows だけ)。
//!
//! 引数なしで動かすと、自分を小さな窓 (`--window`) として 4 回起動し (前の順と新しい順を交互に。`lemonteavideo_ui::pace`)、窓に「マウスが
//! 動いた」知らせを送って、画面の合成にその絵が出るまでを測る。窓は画面の右下に出る。本物のマウスは動かさず、画面は窓の中の 1 行だけを
//! 読む (保存しない)。モニターそのものの遅れは入らない

#[cfg(not(windows))]
fn main() {
    println!("Windows だけで測れます");
}

#[cfg(windows)]
fn main() {
    if std::env::args().any(|a| a == "--window") { window::open() } else { probe::run() }
}

/// 測られる側: マウスの横の位置に白い棒を描くだけの窓
#[cfg(windows)]
mod window {
    use eframe::egui;
    use std::io::Write;
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};

    struct App(f32);

    impl eframe::App for App {
        fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
            // 本物のカーソルは窓の外にあるので、「出ていった」知らせは無視して、最後に来た位置を使う
            ui.input(|i| i.events.iter().for_each(|e| if let egui::Event::PointerMoved(p) = e { self.0 = p.x }));
            let (r, px) = (ui.ctx().content_rect(), 1.0 / ui.ctx().pixels_per_point());
            let bar = egui::Rect::from_min_max(egui::pos2(self.0 - 3.0 * px, r.top()), egui::pos2(self.0 + 3.0 * px, r.bottom()));
            ui.painter().rect_filled(r, 0.0, egui::Color32::BLACK);
            ui.painter().rect_filled(bar, 0.0, egui::Color32::WHITE);
        }
    }

    pub fn open() {
        let v = egui::ViewportBuilder::default().with_title("latency").with_inner_size([300.0, 40.0]).with_decorations(false).with_always_on_top().with_active(false).with_taskbar(false).with_resizable(false);
        // 決めないと、eframe が %APPDATA% にフォルダを作る
        let keep = std::env::temp_dir().join("lemonteavideo-latency.ron");
        let mut options = eframe::NativeOptions { viewport: v, persist_window: false, persistence_path: Some(keep), ..Default::default() };
        lemonteavideo_ui::wgpu_backend(&mut options);
        let made = eframe::run_native(
            "latency",
            options,
            Box::new(|cc| {
                let gpu = cc.wgpu_render_state.as_ref().map(|r| r.adapter.get_info()).map_or(String::new(), |i| format!("{} ({:?})", i.name, i.backend));
                if let Ok(RawWindowHandle::Win32(h)) = cc.window_handle().map(|h| h.as_raw()) {
                    println!("{} {gpu}", h.hwnd.get());
                    let _ = std::io::stdout().flush();
                }
                Ok(Box::new(App(50.0)))
            }),
        );
        if let Err(e) = made {
            eprintln!("窓を開けません: {e}");
        }
    }
}

/// 測る側
#[cfg(windows)]
mod probe {
    use std::io::{BufRead, BufReader};
    use std::process::{Child, Command, Stdio};
    use std::time::Duration;
    use windows::Win32::Foundation::*;
    use windows::Win32::Graphics::Direct3D::*;
    use windows::Win32::Graphics::Direct3D11::*;
    use windows::Win32::Graphics::Dxgi::Common::*;
    use windows::Win32::Graphics::Dxgi::*;
    use windows::Win32::Graphics::Gdi::{GetDC, GetPixel, ReleaseDC};
    use windows::Win32::System::Performance::*;
    use windows::Win32::UI::HiDpi::*;
    use windows::Win32::UI::WindowsAndMessaging::*;
    use windows::core::{Interface, Result};

    const W: i32 = 600;
    const H: i32 = 80;
    /// 動かし続ける秒
    const SECS: f64 = 3.5;

    fn qpc() -> i64 {
        let mut v = 0;
        // SAFETY: 自分の変数に書いてもらうだけ
        let _ = unsafe { QueryPerformanceCounter(&mut v) };
        v
    }

    fn freq() -> f64 {
        let mut v = 0;
        // SAFETY: 自分の変数に書いてもらうだけ
        let _ = unsafe { QueryPerformanceFrequency(&mut v) };
        v.max(1) as f64
    }

    /// 画面の合成の結果を見る (Desktop Duplication)
    struct Eye {
        dup: IDXGIOutputDuplication,
        ctx: ID3D11DeviceContext,
        line: ID3D11Texture2D,
        at: (u32, u32),
        hz: f64,
    }

    impl Eye {
        fn new(x: i32, y: i32) -> Result<Eye> {
            // SAFETY: 決まった形の構造体を渡して、作ってもらうだけ
            unsafe {
                let f: IDXGIFactory1 = CreateDXGIFactory1()?;
                for a in (0..).map_while(|i| f.EnumAdapters1(i).ok()) {
                    for o in (0..).map_while(|i| a.EnumOutputs(i).ok()) {
                        let r = o.GetDesc()?.DesktopCoordinates;
                        if x < r.left || x >= r.right || y < r.top || y >= r.bottom {
                            continue;
                        }
                        let (mut dev, mut ctx, mut line) = (None, None, None);
                        D3D11CreateDevice(&a, D3D_DRIVER_TYPE_UNKNOWN, HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT, None, D3D11_SDK_VERSION, Some(&mut dev), None, Some(&mut ctx))?;
                        let (dev, ctx) = (dev.ok_or(E_FAIL)?, ctx.ok_or(E_FAIL)?);
                        let dup = o.cast::<IDXGIOutput1>()?.DuplicateOutput(&dev)?;
                        let t = D3D11_TEXTURE2D_DESC { Width: W as u32, Height: 1, MipLevels: 1, ArraySize: 1, Format: DXGI_FORMAT_B8G8R8A8_UNORM, SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, Usage: D3D11_USAGE_STAGING, BindFlags: 0, CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32, MiscFlags: 0 };
                        dev.CreateTexture2D(&t, None, Some(&mut line))?;
                        let d = dup.GetDesc();
                        if d.Rotation.0 > DXGI_MODE_ROTATION_IDENTITY.0 {
                            // 回した画面では、回す前の向きの絵が来る
                            return Err(windows::core::Error::new(E_NOTIMPL, "回した画面"));
                        }
                        let m = d.ModeDesc;
                        println!("画面: {}x{} {:.2} Hz", m.Width, m.Height, m.RefreshRate.Numerator as f64 / m.RefreshRate.Denominator.max(1) as f64);
                        return Ok(Eye { dup, ctx, line: line.ok_or(E_FAIL)?, at: ((x - r.left) as u32, (y - r.top + H / 2) as u32), hz: m.RefreshRate.Numerator as f64 / m.RefreshRate.Denominator.max(1) as f64 });
                    }
                }
            }
            Err(E_FAIL.into())
        }

        /// 画面が変わったら、その時刻と、棒の真ん中の位置
        fn see(&self, wait: u32) -> Option<(i64, f64)> {
            // SAFETY: 受け取ったフレームは、読み終わってから返す。写す先は、自分で作った 1 行分
            unsafe {
                let (mut i, mut r) = (DXGI_OUTDUPL_FRAME_INFO::default(), None);
                self.dup.AcquireNextFrame(wait, &mut i, &mut r).ok()?;
                let mut out = None;
                if let Some(t) = r.and_then(|r| r.cast::<ID3D11Texture2D>().ok()).filter(|_| i.LastPresentTime != 0) {
                    let (x, y) = self.at;
                    self.ctx.CopySubresourceRegion(&self.line, 0, 0, 0, 0, &t, 0, Some(&D3D11_BOX { left: x, top: y, front: 0, right: x + W as u32, bottom: y + 1, back: 1 }));
                    let mut m = D3D11_MAPPED_SUBRESOURCE::default();
                    if self.ctx.Map(&self.line, 0, D3D11_MAP_READ, 0, Some(&mut m)).is_ok() {
                        let px = std::slice::from_raw_parts(m.pData as *const u8, W as usize * 4);
                        let on: Vec<usize> = (0..W as usize).filter(|x| px[x * 4 + 1] > 128).collect();
                        out = (2..=14).contains(&on.len()).then(|| (i.LastPresentTime, on.iter().sum::<usize>() as f64 / on.len() as f64 + 0.5));
                        self.ctx.Unmap(&self.line, 0);
                    }
                }
                let _ = self.dup.ReleaseFrame();
                out
            }
        }
    }

    /// 測ったもの: 遅れ (ミリ秒)・更新を飛ばした回数・送った時刻より先に出たことになった枚数・送った位置と合わなかった枚数
    #[derive(Default)]
    struct Seen {
        lag: Vec<f64>,
        gaps: usize,
        early: usize,
        lost: usize,
    }

    /// 1 回分: 動かし続けている間
    fn measure(eye: &Eye, h: isize) -> Seen {
        let post = |x: i32| {
            // SAFETY: 自分で起動した窓へ、知らせを送るだけ
            let _ = unsafe { PostMessageW(Some(HWND(h as _)), WM_MOUSEMOVE, WPARAM(0), LPARAM(((H / 2) << 16 | x) as isize)) };
        };
        let (f, t0) = (freq(), qpc());
        let sent = std::sync::Mutex::new(Vec::<(i64, i32)>::new());
        let seen = std::thread::scope(|s| {
            // 小さな窓は、GPU が重ねて出す (オーバーレイ) ことがある。すると画面の写しでは、窓の絵だけが縮んで見えて、測れない
            // (RTX 5090 と UHD 630 で。横に 0.6 倍)。GDI で画面を読んでいる間は重ねないので、ときどき 1 画素だけ読む
            s.spawn(|| {
                while (qpc() - t0) as f64 / f < SECS {
                    // SAFETY: 画面の 1 画素を読んで、すぐ返すだけ
                    unsafe {
                        let d = GetDC(None);
                        let _ = GetPixel(d, 0, 0);
                        ReleaseDC(None, d);
                    }
                    std::thread::sleep(Duration::from_millis(40));
                }
            });
            s.spawn(|| {
                // 1 秒に 500 画素
                let mut next = qpc();
                for i in 0..(SECS * 500.0) as i32 {
                    while qpc() < next {
                        std::hint::spin_loop();
                    }
                    next += (f / 500.0) as i64;
                    let x = 40 + i % 520;
                    sent.lock().unwrap().push((qpc(), x));
                    post(x);
                }
            });
            let mut v = Vec::new();
            while (qpc() - t0) as f64 / f < SECS {
                v.extend(eye.see(30));
            }
            v
        });
        let sent = sent.into_inner().unwrap();
        let (mut out, mut last) = (Seen::default(), (0i64, f64::NAN));
        for (at, x) in seen {
            if x == last.1 {
                continue;
            }
            // はじめの 0.3 秒は、描く順が決まるまでの分
            let counted = (at - t0) as f64 / f > 0.3;
            // 更新 1 回半より長く変わらなかった
            out.gaps += (counted && last.0 != 0 && (at - last.0) as f64 / f > 1.5 / eye.hz) as usize;
            last = (at, x);
            if !counted {
                continue;
            }
            // 同じ位置は 1 秒ごとに来るので、前は 0.5 秒・先は 0.2 秒までのものと比べる
            let here = |s: i32| (s as f64 - x).abs() < 1.0;
            let ms = |d: i64| d as f64 / f * 1000.0;
            let past = sent.iter().rev().find(|(t, s)| *t <= at && here(*s)).map(|(t, _)| ms(at - t)).filter(|v| *v < 500.0);
            let next = sent.iter().find(|(t, s)| *t > at && here(*s)).map(|(t, _)| ms(t - at)).filter(|v| *v < 200.0);
            match (past, next) {
                (Some(p), n) if n.is_none_or(|n| p <= n) => out.lag.push(p),
                (_, Some(_)) => out.early += 1,
                _ => out.lost += 1,
            }
        }
        out
    }

    fn close(mut c: Child, h: isize) {
        // SAFETY: 自分で起動した窓へ、閉じる知らせを送るだけ
        let _ = unsafe { PostMessageW(Some(HWND(h as _)), WM_CLOSE, WPARAM(0), LPARAM(0)) };
        for _ in 0..100 {
            if c.try_wait().is_ok_and(|s| s.is_some()) {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = c.kill();
        let _ = c.wait();
    }

    pub fn run() {
        let mut area = RECT::default();
        // SAFETY: 自分の変数に書いてもらうだけ
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let _ = SystemParametersInfoW(SPI_GETWORKAREA, 0, Some((&raw mut area).cast()), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0));
        }
        let (x, y) = (area.right - W - 24, area.bottom - H - 24);
        let eye = match Eye::new(x, y) {
            Ok(e) => e,
            Err(e) => return println!("この画面では測れません ({})", e.message()),
        };
        let mut all: [Seen; 2] = Default::default();
        for k in 0..4 {
            let mut c = Command::new(std::env::current_exe().unwrap());
            c.arg("--window").stdout(Stdio::piped());
            if k % 2 == 0 {
                c.env("LEMONTEAVIDEO_PACE", "0");
            }
            let mut c = c.spawn().unwrap();
            // 途中で止められたら、窓も一緒に閉じる
            lemonteavideo_media::child::tie(&c);
            let mut said = String::new();
            let _ = BufReader::new(c.stdout.take().unwrap()).read_line(&mut said);
            let (h, gpu) = said.trim().split_once(' ').unwrap_or(("", ""));
            let Ok(h) = h.parse::<isize>() else {
                let _ = c.kill();
                return println!("窓を開けませんでした");
            };
            if k == 0 {
                println!("窓の描画: {gpu}");
            }
            std::thread::sleep(Duration::from_millis(400));
            // SAFETY: 自分で起動した窓を動かすだけ
            let _ = unsafe { SetWindowPos(HWND(h as _), Some(HWND_TOPMOST), x, y, W, H, SWP_NOACTIVATE | SWP_SHOWWINDOW) };
            std::thread::sleep(Duration::from_millis(600));
            let (s, a) = (measure(&eye, h), &mut all[k % 2]);
            a.lag.extend(s.lag);
            (a.gaps, a.early, a.lost) = (a.gaps + s.gaps, a.early + s.early, a.lost + s.lost);
            close(c, h);
        }
        for (name, Seen { lag: mut v, gaps, early, lost }) in ["前の順", "新しい順"].into_iter().zip(all) {
            v.sort_by(f64::total_cmp);
            let q = |p: f64| v.get(((v.len().max(1) - 1) as f64 * p) as usize).copied().unwrap_or(f64::NAN);
            println!("{name}: 真ん中 {:.1} ms (1 割 {:.1} 〜 9 割 {:.1})、{} 枚、更新を飛ばした回数 {gaps}", q(0.5), q(0.1), q(0.9), v.len());
            if early + lost > 0 {
                println!("   数えなかったもの: 送った時刻より先に出たもの {early} 枚、送った位置と合わないもの {lost} 枚");
            }
        }
    }
}
