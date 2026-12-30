//! ITA コーパスの文章（`assets/ita`。パブリックドメイン）と、文ごとに録ったファイルの置き方・録れ具合の確かめ・参考音源の探し方。

use crate::recorder::Levels;
use lemonteavideo_media::sound_file::Kind;
use lemonteavideo_sound::clips::{self, BINS};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

/// 1 つの文
pub struct Line {
    /// `EMOTION100_001` など。ファイルの名前にもする
    pub id: &'static str,
    /// 文を、ふりがなの付くまとまりと、付かない所に分けたもの（字, ふりがな）
    pub text: Vec<(&'static str, &'static str)>,
    /// カタカナの読み
    pub read: &'static str,
}

impl Line {
    /// ふりがなのない文
    pub fn plain(&self) -> String {
        self.text.iter().map(|t| t.0).collect()
    }

    /// 拍の数（小さい字は、前の字と合わせて 1 拍）
    pub fn beats(&self) -> usize {
        self.read.chars().filter(|c| !"ァィゥェォャュョヮ、。？！ 　".contains(*c)).count()
    }
}

/// 録る文の範囲
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Part {
    Emotion,
    Recitation,
    #[default]
    Both,
}

impl Part {
    pub const ALL: [Part; 3] = [Part::Both, Part::Emotion, Part::Recitation];

    /// `LINES` の中の範囲
    pub fn range(self) -> std::ops::Range<usize> {
        match self {
            Part::Emotion => 0..EMOTION,
            Part::Recitation => EMOTION..LINES.len(),
            Part::Both => 0..LINES.len(),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Part::Emotion => tr!("感情"),
            Part::Recitation => tr!("朗読"),
            Part::Both => tr!("両方"),
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Part::Emotion => "emotion",
            Part::Recitation => "recitation",
            Part::Both => "both",
        }
    }
}

/// 感情の文の数
const EMOTION: usize = 100;

/// すべての文（感情 100、朗読 324 の順）
pub static LINES: LazyLock<Vec<Line>> = LazyLock::new(|| {
    [include_str!("../../../assets/ita/emotion_transcript_ruby_utf8.txt"), include_str!("../../../assets/ita/recitation_transcript_ruby_utf8.txt")]
        .into_iter()
        .flat_map(|t| t.trim_start_matches('\u{feff}').lines())
        .filter_map(|l| {
            let (id, rest) = l.split_once(':')?;
            let (text, read) = rest.rsplit_once(',')?;
            Some(Line { id, text: ruby(text), read })
        })
        .collect()
});

/// ふりがなの付く字（漢字と、その中の数字）
fn kanji(c: char) -> bool {
    matches!(c, '\u{4e00}'..='\u{9fff}' | '々' | '〆' | 'ヶ' | 'ヵ' | '0'..='9')
}

/// `嘘(うそ)でしょ` を、`[("嘘", "うそ"), ("でしょ", "")]` に
fn ruby(mut s: &str) -> Vec<(&str, &str)> {
    let mut out = Vec::new();
    while let Some((a, b)) = s.split_once('(') {
        let Some((r, rest)) = b.split_once(')') else { break };
        let at = a.char_indices().rev().take_while(|(_, c)| kanji(*c)).last().map_or(a.len(), |(i, _)| i);
        if at > 0 {
            out.push((&a[..at], ""));
        }
        out.push((&a[at..], r));
        s = rest;
    }
    if !s.is_empty() {
        out.push((s, ""));
    }
    out
}

/// フォルダにある、録ってある文（文の番号 → ファイル）。形式を途中で変えていても数える
pub fn scan(dir: &Path) -> HashMap<usize, PathBuf> {
    let ids: HashMap<&str, usize> = LINES.iter().enumerate().map(|(i, l)| (l.id, i)).collect();
    let files = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path());
    files.filter(|p| p.extension().and_then(|e| e.to_str()).is_some_and(|e| Kind::of_ext(&e.to_ascii_lowercase()).is_some())).filter_map(|p| Some((*ids.get(p.file_stem()?.to_str()?)?, p))).collect()
}

/// 録っている間のファイル（文の番号ではまだ始まらない名前。録り終えたら `store` で、文の番号の名前にする）
pub fn temp(dir: &Path, id: &str, kind: Kind) -> PathBuf {
    (1..).map(|n| dir.join(format!("~{id}-{n}.{}", kind.ext()))).find(|p| !p.exists()).unwrap()
}

/// 録り直す前のファイルを移しておくフォルダ（学習に使うフォルダの中には置かない）
pub fn old_dir(dir: &Path) -> PathBuf {
    match (dir.parent(), dir.file_name()) {
        (Some(p), Some(n)) => p.join(tf!("{} (録り直す前)", n.to_string_lossy())),
        _ => dir.join(tr!("録り直す前")),
    }
}

/// 録り終えた `temp` を、文の番号の名前にする。前に録ったものがあれば、`old_dir` に移しておく。できなければ、前のものは元のまま
pub fn store(temp: &Path, dir: &Path, id: &str) -> std::io::Result<PathBuf> {
    // ほかのソフトが読んでいる間などは、少し待つ
    let rename = |a: &Path, b: &Path| {
        let mut r = std::fs::rename(a, b);
        for _ in 0..20 {
            if !r.as_ref().is_err_and(|e| matches!(e.raw_os_error(), Some(5 | 32 | 33))) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
            r = std::fs::rename(a, b);
        }
        r
    };
    let mut moved: Vec<(PathBuf, PathBuf)> = Vec::new();
    let made = (|| {
        for k in Kind::ALL {
            let p = dir.join(format!("{id}.{}", k.ext()));
            if p.is_file() {
                let old = old_dir(dir);
                std::fs::create_dir_all(&old)?;
                let to = (1..).map(|n| old.join(format!("{id} ({n}).{}", k.ext()))).find(|p| !p.exists()).unwrap();
                rename(&p, &to)?;
                moved.push((p, to));
            }
        }
        let to = dir.join(format!("{id}.{}", temp.extension().unwrap_or_default().to_string_lossy()));
        rename(temp, &to)?;
        Ok(to)
    })();
    if made.is_err() {
        moved.iter().rev().for_each(|(p, to)| drop(rename(to, p)));
        return made;
    }
    // これより前の、書きかけの残り（途中で落ちたときなど）。あとから録り始めたものは、消さない
    let number = |p: &Path| p.file_stem()?.to_str()?.strip_prefix('~')?.strip_prefix(id)?.strip_prefix('-')?.parse::<u32>().ok();
    let own = number(temp).unwrap_or(0);
    for p in std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| number(p).is_some_and(|n| n < own)) {
        let _ = std::fs::remove_file(p);
    }
    made
}

/// ファイルの名前から、文の番号（`LINES` の番号）を当てる。`folders` は、入っているフォルダの名前（近いものから）
fn number(stem: &str, folders: &[String]) -> Option<usize> {
    const SETS: [(&str, usize, usize); 2] = [("emotion100", 0, EMOTION), ("recitation324", EMOTION, 324)];
    let name = stem.to_lowercase();
    let good = |n: usize, (_, from, count): (&str, usize, usize)| (1..=count).contains(&n).then(|| from + n - 1);
    // `EMOTION100_001` のように、文の番号そのもの
    for s in SETS {
        if let Some(i) = name.find(s.0) {
            let rest = name[i + s.0.len()..].trim_start_matches(['_', '-', ' ', '.']);
            let digits = &rest[..rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len())];
            // 番号がなければ、全部をつないだファイルなど
            return digits.parse().ok().and_then(|n| good(n, s));
        }
    }
    // `emoNormal_001`・`recitation001` や、`朗読/001` のように、種類の言葉と、最後の番号
    // 種類の言葉のすぐ後ろの番号（`emoNormal_012_48k` の 012）。なければ、いちばん後ろの番号
    let after = |w: &str| -> Option<usize> {
        let (i, _) = name.match_indices(w).find(|(i, _)| !name[..*i].ends_with(|c: char| c.is_ascii_alphabetic()))?;
        let rest = name[i + w.len()..].trim_start_matches(|c: char| c.is_alphabetic() || "_- .".contains(c));
        rest[..rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len())].parse().ok()
    };
    let n = ["recit", "朗読", "emo", "感情"].iter().find_map(|w| after(w)).or_else(|| last_number(&name))?;
    // 単語の頭だけを見る（lemon の中の emo などに、引っかからないように）
    let word = |s: &str, w: &str| s.match_indices(w).any(|(i, _)| !s[..i].ends_with(|c: char| c.is_ascii_alphabetic()));
    let set = std::iter::once(&name).chain(folders).find_map(|f| if word(f, "recit") || f.contains("朗読") { Some(1) } else if word(f, "emo") || f.contains("感情") { Some(0) } else { None })?;
    good(n, SETS[set])
}

/// いちばん後ろの、続いた数字
fn last_number(s: &str) -> Option<usize> {
    let end = s.rfind(|c: char| c.is_ascii_digit())? + 1;
    let from = s[..end].rfind(|c: char| !c.is_ascii_digit()).map_or(0, |i| i + s[i..].chars().next().map_or(1, char::len_utf8));
    s[from..end].parse().ok()
}

/// ほかの人の収録データのフォルダ（中のフォルダも）から、文ごとの音声を探す（文の番号 → ファイル）。同じ文がいくつもあれば（感情の違うものなど）、
/// 「ノーマル」のものを、なければ名前の順で先のものを使う
pub fn reference(dir: &Path) -> HashMap<usize, PathBuf> {
    let mut files = Vec::new();
    let mut todo = vec![(dir.to_path_buf(), 0)];
    while let Some((d, deep)) = todo.pop() {
        for p in std::fs::read_dir(d).into_iter().flatten().flatten().map(|e| e.path()) {
            if p.is_dir() {
                if deep < 4 {
                    todo.push((p, deep + 1));
                }
            } else if crate::files::is_audio(&p) && files.len() < 20_000 {
                files.push(p);
            }
        }
    }
    files.sort_by(|a, b| lemonteavideo_song::place::natural(&a.to_string_lossy(), &b.to_string_lossy()));
    let stem = |p: &Path| p.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let normal = |p: &Path| { let s = p.strip_prefix(dir).unwrap_or(p).to_string_lossy().to_lowercase(); s.contains("normal") || s.contains("ノーマル") };
    let mut out: HashMap<usize, PathBuf> = HashMap::new();
    let put = |out: &mut HashMap<usize, PathBuf>, i: usize, p: &PathBuf| match out.get(&i) {
        Some(old) if normal(old) || !normal(p) => {}
        _ => _ = out.insert(i, p.clone()),
    };
    for p in &files {
        let folders: Vec<String> = p.ancestors().skip(1).take_while(|a| a.starts_with(dir)).filter_map(|a| Some(a.file_name()?.to_string_lossy().to_lowercase())).collect();
        if let Some(i) = number(&stem(p), &folders) {
            put(&mut out, i, p);
        }
    }
    // 番号だけの名前なら、数から当てる
    if out.is_empty() {
        let list: Vec<(usize, &PathBuf)> = files.iter().filter_map(|p| Some((last_number(&stem(p))?, p))).collect();
        let from = match list.iter().map(|l| l.0).max().unwrap_or(0) {
            101..=324 => EMOTION,
            0..=424 => 0,
            _ => return out,
        };
        for (n, p) in list.into_iter().filter(|l| l.0 > 0) {
            put(&mut out, from + n - 1, p);
        }
    }
    out
}

/// まわりの音の大きさ
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Room {
    Quiet,
    Some,
    Loud,
}

/// 録れ具合
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Check {
    /// 声が小さすぎる
    pub quiet: bool,
    /// 読み始め・読み終わりが切れているかもしれない
    pub head: bool,
    pub tail: bool,
    /// 文に比べて短すぎる
    pub short: bool,
    pub room: Option<Room>,
}

impl Check {
    pub fn bad(&self) -> bool {
        self.quiet || self.head || self.tail || self.short
    }
}

/// 録ったものの大きさから、録れ具合を見る（`rate` はサンプリングレート）
pub fn check(levels: &Levels, rate: u32, line: &Line) -> Check {
    let mut list: Vec<f32> = Vec::new();
    let mut at = 0u64;
    for (n, v) in levels {
        let (a, b) = ((at as f64 / rate as f64 * BINS) as usize, ((at + *n as u64) as f64 / rate as f64 * BINS).ceil() as usize);
        list.resize(list.len().max(b), 0.0);
        list[a..b].iter_mut().for_each(|x| *x = x.max(*v));
        at += *n as u64;
    }
    let (floor, top) = clips::levels(&list);
    // 声がずっと続いて、静かな所がなければ、まわりの音は分からない
    let room = (floor < top * 0.25).then(|| match 20.0 * floor.max(1e-9).log10() {
        d if d < -54.0 => Room::Quiet,
        d if d < -42.0 => Room::Some,
        _ => Room::Loud,
    });
    if top < 0.0316 {
        return Check { quiet: true, room, ..Default::default() };
    }
    let runs = clips::runs(&list, (top * 0.1).max(floor * 3.0).min(top * 0.5)).0;
    let (Some(first), Some(last)) = (runs.first(), runs.last()) else { return Check { short: true, room, ..Default::default() } };
    // どんなに速く読んでも、1 秒に 18 拍くらいまで
    let short = ((last.1 - first.0) as f64 / BINS) < line.beats() as f64 / 18.0;
    Check { quiet: false, head: first.0 < 4, tail: last.1 + 3 > list.len(), short, room }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_line_is_read() {
        assert_eq!(LINES.len(), 424);
        for (i, l) in LINES.iter().enumerate() {
            let id = if i < EMOTION { format!("EMOTION100_{:03}", i + 1) } else { format!("RECITATION324_{:03}", i + 1 - EMOTION) };
            assert_eq!(l.id, id);
            assert!(!l.read.is_empty() && l.read.chars().all(|c| matches!(c, 'ァ'..='ー' | '、' | '。' | '？')), "{}", l.read);
            let plain = l.plain();
            assert!(!plain.contains(['(', ')', ':', ',']) && plain.ends_with(['。', '？']), "{plain}");
            for (base, r) in &l.text {
                // 漢字には、必ずふりがなが付く
                assert!(!base.is_empty() && if r.is_empty() { !base.chars().any(kanji) } else { base.chars().all(kanji) && r.chars().all(|c| matches!(c, 'ぁ'..='ー')) }, "{}: {base} {r}", l.id);
            }
        }
        assert_eq!(LINES[0].text, [("えっ", ""), ("嘘", "うそ"), ("でしょ。", "")]);
        assert_eq!(LINES[0].read, "エッウソデショ。");
        assert_eq!(LINES[0].beats(), 6);
        assert_eq!((Part::Emotion.range(), Part::Recitation.range(), Part::Both.range()), (0..100, 100..424, 0..424));
    }

    #[test]
    fn a_new_take_keeps_the_old_one_outside_of_the_folder() {
        let root = std::env::temp_dir().join(format!("lemonteavideo-ita-{}", std::process::id()));
        let dir = root.join("ITA_corpus");
        std::fs::create_dir_all(&dir).unwrap();
        let id = LINES[4].id;
        let make = |kind: Kind, text: &str| {
            let p = temp(&dir, id, kind);
            std::fs::write(&p, text).unwrap();
            assert!(!scan(&dir).values().any(|x| *x == p));
            store(&p, &dir, id).unwrap()
        };
        std::fs::write(temp(&dir, id, Kind::Wav), "書きかけ").unwrap();
        let read = |p: PathBuf| std::fs::read_to_string(p).unwrap();
        assert_eq!(make(Kind::Wav, "1"), dir.join("EMOTION100_005.wav"));
        make(Kind::Wav, "2");
        // 形式を変えて録り直しても、同じ文のファイルは 1 つだけ
        let last = make(Kind::Flac, "3");
        assert_eq!((last.clone(), read(last.clone())), (dir.join("EMOTION100_005.flac"), "3".into()));
        assert_eq!(scan(&dir), HashMap::from([(4, last)]));
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        let old = old_dir(&dir);
        assert_eq!(old.parent(), Some(root.as_path()));
        assert_eq!((read(old.join("EMOTION100_005 (1).wav")), read(old.join("EMOTION100_005 (2).wav"))), ("1".into(), "2".into()));
        // 保存している間に、同じ文をまた録り始めていても、消さない。使えないときは、前のものを元に戻す
        let (a, b) = (temp(&dir, id, Kind::Wav), dir.join(format!("~{id}-7.wav")));
        std::fs::write(&a, "4").unwrap();
        std::fs::write(&b, "5").unwrap();
        assert_eq!(read(store(&a, &dir, id).unwrap()), "4");
        assert_eq!(read(b.clone()), "5");
        assert!(store(&dir.join(format!("~{id}-8.wav")), &dir, id).is_err());
        assert_eq!(read(dir.join("EMOTION100_005.wav")), "4");
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// ほかの人の収録データの、いろいろな名前の付け方
    #[test]
    fn reference_files_are_matched_by_their_numbers() {
        let of = |stem: &str, folders: &[&str]| number(stem, &folders.iter().map(|f| f.to_string()).collect::<Vec<_>>());
        for (s, f, want) in [
            ("EMOTION100_001", &[][..], Some(0)),
            ("recitation324_324", &[], Some(423)),
            ("voice_EMOTION100-007_take2", &[], Some(6)),
            ("emoNormal_012", &[], Some(11)),
            ("emoAmaama100", &[], Some(99)),
            ("recitation012_2", &[], Some(111)),
            ("emoNormal_012_48k", &[], Some(11)),
            ("感情005(2)", &[], Some(4)),
            ("recitation001", &["emotion"], Some(100)),
            ("001", &["recitation"], Some(100)),
            ("ずんだもん_020", &["感情", "wav"], Some(19)),
            ("20", &["朗読"], Some(119)),
            // 範囲の外・番号なし・種類が分からない
            ("emotion_101", &[], None),
            ("EMOTION100", &[], None),
            ("readme", &["emotion"], None),
            ("abc_003", &[], None),
            ("lemon_003", &["lemonade"], None),
        ] {
            assert_eq!(of(s, f), want, "{s} {f:?}");
        }
        let root = std::env::temp_dir().join(format!("lemonteavideo-ref-{}", std::process::id()));
        let make = |p: &str| {
            let p = root.join(p);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, "").unwrap();
            p
        };
        // 感情ごとに分かれていれば、ノーマルを使う
        make("a/amaama/emoAmaama_001.wav");
        let normal = make("a/normal/emoNormal_001.wav");
        make("a/tsun/emoTsun_001.wav");
        let other = make("a/tsun/emoTsun_002.wav");
        let read = make("a/recitation_003.flac");
        make("a/readme_001.txt");
        assert_eq!(reference(&root.join("a")), HashMap::from([(0, normal), (1, other), (102, read)]));
        // 番号だけ
        let list: Vec<PathBuf> = [1, 2, 200].iter().map(|n| make(&format!("b/{n:03}.wav"))).collect();
        assert_eq!(reference(&root.join("b")), HashMap::from([(100, list[0].clone()), (101, list[1].clone()), (299, list[2].clone())]));
        assert!(reference(&root.join("ない")).is_empty());
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// 1/100 秒ごとの大きさ（dB）の並びから
    fn see(list: &[(usize, f32)]) -> Check {
        let v: Levels = list.iter().flat_map(|(n, db)| std::iter::repeat_n((480u32, 10f32.powf(db / 20.0)), *n)).collect();
        check(&v, 48000, &LINES[0])
    }

    #[test]
    fn bad_takes_are_noticed() {
        let good = Check { room: Some(Room::Quiet), ..Default::default() };
        // 押す音・ひと呼吸・声・ひと呼吸・押す音
        assert_eq!(see(&[(18, -70.0), (4, -20.0), (40, -70.0), (90, -12.0), (50, -70.0), (3, -18.0), (17, -70.0)]), good);
        // 文の途中の間（ま）は、読み終わりではない
        assert_eq!(see(&[(40, -70.0), (30, -12.0), (40, -60.0), (30, -14.0), (40, -70.0)]), good);
        assert_eq!(see(&[(40, -70.0), (90, -40.0), (40, -70.0)]), Check { quiet: true, ..good });
        assert_eq!(see(&[(90, -12.0), (40, -70.0)]), Check { head: true, ..good });
        assert_eq!(see(&[(40, -70.0), (90, -12.0)]), Check { tail: true, ..good });
        assert_eq!(see(&[(40, -70.0), (20, -12.0), (40, -70.0)]), Check { short: true, ..good });
        assert_eq!(see(&[(40, -48.0), (90, -12.0), (40, -48.0)]), Check { room: Some(Room::Some), ..good });
        assert_eq!(see(&[(40, -36.0), (90, -12.0), (40, -36.0)]), Check { room: Some(Room::Loud), ..good });
        // 何も入っていない
        assert!(see(&[(100, -90.0)]).quiet && see(&[]).quiet);
        // 機器が 1 度に渡す長さは、いろいろ
        let v: Levels = vec![(1056, 0.0003); 20].into_iter().chain(vec![(1056, 0.3); 45]).chain(vec![(1056, 0.0003); 20]).collect();
        assert_eq!(check(&v, 44100, &LINES[0]), good);
    }
}
