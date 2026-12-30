//! このアプリの中での MKV の書き込み（ffmpeg.exe が 1 枚の大きさの上限で書けない 32K 用）が、ffmpeg.exe で書いたものと同じになる。
//! 環境変数で切り替えるので、ほかの試験と別の実行ファイルにする

use lemonteavideo_core::command::{Command, Editor};
use lemonteavideo_core::*;
use lemonteavideo_render::{ExportSpec, export};
use std::path::Path;

/// すべてのストリームのパケット（時刻・大きさ・中身のハッシュ）
fn packets(ffmpeg: &Path, f: &Path) -> String {
    let o = std::process::Command::new(ffmpeg).args(["-v", "error", "-i"]).arg(f).args(["-map", "0", "-c", "copy", "-f", "framemd5", "-"]).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8_lossy(&o.stdout).lines().filter(|l| !l.starts_with("#software")).collect::<Vec<_>>().join("\n")
}

/// 全体を書き出して、エンコーダーについての結果の文を返す
fn run_export(p: &Project, timeline: &str, out: &Path, ff: &Path, args: &[String]) -> String {
    let spec = ExportSpec {
        timeline_id: timeline.into(),
        output: out.into(),
        ffmpeg: ff.into(),
        encoder_args: args.to_vec(),
        range: None,
        size: None,
        use_proxy: false,
        decode: lemonteavideo_media::vram::DecodeMode::Cpu,
        cancel: None,
        chroma: None,
        bit_depth: None,
        chapters: false,
        gpu: None,
        frame_rate: None,
        sdr: false,
        alpha: Default::default(),
    };
    export(p, &spec, |_| {}).unwrap().encoder_note.unwrap_or_default()
}

#[test]
fn app_mux_matches_ffmpeg() {
    let ff = lemonteavideo_media::builder::find_ffmpeg();
    let args: Vec<String> = ["-c:v", "hevc_nvenc", "-preset", "p4", "-b:v", "5M", "-g", "15", "-c:a", "pcm_s16le"].map(String::from).to_vec();
    if !ff.exists() || !lemonteavideo_render::presets::encoder_works(&ff, &args, 640, 384, "yuv420p") {
        eprintln!("ffmpeg か NVENC がないので飛ばす");
        return;
    }
    let st = SequenceSettings { width: 1280, height: 768, frame_rate: Rational::integer(30), ..Default::default() };
    let mut ed = Editor::new(Project::new("t", st.clone()));
    let s = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: Some(st.clone()) }).unwrap().created[0].clone();
    let v = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Video, name: "V1".into() }).unwrap().created[0].clone();
    for (i, t) in ["帯", "タイル"].iter().enumerate() {
        let source = ClipSource::Text { text: t.to_string(), style: Default::default() };
        ed.apply(Command::AddClip { timeline_id: s.clone(), track_id: v.clone(), source, start: Rational::new(i as i64, 2), source_in: Rational::ZERO, duration: Rational::new(1, 2), link: None }).unwrap();
    }
    let d = std::env::temp_dir().join(format!("ltv_tile_mux_{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    // SAFETY: この実行ファイルの試験はこれ 1 つで、書き出しを始める前に変える
    unsafe { std::env::set_var("LEMONTEAVIDEO_EXPORT_TILES", "2x2") };
    let run = |name: &str| {
        run_export(&ed.project, &s, &d.join(name), &ff, &args);
        let left: Vec<_> = std::fs::read_dir(&d).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).filter(|n| !n.ends_with(".mkv")).collect();
        assert!(left.is_empty(), "一時ファイルが残っている: {left:?}");
        packets(&ff, &d.join(name))
    };
    let a = run("ffmpeg.mkv");
    // SAFETY: 前の書き出しは終わっている
    unsafe { std::env::set_var("LEMONTEAVIDEO_TILE_MUX", "app") };
    let b = run("app.mkv");
    assert!(a.lines().filter(|l| l.starts_with("0,")).count() == 30, "{a}");
    assert!(a.lines().any(|l| l.starts_with("1,")), "音声がない: {a}");
    assert_eq!(a, b);

    // HDR (PQ): どちらの書き方でも、つないだ HEVC のフレーム (SEI) と入れ物の両方から、マスタリングの情報が読める
    let want = HdrMastering { primaries: MasteringPrimaries::Bt2020, max_nits: 4000.0, min_nits: 0.005, max_cll: 1000, max_fall: 400 };
    ed.project.sequences.iter_mut().find(|t| t.id == s).unwrap().settings = SequenceSettings { color_space: ColorSpace::Bt2020Pq, bit_depth: BitDepth::Ten, hdr_mastering: Some(want), ..st };
    for (name, mux) in [("hdr_app.mkv", Some("app")), ("hdr_ffmpeg.mkv", None)] {
        // SAFETY: 前の書き出しは終わっている
        unsafe {
            match mux {
                Some(m) => std::env::set_var("LEMONTEAVIDEO_TILE_MUX", m),
                None => std::env::remove_var("LEMONTEAVIDEO_TILE_MUX"),
            }
        }
        let note = run_export(&ed.project, &s, &d.join(name), &ff, &args);
        assert!(note.contains("1 本の HEVC"), "{note}");
        let v = lemonteavideo_media::probe::probe(&d.join(name)).unwrap().video.unwrap();
        let h = v.hdr.unwrap_or_else(|| panic!("{name}: マスタリングの情報がない"));
        assert_eq!((h.primaries, h.max_cll, h.max_fall), (want.primaries, want.max_cll, want.max_fall), "{name}");
        assert!((h.max_nits - want.max_nits).abs() < 0.01 && (h.min_nits - want.min_nits).abs() < 1e-4, "{name}: {h:?}");
        let o = std::process::Command::new(ff.with_file_name("ffprobe")).args(["-v", "error", "-select_streams", "v:0", "-read_intervals", "%+#1", "-show_frames"]).arg(d.join(name)).output().unwrap();
        let t = String::from_utf8_lossy(&o.stdout);
        assert!(t.contains("max_luminance=40000000/10000") && t.contains("max_content=1000"), "{name}: {t}");
    }
    let _ = std::fs::remove_dir_all(&d);
}
