//! 画面の状態と、画面の部品が共通で使うもの（曲・再生・表示の範囲）。

use crate::doc::Doc;
use crate::parts::Level;
use crate::player::Player;
use lemonteavideo_i18n::{nt, tr};
use lemonteavideo_song::model::{AraData, Body, Media, TrackKind, ara_media};
use lemonteavideo_song::{Clip, Editor, Note, Op, Song, TICKS, Tick, TimeMap, Track};
use lemonteavideo_sound::event::Kind;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

/// 聞き取ったコード（並べるコマンドと、その中身）
pub type Hearing = Result<Option<(Vec<Op>, lemonteavideo_sound::listen::Heard)>, String>;

/// 横の表示の範囲: 左端の時刻と、4 分音符 1 つの幅（画素）
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Span {
    pub left: f64,
    pub px: f64,
}

impl Span {
    pub fn x(&self, t: f64) -> f32 {
        ((t - self.left) / TICKS as f64 * self.px) as f32
    }

    pub fn t(&self, x: f32) -> f64 {
        self.left + x as f64 / self.px * TICKS as f64
    }

    /// 1 画素の長さ
    pub fn per(&self) -> f64 {
        TICKS as f64 / self.px
    }

    /// `x` の所を動かさずに `k` 倍する
    pub fn zoom(&mut self, x: f32, k: f64) {
        let t = self.t(x);
        self.px = (self.px * k).clamp(0.5, 2000.0);
        self.left = (t - x as f64 * self.per()).max(-40.0 * self.per());
    }

    pub fn scroll(&mut self, px: f32) {
        self.left = (self.left + px as f64 * self.per()).max(-40.0 * self.per());
    }

    /// `a`〜`b` が幅 `w` に収まるように
    pub fn fit(&mut self, a: f64, b: f64, w: f32) {
        self.px = (w as f64 * 0.94 / ((b - a).max(1.0) / TICKS as f64)).clamp(0.5, 2000.0);
        self.left = a - w as f64 * 0.03 * self.per();
    }
}

/// 縦の線（時刻, 強さ: 0 = 小節・1 = 拍・2 = 細かい所）
pub fn grid(map: &TimeMap, s: &Span, w: f32) -> Vec<(Tick, u8)> {
    let (from, to) = (s.left.max(0.0) as Tick, s.t(w).max(0.0) as Tick);
    let mut v = Vec::new();
    let mut bar = map.bar_beat(from).0;
    loop {
        let (a, b) = (map.bar_start(bar), map.bar_start(bar + 1));
        if a > to || v.len() > 6000 {
            return v;
        }
        // 小節が細かすぎるときは、2・4・8… 小節ごと
        let wide = (b - a) as f64 / s.per();
        let every = (10.0 / wide).log2().ceil().max(0.0).exp2() as i64;
        if bar.rem_euclid(every) == 0 {
            v.push((a, 0));
        }
        let m = map.meter(a);
        let beat = m.beat_len();
        if beat as f64 / s.per() >= 9.0 {
            let fine = [16, 12, 8, 4, 2].into_iter().map(|d| beat / d).find(|f| *f as f64 / s.per() >= 9.0 && beat % f == 0);
            let step = fine.unwrap_or(beat);
            let mut t = a + step;
            while t < b {
                v.push((t, if (t - a) % beat == 0 { 1 } else { 2 }));
                t += step;
            }
        }
        bar += 1;
    }
}

/// 合わせる間隔
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Snap {
    Off,
    /// 拡大に合わせて決める
    #[default]
    Auto,
    Bar,
    Len(Tick),
}

pub const SNAPS: [(Snap, &str); 14] = [
    (Snap::Auto, nt!("自動")),
    (Snap::Bar, nt!("1 小節")),
    (Snap::Len(TICKS * 2), "1/2"),
    (Snap::Len(TICKS), "1/4"),
    (Snap::Len(TICKS / 2), "1/8"),
    (Snap::Len(TICKS / 4), "1/16"),
    (Snap::Len(TICKS / 8), "1/32"),
    (Snap::Len(TICKS / 16), "1/64"),
    (Snap::Len(TICKS * 2 / 3), nt!("1/4 の 3 連符")),
    (Snap::Len(TICKS / 3), nt!("1/8 の 3 連符")),
    (Snap::Len(TICKS / 6), nt!("1/16 の 3 連符")),
    (Snap::Len(TICKS * 3 / 4), nt!("1/8 の付点")),
    (Snap::Len(TICKS * 3 / 8), nt!("1/16 の付点")),
    (Snap::Off, nt!("合わせない")),
];

impl Snap {
    pub fn label(self) -> &'static str {
        SNAPS.iter().find(|s| s.0 == self).map_or("", |s| lemonteavideo_i18n::tr(s.1))
    }

    /// 間隔の長さ（合わせないなら 1）
    pub fn step(self, s: &Span, map: &TimeMap, at: Tick) -> Tick {
        match self {
            Snap::Off => 1,
            Snap::Len(l) => l,
            Snap::Bar => map.meter(at.max(0)).bar_len(),
            Snap::Auto => {
                let m = map.meter(at.max(0));
                [16, 8, 4, 2, 1].into_iter().map(|d| m.beat_len() / d).find(|l| *l as f64 / s.per() >= 12.0).unwrap_or(m.bar_len())
            }
        }
    }
}

/// `t` を、小節の頭から数えて `step` ごとの所に合わせる
pub fn snap(map: &TimeMap, t: f64, step: Tick) -> Tick {
    let v = round(map, t, step, f64::round);
    // 小節の終わりが間隔で割り切れないときは、次の小節の頭にも合う
    let end = map.bar_of(t.max(0.0) as Tick).1;
    if step > 1 && (end as f64 - t).abs() < (v as f64 - t).abs() { end } else { v }
}

/// 同じく、手前に
pub fn snap_down(map: &TimeMap, t: f64, step: Tick) -> Tick {
    round(map, t, step, f64::floor)
}

fn round(map: &TimeMap, t: f64, step: Tick, f: fn(f64) -> f64) -> Tick {
    let t = t.max(0.0);
    if step <= 1 {
        return f(t) as Tick;
    }
    let (a, b) = map.bar_of(t as Tick);
    (a + f((t - a as f64) / step as f64) as Tick * step).min(b.max(a + step))
}

/// 下の画面
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Pane {
    #[default]
    Roll,
    /// コードと伴奏
    Compose,
    Mixer,
}

/// ピアノロールの道具
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Tool {
    Select,
    #[default]
    Draw,
    Erase,
}

/// トラックの並びの道具
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Hand {
    #[default]
    Select,
    /// クリックで分ける・なぞった所を切り取る
    Cut,
    /// オートメーションの段を、なぞって描く（クリップには、選ぶ道具と同じ）
    Draw,
}

/// トラックの並びの上でのドラッグ
#[derive(Clone, Debug, Default)]
pub enum Drag {
    #[default]
    None,
    /// クリップを動かす: もとのクリップ（トラックの番目と）・つかんだ時刻・つかんだ段
    /// `slid` は、横にも動かしたか
    Move { from: Vec<(usize, Arc<Clip>)>, grab: f64, row: usize, copy: bool, moved: bool, slid: bool },
    /// 端を動かす
    Trim { clip: Arc<Clip>, right: bool },
    /// フェードの長さ
    Fade { clip: Arc<Clip>, out: bool },
    /// クリップの音量: もとの音量（つかんだものが先頭）・線の高さ・前の縦の位置・線が端から端まで動く長さ（画素）
    Gain { from: Vec<(String, f64)>, place: f64, last: f32, run: f32 },
    /// カットツールでなぞっている: 切るクリップ（つかんだものが先頭）と、押した時刻・押した横の位置
    Cut { ids: Vec<String>, from: f64, x: f32 },
    /// 囲んで選ぶ（始まりの点。画面の左上から数えた、中身の位置）
    Band { at: (f64, f32), keep: Vec<String> },
    /// くり返しの範囲
    Cycle { from: Tick },
    /// コードを動かす・端を動かす: ほかのコードと、もとのコード・つかんだ時刻・つかんだ所
    Chord { rest: Vec<lemonteavideo_song::ChordAt>, home: lemonteavideo_song::ChordAt, grab: f64, part: crate::strips::Part, copy: bool, moved: bool },
    /// 場面の始まりを動かす: もとの並びと、つかんだものの番目・つかんだ時刻
    Scene { from: Vec<lemonteavideo_song::Section>, index: usize, grab: f64, moved: bool },
    Seek,
    /// 段の高さ
    Height { id: String },
    /// 段の並べ替え
    Order { id: String },
}

/// ピアノロールの上でのドラッグ
#[derive(Clone, Debug, Default)]
pub enum RollDrag {
    #[default]
    None,
    /// もとの音符・つかんだ時刻と高さ・つかんだ音符
    Move { from: Vec<Note>, grab: (f64, i32), note: u32, copy: bool, moved: bool, slid: bool },
    Length { from: Vec<Note>, note: u32, left: bool, grab: f64, moved: bool },
    /// 今描いている音符
    New { at: Tick, key: u8 },
    Band { at: (f64, f32), keep: Vec<u32> },
    /// なぞって消した音符
    EraseNotes(Vec<u32>),
    /// ドラムのマス目を押している・なぞっている
    Cells(Cells),
    /// 強さの線。`note` がなければ、なぞった所の音符を、その高さに（`done` は、これまでになぞったもの）
    Velocity { from: Vec<Note>, note: Option<u32>, at: f32, done: std::collections::BTreeMap<u32, u8> },
    /// 音単位の編集: 選んだ音を動かす。つかんだ点・つかんだ音の高さ・動かした半音と秒・向き（横なら true）
    Voice { ids: Vec<u32>, grab: (f32, f32), lead: f64, keys: f64, secs: f64, side: Option<bool> },
    /// 音単位の編集: 長さ（もとの長さに対する割合）
    VoiceEnd { id: u32, scale: f64 },
}

/// ドラムのマス目で、押したときにすること
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum How {
    Put,
    Erase,
    Strength,
}

/// ドラムのマス目のドラッグ: 行の楽器・すること・強さ・前の横の位置・足す音の番号の始まりと、ここまでに触ったマス・変えたもの
#[derive(Clone, Debug)]
pub struct Cells {
    pub key: u8,
    pub how: How,
    pub vel: u8,
    pub x: f32,
    /// 押した音のマス
    pub from: Tick,
    pub first: u32,
    pub seen: Vec<Tick>,
    pub add: Vec<Note>,
    pub set: Vec<lemonteavideo_song::edit::NoteChange>,
    pub gone: Vec<u32>,
}

pub struct View {
    pub span: Span,
    /// 縦の位置と、段の高さ（決めたものだけ）
    pub top: f32,
    /// 見える所まで動かすトラック
    pub reveal: Option<String>,
    pub heights: HashMap<String, f32>,
    /// オートメーションの段
    pub autos: crate::autos::Autos,
    /// 外部のプラグイン（選ぶ窓・値の一覧）
    pub plugs: crate::plugs::Look,
    pub ara: crate::ara_ui::Look,
    pub roll: Span,
    /// ピアノロールの縦の位置（上端の高さ。鍵の番号）と、1 つの高さ
    pub roll_top: f32,
    pub key_h: f32,
    /// ドラムのマス目
    pub drums: crate::drums::Look,
    /// 強さ・値の動きの欄の高さと、そこに出すもの
    pub lane_h: f32,
    pub lane: String,
    pub snap: Snap,
    pub roll_snap: Snap,
    pub pane: Pane,
    pub tool: Tool,
    /// トラックの並びの道具
    pub hand: Hand,
    pub drag: Drag,
    pub roll_drag: RollDrag,
    /// オートメーションの段・下の欄の曲線の、つかんでいる点や、描いている線
    pub grab: Option<crate::curve::Grab>,
    /// なぞって描くときの、手ぶれ補正の強さ（0〜100）
    pub smooth: f32,
    /// ピアノロールのドラッグを始めたときの、クリップの長さ
    pub roll_len: Tick,
    /// そのとき隠れていた音符（`roll::hidden`）
    pub roll_hidden: Vec<(u32, Tick)>,
    /// 次に描く音符の長さと強さ（最後に触ったものに合わせる）
    pub last_len: Tick,
    pub last_vel: u8,
    /// 止まっているときの再生位置
    pub cursor: f64,
    /// くり返しの範囲と、使うか
    pub cycle: Option<(Tick, Tick)>,
    pub cycle_on: bool,
    /// 再生位置を追いかける
    pub follow: bool,
    /// エフェクトの調整を開いている所（トラック, 番号）
    pub fx: Option<(String, u32)>,
    /// 名前を変えている所（種類と ID, 打っている文字）
    pub rename: Option<(String, String)>,
    /// 初めて表示したとき、全体が入るように合わせる
    pub fit: bool,
    pub roll_fit: Option<String>,
    /// 試しに鳴らしている音（トラック, 高さ）
    pub touch: Option<(String, u8, Instant)>,
    /// 音を切らずに進めた先（`Cx::nudge`）
    pub nudged: Option<f64>,
    /// ステップ入力で進んだ（ピアノロールが追いかけたら、false に戻す）
    pub stepped: bool,
    /// 1 音ずつに分けるように頼んだクリップ
    pub sing_ask: Option<String>,
    pub compose: crate::compose::Compose,
    pub transpose: crate::compose::Transpose,
    pub tempo: crate::inspect::TempoFind,
    /// 歌の編集で、つかんだ音を鳴らすか。鳴らしている音 (クリップ, 音の番号) と、止める時刻（つかんでいる間は None）
    pub voice_sound: bool,
    pub ringing: Option<(String, u32, Arc<lemonteavideo_sound::sing::Hold>, Option<Instant>)>,
    /// 縦のスクロールバーの端をつかんだときの、トラックの高さ
    pub bar_base: Vec<(String, f32)>,
    /// 歌の位置を伴奏に合わせている間
    pub align: Option<crate::align_ui::Align>,
    /// クリップの音量をそろえている間
    pub level: Option<crate::level_ui::Level>,
    /// 伴奏とぶつかりそうな音の目印と、ハモリを作っている間
    pub doubt: crate::voice::Doubt,
    /// 歌の編集画面の、幅（画素）と、見えている鍵の数
    pub roll_wide: f32,
    pub roll_rows: f32,
    /// 音声からコードを聞き取っている間
    pub hearing: Option<Listening>,
    /// 録音
    pub rec: crate::song_rec::RecView,
    /// スライサーの切り分ける窓と、映像の窓を出すか
    pub slicer: crate::slicer_ui::Look,
    pub film: bool,
    /// 場面の一覧の窓を出すか
    pub scenes: bool,
    /// 次に描くとき、ここが見えるように、タイムラインを動かす
    pub aim: Option<Tick>,
    /// MIDI の機器で弾いているもの
    pub midi: crate::midi_in::Look,
    /// 試しに鳴らしている和音
    strum: Option<Strum>,
}

/// コードを聞き取っている間: 結果と、始めたときの曲・クリップ（変わっていたら、並べない）
pub struct Listening {
    pub rx: std::sync::mpsc::Receiver<Hearing>,
    pub song: Arc<Song>,
    pub clip: Option<Arc<Clip>>,
}

/// 順に鳴らす和音: トラック・残りの (鍵, 秒)・今鳴っている鍵・次へ移る時刻
struct Strum {
    track: String,
    rest: std::collections::VecDeque<(Vec<u8>, f32)>,
    on: Vec<u8>,
    until: Instant,
}

/// 手ぶれ補正の強さの設定の名前
const SMOOTH: &str = "daw_smooth";

impl View {
    /// 手ぶれ補正の強さを変えて、覚えておく
    pub fn set_smooth(&mut self, v: f32) {
        if v != self.smooth {
            self.smooth = v;
            lemonteavideo_media::ffmpeg_exe::write_setting(SMOOTH, (v as f64).into());
        }
    }
}

impl Default for View {
    fn default() -> Self {
        View {
            span: Span { left: 0.0, px: 28.0 },
            top: 0.0,
            reveal: None,
            heights: HashMap::new(),
            autos: Default::default(),
            plugs: Default::default(),
            ara: Default::default(),
            roll: Span { left: 0.0, px: 80.0 },
            roll_top: 84.0,
            key_h: 14.0,
            drums: Default::default(),
            lane_h: 70.0,
            lane: "vel".into(),
            snap: Snap::Auto,
            roll_snap: Snap::Auto,
            pane: Pane::Roll,
            tool: Tool::Draw,
            hand: Hand::Select,
            drag: Drag::None,
            roll_drag: RollDrag::None,
            grab: None,
            smooth: crate::setting(SMOOTH, |v| v.as_f64()).map_or(crate::curve::SMOOTH, |v| v.clamp(0.0, 100.0) as f32),
            roll_len: 0,
            roll_hidden: vec![],
            last_len: TICKS,
            last_vel: 100,
            cursor: 0.0,
            cycle: None,
            cycle_on: false,
            follow: true,
            fx: None,
            rename: None,
            fit: true,
            roll_fit: None,
            touch: None,
            nudged: None,
            stepped: false,
            sing_ask: None,
            compose: Default::default(),
            transpose: Default::default(),
            tempo: Default::default(),
            voice_sound: crate::setting("daw_voice_sound", |v| v.as_bool()).unwrap_or(true),
            ringing: None,
            bar_base: Vec::new(),
            align: None,
            level: None,
            doubt: Default::default(),
            roll_wide: 800.0,
            roll_rows: 24.0,
            hearing: None,
            rec: Default::default(),
            slicer: Default::default(),
            film: false,
            scenes: false,
            aim: None,
            midi: Default::default(),
            strum: None,
        }
    }
}

/// 試しの和音の、音の番号の始まり（曲の音符と重ならないように）
const STRUM: u32 = u32::MAX - 64;

/// 写したクリップ（別の曲にも貼れるように、素材と、もとのトラックも）
#[derive(Default)]
pub struct Board {
    /// (いちばん上の段から数えた段, クリップ)
    pub clips: Vec<(usize, Clip)>,
    media: Vec<Arc<Media>>,
    /// もとのトラックがスライサーのときの、スライスの素材（トラックも作るときだけ使う）
    sliced: Vec<Arc<Media>>,
    /// ARA2 のプラグインが、素材を調べた結果（クリップの編集と一緒に使う）
    ara: Vec<Arc<AraData>>,
    /// 段ごとの、もとのトラック（クリップは除いたもの）
    tracks: HashMap<usize, Track>,
}

/// 画面の部品に渡すもの
pub struct Cx {
    pub doc: Doc,
    pub player: Player,
    pub view: View,
    pub levels: HashMap<String, Level>,
    pub board: Board,
    pub note_board: Vec<Note>,
    /// 画面の下に出す知らせ（悪い知らせか）
    pub message: Option<(String, bool, Instant)>,
    /// 再生の側に渡した版
    sent: (u64, Option<(Tick, Tick)>),
    seen: Instant,
}

impl Cx {
    pub fn new(doc: Doc, player: Player) -> Cx {
        Cx { sent: (doc.editor.revision(), None), doc, player, view: View::default(), levels: HashMap::new(), board: Board::default(), note_board: vec![], message: None, seen: Instant::now() }
    }

    /// 別の曲にする
    pub fn swap(&mut self, doc: Doc) {
        // 前の曲のプラグインの画面を、新しい曲に書き戻さないように
        if let Some(r) = self.player.bank().rack() {
            r.want(&[]);
            r.drain();
            r.drain_ara();
            r.asks();
        }
        // 試しに鳴らしている音を止める
        self.still();
        crate::voice::hush(self);
        self.player.hold(None);
        self.player.listen(None);
        self.player.play(false, Some(0));
        self.player.open_song(doc.song());
        let snaps = (self.view.snap, self.view.roll_snap, self.view.follow, self.view.lane_h, self.view.film, self.view.scenes);
        self.view = View::default();
        (self.view.snap, self.view.roll_snap, self.view.follow, self.view.lane_h, self.view.film, self.view.scenes) = snaps;
        self.levels.clear();
        self.doc = doc;
        self.sent = (self.doc.editor.revision(), None);
        self.player.cycle(None);
    }

    pub fn say(&mut self, s: impl Into<String>) {
        self.message = Some((s.into(), false, Instant::now()));
    }

    pub fn complain(&mut self, s: impl Into<String>) {
        self.message = Some((s.into(), true, Instant::now()));
    }

    /// 変わった曲を再生の側に渡し、メーターを進める（毎フレーム）
    pub fn tick(&mut self) {
        if let Some(e) = self.doc.error.take() {
            self.complain(e);
        }
        let map = self.doc.map();
        let r = self.doc.editor.revision();
        if self.sent.0 != r {
            self.sent.0 = r;
            let s = self.doc.song().clone();
            // 録っている間は、録る所の前の歌を鳴らさない
            let s = match self.view.rec.live.as_ref().filter(|l| l.mask) {
                Some(l) => Arc::new(crate::song_rec::without_old(&s, l)),
                None => s,
            };
            self.player.set_song(&s);
            self.player.bank().prune(&s);
            self.sent.1 = None;
        }
        // 録っている間は、くり返しの範囲も、入れるかも、始めたときのまま
        if let Some(c) = self.view.rec.live.as_ref().map(|l| l.cycle) {
            self.view.cycle_on = c.is_some();
            self.view.cycle = c.or(self.view.cycle);
        }
        let cycle = self.view.cycle.filter(|c| self.view.cycle_on && c.1 > c.0);
        if self.sent.1 != cycle {
            self.sent.1 = cycle;
            let at = |t: Tick| self.sample(&map, t as f64);
            self.player.cycle(cycle.map(|(a, b)| (at(a), at(b))));
        }
        let dt = self.seen.elapsed().as_secs_f32().min(0.25);
        self.seen = Instant::now();
        let info = self.player.info();
        for (k, m) in &info.meters {
            self.levels.entry(k.clone()).or_default().feed(m.take(), dt);
        }
        self.levels.retain(|k, _| info.meters.contains_key(k));
        // 試しに鳴らした音を止める
        if let Some((t, key, _)) = self.view.touch.take_if(|t| t.2.elapsed().as_secs_f32() > 0.35) {
            self.quiet(&t, key);
        }
        if self.view.strum.as_ref().is_some_and(|s| s.until <= Instant::now())
            && let Some(mut s) = self.view.strum.take()
        {
            self.hush(&s);
            if let Some((keys, secs)) = s.rest.pop_front() {
                for (i, k) in keys.iter().enumerate() {
                    self.player.send(&s.track, Kind::press(STRUM + i as u32, *k, 0.62));
                }
                (s.on, s.until) = (keys, Instant::now() + std::time::Duration::from_secs_f32(secs));
                self.view.strum = Some(s);
            }
        }
    }

    /// 曲を、再生の側に渡し直す
    pub fn resend(&mut self) {
        self.sent = (0, None);
    }

    /// 和音を順に鳴らす（前のものは止める）
    pub fn strum(&mut self, track: &str, list: Vec<(Vec<u8>, f32)>) {
        if let Some(s) = self.view.strum.take() {
            self.hush(&s);
        }
        self.view.strum = Some(Strum { track: track.into(), rest: list.into(), on: vec![], until: Instant::now() });
    }

    fn hush(&mut self, s: &Strum) {
        for (i, k) in s.on.iter().enumerate() {
            self.player.send(&s.track, Kind::Off { note: STRUM + i as u32, key: *k });
        }
    }

    fn sample(&self, map: &TimeMap, t: f64) -> i64 {
        (map.secs(t) * self.doc.song().settings.sample_rate as f64).round() as i64
    }

    /// 今の再生位置（時刻）
    pub fn now(&mut self) -> f64 {
        if self.player.playing()
            && let Some(p) = self.player.position()
        {
            let rate = self.doc.song().settings.sample_rate as f64;
            return self.doc.map().tick(p / rate).max(0.0);
        }
        self.view.cursor
    }

    /// 録っている間か（曲を動かすと、録った歌・弾いた音の位置が分からなくなる）
    pub fn taping(&self) -> bool {
        self.view.rec.live.is_some()
    }

    pub fn play(&mut self, on: bool) {
        if on && self.taping() {
            return;
        }
        self.still();
        if on {
            let map = self.doc.map();
            self.player.play(true, Some(self.sample(&map, self.view.cursor)));
        } else {
            self.view.cursor = self.now();
            self.player.play(false, None);
        }
    }

    pub fn seek(&mut self, t: f64) {
        if self.taping() {
            return;
        }
        self.still();
        (self.view.cursor, self.view.nudged) = (t.max(0.0), None);
        let map = self.doc.map();
        self.player.seek(self.sample(&map, self.view.cursor));
    }

    /// 止まっている間に、位置だけを進める（鳴らしている音は切らない。並べたコードや、ステップ入力の音符の次へ）
    pub fn nudge(&mut self, t: f64) {
        (self.view.cursor, self.view.nudged) = (t.max(0.0), Some(t.max(0.0)));
        let map = self.doc.map();
        self.player.place(self.sample(&map, self.view.cursor));
    }

    /// 試しに鳴らしている音（画面の鍵盤・スライス・和音）を全部止める
    fn still(&mut self) {
        if let Some((t, key, _)) = self.view.touch.take() {
            self.quiet(&t, key);
        }
        if let Some(s) = self.view.strum.take() {
            self.hush(&s);
        }
    }

    /// 試しに鳴らした音を止める（離しても最後まで鳴らすスライスも。曲の音は、そのまま）
    pub fn quiet(&mut self, track: &str, key: u8) {
        self.player.send(track, Kind::Off { note: u32::MAX, key });
        if self.doc.song().track(track).is_some_and(|t| t.slicer().is_some()) {
            self.player.send(track, Kind::Hush(Some(u32::MAX)));
        }
    }

    fn strike(&mut self, track: &str, key: u8, vel: u8, long: f32) {
        if let Some((t, k, _)) = self.view.touch.take() {
            self.quiet(&t, k);
        }
        self.player.send(track, Kind::On { note: u32::MAX, key, vel: vel as f32 / 127.0, cents: 0.0, long, past: 0.0 });
        self.view.touch = Some((track.into(), key, Instant::now()));
    }

    /// 音を少しだけ鳴らして確かめる
    pub fn touch(&mut self, track: &str, key: u8, vel: u8) {
        self.strike(track, key, vel, f32::INFINITY);
    }

    /// `secs` 秒の間、鳴らし続ける
    pub fn touch_for(&mut self, track: &str, key: u8, vel: u8, secs: f64) {
        self.strike(track, key, vel, secs as f32);
        if let Some(t) = &mut self.view.touch {
            t.2 += std::time::Duration::from_secs_f64((secs - 0.3).max(0.0));
        }
    }

    /// 画面の鍵盤: 押している間、毎フレーム呼ぶ（押した瞬間に鳴り、離すと止まる）
    pub fn press(&mut self, track: &str, key: u8, vel: u8) {
        match &mut self.view.touch {
            Some((t, k, at)) if t == track && *k == key => *at = Instant::now(),
            _ => self.touch(track, key, vel),
        }
    }

    /// 選んでいるクリップを写しておく
    pub fn copy_clips(&mut self) {
        let base = self.doc.song().tracks.iter().position(|t| t.clips.iter().any(|c| self.doc.clips.contains(&c.id))).unwrap_or(0);
        let song = self.doc.song().clone();
        let picked = |t: &Track| t.clips.iter().filter(|c| self.doc.clips.contains(&c.id)).cloned().collect::<Vec<_>>();
        let rows: Vec<(usize, &Arc<Track>, Vec<Arc<Clip>>)> = song.tracks.iter().enumerate().map(|(i, t)| (i.saturating_sub(base), t, picked(t))).filter(|r| !r.2.is_empty()).collect();
        let media = song.media.iter().filter(|m| rows.iter().flat_map(|r| &r.2).any(|c| c.as_audio().is_some_and(|a| a.uses(&m.id)))).cloned().collect();
        let sliced = song.media.iter().filter(|m| rows.iter().filter_map(|r| r.1.slicer()).any(|p| p.slices.iter().any(|s| s.media == m.id))).cloned().collect();
        let edited = |d: &AraData| rows.iter().flat_map(|r| &r.2).filter_map(|c| c.as_audio()).any(|a| a.ara.iter().chain(a.takes.iter().filter_map(|t| t.ara.as_ref())).any(|e| (&e.archive, &e.source) == (&d.archive, &d.source)));
        let ara = song.ara.iter().filter(|d| edited(d)).cloned().collect();
        let bare = |t: &Track| Track { name: t.name.clone(), kind: t.kind, color: t.color.clone(), source: t.source.clone(), ..Default::default() };
        self.board = Board { clips: rows.iter().flat_map(|(i, _, v)| v.iter().map(|c| (*i, (**c).clone()))).collect(), media, sliced, ara, tracks: rows.iter().map(|(i, t, _)| (*i, bare(t))).collect() };
    }

    /// 写したクリップを `at` から置く（選んでいるトラックから下へ。種類の合う段がなければ、新しいトラックを足す）
    pub fn paste_clips(&mut self, at: Tick) {
        let song = self.doc.song().clone();
        let base = self.doc.track.as_ref().and_then(|t| song.track_index(t)).unwrap_or(0);
        match self.board.ops(&song, base, at) {
            Ok(ops) if ops.is_empty() => {}
            Ok(ops) => {
                if let Some(o) = self.doc.apply_all(ops) {
                    let now = self.doc.song().clone();
                    self.doc.clips = o.created.into_iter().filter(|id| now.clip(id).is_some()).collect();
                }
            }
            Err(e) => self.complain(e),
        }
    }

    /// 選んでいるクリップを、すぐ後ろに写す
    pub fn duplicate_clips(&mut self) {
        let map = self.doc.map();
        let v = self.doc.picked();
        let (Some(a), Some(b)) = (v.iter().map(|c| c.1.at).min(), v.iter().map(|c| c.1.end(&map)).max()) else { return };
        let ops = v.iter().map(|(t, c)| Op::AddClips { track: t.id.clone(), clips: vec![Clip { at: c.at + b - a, ..(**c).clone() }] }).collect();
        if let Some(o) = self.doc.apply_all(ops) {
            self.doc.clips = o.created.into_iter().collect();
        }
    }

    /// 選んでいるクリップ（なければ、再生位置に掛かる全部）を再生位置で分ける
    pub fn split_here(&mut self) {
        let at = self.now().round() as Tick;
        let map = self.doc.map();
        let ids: Vec<String> = self.doc.song().tracks.iter().flat_map(|t| &t.clips).filter(|c| c.at < at && at < c.end(&map) && (self.doc.clips.is_empty() || self.doc.clips.contains(&c.id))).map(|c| c.id.clone()).collect();
        if ids.is_empty() {
            return self.say(tr!("再生位置に、分けられるクリップがありません"));
        }
        self.doc.apply(Op::SplitClips { ids, at });
    }
}

impl Board {
    /// `song` の `base` 番目のトラックから下へ、`at` から貼るコマンド
    fn ops(&self, song: &Song, base: usize, at: Tick) -> lemonteavideo_song::Result<Vec<Op>> {
        let Some(first) = self.clips.iter().map(|c| c.1.at).min() else { return Ok(vec![]) };
        // 素材の番号は、曲ごとに違う: 同じファイルを探して、なければ足す（足したときの番号は、試しに実行して知る）
        let mut e = Editor::new(song.clone());
        let mut ops = Vec::new();
        // 貼り先の曲での、素材の番号（なければ足す）
        let bring = |e: &mut Editor, ops: &mut Vec<Op>, m: &Arc<Media>| -> Result<String, String> {
            if let Some(x) = e.song().media.iter().find(|x| lemonteavideo_core::io::same_name(&x.path, &m.path)) {
                return Ok(x.id.clone());
            }
            let op = Op::AddMedia { media: (**m).clone() };
            ops.push(op.clone());
            Ok(e.apply(op)?.created.pop().unwrap_or_default())
        };
        let mut ids: HashMap<&str, String> = HashMap::new();
        for m in &self.media {
            ids.insert(&m.id, bring(&mut e, &mut ops, m)?);
        }
        // ARA2 のプラグインの編集: 素材の番号を読み替えて、調べた結果も（まだなければ）足す
        let rename = |s: &str| -> String {
            let old = ara_media(s);
            ids.get(old).map_or(s.to_string(), |new| format!("{new}{}", &s[old.len()..]))
        };
        let data: Vec<Arc<AraData>> = self.ara.iter().map(|d| Arc::new(AraData { source: rename(&d.source), ..(**d).clone() })).filter(|d| !song.ara.iter().any(|o| (&o.archive, &o.source) == (&d.archive, &d.source))).collect();
        if !data.is_empty() {
            let op = Op::SetAra { clips: vec![], data };
            ops.push(op.clone());
            e.apply(op)?;
        }
        let mut rows: Vec<(usize, Vec<Clip>)> = Vec::new();
        for (row, c) in &self.clips {
            let mut c = Clip { at: at + c.at - first, ..c.clone() };
            if let Body::Audio(a) = &mut c.body {
                for m in std::iter::once(&mut a.media).chain(a.takes.iter_mut().map(|t| &mut t.media)) {
                    if let Some(id) = ids.get(m.as_str()) {
                        *m = id.clone();
                    }
                }
                for x in std::iter::once(&mut a.ara).chain(a.takes.iter_mut().map(|t| &mut t.ara)).flatten() {
                    let to = rename(&x.source);
                    if x.source != to {
                        Arc::make_mut(x).source = to;
                    }
                }
            }
            match rows.iter_mut().find(|r| r.0 == *row) {
                Some(r) => r.1.push(c),
                None => rows.push((*row, vec![c])),
            }
        }
        rows.sort_by_key(|r| r.0);
        // 上の段から順に、種類の合うトラックへ
        let mut next = base;
        let mut taken: Option<(usize, usize)> = None;
        for (row, clips) in rows {
            let kind = if clips.iter().any(|c| matches!(c.body, Body::Audio(_))) { TrackKind::Audio } else { TrackKind::Notes };
            let from = taken.map_or(base + row, |(r, i)| (i + row - r).max(next));
            match (from..song.tracks.len()).find(|i| song.tracks[*i].kind == kind) {
                Some(i) => {
                    ops.push(Op::AddClips { track: song.tracks[i].id.clone(), clips });
                    (next, taken) = (i + 1, Some((row, i)));
                }
                None => {
                    let mut t = self.tracks.get(&row).cloned().unwrap_or_default();
                    // スライサーは、スライスの素材の番号も読み替える
                    if let Some(p) = t.slicer().cloned() {
                        let mut p = p.as_ref().clone();
                        for m in self.sliced.iter().filter(|m| p.slices.iter().any(|s| s.media == m.id)) {
                            ids.insert(&m.id, bring(&mut e, &mut ops, m)?);
                        }
                        p.slices.iter_mut().for_each(|s| s.media = ids.get(s.media.as_str()).cloned().unwrap_or_default());
                        p.slices.retain(|s| !s.media.is_empty());
                        t.source = p.into_source();
                    }
                    let name = lemonteavideo_song::place::fresh(e.song(), if t.name.is_empty() { crate::doc::kind_name(kind) } else { &t.name });
                    let op = Op::AddTrack { track: Track { name, kind, clips: clips.into_iter().map(Arc::new).collect(), ..t }, index: None };
                    ops.push(op.clone());
                    e.apply(op)?;
                    (next, taken) = (song.tracks.len(), Some((row, song.tracks.len())));
                }
            }
        }
        Ok(ops)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lemonteavideo_song::{AudioClip, Meter};

    /// 別の曲に貼ると、同じ番号の違う素材を鳴らさずに、もとのファイルを足す。トラックがなければ作る
    #[test]
    fn clips_can_be_pasted_into_another_song() {
        let media = |p: &str| Op::AddMedia { media: Media { path: p.into(), secs: 9.0, channels: 1, ..Default::default() } };
        let mut a = Editor::new(Song::default());
        a.apply_all(vec![media("c:/a.wav"), Op::AddTrack { track: Track { name: "歌".into(), kind: TrackKind::Audio, ..Default::default() }, index: None }]).unwrap();
        let id = a.song().media[0].id.clone();
        let mut clip = Clip::audio(TICKS * 4, AudioClip::new(&id, 0.0, 4.0));
        // プラグインでの編集と、調べた結果も、番号を読み替えて付いてくる
        if let Body::Audio(a) = &mut clip.body {
            a.ara = Some(Arc::new(lemonteavideo_song::model::AraEdit { archive: "x".into(), source: format!("{id}:1"), name: "c5".into(), ..Default::default() }));
        }
        let known = Arc::new(AraData { archive: "x".into(), source: format!("{id}:1"), name: format!("{id}:1"), ..Default::default() });
        let board = Board { clips: vec![(0, clip), (1, Clip::notes(TICKS * 8, TICKS, vec![Note::new(0, 100, 60, 90)]))], media: a.song().media.clone(), ara: vec![known], tracks: [(0, Track { name: "歌".into(), kind: TrackKind::Audio, ..Default::default() })].into(), ..Default::default() };
        // 番号は同じで、中身の違う素材のある曲
        let mut b = Editor::new(Song::default());
        b.apply_all(vec![media("c:/b.wav"), Op::AddTrack { track: Track { name: "歌".into(), kind: TrackKind::Audio, ..Default::default() }, index: None }]).unwrap();
        assert_eq!(b.song().media[0].id, id);
        let ops = board.ops(b.song(), 0, TICKS).unwrap();
        b.apply_all(ops).unwrap();
        let s = b.song();
        let c = &s.tracks[0].clips[0];
        assert_eq!((s.media.len(), s.media(&c.as_audio().unwrap().media).unwrap().path.as_str(), c.at), (2, "c:/a.wav", TICKS));
        let want = format!("{}:1", c.as_audio().unwrap().media);
        assert_eq!((c.as_audio().unwrap().ara.as_ref().unwrap().source.clone(), s.ara.len(), s.ara[0].source.clone(), s.ara[0].name.clone()), (want.clone(), 1, want, format!("{id}:1")));
        assert_eq!((s.tracks.len(), s.tracks[1].kind, s.tracks[1].clips[0].at), (2, TrackKind::Notes, TICKS * 5));
        // 空の曲にも。もう 1 度貼っても、素材は増えない
        let mut c = Editor::new(Song::default());
        for _ in 0..2 {
            let ops = board.ops(c.song(), 0, 0).unwrap();
            c.apply_all(ops).unwrap();
        }
        assert_eq!((c.song().media.len(), c.song().tracks.len(), c.song().tracks[0].clips.len(), c.song().ara.len()), (1, 2, 2, 1));
    }

    /// スライサーの音符を別の曲に貼って、トラックもできるときは、スライスの素材も付いてくる。トラックがあれば、音符だけ
    #[test]
    fn a_slicer_brings_its_files_to_another_song() {
        let media = |p: &str| Op::AddMedia { media: Media { path: p.into(), secs: 9.0, channels: 1, ..Default::default() } };
        let mut a = Editor::new(Song::default());
        a.apply_all(vec![media("c:/a.mp4"), media("c:/other.wav")]).unwrap();
        let p = lemonteavideo_song::slicer::Slicer::spread(&a.song().media[0].id, &[(0.0, 1.0), (2.0, 1.0)], 36);
        let track = Track { name: "a".into(), source: p.into_source(), clips: vec![Arc::new(Clip::notes(0, TICKS, vec![Note::new(0, 100, 36, 90)]))], ..Default::default() };
        let made = a.apply(Op::AddTrack { track, index: None }).unwrap().created;
        let mut cx = Cx::new(Doc::new(a.song().as_ref().clone(), None), Player::new(a.song(), None, 0.5, crate::player::Ahead::Normal, true));
        cx.doc.clips = [made[1].clone()].into();
        cx.copy_clips();
        assert_eq!((cx.board.media.len(), cx.board.sliced.len()), (0, 1));
        // 番号は同じで、中身の違う素材のある曲
        let mut b = Editor::new(Song::default());
        b.apply(media("c:/b.wav")).unwrap();
        b.apply_all(cx.board.ops(b.song(), 0, 0).unwrap()).unwrap();
        let s = b.song().clone();
        let of = |t: &Track| t.slicer().unwrap().slices.iter().map(|x| s.media(&x.media).unwrap().path.clone()).collect::<Vec<_>>();
        assert_eq!((s.media.len(), of(&s.tracks[0]), s.tracks[0].clips.len()), (2, vec!["c:/a.mp4".to_string(); 2], 1));
        b.apply_all(cx.board.ops(b.song(), 0, TICKS * 4).unwrap()).unwrap();
        assert_eq!((b.song().media.len(), b.song().tracks.len(), b.song().tracks[0].clips.len()), (2, 1, 2));
    }

    #[test]
    fn grid_and_snap_follow_the_meter() {
        let mut s = Song::default();
        s.meter = vec![Meter { bar: 0, num: 3, den: 4 }, Meter { bar: 2, num: 7, den: 8 }];
        let map = s.map();
        let span = Span { left: 0.0, px: 40.0 };
        let g = grid(&map, &span, 400.0);
        let bars: Vec<Tick> = g.iter().filter(|x| x.1 == 0).map(|x| x.0).collect();
        assert_eq!(bars[..4], [0, TICKS * 3, TICKS * 6, TICKS * 6 + TICKS / 2 * 7]);
        // 7/8 の小節の終わりは、次の小節の頭に合う
        assert_eq!(snap(&map, (TICKS * 9) as f64 + 1700.0, TICKS), TICKS * 6 + TICKS / 2 * 7);
        assert_eq!(snap(&map, (TICKS * 4) as f64 - 100.0, TICKS), TICKS * 4);
        assert_eq!(snap_down(&map, (TICKS * 4) as f64 - 100.0, TICKS), TICKS * 3);
        // 縮めると、小節の線を間引く
        let far = grid(&map, &Span { left: 0.0, px: 1.0 }, 400.0);
        assert!(far.iter().all(|x| x.1 == 0) && far.len() < 60);
        let mut z = span;
        z.zoom(100.0, 2.0);
        assert!((z.t(100.0) - span.t(100.0)).abs() < 1e-6);
    }
}
