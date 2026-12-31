//! What Windows lets a program do to its windows from any thread, by their number. Each call only notes what is wanted;
//! the event loop hands it to the compositor, with the next picture when the size changes.

use lucent_win::Win32::Foundation::RECT;
use lucent_win::desk;

use crate::window::WindowLevel;
use crate::wl::{self, Focus, Inner};

fn with(id: isize, f: impl FnOnce(&mut wl::Want)) -> bool {
    let Some(w) = wl::find(id) else { return false };
    w.change(f);
    true
}

/// Physical px.
pub fn place(id: isize, r: RECT) {
    if let Some(w) = wl::find(id) {
        w.place(r);
    }
}

pub fn show(id: isize) {
    if with(id, |w| w.visible = true) {
        desk::set_own(id, |o| o.visible = true);
        if let Some(w) = wl::find(id) {
            w.request_redraw();
        }
    }
}

pub fn hide(id: isize) {
    if with(id, |w| w.visible = false) {
        desk::set_own(id, |o| o.visible = false);
    }
}

pub fn is_visible(id: isize) -> bool {
    desk::own(id).is_some_and(|o| o.visible)
}

pub fn set_level(id: isize, l: WindowLevel) {
    with(id, |w| w.level = l);
}

/// Every window but the bars goes under the other programs' ones, and back: a file dialog must not open behind a panel.
pub fn set_all_below(on: bool) {
    wl::BELOW.store(on, std::sync::atomic::Ordering::Relaxed);
    for (id, _) in desk::owns() {
        with(id, |_| ());
    }
}

pub fn set_click_through(id: isize, on: bool) {
    with(id, |w| w.click_through = on);
}

pub fn is_click_through(id: isize) -> bool {
    wl::find(id).is_some_and(|w: std::sync::Arc<Inner>| w.want().click_through)
}

/// The parts that take the pointer (px in the window); None = all of it.
pub fn set_input(id: isize, rects: Option<Vec<RECT>>) {
    with(id, |w| w.input = rects);
}

/// The part of the window that takes the pointer at all.
pub fn clip(id: isize, r: RECT) {
    with(id, |w| w.clip = Some(r));
}

/// May have the keyboard; `on` takes it at once.
pub fn set_focusable(id: isize, on: bool) {
    with(id, |w| w.focus = if on { Focus::Take } else { Focus::Never });
}

/// The keyboard goes to this window now.
pub fn take_foreground(id: isize) {
    with(id, |w| w.focus = Focus::Take);
}

pub fn has_keyboard(id: isize) -> bool {
    desk::own_focus() == id
}
