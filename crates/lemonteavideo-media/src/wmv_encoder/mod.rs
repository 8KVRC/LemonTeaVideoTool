//! WMV 9・VC-1 のエンコーダー (OS に入っているもの)。
//!
//! FFmpeg には、この 2 つを作る機能がない (読むのはできる。作れるのは、その前の WMV 7・8 まで)。Windows には、Media Foundation の
//! 部品として入っているので、それを使う。
//!
//! **OS に頼る所は `imp` だけ**にして、あとから分けられるようにしてある。`imp` に要るのは、
//! - `Encoder::open(&Settings) -> Result<Encoder, String>`
//! - `Encoder::header(&self) -> &[u8]` (コンテナに書く、デコーダーの設定)
//! - `Encoder::push(&mut self, コマ, &mut Vec<Packet>)`・`Encoder::finish(self, &mut Vec<Packet>)`
//!
//! Linux・Mac などでは `available` が false を返す (「変換」では VC-1 を選べなくなり、WMV は FFmpeg の WMV 8 で作る)。
//! ほかの OS で使えるエンコーダーが見つかったら、`imp` をもう 1 つ足す。
//!
//! コマは、FFmpeg から圧縮しない形 (yuv420p) で受け取り、できた映像だけを MKV に書く。音声と一緒にするのは使う側 (「変換」の `exec`)。

#[cfg(all(windows, not(ltv_legacy)))]
#[path = "windows.rs"]
mod imp;
#[cfg(ltv_legacy)]
#[path = "dmo.rs"]
mod imp;
#[cfg(not(windows))]
#[path = "none.rs"]
mod imp;

use ffmpeg_next as ff;
use lemonteavideo_core::{ColorSpace, Rational};
use std::path::Path;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

/// 形式
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Kind {
    /// WMV 9 (VC-1 のメインプロファイル。印は WMV3)
    Wmv9,
    /// VC-1 のアドバンストプロファイル (印は WVC1)
    Vc1,
}

impl Kind {
    pub const ALL: [Kind; 2] = [Kind::Wmv9, Kind::Vc1];

    /// `-c:v` に書く名前。FFmpeg にはないが、Media Foundation のほかのエンコーダー (`h264_mf` など) と同じ付け方にしてある
    pub fn encoder(self) -> &'static str {
        match self {
            Kind::Wmv9 => "wmv3_mf",
            Kind::Vc1 => "vc1_mf",
        }
    }

    pub fn from_encoder(name: &str) -> Option<Kind> {
        Kind::ALL.into_iter().find(|k| k.encoder() == name)
    }

    fn codec(self) -> ff::codec::Id {
        match self {
            Kind::Wmv9 => ff::codec::Id::WMV3,
            Kind::Vc1 => ff::codec::Id::VC1,
        }
    }
}

/// 画質の決め方
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Rate {
    /// 画質を一定に (1〜100)
    Quality(u32),
    /// 平均のビットレート (bps) に。`buffer_ms` は、多い所と少ない所をならす長さ
    Average { bps: u32, buffer_ms: u32 },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub kind: Kind,
    pub width: u32,
    pub height: u32,
    pub fps: Rational,
    pub rate: Rate,
    /// キーフレームの間隔の上限 (秒)
    pub key_seconds: f64,
    /// 色の印 (MKV に書く): 行列と、原色・曲線
    pub color: ColorSpace,
    pub primaries: ColorSpace,
}

/// 符号化した 1 コマ
#[derive(Clone, Debug, PartialEq)]
pub struct Packet {
    /// 何コマ目か (0 から)
    pub frame: i64,
    pub key: bool,
    pub data: Vec<u8>,
}

/// この PC で使えるか (1 度確かめたら覚える)
pub fn available(kind: Kind) -> bool {
    static FOUND: [OnceLock<bool>; 2] = [const { OnceLock::new() }; 2];
    *FOUND[kind as usize].get_or_init(|| works(&Settings { kind, width: 320, height: 240, fps: Rational::integer(30), rate: Rate::Quality(80), key_seconds: 4.0, color: ColorSpace::Bt709, primaries: ColorSpace::Bt709 }))
}

/// この設定で開けるか (大きすぎるものなどは開けない)
pub fn works(s: &Settings) -> bool {
    match imp::Encoder::open(s) {
        Ok(_) => true,
        Err(e) => {
            eprintln!("{:?} のエンコーダーは使えません ({}x{}): {e}", s.kind, s.width, s.height);
            false
        }
    }
}

/// `next` から圧縮しないコマ (yuv420p。幅と高さは偶数) を 1 つずつ受け取り、符号化して `out` (MKV) に書く。`next` は、渡した所に 1 コマを書いて
/// true を返し、終わりなら false を返す。`on_frame` には、受け取ったコマの数を渡す。返すのは、書いたコマの数
pub fn encode(next: &mut dyn FnMut(&mut [u8]) -> std::io::Result<bool>, s: &Settings, out: &Path, cancel: &AtomicBool, on_frame: &mut dyn FnMut(u64)) -> Result<u64, String> {
    let mut enc = imp::Encoder::open(s)?;
    let mut mux = Mux::new(out, s, enc.header()).map_err(|e| e.to_string())?;
    let mut frame = vec![0u8; s.width as usize * s.height as usize * 3 / 2];
    let (mut packets, mut n) = (Vec::new(), 0u64);
    while next(&mut frame).map_err(|e| e.to_string())? {
        if cancel.load(Ordering::Relaxed) {
            return Err(tr!("中止しました").into());
        }
        enc.push(&frame, &mut packets)?;
        packets.drain(..).try_for_each(|p| mux.write(&p)).map_err(|e| e.to_string())?;
        n += 1;
        on_frame(n);
    }
    enc.finish(&mut packets)?;
    packets.drain(..).try_for_each(|p| mux.write(&p)).map_err(|e| e.to_string())?;
    mux.finish().map_err(|e| e.to_string())
}

/// 映像 1 本だけの MKV
struct Mux {
    out: ff::format::context::Output,
    /// 1 コマの長さ・書くときの時刻の単位
    frame: ff::Rational,
    unit: ff::Rational,
    written: u64,
}

impl Mux {
    fn new(path: &Path, s: &Settings, header: &[u8]) -> Result<Mux, ff::Error> {
        use ff::ffi;
        crate::init();
        let mut out = ff::format::output_as(path, "matroska")?;
        let fps = ff::Rational::new(s.fps.num() as i32, s.fps.den() as i32);
        let mut st = out.add_stream(ff::encoder::find(ff::codec::Id::None))?;
        st.set_time_base(fps.invert());
        st.set_avg_frame_rate(fps);
        st.set_rate(fps);
        let (primaries, trc) = match s.primaries {
            ColorSpace::Bt601 => (ffi::AVColorPrimaries::AVCOL_PRI_SMPTE170M, ffi::AVColorTransferCharacteristic::AVCOL_TRC_SMPTE170M),
            _ => (ffi::AVColorPrimaries::AVCOL_PRI_BT709, ffi::AVColorTransferCharacteristic::AVCOL_TRC_BT709),
        };
        let matrix = if s.color == ColorSpace::Bt601 { ffi::AVColorSpace::AVCOL_SPC_SMPTE170M } else { ffi::AVColorSpace::AVCOL_SPC_BT709 };
        // SAFETY: 作ったばかりのストリームの codecpar を埋める (extradata は av_mallocz で取り、codecpar が解放する)
        unsafe {
            let p = &mut *(*st.as_mut_ptr()).codecpar;
            p.codec_type = ffi::AVMediaType::AVMEDIA_TYPE_VIDEO;
            p.codec_id = s.kind.codec().into();
            (p.width, p.height) = (s.width as i32, s.height as i32);
            p.format = ffi::AVPixelFormat::AV_PIX_FMT_YUV420P as i32;
            (p.color_primaries, p.color_trc, p.color_space, p.color_range) = (primaries, trc, matrix, ffi::AVColorRange::AVCOL_RANGE_MPEG);
            if !header.is_empty() {
                p.extradata = ffi::av_mallocz(header.len() + ffi::AV_INPUT_BUFFER_PADDING_SIZE as usize) as *mut u8;
                if p.extradata.is_null() {
                    return Err(ff::Error::Other { errno: ff::error::ENOMEM });
                }
                std::ptr::copy_nonoverlapping(header.as_ptr(), p.extradata, header.len());
                p.extradata_size = header.len() as i32;
            }
        }
        out.write_header()?;
        let unit = out.stream(0).ok_or(ff::Error::StreamNotFound)?.time_base();
        Ok(Mux { out, frame: fps.invert(), unit, written: 0 })
    }

    fn write(&mut self, p: &Packet) -> Result<(), ff::Error> {
        let mut k = ff::Packet::copy(&p.data);
        k.set_pts(Some(p.frame));
        k.set_dts(Some(p.frame));
        k.set_duration(1);
        if p.key {
            k.set_flags(ff::packet::Flags::KEY);
        }
        k.rescale_ts(self.frame, self.unit);
        k.set_stream(0);
        self.written += 1;
        k.write_interleaved(&mut self.out)
    }

    fn finish(mut self) -> Result<u64, ff::Error> {
        self.out.write_trailer()?;
        Ok(self.written)
    }
}

#[cfg(test)]
mod tests;
