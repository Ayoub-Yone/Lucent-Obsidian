//! The dock's horizontal layout, CSS px from the pill's left outer edge. A tiny flex row: children placed end to
//! end with their margins (logical: « before » = toward the reading start), then mirrored for right-to-left
//! languages, so Start sits at the reading start and apps flow in reading order. Same boxes as the WebView dock:
//! `.lb-pill` (1 px border, `padding: var(--lb-padding) var(--lb-padding-x)`), `.lb-winbtn` (square tile,
//! `margin-inline-end: var(--lb-gap)`), app slots their icon (`app_icon`) + 4 px, 2 px apart, `.lb-apps-sep`
//! (`mx-[calc(var(--lb-gap)+2px)]`), `.lb-desktop-strip` (14 px, `margin-inline-start: 2px`).

use super::theme::Size;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Node {
    Start,
    App(usize),
    /// « No apps » placeholder.
    Empty,
    Separator,
    /// « Show desktop » strip at the far end.
    Desktop,
    /// A widget tile, by index in the dock's widget list.
    Widget(usize),
}

/// One entry of the strip between Start and « Show desktop », in stored layout order.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Strip {
    /// The app icons (`PinnedRunningApps`): this many apps, then the separator.
    Apps(usize),
    /// Widget `index`, `w` CSS px wide (0 = not shown, e.g. USB with no drive).
    Widget(usize, f32),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placed {
    pub node: Node,
    pub x: f32,
    pub w: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DockLayout {
    /// Outer width of the pill.
    pub width: f32,
    pub items: Vec<Placed>,
}

impl DockLayout {
    pub fn get(&self, node: Node) -> Option<Placed> {
        self.items.iter().copied().find(|p| p.node == node)
    }

    /// App slots `(left, width)` in screen order (left to right whatever the language).
    pub fn slots(&self) -> Vec<(usize, f32, f32)> {
        let mut s: Vec<(usize, f32, f32)> = self.items.iter().filter_map(|p| if let Node::App(i) = p.node { Some((i, p.x, p.w)) } else { None }).collect();
        s.sort_by(|a, b| a.1.total_cmp(&b.1));
        s
    }
}

struct Child {
    node: Node,
    w: f32,
    before: f32,
    after: f32,
}

fn row(children: &[Child], inset: f32, rtl: bool) -> DockLayout {
    let mut x = inset;
    let mut items = Vec::with_capacity(children.len());
    for c in children {
        x += c.before;
        items.push(Placed { node: c.node, x, w: c.w });
        x += c.w + c.after;
    }
    let width = x + inset;
    if rtl {
        for p in &mut items {
            p.x = width - p.x - p.w;
        }
    }
    DockLayout { width, items }
}

/// Square Start tile edge (`.lb-winbtn`): bar height minus twice the padding and the 2 px of border.
pub fn start_tile(size: &Size) -> f32 {
    size.height - 2.0 * size.padding - 2.0
}

/// An app's icon in the bar. Normally 1.15 × `size.icon`; `Size::app_icon` carries the « App icon size » setting so
/// only the app icons grow when the user asks for it (the bar height and the other tiles keep `size.icon`).
pub fn app_icon(size: &Size) -> f32 {
    size.app_icon
}

pub fn slot_width(size: &Size) -> f32 {
    app_icon(size) + 4.0
}

/// Distance between two app icons (logical px): `Size::app_gap`, the « App icon spacing » setting.
pub fn slot_gap(size: &Size) -> f32 {
    size.app_gap
}
pub const DESKTOP_W: f32 = 14.0;

/// `start_ratio`: the Start button's width in tiles (1..4, `startButtonWidth`); `strip`: the layout entries;
/// `empty_w`: width of the « No apps » text, used when the app strip has no apps. Strip entries are `--lb-gap` apart;
/// the app strip ends with its separator (`.lb-apps-sep`, `mx-[calc(var(--lb-gap)+2px)]`).
pub fn dock(size: &Size, start_ratio: f32, start_slot: usize, strip: &[Strip], empty_w: f32, rtl: bool) -> DockLayout {
    let start_w = start_tile(size) * start_ratio.clamp(1.0, lucent_core::storage::settings::MAX_START_WIDTH as f32);
    // The Start button goes before strip entry `start_slot` (past the end: last, before Show desktop).
    let slot = start_slot.min(strip.len());
    let mut children = Vec::new();
    if slot == 0 {
        children.push(Child { node: Node::Start, w: start_w, before: 0.0, after: size.gap });
    }
    let mut first = true;
    for (n, entry) in strip.iter().enumerate() {
        if n == slot && slot > 0 {
            children.push(Child { node: Node::Start, w: start_w, before: if first { 0.0 } else { size.gap }, after: 0.0 });
            first = false;
        }
        let lead = if first { 0.0 } else { size.gap };
        match *entry {
            Strip::Apps(apps) => {
                first = false;
                if apps == 0 {
                    children.push(Child { node: Node::Empty, w: empty_w + 16.0, before: lead, after: 0.0 });
                }
                for i in 0..apps {
                    let before = if i == 0 && apps > 0 { lead } else { 0.0 };
                    children.push(Child { node: Node::App(i), w: slot_width(size), before, after: if i + 1 < apps { slot_gap(size) } else { 0.0 } });
                }
                children.push(Child { node: Node::Separator, w: 1.0, before: size.gap + 2.0, after: size.gap + 2.0 });
            }
            Strip::Widget(k, w) if w > 0.0 => {
                first = false;
                children.push(Child { node: Node::Widget(k), w, before: lead, after: 0.0 });
            }
            Strip::Widget(..) => {}
        }
    }
    if slot > 0 && slot == strip.len() {
        children.push(Child { node: Node::Start, w: start_w, before: if first { 0.0 } else { size.gap }, after: 0.0 });
    }
    children.push(Child { node: Node::Desktop, w: DESKTOP_W, before: 2.0, after: 0.0 });
    row(&children, 1.0 + size.pad_x, rtl)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::theme::size;

    #[test]
    fn the_start_button_can_sit_after_any_entry() {
        let s = size("medium");
        let strip = [Strip::Apps(2), Strip::Widget(0, 60.0)];
        let x = |slot| dock(&s, 1.0, slot, &strip, 0.0, false).get(Node::Start).map(|p| p.x).unwrap();
        let app0 = |slot| dock(&s, 1.0, slot, &strip, 0.0, false).get(Node::App(0)).map(|p| p.x).unwrap();
        let w0 = |slot| dock(&s, 1.0, slot, &strip, 0.0, false).get(Node::Widget(0)).map(|p| p.x).unwrap();
        assert!(x(0) < app0(0));
        assert!(app0(1) < x(1) && x(1) < w0(1));
        assert!(w0(2) < x(2));
        // Past the end: last, and the width never changes.
        assert_eq!(x(9), x(2));
        assert_eq!(dock(&s, 1.0, 0, &strip, 0.0, false).width, dock(&s, 1.0, 2, &strip, 0.0, false).width);
    }

    #[test]
    fn the_bar_matches_the_webview_boxes() {
        let s = size("medium");
        let l = dock(&s, 1.0, 0, &[Strip::Apps(3)], 0.0, false);
        // 1 + 10 | 36 + 6 | 3 x 38.5 + 2 x 2 (apps larger and closer than the webview's 42) | 8 + 1 + 8 | 2 + 14 | 10 + 1
        assert_eq!(l.width, 11.0 + 42.0 + 119.5 + 17.0 + 16.0 + 11.0);
        assert_eq!(l.get(Node::Start), Some(Placed { node: Node::Start, x: 11.0, w: 36.0 }));
        assert_eq!(l.get(Node::App(0)).map(|p| p.x), Some(53.0));
        assert_eq!(l.get(Node::App(1)).map(|p| p.x), Some(93.5));
        assert_eq!(l.get(Node::Desktop).map(|p| p.x + p.w), Some(l.width - 11.0));
        // A stretched Start button pushes the rest along.
        assert_eq!(dock(&s, 2.5, 0, &[Strip::Apps(3)], 0.0, false).width, l.width + 54.0);
        // Widgets follow the separator, a gap apart; a hidden one (0 px) takes no room.
        let w = dock(&s, 1.0, 0, &[Strip::Apps(3), Strip::Widget(0, 100.0), Strip::Widget(1, 0.0), Strip::Widget(2, 36.0)], 0.0, false);
        let sep = l.get(Node::Separator).unwrap();
        assert_eq!(w.get(Node::Widget(0)).map(|p| p.x), Some(sep.x + 1.0 + 8.0 + 6.0));
        assert_eq!(w.get(Node::Widget(1)), None);
        assert_eq!(w.get(Node::Widget(2)).map(|p| p.x), Some(sep.x + 1.0 + 8.0 + 6.0 + 100.0 + 6.0));
        assert_eq!(w.width, l.width + 6.0 + 100.0 + 6.0 + 36.0);
    }

    #[test]
    fn the_icon_and_its_running_dot_stay_inside_the_bar() {
        for id in ["30", "xs", "compact", "medium", "large", "76", "96"] {
            let s = size(id);
            // 1 px of air, then the 3 px dot.
            assert!(app_icon(&s) / 2.0 + 4.0 <= s.height / 2.0, "{id}");
        }
    }

    #[test]
    fn the_app_icon_edge_scales_without_touching_the_other_tokens() {
        let base = size("medium");
        assert_eq!(app_icon(&base), base.icon * 1.15);
        let scaled = Size { app_icon: 40.0, ..base };
        assert_eq!((app_icon(&scaled), slot_width(&scaled)), (40.0, 44.0));
        assert_eq!((scaled.height, scaled.icon, scaled.font, scaled.small), (base.height, base.icon, base.font, base.small));
    }

    #[test]
    fn the_app_icon_gap_is_the_space_between_apps_only() {
        let base = size("medium");
        let wide = Size { app_gap: 10.0, ..base };
        let strip = [Strip::Apps(3)];
        let (a, b) = (dock(&base, 1.0, 0, &strip, 0.0, false), dock(&wide, 1.0, 0, &strip, 0.0, false));
        let gap = |l: &DockLayout| { let (p, q) = (l.get(Node::App(0)).unwrap(), l.get(Node::App(1)).unwrap()); q.x - (p.x + p.w) };
        assert_eq!((gap(&a), gap(&b)), (2.0, 10.0));
        assert_eq!(b.width - a.width, 16.0, "three apps: the two inner gaps grow by 8 px each");
        assert_eq!((b.get(Node::Start).unwrap().w, b.get(Node::Desktop).unwrap().w), (a.get(Node::Start).unwrap().w, a.get(Node::Desktop).unwrap().w));
        assert_eq!(b.get(Node::App(0)).unwrap().w, a.get(Node::App(0)).unwrap().w, "the icons themselves keep their width");
    }

    #[test]
    fn right_to_left_mirrors_the_whole_row() {
        let s = size("medium");
        let (ltr, rtl) = (dock(&s, 1.0, 0, &[Strip::Apps(2), Strip::Widget(0, 80.0)], 0.0, false), dock(&s, 1.0, 0, &[Strip::Apps(2), Strip::Widget(0, 80.0)], 0.0, true));
        assert_eq!(ltr.width, rtl.width);
        for (a, b) in ltr.items.iter().zip(&rtl.items) {
            assert_eq!(a.node, b.node);
            assert_eq!(b.x, ltr.width - a.x - a.w);
        }
        // Start at the right end, apps flowing leftward: app 0 right of app 1.
        let start = rtl.get(Node::Start).unwrap();
        assert_eq!(start.x + start.w, rtl.width - 11.0);
        assert!(rtl.get(Node::App(0)).unwrap().x > rtl.get(Node::App(1)).unwrap().x);
        assert_eq!(rtl.slots().iter().map(|s| s.0).collect::<Vec<_>>(), [1, 0]);
        // No apps: the placeholder takes the strip.
        assert!(dock(&s, 1.0, 0, &[Strip::Apps(0)], 50.0, false).get(Node::Empty).is_some_and(|p| p.w == 66.0));
    }
}
