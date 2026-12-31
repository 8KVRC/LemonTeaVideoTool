//! 自作のトランジション・文字の出し方と消し方（アニメーションで作るもの）の、パソコンに登録した一覧と、プロジェクトへの取り込み。
//!
//! 登録したものは `%APPDATA%\lemonteavideo\transitions\*.ltvtrans` と `text_effects\*.ltvtext`（1 つ 1 ファイル。
//! `lemonteavideo_core::animation::file`）で、どのプロジェクトのエフェクトの一覧にも出る。使うときに、中身をプロジェクトのアニメーションとして写すので、
//! プロジェクトは、登録したファイルがなくても同じに開ける。
//!
//! 協力者とのやり取りで一緒に受け取ったもの（開いたプロジェクトの隣の `Transitions/`。`core::collab`）も、そのプロジェクトを開いている間は並べる。

use crate::state::{Doc, TrSel};
use lemonteavideo_core::animation::{Animation, AnimationKind, file};
use lemonteavideo_core::command::Command;
use lemonteavideo_core::name::Name;
use lemonteavideo_core::{Project, Transition, TransitionKind};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

/// 自作のものの種類（一覧と、登録するフォルダを分ける）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sort {
    Transition,
    /// 文字の出し方・消し方
    Text,
}

impl Sort {
    pub const ALL: [Sort; 2] = [Sort::Transition, Sort::Text];

    pub fn of(k: AnimationKind) -> Option<Sort> {
        match k {
            AnimationKind::Animation => None,
            AnimationKind::Transition => Some(Sort::Transition),
            AnimationKind::TextIn | AnimationKind::TextOut => Some(Sort::Text),
        }
    }

    /// 登録したもの・プロジェクトと一緒に受け取ったものの名前の頭（プロジェクトのアニメーションの ID には「:」がないので、重ならない）
    fn heads(self) -> [&'static str; 2] {
        match self {
            Sort::Transition => ["lib:", "near:"],
            Sort::Text => ["text:", "near-text:"],
        }
    }

    pub fn extension(self) -> &'static str {
        file::extension(if self == Sort::Transition { AnimationKind::Transition } else { AnimationKind::TextIn })
    }

    fn folder(self) -> &'static str {
        if self == Sort::Transition { "transitions" } else { "text_effects" }
    }
}

/// これより大きいファイルは読まない
const LARGE: u64 = 64 << 20;

/// フォルダの中の自作のもの
struct Shelf {
    sort: Sort,
    /// 受け取ったもの（登録したものでない）か
    gift: bool,
    dir: Option<PathBuf>,
    /// 前に読んだときの、フォルダの更新の時刻と、最後に確かめた時刻
    stamp: Option<SystemTime>,
    looked: Option<Instant>,
    /// 中身が変わるたびに増える
    rev: u64,
    /// ファイルの名前（拡張子なし）と中身。名前の順
    list: Vec<(String, Arc<Animation>)>,
    /// 読めなかったファイルの名前と理由
    bad: Vec<(String, String)>,
}

thread_local! {
    /// 登録したもの（使うのは画面のスレッドだけ）
    static SHELF: RefCell<[Shelf; 2]> = RefCell::new(Sort::ALL.map(|s| Shelf::new(s, false, home(s))));
    /// 開いているプロジェクトと一緒に受け取ったもの
    static GIFT: RefCell<[Shelf; 2]> = RefCell::new(Sort::ALL.map(|s| Shelf::new(s, true, None)));
}

fn home(s: Sort) -> Option<PathBuf> {
    // 試験では、利用者の一覧に触らない
    if cfg!(test) {
        return None;
    }
    Some(lemonteavideo_media::ffmpeg_exe::settings_file()?.parent()?.join(s.folder()))
}

impl Shelf {
    fn new(sort: Sort, gift: bool, dir: Option<PathBuf>) -> Shelf {
        Shelf { sort, gift, dir, stamp: None, looked: None, rev: 0, list: Vec::new(), bad: Vec::new() }
    }

    /// `file` の、画面と設定で使う名前
    fn name(&self, file: &str) -> Name {
        Name::new(&format!("{}{file}", self.sort.heads()[self.gift as usize]))
    }

    /// フォルダが変わっていたら読み直す（確かめるのは 1 秒に 1 回まで）
    fn look(&mut self) {
        if self.looked.is_some_and(|t| t.elapsed() < Duration::from_secs(1)) {
            return;
        }
        self.looked = Some(Instant::now());
        let stamp = match &self.dir {
            // プロジェクトの隣は、つながらなくなった共有フォルダのことがある: 応答を待って画面が止まらないように、別のスレッドで確かめる
            Some(d) if self.gift => crate::file_check::modified(d),
            d => d.as_ref().and_then(|d| std::fs::metadata(d).ok()).and_then(|m| m.modified().ok()),
        };
        if stamp != self.stamp {
            self.stamp = stamp;
            self.read();
        }
    }

    fn read(&mut self) {
        let (mut list, mut bad) = (Vec::new(), Vec::new());
        // フォルダがない（つながらない）なら、読みに行かない
        for e in self.dir.iter().filter(|_| self.stamp.is_some()).flat_map(std::fs::read_dir).flatten().flatten() {
            let p = e.path();
            if !p.extension().is_some_and(|x| x.eq_ignore_ascii_case(self.sort.extension())) {
                continue;
            }
            let name = p.file_stem().unwrap_or_default().to_string_lossy().into_owned();
            match load(&p) {
                // 中身が前と同じなら、前のものを使う（比べるのが速い）
                Ok(a) => list.push(match self.list.iter().find(|x| x.0 == name && *x.1 == a) {
                    Some(old) => old.clone(),
                    None => (name, Arc::new(a)),
                }),
                Err(e) => bad.push((name, e)),
            }
        }
        list.sort_by_key(|x| x.0.to_lowercase());
        for (name, a) in &list {
            self.name(name).set_label(&a.name);
        }
        (self.list, self.bad) = (list, bad);
        self.rev += 1;
    }
}

/// 登録したもの（`gift` なら、受け取ったもの）の一覧を使う
fn with<R>(sort: Sort, gift: bool, f: impl FnOnce(&mut Shelf) -> R) -> R {
    let shelf = if gift { &GIFT } else { &SHELF };
    shelf.with_borrow_mut(|s| {
        let s = &mut s[sort as usize];
        s.look();
        f(s)
    })
}

/// 開いているプロジェクトのファイルに合わせて、一緒に受け取ったものの場所を決める
pub fn beside(project: Option<&Path>) {
    let dir = project.and_then(|p| p.parent()).map(|d| d.join(lemonteavideo_core::collab::TRANSITION_DIR));
    GIFT.with_borrow_mut(|all| {
        for s in all.iter_mut().filter(|s| s.dir != dir) {
            // 版は続ける（前のプロジェクトの一覧と取り違えない）。なくなった一覧も、読み直して空にする
            *s = Shelf { rev: s.rev, ..Shelf::new(s.sort, true, dir.clone()) };
            s.look();
            s.read();
        }
    });
}

/// 自作のもののファイルを読む
fn load(p: &Path) -> Result<Animation, String> {
    if std::fs::metadata(p).map_err(|e| e.to_string())?.len() > LARGE {
        return Err(tr!("ファイルが大きすぎます").into());
    }
    let mut a = file::from_file(&std::fs::read_to_string(p).map_err(|e| e.to_string())?)?;
    if a.kind == AnimationKind::Animation {
        return Err(tr!("トランジション・文字の出し方ではない、ふつうのアニメーションです").into());
    }
    if a.name.trim().is_empty() {
        a.name = p.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    }
    Ok(a)
}

/// 登録したもの・一緒に受け取ったものの名前 → 種類・受け取ったものか・ファイルの名前
fn split(n: Name) -> Option<(Sort, bool, &'static str)> {
    let s = n.as_str();
    Sort::ALL.into_iter().flat_map(|k| [(k, false), (k, true)]).find_map(|(k, gift)| Some((k, gift, s.strip_prefix(k.heads()[gift as usize])?)))
}

/// 登録したもの・一緒に受け取ったもの `n` の中身
fn find(n: Name) -> Option<Arc<Animation>> {
    let (sort, gift, file) = split(n)?;
    with(sort, gift, |s| s.list.iter().find(|x| x.0 == file).map(|x| x.1.clone()))
}

/// 自作のもの `n` の中身（プロジェクトのものか、登録したもの）
pub fn get(p: &Project, n: Name) -> Option<Animation> {
    p.animation(n.as_str()).cloned().or_else(|| find(n).map(|a| (*a).clone()))
}

/// 名前と中身が同じか（ID は比べない）
fn same(a: &Animation, b: &Animation) -> bool {
    a.kind == b.kind && a.name == b.name && (a.width, a.height, a.frame_rate) == (b.width, b.height, b.frame_rate) && a.root == b.root && a.symbols == b.symbols
}

/// 一覧に並べるもの 1 つ
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    /// 置くときに使うもの（プロジェクトにあれば、そのアニメーションの ID）
    pub name: Name,
    /// 登録したもの（プロジェクトのものと中身が同じなら、1 つにまとめる）
    pub lib: Option<Name>,
    /// プロジェクトのアニメーションの ID
    pub id: Option<String>,
    /// プロジェクトと一緒に受け取ったもの（登録したもの・プロジェクトのものと同じなら、そちらにまとめる）
    pub gift: bool,
}

/// 画面に出す名前
pub fn label(n: Name) -> &'static str {
    n.label().unwrap_or(n.as_str())
}

/// プロジェクトのもの・登録したもの・一緒に受け取ったものの順に
pub fn entries(p: &Project, sort: Sort) -> Vec<Entry> {
    note(p);
    let list = with(sort, false, |s| s.list.iter().map(|x| (s.name(&x.0), x.1.clone())).collect::<Vec<_>>());
    let mut left: Vec<bool> = vec![true; list.len()];
    let mut v = Vec::new();
    for a in p.animations.iter().filter(|a| Sort::of(a.kind) == Some(sort)) {
        let i = list.iter().position(|x| same(&x.1, a));
        if let Some(i) = i {
            left[i] = false;
        }
        v.push(Entry { name: Name::new(&a.id), lib: i.map(|i| list[i].0), id: Some(a.id.clone()), gift: false });
    }
    v.extend(list.iter().zip(left).filter(|x| x.1).map(|(x, _)| Entry { name: x.0, lib: Some(x.0), id: None, gift: false }));
    for (name, a) in with(sort, true, |s| s.list.iter().map(|x| (s.name(&x.0), x.1.clone())).collect::<Vec<_>>()) {
        if !list.iter().any(|x| same(&x.1, &a)) && !p.animations.iter().any(|x| same(x, &a)) {
            v.push(Entry { name, lib: None, id: None, gift: true });
        }
    }
    v
}

/// 登録したものの、画面に出す名前とファイル
pub fn files() -> Vec<(String, PathBuf)> {
    let one = |s: &mut Shelf| s.dir.iter().flat_map(|d| s.list.iter().map(|(n, a)| (a.name.clone(), d.join(n).with_added_extension(s.sort.extension())))).collect::<Vec<_>>();
    Sort::ALL.into_iter().flat_map(|k| with(k, false, one)).collect()
}

/// 登録したものの版（変わったら `entries` を作り直す）
pub fn rev() -> u64 {
    let sum = |gift| Sort::ALL.into_iter().map(|k| with(k, gift, |s| s.rev)).sum::<u64>();
    sum(false) << 32 | sum(true)
}

/// 読めなかったファイルの名前と理由
pub fn bad(sort: Sort) -> Vec<(String, String)> {
    [false, true].into_iter().flat_map(|gift| with(sort, gift, |s| s.bad.clone())).collect()
}

/// 画面に出す名前を、プロジェクトのアニメーションの名前に合わせる
pub fn note(p: &Project) {
    for a in p.animations.iter().filter(|a| a.kind != AnimationKind::Animation) {
        Name::new(&a.id).set_label(&a.name);
    }
}

/// 自作のもの `n` の長さ（秒）
pub fn secs(p: &Project, n: Name) -> Option<f64> {
    p.animation(n.as_str()).map(|a| a.duration().as_f64()).or_else(|| find(n).map(|a| a.duration().as_f64()))
}

/// 同じ名前のものを、もう登録しているか
pub fn registered(sort: Sort, name: &str) -> bool {
    let f = clean(name);
    with(sort, false, |s| s.list.iter().any(|x| x.0.eq_ignore_ascii_case(&f)))
}

/// 名前を、ファイルの名前に使える形に
pub fn clean(name: &str) -> String {
    let t: String = name.chars().map(|c| if c.is_control() || r#"\/:*?"<>|"#.contains(c) { '_' } else { c }).take(80).collect();
    let t = t.trim().trim_end_matches('.').trim_end();
    let stem = t.split('.').next().unwrap_or("").to_ascii_uppercase();
    let device = ["CON", "PRN", "AUX", "NUL"].contains(&stem.as_str()) || (stem.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")));
    match t {
        "" => tr!("トランジション").into(),
        t if device => format!("_{t}"),
        t => t.into(),
    }
}

/// ファイルに書く（書きかけのファイルを残さない）
pub fn write(p: &Path, a: &Animation) -> Result<(), String> {
    let text = file::to_file(a)?;
    let tmp = p.with_extension("ltvtmp");
    std::fs::write(&tmp, text).and_then(|_| std::fs::rename(&tmp, p)).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        tf!("{} に書けません: {e}", p.display())
    })
}

/// プロジェクトのアニメーションを、一覧に登録する。同じ名前のものは置き換える
pub fn register(a: &Animation) -> Result<Name, String> {
    let sort = Sort::of(a.kind).ok_or(tr!("トランジション・文字の出し方ではない、ふつうのアニメーションです"))?;
    let name = clean(&a.name);
    with(sort, false, |s| {
        let dir = s.dir.clone().ok_or(tr!("設定のフォルダが分かりません"))?;
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        write(&dir.join(&name).with_added_extension(sort.extension()), a)?;
        s.looked = None;
        s.stamp = None;
        s.look();
        Ok(s.name(&name))
    })
}

/// ファイルを一覧に加える。同じ名前の違うものがあれば、名前に番号を付ける
pub fn import(p: &Path) -> Result<Name, String> {
    let mut a = load(p)?;
    let sort = Sort::of(a.kind).unwrap_or(Sort::Transition);
    // 番号を付けても、ファイルの名前の長さ（`clean`）に収まるように
    let base: String = a.name.chars().take(70).collect();
    for n in 2.. {
        match with(sort, false, |s| s.list.iter().find(|x| x.0.eq_ignore_ascii_case(&clean(&a.name))).map(|x| (same(&x.1, &a), s.name(&x.0)))) {
            Some((true, name)) => return Ok(name),
            Some((false, _)) => a.name = format!("{base} {n}"),
            None => break,
        }
    }
    register(&a)
}

/// 登録したものを一覧から外す（ファイルはごみ箱へ）
pub fn unregister(n: Name) -> Result<(), String> {
    let (sort, name) = split(n).filter(|x| !x.1).map(|x| (x.0, x.2)).ok_or(tr!("登録したものではありません"))?;
    with(sort, false, |s| {
        let dir = s.dir.clone().ok_or(tr!("設定のフォルダが分かりません"))?;
        trash(&dir.join(name).with_added_extension(sort.extension()))?;
        (s.looked, s.stamp) = (None, None);
        s.look();
        Ok(())
    })
}

/// 登録したもののフォルダ（まだなければ None）
pub fn folder(sort: Sort) -> Option<PathBuf> {
    with(sort, false, |s| s.dir.clone()).filter(|d| d.is_dir())
}

/// ファイルをごみ箱へ移す
#[cfg(all(windows, not(test)))]
fn trash(p: &Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::Shell::{FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, SHFILEOPSTRUCTW, SHFileOperationW};
    // 絶対パスでないと、ごみ箱に入らずに消える
    if !p.is_absolute() || !p.is_file() {
        return Err(tf!("{} がありません", p.display()));
    }
    let from: Vec<u16> = p.as_os_str().encode_wide().chain([0, 0]).collect();
    // SAFETY: 終わりが 0 が 2 つの文字の並びを渡し、呼び終わるまで持っている。ほかの項目は 0（使わない）
    let (r, stopped) = unsafe {
        let mut op: SHFILEOPSTRUCTW = std::mem::zeroed();
        (op.wFunc, op.pFrom) = (FO_DELETE, from.as_ptr());
        op.fFlags = (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_SILENT) as _;
        (SHFileOperationW(&mut op), op.fAnyOperationsAborted != 0)
    };
    if r != 0 || stopped { Err(tf!("{} をごみ箱へ移せません", p.display())) } else { Ok(()) }
}

#[cfg(any(not(windows), test))]
fn trash(p: &Path) -> Result<(), String> {
    std::fs::remove_file(p).map_err(|e| e.to_string())
}

impl Doc {
    /// トランジションの種類の、動きを見せるための長さ（秒。決まっていないものは None）
    pub fn kind_secs(&self, k: TransitionKind) -> Option<f64> {
        if let TransitionKind::Animation(n) = k { secs(&self.editor.project, n) } else { k.own_secs() }
    }

    /// 登録した自作のもの（一緒に受け取ったものも）なら、プロジェクトに写して、そのアニメーションの ID にする（同じものがもうあれば、それ）
    pub fn adopt(&mut self, n: Name) -> Result<Name, String> {
        let Some((_, _, file)) = split(n) else { return Ok(n) };
        let a = find(n).ok_or_else(|| tf!("自作の「{file}」が、一覧にありません"))?;
        if let Some(x) = self.editor.project.animations.iter().find(|x| same(x, &a)) {
            return Ok(Name::new(&x.id));
        }
        let c = Command::CreateAnimation { timeline_id: None, name: a.name.clone(), kind: Some(a.kind), width: Some(a.width), height: Some(a.height), frame_rate: Some(a.frame_rate), length: None, root: Some(a.root.clone()), symbols: a.symbols.clone() };
        let id = self.apply(c)?.created.into_iter().next().unwrap_or_default();
        note(&self.editor.project);
        Ok(Name::new(&id))
    }

    /// `adopt` を、トランジションの種類に
    pub fn adopt_kind(&mut self, k: TransitionKind) -> Result<TransitionKind, String> {
        Ok(match k {
            TransitionKind::Animation(n) => TransitionKind::Animation(self.adopt(n)?),
            k => k,
        })
    }

    /// トランジションの種類を変える（1 回の「元に戻す」で戻る）
    pub fn change_kind(&mut self, sels: &[TrSel], k: TransitionKind) -> Result<(), String> {
        if k.own().is_some() && self.seq().settings.vr.is_vr() {
            return Err(tr!("自作のトランジションは、VR のタイムラインでは使えません").into());
        }
        let mark = self.editor.undo_mark();
        let k = self.adopt_kind(k)?;
        let new: Vec<(TrSel, Transition)> = sels.iter().filter_map(|s| Some((s.clone(), self.with_kind(s, self.transition_of(s)?, k)))).collect();
        let r = self.edit_transitions(sels, |s, t| Some(new.iter().find(|n| n.0 == *s).map_or(t, |n| n.1)), None);
        self.editor.join_undo(mark);
        r.map(|_| ())
    }
}

/// 試験: 一覧のフォルダを `dir` に（このスレッドだけ）
#[cfg(test)]
pub fn use_folder(dir: PathBuf) {
    SHELF.with_borrow_mut(|s| *s = Sort::ALL.map(|k| Shelf::new(k, false, Some(dir.join(k.folder())))));
}

#[cfg(test)]
mod tests {
    use super::*;
    use lemonteavideo_core::{ClipSource, Rational, TextStyle};

    /// 次の映像が、四角の窓から広がるもの
    pub fn window(name: &str, wide: f64) -> Animation {
        serde_json::from_value(serde_json::json!({ "id": "", "name": name, "kind": "transition", "width": 1920, "height": 1080, "frame_rate": "24", "root": "s", "symbols": [{ "id": "s", "name": "ステージ", "length": 36, "layers": [
            { "id": "a", "name": "前の映像", "locked": true, "cels": [{ "at": 0, "items": [{ "type": "input", "which": "from" }] }] },
            { "id": "b", "name": "窓の形", "cels": [{ "at": 0, "items": [{ "type": "path", "d": "M 0 0 H 960 V 1080 H 0 Z", "fill": "#000000", "scale_x": wide }] }] },
            { "id": "c", "name": "次の映像", "locked": true, "mask": "b", "cels": [{ "at": 0, "items": [{ "type": "input", "which": "to" }] }] }
        ] }] })).unwrap()
    }

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ltv-own-tr-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    /// 4 秒の文字のクリップ 2 つをつないだもの
    fn doc() -> (Doc, Vec<String>) {
        // 画面に出す名前の表は、並んで動くほかの試験と共通: アニメーションの ID が重ならないように、番号を離す
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let mut d = Doc::new_empty();
        d.editor.project.next_id += 100_000 * NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        for i in 0..2 {
            d.place_at(ClipSource::Text { text: format!("{i}"), style: TextStyle::default() }, Rational::integer(i * 5), None).unwrap();
        }
        let v: Vec<String> = d.seq().tracks.iter().flat_map(|t| &t.clips).map(|c| c.id.clone()).collect();
        assert_eq!(v.len(), 2);
        (d, v)
    }

    #[test]
    fn registered_ones_are_listed_and_copied_into_the_project_when_used() {
        let d = dir("use");
        use_folder(d.clone());
        assert!(entries(&Project::new("", Default::default()), Sort::Transition).is_empty() && folder(Sort::Transition).is_none());
        let k = register(&window("窓: 1/2", 1.0)).unwrap();
        assert_eq!((k.as_str(), label(k)), ("lib:窓_ 1_2", "窓: 1/2"));
        assert!(registered(Sort::Transition, "窓: 1/2") && !registered(Sort::Transition, "窓") && folder(Sort::Transition).is_some());
        let own = TransitionKind::Animation(k);
        let (mut doc, clips) = doc();
        assert_eq!(entries(&doc.editor.project, Sort::Transition), [Entry { name: k, lib: Some(k), id: None, gift: false }]);
        // 使うと、プロジェクトに写る。長さはアニメーションの長さ
        doc.place_transition(&clips[1], false, true, Some(own)).unwrap();
        let s = TrSel { clip: clips[1].clone(), audio: false, head: true };
        let t = doc.transition_of(&s).unwrap();
        assert_eq!((doc.editor.project.animations.len(), t.kind.own().unwrap(), t.duration, t.kind.label()), (1, doc.editor.project.animations[0].id.as_str(), Rational::new(3, 2), "窓: 1/2"));
        // 登録したものと同じなので、1 つにまとまる。2 つ目に使っても、写しは増えない
        assert_eq!(entries(&doc.editor.project, Sort::Transition), [Entry { name: Name::new(t.kind.own().unwrap()), lib: Some(k), id: Some(doc.editor.project.animations[0].id.clone()), gift: false }]);
        doc.place_transition(&clips[0], false, true, Some(own)).unwrap();
        assert_eq!(doc.editor.project.animations.len(), 1);
        // 1 回の「元に戻す」で、写したものも戻る
        doc.undo();
        doc.undo();
        assert!(doc.transition_of(&s).is_none() && doc.editor.project.animations.is_empty());
        // 中身を変えると、別のもの
        doc.place_transition(&clips[1], false, true, Some(own)).unwrap();
        let id = doc.editor.project.animations[0].id.clone();
        doc.apply(Command::SetAnimation { timeline_id: None, animation_id: id.clone(), name: None, kind: None, width: Some(1280), height: None, frame_rate: None, root: None }).unwrap();
        assert_eq!(entries(&doc.editor.project, Sort::Transition).iter().map(|e| (e.id.is_some(), e.lib.is_some())).collect::<Vec<_>>(), [(true, false), (false, true)]);
        // 名前を変えたら、画面の名前も変わる
        doc.apply(Command::SetAnimation { timeline_id: None, animation_id: id, name: Some("広い窓".into()), kind: None, width: None, height: None, frame_rate: None, root: None }).unwrap();
        assert_eq!(doc.transition_of(&s).unwrap().kind.label(), "広い窓");
        unregister(k).unwrap();
        assert_eq!(entries(&doc.editor.project, Sort::Transition).len(), 1);
        // 一覧にないものは、使えない。既定にしたものがなくなっていたら、クロスディゾルブ
        assert!(doc.place_transition(&clips[0], false, true, Some(own)).unwrap_err().contains("一覧にありません"));
        doc.default_video_tr = own;
        doc.add_transition(&clips[0], false, true).unwrap();
        assert_eq!(doc.transition_of(&TrSel { clip: clips[0].clone(), audio: false, head: true }).unwrap().kind, TransitionKind::CrossDissolve);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn kinds_change_in_one_undo() {
        let d = dir("kind");
        use_folder(d.clone());
        let k = TransitionKind::Animation(register(&window("窓", 1.0)).unwrap());
        let (mut doc, clips) = doc();
        let all: Vec<TrSel> = clips.iter().map(|c| TrSel { clip: c.clone(), audio: false, head: true }).collect();
        for c in &clips {
            doc.place_transition(c, false, true, Some(TransitionKind::CrossDissolve)).unwrap();
        }
        let state = |d: &Doc| (d.editor.project.sequences.clone(), d.editor.project.animations.clone());
        let before = state(&doc);
        doc.change_kind(&all, k).unwrap();
        // 置いたときの長さのままだったので、アニメーションの長さに変わる
        assert!(all.iter().all(|s| doc.transition_of(s).is_some_and(|t| t.kind.own().is_some() && t.duration == Rational::new(3, 2))));
        doc.undo();
        assert_eq!(state(&doc), before);
        // VR のタイムラインでは使えない。写しも残らない
        let mut set = doc.seq().settings.clone();
        set.vr = lemonteavideo_core::vr::Vr::Full;
        doc.apply(Command::SetTimelineSettings { timeline_id: doc.seq_id.clone(), settings: set, adjust: None }).unwrap();
        assert!(doc.change_kind(&all, k).is_err() && doc.place_transition(&clips[0], false, true, Some(k)).is_err());
        assert!(doc.editor.project.animations.is_empty());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn files_are_checked_and_never_overwrite_another_one() {
        let d = dir("file");
        use_folder(d.join("shelf"));
        std::fs::create_dir_all(&d).unwrap();
        let f = d.join("もらったもの.ltvtrans");
        write(&f, &window("窓", 1.0)).unwrap();
        assert_eq!(import(&f).unwrap().as_str(), "lib:窓");
        assert_eq!(import(&f).unwrap().as_str(), "lib:窓", "同じものは、増やさない");
        write(&f, &window("窓", 0.5)).unwrap();
        let k = import(&f).unwrap();
        assert_eq!((k.as_str(), label(k)), ("lib:窓 2", "窓 2"));
        // 名前のないものは、ファイルの名前
        write(&f, &window("", 0.5)).unwrap();
        assert_eq!(label(import(&f).unwrap()), "もらったもの");
        // ふつうのアニメーションと、読めないもの
        write(&f, &Animation { kind: AnimationKind::Animation, ..window("窓", 1.0) }).unwrap();
        assert!(import(&f).unwrap_err().contains("ふつうのアニメーション"));
        std::fs::write(d.join("shelf/transitions/こわれた.ltvtrans"), "{").unwrap();
        SHELF.with_borrow_mut(|s| (s[0].looked, s[0].stamp) = (None, None));
        assert_eq!((bad(Sort::Transition).len(), entries(&Project::new("", Default::default()), Sort::Transition).len()), (1, 3));
        let _ = std::fs::remove_dir_all(&d);
    }

    /// とても長い名前でも、番号で見分ける（番号ごと切れて、いつまでも同じ名前にならない）
    #[test]
    fn long_names_keep_their_numbers() {
        let d = dir("long");
        use_folder(d.join("shelf"));
        std::fs::create_dir_all(&d).unwrap();
        let f = d.join("a.ltvtrans");
        let names = [0.2, 0.3, 0.4].map(|w| {
            write(&f, &window(&"あ".repeat(90), w)).unwrap();
            import(&f).unwrap().as_str().to_string()
        });
        assert_eq!(names, [format!("lib:{}", "あ".repeat(80)), format!("lib:{} 2", "あ".repeat(70)), format!("lib:{} 3", "あ".repeat(70))]);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// 協力者とのやり取り: 登録したものを選んで渡し、受け取った側では、開いたプロジェクトの隣のものとして使える
    #[test]
    fn a_handed_project_brings_its_transitions() {
        let d = dir("gift");
        use_folder(d.join("mine"));
        register(&window("窓", 1.0)).unwrap();
        register(&window("細い窓", 0.5)).unwrap();
        register(&Animation { kind: AnimationKind::TextIn, ..window("はずむ", 1.0) }).unwrap();
        let (mut doc, clips) = doc();
        // 渡す側: プロジェクトで使っているものは中に入る。ほかは、選んだものだけファイルで
        doc.place_transition(&clips[1], false, true, Some(TransitionKind::Animation(Name::new("lib:窓")))).unwrap();
        let mut b = lemonteavideo_core::collab::handover(&doc.editor.project, false);
        let all: Vec<PathBuf> = files().into_iter().map(|f| f.1).collect();
        b.add_transitions(&all);
        b.add_transitions(&all);
        assert_eq!(b.count(lemonteavideo_core::collab::FileKind::Transition).0, 3, "選び直しても増えない");
        let out = d.join("渡した");
        lemonteavideo_core::collab::write_folder(&b, "a.ltvproj", &out, &mut |_| true).unwrap();
        // 受け取った側: 自分の一覧は空
        use_folder(d.join("theirs"));
        let (p, _) = lemonteavideo_core::io::load(&out.join("a.ltvproj")).unwrap();
        beside(Some(&out.join("a.ltvproj")));
        let v = entries(&p, Sort::Transition);
        assert_eq!(v.iter().map(|e| (label(e.name), e.id.is_some(), e.lib.is_some(), e.gift)).collect::<Vec<_>>(), [("窓", true, false, false), ("細い窓", false, false, true)]);
        assert_eq!(entries(&p, Sort::Text).iter().map(|e| (e.name.as_str(), label(e.name), e.gift)).collect::<Vec<_>>(), [("near-text:はずむ", "はずむ", true)]);
        let mut doc = Doc::new_empty();
        doc.editor = lemonteavideo_core::command::Editor::new(p);
        doc.seq_id = doc.editor.project.sequences[0].id.clone();
        let c = doc.seq().tracks.iter().flat_map(|t| &t.clips).next().unwrap().id.clone();
        let before = rev();
        doc.place_transition(&c, false, true, Some(TransitionKind::Animation(v[1].name))).unwrap();
        assert_eq!((doc.editor.project.animations.len(), entries(&doc.editor.project, Sort::Transition).iter().filter(|e| e.gift).count()), (2, 0));
        // 登録すれば、別のプロジェクトを開いても残る
        register(&get(&doc.editor.project, v[1].name).unwrap()).unwrap();
        beside(None);
        assert_eq!(entries(&Project::new("", Default::default()), Sort::Transition).iter().map(|e| (label(e.name), e.gift)).collect::<Vec<_>>(), [("細い窓", false)]);
        assert_ne!(rev(), before);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// 文字の出し方・消し方は、別のフォルダに登録され、別の一覧に並ぶ
    #[test]
    fn letters_have_their_own_shelf() {
        let d = dir("text");
        use_folder(d.clone());
        let a = |name: &str, kind: AnimationKind| Animation { kind, ..window(name, 1.0) };
        register(&window("窓", 1.0)).unwrap();
        let k = register(&a("はずむ", AnimationKind::TextIn)).unwrap();
        register(&a("しぼむ", AnimationKind::TextOut)).unwrap();
        assert!(d.join("transitions/窓.ltvtrans").is_file() && d.join("text_effects/はずむ.ltvtext").is_file());
        let p = Project::new("", Default::default());
        let names = |p: &Project, s| entries(p, s).iter().map(|e| label(e.name)).collect::<Vec<_>>();
        assert_eq!((k.as_str(), names(&p, Sort::Transition), names(&p, Sort::Text)), ("text:はずむ", vec!["窓"], vec!["しぼむ", "はずむ"]));
        assert_eq!((files().len(), find(k).unwrap().kind), (3, AnimationKind::TextIn));
        let mut doc = Doc::new_empty();
        let n = doc.adopt(k).unwrap();
        assert_eq!((doc.adopt(k).unwrap(), doc.editor.project.animations.len(), entries(&doc.editor.project, Sort::Text).len()), (n, 1, 2));
        unregister(k).unwrap();
        assert_eq!(names(&p, Sort::Text), ["しぼむ"]);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn names_become_file_names() {
        assert_eq!(["a/b:c", "  夏. ", "", "nul", "COM1.x", "音符"].map(clean), ["a_b_c", "夏", "トランジション", "_nul", "_COM1.x", "音符"]);
        assert_eq!(clean(&"あ".repeat(200)).chars().count(), 80);
    }
}
