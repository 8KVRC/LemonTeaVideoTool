//! ASIO のドライバーを選ぶ画面の部品。動画編集と音声編集の環境設定で使う（鳴らす方は `lemonteavideo_media::asio`）。
//!
//! 値（バッファの大きさなど）はドライバーごとに、すぐに保存する（`asio::Choice`）。どのアプリでも同じものを使う。
//! ASIO を選ぶ画面には、いつもロゴと商標の文を出す（`mark`。ASIO SDK の、ロゴと商標の使い方の決まり）。
//!
//! ASIO is a registered trademark of Steinberg Media Technologies GmbH.

use crate::theme::Pal;
use egui::{Color32, ColorImage, RichText, TextureHandle};
use lemonteavideo_media::asio::{self, Choice, Facts};

/// 商標の文（訳さない）
pub const TRADEMARK: &str = "ASIO is a registered trademark of Steinberg Media Technologies GmbH.";

/// 画面で変えたもの
#[derive(Clone, Debug, PartialEq)]
pub enum Change {
    /// ほかのドライバーを選んだ（機器の欄の新しい値）
    Driver(String),
    /// 今のドライバーの値を変えた（保存してある）か、鳴らせなかったドライバーが使えそうになった。鳴らしているものは、開き直すと変わる
    Values,
}

/// ASIO を選べるか（鳴らすプログラムが、一緒に入っているか）
pub fn available() -> bool {
    asio::program().is_some()
}

/// 最初のドライバー（機器の欄の値）。1 つもなければ空
pub fn first() -> String {
    asio::drivers().first().map(|d| asio::device(&d.0)).unwrap_or_default()
}

/// ドライバーと、その値の欄。`device` は機器の欄の値
pub fn settings(ui: &mut egui::Ui, device: &str, width: f32) -> Option<Change> {
    let drivers = asio::drivers();
    let warn = Pal::of(ui).warn();
    let key = asio::parse(device).unwrap_or_default().to_string();
    let mut change = None;
    ui.horizontal(|ui| {
        let label = if key.is_empty() { tr!("選んでいません").to_string() } else { drivers.iter().find(|d| d.0 == key).map_or_else(|| tf!("見つからないドライバー ({key})"), |d| d.1.clone()) };
        egui::ComboBox::from_id_salt("asio-driver").width(width).selected_text(label).truncate().show_ui(ui, |ui| {
            for (k, name) in &drivers {
                if ui.selectable_label(*k == key, name).clicked() {
                    // 同じものを選び直したときは、もう一度開く（何度も止まって、使うのをやめたものも）
                    asio::forgive(k);
                    change = Some(Change::Driver(asio::device(k)));
                }
            }
        });
        if ui.button(tr!("一覧を更新")).on_hover_text(tr!("つないだ・外したデバイスを一覧に反映します")).clicked() {
            asio::refresh();
        }
    });
    if drivers.is_empty() {
        ui.add(egui::Label::new(RichText::new(tr!("この PC に、ASIO のドライバー (64-bit) が見つかりません。サウンドカードやオーディオインターフェースの会社のドライバーを入れると、ここに出ます")).small().color(warn)).wrap());
    }
    if !key.is_empty() {
        let ctx = ui.ctx().clone();
        // 前のフレームでも、このドライバーを出していたか、使えると分かっていたか（番号は本体の窓のもの。別の窓の番号は、開き直すと 0 に戻る）
        let (id, n) = (egui::Id::unique("asio-shown"), ctx.cumulative_frame_nr_for(egui::ViewportId::ROOT));
        let last = ctx.data(|d| d.get_temp::<(String, u64, bool)>(id)).filter(|(k, at, _)| *k == key && at + 1 >= n);
        if last.is_none() {
            // 画面を開いた: 前にだめだったものは、調べ直す
            asio::ask_again(&key);
        }
        let wake = ctx.clone();
        let facts = asio::facts(&key, move || wake.request_repaint());
        let ok = matches!(facts, Some(Ok(_)));
        ctx.data_mut(|d| d.insert_temp(id, (key.clone(), n, ok)));
        match facts {
            None => _ = ui.label(RichText::new(tr!("ドライバーを調べています...")).small().weak()),
            Some(Err(e)) => {
                ui.add(egui::Label::new(RichText::new(e).small().color(warn)).wrap());
                if ui.button(tr!("もう一度調べる")).clicked() {
                    asio::refresh();
                }
            }
            Some(Ok(f)) => {
                // このドライバーで鳴らしていない（電源があとから入った・ほかのアプリが離したなど）: 画面を開いたときと、調べ直して分かったときに、もう一度開いてもらう
                if !last.is_some_and(|l| l.2) && asio::now(&key).is_none() {
                    change = change.or(Some(Change::Values));
                }
                let old = Choice::load(&key);
                let new = values(ui, &key, old, &f, width);
                if new != old {
                    new.save(&key);
                    change = change.or(Some(Change::Values));
                }
            }
        }
        if ui.button(tr!("ドライバーの設定画面...")).on_hover_text(tr!("ドライバーに付いている設定画面を開きます。バッファの大きさなどを変えると、すぐに使われます")).clicked() {
            let ctx = ui.ctx().clone();
            asio::panel(&key, move || ctx.request_repaint());
        }
        if let Some(e) = asio::panel_error(&key) {
            ui.add(egui::Label::new(RichText::new(e).small().color(warn)).wrap());
        }
        now(ui, &key);
    }
    ui.add_space(4.0);
    mark(ui);
    change
}

/// `n` フレームの長さ
fn ms(n: u32, rate: u32) -> String {
    format!("{:.1}", n as f64 * 1000.0 / rate.max(1) as f64)
}

/// 使う出力の名前（「1 - 2: 名前 / 名前」）
fn span(f: &Facts, first: u32, count: u32) -> String {
    let (a, b) = (first as usize, (first + count) as usize);
    let all = f.outputs.get(a..b.min(f.outputs.len())).unwrap_or_default();
    let number = if all.len() == 1 { format!("{}", a + 1) } else { format!("{} - {b}", a + 1) };
    // 同じ名前の並びなどで長くなりすぎないように、名前は両端だけ
    let names: Vec<&str> = [all.first(), all.last().filter(|_| all.len() > 1)].into_iter().flatten().map(String::as_str).filter(|s| !s.is_empty()).collect();
    if names.is_empty() { number } else { format!("{number}: {}", names.join(if all.len() > 2 { " ... " } else { " / " })) }
}

/// ドライバーごとの値の欄
fn values(ui: &mut egui::Ui, key: &str, mut c: Choice, f: &Facts, width: f32) -> Choice {
    let total = f.outputs.len() as u32;
    let rate = asio::now(key).map(|n| n.rate).or(asio::known_rate(key)).unwrap_or(48000);
    egui::Grid::new("asio-values").num_columns(2).spacing([8.0, 6.0]).show(ui, |ui| {
        ui.label(tr!("使う出力"));
        let count = c.channels.min(total).max(1);
        egui::ComboBox::from_id_salt("asio-first").width(width - 60.0).selected_text(span(f, c.first.min(total.saturating_sub(count)), count)).truncate().show_ui(ui, |ui| {
            for first in (0..=total.saturating_sub(count)).step_by(2) {
                ui.selectable_value(&mut c.first, first, span(f, first, count));
            }
        });
        ui.end_row();
        if total >= 6 {
            ui.label(tr!("チャンネルの数"));
            ui.horizontal(|ui| {
                for (n, t) in [(2, tr!("2 (ステレオ)")), (6, "6 (5.1)"), (8, "8 (7.1)")] {
                    if n <= total && ui.radio(c.channels == n, t).clicked() {
                        (c.channels, c.first) = (n, c.first.min(total - n));
                    }
                }
            });
            ui.end_row();
        }
        ui.label(tr!("バッファの大きさ")).on_hover_text(tr!("小さいほど早く聞こえますが、小さすぎると途切れます。途切れるときは、大きくしてください"));
        let usual = f.sizes.2.max(0) as u32;
        let label = |n: u32| if n == 0 { tf!("ドライバーの勧める大きさ ({usual})") } else { format!("{n} ({} ms)", ms(n, rate)) };
        let sizes = f.buffers();
        if sizes.is_empty() {
            ui.label(tf!("{usual} ({} ms)。変えるときは、ドライバーの設定画面で", ms(usual, rate)));
        } else {
            egui::ComboBox::from_id_salt("asio-buffer").width(width - 60.0).selected_text(label(c.buffer)).show_ui(ui, |ui| {
                for n in std::iter::once(0).chain(sizes) {
                    ui.selectable_value(&mut c.buffer, n, label(n));
                }
            });
        }
        ui.end_row();
    });
    ui.checkbox(&mut c.own_rate, tr!("サンプリングレートは、ドライバーの設定のままにする"))
        .on_hover_text(tr!("オフなら、タイムラインや曲のサンプリングレートに合わせて、ドライバーのものを変えます。ドライバーが受け付けないレートのときは、ドライバーのもののまま、変換して鳴らします"));
    c
}

/// 鳴らしている間の様子
fn now(ui: &mut egui::Ui, key: &str) {
    let Some(n) = asio::now(key) else { return };
    let warn = Pal::of(ui).warn();
    let khz = |r: u32| format!("{} kHz", r as f64 / 1000.0);
    ui.add(egui::Label::new(RichText::new(tf!("{} / バッファ {} ({} ms) / 音が出るまで {} ms / 途切れ {} 回", khz(n.rate), n.buffer, ms(n.buffer, n.rate), ms(n.latency, n.rate), n.gaps)).small().weak()).wrap());
    // （はじめは 16-bit になっているドライバーがある）
    if n.bits <= 16 {
        ui.add(egui::Label::new(RichText::new(tr!("ドライバーは、音を 16-bit で受け取っています。ドライバーの設定画面にビット深度の項目があれば、24-bit 以上にすると、小さな音まで細かく鳴ります")).small().weak()).wrap());
    }
    if let Some(real) = n.speed {
        ui.add(egui::Label::new(RichText::new(tf!("ドライバーは {} と言っていますが、実際は約 {} で動いています。音の高さと速さがずれるので、ドライバーの設定画面で、サンプリングレートを確かめてください", khz(n.rate), khz(real / 100 * 100))).small().color(warn)).wrap());
    }
    // 途切れの回数は、窓を触っていなくても変わる
    ui.ctx().request_repaint_after(std::time::Duration::from_millis(500));
}

/// ロゴと商標の文。ASIO を選ぶ・使う画面に出す
pub fn mark(ui: &mut egui::Ui) {
    ui.horizontal(|ui| {
        if let Some(t) = logo(ui.ctx()) {
            ui.image((t.id(), t.resolution_vec2() / ui.ctx().pixels_per_point()));
        }
        ui.add(egui::Label::new(RichText::new(TRADEMARK).small().weak()).wrap());
    });
}

/// ロゴの高さ（画面の単位）
const HEIGHT: f32 = 76.0;

/// ロゴの絵。画面の拡大率に合わせた大きさにしておく（小さく描くと、細かい所がつぶれるので）
fn logo(ctx: &egui::Context) -> Option<TextureHandle> {
    let id = egui::Id::unique("asio-logo");
    let high = (HEIGHT * ctx.pixels_per_point()).round() as usize;
    if let Some((h, t)) = ctx.data(|d| d.get_temp::<(usize, Option<TextureHandle>)>(id))
        && h == high
    {
        return t;
    }
    let t = asio::logo().and_then(|p| std::fs::read(p).ok()).and_then(|b| picture(&b)).map(|m| ctx.load_texture("asio-logo", shrink(&m, high), egui::TextureOptions::LINEAR));
    ctx.data_mut(|d| d.insert_temp(id, (high, t.clone())));
    t
}

/// PNG を画素にする
fn picture(png: &[u8]) -> Option<ColorImage> {
    let mut d = png::Decoder::new(std::io::Cursor::new(png));
    d.set_transformations(png::Transformations::normalize_to_color8() | png::Transformations::ALPHA);
    let mut r = d.read_info().ok()?;
    let mut b = vec![0; r.output_buffer_size()?];
    let i = r.next_frame(&mut b).ok()?;
    let size = [i.width as usize, i.height as usize];
    match i.color_type {
        png::ColorType::Rgba => Some(ColorImage::from_rgba_unmultiplied(size, &b[..i.buffer_size()])),
        png::ColorType::GrayscaleAlpha => Some(ColorImage::from_rgba_unmultiplied(size, &b[..i.buffer_size()].chunks_exact(2).flat_map(|p| [p[0], p[0], p[0], p[1]]).collect::<Vec<_>>())),
        _ => None,
    }
}

/// 高さ `high` に縮める（元の画素の平均）
fn shrink(m: &ColorImage, high: usize) -> ColorImage {
    let ([w, h], from) = (m.resolution(), m.pixels());
    if high == 0 || high >= h {
        return m.clone();
    }
    let wide = (w * high).div_ceil(h);
    let mut out = Vec::with_capacity(wide * high);
    for y in 0..high {
        for x in 0..wide {
            // 元の絵の中の範囲と、画素ごとの重なり
            let cover = |i: usize, to: usize, from: usize| {
                let (a, b) = (i as f32 * from as f32 / to as f32, (i + 1) as f32 * from as f32 / to as f32);
                (a as usize..(b.ceil() as usize).min(from)).map(move |k| (k, (b.min(k as f32 + 1.0) - a.max(k as f32)).max(0.0)))
            };
            let (mut sum, mut all) = ([0.0f32; 4], 0.0);
            for (sy, ky) in cover(y, high, h) {
                for (sx, kx) in cover(x, wide, w) {
                    let k = kx * ky;
                    all += k;
                    for (s, v) in sum.iter_mut().zip(from[sy * w + sx].to_array()) {
                        *s += v as f32 * k;
                    }
                }
            }
            let [r, g, b, a] = sum.map(|s| (s / all.max(1e-6)).round() as u8);
            out.push(Color32::from_rgba_premultiplied(r, g, b, a));
        }
    }
    ColorImage::new([wide, high], out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outputs_are_named() {
        let f = Facts { outputs: ["Out 1", "Out 2", "", "", "A", "B", "C", "D"].map(String::from).to_vec(), ..Default::default() };
        assert_eq!(span(&f, 0, 2), "1 - 2: Out 1 / Out 2");
        assert_eq!(span(&f, 2, 2), "3 - 4");
        assert_eq!(span(&f, 2, 6), "3 - 8: D");
        assert_eq!(span(&f, 4, 4), "5 - 8: A ... D");
        assert_eq!(span(&Facts { outputs: vec!["Mono".into()], ..Default::default() }, 0, 1), "1: Mono");
    }

    /// 配るロゴ（元のファイルのまま）を読めて、縮めても、白と黒のまま
    #[test]
    fn the_logo_is_readable() {
        let m = picture(include_bytes!("../../../asio/logo/ASIO-compatible-logo-Steinberg-TM-BW.png")).unwrap();
        assert_eq!(m.resolution(), [474, 443]);
        let s = shrink(&m, 76);
        assert_eq!(s.resolution(), [82, 76]);
        let light = |m: &ColorImage| m.pixels().iter().map(|p| p.r() as f64).sum::<f64>() / m.pixels().len() as f64;
        assert!((light(&m) - light(&s)).abs() < 1.0, "{} {}", light(&m), light(&s));
        assert!(s.pixels().iter().all(|p| p.a() > 250));
        // 大きくはしない
        assert_eq!(shrink(&m, 900).resolution(), m.resolution());
    }
}
