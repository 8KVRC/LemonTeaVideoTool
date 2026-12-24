//! 音声の内部処理の型（32-bit float / 64-bit float）。読み込み（`audio_reader::AudioReader`）・ミキサー・リミッター・
//! 書き出しの一時ファイルを、タイムラインの設定（`lemonteavideo_core::AudioProcessing`）の型で通すために使う。

use ffmpeg_next as ff;
use std::ops::{Add, AddAssign, Div, Mul, Sub};

pub trait Sample: Copy + Default + PartialOrd + Send + Sync + std::fmt::Debug + 'static + Add<Output = Self> + Sub<Output = Self> + Mul<Output = Self> + Div<Output = Self> + AddAssign {
    const ZERO: Self;
    const ONE: Self;
    /// 1 サンプルのバイト数
    const BYTES: usize;
    /// ffmpeg の生の入力の形式（`-f` の値）
    const RAW: &'static str;
    /// FFmpeg のリサンプラーの出力の形式（インターリーブ）
    fn ff_format() -> ff::format::Sample;
    fn from_f64(v: f64) -> Self;
    fn to_f64(self) -> f64;
    fn from_f32(v: f32) -> Self;
    fn to_f32(self) -> f32;
    fn abs(self) -> Self;
    fn write_le(self, out: &mut Vec<u8>);
    fn read_le(b: &[u8]) -> Self;
    /// f32 の並びならそのまま（測るときに変換しないため）
    fn as_f32(s: &[Self]) -> Option<&[f32]>;
    fn as_f64(s: &[Self]) -> Option<&[f64]>;

    fn max(self, o: Self) -> Self {
        if o > self { o } else { self }
    }
    fn clamp(self, lo: Self, hi: Self) -> Self {
        if self < lo {
            lo
        } else if self > hi {
            hi
        } else {
            self
        }
    }
}

impl Sample for f32 {
    const ZERO: Self = 0.0;
    const ONE: Self = 1.0;
    const BYTES: usize = 4;
    const RAW: &'static str = "f32le";
    fn ff_format() -> ff::format::Sample {
        ff::format::Sample::F32(ff::format::sample::Type::Packed)
    }
    fn from_f64(v: f64) -> Self {
        v as f32
    }
    fn to_f64(self) -> f64 {
        self as f64
    }
    fn from_f32(v: f32) -> Self {
        v
    }
    fn to_f32(self) -> f32 {
        self
    }
    fn abs(self) -> Self {
        f32::abs(self)
    }
    fn write_le(self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.to_le_bytes());
    }
    fn read_le(b: &[u8]) -> Self {
        f32::from_le_bytes([b[0], b[1], b[2], b[3]])
    }
    fn as_f32(s: &[Self]) -> Option<&[f32]> {
        Some(s)
    }
    fn as_f64(_: &[Self]) -> Option<&[f64]> {
        None
    }
}

impl Sample for f64 {
    const ZERO: Self = 0.0;
    const ONE: Self = 1.0;
    const BYTES: usize = 8;
    const RAW: &'static str = "f64le";
    fn ff_format() -> ff::format::Sample {
        ff::format::Sample::F64(ff::format::sample::Type::Packed)
    }
    fn from_f64(v: f64) -> Self {
        v
    }
    fn to_f64(self) -> f64 {
        self
    }
    fn from_f32(v: f32) -> Self {
        v as f64
    }
    fn to_f32(self) -> f32 {
        self as f32
    }
    fn abs(self) -> Self {
        f64::abs(self)
    }
    fn write_le(self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.to_le_bytes());
    }
    fn read_le(b: &[u8]) -> Self {
        f64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]])
    }
    fn as_f32(_: &[Self]) -> Option<&[f32]> {
        None
    }
    fn as_f64(s: &[Self]) -> Option<&[f64]> {
        Some(s)
    }
}
