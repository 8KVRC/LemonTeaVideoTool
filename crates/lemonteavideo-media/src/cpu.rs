//! CPU のトポロジー（ソケット・L3 を共有する範囲・物理コアの種類・SMT）を読み、仕事に使うスレッドの数を決める。
//!
//! 段階:
//! - ソケット（パッケージ）と NUMA ノード、64 論理を超えるときのプロセッサグループ
//! - L3（無ければ最後の段のキャッシュ）を共有する範囲 = `Domain`。AMD の CCD（Zen 2 は CCX）、Intel の LP E コアの島。
//!   同じソケットで L3 が他より大きい Domain は 3D V-Cache 付き
//! - 物理コアの種類: Intel ハイブリッドの P / E / LP E（EfficiencyClass と L3 の島で見分ける）
//! - SMT（Intel の HT・AMD の SMT）: 1 つの物理コアの論理プロセッサが 2 つ
//!
//! 「前面の計算」（合成・プレビューのデコード・文字起こし）に載せる候補のコアの集合（`foreground`）を決める。
//! 仕事の種類（`Work`）ごとに CPU Sets で載せ先を選べる（`enter`・`place_thread`・`place_child`）。今は既定で載せ分けをしない
//! （`PLACEMENT_DEFAULT` の測りの記録を参照）。スレッドの数（CPU デコード・フィルタのグラフ・文字起こし）は下の既定で、
//! 環境変数で変えて測れる。
//!
//! 新しくスレッドを作るときは、作る側の `current_work` を渡して最初に `place_as` する（先読み・並列の処理）か、仕事の種類が
//! 決まっていれば `place_thread`・`enter` を呼ぶ。FFmpeg が中で作るスレッドは `with_new_threads_placed` で囲む。
use std::sync::OnceLock;

#[cfg(windows)]
fn memory() -> Option<windows_sys::Win32::System::SystemInformation::MEMORYSTATUSEX> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    // SAFETY: 大きさを入れた構造体に書いてもらうだけ
    unsafe {
        let mut m: MEMORYSTATUSEX = std::mem::zeroed();
        m.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
        (GlobalMemoryStatusEx(&mut m) != 0).then_some(m)
    }
}

/// 今から取れるメモリ（バイト。ページファイルも入れた、これから確保できる量。32 ビットの版では、このアプリの 2〜4 GB の範囲の残りまで）
pub fn free_commit() -> Option<u64> {
    #[cfg(windows)]
    return memory().map(|m| m.ullAvailPageFile.min(m.ullAvailVirtual));
    // 空いている分（すぐに空けられるキャッシュも入る）と、スワップの空き
    #[cfg(target_os = "linux")]
    {
        let s = std::fs::read_to_string("/proc/meminfo").ok()?;
        let kb = |k: &str| s.lines().find_map(|l| l.strip_prefix(k)?.trim().split(' ').next()?.parse::<u64>().ok());
        Some((kb("MemAvailable:")? + kb("SwapFree:").unwrap_or(0)) * 1024)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    None
}

/// この PC に載っているメモリ（バイト）
pub fn total_memory() -> Option<u64> {
    #[cfg(windows)]
    return memory().map(|m| m.ullTotalPhys);
    #[cfg(unix)]
    {
        // SAFETY: 設定を読むだけ
        let get = |n| u64::try_from(unsafe { libc::sysconf(n) }).ok().filter(|v| *v > 0);
        Some(get(libc::_SC_PHYS_PAGES)? * get(libc::_SC_PAGESIZE)?)
    }
}

/// 物理コアの種類
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CoreKind {
    /// 種類の区別がない CPU（全部同じ）
    Uniform,
    /// 速いコア（Intel の P コア。EfficiencyClass が一番高い）
    Performance,
    /// 効率のコア（Intel の E コア）
    Efficient,
    /// 低電力の効率のコア（Intel の LP E コア。P / E と L3 を共有しない島にある）
    LowPowerEfficient,
}

impl CoreKind {
    pub fn label(self) -> &'static str {
        match self {
            CoreKind::Uniform => "コア",
            CoreKind::Performance => "P コア",
            CoreKind::Efficient => "E コア",
            CoreKind::LowPowerEfficient => "LP E コア",
        }
    }
}

/// 論理プロセッサ（グループと、グループの中の番号）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Logical {
    pub group: u16,
    pub number: u8,
    /// CPU Set の ID（CPU Sets で載せ先を選ぶときに使う。読めなければ None）
    pub cpu_set_id: Option<u32>,
}

/// 物理コア
#[derive(Clone, Debug)]
pub struct Core {
    pub kind: CoreKind,
    pub efficiency_class: u8,
    /// 1 つ目が「物理の 1 本目」、2 つ目以降が SMT の相方
    pub logical: Vec<Logical>,
    pub package: usize,
    pub numa: u32,
    pub domain: usize,
}

/// L3（無ければ最後の段のキャッシュ）を共有する範囲
#[derive(Clone, Debug)]
pub struct Domain {
    pub package: usize,
    /// キャッシュの段（3 = L3）と大きさ（KB）
    pub cache_level: u8,
    pub cache_kb: u32,
    /// 同じソケットの他の Domain より L3 が大きい（3D V-Cache）
    pub vcache: bool,
    /// 他より下の段のキャッシュしかない島（LP E コア）
    pub low_power: bool,
    pub cores: Vec<usize>,
}

#[derive(Clone, Debug, Default)]
pub struct Topology {
    pub packages: usize,
    pub numa_nodes: usize,
    pub groups: usize,
    pub cores: Vec<Core>,
    pub domains: Vec<Domain>,
}

impl Topology {
    /// この PC のトポロジー（1 回だけ読む）
    pub fn get() -> &'static Topology {
        static T: OnceLock<Topology> = OnceLock::new();
        T.get_or_init(|| read().unwrap_or_else(|| Topology::fallback(std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4))))
    }

    /// 読めないとき: 1 つの Domain に、SMT なしのコアが n 個
    pub fn fallback(n: usize) -> Topology {
        let cores = (0..n.max(1))
            .map(|i| Core { kind: CoreKind::Uniform, efficiency_class: 0, logical: vec![Logical { group: (i / 64) as u16, number: (i % 64) as u8, cpu_set_id: None }], package: 0, numa: 0, domain: 0 })
            .collect::<Vec<_>>();
        let domains = vec![Domain { package: 0, cache_level: 0, cache_kb: 0, vcache: false, low_power: false, cores: (0..cores.len()).collect() }];
        Topology { packages: 1, numa_nodes: 1, groups: n.max(1).div_ceil(64), cores, domains }
    }

    pub fn logical_count(&self) -> usize {
        self.cores.iter().map(|c| c.logical.len()).sum()
    }

    pub fn hybrid(&self) -> bool {
        self.cores.iter().any(|c| c.kind != CoreKind::Uniform)
    }

    pub fn smt(&self) -> bool {
        self.cores.iter().any(|c| c.logical.len() > 1)
    }

    /// 前面の計算（合成・プレビューのデコード・文字起こし）に使う物理コア（`cores` の番号）。
    /// - 最初のソケット（NUMA ノード）の中だけ（メモリの近さ）
    /// - ハイブリッドなら P コア
    /// - Domain が複数なら: V-Cache の Domain があればそれ、無ければ最初の Domain（AMD の CCD0）
    pub fn foreground(&self) -> Vec<usize> {
        let first_pkg = self.cores.first().map(|c| c.package).unwrap_or(0);
        let mut cs: Vec<usize> = (0..self.cores.len()).filter(|&i| self.cores[i].package == first_pkg).collect();
        if self.hybrid() {
            let p: Vec<usize> = cs.iter().copied().filter(|&i| self.cores[i].kind == CoreKind::Performance).collect();
            if !p.is_empty() {
                return p;
            }
        }
        let doms: Vec<usize> = {
            let mut d: Vec<usize> = cs.iter().map(|&i| self.cores[i].domain).collect();
            d.dedup();
            d.sort();
            d.dedup();
            d.into_iter().filter(|&d| !self.domains[d].low_power).collect()
        };
        if doms.len() > 1 {
            let pick = doms.iter().copied().find(|&d| self.domains[d].vcache).unwrap_or(doms[0]);
            cs.retain(|&i| self.cores[i].domain == pick);
        }
        cs
    }

    /// 前面の集合の、物理コアの数と論理プロセッサの数
    pub fn foreground_counts(&self) -> (usize, usize) {
        let f = self.foreground();
        (f.len().max(1), f.iter().map(|&i| self.cores[i].logical.len()).sum::<usize>().max(1))
    }

    /// 人が読むための要約（`hw_check` で表示する）
    pub fn describe(&self) -> String {
        use std::fmt::Write;
        let mut s = String::new();
        let phys = self.cores.len();
        let _ = writeln!(s, "ソケット {} / NUMA ノード {} / プロセッサグループ {} / 物理コア {phys} / 論理プロセッサ {} / SMT {}", self.packages, self.numa_nodes, self.groups, self.logical_count(), if self.smt() { "あり" } else { "なし" });
        for (di, d) in self.domains.iter().enumerate() {
            let mut kinds: Vec<(CoreKind, usize, usize)> = Vec::new();
            for &c in &d.cores {
                let c = &self.cores[c];
                match kinds.iter_mut().find(|k| k.0 == c.kind) {
                    Some(k) => {
                        k.1 += 1;
                        k.2 += c.logical.len();
                    }
                    None => kinds.push((c.kind, 1, c.logical.len())),
                }
            }
            let ks = kinds.iter().map(|(k, n, l)| format!("{} {n} (論理 {l})", k.label())).collect::<Vec<_>>().join(" + ");
            let mut marks = Vec::new();
            if d.vcache {
                marks.push("V-Cache");
            }
            if d.low_power {
                marks.push("低電力の島");
            }
            let cache = if d.cache_kb == 0 { "キャッシュ不明".to_string() } else if d.cache_kb >= 1024 { format!("L{} {} MB", d.cache_level, d.cache_kb / 1024) } else { format!("L{} {} KB", d.cache_level, d.cache_kb) };
            let marks = if marks.is_empty() { String::new() } else { format!(" [{}]", marks.join(", ")) };
            let lps = d.cores.iter().flat_map(|&c| self.cores[c].logical.iter()).map(|l| if self.groups > 1 { format!("{}:{}", l.group, l.number) } else { l.number.to_string() }).collect::<Vec<_>>();
            let _ = writeln!(s, "  範囲 {di} (ソケット {}): {cache}{marks} / {ks} / 論理 {}", d.package, compact(&lps));
        }
        let (p, l) = self.foreground_counts();
        let f = self.foreground();
        let fk = f.first().map(|&i| self.cores[i].kind.label()).unwrap_or("コア");
        let _ = writeln!(s, "前面の計算の候補: {fk} {p} 個 (論理 {l})");
        let compose = compose_threads().map(|n| n.to_string()).unwrap_or_else(|| format!("{} (全部)", self.logical_count()));
        let decode = match decode_threads() {
            0 => format!("{} (自動)", (self.logical_count() + 1).min(16)),
            n => n.to_string(),
        };
        let bg = self.set_ids(Work::Background).map(|v| format!("論理 {} 個", v.len())).unwrap_or_else(|| "分けられない".into());
        let _ = writeln!(s, "載せ分け: {} (設定 {SETTING_KEY}・環境変数 LEMONTEAVIDEO_CPU_POLICY) / 裏の仕事の候補 (前面の候補の外): {bg}", if placement_on() { "する" } else { "しない" });
        let filter = match filter_threads() {
            0 => format!("{} (自動)", self.logical_count() + 1),
            n => n.to_string(),
        };
        let _ = writeln!(s, "スレッドの数: 合成 {compose} 本 / CPU デコード 1 本あたり {decode} 本 / フィルタのグラフ 1 つあたり {filter} 本 / 文字起こし {} 本", transcribe_threads());
        s
    }
}

/// "0,1,2,3,8" → "0-3,8"（数字だけのとき）
fn compact(v: &[String]) -> String {
    let nums: Option<Vec<u32>> = v.iter().map(|s| s.parse().ok()).collect();
    let Some(n) = nums else { return v.join(",") };
    let mut out: Vec<String> = Vec::new();
    let mut i = 0;
    while i < n.len() {
        let mut j = i;
        while j + 1 < n.len() && n[j + 1] == n[j] + 1 {
            j += 1;
        }
        out.push(if j > i { format!("{}-{}", n[i], n[j]) } else { n[i].to_string() });
        i = j + 1;
    }
    out.join(",")
}

/// 環境変数の数（`0` も受け付ける）
fn env_count(name: &str) -> Option<usize> {
    std::env::var(name).ok()?.trim().parse().ok()
}

// スレッドの数の既定（i9-14900K、P 8 + E 16、論理 32 で測った結果）:
// - 合成: P コアの物理の数 (8) に絞ると 31 → 22 fps。E コアと HT の相方も使う全部 (32) が一番速い。
//   載せ先を決めない (CPU Sets なし) まま数だけ減らすと、計算の力が減るだけだった（2026-12-11）。rayon の既定のまま
// - CPU デコード: 1 本あたり 8 本（2026-12-16 から。以前は FFmpeg の自動 = 論理数 + 1、最大 16）。8K HEVC 1 本を読む合成で
//   自動 65 fps → 8 本 69.5〜69.9 fps、4 本 62 fps。8K を 4 / 8 層重ねた合成でも 8 本が自動と同じか 5〜8% 速く、
//   プロセスのスレッドは 8 層で 172 → 108 本。フレームスレッドはそれぞれ 1 フレームを持つので、8K ではメモリも減る
// - フィルタのグラフ: 1 つあたり 4 本（2026-12-16 から。以前は自動 = 論理数 + 1）。GPU デコードの縮小・変換と素材の処理
//   （インターレース解除など）のグラフは素材ごとにあり、8 層で 300 本になっていた（→ 60 本台）。4 / 8 層・4K・8K の合成で
//   速さは同じ。1080i の bwdif だけを測ると 1 本 1.02 秒・2 本 0.60・4 本 0.52・8 本 0.54・自動 0.56 秒
// 環境変数は測るための上書き

/// CPU デコードの、デコーダー 1 本あたりのフレームスレッドの既定
const DECODE_THREADS_DEFAULT: usize = 8;

/// 合成（rayon）のスレッドの数。None = rayon の既定（全部の論理プロセッサ）。`LEMONTEAVIDEO_COMPOSE_THREADS` で上書き
pub fn compose_threads() -> Option<usize> {
    env_count("LEMONTEAVIDEO_COMPOSE_THREADS").filter(|&n| n > 0)
}

/// CPU でデコードするとき、デコーダー 1 本あたりのフレームスレッドの数: min(8, 論理数 + 1)。0 = FFmpeg の自動（論理数 + 1、最大 16）。
/// `LEMONTEAVIDEO_DECODE_THREADS` で上書き
pub fn decode_threads() -> usize {
    let most = DECODE_LIMIT.with(|l| l.get());
    env_count("LEMONTEAVIDEO_DECODE_THREADS").unwrap_or_else(|| DECODE_THREADS_DEFAULT.min(Topology::get().logical_count() + 1).min(most))
}

thread_local! {
    /// このスレッドで開くデコーダーの、フレームスレッドの上限（`with_decode_limit`）
    static DECODE_LIMIT: std::cell::Cell<usize> = const { std::cell::Cell::new(usize::MAX) };
}

/// `f` の間にこのスレッドで開くデコーダーのフレームスレッドを `n` 本までにする（マルチカメラのタイルのように、何十本も同時に開くとき。
/// スレッドの数だけ、途中のフレームのメモリも要る）
pub fn with_decode_limit<T>(n: usize, f: impl FnOnce() -> T) -> T {
    let prev = DECODE_LIMIT.with(|l| l.replace(n.max(1)));
    let r = f();
    DECODE_LIMIT.with(|l| l.set(prev));
    r
}

/// 同時に動いてよい数を決めて、何十本ものタイルのデコードが CPU を使い切らないようにする（画面・音声・プレビューの合成に、論理数の
/// 4 分の 1 を残す）。`f` の間だけ 1 つ分を取り、空いていなければ待つ
pub fn with_tile_slot<T>(f: impl FnOnce() -> T) -> T {
    static USED: (std::sync::Mutex<usize>, std::sync::Condvar) = (std::sync::Mutex::new(0), std::sync::Condvar::new());
    struct Slot;
    impl Drop for Slot {
        fn drop(&mut self) {
            *USED.0.lock().unwrap() -= 1;
            USED.1.notify_one();
        }
    }
    let n = Topology::get().logical_count();
    let most = n.saturating_sub((n / 4).max(2)).max(1);
    let mut used = USED.0.lock().unwrap();
    while *used >= most {
        used = USED.1.wait(used).unwrap();
    }
    *used += 1;
    drop(used);
    let _slot = Slot;
    f()
}

/// このスレッドを、画面・音声・プレビューの合成に譲る（何十本ものタイルを読んで CPU を使い切っても、操作と音が止まらないように）
pub fn yield_to_ui() {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL};
        // SAFETY: 今のスレッドの優先度を変えるだけ
        unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL) };
    }
}

/// スレッドの優先度（`set_priority`）。低いほうから
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Priority {
    Low,
    Normal,
    High,
    /// 遅れると音が途切れるもの。待ちが終わったスレッドを Windows が一時的に上げる分（通常 + 数段）よりも上
    Audio,
}

/// このプロセスが使ってよい論理プロセッサの数（タスク マネージャーの「関係の設定」などで絞られていれば、その数）
pub fn allowed_count() -> usize {
    let all = std::thread::available_parallelism().map_or(1, |n| n.get());
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessAffinityMask};
        let (mut mine, mut system) = (0, 0);
        // SAFETY: 今のプロセスのマスクを、上の 2 つに読むだけ
        let ok = unsafe { GetProcessAffinityMask(GetCurrentProcess(), &mut mine, &mut system) } != 0;
        // 論理プロセッサが 64 個を超える PC のマスクは、全部を表さない
        if ok && mine != 0 && all <= usize::BITS as usize {
            return all.min(mine.count_ones() as usize);
        }
    }
    all
}

/// 今のスレッドの ID（`set_priority` に渡す）
pub fn this_thread() -> u32 {
    #[cfg(windows)]
    // SAFETY: 引数のない、失敗しない呼び出し
    return unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() };
    #[cfg(not(windows))]
    0
}

/// 今のスレッドが CPU を使った時間（待っていた時間は入らない。Windows での細かさは約 16 ミリ秒）
pub fn thread_cpu_time() -> Option<std::time::Duration> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::FILETIME;
        use windows_sys::Win32::System::Threading::{GetCurrentThread, GetThreadTimes};
        let mut t = [FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 }; 4];
        let [a, b, k, u] = &mut t;
        // SAFETY: 今のスレッドと、上の 4 つの入れ物を渡すだけ
        let ok = unsafe { GetThreadTimes(GetCurrentThread(), a, b, k, u) } != 0;
        let v = |f: &FILETIME| (f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64;
        ok.then(|| std::time::Duration::from_nanos((v(&t[2]) + v(&t[3])) * 100))
    }
    #[cfg(unix)]
    {
        // SAFETY: t は書き込める timespec
        let t = unsafe {
            let mut t: libc::timespec = std::mem::zeroed();
            (libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut t) == 0).then_some(t)?
        };
        Some(std::time::Duration::new(t.tv_sec as u64, t.tv_nsec as u32))
    }
}

/// このプロセスの、動いているスレッド `tid` の優先度を変える（Windows だけ。ほかの OS では何もしない）
pub fn set_priority(tid: u32, p: Priority) {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::{GetCurrentThread, OpenThread, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL, THREAD_PRIORITY_BELOW_NORMAL, THREAD_PRIORITY_NORMAL, THREAD_PRIORITY_TIME_CRITICAL, THREAD_SET_LIMITED_INFORMATION};
        let v = match p {
            Priority::Low => THREAD_PRIORITY_BELOW_NORMAL,
            Priority::Normal => THREAD_PRIORITY_NORMAL,
            Priority::High => THREAD_PRIORITY_ABOVE_NORMAL,
            Priority::Audio => THREAD_PRIORITY_TIME_CRITICAL,
        };
        // SAFETY: 今のスレッドか、開いたハンドルを使って閉じるだけ
        unsafe {
            if tid == this_thread() {
                SetThreadPriority(GetCurrentThread(), v);
                return;
            }
            let h = OpenThread(THREAD_SET_LIMITED_INFORMATION, 0, tid);
            if !h.is_null() {
                SetThreadPriority(h, v);
                CloseHandle(h);
            }
        }
    }
    #[cfg(not(windows))]
    let _ = (tid, p);
}

/// 今のスレッドを、音を機器に渡すものとして、いちばん優先する（Windows の MMCSS の「Pro Audio」。使えなければ `Priority::Audio`。
/// ほかの OS では何もしない）
pub fn pro_audio() {
    #[cfg(windows)]
    {
        let mut task = 0;
        // SAFETY: 今のスレッドを MMCSS に登録するだけ。登録は、スレッドが終わるときに消える
        let on = unsafe { windows_sys::Win32::System::Threading::AvSetMmThreadCharacteristicsW(windows_sys::core::w!("Pro Audio"), &mut task) };
        if on.is_null() {
            set_priority(this_thread(), Priority::Audio);
        }
    }
}

/// FFmpeg のフィルタのグラフ 1 つが使うスレッドの数（`AVFilterGraph::nb_threads`。0 = FFmpeg の自動 = 論理数 + 1）。
/// `LEMONTEAVIDEO_FILTER_THREADS` で上書き
pub fn filter_threads() -> usize {
    env_count("LEMONTEAVIDEO_FILTER_THREADS").unwrap_or(FILTER_THREADS_DEFAULT)
}

const FILTER_THREADS_DEFAULT: usize = 4;

/// 大きな絵 1 枚の色の変換（`exact_rgb`）を分けるスレッドの数: 論理数の半分（4〜12）。CPU での合成の途中で待つ所なので、
/// 層の数だけグラフのある `filter_threads` より多くする。`LEMONTEAVIDEO_FILTER_THREADS` で上書き
pub fn convert_threads() -> usize {
    env_count("LEMONTEAVIDEO_FILTER_THREADS").unwrap_or_else(|| (Topology::get().logical_count() / 2).clamp(FILTER_THREADS_DEFAULT, 12))
}

/// グラフのスレッドの数を決める（フィルタを足す前に呼ぶ。スレッドは最初のフィルタを足したときに作られる）
pub fn set_graph_threads(g: &mut ffmpeg_next::filter::Graph, n: usize) {
    unsafe { (*g.as_mut_ptr()).nb_threads = n.min(i32::MAX as usize) as i32 };
}

/// 文字起こし（whisper）のスレッドの数: min(論理数, 8)。`LEMONTEAVIDEO_TRANSCRIBE_THREADS` で上書き
pub fn transcribe_threads() -> usize {
    env_count("LEMONTEAVIDEO_TRANSCRIBE_THREADS").filter(|&n| n > 0).unwrap_or_else(|| Topology::get().logical_count().min(8))
}

/// 仕事の種類（載せ先を決めるため）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Work {
    /// 前面の計算（合成・プレビューのデコード）。候補の集合（`Topology::foreground`）
    Foreground,
    /// 裏の仕事（波形の解析・プロキシの作成）。前面の候補の外（ハイブリッドの E / LP E コア、2 CCD のもう片方、2 つ目以降のソケット）
    Background,
}

/// 載せ分けをするか。順に: 環境変数 `LEMONTEAVIDEO_CPU_POLICY`（`auto` = する、`off` = しない）→ 設定ファイルの
/// `cpu_placement`（true / false、全機能共通）→ 既定 `PLACEMENT_DEFAULT`。起動して最初に聞かれたときに決まる（変えたら起動し直す）
pub fn placement_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| match std::env::var("LEMONTEAVIDEO_CPU_POLICY") {
        Ok(v) if v.eq_ignore_ascii_case("off") => false,
        Ok(v) if v.eq_ignore_ascii_case("auto") => true,
        _ => crate::ffmpeg_exe::read_setting(SETTING_KEY).and_then(|v| v.as_bool()).unwrap_or(PLACEMENT_DEFAULT),
    })
}

/// 設定ファイルの項目の名前（環境設定の画面から書く）
pub const SETTING_KEY: &str = "cpu_placement";

thread_local! {
    /// このスレッドが載っている仕事の種類（`enter`・`place_thread` で決めたもの）
    static CURRENT: std::cell::Cell<Option<Work>> = const { std::cell::Cell::new(None) };
}

/// このスレッドの仕事の種類（決めていなければ None）。載せ分けをしないときも None
pub fn current_work() -> Option<Work> {
    CURRENT.with(|c| c.get())
}

/// 今のスレッドの載せ先を、新しく作るスレッドに引き継ぐための値（`Option<Work>` を数にしたもの。0 = 指定なし）。
/// プラグイン（OpenFX の並列の関数・LTV のホストの関数）が作るスレッドに渡す（`lemonteavideo_plugin::threads`）
pub fn work_token() -> u64 {
    match current_work() {
        None => 0,
        Some(Work::Foreground) => 1,
        Some(Work::Background) => 2,
    }
}

/// `work_token` の値の載せ先に、今のスレッドを載せる（0 なら何もしない）
pub fn enter_token(token: u64) {
    place_as(match token {
        1 => Some(Work::Foreground),
        2 => Some(Work::Background),
        _ => None,
    });
}

/// `work_token` の載せ先で並列に処理するときのスレッドの数（その集合の論理プロセッサの数。指定なしなら全部）
pub fn token_threads(token: u64) -> usize {
    let w = match token {
        1 => Work::Foreground,
        2 => Work::Background,
        _ => return Topology::get().logical_count(),
    };
    ids_for(w).map(|v| v.len()).unwrap_or_else(|| Topology::get().logical_count()).max(1)
}

/// `w` が Some ならそこに載せる（新しく作ったスレッドの最初で、作った側の `current_work` を渡す）
pub fn place_as(w: Option<Work>) {
    if let Some(w) = w {
        place_thread(w);
    }
}

/// `place_thread` を、このスレッドで 1 回だけ試す（音声の出力のコールバックなど、何度も呼ばれる所の最初で呼ぶ。
/// 2 回目からは何もしないので軽い）
pub fn place_thread_once(w: Work) {
    thread_local! {
        static TRIED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }
    if !TRIED.with(|t| t.replace(true)) {
        place_thread(w);
    }
}

/// FFmpeg（libavcodec）がプロセスの中に自分で作るスレッド（CPU デコードのフレームスレッド）を、作った呼び出し元の
/// スレッドと同じ集合に載せるための印。`f` の前後でこのプロセスのスレッドの一覧を比べ、増えたものを載せる。
/// 呼び出し元の仕事の種類が決まっていない・載せ分けをしないときは、そのまま `f` を呼ぶ
pub fn with_new_threads_placed<T>(f: impl FnOnce() -> T) -> T {
    let Some(w) = current_work() else { return f() };
    let Some(ids) = ids_for(w) else { return f() };
    let before = thread_ids();
    let r = f();
    #[cfg(windows)]
    for t in thread_ids() {
        if !before.contains(&t) {
            set_other_thread(t, &ids);
        }
    }
    #[cfg(not(windows))]
    let _ = (before, ids);
    r
}

/// 載せ分けの既定: しない。i9-14900K（L3 が 1 つ）で測ると（STATUS の 2026-12-11・12-16）、
/// 裏の重い仕事を E コアに載せると前面の合成は 7〜12% ほど速くなるが、裏は半分以下の速さになり、
/// 合成を P コアだけに載せると遅くなり、GPU でのプロキシ作成は載せても載せなくても合成への影響がほぼなかった。
/// 裏の仕事がないときは、プレビュー（素材のデコード）が P コアに絞られるぶん 1〜27% 遅い（8K を 4 / 8 層で大きい）。
/// L3 が分かれている AMD の 2 CCD では違う結果になりうるので、テストキットで測ってから決める
const PLACEMENT_DEFAULT: bool = false;

impl Topology {
    /// 仕事の種類ごとの CPU Set の ID。None = 分けられない（全部が同じ種類・1 つの範囲）か、ID が読めない
    pub fn set_ids(&self, w: Work) -> Option<Vec<u32>> {
        let fg = self.foreground();
        let cores: Vec<usize> = match w {
            Work::Foreground => fg,
            Work::Background => (0..self.cores.len()).filter(|i| !fg.contains(i)).collect(),
        };
        if cores.is_empty() || cores.len() == self.cores.len() {
            return None;
        }
        cores.iter().flat_map(|&c| self.cores[c].logical.iter().map(|l| l.cpu_set_id)).collect()
    }
}

/// 載せ先の ID（載せ分けをしないなら None）
fn ids_for(w: Work) -> Option<Vec<u32>> {
    if !placement_on() {
        return None;
    }
    Topology::get().set_ids(w)
}

/// 今のスレッドを `w` の集合に載せる。戻り値を捨てると元（集合の指定なし）に戻る
#[must_use]
pub fn enter(w: Work) -> ThreadPlacement {
    let prev = current_work();
    let set = ids_for(w).map(|ids| set_thread(&ids)).unwrap_or(false);
    if set {
        CURRENT.with(|c| c.set(Some(w)));
    }
    ThreadPlacement { set, prev }
}

/// `enter` の戻り値。捨てると今のスレッドの集合を前の状態に戻す
pub struct ThreadPlacement {
    set: bool,
    prev: Option<Work>,
}

impl Drop for ThreadPlacement {
    fn drop(&mut self) {
        if self.set {
            match self.prev.and_then(ids_for) {
                Some(ids) => set_thread(&ids),
                None => set_thread(&[]),
            };
            CURRENT.with(|c| c.set(self.prev));
        }
    }
}

/// 今のスレッドを `w` の集合に載せたままにする（スレッドを作ったところで使う。rayon のプール・プレビューの合成など）
pub fn place_thread(w: Work) {
    if let Some(ids) = ids_for(w) {
        if set_thread(&ids) {
            CURRENT.with(|c| c.set(Some(w)));
        }
    }
}

/// 子プロセス（ffmpeg.exe）の既定の集合を `w` にする。起動の直後に呼ぶ（その前に作られたスレッドも、自分で指定していなければ従う）
pub fn place_child(child: &std::process::Child, w: Work) {
    #[cfg(windows)]
    if let Some(ids) = ids_for(w) {
        use std::os::windows::io::AsRawHandle;
        set_process(child.as_raw_handle(), &ids);
    }
    #[cfg(not(windows))]
    let _ = (child, w);
}

/// このプロセスの既定の集合を、環境変数 `LEMONTEAVIDEO_BENCH_CPUS`（foreground / background）に合わせる（ベンチで裏の仕事の代わりにするため）
pub fn place_this_process_from_env() -> Option<Work> {
    let w = match std::env::var("LEMONTEAVIDEO_BENCH_CPUS").ok()?.to_ascii_lowercase().as_str() {
        "foreground" => Work::Foreground,
        "background" => Work::Background,
        _ => return None,
    };
    #[cfg(windows)]
    {
        let ids = Topology::get().set_ids(w)?;
        set_process(unsafe { windows_sys::Win32::System::Threading::GetCurrentProcess() }, &ids);
    }
    Some(w)
}

#[cfg(windows)]
fn set_thread(ids: &[u32]) -> bool {
    use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadSelectedCpuSets};
    unsafe { SetThreadSelectedCpuSets(GetCurrentThread(), if ids.is_empty() { std::ptr::null() } else { ids.as_ptr() }, ids.len() as u32) != 0 }
}

/// このプロセスのスレッドの ID の一覧
#[cfg(windows)]
fn thread_ids() -> Vec<u32> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next};
    let pid = std::process::id();
    let mut v = Vec::new();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
        if snap == INVALID_HANDLE_VALUE {
            return v;
        }
        let mut e = THREADENTRY32 { dwSize: std::mem::size_of::<THREADENTRY32>() as u32, ..Default::default() };
        let mut ok = Thread32First(snap, &mut e) != 0;
        while ok {
            if e.th32OwnerProcessID == pid {
                v.push(e.th32ThreadID);
            }
            ok = Thread32Next(snap, &mut e) != 0;
        }
        CloseHandle(snap);
    }
    v
}

#[cfg(not(windows))]
fn thread_ids() -> Vec<u32> {
    Vec::new()
}

/// このプロセスのスレッドの数（測るため。Windows 以外は 0）
pub fn thread_count() -> usize {
    thread_ids().len()
}

/// このプロセスのスレッドを、載っている集合ごとに数えたもの（`census`。載せ分けが効いているかを確かめるため）
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Census {
    /// 前面の候補の集合を選んでいる
    pub foreground: usize,
    /// 裏の仕事の集合を選んでいる
    pub background: usize,
    /// 集合を選んでいない（プロセスの既定に従う）
    pub unplaced: usize,
    /// ほかの集合（読めなかったものも）
    pub other: usize,
}

/// このプロセスのスレッドを、選んでいる CPU Set ごとに数える（Windows 以外は全部 0）
pub fn census() -> Census {
    #[cfg_attr(not(windows), allow(unused_mut))]
    let mut c = Census::default();
    #[cfg(windows)]
    {
        let t = Topology::get();
        let mut fg = t.set_ids(Work::Foreground).unwrap_or_default();
        let mut bg = t.set_ids(Work::Background).unwrap_or_default();
        fg.sort_unstable();
        bg.sort_unstable();
        for tid in thread_ids() {
            match thread_selected(tid) {
                Some(v) if v.is_empty() => c.unplaced += 1,
                Some(v) if !fg.is_empty() && v == fg => c.foreground += 1,
                Some(v) if !bg.is_empty() && v == bg => c.background += 1,
                _ => c.other += 1,
            }
        }
    }
    c
}

/// ほかのスレッドが選んでいる CPU Set の ID（並べたもの。空 = 選んでいない。読めなければ None）
#[cfg(windows)]
fn thread_selected(tid: u32) -> Option<Vec<u32>> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{GetThreadSelectedCpuSets, OpenThread, THREAD_QUERY_LIMITED_INFORMATION};
    unsafe {
        let h = OpenThread(THREAD_QUERY_LIMITED_INFORMATION, 0, tid);
        if h.is_null() {
            return None;
        }
        let mut v = vec![0u32; 256];
        let mut n = 0u32;
        let mut ok = GetThreadSelectedCpuSets(h, v.as_mut_ptr(), v.len() as u32, &mut n) != 0;
        if !ok && n as usize > v.len() {
            v.resize(n as usize, 0);
            ok = GetThreadSelectedCpuSets(h, v.as_mut_ptr(), v.len() as u32, &mut n) != 0;
        }
        CloseHandle(h);
        if !ok {
            return None;
        }
        v.truncate(n as usize);
        v.sort_unstable();
        Some(v)
    }
}

/// ほかのスレッド（ID で）を集合に載せる
#[cfg(windows)]
fn set_other_thread(tid: u32, ids: &[u32]) -> bool {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenThread, SetThreadSelectedCpuSets, THREAD_SET_LIMITED_INFORMATION};
    unsafe {
        let h = OpenThread(THREAD_SET_LIMITED_INFORMATION, 0, tid);
        if h.is_null() {
            return false;
        }
        let ok = SetThreadSelectedCpuSets(h, ids.as_ptr(), ids.len() as u32) != 0;
        CloseHandle(h);
        ok
    }
}

#[cfg(not(windows))]
fn set_thread(_: &[u32]) -> bool {
    false
}

#[cfg(windows)]
fn set_process(h: *mut std::ffi::c_void, ids: &[u32]) -> bool {
    unsafe { windows_sys::Win32::System::Threading::SetProcessDefaultCpuSets(h, ids.as_ptr(), ids.len() as u32) != 0 }
}

#[cfg(windows)]
#[allow(non_upper_case_globals)]
fn read() -> Option<Topology> {
    use windows_sys::Win32::System::SystemInformation::*;
    // GetLogicalProcessorInformationEx の結果を全部読む
    let buf = unsafe {
        let mut len = 0u32;
        GetLogicalProcessorInformationEx(RelationAll, std::ptr::null_mut(), &mut len);
        if len == 0 {
            return None;
        }
        let mut buf = vec![0u64; (len as usize).div_ceil(8)];
        if GetLogicalProcessorInformationEx(RelationAll, buf.as_mut_ptr().cast(), &mut len) == 0 {
            return None;
        }
        buf
    };
    let bytes = unsafe { std::slice::from_raw_parts(buf.as_ptr().cast::<u8>(), buf.len() * 8) };
    // 各段の集まり（グループごとのマスクの並び）
    type Masks = Vec<(u16, usize)>;
    let masks_of = |p: *const GROUP_AFFINITY, n: u16| -> Masks { (0..n.max(1) as usize).map(|i| unsafe { let g = &*p.add(i); (g.Group, g.Mask) }).collect() };
    let mut cores: Vec<(u8, bool, Masks)> = Vec::new();
    let mut pkgs: Vec<Masks> = Vec::new();
    let mut numas: Vec<(u32, Masks)> = Vec::new();
    let mut caches: Vec<(u8, u32, Masks)> = Vec::new();
    let mut groups = 1usize;
    let mut off = 0usize;
    while off + 8 <= bytes.len() {
        let e = unsafe { &*(bytes.as_ptr().add(off) as *const SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX) };
        if e.Size == 0 {
            break;
        }
        unsafe {
            match e.Relationship {
                RelationProcessorCore => {
                    let p = &e.Anonymous.Processor;
                    cores.push((p.EfficiencyClass, p.Flags & 1 != 0, masks_of(p.GroupMask.as_ptr(), p.GroupCount)));
                }
                RelationProcessorPackage => {
                    let p = &e.Anonymous.Processor;
                    pkgs.push(masks_of(p.GroupMask.as_ptr(), p.GroupCount));
                }
                RelationNumaNode | RelationNumaNodeEx => {
                    let n = &e.Anonymous.NumaNode;
                    if !numas.iter().any(|x| x.0 == n.NodeNumber) {
                        numas.push((n.NodeNumber, masks_of(n.Anonymous.GroupMasks.as_ptr(), n.GroupCount)));
                    }
                }
                RelationCache => {
                    let c = &e.Anonymous.Cache;
                    if c.Type == CacheUnified || c.Type == CacheData {
                        caches.push((c.Level, c.CacheSize / 1024, masks_of(c.Anonymous.GroupMasks.as_ptr(), c.GroupCount)));
                    }
                }
                RelationGroup => groups = (e.Anonymous.Group.ActiveGroupCount as usize).max(1),
                _ => {}
            }
        }
        off += e.Size as usize;
    }
    if cores.is_empty() {
        return None;
    }
    let contains = |m: &Masks, g: u16, n: u8| m.iter().any(|&(mg, mm)| mg == g && (mm >> n) & 1 == 1);
    // CPU Set の ID（グループと番号から引く）
    let set_ids: Vec<(u16, u8, u32)> = unsafe {
        let mut len = 0u32;
        GetSystemCpuSetInformation(std::ptr::null_mut(), 0, &mut len, std::ptr::null_mut(), 0);
        let mut b = vec![0u64; (len as usize).div_ceil(8)];
        let mut v = Vec::new();
        if len > 0 && GetSystemCpuSetInformation(b.as_mut_ptr().cast(), len, &mut len, std::ptr::null_mut(), 0) != 0 {
            let bb = std::slice::from_raw_parts(b.as_ptr().cast::<u8>(), len as usize);
            let mut o = 0usize;
            while o + 8 <= bb.len() {
                let e = &*(bb.as_ptr().add(o) as *const SYSTEM_CPU_SET_INFORMATION);
                if e.Size == 0 {
                    break;
                }
                if e.Type == CpuSetInformation {
                    let c = &e.Anonymous.CpuSet;
                    v.push((c.Group, c.LogicalProcessorIndex, c.Id));
                }
                o += e.Size as usize;
            }
        }
        v
    };
    // 最後の段のキャッシュ: 段の一番大きいもの（L3）。ある論理プロセッサが L3 を持たなければ、その中で一番上の段
    let max_level = caches.iter().map(|c| c.0).max().unwrap_or(0);
    let mut domain_of_cache: Vec<Option<usize>> = vec![None; caches.len()];
    let mut domains: Vec<Domain> = Vec::new();
    let mut out_cores: Vec<Core> = Vec::new();
    let max_class = cores.iter().map(|c| c.0).max().unwrap_or(0);
    let min_class = cores.iter().map(|c| c.0).min().unwrap_or(0);
    for (class, _smt, m) in &cores {
        let mut logical: Vec<Logical> = Vec::new();
        for &(g, mask) in m {
            for n in 0..usize::BITS as u8 {
                if (mask >> n) & 1 == 1 {
                    logical.push(Logical { group: g, number: n, cpu_set_id: set_ids.iter().find(|s| s.0 == g && s.1 == n).map(|s| s.2) });
                }
            }
        }
        let Some(&first) = logical.first() else { continue };
        let package = pkgs.iter().position(|p| contains(p, first.group, first.number)).unwrap_or(0);
        let numa = numas.iter().find(|n| contains(&n.1, first.group, first.number)).map(|n| n.0).unwrap_or(0);
        // この物理コアを含むキャッシュのうち、一番上の段
        let ci = caches.iter().enumerate().filter(|(_, c)| contains(&c.2, first.group, first.number)).max_by_key(|(_, c)| c.0).map(|(i, _)| i);
        let domain = match ci {
            Some(ci) => *domain_of_cache[ci].get_or_insert_with(|| {
                domains.push(Domain { package, cache_level: caches[ci].0, cache_kb: caches[ci].1, vcache: false, low_power: caches[ci].0 < max_level, cores: Vec::new() });
                domains.len() - 1
            }),
            None => {
                if domains.is_empty() {
                    domains.push(Domain { package, cache_level: 0, cache_kb: 0, vcache: false, low_power: false, cores: Vec::new() });
                }
                0
            }
        };
        domains[domain].cores.push(out_cores.len());
        let kind = if max_class == min_class {
            CoreKind::Uniform
        } else if *class == max_class {
            CoreKind::Performance
        } else if domains[domain].low_power {
            CoreKind::LowPowerEfficient
        } else {
            CoreKind::Efficient
        };
        out_cores.push(Core { kind, efficiency_class: *class, logical, package, numa, domain });
    }
    mark_vcache(&mut domains);
    Some(Topology { packages: pkgs.len().max(1), numa_nodes: numas.len().max(1), groups, cores: out_cores, domains })
}

#[cfg(not(windows))]
fn read() -> Option<Topology> {
    None
}

/// 同じソケットで、最後の段のキャッシュが他の 1.5 倍以上の Domain に V-Cache の印を付ける
fn mark_vcache(domains: &mut [Domain]) {
    for i in 0..domains.len() {
        let d = &domains[i];
        if d.low_power || d.cache_kb == 0 {
            continue;
        }
        let smaller = domains.iter().filter(|o| o.package == d.package && !o.low_power && o.cache_level == d.cache_level && o.cache_kb > 0).map(|o| o.cache_kb).min().unwrap_or(d.cache_kb);
        let v = d.cache_kb as u64 * 2 >= smaller as u64 * 3;
        domains[i].vcache = v;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_memory_and_the_cpu_time_are_read() {
        let all = total_memory().unwrap();
        assert!((1u64 << 30..1 << 50).contains(&all), "{all}");
        if cfg!(any(windows, target_os = "linux")) {
            assert!(free_commit().unwrap() > 1 << 20);
        }
        let a = thread_cpu_time().unwrap();
        let t = std::time::Instant::now();
        let mut x = 1u64;
        // ほかの仕事に CPU を取られている間は進まないので、進むまで
        while thread_cpu_time().unwrap() <= a {
            (0..10_000).for_each(|_| x = std::hint::black_box(x.wrapping_mul(6364136223846793005).wrapping_add(1)));
            assert!(t.elapsed().as_secs() < 30, "CPU の時間が進まない ({x})");
        }
    }

    fn core(kind: CoreKind, smt: bool, domain: usize, n: &mut u8) -> Core {
        let mut l = vec![Logical { group: 0, number: *n, cpu_set_id: None }];
        *n += 1;
        if smt {
            l.push(Logical { group: 0, number: *n, cpu_set_id: None });
            *n += 1;
        }
        Core { kind, efficiency_class: 0, logical: l, package: 0, numa: 0, domain }
    }

    fn dom(kb: u32, cores: std::ops::Range<usize>) -> Domain {
        Domain { package: 0, cache_level: 3, cache_kb: kb, vcache: false, low_power: false, cores: cores.collect() }
    }

    #[test]
    fn hybrid_uses_p_cores() {
        let mut n = 0;
        let mut cores: Vec<Core> = (0..8).map(|_| core(CoreKind::Performance, true, 0, &mut n)).collect();
        cores.extend((0..16).map(|_| core(CoreKind::Efficient, false, 0, &mut n)));
        let t = Topology { packages: 1, numa_nodes: 1, groups: 1, cores, domains: vec![dom(36864, 0..24)] };
        assert_eq!(t.foreground_counts(), (8, 16));
    }

    #[test]
    fn x3d_uses_vcache_ccd() {
        let mut n = 0;
        let cores: Vec<Core> = (0..16).map(|i| core(CoreKind::Uniform, true, if i < 8 { 0 } else { 1 }, &mut n)).collect();
        let mut domains = vec![dom(32 * 1024, 0..8), dom(96 * 1024, 8..16)];
        mark_vcache(&mut domains);
        assert!(!domains[0].vcache && domains[1].vcache);
        let t = Topology { packages: 1, numa_nodes: 1, groups: 1, cores, domains };
        assert_eq!(t.foreground(), (8..16).collect::<Vec<_>>());
    }

    #[test]
    fn two_ccd_without_vcache_uses_first() {
        let mut n = 0;
        let cores: Vec<Core> = (0..16).map(|i| core(CoreKind::Uniform, true, if i < 8 { 0 } else { 1 }, &mut n)).collect();
        let mut domains = vec![dom(32 * 1024, 0..8), dom(32 * 1024, 8..16)];
        mark_vcache(&mut domains);
        let t = Topology { packages: 1, numa_nodes: 1, groups: 1, cores, domains };
        assert_eq!(t.foreground_counts(), (8, 16));
    }

    #[test]
    fn reads_this_pc() {
        let t = Topology::get();
        assert!(t.logical_count() >= 1);
        if t.groups == 1 {
            assert_eq!(Some(t.logical_count()), std::thread::available_parallelism().ok().map(|n| n.get()));
        }
        assert!(!t.foreground().is_empty());
    }

    #[test]
    fn compact_ranges() {
        let v: Vec<String> = [0, 1, 2, 3, 8, 10, 11].iter().map(|n: &i32| n.to_string()).collect();
        assert_eq!(compact(&v), "0-3,8,10-11");
    }
}
