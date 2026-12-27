//! 見つからない素材のつなぎ直し（再リンク）。
//!
//! - `lost`: プロジェクトを開いたときに知らせる、見つからない素材
//! - `search`: 移った先のファイルを、フォルダの中（下のフォルダも）からまとめて探す。名前と中身（素材の指紋 `Fingerprint`。
//!   大きさと、頭と終わりの 1 MiB）で比べるので、名前が変わっていても見つけ、名前が同じ別のファイルは取り違えない
//! - `apply`: 素材のファイルの場所を変える（`Command::RelinkMedia`）。クリップ・同期・文字起こしは、素材の ID で指しているのでそのまま
//!
//! 新しいファイルを調べて（情報・プロキシ）命令を作るのは `lemonteavideo_media::relink`。

use crate::project::{ClipSource, Fingerprint, Media, MediaInfo, Project, ProxyRef};
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// 元のファイルが見つからない素材。協力者に渡した、素材本体のない環境の素材は入れない（渡された場所のプロキシで編集するもので、
/// 元のファイルはないのがふつう）。プロキシが元の PC の場所のまま見つかるもの（元の PC で素材だけ移した）と、プロキシもないものは入れる
pub fn lost<'a>(p: &'a Project, exists: &dyn Fn(&str) -> bool) -> Vec<&'a Media> {
    // 渡された場所のプロキシ: 開いたときに、もとの場所と違う所で見つけたもの（`io::resolve_media_paths` が `home_path` を残す）
    let handed = |m: &Media| p.collaboration.is_some() && m.proxy.as_ref().is_some_and(|px| px.home_path.is_some() && exists(&px.path));
    p.media.iter().filter(|m| !exists(&m.path) && !handed(m)).collect()
}

/// 探す素材
#[derive(Clone, Debug)]
pub struct Wanted {
    pub media_id: String,
    /// 前の場所（素材の読み込みのプラグインで変換した素材は、変換する前の元のファイル）
    pub path: PathBuf,
    /// 前の中身（None なら名前だけで探す）
    pub fingerprint: Option<Fingerprint>,
}

impl Wanted {
    pub fn of(m: &Media) -> Wanted {
        match crate::io::imported_original(m) {
            // 記録してある指紋は、変換した中間ファイルのもの
            Some(path) => Wanted { media_id: m.id.clone(), path, fingerprint: None },
            None => Wanted { media_id: m.id.clone(), path: PathBuf::from(&m.path), fingerprint: m.fingerprint.clone() },
        }
    }
}

/// 見つけたファイル
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub media_id: String,
    pub path: PathBuf,
    /// 中身も同じ（指紋が同じ）。false は名前だけ同じで、別のファイルかもしれない
    pub same: bool,
}

/// 進み具合と中止（探すスレッドと画面で共有する）
#[derive(Default, Debug)]
pub struct Progress {
    pub folders: AtomicU64,
    pub files: AtomicU64,
    pub cancel: AtomicBool,
}

impl Progress {
    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
}

/// 候補のファイル
struct Candidate {
    path: PathBuf,
    size: u64,
    /// 名前（大文字・小文字は問わない）が同じ
    named: bool,
}

/// `dir` の中（下のフォルダも）から、`wanted` の移った先を探す。見つかったものだけを `wanted` の順に返す（中止したら空）。
/// 中身が同じものがいくつもあれば、名前が同じもの → 前の場所と近い並びのもの（`shared_parents`）→ 浅いものの順に選ぶ。
/// 中身が同じものがなければ、名前が同じファイルを `same: false` で返す
pub fn search(wanted: &[Wanted], dir: &Path, progress: &Progress) -> Vec<Found> {
    let lower = |p: &Path| p.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    let mut by_name: HashMap<String, Vec<usize>> = HashMap::new();
    let mut by_size: HashMap<u64, Vec<usize>> = HashMap::new();
    for (i, w) in wanted.iter().enumerate() {
        by_name.entry(lower(&w.path)).or_default().push(i);
        if let Some(f) = &w.fingerprint {
            by_size.entry(f.size).or_default().push(i);
        }
    }
    let mut found: Vec<Vec<Candidate>> = wanted.iter().map(|_| Vec::new()).collect();
    walk(dir, progress, &mut |path, size| {
        let named = by_name.get(&lower(&path)).map(|v| v.as_slice()).unwrap_or_default();
        for &i in named {
            found[i].push(Candidate { path: path.clone(), size, named: true });
        }
        for &i in by_size.get(&size).into_iter().flatten().filter(|i| !named.contains(i)) {
            found[i].push(Candidate { path: path.clone(), size, named: false });
        }
    });
    for (w, c) in wanted.iter().zip(&mut found) {
        c.sort_by_cached_key(|c| (!c.named, Reverse(shared_parents(&w.path, &c.path)), c.path.components().count(), c.path.clone()));
    }
    // 中身が同じもの（同じファイルは 1 回だけ読む）
    let mut prints: HashMap<PathBuf, Option<Fingerprint>> = HashMap::new();
    let mut out: Vec<Option<Found>> = wanted.iter().map(|_| None).collect();
    let mut taken: HashSet<PathBuf> = HashSet::new();
    for (i, w) in wanted.iter().enumerate() {
        let Some(want) = &w.fingerprint else { continue };
        let mut hits: Vec<&Candidate> = Vec::new();
        for c in found[i].iter().filter(|c| c.size == want.size) {
            if progress.cancelled() {
                return Vec::new();
            }
            if prints.entry(c.path.clone()).or_insert_with(|| crate::io::fingerprint(&c.path).ok()).as_ref() == Some(want) {
                hits.push(c);
                // 名前も同じなら、これに決まり（同じ名前のものが先に並んでいる）
                if c.named {
                    break;
                }
            }
        }
        // 中身の印は、大きさと頭・終わりだけで作る。長さが同じで頭と終わりが無音の音声（同じ曲のステムなど）は、中身が違っても同じ印になるので、
        // 名前が違い、同じ印のものがほかにもあるときは「中身も同じ」と言わない
        let twins = hits.len() > 1 || wanted.iter().enumerate().any(|(k, o)| k != i && o.fingerprint.as_ref() == Some(want));
        if let Some(c) = hits.iter().find(|c| c.named).or_else(|| hits.iter().find(|c| !twins || !taken.contains(&c.path))) {
            taken.insert(c.path.clone());
            out[i] = Some(Found { media_id: w.media_id.clone(), path: c.path.clone(), same: c.named || !twins });
        }
    }
    // 残りは名前だけ（ほかの素材に当てたファイルは使わない）
    for (i, w) in wanted.iter().enumerate().filter(|(i, _)| out[*i].is_none()).collect::<Vec<_>>() {
        if let Some(c) = found[i].iter().find(|c| c.named && !taken.contains(&c.path)) {
            taken.insert(c.path.clone());
            out[i] = Some(Found { media_id: w.media_id.clone(), path: c.path.clone(), same: false });
        }
    }
    if progress.cancelled() { Vec::new() } else { out.into_iter().flatten().collect() }
}

/// 2 つの場所の、後ろからそろっているフォルダの数（`D:\rec\1日目\cam1.mov` と `E:\控え\1日目\cam1.mov` なら 1）
fn shared_parents(a: &Path, b: &Path) -> usize {
    let dirs = |p: &Path| p.parent().map(|d| d.components().map(|c| c.as_os_str().to_string_lossy().to_lowercase()).collect::<Vec<_>>()).unwrap_or_default();
    dirs(a).iter().rev().zip(dirs(b).iter().rev()).take_while(|(x, y)| x == y).count()
}

/// `dir` の中のファイルを順に（場所と大きさ）。読めないフォルダ・ごみ箱は飛ばし、リンクの先（ジャンクションも）へは入らない
/// （同じ所を回り続けないように）
fn walk(dir: &Path, progress: &Progress, each: &mut dyn FnMut(PathBuf, u64)) {
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        progress.folders.fetch_add(1, Ordering::Relaxed);
        let Ok(entries) = std::fs::read_dir(&d) else { continue };
        for e in entries.flatten() {
            if progress.cancelled() {
                return;
            }
            let Ok(t) = e.file_type() else { continue };
            if t.is_dir() {
                let name = e.file_name();
                if !["$recycle.bin", "system volume information"].contains(&name.to_string_lossy().to_lowercase().as_str()) {
                    stack.push(e.path());
                }
            } else if t.is_file() {
                progress.files.fetch_add(1, Ordering::Relaxed);
                if let Ok(m) = e.metadata() {
                    each(e.path(), m.len());
                }
            }
        }
    }
}

/// 素材の種類
#[derive(PartialEq)]
enum Kind {
    Video,
    Still,
    Audio,
}

fn kind(i: &MediaInfo) -> Kind {
    match &i.video {
        Some(v) if v.still => Kind::Still,
        Some(_) => Kind::Video,
        None => Kind::Audio,
    }
}

/// 同じ種類（動画・静止画・音声）の素材か
pub fn same_kind(a: &MediaInfo, b: &MediaInfo) -> bool {
    kind(a) == kind(b)
}

/// ファイルの映像トラックの番号（並びの順）
fn video_streams(i: &MediaInfo) -> Vec<u32> {
    if i.video_tracks.is_empty() { i.video.iter().map(|v| v.stream_index).collect() } else { i.video_tracks.iter().map(|v| v.stream_index).collect() }
}

/// `at` 番目の素材のファイルを `path` に変える（`Command::RelinkMedia`）。変わった所がなければ false。
/// 新しい情報 `info` があれば素材の情報も替え、クリップ・文字起こしの使うストリームを「何本目の映像・音声か」で新しい番号に合わせる
pub(crate) fn apply(p: &mut Project, at: usize, path: &str, info: Option<&MediaInfo>, fingerprint: Option<&Fingerprint>, proxy: Option<&ProxyRef>, clear_proxy: bool) -> Result<bool, String> {
    if path.trim().is_empty() {
        return Err(tr!("ファイルの場所が空です").into());
    }
    let was = p.media[at].clone();
    let mut m = was.clone();
    // 番号の変わるストリーム（前 → 新しいもの。新しいファイルにないものは None）
    let mut streams: HashMap<u32, Option<u32>> = HashMap::new();
    if let (Some(new), Some(old)) = (info, &was.info) {
        if !same_kind(new, old) {
            return Err(tr!("種類 (動画・画像・音声) の違うファイルには変えられません").into());
        }
        let audio = |i: &MediaInfo| i.audio.iter().map(|x| x.stream_index).collect::<Vec<_>>();
        for (o, n) in [(video_streams(old), video_streams(new)), (audio(old), audio(new))] {
            streams.extend(o.iter().enumerate().map(|(k, s)| (*s, n.get(k).copied())));
        }
        for c in p.sequences.iter_mut().flat_map(|s| &mut s.tracks).flat_map(|t| &mut t.clips) {
            let ClipSource::Media { media_id, stream_index: Some(s) } = &mut c.source else { continue };
            if *media_id == was.id {
                match streams.get(s) {
                    Some(Some(n)) => *s = *n,
                    Some(None) => {
                        let k = audio(old).iter().position(|x| x == s);
                        return Err(match k {
                            Some(k) => tf!("このファイルには、タイムラインで使っている {} 本目の音声がありません", k + 1),
                            None => tf!("このファイルには、タイムラインで使っている {} 本目の映像がありません", video_streams(old).iter().position(|x| x == s).unwrap_or(0) + 1),
                        });
                    }
                    None => {}
                }
            }
        }
        for t in p.transcripts.iter_mut().filter(|t| t.media_id == was.id) {
            t.stream_index = t.stream_index.and_then(|s| streams.get(&s).copied().unwrap_or(Some(s)));
        }
    }
    if let Some(new) = info {
        let mut info = new.clone();
        if let Some(fx) = &mut m.fx {
            // 選んである映像トラックも、同じ何本目かのものに
            fx.video_stream = fx.video_stream.and_then(|s| streams.get(&s).copied().unwrap_or(Some(s)));
            if let Some(v) = fx.video_stream.and_then(|s| info.video_tracks.iter().find(|v| v.stream_index == s)) {
                info.video = Some(v.clone());
            }
            if fx.crop.is_some_and(|c| info.video.as_ref().is_some_and(|v| !c.fits(v.width, v.height))) {
                return Err(tr!("クロップが映像からはみ出しています").into());
            }
        }
        // 絵の向き: 手で変えていなければ、新しいファイルに書かれたとおりに。前の版で読み込んだ素材（向きを調べていない）を
        // 同じ動画の別のファイルに替えたときは、見え方を変えない
        if let (Some(v), Some(o)) = (&info.video, was.info.as_ref().and_then(|i| i.video.as_ref())) {
            let now = was.fx.as_ref().map(|f| f.turn).unwrap_or_default();
            let alike = (o.width, o.height) == (v.width, v.height) && was.info.as_ref().is_some_and(|i| (i.duration.as_f64() - info.duration.as_f64()).abs() < 0.1);
            if now == o.turn && !(o.turn.is_none() && alike) && v.turn.is_valid() {
                let fx = crate::source::SourceFx { turn: v.turn, ..m.fx.take().unwrap_or_default() };
                m.fx = (!fx.is_identity()).then_some(fx);
            }
        }
        m.info = Some(info);
    }
    if m.path != path {
        // 協力者とやり取りしているプロジェクトでは、もとの PC で開いたときに元の場所へ戻れるように残す（`io::resolve_media_paths`）。
        // それ以外では残さない（前の場所に同じ名前の別のファイルができても、そちらへ戻らないように）。
        // 前のファイルがまだここにあるのに変えたとき・中身の違うファイルに変えたときも残さない（開き直したときに、前のファイルへ戻ってしまう）
        let same = info.is_none() && fingerprint.is_none_or(|f| was.fingerprint.as_ref().is_none_or(|w| w == f));
        let home = was.home_path.clone().or_else(|| (!Path::new(&was.path).exists()).then(|| was.path.clone()));
        m.home_path = home.filter(|h| p.collaboration.is_some() && same && h != path);
        m.path = path.to_string();
        m.relative_path = None;
        m.extra.shift_remove(crate::io::IMPORTED_FROM);
        m.extra.extend(crate::io::imported_extra(path));
        // 渡された素材を別のファイルに差し替えた: 返すときに入れる（`collab::give_back`）
        if p.collaboration.is_some() && !same {
            m.extra.insert(crate::collab::REPLACED.into(), true.into());
        }
    }
    if let Some(f) = fingerprint {
        m.fingerprint = Some(f.clone());
    }
    if clear_proxy {
        m.proxy = None;
    }
    if let Some(px) = proxy {
        m.proxy = Some(px.clone());
    }
    let changed = m != was;
    p.media[at] = m;
    Ok(changed)
}
