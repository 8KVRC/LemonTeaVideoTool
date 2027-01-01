//! 手ブレ補正（スタビライザー）の解析。
//!
//! 1. 解析: 映像を小さく（幅 512 以下）読み、前のフレームとの「画面全体の動き」（横・縦のずれと回転）を
//!    フレームごとに求める。画面を 3×3 のブロックに分け、ブロックごとの位相相関（FFT）でずれを出し、
//!    中央値で平行移動、ブロックの位置とずれの関係から回転を求める（動く被写体に引っ張られにくいように）。
//! 2. 保存: 結果は `%LOCALAPPDATA%\lemonteavideo\stabilize` に素材ごとに保存し、使い回す（解析した範囲だけ）。
//! 3. 補正: 動きを積み上げた軌跡をなめらかにし（`corrections`）、その差を打ち消すように映像をずらす・回す。
//!    端が見えないように少し拡大する（`auto_zoom`）。合成は render 側で行う（元のファイルは変えない）。
//!
//! 単位: ずれは解析した映像の幅に対する割合（横・縦とも幅で割る）、回転はラジアン。画面の座標は y が下向き。

use crate::Result;
use crate::video::VideoDecoder;
use rustfft::FftPlanner;
use rustfft::num_complex::Complex32;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

/// 解析する大きさ（幅・高さの上限）
const MAX_W: u32 = 512;
/// ブロックの大きさ（FFT の大きさ）。1 フレームで B/2 画素（幅の 12% ほど）までの揺れを測れる
const B: usize = 128;
const MAGIC: &[u8; 8] = b"LTVSTAB1";

/// フレームごとの動き（前のフレームからの、画面全体のずれ [横, 縦, 回転]）。None は未解析
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Motion {
    pub fps: f64,
    pub frames: Vec<Option<[f32; 3]>>,
}

impl Motion {
    /// 素材内の時刻 → フレーム番号
    pub fn index(&self, t: f64) -> usize {
        (t * self.fps).round().max(0.0) as usize
    }

    /// [t0, t1) のうち解析済みのフレームの割合（0〜1）
    pub fn coverage(&self, t0: f64, t1: f64) -> f64 {
        let (a, b) = (self.index(t0), self.index(t1).max(self.index(t0) + 1));
        let n = (a..b).filter(|&i| self.frames.get(i).is_some_and(|f| f.is_some())).count();
        // 範囲の先頭のフレームは前のフレームがないので数えない
        (n as f64 / (b - a - 1).max(1) as f64).min(1.0)
    }
}

fn cache_dir() -> PathBuf {
    lemonteavideo_core::dirs::local_or_temp().join("lemonteavideo").join("stabilize")
}

/// 素材を見分ける文字列（素材の指紋。なければパス）から、保存先を決める
fn cache_path(key: &str) -> PathBuf {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    key.hash(&mut h);
    cache_dir().join(format!("{:016x}.motion", h.finish()))
}

/// 保存先のファイル（試験の後始末用。ファイルが無ければ None）
pub fn cache_file(key: &str) -> Option<PathBuf> {
    let p = cache_path(key);
    p.is_file().then_some(p)
}

/// 保存してある解析結果のファイルの印（更新した時刻と大きさ。なければ None）。読んだ結果を覚えておく側が、
/// 解析が進んだ・やり直した・消したことに気づくため
pub fn stamp(key: &str) -> Option<(std::time::SystemTime, u64)> {
    let p = cache_path(key);
    let olds = p.file_name().map(|n| crate::ffmpeg_exe::old_local_dirs("stabilize").into_iter().map(|d| d.join(n)).collect::<Vec<_>>()).unwrap_or_default();
    std::iter::once(p).chain(olds).find_map(|p| std::fs::metadata(p).ok()).map(|m| (m.modified().unwrap_or(std::time::UNIX_EPOCH), m.len()))
}

/// 保存してある解析結果（なければ None）
pub fn load(key: &str) -> Option<Motion> {
    let p = cache_path(key);
    // 以前の内部名のフォルダに保存したものも読む
    let olds = p.file_name().map(|n| crate::ffmpeg_exe::old_local_dirs("stabilize").into_iter().map(|d| d.join(n)).collect::<Vec<_>>()).unwrap_or_default();
    let b = std::iter::once(p).chain(olds).find_map(|p| std::fs::read(p).ok())?;
    if b.len() < 20 || &b[..8] != MAGIC {
        return None;
    }
    let fps = f64::from_le_bytes(b[8..16].try_into().ok()?);
    let n = u32::from_le_bytes(b[16..20].try_into().ok()?) as usize;
    if b.len() < 20 + n * 13 {
        return None;
    }
    let mut frames = Vec::with_capacity(n);
    for i in 0..n {
        let r = &b[20 + i * 13..20 + (i + 1) * 13];
        let f = |k: usize| f32::from_le_bytes(r[1 + k * 4..5 + k * 4].try_into().unwrap());
        frames.push((r[0] != 0).then(|| [f(0), f(1), f(2)]));
    }
    Some(Motion { fps, frames })
}

/// 解析結果を保存する（`analyze` が途中と終わりに書く）
pub fn save(key: &str, m: &Motion) {
    let p = cache_path(key);
    let _ = std::fs::create_dir_all(p.parent().unwrap());
    let mut b = Vec::with_capacity(20 + m.frames.len() * 13);
    b.extend_from_slice(MAGIC);
    b.extend_from_slice(&m.fps.to_le_bytes());
    b.extend_from_slice(&(m.frames.len() as u32).to_le_bytes());
    for f in &m.frames {
        let v = f.unwrap_or_default();
        b.push(f.is_some() as u8);
        for x in v {
            b.extend_from_slice(&x.to_le_bytes());
        }
    }
    let tmp = p.with_extension("tmp");
    if std::fs::write(&tmp, b).is_ok() {
        let _ = std::fs::rename(tmp, p);
    }
}

/// 1 つのブロックのスペクトル（窓を掛けて 2 次元 FFT）
struct Spectra {
    blocks: Vec<Option<Vec<Complex32>>>,
}

struct Estimator {
    fwd: std::sync::Arc<dyn rustfft::Fft<f32>>,
    inv: std::sync::Arc<dyn rustfft::Fft<f32>>,
    window: Vec<f32>,
}

impl Estimator {
    fn new() -> Self {
        let mut p = FftPlanner::new();
        let window: Vec<f32> = (0..B).map(|i| 0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / (B - 1) as f32).cos()).collect();
        Estimator { fwd: p.plan_fft_forward(B), inv: p.plan_fft_inverse(B), window }
    }

    fn fft2(&self, buf: &mut [Complex32], inverse: bool) {
        let f = if inverse { &self.inv } else { &self.fwd };
        for row in buf.chunks_mut(B) {
            f.process(row);
        }
        let mut col = vec![Complex32::default(); B];
        for x in 0..B {
            for y in 0..B {
                col[y] = buf[y * B + x];
            }
            f.process(&mut col);
            for y in 0..B {
                buf[y * B + x] = col[y];
            }
        }
    }

    /// ブロックの中心（解析した映像の画素）
    fn centers(w: usize, h: usize) -> Vec<(usize, usize)> {
        let mut v = Vec::new();
        for j in 1..=3 {
            for i in 1..=3 {
                v.push((w * i / 4, h * j / 4));
            }
        }
        v
    }

    fn spectra(&self, gray: &[f32], w: usize, h: usize) -> Spectra {
        let blocks = Self::centers(w, h)
            .into_iter()
            .map(|(cx, cy)| {
                if cx < B / 2 || cy < B / 2 || cx + B / 2 > w || cy + B / 2 > h {
                    return None;
                }
                let (x0, y0) = (cx - B / 2, cy - B / 2);
                let mut buf = vec![Complex32::default(); B * B];
                let mut mean = 0.0;
                for y in 0..B {
                    for x in 0..B {
                        mean += gray[(y0 + y) * w + x0 + x];
                    }
                }
                mean /= (B * B) as f32;
                for y in 0..B {
                    for x in 0..B {
                        buf[y * B + x] = Complex32::new((gray[(y0 + y) * w + x0 + x] - mean) * self.window[x] * self.window[y], 0.0);
                    }
                }
                self.fft2(&mut buf, false);
                Some(buf)
            })
            .collect();
        Spectra { blocks }
    }

    /// 前のフレーム a から b への、ブロックごとのずれ（画素）と、横・縦それぞれの確からしさ（0〜1）。
    /// 縦じまのように一方向にしか模様がないと、もう一方のずれは測れない（山が尾根になる）ので確からしさを下げる
    fn shift(&self, a: &[Complex32], b: &[Complex32]) -> Option<(f32, f32, f32, f32)> {
        let mut r: Vec<Complex32> = a
            .iter()
            .zip(b)
            .map(|(a, b)| {
                let c = a.conj() * b;
                let n = c.norm();
                if n > 1e-9 { c / n } else { Complex32::default() }
            })
            .collect();
        self.fft2(&mut r, true);
        let mag: Vec<f32> = r.iter().map(|c| c.re / (B * B) as f32).collect();
        let (mut bi, mut bv) = (0usize, f32::MIN);
        for (i, v) in mag.iter().enumerate() {
            if *v > bv {
                bv = *v;
                bi = i;
            }
        }
        // 山が低い（模様がない・大きく変わった）ブロックは使わない
        if bv < 0.08 {
            return None;
        }
        let (px, py) = (bi % B, bi / B);
        let at = |x: usize, y: usize| mag[(y % B) * B + (x % B)];
        // 小数点以下: 位相相関の山は sinc の形なので、隣の高さとの比から求める（隣が高い側へ n / (n + 山)）
        let sub = |l: f32, c: f32, r: f32| {
            let (n, sign) = if r >= l { (r, 1.0) } else { (l, -1.0) };
            if n <= 0.0 { 0.0 } else { sign * n / (n + c) }
        };
        let dx = px as f32 + sub(at(px + B - 1, py), bv, at(px + 1, py));
        let dy = py as f32 + sub(at(px, py + B - 1), bv, at(px, py + 1));
        let wrap = |v: f32| if v > B as f32 / 2.0 { v - B as f32 } else { v };
        // 山から 3 画素離れた所の高さ。山の高さに近いほど、その向きのずれは決まらない
        let sharp = |l: f32, r: f32| (1.0 - l.max(r) / bv).clamp(0.0, 1.0);
        let wx = sharp(at(px + B - 3, py), at(px + 3, py));
        let wy = sharp(at(px, py + B - 3), at(px, py + 3));
        Some((wrap(dx), wrap(dy), wx, wy))
    }

    /// 前のフレームから今のフレームへの画面全体の動き [横, 縦（幅で割った割合）, 回転（ラジアン）]
    fn motion(&self, prev: &Spectra, cur: &Spectra, w: usize, h: usize) -> [f32; 3] {
        let centers = Self::centers(w, h);
        let mut pts = Vec::new();
        for (i, (a, b)) in prev.blocks.iter().zip(&cur.blocks).enumerate() {
            if let (Some(a), Some(b)) = (a, b) {
                if let Some(d) = self.shift(a, b) {
                    let (cx, cy) = centers[i];
                    pts.push(((cx as f32 - w as f32 / 2.0, cy as f32 - h as f32 / 2.0), d));
                }
            }
        }
        if pts.len() < 3 {
            return [0.0; 3];
        }
        let median = |mut v: Vec<(f32, f32)>| {
            // 重み付きの中央値（確かなブロックを優先）
            v.retain(|x| x.1 > 0.2);
            if v.is_empty() {
                return None;
            }
            v.sort_by(|a, b| a.0.total_cmp(&b.0));
            let half = v.iter().map(|x| x.1).sum::<f32>() / 2.0;
            let mut acc = 0.0;
            v.iter().find(|x| {
                acc += x.1;
                acc >= half
            }).map(|x| x.0)
        };
        let mx = median(pts.iter().map(|p| (p.1.0, p.1.2)).collect());
        let my = median(pts.iter().map(|p| (p.1.1, p.1.3)).collect());
        // 中央値から大きく外れる値（動く被写体・測り違い）は除き、確からしさで重み付けして平均する
        let mean = |m: Option<f32>, sel: &dyn Fn(&((f32, f32), (f32, f32, f32, f32))) -> (f32, f32)| -> f32 {
            let Some(m) = m else { return 0.0 };
            let (mut s, mut wsum) = (0.0, 0.0);
            for p in &pts {
                let (v, w) = sel(p);
                if (v - m).abs() < 2.5 && w > 0.2 {
                    s += v * w;
                    wsum += w;
                }
            }
            if wsum > 0.0 { s / wsum } else { m }
        };
        let tx = mean(mx, &|p| (p.1.0, p.1.2));
        let ty = mean(my, &|p| (p.1.1, p.1.3));
        // 回転: ずれ = 平行移動 + θ × (-ry, rx)。確かな成分だけを使う（重み付き最小二乗）
        let (mut num, mut den, mut used) = (0.0f32, 0.0f32, 0);
        for p in &pts {
            let ((rx, ry), (dx, dy, wx, wy)) = (p.0, p.1);
            let (ex, ey) = (dx - tx, dy - ty);
            if ex.abs() > 2.5 || ey.abs() > 2.5 {
                continue;
            }
            // 成分ごとに: ex ≒ -θ ry（重み wx）、ey ≒ θ rx（重み wy）
            let (wx, wy) = (if wx > 0.3 { wx } else { 0.0 }, if wy > 0.3 { wy } else { 0.0 });
            num += wy * rx * ey - wx * ry * ex;
            den += wy * rx * rx + wx * ry * ry;
            if wx > 0.0 && wy > 0.0 {
                used += 1;
            }
        }
        // 回転は 1 フレームで ±1° ほどまで（測り違いで大きく回さないように）。両方向が測れるブロックが少ないときは回転なし
        let th = if used >= 4 && den > 0.0 { (num / den).clamp(-0.02, 0.02) } else { 0.0 };
        [tx / w as f32, ty / w as f32, th]
    }
}

fn gray(f: &crate::video::RgbaFrame) -> Vec<f32> {
    f.data.chunks_exact(4).map(|p| (p[0] as f32 * 0.2126 + p[1] as f32 * 0.7152 + p[2] as f32 * 0.0722) / 255.0).collect()
}

/// 解析用に開く。小さいもの（240 のプロキシなど）は `MAX_W` まで大きくする。そのままだと、調べるブロックの上下の段が画面からはみ出し、
/// 回転を求められない
fn reader(path: &Path) -> Result<VideoDecoder> {
    VideoDecoder::open_with(path, MAX_W, MAX_W, crate::video::OutFormat::Rgba, true)
}

/// 素材の [from, to) を解析して保存する（解析済みの部分は読み直して上書き）。
/// `key` は素材を見分ける文字列、`path` は読むファイル（プロキシでよい）。`progress` には 0〜1 を渡す
pub fn analyze(key: &str, path: &Path, fps: f64, from: f64, to: f64, cancel: &AtomicBool, progress: &mut dyn FnMut(f64)) -> Result<Motion> {
    // 裏の解析: 前面の計算（合成・プレビューのデコード）と別のコアに載せる（載せ分けをするときだけ。`cpu`）
    let _cpu = crate::cpu::enter(crate::cpu::Work::Background);
    let mut m = load(key).filter(|m| (m.fps - fps).abs() < 1e-6).unwrap_or(Motion { fps, frames: Vec::new() });
    let est = Estimator::new();
    let mut dec = reader(path)?;
    dec.seek(from.max(0.0))?;
    let mut prev: Option<(Spectra, usize)> = None;
    let mut last_save = std::time::Instant::now();
    while let Some(f) = dec.next_frame()? {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        if f.pts_secs >= to {
            break;
        }
        let (w, h) = (f.width as usize, f.height as usize);
        let sp = est.spectra(&gray(&f), w, h);
        let idx = m.index(f.pts_secs);
        if let Some((p, pi)) = &prev {
            if *pi < idx {
                if m.frames.len() <= idx {
                    m.frames.resize(idx + 1, None);
                }
                m.frames[idx] = Some(est.motion(p, &sp, w, h));
            }
        }
        prev = Some((sp, idx));
        progress(((f.pts_secs - from) / (to - from).max(1e-6)).clamp(0.0, 1.0));
        if last_save.elapsed().as_secs() >= 10 {
            save(key, &m);
            last_save = std::time::Instant::now();
        }
    }
    save(key, &m);
    Ok(m)
}

/// 箱形の移動平均を 3 回（ガウスに近い）。端は使える範囲だけで平均する
fn smooth(v: &[f64], radius: usize) -> Vec<f64> {
    let mut cur = v.to_vec();
    if radius == 0 || v.len() < 2 {
        return cur;
    }
    for _ in 0..3 {
        let mut pre = vec![0.0; cur.len() + 1];
        for (i, x) in cur.iter().enumerate() {
            pre[i + 1] = pre[i] + x;
        }
        cur = (0..cur.len())
            .map(|i| {
                let a = i.saturating_sub(radius);
                let b = (i + radius + 1).min(cur.len());
                (pre[b] - pre[a]) / (b - a) as f64
            })
            .collect();
    }
    cur
}

/// フレームごとの補正量 [横, 縦（幅に対する割合）, 回転]。`smooth_secs` が大きいほど、ゆっくりした動きまで抑える
pub fn corrections(m: &Motion, smooth_secs: f64) -> Vec<[f32; 3]> {
    let n = m.frames.len();
    let mut traj = [vec![0.0f64; n], vec![0.0f64; n], vec![0.0f64; n]];
    let mut acc = [0.0f64; 3];
    for i in 0..n {
        if let Some(f) = m.frames[i] {
            for k in 0..3 {
                acc[k] += f[k] as f64;
            }
        }
        for k in 0..3 {
            traj[k][i] = acc[k];
        }
    }
    // 箱 3 回の標準偏差は約 radius（radius ≒ σ）
    let radius = (smooth_secs * m.fps / 1.7).round().max(1.0) as usize;
    let sm: Vec<Vec<f64>> = traj.iter().map(|t| smooth(t, radius)).collect();
    (0..n).map(|i| [(sm[0][i] - traj[0][i]) as f32, (sm[1][i] - traj[1][i]) as f32, (sm[2][i] - traj[2][i]) as f32]).collect()
}

/// 補正で画面の端が見えないための拡大率（`aspect` は 幅 / 高さ）。大きく外れたフレームに引っ張られないよう 98 パーセンタイルで決める
pub fn auto_zoom(corr: &[[f32; 3]], aspect: f64) -> f64 {
    let mut need: Vec<f64> = corr
        .iter()
        .map(|c| {
            let (dx, dy, th) = (c[0].abs() as f64, c[1].abs() as f64 * aspect, c[2].abs() as f64);
            // 平行移動の分 + 回転で角が入り込む分
            1.0 + 2.0 * dx.max(dy) + th * (aspect + 1.0 / aspect)
        })
        .collect();
    if need.is_empty() {
        return 1.0;
    }
    need.sort_by(|a, b| a.total_cmp(b));
    need[((need.len() - 1) as f64 * 0.98) as usize].clamp(1.0, 1.5)
}

/// 解析した区間ごとの自動の拡大率: (始まりのフレーム, 終わりのフレーム, 拡大率)。
/// 解析していない所（補正量 0）を数えると、長い素材の後ろのクリップで拡大が足りなくなるので、区間の中のフレームだけで決める。
/// クリップを切っても絵の大きさが変わらないよう、クリップごとではなく続けて解析した区間ごとに 1 つ
pub fn auto_zooms(m: &Motion, corr: &[[f32; 3]], aspect: f64) -> Vec<(usize, usize, f64)> {
    // フレームレートの揺れで飛んだだけのすき間（1 秒まで）は続きとみなす
    let gap = m.fps.max(1.0).ceil() as usize;
    let mut runs: Vec<(usize, usize)> = Vec::new();
    for i in m.frames.iter().enumerate().filter(|(_, f)| f.is_some()).map(|(i, _)| i) {
        match runs.last_mut() {
            Some(r) if i - r.1 <= gap => r.1 = i,
            _ => runs.push((i, i)),
        }
    }
    runs.into_iter()
        .map(|(a, b)| {
            let used: Vec<[f32; 3]> = (a..=b).filter(|i| m.frames[*i].is_some()).filter_map(|i| corr.get(i).copied()).collect();
            (a, b, auto_zoom(&used, aspect))
        })
        .collect()
}

/// フレーム `i` の自動の拡大率（`auto_zooms` のうち、そのフレームを含む区間か、いちばん近い区間）
pub fn zoom_at(zooms: &[(usize, usize, f64)], i: usize) -> f64 {
    zooms.iter().min_by_key(|(a, b, _)| if i < *a { a - i } else { i.saturating_sub(*b) }).map_or(1.0, |z| z.2)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 長い素材の後ろだけ解析したとき、解析していない前の部分で拡大率が薄まらない
    #[test]
    fn auto_zoom_ignores_unanalyzed_frames() {
        let shake = |i: usize| Some([if i % 20 < 10 { 0.004 } else { -0.004 }, 0.0, 0.0]);
        let part = Motion { fps: 60.0, frames: (0..600).map(shake).collect() };
        let c = corrections(&part, 1.0);
        let want = auto_zooms(&part, &c, 16.0 / 9.0)[0].2;
        assert!(want > 1.01, "{want}");
        // 15 分の位置から 10 秒と、そのずっと後ろの揺れない 10 秒
        let start = 15 * 60 * 60;
        let mut frames = vec![None; start];
        frames.extend((0..600).map(shake));
        frames.extend(vec![None; 6000]);
        frames.extend(vec![Some([0.0; 3]); 600]);
        let long = Motion { fps: 60.0, frames };
        let c = corrections(&long, 1.0);
        assert_eq!(auto_zoom(&c, 16.0 / 9.0), 1.0, "全部のフレームで数えると拡大しない (前の動き)");
        let z = auto_zooms(&long, &c, 16.0 / 9.0);
        assert_eq!(z.len(), 2);
        assert!((zoom_at(&z, start + 300) - want).abs() < 0.01, "{z:?} / {want}");
        assert!(zoom_at(&z, start + 7000) < 1.001, "{z:?}");
        assert_eq!(zoom_at(&[], 5), 1.0);
    }

    /// 240 のプロキシでも、360 のものと同じ大きさで解析する
    #[test]
    fn small_proxies_are_enlarged() {
        let ff = crate::ffmpeg_exe::find();
        let d = std::env::temp_dir().join(format!("ltv_stabilize_small_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&d);
        for size in ["426x240", "640x360"] {
            let f = d.join(format!("{size}.mkv"));
            let ok = std::process::Command::new(&ff).args(["-v", "error", "-y", "-f", "lavfi", "-i", &format!("testsrc2=s={size}:r=30:d=0.1"), "-c:v", "ffv1"]).arg(&f).status().is_ok_and(|s| s.success());
            assert!(ok);
            let v = reader(&f).unwrap().next_frame().unwrap().unwrap();
            assert_eq!((v.width, v.height), (512, 288), "{size}");
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    /// 模様をずらした 2 枚から、ずれと回転を求められること
    #[test]
    fn estimates_shift_and_rotation() {
        let (w, h) = (512usize, 288usize);
        let pattern = |x: f32, y: f32| {
            let v = ((x * 0.37).sin() * (y * 0.23).cos() + ((x + y) * 0.11).sin() + ((x * 0.05).sin() * (y * 0.07).sin()) * 2.0) * 0.25 + 0.5;
            v.clamp(0.0, 1.0)
        };
        let render = |dx: f32, dy: f32, th: f32| {
            let mut g = vec![0.0f32; w * h];
            let (cx, cy) = (w as f32 / 2.0, h as f32 / 2.0);
            for y in 0..h {
                for x in 0..w {
                    // 出力の点を逆に戻して元の模様を引く（画面が dx, dy, th だけ動いた）
                    let (px, py) = (x as f32 - cx - dx, y as f32 - cy - dy);
                    let (s, c) = (-th).sin_cos();
                    let (ux, uy) = (px * c - py * s, px * s + py * c);
                    g[y * w + x] = pattern(ux + cx, uy + cy);
                }
            }
            g
        };
        let est = Estimator::new();
        let a = est.spectra(&render(0.0, 0.0, 0.0), w, h);
        let b = est.spectra(&render(3.0, -2.0, 0.0), w, h);
        let m = est.motion(&a, &b, w, h);
        assert!((m[0] * w as f32 - 3.0).abs() < 0.3, "{m:?}");
        assert!((m[1] * w as f32 + 2.0).abs() < 0.3, "{m:?}");
        // 小数点以下から大きなずれまで、おおむね正しく測れること
        for d in [1.3f32, 4.6, 9.2, 15.7] {
            let b = est.spectra(&render(d, d * 0.5, 0.0), w, h);
            let m = est.motion(&a, &b, w, h);
            assert!((m[0] * w as f32 - d).abs() < 0.15 * d.max(1.0), "{d}: {m:?}");
        }
        let c = est.spectra(&render(0.0, 0.0, 0.01), w, h);
        let m = est.motion(&a, &c, w, h);
        assert!((m[2] - 0.01).abs() < 0.003, "{m:?}");
    }

    #[test]
    fn corrections_cancel_shake() {
        // 1 フレームおきに右・左へ 0.01 ずつ揺れる
        let frames: Vec<Option<[f32; 3]>> = (0..120).map(|i| Some([if i % 2 == 0 { 0.01 } else { -0.01 }, 0.0, 0.0])).collect();
        let m = Motion { fps: 60.0, frames };
        let c = corrections(&m, 0.5);
        // 揺れた位置（軌跡）+ 補正 ≒ なめらかな位置（ほぼ一定）
        let mut acc = 0.0;
        let mut pos = Vec::new();
        for (i, f) in m.frames.iter().enumerate() {
            acc += f.unwrap()[0];
            pos.push(acc + c[i][0]);
        }
        let mid = &pos[30..90];
        let (lo, hi) = mid.iter().fold((f32::MAX, f32::MIN), |(a, b), v| (a.min(*v), b.max(*v)));
        assert!(hi - lo < 0.002, "{lo} {hi}");
        assert!(auto_zoom(&c, 16.0 / 9.0) > 1.0);
    }

    #[test]
    fn save_and_load() {
        let key = format!("test-{}", std::process::id());
        let m = Motion { fps: 30.0, frames: vec![None, Some([0.1, -0.2, 0.003])] };
        save(&key, &m);
        assert_eq!(load(&key), Some(m));
        let _ = std::fs::remove_file(cache_path(&key));
    }
}
