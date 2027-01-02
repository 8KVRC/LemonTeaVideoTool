use super::*;
use std::collections::HashMap;
use lemonteavideo_core::html::{HtmlImage, ImageFormat};
use lemonteavideo_core::animation::{Animation, Cel, Items, Mat, Node, Shape, geom};
use lemonteavideo_core::command::{Command as Edit, Editor};
use lemonteavideo_core::{MediaInfo, SequenceSettings};

const LEMON: &str = include_str!("../../../lemonteavideo-core/tests/fixtures/animation/lemon.json");

fn project(list: Vec<Animation>) -> Project {
    Project { animations: list, ..Project::new("t", SequenceSettings::default()) }
}

fn animation(v: Value) -> Animation {
    let mut v = v;
    for (k, d) in [("id", json!("an1")), ("name", json!("絵")), ("width", json!(400)), ("height", json!(300)), ("frame_rate", json!("24")), ("root", json!("s"))] {
        if v.get(k).is_none() {
            v[k] = d;
        }
    }
    serde_json::from_value(v).unwrap()
}

fn dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("ltv-html-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

fn spec(dir: &Path) -> HtmlSpec {
    let ffmpeg = std::env::var_os("LEMONTEAVIDEO_FFMPEG").map(PathBuf::from).unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deps/ffmpeg/bin").join(lemonteavideo_media::ffmpeg_exe::EXE));
    HtmlSpec { lang: "ja".into(), ..HtmlSpec::new(HtmlTarget::Animation("an1".into()), dir.into(), ffmpeg, Default::default()) }
}

/// 並びを 1 行ずつの文字に: 描くものは種類・不透明度・変形、まとまりは始まりと終わり
fn lines(nodes: &[Node], out: &mut Vec<(String, Mat)>) {
    for n in nodes {
        match n {
            Node::Draw(d) => {
                let kind = match &d.item.shape {
                    Shape::Stroke { .. } => "stroke",
                    Shape::Path { .. } => "path",
                    Shape::Text(_) => "text",
                    _ => "",
                };
                out.push((format!("{kind} {:.4}{}", d.opacity, if d.item.erase { " erase" } else { "" }), d.m));
            }
            Node::Group(g) => {
                let blend = if g.blend.is_normal() { String::new() } else { g.blend.key() };
                out.push((format!("group {:.4} {blend}{}{}", g.opacity, if g.erase { " erase" } else { "" }, match &g.mask { Some(_) if g.mask_invert => " outside", Some(_) => " mask", None => "" }), geom::IDENTITY));
                lines(&g.nodes, out);
                if let Some(m) = &g.mask {
                    out.push(("by".into(), geom::IDENTITY));
                    lines(m, out);
                }
                out.push(("end".into(), geom::IDENTITY));
            }
        }
    }
}

const FLAT: &str = r#"
const fs = require('fs'), P = require(process.argv[2]), D = new Function(fs.readFileSync(process.argv[3], 'utf8') + ';return DATA;')();
const f = v => v.toFixed(4), one = [1, 0, 0, 1, 0, 0];
const flat = (n, out) => { for (const x of n) {
  if (!x.nodes) { out.push([`${x.it.s.t} ${f(x.o)}${x.it.erase ? ' erase' : ''}`, x.m]); continue; }
  out.push([`group ${f(x.o)} ${x.blend || ''}${x.erase ? ' erase' : ''}${x.mask ? x.invert ? ' outside' : ' mask' : ''}`, one]);
  flat(x.nodes, out);
  if (x.mask) { out.push(['by', one]); flat(x.mask, out); }
  out.push(['end', one]);
} return out; };
console.log(JSON.stringify(JSON.parse(process.argv[4]).map(t => flat(P.scene(D, t), []))));
"#;

/// ページのプログラムが、本体と同じ並び・同じ動きを求める（Node.js のある PC だけで確かめる）
#[test]
fn the_page_computes_the_same_pictures() {
    if std::process::Command::new("node").arg("--version").output().is_err() {
        eprintln!("Node.js がないので飛ばす");
        return;
    }
    let mut hard = animation(json!({ "symbols": [
        { "id": "s", "length": 40, "layers": [
            { "id": "hid", "hidden": true, "cels": [{ "at": 0, "tween": { "spin": 1 }, "items": [{ "id": "arm", "type": "path", "d": "M 0 0 L 9 9", "x": 50, "y": 20, "origin": [5, 5] }] }, { "at": 40, "items": [{ "id": "arm", "type": "path", "d": "M 0 0 L 9 9", "x": 90, "scale_x": 2 }] }] },
            { "id": "a", "opacity": 0.5, "blend": "multiply", "cels": [{ "at": 0, "tween": { "ease": [0.3, -0.4, 0.6, 1.5] }, "items": [
                { "id": "m", "type": "symbol", "symbol": "p", "play": "once", "speed": 0.5, "parent": "arm", "opacity": 0.4, "rotation": 30 },
                { "id": "q", "type": "stroke", "points": [0, 0, 1, 9, 9, 1], "size": 4, "color": "#112233" },
                { "type": "stroke", "points": [3, 3, 1], "size": 4, "color": "#000000", "erase": true }] },
              { "at": 17, "tween": { "ease": "out" }, "items": [{ "id": "m", "type": "symbol", "symbol": "p", "play": "once", "speed": 0.5, "parent": "arm", "rotation": 200, "x": 10 }, { "id": "q", "type": "stroke", "points": [5, 5, 1, 9, 19, 0.5], "size": 8, "color": "#445566", "opacity": 0 }] },
              { "at": 33, "items": [] }] },
            { "id": "shape", "cels": [{ "at": 5, "items": [{ "type": "path", "d": "M 0 0 H 9 V 9 Z", "fill": "#000000" }] }] },
            { "id": "b", "mask": "shape", "mask_invert": true, "cels": [{ "at": 0, "items": [{ "type": "symbol", "symbol": "p", "speed": -1.5, "frame": 2, "scale_y": -1 }, { "type": "symbol", "symbol": "p", "play": "still", "frame": 3.5, "erase": true }] }] }
        ] },
        { "id": "p", "length": 7, "layers": [{ "id": "l", "cels": [{ "at": 0, "tween": {}, "items": [{ "id": "o", "type": "path", "d": "M 0 0 L 5 5", "line": { "color": "#000000", "width": 1 } }] }, { "at": 6, "items": [{ "id": "o", "type": "path", "d": "M 0 0 L 5 5", "x": 60, "line": { "color": "#000000", "width": 1 } }] }] }] }
    ] }));
    hard.check().unwrap();
    hard.symbols[0].layers[1].cels[0].items = {
        let mut v = hard.symbols[0].layers[1].cels[0].items.to_vec();
        v.push(serde_json::from_value(json!({ "type": "text", "text": "あ", "style": { "size": 30.0, "color": "#112233", "outline_color": "#ffffff", "outline_width": 0.0 } })).unwrap());
        Items::new(v)
    };
    // 切り抜き: 隠した相手・白紙の形・白紙の相手でも、本体と同じ所だけが見える。文字の消しゴムも
    let square = |x: f64| json!({ "type": "path", "d": "M 0 0 H 9 V 9 H 0 Z", "fill": "#ff0000", "x": x });
    let masks = animation(json!({ "symbols": [{ "id": "s", "length": 30, "layers": [
        { "id": "m1", "cels": [{ "at": 0, "items": [square(1.0)] }] }, { "id": "a", "mask": "m1", "hidden": true, "cels": [{ "at": 0, "items": [square(2.0)] }] },
        { "id": "m2", "cels": [{ "at": 0, "items": [] }] }, { "id": "b", "mask": "m2", "cels": [{ "at": 0, "items": [square(3.0)] }] },
        { "id": "m3", "cels": [{ "at": 0, "items": [square(4.0)] }] }, { "id": "c", "mask": "m3", "cels": [{ "at": 0, "items": [] }] },
        { "id": "d", "cels": [{ "at": 0, "items": [square(5.0), { "type": "text", "text": "あ", "erase": true, "style": { "size": 30.0, "color": "#112233", "outline_color": "#ffffff", "outline_width": 0.0 } }] }] }
    ] }] }));
    masks.check().unwrap();
    let d = dir("same");
    for (i, a) in [animation(serde_json::from_str(LEMON).unwrap()), hard, masks].into_iter().enumerate() {
        let id = a.id.clone();
        let p = project(vec![a]);
        let out = d.join(i.to_string());
        export_html(&p, &HtmlSpec { target: HtmlTarget::Animation(id), ..spec(&out) }, &mut |_, _| {}).unwrap();
        let a = &p.animations[0];
        // 途中のフレーム・くり返しのあとも
        let times: Vec<f64> = (0..60).map(|k| k as f64 * 0.37 + if k > 40 { 1000.0 } else { 0.0 }).collect();
        let script = out.join("flat.js");
        std::fs::write(&script, FLAT).unwrap();
        let sec: Vec<f64> = times.iter().map(|f| f / a.frame_rate.as_f64()).collect();
        let r = std::process::Command::new("node").args([&script, &out.join("player.js"), &out.join("data.js")]).arg(serde_json::to_string(&sec).unwrap()).output().unwrap();
        assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
        let got: Vec<Vec<(String, [f64; 6])>> = serde_json::from_slice(&r.stdout).unwrap();
        let mut count = 0;
        for (f, got) in times.iter().zip(got) {
            let mut want = Vec::new();
            lines(&a.nodes(&a.root, *f), &mut want);
            assert_eq!(got.iter().map(|g| g.0.as_str()).collect::<Vec<_>>(), want.iter().map(|g| g.0.as_str()).collect::<Vec<_>>(), "{i} フレーム {f}");
            for (g, w) in got.iter().zip(&want) {
                assert!((0..6).all(|k| (g.1[k] - w.1[k]).abs() < 1e-5 * (1.0 + w.1[k].abs())), "{i} フレーム {f} {}: {:?} {:?}", g.0, g.1, w.1);
            }
            count += want.len();
        }
        assert!(count > 100, "{i}: {count}");
    }
    let _ = std::fs::remove_dir_all(&d);
}

/// 置き換えの途中で失敗したら、前のページに戻す
#[test]
fn a_failed_swap_puts_the_old_page_back() {
    let d = dir("swap");
    let tmp = d.join(WRITING);
    std::fs::create_dir_all(tmp.join("img")).unwrap();
    std::fs::create_dir_all(d.join("img")).unwrap();
    for (f, t) in [("index.html", "前"), ("img/1.avif", "前の絵")] {
        std::fs::write(d.join(f), t).unwrap();
    }
    std::fs::write(tmp.join("img/1.avif"), "新しい絵").unwrap();
    // index.html は、できていない（つかまれていて動かせないのと同じ）
    let files = ["img/1.avif", "index.html"].map(String::from);
    let e = swap(&d, &tmp, &files, &[]).unwrap_err();
    assert!(format!("{e:#}").contains("書けません"), "{e:#}");
    assert_eq!(["index.html", "img/1.avif"].map(|f| std::fs::read_to_string(d.join(f)).unwrap()), ["前", "前の絵"]);
    assert!(!has_files(&tmp.join(ASIDE)));
    std::fs::write(tmp.join("index.html"), "新").unwrap();
    std::fs::write(tmp.join("img/1.avif"), "新しい絵").unwrap();
    swap(&d, &tmp, &files, &[]).unwrap();
    assert_eq!(std::fs::read_to_string(d.join("index.html")).unwrap(), "新");
    let _ = std::fs::remove_dir_all(&d);
}

/// ページにできるのは、ふつうのアニメーションだけ
#[test]
fn only_plain_animations_become_pages() {
    let d = dir("kinds");
    for kind in ["transition", "text_in", "text_out"] {
        let a = animation(json!({ "kind": kind, "symbols": [{ "id": "s", "length": 1, "layers": [{ "id": "l", "cels": [{ "at": 0, "items": [] }] }] }] }));
        let p = project(vec![a]);
        assert!(survey(&p, &HtmlTarget::Animation("an1".into())).is_err() && export_html(&p, &spec(&d), &mut |_, _| {}).unwrap_err().to_string().contains("ページにできません"), "{kind}");
    }
    assert!(!d.exists());
}

/// 文字の輪郭を塗ったものが、いつもの文字の絵と同じ
#[test]
fn letters_become_the_same_shapes() {
    let mut text = crate::text::TextRenderer::default();
    let style = |v: Value| -> lemonteavideo_core::TextStyle { serde_json::from_value(v).unwrap() };
    let cases = [
        ("レモン Tea\ngy", style(json!({ "size": 90.0, "color": "#ff8000", "outline_width": 0.0, "align": "left", "line_height": 1.4 }))),
        ("下線 go", style(json!({ "size": 70.0, "color": "#2040ff", "outline_width": 0.0, "underline": { "width": 6.0, "gap": 8.0 }, "parts": [{ "id": 1, "color": "#ff0040", "ranges": [[0, 2]] }] }))),
        ("虹の字", style(json!({ "size": 100.0, "color": "#ffffff", "outline_width": 0.0, "parts": [{ "id": 1, "color": "#ff0000", "ranges": [[0, 3]], "gradient": { "color": "#0000ff", "angle": 30.0 } }] }))),
        ("縦書き。(ab)\nゃー", style(json!({ "size": 60.0, "color": "#108040", "outline_width": 0.0, "vertical": true }))),
    ];
    // 既定のフォントと、ほかの OS で既定になる同梱のフォント (輪郭の書き方が違う)
    let fonts = |mut s: lemonteavideo_core::TextStyle| ["", lemonteavideo_core::dirs::BUNDLED_FONT].map(|f| { s.font = f.into(); s.clone() });
    for (t, st) in cases.into_iter().flat_map(|(t, s)| fonts(s).map(|s| (t, s))) {
        let img = text.render(t, &st).unwrap();
        let o = text.outlines(t, &st).unwrap();
        let items: Vec<Value> = o.fills.iter().map(|(d, f)| json!({ "type": "path", "d": d, "fill": f })).collect();
        let a = animation(json!({ "symbols": [{ "id": "s", "length": 1, "layers": [{ "id": "l", "cels": [{ "at": 0, "items": items }] }] }] }));
        let p = project(vec![a.clone()]);
        let own = crate::vector::Painter::new(Box::new(|_| None)).draw(&p, &a.scene(0.0), &[1.0, 0.0, 0.0, 1.0, img.w as f64 / 2.0, img.h as f64 / 2.0], img.w, img.h, false, None).unwrap();
        // 縁の画素の濃さの違いは少し、全体の濃さはほぼ同じ
        let (mut ink, mut off, mut far) = (0u64, 0u64, 0);
        for (a, b) in img.data.chunks_exact(4).zip(own.data.chunks_exact(4)) {
            ink += a[3] as u64;
            off += a[3].abs_diff(b[3]) as u64;
            if a[3] > 250 && b[3] > 250 && (0..3).any(|k| a[k].abs_diff(b[k]) > 3) {
                far += 1;
            }
        }
        // 細い字は、縁の割合が大きい
        assert!(ink > 100_000 && off < ink / if st.font.is_empty() && cfg!(windows) { 40 } else { 30 } && far == 0, "{t} {:?}: 濃さ {ink} 違い {off} 色の違う画素 {far}", st.font);
    }
}

#[test]
fn a_folder_is_written_and_only_our_own_is_overwritten() {
    let d = dir("folder");
    let out = d.join("page");
    let words = json!({ "type": "text", "text": "</script><b>", "style": { "size": 30.0, "color": "#112233", "outline_color": "#ffffff", "outline_width": 2.0, "shadow": { "blur": 6.0, "opacity": 50.0, "distance": 4.0, "angle": 90.0, "color": "#000000" } } });
    let mut a = animation(json!({ "symbols": [{ "id": "s", "name": "ステージ", "length": 48, "layers": [
        { "id": "secret", "name": "見せない下描き", "hidden": true, "cels": [{ "at": 0, "items": [{ "type": "stroke", "points": [1, 2, 1], "size": 77, "color": "#abcdef" }] }] },
        { "id": "l", "name": "線", "cels": [{ "at": 0, "items": [words] }] }] }, { "id": "unused", "length": 1, "layers": [] }] }));
    a.name = "<見本> & 絵".into();
    let p = project(vec![a]);
    let r = export_html(&p, &spec(&out), &mut |_, _| {}).unwrap();
    assert_eq!((r.files, r.fonts.len(), r.notes.len()), (3, 1, 0), "{r:?}");
    let read = |f: &str| std::fs::read_to_string(out.join(f)).unwrap();
    let (html, data) = (read("index.html"), read("data.js"));
    assert!(html.contains("<title>&lt;見本&gt; &amp; 絵</title>") && html.contains("lang=\"ja\"") && html.contains("#111111"));
    // 隠したレイヤー・使っていない部品・名前は入れない。文字は形だけ
    assert!(!data.contains("abcdef") && !data.contains("unused") && !data.contains("下描き") && !data.contains("script") && data.contains("\"glyphs\""), "{data}");
    assert!(data.contains("\"shade\"") && data.contains("#00000080"));
    // もう一度書き出せる。ほかのものがあるフォルダは断る
    let once = HtmlSpec { settings: HtmlSettings { repeat: Some(false), limit_fps: true, paper: None, around: None, ..Default::default() }, ..spec(&out) };
    export_html(&p, &once, &mut |_, _| {}).unwrap();
    let (html, data) = (read("index.html"), read("data.js"));
    assert!(data.contains("\"end\":2.0") && data.contains("\"limit\":true") && data.contains("\"once\":true") && !data.contains("\"paper\"") && html.contains("background: transparent"));
    let other = d.join("other");
    std::fs::create_dir_all(&other).unwrap();
    std::fs::write(other.join("大事.txt"), "x").unwrap();
    assert!(export_html(&p, &spec(&other), &mut |_, _| {}).unwrap_err().to_string().contains("ほかのファイルがあります"));
    // 前の書き出しで作った画像だけを片付ける
    std::fs::create_dir_all(out.join("img")).unwrap();
    for f in ["img/1.avif", "img/mine.png"] {
        std::fs::write(out.join(f), "x").unwrap();
    }
    std::fs::write(out.join("data.js"), "// files: [\"img/1.avif\",\"../other/大事.txt\",\"img/../../other/大事.txt\"]\n").unwrap();
    export_html(&p, &spec(&out), &mut |_, _| {}).unwrap();
    assert!(!out.join("img/1.avif").exists() && out.join("img/mine.png").exists() && other.join("大事.txt").exists());
    let _ = std::fs::remove_dir_all(&d);
}

/// 画像: 形式ごとに作って読み直すと同じ絵。SVG は線と塗りのまま
#[test]
fn pictures_are_made_light_and_svgs_stay_sharp() {
    let d = dir("image");
    std::fs::create_dir_all(&d).unwrap();
    // 左が半透明の赤、右が緑の市松
    let (w, h) = (320u32, 200u32);
    let px = |x: u32, y: u32| if x < 160 { [230u8, 40, 30, 128] } else if (x / 20 + y / 20) % 2 == 0 { [20, 180, 60, 255] } else { [250, 250, 240, 255] };
    let png = |path: &Path| {
        let data: Vec<u8> = (0..h).flat_map(|y| (0..w).flat_map(move |x| px(x, y))).collect();
        let mut enc = png::Encoder::new(std::fs::File::create(path).unwrap(), w, h);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.write_header().unwrap().write_image_data(&data).unwrap();
    };
    png(&d.join("a.png"));
    std::fs::write(d.join("b.svg"), r##"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="50"><rect x="10" y="10" width="200" height="30" fill="#3366cc"/></svg>"##).unwrap();
    std::fs::write(d.join("c.svg"), r##"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="50"><filter id="f"><feGaussianBlur stdDeviation="3"/></filter><rect x="10" y="10" width="50" height="30" fill="#3366cc" filter="url(#f)"/></svg>"##).unwrap();
    let info = |w: u32, h: u32| -> MediaInfo { serde_json::from_value(json!({ "duration": "5", "video": { "stream_index": 0, "codec": "png", "width": w, "height": h, "frame_rate": "25", "pix_fmt": "rgba", "still": true }, "audio": [] })).unwrap() };
    let mut ed = Editor::new(project(vec![]));
    let ids: Vec<String> = [("a.png", w, h), ("b.svg", 100, 50), ("c.svg", 100, 50)].into_iter().map(|(n, w, h)| ed.apply(Edit::AddMedia { path: d.join(n).to_string_lossy().into_owned(), info: Some(info(w, h)), proxy: None, fingerprint: None }).unwrap().created[0].clone()).collect();
    let mut p = ed.project.clone();
    let item = |id: &str, x: f64| json!({ "type": "image", "media_id": id, "x": x, "y": 100, "width": 160 });
    p.animations.push(animation(json!({ "symbols": [{ "id": "s", "length": 1, "layers": [{ "id": "l", "cels": [{ "at": 0, "items": [item(&ids[0], 100.0), item(&ids[1], 200.0), item(&ids[2], 300.0), item(&ids[0], 50.0)] }] }] }] })));
    let s = survey(&p, &HtmlTarget::Animation("an1".into())).unwrap();
    assert_eq!((s.images.clone(), s.notes.len()), (vec![ids[0].clone(), ids[2].clone()], 1), "{s:?}");
    let out = d.join("page");
    export_html(&p, &spec(&out), &mut |_, _| {}).unwrap();
    let text = std::fs::read_to_string(out.join("data.js")).unwrap();
    assert!(text.starts_with("// files: [\"img/1.avif\",\"img/2.avif\"]") && text.contains("#3366cc") && text.contains("\"cut\":[100.0,50.0]"), "{text}");
    for f in ["img/1.avif", "img/2.avif"] {
        assert!(std::fs::metadata(out.join(f)).unwrap().len() < 20_000);
    }
    // 読み直して比べる
    for (format, most) in [(ImageFormat::Avif, 24), (ImageFormat::WebpLossless, 0), (ImageFormat::Jxl, 40), (ImageFormat::JxlLossless, 0)] {
        let plan = image_plan(&d.join("a.png"), (w, h), HtmlImage { format, cap: None }, 2560);
        let f = d.join(format!("back.{}", plan.ext));
        super::images::write(&spec(&d).ffmpeg, &d.join("a.png"), &plan, &f).unwrap();
        let back = lemonteavideo_media::still::decode(&f, 0, 0).unwrap();
        assert_eq!((back.width, back.height), (w, h));
        let mut worst = 0;
        for y in (5..h).step_by(20) {
            for x in (5..w).step_by(10) {
                let g = &back.data[((y * w + x) * 4) as usize..][..4];
                // AVIF の透明は、別の絵として入る（下で見る）
                for (g, w) in g.iter().zip(px(x, y)).take(if format == ImageFormat::Avif { 3 } else { 4 }) {
                    worst = worst.max((g * 255.0 - w as f32).abs().round() as i32);
                }
            }
        }
        if format == ImageFormat::Avif {
            let r = std::process::Command::new(spec(&d).ffmpeg).args(["-hide_banner", "-loglevel", "error", "-i"]).arg(&f).args(["-map", "0:1", "-pix_fmt", "gray", "-f", "rawvideo", "-"]).output().unwrap();
            let at = |x: u32, y: u32| r.stdout[(y * w + x) as usize] as i32;
            assert!((at(50, 50) - 128).abs() < 3 && (at(250, 50) - 255).abs() < 3, "{} {}", at(50, 50), at(250, 50));
        }
        assert!(worst <= most, "{format:?}: 一番大きな違い {worst}");
    }
    let _ = std::fs::remove_dir_all(&d);
}

/// 向きを変えた写真は作り直し、ファイルに書いてある向きのままなら写す。SVG は、置く先に合わせて大きく描く
#[test]
fn turned_pictures_are_not_copied() {
    use lemonteavideo_core::{Media, SourceFx, source::Turn};
    let media = |path: &str, file: Turn, fx: Turn| -> Media {
        let mut m: Media = serde_json::from_value(json!({ "id": "m1", "path": path, "info": { "duration": "5", "video": { "stream_index": 0, "codec": "mjpeg", "width": 400, "height": 200, "frame_rate": "25", "pix_fmt": "yuvj420p", "still": true }, "audio": [] } })).unwrap();
        m.info.as_mut().unwrap().video.as_mut().unwrap().turn = file;
        m.fx = (!fx.is_none()).then(|| SourceFx { turn: fx, ..Default::default() });
        m
    };
    let right = Turn { degrees: 90, mirror: false };
    let keep = |file, fx| plan_media(&media("C:/a.jpg", file, fx), Default::default(), 0, 1920);
    assert!(keep(Turn::NONE, Turn::NONE).keep && keep(right, right).keep);
    assert!(!keep(Turn::NONE, right).keep && !keep(right, Turn::NONE).keep);
    assert_eq!((keep(Turn::NONE, right).size, keep(Turn::NONE, right).ext.as_str()), ((200, 400), "avif"));
    let svg = |cap| plan_media(&media("C:/a.svg", Turn::NONE, Turn::NONE), Default::default(), cap, 1920).size;
    assert_eq!((svg(0), svg(1920), svg(1280)), ((1920, 960), (1920, 960), (1280, 640)));
}

/// 線・塗り・文字の入った見本を書き出して残す（ブラウザーで見て確かめるとき。普段は流さない）
#[test]
#[ignore]
fn write_a_sample() {
    let out = PathBuf::from(std::env::var("LTV_HTML_OUT").unwrap());
    let mut a = animation(serde_json::from_str(LEMON).unwrap());
    let words = json!({ "type": "text", "text": "レモンティー", "x": 960, "y": 160, "style": { "size": 120.0, "color": "#ffffff", "outline_color": "#4a3416", "outline_width": 10.0, "shadow": { "blur": 20.0, "opacity": 60.0, "distance": 12.0, "angle": 60.0, "color": "#000000" } } });
    let root = a.root.clone();
    let s = a.symbols.iter_mut().find(|s| s.id == root).unwrap();
    s.layers.push(lemonteavideo_core::animation::AnimLayer { cels: vec![Cel::new(0, vec![serde_json::from_value(words).unwrap()])], ..lemonteavideo_core::animation::AnimLayer::new("words", "") });
    let id = a.id.clone();
    let p = project(vec![a.clone()]);
    println!("{:?}", export_html(&p, &HtmlSpec { target: HtmlTarget::Animation(id), ..spec(&out) }, &mut |_, _| {}).unwrap());
    // 同じフレームの、本体の絵
    for f in [0.0, 13.5, 40.25] {
        let img = crate::vector::Painter::new(Box::new(|_| None)).draw(&p, &a.scene(f), &geom::IDENTITY, a.width, a.height, true, Some([255; 4])).unwrap();
        let mut enc = png::Encoder::new(std::fs::File::create(out.join(format!("frame_{f}.png"))).unwrap(), img.w, img.h);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.write_header().unwrap().write_image_data(&img.data).unwrap();
    }
}

// ---- タイムライン ----

struct Table {
    ed: Editor,
    s: String,
    dir: PathBuf,
}

impl Table {
    /// 640x360・30 fps のタイムラインと、映像のトラック 3 本・音声のトラック 2 本。素材は、映像と AAC の音・16 ビット・32 ビット float の音
    fn new(name: &str) -> Table {
        let dir = dir(name);
        std::fs::create_dir_all(&dir).unwrap();
        let ff = |args: &str, out: &str| {
            let r = std::process::Command::new(spec(&dir).ffmpeg).args(["-hide_banner", "-loglevel", "error", "-y"]).args(args.split(' ')).arg(dir.join(out)).output().unwrap();
            assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
        };
        ff("-f lavfi -i testsrc2=s=1280x720:r=30:d=3 -f lavfi -i sine=f=440:r=48000:d=3 -c:v mpeg4 -q:v 3 -c:a aac -b:a 128k", "v.mp4");
        ff("-f lavfi -i sine=f=660:r=48000:d=3 -c:a pcm_s16le", "a16.wav");
        ff("-f lavfi -i sine=f=880:r=48000:d=3 -c:a pcm_f32le", "a32.wav");
        let mut ed = Editor::new(Project::new("t", SequenceSettings { width: 640, height: 360, frame_rate: lemonteavideo_core::Rational::integer(30), ..Default::default() }));
        for f in ["v.mp4", "a16.wav", "a32.wav"] {
            let info = lemonteavideo_media::probe::probe(&dir.join(f)).unwrap();
            ed.apply(Edit::AddMedia { path: dir.join(f).to_string_lossy().into_owned(), info: Some(info), proxy: None, fingerprint: None }).unwrap();
        }
        let s = ed.apply(Edit::CreateTimeline { name: "見本".into(), settings: None }).unwrap().created[0].clone();
        for (kind, n) in [(lemonteavideo_core::TrackKind::Video, 3), (lemonteavideo_core::TrackKind::Audio, 2)] {
            for i in 0..n {
                ed.apply(Edit::AddTrack { timeline_id: s.clone(), kind, name: format!("{i}") }).unwrap();
            }
        }
        Table { ed, s, dir }
    }

    fn seq(&self) -> &lemonteavideo_core::Sequence {
        self.ed.project.sequence(&self.s).unwrap()
    }

    /// トラック `t` に、`at`〜`at + len` 秒のクリップを置く
    fn put(&mut self, t: usize, source: Value, at: f64, len: f64) -> String {
        let r = |v: f64| lemonteavideo_core::Rational::from_seconds_f64(v, 1000);
        let track = self.seq().tracks[t].id.clone();
        self.ed.apply(Edit::AddClip { timeline_id: self.s.clone(), track_id: track, source: serde_json::from_value(source).unwrap(), start: r(at), source_in: r(0.0), duration: r(len), link: None }).unwrap().created[0].clone()
    }

    fn clip(&mut self, id: &str) -> &mut lemonteavideo_core::Clip {
        let s = self.ed.project.sequences.iter_mut().find(|s| s.id == self.s).unwrap();
        s.tracks.iter_mut().flat_map(|t| &mut t.clips).find(|c| c.id == id).unwrap()
    }

    fn vectors(&self) -> Vec<String> {
        let c = timeline::cast(&self.ed.project, self.seq());
        let mut v: Vec<String> = c.vectors.into_keys().collect();
        v.sort();
        v
    }
}

fn words(t: &str) -> Value {
    json!({ "type": "text", "text": t, "style": { "size": 40.0, "color": "#ffee00", "outline_color": "#000000", "outline_width": 0.0 } })
}

fn media(p: &Project, i: usize) -> Value {
    json!({ "type": "media", "media_id": p.media[i].id })
}

fn fade(secs: i64) -> Option<lemonteavideo_core::Transition> {
    Some(lemonteavideo_core::Transition { kind: lemonteavideo_core::TransitionKind::CrossDissolve, duration: lemonteavideo_core::Rational::integer(secs) })
}

#[test]
fn words_stay_words_unless_a_video_covers_them() {
    let mut t = Table::new("cast");
    let video = media(&t.ed.project, 0);
    t.put(0, video.clone(), 0.0, 3.0);
    let (a, b) = (t.put(1, words("上"), 0.0, 1.0), t.put(1, words("次"), 1.0, 1.0));
    assert_eq!(t.vectors(), { let mut v = vec![a.clone(), b.clone()]; v.sort(); v });
    // 上に動画が重なる時間だけ重なるものは、動画に
    let over = t.put(2, video, 1.5, 1.0);
    assert_eq!(t.vectors(), [a.clone()]);
    // 切り替わる 2 つは、そろえる
    t.clip(&b).transition_in = fade(1);
    assert!(t.vectors().is_empty());
    let c = timeline::cast(&t.ed.project, t.seq());
    assert_eq!((c.baked, c.why.len()), (true, 2), "{:?}", c.why);
    // 上の動画を無効にすれば、どちらもそのまま
    t.clip(&over).disabled = true;
    assert_eq!(t.vectors().len(), 2);
    // エフェクトの付いた文字・飾りのトランジションは、動画に
    t.clip(&a).effects = vec![lemonteavideo_core::VideoEffect::new(lemonteavideo_core::EffectKind::Glow, 1)];
    assert!(t.vectors().is_empty());
    t.clip(&a).effects.clear();
    t.clip(&a).transition_in = Some(lemonteavideo_core::Transition { kind: lemonteavideo_core::TransitionKind::Cat, ..fade(1).unwrap() });
    assert!(t.vectors().is_empty());
    let _ = std::fs::remove_dir_all(&t.dir);
}

/// 短い間だけの書式の変化も見落とさない。切って並べたアニメーションの中身は、1 つだけ入れる
#[test]
fn short_changes_and_cut_animations() {
    use lemonteavideo_core::keyframe::{Keyframe, Param};
    let mut t = Table::new("keys");
    let a = t.put(1, words("長い"), 0.0, 60.0);
    let key = |s: i64, v: f64| Keyframe::new(lemonteavideo_core::Rational::integer(s), v);
    assert_eq!(t.vectors(), [a.clone()]);
    t.clip(&a).keyframes.insert(Param::TextSize, vec![key(10, 40.0), key(11, 80.0), key(12, 40.0)]);
    assert!(t.vectors().is_empty());
    t.clip(&a).keyframes.insert(Param::TextSize, vec![key(10, 40.0), key(12, 40.0)]);
    assert_eq!(t.vectors().len(), 1, "変わらないなら、そのまま");
    let id = t.ed.apply(Edit::CreateAnimation { timeline_id: None, name: "a".into(), kind: None, width: Some(640), height: Some(360), frame_rate: None, length: Some(48), root: None, symbols: vec![] }).unwrap().created[0].clone();
    for i in 0..4 {
        t.put(2, json!({ "type": "animation", "animation_id": id }), i as f64, 1.0);
    }
    let cast = timeline::cast(&t.ed.project, t.seq());
    let mut b = data::Builder::new(&t.ed.project);
    let v = timeline::clips(&t.ed.project, t.seq(), &cast, &mut b).unwrap();
    assert_eq!((v.iter().filter(|c| c["symbol"].is_string()).count(), b.symbols.len()), (4, 1));
    let _ = std::fs::remove_dir_all(&t.dir);
}

/// 「ソースに合わせる」でも、小さく置いた素材のために、画面全体をとても大きくしない
#[test]
fn small_pictures_do_not_make_huge_videos() {
    let mut t = Table::new("huge");
    let source = media(&t.ed.project, 0);
    let v = t.put(0, source, 0.0, 3.0);
    let mut size = |scale: f64, cap: Option<u32>| {
        t.clip(&v).transform = Some(serde_json::from_value(json!({ "x": 0.0, "y": 0.0, "scale": scale, "rotation_deg": 0.0, "opacity": 1.0 })).unwrap());
        timeline::shots(&t.ed.project, t.seq(), &HtmlSettings { video_cap: cap, ..Default::default() }, false).unwrap()[0].size
    };
    // 1280x720 の素材を、640x360 の画面に
    assert_eq!((size(1.0, Some(0)), size(0.05, Some(0)), size(0.0, Some(0))), ((640, 360), (1280, 720), (1280, 720)));
    assert_eq!((size(0.05, Some(1920)), size(0.05, None)), ((1920, 1080), (640, 360)));
    let _ = std::fs::remove_dir_all(&t.dir);
}

#[test]
fn settings_are_merged_and_mistakes_are_told() {
    let mut p = project(vec![]);
    let info: MediaInfo = serde_json::from_value(json!({ "duration": "5", "audio": [] })).unwrap();
    let mut ed = Editor::new(p.clone());
    let id = ed.apply(Edit::AddMedia { path: "C:/a.wav".into(), info: Some(info), proxy: None, fingerprint: None }).unwrap().created[0].clone();
    p = ed.project;
    let base = HtmlSettings { opus_kbps: 192, videos: [(id.clone(), 1920)].into(), ..Default::default() };
    let s = merge_settings(&p, &base, &json!({ "paper": null, "repeat": false, "videos": { &id: null }, "sounds": { &id: "lossless", "mix": "opus" }, "images": { &id: { "cap": 0 } } })).unwrap();
    assert_eq!((s.opus_kbps, s.paper, s.repeat, s.videos.len(), s.sounds.len(), s.images[&id].cap), (192, None, Some(false), 0, 2, Some(0)));
    for (c, say) in [(json!({ "papers": null }), "papers という項目はありません"), (json!({ "sounds": { "m99": "opus" } }), "m99 がありません"), (json!({ "image_cap": 3 }), "使えません"), (json!({ "video": "h264" }), "読めません"), (json!([]), "の形で"), (json!({ "images": 5 }), "の形で")] {
        let e = format!("{:#}", merge_settings(&p, &base, &c).unwrap_err());
        assert!(e.contains(say), "{e}");
    }
    // 項目の名前の一覧に、漏れがない
    let mut all = HtmlSettings { limit_fps: true, repeat: Some(true), empty: None, image_cap: Some(0), video_cap: Some(0), images: [(id.clone(), Default::default())].into(), videos: [(id.clone(), 0)].into(), sounds: [(id, Default::default())].into(), ..Default::default() };
    all.set_vp8();
    let mut keys: Vec<String> = serde_json::to_value(&all).unwrap().as_object().unwrap().keys().cloned().collect();
    let mut want = KEYS.map(String::from).to_vec();
    (keys.sort(), want.sort());
    assert_eq!(keys, want);
}

#[test]
fn few_points_draw_the_same_path() {
    // 折れ線・曲線・止まっている所
    let rows: Vec<(f64, Vec<f64>)> = (0..600).map(|i| { let t = i as f64 / 60.0; (t, vec![if t < 3.0 { t * 100.0 } else { 300.0 }, (t * 1.3).sin() * 50.0]) }).collect();
    let v = timeline::thin(&rows, &[0.02, 0.02]);
    assert!(v.len() > 20 && v.len() < 230, "{}", v.len());
    for (t, w) in &rows {
        let i = v.partition_point(|p| p.0 <= *t).clamp(1, v.len() - 1);
        let (a, b) = (&v[i - 1], &v[i]);
        let k = (t - a.0) / (b.0 - a.0);
        for j in 0..2 {
            assert!((a.1[j] + (b.1[j] - a.1[j]) * k - w[j]).abs() < 0.05, "{t}");
        }
    }
    assert_eq!(timeline::thin(&vec![(0.0, vec![1.0]), (1.0, vec![1.0]), (2.0, vec![1.0])], &[0.1]).len(), 1);
}

#[test]
fn sounds_are_split_by_how_they_are_kept() {
    use lemonteavideo_core::html::HtmlSound;
    let mut t = Table::new("sound");
    let list: Vec<Value> = (0..3).map(|i| media(&t.ed.project, i)).collect();
    let ids: Vec<String> = t.ed.project.media.iter().map(|m| m.id.clone()).collect();
    let v: Vec<String> = list.into_iter().enumerate().map(|(i, m)| t.put(3 + i % 2, m, (i / 2) as f64 * 3.0, 3.0)).collect();
    let stems = |t: &Table, set: &HtmlSettings| -> Vec<(SoundKind, Vec<usize>)> {
        timeline::stems(&t.ed.project, t.seq(), set).into_iter().map(|(k, on)| { let mut n: Vec<usize> = v.iter().enumerate().filter(|(_, c)| on.contains(*c)).map(|x| x.0).collect(); n.sort(); (k, n) }).collect()
    };
    use SoundKind::{Flac, Opus, WavPack};
    let mut set = HtmlSettings::default();
    assert_eq!(stems(&t, &set), [(Opus, vec![0, 1, 2])], "はじめは、どれも Opus");
    set.sound = HtmlSound::Lossless;
    assert_eq!(stems(&t, &set), [(WavPack, vec![1, 2]), (Opus, vec![0])], "非可逆の素材は Opus のまま。24 ビットまでの音は WavPack の方にまとめる");
    // 1 つずつ
    set.sounds.insert(ids[1].clone(), HtmlSound::Opus);
    set.sounds.insert(ids[0].clone(), HtmlSound::Lossless);
    assert_eq!(stems(&t, &set), [(WavPack, vec![2]), (Opus, vec![0, 1])], "加工していない非可逆の素材は、選んでもロスレスにしない");
    let mut list = timeline::sounds(&t.ed.project, t.seq());
    list.sort_by_key(|s| ids.iter().position(|i| *i == s.id));
    assert_eq!(list.iter().map(|s| (s.lossless, s.processed)).collect::<Vec<_>>(), [(None, false), (Some(Flac), false), (Some(WavPack), false)]);
    // プラグインで加工すれば、非可逆の素材もロスレスを選べる
    t.clip(&v[0]).audio_plugins = vec![serde_json::from_value(json!({ "id": "clap:x", "name": "x", "enabled": true })).unwrap()];
    assert_eq!(stems(&t, &set), [(WavPack, vec![0, 2]), (Opus, vec![1])]);
    set.sounds.remove(&ids[0]);
    assert_eq!(stems(&t, &set)[1], (Opus, vec![0, 1]), "選ばなければ Opus");
    // 32 ビットのものがなければ FLAC
    t.clip(&v[2]).disabled = true;
    set.sounds.clear();
    assert_eq!(stems(&t, &set), [(Flac, vec![1]), (Opus, vec![0])]);
    t.clip(&v[2]).disabled = false;
    // タイムライン全体に掛ける加工があれば、1 本に混ぜる
    let s = t.s.clone();
    t.ed.project.sequences.iter_mut().find(|x| x.id == s).unwrap().settings.loudness.peak_db = Some(-1.0);
    assert_eq!(stems(&t, &set), [(Opus, vec![0, 1, 2])]);
    assert_eq!(timeline::sounds(&t.ed.project, t.seq()), [Sound { id: MIX.into(), lossless: Some(WavPack), original: false, processed: true }]);
    set.sounds.insert(MIX.into(), HtmlSound::Lossless);
    assert_eq!(stems(&t, &set), [(WavPack, vec![0, 1, 2])]);
    let _ = std::fs::remove_dir_all(&t.dir);
}

#[test]
fn a_whole_timeline_becomes_a_page() {
    use lemonteavideo_core::html::HtmlSound;
    let mut t = Table::new("whole");
    let m: Vec<Value> = (0..3).map(|i| media(&t.ed.project, i)).collect();
    // 1280x720 の素材を、640x360 の画面に収める
    let v = t.put(0, m[0].clone(), 0.0, 3.0);
    t.clip(&v).transform = Some(serde_json::from_value(json!({ "x": 0.0, "y": 0.0, "scale": 0.5, "rotation_deg": 0.0, "opacity": 1.0 })).unwrap());
    let title = t.put(1, words("題</script>"), 0.5, 2.0);
    t.clip(&title).transition_in = fade(1);
    t.clip(&title).transform = Some(serde_json::from_value(json!({ "x": 30.0, "y": -60.0, "scale": 1.5, "rotation_deg": 10.0, "opacity": 1.0 })).unwrap());
    t.put(3, m[1].clone(), 0.0, 3.0);
    t.put(4, m[2].clone(), 0.0, 3.0);
    let set = HtmlSettings { sound: HtmlSound::Lossless, video: HtmlVideo::Vp9, video_cap: Some(0), ..Default::default() };
    // 決めていなければ、動画の大きさはタイムラインの解像度まで
    let q = timeline::without(&t.ed.project, &t.s, |_| false);
    assert_eq!(timeline::shots(&q, t.seq(), &HtmlSettings::default(), false).unwrap()[0].size, (640, 360));
    let sp = HtmlSpec { target: HtmlTarget::Timeline(t.s.clone()), settings: set, ..spec(&t.dir.join("page")) };
    let mut last = 0.0;
    let r = export_html(&t.ed.project, &sp, &mut |k, _| { assert!(k >= last - 1e-9, "{k} {last}"); last = k; }).unwrap();
    assert!(r.notes.is_empty(), "{:?}", r.notes);
    let read = |f: &str| std::fs::read_to_string(sp.dir.join(f)).unwrap();
    let text = read("data.js");
    let d: Value = serde_json::from_str(text.lines().nth(1).unwrap().strip_prefix("const DATA = ").unwrap().strip_suffix(';').unwrap()).unwrap();
    assert!(text.starts_with("// files: [\"audio/1-1.js\",\"video/1.webm\"]"), "{}", text.lines().next().unwrap());
    assert_eq!((&d["end"], &d["videos"][0]["to"], &d["sounds"][0]["files"], &d["solid"]), (&json!(3.0), &json!(3.0), &json!([["audio/1-1.js", 0, 144000]]), &json!(true)));
    assert!(!text.contains("題") && !text.contains("</"), "文字は形だけ");
    // 文字の置き方: 真ん中から (30, -60)、1.5 倍、10 度。はじめの 1 秒で現れる
    let c = &d["clips"][0];
    let row = |i: usize| c["track"][i].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect::<Vec<f64>>();
    let n = c["track"].as_array().unwrap().len();
    let at = |k: &str| c[k].as_f64().unwrap();
    assert!((at("from") - 0.5).abs() < 0.04 && (at("to") - 2.5).abs() < 1e-6, "{c}");
    let (sin, cos) = 10f64.to_radians().sin_cos();
    for (got, want) in row(n - 1)[1..].iter().zip([1.5 * cos, 1.5 * sin, -1.5 * sin, 1.5 * cos, 350.0, 120.0, 1.0]) {
        assert!((got - want).abs() < 1e-3, "{:?}", row(n - 1));
    }
    assert!(n < 6 && row(0)[7] < 0.1, "{c}");
    // 動画は、素材より細かくせず、音は入れない
    let v = lemonteavideo_media::probe::probe(&sp.dir.join("video/1.webm")).unwrap();
    assert_eq!((v.video.as_ref().map(|v| (v.width, v.height, v.codec.clone())), v.audio.len()), (Some((1280, 720, "vp9".into())), 0));
    let html = read("index.html");
    assert!(html.contains("wavpack.js") && read("player.js") == PLAYER && read("wavpack.js") == WAVPACK);
    // 途中で止めると、前の書き出しがそのまま残る
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let cut = HtmlSpec { cancel: Some(stop.clone()), settings: HtmlSettings::default(), ..sp.clone() };
    let e = export_html(&t.ed.project, &cut, &mut |k, _| stop.store(k > 0.1, Ordering::Relaxed)).unwrap_err();
    assert!(e.to_string().contains("中止しました"), "{e:#}");
    assert!(read("data.js") == text && sp.dir.join("audio/1-1.js").exists() && sp.dir.join("video/1.webm").exists() && !sp.dir.join(WRITING).exists());
    // 動画を開いたままで置き換えられないときも
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        let held = std::fs::OpenOptions::new().read(true).share_mode(1).open(sp.dir.join("video/1.webm")).unwrap();
        let e = export_html(&t.ed.project, &HtmlSpec { settings: HtmlSettings { video: HtmlVideo::Vp9, video_cap: Some(320), ..Default::default() }, ..sp.clone() }, &mut |_, _| {}).unwrap_err();
        drop(held);
        assert!(format!("{e:#}").contains("閉じてからもう一度"), "{e:#}");
        assert!(read("data.js") == text && sp.dir.join("audio/1-1.js").exists() && sp.dir.join("wavpack.js").exists() && !sp.dir.join("audio/1.opus").exists() && !sp.dir.join(WRITING).exists());
        assert_eq!(lemonteavideo_media::probe::probe(&sp.dir.join("video/1.webm")).unwrap().video.map(|v| v.width), Some(1280));
    }
    // 新しいフォルダなら、何も残らない
    let e = export_html(&t.ed.project, &HtmlSpec { dir: t.dir.join("none"), ..cut }, &mut |_, _| {}).unwrap_err();
    assert!(e.to_string().contains("中止しました") && !t.dir.join("none").exists(), "{e:#}");
    // 音声だけを Opus に替えて書き出し直すと、使わなくなったものはなくなる
    let sp = HtmlSpec { settings: HtmlSettings { video: HtmlVideo::Vp9, video_cap: Some(640), ..Default::default() }, ..sp };
    export_html(&t.ed.project, &sp, &mut |_, _| {}).unwrap();
    let mut left: Vec<String> = std::fs::read_dir(sp.dir.join("audio")).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    left.sort();
    assert_eq!((left, sp.dir.join("wavpack.js").exists()), (vec!["1.opus".to_string()], false));
    assert_eq!(lemonteavideo_media::probe::probe(&sp.dir.join("video/1.webm")).unwrap().video.map(|v| v.width), Some(640));
    // VP8 (色は BT.601)
    let set = merge_settings(&t.ed.project, &HtmlSettings::default(), &json!({ "video": "vp8", "video_cap": 640 })).unwrap();
    let with = |base: &HtmlSettings, v: Value| merge_settings(&t.ed.project, base, &v).unwrap();
    assert!(merge_settings(&t.ed.project, &set, &json!({ "vp8": "true" })).is_err());
    assert!(set.is_vp8() && with(&set, json!({ "repeat": true })).is_vp8() && !with(&set, json!({ "video": "av1" })).is_vp8() && !with(&set, json!({ "vp8": false })).is_vp8());
    assert!(with(&HtmlSettings::default(), json!({ "video": "av1", "vp8": true, "video_cap": 640 })) == set && with(&set, json!({ "video": "vp9" })) == HtmlSettings { video: HtmlVideo::Vp9, video_cap: Some(640), ..Default::default() });
    let sp = HtmlSpec { settings: set, ..sp };
    assert!(export_html(&t.ed.project, &sp, &mut |_, _| {}).unwrap().notes.is_empty());
    let v = lemonteavideo_media::probe::probe(&sp.dir.join("video/1.webm")).unwrap();
    assert_eq!((v.video.map(|v| (v.width, v.codec, v.color_space)), v.audio.len()), (Some((640, "vp8".into(), Some(lemonteavideo_core::ColorSpace::Bt601))), 0));
    let _ = std::fs::remove_dir_all(&t.dir);
}

/// 透過のある動画: 文字の上に重なるときは、その動画だけを透過の VP9 にして間に重ねる。何もない所に透けるときは、そこの色しだい
#[test]
fn see_through_videos_stay_see_through() {
    let mut t = Table::new("clear");
    // 左半分だけ見える（不透明 100% と 50% の帯）、赤い動画
    let f = t.dir.join("clear.mkv");
    let r = std::process::Command::new(spec(&t.dir).ffmpeg)
        .args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i", "color=0xc8285a:s=640x360:r=30:d=2,format=gbrap,geq=r='p(X,Y)':g='p(X,Y)':b='p(X,Y)':a='if(lt(X,160),255,if(lt(X,320),128,0))',scale=out_color_matrix=bt709:out_range=tv,format=yuva444p", "-c:v", "ffv1", "-colorspace", "bt709", "-color_primaries", "bt709", "-color_trc", "bt709", "-color_range", "tv"])
        .arg(&f)
        .output()
        .unwrap();
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    let info = lemonteavideo_media::probe::probe(&f).unwrap();
    t.ed.apply(Edit::AddMedia { path: f.to_string_lossy().into_owned(), info: Some(info), proxy: None, fingerprint: None }).unwrap();
    let red = media(&t.ed.project, 3);
    let id = t.ed.project.media[3].id.clone();
    assert!(t.ed.project.media[3].has_alpha());
    let film = media(&t.ed.project, 0);
    let data = |dir: &Path| -> Value { serde_json::from_str(std::fs::read_to_string(dir.join("data.js")).unwrap().lines().nth(1).unwrap().strip_prefix("const DATA = ").unwrap().strip_suffix(';').unwrap()).unwrap() };
    let look = |t: &Table| survey(&t.ed.project, &HtmlTarget::Timeline(t.s.clone())).unwrap();
    let base = |t: &Table, dir: &str, set: HtmlSettings| HtmlSpec { target: HtmlTarget::Timeline(t.s.clone()), settings: set, ..spec(&t.dir.join(dir)) };
    // 動画の一番左・4 分の 1 と半分の間・右の、透け具合
    let exe = spec(&t.dir).ffmpeg;
    // 透過の面を読めるのは、libvpx のデコーダーだけ
    let reader = |f: &Path| if lemonteavideo_media::probe::probe(f).unwrap().video.unwrap().codec == "vp8" { "libvpx" } else { "libvpx-vp9" };
    let alphas = |f: &Path| -> Vec<u8> {
        let o = std::process::Command::new(&exe).args(["-hide_banner", "-loglevel", "error", "-c:v", reader(f), "-i"]).arg(f).args(["-vf", "alphaextract,format=gray", "-frames:v", "1", "-f", "rawvideo", "-"]).output().unwrap();
        let w = lemonteavideo_media::probe::probe(f).unwrap().video.unwrap().width as usize;
        [w / 8, w * 3 / 8, w * 3 / 4].map(|x| o.stdout[w * 20 + x]).to_vec()
    };
    let near = |v: Vec<u8>| v.iter().zip([255i32, 128, 0]).all(|(a, b)| (*a as i32 - b).abs() < 6);
    // 色は BT.601 で書いて、印も合わせる（Firefox は、透過のある VP9 をいつも BT.601 で読む）。素材は BT.709 の (200, 40, 90)
    let color = |f: &Path| -> Vec<u8> {
        let v = lemonteavideo_media::probe::probe(f).unwrap().video.unwrap();
        assert_eq!(v.color_space, Some(lemonteavideo_core::ColorSpace::Bt601), "行列の印");
        let o = std::process::Command::new(&exe).args(["-hide_banner", "-loglevel", "error", "-c:v", reader(f), "-i"]).arg(f).args(["-vf", "scale=in_color_matrix=bt601,format=rgb24", "-frames:v", "1", "-f", "rawvideo", "-"]).output().unwrap();
        let at = (v.width as usize * 20 + v.width as usize / 8) * 3;
        o.stdout[at..at + 3].to_vec()
    };
    let red_ish = |c: Vec<u8>| c.iter().zip([200i32, 40, 90]).all(|(a, b)| (*a as i32 - b).abs() < 5);
    // 何もない所の上だけ: はじめは黒に重ねるので、普通の動画。透明にすると、透過の動画
    let c = t.put(0, red.clone(), 0.0, 1.0);
    let s = look(&t);
    assert_eq!((s.baked, &s.videos, &s.floats, &s.open), (true, &vec![id.clone()], &vec![], &vec![id.clone()]));
    let sp = base(&t, "open", HtmlSettings { empty: None, video_cap: Some(320), ..Default::default() });
    let r = export_html(&t.ed.project, &sp, &mut |_, _| {}).unwrap();
    let d = data(&sp.dir);
    assert_eq!((&d["videos"][0]["clear"], d.get("paper"), d.get("floats")), (&json!(true), None, None));
    assert!(r.notes.iter().any(|n| n.contains("VP9")), "{:?}", r.notes);
    assert!(near(alphas(&sp.dir.join("video/1.webm"))), "{:?}", alphas(&sp.dir.join("video/1.webm")));
    assert!(red_ish(color(&sp.dir.join("video/1.webm"))), "{:?}", color(&sp.dir.join("video/1.webm")));
    // VP8 を選んでいれば、透過も VP8 で (知らせは出さない)
    let mut set = HtmlSettings { empty: None, video_cap: Some(320), ..Default::default() };
    set.set_vp8();
    let sp = base(&t, "open8", set);
    let r = export_html(&t.ed.project, &sp, &mut |_, _| {}).unwrap();
    let f = sp.dir.join("video/1.webm");
    assert!(r.notes.is_empty() && reader(&f) == "libvpx" && data(&sp.dir)["videos"][0]["clear"] == json!(true), "{:?}", r.notes);
    assert!(near(alphas(&f)) && red_ish(color(&f)), "{:?} {:?}", alphas(&f), color(&f));
    let set = HtmlSettings { video: HtmlVideo::Vp9, video_cap: Some(320), ..Default::default() };
    let q = timeline::without(&t.ed.project, &t.s, |_| false);
    assert!(timeline::shots(&q, t.seq(), &set, false).unwrap().iter().all(|s| !s.clear));
    // 透けない動画だけの所は、透明を選んでいても普通の動画のまま（区間を分ける）
    let v = t.put(0, film.clone(), 1.0, 1.0);
    t.clip(&v).transform = Some(serde_json::from_value(json!({ "x": 0.0, "y": 0.0, "scale": 0.5, "rotation_deg": 0.0, "opacity": 1.0 })).unwrap());
    let shots = timeline::shots(&timeline::without(&t.ed.project, &t.s, |_| false), t.seq(), &HtmlSettings { empty: None, ..Default::default() }, false).unwrap();
    assert_eq!(shots.iter().map(|s| (s.from, s.to, s.clear)).collect::<Vec<_>>(), [(0, 30, true), (30, 60, false)]);
    // 文字の上に重なる: 文字はベクターのまま、赤い動画だけが別になる
    t.clip(&c).disabled = true;
    t.put(1, words("題"), 0.0, 2.0);
    let over = t.put(2, red.clone(), 0.5, 1.0);
    let cast = timeline::cast(&t.ed.project, t.seq());
    assert_eq!((cast.vectors.len(), cast.floats.get(&over), cast.baked, cast.why.is_empty()), (1, Some(&2), true, true));
    let s = look(&t);
    assert!(s.floats == [id.clone()] && s.videos.len() == 2 && s.open.is_empty() && s.notes.is_empty(), "{s:?}");
    let sp = base(&t, "over", set.clone());
    export_html(&t.ed.project, &sp, &mut |_, _| {}).unwrap();
    let d = data(&sp.dir);
    assert_eq!((d["videos"].as_array().unwrap().len(), &d["floats"][0]["lane"], &d["floats"][0]["from"], &d["floats"][0]["to"], &d["clips"][0]["lane"]), (1, &json!(2), &json!(0.5), &json!(1.5), &json!(1)));
    assert!(near(alphas(&sp.dir.join(d["floats"][0]["src"].as_str().unwrap()))));
    // その上に、透けない動画がさらに重なるなら、別にはできない（全部を 1 本に）
    t.put(0, words("題"), 3.0, 2.0);
    t.put(1, red.clone(), 3.0, 2.0);
    t.put(2, film, 3.5, 1.0);
    let cast = timeline::cast(&t.ed.project, t.seq());
    assert_eq!((cast.vectors.len(), cast.floats.len(), cast.why.values().sum::<usize>()), (1, 1, 1), "{cast:?}");
    let _ = std::fs::remove_dir_all(&t.dir);
}

/// 動画・文字・アニメーション・音 (Opus と WavPack) の入った見本を書き出して残す（ブラウザーで確かめるとき。普段は流さない）
#[test]
#[ignore]
fn write_a_timeline_sample() {
    use lemonteavideo_core::html::HtmlSound;
    let out = PathBuf::from(std::env::var("LTV_HTML_OUT").unwrap());
    let mut t = Table::new("sample");
    let m: Vec<Value> = (0..3).map(|i| media(&t.ed.project, i)).collect();
    let lemon = animation(serde_json::from_str(LEMON).unwrap());
    t.ed.project.animations.push(lemon.clone());
    let v = t.put(0, m[0].clone(), 0.0, 3.0);
    t.clip(&v).transform = Some(serde_json::from_value(json!({ "x": 0.0, "y": 0.0, "scale": 0.5, "rotation_deg": 0.0, "opacity": 1.0 })).unwrap());
    let a = t.put(1, json!({ "type": "animation", "animation_id": lemon.id }), 0.0, 3.0);
    t.clip(&a).transform = Some(serde_json::from_value(json!({ "x": 150.0, "y": 60.0, "scale": 0.15, "rotation_deg": -5.0, "opacity": 0.9 })).unwrap());
    t.put(2, words("レモン"), 0.0, 1.5);
    let w = t.put(2, words("ティー"), 1.5, 1.5);
    t.clip(&w).transition_in = fade(1);
    t.put(3, m[1].clone(), 0.0, 3.0);
    t.put(4, m[2].clone(), 0.0, 3.0);
    // LTV_HTML_LONG: くり返さず、2 本目の動画（上限が違う）に替わり、混ぜ方の付いた文字が重なる
    let long = std::env::var_os("LTV_HTML_LONG").is_some();
    if long {
        let f = t.dir.join("v2.mp4");
        let r = std::process::Command::new(spec(&t.dir).ffmpeg).args("-hide_banner -loglevel error -y -f lavfi -i testsrc=s=1280x720:r=60:d=6 -f lavfi -i sine=f=300:r=48000:d=6 -c:v mpeg4 -q:v 3 -c:a aac".split(' ')).arg(&f).output().unwrap();
        assert!(r.status.success());
        let info = lemonteavideo_media::probe::probe(&f).unwrap();
        t.ed.apply(Edit::AddMedia { path: f.to_string_lossy().into_owned(), info: Some(info), proxy: None, fingerprint: None }).unwrap();
        let v = t.put(0, media(&t.ed.project, 3), 3.0, 6.0);
        t.clip(&v).transform = Some(serde_json::from_value(json!({ "x": 0.0, "y": 0.0, "scale": 0.5, "rotation_deg": 0.0, "opacity": 1.0 })).unwrap());
        let w = t.put(2, words("かさなる"), 4.0, 3.0);
        t.clip(&w).blend = serde_json::from_value(json!("difference")).unwrap();
    }
    let ids: Vec<String> = t.ed.project.media.iter().map(|m| m.id.clone()).collect();
    let mut settings = HtmlSettings { repeat: Some(true), video: HtmlVideo::Vp9, sounds: [(ids[2].clone(), HtmlSound::Lossless)].into(), ..Default::default() };
    if long {
        settings = HtmlSettings { video: HtmlVideo::Vp9, videos: [(ids[3].clone(), 1920)].into(), ..Default::default() };
    }
    let sp = HtmlSpec { target: HtmlTarget::Timeline(t.s.clone()), settings, ..spec(&out) };
    println!("{:?}", export_html(&t.ed.project, &sp, &mut |_, _| {}).unwrap());
    let view = crate::timeline::TimelineView::new(&t.ed.project, &t.s).unwrap();
    let paths: HashMap<String, PathBuf> = t.ed.project.media.iter().map(|m| (m.id.clone(), m.path.clone().into())).collect();
    let mut c = crate::compose::Compositor::new(1280, 720, 640, false, Box::new(move |id| paths.get(lemonteavideo_core::plain_key(id)).cloned()));
    for f in [0.5, 1.4, 2.2] {
        let mut img = Vec::new();
        c.render_rgba(&view.frame_at(f), &mut img).unwrap();
        let mut enc = png::Encoder::new(std::fs::File::create(out.join(format!("frame_{f}.png"))).unwrap(), 1280, 720);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.write_header().unwrap().write_image_data(&img).unwrap();
    }
    let _ = std::fs::remove_dir_all(&t.dir);
}
