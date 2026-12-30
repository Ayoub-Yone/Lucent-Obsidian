//! Hidden icons (HiddenTrayButton.tsx) and USB Eject (UsbEjectWidget.tsx).
//!
//! Hidden icons: a chevron tile; its card is a grid of compact tiles of the notification-area apps (lucent-core
//! `tray_icons`, never the Windows tray itself). Click = Open, right click = the app's own menu, in the app's own
//! style (the same one Windows shows for a kept icon; Shift + right click gets Lucent's own Open / Settings / Quit
//! menu), hover = the app's name. Icons kept on the bar (`tray_pinned`) sit before the chevron
//! and answer like on Windows' taskbar: click, double click, the app's own right-click menu. An icon is what the app
//! shows now (`tray:icon:<id>`). Plugged USB drives are listed under the grid. Icons are PNG data URLs, decoded into the
//! dock's icon layers like app icons.

use std::collections::HashMap;

use lucent_core::storage::settings::Settings;
use lucent_core::win32::tray_icons::Action;
use lucent_render::Quad;
use serde_json::Value;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_SHIFT};

use super::data::{flag, num, text};
use super::format;
use super::ui::{RED, Ui, glyph};
use super::{Act, Cx, DockWidget, Need, Span};
use crate::dock::{Button, Measure};
use crate::ui::paint::Align;
use crate::ui::theme::Size;

pub fn make(id: &str) -> Option<Box<dyn DockWidget>> {
    match id {
        "hidden-tray" => Some(Box::new(Tray::default())),
        "usb" => Some(Box::new(Usb::default())),
        _ => None,
    }
}

const COLUMNS: usize = 5;

pub(crate) const TRAY_SMALL_PX: f32 = 16.0;
pub(crate) const TRAY_LARGE_PX: f32 = 28.0;

/// Default drawn icon size (logical px) when `tray_icon_size == "medium"` (follows the dock bar).
pub(crate) fn default_icon_px(size: &Size) -> f32 {
    let c = (size.icon * 0.933).clamp(20.0, 44.0).round();
    let u = (size.icon / 30.0).clamp(0.72, 1.4);
    (c - 2.0 * (3.0 * u).round()).max(14.0)
}

/// Effective drawn icon size (logical px) for `size` and `pref` (`"small" | "medium" | "large" | "<14..=36>"`).
pub(crate) fn tray_icon_px(size: &Size, pref: &str) -> f32 {
    match pref {
        "small" => TRAY_SMALL_PX,
        "medium" => default_icon_px(size),
        "large" => TRAY_LARGE_PX,
        other => other
            .parse::<f32>()
            .ok()
            .filter(|v| v.is_finite())
            .map(|v| v.round().clamp(lucent_core::storage::settings::MIN_TRAY_ICON_SIZE as f32, lucent_core::storage::settings::MAX_TRAY_ICON_SIZE as f32))
            .unwrap_or_else(|| default_icon_px(size)),
    }
}

/// The card follows the bar at "medium", or sizes cleanly around the chosen pixel size ("small" = 16 px,
/// "large" = 28 px, or any custom 14..=36 px value from the Settings slider).
fn cell_for(size: &Size, pref: &str) -> f32 {
    if pref == "medium" || (!matches!(pref, "small" | "large") && pref.parse::<f32>().ok().filter(|v| v.is_finite()).is_none()) {
        return (size.icon * 0.933).clamp(20.0, 44.0);
    }
    let icon = tray_icon_px(size, pref);
    let u = (icon / 22.0).clamp(0.72, 1.55);
    let pad = (3.0 * u).round().max(2.0);
    icon + 2.0 * pad
}

fn gap_for(size: &Size, pref: &str) -> f32 {
    if pref == "medium" || (!matches!(pref, "small" | "large") && pref.parse::<f32>().ok().filter(|v| v.is_finite()).is_none()) {
        return (size.icon * 0.25).clamp(4.0, 10.0);
    }
    let icon = tray_icon_px(size, pref);
    (icon * 0.34).round().clamp(4.0, 12.0)
}

/// Paddings and row heights of the card, as a multiplier on the medium preset (icon 30).
fn unit_for(size: &Size, pref: &str) -> f32 {
    if pref == "medium" || (!matches!(pref, "small" | "large") && pref.parse::<f32>().ok().filter(|v| v.is_finite()).is_none()) {
        return (size.icon / 30.0).clamp(0.72, 1.4);
    }
    (tray_icon_px(size, pref) / 22.0).clamp(0.72, 1.55)
}

/// Whole-pixel card metrics for the Hidden Icons flyout, all derived from the icon grid so every inset stays in
/// proportion with the cells at any icon size: the card is the grid plus `pad` on each side.
#[derive(Clone, Copy, Debug, PartialEq)]
struct CardMetrics {
    /// One icon slot: the drawn icon plus its transparent `inset` on each side.
    cell: f32,
    /// Gutter between two slots.
    gap: f32,
    /// Transparent margin inside a slot around its icon.
    inset: f32,
    /// The card's inset around the whole grid: 1.5× the medium gutter, rounded (12 px on the 48 px bar).
    pad: f32,
    /// Drawn icon size.
    icon: f32,
    /// Scale relative to the medium preset (icon 30).
    u: f32,
}

/// Whole-pixel grid and card metrics for the Hidden Icons flyout.
fn flyout_metrics(size: &Size, pref: &str) -> CardMetrics {
    let cell = cell_for(size, pref).round();
    let gap = gap_for(size, pref).round();
    let u = unit_for(size, pref);
    let inset = (3.0 * u).round().max(2.0);
    CardMetrics { cell, gap, inset, pad: (12.0 * u).round().max(8.0), icon: (cell - 2.0 * inset).max(12.0), u }
}

/// Columns of the grid for `n` hidden icons: the card shrinks to the icons it holds (at most `COLUMNS`); an empty
/// or loading card keeps the full grid so its message has room.
fn cols_for(n: usize) -> usize {
    if n == 0 { COLUMNS } else { n.min(COLUMNS) }
}

/// Width of a `cols`-column grid, whole pixels.
fn grid_width(cols: usize, m: &CardMetrics) -> f32 {
    cols as f32 * m.cell + (cols as f32 - 1.0) * m.gap
}

/// Content width (inside the card's inset) the USB drive rows need: name, usage bar and Eject button. The card keeps
/// at least this width while drives are listed, however few hidden icons there are.
const USB_ROW_W: f32 = 200.0;

/// Width of the card for `n` hidden icons: the grid (or the drive rows, whichever is wider) plus the card's inset on
/// both sides. This is what the framework asks for through `flyout_width`.
fn card_width(size: &Size, pref: &str, n: usize, drives: bool) -> f32 {
    let m = flyout_metrics(size, pref);
    let grid = grid_width(cols_for(n), &m);
    let content = if drives { grid.max((USB_ROW_W * m.u).round()) } else { grid };
    content + 2.0 * m.pad
}

/// Height of the grid's rows; 0 when there are no icons.
fn grid_height(m: &CardMetrics, cols: usize, n: usize) -> f32 {
    if n == 0 { 0.0 } else { n.div_ceil(cols) as f32 * (m.cell + m.gap) - m.gap }
}

/// Content height of the empty / loading message.
fn empty_h(m: &CardMetrics) -> f32 {
    (20.0 * m.u).round()
}

/// The height the widget reports to the framework: the framework adds `FLYOUT_PAD` on both sides, so the card ends
/// up `content_h + 2 * m.pad`.
fn used_h(m: &CardMetrics, content_h: f32) -> f32 {
    content_h + 2.0 * (m.pad - super::FLYOUT_PAD)
}

/// Scroll id of the card's content; its `Ui` id is this plus the framework's `id_base` for the flyout at `index`
/// (`index * 1_000_003 + 500_000`, see `Widgets::draw`).
const SCROLL_N: u64 = 1;

fn scroll_id(index: usize) -> u64 {
    index as u64 * 1_000_003 + 500_000 + SCROLL_N
}

/// Height of the card's inner content: the grid (or the empty / loading message) followed by the USB drives section
/// (a 12 u gap, the 16 u heading, one 56 px row per drive and the 18 px eject status line when one is shown).
fn content_height(m: &CardMetrics, cols: usize, n: usize, drive_count: usize, status: bool) -> f32 {
    let mut h = if n == 0 { empty_h(m) } else { grid_height(m, cols, n) };
    if drive_count > 0 {
        h += 12.0 * m.u + 16.0 * m.u + drive_count as f32 * 56.0;
        if status {
            h += 18.0;
        }
    }
    h
}

/// The tallest inner content a card can show: the framework caps the card at `FLYOUT_MAX_H`, and the card keeps its
/// own `pad` inset on both sides.
fn max_view_h(m: &CardMetrics) -> f32 {
    (super::FLYOUT_MAX_H - 2.0 * m.pad).max(0.0)
}

/// The visible height of the card's content: everything when it fits, else the card's maximum inner height, and the
/// rest scrolls by the wheel.
fn view_height(m: &CardMetrics, content_h: f32) -> f32 {
    content_h.min(max_view_h(m))
}

/// Widest hover pill, CSS px.
const TIP_MAX_W: f32 = 360.0;

/// What the pointer over a hidden icon shows: the app's whole tooltip, else its name.
fn hover_text(icon: &Value) -> &str {
    match text(icon, "tip") {
        "" => text(icon, "name"),
        tip => tip,
    }
}

/// Height of the hover pill riding the card's top edge: half of it must fit in `FLYOUT_OVERHANG`.
fn pill_h(m: &CardMetrics) -> f32 {
    ((8.0 * m.u).round() * 2.0).max(14.0)
}

/// The tile's width: the icon size + 10 px (`calc(var(--lb-icon) + 10px)`), the USB pill the same.
fn chevron_width(size: &Size) -> f32 {
    size.icon + 10.0
}

#[derive(Default)]
struct Tray {
    /// The icon whose menu is open (its id).
    menu: Option<String>,
    /// Some icon is kept on the bar.
    pinned: bool,
    /// Those drawn: they answer the right click themselves.
    own_menu: Vec<[f32; 4]>,
    /// The last click on a kept icon, for double clicks.
    clicked: Option<(String, std::time::Instant)>,
    /// The last loaded picture of each icon (id -> key).
    drawn: HashMap<String, String>,
    /// The card's first opening waits for its pictures (`FIRST_WAIT`), so they come up together; then never again.
    first: Option<std::time::Instant>,
    opened_once: bool,
}

/// Longest wait for the pictures of a card opened for the first time (s).
const FIRST_WAIT: f32 = 0.4;

/// The picture to draw for icon `id`, whose own is now `key`: until that one is loaded, the last one that was. An app
/// that redraws its icon (a meter, a sync wheel) flashed an empty cell at every change.
fn steady<'a>(drawn: &'a mut HashMap<String, String>, id: &str, key: &'a str, loaded: impl Fn(&str) -> bool) -> &'a str {
    if loaded(key) {
        if drawn.get(id).is_none_or(|k| k != key) {
            drawn.insert(id.to_string(), key.to_string());
        }
        return key;
    }
    drawn.get(id).map(String::as_str).filter(|k| loaded(k)).unwrap_or(key)
}

/// `C:\…\UniKeyNT.exe` -> `unikeynt`, as `tray_pinned` stores it.
pub(crate) fn pin_name(icon: &Value) -> String {
    let exe = text(icon, "exe").to_lowercase();
    let file = exe.rsplit(['\\', '/']).next().unwrap_or_default();
    file.strip_suffix(".exe").unwrap_or(file).to_string()
}

/// The kept icons of running apps, in the order they were kept.
fn kept<'a>(cx: &Cx<'a>) -> Vec<&'a Value> {
    let all = cx.data.get("tray").as_array().map_or(&[][..], Vec::as_slice);
    cx.settings.tray_pinned.iter().filter_map(|n| all.iter().find(|i| !flag(i, "isSelf") && pin_name(i) == *n)).collect()
}

/// What the app shows now, else the picture of the last listing.
pub(crate) fn picture<'a>(data: &'a super::data::Data, icon: &'a Value) -> Option<&'a str> {
    // Never use a sibling icon as the fallback for an app with multiple live icons.
    let live = |key: &str| data.get(&format!("tray:icon:{key}")).as_str();
    live(text(icon, "id")).or_else(|| icon.get("iconPng").and_then(Value::as_str))
}

fn draw_icon(ui: &mut Ui, drawn: &mut HashMap<String, String>, icon: &Value, r: [f32; 4]) {
    let png = picture(ui.cx.data, icon);
    if let Some(png) = png {
        // Asked for even while the last one stands in.
        ui.icons.push(png.to_string());
    }
    let icons = ui.cx.icons;
    if !png.is_some_and(|png| ui.tray_icon(steady(drawn, text(icon, "id"), png, |k| icons.peek(k).is_some()), r)) {
        let muted = ui.t().muted;
        ui.glyph(glyph::LAYERS, r[2] * 0.68, r[0] + r[2] / 2.0, r[1] + r[3] / 2.0, muted);
    }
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

pub(crate) fn click_action(last: &mut Option<(String, std::time::Instant)>, icon: &Value) -> Act {
    let id = text(icon, "id").to_owned();
    let double = std::time::Duration::from_millis(unsafe { windows::Win32::UI::Input::KeyboardAndMouse::GetDoubleClickTime() } as u64);
    let again = flag(icon, "hasMenu") && last.take().is_some_and(|(c, at)| c == id && at.elapsed() < double);
    if !again {
        *last = Some((id.clone(), std::time::Instant::now()));
    }
    Act::Tray(id, if again { Action::DoubleClick } else { Action::Click })
}

/// The `i`th icon of the grid, for the card's content rect `r` (reading order: the first icon at the reading start),
/// scrolled up by `off`. The grid is centred horizontally in `r` and sits `pad` below the card's top edge. A hit test
/// passes the card rect raised by `FLYOUT_PAD` as `r`, which centres the grid identically.
fn grid_cell(size: &Size, pref: &str, rtl: bool, r: [f32; 4], cols: usize, i: usize, off: f32) -> [f32; 4] {
    let m = flyout_metrics(size, pref);
    let (col, row) = (i % cols, i / cols);
    let col = if rtl { cols - 1 - col } else { col };
    let x = (r[0] + (r[2] - grid_width(cols, &m)) / 2.0).round();
    let y = (r[1] + m.pad - super::FLYOUT_PAD).round() - off;
    [x + col as f32 * (m.cell + m.gap), y + row as f32 * (m.cell + m.gap), m.cell, m.cell]
}

pub(crate) fn all(data: &super::data::Data) -> impl Iterator<Item = &Value> {
    data.get("tray").as_array().into_iter().flatten().filter(|i| !flag(i, "isSelf"))
}

/// The icons of the card: all but those the user hid (`hidden_apps`).
pub(crate) fn icons<'a>(data: &'a super::data::Data, settings: &'a Settings) -> impl Iterator<Item = &'a Value> {
    all(data).filter(|i| settings.hidden_apps.is_empty() || !settings.hidden_apps.contains_key(&format!("tray:{}", pin_name(i))))
}

/// The pointer is already unfolded into the same virtual space as the card.
pub(crate) fn hit(widgets: &super::Widgets, size: &Size, settings: &Settings, rtl: bool, p: (f32, f32)) -> Option<String> {
    let pref = settings.tray_icon_size.as_str();
    let f = widgets.flyout.as_ref()?;
    if f.closing || f.alpha <= 0.5 || widgets.items.get(f.index)?.widget != "hidden-tray" || !super::ui::inside(f.rect, p) {
        return None;
    }
    let m = flyout_metrics(size, pref);
    let mut r = f.rect;
    r[1] += super::FLYOUT_PAD;
    let list: Vec<&Value> = icons(&widgets.data, settings).collect();
    let cols = cols_for(list.len());
    // The card scrolls when its content is taller than it can show: look the icons up at the drawn offset (the same
    // state `flyout` hands `ui.scroll`), and only inside the visible strip.
    let usb = widgets.data.get("usb").as_array().map_or(0, Vec::len);
    let status = !widgets.data.get("usb:ejected").is_null();
    let total = content_height(&m, cols, list.len(), usb, status);
    let view = [f.rect[0], f.rect[1] + m.pad, f.rect[2], view_height(&m, total)];
    if !super::ui::inside(view, p) {
        return None;
    }
    let off = widgets.input.scroll.get(&scroll_id(f.index)).copied().unwrap_or(0.0).clamp(0.0, (total - view[3]).max(0.0));
    let (_, icon) = list.iter().enumerate().find(|(i, _)| super::ui::inside(grid_cell(size, pref, rtl, r, cols, *i, off), p))?;
    let id = text(icon, "id");
    (!id.is_empty()).then(|| id.to_owned())
}

/// Size of a kept icon and its slot.
fn pin_size(size: &Size) -> (f32, f32) {
    let icon = (size.icon * 0.72).round();
    (icon, icon + 8.0)
}

/// Shift is held: a right click on a tray icon then opens Lucent's own tray menu instead of the app's.
fn shift_down() -> bool {
    unsafe { GetAsyncKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000 != 0 }
}

/// Right click on a tray icon: the app's own menu, or Lucent's (Pin, Open, Settings, Quit) with Shift held or when the
/// app has none, so the click always answers. `on`: the icon is kept on the bar.
pub(crate) fn right_click(icon: &Value, on: bool, shift: bool) -> Act {
    let (id, has_menu) = (text(icon, "id").to_owned(), flag(icon, "hasMenu"));
    if has_menu && !shift { Act::Tray(id, Action::Menu) } else { Act::TrayMenu(id, pin_name(icon), on, has_menu) }
}

impl DockWidget for Tray {
    fn width(&mut self, cx: &Cx, _m: &mut dyn Measure, _span: Span, size: &Size) -> f32 {
        self.pinned = !cx.settings.tray_pinned.is_empty();
        chevron_width(size) + kept(cx).len() as f32 * pin_size(size).1
    }

    fn tile(&mut self, ui: &mut Ui, r: [f32; 4], _span: Span) {
        let cx = ui.cx;
        let (icon_w, slot) = pin_size(cx.size);
        let chevron = chevron_width(cx.size).min(r[2]);
        // A left / right bar only has room for the chevron: the kept icons stay in the card.
        let fit = ((r[2] - chevron + 0.5) / slot).max(0.0) as usize;
        self.own_menu.clear();
        for (i, icon) in kept(cx).into_iter().take(fit).enumerate() {
            let b = [ui.at(r, i as f32 * slot, slot), r[1], slot, r[3]];
            if ui.hovered(b) {
                ui.quad(Quad::new(b[0], b[1], b[2], b[3], cx.theme.card_hover).radius(cx.card_radius.min(8.0)));
            }
            let ix = (b[0] + (slot - icon_w) / 2.0).round();
            let iy = (r[1] + (r[3] - icon_w) / 2.0).round();
            draw_icon(ui, &mut self.drawn, icon, [ix, iy, icon_w, icon_w]);
            let id = text(icon, "id").to_string();
            self.own_menu.push(b);
            if ui.clicked_with(b, Button::Right) {
                ui.act(right_click(icon, true, shift_down()));
            }
            if ui.clicked_with(b, Button::Middle) {
                ui.act(Act::Tray(id.clone(), Action::Quit));
            }
            if ui.clicked(b) {
                ui.act(click_action(&mut self.clicked, icon));
            }
        }
        let r = [ui.at(r, r[2] - chevron, chevron), r[1], chevron, r[3]];
        if ui.card(r, true) {
            ui.toggle_flyout = true;
        }
        // ^ docked at the bottom (the card opens above).
        let muted = ui.t().muted;
        ui.glyph(glyph::UP, 13.0, r[0] + r[2] / 2.0, r[1] + r[3] / 2.0 - 1.0, muted);
    }

    fn flyout_width(&self, cx: &Cx) -> Option<f32> {
        let pref = cx.settings.tray_icon_size.as_str();
        Some(card_width(&cx.size, pref, icons(cx.data, cx.settings).count(), !drives(cx).is_empty()))
    }

    fn opened(&mut self, _acts: &mut Vec<Act>) {
        self.menu = None;
        self.first = (!std::mem::replace(&mut self.opened_once, true)).then(std::time::Instant::now);
    }

    fn flyout(&mut self, ui: &mut Ui, r: [f32; 4]) -> f32 {
        let cx = ui.cx;
        let (text_c, muted_c, hover_c) = (cx.theme.text, cx.theme.muted, cx.theme.card_hover);
        let tray = cx.data.get("tray");
        let icons: Vec<&Value> = icons(cx.data, cx.settings).collect();
        let pref = cx.settings.tray_icon_size.as_str();
        let m = flyout_metrics(&cx.size, pref);
        let (pad_px, icon_px, u) = (m.inset, m.icon, m.u);
        let cols = cols_for(icons.len());
        // `r` is the content rect, FLYOUT_PAD inside the card: the card's own inset is `m.pad` on every side.
        let card_top = r[1] - super::FLYOUT_PAD;
        let grid_top = (card_top + m.pad).round();
        let usb = drives(cx);
        let status = !cx.data.get("usb:ejected").is_null();
        let total = content_height(&m, cols, icons.len(), usb.len(), status);
        // Tall content (many hidden icons or drive rows) scrolls inside the card, which never grows past
        // FLYOUT_MAX_H: the visible strip is the content capped at what the card can show.
        let view = [r[0], grid_top, r[2], view_height(&m, total)];
        // The first opening: the pictures are still loading, and came up one after the other.
        let waiting = self.first.is_some_and(|t| t.elapsed().as_secs_f32() < FIRST_WAIT)
            && icons.iter().any(|i| picture(cx.data, i).is_some_and(|key| !key.is_empty() && cx.icons.peek(key).is_none()));
        if waiting {
            ui.wake_in(0.05);
        } else if !icons.is_empty() {
            self.first = None;
        }
        let hovered_name = ui.scroll(SCROLL_N, view, total, |ui, off| {
            // Every y below is drawn at the scroll offset; the hover pill stays on the card's fixed top edge.
            let mut y = grid_top - off;
            if icons.is_empty() {
                ui.label(cx.t(if tray.is_null() { "tray.loading" } else { "tray.none" }), cx.size.small, 400, r[0], r[2], (y + 10.0 * u).round(), Align::Center, muted_c);
                y += empty_h(&m);
            }
            let in_view = super::ui::inside(view, ui.input.cursor);
            let hovered_name = icons.iter().enumerate().find_map(|(i, icon)| {
                let b = grid_cell(&cx.size, pref, cx.rtl, r, cols, i, off);
                (in_view && ui.hovered(b)).then(|| hover_text(icon).to_string())
            });
            for (i, icon) in icons.iter().enumerate() {
                let b = grid_cell(&cx.size, pref, cx.rtl, r, cols, i, off);
                let id = text(icon, "id").to_string();
                if in_view && ui.hovered(b) {
                    ui.quad(Quad::new(b[0] - pad_px, b[1] - pad_px, b[2] + 2.0 * pad_px, b[3] + 2.0 * pad_px, hover_c).radius(8.0 * u));
                }
                let inner = [b[0] + pad_px, b[1] + pad_px, icon_px, icon_px];
                let alpha = ui.alpha;
                if waiting {
                    ui.alpha = 0.0;
                }
                draw_icon(ui, &mut self.drawn, icon, inner);
                ui.alpha = alpha;
                if ui.clicked(b) {
                    // A press in the clipped-away part of a scrolled row does nothing.
                    if in_view {
                        self.menu = None;
                        if flag(icon, "hasMenu") {
                            ui.act(click_action(&mut self.clicked, icon));
                        } else {
                            ui.act(Act::Tray(id.clone(), Action::Open));
                            ui.close_flyout = true;
                        }
                    }
                } else if in_view && ui.clicked_with(b, Button::Right) {
                    let on = cx.settings.tray_pinned.contains(&pin_name(icon));
                    ui.act(right_click(icon, on, shift_down()));
                } else if in_view && ui.clicked_with(b, Button::Middle) {
                    // Middle click: quit the app (its windows closed, leftovers ended), like the menu's « Quitter ».
                    ui.act(Act::Tray(id, Action::Quit));
                }
            }
            y += grid_height(&m, cols, icons.len());
            if !usb.is_empty() {
                y += 12.0 * u;
                ui.label(cx.t("widget.usb.name"), 11.0, 600, r[0], r[2], y + 6.0 * u, Align::Start, muted_c);
                y += 16.0 * u;
                y += drive_rows(ui, r, y, &usb);
                eject_status(ui, r, y);
            }
            hovered_name
        });
        // The hovered app's name rides on the card's top edge as a pill: the card stays as tight as its grid and
        // never changes height as the pointer moves from one icon to the next. Whole-pixel centre so it never jitters.
        if let Some(name) = hovered_name.filter(|n| !n.is_empty()) {
            let fs = cx.size.small;
            // A whole tooltip can be long: at most `TIP_MAX_W` wide (then « … »), and never past the window's sides.
            let pw = (ui.measure(&name, fs, 600) + 24.0).min(TIP_MAX_W).round();
            let ph = pill_h(&m);
            let px = (r[0] + (r[2] - pw) / 2.0).min(ui.window_w() - pw - 4.0).max(4.0).round();
            let py = (card_top - ph / 2.0).round();
            let fill = [cx.theme.menu[0], cx.theme.menu[1], cx.theme.menu[2], 0.96];
            ui.quad(Quad::new(px, py, pw, ph, fill).radius(ph / 2.0).border(1.0, cx.theme.border));
            ui.label(&name, fs, 600, px + 10.0, pw - 20.0, py + ph / 2.0, Align::Center, text_c);
        }
        // The framework adds FLYOUT_PAD on both sides; report the visible strip for the card's own inset instead.
        used_h(&m, view[3])
    }

    fn needs(&self, open: bool) -> Vec<Need> {
        match (open, self.pinned) {
            (true, _) => vec![Need::Tray, Need::Usb],
            (false, true) => vec![Need::TrayPinned],
            _ => Vec::new(),
        }
    }

    fn takes_right_click(&self, p: (f32, f32)) -> bool {
        self.own_menu.iter().any(|r| super::ui::inside(*r, p))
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
            ui.label_ltr(&n, 9.5, 700, x, w, r[1] + 11.5, Align::Center, crate::ui::theme::ink_on(accent));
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::Lang;
    use crate::ui::paint::Painter;
    use crate::ui::theme::size;
    use crate::widgets::ui::{Input, Ui};
    use crate::widgets::{CxParts, Data};
    use lucent_render::TextStyle;
    use serde_json::json;

    #[test]
    fn a_hidden_icon_leaves_the_card_and_comes_back() {
        let mut data = Data::default();
        data.apply("tray", json!([{ "id": "a", "name": "Watcher", "exe": "C:\\x\\Watcher.exe" }, { "id": "b", "name": "Chat", "exe": "C:\\x\\chat.exe" }]));
        let mut s = Settings::default();
        let shown = |s: &Settings| icons(&data, s).map(|i| text(i, "id").to_string()).collect::<Vec<_>>();
        assert_eq!(shown(&s), ["a", "b"]);
        s.hidden_apps.insert("tray:watcher".into(), "Watcher".into());
        assert_eq!(shown(&s), ["b"]);
        s.hidden_apps.clear();
        assert_eq!(shown(&s), ["a", "b"]);
    }

    /// The card width the widget asks for with `n` hidden icons and no drive rows.
    fn card_w(size: &Size, pref: &str, n: usize) -> f32 {
        card_width(size, pref, n, false)
    }

    struct Fixed;
    impl Measure for Fixed {
        fn measure(&mut self, _: &str, style: TextStyle) -> [f32; 2] {
            // Like a real font: physical px proportional to the style's (already scaled) size, so the CSS width is the
            // same at every display scale.
            [style.size * (49.0 / 11.0), style.size * (16.0 / 11.0)]
        }
        fn has_icons(&self) -> bool {
            true
        }
    }

    fn tray_data(n: usize, drives: usize) -> Data {
        let mut d = Data::default();
        let icons: Vec<Value> = (0..n).map(|i| json!({"id": format!("app-{i}"), "name": format!("App {i}"), "exe": format!("C:\\app{i}.exe"), "hasMenu": true})).collect();
        d.apply("tray", Value::Array(icons));
        let usb: Vec<Value> = (0..drives).map(|i| json!({"id": format!("drive-{i}"), "label": "USB", "letter": format!("{}:", (b'E' + i as u8) as char), "freeBytes": 1000.0, "totalBytes": 2000.0})).collect();
        d.apply("usb", Value::Array(usb));
        d
    }

    /// `flyout_width` for `size_id` / `pref` with `n` hidden icons and `drives` USB rows.
    fn width_for(size_id: &str, pref: &str, n: usize, drives: usize) -> f32 {
        let settings = Settings { tray_icon_size: pref.to_string(), ..Default::default() };
        let theme = crate::ui::theme::theme("dark", "");
        let size = size(size_id);
        let data = tray_data(n, drives);
        let parts = CxParts { settings: &settings, theme: &theme, size: &size, lang: Lang::En, now: chrono::Local::now(), card_radius: 14.0, icons: &Default::default(), pictures: &Default::default() };
        let cx = parts.cx(&data, "hidden-tray");
        make("hidden-tray").unwrap().flyout_width(&cx).unwrap()
    }

    const OX: f32 = 40.0;
    const OY: f32 = 300.0;
    const WIN: (f32, f32) = (1200.0, 800.0);

    /// The content rect the framework hands `flyout` for a card of width `w` at `(OX, OY)`.
    fn content_rect(w: f32) -> [f32; 4] {
        let pad = super::super::FLYOUT_PAD;
        [OX + pad, OY + pad, w - 2.0 * pad, super::super::FLYOUT_MAX_H - 2.0 * pad]
    }

    /// Renders the flyout through the real `Painter` at display scale `s`, clipped exactly as the framework does:
    /// `[0, origin.y - FLYOUT_OVERHANG, window_w, FLYOUT_MAX_H + FLYOUT_OVERHANG]`. Returns the card width, the
    /// height the widget reported, and the painter (quads/texts in physical px).
    fn render(s: f32, size_id: &str, pref: &str, n: usize, drives: usize, cursor: (f32, f32)) -> (f32, f32, Painter) {
        render_wheel(s, size_id, pref, n, drives, cursor, 0.0)
    }

    /// `render` with a wheel input (`wheel` lines, + = away from the user) delivered on this frame.
    fn render_wheel(s: f32, size_id: &str, pref: &str, n: usize, drives: usize, cursor: (f32, f32), wheel: f32) -> (f32, f32, Painter) {
        let settings = Settings { tray_icon_size: pref.to_string(), ..Default::default() };
        let theme = crate::ui::theme::theme("dark", "");
        let size = size(size_id);
        let data = tray_data(n, drives);
        let parts = CxParts { settings: &settings, theme: &theme, size: &size, lang: Lang::En, now: chrono::Local::now(), card_radius: 14.0, icons: &Default::default(), pictures: &Default::default() };
        let cx = parts.cx(&data, "hidden-tray");
        let mut widget = make("hidden-tray").unwrap();
        let w = widget.flyout_width(&cx).unwrap();
        let content = content_rect(w);
        let mut p = Painter::new(s, WIN);
        let mut input = Input { cursor, wheel, ..Default::default() };
        let mut acts = Vec::new();
        let mut fixed = Fixed;
        let used = p.clipped([0.0, OY - super::super::FLYOUT_OVERHANG, WIN.0, super::super::FLYOUT_MAX_H + super::super::FLYOUT_OVERHANG], |p| {
            let mut ui = Ui::new(p, &mut fixed, &mut input, &mut acts, &cx, 1.0);
            widget.flyout(&mut ui, content)
        });
        (w, used, p)
    }

    /// The hover pill: the only quad the flyout paints at 96 % alpha.
    fn pill(p: &Painter) -> lucent_render::Quad {
        *p.quads.iter().find(|q| (q.fill[0][3] - 0.96).abs() < 1e-4).expect("a hover pill was painted")
    }

    #[test]
    fn hovering_an_icon_reads_its_whole_tooltip() {
        assert_eq!(hover_text(&json!({ "name": "OneDrive", "tip": "OneDrive · Up to date" })), "OneDrive · Up to date");
        assert_eq!(hover_text(&json!({ "name": "Steam" })), "Steam");
    }

    #[test]
    fn the_card_follows_the_bar_instead_of_fixed_pixels() {
        let medium = size("medium");
        let m = flyout_metrics(&medium, "medium");
        assert_eq!((m.cell, m.gap, m.pad), (28.0, 8.0, 12.0), "medium: 28 px cells, 8 px gutters, 12 px inset");

        let short = size("30");
        let ms = flyout_metrics(&short, "medium");
        assert!(ms.cell < m.cell, "a shorter bar gives smaller cells");
        assert_eq!(ms.cell, 20.0, "a 30 px bar sits on the 20 px floor");
        assert!(card_w(&short, "medium", 5) < card_w(&medium, "medium", 5) - 40.0, "the whole card narrows");

        let tall = size("large");
        let mt = flyout_metrics(&tall, "medium");
        assert!(mt.cell > m.cell, "a taller bar gives bigger cells");
        assert!(mt.u > 1.0 && ms.u < 1.0, "insets follow the bar too");
    }

    #[test]
    fn the_card_is_the_grid_plus_one_proportional_inset_on_every_side() {
        // The regression: once the title left (#205) the card kept a 30 u header band and 16 u + 12 u side margins,
        // so its background outgrew the grid (226 × 82 for one row of five 28 px cells, 27 px left/right, 42 px top).
        let medium = size("medium");
        assert_eq!(card_w(&medium, "medium", 5), 196.0, "five 28 px cells, four 8 px gutters, 12 px inset each side");
        // Every inset is whole pixels and scales with the grid: the card inset stays about 1.5 × the gutter.
        for pref in ["small", "medium", "large", "14", "20", "32"] {
            let m = flyout_metrics(&medium, pref);
            for v in [m.cell, m.gap, m.pad, m.inset, m.icon] {
                assert_eq!(v, v.round(), "{pref}: {v} is not a whole pixel");
            }
            assert_eq!(m.icon, cell_for(&medium, pref).round() - 2.0 * m.inset, "{pref}: icon fills its slot");
            assert!((m.pad / m.gap - 1.5).abs() <= 0.34, "{pref}: card inset {} vs gutter {}", m.pad, m.gap);
        }
    }

    #[test]
    fn the_card_adapts_to_the_number_of_hidden_icons() {
        let medium = size("medium");
        // 1..5 icons: the card shrinks to exactly the columns used; 6+ keeps five columns and adds a row.
        for n in 1..=5 {
            assert_eq!(card_w(&medium, "medium", n), n as f32 * 28.0 + (n - 1) as f32 * 8.0 + 24.0, "{n} icons");
        }
        assert_eq!(cols_for(6), 5);
        assert_eq!(cols_for(0), COLUMNS, "an empty card keeps the full grid for its message");
    }

    #[test]
    fn grid_cells_sit_inside_the_card_at_its_inset_and_hit_testing_agrees() {
        let medium = size("medium");
        for pref in ["small", "medium", "large"] {
            for n in [1usize, 2, 5, 6, 11] {
                let m = flyout_metrics(&medium, pref);
                let cols = cols_for(n);
                let w = grid_width(cols, &m) + 2.0 * m.pad;
                let card = [100.0, 200.0, w, 52.0];
                let pad = super::super::FLYOUT_PAD;
                let content = [card[0] + pad, card[1] + pad, w - 2.0 * pad, 600.0];
                let first = grid_cell(&medium, pref, false, content, cols, 0, 0.0);
                assert_eq!(first[0], card[0] + m.pad, "{pref}/{n}: left inset");
                assert_eq!(first[1], card[1] + m.pad, "{pref}/{n}: top inset");
                let last = grid_cell(&medium, pref, false, content, cols, cols - 1, 0.0);
                assert_eq!(last[0] + last[2], card[0] + w - m.pad, "{pref}/{n}: right inset");
                // The hit test derives the same slots from the card rect raised by FLYOUT_PAD.
                let mut hr = card;
                hr[1] += pad;
                assert_eq!(grid_cell(&medium, pref, false, hr, cols, 0, 0.0), first, "{pref}/{n}: hit test grid");
            }
        }
    }

    #[test]
    fn a_changing_tray_icon_keeps_its_last_picture_until_the_new_one_is_loaded() {
        let mut drawn = HashMap::new();
        assert_eq!(steady(&mut drawn, "a", "one", |_| false), "one", "nothing drawn yet: its own, to be loaded");
        assert_eq!(steady(&mut drawn, "a", "one", |k| k == "one"), "one");
        assert_eq!(steady(&mut drawn, "a", "two", |k| k == "one"), "one", "still loading");
        assert_eq!(steady(&mut drawn, "b", "two", |k| k == "one"), "two", "another icon's picture never stands in");
        assert_eq!(steady(&mut drawn, "a", "two", |_| true), "two");
        assert_eq!(steady(&mut drawn, "a", "three", |k| k == "one"), "three", "the last one left the cache");
    }

    #[test]
    fn tray_icon_size_presets_scale_cells_gaps_and_card_width() {
        let medium = size("medium");
        let (small, med, large) = (flyout_metrics(&medium, "small"), flyout_metrics(&medium, "medium"), flyout_metrics(&medium, "large"));
        assert!(small.cell < med.cell && med.cell < large.cell, "{} < {} < {}", small.cell, med.cell, large.cell);
        assert!(small.gap < med.gap && med.gap < large.gap);
        assert!(card_w(&medium, "small", 5) < card_w(&medium, "medium", 5));
        assert!(card_w(&medium, "medium", 5) < card_w(&medium, "large", 5));
        // At "small" on the medium preset, the drawn icon lands on the native 16 px Windows tray size.
        assert_eq!(small.icon, 16.0);
        // Custom continuous pixel values scale smoothly and keep exact pixel sizes.
        assert_eq!(flyout_metrics(&medium, "14").icon, 14.0);
        assert_eq!(flyout_metrics(&medium, "20").icon, 20.0);
        assert_eq!(flyout_metrics(&medium, "32").icon, 32.0);
        assert!(cell_for(&medium, "20") > cell_for(&medium, "small") && cell_for(&medium, "20") < cell_for(&medium, "medium"));
        // Unknown values fall back cleanly to "medium".
        assert_eq!(flyout_metrics(&medium, "invalid"), med);
    }

    #[test]
    fn flyout_width_reserves_room_for_drive_rows() {
        assert_eq!(width_for("medium", "medium", 5, 0), 196.0);
        assert_eq!(width_for("medium", "medium", 1, 0), 52.0);
        assert_eq!(width_for("medium", "medium", 6, 0), 196.0);
        assert_eq!(width_for("medium", "small", 5, 0), 138.0);
        assert_eq!(width_for("medium", "large", 5, 0), 250.0);
        // With a drive row the card is at least the row's width (200 u) + the card inset, even for one icon.
        assert_eq!(width_for("medium", "medium", 1, 1), 224.0);
        assert_eq!(width_for("medium", "medium", 5, 1), 224.0);
        assert_eq!(width_for("medium", "small", 1, 1), 163.0);
        assert_eq!(width_for("medium", "small", 5, 1), 163.0);
        assert_eq!(width_for("medium", "large", 5, 1), 285.0, "five large icons are wider than the drive row");
        assert_eq!(width_for("compact", "medium", 5, 0), 154.0);
        assert_eq!(width_for("compact", "medium", 1, 1), 180.0);
    }

    #[test]
    fn the_reported_height_makes_the_card_content_plus_the_inset() {
        let pad = super::super::FLYOUT_PAD;
        // (bar, icon preset, icons, drives, height reported to the framework, card height it ends up with)
        for (bar, pref, n, drives, used, card) in [
            ("medium", "medium", 5, 0, 28.0, 52.0),
            ("medium", "medium", 6, 0, 64.0, 88.0),
            ("medium", "medium", 0, 0, 20.0, 44.0),
            ("medium", "small", 5, 0, 14.0, 38.0),
            ("medium", "large", 5, 0, 42.0, 66.0),
            ("compact", "medium", 5, 0, 18.0, 42.0),
            ("medium", "medium", 1, 1, 112.0, 136.0),
        ] {
            let (w, got, p) = render(1.0, bar, pref, n, drives, (0.0, 0.0));
            assert_eq!(got, used, "{bar}/{pref}/{n}/{drives}: reported height");
            assert_eq!(got + 2.0 * pad, card, "{bar}/{pref}/{n}/{drives}: framework card height");
            assert!(w > 0.0 && (!p.quads.is_empty() || !p.texts.is_empty()), "{bar}/{pref}/{n}/{drives}: something was drawn");
        }
        // The empty / loading card: one message centred in the card, no pill, no grid.
        let (_, used, p) = render(1.0, "medium", "medium", 0, 0, (0.0, 0.0));
        assert_eq!(used + 2.0 * pad, 44.0);
        let msg = lucent_core::i18n::ui(Lang::En, "tray.none");
        let t = p.texts.iter().find(|t| t.text == msg).expect("the empty message is drawn");
        assert_eq!(t.y + 8.0, OY + 22.0, "the message is centred in the 44 px card");
        assert!(p.quads.iter().all(|q| (q.fill[0][3] - 0.96).abs() > 1e-4), "no hover pill on an empty card");
    }

    #[test]
    fn the_hover_pill_rides_the_card_top_edge_and_the_flyout_clip_keeps_it() {
        let medium = size("medium");
        let w = card_width(&medium, "medium", 5, false);
        let cell = grid_cell(&medium, "medium", false, content_rect(w), 5, 0, 0.0);
        let cursor = (cell[0] + cell[2] / 2.0, cell[1] + cell[3] / 2.0);
        let (_, used, p) = render(1.0, "medium", "medium", 5, 0, cursor);
        assert_eq!(used + 2.0 * super::super::FLYOUT_PAD, 52.0);
        let pill = pill(&p);
        let ph = pill_h(&flyout_metrics(&medium, "medium"));
        assert_eq!(pill.rect[2], 49.0 + 24.0, "measure + 24 px padding");
        assert_eq!(pill.rect[3], ph);
        assert_eq!(pill.rect[1], OY - ph / 2.0, "centred on the card's top edge");
        assert!((pill.rect[0] + pill.rect[2] / 2.0 - (OX + w / 2.0)).abs() <= 0.5, "centred on the card");
        assert_eq!(pill.clip, [0.0, OY - super::super::FLYOUT_OVERHANG, WIN.0, WIN.1], "clipped to the window, overhang included");
        assert!(pill.rect[1] >= pill.clip[1], "pill top {} above clip {}", pill.rect[1], pill.clip[1]);
        let name = p.texts.iter().find(|t| t.text == "App 0").expect("the hovered app's name");
        assert_eq!(name.y + 8.0, OY, "the name is centred on the pill");
    }

    #[test]
    fn the_hover_pill_fits_inside_the_overhang_at_every_icon_size() {
        for size_id in ["xs", "compact", "medium", "large"] {
            for pref in ["small", "medium", "large", "14", "20", "32", "36"] {
                let m = flyout_metrics(&size(size_id), pref);
                assert!(pill_h(&m) / 2.0 <= super::super::FLYOUT_OVERHANG, "{size_id}/{pref}: pill {} > overhang {}", pill_h(&m), super::super::FLYOUT_OVERHANG);
            }
        }
    }

    #[test]
    fn the_flyout_scene_scales_with_the_display() {
        let medium = size("medium");
        let w = card_width(&medium, "medium", 5, false);
        let cell = grid_cell(&medium, "medium", false, content_rect(w), 5, 0, 0.0);
        let cursor = (cell[0] + cell[2] / 2.0, cell[1] + cell[3] / 2.0);
        let (_, _, base) = render(1.0, "medium", "medium", 5, 0, cursor);
        let base_pill = pill(&base);
        // Common Windows display scales: the same CSS layout, every physical edge scaled by s, clip included.
        for s in [1.25f32, 1.5, 1.75, 2.0] {
            let (_, _, p) = render(s, "medium", "medium", 5, 0, cursor);
            let q = pill(&p);
            for k in 0..4 {
                assert!((q.rect[k] - base_pill.rect[k] * s).abs() < 1e-3, "s={s}: pill component {k}: {} vs {}", q.rect[k], base_pill.rect[k] * s);
            }
            assert_eq!(q.clip, [0.0, (OY - super::super::FLYOUT_OVERHANG) * s, WIN.0 * s, WIN.1 * s], "s={s}: clip");
            assert!(q.rect[0] >= q.clip[0] && q.rect[0] + q.rect[2] <= q.clip[2], "s={s}: pill inside the clip sideways");
            assert!(q.rect[1] >= q.clip[1], "s={s}: pill top inside the clip");
            let name = p.texts.iter().find(|t| t.text == "App 0").expect("name");
            assert!((name.y + 8.0 * s - OY * s).abs() <= 0.5, "s={s}: name centred on the pill in physical px");
        }
    }

    #[test]
    fn grid_cells_wrap_into_rows_right_to_left_in_rtl() {
        let medium = size("medium");
        let pad = super::super::FLYOUT_PAD;
        for pref in ["small", "medium", "large"] {
            let m = flyout_metrics(&medium, pref);
            for n in [2usize, 6, 11] {
                let cols = cols_for(n);
                let rows = n.div_ceil(cols);
                let w = grid_width(cols, &m) + 2.0 * m.pad;
                let card = [100.0, 200.0, w, 52.0];
                let content = [card[0] + pad, card[1] + pad, w - 2.0 * pad, 600.0];
                for row in 0..rows {
                    for k in 0..cols {
                        let i = row * cols + k;
                        if i >= n {
                            continue;
                        }
                        let b = grid_cell(&medium, pref, true, content, cols, i, 0.0);
                        assert_eq!(b[1], card[1] + m.pad + row as f32 * (m.cell + m.gap), "{pref}/{n}: slot {i} row {row}");
                        assert_eq!(b[0] + b[2], card[0] + w - m.pad - k as f32 * (m.cell + m.gap), "{pref}/{n}: slot {i} from the right");
                        assert!(b[0] >= card[0] + m.pad - 1e-3 && b[0] + b[2] <= card[0] + w - m.pad + 1e-3, "{pref}/{n}: slot {i} inside the card");
                    }
                }
                // LTR mirrors it: slot 0 at the left inset.
                assert_eq!(grid_cell(&medium, pref, false, content, cols, 0, 0.0)[0], card[0] + m.pad, "{pref}/{n}: LTR starts at the left inset");
            }
        }
    }

    #[test]
    fn a_tall_card_caps_at_the_flyout_limit_and_scrolls_its_content_by_the_wheel() {
        let medium = size("medium");
        let m = flyout_metrics(&medium, "medium");
        // 90 hidden icons: 18 rows of 28 px cells with 8 px gutters = 640 px, more than the 596 px a card can show
        // (FLYOUT_MAX_H 620 - the card's 12 px inset on both sides).
        let n = 90;
        let total = content_height(&m, cols_for(n), n, 0, false);
        assert_eq!(total, 18.0 * 36.0 - 8.0);
        assert_eq!(max_view_h(&m), 596.0);
        assert_eq!(view_height(&m, total), 596.0);
        // The USB section adds 12 u gap + 16 u heading + one 56 px row per drive + the 18 px status line when shown.
        assert_eq!(content_height(&m, cols_for(0), 0, 1, false), 20.0 + 12.0 + 16.0 + 56.0);
        assert_eq!(content_height(&m, cols_for(0), 0, 1, true), 20.0 + 12.0 + 16.0 + 56.0 + 18.0);
        // Ten drive rows alone are taller than the card too.
        assert!(content_height(&m, cols_for(0), 0, 10, false) > max_view_h(&m));

        let w = card_width(&medium, "medium", n, false);
        // The card never grows past FLYOUT_MAX_H: the reported height is the visible strip + the card's inset.
        let (_, used, _) = render(1.0, "medium", "medium", n, 0, (0.0, 0.0));
        assert_eq!(used + 2.0 * super::super::FLYOUT_PAD, super::super::FLYOUT_MAX_H);
        let (_, used, _) = render(1.0, "medium", "medium", 0, 10, (0.0, 0.0));
        assert_eq!(used + 2.0 * super::super::FLYOUT_PAD, super::super::FLYOUT_MAX_H, "ten drive rows cap the card the same way");

        // One fixed pointer over the third row of slots: without the wheel it names the unscrolled icon drawn there
        // (App 5); a wheel notch down moves the content up 60 px, clamped to the 44 px below the fold, so the same
        // pointer now names App 10.
        let off = (total - view_height(&m, total)).max(0.0);
        assert_eq!(off, 44.0);
        let cell = grid_cell(&medium, "medium", false, content_rect(w), 5, 10, off);
        let cursor = (cell[0] + cell[2] / 2.0, cell[1] + cell[3] / 2.0);
        assert!(super::super::ui::inside([OX, OY + m.pad, w, 596.0], cursor), "pointer is inside the visible strip");
        let (_, _, unscrolled) = render_wheel(1.0, "medium", "medium", n, 0, cursor, 0.0);
        assert!(unscrolled.texts.iter().any(|t| t.text == "App 5"), "without the wheel the icon drawn under the pointer is App 5");
        for wheel in [-1.0, -10.0] {
            let (_, used, p) = render_wheel(1.0, "medium", "medium", n, 0, cursor, wheel);
            assert_eq!(used + 2.0 * super::super::FLYOUT_PAD, super::super::FLYOUT_MAX_H, "wheel {wheel}: card stays capped");
            assert!(p.texts.iter().any(|t| t.text == "App 10"), "wheel {wheel}: the scrolled-in icon (App 10) is under the pointer");
            // The pill stays on the card's fixed top edge, outside the scrolling strip.
            let pill = pill(&p);
            let ph = pill_h(&m);
            assert_eq!(pill.rect[1], OY - ph / 2.0, "wheel {wheel}: pill on the card's top edge");
            assert_eq!(pill.rect[3], ph);
            // Everything scrolled is clipped to the visible strip; the hover pill and the scrollbar thumb (drawn by
            // `ui.scroll` at the reading end) are the only quads outside it. The test window's own bottom (WIN.1)
            // cuts the strip at 800 px, so the clip ends at the lower of the two.
            let pad = super::super::FLYOUT_PAD;
            let outer = [0.0, OY - super::super::FLYOUT_OVERHANG, WIN.0, WIN.1];
            let view_bottom = OY + super::super::FLYOUT_MAX_H - m.pad;
            let strip = [OX + pad, OY + m.pad, OX + w - pad, view_bottom.min(WIN.1)];
            let mut thumbs = 0;
            for q in p.quads.iter().filter(|q| (q.fill[0][3] - 0.96).abs() > 1e-4) {
                if q.clip == strip {
                    continue;
                }
                assert_eq!(q.clip, outer, "wheel {wheel}: only the scroll thumb is drawn outside the strip");
                assert!(q.rect[2] <= 4.0, "wheel {wheel}: the thumb is a thin bar");
                assert!(q.rect[0] >= strip[0] && q.rect[0] + q.rect[2] <= strip[2], "wheel {wheel}: thumb inside the strip sideways");
                assert!(q.rect[1] >= strip[1] && q.rect[1] + q.rect[3] <= view_bottom + 0.5, "wheel {wheel}: thumb inside the strip vertically");
                thumbs += 1;
            }
            assert_eq!(thumbs, 1, "wheel {wheel}: the tall card shows its scroll thumb");
        }
    }
}
