//! 素材の読み込みのプラグイン（LTV API 1.3）のホストの試験: 偽のプラグイン（関数を直接登録）で、
//! 解いた映像・音声と、FFmpeg で読めるファイルの流れ（add_file）を中間ファイルにまとめる

use lemonteavideo_plugin::import;
use lemonteavideo_plugin::ltv;
use lemonteavideo_plugin::ltv_abi::*;
use std::ffi::{c_char, c_void};
use std::path::{Path, PathBuf};

/// deps/ffmpeg の ffmpeg.exe と ffprobe.exe。ないときは飛ばしたことを残す (LTV_TEST_REQUIRE=ffmpeg なら失敗)
fn ffmpeg_and_probe() -> Option<(PathBuf, PathBuf)> {
    use lemonteavideo_core::testsupport::{Resource, ffmpeg_exe, skip};
    let ff = ffmpeg_exe()?;
    let fp = ff.with_file_name(if cfg!(windows) { "ffprobe.exe" } else { "ffprobe" });
    if !fp.is_file() {
        skip(Resource::Ffmpeg, "deps/ffmpeg/bin/ffprobe");
        return None;
    }
    Some((ff, fp))
}

/// 「.fake」のファイルを読む偽のプラグイン: 中身が "FAKE" で始まるものだけ読む。
/// 64x48 の 10 フレーム (10/1 fps) と、1 秒の 440 Hz (8000 Hz / 2ch) を渡す。"FAKEFILE" なら、隣の WAV の音声を add_file で使う
unsafe extern "C" fn probe(_h: *const ltv_host, path: *const c_char) -> i32 {
    let p = unsafe { cstr(path) };
    match std::fs::read(&p) {
        Ok(b) if b.starts_with(b"FAKELIST") => LTV_PROBE_ASK,
        Ok(b) if b.starts_with(b"FAKE") => LTV_PROBE_YES,
        Ok(_) if p.ends_with(".raw.fake") => LTV_PROBE_FALLBACK,
        _ => LTV_PROBE_NO,
    }
}

fn value<'a>(v: *const ltv_values, id: &str) -> Option<&'a ltv_value> {
    let v = unsafe { v.as_ref()? };
    (0..v.count as usize).map(|i| unsafe { &*v.items.add(i) }).find(|x| unsafe { cstr(x.id) } == id)
}

/// 曲の一覧: 値 count 個の曲 (名前は値 prefix + 番号)
unsafe extern "C" fn list_items(_h: *const ltv_host, _path: *const c_char, fv: *const ltv_values, out: *mut ltv_import_item, cap: u32, _e: *mut c_char, _es: u32) -> u32 {
    let n = value(fv, "count").map(|x| x.number as u32).unwrap_or(0);
    let prefix = value(fv, "prefix").map(|x| unsafe { cstr(x.text) }).unwrap_or_default();
    for i in 0..n.min(cap) {
        let it = unsafe { &mut *out.add(i as usize) };
        unsafe {
            write_cstr(it.id.as_mut_ptr(), 256, &format!("{}", i + 1));
            write_cstr(it.name.as_mut_ptr(), 256, &format!("{prefix}{}", i + 1));
            write_cstr(it.note.as_mut_ptr(), 256, "");
        }
        it.duration = 1.0;
    }
    n
}

unsafe extern "C" fn convert(_h: *const ltv_host, src: *const ltv_import_source, _params: *const ltv_values, sink: *const ltv_import_sink, _pr: *const ltv_progress, error: *mut c_char, cap: u32) -> i32 {
    let src = unsafe { &*src };
    let sink = unsafe { &*sink };
    let path = unsafe { cstr(src.path) };
    let body = std::fs::read(&path).unwrap_or_default();
    // 曲の一覧・FFmpeg で読めないもの: 曲 n は 1 秒の (220 × n) Hz、ヘッダーのないものは値 rate の周波数で 1 秒
    if body.starts_with(b"FAKELIST") || !body.starts_with(b"FAKE") {
        let (f, rate) = if body.starts_with(b"FAKELIST") {
            let n: f32 = unsafe { cstr(src.item_id) }.parse().unwrap_or(0.0);
            (220.0 * n, 8000u32)
        } else {
            (440.0, value(src.file_values, "rate").map(|x| x.number as u32).unwrap_or(0))
        };
        unsafe {
            if (sink.audio_begin.unwrap())(sink.ctx, rate, 1) != LTV_OK {
                return LTV_ERROR;
            }
            let s: Vec<f32> = (0..rate).map(|i| (i as f32 * f * std::f32::consts::TAU / rate as f32).sin() * 0.5).collect();
            return (sink.audio_write.unwrap())(sink.ctx, s.as_ptr(), rate);
        }
    }
    unsafe {
        if body.starts_with(b"FAKEPNG") {
            let png = format!("{path}.png");
            let c = std::ffi::CString::new(png).unwrap();
            return (sink.add_file.unwrap())(sink.ctx, c.as_ptr(), LTV_IMPORT_VIDEO, 0.0);
        }
        if body.starts_with(b"FAKERAW") {
            let c = std::ffi::CString::new(format!("{path}.avi")).unwrap();
            return (sink.add_file.unwrap())(sink.ctx, c.as_ptr(), LTV_IMPORT_VIDEO | LTV_IMPORT_AUDIO, 0.0);
        }
        if body.starts_with(b"FAKEFILE") {
            let wav = format!("{path}.wav");
            let c = std::ffi::CString::new(wav).unwrap();
            return (sink.add_file.unwrap())(sink.ctx, c.as_ptr(), LTV_IMPORT_AUDIO, 0.0);
        }
        if (sink.video_begin.unwrap())(sink.ctx, 64, 48, 10, 1, 1, 1) != LTV_OK {
            write_cstr(error, cap as usize, "video_begin");
            return LTV_ERROR;
        }
        let mut px = vec![0u8; 64 * 48 * 4];
        for f in 0..10u8 {
            for (i, p) in px.chunks_mut(4).enumerate() {
                p.copy_from_slice(&[f * 20, (i % 64) as u8 * 4, 128, 255]);
            }
            let img = ltv_image { width: 64, height: 48, stride: 64 * 4, format: LTV_PIXEL_RGBA8, data: px.as_mut_ptr() as *mut c_void };
            if (sink.video_write.unwrap())(sink.ctx, &img) != LTV_OK {
                return LTV_ERROR;
            }
        }
        (sink.audio_begin.unwrap())(sink.ctx, 8000, 2);
        let s: Vec<f32> = (0..8000).flat_map(|i| { let v = (i as f32 * 440.0 * std::f32::consts::TAU / 8000.0).sin() * 0.5; [v, v] }).collect();
        (sink.audio_write.unwrap())(sink.ctx, s.as_ptr(), 8000)
    }
}

struct FP([ltv_param_desc; 3]);
unsafe impl Sync for FP {}
static FILE_PARAMS: FP = FP([
    ltv_param_desc { struct_size: std::mem::size_of::<ltv_param_desc>() as u32, id: c"count".as_ptr(), name: c"曲の数".as_ptr(), ty: LTV_PARAM_INT, min_value: 0.0, max_value: 10.0, default_value: 2.0, choices: std::ptr::null(), choice_count: 0, default_text: std::ptr::null(), unit: std::ptr::null() },
    ltv_param_desc { struct_size: std::mem::size_of::<ltv_param_desc>() as u32, id: c"prefix".as_ptr(), name: c"名前".as_ptr(), ty: LTV_PARAM_TEXT, min_value: 0.0, max_value: 0.0, default_value: 0.0, choices: std::ptr::null(), choice_count: 0, default_text: c"song".as_ptr(), unit: std::ptr::null() },
    ltv_param_desc { struct_size: std::mem::size_of::<ltv_param_desc>() as u32, id: c"rate".as_ptr(), name: c"周波数".as_ptr(), ty: LTV_PARAM_INT, min_value: 8000.0, max_value: 48000.0, default_value: 8000.0, choices: std::ptr::null(), choice_count: 0, default_text: std::ptr::null(), unit: c"Hz".as_ptr() },
]);
static API: ltv_media_import = ltv_media_import {
    struct_size: std::mem::size_of::<ltv_media_import>() as u32,
    extensions: c"fake".as_ptr(),
    probe: Some(probe),
    convert: Some(convert),
    file_params: &FILE_PARAMS.0 as *const [ltv_param_desc; 3] as *const ltv_param_desc,
    file_param_count: 3,
    list_items: Some(list_items),
};

struct D(ltv_plugin_desc);
unsafe impl Sync for D {}
static DESC: D = D(ltv_plugin_desc {
    struct_size: std::mem::size_of::<ltv_plugin_desc>() as u32,
    kind: LTV_KIND_MEDIA_IMPORT,
    id: c"test.fake_import".as_ptr(),
    name: c"偽の読み込み".as_ptr(),
    vendor: c"test".as_ptr(),
    version: c"1.0".as_ptr(),
    description: std::ptr::null(),
    params: std::ptr::null(),
    param_count: 0,
    api: &API as *const ltv_media_import as *const c_void,
});
struct P([*const ltv_plugin_desc; 1]);
unsafe impl Sync for P {}
static PTRS: P = P([&DESC.0]);
struct L(ltv_plugin_list);
unsafe impl Sync for L {}
static LIST: L = L(ltv_plugin_list { struct_size: std::mem::size_of::<ltv_plugin_list>() as u32, api_major: LTV_API_MAJOR, api_minor: LTV_API_MINOR, plugins: &PTRS.0 as *const [*const ltv_plugin_desc; 1] as *const *const ltv_plugin_desc, count: 1, language: std::ptr::null(), translate: None });

unsafe extern "C" fn entry(_h: *const ltv_host) -> *const ltv_plugin_list {
    &LIST.0
}

fn probe_streams(ffprobe: &Path, f: &Path) -> String {
    let o = std::process::Command::new(ffprobe).args(["-v", "error", "-show_entries", "stream=codec_type,codec_name,width,height,sample_rate,channels", "-of", "csv=p=0"]).arg(f).output().unwrap();
    String::from_utf8_lossy(&o.stdout).into_owned()
}

#[test]
fn media_import_builds_intermediate() {
    let Some((ff, fp)) = ffmpeg_and_probe() else { return };
    let fake = Path::new("C:/fake/fake_import.ltvplugin");
    ltv::register_entry(fake, entry).unwrap();
    let infos = ltv::inspect(fake).unwrap();
    assert_eq!(infos[0].kind, lemonteavideo_plugin::Kind::MediaImport);
    assert_eq!(import::extensions_of(&infos[0]), vec!["fake".to_string()]);
    lemonteavideo_plugin::registry::register(infos.clone());

    let dir = std::env::temp_dir().join(format!("ltv_import_test_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // 読まないファイル (中身が違う・拡張子が違う) はそのまま
    let other = dir.join("other.fake");
    std::fs::write(&other, b"NOPE").unwrap();
    assert!(import::importer_for(&other).is_none());
    assert!(import::importer_for(&dir.join("x.wav")).is_none());

    // 解いた映像と音声 → .mkv (FFV1 + float の PCM)
    let src = dir.join("a.fake");
    std::fs::write(&src, b"FAKE").unwrap();
    let p = import::importer_for(&src).expect("偽のプラグインが読む");
    let cache = dir.join("cache");
    let out = import::convert_in(&cache, &src, &p, &ff, &mut import::NoProgress).unwrap();
    assert_eq!(out.extension().unwrap(), "mkv");
    let s = probe_streams(&fp, &out);
    assert!(s.contains("ffv1,video,64,48"), "{s}");
    assert!(s.contains("pcm_f32le,audio,8000,2"), "{s}");
    let o = import::origin(&out).unwrap();
    assert_eq!(o.plugin, "ltv:test.fake_import");
    assert!(o.original.ends_with("a.fake"));
    // 2 回目は作り直さない (同じ場所)
    let t = std::fs::metadata(&out).unwrap().modified().unwrap();
    let out2 = import::convert_in(&cache, &src, &p, &ff, &mut import::NoProgress).unwrap();
    assert_eq!(out, out2);
    assert_eq!(t, std::fs::metadata(&out2).unwrap().modified().unwrap());
    // 中間ファイルはプラグインで読み直さない
    assert!(import::importer_for(&out).is_none());

    // add_file: 隣の WAV の音声だけ → .mka
    let src2 = dir.join("b.fake");
    std::fs::write(&src2, b"FAKEFILE").unwrap();
    let st = std::process::Command::new(&ff).args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i", "sine=f=440:r=22050:d=1", "-c:a", "pcm_s16le"]).arg(dir.join("b.fake.wav")).status().unwrap();
    assert!(st.success());
    let out3 = import::convert_in(&cache, &src2, &p, &ff, &mut import::NoProgress).unwrap();
    assert_eq!(out3.extension().unwrap(), "mka");
    let s = probe_streams(&fp, &out3);
    assert!(s.contains("pcm_s16le,audio,22050,1"), "{s}");

    // add_file: MKV にそのまま入らない映像 (圧縮していない RGB の AVI) → 1 画素も変えずに FFV1 に。音声はそのまま
    let src5 = dir.join("d.fake");
    std::fs::write(&src5, b"FAKERAW").unwrap();
    let raw = dir.join("d.fake.avi");
    let st = std::process::Command::new(&ff)
        .args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i", "testsrc=s=34x26:r=10:d=1", "-f", "lavfi", "-i", "sine=f=440:r=22050:d=1", "-c:v", "rawvideo", "-pix_fmt", "bgr24", "-c:a", "pcm_s16le"])
        .arg(&raw)
        .status()
        .unwrap();
    assert!(st.success());
    let out5 = import::convert_in(&cache, &src5, &p, &ff, &mut import::NoProgress).unwrap();
    let s = probe_streams(&fp, &out5);
    assert!(s.contains("ffv1,video,34,26") && s.contains("pcm_s16le,audio,22050,1"), "{s}");
    let pixels = |f: &Path| std::process::Command::new(&ff).args(["-v", "error", "-i"]).arg(f).args(["-map", "0:v", "-pix_fmt", "rgb24", "-f", "rawvideo", "-"]).output().unwrap().stdout;
    let (a, b) = (pixels(&raw), pixels(&out5));
    assert_eq!((a.len(), a == b), (34 * 26 * 3 * 10, true));

    // 静止画: PNG を 1 つだけ映像として add_file → そのまま .png の中間ファイル (動画にしない)
    let src4 = dir.join("c.fake");
    std::fs::write(&src4, b"FAKEPNG").unwrap();
    let st = std::process::Command::new(&ff).args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i", "color=red:s=16x8", "-frames:v", "1"]).arg(dir.join("c.fake.png")).status().unwrap();
    assert!(st.success());
    let out4 = import::convert_in(&cache, &src4, &p, &ff, &mut import::NoProgress).unwrap();
    assert_eq!(out4.file_name().unwrap(), "c.fake.png");
    assert_eq!(std::fs::read(&out4).unwrap(), std::fs::read(dir.join("c.fake.png")).unwrap());
    assert!(import::is_converted(&out4));
    assert_eq!(import::convert_in(&cache, &src4, &p, &ff, &mut import::NoProgress).unwrap(), out4);

    // 中間ファイルを素材にすると、元のファイルとプラグインが残る。中間ファイルがなくなったら、元のファイルから作り直す
    use lemonteavideo_core::command::{Command, Editor};
    let mut ed = Editor::new(lemonteavideo_core::Project::new("t", Default::default()));
    let id = ed.apply(Command::AddMedia { path: out.to_string_lossy().into_owned(), info: None, proxy: None, fingerprint: None }).unwrap().created[0].clone();
    let mut proj = ed.project.clone();
    let m = proj.media.iter().find(|m| m.id == id).unwrap();
    assert_eq!(lemonteavideo_core::io::imported_original(m).as_deref(), Some(src.as_path()));
    let cache2 = dir.join("cache2");
    // 別の PC: 中間ファイルの場所にない
    proj.media[0].path = cache2.join("gone.mkv").to_string_lossy().into_owned();
    let notes = import::restore_missing_in(&cache2, &mut proj, &ff, &mut import::NoProgress, &mut |_, _, _| {});
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(std::path::Path::new(&proj.media[0].path).is_file(), "{notes:?}");
    assert!(proj.media[0].path.starts_with(&*cache2.to_string_lossy()));
    // 保存・読み込みで元のファイルの記録が残る (相対パスも)
    let pf = dir.join("p.ltvproj");
    lemonteavideo_core::io::save(&mut proj, &pf).unwrap();
    let (back, _) = lemonteavideo_core::io::load(&pf).unwrap();
    assert_eq!(lemonteavideo_core::io::imported_original(&back.media[0]).as_deref(), Some(src.as_path()));
    assert!(back.media[0].extra["imported_from"]["relative_original"].as_str().is_some_and(|r| r.ends_with("a.fake")));

    // 1.4: 値を聞くもの (曲の一覧)
    assert_eq!(infos[0].file_params.len(), 3);
    assert!(import::has_items(&infos[0]));
    let lst = dir.join("c.fake");
    std::fs::write(&lst, b"FAKELIST").unwrap();
    let (pl, c) = import::claim(&lst).unwrap();
    assert_eq!(c, import::Claim::Ask);
    let mut v = import::default_values(&pl);
    assert_eq!(v.params["count"], 2.0);
    assert_eq!(v.text["prefix"], "song");
    v.params.insert("count".into(), 3.0);
    v.text.insert("prefix".into(), "曲".into());
    let items = import::list_items(&pl, &lst, &v).unwrap();
    assert_eq!(items.iter().map(|i| i.name.as_str()).collect::<Vec<_>>(), ["曲1", "曲2", "曲3"]);
    // 2 曲目と 3 曲目だけ → 素材が 2 つ (名前は曲の名前)
    let req = import::Request { file: lst.clone(), plugin: pl.clone(), values: v.clone(), items: items[1..].to_vec() };
    let outs = import::run_request_in(&cache, &req, &ff, &mut import::NoProgress).unwrap().files;
    assert_eq!(outs.len(), 2);
    assert_eq!(outs[0].file_name().unwrap(), "曲2.mka");
    assert!(probe_streams(&fp, &outs[1]).contains("pcm_f32le,audio,8000,1"));
    let o = import::origin(&outs[1]).unwrap();
    assert_eq!(o.item.as_ref().map(|i| i.id.as_str()), Some("3"));
    assert_eq!(o.values.as_ref().map(|x| x.params["count"]), Some(3.0));
    // FFmpeg で読めないときだけ読むもの: 読めるなら使わない、読めないなら値で変換
    let raw = dir.join("d.raw.fake");
    std::fs::write(&raw, [1u8, 2]).unwrap();
    assert_eq!(import::claim(&raw).map(|x| x.1), Some(import::Claim::Fallback));
    assert!(import::importer_for(&raw).is_none());
    assert_eq!(import::prepare(&raw, &ff, &|_| true).unwrap().files, vec![raw.clone()]);
    let mut rv = import::FileValues::default();
    rv.params.insert("rate".into(), 16000.0);
    let r2 = import::Request { file: raw.clone(), plugin: pl.clone(), values: rv, items: Vec::new() };
    let o2 = import::run_request_in(&cache, &r2, &ff, &mut import::NoProgress).unwrap().files;
    assert!(probe_streams(&fp, &o2[0]).contains("pcm_f32le,audio,16000,1"), "{}", probe_streams(&fp, &o2[0]));
    let _ = std::fs::remove_dir_all(&dir);
}
