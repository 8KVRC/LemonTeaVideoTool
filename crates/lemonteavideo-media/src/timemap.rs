//! MPEG-PS（.mpg・.vob）の時刻の飛びを詰める。
//!
//! DVD レコーダーなどで編集・つないだ MPEG-PS は、途中で時刻（SCR・PTS）が数十秒飛ぶことがある（例: 24 秒の次が 63 秒）。
//! FFmpeg の変換（ffmpeg.exe。プロキシ・書き出しの元）はこの飛び（10 秒より大きいもの）を詰めて続けて読むが、
//! アプリの中のデコード（ライブラリ）は時刻のまま読むので、飛んだ所が止まった絵・無音になり、長さもプロキシと食い違っていた。
//!
//! ここでは、ファイルを一度だけ頭から読んで（デマルチプレクスだけ。デコードはしない）時刻が飛んだ所を調べ、
//! 区間ごとのずらす量（`TimeMap`）を作る。読み込み口（映像・音声・波形）はパケットの時刻をずらしてからデコーダーに渡し、
//! シークはキーフレームのバイトの位置で行う。飛びのないファイルは何もしない（None）。
//! 結果は `%LOCALAPPDATA%\lemonteavideo\timemap` に保存して使い回す。
//!
//! 対象は MPEG-PS だけ（放送の録画の .ts は時刻が続いているのがふつうで、何 GB もあるので頭から読まない）。

use crate::init;
use ffmpeg_next as ff;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// これより大きく時刻が飛んだら詰める（秒。ffmpeg.exe の -dts_delta_threshold の既定と同じ）
const THRESHOLD: f64 = 10.0;
/// パケットを区間に当てはめるとき、区間の時刻の範囲からはみ出してよい幅（秒。音声と映像の並びのずれ）
const MARGIN: f64 = 2.0;
/// シークに使うキーフレームの間隔（これより詰まったものは覚えない。秒）
const KEY_STEP: f64 = 0.4;

#[derive(Debug, Clone, PartialEq)]
struct Seg {
    /// この区間が始まるバイトの位置
    pos: i64,
    /// 区間の時刻の範囲（コンテナの開始からの秒。ずらす前）
    raw0: f64,
    raw1: f64,
    /// ずらす量（秒。メディア内の時刻 = ずらす前 + offset）
    offset: f64,
}

/// ファイルの時刻の飛びと、詰めた時刻でのキーフレームの位置
#[derive(Debug, Clone, PartialEq)]
pub struct TimeMap {
    segs: Vec<Seg>,
    /// (詰めた時刻, バイトの位置)。時刻の順
    keys: Vec<(f64, i64)>,
    /// 詰めた長さ（秒）
    pub duration: f64,
}

impl TimeMap {
    /// 飛びの数
    pub fn jumps(&self) -> usize {
        self.segs.len().saturating_sub(1)
    }

    /// パケット（バイトの位置 `pos`、ずらす前の時刻 `raw`）をずらす量（秒）
    pub fn offset_for(&self, pos: i64, raw: f64) -> f64 {
        let inside = |s: &Seg| raw >= s.raw0 - MARGIN && raw <= s.raw1 + MARGIN;
        let idx = if pos >= 0 { self.segs.partition_point(|s| s.pos <= pos).saturating_sub(1) } else { self.segs.iter().position(inside).unwrap_or(0) };
        // 区間の境目の前後では、前の区間の音声が後ろに並ぶことがあるので、時刻の範囲で隣も見る
        [Some(idx), idx.checked_sub(1), Some(idx + 1)]
            .into_iter()
            .flatten()
            .filter_map(|i| self.segs.get(i))
            .find(|s| inside(s))
            .unwrap_or(&self.segs[idx])
            .offset
    }

    /// パケットの時刻をずらす（`tb` はストリームの時間の単位、`origin` はコンテナの開始の秒）
    pub fn adjust(&self, packet: &mut ff::Packet, tb: ff::Rational, origin: f64) {
        let tbf = tb.numerator() as f64 / tb.denominator() as f64;
        let Some(ts) = packet.dts().or(packet.pts()) else { return };
        let off = self.offset_for(packet.position() as i64, ts as f64 * tbf - origin);
        if off == 0.0 {
            return;
        }
        let d = (off / tbf).round() as i64;
        packet.set_pts(packet.pts().map(|p| p + d));
        packet.set_dts(packet.dts().map(|p| p + d));
    }

    /// 詰めた時刻 `t` の、ファイルの中の時刻（コンテナの開始から）。同じ時刻の所がほかの区間にもあれば None
    pub fn raw_of(&self, t: f64) -> Option<f64> {
        let s = self.segs.iter().rev().find(|s| s.raw0 + s.offset <= t + 1e-6)?;
        let raw = t - s.offset;
        let others = self.segs.iter().filter(|o| !std::ptr::eq(*o, s)).any(|o| raw >= o.raw0 - MARGIN && raw <= o.raw1 + MARGIN);
        (!others).then_some(raw)
    }

    /// 時刻 `t`（詰めた時刻）の手前のキーフレームのバイトの位置と時刻（`t` が最初のキーフレームより前なら頭: (0, None)）
    pub fn seek_point(&self, t: f64) -> (i64, Option<f64>) {
        let i = self.keys.partition_point(|k| k.0 <= t);
        if i == 0 { (0, None) } else { (self.keys[i - 1].1, Some(self.keys[i - 1].0)) }
    }

    fn to_text(&self) -> String {
        let mut s = format!("timemap1 {}\n", self.duration);
        for g in &self.segs {
            s += &format!("s {} {} {} {}\n", g.pos, g.raw0, g.raw1, g.offset);
        }
        for k in &self.keys {
            s += &format!("k {} {}\n", k.0, k.1);
        }
        s
    }

    fn from_text(t: &str) -> Option<Option<TimeMap>> {
        let mut lines = t.lines();
        let head = lines.next()?;
        if head == "none" {
            return Some(None);
        }
        let duration = head.strip_prefix("timemap1 ")?.parse().ok()?;
        let mut m = TimeMap { segs: Vec::new(), keys: Vec::new(), duration };
        for l in lines {
            let v: Vec<&str> = l.split(' ').collect();
            match v.as_slice() {
                ["s", p, a, b, o] => m.segs.push(Seg { pos: p.parse().ok()?, raw0: a.parse().ok()?, raw1: b.parse().ok()?, offset: o.parse().ok()? }),
                ["k", t, p] => m.keys.push((t.parse().ok()?, p.parse().ok()?)),
                _ => return None,
            }
        }
        if m.segs.is_empty() {
            return None;
        }
        Some(Some(m))
    }
}

/// 時刻の飛びを調べる形式か（MPEG-PS）
fn applies(ictx: &ff::format::context::Input) -> bool {
    ictx.format().name() == "mpeg"
}

/// 開いた入力のファイルの `TimeMap`（飛びがない・対象外の形式なら None）。初めてのファイルは頭から読んで調べる
pub fn for_input(ictx: &ff::format::context::Input) -> Option<Arc<TimeMap>> {
    if !applies(ictx) || std::env::var_os("LEMONTEAVIDEO_NO_TIMEMAP").is_some() {
        return None;
    }
    // SAFETY: Input が有効な AVFormatContext を保持している間だけ読む
    let url = unsafe {
        let u = (*ictx.as_ptr()).url;
        if u.is_null() {
            return None;
        }
        std::ffi::CStr::from_ptr(u).to_string_lossy().into_owned()
    };
    for_path(Path::new(&url))
}

/// `for_input` の、開いたファイル `path` が分かっているもの（まとめて先読みする入力 `bulk_io::input` は、入力にファイル名しか
/// 残らないので、こちらを使う）
pub fn for_file(path: &Path, ictx: &ff::format::context::Input) -> Option<Arc<TimeMap>> {
    if !applies(ictx) || std::env::var_os("LEMONTEAVIDEO_NO_TIMEMAP").is_some() {
        return None;
    }
    for_path(path)
}

static MEM: Mutex<Option<HashMap<String, Option<Arc<TimeMap>>>>> = Mutex::new(None);

/// ファイルの `TimeMap`（飛びがない・対象外の形式なら None）
pub fn for_path(path: &Path) -> Option<Arc<TimeMap>> {
    let id = identity(path)?;
    if let Some(m) = MEM.lock().unwrap().get_or_insert_with(HashMap::new).get(&id) {
        return m.clone();
    }
    let file = cache_dir().join(format!("{id}.txt"));
    let m = match std::fs::read_to_string(&file).ok().and_then(|t| TimeMap::from_text(&t)) {
        Some(m) => m,
        None => {
            let m = scan(path)?;
            let _ = std::fs::create_dir_all(cache_dir());
            let text = m.as_ref().map(|m| m.to_text()).unwrap_or_else(|| "none\n".into());
            let tmp = file.with_extension("tmp");
            if std::fs::write(&tmp, text).is_ok() {
                let _ = std::fs::rename(tmp, &file);
            }
            m
        }
    };
    let m = m.map(Arc::new);
    MEM.lock().unwrap().get_or_insert_with(HashMap::new).insert(id, m.clone());
    m
}

fn cache_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir).join("lemonteavideo").join("timemap")
}

/// ファイルの場所・大きさ・更新日時から作る名前
pub(crate) fn identity(path: &Path) -> Option<String> {
    let md = std::fs::metadata(path).ok()?;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    path.to_string_lossy().to_lowercase().hash(&mut h);
    md.len().hash(&mut h);
    md.modified().ok().map(|t| t.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0)).hash(&mut h);
    Some(format!("{:016x}", h.finish()))
}

/// 頭から読んで調べる（読めなければ None、飛びがなければ Some(None)）
fn scan(path: &Path) -> Option<Option<TimeMap>> {
    init();
    let mut ictx = ff::format::input(path).ok()?;
    if !applies(&ictx) {
        return Some(None);
    }
    let origin = crate::container_origin(&ictx);
    // 時刻の飛びは映像（なければ音声）で調べる
    let st = ictx.streams().best(ff::media::Type::Video).or_else(|| ictx.streams().best(ff::media::Type::Audio))?;
    let idx = st.index();
    let tb = st.time_base();
    let tbf = tb.numerator() as f64 / tb.denominator() as f64;
    let rate = st.avg_frame_rate();
    let step = if rate.numerator() > 0 && rate.denominator() > 0 { rate.denominator() as f64 / rate.numerator() as f64 } else { 1.0 / 30.0 };
    let mut segs = vec![Seg { pos: 0, raw0: f64::NAN, raw1: f64::NAN, offset: 0.0 }];
    let mut keys: Vec<(f64, i64)> = Vec::new();
    // 前のパケットの時刻（ずらす前）と、ここまでの終わり（詰めた時刻）
    let mut last: Option<f64> = None;
    let mut end = 0.0f64;
    for (s, packet) in ictx.packets() {
        if s.index() != idx {
            continue;
        }
        let Some(ts) = packet.dts().or(packet.pts()) else { continue };
        let raw = ts as f64 * tbf - origin;
        let dur = if packet.duration() > 0 { packet.duration() as f64 * tbf } else { step };
        if let Some(l) = last {
            if (raw - l).abs() > THRESHOLD {
                // 飛んだ: ここまでの終わりのすぐ後に続ける
                let pos = packet.position() as i64;
                let offset = end - raw;
                segs.push(Seg { pos: pos.max(segs.last().unwrap().pos + 1), raw0: raw, raw1: raw, offset });
            }
        }
        last = Some(raw);
        let g = segs.last_mut().unwrap();
        if g.raw0.is_nan() {
            g.raw0 = raw;
            g.raw1 = raw;
        }
        g.raw0 = g.raw0.min(raw);
        g.raw1 = g.raw1.max(raw);
        let t = raw + g.offset;
        end = end.max(t + dur);
        if packet.is_key() && packet.position() >= 0 {
            let kt = packet.pts().map(|p| p as f64 * tbf - origin + g.offset).unwrap_or(t);
            if keys.last().is_none_or(|k| kt - k.0 >= KEY_STEP) {
                keys.push((kt, packet.position() as i64));
            }
        }
    }
    // 途中で読めなくなったときは、途中までの結果を覚えない
    if crate::read_error(&ictx).is_some() {
        return None;
    }
    if segs.len() < 2 {
        return Some(None);
    }
    for g in &mut segs {
        if g.raw0.is_nan() {
            g.raw0 = 0.0;
            g.raw1 = 0.0;
        }
    }
    keys.sort_by(|a, b| a.0.total_cmp(&b.0));
    Some(Some(TimeMap { segs, keys, duration: end }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map() -> TimeMap {
        TimeMap {
            segs: vec![Seg { pos: 0, raw0: 0.0, raw1: 24.0, offset: 0.0 }, Seg { pos: 1000, raw0: 63.0, raw1: 80.0, offset: -39.0 }, Seg { pos: 2000, raw0: 139.0, raw1: 155.0, offset: -98.0 }],
            keys: vec![(0.0, 0), (10.0, 500), (24.5, 1000), (30.0, 1200), (41.5, 2000)],
            duration: 58.0,
        }
    }

    #[test]
    fn offsets_by_position_and_time() {
        let m = map();
        assert_eq!(m.offset_for(10, 5.0), 0.0);
        assert_eq!(m.offset_for(1500, 70.0), -39.0);
        assert_eq!(m.offset_for(2500, 150.0), -98.0);
        // 境目の後ろに並んだ前の区間の音声
        assert_eq!(m.offset_for(1010, 23.9), 0.0);
        // 位置が分からないときは時刻で
        assert_eq!(m.offset_for(-1, 140.0), -98.0);
        assert_eq!(m.jumps(), 2);
    }

    #[test]
    fn seek_points() {
        let m = map();
        assert_eq!(m.seek_point(-1.0), (0, None));
        assert_eq!(m.seek_point(0.0), (0, Some(0.0)));
        assert_eq!(m.seek_point(29.0), (1000, Some(24.5)));
        assert_eq!(m.seek_point(100.0), (2000, Some(41.5)));
    }

    #[test]
    fn text_round_trip() {
        let m = map();
        assert_eq!(TimeMap::from_text(&m.to_text()), Some(Some(m)));
        assert_eq!(TimeMap::from_text("none\n"), Some(None));
        assert_eq!(TimeMap::from_text("xx"), None);
    }
}
