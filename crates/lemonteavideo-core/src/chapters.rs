//! マーカーを書き出す: チャプター（動画サイトのチャプター / FFMETADATA / Matroska チャプター XML）と、
//! マーカーの一覧（テキスト / CSV）。
//!
//! - チャプターの 3 形式は「チャプターとして書き出す」マーカーだけを使う。各チャプターは次のチャプターの
//!   直前まで、最後のものはタイムラインの終わりまで
//! - テキスト・CSV はすべてのマーカー（チャプターにしないものも含む）。範囲マーカー（`Marker::duration`）も始まりの時刻で書く

use crate::project::Marker;
use crate::time::Rational;

#[derive(Debug, Clone, PartialEq)]
pub struct ChapterExport {
    pub text: String,
    pub warnings: Vec<String>,
}

fn chapters(markers: &[Marker]) -> Vec<&Marker> {
    let mut v: Vec<&Marker> = markers.iter().filter(|m| m.chapter).collect();
    v.sort_by(|a, b| a.time.cmp(&b.time));
    v
}

/// 動画サイトのチャプターの時刻の桁数。いちばん遅い時刻（`max_secs`）に揃える:
/// 10 分未満は `M:SS`、1 時間未満は `MM:SS`、10 時間未満は `H:MM:SS`、それ以上は `HH:MM:SS`
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum YtWidth {
    M,
    Mm,
    H,
    Hh,
}

impl YtWidth {
    fn for_max(max_secs: i64) -> YtWidth {
        match max_secs {
            s if s < 600 => YtWidth::M,
            s if s < 3600 => YtWidth::Mm,
            s if s < 36000 => YtWidth::H,
            _ => YtWidth::Hh,
        }
    }
}

fn floor_secs(t: Rational) -> i64 {
    t.as_f64().max(0.0).floor() as i64
}

fn yt_time(t: Rational, w: YtWidth) -> String {
    let s = floor_secs(t);
    match w {
        YtWidth::M => format!("{}:{:02}", s / 60, s % 60),
        YtWidth::Mm => format!("{:02}:{:02}", s / 60, s % 60),
        YtWidth::H => format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60),
        YtWidth::Hh => format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60),
    }
}

/// `HH:MM:SS.nnnnnnnnn`（Matroska チャプター XML 用）
fn hms_nanos(t: Rational) -> String {
    let ns = (t.as_f64().max(0.0) * 1e9).round() as i64;
    format!("{:02}:{:02}:{:02}.{:09}", ns / 3_600_000_000_000, ns / 60_000_000_000 % 60, ns / 1_000_000_000 % 60, ns % 1_000_000_000)
}

/// 動画サイトのチャプター形式（`0:00 タイトル`）。概要欄に貼るとチャプターになる。
/// 時刻は、いちばん遅いチャプターの時刻に合わせて短くする（`YtWidth`）。
/// 多くの動画サイトの条件（0:00 開始、3 個以上、各 10 秒以上）を満たさない場合は警告を返す。
pub fn description(markers: &[Marker], duration: Rational) -> ChapterExport {
    let (cs, mut warnings) = inside(markers, duration);
    let long = YtWidth::for_max(cs.last().map(|m| floor_secs(m.time)).unwrap_or(0));
    let mut lines = Vec::new();
    if cs.first().map(|m| m.time.as_f64() >= 1.0).unwrap_or(true) {
        warnings.push(tr!("先頭のチャプターが 0:00 ではないため、0:00 の行を補いました").into());
        lines.push(format!("{} {}", yt_time(Rational::ZERO, long), "Intro"));
    }
    for m in &cs {
        lines.push(format!("{} {}", yt_time(m.time, long), m.name));
    }
    if lines.len() < 3 {
        warnings.push(tr!("概要欄のチャプターとして使うには、多くの動画サイトで 3 個以上必要です").into());
    }
    let mut times: Vec<f64> = if lines.len() > cs.len() { vec![0.0] } else { vec![] };
    times.extend(cs.iter().map(|m| m.time.as_f64()));
    times.push(duration.as_f64());
    for w in times.windows(2) {
        if w[1] - w[0] < 10.0 {
            warnings.push(tf!("{} 付近のチャプターが 10 秒未満です", yt_time(Rational::from_seconds_f64(w[0], 1000), long)));
        }
    }
    ChapterExport { text: lines.join("\n") + "\n", warnings }
}

/// タイムラインの終わりより前のチャプターだけにする (終わりより後ろに残ったマーカーを書くと、終わりが始まりより前の
/// チャプターになって、ファイルが読めない)。除いたら知らせる
fn inside(markers: &[Marker], duration: Rational) -> (Vec<&Marker>, Vec<String>) {
    let all = chapters(markers);
    let n = all.len();
    let cs: Vec<&Marker> = all.into_iter().filter(|m| m.time < duration).collect();
    let out = n - cs.len();
    let warnings = if out > 0 { vec![tf!("タイムラインの終わりより後ろにあるチャプター {out} 個は書きませんでした")] } else { Vec::new() };
    (cs, warnings)
}

fn ffmeta_escape(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        if matches!(c, '=' | ';' | '#' | '\\' | '\n') {
            o.push('\\');
        }
        o.push(c);
    }
    o
}

/// FFMETADATA 形式（`ffmpeg -i in -i chapters.txt -map_metadata 1 -map_chapters 1 ...` で使う）
pub fn ffmetadata(markers: &[Marker], duration: Rational) -> ChapterExport {
    let (cs, warnings) = inside(markers, duration);
    let ms = |t: Rational| (t.as_f64() * 1000.0).round() as i64;
    let mut out = String::from(";FFMETADATA1\n");
    for (i, m) in cs.iter().enumerate() {
        let end = cs.get(i + 1).map(|n| n.time).unwrap_or(duration);
        out.push_str(&format!(
            "\n[CHAPTER]\nTIMEBASE=1/1000\nSTART={}\nEND={}\ntitle={}\n",
            ms(m.time),
            ms(end),
            ffmeta_escape(&m.name)
        ));
    }
    ChapterExport { text: out, warnings }
}

fn xml_escape(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            '\'' => o.push_str("&apos;"),
            _ => o.push(c),
        }
    }
    o
}

/// Matroska のチャプター XML 形式（MKV の作成ツールにそのまま読み込める）
pub fn matroska_xml(markers: &[Marker], duration: Rational) -> ChapterExport {
    let (cs, warnings) = inside(markers, duration);
    let mut out = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE Chapters SYSTEM \"matroskachapters.dtd\">\n<Chapters>\n  <EditionEntry>\n");
    for (i, m) in cs.iter().enumerate() {
        let end = cs.get(i + 1).map(|n| n.time).unwrap_or(duration);
        out.push_str(&format!(
            "    <ChapterAtom>\n      <ChapterTimeStart>{}</ChapterTimeStart>\n      <ChapterTimeEnd>{}</ChapterTimeEnd>\n      <ChapterDisplay>\n        <ChapterString>{}</ChapterString>\n        <ChapterLanguage>und</ChapterLanguage>\n      </ChapterDisplay>\n    </ChapterAtom>\n",
            hms_nanos(m.time),
            hms_nanos(end),
            xml_escape(&m.name)
        ));
    }
    out.push_str("  </EditionEntry>\n</Chapters>\n");
    ChapterExport { text: out, warnings }
}

fn all_sorted(markers: &[Marker]) -> Vec<&Marker> {
    let mut v: Vec<&Marker> = markers.iter().collect();
    v.sort_by(|a, b| a.time.cmp(&b.time));
    v
}

fn one_line(s: &str) -> String {
    s.replace("\r\n", " ").replace(['\r', '\n', '\t'], " ")
}

/// `HH:MM:SS:FF`（29.97 などは 30 フレームで数える）。`drop` ならドロップフレームの `HH:MM:SS;FF`（30/1.001・60/1.001 だけ）
fn timecode(t: Rational, fps: Rational, drop: bool) -> String {
    crate::time::timecode(t.to_frames_round(fps), fps, drop)
}

/// マーカーのテキスト形式（ほかの編集ソフトのマーカーの書き出しと同じ並び。UTF-8・BOM 付き・CRLF）。
/// 見出しは `アセット名<TAB×3>インポイント<TAB×3>説明<TAB>`、各行は
/// `タイムライン名<TAB×3>HH:MM:SS:FF<TAB×3>説明<TAB×4>`。説明はマーカーの名前（空ならコメント）。
/// すべてのマーカーを時刻順に。改行とタブは空白にする
pub fn marker_text(markers: &[Marker], asset: &str, fps: Rational, drop: bool) -> ChapterExport {
    let mut out = String::from(tr!("\u{feff}アセット名\t\t\tインポイント\t\t\t説明\t\r\n"));
    let asset = one_line(asset);
    for m in all_sorted(markers) {
        let desc = if m.name.trim().is_empty() { &m.comment } else { &m.name };
        out.push_str(&format!("{asset}\t\t\t{}\t\t\t{}\t\t\t\t\r\n", timecode(m.time, fps, drop), one_line(desc)));
    }
    ChapterExport { text: out, warnings: vec![] }
}

fn csv_field(s: &str) -> String {
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

/// マーカーの CSV 形式（ほかの編集ソフトのマーカーの書き出しと同じ並び。UTF-8・BOM 付き・CRLF、
/// RFC 4180 の引用）。見出しは `マーカー名,説明,イン,アウト,デュレーション,マーカーの種類 :`（見本どおり）。
/// 説明はコメント、イン・アウト・デュレーションはタイムラインのフレームレートの `HH:MM:SS:FF`、種類は `コメント`。
/// 時点だけのマーカーは、アウトはインと同じ、デュレーションは 0。すべてのマーカーを時刻順に
pub fn marker_csv(markers: &[Marker], fps: Rational, drop: bool) -> ChapterExport {
    let mut out = String::from(tr!("\u{feff}マーカー名,説明,イン,アウト,デュレーション,マーカーの種類 :\r\n"));
    for m in all_sorted(markers) {
        out.push_str(&tf!(
            "{},{},{},{},{},コメント\r\n",
            csv_field(&m.name),
            csv_field(&m.comment),
            timecode(m.time, fps, drop),
            timecode(m.end(), fps, drop),
            timecode(m.duration, fps, false)
        ));
    }
    ChapterExport { text: out, warnings: vec![] }
}

/// マーカーを保存する形式
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MarkerFormat {
    /// 動画サイトのチャプター（`0:00 タイトル`）
    Description,
    /// FFMETADATA（chapters.txt）
    Ffmetadata,
    /// Matroska チャプター XML
    MatroskaXml,
    /// マーカーのテキスト
    Text,
    /// マーカーの CSV
    Csv,
}

impl MarkerFormat {
    pub const ALL: [MarkerFormat; 5] = [MarkerFormat::Description, MarkerFormat::Ffmetadata, MarkerFormat::MatroskaXml, MarkerFormat::Text, MarkerFormat::Csv];

    /// 「チャプターとして書き出す」マーカーだけを使うか（false ならすべてのマーカー）
    pub fn chapters_only(self) -> bool {
        matches!(self, MarkerFormat::Description | MarkerFormat::Ffmetadata | MarkerFormat::MatroskaXml)
    }

    pub fn extension(self) -> &'static str {
        match self {
            MarkerFormat::MatroskaXml => "xml",
            MarkerFormat::Csv => "csv",
            _ => "txt",
        }
    }

    /// 保存するときの既定のファイル名（`base` はタイムラインの名前など）
    pub fn default_file_name(self, base: &str) -> String {
        match self {
            MarkerFormat::Description => tf!("{base} チャプター.txt"),
            MarkerFormat::Ffmetadata => "chapters.txt".into(),
            MarkerFormat::MatroskaXml => tf!("{base} チャプター.xml"),
            MarkerFormat::Text => tf!("{base} マーカー.txt"),
            MarkerFormat::Csv => tf!("{base} マーカー.csv"),
        }
    }

    /// `duration` はタイムラインの長さ（最後のチャプターの終わり）。`name` はタイムラインの名前、
    /// `fps` はそのフレームレート、`drop` はドロップフレームで数えるか（テキスト形式・CSV のタイムコードに使う）
    pub fn export(self, markers: &[Marker], duration: Rational, name: &str, fps: Rational, drop: bool) -> ChapterExport {
        match self {
            MarkerFormat::Description => description(markers, duration),
            MarkerFormat::Ffmetadata => ffmetadata(markers, duration),
            MarkerFormat::MatroskaXml => matroska_xml(markers, duration),
            MarkerFormat::Text => marker_text(markers, name, fps, drop),
            MarkerFormat::Csv => marker_csv(markers, fps, drop),
        }
    }
}

/// 書き出し範囲 [t0, t1) のチャプター（範囲の先頭からの時刻に直す）。
/// 範囲の先頭が前のチャプターの途中なら、そのチャプターを先頭（0 秒）に置く
pub fn in_range(markers: &[Marker], t0: Rational, t1: Rational) -> Vec<Marker> {
    let cs = chapters(markers);
    let mut out: Vec<Marker> = Vec::new();
    if let Some(prev) = cs.iter().rev().find(|m| m.time <= t0) {
        out.push(Marker { time: Rational::ZERO, ..(*prev).clone() });
    }
    for m in cs.iter().filter(|m| m.time > t0 && m.time < t1) {
        out.push(Marker { time: m.time - t0, ..(*m).clone() });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk(t: i64, name: &str) -> Marker {
        Marker { id: format!("k{t}"), time: Rational::integer(t), name: name.into(), comment: String::new(), chapter: true, color: None, duration: Rational::ZERO }
    }

    #[test]
    fn range_shifts() {
        let ms = vec![mk(0, "A"), mk(100, "B"), mk(200, "C")];
        let r = in_range(&ms, Rational::integer(150), Rational::integer(250));
        assert_eq!(r.iter().map(|m| (m.time.as_f64(), m.name.as_str())).collect::<Vec<_>>(), vec![(0.0, "B"), (50.0, "C")]);
        let r = in_range(&ms, Rational::integer(100), Rational::integer(150));
        assert_eq!(r.iter().map(|m| (m.time.as_f64(), m.name.as_str())).collect::<Vec<_>>(), vec![(0.0, "B")]);
    }

    #[test]
    fn description_basic() {
        let ms = vec![mk(0, "オープニング"), mk(65, "1曲目"), mk(300, "2曲目")];
        let e = description(&ms, Rational::integer(600));
        assert_eq!(e.text, "0:00 オープニング\n1:05 1曲目\n5:00 2曲目\n");
        assert!(e.warnings.is_empty(), "{:?}", e.warnings);
    }

    #[test]
    fn description_inserts_zero() {
        let ms = vec![mk(30, "A"), mk(90, "B")];
        let e = description(&ms, Rational::integer(4000));
        // 長さが 1 時間を超えても、いちばん遅いチャプターが 10 分未満なら M:SS
        assert_eq!(e.text, "0:00 Intro\n0:30 A\n1:30 B\n");
        assert!(!e.warnings.is_empty());
    }

    #[test]
    fn description_widths() {
        let text = |last: i64| description(&[mk(0, "A"), mk(5, "B"), mk(last, "C")], Rational::integer(last + 60)).text;
        assert_eq!(text(599), "0:00 A\n0:05 B\n9:59 C\n");
        assert_eq!(text(600), "00:00 A\n00:05 B\n10:00 C\n");
        assert_eq!(text(3599), "00:00 A\n00:05 B\n59:59 C\n");
        assert_eq!(text(3600), "0:00:00 A\n0:00:05 B\n1:00:00 C\n");
        assert_eq!(text(36000), "00:00:00 A\n00:00:05 B\n10:00:00 C\n");
        // 小数は切り捨て
        let e = description(&[mk(0, "A"), Marker { time: Rational::from_seconds_f64(65.9, 1000), ..mk(1, "B") }], Rational::integer(100));
        assert_eq!(e.text, "0:00 A\n1:05 B\n");
    }

    #[test]
    fn ffmeta() {
        let ms = vec![mk(0, "a=b"), mk(10, "c")];
        let e = ffmetadata(&ms, Rational::integer(20));
        assert!(e.text.contains("START=0\nEND=10000\ntitle=a\\=b\n"));
        assert!(e.text.contains("START=10000\nEND=20000\ntitle=c\n"));
        assert!(e.text.starts_with(";FFMETADATA1\n\n[CHAPTER]\nTIMEBASE=1/1000\n"));
        // チャプターにしないマーカーは含めない
        let mut ms = ms;
        ms[1].chapter = false;
        let e = ffmetadata(&ms, Rational::integer(20));
        assert_eq!(e.text, ";FFMETADATA1\n\n[CHAPTER]\nTIMEBASE=1/1000\nSTART=0\nEND=20000\ntitle=a\\=b\n");
    }

    #[test]
    fn matroska() {
        let ms = vec![mk(0, "A & <B>"), Marker { time: Rational::from_seconds_f64(3725.5, 1000), ..mk(1, "C") }];
        let e = matroska_xml(&ms, Rational::integer(4000));
        let atom = |t0: &str, t1: &str, name: &str| {
            format!("    <ChapterAtom>
      <ChapterTimeStart>{t0}</ChapterTimeStart>
      <ChapterTimeEnd>{t1}</ChapterTimeEnd>
      <ChapterDisplay>
        <ChapterString>{name}</ChapterString>
        <ChapterLanguage>und</ChapterLanguage>
      </ChapterDisplay>
    </ChapterAtom>
")
        };
        let want = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>
<!DOCTYPE Chapters SYSTEM \"matroskachapters.dtd\">
<Chapters>
  <EditionEntry>
{}{}  </EditionEntry>
</Chapters>
",
            atom("00:00:00.000000000", "01:02:05.500000000", "A &amp; &lt;B&gt;"),
            atom("01:02:05.500000000", "01:06:40.000000000", "C")
        );
        assert_eq!(e.text, want);
    }

    #[test]
    fn text_lists_all_markers() {
        let mut b = Marker { time: Rational::from_seconds_f64(65.5, 1000), comment: "コメント".into(), ..mk(1, "B\tx") };
        b.chapter = false;
        let c = Marker { comment: "名前\nなし".into(), ..mk(3661, " ") };
        let ms = vec![b, c, mk(0, "A")];
        let e = marker_text(&ms, "シーケンス 01", Rational::new(30000, 1001), false);
        let h = "\u{feff}アセット名\t\t\tインポイント\t\t\t説明\t\r\n";
        let row = |tc: &str, d: &str| format!("シーケンス 01\t\t\t{tc}\t\t\t{d}\t\t\t\t\r\n");
        // 29.97: 65.5 秒 = 1963.04 フレーム → 1963 (65 秒 13 フレーム)、3661 秒 = 109720.3 → 109720 (3657 秒 10 フレーム)
        assert_eq!(e.text, format!("{h}{}{}{}", row("00:00:00:00", "A"), row("00:01:05:13", "B x"), row("01:00:57:10", "名前 なし")));
        // 見本と同じ 30 フレーム: 1 時間 42 分 11 秒
        let e = marker_text(&[mk(6131, "集合写真")], "シーケンス 01", Rational::integer(30), false);
        assert_eq!(e.text, format!("{h}シーケンス 01\t\t\t01:42:11:00\t\t\t集合写真\t\t\t\t\r\n"));
        assert_eq!(timecode(Rational::new(1801, 60), Rational::integer(60), false), "00:00:30:01");
    }

    #[test]
    fn csv_lists_all_markers() {
        let mut b = Marker { time: Rational::from_seconds_f64(65.25, 1000), comment: "x, \"y\"".into(), color: Some("red".into()), duration: Rational::new(301, 60), ..mk(1, "B") };
        b.chapter = false;
        let ms = vec![b, mk(0, "A")];
        // 60 フレーム: 65.25 秒 = 65 秒 15 フレーム、長さ 301/60 秒 = 5 秒 1 フレーム → アウト 70 秒 16 フレーム。A は時点だけ
        let e = marker_csv(&ms, Rational::integer(60), false);
        assert_eq!(
            e.text,
            "\u{feff}マーカー名,説明,イン,アウト,デュレーション,マーカーの種類 :\r\nA,,00:00:00:00,00:00:00:00,00:00:00:00,コメント\r\nB,\"x, \"\"y\"\"\",00:01:05:15,00:01:10:16,00:00:05:01,コメント\r\n"
        );
    }

    /// ドロップフレーム: 29.97 の 1 分 (1800 フレーム目) は 00:01:00;02。長さはノンドロップで数える
    #[test]
    fn drop_frame_markers() {
        let fps = Rational::new(30000, 1001);
        let m = Marker { time: Rational::from_frames(1800, fps), duration: Rational::from_frames(30, fps), ..mk(0, "A") };
        let e = marker_csv(&[m.clone()], fps, true);
        assert!(e.text.contains(",00:01:00;02,00:01:01;02,00:00:01:00,"), "{}", e.text);
        let e = marker_csv(&[m], fps, false);
        assert!(e.text.contains(",00:01:00:00,00:01:01:00,00:00:01:00,"), "{}", e.text);
    }

    #[test]
    fn format_dispatch() {
        let ms = vec![mk(0, "A")];
        for f in MarkerFormat::ALL {
            assert_eq!(f.export(&ms, Rational::integer(10), "t", Rational::integer(30), false), match f {
                MarkerFormat::Description => description(&ms, Rational::integer(10)),
                MarkerFormat::Ffmetadata => ffmetadata(&ms, Rational::integer(10)),
                MarkerFormat::MatroskaXml => matroska_xml(&ms, Rational::integer(10)),
                MarkerFormat::Text => marker_text(&ms, "t", Rational::integer(30), false),
                MarkerFormat::Csv => marker_csv(&ms, Rational::integer(30), false),
            });
            assert!(f.default_file_name("t").ends_with(f.extension()));
        }
    }
}
