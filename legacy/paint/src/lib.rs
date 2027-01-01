//! 部品 2: 画面の描画。egui が作った三角形の列 (`ClippedPrimitive`) を、窓に描く。
//!
//! 描き方は `Painter` の向こうにある。窓の作り方は知らず、ハンドルだけを受け取る。
//!
//! - `soft::Soft`: CPU で描いて、GDI で貼る。どの PC でも動く土台
//! - Direct3D 9 は、協力者への引き継ぎ (docs/LEGACY.md の D1)。`Painter` を実装して、`best` で先に試す

pub mod soft;

use egui::epaint::ClippedPrimitive;
use egui::{ColorImage, TexturesDelta};

/// 窓のハンドル (`HWND`)
pub type Hwnd = *mut core::ffi::c_void;

/// 1 枚の描き方
pub struct Frame<'a> {
    pub window: Hwnd,
    /// 中身の大きさ (画素)
    pub size: (i32, i32),
    /// 1 ポイントが何画素か
    pub scale: f32,
    /// 下地の色 (RGB)
    pub clear: [u8; 3],
    pub prims: &'a [ClippedPrimitive],
    /// 描いた絵を返すか (画面の写真)
    pub shot: bool,
}

pub trait Painter {
    /// 画面と記録に出す名前
    fn name(&self) -> &'static str;
    /// 画像の縦横の上限
    fn max_texture_side(&self) -> usize;
    /// 新しい画像・変わった画像を覚える (`paint` の前)
    fn set_textures(&mut self, delta: &TexturesDelta);
    /// 使い終わった画像を忘れる (`paint` の後)
    fn free_textures(&mut self, delta: &TexturesDelta);
    fn paint(&mut self, f: &Frame) -> Option<ColorImage>;
    /// 前に描いた絵を、`dc` にもう 1 度出す。描いたことがなければ false。
    /// 2000・XP は、ほかの窓が上を通った所の絵を捨てるので、そのたびに要る (`dc` は、消えた所だけに描けるもの)
    fn again(&mut self, window: Hwnd, dc: Hwnd) -> bool;
    /// 窓が消えた
    fn forget(&mut self, window: Hwnd);
}

/// この PC で使える、いちばん速い描き方
pub fn best() -> Box<dyn Painter> {
    Box::new(soft::Soft::default())
}
