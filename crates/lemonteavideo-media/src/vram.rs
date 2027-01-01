//! GPU のメモリ (VRAM) の空きを調べて、書き出しで素材を GPU のデコーダーで読むか CPU で読むかを決める。
//!
//! 空きは DXGI の `IDXGIAdapter3::QueryVideoMemoryInfo` で調べる (NVIDIA・AMD・Intel 共通。内蔵 GPU では共有のメモリ)。
//! 返るのは、OS がこのプロセスに使ってよいとした量 (Budget。ほかのアプリが使うと減る) と、このプロセスが使っている量 (CurrentUsage)。
//! CUDA (NVDEC) の確保も WDDM を通るので、このプロセスの使用量に入る。
//!
//! 「自動」(`DecodeMode::Auto`) では、デコーダーを開くたびに
//! 「使用量 (まだ使用量に表れていない、開いたばかりのデコーダーの見込みも含む) + そのデコーダーの見込み + 合成の分の余裕 + 予備」が
//! Budget に収まるかを確かめ、収まらなければそのデコーダーは CPU で開く。空きが分からない (DXGI がない・GPU がない) ときは CPU。
//! タイルの素材 (16K・32K) は、全部が収まらなければ、収まる枚数のタイルだけを GPU で読む (`decide_tiles`)。
//! 2026-12-18 の測定: 8K の素材を GPU のデコーダーで読むと 1 本で 1.3〜1.7 GB。2880x2160 の書き出しで 32 GB を使い切って共有メモリに
//! あふれ、5760x4320 の書き出しは 69 分 (CPU でデコードすると 32 分) かかった

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// 書き出しで動画の素材を何で読むか
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum DecodeMode {
    /// すべて CPU で読む
    Cpu,
    /// GPU のメモリの空きに合わせて、GPU と CPU に振り分ける（既定）
    #[default]
    Auto,
    /// すべて GPU のデコーダーで読む（使えない素材は CPU）
    Gpu,
}

impl DecodeMode {
    pub const ALL: [DecodeMode; 3] = [DecodeMode::Cpu, DecodeMode::Auto, DecodeMode::Gpu];

    /// 画面の表記
    pub fn label(self) -> &'static str {
        match self {
            DecodeMode::Cpu => tr!("CPU でデコード"),
            DecodeMode::Auto => tr!("自動 (VRAM の空きで GPU と CPU に振り分け)"),
            DecodeMode::Gpu => tr!("GPU でデコード"),
        }
    }

    /// 結果の表示に使う短い名前
    pub fn short(self) -> &'static str {
        match self {
            DecodeMode::Cpu => "CPU",
            DecodeMode::Auto => tr!("自動"),
            DecodeMode::Gpu => "GPU",
        }
    }

    /// 画面の説明
    pub fn hint(self) -> &'static str {
        match self {
            DecodeMode::Cpu => tr!("動画の素材をすべて CPU で読みます。GPU のメモリ (VRAM) を使いません"),
            DecodeMode::Auto => tr!("素材を開くたびに GPU のメモリ (VRAM) の空きを確かめ、合成に使う分を残して足りる間は GPU のデコーダーで、足りなくなったらそれ以降は CPU で読みます。\nVRAM の空きが分からない環境では CPU で読みます"),
            DecodeMode::Gpu => tr!("動画の素材をすべて GPU のデコーダーで読みます。\n8K などの素材が多いと GPU のメモリ (VRAM) が足りなくなり、かえって遅くなることがあります"),
        }
    }

    /// 外に出す名前（MCP・コマンドライン版）
    pub fn as_str(self) -> &'static str {
        match self {
            DecodeMode::Cpu => "cpu",
            DecodeMode::Auto => "auto",
            DecodeMode::Gpu => "gpu",
        }
    }

    pub fn parse(s: &str) -> Option<DecodeMode> {
        DecodeMode::ALL.into_iter().find(|m| m.as_str().eq_ignore_ascii_case(s.trim()))
    }

    /// GPU のデコーダーを使うことがあるか
    pub fn may_use_gpu(self) -> bool {
        self != DecodeMode::Cpu
    }
}

/// GPU のメモリの状態（バイト）
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VramInfo {
    /// GPU の名前
    pub adapter: String,
    /// このプロセスが使ってよい量（OS が決める。ほかのアプリが使うと減る）
    pub budget: u64,
    /// このプロセスが使っている量
    pub usage: u64,
}

impl VramInfo {
    pub fn free(&self) -> u64 {
        self.budget.saturating_sub(self.usage)
    }
}

/// GPU のメモリの状態を調べる。`name_hint` があれば名前がそれに合う GPU（デコーダーを開いた GPU）、なければ合成に使う GPU、それも分からなければ最初の GPU
/// （ソフトウェアの描画の装置は除く）。調べられなければ None
#[cfg(all(windows, not(ltv_legacy)))]
pub fn query(name_hint: Option<&str>) -> Option<VramInfo> {
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, DXGI_QUERY_VIDEO_MEMORY_INFO, IDXGIAdapter1, IDXGIAdapter3, IDXGIFactory1};
    use windows::core::Interface;
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
        let mut cands: Vec<(IDXGIAdapter1, String)> = Vec::new();
        for i in 0.. {
            let Ok(a) = factory.EnumAdapters1(i) else { break };
            let Ok(d) = a.GetDesc1() else { continue };
            if d.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {
                continue;
            }
            let n = d.Description.iter().position(|c| *c == 0).unwrap_or(d.Description.len());
            cands.push((a, String::from_utf16_lossy(&d.Description[..n]).trim().to_string()));
        }
        let render = crate::hw::render_gpu_name();
        let pick = name_hint.or(render.as_deref()).and_then(|h| cands.iter().position(|(_, n)| names_match(n, h))).unwrap_or(0);
        let (a, name) = cands.into_iter().nth(pick)?;
        let a3: IDXGIAdapter3 = a.cast().ok()?;
        let mut info = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
        a3.QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut info).ok()?;
        (info.Budget > 0).then_some(VramInfo { adapter: name, budget: info.Budget, usage: info.CurrentUsage })
    }
}

#[cfg(any(not(windows), ltv_legacy))]
pub fn query(_name_hint: Option<&str>) -> Option<VramInfo> {
    None
}

/// ベンダーと装置の番号が合う GPU の、DXGI の番号（FFmpeg の D3D12VA の装置の指定）
#[cfg(all(windows, not(ltv_legacy)))]
pub fn dxgi_index(vendor: u32, device: u32) -> Option<u32> {
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1};
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
        for i in 0.. {
            let Ok(a) = factory.EnumAdapters1(i) else { break };
            if a.GetDesc1().is_ok_and(|d| d.VendorId == vendor && d.DeviceId == device) {
                return Some(i);
            }
        }
        None
    }
}

#[cfg(any(not(windows), ltv_legacy))]
pub fn dxgi_index(_vendor: u32, _device: u32) -> Option<u32> {
    None
}

/// GPU の名前が同じものを指すか（「NVIDIA GeForce RTX 5090」と「GeForce RTX 5090」など、片方がもう片方を含めば同じ）
fn names_match(a: &str, b: &str) -> bool {
    let (a, b) = (a.to_ascii_lowercase(), b.to_ascii_lowercase());
    !a.is_empty() && !b.is_empty() && (a.contains(&b) || b.contains(&a))
}

/// GPU のデコーダー 1 本が使う GPU のメモリの見込み（バイト）。素材の画素数 × 52 バイト
/// （8K (7680x4320) で約 1.7 GB。2026-12-18 の測定で 1.3〜1.7 GB だった、その上の方に合わせる）。小さくても 64 MB
pub fn decoder_bytes(w: u32, h: u32) -> u64 {
    (w as u64 * h as u64 * 52).max(64 << 20)
}

/// 形式とビット深度の分かっている素材の見込み（バイト。2026-12-23 の測定、docs/HIGH_RES_16K_32K.md の 6.14）。
/// 8K より大きい素材（タイルごとのデコーダーで読む）は、デコーダーの余分な画像を省いている（`hw::lean`）ので 1 画素あたりが小さい:
/// 32768x16384 で HEVC 15.1 GB・AV1 20.7 GB、HEVC の 10 ビットで 24.1 GB。10 ビットは 1.65 倍（8192x4096 の AV1 の 10 ビットで 2.4 GB）
pub fn source_bytes(w: u32, h: u32, codec: &str, deep: bool) -> u64 {
    let px = w as u64 * h as u64;
    let base = match px > 7680 * 4320 {
        true if codec.eq_ignore_ascii_case("av1") => px * 42,
        true => px * 31,
        false => decoder_bytes(w, h),
    };
    // 装置を開くだけで使う分（約 0.3 GB）。8K までの見込みは、1 画素あたりを大きく取った中に入っている
    let fixed = if px > 7680 * 4320 { 300 << 20 } else { 0 };
    fixed + if deep { base / 100 * 165 } else { base }
}

/// タイルの素材の分け方（`DecodePolicy::decide_tiles`）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TileParts {
    /// タイルの数
    pub count: usize,
    /// タイルを組む GPU の画像（合成と共有する画像。`gpu_share`）の分（バイト）。GPU で読むタイルの数によらない
    pub joined: u64,
}

impl TileParts {
    /// `count` 枚のタイルの、`w` x `h` の素材。組んだ画像は、先読みと合成中のもので 4 枚分ほど（置き場の上限は約 3 GB）
    pub fn new(count: usize, w: u32, h: u32, deep: bool) -> TileParts {
        let one = w as u64 * h as u64 * if deep { 6 } else { 3 } / 2;
        TileParts { count, joined: (one * 4).min(3 << 30) }
    }
}

/// 書き出しの合成に残しておく GPU のメモリ（バイト）: GPU で合成するなら、書き出す大きさの途中の画像（色拡張なら 1 画素 16 バイト、
/// ほかは 8 バイト）8 枚分と 512 MB、CPU で合成するなら 512 MB（画面の描画など）。帯に分ける合成（`banded`。大きさは帯と余白の大きさ）では
/// 4 枚分（測ると、合成とエンコーダーを合わせて、素材を開いたあとに増えるのは 3.4 GB まで）
pub fn compose_reserve(w: u32, h: u32, gpu_compose: bool, extended: bool, banded: bool) -> u64 {
    let base = 512u64 << 20;
    if !gpu_compose {
        return base;
    }
    base + w as u64 * h as u64 * if extended { 16 } else { 8 } * if banded { 4 } else { 8 }
}

/// 素材を GPU と CPU のどちらで開くかを決めるもの（書き出し 1 回につき 1 つ。CPU と GPU の合成で共有する）。
/// 決めた結果は素材ごとに記録し、書き出しの結果に出す（`summary`）
pub struct DecodePolicy {
    mode: DecodeMode,
    reserve: u64,
    /// 始めたときのこのプロセスの使用量
    baseline: u64,
    /// GPU で開いて今も開いているデコーダーの見込みの合計（`Lease`）
    committed: AtomicU64,
    /// 素材の ID → デコーダーの見込み（`source_bytes`。分からなければ 4K とみなす）
    sizes: HashMap<String, u64>,
    query: Box<dyn Fn() -> Option<VramInfo> + Send + Sync>,
    /// ファイルの名前 → (GPU で開いた回数, CPU で開いた回数, CPU にした理由)
    log: Mutex<BTreeMap<String, (u32, u32, Option<String>)>>,
    /// 最初に調べた GPU の名前と Budget（結果の表示用）
    first: Mutex<Option<VramInfo>>,
}

/// GPU で開いたデコーダーの見込みの分。デコーダーを閉じると（これを捨てると）見込みから外れる
pub struct Lease {
    policy: Arc<DecodePolicy>,
    bytes: u64,
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.policy.committed.fetch_sub(self.bytes, Ordering::Relaxed);
    }
}

/// 素材を開く前の判断
pub struct Decision {
    /// GPU のデコーダーを試す
    pub try_hw: bool,
    /// GPU で開けたらデコーダーに持たせる（自動のときだけ）
    pub lease: Option<Lease>,
    /// CPU にした理由（自動で GPU にしなかったとき）
    pub reason: Option<String>,
    /// タイルの素材の全部は GPU のメモリに収まらないとき、GPU で読むタイルの数（残りは CPU で読んで GPU の上でつなぐ。0 もある）。
    /// `video::with_gpu_tiles` に渡す。None なら全部
    pub gpu_tiles: Option<usize>,
}

impl DecodePolicy {
    /// `reserve` は合成に残しておく分（`compose_reserve`）、`sizes` は素材の ID → デコーダーの見込み（`source_bytes`）。GPU は `query` で調べる。
    /// `LEMONTEAVIDEO_VRAM_RESERVE_GB` で残しておく分を変える（確かめ用。大きくすると早く CPU に切り替わる）
    pub fn new(mode: DecodeMode, reserve: u64, sizes: HashMap<String, u64>) -> Arc<Self> {
        // GPU で読む部品のない版では、いつも CPU
        let mode = if lemonteavideo_core::edition::GPU { mode } else { DecodeMode::Cpu };
        let reserve = std::env::var("LEMONTEAVIDEO_VRAM_RESERVE_GB").ok().and_then(|v| v.trim().parse::<f64>().ok()).map_or(reserve, |g| (g * (1u64 << 30) as f64) as u64);
        // デコーダーを開いた GPU（経路ごとに最後に装置を作った GPU。まだなければ最初の GPU）
        let hint = || crate::hw::kinds_to_try().into_iter().find_map(crate::hw::gpu_name);
        Self::with_query(mode, reserve, sizes, Box::new(move || query(hint().as_deref())))
    }

    /// GPU のメモリの調べ方を指定して作る（試験用）
    pub fn with_query(mode: DecodeMode, reserve: u64, sizes: HashMap<String, u64>, query: Box<dyn Fn() -> Option<VramInfo> + Send + Sync>) -> Arc<Self> {
        let first = if mode == DecodeMode::Auto { query() } else { None };
        let baseline = first.as_ref().map_or(0, |i| i.usage);
        Arc::new(DecodePolicy { mode, reserve, baseline, committed: AtomicU64::new(0), sizes, query, log: Mutex::new(BTreeMap::new()), first: Mutex::new(first) })
    }

    pub fn mode(&self) -> DecodeMode {
        self.mode
    }

    /// 素材 `media_id`（映像トラックの鍵でもよい）を開く前に、GPU のデコーダーを試すかを決める
    pub fn decide(self: &Arc<Self>, media_id: &str) -> Decision {
        self.decide_tiles(media_id, None)
    }

    /// `decide` の、タイルの素材（`parts`。タイルでなければ None）のもの: 全部のタイルが収まらなければ、収まる枚数だけを GPU で読む。
    /// 1 枚も収まらなくても、タイルを組む画像が収まるなら GPU の上で組む（`gpu_tiles` が 0）
    pub fn decide_tiles(self: &Arc<Self>, media_id: &str, parts: Option<TileParts>) -> Decision {
        match self.mode {
            DecodeMode::Cpu => Decision { try_hw: false, lease: None, reason: None, gpu_tiles: None },
            DecodeMode::Gpu => Decision { try_hw: true, lease: None, reason: None, gpu_tiles: None },
            DecodeMode::Auto => {
                let est = self.sizes.get(lemonteavideo_core::split_video_key(media_id).0).copied().unwrap_or_else(|| decoder_bytes(3840, 2160));
                let Some(info) = (self.query)() else {
                    return Decision { try_hw: false, lease: None, reason: Some(tr!("GPU のメモリ (VRAM) の空きが分からないため").into()), gpu_tiles: None };
                };
                let mut first = self.first.lock().unwrap();
                if first.is_none() {
                    *first = Some(info.clone());
                }
                drop(first);
                let committed = self.committed.load(Ordering::Relaxed);
                // 開いたばかりのデコーダーはまだ使用量に表れていないことがあるので、始めたときの使用量 + 見込みの合計と比べて大きい方
                let used = info.usage.max(self.baseline + committed);
                // 予備: Budget の 5%（ドライバー・ほかの確保の揺れ）
                let margin = info.budget / 20;
                let lease = |bytes| {
                    self.committed.fetch_add(bytes, Ordering::Relaxed);
                    Some(Lease { policy: self.clone(), bytes })
                };
                if used + est + self.reserve + margin <= info.budget {
                    Decision { try_hw: true, lease: lease(est), reason: None, gpu_tiles: None }
                } else {
                    let gb = |b: u64| b as f64 / (1u64 << 30) as f64;
                    let reason = tf!(
                        "VRAM の空きが足りないため (空き {:.1} GB、この素材の見込み {:.1} GB、合成などに残す分 {:.1} GB)",
                        gb(info.budget.saturating_sub(used)),
                        gb(est),
                        gb(self.reserve + margin)
                    );
                    // タイルの一部だけ: 組む画像の分を引いた残りに入る枚数
                    let room = info.budget.saturating_sub(used + self.reserve + margin);
                    if let Some(p) = parts.filter(|p| p.count > 1 && p.joined <= room) {
                        let one = (est.saturating_sub(p.joined) / p.count as u64).max(1);
                        let n = ((room - p.joined) / one).min(p.count as u64 - 1);
                        return Decision { try_hw: true, lease: lease(p.joined + n * one), reason: Some(reason), gpu_tiles: Some(n as usize) };
                    }
                    Decision { try_hw: false, lease: None, reason: Some(reason), gpu_tiles: None }
                }
            }
        }
    }

    /// 開いた結果を記録する（`name` はファイルの名前、`gpu` は GPU のデコーダーで開けたか）
    pub fn record(&self, name: &str, gpu: bool, reason: Option<String>) {
        let mut log = self.log.lock().unwrap();
        let e = log.entry(name.to_string()).or_insert((0, 0, None));
        if gpu {
            e.0 += 1;
        } else {
            e.1 += 1;
            if e.2.is_none() && reason.is_some() {
                if self.mode == DecodeMode::Auto {
                    eprintln!("{name} は CPU でデコードします: {}", reason.as_deref().unwrap_or(""));
                }
                e.2 = reason;
            }
        }
    }

    /// 素材をどちらで読んだかの 1 行（素材を開かなかった・CPU だけの指定なら None）。
    /// 例:「デコード: GPU 2 本 (a.mov、b.mov)・CPU 1 本 (c.mov: VRAM の空きが足りないため ...)」
    pub fn summary(&self) -> Option<String> {
        let log = self.log.lock().unwrap();
        if log.is_empty() || self.mode == DecodeMode::Cpu {
            return None;
        }
        let list = |v: &[String]| {
            let mut s = v.iter().take(6).cloned().collect::<Vec<_>>().join(tr!("、"));
            if v.len() > 6 {
                s.push_str(&tf!(" ほか {} 本", v.len() - 6));
            }
            s
        };
        let gpu: Vec<String> = log.iter().filter(|(_, e)| e.0 > 0).map(|(n, _)| n.clone()).collect();
        let cpu: Vec<String> = log.iter().filter(|(_, e)| e.1 > 0).map(|(n, _)| n.clone()).collect();
        let mut parts = Vec::new();
        if !gpu.is_empty() {
            let dev = self.first.lock().unwrap().as_ref().map(|i| format!(" ({})", i.adapter)).unwrap_or_default();
            parts.push(tf!("GPU{dev} {} 本 ({})", gpu.len(), list(&gpu)));
        }
        if !cpu.is_empty() {
            // 理由はいちばん多いもの（最初に記録したもの）を 1 つ
            let why = log.values().find_map(|e| e.2.clone()).map(|r| tf!("。CPU にした理由: {r}")).unwrap_or_default();
            parts.push(tf!("CPU {} 本 ({}){why}", cpu.len(), list(&cpu)));
        }
        Some(tf!("デコード ({}): {}", self.mode.short(), parts.join(tr!("・"))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(budget_gb: u64, usage_gb: f64) -> VramInfo {
        VramInfo { adapter: "Test GPU".into(), budget: budget_gb << 30, usage: (usage_gb * (1u64 << 30) as f64) as u64 }
    }

    #[test]
    fn modes_parse_and_labels() {
        for m in DecodeMode::ALL {
            assert_eq!(DecodeMode::parse(m.as_str()), Some(m));
        }
        assert_eq!(DecodeMode::parse("GPU"), Some(DecodeMode::Gpu));
        assert_eq!(DecodeMode::parse("x"), None);
        assert_eq!(DecodeMode::default(), DecodeMode::Auto);
    }

    /// 自動: 見込みが Budget に収まる間は GPU、収まらなくなったら CPU。デコーダーを閉じる（Lease を捨てる）と、また GPU で開ける
    #[test]
    fn auto_opens_gpu_until_budget() {
        // 32 GB、始めの使用量 1 GB。8K の見込みは約 1.6 GB、合成に 4 GB、予備 1.6 GB → 8K は 15 本まで
        let usage = Arc::new(Mutex::new(info(32, 1.0)));
        let u2 = usage.clone();
        let dims: HashMap<String, u64> = [("m8k".to_string(), decoder_bytes(7680, 4320)), ("hd".to_string(), decoder_bytes(1920, 1080))].into();
        let p = DecodePolicy::with_query(DecodeMode::Auto, 4 << 30, dims, Box::new(move || Some(u2.lock().unwrap().clone())));
        let mut leases = Vec::new();
        loop {
            let d = p.decide("m8k");
            if !d.try_hw {
                assert!(d.reason.unwrap().contains("VRAM の空きが足りない"));
                break;
            }
            leases.push(d.lease.unwrap());
            assert!(leases.len() < 100);
        }
        let n = leases.len();
        let est = decoder_bytes(7680, 4320) as f64;
        let room = (32.0 * 0.95 - 1.0 - 4.0) * (1u64 << 30) as f64;
        assert_eq!(n, (room / est).floor() as usize, "8K の本数");
        // 別の映像トラックの鍵も同じ素材の大きさで見込む
        assert!(!p.decide("m8k\u{1f}2").try_hw);
        // 1 本閉じると、また開ける
        leases.pop();
        assert!(p.decide("m8k").try_hw);
        // 実際の使用量が見込みより多い（ほかで使っている）なら、そちらで判断する
        leases.clear();
        *usage.lock().unwrap() = info(32, 30.0);
        assert!(!p.decide("hd").try_hw);
        *usage.lock().unwrap() = info(32, 20.0);
        assert!(p.decide("hd").try_hw);
    }

    /// タイルの素材: 全部が収まれば全部、収まらなければ入る枚数だけを GPU で。組む画像の分もなければ CPU
    #[test]
    fn auto_reads_some_tiles() {
        let est = source_bytes(32768, 16384, "hevc", false);
        let parts = TileParts::new(8, 32768, 16384, false);
        assert_eq!(parts.joined, 3 << 30);
        assert_eq!(TileParts::new(4, 16384, 12288, false).joined, 16384 * 12288 * 6);
        assert_eq!(TileParts::new(4, 16384, 12288, true).joined, 16384 * 12288 * 12);
        // 合成に 1 GB 残す。budget（GB）ごとの (GPU を使うか, GPU で読むタイルの数)
        let one = (est - parts.joined) / 8;
        let run = |gb: u64, used: f64| {
            let p = DecodePolicy::with_query(DecodeMode::Auto, 1 << 30, [("m".to_string(), est)].into(), Box::new(move || Some(info(gb, used))));
            let d = p.decide_tiles("m", Some(parts));
            let got = d.lease.as_ref().map_or(0, |l| l.bytes);
            assert_eq!(p.committed.load(Ordering::Relaxed), got);
            if let Some(n) = d.gpu_tiles {
                assert!(n < 8 && got == parts.joined + n as u64 * one && d.reason.is_some());
                let room = ((gb as f64 * 0.95 - used - 1.0) * (1u64 << 30) as f64) as u64;
                assert!(got <= room && (n == 7 || got + one > room), "{gb} GB: {n} 枚");
            }
            drop(d.lease);
            assert_eq!(p.committed.load(Ordering::Relaxed), 0);
            // タイルと知らせなければ、今までどおり全部か CPU か
            assert_eq!(p.decide("m").try_hw, d.try_hw && d.gpu_tiles.is_none());
            (d.try_hw, d.gpu_tiles)
        };
        assert_eq!(run(32, 12.0), (true, None));
        let (hw, n) = run(24, 12.0);
        assert!(hw && (3..=5).contains(&n.unwrap()), "{n:?}");
        assert_eq!(run(16, 11.0), (true, Some(0)));
        assert_eq!(run(16, 12.0), (false, None));
    }

    /// GPU のメモリが分からなければ CPU。CPU・GPU の指定は空きによらない
    #[test]
    fn unknown_vram_falls_back_to_cpu() {
        let p = DecodePolicy::with_query(DecodeMode::Auto, 0, HashMap::new(), Box::new(|| None));
        let d = p.decide("x");
        assert!(!d.try_hw && d.reason.unwrap().contains("分からない"));
        let full = || Some(info(4, 4.0));
        assert!(DecodePolicy::with_query(DecodeMode::Gpu, 0, HashMap::new(), Box::new(full)).decide("x").try_hw);
        assert!(!DecodePolicy::with_query(DecodeMode::Cpu, 0, HashMap::new(), Box::new(full)).decide("x").try_hw);
    }

    #[test]
    fn summary_lists_files() {
        let p = DecodePolicy::with_query(DecodeMode::Auto, 0, HashMap::new(), Box::new(|| Some(info(8, 1.0))));
        assert_eq!(p.summary(), None);
        p.record("a.mov", true, None);
        p.record("a.mov", true, None);
        p.record("b.mov", false, Some("VRAM の空きが足りないため".into()));
        let s = p.summary().unwrap();
        assert!(s.contains("GPU (Test GPU) 1 本 (a.mov)") && s.contains("CPU 1 本 (b.mov)") && s.contains("足りない"), "{s}");
    }

    #[test]
    fn reserve_and_estimate() {
        assert_eq!(compose_reserve(5760, 4320, false, true, false), 512 << 20);
        assert_eq!(compose_reserve(5760, 4320, true, true, false), (512 << 20) + 5760 * 4320 * 16 * 8);
        assert_eq!(compose_reserve(10240, 10240, true, false, true), (512 << 20) + 10240 * 10240 * 8 * 4);
        // 測った値より大きく、大きすぎない（32768x16384 の HEVC・AV1・HEVC の 10 ビット、8192x4096 の AV1 の 10 ビット）
        for (w, h, codec, deep, real) in [(32768, 16384, "hevc", false, 15.13), (32768, 16384, "av1", false, 20.72), (32768, 16384, "hevc", true, 24.13), (8192, 4096, "av1", true, 2.44)] {
            let est = source_bytes(w, h, codec, deep) as f64 / (1u64 << 30) as f64;
            assert!(est > real * 0.99 && est < real * 1.1, "{w}x{h} {codec} {deep}: 見込み {est:.2} GB / 実際 {real} GB");
        }
        assert_eq!(source_bytes(3840, 2160, "h264", false), decoder_bytes(3840, 2160));
        assert!(decoder_bytes(7680, 4320) > (16u64 << 30) / 10 && decoder_bytes(7680, 4320) < (18u64 << 30) / 10);
        assert_eq!(decoder_bytes(320, 240), 64 << 20);
        assert!(names_match("NVIDIA GeForce RTX 5090", "GeForce RTX 5090") && !names_match("Intel UHD 630", "RTX 5090"));
    }

    /// GPU のデコーダーで開いて読むと、その分がこのプロセスの使用量に表れる（見込みの前提。GPU のデコーダーが使えなければ飛ばす）。
    /// testmedia/cam1.mov は 8K の HEVC
    #[test]
    fn gpu_decoder_shows_in_usage() {
        let clip = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testmedia/cam1.mov");
        let Some(before) = query(None) else { return eprintln!("GPU のメモリを調べられない環境") };
        if !clip.exists() {
            return eprintln!("testmedia がない");
        }
        let Ok(mut d) = crate::video::VideoDecoder::open_hw(&clip, 7680, 4320, crate::video::OutFormat::Yuv420p, false) else { return };
        if !d.is_hw() {
            return eprintln!("GPU のデコーダーで開けない");
        }
        for _ in 0..5 {
            let _ = d.next_frame();
        }
        let after = query(d.hw_kind().and_then(crate::hw::gpu_name).as_deref()).unwrap();
        let grew = after.usage.saturating_sub(before.usage);
        eprintln!("{}: 8K のデコーダー 1 本で {:.2} GB 増えた (見込み {:.2} GB)", d.hw_label(), grew as f64 / 1e9, decoder_bytes(7680, 4320) as f64 / 1e9);
        assert!(grew > 200 << 20, "使用量に表れない: {before:?} → {after:?}");
    }

    /// この PC の GPU のメモリを実際に調べる（GPU がなければ None でよい）
    #[test]
    fn query_this_pc() {
        match query(None) {
            Some(i) => {
                eprintln!("{}: Budget {:.1} GB、使用 {:.2} GB", i.adapter, i.budget as f64 / 1e9, i.usage as f64 / 1e9);
                assert!(i.budget > 0 && i.usage <= i.budget * 2);
            }
            None => eprintln!("GPU のメモリを調べられない環境"),
        }
    }
}
