//! The genie funnel on the GPU: lucent-core runs the genie (snapshot on the press, timing on `DwmFlush`, minimize /
//! restore hand-off) and asks this renderer for each funnel; the window snapshot is uploaded once with its mip chain,
//! then every frame is 64 grid rows (`genie_funnel::grid_rows`, the same `Shape` as the CPU funnel) drawn by
//! `lucent_render::genie` into a DirectComposition overlay. Any failure falls back to the CPU layered window.

use std::cell::Cell;
use std::sync::Arc;
use std::time::{Duration, Instant};

use lucent_core::win32::genie::{self, AnimationContext, Style, opacity, suck_opacity};
use lucent_core::win32::genie_funnel::{self, Draw, Snap};
use lucent_render::Gpu;
use lucent_render::genie::{GRID, GeniePipeline, GenieSurface, Row};
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::w;

/// Plug the GPU funnel into lucent-core's genie, on `gpu` (the primary dock's device).
pub fn install(gpu: &Gpu) {
    let i = gpu.adapter.get_info();
    lucent_core::perf::log(&format!("genie renderer installed on {} ({:?}, {:?})", i.name, i.device_type, i.backend));
    let pipeline = Arc::new(GeniePipeline::new(gpu));
    genie_funnel::set_renderer(Box::new(move |style, context, snap| {
        let started = Instant::now();
        let funnel = GpuFunnel::new(&pipeline, style, context, snap);
        lucent_core::perf::log(&format!("genie overlay {style:?} {} in {:.1} ms", if funnel.is_some() { "ready" } else { "unavailable" }, started.elapsed().as_secs_f32() * 1e3));
        funnel.map(|f| Box::new(f) as Box<dyn Draw>)
    }));
}

struct GpuFunnel {
    surface: Option<GenieSurface>,
    hwnd: HWND,
    style: Style,
    origin: (f32, f32),
    context: AnimationContext,
    primed: Cell<bool>,
    corner_radius: f32,
    shown: Cell<bool>,
    /// Last progress drawn (or asked for before the window was shown).
    p: Cell<f32>,
}

impl GpuFunnel {
    fn new(pipeline: &GeniePipeline, style: Style, context: AnimationContext, snap: &Arc<Snap>) -> Option<GpuFunnel> {
        if !genie::register_class() {
            return None;
        }
        let corner_radius = if context.maximized { 0.0 } else { snap.corner_radius() };
        let pad = if corner_radius > 0.5 { (56.0 * context.dpi as f32 / 96.0).ceil() } else { 0.0 };
        let bounds = context.bounds(pad);
        let (l, t) = (bounds.l.floor() as i32, bounds.t.floor() as i32);
        let (r, b) = (bounds.r.ceil() as i32, bounds.b.ceil() as i32);
        let (w, h) = (r - l, b - t);
        if w <= 0 || h <= 0 {
            return None;
        }
        let hwnd = unsafe {
            let instance = GetModuleHandleW(None).ok()?;
            CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT | WS_EX_NOREDIRECTIONBITMAP,
                w!("LucentGenie"),
                w!(""),
                WS_POPUP,
                l,
                t,
                w,
                h,
                None,
                None,
                Some(instance.into()),
                None,
            )
            .ok()?
        };
        let levels: Vec<(u32, u32, &[u8])> = snap.levels().collect();
        match pipeline.surface(hwnd.0 as isize, w as u32, h as u32, &levels) {
            Ok(surface) => Some(GpuFunnel {
                surface: Some(surface),
                hwnd,
                style,
                origin: (l as f32, t as f32),
                context,
                primed: Cell::new(false),
                corner_radius,
                shown: Cell::new(false),
                p: Cell::new(0.0),
            }),
            Err(e) => {
                lucent_core::perf::log(&format!("genie surface failed: {e}"));
                eprintln!("lucent-obsidian: {e}, CPU genie");
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
                None
            }
        }
    }

    /// Rows of frame `p` in overlay px; an empty funnel (thinner than half a pixel) is all-zero rows.
    fn rows(&self, p: f32) -> [Row; GRID] {
        let mut out = [Row::default(); GRID];
        let (across, along) = if self.context.edge.vertical() { (self.origin.1, self.origin.0) } else { self.origin };
        if let Some(rows) = genie_funnel::shape_rows(self.context.shape(p), GRID) {
            for (o, [y, l, r, v]) in out.iter_mut().zip(rows) {
                *o = Row { y: y - along, l: l - across, r: r - across, v };
            }
        }
        out
    }

    fn draw(&self, p: f32, fade: f32, shadow_on: bool, wait: bool) -> bool {
        let Some(surface) = &self.surface else { return false };
        surface.landing_progress(p);
        let shadow_alpha = if shadow_on && self.corner_radius > 0.5 {
            let s = ((0.18 - p) / 0.18).clamp(0.0, 1.0);
            s * s * (3.0 - 2.0 * s)
        } else {
            0.0
        };
        let window = self.context.win;
        let scale = self.context.dpi as f32 / 96.0;
        let shadow = if self.context.tool_window {
            [shadow_alpha * 0.026, 7.2 * scale, 1.3 * scale, shadow_alpha * 0.102]
        } else {
            [shadow_alpha * 0.15, 14.0 * scale, 9.0 * scale, shadow_alpha * 0.29]
        };
        let win = [window.l - self.origin.0, window.t - self.origin.1, window.r - self.origin.0, window.b - self.origin.1];
        if self.style == Style::Suck {
            let alpha = suck_opacity(p) * fade;
            let pull = self.context.suction(p);
            let suction = [pull.target[0] - self.origin.0, pull.target[1] - self.origin.1, pull.travel, pull.softness];
            return surface.draw_suck(win, suction, alpha, self.corner_radius, shadow, wait);
        }
        surface.draw(&self.rows(p), self.context.edge.vertical(), opacity(p) as f32 / 255.0 * fade, self.corner_radius, win, shadow, wait)
    }
}

impl Draw for GpuFunnel {
    fn frame(&self, p: f32) {
        self.primed.set(false);
        self.p.set(p);
        if self.shown.get() {
            self.draw(p, 1.0, true, false);
        }
    }

    fn prime(&self, progress: f32) -> bool {
        self.p.set(progress);
        let ready = self.draw(progress, 1.0, false, true);
        self.primed.set(ready);
        ready
    }

    fn prepare_landing(&self, window: HWND) {
        let Some(surface) = &self.surface else { return };
        let upload = surface.landing_upload();
        let key = window.0 as isize;
        let bounds = self.context.win;
        let _ = std::thread::Builder::new().name("lucent-landing".into()).spawn(move || {
            use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext};
            unsafe { let _ = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2); }
            let start = Instant::now();
            if let Some(snapshot) = genie_funnel::capture_printed(HWND(key as *mut _), bounds)
                && let Some((width, height, pixels)) = snapshot.levels().next()
                && start.elapsed() < Duration::from_millis(120) {
                upload(width, height, pixels);
                lucent_core::perf::log(&format!("genie landing snapshot hwnd={key} ms={:.2}", start.elapsed().as_secs_f32() * 1000.0));
            }
        });
    }

    fn handoff(&self, alpha: f32) {
        self.draw(0.0, alpha, false, false);
    }

    /// Shown, its first frame finished on the GPU and composed by DWM before this returns: whatever the genie hides
    /// next (the real window) is never gone before its copy is on screen.
    fn show(&self) -> bool {
        genie::show_below_dock(self.hwnd, self.context.icon);
        self.shown.set(true);
        // A swapchain shown this instant may still report itself occluded for one composition.
        for _ in 0..3 {
            if self.primed.replace(false) || self.draw(self.p.get(), 1.0, false, true) {
                return unsafe { DwmFlush().is_ok() };
            }
            unsafe {
                let _ = DwmFlush();
            }
        }
        false
    }

}

impl Drop for GpuFunnel {
    fn drop(&mut self) {
        // The surface goes before its window.
        self.surface = None;
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

#[cfg(test)]
#[test]
#[ignore = "draws two temporary windows on the desktop"]
fn live_mesh_round_trip() {
    use windows::Win32::Foundation::RECT;
    use windows::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, GetWindowLongPtrW, GWL_EXSTYLE, IsIconic, MSG, PeekMessageW, PM_REMOVE,
        TranslateMessage, WS_EX_LAYERED, WS_OVERLAPPEDWINDOW, WS_VISIBLE,
    };
    let pump = |milliseconds| {
        let end = Instant::now() + Duration::from_millis(milliseconds);
        while Instant::now() < end {
            unsafe {
                let mut message = MSG::default();
                while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    };
    unsafe {
        let _ = windows::Win32::UI::HiDpi::SetThreadDpiAwarenessContext(windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let backdrop = CreateWindowExW(WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, w!("STATIC"), w!(""),
            WS_POPUP | WS_VISIBLE | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(5), 144, 144, 992, 672, None, None, None, None).unwrap();
        let instance = lucent_render::instance();
        let surface = lucent_render::surface_of(&instance, backdrop.0 as isize).unwrap();
        let gpu = Gpu::new(&instance, &surface, None).unwrap();
        println!("Animation adapter: {}", gpu.adapter.get_info().name);
        install(&gpu);
        drop(surface);
        let window = CreateWindowExW(WS_EX_TOPMOST | WS_EX_TOOLWINDOW, w!("EDIT"), w!("Lucent    |    Animation test"),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE, 208, 214, 620, 390, None, None, None, None).unwrap();
        let key = window.0 as isize;
        let icon = RECT { left: 944, top: 730, right: 1000, bottom: 786 };
        let target = Some([icon.left, icon.top, icon.right, icon.bottom]);
        let original = GetWindowLongPtrW(window, GWL_EXSTYLE);
        pump(300);
        let mut recorder = std::env::var_os("LUCENT_LIVE_FFMPEG").zip(std::env::var_os("LUCENT_LIVE_VIDEO")).map(|(ffmpeg, path)| {
            use std::os::windows::process::CommandExt;
            std::process::Command::new(ffmpeg).creation_flags(0x08000000)
                .args(["-nostdin", "-n", "-loglevel", "error", "-f", "lavfi", "-i",
                    "ddagrab=framerate=60:draw_mouse=0:offset_x=160:offset_y=160:video_size=960x640,hwdownload,format=bgra", "-t", "5.5", "-c:v", "libx264",
                    "-preset", "ultrafast", "-crf", "12", "-pix_fmt", "yuv420p"]).arg(path).spawn().unwrap()
        });
        pump(350);
        for style in ["genie", "suck"] {
            genie::set_style(style, "normal");
            genie::prepare(window);
            pump(80);
            genie::minimize(window, icon);
            pump(610);
            assert!(IsIconic(window).as_bool() && !genie::busy());
            genie::restore(window, icon, |_| {});
            pump(610);
            assert!(!IsIconic(window).as_bool() && !genie::busy());
            genie::minimize(window, icon);
            pump(245);
            assert!(genie::busy());
            genie::activate_window(key as i64, target).unwrap();
            pump(480);
            assert!(!IsIconic(window).as_bool() && !genie::busy());
            assert_eq!((GetWindowLongPtrW(window, GWL_EXSTYLE) ^ original) & WS_EX_LAYERED.0 as isize, 0);
        }
        if let Some(recorder) = &mut recorder {
            let limit = Instant::now() + Duration::from_secs(8);
            while recorder.try_wait().unwrap().is_none() && Instant::now() < limit { pump(20); }
            if recorder.try_wait().unwrap().is_none() { let _ = recorder.kill(); }
            assert!(recorder.wait().unwrap().success());
        }
        let repeats = std::env::var("LUCENT_LIVE_REPEATS").ok().and_then(|value| value.parse::<usize>().ok()).unwrap_or(0);
        for round in 0..repeats {
            let style = if round % 2 == 0 { "genie" } else { "suck" };
            genie::set_style(style, "normal");
            let duration = genie::style().ms(false);
            genie::prepare(window);
            pump(60);
            genie::minimize(window, icon);
            let start = Instant::now();
            while !IsIconic(window).as_bool() && start.elapsed() < Duration::from_secs(1) { pump(2); }
            pump(duration * (1 + round as u64 % 3) / 4);
            assert!(genie::busy());
            genie::activate_window(key as i64, target).unwrap();
            while genie::busy() && start.elapsed() < Duration::from_secs(2) { pump(2); }
            assert!(!genie::busy() && !IsIconic(window).as_bool(), "{style} round {round}");
            assert_eq!((GetWindowLongPtrW(window, GWL_EXSTYLE) ^ original) & WS_EX_LAYERED.0 as isize, 0);
        }
        let _ = DestroyWindow(window);
        let _ = DestroyWindow(backdrop);
    }
}
