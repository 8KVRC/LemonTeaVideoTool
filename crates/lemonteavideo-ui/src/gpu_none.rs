//! `gpu_errors`・`gpu_recover` の、何もしない代わり。古い Windows 向けの版 (docs/LEGACY.md) は、画面を GPU の装置で描かない

pub mod gpu_errors {
    use eframe::egui;

    #[derive(Default)]
    pub struct SurfaceRetry;
    impl SurfaceRetry {
        pub fn tick(&mut self, _ctx: &egui::Context, _frame: &mut eframe::Frame) {}
    }
    pub fn surface_failures() -> u64 {
        0
    }
    pub fn error_count() -> u64 {
        0
    }
}

pub mod gpu_recover {
    use eframe::egui;

    pub fn enable(_app: &'static str, _before_exit: Option<fn()>) {}
    pub fn generation() -> u64 {
        0
    }
    #[derive(Default)]
    pub struct GpuRecover;
    impl GpuRecover {
        /// 新しい装置に替わった (この版では、いつも None)
        pub fn tick(&mut self, _ctx: &egui::Context, _frame: &eframe::Frame) -> Option<std::convert::Infallible> {
            None
        }
        pub fn stale(&self) -> bool {
            false
        }
    }
}
