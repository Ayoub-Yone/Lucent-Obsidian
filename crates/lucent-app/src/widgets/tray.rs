//! Hidden icons (HiddenTrayButton.tsx) and USB Eject (UsbEjectWidget.tsx).
//!
//! Hidden icons: a chevron tile; its card is a grid of compact 28 px tiles of the notification-area apps (lucent-core
//! `tray_icons`, never the Windows tray itself). Click = Open, right click = Lucent's own Open / Settings / Quit menu,
//! hover = the app's name. An icon dragged out of the card onto the bar stays there, next to the chevron (`trayPins`);
//! dragged back onto the ^ or into the card, it is hidden again. Plugged USB drives are listed under the grid. Icons are
//! PNG data URLs, decoded into the dock's icon layers like app icons.

use lucent_core::win32::tray_icons::Action;
use lucent_render::Quad;
use serde_json::Value;

use super::data::{flag, num, text};
use super::format;
use super::ui::{RED, Ui, glyph, inside};
use super::{Act, Cx, DockWidget, Need, Span};
use crate::dock::{Button, Measure};
use crate::ui::drag;
use crate::ui::paint::Align;
use crate::ui::theme::{Size, with_alpha};

pub fn make(id: &str) -> Option<Box<dyn DockWidget>> {
    match id {
        "hidden-tray" => Some(Box::new(Tray::default())),
        "usb" => Some(Box::new(Usb::default())),
        _ => None,
    }
}

const COLUMNS: usize = 5;
const CELL: f32 = 28.0;
const GAP: f32 = 10.0;

/// The tile's width: the icon size + 10 px (`calc(var(--lb-icon) + 10px)`), the USB pill the same.
pub(super) fn chevron_width(size: &Size) -> f32 {
    size.icon + 10.0
}

#[derive(Default)]
struct Tray {
    /// The icon whose menu is open (its id).
    menu: Option<String>,
    /// A right-click on a pinned bar icon: its menu opens with the card.
    menu_next: Option<String>,
    /// Some icons are pinned to the bar: the tray list is needed while the card is closed too.
    has_pins: bool,
    /// Apps just quit: hidden from the grid until the list drops them (5 s at most), so the next one can be quit at once.
    quitting: Vec<(String, std::time::Instant)>,
    /// The pinned bar icon being dragged back toward the ^ or the card (its id).
    bar_drag: Option<String>,
    /// That drag opened the card as a place to drop it: it closes again when the icon stays on the bar.
    drag_opened: bool,
    /// The card's content height last frame (`r` is the card's maximum, far taller): dropping below it is outside.
    card_h: f32,
}

/// The tray ids pinned to the bar, in order. None on a left / right bar: its slim column has no room for them.
fn pin_ids<'a>(cx: &'a Cx) -> &'a [String] {
    if cx.settings.side() { &[] } else { &cx.settings.tray_pins }
}

/// Pinned tray icons that are running now, in the pinned order.
fn pinned<'a>(cx: &'a Cx) -> Vec<&'a Value> {
    let all: Vec<&Value> = cx.data.get("tray").as_array().into_iter().flatten().filter(|i| !flag(i, "isSelf")).collect();
    pin_ids(cx).iter().filter_map(|id| all.iter().copied().find(|i| text(i, "id") == id)).collect()
}

/// One pinned icon's slot on the bar.
fn pin_cell(size: &Size) -> f32 {
    (size.icon * 0.62).clamp(22.0, 34.0)
}

fn drives(cx: &Cx) -> Vec<Value> {
    cx.data.get("usb").as_array().cloned().unwrap_or_default()
}

/// One row per drive: name + letter, used space, Eject (`UsbDriveRows`). Returns the height used.
fn drive_rows(ui: &mut Ui, r: [f32; 4], y0: f32, list: &[Value]) -> f32 {
    let cx = ui.cx;
    let (text_c, faint, accent, track, card) = (cx.theme.text, cx.theme.faint, cx.theme.accent, cx.theme.track, cx.theme.card);
    let l = cx.lang;
    let mut y = y0;
    for d in list {
        let b = [r[0], y, r[2], 52.0];
        ui.quad(Quad::new(b[0], b[1], b[2], b[3], card).radius(8.0));
        ui.glyph(glyph::USB, 16.0, ui.at(b, 8.0, 16.0) + 8.0, y + 26.0, accent);
        let (free, total) = (num(d, "freeBytes").unwrap_or(0.0), num(d, "totalBytes").unwrap_or(0.0));
        let used = if total > 0.0 { 1.0 - free / total } else { 0.0 };
        let label = match text(d, "label") {
            "" => cx.t("usb.drive"),
            s => s,
        };
        let eject = cx.t("usb.eject");
        let bw = ui.measure(eject, 12.0, 600) + 20.0;
        let x = 8.0 + 16.0 + 10.0;
        let w = b[2] - x - bw - 16.0;
        ui.label(&format!("{label} ({})", text(d, "letter")), 12.5, 600, ui.at(b, x, w), w, y + 12.0, Align::Start, text_c);
        ui.progress([ui.at(b, x, w), y + 23.0, w, 4.0], used as f32, if used > 0.9 { RED } else { accent });
        let s = cx.tf("storage.freeOf", &[("free", &format::gb(l, free / 1024f64.powi(3))), ("total", &format::gb(l, total / 1024f64.powi(3)))]);
        ui.label_ltr(&s, 10.5, 400, ui.at(b, x, w), w, y + 39.0, if cx.rtl { Align::End } else { Align::Start }, faint);
        let eb = [ui.at(b, b[2] - 8.0 - bw, bw), y + 12.0, bw, 28.0];
        let hover = ui.hovered(eb);
        ui.quad(Quad::new(eb[0], eb[1], eb[2], eb[3], if hover { cx.theme.card_hover } else { track }).radius(8.0));
        ui.label(eject, 12.0, 600, eb[0], eb[2], eb[1] + 14.0, Align::Center, text_c);
        if ui.clicked(eb) {
            ui.act(Act::Eject(text(d, "id").to_string()));
        }
        y += 56.0;
    }
    y - y0
}

/// The last eject's answer: « safe to remove » or why not.
fn eject_status(ui: &mut Ui, r: [f32; 4], y: f32) -> f32 {
    let cx = ui.cx;
    let e = cx.data.get("usb:ejected");
    if e.is_null() {
        return 0.0;
    }
    let (msg, c) = match e.get("error").and_then(Value::as_str) {
        None => (cx.t("usb.safe").to_string(), cx.theme.muted),
        Some("Device is currently in use") => (cx.t("usb.inUse").to_string(), RED),
        Some(err) => (err.to_string(), RED),
    };
    ui.label(&msg, 11.5, 500, r[0], r[2], y + 8.0, Align::Start, c);
    18.0
}

impl DockWidget for Tray {
    fn width(&mut self, cx: &Cx, _m: &mut dyn Measure, _span: Span, size: &Size) -> f32 {
        chevron_width(size) + pinned(cx).len() as f32 * pin_cell(size)
    }

    fn tile(&mut self, ui: &mut Ui, r: [f32; 4], _span: Span) {
        // The release that ends a drag back from the bar is not also a click on the icon.
        let was_dragging = !ui.input.down && self.bar_drag.is_some();
        let mut close_card = false;
        if !ui.input.down {
            close_card = std::mem::take(&mut self.drag_opened) && ui.open;
            self.bar_drag = None;
        }
        let cx = ui.cx;
        self.has_pins = !pin_ids(cx).is_empty();
        let pins = pinned(cx);
        let chev_w = chevron_width(cx.size);
        let cell = pin_cell(cx.size);
        // ^ first (reading start), then the pinned icons, as Windows' own tray.
        let chev = [ui.at(r, 0.0, chev_w), r[1], chev_w, r[3]];
        if ui.card(chev, true) {
            self.menu_next = None;
            ui.toggle_flyout = true;
        }
        // ^ docked at the bottom (the card opens above).
        let muted = ui.t().muted;
        ui.glyph(glyph::UP, 13.0, chev[0] + chev[2] / 2.0, chev[1] + chev[3] / 2.0 - 1.0, muted);
        let hover_c = cx.theme.card_hover;
        let side = (cell - 6.0).min(r[3] - 8.0);
        let mut ghost: Option<&str> = None;
        for (i, icon) in pins.iter().enumerate() {
            let b = [ui.at(r, chev_w + i as f32 * cell, cell), r[1], cell, r[3]];
            let id = text(icon, "id");
            let png = icon.get("iconPng").and_then(Value::as_str);
            let inner = [b[0] + (cell - side) / 2.0, b[1] + (b[3] - side) / 2.0, side, side];
            // Pressed here and dragged: dropped on the ^, into the card or off the bar, it goes back to the hidden icons.
            if let Some((px, py, pb)) = ui.input.press_at
                && pb == Button::Left
                && inside(b, (px, py))
            {
                // The pointer is claimed at once: the dock never moves or pulls off the whole ^ widget with this drag.
                if ui.input.down {
                    ui.input.active = Some(ui.id(900 + i as u64));
                }
                let far = |x: f32, y: f32| (x - px).abs() + (y - py).abs() > drag::START_PX;
                if ui.input.down && far(ui.input.cursor.0, ui.input.cursor.1) {
                    ghost = Some(png.unwrap_or(""));
                    if self.bar_drag.as_deref() != Some(id) {
                        self.bar_drag = Some(id.to_string());
                    }
                    // The card opens as the place to drop it.
                    if !ui.open && !self.drag_opened {
                        self.drag_opened = true;
                        self.menu_next = None;
                        ui.toggle_flyout = true;
                    }
                    continue;
                }
                if let Some((rx, ry, rb)) = ui.input.release
                    && rb == Button::Left
                    && far(rx, ry)
                    && (inside(chev, (rx, ry)) || ry < r[1] - 4.0 || ry > r[1] + r[3] + 4.0)
                {
                    close_card = false;
                    ui.act(Act::TrayPin(id.to_string(), false));
                    continue;
                }
            }
            if ui.hovered(b) {
                ui.quad(Quad::new(inner[0] - 3.0, inner[1] - 3.0, side + 6.0, side + 6.0, hover_c).radius(7.0));
            }
            match png {
                Some(png) => ui.app_icon(png, inner),
                None => ui.glyph(glyph::LAYERS, 14.0, b[0] + cell / 2.0, b[1] + b[3] / 2.0, muted),
            }
            if !was_dragging && ui.clicked(b) {
                ui.act(Act::Tray(id.to_string(), Action::Open));
            } else if ui.clicked_with(b, Button::Right) {
                // Its menu (Open · Settings · Quit · Remove from the bar) shows in the card, opened for it if closed.
                if ui.open {
                    self.menu = Some(id.to_string());
                } else {
                    self.menu_next = Some(id.to_string());
                    ui.toggle_flyout = true;
                }
            }
        }
        // Dragging a bar icon: the ^ lights up as the place to drop it, the icon follows the pointer.
        if let Some(png) = ghost {
            let accent = cx.theme.accent;
            ui.quad(Quad::new(chev[0] + 2.0, chev[1] + 4.0, chev[2] - 4.0, chev[3] - 8.0, with_alpha(accent, 0.18)).radius(8.0).border(1.0, with_alpha(accent, 0.7)));
            let (x, y) = ui.input.cursor;
            let g = [x - side / 2.0, y - side / 2.0, side, side];
            ui.quad(Quad::new(g[0] - 3.0, g[1] - 3.0, side + 6.0, side + 6.0, hover_c).radius(7.0));
            if !png.is_empty() {
                ui.app_icon(png, g);
            }
            ui.wake_in(0.016);
        }
        // Dropped elsewhere on the bar: the icon stays pinned, and the card the drag opened closes again.
        if close_card {
            ui.toggle_flyout = true;
        }
    }

    fn flyout_width(&self, _cx: &Cx) -> Option<f32> {
        Some(COLUMNS as f32 * CELL + (COLUMNS as f32 - 1.0) * GAP + 2.0 * 16.0 + 24.0)
    }

    fn opened(&mut self, _acts: &mut Vec<Act>) {
        self.menu = self.menu_next.take();
    }

    fn flyout(&mut self, ui: &mut Ui, r: [f32; 4]) -> f32 {
        let cx = ui.cx;
        let (text_c, muted_c, hover_c) = (cx.theme.text, cx.theme.muted, cx.theme.card_hover);
        let tray = cx.data.get("tray");
        // shortcut: Lucent's own entry is left out (its Open / Quit belong to the Settings window, Step 3b).
        self.quitting.retain(|(_, at)| at.elapsed().as_secs() < 5);
        let quitting = &self.quitting;
        let all: Vec<&Value> =
            tray.as_array().into_iter().flatten().filter(|i| !flag(i, "isSelf") && !quitting.iter().any(|(q, _)| q == text(i, "id"))).collect();
        // Icons pinned to the bar leave the card, as in Windows' overflow.
        let can_pin = !cx.settings.side();
        let pins = pin_ids(cx);
        let icons: Vec<&Value> = all.iter().copied().filter(|i| !pins.iter().any(|p| p == text(i, "id"))).collect();
        let bar_icon = self.bar_drag.as_deref().and_then(|id| all.iter().copied().find(|i| text(i, "id") == id));
        let mut dragging: Option<&Value> = None;
        let mut y = r[1];
        if icons.is_empty() {
            let (msg, c) = if self.bar_drag.is_some() {
                (cx.t("tray.unpinFromBar"), cx.theme.accent)
            } else {
                (cx.t(if tray.is_null() { "tray.loading" } else { "tray.none" }), muted_c)
            };
            ui.label(msg, cx.size.small, 400, r[0], r[2], y + 10.0, Align::Center, c);
            y += 24.0;
        }
        let grid_w = COLUMNS as f32 * CELL + (COLUMNS as f32 - 1.0) * GAP;
        let gx = r[0] + (r[2] - grid_w) / 2.0;
        let mut tip: Option<([f32; 4], String)> = None;
        for (i, icon) in icons.iter().enumerate() {
            let (col, row) = (i % COLUMNS, i / COLUMNS);
            // Reading order: the first icon at the reading start.
            let col = if cx.rtl { COLUMNS - 1 - col } else { col };
            let b = [gx + col as f32 * (CELL + GAP), y + row as f32 * (CELL + GAP), CELL, CELL];
            let id = text(icon, "id").to_string();
            let hovered = ui.hovered(b);
            if hovered || self.menu.as_deref() == Some(&id) {
                ui.quad(Quad::new(b[0] - 3.0, b[1] - 3.0, b[2] + 6.0, b[3] + 6.0, hover_c).radius(8.0));
            }
            let inner = [b[0] + 3.0, b[1] + 3.0, CELL - 6.0, CELL - 6.0];
            match icon.get("iconPng").and_then(Value::as_str) {
                Some(png) => ui.app_icon(png, inner),
                None => ui.glyph(glyph::LAYERS, 15.0, b[0] + CELL / 2.0, b[1] + CELL / 2.0, muted_c),
            }
            if hovered {
                tip = Some((b, text(icon, "name").to_string()));
            }
            // Pressed here and dragged: dropped outside the card it goes onto the bar.
            if can_pin
                && let Some((px, py, pb)) = ui.input.press_at
                && pb == Button::Left
                && inside(b, (px, py))
            {
                let far = |x: f32, y: f32| (x - px).abs() + (y - py).abs() > drag::START_PX;
                if ui.input.down && far(ui.input.cursor.0, ui.input.cursor.1) {
                    dragging = Some(icon);
                }
                let card = [r[0] - 6.0, r[1] - 6.0, r[2] + 12.0, self.card_h + 12.0];
                if let Some((rx, ry, rb)) = ui.input.release
                    && rb == Button::Left
                    && far(rx, ry)
                    && !inside(card, (rx, ry))
                {
                    ui.act(Act::TrayPin(id, true));
                    self.menu = None;
                    continue;
                }
            }
            if ui.clicked(b) {
                self.menu = None;
                ui.act(Act::Tray(id.clone(), Action::Open));
                ui.close_flyout = true;
            } else if ui.clicked_with(b, Button::Right) {
                self.menu = if self.menu.as_deref() == Some(&id) { None } else { Some(id) };
            }
        }
        if !icons.is_empty() {
            y += icons.len().div_ceil(COLUMNS) as f32 * (CELL + GAP) - GAP;
        }
        if can_pin && !icons.is_empty() {
            y += 8.0;
            // Never cut the hint off: shrink it a little, and wrap it when a language is still too long.
            let (hint, hint_c) =
                if self.bar_drag.is_some() { (cx.t("tray.unpinFromBar"), cx.theme.accent) } else { (cx.t("tray.pinHint"), with_alpha(muted_c, 0.8)) };
            let room = (r[2] - 8.0).max(40.0);
            let mut size = 10.5;
            while size > 9.0 && ui.measure(hint, size, 400) > room {
                size -= 0.5;
            }
            if ui.measure(hint, size, 400) <= room {
                ui.label(hint, size, 400, r[0], r[2], y + 6.0, Align::Center, hint_c);
                y += 14.0;
            } else {
                y += ui.wrapped(hint, size, 400, r[0] + 4.0, room, y, 13.0, hint_c) + 2.0;
            }
        }
        // The app's own menu (Open · Settings · Quit · Show on / Remove from the bar), under the grid.
        if let Some(id) = self.menu.clone() {
            if let Some(icon) = all.iter().find(|i| text(i, "id") == id) {
                y += 10.0;
                ui.hairline(r[0], y, r[2]);
                y += 6.0;
                ui.label(text(icon, "name"), cx.size.small, 600, r[0] + 4.0, r[2] - 8.0, y + 10.0, Align::Start, text_c);
                y += 22.0;
                for (action, key, g, danger) in [(Action::Open, "tray.open", glyph::OPEN, false), (Action::Settings, "tray.settings", glyph::SETTINGS, false), (Action::Quit, "tray.quit", glyph::POWER, true)] {
                    let b = [r[0], y, r[2], 30.0];
                    let c = if danger { RED } else { text_c };
                    if ui.row(b) {
                        ui.act(Act::Tray(id.clone(), action));
                        self.menu = None;
                        if action == Action::Quit {
                            // The card stays open: several apps can be quit in a row.
                            self.quitting.push((id.clone(), std::time::Instant::now()));
                        } else {
                            ui.close_flyout = true;
                        }
                    }
                    ui.glyph(g, 13.0, ui.at(b, 10.0, 14.0) + 7.0, y + 15.0, with_alpha(c, 0.8));
                    ui.label(cx.t(key), cx.size.small, 500, ui.at(b, 32.0, b[2] - 40.0), b[2] - 40.0, y + 15.0, Align::Start, c);
                    y += 30.0;
                }
                if can_pin {
                    let is_pinned = pins.iter().any(|p| p == &id);
                    let b = [r[0], y, r[2], 30.0];
                    if ui.row(b) {
                        ui.act(Act::TrayPin(id.clone(), !is_pinned));
                        self.menu = None;
                    }
                    ui.glyph(glyph::PIN, 13.0, ui.at(b, 10.0, 14.0) + 7.0, y + 15.0, with_alpha(text_c, 0.8));
                    let label = cx.t(if is_pinned { "tray.unpinFromBar" } else { "tray.pinToBar" });
                    ui.label(label, cx.size.small, 500, ui.at(b, 32.0, b[2] - 40.0), b[2] - 40.0, y + 15.0, Align::Start, text_c);
                    y += 30.0;
                }
            } else {
                self.menu = None;
            }
        }
        let usb = drives(cx);
        if !usb.is_empty() {
            y += 12.0;
            ui.label(cx.t("widget.usb.name"), 11.0, 600, r[0], r[2], y + 6.0, Align::Start, muted_c);
            y += 16.0;
            y += drive_rows(ui, r, y, &usb);
            y += eject_status(ui, r, y);
        }
        // A bar icon dragged back: the card lights up as a place to drop it.
        if self.bar_drag.is_some() {
            let accent = cx.theme.accent;
            ui.quad(Quad::new(r[0] - 8.0, r[1] - 8.0, r[2] + 16.0, (y - r[1]) + 16.0, with_alpha(accent, 0.06)).radius(12.0).border(1.0, with_alpha(accent, 0.55)));
        }
        // The icon being dragged follows the pointer, out of the card or back into it from the bar.
        if let Some(icon) = dragging.or(bar_icon) {
            let (x, yy) = ui.input.cursor;
            let side = CELL - 6.0;
            let g = [x - side / 2.0, yy - side / 2.0, side, side];
            ui.quad(Quad::new(g[0] - 4.0, g[1] - 4.0, side + 8.0, side + 8.0, hover_c).radius(8.0));
            if let Some(png) = icon.get("iconPng").and_then(Value::as_str) {
                ui.app_icon(png, g);
            }
            ui.wake_in(0.016);
        }
        // Hover name, over the grid (drawn last; not while an icon is dragged).
        if let Some((b, name)) = tip.filter(|(_, n)| !n.is_empty() && dragging.is_none() && self.bar_drag.is_none()) {
            let small = cx.size.small;
            let w = (ui.measure(&name, small, 500) + 16.0).min(r[2]);
            let x = (b[0] + b[2] / 2.0 - w / 2.0).clamp(r[0], r[0] + r[2] - w);
            let ty = b[1] - small - 12.0;
            let menu = cx.theme.menu;
            ui.quad(Quad::new(x, ty, w, small + 9.0, [menu[0], menu[1], menu[2], 0.97]).radius(6.0).border(1.0, cx.theme.border));
            ui.label(&name, small, 500, x + 8.0, w - 16.0, ty + (small + 9.0) / 2.0, Align::Center, text_c);
        }
        self.card_h = y - r[1];
        y - r[1]
    }

    fn needs(&self, open: bool) -> Vec<Need> {
        if open {
            vec![Need::Tray, Need::Usb]
        } else if self.has_pins {
            // Closed, only the pinned icons on the bar want the list: a slower read (each one walks the tray).
            vec![Need::TrayPins]
        } else {
            Vec::new()
        }
    }
}

#[derive(Default)]
struct Usb;

impl DockWidget for Usb {
    fn width(&mut self, _cx: &Cx, _m: &mut dyn Measure, _span: Span, size: &Size) -> f32 {
        chevron_width(size) + 4.0
    }

    fn tile(&mut self, ui: &mut Ui, r: [f32; 4], _span: Span) {
        let cx = ui.cx;
        let count = drives(cx).len();
        if ui.card(r, true) {
            ui.toggle_flyout = true;
        }
        let c = if count > 0 { cx.theme.text } else { cx.theme.muted };
        ui.glyph(glyph::USB, 17.0, r[0] + r[2] / 2.0, r[1] + r[3] / 2.0, c);
        if count > 0 {
            // Count badge at the top end corner.
            let n = count.to_string();
            let w = (ui.measure(&n, 9.5, 700) + 8.0).max(15.0);
            let x = ui.at(r, r[2] - 4.0 - w, w);
            let accent = cx.theme.accent;
            ui.quad(Quad::new(x, r[1] + 4.0, w, 15.0, accent).radius(7.5));
            ui.label_ltr(&n, 9.5, 700, x, w, r[1] + 11.5, Align::Center, [1.0; 4]);
        }
    }

    fn flyout_width(&self, _cx: &Cx) -> Option<f32> {
        Some(300.0)
    }

    fn flyout(&mut self, ui: &mut Ui, r: [f32; 4]) -> f32 {
        let cx = ui.cx;
        let (text_c, muted_c) = (cx.theme.text, cx.theme.muted);
        let mut y = r[1];
        ui.label(cx.t("widget.usb.name"), cx.size.font, 600, r[0], r[2], y + 9.0, Align::Start, text_c);
        y += 26.0;
        let usb = cx.data.get("usb");
        let list = drives(cx);
        if usb.is_null() || list.is_empty() {
            ui.label(cx.t(if usb.is_null() { "common.loading" } else { "usb.none" }), 12.0, 400, r[0], r[2], y + 18.0, Align::Center, muted_c);
            y += 40.0;
        } else {
            y += drive_rows(ui, r, y, &list);
        }
        y += eject_status(ui, r, y);
        y - r[1]
    }

    fn needs(&self, _open: bool) -> Vec<Need> {
        vec![Need::Usb]
    }
}
