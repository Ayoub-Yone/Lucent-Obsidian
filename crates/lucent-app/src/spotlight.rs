//! The search bar in the middle of the screen (Alt+Space), like macOS Spotlight: one large field that grows into the
//! results as they come. The search itself is the dock widget's (`widgets::search`), drawn in a window of its own.
//!
//! The window always has the size of the tallest card and only its drawn shape (`Panel::set_view`) grows: resizing a
//! window on every frame flashes.

use std::time::Instant;

use lucent_core::i18n::Lang;
use lucent_render::{Gpu, Quad};
use windows::Win32::Foundation::RECT;
use winit::event::WindowEvent;
use winit::event_loop::ActiveEventLoop;

use crate::overlay;
use crate::panel::{Frame, Panel, Style};
use crate::widgets::data::Data;
use crate::widgets::search::{FIELD_H, Search};
use crate::widgets::ui::KeyIn;
use crate::widgets::{DockWidget, Need};

const W: f32 = 640.0;
const MAX_H: f32 = 540.0;
const EDGE: f32 = 12.0;
/// Screen taken around the card for its blur, CSS px.
const MARGIN: f32 = 48.0;
/// Half the empty field: it opens as a capsule.
const RADIUS: f32 = FIELD_H / 2.0;
/// Where the field sits, as a share of the screen's height.
const TOP: f64 = 0.22;
/// How fast the card follows its content (1/s).
const GROW: f32 = 24.0;
/// How long it takes to pop up, seconds.
const POP: f32 = 0.26;
/// How much of the theme's surface lies over the blurred screen: text stays readable over a white window.
const VEIL: f32 = 0.8;

pub struct Spotlight {
    pub panel: Panel,
    /// Built hidden from screen capture (the docks' live glass must not see it).
    pub excluded: bool,
    search: Search,
    open: bool,
    /// Height drawn now and the one its content needs, CSS px.
    height: f32,
    target: f32,
    drawn: Option<Instant>,
    /// 0 as it opens, 1 once it is up.
    pop: f32,
    /// When another window took the keyboard, closing it.
    lost: Option<Instant>,
    pub wake: Option<Instant>,
}

impl Spotlight {
    pub fn new(event_loop: &ActiveEventLoop, gpus: &mut Vec<Gpu>, lang: Lang, excluded: bool) -> Result<Spotlight, String> {
        let mut panel = Panel::new(event_loop, gpus, (0, 0), (W, MAX_H), RADIUS, lang, "LucentObsidianSpotlight", excluded)?;
        panel.matte = true;
        Ok(Spotlight { panel, excluded, search: Search::spotlight(), open: false, height: FIELD_H, target: FIELD_H, drawn: None, pop: 0.0, lost: None, wake: None })
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    /// Empty, on the screen whose work area is `work`. Not on screen yet: draw it, then `reveal`.
    pub fn open(&mut self, work: RECT, scale: f64) {
        self.search.clear();
        self.open = true;
        (self.height, self.target) = (FIELD_H, FIELD_H);
        (self.drawn, self.wake, self.pop, self.lost) = (None, None, 0.0, None);
        self.panel.scale = scale;
        self.panel.set_view(Some([0.0, 0.0, W, FIELD_H]));
        self.panel.place(position(work, scale, lucent_core::win32::stretch::over(&work)));
        // Frosted glass over what is on the screen now. A still picture: nothing is captured while it is up.
        let c = self.panel.card_screen();
        let m = (MARGIN as f64 * scale) as i32;
        let around = RECT { left: c.left - m, top: c.top - m, right: c.right + m, bottom: c.bottom + m };
        if let Some(px) = overlay::grab(around) {
            self.panel.set_still((around.right - around.left) as u32, (around.bottom - around.top) as u32, &px, [around.left, around.top]);
        }
        // Drawn before it shows: a window keeps its last picture, here the previous search.
        self.panel.shown = true;
    }

    /// On screen, with the keyboard.
    pub fn reveal(&mut self) {
        overlay::show_no_activate(self.panel.hwnd);
        overlay::set_focusable(self.panel.hwnd, true);
        self.panel.redraw();
    }

    pub fn close(&mut self) {
        self.open = false;
        self.wake = None;
        self.panel.hide();
    }

    /// Another window took the keyboard a moment ago: a Windows key press does before it is told here.
    pub fn just_lost(&self) -> bool {
        !self.open && self.lost.is_some_and(|t| t.elapsed().as_millis() < 400)
    }

    pub fn needs(&self) -> Vec<Need> {
        self.search.needs(self.open)
    }

    /// True: the keyboard went to another window, the search closes.
    pub fn window_event(&mut self, event: &WindowEvent, key: Option<KeyIn>) -> bool {
        match event {
            WindowEvent::Focused(false) => {
                if self.open {
                    self.lost = Some(Instant::now());
                }
                return self.open;
            }
            // Already sized for its screen (`open`); the size Windows suggests loses to a second placement.
            WindowEvent::ScaleFactorChanged { .. } => self.panel.place(self.panel.pos),
            _ => {
                if self.panel.window_event(event, key) {
                    self.panel.redraw();
                }
            }
        }
        false
    }

    /// What the frame asked for, and whether the search is done (something was opened, or Escape).
    pub fn draw(&mut self, style: &Style, data: &Data) -> (Frame, bool) {
        let now = Instant::now();
        let dt = self.drawn.map_or(0.0, |t| (now - t).as_secs_f32().min(0.05));
        self.pop = if crate::motion::reduced() { 1.0 } else { (self.pop + dt / POP).min(1.0) };
        self.panel.zoom = zoom(self.pop);
        self.panel.alpha = (self.pop * 2.0).min(1.0);
        self.panel.opacity = (self.pop * 3.0).min(1.0);
        let (mut used, mut done) = (FIELD_H, false);
        let search = &mut self.search;
        let (zoom, radius) = (self.panel.zoom, self.panel.radius);
        let mut frame = self.panel.draw(style, data, |ui, card| {
            // The veil pops up with the glass.
            let (w, h) = (card[2] * zoom, card[3] * zoom);
            let s = ui.t().surface;
            ui.quad(Quad::new(card[0] + (card[2] - w) / 2.0, card[1] + (card[3] - h) / 2.0, w, h, [s[0], s[1], s[2], VEIL]).radius(radius * zoom).border(1.0, [1.0, 1.0, 1.0, 0.14]));
            // Rows taller than the card still is appear as it grows over them.
            ui.clipped(card, |ui| {
                ui.open = true;
                used = search.flyout(ui, [card[0] + EDGE, card[1], card[2] - 2.0 * EDGE, MAX_H]);
                done = ui.close_flyout;
            });
        });
        // Between a letter and its results only the web row is left: the card keeps its height meanwhile.
        if self.search.settled(data) {
            self.target = card_height(used);
        }
        self.height = follow(self.height, self.target, dt, crate::motion::reduced());
        self.panel.set_view(Some([0.0, 0.0, W, self.height]));
        frame.moving |= self.height != self.target || self.pop < 1.0;
        // The first step after a rest is a plain frame, not the time spent resting.
        self.drawn = frame.moving.then_some(now);
        (frame, done)
    }
}

fn position(work: RECT, scale: f64, squeeze: f64) -> (i32, i32) {
    let w = (W as f64 * scale * squeeze).round() as i32;
    let (height, card) = ((work.bottom - work.top) as f64, MAX_H as f64 * scale);
    // Higher up on a small screen, so that the results fit under the field.
    let top = (height * TOP).min(height - card).max(0.0);
    ((work.left + work.right - w) / 2, work.top + top.round() as i32)
}

fn card_height(used: f32) -> f32 {
    if used <= FIELD_H { FIELD_H } else { (used + EDGE).min(MAX_H) }
}

/// From a little smaller, a hair past its size, then to rest.
fn zoom(t: f32) -> f32 {
    let u = t - 1.0;
    1.0 + 0.07 * (2.2 * u * u * u + 1.2 * u * u)
}

fn follow(height: f32, target: f32, dt: f32, reduced: bool) -> f32 {
    let next = height + (target - height) * (1.0 - (-dt * GROW).exp());
    if reduced || (target - next).abs() < 0.5 { target } else { next }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn centred_and_its_results_stay_on_the_screen() {
        let work = |w, h| RECT { left: 100, top: 20, right: 100 + w, bottom: 20 + h };
        assert_eq!(position(work(1920, 1040), 1.0, 1.0), (100 + (1920 - 640) / 2, 20 + 229));
        for (w, h, s) in [(1920, 1040, 1.0), (1920, 1040, 1.5), (3840, 2080, 2.0), (1366, 728, 1.0)] {
            let (x, y) = position(work(w, h), s, 1.0);
            assert!(x >= 100 && y >= 20 && y + (MAX_H as f64 * s) as i32 <= 20 + h, "{w}x{h} at {s}: {x},{y}");
        }
        // Too small for the whole card: the field is still there.
        assert_eq!(position(work(1366, 400), 1.0, 1.0).1, 20);
    }

    #[test]
    fn the_card_is_the_field_alone_then_grows_to_its_results() {
        assert_eq!(card_height(FIELD_H), FIELD_H);
        assert_eq!((card_height(200.0), card_height(5000.0)), (200.0 + EDGE, MAX_H));
        let mut h = FIELD_H;
        for _ in 0..60 {
            let next = follow(h, 400.0, 1.0 / 60.0, false);
            assert!(next >= h && next <= 400.0);
            h = next;
        }
        assert_eq!(zoom(1.0), 1.0);
        assert!((0.92..0.94).contains(&zoom(0.0)) && (0..=100).all(|i| zoom(i as f32 / 100.0) < 1.02));
        assert_eq!((h, follow(FIELD_H, 400.0, 0.0, true)), (400.0, 400.0));
    }

    /// Drawn by the real renderer in a window that is never shown:
    /// `LUCENT_SHOTS=<folder> cargo test -p lucent-app shots_of_the_spotlight -- --ignored`.
    #[test]
    #[ignore = "needs a GPU and LUCENT_SHOTS"]
    fn shots_of_the_spotlight() {
        use winit::platform::windows::EventLoopBuilderExtWindows;
        struct App;
        impl winit::application::ApplicationHandler for App {
            fn window_event(&mut self, _: &ActiveEventLoop, _: winit::window::WindowId, _: WindowEvent) {}
            fn resumed(&mut self, event_loop: &ActiveEventLoop) {
                let dir = std::path::PathBuf::from(std::env::var("LUCENT_SHOTS").expect("LUCENT_SHOTS"));
                let (settings, size, mut gpus) = (Default::default(), crate::ui::theme::size("medium"), Vec::new());
                for (name, theme, lang, query) in [("empty", "obsidian", Lang::En, ""), ("results", "obsidian", Lang::En, "di"), ("light", "frost", Lang::En, "di"), ("bright", "obsidian", Lang::En, "di"), ("arabic", "obsidian", Lang::Ar, "di")] {
                    let theme = crate::ui::theme::theme(theme, "");
                    let style = Style { settings: &settings, theme: &theme, size: &size, lang };
                    let mut data = Data::default();
                    let hits: Vec<_> = ["Discord", "Disk Cleanup", "Media Player"].iter().map(|n| serde_json::json!({ "name": n, "path": format!(r"C:\{n}.lnk"), "kind": "shortcut" })).collect();
                    data.apply("search", serde_json::json!({ "query": query, "hits": hits, "files": [{ "name": "Distance.pdf", "path": r"C:\Users\me\Documents\Distance.pdf", "isDir": false }, { "name": "Diary", "path": r"C:\Users\me\Documents\Diary", "isDir": true }] }));
                    let mut s = Spotlight::new(event_loop, &mut gpus, lang, false).unwrap();
                    s.open(RECT { left: 0, top: 0, right: 1920, bottom: 1040 }, 2.0);
                    // A made-up desktop, never the real one: colour bands, white for the light half.
                    let (w, h) = (1472u32, 1272u32);
                    let px: Vec<u8> = (0..h).flat_map(|y| (0..w).flat_map(move |x| if x > w / 2 && name == "bright" { [250, 250, 250, 255] } else { [(x * 255 / w) as u8, ((x / 90 + y / 90) % 2 * 140 + 40) as u8, 255 - (y * 255 / h) as u8, 255] })).collect();
                    let at = s.panel.card_screen();
                    s.panel.set_still(w, h, &px, [at.left - 96, at.top - 96]);
                    // Never on the screen of whoever runs this.
                    s.panel.shown = false;
                    if !query.is_empty() {
                        s.panel.input.keys.push(KeyIn::Text(query.into()));
                    }
                    for _ in 0..40 {
                        s.draw(&style, &data);
                        std::thread::sleep(std::time::Duration::from_millis(10));
                    }
                    assert_eq!(s.height, s.target, "{name} settled");
                    assert_eq!(s.height == FIELD_H, query.is_empty(), "{name}");
                    s.panel.shot = Some(dir.join(format!("spotlight-{name}.png")));
                    s.draw(&style, &data);
                }
                event_loop.exit();
            }
        }
        let event_loop = winit::event_loop::EventLoop::builder().with_any_thread(true).build().unwrap();
        event_loop.run_app(&mut App).unwrap();
    }
}
