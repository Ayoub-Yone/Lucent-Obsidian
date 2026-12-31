use dpi::{PhysicalPosition, PhysicalSize};
use lucent_win::desk;

/// One screen, as it was when it was asked for.
#[derive(Debug, Clone)]
pub struct MonitorHandle(pub(crate) desk::Monitor);

impl PartialEq for MonitorHandle {
    fn eq(&self, o: &MonitorHandle) -> bool {
        self.0.id == o.0.id
    }
}

impl MonitorHandle {
    pub fn name(&self) -> Option<String> {
        Some(self.0.name.clone())
    }
    pub fn position(&self) -> PhysicalPosition<i32> {
        PhysicalPosition::new(self.0.rect.left, self.0.rect.top)
    }
    pub fn size(&self) -> PhysicalSize<u32> {
        let r = self.0.rect;
        PhysicalSize::new((r.right - r.left) as u32, (r.bottom - r.top) as u32)
    }
    pub fn scale_factor(&self) -> f64 {
        desk::monitor(self.0.id).map_or(self.0.scale, |m| m.scale)
    }
    pub fn hmonitor(&self) -> isize {
        self.0.id
    }
}
