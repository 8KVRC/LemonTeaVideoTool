//! タイムラインの評価: 時刻 t に「どのトラックに何を、どの重みで表示するか」「どの音声をどのゲインで鳴らすか」。
//! 書き出しとプレビュー（GUI）で共通に使う純粋な計算（I/O なし）。
//!
//! トランジションの考え方（一般的な動画編集ソフトと同じ）:
//! - クリップの頭の `transition_in` は、直前のクリップと隣接していれば切れ目を中心に長さ d の区間で切り替える
//!   （前のクリップは d/2 だけ素材を延長し、後ろのクリップは d/2 だけ早く始まる）。
//! - 隣接するクリップがなければ、頭はフェードイン（`transition_in`）、末尾はフェードアウト（`transition_out`）。
//!   映像は端の 1 フレームで消えきる（頭の最初のフレームと末尾の最後のフレームの重みは 0。前後対称）。
//! - 1 つのトラック内では各レイヤーの「重み」を足し合わせる（重みの合計は 1 以下）。
//!   クロスディゾルブは 前 (1-p) + 後 p、黒を経由する場合は不足分を黒で埋める。

use anyhow::{Result, anyhow};
use lemonteavideo_core::{
    Clip, ClipSource, MatteMode, MulticamAudioMode, Project, Rational, Sequence, TextStyle, Track, TrackKind, Transform, Transition,
    TransitionKind,
};

/// `t` にクリップがなく、`t` から 1 フレームの間に始まるクリップがあれば、その始まり。音声で同期したアングルはフレームの区切りに
/// そろっていない（1/48000 秒だけ後ろに置かれることもある）ので、フレームの頭だけで探すと、最初の 1 フレームが黒くなる
fn starts_within(track: &Track, t: Rational, fps: Rational) -> Option<Rational> {
    if fps <= Rational::ZERO || track.clip_index_at(t).is_some() {
        return None;
    }
    let end = t + Rational::from_frames(1, fps);
    track.clips.iter().map(|c| c.start).find(|s| *s > t && *s < end)
}

pub struct TimelineView<'a> {
    project: &'a Project,
    seq: &'a Sequence,
    /// いちばん外側 (合成する) タイムラインの設定。グループの中のクリップの色補正も、色の決まり (タイムラインの色・作業の色空間・
    /// 出力の変換・HDR のピーク) とグループのグレードはこちらで決める (合成はいつも外側のタイムラインの色で行うため)
    outer: &'a lemonteavideo_core::SequenceSettings,
    /// ネストの深さ（循環参照の保険）
    depth: u32,
    /// ラウドネスを揃えるクリップのゲイン（dB、クリップの ID ごと。`crate::loudness::gains`）
    loud: Option<&'a std::collections::HashMap<String, f64>>,
    /// 映す 1 フレームの長さ（このタイムラインの中の時間）。いちばん外側のフレームレートで決まり、フレームレートを下げた書き出しでは
    /// その間隔（`with_frame_rate`）、グループの中では外の 1 フレームの間に進む時間。端のフェードを 1 フレームで消しきるのに使う
    frame: Rational,
}

/// 1 フレームの長さ（フレームレートがおかしければ 0）
fn frame_len(fps: Rational) -> Rational {
    if fps > Rational::ZERO { Rational::from_frames(1, fps) } else { Rational::ZERO }
}

/// ネストの深さの上限
const MAX_DEPTH: u32 = 8;

/// レイヤーの中身
#[derive(Debug, Clone, PartialEq)]
pub enum LayerContent {
    /// 素材の映像。`time` は素材内の時刻（秒）。`native` は素材の解像度どおりの大きさ（拡大 100%）が
    /// 画面に収めた大きさの何倍か（`lemonteavideo_core::native_ratio`）。合成はこの倍率までは細かく読む
    Media { media_id: String, time: f64, still: bool, native: f64 },
    Text { text: String, style: TextStyle },
    /// アニメーション（`crate::vector`）の、この時刻の絵。`media` は使う画像の素材の元の大きさ
    Animation { scene: std::sync::Arc<lemonteavideo_core::animation::Scene>, media: Vec<(String, (u32, u32))> },
    /// 単色（黒を経由するトランジション用）。RGBA
    Solid([u8; 4]),
    /// ネストしたシーケンスの内容（合成してから 1 枚の画像として重ねる）。width / height はネストしたシーケンスの解像度
    Nested { frames: Vec<TrackFrame>, width: u32, height: u32 },
    /// 飾りのあるトランジション（流れ星・ハートなど）の、映像の上に重ねる光と粒。`p` は進み具合（0→1）、`view` は場面を動かす所（`Over::view`）。
    /// 画面いっぱいに over で重ねる（`crate::festive`）。クリップではないので、レイヤーの `clip_id` は空（マットには入れない）
    Decor { kind: TransitionKind, p: f32, view: Option<crate::wide::View> },
    /// VR の映像を、普通の画面に写したもの（クリップの `vr`）。画面いっぱいに描く: クリップのタイムラインと同じ大きさの `Nested` の中に、
    /// これ 1 枚だけを置く（`TimelineView::vr_screen`）。`inner` は写す映像（素材・グループ）、`size` はその元の大きさ（分からなければ (0, 0)）。
    /// レイヤーの `plugins` は、写す前の素材に掛ける
    Vr { inner: Box<LayerContent>, view: lemonteavideo_core::vr::VrView, size: (u32, u32) },
    /// VR のタイムライン（種類 `onto`）に、絵を貼ったもの（`crate::sphere`）。画面いっぱいに描く。`map` が `Screen` なら、`inner` は平らな絵を
    /// 合成する `Nested`。`Globe` なら、`inner` は VR の映像（素材・グループ）、`size` はその元の大きさ（分からなければ (0, 0)）で、レイヤーの
    /// `plugins` は貼る前の素材に掛ける
    Sphere { inner: Box<LayerContent>, map: crate::sphere::Map, view: lemonteavideo_core::vr::VrView, onto: lemonteavideo_core::vr::Vr, size: (u32, u32) },
    /// 立体の VR のタイムラインで片目ずつ合成するときの（`crate::eyes`）、両目の絵が並んだ `inner`（素材・グループ・`Sphere`）の、`right` の目の分。
    /// 片目の大きさの画面いっぱいに描く
    Eye { inner: Box<LayerContent>, eyes: lemonteavideo_core::vr::Eyes, right: bool },
}

/// 前の映像を形にして上に重ねるトランジションの、種類と進み具合（0→1）
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Over {
    pub kind: TransitionKind,
    pub p: f32,
    /// 場面を動かす所。VR の映像では正面の見える範囲（`crate::eyes`）、None なら絵の全体
    pub view: Option<crate::wide::View>,
}

/// 飾りのあるトランジションの途中で、映像を窓（ハートの形など）で切り分ける（`crate::festive`）。前の映像は窓の外、次の映像は窓の中だけにして、
/// 足し合わせる（割合の合計が 1 なので、透明な所のあるクリップでも正しく入れ替わる）
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Reveal {
    pub kind: TransitionKind,
    /// 進み具合（0→1）
    pub p: f32,
    /// 次の映像か（false は前の映像）
    pub incoming: bool,
    /// 場面を動かす所（`Over::view`）
    pub view: Option<crate::wide::View>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Layer {
    pub content: LayerContent,
    pub transform: Option<Transform>,
    /// トランジション・フェードによる重み（0〜1）。不透明度とは別に掛ける
    pub weight: f32,
    pub clip_id: String,
    /// 見える範囲（出力に対する割合 x0, y0, x1, y1）。ワイプで使う
    pub region: Option<[f32; 4]>,
    /// プッシュのずらし（横。タイムラインの画素）。変形のあと、映像のエフェクトを掛けた結果をずらす（ワイプの見える範囲・ガラスの破片と同じく、
    /// エフェクトの後に掛ける。A106）。エフェクトのないレイヤーでは変形の x に足すのと同じ
    pub push: f64,
    /// 前の映像を形にして、次の映像の上に重ねるトランジションの途中（ガラスが割れる・ページめくりなど。`TransitionKind::is_over`）
    pub over: Option<Over>,
    /// 飾りのあるトランジションの切り分け（色補正・エフェクトを掛けた結果に掛ける）。ふつうは 1 つまで。短いクリップの頭と末尾の
    /// 両方に掛かる所だけ 2 つ
    pub reveal: Vec<Reveal>,
    /// 色補正（クリップの `color`。何もしない値なら None）
    pub color: Option<lemonteavideo_core::ColorCorrection>,
    /// クロマキー（クリップの `chroma_key`）。色補正より先に掛ける
    pub key: Option<lemonteavideo_core::KeyParams>,
    /// 色補正のプログラムを作るときの決まり（タイムラインの色・作業の色空間・フレームの番号。表示だけの設定は合成が足す）
    pub grade_ctx: lemonteavideo_core::grade::GradeContext,
    /// 外部プラグインの映像のエフェクト（クリップの `video_plugins` のうち有効なもの。素材の 1 フレームに順に掛ける）
    pub plugins: Vec<PluginFx>,
    /// 映像のエフェクト（クリップの `effects` の、この時刻の値。止めたものは除く）。文字のアニメーション・パスも含む
    pub fx: Vec<lemonteavideo_core::VideoEffect>,
    /// 合成モード（トラックの絵を下に重ねるとき。トラックの中で重みの一番大きいレイヤーのもの）
    pub blend: lemonteavideo_core::BlendMode,
    /// クリップの中の時刻（秒。エフェクトの動き）
    pub local: f64,
    /// 自作の文字の出し方・消し方の途中（文字のレイヤーだけ）
    pub own: Option<std::sync::Arc<crate::textown::Own>>,
}

/// クリップに付いた外部プラグインのエフェクト（映像・音声）。`key` は実体を使い回すための鍵（クリップ ID と番号）、
/// `local` は値（キーフレーム）を読む時刻（クリップの素材の中の時刻。トラックのエフェクトはタイムラインの時刻）
#[derive(Debug, Clone, PartialEq)]
pub struct PluginFx {
    pub key: String,
    pub effect: lemonteavideo_core::PluginEffect,
    pub local: f64,
    /// タイムラインのフレームレートと解像度（映像のエフェクトに渡す）
    pub fps: f64,
    pub seq: (u32, u32),
}

/// クリップの有効なエフェクト
pub(crate) fn plugin_fx(c: &Clip, list: &[lemonteavideo_core::PluginEffect], local: f64, tag: &str) -> Vec<PluginFx> {
    list.iter().enumerate().filter(|(_, e)| e.enabled).map(|(i, e)| PluginFx { key: format!("{}#{tag}{i}", c.id), effect: e.clone(), local, fps: 0.0, seq: (0, 0) }).collect()
}

#[derive(Clone, Copy)]
enum ContentKind {
    Media,
    Other,
}

/// 1 つのビデオトラックの、ある時刻の内容
#[derive(Debug, Clone, PartialEq)]
pub struct TrackFrame {
    pub track_id: String,
    /// 足し合わせるレイヤー（トランジション中は 2〜3 個）
    pub layers: Vec<Layer>,
    /// トラックマット（マットに使うトラックの内容と方式）
    pub matte: Option<(Vec<Layer>, MatteMode)>,
}

/// フレームの合成に使う素材の ID (ネスト・トラックマットの中も含む。重複は除く)
pub fn frame_media_ids(frames: &[TrackFrame]) -> Vec<String> {
    fn one(c: &LayerContent, out: &mut Vec<String>) {
        match c {
            LayerContent::Media { media_id, .. } => {
                if !out.contains(media_id) {
                    out.push(media_id.clone());
                }
            }
            LayerContent::Nested { frames, .. } => walk_frames(frames, out),
            LayerContent::Vr { inner, .. } | LayerContent::Sphere { inner, .. } | LayerContent::Eye { inner, .. } => one(inner, out),
            _ => {}
        }
    }
    fn walk(layers: &[Layer], out: &mut Vec<String>) {
        for l in layers {
            one(&l.content, out);
        }
    }
    fn walk_frames(frames: &[TrackFrame], out: &mut Vec<String>) {
        for f in frames {
            walk(&f.layers, out);
            if let Some((m, _)) = &f.matte {
                walk(m, out);
            }
        }
    }
    let mut out = Vec::new();
    walk_frames(frames, &mut out);
    out
}

/// 鳴らす音のパン（`AudioContributor::pan`）: この時刻の位置と、動くならそのキーフレーム
#[derive(Debug, Clone, PartialEq)]
pub struct PanAt {
    /// この時刻（`AudioContributor::media_time`）の位置
    pub pan: lemonteavideo_core::Pan,
    /// 値が変わり続けるときの左右・前後のキーフレーム（`Clip::pan_ramps`。時刻は素材の中の時刻 = `media_time` と同じ基準）。
    /// ミキサーがサンプルごとの位置を出すのに使う（`at`）
    pub keys: Option<std::sync::Arc<[Vec<lemonteavideo_core::Keyframe>; 2]>>,
}

impl PanAt {
    fn of(c: &Clip, local: f64) -> Option<PanAt> {
        use lemonteavideo_core::keyframe::Param;
        let pan = c.pan_at(local)?;
        let keys = c.pan_ramps().then(|| std::sync::Arc::new(Param::PAN.map(|p| c.keyframes.get(&p).cloned().unwrap_or_default())));
        Some(PanAt { pan, keys })
    }

    /// 素材の中の時刻 `t`（秒）の位置
    pub fn at(&self, t: f64) -> lemonteavideo_core::Pan {
        use lemonteavideo_core::keyframe::{Param, eval_param};
        let mut pan = self.pan;
        if let Some(k) = &self.keys {
            if let Some(v) = eval_param(Param::PanX, &k[0], t) {
                pan.x = Param::PanX.limit(v);
            }
            if let Some(v) = eval_param(Param::PanY, &k[1], t) {
                pan.y = Param::PanY.limit(v);
            }
        }
        pan
    }

    /// 動くか（キーフレームの値が変わり続ける）
    pub fn moves(&self) -> bool {
        self.keys.is_some()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AudioContributor {
    pub media_id: String,
    pub stream_index: Option<u32>,
    /// メディア内の時刻（秒）
    pub media_time: f64,
    /// 線形ゲイン（ミキサーが内部処理の型にして掛ける。64-bit float のために f64 で持つ）
    pub gain: f64,
    /// トランジション・フェード中・音量のキーフレームの間（ゲインが連続的に変わる。動くパンは数えない = `PanAt::moves`）
    pub ramping: bool,
    /// チャンネルを番号どおりに割り当てる（クリップか、それを含むグループ・マルチカメラのクリップの `ChannelMap::Direct`）
    pub direct: bool,
    /// 速度（クリップと、それを含むグループのクリップの速度の積。1 = 等倍）。タイムラインの 1 秒で素材が `speed` 秒進む
    pub speed: f64,
    /// 速度を変えたときに音程も変える（false = 音程を保つ）。速度を変えたいちばん外側のクリップの設定
    pub change_pitch: bool,
    /// パン（`Clip::pan`）。あれば素材を 1 本にまとめて読み、ミキサーのチャンネルの並びに振り分ける（`direct` は使わない）
    pub pan: Option<PanAt>,
    /// 外部プラグインの音声のエフェクト（この素材のクリップのもの。クリップの音量・フェードの前に掛ける）。
    /// 値の時刻 (`PluginFx::local`) はタイムラインの 1 秒で `speed` 秒進む
    pub fx: Vec<PluginFx>,
    /// いちばん外側のトラック
    pub track_id: String,
    /// この音を足し合わせる所（`AudioBus::key`）。None ならミックスへ直接。
    /// `gain` はそこまでのゲイン（バスのあとのゲインはバスが持つ）
    pub bus: Option<String>,
}

impl AudioContributor {
    /// 速度を変えているか
    pub fn speed_changed(&self) -> bool {
        self.speed != 1.0
    }
}

/// 足し合わせてからエフェクトを掛ける所: エフェクトの付いたグループ・マルチカメラのクリップと、エフェクトの付いたトラック
/// （グループの中のトラックも）。中の音を足し合わせ、エフェクトを 1 回掛けて、`gain` を掛けて外へ出す
#[derive(Debug, Clone, PartialEq)]
pub struct AudioBus {
    /// 実体の鍵（グループのクリップは クリップ ID、トラックは `track:<トラック ID>`。外側のグループのクリップ ID を前に付けて区別する）
    pub key: String,
    /// 外側のバス（None ならミックスへ直接）
    pub parent: Option<String>,
    /// エフェクト（値の時刻はタイムラインの 1 秒で `speed` 秒進む）
    pub fx: Vec<PluginFx>,
    pub speed: f64,
    /// エフェクトのあとに掛けるゲイン（外側のバスの入力まで、またはミックスまで）
    pub gain: f64,
    /// `gain` が変わり続ける（フェード・トランジション中）
    pub ramping: bool,
}

/// ある時刻に鳴る音と、それを足し合わせる所
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AudioFrame {
    pub sources: Vec<AudioContributor>,
    pub buses: Vec<AudioBus>,
}

impl AudioFrame {
    pub fn bus(&self, key: &str) -> Option<&AudioBus> {
        self.buses.iter().find(|b| b.key == key)
    }

    /// バスのない形に: 各音のゲインに、通るバスのゲインを掛ける（バスのエフェクトは捨てる。素材のクリップのエフェクトは残す）
    pub fn flatten(self) -> Vec<AudioContributor> {
        let AudioFrame { mut sources, buses } = self;
        for a in &mut sources {
            let mut b = a.bus.take();
            let mut guard = 0;
            while let Some(k) = b {
                let Some(bus) = buses.iter().find(|x| x.key == k) else { break };
                a.gain *= bus.gain;
                a.ramping |= bus.ramping;
                b = bus.parent.clone();
                guard += 1;
                if guard > 64 {
                    break;
                }
            }
        }
        sources
    }

    /// 音と所の、`s0`・`b0` から後ろ（1 つのクリップ・トラックの中身）を 1 段まとめる。
    /// `bus` があればそこへ足し合わせ（中でいちばん外側の音と所の行き先をそこに）、なければ `gain` をそれらに掛ける
    fn close_level(&mut self, s0: usize, b0: usize, bus: Option<AudioBus>, gain: f64, ramping: bool) {
        match bus {
            Some(bus) => {
                for a in &mut self.sources[s0..] {
                    if a.bus.is_none() {
                        a.bus = Some(bus.key.clone());
                    }
                }
                for b in &mut self.buses[b0..] {
                    if b.parent.is_none() {
                        b.parent = Some(bus.key.clone());
                    }
                }
                self.buses.push(bus);
            }
            None => {
                for a in &mut self.sources[s0..] {
                    if a.bus.is_none() {
                        a.gain *= gain;
                        a.ramping |= ramping;
                    }
                }
                for b in &mut self.buses[b0..] {
                    if b.parent.is_none() {
                        b.gain *= gain;
                        b.ramping |= ramping;
                    }
                }
            }
        }
    }
}

/// クリップの音の中身の 1 区間（`TimelineView::clip_audio_spans`）
#[derive(Debug, Clone, PartialEq)]
pub struct AudioSpan {
    /// クリップの頭からの時刻（秒）
    pub start: f64,
    pub len: f64,
    /// 鳴る音（バスのゲインまで掛けたもの。`AudioFrame::flatten`）
    pub sources: Vec<AudioContributor>,
    /// グループの中のバス（エフェクトの付いたグループ・トラック）
    pub buses: Vec<AudioBus>,
}

impl AudioSpan {
    /// プラグインのエフェクトを通る音か
    pub fn has_fx(&self) -> bool {
        !self.buses.is_empty() || self.sources.iter().any(|s| !s.fx.is_empty())
    }
}

fn db(g: f64) -> f64 {
    10f64.powf(g / 20.0)
}

fn rt(t: f64) -> Rational {
    Rational::from_seconds_f64(t, 1_000_000)
}

/// 映像の時刻 (秒の f64) を有理数に: タイムラインのフレームの格子から 1 µs 以内なら格子そのもの、そうでなければ µs に丸める。
/// k/fps を µs に丸めると切り捨て側になるフレームがあり、そのままクリップの頭 (有理数) と比べると前のクリップが出る
fn video_rt(t: f64, fps: Rational) -> Rational {
    Rational::from_seconds_on_grid(t, fps)
}

/// クリップ i が時刻 t に出す重み（0 なら出ない）と、ランプ中かどうか。
/// `video` があれば（1 フレームの長さ）transition_in/out、None なら audio_transition_in/out を使う。`whole` の種類のトランジションでは、
/// 重みを付けない（どちらの映像も、そのまま渡すもの）
fn clip_weight(track: &Track, i: usize, t: Rational, video: Option<Rational>, whole: &dyn Fn(TransitionKind) -> bool) -> (f32, bool) {
    let c = &track.clips[i];
    let (video, frame) = (video.is_some(), video.unwrap_or(Rational::ZERO));
    let tin = |c: &Clip| if video { c.transition_in } else { c.audio_transition_in };
    let tout = |c: &Clip| if video { c.transition_out } else { c.audio_transition_out };
    let prev_adj = i > 0 && track.clips[i - 1].end() == c.start;
    let next_adj = i + 1 < track.clips.len() && track.clips[i + 1].start == c.end();
    let half = |tr: &Transition| tr.duration / Rational::integer(2);

    // 有効区間
    let mut from = c.start;
    let mut to = c.end();
    let head = tin(c);
    if let (true, Some(tr)) = (prev_adj, head) {
        from = c.start - half(&tr);
    }
    let next_head = if next_adj { tin(&track.clips[i + 1]) } else { None };
    if let Some(tr) = next_head {
        to = c.end() + half(&tr);
    }
    if t < from || t >= to {
        return (0.0, false);
    }
    let tf = t.as_f64();
    let mut w = 1.0f32;
    let mut ramp = false;
    // 頭
    if let Some(tr) = head {
        let (a, d) = if prev_adj { ((c.start - half(&tr)).as_f64(), tr.duration.as_f64()) } else { (c.start.as_f64(), tr.duration.as_f64()) };
        let p = ((tf - a) / d) as f32;
        if (0.0..1.0).contains(&p) {
            ramp = true;
            // 接するクリップのない端の最初の 1 フレームは出さない（クリップの頭がフレームの区切りにそろっていなくても）
            let p = if video && !prev_adj && t < c.start + frame { 0.0 } else { p };
            if !whole(tr.kind) {
                w *= curve_in(tr.kind, p, prev_adj);
            }
        }
    }
    // 末尾（次のクリップのトランジション、なければ自分のフェードアウト）
    let tail = match next_head {
        Some(tr) => Some((tr, (c.end() - half(&tr)).as_f64(), true)),
        // 直後に隣接するクリップがあるとき（トランジションなし）はフェードアウトしない
        None if !next_adj => tout(c).map(|tr| (tr, (c.end() - tr.duration).as_f64(), false)),
        None => None,
    };
    if let Some((tr, a, cross)) = tail {
        let p = ((tf - a) / tr.duration.as_f64()) as f32;
        if (0.0..1.0).contains(&p) {
            ramp = true;
            // 接するクリップのない端の最後の 1 フレームで消えきる: 進み具合を 1 フレーム進める（フェードインと前後対称になる）。
            // そのままだと最後のフレームに 1/フレーム数 だけ残る
            let p = match video && !cross {
                true if t + frame >= c.end() => 1.0,
                true => (p + (frame.as_f64() / tr.duration.as_f64()) as f32).min(1.0),
                false => p,
            };
            if !whole(tr.kind) {
                w *= curve_out(tr.kind, p, cross);
            }
        }
    }
    (w, ramp)
}

/// 時刻 `t` のクリップが、接するクリップのない端で黒 / 白を経由するフェードの中なら、その色とクリップの合成モード
fn edge_dip(track: &Track, t: Rational) -> Option<([u8; 4], lemonteavideo_core::effects::BlendMode)> {
    let i = track.clip_index_at(t)?;
    let c = &track.clips[i];
    if c.disabled {
        return None;
    }
    let head = c.transition_in.filter(|x| (i == 0 || track.clips[i - 1].end() != c.start) && t < c.start + x.duration);
    let tail = c.transition_out.filter(|x| track.clips.get(i + 1).is_none_or(|n| n.start != c.end()) && t >= c.end() - x.duration);
    head.and_then(|x| x.kind.dip_color()).or_else(|| tail.and_then(|x| x.kind.dip_color())).map(|col| (col, c.blend))
}

/// マルチカメラのアングル `angle` の、時刻 `t` にいちばん近いクリップの端（頭か、最後のフレーム）の時刻
fn angle_edge_time(mc: &Sequence, angle: &str, t: Rational) -> Option<Rational> {
    let tr = mc.track(angle)?;
    let frame = Rational::from_frames(1, mc.settings.frame_rate);
    let dist = |c: &Clip| if t < c.start { c.start - t } else { t - c.end() };
    let c = tr.clips.iter().min_by(|a, b| dist(a).cmp(&dist(b)))?;
    Some(if t < c.start { c.start } else { (c.end() - frame).max(c.start) })
}

/// マルチカメラのアングルの、ある時刻の映像（`TimelineView::angle_content`）
enum AngleContent {
    /// 補正のない素材 1 枚で、マルチカメラの画面からはみ出さないもの（素材の鍵 `video_key` と素材の中の時刻）。
    /// 中を合成したものと同じ絵になるので、外のクリップの素材としてそのまま映す（合成が 1 段で済む）
    Plain { key: String, time: f64 },
    /// それ以外: グループと同じく、アングルのトラックをマルチカメラの解像度の画面に合成してから重ねる。
    /// `single` は、中が素材 1 枚で置き方がそのまま (はみ出さない・変形・合成モード・トランジション・手ブレ補正・エフェクトなし) で、
    /// 色補正・クロマキー・プラグインだけが付いているときの素材の鍵と時刻 (条件が合えば 1 枚に畳める。`TimelineView::clip_layer`)
    Corrected { frames: Vec<TrackFrame>, single: Option<(String, f64)> },
}

/// 何もしない変形（拡大 1 = 素材の解像度どおりで、変形なしと同じ）
fn identity_transform(t: &Transform) -> bool {
    t.x == 0.0 && t.y == 0.0 && t.scale == 1.0 && t.rotation_deg == 0.0 && t.opacity == 1.0 && !t.has_aspect()
}

/// 入ってくる側の重み（p: 0→1）
fn curve_in(kind: TransitionKind, p: f32, cross: bool) -> f32 {
    match kind {
        _ if kind.is_geometric() || kind.is_decor() => 1.0,
        // 次の映像は破片の後ろにそのまま出ている
        _ if kind.is_over() => 1.0,
        TransitionKind::CrossDissolve | TransitionKind::ConstantGain => p,
        TransitionKind::DipToBlack | TransitionKind::DipToWhite => {
            if cross {
                ((p - 0.5) * 2.0).max(0.0)
            } else {
                p
            }
        }
        TransitionKind::ConstantPower => (p * std::f32::consts::FRAC_PI_2).sin(),
        _ => p,
    }
}

/// ワイプ・プッシュ中なら (種類, 進み具合 0→1, 入ってくる側か)
fn clip_geometry(track: &Track, i: usize, t: Rational) -> Option<(TransitionKind, f32, bool)> {
    clip_phase(track, i, t, TransitionKind::is_geometric)
}

/// `pick` に当てはまる映像のトランジションの途中なら (種類, 進み具合 0→1, 入ってくる側か)
fn clip_phase(track: &Track, i: usize, t: Rational, pick: fn(TransitionKind) -> bool) -> Option<(TransitionKind, f32, bool)> {
    let c = &track.clips[i];
    let prev_adj = i > 0 && track.clips[i - 1].end() == c.start;
    let next_adj = i + 1 < track.clips.len() && track.clips[i + 1].start == c.end();
    let half = |tr: &Transition| tr.duration / Rational::integer(2);
    let tf = t.as_f64();
    if let Some(tr) = c.transition_in.filter(|x| pick(x.kind)) {
        let a = if prev_adj { (c.start - half(&tr)).as_f64() } else { c.start.as_f64() };
        let p = ((tf - a) / tr.duration.as_f64()) as f32;
        if (0.0..1.0).contains(&p) {
            return Some((tr.kind, p, true));
        }
    }
    let tail = if next_adj { track.clips[i + 1].transition_in.map(|tr| (tr, (c.end() - half(&tr)).as_f64())) } else { c.transition_out.map(|tr| (tr, (c.end() - tr.duration).as_f64())) };
    if let Some((tr, a)) = tail.filter(|x| pick(x.0.kind)) {
        let p = ((tf - a) / tr.duration.as_f64()) as f32;
        if (0.0..1.0).contains(&p) {
            return Some((tr.kind, p, false));
        }
    }
    None
}

/// 飾りのあるトランジションの途中なら、その切り分け（`Layer::reveal`）
fn clip_reveals(track: &Track, i: usize, t: Rational, frame: Rational) -> Vec<Reveal> {
    clip_parts(track, i, t, frame, TransitionKind::is_decor).into_iter().map(|(kind, p, incoming)| Reveal { kind, p, incoming, view: None }).collect()
}

/// `pick` に当てはまる映像のトランジションの途中なら (種類, 進み具合 0→1, 入ってくる側か)。短いクリップでは、頭と末尾の 2 つになることがある。
/// 接するクリップのない端の最後の 1 フレーム（長さ `frame`）では、進み具合を 1 にして消しきる（`clip_weight` と同じ）
fn clip_parts(track: &Track, i: usize, t: Rational, frame: Rational, pick: fn(TransitionKind) -> bool) -> Vec<(TransitionKind, f32, bool)> {
    let c = &track.clips[i];
    let prev_adj = i > 0 && track.clips[i - 1].end() == c.start;
    let next = track.clips.get(i + 1).filter(|n| n.start == c.end());
    let half = |tr: &Transition| tr.duration / Rational::integer(2);
    let tf = t.as_f64();
    let mut out = Vec::new();
    let mut push = |tr: Transition, a: f64, incoming: bool, edge: bool| {
        let d = tr.duration.as_f64();
        let mut p = ((tf - a) / d) as f32;
        if !pick(tr.kind) || !(0.0..1.0).contains(&p) {
            return;
        }
        if edge && !incoming {
            p = if t + frame >= c.end() { 1.0 } else { (p + (frame.as_f64() / d) as f32).min(1.0) };
        } else if edge && t < c.start + frame {
            p = 0.0;
        }
        out.push((tr.kind, p, incoming));
    };
    if let Some(tr) = c.transition_in {
        push(tr, if prev_adj { (c.start - half(&tr)).as_f64() } else { c.start.as_f64() }, true, !prev_adj);
    }
    match next {
        Some(n) => {
            if let Some(tr) = n.transition_in {
                push(tr, (c.end() - half(&tr)).as_f64(), false, false);
            }
        }
        None => {
            if let Some(tr) = c.transition_out {
                push(tr, (c.end() - tr.duration).as_f64(), false, true);
            }
        }
    }
    out
}

/// ワイプの見える範囲（入ってくる側は p の分、出ていく側は残り）
fn wipe_region(kind: TransitionKind, p: f32, incoming: bool) -> Option<[f32; 4]> {
    // 入ってくる側が見える範囲
    let r = match kind {
        TransitionKind::WipeRight => [0.0, 0.0, p, 1.0],
        TransitionKind::WipeLeft => [1.0 - p, 0.0, 1.0, 1.0],
        TransitionKind::WipeDown => [0.0, 0.0, 1.0, p],
        TransitionKind::WipeUp => [0.0, 1.0 - p, 1.0, 1.0],
        _ => return None,
    };
    if incoming {
        return Some(r);
    }
    // 出ていく側: 残りの部分
    Some(match kind {
        TransitionKind::WipeRight => [p, 0.0, 1.0, 1.0],
        TransitionKind::WipeLeft => [0.0, 0.0, 1.0 - p, 1.0],
        TransitionKind::WipeDown => [0.0, p, 1.0, 1.0],
        _ => [0.0, 0.0, 1.0, 1.0 - p],
    })
}

/// 出ていく側の重み（p: 0→1）
fn curve_out(kind: TransitionKind, p: f32, cross: bool) -> f32 {
    match kind {
        _ if kind.is_geometric() || kind.is_over() || kind.is_decor() => 1.0,
        TransitionKind::CrossDissolve | TransitionKind::ConstantGain => 1.0 - p,
        TransitionKind::DipToBlack | TransitionKind::DipToWhite => {
            if cross {
                (1.0 - p * 2.0).max(0.0)
            } else {
                1.0 - p
            }
        }
        TransitionKind::ConstantPower => (p * std::f32::consts::FRAC_PI_2).cos(),
        _ => 1.0 - p,
    }
}

/// 重ねる絵すべて（中を合成するもの・マットも）の色補正のフレームの番号を `n` にする
fn set_grade_frame(frames: &mut [TrackFrame], n: u64) {
    for f in frames {
        for l in f.layers.iter_mut().chain(f.matte.iter_mut().flat_map(|(m, _)| m)) {
            l.grade_ctx.frame = n;
            let mut c = &mut l.content;
            while let LayerContent::Vr { inner, .. } | LayerContent::Sphere { inner, .. } | LayerContent::Eye { inner, .. } = c {
                c = inner;
            }
            if let LayerContent::Nested { frames, .. } = c {
                set_grade_frame(frames, n);
            }
        }
    }
}

impl<'a> TimelineView<'a> {
    pub fn new(project: &'a Project, timeline_id: &str) -> Result<Self> {
        let seq = project.sequence(timeline_id).ok_or_else(|| anyhow!(tf!("タイムライン・グループ {timeline_id} がありません")))?;
        Ok(TimelineView { project, seq, outer: &seq.settings, depth: 0, loud: None, frame: frame_len(seq.settings.frame_rate) })
    }

    /// 映すフレームの間隔を `fps` のものにする（フレームレートをタイムラインより下げた書き出し）
    pub fn with_frame_rate(mut self, fps: Rational) -> Self {
        self.frame = frame_len(fps);
        self
    }

    /// ラウドネスを揃えるクリップのゲインを音声に掛ける
    pub fn with_loudness(mut self, gains: &'a std::collections::HashMap<String, f64>) -> Self {
        self.loud = Some(gains);
        self
    }

    /// ネストしたシーケンスの評価用
    fn nested(&self, timeline_id: &str) -> Option<TimelineView<'a>> {
        if self.depth >= MAX_DEPTH {
            return None;
        }
        let seq = self.project.sequence(timeline_id)?;
        Some(TimelineView { project: self.project, seq, outer: self.outer, depth: self.depth + 1, loud: self.loud, frame: self.frame })
    }

    /// 速度 `speed` のクリップの中身を映すときの `nested`
    fn nested_at(&self, timeline_id: &str, speed: Rational) -> Option<TimelineView<'a>> {
        self.nested(timeline_id).map(|v| TimelineView { frame: self.frame * speed, ..v })
    }

    pub fn sequence(&self) -> &Sequence {
        self.seq
    }

    /// 素材が静止画か、と拡大 100% が画面に収めた大きさの何倍か（`LayerContent::Media` の `native`）
    /// `stream` はクリップの映像トラック（`ClipSource::Media::stream_index`。None なら素材の映像トラック）
    /// `(sw, sh)` は画面の大きさ（VR のタイムラインに置く平らな絵では、置く枠 `vr::canvas`）
    fn media_fit(&self, media_id: &str, stream: Option<u32>, (sw, sh): (u32, u32)) -> (bool, f64) {
        // 映像の処理（インターレース解除・クロップ・画素の縦横比）のあとの大きさで
        let v = self.project.media(media_id).and_then(|m| m.stream_out(stream));
        let v = v.as_ref();
        (v.is_some_and(|v| v.still), v.map(|v| lemonteavideo_core::native_ratio(v.width, v.height, sw, sh)).unwrap_or(1.0))
    }

    /// 動画の素材の最後のフレームの時刻（秒）。静止画・フレームレートの分からない素材は None
    fn last_frame(&self, media_id: &str) -> Option<f64> {
        let info = self.project.media(media_id)?.info.as_ref()?;
        let v = info.video.as_ref().filter(|v| !v.still && v.frame_rate > Rational::ZERO)?;
        Some((info.duration - Rational::from_frames(1, v.frame_rate)).as_f64())
    }

    /// クリップの映像レイヤー（素材時刻の計算とマルチカメラの解決）
    fn clip_layer(&self, c: &Clip, t: Rational, weight: f32) -> Option<Layer> {
        let local = c.local_time(t);
        // VR のタイムラインでは、VR の映像でないものを、空間に浮かぶ画面として置く。中身は枠（`vr::canvas`）の中で評価し、`onto_sphere` で貼る
        let sphere = self.seq.settings.vr;
        let screen = self.is_screen(c);
        let view = if screen { lemonteavideo_core::vr::canvas(self.seq.settings.width, self.seq.settings.height) } else { (self.seq.settings.width, self.seq.settings.height) };
        // 中を合成するアングルなら Some((マルチカメラ, 畳める素材 1 枚 `AngleContent::Corrected::single`))
        let mut angle_nested: Option<(&Sequence, Option<(String, f64)>)> = None;
        let content = match &c.source {
            // 映像が何本もあるファイルの別の映像トラックは、その番号を付けた鍵（`video_key`）で読む
            ClipSource::Media { media_id, stream_index } => {
                let (still, native) = self.media_fit(media_id, *stream_index, view);
                // 逆再生なら素材の範囲を後ろから読む（`Clip::media_time_f64`）
                let mut time = if c.reverse { c.media_time_f64(t.as_f64(), self.seq.settings.frame_secs()) } else { local.as_f64() };
                // クリップの外（切れ目のトランジションで延ばした所）が素材の終わりを越えたら、最後のフレームで止めて出す
                // （止めないと、素材を最後まで使ったクリップの後ろのトランジションで、切れ目から先の絵がなくなって暗くなる）
                if t < c.start || t >= c.end() {
                    if let Some(last) = self.last_frame(media_id) {
                        time = time.min(last);
                    }
                }
                LayerContent::Media { media_id: lemonteavideo_core::video_key(self.project, media_id, *stream_index), time: time.max(0.0), still, native }
            }
            // マルチカメラ: 選んだアングル（映像トラック）の、その時刻の映像
            ClipSource::Sequence { timeline_id, angle_id: Some(angle), .. } => {
                let mc = self.project.sequence(timeline_id)?;
                // 映像を使わないアングル・音声だけのアングルは何も出さない
                if mc.track(angle).is_some_and(|t| t.muted || t.kind == TrackKind::Audio) {
                    return None;
                }
                // クリップがない（収録範囲外）なら何も出さない。ただしクリップの外（切れ目のトランジションで延ばした所）では、
                // 素材のクリップと同じく、いちばん近いアングルのクリップの端のフレームで止めて出す（のりしろ）
                let outside = t < c.start || t >= c.end();
                // 中のクリップの補正 (色補正・エフェクト・変形・合成モード・キーフレーム・プラグイン・手ブレ補正) と、アングルのトラックの
                // 中のトランジション・文字も効かせる: アングルのトラックだけを普通のグループと同じに評価し (マルチカメラを開いて見た絵と同じ)、
                // 外のクリップの補正はその上に重ねる。補正のない素材 1 枚なら (ふつうのマルチカメラ)、これまでどおり素材をそのまま映す
                match self.angle_content(mc, angle, local, outside, c.speed)? {
                    AngleContent::Plain { key, time } => {
                        // 映像が何本もあるファイルの別の映像トラックは、その番号を付けた鍵（`video_key`）で読む
                        let (id, stream) = lemonteavideo_core::split_video_key(&key);
                        let (still, native) = self.media_fit(id, stream, view);
                        LayerContent::Media { media_id: key, time, still, native }
                    }
                    AngleContent::Corrected { frames, single } => {
                        angle_nested = Some((mc, single));
                        LayerContent::Nested { frames, width: mc.settings.width, height: mc.settings.height }
                    }
                }
            }
            // 普通のネスト: シーケンス全体を合成したもの
            ClipSource::Sequence { timeline_id, angle_id: None, .. } => {
                let inner = self.nested_at(timeline_id, c.speed)?;
                // 中身の範囲の外（切れ目のトランジションで延ばした所）は、素材のクリップと同じく端のフレームで止める（のりしろ）
                let end = self.project.sequence_duration(inner.seq) - Rational::from_frames(1, inner.seq.settings.frame_rate);
                let local = if local.is_negative() { Rational::ZERO } else if local > end && (t < c.start || t >= c.end()) { end.max(Rational::ZERO) } else { local };
                let frames = inner.frame_at_r(local);
                if frames.is_empty() {
                    return None;
                }
                LayerContent::Nested { frames, width: inner.seq.settings.width, height: inner.seq.settings.height }
            }
            // 文字の値（大きさ・色・縁取り・影など）のキーフレームは、この時刻の値
            ClipSource::Animation { animation_id, play, snap_frames } => {
                let a = self.project.animation(animation_id)?;
                let size = |id: &str| self.project.media(id).and_then(|m| m.stream_out(None)).map(|v| (id.to_string(), (v.width, v.height)));
                LayerContent::Animation { scene: std::sync::Arc::new(a.scene(a.clip_frame_until(local, c.source_end(), *play, *snap_frames))), media: a.media_ids().into_iter().filter_map(size).collect() }
            }
            ClipSource::Text { text, style } => LayerContent::Text { text: text.clone(), style: c.text_look_at(local.as_f64()).unwrap_or_else(|| style.clone()) },
        };
        // VR の映像: 普通のタイムラインでは、このタイムラインの大きさの画面に切り出したもの（クリップの `vr`）、VR のタイムラインでは、
        // 種類・縦横比・向きを合わせて貼ったものを中身にする（下の補正はその画面に掛かる）
        let own = c.vr_at(local.as_f64()).filter(|v| v.kind.is_vr());
        // 貼り直したとき、拡大の基準に使う元の絵の倍率（切り出しを付けていないクリップの拡大は、素材の画素が基準）
        let mut globe = None;
        let content = match content {
            content @ (LayerContent::Media { .. } | LayerContent::Nested { .. }) if !screen && (own.is_some() || sphere.is_vr()) => {
                let known = self.project.content_vr(&c.source);
                let v = own.unwrap_or(lemonteavideo_core::vr::VrView::front(known));
                let v = lemonteavideo_core::vr::VrView { kind: if known.is_vr() { known } else { v.kind }, ..v };
                let native = self.shape_of(&content).map_or(1.0, |(w, h)| lemonteavideo_core::native_ratio(w, h, view.0, view.1));
                if sphere.is_vr() && self.fits_globe(&content, &v, own.is_some()) {
                    content
                } else {
                    angle_nested = None;
                    globe = Some(if own.is_some() { 1.0 } else { native });
                    self.vr_screen(c, content, v, local.as_f64())
                }
            }
            content => content,
        };
        // 拡大率: クリップの拡大は素材の解像度が基準（1 = 素材の 1 画素がタイムラインの 1 画素）。
        // 合成は「画面に収めた大きさ」が基準なので、ここで換算する
        let native = match &content {
            // 空間に置く平らな絵は、枠に収めた大きさが 100%（枠の見える大きさを `VrView::fov` で決める）
            _ if screen => 1.0,
            _ if globe.is_some() => globe.unwrap_or(1.0),
            LayerContent::Media { native, .. } => *native,
            LayerContent::Nested { width, height, .. } => lemonteavideo_core::native_ratio(*width, *height, self.seq.settings.width, self.seq.settings.height),
            LayerContent::Animation { scene, .. } => lemonteavideo_core::native_ratio(scene.width, scene.height, self.seq.settings.width, self.seq.settings.height),
            _ => 1.0,
        };
        // キーフレーム（編集拡張）のある値は、この時刻の値
        let lf = local.as_f64();
        let animated = c.transform_at(lf);
        let user = if native == 1.0 {
            animated
        } else {
            let mut tf = animated.unwrap_or(Transform { x: 0.0, y: 0.0, scale: 1.0, rotation_deg: 0.0, opacity: 1.0, aspect_x: 1.0, aspect_y: 1.0 });
            // VR の映像を貼り直すときは、拡大を変えていなければ（100% か、画面に収めた大きさなら）ぴったり重ねる
            if globe.is_none() || (tf.scale - 1.0).abs() > 1e-6 {
                tf.scale *= native;
            }
            Some(tf)
        };
        // 手ブレ補正（素材の映像のときだけ。マルチカメラはその時刻のアングルの素材に掛ける。中を合成するアングルは下で中の素材に）
        let transform = match (&c.stabilize_at(lf), &content) {
            // 別の映像トラック（鍵に番号が付いたもの）は、解析が素材の映像トラックのものなので掛けない
            (Some(st), LayerContent::Media { media_id, time, still: false, .. }) if lemonteavideo_core::split_video_key(media_id).1.is_none() => {
                crate::stabilize::apply(self.project, media_id, *time, st, user.as_ref(), view.0 as f64, view.1 as f64).or(user)
            }
            _ => user,
        };
        let content_kind = if matches!(content, LayerContent::Media { .. }) { ContentKind::Media } else { ContentKind::Other };
        let fps = self.seq.settings.frame_rate.as_f64().max(1.0);
        let mut content = content;
        let mut plugins: Vec<PluginFx> = plugin_fx(c, &c.video_plugins, lf, "v").into_iter().map(|f| PluginFx { fps, seq: (self.seq.settings.width, self.seq.settings.height), ..f }).collect();
        if !matches!(content_kind, ContentKind::Media) {
            // 中を合成するアングル: 外部プラグインは素材のフレームに掛けるものなので、外のクリップのものはアングルの素材に
            // (中のクリップのプラグインのあとに) 掛ける。グループ (中を合成したもの) には掛けない。
            // 実体の鍵は素材をそのまま映すときと同じにする (中の補正のあり / なしが途中で変わっても作り直さない)。
            // 中のトランジションで素材が 2 枚のときだけ、中のクリップで分ける
            let outer = std::mem::take(&mut plugins);
            if let (Some(_), LayerContent::Nested { frames, .. }) = (&angle_nested, &mut content) {
                let media: Vec<&mut Layer> = frames.iter_mut().flat_map(|f| f.layers.iter_mut()).filter(|l| matches!(l.content, LayerContent::Media { .. })).collect();
                let many = media.len() > 1;
                for l in media {
                    let id = l.clip_id.clone();
                    l.plugins.extend(outer.iter().cloned().map(|f| if many { PluginFx { key: format!("{id}/{}", f.key), ..f } } else { f }));
                }
            }
        }
        // 色の決まりは合成するいちばん外側のタイムラインのもの。グループのグレードは外側のタイムラインのものを先に引き
        // (グループ化で中に写したグループも、外側で変えた補正が効く)、なければこのクリップのタイムラインのもの
        let grade_ctx = lemonteavideo_core::grade::GradeContext { frame: (lf * fps).round().max(0.0) as u64, ..lemonteavideo_core::grade::GradeContext::of(self.outer) };
        let groups = |g: &lemonteavideo_core::ColorCorrection| if self.outer.color_groups.iter().any(|x| x.id == g.group) { &self.outer.color_groups } else { &self.seq.settings.color_groups };
        let layer = Layer { content, transform, weight, clip_id: c.id.clone(), region: None, push: 0.0, over: None, reveal: Vec::new(), color: c.color_at(lf).map(|g| lemonteavideo_core::grade::with_group(&g, groups(&g))).filter(|g| !g.is_identity()), key: c.chroma_key_at(lf).map(|k| k.params()), grade_ctx, plugins,
            own: if matches!(c.source, ClipSource::Text { .. }) { crate::textown::Own::at(&c.effects_at(lf), self.project) } else { None },
            fx: c.effects_at(lf),
            blend: c.blend,
            local: lf,
        };
        let Some((mc, single)) = angle_nested else { return Some(layer) };
        let LayerContent::Nested { mut frames, width, height } = layer.content else { return Some(Layer { content: layer.content, ..layer }) };
        // 中の素材 1 枚に色補正・クロマキー・プラグインだけが付いたアングルで、外のクリップに色補正・クロマキー・エフェクト・変形・
        // 手ブレ補正がなく、マルチカメラとこのタイムラインの解像度が同じなら、中の画面と外の画面が画素まで重なるので、中を合成せずに
        // 中のクリップの補正を付けた素材 1 枚にする (同じ絵。色補正のウィンドウ・粒子も同じ位置。CPU の合成で中の画面を作る分が要らない)
        let st = &self.seq.settings;
        let outer_plain = layer.color.is_none() && layer.key.is_none() && layer.fx.is_empty() && c.stabilize.is_none() && c.transform_at(lf).is_none_or(|t| identity_transform(&t));
        if let (Some((key, time)), true, true) = (single, outer_plain && !screen, (width, height) == (st.width, st.height)) {
            let inner = frames.pop().and_then(|mut f| f.layers.pop())?;
            let (id, stream) = lemonteavideo_core::split_video_key(&key);
            let (still, native) = self.media_fit(id, stream, view);
            return Some(Layer { content: LayerContent::Media { media_id: key, time, still, native }, transform: inner.transform, color: inner.color, key: inner.key, grade_ctx: inner.grade_ctx, plugins: inner.plugins, fx: inner.fx, local: inner.local, ..layer });
        }
        // 外のクリップの手ブレ補正: 中の素材に、中のクリップの変形と合わせて掛ける (中の拡大・回転があっても揺れの分だけ打ち消す)。
        // 中のクリップ自身に手ブレ補正があればそちらだけ (二重に掛けない)
        if let Some(stz) = &c.stabilize_at(lf) {
            for l in frames.iter_mut().flat_map(|f| f.layers.iter_mut()) {
                let LayerContent::Media { media_id, time, still: false, .. } = &l.content else { continue };
                let own = mc.tracks.iter().flat_map(|t| t.clips.iter()).find(|x| x.id == l.clip_id).is_some_and(|x| x.stabilize.is_some());
                if own || lemonteavideo_core::split_video_key(media_id).1.is_some() {
                    continue;
                }
                if let Some(tf) = crate::stabilize::apply(self.project, media_id, *time, stz, l.transform.as_ref(), mc.settings.width as f64, mc.settings.height as f64) {
                    l.transform = Some(tf);
                }
            }
        }
        // マルチカメラが立体の VR なら、中の補正も片目ずつ
        let frames = frames.into_iter().map(|f| crate::eyes::split(f, &mc.settings)).collect();
        Some(Layer { content: LayerContent::Nested { frames, width, height }, ..layer })
    }

    /// VR のタイムラインで、空間に浮かぶ平らな画面として置くクリップか（VR の映像でないもの。文字・画像・普通の動画）
    fn is_screen(&self, c: &Clip) -> bool {
        self.project.floats(self.seq, c)
    }

    /// 映像の元の大きさ（素材・グループ。分からなければ None）
    fn shape_of(&self, content: &LayerContent) -> Option<(u32, u32)> {
        match content {
            LayerContent::Media { media_id, .. } => {
                let (id, stream) = lemonteavideo_core::split_video_key(media_id);
                self.project.media(id).and_then(|m| m.stream_out(stream)).map(|v| (v.width, v.height))
            }
            LayerContent::Nested { width, height, .. } => Some((*width, *height)),
            _ => None,
        }
    }

    /// VR の映像を、そのまま画面いっぱいに置けば向きの合うものか（種類と縦横比がタイムラインと同じで、正面も直さない）。
    /// `turned`: クリップに向きが付いている（拡大の基準が素材の画素でなくなるので、大きさも同じときだけ）
    fn fits_globe(&self, content: &LayerContent, v: &lemonteavideo_core::vr::VrView, turned: bool) -> bool {
        let st = &self.seq.settings;
        let same = self.shape_of(content).is_none_or(|(w, h)| {
            let (a, b) = (w as f64 * st.height as f64, h as f64 * st.width as f64);
            (a - b).abs() <= a.max(b) * 0.002 && (!turned || (w, h) == (st.width, st.height))
        });
        v.kind == st.vr && same && v.yaw % 360.0 == 0.0 && v.pitch == 0.0 && v.roll % 360.0 == 0.0
    }

    /// VR のタイムラインで、平らな絵のレイヤーを空間に置く（`crate::sphere`）。クリップのない単色・飾りは、まわりの絵が全部平らなら同じ画面の中に。
    /// `clips` はレイヤーの元のクリップを含む範囲
    fn onto_sphere(&self, clips: &[Clip], layers: Vec<Layer>) -> Vec<Layer> {
        use lemonteavideo_core::vr::VrView;
        let views: Vec<Option<VrView>> = layers
            .iter()
            .map(|l| {
                let c = clips.iter().find(|c| c.id == l.clip_id)?;
                self.is_screen(c).then(|| c.vr_at(l.local).filter(|v| v.kind.is_flat()).unwrap_or(VrView::screen()))
            })
            .collect();
        let flat = layers.iter().zip(&views).all(|(l, v)| l.clip_id.is_empty() || v.is_some());
        let Some(shared) = views.iter().flatten().next().copied() else { return layers };
        let st = &self.seq.settings;
        let canvas = lemonteavideo_core::vr::canvas(st.width, st.height);
        // 窓の形で切り分けるトランジションがずれないように、同じトラックの絵は同じ広さで合成する
        let m = layers.iter().zip(&views).filter(|(l, v)| v.is_some() || (flat && l.clip_id.is_empty())).map(|(l, v)| crate::sphere::reach(l, canvas, v.unwrap_or(shared).fov)).fold(1.0, f64::max);
        let even = |v: u32| (((v as f64 * m / 2.0).round() as u32) * 2).max(2);
        let size = (even(canvas.0), even(canvas.1));
        layers
            .into_iter()
            .zip(views)
            .map(|(mut l, v)| {
                let Some(view) = v.or(Some(shared).filter(|_| flat && l.clip_id.is_empty())) else { return l };
                if m != 1.0 {
                    if !matches!(l.content, LayerContent::Text { .. } | LayerContent::Solid(_) | LayerContent::Decor { .. }) {
                        l.transform.get_or_insert(Transform { x: 0.0, y: 0.0, scale: 1.0, rotation_deg: 0.0, opacity: 1.0, aspect_x: 1.0, aspect_y: 1.0 }).scale /= m;
                    }
                    if let LayerContent::Media { native, .. } = &mut l.content {
                        *native /= m;
                    }
                    l.region = l.region.map(|r| r.map(|v| ((v as f64 - 0.5) / m + 0.5) as f32));
                }
                let (weight, blend) = (std::mem::replace(&mut l.weight, 1.0), std::mem::take(&mut l.blend));
                // 下の映像を読む文字は、貼ったあとの絵で、下のトラックを読む
                let (below, fx) = std::mem::take(&mut l.fx).into_iter().partition(|e| e.kind == lemonteavideo_core::effects::EffectKind::TextBackdrop);
                l.fx = fx;
                let outer = Layer { content: LayerContent::Solid([0; 4]), transform: None, weight, clip_id: l.clip_id.clone(), region: None, push: 0.0, over: None, reveal: Vec::new(), own: None, color: None, key: None, grade_ctx: l.grade_ctx.clone(), plugins: Vec::new(), fx: below, blend, local: l.local };
                let inner = LayerContent::Nested { frames: vec![TrackFrame { track_id: String::new(), layers: vec![l], matte: None }], width: size.0, height: size.1 };
                Layer { content: LayerContent::Sphere { inner: Box::new(inner), map: crate::sphere::Map::Screen { canvas: canvas.0, ipd: st.vr_ipd }, view, onto: st.vr, size }, ..outer }
            })
            .collect()
    }

    /// クリップ `c` の中身（素材・グループの VR の映像）を、このタイムラインと同じ大きさの画面に写したもの: 普通のタイムラインでは、向き `view` で
    /// 切り出した画面、VR のタイムラインでは、種類と向きを合わせて貼り直した絵
    fn vr_screen(&self, c: &Clip, content: LayerContent, view: lemonteavideo_core::vr::VrView, local: f64) -> LayerContent {
        let st = &self.seq.settings;
        let (inner, size, plugins) = match content {
            LayerContent::Media { media_id, time, still, .. } => {
                let (id, stream) = lemonteavideo_core::split_video_key(&media_id);
                let size = self.project.media(id).and_then(|m| m.stream_out(stream)).map_or((0, 0), |v| (v.width, v.height));
                let fps = st.frame_rate.as_f64().max(1.0);
                let plugins = plugin_fx(c, &c.video_plugins, local, "v").into_iter().map(|f| PluginFx { fps, seq: (st.width, st.height), ..f }).collect();
                (LayerContent::Media { media_id: lemonteavideo_core::vr_key(&media_id), time, still, native: 1.0 }, size, plugins)
            }
            LayerContent::Nested { width, height, .. } => (content, (width, height), Vec::new()),
            other => (other, (0, 0), Vec::new()),
        };
        let inner = Box::new(inner);
        let layer = Layer {
            content: if st.vr.is_vr() { LayerContent::Sphere { inner, map: crate::sphere::Map::Globe, view, onto: st.vr, size } } else { LayerContent::Vr { inner, view, size } },
            transform: None,
            weight: 1.0,
            clip_id: c.id.clone(),
            region: None,
            push: 0.0,
            over: None,
            reveal: Vec::new(),
            own: None,
            color: None,
            key: None,
            grade_ctx: lemonteavideo_core::grade::GradeContext::of(self.outer),
            plugins,
            fx: Vec::new(),
            blend: Default::default(),
            local,
        };
        LayerContent::Nested { frames: vec![TrackFrame { track_id: String::new(), layers: vec![layer], matte: None }], width: st.width, height: st.height }
    }

    /// マルチカメラ `mc` のアングル `angle` の、ネスト内の時刻 `local` の映像。アングルのトラックだけを、
    /// グループの中と同じに (マルチカメラの解像度の画面で) 評価する（中のクリップの補正とキーフレームはネスト内の時刻、
    /// 中のトランジション・文字も効く）。`outside` は外のクリップの範囲の外（切れ目のトランジションで延ばした所）で、
    /// アングルのクリップがなければ、いちばん近いアングルのクリップの端のフレームで止めて出す（のりしろ）。何も映らなければ None
    fn angle_content(&self, mc: &Sequence, angle: &str, local: Rational, outside: bool, speed: Rational) -> Option<AngleContent> {
        let inner = self.nested_at(&mc.id, speed)?;
        let track = mc.track(angle)?;
        let mut at = local;
        if track.clip_index_at(at).is_none() {
            if outside {
                at = angle_edge_time(mc, angle, local)?;
            } else if let Some(s) = starts_within(track, at, self.seq.settings.frame_rate) {
                at = s;
            }
        }
        let layers = inner.track_layers(track, at);
        // 素材 1 枚で、置き方が素材のクリップのまま: マルチカメラの画面からはみ出さず (はみ出すと中では切れる)、重み・合成モード・
        // トランジション (プッシュのずれ・ワイプの範囲)・変形・手ブレ補正・エフェクトがない。拡大 100% はどの段でも「素材の 1 画素 =
        // 画面の 1 画素」なので、このときは中を合成しても素材をそのまま外に置いても同じ大きさ・位置になる
        let mut single = None;
        if let [l] = layers.as_slice() {
            if let LayerContent::Media { media_id, time, .. } = &l.content {
                let (id, stream) = lemonteavideo_core::split_video_key(media_id);
                let fits = self.project.media(id).and_then(|m| m.stream_out(stream)).is_none_or(|v| v.width <= mc.settings.width && v.height <= mc.settings.height);
                let as_is = fits
                    && l.weight >= 1.0
                    && l.region.is_none()
                    && l.push == 0.0
                    && l.over.is_none()
                    && l.reveal.is_empty()
                    && l.blend.is_normal()
                    && l.fx.is_empty()
                    && l.transform.as_ref().is_none_or(|t| t.x == 0.0 && t.y == 0.0 && t.rotation_deg == 0.0 && t.opacity == 1.0 && !t.has_aspect())
                    && track.clips.iter().find(|c| c.id == l.clip_id).is_some_and(|c| c.stabilize.is_none() && c.transform_at(l.local).is_none_or(|t| identity_transform(&t)));
                if as_is {
                    if l.color.is_none() && l.key.is_none() && l.plugins.is_empty() {
                        return Some(AngleContent::Plain { key: media_id.clone(), time: *time });
                    }
                    single = Some((media_id.clone(), *time));
                }
            }
        }
        if layers.is_empty() {
            return None;
        }
        Some(AngleContent::Corrected { frames: vec![TrackFrame { track_id: track.id.clone(), layers, matte: None }], single })
    }

    /// トラックの時刻 t の内容（トランジション込み）
    fn track_layers(&self, track: &Track, t: Rational) -> Vec<Layer> {
        // マルチカメラを開いているとき: このフレームの途中で始まるアングルは、このフレームから映す（`starts_within`）
        let t = if self.seq.kind == lemonteavideo_core::SequenceKind::Multicam { starts_within(track, t, self.seq.settings.frame_rate).unwrap_or(t) } else { t };
        let mut layers = Vec::new();
        let mut black_gap = 0.0f32;
        // 候補: t を含むクリップと、その前後（トランジションで延長されている可能性）
        let center = track.clips.partition_point(|c| c.end() <= t);
        let lo = center.saturating_sub(1);
        let hi = (center + 2).min(track.clips.len());
        let mut dip: Option<TransitionKind> = None;
        // 割れた破片（入ってくる側の上に over で重ねるので最後に足す）
        let mut shards: Vec<Layer> = Vec::new();
        // 飾りのあるトランジションの光と粒（切り分けた映像の上に重ねるので、いちばん最後に足す）
        let mut decor: Vec<Reveal> = Vec::new();
        // 自作のトランジションに差し込む映像（種類・進み具合・次の映像か・クリップの合成モード）
        let mut inputs: Vec<(TransitionKind, f32, bool, Layer)> = Vec::new();
        for i in lo..hi {
            // 無効のクリップは映さない（置いてある場所は空きと同じ。前後のクリップのトランジションは何もないところへのフェードになる）
            if track.clips[i].disabled {
                continue;
            }
            // 自作のトランジション: 重みで混ぜず、どちらの映像もそのまま渡す（`own_layer`）。アニメーションがない・VR のタイムラインでは、
            // 重みのとおりのクロスディゾルブになる
            let own = clip_parts(track, i, t, self.frame, |k| k.own().is_some()).into_iter().find(|o| !self.seq.settings.vr.is_vr() && o.0.own().is_some_and(|id| self.project.animation(id).is_some()));
            // もう片方の端のフェードなどは、重なっていれば効かせる
            let whole = |k: TransitionKind| own.is_some() && k.own().is_some_and(|id| self.project.animation(id).is_some());
            let (w, ramp) = clip_weight(track, i, t, Some(self.frame), &whole);
            if w <= 0.0 && !ramp {
                continue;
            }
            let c = &track.clips[i];
            for k in [c.transition_in, track.clips.get(i + 1).and_then(|n| n.transition_in)].into_iter().flatten() {
                if ramp && k.kind.dip_color().is_some() {
                    dip = Some(k.kind);
                }
            }
            if w > 0.0 {
                if let Some(mut l) = self.clip_layer(c, t, w) {
                    black_gap += w;
                    if let Some((kind, p, incoming)) = own {
                        inputs.push((kind, p, incoming, l));
                        continue;
                    }
                    // ワイプ・プッシュ
                    if let Some((kind, p, incoming)) = clip_geometry(track, i, t) {
                        l.region = wipe_region(kind, p, incoming);
                        let sw = self.seq.settings.width as f64;
                        let dx = match (kind, incoming) {
                            (TransitionKind::PushLeft, true) => (1.0 - p as f64) * sw,
                            (TransitionKind::PushLeft, false) => -(p as f64) * sw,
                            (TransitionKind::PushRight, true) => -(1.0 - p as f64) * sw,
                            (TransitionKind::PushRight, false) => p as f64 * sw,
                            _ => 0.0,
                        };
                        // ずらしは合成で、エフェクトを掛けた結果に掛ける (A106)
                        l.push = dx;
                    }
                    // ガラスが割れる・ページめくりなど: 出ていく側は破片やページに、入ってくる側は何もせずそのまま (破片の後ろに見える)。
                    // 前に接するクリップがないとき (フェードイン) は、黒い画面が割れて現れる
                    if let Some((kind, p, incoming)) = clip_phase(track, i, t, TransitionKind::is_over) {
                        let over = Some(Over { kind, p, view: None });
                        if incoming {
                            let prev_adj = i > 0 && track.clips[i - 1].end() == c.start;
                            if !prev_adj {
                                // 合成モードはクリップのもの (トラックの合成モードは重みの一番大きいレイヤーのものなので、通常にすると途中で切り替わる)
                                shards.push(Layer { content: LayerContent::Solid([0, 0, 0, 255]), transform: None, weight: 1.0, clip_id: String::new(), region: None, push: 0.0, over, reveal: Vec::new(), own: None, color: None, key: None, grade_ctx: Default::default(), plugins: Vec::new(), fx: Vec::new(), blend: c.blend, local: 0.0 });
                            }
                        } else {
                            l.over = over;
                            shards.push(l);
                            continue;
                        }
                    }
                    // 流れ星・ハートなど: 前後の映像を窓の形で切り分け、上に光と粒を重ねる
                    l.reveal = clip_reveals(track, i, t, self.frame);
                    for r in &l.reveal {
                        if !decor.iter().any(|d| (d.kind, d.p) == (r.kind, r.p)) {
                            decor.push(*r);
                        }
                    }
                    layers.push(l);
                }
            }
        }
        // クリップの端 (接するクリップがない側) の黒 / 白を経由: フェードで足りない分をその色で埋める
        if black_gap < 1.0 && layers.len() <= 1 {
            if let Some((col, blend)) = edge_dip(track, t) {
                layers.push(Layer { content: LayerContent::Solid(col), transform: None, weight: 1.0 - black_gap, clip_id: String::new(), region: None, push: 0.0, over: None, reveal: Vec::new(), own: None, color: None, key: None, grade_ctx: Default::default(), plugins: Vec::new(), fx: Vec::new(), blend, local: 0.0 });
                dip = None;
            }
        }
        // 黒を経由するトランジション: 重みの不足分を黒で埋める（切れ目付近は真っ黒になる）
        if let (Some(kind), true, true) = (dip, black_gap < 1.0, layers.len() <= 1) {
            let cut = track.clips.windows(2).find(|w| {
                w[0].end() == w[1].start
                    && w[1].transition_in.is_some_and(|x| {
                        let h = x.duration / Rational::integer(2);
                        x.kind == kind && t >= w[1].start - h && t < w[1].start + h
                    })
            });
            if let (Some(w), Some(col)) = (cut, kind.dip_color()) {
                // 合成モードは今見えている側のクリップのもの (トラックの合成モードが途中で通常に切り替わらないように)
                let blend = if t < w[1].start { w[0].blend } else { w[1].blend };
                layers.push(Layer { content: LayerContent::Solid(col), transform: None, weight: 1.0 - black_gap, clip_id: String::new(), region: None, push: 0.0, over: None, reveal: Vec::new(), own: None, color: None, key: None, grade_ctx: Default::default(), plugins: Vec::new(), fx: Vec::new(), blend, local: 0.0 });
            }
        }
        while let Some((kind, p, ..)) = inputs.first() {
            let (kind, p) = (*kind, *p);
            let (own, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut inputs).into_iter().partition(|i| (i.0, i.1) == (kind, p));
            inputs = rest;
            let (mut from, mut to) = (None, None);
            for (_, _, incoming, l) in own {
                *if incoming { &mut to } else { &mut from } = Some(l);
            }
            if let Some(a) = kind.own().and_then(|id| self.project.animation(id)) {
                layers.push(self.own_layer(a, p, from, to));
            }
        }
        layers.extend(shards);
        for r in decor {
            layers.push(Layer { content: LayerContent::Decor { kind: r.kind, p: r.p, view: r.view }, transform: None, weight: 1.0, clip_id: String::new(), region: None, push: 0.0, over: None, reveal: Vec::new(), own: None, color: None, key: None, grade_ctx: Default::default(), plugins: Vec::new(), fx: Vec::new(), blend: Default::default(), local: 0.0 });
        }
        if self.seq.settings.vr.is_vr() && !layers.is_empty() {
            layers = self.onto_sphere(&track.clips[lo..hi], layers);
        }
        layers
    }

    /// 自作のトランジションの、進み具合 `p` の絵: 前の映像 `from`・次の映像 `to` と、アニメーションの絵を、アニメーションのレイヤーの順に
    /// 重ねたもの。クリップ 1 枚の絵として返す（中は、グループと同じく合成してから重ねる）
    fn own_layer(&self, a: &lemonteavideo_core::animation::Animation, p: f32, from: Option<Layer>, to: Option<Layer>) -> Layer {
        use lemonteavideo_core::animation::{InputKind, Mat, SheetKind, geom};
        let (tw, th) = (self.seq.settings.width, self.seq.settings.height);
        let (w, h) = (tw as f64, th as f64);
        // 縦横比が違えば、画面を埋める大きさに（形を保ったまま、はみ出した所は切れる）。レイヤーの拡大 1 は、画面に収めた大きさ
        let (kx, ky) = (w / a.width.max(1) as f64, h / a.height.max(1) as f64);
        let (k, scale) = (kx.max(ky), kx.max(ky) / kx.min(ky));
        let fit: Mat = [k, 0.0, 0.0, k, (w - k * a.width as f64) / 2.0, (h - k * a.height as f64) / 2.0];
        let back = geom::invert(&fit).unwrap_or(geom::IDENTITY);
        let size = |id: &str| self.project.media(id).and_then(|m| m.stream_out(None)).map(|v| (id.to_string(), (v.width, v.height)));
        let media: Vec<(String, (u32, u32))> = a.media_ids().into_iter().filter_map(size).collect();
        let plain = |content: LayerContent, transform: Option<Transform>| Layer { content, transform, weight: 1.0, clip_id: String::new(), region: None, push: 0.0, over: None, reveal: Vec::new(), own: None, color: None, key: None, grade_ctx: Default::default(), plugins: Vec::new(), fx: Vec::new(), blend: Default::default(), local: 0.0 };
        let picture = |s: lemonteavideo_core::animation::Scene, opacity: f32| plain(LayerContent::Animation { scene: std::sync::Arc::new(s), media: media.clone() }, Some(Transform { x: 0.0, y: 0.0, scale, rotation_deg: 0.0, opacity: opacity as f64, aspect_x: 1.0, aspect_y: 1.0 }));
        let one = to.as_ref().or(from.as_ref());
        let (clip_id, blend, local) = one.map_or((String::new(), Default::default(), 0.0), |l| (l.clip_id.clone(), l.blend, l.local));
        let mut frames = Vec::new();
        for (i, sheet) in a.sheets(p as f64 * a.length() as f64).into_iter().enumerate() {
            let mut layer = match sheet.kind {
                SheetKind::Picture(s) => picture(s, sheet.opacity),
                SheetKind::Input { which, m } => {
                    let input = match which {
                        InputKind::From => &from,
                        InputKind::To => &to,
                        // 文字の出し方から使い道を変えたときに残ったもの: 何も描かない
                        InputKind::Text => continue,
                    };
                    let Some(l) = input else { continue };
                    let mut l = self.moved_layer(l.clone(), &geom::mul(&fit, &geom::mul(&m, &back)));
                    l.weight *= sheet.opacity;
                    l
                }
            };
            layer.blend = sheet.blend;
            let matte = sheet.mask.map(|(s, outside)| (vec![picture(s, 1.0)], if outside { MatteMode::AlphaInverted } else { MatteMode::Alpha }));
            frames.push(TrackFrame { track_id: format!("own-{i}"), layers: vec![layer], matte });
        }
        Layer { clip_id, blend, local, ..plain(LayerContent::Nested { frames, width: tw, height: th }, None) }
    }

    /// タイムラインに置いたレイヤー `l` を、画面ごと変形 `m`（タイムラインの画素）で動かしたもの。裏返しは表せないので、裏返さない
    fn moved_layer(&self, mut l: Layer, m: &lemonteavideo_core::animation::Mat) -> Layer {
        use lemonteavideo_core::animation::geom;
        let (tw, th) = (self.seq.settings.width, self.seq.settings.height);
        if m.iter().zip(geom::IDENTITY).all(|(a, b)| (a - b).abs() < 1e-6) {
            return l;
        }
        // 裏返した分は捨てる: 横の向きと縦の向きの、どちらかから取った角度のうち、傾きの小さい方（左右の反転で、上下がさかさまにならないように）
        let (a, b) = (m[1].atan2(m[0]), (-m[2]).atan2(m[3]));
        let turn = if m[0].hypot(m[1]) <= 1e-9 { 0.0 } else if m[0] * m[3] - m[1] * m[2] < 0.0 && b.abs() < a.abs() { b } else { a };
        let (sx, sy, turn) = (m[0].hypot(m[1]), m[2].hypot(m[3]), turn.to_degrees());
        let (cx, cy) = (tw as f64 / 2.0, th as f64 / 2.0);
        // 縦横とも同じ倍率で、素材をそのまま置いただけのクリップ: 置き方に掛け合わせる（大きくしても、素材の細かさで読める）。色補正の「形」は、
        // 画面の位置で掛かるので、あれば、掛けたあとの絵を動かす
        let bare = matches!(l.content, LayerContent::Media { .. } | LayerContent::Nested { .. } | LayerContent::Animation { .. }) && l.fx.is_empty() && l.plugins.is_empty() && l.region.is_none() && l.push == 0.0 && l.over.is_none() && l.reveal.is_empty() && !l.color.as_ref().is_some_and(crate::eyes::windows);
        let own = l.transform.clone().unwrap_or(Transform { x: 0.0, y: 0.0, scale: 1.0, rotation_deg: 0.0, opacity: 1.0, aspect_x: 1.0, aspect_y: 1.0 });
        if bare && sx > 1e-6 && (sx - sy).abs() < sx * 1e-4 {
            let [x, y] = geom::apply(m, [cx + own.x, cy + own.y]);
            l.transform = Some(Transform { x: x - cx, y: y - cy, scale: own.scale * sx, rotation_deg: own.rotation_deg + turn, ..own });
            return l;
        }
        // ほかは、画面 1 枚に合成してから動かす
        let [x, y] = geom::apply(m, [cx, cy]);
        let (weight, clip_id, local) = (std::mem::replace(&mut l.weight, 1.0), l.clip_id.clone(), l.local);
        l.blend = Default::default();
        let inner = vec![TrackFrame { track_id: "own-input".into(), layers: vec![l], matte: None }];
        Layer {
            content: LayerContent::Nested { frames: inner, width: tw, height: th },
            transform: Some(Transform { x: x - cx, y: y - cy, scale: 1.0, rotation_deg: turn, opacity: 1.0, aspect_x: sx, aspect_y: sy }),
            weight,
            clip_id,
            region: None,
            push: 0.0,
            over: None,
            reveal: Vec::new(),
            own: None,
            color: None,
            key: None,
            grade_ctx: Default::default(),
            plugins: Vec::new(),
            fx: Vec::new(),
            blend: Default::default(),
            local,
        }
    }

    /// 時刻 t の映像: ビデオトラックごとの内容（下のトラックから順）。
    /// マットとして使われているトラックは単独では表示しない。
    pub fn frame_at(&self, t: f64) -> Vec<TrackFrame> {
        self.frame_at_r(video_rt(t, self.seq.settings.frame_rate))
    }

    /// 時刻 tr (有理数のまま。書き出しのフレームの頭・止めたときの再生位置) の映像 (`frame_at`)
    pub fn frame_at_r(&self, tr: Rational) -> Vec<TrackFrame> {
        let mattes: Vec<&str> = self.seq.tracks.iter().filter_map(|t| t.matte.as_ref().map(|m| m.track_id.as_str())).collect();
        let mut out = Vec::new();
        for track in self.seq.tracks.iter().filter(|t| t.kind == TrackKind::Video && !t.muted && !mattes.contains(&t.id.as_str())) {
            let layers = self.track_layers(track, tr);
            if layers.is_empty() {
                continue;
            }
            let matte = track.matte.as_ref().and_then(|m| {
                let mt = self.seq.track(&m.track_id)?;
                // トランジションの単色 (黒 / 白を経由) と黒の破片 (フェードインの割れ) はマットに入れない: 入れると切れ目で
                // マットが全面になり、マットの外まで見える。クリップの重み (フェード) と破片はそのまま (A107)
                let mut layers: Vec<Layer> = self.track_layers(mt, tr).into_iter().filter(|l| !l.clip_id.is_empty()).collect();
                // マットの素材が本体より少し短いとき（録画の最後の 1 フレームなど。`CreateGroup` が本体の長さに延ばす）は、最後のマットを続ける
                for l in &mut layers {
                    let content = match &mut l.content {
                        // VR のタイムラインの空間に置いた平らな絵
                        LayerContent::Sphere { inner, map: crate::sphere::Map::Screen { .. }, .. } => match &mut **inner {
                            LayerContent::Nested { frames, .. } => &mut frames[0].layers[0].content,
                            c => c,
                        },
                        c => c,
                    };
                    if let LayerContent::Media { media_id, time, still: false, .. } = content {
                        *time = time.min(self.last_frame(lemonteavideo_core::split_video_key(media_id).0).unwrap_or(f64::MAX)).max(0.0);
                    }
                }
                Some((layers, m.mode))
            });
            // 立体の VR: エフェクト・トランジションなどは片目ずつ掛ける
            out.push(crate::eyes::split(TrackFrame { track_id: track.id.clone(), layers, matte }, &self.seq.settings));
        }
        // 粒子の模様はいちばん外側のタイムラインのフレームの番号で変える（クリップの中の時刻だと、逆再生・停止・同じ素材の
        // 切れ目で同じ模様が出たり、止まったりした）
        if self.depth == 0 {
            set_grade_frame(&mut out, (tr.as_f64() * self.outer.frame_rate.as_f64().max(1.0)).round().max(0.0) as u64);
        }
        out
    }

    /// 最も上の素材レイヤー（単純なケースの高速経路・マルチカメラ表示用）
    pub fn video_at(&self, t: f64) -> Option<(String, f64)> {
        self.frame_at(t).iter().rev().flat_map(|f| f.layers.iter().rev()).find_map(|l| match &l.content {
            LayerContent::Media { media_id, time, .. } => Some((media_id.clone(), *time)),
            _ => None,
        })
    }

    /// 時刻 t に鳴る音声の一覧（バスのゲインまで掛けたもの。`AudioFrame::flatten`）
    pub fn audio_at(&self, t: f64) -> Vec<AudioContributor> {
        self.audio_at_r(rt(t))
    }

    /// サンプル `sample`（`rate` Hz、タイムラインの先頭が 0）の頭の時刻に鳴る音声の一覧（`audio_at` と同じ形）。
    /// 時刻を丸めずに有理数のまま比べるので、サンプル単位で置いたクリップの頭もそのサンプルから鳴る
    pub fn audio_at_sample(&self, sample: i64, rate: u32) -> Vec<AudioContributor> {
        self.audio_at_r(Rational::new(sample, rate as i64))
    }

    /// サンプル `sample` の頭の時刻に鳴る音と、それを足し合わせる所（ミキサー用）
    pub fn audio_frame_at_sample(&self, sample: i64, rate: u32) -> AudioFrame {
        let mut f = AudioFrame::default();
        self.audio_into(Rational::new(sample, rate as i64), &mut f);
        f
    }

    fn audio_at_r(&self, tr: Rational) -> Vec<AudioContributor> {
        let mut f = AudioFrame::default();
        self.audio_into(tr, &mut f);
        f.flatten()
    }

    fn audio_into(&self, tr: Rational, out: &mut AudioFrame) {
        for track in self.seq.tracks.iter().filter(|t| !t.muted) {
            self.track_audio(track, tr, None, out);
        }
    }

    /// トラックが時刻 tr に鳴らす音声を out に足す（トラックのミュートは見ない）。`only_link` があれば、そのリンクのクリップだけ。
    /// エフェクトの付いたトラックは、鳴っている音がなくても所（バス）を出す（残響の尾が続くように）
    fn track_audio(&self, track: &Track, tr: Rational, only_link: Option<&str>, out: &mut AudioFrame) {
        let (s0, b0) = (out.sources.len(), out.buses.len());
        let center = track.clips.partition_point(|c| c.end() <= tr);
        let lo = center.saturating_sub(1);
        let hi = (center + 2).min(track.clips.len());
        for i in lo..hi {
            let c = &track.clips[i];
            if c.muted || c.disabled || only_link.is_some_and(|l| c.link.as_deref() != Some(l)) {
                continue;
            }
            let (w, ramping) = clip_weight(track, i, tr, None, &|_| false);
            // フェードの頭（重みがちょうど 0）は、鳴り始めるので数える
            if w <= 0.0 && !ramping {
                continue;
            }
            // グループの音声は、音声トラックにそのグループのクリップがあればそちらで鳴らす（映像のクリップからは出さない）。
            // 音声のクリップだけずらしたり切ったりしたときに、空いたところで映像のクリップから元の位置の音が鳴らないよう、
            // 時刻によらず、音声トラックにそのグループのクリップが 1 つでもあれば鳴らさない
            if let (ClipSource::Sequence { timeline_id, .. }, TrackKind::Video) = (&c.source, track.kind) {
                if self.group_on_audio_track(timeline_id) {
                    continue;
                }
            }
            let loud = if track.kind == TrackKind::Audio { self.loud.and_then(|m| m.get(&c.id)).copied().unwrap_or(0.0) } else { 0.0 };
            // 音量のキーフレーム（編集拡張）があれば、この時刻の値。値が変わり続けるあいだはミキサーが細かく区切って掛ける
            let gain = c.gain_at(c.local_time(tr).as_f64());
            let n0 = out.sources.len();
            self.clip_audio(c, track.kind, tr, gain + track.gain_db + loud, w, ramping || c.gain_ramps(), out);
            for a in &mut out.sources[n0..] {
                a.track_id = track.id.clone();
            }
        }
        // トラックのエフェクト: このトラックの音（トラックの音量込み）を足し合わせてから掛ける
        let key = format!("track:{}", track.id);
        let fx: Vec<PluginFx> = track.audio_plugins.iter().enumerate().filter(|(_, e)| e.enabled).map(|(i, e)| PluginFx { key: format!("{key}#{i}"), effect: e.clone(), local: tr.as_f64(), fps: 0.0, seq: (0, 0) }).collect();
        if !fx.is_empty() {
            out.close_level(s0, b0, Some(AudioBus { key, parent: None, fx, speed: 1.0, gain: 1.0, ramping: false }), 1.0, false);
        }
    }

    /// マルチカメラ（このビューのシーケンス）の、ネスト内の時刻 `t` に鳴るアングルの音声（`audio_at` と同じ形）。
    /// `shown` は映像に使っているアングル（「映像に合わせる」で使う）。
    /// - ミックス: ミュートしていない音声トラック（= 「音声」にチェックしたアングル）すべて
    /// - 1 つのアングル: そのアングルの音声トラック（ミュートしていても鳴らす）。
    ///   音声トラックが複数あるアングルで一部だけミュートしているときは、ミュートしていないものだけ
    pub fn angle_audio_at(&self, shown: &str, mode: &MulticamAudioMode, t: Rational) -> Vec<AudioContributor> {
        let mut f = AudioFrame::default();
        self.angle_audio_into(shown, mode, t, &mut f);
        f.flatten()
    }

    fn angle_audio_into(&self, shown: &str, mode: &MulticamAudioMode, t: Rational, out: &mut AudioFrame) {
        let angle = match mode {
            MulticamAudioMode::Mixed => return self.audio_into(t, out),
            MulticamAudioMode::None => return,
            MulticamAudioMode::FollowVideo => shown,
            MulticamAudioMode::Angle(id) => id.as_str(),
        };
        if self.seq.kind == lemonteavideo_core::SequenceKind::Multicam {
            // 音声が複数あるアングル（ボイスとワールドなど）は、ミックスに入れた音声トラックだけ。
            // 全部ミックスに入れていなければ（アングルの「音声」がオフ）全部
            let any_on = self.seq.angle_audio_tracks(angle).any(|t| !t.muted);
            for track in self.seq.angle_audio_tracks(angle).filter(|t| !any_on || !t.muted) {
                self.track_audio(track, t, None, out);
            }
        } else if let Some(link) = self.seq.track(angle).and_then(|vt| vt.clip_index_at(t).and_then(|i| vt.clips[i].link.clone())) {
            // グループをマルチカメラとして使うとき: そのアングル（映像トラック）のその時刻のクリップとリンクしている、音声トラックのクリップ
            for track in self.seq.tracks.iter().filter(|t| t.kind == TrackKind::Audio) {
                self.track_audio(track, t, Some(&link), out);
            }
        }
    }

    /// クリップ c が時刻 tr に鳴らす音声を out に足す。`base` は掛ける音量 (dB)、`w` はフェードなどの重み
    #[allow(clippy::too_many_arguments)]
    fn clip_audio(&self, c: &Clip, kind: TrackKind, tr: Rational, base: f64, w: f32, ramping: bool, out: &mut AudioFrame) {
        // 静止画（フレームを止めたクリップ）は音を出さない
        if c.freeze {
            return;
        }
        let local = c.local_time(tr);
        let (n0, b0) = (out.sources.len(), out.buses.len());
        let g = db(base) * w as f64;
        match (&c.source, kind) {
            (ClipSource::Media { media_id, stream_index }, TrackKind::Audio) => out.sources.push(AudioContributor {
                media_id: media_id.clone(),
                stream_index: *stream_index,
                media_time: local.as_f64().max(0.0),
                gain: g,
                ramping,
                direct: c.channel_map == lemonteavideo_core::ChannelMap::Direct,
                speed: 1.0,
                change_pitch: false,
                pan: PanAt::of(c, local.as_f64()),
                fx: plugin_fx(c, &c.audio_plugins, local.as_f64(), "a"),
                track_id: String::new(),
                bus: None,
            }),
            // マルチカメラ: アングルの音声（組の音声トラック）を、音声の扱いに従って
            (ClipSource::Sequence { timeline_id, angle_id: Some(angle_id), audio_mode }, kind) => {
                let Some(inner) = self.nested(timeline_id) else { return };
                // 「映像に合わせる」: 音声トラックのクリップは、映像トラックでそのグループの同じ中の時刻を映しているクリップのアングルに合わせる
                // （音声のクリップだけずらしたときは、アングルの切り替わりも一緒にずれる）
                let shown = if kind == TrackKind::Audio {
                    self.video_angle_for(timeline_id, local, tr).or_else(|| self.video_angle_at(timeline_id, tr)).unwrap_or_else(|| angle_id.clone())
                } else {
                    angle_id.clone()
                };
                inner.angle_audio_into(&shown, audio_mode, local, out);
            }
            // 普通のネスト: シーケンスの音声をそのまま（このクリップの音量・フェードを掛けて）
            (ClipSource::Sequence { timeline_id, angle_id: None, .. }, _) => {
                let Some(inner) = self.nested(timeline_id) else { return };
                inner.audio_into(local, out);
            }
            _ => {}
        }
        // グループの中の音: 鍵にこのクリップを付けて区別し、このクリップの音量・フェードを掛ける。
        // エフェクトがあれば、中の音を足し合わせてから 1 回掛け、そのあとで音量・フェードを掛ける（バス）
        if !matches!(c.source, ClipSource::Media { .. }) {
            let pre = |k: &mut String| *k = format!("{}/{k}", c.id);
            for a in &mut out.sources[n0..] {
                a.fx.iter_mut().for_each(|f| pre(&mut f.key));
                if let Some(b) = &mut a.bus {
                    pre(b);
                }
                a.ramping |= ramping;
                a.direct |= c.channel_map == lemonteavideo_core::ChannelMap::Direct;
            }
            for b in &mut out.buses[b0..] {
                pre(&mut b.key);
                if let Some(p) = &mut b.parent {
                    pre(p);
                }
                b.fx.iter_mut().for_each(|f| pre(&mut f.key));
            }
            let fx = plugin_fx(c, &c.audio_plugins, local.as_f64(), "a");
            let bus = (!fx.is_empty()).then(|| AudioBus { key: c.id.clone(), parent: None, fx, speed: 1.0, gain: g, ramping });
            out.close_level(n0, b0, bus, g, ramping);
        }
        // このクリップの速度を掛ける（音程の扱いは、速度を変えたいちばん外側のクリップの設定）
        if c.speed_changed() {
            let sp = c.speed.as_f64();
            for a in &mut out.sources[n0..] {
                a.speed *= sp;
                a.change_pitch = c.change_pitch;
            }
            for b in &mut out.buses[b0..] {
                b.speed *= sp;
            }
        }
    }

    /// 音声トラックのクリップ `clip_id` が鳴らす音の中身（クリップの音量・フェード・ラウドネスを掛ける前）を、
    /// 中身が変わらない区間ごとに返す。`bounds` は `boundaries()`（何度も呼ぶときに使い回す）。
    /// 区間の `start` はクリップの頭から、`sources` の `media_time` は区間の頭での時刻
    pub fn clip_audio_spans(&self, clip_id: &str, bounds: &[f64]) -> Option<Vec<AudioSpan>> {
        let track = self.seq.tracks.iter().find(|t| t.kind == TrackKind::Audio && t.clips.iter().any(|c| c.id == clip_id))?;
        let c = track.clips.iter().find(|c| c.id == clip_id)?;
        let (s, e) = (c.start.as_f64(), c.end().as_f64());
        let lo = bounds.partition_point(|x| *x <= s + 1e-9);
        let hi = bounds.partition_point(|x| *x < e - 1e-9);
        let mut pts = vec![s];
        pts.extend_from_slice(&bounds[lo..hi.max(lo)]);
        pts.push(e);
        let mut out = Vec::new();
        for w in pts.windows(2) {
            let (a, b) = (w[0], w[1]);
            if b - a <= 1e-9 {
                continue;
            }
            let mid = (a + b) / 2.0;
            let mut f = AudioFrame::default();
            self.clip_audio(c, TrackKind::Audio, rt(mid), 0.0, 1.0, false, &mut f);
            // `rt` の丸めの分も戻す（丸めはクリップの位置で変わるので、動かしただけで値が変わり、測り直しになっていた）
            let slip = rt(mid).as_f64() - mid;
            let mut buses = f.buses.clone();
            for b in &mut buses {
                let k = slip * b.speed;
                b.fx.iter_mut().for_each(|p| p.local -= k);
            }
            let mut v = f.flatten();
            for x in &mut v {
                x.media_time -= (mid + slip - a) * x.speed;
                let k = slip * x.speed;
                x.fx.iter_mut().for_each(|p| p.local -= k);
            }
            out.push(AudioSpan { start: a - s, len: b - a, sources: v, buses });
        }
        Some(out)
    }

    /// グループ seq_id のクリップが音声トラックにあるか（時刻によらない）
    fn group_on_audio_track(&self, seq_id: &str) -> bool {
        self.seq.tracks.iter().filter(|tr| tr.kind == TrackKind::Audio).flat_map(|tr| tr.clips.iter()).any(|c| {
            matches!(&c.source, ClipSource::Sequence { timeline_id, .. } if timeline_id == seq_id)
        })
    }

    /// 映像トラックで、グループ seq_id の中の時刻 `local` を映しているクリップのアングル。
    /// 同じところを映しているクリップが複数あるときは、映している時刻が `tr` に近いもの（同じなら上のトラック）
    fn video_angle_for(&self, seq_id: &str, local: Rational, tr: Rational) -> Option<String> {
        let mut best: Option<(Rational, &String)> = None;
        for t in self.seq.tracks.iter().rev().filter(|t| t.kind == TrackKind::Video) {
            for c in &t.clips {
                let ClipSource::Sequence { timeline_id, angle_id: Some(a), .. } = &c.source else { continue };
                if c.disabled || timeline_id != seq_id || local < c.source_in || local >= c.source_end() {
                    continue;
                }
                let d = c.timeline_time(local) - tr;
                let d = if d < Rational::ZERO { Rational::ZERO - d } else { d };
                if best.is_none_or(|(bd, _)| d < bd) {
                    best = Some((d, a));
                }
            }
        }
        best.map(|(_, a)| a.clone())
    }

    /// 「映像に合わせる」の音声トラックのクリップ `c`（グループ `seq_id`）が、中の時刻 `local` に鳴らすアングル
    pub fn followed_angle(&self, c: &Clip, seq_id: &str, local: Rational) -> Option<String> {
        let tr = c.timeline_time(local);
        self.video_angle_for(seq_id, local, tr).or_else(|| self.video_angle_at(seq_id, tr))
    }

    /// 時刻 t に映像トラックで表示している、グループ seq_id のアングル（上のトラックから）
    fn video_angle_at(&self, seq_id: &str, t: Rational) -> Option<String> {
        self.seq.tracks.iter().rev().filter(|tr| tr.kind == TrackKind::Video).find_map(|tr| {
            let c = &tr.clips[tr.clip_index_at(t)?];
            match &c.source {
                ClipSource::Sequence { timeline_id, angle_id: Some(a), .. } if timeline_id == seq_id && !c.disabled => Some(a.clone()),
                _ => None,
            }
        })
    }

    /// クリップの境界時刻（昇順・重複なし）。トランジションの区間の端も含む。
    pub fn boundaries(&self) -> Vec<f64> {
        let mut v = Vec::new();
        for t in &self.seq.tracks {
            for c in &t.clips {
                v.push(c.start.as_f64());
                v.push(c.end().as_f64());
                for tr in [c.transition_in, c.audio_transition_in].into_iter().flatten() {
                    let d = tr.duration.as_f64();
                    v.extend([c.start.as_f64() - d / 2.0, c.start.as_f64() + d / 2.0, c.start.as_f64() + d]);
                }
                for tr in [c.transition_out, c.audio_transition_out].into_iter().flatten() {
                    v.push(c.end().as_f64() - tr.duration.as_f64());
                }
                // ネスト・マルチカメラの中の切れ目（素材の時刻が飛ぶので、音声はそこで読み直す）
                if let ClipSource::Sequence { timeline_id, .. } = &c.source {
                    if let Some(inner) = self.nested(timeline_id) {
                        let (a, b) = (c.source_in.as_f64(), c.source_end().as_f64());
                        for x in inner.boundaries().into_iter().filter(|x| *x > a && *x < b) {
                            v.push(c.timeline_time_f64(x));
                        }
                        // 音声トラックのマルチカメラ: 映像のクリップのアングルの切り替わり（音声だけずらしたときは、ずれた位置）
                        if t.kind == TrackKind::Audio {
                            for vc in self.seq.tracks.iter().filter(|t| t.kind == TrackKind::Video).flat_map(|t| t.clips.iter()) {
                                if matches!(&vc.source, ClipSource::Sequence { timeline_id: s, angle_id: Some(_), .. } if s == timeline_id) {
                                    for x in [vc.source_in.as_f64(), vc.source_end().as_f64()].into_iter().filter(|x| *x > a && *x < b) {
                                        v.push(c.timeline_time_f64(x));
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        v.retain(|x| *x >= 0.0);
        v.sort_by(|a, b| a.total_cmp(b));
        v.dedup();
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lemonteavideo_core::command::{Command, Editor, NewAngle, TransitionEdge};
    use lemonteavideo_core::*;

    fn info() -> MediaInfo {
        MediaInfo { video_tracks: Vec::new(),
            duration: Rational::integer(100),
            video: Some(VideoInfo {
                stream_index: 0,
                audio_streams: Vec::new(),
                codec: "hevc".into(),
                width: 640,
                height: 360,
                frame_rate: Rational::integer(60),
                pix_fmt: "yuv420p".into(),
                vfr_suspected: false,
                alpha: None,
                still: false,
                color_space: None, scan: None, sample_aspect: None, hdr: None,
                vr: Default::default(), turn: Default::default(), fill: None,
            }),
            audio: vec![AudioInfo { stream_index: 1, codec: "aac".into(), channels: 2, sample_rate: 48000, title: None }],
        }
    }

    /// 速度を変えたクリップは 頭 + 経過 × 速度 の素材のフレーム、静止画（間に入れたもの）はずっと止めた時刻のフレーム。
    /// 速度を変えた音声のクリップは速度付きで鳴る
    #[test]
    fn speed_and_freeze_frames() {
        use lemonteavideo_core::command::FreezePlacement;
        let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
        let m = ed.apply(Command::AddMedia { path: "a".into(), info: Some(info()), proxy: None, fingerprint: None }).unwrap().created[0].clone();
        let seq = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: None }).unwrap().created[0].clone();
        let vt = ed.apply(Command::AddTrack { timeline_id: seq.clone(), kind: TrackKind::Video, name: "V1".into() }).unwrap().created[0].clone();
        let at = ed.apply(Command::AddTrack { timeline_id: seq.clone(), kind: TrackKind::Audio, name: "A1".into() }).unwrap().created[0].clone();
        let src = ClipSource::Media { media_id: m.clone(), stream_index: None };
        let r = Rational::integer;
        let v = ed.apply(Command::AddClip { timeline_id: seq.clone(), track_id: vt, source: src.clone(), start: r(0), source_in: r(10), duration: r(10), link: Some("L".into()) }).unwrap().created[0].clone();
        let a = ed.apply(Command::AddClip { timeline_id: seq.clone(), track_id: at, source: src, start: r(0), source_in: r(10), duration: r(10), link: Some("L".into()) }).unwrap().created[0].clone();
        ed.apply(Command::SetClipSpeed { timeline_id: seq.clone(), clip_ids: vec![v.clone(), a], speed: r(2), change_pitch: true, ripple: false, keep_duration: false, linked: true }).unwrap();
        let time = |ed: &Editor, t: f64| TimelineView::new(&ed.project, &seq).unwrap().video_at(t).map(|x| x.1);
        assert_eq!(time(&ed, 1.5), Some(13.0));
        let au = TimelineView::new(&ed.project, &seq).unwrap().audio_at(1.5);
        assert_eq!(au.len(), 1);
        assert!((au[0].media_time - 13.0).abs() < 1e-9 && au[0].speed == 2.0 && au[0].change_pitch);
        ed.apply(Command::InsertFreezeFrame { timeline_id: seq.clone(), clip_id: v, at: r(2), duration: r(3), placement: FreezePlacement::Insert }).unwrap();
        for t in [2.0, 3.5, 4.9] {
            assert_eq!(time(&ed, t), Some(14.0));
            // 静止画の間は音もない（後ろへずれた）
            assert!(TimelineView::new(&ed.project, &seq).unwrap().audio_at(t).is_empty());
        }
        assert_eq!(time(&ed, 5.5), Some(15.0));
    }

    /// 逆再生のクリップは素材の範囲を後ろから読む（頭で範囲の最後、終わりの 1 コマ前で頭）。分割しても同じフレーム
    #[test]
    fn reverse_reads_backwards() {
        let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
        let m = ed.apply(Command::AddMedia { path: "a".into(), info: Some(info()), proxy: None, fingerprint: None }).unwrap().created[0].clone();
        let seq = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: None }).unwrap().created[0].clone();
        let vt = ed.apply(Command::AddTrack { timeline_id: seq.clone(), kind: TrackKind::Video, name: "V1".into() }).unwrap().created[0].clone();
        let src = ClipSource::Media { media_id: m, stream_index: None };
        let r = Rational::integer;
        let v = ed.apply(Command::AddClip { timeline_id: seq.clone(), track_id: vt, source: src, start: r(0), source_in: r(10), duration: r(4), link: None }).unwrap().created[0].clone();
        ed.apply(Command::SetClipReverse { timeline_id: seq.clone(), clip_ids: vec![v.clone()], reverse: true }).unwrap();
        let time = |ed: &Editor, t: f64| TimelineView::new(&ed.project, &seq).unwrap().video_at(t).map(|x| x.1).unwrap();
        let f = 1.0 / 60.0; // 頭は範囲の最後のフレーム
        assert!((time(&ed, 0.0) - (14.0 - f)).abs() < 1e-3);
        assert!((time(&ed, 1.0) - (13.0 - f)).abs() < 1e-3);
        assert!((time(&ed, 4.0 - f) - 10.0).abs() < 1e-3);
        let before: Vec<f64> = (0..40).map(|i| time(&ed, i as f64 * 0.1)).collect();
        ed.apply(Command::SplitClip { timeline_id: seq.clone(), clip_id: v, at: r(1) }).unwrap();
        for (i, b) in before.iter().enumerate() {
            assert!((time(&ed, i as f64 * 0.1) - b).abs() < 1e-3, "{i}");
        }
    }

    /// サンプル単位で置いた音声クリップは、ちょうどそのサンプルから鳴る（素材の頭から）。f64 の 1µs への丸めで頭がずれない
    #[test]
    fn audio_at_sample_is_exact() {
        let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
        let m = ed.apply(Command::AddMedia { path: "a".into(), info: Some(info()), proxy: None, fingerprint: None }).unwrap().created[0].clone();
        let seq = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: None }).unwrap().created[0].clone();
        let at = ed.apply(Command::AddTrack { timeline_id: seq.clone(), kind: TrackKind::Audio, name: "A1".into() }).unwrap().created[0].clone();
        // 1 秒 + 5 サンプル (5/48000 = 104.1666µs は 1µs に丸めると 104µs で、頭より前になる)
        let start = Rational::integer(1) + Rational::new(5, 48000);
        let src = ClipSource::Media { media_id: m.clone(), stream_index: None };
        ed.apply(Command::AddClip { timeline_id: seq.clone(), track_id: at, source: src, start, source_in: Rational::integer(2), duration: Rational::integer(3), link: None }).unwrap();
        let v = TimelineView::new(&ed.project, &seq).unwrap();
        assert!(v.audio_at_sample(48004, 48000).is_empty());
        let a = v.audio_at_sample(48005, 48000);
        assert_eq!(a.len(), 1);
        assert_eq!(a[0].media_time, 2.0);
        let b = v.audio_at_sample(48006, 48000);
        assert!((b[0].media_time - (2.0 + 1.0 / 48000.0)).abs() < 1e-12);
        // 終わり (4 秒 + 5 サンプル) の手前のサンプルまで
        assert_eq!(v.audio_at_sample(4 * 48000 + 4, 48000).len(), 1);
        assert!(v.audio_at_sample(4 * 48000 + 5, 48000).is_empty());
    }

    /// VR の切り出し: 素材を、タイムラインの大きさの画面に写したものになる。向きはその時刻のキーフレームの値。位置・大きさ・エフェクトは
    /// 写した画面に掛かり、手ブレ補正は掛からない。マルチカメラの中のクリップでも、外のクリップでも効く
    #[test]
    fn vr_clip_is_a_screen() {
        use lemonteavideo_core::keyframe::{Keyframe, Param};
        use lemonteavideo_core::vr::{Vr, VrView};
        let hd = SequenceSettings { width: 1920, height: 1080, edit_extended: true, ..Default::default() };
        let mut ed = Editor::new(Project::new("t", hd.clone()));
        let m = ed.apply(Command::AddMedia { path: "a".into(), info: Some(info()), proxy: None, fingerprint: None }).unwrap().created[0].clone();
        let na = |yaw: Option<f64>| NewAngle { media_id: m.clone(), name: None, offset: Rational::ZERO, vr: yaw.map(|yaw| VrView { yaw, ..VrView::front(Vr::Full) }) };
        let mc = ed.apply(Command::CreateMulticam { name: "mc".into(), angles: vec![na(Some(0.0)), na(Some(120.0)), na(None)], settings: Some(hd) }).unwrap().created[0].clone();
        let o = ed.apply(Command::CreateMulticamTimeline { name: "e".into(), multicam_id: mc.clone(), audio_mode: Default::default() }).unwrap();
        let (seq, vt) = (o.created[0].clone(), o.created[1].clone());
        let an: Vec<String> = ed.project.sequence(&mc).unwrap().angles().iter().map(|a| a.id.clone()).collect();
        for (t, a) in [(20, 1), (40, 2)] {
            ed.apply(Command::SwitchAngleAt { timeline_id: seq.clone(), track_id: vt.clone(), at: Rational::integer(t), angle_id: an[a].clone() }).unwrap();
        }
        // いちばん中の VR の画面: (素材の鍵, 時刻, 向き, 画面の大きさ)
        fn screen(l: &Layer) -> Option<(String, f64, VrView, (u32, u32))> {
            let LayerContent::Nested { frames, width, height } = &l.content else { return None };
            let inner = &frames[0].layers[0];
            match &inner.content {
                LayerContent::Vr { inner: c, view, .. } => match &**c {
                    LayerContent::Media { media_id, time, .. } => Some((media_id.clone(), *time, *view, (*width, *height))),
                    other => panic!("{other:?}"),
                },
                _ => screen(inner),
            }
        }
        let at = |ed: &Editor, t: f64| TimelineView::new(&ed.project, &seq).unwrap().frame_at(t);
        let key = lemonteavideo_core::vr_key(&m);
        let (k, t, v, size) = screen(&at(&ed, 10.0)[0].layers[0]).expect("1 台目");
        assert_eq!((k.as_str(), t, v.yaw, size), (key.as_str(), 10.0, 0.0, (1920, 1080)));
        assert_eq!(screen(&at(&ed, 30.0)[0].layers[0]).map(|s| (s.1, s.2.yaw)), Some((30.0, 120.0)));
        // 切り出さないアングルは、素材のまま
        assert!(matches!(&at(&ed, 50.0)[0].layers[0].content, LayerContent::Media { media_id, .. } if *media_id == m));
        assert_eq!(frame_media_ids(&at(&ed, 10.0)), [key.clone()]);
        assert_eq!(crate::media_path(&ed.project, &key, false), Some("a".into()));
        // 中のクリップの向きを、キーフレームで動かす
        let inner = ed.project.sequence(&mc).unwrap().tracks[0].clips[0].id.clone();
        let keys = vec![Keyframe::new(Rational::ZERO, 0.0), Keyframe::new(Rational::integer(20), 90.0)];
        ed.apply(Command::SetClipKeyframes { timeline_id: mc.clone(), clip_id: inner, param: Param::VrYaw, keyframes: keys }).unwrap();
        assert_eq!(screen(&at(&ed, 10.0)[0].layers[0]).map(|s| s.2.yaw), Some(45.0));
        // 外のクリップで切り出す: 中のアングル (ここでは素材のまま) を写し、変形は写した画面に掛かる。手ブレ補正は掛からない
        let c = ed.project.sequence(&seq).unwrap().tracks[0].clips[2].id.clone();
        ed.apply(Command::SetClipVr { timeline_id: seq.clone(), clip_id: c.clone(), vr: Some(VrView { pitch: 10.0, ..VrView::front(Vr::Full) }) }).unwrap();
        ed.apply(Command::SetClipStabilize { timeline_id: seq.clone(), clip_id: c.clone(), stabilize: Some(Default::default()) }).unwrap();
        ed.apply(Command::SetClipTransform { timeline_id: seq.clone(), clip_id: c, transform: Some(Transform { x: 100.0, y: 0.0, scale: 0.5, rotation_deg: 0.0, opacity: 1.0, aspect_x: 1.0, aspect_y: 1.0 }) }).unwrap();
        let f = at(&ed, 50.0);
        let l = &f[0].layers[0];
        assert_eq!(screen(l).map(|s| (s.0, s.2.pitch, s.3)), Some((key, 10.0, (1920, 1080))));
        assert_eq!(l.transform.as_ref().map(|t| (t.x, t.scale)), Some((100.0, 0.5)));
    }

    /// VR のタイムライン: VR の素材はそのまま（種類・大きさが違えば貼り直す）、ほかは空間に浮かぶ画面。拡大は枠に収めた大きさが基準
    #[test]
    fn vr_timeline_layers() {
        use crate::sphere::Map;
        use lemonteavideo_core::vr::{Vr, VrView};
        let mut ed = Editor::new(Project::new("t", SequenceSettings { width: 640, height: 360, vr: Vr::HalfLeftRight, color_extended: true, ..Default::default() }));
        let add = |ed: &mut Editor, w: u32, h: u32, vr: Option<Vr>| {
            let mut i = info();
            (i.video.as_mut().unwrap().width, i.video.as_mut().unwrap().height) = (w, h);
            let m = ed.apply(Command::AddMedia { path: "a".into(), info: Some(i), proxy: None, fingerprint: None }).unwrap().created[0].clone();
            if vr.is_some() {
                ed.apply(Command::SetMediaVr { media_id: m.clone(), vr }).unwrap();
            }
            m
        };
        let (own, other, wide, flat) = (add(&mut ed, 640, 360, Some(Vr::HalfLeftRight)), add(&mut ed, 640, 360, Some(Vr::Full)), add(&mut ed, 800, 400, Some(Vr::HalfLeftRight)), add(&mut ed, 1920, 1080, None));
        let s = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: None }).unwrap().created[0].clone();
        let t = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Video, name: "V".into() }).unwrap().created[0].clone();
        let mut at = 0;
        let mut put = |ed: &mut Editor, source: ClipSource| {
            at += 10;
            ed.apply(Command::AddClip { timeline_id: s.clone(), track_id: t.clone(), source, start: Rational::integer(at - 10), source_in: Rational::ZERO, duration: Rational::integer(10), link: None }).unwrap().created[0].clone()
        };
        let media = |id: &String| ClipSource::Media { media_id: id.clone(), stream_index: None };
        let c: Vec<String> = [media(&own), media(&other), media(&wide), media(&flat), ClipSource::Text { text: "a".into(), style: Default::default() }].into_iter().map(|x| put(&mut ed, x)).collect();
        let one = |ed: &Editor, t: f64| {
            let f = TimelineView::new(&ed.project, &s).unwrap().frame_at(t);
            assert_eq!(f[0].layers.len(), 1);
            f[0].layers[0].clone()
        };
        // 貼り直す・置くもの: (貼り方, 向き, 中の 1 枚)
        let sphere = |l: &Layer| -> Option<(Map, VrView, Option<Layer>)> {
            let c = match &l.content {
                LayerContent::Nested { frames, .. } => &frames[0].layers[0].content,
                c => c,
            };
            let LayerContent::Sphere { inner, map, view, onto, .. } = c else { return None };
            assert_eq!(*onto, Vr::HalfLeftRight);
            Some((*map, *view, if let LayerContent::Nested { frames, .. } = &**inner { Some(frames[0].layers[0].clone()) } else { None }))
        };
        assert!(matches!(one(&ed, 5.0).content, LayerContent::Media { .. }));
        for (t, kind) in [(15.0, Vr::Full), (25.0, Vr::HalfLeftRight)] {
            let l = one(&ed, t);
            let (map, view, _) = sphere(&l).unwrap();
            assert_eq!((map, view), (Map::Globe, VrView::front(kind)));
            assert!(l.transform.is_none_or(|t| t.scale == 1.0));
        }
        let (map, view, inner) = sphere(&one(&ed, 35.0)).unwrap();
        let inner = inner.unwrap();
        assert_eq!((map, view), (Map::Screen { canvas: 640, ipd: 64.0 }, VrView::screen()));
        assert!(inner.transform.is_none() && matches!(inner.content, LayerContent::Media { native: 3.0, .. }) && inner.weight == 1.0, "{inner:?}");
        assert!(matches!(sphere(&one(&ed, 45.0)).unwrap().2.unwrap().content, LayerContent::Text { .. }));
        // 枠からはみ出す大きさなら、広い範囲で合成する。置き方・フェードは外側に
        ed.apply(Command::SetClipTransform { timeline_id: s.clone(), clip_id: c[3].clone(), transform: Some(Transform { x: 0.0, y: 0.0, scale: 1.8, rotation_deg: 0.0, opacity: 0.5, aspect_x: 1.0, aspect_y: 1.0 }) }).unwrap();
        ed.apply(Command::SetClipVr { timeline_id: s.clone(), clip_id: c[3].clone(), vr: Some(VrView { yaw: 40.0, distance: 1.0, ..VrView::screen() }) }).unwrap();
        ed.apply(Command::SetClipTransition { timeline_id: s.clone(), clip_id: c[4].clone(), edge: TransitionEdge::Out, audio: false, transition: Some(Transition { kind: TransitionKind::DipToBlack, duration: Rational::integer(2) }) }).unwrap();
        let (_, view, inner) = sphere(&one(&ed, 35.0)).unwrap();
        let inner = inner.unwrap();
        assert!(view.yaw == 40.0 && inner.transform.as_ref().is_some_and(|t| (t.scale - 0.9).abs() < 1e-9 && t.opacity == 0.5) && matches!(inner.content, LayerContent::Media { native: 1.5, .. }), "{view:?} {inner:?}");
        let f = TimelineView::new(&ed.project, &s).unwrap().frame_at(49.0);
        assert!(f[0].layers.len() == 2 && f[0].layers.iter().all(|l| sphere(l).is_some_and(|x| x.0 == Map::Screen { canvas: 640, ipd: 64.0 })) && (f[0].layers.iter().map(|l| l.weight).sum::<f32>() - 1.0).abs() < 1e-6, "{:?}", f[0].layers);
        // 下の映像を読む文字は、貼ったあとの絵に付ける（枠の中には、読む下の絵がない）
        let below = lemonteavideo_core::effects::VideoEffect::new(lemonteavideo_core::effects::EffectKind::TextBackdrop, 1);
        ed.apply(Command::SetClipEffects { timeline_id: s.clone(), clip_id: c[4].clone(), effects: vec![below] }).unwrap();
        let l = one(&ed, 45.0);
        assert!(l.fx.len() == 1 && sphere(&l).unwrap().2.unwrap().fx.is_empty(), "{l:?}");
        // 正面を直した VR の素材。タイムラインを普通に戻すと、平らな絵の置き方は効かない
        ed.apply(Command::SetClipVr { timeline_id: s.clone(), clip_id: c[0].clone(), vr: Some(VrView { yaw: 10.0, ..VrView::front(Vr::Full) }) }).unwrap();
        assert_eq!(sphere(&one(&ed, 5.0)).map(|x| (x.0, x.1.kind, x.1.yaw)), Some((Map::Globe, Vr::HalfLeftRight, 10.0)));
        let st = SequenceSettings { vr: Vr::Flat, ..ed.project.sequences[0].settings.clone() };
        ed.apply(Command::SetTimelineSettings { timeline_id: s.clone(), settings: st, adjust: None }).unwrap();
        assert!(matches!(one(&ed, 35.0).content, LayerContent::Media { native: 3.0, .. }) && matches!(one(&ed, 45.0).content, LayerContent::Text { .. }));
        assert!(matches!(&one(&ed, 5.0).content, LayerContent::Nested { frames, .. } if matches!(frames[0].layers[0].content, LayerContent::Vr { .. })));
    }

    #[test]
    fn multicam_eval() {
        let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
        let m1 = ed.apply(Command::AddMedia { path: "a".into(), info: Some(info()), proxy: None, fingerprint: None }).unwrap().created[0].clone();
        let m2 = ed.apply(Command::AddMedia { path: "b".into(), info: Some(info()), proxy: None, fingerprint: None }).unwrap().created[0].clone();
        let mc = ed
            .apply(Command::CreateMulticam {
                name: "mc".into(),
                angles: vec![
                    NewAngle { media_id: m1.clone(), name: None, offset: Rational::integer(0), vr: None },
                    NewAngle { media_id: m2.clone(), name: None, offset: Rational::integer(5), vr: None },
                ],
                settings: None,
            })
            .unwrap()
            .created[0]
            .clone();
        let o = ed.apply(Command::CreateMulticamTimeline { name: "e".into(), multicam_id: mc.clone(), audio_mode: MulticamAudioMode::FollowVideo }).unwrap();
        let (seq, vt) = (o.created[0].clone(), o.created[1].clone());
        let a2 = ed.project.sequence(&mc).unwrap().angles()[1].id.clone();
        ed.apply(Command::SwitchAngleAt { timeline_id: seq.clone(), track_id: vt.clone(), at: Rational::integer(20), angle_id: a2 }).unwrap();
        let v = TimelineView::new(&ed.project, &seq).unwrap();
        assert_eq!(v.video_at(10.0), Some((m1.clone(), 10.0)));
        // アングル2はネスト時刻 5 秒から始まる → タイムライン 30 秒はメディア 25 秒
        assert_eq!(v.video_at(30.0), Some((m2.clone(), 25.0)));
        let a = v.audio_at(30.0);
        assert_eq!(a.len(), 1);
        assert_eq!(a[0].media_id, m2);
        assert!(v.boundaries().contains(&20.0));

        // 40〜50 秒だけ、映像はアングル2のまま音声をアングル1に（音声は音声トラックのグループのクリップで変える）
        let a1 = ed.project.sequence(&mc).unwrap().angles()[0].id.clone();
        let at = ed.project.sequence(&seq).unwrap().tracks[1].id.clone();
        ed.apply(Command::SetMulticamAudioRange { timeline_id: seq.clone(), track_id: at, start: Rational::integer(40), end: Some(Rational::integer(50)), audio_mode: MulticamAudioMode::Angle(a1) }).unwrap();
        let v = TimelineView::new(&ed.project, &seq).unwrap();
        assert_eq!(v.video_at(45.0), Some((m2.clone(), 40.0)));
        let a = v.audio_at(45.0);
        assert_eq!(a.len(), 1);
        assert_eq!((a[0].media_id.as_str(), a[0].media_time), (m1.as_str(), 45.0));
        assert_eq!(v.audio_at(55.0)[0].media_id, m2);

        // 途中からの同期位置: アングル2のクリップを 60 秒で分割し、後ろだけ +2 秒（素材の時刻が 2 秒戻る）
        let a2 = ed.project.sequence(&mc).unwrap().angles()[1].id.clone();
        let cid = ed.project.sequence(&mc).unwrap().angle_at(&a2, Rational::integer(60)).unwrap().clip_id;
        ed.apply(Command::SplitClip { timeline_id: mc.clone(), clip_id: cid, at: Rational::integer(60) }).unwrap();
        ed.apply(Command::SetAngleOffsetAt { timeline_id: mc.clone(), angle_id: a2.clone(), at: Rational::integer(61), offset: Rational::integer(7) }).unwrap();
        let v = TimelineView::new(&ed.project, &seq).unwrap();
        assert_eq!(v.video_at(59.0), Some((m2.clone(), 54.0)));
        assert_eq!(v.video_at(61.0), Some((m2.clone(), 54.0)));
        assert_eq!(v.audio_at(61.0)[0].media_time, 54.0);
        assert!(v.boundaries().contains(&60.0), "音声を読み直す切れ目");
        // クリップの頭はそのまま（中の素材だけずれる）。素材の終わりまで使っている最後のクリップの終わりは、素材の終わりに付いて動く
        assert_eq!(ed.project.sequence_duration(ed.project.sequence(&mc).unwrap()), Rational::integer(107));
        // つなげ直すと元の同期位置（5 秒）に戻る
        let right = ed.project.sequence(&mc).unwrap().angle_at(&a2, Rational::integer(61)).unwrap().clip_id;
        ed.apply(Command::JoinClips { timeline_id: mc.clone(), clip_id: right }).unwrap();
        let s = ed.project.sequence(&mc).unwrap();
        assert_eq!(s.angle_offset_at(&a2, Rational::integer(61)), Some(Rational::integer(5)));
        assert_eq!(s.track(&a2).unwrap().clips.len(), 1);
    }

    /// マルチカメラのシーケンスそのものを再生すると、アングルの音声（ミックスに含めるもの）が鳴る
    #[test]
    fn multicam_sequence_plays_angle_audio() {
        let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
        let m1 = ed.apply(Command::AddMedia { path: "a".into(), info: Some(info()), proxy: None, fingerprint: None }).unwrap().created[0].clone();
        let m2 = ed.apply(Command::AddMedia { path: "b".into(), info: Some(info()), proxy: None, fingerprint: None }).unwrap().created[0].clone();
        let mc = ed
            .apply(Command::CreateMulticam {
                name: "mc".into(),
                angles: vec![NewAngle { media_id: m1.clone(), name: None, offset: Rational::integer(0), vr: None }, NewAngle { media_id: m2.clone(), name: None, offset: Rational::integer(5), vr: None }],
                settings: None,
            })
            .unwrap()
            .created[0]
            .clone();
        // 作成直後は最初の動画のアングルの音声だけ
        let v = TimelineView::new(&ed.project, &mc).unwrap();
        assert_eq!(v.audio_at(10.0).iter().map(|x| (x.media_id.as_str(), x.media_time)).collect::<Vec<_>>(), vec![(m1.as_str(), 10.0)]);
        // 2 つ目のアングルもミックスに含める
        let a = ed.project.sequence(&mc).unwrap().angles();
        let mut au = a[1].audio.clone();
        au.enabled = true;
        ed.apply(Command::SetAngleAudio { timeline_id: mc.clone(), angle_id: a[1].id.clone(), audio: au }).unwrap();
        let v = TimelineView::new(&ed.project, &mc).unwrap();
        let a = v.audio_at(10.0);
        assert_eq!(a.iter().map(|x| (x.media_id.as_str(), x.media_time)).collect::<Vec<_>>(), vec![(m1.as_str(), 10.0), (m2.as_str(), 5.0)]);
        // 2 つ目のアングルを「ミックスに含めない」に戻し、1 つ目は映像だけ非表示（音声は鳴る）
        let a = ed.project.sequence(&mc).unwrap().angles();
        let mut au = a[1].audio.clone();
        au.enabled = false;
        ed.apply(Command::SetAngleAudio { timeline_id: mc.clone(), angle_id: a[1].id.clone(), audio: au }).unwrap();
        ed.apply(Command::SetTrack { timeline_id: mc.clone(), track_id: a[0].id.clone(), name: None, muted: Some(true), gain_db: None }).unwrap();
        let v = TimelineView::new(&ed.project, &mc).unwrap();
        assert_eq!(v.audio_at(10.0).iter().map(|x| x.media_id.as_str()).collect::<Vec<_>>(), vec![m1.as_str()]);
    }

    /// 音声が複数あるアングル（ボイスとワールドなど）: 1 つのアングルの音声では、ミックスに入れた音声トラックだけ鳴る。
    /// 全部オフ（アングルの「音声」がオフ）なら全部鳴る
    #[test]
    fn multicam_follow_angle_respects_track_mute() {
        let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
        let mut two = info();
        two.audio.push(AudioInfo { stream_index: 2, codec: "aac".into(), channels: 2, sample_rate: 48000, title: None });
        let m1 = ed.apply(Command::AddMedia { path: "a".into(), info: Some(info()), proxy: None, fingerprint: None }).unwrap().created[0].clone();
        let m2 = ed.apply(Command::AddMedia { path: "b".into(), info: Some(two), proxy: None, fingerprint: None }).unwrap().created[0].clone();
        let na = |m: &String| NewAngle { media_id: m.clone(), name: None, offset: Rational::ZERO, vr: None };
        let mc = ed.apply(Command::CreateMulticam { name: "mc".into(), angles: vec![na(&m1), na(&m2)], settings: None }).unwrap().created[0].clone();
        let a2 = ed.project.sequence(&mc).unwrap().angles()[1].id.clone();
        let seq = ed.apply(Command::CreateMulticamTimeline { name: "e".into(), multicam_id: mc.clone(), audio_mode: MulticamAudioMode::Angle(a2.clone()) }).unwrap().created[0].clone();
        let heard = |ed: &Editor| TimelineView::new(&ed.project, &seq).unwrap().audio_at(10.0).into_iter().map(|x| (x.media_id, x.stream_index)).collect::<Vec<_>>();
        // アングル 2 はミックスに入っていない（全部オフ）→ 全部鳴る
        assert_eq!(heard(&ed), vec![(m2.clone(), Some(1)), (m2.clone(), Some(2))]);
        // 2 本目（ワールド）だけオン → 2 本目だけ
        let t2 = ed.project.sequence(&mc).unwrap().angle_audio_tracks(&a2).nth(1).unwrap().id.clone();
        ed.apply(Command::SetTrack { timeline_id: mc.clone(), track_id: t2, name: None, muted: Some(false), gain_db: None }).unwrap();
        assert_eq!(heard(&ed), vec![(m2.clone(), Some(2))]);
    }

    /// マルチカメラのアングルの音声（組の音声トラック）: 音声だけずらす・フェード・切る、音声だけのアングル、
    /// 同期位置を変えたときに映像と音声が一緒に動くこと
    #[test]
    fn angle_starting_inside_first_frame() {
        let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
        let add = |ed: &mut Editor, p: &str| ed.apply(Command::AddMedia { path: p.into(), info: Some(info()), proxy: None, fingerprint: None }).unwrap().created[0].clone();
        let (m1, m2) = (add(&mut ed, "a"), add(&mut ed, "b"));
        // 音声の同期で、1 台目が 1/48000 秒だけ後ろ
        let na = |m: &String, o: Rational| NewAngle { media_id: m.clone(), name: None, offset: o, vr: None };
        let mc = ed.apply(Command::CreateMulticam { name: "mc".into(), angles: vec![na(&m1, Rational::new(1, 48000)), na(&m2, Rational::ZERO)], settings: None }).unwrap().created[0].clone();
        let a1 = ed.project.sequence(&mc).unwrap().angles()[0].id.clone();
        let seq = ed.apply(Command::CreateMulticamTimeline { name: "e".into(), multicam_id: mc.clone(), audio_mode: MulticamAudioMode::Angle(a1) }).unwrap().created[0].clone();
        let v = TimelineView::new(&ed.project, &seq).unwrap();
        assert_eq!(v.video_at(0.0), Some((m1.clone(), 0.0)));
        // 1 フレームより後ろに始まるアングルは、それまで何も映らない
        let mc = ed.apply(Command::CreateMulticam { name: "mc2".into(), angles: vec![na(&m1, Rational::integer(1)), na(&m2, Rational::ZERO)], settings: None }).unwrap().created[0].clone();
        let a1 = ed.project.sequence(&mc).unwrap().angles()[0].id.clone();
        let seq = ed.apply(Command::CreateMulticamTimeline { name: "e2".into(), multicam_id: mc, audio_mode: MulticamAudioMode::Angle(a1) }).unwrap().created[0].clone();
        assert_eq!(TimelineView::new(&ed.project, &seq).unwrap().video_at(0.5), None);
    }

    #[test]
    fn multicam_angle_audio_tracks() {
        let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
        let add = |ed: &mut Editor, p: &str, inf: MediaInfo| ed.apply(Command::AddMedia { path: p.into(), info: Some(inf), proxy: None, fingerprint: None }).unwrap().created[0].clone();
        let m1 = add(&mut ed, "a", info());
        let m2 = add(&mut ed, "b", info());
        let mut ao = info();
        ao.video = None;
        let m3 = add(&mut ed, "c", ao);
        let na = |m: &String, o: i64| NewAngle { media_id: m.clone(), name: None, offset: Rational::integer(o), vr: None };
        let mc = ed.apply(Command::CreateMulticam { name: "mc".into(), angles: vec![na(&m1, 0), na(&m2, 0), na(&m3, 2)], settings: None }).unwrap().created[0].clone();
        let a = ed.project.sequence(&mc).unwrap().angles();
        assert_eq!(a.iter().map(|x| (x.has_video, x.audio.enabled)).collect::<Vec<_>>(), vec![(true, true), (true, false), (false, false)]);
        let (a1, a2, a3) = (a[0].id.clone(), a[1].id.clone(), a[2].id.clone());
        let (at1, at2) = (a[0].audio_track.clone().unwrap(), a[1].audio_track.clone().unwrap());
        assert_eq!(a[2].audio_track.as_deref(), Some(a3.as_str()));
        let o = ed.apply(Command::CreateMulticamTimeline { name: "e".into(), multicam_id: mc.clone(), audio_mode: MulticamAudioMode::Angle(a1.clone()) }).unwrap();
        let seq = o.created[0].clone();
        let outer_audio = ed.project.sequence(&seq).unwrap().tracks[1].clips[0].id.clone();
        let heard = |ed: &Editor, t: f64| TimelineView::new(&ed.project, &seq).unwrap().audio_at(t).into_iter().map(|x| (x.media_id, x.media_time)).collect::<Vec<_>>();
        assert_eq!(heard(&ed, 10.0), vec![(m1.clone(), 10.0)]);

        // 音声だけ 0.5 秒後ろへ（マルチカメラの中の音声のクリップを動かす。GUI ではリンクを外して動かす）
        let ac = ed.project.sequence(&mc).unwrap().track(&at1).unwrap().clips[0].id.clone();
        ed.apply(Command::MoveClip { timeline_id: mc.clone(), clip_id: ac.clone(), start: Rational::new(1, 2), track_id: None }).unwrap();
        assert_eq!(heard(&ed, 10.0), vec![(m1.clone(), 9.5)]);
        assert_eq!(TimelineView::new(&ed.project, &seq).unwrap().video_at(10.0), Some((m1.clone(), 10.0)));
        // 同期位置を変えると、映像と音声が同じだけ動く（音声のずれ 0.5 秒は保つ）
        ed.apply(Command::SetAngleOffset { timeline_id: mc.clone(), angle_id: a1.clone(), offset: Rational::integer(1) }).unwrap();
        let s = ed.project.sequence(&mc).unwrap();
        assert_eq!(s.angle_offset(&a1, Rational::integer(10)), Rational::integer(1));
        assert_eq!(s.angle_audio_offset_at(&a1, Rational::integer(10)), Some(Rational::new(3, 2)));
        // 中の音声のクリップのフェードイン（頭 2 秒。クリップは 1.5 秒から → 2.5 秒で半分）
        ed.apply(Command::SetClipTransition { timeline_id: mc.clone(), clip_id: ac.clone(), edge: TransitionEdge::In, audio: true, transition: Some(Transition { kind: TransitionKind::ConstantGain, duration: Rational::integer(2) }) }).unwrap();
        let g = TimelineView::new(&ed.project, &seq).unwrap().audio_at(2.5)[0].gain;
        assert!((g - 0.5).abs() < 1e-3, "{g}");
        // 音声だけ切る: 20 秒で分けて後ろを消すと、20 秒から先はアングル 1 の音がない（映像はある）
        let right = ed.apply(Command::SplitClip { timeline_id: mc.clone(), clip_id: ac.clone(), at: Rational::integer(20) }).unwrap().created[0].clone();
        ed.apply(Command::DeleteClip { timeline_id: mc.clone(), clip_id: right }).unwrap();
        assert!(heard(&ed, 25.0).is_empty());
        assert!(TimelineView::new(&ed.project, &seq).unwrap().video_at(25.0).is_some());

        // 音声だけのアングル: 映像には使えないが、音声には使える
        ed.apply(Command::SetClipAudioMode { timeline_id: seq.clone(), clip_id: outer_audio.clone(), audio_mode: MulticamAudioMode::Angle(a3.clone()) }).unwrap();
        assert_eq!(heard(&ed, 10.0), vec![(m3.clone(), 8.0)]);
        // ミックス: 「音声」が有効なアングル（1 と、有効にした音声だけのアングル）
        let mut au = ed.project.sequence(&mc).unwrap().angle(&a3).unwrap().audio;
        au.enabled = true;
        ed.apply(Command::SetAngleAudio { timeline_id: mc.clone(), angle_id: a3.clone(), audio: au }).unwrap();
        ed.apply(Command::SetClipAudioMode { timeline_id: seq.clone(), clip_id: outer_audio.clone(), audio_mode: MulticamAudioMode::Mixed }).unwrap();
        assert_eq!(heard(&ed, 10.0), vec![(m1.clone(), 8.5), (m3.clone(), 8.0)]);

        // 途中からの同期位置: アングル 2 の映像を 30 秒で分け、後ろだけ同期位置 2 秒に → 組の音声も 30 秒で分かれて同じだけずれる
        let vc = ed.project.sequence(&mc).unwrap().angle_at(&a2, Rational::integer(30)).unwrap().clip_id;
        ed.apply(Command::SplitClip { timeline_id: mc.clone(), clip_id: vc, at: Rational::integer(30) }).unwrap();
        ed.apply(Command::SetAngleOffsetAt { timeline_id: mc.clone(), angle_id: a2.clone(), at: Rational::integer(31), offset: Rational::integer(2) }).unwrap();
        let s = ed.project.sequence(&mc).unwrap();
        let t2 = s.track(&at2).unwrap();
        assert_eq!(t2.clips.iter().map(|c| (c.start, c.start - c.source_in)).collect::<Vec<_>>(), vec![(Rational::ZERO, Rational::ZERO), (Rational::integer(30), Rational::integer(2))]);
        assert_eq!(s.angle_audio_offset_at(&a2, Rational::integer(31)), Some(Rational::integer(2)));
        // つなげ直すと、音声も 1 つのクリップに戻る
        let right = s.angle_at(&a2, Rational::integer(31)).unwrap().clip_id;
        ed.apply(Command::JoinClips { timeline_id: mc.clone(), clip_id: right }).unwrap();
        let s = ed.project.sequence(&mc).unwrap();
        assert_eq!(s.track(&a2).unwrap().clips.len(), 1);
        assert_eq!(s.track(&at2).unwrap().clips.len(), 1);
        assert_eq!(s.angle_audio_offset_at(&a2, Rational::integer(31)), Some(Rational::ZERO));
    }

    /// タイムラインのマルチカメラの音声のクリップだけずらすと、音声（アングルの切り替わりも）がそのまま動く。
    /// 空いたところで映像のクリップから元の位置の音は鳴らない
    #[test]
    fn multicam_outer_audio_shift() {
        let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
        let m1 = ed.apply(Command::AddMedia { path: "a".into(), info: Some(info()), proxy: None, fingerprint: None }).unwrap().created[0].clone();
        let m2 = ed.apply(Command::AddMedia { path: "b".into(), info: Some(info()), proxy: None, fingerprint: None }).unwrap().created[0].clone();
        let na = |m: &String| NewAngle { media_id: m.clone(), name: None, offset: Rational::integer(0), vr: None };
        let mc = ed.apply(Command::CreateMulticam { name: "mc".into(), angles: vec![na(&m1), na(&m2)], settings: None }).unwrap().created[0].clone();
        let o = ed.apply(Command::CreateMulticamTimeline { name: "e".into(), multicam_id: mc.clone(), audio_mode: MulticamAudioMode::FollowVideo }).unwrap();
        let (seq, vt) = (o.created[0].clone(), o.created[1].clone());
        let a2 = ed.project.sequence(&mc).unwrap().angles()[1].id.clone();
        ed.apply(Command::SwitchAngleAt { timeline_id: seq.clone(), track_id: vt, at: Rational::integer(20), angle_id: a2 }).unwrap();
        let ac = ed.project.sequence(&seq).unwrap().tracks[1].clips[0].id.clone();
        ed.apply(Command::MoveClip { timeline_id: seq.clone(), clip_id: ac, start: Rational::integer(2), track_id: None }).unwrap();
        let v = TimelineView::new(&ed.project, &seq).unwrap();
        let heard = |t: f64| v.audio_at(t).into_iter().map(|x| (x.media_id, x.media_time)).collect::<Vec<_>>();
        assert!(heard(1.0).is_empty(), "空いたところは鳴らない");
        assert_eq!(heard(10.0), vec![(m1.clone(), 8.0)]);
        // 映像の切り替わり (20 秒) で鳴っていた音は 22 秒に動く
        assert_eq!(heard(21.0), vec![(m1.clone(), 19.0)]);
        assert_eq!(heard(23.0), vec![(m2.clone(), 21.0)]);
        assert!(v.boundaries().contains(&22.0));
        // 映像は動かない
        assert_eq!(v.video_at(21.0), Some((m2.clone(), 21.0)));
        // 最初の映像のクリップ (0〜20 秒) と重ならないところまでずらしても、そこで映像のクリップから音は鳴らない
        let ac = ed.project.sequence(&seq).unwrap().tracks[1].clips[0].id.clone();
        ed.apply(Command::MoveClip { timeline_id: seq.clone(), clip_id: ac, start: Rational::integer(30), track_id: None }).unwrap();
        let v = TimelineView::new(&ed.project, &seq).unwrap();
        assert!(v.audio_at(10.0).is_empty());
        assert_eq!(v.audio_at(35.0).into_iter().map(|x| (x.media_id, x.media_time)).collect::<Vec<_>>(), vec![(m1.clone(), 5.0)]);
    }

    /// 普通のネスト: シーケンスを別のシーケンスに置くと、中身がそのまま合成・再生される
    #[test]
    fn nested_sequence() {
        let (mut ed, seq, vt, m1) = two_clips();
        let ids: Vec<String> = ed.project.sequence(&seq).unwrap().tracks.iter().flat_map(|t| t.clips.iter().map(|c| c.id.clone())).collect();
        let o = ed.apply(Command::GroupClips { timeline_id: seq.clone(), clip_ids: ids, name: "ネスト".into() }).unwrap();
        let (inner, nest_clip) = (o.created[0].clone(), o.created[1].clone());
        let s = ed.project.sequence(&seq).unwrap();
        assert_eq!(s.track(&vt).unwrap().clips.len(), 1);
        assert_eq!(s.track(&vt).unwrap().clips[0].id, nest_clip);
        // 音声トラックにもグループの音声のクリップ（映像とリンク）
        assert_eq!(o.created.len(), 3);
        assert_eq!(s.tracks[1].clips.len(), 1);
        assert_eq!(s.tracks[1].clips[0].link, s.track(&vt).unwrap().clips[0].link);
        assert!(s.tracks[1].clips[0].link.is_some());
        assert_eq!(ed.project.sequence(&inner).unwrap().tracks.len(), 2);
        let v = TimelineView::new(&ed.project, &seq).unwrap();
        // 映像: 中のレイヤー（クロスディゾルブ中の 2 枚）がネストとして 1 枚になる
        let f = v.frame_at(10.0);
        match &f[0].layers[0].content {
            LayerContent::Nested { frames: inner_frames, .. } => assert_eq!(inner_frames[0].layers.len(), 2),
            c => panic!("{c:?}"),
        }
        // 音声: 中の音声トラックの音（2 つのクリップの切れ目でコンスタントパワー）
        let a = v.audio_at(5.0);
        assert_eq!(a.len(), 1);
        assert_eq!((a[0].media_id.as_str(), a[0].media_time), (m1.as_str(), 5.0));
        // 音声トラックのグループのクリップの音量が効く（映像のクリップからは音を出さない）
        ed.apply(Command::SetClipGain { timeline_id: seq.clone(), clip_id: o.created[2].clone(), gain_db: -6.0 }).unwrap();
        let v = TimelineView::new(&ed.project, &seq).unwrap();
        assert!((v.audio_at(5.0)[0].gain - 0.501).abs() < 0.01);
        assert!(v.boundaries().contains(&10.0), "中の切れ目");
        // マルチカメラとして使う: 映像トラック (V1) だけ
        ed.apply(Command::SetClipMulticam { timeline_id: seq.clone(), clip_id: nest_clip.clone(), multicam: true }).unwrap();
        let v = TimelineView::new(&ed.project, &seq).unwrap();
        assert!(matches!(v.frame_at(5.0)[0].layers[0].content, LayerContent::Media { .. }));
        // 使われているシーケンスは削除できない
        assert!(ed.apply(Command::DeleteTimeline { timeline_id: inner.clone() }).is_err());
    }

    /// 2 クリップを並べ、切れ目に 1 秒のクロスディゾルブ + コンスタントパワー
    /// 拡大は素材の解像度が基準: 合成に渡す拡大率は「画面に収めた大きさ」基準に換算される
    #[test]
    fn scale_is_relative_to_source_resolution() {
        let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
        let m = ed.apply(Command::AddMedia { path: "a".into(), info: Some(info()), proxy: None, fingerprint: None }).unwrap().created[0].clone();
        // 640x360 の素材を 320x180 のタイムラインに置く: 100% は画面の 2 倍（中央が切れる）
        let small = SequenceSettings { width: 320, height: 180, ..Default::default() };
        let seq = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: Some(small) }).unwrap().created[0].clone();
        let vt = ed.apply(Command::AddTrack { timeline_id: seq.clone(), kind: TrackKind::Video, name: "V1".into() }).unwrap().created[0].clone();
        let src = ClipSource::Media { media_id: m.clone(), stream_index: None };
        ed.apply(Command::AddClip { timeline_id: seq.clone(), track_id: vt.clone(), source: src, start: Rational::integer(0), source_in: Rational::integer(0), duration: Rational::integer(10), link: None }).unwrap();
        let layer = |ed: &Editor| TimelineView::new(&ed.project, &seq).unwrap().frame_at(1.0)[0].layers[0].clone();
        let l = layer(&ed);
        assert!(matches!(l.content, LayerContent::Media { native, .. } if native == 2.0));
        assert_eq!(l.transform.as_ref().map(|t| (t.x, t.y, t.scale)), Some((0.0, 0.0, 2.0)));
        // 50% で画面に収まる大きさ（合成では 1）
        let c = ed.project.sequence(&seq).unwrap().tracks[0].clips[0].id.clone();
        ed.apply(Command::SetClipTransform { timeline_id: seq.clone(), clip_id: c, transform: Some(Transform { x: 10.0, y: 0.0, scale: 0.5, rotation_deg: 0.0, opacity: 1.0, aspect_x: 1.0, aspect_y: 1.0 }) }).unwrap();
        assert_eq!(layer(&ed).transform.map(|t| (t.x, t.scale)), Some((10.0, 1.0)));
        // 解像度が同じなら変形なしのまま（全画面 1 本の高速経路を通る）
        let same = ed.apply(Command::CreateTimeline { name: "same".into(), settings: Some(SequenceSettings { width: 640, height: 360, ..Default::default() }) }).unwrap().created[0].clone();
        let st = ed.apply(Command::AddTrack { timeline_id: same.clone(), kind: TrackKind::Video, name: "V1".into() }).unwrap().created[0].clone();
        ed.apply(Command::AddClip { timeline_id: same.clone(), track_id: st.clone(), source: ClipSource::Media { media_id: m.clone(), stream_index: None }, start: Rational::integer(0), source_in: Rational::integer(0), duration: Rational::integer(10), link: None }).unwrap();
        let l = TimelineView::new(&ed.project, &same).unwrap().frame_at(1.0)[0].layers[0].clone();
        assert_eq!(l.transform, None);
        // グループ: そのタイムラインの解像度が基準（320x180 のグループを 640x360 に置くと 100% は画面の半分）
        ed.apply(Command::AddClip { timeline_id: same.clone(), track_id: st.clone(), source: ClipSource::Sequence { timeline_id: seq.clone(), angle_id: None, audio_mode: Default::default() }, start: Rational::integer(20), source_in: Rational::integer(0), duration: Rational::integer(5), link: None }).unwrap();
        let l = TimelineView::new(&ed.project, &same).unwrap().frame_at(21.0)[0].layers[0].clone();
        assert!(matches!(l.content, LayerContent::Nested { .. }));
        assert_eq!(l.transform.map(|t| t.scale), Some(0.5));
    }

    /// 編集拡張: キーフレームの値がレイヤー（位置・不透明度・色補正）と音声のゲインに入る
    #[test]
    fn keyframes_reach_layers_and_audio() {
        use lemonteavideo_core::keyframe::Param;
        let st = SequenceSettings { width: 640, height: 360, edit_extended: true, color_extended: true, ..Default::default() };
        let mut ed = Editor::new(Project::new("t", st.clone()));
        let m = ed.apply(Command::AddMedia { path: "a".into(), info: Some(info()), proxy: None, fingerprint: None }).unwrap().created[0].clone();
        let seq = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: Some(st) }).unwrap().created[0].clone();
        let vt = ed.apply(Command::AddTrack { timeline_id: seq.clone(), kind: TrackKind::Video, name: "V1".into() }).unwrap().created[0].clone();
        let at = ed.apply(Command::AddTrack { timeline_id: seq.clone(), kind: TrackKind::Audio, name: "A1".into() }).unwrap().created[0].clone();
        let src = ClipSource::Media { media_id: m.clone(), stream_index: None };
        // 素材の 2 秒からをタイムラインの 10 秒に置く
        let vc = ed.apply(Command::AddClip { timeline_id: seq.clone(), track_id: vt, source: src.clone(), start: Rational::integer(10), source_in: Rational::integer(2), duration: Rational::integer(4), link: None }).unwrap().created[0].clone();
        let ac = ed.apply(Command::AddClip { timeline_id: seq.clone(), track_id: at, source: src, start: Rational::integer(10), source_in: Rational::integer(2), duration: Rational::integer(4), link: None }).unwrap().created[0].clone();
        let keys = |a: f64, b: f64| vec![Keyframe::new(Rational::integer(2), a), Keyframe::new(Rational::integer(6), b)];
        for (c, p, k) in [(&vc, Param::X, keys(0.0, 100.0)), (&vc, Param::Opacity, keys(1.0, 0.0)), (&vc, Param::Exposure, keys(0.0, 2.0)), (&ac, Param::Volume, keys(0.0, -20.0))] {
            ed.apply(Command::SetClipKeyframes { timeline_id: seq.clone(), clip_id: c.clone(), param: p, keyframes: k }).unwrap();
        }
        let v = TimelineView::new(&ed.project, &seq).unwrap();
        // タイムラインの 11 秒 = 素材の 3 秒 = 4 分の 1
        let l = v.frame_at(11.0)[0].layers[0].clone();
        let tf = l.transform.unwrap();
        assert!((tf.x - 25.0).abs() < 1e-6 && (tf.opacity - 0.75).abs() < 1e-6, "{tf:?}");
        assert!((l.color.unwrap().exposure - 0.5).abs() < 1e-6);
        let a = v.audio_at(13.0);
        assert!((a[0].gain - 10f64.powf(-15.0 / 20.0)).abs() < 1e-3, "{a:?}");
        assert!(a[0].ramping);
    }

    /// 編集拡張: 文字の値（大きさ・色・影）とクロマキーの値のキーフレームが、その時刻のレイヤーに入る（プレビューと書き出しは同じ評価）
    #[test]
    fn text_and_key_keyframes_reach_layers() {
        use lemonteavideo_core::keyframe::{Param, pack_rgba};
        let st = SequenceSettings { width: 640, height: 360, edit_extended: true, ..Default::default() };
        let mut ed = Editor::new(Project::new("t", st.clone()));
        let m = ed.apply(Command::AddMedia { path: "a".into(), info: Some(info()), proxy: None, fingerprint: None }).unwrap().created[0].clone();
        let seq = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: Some(st) }).unwrap().created[0].clone();
        let v1 = ed.apply(Command::AddTrack { timeline_id: seq.clone(), kind: TrackKind::Video, name: "V1".into() }).unwrap().created[0].clone();
        let v2 = ed.apply(Command::AddTrack { timeline_id: seq.clone(), kind: TrackKind::Video, name: "V2".into() }).unwrap().created[0].clone();
        let src = ClipSource::Media { media_id: m, stream_index: None };
        let vc = ed.apply(Command::AddClip { timeline_id: seq.clone(), track_id: v1, source: src, start: Rational::integer(10), source_in: Rational::integer(2), duration: Rational::integer(4), link: None }).unwrap().created[0].clone();
        let text = ClipSource::Text { text: "t".into(), style: TextStyle { shadow: Some(Default::default()), ..Default::default() } };
        let tc = ed.apply(Command::AddClip { timeline_id: seq.clone(), track_id: v2, source: text, start: Rational::integer(10), source_in: Rational::ZERO, duration: Rational::integer(4), link: None }).unwrap().created[0].clone();
        ed.apply(Command::SetClipChromaKey { timeline_id: seq.clone(), clip_id: vc.clone(), key: Some(Default::default()) }).unwrap();
        let keys = |t0: i64, a: f64, b: f64| vec![Keyframe::new(Rational::integer(t0), a), Keyframe::new(Rational::integer(t0 + 4), b)];
        let (black, white) = (pack_rgba([0, 0, 0, 255]), pack_rgba([255, 255, 255, 255]));
        for (c, p, k) in [(&tc, Param::TextSize, keys(0, 40.0, 80.0)), (&tc, Param::TextColor, keys(0, black, white)), (&tc, Param::ShadowDistance, keys(0, 0.0, 20.0)), (&vc, Param::KeyTolerance, keys(2, 0.0, 100.0))] {
            ed.apply(Command::SetClipKeyframes { timeline_id: seq.clone(), clip_id: c.clone(), param: p, keyframes: k }).unwrap();
        }
        let v = TimelineView::new(&ed.project, &seq).unwrap();
        // タイムラインの 11 秒 = 4 分の 1
        let f = v.frame_at(11.0);
        let layers: Vec<Layer> = f.iter().flat_map(|x| x.layers.iter().cloned()).collect();
        let text = layers.iter().find_map(|l| match &l.content {
            LayerContent::Text { style, .. } => Some(style.clone()),
            _ => None,
        });
        let text = text.expect("文字のレイヤー");
        assert!((text.size - 50.0).abs() < 1e-9, "{}", text.size);
        assert_eq!(text.color, "#404040");
        assert!((text.shadow.unwrap().distance - 5.0).abs() < 1e-9);
        let key = layers.iter().find_map(|l| l.key).expect("クロマキーのレイヤー");
        let want = lemonteavideo_core::ChromaKey { tolerance: 25.0, ..Default::default() }.params();
        assert!((key.near - want.near).abs() < 1e-6, "{key:?}");
    }

    fn two_clips() -> (Editor, String, String, String) {
        let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
        let m1 = ed.apply(Command::AddMedia { path: "a".into(), info: Some(info()), proxy: None, fingerprint: None }).unwrap().created[0].clone();
        let seq = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: None }).unwrap().created[0].clone();
        let vt = ed.apply(Command::AddTrack { timeline_id: seq.clone(), kind: TrackKind::Video, name: "V1".into() }).unwrap().created[0].clone();
        let at = ed.apply(Command::AddTrack { timeline_id: seq.clone(), kind: TrackKind::Audio, name: "A1".into() }).unwrap().created[0].clone();
        let src = ClipSource::Media { media_id: m1.clone(), stream_index: None };
        for tk in [&vt, &at] {
            ed.apply(Command::AddClip { timeline_id: seq.clone(), track_id: tk.clone(), source: src.clone(), start: Rational::integer(0), source_in: Rational::integer(0), duration: Rational::integer(10), link: None }).unwrap();
            ed.apply(Command::AddClip { timeline_id: seq.clone(), track_id: tk.clone(), source: src.clone(), start: Rational::integer(10), source_in: Rational::integer(50), duration: Rational::integer(10), link: None }).unwrap();
        }
        let (c2v, c2a) = (ed.project.sequence(&seq).unwrap().tracks[0].clips[1].id.clone(), ed.project.sequence(&seq).unwrap().tracks[1].clips[1].id.clone());
        ed.apply(Command::SetClipTransition { timeline_id: seq.clone(), clip_id: c2v, edge: TransitionEdge::In, audio: false, transition: Some(Transition { kind: TransitionKind::CrossDissolve, duration: Rational::integer(1) }) }).unwrap();
        ed.apply(Command::SetClipTransition { timeline_id: seq.clone(), clip_id: c2a, edge: TransitionEdge::In, audio: true, transition: Some(Transition { kind: TransitionKind::ConstantPower, duration: Rational::integer(1) }) }).unwrap();
        (ed, seq, vt, m1)
    }

    #[test]
    fn cross_dissolve_weights() {
        let (ed, seq, _, _) = two_clips();
        let v = TimelineView::new(&ed.project, &seq).unwrap();
        // 切れ目 10 秒、区間 9.5〜10.5。10 秒ちょうどで半々
        let f = v.frame_at(10.0);
        assert_eq!(f.len(), 1);
        let ws: Vec<f32> = f[0].layers.iter().map(|l| l.weight).collect();
        assert_eq!(ws.len(), 2);
        assert!((ws[0] - 0.5).abs() < 1e-3 && (ws[1] - 0.5).abs() < 1e-3, "{ws:?}");
        // 前のクリップは素材を延長（source_in 0 → 10.0 秒）、後ろは 50 秒から（早めに開始）
        match (&f[0].layers[0].content, &f[0].layers[1].content) {
            (LayerContent::Media { time: a, .. }, LayerContent::Media { time: b, .. }) => {
                assert!((a - 10.0).abs() < 1e-6 && (b - 50.0).abs() < 1e-6, "{a} {b}");
            }
            _ => panic!(),
        }
        // 区間外は 1 レイヤー
        assert_eq!(v.frame_at(9.4)[0].layers.len(), 1);
        assert_eq!(v.frame_at(10.6)[0].layers.len(), 1);
        // 9.75 秒: 前 0.75 / 後 0.25
        let ws: Vec<f32> = v.frame_at(9.75)[0].layers.iter().map(|l| l.weight).collect();
        assert!((ws[0] - 0.75).abs() < 1e-3 && (ws[1] - 0.25).abs() < 1e-3, "{ws:?}");
    }

    /// ワイプ・プッシュ・白を経由
    #[test]
    fn geometric_transitions() {
        let (mut ed, seq, vt, _) = two_clips();
        let c2 = ed.project.sequence(&seq).unwrap().track(&vt).unwrap().clips[1].id.clone();
        let set = |ed: &mut Editor, kind| {
            ed.apply(Command::SetClipTransition { timeline_id: seq.clone(), clip_id: c2.clone(), edge: TransitionEdge::In, audio: false, transition: Some(Transition { kind, duration: Rational::integer(1) }) }).unwrap();
        };
        // ワイプ (右へ): 9.75 秒は 25%。前のクリップは右 75%、後ろは左 25%。重みは両方 1
        set(&mut ed, TransitionKind::WipeRight);
        let v = TimelineView::new(&ed.project, &seq).unwrap();
        let f = v.frame_at(9.75);
        let r: Vec<_> = f[0].layers.iter().map(|l| (l.weight, l.region)).collect();
        assert_eq!(r, vec![(1.0, Some([0.25, 0.0, 1.0, 1.0])), (1.0, Some([0.0, 0.0, 0.25, 1.0]))]);
        assert_eq!(v.frame_at(9.4)[0].layers[0].region, None);
        // プッシュ (左へ): 前は左へ 25% ずれ、後ろは右 75% から (ずらしはエフェクトの後に掛けるので、変形とは別に持つ。A106)
        set(&mut ed, TransitionKind::PushLeft);
        let v = TimelineView::new(&ed.project, &seq).unwrap();
        let xs: Vec<f64> = v.frame_at(9.75)[0].layers.iter().map(|l| l.push + l.transform.as_ref().map_or(0.0, |t| t.x)).collect();
        let w = SequenceSettings::default().width as f64;
        assert_eq!(xs, vec![-0.25 * w, 0.75 * w]);
        // 白を経由: 切れ目で白一色
        set(&mut ed, TransitionKind::DipToWhite);
        let v = TimelineView::new(&ed.project, &seq).unwrap();
        let f = v.frame_at(10.0);
        assert!(f[0].layers.iter().any(|l| matches!(l.content, LayerContent::Solid([255, 255, 255, 255])) && l.weight > 0.99), "{:?}", f[0].layers.iter().map(|l| l.weight).collect::<Vec<_>>());
    }

    /// 接するクリップのない端の黒 / 白を経由は、その色から現れ・その色へ消える (前は下が透けるだけだった)
    #[test]
    fn dip_at_open_edges_fills_with_the_colour() {
        let (mut ed, seq, vt, _) = two_clips();
        let ids: Vec<String> = ed.project.sequence(&seq).unwrap().track(&vt).unwrap().clips.iter().map(|c| c.id.clone()).collect();
        let tr = |kind| Some(Transition { kind, duration: Rational::integer(2) });
        let set = |ed: &mut Editor, id: &str, edge, kind| ed.apply(Command::SetClipTransition { timeline_id: seq.clone(), clip_id: id.into(), edge, audio: false, transition: tr(kind) }).unwrap();
        set(&mut ed, &ids[0], TransitionEdge::In, TransitionKind::DipToBlack);
        set(&mut ed, &ids[1], TransitionEdge::Out, TransitionKind::DipToWhite);
        let (head, end) = {
            let c = &ed.project.sequence(&seq).unwrap().track(&vt).unwrap().clips;
            (c[0].start.as_f64(), c[1].end().as_f64())
        };
        let v = TimelineView::new(&ed.project, &seq).unwrap();
        let solid = |t: f64| v.frame_at(t)[0].layers.iter().find_map(|l| if let LayerContent::Solid(c) = l.content { Some((c, l.weight)) } else { None });
        for (t, col, w) in [(head + 0.5, [0, 0, 0, 255], 0.75), (end - 0.5, [255, 255, 255, 255], 0.75)] {
            let (c, x) = solid(t).unwrap();
            assert_eq!(c, col);
            assert!((x - w).abs() < 0.02, "{t}: {x}");
            let sum: f32 = v.frame_at(t)[0].layers.iter().map(|l| l.weight).sum();
            assert!((sum - 1.0).abs() < 1e-3);
        }
        assert!(solid(head + 3.0).is_none());
    }

    /// ガラスが割れる: 切れ目では前のクリップが破片 (最後に重ねる)、次のクリップはそのまま。
    /// 前に接するクリップがないときは黒い画面が割れる
    /// 流れ星・ハートなど: 前後の映像に切り分け（同じ進み具合）が付き、いちばん上に光と粒が 1 枚乗る。端では片方だけで、最後のコマは消えきる
    #[test]
    fn festive_transition() {
        let (mut ed, seq, vt, _) = two_clips();
        let [c1, c2] = [0, 1].map(|i| ed.project.sequence(&seq).unwrap().track(&vt).unwrap().clips[i].id.clone());
        let kind = TransitionKind::Hearts;
        let tr = |d: i64| Some(Transition { kind, duration: Rational::integer(d) });
        ed.apply(Command::SetClipTransition { timeline_id: seq.clone(), clip_id: c2.clone(), edge: TransitionEdge::In, audio: false, transition: tr(2) }).unwrap();
        let v = TimelineView::new(&ed.project, &seq).unwrap();
        let cut = v.project.sequence(&seq).unwrap().tracks[0].clips[1].start.as_f64();
        let ls = v.frame_at(cut - 0.5)[0].layers.clone();
        assert_eq!(ls.len(), 3, "{ls:?}");
        assert_eq!((ls[0].clip_id.as_str(), ls[0].reveal.clone()), (c1.as_str(), vec![Reveal { kind, p: 0.25, incoming: false, view: None }]));
        assert_eq!((ls[1].clip_id.as_str(), ls[1].reveal.clone()), (c2.as_str(), vec![Reveal { kind, p: 0.25, incoming: true, view: None }]));
        assert_eq!((ls[2].content.clone(), ls[2].clip_id.as_str()), (LayerContent::Decor { kind, p: 0.25, view: None }, ""));
        assert!(ls.iter().all(|l| l.weight == 1.0));
        // トランジションの外では何も付かない
        assert!(v.frame_at(cut - 1.1)[0].layers.iter().all(|l| l.reveal.is_empty() && !matches!(l.content, LayerContent::Decor { .. })));
        // 接するクリップのない末尾: 前の映像だけが切り分けられ、最後のコマで消えきる
        ed.apply(Command::SetClipTransition { timeline_id: seq.clone(), clip_id: c2.clone(), edge: TransitionEdge::Out, audio: false, transition: tr(1) }).unwrap();
        let v = TimelineView::new(&ed.project, &seq).unwrap();
        let end = v.project.sequence(&seq).unwrap().tracks[0].clips[1].end();
        let fps = v.sequence().settings.frame_rate;
        let ls = v.frame_at_r(end - Rational::from_frames(1, fps))[0].layers.clone();
        assert_eq!((ls.len(), ls[0].reveal.clone()), (2, vec![Reveal { kind, p: 1.0, incoming: false, view: None }]), "{ls:?}");
        // 重ね方は、前半は前の映像、後半は次の映像のもの
        for (at, want) in [(-0.5, 0), (0.5, 1)] {
            ed.apply(Command::SetClipBlend { timeline_id: seq.clone(), clip_id: c1.clone(), blend: lemonteavideo_core::BlendMode::Screen }).unwrap();
            let v = TimelineView::new(&ed.project, &seq).unwrap();
            let f = v.frame_at(cut + at);
            assert_eq!(crate::compose::track_blend(&f[0]), if want == 0 { lemonteavideo_core::BlendMode::Screen.code() } else { 0 }, "{at}");
        }
    }

    #[test]
    fn shatter_transition() {
        let (mut ed, seq, vt, _) = two_clips();
        let c2 = ed.project.sequence(&seq).unwrap().track(&vt).unwrap().clips[1].id.clone();
        ed.apply(Command::SetClipTransition { timeline_id: seq.clone(), clip_id: c2.clone(), edge: TransitionEdge::In, audio: false, transition: Some(Transition { kind: TransitionKind::GlassShatter, duration: Rational::integer(2) }) }).unwrap();
        let v = TimelineView::new(&ed.project, &seq).unwrap();
        // 9.0〜11.0 秒。10 秒は 50%
        let f = v.frame_at(10.0);
        let ls = &f[0].layers;
        assert_eq!(ls.len(), 2);
        assert_eq!((ls[0].clip_id.as_str(), ls[0].over), (c2.as_str(), None));
        assert_eq!(ls[1].over, Some(Over { kind: TransitionKind::GlassShatter, p: 0.5, view: None }));
        assert_eq!(ls[1].weight, 1.0);
        // 次のクリップはそのまま (重み 1、変形はトランジションの外と同じ)
        assert_eq!(ls[0].weight, 1.0);
        assert_eq!(ls[0].transform, v.frame_at(11.5)[0].layers[0].transform);
        assert!(v.frame_at(8.9)[0].layers.iter().all(|l| l.over.is_none()));
        // フェードイン (前のクリップを消す)
        let c1 = ed.project.sequence(&seq).unwrap().track(&vt).unwrap().clips[0].id.clone();
        ed.apply(Command::DeleteClip { timeline_id: seq.clone(), clip_id: c1 }).unwrap();
        let v = TimelineView::new(&ed.project, &seq).unwrap();
        let ls = &v.frame_at(10.5)[0].layers;
        assert!(matches!(ls.last().unwrap().content, LayerContent::Solid([0, 0, 0, 255])) && ls.last().unwrap().over == Some(Over { kind: TransitionKind::GlassShatter, p: 0.25, view: None }), "{ls:?}");
    }

    #[test]
    fn muted_clip_is_silent() {
        let (mut ed, seq, _, _) = two_clips();
        let at = ed.project.sequence(&seq).unwrap().tracks[1].clips[0].id.clone();
        assert_eq!(TimelineView::new(&ed.project, &seq).unwrap().audio_at(5.0).len(), 1);
        ed.apply(Command::SetClipMute { timeline_id: seq.clone(), clip_ids: vec![at], muted: true }).unwrap();
        assert!(TimelineView::new(&ed.project, &seq).unwrap().audio_at(5.0).is_empty());
    }

    #[test]
    fn disabled_clip_shows_and_plays_nothing() {
        let (mut ed, seq, _, _) = two_clips();
        let s = ed.project.sequence(&seq).unwrap();
        let (vc, ac) = (s.tracks[0].clips[0].id.clone(), s.tracks[1].clips[0].id.clone());
        let v = TimelineView::new(&ed.project, &seq).unwrap();
        assert!(!v.frame_at(5.0)[0].layers.is_empty());
        assert_eq!(v.audio_at(5.0).len(), 1);
        ed.apply(Command::SetClipDisabled { timeline_id: seq.clone(), clip_ids: vec![vc.clone(), ac.clone()], disabled: true }).unwrap();
        let v = TimelineView::new(&ed.project, &seq).unwrap();
        assert!(v.frame_at(5.0).iter().all(|f| f.layers.is_empty()));
        assert!(v.audio_at(5.0).is_empty());
        // 保存して読み直しても無効のまま、有効に戻せば元どおり (取り消しも)
        let back = lemonteavideo_core::io::load_from_str(&lemonteavideo_core::io::to_string(&ed.project)).unwrap().0;
        assert!(back.sequence(&seq).unwrap().tracks[0].clips[0].disabled);
        assert!(ed.undo());
        let v = TimelineView::new(&ed.project, &seq).unwrap();
        assert!(!v.frame_at(5.0)[0].layers.is_empty());
        assert_eq!(v.audio_at(5.0).len(), 1);
    }

    #[test]
    fn constant_power_audio() {
        let (ed, seq, _, _) = two_clips();
        let v = TimelineView::new(&ed.project, &seq).unwrap();
        let a = v.audio_at(10.0);
        assert_eq!(a.len(), 2);
        // 中央では両方 cos(π/4) ≈ 0.707（電力の和が 1）
        let p: f64 = a.iter().map(|x| x.gain * x.gain).sum();
        assert!((p - 1.0).abs() < 1e-3, "{a:?}");
        assert!(a.iter().all(|x| x.ramping));
        assert_eq!(v.audio_at(5.0).len(), 1);
        assert!(!v.audio_at(5.0)[0].ramping);
    }

    #[test]
    fn fade_in_out_and_dip() {
        let (mut ed, seq, _, _) = two_clips();
        let c1 = ed.project.sequence(&seq).unwrap().tracks[0].clips[0].id.clone();
        let c2 = ed.project.sequence(&seq).unwrap().tracks[0].clips[1].id.clone();
        let tr = |k| Some(Transition { kind: k, duration: Rational::integer(2) });
        ed.apply(Command::SetClipTransition { timeline_id: seq.clone(), clip_id: c1.clone(), edge: TransitionEdge::In, audio: false, transition: tr(TransitionKind::CrossDissolve) }).unwrap();
        ed.apply(Command::SetClipTransition { timeline_id: seq.clone(), clip_id: c2.clone(), edge: TransitionEdge::Out, audio: false, transition: tr(TransitionKind::CrossDissolve) }).unwrap();
        ed.apply(Command::SetClipTransition { timeline_id: seq.clone(), clip_id: c2, edge: TransitionEdge::In, audio: false, transition: tr(TransitionKind::DipToBlack) }).unwrap();
        let v = TimelineView::new(&ed.project, &seq).unwrap();
        // 先頭 0〜2 秒はフェードイン
        assert!((v.frame_at(0.5)[0].layers[0].weight - 0.25).abs() < 1e-3);
        // 末尾 18〜20 秒はフェードアウト (最後のフレームで消えきるので、1 フレーム分だけ先に進む)
        let one = 0.5 / v.sequence().settings.frame_rate.as_f64() as f32;
        assert!((v.frame_at(19.0)[0].layers[0].weight - (0.5 - one)).abs() < 1e-3);
        // 黒を経由: 切れ目ちょうどは黒だけ
        let f = v.frame_at(10.0);
        let solid: f32 = f[0].layers.iter().filter(|l| matches!(l.content, LayerContent::Solid(_))).map(|l| l.weight).sum();
        assert!((solid - 1.0).abs() < 1e-3, "{:?}", f[0].layers);
        // 9.5 秒: 前のクリップ 0.5 + 黒 0.5
        let f = v.frame_at(9.5);
        let total: f32 = f[0].layers.iter().map(|l| l.weight).sum();
        assert!((total - 1.0).abs() < 1e-3, "{:?}", f[0].layers);
    }

    /// 接するクリップのない端のクロスディゾルブは、最初と最後の 1 フレームが完全に消え、フェードインとフェードアウトが前後対称。
    /// フレームレートを下げた書き出し、別のフレームレート・速度のグループの中でも、最後に映る 1 枚が消える
    #[test]
    fn open_edge_dissolve_ends_on_an_empty_frame() {
        let (mut ed, seq, vt, _) = two_clips();
        let ids: Vec<String> = ed.project.sequence(&seq).unwrap().track(&vt).unwrap().clips.iter().map(|c| c.id.clone()).collect();
        let fps = ed.project.sequence(&seq).unwrap().settings.frame_rate;
        let tr = Some(Transition { kind: TransitionKind::CrossDissolve, duration: Rational::from_frames(10, fps) });
        ed.apply(Command::SetClipTransition { timeline_id: seq.clone(), clip_id: ids[0].clone(), edge: TransitionEdge::In, audio: false, transition: tr }).unwrap();
        ed.apply(Command::SetClipTransition { timeline_id: seq.clone(), clip_id: ids[1].clone(), edge: TransitionEdge::Out, audio: false, transition: tr }).unwrap();
        let weight = |v: &TimelineView, t: Rational| v.frame_at_r(t).first().map(|f| f.layers[0].weight).unwrap_or(0.0);
        let v = TimelineView::new(&ed.project, &seq).unwrap();
        let n = ed.project.sequence_duration(ed.project.sequence(&seq).unwrap()).to_frames_floor(fps);
        let at = |f: i64| weight(&v, Rational::from_frames(f, fps));
        assert!(v.frame_at_r(Rational::ZERO).is_empty() && v.frame_at_r(Rational::from_frames(n - 1, fps)).is_empty());
        for f in 0..12 {
            let want = (f as f32 / 10.0).min(1.0);
            assert!((at(f) - want).abs() < 1e-5 && (at(n - 1 - f) - want).abs() < 1e-5, "{f}: {} {}", at(f), at(n - 1 - f));
        }
        // 半分のフレームレートで書き出すときの最後の 1 枚
        let half = Rational::new(fps.num(), fps.den() * 2);
        assert_eq!(n % 2, 0);
        let last = Rational::from_frames(n / 2 - 1, half);
        assert!((weight(&v, last) - 0.1).abs() < 1e-5);
        assert!(TimelineView::new(&ed.project, &seq).unwrap().with_frame_rate(half).frame_at_r(last).is_empty());
        // 2 倍速で置いたグループ: 外の最後の 1 フレーム
        let g = ed.apply(Command::CreateTimeline { name: "外".into(), settings: Some(ed.project.sequence(&seq).unwrap().settings.clone()) }).unwrap().created[0].clone();
        let gt = ed.apply(Command::AddTrack { timeline_id: g.clone(), kind: TrackKind::Video, name: "V1".into() }).unwrap().created[0].clone();
        let dur = Rational::from_frames(n / 2, fps);
        let c = ed.apply(Command::AddClip { timeline_id: g.clone(), track_id: gt, source: ClipSource::Sequence { timeline_id: seq.clone(), angle_id: None, audio_mode: Default::default() }, start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::from_frames(n, fps), link: None }).unwrap().created[0].clone();
        ed.apply(Command::SetClipSpeed { timeline_id: g.clone(), clip_ids: vec![c], speed: Rational::integer(2), change_pitch: false, ripple: false, keep_duration: false, linked: true }).unwrap();
        let v = TimelineView::new(&ed.project, &g).unwrap();
        assert!(v.frame_at_r(dur - Rational::from_frames(1, fps)).is_empty());
        assert!(!v.frame_at_r(dur - Rational::from_frames(2, fps)).is_empty());
    }

    /// 本体より 1 フレーム短いアルファマット: 本体の最後のフレームでも、最後のマットで切り抜く
    #[test]
    fn short_matte_holds_its_last_frame() {
        let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
        let fps = info().video.unwrap().frame_rate;
        let mut add = |path: &str, frames: i64| {
            let i = MediaInfo { duration: Rational::from_frames(frames, fps), ..info() };
            ed.apply(Command::AddMedia { path: path.into(), info: Some(i), proxy: None, fingerprint: None }).unwrap().created[0].clone()
        };
        let ids = vec![add("v/rec.mov", 100), add("v/rec.alpha.mov", 99)];
        let settings = Some(SequenceSettings { frame_rate: fps, ..Default::default() });
        let g = ed.apply(Command::CreateGroup { name: "g".into(), media_ids: ids, settings }).unwrap().created[0].clone();
        let v = TimelineView::new(&ed.project, &g).unwrap();
        let at = |frame: i64| {
            let f = v.frame_at_r(Rational::from_frames(frame, fps));
            assert_eq!(f.len(), 1, "{frame}");
            let time = |l: &Layer| match &l.content {
                LayerContent::Media { time, .. } => (time * fps.as_f64()).round() as i64,
                _ => panic!(),
            };
            let (m, mode) = f[0].matte.as_ref().unwrap();
            assert!(m.len() == 1 && *mode == MatteMode::LumaOnBlack);
            (time(&f[0].layers[0]), time(&m[0]))
        };
        assert_eq!([at(0), at(98), at(99)], [(0, 0), (98, 98), (99, 98)]);
    }

    #[test]
    fn track_matte_and_text() {
        let (mut ed, seq, vt, _) = two_clips();
        let v2 = ed.apply(Command::AddTrack { timeline_id: seq.clone(), kind: TrackKind::Video, name: "V2".into() }).unwrap().created[0].clone();
        ed.apply(Command::AddClip {
            timeline_id: seq.clone(),
            track_id: v2.clone(),
            source: ClipSource::Text { text: "タイトル".into(), style: TextStyle::default() },
            start: Rational::integer(0),
            source_in: Rational::integer(0),
            duration: Rational::integer(5), link: None,
        })
        .unwrap();
        // V1 を V2（文字）で切り抜く → V2 は単独では表示されない
        ed.apply(Command::SetTrackMatte { timeline_id: seq.clone(), track_id: vt.clone(), matte: Some(TrackMatte { track_id: v2.clone(), mode: MatteMode::Alpha }) }).unwrap();
        let v = TimelineView::new(&ed.project, &seq).unwrap();
        let f = v.frame_at(1.0);
        assert_eq!(f.len(), 1);
        let (m, mode) = f[0].matte.as_ref().unwrap();
        assert_eq!(*mode, MatteMode::Alpha);
        assert!(matches!(m[0].content, LayerContent::Text { .. }));
        // 自分自身や音声トラックはマットにできない
        assert!(ed.apply(Command::SetTrackMatte { timeline_id: seq.clone(), track_id: vt.clone(), matte: Some(TrackMatte { track_id: vt.clone(), mode: MatteMode::Luma }) }).is_err());
        // マットにしているトラックを消すと、マットの設定も外れる
        let n = ed.project.sequence(&seq).unwrap().tracks.len();
        ed.apply(Command::RemoveTrack { timeline_id: seq.clone(), track_id: v2.clone() }).unwrap();
        let s = ed.project.sequence(&seq).unwrap();
        assert_eq!(s.tracks.len(), n - 1);
        assert!(s.track(&v2).is_none());
        assert!(s.track(&vt).unwrap().matte.is_none());
        assert!(ed.apply(Command::RemoveTrack { timeline_id: seq.clone(), track_id: v2.clone() }).is_err());
    }

    /// アニメーションのクリップ: 素材の中の時刻のフレームの絵。大きさはグループと同じ決まり（拡大 100% は、座標の 1 がタイムラインの 1 画素）
    #[test]
    fn animation_clips_show_their_frame() {
        use lemonteavideo_core::animation::{AnimLayer, Cel, ClipPlay, Item, Items, PathData, Seg, Shape, Symbol, Tween};
        let mut ed = Editor::new(Project::new("t", SequenceSettings { width: 3840, height: 2160, ..Default::default() }));
        let dot = |x: f64| {
            let mut i = Item::new(Shape::Path { d: PathData(vec![Seg::Move([0.0, 0.0]), Seg::Line([9.0, 9.0])]), fill: None, line: None, rule: Default::default() });
            (i.id, i.x) = (Some("a".into()), x);
            Items::new(vec![i])
        };
        let cels = vec![Cel { tween: Some(Tween::default()), ..Cel::new(0, dot(0.0)) }, Cel::new(24, dot(240.0))];
        let symbols = vec![Symbol::new("r", "", 48, vec![AnimLayer { cels, ..AnimLayer::new("l", "") }])];
        let id = ed.apply(Command::CreateAnimation { timeline_id: None, name: "a".into(), kind: None, width: Some(1920), height: Some(1080), frame_rate: None, length: None, root: None, symbols }).unwrap().created[0].clone();
        let s = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: None }).unwrap().created[0].clone();
        let v = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Video, name: "V1".into() }).unwrap().created[0].clone();
        let source = ClipSource::Animation { animation_id: id.clone(), play: ClipPlay::Loop, snap_frames: false };
        let c = ed.apply(Command::AddClip { timeline_id: s.clone(), track_id: v, source, start: Rational::integer(10), source_in: Rational::ZERO, duration: Rational::integer(4), link: None }).unwrap().created[0].clone();
        // 見えているものの横の位置
        let x = |ed: &Editor, t: Rational| {
            let f = TimelineView::new(&ed.project, &s).unwrap().frame_at_r(t);
            let LayerContent::Animation { scene, .. } = &f.first()?.layers[0].content else { panic!("{f:?}") };
            let lemonteavideo_core::animation::Node::Draw(d) = &scene.nodes[0] else { panic!() };
            Some((d.m[4] * 1e6).round() / 1e6)
        };
        let r = Rational::new;
        assert_eq!([r(9, 1), r(10, 1), r(105, 10), r(10 * 60 + 1, 60), r(11, 1), r(125, 10)].map(|t| x(&ed, t)), [None, Some(0.0), Some(120.0), Some(4.0), Some(240.0), Some(120.0)]);
        // 4K のタイムラインに置いた 1920x1080 は、拡大 100% で画面の半分の大きさ
        let l = TimelineView::new(&ed.project, &s).unwrap().frame_at(10.0).remove(0).layers.remove(0);
        assert_eq!(l.transform.map(|t| t.scale), Some(0.5));
        // コマに合わせる・1 回だけ・速度・静止画
        let set = |ed: &mut Editor, play, snap| ed.apply(Command::SetClipAnimation { timeline_id: s.clone(), clip_id: c.clone(), animation_id: None, play: Some(play), snap_frames: Some(snap) }).unwrap();
        set(&mut ed, ClipPlay::Once, true);
        assert_eq!([r(10 * 60 + 1, 60), r(10 * 60 + 3, 60), r(135, 10)].map(|t| x(&ed, t)), [Some(0.0), Some(10.0), Some(240.0)]);
        set(&mut ed, ClipPlay::Loop, false);
        ed.apply(Command::SetClipSpeed { timeline_id: s.clone(), clip_ids: vec![c.clone()], speed: r(1, 2), change_pitch: false, ripple: false, keep_duration: true, linked: true }).unwrap();
        assert_eq!(x(&ed, r(11, 1)), Some(120.0));
        ed.apply(Command::SetClipSpeed { timeline_id: s.clone(), clip_ids: vec![c.clone()], speed: r(1, 1), change_pitch: false, ripple: false, keep_duration: true, linked: true }).unwrap();
        ed.apply(Command::InsertFreezeFrame { timeline_id: s.clone(), clip_id: c.clone(), at: r(105, 10), duration: r(2, 1), placement: Default::default() }).unwrap();
        assert_eq!([r(106, 10), r(12, 1), r(130, 10)].map(|t| x(&ed, t)), [Some(120.0), Some(120.0), Some(240.0)]);
    }

    /// 赤と青の画面を、自作のトランジション `own` で切り替えたもの（頭 1 秒。1 本目は 0〜4 秒、2 本目は 4〜6 秒）
    fn switched(own: serde_json::Value, length: i64) -> (Editor, String, [String; 2]) {
        use serde_json::json;
        let mut ed = Editor::new(Project::new("t", SequenceSettings { width: 640, height: 360, ..Default::default() }));
        let make = |ed: &mut Editor, v: serde_json::Value| -> String {
            let a: lemonteavideo_core::animation::Animation = serde_json::from_value(v).unwrap();
            ed.apply(Command::CreateAnimation { timeline_id: None, name: a.name, kind: Some(a.kind), width: Some(a.width), height: Some(a.height), frame_rate: None, length: None, root: Some(a.root), symbols: a.symbols }).unwrap().created[0].clone()
        };
        let sheet = |kind: &str, layers: serde_json::Value| json!({ "id": "", "name": "", "kind": kind, "width": 640, "height": 360, "frame_rate": "24", "root": "s", "symbols": [{ "id": "s", "length": 24, "layers": layers }] });
        let flat = |c: &str| sheet("animation", json!([{ "id": "l", "cels": [{ "at": 0, "items": [{ "type": "path", "d": "M 0 0 H 320 V 360 H 0 Z", "fill": c }] }] }]));
        let own = make(&mut ed, sheet("transition", own));
        let tl = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: None }).unwrap().created[0].clone();
        let v = ed.apply(Command::AddTrack { timeline_id: tl.clone(), kind: TrackKind::Video, name: "V1".into() }).unwrap().created[0].clone();
        let clips = [("#ff0000", 0, 4), ("#0000ff", 4, length)].map(|(c, start, len)| {
            let animation_id = make(&mut ed, flat(c));
            ed.apply(Command::AddClip { timeline_id: tl.clone(), track_id: v.clone(), source: ClipSource::Animation { animation_id, play: Default::default(), snap_frames: false }, start: Rational::integer(start), source_in: Rational::ZERO, duration: Rational::integer(len), link: None }).unwrap().created[0].clone()
        });
        let tr = Transition { kind: TransitionKind::Animation(lemonteavideo_core::name::Name::new(&own)), duration: Rational::integer(2) };
        ed.apply(Command::SetClipTransition { timeline_id: tl.clone(), clip_id: clips[1].clone(), edge: lemonteavideo_core::command::TransitionEdge::In, audio: false, transition: Some(tr) }).unwrap();
        (ed, tl, clips)
    }

    fn colours(ed: &Editor, tl: &str, t: f64, at: &[(usize, usize)]) -> Vec<[u8; 4]> {
        let mut out = Vec::new();
        crate::compose::Compositor::new(640, 360, 640, false, Box::new(|_| None)).render_rgba(&TimelineView::new(&ed.project, tl).unwrap().frame_at(t), &mut out).unwrap();
        at.iter().map(|(x, y)| { let i = (y * 640 + x) * 4; out[i..i + 4].try_into().unwrap() }).collect()
    }

    /// 自作のトランジション: 映像の左右の反転で上下がさかさまにならず、消しゴムは映像にも効き、使い道を変えたあとに残った文字は描かない
    #[test]
    fn own_transitions_place_the_videos() {
        use serde_json::json;
        // 前の映像を左右に反転（紙の右端を軸に）。上の線は残る
        let (ed, tl, _) = switched(json!([{ "id": "f", "cels": [{ "at": 0, "items": [{ "type": "input", "which": "from", "scale_x": -1, "origin": [320, 180] }] }] }]), 4);
        let l = &TimelineView::new(&ed.project, &tl).unwrap().frame_at(3.5)[0].layers[0];
        let LayerContent::Nested { frames, .. } = &l.content else { panic!() };
        assert!(frames[0].layers[0].transform.as_ref().is_none_or(|t| t.rotation_deg.abs() < 1e-6), "{:?}", frames[0].layers[0].transform);
        // 消しゴム: 前の映像の真ん中を消すと、下の次の映像が見える
        let (ed, tl, _) = switched(json!([
            { "id": "t", "cels": [{ "at": 0, "items": [{ "type": "input", "which": "to" }] }] },
            { "id": "f", "cels": [{ "at": 0, "items": [{ "type": "input", "which": "from" }, { "type": "path", "d": "M 100 100 H 200 V 200 H 100 Z", "fill": "#000000", "erase": true }] }] },
            { "id": "x", "cels": [{ "at": 0, "items": [{ "type": "input", "which": "text", "x": 100, "y": 100 }] }] }
        ]), 4);
        assert_eq!(colours(&ed, &tl, 3.5, &[(150, 150), (50, 150), (300, 300), (500, 100)]), [[0, 0, 255, 255], [255, 0, 0, 255], [255, 0, 0, 255], [0, 0, 0, 0]]);
        assert!(matches!(&TimelineView::new(&ed.project, &tl).unwrap().frame_at(3.5)[0].layers[0].content, LayerContent::Nested { frames, .. } if frames.len() == 2), "文字は、描かない");
    }

    /// 自作のトランジションと、反対の端のフェードが重なっても、濃さが跳ばない
    #[test]
    fn own_transitions_keep_the_fade_of_the_other_edge() {
        use serde_json::json;
        let (mut ed, tl, clips) = switched(json!([{ "id": "t", "cels": [{ "at": 0, "items": [{ "type": "input", "which": "to" }] }] }]), 2);
        // 2 本目は 4〜6 秒。頭は 5 秒まで、終わりのフェードは 4.5 秒から
        let fade = Transition { kind: TransitionKind::CrossDissolve, duration: Rational::new(3, 2) };
        ed.apply(Command::SetClipTransition { timeline_id: tl.clone(), clip_id: clips[1].clone(), edge: lemonteavideo_core::command::TransitionEdge::Out, audio: false, transition: Some(fade) }).unwrap();
        let blue = |t: f64| colours(&ed, &tl, t, &[(100, 100)])[0][3] as i32;
        let v: Vec<i32> = (0..=20).map(|i| blue(4.3 + i as f64 * 0.05)).collect();
        assert!(v[0] == 255 && v.windows(2).all(|w| w[1] <= w[0] && w[0] - w[1] < 25), "{v:?}");
        assert!(v[13] < 200, "5 秒の手前でも、もう薄くなっている: {v:?}");
    }

    /// 色補正の「形」は、自作のトランジションで動く映像に付いていく
    #[test]
    fn windows_move_with_the_video() {
        use serde_json::json;
        let slide = |x: f64| json!([{ "id": "v", "type": "input", "which": "from", "x": x }]);
        let (mut ed, tl, clips) = switched(json!([{ "id": "f", "cels": [{ "at": 0, "tween": {}, "items": slide(0.0) }, { "at": 24, "items": slide(640.0) }] }]), 4);
        let frames = |ed: &Editor| match TimelineView::new(&ed.project, &tl).unwrap().frame_at(3.5).remove(0).layers.remove(0).content { LayerContent::Nested { frames, .. } => frames[0].layers[0].content.clone(), _ => panic!() };
        assert!(!matches!(frames(&ed), LayerContent::Nested { .. }), "形がなければ、置き方に掛け合わせる");
        let color: lemonteavideo_core::ColorCorrection = serde_json::from_value(json!({ "exposure": 1.0, "windows": [{ "x": 0.5, "y": 0.5, "w": 0.4, "h": 0.4 }] })).unwrap();
        assert!(crate::eyes::windows(&color), "{color:?}");
        ed.project.sequences.iter_mut().find(|s| s.id == tl).unwrap().tracks[0].clips.iter_mut().find(|c| c.id == clips[0]).unwrap().color = Some(color);
        assert!(matches!(frames(&ed), LayerContent::Nested { .. }), "形があれば、掛けたあとの絵を動かす");
    }
}
