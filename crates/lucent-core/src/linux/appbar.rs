//! Room for the bar on the screens it is docked to: windows do not cover it.

use lucent_win::Win32::Foundation::RECT;

use super::dock::{DockEdge, MonitorRect};

const ABE_LEFT: u32 = 0;
const ABE_TOP: u32 = 1;
const ABE_RIGHT: u32 = 2;
const ABE_BOTTOM: u32 = 3;

/// The band one docked monitor reserves, physical px.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Band {
    pub monitor: RECT,
    /// ABE_BOTTOM / ABE_TOP / ABE_LEFT / ABE_RIGHT.
    pub edge: u32,
    pub thickness: i32,
}

impl Band {
    /// `logical` px at `edge` of `monitor`, scaled to its DPI.
    pub fn new(monitor: MonitorRect, edge: DockEdge, logical: f64, scale: f64) -> Band {
        let monitor = RECT { left: monitor.x, top: monitor.y, right: monitor.x + monitor.width as i32, bottom: monitor.y + monitor.height as i32 };
        let edge = match edge {
            DockEdge::Bottom => ABE_BOTTOM,
            DockEdge::Top => ABE_TOP,
            DockEdge::Left => ABE_LEFT,
            DockEdge::Right => ABE_RIGHT,
        };
        Band { monitor, edge, thickness: (logical * scale).round().max(0.0) as i32 }
    }
}

pub fn set_bands(bands: Vec<Band>) {
    lucent_win::desk::set_bands(bands.into_iter().filter(|b| b.thickness > 0).map(|b| (b.monitor, b.edge, b.thickness)).collect());
}

pub fn explorer_restarted() {}

/// Bands end with the process that asked for them.
pub fn repair_from_persisted() {}

pub fn verify_reserved() {}
