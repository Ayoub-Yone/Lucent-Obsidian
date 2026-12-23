//! « Volume on a glass drop »: after a wheel notch on an app icon or the music tile, or a volume key, a drop of the bar's
//! own glass swells out over it, held by a neck, with the volume on it. It sinks back in a moment after the last change.
//! The volume keys get a longer drop in the middle of the bar, with a speaker and a level.
use super::*;

/// The drop's spring, (rad/s, damping): out with a little overshoot, like liquid, and back without any.
const OUT: (f32, f32) = (16.0, 0.6);
const BACK: (f32, f32) = (22.0, 1.0);
/// Easing of the drop's width and of the level, 1/s.
const EASE: f32 = 14.0;
/// Extra half-width of the volume keys' drop: room for the speaker, the level and the number.
pub(super) const LEVEL_EXT: f32 = 104.0;

/// Whose volume the drop shows.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Of {
    /// An app icon (its id).
    App(String),
    /// A widget tile (its instance): the player's.
    Tile(String),
    /// The whole PC's, after a volume key.
    Master,
}

#[derive(Clone, Debug)]
pub(super) struct Level {
    pub(super) of: Of,
    pub(super) value: f64,
    muted: bool,
    until: Instant,
}

pub(super) struct VolumeDrop {
    pub(super) now: Level,
    /// Another volume changed while this drop was out: it sinks here first, then comes out over there.
    next: Option<Level>,
    /// How far it is out (0..1, a little more on the overshoot), and its speed.
    pub(super) out: f32,
    vel: f32,
    /// Centre x in the window, extra half-width, level (0..1).
    pub(super) x: f32,
    ext: f32,
    pub(super) fill: f32,
}

impl VolumeDrop {
    fn new(now: Level) -> VolumeDrop {
        VolumeDrop { fill: now.fill(), now, next: None, out: 0.0, vel: 0.0, x: f32::NAN, ext: f32::NAN }
    }

    /// The number's opacity: it shows once the drop has room for it.
    fn ink(&self) -> f32 {
        ((self.out - 0.55) / 0.35).clamp(0.0, 1.0)
    }
}

impl Level {
    fn fill(&self) -> f32 {
        if self.muted { 0.0 } else { (self.value as f32 / 100.0).clamp(0.0, 1.0) }
    }

    fn label(&self) -> String {
        format!("{}%", self.value.round())
    }
}

impl Dock {
    /// A volume changed: the drop comes out, or stays out a little longer.
    pub(super) fn show_volume(&mut self, of: Of, value: f64, muted: bool, now: Instant) {
        let level = Level { of, value, muted, until: now + Duration::from_secs_f32(VOL_SHOWN) };
        match &mut self.volume {
            Some(d) if d.now.of == level.of => (d.now, d.next) = (level, None),
            Some(d) => d.next = Some(level),
            None => self.volume = Some(VolumeDrop::new(level)),
        }
    }

    /// A volume key changed the PC's volume. False when this bar has no drop to show it on.
    pub fn show_master_volume(&mut self, value: u32, muted: bool) -> bool {
        let on = self.settings.glass_volume();
        if on {
            self.show_volume(Of::Master, value as f64, muted, Instant::now());
        }
        on
    }

    /// The drop is over this app's icon: its name label and its preview step aside.
    pub(super) fn volume_over(&self, app: &str) -> bool {
        self.volume.as_ref().is_some_and(|d| matches!(&d.now.of, Of::App(id) if id == app))
    }

    /// Where the drop of `of` comes out (x in the window); None: that icon or tile is gone.
    fn volume_x(&self, of: &Of) -> Option<f32> {
        match of {
            Of::App(id) => {
                let slots = self.layout.slots();
                let si = slots.iter().position(|&(i, _, _)| self.apps.get(i).is_some_and(|a| &a.id == id))?;
                let r = self.rect_of(&Key::App(id.clone()), slots[si].2);
                Some(r[0] + r[2] / 2.0 + self.motion.get(si).map_or(0.0, |mo| mo.shift))
            }
            Of::Tile(instance) => {
                let k = self.widgets.items.iter().position(|it| &it.instance == instance)?;
                let r = self.rect_of(&Key::Widget(k), self.widgets.widths.get(k).copied()?);
                Some(r[0] + r[2] / 2.0)
            }
            Of::Master => {
                let pill = self.pill();
                Some(pill[0] + pill[2] / 2.0)
            }
        }
    }

    /// The drop's radius: the keys' one is a little taller.
    fn volume_radius(&self, of: &Of) -> f32 {
        if *of == Of::Master { (self.size.height * 0.44).max(14.0) } else { (self.size.height * 0.34).max(10.0) }
    }

    /// One step of the drop (`still`: Windows' animation effects are off, it shows at once). Returns whether it moves, and when to draw again once it rests.
    pub(super) fn step_volume(&mut self, dt: f32, now: Instant, still: bool) -> (bool, Option<f32>) {
        let Some(mut d) = self.volume.take() else { return (false, None) };
        if !self.settings.glass_volume() {
            return (false, None);
        }
        let place = self.volume_x(&d.now.of);
        d.x = place.unwrap_or(d.x);
        if d.x.is_nan() {
            return (false, None);
        }
        let shown = d.next.is_none() && place.is_some() && now < d.now.until;
        let goal = if shown { 1.0 } else { 0.0 };
        // About 0.62 em per glyph of the number, at the label's size.
        let ext = if d.now.of == Of::Master {
            LEVEL_EXT
        } else {
            (d.now.label().len() as f32 * self.size.small * 0.31 + 8.0 - self.volume_radius(&d.now.of)).max(0.0)
        };
        if d.ext.is_nan() {
            d.ext = ext;
        }
        if still {
            (d.out, d.vel, d.ext, d.fill) = (goal, 0.0, ext, d.now.fill());
        } else {
            let (omega, damping) = if shown { OUT } else { BACK };
            // Short steps: the spring stays the same at any frame rate.
            let dt = dt.clamp(0.0, 0.1);
            let n = (dt * 240.0).ceil().max(1.0);
            for _ in 0..n as u32 {
                d.vel += (omega * omega * (goal - d.out) - 2.0 * damping * omega * d.vel) * dt / n;
                d.out += d.vel * dt / n;
            }
            if d.out < 0.0 {
                (d.out, d.vel) = (0.0, 0.0);
            }
            let k = 1.0 - (-dt * EASE).exp();
            d.ext += (ext - d.ext) * k;
            d.fill += (d.now.fill() - d.fill) * k;
        }
        if !shown && d.out < 0.01 {
            // Back in the bar: the other volume's turn, or gone.
            self.volume = d.next.map(VolumeDrop::new);
            return (true, None);
        }
        let rest = (goal - d.out).abs() < 0.002 && d.vel.abs() < 0.02 && (ext - d.ext).abs() < 0.2 && (d.now.fill() - d.fill).abs() < 0.002;
        let wake = (shown && rest).then(|| d.now.until.saturating_duration_since(now).as_secs_f32());
        self.volume = Some(d);
        (!rest, wake)
    }

    /// The drop for the glass (`[x, y, r, k]` from the pill centre, extra half-width), like the widget drops.
    pub(super) fn volume_blob(&self) -> Option<([f32; 4], f32)> {
        let d = self.volume.as_ref()?;
        let (pill, h) = (self.pill(), self.size.height);
        let r = self.volume_radius(&d.now.of);
        let gap = if d.now.of == Of::Master { 22.0 } else { 17.0 };
        let rise = (h * 0.5 + r + gap).min((DROP_REACH - r).max(0.0)) * d.out;
        if rise < 1.0 || d.ext.is_nan() {
            return None;
        }
        // The neck: thick at first, thinner once the drop is out, never letting go.
        let k = h * 0.7 * (1.0 - 0.65 * d.out.min(1.0)) + 3.0;
        Some(([d.x - (pill[0] + pill[2] / 2.0), if self.top() { rise } else { -rise }, r, k], d.ext))
    }

    /// The volume on the drop: the number, and for the volume keys a speaker and the level.
    pub(super) fn paint_volume(&self, p: &mut Painter, m: &mut dyn Measure) {
        // A widget's drop has the glass.
        if self.melt.is_some() || self.pull.is_some() || self.lure.is_some() {
            return;
        }
        let (Some(d), Some((b, ext))) = (&self.volume, self.volume_blob()) else { return };
        let a = d.ink();
        if a <= 0.0 {
            return;
        }
        let pill = self.pill();
        let (cx, cy) = (pill[0] + pill[2] / 2.0 + b[0], pill[1] + pill[3] / 2.0 + b[1]);
        let ink = with_alpha(self.theme.text, a);
        let size = self.size.small;
        let bold = || TextStyle { size: size * p.s, weight: 700, icons: false };
        let label = d.now.label();
        let (tw, full) = (m.measure(&label, bold())[0] / p.s, m.measure("100%", bold())[0] / p.s);
        if d.now.of != Of::Master {
            p.text(m, &label, size, 700, false, cx - tw / 2.0, cy, false, ink);
            return;
        }
        use crate::widgets::ui::glyph;
        let half = b[2] + ext;
        let (left, right) = (cx - half + 14.0, cx + half - 14.0);
        let icon = if d.now.muted || d.now.value <= 0.0 { glyph::MUTE } else { glyph::VOLUME[((d.now.value / 34.0) as usize).min(3)] };
        let isz = size * 1.35;
        p.text(m, &icon.to_string(), isz, 400, true, left, cy, false, ink);
        p.text(m, &label, size, 700, false, right - tw, cy, false, ink);
        // The level keeps its length whatever the number.
        const BAR: f32 = 6.0;
        let x = left + isz + 10.0;
        let w = (right - full - 10.0 - x).max(10.0);
        p.quad(Quad::new(x, cy - BAR / 2.0, w, BAR, with_alpha(self.theme.text, 0.18 * a)).radius(BAR / 2.0));
        if d.fill > 0.001 {
            p.quad(Quad::new(x, cy - BAR / 2.0, (w * d.fill).max(BAR), BAR, with_alpha(self.theme.text, 0.92 * a)).radius(BAR / 2.0));
        }
    }
}
