//! 動画編集と高速編集で共通の画面部品。
//!
//! - `asio`: ASIO のドライバーを選ぶ欄
//! - `icons`: ツールボックスのアイコン（ベクターで描く）
//! - `close_guard`: 作業中に閉じるときの確認
//! - `credits`: 使わせてもらっているコンポーネントの一覧と謝辞
//! - `scroll`: 滑らかにするスクロールを、どの窓でも無効にする
//! - `theme`: ライト・ダークのテーマの切り替えと、テーマに合わせた配色
//! - 日本語フォントの読み込み、別の機能の起動、ウィンドウのアイコン、ウィンドウの位置・大きさを覚える
//! - 映像のフレーム (RGBA) を速く画像にする (`rgba_image`)
//! - `gpu_errors`: 画面の描画の GPU のエラーを落とさずに記録し、サーフェスの設定の失敗は設定し直す

#[macro_use]
extern crate lemonteavideo_i18n;

pub mod asio;
pub mod close_guard;
pub mod codec_list;
pub mod credits;
pub mod dots;
pub mod experience;
#[cfg(not(ltv_legacy))]
pub mod gpu_errors;
#[cfg(ltv_legacy)]
mod gpu_none;
#[cfg(not(ltv_legacy))]
pub mod gpu_recover;
pub mod icons;
pub mod labels;
pub mod lang;
pub mod look;
pub mod midi;
pub mod os_pointer;
pub mod os_shell;
pub mod outputs;
#[cfg(all(windows, not(ltv_legacy)))]
mod pace;
pub mod plugin_trust;
pub mod plugins;
pub mod range_bar;
pub mod scroll;
mod thai;
pub mod theme;
pub mod vr;
pub mod wave;

use eframe::egui;
#[cfg(ltv_legacy)]
pub use gpu_none::{gpu_errors, gpu_recover};

/// デコードした映像のフレーム (RGBA、行間の余白なし、アルファは乗算前) を画像にする。
/// 映像はほとんど不透明なので、不透明なら画素を 1 つずつ作らずにまとめて写す。
/// 半透明の画素がある・大きさが合わないときは 1 つずつ乗算して作る
pub fn rgba_image(w: usize, h: usize, data: &[u8]) -> egui::ColorImage {
    if data.len() == w * h * 4 {
        if let Ok(px) = bytemuck::try_cast_slice::<u8, egui::Color32>(data) {
            // 全画素のアルファの AND が 255 なら不透明（途中で抜けない形のほうが速い）
            let alpha = px.iter().fold(255u8, |m, c| m & c.to_array()[3]);
            if alpha == 255 {
                return egui::ColorImage::new([w, h], px.to_vec());
            }
        }
    }
    let mut v = data.to_vec();
    v.resize(w * h * 4, 0);
    egui::ColorImage::from_rgba_unmultiplied([w, h], &v)
}

/// ウィンドウの位置・大きさ・最大化を覚える（`name` は機能ごとの名前。`%APPDATA%\lemonteavideo\window-<name>.ron`）。
/// 次に開いたときに同じ所に出す（つないでいないモニターの位置なら、見える所に戻す）。
/// 画面の中の状態 (スクロールなど) は覚えない (各 App の `persist_egui_memory` を false にする)。
/// 自己テストでは覚えず、利用者のファイルにも触れない（スクリーンショットの大きさを毎回同じにするため）
pub fn remember_window(options: &mut eframe::NativeOptions, name: &str, autotest: bool) {
    if autotest {
        options.persist_window = false;
        options.persistence_path = Some(std::env::temp_dir().join(format!("lemonteavideo-autotest-window-{name}.ron")));
        return;
    }
    options.persist_window = true;
    options.persistence_path = lemonteavideo_media::ffmpeg_exe::settings_file().and_then(|f| f.parent().map(|d| d.join(format!("window-{name}.ron"))));
    // 前の版が最小化中に終わって極小の窓を覚えていたら、忘れて既定の大きさで開く (このファイルには窓の位置と大きさしか入っていない)
    if let Some(p) = &options.persistence_path {
        if std::fs::read_to_string(p).is_ok_and(|s| s.contains("inner_size_points") && !window_usable(&s)) {
            let _ = std::fs::remove_file(p);
        }
    }
}

/// eframe が窓の位置と大きさを書く項目の名前
const WINDOW_KEY: &str = "window";
/// 最後に覚えた、最小化していないときの窓
static GOOD_WINDOW: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// 覚えた窓の値が、ふつうに開いていたときのものか。最小化中の窓は大きさ 0・位置 (-32000, -32000) になる
fn window_usable(s: &str) -> bool {
    let nums = |key: &str| -> Option<(f32, f32)> {
        let r = &s[s.find(key)? + key.len()..];
        let r = &r[r.find("x:")? + 2..];
        let x = r[..r.find(',')?].trim().parse().ok()?;
        let r = &r[r.find("y:")? + 2..];
        Some((x, r[..r.find(')')?].trim().parse().ok()?))
    };
    nums("inner_size_points").is_some_and(|(w, h)| w >= 200.0 && h >= 150.0) && nums("outer_position_pixels").is_none_or(|(x, y)| x > -30000.0 && y > -30000.0)
}

/// 覚える窓を直す: 使えない値 (最小化中) なら、前に覚えた値にする。最大化しているかだけは今の値に合わせる
fn window_to_keep(now: &str, good: Option<&str>) -> Option<String> {
    if window_usable(now) {
        return Some(now.to_string());
    }
    let g = good?;
    Some(if now.contains("maximized:true") { g.replace("maximized:false", "maximized:true") } else { g.to_string() })
}

/// 各 App の `save` から呼ぶ (eframe が窓の値を入れたすぐあと)。最小化中の値で上書きせず、最小化する前の窓を覚えておく
pub fn save_window(storage: &mut dyn eframe::Storage) {
    let Some(now) = storage.get_string(WINDOW_KEY) else { return };
    let mut good = GOOD_WINDOW.lock().unwrap();
    match window_to_keep(&now, good.as_deref()) {
        Some(k) => {
            if k != now {
                storage.set_string(WINDOW_KEY, k.clone());
            }
            *good = Some(k);
        }
        None => storage.remove_string(WINDOW_KEY),
    }
}

/// 起動したときの窓の値を、最小化する前の値として覚える (起動してすぐ最小化して終わったとき用)
pub fn load_window(storage: Option<&dyn eframe::Storage>) {
    *GOOD_WINDOW.lock().unwrap() = storage.and_then(|s| s.get_string(WINDOW_KEY)).filter(|s| window_usable(s));
}

#[cfg(test)]
mod window_tests {
    use super::*;

    #[test]
    fn minimized_window_is_not_remembered() {
        let ok = "(normal_geometry:(outer_position_pixels:Some((x:713.0,y:96.0)),scale_factor:2.0,inner_size_points:(x:1046.5,y:1000.0)),fullscreen:false,maximized:true)";
        let min = "(normal_geometry:(outer_position_pixels:Some((x:-32000.0,y:-32000.0)),scale_factor:2.0,inner_size_points:(x:0.0,y:0.0)),fullscreen:false,maximized:false)";
        let tiny = min.replace("-32000.0", "0.0").replace("inner_size_points:(x:0.0,y:0.0)", "inner_size_points:(x:64.0,y:64.0)");
        assert!(window_usable(ok) && !window_usable(min) && !window_usable(&tiny));
        // 左のモニター (負の座標) は使える
        assert!(window_usable(&ok.replace("713.0", "-3000.0")));
        assert_eq!(window_to_keep(ok, None).as_deref(), Some(ok));
        assert_eq!(window_to_keep(min, Some(ok)).as_deref(), Some(ok));
        assert_eq!(window_to_keep(min, None), None);
    }
}

/// 映像を再生しているか。再生するアプリが、画面を作るたびに知らせる (再生中は、画面を描く順を変えない。`pace`)
pub fn playing(on: bool) {
    #[cfg(all(windows, not(ltv_legacy)))]
    pace::playing(on);
    #[cfg(not(all(windows, not(ltv_legacy))))]
    let _ = on;
}

/// 画面の描画（wgpu）の API をデコードの経路の設定にそろえる: Vulkan を選んでいるときは Vulkan、それ以外（自動・CUDA・
/// D3D12VA・CPU）は DirectX 12。その API で使える GPU がなければ、ほかの API で起動する（同じ API の中では単体の GPU を先に）。
/// 設定を変えたら、次に起動したときから効く。
/// 確認用: 環境変数 `LEMONTEAVIDEO_SCREEN_GPU` に GPU の名前の一部 (例 `UHD`) を入れると、その GPU を先に選ぶ
/// (単体の GPU のある PC で、内蔵 GPU で描いたときの動きを確かめる)
#[cfg(not(ltv_legacy))]
pub fn wgpu_backend(options: &mut eframe::NativeOptions) {
    use eframe::egui_wgpu::{WgpuSetup, wgpu};
    window_size_override(options);
    // 入力してから画面に出るまでの遅れを減らす
    #[cfg(windows)]
    pace::install(options);
    // 画面のサーフェスを設定する間は、合成が GPU に仕事を出すのを待たせる
    let _ = eframe::egui_wgpu::winit::CONFIGURE_GUARD.set(lemonteavideo_media::submit_gate::exclusive);
    let want = if lemonteavideo_media::hw::path() == lemonteavideo_media::hw::DecodePath::Vulkan { wgpu::Backend::Vulkan } else { wgpu::Backend::Dx12 };
    if let WgpuSetup::CreateNew(c) = &mut options.wgpu_options.wgpu_setup {
        // 色拡張（合成の途中の画像を 32-bit float にする）で使う機能を、GPU が対応していれば有効にする
        let prev = c.device_descriptor.clone();
        let cap = texture_limit_override();
        c.device_descriptor = std::sync::Arc::new(move |a: &wgpu::Adapter| {
            let mut d = prev(a);
            d.required_features |= a.features() & (wgpu::Features::FLOAT32_BLENDABLE | wgpu::Features::FLOAT32_FILTERABLE);
            // 10 ビットの素材を CUDA と共有した画像（P010 と同じ並びの R16 / RG16）で合成に渡す（`lemonteavideo_render::share`）
            d.required_features |= a.features() & wgpu::Features::TEXTURE_FORMAT_16BIT_NORM;
            // テクスチャの縦横の上限を GPU の上限まで上げる。egui の既定は 8192 で、画面 (サーフェス) の幅・高さもこれに収まる
            // 必要があるため、8192 を超える 16K のモニター (15360x8640) で最大化すると起動できなかった。プレビューの画像も同じ上限
            let max = a.limits().max_texture_dimension_2d;
            d.required_limits.max_texture_dimension_2d = cap.map_or(max, |c| c.min(max));
            // 大きな画像（16K）の読み戻しの入れ物が既定の上限（256 MB）を超えるので、バッファの上限も GPU の上限まで
            d.required_limits.max_buffer_size = a.limits().max_buffer_size;
            d
        });
        let named = std::env::var("LEMONTEAVIDEO_SCREEN_GPU").ok().map(|v| v.trim().to_lowercase()).filter(|v| !v.is_empty());
        c.native_adapter_selector = Some(std::sync::Arc::new(move |adapters: &[wgpu::Adapter], surface: Option<&wgpu::Surface<'_>>| {
            let rank = |a: &wgpu::Adapter| {
                let i = a.get_info();
                let other = named.as_ref().is_some_and(|n| !i.name.to_lowercase().contains(n.as_str()));
                let api = if i.backend == wgpu::Backend::Vulkan && lemonteavideo_media::hw::vulkan_crashes(i.vendor, &i.name) {
                    3
                } else if i.backend == want {
                    0
                } else if i.backend == wgpu::Backend::Gl {
                    2
                } else {
                    1
                };
                let kind = match i.device_type {
                    wgpu::DeviceType::DiscreteGpu => 0,
                    wgpu::DeviceType::IntegratedGpu => 1,
                    _ => 2,
                };
                (other, api, kind)
            };
            adapters.iter().filter(|a| surface.is_none_or(|s| a.is_surface_supported(s)) && !gpu_recover::refused_for_test(a)).min_by_key(|a| rank(a)).cloned().ok_or_else(|| tr!("画面の描画に使える GPU がありません").to_string())
        }));
    }
}

/// 古い Windows 向けの版は、画面を GPU の装置で描かないので、窓の大きさの確認用の指定だけを見る
#[cfg(ltv_legacy)]
pub fn wgpu_backend(options: &mut eframe::NativeOptions) {
    window_size_override(options);
}

/// 確認用: 画面の描画のテクスチャの上限を環境変数 `LEMONTEAVIDEO_MAX_TEXTURE` (画素) で下げる。
/// 窓をこれより大きくすると、大きなモニターで上限を超えたときと同じ状態を手元のモニターで作れる
#[cfg(not(ltv_legacy))]
fn texture_limit_override() -> Option<u32> {
    std::env::var("LEMONTEAVIDEO_MAX_TEXTURE").ok()?.trim().parse().ok()
}

/// 確認用: 環境変数 `LEMONTEAVIDEO_WINDOW_SIZE` (「幅x高さ」。画面の拡大率を掛ける前の大きさ) で最初の窓の大きさを決める。
/// 拡大率 200% で `7680x4320` にすると 16K のモニターで最大化したのと同じ 15360x8640 画素の窓になる
fn window_size_override(options: &mut eframe::NativeOptions) {
    let Some((w, h)) = std::env::var("LEMONTEAVIDEO_WINDOW_SIZE").ok().and_then(|v| {
        let (w, h) = v.trim().split_once(['x', 'X'])?;
        Some((w.trim().parse::<f32>().ok()?, h.trim().parse::<f32>().ok()?))
    }) else {
        return;
    };
    options.viewport.inner_size = Some(egui::vec2(w, h));
    options.viewport.position = Some(egui::pos2(0.0, 0.0));
}

/// ソフトの名前（画面に出す）
pub const APP_NAME: &str = if lemonteavideo_core::edition::LEGACY { "LemonTea Video Tool for Legacy" } else { "LemonTea Video Tool" };

/// 窓のタイトルバーに出す、ソフトの名前と版（「LemonTea Video Tool 1.0.0」。版は Cargo.toml の `workspace.package.version`）
#[cfg(ltv_legacy)]
pub const APP_TITLE: &str = concat!("LemonTea Video Tool for Legacy ", env!("CARGO_PKG_VERSION"));
#[cfg(not(ltv_legacy))]
pub const APP_TITLE: &str = concat!("LemonTea Video Tool ", env!("CARGO_PKG_VERSION"));

/// ウィンドウのアイコン（assets/icon/lemontea-256.png。元は lemontea.svg）
pub fn app_icon() -> egui::IconData {
    let decoder = png::Decoder::new(std::io::Cursor::new(&include_bytes!("../../../assets/icon/lemontea-256.png")[..]));
    let mut reader = decoder.read_info().expect("アイコンの PNG");
    let mut buf = vec![0; reader.output_buffer_size().unwrap_or(256 * 256 * 4)];
    let info = reader.next_frame(&mut buf).expect("アイコンの PNG");
    buf.truncate(info.buffer_size());
    egui::IconData { rgba: buf, width: info.width, height: info.height }
}
use std::sync::Arc;

/// 同梱の GUI のフォントのファイル名（Noto Sans CJK。SIL OFL 1.1。配布物の `fonts` フォルダ、開発中はリポジトリの `assets/fonts`）
pub const UI_FONT_FILE: &str = lemonteavideo_core::dirs::BUNDLED_FONT;

/// Noto Sans CJK の OTC の中の書体の番号（0 JP・1 KR・2 SC・3 TC・4 HK）。漢字の字形が言語ごとに違うので、画面の言語に合わせる
/// （英語・タイ語は日本語と同じ。素材・クリップの名前の漢字が日本の字形で出る）
fn ui_font_face(lang: lemonteavideo_i18n::Lang) -> u32 {
    use lemonteavideo_i18n::Lang;
    match lang {
        Lang::Ja | Lang::JaEasy | Lang::En | Lang::Th => 0,
        Lang::Ko => 1,
        Lang::ZhHans => 2,
        Lang::ZhHant => 3,
    }
}

/// 同梱の GUI のフォントの場所: exe と同じフォルダの `fonts`、なければリポジトリの `assets/fonts`（`cargo run`・テスト）
pub fn ui_font_path() -> Option<std::path::PathBuf> {
    lemonteavideo_core::dirs::bundled_fonts().map(|d| d.join(UI_FONT_FILE))
}

/// GUI のフォントを読み込む。同梱の Noto Sans CJK（Windows・Mac・Linux で同じ見た目。英数字もこれ）と、タイ文字のフォント。
/// 見つからなければ Windows の日本語フォント（游ゴシック → メイリオ → MS ゴシック）を英数字の後ろに足す（今までの動き）
pub fn install_ui_font(ctx: &egui::Context) {
    ctx.add_plugin(lang::Flatten);
    let lang = lemonteavideo_i18n::lang();
    if let Some(f) = ui_fonts(lang) {
        if let Some(r) = thai::sara_am(&f) {
            ctx.add_glyph_rasterizer(r);
        }
        ctx.set_fonts(f);
    }
}

/// `lang` の画面のフォントの並び（使えるフォントがなければ None）
fn ui_fonts(lang: lemonteavideo_i18n::Lang) -> Option<egui::FontDefinitions> {
    let mut fonts = egui::FontDefinitions::default();
    if let Some(bytes) = ui_font_path().and_then(|p| std::fs::read(p).ok()) {
        let mut data = egui::FontData::from_owned(bytes);
        data.index = ui_font_face(lang);
        fonts.font_data.insert("ui".into(), Arc::new(data));
        // 文章は Noto Sans CJK を先頭に (英数字も同じ書体)。等幅は英数字を egui の等幅のまま、かなと漢字を Noto Sans CJK で
        fonts.families.entry(egui::FontFamily::Proportional).or_default().insert(0, "ui".into());
        fonts.families.entry(egui::FontFamily::Monospace).or_default().push("ui".into());
        thai::add_font(&mut fonts, lang);
        return Some(fonts);
    }
    // (2000 の Windows のフォルダは、ふつう C:\WINNT)
    let dir = std::env::var_os("WINDIR").map_or_else(|| "C:\\Windows".into(), std::path::PathBuf::from).join("Fonts");
    for c in ["YuGothM.ttc", "meiryo.ttc", "msgothic.ttc"] {
        if let Ok(bytes) = std::fs::read(dir.join(c)) {
            fonts.font_data.insert("jp".into(), Arc::new(egui::FontData::from_owned(bytes)));
            for fam in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
                fonts.families.entry(fam).or_default().push("jp".into());
            }
            thai::add_font(&mut fonts, lang);
            return Some(fonts);
        }
    }
    None
}

/// コマンドプロンプトなどから起動されたとき、その画面に標準出力・標準エラーを出す（コンソールの窓を出さない
/// `windows_subsystem = "windows"` の exe 用。出力をファイルやパイプに向けて起動されたときは、そのままそちらに出す。
/// 起動画面のボタンなど、コンソールのないところから起動されたときは何もしない）
pub fn attach_parent_console() {
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn AttachConsole(process: u32) -> i32;
            fn GetStdHandle(which: u32) -> isize;
        }
        const ATTACH_PARENT_PROCESS: u32 = u32::MAX;
        const STD_OUTPUT_HANDLE: u32 = -11i32 as u32;
        const STD_ERROR_HANDLE: u32 = -12i32 as u32;
        // SAFETY: 引数のない Win32 の呼び出し (失敗しても何も変わらない)
        unsafe {
            let unset = |h: isize| h == 0 || h == -1;
            if unset(GetStdHandle(STD_OUTPUT_HANDLE)) && unset(GetStdHandle(STD_ERROR_HANDLE)) {
                AttachConsole(ATTACH_PARENT_PROCESS);
            }
        }
    }
}

/// 同じフォルダにある別の機能のアプリを起動する（高速編集 ⇔ 動画編集）。`name` は、実行ファイルの名前から `.exe` を除いたもの
pub fn launch_sibling(name: &str, arg: Option<&std::path::Path>) -> Result<(), String> {
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    let path = me.with_file_name(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    if !path.exists() {
        return Err(tf!("{} が見つかりません", path.display()));
    }
    let mut cmd = std::process::Command::new(&path);
    if let Some(a) = arg {
        cmd.arg(a);
    }
    cmd.spawn().map(|_| ()).map_err(|e| tf!("{} を起動できません: {e}", path.display()))
}

/// プレビューの背景に市松模様を敷く（透明な部分が分かるように）。
/// 模様は `rect` の左上にそろえ、1 マスは `CHECKER_CELL` ポイント
pub fn paint_checker(ui: &egui::Ui, rect: egui::Rect) {
    const CHECKER_CELL: f32 = 10.0;
    let ctx = ui.ctx();
    let id = egui::Id::unique("lemonteavideo_checker_texture");
    let tex = ctx.data_mut(|d| d.get_temp::<egui::TextureHandle>(id)).unwrap_or_else(|| {
        let (a, b) = (egui::Color32::from_gray(102), egui::Color32::from_gray(153));
        let img = egui::ColorImage::new([2, 2], vec![a, b, b, a]);
        let opt = egui::TextureOptions { wrap_mode: egui::TextureWrapMode::Repeat, ..egui::TextureOptions::NEAREST };
        let t = ctx.load_texture("checker", img, opt);
        ctx.data_mut(|d| d.insert_temp(id, t.clone()));
        t
    });
    let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), (rect.size() / (2.0 * CHECKER_CELL)).to_pos2());
    ui.painter().image(tex.id(), rect, uv, egui::Color32::WHITE);
}

/// 映像の枠 `rect` の中央に、映像を出せない理由を出す（折り返して、枠からはみ出さない）
pub fn paint_error(painter: &egui::Painter, rect: egui::Rect, text: &str) {
    let color = egui::Color32::from_rgb(255, 130, 120);
    let mut job = egui::text::LayoutJob::simple(text.to_string(), egui::FontId::proportional(13.0), color, (rect.width() - 24.0).max(60.0));
    job.halign = egui::Align::Center;
    let g = painter.layout_job(job);
    let at = egui::pos2(rect.center().x, rect.center().y - g.size().y / 2.0);
    let p = painter.with_clip_rect(rect.intersect(painter.clip_rect()));
    p.rect_filled(g.rect.translate(at.to_vec2()).expand(6.0), 4.0, egui::Color32::from_black_alpha(170));
    p.galley(at, g, color);
}

/// 時刻の直接入力の例（入力欄のヒントと、形式が違うときの案内に使う）
pub const TIME_INPUT_HELP: &str = nt!("例: 1:02:03:15 (時:分:秒:フレーム)、1:02:03.5、90 (秒)、+10 / -2.5 (今の位置から)");

/// 動画編集の時刻の入力の例 (h:m:s:f はタイムコード。ドロップフレームは「;」でも区切れる)
pub const TIMECODE_INPUT_HELP: &str = nt!("例: 1:02:03:15 (タイムコード。ドロップフレームは 1:02:03;15 も)、1:02:03.5、90 (秒)、+10 / -2.5 (今の位置から)");

/// 秒あたりのフレーム数 (f64) を有理数に。NTSC (29.97 など n/1.001) に近ければその分数、整数に近ければ整数
pub fn fps_rational(fps: f64) -> lemonteavideo_core::Rational {
    use lemonteavideo_core::Rational;
    let r = Rational::from_seconds_f64(fps.max(0.001), 100_000);
    if (fps - fps.round()).abs() < 1e-6 {
        return Rational::integer(fps.round() as i64);
    }
    lemonteavideo_core::time::near_ntsc(r).unwrap_or(r)
}

/// 入力された時刻を秒に（高速編集。時刻を実時間で出すので h:m:s:f は「秒 + フレーム / fps」）。
/// h:m:s:f（フレーム）、h:m:s.ms、m:s、秒、+秒 / -秒（now からの相対）
pub fn parse_tc(s: &str, fps: f64, now: f64) -> Option<f64> {
    parse_time(s, fps, now, None)
}

/// 動画編集の時刻の入力。h:m:s:f はタイムコードとして読む (29.97 は 1 秒 30 フレームで数え、
/// 何フレーム目かを実際のレートで秒に。`drop` ならドロップフレーム (30/1.001・60/1.001 だけ)。最後の区切りは「;」でもよい)
pub fn parse_tc_df(s: &str, fps: f64, now: f64, drop: bool) -> Option<f64> {
    parse_time(s, fps, now, Some(drop))
}

/// `timecode`: None なら h:m:s:f を秒 + フレーム / fps、Some(drop) ならタイムコードとして読む
fn parse_time(s: &str, fps: f64, now: f64, timecode: Option<bool>) -> Option<f64> {
    let s = s.trim().replace('：', ":").replace('．', ".").replace('；', ";");
    if let Some(r) = s.strip_prefix('+') {
        return parse_time(r, fps, 0.0, timecode).map(|d| now + d);
    }
    if let Some(r) = s.strip_prefix('-') {
        return parse_time(r, fps, 0.0, timecode).map(|d| (now - d).max(0.0));
    }
    let parts: Vec<&str> = s.split([':', ';']).collect();
    // 「;」はタイムコードのフレームの前の区切りだけ
    if s.contains(';') && (timecode.is_none() || parts.len() != 4 || s.rfind(';') < s.rfind(':')) {
        return None;
    }
    let num = |x: &str| x.trim().parse::<f64>().ok().filter(|v| v.is_finite() && *v >= 0.0);
    match parts.len() {
        1 => num(parts[0]),
        2 => Some(num(parts[0])? * 60.0 + num(parts[1])?),
        3 => Some(num(parts[0])? * 3600.0 + num(parts[1])? * 60.0 + num(parts[2])?),
        4 => {
            let v = [num(parts[0])?, num(parts[1])?, num(parts[2])?, num(parts[3])?];
            if let (Some(drop), true) = (timecode, v.iter().all(|x| x.fract() == 0.0 && *x < 1e9)) {
                let r = fps_rational(fps);
                let f = lemonteavideo_core::time::timecode_frames(v[0] as i64, v[1] as i64, v[2] as i64, v[3] as i64, r, drop);
                Some(lemonteavideo_core::Rational::from_frames(f, r).as_f64())
            } else {
                Some(v[0] * 3600.0 + v[1] * 60.0 + v[2] + v[3] / fps)
            }
        }
        _ => None,
    }
}

/// 秒を「時:分:秒.ミリ秒」に
pub fn fmt_hms_ms(t: f64) -> String {
    let ms = (t.max(0.0) * 1000.0).round() as i64;
    format!("{:02}:{:02}:{:02}.{:03}", ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, ms % 1000)
}

/// このフレームで押したキーの、押したときの修飾キー（Ctrl など）。押したキーがなければ今の状態。
/// 描くのに時間がかかって 1 フレームが長いと、Ctrl+Z を押して離すまでが 1 フレームに入り、`i.modifiers` は離したあとのものになる
pub fn key_modifiers(i: &egui::InputState) -> egui::Modifiers {
    let pressed = i.events.iter().rev().find_map(|e| match e {
        egui::Event::Key { pressed: true, modifiers, .. } => Some(*modifiers),
        _ => None,
    });
    pressed.unwrap_or(i.modifiers)
}

#[cfg(test)]
mod tests {
    /// 1 フレームの間に Ctrl+Z を押して離しても、押したときの Ctrl が分かる。キーを押していなければ今の状態
    #[test]
    fn modifiers_are_those_of_the_key_press() {
        use super::egui::{self, Event, Modifiers};
        let ctx = egui::Context::default();
        let run = |events: Vec<Event>| {
            let mut got = (Modifiers::NONE, Modifiers::NONE);
            let out = ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| got = ui.input(|i| (super::key_modifiers(i), i.modifiers)));
            out.drop_without_applying_deltas();
            got
        };
        let z = |pressed| Event::Key { key: egui::Key::Z, physical_key: None, pressed, repeat: false, modifiers: Modifiers::COMMAND };
        let all = vec![Event::ModifiersChanged(Modifiers::COMMAND), z(true), z(false), Event::ModifiersChanged(Modifiers::NONE)];
        assert_eq!(run(all), (Modifiers::COMMAND, Modifiers::NONE));
        assert_eq!(run(vec![Event::ModifiersChanged(Modifiers::SHIFT)]).0, Modifiers::SHIFT);
    }

    /// 映像を出せない理由は、長くても枠の中に収まる
    #[test]
    fn errors_stay_inside_the_picture() {
        use super::egui;
        let ctx = egui::Context::default();
        let rect = egui::Rect::from_min_size(egui::pos2(300.0, 200.0), egui::vec2(180.0, 100.0));
        for text in ["短い", r"D:\撮影\2026-12-20\1 日目\cam1_long_name_0001.mov: ファイルが見つかりません", &"あ".repeat(400)] {
            let out = ctx.run_ui(Default::default(), |ui| super::paint_error(ui.painter(), rect, text));
            let shapes = out.shapes.clone();
            out.drop_without_applying_deltas();
            let g = shapes.iter().find_map(|s| if let egui::Shape::Text(t) = &s.shape { Some((s.clip_rect, t.visual_bounding_rect())) } else { None }).unwrap();
            assert!(rect.contains_rect(g.0), "{text}: {:?}", g.0);
            assert!(g.1.left() >= rect.left() && g.1.right() <= rect.right(), "{text}: {:?}", g.1);
            assert!((g.1.center() - rect.center()).length() < 8.0, "{text}: {:?}", g.1);
        }
    }

    /// タイムコードの入力: 29.97 は 1 秒 30 フレームで数え、ドロップフレームは飛ばした番号を引く
    #[test]
    fn timecode_ntsc_and_drop_frame() {
        use lemonteavideo_core::Rational;
        let fps = 30000.0 / 1001.0;
        assert_eq!(super::fps_rational(fps), Rational::new(30000, 1001));
        assert_eq!(super::fps_rational(23.976), Rational::new(24000, 1001));
        assert_eq!(super::fps_rational(60.0), Rational::integer(60));
        let sec = |f: i64| Rational::from_frames(f, Rational::new(30000, 1001)).as_f64();
        assert_eq!(super::parse_tc_df("00:01:00:00", fps, 0.0, false), Some(sec(1800)));
        // 高速編集 (実時間) は秒 + フレーム / fps のまま
        assert_eq!(super::parse_tc("00:01:00:00", fps, 0.0), Some(60.0));
        assert_eq!(super::parse_tc("00:01:00;00", fps, 0.0), None);
        assert_eq!(super::parse_tc_df("00:01:00;02", fps, 0.0, true), Some(sec(1800)));
        assert_eq!(super::parse_tc_df("00:10:00;00", fps, 0.0, true), Some(sec(17982)));
        assert_eq!(super::parse_tc_df("00:10:00:00", fps, 0.0, false), Some(sec(18000)));
        assert_eq!(super::parse_tc_df("1:00;00:00", fps, 0.0, true), None);
        assert_eq!(super::parse_tc("1:02:03:30", 60.0, 0.0), Some(3723.5));
    }

    use eframe::egui::Color32;

    /// rgba_image: 不透明・半透明・大きさの違うデータ
    #[test]
    fn rgba_image() {
        let img = super::rgba_image(2, 1, &[10, 20, 30, 255, 200, 100, 50, 255]);
        assert_eq!(img.pixels(), &[Color32::from_rgb(10, 20, 30), Color32::from_rgb(200, 100, 50)]);
        let img = super::rgba_image(2, 1, &[10, 20, 30, 255, 200, 100, 50, 128]);
        assert_eq!(img.pixels()[1], Color32::from_rgba_unmultiplied(200, 100, 50, 128));
        let img = super::rgba_image(2, 1, &[10, 20, 30, 255]);
        assert_eq!(img.pixels()[1], Color32::TRANSPARENT);
    }

    /// 前の作り方 (1 画素ずつ) との速さの比較: cargo test -p lemonteavideo-ui --release -- --ignored --nocapture
    #[test]
    #[ignore]
    fn rgba_image_speed() {
        let (w, h) = (1920, 1080);
        let data: Vec<u8> = (0..w * h * 4).map(|i| if i % 4 == 3 { 255 } else { (i * 7 % 251) as u8 }).collect();
        let n = 50;
        let t = std::time::Instant::now();
        for _ in 0..n {
            std::hint::black_box(eframe::egui::ColorImage::from_rgba_unmultiplied([w, h], std::hint::black_box(&data)));
        }
        let old = t.elapsed().as_secs_f64() / n as f64;
        let t = std::time::Instant::now();
        for _ in 0..n {
            std::hint::black_box(super::rgba_image(w, h, std::hint::black_box(&data)));
        }
        let new = t.elapsed().as_secs_f64() / n as f64;
        println!("2K 1 フレーム: 前 {:.2} ms → 今 {:.2} ms", old * 1e3, new * 1e3);
    }
}
