//! グレードのプログラム: クリップの色補正（全ノード・色の管理・粒子）を 1 本の f32 の並びにしたもの（docs/COLOR_GRADING.md）。
//!
//! CPU（`Program::apply_at`）と GPU（`gpu.wgsl` の `fs_grade`）は、この並びを同じ順・同じ式で読む。並びは
//! 頭（`H_*`）→ ノードの区画（1 つ `NODE` 個。中の場所は `N_*`）→ 表（トーンカーブ・色相のカーブ・LUT・入力の変換・多角形の点）。
//! 補正を足すときは、`compile` と `apply_node`、`gpu.wgsl` の同じ名前の所、テスト（render の `matches_cpu_grade_*`）を足す。
//!
//! 整数（数・表の場所・印）も f32 で持つ（2^24 までは正確。表の場所は 16 の倍数にそろえるので 2^28 まで正確 = `tab_at`）。

use crate::color::{self, InputSpace, OutputTransform, QualifierKind, WindowShape, WorkingSpace};
use crate::{ColorCorrection, ColorSpace};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

// ---- 頭 ----
/// ノードの数
pub const H_NODES: usize = 0;
/// 色の管理（入力・出力の変換）をするか（0 / 1）
pub const H_CM: usize = 1;
/// キーを表示するノード（-1 = しない）
pub const H_SHOWKEY: usize = 2;
/// 分割表示の境（画面の横の割合。これより左は補正しない。-1 = しない）
pub const H_SPLIT: usize = 3;
/// 入力の変換の表の場所・段数・範囲（信号の値 → 直線）
pub const H_IN_TAB: usize = 4;
pub const H_IN_N: usize = 5;
pub const H_IN_LO: usize = 6;
pub const H_IN_HI: usize = 7;
/// 出力の曲線（1 = ガンマ 2.4、2 = PQ、3 = HLG）
pub const H_OUT_ENC: usize = 8;
/// トーンマップ（0 = なし（白で切る）、1 = フィルム調、2 = HDR）
pub const H_TONEMAP: usize = 9;
/// HDR のピーク（nits）
pub const H_PEAK: usize = 10;
/// 作業の色空間の直線への戻し方（0 = 2.2 乗（タイムラインのまま）、1 = ACEScct）
pub const H_WORK: usize = 11;
/// 粒子: 強さ・大きさ（画素）・色の割合・フレームの番号
pub const H_GRAIN: usize = 12;
/// 入力の行列（素材の原色 → AP1。9 個）
pub const H_IN_M: usize = 16;
/// 出力の行列（AP1 → タイムラインの原色。9 個）
pub const H_OUT_M: usize = 25;
/// 頭の大きさ
pub const HEADER: usize = 48;

// ---- ノードの区画 ----
pub const NODE: usize = 192;
pub const N_MODE: usize = 0;
pub const N_MIX: usize = 1;
pub const N_FLAGS: usize = 2;
pub const N_CURVE: usize = 3;
pub const N_HUE: usize = 4;
pub const N_LUT: usize = 5;
pub const N_LUTN: usize = 6;
pub const N_LUTS: usize = 7;
/// 光の量の倍率 R・G・B
pub const N_GAIN: usize = 8;
pub const N_CONTRAST: usize = 11;
pub const N_SAT: usize = 12;
pub const N_PIVOT: usize = 13;
/// 白の補正の行列（直線。9 個）
pub const N_WB: usize = 16;
pub const N_OFFSET: usize = 25;
pub const N_LIFT: usize = 28;
pub const N_SLOPE: usize = 31;
pub const N_EXP: usize = 34;
pub const N_LOGS: usize = 37;
pub const N_LOGM: usize = 40;
pub const N_LOGH: usize = 43;
pub const N_LOW: usize = 46;
pub const N_HIGH: usize = 47;
pub const N_LUTMIN: usize = 48;
pub const N_LUTMAX: usize = 51;
/// クオリファイア: 種類（1 = HSL、2 = RGB、3 = 明るさ）、使う軸 ×3、範囲 (a, b, soft) ×3、黒、白、反転
pub const N_Q: usize = 56;
/// ウィンドウの数
pub const N_WINS: usize = 72;
/// ウィンドウ（1 つ `WIN` 個）: 形（1 = 楕円、2 = 四角、3 = 多角形）、中心 x・y、半分の幅・高さ（画面の割合）、cos・sin、やわらかさ、反転、丸み、点の場所、点の数
pub const N_WIN: usize = 80;
pub const WIN: usize = 24;

pub const F_LIN: u32 = 1;
pub const F_WB: u32 = 2;
pub const F_WHEELS: u32 = 4;
pub const F_CURVES: u32 = 8;
pub const F_HUE: u32 = 16;
pub const F_LUT: u32 = 32;
pub const F_QUAL: u32 = 64;
pub const F_CLUMA: u32 = 128;
pub const F_LOG: u32 = 256;
pub const F_WIN: u32 = 512;

/// 入力の変換の表の段数
pub const IN_N: usize = 4096;
const IN_LO: f64 = -0.25;
const IN_HI: f64 = 1.25;

/// ACEScct の 18% の灰色
pub const CCT_GREY: f64 = 0.413_588_402_492_442_1;
/// HDR の出力: 18% の灰色の明るさ（nits。BT.2408 の HDR の灰色）。シーンの素材（対数・直線）の 0.18 をこの明るさにする
pub const HDR_GREY_NITS: f64 = 26.0;

/// SDR の白の基準（nits。ITU-R BT.2408）。表示の素材（SDR の動画・静止画・文字）を HDR に載せるときは白 1.0 をこの明るさに、
/// HDR の表示の素材（PQ / HLG）を SDR に載せるときはこの明るさを白 1.0 にする（静止画・文字の変換 render の `hdr` と同じ決まり。A84）
pub const SDR_WHITE_NITS: f64 = 203.0;

/// 表示の素材の白 1.0 を、シーンの直線（0.18 = `HDR_GREY_NITS`）で何倍にすると `SDR_WHITE_NITS` になるか（約 1.41）
pub const SDR_WHITE_SCENE: f64 = SDR_WHITE_NITS * 0.18 / HDR_GREY_NITS;

/// HLG の基準のディスプレイの明るさ (nits)。HLG のタイムラインの出力はこの明るさで信号にする (render の `hdr::HLG_PEAK`・スコープと同じ)
pub const HLG_PEAK_NITS: f64 = 1000.0;

/// 表示だけの設定（プレビューの合成に渡す。書き出しには渡さない）
#[derive(Clone, Debug, PartialEq, Default)]
pub struct GradeView {
    /// すべてのクリップの補正を止める（比べる）
    pub bypass: bool,
    /// キーを表示する（クリップの id、ノードの番号）
    pub show_key: Option<(String, usize)>,
    /// 分割表示（画面の横の割合。これより左は補正しない）
    pub split: Option<f32>,
}

/// プログラムを作るときの決まり（タイムラインの設定と、表示だけの設定）
#[derive(Clone, Debug, PartialEq)]
pub struct GradeContext {
    pub timeline: ColorSpace,
    pub working: WorkingSpace,
    pub output: OutputTransform,
    pub hdr_peak: f64,
    /// キーを表示するノード（このクリップの）
    pub show_key: Option<usize>,
    pub split: Option<f32>,
    /// フレームの番号（粒子の模様を変える）
    pub frame: u64,
}

impl Default for GradeContext {
    fn default() -> Self {
        GradeContext { timeline: ColorSpace::Bt709, working: WorkingSpace::Timeline, output: OutputTransform::Filmic, hdr_peak: 1000.0, show_key: None, split: None, frame: 0 }
    }
}

impl GradeContext {
    pub fn of(s: &crate::SequenceSettings) -> Self {
        // HLG の出力は基準のディスプレイ (1000 nits) で信号にする (`hlg_oetf((v / 1000)^(1/1.2))`) ので、ピークはそれより上にしない。
        // 上にすると、なめらかに収める所より前で 1000 nits を超えた分が切れる (A86)
        let peak = s.color_hdr_peak.clamp(400.0, 10000.0);
        let hdr_peak = if s.color_space == ColorSpace::Bt2020Hlg { peak.min(HLG_PEAK_NITS) } else { peak };
        GradeContext { timeline: s.color_space, working: s.color_working, output: s.color_output, hdr_peak, ..Default::default() }
    }
}

/// グレードのプログラム
#[derive(Debug, PartialEq)]
pub struct Program {
    /// 同じプログラムかの見分け（作るごとに違う番号。GPU に送った並びの使い回しに使う）
    pub id: u64,
    pub data: Vec<f32>,
}

// ---------------------------------------------------------------------------------------------
// 作る

static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

type Cache = HashMap<String, (Vec<u64>, Arc<Program>)>;

/// 覚えておくプログラムの値の数の合計（f32。256 MB 分）の上限（LUT の表をそのまま持つので、数だけでは大きくなりすぎる）
const CACHE_VALUES: usize = 64 << 20;

/// 粒子のあるプログラムに、フレームの番号だけを入れ替えたもの（1 フレームの中で何度も使うので、直前のものを使い回す）
fn with_frame(p: Arc<Program>, frame: u64) -> Arc<Program> {
    static LAST: Mutex<Vec<(u64, u64, Arc<Program>)>> = Mutex::new(Vec::new());
    let f = (frame % 4096) as f32;
    if p.data[H_GRAIN] == 0.0 || p.data[H_GRAIN + 3] == f {
        return p;
    }
    let mut last = LAST.lock().unwrap();
    if let Some((_, _, q)) = last.iter().find(|(id, n, _)| (*id, *n) == (p.id, frame % 4096)) {
        return q.clone();
    }
    let mut data = p.data.clone();
    data[H_GRAIN + 3] = f;
    let q = Arc::new(Program { id: NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed), data });
    if last.len() >= 4 {
        last.remove(0);
    }
    last.push((p.id, frame % 4096, q.clone()));
    q
}

/// プログラムを作る（同じ補正・同じ決まりなら前に作ったものを返す。LUT を読み直したら作り直す）
pub fn program(cc: &ColorCorrection, ctx: &GradeContext) -> Arc<Program> {
    static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();
    let lut_ids: Vec<u64> = cc.all_nodes().filter(|n| !n.off && n.mix > 0.0).filter_map(|n| n.lut_plan()).map(|(l, _)| l.id).collect();
    // キーフレームの間の途中（`anim`）は保存の形に入らないので、鍵に足す
    let anim: Vec<_> = cc.all_nodes().map(|n| n.anim.as_deref()).collect();
    let key = format!("{}|{:?}|{:?}", serde_json::to_string(cc).unwrap_or_default(), anim, GradeContext { frame: 0, ..*ctx });
    let cache = CACHE.get_or_init(Default::default);
    let cache_guard = cache.lock().unwrap();
    if let Some((ids, p)) = cache_guard.get(&key) {
        if *ids == lut_ids {
            let p = p.clone();
            drop(cache_guard);
            return with_frame(p, ctx.frame as u64);
        }
    }
    drop(cache_guard);
    let p = Arc::new(compile(cc, &GradeContext { frame: 0, ..*ctx }));
    let mut c = cache.lock().unwrap();
    if c.len() >= 64 || c.values().map(|(_, p)| p.data.len()).sum::<usize>() + p.data.len() > CACHE_VALUES {
        c.clear();
    }
    c.insert(key, (lut_ids, p.clone()));
    drop(c);
    with_frame(p, ctx.frame as u64)
}

fn put(d: &mut [f32], at: usize, v: &[f32]) {
    d[at..at + v.len()].copy_from_slice(v);
}

fn m9(m: &M3) -> [f32; 9] {
    let mut o = [0f32; 9];
    for r in 0..3 {
        for c in 0..3 {
            o[r * 3 + c] = m[r][c] as f32;
        }
    }
    o
}

/// 絵を変えないノードか（止めた・混ぜる 0・何もしない値）
fn does_nothing(n: &ColorCorrection) -> bool {
    n.off || n.mix <= 0.0 || n.node_is_identity()
}

/// 掛けるときに残すノードの番号。何もしないノードは外すが、あとに並列・レイヤーのノードが続く何もしない直列のノードは残す:
/// 並列・レイヤーは「前の直列のノードの入力」から始まるので、外すと 1 つ前の直列のノードと並列になり、絵が変わる。
/// 先頭のノードはいつも直列。`show` はキーを表示するノード（何もしなくても残す）
fn kept_nodes(nodes: &[&ColorCorrection], show: Option<usize>) -> Vec<usize> {
    let mut out = Vec::new();
    let mut divider = None;
    for (i, n) in nodes.iter().enumerate() {
        let serial = i == 0 || n.mode == color::NodeMode::Serial;
        if does_nothing(n) && show != Some(i) {
            if serial {
                divider = Some(i);
            }
            continue;
        }
        if let (false, Some(d)) = (serial, divider) {
            out.push(d);
        }
        divider = None;
        out.push(i);
    }
    out
}

/// プログラムにする（キャッシュなし）
pub fn compile(cc: &ColorCorrection, ctx: &GradeContext) -> Program {
    // 掛けるノード（止めた・何もしないノードは入れない。キーを表示するノードは何もしなくても入れる）
    // 何もしない直列のノードも、あとに並列・レイヤーのノードが続くなら区切りとして残す（`kept_nodes`。先頭ならなくても同じ）
    let all: Vec<&ColorCorrection> = cc.all_nodes().collect();
    let divider = ColorCorrection { mix: 0.0, ..Default::default() };
    let mut picked: Vec<(usize, &ColorCorrection)> = Vec::new();
    for i in kept_nodes(&all, ctx.show_key) {
        if !does_nothing(all[i]) || ctx.show_key == Some(i) {
            picked.push((i, all[i]));
        } else if !picked.is_empty() {
            picked.push((i, &divider));
        }
    }
    let nodes: Vec<&ColorCorrection> = picked.iter().map(|(_, n)| *n).collect();
    let mut d = vec![0f32; HEADER + NODE * nodes.len()];
    let mut tabs: Vec<f32> = Vec::new();
    // 次の表の場所。場所は f32 で持つので、大きな LUT の後ろ（2^24 より先）でも正確に書けるように 16 の倍数にそろえる
    let tab_at = |tabs: &mut Vec<f32>, n: usize| {
        let base = HEADER + NODE * n;
        tabs.resize((base + tabs.len()).next_multiple_of(16) - base, 0.0);
        base + tabs.len()
    };
    let nn = nodes.len();
    d[H_NODES] = nn as f32;
    d[H_SHOWKEY] = -1.0;
    d[H_SPLIT] = ctx.split.map_or(-1.0, |s| s);
    // 色の管理: 作業の色空間が ACEScct か、素材が撮影時の対数・直線のとき
    let cm = ctx.working == WorkingSpace::AcesCct || cc.input.is_scene();
    d[H_WORK] = if cm { 1.0 } else { 0.0 };
    let hdr = matches!(ctx.timeline, ColorSpace::Bt2020Pq | ColorSpace::Bt2020Hlg);
    if cm {
        d[H_CM] = 1.0;
        let input = if cc.input == InputSpace::Timeline { timeline_input(ctx.timeline) } else { cc.input };
        let tonemap = if hdr { 2.0 } else if ctx.output == OutputTransform::Filmic { 1.0 } else { 0.0 };
        d[H_TONEMAP] = tonemap;
        d[H_PEAK] = ctx.hdr_peak as f32;
        d[H_OUT_ENC] = match ctx.timeline {
            ColorSpace::Bt2020Pq => 2.0,
            ColorSpace::Bt2020Hlg => 3.0,
            _ => 1.0,
        };
        let out_prim = if ctx.timeline.is_bt2020() { Prim::Rec2020 } else { Prim::Rec709 };
        put(&mut d, H_IN_M, &m9(&rgb_to_rgb(input_prim(input), Prim::Ap1)));
        put(&mut d, H_OUT_M, &m9(&rgb_to_rgb(Prim::Ap1, out_prim)));
        // 入力の表: 信号の値 → 直線（表示の素材は出力のトーンマップの逆も掛けて、出力で元に戻るように）
        let hdr_in = matches!(input, InputSpace::Rec2100Pq | InputSpace::Rec2100Hlg);
        let inv = |l: f64| -> f64 {
            if input.is_scene() {
                return l;
            }
            // SDR と HDR の間は白を 203 nits にそろえる（BT.2408。静止画・文字の変換と同じ。A84）: SDR の表示の素材を HDR に載せるときは
            // 白 1.0 を 203 nits に、HDR の表示の素材を SDR に載せるときは 203 nits を白 1.0 に
            let l = if hdr && !hdr_in {
                l * SDR_WHITE_SCENE
            } else if !hdr && hdr_in {
                l / SDR_WHITE_SCENE
            } else {
                l
            };
            match tonemap as u32 {
                1 => filmic_inv(l),
                2 => hdr_inv(l, ctx.hdr_peak),
                _ => l,
            }
        };
        let at = tab_at(&mut tabs, nn);
        for i in 0..IN_N {
            let x = IN_LO + (IN_HI - IN_LO) * i as f64 / (IN_N - 1) as f64;
            tabs.push(inv(decode_input(input, x, ctx.hdr_peak)) as f32);
        }
        d[H_IN_TAB] = at as f32;
        d[H_IN_N] = IN_N as f32;
        d[H_IN_LO] = IN_LO as f32;
        d[H_IN_HI] = IN_HI as f32;
    }
    if let Some(g) = cc.grain.filter(|g| g.amount > 0.0) {
        put(&mut d, H_GRAIN, &[(g.amount / 100.0 * 0.12) as f32, g.size as f32, (g.color / 100.0) as f32, (ctx.frame % 4096) as f32]);
    }
    let work_prim = if cm { Prim::Ap1 } else if ctx.timeline.is_bt2020() { Prim::Rec2020 } else { Prim::Rec709 };
    for (i, n) in nodes.iter().enumerate() {
        if ctx.show_key == Some(picked[i].0) {
            d[H_SHOWKEY] = i as f32;
        }
        let b = HEADER + NODE * i;
        let mut flags = 0u32;
        d[b + N_MODE] = if i == 0 { 0.0 } else { n.mode as u32 as f32 };
        d[b + N_MIX] = (n.mix.clamp(0.0, 100.0) / 100.0) as f32;
        // 光の量: 露出・色温度・色かぶり（今までの式）・プリンターライト
        let ev = 2f64.powf(n.exposure);
        let t = n.temperature / 100.0;
        let g = n.tint / 100.0;
        let mut gain = [ev * (1.0 + 0.2 * t) * (1.0 + 0.05 * g), ev * (1.0 - 0.2 * g), ev * (1.0 - 0.2 * t) * (1.0 + 0.05 * g)];
        for (k, p) in n.printer.iter().enumerate() {
            gain[k] *= 2f64.powf(p / 12.0);
        }
        if gain != [1.0; 3] {
            flags |= F_LIN;
        }
        put(&mut d, b + N_GAIN, &gain.map(|v| v as f32));
        let wb = if n.kelvin > 0.0 { white_balance(n.kelvin, n.kelvin_tint, work_prim) } else { IDENTITY };
        if n.kelvin > 0.0 {
            flags |= F_LIN | F_WB;
        }
        put(&mut d, b + N_WB, &m9(&wb));
        put(&mut d, b + N_OFFSET, &n.offset.rgb().map(|v| (v * 0.25) as f32));
        d[b + N_CONTRAST] = (1.0 + n.contrast / 100.0) as f32;
        d[b + N_SAT] = (1.0 + n.saturation / 100.0) as f32;
        d[b + N_PIVOT] = ((if cm { CCT_GREY } else { 0.5 }) + n.pivot) as f32;
        if n.contrast_luma {
            flags |= F_CLUMA;
        }
        if !n.wheels.is_identity() {
            flags |= F_WHEELS;
        }
        let w = n.wheels.params();
        put(&mut d, b + N_LIFT, &w.lift);
        put(&mut d, b + N_SLOPE, &w.slope);
        put(&mut d, b + N_EXP, &w.exp);
        if !n.log.is_identity() {
            flags |= F_LOG;
        }
        put(&mut d, b + N_LOGS, &n.log.shadow.rgb().map(|v| (v * 0.25) as f32));
        put(&mut d, b + N_LOGM, &n.log.midtone.rgb().map(|v| (v * 0.25) as f32));
        put(&mut d, b + N_LOGH, &n.log.highlight.rgb().map(|v| (v * 0.25) as f32));
        d[b + N_LOW] = n.log.low as f32;
        d[b + N_HIGH] = n.log.high as f32;
        // キーフレームの間は、前後の形の表を混ぜる
        let curve_table = match n.anim.as_ref().and_then(|a| a.curves.as_ref()) {
            Some((next, s)) => n.curves.table_mixed(next, *s),
            None => n.curves.table(),
        };
        if let Some(t) = curve_table {
            flags |= F_CURVES;
            d[b + N_CURVE] = tab_at(&mut tabs, nn) as f32;
            tabs.extend_from_slice(&t.data);
        }
        if !n.hue_curves.is_identity() {
            flags |= F_HUE;
            d[b + N_HUE] = tab_at(&mut tabs, nn) as f32;
            tabs.extend(n.hue_curves.table());
        }
        // LUT（キーフレームの間は 2 つのファイルを混ぜた LUT。`ColorCorrection::lut_plan`）
        if let Some((t, strength)) = n.lut_plan() {
            flags |= F_LUT;
            d[b + N_LUT] = tab_at(&mut tabs, nn) as f32;
            d[b + N_LUTN] = t.size as f32;
            d[b + N_LUTS] = (strength.clamp(0.0, 100.0) / 100.0) as f32;
            put(&mut d, b + N_LUTMIN, &t.domain_min);
            put(&mut d, b + N_LUTMAX, &t.domain_max);
            tabs.extend_from_slice(&t.data);
        }
        if let Some(q) = &n.qualifier {
            flags |= F_QUAL;
            let q0 = b + N_Q;
            d[q0] = match q.kind {
                QualifierKind::Hsl => 1.0,
                QualifierKind::Rgb => 2.0,
                QualifierKind::Luma => 3.0,
            };
            for (k, r) in q.ranges.iter().enumerate() {
                let on = r.on && !(q.kind == QualifierKind::Luma && k < 2);
                d[q0 + 1 + k] = if on { 1.0 } else { 0.0 };
                let (a, bb) = if q.kind == QualifierKind::Hsl && k == 0 {
                    // 色相: 中心と半分の幅（0 をまたぐ範囲も）
                    let w = (r.hi - r.lo).rem_euclid(1.0);
                    let w = if w == 0.0 && r.hi != r.lo { 1.0 } else { w };
                    ((r.lo + w / 2.0).rem_euclid(1.0), w / 2.0)
                } else {
                    (r.lo, r.hi)
                };
                put(&mut d, q0 + 4 + k * 3, &[a as f32, bb as f32, r.soft as f32]);
            }
            d[q0 + 13] = q.black as f32;
            d[q0 + 14] = q.white as f32;
            d[q0 + 15] = if q.invert { 1.0 } else { 0.0 };
        }
        if !n.windows.is_empty() {
            flags |= F_WIN;
            d[b + N_WINS] = n.windows.len().min(color::WINDOW_MAX) as f32;
            for (k, w) in n.windows.iter().take(color::WINDOW_MAX).enumerate() {
                let o = b + N_WIN + k * WIN;
                let (s, c) = w.rotation.to_radians().sin_cos();
                let shape = match w.shape {
                    WindowShape::Ellipse => 1.0,
                    WindowShape::Rect => 2.0,
                    WindowShape::Polygon => 3.0,
                };
                put(&mut d, o, &[shape, w.x as f32, w.y as f32, (w.w / 2.0) as f32, (w.h / 2.0) as f32, c as f32, s as f32, w.softness as f32, if w.invert { 1.0 } else { 0.0 }, w.roundness as f32]);
                if w.shape == WindowShape::Polygon {
                    d[o + 10] = tab_at(&mut tabs, nn) as f32;
                    d[o + 11] = w.points.len() as f32;
                    for p in &w.points {
                        tabs.push(p[0] as f32);
                        tabs.push(p[1] as f32);
                    }
                }
            }
        }
        d[b + N_FLAGS] = flags as f32;
    }
    d.extend(tabs);
    Program { id: NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed), data: d }
}

// ---------------------------------------------------------------------------------------------
// 色の管理（compile で使う。f64）

type M3 = [[f64; 3]; 3];
const IDENTITY: M3 = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

#[derive(Clone, Copy, Debug, PartialEq)]
enum Prim {
    Rec709,
    Rec2020,
    P3D65,
    SGamut3Cine,
    SGamut3,
    Awg3,
    Awg4,
    VGamut,
    Ap1,
}

const D65: [f64; 2] = [0.3127, 0.3290];
const ACES_W: [f64; 2] = [0.32168, 0.33767];

fn prim_xy(p: Prim) -> ([[f64; 2]; 3], [f64; 2]) {
    match p {
        Prim::Rec709 => ([[0.64, 0.33], [0.30, 0.60], [0.15, 0.06]], D65),
        Prim::Rec2020 => ([[0.708, 0.292], [0.170, 0.797], [0.131, 0.046]], D65),
        Prim::P3D65 => ([[0.680, 0.320], [0.265, 0.690], [0.150, 0.060]], D65),
        Prim::SGamut3Cine => ([[0.766, 0.275], [0.225, 0.800], [0.089, -0.087]], D65),
        Prim::SGamut3 => ([[0.730, 0.280], [0.140, 0.855], [0.100, -0.050]], D65),
        Prim::Awg3 => ([[0.6840, 0.3130], [0.2210, 0.8480], [0.0861, -0.1020]], D65),
        Prim::Awg4 => ([[0.7347, 0.2653], [0.1424, 0.8576], [0.0991, -0.0308]], D65),
        Prim::VGamut => ([[0.730, 0.280], [0.165, 0.840], [0.100, -0.030]], D65),
        Prim::Ap1 => ([[0.713, 0.293], [0.165, 0.830], [0.128, 0.044]], ACES_W),
    }
}

fn mul(a: &M3, b: &M3) -> M3 {
    let mut o = [[0.0; 3]; 3];
    for r in 0..3 {
        for c in 0..3 {
            o[r][c] = (0..3).map(|k| a[r][k] * b[k][c]).sum();
        }
    }
    o
}

fn inv(m: &M3) -> M3 {
    let [[a, b, c], [d, e, f], [g, h, i]] = *m;
    let det = a * (e * i - f * h) - b * (d * i - f * g) + c * (d * h - e * g);
    [[(e * i - f * h) / det, (c * h - b * i) / det, (b * f - c * e) / det], [(f * g - d * i) / det, (a * i - c * g) / det, (c * d - a * f) / det], [(d * h - e * g) / det, (b * g - a * h) / det, (a * e - b * d) / det]]
}

fn xyz_of(xy: [f64; 2]) -> [f64; 3] {
    [xy[0] / xy[1], 1.0, (1.0 - xy[0] - xy[1]) / xy[1]]
}

fn app(m: &M3, v: [f64; 3]) -> [f64; 3] {
    [0, 1, 2].map(|r| m[r][0] * v[0] + m[r][1] * v[1] + m[r][2] * v[2])
}

/// RGB → XYZ
fn to_xyz(p: Prim) -> M3 {
    let (rgb, w) = prim_xy(p);
    let cols = rgb.map(xyz_of);
    let m = [[cols[0][0], cols[1][0], cols[2][0]], [cols[0][1], cols[1][1], cols[2][1]], [cols[0][2], cols[1][2], cols[2][2]]];
    let s = app(&inv(&m), xyz_of(w));
    [[m[0][0] * s[0], m[0][1] * s[1], m[0][2] * s[2]], [m[1][0] * s[0], m[1][1] * s[1], m[1][2] * s[2]], [m[2][0] * s[0], m[2][1] * s[1], m[2][2] * s[2]]]
}

const BRADFORD: M3 = [[0.8951, 0.2664, -0.1614], [-0.7502, 1.7135, 0.0367], [0.0389, -0.0685, 1.0296]];

/// 白 `from` → `to` の色順応（Bradford。XYZ）
fn adapt(from: [f64; 2], to: [f64; 2]) -> M3 {
    let s = app(&BRADFORD, xyz_of(from));
    let d = app(&BRADFORD, xyz_of(to));
    let k = [[d[0] / s[0], 0.0, 0.0], [0.0, d[1] / s[1], 0.0], [0.0, 0.0, d[2] / s[2]]];
    mul(&inv(&BRADFORD), &mul(&k, &BRADFORD))
}

/// 原色 `a` の直線の RGB → 原色 `b`（白が違えば Bradford で順応）
fn rgb_to_rgb(a: Prim, b: Prim) -> M3 {
    if a == b {
        return IDENTITY;
    }
    let (wa, wb) = (prim_xy(a).1, prim_xy(b).1);
    let cat = if wa == wb { IDENTITY } else { adapt(wa, wb) };
    mul(&inv(&to_xyz(b)), &mul(&cat, &to_xyz(a)))
}

/// 色温度（ケルビン）の白の xy。4000K 以上は CIE の昼光、それより下は黒体（Kim らの近似）。
/// `tint` は緑（+）⇔ マゼンタ（-）へのずれ（-100〜100 で Duv ±0.02。CIE 1960 の uv で軌跡に直角）
pub fn kelvin_xy(k: f64, tint: f64) -> [f64; 2] {
    let at = |t: f64| -> [f64; 2] {
        if t >= 4000.0 {
            let x = if t <= 7000.0 { -4.6070e9 / t.powi(3) + 2.9678e6 / t.powi(2) + 0.09911e3 / t + 0.244063 } else { -2.0064e9 / t.powi(3) + 1.9018e6 / t.powi(2) + 0.24748e3 / t + 0.237040 };
            [x, -3.0 * x * x + 2.870 * x - 0.275]
        } else {
            let x = -0.2661239e9 / t.powi(3) - 0.2343589e6 / t.powi(2) + 0.8776956e3 / t + 0.179910;
            let y = if t <= 2222.0 { -1.1063814 * x.powi(3) - 1.34811020 * x * x + 2.18555832 * x - 0.20219683 } else { -0.9549476 * x.powi(3) - 1.37418593 * x * x + 2.09137015 * x - 0.16748867 };
            [x, y]
        }
    };
    let k = k.clamp(1700.0, 25000.0);
    let p = at(k);
    if tint == 0.0 {
        return p;
    }
    let uv = |xy: [f64; 2]| {
        let d = -2.0 * xy[0] + 12.0 * xy[1] + 3.0;
        [4.0 * xy[0] / d, 6.0 * xy[1] / d]
    };
    let (a, b) = (uv(at(k * 0.99)), uv(at(k * 1.01)));
    let (tx, ty) = (b[0] - a[0], b[1] - a[1]);
    let l = (tx * tx + ty * ty).sqrt();
    // 軌跡に直角で、緑（v が大きい）の向き
    let (mut nx, mut ny) = (-ty / l, tx / l);
    if ny < 0.0 {
        nx = -nx;
        ny = -ny;
    }
    let duv = tint / 100.0 * 0.02;
    let u0 = uv(p);
    let (u, v) = (u0[0] + nx * duv, u0[1] + ny * duv);
    let d = 2.0 * u - 8.0 * v + 4.0;
    [3.0 * u / d, 2.0 * v / d]
}

/// 照明 `k`（ケルビン）・`tint` の白を D65 にする、原色 `p` の直線の RGB の行列
fn white_balance(k: f64, tint: f64, p: Prim) -> M3 {
    let x = to_xyz(p);
    mul(&inv(&x), &mul(&adapt(kelvin_xy(k, tint), D65), &x))
}

fn timeline_input(cs: ColorSpace) -> InputSpace {
    match cs {
        ColorSpace::Bt2020 => InputSpace::Rec2020,
        ColorSpace::Bt2020Pq => InputSpace::Rec2100Pq,
        ColorSpace::Bt2020Hlg => InputSpace::Rec2100Hlg,
        _ => InputSpace::Rec709,
    }
}

fn input_prim(i: InputSpace) -> Prim {
    match i {
        InputSpace::Timeline | InputSpace::Rec709 | InputSpace::Srgb | InputSpace::LinearRec709 => Prim::Rec709,
        InputSpace::Rec2020 | InputSpace::Rec2100Pq | InputSpace::Rec2100Hlg | InputSpace::Flog => Prim::Rec2020,
        InputSpace::P3D65 => Prim::P3D65,
        InputSpace::Slog3Sgamut3Cine => Prim::SGamut3Cine,
        InputSpace::Slog3Sgamut3 => Prim::SGamut3,
        InputSpace::LogC3 => Prim::Awg3,
        InputSpace::LogC4 => Prim::Awg4,
        InputSpace::Vlog => Prim::VGamut,
        InputSpace::AcesCct | InputSpace::AcesCg => Prim::Ap1,
    }
}

fn spow64(x: f64, p: f64) -> f64 {
    x.abs().powf(p).copysign(x)
}

/// PQ の信号 → nits
pub fn pq_to_nits(v: f64) -> f64 {
    let (m1, m2, c1, c2, c3) = (0.1593017578125, 78.84375, 0.8359375, 18.8515625, 18.6875);
    let p = v.clamp(0.0, 1.0).powf(1.0 / m2);
    10000.0 * ((p - c1).max(0.0) / (c2 - c3 * p)).powf(1.0 / m1)
}

/// HLG の信号 → シーンの光（0〜1）
fn hlg_inv_oetf(v: f64) -> f64 {
    let (a, b, c) = (0.17883277, 0.28466892, 0.55991073);
    let v = v.max(0.0);
    if v <= 0.5 { v * v / 3.0 } else { (((v - c) / a).exp() + b) / 12.0 }
}

/// 素材の信号の値 → 直線（素材の原色。シーンの光。表示の素材は表示の光（1.0 = 白）、PQ / HLG は 18% の灰色が 26 nits として 0.18 に合わせる）
pub fn decode_input(i: InputSpace, x: f64, _peak: f64) -> f64 {
    match i {
        InputSpace::Timeline | InputSpace::Rec709 | InputSpace::Rec2020 => spow64(x, 2.4),
        InputSpace::P3D65 => spow64(x, 2.6),
        InputSpace::Srgb => {
            let a = x.abs();
            (if a <= 0.04045 { a / 12.92 } else { ((a + 0.055) / 1.055).powf(2.4) }).copysign(x)
        }
        InputSpace::Rec2100Pq => pq_to_nits(x) * 0.18 / HDR_GREY_NITS,
        InputSpace::Rec2100Hlg => {
            // HLG はシーンの光 → 1000 nits の表示（システムガンマ 1.2。灰色の明るさで近似: 各色に同じ指数）
            let e = hlg_inv_oetf(x);
            1000.0 * e.powf(1.2) * 0.18 / HDR_GREY_NITS
        }
        InputSpace::Slog3Sgamut3Cine | InputSpace::Slog3Sgamut3 => {
            if x >= 171.2102946929 / 1023.0 {
                10f64.powf((x * 1023.0 - 420.0) / 261.5) * (0.18 + 0.01) - 0.01
            } else {
                (x * 1023.0 - 95.0) * 0.01125000 / (171.2102946929 - 95.0)
            }
        }
        InputSpace::LogC3 => {
            let (cut, a, b, c, d, e, f) = (0.010591, 5.555556, 0.052272, 0.247190, 0.385537, 5.367655, 0.092809);
            if x > e * cut + f { (10f64.powf((x - d) / c) - b) / a } else { (x - f) / e }
        }
        InputSpace::LogC4 => {
            let a = (2f64.powf(18.0) - 16.0) / 117.45;
            let b = (1023.0 - 95.0) / 1023.0;
            let c = 95.0 / 1023.0;
            let s = (7.0 * 2f64.ln() * 2f64.powf(7.0 - 14.0 * c / b)) / (a * b);
            let t = (2f64.powf(14.0 * (-c / b) + 6.0) - 64.0) / a;
            if x >= 0.0 { (2f64.powf(14.0 * (x - c) / b + 6.0) - 64.0) / a } else { x * s + t }
        }
        InputSpace::Vlog => {
            let (cut2, b, c, d) = (0.181, 0.00873, 0.241514, 0.598206);
            if x < cut2 { (x - 0.125) / 5.6 } else { 10f64.powf((x - d) / c) - b }
        }
        InputSpace::Flog => {
            let (a, b, c, d, e, f, cut2) = (0.555556, 0.009468, 0.344676, 0.790453, 8.735631, 0.092864, 0.100537775223865);
            if x >= cut2 { 10f64.powf((x - d) / c) / a - b / a } else { (x - f) / e }
        }
        InputSpace::AcesCct => cct_decode(x as f32) as f64,
        InputSpace::AcesCg | InputSpace::LinearRec709 => x,
    }
}

/// フィルム調のトーンマップ（ACES の出力変換の近似。シーンの直線 → 表示の直線 0〜1）
pub fn filmic(x: f32) -> f32 {
    // 大きすぎる値は 2 乗で溢れる（GPU では NaN になる）ので先に抑える（この先はほぼ 1）
    let x = (x * 0.6).clamp(0.0, 1.0e4);
    ((x * (2.51 * x + 0.03)) / (x * (2.43 * x + 0.59) + 0.14)).min(1.0)
}

/// `filmic` の逆（表示の直線 → シーンの直線）
fn filmic_inv(y: f64) -> f64 {
    let y = y.clamp(0.0, 0.999);
    let (a, b, c, d, e) = (2.51, 0.03, 2.43, 0.59, 0.14);
    let qa = a - c * y;
    let qb = b - d * y;
    let x = (-qb + (qb * qb + 4.0 * qa * e * y).sqrt()) / (2.0 * qa);
    x / 0.6
}

/// HDR の出力（シーンの直線 → nits）: 18% の灰色を 26 nits、ピークの半分から上はなめらかにピークへ
pub fn hdr_tone(x: f32, peak: f32) -> f32 {
    let n = x.max(0.0) * (HDR_GREY_NITS as f32 / 0.18);
    let knee = peak * 0.5;
    if n <= knee {
        n
    } else {
        knee + (peak - knee) * (1.0 - (-(n - knee) / (peak - knee)).exp())
    }
}

fn hdr_inv(l: f64, peak: f64) -> f64 {
    // l はシーンの直線として読んだ値（PQ / HLG の表示の光を 0.18 = 26 nits に合わせたもの）。nits に戻して hdr_tone の逆を掛ける
    let n = (l * HDR_GREY_NITS / 0.18).max(0.0);
    let knee = peak * 0.5;
    let x = if n <= knee {
        n
    } else {
        let r = ((n - knee) / (peak - knee)).min(0.999);
        knee - (peak - knee) * (1.0 - r).ln()
    };
    x * 0.18 / HDR_GREY_NITS
}

// ---------------------------------------------------------------------------------------------
// 計算（f32。gpu.wgsl と同じ式）

#[inline(always)]
fn spow(x: f32, p: f32) -> f32 {
    let a = x.abs();
    let v = if a > 0.0 { a.powf(p) } else { 0.0 };
    v.copysign(x)
}

/// ACEScct → 直線
#[inline(always)]
pub fn cct_decode(x: f32) -> f32 {
    if x <= 0.155_251_14 { (x - 0.072_905_53) / 10.540_237 } else { (x * 17.52 - 9.72).exp2() }
}

/// 直線 → ACEScct
#[inline(always)]
pub fn cct_encode(l: f32) -> f32 {
    if l <= 0.007_812_5 { 10.540_237 * l + 0.072_905_53 } else { (l.log2() + 9.72) / 17.52 }
}

#[inline(always)]
fn luma(c: [f32; 3]) -> f32 {
    0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]
}

/// なめらかな段（e1 <= e0 なら段差）
#[inline(always)]
fn ramp(e0: f32, e1: f32, x: f32) -> f32 {
    if e1 <= e0 {
        return if x >= e0 { 1.0 } else { 0.0 };
    }
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[inline(always)]
fn mat(d: &[f32], at: usize, c: [f32; 3]) -> [f32; 3] {
    [0, 1, 2].map(|r| d[at + r * 3] * c[0] + d[at + r * 3 + 1] * c[1] + d[at + r * 3 + 2] * c[2])
}

/// PQ の曲線（nits → 信号）
#[inline(always)]
pub fn pq_encode(n: f32) -> f32 {
    let y = (n / 10000.0).max(0.0);
    let p = y.powf(0.159_301_76);
    ((0.835_937_5 + 18.851_563 * p) / (1.0 + 18.6875 * p)).powf(78.84375)
}

/// HLG の曲線（シーンの光 0〜1 → 信号）
#[inline(always)]
fn hlg_oetf(e: f32) -> f32 {
    let e = e.max(0.0);
    if e <= 1.0 / 12.0 { (3.0 * e).sqrt() } else { 0.178_832_77 * (12.0 * e - 0.284_668_92).ln() + 0.559_910_7 }
}

/// 整数の混ぜ合わせ（PCG。GPU の `hash_u` と同じ）
#[inline(always)]
fn hash_u(x: u32) -> u32 {
    let v = x.wrapping_mul(747_796_405).wrapping_add(2_891_336_453);
    let w = ((v >> ((v >> 28) + 4)) ^ v).wrapping_mul(277_803_737);
    (w >> 22) ^ w
}

/// 雑音（位置の升目とフレームから。-0.5〜0.5。GPU の `noise` と同じ）
#[inline(always)]
fn noise(x: i32, y: i32, s: u32) -> f32 {
    let h = hash_u((x as u32) ^ hash_u((y as u32) ^ hash_u(s)));
    (h >> 8) as f32 / 16_777_216.0 - 0.5
}

impl Program {
    pub fn nodes(&self) -> usize {
        self.data[H_NODES] as usize
    }

    /// 何もしないか（ノード・色の管理・粒子・表示の設定がない）
    pub fn is_identity(&self) -> bool {
        let d = &self.data;
        d[H_NODES] == 0.0 && d[H_CM] == 0.0 && d[H_GRAIN] == 0.0
    }

    /// 基本の補正（露出・色温度・コントラスト・彩度・ホイール・ログホイール）だけか: カーブ・LUT・クオリファイア・ウィンドウ・色の管理・粒子・
    /// キーの表示がない（GPU では、その分だけの軽いシェーダーで掛ける）
    pub fn is_basic(&self) -> bool {
        let d = &self.data;
        let more = F_CURVES | F_HUE | F_LUT | F_QUAL | F_WIN;
        d[H_CM] == 0.0 && d[H_GRAIN] == 0.0 && d[H_SHOWKEY] < 0.0 && (0..d[H_NODES] as usize).all(|i| d[HEADER + NODE * i + N_FLAGS] as u32 & more == 0)
    }

    /// 画面の真ん中の 1 画素として掛ける（位置を使うウィンドウ・粒子のないとき用）
    pub fn apply(&self, c: [f32; 3]) -> [f32; 3] {
        self.apply_at(c, [0.5, 0.5], [1.0, 1.0])
    }

    /// ストレートの RGB に掛ける。`pos` は画素の中心の位置（画素）、`size` は画面の大きさ（画素）。GPU の `fs_grade` と同じ式
    pub fn apply_at(&self, c: [f32; 3], pos: [f32; 2], size: [f32; 2]) -> [f32; 3] {
        let d = &self.data[..];
        let split = d[H_SPLIT];
        if split >= 0.0 && pos[0] < split * size[0] {
            return c;
        }
        let cm = d[H_CM] != 0.0;
        let mut c = c;
        if cm {
            let t = d[H_IN_TAB] as usize;
            let (n, lo, hi) = (d[H_IN_N] as usize, d[H_IN_LO], d[H_IN_HI]);
            let lin = c.map(|v| {
                let f = ((v - lo) / (hi - lo)).clamp(0.0, 1.0) * (n - 1) as f32;
                let i = (f.floor() as usize).min(n - 2);
                let tt = f - i as f32;
                d[t + i] + (d[t + i + 1] - d[t + i]) * tt
            });
            c = mat(d, H_IN_M, lin).map(cct_encode);
        }
        let work = d[H_WORK];
        let nn = d[H_NODES] as usize;
        let show = d[H_SHOWKEY];
        let mut acc = c;
        let mut gin = c;
        for i in 0..nn {
            let b = HEADER + NODE * i;
            let mode = d[b + N_MODE];
            if mode == 0.0 {
                gin = acc;
            }
            let src = gin;
            let corrected = apply_node(d, b, src, work);
            let k = node_key(d, b, src, pos, size) * d[b + N_MIX];
            if show == i as f32 {
                return [k; 3];
            }
            if mode == 1.0 {
                for j in 0..3 {
                    acc[j] += (corrected[j] - src[j]) * k;
                }
            } else {
                for j in 0..3 {
                    acc[j] += (corrected[j] - acc[j]) * k;
                }
            }
        }
        let mut o = acc;
        if cm {
            let tm = d[H_TONEMAP];
            let peak = d[H_PEAK];
            // 作業の色空間 → 直線（AP1）→ タイムラインの原色 → トーンマップ（タイムラインの原色で。表示の素材の逆の変換と同じ原色）
            let m = mat(d, H_OUT_M, o.map(cct_decode)).map(|l| {
                if tm == 1.0 {
                    filmic(l)
                } else if tm == 2.0 {
                    hdr_tone(l, peak)
                } else {
                    l.clamp(0.0, 1.0)
                }
            });
            let enc = d[H_OUT_ENC];
            o = if enc == 2.0 {
                m.map(pq_encode)
            } else if enc == 3.0 {
                // HLG: 表示の nits → シーンの光（1000 nits・システムガンマ 1.2 の逆。灰色の明るさで近似: 各色に同じ指数）
                m.map(|v| hlg_oetf((v.max(0.0) / HLG_PEAK_NITS as f32).powf(1.0 / 1.2)))
            } else {
                m.map(|v| spow(v, 1.0 / 2.4))
            };
        }
        let ga = d[H_GRAIN];
        if ga > 0.0 {
            let sz = d[H_GRAIN + 1] * size[1] / 1080.0;
            let (gx, gy) = (crate::effects::cell_of(pos[0], sz.max(1e-3)) as i32, crate::effects::cell_of(pos[1], sz.max(1e-3)) as i32);
            let seed = (d[H_GRAIN + 3] as u32) * 4;
            let n0 = noise(gx, gy, seed);
            let cr = d[H_GRAIN + 2];
            // 中間の明るさで一番強く（暗部・明部は弱く）
            let y = luma(o).clamp(0.0, 1.0);
            let w = ga * (1.0 - (2.0 * y - 1.0) * (2.0 * y - 1.0)).max(0.15);
            let nc = [noise(gx, gy, seed + 1), noise(gx, gy, seed + 2), noise(gx, gy, seed + 3)];
            for j in 0..3 {
                o[j] += w * (n0 * (1.0 - cr) + nc[j] * cr);
            }
        }
        o
    }
}

/// トーンカーブの表を読む（core の `CurveTable::eval` と同じ）
#[inline(always)]
fn curve(d: &[f32], t: usize, ch: usize, x: f32) -> f32 {
    let n = color::CURVE_N;
    let xc = x.clamp(0.0, 1.0);
    let f = xc * (n - 1) as f32;
    let i = (f.floor() as usize).min(n - 2);
    let tt = f - i as f32;
    let a = d[t + ch * n + i];
    let b = d[t + ch * n + i + 1];
    a + (b - a) * tt + (x - xc)
}

/// 色相のカーブの表を読む（`k` < 3 は一周つながる）
#[inline(always)]
fn hue_tab(d: &[f32], t: usize, k: usize, x: f32) -> f32 {
    let n = color::HUE_N;
    let base = t + k * n;
    if k < 3 {
        let f = (x - x.floor()) * n as f32;
        let i = (f.floor() as usize).min(n - 1);
        let tt = f - i as f32;
        let j = (i + 1) % n;
        d[base + i] + (d[base + j] - d[base + i]) * tt
    } else {
        let f = x.clamp(0.0, 1.0) * (n - 1) as f32;
        let i = (f.floor() as usize).min(n - 2);
        let tt = f - i as f32;
        d[base + i] + (d[base + i + 1] - d[base + i]) * tt
    }
}

/// 3D LUT を読む（core の `Lut3d::apply` と同じ）
#[inline(always)]
fn lut(d: &[f32], b: usize, c: [f32; 3]) -> [f32; 3] {
    let t = d[b + N_LUT] as usize;
    let n = d[b + N_LUTN] as usize;
    let mut i0 = [0usize; 3];
    let mut f = [0f32; 3];
    for k in 0..3 {
        let lo = d[b + N_LUTMIN + k];
        let hi = d[b + N_LUTMAX + k];
        let x = ((c[k] - lo) / (hi - lo)).clamp(0.0, 1.0) * (n - 1) as f32;
        let i = (x.floor() as usize).min(n - 2);
        i0[k] = i;
        f[k] = x - i as f32;
    }
    let at = |r: usize, g: usize, bb: usize| -> [f32; 3] {
        let i = t + ((bb * n + g) * n + r) * 3;
        [d[i], d[i + 1], d[i + 2]]
    };
    let lerp = |a: [f32; 3], b: [f32; 3], t: f32| [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t];
    let [r, g, bb] = i0;
    let c00 = lerp(at(r, g, bb), at(r + 1, g, bb), f[0]);
    let c10 = lerp(at(r, g + 1, bb), at(r + 1, g + 1, bb), f[0]);
    let c01 = lerp(at(r, g, bb + 1), at(r + 1, g, bb + 1), f[0]);
    let c11 = lerp(at(r, g + 1, bb + 1), at(r + 1, g + 1, bb + 1), f[0]);
    lerp(lerp(c00, c10, f[1]), lerp(c01, c11, f[1]), f[2])
}

/// 色差（BT.709）の色相（0〜1）と彩度（色差の長さ × 2）
#[inline(always)]
fn hue_sat(c: [f32; 3]) -> (f32, f32, f32, f32, f32) {
    let y = luma(c);
    let cb = (c[2] - y) / 1.8556;
    let cr = (c[0] - y) / 1.5748;
    let h = cr.atan2(cb) / std::f32::consts::TAU;
    let h = h - h.floor();
    (y, cb, cr, h, (cb * cb + cr * cr).sqrt() * 2.0)
}

#[inline(always)]
fn from_ycc(y: f32, cb: f32, cr: f32) -> [f32; 3] {
    let r = y + 1.5748 * cr;
    let b = y + 1.8556 * cb;
    let g = (y - 0.2126 * r - 0.0722 * b) / 0.7152;
    [r, g, b]
}

/// 1 つのノードの補正（キーと混ぜる前）
#[inline(always)]
fn apply_node(d: &[f32], b: usize, c: [f32; 3], work: f32) -> [f32; 3] {
    let flags = d[b + N_FLAGS] as u32;
    let mut o = c;
    if flags & F_LIN != 0 {
        let mut lin = if work == 1.0 { o.map(cct_decode) } else { o.map(|v| spow(v, 2.2)) };
        for k in 0..3 {
            lin[k] *= d[b + N_GAIN + k];
        }
        if flags & F_WB != 0 {
            lin = mat(d, b + N_WB, lin);
        }
        o = if work == 1.0 { lin.map(cct_encode) } else { lin.map(|v| spow(v, 1.0 / 2.2)) };
    }
    for k in 0..3 {
        o[k] += d[b + N_OFFSET + k];
    }
    let (ct, p) = (d[b + N_CONTRAST], d[b + N_PIVOT]);
    if flags & F_CLUMA != 0 {
        let y = luma(o);
        let dy = (y - p) * ct + p - y;
        o = o.map(|v| v + dy);
    } else {
        o = o.map(|v| (v - p) * ct + p);
    }
    let y = luma(o);
    let s = d[b + N_SAT];
    o = o.map(|v| y + (v - y) * s);
    if flags & F_WHEELS != 0 {
        for k in 0..3 {
            let v = d[b + N_LIFT + k] + d[b + N_SLOPE + k] * o[k];
            o[k] = spow(v, d[b + N_EXP + k]);
        }
    }
    if flags & F_LOG != 0 {
        let y = luma(o);
        let (lo, hi) = (d[b + N_LOW], d[b + N_HIGH]);
        let ws = 1.0 - ramp(lo - 0.1, lo + 0.1, y);
        let wh = ramp(hi - 0.1, hi + 0.1, y);
        let wm = (1.0 - ws - wh).max(0.0);
        for k in 0..3 {
            o[k] += ws * d[b + N_LOGS + k] + wm * d[b + N_LOGM + k] + wh * d[b + N_LOGH + k];
        }
    }
    if flags & F_CURVES != 0 {
        let t = d[b + N_CURVE] as usize;
        o = [curve(d, t, 0, o[0]), curve(d, t, 1, o[1]), curve(d, t, 2, o[2])];
    }
    if flags & F_HUE != 0 {
        let t = d[b + N_HUE] as usize;
        let (mut y, cb, cr, h, sat) = hue_sat(o);
        let turn = hue_tab(d, t, 0, h);
        let k = hue_tab(d, t, 1, h) * hue_tab(d, t, 3, y) * hue_tab(d, t, 4, sat);
        y += hue_tab(d, t, 2, h) * (sat * 4.0).min(1.0);
        let (sn, cs) = (turn * std::f32::consts::TAU).sin_cos();
        let (cb2, cr2) = ((cb * cs - cr * sn) * k, (cb * sn + cr * cs) * k);
        o = from_ycc(y, cb2, cr2);
    }
    if flags & F_LUT != 0 {
        let m = lut(d, b, o);
        let s = d[b + N_LUTS];
        o = [o[0] + (m[0] - o[0]) * s, o[1] + (m[1] - o[1]) * s, o[2] + (m[2] - o[2]) * s];
    }
    o
}

/// 範囲 [lo, hi] の中は 1、外へ soft の幅でなめらかに 0
#[inline(always)]
fn band(x: f32, lo: f32, hi: f32, soft: f32) -> f32 {
    ramp(lo - soft, lo, x) * (1.0 - ramp(hi, hi + soft, x))
}

/// ノードのキー（クオリファイア × ウィンドウ）
#[inline(always)]
fn node_key(d: &[f32], b: usize, c: [f32; 3], pos: [f32; 2], size: [f32; 2]) -> f32 {
    let flags = d[b + N_FLAGS] as u32;
    let mut k = 1.0f32;
    if flags & F_QUAL != 0 {
        let q = b + N_Q;
        let kind = d[q];
        let (y, _, _, h, sat) = hue_sat(c);
        let v = if kind == 2.0 { c } else { [h, sat, y] };
        let mut m = 1.0f32;
        for a in 0..3 {
            if d[q + 1 + a] == 0.0 {
                continue;
            }
            let (p0, p1, s) = (d[q + 4 + a * 3], d[q + 5 + a * 3], d[q + 6 + a * 3]);
            if kind == 1.0 && a == 0 {
                // 色相: 中心からの回りの距離
                let dd = (v[0] - p0).abs();
                let dd = dd.min(1.0 - dd);
                m *= 1.0 - ramp(p1, p1 + s, dd);
            } else {
                m *= band(v[a], p0, p1, s);
            }
        }
        let (bl, wh) = (d[q + 13], d[q + 14]);
        m = ((m - bl) / (wh - bl).max(1e-6)).clamp(0.0, 1.0);
        if d[q + 15] != 0.0 {
            m = 1.0 - m;
        }
        k *= m;
    }
    if flags & F_WIN != 0 {
        let n = d[b + N_WINS] as usize;
        let mut wm = 0.0f32;
        for i in 0..n {
            wm = wm.max(window(d, b + N_WIN + i * WIN, pos, size));
        }
        k *= wm;
    }
    k
}

/// 1 つのウィンドウの値（中 = 1、外へやわらかさの幅で 0）
#[inline(always)]
fn window(d: &[f32], o: usize, pos: [f32; 2], size: [f32; 2]) -> f32 {
    let shape = d[o];
    let soft = d[o + 7] * size[1];
    let (px, py) = (pos[0], pos[1]);
    // 外への距離（画素。中は負）
    let sd = if shape == 3.0 {
        let t = d[o + 10] as usize;
        let n = d[o + 11] as usize;
        let mut dist = f32::MAX;
        let mut inside = false;
        for i in 0..n {
            let j = if i == 0 { n - 1 } else { i - 1 };
            let (ax, ay) = (d[t + i * 2] * size[0], d[t + i * 2 + 1] * size[1]);
            let (bx, by) = (d[t + j * 2] * size[0], d[t + j * 2 + 1] * size[1]);
            let (ex, ey) = (bx - ax, by - ay);
            let (wx, wy) = (px - ax, py - ay);
            let h = ((wx * ex + wy * ey) / (ex * ex + ey * ey).max(1e-12)).clamp(0.0, 1.0);
            let (qx, qy) = (wx - ex * h, wy - ey * h);
            dist = dist.min((qx * qx + qy * qy).sqrt());
            if (ay > py) != (by > py) && px < (bx - ax) * (py - ay) / (by - ay) + ax {
                inside = !inside;
            }
        }
        if inside { -dist } else { dist }
    } else {
        let (cx, cy) = (d[o + 1] * size[0], d[o + 2] * size[1]);
        let (hw, hh) = ((d[o + 3] * size[0]).max(1e-3), (d[o + 4] * size[1]).max(1e-3));
        let (cs, sn) = (d[o + 5], d[o + 6]);
        let (dx, dy) = (px - cx, py - cy);
        let (rx, ry) = (dx * cs + dy * sn, -dx * sn + dy * cs);
        if shape == 1.0 {
            let (nx, ny) = (rx / hw, ry / hh);
            ((nx * nx + ny * ny).sqrt() - 1.0) * hw.min(hh)
        } else {
            let r = d[o + 9] * hw.min(hh);
            let (qx, qy) = (rx.abs() - hw + r, ry.abs() - hh + r);
            let (mx, my) = (qx.max(0.0), qy.max(0.0));
            (mx * mx + my * my).sqrt() + qx.max(qy).min(0.0) - r
        }
    };
    let m = 1.0 - ramp(0.0, soft, sd);
    if d[o + 8] != 0.0 { 1.0 - m } else { m }
}

// ---------------------------------------------------------------------------------------------
// グループのグレード

/// クリップの補正に、グループのグレードの前・後のノードを足したもの（グループがない・見つからなければそのまま）。
/// ノードの並びは グループの前 → クリップ → グループの後。素材の色空間・粒子はクリップのもの
pub fn with_group(cc: &ColorCorrection, groups: &[color::ColorGroup]) -> ColorCorrection {
    let Some(g) = group_of(cc, groups) else { return cc.clone() };
    let mut all: Vec<ColorCorrection> = Vec::new();
    all.extend(group_nodes(&g.pre).into_iter().map(|(_, n)| n));
    all.extend(flat_nodes(cc));
    all.extend(group_nodes(&g.post).into_iter().map(|(_, n)| n));
    let mut first = all.remove(0);
    first.mode = color::NodeMode::Serial;
    first.nodes = all;
    first.input = cc.input;
    first.grain = cc.grain;
    first
}

fn group_of<'a>(cc: &ColorCorrection, groups: &'a [color::ColorGroup]) -> Option<&'a color::ColorGroup> {
    (!cc.group.is_empty()).then(|| groups.iter().find(|g| g.id == cc.group)).flatten()
}

/// 主ノードとノードを 1 本の並びにしたもの（`with_group` のつなぎ方）
fn flat_nodes(c: &ColorCorrection) -> Vec<ColorCorrection> {
    let mut main = ColorCorrection { nodes: Vec::new(), input: Default::default(), grain: None, group: String::new(), ..c.clone() };
    main.mode = color::NodeMode::Serial;
    std::iter::once(main).chain(c.nodes.iter().cloned()).collect()
}

/// グループの前・後のノードのうち並びに入れるもの（元の番号とノード。`kept_nodes`）
fn group_nodes(c: &ColorCorrection) -> Vec<(usize, ColorCorrection)> {
    let all = flat_nodes(c);
    let kept = kept_nodes(&all.iter().collect::<Vec<_>>(), None);
    all.into_iter().enumerate().filter(|(i, _)| kept.contains(i)).collect()
}

/// カラーのパネルで選んでいるノードがどこのものか
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroupPart {
    /// グループの前
    Pre,
    /// クリップ
    Clip,
    /// グループの後
    Post,
}

/// `part` の `node` 番目のノードの、`with_group` のあとの並び（合成がキーを探す `all_nodes` の番号）での番号。
/// グループの何もしないノード（並びから外す）や、グループに入っていないクリップのグループのノードは None（A79）
pub fn group_node_index(cc: &ColorCorrection, groups: &[color::ColorGroup], part: GroupPart, node: usize) -> Option<usize> {
    let Some(g) = group_of(cc, groups) else { return (part == GroupPart::Clip).then_some(node) };
    let kept = |c: &ColorCorrection| -> Vec<usize> { group_nodes(c).into_iter().map(|(i, _)| i).collect() };
    let pre = kept(&g.pre);
    match part {
        GroupPart::Pre => pre.iter().position(|&i| i == node),
        GroupPart::Clip => (node <= cc.nodes.len()).then_some(pre.len() + node),
        GroupPart::Post => kept(&g.post).iter().position(|&i| i == node).map(|k| pre.len() + 1 + cc.nodes.len() + k),
    }
}

// ---------------------------------------------------------------------------------------------
// ショットの合わせ

/// 絵の R・G・B の (平均, 標準偏差)。`rgba` は RGBA8 プリマルチプライド（間引いて読む）
pub fn rgb_stats(rgba: &[u8], w: usize, h: usize) -> [[f64; 2]; 3] {
    let step = (w.max(h) / 256).max(1);
    let (mut s, mut s2, mut n) = ([0f64; 3], [0f64; 3], 0f64);
    for y in (0..h).step_by(step) {
        for x in (0..w).step_by(step) {
            let i = (y * w + x) * 4;
            if i + 3 >= rgba.len() {
                continue;
            }
            let a = rgba[i + 3] as f64;
            if a <= 0.0 {
                continue;
            }
            for k in 0..3 {
                let v = rgba[i + k] as f64 / a;
                s[k] += v;
                s2[k] += v * v;
            }
            n += 1.0;
        }
    }
    let n = n.max(1.0);
    [0, 1, 2].map(|k| {
        let m = s[k] / n;
        [m, (s2[k] / n - m * m).max(0.0).sqrt()]
    })
}

/// R・G・B ごとの量（`Wheel::rgb` の逆）を色相環の輪にする（範囲 ±100 に収める）
fn wheel_of(v: [f64; 3]) -> color::Wheel {
    let m = 0.2126 * v[0] + 0.7152 * v[1] + 0.0722 * v[2];
    let cr = (v[0] - m) / 1.5748 / 0.5 * 100.0;
    let cb = (v[2] - m) / 1.8556 / 0.5 * 100.0;
    let c = |x: f64| (x.clamp(-100.0, 100.0) * 10.0).round() / 10.0;
    color::Wheel { cb: c(cb), cr: c(cr), luma: c(m * 100.0) }
}

/// ショットの合わせ: 今の絵（`cur`）を見本（`target`）に寄せるノード。R・G・B ごとに平均とばらつきを合わせる
/// 一次の式 a·x + b を、リフト（= b）とゲイン（= a + b）で作る（`rgb_stats` の値。タイムラインのままの作業の色空間で正しい）
pub fn match_node(cur: [[f64; 2]; 3], target: [[f64; 2]; 3]) -> ColorCorrection {
    let mut lift = [0f64; 3];
    let mut gain = [0f64; 3];
    for k in 0..3 {
        let a = (target[k][1] / cur[k][1].max(1e-3)).clamp(0.4, 2.5);
        let b = target[k][0] - a * cur[k][0];
        lift[k] = b / 0.25;
        gain[k] = (a + b).max(0.05).log2();
    }
    ColorCorrection { label: tr!("ショットの合わせ").into(), wheels: color::ColorWheels { lift: wheel_of(lift), gain: wheel_of(gain), ..Default::default() }, ..Default::default() }
}

#[cfg(test)]
mod tests {
    /// キーを表示するノードの番号は、グループの前の (何もしないものを除いた) ノードの数だけずれる。グループの前 / 後のノードも並びの番号に直す (A79)
    #[test]
    fn group_node_index_follows_with_group() {
        use super::*;
        let node = |sat: f64| ColorCorrection { saturation: sat, ..Default::default() };
        // グループの前: 主ノードは何もしない (外れる)、ノード 1 は彩度 -10。後: 主ノードが彩度 +30
        let g = color::ColorGroup { id: "g1".into(), name: "g".into(), pre: ColorCorrection { nodes: vec![node(-10.0)], ..Default::default() }, post: node(30.0) };
        let cc = ColorCorrection { group: "g1".into(), saturation: 5.0, nodes: vec![node(7.0), node(9.0)], ..Default::default() };
        let all: Vec<f64> = with_group(&cc, std::slice::from_ref(&g)).all_nodes().map(|n| n.saturation).collect();
        assert_eq!(all, vec![-10.0, 5.0, 7.0, 9.0, 30.0]);
        let at = |part, n| group_node_index(&cc, std::slice::from_ref(&g), part, n).map(|i| all[i]);
        assert_eq!(at(GroupPart::Clip, 0), Some(5.0));
        assert_eq!(at(GroupPart::Clip, 2), Some(9.0));
        assert_eq!(at(GroupPart::Pre, 1), Some(-10.0));
        assert_eq!(group_node_index(&cc, std::slice::from_ref(&g), GroupPart::Pre, 0), None, "何もしないノードは並びにない");
        assert_eq!(at(GroupPart::Post, 0), Some(30.0));
        // グループに入っていなければクリップの番号のまま、グループのノードはない
        let lone = ColorCorrection { group: String::new(), ..cc.clone() };
        assert_eq!(group_node_index(&lone, std::slice::from_ref(&g), GroupPart::Clip, 2), Some(2));
        assert_eq!(group_node_index(&lone, std::slice::from_ref(&g), GroupPart::Post, 0), None);
    }

    /// 何もしない直列のノードも、あとに並列・レイヤーのノードが続くなら区切りとして効く
    #[test]
    fn identity_serial_node_divides_parallel_nodes() {
        use super::*;
        let node = |ev: f64, mode| ColorCorrection { exposure: ev, mode, ..Default::default() };
        let (s, p) = (color::NodeMode::Serial, color::NodeMode::Parallel);
        let c = [0.2, 0.3, 0.4];
        let run = |nodes: Vec<ColorCorrection>| compile(&ColorCorrection { nodes, ..node(1.0, s) }, &GradeContext::default()).apply(c);
        // 主ノード → 何もしない → 並列: 並列のノードの入力は主ノードの出力。直列につないだのと同じになる
        let serial = run(vec![node(0.5, s)]);
        for idle in [node(0.0, s), ColorCorrection { off: true, ..node(3.0, s) }] {
            let v = run(vec![idle, node(0.5, p)]);
            assert!((0..3).all(|k| (v[k] - serial[k]).abs() < 1e-5), "{v:?} {serial:?}");
        }
        // 区切りがなければ主ノードと並列（別の絵）
        assert!((run(vec![node(0.5, p)])[0] - serial[0]).abs() > 1e-3);
        // グループの後: 主ノードが何もせず、ノード 1 が並列なら、クリップの出力から
        let g = color::ColorGroup { id: "g".into(), name: "g".into(), pre: Default::default(), post: ColorCorrection { nodes: vec![node(0.5, p)], ..Default::default() } };
        let cc = ColorCorrection { group: "g".into(), ..node(1.0, s) };
        let v = compile(&with_group(&cc, std::slice::from_ref(&g)), &GradeContext::default()).apply(c);
        assert!((0..3).all(|k| (v[k] - serial[k]).abs() < 1e-5), "{v:?} {serial:?}");
        assert_eq!(group_node_index(&cc, std::slice::from_ref(&g), GroupPart::Post, 1), Some(2));
    }

    /// HLG のタイムラインでは、HDR のピークを基準のディスプレイ (1000 nits) より上にしない (上にすると 1000 nits で切れる。A86)。PQ はそのまま
    #[test]
    fn hlg_peak_is_capped() {
        let st = |cs| crate::SequenceSettings { color_space: cs, color_hdr_peak: 4000.0, ..Default::default() };
        assert_eq!(GradeContext::of(&st(ColorSpace::Bt2020Hlg)).hdr_peak, HLG_PEAK_NITS);
        assert_eq!(GradeContext::of(&st(ColorSpace::Bt2020Pq)).hdr_peak, 4000.0);
        let low = crate::SequenceSettings { color_space: ColorSpace::Bt2020Hlg, color_hdr_peak: 600.0, ..Default::default() };
        assert_eq!(GradeContext::of(&low).hdr_peak, 600.0);
    }

    use super::*;
    use crate::color::*;

    fn close(a: [f32; 3], b: [f32; 3], eps: f32) -> bool {
        (0..3).all(|k| (a[k] - b[k]).abs() <= eps)
    }

    fn prog(cc: ColorCorrection) -> Program {
        compile(&cc, &GradeContext::default())
    }

    #[test]
    fn identity_and_basic() {
        let p = prog(ColorCorrection::default());
        assert!(p.is_identity());
        for c in [[0.0, 0.0, 0.0], [0.3, 0.5, 0.9], [1.0, 1.0, 1.0]] {
            assert!(close(p.apply(c), c, 1e-6));
        }
        // 露出 1 段: 2.2 乗の直線で 2 倍
        let e = prog(ColorCorrection { exposure: 1.0, ..Default::default() }).apply([0.25, 0.25, 0.25]);
        assert!((e[0] - 0.25 * 2f32.powf(1.0 / 2.2)).abs() < 1e-5);
        // プリンターライト 12 段 = 1 絞り（赤だけ）
        let p = prog(ColorCorrection { printer: [12.0, 0.0, 0.0], ..Default::default() }).apply([0.25, 0.25, 0.25]);
        assert!((p[0] - e[0]).abs() < 1e-5 && (p[1] - 0.25).abs() < 1e-6);
        // オフセット: 足す
        let o = prog(ColorCorrection { offset: Wheel { luma: 40.0, ..Default::default() }, ..Default::default() }).apply([0.2; 3]);
        assert!(close(o, [0.3; 3], 1e-6));
        // ピボット: 中心の値はコントラストで変わらない
        let c = prog(ColorCorrection { contrast: 50.0, pivot: -0.2, ..Default::default() }).apply([0.3; 3]);
        assert!(close(c, [0.3; 3], 1e-6));
        // 彩度を保つコントラスト: 色差は変わらない
        let cc = prog(ColorCorrection { contrast: 60.0, contrast_luma: true, ..Default::default() }).apply([0.9, 0.7, 0.5]);
        let (a, b) = (crate::bt709_yuv([0.9, 0.7, 0.5]), crate::bt709_yuv(cc));
        assert!((a[1] - b[1]).abs() < 1e-5 && (a[2] - b[2]).abs() < 1e-5 && b[0] > a[0]);
    }

    #[test]
    fn white_balance_neutralizes_light() {
        // 3200K の光で照らした白（D65 から見た色）を、3200K の白の補正で白に戻す
        let x = to_xyz(Prim::Rec709);
        let lit = app(&inv(&x), app(&adapt(D65, kelvin_xy(3200.0, 0.0)), app(&x, [1.0, 1.0, 1.0])));
        assert!(lit[0] > lit[2], "暖かい光は赤い");
        let p = prog(ColorCorrection { kelvin: 3200.0, ..Default::default() });
        let sig = lit.map(|v| (v.powf(1.0 / 2.2)) as f32 * 0.5f32.powf(1.0 / 2.2));
        let o = p.apply(sig);
        assert!((o[0] - o[2]).abs() < 2e-3 && (o[0] - o[1]).abs() < 2e-3, "{o:?}");
        // 6504K・色かぶり 0 はほぼ何もしない
        let n = prog(ColorCorrection { kelvin: 6504.0, ..Default::default() }).apply([0.4, 0.5, 0.6]);
        assert!(close(n, [0.4, 0.5, 0.6], 3e-3), "{n:?}");
        // 色かぶり + は照明が緑 → 絵はマゼンタへ（緑が減る）
        let m = prog(ColorCorrection { kelvin: 6504.0, kelvin_tint: 50.0, ..Default::default() }).apply([0.5; 3]);
        assert!(m[1] < m[0] && m[1] < m[2], "{m:?}");
    }

    #[test]
    fn log_wheels_and_hue_curves() {
        let p = prog(ColorCorrection { log: LogWheels { shadow: Wheel { luma: 40.0, ..Default::default() }, ..Default::default() }, ..Default::default() });
        assert!(p.apply([0.05; 3])[0] > 0.14, "暗部が上がる");
        assert!(close(p.apply([0.9; 3]), [0.9; 3], 1e-6), "明部はそのまま");
        // 色相 vs 彩度: 全体を 0 に → 白黒（明るさは保つ）
        let bw = prog(ColorCorrection { hue_curves: HueCurves { hue_sat: vec![[0.0, 0.0], [1.0, 0.0]], ..Default::default() }, ..Default::default() }).apply([0.8, 0.4, 0.2]);
        let y = 0.2126 * 0.8 + 0.7152 * 0.4 + 0.0722 * 0.2;
        assert!(close(bw, [y; 3], 1e-4), "{bw:?}");
        // 色相 vs 色相: 半周回すと補色の向き
        let rot = prog(ColorCorrection { hue_curves: HueCurves { hue_hue: vec![[0.0, 1.0], [1.0, 1.0]], ..Default::default() }, ..Default::default() }).apply([0.8, 0.4, 0.4]);
        assert!(rot[0] < rot[1] && (luma(rot) - luma([0.8, 0.4, 0.4])).abs() < 1e-4, "{rot:?}");
        // 灰色は色相のカーブで変わらない
        let g = prog(ColorCorrection { hue_curves: HueCurves { hue_lum: vec![[0.0, 1.0], [1.0, 1.0]], hue_hue: vec![[0.0, 0.8], [1.0, 0.8]], ..Default::default() }, ..Default::default() }).apply([0.5; 3]);
        assert!(close(g, [0.5; 3], 1e-5), "{g:?}");
    }

    #[test]
    fn qualifier_and_windows() {
        // 赤だけを選んで白黒に
        let red_h = hue_sat([1.0, 0.0, 0.0]).3 as f64;
        let q = Qualifier {
            kind: QualifierKind::Hsl,
            ranges: [QualRange { on: true, lo: (red_h - 0.05).rem_euclid(1.0), hi: (red_h + 0.05).rem_euclid(1.0), soft: 0.0 }, QualRange::all(), QualRange::all()],
            ..Default::default()
        };
        let p = prog(ColorCorrection { saturation: -100.0, qualifier: Some(q.clone()), ..Default::default() });
        let r = p.apply([0.8, 0.1, 0.1]);
        assert!((r[0] - r[1]).abs() < 1e-5, "赤は白黒に");
        assert!(close(p.apply([0.1, 0.8, 0.1]), [0.1, 0.8, 0.1], 1e-6), "緑はそのまま");
        // 反転
        let pi = prog(ColorCorrection { saturation: -100.0, qualifier: Some(Qualifier { invert: true, ..q }), ..Default::default() });
        assert!(close(pi.apply([0.8, 0.1, 0.1]), [0.8, 0.1, 0.1], 1e-6));
        // 楕円のウィンドウ: 中だけ明るく、外はそのまま、境はやわらかく
        let w = Window { shape: WindowShape::Ellipse, x: 0.5, y: 0.5, w: 0.5, h: 0.5, softness: 0.1, ..Default::default() };
        let p = prog(ColorCorrection { offset: Wheel { luma: 40.0, ..Default::default() }, windows: vec![w.clone()], ..Default::default() });
        let sz = [100.0, 100.0];
        assert!(close(p.apply_at([0.2; 3], [50.0, 50.0], sz), [0.3; 3], 1e-6));
        assert!(close(p.apply_at([0.2; 3], [2.0, 2.0], sz), [0.2; 3], 1e-6));
        let mid = p.apply_at([0.2; 3], [79.0, 50.0], sz)[0];
        assert!(mid > 0.2 && mid < 0.3, "{mid}");
        // 四角・多角形・反転
        let rect = Window { shape: WindowShape::Rect, x: 0.25, y: 0.5, w: 0.2, h: 0.2, softness: 0.0, ..Default::default() };
        let p = prog(ColorCorrection { offset: Wheel { luma: 40.0, ..Default::default() }, windows: vec![rect], ..Default::default() });
        assert!(p.apply_at([0.2; 3], [25.0, 50.0], sz)[0] > 0.29 && p.apply_at([0.2; 3], [40.0, 50.0], sz)[0] < 0.21);
        let poly = Window { shape: WindowShape::Polygon, points: vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]], softness: 0.0, invert: true, ..Default::default() };
        let p = prog(ColorCorrection { offset: Wheel { luma: 40.0, ..Default::default() }, windows: vec![poly], ..Default::default() });
        assert!(p.apply_at([0.2; 3], [10.0, 10.0], sz)[0] < 0.21, "三角の中（反転なので効かない）");
        assert!(p.apply_at([0.2; 3], [90.0, 90.0], sz)[0] > 0.29);
    }

    #[test]
    fn nodes_serial_parallel_layer() {
        let up = ColorCorrection { offset: Wheel { luma: 40.0, ..Default::default() }, ..Default::default() };
        // 直列: 足し算が 2 回
        let s = ColorCorrection { nodes: vec![up.clone()], ..up.clone() };
        assert!(close(prog(s).apply([0.1; 3]), [0.3; 3], 1e-6));
        // 並列: 同じ入力から変わった分を足す（2 つで 0.2）
        let p = ColorCorrection { nodes: vec![ColorCorrection { mode: NodeMode::Parallel, ..up.clone() }], ..up.clone() };
        assert!(close(prog(p).apply([0.1; 3]), [0.3; 3], 1e-6));
        let half = ColorCorrection { nodes: vec![ColorCorrection { mode: NodeMode::Parallel, offset: Wheel { luma: 20.0, ..Default::default() }, ..Default::default() }], ..up.clone() };
        assert!(close(prog(half).apply([0.1; 3]), [0.25; 3], 1e-6));
        // レイヤー: 後のノードが上（下のノードの変化は消える）
        let l = ColorCorrection { nodes: vec![ColorCorrection { mode: NodeMode::Layer, offset: Wheel { luma: 20.0, ..Default::default() }, ..Default::default() }], ..up.clone() };
        assert!(close(prog(l).apply([0.1; 3]), [0.15; 3], 1e-6));
        // 混ぜる割合・止める
        let m = ColorCorrection { mix: 50.0, ..up.clone() };
        assert!(close(prog(m).apply([0.1; 3]), [0.15; 3], 1e-6));
        let off = ColorCorrection { nodes: vec![ColorCorrection { off: true, ..up.clone() }], ..up.clone() };
        assert!(close(prog(off).apply([0.1; 3]), [0.2; 3], 1e-6));
        // キーの表示: 2 番目のノード（ウィンドウ）のキー
        let w = ColorCorrection { nodes: vec![ColorCorrection { windows: vec![Window { w: 0.2, h: 0.2, softness: 0.0, ..Default::default() }], ..up.clone() }], ..up.clone() };
        let ctx = GradeContext { show_key: Some(1), ..Default::default() };
        let pk = compile(&w, &ctx);
        assert_eq!(pk.apply_at([0.1; 3], [50.0, 50.0], [100.0, 100.0]), [1.0; 3]);
        assert_eq!(pk.apply_at([0.1; 3], [5.0, 5.0], [100.0, 100.0]), [0.0; 3]);
        // 分割表示: 左は補正しない
        let sp = compile(&up, &GradeContext { split: Some(0.5), ..Default::default() });
        assert!(close(sp.apply_at([0.1; 3], [10.0, 5.0], [100.0, 100.0]), [0.1; 3], 0.0));
        assert!(close(sp.apply_at([0.1; 3], [60.0, 5.0], [100.0, 100.0]), [0.2; 3], 1e-6));
    }

    #[test]
    fn color_management_round_trip() {
        // ACEScct で調整（何もしない）・トーンマップなし: Rec.709 の素材はほぼ元に戻る
        let ctx = GradeContext { working: WorkingSpace::AcesCct, output: OutputTransform::Clip, ..Default::default() };
        let p = compile(&ColorCorrection::default(), &ctx);
        for c in [[0.1, 0.2, 0.3], [0.5, 0.5, 0.5], [0.9, 0.7, 0.2]] {
            assert!(close(p.apply(c), c, 2e-3), "{:?} → {:?}", c, p.apply(c));
        }
        // フィルム調でも、表示の素材は逆の変換で戻る
        let p = compile(&ColorCorrection::default(), &GradeContext { working: WorkingSpace::AcesCct, ..Default::default() });
        for c in [[0.1, 0.2, 0.3], [0.5, 0.5, 0.5]] {
            assert!(close(p.apply(c), c, 3e-3), "{:?} → {:?}", c, p.apply(c));
        }
        // S-Log3 の 18% の灰色（420/1023 の信号）は灰色のまま、フィルム調で 0.4 前後に
        let s = compile(&ColorCorrection { input: InputSpace::Slog3Sgamut3Cine, ..Default::default() }, &GradeContext::default());
        let g = s.apply([420.0 / 1023.0; 3]);
        assert!((g[0] - g[1]).abs() < 2e-3 && (g[1] - g[2]).abs() < 2e-3 && g[0] > 0.35 && g[0] < 0.5, "{g:?}");
        // 曲線の確かめ: 各対数の 18% の灰色
        for (i, x) in [(InputSpace::LogC3, 0.391007), (InputSpace::Vlog, 0.423311), (InputSpace::Flog, 0.459396), (InputSpace::LogC4, 0.278396)] {
            assert!((decode_input(i, x, 1000.0) - 0.18).abs() < 2e-3, "{i:?} {}", decode_input(i, x, 1000.0));
        }
        assert!((cct_decode(CCT_GREY as f32) - 0.18).abs() < 1e-5 && (cct_encode(0.18) - CCT_GREY as f32).abs() < 1e-6);
        // HDR（PQ）の出力: 18% の灰色は 26 nits
        let h = compile(&ColorCorrection { input: InputSpace::AcesCg, ..Default::default() }, &GradeContext { timeline: ColorSpace::Bt2020Pq, ..Default::default() });
        let v = h.apply([0.18; 3]);
        assert!((pq_to_nits(v[1] as f64) - 26.0).abs() < 0.5, "{}", pq_to_nits(v[1] as f64));
        // 原色の行列: 白は白
        let m = rgb_to_rgb(Prim::SGamut3Cine, Prim::Ap1);
        let w = app(&m, [1.0; 3]);
        assert!(w.iter().all(|v| (v - 1.0).abs() < 1e-9), "{w:?}");
    }

    #[test]
    fn shot_match_moves_stats() {
        // 暗く青い絵を、明るく暖かい見本に寄せる
        let cur = [[0.30, 0.10], [0.35, 0.12], [0.45, 0.10]];
        let target = [[0.55, 0.15], [0.45, 0.14], [0.35, 0.12]];
        let p = prog(match_node(cur, target));
        for (sd, _) in [(-1.0, 0), (0.0, 1), (1.0, 2)] {
            let x = [0, 1, 2].map(|k| (cur[k][0] + sd * cur[k][1]) as f32);
            let o = p.apply(x);
            for k in 0..3 {
                let want = target[k][0] + sd * target[k][1];
                assert!((o[k] as f64 - want).abs() < 0.02, "sd {sd} ch {k}: {} vs {want}", o[k]);
            }
        }
        // 同じ統計なら何もしない
        let id = prog(match_node(cur, cur));
        assert!(close(id.apply([0.3, 0.4, 0.5]), [0.3, 0.4, 0.5], 2e-3));
        // 統計: 半分黒・半分白
        let mut img = vec![0u8; 4 * 4 * 4];
        for i in 0..16 {
            let v = if i % 2 == 0 { 0 } else { 255 };
            img[i * 4..i * 4 + 4].copy_from_slice(&[v, v, v, 255]);
        }
        let st = rgb_stats(&img, 4, 4);
        assert!((st[0][0] - 0.5).abs() < 1e-9 && (st[0][1] - 0.5).abs() < 1e-9);
    }

    #[test]
    fn group_grade_wraps_clip_nodes() {
        let up = |v: f64| ColorCorrection { offset: Wheel { luma: v, ..Default::default() }, ..Default::default() };
        let groups = vec![ColorGroup { id: "g1".into(), name: "外".into(), pre: up(40.0), post: ColorCorrection { contrast: 100.0, ..Default::default() } }];
        let clip = ColorCorrection { group: "g1".into(), nodes: vec![up(40.0)], ..up(40.0) };
        let m = with_group(&clip, &groups);
        assert_eq!(m.nodes.len(), 3, "前 1 + クリップ 2 + 後 1");
        // 0.1 → 前 +0.1 → クリップ +0.1 +0.1 → 0.4 → 後 コントラスト 2 倍 (中心 0.5) → 0.3
        assert!(close(prog(m).apply([0.1; 3]), [0.3; 3], 1e-5));
        // 知らないグループはそのまま
        let other = ColorCorrection { group: "none".into(), ..up(40.0) };
        assert_eq!(with_group(&other, &groups), other);
    }

    #[test]
    fn grain_moves_values_but_keeps_mean() {
        let p = compile(&ColorCorrection { grain: Some(Grain { amount: 50.0, size: 1.0, color: 0.0 }), ..Default::default() }, &GradeContext::default());
        let mut sum = 0.0;
        let mut diff = 0usize;
        for y in 0..64 {
            for x in 0..64 {
                let o = p.apply_at([0.5; 3], [x as f32 + 0.5, y as f32 + 0.5], [1920.0, 1080.0]);
                sum += o[0] as f64;
                diff += usize::from((o[0] - 0.5).abs() > 1e-3);
                assert!(o[0] == o[1] && o[1] == o[2], "色の粒 0 は灰色のまま");
            }
        }
        assert!((sum / 4096.0 - 0.5).abs() < 0.01 && diff > 3000);
    }

    /// 粒子の番号だけが違うフレームでは、作ったプログラムを使い回し、番号だけを入れ替える
    #[test]
    fn grain_frame_does_not_recompile() {
        let cc = ColorCorrection { grain: Some(Grain { amount: 33.0, size: 1.0, color: 0.0 }), ..Default::default() };
        let at = |frame| program(&cc, &GradeContext { frame, ..Default::default() });
        let (a, b, a2) = (at(1), at(2), at(1));
        assert_eq!((a.data[H_GRAIN + 3], b.data[H_GRAIN + 3]), (1.0, 2.0));
        assert_eq!(a.id, a2.id, "同じフレームなら GPU へ送り直さない");
        assert_ne!(a.id, b.id);
        assert!(a.data.iter().zip(&b.data).enumerate().all(|(i, (x, y))| i == H_GRAIN + 3 || x == y));
    }
}
