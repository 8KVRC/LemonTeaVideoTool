//! OS に聞く、マウスの位置（ファイルのドラッグの間は、窓にポインターの動きが届かないため）。

use eframe::egui;

/// OS のマウスカーソルの位置（ウィンドウの中の egui の座標）
#[cfg(windows)]
pub fn os_pointer_pos(ctx: &egui::Context, view: egui::ViewportId) -> Option<egui::Pos2> {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetCursorPos(p: *mut [i32; 2]) -> i32;
    }
    let mut p = [0i32; 2];
    // SAFETY: POINT と同じ並び（x, y の i32）の領域を渡す
    if unsafe { GetCursorPos(&mut p) } == 0 {
        return None;
    }
    let (ppp, inner) = ctx.input_for(view, |i| (i.pixels_per_point, i.viewport().inner_rect));
    let inner = inner?;
    Some(egui::pos2(p[0] as f32 / ppp - inner.min.x, p[1] as f32 / ppp - inner.min.y))
}

#[cfg(not(windows))]
pub fn os_pointer_pos(ctx: &egui::Context, view: egui::ViewportId) -> Option<egui::Pos2> {
    ctx.input_for(view, |i| i.pointer.hover_pos())
}
