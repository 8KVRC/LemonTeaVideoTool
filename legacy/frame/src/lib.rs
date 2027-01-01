//! eframe と同じ呼び方で、egui のアプリを Win32 の窓 (`legacy-window`) と、CPU などの描画 (`legacy-paint`) で動かす。
//!
//! 本体のアプリが eframe から使っているものだけを持つ: `run_native`・`App`・`Frame`・`NativeOptions`・`CreationContext`・`Storage`・`Result`。
//! 部品どうしをつなぐのはここだけで、窓と描画は互いを知らない (docs/LEGACY.md の「作りの分け方」)。
//! 別窓 (ダイアログ・パネル) は、egui の「すぐに描く別窓」(`show_viewport_immediate`) だけに対応する (本体はこれしか使っていない)。

mod storage;

pub use egui;
use egui::{Context, ImmediateViewport, RawInput, ViewportBuilder, ViewportCommand, ViewportId, ViewportInfo};
use legacy_paint::Painter;
use legacy_window::Window;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
pub use storage::Storage;

pub type Error = Box<dyn std::error::Error + Send + Sync>;
pub type Result<T = (), E = Error> = std::result::Result<T, E>;
pub type AppCreator<'a> = Box<dyn 'a + FnOnce(&CreationContext<'_>) -> std::result::Result<Box<dyn 'a + App>, Error>>;

pub trait App {
    fn logic(&mut self, _ctx: &Context, _frame: &mut Frame) {}
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut Frame);
    fn save(&mut self, _storage: &mut dyn Storage) {}
    fn on_exit(&mut self) {}
    fn auto_save_interval(&self) -> Duration {
        Duration::from_secs(30)
    }
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        egui::Color32::from_rgba_unmultiplied(12, 12, 12, 180).to_normalized_gamma_f32()
    }
    fn persist_egui_memory(&self) -> bool {
        true
    }
    fn raw_input_hook(&mut self, _ctx: &Context, _raw: &mut RawInput) {}
}

#[derive(Clone, Default)]
pub struct NativeOptions {
    pub viewport: ViewportBuilder,
    pub persist_window: bool,
    pub persistence_path: Option<PathBuf>,
    pub centered: bool,
}

pub struct CreationContext<'a> {
    pub egui_ctx: Context,
    pub integration_info: IntegrationInfo,
    pub storage: Option<&'a dyn Storage>,
    window: usize,
}

impl CreationContext<'_> {
    /// メインの窓 (`HWND`)
    pub fn hwnd(&self) -> usize {
        self.window
    }
}

#[derive(Clone, Debug, Default)]
pub struct IntegrationInfo {
    /// 前の 1 枚にかかった時間 (秒)
    pub cpu_usage: Option<f32>,
    /// 画面を何で描いているか (「CPU + GDI」など)
    pub painter: &'static str,
}

pub struct Frame {
    info: IntegrationInfo,
    storage: storage::File,
}

impl Frame {
    pub fn info(&self) -> &IntegrationInfo {
        &self.info
    }
    pub fn storage(&self) -> Option<&dyn Storage> {
        Some(&self.storage)
    }
    pub fn storage_mut(&mut self) -> Option<&mut (dyn Storage + 'static)> {
        Some(&mut self.storage)
    }
}

/// 窓ごとの、次に描く時刻。ほかのスレッドからも早められる
#[derive(Default)]
struct Clock {
    next: Mutex<HashMap<ViewportId, Instant>>,
    window: std::sync::atomic::AtomicUsize,
}

impl Clock {
    fn at(&self, id: ViewportId, when: Instant) {
        let mut n = self.next.lock().unwrap_or_else(|e| e.into_inner());
        let e = n.entry(id).or_insert(when);
        *e = (*e).min(when);
    }
}

struct Child {
    window: Window,
    /// 最後に出した回 (出さなくなったら閉じる)
    seen: u64,
    shown: bool,
}

/// 描くための道具一式。別窓を描く間にも使うので、借りっぱなしにしない
struct Shared {
    ctx: Context,
    painter: RefCell<Box<dyn Painter>>,
    main: Window,
    children: RefCell<HashMap<ViewportId, Child>>,
    pass: Cell<u64>,
    start: Instant,
    /// 閉じるのをやめる、とアプリが言った
    keep_open: Cell<bool>,
    shots: RefCell<HashMap<ViewportId, Vec<egui::ScreenshotCallback>>>,
}

impl Shared {
    fn input(&self, id: ViewportId, parent: ViewportId, w: &Window) -> RawInput {
        let mut r = w.input(self.ctx.zoom_factor());
        r.viewport_id = id;
        r.max_texture_side = Some(self.painter.borrow().max_texture_side());
        r.time = Some(self.start.elapsed().as_secs_f64());
        if id != ViewportId::ROOT {
            r.viewports.insert(ViewportId::ROOT, self.main.info_of(false));
        }
        // ほかの別窓の様子も (どの窓が前に出ているか・どこで押しているかを、アプリが見る)
        for (k, c) in self.children.borrow().iter().filter(|(k, _)| **k != id) {
            r.viewports.insert(*k, c.window.info_of(false));
        }
        r.viewports.insert(id, ViewportInfo { parent: (id != ViewportId::ROOT).then_some(parent), ..w.info() });
        r
    }

    fn draw(&self, id: ViewportId, w: &Window, mut out: egui::FullOutput, clear: [u8; 3]) {
        let zoom = self.ctx.zoom_factor();
        w.output(&out.platform_output, zoom);
        let prims = self.ctx.tessellate(out.shapes, out.pixels_per_point);
        let shots = self.shots.borrow_mut().remove(&id).unwrap_or_default();
        let mut p = self.painter.borrow_mut();
        p.set_textures(&out.textures_delta);
        if !w.minimized() {
            let shot = p.paint(&legacy_paint::Frame { window: w.hwnd(), size: w.size(), scale: out.pixels_per_point, clear, prims: &prims, shot: !shots.is_empty() });
            if let Some(i) = shot {
                let i = Arc::new(i);
                for s in shots {
                    s.complete(i.clone());
                }
            }
        }
        p.free_textures(&out.textures_delta);
        // (空にしないで捨てると、デバッグビルドでは egui が止める)
        out.textures_delta.clear();
        drop(p);
        for (to, v) in out.viewport_output {
            self.clock_at(to, v.repaint_delay);
            self.commands(to, v.commands);
        }
    }

    fn clock_at(&self, id: ViewportId, delay: Duration) {
        if let Some(t) = Instant::now().checked_add(delay) {
            CLOCK.with(|c| c.at(id, t));
        }
    }

    fn commands(&self, id: ViewportId, cmds: Vec<ViewportCommand>) {
        for c in cmds {
            match c {
                ViewportCommand::CancelClose => self.keep_open.set(true),
                ViewportCommand::Screenshot(s) => {
                    self.shots.borrow_mut().entry(id).or_default().push(s);
                    self.clock_at(ViewportId::ROOT, Duration::ZERO);
                }
                c if id == ViewportId::ROOT => self.main.command(&c),
                c => {
                    if let Some(k) = self.children.borrow().get(&id) {
                        k.window.command(&c);
                    }
                }
            }
        }
    }

    /// 別窓を 1 枚描く (メインの窓を描いている途中に、egui から呼ばれる)
    fn child(&self, v: ImmediateViewport<'_>) {
        let ImmediateViewport { ids, builder, mut viewport_ui_cb } = v;
        let taken = self.children.borrow_mut().remove(&ids.this);
        let mut c = match taken {
            Some(c) => {
                c.window.update(builder);
                c
            }
            None => {
                let kids = self.children.borrow();
                let owner = kids.get(&ids.parent).map_or(&self.main, |p| &p.window);
                match Window::new(&builder, Some(owner)) {
                    Ok(window) => Child { window, seen: 0, shown: false },
                    Err(e) => return eprintln!("別窓を作れません: {e}"),
                }
            }
        };
        c.seen = self.pass.get();
        let raw = self.input(ids.this, ids.parent, &c.window);
        let out = self.ctx.run_ui(raw, |ui| viewport_ui_cb(ui));
        self.draw(ids.this, &c.window, out, panel_color(&self.ctx));
        if !std::mem::replace(&mut c.shown, true) {
            c.window.show();
        }
        self.children.borrow_mut().insert(ids.this, c);
    }

    /// 出さなくなった別窓を閉じる
    fn close_unused(&self) {
        let now = self.pass.get();
        let gone: Vec<Child> = {
            let mut k = self.children.borrow_mut();
            let ids: Vec<ViewportId> = k.iter().filter(|(_, c)| c.seen != now).map(|(i, _)| *i).collect();
            ids.iter().filter_map(|i| k.remove(i)).collect()
        };
        for c in gone {
            self.painter.borrow_mut().forget(c.window.hwnd());
        }
    }

    fn dirty(&self) -> bool {
        let mut d = self.main.take_dirty();
        for c in self.children.borrow().values() {
            d |= c.window.take_dirty();
        }
        d
    }
}

fn panel_color(ctx: &Context) -> [u8; 3] {
    let c = ctx.global_style().visuals.panel_fill;
    [c.r(), c.g(), c.b()]
}

thread_local! {
    static CLOCK: Arc<Clock> = Arc::default();
}

struct Running<'a> {
    sh: Rc<Shared>,
    app: Box<dyn App + 'a>,
    frame: Frame,
    saved: Instant,
    closing: bool,
}

impl Running<'_> {
    fn step(&mut self) {
        let (sh, t0) = (self.sh.clone(), Instant::now());
        CLOCK.with(|c| c.next.lock().unwrap_or_else(|e| e.into_inner()).clear());
        sh.pass.set(sh.pass.get() + 1);
        sh.keep_open.set(false);
        let mut raw = sh.input(ViewportId::ROOT, ViewportId::ROOT, &sh.main);
        let asked = raw.viewports.get(&ViewportId::ROOT).is_some_and(|v| v.events.contains(&egui::ViewportEvent::Close));
        self.app.raw_input_hook(&sh.ctx, &mut raw);
        let (app, frame) = (&mut self.app, &mut self.frame);
        let out = sh.ctx.run_ui(raw, |ui| {
            app.logic(ui.ctx(), frame);
            app.ui(ui, frame);
        });
        sh.draw(ViewportId::ROOT, &sh.main, out, panel_color(&sh.ctx));
        sh.close_unused();
        self.closing |= asked && !sh.keep_open.get();
        self.frame.info.cpu_usage = Some(t0.elapsed().as_secs_f32());
        if self.saved.elapsed() >= self.app.auto_save_interval() {
            self.save();
        }
    }

    fn save(&mut self) {
        self.saved = Instant::now();
        if self.frame.storage.keeps_window() {
            self.frame.storage.set_window(&self.sh.main.info(), self.sh.main.scale());
        }
        self.app.save(&mut self.frame.storage);
        self.frame.storage.flush();
    }
}

/// 描く間隔。GPU と違って、画面の書き換え (垂直同期) を待たないので、頼まれるままに描くと、1 秒に何百回も描いてしまう。
/// 1 秒に 60 回までにし、描くのに時間のかかる PC では、描いている時間が半分を超えないように空ける (残りを、映像を読む・合成するのに使う)
#[derive(Default)]
struct Pace {
    next: Option<Instant>,
}

impl Pace {
    fn run(&mut self, step: impl FnOnce()) {
        let t = Instant::now();
        step();
        self.next = Some(t + (t.elapsed() * 2).max(Duration::from_micros(16_600)));
    }
    fn ready(&self) -> bool {
        self.next.is_none_or(|n| n <= Instant::now())
    }
    /// 次に描くまで待つ時間 (None は、何か起きるまで)
    fn wait(&self, changed: bool, asked: Option<Instant>) -> Option<Duration> {
        let now = Instant::now();
        let want = if changed { Some(now) } else { asked };
        want.map(|w| w.max(self.next.unwrap_or(now)).saturating_duration_since(now))
    }
}

/// アプリを動かす。窓が閉じたら戻る
pub fn run_native(_name: &str, mut options: NativeOptions, create: AppCreator<'_>) -> Result {
    let store = storage::File::open(options.persistence_path.clone(), options.persist_window);
    store.restore(&mut options.viewport);
    let main = Window::new(&options.viewport, None)?;
    let painter = legacy_paint::best();
    let ctx = Context::default();
    ctx.set_embed_viewports(false);
    // 縁のぼかし (1 画素) は、CPU で描くと倍近くかかる
    ctx.tessellation_options_mut(|o| o.feathering = false);
    let clock = CLOCK.with(|c| c.clone());
    clock.window.store(main.hwnd() as usize, std::sync::atomic::Ordering::Release);
    {
        let clock = clock.clone();
        ctx.set_request_repaint_callback(move |i| {
            if let Some(t) = Instant::now().checked_add(i.delay) {
                clock.at(i.viewport_id, t);
                legacy_window::wake(clock.window.load(std::sync::atomic::Ordering::Acquire));
            }
        });
    }
    let info = IntegrationInfo { cpu_usage: None, painter: painter.name() };
    let sh = Rc::new(Shared { ctx: ctx.clone(), painter: RefCell::new(painter), main, children: RefCell::default(), pass: Cell::new(0), start: Instant::now(), keep_open: Cell::new(false), shots: RefCell::default() });
    let app = create(&CreationContext { egui_ctx: ctx, integration_info: info.clone(), storage: Some(&store), window: sh.main.hwnd() as usize })?;
    {
        let sh = Rc::downgrade(&sh);
        Context::set_immediate_viewport_renderer(move |_, v| {
            if let Some(sh) = sh.upgrade() {
                sh.child(v);
            }
        });
    }
    let run = Rc::new(RefCell::new(Running { sh: sh.clone(), app, frame: Frame { info, storage: store }, saved: Instant::now(), closing: false }));
    // 窓を動かしている間にも描く。描いている途中に呼ばれたら (借りられなければ) 何もしない
    {
        // SAFETY: 長さ ('_) を隠すだけ。この関数を出る前に、必ず外す (下の `set_tick(None)`)
        let run: Rc<RefCell<Running<'static>>> = unsafe { std::mem::transmute(run.clone()) };
        legacy_window::set_tick(Some(Rc::new(move || {
            if let Ok(mut r) = run.try_borrow_mut() {
                r.step();
            }
        })));
    }
    {
        let sh = Rc::downgrade(&sh);
        legacy_window::set_redraw(Some(Rc::new(move |h, dc| sh.upgrade().is_some_and(|sh| sh.painter.try_borrow_mut().is_ok_and(|mut p| p.again(h, dc))))));
    }
    let mut pace = Pace::default();
    pace.run(|| run.borrow_mut().step());
    sh.main.show();
    let mut changed = false;
    while !run.borrow().closing {
        changed |= sh.dirty();
        let asked = clock.next.lock().unwrap_or_else(|e| e.into_inner()).values().min().copied();
        let wait = pace.wait(changed, asked);
        if !legacy_window::pump(wait) {
            break;
        }
        changed |= sh.dirty();
        let due = clock.next.lock().unwrap_or_else(|e| e.into_inner()).values().any(|n| *n <= Instant::now());
        if (changed || due) && pace.ready() {
            changed = false;
            pace.run(|| run.borrow_mut().step());
        }
    }
    legacy_window::set_tick(None);
    legacy_window::set_redraw(None);
    let mut r = run.borrow_mut();
    r.save();
    r.app.on_exit();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slow_drawing_leaves_half_of_the_time() {
        let mut p = Pace::default();
        assert_eq!(p.wait(true, None), Some(Duration::ZERO), "はじめは、すぐに描く");
        assert_eq!(p.wait(false, None), None, "頼まれていなければ、待ち続ける");
        p.run(|| std::thread::sleep(Duration::from_millis(40)));
        let w = p.wait(true, None).unwrap();
        assert!((Duration::from_millis(20)..=Duration::from_millis(60)).contains(&w), "{w:?}");
        p.run(|| {});
        assert!(!p.ready() && p.wait(true, None).unwrap() <= Duration::from_micros(16_600));
    }
}
