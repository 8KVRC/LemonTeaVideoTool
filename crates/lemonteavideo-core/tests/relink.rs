//! 見つからない素材のつなぎ直し: フォルダの中を探す（`relink::search`）・場所を変える命令（`Command::RelinkMedia`）

use lemonteavideo_core::command::{Command, Editor};
use lemonteavideo_core::relink::{Found, Progress, Wanted, search};
use lemonteavideo_core::*;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

struct Tmp(PathBuf);

impl Tmp {
    fn new(name: &str) -> Tmp {
        let d = std::env::temp_dir().join(format!("lemonteavideo-relink-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        Tmp(d)
    }

    fn put(&self, rel: &str, data: &[u8]) -> PathBuf {
        let p = self.0.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, data).unwrap();
        p
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// 前に `was` にあった、中身が `data` の素材（`data` が None なら中身の記録なし）
fn wanted(t: &Tmp, id: &str, was: &str, data: Option<&[u8]>) -> Wanted {
    let fingerprint = data.map(|d| {
        let p = t.put(&format!("_tmp_{id}"), d);
        let f = io::fingerprint(&p).unwrap();
        std::fs::remove_file(p).unwrap();
        f
    });
    Wanted { media_id: id.into(), path: PathBuf::from(kept(was)), fingerprint }
}

/// Windows の絶対パスを、開いたプロジェクトの中での形に（Windows のほかでは、区切りが `/` になっている）
fn kept(p: &str) -> String {
    if cfg!(windows) { p.into() } else { io::from_windows_path(p).unwrap() }
}

fn find(w: &[Wanted], dir: &Path) -> Vec<(String, PathBuf, bool)> {
    search(w, dir, &Progress::default()).into_iter().map(|Found { media_id, path, same }| (media_id, path, same)).collect()
}

#[test]
fn finds_by_content_and_name() {
    let t = Tmp::new("find");
    let moved = t.put("素材/1日目/cam1.mov", b"camera one");
    // 名前を変えたもの・大文字の拡張子
    let renamed = t.put("素材/2日目/B-roll.MOV", b"camera two!");
    // 名前は同じだが別のファイル
    let other = t.put("素材/cam3.mov", b"another take");
    let noinfo = t.put("素材/bgm.WAV", b"music");
    t.put("素材/readme.txt", b"x");
    let w = [
        wanted(&t, "m1", r"D:\rec\1日目\cam1.mov", Some(b"camera one")),
        wanted(&t, "m2", r"D:\rec\2日目\cam2.mov", Some(b"camera two!")),
        wanted(&t, "m3", r"D:\rec\cam3.mov", Some(b"camera three")),
        wanted(&t, "m4", r"D:\rec\BGM.wav", None),
        wanted(&t, "m5", r"D:\rec\nothing.mov", Some(b"gone")),
    ];
    let p = Progress::default();
    let r: Vec<_> = search(&w, &t.0, &p).into_iter().map(|f| (f.media_id, f.path, f.same)).collect();
    assert_eq!(r, vec![("m1".into(), moved, true), ("m2".into(), renamed, true), ("m3".into(), other, false), ("m4".into(), noinfo, false)]);
    assert_eq!((p.folders.load(Ordering::Relaxed), p.files.load(Ordering::Relaxed)), (4, 5));
    // 中止したら、途中までのものも返さない
    let p = Progress::default();
    p.cancel.store(true, Ordering::Relaxed);
    assert!(search(&w, &t.0, &p).is_empty());
    // ないフォルダ
    assert!(find(&w, &t.0.join("ない")).is_empty());
}

/// 中身の印が同じになる別々の音声（長さが同じで頭と終わりが無音のステムなど）の名前が変わっていたら、「中身も同じ」とは言わない。
/// 何本もの素材に、同じファイルを当てない
#[test]
fn look_alikes_are_not_called_the_same() {
    let t = Tmp::new("stems");
    let stem = |v: u8| {
        let mut d = vec![0u8; 5 << 20];
        d[5 << 19] = v;
        d
    };
    let (vocal, chorus) = (stem(1), stem(2));
    let a = t.put("stems/01_chorus.wav", &chorus);
    let b = t.put("stems/02_vocal.wav", &vocal);
    let w = [wanted(&t, "m1", r"D:\mix\vocal.wav", Some(&vocal)), wanted(&t, "m2", r"D:\mix\chorus.wav", Some(&chorus))];
    let mut r = find(&w, &t.0);
    assert!(r.iter().all(|x| !x.2), "{r:?}");
    r.sort_by(|x, y| x.1.cmp(&y.1));
    assert_eq!(r.iter().map(|x| x.1.clone()).collect::<Vec<_>>(), [a, b]);
    // 名前が同じなら、そのファイル
    let c = t.put("stems/vocal.wav", &vocal);
    assert_eq!(find(&w[..1], &t.0), [("m1".to_string(), c, true)]);
}

/// 同じ中身のファイルがいくつもあれば、名前 → 前の場所と近い並び → 浅いもの。カメラが付ける同じ名前のファイルを取り違えない
#[test]
fn picks_the_closest_copy() {
    let t = Tmp::new("closest");
    let same = b"the same clip";
    t.put("a_copy/clip (1).mov", same);
    t.put("backup/day2/clip.mov", same);
    let near = t.put("backup/day1/clip.mov", same);
    t.put("clip.mov", same);
    let w = [wanted(&t, "m1", r"D:\rec\day1\clip.mov", Some(same))];
    assert_eq!(find(&w, &t.0), vec![("m1".into(), near, true)]);
    // 前の場所の手がかりがなければ浅いもの
    let w = [wanted(&t, "m1", r"D:\x\clip.mov", Some(same))];
    assert_eq!(find(&w, &t.0), vec![("m1".into(), t.0.join("clip.mov"), true)]);

    let t = Tmp::new("same-name");
    let (a, b) = (t.put("card A/00001.MTS", b"AAAA"), t.put("card B/00001.MTS", b"BBBB"));
    let w = [wanted(&t, "m1", r"E:\card B\00001.MTS", Some(b"BBBB")), wanted(&t, "m2", r"E:\card A\00001.MTS", Some(b"AAAA"))];
    assert_eq!(find(&w, &t.0), vec![("m1".into(), b.clone(), true), ("m2".into(), a.clone(), true)]);
    // 中身の記録がなくても、フォルダの名前で分け、同じファイルを 2 つの素材に当てない
    let w = [wanted(&t, "m1", r"E:\card B\00001.MTS", None), wanted(&t, "m2", r"E:\card A\00001.MTS", None), wanted(&t, "m3", r"E:\card C\00001.MTS", None)];
    assert_eq!(find(&w, &t.0), vec![("m1".into(), b, false), ("m2".into(), a, false)]);
}

/// 自分の上のフォルダを指すジャンクションがあっても、回り続けない
#[test]
#[cfg(windows)]
fn does_not_follow_junctions() {
    let t = Tmp::new("junction");
    let f = t.put("in/clip.mov", b"clip");
    let link = t.0.join("in").join("loop");
    let ok = std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(&link).arg(&t.0).output().is_ok_and(|o| o.status.success());
    let p = Progress::default();
    let r = search(&[wanted(&t, "m1", r"D:\clip.mov", Some(b"clip"))], &t.0, &p);
    let folders = p.folders.load(Ordering::Relaxed);
    if ok {
        // リンクだけを消す（リンクの先は消さない）
        std::fs::remove_dir(&link).unwrap();
    }
    assert_eq!((r.len(), &r[0].path, folders), (1, &f, 2));
}

fn video(stream: u32) -> VideoInfo {
    VideoInfo {
        stream_index: stream,
        audio_streams: Vec::new(),
        codec: "hevc".into(),
        width: 1920,
        height: 1080,
        frame_rate: Rational::integer(60),
        pix_fmt: "yuv420p".into(),
        vfr_suspected: false,
        alpha: None,
        still: false,
        color_space: None,
        scan: None,
        sample_aspect: None,
        hdr: None,
        vr: Default::default(), turn: Default::default(), fill: None,
    }
}

/// 映像が `v` 番、音声が `a` 番のファイル
fn info(v: Option<u32>, a: &[u32]) -> MediaInfo {
    MediaInfo {
        video_tracks: Vec::new(),
        duration: Rational::integer(10),
        video: v.map(video),
        audio: a.iter().map(|&s| AudioInfo { stream_index: s, codec: "aac".into(), channels: 2, sample_rate: 48000, title: None }).collect(),
    }
}

fn relink(id: &str, path: &str, info: Option<MediaInfo>) -> Command {
    Command::RelinkMedia { media_id: id.into(), path: path.into(), info, fingerprint: None, proxy: None, clear_proxy: false }
}

/// 映像と 2 本目の音声を置いたタイムライン
fn project() -> (Editor, String, String) {
    let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
    let px = ProxyRef { path: kept(r"D:\rec\Proxies\cam1_Proxy.mkv"), relative_path: None, home_path: None, origin: ProxyOrigin::Auto, source_fx: None, alpha: None };
    let m = ed.apply(Command::AddMedia { path: kept(r"D:\rec\cam1.mov"), info: Some(info(Some(0), &[1, 2])), proxy: Some(px), fingerprint: None }).unwrap().created[0].clone();
    let s = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: None }).unwrap().created[0].clone();
    for (kind, stream) in [(TrackKind::Video, None), (TrackKind::Audio, Some(2))] {
        let t = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind, name: "T".into() }).unwrap().created[0].clone();
        let source = ClipSource::Media { media_id: m.clone(), stream_index: stream };
        ed.apply(Command::AddClip { timeline_id: s.clone(), track_id: t, source, start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::integer(5), link: None }).unwrap();
    }
    (ed, m, s)
}

fn audio_stream(ed: &Editor, s: &str) -> Option<u32> {
    let t = ed.project.sequence(s).unwrap().tracks.iter().find(|t| t.kind == TrackKind::Audio).unwrap();
    match &t.clips[0].source {
        ClipSource::Media { stream_index, .. } => *stream_index,
        _ => None,
    }
}

#[test]
fn moves_the_file_and_keeps_the_rest() {
    let (mut ed, m, s) = project();
    let before = ed.project.clone();
    ed.apply(relink(&m, r"E:\new\cam1.mov", None)).unwrap();
    let now = ed.project.media(&m).unwrap();
    assert_eq!((now.path.as_str(), &now.relative_path, &now.home_path), (r"E:\new\cam1.mov", &None, &None));
    // 情報・プロキシ・クリップはそのまま
    assert_eq!((&now.info, &now.proxy), (&before.media[0].info, &before.media[0].proxy));
    assert_eq!(ed.project.sequences, before.sequences);
    assert!(ed.undo());
    assert_eq!(ed.project.media, before.media);
    // 同じ場所なら、元に戻す履歴を増やさない
    let n = ed.revision;
    assert!(ed.apply(relink(&m, &kept(r"D:\rec\cam1.mov"), None)).unwrap().unchanged);
    assert_eq!(ed.revision, n);
    // プロキシを外す・替える
    ed.apply(Command::RelinkMedia { media_id: m.clone(), path: r"E:\b.mov".into(), info: None, fingerprint: None, proxy: None, clear_proxy: true }).unwrap();
    assert!(ed.project.media(&m).unwrap().proxy.is_none());
    assert!(ed.apply(relink("m999", r"E:\b.mov", None)).is_err() && ed.apply(relink(&m, " ", None)).is_err());
    assert_eq!(audio_stream(&ed, &s), Some(2));
}

/// ストリームの並びの違うファイル: クリップは「2 本目の音声」のまま。足りない・種類の違うものは断って、何も変えない
#[test]
fn follows_the_streams_by_order() {
    let (mut ed, m, s) = project();
    // 音声が先に並ぶファイル
    ed.apply(relink(&m, r"E:\cam1.mkv", Some(info(Some(5), &[3, 4])))).unwrap();
    assert_eq!(audio_stream(&ed, &s), Some(4));
    assert_eq!(ed.project.media(&m).unwrap().main_video_stream(), Some(5));
    let before = ed.project.clone();
    for (bad, why) in [(info(Some(0), &[1]), "2 本目の音声"), (info(None, &[1, 2]), "種類"), (MediaInfo { video: Some(VideoInfo { still: true, ..video(0) }), ..info(None, &[1, 2]) }, "種類")] {
        let e = ed.apply(relink(&m, r"E:\x.mov", Some(bad))).unwrap_err().to_string();
        assert!(e.contains(why), "{e}");
        assert_eq!(ed.project.media, before.media);
        assert_eq!(ed.project.sequences, before.sequences);
    }
}

/// 保存して開き直しても、選んだ場所のまま。協力者とやり取りしているプロジェクトでは、もとの PC で元の場所へ戻れるように残す
#[test]
fn stays_after_reopening() {
    let t = Tmp::new("reopen");
    let (old, new) = (t.0.join("old").join("a.wav"), t.put("new/a.wav", b"a"));
    let s = |p: &Path| p.to_string_lossy().into_owned();
    let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
    let m = ed.apply(Command::AddMedia { path: s(&old), info: Some(info(None, &[0])), proxy: None, fingerprint: None }).unwrap().created[0].clone();
    ed.apply(relink(&m, &s(&new), None)).unwrap();
    let file = t.0.join("p.ltvproj");
    io::save(&mut ed.project.clone(), &file).unwrap();
    // 前の場所に別のファイルができても、そちらへは戻らない
    t.put("old/a.wav", b"another file");
    let (p, _) = io::load(&file).unwrap();
    assert_eq!((p.media[0].path.clone(), &p.media[0].home_path, p.media[0].relative_path.as_deref()), (s(&new), &None, Some("new/a.wav")));

    ed.project.collaboration = Some(Default::default());
    let home = |ed: &Editor| ed.project.media(&m).unwrap().home_path.clone();
    // 前のファイルがまだあるのに変えたものは、残さない（残すと、開き直したときに前のファイルへ戻る）
    let mut again = Editor::new(ed.project.clone());
    let next = t.put("new/b.wav", b"b");
    again.apply(relink(&m, &s(&next), None)).unwrap();
    assert_eq!(home(&again), None);
    let file = t.0.join("q.ltvproj");
    io::save(&mut again.project.clone(), &file).unwrap();
    assert_eq!(io::load(&file).unwrap().0.media[0].path, s(&next));
    // 移したとき（前のファイルがない）
    std::fs::remove_file(&new).unwrap();
    ed.apply(relink(&m, r"X:\1\a.wav", None)).unwrap();
    // 何度変えても、残すのは最初の場所。そこへ戻したら消す
    ed.apply(relink(&m, r"X:\2\a.wav", None)).unwrap();
    assert_eq!(home(&ed), Some(s(&new)));
    ed.apply(relink(&m, &s(&new), None)).unwrap();
    assert_eq!(home(&ed), None);
}

/// 協力者が、渡された素材を中身の違うファイルに差し替えて返すと、差し替えたファイルが入る（元の素材に戻らない）。移しただけの素材は入れない
#[test]
fn replaced_media_are_given_back() {
    let t = Tmp::new("replace");
    let s = |p: &Path| p.to_string_lossy().into_owned();
    let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
    let mut ids = Vec::new();
    for n in ["a.wav", "b.wav"] {
        let p = t.put(&format!("home/{n}"), n.as_bytes());
        ids.push(ed.apply(Command::AddMedia { path: s(&p), info: Some(info(None, &[0])), proxy: None, fingerprint: io::fingerprint(&p).ok() }).unwrap().created[0].clone());
    }
    let mut q = ed.project.clone();
    q.collaboration = Some(lemonteavideo_core::Collaboration { media: ids.clone(), ..Default::default() });
    for (k, n) in ["a.wav", "b.wav"].iter().enumerate() {
        q.media[k].home_path = Some(format!(r"H:\素材\{n}"));
    }
    let mut c = Editor::new(q);
    // a は別の中身に差し替え、b は同じ中身のまま別の場所へ
    let better = t.put("work/a_整音.wav", b"mastered");
    let moved = t.put("work/b.wav", b"b.wav");
    let to = |id: &str, p: &Path, info: Option<MediaInfo>| match relink(id, &s(p), info) {
        Command::RelinkMedia { media_id, path, info, proxy, clear_proxy, .. } => Command::RelinkMedia { media_id, path, info, proxy, clear_proxy, fingerprint: io::fingerprint(p).ok() },
        x => x,
    };
    c.apply(to(&ids[0], &better, Some(info(None, &[0])))).unwrap();
    c.apply(to(&ids[1], &moved, None)).unwrap();
    assert_eq!((c.project.media[0].home_path.as_deref(), c.project.media[1].home_path.as_deref()), (None, Some(r"H:\素材\b.wav")));
    let b = lemonteavideo_core::collab::give_back(&c.project).unwrap();
    let names: Vec<String> = b.files.iter().map(|f| f.src.file_name().unwrap().to_string_lossy().into_owned()).collect();
    assert_eq!(names, ["a_整音.wav"]);
    assert!(b.project.media[0].relative_path.as_deref().is_some_and(|p| p.starts_with("Added/")) && b.project.media[0].extra.is_empty());
}

/// 開いたときに知らせる素材: 元のファイルが見つからないもの。協力者に渡した、素材本体のない環境（渡された場所のプロキシで編集する）のものは除く
#[test]
fn lost_media_except_for_collaborators() {
    let t = Tmp::new("lost");
    let (rec, away) = (t.0.join("rec"), t.0.join("見えない"));
    let media = |rel: &str, proxy: Option<&str>| Command::AddMedia {
        path: t.put(rel, rel.as_bytes()).to_string_lossy().into_owned(),
        info: None,
        proxy: proxy.map(|x| ProxyRef { path: t.put(x, b"proxy").to_string_lossy().into_owned(), relative_path: None, home_path: None, origin: ProxyOrigin::Auto, source_fx: None, alpha: None }),
        fingerprint: None,
    };
    let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
    ed.apply(media("rec/a.mov", Some("rec/Proxies/a_Proxy.mkv"))).unwrap();
    ed.apply(media("rec/b.wav", None)).unwrap();
    let p = ed.project;
    let lost = |p: &Project| lemonteavideo_core::relink::lost(p, &|f| Path::new(f).exists()).iter().map(|m| m.id.clone()).collect::<Vec<_>>();
    let ids: Vec<String> = p.media.iter().map(|m| m.id.clone()).collect();
    assert!(lost(&p).is_empty());

    // 協力者の PC (元の PC のファイルは見えない): プロキシは渡されたフォルダの中、本体はない → 知らせない
    let out = t.0.join("渡した");
    collab::write_folder(&collab::handover(&p, false), "p.ltvproj", &out, &mut |_| true).unwrap();
    std::fs::rename(&rec, &away).unwrap();
    let (q, _) = io::load(&out.join("p.ltvproj")).unwrap();
    assert!(!Path::new(&q.media[0].path).exists() && Path::new(&q.media[0].proxy.as_ref().unwrap().path).starts_with(&out));
    assert!(lost(&q).is_empty(), "{:?}", lost(&q));
    // 渡されたプロキシ・音声もなくなっていれば知らせる
    std::fs::rename(out.join("Proxies"), t.0.join("Proxies")).unwrap();
    std::fs::remove_dir_all(out.join("Media")).unwrap();
    let (q, _) = io::load(&out.join("p.ltvproj")).unwrap();
    assert_eq!(lost(&q), ids);

    // 元の PC で素材だけを移した（プロキシは元の場所のまま）: 知らせる。協力者とやり取りしたプロジェクトでも
    std::fs::rename(&away, &rec).unwrap();
    std::fs::rename(rec.join("a.mov"), t.0.join("a.mov")).unwrap();
    assert_eq!(lost(&p), ids[..1]);
    assert_eq!(lost(&Project { collaboration: q.collaboration.clone(), ..p.clone() }), ids[..1]);
}
