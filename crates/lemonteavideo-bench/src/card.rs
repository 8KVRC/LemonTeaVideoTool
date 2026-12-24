//! 結果のカード（1280x720 の割り付けを、窓に合わせて拡大・縮小して描く）と、ポストの文

use crate::data::{Manifest, Mode};
use crate::pc::Pc;
use crate::score::{Comfort, Outcome, score};
use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, Stroke, pos2, vec2};

/// ポストに付けるハッシュタグ
pub const HASHTAG: &str = "#LemonTeaVideoToolBenchmark";
/// もとにした LemonTea Video Tool の版
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub const LEMON: Color32 = Color32::from_rgb(255, 214, 64);
pub const TEXT: Color32 = Color32::from_rgb(236, 240, 245);
pub const WEAK: Color32 = Color32::from_rgb(150, 164, 180);
const PANEL: Color32 = Color32::from_rgba_premultiplied(18, 20, 23, 24);

/// 割り付けの座標で描くための道具。`o` は割り付けの (0, 0) の場所、`s` は拡大率
#[derive(Clone)]
pub struct Draw {
    pub p: egui::Painter,
    pub o: Pos2,
    pub s: f32,
}

impl Draw {
    pub fn at(&self, x: f32, y: f32) -> Pos2 {
        self.o + vec2(x, y) * self.s
    }

    pub fn rect(&self, x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect::from_min_size(self.at(x, y), vec2(w, h) * self.s)
    }

    pub fn fill(&self, x: f32, y: f32, w: f32, h: f32, r: f32, c: Color32) {
        self.p.rect_filled(self.rect(x, y, w, h), r * self.s, c);
    }

    /// 1 行の文。`max` に収まらなければ字を小さくする。戻り値は幅（割り付けの座標）
    #[allow(clippy::too_many_arguments)]
    pub fn text(&self, x: f32, y: f32, a: Align2, size: f32, max: f32, c: Color32, t: &str) -> f32 {
        let lay = |z: f32| self.p.layout_no_wrap(t.to_string(), FontId::proportional(z * self.s), c);
        let mut g = lay(size);
        if g.size().x > max * self.s {
            g = lay(size * (max * self.s / g.size().x) * 0.99);
        }
        let r = a.anchor_size(self.at(x, y), g.size());
        let w = g.size().x / self.s;
        self.p.galley(r.min, g, c);
        w
    }

    /// 折り返す文
    pub fn wrap(&self, x: f32, y: f32, size: f32, max: f32, c: Color32, t: &str) {
        let g = self.p.layout(t.to_string(), FontId::proportional(size * self.s), c, max * self.s);
        self.p.galley(self.at(x, y), g, c);
    }
}

/// 背景（上から下へのぼかし）
pub fn background(p: &egui::Painter, r: Rect) {
    let (a, b) = (Color32::from_rgb(24, 34, 48), Color32::from_rgb(9, 14, 20));
    let mut m = egui::Mesh::default();
    for (q, c) in [(r.left_top(), a), (r.right_top(), a), (r.right_bottom(), b), (r.left_bottom(), b)] {
        m.colored_vertex(q, c);
    }
    m.add_triangle(0, 1, 2);
    m.add_triangle(0, 2, 3);
    p.add(m);
}

pub fn commas(n: u32) -> String {
    let s = n.to_string();
    let mut o = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            o.push(',');
        }
        o.push(c);
    }
    o
}

fn rgb(c: Comfort) -> Color32 {
    let [r, g, b] = c.color();
    Color32::from_rgb(r, g, b)
}

pub fn header(d: &Draw, icon: &egui::TextureHandle) {
    d.p.image(icon.id(), d.rect(40.0, 26.0, 56.0, 56.0), Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
    let w = d.text(110.0, 54.0, Align2::LEFT_CENTER, 28.0, 420.0, TEXT, lemonteavideo_ui::APP_NAME);
    let w2 = d.text(110.0 + w + 12.0, 54.0, Align2::LEFT_CENTER, 28.0, 220.0, LEMON, tr!("ベンチマーク"));
    d.text(110.0 + w + w2 + 26.0, 57.0, Align2::LEFT_CENTER, 17.0, 120.0, WEAK, VERSION);
}

pub fn mode_text(m: Mode) -> String {
    let (w, h) = m.size();
    format!("{} ({w}x{h})", m.label())
}

/// 結果のカードを描く
pub fn result(d: &Draw, icon: &egui::TextureHandle, mode: Mode, r: &[Outcome], pc: &Pc, m: &Manifest) {
    let total = score(r);
    let rank = Comfort::of(total as f64 / 10000.0);
    background(&d.p, d.rect(0.0, 0.0, 1280.0, 720.0));
    d.fill(0.0, 0.0, 1280.0, 5.0, 0.0, LEMON);
    header(d, icon);
    d.fill(990.0, 32.0, 250.0, 44.0, 22.0, LEMON);
    d.text(1115.0, 54.0, Align2::CENTER_CENTER, 22.0, 220.0, Color32::from_rgb(24, 28, 34), &mode_text(mode));

    // 左: 点数
    d.fill(40.0, 104.0, 420.0, 330.0, 14.0, PANEL);
    d.text(250.0, 142.0, Align2::CENTER_CENTER, 20.0, 380.0, WEAK, tr!("スコア"));
    d.text(250.0, 212.0, Align2::CENTER_CENTER, 92.0, 380.0, TEXT, &commas(total));
    d.fill(90.0, 282.0, 320.0, 54.0, 27.0, rgb(rank).gamma_multiply(0.22));
    d.p.rect_stroke(d.rect(90.0, 282.0, 320.0, 54.0), 27.0 * d.s, Stroke::new(1.5 * d.s, rgb(rank)), egui::StrokeKind::Inside);
    d.text(250.0, 309.0, Align2::CENTER_CENTER, 28.0, 300.0, rgb(rank), rank.name());
    d.wrap(66.0, 356.0, 17.0, 368.0, TEXT, rank.about());

    // 左下: PC
    d.fill(40.0, 450.0, 420.0, 178.0, 14.0, PANEL);
    let rows = [("CPU", pc.cpu.clone()), ("GPU", pc.gpu.clone()), (tr!("メモリ"), format!("{} GB", pc.memory_gb)), ("OS", pc.os.clone())];
    for (i, (k, v)) in rows.iter().enumerate() {
        let y = 478.0 + i as f32 * 40.0;
        d.text(62.0, y, Align2::LEFT_CENTER, 15.0, 70.0, WEAK, k);
        d.text(136.0, y, Align2::LEFT_CENTER, 17.0, 308.0, TEXT, v);
    }

    // 右: 機能ごと
    d.fill(480.0, 104.0, 760.0, 524.0, 14.0, PANEL);
    for (i, o) in r.iter().enumerate() {
        let y = 116.0 + i as f32 * 63.0;
        let q = o.kind.ratio(o.value);
        let c = Comfort::of(q);
        d.text(504.0, y + 18.0, Align2::LEFT_CENTER, 20.0, 330.0, TEXT, o.kind.name());
        d.text(1040.0, y + 18.0, Align2::RIGHT_CENTER, 20.0, 190.0, TEXT, &o.kind.show(o.value));
        d.text(1216.0, y + 18.0, Align2::RIGHT_CENTER, 19.0, 160.0, rgb(c), c.name());
        // 目盛りは対数（0.1〜10 倍）。真ん中が快適の目安
        d.fill(504.0, y + 35.0, 536.0, 7.0, 3.5, Color32::from_rgb(38, 48, 60));
        let f = ((q.log10() + 1.0) / 2.0).clamp(0.01, 1.0) as f32;
        d.fill(504.0, y + 35.0, 536.0 * f, 7.0, 3.5, rgb(c));
        d.fill(771.0, y + 32.0, 2.0, 13.0, 0.0, Color32::from_rgb(210, 218, 228));
        d.text(504.0, y + 52.0, Align2::LEFT_CENTER, 12.0, 700.0, WEAK, &o.note);
    }

    d.text(40.0, 660.0, Align2::LEFT_CENTER, 22.0, 520.0, LEMON, HASHTAG);
    let mut foot = tf!("素材 {}", m.version);
    if m.provisional {
        foot = tf!("{foot} (仮の素材。点数は参考)");
    }
    d.text(1240.0, 652.0, Align2::RIGHT_CENTER, 14.0, 640.0, WEAK, &tf!("白い線が、快適に編集できる目安です。{foot}"));
    d.text(1240.0, 680.0, Align2::RIGHT_CENTER, 13.0, 640.0, WEAK, &m.credit());
}

/// ポストの文
pub fn post_text(mode: Mode, r: &[Outcome], pc: &Pc) -> String {
    let total = score(r);
    let rank = Comfort::of(total as f64 / 10000.0);
    let head = tf!("{} ベンチマーク {VERSION}", lemonteavideo_ui::APP_NAME);
    let body = tf!("{} モード: {} ({})", mode.label(), commas(total), rank.name());
    format!("{head}\n{body}\nCPU: {}\nGPU: {}\n{HASHTAG}", short(&pc.cpu), short(&pc.gpu))
}

/// ポストの長さの上限に収まるように、名前の決まり文句を省く
fn short(s: &str) -> String {
    let s = s.replace("(R)", "").replace("(TM)", "").replace("NVIDIA ", "").replace(" Processor", "").replace(" CPU", "");
    s.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(48).collect()
}

/// X のポストの画面の URL
pub fn post_url(text: &str) -> String {
    let mut u = String::from("https://x.com/intent/post?text=");
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            u.push(b as char);
        } else {
            u.push_str(&format!("%{b:02X}"));
        }
    }
    u
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::score::Kind;

    #[test]
    fn post_has_the_hashtag_and_fits() {
        let r: Vec<Outcome> = Kind::ALL.iter().map(|k| Outcome { kind: *k, value: k.target(), note: String::new() }).collect();
        let pc = Pc { cpu: "Intel(R) Core(TM) i9-14900K".into(), gpu: "NVIDIA GeForce RTX 5090".into(), memory_gb: 128, os: "Windows 11".into() };
        let t = post_text(Mode::K8, &r, &pc);
        assert!(t.ends_with("\n#LemonTeaVideoToolBenchmark") && t.contains("10,000") && t.contains("Core i9-14900K"), "{t}");
        // X の数え方（日本語などは 2 文字）で 280 まで
        assert!(t.chars().map(|c| if c.is_ascii() { 1 } else { 2 }).sum::<usize>() <= 280, "{t}");
        let u = post_url(&t);
        assert!(u.contains("%23LemonTeaVideoToolBenchmark") && u.is_ascii() && !u.contains(' ') && !u.contains('\n'));
    }

    #[test]
    fn thousands_are_separated() {
        assert_eq!([commas(5), commas(999), commas(12345), commas(1234567)], ["5", "999", "12,345", "1,234,567"]);
    }
}
