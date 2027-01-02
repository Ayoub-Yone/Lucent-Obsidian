//! macOS-style "genie" minimize / restore for dock clicks. The whole window is one DWM thumbnail stretched
//! toward the dock icon (near edge leads, far edge follows, width narrows), composited by DWM on the GPU
//! (no pixel copy, live content) in a short-lived, click-through, top-most overlay. Windows'
//! own minimize / restore animation is turned off for that window meanwhile
//! (`DWMWA_TRANSITIONS_FORCEDISABLED`, restored afterwards). Geometry is pure (`strips`, tested).

use std::collections::{HashMap, HashSet};
use super::dock::DockEdge;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering};
use std::sync::{Arc, OnceLock, mpsc};
use std::time::{Duration, Instant};

use once_cell::sync::Lazy;
use parking_lot::Mutex;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWM_THUMBNAIL_PROPERTIES, DWM_TNP_OPACITY, DWM_TNP_RECTDESTINATION, DWM_TNP_RECTSOURCE, DWM_TNP_SOURCECLIENTAREAONLY,
    DWM_TNP_VISIBLE, DWMWA_EXTENDED_FRAME_BOUNDS, DWMWA_TRANSITIONS_FORCEDISABLED, DwmFlush, DwmGetWindowAttribute,
    DwmRegisterThumbnail, DwmSetWindowAttribute, DwmUnregisterThumbnail, DwmUpdateThumbnailProperties,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GWL_EXSTYLE, GetWindowLongPtrW, GetWindowPlacement, GetWindowRect,
    HTTRANSPARENT, LWA_ALPHA, SetLayeredWindowAttributes, SetWindowLongPtrW, WS_EX_LAYERED,
    IsIconic, MSG, PM_REMOVE, PeekMessageW, RegisterClassW, SW_SHOWNOACTIVATE, ShowWindow,
    TranslateMessage, WINDOWPLACEMENT, WM_NCHITTEST, WNDCLASSW, WPF_RESTORETOMAXIMIZED, WS_EX_NOACTIVATE,
    WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::{BOOL, w};

/// Genie length: Settings › « Vitesse » (`windowAnimationSpeed`), mirrored by `set_style`.
/// Fast 230 ms, Normal 310 ms (default), Smooth 410 ms; the other styles scale with it.
const NORMAL_MS: u32 = 310;
static SPEED_MS: AtomicU32 = AtomicU32::new(NORMAL_MS);
/// Freeze frame after a restore: held briefly while the app presents its first frames, then faded out.
const HOLD: Duration = Duration::from_millis(18);
const FADE: Duration = Duration::from_millis(32);
/// Instant style: Windows' transition stays off this long after the state change, then comes back.
const INSTANT_SETTLE: Duration = Duration::from_millis(250);

/// Settings › « Window Animation Style » (`windowAnimationStyle`), mirrored here by `set_style`.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Style {
    /// macOS genie: smooth S-curve funnel pouring into the dock icon.
    Genie,
    /// « Spatial Pop »: depth scale 1 <-> 0.92 about the window centre with a fade.
    Pop,
    /// « Crystal Glide »: vertical slide toward the dock with a fade.
    Glide,
    /// « None (Instant) »: no overlay and no Windows transition.
    Instant,
    /// « Windows 11 »: Windows' own minimize, shrink toward the icon with a fade (see `layout`).
    Windows,
    /// macOS hidden « Suck » / Suction: 2D cloth-like pull into the dock icon.
    Suck,
}

static STYLE: AtomicU8 = AtomicU8::new(0);

impl Style {
    fn parse(s: &str) -> Style {
        match s {
            "pop" => Style::Pop,
            "glide" => Style::Glide,
            "none" => Style::Instant,
            "windows" => Style::Windows,
            "suck" => Style::Suck,
            _ => Style::Genie,
        }
    }
    /// Whether this style renders via the GPU/CPU snapshot mesh (`genie_funnel`).
    pub fn uses_funnel(self) -> bool {
        matches!(self, Style::Genie | Style::Suck)
    }
    /// Time easing for minimize (`reverse = false`).
    pub fn ease(self) -> Option<(f32, f32, f32, f32)> {
        match self {
            Style::Windows => Some(WIN11_EASE),
            _ => None,
        }
    }
    /// Time easing for restore (`reverse = true`).
    pub fn restore_ease(self) -> Option<(f32, f32, f32, f32)> {
        match self {
            Style::Windows => Some(WIN11_EASE),
            _ => None,
        }
    }
    pub fn ms(self, restoring: bool) -> u64 {
        let base = match (self, restoring) {
            (Style::Windows, false) => 250,
            (Style::Windows, true) => 333,
            (Style::Pop, false) => 300,
            (Style::Pop, true) => 360,
            (Style::Glide, false) => 320,
            (Style::Glide, true) => 380,
            (Style::Genie, _) => 430,
            (Style::Suck, _) => 383,
            _ => NORMAL_MS,
        };
        (base * SPEED_MS.load(Ordering::Relaxed) / NORMAL_MS) as u64
    }
}

/// Animation length of a speed preset ("fast" | "normal" | "smooth"), unknown = normal.
fn speed_ms(speed: &str) -> u32 {
    match speed {
        "fast" => 230,
        "smooth" => 410,
        _ => NORMAL_MS,
    }
}

pub fn set_style(s: &str, speed: &str) {
    STYLE.store(Style::parse(s) as u8, Ordering::Relaxed);
    SPEED_MS.store(speed_ms(speed), Ordering::Relaxed);
}

pub fn style() -> Style {
    match STYLE.load(Ordering::Relaxed) {
        1 => Style::Pop,
        2 => Style::Glide,
        3 => Style::Instant,
        4 => Style::Windows,
        5 => Style::Suck,
        _ => Style::Genie,
    }
}

/// Screen rectangle in physical pixels, as floats for the animation maths.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rf {
    pub l: f32,
    pub t: f32,
    pub r: f32,
    pub b: f32,
}

impl Rf {
    pub fn from_rect(r: RECT) -> Self {
        Rf { l: r.left as f32, t: r.top as f32, r: r.right as f32, b: r.bottom as f32 }
    }
    pub fn flip(self) -> Self {
        Rf { l: self.l, t: -self.b, r: self.r, b: -self.t }
    }

    pub fn transpose(self) -> Self {
        Rf { l: self.t, t: self.l, r: self.b, b: self.r }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct AnimationContext {
    pub tool_window: bool,
    pub win: Rf,
    pub icon: Rf,
    pub edge: DockEdge,
    pub monitor: Rf,
    pub maximized: bool,
    pub hidden: bool,
    pub dpi: u32,
}

impl AnimationContext {
    pub fn new(hwnd: HWND, win: Rf, icon: Rf) -> Self {
        use windows::Win32::UI::WindowsAndMessaging::IsZoomed;
        let bar = DOCK_BARS.lock().iter().find(|bar| bar.contains(icon)).copied();
        let monitor = bar.map(|bar| bar.monitor).or_else(|| monitor_info_of_rf(icon).map(|pair| pair.0)).map_or(win, Rf::from_rect);
        let edge = bar.map_or_else(|| if icon.t + icon.b < win.t + win.b { DockEdge::Top } else { DockEdge::Bottom }, |bar| bar.edge);
        let mut placement = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
        let maximized = unsafe {
            IsZoomed(hwnd).as_bool() || (IsIconic(hwnd).as_bool() && GetWindowPlacement(hwnd, &mut placement).is_ok()
                && placement.flags.0 & WPF_RESTORETOMAXIMIZED.0 != 0)
        };
        let tool_window = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0 != 0 };
        Self { win, icon, monitor, edge, maximized, tool_window, hidden: bar.is_some_and(|bar| !bar.visible()), dpi: super::os::dpi_for_window(hwnd).max(96) }
    }

    pub fn target(self, style: Style) -> Rf {
        let (mut icon, monitor) = if self.edge.vertical() { (self.icon.transpose(), self.monitor.transpose()) } else { (self.icon, self.monitor) };
        let reverse = matches!(self.edge, DockEdge::Top | DockEdge::Left);
        let size = (icon.b - icon.t).max(1.0);
        let depth = if style == Style::Suck { size * 2.8 } else { 68.0 * self.dpi as f32 / 96.0 };
        let center = (icon.t + icon.b) * 0.5;
        let anchor = if self.hidden {
            if reverse { monitor.t - depth } else { monitor.b + depth }
        } else if style == Style::Genie {
            center + if reverse { size * 0.32 } else { -size * 0.32 }
        } else {
            center
        };
        icon.t = if reverse { anchor } else { anchor - size * 0.5 };
        icon.b = if reverse { anchor + size * 0.5 } else { anchor };
        if self.edge.vertical() { icon.transpose() } else { icon }
    }

    pub fn bounds(self, pad: f32) -> Rf {
        let window = self.win;
        let screen = self.monitor;
        Rf {
            l: (window.l - pad).min(if self.edge == DockEdge::Left { screen.l } else { self.icon.l }).max(screen.l.min(window.l)),
            t: (window.t - pad).min(if self.edge == DockEdge::Top { screen.t } else { self.icon.t }).max(screen.t.min(window.t)),
            r: (window.r + pad).max(if self.edge == DockEdge::Right { screen.r } else { self.icon.r }).min(screen.r.max(window.r)),
            b: (window.b + pad).max(if self.edge == DockEdge::Bottom { screen.b } else { self.icon.b }).min(screen.b.max(window.b)),
        }
    }

    pub fn shape(self, progress: f32) -> Shape {
        let icon = self.target(Style::Genie);
        let (win, icon) = if self.edge.vertical() { (self.win.transpose(), icon.transpose()) } else { (self.win, icon) };
        Shape::solve(win, icon, progress, matches!(self.edge, DockEdge::Top | DockEdge::Left), self.maximized, self.clip_edge())
    }

    fn clip_edge(self) -> Option<f32> {
        self.hidden.then_some(match self.edge {
            DockEdge::Top => -self.monitor.t,
            DockEdge::Bottom => self.monitor.b,
            DockEdge::Left => -self.monitor.l,
            DockEdge::Right => self.monitor.r,
        })
    }

    pub fn suction(self, progress: f32) -> Suction {
        let icon = self.target(Style::Suck);
        let mut point = [(icon.l + icon.r) * 0.5, (icon.t + icon.b) * 0.5];
        match self.edge {
            DockEdge::Top => point[1] = icon.t,
            DockEdge::Bottom => point[1] = icon.b,
            DockEdge::Left => point[0] = icon.l,
            DockEdge::Right => point[0] = icon.r,
        }
        let phase = if let Some(edge) = self.clip_edge() {
            let (far, target) = match self.edge {
                DockEdge::Top => (-self.win.b, -point[1]),
                DockEdge::Bottom => (self.win.t, point[1]),
                DockEdge::Left => (-self.win.r, -point[0]),
                DockEdge::Right => (self.win.l, point[0]),
            };
            let visible = clamp01((edge - far) / (target - far).max(1.0));
            progress * (1.0 - 2.0 * visible).acos() / std::f32::consts::PI
        } else { progress };
        Suction::new(self.win, point, phase, self.maximized)
    }
}

/// One strip: the source band `[v0, v1]` (fractions of the window height, top = 0) and where it goes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Strip {
    pub v0: f32,
    pub v1: f32,
    pub dst: Rf,
}

fn clamp01(x: f32) -> f32 {
    x.clamp(0.0, 1.0)
}
/// Smootherstep: zero velocity *and* acceleration at both ends, so the phases of the genie blend
/// without the small jolt smoothstep gives where one phase starts while another is still moving.
fn smooth(x: f32) -> f32 {
    let x = clamp01(x);
    x * x * x * (x * (6.0 * x - 15.0) + 10.0)
}
fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// CSS `cubic-bezier(x1, y1, x2, y2)` evaluated at `x` (0..1), solved by bisection on the x curve
/// (monotonic for control x in 0..1). Called a few times per frame, never per pixel.
pub fn bezier((x1, y1, x2, y2): (f32, f32, f32, f32), x: f32) -> f32 {
    if x <= 0.0 || x >= 1.0 {
        return clamp01(x); // exact ends: frame 0 is the window, the last frame is the icon
    }
    let at = |t: f32, a: f32, b: f32| {
        let u = 1.0 - t;
        3.0 * u * u * t * a + 3.0 * u * t * t * b + t * t * t
    };
    let (mut lo, mut hi) = (0.0f32, 1.0f32);
    for _ in 0..24 {
        let mid = 0.5 * (lo + hi);
        if at(mid, x1, x2) < x { lo = mid } else { hi = mid }
    }
    at(0.5 * (lo + hi), y1, y2)
}

const PINCH: (f32, f32, f32, f32) = (0.32, 0.0, 0.68, 1.0);
const POUR: (f32, f32, f32, f32) = (0.35, 0.0, 0.65, 1.0);

/// Genie frame at progress `p` (0 = the window as it is, 1 = inside the icon), solved with the icon
/// below the window (a dock on top is the mirror image). Computed once per frame.
#[derive(Clone, Copy, Debug)]
pub struct Shape {
    pub flipped: bool,
    pub w: Rf,
    pub i: Rf,
    /// Dock convergence line at the bottom edge of the icon (top edge when the dock is at top).
    /// Because the overlay renders behind the dock bar, the funnel disappears cleanly behind the icon.
    pub dock_y: f32,
    /// Visible edge nearest the dock (leads) and farthest from it (follows), in the solved space.
    pub near: f32,
    pub far: f32,
    /// Virtual bottom of the sliding window (extends past `dock_y` so content flows into the dock).
    pub virtual_near: f32,
    bend: f32,
}

impl Shape {
    pub fn at(win: Rf, icon: Rf, p: f32) -> Self {
        let flipped = (icon.t + icon.b) < (win.t + win.b);
        Self::solve(win, icon, p, flipped, false, None)
    }

    fn solve(win: Rf, icon: Rf, p: f32, flipped: bool, maximized: bool, clip: Option<f32>) -> Self {
        let (w, i) = if flipped { (win.flip(), icon.flip()) } else { (win, icon) };
        let dock_y = i.b.max(w.t + 1.0);
        let height = (w.b - w.t).max(1.0);
        let exit = clip.unwrap_or(dock_y).clamp(w.t, dock_y);
        let gap = clamp01((exit - w.b) / height);
        let skew = clamp01((i.l + i.r - w.l - w.r).abs() / (w.r - w.l).max(1.0));
        let start = if maximized { 0.49 } else { (0.485 - 0.55 * gap - 0.035 * skew).max(0.25) };
        let bend = bezier(PINCH, p / if maximized { 0.53 } else { 0.50 });
        let curve = if clip.is_some() { (0.35, 0.0, 0.65, 0.78) } else { POUR };
        let pour = bezier(curve, (p - start) / (1.0 - start));
        let lift = (w.b - dock_y).clamp(0.0, height * 0.1) * bend;
        let far = lerp(w.t - lift, exit, pour);
        let stretch = (exit - w.b - height * if clip.is_some() { 0.55 } else { 0.42 }).max(0.0) * bend;
        let virtual_near = far + height + stretch;
        let near = virtual_near.min(lerp(w.b.max(dock_y), dock_y, bend));
        Shape { flipped, w, i, dock_y, near, far, virtual_near, bend }
    }

    /// Horizontal `[left, right]` span of a row at pinch factor `k` (`0` = window width, `1` = inset
    /// icon neck so the funnel never pokes outside a rounded dock icon).
    pub fn row_x(&self, k: f32) -> (f32, f32) {
        let neck_l = lerp(self.i.l, self.i.r, 0.035);
        let neck_r = lerp(self.i.l, self.i.r, 0.965);
        (lerp(self.w.l, neck_l, k), lerp(self.w.r, neck_r, k))
    }

    /// How far toward the icon width screen row `y` (in solved space) is pinched along the fixed
    /// pure half-cosine S-curve funnel anchored between `w.t` and `dock_y` (matches macOS / MyDockFinder).
    pub fn pinch_at_y(&self, y: f32) -> f32 {
        let span = (self.dock_y - self.w.t).max(1.0);
        let t = ((y - self.w.t) / span).clamp(0.0, 1.0);
        let rail = 0.5 - 0.5 * (std::f32::consts::PI * t).cos();
        self.bend * rail
    }

    /// Pinch factor at visible-span fraction `a` (0 = far edge, 1 = near edge).
    pub fn pinch(&self, a: f32) -> f32 {
        self.pinch_at_y(lerp(self.far, self.near, a))
    }

    /// Source texture coordinate `v` (0 = far/top of window, 1 = near/bottom) at solved screen row `y`.
    /// Because `virtual_near` slides past `dock_y`, bottom content enters the dock first and clips cleanly.
    pub fn source_v(&self, y: f32) -> f32 {
        ((y - self.far) / (self.virtual_near - self.far).max(1.0)).clamp(0.0, 1.0)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Suction {
    pub target: [f32; 2],
    pub travel: f32,
    pub softness: f32,
}

impl Suction {
    fn new(win: Rf, target: [f32; 2], progress: f32, maximized: bool) -> Self {
        let dx = (win.l - target[0]).abs().max((win.r - target[0]).abs());
        let dy = (win.t - target[1]).abs().max((win.b - target[1]).abs());
        let extent = dx.hypot(dy).max(1.0);
        let phase = 0.5 - 0.5 * (std::f32::consts::PI * clamp01(progress)).cos();
        let softness = extent * if maximized { 0.055 } else { 0.045 } * (4.0 * phase * (1.0 - phase));
        Self { target, travel: extent * phase, softness }
    }

    pub fn point(self, left: f32, top: f32) -> (f32, f32) {
        let dx = left - self.target[0];
        let dy = top - self.target[1];
        let radius = dx.hypot(dy).max(0.0001);
        let gap = radius - self.travel;
        let remaining = if gap.abs() >= self.softness {
            gap.max(0.0)
        } else {
            (gap + self.softness).powi(2) / (4.0 * self.softness)
        };
        let scale = remaining / radius;
        (self.target[0] + dx * scale, self.target[1] + dy * scale)
    }
}

pub fn suck_point(win: Rf, icon: Rf, t: f32, u: f32, v: f32) -> (f32, f32) {
    let flipped = (icon.t + icon.b) < (win.t + win.b);
    let ix = 0.5 * (icon.l + icon.r);
    let iy = if flipped { icon.t.min(win.t) } else { icon.b.max(win.b) };
    let x0 = lerp(win.l, win.r, u);
    let y0 = lerp(win.t, win.b, v);
    Suction::new(win, [ix, iy], t, false).point(x0, y0)
}

pub fn strips(win: Rf, icon: Rf, p: f32, n: usize) -> Vec<Strip> {
    let shape = Shape::at(win, icon, p);
    let (near, far) = (shape.near, shape.far);
    let pinch_at = |a: f32| shape.pinch(a);
    let bounds = strip_bounds(n, pinch_at);
    (0..n)
        .map(|k| {
            let (a, b) = (bounds[k], bounds[k + 1]);
            let (y0, y1) = (lerp(far, near, a), lerp(far, near, b));
            let (v0, v1) = (shape.source_v(y0), shape.source_v(y1));
            let (l, r) = shape.row_x(pinch_at(0.5 * (a + b)));
            let dst = Rf { l, t: y0, r, b: y1 };
            if shape.flipped { Strip { v0: 1.0 - v1, v1: 1.0 - v0, dst: dst.flip() } } else { Strip { v0, v1, dst } }
        })
        .collect()
}

/// Strip boundaries in source fractions (0 = top, 1 = bottom, `n + 1` values, increasing). Each flat
/// strip is a step in the curved side, so strips crowd where the width changes fastest (the waist)
/// and spread out where the sides are straight: the same count draws a much smoother curve. With
/// straight sides (p = 0) the split is even. The image is not distorted: every split maps the source
/// linearly onto the same span.
pub fn strip_bounds(n: usize, pinch_at: impl Fn(f32) -> f32) -> Vec<f32> {
    const GRID: usize = 512;
    let mut cum = Vec::with_capacity(GRID + 1);
    cum.push(0.0f32);
    let mut prev = pinch_at(0.0);
    for j in 1..=GRID {
        let next = pinch_at(j as f32 / GRID as f32);
        cum.push(cum[j - 1] + 1.0 / GRID as f32 + 5.0 * (next - prev).abs());
        prev = next;
    }
    let total = cum[GRID];
    let mut bounds = Vec::with_capacity(n + 1);
    let mut j = 0;
    for k in 0..=n {
        let target = total * k as f32 / n as f32;
        while j < GRID - 1 && cum[j + 1] < target {
            j += 1;
        }
        let f = ((target - cum[j]) / (cum[j + 1] - cum[j]).max(1e-9)).clamp(0.0, 1.0);
        bounds.push((j as f32 + f) / GRID as f32);
    }
    bounds[0] = 0.0;
    bounds[n] = 1.0;
    bounds
}

pub fn opacity(p: f32) -> u8 {
    (255.0 * (1.0 - smooth((p - 0.984) / 0.016))).round() as u8
}

pub fn suck_opacity(t: f32) -> f32 {
    1.0 - smooth((t - 0.984) / 0.016)
}

/// Frame of `style` at progress `p` (0 = the window as it is, 1 = gone): strips + their opacity.
/// Pop / Glide are eased on `p²`, which reads as an ease-in when minimizing and a soft deceleration when restoring.
/// Windows is linear in `p`: its run eases time instead (`Style::ease`).
pub fn layout(style: Style, win: Rf, icon: Rf, p: f32, n: usize) -> (Vec<Strip>, u8) {
    let q = p * p;
    let fade = (255.0 * (1.0 - q)).round() as u8;
    let (cx, cy, w, h) = ((win.l + win.r) / 2.0, (win.t + win.b) / 2.0, win.r - win.l, win.b - win.t);
    match style {
        Style::Pop => {
            let s = 1.0 - 0.08 * q;
            let dst = Rf { l: cx - 0.5 * w * s, t: cy - 0.5 * h * s, r: cx + 0.5 * w * s, b: cy + 0.5 * h * s };
            (vec![Strip { v0: 0.0, v1: 1.0, dst }], fade)
        }
        Style::Glide => {
            let toward = if (icon.t + icon.b) / 2.0 >= cy { 1.0 } else { -1.0 };
            let dy = toward * 0.18 * h * q;
            (vec![Strip { v0: 0.0, v1: 1.0, dst: Rf { t: win.t + dy, b: win.b + dy, ..win } }], fade)
        }
        Style::Windows => {
            let s = lerp(1.0, WIN11_SCALE, p);
            let (x, y) = (lerp(cx, (icon.l + icon.r) / 2.0, p), lerp(cy, (icon.t + icon.b) / 2.0, p));
            let dst = Rf { l: x - 0.5 * w * s, t: y - 0.5 * h * s, r: x + 0.5 * w * s, b: y + 0.5 * h * s };
            (vec![Strip { v0: 0.0, v1: 1.0, dst }], (255.0 * (1.0 - p)).round() as u8)
        }
        Style::Genie | Style::Suck | Style::Instant => (strips(win, icon, p, n), opacity(p)),
    }
}

/// « Windows 11 » style, a copy of Windows 11's own minimize / restore. Windows gives no figures for
/// the window itself; its motion guidance (learn.microsoft.com, « Motion in Windows 11 ») gives the
/// curves: an exit is « Fast Out » cubic-bezier(0, 0, 0, 1) combined with a fade out, an entrance is
/// « Fast In » on the same curve, timed 167 / 250 / 333 ms. So the window shrinks to 30 % of its size
/// while its centre travels to the icon and it fades out (opacity follows progress), on that curve in
/// time: 250 ms out, 333 ms back at normal speed. Restore is the same path backwards on the same curve,
/// so it leaves the icon fast and lands softly at full size.
pub const WIN11_EASE: (f32, f32, f32, f32) = (0.0, 0.0, 0.0, 1.0);
const WIN11_SCALE: f32 = 0.3;


static SESSIONS: Lazy<Mutex<HashMap<isize, Arc<Session>>>> = Lazy::new(|| Mutex::new(HashMap::new()));

struct Session {
    minimize: AtomicBool,
    landing: AtomicBool,
    reversible: bool,
    waiting_for_app: AtomicBool,
    iconic_event: AtomicBool,
}

struct Owner {
    key: isize,
    session: Arc<Session>,
}

impl Owner {
    fn claim(key: isize, minimize: bool, reversible: bool) -> Option<Self> {
        let mut sessions = SESSIONS.lock();
        if sessions.contains_key(&key) {
            return None;
        }
        let session = Arc::new(Session {
            minimize: AtomicBool::new(minimize), landing: AtomicBool::new(false), reversible,
            waiting_for_app: AtomicBool::new(false),
            iconic_event: AtomicBool::new(false),
        });
        sessions.insert(key, session.clone());
        Some(Self { key, session })
    }

    fn finish(&self, expected: bool) -> bool {
        let mut sessions = SESSIONS.lock();
        if self.session.minimize.load(Ordering::Acquire) != expected {
            return false;
        }
        if sessions.get(&self.key).is_some_and(|current| Arc::ptr_eq(current, &self.session)) {
            sessions.remove(&self.key);
        }
        true
    }
}

impl Drop for Owner {
    fn drop(&mut self) {
        let mut sessions = SESSIONS.lock();
        if sessions.get(&self.key).is_some_and(|current| Arc::ptr_eq(current, &self.session)) {
            if std::thread::panicking() {
                release_transitions(HWND(self.key as *mut _));
            }
            sessions.remove(&self.key);
        }
    }
}

fn reverse(key: isize) -> bool {
    let previous = {
        let sessions = SESSIONS.lock();
        let Some(current) = sessions.get(&key).filter(|session| session.reversible) else { return false };
        current.minimize.fetch_xor(true, Ordering::AcqRel)
    };
    crate::perf::log(&format!("genie reverse hwnd={key} minimize={}", !previous));
    true
}

pub fn request_restore(key: isize) -> bool {
    let sessions = SESSIONS.lock();
    let Some(session) = sessions.get(&key).filter(|session| session.reversible) else { return false };
    session.minimize.store(false, Ordering::Release);
    true
}

/// A minimize / restore animation is running.
pub fn busy() -> bool {
    !SESSIONS.lock().is_empty()
}

/// `hwnd`'s restore animation has landed and its picture is fading over the real window.
pub fn landing(hwnd: HWND) -> bool {
    let key = hwnd.0 as isize;
    SESSIONS.lock().get(&key).is_some_and(|session| session.landing.load(Ordering::Acquire))
}

/// The dock holds its own redraws. Only GPU mesh styles draw on the dock's graphics device; DWM moves the other styles.
pub fn holds_dock() -> bool {
    SESSIONS.lock().values().any(|session| session.reversible && !session.waiting_for_app.load(Ordering::Acquire))
}

/// Windows currently minimized whose native DWM transitions are kept disabled so external restores
/// (Windows native Alt+Tab, Win+Tab) do not flash Windows' own zoom before Lucent's reverse animation.
static MINIMIZED_TRANSITIONS: Lazy<Mutex<HashSet<isize>>> = Lazy::new(|| Mutex::new(HashSet::new()));

fn keep_transitions_disabled(hwnd: HWND) {
    if title_bar_hook_on() {
        MINIMIZED_TRANSITIONS.lock().insert(hwnd.0 as isize);
    } else {
        set_transitions(hwnd, true);
    }
}

fn release_transitions(hwnd: HWND) {
    MINIMIZED_TRANSITIONS.lock().remove(&(hwnd.0 as isize));
    set_transitions(hwnd, true);
}

fn release_all_minimized_transitions() {
    let all: Vec<isize> = MINIMIZED_TRANSITIONS.lock().drain().collect();
    for raw in all {
        set_transitions(HWND(raw as *mut core::ffi::c_void), true);
    }
}

/// Minimize `hwnd` into `icon` (screen px). Returns at once; the animation runs on its own thread.
pub fn minimize(hwnd: HWND, icon: RECT) {
    let style = style();
    let ms = style.ms(false);
    if style == Style::Instant {
        return spawn(hwnd, true, false, |h, _| {
            set_transitions(h, false);
            minimize_window(h);
            let _ = wait_iconic(h);
            std::thread::sleep(INSTANT_SETTLE);
            release_transitions(h);
        });
    }
    let Some(win) = visible_bounds(hwnd) else {
        return minimize_window(hwnd);
    };
    let icon = Rf::from_rect(icon);
    crate::perf::log(&format!("genie minimize style={style:?} ms={ms} win=({:.0},{:.0})-({:.0},{:.0})", win.l, win.t, win.r, win.b));
    spawn(hwnd, true, style.uses_funnel(), move |h, owner| {
        // Refused for an elevated window (Task Manager); Windows shows no animation of its own for
        // those here (it would aim at the hidden taskbar), so the genie plays either way.
        set_transitions(h, false);
        // Genie / Suction: smooth GPU mesh drawn from a snapshot (taken on the press when possible,
        // kept for the restore). DWM thumbnails are the fallback.
        if style.uses_funnel() {
            if let Some(snap) = snapshot(h, win) {
                super::genie_funnel::remember(h, win, snap.clone());
                let context = AnimationContext::new(h, win, icon);
                if let Some(funnel) = super::genie_funnel::open(style, context, snap) {
                    // The copy is composed on screen (show waits one DWM frame) before the window goes:
                    // no blank frame between them.
                    funnel.prime(0.0);
                    if !funnel.show() {
                        release_transitions(h);
                        if owner.session.minimize.load(Ordering::Acquire) { minimize_window(h); }
                        return;
                    }
                    crate::perf::log("genie dock composed");
                    minimize_window(h);
                    if wait_iconic(h) {
                        play_mesh(h, owner, &*funnel, ms, false, None, focus);
                    } else {
                        release_transitions(h);
                    }
                    return;
                }
            }
        }
        let Some(overlay) = Overlay::new(h, win, effective_icon(icon), style) else {
            minimize_window(h);
            release_transitions(h);
            return;
        };
        overlay.frame(0.0);
        overlay.show();
        minimize_window(h);
        // An elevated window gets a posted command: it minimizes a few ms later.
        if wait_iconic(h) {
            if style.uses_funnel() {
                play_mesh(h, owner, &overlay, ms, false, None, focus);
            } else {
                overlay.run(ms, false);
                keep_transitions_disabled(h);
            }
        } else {
            release_transitions(h);
        }
    });
}

/// Snapshot started on the mouse press (`prepare`): (window, when, picture once taken).
type Prepared = (isize, Instant, Arc<OnceLock<Option<Arc<super::genie_funnel::Snap>>>>);
static PREPARED: Lazy<Mutex<Option<Prepared>>> = Lazy::new(|| Mutex::new(None));

/// Starts the genie snapshot of `hwnd` on a mouse press (dock icon), so
/// the release that minimizes finds it ready: the funnel's first frame no longer waits on
/// `PrintWindow` (tens of ms on a Chromium window). Only for a shown window under a funnel style.
pub fn prepare(hwnd: HWND) {
    if !style().uses_funnel() || SESSIONS.lock().contains_key(&(hwnd.0 as isize)) {
        return;
    }
    let Some(win) = visible_bounds(hwnd) else { return };
    // If a dock hover preview / tooltip card currently overlaps the window on mouse-down, skip
    // pre-capturing so the release (after the preview closes) gets a clean compositor snapshot.
    if super::genie_funnel::occluded_by_dock_card(win) {
        return;
    }
    let key = hwnd.0 as isize;
    let cell = Arc::new(OnceLock::new());
    *PREPARED.lock() = Some((key, Instant::now(), cell.clone()));
    let _ = std::thread::Builder::new().name("lucent-genie-snap".into()).spawn(move || {
        physical_pixels();
        let _ = cell.set(super::genie_funnel::capture(HWND(key as *mut core::ffi::c_void), win));
    });
}

/// The picture of `hwnd` at `win`: the one prepared on the press if it is fresh and the same size
/// (waits up to 150 ms for it to finish), else a new one.
fn snapshot(hwnd: HWND, win: Rf) -> Option<Arc<super::genie_funnel::Snap>> {
    let prepared = PREPARED.lock().take().filter(|(h, at, _)| *h == hwnd.0 as isize && at.elapsed() < Duration::from_secs(3));
    if let Some((_, _, cell)) = prepared {
        let deadline = Instant::now() + Duration::from_millis(150);
        while cell.get().is_none() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
        if let Some(Some(snap)) = cell.get() {
            if snap.fits(win) {
                return Some(snap.clone());
            }
        }
    }
    super::genie_funnel::capture(hwnd, win)
}

/// Waits up to 500 ms for `hwnd` to be minimized. False on timeout.
fn wait_iconic(hwnd: HWND) -> bool {
    let deadline = Instant::now() + Duration::from_millis(500);
    while unsafe { !IsIconic(hwnd).as_bool() } {
        if Instant::now() > deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    true
}

// Plain minimize / restore (UIPI-safe fallbacks for elevated windows) live with the dock's activation in lucent-core.
pub use super::apps_enum::{minimize_window, restore_window};

/// Restore `hwnd` out of `icon`, then focus it with `focus`.
pub fn restore(hwnd: HWND, icon: RECT, focus: fn(HWND)) {
    let style = style();
    let ms = style.ms(true);
    if style == Style::Instant {
        return spawn(hwnd, false, false, move |h, _| {
            set_transitions(h, false);
            restore_window(h);
            focus(h);
            std::thread::sleep(INSTANT_SETTLE);
            release_transitions(h);
        });
    }
    let Some(orig_win) = restored_bounds(hwnd) else {
        restore_window(hwnd);
        release_transitions(hwnd);
        return focus(hwnd);
    };
    let icon_rf = Rf::from_rect(icon);
    // If the user clicked a Dock icon on a different monitor than where the window was last shown,
    // remap the restore target onto the clicked Dock's monitor so the animation & window land there.
    let cross_mon = cross_monitor_restore_target(hwnd, orig_win, icon_rf);
    let win = cross_mon.map_or(orig_win, |(target, _, _, _)| target);
    spawn(hwnd, false, style.uses_funnel(), move |h, owner| {
        set_transitions(h, false); // refused for elevated windows, which Windows does not animate here
        if let Some((target, dst_mon, dst_work, maximized)) = cross_mon {
            move_minimized_to_rect(h, target, dst_mon, dst_work, maximized);
        }
        let mut unseen = None;
        let funnel = style.uses_funnel().then(|| {
            let cached = super::genie_funnel::recall(h, win);
            unseen = Unseen::hide(h);
            if unseen.is_some() {
                restore_window(h);
                crate::perf::log("genie restore prepared");
            }
            let actual = visible_bounds(h).unwrap_or_else(|| cached.as_ref().map_or(win, |(at, _)| *at));
            let snap = cached.filter(|(_, snap)| snap.fits(actual)).map(|(_, snap)| snap)
                .or_else(|| unseen.as_ref().and_then(|_| printed_snapshot(h, actual)))?;
            let context = AnimationContext::new(h, actual, icon_rf);
            super::genie_funnel::open(style, context, snap)
        }).flatten();
        if funnel.is_none() && style.uses_funnel() && unsafe { !IsIconic(h).as_bool() } {
            // Restored, but no picture came: it shows as it is.
            drop(unseen);
            focus(h);
            release_transitions(h);
            return;
        }
        if let Some(funnel) = funnel {
            funnel.frame(1.0);
            if funnel.show() {
                play_mesh(h, owner, &*funnel, ms, true, unseen, focus);
            } else {
                restore_window(h);
                drop(unseen);
                focus(h);
                release_transitions(h);
            }
            return;
        }
        let Some(overlay) = Overlay::new(h, win, effective_icon(icon_rf), style) else {
            restore_window(h);
            focus(h);
            release_transitions(h);
            return;
        };
        overlay.frame(1.0);
        overlay.show();
        if style.uses_funnel() {
            play_mesh(h, owner, &overlay, ms, true, unseen, focus);
            return;
        }
        overlay.run(ms, true);
        // Hand-off. The strips are live: once restored, many apps (Chromium, UWP, flip-model) present
        // nothing for a few frames, and the strips would go empty with them (the "gap"). So the
        // landed frame is frozen into a still picture, the window is restored under it, and the
        // picture fades out once the app has had time to present.
        let freeze = Freeze::capture(&win);
        drop(overlay);
        owner.session.landing.store(true, Ordering::Release);
        restore_window(h);
        focus(h);
        if let Some(freeze) = freeze {
            freeze.hold_and_fade(HOLD, FADE);
        }
        release_transitions(h);
    });
}

/// A window hidden at alpha 0 (`WS_EX_LAYERED`) while its restore animation plays: either restored
/// unseen from iconic state or hidden immediately on an external system restore
/// such as Windows' native Alt+Tab (`Unseen::hide`). Dropping it restores its original style and opacity.
struct Unseen(isize);

impl Unseen {
    fn hide(h: HWND) -> Option<Self> {
        let layered = WS_EX_LAYERED.0 as isize;
        unsafe {
            let ex = GetWindowLongPtrW(h, GWL_EXSTYLE);
            if ex & layered != 0 {
                return None;
            }
            SetWindowLongPtrW(h, GWL_EXSTYLE, ex | layered);
            if GetWindowLongPtrW(h, GWL_EXSTYLE) & layered == 0 {
                return None;
            }
            let unseen = Unseen(h.0 as isize);
            SetLayeredWindowAttributes(h, COLORREF(0), 0, LWA_ALPHA).ok()?;
            Some(unseen)
        }
    }

}

impl Drop for Unseen {
    fn drop(&mut self) {
        let h = HWND(self.0 as *mut core::ffi::c_void);
        unsafe {
            let _ = SetLayeredWindowAttributes(h, COLORREF(0), 255, LWA_ALPHA);
            let current = GetWindowLongPtrW(h, GWL_EXSTYLE);
            if current & WS_EX_LAYERED.0 as isize != 0 {
                SetWindowLongPtrW(h, GWL_EXSTYLE, current & !(WS_EX_LAYERED.0 as isize));
            }
        }
    }
}

fn printed_snapshot(hwnd: HWND, win: Rf) -> Option<Arc<super::genie_funnel::Snap>> {
    let key = hwnd.0 as isize;
    let (send, receive) = std::sync::mpsc::sync_channel(1);
    std::thread::Builder::new().name("lucent-restore-snap".into()).spawn(move || {
        physical_pixels();
        let hwnd = HWND(key as *mut _);
        let deadline = Instant::now() + Duration::from_millis(120);
        while Instant::now() < deadline {
            if visible_bounds(hwnd).is_none() { break; }
            if let Some(snap) = super::genie_funnel::capture_printed(hwnd, win) {
                let _ = send.send(snap);
                break;
            }
            std::thread::sleep(Duration::from_millis(8));
        }
    }).ok()?;
    receive.recv_timeout(Duration::from_millis(130)).ok()
}

struct Playhead {
    phase: f32,
    sampled: Duration,
}

impl Playhead {
    fn step(&mut self, shown: Duration, total: Duration, minimize: bool) -> f32 {
        let delta = shown.saturating_sub(self.sampled).as_secs_f32() / total.as_secs_f32();
        self.sampled = self.sampled.max(shown);
        self.phase = clamp01(self.phase + if minimize { delta } else { -delta });
        self.phase
    }
}

fn play_mesh(hwnd: HWND, owner: &Owner, mesh: &dyn super::genie_funnel::Draw, ms: u64, restoring: bool, mut unseen: Option<Unseen>, focus: fn(HWND)) {
    let session = &owner.session;
    let mut head = Playhead { phase: if restoring { 1.0 } else { 0.0 }, sampled: Duration::ZERO };
    let mut direction = !restoring;
    let mut revealed = false;
    let mut focused = false;
    let mut refreshed = false;
    let mut preparing: Option<std::thread::JoinHandle<Option<Unseen>>> = None;
    let mut minimized = unsafe { IsIconic(hwnd).as_bool() };
    clock(ms, |shown, total| {
        if !unsafe { windows::Win32::UI::WindowsAndMessaging::IsWindow(Some(hwnd)).as_bool() } {
            MINIMIZED_TRANSITIONS.lock().remove(&owner.key);
            return (f32::from(session.minimize.load(Ordering::Acquire)), true);
        }
        let iconic = unsafe { IsIconic(hwnd).as_bool() };
        if preparing.is_none() && minimized != iconic {
            minimized = iconic;
            if !iconic && unseen.is_none() {
                unseen = Unseen::hide(hwnd);
            }
            session.minimize.store(iconic, Ordering::Release);
        }
        let minimize = session.minimize.load(Ordering::Acquire);
        let reversed = direction != minimize;
        if reversed {
            direction = minimize;
            session.landing.store(false, Ordering::Release);
            focused = false;
            if crate::perf::enabled() {
                crate::perf::log(&format!("genie direction hwnd={} minimize={minimize} phase={:.3}", owner.key, head.phase));
            }
        }
        if reversed && !minimize && minimized && preparing.is_none() {
            let key = owner.key;
            let hidden = unseen.take();
            preparing = std::thread::Builder::new().name("lucent-reverse".into()).spawn(move || {
                physical_pixels();
                let hwnd = HWND(key as *mut _);
                let hidden = hidden.or_else(|| Unseen::hide(hwnd));
                if hidden.is_some() { restore_window(hwnd); }
                hidden
            }).ok();
        } else if minimize && revealed {
            mesh.frame(0.0);
            minimize_window(hwnd);
            minimized = true;
            revealed = false;
        }
        let phase = head.step(shown, total, minimize);
        let endpoint = if minimize { phase == 1.0 } else { phase == 0.0 };
        if preparing.as_ref().is_some_and(|job| endpoint || job.is_finished()) && let Some(job) = preparing.take() {
            unseen = job.join().ok().flatten();
            minimized = unsafe { IsIconic(hwnd).as_bool() };
        }
        if !minimize && !minimized && !focused && phase <= 0.56 {
            focus(hwnd);
            focused = true;
        }
        if !minimize && unseen.is_some() && !refreshed && (0.25..=0.50).contains(&phase) {
            mesh.prepare_landing(hwnd);
            refreshed = true;
        }
        if !minimize && phase <= 0.09 {
            session.landing.store(true, Ordering::Release);
        }
        if phase == 0.0 && !minimize {
            let start = Instant::now();
            session.landing.store(true, Ordering::Release);
            if minimized { restore_window(hwnd); }
            minimized = false;
            drop(unseen.take());
            if !focused { focus(hwnd); }
            mesh.handoff(0.5);
            revealed = true;
            release_transitions(hwnd);
            crate::perf::log(&format!("genie handoff hwnd={} elapsed={:.2}ms", owner.key, start.elapsed().as_secs_f32() * 1000.0));
        } else {
            mesh.frame(phase);
            if phase == 1.0 && minimize {
                if !minimized && !unsafe { IsIconic(hwnd).as_bool() } {
                    minimize_window(hwnd);
                }
                minimized = wait_iconic(hwnd);
                drop(unseen.take());
                if minimized { keep_transitions_disabled(hwnd); } else { release_transitions(hwnd); }
            }
        }
        (phase, endpoint)
    }, |phase| {
        let done = owner.finish(phase == 1.0);
        if !done { set_transitions(hwnd, false); }
        done
    });
}

// ---------------------------------------------------------------------------------------------
// Dock icon click (moved from src-tauri's apps_enum shim)
// ---------------------------------------------------------------------------------------------

use super::apps_enum::{Activation, activation, focus};
use windows::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow};

/// Pointer down on a dock icon: when the click will minimize (the window is the foreground one),
/// the genie snapshot starts now instead of on release.
pub fn genie_prepare(hwnd_raw: i64) {
    let hwnd = HWND(hwnd_raw as isize as *mut core::ffi::c_void);
    if activation(hwnd) == Ok(Activation::Minimize) {
        prepare(hwnd);
    }
}

/// Taskbar semantics (`activation`): focused -> minimize, minimized -> restore + focus, background -> focus.
/// With `icon` (the dock icon's screen rect), minimize / restore run the genie animation.
pub fn activate_window(hwnd_raw: i64, icon: Option<[i32; 4]>) -> Result<(), String> {
    let hwnd = HWND(hwnd_raw as isize as *mut core::ffi::c_void);
    if icon.is_some() && reverse(hwnd_raw as isize) {
        return Ok(());
    }
    let icon = icon.map(|[left, top, right, bottom]| RECT { left, top, right, bottom }).filter(|r| r.right > r.left && r.bottom > r.top);
    match activation(hwnd)? {
        Activation::Restore => {
            unsafe {
                let _ = AllowSetForegroundWindow(ASFW_ANY);
            }
            match icon {
                Some(r) => restore(hwnd, r, focus),
                None => {
                    restore_window(hwnd);
                    focus(hwnd);
                }
            }
        }
        Activation::Minimize => match icon {
            Some(r) => minimize(hwnd, r),
            None => minimize_window(hwnd),
        },
        Activation::Focus => focus(hwnd),
    }
    Ok(())
}

fn physical_pixels() {
    use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext};
    unsafe { let _ = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2); }
}

fn spawn(hwnd: HWND, minimize: bool, reversible: bool, job: impl FnOnce(HWND, &Owner) + Send + 'static) {
    let key = hwnd.0 as isize;
    let Some(owner) = Owner::claim(key, minimize, reversible) else { return };
    let run = move || {
        physical_pixels();
        // Frames must not wait behind the dock's own work (app list refresh, glass redraw).
        unsafe {
            use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_HIGHEST};
            let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
        }
        job(HWND(key as *mut core::ffi::c_void), &owner);
    };
    let _ = std::thread::Builder::new().name("lucent-genie".into()).spawn(run);
}

/// Turns Windows' own minimize / restore transition off (`false`) or back on for `hwnd`. Never
/// sleeps: it is re-enabled once the genie has finished, so the animation thread never stalls.
/// False when Windows refuses (an elevated window, from this non-elevated process).
fn set_transitions(hwnd: HWND, enabled: bool) -> bool {
    let v = BOOL::from(!enabled);
    unsafe { DwmSetWindowAttribute(hwnd, DWMWA_TRANSITIONS_FORCEDISABLED, &v as *const BOOL as _, size_of::<BOOL>() as u32) }.is_ok()
}

/// Visible frame (no invisible resize borders) of a shown window.
fn visible_bounds(hwnd: HWND) -> Option<Rf> {
    let mut r = RECT::default();
    unsafe {
        if IsIconic(hwnd).as_bool() {
            return None;
        }
        DwmGetWindowAttribute(hwnd, DWMWA_EXTENDED_FRAME_BOUNDS, &mut r as *mut RECT as _, size_of::<RECT>() as u32).ok()?;
    }
    sane(Rf::from_rect(r))
}

/// Invisible DWM resize border (left, right, bottom) in physical pixels at `dpi` (7 px at 100%,
/// 11 px at 150%, 13 px at 175%, 14 px at 200% on Windows 10/11).
fn invisible_border_for_dpi(dpi: u32) -> f32 {
    use windows::Win32::UI::HiDpi::GetSystemMetricsForDpi;
    use windows::Win32::UI::WindowsAndMessaging::{SM_CXPADDEDBORDER, SM_CXSIZEFRAME};
    let dpi = dpi.max(96);
    let frame = unsafe { GetSystemMetricsForDpi(SM_CXSIZEFRAME, dpi) + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi) };
    if frame > 1 { (frame - 1) as f32 } else { (7.0 * dpi as f32 / 96.0).round() }
}

fn monitor_dpi(mon: windows::Win32::Graphics::Gdi::HMONITOR) -> u32 {
    use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
    let (mut x, mut y) = (96u32, 96u32);
    if unsafe { GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut x, &mut y) }.is_ok() && x >= 96 {
        x
    } else {
        96
    }
}

/// Where a minimized window comes back: its restore rectangle, or its monitor's work area if it was maximized.
fn restored_bounds(hwnd: HWND) -> Option<Rf> {
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromRect};
    let mut wp = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
    unsafe {
        GetWindowPlacement(hwnd, &mut wp).ok()?;
        let normal = wp.rcNormalPosition; // workspace coordinates
        let mon = MonitorFromRect(&normal, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !GetMonitorInfoW(mon, &mut mi).as_bool() {
            return None;
        }
        if wp.flags.0 & WPF_RESTORETOMAXIMIZED.0 != 0 {
            return sane(Rf::from_rect(mi.rcWork));
        }
        let (dx, dy) = ((mi.rcWork.left - mi.rcMonitor.left) as f32, (mi.rcWork.top - mi.rcMonitor.top) as f32);
        let r = Rf::from_rect(normal);
        let border = invisible_border_for_dpi(monitor_dpi(mon));
        sane(Rf { l: r.l + dx + border, t: r.t + dy, r: r.r + dx - border, b: r.b + dy - border })
    }
}

/// Monitor `(rcMonitor, rcWork)` containing the center of `r`.
fn monitor_info_of_rf(r: Rf) -> Option<(RECT, RECT)> {
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint};
    let pt = windows::Win32::Foundation::POINT {
        x: (0.5 * (r.l + r.r)).round() as i32,
        y: (0.5 * (r.t + r.b)).round() as i32,
    };
    unsafe {
        let mon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        GetMonitorInfoW(mon, &mut mi).as_bool().then_some((mi.rcMonitor, mi.rcWork))
    }
}

/// Pure geometry: remap a window rect `win` from `src_mon` into `dst_work` on another monitor,
/// preserving relative center and clamping size cleanly to `dst_work` (or filling `dst_work` when maximized).
fn remap_window_to_monitor(win: Rf, src_mon: RECT, dst_work: RECT, maximized: bool) -> Rf {
    if maximized {
        return Rf::from_rect(dst_work);
    }
    let dw = (dst_work.right - dst_work.left).max(40) as f32;
    let dh = (dst_work.bottom - dst_work.top).max(40) as f32;
    let w = (win.r - win.l).clamp(40.0, dw);
    let h = (win.b - win.t).clamp(40.0, dh);
    let sw = (src_mon.right - src_mon.left).max(1) as f32;
    let sh = (src_mon.bottom - src_mon.top).max(1) as f32;
    let fx = ((0.5 * (win.l + win.r) - src_mon.left as f32) / sw).clamp(0.0, 1.0);
    let fy = ((0.5 * (win.t + win.b) - src_mon.top as f32) / sh).clamp(0.0, 1.0);
    let cx = dst_work.left as f32 + fx * dw;
    let cy = dst_work.top as f32 + fy * dh;
    let l = (cx - 0.5 * w).clamp(dst_work.left as f32, dst_work.right as f32 - w);
    let t = (cy - 0.5 * h).clamp(dst_work.top as f32, dst_work.bottom as f32 - h);
    Rf { l, t, r: l + w, b: t + h }
}

/// When `icon` sits on a different monitor than `win`, returns `(target_win, dst_mon, dst_work, maximized)`.
fn cross_monitor_restore_target(hwnd: HWND, win: Rf, icon: Rf) -> Option<(Rf, RECT, RECT, bool)> {
    let (src_mon, _) = monitor_info_of_rf(win)?;
    let (dst_mon, dst_work) = monitor_info_of_rf(icon)?;
    if src_mon == dst_mon {
        return None;
    }
    let mut wp = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
    let maximized = unsafe { GetWindowPlacement(hwnd, &mut wp) }.is_ok() && (wp.flags.0 & WPF_RESTORETOMAXIMIZED.0 != 0);
    Some((remap_window_to_monitor(win, src_mon, dst_work, maximized), dst_mon, dst_work, maximized))
}

/// Updates a minimized window's `WINDOWPLACEMENT::rcNormalPosition` to `target` on `dst_mon` before
/// `SW_RESTORE`, so Windows wakes it directly on the clicked dock's monitor.
fn move_minimized_to_rect(hwnd: HWND, target: Rf, dst_mon: RECT, dst_work: RECT, maximized: bool) {
    use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONEAREST, MonitorFromRect};
    use windows::Win32::UI::HiDpi::{GetDpiForMonitor, GetSystemMetricsForDpi, MDT_EFFECTIVE_DPI};
    use windows::Win32::UI::WindowsAndMessaging::{SM_CXPADDEDBORDER, SM_CXSIZEFRAME, SetWindowPlacement};
    let mut wp = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
    if unsafe { GetWindowPlacement(hwnd, &mut wp) }.is_err() {
        return;
    }
    let dpi = unsafe {
        let mon = MonitorFromRect(&dst_mon, MONITOR_DEFAULTTONEAREST);
        let (mut x, mut y) = (96u32, 96u32);
        if GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut x, &mut y).is_ok() && x >= 96 { x } else { 96 }
    };
    let frame = unsafe { GetSystemMetricsForDpi(SM_CXSIZEFRAME, dpi) + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi) };
    let border = if maximized { 0 } else if frame > 1 { frame - 1 } else { (7.0 * dpi as f32 / 96.0).round() as i32 };
    let dx = dst_work.left - dst_mon.left;
    let dy = dst_work.top - dst_mon.top;
    wp.rcNormalPosition = RECT {
        left: target.l.round() as i32 - dx - border,
        top: target.t.round() as i32 - dy,
        right: target.r.round() as i32 - dx + border,
        bottom: target.b.round() as i32 - dy + border,
    };
    unsafe {
        let _ = SetWindowPlacement(hwnd, &wp);
    }
}

/// Extends `icon` to the monitor edge when the monitor's dock bar is auto-hidden / not shown, so
/// Genie and Suction pour cleanly off the screen edge instead of vanishing in mid-air.
fn effective_icon(icon: Rf) -> Rf {
    let bars = DOCK_BARS.lock();
    let cx = (0.5 * (icon.l + icon.r)).round() as i32;
    let cy = (0.5 * (icon.t + icon.b)).round() as i32;
    let has_visible_dock = bars.iter().any(|b| {
        b.hwnd != 0
            && b.pill.right > b.pill.left
            && b.pill.bottom > b.pill.top
            && cx >= b.monitor.left
            && cx < b.monitor.right
            && cy >= b.monitor.top
            && cy < b.monitor.bottom
    });
    drop(bars);
    if has_visible_dock {
        return icon;
    }
    let Some((mon, _)) = monitor_info_of_rf(icon) else { return icon };
    if (icon.t + icon.b) * 0.5 >= (mon.top + mon.bottom) as f32 * 0.5 {
        Rf { b: icon.b.max(mon.bottom as f32), ..icon }
    } else {
        Rf { t: icon.t.min(mon.top as f32), ..icon }
    }
}

fn sane(r: Rf) -> Option<Rf> {
    use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONULL, MonitorFromRect};
    if r.r - r.l < 40.0 || r.b - r.t < 40.0 || r.r - r.l >= 20_000.0 || r.b - r.t >= 20_000.0 {
        return None;
    }
    let rect = RECT { left: r.l.floor() as i32, top: r.t.floor() as i32, right: r.r.ceil() as i32, bottom: r.b.ceil() as i32 };
    unsafe { !MonitorFromRect(&rect, MONITOR_DEFAULTTONULL).is_invalid() }.then_some(r)
}

unsafe extern "system" fn overlay_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_NCHITTEST {
        return LRESULT(HTTRANSPARENT as isize);
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

/// Registers the click-through overlay class once (strips, funnel and freeze windows share it).
pub fn register_class() -> bool {
    static CLASS: Lazy<bool> = Lazy::new(|| unsafe {
        let instance = GetModuleHandleW(None).unwrap_or_default();
        RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(overlay_proc), hInstance: instance.into(), lpszClassName: w!("LucentGenie"), ..Default::default() }) != 0
    });
    *CLASS
}

struct Overlay {
    hwnd: HWND,
    thumbs: Vec<isize>,
    origin: (f32, f32),
    win: Rf,
    icon: Rf,
    style: Style,
    /// Source size in thumbnail coordinates (the source window's rect, borders included).
    src_frame: (f32, f32, f32, f32),
}

/// Visible frame of a shown window inside its thumbnail source (the window rect, invisible borders
/// included): (x, y, w, h). None while minimized, where that rect is meaningless.
fn source_frame(source: HWND) -> Option<(f32, f32, f32, f32)> {
    let mut wr = RECT::default();
    let mut fr = RECT::default();
    unsafe {
        if IsIconic(source).as_bool() {
            return None;
        }
        GetWindowRect(source, &mut wr).ok()?;
        DwmGetWindowAttribute(source, DWMWA_EXTENDED_FRAME_BOUNDS, &mut fr as *mut RECT as _, size_of::<RECT>() as u32).ok()?;
    }
    Some(((fr.left - wr.left) as f32, (fr.top - wr.top) as f32, (fr.right - fr.left) as f32, (fr.bottom - fr.top) as f32))
}

impl super::genie_funnel::Draw for Overlay {
    fn frame(&self, progress: f32) { Overlay::frame(self, progress); }
    fn prime(&self, progress: f32) -> bool {
        self.frame(progress);
        true
    }
    fn show(&self) -> bool { Overlay::show(self) }
    fn handoff(&self, _alpha: f32) { self.frame(0.0); }
}

impl Overlay {
    fn new(source: HWND, win: Rf, icon: Rf, style: Style) -> Option<Self> {
        if !register_class() {
            return None;
        }
        let (l, t) = (win.l.min(icon.l).floor(), win.t.min(icon.t).floor());
        let (r, b) = (win.r.max(icon.r).ceil(), win.b.max(icon.b).ceil());
        let border = invisible_border_for_dpi(super::os::dpi_for_window(source));
        let frame = source_frame(source).unwrap_or((border, 0.0, win.r - win.l, win.b - win.t));
        unsafe {
            let instance = GetModuleHandleW(None).ok()?;
            let hwnd = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT | WS_EX_NOREDIRECTIONBITMAP,
                w!("LucentGenie"),
                w!(""),
                WS_POPUP,
                l as i32,
                t as i32,
                (r - l) as i32,
                (b - t) as i32,
                None,
                None,
                Some(instance.into()),
                None,
            )
            .ok()?;
            // More strips = smoother curved sides (each strip is a flat band). Each costs one DWM call
            // per frame (~42 µs measured), so the count follows the refresh rate: 96 at 60 Hz, 82 at
            // 144 Hz, 49 at 240 Hz (≈ 50 % of a refresh), and strips stay ≥ 8 px of window each.
            // Genie, Pop and Glide move the window as one piece: a single thumbnail.
            let n = if matches!(style, Style::Genie | Style::Suck | Style::Pop | Style::Glide | Style::Windows) { 1 } else { strip_budget().min(((win.b - win.t) / 8.0) as usize).clamp(24, 96) };
            let mut thumbs = Vec::with_capacity(n);
            for _ in 0..n {
                match DwmRegisterThumbnail(hwnd, source) {
                    Ok(id) => thumbs.push(id),
                    Err(_) => {
                        thumbs.into_iter().for_each(|id| { let _ = DwmUnregisterThumbnail(id); });
                        let _ = DestroyWindow(hwnd);
                        return None;
                    }
                }
            }
            Some(Overlay { hwnd, thumbs, origin: (l, t), win, icon, style, src_frame: frame })
        }
    }

    fn show(&self) -> bool {
        show_below_dock(self.hwnd, self.icon);
        unsafe { DwmFlush().is_ok() }
    }

    fn frame(&self, p: f32) {
        let (fx, fy, fw, fh) = self.src_frame;
        let (ox, oy) = self.origin;
        let (list, alpha) = layout(self.style, self.win, self.icon, p, self.thumbs.len());
        for (s, &id) in list.iter().zip(&self.thumbs) {
            // DWM filters each scaled thumbnail with a soft, partly transparent edge, so touching strips
            // left hairlines of desktop between them (most visible just before a restore lands). Every
            // strip but the last runs 1 px into the next one, source and destination alike.
            let seam = if s.v1 < 1.0 { 1 } else { 0 };
            let props = DWM_THUMBNAIL_PROPERTIES {
                dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_RECTSOURCE | DWM_TNP_OPACITY | DWM_TNP_VISIBLE | DWM_TNP_SOURCECLIENTAREAONLY,
                rcDestination: RECT {
                    left: (s.dst.l - ox).round() as i32,
                    top: (s.dst.t - oy).round() as i32,
                    right: (s.dst.r - ox).round() as i32,
                    bottom: (s.dst.b - oy).round() as i32 + seam,
                },
                rcSource: RECT {
                    left: fx as i32,
                    top: (fy + s.v0 * fh).round() as i32,
                    right: (fx + fw) as i32,
                    bottom: ((fy + s.v1 * fh).round() as i32 + seam).min((fy + fh).round() as i32),
                },
                opacity: alpha,
                fVisible: BOOL::from(s.dst.b - s.dst.t >= 0.5),
                fSourceClientAreaOnly: BOOL::from(false),
            };
            unsafe {
                let _ = DwmUpdateThumbnailProperties(id, &props);
            }
        }
    }

    /// Runs the animation to its end, vsynced on DWM (`reverse`: icon -> window).
    fn run(&self, ms: u64, reverse: bool) {
        let ease = if reverse { self.style.restore_ease() } else { self.style.ease() };
        run_frames(ms, reverse, ease, |p| self.frame(p));
    }
}

/// Calls `draw(p)` once per DWM frame until the animation ends (`reverse`: p runs 1 -> 0), time
/// optionally eased by a cubic-bezier.
pub fn run_frames(ms: u64, reverse: bool, ease: Option<(f32, f32, f32, f32)>, draw: impl Fn(f32)) {
    clock(ms, |shown, total| {
        let progress = clamp01(shown.as_secs_f32() / total.as_secs_f32());
        let eased = ease.map_or(progress, |curve| bezier(curve, progress));
        draw(if reverse { 1.0 - eased } else { eased });
        (progress, progress >= 1.0)
    }, |_| true);
}

fn clock(ms: u64, mut frame: impl FnMut(Duration, Duration) -> (f32, bool), mut finish: impl FnMut(f32) -> bool) {
    {
        let start = Instant::now();
        let total = Duration::from_millis(ms.max(1));
        let mut last_cost = Duration::from_millis(2);
        // LUCENT_PERF=1: one line per frame (gap between draws, draw cost), one summary at the end.
        let trace = crate::perf::enabled();
        let (mut frames, mut slow, mut worst, mut prev) = (0u32, 0u32, 0.0f32, None::<Instant>);
        loop {
            // Sample the animation at the vblank this frame will actually be shown on: the first one
            // after the updates are sent (last frame's cost + margin), not the moment the loop woke
            // up; that drifts by a few ms per frame and reads as micro-stutter.
            let lead = last_cost + Duration::from_micros(500);
            let shown_at = next_vblank(lead).map_or_else(|| start.elapsed(), |at| at.saturating_duration_since(start));
            let t = Instant::now();
            let gap = prev.map_or(0.0, |p| t.duration_since(p).as_secs_f32() * 1e3);
            prev = Some(t);
            let (e, endpoint) = frame(shown_at, total);
            let cost = t.elapsed();
            // Decaying peak, not the last cost: one cheap frame after a heavy one aimed at a vblank the next
            // heavy frame missed, so the sampled time jumped back and forth (read as lag).
            last_cost = cost.min(Duration::from_millis(6)).max(last_cost.mul_f32(0.85));
            frames += 1;
            if trace && frames > 1 {
                slow += u32::from(gap > 20.0);
                worst = worst.max(gap);
                crate::perf::log(&format!("genie frame {frames:03} p={e:.3} gap={gap:.1}ms draw={:.2}ms", cost.as_secs_f32() * 1e3));
            }
            let finished = endpoint && finish(e);
            unsafe {
                let mut msg = MSG::default();
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                if DwmFlush().is_err() {
                    std::thread::sleep(Duration::from_millis(16));
                }
            }
            if finished {
                break;
            }
        }
        if trace {
            crate::perf::log(&format!("genie run done asked_ms={ms} frames={frames} slow={slow} worst_gap={worst:.1}ms total={:.0}ms", start.elapsed().as_secs_f32() * 1e3));
        }
    }
}

/// Strips that fit in ~50 % of one refresh at ~42 µs per DWM call (40 when DWM timing is unavailable).
/// Updates start right after a composition (`DwmFlush`), so half a refresh leaves a safe margin.
fn strip_budget() -> usize {
    use windows::Win32::System::Performance::QueryPerformanceFrequency;
    let mut freq = 0i64;
    let period_us = timing().and_then(|info| {
        unsafe { QueryPerformanceFrequency(&mut freq).ok()? };
        (freq > 0 && info.qpcRefreshPeriod > 0).then(|| info.qpcRefreshPeriod as f64 * 1e6 / freq as f64)
    });
    period_us.map_or(40, |us| strips_for_period(us))
}

fn strips_for_period(period_us: f64) -> usize {
    ((period_us * 0.5 / 42.0) as usize).clamp(40, 96)
}

fn timing() -> Option<windows::Win32::Graphics::Dwm::DWM_TIMING_INFO> {
    use windows::Win32::Graphics::Dwm::{DWM_TIMING_INFO, DwmGetCompositionTimingInfo};
    let mut info = DWM_TIMING_INFO { cbSize: size_of::<DWM_TIMING_INFO>() as u32, ..Default::default() };
    unsafe { DwmGetCompositionTimingInfo(HWND::default(), &mut info) }.ok().map(|_| info)
}

/// The first vblank at least `lead` from now, as an `Instant` (DWM reports QPC ticks).
fn next_vblank(lead: Duration) -> Option<Instant> {
    use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
    let info = timing()?;
    let (mut now, mut freq) = (0i64, 0i64);
    unsafe {
        QueryPerformanceCounter(&mut now).ok()?;
        QueryPerformanceFrequency(&mut freq).ok()?;
    }
    let period = info.qpcRefreshPeriod as i64;
    if freq <= 0 || period <= 0 {
        return None;
    }
    let ready = now + (lead.as_nanos() as i128 * freq as i128 / 1_000_000_000) as i64;
    let mut vblank = info.qpcVBlank as i64;
    while vblank <= ready {
        vblank += period;
    }
    Some(Instant::now() + Duration::from_nanos(((vblank - now) as i128 * 1_000_000_000 / freq as i128) as u64))
}

impl Drop for Overlay {
    fn drop(&mut self) {
        unsafe {
            for &id in &self.thumbs {
                let _ = DwmUnregisterThumbnail(id);
            }
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Title-bar minimize button
// ---------------------------------------------------------------------------------------------

/// Per-monitor dock icon rects of every listed window: `hwnd -> [(monitor_rect, icon_rect)]`.
/// Storing all monitors' dock rects allows title-bar minimize and external restores to target the
/// window's *live* monitor even after dragging the window between monitors without touching the dock.
static ICONS: Lazy<Mutex<std::collections::HashMap<isize, Vec<(RECT, RECT)>>>> =
    Lazy::new(|| Mutex::new(std::collections::HashMap::new()));
/// Live dock bar windows and their opaque screen areas (pill + any open preview/tooltip/flyout card),
/// used both for occlusion checks and for placing animation overlays strictly behind the dock.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DockBar {
    pub hwnd: isize,
    pub monitor: RECT,
    pub edge: DockEdge,
    pub blocked: bool,
    pub pill: RECT,
    pub card: Option<RECT>,
}

impl DockBar {
    fn contains(&self, icon: Rf) -> bool {
        let center_x = (icon.l + icon.r) * 0.5;
        let center_y = (icon.t + icon.b) * 0.5;
        (self.monitor.left as f32..self.monitor.right as f32).contains(&center_x)
            && (self.monitor.top as f32..self.monitor.bottom as f32).contains(&center_y)
    }

    fn visible(&self) -> bool {
        self.hwnd != 0 && self.pill.right > self.pill.left && self.pill.bottom > self.pill.top
    }
}

fn blocked(icon: Rf) -> bool {
    DOCK_BARS.lock().iter().find(|bar| bar.contains(icon)).map_or_else(super::dock::overlays_hidden, |bar| bar.blocked)
}
static DOCK_BARS: Lazy<Mutex<Vec<DockBar>>> = Lazy::new(|| Mutex::new(Vec::new()));
/// Window whose minimize button is being pressed (set on button down, checked on button up).
struct Press {
    key: isize,
    kind: MinButton,
    origin: windows::Win32::Foundation::POINT,
    release: Option<CaptionRelease>,
}

impl Press {
    fn native_target(&self, point: windows::Win32::Foundation::POINT) -> Option<(HWND, RECT, MinButton)> {
        use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
        let hwnd = unsafe { GetForegroundWindow() };
        if hwnd.0 as isize != self.key || !self.release.as_ref()?.confirmed(self.origin, point) { return None; }
        let icon = icon_for_window(hwnd)?;
        (!blocked(Rf::from_rect(icon))).then_some((hwnd, icon, MinButton::Slot))
    }
}

struct CaptionRelease {
    mesh: mpsc::Sender<(MinButton, Instant, Owner)>,
    bridge: mpsc::Sender<(MinButton, Instant, Arc<Session>)>,
    primed: Arc<AtomicBool>,
    button: Arc<OnceLock<RECT>>,
}

impl CaptionRelease {
    fn confirmed(&self, down: windows::Win32::Foundation::POINT, up: windows::Win32::Foundation::POINT) -> bool {
        self.button.get().is_some_and(|rect| [down, up].iter().all(|point|
            (rect.left..rect.right).contains(&point.x) && (rect.top..rect.bottom).contains(&point.y)))
    }

    fn send(self, message: (MinButton, Instant, Owner)) -> Result<(), ()> {
        message.2.session.waiting_for_app.store(true, Ordering::Release);
        if !self.primed.load(Ordering::Acquire) {
            let _ = self.bridge.send((message.0, message.1, message.2.session.clone()));
        }
        self.mesh.send(message).map_err(|_| ())
    }
}

static PRESSED: Lazy<Mutex<Option<Press>>> = Lazy::new(|| Mutex::new(None));
static CAPTION_WARM: Mutex<Option<(Instant, Press, Rf, RECT)>> = Mutex::new(None);
/// Bulk minimize / restore burst suppression (Show Desktop button, Win+D, Win+M).
static SUPPRESS_EXTERNAL_UNTIL: Lazy<Mutex<Option<Instant>>> = Lazy::new(|| Mutex::new(None));
static LAST_EXT_MIN: Lazy<Mutex<Option<Instant>>> = Lazy::new(|| Mutex::new(None));
static LAST_EXT_RES: Lazy<Mutex<Option<Instant>>> = Lazy::new(|| Mutex::new(None));
const BULK_BURST_WINDOW: Duration = Duration::from_millis(120);
const BULK_SUPPRESS_DURATION: Duration = Duration::from_millis(800);

/// How sure the hook is that a press is on a minimize button.
#[derive(Clone, Copy, PartialEq, Debug)]
enum MinButton {
    /// The window said so (`HTMINBUTTON`): the overlay can go up before the app even minimizes.
    Reported,
    /// The window draws its own buttons and answers "client" (Windows Terminal, Task Manager,
    /// Electron apps): the press is in the usual minimize slot, so only a real minimize counts.
    Slot,
}

/// Could `(x, y)` be the minimize button of a window that draws its own caption buttons (answers "client")?
fn in_min_slot(frame: RECT, x: i32, y: i32, scale: f32) -> bool {
    let px = |v: f32| (v * scale).round() as i32;
    y >= frame.top && y < frame.top + px(40.0) && (px(64.0)..=px(144.0)).contains(&(frame.right - x))
}

pub fn set_icon_rects(rects: impl IntoIterator<Item = (isize, RECT, RECT)>) {
    let mut map: std::collections::HashMap<isize, Vec<(RECT, RECT)>> = std::collections::HashMap::new();
    for (hwnd, mon, icon) in rects {
        map.entry(hwnd).or_default().push((mon, icon));
    }
    *ICONS.lock() = map;
}

/// Call before invoking Windows' Show Desktop / Minimize-All toggle so all windows animate cleanly
/// with Windows' synchronized transition instead of spawning overlapping per-window overlays.
pub fn begin_bulk_toggle() {
    *SUPPRESS_EXTERNAL_UNTIL.lock() = Some(Instant::now() + BULK_SUPPRESS_DURATION);
    release_all_minimized_transitions();
}

fn external_suppressed() -> bool {
    let mut guard = SUPPRESS_EXTERNAL_UNTIL.lock();
    if let Some(until) = *guard {
        if Instant::now() < until {
            return true;
        }
        *guard = None;
    }
    false
}

fn pick_monitor_icon(entries: &[(RECT, RECT)], mon: Option<RECT>) -> Option<RECT> {
    if let Some(m) = mon {
        if let Some((_, r)) = entries.iter().find(|(em, _)| *em == m) {
            return Some(*r);
        }
    }
    entries.first().map(|(_, r)| *r)
}

fn live_monitor_rect_of(hwnd: HWND) -> Option<RECT> {
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromRect, MonitorFromWindow};
    unsafe {
        let mon = if IsIconic(hwnd).as_bool() {
            let mut wp = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
            GetWindowPlacement(hwnd, &mut wp).ok()?;
            MonitorFromRect(&wp.rcNormalPosition, MONITOR_DEFAULTTONEAREST)
        } else {
            MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST)
        };
        let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        GetMonitorInfoW(mon, &mut mi).as_bool().then_some(mi.rcMonitor)
    }
}

fn icon_for_window(hwnd: HWND) -> Option<RECT> {
    let map = ICONS.try_lock()?;
    let entries = map.get(&(hwnd.0 as isize))?;
    pick_monitor_icon(entries, live_monitor_rect_of(hwnd))
}

fn dock_hwnd_in(bars: &[DockBar], icon: Rf) -> Option<HWND> {
    let bar = bars.iter().find(|bar| bar.visible() && bar.contains(icon))?;
    Some(HWND(bar.hwnd as *mut core::ffi::c_void))
}

/// Shows an animation overlay window (`LucentGenie`) without activating it, positioned strictly
/// behind the monitor's visible topmost dock bar (so dock icons occlude the animation just like
/// macOS / MyDockFinder) while remaining in the topmost band above all normal app windows.
pub fn show_below_dock(hwnd: HWND, icon: Rf) {
    use windows::Win32::UI::WindowsAndMessaging::{
        IsWindow, IsWindowVisible, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_SHOWWINDOW, SetWindowPos,
    };
    let dock = dock_hwnd_in(&DOCK_BARS.lock(), icon);
    if let Some(dock) = dock {
        let valid_topmost = unsafe {
            IsWindow(Some(dock)).as_bool()
                && IsWindowVisible(dock).as_bool()
                && (GetWindowLongPtrW(dock, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0) != 0
        };
        if valid_topmost {
            let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_SHOWWINDOW;
            if unsafe { SetWindowPos(hwnd, Some(dock), 0, 0, 0, 0, flags) }.is_ok() {
                return;
            }
        }
    }
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    }
}

/// Dock icon rect `[left, top, right, bottom]` of `hwnd` on the monitor `hwnd` currently resides on.
pub fn icon_rect_of(hwnd: HWND) -> Option<[i32; 4]> {
    let r = icon_for_window(hwnd)?;
    Some([r.left, r.top, r.right, r.bottom])
}

/// Recently cleared dock card / hover preview rects kept for a brief grace window so `BitBlt` never
/// captures a fading hover preview card that DWM has not yet finished erasing from screen.
static RECENT_CARDS: Lazy<Mutex<Vec<(RECT, Instant)>>> = Lazy::new(|| Mutex::new(Vec::new()));
const CARD_CLEAR_GRACE: Duration = Duration::from_millis(60);

pub fn set_dock_bars(bars: impl IntoIterator<Item = DockBar>) {
    let next: Vec<DockBar> = bars.into_iter().collect();
    let now = Instant::now();
    let mut prev = DOCK_BARS.lock();
    let mut recent = RECENT_CARDS.lock();
    recent.retain(|(_, at)| now.duration_since(*at) < CARD_CLEAR_GRACE);
    for old in prev.iter() {
        if let Some(old_card) = old.card {
            let still_same = next.iter().any(|b| b.hwnd == old.hwnd && b.card == Some(old_card));
            if !still_same {
                recent.push((old_card, now));
            }
        }
    }
    *prev = next;
}

pub(crate) fn dock_bars_snapshot() -> Vec<DockBar> {
    DOCK_BARS.lock().clone()
}

pub(crate) fn recent_dock_cards() -> Vec<RECT> {
    let now = Instant::now();
    let mut recent = RECENT_CARDS.lock();
    recent.retain(|(_, at)| now.duration_since(*at) < CARD_CLEAR_GRACE);
    recent.iter().map(|(r, _)| *r).collect()
}

/// One of the dock's icons on screen (Settings preview target), if the dock reported any.
pub fn any_icon() -> Option<RECT> {
    ICONS.lock().values().flat_map(|v| v.iter().map(|(_, r)| *r)).min_by_key(|r| r.left)
}

/// Called from `sentinel` on `EVENT_SYSTEM_MINIMIZESTART`: keep Windows' own restore transition off
/// while a dock-listed window stays minimized, so restoring it via native Alt+Tab will not flash
/// Windows' zoom animation before Lucent plays its reverse animation.
pub fn on_external_minimize(hwnd: HWND) {
    if !title_bar_hook_on() || external_suppressed() {
        return;
    }
    let key = hwnd.0 as isize;
    if let Some(sessions) = SESSIONS.try_lock() {
        if let Some(session) = sessions.get(&key) {
            session.iconic_event.store(true, Ordering::Release);
            return;
        }
    } else {
        return;
    }
    // Multiple windows minimizing within 120 ms = Show Desktop / Win+D / Win+M bulk minimize.
    let now = Instant::now();
    if let Some(mut last) = LAST_EXT_MIN.try_lock() {
        let burst = last.is_some_and(|t| now.duration_since(t) < BULK_BURST_WINDOW);
        *last = Some(now);
        if burst {
            drop(last);
            begin_bulk_toggle();
            return;
        }
    }
    if ICONS.try_lock().is_some_and(|m| m.contains_key(&key)) && set_transitions(hwnd, false) {
        MINIMIZED_TRANSITIONS.lock().insert(key);
    }
}

/// Called from `sentinel` on `EVENT_SYSTEM_MINIMIZEEND`: when a minimized window is woken externally
/// (for instance via Windows' native Alt+Tab or Win+Tab), play Lucent's reverse restore animation out
/// of its dock icon. Never blocks the sentinel hook thread.
pub fn on_external_restore(hwnd: HWND) {
    let style = style();
    let Some(sessions) = SESSIONS.try_lock() else { return };
    if sessions.contains_key(&(hwnd.0 as isize)) { return; }
    drop(sessions);
    if !title_bar_hook_on() || style == Style::Instant || external_suppressed() {
        release_transitions(hwnd);
        return;
    }
    // Multiple windows restoring within 120 ms (or while another restore is running) = Show Desktop /
    // Win+D restore-all burst: let Windows restore them smoothly without overlapping overlays.
    let now = Instant::now();
    if let Some(mut last) = LAST_EXT_RES.try_lock() {
        let burst = last.is_some_and(|t| now.duration_since(t) < BULK_BURST_WINDOW);
        *last = Some(now);
        if burst {
            drop(last);
            begin_bulk_toggle();
            release_transitions(hwnd);
            return;
        }
    }
    let Some(icon) = icon_for_window(hwnd).filter(|rect| !blocked(Rf::from_rect(*rect))) else {
        release_transitions(hwnd);
        return;
    };
    let icon_rf = Rf::from_rect(icon);
    let Some(unseen) = Unseen::hide(hwnd) else {
        release_transitions(hwnd);
        return;
    };
    let ms = style.ms(true);
    spawn(hwnd, false, style.uses_funnel(), move |h, owner| {
        let Some(win) = visible_bounds(h).or_else(|| restored_bounds(h)) else {
            drop(unseen);
            release_transitions(h);
            return;
        };
        if style.uses_funnel() {
            let context = AnimationContext::new(h, win, icon_rf);
            let snap = super::genie_funnel::recall(h, win).map(|(_, snap)| snap).or_else(|| printed_snapshot(h, win));
            if let Some(funnel) = snap.and_then(|snap| super::genie_funnel::open(style, context, snap)) {
                funnel.frame(1.0);
                if funnel.show() {
                    play_mesh(h, owner, &*funnel, ms, true, Some(unseen), |_| {});
                    return;
                }
            }
        } else if let Some(overlay) = Overlay::new(h, win, effective_icon(icon_rf), style) {
            overlay.frame(1.0);
            overlay.show();
            overlay.run(ms, true);
            let freeze = Freeze::capture(&win);
            drop(overlay);
            owner.session.landing.store(true, Ordering::Release);
            drop(unseen);
            if let Some(freeze) = freeze {
                freeze.hold_and_fade(HOLD, FADE);
            }
            release_transitions(h);
            return;
        }
        drop(unseen);
        release_transitions(h);
    });
}

/// `WM_NCHITTEST` answer for a click on a window's own minimize button.
const HTMINBUTTON: usize = 8;

/// Hook thread id: 0 = no hook, `HOOK_STARTING` = spawned, not running yet.
static HOOK_THREAD: AtomicU32 = AtomicU32::new(0);
const HOOK_STARTING: u32 = u32::MAX;

/// Low-level mouse hook on its own thread: a click on a dock-listed window's minimize button turns
/// Windows' transition off for that window *before* the app gets the click, so the genie replaces it.
/// The hook only reads: every event is passed on unchanged, with a 4 ms
/// abort-if-hung hit test only for presses near a listed window's top-right corner.
/// It exists only while `macosWindowAnimation` is on (with it off nothing global is installed), and
/// `false` (setting turned off, app exit) unhooks it on its own thread. Idempotent.
/// Bug report: whether the title-bar minimize hook is installed.
pub fn title_bar_hook_on() -> bool {
    HOOK_THREAD.load(Ordering::SeqCst) != 0
}

pub fn set_title_bar_hook(enabled: bool) {
    use windows::Win32::UI::WindowsAndMessaging::{PostThreadMessageW, WM_QUIT};
    if !enabled {
        let tid = HOOK_THREAD.swap(0, Ordering::SeqCst);
        if tid != 0 && tid != HOOK_STARTING {
            unsafe {
                let _ = PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0));
            }
        }
        *PRESSED.lock() = None;
        *CAPTION_WARM.lock() = None;
        release_all_minimized_transitions();
        return;
    }
    if HOOK_THREAD.compare_exchange(0, HOOK_STARTING, Ordering::SeqCst, Ordering::SeqCst).is_err() {
        return;
    }
    let spawned = std::thread::Builder::new().name("lucent-minbutton".into()).spawn(|| unsafe {
        physical_pixels();
        use windows::Win32::System::Threading::GetCurrentThreadId;
        use windows::Win32::UI::WindowsAndMessaging::{GetMessageW, PM_NOREMOVE, SetWindowsHookExW, UnhookWindowsHookEx, WH_MOUSE_LL, WM_USER};
        // A message queue must exist before anyone can post WM_QUIT to this thread.
        let mut msg = MSG::default();
        let _ = PeekMessageW(&mut msg, None, WM_USER, WM_USER, PM_NOREMOVE);
        let tid = GetCurrentThreadId();
        if HOOK_THREAD.compare_exchange(HOOK_STARTING, tid, Ordering::SeqCst, Ordering::SeqCst).is_err() {
            return; // turned off before it started
        }
        super::working_set::prioritize_input_hook_thread();
        let instance = GetModuleHandleW(None).unwrap_or_default();
        if let Ok(hook) = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_proc), Some(instance.into()), 0) {
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            let _ = UnhookWindowsHookEx(hook);
        }
        let _ = HOOK_THREAD.compare_exchange(tid, 0, Ordering::SeqCst, Ordering::SeqCst);
    });
    if spawned.is_err() {
        HOOK_THREAD.store(0, Ordering::SeqCst);
    }
}



fn warm_caption(point: windows::Win32::Foundation::POINT) {
    use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
    static PROBE: Mutex<Option<Instant>> = Mutex::new(None);
    let Some(mut probe) = PROBE.try_lock() else { return };
    if probe.is_some_and(|last| last.elapsed() < Duration::from_millis(32)) { return; }
    *probe = Some(Instant::now());
    let Some(mut warm) = CAPTION_WARM.try_lock() else { return };
    if let Some((started, press, _, _)) = warm.as_ref() {
        if point.x.abs_diff(press.origin.x) <= 48 && point.y.abs_diff(press.origin.y) <= 32 && started.elapsed() < Duration::from_secs(2) { return; }
        *warm = None;
    }
    let hwnd = unsafe { GetForegroundWindow() };
    let mut frame = RECT::default();
    if unsafe { GetWindowRect(hwnd, &mut frame) }.is_err() || !(0..=480).contains(&(frame.right - point.x)) || !(0..=128).contains(&(point.y - frame.top)) { return; }
    let Some(icon) = icon_for_window(hwnd) else { return };
    let Some(bounds) = visible_bounds(hwnd) else { return };
    let scale = super::os::dpi_for_window(hwnd).max(96) as f32 / 96.0;
    frame.right = bounds.r as i32;
    frame.top = bounds.t as i32;
    if !in_min_slot(frame, point.x, point.y, scale) || !((94.0 * scale) as i32..=(138.0 * scale) as i32).contains(&(frame.right - point.x)) || blocked(Rf::from_rect(icon)) { return; }
    if let Some(release) = prepare_caption(hwnd, icon) {
        let press = Press { key: hwnd.0 as isize, origin: point, kind: MinButton::Slot, release: Some(release) };
        *warm = Some((Instant::now(), press, bounds, icon));
    }
}

unsafe extern "system" fn mouse_proc(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    use windows::Win32::UI::WindowsAndMessaging::{CallNextHookEx, HC_ACTION, MSLLHOOKSTRUCT, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE};
    if code == HC_ACTION as i32 && wp.0 as u32 == WM_MOUSEMOVE && let Some(mut state) = PRESSED.try_lock() {
        let point = unsafe { (*(lp.0 as *const MSLLHOOKSTRUCT)).pt };
        if let Some(press) = state.as_ref() {
            if point.x.abs_diff(press.origin.x) > 48 || point.y.abs_diff(press.origin.y) > 32 { *state = None; }
        } else if style().uses_funnel() {
            drop(state);
            warm_caption(point);
        }
    }
    if code == HC_ACTION as i32 && (wp.0 as u32 == WM_LBUTTONDOWN || wp.0 as u32 == WM_LBUTTONUP) {
        let info = unsafe { &*(lp.0 as *const MSLLHOOKSTRUCT) };
        let target = min_button_under(info.pt);
        if wp.0 as u32 == WM_LBUTTONDOWN {
            let warm = CAPTION_WARM.lock().take();
            let candidate = target.or_else(|| {
                let (at, press, bounds, _) = warm.as_ref()?;
                if at.elapsed() >= Duration::from_millis(350) { return None; }
                let candidate = press.native_target(info.pt)?;
                (visible_bounds(candidate.0) == Some(*bounds)).then_some(candidate)
            });
            *PRESSED.lock() = candidate.map(|(hwnd, icon, kind)| {
                let key = hwnd.0 as isize;
                let release = if style().uses_funnel() {
                    warm.filter(|(at, press, bounds, target)| press.key == key && at.elapsed() < Duration::from_millis(350)
                        && *target == icon && visible_bounds(hwnd) == Some(*bounds))
                        .and_then(|(_, press, _, _)| press.release).or_else(|| prepare_caption(hwnd, icon))
                } else { None };
                if crate::perf::enabled() { crate::perf::log(&format!("genie caption down hwnd={key} kind={kind:?}")); }
                Press { key, kind, origin: info.pt, release }
            });
        } else if let Some(pressed) = PRESSED.lock().take() {
            let candidate = target.or_else(|| pressed.native_target(info.pt));
            if let Some((hwnd, icon, kind)) = candidate.filter(|(h, _, _)| h.0 as isize == pressed.key) {
                if let Some(release) = pressed.release {
                    if let Some(owner) = Owner::claim(pressed.key, true, true) {
                        set_transitions(hwnd, false);
                        let reported = (pressed.kind == MinButton::Reported && kind == MinButton::Reported)
                            || release.confirmed(pressed.origin, info.pt);
                        let kind = if target.is_some() && reported { MinButton::Reported } else { MinButton::Slot };
                        if release.send((kind, Instant::now(), owner)).is_err() {
                            release_transitions(hwnd);
                        }
                    }
                } else if !style().uses_funnel() {
                    on_minimize_click(hwnd, icon, kind);
                }
            }
        }
    }
    unsafe { CallNextHookEx(None, code, wp, lp) }
}

/// The dock-listed top-level window whose minimize button is under `pt`, with its dock icon.
fn min_button_under(pt: windows::Win32::Foundation::POINT) -> Option<(HWND, RECT, MinButton)> {
    use windows::Win32::UI::WindowsAndMessaging::{GA_ROOT, GetAncestor, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_NCHITTEST, WindowFromPoint};
    // Dock hidden behind a fullscreen app: no genie toward it (its top-most overlay would draw over the game).
    // An auto-hidden dock keeps its resting icon rects: the window lands where the dock comes back.
    unsafe {
        let under = WindowFromPoint(pt);
        let root = GetAncestor(under, GA_ROOT);
        let icon = icon_for_window(root)?;
        if blocked(Rf::from_rect(icon)) { return None; }
        // Caption buttons sit in the top-right corner: skip the hit test for every other click.
        let mut frame = RECT::default();
        DwmGetWindowAttribute(root, DWMWA_EXTENDED_FRAME_BOUNDS, &mut frame as *mut RECT as _, size_of::<RECT>() as u32).ok()?;
        if pt.y - frame.top > 96 || frame.right - pt.x > 480 {
            return None;
        }
        let xy = ((pt.y as u16 as u32) << 16 | pt.x as u16 as u32) as isize;
        let hit = |h: HWND| {
            let mut out = 0usize;
            let sent = SendMessageTimeoutW(h, WM_NCHITTEST, WPARAM(0), LPARAM(xy), SMTO_ABORTIFHUNG, 4, Some(&mut out));
            (sent.0 != 0).then_some(out)
        };
        // The window right under the cursor first: WinUI / UWP title bars answer from a child window.
        for result in [if under != root { hit(under) } else { None }, hit(root)].into_iter().flatten() {
            use windows::Win32::UI::WindowsAndMessaging::{HTCLOSE, HTMAXBUTTON, HTHELP};
            if result == HTMINBUTTON { return Some((root, icon, MinButton::Reported)); }
            if [HTCLOSE, HTMAXBUTTON, HTHELP].contains(&(result as u32)) { return None; }
        }
        let scale = super::os::dpi_for_window(root).max(96) as f32 / 96.0;
        in_min_slot(frame, pt.x, pt.y, scale).then_some((root, icon, MinButton::Slot))
    }
}

fn native_minimize_rect(hwnd: HWND) -> Option<RECT> {
    use windows::Win32::UI::Controls::{STATE_SYSTEM_INVISIBLE, STATE_SYSTEM_OFFSCREEN, STATE_SYSTEM_UNAVAILABLE};
    use windows::Win32::UI::WindowsAndMessaging::{GetWindowThreadProcessId, SMTO_ABORTIFHUNG, SendMessageTimeoutW, TITLEBARINFOEX, WM_GETTITLEBARINFOEX};
    let mut process = 0;
    if unsafe { GetWindowThreadProcessId(hwnd, Some(&mut process)) } == 0 || process == std::process::id() { return None; }
    let mut info = TITLEBARINFOEX { cbSize: size_of::<TITLEBARINFOEX>() as u32, ..Default::default() };
    let sent = unsafe {
        SendMessageTimeoutW(hwnd, WM_GETTITLEBARINFOEX, WPARAM(0), LPARAM(std::ptr::from_mut(&mut info) as isize), SMTO_ABORTIFHUNG, 12, None)
    };
    let ignored = STATE_SYSTEM_INVISIBLE.0 | STATE_SYSTEM_OFFSCREEN.0 | STATE_SYSTEM_UNAVAILABLE.0;
    let rect = info.rgrect[2];
    (sent.0 != 0 && info.rgstate[2] & ignored == 0 && rect.right > rect.left && rect.bottom > rect.top
        && rect.right <= info.rgrect[5].left && (info.rgrect[3].right <= info.rgrect[3].left || rect.right <= info.rgrect[3].left))
        .then_some(rect)
}

fn prepare_caption(hwnd: HWND, icon: RECT) -> Option<CaptionRelease> {
    let key = hwnd.0 as isize;
    let win = visible_bounds(hwnd)?;
    let style = style();
    let icon = Rf::from_rect(icon);
    let pressed = Instant::now();
    let (mesh, receive) = mpsc::channel();
    let (bridge, request) = mpsc::channel();
    let primed = Arc::new(AtomicBool::new(false));
    let button = Arc::new(OnceLock::new());
    let release = CaptionRelease { mesh, bridge, primed: primed.clone(), button: button.clone() };
    std::thread::Builder::new().name("lucent-caption".into()).spawn(move || {
        physical_pixels();
        let hwnd = HWND(key as *mut _);
        crate::perf::log(&format!("genie caption prepare hwnd={key}"));
        let context = AnimationContext::new(hwnd, win, icon);
        let budget = composition_period();
        let (send, capture) = mpsc::sync_channel(1);
        let (covered, coverage) = mpsc::sync_channel(1);
        let _ = std::thread::Builder::new().name("lucent-caption-snap".into()).spawn(move || {
            physical_pixels();
            let hwnd = HWND(key as *mut _);
            if visible_bounds(hwnd) == Some(win) {
                let image = super::genie_funnel::capture(hwnd, win).filter(|_| visible_bounds(hwnd) == Some(win));
                crate::perf::log(&format!("genie caption snapshot hwnd={key} ms={:.2}", pressed.elapsed().as_secs_f32() * 1000.0));
                let Some(snap) = image else { return };
                if send.send(snap.clone()).is_err() { return; }
                let Some(still) = super::genie_funnel::Funnel::still(context, snap) else { return };
                let Ok((kind, released, session)) = request.recv_timeout(Duration::from_secs(5)) else { return };
                let mut visible = released;
                while kind == MinButton::Slot && !unsafe { IsIconic(hwnd).as_bool() } && !session.iconic_event.load(Ordering::Acquire) {
                    if released.elapsed() >= Duration::from_millis(500) || !session.waiting_for_app.load(Ordering::Acquire) { return; }
                    visible = Instant::now();
                    std::thread::sleep(Duration::from_millis(1));
                }
                if !session.waiting_for_app.load(Ordering::Acquire)
                    || !unsafe { windows::Win32::UI::WindowsAndMessaging::IsWindow(Some(hwnd)).as_bool() }
                    || (unsafe { IsIconic(hwnd).as_bool() } && visible.elapsed() >= budget) || !still.show() { return; }
                crate::perf::log(&format!("genie caption bridge hwnd={key} ms={:.2}", released.elapsed().as_secs_f32() * 1000.0));
                let (guard, submitted) = mpsc::channel::<()>();
                if covered.send(guard).is_ok() { let _ = submitted.recv_timeout(Duration::from_millis(500)); }
            }
        });
        if let Some(rect) = native_minimize_rect(hwnd) { let _ = button.set(rect); }
        let mut ready = None;
        let mut picture = None;
        let (kind, released, owner) = loop {
            match receive.recv_timeout(Duration::from_millis(2)) {
                Ok(message) => break message,
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
                Err(_) => {}
            }
            if pressed.elapsed() > Duration::from_secs(5) { return; }
            if picture.is_none() && let Ok(snap) = capture.try_recv() {
                picture = Some(snap.clone());
                if let Some(mesh) = super::genie_funnel::open(style, context, snap) {
                    let success = mesh.prime(0.0);
                    primed.store(success, Ordering::Release);
                    crate::perf::log(&format!("genie caption prime hwnd={key} ok={success} ms={:.2}", pressed.elapsed().as_secs_f32() * 1000.0));
                    ready = Some(mesh);
                }
            }
        };
        crate::perf::log(&format!("genie caption up hwnd={key} kind={kind:?} prepare_ms={:.2}", released.duration_since(pressed).as_secs_f32() * 1000.0));
        let ms = style.ms(false);
        let mut last_visible = released;
        let deadline = released + Duration::from_millis(500);
        let mut shown = false;
        let mut bridge = None;
        loop {
            let iconic = unsafe { IsIconic(hwnd).as_bool() };
            if !shown && bridge.is_none() && (kind == MinButton::Reported || iconic || owner.session.iconic_event.load(Ordering::Acquire)) {
                if (!iconic || last_visible.elapsed() < budget) && primed.load(Ordering::Acquire) && let Some(mesh) = &ready {
                    shown = mesh.show();
                }
                if !shown {
                    bridge = coverage.recv_timeout(budget * 4).ok();
                    if picture.is_none() { picture = capture.try_recv().ok(); }
                }
                if shown || bridge.is_some() {
                    crate::perf::log(&format!("genie caption composed hwnd={key} mesh={shown} bridge={} ms={:.2}", bridge.is_some(), released.elapsed().as_secs_f32() * 1000.0));
                }
            }
            if iconic { break; }
            last_visible = Instant::now();
            if Instant::now() >= deadline || !unsafe { windows::Win32::UI::WindowsAndMessaging::IsWindow(Some(hwnd)).as_bool() } {
                crate::perf::log("genie caption cancelled");
                release_transitions(hwnd);
                return;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        owner.session.waiting_for_app.store(false, Ordering::Release);
        drop(coverage);
        crate::perf::log(&format!("genie caption iconic hwnd={key} ms={:.2}", released.elapsed().as_secs_f32() * 1000.0));
        if !shown && bridge.is_none() {
            crate::perf::log("genie caption late");
            if let Some(snap) = picture { super::genie_funnel::remember(hwnd, win, snap); }
            if owner.session.minimize.load(Ordering::Acquire) {
                keep_transitions_disabled(hwnd);
            } else {
                restore_window(hwnd);
                release_transitions(hwnd);
                focus(hwnd);
            }
            return;
        }
        let snap = picture.expect("a submitted caption frame has a snapshot");
        super::genie_funnel::remember(hwnd, win, snap.clone());
        let mesh = ready.or_else(|| super::genie_funnel::open(style, context, snap.clone()));
        if let Some(mesh) = mesh && (shown || ((primed.load(Ordering::Acquire) || mesh.prime(0.0)) && mesh.show())) {
            drop(bridge);
            crate::perf::log(&format!("genie caption start hwnd={key} ms={:.2}", released.elapsed().as_secs_f32() * 1000.0));
            play_mesh(hwnd, &owner, &*mesh, ms, false, None, focus);
        } else {
            crate::perf::log("genie caption fallback");
            keep_transitions_disabled(hwnd);
        }
    }).ok()?;
    Some(release)
}

fn composition_period() -> Duration {
    use windows::Win32::System::Performance::QueryPerformanceFrequency;
    let mut frequency = 0i64;
    if let Some(timing) = timing() && unsafe { QueryPerformanceFrequency(&mut frequency) }.is_ok() && frequency > 0 {
        return Duration::from_secs_f64((timing.qpcRefreshPeriod as f64 / frequency as f64).clamp(0.003, 0.033));
    }
    Duration::from_millis(16)
}

/// Called from the hook, before the app sees the button release: transition off now (synchronous),
/// and the genie starts once the window is minimized. If it is not minimized within 500 ms (the app
/// cancelled, or a `Slot` guess was wrong), the transition is turned back on and nothing else happens.
fn on_minimize_click(hwnd: HWND, icon: RECT, kind: MinButton) {
    let Some(win) = visible_bounds(hwnd) else { return };
    let style = style();
    let ms = style.ms(false);
    let icon_rf = effective_icon(Rf::from_rect(icon));
    set_transitions(hwnd, false);
    spawn(hwnd, true, false, move |h, _| {
        if style == Style::Instant {
            if wait_iconic(h) {
                std::thread::sleep(INSTANT_SETTLE);
            }
            release_transitions(h);
            return;
        }
        let Some(overlay) = Overlay::new(h, win, icon_rf, style) else {
            release_transitions(h);
            return;
        };
        // A reported button: the overlay goes up at once as an exact live copy, so the window never
        // leaves a gap. A slot guess: only once it is really minimized (the overlay is not
        // click-through for other apps, and a wrong guess must not eat the next clicks).
        if kind == MinButton::Reported {
            overlay.frame(0.0);
            overlay.show();
        }
        if !wait_iconic(h) {
            release_transitions(h);
            return;
        }
        if kind == MinButton::Slot {
            overlay.frame(0.0);
            overlay.show();
        }
        overlay.run(ms, false);
        keep_transitions_disabled(h);
    });
}

/// A still picture of a screen rectangle in a click-through, top-most layered window: bridges the
/// frames between the last strip and the restored app's first present.
struct Freeze {
    hwnd: HWND,
}

impl Freeze {
    fn capture(area: &Rf) -> Option<Self> {
        use windows::Win32::Foundation::{POINT, SIZE};
        use windows::Win32::Graphics::Gdi::{
            AC_SRC_OVER, BLENDFUNCTION, BitBlt, CAPTUREBLT, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject,
            GetDC, ReleaseDC, SRCCOPY, SelectObject,
        };
        use windows::Win32::UI::WindowsAndMessaging::{ULW_ALPHA, UpdateLayeredWindow, WS_EX_LAYERED};
        let (l, t) = (area.l.round() as i32, area.t.round() as i32);
        let (w, h) = ((area.r - area.l).round() as i32, (area.b - area.t).round() as i32);
        if w <= 0 || h <= 0 {
            return None;
        }
        unsafe {
            let instance = GetModuleHandleW(None).ok()?;
            // Same class as the strip overlay (registered by Overlay::new, which always runs first).
            let hwnd = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT,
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
            .ok()?;
            let screen = GetDC(None);
            let mem = CreateCompatibleDC(Some(screen));
            let bmp = CreateCompatibleBitmap(screen, w, h);
            let old = SelectObject(mem, bmp.into());
            // The composed screen there is the landed strips: the window's last picture where it returns.
            let copied = BitBlt(mem, 0, 0, w, h, Some(screen), l, t, SRCCOPY | CAPTUREBLT).is_ok();
            // Constant alpha only (AlphaFormat 0): BitBlt leaves the alpha channel at 0.
            let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: 0 };
            let shown = copied
                && UpdateLayeredWindow(
                    hwnd,
                    Some(screen),
                    Some(&POINT { x: l, y: t }),
                    Some(&SIZE { cx: w, cy: h }),
                    Some(mem),
                    Some(&POINT::default()),
                    Default::default(),
                    Some(&blend),
                    ULW_ALPHA,
                )
                .is_ok();
            SelectObject(mem, old);
            let _ = DeleteObject(bmp.into());
            let _ = DeleteDC(mem);
            ReleaseDC(None, screen);
            if !shown {
                let _ = DestroyWindow(hwnd);
                return None;
            }
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            let _ = DwmFlush();
            Some(Freeze { hwnd })
        }
    }

    fn hold_and_fade(&self, hold: Duration, fade: Duration) {
        use windows::Win32::Graphics::Gdi::{AC_SRC_OVER, BLENDFUNCTION};
        use windows::Win32::UI::WindowsAndMessaging::{ULW_ALPHA, UpdateLayeredWindow};
        let start = Instant::now();
        while start.elapsed() < hold + fade {
            let k = start.elapsed().saturating_sub(hold).as_secs_f32() / fade.as_secs_f32();
            let alpha = (255.0 * (1.0 - smooth(k))).round() as u8;
            let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: alpha, AlphaFormat: 0 };
            unsafe {
                let _ = UpdateLayeredWindow(self.hwnd, None, None, None, None, None, Default::default(), Some(&blend), ULW_ALPHA);
                if DwmFlush().is_err() {
                    std::thread::sleep(Duration::from_millis(16));
                }
            }
        }
    }
}

impl Drop for Freeze {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIN: Rf = Rf { l: 200.0, t: 100.0, r: 1400.0, b: 900.0 };
    const ICON_BELOW: Rf = Rf { l: 900.0, t: 1380.0, r: 940.0, b: 1420.0 };
    const ICON_ABOVE: Rf = Rf { l: 900.0, t: 10.0, r: 940.0, b: 50.0 };

    fn close(a: Rf, b: Rf) -> bool {
        (a.l - b.l).abs() < 0.01 && (a.t - b.t).abs() < 0.01 && (a.r - b.r).abs() < 0.01 && (a.b - b.b).abs() < 0.01
    }

    #[test]
    fn starts_as_the_window_and_ends_in_the_icon() {
        for icon in [ICON_BELOW, ICON_ABOVE] {
            let s0 = strips(WIN, icon, 0.0, 40);
            assert!(close(Rf { t: s0.iter().map(|s| s.dst.t).fold(f32::MAX, f32::min), b: s0.iter().map(|s| s.dst.b).fold(f32::MIN, f32::max), ..s0[0].dst }, WIN));
            assert!(s0.iter().all(|s| s.dst.l == WIN.l && s.dst.r == WIN.r));
            let s1 = strips(WIN, icon, 1.0, 40);
            assert!(s1.iter().all(|s| s.dst.l >= icon.l - 0.01 && s.dst.r <= icon.r + 0.01 && s.dst.t >= icon.t - 0.01 && s.dst.b <= icon.b + 0.01));
        }
    }

    #[test]
    fn strips_tile_the_source_and_stay_contiguous() {
        for icon in [ICON_BELOW, ICON_ABOVE] {
            for p in [0.0, 0.3, 0.6, 0.9] {
                let mut s = strips(WIN, icon, p, 32);
                s.sort_by(|a, b| a.dst.t.total_cmp(&b.dst.t));
                for pair in s.windows(2) {
                    assert!((pair[0].v1 - pair[1].v0).abs() < 1e-5, "source gap at p={p}");
                    assert!((pair[0].dst.b - pair[1].dst.t).abs() < 0.01, "screen gap at p={p}");
                }
                if p == 0.0 {
                    assert!(s[0].v0.abs() < 1e-5 && (s[31].v1 - 1.0).abs() < 1e-5);
                } else if p >= 0.75 {
                    // Late pour, content slides past the dock edge and clips instead of squashing all of [0..1].
                    let covered = s.iter().map(|st| st.v1 - st.v0).sum::<f32>();
                    assert!(covered < 0.95, "expected dock-edge clipping at p={p}, got {covered}");
                }
            }
        }
    }

    #[test]
    fn genie_keeps_flared_funnel_and_never_collapses_into_a_stick() {
        // At p = 0.65 (window top still well above the dock), top edge must remain noticeably wider than the icon.
        let s = strips(WIN, ICON_BELOW, 0.65, 32);
        let top_w = s[0].dst.r - s[0].dst.l;
        let icon_w = ICON_BELOW.r - ICON_BELOW.l;
        assert!(top_w > icon_w * 3.0, "funnel collapsed too early: top_w={top_w} vs icon_w={icon_w}");
    }

    #[test]
    fn suck_pulls_center_ahead_of_outer_corners_and_converges() {
        for icon in [ICON_BELOW, ICON_ABOVE] {
            // p = 0 is the exact window rectangle.
            let (x0, y0) = suck_point(WIN, icon, 0.0, 0.0, 0.0);
            let (x1, y1) = suck_point(WIN, icon, 0.0, 1.0, 1.0);
            assert!((x0 - WIN.l).abs() < 0.01 && (y0 - WIN.t).abs() < 0.01);
            assert!((x1 - WIN.r).abs() < 0.01 && (y1 - WIN.b).abs() < 0.01);
            // Mid-flight (p = 0.5): the top edge bows toward the icon in the center (V-shaped swallowtail).
            let u_icon = (((icon.l + icon.r) * 0.5 - WIN.l) / (WIN.r - WIN.l)).clamp(0.0, 1.0);
            let (_, y_left) = suck_point(WIN, icon, 0.5, 0.0, 0.0);
            let (_, y_mid) = suck_point(WIN, icon, 0.5, u_icon, 0.0);
            let (_, y_right) = suck_point(WIN, icon, 0.5, 1.0, 0.0);
            if icon.t > WIN.b {
                assert!(y_mid > y_left + 40.0 && y_mid > y_right + 20.0, "expected V sag: {y_left} {y_mid} {y_right}");
            } else {
                let (_, yb_left) = suck_point(WIN, icon, 0.5, 0.0, 1.0);
                let (_, yb_mid) = suck_point(WIN, icon, 0.5, u_icon, 1.0);
                assert!(yb_mid < yb_left - 40.0, "expected upward V sag: {yb_left} {yb_mid}");
            }
            // p = 1 converges strictly into the bottom-center (or top-center when flipped) of the icon.
            let want_x = 0.5 * (icon.l + icon.r);
            let want_y = if icon.t > WIN.b { icon.b } else { icon.t };
            for u in [0.0, 0.5, 1.0] {
                for v in [0.0, 0.5, 1.0] {
                    let (x, y) = suck_point(WIN, icon, 1.0, u, v);
                    assert!((x - want_x).abs() < 0.1 && (y - want_y).abs() < 0.1, "({x},{y}) != ({want_x},{want_y})");
                }
            }
            // Landing as t -> 0 has strictly bounded displacement (no infinite-slope last-frame snap).
            let (lx, ly) = suck_point(WIN, icon, 0.01, u_icon, 0.0);
            let d_max = 1600.0;
            assert!((lx - lerp(WIN.l, WIN.r, u_icon)).hypot(ly - WIN.t) <= d_max * 0.01 + 1.0);
        }
        // Genie also anchors at the bottom edge of the dock icon (top edge when flipped).
        assert!((Shape::at(WIN, ICON_BELOW, 1.0).dock_y - ICON_BELOW.b).abs() < 0.01);
        assert!((Shape::at(WIN, ICON_ABOVE, 1.0).dock_y - (-ICON_ABOVE.t)).abs() < 0.01);
    }

    #[test]
    fn dock_hwnd_selects_visible_bar_for_icons_monitor() {
        let m1 = RECT { left: 0, top: 0, right: 3840, bottom: 2160 };
        let m2 = RECT { left: 3840, top: 0, right: 5760, bottom: 1080 };
        let bars = [
            DockBar { hwnd: 101, monitor: m1, edge: DockEdge::Bottom, blocked: false, pill: RECT { left: 1200, top: 2060, right: 2640, bottom: 2145 }, card: None },
            DockBar { hwnd: 202, monitor: m2, edge: DockEdge::Bottom, blocked: false, pill: RECT { left: 4300, top: 1010, right: 5300, bottom: 1070 }, card: None },
        ];
        assert_eq!(dock_hwnd_in(&bars, Rf { l: 1900.0, t: 2070.0, r: 1960.0, b: 2130.0 }).map(|h| h.0 as isize), Some(101));
        assert_eq!(dock_hwnd_in(&bars, Rf { l: 4800.0, t: 1015.0, r: 4850.0, b: 1065.0 }).map(|h| h.0 as isize), Some(202));
        // Auto-hidden bar (empty pill) is skipped.
        let hidden = [DockBar { pill: RECT::default(), ..bars[0] }, bars[1]];
        assert!(dock_hwnd_in(&hidden, Rf { l: 1900.0, t: 2070.0, r: 1960.0, b: 2130.0 }).is_none());
    }

    #[test]
    fn all_edges_have_distinct_hidden_destinations_and_exact_endpoints() {
        let monitor = Rf { l: 0.0, t: 0.0, r: 1920.0, b: 1440.0 };
        for (edge, icon) in [
            (DockEdge::Bottom, ICON_BELOW), (DockEdge::Top, ICON_ABOVE),
            (DockEdge::Left, ICON_ABOVE.transpose()),
            (DockEdge::Right, Rf { l: 1860.0, r: 1900.0, ..ICON_BELOW.transpose() }),
        ] {
            let context = AnimationContext { win: WIN, icon, monitor, edge, maximized: false, tool_window: false, hidden: false, dpi: 144 };
            let hidden = AnimationContext { hidden: true, ..context };
            let center = [(icon.l + icon.r) * 0.5, (icon.t + icon.b) * 0.5];
            assert_eq!(context.suction(1.0).target, center);
            let [horizontal, vertical] = hidden.suction(1.0).target;
            assert!(horizontal < monitor.l || horizontal > monitor.r || vertical < monitor.t || vertical > monitor.b);
            let shape = context.shape(0.0);
            let source = if edge.vertical() { WIN.transpose() } else { WIN };
            assert_eq!(shape.w, if shape.flipped { source.flip() } else { source });
            assert_eq!(shape.far, shape.w.t);
            assert_eq!(shape.near, shape.w.b);
            let rows = super::super::genie_funnel::shape_rows(shape, 64).unwrap();
            for [along, low, high, fraction] in rows {
                let across = lerp(low, high, 0.23);
                let (horizontal, vertical, tex_u, tex_v) = if edge.vertical() {
                    (along, across, fraction, 0.23)
                } else {
                    (across, along, 0.23, fraction)
                };
                assert!((horizontal - lerp(WIN.l, WIN.r, tex_u)).abs() < 0.001);
                assert!((vertical - lerp(WIN.t, WIN.b, tex_v)).abs() < 0.001);
            }
            assert!(hidden.shape(1.0).dock_y > context.shape(1.0).dock_y);
            let exit = hidden.clip_edge().unwrap();
            assert!((hidden.shape(1.0).far - exit).abs() < 0.01);
            assert!(hidden.shape(0.96).far < exit);
            let farthest = |phase| {
                let pull = hidden.suction(phase);
                let mut distance = 0.0f32;
                for left in [WIN.l, WIN.r] {
                    for top in [WIN.t, WIN.b] {
                        let (horizontal, vertical) = pull.point(left, top);
                        let along = match edge {
                            DockEdge::Top => -vertical,
                            DockEdge::Bottom => vertical,
                            DockEdge::Left => -horizontal,
                            DockEdge::Right => horizontal,
                        };
                        distance = distance.max(exit - along);
                    }
                }
                distance
            };
            assert!(farthest(0.96) > 1.0 && farthest(1.0) < 0.01);
            for step in 0..=100 {
                let progress = step as f32 / 100.0;
                let shape = hidden.shape(progress);
                assert!(shape.near >= shape.far);
                assert!(shape.source_v(shape.near) <= 1.0);
            }
        }
    }

    #[test]
    fn hidden_genie_rail_matches_normal_and_maximized_captures() {
        let monitor = Rf { l: 0.0, t: 0.0, r: 2560.0, b: 1600.0 };
        let window = Rf { l: 580.0, t: 585.0, r: 1468.0, b: 1254.0 };
        let icon = Rf { l: 1530.0, t: 1490.0, r: 1612.0, b: 1572.0 };
        for (win, maximized, samples) in [
            (window, false, [(1580.0, 110.0), (1380.0, 252.0), (1180.0, 458.0)]),
            (monitor, true, [(1580.0, 124.0), (1380.0, 330.0), (1180.0, 658.0)]),
        ] {
            let context = AnimationContext { win, icon, monitor, edge: DockEdge::Bottom, maximized, tool_window: false, hidden: true, dpi: 192 };
            let shape = context.shape(0.6);
            for (row, width) in samples {
                let (left, right) = shape.row_x(shape.pinch_at_y(row));
                assert!((right - left - width).abs() < 10.0);
            }
        }
    }

    #[test]
    fn maximized_neck_forms_before_the_far_edge_pours() {
        let screen = Rf { l: 0.0, t: 0.0, r: 1920.0, b: 1440.0 };
        let context = AnimationContext { win: screen, icon: ICON_BELOW, monitor: screen, edge: DockEdge::Bottom, maximized: true, tool_window: false, hidden: false, dpi: 144 };
        let neck = context.shape(0.48);
        assert!(neck.far < 0.0 && neck.near < screen.b && neck.pinch(1.0) > 0.95);
        let mid = context.shape(0.75);
        assert!(mid.far > 500.0 && mid.far < 900.0 && mid.source_v(mid.near) < 0.65);
    }

    #[test]
    fn icon_below_a_small_window_on_the_upper_half_pours_down() {
        let window = Rf { l: 219.0, t: 214.0, r: 817.0, b: 593.0 };
        let icon = Rf { l: 944.0, t: 730.0, r: 1000.0, b: 786.0 };
        let context = AnimationContext::new(HWND::default(), window, icon);
        assert_eq!(context.edge, DockEdge::Bottom);
        assert_eq!(context.shape(0.0).near, window.b);
        assert!(context.shape(0.6).far > window.t);
        assert!(context.shape(0.6).near > window.b);
    }

    #[test]
    fn reversal_preserves_position_and_keeps_only_the_new_owner() {
        let key = -654321;
        let owner = Owner::claim(key, true, true).unwrap();
        let mut head = Playhead { phase: 0.0, sampled: Duration::ZERO };
        let total = Duration::from_millis(400);
        for duration in [100, 200, 300].into_iter().cycle().take(20) {
            let sample = head.sampled + Duration::from_millis(duration);
            let phase = head.step(sample, total, true);
            assert!(reverse(key));
            assert!(!owner.finish(true));
            assert_eq!(head.step(sample, total, false), phase);
            assert_eq!(head.step(sample + Duration::from_millis(duration), total, false), 0.0);
            assert!(reverse(key));
        }
        assert!(owner.finish(true));
        let next = Owner::claim(key, false, true).unwrap();
        drop(owner);
        assert!(reverse(key) && next.finish(true));
    }

    #[test]
    fn multi_monitor_icon_lookup_and_cross_monitor_remap() {
        let m1 = RECT { left: 0, top: 0, right: 3840, bottom: 2160 };
        let m2 = RECT { left: 3840, top: 0, right: 5760, bottom: 1080 };
        let i1 = RECT { left: 1900, top: 2070, right: 1960, bottom: 2130 };
        let i2 = RECT { left: 4800, top: 1010, right: 4850, bottom: 1060 };
        let entries = [(m1, i1), (m2, i2)];
        // Live monitor determines target dock even when window moved after last sync.
        assert_eq!(pick_monitor_icon(&entries, Some(m1)), Some(i1));
        assert_eq!(pick_monitor_icon(&entries, Some(m2)), Some(i2));
        // Cross-monitor wake clamps and centers onto destination monitor's work area.
        let w1 = Rf { l: 640.0, t: 280.0, r: 3200.0, b: 1880.0 }; // 2560x1600 on 4K m1
        let m2_work = RECT { left: 3840, top: 0, right: 5760, bottom: 1040 };
        let mapped = remap_window_to_monitor(w1, m1, m2_work, false);
        assert!(mapped.l >= m2_work.left as f32 && mapped.r <= m2_work.right as f32);
        assert!(mapped.t >= m2_work.top as f32 && mapped.b <= m2_work.bottom as f32);
        // Maximized cross-monitor wake fills destination work area.
        assert_eq!(remap_window_to_monitor(w1, m1, m2_work, true), Rf::from_rect(m2_work));
    }

    fn union(s: &[Strip]) -> Rf {
        s.iter().fold(Rf { l: f32::MAX, t: f32::MAX, r: f32::MIN, b: f32::MIN }, |u, s| Rf { l: u.l.min(s.dst.l), t: u.t.min(s.dst.t), r: u.r.max(s.dst.r), b: u.b.max(s.dst.b) })
    }

    #[test]
    fn every_style_starts_as_the_window_opaque_and_ends_invisible() {
        for style in [Style::Genie, Style::Suck, Style::Pop, Style::Glide, Style::Windows] {
            for icon in [ICON_BELOW, ICON_ABOVE] {
                let (s0, a0) = layout(style, WIN, icon, 0.0, 24);
                assert!(close(union(&s0), WIN), "{style:?} p=0 is not the window");
                assert_eq!(a0, 255);
                assert_eq!(layout(style, WIN, icon, 1.0, 24).1, 0, "{style:?} p=1 still visible");
            }
        }
    }

    #[test]
    fn windows_style_shrinks_into_the_icon_and_fades() {
        for icon in [ICON_BELOW, ICON_ABOVE] {
            let centre = |r: Rf| ((r.l + r.r) / 2.0, (r.t + r.b) / 2.0);
            let (ix, iy) = centre(icon);
            let mut prev = (WIN.r - WIN.l, f32::MAX, 256u16);
            for k in 1..=20 {
                let (s, a) = layout(Style::Windows, WIN, icon, k as f32 / 20.0, 1);
                let d = s[0].dst;
                let (w, (x, y)) = (d.r - d.l, centre(d));
                let dist = ((x - ix).powi(2) + (y - iy).powi(2)).sqrt();
                // Smaller, nearer the icon and fainter at every step; the window keeps its proportions.
                assert!(w < prev.0 && dist < prev.1 && (a as u16) < prev.2, "k = {k}");
                assert!(((d.b - d.t) / w - (WIN.b - WIN.t) / (WIN.r - WIN.l)).abs() < 1e-3);
                prev = (w, dist, a as u16);
            }
            // Lands on the icon at 30 % of the window, invisible.
            let (s, a) = layout(Style::Windows, WIN, icon, 1.0, 1);
            assert!(prev.1 < 0.01 && (s[0].dst.r - s[0].dst.l - 0.3 * (WIN.r - WIN.l)).abs() < 0.01 && a == 0);
        }
        // Windows' « Fast » curve front-loads the motion: most of the way after a fifth of the time.
        assert!(bezier(WIN11_EASE, 0.2) > 0.6);
        assert_eq!(Style::Windows.ease(), Some(WIN11_EASE));
        assert_eq!(Style::Pop.ease(), None);
    }

    #[test]
    fn bezier_matches_css_and_is_monotonic() {
        // `ease` = cubic-bezier(0.25, 0.1, 0.25, 1) is 0.8024 at x = 0.5 (browser value).
        assert!((bezier((0.25, 0.1, 0.25, 1.0), 0.5) - 0.8024).abs() < 2e-3);
        for c in [PINCH, POUR, WIN11_EASE] {
            assert!(bezier(c, 0.0).abs() < 1e-4 && (bezier(c, 1.0) - 1.0).abs() < 1e-4);
            let v: Vec<f32> = (0..=100).map(|i| bezier(c, i as f32 / 100.0)).collect();
            assert!(v.windows(2).all(|w| w[1] >= w[0] - 1e-5), "{c:?} not monotonic");
        }
        // The pinch eases in: no snap on the first frame, yet moving within a few.
        assert!(bezier(PINCH, 0.01) < 0.005 && bezier(PINCH, 0.1) > 0.025);
        // The pour starts gently (ease-in): no jolt where it joins the pinch.
        assert!(bezier(POUR, 0.05) < 0.02);
    }

    #[test]
    fn phases_overlap_with_no_pause() {
        // Between consecutive 1 % steps something always moves: the funnel never stalls mid-way.
        let mut prev = Shape::at(WIN, ICON_BELOW, 0.0);
        for k in 1..=100 {
            let s = Shape::at(WIN, ICON_BELOW, k as f32 / 100.0);
            let moved = (s.near - prev.near).abs() + (s.far - prev.far).abs() + 800.0 * (s.pinch(0.9) - prev.pinch(0.9)).abs();
            assert!(moved > 0.05, "stall at p = {k}%");
            prev = s;
        }
    }

    #[test]
    fn speed_presets_scale_every_style() {
        assert_eq!(speed_ms("fast"), 230);
        assert_eq!(speed_ms("normal"), 310);
        assert_eq!(speed_ms("smooth"), 410);
        assert_eq!(speed_ms("bogus"), 310);
    }

    #[test]
    fn styles_parse_with_genie_as_the_fallback() {
        assert_eq!(Style::parse("warp"), Style::Genie); // removed style: old settings fall back
        assert_eq!(Style::parse("suck"), Style::Suck);
        assert_eq!(Style::parse("none"), Style::Instant);
        assert_eq!(Style::parse("glide"), Style::Glide);
        assert_eq!(Style::parse("windows"), Style::Windows);
        assert_eq!(Style::parse("bogus"), Style::Genie);
    }

    #[test]
    fn only_the_genie_holds_the_dock() {
        let held = [Style::Genie, Style::Suck, Style::Pop, Style::Glide, Style::Windows, Style::Instant].map(|s| {
            let _owner = Owner::claim(-1, true, s.uses_funnel()).unwrap();
            holds_dock()
        });
        assert_eq!(held, [true, true, false, false, false, false]);
    }

    #[test]
    fn sane_rejects_iconic_offscreen_rect() {
        assert_eq!(sane(Rf { l: -31993.0, t: -32000.0, r: -31000.0, b: -31200.0 }), None);
        assert!(sane(Rf { l: 0.0, t: 0.0, r: 800.0, b: 600.0 }).is_some());
    }

    #[test]
    fn invisible_border_scales_with_dpi() {
        let b100 = invisible_border_for_dpi(96);
        let b150 = invisible_border_for_dpi(144);
        let b175 = invisible_border_for_dpi(168);
        let b200 = invisible_border_for_dpi(192);
        assert!((6.0..=8.0).contains(&b100), "96 DPI border = {b100}");
        assert!(b150 > b100 && b175 >= b150 && b200 >= b175, "{b100}, {b150}, {b175}, {b200}");
    }

    #[test]
    fn spawn_clears_busy_on_panic() {
        let key = -99999isize;
        spawn(HWND(key as *mut core::ffi::c_void), true, false, |_, _| {
            panic!("simulated genie panic");
        });
        let deadline = Instant::now() + Duration::from_secs(1);
        while SESSIONS.lock().contains_key(&key) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(!SESSIONS.lock().contains_key(&key), "session leaked after worker panic");
    }

    #[test]
    #[ignore = "draws a temporary window on the desktop"]
    fn live_caption_and_dock_sessions() {
        physical_pixels();
        use windows::Win32::UI::WindowsAndMessaging::{SW_MINIMIZE, SW_RESTORE, WS_OVERLAPPEDWINDOW, WS_VISIBLE};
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
        let count = std::env::var("LUCENT_LIVE_REPEATS").ok().and_then(|value| value.parse::<usize>().ok()).unwrap_or(2);
        unsafe {
            let window = CreateWindowExW(WS_EX_TOOLWINDOW, w!("EDIT"), w!("Lucent animation test"), WS_OVERLAPPEDWINDOW | WS_VISIBLE,
                200, 150, 480, 260, None, None, None, None).unwrap();
            let icon = RECT { left: 640, top: 620, right: 686, bottom: 666 };
            let key = window.0 as isize;
            pump(200);
            let cancelled = prepare_caption(window, icon).unwrap();
            drop(cancelled);
            pump(60);
            assert!(!busy() && !IsIconic(window).as_bool());
            for round in 0..count {
                set_style(if round % 2 == 0 { "genie" } else { "suck" }, "fast");
                for caption in [true, false] {
                    if caption {
                        let release = prepare_caption(window, icon).unwrap();
                        pump([15, 50, 90][round % 3]);
                        let owner = Owner::claim(key, true, true).unwrap();
                        set_transitions(window, false);
                        let kind = if round % 4 < 2 { MinButton::Reported } else { MinButton::Slot };
                        assert!(release.send((kind, Instant::now(), owner)).is_ok());
                        let _ = ShowWindow(window, SW_MINIMIZE);
                    } else {
                        prepare(window);
                        pump(40);
                        minimize(window, icon);
                    }
                    let start = Instant::now();
                    while busy() && start.elapsed() < Duration::from_secs(3) { pump(2); }
                    assert!(!busy() && IsIconic(window).as_bool(), "round={round} caption={caption}");
                    set_transitions(window, false);
                    let _ = ShowWindow(window, SW_RESTORE);
                    release_transitions(window);
                    pump(60);
                    assert!(!IsIconic(window).as_bool());
                }
            }
            let _ = DestroyWindow(window);
            println!("Completed {count} title-bar and {count} Dock sessions");
        }
    }

    #[test]
    fn native_caption_confirmation_requires_both_points_inside_the_button() {
        use windows::Win32::Foundation::POINT;
        let release = CaptionRelease {
            mesh: mpsc::channel().0,
            bridge: mpsc::channel().0,
            button: Arc::new(OnceLock::new()),
            primed: Arc::new(AtomicBool::new(false)),
        };
        let inside = POINT { x: -70, y: 20 };
        assert!(!release.confirmed(inside, inside));
        release.button.set(RECT { left: -90, right: -44, top: 0, bottom: 30 }).unwrap();
        assert!(release.confirmed(inside, POINT { x: -90, y: 0 }));
        for outside in [POINT { x: -44, y: 20 }, POINT { x: -70, y: 30 }, POINT { x: -93, y: 20 }] {
            assert!(!release.confirmed(inside, outside));
            assert!(!release.confirmed(outside, inside));
        }
    }

    #[test]
    fn the_minimize_slot_covers_the_caption_buttons_but_close() {
        let frame = RECT { left: 100, top: 50, right: 1100, bottom: 800 };
        assert!(!in_min_slot(frame, 940, 60, 1.0));
        assert!(!in_min_slot(frame, 1045, 60, 1.0));
        assert!(in_min_slot(frame, 980, 60, 1.0)); // Windows-sized minimize (962..1008)
        assert!(in_min_slot(frame, 1029, 54, 1.0)); // Riot Client minimize, 71 px from the right edge
        assert!(!in_min_slot(frame, 1090, 60, 1.0)); // close
        assert!(!in_min_slot(frame, 900, 60, 1.0)); // left of the buttons
        assert!(!in_min_slot(frame, 980, 95, 1.0)); // below the title bar
        assert!(in_min_slot(frame, 900, 100, 1.5));
        assert!(!in_min_slot(frame, 1070, 60, 1.5));
        assert!(!in_min_slot(frame, 900, 111, 1.5));
    }

    #[test]
    fn the_edge_nearest_the_dock_pinches_first() {
        let s = strips(WIN, ICON_BELOW, 0.3, 32);
        let width = |x: &Strip| x.dst.r - x.dst.l;
        assert!(width(&s[31]) < width(&s[0]));
        let s = strips(WIN, ICON_ABOVE, 0.3, 32);
        let top = s.iter().min_by(|a, b| a.dst.t.total_cmp(&b.dst.t)).unwrap();
        let bottom = s.iter().max_by(|a, b| a.dst.b.total_cmp(&b.dst.b)).unwrap();
        assert!(width(top) < width(bottom));
        assert_eq!(opacity(0.0), 255);
        assert_eq!(opacity(1.0), 0);
    }

    #[test]
    fn strip_count_follows_the_refresh_rate() {
        assert_eq!(strips_for_period(1e6 / 60.0), 96);
        assert_eq!(strips_for_period(1e6 / 144.0), 82);
        assert_eq!(strips_for_period(1e6 / 240.0), 49);
        assert_eq!(strips_for_period(1e6 / 500.0), 40);
        // The densest count still tiles the window with no gaps at any progress.
        for p in [0.0, 0.35, 0.7, 1.0] {
            let s = strips(WIN, ICON_BELOW, p, 96);
            assert!(s.windows(2).all(|w| (w[0].dst.b - w[1].dst.t).abs() < 0.01), "gap at p={p}");
        }
    }

    #[test]
    fn strips_crowd_into_the_waist() {
        let height = |s: &Strip| s.v1 - s.v0;
        // Straight sides: an even split.
        let s = strips(WIN, ICON_BELOW, 0.0, 40);
        assert!(s.iter().all(|x| (height(x) - 1.0 / 40.0).abs() < 1e-3));
        // Mid-pour: the thinnest strips (the waist) are much thinner than the widest (straight sides),
        // the steps in width between neighbours are smaller than with an even split, and the
        // bands still tile the source in order.
        let s = strips(WIN, ICON_BELOW, 0.4, 40);
        let (lo, hi) = s.iter().fold((f32::MAX, 0.0f32), |(lo, hi), x| (lo.min(height(x)), hi.max(height(x))));
        assert!(hi > 2.0 * lo, "{lo} .. {hi}");
        assert!(s.windows(2).all(|w| w[0].v1 == w[1].v0 && w[0].v0 < w[0].v1));
        let step = |s: &[Strip]| s.windows(2).map(|w| ((w[0].dst.r - w[0].dst.l) - (w[1].dst.r - w[1].dst.l)).abs()).fold(0.0f32, f32::max);
        let even: Vec<Strip> = {
            // Same shape, even split, for comparison.
            let mut v = Vec::new();
            for k in 0..40 {
                let (a, b) = (k as f32 / 40.0, (k + 1) as f32 / 40.0);
                let one = strips(WIN, ICON_BELOW, 0.4, 4000);
                let pick = |x: f32| one.iter().find(|st| st.v0 <= x && x < st.v1).copied().unwrap_or(one[3999]);
                v.push(Strip { v0: a, v1: b, dst: pick(0.5 * (a + b)).dst });
            }
            v
        };
        assert!(step(&s) < step(&even), "crowded {} vs even {}", step(&s), step(&even));
    }

    /// Slow (4 s each way) genie on a throw-away window of this process, into a fake icon at the
    /// bottom centre of the primary screen. Run by hand and watch / screenshot:
    /// `cargo test --lib live_genie -- --ignored --nocapture`.
    unsafe extern "system" fn test_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
    }

    #[test]
    #[ignore = "draws on the real desktop"]
    fn live_genie() {
        use windows::Win32::Graphics::Gdi::{COLOR_HIGHLIGHT, HBRUSH};
        use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN, SW_MINIMIZE, SW_RESTORE, WS_OVERLAPPEDWINDOW, WS_VISIBLE, WINDOW_EX_STYLE};
        let pump = |ms: u64| {
            let end = Instant::now() + Duration::from_millis(ms);
            while Instant::now() < end {
                unsafe {
                    let mut msg = MSG::default();
                    while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        unsafe {
            let instance = GetModuleHandleW(None).unwrap();
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(test_proc),
                hInstance: instance.into(),
                lpszClassName: w!("LucentGenieTest"),
                hbrBackground: HBRUSH((COLOR_HIGHLIGHT.0 + 1) as usize as *mut core::ffi::c_void),
                ..Default::default()
            });
            let (sw, sh) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
            let hwnd = CreateWindowExW(WINDOW_EX_STYLE(0), w!("LucentGenieTest"), w!("Genie test"), WS_OVERLAPPEDWINDOW | WS_VISIBLE, sw / 4, sh / 6, sw / 2, sh / 2, None, None, Some(instance.into()), None).unwrap();
            pump(800);
            let icon = RECT { left: sw / 2 - 24, top: sh - 60, right: sw / 2 + 24, bottom: sh - 12 };
            println!("GENIE minimize start");
            let o = Overlay::new(hwnd, visible_bounds(hwnd).unwrap(), Rf::from_rect(icon), Style::Genie).unwrap();
            o.frame(0.0);
            o.show();
            set_transitions(hwnd, false);
            let _ = ShowWindow(hwnd, SW_MINIMIZE);
            o.run(4000, false);
            set_transitions(hwnd, true);
            drop(o);
            assert!(IsIconic(hwnd).as_bool());
            pump(500);
            println!("GENIE restore start");
            let o = Overlay::new(hwnd, restored_bounds(hwnd).unwrap(), Rf::from_rect(icon), Style::Genie).unwrap();
            o.frame(1.0);
            o.show();
            o.run(4000, true);
            let freeze = Freeze::capture(&restored_bounds(hwnd).unwrap());
            drop(o);
            set_transitions(hwnd, false);
            let _ = ShowWindow(hwnd, SW_RESTORE);
            if let Some(f) = freeze {
                f.hold_and_fade(HOLD, FADE);
            }
            set_transitions(hwnd, true);
            pump(600);
            let _ = DestroyWindow(hwnd);
        }
    }

    /// A maximized window with no kept picture is restored once, unseen: restoring it again as it lands took it out of
    /// maximized, so it filled the screen and then jumped to its small size.
    #[test]
    #[ignore = "draws on the real desktop"]
    fn live_restore_keeps_a_maximized_window_maximized() {
        use windows::Win32::UI::WindowsAndMessaging::{IsZoomed, SW_MAXIMIZE, SW_MINIMIZE, SW_RESTORE, WINDOW_EX_STYLE, WS_OVERLAPPEDWINDOW, WS_VISIBLE};
        unsafe {
            for (first, zoomed) in [(&[SW_MAXIMIZE][..], true), (&[], false), (&[SW_MAXIMIZE, SW_RESTORE], false)] {
                let x: i32 = std::env::var("LUCENT_LIVE_X").ok().and_then(|v| v.parse().ok()).unwrap_or(0);
                let hwnd = CreateWindowExW(WINDOW_EX_STYLE(0), w!("EDIT"), w!("Genie test"), WS_OVERLAPPEDWINDOW | WS_VISIBLE, x + 200, 150, 900, 600, None, None, None, None).unwrap();
                for &show in first {
                    let _ = ShowWindow(hwnd, show);
                }
                let _ = ShowWindow(hwnd, SW_MINIMIZE);
                assert!(IsIconic(hwnd).as_bool());
                restore(hwnd, RECT { left: x + 900, top: 1000, right: x + 948, bottom: 1048 }, |_| {});
                let end = Instant::now() + Duration::from_millis(2500);
                while Instant::now() < end {
                    let mut msg = MSG::default();
                    while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                    // The right size all along, not only once it has landed.
                    assert!(IsIconic(hwnd).as_bool() || IsZoomed(hwnd).as_bool() == zoomed);
                    std::thread::sleep(Duration::from_millis(5));
                }
                assert!(!busy() && !IsIconic(hwnd).as_bool());
                assert_eq!(IsZoomed(hwnd).as_bool(), zoomed);
                let _ = DestroyWindow(hwnd);
            }
        }
    }
}
