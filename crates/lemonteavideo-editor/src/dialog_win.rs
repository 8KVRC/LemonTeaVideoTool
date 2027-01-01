//! ダイアログ (書き出し・環境設定・タイムライン設定・同期と音声の調整・素材の映像の確認) を OS の別窓 (egui の viewport) で出す。
//!
//! - メインの窓の上に置く (Windows では持ち主をメインの窓にする: いつもメインの窓より前、メインを最小化すると一緒に隠れる)。
//!   ほかのアプリより前には出さない。出している間もメインの窓を操作できる
//! - 窓の位置 (と大きさを変えられる窓は大きさ) を覚え、次に開くときに同じ所に出す (`layout.json` に保存)。
//!   初めて開くときはメインの窓の中央に出す
//! - 大きさを変えられない窓は、中身に合わせて高さ (と足りないときの幅) を変える
//! - 窓の閉じるボタンは、今までのダイアログの × と同じ (変えたものを反映せずに閉じる)。
//!   メインの窓を閉じると一緒に閉じる (アプリが終わる)

use eframe::egui;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Mutex;

/// 覚えておく窓の位置と大きさ (ポイント)
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct Place {
    /// 窓の左上 (画面の座標)
    pub pos: [f32; 2],
    /// 窓の中の大きさ
    pub size: [f32; 2],
}

/// 開いている間の窓の状態
struct Live {
    /// 窓を作ったときの位置と大きさ (作ったあとは変えない。変えると窓に移動の命令が送られる)
    born: (Option<[f32; 2]>, [f32; 2]),
    /// 最後に描いたフレーム (メインの窓の通し番号。続いていなければ、閉じてから開き直した)
    last_frame: u64,
    /// 開いてから描いた回数
    frames: u32,
    /// 持ち主をメインの窓にしたか
    owned: bool,
    /// 最後に頼んだ大きさ (同じ大きさを何度も頼まない)
    asked: Option<[f32; 2]>,
}

static PLACES: Mutex<BTreeMap<String, Place>> = Mutex::new(BTreeMap::new());
static LIVE: Mutex<Option<HashMap<&'static str, Live>>> = Mutex::new(None);
/// 自己テスト: 開いてしばらくしたら撮る画像の名前の元 (`<元>_dialog_<窓>.png`)
static AUTOTEST_OUT: Mutex<Option<PathBuf>> = Mutex::new(None);
/// 自己テスト: 次に描くダイアログを、この名前で撮る
static SHOT: Mutex<Option<PathBuf>> = Mutex::new(None);

/// 保存してあった位置と大きさを入れる (起動したとき)
pub fn set_places(p: BTreeMap<String, Place>) {
    *PLACES.lock().unwrap() = p;
}

/// 今の位置と大きさ (保存する用)
pub fn places() -> BTreeMap<String, Place> {
    PLACES.lock().unwrap().clone()
}

/// 自己テスト: ダイアログを開いてから何回目に描いたときに撮るか (`LTV_DIALOG_SHOT_FRAME`。書き出しの画面の custom のように、
/// 裏で調べ終わってから中身が出るものを撮る用。既定は 40)
fn shot_frame() -> u32 {
    std::env::var("LTV_DIALOG_SHOT_FRAME").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(40)
}

/// 自己テスト: ダイアログの窓も撮る (`<出力>_dialog_<窓>.png`)
pub fn set_autotest_out(out: PathBuf) {
    *AUTOTEST_OUT.lock().unwrap() = Some(out);
}

/// 自己テスト: 次に描くダイアログをこの名前で撮る
pub fn request_shot(out: PathBuf) {
    *SHOT.lock().unwrap() = Some(out);
}

/// 出しているダイアログの窓を前に出す (メインの窓の帯の「窓を前に出す」)
pub fn focus(ctx: &egui::Context, key: &'static str) {
    ctx.send_viewport_cmd_to(egui::ViewportId::from_hash_of(("ltv-dialog", key)), egui::ViewportCommand::Focus);
}

/// ダイアログの窓（環境設定・書き出しなど）を使っているか。キーボードのキーと同じように、MIDI の鍵も、後ろのタイムラインには効かせない
pub fn in_use(ctx: &egui::Context) -> bool {
    let keys: Vec<&str> = LIVE.lock().unwrap().iter().flat_map(|l| l.keys().copied()).collect();
    ctx.input(|i| keys.iter().any(|k| i.raw.viewports.get(&egui::ViewportId::from_hash_of(("ltv-dialog", *k))).is_some_and(|v| v.focused == Some(true))))
}

/// 大きさ `size` の窓をメインの窓の中央に出すときの左上
pub fn main_center(ctx: &egui::Context, size: [f32; 2]) -> Option<[f32; 2]> {
    let main = ctx.input_for(egui::ViewportId::ROOT, |i| i.viewport().outer_rect)?;
    let c = main.center();
    Some([(c.x - size[0] * 0.5).max(main.min.x), (c.y - size[1] * 0.5).max(main.min.y)])
}

/// 左上 `pos`・大きさ `size` (ポイント) の窓の上の帯が、今あるモニターのどれかに掛かるか。モニターを外したあとに、
/// 覚えていた位置のまま出すと見えない (ダイアログはタスクバーにも出ないので、戻す方法もない)
#[cfg(windows)]
pub fn on_screen(ctx: &egui::Context, pos: [f32; 2], size: [f32; 2]) -> bool {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONULL, MonitorFromRect};
    let k = ctx.input_for(egui::ViewportId::ROOT, |i| i.viewport().native_pixels_per_point).unwrap_or(1.0) * ctx.zoom_factor();
    // 帯をつかめるだけの幅が見えていること
    let r = RECT { left: ((pos[0] + 40.0) * k) as i32, top: ((pos[1] + 4.0) * k) as i32, right: ((pos[0] + (size[0] - 40.0).max(60.0)) * k) as i32, bottom: ((pos[1] + 28.0) * k) as i32 };
    // SAFETY: 四角を渡して、掛かるモニターがあるかを聞くだけ
    unsafe { !MonitorFromRect(&r, MONITOR_DEFAULTTONULL).is_null() }
}

#[cfg(not(windows))]
pub fn on_screen(_ctx: &egui::Context, _pos: [f32; 2], _size: [f32; 2]) -> bool {
    true
}

/// ダイアログを別窓で出す。`key` は窓ごとの名前 (位置を覚える・自己テストの画像の名前)、`size` は初めの大きさ。
/// `fit` なら大きさを変えられない窓にして中身に合わせ、そうでなければ大きさを変えられる窓にする。
/// 窓の閉じるボタンが押されたら `open` を false にする。描いたら中身の返り値を返す
/// 別の OS の窓で、マウスのボタンを離した・Enter・Tab を押した（メインの窓の入力には入らない）
static RELEASED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// 別の OS の窓 `ctx` の入力を見て、値の操作の区切りを覚える（窓の中身を描いたあとに呼ぶ）
pub fn note_release(ctx: &egui::Context) {
    if ctx.input(|i| i.pointer.any_released() || i.key_pressed(egui::Key::Enter) || i.key_pressed(egui::Key::Tab)) {
        RELEASED.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

/// 前に聞いたあと、別の窓で値の操作が終わったか
pub fn take_released() -> bool {
    RELEASED.swap(false, std::sync::atomic::Ordering::Relaxed)
}

pub fn show<R>(ctx: &egui::Context, key: &'static str, title: &str, size: [f32; 2], fit: bool, open: &mut bool, add: impl FnOnce(&mut egui::Ui) -> R) -> Option<R> {
    if !*open {
        return None;
    }
    let frame = ctx.cumulative_frame_nr_for(egui::ViewportId::ROOT);
    let title = format!("{title} - {}", lemonteavideo_ui::APP_TITLE);
    let born = {
        let mut live = LIVE.lock().unwrap();
        let live = live.get_or_insert_with(HashMap::new);
        let fresh = live.get(key).is_none_or(|l| frame > l.last_frame + 1);
        if fresh {
            // 開き直した: 覚えている所に出す。初めてならメインの窓の中央に
            let saved = PLACES.lock().unwrap().get(key).copied();
            let sz = match saved {
                Some(p) if !fit => p.size,
                _ => size,
            };
            let pos = saved.map(|p| p.pos).filter(|p| on_screen(ctx, *p, sz)).or_else(|| main_center(ctx, sz));
            live.insert(key, Live { born: (pos, sz), last_frame: frame, frames: 0, owned: false, asked: None });
        }
        let l = live.get_mut(key).unwrap();
        l.last_frame = frame;
        l.frames += 1;
        l.born
    };
    static ICON: std::sync::OnceLock<std::sync::Arc<egui::IconData>> = std::sync::OnceLock::new();
    let icon = ICON.get_or_init(|| std::sync::Arc::new(lemonteavideo_ui::app_icon())).clone();
    let mut b = egui::ViewportBuilder::default()
        .with_title(lemonteavideo_i18n::flat(&title))
        .with_inner_size(born.1)
        .with_icon(icon)
        .with_resizable(!fit)
        .with_minimize_button(false)
        .with_maximize_button(!fit);
    if cfg!(windows) {
        // 持ち主をメインの窓にするので、タスクバーには出さない (メインの窓のボタンから戻れる)
        b = b.with_taskbar(false);
    }
    if let Some(p) = born.0 {
        b = b.with_position(p);
    }
    let main_title = ctx.input_for(egui::ViewportId::ROOT, |i| i.viewport().title.clone());
    let mut add = Some(add);
    let mut out = None;
    ctx.show_viewport_immediate(egui::ViewportId::from_hash_of(("ltv-dialog", key)), b, |ui, _class| {
        let vctx = ui.ctx().clone();
        let (closing, outer, inner, monitor) = vctx.input(|i| (i.viewport().close_requested(), i.viewport().outer_rect, i.viewport().inner_rect, i.viewport().monitor_size));
        if closing {
            *open = false;
        }
        let mut need: Option<egui::Vec2> = None;
        egui::CentralPanel::default().show(ui, |ui| {
            if !fit {
                // 大きさを変えられる窓: 中身は窓の大きさに合わせる (今までの大きさを変えられるダイアログと同じ)
                out = add.take().map(|f| f(ui));
                return;
            }
            // 画面より高くなるときだけ縦に送れるように
            let r = egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| add.take().map(|f| f(ui)));
            out = r.inner;
            if let Some(inner) = inner {
                // 中身に合わせる: 高さはいつも、幅は足りないときだけ広げる
                let extra = inner.size() - r.inner_rect.size();
                let max = monitor.map(|m| m * 0.9).unwrap_or(egui::vec2(4000.0, 2000.0));
                let w = (r.content_size.x + extra.x).max(inner.width()).min(max.x);
                let h = (r.content_size.y + extra.y).clamp(80.0, max.y);
                need = Some(egui::vec2(w.round(), h.round()));
            }
        });
        let mut live = LIVE.lock().unwrap();
        if let Some(l) = live.as_mut().and_then(|m| m.get_mut(key)) {
            if let (Some(n), Some(inner)) = (need, inner) {
                let differs = (n - inner.size()).abs().max_elem() > 1.0;
                if differs && l.asked != Some([n.x, n.y]) {
                    l.asked = Some([n.x, n.y]);
                    vctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(n));
                }
            }
            if !l.owned && l.frames > 1 {
                l.owned = set_owner(&title, main_title.as_deref()) || l.frames > 60;
            }
            // 位置と大きさを覚える
            if let (Some(o), Some(i)) = (outer, inner) {
                PLACES.lock().unwrap().insert(key.to_string(), Place { pos: [o.min.x, o.min.y], size: [i.width(), i.height()] });
            }
            // 自己テスト: 開いて 40 回描いたら撮る。頼まれていれば撮る
            let auto = AUTOTEST_OUT.lock().unwrap().clone();
            if let Some(at) = auto {
                let shot = SHOT.lock().unwrap().take().or_else(|| {
                    (l.frames == shot_frame()).then(|| {
                        let stem = at.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                        at.with_file_name(format!("{stem}_dialog_{key}.png"))
                    })
                });
                if let Some(p) = shot {
                    println!("autotest: [ダイアログ] {title} を撮る (OS の窓: {}、内側 {:?}) → {}", !matches!(_class, egui::ViewportClass::EmbeddedWindow), inner.map(|r| r.size()), p.display());
                    vctx.request_screenshot(move |img| crate::save_png(&p, &img));
                }
                vctx.request_repaint();
            }
        }
    });
    out
}

/// 窓の持ち主をメインの窓にする (いつもメインの窓より前に出る)。できたら true
#[cfg(windows)]
fn set_owner(title: &str, main_title: Option<&str>) -> bool {
    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::UI::WindowsAndMessaging::{EnumWindows, GWLP_HWNDPARENT, GetWindowLongPtrW, GetWindowThreadProcessId, InternalGetWindowText, SetWindowLongPtrW};
    let Some(main_title) = main_title else { return false };
    struct Find {
        want: [Vec<u16>; 2],
        found: [HWND; 2],
    }
    unsafe extern "system" fn each(h: HWND, l: LPARAM) -> windows_sys::core::BOOL {
        // SAFETY: l は下の EnumWindows に渡した Find へのポインター (呼び出しの間だけ使う)
        let f = unsafe { &mut *(l as *mut Find) };
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(h, &mut pid) };
        if pid == std::process::id() {
            let mut buf = [0u16; 512];
            // 題名は InternalGetWindowText で読む (GetWindowTextW は別のスレッドの窓に問い合わせ、そのスレッドが応えないと止まる)
            let n = unsafe { InternalGetWindowText(h, buf.as_mut_ptr(), buf.len() as i32) }.max(0) as usize;
            for k in 0..2 {
                if f.found[k].is_null() && buf[..n] == f.want[k][..] {
                    f.found[k] = h;
                }
            }
        }
        1
    }
    let mut f = Find { want: [title.encode_utf16().collect(), main_title.encode_utf16().collect()], found: [std::ptr::null_mut(); 2] };
    unsafe { EnumWindows(Some(each), &mut f as *mut Find as LPARAM) };
    let [dialog, main] = f.found;
    if dialog.is_null() || main.is_null() {
        return false;
    }
    // SAFETY: どちらもこのプロセスの窓。GWLP_HWNDPARENT は上位の窓 (持ち主) を変える
    unsafe {
        if GetWindowLongPtrW(dialog, GWLP_HWNDPARENT) as isize != main as isize {
            SetWindowLongPtrW(dialog, GWLP_HWNDPARENT, main as isize as _);
        }
    }
    true
}

#[cfg(not(windows))]
fn set_owner(_title: &str, _main_title: Option<&str>) -> bool {
    true
}
