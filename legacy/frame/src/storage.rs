//! アプリが覚えるもの (窓の位置と大きさなど)。1 つのファイルに、名前と文字の組で書く (JSON)
use egui::{Pos2, Vec2, ViewportBuilder, ViewportInfo, pos2, vec2};
use std::collections::BTreeMap;
use std::path::PathBuf;

pub trait Storage {
    fn get_string(&self, key: &str) -> Option<String>;
    fn set_string(&mut self, key: &str, value: String);
    fn remove_string(&mut self, key: &str);
    fn flush(&mut self);
}

/// 窓の値の名前 (本家の eframe と同じ。`lemonteavideo_ui::save_window` が読む)
const WINDOW: &str = "window";

pub struct File {
    path: Option<PathBuf>,
    window: bool,
    map: BTreeMap<String, String>,
    dirty: bool,
}

impl File {
    pub fn open(path: Option<PathBuf>, window: bool) -> File {
        let map = path.as_ref().and_then(|p| std::fs::read(p).ok()).and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        File { path, window, map, dirty: false }
    }

    pub fn keeps_window(&self) -> bool {
        self.window && self.path.is_some()
    }

    /// 窓の今の値を、本家の eframe と同じ書き方の文字にして覚える
    pub fn set_window(&mut self, i: &ViewportInfo, scale: f32) {
        let (p, s) = (i.outer_rect.map_or(pos2(-32000.0, -32000.0), |r| r.min), i.inner_rect.map_or(Vec2::ZERO, |r| r.size()));
        let v = format!(
            "(normal_geometry:(outer_position_pixels:Some((x:{:?},y:{:?})),scale_factor:{scale:?},inner_size_points:(x:{:?},y:{:?})),fullscreen:{},maximized:{})",
            p.x * scale, p.y * scale, s.x, s.y, i.fullscreen == Some(true), i.maximized == Some(true)
        );
        self.set_string(WINDOW, v);
    }

    /// 前の窓の位置と大きさにする
    pub fn restore(&self, b: &mut ViewportBuilder) {
        let Some(v) = self.map.get(WINDOW).filter(|_| self.window) else { return };
        let pair = |key: &str| -> Option<(f32, f32)> {
            let r = &v[v.find(key)?..];
            let num = |r: &str, k: &str| -> Option<f32> { r[r.find(k)? + 2..].split([',', ')']).next()?.trim().parse().ok() };
            Some((num(r, "x:")?, num(r, "y:")?))
        };
        let scale = v.find("scale_factor:").and_then(|i| v[i + 13..].split(',').next()?.trim().parse::<f32>().ok()).filter(|s| *s > 0.0).unwrap_or(1.0);
        if v.contains("maximized:true") {
            b.maximized = Some(true);
        } else if let Some((w, h)) = pair("inner_size_points") {
            b.inner_size = Some(vec2(w, h));
            b.position = pair("outer_position_pixels").map(|(x, y)| Pos2::new(x / scale, y / scale));
        }
    }
}

impl Storage for File {
    fn get_string(&self, key: &str) -> Option<String> {
        self.map.get(key).cloned()
    }
    fn set_string(&mut self, key: &str, value: String) {
        if self.map.get(key) != Some(&value) {
            self.map.insert(key.into(), value);
            self.dirty = true;
        }
    }
    fn remove_string(&mut self, key: &str) {
        self.dirty |= self.map.remove(key).is_some();
    }
    fn flush(&mut self) {
        let Some(p) = self.path.as_ref().filter(|_| std::mem::take(&mut self.dirty)) else { return };
        if let Some(d) = p.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        // 途中で切れたファイルを残さない
        let tmp = p.with_extension("tmp");
        if serde_json::to_vec_pretty(&self.map).is_ok_and(|b| std::fs::write(&tmp, b).is_ok()) {
            let _ = std::fs::remove_file(p);
            let _ = std::fs::rename(&tmp, p);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_window_comes_back() {
        let mut f = File { path: None, window: true, map: BTreeMap::new(), dirty: false };
        let i = ViewportInfo { outer_rect: Some(egui::Rect::from_min_size(pos2(-30.0, 40.0), vec2(900.0, 700.0))), inner_rect: Some(egui::Rect::from_min_size(pos2(-22.0, 70.0), vec2(884.0, 661.0))), maximized: Some(false), fullscreen: Some(false), ..Default::default() };
        f.set_window(&i, 1.5);
        let mut b = ViewportBuilder::default();
        f.restore(&mut b);
        assert_eq!((b.position, b.inner_size), (Some(pos2(-30.0, 40.0)), Some(vec2(884.0, 661.0))));
    }
}
