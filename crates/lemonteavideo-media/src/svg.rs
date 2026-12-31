//! SVG の読み込み（usvg）。素材の大きさ（`probe`）と描画（lemonteavideo-render の `svg`）で同じものを使う

use crate::{MediaError, Result};
use std::path::Path;
use std::sync::OnceLock;

/// SVG のファイルか（拡張子 .svg / .svgz）
pub fn is_svg_path(p: &Path) -> bool {
    p.extension().is_some_and(|e| e.eq_ignore_ascii_case("svg") || e.eq_ignore_ascii_case("svgz"))
}

/// SVG の中の文字に使うフォント（パソコンのフォント。文字のある SVG を初めて読むときに 1 回だけ調べる）
fn fonts() -> &'static usvg::FontdbResolver {
    static R: OnceLock<usvg::FontdbResolver> = OnceLock::new();
    R.get_or_init(|| {
        usvg::FontdbResolver::new(|| {
            let mut db = usvg::fontdb::Database::new();
            db.load_system_fonts();
            db
        })
    })
}

/// SVG のファイルを読む
pub fn load(path: &Path) -> Result<usvg::Tree> {
    let data = std::fs::read(path)?;
    parse(&data, path.parent()).map_err(|e| MediaError::Other(format!("{} ({e})", tf!("SVG を読めません: {}", path.display()))))
}

/// SVG の中身を読む。`dir` は、中で指すほかのファイルのあるフォルダ（None なら読まない）
pub fn parse(data: &[u8], dir: Option<&Path>) -> std::result::Result<usvg::Tree, usvg::Error> {
    let opt = usvg::Options { resources_dir: dir.map(Path::to_path_buf), ..Default::default() };
    let resolvers = usvg::Resolvers { font: fonts(), ..Default::default() };
    usvg::Tree::from_data(data, &opt, &resolvers)
}

/// 素材としての大きさ（画素）。`width`・`height` がなければ `viewBox` の大きさ（FFmpeg はこのとき 100x100 とする）。
/// SVG は描き直せるので、大きすぎるもの（長い辺が 16384 を超える）は縮め、数画素しかないもの（`viewBox="0 0 3 2"` など）は
/// 長い辺を 100 に広げる。縦横比はそのまま
pub fn size(tree: &usvg::Tree) -> (u32, u32) {
    const MAX: f32 = 16384.0;
    let (w, h) = (tree.size().width(), tree.size().height());
    let long = w.max(h);
    let k = if long > MAX {
        MAX / long
    } else if long < 8.0 {
        100.0 / long
    } else {
        1.0
    };
    let f = |v: f32| ((v * k).round() as u32).max(1);
    (f(w), f(h))
}

#[cfg(test)]
mod tests {
    /// 大きさの書き方ごとに、素材の情報の大きさが描くときの大きさ（縦横比）と合う
    #[test]
    fn probe_uses_the_drawn_size() {
        if !lemonteavideo_core::testsupport::has_codec("librsvg") {
            return lemonteavideo_core::testsupport::skip_optional("SVG を読める ffmpeg");
        }
        let dir = std::env::temp_dir().join(format!("ltv_svg_size_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (i, (attrs, want)) in [
            (r#"width="640" height="360""#, (640, 360)),
            (r#"viewBox="0 0 1200 600""#, (1200, 600)),
            (r#"viewBox="0 0 300 200" width="100%" height="100%""#, (300, 200)),
            (r#"viewBox="0 0 300 200" width="600""#, (600, 400)),
            (r#"viewBox="0 0 210 297" width="210mm" height="297mm""#, (794, 1123)),
            (r#"viewBox="0 0 60000 30000""#, (16384, 8192)),
            (r#"viewBox="0 0 3 2""#, (100, 67)),
        ]
        .into_iter()
        .enumerate()
        {
            let p = dir.join(format!("{i}.svg"));
            std::fs::write(&p, format!(r##"<svg xmlns="http://www.w3.org/2000/svg" {attrs}><rect width="50%" height="50%" fill="#f00"/></svg>"##)).unwrap();
            let v = crate::probe::probe(&p).unwrap().video.unwrap();
            assert_eq!((v.width, v.height, v.still, v.alpha.is_some()), (want.0, want.1, true, true), "{attrs}");
        }
        std::fs::remove_dir_all(&dir).ok();
    }
}
