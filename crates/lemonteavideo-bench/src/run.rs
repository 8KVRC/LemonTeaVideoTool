//! 計測。別のスレッドで、テストを順に、それぞれ決まった時間だけ動かす。
//!
//! 時計（`Window`）は計測している間だけ進む。素材を開く・最初の数フレームを作る・エンコーダーを起動する時間（読み込みの待ち）と、
//! 時間が来てから今のフレームを終えるまでの時間は入れない。だから、どの PC でも計測の合計は 6 分になる

use crate::data::{self, Data, Mode, Scene};
use crate::score::{Kind, Outcome};
use anyhow::{Result, bail};
use lemonteavideo_render::compose::Compositor;
use lemonteavideo_render::gpu::{Gpu, GpuCompositor, OutImage, is_gpu_failure};
use lemonteavideo_render::timeline::TimelineView;
use lemonteavideo_render::{ExportSpec, presets};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// 計測している間だけ進む時計
#[derive(Clone, Copy, Debug, Default)]
pub struct Window {
    len: f64,
    acc: f64,
    since: Option<Instant>,
}

impl Window {
    fn new(len: f64) -> Window {
        Window { len, ..Default::default() }
    }

    fn start(&mut self) {
        self.since.get_or_insert_with(Instant::now);
    }

    fn pause(&mut self) {
        self.acc = self.elapsed();
        self.since = None;
    }

    /// 実際に測った時間（最後のフレームの分だけ `len` を超えることがある）
    fn elapsed(&self) -> f64 {
        self.acc + self.since.map_or(0.0, |s| s.elapsed().as_secs_f64())
    }

    fn running(&self) -> bool {
        self.since.is_some()
    }

    fn over(&self) -> bool {
        self.elapsed() >= self.len
    }
}

/// 画面に出すフレーム
#[derive(Clone)]
pub enum Shown {
    Gpu(Arc<OutImage>),
    /// 縮めた RGBA
    Cpu(usize, usize, Arc<Vec<u8>>),
}

#[derive(Clone, Default)]
pub struct Live {
    /// 今のテスト（`Kind::ALL` の番号）
    pub scene: usize,
    /// 終わったテストの時間の合計
    done: f64,
    /// 時計が実際に動いていた時間の合計（自己テストの確認用）
    pub measured: f64,
    win: Window,
    /// 今の値（fps など。まだ出ていなければ 0）
    pub now: f64,
    pub note: String,
    pub frame: Option<Shown>,
    pub serial: u64,
    pub results: Vec<Outcome>,
    pub finished: bool,
}

impl Live {
    /// 計測した時間の合計
    pub fn elapsed(&self) -> f64 {
        self.done + self.win.elapsed().min(self.win.len)
    }

    /// 読み込みの待ち（時計が止まっている）
    pub fn loading(&self) -> bool {
        !self.finished && (!self.win.running() || self.win.over())
    }

    /// 今のテストの進み具合（0〜1）
    pub fn scene_frac(&self) -> f64 {
        if self.win.len > 0.0 { (self.win.elapsed() / self.win.len).min(1.0) } else { 0.0 }
    }
}

pub struct Run {
    pub live: Arc<Mutex<Live>>,
    pub cancel: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl Run {
    /// `scale`: 計測の長さの倍率、`only`: このテストだけ（どちらも自己テスト用）
    pub fn start(data: Data, mode: Mode, gpu: Option<Gpu>, work: PathBuf, scale: f64, only: Option<String>, wake: impl Fn() + Send + Sync + 'static) -> Run {
        let live = Arc::new(Mutex::new(Live::default()));
        let cancel = Arc::new(AtomicBool::new(false));
        let mut w = Worker { data, mode, gpu, work, scale, only, live: live.clone(), cancel: cancel.clone(), wake: Box::new(wake), ffmpeg: lemonteavideo_media::ffmpeg_exe::find() };
        let handle = std::thread::spawn(move || {
            let _awake = crate::pc::Awake::new();
            w.run();
        });
        Run { live, cancel, handle: Some(handle) }
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

struct Worker {
    data: Data,
    mode: Mode,
    gpu: Option<Gpu>,
    work: PathBuf,
    scale: f64,
    only: Option<String>,
    live: Arc<Mutex<Live>>,
    cancel: Arc<AtomicBool>,
    wake: Box<dyn Fn() + Send + Sync>,
    ffmpeg: PathBuf,
}

/// 合成（GPU。使えない・失敗したら CPU。動画編集のプレビューと同じ作り）
/// プロキシで再生するときに合成する大きさ。アプリのプレビューは、プロキシ (640x360) なら幅 1280 までで合成する
/// (editor の main.rs の `cap`)。プロキシの快適さは元の解像度によらない
fn proxy_view(seq: (u32, u32)) -> (u32, u32) {
    let w = seq.0.min(1280);
    (w, (w as u64 * seq.1 as u64 / seq.0.max(1) as u64) as u32 & !1)
}

struct Engine {
    gpu: Option<(Gpu, GpuCompositor)>,
    cpu: Option<Compositor>,
    outs: Vec<Arc<OutImage>>,
    buf: Vec<u8>,
    size: (u32, u32),
    /// タイムラインの幅（`size` がこれより小さいときは、位置・大きさを縮めて合成する）
    seq_w: u32,
    scene: (Arc<lemonteavideo_core::Project>, bool),
    note: String,
    shown_at: Option<Instant>,
}

impl Engine {
    /// `seq` はタイムラインの大きさ。プロキシのときは、アプリのプレビューと同じ幅（1280 まで）で合成する
    fn new(gpu: Option<&Gpu>, s: &Scene, seq: (u32, u32), proxy: bool) -> Engine {
        let size = if proxy { proxy_view(seq) } else { seq };
        let note = if proxy { tr!("プロキシ").to_string() } else { String::new() };
        let mut e = Engine { gpu: None, cpu: None, outs: Vec::new(), buf: Vec::new(), size, seq_w: seq.0, scene: (s.project.clone(), proxy), note, shown_at: None };
        if let Some(g) = gpu {
            match GpuCompositor::new(g.clone(), size.0, size.1, seq.0, true, e.resolver()) {
                Ok(c) => e.gpu = Some((g.clone(), c)),
                Err(err) => eprintln!("{err:#}"),
            }
        }
        if e.gpu.is_none() {
            e.use_cpu();
        }
        e
    }

    fn resolver(&self) -> lemonteavideo_render::compose::Resolver {
        let (p, proxy) = self.scene.clone();
        Box::new(move |id: &str| lemonteavideo_render::media_path(&p, id, proxy))
    }

    fn use_cpu(&mut self) {
        self.gpu = None;
        self.outs.clear();
        let note = &self.note;
        self.note = if note.is_empty() { tr!("CPU で合成").to_string() } else { tf!("{note}、CPU で合成") };
        self.cpu = Some(Compositor::new(self.size.0, self.size.1, self.seq_w, true, self.resolver()));
    }

    /// 1 フレーム作る。戻り値は画面に出すもの（CPU の合成では、写す時間が計測に響かないように 1 秒に 10 回まで）
    fn render(&mut self, view: &TimelineView, t: f64) -> Result<Option<Shown>> {
        let frames = view.frame_at(t);
        let (w, h) = self.size;
        if let Some((g, c)) = &mut self.gpu {
            let out = match self.outs.iter().find(|o| Arc::strong_count(o) == 1) {
                Some(o) => o.clone(),
                None => {
                    let o = Arc::new(OutImage::new(g, w, h));
                    self.outs.push(o.clone());
                    o
                }
            };
            match c.render_to(&frames, &out, true) {
                Ok(()) => return Ok(Some(Shown::Gpu(out))),
                Err(e) if !is_gpu_failure(&e) => return Err(e),
                Err(e) => {
                    eprintln!("{e:#}");
                    self.use_cpu();
                }
            }
        }
        self.cpu.as_mut().unwrap().render_rgba(&frames, &mut self.buf)?;
        if self.shown_at.is_some_and(|s| s.elapsed() < Duration::from_millis(100)) {
            return Ok(None);
        }
        self.shown_at = Some(Instant::now());
        let step = w.div_ceil(1280).max(1) as usize;
        let (dw, dh) = (w as usize / step, h as usize / step);
        let mut small = Vec::with_capacity(dw * dh * 4);
        for y in 0..dh {
            for x in 0..dw {
                let i = (y * step * w as usize + x * step) * 4;
                small.extend_from_slice(&self.buf[i..i + 4]);
            }
        }
        Ok(Some(Shown::Cpu(dw, dh, Arc::new(small))))
    }
}

/// 書き出しの注記: エンコーダーとプリセット。GPU のエンコーダーは画質の段階（P7 など。AMF・QSV はいちばん上ならそのことも）と、
/// NVENC は 2 パス（1 回目もフル解像度）かどうかも（速さが大きく変わるため）
fn describe(enc: &str, preset: &str, args: &[String]) -> String {
    let val = |k: &str| args.iter().position(|a| a == k).and_then(|i| args.get(i + 1)).map(String::as_str);
    let step = match enc.rsplit_once('_') {
        Some((_, "amf")) => val("-quality").map(|v| (v, "high_quality")),
        Some((_, "qsv")) => val("-preset").map(|v| (v, "veryslow")),
        _ => None,
    };
    if let Some((p, top)) = step {
        return if p == top { tf!("{enc} ({preset} プリセット: {p}・最高画質)") } else { tf!("{enc} ({preset} プリセット: {p})") };
    }
    if !enc.ends_with("_nvenc") {
        return tf!("{enc} ({preset} プリセット)");
    }
    let p = val("-preset").unwrap_or("p4").to_uppercase();
    if val("-multipass") == Some("fullres") { tf!("{enc} ({preset} プリセット: {p}・2 パス フルレス)") } else { tf!("{enc} ({preset} プリセット: {p})") }
}

/// 毎回同じ並びの、ばらけた位置（0〜1）
struct Places(u64);

impl Places {
    fn next(&mut self) -> f64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (self.0 >> 40) as f64 / (1u64 << 24) as f64
    }
}

impl Worker {
    fn set(&self, f: impl FnOnce(&mut Live)) {
        f(&mut self.live.lock().unwrap());
        (self.wake)();
    }

    fn stopped(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    fn over(&self) -> bool {
        self.live.lock().unwrap().win.over()
    }

    fn run(&mut self) {
        lemonteavideo_media::cpu::place_thread(lemonteavideo_media::cpu::Work::Foreground);
        self.read_ahead();
        for (i, kind) in Kind::ALL.into_iter().enumerate() {
            if self.stopped() {
                return;
            }
            if self.only.as_ref().is_some_and(|o| *o != format!("{kind:?}")) {
                continue;
            }
            let len = kind.secs() * self.scale;
            crate::stopped::set_now(Some((self.mode, kind)));
            self.set(|l| {
                l.scene = i;
                l.win = Window::new(len);
                l.now = 0.0;
                l.note.clear();
            });
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.scene(kind)));
            let o = match r {
                Ok(Ok((value, note))) => Outcome { kind, value, note },
                Ok(Err(e)) => Outcome { kind, value: 0.0, note: format!("{e:#}") },
                Err(_) => Outcome { kind, value: 0.0, note: tr!("計測が途中で止まりました").to_string() },
            };
            if self.stopped() {
                return;
            }
            // 失敗して早く終わったときも、残りの時間を待って合計を 6 分にする
            self.set(|l| l.win.start());
            while !self.over() && !self.stopped() {
                std::thread::sleep(Duration::from_millis(20));
            }
            self.set(|l| {
                l.done += len;
                l.measured += l.win.elapsed();
                l.win = Window::default();
                l.results.push(o);
            });
        }
        crate::stopped::set_now(None);
        self.set(|l| l.finished = true);
    }

    /// 素材を 1 度読んでおく（ドライブの速さで結果が変わらないように）
    fn read_ahead(&self) {
        let mut buf = vec![0u8; 8 << 20];
        for c in 0..4 {
            for p in [self.data.video(self.mode, c), self.data.proxy(c)] {
                let Ok(mut f) = std::fs::File::open(p) else { continue };
                while !self.stopped() && std::io::Read::read(&mut f, &mut buf).is_ok_and(|n| n > 0) {}
            }
        }
    }

    fn scene(&mut self, kind: Kind) -> Result<(f64, String)> {
        match kind {
            Kind::Playback => self.play(data::playback(&self.data, self.mode)?, kind.proxy()),
            Kind::Multicam => self.play(data::multicam(&self.data, self.mode)?, kind.proxy()),
            Kind::Effects => self.play(data::effects(&self.data, self.mode)?, kind.proxy()),
            Kind::Seek => self.seek(data::playback(&self.data, self.mode)?),
            Kind::ExportGpu => self.export(true),
            Kind::ExportCpu => self.export(false),
            Kind::Proxy => self.proxy(),
            Kind::Audio => self.audio(),
        }
    }

    fn show(&self, s: Option<Shown>, now: f64) {
        self.set(|l| {
            l.now = now;
            if let Some(s) = s {
                l.frame = Some(s);
                l.serial += 1;
            }
        });
    }

    /// 続けて再生（60 fps で待たず、出せるだけ出す）
    fn play(&mut self, s: Scene, proxy: bool) -> Result<(f64, String)> {
        let view = TimelineView::new(&s.project, &s.seq)?;
        let mut e = Engine::new(self.gpu.as_ref(), &s, self.mode.size(), proxy);
        // 準備: どのカメラ・効果も 1 度ずつ作る（デコーダー・パイプラインを開く）
        for t in [0.0, 4.5, 8.5, 12.5, 16.5, 0.0, 1.0 / 60.0] {
            if self.stopped() {
                bail!("cancel");
            }
            let f = e.render(&view, t)?;
            self.show(f, 0.0);
        }
        self.set(|l| {
            l.note = e.note.clone();
            l.win.start();
        });
        let total = (s.len * 60.0) as u64;
        let (mut n, mut recent, mut at) = (0u64, 0u64, Instant::now());
        let mut now = 0.0;
        while !self.over() && !self.stopped() {
            let f = e.render(&view, ((n + 2) % total) as f64 / 60.0)?;
            n += 1;
            recent += 1;
            let d = at.elapsed().as_secs_f64();
            if d >= 0.5 {
                now = recent as f64 / d;
                (recent, at) = (0, Instant::now());
            }
            self.show(f, now);
        }
        let secs = self.live.lock().unwrap().win.elapsed();
        Ok((n as f64 / secs, e.note))
    }

    fn seek(&mut self, s: Scene) -> Result<(f64, String)> {
        let view = TimelineView::new(&s.project, &s.seq)?;
        let mut e = Engine::new(self.gpu.as_ref(), &s, self.mode.size(), false);
        let mut p = Places(20261223);
        for i in 0..8 {
            if self.stopped() {
                bail!("cancel");
            }
            let f = e.render(&view, i as f64 * 5.0)?;
            self.show(f, 0.0);
        }
        self.set(|l| {
            l.note = e.note.clone();
            l.win.start();
        });
        let mut n = 0u32;
        while !self.over() && !self.stopped() {
            let t = (p.next() * s.len * 60.0).floor().min(s.len * 60.0 - 1.0) / 60.0;
            let f = e.render(&view, t)?;
            n += 1;
            let ms = self.live.lock().unwrap().win.elapsed() * 1000.0 / n as f64;
            self.show(f, ms);
        }
        let secs = self.live.lock().unwrap().win.elapsed();
        Ok((secs * 1000.0 / n.max(1) as f64, e.note))
    }

    /// 時間が来るか中止されたら `stop` を立てるスレッドと一緒に `f` を動かす
    fn timed<T>(&self, stop: &Arc<AtomicBool>, f: impl FnOnce() -> T) -> T {
        let done = AtomicBool::new(false);
        std::thread::scope(|sc| {
            sc.spawn(|| {
                while !done.load(Ordering::Relaxed) {
                    if self.cancel.load(Ordering::Relaxed) || self.live.lock().unwrap().win.over() {
                        stop.store(true, Ordering::Relaxed);
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
            });
            // パニックしても見張りを終わらせる
            struct End<'a>(&'a AtomicBool);
            impl Drop for End<'_> {
                fn drop(&mut self) {
                    self.0.store(true, Ordering::Relaxed);
                }
            }
            let _end = End(&done);
            f()
        })
    }

    /// 書き出し。映像は符号化して捨てる（ドライブの速さで結果が変わらないように）
    fn export(&mut self, hw: bool) -> Result<(f64, String)> {
        let s = data::export(&self.data, self.mode)?;
        let (w, h) = self.mode.size();
        let preset = presets::find(if hw { "master" } else { "web" }).unwrap();
        let backend = if hw {
            presets::available(&self.ffmpeg, preset).into_iter().find(|b| matches!(b, presets::Backend::Nvenc | presets::Backend::Amf | presets::Backend::Qsv))
        } else {
            Some(presets::Backend::Cpu)
        };
        // GPU のエンコーダーがなければ CPU で代わりに
        let (preset, backend) = match backend {
            Some(b) => (preset, b),
            None => (presets::find("web").unwrap(), presets::Backend::Cpu),
        };
        let args = presets::build_with(preset, backend, None, None, &[]);
        let (mut args, _) = presets::ensure_encoder(&self.ffmpeg, &args, w, h, "yuv420p");
        let enc = args.iter().position(|a| a == "-c:v").and_then(|i| args.get(i + 1)).cloned().unwrap_or_default();
        let real_hw = ["_nvenc", "_amf", "_qsv"].iter().any(|x| enc.ends_with(x));
        let mut note = describe(&enc, preset.id, &args);
        if hw && !real_hw {
            note = tf!("{note}、この解像度で使える GPU のエンコーダーがないので CPU");
        }
        if let Some(i) = args.iter().position(|a| a == "-movflags") {
            args.drain(i..i + 2);
        }
        args.extend(["-f".into(), "null".into()]);
        let gpu = if self.gpu.is_some() { Gpu::headless().ok() } else { None };
        if gpu.is_none() {
            note = tf!("{note}、CPU で合成");
        }
        self.set(|l| l.note = note.clone());
        let mut frames = 0u64;
        while !self.over() && !self.stopped() {
            let stop = Arc::new(AtomicBool::new(false));
            let spec = ExportSpec {
                timeline_id: s.seq.clone(),
                output: self.work.join("export.mkv"),
                ffmpeg: self.ffmpeg.clone(),
                encoder_args: args.clone(),
                range: None,
                size: None,
                use_proxy: false,
                decode: Default::default(),
                cancel: Some(stop.clone()),
                chroma: None,
                bit_depth: None,
                chapters: false,
                gpu: gpu.clone(),
                frame_rate: None,
                sdr: false,
                alpha: Default::default(),
            };
            let video = tr!("映像");
            let (mut first, mut from, mut last) = (None::<Instant>, None::<u64>, 0u64);
            let r = self.timed(&stop, || {
                lemonteavideo_render::export(&s.project, &spec, |p| {
                    if p.phase != video {
                        return;
                    }
                    let first = *first.get_or_insert_with(Instant::now);
                    let mut l = self.live.lock().unwrap();
                    if from.is_none() {
                        // 準備: エンコーダーの先読みの分がたまるまで待つ（遅い PC では 15 秒まで）
                        if p.frame < 60 && first.elapsed().as_secs() < 15 {
                            return;
                        }
                        from = Some(p.frame);
                        l.win.start();
                    }
                    if l.win.over() {
                        return;
                    }
                    last = p.frame - from.unwrap();
                    let secs = l.win.elapsed();
                    if secs > 0.5 {
                        l.now = (frames + last) as f64 / secs;
                    }
                    if p.frame >= p.total_frames {
                        // 書き出しが先に終わった: 仕上げと次の開始の間は時計を止める
                        l.win.pause();
                    }
                    drop(l);
                    (self.wake)();
                })
            });
            frames += last;
            match r {
                Ok(rep) if !rep.gpu && gpu.is_some() => note = tf!("{note}、CPU で合成"),
                Ok(_) => {}
                Err(_) if stop.load(Ordering::Relaxed) => {}
                Err(e) => return Err(e),
            }
        }
        let secs = self.live.lock().unwrap().win.elapsed().max(0.001);
        let secs = secs.min(self.live.lock().unwrap().win.len);
        Ok((frames as f64 / secs, note))
    }

    fn proxy(&mut self) -> Result<(f64, String)> {
        use lemonteavideo_media::proxy::{Event, ProxySettings, create_many, encoder_slots};
        // プロキシは素材の隣に作られるので、作業用のフォルダに素材を置く（同じドライブならハードリンク、別なら写す）
        let dir = self.work.join("proxy");
        std::fs::create_dir_all(&dir)?;
        let mut files = Vec::new();
        for c in 0..4 {
            let src = self.data.video(self.mode, c);
            let dst = dir.join(src.file_name().unwrap());
            if !dst.exists() && std::fs::hard_link(&src, &dst).is_err() {
                std::fs::copy(&src, &dst)?;
            }
            files.push(dst);
        }
        let slots = encoder_slots(&self.ffmpeg);
        let mut names: Vec<String> = slots.iter().map(|s| s.label()).collect();
        names.dedup();
        let note = names.join(" / ");
        self.set(|l| l.note = note.clone());
        let per = self.data.manifest.duration * 60.0;
        let fails = Mutex::new(None::<String>);
        let base = std::sync::atomic::AtomicU64::new(0);
        let mut done = 0.0f64;
        let mut frames = 0.0f64;
        while !self.over() && !self.stopped() {
            let stop = Arc::new(AtomicBool::new(false));
            let frac = Mutex::new([0.0f64; 4]);
            self.timed(&stop, || {
                let live = &self.live;
                create_many(&self.ffmpeg, &files, &ProxySettings::default(), true, &stop, &|e| {
                    let mut l = live.lock().unwrap();
                    match e {
                        // 準備: 初めの 1 本が進み始めるまで（ドライバーの初回の準備に 10 秒ほどかかる PC がある）は時計を止めておく
                        Event::Progress { item, frac: f } if !l.win.over() => {
                            frac.lock().unwrap()[item] = f;
                            if f > 0.0 && !l.win.running() {
                                base.store((f * per) as u64, Ordering::Relaxed);
                                l.win.start();
                            }
                        }
                        Event::Done { item, result } => match result {
                            Ok(_) => frac.lock().unwrap()[item] = 1.0,
                            Err(e) if !stop.load(Ordering::Relaxed) => *fails.lock().unwrap() = Some(e),
                            Err(_) => {}
                        },
                        _ => {}
                    }
                    let secs = l.win.elapsed();
                    if secs > 0.5 {
                        l.now = (done + frac.lock().unwrap().iter().sum::<f64>() * per - base.load(Ordering::Relaxed) as f64) / secs;
                    }
                });
            });
            frames = done + frac.into_inner().unwrap().iter().sum::<f64>() * per;
            done = frames;
            if let Some(e) = fails.lock().unwrap().take() {
                bail!(e);
            }
        }
        let l = self.live.lock().unwrap();
        Ok(((frames - base.into_inner() as f64) / l.win.elapsed().clamp(0.001, l.win.len.max(0.001)), note))
    }

    /// 前半は波形での同期、後半は 4 本のミックス。値は 2 つの速さ（等速の何倍か）の相乗平均
    fn audio(&mut self) -> Result<(f64, String)> {
        let files: Vec<PathBuf> = (0..4).map(|c| self.data.video(self.mode, c)).collect();
        let secs = self.data.manifest.duration * 4.0;
        let half = Kind::Audio.secs() * self.scale / 2.0;
        lemonteavideo_media::autosync::sync_files(&files, 0)?;
        let s = data::audio(&self.data, self.mode)?;
        let mut m = lemonteavideo_render::mixer::Mixer::<f32>::new(s.project.clone(), &s.seq, 48000, false);
        let ch = m.layout().channels();
        let block = 4800usize;
        let mut buf = vec![0f32; block * ch];
        let blocks = (s.len * 48000.0) as usize / block;
        m.render(0, block, &mut buf)?;
        let time = |w: &Worker| w.live.lock().unwrap().win.elapsed();
        self.set(|l| l.win.start());
        let mut a = 0.0;
        while time(self) < half && !self.stopped() {
            lemonteavideo_media::autosync::sync_files(&files, 0)?;
            a += secs;
            let v = a / time(self);
            self.set(|l| l.now = v);
        }
        let t1 = time(self);
        let sync = a / t1;
        let mut n = 0usize;
        while !self.over() && !self.stopped() {
            m.render(((n % blocks) * block) as i64, block, &mut buf)?;
            n += 1;
            if n % 50 == 0 {
                let v = (sync * (n as f64 * 0.1 * 4.0) / (time(self) - t1)).sqrt();
                self.set(|l| l.now = v);
            }
        }
        let mix = n as f64 * 0.1 * 4.0 / (time(self) - t1).max(0.001);
        Ok(((sync * mix).sqrt(), tf!("同期 {sync:.0} 倍速、ミックス {mix:.0} 倍速")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 時計は計測している間だけ進む
    #[test]
    fn window_counts_only_while_running() {
        let mut w = Window::new(0.05);
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(w.elapsed(), 0.0);
        w.start();
        std::thread::sleep(Duration::from_millis(20));
        w.pause();
        let a = w.elapsed();
        assert!(a >= 0.02 && !w.running());
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(w.elapsed(), a);
        w.start();
        std::thread::sleep(Duration::from_millis(60));
        assert!(w.over());
    }

    /// プロキシの再生は、どの解像度でもアプリのプレビューと同じ大きさ
    #[test]
    fn proxy_is_composited_at_preview_size() {
        assert_eq!(crate::data::Mode::ALL.map(|m| proxy_view(m.size())), [(1280, 720); 4]);
        assert_eq!(proxy_view((640, 360)), (640, 360));
    }

    #[test]
    fn encoder_preset_is_described() {
        let a = presets::build_with(presets::find("master").unwrap(), presets::Backend::Nvenc, None, None, &[]);
        assert_eq!(describe("hevc_nvenc", "master", &a), "hevc_nvenc (master プリセット: P7・2 パス フルレス)");
        assert_eq!(describe("libsvtav1", "web", &[]), "libsvtav1 (web プリセット)");
        let mut a = presets::build_with(presets::find("master").unwrap(), presets::Backend::Amf, None, None, &[]);
        assert_eq!(describe("hevc_amf", "master", &a), "hevc_amf (master プリセット: high_quality・最高画質)");
        // 1 つ下げて書き出したときは、最高とは書かない
        let i = a.iter().position(|x| x == "high_quality").unwrap();
        a[i] = "quality".into();
        assert_eq!(describe("hevc_amf", "master", &a), "hevc_amf (master プリセット: quality)");
        let a = presets::build_with(presets::find("master").unwrap(), presets::Backend::Qsv, None, None, &[]);
        assert_eq!(describe("hevc_qsv", "master", &a), "hevc_qsv (master プリセット: veryslow・最高画質)");
    }

    #[test]
    fn places_are_the_same_every_time() {
        let v = |n: usize| {
            let mut p = Places(20261223);
            (0..n).map(|_| p.next()).collect::<Vec<_>>()
        };
        assert_eq!(v(50), v(50));
        assert!(v(200).iter().all(|x| (0.0..1.0).contains(x)));
        assert!(v(200).iter().any(|x| *x < 0.2) && v(200).iter().any(|x| *x > 0.8));
    }
}
