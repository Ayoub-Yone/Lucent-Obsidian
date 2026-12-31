//! Stretched resolutions: a 4:3 mode filling a 16:9 screen widens everything on it. KWin keeps the picture's shape, so
//! nothing has to be corrected.

use lucent_win::Win32::Foundation::RECT;

pub fn set_enabled(_on: bool) {}

pub fn at(_x: i32, _y: i32) -> f64 {
    1.0
}

pub fn over(_r: &RECT) -> f64 {
    1.0
}
