//! パソコンに入っているフォントの一覧（文字の「フォント」の選択用）。
//!
//! - システム全体のフォント（%WINDIR%\Fonts）と、ユーザーごとのフォント（%LOCALAPPDATA%\Microsoft\Windows\Fonts と
//!   %APPDATA%\Microsoft\Windows\Fonts）を調べる（fontdb。ファイルはメモリーに写して名前の表だけを読むので、全部は読み込まない）
//! - ファミリー（英語の名前、なければ最初の名前）ごとにまとめ、その中にスタイル（Regular・Bold など）を並べる。
//!   名前は「タイポグラフィック ファミリー名」(name ID 16) を優先する（游ゴシックの Light〜Bold が 1 つのファミリーになる）
//! - 画面に出す名前は日本語の名前があればそれ。検索は日本語・英語のどの名前でも当たる
//! - 1 回だけ調べて覚える（`preload` で裏で調べ始め、`ready` で出来たかを見る）
//!
//! プロジェクトに書くフォントの指定（`TextStyle::font`）は、フォントのフォルダにあるならファイル名、
//! ほかの場所なら絶対パス。フォントの集まり（.ttc）の 2 つ目以降は後ろに `#番号` を付ける（例 "YuGothM.ttc#1"）

use resvg::usvg::fontdb;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// 1 つの書体（ファミリーの中の 1 つのスタイル）
#[derive(Clone, Debug)]
pub struct FontFace {
    /// プロジェクトに書く指定（`TextStyle::font`）
    pub spec: String,
    /// スタイルの名前（英語。例 "Bold"）
    pub style: String,
    /// 太さ（100〜900）
    pub weight: u16,
    pub italic: bool,
}

/// フォントのファミリー
#[derive(Clone, Debug)]
pub struct FontFamily {
    /// まとめる名前（英語の名前。お気に入りに書く）
    pub key: String,
    /// 画面に出す名前（日本語の名前があればそれ）
    pub name: String,
    /// ほかの言語の名前（`name` と `key` 以外）
    pub other_names: Vec<String>,
    /// スタイル（太さ・斜体の順）
    pub faces: Vec<FontFace>,
    /// 検索用（全部の名前を `normalize` してつないだもの）
    search: String,
}

impl FontFamily {
    /// 見本に使う書体: 標準の太さ (400) に近い、斜体でないもの
    pub fn regular(&self) -> &FontFace {
        self.faces.iter().min_by_key(|f| (f.italic, (f.weight as i32 - 400).abs())).expect("書体が 1 つはある")
    }

    /// 太さ・斜体がいちばん近い書体（ファミリーを変えたときに太さを保つ）
    pub fn closest(&self, weight: u16, italic: bool) -> &FontFace {
        self.faces.iter().min_by_key(|f| (f.italic != italic, (f.weight as i32 - weight as i32).abs())).expect("書体が 1 つはある")
    }

    /// 検索の言葉に当てはまるか（空白で区切った言葉のすべてが、どれかの名前に含まれる）
    pub fn matches(&self, query: &str) -> bool {
        query.split_whitespace().map(normalize).all(|q| q.is_empty() || self.search.contains(&q))
    }
}

/// 検索のために名前をそろえる: 小文字・全角の英数字を半角・カタカナ（半角も）をひらがな・空白と - _ を除く
pub fn normalize(s: &str) -> String {
    const HALF: &str = "ｦｧｨｩｪｫｬｭｮｯｰｱｲｳｴｵｶｷｸｹｺｻｼｽｾｿﾀﾁﾂﾃﾄﾅﾆﾇﾈﾉﾊﾋﾌﾍﾎﾏﾐﾑﾒﾓﾔﾕﾖﾗﾘﾙﾚﾛﾜﾝ";
    const FULL: &str = "をぁぃぅぇぉゃゅょっーあいうえおかきくけこさしすせそたちつてとなにぬねのはひふへほまみむめもやゆよらりるれろわん";
    let mut out = String::new();
    for c in s.chars() {
        let c = match c as u32 {
            0xFF01..=0xFF5E => char::from_u32(c as u32 - 0xFEE0).unwrap_or(c),
            0x30A1..=0x30F6 => char::from_u32(c as u32 - 0x60).unwrap_or(c),
            0x3000 => ' ',
            0xFF66..=0xFF9D => HALF.chars().position(|h| h == c).and_then(|i| FULL.chars().nth(i)).unwrap_or(c),
            // 半角の濁点・半濁点: 前の字に付ける
            0xFF9E | 0xFF9F => {
                let semi = c as u32 == 0xFF9F;
                if let Some(prev) = out.pop() {
                    let voiced = "かきくけこさしすせそたちつてとはひふへほ".contains(prev);
                    let p = match (semi, voiced, "はひふへほ".contains(prev)) {
                        (false, true, _) => char::from_u32(prev as u32 + 1).unwrap_or(prev),
                        (true, _, true) => char::from_u32(prev as u32 + 2).unwrap_or(prev),
                        (false, _, _) if prev == 'う' => 'ゔ',
                        _ => prev,
                    };
                    out.push(p);
                }
                continue;
            }
            _ => c,
        };
        if !(c.is_whitespace() || c == '-' || c == '_') {
            out.extend(c.to_lowercase());
        }
    }
    out
}

/// 指定（"name.ttc#2"）をファイルの名前（またはパス）と番号に分ける
pub fn split_spec(spec: &str) -> (&str, u32) {
    if let Some((name, idx)) = spec.rsplit_once('#')
        && !idx.is_empty()
        && idx.chars().all(|c| c.is_ascii_digit())
        && let Ok(i) = idx.parse()
    {
        return (name, i);
    }
    (spec, 0)
}

/// フォントのフォルダ（システム全体・ユーザーごと）。この順に探す
#[cfg(not(windows))]
pub fn font_dirs() -> Vec<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    if cfg!(target_os = "macos") {
        let mut v: Vec<PathBuf> = ["/System/Library/Fonts", "/System/Library/Fonts/Supplemental", "/Library/Fonts"].map(PathBuf::from).to_vec();
        v.extend(home.map(|h| h.join("Library/Fonts")));
        v
    } else {
        let mut v: Vec<PathBuf> = ["/usr/share/fonts", "/usr/local/share/fonts"].map(PathBuf::from).to_vec();
        v.extend(lemonteavideo_core::dirs::local().map(|d| d.join("fonts")));
        v.extend(home.map(|h| h.join(".fonts")));
        v
    }
}

/// フォントのフォルダ（システム全体・ユーザーごと）。この順に探す
#[cfg(windows)]
pub fn font_dirs() -> Vec<PathBuf> {
    let windir = std::env::var_os("WINDIR").or_else(|| std::env::var_os("SYSTEMROOT")).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("C:\\Windows"));
    let mut v = vec![windir.join("Fonts")];
    if let Some(d) = std::env::var_os("LOCALAPPDATA") {
        v.push(PathBuf::from(d).join("Microsoft\\Windows\\Fonts"));
    }
    if let Some(d) = std::env::var_os("APPDATA") {
        v.push(PathBuf::from(d).join("Microsoft\\Windows\\Fonts"));
    }
    v
}

/// `name` という名前のフォントのファイル: フォントのフォルダの中、なければ同梱のもの。
/// Windows のほかでは、フォントのフォルダの中がフォルダで分かれているので、その中も探す
pub fn locate(name: &str) -> Option<PathBuf> {
    font_dirs().iter().map(|d| d.join(name)).find(|p| p.is_file()).or_else(|| nested(name)).or_else(|| lemonteavideo_core::dirs::bundled_fonts().map(|d| d.join(name)).filter(|p| p.is_file()))
}

/// フォントのフォルダの、下のフォルダも含めた中から（1 回だけ調べて覚える。シンボリックリンクのフォルダはたどらない）
#[cfg(not(windows))]
fn nested(name: &str) -> Option<PathBuf> {
    fn walk(d: &Path, depth: usize, out: &mut HashMap<std::ffi::OsString, PathBuf>) {
        for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
            match e.file_type() {
                Ok(t) if t.is_dir() && depth < 6 => walk(&e.path(), depth + 1, out),
                Ok(t) if !t.is_dir() => _ = out.entry(e.file_name()).or_insert_with(|| e.path()),
                _ => {}
            }
        }
    }
    static ALL: OnceLock<HashMap<std::ffi::OsString, PathBuf>> = OnceLock::new();
    let all = ALL.get_or_init(|| {
        let mut m = HashMap::new();
        font_dirs().iter().for_each(|d| walk(d, 0, &mut m));
        m
    });
    all.get(std::ffi::OsStr::new(name)).cloned()
}

#[cfg(windows)]
fn nested(_name: &str) -> Option<PathBuf> {
    None
}

/// ファイルと番号から指定を作る: フォントのフォルダにあるならファイル名、ほかは絶対パス
pub fn spec_of(path: &Path, index: u32) -> String {
    let dirs = font_dirs();
    let in_dir = path.parent().is_some_and(|p| dirs.iter().any(|d| same_dir(d, p))) || path.file_name().and_then(|n| n.to_str()).and_then(nested).is_some_and(|p| p == path);
    let base = match (in_dir, path.file_name()) {
        (true, Some(n)) => n.to_string_lossy().into_owned(),
        _ => path.to_string_lossy().into_owned(),
    };
    if index == 0 { base } else { format!("{base}#{index}") }
}

fn same_dir(a: &Path, b: &Path) -> bool {
    let n = |p: &Path| p.to_string_lossy().trim_end_matches(['\\', '/']).to_lowercase();
    n(a) == n(b)
}

static LIST: OnceLock<Vec<FontFamily>> = OnceLock::new();

/// 裏で一覧を調べ始める（画面を開いたときに待たないように）
pub fn preload() {
    if LIST.get().is_none() {
        std::thread::Builder::new().name("font-list".into()).spawn(|| {
            list();
        }).ok();
    }
}

/// 調べ終わっていれば一覧
pub fn ready() -> Option<&'static [FontFamily]> {
    LIST.get().map(Vec::as_slice)
}

/// 一覧（まだなら調べ終わるまで待つ）
pub fn list() -> &'static [FontFamily] {
    LIST.get_or_init(|| {
        let t = std::time::Instant::now();
        let mut db = fontdb::Database::new();
        db.load_system_fonts();
        let v = build(&db);
        eprintln!("フォントの一覧: {} ファミリー ({} 書体) {:.0} ms", v.len(), v.iter().map(|f| f.faces.len()).sum::<usize>(), t.elapsed().as_secs_f64() * 1000.0);
        v
    })
}

/// 指定のファミリーと書体（一覧を調べ終わっていなければ None）
pub fn find(spec: &str) -> Option<(&'static FontFamily, &'static FontFace)> {
    let list = ready()?;
    let want = spec.to_lowercase();
    list.iter().find_map(|fam| fam.faces.iter().find(|f| f.spec.to_lowercase() == want).map(|f| (fam, f)))
}

const LANG_EN: u16 = 0x0409;

/// 一覧に出す名前の言語（画面の言語。フォントにその言語の名前がなければ英語の名前）
fn name_lang() -> u16 {
    use lemonteavideo_i18n::Lang;
    match lemonteavideo_i18n::lang() {
        Lang::Ja | Lang::JaEasy => 0x0411,
        Lang::En => LANG_EN,
        Lang::ZhHans => 0x0804,
        Lang::ZhHant => 0x0404,
        Lang::Ko => 0x0412,
        Lang::Th => 0x041E,
    }
}

/// 新しく作る文字のクリップのフォントの指定。画面の言語が中国語・韓国語・タイ語なら、その言語の字がある Windows のフォント
/// （空 = 既定のフォントは日本語用で、簡体字・ハングル・タイ文字がない。Windows のほかでは、同梱のフォントの、その言語の書体）。
/// ほかの言語とフォントがない PC では空。
/// 指定としてプロジェクトに書くので、ほかの言語の画面で開いても同じに見える
pub fn new_text_spec() -> String {
    use lemonteavideo_i18n::Lang;
    let name = match lemonteavideo_i18n::lang() {
        Lang::Ja | Lang::JaEasy | Lang::En => return String::new(),
        Lang::ZhHans => if cfg!(windows) { "msyhbd.ttc" } else { "NotoSansCJK-Regular.ttc#2" },
        Lang::ZhHant => if cfg!(windows) { "msjhbd.ttc" } else { "NotoSansCJK-Regular.ttc#3" },
        Lang::Ko => if cfg!(windows) { "malgunbd.ttf" } else { "NotoSansCJK-Regular.ttc#1" },
        Lang::Th => return thai_spec(),
    };
    if locate(split_spec(name).0).is_some() { name.into() } else { String::new() }
}

/// タイ文字のフォントの指定（同梱のフォントにはタイ文字がない）。太字がなければ、画面に使うもの。それもない PC では空
fn thai_spec() -> String {
    let bold = if cfg!(windows) { "LeelaUIb.ttf" } else { "NotoSansThai-Bold.ttf" };
    if locate(bold).is_some() { bold.into() } else { lemonteavideo_core::dirs::thai_font().map_or_else(String::new, |p| spec_of(&p, 0)) }
}

/// 文字起こしの 1 行 `text`（字幕など。`spoken` は話している言葉の whisper の名前）の、フォントの指定の候補（先のものほどよい。空 = 既定のフォント）。
/// この PC にあるものだけ。文の字がそろっているものを `TextRenderer::covering` で選ぶ。
/// 画面の言語では決めない（日本語の画面でも、韓国語の声を文字にすることがある。既定のフォントにハングルはない）。
/// 自動で見分けた文字起こしには、`spoken` と違う言葉の行も混ざるので、文字で分かるものは行の文字で決め、英字だけの行などを `spoken` で決める
pub fn specs_for_line(text: &str, spoken: &str) -> Vec<String> {
    use lemonteavideo_core::script::*;
    let (screen, th) = (new_text_spec(), thai_spec());
    let (sc, tc, ko, latin) = if cfg!(windows) {
        ("msyhbd.ttc", "msjhbd.ttc", "malgunbd.ttf", "segoeuib.ttf")
    } else {
        ("NotoSansCJK-Regular.ttc#2", "NotoSansCJK-Regular.ttc#3", "NotoSansCJK-Regular.ttc#1", "NotoSansCJK-Regular.ttc")
    };
    // 中国語の画面では、その字体（簡体字・繁体字）のフォント。簡体字のフォントには、繁体字もある
    let zh = if spoken == "yue" || screen == tc { tc } else { sc };
    let has = |f: fn(char) -> bool| text.chars().any(f);
    let own = if has(is_kana) {
        ""
    } else if has(is_hangul) {
        ko
    } else if has(is_thai) {
        th.as_str()
    } else if has(is_han) {
        // 中国語の行に混ざる「α」などは、中国語のフォントにもある
        if spoken == "ja" { "" } else { zh }
    } else if has(is_cyrillic_or_greek) {
        // 日本語のフォントのキリル文字・ギリシャ文字は全角の幅で、間のびする
        latin
    } else {
        match spoken {
            "ja" => "",
            "zh" | "yue" => zh,
            "ko" => ko,
            "th" => th.as_str(),
            // 日本語・中国語・韓国語のフォントには、声調の記号の付いた字の一部がなく、行ごとに違うフォントになってしまう
            "vi" => latin,
            // キリル文字・ギリシャ文字の行とそろえる
            "ru" | "uk" | "be" | "bg" | "mk" | "sr" | "kk" | "tg" | "tt" | "ba" | "mn" | "el" => latin,
            _ => screen.as_str(),
        }
    };
    let mut v: Vec<String> = Vec::new();
    for s in [own, screen.as_str(), "", latin, sc, ko, th.as_str()] {
        if crate::text::font_available(s) && !v.iter().any(|x| x == s) {
            v.push(s.into());
        }
    }
    v
}

/// name 表から読んだ名前
#[derive(Default)]
struct Names {
    /// (言語, 名前)。name ID 16（なければ 1）
    families: Vec<(u16, String)>,
    /// スタイル（英語。name ID 17、なければ 2）
    style: Option<String>,
}

fn read_names(data: &[u8], index: u32) -> Option<Names> {
    let face = ttf_parser::Face::parse(data, index).ok()?;
    let mut typo = Vec::new();
    let mut legacy = Vec::new();
    let (mut sub17, mut sub2, mut sub_any) = (None, None, None);
    for n in face.names() {
        // Windows（Unicode）の名前だけ文字列にできる。Mac の名前は英語として扱う
        let Some(s) = n.to_string() else { continue };
        let s = s.trim().to_string();
        if s.is_empty() {
            continue;
        }
        let lang = if n.platform_id == ttf_parser::PlatformId::Windows { n.language_id } else { LANG_EN };
        match n.name_id {
            ttf_parser::name_id::TYPOGRAPHIC_FAMILY => typo.push((lang, s)),
            ttf_parser::name_id::FAMILY => legacy.push((lang, s)),
            ttf_parser::name_id::TYPOGRAPHIC_SUBFAMILY if lang == LANG_EN => sub17 = sub17.or(Some(s)),
            ttf_parser::name_id::SUBFAMILY if lang == LANG_EN => sub2 = sub2.or(Some(s)),
            ttf_parser::name_id::SUBFAMILY => sub_any = sub_any.or(Some(s)),
            _ => {}
        }
    }
    let families = if typo.is_empty() { legacy } else { typo };
    Some(Names { families, style: sub17.or(sub2).or(sub_any) })
}

fn build(db: &fontdb::Database) -> Vec<FontFamily> {
    let mut map: HashMap<String, FontFamily> = HashMap::new();
    for face in db.faces() {
        let path = match &face.source {
            fontdb::Source::File(p) => p.clone(),
            fontdb::Source::SharedFile(p, _) => p.clone(),
            _ => continue,
        };
        let names = db.with_face_data(face.id, read_names).flatten().unwrap_or_default();
        let mut fams = names.families;
        if fams.is_empty() {
            fams = face.families.iter().map(|(n, l)| (if l.primary_language() == "English" { LANG_EN } else { 0 }, n.clone())).collect();
        }
        let Some(key) = fams.iter().find(|f| f.0 == LANG_EN).or(fams.first()).map(|f| f.1.clone()) else { continue };
        // 縦書き用の名前（"@" で始まる）は出さない
        if key.starts_with('@') {
            continue;
        }
        let ja = fams.iter().find(|f| f.0 == name_lang()).map(|f| f.1.clone());
        let weight = face.weight.0;
        let italic = face.style != fontdb::Style::Normal;
        let style = names.style.unwrap_or_else(|| weight_name(weight, italic));
        let fam = map.entry(key.to_lowercase()).or_insert_with(|| FontFamily { key: key.clone(), name: ja.clone().unwrap_or_else(|| key.clone()), other_names: Vec::new(), faces: Vec::new(), search: String::new() });
        for (_, n) in &fams {
            if *n != fam.key && *n != fam.name && !fam.other_names.contains(n) {
                fam.other_names.push(n.clone());
            }
        }
        // 同じスタイルが別のファイル（システムとユーザーの両方など）にもあれば、先に見つけた方
        if fam.faces.iter().any(|f| f.style.eq_ignore_ascii_case(&style)) {
            continue;
        }
        fam.faces.push(FontFace { spec: spec_of(&path, face.index), style, weight, italic });
    }
    let mut v: Vec<FontFamily> = map.into_values().collect();
    for f in &mut v {
        f.faces.sort_by(|a, b| (a.weight, a.italic, &a.style).cmp(&(b.weight, b.italic, &b.style)));
        let mut s = normalize(&f.key);
        for n in std::iter::once(&f.name).chain(&f.other_names) {
            s.push('\n');
            s.push_str(&normalize(n));
        }
        f.search = s;
    }
    v.sort_by_cached_key(|f| (f.name.to_lowercase(), f.key.clone()));
    v
}

/// 太さの名前（name 表にスタイルの名前がないとき）
fn weight_name(w: u16, italic: bool) -> String {
    let n = match w {
        0..=149 => "Thin",
        150..=249 => "ExtraLight",
        250..=349 => "Light",
        350..=449 => "Regular",
        450..=549 => "Medium",
        550..=649 => "SemiBold",
        650..=749 => "Bold",
        750..=849 => "ExtraBold",
        _ => "Black",
    };
    if italic { format!("{n} Italic") } else { n.to_string() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spec_split_and_build() {
        assert_eq!(split_spec("YuGothM.ttc#1"), ("YuGothM.ttc", 1));
        assert_eq!(split_spec("YuGothB.ttc"), ("YuGothB.ttc", 0));
        assert_eq!(split_spec("C:\\a#b\\x.ttf"), ("C:\\a#b\\x.ttf", 0));
        assert_eq!(split_spec("x.ttf#"), ("x.ttf#", 0));
        assert_eq!(locate(lemonteavideo_core::dirs::BUNDLED_FONT).map(|p| p.is_file()), Some(true), "同梱のフォント");
        assert_eq!(locate("NoSuchFont.ttf"), None);
        let sys = font_dirs()[0].join("arial.ttf");
        assert_eq!(spec_of(&sys, 0), "arial.ttf");
        assert_eq!(spec_of(&sys, 2), "arial.ttf#2");
        assert_eq!(spec_of(Path::new("D:\\fonts\\my.otf"), 0), "D:\\fonts\\my.otf");
    }

    /// この PC にないフォントの文字は、既定のフォントで描く（別の PC で作ったプロジェクト）
    #[test]
    fn missing_font_falls_back_to_default() {
        use crate::text::{TextRenderer, font_available};
        assert!(!font_available("NoSuchFont-Bold.ttf") && !font_available("NoSuchFont.ttc#2") && font_available(""));
        let mut r = TextRenderer::default();
        let def = lemonteavideo_core::TextStyle::default();
        let Ok(a) = r.render("テスト", &def) else { return }; // フォントのない環境
        let b = r.render("テスト", &lemonteavideo_core::TextStyle { font: "NoSuchFont-Bold.ttf".into(), ..def.clone() }).expect("既定で描く");
        assert_eq!(a, b);
    }

    /// 字幕のフォントは、話している言葉の字があるもの。既定のフォントで足りる言葉では、既定のまま（フォントの名前は Windows のもの）
    #[test]
    fn subtitle_fonts_have_the_letters() {
        use crate::text::{TextRenderer, font_available};
        let mut r = TextRenderer::default();
        if r.covers("あ", "").is_err() {
            return; // フォントのない環境
        }
        for (lang, text, font) in [
            ("ja", "今日は晴れていて、とても気持ちのいい一日です。", ""),
            ("en", "Don't worry — it's “fine” ♪", ""),
            ("fr", "Ça va être très long, cœur à cœur", ""),
            // キリル文字・ギリシャ文字は、日本語のフォントでは全角の幅なので使わない
            ("ru", "Спасибо за просмотр", "segoeuib.ttf"),
            ("uk", "Дякую за перегляд", "segoeuib.ttf"),
            ("el", "Ευχαριστώ πολύ", "segoeuib.ttf"),
            ("ko", "오늘 와주셔서 정말 감사합니다", "malgunbd.ttf"),
            ("zh", "这个夜晚为什么这么长", "msyhbd.ttc"),
            ("yue", "我哋今晚好開心", "msjhbd.ttc"),
            ("th", "ขอบคุณครับ", "LeelaUIb.ttf"),
            ("vi", "Cảm ơn các bạn đã xem", "segoeuib.ttf"),
            ("vi", "Xin chào", "segoeuib.ttf"),
            // 見えない字・壊れた字では、フォントを替えない
            ("ja", "ありがとう\u{200b}\u{fffd}", ""),
            // 自動で見分けた文字起こしには、ほかの言葉の行も混ざる
            ("ja", "안녕하세요", "malgunbd.ttf"),
            ("ja", "谢谢大家，我们明天见", "msyhbd.ttc"),
            ("ja", "乾杯", ""),
            ("zh", "ありがとうございます", ""),
            ("en", "谢谢大家", "msyhbd.ttc"),
            // 英字だけの行は、まわりの行とそろえる
            ("ko", "OK", "malgunbd.ttf"),
            ("ru", "OK, 2027", "segoeuib.ttf"),
            ("el", "YouTube", "segoeuib.ttf"),
            // 中国語の行に混ざる、ギリシャ文字・キリル文字
            ("zh", "α 和 β 的区别", "msyhbd.ttc"),
            ("yue", "α 同 β 嘅分別", "msjhbd.ttc"),
            ("zh", "Я 是俄语字母", "msyhbd.ttc"),
        ] {
            let specs = specs_for_line(text, lang);
            let chosen = r.covering(text, &specs);
            if cfg!(windows) && font_available(font) {
                assert_eq!(chosen, font, "{lang}: {text}");
            }
            // ほかの OS の同梱のフォントにないのは、タイ文字と、アクセントの付いたギリシャ文字だけ。OS のフォントにあれば、それを選ぶ
            let seen: String = text.chars().filter(|c| !"\u{200b}\u{fffd}".contains(*c)).collect();
            let nowhere = matches!(lang, "th" | "el") && !specs.iter().any(|s| r.covers(&seen, s).unwrap());
            assert!(cfg!(windows) || nowhere || r.covers(&seen, &chosen).unwrap(), "{lang}: {text} → {chosen}");
        }
        // どのフォントにも字がなければ、その言葉のもの
        assert_eq!(r.covering("\u{10ffff}", &specs_for_line("\u{10ffff}", "ja")), "");
    }

    #[test]
    fn normalize_for_search() {
        assert_eq!(normalize("Yu Gothic"), "yugothic");
        assert_eq!(normalize("ＢＩＺ　ＵＤゴシック"), "bizudごしっく");
        assert_eq!(normalize("Noto-Sans_JP"), "notosansjp");
        assert_eq!(normalize("HGｺﾞｼｯｸE"), "hgごしっくe");
        assert_eq!(normalize("ﾊﾟﾋﾟﾌﾟ ｳﾞ"), "ぱぴぷゔ");
    }

    #[test]
    fn system_fonts_have_japanese_and_english_names() {
        let list = list();
        if list.is_empty() {
            return; // フォントのない環境
        }
        // どのファミリーにも書体があり、指定から引ける
        for f in list {
            assert!(!f.faces.is_empty(), "{}", f.key);
        }
        // Windows の日本語版なら游ゴシック: 日本語でも英語でも当たり、Light〜Bold が 1 つにまとまる
        if let Some(yu) = list.iter().find(|f| f.key == "Yu Gothic") {
            assert_eq!(yu.name, "游ゴシック");
            assert!(yu.matches("ゴシック") && yu.matches("yugothic") && yu.matches("YU GOTH") && yu.matches("游"));
            assert!(yu.faces.iter().any(|f| f.weight >= 700), "{:?}", yu.faces);
            assert!(yu.faces.len() >= 3, "{:?}", yu.faces);
            let bold = yu.closest(700, false);
            assert!(bold.style.contains("Bold"), "{bold:?}");
            assert_eq!(find(&bold.spec).map(|(f, _)| f.key.as_str()), Some("Yu Gothic"));
        }
        // 文字の描画でも読める
        let face = list.iter().find(|f| f.key == "Arial").map(|f| f.regular().spec.clone());
        if let Some(spec) = face {
            let mut r = crate::text::TextRenderer::default();
            let st = lemonteavideo_core::TextStyle { font: spec, ..Default::default() };
            assert!(r.render("Abc", &st).is_ok());
        }
    }
}
