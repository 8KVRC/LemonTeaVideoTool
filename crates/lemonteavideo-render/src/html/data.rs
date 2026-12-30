//! アニメーションを、ページで動かすデータ（`player.js` が読む JSON）にする。
//!
//! 線・塗り・補間・部品は、プロジェクトの形のまま。文字は輪郭の形に、SVG の素材は線と塗りに直す（フォントも SVG のファイルも要らない）。
//! 見えないもの（隠したレイヤー・使っていない部品・名前）は入れない（見る人に渡したくない下描きなどが、データに残らないように）。

use crate::text::TextRenderer;
use anyhow::{Context, Result};
use lemonteavideo_core::animation::{AnimLayer, Animation, Item, Rgba, Shape, Symbol, TextShape};
use lemonteavideo_core::{Project, TextStyle};
use serde_json::{Map, Value, json};
use std::collections::{BTreeSet, HashMap, HashSet};

/// 文字の輪郭を取り出す大きさ（これより小さい文字は、大きく取り出して縮める。座標の刻みが粗く見えないように）
const FINE: f64 = 256.0;

/// SVG の素材を部品にしたもの: 部品の名前と広さ
type Drawn = (String, (f64, f64));

pub struct Builder<'a> {
    p: &'a Project,
    text: TextRenderer,
    pub symbols: Map<String, Value>,
    /// 使った画像の素材（この並びの番号が、データの中の番号）
    pub images: Vec<String>,
    /// 使ったフォントの指定
    pub fonts: BTreeSet<String>,
    /// 知らせること
    pub notes: Vec<String>,
    count: usize,
    svgs: HashMap<String, Option<Drawn>>,
    /// もう入れたアニメーション（ID → データの中のステージの名前）。いくつに切って置いても、中身は 1 つ
    done: HashMap<String, String>,
}

/// 値を、置いたものの動きだけにする（`parent` の相手に使うだけのもの）
fn bare(o: &mut Map<String, Value>) {
    o.retain(|k, _| matches!(k.as_str(), "id" | "x" | "y" | "scale_x" | "scale_y" | "rotation" | "origin" | "opacity" | "parent" | "erase"));
    o.insert("type".into(), Value::from(""));
}

impl<'a> Builder<'a> {
    pub fn new(p: &'a Project) -> Builder<'a> {
        Builder { p, text: TextRenderer::default(), symbols: Map::new(), images: Vec::new(), fonts: BTreeSet::new(), notes: Vec::new(), count: 0, svgs: HashMap::new(), done: HashMap::new() }
    }

    fn note(&mut self, s: String) {
        if !self.notes.contains(&s) {
            self.notes.push(s);
        }
    }

    /// アニメーションの、ステージから使っている部品を足す。戻り値は、データの中のステージの名前
    pub fn animation(&mut self, a: &Animation) -> Result<String> {
        if let Some(name) = self.done.get(&a.id) {
            return Ok(name.clone());
        }
        let n = self.count;
        self.count += 1;
        let mut todo = vec![a.root.clone()];
        let mut seen: HashSet<String> = HashSet::new();
        while let Some(id) = todo.pop() {
            if !seen.insert(id.clone()) {
                continue;
            }
            let Some(s) = a.symbol(&id) else { continue };
            let v = self.symbol(s, n, &mut todo)?;
            self.symbols.insert(format!("{n}/{id}"), v);
        }
        let name = format!("{n}/{}", a.root);
        // SVG から作ったものには、ID がない
        if !a.id.is_empty() {
            self.done.insert(a.id.clone(), name.clone());
        }
        Ok(name)
    }

    fn symbol(&mut self, s: &Symbol, n: usize, todo: &mut Vec<String>) -> Result<Value> {
        let parents: HashSet<&str> = s.layers.iter().flat_map(|l| &l.cels).flat_map(|c| c.items.iter()).filter_map(|i| i.parent.as_deref()).collect();
        let mut layers = Vec::new();
        for l in &s.layers {
            let shown = !l.hidden || s.is_mask(&l.id);
            let wanted = |i: &Item| shown || i.id.as_deref().is_some_and(|id| parents.contains(id));
            if !l.cels.iter().any(|c| c.items.iter().any(wanted)) {
                // 切り抜く形と、切り抜かれるレイヤーの関係だけは残す（なくすと、形のレイヤーがそのまま見える・切り抜かれずに見える）
                if s.is_mask(&l.id) || l.mask.is_some() {
                    layers.push(json!({ "id": l.id, "mask": l.mask, "cels": [] }));
                }
                continue;
            }
            let mut cels = Vec::new();
            for c in &l.cels {
                let mut items = Vec::new();
                for i in c.items.iter().filter(|i| wanted(i)) {
                    items.push(self.item(i, shown, n, todo)?);
                }
                let mut v = json!({ "at": c.at, "items": items });
                if let Some(t) = &c.tween {
                    v["tween"] = serde_json::to_value(t)?;
                }
                cels.push(v);
            }
            let mut v = serde_json::to_value(AnimLayer { name: String::new(), cels: Vec::new(), extra: Map::new(), ..l.clone() })?;
            v["cels"] = cels.into();
            if let Some(o) = v.as_object_mut() {
                o.shift_remove("name");
                o.shift_remove("locked");
            }
            layers.push(v);
        }
        Ok(json!({ "length": s.length, "layers": layers }))
    }

    fn item(&mut self, it: &Item, shown: bool, n: usize, todo: &mut Vec<String>) -> Result<Value> {
        let mut v = serde_json::to_value(Item { extra: Map::new(), ..it.clone() })?;
        let Some(o) = v.as_object_mut() else { return Ok(v) };
        match &it.shape {
            _ if !shown => bare(o),
            Shape::Stroke { .. } | Shape::Path { .. } => {}
            Shape::Symbol { symbol, .. } => {
                todo.push(symbol.clone());
                o.insert("symbol".into(), format!("{n}/{symbol}").into());
            }
            Shape::Text(t) if !t.text.trim().is_empty() && t.style.size > 0.0 => {
                let TextShape { text, style } = &**t;
                bare(o);
                o.extend(self.words(text, style)?);
            }
            Shape::Image { media_id, width, height } => {
                bare(o);
                if let Some(more) = self.picture(media_id, *width, *height)? {
                    o.extend(more);
                }
            }
            Shape::Text(_) | Shape::Input { .. } | Shape::Other { .. } => bare(o),
        }
        Ok(v)
    }

    /// 文字の輪郭と、縁取り・影。置く所の真ん中が、文字ブロックの中心
    pub fn words(&mut self, text: &str, style: &TextStyle) -> Result<Map<String, Value>> {
        let base = style.size.max(FINE);
        let mut st = style.clone();
        st.scale_px(base / style.size);
        let o = self.text.outlines(text, &st)?;
        if crate::text::flows(style) {
            self.note(tr!("流れるグラデーションの文字は、色が止まった形で入れました").into());
        }
        self.fonts.insert(style.font.clone());
        let glyphs: Vec<Value> = o.fills.iter().map(|(d, f)| Ok(json!({ "d": d, "fill": serde_json::to_value(f)? }))).collect::<Result<_>>()?;
        let mut v = json!({ "type": "text", "glyphs": glyphs, "main": color(&style.color, 1.0), "size": style.size, "base": base, "at": [style.x, style.y], "down": o.down });
        // 太さ 0 でも入れる（縁取りのある文字へ、補間で太くなっていくことがある）
        if style.outline_width >= 0.0 {
            v["edge"] = json!({ "color": color(&style.outline_color, 1.0), "width": style.outline_width });
        }
        if let Some(s) = st.shadow.as_ref().filter(|s| s.opacity > 0.0) {
            let (dx, dy) = s.offset();
            v["shade"] = json!({ "dx": dx, "dy": dy, "blur": s.blur, "color": color(&s.color, (s.opacity / 100.0).clamp(0.0, 1.0)) });
        }
        Ok(match v {
            Value::Object(o) => o,
            _ => Map::new(),
        })
    }

    /// 画像の素材。大きさは、省略すると元の画素の数
    fn picture(&mut self, id: &str, width: Option<f64>, height: Option<f64>) -> Result<Option<Map<String, Value>>> {
        let Some(m) = self.p.media(id) else { return Ok(None) };
        let Some(v) = m.stream_out(None).filter(|v| v.width > 0 && v.height > 0) else { return Ok(None) };
        let (nw, nh) = (v.width as f64, v.height as f64);
        let (w, h) = match (width, height) {
            (Some(w), Some(h)) => (w, h),
            (Some(w), None) => (w, w * nh / nw),
            (None, Some(h)) => (h * nw / nh, h),
            (None, None) => (nw, nh),
        };
        if !(w > 0.0 && h > 0.0) {
            return Ok(None);
        }
        let v = match self.svg(id, std::path::Path::new(&m.path))? {
            // 真ん中が原点・決めた大きさになるように置く（大きさは、補間で変わることがある）
            Some((s, (sw, sh))) => json!({ "type": "symbol", "symbol": s, "size": [w, h], "own": [sw, sh] }),
            None => {
                let i = self.images.iter().position(|x| x == id).unwrap_or_else(|| {
                    self.images.push(id.into());
                    self.images.len() - 1
                });
                json!({ "type": "image", "image": i, "width": w, "height": h })
            }
        };
        Ok(v.as_object().cloned())
    }

    /// SVG の素材を部品にする。線と塗りだけで表せないもの（フィルターなど）は、画像として入れるので None
    fn svg(&mut self, id: &str, path: &std::path::Path) -> Result<Option<Drawn>> {
        if !crate::svg::is_svg_path(path) {
            return Ok(None);
        }
        if let Some(d) = self.svgs.get(id) {
            return Ok(d.clone());
        }
        let tree = crate::svg::load(path).with_context(|| path.display().to_string())?;
        let name = format!("svg{}", self.svgs.len() + 1);
        let im = crate::svg_import::import(&tree, &name, "");
        let made = if im.notes.is_empty() {
            let a = Animation { id: String::new(), name: String::new(), kind: Default::default(), width: im.size.0.ceil() as u32, height: im.size.1.ceil() as u32, frame_rate: Animation::default_rate(), timeline_id: None, root: name.clone(), symbols: im.symbols, extra: Map::new() };
            // 広さからはみ出す絵は切る
            let over = crate::vector::Painter::new(Box::new(|_| None)).bounds(self.p, &a.scene(0.0))?.is_some_and(|b| b[0] < -0.5 || b[1] < -0.5 || b[2] > im.size.0 + 0.5 || b[3] > im.size.1 + 0.5);
            let root = self.animation(&a)?;
            if over {
                self.symbols[&root]["cut"] = json!([im.size.0, im.size.1]);
            }
            Some((root, im.size))
        } else {
            let file = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            self.note(tf!("SVG の「{file}」は、線と塗りだけで表せない所 ({}) があるので、画像にして入れました", im.notes.join(tr!("・"))));
            None
        };
        self.svgs.insert(id.into(), made.clone());
        Ok(made)
    }
}

/// 色 "#RRGGBB(AA)" に、濃さ `k` を掛けたもの
fn color(s: &str, k: f64) -> String {
    let [r, g, b, a] = crate::text::parse_color(s).unwrap_or([0, 0, 0, 255]);
    Rgba([r, g, b, (a as f64 * k).round() as u8]).to_string()
}
