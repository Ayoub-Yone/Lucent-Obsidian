//! Where the bar goes and when it hides. The rules are `win32/dock.rs`'s; what is asked of the desktop is not.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use lucent_win::Win32::Foundation::{HWND, POINT, RECT};
use lucent_win::desk;
use serde::{Deserialize, Serialize};

/// The docks are hidden behind a fullscreen app (not just slid away by auto-hide): no genie or toast over it.
static OVERLAYS_HIDDEN: AtomicBool = AtomicBool::new(false);
static GAMING: AtomicBool = AtomicBool::new(false);
pub fn overlays_hidden() -> bool {
    OVERLAYS_HIDDEN.load(Ordering::SeqCst)
}

pub fn set_overlays_hidden(hidden: bool) {
    OVERLAYS_HIDDEN.store(hidden, Ordering::SeqCst);
}

/// True while « Mode jeu » sees a game in front: background window Z-order raises, appbar re-syncs
/// and floating/toast raises stay quiet so an exclusive or borderless fullscreen game never loses focus.
pub fn gaming() -> bool {
    GAMING.load(Ordering::SeqCst)
}

pub fn set_gaming(on: bool) {
    GAMING.store(on, Ordering::SeqCst);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DockEdge {
    Bottom,
    Top,
    Left,
    Right,
}

impl DockEdge {
    pub fn parse(s: &str) -> DockEdge {
        match s {
            "top" => DockEdge::Top,
            "left" => DockEdge::Left,
            "right" => DockEdge::Right,
            _ => DockEdge::Bottom,
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            DockEdge::Bottom => "bottom",
            DockEdge::Top => "top",
            DockEdge::Left => "left",
            DockEdge::Right => "right",
        }
    }
    /// Left / right: the dock is a vertical column, like a taskbar docked to a side.
    pub fn vertical(self) -> bool {
        matches!(self, DockEdge::Left | DockEdge::Right)
    }
}

/// Physical-pixel rectangle (monitor bounds or a window placement).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MonitorRect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// Shell surfaces that can be foreground (and may even span the monitor) but are never a
/// "fullscreen app": the desktop, the taskbar, Alt+Tab / Task View, Start / Search hosts.
pub const SHELL_CLASSES: &[&str] = &[
    "Progman",
    "WorkerW",
    "Shell_TrayWnd",
    "Shell_SecondaryTrayWnd",
    "XamlExplorerHostIslandWindow",
    "MultitaskingViewFrame",
    "TaskSwitcherWnd",
    "TaskSwitcherOverlayWnd",
    "ForegroundStaging",
    "Windows.UI.Core.CoreWindow",
    "NotifyIconOverflowWindow",
    "TopLevelWindowForOverflowXamlIsland",
];
/// Everything the hide decision needs to know about the foreground window.
#[derive(Debug, Clone, PartialEq)]
pub struct ForegroundInfo {
    pub class: String,
    pub own_process: bool,
    pub zoomed: bool,
    pub has_caption: bool,
    /// WS_THICKFRAME: a resizable frame (normal maximized apps keep it, borderless games drop it).
    pub has_thick_frame: bool,
    pub rect: RECT,
    pub monitor: RECT,
    /// The window belongs to a game (`is_game_path`), windowed or not.
    pub game: bool,
    /// A live wallpaper (Wallpaper Engine, Lively): it covers the screen but is the desktop, never a fullscreen app.
    pub wallpaper: bool,
    /// Windows' own Start menu or Search host (`StartMenuExperienceHost`, `SearchHost`, `SearchApp`).
    pub native_start: bool,
}

/// Pure decision: hide the dock **only** while the *current* foreground window is a fullscreen
/// (exclusive or borderless) app on the dock's monitor. A game running in the background never
/// keeps the dock hidden: the moment Alt+Tab / Win / a click moves the foreground elsewhere this
/// returns false. `d3d_fullscreen` (SHQueryUserNotificationState) only vouches for a foreground
/// window that already covers the dock's monitor.
pub fn should_hide_for(fg: Option<&ForegroundInfo>, dock_monitor: RECT, d3d_fullscreen: bool) -> bool {
    let Some(fg) = fg else { return false };
    if fg.own_process || fg.wallpaper || SHELL_CLASSES.contains(&fg.class.as_str()) || fg.monitor != dock_monitor {
        return false;
    }
    let covers = fg.rect.left <= fg.monitor.left
        && fg.rect.top <= fg.monitor.top
        && fg.rect.right >= fg.monitor.right
        && fg.rect.bottom >= fg.monitor.bottom;
    if !covers {
        return false;
    }
    // A game covering its screen is fullscreen whatever its frame styles (windowed fullscreen that keeps a caption).
    if fg.game {
        return true;
    }
    // With a hidden taskbar a *maximized* app window also covers the whole monitor, even while a
    // game elsewhere keeps SHQueryUserNotificationState at D3D-fullscreen: it keeps its caption or
    // resize frame. A maximized window with neither is a borderless game (Unreal's windowed
    // fullscreen, as in Valorant, maximizes its WS_POPUP window): that one hides the dock.
    if fg.zoomed {
        return !fg.has_caption && !fg.has_thick_frame;
    }
    // Exclusive fullscreen may keep a caption style; then D3D state must vouch for it. A window that is not maximized
    // yet sits exactly on the monitor is fullscreen too, caption style or not (Store apps, players, browsers in F11).
    !fg.has_caption || d3d_fullscreen || fg.rect == fg.monitor
}

/// Whether an already-fullscreen window still covers `dock_monitor` when defocused.
/// Some borderless fullscreen games (e.g. Valorant / Unreal) shrink by 1 px on deactivation
/// so DWM leaves flip-model fullscreen without minimizing the window (#269).
pub fn still_covers_monitor(fg: Option<&ForegroundInfo>, dock_monitor: RECT) -> bool {
    let Some(fg) = fg else { return false };
    if fg.own_process || fg.wallpaper || SHELL_CLASSES.contains(&fg.class.as_str()) || fg.monitor != dock_monitor {
        return false;
    }
    const SLACK: i32 = 2;
    let covers = fg.rect.left <= fg.monitor.left + SLACK
        && fg.rect.top <= fg.monitor.top + SLACK
        && fg.rect.right >= fg.monitor.right - SLACK
        && fg.rect.bottom >= fg.monitor.bottom - SLACK;
    if !covers {
        return false;
    }
    if fg.game {
        return true;
    }
    if fg.zoomed {
        return !fg.has_caption && !fg.has_thick_frame;
    }
    true
}

/// Whether `d3d_fullscreen` changes the answer of `should_hide_for` for this window: hardly ever.
pub fn d3d_decides(fg: &ForegroundInfo) -> bool {
    should_hide_for(Some(fg), fg.monitor, true) && !should_hide_for(Some(fg), fg.monitor, false)
}

/// Slide-out animation length before the dock is truly hidden.
pub const SLIDE_OUT: Duration = Duration::from_millis(300);
/// Cursor poll cadence while auto-hide is on (reveal must feel instant at the edge).
pub const AUTO_HIDE_POLL: Duration = Duration::from_millis(35);
/// Auto-hide poll while the cursor is far from the dock and its edge (`POLL_NEAR_PX`).
pub const AUTO_HIDE_IDLE_POLL: Duration = Duration::from_millis(100);
/// How long the cursor must stay away before the dock slides out.
pub const AUTO_HIDE_GRACE: Duration = Duration::from_millis(400);
/// Hysteresis around the dock's interactive rects, logical px.
pub const AUTO_HIDE_MARGIN: f64 = 24.0;
/// Reveal band: distance in px from the docked edge's last pixel row.
pub const EDGE_REVEAL_PX: i32 = 3;
/// Is the cursor within `margin` px of the docked edge of `monitor` (any monitor: the dock may move there)?
pub fn near_edge(cursor: POINT, monitor: RECT, edge: DockEdge, margin: i32) -> bool {
    match edge {
        DockEdge::Bottom => cursor.y >= monitor.bottom - margin,
        DockEdge::Top => cursor.y < monitor.top + margin,
        DockEdge::Left => cursor.x < monitor.left + margin,
        DockEdge::Right => cursor.x >= monitor.right - margin,
    }
}

/// Is the cursor within `margin` px of any of the rects?
pub fn near_any(cursor: POINT, rects: &[RECT], margin: i32) -> bool {
    rects.iter().any(|r| {
        cursor.x >= r.left - margin && cursor.x < r.right + margin && cursor.y >= r.top - margin && cursor.y < r.bottom + margin
    })
}

/// Is the cursor between the dock's rects and its screen edge, within their span? With a large dock offset (up to
/// 48 px) that strip is wider than `AUTO_HIDE_MARGIN`: a cursor crossing it from the reveal edge is not away.
pub fn in_edge_gap(cursor: POINT, rects: &[RECT], monitor: RECT, edge: DockEdge) -> bool {
    let along = |r: &RECT| if edge.vertical() { (r.top, r.bottom) } else { (r.left, r.right) };
    let Some((lo, hi)) = rects.iter().map(along).reduce(|a, b| (a.0.min(b.0), a.1.max(b.1))) else { return false };
    let at = if edge.vertical() { cursor.y } else { cursor.x };
    if at < lo || at >= hi {
        return false;
    }
    match edge {
        DockEdge::Bottom => rects.iter().all(|r| cursor.y >= r.bottom) && cursor.y < monitor.bottom,
        DockEdge::Top => rects.iter().all(|r| cursor.y < r.top) && cursor.y >= monitor.top,
        DockEdge::Left => rects.iter().all(|r| cursor.x < r.left) && cursor.x >= monitor.left,
        DockEdge::Right => rects.iter().all(|r| cursor.x >= r.right) && cursor.x < monitor.right,
    }
}

/// Is the cursor touching the docked edge of `monitor` (<= `EDGE_REVEAL_PX`) within `span` (the
/// dock's x range, or its y range on a left / right dock)?
pub fn at_reveal_edge(cursor: POINT, monitor: RECT, span: (i32, i32), edge: DockEdge) -> bool {
    let inside = cursor.x >= monitor.left && cursor.x < monitor.right && cursor.y >= monitor.top && cursor.y < monitor.bottom;
    let along = if edge.vertical() { cursor.y } else { cursor.x };
    if !inside || along < span.0 || along >= span.1 {
        return false;
    }
    match edge {
        DockEdge::Bottom => monitor.bottom - 1 - cursor.y <= EDGE_REVEAL_PX,
        DockEdge::Top => cursor.y - monitor.top <= EDGE_REVEAL_PX,
        DockEdge::Left => cursor.x - monitor.left <= EDGE_REVEAL_PX,
        DockEdge::Right => monitor.right - 1 - cursor.x <= EDGE_REVEAL_PX,
    }
}

/// One cursor sample for the auto-hide state machine.
#[derive(Debug, Clone, Copy, Default)]
pub struct AutoHideSample {
    /// Cursor is more than the margin away from every interactive rect (false when none is known).
    pub away: bool,
    /// Cursor touches the docked screen edge within the dock's span.
    pub at_edge: bool,
    /// A flyout / menu / preview / focused field / Settings or picker window keeps the dock open.
    pub hold: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutoHideEffect {
    /// Start the slide-out (webview animation, hit regions dropped, capture paused).
    StartHide,
    /// Slide finished: truly hide the window.
    FinishHide,
    /// Show again (raw Win32) and slide in.
    Reveal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum AutoHidePhase {
    #[default]
    Shown,
    Leaving(Instant),
    Hidden,
}

/// Pure auto-hide state machine: hide after `AUTO_HIDE_GRACE` away (never while held), reveal
/// only at the screen edge.
#[derive(Debug, Default)]
pub struct AutoHide {
    phase: AutoHidePhase,
    away_since: Option<Instant>,
}

impl AutoHide {
    /// Already slid away (the watcher starting again while the dock is hidden).
    pub fn hidden() -> AutoHide {
        AutoHide { phase: AutoHidePhase::Hidden, away_since: None }
    }

    pub fn is_hidden(&self) -> bool {
        self.phase != AutoHidePhase::Shown
    }

    /// Mid slide-out: the watcher keeps polling fast until it is finished.
    pub fn is_leaving(&self) -> bool {
        matches!(self.phase, AutoHidePhase::Leaving(_))
    }

    /// A fullscreen hide took over mid-slide: the window is hidden now, so a slide is finished.
    pub fn settle(&mut self) {
        if let AutoHidePhase::Leaving(_) = self.phase {
            self.phase = AutoHidePhase::Hidden;
        }
    }

    pub fn step(&mut self, enabled: bool, s: AutoHideSample, now: Instant) -> Option<AutoHideEffect> {
        if !enabled || s.hold {
            self.away_since = None;
            if self.phase == AutoHidePhase::Shown {
                return None;
            }
            self.phase = AutoHidePhase::Shown;
            return Some(AutoHideEffect::Reveal);
        }
        match self.phase {
            AutoHidePhase::Shown => {
                // Resting on the edge counts as "near": no hide/reveal ping-pong there.
                if !s.away || s.at_edge {
                    self.away_since = None;
                    return None;
                }
                let since = *self.away_since.get_or_insert(now);
                if now.duration_since(since) < AUTO_HIDE_GRACE {
                    return None;
                }
                self.away_since = None;
                self.phase = AutoHidePhase::Leaving(now);
                Some(AutoHideEffect::StartHide)
            }
            AutoHidePhase::Leaving(_) | AutoHidePhase::Hidden if s.at_edge => {
                self.phase = AutoHidePhase::Shown;
                Some(AutoHideEffect::Reveal)
            }
            AutoHidePhase::Leaving(since) if now.duration_since(since) >= SLIDE_OUT => {
                self.phase = AutoHidePhase::Hidden;
                Some(AutoHideEffect::FinishHide)
            }
            _ => None,
        }
    }
}

/// Optional long-dwell peek while a fullscreen app has the dock hidden (`fullscreen_dwell_reveal`).
// 2026-12-08: 650 ms read as « trop long »; a still cursor with no button down still rules out aim flicks.
pub const FULLSCREEN_DWELL: Duration = Duration::from_millis(120);
/// The longer rest at the docked edge that shows a dock a maximized window hid (a quick dip to a scrollbar does not).
pub const MAXIMIZED_DWELL: Duration = Duration::from_millis(600);
/// Cursor wobble (physical px) that still counts as resting.
pub const DWELL_JITTER_PX: i32 = 2;
/// Pure: the cursor must rest at the docked edge, still and with no mouse button down, for
/// `FULLSCREEN_DWELL`. A downward aim flick never qualifies: it moves, usually holds a button, and
/// games pin the cursor to their own window centre anyway.
#[derive(Debug, Default)]
pub struct EdgeDwell {
    since: Option<(POINT, Instant)>,
}

impl EdgeDwell {
    pub fn step(&mut self, at_edge: bool, button_down: bool, cursor: POINT, now: Instant) -> bool {
        self.step_for(at_edge, button_down, cursor, now, FULLSCREEN_DWELL)
    }

    /// `step` with its own rest time.
    pub fn step_for(&mut self, at_edge: bool, button_down: bool, cursor: POINT, now: Instant, wait: Duration) -> bool {
        if !at_edge || button_down {
            self.since = None;
            return false;
        }
        match self.since {
            Some((p, t)) if (p.x - cursor.x).abs() <= DWELL_JITTER_PX && (p.y - cursor.y).abs() <= DWELL_JITTER_PX => {
                now.duration_since(t) >= wait
            }
            _ => {
                self.since = Some((cursor, now));
                false
            }
        }
    }

    pub fn reset(&mut self) {
        self.since = None;
    }
}

/// How long another window must stay in front before a dock hidden behind a fullscreen app comes back.
pub const FULLSCREEN_SETTLE: Duration = Duration::from_millis(250);
/// Pure: once a fullscreen app hid the dock, only a real switch brings it back. No foreground window or a Lucent
/// window in front (a flicker while a game loads, changes mode or a popup steals focus) keeps it hidden while the game
/// still covers the screen; another app in front must stay there `FULLSCREEN_SETTLE` (Alt+Tab, Win, a click away).
#[derive(Debug, Default)]
pub struct FullscreenHold {
    hidden: bool,
    left_at: Option<Instant>,
}

impl FullscreenHold {
    /// Starts from what the dock shows now (a dock rebuilt over a game starts hidden).
    pub fn new(hidden: bool) -> Self {
        Self { hidden, left_at: None }
    }

    /// `fullscreen`: the rule says hide now. `switched`: another real window is in front, or the fullscreen one is gone.
    pub fn step(&mut self, fullscreen: bool, switched: bool, now: Instant) -> bool {
        if fullscreen || !self.hidden {
            (self.hidden, self.left_at) = (fullscreen, None);
        } else if !switched {
            self.left_at = None;
        } else if now.duration_since(*self.left_at.get_or_insert(now)) >= FULLSCREEN_SETTLE {
            (self.hidden, self.left_at) = (false, None);
        }
        self.hidden
    }
}

/// How long a dock's hold may outlive the pointer, the mouse buttons and focus before the watchdog releases it.
pub const STALE_HOLD: Duration = Duration::from_secs(10);
/// Pure: true once `idle` has held continuously for `STALE_HOLD`, then the count starts over, so a hold that
/// survives its release is retried every period rather than on every tick.
#[derive(Debug, Default)]
pub struct StaleHold {
    since: Option<Instant>,
}

impl StaleHold {
    pub fn step(&mut self, idle: bool, now: Instant) -> bool {
        if !idle {
            self.since = None;
            return false;
        }
        let since = *self.since.get_or_insert(now);
        if now.duration_since(since) < STALE_HOLD {
            return false;
        }
        self.since = Some(now);
        true
    }
}



pub fn monitor_rect_of(hwnd: HWND) -> Option<RECT> {
    let r = desk::rect_of(hwnd.0 as isize)?;
    let centre = POINT { x: (r.left + r.right) / 2, y: (r.top + r.bottom) / 2 };
    let all = desk::monitors();
    all.iter().filter(|m| desk::overlap(&m.rect, &r) > 0).max_by_key(|m| desk::overlap(&m.rect, &r)).or_else(|| all.iter().min_by_key(|m| desk::distance(&m.rect, centre))).map(|m| m.rect)
}

pub fn class_name(hwnd: HWND) -> String {
    desk::class_of(hwnd.0 as isize)
}

/// Inspect a window for `should_hide_for`. `None` when it is gone or has no monitor.
pub fn foreground_info(hwnd: HWND) -> Option<ForegroundInfo> {
    let id = hwnd.0 as isize;
    if id != 0 && id < desk::FOREIGN {
        let rect = desk::rect_of(id)?;
        return Some(ForegroundInfo { class: class_name(hwnd), own_process: true, zoomed: false, has_caption: false, has_thick_frame: false, rect, monitor: monitor_rect_of(hwnd)?, game: false, wallpaper: false, native_start: false });
    }
    let w = desk::window(id)?;
    let monitor = monitor_rect_of(hwnd)?;
    let path = super::apps_enum::process_image_path(w.pid).unwrap_or_default();
    Some(ForegroundInfo {
        own_process: w.pid == std::process::id(),
        zoomed: w.maximized && !w.fullscreen,
        // KWin says itself whether a window is fullscreen: only then does it pass for one without a frame.
        has_caption: !w.fullscreen,
        has_thick_frame: !w.fullscreen,
        // A pixel off, it still fills the screen when KWin says so.
        rect: if w.fullscreen { monitor } else { w.rect },
        monitor,
        game: w.app_id.starts_with("steam_app_") || is_game_path(&path),
        wallpaper: false,
        native_start: false,
        // Plasma's own surfaces: the desktop, its panels.
        class: if w.app_id == "org.kde.plasmashell" { "Progman".into() } else { w.app_id },
    })
}

/// Game libraries' install folders.
const GAME_DIRS: &[&str] = &["/steamapps/common/", "/games/heroic/", "/lutris/runners/", "/bottles/"];
/// What Steam runs its games in, and tools it sells.
const NOT_GAMES: &[&str] = &["/common/steamlinuxruntime", "/common/blender/", "/common/krita/", "/common/aseprite/", "/common/godot engine/", "/common/obs studio/", "/common/wallpaper_engine/"];

pub fn is_game_path(path: &str) -> bool {
    let p = path.to_lowercase();
    GAME_DIRS.iter().any(|d| p.contains(d)) && !NOT_GAMES.iter().any(|d| p.contains(d))
}

/// KWin tells of each window whether it is fullscreen (`foreground_info`): nothing else has to vouch for it.
pub fn d3d_fullscreen() -> bool {
    false
}

/// A Wayland program never holds a screen for itself.
pub fn exclusive_fullscreen() -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn games_are_told_by_their_folder() {
        assert!(is_game_path("/home/a/.local/share/Steam/steamapps/common/Hades/hades"));
        assert!(!is_game_path("/home/a/.steam/steamapps/common/SteamLinuxRuntime_sniper/pressure-vessel/bin/x"));
        assert!(!is_game_path("/usr/bin/firefox"));
    }
}
