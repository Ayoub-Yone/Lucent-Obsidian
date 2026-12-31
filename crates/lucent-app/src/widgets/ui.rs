//! Immediate-mode controls for the widgets: each call paints its part and answers the input that landed on it.
//! Pointer input arrives between frames (`Input`); a click is a press and a release both inside the rect. The one
//! thing kept across frames is which control holds the pointer (a slider being dragged) and scroll offsets.

use lucent_core::providers::lyrics::Line;
use lucent_core::win32::sfx::{self, Sfx};
use std::collections::HashMap;

use lucent_render::{Quad, Rgba};

use super::caret::{self, Caret};
use super::{Act, Cx};
use crate::dock::{Button, Measure};
use crate::ui::menu;
use crate::ui::paint::{Align, Painter};
use crate::ui::theme::{Body, Theme, lighten, rgba, with_alpha};

/// The Lucide icon (`ui::lucide::ICONS`) the 2.x web bar drew where the native bar draws a Segoe Fluent glyph.
pub fn lucide_for(g: char) -> Option<&'static str> {
    use glyph::*;
    const MAP: &[(char, &str)] = &[
        (WIFI, "wifi"), (ETHERNET, "ethernet-port"), (BLUETOOTH, "bluetooth"), (HOTSPOT, "radio-tower"), (MOON, "moon"),
        (SUN, "sun"), (CLOUD, "cloud"), (BOLT, "zap"), (SUNRISE, "sunrise"), (GLOBE, "globe"), (KEYBOARD, "keyboard"),
        (MIC, "mic"), (VOLUME[0], "volume"), (VOLUME[1], "volume-1"), (VOLUME[2], "volume-2"), (VOLUME[3], "volume-2"),
        (MUTE, "volume-x"), (PLAY, "play-fill"), (PAUSE, "pause-fill"), (PREV, "skip-back-fill"), (NEXT, "skip-forward-fill"),
        (MUSIC, "music"), (CALENDAR, "calendar"), (CPU, "cpu"), (RAM, "memory-stick"), (GPU, "gpu"), (TEMP, "thermometer"),
        (GAME, "gamepad-2"), (CODE, "code"), (PASTE, "clipboard"), (NOTE, "sticky-note"), (DESKTOPS, "layout-grid"),
        (DELETE, "trash-2"), (PIN, "pin"), (UNPIN, "pin-off"), (POWER, "power"), (ADD, "plus"), (CLOSE, "x"),
        (REFRESH, "rotate-cw"), (SETTINGS, "settings"), (UP, "chevron-up"), (DOWN, "chevron-down"), (SEARCH, "search"),
        (BATTERY, "battery-full"), (CHARGING, "battery-charging"), (DOC, "file"), (FOLDER, "folder"), (DRIVE, "hard-drive"),
        (USB, "usb"), (HISTORY, "history"), (FLAG, "flag"), (CHECK, "check"), (LIST, "list"), (LAYERS, "layers"),
        (PHOTO, "image"), (PULSE, "activity"), (INBOX, "inbox"), (OPEN, "external-link"), (TIMER, "timer"),
        (LOCK, "lock"), (UNLOCK, "lock-open"), (CHAT, "message-circle"), (EYE, "eye"), (EYE_OFF, "eye-off"),
    ];
    MAP.iter().find(|(c, _)| *c == g).map(|(_, n)| *n)
}

/// `--lb-green / amber / red / purple` (dark themes).
pub const GREEN: Rgba = rgba(0x30, 0xD1, 0x58, 1.0);
pub const AMBER: Rgba = rgba(0xFF, 0xB3, 0x40, 1.0);
pub const RED: Rgba = rgba(0xFF, 0x45, 0x3A, 1.0);
pub const PURPLE: Rgba = rgba(0xBF, 0x5A, 0xF2, 1.0);

/// Segoe Fluent Icons code points used by the widgets (checked against the font's cmap).
pub mod glyph {
    pub const CPU: char = '\u{E950}';
    pub const RAM: char = '\u{E964}';
    pub const GPU: char = '\u{E7F4}';
    pub const TEMP: char = '\u{E9CA}';
    pub const WIFI: char = '\u{E701}';
    pub const ETHERNET: char = '\u{E839}';
    pub const BLUETOOTH: char = '\u{E702}';
    pub const HOTSPOT: char = '\u{E704}';
    pub const MOON: char = '\u{E708}';
    pub const SUN: char = '\u{E706}';
    pub const CLOUD: char = '\u{E753}';
    pub const BOLT: char = '\u{E945}';
    pub const SUNRISE: char = '\u{ED39}';
    pub const GLOBE: char = '\u{E774}';
    pub const KEYBOARD: char = '\u{E765}';
    pub const MIC: char = '\u{E720}';
    pub const VOLUME: [char; 4] = ['\u{E992}', '\u{E993}', '\u{E994}', '\u{E995}'];
    pub const MUTE: char = '\u{E74F}';
    // Filled media glyphs (PlaySolid, PauseSolid, PreviousSolid, NextSolid), like the React lucide `fill="currentColor"` icons.
    pub const PLAY: char = '\u{F5B0}';
    pub const GAME: char = '\u{E7FC}';
    pub const PAUSE: char = '\u{F8AE}';
    pub const PREV: char = '\u{F8AC}';
    pub const NEXT: char = '\u{F8AD}';
    pub const MUSIC: char = '\u{EC4F}';
pub const HEART: char = '\u{EB51}';
pub const HEART_FULL: char = '\u{EB52}';
    pub const CALENDAR: char = '\u{E787}';
    pub const NOTE: char = '\u{E70B}';
    pub const DESKTOPS: char = '\u{E7C4}';
    pub const CODE: char = '\u{E943}';
    pub const PASTE: char = '\u{E77F}';
    pub const DELETE: char = '\u{E74D}';
    pub const PIN: char = '\u{E718}';
    pub const UNPIN: char = '\u{E77A}';
    pub const POWER: char = '\u{E7E8}';
    pub const ADD: char = '\u{E710}';
    pub const CLOSE: char = '\u{E711}';
    pub const REFRESH: char = '\u{E72C}';
    pub const SETTINGS: char = '\u{E713}';
    pub const UP: char = '\u{E70E}';
    pub const DOWN: char = '\u{E70D}';
    pub const SEARCH: char = '\u{E721}';
    pub const BATTERY: char = '\u{E850}';
    pub const CHARGING: char = '\u{EA93}';
    pub const DOC: char = '\u{E8A5}';
    pub const FOLDER: char = '\u{E8B7}';
    pub const DRIVE: char = '\u{EDA2}';
    pub const USB: char = '\u{E88E}';
    pub const HISTORY: char = '\u{E81C}';
    pub const FLAG: char = '\u{E7C1}';
    pub const CHECK: char = '\u{E73E}';
    pub const LIST: char = '\u{E762}';
    pub const LAYERS: char = '\u{E81E}';
    pub const PHOTO: char = '\u{E91B}';
    pub const PULSE: char = '\u{E9D9}';
    pub const INBOX: char = '\u{E8D1}';
    pub const OPEN: char = '\u{E8A7}';
    pub const TIMER: char = '\u{E916}';
    pub const LOCK: char = '\u{E72E}';
    pub const UNLOCK: char = '\u{E785}';
    pub const EYE: char = '\u{E7B3}';
    pub const EYE_OFF: char = '\u{ED1A}';
    pub const COFFEE: char = '\u{EC32}';
    pub const STAR: char = '\u{E734}';
    pub const CHAT: char = '\u{E8BD}';
    pub const DOWNLOAD: char = '\u{E896}';
    pub const FIRE: char = '\u{ECAD}';
    pub const BELL: char = '\u{EA8F}';
    pub const BELL_OFF: char = '\u{E7ED}';
    pub const CHEVRON_LEFT: char = '\u{E76B}';
    pub const CHEVRON_RIGHT: char = '\u{E76C}';
    pub const FILTER: char = '\u{E71C}';
    pub const COPY: char = '\u{E8C8}';
    pub const WARNING: char = '\u{E7BA}';
}

/// One key or typed text for the focused widget (search).
#[derive(Clone, Debug, PartialEq)]
pub enum KeyIn {
    Text(String),
    Backspace,
    Enter,
    /// Explicit elevation request, handled only for selected app results.
    AdminEnter,
    Escape,
    Up,
    Down,
    Left,
    Right,
    PageUp,
    PageDown,
    Home,
    Tab,
    /// Shift+Tab.
    BackTab,
    // Text editing (`caret::Caret`): Delete, End, Shift+arrows / Home / End, Ctrl+A, Ctrl+C, Ctrl+X.
    Delete,
    End,
    SelLeft,
    SelRight,
    SelHome,
    SelEnd,
    SelectAll,
    Copy,
    Cut,
    /// Ctrl+arrows, Ctrl+Shift+arrows, Ctrl+Backspace / Ctrl+Delete: by whole words.
    WordLeft,
    WordRight,
    SelWordLeft,
    SelWordRight,
    DeleteWordBack,
    DeleteWordForward,
}

/// Pointer and keyboard since the last frame, plus what controls keep between frames.
/// One thing a screen reader announces: a text or a control (`stop` = its keyboard stop), CSS px in the window.
#[derive(Clone, Debug)]
pub struct A11y {
    pub role: accesskit::Role,
    pub name: String,
    pub rect: [f32; 4],
    pub toggled: Option<bool>,
    pub value: Option<f32>,
    pub stop: Option<usize>,
}

#[derive(Clone, Copy)]
enum Kind {
    Button,
    Switch(bool),
    Slider(f32),
}

#[derive(Default, Debug)]
pub struct Input {
    pub cursor: (f32, f32),
    /// Left button held.
    pub down: bool,
    /// Where the current (or last) press started.
    pub press_at: Option<(f32, f32, Button)>,
    /// A press / release since the last frame.
    pub press: Option<(f32, f32, Button)>,
    pub release: Option<(f32, f32, Button)>,
    /// Wheel lines since the last frame (+ = away from the user).
    pub wheel: f32,
    pub keys: Vec<KeyIn>,
    /// The control holding the pointer (slider drag), by id.
    pub active: Option<u64>,
    /// The press held by `active` has moved: a drag, no longer a click.
    pub dragged: bool,
    /// Scroll offsets by id, CSS px.
    pub scroll: HashMap<u64, f32>,
    /// Switch positions (0 off .. 1 on) and when they were last drawn, keyed by place.
    pub anim: HashMap<u64, (f32, std::time::Instant)>,
    /// Keyboard focus: the n-th clickable control of the frame (Tab / Shift+Tab), how many the last frame had,
    /// Space / Enter on it this frame, and Left / Right on a focused slider (-1 / +1).
    pub kb_focus: Option<usize>,
    pub kb_total: usize,
    pub kb_activate: bool,
    pub kb_step: f32,
}

impl Input {
    pub fn pointer_down(&mut self, b: Button, p: (f32, f32)) {
        self.cursor = p;
        self.press = Some((p.0, p.1, b));
        self.dragged = false;
        // The mouse takes over: no focus ring.
        self.kb_focus = None;
        self.press_at = Some((p.0, p.1, b));
        if b == Button::Left {
            self.down = true;
        }
    }

    pub fn pointer_up(&mut self, b: Button, p: (f32, f32)) {
        self.cursor = p;
        self.release = Some((p.0, p.1, b));
        if b == Button::Left {
            self.down = false;
        }
    }

    /// A click or a key this frame: what it changed may already be painted above it, so one more frame is due (nothing
    /// else would draw it until the mouse moves).
    pub fn acted(&self) -> bool {
        self.release.is_some() || self.kb_activate || !self.keys.is_empty()
    }

    pub fn end_frame(&mut self) {
        self.press = None;
        self.release = None;
        self.wheel = 0.0;
        self.keys.clear();
        self.kb_activate = false;
        self.kb_step = 0.0;
        if !self.down {
            self.active = None;
        }
    }
}

/// Width of `text` in CSS px (measured at scale 1: sizing only, the frame measures at the real scale).
pub fn text_w(m: &mut dyn Measure, text: &str, size: f32, weight: u16) -> f32 {
    m.measure(text, lucent_render::TextStyle { size, weight, icons: false })[0]
}

/// A track's gradient as its filled part (`share` of it) draws it: stops past the fill land over 1, where the shader
/// never gets; `mirror` for a bar filled from the right.
pub fn on_fill(at: [f32; 3], colors: [Rgba; 3], share: f32, mirror: bool) -> ([f32; 3], [Rgba; 3]) {
    let [a, b, c] = at.map(|s| s / share);
    if mirror { ([1.0 - c, 1.0 - b, 1.0 - a], [colors[2], colors[1], colors[0]]) } else { ([a, b, c], colors) }
}

/// uv of the part of a picture (image on `b` of its square layer) that fills `r`, `zoom` times closer, `at` 0..1 across
/// and down of what is left over.
pub fn crop_picture(r: [f32; 4], b: [f32; 4], zoom: f32, at: (f32, f32)) -> [f32; 4] {
    let (_, uv) = fit_picture(r, b, true);
    let (w, h) = ((uv[2] - uv[0]) / zoom, (uv[3] - uv[1]) / zoom);
    let (u, v) = (b[0] + (b[2] - b[0] - w) * at.0, b[1] + (b[3] - b[1] - h) * at.1);
    [u, v, u + w, v + h]
}

/// Rect and uv of a picture whose image covers `b` (u0 v0 u1 v1 of a square layer) drawn in `r`: cropped to fill
/// (`cover`) or shrunk to fit, centred.
pub fn fit_picture(r: [f32; 4], b: [f32; 4], cover: bool) -> ([f32; 4], [f32; 4]) {
    let (bw, bh) = (b[2] - b[0], b[3] - b[1]);
    let (a, t) = (bw / bh.max(1e-6), r[2] / r[3].max(1e-6));
    match (cover, a > t) {
        (true, true) => {
            let w = bh * t;
            let u0 = b[0] + (bw - w) / 2.0;
            (r, [u0, b[1], u0 + w, b[3]])
        }
        (true, false) => {
            let h = bw / t;
            let v0 = b[1] + (bh - h) / 2.0;
            (r, [b[0], v0, b[2], v0 + h])
        }
        (false, true) => {
            let h = r[2] / a;
            ([r[0], r[1] + (r[3] - h) / 2.0, r[2], h], b)
        }
        (false, false) => {
            let w = r[3] * a;
            ([r[0] + (r[2] - w) / 2.0, r[1], w, r[3]], b)
        }
    }
}

pub fn inside(r: [f32; 4], p: (f32, f32)) -> bool {
    p.0 >= r[0] && p.0 < r[0] + r[2] && p.1 >= r[1] && p.1 < r[1] + r[3]
}

/// The live glass behind the open cards.
#[derive(Clone, Copy, Debug, Default)]
pub struct CardGlass {
    /// How much of it shows, 0 (a near-opaque card: no capture yet, or a solid theme) .. 1.
    pub shown: f32,
    /// Smoke over it, 0..1: more on a bright desktop, so the white type holds.
    pub smoke: f32,
    /// The renderer paints the whole card, fill and shadow too (`fill`), in whatever shape it has just then.
    pub painted: bool,
}

impl CardGlass {
    /// How much of the menu colour covers the glass: the near-opaque card (`solid`), then only the smoke.
    pub fn fill(&self, solid: f32) -> f32 {
        solid * (1.0 - self.shown) + self.smoke * self.shown
    }
}

/// How long a card takes to come out of its button, and to go back in (s).
const CARD_OPEN: f32 = 0.30;
const CARD_CLOSE: f32 = 0.20;

/// One step of a card's opening `t` (0 = in its button, 1 = open). True while it moves.
pub fn card_step(t: &mut f32, open: bool, dt: f32) -> bool {
    *t = (*t + if open { dt / CARD_OPEN } else { -dt / CARD_CLOSE }).clamp(0.0, 1.0);
    *t != if open { 1.0 } else { 0.0 }
}

/// An open flyout or menu as drawn this frame (CSS px). It comes out of its button as a drop of glass, held to the bar by
/// a neck that thins and lets go; closing is the same backwards.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Card {
    pub rect: [f32; 4],
    pub radius: f32,
    /// Its place once open: what the capture has to cover.
    pub full: [f32; 4],
    pub alpha: f32,
    /// Where it holds to the bar, and the neck's width (0: it let go).
    pub neck: ([f32; 2], f32),
}

impl Card {
    /// In its place, or fading there.
    pub fn still(rect: [f32; 4], alpha: f32) -> Card {
        Card { rect, radius: menu::RADIUS, full: rect, alpha, neck: ([0.0; 2], 0.0) }
    }

    /// On its way from the button `from` to `full`. It rises first and widens a moment later, like a drop.
    pub fn grown(from: [f32; 4], full: [f32; 4], t: f32) -> Card {
        if t >= 1.0 {
            return Card::still(full, 1.0);
        }
        let out = |t: f32| 1.0 - (1.0 - t.max(0.0)).powi(3);
        let (rise, widen) = (out(t), out((t - 0.04) / 0.96));
        let d = from[2].min(from[3]);
        let (cx, cy) = (from[0] + from[2] / 2.0, from[1] + from[3] / 2.0);
        let mix = |a: f32, b: f32, k: f32| a + (b - a) * k;
        let (w, h) = (mix(d, full[2], widen), mix(d, full[3], rise));
        let rect = [mix(cx, full[0] + full[2] / 2.0, widen) - w / 2.0, mix(cy, full[1] + full[3] / 2.0, rise) - h / 2.0, w, h];
        // Between the button and the card's near side.
        let near = if full[1] > from[1] { (full[1] + from[1] + from[3]) / 2.0 } else { (full[1] + full[3] + from[1]) / 2.0 };
        let hold = ((0.85 - t) / 0.5).clamp(0.0, 1.0);
        Card { rect, radius: mix(w.min(h) / 2.0, menu::RADIUS, rise * rise), full, alpha: 1.0, neck: ([cx, near], 44.0 * hold * hold * (3.0 - 2.0 * hold)) }
    }

    /// How much of its content shows at `t`: the drop first, then what is on it.
    pub fn content(t: f32) -> f32 {
        let k = ((t - 0.4) / 0.5).clamp(0.0, 1.0);
        k * k * (3.0 - 2.0 * k)
    }
}

/// Quads `flyout_card` draws (shadow, body, sheen): `solid` is the body's opacity without glass. Over live glass only
/// the edge is drawn here: the renderer paints the card itself.
pub fn flyout_card(p: &mut Painter, t: &Theme, card: &Card, solid: f32, glass: CardGlass) {
    let ([x, y, w, h], a, radius) = (card.rect, card.alpha, card.radius.min(card.rect[2].min(card.rect[3]) / 2.0));
    let flat = 1.0 - glass.shown;
    let edge = [t.border[0], t.border[1], t.border[2], t.border[3] * (0.3 + 0.7 * flat)];
    if glass.painted {
        // It would cross the neck.
        let whole = 1.0 - (card.neck.1 / 8.0).min(1.0);
        p.quad(Quad::new(x, y, w, h, [0.0; 4]).radius(radius).border(1.0, edge).opacity(a * whole));
        return;
    }
    p.quad(Quad::new(x, y + 6.0, w, h, [0.0, 0.0, 0.0, t.shadow.max(0.12) * flat]).radius(radius).soft(12.0).opacity(a));
    p.quad(Quad::new(x, y, w, h, [t.menu[0], t.menu[1], t.menu[2], glass.fill(solid)]).radius(radius).border(1.0, edge).opacity(a));
    if t.sheen[0] * flat > 0.0 {
        let a = a * flat;
        let white = |v: f32| [1.0, 1.0, 1.0, v];
        p.quad(Quad::new(x, y, w, h, [1.0; 4]).radius(radius).ramp(0.0, [0.0, t.sheen[2], 1.0], [white(t.sheen[0]), white(t.sheen[1]), white(0.0)]).opacity(a));
    }
}

pub struct Ui<'a> {
    kb_n: std::cell::Cell<usize>,
    kb_last: std::cell::Cell<[f32; 4]>,
    kb_rect: std::cell::Cell<Option<[f32; 4]>>,
    a11y: std::cell::RefCell<Vec<A11y>>,
    a11y_name: std::cell::RefCell<String>,
    a11y_kind: std::cell::Cell<Kind>,
    p: &'a mut Painter,
    pub m: &'a mut dyn Measure,
    pub input: &'a mut Input,
    pub acts: &'a mut Vec<Act>,
    /// Only dock tiles can place one line outside the bar.
    pub dock_lyric: Option<&'a mut Option<(f32, Line, i64)>>,
    pub cx: &'a Cx<'a>,
    /// Fade of everything drawn (flyout in / out).
    pub alpha: f32,
    /// Input is answered (off while a flyout fades).
    pub enabled: bool,
    /// The clipped area being painted (`clipped`): what is cut out of view takes no pointer either.
    view: [f32; 4],
    pub id_base: u64,
    /// This widget's flyout is open (tiles that open different lists from one flyout).
    pub open: bool,
    /// The tile asked to open / close its flyout; the flyout asked to close.
    pub toggle_flyout: bool,
    pub close_flyout: bool,
    /// The card already paints the cover behind (the notch's blurred cover): the media tile draws none of its own.
    pub backdrop_cover: bool,
    /// A control is animating: draw again.
    pub moving: bool,
    /// Draw again after this long (s).
    pub wake: Option<f32>,
    /// App icon keys drawn this frame (loaded on demand, kept fresh in the LRU).
    pub icons: Vec<String>,
    /// Pictures drawn this frame: key and source (empty once loaded).
    pub pictures: Vec<(String, String)>,
}

impl<'a> Ui<'a> {
    pub fn new(p: &'a mut Painter, m: &'a mut dyn Measure, input: &'a mut Input, acts: &'a mut Vec<Act>, cx: &'a Cx<'a>, alpha: f32) -> Ui<'a> {
        Ui { kb_n: Default::default(), kb_last: std::cell::Cell::new([f32::NAN; 4]), kb_rect: Default::default(), a11y: Default::default(), a11y_name: Default::default(), a11y_kind: std::cell::Cell::new(Kind::Button), p, m, input, acts, dock_lyric: None, cx, alpha, enabled: true, view: [-1e6, -1e6, 2e6, 2e6], id_base: 0, open: false, toggle_flyout: false, close_flyout: false, backdrop_cover: false, moving: false, wake: None, icons: Vec::new(), pictures: Vec::new() }
    }

    pub fn id(&self, n: u64) -> u64 {
        self.id_base + n
    }

    pub fn t(&self) -> &Theme {
        self.cx.theme
    }

    pub fn rtl(&self) -> bool {
        self.cx.rtl
    }

    pub fn act(&mut self, a: Act) {
        self.acts.push(a);
    }

    pub fn wake_in(&mut self, s: f32) {
        self.wake = Some(self.wake.map_or(s, |w| w.min(s)));
    }

    /// X of a box `w` wide placed `off` px from the reading start of `r`.
    pub fn at(&self, r: [f32; 4], off: f32, w: f32) -> f32 {
        if self.rtl() { r[0] + r[2] - off - w } else { r[0] + off }
    }

    // ------------------------------------------------------------------ input

    /// `p` is on the part of `r` in view.
    fn on(&self, r: [f32; 4], p: (f32, f32)) -> bool {
        inside(r, p) && inside(self.view, p)
    }

    pub fn hovered(&self, r: [f32; 4]) -> bool {
        self.enabled && self.on(r, self.input.cursor)
    }

    /// Counts `r` as the next keyboard stop of the frame (a repeat of the same rect is the same stop): true when
    /// it has the keyboard focus.
    pub fn kb_stop(&self, r: [f32; 4]) -> bool {
        if !self.enabled {
            return false;
        }
        if self.kb_last.get() != r {
            self.kb_last.set(r);
            self.kb_n.set(self.kb_n.get() + 1);
            let (role, toggled, value) = match self.a11y_kind.replace(Kind::Button) {
                Kind::Button => (accesskit::Role::Button, None, None),
                Kind::Switch(on) => (accesskit::Role::Switch, Some(on), None),
                Kind::Slider(v) => (accesskit::Role::Slider, None, Some(v)),
            };
            let name = self.a11y_name.borrow().clone();
            self.a11y.borrow_mut().push(A11y { role, name, rect: r, toggled, value, stop: Some(self.kb_n.get() - 1) });
        }
        let focused = self.input.kb_focus == Some(self.kb_n.get() - 1);
        if focused {
            self.kb_rect.set(Some(r));
        }
        focused
    }

    /// The focused control's rect this frame (for the ring and scrolling it into view).
    pub fn kb_rect(&self) -> Option<[f32; 4]> {
        self.kb_rect.get()
    }

    /// What this frame showed, for the screen reader.
    pub fn take_a11y(&self) -> Vec<A11y> {
        self.a11y.take()
    }

    /// A text the reader announces; it also names the controls drawn after it.
    fn a11y_text(&self, text: &str, x: f32, w: f32, cy: f32, size: f32) {
        let t = text.trim_start_matches(lucent_render::DISPLAY).trim();
        if t.is_empty() {
            return;
        }
        *self.a11y_name.borrow_mut() = t.to_string();
        self.a11y.borrow_mut().push(A11y { role: accesskit::Role::Label, name: t.to_string(), rect: [x, cy - size * 0.7, w, size * 1.4], toggled: None, value: None, stop: None });
    }

    pub fn kb_count(&self) -> usize {
        self.kb_n.get()
    }

    pub fn clicked_with(&self, r: [f32; 4], b: Button) -> bool {
        let hit = b == Button::Left && self.kb_stop(r) && self.input.kb_activate
            || self.enabled
                && self.input.release.is_some_and(|(x, y, rb)| rb == b && self.on(r, (x, y)))
                && self.input.press_at.is_some_and(|(x, y, pb)| pb == b && self.on(r, (x, y)));
        if hit {
            sfx::play(Sfx::Tap);
        }
        hit
    }

    pub fn clicked(&self, r: [f32; 4]) -> bool {
        self.clicked_with(r, Button::Left)
    }

    /// A picture to click: `name` is what a screen reader says for it.
    pub fn clicked_named(&self, r: [f32; 4], name: &str) -> bool {
        *self.a11y_name.borrow_mut() = name.to_string();
        self.clicked(r)
    }

    /// Whether any of `r` shows in the scrolled area being painted.
    pub fn in_view(&self, r: [f32; 4]) -> bool {
        let v = self.view;
        r[0] < v[0] + v[2] && r[0] + r[2] > v[0] && r[1] < v[1] + v[3] && r[1] + r[3] > v[1]
    }

    /// Held down on `r` right now.
    pub fn held(&self, r: [f32; 4]) -> bool {
        self.enabled && self.input.down && self.input.press_at.is_some_and(|(x, y, b)| b == Button::Left && self.on(r, (x, y))) && self.on(r, self.input.cursor)
    }

    /// Wheel lines over `r` (taken: one control gets them).
    pub fn wheel(&mut self, r: [f32; 4]) -> f32 {
        if self.hovered(r) && self.input.wheel != 0.0 {
            std::mem::take(&mut self.input.wheel)
        } else {
            0.0
        }
    }

    pub fn keys(&mut self) -> Vec<KeyIn> {
        if self.enabled { std::mem::take(&mut self.input.keys) } else { Vec::new() }
    }

    // ------------------------------------------------------------------ paint

    /// Width of the window drawn into, CSS px.
    pub fn window_w(&self) -> f32 {
        (self.p.window[2] - self.p.window[0]) / self.p.s
    }

    pub fn quad(&mut self, q: Quad) {
        let a = q.shape[3] * self.alpha;
        self.p.quad(q.opacity(a));
    }

    fn fade(&self, c: Rgba) -> Rgba {
        with_alpha(c, self.alpha)
    }

    pub fn measure(&mut self, text: &str, size: f32, weight: u16) -> f32 {
        self.p.measure(self.m, text, size, weight, false)
    }

    /// `text` from `x` (its left edge), centred on `cy`. Returns its width.
    pub fn text(&mut self, text: &str, size: f32, weight: u16, x: f32, cy: f32, color: Rgba) -> f32 {
        let c = self.fade(color);
        self.p.text(self.m, text, size, weight, false, x, cy, false, c)
    }

    /// `text` in `[x, w]`, aligned by reading direction (`Start` = the reading start), ellipsized.
    #[allow(clippy::too_many_arguments)]
    pub fn label(&mut self, text: &str, size: f32, weight: u16, x: f32, w: f32, cy: f32, align: Align, color: Rgba) -> f32 {
        let align = match (align, self.rtl()) {
            (Align::Start, true) => Align::End,
            (Align::End, true) => Align::Start,
            (a, _) => a,
        };
        let c = self.fade(color);
        self.a11y_text(text, x, w, cy, size);
        self.p.label(self.m, text, size, weight, x, w, cy, align, c)
    }

    /// `text` word-wrapped in `[x, w]` from `top`, `line_h` per line, aligned to the reading start. Returns its height.
    #[allow(clippy::too_many_arguments)]
    pub fn wrapped(&mut self, text: &str, size: f32, weight: u16, x: f32, w: f32, top: f32, line_h: f32, color: Rgba) -> f32 {
        let mut lines: Vec<String> = Vec::new();
        for word in text.split_whitespace() {
            match lines.last_mut() {
                Some(l) if self.measure(&format!("{l} {word}"), size, weight) <= w => {
                    l.push(' ');
                    l.push_str(word);
                }
                _ => lines.push(word.to_string()),
            }
        }
        for (i, l) in lines.iter().enumerate() {
            self.label(l, size, weight, x, w, top + line_h * (i as f32 + 0.5), Align::Start, color);
        }
        lines.len() as f32 * line_h
    }

    /// The same, never mirrored (numbers, clocks, transport).
    #[allow(clippy::too_many_arguments)]
    pub fn label_ltr(&mut self, text: &str, size: f32, weight: u16, x: f32, w: f32, cy: f32, align: Align, color: Rgba) -> f32 {
        let c = self.fade(color);
        self.a11y_text(text, x, w, cy, size);
        self.p.label(self.m, text, size, weight, x, w, cy, align, c)
    }

    /// `text` in `[x, w]` while `hovered` and wider than the box: a clipped ticker scrolling the whole text past (a
    /// second copy follows after a gap, so it loops), redrawn every frame until the pointer leaves. Returns false when
    /// the caller should draw its plain ellipsized `label` instead (not hovered, or it fits).
    #[allow(clippy::too_many_arguments)]
    pub fn marquee(&mut self, text: &str, size: f32, weight: u16, x: f32, w: f32, cy: f32, color: Rgba, hovered: bool) -> bool {
        let tw = self.measure(text, size, weight);
        let key = self.id_base ^ 0x6d61_7271_5f71_7565;
        if !hovered || tw <= w || w <= 0.0 {
            self.input.anim.remove(&key);
            return false;
        }
        const SPEED: f32 = 34.0;
        const GAP: f32 = 28.0;
        let cycle = (tw + GAP).max(1.0);
        let now = std::time::Instant::now();
        let elapsed = match self.input.anim.get(&key).copied() {
            Some((e, at)) => e + now.duration_since(at).as_secs_f32().min(0.1),
            None => 0.0,
        };
        if self.input.anim.len() > 256 {
            self.input.anim.clear();
        }
        self.input.anim.insert(key, (elapsed, now));
        let off = (elapsed * SPEED) % cycle;
        self.a11y_text(text, x, w, cy, size);
        let rtl = self.rtl();
        // Left to right the text travels left; right to left it travels right from its right-aligned start.
        let base = if rtl { x + w - tw + off } else { x - off };
        let other = if rtl { base - cycle } else { base + cycle };
        self.clipped([x, cy - size, w, size * 2.0 + 2.0], |ui| {
            ui.text(text, size, weight, base, cy, color);
            ui.text(text, size, weight, other, cy, color);
        });
        self.moving = true;
        true
    }

    /// An app icon (`icon_key` of lucent-core) in `r`; a rounded placeholder until it is loaded.
    pub fn app_icon(&mut self, key: &str, r: [f32; 4]) {
        if key.is_empty() {
            return;
        }
        self.icons.push(key.to_string());
        match self.cx.icons.peek(key) {
            Some(layer) => self.quad(Quad::new(r[0], r[1], r[2], r[3], [0.0; 4]).icon(layer)),
            None => {
                let c = self.t().track;
                self.quad(Quad::new(r[0], r[1], r[2], r[3], c).radius(r[2] * 0.22));
            }
        }
    }

    /// A tray icon: a picture the app drew (`data:`) keeps its own pixels when they about fill `r`, else it is scaled to it.
    pub fn tray_icon(&mut self, key: &str, r: [f32; 4]) -> bool {
        if key.is_empty() {
            return false;
        }
        if !key.starts_with("data:") {
            self.app_icon(key, r);
            return true;
        }
        let Some(edge) = crate::ui::icons::png_max_edge(key) else { return false };
        let r = crate::ui::icons::native_icon_rect(r, edge, self.p.s);
        self.icons.push(key.to_string());
        if let Some(layer) = self.cx.icons.peek(key) {
            self.quad(Quad::new(r[0], r[1], r[2], r[3], [0.0; 4]).native_icon(layer));
        }
        true
    }

    /// The icon layer `key` in `r` if it is loaded (asked of the loader either way). False: draw a stand-in.
    pub fn loaded_icon(&mut self, key: &str, r: [f32; 4]) -> bool {
        self.icons.push(key.to_string());
        let Some(layer) = self.cx.icons.peek(key) else { return false };
        self.quad(Quad::new(r[0], r[1], r[2], r[3], [0.0; 4]).icon(layer));
        true
    }

    /// One half (`side` 0 left, 1 right) of a picture kept as two icon layers, drawn over the rounded card `r` and cut to `half`.
    pub fn wall_half(&mut self, key: &str, r: [f32; 4], half: [f32; 4], side: f32, radius: f32) {
        self.icons.push(key.to_string());
        let Some(layer) = self.cx.icons.peek(key) else { return };
        let old = self.p.push_clip(half);
        let mut q = Quad::new(r[0], r[1], r[2], r[3], [0.0; 4]).radius(radius).icon(layer);
        q.uv = [-side, 0.0, 2.0 - side, 1.0];
        self.quad(q);
        self.p.pop_clip(old);
    }

    /// A white mask icon (`key`) in `r`, tinted `color`; false until it is loaded.
    pub fn loaded_mask(&mut self, key: &str, r: [f32; 4], color: Rgba) -> bool {
        self.icons.push(key.to_string());
        let Some(layer) = self.cx.icons.peek(key) else { return false };
        let c = self.fade(color);
        self.quad(Quad::new(r[0], r[1], r[2], r[3], c).mask(layer));
        true
    }

    /// The glass music note standing in for a missing cover, centred in `art`.
    pub fn music_note(&mut self, art: [f32; 4], color: Rgba) {
        let s = art[2] * 0.7;
        let (cx, cy) = (art[0] + art[2] / 2.0, art[1] + art[3] / 2.0);
        if !self.loaded_mask("metric:music", [cx - s / 2.0, cy - s / 2.0, s, s], color) {
            self.glyph(glyph::MUSIC, s * 0.7, cx, cy, color);
        }
    }

    /// A picture (`src`: a data URL or an image-frame file) in `r` with corner `radius`: `cover` crops it to fill
    /// the rect, else it is letterboxed inside. False until it is loaded (the caller draws a placeholder).
    pub fn picture(&mut self, key: &str, src: &str, r: [f32; 4], cover: bool, radius: f32) -> bool {
        let Some((layer, b)) = self.cx.pictures.peek(key) else {
            self.pictures.push((key.to_string(), src.to_string()));
            return false;
        };
        self.pictures.push((key.to_string(), String::new()));
        let (rect, uv) = fit_picture(r, b, cover);
        self.quad(Quad::new(rect[0], rect[1], rect[2], rect[3], [0.0; 4]).radius(radius).picture(layer, uv));
        true
    }

    /// A picture always filling `r`: the part `at` (0..1 across and down), `zoom` times closer.
    pub fn picture_part(&mut self, key: &str, src: &str, r: [f32; 4], radius: f32, zoom: f32, at: (f32, f32)) -> bool {
        let Some((layer, b)) = self.cx.pictures.peek(key) else {
            self.pictures.push((key.to_string(), src.to_string()));
            return false;
        };
        self.pictures.push((key.to_string(), String::new()));
        self.quad(Quad::new(r[0], r[1], r[2], r[3], [0.0; 4]).radius(radius).picture(layer, crop_picture(r, b, zoom, at)));
        true
    }

    /// A picture filling `r`, but never cropped to less than `MIN_SHOWN` of its height (or width): a frame stretched
    /// far wider than the picture shows more of it, centred over its own blurred copy filling the rest.
    pub fn picture_framed(&mut self, key: &str, src: &str, r: [f32; 4], radius: f32) -> bool {
        const MIN_SHOWN: f32 = 0.6;
        let Some((layer, b)) = self.cx.pictures.peek(key) else {
            self.pictures.push((key.to_string(), src.to_string()));
            return false;
        };
        self.pictures.push((key.to_string(), String::new()));
        let a = (b[2] - b[0]) / (b[3] - b[1]).max(1e-6);
        let t = r[2] / r[3].max(1e-6);
        if (a / t).min(t / a) >= MIN_SHOWN {
            let (rect, uv) = fit_picture(r, b, true);
            self.quad(Quad::new(rect[0], rect[1], rect[2], rect[3], [0.0; 4]).radius(radius).picture(layer, uv));
            return true;
        }
        self.quad(Quad::new(r[0], r[1], r[2], r[3], [0.0; 4]).radius(radius).picture(layer, b).blurred(4.0));
        let inner = if t > a {
            let w = (r[3] * a / MIN_SHOWN).min(r[2]);
            [r[0] + (r[2] - w) / 2.0, r[1], w, r[3]]
        } else {
            let h = (r[2] / a * MIN_SHOWN).min(r[3]);
            [r[0], r[1] + (r[3] - h) / 2.0, r[2], h]
        };
        let (rect, uv) = fit_picture(inner, b, true);
        self.quad(Quad::new(rect[0], rect[1], rect[2], rect[3], [0.0; 4]).radius(radius).picture(layer, uv));
        true
    }

    /// A picture cropped to fill r, blurred lod mip levels down (Liner's cover backdrop).
    pub fn picture_blurred(&mut self, key: &str, src: &str, r: [f32; 4], radius: f32, lod: f32) -> bool {
        let Some((layer, b)) = self.cx.pictures.peek(key) else {
            self.pictures.push((key.to_string(), src.to_string()));
            return false;
        };
        self.pictures.push((key.to_string(), String::new()));
        // The whole cover stretched over the rect (no crop): blurred, every colour of it reaches the edges.
        self.quad(Quad::new(r[0], r[1], r[2], r[3], [0.0; 4]).radius(radius).picture(layer, b).blurred(lod));
        true
    }

    pub fn glyph(&mut self, g: char, size: f32, cx: f32, cy: f32, color: Rgba) {
        // « Mode Legacy »: the 2.x web bar's Lucide icon in place of the Segoe Fluent glyph (the glyph until it is loaded).
        if self.cx.settings.legacy_mode {
            if let Some(name) = lucide_for(g) {
                let s = size * 1.05;
                if self.loaded_mask(&crate::ui::icons::lucide_key(name), [cx - s / 2.0, cy - s / 2.0, s, s], color) {
                    return;
                }
            }
        }
        let c = self.fade(color);
        self.p.glyph(self.m, g, size, cx, cy, c);
    }

    /// A karaoke line at (`x`, `cy`): the whole `text` dimmed, then its sung share (`fill`, 0..1, from where the text
    /// itself starts) over it in full `color`. Returns its width.
    #[allow(clippy::too_many_arguments)]
    pub fn karaoke(&mut self, text: &str, size: f32, weight: u16, x: f32, cy: f32, color: Rgba, fill: f32) -> f32 {
        let w = self.measure(text, size, weight);
        self.a11y_text(text, x, w, cy, size);
        self.text(text, size, weight, x, cy, [color[0], color[1], color[2], color[3] * 0.38]);
        if fill > 0.0 {
            let fw = w * fill.min(1.0);
            let from = if caret::is_rtl(text) { x + w - fw } else { x };
            let c = self.fade(color);
            let (p, m) = (&mut *self.p, &mut *self.m);
            p.filled([from, cy - size * 1.5, fw, size * 3.0], from > x, |p, a| {
                p.text(m, text, size, weight, false, x, cy, false, with_alpha(c, a));
            });
        }
        w
    }

    pub fn clipped<T>(&mut self, r: [f32; 4], f: impl FnOnce(&mut Ui) -> T) -> T {
        let old = self.p.push_clip(r);
        let v = self.view;
        let (x, y) = (v[0].max(r[0]), v[1].max(r[1]));
        self.view = [x, y, (v[0] + v[2]).min(r[0] + r[2]) - x, (v[1] + v[3]).min(r[1] + r[3]) - y];
        let out = f(self);
        self.view = v;
        self.p.pop_clip(old);
        out
    }

    // ------------------------------------------------------------------ controls

    /// The widget's card (`.lb-card`): hover tint when clickable. True on a click.
    pub fn card(&mut self, r: [f32; 4], clickable: bool) -> bool {
        let t = self.t();
        let hover = clickable && self.hovered(r);
        let (card, card_hover, radius) = (t.card, t.card_hover, self.cx.card_radius);
        let fill = if hover { card_hover } else { card };
        if t.body == Body::Live {
            // Inset glass: a 1 px white top lip and a faint hairline ring.
            let lip = (1.5 / r[3].max(1.0)).min(0.5);
            let w = |a: f32| [1.0, 1.0, 1.0, a];
            self.quad(Quad::new(r[0], r[1], r[2], r[3], fill).radius(radius).border(1.0, w(0.05)));
            self.quad(Quad::new(r[0], r[1], r[2], r[3], [1.0; 4]).radius(radius).ramp(0.0, [0.0, lip, 1.0], [w(0.1), w(0.0), w(0.0)]));
        } else {
            self.quad(Quad::new(r[0], r[1], r[2], r[3], fill).radius(radius).border(1.0, t.border));
        }
        clickable && self.clicked(r)
    }

    /// A list row with hover tint (concentric with the flyout). True on a click.
    pub fn row(&mut self, r: [f32; 4]) -> bool {
        let hover = self.hovered(r);
        if hover {
            let c = self.t().card_hover;
            self.quad(Quad::new(r[0], r[1], r[2], r[3], c).radius(8.0));
        }
        self.clicked(r)
    }

    /// A panel inside a flyout (`MonitorBlock`).
    pub fn panel(&mut self, r: [f32; 4]) {
        let c = self.t().card;
        self.quad(Quad::new(r[0], r[1], r[2], r[3], c).radius(8.0));
    }

    pub fn hairline(&mut self, x: f32, y: f32, w: f32) {
        let c = self.t().track;
        self.quad(Quad::new(x, y, w, 1.0, c));
    }

    /// Progress bar, `frac` 0..1 filled from the reading start.
    pub fn progress(&mut self, r: [f32; 4], frac: f32, color: Rgba) {
        let track = self.t().track;
        let f = frac.clamp(0.0, 1.0);
        self.quad(Quad::new(r[0], r[1], r[2], r[3], track).radius(r[3] / 2.0));
        if f > 0.0 {
            let w = (r[2] * f).max(r[3]);
            let x = if self.rtl() { r[0] + r[2] - w } else { r[0] };
            self.quad(Quad::new(x, r[1], w, r[3], color).radius(r[3] / 2.0));
        }
    }

    /// The same with a gradient that belongs to the whole track: `at` = its stops as shares of the track.
    pub fn progress_ramp(&mut self, r: [f32; 4], frac: f32, at: [f32; 3], colors: [Rgba; 3]) {
        let track = self.t().track;
        let f = frac.clamp(0.0, 1.0);
        self.quad(Quad::new(r[0], r[1], r[2], r[3], track).radius(r[3] / 2.0));
        if f > 0.0 {
            let w = (r[2] * f).max(r[3]);
            let x = if self.rtl() { r[0] + r[2] - w } else { r[0] };
            let (at, colors) = on_fill(at, colors, w / r[2], self.rtl());
            self.quad(Quad::new(x, r[1], w, r[3], colors[0]).ramp(1.0, at, colors).radius(r[3] / 2.0));
        }
    }

    /// The same, never mirrored (media seek bar).
    pub fn progress_ltr(&mut self, r: [f32; 4], frac: f32, color: Rgba) {
        let track = self.t().track;
        let f = frac.clamp(0.0, 1.0);
        self.quad(Quad::new(r[0], r[1], r[2], r[3], track).radius(r[3] / 2.0));
        if f > 0.0 {
            self.quad(Quad::new(r[0], r[1], (r[2] * f).max(r[3]), r[3], color).radius(r[3] / 2.0));
        }
    }

    /// Switch, 34 x 20 (`x` = its start). True when it flips: a click, or the thumb dragged past the middle.
    pub fn toggle(&mut self, x: f32, cy: f32, on: bool) -> bool {
        self.lens_switch([x, cy - crate::widgets::ls(10.0), 34.0, 20.0], on, None)
    }

    /// The Settings rows' larger one, 46 x 26. Keyed by a stable `id`: a scrolled row never takes over another row's travel.
    pub fn toggle_large_id(&mut self, id: u64, x: f32, cy: f32, on: bool) -> bool {
        self.lens_switch([x, cy - crate::widgets::ls(13.0), 46.0, 26.0], on, Some(id))
    }

    /// The Modes card's switch, 36 x 20.
    pub fn glass_toggle(&mut self, x: f32, cy: f32, on: bool) -> bool {
        self.lens_switch([x, cy - crate::widgets::ls(10.0), 36.0, 20.0], on, None)
    }

    /// A value (0..1) that eases to `target` at the switches' pace, at rest the first time it is drawn.
    pub fn glide(&mut self, n: u64, target: f32) -> f32 {
        self.travel(self.id(n), target, None)
    }

    /// Eased travel 0..1 (~0.2 s); `held`: where the pointer holds it.
    fn travel(&mut self, key: u64, target: f32, held: Option<f32>) -> f32 {
        let now = std::time::Instant::now();
        let mut p = match self.input.anim.get(&key) {
            _ if held.is_some() => held.unwrap_or(target),
            Some(&(v, at)) if !crate::motion::reduced() => v + (target - v) * (1.0 - (-now.duration_since(at).as_secs_f32().min(0.1) * 14.0).exp()),
            _ => target,
        };
        if (p - target).abs() < 0.004 {
            p = target;
        } else if held.is_none() {
            self.moving = true;
        }
        // Bounded: scrolling makes new keys; a cleared switch just starts at rest.
        if self.input.anim.len() > 256 {
            self.input.anim.clear();
        }
        self.input.anim.insert(key, (p, now));
        p
    }

    /// Every switch: a smoky glass pill and a clear glass lens, taller than the pill, that slides over it and lights
    /// a glowing core when on (accent underglow beneath). The lens eases across in ~0.2 s.
    /// Dragged, the thumb follows the pointer and the side it is let go on counts: back where it started changes nothing.
    fn lens_switch(&mut self, r: [f32; 4], on: bool, id: Option<u64>) -> bool {
        let track = self.t().track;
        let off = [lighten(track, 0.06), track, lighten(track, -0.05)];
        // Without an id it is keyed by place: a scrolled switch gets a new key and simply starts at rest.
        let key = self.id_base ^ id.unwrap_or_else(|| ((r[0].round() as i64 as u64) << 32) ^ (r[1].round() as i64 as u64)) ^ 0x5717_c400;
        let hit = [r[0] - 4.0, r[1] - r[3] * 0.25, r[2] + 8.0, r[3] * 1.5];
        if self.enabled && self.input.press.is_some_and(|(x, y, b)| b == Button::Left && self.on(hit, (x, y))) {
            self.input.active = Some(key);
        }
        let mut held = None;
        if let (true, Some((x, ..))) = (self.input.active == Some(key), self.input.press_at) {
            let dx = if self.rtl() { x - self.input.cursor.0 } else { self.input.cursor.0 - x };
            self.input.dragged |= dx.abs() > 3.0;
            if self.input.dragged {
                held = Some((if on { 1.0 } else { 0.0 } + dx / (r[2] - r[3])).clamp(0.0, 1.0));
            }
        }
        let p = self.travel(key, if on { 1.0 } else { 0.0 }, held);
        let mix = |a: [f32; 4], b: [f32; 4]| [a[0] + (b[0] - a[0]) * p, a[1] + (b[1] - a[1]) * p, a[2] + (b[2] - a[2]) * p, a[3] + (b[3] - a[3]) * p];
        let rad = r[3] / 2.0;
        // On = the accent colour (any hue picked in Settings), shaded from lit top to deep bottom.
        let a = self.t().accent;
        let shade = |k: f32, alpha: f32| [a[0] * k, a[1] * k, a[2] * k, alpha];
        if p > 0.0 {
            self.quad(Quad::new(r[0] + 3.0, r[1] + 7.0, r[2] - 6.0, r[3], with_alpha(a, 0.45 * p)).radius(rad).soft(7.0));
        }
        // Soft shadow under the whole switch.
        self.quad(Quad::new(r[0] + 2.0, r[1] + 5.0, r[2] - 4.0, r[3], [0.0, 0.0, 0.0, 0.32]).radius(rad).soft(6.0));
        // The track follows its resting colours before blending into the accent.
        let top = mix(off[0], shade(1.0, 0.96));
        let mid = mix(off[1], shade(0.78, 0.96));
        let bot = mix(off[2], shade(0.58, 0.96));
        self.quad(
            Quad::new(r[0], r[1], r[2], r[3], [0.0; 4])
                .radius(rad)
                .ramp(0.0, [0.0, 0.5, 1.0], [top, mid, bot])
                .border_ramp(1.0, [[1.0, 1.0, 1.0, 0.55 - 0.4 * p], [1.0, 1.0, 1.0, 0.08], [0.0, 0.0, 0.0, 0.18]]),
        );
        // Travel 0..1 toward the reading end.
        let f = if self.rtl() { 1.0 - p } else { p };
        let k = r[3] - 4.0;
        let kx = r[0] + 2.0 + (r[2] - 4.0 - k) * f;
        let (cx, cy) = (kx + k / 2.0, r[1] + rad);
        // Inner knob: a solid disc that holds the light (pale off, dark on).
        let knob = [mix([1.0, 1.0, 1.0, 0.98], shade(0.62, 1.0)), mix([0.9, 0.91, 0.93, 0.98], shade(0.45, 1.0)), mix([0.82, 0.83, 0.86, 0.98], shade(0.32, 1.0))];
        self.quad(Quad::new(kx, r[1] + 2.0, k, k, [0.0; 4]).radius(k / 2.0).ramp(0.0, [0.0, 0.5, 1.0], knob));
        // The glowing core: a halo, then a bright dot.
        self.quad(Quad::new(cx - 6.0, cy - crate::widgets::ls(6.0), 12.0, 12.0, [1.0, 1.0, 1.0, 0.55]).radius(6.0).soft(4.0));
        self.quad(Quad::new(cx - 3.0, cy - crate::widgets::ls(3.0), 6.0, 6.0, [0.98, 0.98, 1.0, 1.0]).radius(3.0));
        // The lens: clear glass ~1.5x the pill's height over the knob; mid-travel it stretches like a moving drop.
        let stretch = (std::f32::consts::PI * p).sin();
        let lh = r[3] * 1.5 - 2.0 * stretch;
        let lw = r[3] * 1.3 + 10.0 * stretch;
        let lx = cx - lw / 2.0;
        let ly = cy - lh / 2.0;
        self.quad(Quad::new(lx + 1.0, ly + 3.0, lw - 2.0, lh - 1.0, [0.0, 0.0, 0.0, 0.16]).radius(lw.min(lh) / 2.0).soft(5.0));
        self.quad(
            Quad::new(lx, ly, lw, lh, [0.0; 4])
                .radius(lw.min(lh) / 2.0)
                .ramp(0.0, [0.0, 0.5, 1.0], [[1.0, 1.0, 1.0, 0.16], [1.0, 1.0, 1.0, 0.03], [1.0, 1.0, 1.0, 0.1]])
                // Bright top rim, faint sides, a cool / warm prism along the bottom edge.
                .border_ramp(1.2, [[1.0, 1.0, 1.0, 0.9], [0.85, 0.92, 1.0, 0.28], [1.0, 0.9, 0.82, 0.6]]),
        );
        self.quad(Quad::new(lx + lw * 0.22, ly + 2.5, lw * 0.56, 4.0, [1.0, 1.0, 1.0, 0.55]).radius(2.0).soft(1.5));
        self.quad(Quad::new(lx + lw * 0.3, ly + lh - 5.0, lw * 0.4, 2.5, [1.0, 1.0, 1.0, 0.3]).radius(1.25).soft(1.5));
        self.a11y_kind.set(Kind::Switch(on));
        // Asked every frame: it also counts the switch among the keyboard's stops.
        let clicked = self.clicked(hit);
        let flips = match held {
            Some(h) if !self.input.down => {
                // The tile or row under the switch must not take the end of a drag for a click.
                self.input.release = None;
                self.moving = true;
                (h > 0.5) != on
            }
            Some(_) => false,
            None => clicked,
        };
        if flips {
            sfx::play(if on { Sfx::Off } else { Sfx::On });
        }
        flips
    }

    /// Horizontal slider, `value` 0..1. While dragged (or clicked, or wheeled by `step`), returns the new value.
    /// Right to left (`flip`), the value grows toward the left: `(right - cursor) / width`.
    /// A field dragged in two directions (the colour picker's square): where the pointer is in `r`, 0..1 each way.
    pub fn pad(&mut self, n: u64, r: [f32; 4]) -> Option<(f32, f32)> {
        let id = self.id(n);
        if self.enabled && self.input.press.is_some_and(|(x, y, b)| b == Button::Left && self.on(r, (x, y))) {
            self.input.active = Some(id);
        }
        let (x, y) = self.input.cursor;
        (self.input.active == Some(id)).then(|| (((x - r[0]) / r[2]).clamp(0.0, 1.0), ((y - r[1]) / r[3]).clamp(0.0, 1.0)))
    }

    pub fn slider(&mut self, n: u64, r: [f32; 4], value: f32, color: Rgba, flip: bool, step: f32) -> Option<f32> {
        let id = self.id(n);
        let hit = [r[0] - 6.0, r[1] - 8.0, r[2] + 12.0, r[3] + 16.0];
        if self.enabled && self.input.press.is_some_and(|(x, y, b)| b == Button::Left && self.on(hit, (x, y))) {
            self.input.active = Some(id);
        }
        let mut out = None;
        if self.input.active == Some(id) {
            let x = self.input.cursor.0;
            let v = if flip { (r[0] + r[2] - x) / r[2] } else { (x - r[0]) / r[2] };
            out = Some(v.clamp(0.0, 1.0));
        }
        let wheel = self.wheel(hit);
        if wheel != 0.0 && out.is_none() {
            out = Some((value + wheel.signum() * step).clamp(0.0, 1.0));
        }
        self.a11y_kind.set(Kind::Slider(value));
        // Focused with the keyboard: Left / Right move it a step.
        if self.kb_stop(hit) && self.input.kb_step != 0.0 && out.is_none() {
            let k = if flip { -self.input.kb_step } else { self.input.kb_step };
            out = Some((value + k * step.max(0.01)).clamp(0.0, 1.0));
        }
        let v = out.unwrap_or(value).clamp(0.0, 1.0);
        let track = self.t().track;
        let cy = r[1] + r[3] / 2.0;
        self.quad(Quad::new(r[0], r[1], r[2], r[3], track).radius(r[3] / 2.0));
        let fw = r[2] * v;
        let fx = if flip { r[0] + r[2] - fw } else { r[0] };
        if fw > 0.5 {
            self.quad(Quad::new(fx, r[1], fw, r[3], color).radius(r[3] / 2.0));
        }
        let kx = if flip { r[0] + r[2] - fw } else { r[0] + fw };
        let k = 14.0;
        self.quad(Quad::new(kx - k / 2.0, cy - k / 2.0 + 1.0, k, k, [0.0, 0.0, 0.0, 0.3]).radius(k / 2.0).soft(3.0));
        self.quad(Quad::new(kx - k / 2.0, cy - k / 2.0, k, k, self.t().text).radius(k / 2.0));
        // One note per tenth, not per pixel.
        if (v * 10.0) as u8 != (value * 10.0) as u8 {
            sfx::play(Sfx::Level((v * 100.0) as u8));
        }
        out.filter(|o| (o - value).abs() > 1e-4)
    }

    /// The media transport colour, with an accent override when « accent_controls » is on.
    pub fn media_ink(&self, foreground: Rgba) -> Rgba {
        if self.cx.settings.accent_controls { self.t().accent } else { foreground }
    }

    /// A round icon button (`lb-icon-btn`). True on a click.
    pub fn icon_button(&mut self, r: [f32; 4], g: char, size: f32, color: Rgba, filled: Option<Rgba>) -> bool {
        let hover = self.hovered(r);
        let pressed = self.held(r);
        match filled {
            Some(f) => self.quad(Quad::new(r[0], r[1], r[2], r[3], f).radius(r[3].min(r[2]) / 2.0).scaled(if pressed { 0.92 } else { 1.0 })),
            // No disc behind a plain button: the icon itself lights up (fully opaque, a touch larger).
            None => {}
        }
        let (size, color) = match (filled, hover) {
            (None, true) => (size * if pressed { 1.0 } else { 1.14 }, [color[0], color[1], color[2], 1.0]),
            _ => (size, color),
        };
        self.glyph(g, size, r[0] + r[2] / 2.0, r[1] + r[3] / 2.0, color);
        self.clicked(r)
    }

    /// A text button (`ClearRamButton`): small pill. True on a click.
    pub fn pill_button(&mut self, x: f32, cy: f32, text: &str, size: f32, from_end: bool) -> ([f32; 4], bool) {
        let w = self.measure(text, size, 600) + 16.0;
        let h = size + 9.0;
        let x0 = if from_end { x - w } else { x };
        let r = [x0, cy - h / 2.0, w, h];
        let hover = self.hovered(r);
        let (track, hover_c, text_c) = (self.t().track, self.t().card_hover, self.t().text);
        self.quad(Quad::new(r[0], r[1], r[2], r[3], if hover { hover_c } else { track }).radius(6.0));
        self.text(text, size, 600, x0 + 8.0, cy, text_c);
        (r, self.clicked(r))
    }

    /// A side bar's tile is too narrow for a mark and its figure in a row: the figure goes under the mark. Draws `value`
    /// and gives the centre for a 16 px mark, or None when the tile keeps its row.
    pub fn stacked(&mut self, r: [f32; 4], span: super::Span, value: &str, color: Rgba) -> Option<(f32, f32)> {
        if span != super::Span::One || !self.cx.settings.side() {
            return None;
        }
        let (cy, w) = (r[1] + r[3] / 2.0, r[2] - 4.0);
        let small = self.cx.size.small;
        // A long figure gets smaller before it is cut.
        let size = (small * w / self.measure(value, small, 600).max(1.0)).clamp(small * 0.8, small);
        self.label_ltr(value, size, 600, r[0] + 2.0, w, cy + super::ls(8.0), Align::Center, color);
        Some((r[0] + r[2] / 2.0, cy - super::ls(6.0)))
    }

    /// `Sparkline`: an area chart (the newest sample at the right, never mirrored: time runs left to right like the
    /// WebView's SVG), straight segments from sample to sample as a 1.5 px line, and a fill under it fading to nothing.
    pub fn spark(&mut self, r: [f32; 4], values: &[f32], max: Option<f32>, color: Rgba) {
        if values.len() < 2 {
            return;
        }
        let hi = max.unwrap_or_else(|| values.iter().copied().fold(1e-9, f32::max));
        let lo = if max.is_some() { 0.0 } else { values.iter().copied().fold(0.0, f32::min) };
        let span = if hi - lo > 0.0 { hi - lo } else { 1.0 };
        let step = r[2] / (values.len() - 1) as f32;
        let pts: Vec<(f32, f32)> = values.iter().enumerate().map(|(i, v)| (r[0] + i as f32 * step, r[1] + r[3] - 1.0 - ((v - lo) / span).clamp(0.0, 1.0) * (r[3] - 2.0))).collect();
        let top = with_alpha(color, 0.35);
        let ramp = [top, with_alpha(color, 0.17), with_alpha(color, 0.0)];
        // Quads have no slant: the fill is columns one device pixel wide, each as tall as the line above it. On whole
        // device pixels: between two of them their soft edges overlap unevenly and the fill shows stripes.
        let last = (values.len() - 1) as f32;
        let s = self.p.s;
        for px in (r[0] * s).round() as i32..((r[0] + r[2]) * s).round() as i32 {
            let f = (((px as f32 + 0.5) / s - r[0]) / step).clamp(0.0, last - 1e-4);
            let (k, t) = (f.floor() as usize, f.fract());
            let y = pts[k].1 + (pts[k + 1].1 - pts[k].1) * t;
            self.quad(Quad::new(px as f32 / s, y, 1.0 / s, r[1] + r[3] - y, top).ramp(0.0, [0.0, 0.5, 1.0], ramp));
        }
        super::brand::polyline(self, &pts, 1.5, color);
    }

    /// A vertical list in `r` scrolled by the wheel: `f` gets the scroll offset and paints rows from `r[1] - offset`;
    /// `content_h` = the height of all rows.
    pub fn scroll<T>(&mut self, n: u64, r: [f32; 4], content_h: f32, f: impl FnOnce(&mut Ui, f32) -> T) -> T {
        let id = self.id(n);
        let max = (content_h - r[3]).max(0.0);
        let wheel = self.wheel(r);
        // The wheel moves a target; the list glides to it, redrawn every frame (smooth, at the cost of more frames).
        let fresh = !self.input.scroll.contains_key(&id);
        let target = self.input.scroll.entry(id).or_insert(0.0);
        *target = (*target - wheel * 60.0).clamp(0.0, max);
        let target = *target;
        let key = id ^ 0x5c40_11ed;
        let now = std::time::Instant::now();
        let mut off = match self.input.anim.get(&key) {
            Some(&(v, at)) if !fresh && !crate::motion::reduced() => v + (target - v) * (1.0 - (-now.duration_since(at).as_secs_f32().min(0.1) * 16.0).exp()),
            _ => target,
        };
        if (off - target).abs() < 0.3 {
            off = target;
        } else {
            self.moving = true;
        }
        let off = off.clamp(0.0, max);
        self.input.anim.insert(key, (off, now));
        let before = self.kb_rect.get();
        self.kb_rect.set(None);
        let out = self.clipped(r, |ui| f(ui, off));
        // The keyboard focus moved to a row out of view: scroll it in.
        if let Some(k) = self.kb_rect.get() {
            let shift = if k[1] < r[1] { k[1] - r[1] - 8.0 } else if k[1] + k[3] > r[1] + r[3] { k[1] + k[3] - r[1] - r[3] + 8.0 } else { 0.0 };
            if shift != 0.0 && self.input.kb_focus.is_some() {
                if let Some(t) = self.input.scroll.get_mut(&id) {
                    *t = (*t + shift).clamp(0.0, max);
                    self.moving = true;
                }
            }
        } else {
            self.kb_rect.set(before);
        }
        if max > 0.0 {
            // Thin scroll thumb at the reading end.
            let th = (r[3] * r[3] / content_h).max(16.0);
            let ty = r[1] + (r[3] - th) * off / max;
            // The thumb can be dragged: pressed on it (a few px around), the list follows the pointer until release.
            let grab_box = [if self.rtl() { r[0] } else { r[0] + r[2] - 10.0 }, ty - 4.0, 10.0, th + 8.0];
            let grab_key = id ^ 0x7b_ad_6e;
            let dragging = match self.input.press_at {
                Some((px, py, Button::Left)) if self.enabled && self.input.down => match self.input.scroll.get(&grab_key) {
                    Some(&g) => Some(g),
                    None if inside(grab_box, (px, py)) => Some(*self.input.scroll.entry(grab_key).or_insert((py - ty).clamp(0.0, th))),
                    None => None,
                },
                _ => None,
            };
            let ty = match dragging {
                Some(grab) => {
                    let to = ((self.input.cursor.1 - grab - r[1]) / (r[3] - th).max(1.0) * max).clamp(0.0, max);
                    self.input.scroll.insert(id, to);
                    self.input.anim.insert(key, (to, now));
                    self.moving = true;
                    r[1] + (r[3] - th) * to / max
                }
                None => {
                    self.input.scroll.remove(&grab_key);
                    ty
                }
            };
            let wide = dragging.is_some() || (self.enabled && inside(grab_box, self.input.cursor));
            let w = if wide { 4.0 } else { 2.0 };
            let x = if self.rtl() { r[0] + 1.0 } else { r[0] + r[2] - 1.0 - w };
            let c = self.t().track;
            self.quad(Quad::new(x, ty, w, th, if wide { with_alpha(self.t().text, 0.45) } else { c }).radius(w / 2.0));
        }
        out
    }

    /// Scroll list `n` to `offset` (clamped to the valid range on its next paint).
    pub fn scroll_to(&mut self, n: u64, offset: f32) {
        let id = self.id(n);
        self.input.scroll.insert(id, offset);
        self.moving = true;
    }

    /// A one-line text field showing `text` (or the placeholder); `caret` = focused, with its caret and selection.
    pub fn text_field(&mut self, r: [f32; 4], text: &str, placeholder: &str, caret: Option<&mut Caret>, size: f32) {
        let t = self.t();
        let (track, accent) = (t.track, t.accent);
        self.quad(Quad::new(r[0], r[1], r[2], r[3], track).radius(10.0).border(1.0, if caret.is_some() { with_alpha(accent, 0.8) } else { [0.0; 4] }));
        let pad = 12.0;
        self.edit_line([r[0] + pad, r[1], r[2] - 2.0 * pad, r[3]], text, placeholder, caret, size);
    }

    /// The text of a field in `r` (no frame): placeholder when empty; with a `caret`, the selection, the caret, the
    /// text scrolled to keep the caret in view, and a press placing the caret (a drag selects).
    pub fn edit_line(&mut self, r: [f32; 4], text: &str, placeholder: &str, caret: Option<&mut Caret>, size: f32) {
        // During layout a field can be narrower than its caret, reversing the clamp bounds.
        const CARET_WIDTH: f32 = 1.5;
        if !r[2].is_finite() || r[2] < CARET_WIDTH {
            return;
        }
        let t = self.t();
        let (text_c, faint, accent) = (t.text, t.faint, t.accent);
        let cy = r[1] + r[3] / 2.0;
        let Some(caret) = caret else {
            let (s, c) = if text.is_empty() { (placeholder, faint) } else { (text, text_c) };
            self.label(s, size, 400, r[0], r[2], cy, Align::Start, c);
            return;
        };
        caret.sync(text);
        let n = text.chars().count();
        let rtl_text = if text.is_empty() { self.rtl() } else { caret::is_rtl(text) };
        let full = self.measure(text, size, 400);
        // Distance of char `i` from the text's start edge. shortcut: logical prefixes, exact for text of one
        // direction; a line mixing Arabic and Latin places the caret by its logical order.
        let off = |ui: &mut Ui, i: usize| if i == 0 { 0.0 } else { ui.measure(&text[..caret::byte(text, i)], size, 400) };
        // The text's left edge on screen; a line longer than the field scrolls to keep the caret in view.
        let left = |ui: &mut Ui, at: usize| {
            if full <= r[2] {
                return if ui.rtl() { r[0] + r[2] - full } else { r[0] };
            }
            let scroll = (off(ui, at) - r[2] + 2.0).max(0.0);
            if rtl_text { r[0] + r[2] + scroll - full } else { r[0] - scroll }
        };
        let x_of = |ui: &mut Ui, l: f32, i: usize| if rtl_text { l + full - off(ui, i) } else { l + off(ui, i) };
        // Pointer: a press in the field places the caret, holding it down drags the selection's end.
        let press = self.input.press.filter(|&(x, y, b)| self.enabled && b == Button::Left && self.on(r, (x, y)));
        // A drag goes on past the field's ends.
        let drag = press.is_none() && self.enabled && self.input.down && self.input.press_at.is_some_and(|(x, y, b)| b == Button::Left && self.on(r, (x, y)));
        if let Some(px) = press.map(|p| p.0).or(drag.then_some(self.input.cursor.0)) {
            let l = left(self, caret.at);
            let target = if rtl_text { l + full - px } else { px - l };
            // The first char whose prefix reaches the pointer, or the one before when it is nearer (widths grow
            // with the prefix: binary search, a few measures per press).
            let (mut lo, mut hi) = (0, n);
            while lo < hi {
                let mid = (lo + hi) / 2;
                if off(self, mid) < target { lo = mid + 1 } else { hi = mid }
            }
            if lo > 0 && target - off(self, lo - 1) < off(self, lo) - target {
                lo -= 1;
            }
            caret.point(lo, drag);
        }
        let l = left(self, caret.at);
        let h = (size * 1.3).min(r[3]);
        self.clipped(r, |ui| {
            if let Some((a, b)) = caret.selection() {
                let (xa, xb) = (x_of(ui, l, a), x_of(ui, l, b));
                ui.quad(Quad::new(xa.min(xb), cy - h / 2.0, (xa - xb).abs(), h, with_alpha(accent, 0.35)).radius(2.0));
            }
            if text.is_empty() {
                ui.label(placeholder, size, 400, r[0], r[2], cy, Align::Start, faint);
            } else {
                ui.text(text, size, 400, l, cy, text_c);
            }
            let x = caret_x(x_of(ui, l, caret.at), r[0], r[2]);
            ui.quad(Quad::new(x, cy - size * 0.6, 1.5, size * 1.2, accent));
        });
    }
}

/// A caret kept inside its field. Not `clamp`: a card's first frame can be too narrow for its view, the field's width
/// is then negative, and `clamp` panics on it.
pub fn caret_x(x: f32, left: f32, width: f32) -> f32 {
    x.min(left + width - 1.5).max(left)
}

#[cfg(test)]
mod caret_bounds {
    #[test]
    fn a_field_with_no_room_keeps_its_caret_at_the_start() {
        assert_eq!(super::caret_x(405.0, 405.0, -116.0), 405.0);
        assert_eq!(super::caret_x(50.0, 10.0, 100.0), 50.0);
        assert_eq!(super::caret_x(500.0, 10.0, 100.0), 108.5);
        assert_eq!(super::caret_x(0.0, 10.0, 100.0), 10.0);
    }
}

#[cfg(test)]
mod legacy_icons {
    #[test]
    fn every_legacy_glyph_has_its_lucide_icon() {
        for g in (0xE700u32..0xF900).filter_map(char::from_u32) {
            if let Some(name) = super::lucide_for(g) {
                assert!(crate::ui::lucide::ICONS.iter().any(|(n, _)| *n == name), "{name} is not in ui::lucide");
                assert!(crate::ui::icons::lucide_mips(name).is_some(), "{name} does not rasterize");
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod pointer {
    use super::*;

    #[test]
    fn a_card_comes_out_of_its_button_and_lets_go() {
        let (from, full) = ([400.0, 300.0, 100.0, 40.0], [250.0, 90.0, 400.0, 200.0]);
        let at = |t: f32| Card::grown(from, full, t);
        // Inside its button, then in its place, let go and whole.
        let first = at(0.0).rect;
        assert!(first[0] >= from[0] && first[1] >= from[1] && first[0] + first[2] <= from[0] + from[2] && first[1] + first[3] <= from[1] + from[3]);
        assert_eq!(at(1.0), Card::still(full, 1.0));
        assert!(at(0.0).neck.1 > 40.0 && at(0.9).neck.1 == 0.0);
        // Always growing, the neck always thinning, no jump at the end, nothing on it before it is half out.
        for i in 0..100 {
            let (a, b) = (at(i as f32 / 100.0), at((i + 1) as f32 / 100.0));
            assert!(b.rect[2] >= a.rect[2] && b.rect[3] >= a.rect[3] && b.rect[1] <= a.rect[1] + 1e-3 && b.neck.1 <= a.neck.1);
        }
        assert!((0..4).all(|k| (at(0.999).rect[k] - full[k]).abs() < 0.1));
        assert!(Card::content(0.4) == 0.0 && at(0.4).rect[3] > full[3] * 0.7 && Card::content(1.0) == 1.0);
        // Both ways, in the time they say.
        let mut t = 0.0;
        assert!((29..=30).contains(&(0..).take_while(|_| card_step(&mut t, true, 0.01)).count()));
        assert!((19..=20).contains(&(0..).take_while(|_| card_step(&mut t, false, 0.01)).count()));
    }
    use crate::i18n::Lang;

    struct Fixed;
    impl Measure for Fixed {
        fn measure(&mut self, _: &str, _: lucent_render::TextStyle) -> [f32; 2] {
            [49.0, 16.0]
        }
        fn has_icons(&self) -> bool {
            true
        }
    }

    pub(crate) fn with_ui<T>(input: &mut Input, lang: Lang, f: impl FnOnce(&mut Ui) -> T) -> T {
        with_data(input, lang, &crate::widgets::Data::default(), &mut Vec::new(), f)
    }

    /// `with_ui` over `data`, keeping what the frame asked for in `acts`.
    pub(crate) fn with_data<T>(input: &mut Input, lang: Lang, data: &crate::widgets::Data, acts: &mut Vec<Act>, f: impl FnOnce(&mut Ui) -> T) -> T {
        with_settings(input, lang, data, &Default::default(), acts, f)
    }

    /// `with_data` under the user's own `settings`.
    pub(crate) fn with_settings<T>(input: &mut Input, lang: Lang, data: &crate::widgets::Data, settings: &lucent_core::storage::settings::Settings, acts: &mut Vec<Act>, f: impl FnOnce(&mut Ui) -> T) -> T {
        let parts = crate::widgets::CxParts {
            settings,
            theme: &crate::ui::theme::theme("dark", ""),
            size: &crate::ui::theme::size("medium"),
            lang,
            now: chrono::Local::now(),
            card_radius: 14.0,
            icons: &Default::default(),
            pictures: &Default::default(),
        };
        let cx = parts.cx(data, "media");
        let mut p = Painter::new(1.0, (400.0, 400.0));
        let out = f(&mut Ui::new(&mut p, &mut Fixed, input, acts, &cx, 1.0));
        input.end_frame();
        out
    }

    /// Press at `path[0]`, go through the rest, let go: (the switch flipped, the tile around it was clicked).
    fn drag(lang: Lang, on: bool, path: &[f32]) -> (bool, bool) {
        let mut input = Input::default();
        let frame = |input: &mut Input| with_ui(input, lang, |ui| (ui.toggle(100.0, 50.0, on), ui.clicked([0.0, 0.0, 300.0, 100.0])));
        input.pointer_down(Button::Left, (path[0], 50.0));
        assert!(!frame(&mut input).0);
        for x in path {
            input.cursor = (*x, 50.0);
            assert!(!frame(&mut input).0, "nothing flips before the release");
        }
        input.pointer_up(Button::Left, (path[path.len() - 1], 50.0));
        frame(&mut input)
    }

    /// What a graph in `r` draws at the scale `s`, in device pixels.
    pub(crate) fn spark_quads(s: f32, r: [f32; 4], values: &[f32]) -> Vec<Quad> {
        with_ui(&mut Input::default(), Lang::En, |ui| {
            ui.p.s = s;
            ui.spark(r, values, Some(100.0), [0.0, 0.5, 1.0, 1.0]);
            std::mem::take(&mut ui.p.quads)
        })
    }

    #[test]
    fn a_graph_is_filled_in_whole_device_pixels_at_every_scale() {
        for s in [1.0, 1.25, 1.5, 1.75, 2.0] {
            let r = [10.3, 5.0, 170.0, 22.0];
            // The line's dots are round, the columns under it are not.
            let columns: Vec<[f32; 4]> = spark_quads(s, r, &[83.0; 40]).iter().filter(|q| q.shape[0] == 0.0).map(|q| q.rect).collect();
            for (i, c) in columns.iter().enumerate() {
                assert!((c[2] - 1.0).abs() < 1e-3 && (c[0] - c[0].round()).abs() < 1e-3, "{s}: {c:?}");
                assert!((c[0] - columns[0][0] - i as f32).abs() < 1e-3, "{s}: a gap or an overlap at {c:?}");
            }
            let end = columns.last().unwrap();
            assert!((columns[0][0] - r[0] * s).abs() <= 0.51 && (end[0] + end[2] - (r[0] + r[2]) * s).abs() <= 0.51, "{s}: the whole graph is filled");
        }
    }

    #[test]
    fn a_switch_flips_on_a_click_or_a_full_drag_and_a_drag_back_cancels() {
        // Off, the thumb is at the start (x 100..120); a click flips, from either end.
        assert!(drag(Lang::En, false, &[110.0]).0 && drag(Lang::En, true, &[110.0]).0);
        assert_eq!(drag(Lang::En, false, &[110.0, 126.0]), (true, false));
        assert_eq!(drag(Lang::En, false, &[110.0, 126.0, 110.0]), (false, false), "back to the start: off stays off");
        assert_eq!(drag(Lang::En, true, &[124.0, 106.0]), (true, false));
        assert_eq!(drag(Lang::En, true, &[124.0, 140.0]), (false, false), "on, pulled further on");
        // Right to left, on is at the left end.
        assert_eq!(drag(Lang::Ar, false, &[124.0, 106.0]), (true, false));
        assert_eq!(drag(Lang::Ar, true, &[110.0, 106.0]), (false, false));
    }

    #[test]
    fn the_scroll_thumb_drags_the_list() {
        // A 100 px pane over 400 px of content: the thumb is 25 px tall, at x 197..199, and 300 px of scroll.
        let mut input = Input::default();
        let frame = |input: &mut Input| with_ui(input, Lang::En, |ui| ui.scroll(1, [0.0, 0.0, 200.0, 100.0], 400.0, |_, off| off));
        assert_eq!(frame(&mut input), 0.0);
        input.pointer_down(Button::Left, (196.0, 10.0));
        frame(&mut input);
        // Down by half of the free track (75 px): half of the scroll.
        input.cursor = (150.0, 10.0 + 37.5);
        frame(&mut input);
        assert_eq!(frame(&mut input), 150.0, "the pointer may leave the strip while held");
        input.pointer_up(Button::Left, (150.0, 47.5));
        frame(&mut input);
        // A press away from the thumb does not scroll.
        input.pointer_down(Button::Left, (196.0, 95.0));
        input.cursor = (196.0, 10.0);
        frame(&mut input);
        assert_eq!(frame(&mut input), 150.0);
    }

    #[test]
    fn a_hovered_error_text_scrolls_inside_its_box() {
        let mut input = Input::default();
        let parts = crate::widgets::CxParts {
            settings: &Default::default(),
            theme: &crate::ui::theme::theme("dark", ""),
            size: &crate::ui::theme::size("medium"),
            lang: Lang::En,
            now: chrono::Local::now(),
            card_radius: 14.0,
            icons: &Default::default(),
            pictures: &Default::default(),
        };
        let data = crate::widgets::Data::default();
        let cx = parts.cx(&data, "media");
        let mut acts = Vec::new();
        // Fixed meets every string at 49 px: wider than 30 px, narrower than 100 px.
        let mut paint = |input: &mut Input, w: f32, hovered: bool| {
            let mut p = crate::ui::paint::Painter::new(1.0, (400.0, 400.0));
            let mut fixed = Fixed;
            let mut ui = Ui::new(&mut p, &mut fixed, input, &mut acts, &cx, 1.0);
            let ran = ui.marquee("MiniMax subscription key is invalid or expired (use an M Plan key)", 11.0, 400, 10.0, w, 20.0, [1.0; 4], hovered);
            (ran, ui.moving, p.texts.iter().map(|t| (t.x, t.clip)).collect::<Vec<_>>())
        };
        // Not hovered, or fits: the caller keeps its plain ellipsized label.
        assert_eq!(paint(&mut input, 30.0, false).0, false);
        assert_eq!(paint(&mut input, 100.0, true).0, false);
        // Hovered and too long: two copies (the second one a loop later), clipped to the 30 px box, redrawn every frame.
        let (ran, moving, texts) = paint(&mut input, 30.0, true);
        assert!(ran && moving);
        assert_eq!(texts.len(), 2);
        assert_eq!(texts[0], (10.0, [10.0, 9.0, 40.0, 33.0]));
        assert_eq!(texts[1].0, 10.0 + 49.0 + 28.0);
        // Time passes (2 s at 34 px/s = 68 px into the 77 px cycle): the text has moved left and loops.
        let key = 0x6d61_7271_5f71_7565u64;
        input.anim.insert(key, (2.0, std::time::Instant::now()));
        let (_, _, later) = paint(&mut input, 30.0, true);
        assert!(later[0].0 < -50.0, "moved left by ~68 px: {}", later[0].0);
        // Pointer leaves: the ticker state is dropped and the plain label returns on the next frame.
        assert_eq!(paint(&mut input, 30.0, false).0, false);
        assert!(!input.anim.contains_key(&key));
    }
}
