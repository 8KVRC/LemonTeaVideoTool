//! ツールボックス・再生まわりのアイコン（フォントや絵文字に頼らずベクターで描く。どの環境でも同じ見た目になる）。
//!
//! 描くたびに画面の画素の大きさで図形を作るので、高 DPI でも拡大した画像のようににじまない。
//! アイコンの枠は正方形にして画素の境目に合わせ（[`icon_rect`]）、色はボタンの状態（通常・マウスを重ねた・押した・
//! 押せない）で [`button`] / [`button_text`] が決める。再生まわりの図形は同じ大きさの三角と棒で組み立てる。

use crate::theme::Pal;
use eframe::egui::{self, Color32, Pos2, Rect, Sense, Shape, Stroke, pos2, vec2};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    /// 選択ツール（矢印）
    Select,
    /// 分割ツール（ハサミ）
    Razor,
    /// 再生位置で分割（ハサミ + 縦線）
    SplitHere,
    Delete,
    Text,
    Marker,
    Link,
    Snap,
    Undo,
    Redo,
    ZoomFit,
    Multicam,
    Settings,
    /// ファイルを開く（フォルダ）
    Open,
    Play,
    Pause,
    /// 1 フレーム戻る / 進む（三角と棒: ◀| / |▶）
    StepBack,
    StepForward,
    /// 先頭へ / 末尾へ（棒と 2 つの三角: |◀◀ / ▶▶|）
    ToStart,
    ToEnd,
    /// 巻き戻し再生（2 つの三角: ◀◀）
    Rewind,
    /// 前 / 次のキーフレームへ
    KeyPrev,
    KeyNext,
    /// 開始点 / 終了点（[ と ]）
    MarkIn,
    MarkOut,
    /// 区間ごとに書き出し（複数のファイル）
    ExportParts,
    /// 結合して書き出し（1 つのファイル）
    ExportJoin,
    /// 動画編集で開く（フィルム）。素材の種類の「動画」にも使う
    Editor,
    /// 小さな三角（左 / 右 / 下）: 前後へ移る・開閉（▸ 閉じている / ▾ 開いている）
    ArrowLeft,
    ArrowRight,
    ArrowDown,
    /// タイムライン（並んだクリップ）
    Timeline,
    /// グループ（枠の中の四角）
    Group,
    /// 画像（額縁と山）
    Image,
    /// アニメーション（はねる玉）
    Animation,
    /// 音声（音符）
    Audio,
    /// ダウンロード（下向きの矢印と受け皿）
    Download,
    /// 閉じる・外す・消す（×）
    Close,
    /// お気に入り（塗った星 / 線だけの星）
    Star,
    StarOutline,
    /// 注意（三角と !）
    Warning,
    /// キーフレーム（塗ったひし形 / 線だけのひし形）
    Keyframe,
    KeyframeEmpty,
    /// 丸（使用中の印）
    Dot,
    /// キーフレームの区間の形: なめらか / ベジェ / 次まで止める
    InterpEase,
    InterpBezier,
    InterpHold,
    /// 錠前（閉じた / 開いた）: トラックのロック
    Lock,
    Unlock,
    /// グラデーション（左から右へ薄くなる四角）
    Gradient,
    /// 投稿（上向きの矢印と受け皿）
    Upload,
    /// 古いコンピューター（どこでも再生）
    OldComputer,
    /// 小さくする（内向きの矢印と箱）
    Shrink,
    /// 大きさを決める（ものさし）
    Ruler,
    /// すぐ終わる（稲妻）
    Bolt,
    /// 作画の道具: ブラシ・点で描く・消しゴム・塗る (バケツ)・太さ直し・色を拾う (スポイト)・紙を動かす (手)
    Brush,
    Points,
    Eraser,
    Bucket,
    LineWidth,
    Dropper,
    Hand,
    /// 見せる / 隠す（目）
    Eye,
    EyeOff,
    /// 止める（四角）・録音（丸）・くり返し（回る矢印）
    Stop,
    Record,
    Repeat,
    /// メトロノーム・ヘッドホン（自分だけの音）
    Metronome,
    Headphones,
    /// 楽器（鍵盤）・マイク・ミキサー（つまみ）・バス（集まる線）
    Piano,
    Mic,
    Mixer,
    Bus,
    Drum,
    Chord,
    Plus,
    /// 再生位置を追いかける（縦の線と、右への矢印）
    Follow,
    /// 一覧（点と線が 3 行）
    List,
    /// ドットバイドット（「1:1」の形）
    Dots,
}

fn p(r: Rect, x: f32, y: f32) -> Pos2 {
    // 0〜1 の座標 → 矩形内
    pos2(r.left() + r.width() * x, r.top() + r.height() * y)
}

/// 再生まわりの三角の半分の高さと、棒の幅（0〜1 の座標）。どのアイコンも同じ大きさで揃える
const TRI_H: f32 = 0.3;
const BAR_W: f32 = 0.12;

/// 横向きの三角（`tip` が先端の x、`base` が底辺の x。左右どちら向きにもなる）
fn tri(painter: &egui::Painter, r: Rect, tip: f32, base: f32, col: Color32) {
    painter.add(Shape::convex_polygon(vec![p(r, tip, 0.5), p(r, base, 0.5 - TRI_H), p(r, base, 0.5 + TRI_H)], col, Stroke::NONE));
}

/// 縦の棒（`x` が左端）
fn bar(painter: &egui::Painter, r: Rect, x: f32, col: Color32) {
    painter.rect_filled(Rect::from_min_max(p(r, x, 0.5 - TRI_H), p(r, x + BAR_W, 0.5 + TRI_H)), 0.0, col);
}

/// 塗った多角形（凹んだ形も。`center` から見て全周が見える形に限る）。三角を並べると境目に AA の筋が出るので、
/// 中は AA なしの三角で塗り、縁を同じ色の細い線でなめらかにする
fn fill_star_shaped(painter: &egui::Painter, center: Pos2, pts: &[Pos2], col: Color32) {
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(center, col);
    for q in pts {
        mesh.colored_vertex(*q, col);
    }
    let n = pts.len() as u32;
    for i in 0..n {
        mesh.add_triangle(0, 1 + i, 1 + (i + 1) % n);
    }
    painter.add(Shape::mesh(mesh));
    painter.add(Shape::closed_line(pts.to_vec(), Stroke::new(1.0, col)));
}

/// 星の頂点（外 5 つと内 5 つ）
fn star_points(r: Rect) -> Vec<Pos2> {
    (0..10)
        .map(|i| {
            let a = -std::f32::consts::FRAC_PI_2 + i as f32 * std::f32::consts::PI / 5.0;
            let k = if i % 2 == 0 { 0.48 } else { 0.2 };
            p(r, 0.5 + k * a.cos(), 0.54 + k * a.sin())
        })
        .collect()
}

/// 0〜1 の座標の曲線（`f` は x → y）
fn curve(painter: &egui::Painter, r: Rect, f: impl Fn(f32) -> f32, s: Stroke) {
    let pts: Vec<Pos2> = (0..=12).map(|i| i as f32 / 12.0).map(|t| p(r, 0.12 + 0.76 * t, f(t))).collect();
    painter.add(Shape::line(pts, s));
}

/// ボタンの枠の中に置くアイコンの正方形（大きさ `side`）。画素の境目に合わせて、縁がにじまないようにする
pub fn icon_rect(ctx: &egui::Context, center: Pos2, side: f32) -> Rect {
    use egui::emath::GuiRounding;
    let ppp = ctx.pixels_per_point();
    let side = (side * ppp).round() / ppp;
    Rect::from_center_size(center, vec2(side, side)).round_to_pixels(ppp)
}

/// アイコンを描く
pub fn paint(painter: &egui::Painter, r: Rect, icon: Icon, col: Color32) {
    let s = Stroke::new((r.width() / 12.0).max(1.4), col);
    match icon {
        Icon::Select => {
            let pts = vec![p(r, 0.28, 0.12), p(r, 0.28, 0.82), p(r, 0.44, 0.66), p(r, 0.56, 0.9), p(r, 0.66, 0.85), p(r, 0.54, 0.62), p(r, 0.76, 0.62)];
            painter.add(Shape::convex_polygon(pts[..3].iter().copied().chain([pts[6]]).collect(), col, Stroke::NONE));
            painter.add(Shape::closed_line(pts, s));
        }
        Icon::Razor | Icon::SplitHere => {
            // ハサミ: 2 つの輪と交差する刃
            let (c1, c2) = (p(r, 0.3, 0.75), p(r, 0.7, 0.75));
            let rad = r.width() * 0.13;
            painter.circle_stroke(c1, rad, s);
            painter.circle_stroke(c2, rad, s);
            painter.line_segment([p(r, 0.38, 0.65), p(r, 0.72, 0.1)], s);
            painter.line_segment([p(r, 0.62, 0.65), p(r, 0.28, 0.1)], s);
            if icon == Icon::SplitHere {
                painter.line_segment([p(r, 0.5, 0.0), p(r, 0.5, 1.0)], Stroke::new(s.width, Pal::of_ctx(painter.ctx()).pick(Color32::from_rgb(255, 80, 80), Color32::from_rgb(215, 40, 40))));
            }
        }
        Icon::Delete => {
            painter.line_segment([p(r, 0.2, 0.25), p(r, 0.8, 0.25)], s);
            painter.line_segment([p(r, 0.4, 0.15), p(r, 0.6, 0.15)], s);
            painter.add(Shape::closed_line(vec![p(r, 0.28, 0.3), p(r, 0.72, 0.3), p(r, 0.66, 0.88), p(r, 0.34, 0.88)], s));
            painter.line_segment([p(r, 0.44, 0.42), p(r, 0.45, 0.76)], s);
            painter.line_segment([p(r, 0.56, 0.42), p(r, 0.55, 0.76)], s);
        }
        Icon::Text => {
            painter.line_segment([p(r, 0.2, 0.2), p(r, 0.8, 0.2)], Stroke::new(s.width * 1.4, col));
            painter.line_segment([p(r, 0.5, 0.2), p(r, 0.5, 0.85)], Stroke::new(s.width * 1.4, col));
        }
        Icon::Marker => {
            painter.add(Shape::convex_polygon(vec![p(r, 0.28, 0.15), p(r, 0.72, 0.15), p(r, 0.72, 0.6), p(r, 0.5, 0.85), p(r, 0.28, 0.6)], col, Stroke::NONE));
        }
        Icon::Link => {
            // 鎖: 斜めの 2 つの輪
            for (cx, cy) in [(0.36, 0.62), (0.64, 0.38)] {
                let c = p(r, cx, cy);
                let (w, h) = (r.width() * 0.2, r.height() * 0.12);
                let rot = |dx: f32, dy: f32| pos2(c.x + (dx - dy) * 0.707, c.y + (dx + dy) * 0.707);
                let pts: Vec<Pos2> = (0..16).map(|i| i as f32 / 16.0 * std::f32::consts::TAU).map(|a| rot(a.cos() * w, a.sin() * h)).collect();
                painter.add(Shape::closed_line(pts, s));
            }
        }
        Icon::Snap => {
            // 磁石（U 字）
            let pts: Vec<Pos2> = (0..=12).map(|i| std::f32::consts::PI * i as f32 / 12.0).map(|a| p(r, 0.5 + 0.28 * a.cos(), 0.45 + 0.3 * a.sin())).collect();
            painter.add(Shape::line(pts, Stroke::new(s.width * 1.6, col)));
            painter.line_segment([p(r, 0.22, 0.45), p(r, 0.22, 0.15)], Stroke::new(s.width * 1.6, col));
            painter.line_segment([p(r, 0.78, 0.45), p(r, 0.78, 0.15)], Stroke::new(s.width * 1.6, col));
            painter.line_segment([p(r, 0.15, 0.22), p(r, 0.29, 0.22)], Stroke::new(s.width, Pal::of_ctx(painter.ctx()).pick(Color32::from_rgb(255, 90, 90), Color32::from_rgb(215, 40, 40))));
            painter.line_segment([p(r, 0.71, 0.22), p(r, 0.85, 0.22)], Stroke::new(s.width, Pal::of_ctx(painter.ctx()).pick(Color32::from_rgb(255, 90, 90), Color32::from_rgb(215, 40, 40))));
        }
        Icon::Undo | Icon::Redo => {
            let flip = icon == Icon::Redo;
            let fx = |x: f32| if flip { 1.0 - x } else { x };
            let pts: Vec<Pos2> = (0..=10).map(|i| std::f32::consts::PI * (0.5 + i as f32 / 10.0 * 1.1)).map(|a| p(r, fx(0.55 + 0.28 * -a.cos()), 0.55 + 0.25 * -a.sin())).collect();
            let start = pts[0];
            painter.add(Shape::line(pts, s));
            let tip = start;
            painter.add(Shape::convex_polygon(vec![pos2(tip.x + if flip { -0.0 } else { 0.0 }, tip.y - r.height() * 0.15), pos2(tip.x, tip.y + r.height() * 0.15), pos2(tip.x + r.width() * if flip { 0.18 } else { -0.18 }, tip.y)], col, Stroke::NONE));
        }
        Icon::ZoomFit => {
            painter.line_segment([p(r, 0.15, 0.5), p(r, 0.85, 0.5)], s);
            for (x, d) in [(0.15, 1.0), (0.85, -1.0)] {
                painter.line_segment([p(r, x, 0.5), p(r, x + 0.15 * d, 0.35)], s);
                painter.line_segment([p(r, x, 0.5), p(r, x + 0.15 * d, 0.65)], s);
            }
            painter.line_segment([p(r, 0.08, 0.2), p(r, 0.08, 0.8)], s);
            painter.line_segment([p(r, 0.92, 0.2), p(r, 0.92, 0.8)], s);
        }
        Icon::Multicam => {
            for (x, y) in [(0.12, 0.18), (0.54, 0.18), (0.12, 0.56), (0.54, 0.56)] {
                painter.rect_stroke(Rect::from_min_size(p(r, x, y), vec2(r.width() * 0.34, r.height() * 0.26)), 1.0, s, egui::StrokeKind::Middle);
            }
        }
        Icon::Settings => {
            let c = r.center();
            for i in 0..8 {
                let a = i as f32 / 8.0 * std::f32::consts::TAU;
                painter.line_segment([pos2(c.x + a.cos() * r.width() * 0.22, c.y + a.sin() * r.height() * 0.22), pos2(c.x + a.cos() * r.width() * 0.38, c.y + a.sin() * r.height() * 0.38)], Stroke::new(s.width * 1.5, col));
            }
            painter.circle_stroke(c, r.width() * 0.22, s);
            painter.circle_filled(c, r.width() * 0.08, col);
        }
        Icon::Open => {
            painter.add(Shape::closed_line(vec![p(r, 0.1, 0.25), p(r, 0.38, 0.25), p(r, 0.46, 0.35), p(r, 0.9, 0.35), p(r, 0.9, 0.82), p(r, 0.1, 0.82)], s));
            painter.line_segment([p(r, 0.1, 0.45), p(r, 0.9, 0.45)], s);
        }
        Icon::Play => {
            // 再生だけは少し大きく（三角の高さ 0.36、重心が真ん中に来るよう右へ寄せる）
            painter.add(Shape::convex_polygon(vec![p(r, 0.88, 0.5), p(r, 0.26, 0.14), p(r, 0.26, 0.86)], col, Stroke::NONE));
        }
        Icon::Pause => {
            for x in [0.24, 0.58] {
                painter.rect_filled(Rect::from_min_max(p(r, x, 0.5 - TRI_H), p(r, x + BAR_W * 1.5, 0.5 + TRI_H)), 0.0, col);
            }
        }
        Icon::StepBack | Icon::StepForward => {
            // 1 フレーム: 三角と、その底辺の側の棒（◀| / |▶）
            let m = |x: f32| if icon == Icon::StepForward { 1.0 - x } else { x };
            let (bx, bw) = (m(0.7), if icon == Icon::StepForward { -BAR_W } else { BAR_W });
            painter.rect_filled(Rect::from_two_pos(p(r, bx, 0.5 - TRI_H), p(r, bx + bw, 0.5 + TRI_H)), 0.0, col);
            tri(painter, r, m(0.14), m(0.6), col);
        }
        Icon::ToStart | Icon::ToEnd => {
            // 端へ: 棒と 2 つの三角（|◀◀ / ▶▶|）
            if icon == Icon::ToStart {
                bar(painter, r, 0.06, col);
                tri(painter, r, 0.2, 0.53, col);
                tri(painter, r, 0.53, 0.86, col);
            } else {
                bar(painter, r, 1.0 - 0.06 - BAR_W, col);
                tri(painter, r, 0.8, 0.47, col);
                tri(painter, r, 0.47, 0.14, col);
            }
        }
        Icon::Rewind => {
            tri(painter, r, 0.1, 0.5, col);
            tri(painter, r, 0.5, 0.9, col);
        }
        Icon::KeyPrev | Icon::KeyNext => {
            // ひし形（キーフレーム）と矢印
            let fx = |x: f32| if icon == Icon::KeyNext { 1.0 - x } else { x };
            painter.add(Shape::convex_polygon(vec![p(r, fx(0.62), 0.25), p(r, fx(0.84), 0.5), p(r, fx(0.62), 0.75), p(r, fx(0.4), 0.5)], col, Stroke::NONE));
            painter.add(Shape::convex_polygon(vec![p(r, fx(0.08), 0.5), p(r, fx(0.3), 0.32), p(r, fx(0.3), 0.68)], col, Stroke::NONE));
        }
        Icon::MarkIn | Icon::MarkOut => {
            let fx = |x: f32| if icon == Icon::MarkOut { 1.0 - x } else { x };
            let w = Stroke::new(s.width * 1.5, Pal::of_ctx(painter.ctx()).fg(Color32::from_rgb(90, 220, 130)));
            painter.line_segment([p(r, fx(0.35), 0.12), p(r, fx(0.35), 0.88)], w);
            painter.line_segment([p(r, fx(0.35), 0.12), p(r, fx(0.62), 0.12)], w);
            painter.line_segment([p(r, fx(0.35), 0.88), p(r, fx(0.62), 0.88)], w);
            painter.add(Shape::convex_polygon(vec![p(r, fx(0.5), 0.36), p(r, fx(0.85), 0.5), p(r, fx(0.5), 0.64)], col, Stroke::NONE));
        }
        Icon::ExportParts | Icon::ExportJoin => {
            // 下向きの矢印と、区間（複数 / 1 つ）
            painter.line_segment([p(r, 0.5, 0.08), p(r, 0.5, 0.5)], s);
            painter.add(Shape::convex_polygon(vec![p(r, 0.32, 0.4), p(r, 0.68, 0.4), p(r, 0.5, 0.6)], col, Stroke::NONE));
            if icon == Icon::ExportParts {
                for x in [0.08, 0.38, 0.68] {
                    painter.rect_filled(Rect::from_min_size(p(r, x, 0.72), vec2(r.width() * 0.24, r.height() * 0.18)), 1.0, col);
                }
            } else {
                painter.rect_filled(Rect::from_min_size(p(r, 0.08, 0.72), vec2(r.width() * 0.84, r.height() * 0.18)), 1.0, col);
            }
        }
        Icon::Editor => {
            // フィルム
            painter.rect_stroke(Rect::from_min_max(p(r, 0.15, 0.12), p(r, 0.85, 0.88)), 1.0, s, egui::StrokeKind::Middle);
            for y in [0.22, 0.42, 0.62, 0.8] {
                painter.rect_filled(Rect::from_center_size(p(r, 0.26, y), vec2(r.width() * 0.08, r.height() * 0.08)), 0.0, col);
                painter.rect_filled(Rect::from_center_size(p(r, 0.74, y), vec2(r.width() * 0.08, r.height() * 0.08)), 0.0, col);
            }
        }
        Icon::ArrowLeft => tri(painter, r, 0.22, 0.72, col),
        Icon::ArrowRight => tri(painter, r, 0.78, 0.28, col),
        Icon::ArrowDown => {
            painter.add(Shape::convex_polygon(vec![p(r, 0.2, 0.3), p(r, 0.8, 0.3), p(r, 0.5, 0.76)], col, Stroke::NONE));
        }
        Icon::Timeline => {
            // 3 本のトラックに並んだクリップ
            for (y, x0, x1) in [(0.16, 0.08, 0.6), (0.42, 0.3, 0.92), (0.68, 0.08, 0.74)] {
                painter.rect_filled(Rect::from_min_max(p(r, x0, y), p(r, x1, y + 0.18)), 1.0, col);
            }
        }
        Icon::Group => {
            painter.rect_stroke(Rect::from_min_max(p(r, 0.1, 0.1), p(r, 0.9, 0.9)), 1.5, s, egui::StrokeKind::Middle);
            painter.rect_filled(Rect::from_min_max(p(r, 0.3, 0.3), p(r, 0.7, 0.7)), 1.0, col);
        }
        Icon::Brush => {
            // 斜めの軸と、先の太い穂
            painter.line_segment([p(r, 0.92, 0.08), p(r, 0.5, 0.5)], Stroke::new(s.width * 1.7, col));
            painter.add(Shape::convex_polygon(vec![p(r, 0.36, 0.48), p(r, 0.52, 0.64), p(r, 0.4, 0.8), p(r, 0.08, 0.92), p(r, 0.2, 0.62)], col, Stroke::NONE));
        }
        Icon::Points => {
            // 点を通る曲線
            let c = |t: f32| { let u = 1.0 - t; let q = |a: f32, b: f32, c: f32, d: f32| u * u * u * a + 3.0 * u * u * t * b + 3.0 * u * t * t * c + t * t * t * d; p(r, q(0.12, 0.2, 0.75, 0.88), q(0.8, -0.35, 1.3, 0.2)) };
            painter.add(Shape::line((0..=16).map(|i| c(i as f32 / 16.0)).collect(), s));
            for t in [0.0, 0.5, 1.0] {
                painter.circle_filled(c(t), r.width() * 0.13, col);
            }
        }
        Icon::Eraser => {
            painter.add(Shape::closed_line(vec![p(r, 0.56, 0.1), p(r, 0.92, 0.46), p(r, 0.48, 0.9), p(r, 0.26, 0.9), p(r, 0.08, 0.7), p(r, 0.08, 0.58)], s));
            painter.add(Shape::convex_polygon(vec![p(r, 0.32, 0.34), p(r, 0.68, 0.7), p(r, 0.48, 0.9), p(r, 0.26, 0.9), p(r, 0.08, 0.7), p(r, 0.08, 0.58)], col.gamma_multiply(0.45), Stroke::NONE));
            painter.line_segment([p(r, 0.48, 0.92), p(r, 0.94, 0.92)], s);
        }
        Icon::Bucket => {
            painter.add(Shape::convex_polygon(vec![p(r, 0.42, 0.14), p(r, 0.78, 0.5), p(r, 0.42, 0.86), p(r, 0.06, 0.5)], col.gamma_multiply(0.45), Stroke::NONE));
            painter.add(Shape::closed_line(vec![p(r, 0.42, 0.14), p(r, 0.78, 0.5), p(r, 0.42, 0.86), p(r, 0.06, 0.5)], s));
            painter.add(Shape::convex_polygon(vec![p(r, 0.88, 0.52), p(r, 0.98, 0.76), p(r, 0.93, 0.88), p(r, 0.83, 0.88), p(r, 0.78, 0.76)], col, Stroke::NONE));
        }
        Icon::LineWidth => {
            // 真ん中が太く、両端が細い線
            let half = |x: f32| 0.03 + 0.2 * (std::f32::consts::PI * (x - 0.06) / 0.88).sin().max(0.0);
            let n = 12;
            for i in 0..n {
                let (a, b) = (0.06 + 0.88 * i as f32 / n as f32, 0.06 + 0.88 * (i + 1) as f32 / n as f32);
                painter.add(Shape::convex_polygon(vec![p(r, a, 0.5 - half(a)), p(r, b, 0.5 - half(b)), p(r, b, 0.5 + half(b)), p(r, a, 0.5 + half(a))], col, Stroke::NONE));
            }
        }
        Icon::Dropper => {
            painter.line_segment([p(r, 0.12, 0.88), p(r, 0.6, 0.4)], Stroke::new(s.width * 2.2, col.gamma_multiply(0.6)));
            painter.line_segment([p(r, 0.46, 0.26), p(r, 0.74, 0.54)], Stroke::new(s.width * 1.6, col));
            painter.line_segment([p(r, 0.62, 0.38), p(r, 0.84, 0.16)], Stroke::new(s.width * 3.2, col));
        }
        Icon::Hand => {
            // 上下左右の矢印
            painter.line_segment([p(r, 0.5, 0.1), p(r, 0.5, 0.9)], s);
            painter.line_segment([p(r, 0.1, 0.5), p(r, 0.9, 0.5)], s);
            for (x, y) in [(0.0, -1.0), (0.0, 1.0), (-1.0, 0.0), (1.0, 0.0)] {
                let q = |a: f32, b: f32| p(r, 0.5 + x * a - y * b, 0.5 + y * a + x * b);
                painter.add(Shape::convex_polygon(vec![q(0.48, 0.0), q(0.3, 0.15), q(0.3, -0.15)], col, Stroke::NONE));
            }
        }
        Icon::Eye | Icon::EyeOff => {
            let lid = |up: f32| (0..=12).map(move |i| { let t = i as f32 / 12.0; (0.04 + 0.92 * t, 0.5 - up * 0.34 * (std::f32::consts::PI * t).sin()) });
            painter.add(Shape::line(lid(1.0).map(|(x, y)| p(r, x, y)).collect(), s));
            painter.add(Shape::line(lid(-1.0).map(|(x, y)| p(r, x, y)).collect(), s));
            painter.circle_filled(p(r, 0.5, 0.5), r.width() * 0.15, col);
            if icon == Icon::EyeOff {
                painter.line_segment([p(r, 0.12, 0.9), p(r, 0.88, 0.1)], Stroke::new(s.width * 1.3, col));
            }
        }
        Icon::Animation => {
            // 地面と、弧を描いてはねる玉（前の位置は小さく薄い点）
            painter.line_segment([p(r, 0.08, 0.9), p(r, 0.92, 0.9)], s);
            for (x, y, k, a) in [(0.14, 0.66, 0.06, 0.45), (0.24, 0.42, 0.07, 0.6), (0.4, 0.27, 0.08, 0.8)] {
                painter.circle_filled(p(r, x, y), r.width() * k, col.gamma_multiply(a));
            }
            painter.circle_filled(p(r, 0.68, 0.36), r.width() * 0.21, col);
        }
        Icon::Image => {
            painter.rect_stroke(Rect::from_min_max(p(r, 0.08, 0.16), p(r, 0.92, 0.84)), 1.0, s, egui::StrokeKind::Middle);
            painter.add(Shape::convex_polygon(vec![p(r, 0.18, 0.74), p(r, 0.4, 0.42), p(r, 0.62, 0.74)], col, Stroke::NONE));
            painter.add(Shape::convex_polygon(vec![p(r, 0.48, 0.74), p(r, 0.66, 0.52), p(r, 0.82, 0.74)], col, Stroke::NONE));
            painter.circle_filled(p(r, 0.7, 0.34), r.width() * 0.07, col);
        }
        Icon::Stop => {
            painter.rect_filled(Rect::from_min_max(p(r, 0.22, 0.22), p(r, 0.78, 0.78)), r.width() * 0.06, col);
        }
        Icon::Record => {
            painter.circle_filled(p(r, 0.5, 0.5), r.width() * 0.32, col);
        }
        Icon::Repeat => {
            // 角の丸い輪に、矢じりを 2 つ
            painter.add(Shape::line(vec![p(r, 0.12, 0.5), p(r, 0.12, 0.38), p(r, 0.22, 0.28), p(r, 0.72, 0.28)], s));
            painter.add(Shape::line(vec![p(r, 0.88, 0.5), p(r, 0.88, 0.62), p(r, 0.78, 0.72), p(r, 0.28, 0.72)], s));
            painter.add(Shape::convex_polygon(vec![p(r, 0.7, 0.12), p(r, 0.92, 0.28), p(r, 0.7, 0.44)], col, Stroke::NONE));
            painter.add(Shape::convex_polygon(vec![p(r, 0.3, 0.56), p(r, 0.08, 0.72), p(r, 0.3, 0.88)], col, Stroke::NONE));
        }
        Icon::Metronome => {
            painter.add(Shape::closed_line(vec![p(r, 0.38, 0.1), p(r, 0.62, 0.1), p(r, 0.84, 0.9), p(r, 0.16, 0.9)], s));
            painter.line_segment([p(r, 0.5, 0.72), p(r, 0.8, 0.2)], s);
            painter.line_segment([p(r, 0.22, 0.68), p(r, 0.78, 0.68)], s);
        }
        Icon::Headphones => {
            let c = p(r, 0.5, 0.52);
            let k = r.width() * 0.36;
            let arc: Vec<Pos2> = (0..=12).map(|i| std::f32::consts::PI * (1.0 + i as f32 / 12.0)).map(|a| pos2(c.x + k * a.cos(), c.y + k * a.sin())).collect();
            painter.add(Shape::line(arc, s));
            painter.rect_filled(Rect::from_min_max(p(r, 0.08, 0.52), p(r, 0.28, 0.88)), r.width() * 0.07, col);
            painter.rect_filled(Rect::from_min_max(p(r, 0.72, 0.52), p(r, 0.92, 0.88)), r.width() * 0.07, col);
        }
        Icon::Piano => {
            painter.add(Shape::closed_line(vec![p(r, 0.08, 0.16), p(r, 0.92, 0.16), p(r, 0.92, 0.86), p(r, 0.08, 0.86)], s));
            for x in [0.36, 0.64] {
                painter.rect_filled(Rect::from_min_max(p(r, x - 0.08, 0.16), p(r, x + 0.08, 0.58)), 0.0, col);
                painter.line_segment([p(r, x, 0.58), p(r, x, 0.86)], s);
            }
        }
        Icon::Mic => {
            painter.rect_filled(Rect::from_min_max(p(r, 0.36, 0.08), p(r, 0.64, 0.58)), r.width() * 0.14, col);
            let c = p(r, 0.5, 0.46);
            let k = r.width() * 0.28;
            let arc: Vec<Pos2> = (0..=10).map(|i| std::f32::consts::PI * i as f32 / 10.0).map(|a| pos2(c.x + k * a.cos(), c.y + k * a.sin())).collect();
            painter.add(Shape::line(arc, s));
            painter.line_segment([p(r, 0.5, 0.74), p(r, 0.5, 0.92)], s);
            painter.line_segment([p(r, 0.3, 0.92), p(r, 0.7, 0.92)], s);
        }
        Icon::Mixer => {
            for (x, y) in [(0.2, 0.62), (0.5, 0.3), (0.8, 0.5)] {
                painter.line_segment([p(r, x, 0.1), p(r, x, 0.9)], s);
                painter.rect_filled(Rect::from_center_size(p(r, x, y), vec2(r.width() * 0.24, r.height() * 0.16)), 1.0, col);
            }
        }
        Icon::Bus => {
            // 3 本の線が 1 つに集まる
            for y in [0.18, 0.5, 0.82] {
                painter.add(Shape::line(vec![p(r, 0.08, y), p(r, 0.36, y), p(r, 0.6, 0.5)], s));
            }
            painter.line_segment([p(r, 0.6, 0.5), p(r, 0.78, 0.5)], s);
            painter.add(Shape::convex_polygon(vec![p(r, 0.74, 0.32), p(r, 0.96, 0.5), p(r, 0.74, 0.68)], col, Stroke::NONE));
        }
        Icon::Drum => {
            painter.add(Shape::ellipse_stroke(p(r, 0.5, 0.4), vec2(r.width() * 0.4, r.height() * 0.16), s));
            painter.add(Shape::line(vec![p(r, 0.1, 0.4), p(r, 0.1, 0.72), p(r, 0.26, 0.84), p(r, 0.5, 0.88), p(r, 0.74, 0.84), p(r, 0.9, 0.72), p(r, 0.9, 0.4)], s));
            painter.line_segment([p(r, 0.56, 0.36), p(r, 0.88, 0.06)], s);
        }
        Icon::Chord => {
            // 3 つ重なった音符の玉
            for (x, y) in [(0.44, 0.8), (0.44, 0.56), (0.44, 0.32)] {
                painter.add(Shape::ellipse_filled(p(r, x, y), vec2(r.width() * 0.2, r.height() * 0.12), col));
            }
            painter.line_segment([p(r, 0.63, 0.8), p(r, 0.63, 0.06)], s);
        }
        Icon::Dots => {
            for x in [0.2, 0.82] {
                painter.line_segment([p(r, x, 0.18), p(r, x, 0.84)], s);
                painter.line_segment([p(r, x, 0.18), p(r, x - 0.16, 0.32)], s);
            }
            for y in [0.38, 0.68] {
                painter.circle_filled(p(r, 0.48, y), r.width() * 0.07, col);
            }
        }
        Icon::List => {
            for y in [0.22, 0.5, 0.78] {
                painter.circle_filled(p(r, 0.14, y), r.width() * 0.07, col);
                painter.line_segment([p(r, 0.34, y), p(r, 0.92, y)], s);
            }
        }
        Icon::Follow => {
            painter.line_segment([p(r, 0.24, 0.1), p(r, 0.24, 0.9)], s);
            painter.line_segment([p(r, 0.24, 0.5), p(r, 0.66, 0.5)], s);
            painter.add(Shape::convex_polygon(vec![p(r, 0.62, 0.28), p(r, 0.92, 0.5), p(r, 0.62, 0.72)], col, Stroke::NONE));
        }
        Icon::Plus => {
            painter.line_segment([p(r, 0.5, 0.16), p(r, 0.5, 0.84)], s);
            painter.line_segment([p(r, 0.16, 0.5), p(r, 0.84, 0.5)], s);
        }
        Icon::Audio => {
            // 音符: 玉・棒・旗
            painter.add(Shape::ellipse_filled(p(r, 0.36, 0.74), vec2(r.width() * 0.17, r.height() * 0.13), col));
            painter.line_segment([p(r, 0.5, 0.74), p(r, 0.5, 0.12)], s);
            painter.add(Shape::line(vec![p(r, 0.5, 0.12), p(r, 0.66, 0.22), p(r, 0.78, 0.38)], s));
        }
        Icon::Download => {
            painter.line_segment([p(r, 0.5, 0.1), p(r, 0.5, 0.5)], s);
            painter.add(Shape::convex_polygon(vec![p(r, 0.26, 0.42), p(r, 0.74, 0.42), p(r, 0.5, 0.7)], col, Stroke::NONE));
            painter.add(Shape::line(vec![p(r, 0.12, 0.66), p(r, 0.12, 0.88), p(r, 0.88, 0.88), p(r, 0.88, 0.66)], s));
        }
        Icon::Upload => {
            painter.line_segment([p(r, 0.5, 0.36), p(r, 0.5, 0.7)], s);
            painter.add(Shape::convex_polygon(vec![p(r, 0.26, 0.4), p(r, 0.74, 0.4), p(r, 0.5, 0.12)], col, Stroke::NONE));
            painter.add(Shape::line(vec![p(r, 0.12, 0.66), p(r, 0.12, 0.88), p(r, 0.88, 0.88), p(r, 0.88, 0.66)], s));
        }
        Icon::OldComputer => {
            // ブラウン管のモニター (中に再生の三角) と、横置きの本体 (電源のランプとフロッピーの口)
            painter.rect_stroke(Rect::from_min_max(p(r, 0.14, 0.05), p(r, 0.86, 0.62)), r.width() * 0.09, s, egui::StrokeKind::Middle);
            tri(painter, Rect::from_center_size(p(r, 0.52, 0.335), r.size() * 0.5), 0.8, 0.28, col);
            painter.rect_stroke(Rect::from_min_max(p(r, 0.04, 0.72), p(r, 0.96, 0.95)), r.width() * 0.04, s, egui::StrokeKind::Middle);
            painter.line_segment([p(r, 0.54, 0.835), p(r, 0.82, 0.835)], s);
            painter.circle_filled(p(r, 0.19, 0.835), s.width * 0.8, col);
        }
        Icon::Shrink => {
            // 上下から中の線へ向かう矢印
            painter.line_segment([p(r, 0.12, 0.5), p(r, 0.88, 0.5)], s);
            for (from, neck, tip) in [(0.04, 0.2, 0.4), (0.96, 0.8, 0.6)] {
                painter.line_segment([p(r, 0.5, from), p(r, 0.5, neck)], s);
                painter.add(Shape::convex_polygon(vec![p(r, 0.3, neck), p(r, 0.7, neck), p(r, 0.5, tip)], col, Stroke::NONE));
            }
        }
        Icon::Ruler => {
            painter.rect_stroke(Rect::from_min_max(p(r, 0.04, 0.3), p(r, 0.96, 0.7)), 1.0, s, egui::StrokeKind::Middle);
            for (x, h) in [(0.22, 0.48), (0.36, 0.42), (0.5, 0.52), (0.64, 0.42), (0.78, 0.48)] {
                painter.line_segment([p(r, x, 0.3), p(r, x, h)], s);
            }
        }
        Icon::Bolt => {
            let pts = [(0.6, 0.04), (0.2, 0.56), (0.46, 0.56), (0.38, 0.96), (0.8, 0.42), (0.53, 0.42)].map(|(x, y)| p(r, x, y));
            fill_star_shaped(painter, p(r, 0.5, 0.49), &pts, col);
        }
        Icon::Close => {
            let w = Stroke::new(s.width * 1.15, col);
            painter.line_segment([p(r, 0.22, 0.22), p(r, 0.78, 0.78)], w);
            painter.line_segment([p(r, 0.78, 0.22), p(r, 0.22, 0.78)], w);
        }
        Icon::Star => fill_star_shaped(painter, p(r, 0.5, 0.54), &star_points(r), col),
        Icon::StarOutline => {
            painter.add(Shape::closed_line(star_points(r.shrink(s.width * 0.4)), s));
        }
        Icon::Warning => {
            painter.add(Shape::closed_line(vec![p(r, 0.5, 0.1), p(r, 0.94, 0.88), p(r, 0.06, 0.88)], s));
            painter.line_segment([p(r, 0.5, 0.36), p(r, 0.5, 0.62)], Stroke::new(s.width * 1.2, col));
            painter.circle_filled(p(r, 0.5, 0.75), s.width * 0.7, col);
        }
        Icon::Keyframe => {
            painter.add(Shape::convex_polygon(vec![p(r, 0.5, 0.1), p(r, 0.9, 0.5), p(r, 0.5, 0.9), p(r, 0.1, 0.5)], col, Stroke::NONE));
        }
        Icon::KeyframeEmpty => {
            painter.add(Shape::closed_line(vec![p(r, 0.5, 0.14), p(r, 0.86, 0.5), p(r, 0.5, 0.86), p(r, 0.14, 0.5)], s));
        }
        Icon::Dot => {
            painter.circle_filled(r.center(), r.width() * 0.28, col);
        }
        Icon::InterpEase => curve(painter, r, |t| 0.8 - 0.6 * t * t * (3.0 - 2.0 * t), s),
        Icon::InterpBezier => {
            // 曲線と、両端の取っ手
            curve(painter, r, |t| 0.8 - 0.6 * (1.0 - (1.0 - t).powi(3)), s);
            painter.circle_filled(p(r, 0.12, 0.8), s.width, col);
            painter.circle_filled(p(r, 0.88, 0.2), s.width, col);
        }
        Icon::InterpHold => {
            painter.add(Shape::line(vec![p(r, 0.1, 0.78), p(r, 0.66, 0.78), p(r, 0.66, 0.22), p(r, 0.9, 0.22)], s));
        }
        Icon::Lock | Icon::Unlock => {
            // 本体（塗った四角）と、つる（閉じていれば両脚が本体に入る。開いていれば右の脚が浮く）
            painter.rect_filled(Rect::from_min_max(p(r, 0.2, 0.46), p(r, 0.8, 0.9)), 1.5, col);
            let right = if icon == Icon::Lock { 0.46 } else { 0.3 };
            let mut pts = vec![p(r, 0.32, 0.46), p(r, 0.32, 0.3)];
            for i in 0..=8 {
                let a = std::f32::consts::PI * (1.0 - i as f32 / 8.0);
                pts.push(p(r, 0.5 + 0.18 * a.cos(), 0.3 - 0.2 * a.sin()));
            }
            pts.push(p(r, 0.68, right));
            painter.add(Shape::line(pts, s));
        }
        Icon::Gradient => {
            let b = Rect::from_min_max(p(r, 0.1, 0.2), p(r, 0.9, 0.8));
            let mut m = egui::Mesh::default();
            for (q, c) in [(b.left_top(), col), (b.right_top(), Color32::TRANSPARENT), (b.right_bottom(), Color32::TRANSPARENT), (b.left_bottom(), col)] {
                m.colored_vertex(q, c);
            }
            m.add_triangle(0, 1, 2);
            m.add_triangle(0, 2, 3);
            painter.add(Shape::mesh(m));
            painter.rect_stroke(b, 0.0, Stroke::new(1.0, col), egui::StrokeKind::Inside);
        }
    }
}

/// `center` を中心に大きさ `side` で描く（画素の境目に合わせる）
pub fn paint_at(painter: &egui::Painter, center: Pos2, side: f32, icon: Icon, col: Color32) {
    paint(painter, icon_rect(painter.ctx(), center, side), icon, col);
}

/// 文字と並べる大きさ（13〜14 の字と同じくらい）
pub const TEXT_SIDE: f32 = 13.0;

/// ボタン・一覧の項目・コンボボックスの中で文字と並べるアイコン（`Button::new((icons::atom(Icon::Play), "再生"))`）。
/// 色は部品の文字の色（テーマ・マウスを重ねた・押した・押せないに合わせて変わる）
pub fn atom<'a>(icon: Icon) -> egui::Atom<'a> {
    atom_sized(icon, TEXT_SIDE, None)
}

/// 決まった色のアイコン（キーフレームの有無・お気に入りの ON / OFF など、色に意味があるもの）
pub fn atom_col<'a>(icon: Icon, col: Color32) -> egui::Atom<'a> {
    atom_sized(icon, TEXT_SIDE, Some(col))
}

/// 大きさと色（None は部品の文字の色）を決めたアイコン
pub fn atom_sized<'a>(icon: Icon, side: f32, col: Option<Color32>) -> egui::Atom<'a> {
    egui::Atom::paint(vec2(side, side), move |ui, a| {
        paint_at(ui.painter(), a.rect.center(), side, icon, col.unwrap_or(a.fallback_text_color));
    })
}

/// アイコンと文字を並べたラベル（色は `col`。None は普通の文字の色）。長い文字は折り返し、アイコンは 1 行目の高さに置く
pub fn label(ui: &mut egui::Ui, icon: Icon, col: Option<Color32>, text: impl Into<egui::WidgetText>) -> egui::Response {
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        let (r, _) = ui.allocate_exact_size(vec2(TEXT_SIDE, 1.0), Sense::hover());
        let c = col.unwrap_or_else(|| ui.visuals().text_color());
        let resp = ui.add(egui::Label::new(text).wrap());
        // 1 行目の真ん中（行の高さは文字の大きさ。折り返したときも 1 行目に）
        let line = resp.rect.height().min(ui.text_style_height(&egui::TextStyle::Body));
        let side = TEXT_SIDE.min(line);
        paint_at(ui.painter(), pos2(r.center().x, resp.rect.top() + line / 2.0), side, icon, c);
        resp
    })
    .inner
}

/// アイコンのボタン（`selected` で押された状態）。マウスを重ねると説明を出す。
pub fn button(ui: &mut egui::Ui, icon: Icon, selected: bool, tooltip: &str) -> egui::Response {
    button_sized(ui, icon, selected, tooltip, vec2(30.0, 28.0))
}

/// 幅の狭いアイコンのボタン（再生まわりのように並べる数が多い所。アイコンの大きさは同じ）
pub fn button_narrow(ui: &mut egui::Ui, icon: Icon, selected: bool, tooltip: &str) -> egui::Response {
    button_sized(ui, icon, selected, tooltip, vec2(26.0, 28.0))
}

fn button_sized(ui: &mut egui::Ui, icon: Icon, selected: bool, tooltip: &str, size: egui::Vec2) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let visuals = ui.style().interact_selectable(&resp, selected);
    let bg = if selected { ui.visuals().selection.bg_fill } else if resp.hovered() { visuals.bg_fill } else { Color32::TRANSPARENT };
    ui.painter().rect_filled(rect, 4.0, bg);
    let col = icon_color(ui, &resp, selected, 200, 240);
    paint(ui.painter(), icon_rect(ui.ctx(), rect.center(), ICON_SIDE), icon, col);
    resp.on_hover_text(tooltip)
}

/// アイコンの大きさ（ボタンの枠 30x28 の中の正方形）
const ICON_SIDE: f32 = 16.0;

/// アイコンの色: 押せない・押した・マウスを重ねた・通常（`normal` / `hover` はテーマの灰色の濃さ）
fn icon_color(ui: &egui::Ui, resp: &egui::Response, selected: bool, normal: u8, hover: u8) -> Color32 {
    let pal = Pal::of(ui);
    if !ui.is_enabled() {
        pal.text_disabled()
    } else if selected {
        pal.pick(Color32::WHITE, ui.visuals().selection.stroke.color)
    } else if resp.hovered() {
        pal.gray(hover)
    } else {
        pal.gray(normal)
    }
}

/// アイコンと文字のボタン（初心者にも分かるよう、主な操作は文字も付ける）
pub fn button_text(ui: &mut egui::Ui, icon: Icon, text: &str, selected: bool, tooltip: &str) -> egui::Response {
    let galley = ui.painter().layout_no_wrap(text.to_string(), egui::FontId::proportional(13.0), Color32::WHITE);
    let size = vec2(30.0 + galley.size().x + 8.0, 28.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let visuals = ui.style().interact_selectable(&resp, selected);
    let pal = Pal::of(ui);
    let bg = if selected { ui.visuals().selection.bg_fill } else if resp.hovered() { visuals.bg_fill } else { pal.gray(40) };
    ui.painter().rect_filled(rect, 4.0, bg);
    let col = icon_color(ui, &resp, selected, 215, 255);
    paint(ui.painter(), icon_rect(ui.ctx(), Rect::from_min_size(rect.min, vec2(30.0, 28.0)).center(), ICON_SIDE), icon, col);
    ui.painter().text(pos2(rect.left() + 30.0, rect.center().y), egui::Align2::LEFT_CENTER, text, egui::FontId::proportional(13.0), col);
    resp.on_hover_text(tooltip)
}
