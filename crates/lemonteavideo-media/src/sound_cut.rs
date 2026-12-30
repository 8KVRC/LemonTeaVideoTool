//! 音声だけのファイルの、無劣化の切り出し（高速編集）。
//!
//! - **可逆の形式**（PCM・FLAC・ALAC・WavPack など。`Exact::Samples`）: サンプル単位。元のサンプルを変換せずに読み（`pcm_reader`）、可逆の形式で
//!   書くので、値はすべて同じ。いくつつないでも、可逆の別の形式にしても同じ
//! - **MP3・AAC（M4A）・Opus**（`Exact::Tagged`）: 圧縮したデータをそのまま写す。切り口はパケット（約 0.02 秒）の途中になるので、前のパケットから
//!   入れて（デコーダーは、前のパケットがないと正しい音を出せない）、鳴らし始める所と終わる所を、その形式のタグに書く
//!   （MP3 = LAME タグの遅れと余り、M4A = 編集リスト、Opus = pre-skip と最後の位置）。タグを読む再生ソフトでは 1 サンプルまで合う
//! - **そのほか**（`Exact::Packets`）: パケット単位（ここでは扱わない。`cut` で写す）

use crate::pcm_reader::{PcmReader, PcmSample, is_lossless, pcm_format};
use crate::{MediaError, Result, init};
use ffmpeg_next as ff;
use std::collections::VecDeque;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

/// 切り口の細かさ
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Exact {
    /// サンプル単位（可逆の形式）
    Samples,
    /// 圧縮したデータのまま、タグでサンプル単位に
    Tagged,
    /// パケット単位
    Packets,
}

/// 調べた音声
#[derive(Clone, Debug, PartialEq)]
pub struct Sound {
    pub codec: String,
    pub rate: u32,
    pub channels: u32,
    pub exact: Exact,
    /// 1 つのパケットの長さ（秒。分からなければ 0）
    pub packet: f64,
    /// 可逆の形式の、サンプルの深さ
    pub sample: Option<PcmSample>,
}

fn other(e: impl Into<String>) -> MediaError {
    MediaError::Other(e.into())
}

/// `path` の音声 `stream` を調べる
pub fn look(path: &Path, stream: usize) -> Result<Sound> {
    init();
    let f = pcm_format(path, Some(stream))?;
    let ictx = ff::format::input(path)?;
    // SAFETY: 開いた入力の項目を読むだけ
    let frame = ictx.stream(stream).map_or(0, |s| unsafe { (*s.parameters().as_ptr()).frame_size }) as f64;
    let exact = match f.codec.as_str() {
        c if is_lossless(c) && f.sample.is_ok() => Exact::Samples,
        "mp3" | "aac" | "opus" => Exact::Tagged,
        _ => Exact::Packets,
    };
    let packet = match f.codec.as_str() {
        "mp3" if frame <= 0.0 => if f.rate >= 32000 { 1152.0 } else { 576.0 },
        "opus" if frame <= 0.0 => 960.0,
        "aac" if frame <= 0.0 => 1024.0,
        _ => frame.max(0.0),
    } / f.rate.max(1) as f64;
    Ok(Sound { sample: f.sample.ok().filter(|_| exact == Exact::Samples), codec: f.codec, rate: f.rate, channels: f.channels, exact, packet })
}

/// 可逆の音声を書ける拡張子と、そのエンコーダー（深さ `s` が入らなければ None）
pub fn lossless_encoder(ext: &str, s: PcmSample) -> Option<&'static str> {
    Some(match ext.to_ascii_lowercase().as_str() {
        "wav" | "w64" => s.pcm_codec(),
        "aif" | "aiff" => match s {
            PcmSample::U8 => return None,
            PcmSample::S16 => "pcm_s16be",
            PcmSample::S24 => "pcm_s24be",
            PcmSample::S32 => "pcm_s32be",
            PcmSample::F32 => "pcm_f32be",
            PcmSample::F64 => "pcm_f64be",
        },
        "flac" if s.flac_ok() => "flac",
        "wv" if s.wavpack_ok() => "wavpack",
        "m4a" if matches!(s, PcmSample::S16 | PcmSample::S24) => "alac",
        _ => return None,
    })
}

/// 画面に並べる、可逆の音声の書き出し先
pub const LOSSLESS_EXT: [&str; 5] = ["wav", "aiff", "flac", "wv", "m4a"];

/// 圧縮したデータのまま写して、タグで合わせられる拡張子
pub fn tagged_ext(codec: &str) -> Option<&'static str> {
    Some(match codec {
        "mp3" => "mp3",
        "aac" => "m4a",
        "opus" => "opus",
        _ => return None,
    })
}

/// 切り出す範囲（秒。素材の中の時刻）
#[derive(Clone, Debug, PartialEq)]
pub struct Piece {
    pub path: PathBuf,
    pub stream: usize,
    pub start: f64,
    pub end: f64,
}

/// このやり方で書けるか: 全部が同じ形の可逆の音声で、`output` が可逆の形式。または、1 つだけで、圧縮したまま写せる形式
pub fn can(pieces: &[Piece], output: &Path) -> bool {
    let ext = output.extension().unwrap_or_default().to_string_lossy().to_ascii_lowercase();
    let Some(first) = pieces.first().and_then(|p| look(&p.path, p.stream).ok()) else { return false };
    match first.exact {
        Exact::Samples => {
            let same = |p: &Piece| look(&p.path, p.stream).is_ok_and(|s| (s.sample, s.rate, s.channels) == (first.sample, first.rate, first.channels));
            first.sample.is_some_and(|s| lossless_encoder(&ext, s).is_some()) && pieces[1..].iter().all(same)
        }
        Exact::Tagged => pieces.len() == 1 && tagged_ext(&first.codec) == Some(ext.as_str()),
        Exact::Packets => false,
    }
}

/// `pieces` を順につないで `output` に書く（`can` で確かめてから）
pub fn write(ffmpeg: &Path, pieces: &[Piece], output: &Path, cancel: &AtomicBool, progress: &mut dyn FnMut(f64)) -> std::result::Result<(), String> {
    let first = pieces.first().ok_or(tr!("区間がありません"))?;
    let s = look(&first.path, first.stream).map_err(|e| e.to_string())?;
    if s.exact == Exact::Tagged {
        return copy_tagged(first, s.rate, output, cancel, progress).map_err(|e| e.to_string());
    }
    write_lossless(ffmpeg, pieces, &s, output, cancel, progress)
}

fn samples(p: &Piece, rate: u32) -> (i64, i64) {
    let at = |t: f64| (t.max(0.0) * rate as f64).round() as i64;
    (at(p.start), at(p.end).max(at(p.start)))
}

fn write_lossless(ffmpeg: &Path, pieces: &[Piece], s: &Sound, output: &Path, cancel: &AtomicBool, progress: &mut dyn FnMut(f64)) -> std::result::Result<(), String> {
    let sample = s.sample.ok_or(tr!("可逆の音声ではありません"))?;
    // 途中の名前（`~123-a.flac`）でも、拡張子は同じ
    let ext = output.extension().unwrap_or_default().to_string_lossy().to_ascii_lowercase();
    let codec = lossless_encoder(&ext, sample).ok_or_else(|| tf!(".{ext} には、このビット深度 ({}) の音声を入れられません", sample.label()))?;
    let total: i64 = pieces.iter().map(|p| samples(p, s.rate)).map(|(a, b)| b - a).sum();
    let mut a: Vec<String> = ["-hide_banner", "-y", "-loglevel", "error", "-nostats", "-progress", "pipe:1", "-f", sample.raw_format(), "-ar"].map(String::from).to_vec();
    a.extend([s.rate.to_string(), "-ac".into(), s.channels.to_string()]);
    if let Some(l) = pcm_format(&pieces[0].path, Some(pieces[0].stream)).ok().and_then(|f| f.layout) {
        a.extend(["-channel_layout".into(), l]);
    }
    a.extend(["-i".into(), "pipe:0".into(), "-i".into(), pieces[0].path.to_string_lossy().into_owned(), "-map".into(), "0:a:0".into(), "-map_metadata".into(), "1".into(), "-map_chapters".into(), "-1".into(), "-c:a".into(), codec.into()]);
    // 32 ビットに広げて渡るので、24 ビットのまま入れる
    if sample == PcmSample::S24 && !codec.starts_with("pcm_") {
        a.extend(["-sample_fmt", if codec == "flac" { "s32" } else { "s32p" }, "-bits_per_raw_sample", "24"].map(String::from));
    }
    match ext.as_str() {
        "wav" => a.extend(["-rf64", "auto"].map(String::from)),
        // 曲名などを、AIFF の ID3 に
        "aif" | "aiff" => a.extend(["-write_id3v2", "1"].map(String::from)),
        _ => {}
    }
    a.push(output.to_string_lossy().into_owned());
    let list = pieces.to_vec();
    let rate = s.rate;
    let feed: crate::proxy::Feeder = Box::new(move |mut to, stop| {
        for p in &list {
            let (from, end) = samples(p, rate);
            let mut r = PcmReader::open(&p.path, Some(p.stream), sample).map_err(|e| e.to_string())?;
            r.seek(from).map_err(|e| e.to_string())?;
            let mut at = from;
            let mut buf = Vec::new();
            while at < end {
                if stop.load(Ordering::Relaxed) {
                    return Ok(());
                }
                let n = (end - at).min(1 << 16);
                buf.clear();
                r.read(n as usize, &mut buf).map_err(|e| e.to_string())?;
                to.write_all(&buf).map_err(|e| e.to_string())?;
                at += n;
            }
        }
        Ok(())
    });
    crate::proxy::run_on_fed(ffmpeg, &a, total as f64 / rate as f64, None, cancel, progress, Some(feed))
}

/// 写すパケットと、その始まり・長さ（サンプル。ストリームの時刻）
type Held = (ff::Packet, i64, i64);

/// MP3 のパケットの、前のパケットに残した音のデータの量（main_data_begin）と、このパケットの音のデータの量（バイト）
fn mp3_reservoir(d: &[u8]) -> Option<(usize, usize)> {
    if d.len() < 6 || d[0] != 0xff || d[1] & 0xe0 != 0xe0 {
        return None;
    }
    let mpeg1 = d[1] & 0x18 == 0x18;
    let mono = d[3] & 0xc0 == 0xc0;
    let head = 4 + if d[1] & 1 == 0 { 2 } else { 0 };
    let side = match (mpeg1, mono) {
        (true, false) => 32,
        (true, true) | (false, false) => 17,
        (false, true) => 9,
    };
    let b = d.get(head..head + 2)?;
    let begin = if mpeg1 { (b[0] as usize) << 1 | (b[1] >> 7) as usize } else { b[0] as usize };
    Some((begin, d.len().saturating_sub(head + side)))
}

/// 前から入れておくパケットの数: `held` の最後が、鳴らし始める所の入ったパケット
fn preroll(codec: ff::codec::Id, held: &VecDeque<Held>, from: i64) -> usize {
    let last = held.len() - 1;
    match codec {
        ff::codec::Id::MP3 => {
            // 1 つ前のパケット（波のつなぎ目の片側）が、正しくほどけるだけの前のデータ。LAME タグに書ける遅れは 4095 サンプルまで
            let need = held.get(last.wrapping_sub(1)).and_then(|h| mp3_reservoir(h.0.data()?)).map_or(0, |x| x.0);
            let mut have = 0;
            let mut n = 1.min(last);
            while n < last && have < need {
                let Some(h) = held.get(last - n - 1).filter(|h| from - h.1 <= 4095 + 529) else { break };
                have += h.0.data().and_then(mp3_reservoir).map_or(0, |x| x.1);
                n += 1;
            }
            n
        }
        // 80 ミリ秒（規格のすすめ）
        ff::codec::Id::OPUS => (0..=last).rev().find(|i| from - held[*i].1 >= 3840).map_or(last, |i| last - i),
        _ => 2.min(last),
    }
}

/// 圧縮したデータのまま `p` の範囲を写し、鳴らし始める所と終わる所をタグに書く
fn copy_tagged(p: &Piece, rate: u32, output: &Path, cancel: &AtomicBool, progress: &mut dyn FnMut(f64)) -> Result<()> {
    init();
    let mut ictx = ff::format::input(&p.path)?;
    let origin = crate::container_origin(&ictx);
    let (par, tb, codec) = {
        let st = ictx.stream(p.stream).ok_or_else(|| other(tf!("ストリーム {} がありません", p.stream)))?;
        (st.parameters(), st.time_base(), st.parameters().id())
    };
    let unit = |v: i64| (v as f64 * f64::from(tb) * rate as f64).round() as i64;
    // 範囲を、ストリームの時刻（サンプル）に
    let shift = (origin * rate as f64).round() as i64;
    let (a, b) = samples(p, rate);
    let (from, to) = (a + shift, b + shift);
    if to <= from {
        return Err(other(tr!("区間がありません")));
    }
    // 鳴らし始める所の入ったパケットまで、前のパケットを少しずつ覚えながら進む
    let mut held: VecDeque<Held> = VecDeque::new();
    let mut packets = ictx.packets();
    let mut next = 0i64;
    let mut read = |next: &mut i64| -> Option<Held> {
        for (s, pk) in packets.by_ref() {
            if s.index() == p.stream && pk.size() > 0 {
                let at = pk.pts().or(pk.dts()).map_or(*next, unit);
                let len = unit(pk.duration()).max(1);
                *next = at + len;
                return Some((pk, at, len));
            }
        }
        None
    };
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(other(tr!("中止しました")));
        }
        let h = read(&mut next).ok_or_else(|| other(tr!("区間の始まりが、音声の終わりより後ろです")))?;
        let hit = h.1 + h.2 > from;
        held.push_back(h);
        if hit {
            break;
        }
        while held.len() > 16 {
            held.pop_front();
        }
    }
    let n = preroll(codec, &held, from);
    held.drain(..held.len() - 1 - n);
    let skip = from - held[0].1;

    let mut octx = ff::format::output(output)?;
    octx.set_metadata(ictx_metadata(&p.path));
    let index = {
        let mut ost = octx.add_stream(ff::encoder::find(ff::codec::Id::None))?;
        ost.set_parameters(par);
        ost.set_time_base(ff::Rational(1, rate as i32));
        // SAFETY: 今作った出力のストリームの項目を書く
        unsafe {
            let c = (*ost.as_mut_ptr()).codecpar;
            (*c).codec_tag = 0;
            (*c).initial_padding = skip as i32;
            if codec == ff::codec::Id::OPUS && (*c).extradata_size >= 19 {
                // OpusHead の pre-skip
                let e = std::slice::from_raw_parts_mut((*c).extradata, (*c).extradata_size as usize);
                e[10..12].copy_from_slice(&(skip.clamp(0, 65535) as u16).to_le_bytes());
            }
        }
        ost.index()
    };
    // SAFETY: 頭の負の時刻（鳴らさない分）を、そのまま書き手に渡す
    unsafe { (*octx.as_mut_ptr()).avoid_negative_ts = 0 };
    octx.write_header()?;
    let otb = octx.stream(index).map_or(ff::Rational(1, rate as i32), |s| s.time_base());
    let base = held[0].1;
    let mut first = true;
    let total = (to - from).max(1) as f64;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(other(tr!("中止しました")));
        }
        let Some((mut pk, at, len)) = held.pop_front().or_else(|| read(&mut next)) else { break };
        let over = (at + len - to).max(0);
        let last = over > 0 || at + len == to;
        let (pts, dur) = (at - base - skip, len - if last { over } else { 0 });
        pk.set_stream(index);
        pk.set_position(-1);
        pk.set_pts(Some(pts));
        pk.set_dts(Some(pts));
        pk.set_duration(dur);
        if codec == ff::codec::Id::MP3 && (first || last) {
            skip_samples(&mut pk, if first { skip as u32 } else { 0 }, if last { over as u32 } else { 0 });
        }
        pk.rescale_ts(ff::Rational(1, rate as i32), otb);
        pk.write_interleaved(&mut octx)?;
        first = false;
        progress(((at + len - from).max(0) as f64 / total).min(1.0));
        if last {
            break;
        }
    }
    octx.write_trailer()?;
    Ok(())
}

/// 曲名など（ファイルと、音声のストリームのもの。Ogg はストリームの側に書いてある）
fn ictx_metadata(path: &Path) -> ff::Dictionary<'static> {
    let mut d = ff::Dictionary::new();
    if let Ok(i) = ff::format::input(path) {
        let own = i.streams().best(ff::media::Type::Audio).map(|s| s.metadata().iter().map(|(k, v)| (k.to_string(), v.to_string())).collect::<Vec<_>>()).unwrap_or_default();
        let all = i.metadata().iter().map(|(k, v)| (k.to_string(), v.to_string())).collect::<Vec<_>>();
        for (k, v) in own.into_iter().chain(all).filter(|(k, _)| !["encoder", "major_brand", "minor_version", "compatible_brands", "handler_name", "vendor_id"].contains(&k.to_ascii_lowercase().as_str())) {
            d.set(&k, &v);
        }
    }
    d
}

/// パケットに「頭から `head`、終わりから `tail` サンプルは鳴らさない」を付ける（MP3 の書き手が LAME タグに書く）
fn skip_samples(pk: &mut ff::Packet, head: u32, tail: u32) {
    use ff::packet::Mut;
    // SAFETY: 新しく確保した場所に、決まりの 10 バイトを書く
    unsafe {
        let d = ff::ffi::av_packet_new_side_data(pk.as_mut_ptr(), ff::ffi::AVPacketSideDataType::AV_PKT_DATA_SKIP_SAMPLES, 10);
        if !d.is_null() {
            let s = std::slice::from_raw_parts_mut(d, 10);
            s[..4].copy_from_slice(&head.to_le_bytes());
            s[4..8].copy_from_slice(&tail.to_le_bytes());
            s[8..].fill(0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio_reader::AudioReader;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ltv-soundcut-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// 音の高さの変わる音と、少しの雑音（同じ所がない）
    fn make(d: &Path, name: &str, args: &[&str]) -> PathBuf {
        let out = d.join(name);
        let mut a = vec!["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i", "aevalsrc=0.4*sin(2*PI*(220+40*t)*t)+0.05*random(0)|0.4*sin(2*PI*(330+25*t)*t):s=48000:d=6"];
        a.extend(args);
        let o = out.to_string_lossy().into_owned();
        a.push(&o);
        let ok = std::process::Command::new(crate::builder::find_ffmpeg()).args(&a).status().unwrap().success();
        assert!(ok, "{name}");
        out
    }

    fn all(p: &Path, rate: u32) -> Vec<f32> {
        let mut r = AudioReader::<f32>::open_as(p, None, rate, 2).unwrap();
        let mut v = Vec::new();
        while !r.ended() && v.len() < rate as usize * 2 * 20 {
            r.read(4096, &mut v).unwrap();
        }
        v
    }

    fn cut(p: &Path, out: &Path, ranges: &[(f64, f64)]) {
        let i = crate::cut::streams(p).unwrap().iter().find(|s| s.kind == crate::cut::StreamKind::Audio).unwrap().index;
        let v: Vec<Piece> = ranges.iter().map(|r| Piece { path: p.into(), stream: i, start: r.0, end: r.1 }).collect();
        assert!(can(&v, out), "{}", out.display());
        write(&crate::builder::find_ffmpeg(), &v, out, &AtomicBool::new(false), &mut |_| {}).unwrap();
    }

    fn length(p: &Path) -> f64 {
        crate::probe::probe(p).unwrap().duration.as_f64()
    }

    /// 可逆の形式: いくつつないでも、別の可逆の形式にしても、値は全部同じ
    #[test]
    fn lossless_pieces_keep_every_sample() {
        let d = dir("lossless");
        for (name, args, exts) in [
            ("a.wav", vec!["-c:a", "pcm_s24le"], vec!["wav", "aiff", "flac", "wv", "m4a"]),
            ("b.flac", vec!["-c:a", "flac", "-sample_fmt", "s16"], vec!["flac", "wav", "m4a"]),
            ("c.wav", vec!["-c:a", "pcm_f32le"], vec!["wav", "wv", "aiff"]),
        ] {
            let src = make(&d, name, &args);
            let i = look(&src, 0).unwrap();
            assert_eq!((i.exact, i.rate, i.channels), (Exact::Samples, 48000, 2), "{name}");
            let whole = all(&src, 48000);
            let at = |t: f64| (t * 48000.0).round() as usize * 2;
            let want = [&whole[at(1.23457)..at(2.5)], &whole[at(0.1)..at(0.3)]].concat();
            for ext in exts {
                let out = d.join(format!("{name}.out.{ext}"));
                cut(&src, &out, &[(1.23457, 2.5), (0.1, 0.3)]);
                let got = all(&out, 48000);
                assert_eq!(got[..want.len()], want[..], "{name} → {ext}");
                assert!((length(&out) - want.len() as f64 / 96000.0).abs() < 1e-4, "{name} → {ext}: {}", length(&out));
                let (x, y) = (look(&out, 0).unwrap().sample, i.sample);
                assert_eq!(x, y, "{ext}: 深さも同じ");
            }
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    /// 圧縮したデータのまま: 頭も終わりも 1 サンプルまで合い、音も同じ（すぐ前のパケットがないと変わる所を除く）
    #[test]
    fn compressed_sounds_are_cut_to_the_sample() {
        let d = dir("tagged");
        for (name, args) in [
            ("a.mp3", vec!["-c:a", "libmp3lame", "-b:a", "320k"]),
            ("v.mp3", vec!["-c:a", "libmp3lame", "-q:a", "4"]),
            ("a.m4a", vec!["-c:a", "aac", "-b:a", "192k"]),
            ("a.opus", vec!["-c:a", "libopus", "-b:a", "160k"]),
        ] {
            let src = make(&d, name, &args);
            assert_eq!(look(&src, 0).unwrap().exact, Exact::Tagged, "{name}");
            let whole = all(&src, 48000);
            for (s, e) in [(1.23457, 3.33333), (0.0, 0.5), (2.0, 5.9)] {
                let out = d.join(format!("out-{s}-{name}"));
                cut(&src, &out, &[(s, e)]);
                let got = all(&out, 48000);
                let (a, n) = ((s * 48000f64).round() as usize * 2, ((e - s) * 48000f64).round() as usize * 2);
                let want = &whole[a..a + n];
                // 終わりまで（読み手が端数を足すことがあるので、無音は除く）
                let end = got.iter().rposition(|v| *v != 0.0).map_or(0, |i| i + 1);
                assert!((end as i64 - n as i64).abs() <= 8, "{name} {s}: 長さ {} と {}", end / 2, n / 2);
                let off = |k: i64| -> f64 { (4800..n.min(got.len()) - 4800).step_by(7).map(|i| (got[i] - want[(i as i64 + k * 2) as usize]).abs() as f64).sum::<f64>() / (n / 7) as f64 };
                assert!(off(0) < 2e-3 && off(0) * 4.0 < off(1).min(off(-1)), "{name} {s}: ずれ {:?}", [off(-1), off(0), off(1)]);
            }
        }
        let _ = std::fs::remove_dir_all(&d);
    }
}
