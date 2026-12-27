//! 1 本の HEVC の映像（タイルに分けて符号化したもの）から、タイルごとに独立した HEVC の映像を切り出す。
//!
//! 16K（16384x12288）は NVDEC の 1 枚の上限（8192x8192）を超えるのでそのままでは GPU でデコードできない。
//! HEVC の「タイル」で 2x2 などに分けて符号化し、タイルの外を参照しない制約（MCTS: 動きベクトルをタイルの中に閉じる・
//! タイルの境目をまたぐループフィルタを切る・TMVP を使わない）を付けておけば、タイルの部分の符号だけを取り出して、
//! タイルの大きさの 1 本の映像にできる（デコードし直さない。ビットストリームの書き換えだけ）。それぞれを別の NVDEC で読む。
//!
//! 書き換えること:
//! - SPS: 絵の大きさ（`pic_width/height_in_luma_samples`）と表示の窓（conformance window）をタイルのものに
//! - PPS: タイルをやめる（`tiles_enabled_flag` を 0 にして、タイルの並びの値を消す）
//! - スライスのヘッダー: タイルの最初のスライスは `first_slice_segment_in_pic_flag` を 1 に（`slice_segment_address` を消す）、
//!   ほかはアドレスをタイルの中のものに。入口の位置（`entry_point_offset`）を消す。それ以外の値はそのまま写す
//! - スライスのデータ（CABAC の符号）はそのまま。1 つのスライスがタイルを何枚も含むときは、入口の位置で切り分ける
//!   （このときタイルの最後の符号は「スライスの終わり」ではなく「タイルの区切り」なので規格には合わない。
//!   寛容なデコーダーは最後のブロックまで読んで止まる。規格どおりにするにはタイルごとにスライスを分けて符号化する: kvazaar の `--slices tiles`）
//! - SEI は捨てる（絵全体の確かめの値（decoded picture hash）が合わなくなるため）
//!
//! 切り出せる条件（`check` で確かめる）: タイルを使っている、WPP（`entropy_coding_sync`）を使っていない、
//! タイルの境目をまたぐループフィルタが切ってある（`loop_filter_across_tiles_enabled_flag` = 0）。
//! TMVP（`sps_temporal_mvp_enabled_flag` = 1）は、`check` では断らずに知らせるだけ（スライスで切ってあるかは見ない）。
//! アプリの中で切り出すとき（`tiles::hevc_policy`）は断る。
//! 動きベクトルがタイルの中に閉じているかはヘッダーからは分からない（符号化したときの設定による）。切り出した絵を全体の絵と比べて確かめる
//!
//! 逆向き（`Merger`・`merge_file`）: タイルごとに別に符号化した HEVC（NVENC は 1 枚 8192x8192 までなので、16K はタイルごとに符号化する）を、
//! ビットストリームのまま 1 本のタイル付きの HEVC につなぐ。タイルに戻すと元と同じ絵になる。全体で読むと、動きベクトルが
//! タイルの絵の外を指す所がずれる（全部 I フレームならずれない）。資料: docs/HIGH_RES_16K_32K.md の 6.6

use crate::{MediaError, Result};

fn err(s: impl Into<String>) -> MediaError {
    MediaError::Other(s.into())
}

// ---------------------------------------------------------------------------
// ビットの読み書き・エミュレーション防止
// ---------------------------------------------------------------------------

/// NAL のペイロード（ヘッダーの 2 バイトを含む）から、エミュレーション防止の 0x03 を除く（RBSP）
pub fn unescape(nal: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(nal.len());
    let mut zeros = 0;
    for &b in nal {
        if zeros >= 2 && b == 3 {
            zeros = 0;
            continue;
        }
        zeros = if b == 0 { zeros + 1 } else { 0 };
        out.push(b);
    }
    out
}

/// RBSP にエミュレーション防止の 0x03 を入れる（NAL のペイロード）
pub fn escape(rbsp: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(rbsp.len() + rbsp.len() / 64);
    let mut zeros = 0;
    for &b in rbsp {
        if zeros >= 2 && b <= 3 {
            out.push(3);
            zeros = 0;
        }
        zeros = if b == 0 { zeros + 1 } else { 0 };
        out.push(b);
    }
    out
}

pub struct BitReader<'a> {
    d: &'a [u8],
    pub pos: usize,
}

impl<'a> BitReader<'a> {
    pub fn new(d: &'a [u8]) -> Self {
        BitReader { d, pos: 0 }
    }
    pub fn at(d: &'a [u8], pos: usize) -> Self {
        BitReader { d, pos }
    }
    pub fn bit(&mut self) -> Result<u32> {
        let i = self.pos / 8;
        if i >= self.d.len() {
            return Err(err(tr!("HEVC: ヘッダーが途中で終わっています")));
        }
        let v = (self.d[i] >> (7 - self.pos % 8)) & 1;
        self.pos += 1;
        Ok(v as u32)
    }
    pub fn u(&mut self, n: u32) -> Result<u32> {
        let mut v = 0u32;
        for _ in 0..n {
            v = (v << 1) | self.bit()?;
        }
        Ok(v)
    }
    pub fn flag(&mut self) -> Result<bool> {
        Ok(self.bit()? == 1)
    }
    pub fn ue(&mut self) -> Result<u32> {
        let mut zeros = 0;
        while self.bit()? == 0 {
            zeros += 1;
            if zeros > 31 {
                return Err(err(tr!("HEVC: 指数ゴロムの値が大きすぎます")));
            }
        }
        if zeros == 0 {
            return Ok(0);
        }
        Ok(((1u64 << zeros) - 1 + self.u(zeros)? as u64) as u32)
    }
    pub fn se(&mut self) -> Result<i32> {
        let k = self.ue()? as i64;
        Ok(if k % 2 == 1 { ((k + 1) / 2) as i32 } else { -(k / 2) as i32 })
    }
    pub fn skip(&mut self, n: usize) -> Result<()> {
        if (self.pos + n).div_ceil(8) > self.d.len() {
            return Err(err(tr!("HEVC: ヘッダーが途中で終わっています")));
        }
        self.pos += n;
        Ok(())
    }
}

#[derive(Default)]
pub struct BitWriter {
    pub d: Vec<u8>,
    pub bits: usize,
}

impl BitWriter {
    pub fn bit(&mut self, b: u32) {
        if self.bits % 8 == 0 {
            self.d.push(0);
        }
        if b & 1 == 1 {
            let i = self.d.len() - 1;
            self.d[i] |= 1 << (7 - self.bits % 8);
        }
        self.bits += 1;
    }
    pub fn u(&mut self, v: u32, n: u32) {
        for i in (0..n).rev() {
            self.bit((v >> i) & 1);
        }
    }
    pub fn ue(&mut self, v: u32) {
        let x = v as u64 + 1;
        let len = 64 - x.leading_zeros();
        for _ in 0..len - 1 {
            self.bit(0);
        }
        for i in (0..len).rev() {
            self.bit(((x >> i) & 1) as u32);
        }
    }
    /// `src` の `from` ビット目から `to` ビット目の手前までを写す
    pub fn copy(&mut self, src: &[u8], from: usize, to: usize) {
        for p in from..to {
            self.bit(((src[p / 8] >> (7 - p % 8)) & 1) as u32);
        }
    }
    /// rbsp_trailing_bits / byte_alignment（1 と、そろうまでの 0）
    pub fn trailing(&mut self) {
        self.bit(1);
        while self.bits % 8 != 0 {
            self.bit(0);
        }
    }
}

/// RBSP の最後の 1 のビット（rbsp_stop_one_bit）の位置
fn stop_bit(rbsp: &[u8]) -> Result<usize> {
    let i = rbsp.iter().rposition(|&b| b != 0).ok_or_else(|| err(tr!("HEVC: 空のパラメーターセット")))?;
    Ok(i * 8 + 7 - rbsp[i].trailing_zeros() as usize)
}

fn ceil_log2(v: u32) -> u32 {
    if v <= 1 { 0 } else { 32 - (v - 1).leading_zeros() }
}

// ---------------------------------------------------------------------------
// パラメーターセット
// ---------------------------------------------------------------------------

/// 短期の参照の組（slice header の解析に要る分）
#[derive(Clone, Debug, Default)]
struct StRps {
    s0: Vec<(i32, bool)>,
    s1: Vec<(i32, bool)>,
}

impl StRps {
    fn num_delta_pocs(&self) -> usize {
        self.s0.len() + self.s1.len()
    }
    fn used(&self) -> u32 {
        self.s0.iter().chain(&self.s1).filter(|x| x.1).count() as u32
    }
}

fn parse_st_rps(r: &mut BitReader, idx: usize, num: usize, sets: &[StRps]) -> Result<StRps> {
    let inter = idx != 0 && r.flag()?;
    if inter {
        let delta_idx = if idx == num { r.ue()? as usize + 1 } else { 1 };
        let ref_idx = idx.checked_sub(delta_idx).ok_or_else(|| err(tr!("HEVC: 参照の組の番号が不正です")))?;
        let rf = sets.get(ref_idx).ok_or_else(|| err(tr!("HEVC: 参照の組の番号が不正です")))?;
        let sign = r.bit()?;
        let abs = r.ue()? as i32 + 1;
        let delta = if sign == 1 { -abs } else { abs };
        let n = rf.num_delta_pocs();
        let mut used = vec![false; n + 1];
        let mut use_delta = vec![true; n + 1];
        for j in 0..=n {
            used[j] = r.flag()?;
            if !used[j] {
                use_delta[j] = r.flag()?;
            }
        }
        let nn = rf.s0.len();
        let mut out = StRps::default();
        for j in (0..rf.s1.len()).rev() {
            let d = rf.s1[j].0 + delta;
            if d < 0 && use_delta[nn + j] {
                out.s0.push((d, used[nn + j]));
            }
        }
        if delta < 0 && use_delta[n] {
            out.s0.push((delta, used[n]));
        }
        for j in 0..nn {
            let d = rf.s0[j].0 + delta;
            if d < 0 && use_delta[j] {
                out.s0.push((d, used[j]));
            }
        }
        for j in (0..nn).rev() {
            let d = rf.s0[j].0 + delta;
            if d > 0 && use_delta[j] {
                out.s1.push((d, used[j]));
            }
        }
        if delta > 0 && use_delta[n] {
            out.s1.push((delta, used[n]));
        }
        for j in 0..rf.s1.len() {
            let d = rf.s1[j].0 + delta;
            if d > 0 && use_delta[nn + j] {
                out.s1.push((d, used[nn + j]));
            }
        }
        Ok(out)
    } else {
        let neg = r.ue()? as usize;
        let pos = r.ue()? as usize;
        if neg > 16 || pos > 16 {
            return Err(err(tr!("HEVC: 参照の数が多すぎます")));
        }
        let mut out = StRps::default();
        let mut poc = 0i32;
        for _ in 0..neg {
            poc -= r.ue()? as i32 + 1;
            out.s0.push((poc, r.flag()?));
        }
        poc = 0;
        for _ in 0..pos {
            poc += r.ue()? as i32 + 1;
            out.s1.push((poc, r.flag()?));
        }
        Ok(out)
    }
}

fn skip_ptl(r: &mut BitReader, max_sub_layers_minus1: u32) -> Result<()> {
    r.skip(96)?; // general の profile（88）と level_idc（8）
    let mut prof = [false; 8];
    let mut lev = [false; 8];
    for i in 0..max_sub_layers_minus1 as usize {
        prof[i] = r.flag()?;
        lev[i] = r.flag()?;
    }
    if max_sub_layers_minus1 > 0 {
        for _ in max_sub_layers_minus1..8 {
            r.skip(2)?;
        }
    }
    for i in 0..max_sub_layers_minus1 as usize {
        if prof[i] {
            r.skip(88)?;
        }
        if lev[i] {
            r.skip(8)?;
        }
    }
    Ok(())
}

fn skip_scaling_list(r: &mut BitReader) -> Result<()> {
    for size in 0..4u32 {
        let mut m = 0;
        while m < 6 {
            if !r.flag()? {
                r.ue()?;
            } else {
                let n = 64.min(1 << (4 + (size << 1)));
                if size > 1 {
                    r.se()?;
                }
                for _ in 0..n {
                    r.se()?;
                }
            }
            m += if size == 3 { 3 } else { 1 };
        }
    }
    Ok(())
}

#[derive(Clone, Debug)]
pub struct Sps {
    pub id: u32,
    pub profile_idc: u32,
    pub chroma_format_idc: u32,
    pub separate_colour_plane: bool,
    pub width: u32,
    pub height: u32,
    /// 表示の窓（左, 右, 上, 下。色差の単位）
    pub conf_win: Option<[u32; 4]>,
    pub log2_max_poc_lsb: u32,
    /// 表示の順が復号の順から遅れる絵の数（sps_max_num_reorder_pics。いちばん上の層）
    pub max_reorder: u32,
    pub log2_ctb: u32,
    pub sao: bool,
    st_rps: Vec<StRps>,
    long_term: bool,
    lt_used: Vec<bool>,
    pub temporal_mvp: bool,
    pub bit_depth_luma: u32,
    pub bit_depth_chroma: u32,
    pub max_sub_layers: u32,
    pub temporal_id_nesting: bool,
    /// VUI の既定の表示の窓（左, 右, 上, 下。色差の単位。なければ None）
    pub def_disp_win: Option<[u32; 4]>,
    /// 書き換え用: pic_width の始まりと、表示の窓の後ろのビットの位置（RBSP の中）
    pos_size: usize,
    pos_after_window: usize,
    /// VUI の default_display_window_flag の位置と、その値の後ろ（VUI がなければ None）
    pos_ddw: Option<(usize, usize)>,
    /// VUI の vui_hrd_parameters_present_flag の位置と、HRD の値の後ろ（HRD がなければ None）
    pos_hrd: Option<(usize, usize)>,
    rbsp: Vec<u8>,
}

impl Sps {
    /// NAL（ヘッダーの 2 バイトを含む、エミュレーション防止あり）から
    pub fn parse(nal: &[u8]) -> Result<Sps> {
        let rbsp = unescape(nal);
        let mut r = BitReader::at(&rbsp, 16);
        r.u(4)?;
        let max_sub = r.u(3)?;
        let temporal_id_nesting = r.flag()?;
        let ptl = r.pos;
        let profile_idc = BitReader::at(&rbsp, ptl + 3).u(5)?;
        skip_ptl(&mut r, max_sub)?;
        let id = r.ue()?;
        let chroma_format_idc = r.ue()?;
        let separate_colour_plane = chroma_format_idc == 3 && r.flag()?;
        let pos_size = r.pos;
        let width = r.ue()?;
        let height = r.ue()?;
        let conf_win = if r.flag()? { Some([r.ue()?, r.ue()?, r.ue()?, r.ue()?]) } else { None };
        let pos_after_window = r.pos;
        let bit_depth_luma = r.ue()? + 8;
        let bit_depth_chroma = r.ue()? + 8;
        let log2_max_poc_lsb = r.ue()? + 4;
        let ordering = r.flag()?;
        let mut max_reorder = 0;
        for _ in (if ordering { 0 } else { max_sub })..=max_sub {
            r.ue()?;
            max_reorder = r.ue()?;
            r.ue()?;
        }
        let log2_min_cb = r.ue()? + 3;
        let log2_ctb = log2_min_cb + r.ue()?;
        r.ue()?;
        r.ue()?;
        r.ue()?;
        r.ue()?;
        if r.flag()? && r.flag()? {
            skip_scaling_list(&mut r)?;
        }
        r.flag()?; // amp
        let sao = r.flag()?;
        if r.flag()? {
            r.u(4)?;
            r.u(4)?;
            r.ue()?;
            r.ue()?;
            r.flag()?;
        }
        let n = r.ue()? as usize;
        if n > 64 {
            return Err(err(tr!("HEVC: 参照の組が多すぎます")));
        }
        let mut st_rps = Vec::new();
        for i in 0..n {
            let s = parse_st_rps(&mut r, i, n, &st_rps)?;
            st_rps.push(s);
        }
        let long_term = r.flag()?;
        let mut lt_used = Vec::new();
        if long_term {
            let k = r.ue()?;
            for _ in 0..k {
                r.u(log2_max_poc_lsb)?;
                lt_used.push(r.flag()?);
            }
        }
        let temporal_mvp = r.flag()?;
        r.flag()?; // strong_intra_smoothing
        // VUI: 既定の表示の窓と、時刻・HRD まで読む（その後ろの bitstream_restriction などは読まない）
        let (mut def_disp_win, mut pos_ddw, mut pos_hrd) = (None, None, None);
        if r.flag()? {
            if r.flag()? && r.u(8)? == 255 {
                r.u(16)?;
                r.u(16)?;
            }
            if r.flag()? {
                r.flag()?;
            }
            if r.flag()? {
                r.u(4)?;
                if r.flag()? {
                    r.u(24)?;
                }
            }
            if r.flag()? {
                r.ue()?;
                r.ue()?;
            }
            r.u(3)?; // neutral_chroma・field_seq・frame_field_info
            let at = r.pos;
            if r.flag()? {
                def_disp_win = Some([r.ue()?, r.ue()?, r.ue()?, r.ue()?]);
            }
            pos_ddw = Some((at, r.pos));
            // 時刻と HRD（つなぐときに HRD を消すため、その範囲を覚える）
            if r.flag()? {
                r.u(32)?;
                r.u(32)?;
                if r.flag()? {
                    r.ue()?;
                }
                let at = r.pos;
                if r.flag()? {
                    skip_hrd(&mut r, max_sub)?;
                    pos_hrd = Some((at, r.pos));
                }
            }
        }
        Ok(Sps {
            id,
            profile_idc,
            chroma_format_idc,
            separate_colour_plane,
            width,
            height,
            conf_win,
            log2_max_poc_lsb,
            max_reorder,
            log2_ctb,
            sao,
            st_rps,
            long_term,
            lt_used,
            temporal_mvp,
            bit_depth_luma,
            bit_depth_chroma,
            max_sub_layers: max_sub + 1,
            temporal_id_nesting,
            def_disp_win,
            pos_size,
            pos_after_window,
            pos_ddw,
            pos_hrd,
            rbsp,
        })
    }

    pub fn ctb(&self) -> u32 {
        1 << self.log2_ctb
    }
    pub fn width_ctbs(&self) -> u32 {
        self.width.div_ceil(self.ctb())
    }
    pub fn height_ctbs(&self) -> u32 {
        self.height.div_ceil(self.ctb())
    }
    fn chroma_array_type(&self) -> u32 {
        if self.separate_colour_plane { 0 } else { self.chroma_format_idc }
    }

    /// 大きさと表示の窓（conformance window）・既定の表示の窓（VUI。`edges` = 絵の外側に当たる辺（左, 右, 上, 下）の値だけ残す）を変えた SPS（NAL。エミュレーション防止あり）
    pub fn rewrite(&self, width: u32, height: u32, win: Option<[u32; 4]>, edges: [bool; 4]) -> Result<Vec<u8>> {
        self.rewrite_ex(width, height, win, edges, false)
    }

    /// `rewrite` の、`drop_hrd` なら VUI の HRD（符号量・バッファーの値）も消すもの（つないだ映像ではタイル 1 枚の値が合わないため）
    pub fn rewrite_ex(&self, width: u32, height: u32, win: Option<[u32; 4]>, edges: [bool; 4], drop_hrd: bool) -> Result<Vec<u8>> {
        let stop = stop_bit(&self.rbsp)?;
        // HRD を消すときは、その範囲を飛ばして写す
        let copy_tail = |w: &mut BitWriter, from: usize| match (drop_hrd, self.pos_hrd) {
            (true, Some((at, after))) => {
                w.copy(&self.rbsp, from, at);
                w.bit(0);
                w.copy(&self.rbsp, after, stop);
            }
            _ => w.copy(&self.rbsp, from, stop),
        };
        let mut w = BitWriter::default();
        w.copy(&self.rbsp, 0, self.pos_size);
        w.ue(width);
        w.ue(height);
        match win {
            Some(c) => {
                w.bit(1);
                for v in c {
                    w.ue(v);
                }
            }
            None => w.bit(0),
        }
        match (self.pos_ddw, self.def_disp_win) {
            (Some((at, after)), Some(d)) => {
                w.copy(&self.rbsp, self.pos_after_window, at);
                let t = [0, 1, 2, 3].map(|i| if edges[i] { d[i] } else { 0 });
                if t == [0; 4] {
                    w.bit(0);
                } else {
                    w.bit(1);
                    for v in t {
                        w.ue(v);
                    }
                }
                copy_tail(&mut w, after);
            }
            _ => copy_tail(&mut w, self.pos_after_window),
        }
        w.trailing();
        Ok(escape(&w.d))
    }
}

/// HRD の値を読み飛ばす（`hrd_parameters(1, max_sub_layers_minus1)`）
fn skip_hrd(r: &mut BitReader, max_sub_layers_minus1: u32) -> Result<()> {
    let nal = r.flag()?;
    let vcl = r.flag()?;
    let mut sub_pic = false;
    if nal || vcl {
        sub_pic = r.flag()?;
        if sub_pic {
            r.skip(8 + 5 + 1 + 5)?;
        }
        r.skip(8)?; // bit_rate_scale・cpb_size_scale
        if sub_pic {
            r.skip(4)?;
        }
        r.skip(15)?;
    }
    for _ in 0..=max_sub_layers_minus1 {
        let general = r.flag()?;
        let within_cvs = general || r.flag()?;
        let mut low_delay = false;
        if within_cvs {
            r.ue()?;
        } else {
            low_delay = r.flag()?;
        }
        let cpb_cnt = if !low_delay { r.ue()? } else { 0 };
        if cpb_cnt > 31 {
            return Err(err(tr!("HEVC: HRD の値が不正です")));
        }
        for _ in 0..(nal as u32 + vcl as u32) {
            for _ in 0..=cpb_cnt {
                r.ue()?;
                r.ue()?;
                if sub_pic {
                    r.ue()?;
                    r.ue()?;
                }
                r.flag()?;
            }
        }
    }
    Ok(())
}

/// つないだ映像のレベル（`general_level_idc`）: 6.2（186）。16K はどのレベルの上限も超えるが、このアプリの中間データとして使う
/// （ユーザーの決定。レベルを気にしないデコーダー（FFmpeg の CPU の HEVC など）は読める）ので、ふつうのレベルの一番高い値を入れておく
pub const MERGED_LEVEL_IDC: u8 = 186;

/// VPS・SPS の profile_tier_level の general の level を `MERGED_LEVEL_IDC` にする（tier はそのまま）。
/// `ptl` = RBSP の中の profile_tier_level の始まりのビット（VPS は 48、SPS は 24）
fn set_level(nal: &[u8], ptl: usize) -> Vec<u8> {
    let mut r = unescape(nal);
    if r.len() > (ptl + 88) / 8 {
        r[(ptl + 88) / 8] = MERGED_LEVEL_IDC;
    }
    escape(&r)
}

#[derive(Clone, Debug)]
pub struct Pps {
    pub id: u32,
    pub sps_id: u32,
    dependent_slice_segments: bool,
    output_flag_present: bool,
    num_extra_bits: u32,
    cabac_init_present: bool,
    num_ref_idx_default: [u32; 2],
    slice_chroma_qp_offsets_present: bool,
    weighted_pred: bool,
    weighted_bipred: bool,
    pub tiles: bool,
    pub wpp: bool,
    /// タイルの列の幅・行の高さ（CTB の数。`uniform` なら SPS の大きさから決める）
    tile_cols: u32,
    tile_rows: u32,
    uniform: bool,
    col_w: Vec<u32>,
    row_h: Vec<u32>,
    pub loop_filter_across_tiles: bool,
    loop_filter_across_slices: bool,
    deblocking_override_enabled: bool,
    deblocking_disabled: bool,
    lists_modification_present: bool,
    slice_header_extension: bool,
    chroma_qp_offset_list: bool,
    /// 書き換え用: tiles_enabled_flag の位置と、タイルの値の後ろ（loop_filter_across_tiles の次）の位置
    pos_tiles: usize,
    pos_after_tiles: usize,
    rbsp: Vec<u8>,
}

impl Pps {
    pub fn parse(nal: &[u8]) -> Result<Pps> {
        let rbsp = unescape(nal);
        let mut r = BitReader::at(&rbsp, 16);
        let id = r.ue()?;
        let sps_id = r.ue()?;
        let dependent_slice_segments = r.flag()?;
        let output_flag_present = r.flag()?;
        let num_extra_bits = r.u(3)?;
        r.flag()?;
        let cabac_init_present = r.flag()?;
        let num_ref_idx_default = [r.ue()? + 1, r.ue()? + 1];
        r.se()?;
        r.flag()?;
        let transform_skip = r.flag()?;
        if r.flag()? {
            r.ue()?;
        }
        r.se()?;
        r.se()?;
        let slice_chroma_qp_offsets_present = r.flag()?;
        let weighted_pred = r.flag()?;
        let weighted_bipred = r.flag()?;
        r.flag()?;
        let pos_tiles = r.pos;
        let tiles = r.flag()?;
        let wpp = r.flag()?;
        let (mut tile_cols, mut tile_rows, mut uniform, mut col_w, mut row_h, mut lf_tiles) = (1, 1, true, Vec::new(), Vec::new(), true);
        if tiles {
            // 壊れた値でとても大きな表を作らない（規格の上限は 20 x 22。このアプリの 32K でも数十まで）
            let (c, w) = (r.ue()?, r.ue()?);
            if c >= 1024 || w >= 1024 {
                return Err(err(tr!("HEVC: タイルの数が大きすぎます")));
            }
            (tile_cols, tile_rows) = (c + 1, w + 1);
            uniform = r.flag()?;
            if !uniform {
                for _ in 1..tile_cols {
                    col_w.push(r.ue()? + 1);
                }
                for _ in 1..tile_rows {
                    row_h.push(r.ue()? + 1);
                }
            }
            lf_tiles = r.flag()?;
        }
        let pos_after_tiles = r.pos;
        let loop_filter_across_slices = r.flag()?;
        let (mut deblocking_override_enabled, mut deblocking_disabled) = (false, false);
        if r.flag()? {
            deblocking_override_enabled = r.flag()?;
            deblocking_disabled = r.flag()?;
            if !deblocking_disabled {
                r.se()?;
                r.se()?;
            }
        }
        if r.flag()? {
            skip_scaling_list(&mut r)?;
        }
        let lists_modification_present = r.flag()?;
        r.ue()?;
        let slice_header_extension = r.flag()?;
        let mut chroma_qp_offset_list = false;
        if r.flag()? {
            let range = r.flag()?;
            let multilayer = r.flag()?;
            let three_d = r.flag()?;
            let scc = r.flag()?;
            r.u(4)?;
            if multilayer || three_d || scc {
                return Err(err(tr!("HEVC: この PPS の拡張 (マルチレイヤー・3D・SCC) には対応していません")));
            }
            if range {
                if transform_skip {
                    r.ue()?;
                }
                r.flag()?;
                chroma_qp_offset_list = r.flag()?;
                if chroma_qp_offset_list {
                    r.ue()?;
                    let n = r.ue()? + 1;
                    for _ in 0..n {
                        r.se()?;
                        r.se()?;
                    }
                }
                r.ue()?;
                r.ue()?;
            }
        }
        Ok(Pps {
            id,
            sps_id,
            dependent_slice_segments,
            output_flag_present,
            num_extra_bits,
            cabac_init_present,
            num_ref_idx_default,
            slice_chroma_qp_offsets_present,
            weighted_pred,
            weighted_bipred,
            tiles,
            wpp,
            tile_cols,
            tile_rows,
            uniform,
            col_w,
            row_h,
            loop_filter_across_tiles: tiles && lf_tiles,
            loop_filter_across_slices,
            deblocking_override_enabled,
            deblocking_disabled,
            lists_modification_present,
            slice_header_extension,
            chroma_qp_offset_list,
            pos_tiles,
            pos_after_tiles,
            rbsp,
        })
    }

    /// タイルの列の幅・行の高さ（CTB の数）
    pub fn tile_grid(&self, sps: &Sps) -> (Vec<u32>, Vec<u32>) {
        let (wc, hc) = (sps.width_ctbs(), sps.height_ctbs());
        if !self.tiles {
            return (vec![wc], vec![hc]);
        }
        if self.uniform {
            (uniform_sizes(self.tile_cols, wc), uniform_sizes(self.tile_rows, hc))
        } else {
            let mut c = self.col_w.clone();
            c.push(wc.saturating_sub(c.iter().sum::<u32>()));
            let mut r = self.row_h.clone();
            r.push(hc.saturating_sub(r.iter().sum::<u32>()));
            (c, r)
        }
    }

    /// タイルをやめた PPS（NAL）
    pub fn rewrite_no_tiles(&self) -> Result<Vec<u8>> {
        let stop = stop_bit(&self.rbsp)?;
        let mut w = BitWriter::default();
        w.copy(&self.rbsp, 0, self.pos_tiles);
        w.bit(0);
        w.bit(self.wpp as u32);
        w.copy(&self.rbsp, self.pos_after_tiles, stop);
        w.trailing();
        Ok(escape(&w.d))
    }

    /// タイルなしの PPS を、タイル付き（列の幅・行の高さは CTB の数。`uniform` なら均等の宣言）にした PPS（NAL）。
    /// タイルの境目をまたぐループフィルタは切る
    pub fn rewrite_with_tiles(&self, col_w: &[u32], row_h: &[u32], uniform: bool) -> Result<Vec<u8>> {
        if self.tiles || self.wpp {
            return Err(err(tr!("HEVC: タイルか WPP を使っている PPS はつなげません")));
        }
        let stop = stop_bit(&self.rbsp)?;
        let mut w = BitWriter::default();
        w.copy(&self.rbsp, 0, self.pos_tiles);
        w.bit(1); // tiles_enabled_flag
        w.bit(0); // entropy_coding_sync_enabled_flag
        w.ue(col_w.len() as u32 - 1);
        w.ue(row_h.len() as u32 - 1);
        w.bit(uniform as u32);
        if !uniform {
            for &c in &col_w[..col_w.len() - 1] {
                w.ue(c - 1);
            }
            for &r in &row_h[..row_h.len() - 1] {
                w.ue(r - 1);
            }
        }
        w.bit(0); // loop_filter_across_tiles_enabled_flag
        w.copy(&self.rbsp, self.pos_after_tiles, stop);
        w.trailing();
        Ok(escape(&w.d))
    }
}

/// 均等に分けたときの、`n` 個の幅（`total` を分ける。HEVC の uniform_spacing の式）
fn uniform_sizes(n: u32, total: u32) -> Vec<u32> {
    (0..n).map(|i| ((i + 1) * total) / n - (i * total) / n).collect()
}

// ---------------------------------------------------------------------------
// スライスのヘッダー
// ---------------------------------------------------------------------------

/// スライスのヘッダーを読んだ結果（書き換えに要る位置）
#[derive(Clone, Debug)]
pub struct SliceHeader {
    pub first_in_pic: bool,
    pub dependent: bool,
    pub address: u32,
    /// `slice_pic_parameter_set_id` の終わり（first_slice_segment_in_pic_flag・no_output_of_prior_pics・pps_id まで）のビットの位置
    pos_after_pps_id: usize,
    /// `slice_segment_address` の後ろ（独立したスライスの値の始まり）
    pos_after_address: usize,
    /// 入口の位置の始まり・終わり（なければ同じ）
    pos_entry: usize,
    pos_after_entry: usize,
    /// 入口の位置（スライスのデータの先頭からのバイト数。エミュレーション防止のバイトも数える）
    pub entry_points: Vec<u32>,
    /// スライスのデータの始まり（エミュレーション防止のある NAL の中のバイトの位置）
    pub data_start: usize,
    /// NAL の種類
    pub nal_type: u32,
    /// POC・参照の組・長期の参照・slice_temporal_mvp_enabled_flag の範囲（RBSP の中のビットの位置。
    /// つなぐとき、同じフレームのタイルでそろっているかを比べる）
    pos_poc: usize,
    pos_after_refs: usize,
}

pub fn parse_slice(nal: &[u8], sps: &Sps, pps: &Pps) -> Result<SliceHeader> {
    let nal_type = ((nal[0] >> 1) & 0x3f) as u32;
    // ヘッダーだけを読むので、エミュレーション防止を除いた先頭の分（入口の位置が多くても足りる大きさ）で十分
    let head_len = nal.len().min(4096);
    let rbsp = unescape(&nal[..head_len]);
    let mut r = BitReader::at(&rbsp, 16);
    let first_in_pic = r.flag()?;
    if (16..=23).contains(&nal_type) {
        r.flag()?;
    }
    let pps_id = r.ue()?;
    if pps_id != pps.id {
        return Err(err(tr!("HEVC: スライスの PPS が違います")));
    }
    let pos_after_pps_id = r.pos;
    let mut dependent = false;
    let mut address = 0;
    let pic_ctbs = sps.width_ctbs() * sps.height_ctbs();
    if !first_in_pic {
        if pps.dependent_slice_segments {
            dependent = r.flag()?;
        }
        address = r.u(ceil_log2(pic_ctbs))?;
    }
    let pos_after_address = r.pos;
    let (mut pos_poc, mut pos_after_refs) = (r.pos, r.pos);
    if !dependent {
        r.u(pps.num_extra_bits)?;
        let slice_type = r.ue()?; // 0 = B, 1 = P, 2 = I
        if pps.output_flag_present {
            r.flag()?;
        }
        if sps.separate_colour_plane {
            r.u(2)?;
        }
        let mut num_pic_total_curr = 0;
        let mut tmvp = false;
        pos_poc = r.pos;
        if nal_type != 19 && nal_type != 20 {
            r.u(sps.log2_max_poc_lsb)?;
            let rps = if !r.flag()? {
                let n = sps.st_rps.len();
                parse_st_rps(&mut r, n, n, &sps.st_rps)?
            } else {
                let n = sps.st_rps.len() as u32;
                let idx = if n > 1 { r.u(ceil_log2(n))? } else { 0 };
                sps.st_rps.get(idx as usize).cloned().ok_or_else(|| err(tr!("HEVC: 参照の組の番号が不正です")))?
            };
            num_pic_total_curr += rps.used();
            if sps.long_term {
                let num_sps = sps.lt_used.len() as u32;
                let n_sps = if num_sps > 0 { r.ue()? } else { 0 };
                let n_pics = r.ue()?;
                for i in 0..n_sps + n_pics {
                    let used = if i < n_sps {
                        let idx = if num_sps > 1 { r.u(ceil_log2(num_sps))? } else { 0 };
                        *sps.lt_used.get(idx as usize).ok_or_else(|| err(tr!("HEVC: 長期の参照の番号が不正です")))?
                    } else {
                        r.u(sps.log2_max_poc_lsb)?;
                        r.flag()?
                    };
                    if used {
                        num_pic_total_curr += 1;
                    }
                    if r.flag()? {
                        r.ue()?;
                    }
                }
            }
            if sps.temporal_mvp {
                tmvp = r.flag()?;
            }
        }
        pos_after_refs = r.pos;
        let (mut sao_l, mut sao_c) = (false, false);
        if sps.sao {
            sao_l = r.flag()?;
            if sps.chroma_array_type() != 0 {
                sao_c = r.flag()?;
            }
        }
        if slice_type == 0 || slice_type == 1 {
            let b = slice_type == 0;
            let mut nref = pps.num_ref_idx_default;
            if r.flag()? {
                nref[0] = r.ue()? + 1;
                if b {
                    nref[1] = r.ue()? + 1;
                }
            }
            if nref[0] > 16 || nref[1] > 16 {
                return Err(err(tr!("HEVC: 参照の数が多すぎます")));
            }
            if pps.lists_modification_present && num_pic_total_curr > 1 {
                let bits = ceil_log2(num_pic_total_curr);
                for l in 0..if b { 2 } else { 1 } {
                    if r.flag()? {
                        for _ in 0..nref[l] {
                            r.u(bits)?;
                        }
                    }
                }
            }
            if b {
                r.flag()?;
            }
            if pps.cabac_init_present {
                r.flag()?;
            }
            if tmvp {
                let from_l0 = if b { r.flag()? } else { true };
                if (from_l0 && nref[0] > 1) || (!from_l0 && nref[1] > 1) {
                    r.ue()?;
                }
            }
            if (pps.weighted_pred && !b) || (pps.weighted_bipred && b) {
                r.ue()?;
                let chroma = sps.chroma_array_type() != 0;
                if chroma {
                    r.se()?;
                }
                for l in 0..if b { 2 } else { 1 } {
                    let n = nref[l] as usize;
                    let mut lf = vec![false; n];
                    let mut cf = vec![false; n];
                    for f in lf.iter_mut() {
                        *f = r.flag()?;
                    }
                    if chroma {
                        for f in cf.iter_mut() {
                            *f = r.flag()?;
                        }
                    }
                    for i in 0..n {
                        if lf[i] {
                            r.se()?;
                            r.se()?;
                        }
                        if cf[i] {
                            for _ in 0..4 {
                                r.se()?;
                            }
                        }
                    }
                }
            }
            r.ue()?;
        }
        r.se()?;
        if pps.slice_chroma_qp_offsets_present {
            r.se()?;
            r.se()?;
        }
        if pps.chroma_qp_offset_list {
            r.flag()?;
        }
        let override_flag = pps.deblocking_override_enabled && r.flag()?;
        let mut dbk_disabled = pps.deblocking_disabled;
        if override_flag {
            dbk_disabled = r.flag()?;
            if !dbk_disabled {
                r.se()?;
                r.se()?;
            }
        }
        if pps.loop_filter_across_slices && (sao_l || sao_c || !dbk_disabled) {
            r.flag()?;
        }
    }
    let pos_entry = r.pos;
    let mut entry_points = Vec::new();
    if pps.tiles || pps.wpp {
        let n = r.ue()?;
        if n > 0 {
            let len = r.ue()? + 1;
            if len > 32 {
                return Err(err(tr!("HEVC: 入口の位置の長さが不正です")));
            }
            for _ in 0..n {
                entry_points.push(r.u(len)?.checked_add(1).ok_or_else(|| err(tr!("HEVC: 入口の位置が不正です")))?);
            }
        }
    }
    let pos_after_entry = r.pos;
    if pps.slice_header_extension {
        let n = r.ue()?;
        r.skip(n as usize * 8)?;
    }
    // byte_alignment(): 1 と 0
    if r.bit()? != 1 {
        return Err(err(tr!("HEVC: スライスのヘッダーの終わりが合いません")));
    }
    while r.pos % 8 != 0 {
        if r.bit()? != 0 {
            return Err(err(tr!("HEVC: スライスのヘッダーの終わりが合いません")));
        }
    }
    let data_start = escaped_offset(&nal[..head_len], r.pos / 8);
    Ok(SliceHeader { first_in_pic, dependent, address, pos_after_pps_id, pos_after_address, pos_entry, pos_after_entry, entry_points, data_start, nal_type, pos_poc, pos_after_refs })
}

/// エミュレーション防止を除いたバイトの位置 `n` に当たる、元の NAL の中のバイトの位置
fn escaped_offset(nal: &[u8], n: usize) -> usize {
    let mut zeros = 0;
    let mut k = 0; // 除いたあとの数
    for (i, &b) in nal.iter().enumerate() {
        // エミュレーション防止のバイトは数えない（その次のバイトが位置 k）
        if zeros >= 2 && b == 3 {
            zeros = 0;
            continue;
        }
        if k == n {
            return i;
        }
        zeros = if b == 0 { zeros + 1 } else { 0 };
        k += 1;
    }
    nal.len()
}

// ---------------------------------------------------------------------------
// 切り出し
// ---------------------------------------------------------------------------

/// タイル 1 枚の位置（CTB の単位と画素）
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TileRect {
    pub col: u32,
    pub row: u32,
    pub x_ctb: u32,
    pub y_ctb: u32,
    pub w_ctb: u32,
    pub h_ctb: u32,
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// 切り出しの準備（SPS と PPS の組ごと）
#[derive(Clone, Debug)]
pub struct Splitter {
    pub sps: Sps,
    pub pps: Pps,
    pub tiles: Vec<TileRect>,
    pub cols: u32,
    pub rows: u32,
    /// タイルごとの SPS・PPS（NAL）
    pub sps_nal: Vec<Vec<u8>>,
    pub pps_nal: Vec<Vec<u8>>,
}

/// 切り出せるかの確かめの結果（切り出せないときの理由。切り出せるが規格に合わない注意は `warnings`）
#[derive(Clone, Debug, Default)]
pub struct Check {
    /// `force` でも切り出せない
    pub fatal: Vec<String>,
    /// 切り出すと絵が変わる（`force` なら切り出す）
    pub problems: Vec<String>,
    pub warnings: Vec<String>,
}

impl Splitter {
    pub fn new(sps: Sps, pps: Pps) -> Result<Splitter> {
        let (cw, rh) = pps.tile_grid(&sps);
        if cw.contains(&0) || rh.contains(&0) || cw.iter().sum::<u32>() != sps.width_ctbs() || rh.iter().sum::<u32>() != sps.height_ctbs() {
            return Err(err(tr!("HEVC: タイルの並びが絵の大きさと合いません")));
        }
        if pps.sps_id != sps.id {
            return Err(err(tr!("HEVC: PPS の SPS の番号が違います")));
        }
        let ctb = sps.ctb();
        // 表示の窓（色差の単位 → 画素）
        let (sub_w, sub_h) = match sps.chroma_array_type() {
            1 => (2, 2),
            2 => (2, 1),
            _ => (1, 1),
        };
        let win = sps.conf_win.unwrap_or([0; 4]);
        let mut tiles = Vec::new();
        let mut sps_nal = Vec::new();
        let mut pps_nal = Vec::new();
        let pps_rw = if pps.tiles { pps.rewrite_no_tiles()? } else { escape(&pps.rbsp) };
        let mut y_ctb = 0;
        for (row, &h) in rh.iter().enumerate() {
            let mut x_ctb = 0;
            for (col, &w) in cw.iter().enumerate() {
                let last_c = col + 1 == cw.len();
                let last_r = row + 1 == rh.len();
                // 符号化した大きさ（右・下の端のタイルは絵の端まで。CTB の倍数とは限らない）
                let cw_px = if last_c { sps.width - x_ctb * ctb } else { w * ctb };
                let ch_px = if last_r { sps.height - y_ctb * ctb } else { h * ctb };
                let tw = [if col == 0 { win[0] } else { 0 }, if last_c { win[1] } else { 0 }, if row == 0 { win[2] } else { 0 }, if last_r { win[3] } else { 0 }];
                let tw_opt = (tw != [0; 4]).then_some(tw);
                let x = (x_ctb * ctb).saturating_sub(win[0] * sub_w);
                let y = (y_ctb * ctb).saturating_sub(win[2] * sub_h);
                let width = cw_px - (tw[0] + tw[1]) * sub_w;
                let height = ch_px - (tw[2] + tw[3]) * sub_h;
                tiles.push(TileRect { col: col as u32, row: row as u32, x_ctb, y_ctb, w_ctb: w, h_ctb: h, x, y, width, height });
                sps_nal.push(sps.rewrite(cw_px, ch_px, tw_opt, [col == 0, last_c, row == 0, last_r])?);
                pps_nal.push(pps_rw.clone());
                x_ctb += w;
            }
            y_ctb += h;
        }
        Ok(Splitter { cols: cw.len() as u32, rows: rh.len() as u32, sps, pps, tiles, sps_nal, pps_nal })
    }

    /// 切り出せるか（ヘッダーから分かる分）
    pub fn check(&self) -> Check {
        let mut c = Check::default();
        if !self.pps.tiles {
            c.fatal.push(tr!("タイルを使っていません (tiles_enabled_flag = 0)").into());
        }
        if self.pps.wpp && self.pps.tiles {
            c.fatal.push(tr!("WPP (entropy_coding_sync) とタイルを両方使っています").into());
        }
        if self.sps.separate_colour_plane {
            c.fatal.push(tr!("色の面を分けた 4:4:4 (separate_colour_plane_flag = 1) には対応していません").into());
        }
        if self.pps.loop_filter_across_tiles {
            c.problems.push(tr!("タイルの境目をまたぐループフィルタが有効です (loop_filter_across_tiles_enabled_flag = 1)。切り出すと境目の絵が変わります").into());
        }
        if self.sps.temporal_mvp {
            c.warnings.push(tr!("SPS で TMVP が有効です (sps_temporal_mvp_enabled_flag = 1)。スライスで使っていると、タイルの右の端で絵が変わることがあります").into());
        }
        if self.sps.profile_idc > 4 && self.sps.profile_idc != 0 {
            c.fatal.push(tf!("このプロファイル ({}) には対応していません", self.sps.profile_idc));
        }
        c
    }

    /// CTB のアドレス（絵全体のラスターの順）が入るタイルの番号と、タイルの中のアドレス
    pub fn tile_of(&self, addr: u32) -> (usize, u32) {
        let wc = self.sps.width_ctbs();
        let (x, y) = (addr % wc, addr / wc);
        let i = self.tiles.iter().position(|t| x >= t.x_ctb && x < t.x_ctb + t.w_ctb && y >= t.y_ctb && y < t.y_ctb + t.h_ctb).unwrap_or(0);
        let t = &self.tiles[i];
        (i, (y - t.y_ctb) * t.w_ctb + (x - t.x_ctb))
    }

    /// スライスの NAL を、タイルごとの NAL に書き換える（(タイルの番号, NAL, 規格どおりか)）。
    /// 1 つのスライスが何枚かのタイルを含むときは、入口の位置で切り分ける（タイルのスキャンの順に並ぶ）
    pub fn split_slice(&self, nal: &[u8]) -> Result<Vec<(usize, Vec<u8>, bool)>> {
        self.split_slice_only(nal, None)
    }

    /// `split_slice` の、タイル `only` の分だけを作るもの（ほかのタイルのデータは写さない）
    pub fn split_slice_only(&self, nal: &[u8], only: Option<usize>) -> Result<Vec<(usize, Vec<u8>, bool)>> {
        let h = parse_slice(nal, &self.sps, &self.pps)?;
        let rbsp = unescape(&nal[..nal.len().min(4096)]);
        let (tile, local) = self.tile_of(h.address);
        // スライスに入っているタイル（スライスの最初のタイルから、入口の位置の数だけ。タイルのスキャンの順 = タイルの番号の順）
        let ntiles = if self.pps.tiles { h.entry_points.len() + 1 } else { 1 };
        if self.pps.tiles && ntiles > 1 && local != 0 {
            return Err(err(tr!("HEVC: タイルの途中から始まるスライスが、次のタイルまで続いています")));
        }
        // スライスのデータを、入口の位置でタイルごとに分ける
        let mut parts = Vec::with_capacity(ntiles);
        let mut at = h.data_start;
        for k in 0..ntiles {
            let end = if self.pps.tiles && k < h.entry_points.len() { at.saturating_add(h.entry_points[k] as usize) } else { nal.len() };
            if end > nal.len() {
                return Err(err(tr!("HEVC: 入口の位置がスライスの外を指しています")));
            }
            parts.push((tile + k, &nal[at..end]));
            at = end;
        }
        let mut out = Vec::with_capacity(ntiles);
        for (k, (ti, data)) in parts.into_iter().enumerate() {
            if only.is_some_and(|o| o != ti) {
                continue;
            }
            let t = self.tiles.get(ti).ok_or_else(|| err(tr!("HEVC: タイルの番号が不正です")))?;
            let mut w = BitWriter::default();
            // NAL のヘッダー（2 バイト）
            w.copy(&rbsp, 0, 16);
            let first = if k == 0 { local == 0 } else { true };
            w.bit(first as u32);
            // no_output_of_prior_pics・pps_id はそのまま
            w.copy(&rbsp, 17, h.pos_after_pps_id);
            if !first {
                if self.pps.dependent_slice_segments {
                    w.bit(h.dependent as u32);
                }
                let tctbs = t.w_ctb * t.h_ctb;
                w.u(if k == 0 { local } else { 0 }, ceil_log2(tctbs));
            }
            if first && h.dependent {
                return Err(err(tr!("HEVC: タイルの最初のスライスが依存するスライスです")));
            }
            // 独立したスライスの値はそのまま。入口の位置は捨てる（タイルをやめたので）。WPP だけのとき（タイルなし）は残す
            w.copy(&rbsp, h.pos_after_address, h.pos_entry);
            if !self.pps.tiles && self.pps.wpp {
                w.copy(&rbsp, h.pos_entry, h.pos_after_entry);
            }
            // スライスのヘッダーの拡張はそのまま、そのあと byte_alignment
            let ext_end = {
                let mut r = BitReader::at(&rbsp, h.pos_after_entry);
                if self.pps.slice_header_extension {
                    let n = r.ue()?;
                    r.skip(n as usize * 8)?;
                }
                r.pos
            };
            w.copy(&rbsp, h.pos_after_entry, ext_end);
            w.trailing();
            let mut n = escape(&w.d);
            n.extend_from_slice(data);
            out.push((ti, n, ntiles == 1));
        }
        Ok(out)
    }
}

/// NAL の種類
pub fn nal_type(nal: &[u8]) -> u32 {
    ((nal[0] >> 1) & 0x3f) as u32
}

pub const NAL_VPS: u32 = 32;
pub const NAL_SPS: u32 = 33;
pub const NAL_PPS: u32 = 34;
pub const NAL_SEI_PREFIX: u32 = 39;
pub const NAL_SEI_SUFFIX: u32 = 40;

/// 空の項目があっても落ちない
#[test]
fn empty_nals_are_skipped() {
    let mut d = vec![0u8; 23];
    d[0] = 1;
    d[21] = 3;
    d[22] = 1;
    // VPS の並びに、長さ 0 のものと 3 のもの
    d.extend([32, 0, 2, 0, 0, 0, 3, 0x40, 1, 2]);
    assert_eq!(parse_hvcc(&d).unwrap(), (4, vec![vec![0x40, 1, 2]]));
    assert_eq!(split_annexb(&[0, 0, 1, 0, 0, 1, 0x40, 1, 2]), vec![&[0x40, 1, 2][..]]);
    assert_eq!(split_length_prefixed(&[0, 0, 0, 0, 0, 0, 0, 2, 0x40, 1], 4).unwrap(), vec![&[0x40, 1][..]]);
}

/// 長さを前に付けた NAL の並び（MP4・MKV のパケット）を分ける
pub fn split_length_prefixed(d: &[u8], len_size: usize) -> Result<Vec<&[u8]>> {
    let mut out = Vec::new();
    let mut i = 0;
    while i + len_size <= d.len() {
        let mut n = 0usize;
        for k in 0..len_size {
            n = (n << 8) | d[i + k] as usize;
        }
        i += len_size;
        if i + n > d.len() {
            return Err(err(tr!("HEVC: NAL の長さがパケットを超えています")));
        }
        // 種類（2 バイト）もない空の項目は飛ばす（FFmpeg と同じ）
        if n >= 2 {
            out.push(&d[i..i + n]);
        }
        i += n;
    }
    Ok(out)
}

/// Annex B（00 00 01 の区切り）の並びを分ける
pub fn split_annexb(d: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= d.len() {
        if d[i] == 0 && d[i + 1] == 0 && d[i + 2] == 1 {
            starts.push(i + 3);
            i += 3;
        } else {
            i += 1;
        }
    }
    let mut out = Vec::new();
    for (k, &s) in starts.iter().enumerate() {
        let mut e = if k + 1 < starts.len() { starts[k + 1] - 3 } else { d.len() };
        while e > s && d[e - 1] == 0 {
            e -= 1;
        }
        if e >= s + 2 {
            out.push(&d[s..e]);
        }
    }
    out
}

/// hvcC（MP4・MKV の HEVC の設定）から、NAL の長さのバイト数と、中のパラメーターセットの NAL
pub fn parse_hvcc(d: &[u8]) -> Result<(usize, Vec<Vec<u8>>)> {
    if d.len() < 23 {
        // Annex B の extradata
        return Ok((4, split_annexb(d).into_iter().map(|n| n.to_vec()).collect()));
    }
    if d[0] != 1 {
        return Ok((4, split_annexb(d).into_iter().map(|n| n.to_vec()).collect()));
    }
    let len_size = (d[21] & 3) as usize + 1;
    let n_arrays = d[22] as usize;
    let mut i = 23;
    let mut nals = Vec::new();
    for _ in 0..n_arrays {
        if i + 3 > d.len() {
            return Err(err(tr!("HEVC: hvcC が壊れています")));
        }
        let n = u16::from_be_bytes([d[i + 1], d[i + 2]]) as usize;
        i += 3;
        for _ in 0..n {
            if i + 2 > d.len() {
                return Err(err(tr!("HEVC: hvcC が壊れています")));
            }
            let l = u16::from_be_bytes([d[i], d[i + 1]]) as usize;
            i += 2;
            if i + l > d.len() {
                return Err(err(tr!("HEVC: hvcC が壊れています")));
            }
            if l >= 2 {
                nals.push(d[i..i + l].to_vec());
            }
            i += l;
        }
    }
    Ok((len_size, nals))
}

/// hvcC を作り直す（元の hvcC の最初の 22 バイト（プロファイルなど）を使い、パラメーターセットを入れ替える。
/// 元が Annex B なら最小の値で作る）
pub fn build_hvcc(orig: &[u8], len_size: usize, nals: &[Vec<u8>]) -> Vec<u8> {
    let mut out = if orig.len() >= 23 && orig[0] == 1 {
        orig[..22].to_vec()
    } else {
        // configurationVersion 1 と、SPS の profile_tier_level の general の 12 バイト
        let mut h = vec![1u8];
        if let Some(sps) = nals.iter().find(|n| nal_type(n) == NAL_SPS) {
            let r = unescape(sps);
            h.extend_from_slice(&r.get(3..15).unwrap_or(&[0; 12])[..]);
            h.resize(13, 0);
        } else {
            h.resize(13, 0);
        }
        // min_spatial_segmentation・parallelismType・chromaFormat・ビット深度・avgFrameRate・層の数（SPS から）
        let sps = nals.iter().find(|n| nal_type(n) == NAL_SPS).and_then(|n| Sps::parse(n).ok());
        let (cf, bl, bc, layers, nest) = sps.map_or((1, 8, 8, 1, true), |s| (s.chroma_format_idc, s.bit_depth_luma, s.bit_depth_chroma, s.max_sub_layers, s.temporal_id_nesting));
        h.extend_from_slice(&[0xF0, 0x00, 0xFC, 0xFC | cf as u8, 0xF8 | (bl - 8) as u8, 0xF8 | (bc - 8) as u8, 0x00, 0x00]);
        h.push(((layers as u8 & 7) << 3) | ((nest as u8) << 2) | 3);
        h
    };
    // タイルをやめたので、空間の区分の大きさ・並列の種類の宣言は消す（min_spatial_segmentation_idc = 0、parallelismType = 0）
    out[13] = 0xF0;
    out[14] = 0x00;
    out[15] = 0xFC;
    out[21] = (out[21] & 0xFC) | ((len_size - 1) as u8 & 3);
    let kinds = [NAL_VPS, NAL_SPS, NAL_PPS];
    let arrays: Vec<(u32, Vec<&Vec<u8>>)> = kinds.iter().map(|&k| (k, nals.iter().filter(|n| nal_type(n) == k).collect::<Vec<_>>())).filter(|(_, v)| !v.is_empty()).collect();
    out.push(arrays.len() as u8);
    for (k, v) in arrays {
        out.push(0x80 | k as u8);
        out.extend_from_slice(&(v.len() as u16).to_be_bytes());
        for n in v {
            out.extend_from_slice(&(n.len() as u16).to_be_bytes());
            out.extend_from_slice(n);
        }
    }
    out
}

// ---------------------------------------------------------------------------
// ファイルを切り出す
// ---------------------------------------------------------------------------

/// 切り出しの結果
#[derive(Clone, Debug, Default)]
pub struct SplitReport {
    pub cols: u32,
    pub rows: u32,
    pub width: u32,
    pub height: u32,
    pub frames: u64,
    /// スライスがタイルを何枚も含んでいた（規格に合わない切り出しをした）スライスの数
    pub multi_tile_slices: u64,
    pub check: Check,
}

/// 1 本の HEVC（タイルで符号化したもの）のファイル `input` から、タイルごとの映像トラックを持つ MKV `output` を作る
/// （映像トラックの title はタイルの位置。このアプリの `tiles` で 1 枚として読める）。音声などはそのまま写す。
/// `progress` には 0〜1
pub fn split_file(input: &std::path::Path, output: &std::path::Path, progress: &mut dyn FnMut(f64)) -> Result<SplitReport> {
    split_file_ex(input, output, false, progress)
}

/// `split_file` の、`force` なら切り出せない条件（タイルの境目をまたぐループフィルタなど）でも切り出すもの（確かめ用。境目の絵は変わる）
pub fn split_file_ex(input: &std::path::Path, output: &std::path::Path, force: bool, progress: &mut dyn FnMut(f64)) -> Result<SplitReport> {
    crate::init();
    write_then_replace(&[input], output, |tmp| {
        // 先に入力を開いてみる（開けないのに出力を作らない）
        drop(ffmpeg_next::format::input(input)?);
        split_into(input, ffmpeg_next::format::output(tmp)?, force, true, None, progress)
    })
}

/// 出力を隣の作業用のファイルに書き、書き終えてから `output` に置き換える（途中で失敗しても、前の `output` は残る）。
/// 入力と同じファイルは断る（読みながら上書きすると元の映像が壊れる）
fn write_then_replace<T>(inputs: &[&std::path::Path], output: &std::path::Path, f: impl FnOnce(&std::path::Path) -> Result<T>) -> Result<T> {
    if let Ok(o) = std::fs::canonicalize(output) {
        if inputs.iter().any(|i| std::fs::canonicalize(i).is_ok_and(|i| i == o)) {
            return Err(err(tf!("出力が入力と同じファイルです: {}", output.display())));
        }
    }
    // 形式は拡張子で決まるので、拡張子は残す
    let ext = output.extension().unwrap_or_default().to_string_lossy();
    let tmp = output.with_extension(format!("ltvpart.{ext}"));
    let r = f(&tmp).and_then(|r| std::fs::rename(&tmp, output).map(|_| r).map_err(Into::into));
    if r.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    r
}

/// 1 本の HEVC（タイルで符号化したもの）`input` から、タイルごとの映像のストリームだけを NUT の形で `out` へ書く（ファイルを作らない。
/// ストリームの順はタイルの並び（行の順）。プロキシを作るとき、ffmpeg.exe の標準入力へ渡して、タイルごとに NVDEC で読ませる）。
/// `cancel` で途中で止める（Err）。切り出せない映像なら Err
pub fn split_to_writer(input: &std::path::Path, out: impl std::io::Write + Send + 'static, cancel: &std::sync::atomic::AtomicBool) -> Result<SplitReport> {
    use ffmpeg_next as ff;
    crate::init();
    let io = ff::format::context::StreamIo::from_write_with_capacity(out, 1 << 20)?;
    let octx = ff::format::output_to_stream(io, None, Some("nut"))?;
    split_into(input, octx, false, false, Some(cancel), &mut |_| {})
}

/// 復号の順の時刻（DTS）を、表示の時刻から作る（FFmpeg と同じ決め方: 直前の `delay` + 1 個の表示の時刻のいちばん小さいもの）。
/// FFmpeg は 1 枚の上限を超える絵（32K）の SPS を読めず、並べ替えの数が分からないので、B フレームのある 32K の MKV では
/// DTS を表示の時刻のままにしてしまう（順が戻るので、入れ物に書けない）
pub(crate) struct Dts {
    delay: usize,
    seen: Vec<i64>,
}

impl Dts {
    pub(crate) fn new(delay: usize) -> Dts {
        Dts { delay, seen: Vec::new() }
    }

    pub(crate) fn next(&mut self, pts: Option<i64>) -> Option<i64> {
        let t = pts?;
        let at = self.seen.partition_point(|&x| x < t);
        self.seen.insert(at, t);
        (self.seen.len() > self.delay).then(|| self.seen.remove(0))
    }
}

/// `split_file_ex`・`split_to_writer` の中身: `octx` に、タイルの映像トラック（と `with_audio` なら音声・字幕）を書く
fn split_into(input: &std::path::Path, mut octx: ffmpeg_next::format::context::Output, force: bool, with_audio: bool, cancel: Option<&std::sync::atomic::AtomicBool>, progress: &mut dyn FnMut(f64)) -> Result<SplitReport> {
    use ffmpeg_next as ff;
    let mut ictx = ff::format::input(input)?;
    let vst = ictx.streams().best(ff::media::Type::Video).ok_or_else(|| err(tr!("映像がありません")))?;
    let vidx = vst.index();
    // SAFETY: codecpar は入力が開いている間だけ読む
    let (codec_id, extradata) = unsafe {
        let p = vst.parameters();
        let cp = &*p.as_ptr();
        let ed = if cp.extradata.is_null() { Vec::new() } else { std::slice::from_raw_parts(cp.extradata, cp.extradata_size as usize).to_vec() };
        (cp.codec_id, ed)
    };
    if codec_id != ff::ffi::AVCodecID::AV_CODEC_ID_HEVC {
        return Err(err(tr!("HEVC の映像ではありません")));
    }
    let (len_size, ps) = parse_hvcc(&extradata)?;
    let annexb_packets = extradata.is_empty() || extradata[0] != 1;
    let vps = ps.iter().find(|n| nal_type(n) == NAL_VPS).cloned();
    let sps_nal = ps.iter().find(|n| nal_type(n) == NAL_SPS).ok_or_else(|| err(tr!("SPS が extradata にありません")))?;
    let pps_nal = ps.iter().find(|n| nal_type(n) == NAL_PPS).ok_or_else(|| err(tr!("PPS が extradata にありません")))?;
    let mut sp = Splitter::new(Sps::parse(sps_nal)?, Pps::parse(pps_nal)?)?;
    let check = sp.check();
    let refuse = |c: &Check| -> Result<()> {
        if !c.fatal.is_empty() || (!c.problems.is_empty() && !force) {
            return Err(err(tf!("このファイルはタイルに切り出せません: {}", c.fatal.iter().chain(&c.problems).cloned().collect::<Vec<_>>().join(tr!("、")))));
        }
        Ok(())
    };
    refuse(&check)?;
    let n = sp.tiles.len();
    let (cols, rows) = (sp.cols, sp.rows);
    let (full_w, full_h) = {
        let last = sp.tiles.last().unwrap();
        (last.x + last.width, last.y + last.height)
    };
    let in_tb = vst.time_base();
    let duration = ictx.duration() as f64 / ff::ffi::AV_TIME_BASE as f64;
    // 映像（タイルの数）
    let mut map: Vec<Option<usize>> = vec![None; ictx.nb_streams() as usize];
    let tile_params = |k: usize, sp: &Splitter| -> Vec<u8> {
        let mut nals = Vec::new();
        if let Some(v) = &vps {
            nals.push(v.clone());
        }
        nals.push(sp.sps_nal[k].clone());
        nals.push(sp.pps_nal[k].clone());
        build_hvcc(&extradata, 4, &nals)
    };
    for k in 0..n {
        let mut os = octx.add_stream(ff::encoder::find(ff::codec::Id::None))?;
        os.set_parameters(vst.parameters());
        os.set_time_base(in_tb);
        let t = &sp.tiles[k];
        let hv = tile_params(k, &sp);
        // SAFETY: codecpar を書き換える。extradata は av_malloc で取り、codecpar が解放する
        unsafe {
            let cp = &mut *(*os.as_mut_ptr()).codecpar;
            cp.codec_tag = 0;
            // 符号化した大きさ（表示の窓は SPS の中）
            cp.width = (t.width) as i32;
            cp.height = (t.height) as i32;
            // FFmpeg が調べられなかった大きさ（32K）でも、B フレームの分の遅れを入れ物に伝える（最初の DTS を作るのに要る）
            cp.video_delay = cp.video_delay.max(sp.sps.max_reorder as i32);
            if !cp.extradata.is_null() {
                ff::ffi::av_free(cp.extradata as *mut _);
            }
            cp.extradata = ff::ffi::av_mallocz(hv.len() + ff::ffi::AV_INPUT_BUFFER_PADDING_SIZE as usize) as *mut u8;
            std::ptr::copy_nonoverlapping(hv.as_ptr(), cp.extradata, hv.len());
            cp.extradata_size = hv.len() as i32;
        }
        let pos = if (cols, rows) == (2, 2) { ["TL", "TR", "BL", "BR"][k].to_string() } else { format!("r{}c{}", t.row, t.col) };
        let mut md = ff::Dictionary::new();
        md.set("title", &format!("{pos} {cols}x{rows} {full_w}x{full_h} {}x{}+{}+{}", t.width, t.height, t.x, t.y));
        os.set_metadata(md);
    }
    // 音声・字幕はそのまま（データ・添付のストリームは MKV が受け付けないので写さない）
    for st in ictx.streams() {
        if !with_audio || st.index() == vidx || !matches!(st.parameters().medium(), ff::media::Type::Audio | ff::media::Type::Subtitle) {
            continue;
        }
        let mut os = octx.add_stream(ff::encoder::find(ff::codec::Id::None))?;
        os.set_parameters(st.parameters());
        unsafe {
            (*(*os.as_mut_ptr()).codecpar).codec_tag = 0;
        }
        os.set_time_base(st.time_base());
        os.set_metadata(st.metadata().to_owned());
        map[st.index()] = Some(os.index());
    }
    octx.write_header()?;
    let out_tb: Vec<ff::Rational> = octx.streams().map(|s| s.time_base()).collect();
    let mut report = SplitReport { cols, rows, width: full_w, height: full_h, check, ..Default::default() };
    let mut bufs: Vec<Vec<u8>> = vec![Vec::new(); n];
    let mut redo_dts = (!crate::tile_encode::ffmpeg_can_mux(full_w, full_h)).then(|| Dts::new(sp.sps.max_reorder as usize));
    for (st, mut pkt) in ictx.packets() {
        if cancel.is_some_and(|c| c.load(std::sync::atomic::Ordering::Relaxed)) {
            return Err(err(tr!("中止しました")));
        }
        let si = st.index();
        if si != vidx {
            if let Some(o) = map[si] {
                pkt.rescale_ts(st.time_base(), out_tb[o]);
                pkt.set_stream(o);
                pkt.set_position(-1);
                pkt.write_interleaved(&mut octx)?;
            }
            continue;
        }
        let Some(data) = pkt.data() else { continue };
        let nals: Vec<&[u8]> = if annexb_packets { split_annexb(data) } else { split_length_prefixed(data, len_size)? };
        for b in &mut bufs {
            b.clear();
        }
        let put = |b: &mut Vec<u8>, nal: &[u8]| {
            b.extend_from_slice(&(nal.len() as u32).to_be_bytes());
            b.extend_from_slice(nal);
        };
        // 途中の SPS・PPS（キーフレームごとに入れる符号化）: パケットの中の分を先に読み、両方そろえてから作り直す。
        // 出力の映像トラックは最初のタイルの並びで決めたので、並び・大きさが変わったら止める。切り出せる条件も確かめ直す
        let (mut new_sps, mut new_pps) = (None, None);
        for nal in nals.iter().filter(|n| n.len() >= 2) {
            match nal_type(nal) {
                NAL_SPS => new_sps = Some(Sps::parse(nal)?),
                NAL_PPS => new_pps = Some(Pps::parse(nal)?),
                _ => {}
            }
        }
        if new_sps.is_some() || new_pps.is_some() {
            let ns = Splitter::new(new_sps.unwrap_or_else(|| sp.sps.clone()), new_pps.unwrap_or_else(|| sp.pps.clone()))?;
            refuse(&ns.check())?;
            if ns.tiles != sp.tiles {
                return Err(err(tr!("途中でタイルの並び・絵の大きさが変わる映像には対応していません")));
            }
            sp = ns;
        }
        for nal in nals {
            if nal.len() < 2 {
                continue;
            }
            match nal_type(nal) {
                NAL_VPS => bufs.iter_mut().for_each(|b| put(b, nal)),
                NAL_SPS => {
                    for (k, b) in bufs.iter_mut().enumerate() {
                        put(b, &sp.sps_nal[k]);
                    }
                }
                NAL_PPS => {
                    for (k, b) in bufs.iter_mut().enumerate() {
                        put(b, &sp.pps_nal[k]);
                    }
                }
                NAL_SEI_PREFIX | NAL_SEI_SUFFIX => {}
                t if t < 32 => {
                    let parts = sp.split_slice(nal)?;
                    if parts.len() > 1 {
                        report.multi_tile_slices += 1;
                    }
                    for (k, nn, _) in parts {
                        put(bufs.get_mut(k).ok_or_else(|| err(tr!("HEVC: タイルの番号が不正です")))?, &nn);
                    }
                }
                // AUD・EOS など
                _ => bufs.iter_mut().for_each(|b| put(b, nal)),
            }
        }
        let dts = match redo_dts.as_mut() {
            Some(d) => d.next(pkt.pts()),
            None => pkt.dts(),
        };
        for (k, b) in bufs.iter().enumerate() {
            let mut p = ff::Packet::copy(b);
            p.set_pts(pkt.pts());
            p.set_dts(dts);
            p.set_duration(pkt.duration());
            p.set_flags(pkt.flags());
            p.rescale_ts(in_tb, out_tb[k]);
            p.set_stream(k);
            p.write_interleaved(&mut octx)?;
        }
        report.frames += 1;
        if let Some(t) = pkt.pts() {
            if duration > 0.0 {
                progress((t as f64 * f64::from(in_tb) / duration).clamp(0.0, 1.0));
            }
        }
    }
    // 途中で読めなくなったのを (ドライブが外れた・不良セクターなど)、ファイルの終わりとみなさない
    if let Some(e) = crate::read_error(&ictx) {
        return Err(e);
    }
    octx.write_trailer()?;
    progress(1.0);
    Ok(report)
}

// ---------------------------------------------------------------------------
// 読みながら切り出す（ファイルを作らない）
// ---------------------------------------------------------------------------

/// 1 本の HEVC（タイル付き）のパケットから、タイル 1 枚の分のパケットを作る（デコーダーに直接渡す。`video::VideoDecoder`）。
/// 途中の SPS・PPS に合わせて作り直す（タイルの並び・大きさが変わったら止める）
#[derive(Clone, Debug)]
pub struct TileExtract {
    sp: Splitter,
    k: usize,
    len_size: usize,
    /// デコーダーに渡す extradata（hvcC。VPS とタイルの SPS・PPS）
    pub hvcc: Vec<u8>,
    /// タイルの位置と大きさ（表示の窓を除いた大きさ）
    pub rect: TileRect,
}

impl TileExtract {
    /// `extradata` は元の映像の hvcC（MKV・MP4。SPS・PPS を含むもの）。`k` はタイルの番号（行の順）
    pub fn new(extradata: &[u8], k: usize) -> Result<TileExtract> {
        if extradata.first() != Some(&1) {
            return Err(err(tr!("HEVC: hvcC がありません (MKV・MP4 のタイル付きの HEVC だけ読みながら切り出せます)")));
        }
        let (len_size, ps) = parse_hvcc(extradata)?;
        let sps = ps.iter().find(|n| nal_type(n) == NAL_SPS).ok_or_else(|| err(tr!("SPS が extradata にありません")))?;
        let pps = ps.iter().find(|n| nal_type(n) == NAL_PPS).ok_or_else(|| err(tr!("PPS が extradata にありません")))?;
        let sp = Splitter::new(Sps::parse(sps)?, Pps::parse(pps)?)?;
        let c = sp.check();
        if !c.fatal.is_empty() || !c.problems.is_empty() {
            return Err(err(tf!("タイルに切り出せません: {}", c.fatal.iter().chain(&c.problems).cloned().collect::<Vec<_>>().join(tr!("、")))));
        }
        let rect = sp.tiles.get(k).cloned().ok_or_else(|| err(tr!("HEVC: タイルの番号が不正です")))?;
        let mut nals: Vec<Vec<u8>> = ps.iter().filter(|n| nal_type(n) == NAL_VPS).cloned().collect();
        nals.push(sp.sps_nal[k].clone());
        nals.push(sp.pps_nal[k].clone());
        let hvcc = build_hvcc(extradata, 4, &nals);
        Ok(TileExtract { sp, k, len_size, hvcc, rect })
    }

    /// 切り出しの準備（タイルの並び）
    pub fn splitter(&self) -> &Splitter {
        &self.sp
    }

    /// 元のパケットのデータ `data`（長さ付きの NAL）から、タイルの分のパケットのデータ（4 バイトの長さ付きの NAL）を `out` に作る
    pub fn packet(&mut self, data: &[u8], out: &mut Vec<u8>) -> Result<()> {
        out.clear();
        let nals = split_length_prefixed(data, self.len_size)?;
        let (mut new_sps, mut new_pps) = (None, None);
        for nal in nals.iter().filter(|n| n.len() >= 2) {
            match nal_type(nal) {
                NAL_SPS => new_sps = Some(Sps::parse(nal)?),
                NAL_PPS => new_pps = Some(Pps::parse(nal)?),
                _ => {}
            }
        }
        if new_sps.is_some() || new_pps.is_some() {
            let ns = Splitter::new(new_sps.unwrap_or_else(|| self.sp.sps.clone()), new_pps.unwrap_or_else(|| self.sp.pps.clone()))?;
            let c = ns.check();
            if !c.fatal.is_empty() || !c.problems.is_empty() || ns.tiles != self.sp.tiles {
                return Err(err(tr!("途中でタイルの並び・大きさ・切り出せる条件が変わる映像には対応していません")));
            }
            self.sp = ns;
        }
        let put = |out: &mut Vec<u8>, nal: &[u8]| {
            out.extend_from_slice(&(nal.len() as u32).to_be_bytes());
            out.extend_from_slice(nal);
        };
        for nal in nals {
            if nal.len() < 2 {
                continue;
            }
            match nal_type(nal) {
                NAL_SPS => put(out, &self.sp.sps_nal[self.k]),
                NAL_PPS => put(out, &self.sp.pps_nal[self.k]),
                NAL_SEI_PREFIX | NAL_SEI_SUFFIX => {}
                t if t < 32 => {
                    for (_, n, _) in self.sp.split_slice_only(nal, Some(self.k))? {
                        put(out, &n);
                    }
                }
                // VPS・AUD・EOS など
                _ => put(out, nal),
            }
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// つなぎ合わせ（切り出しの逆）
// ---------------------------------------------------------------------------
//
// NVENC は 1 枚 8192x8192 までなので、16K はタイルごとに別に符号化して、ビットストリームのまま 1 本のタイル付きの HEVC に
// つなぐ。つないだ 1 本は、ほかのソフト（CPU の HEVC デコーダー）でも 1 枚の 16K として読める。読むときは `Splitter` で
// 元のタイルに戻せば、符号化したときと同じ絵になる（ずれない）。
//
// つなげる条件（`Merger::new` と `merge_au` で確かめる）: 全部のタイルが同じ設定（SPS・PPS が大きさのほかは同じ）、
// タイル・WPP なしで符号化してある、同じフレームのタイルでフレームの種類（NAL の種類）・POC・参照の組がそろっている
// （GOP・B フレームの数を同じにし、シーンの切り替わりでの I フレームの挿入を切る）。
// 全体で読んだときに元と同じ絵になるには、さらに TMVP を使っていないこと（NVENC は使わない）と、動きベクトルが絵の外を
// 指していないこと（タイルごとの符号化では絵の外を指せるので、そこは隣のタイルの絵を参照してずれる）が要る。

/// タイル 1 枚の映像のパラメーターセット（NAL。エミュレーション防止あり）
#[derive(Clone, Debug, Default)]
pub struct TileParams {
    pub vps: Option<Vec<u8>>,
    pub sps: Vec<u8>,
    pub pps: Vec<u8>,
}

impl TileParams {
    /// NAL の並びの最初の VPS・SPS・PPS（SPS か PPS がなければ None）
    pub fn from_nals<'a>(nals: impl IntoIterator<Item = &'a [u8]>) -> Option<TileParams> {
        let (mut v, mut s, mut p) = (None, None, None);
        for n in nals {
            if n.len() < 2 {
                continue;
            }
            match nal_type(n) {
                NAL_VPS if v.is_none() => v = Some(n.to_vec()),
                NAL_SPS if s.is_none() => s = Some(n.to_vec()),
                NAL_PPS if p.is_none() => p = Some(n.to_vec()),
                _ => {}
            }
        }
        Some(TileParams { vps: v, sps: s?, pps: p? })
    }
}

/// つなぎ合わせの準備（タイルの並びとパラメーターセットごと）
#[derive(Clone, Debug)]
pub struct Merger {
    pub cols: u32,
    pub rows: u32,
    /// つないだ絵の大きさ（表示の窓を除いた大きさ）
    pub width: u32,
    pub height: u32,
    /// タイルの位置（行の順、行の中は列の順。入力の順と同じ）
    pub tiles: Vec<TileRect>,
    sps: Vec<Sps>,
    pps: Vec<Pps>,
    /// つないだ映像の VPS（最初のタイルのもののレベルを変えたもの）・SPS・PPS（NAL）
    pub vps_nal: Option<Vec<u8>>,
    pub sps_nal: Vec<u8>,
    pub pps_nal: Vec<u8>,
    width_ctbs: u32,
    pic_ctbs: u32,
    /// つなげるが、全体で読んだときにずれることがある・規格の制限に合わない点
    pub warnings: Vec<String>,
}

impl Merger {
    /// `params` はタイルの数（`cols` x `rows`。行の順）
    pub fn new(cols: u32, rows: u32, params: &[TileParams]) -> Result<Merger> {
        let n = (cols as usize) * (rows as usize);
        if cols == 0 || rows == 0 || params.len() != n {
            return Err(err(tf!("タイルの数 ({}) が {cols}x{rows} の並びと合いません", params.len())));
        }
        let sps = params.iter().map(|p| Sps::parse(&p.sps)).collect::<Result<Vec<_>>>()?;
        let pps = params.iter().map(|p| Pps::parse(&p.pps)).collect::<Result<Vec<_>>>()?;
        // 大きさ・表示の窓・HRD・レベル（大きさで変わる）のほかは、全部のタイルで同じ設定でなければならない
        let norm = |s: &Sps| s.rewrite_ex(64, 64, None, [false; 4], true).map(|n| set_level(&n, 24));
        let norm0 = norm(&sps[0])?;
        for (k, (s, p)) in sps.iter().zip(&pps).enumerate() {
            if s.separate_colour_plane {
                return Err(err(tr!("色の面を分けた 4:4:4 (separate_colour_plane_flag = 1) には対応していません")));
            }
            if s.profile_idc > 4 {
                return Err(err(tf!("このプロファイル ({}) には対応していません", s.profile_idc)));
            }
            if p.tiles || p.wpp {
                return Err(err(tf!("タイル {k} はタイルか WPP を使って符号化されています (つなぐ前のタイルは、どちらも使わずに符号化してください)")));
            }
            if p.sps_id != s.id {
                return Err(err(tf!("タイル {k}: PPS の SPS の番号が違います")));
            }
            if k > 0 && norm(s)? != norm0 {
                return Err(err(tf!("タイル {k} の SPS (符号化の設定) が最初のタイルと違います")));
            }
            if k > 0 && p.rbsp != pps[0].rbsp {
                return Err(err(tf!("タイル {k} の PPS (符号化の設定) が最初のタイルと違います")));
            }
        }
        let ctb = sps[0].ctb();
        let (sub_w, sub_h) = match sps[0].chroma_array_type() {
            1 => (2, 2),
            2 => (2, 1),
            _ => (1, 1),
        };
        let at = |c: u32, r: u32| (r * cols + c) as usize;
        let win = |s: &Sps| s.conf_win.unwrap_or([0; 4]);
        // 列の幅・行の高さ（符号化した大きさと、右・下の切り落とし）。同じ列・行のタイルはそろえる
        let col_px: Vec<(u32, u32)> = (0..cols).map(|c| (sps[at(c, 0)].width, win(&sps[at(c, 0)])[1])).collect();
        let row_px: Vec<(u32, u32)> = (0..rows).map(|r| (sps[at(0, r)].height, win(&sps[at(0, r)])[3])).collect();
        for r in 0..rows {
            for c in 0..cols {
                let k = at(c, r);
                let (s, w) = (&sps[k], win(&sps[k]));
                if (s.width, w[1]) != col_px[c as usize] || (s.height, w[3]) != row_px[r as usize] {
                    return Err(err(tf!("タイル {k} の大きさ ({}x{}) が、同じ列・行のタイルと違います", s.width, s.height)));
                }
                if w[0] != 0 || w[2] != 0 {
                    return Err(err(tf!("タイル {k} に左・上の切り落とし (表示の窓) があります")));
                }
                if c + 1 < cols && (s.width % ctb != 0 || w[1] != 0) {
                    return Err(err(tf!("右の端でないタイルの幅は、CTB ({ctb}) の倍数で切り落としなしにしてください (タイル {k}: 幅 {})", s.width)));
                }
                if r + 1 < rows && (s.height % ctb != 0 || w[3] != 0) {
                    return Err(err(tf!("下の端でないタイルの高さは、CTB ({ctb}) の倍数で切り落としなしにしてください (タイル {k}: 高さ {})", s.height)));
                }
            }
        }
        let col_w: Vec<u32> = col_px.iter().map(|&(w, _)| w.div_ceil(ctb)).collect();
        let row_h: Vec<u32> = row_px.iter().map(|&(h, _)| h.div_ceil(ctb)).collect();
        let (wc, hc) = (col_w.iter().sum::<u32>(), row_h.iter().sum::<u32>());
        let coded_w: u32 = col_px.iter().map(|x| x.0).sum();
        let coded_h: u32 = row_px.iter().map(|x| x.0).sum();
        let (right, bottom) = (col_px[cols as usize - 1].1, row_px[rows as usize - 1].1);
        let uniform = uniform_sizes(cols, wc) == col_w && uniform_sizes(rows, hc) == row_h;
        let full_win = (right != 0 || bottom != 0).then_some([0, right, 0, bottom]);
        // 16K はどのレベルの上限も超えるが、レベルは 6.2 にしておく（`MERGED_LEVEL_IDC`）
        let sps_nal = set_level(&sps[0].rewrite_ex(coded_w, coded_h, full_win, [false; 4], true)?, 24);
        let pps_nal = pps[0].rewrite_with_tiles(&col_w, &row_h, uniform)?;
        let vps_nal = params[0].vps.as_ref().map(|v| set_level(v, 48));
        let mut tiles = Vec::with_capacity(n);
        let mut y_ctb = 0;
        for r in 0..rows {
            let mut x_ctb = 0;
            for c in 0..cols {
                let s = &sps[at(c, r)];
                let w = win(s);
                let (cw, rh) = (col_w[c as usize], row_h[r as usize]);
                tiles.push(TileRect { col: c, row: r, x_ctb, y_ctb, w_ctb: cw, h_ctb: rh, x: x_ctb * ctb, y: y_ctb * ctb, width: s.width - w[1] * sub_w, height: s.height - w[3] * sub_h });
                x_ctb += cw;
            }
            y_ctb += row_h[r as usize];
        }
        let mut warnings = Vec::new();
        if sps[0].temporal_mvp {
            warnings.push(tr!("TMVP が有効です (sps_temporal_mvp_enabled_flag = 1)。つないだ 1 本を全体で読むと、タイルの右の端の近くで絵がずれることがあります (タイルに戻して読むときはずれません)").into());
        }
        if col_px.iter().any(|&(w, _)| w < 256) || row_px.iter().any(|&(h, _)| h < 64) {
            warnings.push(tr!("タイルの幅が 256 画素・高さが 64 画素より小さいものがあり、規格 (Main など) の制限に合いません").into());
        }
        Ok(Merger { cols, rows, width: coded_w - right * sub_w, height: coded_h - bottom * sub_h, tiles, sps, pps, vps_nal, sps_nal, pps_nal, width_ctbs: wc, pic_ctbs: wc * hc, warnings })
    }

    /// タイル `k` のスライスの NAL を、つないだ絵のスライスに書き換える（と、フレームがそろっているかを比べる値）
    fn merge_slice(&self, k: usize, nal: &[u8]) -> Result<(Vec<u8>, SliceHeader, (usize, Vec<u8>))> {
        let h = parse_slice(nal, &self.sps[k], &self.pps[k])?;
        let rbsp = unescape(&nal[..nal.len().min(4096)]);
        let t = &self.tiles[k];
        let addr = (t.y_ctb + h.address / t.w_ctb) * self.width_ctbs + t.x_ctb + h.address % t.w_ctb;
        let first = addr == 0;
        let mut w = BitWriter::default();
        w.copy(&rbsp, 0, 16);
        w.bit(first as u32);
        // no_output_of_prior_pics・pps_id はそのまま
        w.copy(&rbsp, 17, h.pos_after_pps_id);
        if !first {
            if self.pps[k].dependent_slice_segments {
                w.bit(h.dependent as u32);
            }
            w.u(addr, ceil_log2(self.pic_ctbs));
        }
        w.copy(&rbsp, h.pos_after_address, h.pos_entry);
        // num_entry_point_offsets = 0（スライスはタイル 1 枚の中）
        w.ue(0);
        let ext_end = {
            let mut r = BitReader::at(&rbsp, h.pos_after_entry);
            if self.pps[k].slice_header_extension {
                let n = r.ue()?;
                r.skip(n as usize * 8)?;
            }
            r.pos
        };
        w.copy(&rbsp, h.pos_after_entry, ext_end);
        w.trailing();
        let mut out = escape(&w.d);
        out.extend_from_slice(&nal[h.data_start..]);
        let mut sig = BitWriter::default();
        sig.copy(&rbsp, h.pos_poc, h.pos_after_refs);
        Ok((out, h, (sig.bits, sig.d)))
    }

    /// 1 フレームの分（タイルごとの NAL の並び。入力の順）を、1 フレームの NAL の並びにつなぐ。
    /// AUD などは最初のタイルのものを使い、SEI は捨てる。途中の VPS・SPS・PPS はつないだものに置き換える
    pub fn merge_au(&self, aus: &[Vec<&[u8]>]) -> Result<Vec<Vec<u8>>> {
        if aus.len() != self.tiles.len() {
            return Err(err(tr!("タイルの数が違います")));
        }
        let (mut head, mut slices, mut tail) = (Vec::new(), Vec::new(), Vec::new());
        let mut sig0: Option<(u32, (usize, Vec<u8>))> = None;
        for (k, au) in aus.iter().enumerate() {
            let mut n_vcl = 0;
            for &nal in au {
                // EOS・EOB はヘッダーの 2 バイトだけ
                if nal.len() < 2 {
                    continue;
                }
                match nal_type(nal) {
                    NAL_VPS => {
                        if k == 0 {
                            head.push(self.vps_nal.clone().unwrap_or_else(|| set_level(nal, 48)));
                        }
                    }
                    NAL_SPS => {
                        if unescape(nal) != self.sps[k].rbsp {
                            return Err(err(tf!("タイル {k}: 途中で SPS が変わる映像はつなげません")));
                        }
                        if k == 0 {
                            head.push(self.sps_nal.clone());
                        }
                    }
                    NAL_PPS => {
                        if unescape(nal) != self.pps[k].rbsp {
                            return Err(err(tf!("タイル {k}: 途中で PPS が変わる映像はつなげません")));
                        }
                        if k == 0 {
                            head.push(self.pps_nal.clone());
                        }
                    }
                    NAL_SEI_PREFIX | NAL_SEI_SUFFIX => {}
                    t if t < 32 => {
                        let (m, h, sig) = self.merge_slice(k, nal)?;
                        if !h.dependent {
                            let s = (h.nal_type, sig);
                            match &sig0 {
                                None => sig0 = Some(s),
                                Some(s0) if *s0 != s => {
                                    return Err(err(tf!(
                                        "タイル {k} のフレームの種類・POC・参照の組が、最初のタイルと違います (GOP の長さ・B フレームの数をそろえ、シーンの切り替わりでの I フレームの挿入を切ってください)"
                                    )));
                                }
                                _ => {}
                            }
                        }
                        slices.push(m);
                        n_vcl += 1;
                    }
                    // AUD・EOS など（最初のタイルの分）
                    _ => {
                        if k == 0 {
                            if n_vcl == 0 { head.push(nal.to_vec()) } else { tail.push(nal.to_vec()) }
                        }
                    }
                }
            }
            if n_vcl == 0 {
                return Err(err(tf!("タイル {k}: このフレームの絵がありません")));
            }
        }
        head.extend(slices);
        head.extend(tail);
        Ok(head)
    }
}

/// つなぎ合わせの結果
#[derive(Clone, Debug, Default)]
pub struct MergeReport {
    pub cols: u32,
    pub rows: u32,
    pub width: u32,
    pub height: u32,
    pub frames: u64,
    pub warnings: Vec<String>,
}

/// タイルごとの HEVC（タイル・WPP なしで、同じ設定で符号化したもの）を、デコードし直さずに 1 本のタイル付きの HEVC につなぐ。
/// `inputs`: タイルの数のファイル（行の順。それぞれの最初の映像。`grid` = (列, 行)。None なら数が平方数のとき正方形）か、
/// タイルの映像トラックを持つ 1 つのファイル（このアプリのタイルに分けた書き出し。トラックの title から並びを決める）。
/// `output` の拡張子が .hevc・.h265・.265 なら Annex B のまま書く。ほかは MKV・MP4 など（最初の入力の音声なども写す）。
/// `progress` には 0〜1
pub fn merge_file(inputs: &[std::path::PathBuf], grid: Option<(u32, u32)>, output: &std::path::Path, progress: &mut dyn FnMut(f64)) -> Result<MergeReport> {
    let list: Vec<&std::path::Path> = inputs.iter().map(|p| p.as_path()).collect();
    write_then_replace(&list, output, |tmp| merge_to(inputs, grid, tmp, progress))
}

fn merge_to(inputs: &[std::path::PathBuf], grid: Option<(u32, u32)>, output: &std::path::Path, progress: &mut dyn FnMut(f64)) -> Result<MergeReport> {
    use ffmpeg_next as ff;
    use std::collections::VecDeque;
    crate::init();
    if inputs.is_empty() {
        return Err(err(tr!("入力がありません")));
    }
    let ictxs = inputs.iter().map(ff::format::input).collect::<std::result::Result<Vec<_>, _>>()?;
    // タイルの元（入力の番号, ストリームの番号）
    let (cols, rows, srcs): (u32, u32, Vec<(usize, usize)>) = if ictxs.len() == 1 {
        let l = crate::tiles::layout_of_input(&ictxs[0]).ok_or_else(|| err(tr!("タイルの映像トラックが見つかりません (タイルごとのファイルを並べて指定してください)")))?;
        if let Some(g) = grid {
            if g != (l.cols, l.rows) {
                return Err(err(tf!("タイルの並び ({}x{}) が指定 ({}x{}) と違います", l.cols, l.rows, g.0, g.1)));
            }
        }
        (l.cols, l.rows, l.tiles.iter().map(|t| (0, t.stream_index as usize)).collect())
    } else {
        let n = ictxs.len() as u32;
        let (c, r) = match grid {
            Some(g) => g,
            None => {
                let s = (n as f64).sqrt().round() as u32;
                if s * s != n {
                    return Err(err(tf!("タイルの並び (列x行) を指定してください ({n} 個)")));
                }
                (s, s)
            }
        };
        let mut v = Vec::new();
        for (i, ic) in ictxs.iter().enumerate() {
            let st = ic.streams().best(ff::media::Type::Video).ok_or_else(|| err(tf!("{} に映像がありません", inputs[i].display())))?;
            v.push((i, st.index()));
        }
        (c, r, v)
    };
    let n = srcs.len();
    // それぞれの extradata
    let mut extradata = Vec::with_capacity(n);
    for &(f, s) in &srcs {
        let st = ictxs[f].stream(s).ok_or_else(|| err(tr!("ストリームがありません")))?;
        // SAFETY: codecpar は入力が開いている間だけ読む
        let (id, ed) = unsafe {
            let cp = &*st.parameters().as_ptr();
            let ed = if cp.extradata.is_null() { Vec::new() } else { std::slice::from_raw_parts(cp.extradata, cp.extradata_size as usize).to_vec() };
            (cp.codec_id, ed)
        };
        if id != ff::ffi::AVCodecID::AV_CODEC_ID_HEVC {
            return Err(err(tr!("HEVC の映像ではないタイルがあります")));
        }
        extradata.push(ed);
    }
    let annexb: Vec<bool> = extradata.iter().map(|e| e.is_empty() || e[0] != 1).collect();
    let len_size: Vec<usize> = extradata.iter().map(|e| parse_hvcc(e).map(|x| x.0).unwrap_or(4)).collect();

    struct Reader {
        ictxs: Vec<ff::format::context::Input>,
        srcs: Vec<(usize, usize)>,
        queues: Vec<VecDeque<ff::Packet>>,
        /// 最初の入力のタイルでないパケット（音声など。`keep_others` のときだけためる）
        others: VecDeque<ff::Packet>,
        keep_others: bool,
        eof: Vec<bool>,
    }
    impl Reader {
        /// タイル `i` のパケットを 1 つ以上ためる（終わりなら false）
        fn fill(&mut self, i: usize) -> Result<bool> {
            let f = self.srcs[i].0;
            while self.queues[i].is_empty() {
                if self.eof[f] {
                    return Ok(false);
                }
                let mut p = ff::Packet::empty();
                match p.read(&mut self.ictxs[f]) {
                    Ok(()) => {
                        let s = p.stream();
                        if let Some(j) = self.srcs.iter().position(|&x| x == (f, s)) {
                            self.queues[j].push_back(p);
                        } else if f == 0 && self.keep_others {
                            self.others.push_back(p);
                        }
                    }
                    Err(ff::Error::Eof) => self.eof[f] = true,
                    Err(e) => return Err(e.into()),
                }
            }
            Ok(true)
        }
    }
    let nin = ictxs.len();
    let raw = matches!(output.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).as_deref(), Some("hevc" | "h265" | "265"));
    let mut rd = Reader { ictxs, srcs: srcs.clone(), queues: (0..n).map(|_| VecDeque::new()).collect(), others: VecDeque::new(), keep_others: !raw, eof: vec![false; nin] };
    let nals_of = |i: usize, d: &[u8]| -> Result<Vec<Vec<u8>>> {
        Ok(if annexb[i] { split_annexb(d) } else { split_length_prefixed(d, len_size[i])? }.into_iter().map(|x| x.to_vec()).collect())
    };
    // パラメーターセット（extradata になければ最初のパケットから）
    let mut params = Vec::with_capacity(n);
    for i in 0..n {
        let from_ed = parse_hvcc(&extradata[i]).ok().and_then(|(_, v)| TileParams::from_nals(v.iter().map(|x| x.as_slice())));
        let p = match from_ed {
            Some(p) => p,
            None => {
                if !rd.fill(i)? {
                    return Err(err(tf!("タイル {i} に映像のパケットがありません")));
                }
                let d = rd.queues[i][0].data().unwrap_or(&[]).to_vec();
                let v = nals_of(i, &d)?;
                TileParams::from_nals(v.iter().map(|x| x.as_slice())).ok_or_else(|| err(tf!("タイル {i} の SPS・PPS が見つかりません")))?
            }
        };
        params.push(p);
    }
    let m = Merger::new(cols, rows, &params)?;
    let mut report = MergeReport { cols, rows, width: m.width, height: m.height, warnings: m.warnings.clone(), ..Default::default() };
    let (f0, s0) = srcs[0];
    let in_tb = rd.ictxs[f0].stream(s0).unwrap().time_base();
    let tbs: Vec<ff::Rational> = srcs.iter().map(|&(f, s)| rd.ictxs[f].stream(s).unwrap().time_base()).collect();
    let duration = rd.ictxs[f0].duration() as f64 / ff::ffi::AV_TIME_BASE as f64;
    let mut raw_out = None;
    let mut octx = None;
    let mut map: Vec<Option<usize>> = Vec::new();
    let mut out_tb = Vec::new();
    let ps: Vec<Vec<u8>> = m.vps_nal.iter().cloned().chain([m.sps_nal.clone(), m.pps_nal.clone()]).collect();
    if raw {
        let mut w = std::io::BufWriter::new(std::fs::File::create(output)?);
        for p in &ps {
            std::io::Write::write_all(&mut w, &[0, 0, 0, 1])?;
            std::io::Write::write_all(&mut w, p)?;
        }
        raw_out = Some(w);
    } else {
        let mut o = ff::format::output(output)?;
        {
            let vst = rd.ictxs[f0].stream(s0).unwrap();
            let mut os = o.add_stream(ff::encoder::find(ff::codec::Id::None))?;
            os.set_parameters(vst.parameters());
            os.set_time_base(in_tb);
            // フレームレート（MKV の DefaultDuration）。32K などは FFmpeg がつないだ絵の SPS を読めない（1 枚の上限を超える）ので、
            // 書いておかないと読むときにフレームレートが分からない
            os.set_avg_frame_rate(vst.avg_frame_rate());
            os.set_rate(vst.rate());
            let mut hv = build_hvcc(&extradata[0], 4, &ps);
            if hv.len() > 12 {
                hv[12] = MERGED_LEVEL_IDC;
            }
            // SAFETY: codecpar を書き換える。extradata は av_malloc で取り、codecpar が解放する
            unsafe {
                let cp = &mut *(*os.as_mut_ptr()).codecpar;
                cp.codec_tag = 0;
                cp.width = m.width as i32;
                cp.height = m.height as i32;
                cp.level = MERGED_LEVEL_IDC as i32;
                if !cp.extradata.is_null() {
                    ff::ffi::av_free(cp.extradata as *mut _);
                }
                cp.extradata = ff::ffi::av_mallocz(hv.len() + ff::ffi::AV_INPUT_BUFFER_PADDING_SIZE as usize) as *mut u8;
                std::ptr::copy_nonoverlapping(hv.as_ptr(), cp.extradata, hv.len());
                cp.extradata_size = hv.len() as i32;
            }
        }
        // 最初の入力の音声・字幕はそのまま（データ・添付のストリームは MKV・MP4 が受け付けないことがあるので写さない）
        map = vec![None; rd.ictxs[0].nb_streams() as usize];
        for st in rd.ictxs[0].streams() {
            if !matches!(st.parameters().medium(), ff::media::Type::Audio | ff::media::Type::Subtitle) {
                continue;
            }
            let mut os = o.add_stream(ff::encoder::find(ff::codec::Id::None))?;
            os.set_parameters(st.parameters());
            unsafe {
                (*(*os.as_mut_ptr()).codecpar).codec_tag = 0;
            }
            os.set_time_base(st.time_base());
            os.set_metadata(st.metadata().to_owned());
            map[st.index()] = Some(os.index());
        }
        o.write_header()?;
        out_tb = o.streams().map(|s| s.time_base()).collect();
        octx = Some(o);
    }
    let other_tbs: Vec<ff::Rational> = rd.ictxs[0].streams().map(|s| s.time_base()).collect();
    let mut done = 0.0;
    loop {
        let mut have = 0;
        for i in 0..n {
            if rd.fill(i)? {
                have += 1;
            }
        }
        if have < n {
            if have > 0 {
                report.warnings.push(tr!("タイルのフレームの数が違います。短いものに合わせました").into());
            }
            break;
        }
        let pkts: Vec<ff::Packet> = (0..n).map(|i| rd.queues[i].pop_front().unwrap()).collect();
        // 時刻のないパケット（Annex B の生の HEVC）は、時刻を作れないので MKV・MP4 には書けない
        if octx.is_some() && pkts[0].pts().is_none() && pkts[0].dts().is_none() {
            return Err(err(tr!("タイルの映像に時刻がありません (生の HEVC)。出力を .hevc にするか、タイルを MKV に入れてからつないでください")));
        }
        // 時刻がそろっているか（時刻のない Annex B は比べない）
        if let Some(t0) = pkts[0].pts() {
            let s0 = t0 as f64 * f64::from(tbs[0]);
            for (i, p) in pkts.iter().enumerate().skip(1) {
                if let Some(t) = p.pts() {
                    if (t as f64 * f64::from(tbs[i]) - s0).abs() > 0.001 {
                        return Err(err(tf!("タイル {i} の時刻 ({:.3} 秒) が最初のタイル ({s0:.3} 秒) とそろっていません", t as f64 * f64::from(tbs[i]))));
                    }
                }
            }
        }
        let owned: Vec<Vec<Vec<u8>>> = pkts.iter().enumerate().map(|(i, p)| nals_of(i, p.data().unwrap_or(&[]))).collect::<Result<_>>()?;
        let aus: Vec<Vec<&[u8]>> = owned.iter().map(|v| v.iter().map(|x| x.as_slice()).collect()).collect();
        let nals = m.merge_au(&aus)?;
        if let Some(w) = raw_out.as_mut() {
            for nal in &nals {
                std::io::Write::write_all(w, &[0, 0, 0, 1])?;
                std::io::Write::write_all(w, nal)?;
            }
        }
        if let Some(o) = octx.as_mut() {
            while let Some(mut p) = rd.others.pop_front() {
                let si = p.stream();
                if let Some(oi) = map.get(si).copied().flatten() {
                    p.rescale_ts(other_tbs[si], out_tb[oi]);
                    p.set_stream(oi);
                    p.set_position(-1);
                    p.write_interleaved(o)?;
                }
            }
            let mut b = Vec::with_capacity(nals.iter().map(|x| x.len() + 4).sum());
            for nal in &nals {
                b.extend_from_slice(&(nal.len() as u32).to_be_bytes());
                b.extend_from_slice(nal);
            }
            let src = &pkts[0];
            let mut p = ff::Packet::copy(&b);
            p.set_pts(src.pts());
            p.set_dts(src.dts());
            p.set_duration(src.duration());
            p.set_flags(src.flags());
            p.rescale_ts(in_tb, out_tb[0]);
            p.set_stream(0);
            p.write_interleaved(o)?;
        }
        report.frames += 1;
        // B フレームで時刻が前後するので、進んだときだけ知らせる
        if let Some(t) = pkts[0].pts() {
            let p = if duration > 0.0 { (t as f64 * f64::from(in_tb) / duration).clamp(0.0, 1.0) } else { 0.0 };
            if p > done {
                done = p;
                progress(p);
            }
        }
    }
    if let Some(mut o) = octx {
        // 残りの音声など
        loop {
            match rd.others.pop_front() {
                Some(mut p) => {
                    let si = p.stream();
                    if let Some(oi) = map.get(si).copied().flatten() {
                        p.rescale_ts(other_tbs[si], out_tb[oi]);
                        p.set_stream(oi);
                        p.set_position(-1);
                        p.write_interleaved(&mut o)?;
                    }
                }
                None => {
                    if rd.eof[0] {
                        break;
                    }
                    let mut p = ff::Packet::empty();
                    match p.read(&mut rd.ictxs[0]) {
                        Ok(()) => {
                            if map.get(p.stream()).copied().flatten().is_some() {
                                rd.others.push_back(p);
                            }
                        }
                        Err(ff::Error::Eof) => rd.eof[0] = true,
                        Err(e) => return Err(e.into()),
                    }
                }
            }
        }
        o.write_trailer()?;
    }
    if let Some(mut w) = raw_out {
        std::io::Write::flush(&mut w)?;
    }
    progress(1.0);
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 復号の順の時刻: B フレームの並べ替えの分だけ遅れて、順が戻らない
    #[test]
    fn dts_never_goes_back() {
        let mut d = Dts { delay: 2, seen: Vec::new() };
        let got: Vec<_> = [0, 133, 67, 33, 100, 267, 200, 167, 233].into_iter().map(|p| d.next(Some(p))).collect();
        assert_eq!(got, [None, None, Some(0), Some(33), Some(67), Some(100), Some(133), Some(167), Some(200)]);
    }

    #[test]
    fn bits_roundtrip() {
        let mut w = BitWriter::default();
        for v in [0u32, 1, 2, 3, 7, 8, 255, 65535, 1 << 20] {
            w.ue(v);
        }
        w.u(5, 3);
        w.trailing();
        let mut r = BitReader::new(&w.d);
        for v in [0u32, 1, 2, 3, 7, 8, 255, 65535, 1 << 20] {
            assert_eq!(r.ue().unwrap(), v);
        }
        assert_eq!(r.u(3).unwrap(), 5);
        let raw = [0u8, 0, 0, 0, 0, 1, 0, 0, 2, 5, 0, 0];
        let e = escape(&raw);
        assert_eq!(e, [0, 0, 3, 0, 0, 3, 0, 1, 0, 0, 3, 2, 5, 0, 0]);
        assert_eq!(unescape(&e), raw);
    }

    #[test]
    fn escaped_offsets() {
        let nal = [9u8, 0, 0, 3, 1, 7];
        assert_eq!(escaped_offset(&nal, 3), 4);
        assert_eq!(escaped_offset(&nal, 4), 5);
    }
}
