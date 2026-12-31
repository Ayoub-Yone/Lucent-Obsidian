//! Keyboard and case lights follow the bar's colours through SignalRGB, which only exists on Windows.

pub const EFFECT: &str = "Lucent";
pub type Rgb = [u8; 3];

pub fn colors() -> Vec<Rgb> {
    Vec::new()
}

pub fn effect() -> Option<String> {
    None
}

pub fn show(_name: &str) -> Result<(), String> {
    Err("SignalRGB does not exist on Linux".into())
}

pub fn install() -> Result<(), String> {
    show(EFFECT)
}

pub struct Lights;

impl Lights {
    pub fn start() -> Lights {
        Lights
    }

    pub fn send(&mut self, _a: Rgb, _b: Rgb, _beat: u8) {}
}
