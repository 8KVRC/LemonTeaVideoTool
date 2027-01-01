//! 画面の言語。
//!
//! - 日本語の原文がそのまま鍵になる。訳は `lang/<言語>.json`（原文 → 訳）。
//! - `tr!("原文")`: 差し込みのない文。`tf!("{n} 個", 値…)`: 差し込みのある文（`format!` と同じ書き方）。
//! - `nt!("原文")`: `const` の表の中など、その場では訳せない所の印。使う所で [`tr`] に通す。
//! - 言語は [`set`] で決める。決めなければ日本語（コマンドライン版・MCP サーバー・試験は日本語のまま）。
//! - 「やさしい日本語」（`lang/ja-easy.json`）は、専門の言葉を減らした初心者向けの日本語。言い換えのある文だけの表で、ない文はふつうの日本語で出る。
//! - タイ語の長い文には、語の切れ目に、折り返すための幅のない空白が入る（`thai`）。検索・比べる所と、画面の外に出す所では [`flat`] で除く。

pub use lemonteavideo_i18n_macros::tf;

mod thai;
pub use thai::BREAK;

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

/// 画面の言語（並びは `lang` の表と `tf!` の番号に合わせる）
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(usize)]
pub enum Lang {
    Ja = 0,
    En = 1,
    ZhHans = 2,
    ZhHant = 3,
    Ko = 4,
    Th = 5,
    /// やさしい日本語（初心者向け）
    JaEasy = 6,
}

impl Lang {
    /// 番号の順
    pub const ALL: [Lang; 7] = [Lang::Ja, Lang::En, Lang::ZhHans, Lang::ZhHant, Lang::Ko, Lang::Th, Lang::JaEasy];
    /// 選ぶ所に出す順
    pub const MENU: [Lang; 7] = [Lang::Ja, Lang::JaEasy, Lang::En, Lang::ZhHans, Lang::ZhHant, Lang::Ko, Lang::Th];

    /// 設定に書く名前
    pub fn code(self) -> &'static str {
        ["ja", "en", "zh-Hans", "zh-Hant", "ko", "th", "ja-easy"][self as usize]
    }

    /// 日本語の画面か（やさしい日本語も）
    pub fn is_ja(self) -> bool {
        self.base() == Lang::Ja
    }

    /// 元の言語（やさしい日本語は日本語。プラグインに伝える言語・フォントの字形）
    pub fn base(self) -> Lang {
        if self == Lang::JaEasy { Lang::Ja } else { self }
    }

    /// その言語での名前（言語を選ぶ所に出す。訳さない）
    pub fn native_name(self) -> &'static str {
        ["日本語", "English", "简体中文", "繁體中文", "한국어", "ไทย", "やさしい日本語"][self as usize]
    }

    /// 設定の名前から。知らない名前と `auto` は `None`
    pub fn from_code(code: &str) -> Option<Lang> {
        Self::ALL.into_iter().find(|l| l.code() == code)
    }

    /// OS の言語の名前（`ja-JP`・`zh-Hant-TW`・`zh-CN` など）から。どれでもなければ英語
    pub fn from_locale(name: &str) -> Lang {
        let l = name.to_ascii_lowercase().replace('_', "-");
        let mut parts = l.split('-');
        match parts.next().unwrap_or("") {
            "ja" => Lang::Ja,
            "ko" => Lang::Ko,
            "th" => Lang::Th,
            "zh" => {
                let rest: Vec<&str> = parts.collect();
                let hant = rest.contains(&"hant") || (!rest.contains(&"hans") && rest.iter().any(|p| matches!(*p, "tw" | "hk" | "mo" | "cht")));
                if hant { Lang::ZhHant } else { Lang::ZhHans }
            }
            _ => Lang::En,
        }
    }

    /// OS の表示言語に合わせる
    pub fn of_system() -> Lang {
        sys_locale::get_locale().map_or(Lang::En, |l| Self::from_locale(&l))
    }

    /// 設定の値（`auto` か言語の名前）から
    pub fn from_setting(value: &str) -> Lang {
        Self::from_code(value).unwrap_or_else(Self::of_system)
    }
}

static LANG: AtomicUsize = AtomicUsize::new(0);

/// 画面の言語を決める
pub fn set(lang: Lang) {
    LANG.store(lang as usize, Ordering::Relaxed);
}

/// 今の画面の言語
pub fn lang() -> Lang {
    Lang::ALL[index()]
}

/// 今の画面の言語の番号（`tf!` が使う）
#[inline]
pub fn index() -> usize {
    LANG.load(Ordering::Relaxed)
}

const FILES: [&str; 7] = [
    "{}",
    include_str!("../lang/en.json"),
    include_str!("../lang/zh-Hans.json"),
    include_str!("../lang/zh-Hant.json"),
    include_str!("../lang/ko.json"),
    include_str!("../lang/th.json"),
    include_str!("../lang/ja-easy.json"),
];

fn table(i: usize) -> &'static HashMap<String, String> {
    static T: [OnceLock<HashMap<String, String>>; 7] = [const { OnceLock::new() }; 7];
    T[i].get_or_init(|| serde_json::from_str(FILES[i]).unwrap_or_default())
}

const EASY: usize = Lang::JaEasy as usize;
const TH: usize = Lang::Th as usize;

/// タイ語の訳。折り返す所は、その文を初めて使うときに入れて覚える（全部の文に入れると、起動が遅くなるため）
fn thai(ja: &str) -> Option<&'static str> {
    static T: OnceLock<HashMap<&'static str, (&'static str, OnceLock<String>)>> = OnceLock::new();
    let t = T.get_or_init(|| table(TH).iter().map(|(k, v)| (k.as_str(), (v.as_str(), OnceLock::new()))).collect());
    t.get(ja).map(|(s, shown)| shown.get_or_init(|| thai::with_breaks(s)).as_str())
}

/// 原文を今の言語の訳にする。訳がなければ英語、英語もなければそのまま（訳したものをもう一度通しても変わらない）。
/// やさしい日本語は、言い換えがなければ原文のまま
pub fn tr<'a>(ja: &'a str) -> &'a str {
    match index() {
        0 => ja,
        EASY => table(EASY).get(ja).map_or(ja, |s| s.as_str()),
        TH => thai(ja).or_else(|| table(1).get(ja).map(|s| s.as_str())).unwrap_or(ja),
        i => table(i).get(ja).or_else(|| table(1).get(ja)).map_or(ja, |s| s.as_str()),
    }
}

/// 画面の文から、折り返すための幅のない空白（[`BREAK`]。タイ語だけ）を除く。検索や比べる所、ファイルの名前・クリップボードなど画面の外に出す所で使う
pub fn flat(s: &str) -> Cow<'_, str> {
    if index() == TH && s.contains(BREAK) { Cow::Owned(s.replace(BREAK, "")) } else { Cow::Borrowed(s) }
}

/// タイ語の文を、知っている語（画面の訳に出る語の一覧）の間で分ける。つなぐと、もとの文に戻る。画面の言語によらない（文字起こしの行を分ける所と、字幕を折り返す所に使う）。
/// 知らない語が続く所は 1 つのまま。1 字だけ残る所も、知らない語のかけらなので、前後とつなぐ（ชนะ が、一覧にある นะ の前で切れるなど）
pub fn thai_words(s: &str) -> Vec<&str> {
    // 短い文には切れ目が入らないので、長い文を後ろに足して渡す
    let marked = thai::with_breaks(&format!("{s}\n{}", "ก".repeat(99)));
    let (mut cuts, mut at) = (vec![0], 0);
    for c in marked.chars() {
        if at == s.len() {
            break;
        }
        // もとの文にない字が、切れ目
        if s[at..].starts_with(c) {
            at += c.len_utf8();
        } else {
            cuts.push(at);
        }
    }
    cuts.push(s.len());
    let letter = |c: &char| ('\u{e01}'..='\u{e4e}').contains(c);
    let whole = |w: &&[usize]| s[w[0]..w[1]].chars().rev().take_while(letter).count() != 1 && s[w[1]..w[2]].chars().take_while(letter).count() != 1;
    let mut from = 0;
    cuts.windows(3).filter(whole).map(|w| w[1]).chain([s.len()]).map(|to| &s[std::mem::replace(&mut from, to)..to]).collect()
}

/// やさしい日本語の画面に出ている文 `shown` の、言い換える前の文（同じ言い換えのものが 2 つ以上あれば、空白でつなぐ）。
/// 検索で、ふつうの言葉でも探せるように使う。ほかの言語の画面と、言い換えていない文では空
pub fn original(shown: &str) -> &'static str {
    static R: OnceLock<HashMap<&'static str, String>> = OnceLock::new();
    if index() != EASY {
        return "";
    }
    let r = R.get_or_init(|| {
        let mut r: HashMap<&'static str, String> = HashMap::new();
        for (ja, easy) in table(EASY) {
            let s = r.entry(easy.as_str()).or_default();
            s.push_str(ja);
            s.push(' ');
        }
        r
    });
    r.get(shown).map_or("", |s| s.as_str())
}

/// 専門の言葉 `ja` の、やさしい言い換え。ふつうの日本語の画面で、つまみの名前などの説明に出す。
/// 言い換えのない言葉と、ほかの言語の画面では None
pub fn plain(ja: &str) -> Option<&'static str> {
    if index() != 0 {
        return None;
    }
    table(EASY).get(ja).map(|s| s.as_str())
}

/// 同じ日本語でも場所によって訳を変える文。表の鍵は `文@場所`
pub fn tr_at(ja: &'static str, key: &'static str) -> &'static str {
    match index() {
        0 => ja,
        EASY => table(EASY).get(key).map_or_else(|| tr(ja), |s| s.as_str()),
        _ => tr(key),
    }
}

/// 差し込みのない文を今の言語で（`&'static str`）。同じ日本語でも場所によって訳を変えるときは `tr!("表示" @ "トラック")`
#[macro_export]
macro_rules! tr {
    ($s:literal) => {{
        let s: &'static str = $crate::tr($s);
        s
    }};
    ($s:literal @ $at:literal) => {
        $crate::tr_at($s, concat!($s, "@", $at))
    };
}

/// あとで [`tr`](fn@tr) に通す原文の印（中身はそのまま）
#[macro_export]
macro_rules! nt {
    ($s:literal) => {
        $s
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locale_names() {
        for (n, l) in [
            ("ja-JP", Lang::Ja),
            ("ja", Lang::Ja),
            ("en-US", Lang::En),
            ("de-DE", Lang::En),
            ("", Lang::En),
            ("zh-CN", Lang::ZhHans),
            ("zh-Hans-CN", Lang::ZhHans),
            ("zh-SG", Lang::ZhHans),
            ("zh-Hans-HK", Lang::ZhHans),
            ("zh-TW", Lang::ZhHant),
            ("zh-Hant-HK", Lang::ZhHant),
            ("zh_HK", Lang::ZhHant),
            ("ko-KR", Lang::Ko),
            ("th-TH", Lang::Th),
            ("th", Lang::Th),
        ] {
            assert_eq!(Lang::from_locale(n), l, "{n}");
        }
        for l in Lang::ALL {
            assert_eq!(Lang::from_code(l.code()), Some(l));
        }
        assert_eq!(Lang::from_code("auto"), None);
        let mut menu = Lang::MENU.to_vec();
        menu.sort_by_key(|l| *l as usize);
        assert_eq!(menu, Lang::ALL);
    }

    /// やさしい日本語: 言い換えがなければ原文のまま。場所で訳を変える文は、その場所のもの・原文のもの・原文の順
    #[test]
    fn easy_japanese_falls_back_to_japanese() {
        // 言語は全体で 1 つなので、ほかの試験 (言語を変えない) と並んでも困らないように、表を直に引く
        let t = table(EASY);
        assert!(!t.is_empty());
        let pick = |key: &str, ja: &'static str| t.get(key).or_else(|| t.get(ja)).map_or(ja, |s| s.as_str());
        assert_eq!(pick("ない文", "ない文"), "ない文");
        assert!(Lang::JaEasy.is_ja() && Lang::Ja.is_ja() && !Lang::En.is_ja());
        assert_eq!(Lang::JaEasy.base().code(), "ja");
    }

    /// やさしい日本語で別の言葉にするもの（どの画面でも同じ言葉で呼ばないと迷うので、1 つでも残さない）
    const EASY_WORDS: [&str; 18] = [
        "プロキシ", "インスペクター", "トランジション", "ディゾルブ", "キーフレーム", "トラック", "アングル", "フレーム", "解像度", "キュー", "既定", "インターレース", "クロマキー", "クロップ", "ビットレート",
        "ラウドネス", "ビットパーフェクト", "サンプリングレート",
    ];

    /// `EASY_WORDS` のある文が、すべて `ja-easy.json` にあるか。言い換えずに残すもの（検索用の言葉の並びなど）は、同じ文を書いておく
    #[test]
    fn easy_words_are_replaced() {
        let full: HashMap<String, String> = serde_json::from_str(FILES[1]).unwrap();
        let easy: HashMap<String, String> = serde_json::from_str(FILES[EASY]).unwrap();
        let mut left: Vec<&String> = full.keys().filter(|k| EASY_WORDS.iter().any(|w| k.contains(w)) && !easy.contains_key(*k)).collect();
        left.sort();
        assert!(left.is_empty(), "やさしい日本語の表 (lang/ja-easy.json) に足してください: {} 件\n{}", left.len(), left.iter().take(60).map(|k| format!("{k:?}")).collect::<Vec<_>>().join("\n"));
    }

    /// やさしい日本語の表: 鍵は今ある文だけ（古い文を残さない）。改行と差し込みの数は同じ。記号は半角
    #[test]
    fn easy_table_is_sound() {
        let full: HashMap<String, String> = serde_json::from_str(FILES[1]).unwrap();
        let easy: HashMap<String, String> = serde_json::from_str(FILES[EASY]).unwrap();
        // 差し込み（`{}`・`{name}`・`{n:.1}`）を並べ替えて比べる。`{{` は文字の {
        let holes = |s: &str| {
            let s = s.replace("{{", "").replace("}}", "");
            let mut v: Vec<String> = s.split('{').skip(1).filter_map(|p| p.split_once('}')).map(|(h, _)| h.to_string()).collect();
            v.sort();
            v
        };
        let mut bad = Vec::new();
        for (k, v) in &easy {
            if !full.contains_key(k) {
                bad.push(format!("今はない文: {k}"));
            }
            if k == v && !EASY_WORDS.iter().any(|w| k.contains(w)) {
                bad.push(format!("原文と同じ (要らない): {k}"));
            }
            if k.matches('\n').count() != v.matches('\n').count() || (holes(k) != holes(v) && !v.contains("{0}")) {
                bad.push(format!("改行か差し込みの数が違う: {k} → {v}"));
            }
            if v.chars().any(|c| "（）：＋／！？％".contains(c)) {
                bad.push(format!("全角の記号: {v}"));
            }
        }
        assert!(bad.is_empty(), "{} 件\n{}", bad.len(), bad.into_iter().take(40).collect::<Vec<_>>().join("\n"));
    }

    /// タイ語の表: 書き方の決まり（`docs/THAI.md`）と、長い文の折り返せる所
    #[test]
    fn thai_table_is_sound() {
        let th: HashMap<String, String> = serde_json::from_str(FILES[TH]).unwrap();
        let (mut bad, mut unknown) = (Vec::new(), std::collections::BTreeSet::new());
        for (k, v) in &th {
            if v.chars().any(|c| "（）：＋／！？％、。「」・〜".contains(c)) {
                bad.push(format!("全角の記号: {v}"));
            }
            if v.chars().any(|c| matches!(c, '\u{2000}'..='\u{200f}' | '\u{00a0}')) {
                bad.push(format!("目に見えない字 (折り返せる所は、表示のときに入る): {v}"));
            }
            if v.contains(" ๆ") {
                bad.push(format!("ๆ の前の空白: {v}"));
            }
            if v.ends_with('.') && !v.ends_with("...") {
                bad.push(format!("終わりの句点: {v}"));
            }
            if ["ไม่สามารถ", "ครับ", "ค่ะ", "เส้นเวลา", "โครงการ", "วีดีโอ", "เอฟเฟค", "พร็อกซี่", "เวอร์ชั่น"].iter().any(|w| v.contains(w)) {
                bad.push(format!("使わない書き方: {v}"));
            }
            unknown.extend(thai::unknown(v).into_iter().map(|w| format!("{w}  ({k})").replace('\n', " ")));
        }
        assert!(bad.is_empty(), "lang/th.json: {} 件\n{}", bad.len(), bad.into_iter().take(40).collect::<Vec<_>>().join("\n"));
        assert!(unknown.is_empty(), "折り返す所を決める語の一覧 (lang/th-words.txt) に、次の所の語を足してください: {} 件\n{}", unknown.len(), unknown.into_iter().take(40).collect::<Vec<_>>().join("\n"));
    }

    /// 字幕などのタイ語の文: 短い文も、知っている語の間で分ける。知らない語の途中で分けない
    #[test]
    fn thai_sentences_are_split_into_words() {
        assert_eq!(thai_words("ไฟล์ที่เลือก"), ["ไฟล์", "ที่", "เลือก"]);
        assert_eq!(thai_words("ไฟล์อื่นๆ 4K อ่านไม่ได้ (เสียหาย)"), ["ไฟล์", "อื่นๆ 4K อ่าน", "ไม่", "ได้ (เสียหาย)"]);
        assert_eq!(thai_words("ไฟล์ฃฃฃไฟล์ฃไฟล์ที่เลือก"), ["ไฟล์", "ฃฃฃ", "ไฟล์ฃไฟล์", "ที่", "เลือก"]);
        // 切れ目と同じ字が、もとの文にあっても、なくならない
        let s = format!("ไฟล์ที่{BREAK}เลือก");
        assert_eq!(thai_words(&s), ["ไฟล์", &format!("ที่{BREAK}เลือก")]);
        assert_eq!((thai_words(""), thai_words("no Thai")), (vec![""], vec!["no Thai"]));
    }

    /// プロジェクトやファイルの名前になる文には、折り返すための空白を入れない（ほかのソフトでは、幅のある空白に見えるため）
    #[test]
    fn names_have_no_breaks() {
        let th: HashMap<String, String> = serde_json::from_str(FILES[TH]).unwrap();
        for k in [
            "タイムライン {n}", "グループ {n}", "マルチカメラ {n}", "マーカー {n}", "レイヤー {}", "部品 {n}", "{} のコピー", "アニメーション {n}", "文字の出し方 {n}", "文字の消し方 {n}", "編集", "{name} 編集", "テキスト", "バス", "録音", "音声",
            "{} の音符", "{} (テイク {})", "名前のない曲", "切り抜く形", "ショットの合わせ", "{base} チャプター.txt", "{base} マーカー.txt", "{base} マーカー.csv", "録り直す前", "{} (録り直す前)", "{} の録音",
        ] {
            let v = th.get(k).unwrap_or_else(|| panic!("表にない: {k}"));
            assert_eq!(&thai::with_breaks(v), v, "{k}");
        }
    }

    /// 日本語のほかの 5 つの表がどれも読めて、同じ文を持つか（訳の抜けを出す）
    #[test]
    fn tables_have_the_same_keys() {
        let t: Vec<HashMap<String, String>> = FILES[1..EASY].iter().map(|f| serde_json::from_str(f).unwrap()).collect();
        for (i, a) in t.iter().enumerate() {
            // 表は 1 行に 1 つ。同じ原文が 2 つあると、片方の訳は使われない
            let lines = FILES[i + 1].lines().filter(|l| l.trim_start().starts_with('"')).count();
            assert_eq!(lines, a.len(), "{}: 同じ原文が 2 つある", Lang::ALL[i + 1].code());
            for b in &t {
                let missing: Vec<&String> = b.keys().filter(|k| !a.contains_key(*k)).take(5).collect();
                assert!(missing.is_empty(), "{} に訳がない: {missing:?}", Lang::ALL[i + 1].code());
            }
            for (k, v) in a {
                assert_eq!(k.matches('\n').count(), v.matches('\n').count(), "{}: 改行の数が違う: {k}", Lang::ALL[i + 1].code());
                assert!(!v.chars().any(|c| matches!(c, 'ぁ'..='ゖ')) || k.contains("日本語"), "{}: 仮名が残っている: {v}", Lang::ALL[i + 1].code());
                // 記号は半角 (中国語の、と。は全角のまま)。波線は、簡体字だけ ～ で、ほかは ~
                let wide = ['（', '）', '：', '！', '？', '％', '＋', '／', '　', '〜'];
                assert!(!v.contains(wide) && (Lang::ALL[i + 1].code() == "zh-Hans" || !v.contains('～')), "{}: 全角の記号: {v}", Lang::ALL[i + 1].code());
            }
        }
    }

    /// ソースの `tr!`・`tf!`・`nt!` の文がすべて訳の表にあるか（足りないものを一覧にして落ちる）
    #[test]
    fn every_text_is_translated() {
        fn walk(d: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
            for e in std::fs::read_dir(d).unwrap().flatten().map(|e| e.path()) {
                if e.is_dir() {
                    walk(&e, out);
                } else if e.extension().is_some_and(|x| x == "rs") {
                    out.push(e);
                }
            }
        }
        /// 文字列リテラルの中身（`"` か `r"`・`r#"` から。文字列でなければ None）
        fn literal(s: &str) -> Option<String> {
            if let Some(r) = s.strip_prefix('r') {
                let n = r.len() - r.trim_start_matches('#').len();
                let body = r[n..].strip_prefix('"')?;
                return Some(body[..body.find(&format!("\"{}", "#".repeat(n)))?].to_string());
            }
            let mut out = String::new();
            let mut it = s.strip_prefix('"')?.chars().peekable();
            while let Some(c) = it.next() {
                match c {
                    '"' => return Some(out),
                    '\\' => match it.next()? {
                        'n' => out.push('\n'),
                        't' => out.push('\t'),
                        'r' => out.push('\r'),
                        '0' => out.push('\0'),
                        'u' => {
                            let hex: String = it.by_ref().skip(1).take_while(|c| *c != '}').collect();
                            out.push(char::from_u32(u32::from_str_radix(&hex, 16).ok()?)?);
                        }
                        '\n' => while it.next_if(|c| c.is_whitespace()).is_some() {},
                        c => out.push(c),
                    },
                    c => out.push(c),
                }
            }
            None
        }
        // （legacy は、古い Windows 向けの版のブランチにだけある）
        let crates = ["..", "../../legacy"].map(|d| std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(d));
        let mut files = Vec::new();
        for c in crates.iter().filter_map(|d| std::fs::read_dir(d).ok()).flatten().flatten().map(|e| e.path()) {
            let name = c.file_name().unwrap().to_string_lossy().into_owned();
            if !name.starts_with("lemonteavideo-i18n") && c.join("src").is_dir() {
                walk(&c.join("src"), &mut files);
            }
        }
        let tables: Vec<HashMap<String, String>> = FILES[1..EASY].iter().map(|f| serde_json::from_str(f).unwrap()).collect();
        let (mut n, mut missing) = (0, std::collections::BTreeSet::new());
        for f in &files {
            let s = std::fs::read_to_string(f).unwrap().replace("\r\n", "\n");
            for m in ["tr!(", "tf!(", "nt!("] {
                for (i, _) in s.match_indices(m) {
                    let line = s[..i].rsplit('\n').next().unwrap_or("");
                    if line.trim_start().starts_with("//") || line.ends_with(|c: char| c.is_alphanumeric() || c == '_') {
                        continue;
                    }
                    let rest = s[i + m.len()..].trim_start();
                    if let Some(mut k) = literal(rest) {
                        if let Some(at) = rest.split_once("\" @ ").filter(|(a, _)| a[1..] == *k).and_then(|(_, b)| literal(b)) {
                            k = format!("{k}@{at}");
                        }
                        n += 1;
                        for (t, l) in tables.iter().zip(&Lang::ALL[1..EASY]) {
                            if !t.contains_key(&k) {
                                missing.insert(format!("{}: {k:?} ({})", l.code(), f.file_name().unwrap().to_string_lossy()));
                            }
                        }
                    }
                }
            }
        }
        assert!(n > 3000, "文を見つけられません ({n})");
        assert!(missing.is_empty(), "訳の表 (lang/*.json) に足してください: {} 件\n{}", missing.len(), missing.into_iter().take(80).collect::<Vec<_>>().join("\n"));
    }
}
