//! FFmpeg ラッパー: プローブ、音声デコード、映像デコード、プロキシ作成コマンド。

// ほかの OS では、Windows でだけ使う部品が余る (docs/PORTING.md)
#![cfg_attr(any(not(windows), ltv_legacy), allow(dead_code))]

#[macro_use]
extern crate lemonteavideo_i18n;

pub mod asio;
pub mod audio;
pub mod audio_reader;
pub mod audio_speed;
pub mod autosync;
pub mod awake;
pub mod remux;
pub mod builder;
pub mod codecs;
pub mod container;
pub mod bulk_io;
pub mod child;
pub mod clock;
pub mod coreaudio_aac;
pub mod crash;
pub mod cursor;
pub mod cpu;
pub mod cut;
#[cfg(all(windows, not(ltv_legacy)))]
pub mod d3d12_read;
pub mod dll_search;
pub mod drive_queue;
pub mod eta;
pub mod master;
pub mod ffmpeg_exe;
pub mod folders;
pub mod formats;
pub mod fast_io;
pub mod fragile;
mod exact_rgb;
mod full_range;
mod narrow;
pub mod gpu_share;
pub mod hevc_tiles;
pub mod hw;
pub mod large;
pub mod encoders;
pub mod letterbox;
pub mod matte;
pub mod motion;
pub mod own_video;
pub mod midi;
pub mod parts;
pub mod passes;
pub mod peaks;
pub mod pcm_reader;
pub mod platform;
pub mod presets;
pub mod probe;
pub mod proxy;
pub mod proxy_check;
pub mod relink;
pub mod sample;
pub mod sites;
pub mod sound_cut;
pub mod source_fx;
pub mod submit_gate;
pub mod stabilize;
pub mod tile_encode;
pub mod tiles;
pub mod timemap;
pub mod tone;
pub mod turn;
pub mod vapoursynth;
pub mod still;
pub mod svg;
pub mod video;
pub mod vr;
pub mod vram;
pub mod sound_file;
pub mod wav_file;
pub mod wave;
pub mod wmv_encoder;

pub use ffmpeg_next as ffmpeg;

#[derive(Debug, thiserror::Error)]
pub enum MediaError {
    #[error("FFmpeg: {0}")]
    Ffmpeg(#[from] ffmpeg_next::Error),
    #[error("{0}")]
    Other(String),
    #[error("I/O: {0}")]
    Io(#[from] std::io::Error),
    /// 開こうとした素材のファイルがない（移した・名前を変えた・ドライブが外れている）
    #[error("{}", tr!("ファイルが見つかりません"))]
    Missing,
}

pub type Result<T> = std::result::Result<T, MediaError>;

static INIT: std::sync::Once = std::sync::Once::new();

/// FFmpeg を初期化する（何度呼んでもよい）。
pub fn init() {
    INIT.call_once(|| {
        ffmpeg_next::init().expect("FFmpeg の初期化に失敗");
        ffmpeg_next::log::set_level(ffmpeg_next::log::Level::Error);
    });
}

/// 素材のファイルを開く。ファイルがないときは `Missing` にする（FFmpeg の文は英語で、日本語の名前だと「Illegal byte sequence」になり、
/// ファイルがないことが分からない）
pub(crate) fn open_input(path: &std::path::Path) -> Result<ffmpeg_next::format::context::Input> {
    ffmpeg_next::format::input(path).map_err(|e| if path.exists() { e.into() } else { MediaError::Missing })
}

/// パケットの読み込みが終わったのが、ファイルの終わりでなく読み取りの失敗（ドライブが外れた・ネットワークが切れた・不良セクターなど）なら、
/// その理由。FFmpeg は読み取りの失敗も「もうパケットがない」として返すので、読み終わったところで確かめる
/// （確かめないと、そこから後ろが黒・無音のまま成功したことになる）
pub(crate) fn read_error(ictx: &ffmpeg_next::format::context::Input) -> Option<MediaError> {
    // SAFETY: Input が有効な AVFormatContext を保持している間だけ読む。url は 0 で終わる文字列か NULL
    unsafe {
        let c = &*ictx.as_ptr();
        if c.pb.is_null() {
            return None;
        }
        let e = (*c.pb).error;
        if e >= 0 || e == ffmpeg_next::ffi::AVERROR_EOF || e == ffmpeg_next::ffi::AVERROR_EXIT {
            return None;
        }
        let url = if c.url.is_null() { String::new() } else { std::ffi::CStr::from_ptr(c.url).to_string_lossy().into_owned() };
        Some(MediaError::Other(tf!("ファイルの途中で読めなくなりました ({}): {url}", ffmpeg_next::Error::from(e))))
    }
}

/// コンテナの開始時刻（秒）。メディア内時刻の原点として、映像・音声で共通に使う。
pub(crate) fn container_origin(ictx: &ffmpeg_next::format::context::Input) -> f64 {
    // SAFETY: Input が有効な AVFormatContext を保持している間だけ読む
    let s = unsafe { (*ictx.as_ptr()).start_time };
    if s == ffmpeg_next::ffi::AV_NOPTS_VALUE { 0.0 } else { s as f64 / ffmpeg_next::ffi::AV_TIME_BASE as f64 }
}

/// ストリームの音声のデコーダーを開く。パケットの時間の単位（pkt_timebase）を教えておく:
/// 先頭の捨てるサンプル（Opus の pre-skip、AAC の priming など）をデコーダーが捨てたとき、フレームの時刻もその分進める
/// ために要る。教えないと時刻が先頭のパケットのまま（Opus の .mkv で -7 ms）になり、そこから原点までのサンプルを
/// 余分に捨てて、音声が 6.5 ms ずれた
pub(crate) fn open_audio_decoder(st: &ffmpeg_next::format::stream::Stream) -> Result<ffmpeg_next::decoder::Audio> {
    let mut dec = ffmpeg_next::codec::context::Context::from_parameters(st.parameters())?.decoder();
    dec.set_packet_time_base(st.time_base());
    Ok(dec.audio()?)
}

/// ffmpeg の名前（"stereo"・"5.1" など）からチャンネルの並びを作る（標準の並びだけ。分からなければ None）
pub fn layout_from_name(name: &str) -> Option<ffmpeg_next::ChannelLayout> {
    let c = std::ffi::CString::new(name).ok()?;
    unsafe {
        let mut l: ffmpeg_next::ffi::AVChannelLayout = std::mem::zeroed();
        if ffmpeg_next::ffi::av_channel_layout_from_string(&mut l, c.as_ptr()) < 0 || l.order != ffmpeg_next::ffi::AVChannelOrder::AV_CHANNEL_ORDER_NATIVE {
            ffmpeg_next::ffi::av_channel_layout_uninit(&mut l);
            return None;
        }
        Some(ffmpeg_next::ChannelLayout(l))
    }
}

/// チャンネルレイアウト未指定のフレームに既定のレイアウトを設定する
/// （未指定のまま swr に渡すと、リサンプラー作成時の設定と食い違い "Input changed" になる）。
/// 特殊な並び（CUSTOM。フィルム順の 5.1 など）は、ふつうの並びで表せればそれに、表せなければ同じチャンネル数の既定の並びにする:
/// CUSTOM の並びは別に確保した表を指していて、ffmpeg-next はその場所だけを写すので、フレームより長く持つと解放済みのメモリを読む
pub(crate) fn normalize_layout(f: &mut ffmpeg_next::frame::Audio) {
    // SAFETY: このフレームが持つ並びを、FFmpeg の関数で作り直す（表も FFmpeg が解放する）
    unsafe {
        use ffmpeg_next::ffi::{AVChannelOrder, av_channel_layout_default, av_channel_layout_retype, av_channel_layout_uninit};
        let l = &mut (*f.as_mut_ptr()).ch_layout;
        if l.order == AVChannelOrder::AV_CHANNEL_ORDER_CUSTOM {
            let lossless = ffmpeg_next::ffi::AV_CHANNEL_LAYOUT_RETYPE_FLAG_LOSSLESS as i32;
            if av_channel_layout_retype(l, AVChannelOrder::AV_CHANNEL_ORDER_NATIVE, lossless) < 0 || l.order == AVChannelOrder::AV_CHANNEL_ORDER_CUSTOM {
                let n = l.nb_channels;
                av_channel_layout_uninit(l);
                av_channel_layout_default(l, n);
            }
        }
    }
    if f.channel_layout().is_empty() {
        let l = ffmpeg_next::ChannelLayout::default(f.channels() as i32);
        f.set_channel_layout(l);
    }
}

/// リサンプラーが未作成、または入力形式が途中で変わった場合 true
pub(crate) fn resampler_stale(r: Option<&ffmpeg_next::software::resampling::Context>, f: &ffmpeg_next::frame::Audio) -> bool {
    match r {
        None => true,
        Some(r) => {
            let i = r.input();
            i.format != f.format() || i.rate != f.rate() || i.channel_layout != f.channel_layout()
        }
    }
}

pub(crate) fn rational(r: ffmpeg_next::Rational) -> Option<lemonteavideo_core::Rational> {
    if r.denominator() == 0 || r.numerator() == 0 {
        None
    } else {
        Some(lemonteavideo_core::Rational::new(r.numerator() as i64, r.denominator() as i64))
    }
}

/// リサンプラーで 1 フレーム変換する。出力の大きさを毎回必要な分だけ確保する。
///
/// ffmpeg-next の `Context::run` は出力フレームが空のときだけ「入力と同じサンプル数」で確保し、
/// 2 回目以降は前回の出力のサンプル数を上限として使い回す。そのため、
/// - サンプルレートを上げる変換（48kHz → 96kHz など）では、出力が入力と同じ数に抑えられ、残りが溜まり続ける
/// - 最初のフレームが遅延で短いと、以後ずっとその数に抑えられる（48kHz → 8kHz で約 9% 足りなくなっていた）
/// という問題があったため、こちらを使う。
pub(crate) fn resample(ctx: &mut ffmpeg_next::software::resampling::Context, input: &ffmpeg_next::frame::Audio, out: &mut ffmpeg_next::frame::Audio) -> std::result::Result<(), ffmpeg_next::Error> {
    let cap = unsafe { ffmpeg_next::ffi::swr_get_out_samples(ctx.as_mut_ptr(), input.samples() as i32) }.max(0) as usize + 32;
    let d = *ctx.output();
    *out = ffmpeg_next::frame::Audio::new(d.format, cap, d.channel_layout);
    ctx.run(input, out).map(|_| ())
}