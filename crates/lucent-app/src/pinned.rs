//! Pinned widgets: a dock widget pulled off the bar and dropped anywhere on screen keeps living there, in a glass card
//! of its tile size, above every window. Dragged anywhere on the card (past 5 px, so its own clicks still work), a
//! right-click puts it back on the dock. Kept in `kv.pinned_widgets`. The media widget floats as the LiveIsland instead.
//!
//! Dynamic notch (« Encoche dynamique »): a card let go in the top-centre of a screen (or the setting) becomes a black
//! notch hanging from the top edge, centred; it grows under the cursor (the media widget opens its large player).
//! Its top corners sit above the screen so only the bottom ones show. Dragged away it is a normal card again.
//!
//! Desktop widgets (`desk`, the « Widgets du bureau » menu): a large card showing the widget's flyout view (the photo
//! frame: its picture), kept at the bottom of the window stack, so it shows on the desktop and under every app.

use std::time::{Duration, Instant};

use lucent_core::i18n::Lang;
use lucent_render::Gpu;
use serde_json::{Value, json};
use windows::Win32::Foundation::{POINT, RECT};
use winit::event::{ElementState, MouseButton, WindowEvent};
use winit::event_loop::ActiveEventLoop;
use winit::window::WindowLevel;

use crate::panel::{Frame, Panel, Style};
use crate::ui::theme::Size;
use crate::widgets::{self, DockWidget, Item, Need};
use crate::widgets::data::Data;

pub const KV: &str = "pinned_widgets";
/// Pointer travel (CSS px) before a press on the card becomes a move.
const MOVE_PX: f32 = 5.0;

#[derive(Clone, Debug, PartialEq)]
pub struct Saved {
    pub item: Item,
    /// Card top-left, screen px.
    pub pos: (i32, i32),
    /// Hangs as the dynamic notch from the top of the screen holding `pos`.
    pub notch: bool,
    /// A desktop widget: the large view, under every app.
    pub desk: bool,
    /// The pin on the card: it stays over every other app instead of under them.
    pub on_top: bool,
}

/// The widgets the desktop menu offers, in its order.
pub const DESK: &[&str] = &["weather", "calendar", "clock", "media", "media-frame", "prayer", "todos", "notes"];
/// Inner margin of a desktop card around the flyout view, CSS px.
const DESK_PAD: f32 = 14.0;
/// The photo card (the Image widget's picture), CSS px.
const DESK_PHOTO: (f32, f32) = (240.0, 240.0);

pub fn parse(raw: &str) -> Vec<Saved> {
    let Ok(Value::Array(list)) = serde_json::from_str::<Value>(raw) else { return Vec::new() };
    list.iter()
        .filter_map(|v| {
            let pos = (v.get("x")?.as_i64()? as i32, v.get("y")?.as_i64()? as i32);
            // The item goes through the layout sanitizer (unknown widgets, bad spans dropped).
            let item = widgets::layout(Some(&v.get("item")?.to_string()), &[]).into_iter().next()?;
            Some(Saved {
                item,
                pos,
                notch: v.get("notch").and_then(Value::as_bool).unwrap_or(false),
                desk: v.get("desk").and_then(Value::as_bool).unwrap_or(false),
                on_top: v.get("on_top").and_then(Value::as_bool).unwrap_or(false),
            })
        })
        .collect()
}

pub fn to_json(list: &[Saved]) -> String {
    let v: Vec<Value> = list
        .iter()
        .map(|s| {
            let item: Value = serde_json::from_str(&widgets::layout_json(std::slice::from_ref(&s.item))).unwrap_or(Value::Null);
            json!({ "x": s.pos.0, "y": s.pos.1, "on_top": s.on_top, "item": item, "notch": s.notch, "desk": s.desk })
        })
        .collect();
    Value::Array(v).to_string()
}

/// Card size for `item` at the dock's `size`, CSS px.
pub fn card(item: &Item, size: &Size) -> (f32, f32) {
    (widgets::span_width(size, item.span), widgets::tile_height(size))
}

/// The instance of the media card the setting puts in the notch (not from the dock: closing it drops it).
pub const NOTCH_MEDIA: &str = "notch-media";
/// How far above the screen the notch card starts, CSS px: its top corners stay off screen.
const TUCK: f32 = 20.0;
/// What the notch grows by under the cursor (widgets other than media), CSS px.
const GROW: (f32, f32) = (18.0, 8.0);

/// A card centred at `c` (screen px) on monitor `mon` lies in the notch zone: the middle third, top 140 px.
pub fn in_notch_zone(c: (i32, i32), mon: RECT, scale: f64) -> bool {
    let w = mon.right - mon.left;
    (c.0 - (mon.left + w / 2)).abs() <= w / 6 && c.1 - mon.top <= (140.0 * scale) as i32
}

/// The whole monitor holding `p` (nearest one).
pub fn monitor_at(p: (i32, i32)) -> RECT {
    use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONEAREST, MonitorFromPoint};
    let m = unsafe { MonitorFromPoint(POINT { x: p.0, y: p.1 }, MONITOR_DEFAULTTONEAREST) };
    crate::overlay::areas(m).map(|(_, full)| full).unwrap_or(RECT { left: 0, top: 0, right: 1920, bottom: 1080 })
}

/// The notch card's top-left (screen px) for a card `w` CSS px wide on `mon`.
fn notch_pos(mon: RECT, w: f32, scale: f64) -> (i32, i32) {
    let w = (w as f64 * scale).round() as i32;
    ((mon.left + mon.right - w) / 2, mon.top - (TUCK as f64 * scale).round() as i32)
}

pub enum Out {
    None,
    /// Moved: save soon.
    Moved,
    /// Back to the dock.
    Close,
}

/// The media player's large card, CSS px.
const BIG: (f32, f32) = (340.0, 150.0);
/// The tallest a widget's card grows, CSS px (a settings page in a flyout scrolls instead).
const CARD_MAX_H: f32 = 720.0;
/// The strip at the card's foot that holds the fold handle: room of its own, so it never lies over the widget's text.
const HANDLE: f32 = 20.0;

/// Where the card sits: under every window, in the ordinary band (while it is being carried), or over everything
/// (its pin is on, or it hangs over the bar to show the button it is becoming). A desktop card is left to
/// `overlay::keep_on_desktop`, which knows that `HWND_BOTTOM` is under the wallpaper itself.
#[derive(Clone, Copy, PartialEq)]
enum Z {
    Bottom,
    TopBand,
    Topmost,
}

pub struct Pinned {
    pub panel: Panel,
    pub item: Item,
    widget: Box<dyn DockWidget>,
    press: Option<(f32, f32)>,
    pub save_at: Option<Instant>,
    /// Its content changes then with no event (a clock), redraw.
    pub wake: Option<Instant>,
    /// The playing cover painted behind the card (solid themes under « Ambiance Musique »).
    pub cover: Option<String>,
    /// The media player's large card (a click switches).
    big: bool,
    pub notch: bool,
    pub desk: bool,
    /// Notch: under the cursor, and how far it grew toward that (0..1), last step time.
    hover: bool,
    grow: f32,
    step_at: Instant,
    /// The notch's resting card, CSS px (without the tuck).
    rest: (f32, f32),
    /// The last glass state written to the trace log: only changes are logged, this runs every frame.
    pub trace: String,
    /// The card is held over the bar: it shows the button it is about to become, at the cursor.
    pub over_bar: bool,
    /// Frames spent asking the window to take its card's size (it can miss the first ask, see `Panel::enforce`).
    fits: u8,
    /// The card shows the widget's own panel — what its flyout shows on the bar — instead of its tile. The chevron in
    /// its corner folds it back to the tile and back.
    card_panel: bool,
    /// The pin in the card's foot: over every other app instead of under them. Kept across restarts.
    pub on_top: bool,
    /// The pin was clicked this frame.
    pub pin_click: bool,
    /// The chevron at the foot was clicked this frame: the card goes back onto the bar.
    pub back: bool,
    /// Pulled off the bar: where the cursor holds the card (cursor minus top-left), until the button comes up.
    pub carry: Option<(i32, i32)>,
    /// Where the window was last put; `None` until the first frame decides.
    z: Option<Z>,
}

impl Pinned {
    /// Fit the card to its content before it is seen. A card that grows after it is on screen flickers, and when a
    /// drag ends between the two frames it stays cut: it is born at the size of the panel it shows.
    pub fn fit(&mut self, style: &Style, data: &Data) {
        // A desktop card measures itself around its flyout as it draws (`draw_desk`); the notch sizes itself.
        if self.item.widget == "media" || self.desk || self.notch {
            return;
        }
        let pad = crate::widgets::FLYOUT_PAD;
        let Pinned { panel, widget, item, .. } = self;
        let (w, h) = panel.measure(style, data, |cx, ui| {
            let w = widget.flyout_width(cx).unwrap_or(260.0).min(520.0);
            let used = widget.flyout(ui, [12.0 + pad, 12.0 + pad, (w - 2.0 * pad).max(80.0), (CARD_MAX_H - 2.0 * pad - HANDLE).max(80.0)]);
            (w, (used + 2.0 * pad + HANDLE).clamp(60.0, CARD_MAX_H))
        });
        let _ = item;
        if (panel.card.0 - w).abs() <= 1.0 && (panel.card.1 - h).abs() <= 1.0 {
            return;
        }
        // Hidden while it moves: nothing of the tile size is ever on screen.
        panel.hide();
        panel.resize((w, h));
        panel.radius = 18.0;
        panel.show();
    }

    pub fn new(event_loop: &ActiveEventLoop, gpus: &mut Vec<Gpu>, saved: &Saved, size: &Size, lang: Lang, exclude: bool) -> Result<Pinned, String> {
        let widget = widgets::make(&saved.item.widget).ok_or_else(|| format!("unknown widget {}", saved.item.widget))?;
        let c = if !saved.desk {
            card(&saved.item, size)
        } else if saved.item.widget == "media-frame" {
            DESK_PHOTO
        } else {
            // Measured on the first frame (the flyout says its height).
            (320.0, 200.0)
        };
        let mut panel = Panel::new(event_loop, gpus, saved.pos, c, (c.1 * 0.36).round(), lang, "LucentObsidianPinned", exclude)?;
        panel.instance = saved.item.instance.clone();
        // The music widget pulled off the bar stays over every other app, and so do the notch and a pinned card.
        let floats = !saved.desk && (saved.item.widget == "media" || saved.notch || saved.on_top);
        crate::overlay::keep_on_top(panel.hwnd, floats);
        if saved.desk {
            panel.radius = 22.0;
        } else if !floats && saved.item.widget != "media" {
            // A card is under every other window unless its pin was left on; the media player floats over everything.
            panel.set_level(WindowLevel::Normal);
            panel.set_bottom(true);
        }
        let panel_mode = saved.item.widget != "media";
        let mut p = Pinned {
            panel,
            item: saved.item.clone(),
            widget,
            press: None,
            save_at: None,
            wake: None,
            cover: None,
            big: false,
            notch: false,
            desk: saved.desk,
            hover: false,
            grow: 0.0,
            step_at: Instant::now(),
            rest: (0.0, 0.0),
            trace: String::new(),
            over_bar: false,
            fits: 0,
            card_panel: panel_mode,
            on_top: floats,
            pin_click: false,
            back: false,
            carry: None,
            z: None,
        };
        if saved.notch {
            p.set_notch(true, size);
        }
        // The desktop widgets menu, dragged out of the bar, lives on the desktop with its cards.
        let on_desk = p.desk || p.item.widget == "desk-widgets";
        if on_desk {
            // Before show: winit rewrites the styles from its own flags (no WS_VISIBLE, it never showed the window), and
            // AlwaysOnTop, how a panel is made, would come back with any later rewrite.
            p.panel.window.set_window_level(WindowLevel::Normal);
        }
        p.panel.show();
        if on_desk {
            crate::overlay::keep_on_desktop(p.panel.hwnd, true);
        }
        Ok(p)
    }

    pub fn saved(&self) -> Saved {
        Saved { item: self.item.clone(), pos: self.panel.pos, notch: self.notch, desk: self.desk, on_top: self.on_top }
    }

    /// Hang it as the notch (snapped to the top centre of its screen) or make it a normal card again.
    pub fn set_notch(&mut self, on: bool, size: &Size) {
        if on == self.notch {
            return;
        }
        self.notch = on;
        self.hover = false;
        self.grow = 0.0;
        self.big = false;
        // The notch is topmost whatever the pin says; pulled out it is a plain card again.
        self.on_top = on || self.item.widget == "media";
        crate::overlay::keep_on_top(self.panel.hwnd, self.on_top);
        self.z = None;
        let c = card(&self.item, size);
        if on {
            self.layout_notch(size);
        } else {
            self.release_notch(c);
        }
    }

    /// Back to a normal card `c` CSS px, under where the notch showed.
    fn release_notch(&mut self, c: (f32, f32)) {
        let s = self.panel.scale;
        let x = self.panel.card_rect()[0] - crate::dock::PAD;
        let pos = (self.panel.pos.0 + (x as f64 * s).round() as i32, self.panel.pos.1 + (TUCK as f64 * s).round() as i32);
        self.panel.set_view(None);
        self.panel.radius = (c.1 * 0.36).round();
        self.panel.card = c;
        self.panel.place(pos);
    }

    /// The notch: a window of its open size hung at the top centre of its screen (placed only when that changes), and
    /// inside it the shape for the current growth, centred.
    fn layout_notch(&mut self, size: &Size) {
        let rest = card(&self.item, size);
        self.rest = rest;
        let open = if self.item.widget == "media" { BIG } else { (rest.0 + GROW.0, rest.1 + GROW.1) };
        let win = (open.0, open.1 + TUCK);
        let radius = (rest.1 * 0.5).min(TUCK).round();
        let s = self.panel.scale;
        let centre = (self.panel.pos.0 + (self.panel.card.0 as f64 * s / 2.0) as i32, self.panel.pos.1 + (TUCK as f64 * s) as i32 + 1);
        let pos = notch_pos(monitor_at(centre), win.0, s);
        if win != self.panel.card || pos != self.panel.pos || radius != self.panel.radius {
            self.panel.card = win;
            self.panel.radius = radius;
            self.panel.place(pos);
        }
        let g = self.grow;
        let (w, h) = ((rest.0 + (open.0 - rest.0) * g).round(), (rest.1 + (open.1 - rest.1) * g).round() + TUCK);
        self.panel.set_view(Some([((win.0 - w) / 2.0).round(), 0.0, w, h]));
    }

    /// Keeps the card where it belongs: over every window while its pin is on or while it hangs over the bar (the
    /// button it becomes has to be seen, and the bar is topmost), in the ordinary band while it is carried, and under
    /// every other window at rest — a card left in the ordinary band showed between two apps while they were switched.
    fn apply_z(&mut self) {
        use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON};
        // A desktop card's place is `overlay::keep_on_desktop`'s: `HWND_BOTTOM` is under the wallpaper, not under the
        // apps, and would hide it altogether.
        if self.desk {
            return;
        }
        let held = unsafe { GetAsyncKeyState(VK_LBUTTON.0 as i32) } as u16 & 0x8000 != 0;
        let want = if self.on_top || self.over_bar {
            Z::Topmost
        } else if held || self.press.is_some() {
            Z::TopBand
        } else {
            Z::Bottom
        };
        if self.z == Some(want) {
            return;
        }
        self.z = Some(want);
        match want {
            Z::Topmost => crate::overlay::set_topmost(self.panel.hwnd, true),
            Z::TopBand => {
                crate::overlay::set_topmost(self.panel.hwnd, false);
                crate::overlay::to_top_band(self.panel.hwnd);
            }
            Z::Bottom => {
                crate::overlay::set_topmost(self.panel.hwnd, false);
                crate::overlay::to_bottom(self.panel.hwnd);
            }
        }
    }

    pub fn needs(&self) -> Vec<Need> {
        // The card shows what the widget's flyout shows (a desktop card is that view), so it reads what the flyout
        // reads: with the tile's needs alone a card restored at startup sat on "loading" until the widget went back on
        // the bar and out again.
        self.widget.needs(true)
    }

    pub fn event(&mut self, event: &WindowEvent) -> Out {
        match event {
            WindowEvent::Moved(p) => {
                self.panel.moved((p.x, p.y));
                self.save_at = Some(Instant::now() + Duration::from_millis(80));
                return Out::Moved;
            }
            WindowEvent::MouseInput { state: ElementState::Pressed, button: MouseButton::Right, .. } => {
                crate::trace(format!("trace: card {}: right click", self.item.widget));
                return Out::Close;
            }
            WindowEvent::MouseInput { state, button: MouseButton::Left, .. } => {
                crate::trace(format!("trace: card {}: {}", self.item.widget, if *state == ElementState::Pressed { "press" } else { "release" }));
                self.press = (*state == ElementState::Pressed).then_some(self.panel.input.cursor);
            }
            WindowEvent::CursorMoved { .. } => {
                self.panel.window_event(event, None);
                self.hover = true;
                if let Some(at) = self.press.filter(|_| self.carry.is_none()) {
                    let c = self.panel.input.cursor;
                    if self.panel.input.active.is_none() && (c.0 - at.0).hypot(c.1 - at.1) > MOVE_PX {
                        // Windows' move loop eats the release: the widget never sees this press as a click.
                        self.press = None;
                        self.panel.input.down = false;
                        self.panel.input.press_at = None;
                        self.panel.input.press = None;
                        // Carried by hand, not by Windows' move loop. The loop keeps the window at the size it had when
                        // it started and puts that size back when the button comes up: a notch un-notched while it was
                        // carried came back at the notch's size, its card left cut, and a card that grew mid-drag came
                        // back cut too. The loop also snaps a window dragged to a screen edge (a half-screen layout)
                        // that the card was never drawn for. `about_to_wait` moves the card with the cursor instead and
                        // lets it go where the button comes up — the way a card pulled off the bar is carried.
                        if let Some((cx, cy)) = crate::overlay::cursor() {
                            self.carry = Some((cx - self.panel.pos.0, cy - self.panel.pos.1));
                        }
                        if self.notch {
                            self.unnotch_keeping_size();
                        }
                        crate::overlay::to_top_band(self.panel.hwnd);
                        self.z = None;
                        self.apply_z();
                        self.panel.redraw();
                        return Out::None;
                    }
                }
                self.panel.redraw();
                return Out::None;
            }
            WindowEvent::CursorLeft { .. } => self.hover = false,
            _ => {}
        }
        if self.panel.window_event(event, None) {
            self.panel.redraw();
        }
        Out::None
    }

    /// The notch picked up: a normal card from here on, its window left at the size it has — the next frame sizes it
    /// to its card. It is not shrunk to the tile's size here: that is a second jump under the cursor, and the card is
    /// about to be sized by its own content anyway.
    fn unnotch_keeping_size(&mut self) {
        self.notch = false;
        self.hover = false;
        self.grow = 0.0;
        self.big = false;
        self.on_top = self.item.widget == "media";
        crate::overlay::keep_on_top(self.panel.hwnd, self.on_top);
        self.z = None;
        self.panel.set_view(None);
    }

    pub fn draw(&mut self, style: &Style, data: &Data) -> Frame {
        // The notch eases toward its hover size (~180 ms), snaps with reduced motion.
        let mut easing = false;
        if self.notch {
            let now = Instant::now();
            let dt = now.duration_since(self.step_at).as_secs_f32().min(0.05);
            self.step_at = now;
            let target = if self.hover { 1.0 } else { 0.0 };
            self.grow = if crate::motion::reduced() { target } else { self.grow + (target - self.grow) * (1.0 - (-dt * 18.0).exp()) };
            if (self.grow - target).abs() < 0.01 {
                self.grow = target;
            }
            easing = self.grow != target;
            self.big = self.item.widget == "media" && self.grow > 0.6;
            self.layout_notch(style.size);
        }
        if self.desk {
            return self.draw_desk(style, data);
        }
        let tuck = if self.notch { TUCK } else { 0.0 };
        let (widget, span) = (&mut self.widget, self.item.span);
        // « Ambiance Musique » on a solid theme: the card shows the blurred cover, like the bar behind its tiles.
        let cover = self.cover.clone();
        let radius = self.panel.radius;
        let big = self.big;
        let mut toggle = false;
        // The panel the card should be: the widget's flyout content and the room it took, to size the window to it.
        let mut want: Option<(f32, f32)> = None;
        let mut fold = false;
        let mut pin_click = false;
        let on_top = self.on_top;
        // The notch shows its tile: its top TUCK px are above the screen, so there is no room for the foot strip.
        let panel_mode = self.card_panel && self.item.widget != "media" && tuck == 0.0;
        // Carried over the bar the card is already the button it will become: the tile, at the cursor.
        let ghost = self.over_bar && self.item.widget != "media" && tuck == 0.0;
        let cursor = self.panel.input.cursor;
        let id_base = self.item.instance.bytes().map(u64::from).sum::<u64>() * 1_000_003;
        let item = self.item.clone();
        let mut ghost_at: Option<[f32; 4]> = None;
        let mut frame = self.panel.draw(style, data, |ui, r| {
            if let Some(c) = cover.as_deref() {
                if tuck > 0.0 {
                    // Cropped, never stretched, and blurred deeper than the floating cards.
                    ui.picture_blurred_cropped(&crate::island::cover_key(c), c, r, radius, 6.0);
                    // A dark veil keeps the white type readable over a bright cover.
                    ui.quad(lucent_render::Quad::new(r[0], r[1], r[2], r[3], [0.0, 0.0, 0.0, 0.38]).radius(radius));
                } else {
                    ui.picture_blurred(&crate::island::cover_key(c), c, r, radius, 4.0);
                }
            }
            // The notch's top TUCK px are above the screen.
            let r = [r[0], r[1] + tuck, r[2], r[3] - tuck];
            // Its blurred cover is the background: the media tile paints no sharp copy over it.
            ui.backdrop_cover = tuck > 0.0 && cover.is_some();
            if ghost {
                let (tw, th) = card(&item, &style.size);
                let at = [
                    (cursor.0 - tw / 2.0).clamp(r[0], (r[0] + r[2] - tw).max(r[0])),
                    (cursor.1 - th / 2.0).clamp(r[1], (r[1] + r[3] - th).max(r[1])),
                    tw,
                    th,
                ];
                widget.tile(ui, at, span);
                ghost_at = Some(at);
            } else if panel_mode {
                // The widget's own panel, as its flyout draws it on the bar: room, content, and the height it used.
                let w = widget.flyout_width(ui.cx).unwrap_or(r[2]);
                let pad = crate::widgets::FLYOUT_PAD;
                ui.id_base = id_base;
                ui.open = true;
                let used = widget.flyout(ui, [r[0] + pad, r[1] + pad, (w - 2.0 * pad).max(80.0), (CARD_MAX_H - 2.0 * pad - HANDLE).max(80.0)]);
                want = Some((w, (used + 2.0 * pad + HANDLE).clamp(60.0, CARD_MAX_H)));
                // The handle sits in its own strip at the foot, centred, over the card's background — never over the
                // widget's own text.
                let hx = r[0] + (r[2] - 40.0) / 2.0;
                if ui.icon_button([hx, r[1] + r[3] - HANDLE, 40.0, HANDLE], crate::widgets::ui::glyph::DOWN, 8.0, ui.cx.theme.muted, None) {
                    fold = true;
                }
                // The pin, at the right of the same strip: over every other app, or out of the way under them.
                let pin_glyph = if on_top { crate::widgets::ui::glyph::UNPIN } else { crate::widgets::ui::glyph::PIN };
                let pin_tint = if on_top { ui.cx.theme.accent } else { ui.cx.theme.muted };
                if ui.icon_button([r[0] + r[2] - 44.0, r[1] + r[3] - HANDLE, 36.0, HANDLE], pin_glyph, 8.0, pin_tint, None) {
                    pin_click = true;
                }
            } else if !(big && widget.expanded(ui, r)) {
                widget.tile(ui, r, span);
            }
            toggle = std::mem::take(&mut ui.toggle_flyout);
        });
        // Only the button is there while the card hangs over the bar; the whole card comes back when it leaves.
        if ghost {
            self.panel.clip_to(ghost_at);
        } else {
            self.panel.clip_to(None);
        }
        self.back = fold;
        if let Some((w, h)) = want {
            if (self.panel.card.0 - w).abs() > 1.0 || (self.panel.card.1 - h).abs() > 1.0 {
                crate::trace(format!(
                    "trace: card {}: wants {w}x{h}, was {}x{} (cap {CARD_MAX_H})",
                    self.item.widget, self.panel.card.0, self.panel.card.1
                ));
                self.panel.resize((w, h));
                self.panel.radius = 18.0;
                self.panel.redraw();
            }
            // A card fitted in the frame it was born in can miss its size; a few frames of asking are enough.
            if self.fits < 60 && self.panel.enforce() {
                self.fits += 1;
                self.panel.redraw();
            }
        }
        self.pin_click = pin_click;
        if pin_click {
            self.on_top = !self.on_top;
            // The keeper re-raises a pinned card on every foreground change; unpinned ones are dropped from it.
            crate::overlay::keep_on_top(self.panel.hwnd, self.on_top);
            self.z = None;
            self.panel.redraw();
        }
        self.apply_z();
        // The notch heals over a few frames: keep drawing while it eases.
        frame.moving |= easing;
        // A click on the media card switches between the bar tile and the large player.
        if toggle && self.item.widget != "media" && !self.card_panel {
            // Folded to its tile: a click on it opens the card again.
            self.card_panel = true;
            self.fits = 0;
            self.panel.redraw();
        } else if toggle && self.item.widget == "media" && !self.notch {
            self.big = !self.big;
            let c = if self.big { (BIG.0, BIG.1) } else { card(&self.item, &style.size) };
            self.panel.radius = if self.big { 22.0 } else { (c.1 * 0.36).round() };
            self.panel.resize(c);
            self.panel.redraw();
        }
        frame
    }

    /// A desktop card: the widget's flyout view (the photo frame: its picture), the card sized to what it drew.
    fn draw_desk(&mut self, style: &Style, data: &Data) -> Frame {
        let widget = &mut self.widget;
        let photo = self.item.widget == "media-frame";
        let cover = self.cover.clone();
        let radius = self.panel.radius;
        let mut want = None;
        let frame = self.panel.draw(style, data, |ui, r| {
            if let Some(c) = cover.as_deref() {
                ui.picture_blurred(&crate::island::cover_key(c), c, r, radius, 4.0);
            }
            if photo {
                widget.tile(ui, r, crate::widgets::Span::Two);
            } else {
                let w = widget.flyout_width(ui.cx).unwrap_or(320.0);
                let h = widget.flyout(ui, [r[0] + DESK_PAD, r[1] + DESK_PAD, r[2] - 2.0 * DESK_PAD, 2000.0]);
                want = Some((w + 2.0 * DESK_PAD, (h + 2.0 * DESK_PAD).max(64.0).round()));
            }
            // No flyout to open or close here.
            ui.toggle_flyout = false;
            ui.close_flyout = false;
        });
        if let Some(c) = want.filter(|c| (c.0 - self.panel.card.0).abs() > 0.5 || (c.1 - self.panel.card.1).abs() > 0.5) {
            self.panel.resize(c);
            self.panel.redraw();
        }
        frame
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::widgets::Span;

    #[test]
    fn the_saved_list_round_trips_and_drops_unknown_widgets() {
        let list = vec![
            Saved { item: Item { instance: "cpu-1".into(), widget: "cpu".into(), span: Span::One }, pos: (-300, 40), notch: false, desk: false, on_top: true },
            Saved { item: Item { instance: "clock-1".into(), widget: "clock".into(), span: Span::One }, pos: (900, 0), notch: true, desk: false, on_top: false },
            Saved { item: Item { instance: "desk-weather".into(), widget: "weather".into(), span: Span::Two }, pos: (40, 60), notch: false, desk: true, on_top: false },
        ];
        assert_eq!(parse(&to_json(&list)), list);
        assert!(parse(r#"[{"x":1,"y":2,"item":[{"instanceId":"a","widgetId":"nope","span":"1x1"}]}]"#).is_empty());
        assert!(parse("garbage").is_empty());
        // Saved before the pin or the notch existed: a plain card.
        let old = parse(r#"[{"x":1,"y":2,"item":[{"instanceId":"cpu-1","widgetId":"cpu","span":"1x1"}]}]"#);
        assert!(!old[0].notch && !old[0].desk && !old[0].on_top);
    }

    #[test]
    fn the_notch_zone_is_the_top_middle_third() {
        let mon = RECT { left: 1920, top: 0, right: 3840, bottom: 1080 };
        assert!(in_notch_zone((2880, 30), mon, 1.0));
        assert!(in_notch_zone((2880 + 300, 130), mon, 1.0));
        assert!(!in_notch_zone((2880 + 400, 30), mon, 1.0));
        assert!(!in_notch_zone((2880, 200), mon, 1.0));
        assert_eq!(notch_pos(mon, 200.0, 1.5), (2880 - 150, -30));
    }
}
