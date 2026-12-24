//! ファイル名・メタデータ・更新日時の時刻での仮の同期（音声で合わなかった素材の最終手段）。
//!
//! 時刻はぴったりには合わない（秒単位・機器ごとの時計のずれ）ので、音声で合わなかった素材をざっくり置いて、
//! 手動の調整の助けにするためのもの。
//!
//! - ファイル名の時刻は **録画の開始** の、その機器の **現地時刻** とみなす（録画ソフトの既定の保存名
//!   `2026-12-12 16-00-00`、スマホの `VID_20261212_160000` などは開始の時刻）
//! - メタデータの `creation_time` は開始の **UTC** とみなす（UTC と書いてあっても現地時刻を入れる機器もある）
//! - 更新日時は録画の終わりの UTC なので、長さを引いて開始にする
//!
//! 優先順位は ファイル名 → メタデータ → 更新日時。比べる 2 つの素材が同じ種類の時刻を持っていればそれで比べ、
//! ファイル名（現地時刻）と UTC の時刻を比べるときだけ時差を足す。

/// 時刻を読んだところ
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimeSource {
    /// ファイル名の時刻
    FileName,
    /// コンテナのメタデータの作成日時（creation_time）
    Metadata,
    /// ファイルの更新日時から長さを引いたもの
    Modified,
}

impl TimeSource {
    /// 画面に出す名前
    pub fn label(self) -> &'static str {
        match self {
            TimeSource::FileName => tr!("ファイル名の時刻"),
            TimeSource::Metadata => tr!("ファイルの作成日時"),
            TimeSource::Modified => tr!("ファイルの更新日時"),
        }
    }
}

/// 1 つの素材の、録画の開始の時刻の手がかり（どれも 1970-01-01 00:00:00 からの秒）
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FileTimes {
    /// ファイル名の時刻（現地時刻のまま）
    pub name: Option<f64>,
    /// メタデータの作成日時（UTC）
    pub metadata: Option<f64>,
    /// 更新日時 - 長さ（UTC）
    pub modified_start: Option<f64>,
}

impl FileTimes {
    fn utc(&self) -> Option<(f64, TimeSource)> {
        self.metadata.map(|t| (t, TimeSource::Metadata)).or(self.modified_start.map(|t| (t, TimeSource::Modified)))
    }
}

/// 時刻で置いた結果
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TimePlacement {
    /// 基準の時間軸で、この素材の 0 秒が来る時刻（秒）
    pub offset_secs: f64,
    /// この素材のどの時刻を使ったか
    pub source: TimeSource,
}

/// この差より大きく離れた時刻は別の日の録画などとみなして使わない
pub const MAX_GAP_SECS: f64 = 12.0 * 3600.0;

/// 1970-01-01 からの日数（グレゴリオ暦）
pub fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m as i64 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn days_in_month(y: i64, m: u32) -> u32 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 => 29,
        2 => 28,
        _ => 0,
    }
}

/// 日付と時刻として正しければ 1970 年からの秒（録画の時刻として考えられる 1990〜2100 年だけ）
fn to_secs(y: i64, mo: u32, d: u32, h: u32, mi: u32, s: u32, frac: f64) -> Option<f64> {
    if !(1990..=2100).contains(&y) || !(1..=12).contains(&mo) || d == 0 || d > days_in_month(y, mo) || h > 23 || mi > 59 || s > 59 {
        return None;
    }
    Some(days_from_civil(y, mo, d) as f64 * 86400.0 + (h * 3600 + mi * 60 + s) as f64 + frac)
}

/// `b[i..]` の先頭の数字の並び（長さ）
fn digit_run(b: &[u8], i: usize) -> usize {
    b[i.min(b.len())..].iter().take_while(|c| c.is_ascii_digit()).count()
}

fn num(b: &[u8], i: usize, n: usize) -> u32 {
    b[i..i + n].iter().fold(0, |a, c| a * 10 + (c - b'0') as u32)
}

/// 小数部（`b[i..i+n]` の数字）を秒に
fn frac_of(b: &[u8], i: usize, n: usize) -> f64 {
    if n == 0 { 0.0 } else { num(b, i, n.min(9)) as f64 / 10f64.powi(n.min(9) as i32) }
}

/// `b[i..]` が `pat` で始まるなら、その長さ
fn starts(b: &[u8], i: usize, pats: &[&str]) -> Option<usize> {
    pats.iter().find(|p| b[i.min(b.len())..].starts_with(p.as_bytes())).map(|p| p.len())
}

/// 秒のあとの小数部: `.123` `,5` `_123`（3 桁だけ）。(読んだ長さ, 秒)
fn fraction_after(b: &[u8], i: usize) -> (usize, f64) {
    if i < b.len() && (b[i] == b'.' || b[i] == b',') {
        let n = digit_run(b, i + 1);
        if (1..=9).contains(&n) {
            return (1 + n, frac_of(b, i + 1, n));
        }
    }
    if i < b.len() && b[i] == b'_' && digit_run(b, i + 1) == 3 {
        return (4, frac_of(b, i + 1, 3));
    }
    (0, 0.0)
}

/// 区切りのある形: `2026-12-12 16-00-00`、`2026-12-12_16-00-00`、`2026.12.12 - 16.00.00`、`2026-12-12T16:00:00.5`
fn separated_at(b: &[u8], i: usize) -> Option<f64> {
    if digit_run(b, i) != 4 {
        return None;
    }
    let dsep = *b.get(i + 4)?;
    if !matches!(dsep, b'-' | b'.' | b'_') {
        return None;
    }
    let mut p = i + 5;
    if digit_run(b, p) != 2 || b.get(p + 2) != Some(&dsep) || digit_run(b, p + 3) != 2 {
        return None;
    }
    let (y, mo, d) = (num(b, i, 4) as i64, num(b, p, 2), num(b, p + 3, 2));
    p += 5;
    p += starts(b, p, &[" - ", " at ", " ", "_", "T", "-", "."])?;
    if digit_run(b, p) != 2 {
        return None;
    }
    let tsep = *b.get(p + 2)?;
    if !matches!(tsep, b'-' | b'.' | b':' | b'_') || digit_run(b, p + 3) != 2 || b.get(p + 5) != Some(&tsep) || digit_run(b, p + 6) != 2 {
        return None;
    }
    let (h, mi, s) = (num(b, p, 2), num(b, p + 3, 2), num(b, p + 6, 2));
    let (_, frac) = fraction_after(b, p + 8);
    to_secs(y, mo, d, h, mi, s, frac)
}

/// 区切りのない形: `20261212_160000`（`VID_` など）、`20261212_160000123`（ミリ秒付き）、`20261212160000`、`20261212160000123`
fn compact_at(b: &[u8], i: usize) -> Option<f64> {
    let run = digit_run(b, i);
    let (date, time, ms_at, ms_len) = match run {
        8 => {
            let p = i + 8;
            if !matches!(b.get(p), Some(b'_' | b'-' | b'T' | b' ')) {
                return None;
            }
            match digit_run(b, p + 1) {
                6 => {
                    let (_, f) = fraction_after(b, p + 7);
                    return to_secs(num(b, i, 4) as i64, num(b, i + 4, 2), num(b, i + 6, 2), num(b, p + 1, 2), num(b, p + 3, 2), num(b, p + 5, 2), f);
                }
                9 => (i, p + 1, p + 7, 3),
                _ => return None,
            }
        }
        14 => (i, i + 8, 0, 0),
        17 => (i, i + 8, i + 14, 3),
        _ => return None,
    };
    to_secs(num(b, date, 4) as i64, num(b, date + 4, 2), num(b, date + 6, 2), num(b, time, 2), num(b, time + 2, 2), num(b, time + 4, 2), frac_of(b, ms_at, ms_len))
}

/// ファイル名（拡張子なしでもありでも）から録画の開始の時刻を読む。現地時刻のまま、1970-01-01 からの秒。
/// 前後に任意の文字があってよい（`cam1_2026-12-12 16-00-00_live`）。日付・時刻として正しくない数字の並びは読まない。
/// 時刻が複数あるときは最初のもの
pub fn parse_name(name: &str) -> Option<f64> {
    let b = name.as_bytes();
    for i in 0..b.len() {
        if !b[i].is_ascii_digit() || (i > 0 && b[i - 1].is_ascii_digit()) {
            continue;
        }
        if let Some(t) = separated_at(b, i).or_else(|| compact_at(b, i)) {
            return Some(t);
        }
    }
    None
}

/// メタデータの日時（`2026-12-12T07:00:00.000000Z`、`2026-12-12 07:00:00`、`+09:00` 付きなど）を UTC の 1970 年からの秒に。
/// 時差の書いていないものは UTC とみなす
pub fn parse_iso_utc(s: &str) -> Option<f64> {
    let s = s.trim();
    let b = s.as_bytes();
    if b.len() < 19 || digit_run(b, 0) != 4 || b[4] != b'-' || b[7] != b'-' || !matches!(b[10], b'T' | b' ') || b[13] != b':' || b[16] != b':' {
        return None;
    }
    for k in [5, 8, 11, 14, 17] {
        if digit_run(b, k) < 2 {
            return None;
        }
    }
    let (n, frac) = fraction_after(b, 19);
    let mut t = to_secs(num(b, 0, 4) as i64, num(b, 5, 2), num(b, 8, 2), num(b, 11, 2), num(b, 14, 2), num(b, 17, 2), frac)?;
    let rest = &s[19 + n..];
    if let Some(sign @ (b'+' | b'-')) = rest.bytes().next() {
        let r = rest[1..].as_bytes();
        let (hh, mm) = match (digit_run(r, 0), r.get(2)) {
            (2, Some(b':')) if digit_run(r, 3) == 2 => (num(r, 0, 2), num(r, 3, 2)),
            (4, _) => (num(r, 0, 2), num(r, 2, 2)),
            (2, _) => (num(r, 0, 2), 0),
            _ => return Some(t),
        };
        let off = (hh * 3600 + mm * 60) as f64;
        t -= if sign == b'+' { off } else { -off };
    }
    Some(t)
}

/// ファイル名（現地時刻）と更新日時（UTC）の両方がある素材から、現地時刻 - UTC の時差を求める（15 分単位）。
/// 求まらなければ None
pub fn estimate_local_offset(times: &[FileTimes]) -> Option<f64> {
    let mut v: Vec<f64> = times
        .iter()
        .filter_map(|t| {
            let d = t.name? - t.modified_start?;
            let q = (d / 900.0).round() * 900.0;
            // 長さや保存の遅れの誤差は数分まで
            ((d - q).abs() < 300.0 && q.abs() <= 14.0 * 3600.0).then_some(q)
        })
        .collect();
    if v.is_empty() {
        return None;
    }
    v.sort_by(f64::total_cmp);
    Some(v[v.len() / 2])
}

/// 位置の分からない素材（`known[i]` が None）を、位置の分かっている素材（音声で合ったもの・基準。値は (同期位置, 信頼度)）との
/// 時刻の差で置く。`local_offset` は現地時刻 - UTC の秒（ファイル名と UTC の時刻を比べるときだけ使う）。
///
/// 比べ方の順: 両方のファイル名 → 両方のメタデータ → 両方の更新日時 → ファイル名と UTC の時刻（時差を足す）。
/// 同じ比べ方の中では信頼度の高い素材（基準は 1.0）を相手にする。置けない素材は None
pub fn place_by_time(times: &[FileTimes], known: &[Option<(f64, f32)>], local_offset: f64) -> Vec<Option<TimePlacement>> {
    let mut anchors: Vec<(usize, f64, f32)> = known.iter().enumerate().filter_map(|(i, k)| k.map(|(o, c)| (i, o, c))).collect();
    anchors.sort_by(|a, b| b.2.total_cmp(&a.2));
    type Pick = fn(&FileTimes, &FileTimes, f64) -> Option<(f64, f64, TimeSource)>;
    let ways: [Pick; 4] = [
        |t, a, _| Some((t.name?, a.name?, TimeSource::FileName)),
        |t, a, _| Some((t.metadata?, a.metadata?, TimeSource::Metadata)),
        |t, a, _| Some((t.modified_start?, a.modified_start?, TimeSource::Modified)),
        |t, a, lo| {
            // 片方がファイル名だけ、もう片方が UTC だけ: UTC を現地時刻に直して比べる
            if let (Some(n), None, Some((u, _))) = (t.name, a.name, a.utc()) {
                return Some((n, u + lo, TimeSource::FileName));
            }
            if let (None, Some(n), Some((u, src))) = (t.name, a.name, t.utc()) {
                return Some((u + lo, n, src));
            }
            None
        },
    ];
    (0..times.len())
        .map(|i| {
            if known.get(i).copied().flatten().is_some() {
                return None;
            }
            for way in &ways {
                for &(j, off, _) in &anchors {
                    if let Some((ti, tj, source)) = way(&times[i], &times[j], local_offset) {
                        let d = ti - tj;
                        if d.abs() <= MAX_GAP_SECS {
                            return Some(TimePlacement { offset_secs: off + d, source });
                        }
                    }
                }
            }
            None
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2026-12-12 h:m:s（現地時刻のまま）の秒
    fn at(h: u32, m: u32, s: u32) -> f64 {
        to_secs(2026, 12, 12, h, m, s, 0.0).unwrap()
    }

    #[test]
    fn civil_days() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(days_from_civil(2000, 3, 1), 11017);
        assert_eq!(days_from_civil(2026, 1, 1) * 86400, 1_767_225_600);
        assert_eq!(days_from_civil(2026, 12, 12) * 86400, 1_797_033_600);
        assert_eq!(days_from_civil(2024, 2, 29) - days_from_civil(2024, 2, 28), 1);
    }

    #[test]
    fn recorder_default_names() {
        let t = at(16, 0, 0);
        assert_eq!(parse_name("2026-12-12 16-00-00"), Some(t));
        assert_eq!(parse_name("2026-12-12 16-00-00.mkv"), Some(t));
        assert_eq!(parse_name("cam1_2026-12-12 16-00-00_live.mkv"), Some(t));
        assert_eq!(parse_name("ライブ配信 2026-12-12 16-00-00 カメラ2"), Some(t));
        assert_eq!(parse_name("cam12_2026-12-12 16-00-05"), Some(at(16, 0, 5)));
    }

    #[test]
    fn phone_and_camera_names() {
        let t = at(16, 0, 0);
        assert_eq!(parse_name("VID_20261212_160000.mp4"), Some(t));
        assert_eq!(parse_name("IMG_20261212_160000"), Some(t));
        assert_eq!(parse_name("20261212_160000"), Some(t));
        assert_eq!(parse_name("PXL_20261212_160000123.mp4"), Some(t + 0.123));
        assert_eq!(parse_name("PXL_20261212_160000123.TS.mp4"), Some(t + 0.123));
        assert_eq!(parse_name("rec20261212160000"), Some(t));
        assert_eq!(parse_name("20261212160000500"), Some(t + 0.5));
        assert_eq!(parse_name("VID_20261212_160000_001"), Some(t + 0.001));
    }

    #[test]
    fn other_separators_and_fractions() {
        let t = at(16, 0, 0);
        assert_eq!(parse_name("2026-12-12_16-00-00"), Some(t));
        assert_eq!(parse_name("2026-12-12T16-00-00"), Some(t));
        assert_eq!(parse_name("2026-12-12T16:00:00"), Some(t));
        assert_eq!(parse_name("Game 2026.12.12 - 16.00.00.25"), Some(t + 0.25));
        assert_eq!(parse_name("Screen Recording 2026-12-12 at 16.00.00"), Some(t));
        assert_eq!(parse_name("2026-12-12 16-00-00.123"), Some(t + 0.123));
        assert_eq!(parse_name("2026_12_12_16_00_00"), Some(t));
    }

    #[test]
    fn rejects_non_dates() {
        for s in [
            "cam1.mov",
            "2026-12-12",
            "2026-12-12 video",
            "20261212",
            "VID_20261312_160000",   // 13 月
            "VID_20261232_160000",   // 32 日
            "VID_20260230_160000",   // 2 月 30 日
            "VID_20261212_250000",   // 25 時
            "VID_20261212_166000",   // 60 分
            "12345678901234",        // 日付として不正
            "1234567890123456",      // 16 桁
            "999920261212160000",    // 長い数字の途中
            "IMG_1234",
            "2026-12-12 16-00",      // 秒がない
            "2026-13-12 16-00-00",
            "1899-12-12 16-00-00",   // 年が範囲外
            "20261212_1600001",      // 7 桁
            "2026-12-1216-00-00",
        ] {
            assert_eq!(parse_name(s), None, "{s}");
        }
        assert_eq!(parse_name("VID_20240229_120000"), Some(days_from_civil(2024, 2, 29) as f64 * 86400.0 + 43200.0));
        assert_eq!(parse_name("VID_20250229_120000"), None);
    }

    #[test]
    fn first_valid_stamp_wins() {
        // 最初の数字の並びが日付でなければ次を見る
        assert_eq!(parse_name("take12345678_2026-12-12 16-00-00"), Some(at(16, 0, 0)));
        assert_eq!(parse_name("2026-12-12 16-00-00 to 2026-12-12 17-00-00"), Some(at(16, 0, 0)));
    }

    #[test]
    fn iso_metadata() {
        let t = at(7, 0, 0);
        assert_eq!(parse_iso_utc("2026-12-12T07:00:00.000000Z"), Some(t));
        assert_eq!(parse_iso_utc("2026-12-12T07:00:00Z"), Some(t));
        assert_eq!(parse_iso_utc("2026-12-12 07:00:00"), Some(t));
        assert_eq!(parse_iso_utc("2026-12-12T16:00:00+09:00"), Some(t));
        assert_eq!(parse_iso_utc("2026-12-12T16:00:00+0900"), Some(t));
        assert_eq!(parse_iso_utc("2026-12-11T22:00:00-09:00"), Some(t));
        assert_eq!(parse_iso_utc("2026-12-12T07:00:00.5Z"), Some(t + 0.5));
        assert_eq!(parse_iso_utc("not a date"), None);
        assert_eq!(parse_iso_utc("2026-12-32T07:00:00Z"), None);
    }

    #[test]
    fn local_offset_from_name_and_modified() {
        let jst = 9.0 * 3600.0;
        let a = FileTimes { name: Some(at(16, 0, 0)), metadata: None, modified_start: Some(at(16, 0, 0) - jst + 2.0) };
        let b = FileTimes { name: Some(at(16, 5, 0)), metadata: None, modified_start: Some(at(16, 5, 0) - jst - 1.5) };
        assert_eq!(estimate_local_offset(&[a, b, FileTimes::default()]), Some(jst));
        assert_eq!(estimate_local_offset(&[FileTimes { name: Some(0.0), ..Default::default() }]), None);
    }

    fn named(t: f64) -> FileTimes {
        FileTimes { name: Some(t), ..Default::default() }
    }

    #[test]
    fn places_only_unknown_files() {
        // 0: 基準、1: 音声で 1.234 に合った (ファイル名は 5 秒後だが音声を使う)、2: 音声で合わなかった (12 秒後)
        let times = [named(at(16, 0, 0)), named(at(16, 0, 5)), named(at(16, 0, 12))];
        let known = [Some((0.0, 1.0)), Some((1.234, 0.9)), None];
        let r = place_by_time(&times, &known, 0.0);
        assert_eq!(r[0], None);
        assert_eq!(r[1], None);
        assert_eq!(r[2], Some(TimePlacement { offset_secs: 12.0, source: TimeSource::FileName }));
    }

    #[test]
    fn anchors_on_most_trusted_file_with_a_stamp() {
        // 基準にはファイル名の時刻がない → 音声で合った 1 番 (同期位置 3.0) を相手に
        let times = [FileTimes::default(), named(at(16, 0, 0)), named(at(16, 0, 10)), named(at(15, 59, 58))];
        let known = [Some((0.0, 1.0)), Some((3.0, 0.8)), None, None];
        let r = place_by_time(&times, &known, 0.0);
        assert_eq!(r[2].unwrap().offset_secs, 13.0);
        assert_eq!(r[3].unwrap().offset_secs, 1.0);
    }

    #[test]
    fn all_failed_places_by_reference() {
        let times = [named(at(16, 0, 0)), named(at(16, 0, 30)), FileTimes::default()];
        let known = [Some((0.0, 1.0)), None, None];
        let r = place_by_time(&times, &known, 0.0);
        assert_eq!(r[1].unwrap().offset_secs, 30.0);
        assert_eq!(r[2], None, "時刻のない素材は置けない");
    }

    #[test]
    fn uses_same_kind_before_mixing() {
        let jst = 9.0 * 3600.0;
        // 基準: ファイル名とメタデータ。1: メタデータだけ (UTC で 20 秒後)
        let r0 = FileTimes { name: Some(at(16, 0, 0)), metadata: Some(at(7, 0, 0)), modified_start: None };
        let r1 = FileTimes { name: None, metadata: Some(at(7, 0, 20)), modified_start: None };
        let r = place_by_time(&[r0, r1], &[Some((0.0, 1.0)), None], jst);
        assert_eq!(r[1], Some(TimePlacement { offset_secs: 20.0, source: TimeSource::Metadata }));
        // 1 が更新日時だけ: 基準はファイル名しかない → 時差を足して比べる
        let r0 = named(at(16, 0, 0));
        let r1 = FileTimes { name: None, metadata: None, modified_start: Some(at(7, 0, 8)) };
        let r = place_by_time(&[r0, r1], &[Some((0.0, 1.0)), None], jst);
        assert_eq!(r[1], Some(TimePlacement { offset_secs: 8.0, source: TimeSource::Modified }));
        // 逆向き: 基準が UTC だけ、1 がファイル名だけ
        let r0 = FileTimes { name: None, metadata: Some(at(7, 0, 0)), modified_start: None };
        let r1 = named(at(16, 0, 4));
        let r = place_by_time(&[r0, r1], &[Some((0.0, 1.0)), None], jst);
        assert_eq!(r[1], Some(TimePlacement { offset_secs: 4.0, source: TimeSource::FileName }));
    }

    #[test]
    fn far_apart_stamps_are_ignored() {
        let times = [named(at(16, 0, 0)), named(at(16, 0, 0) + 2.0 * 86400.0)];
        let r = place_by_time(&times, &[Some((0.0, 1.0)), None], 0.0);
        assert_eq!(r[1], None);
    }
}
