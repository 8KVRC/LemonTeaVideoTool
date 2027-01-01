//! タイ語の長い文に、折り返せる所を入れる。
//!
//! タイ語は、語の間に空白を書かない。画面の部品（egui）が折り返すのは空白の所だけなので、そのままだと、幅の狭い所で、
//! 長い文が語の途中（母音や声調の記号の前のこともある）で切れる。そこで、画面に出すときに、語の切れ目に幅のない空白 [`BREAK`] を入れる。
//! 訳の表（`lang/th.json`）には書かない（目に見えず、直しにくいため）。
//!
//! - 語の一覧は `lang/th-words.txt`。一覧の語を使って、知らない字・語の数が一番少なくなるように分ける。知らない語の中には入れない
//! - 短い文（[`SHORT`] 字まで）には入れない: 1 行に収まるのと、新しいタイムラインの名前など、プロジェクトやファイルの名前になる文に混ざらないように
//! - `lemonteavideo-i18n-macros`（`tf!` の訳を、コンパイルのときに引く）も、このファイルを読み込む

use std::collections::HashSet;
use std::sync::OnceLock;

/// 幅のない空白の代わり。egui は U+200B（幅のない空白）では折り返さない。U+2009（細い空白）なら空白として折り返し、
/// 幅をフォントの設定で決められるので、タイ語の画面では幅を 0 にする（`lemonteavideo_ui::install_ui_font`）
pub const BREAK: char = '\u{2009}';

/// タイ文字がこの数までの文には入れない
const SHORT: usize = 20;

const WORDS: &str = include_str!("../lang/th-words.txt");

/// 語を作るタイ文字（子音・母音・声調などの記号。数字と、通貨などの記号は別）。`ๆ`（くり返し）と `ฯ`（省略）は前の語に付く
fn is_thai(c: char) -> bool {
    matches!(c, '\u{0e01}'..='\u{0e3a}' | '\u{0e40}'..='\u{0e4e}')
}

/// 前の字に付く字（語の頭にならない）
fn follows(c: char) -> bool {
    matches!(c, '\u{0e2f}'..='\u{0e3a}' | '\u{0e45}'..='\u{0e4e}')
}

/// 後ろの字に付く母音（語の終わりにならない）
fn leads(c: char) -> bool {
    matches!(c, '\u{0e40}'..='\u{0e44}')
}

/// 語の一覧と、一番長い語の字の数（`#` から行の終わりまでは説明）
fn words() -> &'static (HashSet<&'static str>, usize) {
    static W: OnceLock<(HashSet<&'static str>, usize)> = OnceLock::new();
    W.get_or_init(|| {
        let set: HashSet<&str> = WORDS.lines().flat_map(|l| l.split('#').next().unwrap_or("").split_whitespace()).collect();
        let longest = set.iter().map(|w| w.chars().count()).max().unwrap_or(0);
        (set, longest)
    })
}

/// 空白のないタイ文字の並び `run` を、語に分ける（知らない字が続く所は 1 つのまとまり）
fn split(run: &str) -> Vec<&str> {
    let (set, longest) = words();
    let at: Vec<usize> = run.char_indices().map(|(i, _)| i).chain([run.len()]).collect();
    let chars: Vec<char> = run.chars().collect();
    let n = chars.len();
    // そこで切ってよいか
    let free = |i: usize| i == 0 || i == n || !(follows(chars[i]) || leads(chars[i - 1]) || chars.get(i + 1) == Some(&'\u{0e4c}'));
    // best[i] = 頭から i 字目までの (知らない字の数, 語の数, 前の切れ目, 知らない字で終わるか)
    let mut best: Vec<Option<(usize, usize, usize, bool)>> = vec![None; n + 1];
    best[0] = Some((0, 0, 0, false));
    for i in 0..n {
        let Some((lost, count, _, _)) = best[i] else { continue };
        let mut offer = |to: usize, v: (usize, usize, usize, bool)| {
            if best[to].is_none_or(|b| (v.0, v.1) < (b.0, b.1)) {
                best[to] = Some(v);
            }
        };
        if free(i) {
            for to in (i + 1..=n.min(i + longest)).rev() {
                if free(to) && set.contains(&run[at[i]..at[to]]) {
                    offer(to, (lost, count + 1, i, false));
                }
            }
        }
        offer(i + 1, (lost + 1, count, i, true));
    }
    let mut cuts = vec![n];
    let (mut i, mut lost) = (n, false);
    while i > 0 {
        let (_, _, from, unknown) = best[i].expect("頭からたどれる");
        // 知らない字が続く所は、つないだままにする
        if !(unknown && lost) && i != n && free(i) {
            cuts.push(i);
        }
        (i, lost) = (from, unknown);
    }
    cuts.push(0);
    cuts.reverse();
    cuts.windows(2).map(|w| &run[at[w[0]]..at[w[1]]]).collect()
}

/// 語の切れ目に [`BREAK`] を入れる（タイ文字の並びの中だけ。英数字・記号・空白・`{…}` はそのまま）
pub fn with_breaks(s: &str) -> String {
    if s.chars().filter(|c| is_thai(*c)).count() <= SHORT {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len() * 5 / 4);
    let mut rest = s;
    while let Some(i) = rest.find(is_thai) {
        let end = rest[i..].find(|c| !is_thai(c) && !matches!(c, 'ๆ' | 'ฯ')).map_or(rest.len(), |e| i + e);
        out.push_str(&rest[..i]);
        for (k, w) in split(&rest[i..end]).into_iter().enumerate() {
            if k > 0 {
                out.push(BREAK);
            }
            out.push_str(w);
        }
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

/// 切れ目が入る長い文の中の、語の一覧にない所（語の途中で切れたり、長く続いて折り返せなかったりする）。一覧に足りない語を見つけるための試験用
#[cfg(test)]
#[allow(dead_code)] // マクロのクレートの試験では使わない
pub(crate) fn unknown(s: &str) -> Vec<String> {
    if s.chars().filter(|c| is_thai(*c)).count() <= SHORT {
        return Vec::new();
    }
    with_breaks(s).replace("ฯลฯ", "").split(|c| !is_thai(c)).filter(|w| !w.is_empty() && !words().0.contains(w)).map(String::from).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn breaks_go_between_words() {
        let show = |s: &str| with_breaks(s).replace(BREAK, "|");
        assert_eq!(show("ไฟล์ที่เลือกอ่านไม่ได้เพราะเสียหาย"), "ไฟล์|ที่|เลือก|อ่าน|ไม่|ได้|เพราะ|เสียหาย");
        // 短い文（名前になることがある）には入れない
        assert_eq!(show("ไทม์ไลน์ {n}"), "ไทม์ไลน์ {n}");
        // 英数字・記号・差し込みの前後は、もとの空白のまま。ๆ は前の語に付く
        assert_eq!(show("ไฟล์ {name} (4K) อ่านไม่ได้ และไฟล์อื่นๆ ก็อ่านไม่ได้"), "ไฟล์ {name} (4K) อ่าน|ไม่|ได้ และ|ไฟล์|อื่นๆ ก็|อ่าน|ไม่|ได้");
        // 知らない語の中には入れない。記号 (母音・声調) の前でも切らない
        assert_eq!(show("เลือกฃฃฃ่ฃฃไฟล์ที่เลือกอ่านไม่ได้"), "เลือก|ฃฃฃ่ฃฃ|ไฟล์|ที่|เลือก|อ่าน|ไม่|ได้");
        // 入れた空白を除けば、もとの文に戻る
        let s = "ส่งออกวิดีโอไปยังโฟลเดอร์ที่เลือกไว้ไม่ได้: {e}";
        assert_eq!(with_breaks(s).replace(BREAK, ""), s);
    }
}
