//! 音源に渡す、演奏のイベント。

use crate::Float;
use crate::fx::Ctx;
use crate::sampler::Inst;
use std::sync::Arc;

/// 1 つのイベント。`at` は、今作っているブロックの中の位置（サンプル）
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Event {
    pub at: u32,
    pub kind: Kind,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    /// 鳴らし始める。`note` は、止めるときに指す番号。`long` は音符の長さ（弾いている間など、まだ分からなければ無限大）、
    /// `past` は音符の途中から鳴らすときの、もう過ぎた分（どちらも秒。スライサーが使う）
    On { note: u32, key: u8, vel: f32, cents: f32, long: f32, past: f32 },
    Off { note: u32, key: u8 },
    /// コントロールチェンジ（値は 0〜1）
    Cc { cc: u8, value: f32 },
    /// ピッチベンド（1 = 音源の決まりの幅。ふつうは 2 半音。大きく曲げる曲では、1 を超える）
    Bend(f32),
    /// チャンネルプレッシャー（0〜1）
    Pressure(f32),
    /// 音源の値（`key` は音源が決めた番号）
    Param { key: u32, value: f64 },
    /// 送った値（`control` の番号）を、音源のはじめの値に戻す
    Rest(u8),
    /// 離しても鳴り続ける音も、すぐに消す。番号があれば、その音だけ。なければ、曲の音を全部（スライサーの、再生を止めたとき・試し弾きを離したとき）
    Hush(Option<u32>),
}

/// この番号からの音は、手で鳴らしたもの（MIDI キーボード・画面の鍵盤・試しの和音）。曲の音符は、これより前。
/// 曲を差し替えても、くり返しで頭に戻っても、止めない
pub const HAND: u32 = 0x8000_0000;

/// ピッチベンドとプレッシャーの番号（コントロールチェンジは、その番号のまま）
const BEND: u8 = 200;
const PRESSURE: u8 = 201;

impl Kind {
    /// 今、鍵を押した（離すまで、長さは分からない）
    pub fn press(note: u32, key: u8, vel: f32) -> Kind {
        Kind::On { note, key, vel, cents: 0.0, long: f32::INFINITY, past: 0.0 }
    }

    /// 送ったあと、次に送るまで効き続ける値の番号
    pub fn control(&self) -> Option<u8> {
        match self {
            Kind::Cc { cc, .. } => Some(*cc & 127),
            Kind::Bend(_) => Some(BEND),
            Kind::Pressure(_) => Some(PRESSURE),
            _ => None,
        }
    }

    /// 番号 `id` の値を `value` にするもの
    pub fn of(id: u8, value: f32) -> Kind {
        match id {
            BEND => Kind::Bend(value),
            PRESSURE => Kind::Pressure(value),
            cc => Kind::Cc { cc: cc & 127, value },
        }
    }
}

/// 音源
pub trait Instrument<S: Float>: Send {
    /// `out`（左, 右）の `n` サンプルに、音を足す
    fn process(&mut self, events: &[Event], out: [&mut [S]; 2]);
    /// 次の `process` の、曲の中での位置（曲に合わせて動く、外部のプラグインのために）
    fn place(&mut self, _ctx: &Ctx) {}
    /// オートメーションで動かしている値の番号（ここにない値は、動かす前に戻す）
    fn lanes(&mut self, _ids: &[u32]) {}
    /// 実体の番号（`Parts::tag` と違えば、作り直す）
    fn tag(&self) -> u64 {
        0
    }
    /// 音色を差し替える。鳴っている音は、そのまま続ける（サンプラーだけ。`Parts::swap` から）
    fn swap(&mut self, _inst: Arc<Inst>, _tag: u64) {}
    /// 鳴っている音をすぐ止めて、はじめの状態に
    fn reset(&mut self);
    /// 遅れ（サンプル）
    fn latency(&self) -> u32 {
        0
    }
    /// まだ鳴っているか（余韻も）
    fn active(&self) -> bool;
}
