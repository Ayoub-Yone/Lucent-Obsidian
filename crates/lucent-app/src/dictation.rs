//! What a dictation shows (`lucent_core::dictation`): a chip in the dynamic notch, or, with no notch on screen, the same
//! chip in a small dark pill of its own. A red dot, the voice's level and the time while the microphone is open; three
//! dots while the server writes.

use std::time::Instant;

use lucent_core::i18n::Lang;
use lucent_core::storage::settings::Settings;
use lucent_render::{Gpu, Quad};
use windows::Win32::Foundation::RECT;
use winit::event_loop::ActiveEventLoop;

use crate::panel::{Panel, Style};
use crate::ui::paint::Align;
use crate::ui::theme::{Size, theme};
use crate::widgets::data::{Data, num, text};
use crate::widgets::ui::{RED, Ui};

/// The chip, CSS px wide.
pub const CHIP_W: f32 = 88.0;
/// The floating pill, CSS px, and its distance to the edge of the screen.
const PILL: (f32, f32) = (110.0, 32.0);
const GAP: f64 = 14.0;

/// Something to show: the microphone is open, or the text is on its way.
pub fn on(data: &Data) -> bool {
    matches!(text(data.get("dictation"), "phase"), "recording" | "transcribing")
}

/// The chip's content from `x`, centred on `cy`.
pub fn chip(ui: &mut Ui, x: f32, cy: f32) {
    let cx = ui.cx;
    let v = cx.data.get("dictation");
    let still = crate::motion::reduced();
    let now = cx.now.timestamp_millis() as f64;
    let secs = ((now - num(v, "since").unwrap_or(now)) / 1000.0).max(0.0);
    let ink = cx.theme.text;
    let wave = |i: usize, speed: f32| if still { 0.5 } else { 0.5 + 0.5 * (secs as f32 * speed - i as f32 * 0.9).sin() };
    if text(v, "phase") == "recording" {
        ui.quad(Quad::new(x + 8.0, cy - 4.0, 8.0, 8.0, RED).radius(4.0));
        // Speech is mostly in the lower tenth of the scale: the root spreads it.
        let level = if cfg!(test) { 0.6 } else { lucent_core::dictation::level().sqrt() };
        for i in 0..5 {
            let h = 3.0 + 13.0 * level * (0.45 + 0.55 * wave(i, 9.0));
            ui.quad(Quad::new(x + 22.0 + i as f32 * 4.0, cy - h / 2.0, 2.5, h, ink).radius(1.25));
        }
        ui.label_ltr(&crate::widgets::format::clock(secs), 11.0, 600, x + 47.0, CHIP_W - 47.0, cy, Align::Start, ink);
    } else {
        for i in 0..3 {
            let a = 0.3 + 0.7 * wave(i, 6.0);
            ui.quad(Quad::new(x + CHIP_W / 2.0 - 13.0 + i as f32 * 10.0, cy - 3.0, 6.0, 6.0, [ink[0], ink[1], ink[2], ink[3] * a]).radius(3.0));
        }
    }
    ui.wake_in(if still { 0.25 } else { 1.0 / 30.0 });
}

/// The pill shown when no notch is on screen: always dark, over every app, the mouse goes through it.
pub struct Pill {
    pub panel: Panel,
    pub wake: Option<Instant>,
}

impl Pill {
    /// Centred on `work` at the top, or at the bottom under a bar that is at the top.
    pub fn new(event_loop: &ActiveEventLoop, gpus: &mut Vec<Gpu>, work: RECT, bottom: bool, lang: Lang, exclude: bool) -> Result<Pill, String> {
        let mut panel = Panel::new(event_loop, gpus, (work.left, work.top), PILL, PILL.1 / 2.0, lang, "LucentObsidianDictation", exclude)?;
        let (w, h) = ((PILL.0 as f64 * panel.sx()) as i32, (PILL.1 as f64 * panel.scale) as i32);
        let gap = (GAP * panel.scale) as i32;
        panel.place(((work.left + work.right - w) / 2, if bottom { work.bottom - gap - h } else { work.top + gap }));
        crate::overlay::keep_on_top(panel.hwnd, true);
        panel.show();
        Ok(Pill { panel, wake: None })
    }

    pub fn draw(&mut self, settings: &Settings, size: &Size, lang: Lang, data: &Data) {
        // Again at each frame: winit rewrites the styles from its own flags.
        crate::overlay::set_click_through(self.panel.hwnd, true);
        let dark = theme("black", &settings.accent);
        let frame = self.panel.draw(&Style { settings, theme: &dark, size, lang }, data, |ui, r| {
            // A dark app behind: the edge still shows.
            ui.quad(Quad::new(r[0], r[1], r[2], r[3], [0.0; 4]).radius(r[3] / 2.0).border(1.0, [1.0, 1.0, 1.0, 0.16]));
            if on(data) {
                chip(ui, r[0] + (r[2] - CHIP_W) / 2.0, r[1] + r[3] / 2.0);
            }
        });
        self.wake = frame.wake.map(|w| Instant::now() + std::time::Duration::from_secs_f32(w));
    }
}
