//! スライサー: 動画・音声のファイルを切り分けた「スライス」を、鍵に割り当てて、音符で鳴らす音源。
//! 動画なら、鳴っているスライスの映像も一緒に出せる（並べ方は `film`、音は `lemonteavideo-sound` の `slicer`）。

use crate::model::{Clip, Extra, Media, Note, Song, Source, Stretch, Track};
use crate::time::{Tick, TimeMap};
use lemonteavideo_core::Rational;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

fn no(v: &bool) -> bool {
    !*v
}
fn yes() -> bool {
    true
}
fn is_true(v: &bool) -> bool {
    *v
}
fn zero(v: &f64) -> bool {
    *v == 0.0
}
fn voice() -> Stretch {
    Stretch::Voice
}
fn is_voice(v: &Stretch) -> bool {
    *v == Stretch::Voice
}

/// 並べるスライスの数の上限
pub const MOST: usize = 512;
/// 1 つのスライスの長さ（秒）の下限と上限
pub const SECS: (f64, f64) = (0.005, 600.0);
/// もとの音量で鳴る、音符の強さ
pub const FULL: u8 = 100;
/// スライスの音量の上限（dB）
pub const LOUD: f64 = 24.0;
/// 鍵盤に並べるときの、はじめの鍵（C2。ドラムのキックと同じ）
pub const FIRST: u8 = 36;

/// 動画の素材の、映像の大きさと速さ（音声だけの素材にはない）
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct Video {
    pub width: u32,
    pub height: u32,
    pub rate: Rational,
}

/// スライス
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Slice {
    /// 音源の中で重ならない番号（1 から。書いていなければ、置くときに付ける）
    #[serde(default)]
    pub id: u32,
    /// 素材（`Song::media` の ID）
    pub media: String,
    /// 素材の中の始まりと長さ（秒）
    pub from: f64,
    pub secs: f64,
    /// 鳴らす鍵（下・上）。1 つだけなら、もとの高さのまま鳴る。いくつもあれば、鍵に合わせて音程を付ける
    pub keys: [u8; 2],
    /// もとの音の高さ（鍵。小数は半音より細かい所）。None なら、下の鍵が、もとの高さ
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root: Option<f64>,
    #[serde(default, skip_serializing_if = "zero")]
    pub gain_db: f64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// 逆から
    #[serde(default, skip_serializing_if = "no")]
    pub reverse: bool,
    #[serde(flatten)]
    pub extra: Extra,
}

impl Slice {
    pub fn new(id: u32, media: &str, from: f64, secs: f64, key: u8) -> Slice {
        Slice { id, media: media.into(), from, secs, keys: [key, key], root: None, gain_db: 0.0, name: String::new(), reverse: false, extra: Default::default() }
    }

    pub fn end(&self) -> f64 {
        self.from + self.secs
    }

    pub fn plays(&self, key: u8) -> bool {
        (self.keys[0]..=self.keys[1]).contains(&key)
    }

    /// 鍵 `key` で、もとの音から動かす高さ（半音）
    pub fn semis(&self, key: u8) -> f64 {
        key as f64 - self.root.unwrap_or(self.keys[0] as f64)
    }

    /// 音程を付けて鳴らすものか
    pub fn tuned(&self) -> bool {
        self.keys[0] != self.keys[1] || self.root.is_some_and(|r| r != self.keys[0] as f64)
    }

    /// 名前（付けていなければ番号）
    pub fn label(&self) -> String {
        if self.name.is_empty() { tf!("スライス {}", self.id) } else { self.name.clone() }
    }
}

/// 音符がスライスより長いとき
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default, Hash)]
#[serde(rename_all = "snake_case")]
pub enum Long {
    /// スライスの終わりで、音は終わる
    #[default]
    Stop,
    /// 頭からくり返す
    Repeat,
    /// 声や楽器の、伸ばしている所を続ける
    Hold,
}

impl Long {
    pub const ALL: [Long; 3] = [Long::Stop, Long::Hold, Long::Repeat];

    pub fn label(self) -> &'static str {
        match self {
            Long::Stop => tr!("そこで終わる"),
            Long::Repeat => tr!("くり返す"),
            Long::Hold => tr!("音を伸ばす"),
        }
    }

    pub fn is_default(&self) -> bool {
        *self == Long::default()
    }
}

/// 音が終わったあとの映像
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default, Hash)]
#[serde(rename_all = "snake_case")]
pub enum After {
    /// 次の音まで、最後のコマを残す
    #[default]
    Keep,
    /// 消す
    Clear,
}

impl After {
    pub const ALL: [After; 2] = [After::Keep, After::Clear];

    pub fn label(self) -> &'static str {
        match self {
            After::Keep => tr!("次の音まで、最後のコマを残す"),
            After::Clear => tr!("消す"),
        }
    }

    fn is_default(&self) -> bool {
        *self == After::default()
    }
}

/// スライサーの映像の出し方
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Film {
    /// 映像を出す
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub on: bool,
    /// 1 音ごとに、左右を入れ替える
    #[serde(default, skip_serializing_if = "no")]
    pub flip: bool,
    #[serde(default, skip_serializing_if = "After::is_default")]
    pub after: After,
}

impl Default for Film {
    fn default() -> Self {
        Film { on: true, flip: false, after: After::Keep }
    }
}

impl Film {
    fn is_default(&self) -> bool {
        *self == Film::default()
    }
}

/// 画面の使い方（映像の出るスライサーのトラックが、いくつもあるとき。`Settings::screen`）
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default, Hash)]
#[serde(rename_all = "snake_case")]
pub enum Screen {
    /// いちばん新しい音の映像を、画面いっぱいに
    #[default]
    Newest,
    /// トラックごとに、画面を分ける
    Split,
}

impl Screen {
    pub const ALL: [Screen; 2] = [Screen::Newest, Screen::Split];

    pub fn label(self) -> &'static str {
        match self {
            Screen::Newest => tr!("いちばん新しい音を、画面いっぱいに"),
            Screen::Split => tr!("トラックごとに画面を分ける"),
        }
    }

    pub fn is_default(&self) -> bool {
        *self == Screen::default()
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Slicer {
    #[serde(default)]
    pub slices: Vec<Slice>,
    /// 音程を付けて鳴らすときの、高さの変え方（はじめは、長さを変えない「歌・1 つの楽器」）
    #[serde(default = "voice", skip_serializing_if = "is_voice")]
    pub stretch: Stretch,
    /// 声の高さの揺れをなくして、鍵の高さにぴったり合わせる（高さの変え方が「歌・1 つの楽器」のとき）
    #[serde(default, skip_serializing_if = "no")]
    pub flat: bool,
    #[serde(default, skip_serializing_if = "Long::is_default")]
    pub long: Long,
    /// 音符が先に終わっても、スライスの最後まで鳴らす
    #[serde(default, skip_serializing_if = "no")]
    pub whole: bool,
    #[serde(default, skip_serializing_if = "Film::is_default")]
    pub film: Film,
    #[serde(flatten)]
    pub extra: Extra,
}

impl Default for Slicer {
    fn default() -> Self {
        Slicer { slices: Vec::new(), stretch: Stretch::Voice, flat: false, long: Long::Stop, whole: false, film: Film::default(), extra: Default::default() }
    }
}

/// 音符とスライスの長さを比べるときの、ゆとり（秒）。拍を秒にするときの丸めで、1 回余計にくり返したり、伸ばしたりしないように
pub const SLACK: f64 = 0.005;

impl Slicer {
    /// スライス `s` を鍵 `key` で鳴らすときの速さ（テープのように高さを変えるものだけ、高さと一緒に変わる）
    pub fn speed(&self, s: &Slice, key: u8) -> f64 {
        if self.stretch == Stretch::Tape { (s.semis(key) / 12.0).exp2() } else { 1.0 }
    }

    /// 長さ `held` 秒の音符で鳴らしたとき、素材が進み続ける長さ（秒）。「音を伸ばす」では、そのあとを伸ばす
    pub fn runs(&self, s: &Slice, key: u8, held: f64) -> f64 {
        let once = s.secs / self.speed(s, key);
        match self.long {
            // 何回目かの終わりで、ちょうど音符が終わるなら、頭には戻らない（音の側と同じ数え方）
            Long::Repeat => {
                let all = ((held - SLACK) / once).ceil().max(1.0) * once;
                if self.whole { all } else { all.min(held) }
            }
            _ if self.whole => once,
            _ => once.min(held),
        }
    }

    /// 切り分けた範囲（始まり・長さ）を、`first` から順に、鍵に 1 つずつ割り当てる（鍵が足りない分は入れない）
    pub fn spread(media: &str, parts: &[(f64, f64)], first: u8) -> Slicer {
        let slices = parts.iter().zip(first..=127).enumerate().map(|(i, ((from, secs), key))| Slice::new(i as u32 + 1, media, *from, *secs, key)).collect();
        Slicer { slices, ..Default::default() }
    }

    pub fn into_source(self) -> Source {
        Source::Slicer { slicer: Arc::new(self) }
    }

    pub fn next_id(&self) -> u32 {
        self.slices.iter().map(|s| s.id).max().unwrap_or(0) + 1
    }

    pub fn slice(&self, id: u32) -> Option<&Slice> {
        self.slices.iter().find(|s| s.id == id)
    }

    /// 鍵 `key` で鳴るもの
    pub fn at(&self, key: u8) -> impl Iterator<Item = &Slice> {
        self.slices.iter().filter(move |s| s.plays(key))
    }

    /// まだ何も割り当てていない、いちばん低い鍵（`FIRST` から。なければ、いちばん上）
    pub fn free_key(&self) -> u8 {
        (FIRST..=127).chain(0..FIRST).find(|k| self.at(*k).next().is_none()).unwrap_or(127)
    }

    /// 鍵ごとに 1 つずつ、もとの高さのまま鳴らすものか（ドラムのように、行に名前を付けて見せる・調やコードで音を変えない）
    pub fn is_kit(&self) -> bool {
        !self.slices.is_empty() && self.slices.iter().all(|s| s.keys[0] == s.keys[1])
    }

    pub fn uses(&self, media: &str) -> bool {
        self.slices.iter().any(|s| s.media == media)
    }

    /// `range` 秒の中の、素材 `media` のスライス（1 つの鍵のもの）を、切り分け直した `list`（始まり・長さ）と入れ替える。
    /// 空いている鍵に、下から順に入れる（鍵が足りない分は入れない）。足した番号も返す
    pub fn replaced(&self, media: &str, range: (f64, f64), list: &[(f64, f64)]) -> (Slicer, Vec<u32>) {
        let mut n = self.clone();
        n.slices.retain(|s| !(s.media == media && s.keys[0] == s.keys[1] && s.from >= range.0 - 1e-3 && s.end() <= range.1 + 1e-3));
        let mut free: Vec<u8> = (FIRST..=127).chain(0..FIRST).filter(|k| n.at(*k).next().is_none()).collect();
        free.reverse();
        let mut made = Vec::new();
        for (from, secs) in list {
            let Some(k) = free.pop() else { break };
            let id = n.next_id();
            n.slices.push(Slice::new(id, media, *from, *secs, k));
            made.push(id);
        }
        (n, made)
    }

    /// スライス `s` を、鍵盤の高さに合わせて弾くもの。`root` は、もとの高さ（分からなければ C4）
    pub fn melody(s: &Slice, root: Option<f64>, film: Film) -> Slicer {
        let root = root.unwrap_or(60.0);
        let key = |d: f64| (root.round() + d).clamp(0.0, 127.0) as u8;
        let one = Slice { id: 1, keys: [key(-24.0), key(24.0)], root: Some(root), ..s.clone() };
        // 話し声は 1 音の中でも高さが動くので、平らにしないと、弾いた高さに聞こえない。
        // 音符ごとに同じ映像になるので、左右を入れ替えて、弾いているのが分かるように
        Slicer { slices: vec![one], flat: true, long: Long::Hold, film: Film { flip: true, ..film }, ..Default::default() }
    }

    /// スライスを、素材と同じ間隔で鳴らす音符のクリップ（`at` から）。`media` のものがあれば、それだけ
    pub fn lay(&self, media: Option<&str>, at: Tick, map: &TimeMap) -> Option<Clip> {
        let mut v: Vec<&Slice> = self.slices.iter().filter(|s| media.is_none_or(|m| s.media == m)).collect();
        if v.is_empty() {
            v = self.slices.iter().collect();
        }
        v.sort_by(|a, b| a.from.total_cmp(&b.from));
        let head = map.secs(at as f64) - v.first()?.from;
        let tick = |s: f64| map.tick(head + s).round() as Tick - at;
        let list: Vec<Note> = v.iter().map(|s| Note::new(tick(s.from), (tick(s.end()) - tick(s.from)).max(1), s.keys[0], FULL)).collect();
        let len = list.iter().map(Note::end).max()?;
        Some(Clip::notes(at, len, list))
    }

    /// 番号のないもの・重なったものがあるか
    pub(crate) fn unnumbered(&self) -> bool {
        let mut seen = std::collections::HashSet::new();
        self.slices.iter().any(|s| s.id == 0 || s.id >= crate::limits::TOP_ID || !seen.insert(s.id))
    }

    /// 番号のないもの・重なったものに、番号を付ける
    pub(crate) fn number(&mut self) {
        let mut seen = std::collections::HashSet::new();
        let mut next = self.slices.iter().map(|s| s.id).filter(|i| *i < crate::limits::TOP_ID).max().unwrap_or(0);
        for s in &mut self.slices {
            if s.id == 0 || s.id >= crate::limits::TOP_ID || !seen.insert(s.id) {
                next += 1;
                s.id = next;
                seen.insert(next);
            }
        }
    }

    /// 番号・鍵・長さを、正しい範囲に。直した所があれば true
    pub(crate) fn settle(&mut self) -> bool {
        let old = self.clone();
        self.slices.truncate(MOST);
        self.number();
        let num = |v: f64, lo: f64, hi: f64| if v.is_finite() { v.clamp(lo, hi) } else { 0f64.clamp(lo, hi) };
        for s in &mut self.slices {
            s.from = num(s.from, 0.0, 1e7);
            s.secs = num(s.secs, SECS.0, SECS.1);
            s.gain_db = num(s.gain_db, crate::edit::MIN_DB, LOUD);
            s.root = s.root.map(|r| num(r, 0.0, 127.0));
            let [a, b] = s.keys.map(|k| k.min(127));
            s.keys = [a.min(b), a.max(b)];
        }
        *self != old
    }
}

impl Track {
    pub fn slicer(&self) -> Option<&Arc<Slicer>> {
        if let Source::Slicer { slicer } = &self.source { Some(slicer) } else { None }
    }
}

impl Song {
    /// 素材 `m` を使っているか（クリップか、スライサーで）
    pub fn uses_media(&self, m: &str) -> bool {
        self.tracks.iter().any(|t| t.slicer().is_some_and(|s| s.uses(m)) || t.clips.iter().any(|c| c.as_audio().is_some_and(|a| a.uses(m))))
    }

    /// スライスの素材
    pub fn slice_media(&self, s: &Slice) -> Option<&Arc<Media>> {
        self.media(&s.media)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Editor, Op};

    #[test]
    fn slices_are_spread_over_the_keys_and_saved_compactly() {
        let s = Slicer::spread("m1", &[(0.0, 0.5), (0.5, 0.25), (1.0, 2.0)], FIRST);
        assert_eq!(s.slices.iter().map(|s| (s.id, s.keys, s.from, s.secs)).collect::<Vec<_>>(), [(1, [36, 36], 0.0, 0.5), (2, [37, 37], 0.5, 0.25), (3, [38, 38], 1.0, 2.0)]);
        assert!(s.is_kit() && s.free_key() == 39 && s.next_id() == 4);
        // はじめの値は書かない
        let v = serde_json::to_value(s.clone().into_source()).unwrap();
        assert_eq!(v["slicer"], serde_json::json!({ "slices": [
            { "id": 1, "media": "m1", "from": 0.0, "secs": 0.5, "keys": [36, 36] },
            { "id": 2, "media": "m1", "from": 0.5, "secs": 0.25, "keys": [37, 37] },
            { "id": 3, "media": "m1", "from": 1.0, "secs": 2.0, "keys": [38, 38] },
        ] }));
        assert_eq!(serde_json::from_value::<Source>(v).unwrap(), s.into_source());
        // 知らない項目は残す
        let v = serde_json::json!({ "type": "slicer", "slicer": { "slices": [{ "id": 1, "media": "m1", "from": 0.0, "secs": 1.0, "keys": [36, 60], "root": 41.5, "later": 3 }], "long": "repeat", "film": { "flip": true, "after": "clear" }, "new": [1] } });
        let s: Source = serde_json::from_value(v.clone()).unwrap();
        assert_eq!(serde_json::to_value(&s).unwrap(), v);
        let Source::Slicer { slicer } = &s else { panic!() };
        assert!(!slicer.is_kit() && slicer.slices[0].tuned() && slicer.slices[0].semis(44) == 2.5);
    }

    #[test]
    fn auto_cut_replaces_only_its_own_range() {
        let mut p = Slicer::spread("m1", &[(0.0, 1.0), (1.0, 1.0), (5.0, 1.0)], FIRST);
        p.slices.push(Slice { keys: [60, 72], ..Slice::new(9, "m1", 0.2, 0.3, 60) });
        p.slices.push(Slice::new(10, "m2", 0.0, 1.0, 50));
        let (n, made) = p.replaced("m1", (0.0, 2.0), &[(0.0, 0.5), (0.5, 0.5), (1.0, 1.0)]);
        // 範囲の外・ほかの素材・範囲の鍵のものは残る。空いた鍵から使う
        assert_eq!(n.slices.iter().map(|s| (s.id, s.media.as_str(), s.keys)).collect::<Vec<_>>(), [(3, "m1", [38, 38]), (9, "m1", [60, 72]), (10, "m2", [50, 50]), (11, "m1", [36, 36]), (12, "m1", [37, 37]), (13, "m1", [39, 39])]);
        assert_eq!(made, [11, 12, 13]);
        // 鍵が足りない分は入れない
        let many: Vec<(f64, f64)> = (0..200).map(|i| (i as f64, 1.0)).collect();
        let (n, made) = Slicer::default().replaced("m1", (0.0, 200.0), &many);
        assert_eq!((n.slices.len(), made.len(), n.slices[0].keys[0], n.slices[127].keys[0]), (128, 128, FIRST, FIRST - 1));
    }

    #[test]
    fn notes_keep_the_rhythm_of_the_material() {
        // 1 拍 = 0.5 秒
        let map = crate::TimeMap::new(&[crate::Tempo { at: 0, bpm: 120.0, ramp: false }], &[]);
        let p = Slicer::spread("m1", &[(2.0, 0.5), (2.5, 0.25), (3.5, 0.5)], FIRST);
        let t = crate::TICKS;
        let c = p.lay(Some("m1"), t, &map).unwrap();
        let v: Vec<(i64, i64, u8)> = c.as_notes().unwrap().list.iter().map(|n| (n.at, n.len, n.key)).collect();
        assert_eq!((c.at, v), (t, vec![(0, t, 36), (t, t / 2, 37), (t * 3, t, 38)]));
        assert!(Slicer::default().lay(None, 0, &map).is_none());
        let m = Slicer::melody(&p.slices[1], Some(57.3), Film::default());
        assert_eq!((m.slices[0].keys, m.slices[0].root, m.slices[0].from, m.is_kit()), ([33, 81], Some(57.3), 2.5, false));
    }

    #[test]
    fn broken_values_come_back_into_range() {
        let mut s = Slicer::spread("m1", &[(0.0, 0.5); 3], FIRST);
        s.slices[1].id = 1;
        s.slices[2] = Slice { id: u32::MAX, from: f64::NAN, secs: -1.0, keys: [200, 40], root: Some(1e9), gain_db: f64::INFINITY, ..s.slices[2].clone() };
        assert!(s.settle());
        assert_eq!(s.slices.iter().map(|s| s.id).collect::<Vec<_>>(), [1, 2, 3]);
        let x = &s.slices[2];
        assert_eq!((x.from, x.secs, x.keys, x.root, x.gain_db), (0.0, SECS.0, [40, 127], Some(127.0), 0.0));
        assert!(!s.settle());
        let mut many = Slicer::spread("m1", &[(0.0, 0.5)], FIRST);
        many.slices = vec![many.slices[0].clone(); 2000];
        assert!(many.settle() && many.slices.len() == MOST && many.next_id() == MOST as u32 + 1);
    }

    /// 使っている素材は消せない。ない素材は指せない
    #[test]
    fn media_used_by_a_slicer_stays() {
        let mut e = Editor::new(Song::default());
        let m = e.apply(Op::AddMedia { media: Media { path: "c:/a.mp4".into(), secs: 10.0, ..Default::default() } }).unwrap().created[0].clone();
        let track = |m: &str| Op::AddTrack { track: Track { source: Slicer::spread(m, &[(0.0, 1.0)], FIRST).into_source(), ..Default::default() }, index: None };
        assert!(e.apply(track("nothing")).is_err());
        // 番号は、置くときに付く
        let source: Source = serde_json::from_value(serde_json::json!({ "type": "slicer", "slicer": { "slices": [{ "media": m, "from": 0.0, "secs": 1.0, "keys": [36, 36] }, { "media": m, "from": 1.0, "secs": 1.0, "keys": [37, 37] }] } })).unwrap();
        let t = e.apply(Op::AddTrack { track: Track { source, ..Default::default() }, index: None }).unwrap().created[0].clone();
        assert_eq!(e.song().track(&t).unwrap().slicer().unwrap().slices.iter().map(|s| s.id).collect::<Vec<_>>(), [1, 2]);
        e.apply(Op::RemoveTracks { ids: vec![t] }).unwrap();
        // 範囲の外の値は断る
        let mut bad = Slicer::spread(&m, &[(0.0, 1.0)], FIRST);
        bad.slices[0].secs = -1.0;
        assert!(e.apply(Op::AddTrack { track: Track { source: bad.into_source(), ..Default::default() }, index: None }).is_err());
        let t = e.apply(track(&m)).unwrap().created[0].clone();
        assert!(e.song().uses_media(&m) && e.song().track(&t).unwrap().is_drums());
        assert!(e.apply(Op::RemoveMedia { ids: vec![m.clone()] }).is_err());
        let set = |s: Source| Op::SetTrack { id: t.clone(), name: None, color: None, source: Some(s), fixed: None, index: None };
        assert!(e.apply(set(Slicer::spread("nothing", &[(0.0, 1.0)], FIRST).into_source())).is_err());
        e.apply(set(Source::Gm { program: 0, bank: 0, drums: false })).unwrap();
        e.apply(Op::RemoveMedia { ids: vec![m] }).unwrap();
        assert!(e.song().media.is_empty());
    }
}
