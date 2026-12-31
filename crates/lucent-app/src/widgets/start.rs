//! Start menu (SystemMenu.tsx), drawn natively over the Start button. Top to bottom: a search pill, a 6 x 3 grid
//! (the dock pins, or the search results) or the A to Z « All apps » list, then the
//! quick tiles (Wi-Fi, Bluetooth and three switches the user picks) and its footer band: account, Lucent settings, power (Restart / Shut down
//! ask once more).
//!
//! The open menu takes the keyboard: typing searches, arrows move through the grid, Enter launches, Esc steps back
//! (pin bar, power confirmation, query) and then closes. A right-click on an app puts a Pin / Unpin bar in place of
//! the section header (the renderer draws texts after quads, so a popover over the grid would let labels through).

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

/// The Windows key pressed twice fast: the open menu turns to All apps at its next frame.
static SHOW_ALL: AtomicBool = AtomicBool::new(false);

pub fn show_all_apps() {
    SHOW_ALL.store(true, Ordering::Relaxed);
}

use lucent_core::i18n::{self, Dock, Text, tr};
use lucent_render::Quad;
use lucent_core::providers::site_icon;
use lucent_core::storage::settings::custom_start_tile;
use lucent_core::win32::power::PowerAction;
use serde_json::Value;

use super::data::{flag, list, text};
use super::search::{self, Search};
use super::caret::Caret;
use super::ui::{KeyIn, RED, Ui, glyph, inside};
use super::{Act, Cx, DockWidget, Need, Span};
use crate::dock::Button;
use crate::ui::paint::Align;
use crate::ui::theme::{Body, ink_on, with_alpha};

#[path = "start_v2.rs"]
mod v2;

pub fn make() -> Box<dyn DockWidget> {
    Box::new(StartMenu { v2: v2::enabled(), ..StartMenu::default() })
}

const WIDTH: f32 = 600.0;
const COLS: usize = 6;
const ROWS: usize = 3;
/// The open folder's card: three columns, like Windows.
const CARD_COLS: usize = 3;
/// The open folder's own scroll.
const FOLDER_SCROLL: u64 = 0xF01D;
/// The profiles row: its scroll, and the height the menu has left for it.
const PROFILES_SCROLL: u64 = 0xF01E;
const PROFILES_H: f32 = 54.0;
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

/// Shared frame metrics derived from the original Start menu's home layout (`flyout` below).
/// Both v1 and v2 use these exact constants; v2 never introduces its own fixed frame height.
pub(super) struct Frame {
    pub search_h: f32,
    pub search_gap: f32,
    pub head_h: f32,
    pub head_gap: f32,
    pub grid_h: f32,
    pub body_gap: f32,
    pub quick_h: f32,
    pub band_h: f32,
}

pub(super) fn frame() -> Frame {
    Frame {
        search_h: SEARCH_H,
        search_gap: 16.0,
        head_h: 28.0,
        head_gap: 6.0,
        grid_h: ROWS as f32 * CELL_H,
        body_gap: 14.0,
        quick_h: 2.0 * (TILE_H + 6.0) + 8.0,
        band_h: 52.0,
    }
}

impl Frame {
    /// Content height of the original Pinned home (540; the card adds 2 × `FLYOUT_PAD`).
    pub(super) fn content_h(&self) -> f32 {
        self.search_h + self.search_gap + self.head_h + self.head_gap + self.grid_h + self.body_gap + self.quick_h + self.band_h
    }
}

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

#[derive(Clone, Copy, PartialEq)]
enum Adding {
    App,
    Site,
}

#[derive(Default)]
struct StartMenu {
    /// Opt-in v2 layout; false (default) keeps the original menu's draw, input and data behaviour.
    v2: bool,
    /// v2 shared `⋯` / right-click menu; its state lives in `start_v2.rs`.
    v2_menu: Option<v2::Menu>,
    /// v2 gear popover and Scenes page state; lives in `start_v2.rs`.
    v2_gear: bool,
    v2_gear_just_opened: bool,
    v2_scenes: v2::Scenes,
    /// Display-only hover hint for v2's dynamic status text (never stored).
    v2_hint: Option<String>,
    /// Display-only keyboard-selected grid cell (for showing the `⋯` button on keyboard focus).
    v2_kbd_cell: Option<usize>,
    /// v2's quick row: which custom shortcut is opened into « icon + label », and how far.
    v2_q: v2::QuickAnim,
    /// v2's page shown and since when, and since when a popover is open: their entrances.
    v2_page: Option<(u8, Option<Instant>)>,
    v2_pop_since: Option<Instant>,
    /// v2's `Pinned | Modes` thumb: position (0..1), velocity and the last step's time.
    v2_tab: Option<(f32, f32, Instant)>,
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
    modes: super::modes::Modes,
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
    /// Quick tiles being edited, and the slot whose picker covers the app grid.
    editing: bool,
    picking: Option<usize>,
    /// Inside the picker: choosing an app (the search box filters them) or typing a web address.
    adding: Option<Adding>,
    site: String,
    site_caret: Caret,
    site_bad: bool,
    /// « Reset layout » was clicked once: the next click does it.
    reset_armed: bool,
    /// Edit mode: the tile (false) or footer icon (true) being dragged.
    moving_item: Option<(bool, &'static str)>,
    /// Website tiles whose icon was already asked for: once per run, so an offline or iconless site is left alone.
    icons_asked: HashSet<String>,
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
    let q = fold(q.trim());
    let named = matches!(apps.first(), Some(Item::App(a, _)) if fold(&a.name).starts_with(&what));
    let said = cmds.iter().position(|c| search::said(c, &q));
    match said {
        Some(i) if !named => Some(i),
        _ if !apps.is_empty() => Some(cmds.len()),
        _ => (!cmds.is_empty()).then_some(0),
    }
}

impl StartMenu {
    /// The app results for the current query arrived.
    fn fresh(&self, cx: &Cx) -> bool {
        text(cx.data.get("search"), "query") == self.query
    }

    /// The command rows and the grid under them, cut to the menu's fixed height, and whether a search is on.
    fn results(&self, cx: &Cx) -> (Vec<search::Item>, Vec<Item>, bool) {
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
        cmds.truncate(if alone { 2 * ROWS } else { 2 * (ROWS - 1) });
        grid.truncate(COLS * (ROWS - cmds.len().div_ceil(2)));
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
        if self.query.trim().is_empty() {
            let inside = |p: &App| self.groups.iter().any(|g| g.apps.iter().any(|a| a.target.eq_ignore_ascii_case(&p.target)));
            let items = (0..self.groups.len()).map(Item::Folder).chain(pins(cx).into_iter().filter(|p| !inside(p)).map(|p| Item::App(p, None)));
            let items = ordered(items.collect(), &self.order, &self.groups);
            return (items.into_iter().take(COLS * ROWS).collect(), false);
        }
        let r = cx.data.get("search");
        // Typed paths answer with paths: the launcher widget opens those, the menu lists apps only.
        let fresh = text(r, "query") == self.query && !flag(r, "paths");
        let hits = if fresh { list(r, "hits").iter().map(|h| Item::App(hit(h), None)).take(COLS * ROWS).collect() } else { Vec::new() };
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
        ui.scroll_to(FOLDER_SCROLL, 0.0);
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

    /// A close button: the plain muted ✕ of the default menu, or v2's larger one on a disc.
    fn x_button(&self, ui: &mut Ui, r: [f32; 4]) -> bool {
        if self.v2 {
            v2::close_button(ui, r)
        } else {
            let muted = ui.cx.theme.muted;
            ui.icon_button(r, glyph::CLOSE, 10.0, muted, None)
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
        self.v2_menu = None;
        self.cmds.set_query(ui, self.query.clone());
    }

    fn select(&mut self, i: usize) {
        self.selected = i;
        self.picked = true;
    }

    fn keys(&mut self, ui: &mut Ui) {
        let cx = ui.cx;
        for k in ui.keys() {
            // Esc leaves the tile picker, then Edit mode.
            // Choosing an app or a web address: Esc goes back to the picker.
            if let Some(adding) = self.adding {
                if matches!(k, KeyIn::Escape) {
                    self.adding = None;
                    self.query.clear();
                    continue;
                }
                if adding == Adding::Site {
                    match k {
                        KeyIn::Enter => self.add_site(ui),
                        _ => {
                            self.site_bad = false;
                            self.site_caret.key(&mut self.site, &k);
                        }
                    }
                    continue;
                }
                // Enter must not launch the search behind the app list.
                if matches!(k, KeyIn::Enter) {
                    continue;
                }
            }
            if matches!(k, KeyIn::Escape) && self.radio_list.take().is_some() {
                continue;
            }
            if matches!(k, KeyIn::Escape) && (self.picking.is_some() || self.editing) {
                if self.picking.take().is_none() {
                    self.editing = false;
                }
                continue;
            }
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
                    (Some(c), Some(_)) => m + (c + COLS).min(n - 1),
                    (_, Some(i)) => (i + 1).min(m + n - 1),
                    (_, None) => 0,
                }),
                KeyIn::Up if m + n > 0 => self.select(match (cell, pick) {
                    (Some(c), Some(_)) if c >= COLS => m + c - COLS,
                    // The grid's first line: up to the last command.
                    (Some(c), Some(_)) => if m > 0 { m - 1 } else { c.saturating_sub(COLS) },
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
        let text_c = cx.theme.text;
        let cy = y + 14.0;
        // Right-clicked folder: Rename (opens it with its name in edit) and Delete (its apps go back to the grid).
        if let Some((i, cell)) = self.folder_bar {
            return self.folder_actions(ui, r, y, i, cell);
        }
        if let Some(app) = self.pin_bar.clone() {
            return self.app_actions(ui, r, y, &app);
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
                // The modes between the title and « + ».
                let from = ui.measure(title, 13.0, 600) + 14.0;
                self.modes.pills(ui, r, from, r[2] - pb[2] - 38.0, cy);
            }
        }
        28.0
    }

    /// Right-clicked folder actions, moved out of `header` without changing behaviour.
    fn folder_actions(&mut self, ui: &mut Ui, r: [f32; 4], y: f32, i: usize, cell: [f32; 4]) -> f32 {
        let cx = ui.cx;
        let (text_c, muted) = (cx.theme.text, cx.theme.muted);
        let cy = y + 14.0;
        let Some(g) = self.groups.get(i).cloned() else {
            self.folder_bar = None;
            return 28.0;
        };
        let s = super::folder::s;
        let end = if cx.rtl { r[0] + 28.0 } else { r[0] + r[2] - 28.0 };
        let (del, delete) = ui.pill_button(end, cy, s(cx.lang, "Supprimer", "Delete"), 12.0, !cx.rtl);
        ui.quad(lucent_render::Quad::new(del[0], del[1], del[2], del[3], [0.0; 4]).radius(6.0).border(1.0, with_alpha(RED, 0.8)));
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
        28.0
    }

    /// Right-clicked app actions, moved out of `header` without changing behaviour.
    fn app_actions(&mut self, ui: &mut Ui, r: [f32; 4], y: f32, app: &App) -> f32 {
        let cx = ui.cx;
        let (text_c, muted) = (cx.theme.text, cx.theme.muted);
        let cy = y + 14.0;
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
            ui.input.release = None;
            return 28.0;
        }
        #[derive(PartialEq)]
        enum A { Start, Dock, Admin, Location, Hide, Uninstall }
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
        if !games && !pinned {
            acts.push((A::Hide, i18n::ui(cx.lang, "apps.hide").to_string()));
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
            let w = ui.measure(label, 12.0, 600) + 16.0;
            if x > 0.0 && x + w > r[2] {
                (x, ly) = (0.0, ly + row_h);
            }
            let (pb, go) = ui.pill_button(ui.at(r, x, w.min(r[2])), ly, label, 12.0, false);
            if *a == A::Uninstall {
                ui.quad(lucent_render::Quad::new(pb[0], pb[1], pb[2], pb[3], [0.0; 4]).radius(6.0).border(1.0, with_alpha(RED, if self.uninstall_armed { 0.9 } else { 0.5 })));
            }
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
            Some(A::Hide) => {
                ui.act(Act::HideApp(app.target.clone(), app.name.clone()));
                if !self.query.is_empty() {
                    ui.act(Act::Search(self.query.clone()));
                }
                self.pin_bar = None;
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
            // The list moves up under the pointer in this same frame: it must not take the click too (#290).
            ui.input.release = None;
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
        if pinned { used + 40.0 } else { used + 14.0 }
    }

    /// One grid cell (app or folder). `dots` is v2's stable `⋯` hit rect, which has its own click priority:
    /// pressing or releasing on it never starts a drag, launches an app, or opens a folder.
    fn cell(&mut self, ui: &mut Ui, item: &Item, b: [f32; 4], dots: Option<[f32; 4]>) {
        let cx = ui.cx;
        let dragging = self.drag.as_ref().is_some_and(|d| d.live);
        let dot_press = ui.input.press_at.is_some_and(|(x, y, _)| dots.is_some_and(|d| inside(d, (x, y))));
        let dot_hit = dots.is_some_and(|d| ui.clicked(d) || ui.clicked_with(d, Button::Right));
        // A press starts a possible drag (pins and folder apps only, never search results or the `⋯` button).
        if let Some((x, y, Button::Left)) = ui.input.press {
            if ui.enabled && self.query.trim().is_empty() && inside(b, (x, y)) && !dot_press {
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
                if !dragging && !dot_hit && ui.clicked(b) {
                    if self.v2 && self.v2_menu.as_ref().is_some_and(|m| m.pair.is_some()) {
                        self.v2_pair_target(ui, app);
                    } else {
                        self.launch(ui, app);
                    }
                }
                if !dragging && !dot_hit && ui.clicked_with(b, Button::Right) {
                    if self.v2 {
                        self.v2_menu = Some(v2::Menu::app(app.clone(), b).at(ui.input.cursor));
                    } else {
                        self.folder_bar = None;
                        self.uninstall_armed = false;
                        self.pin_bar = Some(app.clone());
                    }
                }
                if is_source(&self.drag, app) {
                    ui.alpha *= 0.3;
                }
                // A coloured pin sits on its own tile (#41), the concentric radius of the cell.
                if let Some(c) = pin_color(cx, &app.target).as_deref().and_then(crate::ui::theme::hex) {
                    ui.quad(lucent_render::Quad::new(b[0] + 4.0, b[1] + 4.0, b[2] - 8.0, b[3] - 8.0, with_alpha(c, 0.55)).radius(12.0));
                }
                // Pressed: the icon sinks a little.
                let s = if ui.held(b) && !dragging { ICON - 3.0 } else { ICON };
                ui.app_icon(&app.icon, [b[0] + (b[2] - s) / 2.0, b[1] + 12.0 + (ICON - s) / 2.0, s, s]);
                cell_name(ui, &app.name, b);
            }
            Item::Folder(i) => {
                let Some(g) = self.groups.get(*i).cloned() else { return };
                if !dragging && !dot_hit && ui.clicked(b) {
                    self.open_folder(ui, *i, b);
                }
                if !dragging && !dot_hit && ui.clicked_with(b, Button::Right) {
                    if self.v2 {
                        self.v2_menu = Some(v2::Menu::folder(self.groups.get(*i).map_or(0, |g| g.id), b).at(ui.input.cursor));
                    } else {
                        self.pin_bar = None;
                        self.folder_bar = Some((*i, b));
                    }
                }
                // A drag hovering the folder swells it, like it is about to take the app.
                let over = dragging && ui.hovered(b);
                let s = if over { ICON + 6.0 } else if ui.held(b) && !dragging { ICON - 3.0 } else { ICON };
                let f = [b[0] + (b[2] - s) / 2.0, b[1] + 12.0 + (ICON - s) / 2.0, s, s];
                folder_icon(ui, &g, f);
                cell_name(ui, &g.name, b);
            }
        }
        // v2: one stable `⋯` on hovered apps and folders. Its rect is strictly inside `b`, so moving the pointer
        // from the card into the button never leaves the card's hover region (no flicker), and its click has priority.
        if let Some(d) = dots {
            if !dragging && ui.enabled {
                let p = v2::palette(cx.theme);
                ui.quad(lucent_render::Quad::new(d[0], d[1], d[2], d[3], p.panel).radius(10.0).border(1.0, cx.theme.border));
                ui.label("\u{22EF}", 12.0, 600, d[0], d[2], d[1] + d[3] / 2.0, Align::Center, cx.theme.text);
                if inside(b, ui.input.cursor) {
                    self.v2_hint = Some(if inside(d, ui.input.cursor) {
                        super::folder::s(cx.lang, "Options", "Options").to_string()
                    } else {
                        match item {
                            Item::App(app, _) => app.name.clone(),
                            Item::Folder(i) => self.groups.get(*i).map(|g| g.name.clone()).unwrap_or_default(),
                        }
                    });
                }
            }
            if dot_hit {
                self.v2_menu = Some(match item {
                    Item::App(app, _) => v2::Menu::app(app.clone(), b).at(ui.input.cursor),
                    Item::Folder(i) => v2::Menu::folder(self.groups.get(*i).map_or(0, |g| g.id), b).at(ui.input.cursor),
                });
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
            let (del, delete) = ui.pill_button(end, cy, del_label, 12.0, !cx.rtl);
            ui.quad(lucent_render::Quad::new(del[0], del[1], del[2], del[3], [0.0; 4]).radius(6.0).border(1.0, with_alpha(RED, if self.profile_del_armed { 0.9 } else { 0.5 })));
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
        // Pills from the reading start, wrapping to a new line when full: (from the start, line).
        let add = if names.is_empty() { s(cx.lang, "+ Enregistrer ce profil", "+ Save this setup") } else { "+" };
        let (mut x, mut line) = (0.0f32, 0.0f32);
        let mut slots = Vec::new();
        for text in names.iter().map(String::as_str).chain([add]) {
            let w = ui.measure(text, 12.0, 600) + 16.0;
            if x > 0.0 && x + w > r[2] {
                (x, line) = (0.0, line + 34.0);
            }
            slots.push((x, line));
            x += w + 6.0;
        }
        // The lines the menu has no height for scroll: they pushed the account row out of the card.
        let content = 40.0 + line;
        let view = [r[0], y, r[2], content.min(PROFILES_H)];
        ui.scroll(PROFILES_SCROLL, view, content, |ui, off| {
            let enabled = ui.enabled;
            // The clip hides the lines out of view but does not stop a click on them.
            ui.enabled = enabled && (inside(view, ui.input.cursor) || ui.input.press.is_none() && ui.input.release.is_none());
            let place = |ui: &mut Ui, i: usize, text: &str| {
                let (x, line) = slots[i];
                ui.pill_button(if cx.rtl { r[0] + r[2] - x } else { r[0] + x }, cy + line - off, text, 12.0, cx.rtl)
            };
            for (i, name) in names.iter().enumerate() {
                let (b, go) = place(ui, i, name);
                if active.as_deref() == Some(name.as_str()) {
                    ui.quad(lucent_render::Quad::new(b[0], b[1], b[2], b[3], [0.0; 4]).radius(6.0).border(1.5, cx.theme.accent));
                }
                if go && active.as_deref() != Some(name.as_str()) {
                    ui.act(Act::Profile(ProfileOp::Switch(name.clone())));
                }
                if ui.clicked_with(b, Button::Right) {
                    self.profile_bar = Some(name.clone());
                    self.profile_del_armed = false;
                }
            }
            if place(ui, names.len(), add).1 {
                ui.act(Act::Profile(ProfileOp::New));
            }
            ui.enabled = enabled;
        });
        y + view[3]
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
        let mut closing = self.x_button(ui, close);
        let cw = inner[2] / cols as f32;
        let top = p[1] + 38.0 + rise;
        // More rows than the grid is tall: they scroll inside the card (they ran out of it, #232).
        let view = [inner[0], top, inner[2], card[3] - 50.0];
        let rects = ui.scroll(FOLDER_SCROLL, view, rows as f32 * CELL_H, |ui, off| {
            let rects: Vec<[f32; 4]> = (0..n)
                .map(|k| [ui.at(inner, (k % cols) as f32 * cw, cw), top - off + (k / cols) as f32 * CELL_H, cw - 4.0, CELL_H - 4.0])
                .collect();
            let enabled = ui.enabled;
            let on_view = inside(view, ui.input.cursor);
            // The clip hides the rows out of view but does not stop a click on them.
            ui.enabled = enabled && (on_view || ui.input.press.is_none() && ui.input.release.is_none());
            let dragging = self.drag.as_ref().is_some_and(|d| d.live);
            let target = if dragging || !on_view { None } else { rects.iter().copied().find(|b| ui.hovered(*b)) };
            let mut glow = std::mem::take(&mut self.fold_glow);
            glow.draw(ui, target);
            self.fold_glow = glow;
            for (app, b) in g.apps.iter().zip(&rects) {
                let dots = self.v2.then(|| v2::dots_rect(ui, *b));
                self.cell(ui, &Item::App(app.clone(), Some(fi)), *b, dots);
            }
            ui.enabled = enabled;
            rects
        });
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
            let cell_w = ((grid_target - 6.0 * gap_x) / 7.0).max(0.0);
            let cell_h = (cell_w / 1.20).min((height - 28.0 - 3.0 * gap_y) / 4.0);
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
                        let dots = (self.v2 && (inside(b, ui.input.cursor)
                            || self.v2_menu.as_ref().is_some_and(|m| m.anchor == b))).then(|| v2::dots_rect(ui, b));
                        let dot_hit = dots.is_some_and(|d| ui.clicked(d) || ui.clicked_with(d, Button::Right));
                        let dot_press = ui.input.press_at.is_some_and(|(x, y, _)| dots.is_some_and(|d| inside(d, (x, y))));
                        if !dot_press && ui.row(b) {
                            picked = Some(((*app).clone(), false));
                        }
                        if !dot_hit && ui.clicked_with(b, Button::Right) {
                            if self.v2 {
                                self.v2_menu = Some(v2::Menu::app((*app).clone(), b).at(ui.input.cursor));
                            } else {
                                picked = Some(((*app).clone(), true));
                            }
                        }
                        ui.app_icon(&app.icon, [ui.at(b, 8.0, 24.0), cy - crate::widgets::ls(12.0), 24.0, 24.0]);
                        let tw = b[2] - 80.0;
                        ui.label(&app.name, 13.0, 400, ui.at(b, 42.0, tw), tw, cy, Align::Start, text_c);
                        if let Some(d) = dots {
                            if ui.enabled {
                                let p = v2::palette(cx.theme);
                                ui.quad(Quad::new(d[0], d[1], d[2], d[3], p.panel).radius(10.0).border(1.0, cx.theme.border));
                                ui.label("\u{22EF}", 12.0, 600, d[0], d[2], d[1] + d[3] / 2.0, Align::Center, cx.theme.text);
                                if inside(b, ui.input.cursor) {
                                    self.v2_hint = Some(if inside(d, ui.input.cursor) {
                                        super::folder::s(cx.lang, "Options", "Options").to_string()
                                    } else {
                                        app.name.clone()
                                    });
                                }
                            }
                            if dot_hit {
                                self.v2_menu = Some(v2::Menu::app((*app).clone(), b).at(ui.input.cursor));
                            }
                        }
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
    /// Wi-Fi (0) or Bluetooth (1). A wide tile shows the state under the name.
    fn radio_tile(&mut self, ui: &mut Ui, b: [f32; 4], i: usize, network: &str, wide: bool) {
        let cx = ui.cx;
        let link = i == 0 && network == "ethernet";
        let on = self.radio(cx, i);
        let on_off = |on: Option<bool>| cx.t(match on { None => "sysmenu.unavailable", Some(true) => "sysmenu.on", Some(false) => "sysmenu.off" });
        let (g, key, status) = if link {
            (glyph::ETHERNET, "sysmenu.ethernet", cx.t("sysmenu.connected"))
        } else if i == 0 {
            (glyph::WIFI, "sysmenu.wifi", if on == Some(true) && network == "wifi" { cx.t("sysmenu.connected") } else { on_off(on) })
        } else {
            (glyph::BLUETOOTH, "sysmenu.bluetooth", on_off(on))
        };
        let cy = b[1] + b[3] / 2.0;
        tile_face(ui, b, g, !link && on == Some(true));
        let tw = b[2] - 52.0 - 40.0;
        if wide {
            ui.label(cx.t(key), 12.5, 600, ui.at(b, 52.0, tw), tw, cy - crate::widgets::ls(8.0), Align::Start, cx.theme.text);
            ui.label(status, 11.0, 400, ui.at(b, 52.0, tw), tw, cy + crate::widgets::ls(9.0), Align::Start, cx.theme.muted);
        } else {
            ui.label(cx.t(key), 12.0, 500, ui.at(b, 52.0, tw), tw, cy, Align::Start, cx.theme.text);
        }
        if self.editing {
            return;
        }
        // No radio of this kind: no list to open.
        if on.is_some() {
            let m = [ui.at(b, b[2] - 36.0, 32.0), cy - 18.0, 32.0, 36.0];
            let chevron = if cx.rtl { glyph::CHEVRON_LEFT } else { glyph::CHEVRON_RIGHT };
            if ui.icon_button(m, chevron, 11.0, cx.theme.muted, None) || ui.clicked_with(b, Button::Right) {
                self.radio_list = if self.radio_list == Some(i) { None } else { Some(i) };
                return;
            }
        }
        if ui.clicked(b) {
            if link {
                ui.act(Act::Open("ms-settings:network-ethernet".into()));
                ui.close_flyout = true;
            } else if let Some(v) = on {
                self.held[i] = Some((!v, Instant::now()));
                ui.act(Act::Radio(RADIOS[i], !v));
            }
        }
    }

    /// The chosen switch in `slot`, or « + Add » when it is empty.
    fn switch_tile(&mut self, ui: &mut Ui, b: [f32; 4], slot: usize) {
        let cx = ui.cx;
        let st = &cx.settings;
        let id = st.start_tile(slot);
        let w = b[2];
        let cy = b[1] + b[3] / 2.0;
        if id.is_empty() {
            // An empty slot keeps its place, so the other tiles never jump.
            let fill = if ui.hovered(b) { cx.theme.card_hover } else { [0.0; 4] };
            pane(ui, b, fill);
            let label = cx.t("sysmenu.addTile");
            let tw = ui.measure(label, 12.0, 500).min(w - 44.0);
            let x = b[0] + (w - tw - 22.0) / 2.0;
            let (gx, lx) = if cx.rtl { (x + tw + 16.0, x) } else { (x + 6.0, x + 22.0) };
            ui.glyph(glyph::ADD, 12.0, gx, cy, cx.theme.muted);
            ui.label(label, 12.0, 500, lx, tw, cy, Align::Start, cx.theme.muted);
            if ui.clicked(b) || ui.clicked_with(b, Button::Right) {
                self.picking = Some(slot);
            }
            return;
        }
        let custom = custom_start_tile(&id);
        let (g, key) = start_tile(&id);
        let picture = tile_picture_key(&id);
        // A website's icon replaces the globe once it is loaded.
        let g = match custom {
            Some(("url", ..)) if picture.as_deref().is_some_and(|k| cx.icons.peek(k).is_some()) => ' ',
            Some(_) => tile_glyph(&id),
            None => g,
        };
        if let Some(("url", url, _)) = custom {
            if picture.is_none() && self.icons_asked.insert(url.to_string()) {
                ui.act(Act::SiteIcon(url.to_string()));
            }
        }
        let (flag, on) = match id.as_str() {
            "clear" => ("clear", st.clear_mode),
            "ambiance" => ("ambiance", st.music_ambiance),
            "bulge" => ("bulge", st.glass_bulge),
            "capture" => ("capture", st.capture_visible),
            "autohide" => ("autohide", st.auto_hide_dock),
            "eco" => ("eco", st.eco_mode),
            _ => ("dnd", st.do_not_disturb),
        };
        // The remove badge is read before the tile under it.
        let badge = [ui.at(b, w - 26.0, 22.0), b[1] + 4.0, 22.0, 22.0];
        let remove = self.editing && ui.clicked(badge);
        tile_face(ui, b, g, custom.is_none() && on && !self.editing);
        if let Some(key) = &picture {
            let at = [ui.at(b, 16.0, 20.0), cy - 10.0, 20.0, 20.0];
            if matches!(custom, Some(("app", ..))) {
                ui.app_icon(key, at);
            } else {
                // No placeholder: the globe shows until the icon is in.
                ui.loaded_icon(key, at);
            }
        }
        let tw = w - 60.0 - if self.editing { 20.0 } else { 0.0 };
        let label = custom.map_or_else(|| cx.t(key), |(_, _, name)| name);
        if ui.measure(label, 12.0, 500) <= tw {
            ui.label(label, 12.0, 500, ui.at(b, 52.0, tw), tw, cy, Align::Start, cx.theme.text);
        } else {
            ui.wrapped(label, 12.0, 500, ui.at(b, 52.0, tw), tw, cy - 15.0, 15.0, cx.theme.text);
        }
        if self.editing {
            ui.icon_button(badge, glyph::CLOSE, 9.0, cx.theme.text, Some(cx.theme.track));
        }
        if remove {
            ui.act(Act::StartTile(slot, String::new()));
        } else if ui.clicked_with(b, Button::Right) || (self.editing && ui.clicked(b) && !dragged(ui)) {
            self.picking = Some(slot);
        } else if ui.clicked(b) {
            if let Some((kind, target, _)) = custom {
                ui.act(if kind == "app" { Act::Launch(target.to_string()) } else { Act::Open(target.to_string()) });
                ui.close_flyout = true;
            } else if flag == "dnd" {
                ui.act(Act::Dnd(!on));
            } else {
                ui.act(Act::Flag(flag, !on));
            }
        }
    }

    /// Edit mode dragging within one group: the pressed item follows the pointer, and letting go over another one of
    /// the group swaps the two.
    fn drag_swap(&mut self, ui: &mut Ui, footer: bool, rects: &[(&'static str, [f32; 4])], ghost: impl Fn(&mut Ui, &'static str, [f32; 2])) {
        if let Some((x, y, Button::Left)) = ui.input.press {
            if let Some((id, _)) = rects.iter().find(|(_, b)| inside(*b, (x, y))) {
                self.moving_item = Some((footer, *id));
            }
        }
        let Some((group, id)) = self.moving_item else { return };
        if group != footer {
            return;
        }
        let over = rects.iter().find(|(other, b)| *other != id && inside(*b, ui.input.cursor));
        if ui.input.down {
            if dragged(ui) {
                if let Some((_, b)) = over {
                    ui.quad(lucent_render::Quad::new(b[0], b[1], b[2], b[3], [0.0; 4]).radius(10.0).border(2.0, ui.cx.theme.accent));
                }
                ghost(ui, id, [ui.input.cursor.0, ui.input.cursor.1]);
            }
            ui.moving = true;
            return;
        }
        if let (true, Some(&(other, _))) = (dragged(ui), over) {
            ui.act(Act::StartSwap(footer, id, other));
        }
        self.moving_item = None;
    }

    /// The tile picker, in place of the app grid: every switch as a tile, the hovered one explained underneath.
    fn picker(&mut self, ui: &mut Ui, r: [f32; 4], y: f32, slot: usize) {
        let cx = ui.cx;
        match self.adding {
            Some(Adding::App) => return self.app_choices(ui, r, y, slot),
            Some(Adding::Site) => return self.site_field(ui, r, y),
            None => {}
        }
        let current = cx.settings.start_tile(slot);
        ui.label(cx.t("sysmenu.chooseTile"), 13.0, 600, ui.at(r, 8.0, r[2] / 2.0), r[2] / 2.0, y + 14.0, Align::Start, cx.theme.text);
        if self.x_button(ui, [ui.at(r, r[2] - 28.0, 28.0), y, 28.0, 28.0]) {
            self.picking = None;
        }
        if !current.is_empty() {
            let end = if cx.rtl { r[0] + 36.0 } else { r[0] + r[2] - 36.0 };
            let (b, remove) = ui.pill_button(end, y + 14.0, cx.t("sysmenu.removeTile"), 12.0, !cx.rtl);
            ui.quad(lucent_render::Quad::new(b[0], b[1], b[2], b[3], [0.0; 4]).radius(6.0).border(1.0, cx.theme.border));
            if remove {
                ui.act(Act::StartTile(slot, String::new()));
                self.picking = None;
            }
        }
        let used: Vec<String> = (0..3).map(|i| cx.settings.start_tile(i)).collect();
        let w = (r[2] - 12.0) / 3.0;
        let top = y + 40.0;
        let mut hint = None;
        for (i, id) in lucent_core::storage::settings::START_TILES.into_iter().enumerate() {
            let (g, key) = start_tile(id);
            let b = [ui.at(r, (i % 3) as f32 * (w + 6.0), w), top + (i / 3) as f32 * (TILE_H + 6.0), w, TILE_H];
            let cy = b[1] + TILE_H / 2.0;
            if ui.hovered(b) {
                hint = Some(start_tile_hint(id));
            }
            let here = current == id;
            let added = !here && used.iter().any(|u| u == id);
            let alpha = ui.alpha;
            if added {
                ui.alpha = alpha * 0.55;
            }
            tile_face(ui, b, g, here);
            let tw = w - 60.0;
            if added {
                ui.label(cx.t(key), 12.0, 500, ui.at(b, 52.0, tw), tw, cy - crate::widgets::ls(8.0), Align::Start, cx.theme.text);
                ui.label(cx.t("sysmenu.added"), 11.0, 400, ui.at(b, 52.0, tw), tw, cy + crate::widgets::ls(9.0), Align::Start, cx.theme.muted);
            } else if ui.measure(cx.t(key), 12.0, 500) <= tw {
                ui.label(cx.t(key), 12.0, 500, ui.at(b, 52.0, tw), tw, cy, Align::Start, cx.theme.text);
            } else {
                ui.wrapped(cx.t(key), 12.0, 500, ui.at(b, 52.0, tw), tw, cy - 15.0, 15.0, cx.theme.text);
            }
            ui.alpha = alpha;
            if ui.clicked(b) {
                ui.act(Act::StartTile(slot, id.to_string()));
                self.picking = None;
            }
        }
        // Under the switches: tiles that open something.
        let row = top + 3.0 * (TILE_H + 6.0);
        for (i, (g, key)) in [('\u{E71D}', "sysmenu.openApp"), (glyph::FOLDER, "sysmenu.openFolder"), (glyph::GLOBE, "sysmenu.openSite")].into_iter().enumerate() {
            let b = [ui.at(r, i as f32 * (w + 6.0), w), row, w, TILE_H];
            let cy = b[1] + TILE_H / 2.0;
            tile_face(ui, b, g, false);
            let tw = w - 60.0;
            if ui.measure(cx.t(key), 12.0, 500) <= tw {
                ui.label(cx.t(key), 12.0, 500, ui.at(b, 52.0, tw), tw, cy, Align::Start, cx.theme.text);
            } else {
                ui.wrapped(cx.t(key), 12.0, 500, ui.at(b, 52.0, tw), tw, cy - 15.0, 15.0, cx.theme.text);
            }
            if ui.clicked(b) {
                match i {
                    0 => self.adding = Some(Adding::App),
                    1 => {
                        ui.act(Act::PickStartFolder(slot, cx.t("sysmenu.openFolder").to_string()));
                        self.picking = None;
                        ui.close_flyout = true;
                    }
                    _ => {
                        self.adding = Some(Adding::Site);
                        self.site.clear();
                        self.site_caret = Caret::default();
                        self.site_bad = false;
                    }
                }
            }
        }
        if let Some(key) = hint {
            ui.wrapped(cx.t(key), 12.0, 400, r[0] + 8.0, r[2] - 16.0, row + TILE_H + 8.0, 16.0, cx.theme.muted);
        }
    }

    /// The picker's title with a × back to the tile choices.
    fn sub_header(&mut self, ui: &mut Ui, r: [f32; 4], y: f32, key: &'static str) {
        let cx = ui.cx;
        ui.label(cx.t(key), 13.0, 600, ui.at(r, 8.0, r[2] / 2.0), r[2] / 2.0, y + 14.0, Align::Start, cx.theme.text);
        if self.x_button(ui, [ui.at(r, r[2] - 28.0, 28.0), y, 28.0, 28.0]) {
            self.adding = None;
            self.query.clear();
        }
    }

    /// Every installed app, narrowed by the search box; a click makes it the tile.
    fn app_choices(&mut self, ui: &mut Ui, r: [f32; 4], y: f32, slot: usize) {
        use lucent_core::win32::app_search::fold;
        let cx = ui.cx;
        self.sub_header(ui, r, y, "sysmenu.openApp");
        let want = fold(self.query.trim());
        let apps: Vec<App> = cx.data.get("apps:all").as_array().into_iter().flatten().map(hit).filter(|a| fold(&a.name).contains(&want)).collect();
        let top = y + 34.0;
        let height = ROWS as f32 * CELL_H;
        if apps.is_empty() {
            let key = if cx.data.get("apps:all").is_array() { "search.noResults" } else { "common.loading" };
            ui.label(cx.t(key), 12.0, 400, r[0], r[2], top + 40.0, Align::Center, cx.theme.muted);
            return;
        }
        ui.scroll(2, [r[0], top, r[2], height], apps.len() as f32 * LIST_ROW, |ui, off| {
            for (k, app) in apps.iter().enumerate() {
                let ry = top + k as f32 * LIST_ROW - off;
                // Only what shows: hundreds of apps would otherwise load their icons at once.
                if ry + LIST_ROW < top || ry > top + height {
                    continue;
                }
                let row = [r[0], ry, r[2], LIST_ROW - 2.0];
                if ui.row(row) {
                    ui.act(Act::StartTile(slot, format!("app\t{}\t{}", app.target, app.name)));
                    self.picking = None;
                    self.adding = None;
                    self.query.clear();
                }
                ui.app_icon(&app.icon, [ui.at(row, 8.0, 22.0), ry + 6.0, 22.0, 22.0]);
                let tw = row[2] - 48.0;
                ui.label(&app.name, 12.5, 500, ui.at(row, 40.0, tw), tw, ry + 17.0, Align::Start, cx.theme.text);
            }
        });
    }

    fn site_field(&mut self, ui: &mut Ui, r: [f32; 4], y: f32) {
        let cx = ui.cx;
        self.sub_header(ui, r, y, "sysmenu.openSite");
        let f = [r[0] + 6.0, y + 44.0, r[2] - 96.0, 32.0];
        let x = ui.at(r, 6.0, f[2]);
        ui.quad(lucent_render::Quad::new(x, f[1], f[2], f[3], cx.theme.track).radius(8.0).border(1.0, if self.site_bad { with_alpha(RED, 0.9) } else { with_alpha(cx.theme.accent, 0.7) }));
        ui.edit_line([x + 8.0, f[1], f[2] - 16.0, f[3]], &self.site, "example.com", Some(&mut self.site_caret), 13.0);
        let end = if cx.rtl { r[0] + 6.0 } else { r[0] + r[2] - 6.0 };
        if ui.pill_button(end, f[1] + 16.0, cx.t("sysmenu.addTile"), 12.0, !cx.rtl).1 {
            self.add_site(ui);
        }
        if self.site_bad {
            ui.wrapped(cx.t("sysmenu.siteHint"), 12.0, 400, r[0] + 8.0, r[2] - 16.0, f[1] + 42.0, 16.0, RED);
        }
    }

    fn add_site(&mut self, ui: &mut Ui) {
        let (Some(slot), Some((url, name))) = (self.picking, web_address(&self.site)) else {
            self.site_bad = true;
            return;
        };
        ui.act(Act::StartTile(slot, format!("url\t{url}\t{name}")));
        self.picking = None;
        self.adding = None;
    }

    fn footer(&mut self, ui: &mut Ui, r: [f32; 4], mut y: f32) -> f32 {
        let cx = ui.cx;
        if let Some(a) = self.armed {
            let (_, label, _) = POWER.iter().find(|p| p.0 == a).copied().unwrap_or(POWER[3]);
            let ask = cx.t(if a == PowerAction::Restart { "sysmenu.confirmRestart" } else { "sysmenu.confirmShutdown" });
            let used = ui.wrapped(ask, 12.0, 400, r[0] + 4.0, r[2] - 8.0, y + 4.0, 16.0, cx.theme.text);
            y += used + 10.0;
            let end = if cx.rtl { r[0] } else { r[0] + r[2] };
            let (b, go) = ui.pill_button(end, y + 12.0, cx.t(label), 12.0, !cx.rtl);
            let cancel_at = if cx.rtl { b[0] + b[2] + 8.0 } else { b[0] - 8.0 };
            let (_, cancel) = ui.pill_button(cancel_at, y + 12.0, cx.t("sysmenu.cancel"), 12.0, !cx.rtl);
            ui.quad(lucent_render::Quad::new(b[0], b[1], b[2], b[3], [0.0; 4]).radius(6.0).border(1.0, with_alpha(RED, 0.8)));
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
        let quick = self.quick_row(ui, r, y);
        quick + self.footer_band(ui, r, y + quick)
    }

    /// Quick tiles: two wide places over three small ones, filled in the saved order (`start_layout`). In Edit mode
    /// they are dragged onto each other to trade places. Moved out of `footer` without changing behaviour.
    fn quick_row(&mut self, ui: &mut Ui, r: [f32; 4], y: f32) -> f32 {
        let cx = ui.cx;
        let network = cx.data.sample().map(|s| text(s, "networkType").to_string()).unwrap_or_default();
        let layout = cx.settings.start_layout_ids();
        let (wide_w, small_w) = ((r[2] - 6.0) / 2.0, (r[2] - 12.0) / 3.0);
        let rects: Vec<(&'static str, [f32; 4])> = layout
            .iter()
            .enumerate()
            .map(|(pos, &item)| {
                let b = if pos < 2 {
                    [ui.at(r, pos as f32 * (wide_w + 6.0), wide_w), y, wide_w, TILE_H]
                } else {
                    [ui.at(r, (pos - 2) as f32 * (small_w + 6.0), small_w), y + TILE_H + 6.0, small_w, TILE_H]
                };
                (item, b)
            })
            .collect();
        for (pos, &(item, b)) in rects.iter().enumerate() {
            match item {
                "wifi" => self.radio_tile(ui, b, 0, &network, pos < 2),
                "bluetooth" => self.radio_tile(ui, b, 1, &network, pos < 2),
                _ => self.switch_tile(ui, b, item.as_bytes()[4] as usize - b'0' as usize),
            }
        }
        if self.editing {
            self.drag_swap(ui, false, &rects, |ui, item, at| {
                let id = match item {
                    "wifi" | "bluetooth" => String::new(),
                    _ => ui.cx.settings.start_tile(item.as_bytes()[4] as usize - b'0' as usize),
                };
                ui.quad(lucent_render::Quad::new(at[0] - 18.0, at[1] - 18.0, 36.0, 36.0, ui.cx.theme.accent).radius(18.0));
                if tile_picture_key(&id).is_some_and(|k| ui.loaded_icon(&k, [at[0] - 10.0, at[1] - 10.0, 20.0, 20.0])) {
                    return;
                }
                let g = match item {
                    "wifi" => glyph::WIFI,
                    "bluetooth" => glyph::BLUETOOTH,
                    _ => tile_glyph(&id),
                };
                ui.glyph(g, 15.0, at[0], at[1], ink_on(ui.cx.theme.accent));
            });
        }
        2.0 * (TILE_H + 6.0) + 8.0
    }

    /// The footer band: the account at the start, Lucent settings and power at the end. Moved out of `footer`
    /// without changing behaviour.
    fn footer_band(&mut self, ui: &mut Ui, r: [f32; 4], y: f32) -> f32 {
        let cx = ui.cx;
        let top = y;
        let h = 52.0;
        let band = [r[0] - 12.0, y, r[2] + 24.0, h];
        if cx.theme.body != Body::Live {
            ui.quad(lucent_render::Quad::new(band[0], band[1], band[2], band[3], cx.theme.card).radius(cx.card_radius.min(14.0)));
        }
        ui.hairline(band[0] + 14.0, band[1], band[2] - 28.0);
        let cy = y + h / 2.0;
        // The icons at the end, in the saved order (`start_footer`), with the Edit pencil before them. The gear and
        // Discord can be hidden: in Edit mode each carries a × (or, hidden, shows faded with a + to bring it back).
        let (show_win, show_discord) = (cx.settings.start_show_windows_settings, cx.settings.start_show_discord);
        let shown: Vec<&'static str> = cx
            .settings
            .start_footer_ids()
            .into_iter()
            .filter(|id| self.editing || match *id { "winsettings" => show_win, "discord" => show_discord, _ => true })
            .collect();
        let at = |ui: &Ui, from_end: usize| [ui.at(r, r[2] - (from_end + 1) as f32 * QUICK - from_end as f32 * 4.0, QUICK), cy - QUICK / 2.0, QUICK, QUICK];
        let rects: Vec<(&'static str, [f32; 4])> = shown.iter().enumerate().map(|(i, &id)| (id, at(ui, shown.len() - 1 - i))).collect();
        for &(id, b) in &rects {
            let hidden = (id == "winsettings" && !show_win) || (id == "discord" && !show_discord);
            let alpha = ui.alpha;
            if hidden {
                ui.alpha = alpha * 0.4;
            }
            let hit = match id {
                "power" => {
                    let lit = (self.power_open || self.armed.is_some()).then_some(cx.theme.card_hover);
                    ui.icon_button(b, glyph::POWER, 15.0, cx.theme.text, lit)
                }
                "lucent" => ui.icon_button(b, '', 15.0, cx.theme.text, None),
                "winsettings" => ui.icon_button(b, glyph::SETTINGS, 15.0, cx.theme.text, None),
                _ => {
                    let hit = ui.icon_button(b, ' ', 1.0, cx.theme.text, None);
                    let k = 18.0;
                    ui.app_icon(crate::settings::DISCORD_ICON, [b[0] + (b[2] - k) / 2.0, b[1] + (b[3] - k) / 2.0, k, k]);
                    hit
                }
            };
            ui.alpha = alpha;
            if self.editing {
                // Editing: the icons do nothing but move; the gear and Discord also hide or come back.
                if matches!(id, "winsettings" | "discord") {
                    edit_badge(ui, b, !hidden);
                    if hit {
                        ui.act(Act::Flag(if id == "discord" { "discord" } else { "winsettings" }, hidden));
                    }
                }
            } else if hit {
                match id {
                    "power" => {
                        // The dock's glass menu at the button, over the card: Lock · Sleep · Restart · Shut down.
                        self.power_open = false;
                        self.armed = None;
                        ui.act(Act::PowerMenu);
                    }
                    "lucent" => {
                        ui.act(Act::LucentSettings);
                        ui.close_flyout = true;
                    }
                    "winsettings" => {
                        ui.act(Act::Open("ms-settings:".into()));
                        ui.close_flyout = true;
                    }
                    _ => {
                        ui.act(Act::Open(crate::settings::DISCORD_URL.into()));
                        ui.close_flyout = true;
                    }
                }
            }
        }
        if self.editing {
            self.drag_swap(ui, true, &rects, |ui, item, at| {
                ui.quad(lucent_render::Quad::new(at[0] - 16.0, at[1] - 16.0, 32.0, 32.0, ui.cx.theme.accent).radius(16.0));
                let ink = ink_on(ui.cx.theme.accent);
                match item {
                    "discord" => ui.app_icon(crate::settings::DISCORD_ICON, [at[0] - 9.0, at[1] - 9.0, 18.0, 18.0]),
                    "power" => ui.glyph(glyph::POWER, 15.0, at[0], at[1], ink),
                    "lucent" => ui.glyph('', 15.0, at[0], at[1], ink),
                    _ => ui.glyph(glyph::SETTINGS, 15.0, at[0], at[1], ink),
                }
            });
        }
        let pencil = at(ui, shown.len());
        let (g, color, fill) = if self.editing { (glyph::CHECK, ink_on(cx.theme.accent), Some(cx.theme.accent)) } else { ('\u{E70F}', cx.theme.text, None) };
        if ui.icon_button(pencil, g, 14.0, color, fill) {
            self.editing = !self.editing;
            self.picking = None;
            self.adding = None;
            self.radio_list = None;
            self.moving_item = None;
        }
        let s = pencil;
        if self.editing {
            let end = if cx.rtl { s[0] + s[2] + 6.0 } else { s[0] - 6.0 };
            let label = cx.t(if self.reset_armed { "sysmenu.resetConfirm" } else { "sysmenu.resetLayout" });
            let (b, go) = ui.pill_button(end, cy, label, 12.0, !cx.rtl);
            ui.quad(lucent_render::Quad::new(b[0], b[1], b[2], b[3], [0.0; 4]).radius(6.0).border(1.0, if self.reset_armed { with_alpha(RED, 0.9) } else { cx.theme.border }));
            if go {
                if self.reset_armed {
                    ui.act(Act::StartReset);
                }
                self.reset_armed = !self.reset_armed;
            }
            account(ui, r, cy, b);
            return y + h - top;
        }
        self.reset_armed = false;
        // The active profile (or « Profils »): opens the profiles row above the options.
        let label = cx.data.get("profiles").get("active").and_then(Value::as_str).map(str::to_string);
        let label = label.unwrap_or_else(|| super::folder::s(cx.lang, "Profils", "Profiles").to_string());
        let end = if cx.rtl { s[0] + s[2] + 6.0 } else { s[0] - 6.0 };
        let (pb, go) = ui.pill_button(end, cy, &label, 12.0, !cx.rtl);
        if self.profiles_open {
            ui.quad(lucent_render::Quad::new(pb[0], pb[1], pb[2], pb[3], [0.0; 4]).radius(6.0).border(1.0, with_alpha(cx.theme.accent, 0.8)));
        }
        if go {
            self.profiles_open = !self.profiles_open;
            self.profile_bar = None;
            self.profile_renaming = None;
            ui.act(Act::LoadProfiles);
        }
        let mut last = pb;
        // An update found by the background check: a small green « Update » before the profile pill.
        if matches!(text(cx.data.get("update"), "state"), "available" | "failed") {
            let end = if cx.rtl { pb[0] + pb[2] + 6.0 } else { pb[0] - 6.0 };
            let label = cx.t("settings.adminKeysUpdate");
            let (ub, go) = ui.pill_button(end, cy, label, 11.0, !cx.rtl);
            ui.quad(lucent_render::Quad::new(ub[0], ub[1], ub[2], ub[3], [0.0; 4]).radius(6.0).border(1.0, [0.2, 0.78, 0.35, 0.9]));
            if go {
                ui.act(Act::UpdateNow);
                ui.close_flyout = true;
            }
            last = ub;
        }
        account(ui, r, cy, last);
        y + h - top
    }
}

/// The Windows account at the start of the footer band. It takes the room the buttons leave, the innermost being
/// `last`: a long name is cut, never under them.
fn account(ui: &mut Ui, r: [f32; 4], cy: f32, last: [f32; 4]) {
    let cx = ui.cx;
    let user = std::env::var("USERNAME").unwrap_or_default();
    let room = if cx.rtl { r[0] + r[2] - last[0] - last[2] } else { last[0] - r[0] } - 6.0;
    let w = (ui.measure(&user, 13.0, 500) + 52.0).min(r[2] / 2.0).min(room).max(40.0);
    let acc = [ui.at(r, 0.0, w), cy - crate::widgets::ls(18.0), w, 36.0];
    ui.row(acc);
    if ui.clicked(acc) {
        ui.act(Act::Open("ms-settings:yourinfo".into()));
        ui.close_flyout = true;
    }
    let ax = ui.at(acc, 6.0, 28.0);
    ui.quad(lucent_render::Quad::new(ax, cy - crate::widgets::ls(14.0), 28.0, 28.0, cx.theme.track).radius(14.0));
    ui.glyph('\u{E77B}', 13.0, ax + 14.0, cy, cx.theme.text);
    if w > 56.0 {
        ui.label(&user, 13.0, 500, ui.at(acc, 42.0, w - 48.0), w - 48.0, cy, Align::Start, cx.theme.text);
    }
}

/// The name under a cell's icon, centred: on two lines when it is too long for one.
fn cell_name(ui: &mut Ui, name: &str, b: [f32; 4]) {
    const SIZE: f32 = 11.5;
    let (x, w, color) = (b[0] + 6.0, b[2] - 12.0, ui.cx.theme.text);
    match two_lines(name, |s| ui.measure(s, SIZE, 500) <= w) {
        (one, "") => {
            ui.label(one, SIZE, 500, x, w, b[1] + 66.0, Align::Center, color);
        }
        (one, two) => {
            ui.label(one, SIZE, 500, x, w, b[1] + 61.0, Align::Center, color);
            ui.label(two, SIZE, 500, x, w, b[1] + 75.0, Align::Center, color);
        }
    }
}

/// `name` cut at a space when it does not fit on one line: as many words as fit first, at least one.
fn two_lines(name: &str, mut fits: impl FnMut(&str) -> bool) -> (&str, &str) {
    let mut lines = (name, "");
    if !fits(name) {
        for (i, _) in name.match_indices(' ') {
            if lines.1.is_empty() || fits(&name[..i]) {
                lines = (&name[..i], &name[i + 1..]);
            }
        }
    }
    lines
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

/// A quick tile's height.
const TILE_H: f32 = 52.0;

/// A quick tile's icon and label key.
pub(crate) fn start_tile(id: &str) -> (char, &'static str) {
    match id {
        "clear" => (glyph::SUN, "sysmenu.clear"),
        "ambiance" => (glyph::MUSIC, "sysmenu.ambiance"),
        "bulge" => ('\u{E91F}', "sysmenu.bulge"),
        "capture" => ('\u{E8A2}', "sysmenu.captureVisible"),
        "autohide" => (glyph::DOWN, "sysmenu.autoHide"),
        "eco" => ('\u{E8BE}', "sysmenu.eco"),
        _ => (glyph::BELL_OFF, "sysmenu.dnd"),
    }
}

/// Edit mode's corner mark on a footer icon: × hides it, + brings it back.
fn edit_badge(ui: &mut Ui, b: [f32; 4], shown: bool) {
    let cx = ui.cx;
    let x = ui.at(b, b[2] - 14.0, 14.0);
    ui.quad(lucent_render::Quad::new(x, b[1], 14.0, 14.0, if shown { cx.theme.track } else { cx.theme.accent }).radius(7.0));
    ui.glyph(if shown { glyph::CLOSE } else { glyph::ADD }, 7.0, x + 7.0, b[1] + 7.0, if shown { cx.theme.text } else { ink_on(cx.theme.accent) });
}

/// The pointer has left the spot it was pressed on.
fn dragged(ui: &Ui) -> bool {
    ui.input.press_at.is_some_and(|(x, y, _)| (x - ui.input.cursor.0).hypot(y - ui.input.cursor.1) > 6.0)
}

/// What was typed as a web address: the full URL and the site's name for its tile. None when it is not one.
fn web_address(typed: &str) -> Option<(String, String)> {
    let typed = typed.trim();
    if typed.is_empty() || typed.contains(char::is_whitespace) {
        return None;
    }
    let url = if typed.contains("://") { typed.to_string() } else { format!("https://{typed}") };
    let rest = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://"))?;
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let name = host.strip_prefix("www.").unwrap_or(host);
    let name = name.to_string();
    (name.contains('.') && !name.starts_with('.') && !name.ends_with('.')).then_some((url, name))
}

/// A tile's icon: a switch's own, or what a custom tile opens.
fn tile_glyph(id: &str) -> char {
    match custom_start_tile(id) {
        Some(("folder", ..)) => glyph::FOLDER,
        Some(("url", ..)) => glyph::GLOBE,
        // An app's own picture goes over the empty disc.
        Some(_) => ' ',
        None => start_tile(id).0,
    }
}

/// The icon key of a custom tile's own picture: an app's, or a website's once it has been saved.
fn tile_picture_key(id: &str) -> Option<String> {
    match custom_start_tile(id)? {
        ("app", target, _) => Some(target.to_string()),
        ("url", url, _) => {
            let file = site_icon::path(url);
            file.exists().then(|| format!("file:{}", file.display()))
        }
        _ => None,
    }
}

/// What a quick tile does, for the picker.
fn start_tile_hint(id: &str) -> &'static str {
    match id {
        "clear" => "sysmenu.clearHint",
        "ambiance" => "sysmenu.ambianceHint",
        "bulge" => "sysmenu.bulgeHint",
        "capture" => "sysmenu.captureVisibleHint",
        "autohide" => "settings.autoHideDockHint",
        "eco" => "settings.ecoModeHint",
        _ => "sysmenu.dndHint",
    }
}

/// A surface of the menu: over live glass a pane lit from above in a fine light edge, else the theme's flat card.
fn pane(ui: &mut Ui, b: [f32; 4], fill: lucent_render::Rgba) {
    let t = ui.cx.theme;
    let (radius, q) = (ui.cx.card_radius.min(12.0), lucent_render::Quad::new(b[0], b[1], b[2], b[3], fill));
    ui.quad(q.radius(radius).border(1.0, t.border));
    if t.body == Body::Live {
        let light = |a: f32| [1.0, 1.0, 1.0, a];
        ui.quad(lucent_render::Quad::new(b[0], b[1], b[2], b[3], [1.0; 4]).radius(radius).ramp(0.0, [0.0, 0.5, 1.0], [light(0.12), light(0.05), light(0.03)]));
    }
}

/// A quick tile's surface and icon disc, which fills with the accent while the switch is on.
fn tile_face(ui: &mut Ui, b: [f32; 4], g: char, on: bool) {
    let cx = ui.cx;
    let fill = if ui.hovered(b) { cx.theme.card_hover } else { cx.theme.card };
    pane(ui, b, fill);
    let x = ui.at(b, 10.0, 32.0);
    let cy = b[1] + b[3] / 2.0;
    ui.quad(lucent_render::Quad::new(x, cy - 16.0, 32.0, 32.0, if on { cx.theme.accent } else { cx.theme.track }).radius(16.0));
    ui.glyph(g, 14.0, x + 16.0, cy, if on { ink_on(cx.theme.accent) } else { cx.theme.muted });
}

impl DockWidget for StartMenu {
    fn width(&mut self, _cx: &Cx, _m: &mut dyn crate::dock::Measure, _span: Span, _size: &crate::ui::theme::Size) -> f32 {
        0.0
    }

    fn tile(&mut self, _ui: &mut Ui, _r: [f32; 4], _span: Span) {}

    fn flyout_width(&self, _cx: &Cx) -> Option<f32> {
        Some(WIDTH)
    }

    fn opened(&mut self, acts: &mut Vec<Act>) {
        *self = StartMenu { v2: self.v2, held: self.held, groups: std::mem::take(&mut self.groups), raw: self.raw.take(), order: std::mem::take(&mut self.order), order_raw: self.order_raw.take(), modes: self.modes.reopened(), ..StartMenu::default() };
        acts.push(Act::AllApps);
        acts.push(Act::LoadNote(NOTE.into()));
        acts.push(Act::LoadNote(ORDER_NOTE.into()));
        acts.push(Act::LoadNote(lucent_core::storage::modes::NOTE.into()));
        acts.push(Act::LoadProfiles);
    }

    fn flyout(&mut self, ui: &mut Ui, r: [f32; 4]) -> f32 {
        if self.v2 {
            return self.flyout_v2(ui, r);
        }
        if SHOW_ALL.swap(false, Ordering::Relaxed) {
            self.all_apps = true;
            self.letters_open = false;
        }
        self.sync(ui.cx);
        self.prune(ui);
        self.modes.sync(ui);
        if self.modes.is_open() {
            return self.modes.page(ui, r);
        }
        self.keys(ui);
        let cx = ui.cx;
        let mut y = r[1];
        // Search: a pill with its magnifier, no focus ring (the menu always has the keyboard).
        if cx.theme.body == Body::Live {
            pane(ui, [r[0], y, r[2], SEARCH_H], [0.0; 4]);
        } else {
            ui.quad(lucent_render::Quad::new(r[0], y, r[2], SEARCH_H, cx.theme.track).radius(SEARCH_H / 2.0));
        }
        ui.glyph(glyph::SEARCH, 14.0, ui.at(r, 18.0, 14.0) + 7.0, y + SEARCH_H / 2.0, cx.theme.muted);
        ui.edit_line([ui.at(r, 42.0, r[2] - 60.0), y, r[2] - 60.0, SEARCH_H], &self.query, cx.t("sysmenu.searchPlaceholder"), if self.renaming.is_none() && self.adding != Some(Adding::Site) { Some(&mut self.caret) } else { None }, 14.0);
        y += SEARCH_H + 16.0;
        if !self.query.is_empty() && self.adding != Some(Adding::App) {
            self.picking = None;
            self.adding = None;
            self.radio_list = None;
        }
        // The tile picker and the Wi-Fi / Bluetooth list take the app grid's place, so the menu never grows off screen.
        if self.picking.is_some() || self.radio_list.is_some() {
            if let Some(slot) = self.picking {
                self.picker(ui, r, y, slot);
            } else if let Some(i) = self.radio_list {
                let title = cx.t(if i == 0 { "sysmenu.wifi" } else { "sysmenu.bluetooth" });
                ui.label(title, 13.0, 600, ui.at(r, 8.0, r[2] / 2.0), r[2] / 2.0, y + 14.0, Align::Start, cx.theme.text);
                if ui.icon_button([ui.at(r, r[2] - 28.0, 28.0), y, 28.0, 28.0], glyph::CLOSE, 10.0, cx.theme.muted, None) {
                    self.radio_list = None;
                }
                let on = self.radio(cx, i);
                super::system::radio_list(ui, r, y + 34.0, i, on);
            }
            y += 34.0 + ROWS as f32 * CELL_H + 14.0;
            y += self.footer(ui, r, y);
            return y - r[1];
        }
        let (cmds, grid, searching) = self.results(cx);
        let selected = self.pick(cx, &cmds, &grid).and_then(|i| i.checked_sub(cmds.len())).and_then(|i| grid.get(i));
        let app = match selected { Some(Item::App(a, _)) => Some(a), _ => None };
        let head = self.header(ui, r, y, searching, app);
        // The menu is as tall as a flyout gets: what a taller header (a right-clicked app's actions) takes comes off the
        // list under it, not off the account row.
        let taller = (head - 28.0).max(0.0);
        y += head + 6.0;
        if self.all_apps && !searching {
            y += self.all_list(ui, r, y, LIST_H - taller);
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
            let area = ROWS as f32 * CELL_H - taken;
            let area = area - taller.min((area - grid.len().div_ceil(COLS) as f32 * CELL_H).max(0.0));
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
            let cw = r[2] / COLS as f32;
            let slot = |ui: &Ui, k: usize| [ui.at(r, (k % COLS) as f32 * cw, cw), y + (k / COLS) as f32 * CELL_H, cw - 4.0, CELL_H - 4.0];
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
                        v.truncate(COLS * ROWS);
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
            {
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
                    self.cell(ui, item, *b, None);
                }
                ui.alpha = saved;
                ui.enabled = enabled;
            }
            let panel = self.folder_panel(ui, [r[0], y, r[2], area], t);
            // Dragging an app out of the open folder closes it, so the grid shows again.
            if live && self.fold_open && panel.is_some_and(|p| !inside(p, ui.input.cursor)) {
                self.close_folder(ui);
            }
            self.drag_step(ui, &shown, panel);
            y += area;
        }
        y += 14.0;
        y += self.footer(ui, r, y);
        y - r[1]
    }

    fn needs(&self, open: bool) -> Vec<Need> {
        if open && self.modes.is_open() {
            return vec![Need::Telemetry, Need::AppIndex, Need::Audio];
        }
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
    #[test]
    fn a_long_app_name_takes_two_lines() {
        let fits = |s: &str| s.chars().count() <= 11;
        for (name, lines) in [
            ("Notepad", ("Notepad", "")),
            ("Visual Studio Code", ("Visual", "Studio Code")),
            ("Bloc de notas", ("Bloc de", "notas")),
            // One word has nowhere to break: it is cut with an ellipsis, as before.
            ("Snipping-and-Sketching", ("Snipping-and-Sketching", "")),
            ("PowerToysPreview (x64)", ("PowerToysPreview", "(x64)")),
        ] {
            assert_eq!(super::two_lines(name, fits), lines);
        }
    }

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
        assert_eq!(acts, [Act::AllApps, Act::LoadNote(NOTE.into()), Act::LoadNote(ORDER_NOTE.into()), Act::LoadNote(lucent_core::storage::modes::NOTE.into()), Act::LoadProfiles]);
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

    struct Fixed;
    impl crate::dock::Measure for Fixed {
        fn measure(&mut self, _: &str, _: lucent_render::TextStyle) -> [f32; 2] {
            [40.0, 16.0]
        }
        fn has_icons(&self) -> bool {
            true
        }
    }

    /// The footer was cut off when something opened in the menu (#248).
    #[test]
    fn the_menu_fits_its_card_whatever_is_open() {
        let settings = lucent_core::storage::settings::Settings::default();
        let theme = crate::ui::theme::theme("dark", "");
        for (size_id, lang) in [("medium", i18n::Lang::En), ("large", i18n::Lang::Fr), ("xs", i18n::Lang::Ar)] {
            let size = crate::ui::theme::size(size_id);
            let parts = crate::widgets::CxParts { settings: &settings, theme: &theme, size: &size, lang, now: chrono::Local::now(), card_radius: 14.0, icons: &Default::default(), pictures: &Default::default() };
            let mut data = crate::widgets::Data::default();
            let nets: Vec<Value> = (0..40).map(|i| serde_json::json!({ "name": format!("Net {i}"), "ssid": format!("Net {i}"), "id": format!("{i}") })).collect();
            data.apply("wifi", nets.clone().into());
            data.apply("bluetooth", nets.into());
            data.apply("profiles", serde_json::json!({ "active": "P0", "names": (0..40).map(|i| format!("P{i}")).collect::<Vec<_>>() }));
            let cx = parts.cx(&data, "start");
            let app = || App { name: "A".into(), target: "a.lnk".into(), icon: String::new() };
            let states: [(&str, StartMenu); 8] = [
                ("home", StartMenu::default()),
                ("all apps", StartMenu { all_apps: true, ..Default::default() }),
                ("wifi", StartMenu { radio_list: Some(0), ..Default::default() }),
                ("bluetooth", StartMenu { radio_list: Some(1), ..Default::default() }),
                ("editing", StartMenu { editing: true, ..Default::default() }),
                ("tile picker", StartMenu { editing: true, picking: Some(0), ..Default::default() }),
                ("profiles", StartMenu { profiles_open: true, ..Default::default() }),
                ("app actions", StartMenu { pin_bar: Some(app()), ..Default::default() }),
            ];
            for (name, mut m) in states {
                let r = [20.0, 20.0, WIDTH - 2.0 * super::super::FLYOUT_PAD, 600.0];
                let mut p = crate::ui::paint::Painter::new(1.0, (700.0, 900.0));
                let mut input = super::super::ui::Input { cursor: (-9.0, -9.0), ..Default::default() };
                let (mut acts, mut fixed) = (Vec::new(), Fixed);
                let used = m.flyout(&mut Ui::new(&mut p, &mut fixed, &mut input, &mut acts, &cx, 1.0), r);
                assert!(used + 2.0 * super::super::FLYOUT_PAD <= super::super::FLYOUT_MAX_H, "{size_id}, {name}: {used} is cut off");
            }
        }
    }

    #[test]
    fn a_full_folder_scrolls_inside_its_card() {
        let settings = lucent_core::storage::settings::Settings::default();
        let (theme, size) = (crate::ui::theme::theme("dark", ""), crate::ui::theme::size("medium"));
        let parts = crate::widgets::CxParts { settings: &settings, theme: &theme, size: &size, lang: i18n::Lang::En, now: chrono::Local::now(), card_radius: 14.0, icons: &Default::default(), pictures: &Default::default() };
        let data = Default::default();
        let cx = parts.cx(&data, "start");
        let area = [0.0, 0.0, 600.0, ROWS as f32 * CELL_H];
        for (wheel, last_shown) in [(0.0, false), (-20.0, true)] {
            let apps = (0..14).map(|i| App { name: format!("App {i}"), target: format!("{i}.lnk"), icon: String::new() }).collect();
            let mut m = StartMenu { groups: vec![Group { name: "F".into(), id: 1, apps }], fold: Some(0), fold_open: true, fold_from: [0.0, 0.0, 90.0, CELL_H], ..Default::default() };
            let card = m.folder_card(area).unwrap();
            let mut p = crate::ui::paint::Painter::new(1.0, (600.0, 900.0));
            let mut input = super::super::ui::Input { cursor: (card[0] + 40.0, card[1] + 100.0), wheel, ..Default::default() };
            let (mut acts, mut fixed) = (Vec::new(), Fixed);
            m.folder_panel(&mut Ui::new(&mut p, &mut fixed, &mut input, &mut acts, &cx, 1.0), area, 1.0);
            let bottom = card[1] + card[3];
            let names: Vec<_> = p.texts.iter().filter(|t| t.text.starts_with("App ")).collect();
            assert!(!names.is_empty() && names.iter().all(|t| t.clip[3] <= bottom), "no name past the card");
            assert_eq!(names.iter().any(|t| t.text == "App 13" && t.y + 10.0 < bottom), last_shown, "the wheel reaches the last app");
        }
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

#[cfg(test)]
mod web_address_tests {
    #[test]
    fn typed_addresses_become_web_links() {
        use super::web_address;
        assert_eq!(web_address(" www.example.com/a "), Some(("https://www.example.com/a".into(), "example.com".into())));
        assert_eq!(web_address("http://a.b"), Some(("http://a.b".into(), "a.b".into())));
        for bad in ["", "hello", "two words.com", "file://c.txt", "javascript:alert(1)", ".com"] {
            assert_eq!(web_address(bad), None, "{bad}");
        }
    }
}
