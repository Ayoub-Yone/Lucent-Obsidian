//! Start menu (SystemMenu.tsx), drawn natively over the Start button. Top to bottom: a search pill, a 6 x 3 grid
//! (the dock pins, or the search results) or the A to Z « All apps » list, then the
//! Tauri menu's option rows (glassy switches) and its footer band: account, Lucent settings, power (Restart / Shut down
//! ask once more).
//!
//! The open menu takes the keyboard: typing searches, arrows move through the grid, Enter launches, Esc steps back
//! (pin bar, power confirmation, query) and then closes. A right-click on an app puts a Pin / Unpin bar in place of
//! the section header (the renderer draws texts after quads, so a popover over the grid would let labels through).

use std::time::Instant;

use lucent_core::i18n::{self, Dock, Text, tr};
use lucent_core::win32::power::PowerAction;
use serde_json::Value;

use super::data::{flag, list, text};
use super::search::{self, Search};
use super::caret::Caret;
use super::ui::{KeyIn, RED, Ui, glyph, inside, mix_rgba};
use super::{Act, Cx, DockWidget, Need, Span};
use crate::dock::Button;
use crate::ui::paint::Align;
use crate::ui::theme::with_alpha;

pub fn make() -> Box<dyn DockWidget> {
    Box::new(StartMenu::default())
}

const WIDTH: f32 = 600.0;
const EXPANDED_WIDTH: f32 = 820.0;
const UNBOUNDED_MAX: f32 = 16384.0;
const COLS: usize = 6;
const ROWS: usize = 3;
const EXPANDED_ROWS: usize = 5;
/// Approximate non-grid vertical chrome inside the Start menu (search bar, header, options, footer band).
const CHROME_H: f32 = 350.0;
/// Outer and inner grab bands (CSS px) around the Start menu card borders for drag resizing.
const RESIZE_OUT: f32 = 5.0;
const RESIZE_IN: f32 = 10.0;
const RESIZE_CORNER: f32 = 22.0;
/// Active-pointer id while dragging a Start menu resize edge (keeps `holds_pointer` true).
const RESIZE_ACTIVE_ID: u64 = 0x57A8_7E51;
/// Exponential damping rates (1/s): smooth glide on expand/collapse & row snap, crisp follow during drag.
const SIZE_RATE: f32 = 16.0;
const DRAG_RATE: f32 = 42.0;
/// The open folder's card: three columns, like Windows.
const CARD_COLS: usize = 3;
const CELL_H: f32 = 86.0;
/// How long the cursor must rest on a tile's edge before the grid makes room for the dragged item.
const SHIFT_DELAY: std::time::Duration = std::time::Duration::from_millis(350);
/// A typed command's row: two of them take one line of the grid.
const CMD_H: f32 = 40.0;
/// App icon in a grid cell, and the cell's hover tile radius.
const ICON: f32 = 40.0;
const CELL_RADIUS: f32 = 14.0;
/// Search pill height.
const SEARCH_H: f32 = 42.0;
/// Round quick-action buttons in the bottom bar.
const QUICK: f32 = 36.0;
const LIST_ROW: f32 = 36.0;
const LIST_H: f32 = LIST_ROW * 7.0;
const POWER: [(PowerAction, &str, char); 4] = [
    (PowerAction::Lock, "sysmenu.lock", '\u{E72E}'),
    (PowerAction::Sleep, "sysmenu.sleep", glyph::MOON),
    (PowerAction::Restart, "sysmenu.restart", glyph::REFRESH),
    (PowerAction::Shutdown, "sysmenu.shutdown", glyph::POWER),
];
const RADIOS: [&str; 2] = ["wifi", "bluetooth"];

/// A launchable app: its name, launch target and icon key (the target for search hits).
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
struct App {
    name: String,
    target: String,
    icon: String,
}

/// A Start menu folder, saved in the note `start-folders` as a JSON list.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
struct Group {
    name: String,
    apps: Vec<App>,
    /// Stable id (its key in the grid order); 0 in notes written before ids, given one on load.
    #[serde(default)]
    id: u64,
}

const NOTE: &str = "start-folders";
/// The grid order: item keys (`key`), JSON list; items it does not list follow in their natural order.
const ORDER_NOTE: &str = "start-order";

/// A grid item's key in the order note.
fn key(item: &Item, groups: &[Group]) -> String {
    match item {
        Item::App(a, _) => format!("app:{}", a.target.to_lowercase()),
        Item::Folder(i) => format!("folder:{}", groups.get(*i).map_or(0, |g| g.id)),
    }
}

/// `items` sorted by their place in `order` (stable: unlisted ones keep their order, after the listed ones).
fn ordered(mut items: Vec<Item>, order: &[String], groups: &[Group]) -> Vec<Item> {
    items.sort_by_key(|it| order.iter().position(|k| *k == key(it, groups)).unwrap_or(usize::MAX));
    items
}

/// The order after a reorder: the shown keys first, then the rest of the old order (items past the grid).
fn new_order(shown: &[String], old: &[String]) -> Vec<String> {
    shown.iter().cloned().chain(old.iter().filter(|k| !shown.contains(k)).cloned()).collect()
}
/// Folder open / close time (s).
const FOLD_S: f32 = 0.32;

/// A grid cell: an app (with the folder it sits in) or a folder.
#[derive(Clone, Debug, PartialEq)]
enum Item {
    App(App, Option<usize>),
    Folder(usize),
}

/// An app being dragged: where it comes from, where the press started, whether it has left its cell yet.
#[derive(Clone)]
struct Drag {
    item: Item,
    /// The app (None for a folder) and the folder it comes out of.
    app: Option<App>,
    from: Option<usize>,
    live: bool,
    /// Where it would land among the other items (the grid shows it there), and the app or folder it would join.
    ins: Option<usize>,
    /// A wanted `ins` and when it was first wanted: the grid only makes room after the cursor has rested.
    ins_at: Option<(usize, Instant)>,
    merge: Option<Item>,
}

/// The hover highlight: one tile that glides to the cell under the cursor and fades out when there is none.
#[derive(Default)]
struct Glow {
    r: [f32; 4],
    a: f32,
    at: Option<Instant>,
}

impl Glow {
    fn draw(&mut self, ui: &mut Ui, target: Option<[f32; 4]>) {
        let now = Instant::now();
        let dt = self.at.map_or(0.0, |t| (now - t).as_secs_f32().min(0.05));
        self.at = Some(now);
        let k = 1.0 - (-dt * 20.0).exp();
        match target {
            Some(t) => {
                if self.a < 0.02 {
                    self.r = t;
                }
                for i in 0..4 {
                    self.r[i] += (t[i] - self.r[i]) * k;
                }
                self.a += (1.0 - self.a) * k;
                if self.r.iter().zip(t).any(|(a, b)| (a - b).abs() > 0.3) || self.a < 0.99 {
                    ui.moving = true;
                }
            }
            None => {
                self.a -= self.a * k;
                if self.a > 0.01 {
                    ui.moving = true;
                }
            }
        }
        if self.a > 0.01 {
            let c = ui.cx.theme.card_hover;
            let r = self.r;
            ui.quad(lucent_render::Quad::new(r[0], r[1], r[2], r[3], [c[0], c[1], c[2], c[3] * self.a]).radius(CELL_RADIUS));
        }
    }
}

fn ease_out_back(t: f32) -> f32 {
    let (c1, c3) = (1.2, 2.2);
    1.0 + c3 * (t - 1.0).powi(3) + c1 * (t - 1.0).powi(2)
}

fn lerp4(a: [f32; 4], b: [f32; 4], t: f32) -> [f32; 4] {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t)
}

/// « Unpin from Start »: the app leaves every folder it sits in, and a folder left empty goes.
fn unpin_from(mut groups: Vec<Group>, target: &str) -> Vec<Group> {
    for g in &mut groups {
        g.apps.retain(|a| !a.target.eq_ignore_ascii_case(target));
    }
    groups.retain(|g| !g.apps.is_empty());
    groups
}

/// Moves `app` out of folder `from` (if any) and into folder `to`, or into a new folder with `onto`.
/// The source folder is dropped once empty. Returns the folders afterwards.
fn regroup(mut groups: Vec<Group>, app: &App, from: Option<usize>, to: Option<usize>, onto: Option<&App>, new_name: &str) -> Vec<Group> {
    // The destination is remembered by id: taking the source folder away shifts the indices.
    let to_id = to.and_then(|t| groups.get(t)).map(|g| g.id);
    if let Some(f) = from.filter(|&f| f < groups.len()) {
        groups[f].apps.retain(|a| !a.target.eq_ignore_ascii_case(&app.target));
        // Windows dissolves a folder that has no icon left in it.
        if groups[f].apps.is_empty() {
            groups.remove(f);
        }
    }
    match (to_id, onto) {
        (Some(id), _) => {
            if let Some(t) = groups.iter_mut().find(|g| g.id == id) {
                if !t.apps.iter().any(|a| a.target.eq_ignore_ascii_case(&app.target)) {
                    t.apps.push(app.clone());
                }
            }
        }
        (_, Some(o)) if !o.target.eq_ignore_ascii_case(&app.target) => {
            let id = groups.iter().map(|g| g.id).max().unwrap_or(0) + 1;
            groups.push(Group { name: new_name.into(), apps: vec![o.clone(), app.clone()], id });
        }
        _ => {}
    }
    groups
}

/// One continuous cursor field for the whole letter grid, not 27 unrelated hover origins.
#[derive(Default)]
struct LetterWater {
    at: Option<Instant>,
    pos: [f32; 2],
    vel: [f32; 2],
    a: f32,
}

impl LetterWater {
    fn step(&mut self, cursor: (f32, f32), over: bool, reduced: bool) -> bool {
        let now = Instant::now();
        let dt = self.at.map_or(1.0 / 60.0, |at| now.duration_since(at).as_secs_f32().min(0.05));
        self.at = Some(now);
        if reduced {
            self.a = 0.0;
            self.pos = [cursor.0, cursor.1];
            self.vel = [0.0; 2];
            return false;
        }
        let target = if over { 1.0 } else { 0.0 };
        if self.a < 0.015 && over {
            self.pos = [cursor.0, cursor.1];
            self.vel = [0.0; 2];
        }
        self.a += (target - self.a) * (1.0 - (-dt * 18.0).exp());
        if (target - self.a).abs() < 0.003 { self.a = target; }
        if over {
            for (i, to) in [cursor.0, cursor.1].into_iter().enumerate() {
                (self.pos[i], self.vel[i]) = crate::hover::spring_step(self.pos[i], self.vel[i], to, 45.0, dt);
                if (self.pos[i] - to).abs() < 0.08 && self.vel[i].abs() < 1.0 {
                    self.pos[i] = to;
                    self.vel[i] = 0.0;
                }
            }
        } else {
            // Let the last pool of light evaporate in place, not fly out of the grid.
            self.vel = [0.0; 2];
        }
        self.a != target || (over && (self.vel != [0.0; 2] || self.pos != [cursor.0, cursor.1]))
    }

    /// A compact smooth wave across neighbouring cells. At two pitches it is zero.
    fn swell(&self, center: [f32; 2], pitch: [f32; 2]) -> f32 {
        let dx = (center[0] - self.pos[0]) / pitch[0].max(1.0);
        let dy = (center[1] - self.pos[1]) / pitch[1].max(1.0);
        let t = (1.0 - (dx * dx + dy * dy) / 2.25).clamp(0.0, 1.0);
        self.a * t * t
    }
}

/// Active edge/corner resize drag on the Start menu flyout.
#[derive(Clone, Copy)]
struct MenuResize {
    /// Bitmask: 1 = vertical (top/bottom edge), 2 = right edge, 4 = left edge.
    edge: u8,
    start_cursor: (f32, f32),
    start_h: f32,
    start_left: f32,
    start_right: f32,
    anchor_cx: f32,
    window_w: f32,
    cur_w: f32,
    cur_h: f32,
}

/// Optimistic Start menu size held briefly until `Settings` reflects the committed action.
#[derive(Clone, Copy)]
struct PendingSize {
    expanded: bool,
    width: f64,
    height: f64,
    rows: u32,
    at: Instant,
}

#[derive(Default)]
struct StartMenu {
    groups: Vec<Group>,
    /// Grid order (keys) and its note text.
    order: Vec<String>,
    order_raw: Option<String>,
    /// Drawn cell positions by key, gliding to their slots (reorder animation), and when they last moved.
    pos: std::collections::HashMap<String, [f32; 2]>,
    pos_at: Option<Instant>,
    /// The note text `groups` came from (None until it is read).
    raw: Option<String>,
    /// The notes have been read once: what is gone has been dropped from them (see `prune`).
    pruned: bool,
    drag: Option<Drag>,
    /// The open (or closing) folder, its cell, and the open fraction 0..1 heading to `fold_open`.
    fold: Option<usize>,
    fold_from: [f32; 4],
    fold_t: f32,
    fold_open: bool,
    fold_at: Option<Instant>,
    glow: Glow,
    fold_glow: Glow,
    /// The open folder's name while it is being edited.
    renaming: Option<String>,
    name_caret: Caret,
    query: String,
    caret: Caret,
    /// The commands and files the query finds (the bar's search, minus its apps), above the app results.
    cmds: Search,
    /// Commands first, then the grid; `default_pick` until the arrows move it.
    selected: usize,
    picked: bool,
    all_apps: bool,
    /// Whether the letter index panel is open, and the letter to jump to.
    letters_open: bool,
    letter_water: LetterWater,
    jump: Option<char>,
    /// Keep the list at its requested offset while the scroll animation catches up.
    jump_snap: Option<f32>,
    /// The app a right-click picked: the header becomes its Pin / Unpin bar.
    pin_bar: Option<App>,
    /// The pin bar's « Désinstaller » was clicked once: the next click runs it.
    uninstall_armed: bool,
    /// A right-clicked folder (and its cell): the header becomes its Rename / Delete bar.
    folder_bar: Option<(usize, [f32; 4])>,
    power_open: bool,
    /// The profiles row above the options, a right-clicked profile's Rename / Delete bar (Delete asked once more),
    /// and a profile being renamed (old name, typed text).
    profiles_open: bool,
    profile_bar: Option<String>,
    profile_del_armed: bool,
    profile_renaming: Option<(String, String)>,
    profile_caret: Caret,
    /// Restart / Shut down waiting for their confirmation.
    armed: Option<PowerAction>,
    /// A switched radio, held until a sample agrees or 15 s passed (the radios are re-read every 5th sample).
    held: [Option<(bool, Instant)>; 2],
    /// The Wi-Fi (0) or Bluetooth (1) list open under the radio pills.
    radio_list: Option<usize>,
    /// Live edge-drag resize state; committed to Settings on release.
    resizing: Option<MenuResize>,
    /// Smoothly animated card width and middle-section height (CSS px); 0 until first layout.
    anim_w: f32,
    anim_h: f32,
    anim_at: Option<Instant>,
    /// Target size held immediately after toggle/release until Settings propagates.
    pending_size: Option<PendingSize>,
    /// Most recent effective column / row counts after screen-height clamping.
    eff_cols: usize,
    eff_rows: usize,
    /// Measured non-grid vertical chrome height from the last frame (keeps footer unclipped at full height).
    chrome_h: f32,
    /// Last painted content height (used for reserve calculations before the next frame).
    last_h: f32,
}

/// Screen-space cursor in CSS pixels (invariant when a horizontal dock grows upward during resize).
fn resize_cursor(scale: f32, side: bool, fallback: (f32, f32)) -> (f32, f32) {
    if side {
        return fallback;
    }
    #[cfg(test)]
    {
        let _ = scale;
        return fallback;
    }
    #[cfg(not(test))]
    {
        use windows::Win32::Foundation::POINT;
        use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;
        let mut pt = POINT::default();
        if unsafe { GetCursorPos(&mut pt) }.is_ok() {
            (pt.x as f32 / scale.max(0.5), pt.y as f32 / scale.max(0.5))
        } else {
            fallback
        }
    }
}

/// True while the primary mouse button is physically held (catches releases outside the dock window).
fn primary_mouse_down(fallback: bool) -> bool {
    #[cfg(test)]
    {
        return fallback;
    }
    #[cfg(not(test))]
    {
        let _ = fallback;
        use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON};
        use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_SWAPBUTTON};
        let vk = if unsafe { GetSystemMetrics(SM_SWAPBUTTON) } != 0 { VK_RBUTTON.0 } else { VK_LBUTTON.0 } as i32;
        unsafe { GetAsyncKeyState(vk) < 0 }
    }
}

/// Resizable border bitmask for pointer `p` against flyout `card` (`1` = vertical, `2` = right, `4` = left).
fn resize_edge_for_card(card: [f32; 4], p: (f32, f32), below: bool) -> u8 {
    let min_x = card[0] - RESIZE_OUT;
    let max_x = card[0] + card[2] + RESIZE_OUT;
    let min_y = card[1] - if below { 0.0 } else { RESIZE_OUT };
    let max_y = card[1] + card[3] + if below { RESIZE_OUT } else { 0.0 };
    if p.0 < min_x || p.0 > max_x || p.1 < min_y || p.1 > max_y {
        return 0;
    }
    let near_left = p.0 <= card[0] + RESIZE_IN;
    let near_right = p.0 >= card[0] + card[2] - RESIZE_IN;
    let near_vert = if below { p.1 >= card[1] + card[3] - RESIZE_IN } else { p.1 <= card[1] + RESIZE_IN };
    let in_left_corner = p.0 <= card[0] + RESIZE_CORNER;
    let in_right_corner = p.0 >= card[0] + card[2] - RESIZE_CORNER;
    let in_vert_corner = if below { p.1 >= card[1] + card[3] - RESIZE_CORNER } else { p.1 <= card[1] + RESIZE_CORNER };
    let mut mask = 0u8;
    if near_vert {
        mask |= 1;
        if in_right_corner {
            mask |= 2;
        } else if in_left_corner {
            mask |= 4;
        }
    }
    if near_right {
        mask |= 2;
        if in_vert_corner {
            mask |= 1;
        }
    } else if near_left {
        mask |= 4;
        if in_vert_corner {
            mask |= 1;
        }
    }
    mask
}

fn cursor_for_edge(edge: u8, below: bool) -> super::CursorKind {
    use super::CursorKind;
    match edge {
        1 => CursorKind::NsResize,
        2 | 4 => CursorKind::EwResize,
        3 => if below { CursorKind::NwseResize } else { CursorKind::NeswResize },
        5 => if below { CursorKind::NeswResize } else { CursorKind::NwseResize },
        _ => CursorKind::Default,
    }
}

/// Exact closed-form inverse of `place_flyout` so the dragged edge stays glued to the cursor at any width up to `max_w`.
fn drag_width(edge: u8, start_left: f32, start_right: f32, anchor_cx: f32, window_w: f32, max_w: f32, dx: f32) -> f32 {
    let start_w = (start_right - start_left).max(WIDTH);
    let max_w = max_w.max(WIDTH);
    let w = if (edge & 2) != 0 {
        let want_right = start_right + dx;
        if window_w > 0.0 && start_right >= window_w - super::EDGE - 1.5 && anchor_cx >= window_w - super::EDGE - WIDTH * 0.5 {
            start_w + dx
        } else {
            ((want_right - anchor_cx) * 2.0).min(want_right - super::EDGE)
        }
    } else if (edge & 4) != 0 {
        let want_left = start_left + dx;
        if start_left <= super::EDGE + 1.5 && anchor_cx <= super::EDGE + WIDTH * 0.5 {
            start_w - dx
        } else {
            let centered = (anchor_cx - want_left) * 2.0;
            if window_w > 0.0 {
                centered.min((window_w - super::EDGE) - want_left)
            } else {
                centered
            }
        }
    } else {
        start_w
    };
    w.clamp(WIDTH, max_w)
}

/// Exponentially damp `cur` toward `target`; returns `(next, still_moving)`.
fn step_smooth(cur: f32, target: f32, dt: f32, rate: f32, reduced: bool) -> (f32, bool) {
    if reduced || (target - cur).abs() < 0.4 {
        (target, false)
    } else {
        let k = 1.0 - (-dt * rate).exp();
        let next = cur + (target - cur) * k;
        if (target - next).abs() < 0.4 {
            (target, false)
        } else {
            (next, true)
        }
    }
}

fn pins(cx: &Cx) -> Vec<App> {
    cx.data
        .get("dock:pins")
        .as_array()
        .map_or(&[][..], Vec::as_slice)
        .iter()
        .map(|p| App { name: text(p, "name").into(), target: text(p, "path").into(), icon: text(p, "iconKey").into() })
        .collect()
}

/// Tile colours offered for a Start pin (#41), in the order of the swatch row.
const PIN_COLORS: [&str; 8] = ["#4f7cff", "#2bb39a", "#3fae5a", "#e0a030", "#e5673b", "#e04d6a", "#9a63e0", "#7d8590"];

/// A Start pin's saved tile colour (`color` in its pin entry), as `#rrggbb`.
fn pin_color(cx: &Cx, target: &str) -> Option<String> {
    let l = cx.data.get("dock:pins");
    let pin = l.as_array()?.iter().find(|p| text(p, "path").eq_ignore_ascii_case(target))?;
    let c = text(pin, "color");
    crate::ui::theme::hex(c).map(|_| c.to_string())
}

fn is_pinned(cx: &Cx, target: &str) -> bool {
    cx.data.get("dock:pins").as_array().is_some_and(|l| l.iter().any(|p| text(p, "path").eq_ignore_ascii_case(target)))
}

/// True for a target Explorer can show (`X:\…` or `\\?\…` paths), false for `shell:AppsFolder\…` ids and links.
pub(crate) fn has_location(target: &str) -> bool {
    let b = target.as_bytes();
    b.len() > 2 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/')
}

fn hit(h: &Value) -> App {
    let path = text(h, "path").to_string();
    App { name: text(h, "name").into(), icon: path.clone(), target: path }
}

/// What Enter runs before any arrow key: the app whose name the query starts, else the command it says, else the best
/// app, else the first command. While the app results are on their way, nothing (« power » must not beat PowerPoint).
fn default_pick(q: &str, fresh: bool, cmds: &[search::Item], apps: &[Item]) -> Option<usize> {
    use lucent_core::win32::app_search::fold;
    if !fresh {
        return None;
    }
    let what = super::say::subject(q).map_or_else(|| fold(q.trim()), |(s, _)| fold(&s));
    let what_stem = what.strip_suffix(".exe").unwrap_or(&what);
    let q = fold(q.trim());
    let named = matches!(apps.first(), Some(Item::App(a, _)) if fold(&a.name).starts_with(what_stem));
    let said = cmds.iter().position(|c| search::said(c, &q));
    match said {
        Some(i) if !named => Some(i),
        _ if !apps.is_empty() => Some(cmds.len()),
        _ => (!cmds.is_empty()).then_some(0),
    }
}

fn cols_for_content(content_w: f32) -> usize {
    ((content_w + 4.0) / 96.0).floor().max(COLS as f32) as usize
}

#[cfg(test)]
fn fit_rows_for_height(desired: usize, content_max_h: f32) -> usize {
    let max_fit = (((content_max_h - CHROME_H) / CELL_H).floor() as isize).max(ROWS as isize) as usize;
    desired.max(ROWS).min(max_fit)
}

impl StartMenu {
    fn effective_size_setting(&self, cx: &Cx) -> (bool, f64, f64, u32) {
        if let Some(p) = self.pending_size.filter(|p| p.at.elapsed().as_secs() < 2) {
            return (p.expanded, p.width, p.height, p.rows);
        }
        (cx.settings.start_menu_expanded, cx.settings.start_menu_width, cx.settings.start_menu_height, cx.settings.start_menu_rows)
    }

    fn measured_chrome(&self) -> f32 {
        if self.chrome_h >= 240.0 { self.chrome_h } else { CHROME_H }
    }

    fn target_width(&self, cx: &Cx, max_w: f32) -> f32 {
        let max_w = max_w.max(WIDTH);
        if let Some(rs) = self.resizing {
            return rs.cur_w.clamp(WIDTH, max_w);
        }
        let (expanded, saved, _, _) = self.effective_size_setting(cx);
        if expanded {
            let saved = saved as f32;
            if saved >= WIDTH { saved.clamp(WIDTH, max_w) } else { EXPANDED_WIDTH.min(max_w) }
        } else {
            WIDTH
        }
    }

    fn target_area_h(&self, cx: &Cx, max_area_h: f32) -> f32 {
        let min_h = if self.all_apps && self.query.trim().is_empty() { LIST_H } else { ROWS as f32 * CELL_H };
        let max_h = max_area_h.max(min_h);
        if let Some(rs) = self.resizing {
            return rs.cur_h.clamp(min_h, max_h);
        }
        let (expanded, _, saved_h, saved_rows) = self.effective_size_setting(cx);
        if !expanded {
            return min_h;
        }
        let h = if saved_h >= LIST_H as f64 {
            saved_h as f32
        } else if saved_rows >= ROWS as u32 {
            saved_rows as f32 * CELL_H
        } else {
            EXPANDED_ROWS as f32 * CELL_H
        };
        h.clamp(min_h, max_h)
    }

    fn target_rows(&self, cx: &Cx) -> usize {
        let (expanded, _, saved_h, saved_rows) = self.effective_size_setting(cx);
        if !expanded {
            return ROWS;
        }
        if saved_h >= LIST_H as f64 {
            (((saved_h as f32) / CELL_H).round() as usize).max(ROWS)
        } else if saved_rows >= ROWS as u32 {
            saved_rows as usize
        } else {
            EXPANDED_ROWS
        }
    }

    fn active_width(&self, cx: &Cx) -> f32 {
        if self.anim_w > 0.0 {
            self.anim_w.max(WIDTH)
        } else {
            self.target_width(cx, UNBOUNDED_MAX)
        }
    }

    fn grid_dims(&self, cx: &Cx) -> (usize, usize) {
        let cols = if self.eff_cols >= COLS { self.eff_cols } else { cols_for_content(self.active_width(cx) - 2.0 * super::FLYOUT_PAD) };
        let rows = if self.eff_rows >= ROWS { self.eff_rows } else { self.target_rows(cx) };
        (cols, rows)
    }

    /// The app results for the current query arrived.
    fn fresh(&self, cx: &Cx) -> bool {
        text(cx.data.get("search"), "query") == self.query
    }

    /// The command rows and the grid under them, cut to the menu's height, and whether a search is on.
    fn results(&self, cx: &Cx) -> (Vec<search::Item>, Vec<Item>, bool) {
        let (cols, rows) = self.grid_dims(cx);
        let (mut grid, searching) = self.grid(cx);
        if !searching {
            return (Vec::new(), grid, false);
        }
        let alone = grid.is_empty() && self.fresh(cx);
        let mut cmds = self.cmds.items(cx);
        // The web search only when nothing else answers.
        cmds.retain(|c| !matches!(c, search::Item::App { .. }) && (alone || !matches!(c, search::Item::Web(_))));
        // Commands, then files, then the rest: the room is short.
        cmds.sort_by_key(|c| match c {
            search::Item::File { .. } => 1,
            search::Item::Widget(_) => 2,
            search::Item::Url(_) | search::Item::Web(_) => 3,
            _ => 0,
        });
        cmds.truncate(if alone { 2 * rows } else { 2 * (rows - 1) });
        grid.truncate(cols * rows.saturating_sub(cmds.len().div_ceil(2)));
        (cmds, grid, true)
    }

    /// The selected entry (commands, then grid), if any.
    fn pick(&self, cx: &Cx, cmds: &[search::Item], grid: &[Item]) -> Option<usize> {
        let n = cmds.len() + grid.len();
        if n == 0 {
            None
        } else if self.picked || self.query.trim().is_empty() {
            Some(self.selected.min(n - 1))
        } else {
            default_pick(&self.query, self.fresh(cx), cmds, grid)
        }
    }

    fn run_command(&mut self, ui: &mut Ui, cmd: &search::Item) {
        // False: Restart / Shut down wait for a second Enter or click.
        if self.cmds.run(ui, cmd) {
            self.query.clear();
            ui.close_flyout = true;
        }
    }

    /// The grid: the search results for the current query (once they arrive), else the folders then the pins that
    /// sit in none of them.
    fn grid(&self, cx: &Cx) -> (Vec<Item>, bool) {
        let (cols, rows) = self.grid_dims(cx);
        if self.query.trim().is_empty() {
            let inside = |p: &App| self.groups.iter().any(|g| g.apps.iter().any(|a| a.target.eq_ignore_ascii_case(&p.target)));
            let items = (0..self.groups.len()).map(Item::Folder).chain(pins(cx).into_iter().filter(|p| !inside(p)).map(|p| Item::App(p, None)));
            let items = ordered(items.collect(), &self.order, &self.groups);
            return (items.into_iter().take(cols * rows).collect(), false);
        }
        let r = cx.data.get("search");
        // Typed paths answer with paths: the launcher widget opens those, the menu lists apps only.
        let fresh = text(r, "query") == self.query && !flag(r, "paths");
        let hits = if fresh { list(r, "hits").iter().map(|h| Item::App(hit(h), None)).take(cols * rows).collect() } else { Vec::new() };
        (hits, true)
    }

    fn sync(&mut self, cx: &Cx) {
        if let Some(raw) = cx.data.get(&format!("note:{NOTE}")).as_str() {
            if self.raw.as_deref() != Some(raw) {
                self.raw = Some(raw.to_string());
                self.groups = serde_json::from_str(raw).unwrap_or_default();
                // Folders from before ids: give each a distinct one.
                let mut next = self.groups.iter().map(|g| g.id).max().unwrap_or(0);
                for g in self.groups.iter_mut().filter(|g| g.id == 0) {
                    next += 1;
                    g.id = next;
                }
            }
        }
        if let Some(raw) = cx.data.get(&format!("note:{ORDER_NOTE}")).as_str() {
            if self.order_raw.as_deref() != Some(raw) {
                self.order_raw = Some(raw.to_string());
                self.order = serde_json::from_str(raw).unwrap_or_default();
            }
        }
    }

    fn save(&mut self, ui: &mut Ui, groups: Vec<Group>) {
        let text = serde_json::to_string(&groups).unwrap_or_else(|_| "[]".into());
        ui.act(Act::NoteSave(NOTE.into(), text.clone()));
        self.raw = Some(text);
        // The open folder is followed by its id: taking a folder away shifts every index under it.
        let open = self.fold.and_then(|f| self.groups.get(f)).map(|g| g.id);
        self.groups = groups;
        self.fold = match (self.fold, open) {
            (Some(_), Some(id)) => self.groups.iter().position(|g| g.id == id),
            (f, _) => f.filter(|&f| f < self.groups.len()),
        };
        // Its folder is gone (emptied, deleted): nothing left to show.
        if self.fold.is_none() {
            self.fold_open = false;
            self.fold_t = 0.0;
        }
    }

    /// An app uninstalled since the folder was made leaves its tile in the note otherwise: the folders are copies, not
    /// a view of the bar's pins. Once per run, and only written when something went.
    fn prune(&mut self, ui: &mut Ui) {
        if self.pruned || self.raw.is_none() {
            return;
        }
        self.pruned = true;
        // Files only: a Store app is missing for a moment while it updates, and this is written down.
        let alive = |t: &str| !lucent_core::win32::apps_enum::file_gone(t);
        let groups: Vec<Group> = self
            .groups
            .iter()
            .map(|g| Group { name: g.name.clone(), id: g.id, apps: g.apps.iter().filter(|a| alive(&a.target)).cloned().collect() })
            .filter(|g| !g.apps.is_empty())
            .collect();
        if groups != self.groups {
            self.save(ui, groups);
        }
    }

    fn save_order(&mut self, ui: &mut Ui, order: Vec<String>) {
        let text = serde_json::to_string(&order).unwrap_or_else(|_| "[]".into());
        ui.act(Act::NoteSave(ORDER_NOTE.into(), text.clone()));
        self.order_raw = Some(text);
        self.order = order;
    }

    fn open_folder(&mut self, ui: &mut Ui, i: usize, from: [f32; 4]) {
        self.fold = Some(i);
        self.fold_from = from;
        self.fold_open = true;
        self.fold_at = None;
        self.fold_glow = Glow::default();
        ui.moving = true;
    }

    /// Ends a rename: keeps the typed name (unless blank) or drops it.
    fn finish_rename(&mut self, ui: &mut Ui, keep: bool) {
        let Some(name) = self.renaming.take() else { return };
        let name = name.trim();
        if let (true, false, Some(f)) = (keep, name.is_empty(), self.fold) {
            if self.groups.get(f).is_some_and(|g| g.name != name) {
                let mut g = self.groups.clone();
                g[f].name = name.into();
                self.save(ui, g);
            }
        }
    }

    fn close_folder(&mut self, ui: &mut Ui) {
        self.finish_rename(ui, true);
        self.fold_open = false;
        self.fold_at = None;
        ui.moving = true;
    }

    fn radio(&mut self, cx: &Cx, i: usize) -> Option<bool> {
        let real = cx.data.sample().and_then(|s| s.get("radios")).and_then(|r| r.get(RADIOS[i])).and_then(Value::as_bool);
        if let Some((on, at)) = self.held[i] {
            if real == Some(on) || at.elapsed().as_secs() >= 15 {
                self.held[i] = None;
            } else {
                return Some(on);
            }
        }
        real
    }

    fn launch(&mut self, ui: &mut Ui, app: &App) {
        ui.act(Act::Launch(app.target.clone()));
        self.query.clear();
        ui.close_flyout = true;
    }

    fn set_query(&mut self, ui: &mut Ui, q: String) {
        self.query = q;
        self.selected = 0;
        self.picked = false;
        self.pin_bar = None;
        self.cmds.set_query(ui, self.query.clone());
    }

    fn select(&mut self, i: usize) {
        self.selected = i;
        self.picked = true;
    }

    fn keys(&mut self, ui: &mut Ui) {
        let cx = ui.cx;
        for k in ui.keys() {
            // Renaming a profile: the keys edit its name; Enter keeps it, Esc drops it.
            if let Some((old, name)) = self.profile_renaming.as_mut() {
                match k {
                    KeyIn::Enter => {
                        let (old, name) = (old.clone(), name.trim().to_string());
                        self.profile_renaming = None;
                        if !name.is_empty() && name != old {
                            ui.act(Act::Profile(super::act::ProfileOp::Rename(old, name)));
                        }
                    }
                    KeyIn::Escape => self.profile_renaming = None,
                    _ => {
                        self.profile_caret.key(name, &k);
                    }
                }
                continue;
            }
            // Renaming the open folder: the keys edit its name; Enter keeps it, Esc drops it.
            if let Some(name) = self.renaming.as_mut() {
                match k {
                    KeyIn::Enter => self.finish_rename(ui, true),
                    KeyIn::Escape => self.finish_rename(ui, false),
                    _ => {
                        self.name_caret.key(name, &k);
                    }
                }
                continue;
            }
            // Letter panel open: a key jumps to that letter, Esc closes the panel.
            if self.letters_open && self.all_apps && self.query.is_empty() {
                match &k {
                    KeyIn::Text(t) => {
                        self.jump = t.chars().next().map(|c| if c.is_alphabetic() { c.to_ascii_uppercase() } else { '#' });
                        self.letters_open = false;
                        continue;
                    }
                    KeyIn::Escape => {
                        self.letters_open = false;
                        continue;
                    }
                    _ => {}
                }
            }
            let (cols, _) = self.grid_dims(cx);
            let (cmds, grid, _) = self.results(cx);
            let (m, n) = (cmds.len(), grid.len());
            let pick = self.pick(cx, &cmds, &grid);
            // The selected grid cell.
            let cell = pick.unwrap_or(m).checked_sub(m).filter(|_| n > 0);
            // Left / Right walk the grid while an app is selected; the other editing keys go to the search.
            if !(cell.is_some() && matches!(k, KeyIn::Left | KeyIn::Right)) {
                let mut q = self.query.clone();
                if self.caret.key(&mut q, &k) {
                    if q != self.query {
                        self.set_query(ui, q);
                    }
                    continue;
                }
            }
            match k {
                // Reading order: Right moves back in a right-to-left menu.
                KeyIn::Right | KeyIn::Left => {
                    if let Some(c) = cell {
                        let forward = (k == KeyIn::Right) != cx.rtl;
                        self.select(m + if forward { (c + 1) % n } else { (c + n - 1) % n });
                    }
                }
                KeyIn::Down if m + n > 0 => self.select(match (cell, pick) {
                    (Some(c), Some(_)) => m + (c + cols).min(n - 1),
                    (_, Some(i)) => (i + 1).min(m + n - 1),
                    (_, None) => 0,
                }),
                KeyIn::Up if m + n > 0 => self.select(match (cell, pick) {
                    (Some(c), Some(_)) if c >= cols => m + c - cols,
                    // The grid's first line: up to the last command.
                    (Some(c), Some(_)) => if m > 0 { m - 1 } else { c.saturating_sub(cols) },
                    (_, i) => i.unwrap_or(0).saturating_sub(1),
                }),
                KeyIn::AdminEnter => {
                    let selected = pick.and_then(|i| i.checked_sub(m)).and_then(|i| grid.get(i));
                    let target = self.pin_bar.as_ref().or_else(|| match selected {
                        Some(Item::App(app, _)) => Some(app),
                        _ => None,
                    });
                    if let Some(app) = target.filter(|a| search::can_elevate(&a.target)) {
                        ui.act(Act::RunAsAdmin(app.target.clone()));
                        self.query.clear();
                        self.pin_bar = None;
                        ui.close_flyout = true;
                        break;
                    }
                }
                KeyIn::Enter => {
                    let Some(i) = pick else { continue };
                    if let Some(cmd) = cmds.get(i) {
                        // Held here: a second Enter confirms this same row.
                        self.select(i);
                        self.run_command(ui, cmd);
                    } else if let Some(Item::App(app, _)) = grid.get(i - m) {
                        self.launch(ui, app);
                    }
                }
                KeyIn::Escape => {
                    let stepped_back = self.pin_bar.take().is_some() || self.folder_bar.take().is_some() || self.profile_bar.take().is_some() || self.armed.take().is_some();
                    if stepped_back {
                        continue;
                    }
                    if self.fold.is_some() && self.fold_open {
                        self.close_folder(ui);
                        continue;
                    }
                    if self.profiles_open {
                        self.profiles_open = false;
                        continue;
                    }
                    if self.power_open {
                        self.power_open = false;
                    } else if !self.query.is_empty() {
                        self.set_query(ui, String::new());
                    } else if self.all_apps {
                        self.all_apps = false;
                    } else {
                        ui.close_flyout = true;
                    }
                }
                _ => {}
            }
        }
    }

    /// The section header, or the Pin / Unpin bar of a right-clicked app. Returns its height.
    fn header(&mut self, ui: &mut Ui, r: [f32; 4], y: f32, searching: bool, selected_app: Option<&App>) -> f32 {
        let cx = ui.cx;
        let (text_c, muted) = (cx.theme.text, cx.theme.muted);
        let cy = y + 14.0;
        // Right-clicked folder: Rename (opens it with its name in edit) and Delete (its apps go back to the grid).
        if let Some((i, cell)) = self.folder_bar {
            let Some(g) = self.groups.get(i).cloned() else {
                self.folder_bar = None;
                return 28.0;
            };
            let s = super::folder::s;
            let end = if cx.rtl { r[0] + 28.0 } else { r[0] + r[2] - 28.0 };
            let (del, delete) = ui.pill_button_ring(end, cy, s(cx.lang, "Supprimer", "Delete"), 12.0, !cx.rtl, Some(with_alpha(RED, 0.8)));
            let next = if cx.rtl { del[0] + del[2] + 8.0 } else { del[0] - 8.0 };
            let (ren, rename) = ui.pill_button(next, cy, s(cx.lang, "Renommer", "Rename"), 12.0, !cx.rtl);
            let name_w = r[2] - del[2] - ren[2] - 56.0;
            ui.label(&g.name, 13.0, 600, ui.at(r, 0.0, name_w), name_w, cy, Align::Start, text_c);
            if ui.icon_button([ui.at(r, r[2] - 24.0, 24.0), cy - crate::widgets::ls(12.0), 24.0, 24.0], glyph::CLOSE, 10.0, muted, None) {
                self.folder_bar = None;
            }
            if rename {
                self.folder_bar = None;
                self.open_folder(ui, i, cell);
                self.name_caret = Caret::default();
                self.renaming = Some(g.name.clone());
            } else if delete {
                self.folder_bar = None;
                let mut gs = self.groups.clone();
                gs.remove(i);
                self.save(ui, gs);
            }
            return 28.0;
        }
        if let Some(app) = self.pin_bar.clone() {
            // The grid shows Lucent's Start pins (or the dock pins until the user picks any): `is_pinned` reads it.
            let pinned = is_pinned(cx, &app.target);
            let games = app.target == super::act::GAMES_APP;
            // First line: the app's name and ✕. The actions flow below it from the reading start and wrap, so no
            // language or app name pushes them off the menu.
            let name_w = r[2] - 32.0;
            ui.label(&app.name, 13.0, 600, ui.at(r, 0.0, name_w), name_w, cy, Align::Start, text_c);
            if ui.icon_button([ui.at(r, r[2] - 24.0, 24.0), cy - crate::widgets::ls(12.0), 24.0, 24.0], glyph::CLOSE, 10.0, muted, None) {
                self.pin_bar = None;
                self.uninstall_armed = false;
                return 28.0;
            }
            #[derive(PartialEq)]
            enum A { Start, Dock, Admin, Location, Uninstall }
            let mut acts: Vec<(A, String)> = vec![(A::Start, i18n::ui(cx.lang, if pinned { "menu.unpinStart" } else { "menu.pinStart" }).to_string())];
            if !games {
                acts.push((A::Dock, i18n::dock(cx.lang, Dock::Pin).to_string()));
                if search::can_elevate(&app.target) {
                    acts.push((A::Admin, i18n::ui(cx.lang, "menu.runAsAdmin").to_string()));
                }
            }
            // « Ouvrir l'emplacement du fichier »: a shortcut, exe, file or folder on disk (not a Store app id).
            if has_location(&app.target) {
                acts.push((A::Location, i18n::ui(cx.lang, "apps.openLocation").to_string()));
            }
            // « Jeux » is part of Lucent: nothing to uninstall. « Désinstaller », then « Oui, désinstaller X ».
            if !games {
                let label = if self.uninstall_armed { i18n::ui_fill(cx.lang, "apps.uninstallConfirm", &[("name", &app.name)]) } else { i18n::ui(cx.lang, "apps.uninstall").to_string() };
                acts.push((A::Uninstall, label));
            }
            let (gap, row_h) = (6.0, 26.0);
            let (mut x, mut ly) = (0.0_f32, cy + row_h);
            let mut hit = None;
            for (a, label) in &acts {
                let w = ui.pill_button_width(label, 12.0);
                if x > 0.0 && x + w > r[2] {
                    (x, ly) = (0.0, ly + row_h);
                }
                let ring = (*a == A::Uninstall).then(|| with_alpha(RED, if self.uninstall_armed { 0.9 } else { 0.5 }));
                let (_, go) = ui.pill_button_ring(ui.at(r, x, w.min(r[2])), ly, label, 12.0, false, ring);
                if go {
                    hit = Some(a);
                }
                x += w + gap;
            }
            match hit {
                Some(A::Start) => {
                    if pinned {
                        ui.act(Act::UnpinStart(app.target.clone()));
                        // Inside a folder the tile is a copy kept in the folders note: leave it there and the app stays
                        // on screen, which looks like « Unpin » did nothing.
                        let groups = unpin_from(self.groups.clone(), &app.target);
                        if groups != self.groups {
                            self.save(ui, groups);
                        }
                    } else {
                        ui.act(Act::PinStart(app.target.clone(), app.name.clone()));
                    }
                    self.pin_bar = None;
                }
                Some(A::Dock) => {
                    ui.act(Act::Pin(app.target.clone(), app.name.clone()));
                    self.pin_bar = None;
                }
                Some(A::Admin) => {
                    ui.act(Act::RunAsAdmin(app.target.clone()));
                    self.pin_bar = None;
                    ui.close_flyout = true;
                }
                Some(A::Location) => {
                    ui.act(Act::OpenPath(app.target.clone()));
                    self.pin_bar = None;
                    ui.close_flyout = true;
                }
                Some(A::Uninstall) if self.uninstall_armed => {
                    ui.act(Act::Uninstall(app.target.clone(), app.name.clone()));
                    self.pin_bar = None;
                    self.uninstall_armed = false;
                    ui.close_flyout = true;
                }
                Some(A::Uninstall) => self.uninstall_armed = true,
                None => {}
            }
            if self.pin_bar.is_none() {
                return 28.0;
            }
            let used = ly - cy + 14.0;
            // Pinned: a second row of tile colours, then « none ».
            if pinned {
                let current = pin_color(cx, &app.target);
                let sy = cy + used + 12.0;
                for k in 0..=PIN_COLORS.len() {
                    let x = ui.at(r, k as f32 * 26.0, 20.0);
                    let sw = [x, sy - 10.0, 20.0, 20.0];
                    let chosen = PIN_COLORS.get(k).map(|c| c.to_string());
                    let on = current == chosen;
                    let hover = ui.hovered(sw);
                    match chosen.as_deref().and_then(crate::ui::theme::hex) {
                        Some(c) => ui.quad(lucent_render::Quad::new(sw[0], sw[1], 20.0, 20.0, c).radius(10.0)),
                        None => {
                            ui.quad(lucent_render::Quad::new(sw[0], sw[1], 20.0, 20.0, [0.0; 4]).radius(10.0).border(1.0, muted));
                            ui.glyph(glyph::CLOSE, 8.0, sw[0] + 10.0, sy, muted);
                        }
                    }
                    if on || hover {
                        ui.quad(lucent_render::Quad::new(sw[0] - 3.0, sw[1] - 3.0, 26.0, 26.0, [0.0; 4]).radius(13.0).border(if on { 2.0 } else { 1.0 }, text_c));
                    }
                    if !on && ui.clicked(sw) {
                        ui.act(Act::StartPinColor(app.target.clone(), chosen.unwrap_or_default()));
                    }
                }
            }
            return if pinned { used + 40.0 } else { used + 14.0 };
        }
        let title = if self.all_apps && !searching {
            tr(cx.lang, Text::AllApps)
        } else {
            cx.t(if searching { "sysmenu.results" } else { "sysmenu.pinned" })
        };
        ui.label(title, 13.0, 600, ui.at(r, 0.0, r[2] / 2.0), r[2] / 2.0, cy, Align::Start, text_c);
        if searching {
            if let Some(app) = selected_app.filter(|a| search::can_elevate(&a.target)) {
                if search::admin_button(ui, r, cy) {
                    ui.act(Act::RunAsAdmin(app.target.clone()));
                    self.query.clear();
                    ui.close_flyout = true;
                }
            }
        } else {
            // « All apps › » / « ‹ Pinned »: the arrow points the way the list goes in this reading direction.
            let back = self.all_apps;
            let label = if back { cx.t("sysmenu.pinned") } else { tr(cx.lang, Text::AllApps) };
            let end = if cx.rtl { r[0] } else { r[0] + r[2] };
            let (pb, go) = ui.pill_button(end, cy, label, 12.0, !cx.rtl);
            if go {
                self.all_apps = !back;
                self.letters_open = false;
                self.jump = None;
                self.jump_snap = None;
                ui.input.scroll.remove(&ui.id(2));
                ui.moving = true;
            }
            // « + »: a new empty folder (apps are dragged into it).
            if !back {
                let x = if cx.rtl { pb[0] + pb[2] + 6.0 } else { pb[0] - 30.0 };
                if ui.icon_button([x, cy - crate::widgets::ls(12.0), 24.0, 24.0], '\u{E710}', 11.0, cx.theme.muted, None) {
                    let mut g = self.groups.clone();
                    let id = g.iter().map(|x| x.id).max().unwrap_or(0) + 1;
                    g.push(Group { name: super::folder::s(cx.lang, "Dossier", "Folder").into(), apps: Vec::new(), id });
                    self.save(ui, g);
                }
            }
        }
        28.0
    }

    /// One grid cell (app or folder). `from` is the folder an app sits in (drag source).
    fn cell(&mut self, ui: &mut Ui, item: &Item, b: [f32; 4]) {
        let cx = ui.cx;
        let dragging = self.drag.as_ref().is_some_and(|d| d.live);
        // A press starts a possible drag (pins and folder apps only, never search results).
        if let Some((x, y, Button::Left)) = ui.input.press {
            if ui.enabled && self.query.trim().is_empty() && inside(b, (x, y)) {
                let (app, from) = match item {
                    Item::App(a, f) => (Some(a.clone()), *f),
                    Item::Folder(_) => (None, None),
                };
                self.drag = Some(Drag { item: item.clone(), app, from, live: false, ins: None, ins_at: None, merge: None });
            }
        }
        let is_source = |d: &Option<Drag>, a: &App| d.as_ref().is_some_and(|d| d.live && d.app.as_ref().is_some_and(|x| x.target == a.target));
        let saved = ui.alpha;
        match item {
            Item::App(app, _) => {
                if !dragging && ui.clicked(b) {
                    self.launch(ui, app);
                }
                if !dragging && ui.clicked_with(b, Button::Right) {
                    self.folder_bar = None;
                    self.uninstall_armed = false;
                    self.pin_bar = Some(app.clone());
                }
                if is_source(&self.drag, app) {
                    ui.alpha *= 0.3;
                }
                // A coloured pin sits on its own tile (#41), the concentric radius of the cell.
                if let Some(c) = pin_color(cx, &app.target).as_deref().and_then(crate::ui::theme::hex) {
                    ui.quad(lucent_render::Quad::new(b[0] + 4.0, b[1] + 4.0, b[2] - 8.0, b[3] - 8.0, with_alpha(c, 0.55)).radius(12.0));
                }
                // Smooth hover lift + swell and tactile press cushion.
                let (hov, prs) = if dragging { (0.0, 0.0) } else { ui.hover_press(b, 0x4150_5000) };
                let s = ICON + 3.5 * hov - 4.5 * prs;
                let lift = -1.5 * hov + 1.5 * prs;
                ui.app_icon(&app.icon, [b[0] + (b[2] - s) / 2.0, b[1] + 12.0 + (ICON - s) / 2.0 + lift, s, s]);
                ui.label(&app.name, 11.5, 500, b[0] + 6.0, b[2] - 12.0, b[1] + 66.0, Align::Center, cx.theme.text);
            }
            Item::Folder(i) => {
                let Some(g) = self.groups.get(*i).cloned() else { return };
                if !dragging && ui.clicked(b) {
                    self.open_folder(ui, *i, b);
                }
                if !dragging && ui.clicked_with(b, Button::Right) {
                    self.pin_bar = None;
                    self.folder_bar = Some((*i, b));
                }
                // Smooth swell on hover or drag-over, tactile cushion on press.
                let over_t = ui.ease_id(0x464F_4C44 ^ g.id, if dragging && ui.hovered(b) { 1.0 } else { 0.0 }, 20.0);
                let (hov, prs) = if dragging { (0.0, 0.0) } else { ui.hover_press(b, 0x464F_4C00 ^ g.id) };
                let s = ICON + 6.0 * over_t + 3.0 * hov * (1.0 - over_t) - 4.0 * prs;
                let lift = -1.5 * hov * (1.0 - over_t) + 1.5 * prs;
                let f = [b[0] + (b[2] - s) / 2.0, b[1] + 12.0 + (ICON - s) / 2.0 + lift, s, s];
                folder_icon(ui, &g, f);
                ui.label(&g.name, 11.5, 500, b[0] + 6.0, b[2] - 12.0, b[1] + 66.0, Align::Center, cx.theme.text);
            }
        }
        ui.alpha = saved;
    }

    /// Starts a drag once the press moved 6 px, draws the dragged icon under the cursor, and on release drops it:
    /// onto a folder (moves it in), onto another app (a new folder with both), elsewhere out of its folder.
    /// `card` is the open folder's rect: a release outside it takes the app out of that folder.
    fn drag_step(&mut self, ui: &mut Ui, shown: &[Item], card: Option<[f32; 4]>) {
        let Some(d) = self.drag.clone() else { return };
        let (cx_, cy_) = ui.input.cursor;
        if !d.live {
            let moved = ui.input.press_at.is_some_and(|(x, y, _)| (x - cx_).hypot(y - cy_) > 6.0);
            if !ui.input.down {
                self.drag = None;
            } else if moved {
                self.drag = Some(Drag { live: true, ..d });
                ui.moving = true;
            }
            return;
        }
        ui.moving = true;
        let s = ICON + 8.0;
        let ghost = [cx_ - s / 2.0, cy_ - s / 2.0, s, s];
        match (&d.app, &d.item) {
            (Some(app), _) => ui.app_icon(&app.icon, ghost),
            (None, Item::Folder(i)) => {
                if let Some(g) = self.groups.get(*i).cloned() {
                    folder_icon(ui, &g, ghost);
                }
            }
            _ => {}
        }
        if ui.input.down {
            return;
        }
        self.drag = None;
        let name = super::folder::s(ui.cx.lang, "Dossier", "Folder");
        let Some(app) = d.app.clone() else {
            // A folder: only its place changes.
            if d.ins.is_some() {
                let keys: Vec<String> = shown.iter().map(|it| key(it, &self.groups)).collect();
                self.save_order(ui, new_order(&keys, &self.order));
            }
            return;
        };
        // The card sits on the folder's own cell, so « just outside it » still hovers that cell: dropping there
        // must not count as putting the app back where it came from, or pulling an app out does nothing.
        let merge = match &d.merge {
            Some(Item::Folder(j)) if d.from == Some(*j) => None,
            other => other.clone(),
        };
        match merge {
            Some(Item::Folder(j)) => {
                let g = regroup(self.groups.clone(), &app, d.from, Some(j), None, name);
                self.save(ui, g);
            }
            Some(Item::App(o, _)) => {
                // The new folder takes the place of the app it was dropped on.
                let at = key(&Item::App(o.clone(), None), &self.groups);
                let g = regroup(self.groups.clone(), &app, d.from, None, Some(&o), name);
                // regroup gives the fresh folder the highest id: that is the one to name.
                let fresh = g.iter().map(|x| x.id).max().unwrap_or(0);
                let fkey = format!("folder:{fresh}");
                self.save(ui, g);
                let keys: Vec<String> = shown.iter().map(|it| key(it, &self.groups)).map(|k| if k == at { fkey.clone() } else { k }).collect();
                self.save_order(ui, new_order(&keys, &self.order));
                // Windows opens the name field on a folder it just made: type the name, Enter keeps it,
                // Esc leaves « Folder ». No trip through the right-click menu.
                if let Some(j) = self.groups.iter().position(|x| x.id == fresh) {
                    self.open_folder(ui, j, [cx_ - 24.0, cy_ - 24.0, 48.0, 48.0]);
                    self.name_caret = Caret::default();
                    self.renaming = Some(String::new());
                }
            }
            _ if d.ins.is_some() => {
                // Out of its folder (if it was in one) and into its new place.
                if d.from.is_some() {
                    let g = regroup(self.groups.clone(), &app, d.from, None, None, name);
                    self.save(ui, g);
                }
                let keys: Vec<String> = shown.iter().map(|it| match it {
                    Item::App(a, _) => format!("app:{}", a.target.to_lowercase()),
                    Item::Folder(_) => key(it, &self.groups),
                }).collect();
                self.save_order(ui, new_order(&keys, &self.order));
            }
            _ if d.from.is_some() && !card.is_some_and(|c| inside(c, (cx_, cy_))) => {
                // Released outside the folder it was in: it goes back to the grid.
                let g = regroup(self.groups.clone(), &app, d.from, None, None, name);
                self.save(ui, g);
            }
            _ => {}
        }
    }

    /// The profiles row: one pill per profile (the active one ringed in the accent), « + » saves the current setup
    /// as a new one. A right-click on a pill gives its Rename / Delete bar. Returns the y under it.
    fn profiles_row(&mut self, ui: &mut Ui, r: [f32; 4], y: f32) -> f32 {
        use super::act::ProfileOp;
        let cx = ui.cx;
        let s = super::folder::s;
        let p = cx.data.get("profiles");
        let active = p.get("active").and_then(Value::as_str).map(str::to_string);
        let names: Vec<String> = list(p, "names").iter().filter_map(Value::as_str).map(str::to_string).collect();
        let cy = y + 16.0;
        if let Some((old, name)) = self.profile_renaming.clone() {
            let f = [r[0] + 6.0, y + 2.0, r[2] - 12.0, 28.0];
            ui.quad(lucent_render::Quad::new(f[0] - 6.0, f[1], f[2] + 12.0, f[3], cx.theme.track).radius(8.0).border(1.0, with_alpha(cx.theme.accent, 0.7)));
            ui.edit_line(f, &name, &old, Some(&mut self.profile_caret), 13.0);
            return y + 40.0;
        }
        if let Some(name) = self.profile_bar.clone() {
            let end = if cx.rtl { r[0] + 28.0 } else { r[0] + r[2] - 28.0 };
            let del_label = if self.profile_del_armed { s(cx.lang, "Oui, supprimer", "Yes, delete") } else { s(cx.lang, "Supprimer", "Delete") };
            let (del, delete) = ui.pill_button_ring(end, cy, del_label, 12.0, !cx.rtl, Some(with_alpha(RED, if self.profile_del_armed { 0.9 } else { 0.5 })));
            let next = if cx.rtl { del[0] + del[2] + 8.0 } else { del[0] - 8.0 };
            let (ren, rename) = ui.pill_button(next, cy, s(cx.lang, "Renommer", "Rename"), 12.0, !cx.rtl);
            let nw = r[2] - del[2] - ren[2] - 56.0;
            ui.label(&name, 13.0, 600, ui.at(r, 0.0, nw), nw, cy, Align::Start, cx.theme.text);
            if ui.icon_button([ui.at(r, r[2] - 24.0, 24.0), cy - crate::widgets::ls(12.0), 24.0, 24.0], glyph::CLOSE, 10.0, cx.theme.muted, None) {
                self.profile_bar = None;
            }
            if rename {
                self.profile_bar = None;
                self.profile_caret = Caret::default();
                self.profile_renaming = Some((name.clone(), name));
            } else if delete {
                if self.profile_del_armed {
                    ui.act(Act::Profile(ProfileOp::Delete(name)));
                    self.profile_bar = None;
                }
                self.profile_del_armed = !self.profile_del_armed;
            }
            return y + 40.0;
        }
        // Pills from the reading start, wrapping to a new line when full.
        let mut x = if cx.rtl { r[0] + r[2] } else { r[0] };
        let mut line = 0.0;
        let mut place = |ui: &mut Ui, text: &str, ring: Option<lucent_render::Rgba>, line: &mut f32| -> ([f32; 4], bool) {
            let w = ui.pill_button_width(text, 12.0) + 4.0;
            let room = if cx.rtl { x - r[0] } else { r[0] + r[2] - x };
            if w > room && room < r[2] {
                *line += 34.0;
                x = if cx.rtl { r[0] + r[2] } else { r[0] };
            }
            let out = ui.pill_button_ring(x, cy + *line, text, 12.0, cx.rtl, ring);
            x = if cx.rtl { out.0[0] - 6.0 } else { out.0[0] + out.0[2] + 6.0 };
            out
        };
        for name in &names {
            let ring = (active.as_deref() == Some(name.as_str())).then_some(cx.theme.accent);
            let (b, go) = place(ui, name, ring, &mut line);
            if go && active.as_deref() != Some(name.as_str()) {
                ui.act(Act::Profile(ProfileOp::Switch(name.clone())));
            }
            if ui.clicked_with(b, Button::Right) {
                self.profile_bar = Some(name.clone());
                self.profile_del_armed = false;
            }
        }
        let add = if names.is_empty() { s(cx.lang, "+ Enregistrer ce profil", "+ Save this setup") } else { "+" };
        if place(ui, add, None, &mut line).1 {
            ui.act(Act::Profile(ProfileOp::New));
        }
        y + 40.0 + line
    }

    /// The rect the open folder's card occupies: the grid skips the cells it covers (labels draw over quads,
    /// so a cell under the card would bleed through it).
    fn folder_card(&self, area: [f32; 4]) -> Option<[f32; 4]> {
        let g = self.groups.get(self.fold?)?;
        let n = g.apps.len();
        let cols = n.clamp(1, CARD_COLS);
        let rows = n.saturating_sub(1) / CARD_COLS + 1;
        let cell = ((area[2] - 24.0) / COLS as f32).min(96.0);
        let w = (cols as f32 * cell + 24.0).min(area[2]);
        let h = (38.0 + rows as f32 * CELL_H + 12.0).min(area[3]);
        // Anchored on the cell it grew from, but never past the edge of the grid.
        let x = self.fold_from[0].min(area[0] + area[2] - w).max(area[0]);
        let y0 = self.fold_from[1].min(area[1] + area[3] - h).max(area[1]);
        Some([x, y0, w, h])
    }

    /// The open folder: a card the size of its contents, grown from its cell (Windows' own folder popup, not
    /// a panel over the whole grid — so there is still room around it to drag an app back out).
    fn folder_panel(&mut self, ui: &mut Ui, area: [f32; 4], t: f32) -> Option<[f32; 4]> {
        let fi = self.fold?;
        let g = self.groups.get(fi)?.clone();
        let cx = ui.cx;
        let n = g.apps.len();
        let cols = n.clamp(1, CARD_COLS);
        let rows = n.saturating_sub(1) / CARD_COLS + 1;
        let card = self.folder_card(area)?;
        let e = if self.fold_open { ease_out_back(t) } else { t * t * (3.0 - 2.0 * t) };
        let p = lerp4(self.fold_from, card, e);
        let radius = CELL_RADIUS + (20.0 - CELL_RADIUS) * e.clamp(0.0, 1.0);
        let saved = ui.alpha;
        ui.alpha = saved * t.clamp(0.0, 1.0).sqrt();
        ui.quad(lucent_render::Quad::new(p[0], p[1], p[2], p[3], cx.theme.track).radius(radius).border(1.0, cx.theme.border));
        // The contents fade in over the second half and ride up a little.
        let c = ((t - 0.45) / 0.55).clamp(0.0, 1.0);
        ui.alpha = saved * c;
        let enabled = ui.enabled;
        ui.enabled = enabled && t > 0.9 && self.fold_open;
        let rise = (1.0 - c) * 10.0;
        let cy = p[1] + 18.0 + rise;
        let inner = [p[0] + 12.0, p[1], p[2] - 24.0, p[3]];
        // The name: click it to rename (a field with a caret), Enter or a click elsewhere keeps it.
        let nw = inner[2] / 2.0;
        let name_r = [ui.at(inner, 0.0, nw), cy - crate::widgets::ls(14.0), nw, 28.0];
        if let Some(name) = self.renaming.clone() {
            ui.quad(lucent_render::Quad::new(name_r[0] - 6.0, name_r[1], name_r[2] + 12.0, name_r[3], cx.theme.track).radius(8.0).border(1.0, with_alpha(cx.theme.accent, 0.7)));
            ui.edit_line(name_r, &name, "", Some(&mut self.name_caret), 14.0);
        } else {
            if ui.hovered(name_r) {
                ui.quad(lucent_render::Quad::new(name_r[0] - 6.0, name_r[1], name_r[2] + 12.0, name_r[3], cx.theme.card_hover).radius(8.0));
            }
            ui.label(&g.name, 14.0, 600, name_r[0], nw, cy, Align::Start, cx.theme.text);
            if ui.clicked(name_r) {
                self.name_caret = Caret::default();
                self.renaming = Some(g.name.clone());
            }
        }
        let close = [ui.at(inner, inner[2] - 24.0, 24.0), cy - crate::widgets::ls(12.0), 24.0, 24.0];
        let mut closing = ui.icon_button(close, glyph::CLOSE, 10.0, cx.theme.muted, None);
        let cw = inner[2] / cols as f32;
        let top = p[1] + 38.0 + rise;
        let rects: Vec<[f32; 4]> = (0..n.min(cols * rows))
            .map(|k| [ui.at(inner, (k % cols) as f32 * cw, cw), top + (k / cols) as f32 * CELL_H, cw - 4.0, CELL_H - 4.0])
            .collect();
        let dragging = self.drag.as_ref().is_some_and(|d| d.live);
        let target = if dragging { None } else { rects.iter().copied().find(|b| ui.hovered(*b)) };
        let mut glow = std::mem::take(&mut self.fold_glow);
        glow.draw(ui, target);
        self.fold_glow = glow;
        for (app, b) in g.apps.iter().zip(&rects) {
            self.cell(ui, &Item::App(app.clone(), Some(fi)), *b);
        }
        if g.apps.is_empty() {
            let msg = super::folder::s(cx.lang, "Glissez des apps sur ce dossier", "Drag apps onto this folder");
            ui.label(msg, 12.0, 400, inner[0], inner[2], p[1] + p[3] / 2.0, Align::Center, cx.theme.muted);
        }
        // A click on an empty spot of the card ends a rename, or else closes the folder.
        let on_app = rects.iter().any(|b| inside(*b, ui.input.cursor));
        if ui.clicked(p) && !on_app && !inside(name_r, ui.input.cursor) && !inside(close, ui.input.cursor) {
            if self.renaming.is_some() {
                self.finish_rename(ui, true);
            } else {
                closing = true;
            }
        }
        if closing {
            self.close_folder(ui);
        }
        ui.enabled = enabled;
        ui.alpha = saved;
        Some(p)
    }

    fn all_list(&mut self, ui: &mut Ui, r: [f32; 4], y: f32, height: f32) -> f32 {
        let cx = ui.cx;
        let apps: Vec<App> = cx.data.get("apps:all").as_array().into_iter().flatten().map(hit).collect();
        if apps.is_empty() {
            ui.label(cx.t("common.loading"), 12.0, 400, r[0], r[2], y + height / 2.0, Align::Center, cx.theme.muted);
            return height;
        }
        // A letter heading wherever the first letter changes.
        let mut rows: Vec<Result<&App, char>> = Vec::with_capacity(apps.len() + 30);
        let mut last = None;
        for a in &apps {
            let c = Some(lucent_core::win32::app_search::index_letter(&a.name));
            if c != last {
                if let Some(c) = c {
                    rows.push(Err(c));
                }
                last = c;
            }
            rows.push(Ok(a));
        }
        // Letter index: floating frosted-glass tiles. Width follows the menu;
        // height is independent, so the fixed list viewport never caps grid width.
        if self.letters_open {
            let panel_w = r[2].max(0.0);
            let grid_target = panel_w * 0.92;
            let gap_x = (panel_w * 0.012).clamp(4.0, 10.0).min(grid_target / 14.0);
            let gap_y = (panel_w * 0.016).clamp(6.0, 10.0);
            let max_cell_h = ((height - 28.0 - 3.0 * gap_y) / 4.0).max(0.0);
            let cell_w = ((grid_target - 6.0 * gap_x) / 7.0).min(max_cell_h * 1.35).max(0.0);
            let cell_h = (cell_w / 1.20).min(max_cell_h);
            if cell_w < 2.0 || cell_h < 2.0 { return height; }
            let grid_w = 7.0 * cell_w + 6.0 * gap_x;
            let grid_h = 4.0 * cell_h + 3.0 * gap_y;
            let pad_x = (panel_w - grid_w) / 2.0;
            let pad_y = (height - grid_h) / 2.0;
            let radius = (cell_h * 0.19).clamp(5.0, 10.0).min(cell_h / 2.0);
            let font = (cell_h * 0.40).clamp(12.0, 24.0).min(cell_h * 0.65);
            let ink = cx.theme.text;
            let light = 0.2126 * ink[0] + 0.7152 * ink[1] + 0.0722 * ink[2] < 0.5;
            let white = |a: f32| [1.0, 1.0, 1.0, a];
            let black = |a: f32| [0.0, 0.0, 0.0, a];
            let neutral = |a: f32| if light { black(a) } else { white(a) };
            let mix = |a: [f32; 4], b: [f32; 4], t: f32| -> [f32; 4] {
                std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t)
            };
            // Tint the moving reflection, not the text or the base tile. Prefer the
            // selected glass tint on glass themes and the menu colour on solid themes.
            // Keep the accent secondary, and blend toward neutral light to avoid neon.
            let ambient = if cx.theme.body != crate::ui::theme::Body::Pure {
                crate::ui::theme::tint_palette(&cx.settings.glass_tint)
                    .map(|p| [p[0][0], p[0][1], p[0][2], 1.0])
                    .unwrap_or(cx.theme.menu)
            } else { cx.theme.menu };
            let tint = mix(ambient, cx.theme.accent, 0.20);
            let reflection = mix(white(1.0), tint, if light { 0.36 } else { 0.25 });
            let rim_light = mix(white(1.0), reflection, 0.65);
            let rim_dark = mix(black(1.0), tint, 0.16);
            let now = std::time::Instant::now();
            let reduced = crate::motion::reduced();
            let grid = [r[0] + pad_x, y + pad_y, grid_w, grid_h];
            let over = ui.hovered(grid);
            ui.moving |= self.letter_water.step(ui.input.cursor, over, reduced);
            let water = &self.letter_water;
            for (k, c) in std::iter::once('#').chain('A'..='Z').enumerate() {
                // Keep the interaction rectangle fixed, even when the face moves.
                let b = [ui.at(r, pad_x + (k % 7) as f32 * (cell_w + gap_x), cell_w),
                    y + pad_y + (k / 7) as f32 * (cell_h + gap_y), cell_w, cell_h];
                let has = rows.iter().any(|row| matches!(row, Err(h) if *h == c));
                let hover = has && ui.hovered(b);
                let held = has && ui.held(b);
                // Distinct animation keys from switches and scroll offsets. Respect
                // Windows reduced-motion preference and never animate disabled tiles.
                let key = ui.id(0x1e77_3000 + k as u64);
                let center = [b[0] + b[2] / 2.0, b[1] + b[3] / 2.0];
                let wave = if has && !reduced { water.swell(center, [cell_w + gap_x, cell_h + gap_y]) } else { 0.0 };
                let target: f32 = if held { -1.0 } else if reduced { if hover { 1.0 } else { 0.0 } } else { wave.max(if hover { 0.48 } else { 0.0 }) };
                let mut p = if has && !reduced {
                    match ui.input.anim.get(&key) {
                        Some(&(v, at)) => {
                            let dt = now.duration_since(at).as_secs_f32().clamp(0.0, 0.05);
                            v + (target - v) * (1.0 - (-dt * 22.0).exp())
                        }
                        None => 0.0,
                    }
                } else { target };
                if (p - target).abs() < 0.015 { p = target; }
                else { ui.moving = true; }
                if has { ui.input.anim.insert(key, (p, now)); }
                else { ui.input.anim.remove(&key); }
                let up = p.max(0.0);
                let down = (-p).max(0.0);
                // The same flowing field lifts and rounds the glass, with a small
                // magnetic pull toward the smoothed cursor. The hit rect stays fixed.
                let motion = if reduced { 0.0 } else { 1.0 };
                let lift = (cell_h * 0.085).min(3.5).min(gap_y * 0.32) * motion;
                let dy = lift * (down - up);
                let swell_x = (cell_w * 0.035).min(gap_x * 0.18) * (up - 0.45 * down) * motion;
                let swell_y = (cell_h * 0.035).min(gap_y * 0.12) * (up - 0.45 * down) * motion;
                // A gentle directional pull along both axes makes the surface feel
                // elastic. Cap it relative to the inter-cell gaps; never move hit targets.
                let pull_x = ((water.pos[0] - center[0]) / cell_w).clamp(-1.0, 1.0) * gap_x * 0.14 * up * motion;
                let pull_y = ((water.pos[1] - center[1]) / cell_h).clamp(-1.0, 1.0) * gap_y * 0.08 * up * motion;
                let depth = (cell_h * 0.07).min(3.2) * (1.0 + 0.42 * up - 0.83 * down);
                let [x, yy, w, h] = [b[0] + pull_x - swell_x, b[1] + dy + pull_y - swell_y, b[2] + 2.0 * swell_x, b[3] + 2.0 * swell_y];
                let radius = (radius + 2.5 * up * motion).min(w.min(h) / 2.0);
                use lucent_render::Quad;
                if has {
                    // Floating chocolate/keycap effect: diffuse shadow, a thin
                    // shaded side wall, and a separate translucent glass face.
                    let inset = (h * 0.045).min(2.0).min(w * 0.12);
                    let shadow_y = (depth + 1.2 + 1.0 * up).min(gap_y * 0.58);
                    let blur = (h * 0.05).min(2.8).min(gap_x * 0.42).min(gap_y * 0.38);
                    let shadow_a = (if light { 0.15 + 0.045 * up } else { 0.27 + 0.07 * up }) * (1.0 - 0.76 * down);
                    ui.quad(Quad::new(x + inset, yy + shadow_y, w - 2.0 * inset, h,
                        black(shadow_a)).radius(radius).soft(blur));
                    let side = if light {
                        [black(0.015), black(0.04), black(0.14)]
                    } else {
                        [white(0.025), black(0.055), black(0.20)]
                    };
                    ui.quad(Quad::new(x, yy + depth, w, h, [0.0; 4]).radius(radius)
                        .ramp(0.0, [0.0, 0.72, 1.0], side));
                    let (rest_fill, rest_edge, hover_fill, hover_edge, press_fill, press_edge) = if light {
                        ([white(0.51), white(0.26), white(0.11)], [white(0.72), black(0.065), black(0.13)],
                         [white(0.72), white(0.44), white(0.21)], [white(0.86), black(0.05), black(0.12)],
                         [white(0.18), white(0.06), black(0.045)], [black(0.12), black(0.08), white(0.18)])
                    } else {
                        ([white(0.18), white(0.09), white(0.045)], [white(0.29), white(0.115), white(0.075)],
                         [white(0.27), white(0.145), white(0.075)], [white(0.40), white(0.18), white(0.11)],
                         [white(0.075), white(0.035), black(0.035)], [white(0.13), white(0.07), white(0.08)])
                    };
                    let fill = std::array::from_fn(|i| mix(mix(rest_fill[i], hover_fill[i], up), press_fill[i], down));
                    let edge = std::array::from_fn(|i| mix(mix(rest_edge[i], hover_edge[i], up), press_edge[i], down));
                    ui.quad(Quad::new(x, yy, w, h, [0.0; 4]).radius(radius)
                        .ramp(0.0, [0.0, 0.46, 1.0], fill).border_ramp(0.9, edge));
                    // A single curved-light overlay adds a soft pool, a directional
                    // caustic-like rim and a faint opposing edge shadow. Follow the
                    // same spring as the geometry, including its gradual fade-out.
                    // This is a lighting approximation, not sampling the desktop.
                    if up > 0.005 && !reduced {
                        let sx = ((water.pos[0] - x) / w).clamp(-1.5, 2.5);
                        let sy = ((water.pos[1] - yy) / h).clamp(-1.5, 2.5);
                        let face = with_alpha(reflection, (if light { 0.26 } else { 0.20 }) * up);
                        let rim = with_alpha(rim_light, (if light { 0.30 } else { 0.29 }) * up);
                        let shade = with_alpha(rim_dark, (if light { 0.11 } else { 0.16 }) * up);
                        ui.quad(Quad::new(x, yy, w, h, face).radius(radius)
                            .liquid_light([sx, sy], 1.45, rim, shade));
                    }
                    // A soft bevel across the upper face, not a bright neon border.
                    let lip = (h * 0.022).min(1.2).min(w * 0.12);
                    ui.quad(Quad::new(x + lip, yy + lip, w - 2.0 * lip, h - 2.0 * lip, [0.0; 4])
                        .radius((radius - lip).max(0.0))
                        .ramp(0.0, [0.0, 0.22, 1.0], [white((0.10 + 0.05 * up) * (1.0 - down)), white(0.0), white(0.0)]));
                } else {
                    ui.quad(Quad::new(x, yy, w, h, neutral(0.016)).radius(radius)
                        .border(0.7, neutral(0.045)));
                }
                let color = if has { with_alpha(ink, 0.95) } else { with_alpha(ink, 0.36) };
                ui.label(&c.to_string(), font, 400, x, w, yy + h / 2.0, Align::Center, color);
                if has && ui.clicked(b) {
                    self.jump = Some(c);
                    self.letters_open = false;
                    ui.moving = true;
                }
            }
            return height;
        }
        let max_scroll = (rows.len() as f32 * LIST_ROW - height).max(0.0);
        if let Some(c) = self.jump.take() {
            if let Some(k) = rows.iter().position(|row| matches!(row, Err(h) if *h == c)) {
                let target = (k as f32 * LIST_ROW).min(max_scroll);
                ui.scroll_to(2, target);
                self.jump_snap = Some(target);
            }
        }
        let mut picked = None;
        let mut open_letters = false;
        let scroll_id = ui.id(2);
        let mut snap = self.jump_snap;
        let (text_c, accent) = (cx.theme.text, cx.theme.accent);
        ui.scroll(2, [r[0], y, r[2], height], rows.len() as f32 * LIST_ROW, |ui, off| {
            // Index jumps paint at the requested offset, not the interpolated offset.
            // Return to ordinary smooth scrolling when the underlying animation settles.
            let off = if let Some(target) = snap {
                let target = ui.input.scroll.get(&scroll_id).copied()
                    .unwrap_or(target).clamp(0.0, max_scroll);
                snap = if (off - target).abs() <= 0.5 { None } else { Some(target) };
                if snap.is_some() { ui.moving = true; }
                target
            } else { off };
            for (k, row) in rows.iter().enumerate() {
                let ry = y + k as f32 * LIST_ROW - off;
                if ry + LIST_ROW < y || ry > y + height {
                    continue;
                }
                let b = [r[0], ry, r[2] - 6.0, LIST_ROW - 2.0];
                let cy = ry + (LIST_ROW - 2.0) / 2.0;
                match row {
                    Err(c) => {
                        if ui.row(b) {
                            open_letters = true;
                        }
                        ui.label(&c.to_string(), 12.0, 600, ui.at(b, 10.0, 40.0), 40.0, cy, Align::Start, accent);
                    }
                    Ok(app) => {
                        if ui.row(b) {
                            picked = Some(((*app).clone(), false));
                        }
                        if ui.clicked_with(b, Button::Right) {
                            picked = Some(((*app).clone(), true));
                        }
                        ui.app_icon(&app.icon, [ui.at(b, 8.0, 24.0), cy - crate::widgets::ls(12.0), 24.0, 24.0]);
                        let tw = b[2] - 48.0;
                        ui.label(&app.name, 13.0, 400, ui.at(b, 42.0, tw), tw, cy, Align::Start, text_c);
                    }
                }
            }
        });
        match picked {
            Some((app, true)) => {
                self.uninstall_armed = false;
                self.pin_bar = Some(app);
            }
            Some((app, false)) => self.launch(ui, &app),
            None => {}
        }
        self.jump_snap = snap;
        if open_letters {
            self.letters_open = true;
            self.letter_water = LetterWater::default();
            for k in 0..27 {
                let key = ui.id(0x1e77_3000 + k);
                ui.input.anim.remove(&key);
            }
            ui.moving = true;
        }
        height
    }

    /// The bottom bar: round quick actions (Wi-Fi, Bluetooth, folders, Windows settings) at the start, Lucent settings
    /// and power at the end. A left click on a radio switches it, a right click lists its networks / devices above.
    /// Power: its row of actions (or the Restart / Shut down confirmation) opens above the bar.
    fn footer(&mut self, ui: &mut Ui, r: [f32; 4], mut y: f32) -> f32 {
        let cx = ui.cx;
        let top = y;
        if let Some(i) = self.radio_list {
            let on = self.radio(cx, i);
            y = super::system::radio_list(ui, r, y, i, on) + 8.0;
        }
        if let Some(a) = self.armed {
            let (_, label, _) = POWER.iter().find(|p| p.0 == a).copied().unwrap_or(POWER[3]);
            let ask = cx.t(if a == PowerAction::Restart { "sysmenu.confirmRestart" } else { "sysmenu.confirmShutdown" });
            let used = ui.wrapped(ask, 12.0, 400, r[0] + 4.0, r[2] - 8.0, y + 4.0, 16.0, cx.theme.text);
            y += used + 10.0;
            let end = if cx.rtl { r[0] } else { r[0] + r[2] };
            let (b, go) = ui.pill_button_ring(end, y + 12.0, cx.t(label), 12.0, !cx.rtl, Some(with_alpha(RED, 0.8)));
            let cancel_at = if cx.rtl { b[0] + b[2] + 8.0 } else { b[0] - 8.0 };
            let (_, cancel) = ui.pill_button(cancel_at, y + 12.0, cx.t("sysmenu.cancel"), 12.0, !cx.rtl);
            if go {
                ui.act(Act::Power(a));
                self.armed = None;
                self.power_open = false;
                ui.close_flyout = true;
            } else if cancel {
                self.armed = None;
            }
            y += 32.0;
        } else if self.power_open {
            let w = (r[2] - 3.0 * 6.0) / 4.0;
            for (i, (a, label, g)) in POWER.into_iter().enumerate() {
                let b = [ui.at(r, i as f32 * (w + 6.0), w), y, w, 38.0];
                ui.panel(b);
                if ui.row(b) {
                    if matches!(a, PowerAction::Restart | PowerAction::Shutdown) {
                        self.armed = Some(a);
                    } else {
                        ui.act(Act::Power(a));
                        self.power_open = false;
                        ui.close_flyout = true;
                    }
                }
                let tw = w - 34.0;
                ui.glyph(g, 13.0, ui.at(b, 10.0, 14.0) + 7.0, y + 19.0, if a == PowerAction::Shutdown { RED } else { cx.theme.text });
                ui.label(cx.t(label), 12.0, 400, ui.at(b, 30.0, tw), tw, y + 19.0, Align::Start, cx.theme.text);
            }
            y += 46.0;
        }
        if self.profiles_open {
            y = self.profiles_row(ui, r, y);
        }
        // The options: two columns of rows like the Tauri menu, a glassy switch (or a chevron) at the end of each.
        let ethernet = cx.data.sample().is_some_and(|s| text(s, "networkType") == "ethernet");
        let st = &cx.settings;
        let opts: [(char, &str, Opt); 8] = [
            (if ethernet { glyph::ETHERNET } else { glyph::WIFI }, if ethernet { "sysmenu.ethernet" } else { "sysmenu.wifi" }, if ethernet { Opt::Link("ms-settings:network-ethernet") } else { Opt::Radio(0) }),
            (glyph::BLUETOOTH, "sysmenu.bluetooth", Opt::Radio(1)),
            (glyph::SUN, "sysmenu.clear", Opt::Flag("clear", st.clear_mode)),
            (glyph::MUSIC, "sysmenu.ambiance", Opt::Flag("ambiance", st.music_ambiance)),
            (glyph::BELL_OFF, "sysmenu.dnd", Opt::Flag("dnd", st.do_not_disturb)),
            ('', "sysmenu.bulge", Opt::Flag("bulge", st.glass_bulge)),
            ('', "sysmenu.captureVisible", Opt::Flag("capture", st.capture_visible)),
            (glyph::SETTINGS, "sysmenu.windowsSettings", Opt::Link("ms-settings:")),
        ];
        let w = (r[2] - 6.0) / 2.0;
        for (k, (g, key, opt)) in opts.into_iter().enumerate() {
            let b = [ui.at(r, (k % 2) as f32 * (w + 6.0), w), y + (k / 2) as f32 * (OPT_H + 6.0), w, OPT_H];
            let cy = b[1] + OPT_H / 2.0;
            let on = match opt {
                Opt::Radio(i) => self.radio(cx, i) == Some(true),
                Opt::Flag(_, v) => v,
                Opt::Link(_) => false,
            };
            let base_id = 0x534D_4F50 + (k as u64) * 16;
            let hov = ui.ease_id(base_id, if ui.hovered(b) { 1.0 } else { 0.0 }, 18.0);
            let prs = ui.ease_id(base_id + 1, if ui.held(b) { 1.0 } else { 0.0 }, 28.0);
            let on_t = ui.ease_id(base_id + 2, if on { 1.0 } else { 0.0 }, 14.0);
            let base_fill = mix_rgba(cx.theme.card, cx.theme.card_hover, hov);
            let fill = mix_rgba(base_fill, with_alpha(cx.theme.accent, 0.10 + 0.04 * hov), on_t * 0.45);
            let border = mix_rgba(
                cx.theme.border,
                if on_t > 0.05 { with_alpha(cx.theme.accent, 0.42) } else { with_alpha(cx.theme.text, 0.22) },
                (hov * 0.75 + on_t * 0.35).min(1.0),
            );
            let rad = cx.card_radius.min(14.0);
            let scale = 1.0 - 0.018 * prs;
            ui.quad(lucent_render::Quad::new(b[0], b[1], b[2], b[3], fill).radius(rad).border(1.0, border).scaled(scale));
            let glyph_c = mix_rgba(mix_rgba(cx.theme.muted, cx.theme.text, hov * 0.7), cx.theme.accent, on_t);
            ui.glyph(g, 14.0 + 0.9 * hov - 0.8 * prs, ui.at(b, 12.0, 16.0) + 8.0, cy, glyph_c);
            let more = matches!(opt, Opt::Radio(_));
            let tw = w - 40.0 - 48.0 - if more { 26.0 } else { 0.0 };
            ui.label(cx.t(key), 12.0, 500, ui.at(b, 36.0, tw), tw, cy, Align::Start, cx.theme.text);
            let end = ui.at(b, w - 48.0, 36.0);
            let mut hit = false;
            match opt {
                Opt::Link(_) => {
                    let nudge = if cx.rtl { -2.5 * hov } else { 2.5 * hov };
                    let chev_c = mix_rgba(cx.theme.muted, cx.theme.text, hov * 0.85);
                    ui.glyph(if cx.rtl { glyph::CHEVRON_LEFT } else { glyph::CHEVRON_RIGHT }, 11.0, end + 26.0 + nudge, cy, chev_c);
                }
                _ => hit = ui.glass_toggle(end, cy, on),
            }
            if let Opt::Radio(i) = opt {
                let m = [ui.at(b, w - 48.0 - 28.0, 24.0), cy - crate::widgets::ls(12.0), 24.0, 24.0];
                if ui.icon_button(m, '', 12.0, cx.theme.muted, None) || ui.clicked_with(b, Button::Right) {
                    self.radio_list = if self.radio_list == Some(i) { None } else { Some(i) };
                    continue;
                }
            }
            if hit || ui.clicked(b) {
                match opt {
                    Opt::Radio(i) => {
                        if let Some(v) = self.radio(cx, i) {
                            self.held[i] = Some((!v, Instant::now()));
                            ui.act(Act::Radio(RADIOS[i], !v));
                        }
                    }
                    Opt::Flag("dnd", v) => ui.act(Act::Dnd(!v)),
                    Opt::Flag(n, v) => ui.act(Act::Flag(n, !v)),
                    Opt::Link(t) => {
                        ui.act(Act::Open(t.into()));
                        ui.close_flyout = true;
                    }
                }
            }
        }
        y += 4.0 * (OPT_H + 6.0) + 8.0;
        // The footer band: the account at the start, Lucent settings and power at the end.
        let h = 52.0;
        let band = [r[0] - 12.0, y, r[2] + 24.0, h];
        ui.quad(lucent_render::Quad::new(band[0], band[1], band[2], band[3], cx.theme.card).radius(cx.card_radius.min(14.0)));
        ui.hairline(band[0] + 14.0, band[1], band[2] - 28.0);
        let cy = y + h / 2.0;
        let user = std::env::var("USERNAME").unwrap_or_default();
        let aw = (ui.measure(&user, 13.0, 500) + 52.0).min(r[2] / 2.0);
        let acc = [ui.at(r, 0.0, aw), cy - crate::widgets::ls(18.0), aw, 36.0];
        let acc_hov = ui.ease_id(0x534D_4143, if ui.hovered(acc) { 1.0 } else { 0.0 }, 18.0);
        let acc_prs = ui.ease_id(0x534D_4144, if ui.held(acc) { 1.0 } else { 0.0 }, 28.0);
        if ui.row(acc) {
            ui.act(Act::Open("ms-settings:yourinfo".into()));
            ui.close_flyout = true;
        }
        let ax = ui.at(acc, 6.0, 28.0);
        let av_bg = mix_rgba(cx.theme.track, cx.theme.card_hover, acc_hov);
        ui.quad(lucent_render::Quad::new(ax, cy - crate::widgets::ls(14.0), 28.0, 28.0, av_bg).radius(14.0).scaled(1.0 + 0.04 * acc_hov - 0.06 * acc_prs));
        ui.glyph('', 13.0 * (1.0 + 0.05 * acc_hov - 0.06 * acc_prs), ax + 14.0, cy, cx.theme.text);
        ui.label(&user, 13.0, 500, ui.at(acc, 42.0, aw - 48.0), aw - 48.0, cy, Align::Start, cx.theme.text);
        let p = [ui.at(r, r[2] - QUICK, QUICK), cy - QUICK / 2.0, QUICK, QUICK];
        let lit = (self.power_open || self.armed.is_some()).then_some(cx.theme.card_hover);
        if ui.icon_button(p, glyph::POWER, 15.0, cx.theme.text, lit) {
            // The dock's glass menu at the button, over the card: Lock · Sleep · Restart · Shut down.
            self.power_open = false;
            self.armed = None;
            ui.act(Act::PowerMenu);
        }
        let s = [ui.at(r, r[2] - 2.0 * QUICK - 4.0, QUICK), cy - QUICK / 2.0, QUICK, QUICK];
        if ui.icon_button(s, '', 15.0, cx.theme.text, None) {
            ui.act(Act::LucentSettings);
            ui.close_flyout = true;
        }
        // Discord: the Lucent server (every wallpaper from the video).
        let d = [ui.at(r, r[2] - 3.0 * QUICK - 8.0, QUICK), cy - QUICK / 2.0, QUICK, QUICK];
        let d_hov = ui.ease_id(0x534D_4449, if ui.hovered(d) { 1.0 } else { 0.0 }, 18.0);
        let d_prs = ui.ease_id(0x534D_444A, if ui.held(d) { 1.0 } else { 0.0 }, 28.0);
        if ui.icon_button(d, ' ', 1.0, cx.theme.text, None) {
            ui.act(Act::Open(crate::settings::DISCORD_URL.into()));
            ui.close_flyout = true;
        }
        let k = 18.0 * (1.0 + 0.08 * d_hov - 0.09 * d_prs);
        ui.app_icon(crate::settings::DISCORD_ICON, [d[0] + (d[2] - k) / 2.0, d[1] + (d[3] - k) / 2.0, k, k]);
        let s = d;
        // The active profile (or « Profils »): opens the profiles row above the options.
        let label = cx.data.get("profiles").get("active").and_then(Value::as_str).map(str::to_string);
        let label = label.unwrap_or_else(|| super::folder::s(cx.lang, "Profils", "Profiles").to_string());
        let end = if cx.rtl { s[0] + s[2] + 6.0 } else { s[0] - 6.0 };
        let prof_ring = self.profiles_open.then(|| with_alpha(cx.theme.accent, 0.85));
        let (pb, go) = ui.pill_button_ring(end, cy, &label, 12.0, !cx.rtl, prof_ring);
        if go {
            self.profiles_open = !self.profiles_open;
            self.profile_bar = None;
            self.profile_renaming = None;
            ui.act(Act::LoadProfiles);
        }
        // An update found by the background check: a small green « Install and restart » before the profile pill.
        if matches!(text(cx.data.get("update"), "state"), "available" | "failed") {
            let end = if cx.rtl { pb[0] + pb[2] + 6.0 } else { pb[0] - 6.0 };
            let label = tr(cx.lang, Text::UpdateInstall);
            let (_, go) = ui.pill_button_ring(end, cy, label, 11.0, !cx.rtl, Some([0.2, 0.78, 0.35, 0.9]));
            if go {
                ui.act(Act::UpdateNow);
                ui.close_flyout = true;
            }
        }
        y + h - top
    }
}

/// A folder's icon: a frosted rounded square with its first four apps in a 2 x 2 grid.
fn folder_icon(ui: &mut Ui, g: &Group, f: [f32; 4]) {
    let theme = ui.t();
    ui.quad(lucent_render::Quad::new(f[0], f[1], f[2], f[3], theme.track).radius(f[2] * 0.3).border(1.0, theme.border));
    let pad = f[2] * 0.12;
    let gap = f[2] * 0.07;
    let s = (f[2] - 2.0 * pad - gap) / 2.0;
    for (k, a) in g.apps.iter().take(4).enumerate() {
        let x = f[0] + pad + (k % 2) as f32 * (s + gap);
        let y = f[1] + pad + (k / 2) as f32 * (s + gap);
        ui.app_icon(&a.icon, [x, y, s, s]);
    }
}

#[derive(Clone, Copy)]
enum Opt {
    Radio(usize),
    Flag(&'static str, bool),
    Link(&'static str),
}

/// An option row's height.
const OPT_H: f32 = 40.0;

impl DockWidget for StartMenu {
    fn width(&mut self, _cx: &Cx, _m: &mut dyn crate::dock::Measure, _span: Span, _size: &crate::ui::theme::Size) -> f32 {
        0.0
    }

    fn tile(&mut self, _ui: &mut Ui, _r: [f32; 4], _span: Span) {}

    fn flyout_width(&self, cx: &Cx) -> Option<f32> {
        Some(self.active_width(cx))
    }

    fn flyout_max_height(&self, _cx: &Cx) -> f32 {
        // No artificial height cap: `widgets/mod.rs` clamps solely to the monitor's available work area.
        UNBOUNDED_MAX
    }

    fn flyout_center_x(&self, cx: &Cx, window_w: f32) -> Option<f32> {
        (cx.settings.start_menu_centered && !cx.settings.side()).then_some(window_w * 0.5)
    }

    fn flyout_step(
        &mut self,
        cx: &Cx,
        input: &mut super::ui::Input,
        id_base: u64,
        anchor: [f32; 4],
        window: (f32, f32),
        max_h: f32,
        scale: f32,
        below: bool,
        card: [f32; 4],
        enabled: bool,
        closing: bool,
        acts: &mut Vec<Act>,
    ) -> bool {
        let active_id = id_base + RESIZE_ACTIVE_ID;
        if closing {
            if self.resizing.take().is_some() && input.active == Some(active_id) {
                input.active = None;
            }
            return false;
        }
        if let Some(p) = self.pending_size {
            let synced = cx.settings.start_menu_expanded == p.expanded
                && (cx.settings.start_menu_width - p.width).abs() < 1.0
                && (cx.settings.start_menu_height - p.height).abs() < 1.0
                && cx.settings.start_menu_rows == p.rows;
            if synced || p.at.elapsed().as_secs() >= 2 {
                self.pending_size = None;
            }
        }
        let max_w = (window.0 - 2.0 * super::EDGE).max(WIDTH);
        let content_max_h = (max_h - 2.0 * super::FLYOUT_PAD).max(ROWS as f32 * CELL_H + 240.0);
        let min_area_h = if self.all_apps && self.query.trim().is_empty() { LIST_H } else { ROWS as f32 * CELL_H };
        let max_area_h = (content_max_h - self.measured_chrome()).max(min_area_h);
        if self.anim_w <= 0.0 {
            self.anim_w = self.target_width(cx, max_w);
        } else {
            self.anim_w = self.anim_w.clamp(WIDTH, max_w);
        }
        if self.anim_h <= 0.0 {
            self.anim_h = self.target_area_h(cx, max_area_h);
        } else {
            self.anim_h = self.anim_h.clamp(min_area_h, max_area_h);
        }
        let mut moving = false;
        let side = cx.settings.side();
        // Initiate edge/corner drag resize before `flyout_width` so width & height react on the exact same frame.
        if self.resizing.is_none() && enabled && self.drag.is_none() && card[3] > 0.0 {
            if let Some((px, py, Button::Left)) = input.press {
                let edge = resize_edge_for_card(card, (px, py), below);
                if edge != 0 {
                    let start_w = self.anim_w.clamp(WIDTH, max_w);
                    let start_h = self.anim_h.clamp(min_area_h, max_area_h);
                    let start_cursor = resize_cursor(scale, side, (px, py));
                    self.resizing = Some(MenuResize {
                        edge,
                        start_cursor,
                        start_h,
                        start_left: card[0],
                        start_right: card[0] + card[2],
                        anchor_cx: anchor[0] + anchor[2] * 0.5,
                        window_w: window.0,
                        cur_w: start_w,
                        cur_h: start_h,
                    });
                    input.active = Some(active_id);
                    input.press = None;
                    moving = true;
                }
            }
        }
        if let Some(mut rs) = self.resizing {
            let (cx_, cy_) = resize_cursor(scale, side, input.cursor);
            if (rs.edge & 1) != 0 {
                let dy = if below { cy_ - rs.start_cursor.1 } else { rs.start_cursor.1 - cy_ };
                rs.cur_h = (rs.start_h + dy).clamp(min_area_h, max_area_h);
            }
            if (rs.edge & 6) != 0 {
                rs.cur_w = drag_width(rs.edge, rs.start_left, rs.start_right, rs.anchor_cx, rs.window_w, max_w, cx_ - rs.start_cursor.0);
            }
            if input.down && primary_mouse_down(input.down) {
                self.resizing = Some(rs);
                input.active = Some(active_id);
                moving = true;
            } else {
                self.resizing = None;
                input.down = false;
                if input.active == Some(active_id) {
                    input.active = None;
                }
                input.release = None;
                input.press_at = None;
                let final_w = rs.cur_w.round().clamp(WIDTH, max_w);
                let final_h = rs.cur_h.round().clamp(min_area_h, max_area_h);
                let expanded = final_w > WIDTH + 8.0 || final_h > ROWS as f32 * CELL_H + 8.0;
                let (width, height, rows) = if expanded {
                    (final_w as f64, final_h as f64, ((final_h / CELL_H).round().max(ROWS as f32)) as u32)
                } else {
                    (0.0, 0.0, 0)
                };
                self.pending_size = Some(PendingSize { expanded, width, height, rows, at: Instant::now() });
                acts.push(Act::StartMenuSize { expanded, width, height, rows });
                moving = true;
            }
        }
        // Smoothly damp width & height together in lockstep (crisp during drag, silky glide on expand/collapse).
        let now = Instant::now();
        let dt = self.anim_at.map_or(1.0 / 60.0, |t| {
            let elapsed = now.duration_since(t).as_secs_f32();
            if elapsed > 0.06 { 1.0 / 60.0 } else { elapsed.clamp(0.0, 0.05) }
        });
        self.anim_at = Some(now);
        let reduced = crate::motion::reduced();
        let goal_w = self.target_width(cx, max_w);
        let goal_h = self.target_area_h(cx, max_area_h);
        let rate = if self.resizing.is_some() { DRAG_RATE } else { SIZE_RATE };
        let (next_w, move_w) = step_smooth(self.anim_w, goal_w, dt, rate, reduced);
        let (next_h, move_h) = step_smooth(self.anim_h, goal_h, dt, rate, reduced);
        self.anim_w = next_w;
        self.anim_h = next_h;
        moving || move_w || move_h
    }

    fn flyout_reserve(&self, cx: &Cx) -> Option<(f32, f32)> {
        if let Some(rs) = self.resizing {
            let rw = if (rs.edge & 6) != 0 { UNBOUNDED_MAX } else { self.anim_w.max(rs.cur_w).max(WIDTH) };
            let rh = if (rs.edge & 1) != 0 {
                UNBOUNDED_MAX
            } else if self.last_h > 0.0 {
                self.last_h + 2.0 * super::FLYOUT_PAD
            } else {
                self.anim_h + self.measured_chrome() + 2.0 * super::FLYOUT_PAD
            };
            return Some((rw, rh));
        }
        let tw = self.target_width(cx, UNBOUNDED_MAX);
        let th = self.target_area_h(cx, UNBOUNDED_MAX);
        if (self.anim_w > 0.0 && tw > self.anim_w + 0.5) || (self.anim_h > 0.0 && th > self.anim_h + 0.5) {
            return Some((tw.max(self.anim_w), th + self.measured_chrome() + 2.0 * super::FLYOUT_PAD));
        }
        None
    }

    fn flyout_hit_pad(&self, below: bool) -> [f32; 4] {
        if below {
            [RESIZE_OUT, 0.0, RESIZE_OUT, RESIZE_OUT]
        } else {
            [RESIZE_OUT, RESIZE_OUT, RESIZE_OUT, 0.0]
        }
    }

    fn flyout_cursor(&self, card: [f32; 4], p: (f32, f32), below: bool) -> super::CursorKind {
        let edge = self.resizing.map_or_else(|| resize_edge_for_card(card, p, below), |rs| rs.edge);
        cursor_for_edge(edge, below)
    }

    fn opened(&mut self, acts: &mut Vec<Act>) {
        *self = StartMenu {
            held: self.held,
            pruned: self.pruned,
            groups: std::mem::take(&mut self.groups),
            raw: self.raw.take(),
            order: std::mem::take(&mut self.order),
            order_raw: self.order_raw.take(),
            ..StartMenu::default()
        };
        acts.push(Act::AllApps);
        acts.push(Act::LoadNote(NOTE.into()));
        acts.push(Act::LoadNote(ORDER_NOTE.into()));
        acts.push(Act::LoadProfiles);
    }

    fn flyout(&mut self, ui: &mut Ui, r: [f32; 4]) -> f32 {
        self.sync(ui.cx);
        self.prune(ui);
        let below = ui.cx.settings.top() || ui.cx.settings.position == "left";
        let min_area_h = if self.all_apps && self.query.trim().is_empty() { LIST_H } else { ROWS as f32 * CELL_H };
        let max_area_h = (r[3] - self.measured_chrome()).max(min_area_h);
        if self.anim_w <= 0.0 {
            let max_w = if ui.window_w > 0.0 { (ui.window_w - 2.0 * super::EDGE).max(WIDTH) } else { UNBOUNDED_MAX };
            self.anim_w = self.target_width(ui.cx, max_w);
        }
        if self.anim_h <= 0.0 {
            self.anim_h = self.target_area_h(ui.cx, max_area_h);
        }
        let cols = cols_for_content(r[2]);
        let max_fit_rows = (((max_area_h + 10.0) / CELL_H).floor().max(ROWS as f32)) as usize;
        let rows = (((self.anim_h - 0.5) / CELL_H).ceil().max(ROWS as f32) as usize).clamp(ROWS, max_fit_rows.max(ROWS));
        self.eff_cols = cols;
        self.eff_rows = rows;
        let saved_enabled = ui.enabled;
        if self.resizing.is_some() {
            ui.enabled = false;
        }
        self.keys(ui);
        let cx = ui.cx;
        let mut y = r[1];
        // Search pill + smoothly animated expand/collapse circular button on its trailing side.
        let exp_w = 36.0;
        let exp_gap = 8.0;
        let search_w = (r[2] - exp_w - exp_gap).max(120.0);
        let search_x = ui.at(r, 0.0, search_w);
        let sr = [search_x, y, search_w, SEARCH_H];
        let sr_hov = ui.ease_id(0x534D_5352, if ui.hovered(sr) || !self.query.is_empty() { 1.0 } else { 0.0 }, 16.0);
        let sr_border = mix_rgba(cx.theme.border, with_alpha(cx.theme.text, 0.24), sr_hov * 0.65);
        ui.quad(lucent_render::Quad::new(sr[0], sr[1], sr[2], sr[3], cx.theme.track).radius(SEARCH_H / 2.0).border(1.0, sr_border));
        ui.glyph(glyph::SEARCH, 14.0, ui.at(sr, 18.0, 14.0) + 7.0, y + SEARCH_H / 2.0, mix_rgba(cx.theme.muted, cx.theme.text, sr_hov * 0.45));
        ui.edit_line([ui.at(sr, 42.0, sr[2] - 54.0), y, sr[2] - 54.0, SEARCH_H], &self.query, cx.t("sysmenu.searchPlaceholder"), if self.renaming.is_none() { Some(&mut self.caret) } else { None }, 14.0);
        let (expanded, saved_w, saved_h, saved_rows) = self.effective_size_setting(cx);
        let exp_btn = [ui.at(r, r[2] - exp_w, exp_w), y + (SEARCH_H - exp_w) / 2.0, exp_w, exp_w];
        let exp_hov = ui.ease_id(0x534D_4550, if ui.hovered(exp_btn) { 1.0 } else { 0.0 }, 18.0);
        let exp_prs = ui.ease_id(0x534D_4551, if ui.held(exp_btn) { 1.0 } else { 0.0 }, 30.0);
        let exp_on = ui.ease_id(0x534D_4552, if expanded { 1.0 } else { 0.0 }, 14.0);
        let exp_scale = 1.0 + 0.05 * exp_hov - 0.10 * exp_prs;
        if exp_on > 0.02 || exp_hov > 0.02 {
            let halo = mix_rgba(with_alpha(cx.theme.text, 0.10 * exp_hov), with_alpha(cx.theme.accent, 0.28 * (0.65 + 0.35 * exp_hov)), exp_on);
            ui.quad(lucent_render::Quad::new(exp_btn[0], exp_btn[1] + 1.0, exp_btn[2], exp_btn[3], with_alpha(halo, halo[3] * (1.0 - exp_prs))).radius(exp_w / 2.0).soft(5.0).scaled(exp_scale));
        }
        let exp_bg = mix_rgba(mix_rgba(cx.theme.track, cx.theme.card_hover, exp_hov), with_alpha(cx.theme.accent, 0.18 + 0.08 * exp_hov), exp_on * 0.65);
        let exp_edge = mix_rgba(cx.theme.border, with_alpha(cx.theme.accent, 0.55), (exp_on * 0.8 + exp_hov * 0.25).min(1.0));
        ui.quad(lucent_render::Quad::new(exp_btn[0], exp_btn[1], exp_btn[2], exp_btn[3], exp_bg).radius(exp_w / 2.0).border(1.0, exp_edge).scaled(exp_scale));
        let exp_ink = mix_rgba(mix_rgba(cx.theme.muted, cx.theme.text, exp_hov), cx.theme.accent, exp_on);
        ui.glyph(
            if expanded { glyph::COLLAPSE } else { glyph::EXPAND },
            13.0 * (1.0 + 0.08 * exp_hov - 0.10 * exp_prs),
            exp_btn[0] + exp_btn[2] / 2.0,
            exp_btn[1] + exp_btn[3] / 2.0,
            exp_ink,
        );
        if ui.clicked(exp_btn) {
            let next_expanded = !expanded;
            self.pending_size = Some(PendingSize { expanded: next_expanded, width: saved_w, height: saved_h, rows: saved_rows, at: Instant::now() });
            ui.act(Act::StartMenuSize {
                expanded: next_expanded,
                width: saved_w,
                height: saved_h,
                rows: saved_rows,
            });
            ui.moving = true;
        }
        y += SEARCH_H + 16.0;
        let (cmds, grid, searching) = self.results(cx);
        let selected = self.pick(cx, &cmds, &grid).and_then(|i| i.checked_sub(cmds.len())).and_then(|i| grid.get(i));
        let app = match selected { Some(Item::App(a, _)) => Some(a), _ => None };
        let head = self.header(ui, r, y, searching, app);
        // The menu is as tall as a flyout gets: what a taller header (a right-clicked app's actions) takes comes off the
        // list under it, not off the account row.
        let taller = (head - 28.0).max(0.0);
        y += head + 6.0;
        let middle_start = y;
        if self.all_apps && !searching {
            y += self.all_list(ui, r, y, (self.anim_h - taller).max(LIST_ROW));
        } else {
            let pick = self.pick(cx, &cmds, &grid);
            let mut clicked = None;
            for (i, cmd) in cmds.iter().enumerate() {
                if self.cmds.draw_item(ui, cmd, [r[0], y + i as f32 * CMD_H, r[2], CMD_H - 2.0], pick == Some(i)) {
                    clicked = Some(i);
                }
            }
            if let Some(i) = clicked {
                self.select(i);
                self.run_command(ui, &cmds[i]);
            }
            // The commands take whole lines of the grid: the menu keeps its height.
            let taken = cmds.len().div_ceil(2) as f32 * CELL_H;
            y += taken;
            let base_area = (self.anim_h - taken).max(0.0);
            let area = base_area - taller.min((base_area - grid.len().div_ceil(cols) as f32 * CELL_H).max(0.0));
            if grid.is_empty() && cmds.is_empty() {
                let msg = if !searching {
                    cx.t("sysmenu.noPins")
                } else if text(cx.data.get("search"), "query") == self.query {
                    cx.t("search.noResults")
                } else {
                    ""
                };
                ui.wrapped(msg, 12.0, 400, r[0] + 40.0, r[2] - 80.0, y + area / 2.0 - 16.0, 16.0, cx.theme.muted);
            }
            let cell = pick.and_then(|i| i.checked_sub(cmds.len()));
            let cw = r[2] / cols as f32;
            let slot = |ui: &Ui, k: usize| [ui.at(r, (k % cols) as f32 * cw, cw), y + (k / cols) as f32 * CELL_H, cw - 4.0, CELL_H - 4.0];
            // Folder open / close progress.
            if self.fold.is_some() {
                let now = Instant::now();
                let dt = self.fold_at.map_or(0.0, |t| (now - t).as_secs_f32().min(0.05));
                self.fold_at = Some(now);
                let step = dt / FOLD_S;
                self.fold_t = if self.fold_open { (self.fold_t + step).min(1.0) } else { (self.fold_t - step).max(0.0) };
                if self.fold_t <= 0.0 && !self.fold_open {
                    self.fold = None;
                } else if (self.fold_open && self.fold_t < 1.0) || !self.fold_open {
                    ui.moving = true;
                }
            }
            let t = if self.fold.is_some() { self.fold_t } else { 0.0 };
            let live = self.drag.as_ref().is_some_and(|d| d.live) && t < 0.5;
            // While dragging: the grid without the dragged item (base), shown with it at its insertion slot.
            let groups = self.groups.clone();
            let dkey = self.drag.as_ref().map(|d| match (&d.app, &d.item) {
                (Some(a), _) => format!("app:{}", a.target.to_lowercase()),
                (None, it) => key(it, &groups),
            });
            let base: Vec<Item> = grid.iter().filter(|it| Some(key(it, &groups)) != dkey).cloned().collect();
            if live {
                let d = self.drag.as_mut().expect("live drag");
                if d.ins.is_none() && d.from.is_none() {
                    d.ins = grid.iter().position(|it| Some(key(it, &groups)) == dkey);
                }
            }
            let shown_of = |d: &Option<Drag>| -> Vec<Item> {
                match d.as_ref().filter(|_| live).and_then(|d| d.ins.map(|i| (i, d))) {
                    Some((i, d)) => {
                        let mut v = base.clone();
                        let it = match &d.app {
                            Some(a) => Item::App(a.clone(), None),
                            None => d.item.clone(),
                        };
                        v.insert(i.min(v.len()), it);
                        v.truncate(cols * rows);
                        v
                    }
                    None if live => base.clone(),
                    None => grid.clone(),
                }
            };
            let mut shown = shown_of(&self.drag);
            // The cursor over a slot: its centre joins (an app onto an app or folder), its sides move the dragged
            // item before / after that one.
            if live {
                let c = ui.input.cursor;
                if let Some(k) = (0..shown.len()).find(|&k| inside(slot(ui, k), c)) {
                    let b = slot(ui, k);
                    let it = shown[k].clone();
                    let d = self.drag.as_mut().expect("live drag");
                    let is_self = Some(key(&it, &groups)) == dkey;
                    let centre = (c.0 - (b[0] + b[2] / 2.0)).abs() < b[2] * 0.22;
                    d.merge = None;
                    if !is_self {
                        if centre && d.app.is_some() {
                            // A tile under the middle of the cursor is the join target, straight away.
                            d.merge = Some(it.clone());
                            d.ins_at = None;
                        } else if let Some(j) = base.iter().position(|x| key(x, &groups) == key(&it, &groups)) {
                            let after = (c.0 > b[0] + b[2] / 2.0) != ui.cx.rtl;
                            let want = if after { j + 1 } else { j };
                            // The tiles only make room once the cursor has rested on this edge: crossing the grid
                            // to reach a tile must not shuffle that tile away from under the cursor.
                            let rested = d.ins_at.is_some_and(|(w, at)| w == want && at.elapsed() >= SHIFT_DELAY);
                            if d.ins == Some(want) {
                                d.ins_at = None;
                            } else if rested {
                                d.ins = Some(want);
                                d.ins_at = None;
                            } else {
                                if d.ins_at.map(|(w, _)| w) != Some(want) {
                                    d.ins_at = Some((want, Instant::now()));
                                }
                                ui.wake_in(SHIFT_DELAY.as_secs_f32());
                            }
                        }
                    }
                } else if let Some(d) = self.drag.as_mut() {
                    d.merge = None;
                    d.ins_at = None;
                }
                shown = shown_of(&self.drag);
            }
            // Cells glide to their slots.
            let now = Instant::now();
            let dt = self.pos_at.map_or(0.0, |p| (now - p).as_secs_f32().min(0.05));
            self.pos_at = Some(now);
            let k_ease = 1.0 - (-dt * 16.0).exp();
            let mut rects = Vec::with_capacity(shown.len());
            for (k, it) in shown.iter().enumerate() {
                let b = slot(ui, k);
                let p = self.pos.entry(key(it, &groups)).or_insert([b[0], b[1]]);
                p[0] += (b[0] - p[0]) * k_ease;
                p[1] += (b[1] - p[1]) * k_ease;
                if (b[0] - p[0]).abs() > 0.3 || (b[1] - p[1]).abs() > 0.3 {
                    ui.moving = true;
                } else {
                    *p = [b[0], b[1]];
                }
                rects.push([p[0], p[1], b[2], b[3]]);
            }
            self.pos.retain(|k, _| shown.iter().any(|it| key(it, &groups) == *k));
            let grid = shown.clone();
            let merge_rect = self.drag.as_ref().and_then(|d| d.merge.as_ref()).and_then(|m| grid.iter().position(|it| it == m)).map(|k| rects[k]);
            // The grid stays drawn under an open folder (Windows keeps the rest of Start visible). Only the cells
            // the card lies on are skipped: labels draw over quads, so they would bleed through the card.
            // Clipped to `area` so partially revealed rows glide cleanly into view during smooth resize.
            ui.clipped([r[0], y, r[2], area], |ui| {
                let saved = ui.alpha;
                let enabled = ui.enabled;
                let card = self.folder_card([r[0], y, r[2], area]);
                ui.enabled = enabled && t == 0.0;
                let target = if live {
                    merge_rect
                } else {
                    rects.iter().copied().find(|b| ui.hovered(*b)).or_else(|| cell.filter(|_| searching).and_then(|c| rects.get(c).copied()))
                };
                let mut glow = std::mem::take(&mut self.glow);
                glow.draw(ui, target);
                self.glow = glow;
                let covered = |b: [f32; 4]| card.is_some_and(|c| c[0] < b[0] + b[2] && b[0] < c[0] + c[2] && c[1] < b[1] + b[3] && b[1] < c[1] + c[3]);
                for (item, b) in grid.iter().zip(&rects) {
                    // The dragged item's own slot stays empty: it rides under the cursor.
                    if live && Some(key(item, &groups)) == dkey {
                        continue;
                    }
                    if covered(*b) {
                        continue;
                    }
                    self.cell(ui, item, *b);
                }
                ui.alpha = saved;
                ui.enabled = enabled;
            });
            let panel = self.folder_panel(ui, [r[0], y, r[2], area], t);
            // Dragging an app out of the open folder closes it, so the grid shows again.
            if live && self.fold_open && panel.is_some_and(|p| !inside(p, ui.input.cursor)) {
                self.close_folder(ui);
            }
            self.drag_step(ui, &shown, panel);
            y += area;
        }
        let middle_used = (y - middle_start).max(0.0);
        y += 14.0;
        y += self.footer(ui, r, y);
        ui.enabled = saved_enabled;
        let used = y - r[1];
        // Subtract `taller` (which already came out of `middle_used`) so right-click action bars never double-shrink `max_area_h`.
        self.chrome_h = (used - (middle_used + taller)).clamp(240.0, 900.0);
        self.last_h = used;
        // Paint smoothly animated edge resize pills using this frame's exact `used` height (zero 1-frame lag).
        let card_h = used.min(r[3]);
        let card = [
            r[0] - super::FLYOUT_PAD,
            r[1] - super::FLYOUT_PAD,
            r[2] + 2.0 * super::FLYOUT_PAD,
            card_h + 2.0 * super::FLYOUT_PAD,
        ];
        let hot_edge = self.resizing.map_or_else(|| resize_edge_for_card(card, ui.input.cursor, below), |rs| rs.edge);
        let dragging_edge = self.resizing.map_or(0, |rs| rs.edge);
        let vert_h = ui.ease_id(0x534D_5201, if (hot_edge & 1) != 0 { 1.0 } else { 0.0 }, 16.0);
        let vert_d = ui.ease_id(0x534D_5202, if (dragging_edge & 1) != 0 { 1.0 } else { 0.0 }, 22.0);
        let grip_w = 42.0 + 26.0 * vert_h;
        let grip_h = 3.0 + 1.0 * vert_h;
        let grip_y = if below { r[1] + card_h + 5.0 - 0.5 * vert_h } else { r[1] - 8.0 - 0.5 * vert_h };
        let grip_c = mix_rgba(with_alpha(cx.theme.text, 0.18 + 0.40 * vert_h), with_alpha(cx.theme.accent, 0.92), vert_d);
        if vert_h > 0.02 || vert_d > 0.02 {
            let glow_c = mix_rgba(with_alpha(cx.theme.text, 0.16 * vert_h), with_alpha(cx.theme.accent, 0.42), vert_d);
            ui.quad(lucent_render::Quad::new(r[0] + (r[2] - grip_w) / 2.0, grip_y, grip_w, grip_h, glow_c).radius(grip_h / 2.0).soft(4.0));
        }
        ui.quad(lucent_render::Quad::new(r[0] + (r[2] - grip_w) / 2.0, grip_y, grip_w, grip_h, grip_c).radius(grip_h / 2.0));
        for (idx, (bit, sx_base)) in [(4u8, r[0] - 8.0), (2u8, r[0] + r[2] + 5.5)].into_iter().enumerate() {
            let id_off = (idx as u64) * 4;
            let sh_t = ui.ease_id(0x534D_5210 + id_off, if (hot_edge & bit) != 0 { 1.0 } else { 0.0 }, 16.0);
            let sd_t = ui.ease_id(0x534D_5211 + id_off, if (dragging_edge & bit) != 0 { 1.0 } else { 0.0 }, 22.0);
            let sh = 28.0 + 26.0 * sh_t;
            let sw = 2.5 + 1.3 * sh_t;
            let sx = sx_base - 0.5 * (sw - 2.5);
            let sc = mix_rgba(with_alpha(cx.theme.text, 0.09 + 0.48 * sh_t), with_alpha(cx.theme.accent, 0.92), sd_t);
            if sh_t > 0.02 || sd_t > 0.02 {
                let glow_c = mix_rgba(with_alpha(cx.theme.text, 0.14 * sh_t), with_alpha(cx.theme.accent, 0.42), sd_t);
                ui.quad(lucent_render::Quad::new(sx, r[1] + (card_h - sh) / 2.0, sw, sh, glow_c).radius(sw / 2.0).soft(4.0));
            }
            ui.quad(lucent_render::Quad::new(sx, r[1] + (card_h - sh) / 2.0, sw, sh, sc).radius(sw / 2.0));
        }
        let dot_y = if below { r[1] + card_h + 3.0 } else { r[1] - 8.5 };
        for (idx, (bit, dx)) in [(5u8, r[0] - 8.5), (3u8, r[0] + r[2] + 3.0)].into_iter().enumerate() {
            let id_off = (idx as u64) * 4;
            let ch_t = ui.ease_id(0x534D_5220 + id_off, if (hot_edge & bit) == bit { 1.0 } else { 0.0 }, 18.0);
            let cd_t = ui.ease_id(0x534D_5221 + id_off, if (dragging_edge & bit) == bit { 1.0 } else { 0.0 }, 22.0);
            if ch_t > 0.01 || cd_t > 0.01 {
                let s = 4.5 + 1.5 * ch_t;
                let cc = mix_rgba(with_alpha(cx.theme.text, 0.65 * ch_t), with_alpha(cx.theme.accent, 0.95), cd_t);
                ui.quad(lucent_render::Quad::new(dx, dot_y, s, s, cc).radius(s / 2.0).soft(2.0));
            }
        }
        used
    }

    fn needs(&self, open: bool) -> Vec<Need> {
        match (open, self.radio_list) {
            (false, _) => Vec::new(),
            (true, Some(0)) => vec![Need::Telemetry, Need::AppIndex, Need::Wifi],
            (true, Some(_)) => vec![Need::Telemetry, Need::AppIndex, Need::Bluetooth],
            (true, None) => vec![Need::Telemetry, Need::AppIndex],
        }
    }

    fn wants_focus(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unpinning_takes_the_app_out_of_its_folder() {
        let app = |target: &str| App { name: target.into(), target: target.into(), icon: String::new() };
        let groups = vec![
            Group { name: "A".into(), id: 1, apps: vec![app("a.lnk"), app("b.lnk")] },
            Group { name: "B".into(), id: 2, apps: vec![app("c.lnk")] },
        ];
        let after = unpin_from(groups, "A.LNK");
        assert_eq!(after.len(), 2, "the folder keeps its other app: {after:?}");
        assert_eq!(after[0].apps.len(), 1);
        assert_eq!(after[0].apps[0].target, "b.lnk");
        // The last app of a folder leaves the folder itself gone, as « Unpin » from the grid does.
        let after = unpin_from(after, "c.lnk");
        assert_eq!(after.len(), 1);
        assert_eq!(after[0].name, "A");
    }

    #[test]
    fn opening_resets_everything_but_the_held_radios() {
        let mut m = StartMenu { query: "x".into(), all_apps: true, power_open: true, armed: Some(PowerAction::Restart), ..Default::default() };
        m.held[0] = Some((true, Instant::now()));
        let mut acts = Vec::new();
        m.opened(&mut acts);
        assert!(m.query.is_empty() && !m.all_apps && !m.power_open && m.armed.is_none());
        assert!(m.held[0].is_some());
        assert_eq!(acts, [Act::AllApps, Act::LoadNote(NOTE.into()), Act::LoadNote(ORDER_NOTE.into()), Act::LoadProfiles]);
    }

    #[test]
    fn enter_runs_the_command_said_but_never_steals_an_app() {
        let app = |n: &str| Item::App(App { name: n.into(), target: n.into(), icon: n.into() }, None);
        let cmds = |q: &str| super::super::answer::answers(q, lucent_core::i18n::Lang::En, chrono::Utc::now(), None).into_iter().map(search::Item::Answer).collect::<Vec<_>>();
        let pick = |q: &str, apps: &[Item]| default_pick(q, true, &cmds(q), apps);
        // A setting or a sum beats a loose app match.
        assert_eq!(pick("theme cobalt", &[app("Themes")]), Some(0));
        assert_eq!(pick("12*3", &[]), Some(0));
        // « obsidian » is a theme and « power » a settings page: the apps they name win.
        assert_eq!(pick("obsidian", &[app("Obsidian")]), Some(cmds("obsidian").len()));
        assert_eq!(pick("powerpoint", &[app("PowerPoint")]), Some(cmds("powerpoint").len()));
        assert!(!cmds("obsidian").is_empty() && !cmds("powerpoint").is_empty());
        // Nothing runs before the results for this query arrived.
        assert_eq!(default_pick("obsidian", false, &cmds("obsidian"), &[]), None);
    }

    #[test]
    fn a_search_hit_launches_its_own_path() {
        let h = serde_json::json!({ "name": "Notepad", "path": "C:\\x\\Notepad.lnk", "kind": "shortcut" });
        assert_eq!(hit(&h), App { name: "Notepad".into(), target: "C:\\x\\Notepad.lnk".into(), icon: "C:\\x\\Notepad.lnk".into() });
    }

    #[test]
    fn dropping_apps_makes_fills_and_empties_folders() {
        let a = |n: &str| App { name: n.into(), target: n.into(), icon: n.into() };
        let g = regroup(Vec::new(), &a("b"), None, None, Some(&a("a")), "F");
        assert_eq!(g, [Group { name: "F".into(), apps: vec![a("a"), a("b")], id: 1 }]);
        let g = regroup(g, &a("c"), None, Some(0), None, "F");
        assert_eq!(g[0].apps.len(), 3);
        // Down to two: the folder stays.
        let g = regroup(g, &a("c"), Some(0), None, None, "F");
        assert_eq!(g.len(), 1);
        assert_eq!(g[0].apps.len(), 2);
        // Down to one: still a folder, with its one app.
        let g = regroup(g, &a("b"), Some(0), None, None, "F");
        assert_eq!(g.len(), 1);
        assert_eq!(g[0].apps, [a("a")]);
        // No icon left: the folder dissolves on its own.
        let g = regroup(g, &a("a"), Some(0), None, None, "F");
        assert!(g.is_empty());
        // Nothing left to take out of.
        let g = regroup(g, &a("a"), Some(0), None, None, "F");
        assert!(g.is_empty());
    }
    #[test]
    fn the_saved_order_sorts_the_grid_and_keeps_items_past_it() {
        let a = |n: &str| Item::App(App { name: n.into(), target: n.into(), icon: n.into() }, None);
        let order = vec!["app:c".to_string(), "app:a".to_string()];
        assert_eq!(ordered(vec![a("a"), a("b"), a("c")], &order, &[]), [a("c"), a("a"), a("b")]);
        let old = vec!["app:x".to_string(), "app:a".to_string()];
        assert_eq!(new_order(&["app:a".into(), "app:b".into()], &old), ["app:a", "app:b", "app:x"]);
    }

    #[test]
    fn expanded_menu_scales_columns_rows_and_clamps_to_available_height() {
        assert_eq!(cols_for_content(WIDTH - 24.0), 6);
        assert_eq!(cols_for_content(EXPANDED_WIDTH - 24.0), 8);
        // No artificial upper cap on columns or rows: scales freely on wide/tall displays.
        assert_eq!(cols_for_content(1904.0 - 24.0), 19);
        assert_eq!(cols_for_content(2544.0 - 24.0), 26);
        // Short viewport clamps rows down to minimum 3 so the footer never clips.
        assert_eq!(fit_rows_for_height(7, 560.0), 3);
        // Tall 1080p / 1440p / 4K viewports allow arbitrary row counts that fit the screen.
        assert_eq!(fit_rows_for_height(5, 860.0), 5);
        assert_eq!(fit_rows_for_height(11, 1320.0), 11);
        // Typing an .exe extension still matches the app stem on Enter.
        let app = Item::App(App { name: "ReClass".into(), target: r"C:\Tools\ReClass.exe".into(), icon: String::new() }, None);
        assert_eq!(default_pick("reclass.exe", true, &[], &[app]), Some(0));
    }

    #[test]
    fn start_menu_resize_edges_cursors_drag_width_and_smooth_step() {
        use super::super::{CursorKind, place_flyout};
        let card = [200.0, 100.0, 600.0, 520.0];
        // Bottom dock (below = false): top edge, side edges, top corners, and interior.
        assert_eq!(cursor_for_edge(resize_edge_for_card(card, (500.0, 100.0), false), false), CursorKind::NsResize);
        assert_eq!(cursor_for_edge(resize_edge_for_card(card, (500.0, 96.0), false), false), CursorKind::NsResize);
        assert_eq!(cursor_for_edge(resize_edge_for_card(card, (200.0, 300.0), false), false), CursorKind::EwResize);
        assert_eq!(cursor_for_edge(resize_edge_for_card(card, (803.0, 300.0), false), false), CursorKind::EwResize);
        assert_eq!(cursor_for_edge(resize_edge_for_card(card, (202.0, 102.0), false), false), CursorKind::NwseResize);
        assert_eq!(cursor_for_edge(resize_edge_for_card(card, (798.0, 102.0), false), false), CursorKind::NeswResize);
        // Inside the search pill / content area: normal cursor (no stolen clicks).
        assert_eq!(cursor_for_edge(resize_edge_for_card(card, (500.0, 125.0), false), false), CursorKind::Default);
        // Bottom edge on a bottom dock is anchored to the bar, not resizable.
        assert_eq!(cursor_for_edge(resize_edge_for_card(card, (500.0, 620.0), false), false), CursorKind::Default);

        // Top dock (below = true): bottom edge and bottom corners mirror cleanly.
        assert_eq!(cursor_for_edge(resize_edge_for_card(card, (500.0, 620.0), true), true), CursorKind::NsResize);
        assert_eq!(cursor_for_edge(resize_edge_for_card(card, (798.0, 618.0), true), true), CursorKind::NwseResize);
        assert_eq!(cursor_for_edge(resize_edge_for_card(card, (202.0, 618.0), true), true), CursorKind::NeswResize);
        assert_eq!(cursor_for_edge(resize_edge_for_card(card, (500.0, 100.0), true), true), CursorKind::Default);

        // Exact inverse of `place_flyout` across centered, left-clamped, right-clamped, and full-width drags.
        let win_w = 1920.0;
        let max_w = win_w - 2.0 * super::super::EDGE;
        assert!((drag_width(2, 660.0, 1260.0, 960.0, win_w, max_w, 50.0) - 700.0).abs() < 0.01);
        assert!((drag_width(4, 660.0, 1260.0, 960.0, win_w, max_w, -50.0) - 700.0).abs() < 0.01);
        // Dragging right edge all the way across a 1920 px display reaches full monitor width without hitting 1040 px.
        let full_w = drag_width(2, 8.0, 608.0, 320.0, win_w, max_w, 1304.0);
        assert!((full_w - max_w).abs() < 0.01);
        // Shrinking from a left-clamped wide card back into centered range tracks the right edge 1:1.
        let shrunk_w = drag_width(2, 8.0, 1608.0, 700.0, win_w, max_w, -408.0);
        let placed = place_flyout([680.0, 1000.0, 40.0, 40.0], shrunk_w, 500.0, win_w, false);
        assert!((placed[0] + placed[2] - 1200.0).abs() < 0.01, "expected right edge 1200, got {:?}", placed);
        // Windows 11 centered Start menu places horizontally on screen center regardless of Start button X.
        let centered_card = super::super::place_flyout_at([40.0, 1000.0, 40.0, 40.0], Some(win_w * 0.5), 600.0, 500.0, win_w, false);
        assert!((centered_card[0] - 660.0).abs() < 0.01 && (centered_card[2] - 600.0).abs() < 0.01);
        // Dragging either side of a centered Start menu expands symmetrically from screen center.
        let sym_w = drag_width(2, 660.0, 1260.0, win_w * 0.5, win_w, max_w, 100.0);
        assert!((sym_w - 800.0).abs() < 0.01);

        // Smooth step converges monotonically without overshoot and snaps immediately under reduced motion.
        let mut v = WIDTH;
        let mut steps = 0;
        loop {
            let (next, moving) = step_smooth(v, EXPANDED_WIDTH, 1.0 / 60.0, SIZE_RATE, false);
            assert!(next >= v && next <= EXPANDED_WIDTH);
            v = next;
            steps += 1;
            if !moving || steps > 120 {
                break;
            }
        }
        assert_eq!(v, EXPANDED_WIDTH);
        assert!(steps > 5 && steps < 60, "expected smooth multi-frame ease, got {steps} steps");
        assert_eq!(step_smooth(WIDTH, EXPANDED_WIDTH, 1.0 / 60.0, SIZE_RATE, true), (EXPANDED_WIDTH, false));
    }
}

#[cfg(test)]
mod location_tests {
    #[test]
    fn only_disk_paths_have_a_file_location() {
        assert!(super::has_location(r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\Steam.lnk"));
        assert!(super::has_location("D:/Games"));
        assert!(!super::has_location(r"shell:AppsFolder\Microsoft.WindowsCalculator_8wekyb3d8bbwe!App"));
        assert!(!super::has_location("https://example.com"));
        assert!(!super::has_location("C:"));
    }
}
